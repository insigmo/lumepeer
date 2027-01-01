//! Wrapper over `iroh::Endpoint` (design doc §4, §4.1).
//!
//! One endpoint serves six ALPNs, each on its own QUIC connection, so that
//! media load, a file transfer, a tunnel or a shell's output can never delay a
//! revoke on the control channel.

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, RelayMode, RelayUrl};

use crate::peer_connection::PeerConnection;
use crate::transport_error::{Result, TransportError};

#[cfg(not(target_family = "wasm"))]
mod native;
#[cfg(not(target_family = "wasm"))]
pub use native::{RELAY_ONLY_ENV, RELAY_URL_ENV, built_in_relay, relay_only_enabled};

/// Control channel ALPN: `Hello`/consent/input/clipboard. Opened first (§4.1).
pub const ALPN_CONTROL: &[u8] = b"rd/control/1";
/// Media channel ALPN: video and audio. Opened after `ConsentGrant(view)` (§4.1).
pub const ALPN_MEDIA: &[u8] = b"rd/media/1";
/// File channel ALPN. Opened lazily only after `FileAccept(true)` and closed
/// when the transfer finishes or is cancelled (§4, §4.1).
pub const ALPN_FILE: &[u8] = b"rd/file/1";
/// Tunnel channel ALPN: forwarded TCP payload (§4.1; ADR 0078). Opened
/// lazily, only after the host has allowed a specific address, and torn down
/// with the `tunnel` grant.
///
/// Its own connection rather than a second use of `rd/file/1`, for the reason
/// every ALPN here is separate: a channel that is busy must not be able to
/// delay a revoke on another one, and a tunnel is the busiest thing a guest
/// can hold open.
pub const ALPN_TUNNEL: &[u8] = b"rd/tunnel/1";
/// Terminal channel ALPN: shell keystrokes and output (§4.1; ADR 0079).
/// Opened lazily, only after the host has agreed to start a shell, and torn
/// down with the `terminal` grant.
///
/// Its own connection rather than a second use of `rd/tunnel/1`, for the
/// reason every ALPN here is separate — and for one more: sharing would put a
/// terminal behind the tunnel grant, and a `cat` of a large file would then
/// compete with a forwarded database session for the same stream.
pub const ALPN_TERMINAL: &[u8] = b"rd/term/1";
/// Wake channel ALPN: one question, one answer (ADR 0193). A node asks
/// another to send a magic packet into its network.
///
/// The only ALPN that is not part of a session: nothing is shown, nobody is
/// asked, and the two nodes need not be connected otherwise.
pub const ALPN_WAKE: &[u8] = b"rd/wake/1";

/// Every ALPN this build speaks, in the order they may be opened.
pub const SUPPORTED_ALPNS: [&[u8]; 6] = [
    ALPN_CONTROL,
    ALPN_MEDIA,
    ALPN_FILE,
    ALPN_TUNNEL,
    ALPN_TERMINAL,
    ALPN_WAKE,
];

/// Whether `addr` reaches this machine from another one on the same LAN or VPN.
fn for_others_on_lan(addr: &iroh::TransportAddr) -> bool {
    matches!(addr, iroh::TransportAddr::Ip(ip) if crate::lan::is_lan_addr_for_others(ip))
}

fn alpn_list() -> Vec<Vec<u8>> {
    SUPPORTED_ALPNS.iter().map(|a| (*a).to_vec()).collect()
}

/// Owner of the Iroh endpoint and its per-ALPN accept loops.
#[derive(Debug, Clone)]
pub struct PeerEndpoint {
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
    pub async fn bind_local(secret_key: iroh::SecretKey) -> Result<Self> {
        let inner = Endpoint::builder(presets::Minimal)
            .secret_key(secret_key)
            .alpns(alpn_list())
            .bind()
            .await
            .map_err(|e| TransportError::Endpoint(e.to_string()))?;
        Ok(Self {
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
        secret_key: iroh::SecretKey,
        relays: impl IntoIterator<Item = RelayUrl>,
    ) -> Result<Self> {
        let inner = Endpoint::builder(presets::Minimal)
            .secret_key(secret_key)
            .alpns(alpn_list())
            .relay_mode(RelayMode::custom(relays))
            .bind()
            .await
            .map_err(|e| TransportError::Endpoint(e.to_string()))?;
        Ok(Self {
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
        self.connect(addr, ALPN_CONTROL).await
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
