//! Wrapper over `iroh::Endpoint` (design doc §4, §4.1).
//!
//! One endpoint serves six ALPNs, each on its own QUIC connection, so that
//! media load, a file transfer, a tunnel or a shell's output can never delay a
//! revoke on the control channel.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

use iroh::endpoint::Builder as EndpointBuilder;
use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, RelayMode, RelayUrl};

use crate::error::{NetError, Result};
use crate::peer_connection::PeerConnection;
use crate::relay::Fleet;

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

/// What the LAN/VPN-only mode tells the local network about itself.
fn lan_addr_filter() -> iroh::address_lookup::AddrFilter {
    iroh::address_lookup::AddrFilter::new(|addrs| {
        std::borrow::Cow::Owned(
            addrs
                .iter()
                .filter(|addr| for_others_on_lan(addr))
                .cloned()
                .collect(),
        )
    })
}

fn alpn_list() -> Vec<Vec<u8>> {
    SUPPORTED_ALPNS.iter().map(|a| (*a).to_vec()).collect()
}

/// Environment variable that takes the direct IP transports away, leaving the
/// relay as the only route. See [`relay_only_enabled`].
pub const RELAY_ONLY_ENV: &str = "LUMEPEER_RELAY_ONLY";

/// Whether this process must ignore direct IP paths and carry every session
/// over a relay.
///
/// **Off by default**, which is the shipping behaviour: direct paths are what
/// make a session fast, and clearing them makes every client depend on a relay
/// link staying healthy — a dependency that cost one release its connectivity
/// (ADR 0026).
///
/// Set `LUMEPEER_RELAY_ONLY=1` (or `true`/`yes`/`on`) to get the relay-only
/// endpoint back for a deliberate WAN test: with no IP transport there is no
/// direct path to hole-punch onto, so two machines that share a network still
/// have to talk through the internet (ADR 0020).
#[must_use]
pub fn relay_only_enabled() -> bool {
    match std::env::var(RELAY_ONLY_ENV) {
        Ok(value) => matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        Err(_) => false,
    }
}

/// Adds Mainline-DHT address lookup, so a peer can be found by its
/// `EndpointId` alone after its address has changed (ADR 0062).
///
/// This is what makes a saved device permanently dialable. Everything else in
/// this file locates a peer from addresses somebody wrote down earlier — the
/// ones baked into an invite ticket — and those stop being true the moment the
/// far machine reboots onto a new public IP. The DHT inverts that: the host
/// publishes a record signed by its own endpoint key under its own public key,
/// and a guest that knows only the key looks up wherever it is *now*.
///
/// No server of ours is involved, which is the point (ADR 0052's serverless
/// line): the Mainline DHT is the public `BitTorrent` one. `presets::N0` already
/// adds n0's pkarr relay and DNS lookup; this sits beside it, so a network
/// that blocks one can still be reached through the other.
///
/// `AddrFilter::unfiltered` on purpose. The default publishes relay addresses
/// only, which is exactly nothing for a host that cannot hold a relay — the
/// case this whole change is about. The cost is stated plainly: anyone holding
/// a host's `EndpointId` (that is, anyone holding its invite code) can read its
/// current IP addresses out of the DHT. That is the trade a permanent invite
/// code makes, and it is the same trade the code itself already made by
/// carrying an address in the first place.
///
/// A DHT node that cannot be built is a warning, never a failed bind: it is an
/// additional way to be found, and losing it must not cost the endpoint the
/// ways it already had (§18).
///
/// Started on addresses rather than names (ADR 0125): the caller resolves the
/// bootstrap nodes first, because a DHT that resolves them itself blocks the
/// bind on the system resolver.
fn with_dht_lookup(builder: EndpointBuilder, secret_key: &iroh::SecretKey) -> EndpointBuilder {
    use iroh::address_lookup::AddrFilter;
    use iroh_mainline_address_lookup::DhtAddressLookup;

    let mut dht = n0_mainline::DhtBuilder::default();
    dht.bootstrap(&crate::dns::mainline_bootstrap());
    match DhtAddressLookup::builder()
        .dht_builder(dht)
        .secret_key(secret_key.clone())
        .addr_filter(AddrFilter::unfiltered())
        .build()
    {
        Ok(lookup) => {
            tracing::info!("mainline DHT address lookup is on");
            builder.address_lookup(lookup)
        }
        Err(error) => {
            tracing::warn!(%error, "no mainline DHT address lookup: falling back to DNS only");
            builder
        }
    }
}

/// Owner of the Iroh endpoint and its per-ALPN accept loops.
#[derive(Debug, Clone)]
pub struct PeerEndpoint {
    inner: Endpoint,
    /// Whether this endpoint keeps to the local network and VPNs (ADR 0195).
    lan_only: bool,
}

/// Environment variable overriding the relay URL clients reach for when hole
/// punching fails (docs/relay-deployment.md). It wins over the configured
/// relay; with neither set, iroh's default public relay fleet is used.
pub const RELAY_URL_ENV: &str = "LUMEPEER_RELAY_URL";

/// The relay a release build was given (`LUMEPEER_DEFAULT_RELAY_URL` at
/// compile time; the release workflow takes it from the repository variable
/// of the same name, ADR 0177). It stands where `[network].relay_url` would,
/// so a config file or `LUMEPEER_RELAY_URL` still wins over it. A build
/// without it keeps the public fleet.
#[must_use]
pub fn built_in_relay() -> Option<&'static str> {
    option_env!("LUMEPEER_DEFAULT_RELAY_URL")
        .map(str::trim)
        .filter(|url| !url.is_empty())
}

/// Points a builder at a specific relay: `LUMEPEER_RELAY_URL` first, then
/// whatever `[network].relay_url` of the config carried (§7 fallback path,
/// docs/relay-deployment.md), then the relay the build was given
/// ([`built_in_relay`]). With none of them, the public fleet is used,
/// narrowed to the one relay this machine reaches quickest, with the rest
/// held in reserve off the map (ADR 0097, ADR 0098).
///
/// Returns the [`Fleet`] that narrowing produced, when it produced one, so
/// the caller can hand it the bound endpoint to go on watching. A configured
/// relay returns `None`: somebody named that relay on purpose, and there is
/// nothing left to choose or to keep honest.
///
/// A malformed URL is ignored with a warning rather than failing the bind:
/// binding must keep working offline, and the endpoint logs which relay it
/// actually reached either way.
async fn with_relay(
    builder: EndpointBuilder,
    configured: Option<&str>,
    relay_cache: Option<std::path::PathBuf>,
) -> (EndpointBuilder, Option<Fleet>) {
    let named = match std::env::var(RELAY_URL_ENV) {
        Ok(from_env) => Some((RELAY_URL_ENV, from_env)),
        Err(_) => configured
            .map(|from_config| ("[network].relay_url", from_config.to_owned()))
            .or_else(|| built_in_relay().map(|built| ("the build", built.to_owned()))),
    };
    let Some((source, url)) = named else {
        // Nobody named one, so this node keeps the public fleet — narrowed to
        // the nearest relay it can actually reach (ADR 0098). `chosen` being
        // `None` leaves the fleet whole, which is what a measurement with
        // nothing to say must not overrule.
        let fleet = Fleet::measured(relay_cache).await;
        let builder = match fleet.chosen() {
            Some(relays) => builder.relay_mode(RelayMode::custom(relays)),
            None => builder,
        };
        return (builder, Some(fleet));
    };
    let builder = match url.parse::<RelayUrl>() {
        Ok(relay) => {
            tracing::info!(%url, %source, "using a configured relay");
            builder.relay_mode(RelayMode::custom([relay]))
        }
        Err(error) => {
            tracing::warn!(%error, %url, %source, "ignoring the relay: not a valid relay URL");
            builder
        }
    };
    (builder, None)
}

impl PeerEndpoint {
    /// Binds an endpoint using the long-term identity from the OS keystore
    /// (§7, §11.2), with relays, address lookup and direct IP paths enabled.
    ///
    /// `relay_url` is the relay from the configuration file, if the caller
    /// found one; `LUMEPEER_RELAY_URL` still wins over it. `relay_cache` is
    /// where the relay measurement of ADR 0098 is kept between runs; `None`
    /// measures afresh every time, which is what the tests and the probes
    /// want.
    ///
    /// Which transports it gets is decided by [`relay_only_enabled`]: the
    /// default is [`Self::bind_with_lan`], and only an explicit
    /// `LUMEPEER_RELAY_ONLY` selects [`Self::bind_relay_only`].
    ///
    /// # Errors
    /// [`NetError::Endpoint`] if binding or discovery setup fails.
    pub async fn bind(
        secret_key: iroh::SecretKey,
        relay_url: Option<&str>,
        relay_cache: Option<std::path::PathBuf>,
    ) -> Result<Self> {
        if relay_only_enabled() {
            Self::bind_relay_only(secret_key, relay_url, relay_cache).await
        } else {
            Self::bind_with_lan(secret_key, relay_url, relay_cache).await
        }
    }

    /// Binds the full endpoint: relays, address lookup **and** direct IP
    /// paths, so two peers can hole-punch onto a direct path and only fall
    /// back to a relay when that fails (§5, `prefer_direct = true`). This is
    /// what [`Self::bind`] does unless `LUMEPEER_RELAY_ONLY` says otherwise.
    ///
    /// # Errors
    /// [`NetError::Endpoint`] if binding or discovery setup fails.
    pub async fn bind_with_lan(
        secret_key: iroh::SecretKey,
        relay_url: Option<&str>,
        relay_cache: Option<std::path::PathBuf>,
    ) -> Result<Self> {
        let mut builder = Endpoint::builder(presets::N0)
            .secret_key(secret_key.clone())
            .alpns(alpn_list());
        let fleet;
        ((builder, fleet), ()) = tokio::join!(
            with_relay(builder, relay_url, relay_cache),
            crate::dns::resolve_mainline_bootstrap()
        );
        builder = with_dht_lookup(builder, &secret_key);
        builder = builder.dns_resolver(crate::dns::resolver());
        let inner = builder
            .bind()
            .await
            .map_err(|e| NetError::Endpoint(e.to_string()))?;
        if let Some(fleet) = fleet {
            fleet.watch(inner.clone());
        }
        Ok(Self {
            inner,
            lan_only: false,
        })
    }

    /// Binds with relays and address lookup but **no** IP transports at all.
    ///
    /// Without an IP transport there is no direct path to hole-punch onto and
    /// no LAN shortcut to fall into: every packet of every session goes over
    /// the relay, out to the internet and back. That makes a session between
    /// two machines that happen to share a network an honest test of the WAN
    /// path, and it makes the address in an invite ticket relay-only, since
    /// `EndpointAddr` can then hold nothing else.
    ///
    /// Opt-in only (`LUMEPEER_RELAY_ONLY`): as the shipping default it made
    /// every session hostage to one relay link, which is how v0.0.14 reached
    /// users unable to connect at all (ADR 0026).
    ///
    /// # Errors
    /// [`NetError::Endpoint`] if binding or discovery setup fails.
    pub async fn bind_relay_only(
        secret_key: iroh::SecretKey,
        relay_url: Option<&str>,
        relay_cache: Option<std::path::PathBuf>,
    ) -> Result<Self> {
        let mut builder = Endpoint::builder(presets::N0)
            .clear_ip_transports()
            .secret_key(secret_key.clone())
            .alpns(alpn_list());
        let fleet;
        ((builder, fleet), ()) = tokio::join!(
            with_relay(builder, relay_url, relay_cache),
            crate::dns::resolve_mainline_bootstrap()
        );
        builder = with_dht_lookup(builder, &secret_key);
        builder = builder.dns_resolver(crate::dns::resolver());
        let inner = builder
            .bind()
            .await
            .map_err(|e| NetError::Endpoint(e.to_string()))?;
        if let Some(fleet) = fleet {
            fleet.watch(inner.clone());
        }
        Ok(Self {
            inner,
            lan_only: false,
        })
    }

    /// Binds an endpoint without relays or address lookup: the peers have to
    /// know each other's direct addresses. Used on a LAN and by the tests.
    ///
    /// # Errors
    /// [`NetError::Endpoint`] if binding fails.
    pub async fn bind_local(secret_key: iroh::SecretKey) -> Result<Self> {
        let inner = Endpoint::builder(presets::Minimal)
            .secret_key(secret_key)
            .alpns(alpn_list())
            .bind()
            .await
            .map_err(|e| NetError::Endpoint(e.to_string()))?;
        Ok(Self {
            inner,
            lan_only: false,
        })
    }

    /// Binds an endpoint that keeps to the local network and to VPNs
    /// (ADR 0195): no relay, no DHT, no DNS lookup, no port mapping on the
    /// router. Other machines are found from the addresses of an invite and by
    /// multicast DNS, which does not leave the network it is sent into.
    ///
    /// `port` is where a host listens, the same after every restart, so the
    /// addresses of an invite stay true. Taken by something else, or `None`
    /// for a node that hosts nothing, any free port does.
    ///
    /// # Errors
    /// [`NetError::Endpoint`] if binding fails.
    pub async fn bind_lan_only(secret_key: iroh::SecretKey, port: Option<u16>) -> Result<Self> {
        let failed = |e: &dyn std::fmt::Display| NetError::Endpoint(e.to_string());
        let builder = |port: u16| -> Result<EndpointBuilder> {
            Endpoint::builder(presets::Minimal)
                .secret_key(secret_key.clone())
                .alpns(alpn_list())
                .relay_mode(RelayMode::Disabled)
                .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
                .address_lookup(
                    iroh_mdns_address_lookup::MdnsAddressLookup::builder()
                        .addr_filter(lan_addr_filter()),
                )
                .clear_ip_transports()
                .bind_addr(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))
                .map_err(|e| failed(&e))?
                .bind_addr_with_opts(
                    SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)),
                    iroh::endpoint::BindOpts::default().set_is_required(false),
                )
                .map_err(|e| failed(&e))
        };
        let mut bound = None;
        if let Some(port) = port {
            match builder(port)?.bind().await {
                Ok(inner) => bound = Some(inner),
                Err(error) => {
                    tracing::warn!(port, %error, "the LAN port is taken: listening on any free one");
                }
            }
        }
        let inner = match bound {
            Some(inner) => inner,
            None => builder(0)?.bind().await.map_err(|e| failed(&e))?,
        };
        tracing::info!(sockets = ?inner.bound_sockets(), "transport: local network and VPN only");
        Ok(Self {
            inner,
            lan_only: true,
        })
    }

    /// Whether this endpoint keeps to the local network and VPNs (ADR 0195).
    #[must_use]
    pub const fn is_lan_only(&self) -> bool {
        self.lan_only
    }

    /// Local endpoint identity. In iroh 1.0 this is `EndpointId`, which is the
    /// same `PublicKey` the design doc calls `NodeId`.
    #[must_use]
    pub fn node_id(&self) -> lumepeer_core::NodeId {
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

    /// Where `peer` says it is **right now**, asked of the address-lookup
    /// services alone (ADR 0099).
    ///
    /// No connection is made and nothing reaches the far machine: this is the
    /// DNS and DHT half of a dial, run on its own so its answer can be had
    /// before anybody presses Connect. A saved host whose addresses were
    /// refreshed in the background starts its dial on an address that is
    /// minutes old rather than one that is a session old — which is the
    /// difference between hole-punching immediately and hole-punching after
    /// iroh has finished a lookup the user is waiting on.
    ///
    /// Only IP addresses come back. A relay URL is not somewhere this node
    /// can go directly, and the relay it would name is the *far* machine's
    /// choice of relay, which this side's own fleet has nothing to do with.
    ///
    /// `budget` bounds the whole call: the DHT answers when it answers, and a
    /// background refresh must never be the thing holding a task open.
    ///
    /// # Errors
    /// [`NetError::Endpoint`] when the endpoint is closed, and therefore has
    /// no lookup services left to ask.
    pub async fn locate(
        &self,
        peer: lumepeer_core::NodeId,
        budget: std::time::Duration,
    ) -> Result<Vec<std::net::SocketAddr>> {
        use n0_future::StreamExt as _;

        let lookup = self
            .inner
            .address_lookup()
            .map_err(|e| NetError::Endpoint(e.to_string()))?;
        let mut found: Vec<std::net::SocketAddr> = Vec::new();
        let collect = async {
            let mut items = std::pin::pin!(lookup.resolve(peer));
            // Every service is queried at once and each answer arrives as it
            // is produced, so this drains rather than taking the first: the
            // fast service is not always the one that knows where the host
            // moved to.
            while let Some(item) = items.next().await {
                let Ok(Ok(item)) = item else { continue };
                for addr in item.to_endpoint_addr().addrs {
                    if let iroh::TransportAddr::Ip(ip) = addr
                        && !found.contains(&ip)
                    {
                        found.push(ip);
                    }
                }
            }
        };
        // A lookup that runs out of budget keeps whatever it already has: a
        // partial answer is still a better dial than none, and this is the
        // one caller for which taking longer is never worth it.
        let _ = tokio::time::timeout(budget, collect).await;
        Ok(found)
    }

    /// Dials `addr` on the control ALPN. Media and file connections are opened
    /// separately and later, never as part of this one (§4.1).
    ///
    /// # Errors
    /// [`NetError::Dial`] if no connection can be established.
    pub async fn connect_control(&self, addr: impl Into<EndpointAddr>) -> Result<PeerConnection> {
        self.connect(addr, ALPN_CONTROL).await
    }

    /// Dials `addr` on one specific ALPN.
    ///
    /// # Errors
    /// [`NetError::Dial`] if no connection can be established.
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
            .map_err(|e| NetError::Dial(e.to_string()))
    }

    /// Accepts the next incoming connection, or `None` once the endpoint is
    /// closed. The ALPN is available on the returned connection and decides
    /// which channel it belongs to (§4.1).
    ///
    /// # Errors
    /// [`NetError::Io`] if the handshake of an incoming connection fails; the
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
    /// [`NetError::Io`] if the handshake fails.
    pub async fn finish_accept(incoming: iroh::endpoint::Incoming) -> Result<PeerConnection> {
        incoming
            .await
            .map(PeerConnection::from_iroh)
            .map_err(|e| NetError::Io(e.to_string()))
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
