//! Wrapper over `iroh::Endpoint` (design doc §4, §4.1).
//!
//! One endpoint serves each of the product's ALPNs
//! ([`AppSettings::alpns`]) on its own QUIC connection, so that media load, a
//! file transfer, a tunnel or a shell's output can never delay a revoke on the
//! control channel.

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, RelayMode, RelayUrl};

use crate::peer_connection::PeerConnection;
use crate::settings::AppSettings;
use crate::transport_error::{Result, TransportError};

#[cfg(not(target_family = "wasm"))]
mod native;

/// Whether `addr` reaches this machine from another one on the same LAN or VPN.
fn for_others_on_lan(addr: &iroh::TransportAddr) -> bool {
    matches!(addr, iroh::TransportAddr::Ip(ip) if crate::lan::is_lan_addr_for_others(ip))
}

fn alpn_list(settings: &AppSettings) -> Vec<Vec<u8>> {
    settings.alpns.iter().map(|a| (*a).to_vec()).collect()
}

/// Owner of the Iroh endpoint and its per-ALPN accept loops.
#[derive(Debug, Clone)]
pub struct PeerEndpoint {
    /// Whose protocols it speaks.
    settings: &'static AppSettings,
    inner: Endpoint,
    /// Whether this endpoint keeps to the local network and VPNs (ADR 0195).
    lan_only: bool,
}

impl PeerEndpoint {
    /// Binds an endpoint without relays or address lookup: the peers have to
    /// know each other's direct addresses. Used on a LAN and by the tests.
    ///
    /// # Errors
    /// [`TransportError::Endpoint`] if binding fails.
    pub async fn bind_local(
        settings: &'static AppSettings,
        secret_key: iroh::SecretKey,
    ) -> Result<Self> {
        let inner = Endpoint::builder(presets::Minimal)
            .secret_key(secret_key)
            .alpns(alpn_list(settings))
            .bind()
            .await
            .map_err(|e| TransportError::Endpoint(e.to_string()))?;
        Ok(Self {
            settings,
            inner,
            lan_only: false,
        })
    }

    /// Binds a guest's endpoint to the relays named, without address lookup.
    ///
    /// The way in for a machine that opens no socket of its own (ADR 0201): a
    /// browser reaches a host only through the relay the invite names, so the
    /// relays come from there and nothing has to be configured on the page.
    ///
    /// # Errors
    /// [`TransportError::Endpoint`] if binding fails.
    pub async fn bind_through(
        settings: &'static AppSettings,
        secret_key: iroh::SecretKey,
        relays: impl IntoIterator<Item = RelayUrl>,
    ) -> Result<Self> {
        let inner = Endpoint::builder(presets::Minimal)
            .secret_key(secret_key)
            .alpns(alpn_list(settings))
            .relay_mode(RelayMode::custom(relays))
            .bind()
            .await
            .map_err(|e| TransportError::Endpoint(e.to_string()))?;
        Ok(Self {
            settings,
            inner,
            lan_only: false,
        })
    }

    /// Says that this machine's network changed. A phone tells applications
    /// that, not native code, which would notice only by losing packets.
    pub async fn network_changed(&self) {
        self.inner.network_change().await;
    }

    /// Whether this endpoint keeps to the local network and VPNs (ADR 0195).
    #[must_use]
    pub const fn is_lan_only(&self) -> bool {
        self.lan_only
    }

    /// Local endpoint identity. In iroh 1.0 this is `EndpointId`, which is the
    /// same `PublicKey` the design doc calls `NodeId`.
    #[must_use]
    pub fn node_id(&self) -> iroh_base::PublicKey {
        self.inner.id()
    }

    /// Address to put into an invite ticket (§7). In the LAN/VPN-only mode,
    /// only what is dialable from there.
    #[must_use]
    pub fn addr(&self) -> EndpointAddr {
        let mut addr = self.inner.addr();
        if self.lan_only {
            addr.addrs.retain(for_others_on_lan);
        }
        addr
    }

    /// Waits until the endpoint has reached a relay, so that [`Self::addr`] is
    /// dialable from outside the local network.
    ///
    /// In the LAN/VPN-only mode: until it has an address there.
    pub async fn online(&self) {
        if self.lan_only {
            use iroh::Watcher as _;

            let mut addrs = self.inner.watch_addr();
            while self.addr().addrs.is_empty() {
                if addrs.updated().await.is_err() {
                    // Closed: it will never have one.
                    std::future::pending::<()>().await;
                }
            }
            return;
        }
        self.inner.online().await;
    }

    /// Dials `addr` on the control ALPN. Media and file connections are opened
    /// separately and later, never as part of this one (§4.1).
    ///
    /// # Errors
    /// [`TransportError::Dial`] if no connection can be established.
    pub async fn connect_control(&self, addr: impl Into<EndpointAddr>) -> Result<PeerConnection> {
        self.connect(addr, self.settings.control_alpn).await
    }

    /// Dials `addr` on one specific ALPN.
    ///
    /// # Errors
    /// [`TransportError::Dial`] if no connection can be established.
    pub async fn connect(
        &self,
        addr: impl Into<EndpointAddr>,
        alpn: &[u8],
    ) -> Result<PeerConnection> {
        let mut addr = addr.into();
        if self.lan_only {
            addr = crate::lan::only_lan(addr);
        }
        self.inner
            .connect(addr, alpn)
            .await
            .map(PeerConnection::from_iroh)
            .map_err(|e| TransportError::Dial(e.to_string()))
    }

    /// Accepts the next incoming connection, or `None` once the endpoint is
    /// closed. The ALPN is available on the returned connection and decides
    /// which channel it belongs to (§4.1).
    ///
    /// # Errors
    /// [`TransportError::Io`] if the handshake of an incoming connection fails; the
    /// caller keeps accepting afterwards.
    pub async fn accept(&self) -> Option<Result<PeerConnection>> {
        let incoming = self.accept_incoming().await?;
        Some(Self::finish_accept(incoming).await)
    }

    /// Accepts the next incoming connection *without* awaiting its QUIC
    /// handshake, or `None` once the endpoint is closed.
    ///
    /// Unlike [`Self::accept`] this is a single await, so it is safe to drop
    /// inside a `tokio::select!`: no connection can be lost between the two
    /// stages. The caller finishes the handshake with [`Self::finish_accept`],
    /// normally on its own task so that a slow peer cannot stall the loop.
    pub async fn accept_incoming(&self) -> Option<iroh::endpoint::Incoming> {
        self.inner.accept().await
    }

    /// Completes the QUIC handshake of a connection taken from
    /// [`Self::accept_incoming`].
    ///
    /// # Errors
    /// [`TransportError::Io`] if the handshake fails.
    pub async fn finish_accept(incoming: iroh::endpoint::Incoming) -> Result<PeerConnection> {
        incoming
            .await
            .map(PeerConnection::from_iroh)
            .map_err(|e| TransportError::Io(e.to_string()))
    }

    /// Borrows the underlying endpoint.
    #[must_use]
    pub const fn inner(&self) -> &Endpoint {
        &self.inner
    }

    /// Closes the endpoint and every connection it owns.
    pub async fn close(self) {
        self.inner.close().await;
    }
}
