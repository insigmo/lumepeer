//! Obfuscated datagram codec for a serverless QUIC transport (task 17, Fase 2;
//! ADR 0051).
//!
//! Every UDP datagram of a session is wrapped in an `XChaCha20-Poly1305`
//! envelope keyed from the invite's shared secret, so on the wire it is uniform
//! random noise on a non-standard port: no QUIC Initial, no SNI, no ALPN, no
//! fixed header — nothing for signature DPI to key on. The key material is the
//! `invite_id` the two peers already exchange by hand, and the ticket that
//! carries it is signed by the host (`crate::ticket`), so the material is
//! authenticated before a byte is sealed with it.
//!
//! This module is the *codec* — the wire format and its keys. Wrapping a live
//! QUIC endpoint's socket with it is the endpoint-integration follow-up
//! (ADR 0051, §5): iroh 1.0.2 owns its UDP socket internally and exposes no
//! hook to wrap it, so there is no endpoint in this crate to attach the codec
//! to yet. Keeping the codec free of any endpoint type is what lets that
//! follow-up reuse it unchanged, whether it wires in through an iroh custom
//! transport or a forked IP transport.
//!
//! Obfuscation hides the traffic from an observer; it does not decide who is
//! allowed in. Consent and grants still live in `lumepeer-core`, and nothing
//! here widens a grant (task 17 trap; §2.3).

use std::collections::VecDeque;
use std::io::{self, IoSliceMut};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use crate::constants::{
    OBFUSCATE_PADDING_MAX_BYTES, OBFUSCATED_HOST_MOVE_QUIET_MS, QUIC_KEEPALIVE_SECS,
    QUIC_MAX_IDLE_TIMEOUT_SECS,
};
use chacha20poly1305::aead::{Aead as _, KeyInit as _};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use noq::udp::{RecvMeta, Transmit};
use noq::{AsyncUdpSocket, IdleTimeout, MtuDiscoveryConfig, TransportConfig, UdpSender, VarInt};
use rand::Rng as _;
use rand::RngExt as _;

use crate::settings::KeyContexts;
use crate::signed_ticket::INVITE_ID_BYTES;
use crate::transport_error::{Result, TransportError};

/// Bytes of the `XChaCha20-Poly1305` nonce that prefixes every datagram.
const NONCE_BYTES: usize = 24;
/// Bytes of the Poly1305 authentication tag the AEAD appends.
const TAG_BYTES: usize = 16;
/// Bytes of the little-endian payload-length header sealed inside the envelope.
const LEN_HEADER_BYTES: usize = 2;
/// Bytes the envelope adds to every datagram, before any padding.
const ENVELOPE_BYTES: usize = NONCE_BYTES + LEN_HEADER_BYTES + TAG_BYTES;
/// The largest QUIC packet [`Obfuscator::seal`] pads: QUIC's own minimum
/// packet size (RFC 9000 §14), which every handshake proves the path carries
/// with the padding on.
///
/// A larger packet exists only because MTU discovery found room for it, and
/// discovery measures the path with probes of exactly the size it then sends.
/// Padded at random, the probe that got through with a little padding licensed
/// a size that the next packet's larger padding pushed past the path: on an
/// ordinary 1500-byte path a share of every full packet of a picture never
/// left the host, and QUIC's black-hole detection took it for a lossy link —
/// packets of the very same size kept arriving (ADR 0153).
const PADDED_UP_TO_BYTES: usize = 1_200;
/// The largest QUIC packet MTU discovery may try on the obfuscated transport:
/// `noq`'s own bound of 1452, less the envelope, so a sealed packet is never
/// larger on the wire than a plain QUIC packet may be (ADR 0153).
#[allow(
    clippy::cast_possible_truncation,
    reason = "1452 less a 42-byte envelope, far inside u16"
)]
const MTU_UPPER_BOUND_BYTES: u16 = 1_452 - ENVELOPE_BYTES as u16;

/// Which way a datagram travels, naming the two independent keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Sealed by the host, opened by the guest.
    HostToGuest,
    /// Sealed by the guest, opened by the host.
    GuestToHost,
}

impl Direction {
    /// The KDF context of this direction's key. Distinct per direction, so a
    /// datagram captured in one direction can never be opened as the other and
    /// the two directions fail independently.
    const fn context(self, contexts: &KeyContexts) -> &'static str {
        match self {
            Self::HostToGuest => contexts.obfuscation_host_to_guest,
            Self::GuestToHost => contexts.obfuscation_guest_to_host,
        }
    }
}

/// Derives the datagram key for `direction` from the invite's shared secret.
///
/// Deterministic in `invite_id` and `direction`, so both peers derive the same
/// key for the same direction, and the two directions never collide. It is one
/// blake3 KDF call, the same primitive the file keystore uses to bind a key to
/// a context string (§11.2).
#[must_use]
pub fn derive_datagram_key(
    contexts: &KeyContexts,
    invite_id: &[u8; INVITE_ID_BYTES],
    direction: Direction,
) -> Key {
    Key::from(blake3::derive_key(direction.context(contexts), invite_id))
}

/// The pair of keys one peer holds: one to seal what it sends, one to open what
/// it receives. Host and guest hold mirror pairs, so each peer's send key is
/// the other's receive key.
#[derive(Clone)]
pub struct Obfuscator {
    seal_key: Key,
    open_key: Key,
}

impl std::fmt::Debug for Obfuscator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Key bytes never reach a log line.
        f.debug_struct("Obfuscator").finish_non_exhaustive()
    }
}

impl Obfuscator {
    /// Keys for the host: seals host-to-guest, opens guest-to-host.
    #[must_use]
    pub fn for_host(contexts: &KeyContexts, invite_id: &[u8; INVITE_ID_BYTES]) -> Self {
        Self {
            seal_key: derive_datagram_key(contexts, invite_id, Direction::HostToGuest),
            open_key: derive_datagram_key(contexts, invite_id, Direction::GuestToHost),
        }
    }

    /// Keys for the guest: seals guest-to-host, opens host-to-guest.
    #[must_use]
    pub fn for_guest(contexts: &KeyContexts, invite_id: &[u8; INVITE_ID_BYTES]) -> Self {
        Self {
            seal_key: derive_datagram_key(contexts, invite_id, Direction::GuestToHost),
            open_key: derive_datagram_key(contexts, invite_id, Direction::HostToGuest),
        }
    }

    /// Wraps one outgoing datagram as `nonce || AEAD(len || payload || pad)`.
    ///
    /// The nonce is fresh random per call, so two seals of the same payload
    /// differ on the wire. The padding is a fresh random length in
    /// `0..=OBFUSCATE_PADDING_MAX_BYTES`, sealed inside the envelope where it is
    /// indistinguishable from ciphertext, so it only blurs the datagram length
    /// and adds no header of its own. A payload larger than
    /// [`PADDED_UP_TO_BYTES`] gets none: it is sized to the path, and padding
    /// would make it too large for it.
    ///
    /// # Errors
    /// [`TransportError::Obfuscation`] if `payload` is larger than a `u16` length
    /// header can describe, or in the practically-unreachable case that the
    /// AEAD refuses an in-memory buffer. It is returned rather than unwrapped so
    /// this path can never panic.
    pub fn seal(&self, payload: &[u8]) -> Result<Vec<u8>> {
        // A QUIC datagram is far under u16::MAX; refuse anything that would not
        // fit the length header rather than truncating it silently.
        let payload_len = u16::try_from(payload.len()).map_err(|_| TransportError::Obfuscation)?;

        let mut rng = rand::rng();
        let mut nonce = [0u8; NONCE_BYTES];
        rng.fill_bytes(&mut nonce);

        let pad_len = if payload.len() > PADDED_UP_TO_BYTES {
            0
        } else {
            rng.random_range(0..=OBFUSCATE_PADDING_MAX_BYTES)
        };
        let mut padding = vec![0u8; pad_len];
        rng.fill_bytes(&mut padding);

        let mut frame = Vec::with_capacity(LEN_HEADER_BYTES + payload.len() + pad_len);
        frame.extend_from_slice(&payload_len.to_le_bytes());
        frame.extend_from_slice(payload);
        frame.extend_from_slice(&padding);

        let nonce_array: XNonce = nonce.into();
        let ciphertext = XChaCha20Poly1305::new(&self.seal_key)
            .encrypt(&nonce_array, frame.as_slice())
            .map_err(|_| TransportError::Obfuscation)?;

        let mut wire = Vec::with_capacity(NONCE_BYTES + ciphertext.len());
        wire.extend_from_slice(&nonce);
        wire.extend_from_slice(&ciphertext);
        Ok(wire)
    }

    /// Recovers the payload from one incoming datagram, or rejects it.
    ///
    /// Every failure — too short, bad tag (wrong key or tampered), or a length
    /// header that does not fit its own frame — returns the same opaque
    /// [`TransportError::Obfuscation`]. The input is untrusted: this never panics,
    /// never indexes unchecked, and gives an observer no way to tell the
    /// failures apart. The caller drops a rejected datagram and keeps the
    /// connection (task 17 trap; §2.4).
    ///
    /// # Errors
    /// [`TransportError::Obfuscation`] on any malformed or unauthenticated datagram.
    pub fn open(&self, wire: &[u8]) -> Result<Vec<u8>> {
        if wire.len() < NONCE_BYTES + TAG_BYTES {
            return Err(TransportError::Obfuscation);
        }
        let (nonce, ciphertext) = wire.split_at(NONCE_BYTES);
        let nonce = XNonce::try_from(nonce).map_err(|_| TransportError::Obfuscation)?;
        let frame = XChaCha20Poly1305::new(&self.open_key)
            .decrypt(&nonce, ciphertext)
            .map_err(|_| TransportError::Obfuscation)?;

        let len_bytes: [u8; LEN_HEADER_BYTES] = frame
            .get(..LEN_HEADER_BYTES)
            .and_then(|s| s.try_into().ok())
            .ok_or(TransportError::Obfuscation)?;
        let payload_len = usize::from(u16::from_le_bytes(len_bytes));
        frame
            .get(LEN_HEADER_BYTES..LEN_HEADER_BYTES + payload_len)
            .map(<[u8]>::to_vec)
            .ok_or(TransportError::Obfuscation)
    }
}

/// Byte capacity of the scratch buffer [`ObfuscatedSocket::poll_recv`] reads
/// one still-sealed wire datagram into before opening it (task 17
/// increment 1, ADR 0052).
///
/// Headroom above a typical path MTU (~1500 bytes) plus the codec's own
/// envelope overhead — nonce, AEAD tag, length header and up to
/// `OBFUSCATE_PADDING_MAX_BYTES` of padding — so an ordinary QUIC datagram
/// always arrives whole; `stun.rs` sizes its own read buffer the same way
/// (1500, with no obfuscation envelope to add).
const OBFUSCATED_DATAGRAM_MAX_BYTES: usize = 2048;

/// The most bytes one read can carry when the kernel glues datagrams together:
/// what fits the length field of an IP packet.
const COALESCED_READ_MAX_BYTES: usize = 65_536;

/// How many such reads one poll makes room for: each may hold dozens of
/// datagrams, and the room is kept as long as the socket.
const COALESCED_READS_PER_POLL: usize = 8;

/// Splits one received buffer into its individual datagrams.
///
/// A single [`RecvMeta`] can describe several datagrams coalesced by GRO,
/// laid out back to back in `stride`-sized slices with the last one possibly
/// shorter (§5.3 of the task). `len` and `stride` are untrusted metadata from
/// the inner socket, so both are bounds-checked rather than trusted: an
/// out-of-range `len` or a zero `stride` yields no datagrams instead of
/// panicking.
fn split_by_stride(raw: &[u8], len: usize, stride: usize) -> Vec<&[u8]> {
    let Some(bounded) = raw.get(..len) else {
        return Vec::new();
    };
    if stride == 0 {
        return Vec::new();
    }
    bounded.chunks(stride).collect()
}

/// A `noq::AsyncUdpSocket` that seals every outgoing datagram and opens every
/// incoming one with an [`Obfuscator`] (task 17 increment 1, ADR 0052).
///
/// Wraps whatever socket the caller's `noq::Runtime` produced — real UDP in
/// production, whatever a test substitutes — so a `noq::Endpoint` built on
/// this type sees ordinary QUIC datagrams while the wire underneath carries
/// only the codec's uniform ciphertext. Senders never segment
/// (`max_transmit_segments` is `1`; §10 of the task): obfuscation's random
/// padding makes every sealed datagram a different length, which segmented
/// sends assume never happens.
///
/// Receiving is the kernel's choice: Linux and Android glue a burst of
/// datagrams into one read (GRO) whatever this type would like, two of
/// different lengths included. They are taken apart here and handed on one by
/// one, so `max_receive_segments` is `1` for the caller.
pub struct ObfuscatedSocket {
    inner: Box<dyn AsyncUdpSocket>,
    /// Where the still-sealed reads go; made on the first poll and kept.
    wire: Vec<Vec<u8>>,
    /// Opened datagrams the caller had no room for yet, oldest first.
    opened: VecDeque<(Vec<u8>, RecvMeta)>,
    obfuscator: Obfuscator,
    stun_tap: Option<StunTap>,
    host_route: Option<HostRoute>,
}

impl ObfuscatedSocket {
    /// Wraps `inner`, sealing what it sends and opening what it receives with
    /// `obfuscator`.
    #[must_use]
    pub fn new(inner: Box<dyn AsyncUdpSocket>, obfuscator: Obfuscator) -> Self {
        Self {
            inner,
            wire: Vec::new(),
            opened: VecDeque::new(),
            obfuscator,
            stun_tap: None,
            host_route: None,
        }
    }

    /// Also hands STUN answers from the tap's reflectors to the tap instead of
    /// dropping them as noise (ADR 0113).
    #[must_use]
    pub fn with_stun_tap(mut self, tap: StunTap) -> Self {
        self.stun_tap = Some(tap);
        self
    }

    /// Puts the one host this socket talks to behind [`HostRoute::ALIAS`]
    /// (ADR 0134): a guest's socket.
    #[must_use]
    pub fn with_host_route(mut self, route: HostRoute) -> Self {
        self.host_route = Some(route);
        self
    }
}

/// Where a guest's host is right now, behind the one fixed address its QUIC
/// endpoint dials (ADR 0134).
///
/// `noq`, like every QUIC client, drops a packet from any address other than
/// the one it dialed: RFC 9000 lets only the client move. A host behind a NAT
/// that rebinds, or with a second uplink, *does* move — its packets arrive
/// from a new address, the guest's endpoint throws every one of them away,
/// and the session dies of silence although both machines are online. So on a
/// guest the endpoint never sees the host's real address. It dials
/// [`Self::ALIAS`]; the socket sends whatever is addressed there to wherever
/// the host is now, and hands every datagram that opens under the invite's
/// key to the endpoint as coming from the alias.
///
/// The address moves on two kinds of evidence. The host's own signed word
/// through the rendezvous ([`Self::point_at`]), and the host's packets
/// arriving from somewhere else once the current address has been silent for
/// [`OBFUSCATED_HOST_MOVE_QUIET_MS`] (the socket, on every datagram).
#[derive(Debug, Clone)]
pub struct HostRoute {
    state: Arc<Mutex<RouteState>>,
}

#[derive(Debug)]
struct RouteState {
    /// Where datagrams for the host go.
    addr: SocketAddr,
    /// When `addr` last delivered a datagram, or was pointed at.
    addr_heard: Instant,
    /// When any datagram from the host last arrived; `None` before the first.
    heard: Option<Instant>,
}

impl HostRoute {
    /// The address a guest's endpoint dials and sees its host at. From
    /// TEST-NET-1 (RFC 5737), so a datagram that ever went out to it by
    /// mistake would reach nobody.
    pub const ALIAS: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 1), 9));

    /// A route to a host last known at `addr`.
    #[must_use]
    pub fn new(addr: SocketAddr) -> Self {
        Self {
            state: Arc::new(Mutex::new(RouteState {
                addr,
                addr_heard: Instant::now(),
                heard: None,
            })),
        }
    }

    /// Where the host's datagrams go now.
    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .addr
    }

    /// Points the route at `addr`, which the host said it is at.
    pub fn point_at(&self, addr: SocketAddr) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.addr != addr {
            state.addr = addr;
            // A fresh address gets the same grace a live one has before the
            // host's packets from elsewhere can move the route off it.
            state.addr_heard = Instant::now();
        }
    }

    /// How long since anything at all arrived from the host; `None` before
    /// the first datagram.
    #[must_use]
    pub fn silent_for(&self) -> Option<Duration> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .heard
            .map(|heard| heard.elapsed())
    }

    /// Takes note of a datagram from the host arriving from `from` at `now`,
    /// following it there if the current address has gone quiet. Returns the
    /// address it moved from, if it moved.
    fn heard_from(&self, from: SocketAddr, now: Instant) -> Option<SocketAddr> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.heard = Some(now);
        if from == state.addr {
            state.addr_heard = now;
            return None;
        }
        let quiet = Duration::from_millis(OBFUSCATED_HOST_MOVE_QUIET_MS);
        if now.saturating_duration_since(state.addr_heard) < quiet {
            return None;
        }
        let was = state.addr;
        state.addr = from;
        state.addr_heard = now;
        Some(was)
    }
}

/// Where the reflexive address of an obfuscated socket goes once `noq` owns
/// the socket (ADR 0113).
///
/// A socket `noq` has wrapped is non-blocking and read by `noq` alone, so a
/// STUN query sent on it later can no longer wait for its own answer: the
/// answer arrives here, where it would otherwise fail to open and be dropped
/// as noise. Only a Binding success from one of the tap's reflectors is taken,
/// so a peer cannot move the address by sending STUN-shaped packets of its own.
#[derive(Debug, Clone)]
pub struct StunTap {
    servers: std::sync::Arc<std::sync::RwLock<Vec<SocketAddr>>>,
    addr: tokio::sync::watch::Sender<Option<SocketAddr>>,
}

impl StunTap {
    /// A tap for answers from `servers`, publishing on `addr`.
    #[must_use]
    pub fn new(
        servers: Vec<SocketAddr>,
        addr: tokio::sync::watch::Sender<Option<SocketAddr>>,
    ) -> Self {
        Self {
            servers: std::sync::Arc::new(std::sync::RwLock::new(servers)),
            addr,
        }
    }

    /// Replaces the reflectors whose answers are taken, for a caller that only
    /// learns them after the socket is wrapped (the guest resolves them off the
    /// actor thread, inside its dial).
    pub fn set_servers(&self, servers: Vec<SocketAddr>) {
        if let Ok(mut current) = self.servers.write() {
            *current = servers;
        }
    }

    /// The reflectors whose answers are taken; empty until they are set.
    #[must_use]
    pub fn servers(&self) -> Vec<SocketAddr> {
        self.servers
            .read()
            .map(|servers| servers.clone())
            .unwrap_or_default()
    }

    /// Publishes the address in `datagram` if it is a STUN answer from a
    /// tapped reflector; anything else is left alone.
    fn take(&self, from: SocketAddr, datagram: &[u8]) {
        if !self
            .servers
            .read()
            .is_ok_and(|servers| servers.contains(&from))
        {
            return;
        }
        let Some(mapped) = crate::stun::binding_success_addr(datagram) else {
            return;
        };
        self.addr.send_if_modified(|current| {
            let changed = *current != Some(mapped);
            *current = Some(mapped);
            changed
        });
    }
}

impl std::fmt::Debug for ObfuscatedSocket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Key bytes never reach a log line (as `Obfuscator`'s own `Debug`).
        f.debug_struct("ObfuscatedSocket").finish_non_exhaustive()
    }
}

impl AsyncUdpSocket for ObfuscatedSocket {
    fn create_sender(&self) -> Pin<Box<dyn UdpSender>> {
        Box::pin(ObfuscatedSender {
            inner: self.inner.create_sender(),
            obfuscator: self.obfuscator.clone(),
            host_route: self.host_route.clone(),
        })
    }

    fn poll_recv(
        &mut self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        if self.wire.is_empty() {
            // Room for whatever one read may bring: a read that does not fit
            // loses the rest of its datagrams.
            let (reads, bytes) = match self.inner.max_receive_segments().get() {
                1 => (bufs.len(), OBFUSCATED_DATAGRAM_MAX_BYTES),
                _ => (
                    bufs.len().min(COALESCED_READS_PER_POLL),
                    COALESCED_READ_MAX_BYTES,
                ),
            };
            self.wire = vec![vec![0u8; bytes]; reads];
        }
        loop {
            let mut out = 0usize;
            for (dest_buf, dest_meta) in bufs.iter_mut().zip(meta.iter_mut()) {
                // One that would not fit the caller's buffer is dropped rather
                // than truncated silently.
                let fitting = std::iter::from_fn(|| self.opened.pop_front())
                    .find(|(plain, _)| plain.len() <= dest_buf.len());
                let Some((plain, plain_meta)) = fitting else {
                    break;
                };
                if let Some(dest) = dest_buf.get_mut(..plain.len()) {
                    dest.copy_from_slice(&plain);
                }
                *dest_meta = plain_meta;
                out += 1;
            }
            if out > 0 {
                return Poll::Ready(Ok(out));
            }

            // Everything so far was noise, or there was nothing yet: poll the
            // inner socket rather than reporting a false `Ready(0)`.
            let mut wire_bufs: Vec<IoSliceMut<'_>> =
                self.wire.iter_mut().map(|b| IoSliceMut::new(b)).collect();
            let mut wire_meta = vec![RecvMeta::default(); wire_bufs.len()];
            let received = match self.inner.poll_recv(cx, &mut wire_bufs, &mut wire_meta) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(n)) => n,
            };
            drop(wire_bufs);

            for (raw, raw_meta) in self.wire.iter().zip(wire_meta.iter()).take(received) {
                for datagram in split_by_stride(raw, raw_meta.len, raw_meta.stride) {
                    let Ok(plain) = self.obfuscator.open(datagram) else {
                        // A STUN answer to this socket's own query (ADR 0113),
                        // or else forged, tampered, or sealed under a
                        // different key: untrusted input, dropped silently
                        // and the connection stays up (task 17 trap; §2.4).
                        if let Some(tap) = &self.stun_tap {
                            tap.take(raw_meta.addr, datagram);
                        }
                        continue;
                    };
                    let mut plain_meta = RecvMeta::default();
                    plain_meta.addr = match &self.host_route {
                        Some(route) => {
                            if let Some(was) = route.heard_from(raw_meta.addr, Instant::now()) {
                                tracing::info!(
                                    from = %was,
                                    to = %raw_meta.addr,
                                    "the host is talking from another address: following it there"
                                );
                            }
                            HostRoute::ALIAS
                        }
                        None => raw_meta.addr,
                    };
                    plain_meta.len = plain.len();
                    plain_meta.stride = plain.len();
                    plain_meta.dst_ip = raw_meta.dst_ip;
                    self.opened.push_back((plain, plain_meta));
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }

    fn max_receive_segments(&self) -> NonZeroUsize {
        NonZeroUsize::MIN
    }

    fn may_fragment(&self) -> bool {
        self.inner.may_fragment()
    }
}

/// The [`UdpSender`] half of [`ObfuscatedSocket`], sealing what it sends.
struct ObfuscatedSender {
    inner: Pin<Box<dyn UdpSender>>,
    obfuscator: Obfuscator,
    host_route: Option<HostRoute>,
}

impl std::fmt::Debug for ObfuscatedSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Key bytes never reach a log line (as `Obfuscator`'s own `Debug`).
        f.debug_struct("ObfuscatedSender").finish_non_exhaustive()
    }
}

impl UdpSender for ObfuscatedSender {
    fn poll_send(
        self: Pin<&mut Self>,
        transmit: &Transmit<'_>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        // Neither field needs structural pinning: the inner sender is
        // already independently pinned in its own `Box`, and `Obfuscator` has
        // nothing self-referential either, so `Self` is `Unpin`.
        let this = self.get_mut();
        let sealed = match this.obfuscator.seal(transmit.contents) {
            Ok(sealed) => sealed,
            Err(e) => return Poll::Ready(Err(io::Error::new(io::ErrorKind::InvalidInput, e))),
        };
        // GSO is off (`max_transmit_segments` below), so `transmit` is always
        // exactly one datagram; the padding inside `sealed` changes its
        // length, which is exactly why segmenting is not safe here (§10).
        let destination = match &this.host_route {
            Some(route) if transmit.destination == HostRoute::ALIAS => route.addr(),
            _ => transmit.destination,
        };
        let out = Transmit {
            destination,
            ecn: None,
            contents: &sealed,
            segment_size: None,
            src_ip: transmit.src_ip,
        };
        this.inner.as_mut().poll_send(&out, cx)
    }

    fn max_transmit_segments(&self) -> NonZeroUsize {
        NonZeroUsize::MIN
    }
}

/// Builds the `noq` transport configuration every obfuscated QUIC connection
/// on this transport must use (task 17 increment 1, ADR 0052).
///
/// Sets the mandatory keep-alive and its matching idle timeout from
/// [`QUIC_KEEPALIVE_SECS`]/[`QUIC_MAX_IDLE_TIMEOUT_SECS`]. Omitting the
/// keep-alive is the "false ~30 s disconnect" trap (§10): QUIC's own idle
/// timeout silently drops an otherwise healthy path, which was once mistaken
/// for a DPI drop (`project-lumepeer-quic-vs-relay-transport`).
#[must_use]
pub fn obfuscated_transport_config() -> TransportConfig {
    let mut config = TransportConfig::default();
    config.keep_alive_interval(Some(Duration::from_secs(QUIC_KEEPALIVE_SECS)));
    // `IdleTimeout::try_from(Duration)` is fallible only because a `VarInt`
    // tops out at 2^62-1 ms; `QUIC_MAX_IDLE_TIMEOUT_SECS` is nowhere close, so
    // building it from a millisecond `VarInt` directly (rather than
    // `unwrap`/`expect` on that impossible-in-practice error) keeps this
    // function panic-free without asserting something that cannot happen.
    let idle_timeout_ms =
        u32::try_from(QUIC_MAX_IDLE_TIMEOUT_SECS.saturating_mul(1000)).unwrap_or(u32::MAX);
    config.max_idle_timeout(Some(IdleTimeout::from(VarInt::from_u32(idle_timeout_ms))));
    // Room for the envelope on top of the largest packet (ADR 0153).
    let mut mtu_discovery = MtuDiscoveryConfig::default();
    mtu_discovery.upper_bound(MTU_UPPER_BOUND_BYTES);
    config.mtu_discovery_config(Some(mtu_discovery));
    // Cubic, deaf to losses that do not look like a queue (ADR 0144).
    config.congestion_controller_factory(std::sync::Arc::new(
        crate::loss_tolerant::LossTolerantConfig::default(),
    ));
    config
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::future::poll_fn;
    use std::net::UdpSocket;
    use std::sync::Arc;
    use std::time::Duration;

    use noq::rustls::RootCertStore;
    use noq::rustls::pki_types::PrivateKeyDer;
    use noq::{ClientConfig, Endpoint, EndpointConfig, Runtime, ServerConfig, TokioRuntime};

    use super::*;

    const INVITE: [u8; INVITE_ID_BYTES] = [0x5a; INVITE_ID_BYTES];
    const CONTEXTS: KeyContexts = crate::settings::TEST_SETTINGS.key_contexts;

    /// Fase 4: key derivation is deterministic in the invite id and differs by
    /// direction.
    #[test]
    fn key_derivation_is_deterministic_and_direction_specific() {
        let h2g = derive_datagram_key(&CONTEXTS, &INVITE, Direction::HostToGuest);
        let g2h = derive_datagram_key(&CONTEXTS, &INVITE, Direction::GuestToHost);
        // Same inputs, same key.
        assert_eq!(
            h2g,
            derive_datagram_key(&CONTEXTS, &INVITE, Direction::HostToGuest)
        );
        // Different direction, different key.
        assert_ne!(h2g, g2h);
        // Different invite, different key.
        let other = [0xa5; INVITE_ID_BYTES];
        assert_ne!(
            h2g,
            derive_datagram_key(&CONTEXTS, &other, Direction::HostToGuest)
        );
    }

    /// Fase 4: seal -> open recovers the exact bytes across a mirror key pair,
    /// in both directions.
    #[test]
    fn round_trip_recovers_the_payload_both_ways() {
        let host = Obfuscator::for_host(&CONTEXTS, &INVITE);
        let guest = Obfuscator::for_guest(&CONTEXTS, &INVITE);

        let up = b"host to guest control frame";
        assert_eq!(guest.open(&host.seal(up).unwrap()).unwrap(), up);

        let down = b"guest to host reply";
        assert_eq!(host.open(&guest.seal(down).unwrap()).unwrap(), down);

        // Empty and MTU-sized payloads survive too.
        assert_eq!(guest.open(&host.seal(b"").unwrap()).unwrap(), b"");
        let big = vec![0x42u8; 1200];
        assert_eq!(guest.open(&host.seal(&big).unwrap()).unwrap(), big);
    }

    /// Fase 4: the nonce works — two seals of one payload differ on the wire.
    #[test]
    fn two_seals_of_one_payload_differ_on_the_wire() {
        let host = Obfuscator::for_host(&CONTEXTS, &INVITE);
        let first = host.seal(b"same bytes").unwrap();
        let second = host.seal(b"same bytes").unwrap();
        assert_ne!(first, second);
    }

    /// Fase 4 (negative): a datagram under the wrong key is rejected, silently
    /// and without panic. A peer holding a different invite is the wrong key.
    #[test]
    fn wrong_key_is_rejected_without_panic() {
        let host = Obfuscator::for_host(&CONTEXTS, &INVITE);
        let stranger = Obfuscator::for_host(&CONTEXTS, &[0x11; INVITE_ID_BYTES]);
        let sealed = host.seal(b"secret").unwrap();
        assert!(matches!(
            stranger.open(&sealed),
            Err(TransportError::Obfuscation)
        ));
    }

    /// A peer cannot open a datagram it sealed itself: the send and receive keys
    /// are the two different directional keys, so its own traffic is not in its
    /// open direction.
    #[test]
    fn a_peer_does_not_open_its_own_direction() {
        let host = Obfuscator::for_host(&CONTEXTS, &INVITE);
        let sealed = host.seal(b"upstream").unwrap();
        assert!(matches!(
            host.open(&sealed),
            Err(TransportError::Obfuscation)
        ));
    }

    /// Tampering with any byte fails authentication.
    #[test]
    fn a_tampered_datagram_is_rejected() {
        let host = Obfuscator::for_host(&CONTEXTS, &INVITE);
        let guest = Obfuscator::for_guest(&CONTEXTS, &INVITE);
        let mut sealed = host.seal(b"authentic").unwrap();
        let last = sealed.len() - 1;
        sealed[last] ^= 0x01;
        assert!(matches!(
            guest.open(&sealed),
            Err(TransportError::Obfuscation)
        ));
    }

    /// Untrusted junk of any length is rejected, never panics — including
    /// inputs shorter than the nonce-plus-tag floor.
    #[test]
    fn short_and_random_input_never_panics() {
        let guest = Obfuscator::for_guest(&CONTEXTS, &INVITE);
        for len in 0..64 {
            let junk = vec![0x7fu8; len];
            assert!(matches!(
                guest.open(&junk),
                Err(TransportError::Obfuscation)
            ));
        }
    }

    /// Fase 4 (integration): two peers exchange a sealed message in both
    /// directions over a real UDP socket pair, proving the wire format survives
    /// an actual send/recv with the mirror key setup. (The QUIC endpoint that
    /// would sit above this socket is the endpoint-integration follow-up,
    /// ADR 0051 §5; this exercises the datagram layer end to end without it.)
    #[test]
    fn obfuscated_datagrams_cross_a_real_udp_pair() {
        let host_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let guest_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        host_sock
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        guest_sock
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let host_addr = host_sock.local_addr().unwrap();
        let guest_addr = guest_sock.local_addr().unwrap();

        let host = Obfuscator::for_host(&CONTEXTS, &INVITE);
        let guest = Obfuscator::for_guest(&CONTEXTS, &INVITE);

        // host -> guest
        host_sock
            .send_to(&host.seal(b"ping").unwrap(), guest_addr)
            .unwrap();
        let mut buf = [0u8; 2048];
        let (n, from) = guest_sock.recv_from(&mut buf).unwrap();
        assert_eq!(from, host_addr);
        assert_eq!(guest.open(&buf[..n]).unwrap(), b"ping");

        // guest -> host
        guest_sock
            .send_to(&guest.seal(b"pong").unwrap(), host_addr)
            .unwrap();
        let (n, _) = host_sock.recv_from(&mut buf).unwrap();
        assert_eq!(host.open(&buf[..n]).unwrap(), b"pong");
    }

    async fn send_datagram(
        socket: &ObfuscatedSocket,
        destination: SocketAddr,
        payload: &[u8],
    ) -> io::Result<()> {
        let mut sender = socket.create_sender();
        let transmit = Transmit {
            destination,
            ecn: None,
            contents: payload,
            segment_size: None,
            src_ip: None,
        };
        poll_fn(|cx| sender.as_mut().poll_send(&transmit, cx)).await
    }

    async fn recv_datagram(socket: &mut ObfuscatedSocket) -> io::Result<(SocketAddr, Vec<u8>)> {
        let mut storage = [0u8; 2048];
        let mut bufs = [IoSliceMut::new(&mut storage)];
        let mut meta = [RecvMeta::default()];
        poll_fn(|cx| socket.poll_recv(cx, &mut bufs, &mut meta)).await?;
        Ok((meta[0].addr, bufs[0][..meta[0].len].to_vec()))
    }

    /// Fase 4 (task 17 increment 1, §7.1, mandatory): `ObfuscatedSocket`
    /// exercised through the real `noq::AsyncUdpSocket`/`UdpSender` trait
    /// methods (not the codec directly, unlike
    /// `obfuscated_datagrams_cross_a_real_udp_pair` above) — a bare socket
    /// standing in for an observer sees ciphertext, not the plaintext, and
    /// two wrapped sockets recover the exact payload in both directions.
    #[tokio::test]
    async fn obfuscated_socket_hides_the_wire_and_round_trips_both_ways() {
        let runtime: Arc<dyn Runtime> = Arc::new(TokioRuntime);

        let mut host = ObfuscatedSocket::new(
            runtime
                .wrap_udp_socket(UdpSocket::bind("127.0.0.1:0").unwrap())
                .unwrap(),
            Obfuscator::for_host(&CONTEXTS, &INVITE),
        );
        let mut guest = ObfuscatedSocket::new(
            runtime
                .wrap_udp_socket(UdpSocket::bind("127.0.0.1:0").unwrap())
                .unwrap(),
            Obfuscator::for_guest(&CONTEXTS, &INVITE),
        );
        let host_addr = host.local_addr().unwrap();
        let guest_addr = guest.local_addr().unwrap();

        // A bare socket standing where `guest` would be sees the wire bytes,
        // not the plaintext: this is obfuscation, not just relaying.
        let sniffer = UdpSocket::bind("127.0.0.1:0").unwrap();
        sniffer
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let sniffer_addr = sniffer.local_addr().unwrap();
        send_datagram(&host, sniffer_addr, b"sniff me")
            .await
            .unwrap();
        let mut wire_buf = [0u8; 2048];
        let (n, _) = sniffer.recv_from(&mut wire_buf).unwrap();
        assert_ne!(&wire_buf[..n], b"sniff me");
        assert!(n > b"sniff me".len(), "envelope must add nonce/tag/padding");

        // host -> guest
        send_datagram(&host, guest_addr, b"ping").await.unwrap();
        let (from, plain) = recv_datagram(&mut guest).await.unwrap();
        assert_eq!(from, host_addr);
        assert_eq!(plain, b"ping");

        // guest -> host
        send_datagram(&guest, host_addr, b"pong").await.unwrap();
        let (from, plain) = recv_datagram(&mut host).await.unwrap();
        assert_eq!(from, guest_addr);
        assert_eq!(plain, b"pong");
    }

    /// A Binding success whose `XOR-MAPPED-ADDRESS` is 192.0.2.1:32853 (the
    /// RFC 5769 §2.2 sample).
    fn stun_success() -> Vec<u8> {
        let mut msg = vec![0x01, 0x01, 0x00, 0x0c, 0x21, 0x12, 0xa4, 0x42];
        msg.extend_from_slice(&[0x5a; 12]);
        msg.extend_from_slice(&[0x00, 0x20, 0x00, 0x08]);
        msg.extend_from_slice(&[0x00, 0x01, 0xa1, 0x47, 0xe1, 0x12, 0xa6, 0x43]);
        msg
    }

    /// A socket whose kernel hands over datagrams glued together, as Linux and
    /// Android do with what a network card receives in one burst (UDP GRO).
    #[derive(Debug)]
    struct Coalescing {
        /// Reads still to come: the glued bytes, and the length of each
        /// datagram in them but the last.
        reads: std::collections::VecDeque<(Vec<u8>, usize)>,
    }

    impl AsyncUdpSocket for Coalescing {
        fn create_sender(&self) -> Pin<Box<dyn UdpSender>> {
            unreachable!("nothing is sent here")
        }

        fn poll_recv(
            &mut self,
            _cx: &mut Context<'_>,
            bufs: &mut [IoSliceMut<'_>],
            meta: &mut [RecvMeta],
        ) -> Poll<io::Result<usize>> {
            let Some((bytes, stride)) = self.reads.pop_front() else {
                return Poll::Pending;
            };
            // What does not fit is gone, as with `recvmsg`.
            let len = bytes.len().min(bufs[0].len());
            bufs[0][..len].copy_from_slice(&bytes[..len]);
            meta[0] = RecvMeta::default();
            meta[0].addr = SocketAddr::from(([127, 0, 0, 1], 9));
            meta[0].len = len;
            meta[0].stride = stride;
            Poll::Ready(Ok(1))
        }

        fn local_addr(&self) -> io::Result<SocketAddr> {
            Ok(SocketAddr::from(([127, 0, 0, 1], 10)))
        }

        fn max_receive_segments(&self) -> NonZeroUsize {
            NonZeroUsize::new(64).unwrap()
        }

        fn may_fragment(&self) -> bool {
            false
        }
    }

    /// ADR 0208: every datagram of a burst the kernel glued together arrives,
    /// also when the caller has room for fewer of them than came.
    #[tokio::test]
    async fn datagrams_glued_together_by_the_kernel_all_arrive() {
        let host = Obfuscator::for_host(&CONTEXTS, &INVITE);
        // One length for all but the last, which is what the kernel glues.
        let stride = host.seal(&[0; 1400]).unwrap().len();
        let mut glued = Vec::new();
        for number in 0..40u8 {
            let sealed = loop {
                let sealed = host.seal(&[number; 1400]).unwrap();
                if sealed.len() == stride {
                    break sealed;
                }
            };
            glued.extend_from_slice(&sealed);
        }
        let mut guest = ObfuscatedSocket::new(
            Box::new(Coalescing {
                reads: [(glued, stride)].into(),
            }),
            Obfuscator::for_guest(&CONTEXTS, &INVITE),
        );

        let mut arrived = Vec::new();
        while arrived.len() < 40 {
            let mut storage = vec![vec![0u8; 1500]; 3];
            let mut bufs: Vec<_> = storage.iter_mut().map(|b| IoSliceMut::new(b)).collect();
            let mut meta = [RecvMeta::default(); 3];
            let polled = poll_fn(|cx| {
                Poll::Ready(match guest.poll_recv(cx, &mut bufs, &mut meta) {
                    Poll::Ready(received) => Some(received.unwrap()),
                    Poll::Pending => None,
                })
            })
            .await;
            let Some(received) = polled else { break };
            for (buf, meta) in storage.iter().zip(&meta).take(received) {
                assert_eq!(meta.len, 1400);
                arrived.push(buf[0]);
            }
        }
        assert_eq!(arrived, (0..40).collect::<Vec<u8>>());
    }

    /// ADR 0113: a STUN answer from a tapped reflector reaches the tap and
    /// never `noq`; the same bytes from anyone else move nothing, and sealed
    /// traffic still flows past the tap untouched.
    #[tokio::test]
    async fn the_stun_tap_takes_reflector_answers_and_nothing_else() {
        let runtime: Arc<dyn Runtime> = Arc::new(TokioRuntime);
        let reflector = UdpSocket::bind("127.0.0.1:0").unwrap();
        let stranger = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (tx, rx) = tokio::sync::watch::channel(None);
        let mut guest = ObfuscatedSocket::new(
            runtime
                .wrap_udp_socket(UdpSocket::bind("127.0.0.1:0").unwrap())
                .unwrap(),
            Obfuscator::for_guest(&CONTEXTS, &INVITE),
        )
        .with_stun_tap(StunTap::new(vec![reflector.local_addr().unwrap()], tx));
        let guest_addr = guest.local_addr().unwrap();

        stranger.send_to(&stun_success(), guest_addr).unwrap();
        reflector.send_to(&stun_success(), guest_addr).unwrap();
        let host = Obfuscator::for_host(&CONTEXTS, &INVITE);
        stranger
            .send_to(&host.seal(b"after").unwrap(), guest_addr)
            .unwrap();

        // The stranger's STUN packet fails to open and is dropped, the
        // reflector's goes to the tap: the first datagram `noq` sees is the
        // sealed one.
        let (from, plain) = recv_datagram(&mut guest).await.unwrap();
        assert_eq!(from, stranger.local_addr().unwrap());
        assert_eq!(plain, b"after");
        assert_eq!(*rx.borrow(), Some("192.0.2.1:32853".parse().unwrap()));
    }

    /// Fase 4 (task 17 increment 1, §7.2; the readiness criterion of §3
    /// requires this one specifically): two real `noq::Endpoint`s, each built
    /// on an `ObfuscatedSocket` via `new_with_abstract_socket`, complete a
    /// QUIC handshake and exchange a message on a bidirectional stream in
    /// both directions — proving actual QUIC works end to end over the
    /// obfuscated transport, not just the socket wrapper alone.
    #[tokio::test]
    async fn quic_over_the_obfuscated_socket_exchanges_a_message_both_ways() {
        let runtime: Arc<dyn Runtime> = Arc::new(TokioRuntime);

        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let key = PrivateKeyDer::Pkcs8(cert.signing_key.serialize_der().into());
        let mut server_config =
            ServerConfig::with_single_cert(vec![cert.cert.der().clone()], key).unwrap();
        server_config.transport_config(Arc::new(obfuscated_transport_config()));

        let mut roots = RootCertStore::empty();
        roots.add(cert.cert.der().clone()).unwrap();
        let mut client_config = ClientConfig::with_root_certificates(Arc::new(roots)).unwrap();
        client_config.transport_config(Arc::new(obfuscated_transport_config()));

        let host_socket: Box<dyn AsyncUdpSocket> = Box::new(ObfuscatedSocket::new(
            runtime
                .wrap_udp_socket(UdpSocket::bind("127.0.0.1:0").unwrap())
                .unwrap(),
            Obfuscator::for_host(&CONTEXTS, &INVITE),
        ));
        let guest_socket: Box<dyn AsyncUdpSocket> = Box::new(ObfuscatedSocket::new(
            runtime
                .wrap_udp_socket(UdpSocket::bind("127.0.0.1:0").unwrap())
                .unwrap(),
            Obfuscator::for_guest(&CONTEXTS, &INVITE),
        ));

        let host = Endpoint::new_with_abstract_socket(
            EndpointConfig::default(),
            Some(server_config),
            host_socket,
            runtime.clone(),
        )
        .unwrap();
        let guest = Endpoint::new_with_abstract_socket(
            EndpointConfig::default(),
            None,
            guest_socket,
            runtime,
        )
        .unwrap();
        guest.set_default_client_config(client_config);

        let host_addr = host.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let connection = host.accept().await.unwrap().await.unwrap();
            let (mut send, mut recv) = connection.accept_bi().await.unwrap();
            let request = recv.read_to_end(1024).await.unwrap();
            assert_eq!(request, b"ping from guest");
            send.write_all(b"pong from host").await.unwrap();
            send.finish().unwrap();
            // Keep the connection alive until the client is done with it and
            // closes it; dropping the handle here would trigger an implicit
            // close(0, "") that could race the client's read of the reply
            // just written.
            connection.closed().await;
        });

        let connection = guest
            .connect(host_addr, "localhost")
            .unwrap()
            .await
            .unwrap();
        let (mut send, mut recv) = connection.open_bi().await.unwrap();
        send.write_all(b"ping from guest").await.unwrap();
        send.finish().unwrap();
        let reply = recv.read_to_end(1024).await.unwrap();
        assert_eq!(reply, b"pong from host");
        connection.close(0u32.into(), b"done");

        server.await.unwrap();
    }

    /// ADR 0134: the route follows the host's packets to a new address only
    /// once the address it is on has gone quiet, so a datagram replayed from
    /// elsewhere cannot pull a path away while the host is talking on it.
    #[test]
    fn the_route_moves_to_a_new_address_only_once_the_old_one_is_quiet() {
        let old: SocketAddr = "203.0.113.1:1000".parse().unwrap();
        let new: SocketAddr = "203.0.113.2:2000".parse().unwrap();
        let route = HostRoute::new(old);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let quiet = OBFUSCATED_HOST_MOVE_QUIET_MS;

        assert_eq!(route.silent_for(), None, "nothing has been heard yet");
        assert_eq!(route.heard_from(old, at(0)), None);
        assert_eq!(
            route.heard_from(new, at(quiet / 2)),
            None,
            "the old address is live"
        );
        assert_eq!(route.addr(), old);

        assert_eq!(route.heard_from(new, at(quiet + 1)), Some(old));
        assert_eq!(route.addr(), new);
        assert!(route.silent_for().is_some());

        // Straight back is held off the same way.
        assert_eq!(route.heard_from(old, at(quiet + 2)), None);
        assert_eq!(route.addr(), new);
    }

    /// ADR 0134: the host's own word moves the route at once, and gives the
    /// address it names the same grace a live one has.
    #[test]
    fn the_host_pointing_elsewhere_moves_the_route_at_once() {
        let old: SocketAddr = "203.0.113.1:1000".parse().unwrap();
        let said: SocketAddr = "203.0.113.3:3000".parse().unwrap();
        let route = HostRoute::new(old);
        route.point_at(said);
        assert_eq!(route.addr(), said);
        assert_eq!(
            route.heard_from(old, Instant::now()),
            None,
            "a stale address must not take the route back within the grace"
        );
        assert_eq!(route.addr(), said);
    }
}
