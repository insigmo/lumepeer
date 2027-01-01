//! One connection with one peer, whichever transport carries it (design doc
//! §4.1; gap-tasks/21 task 2, ADR 0080).
//!
//! Two transports reach a host: the iroh endpoint of `crate::endpoint`, and
//! the obfuscated direct QUIC of `crate::obfuscated_endpoint` (ADR 0052).
//! Everything above them — the handshake, consent, grants, revoke, the lazy
//! `rd/file/1` — is identical, and had to stay identical: a second copy of the
//! session logic under a second transport is a second place for an
//! authorization bug to live, which §2.3 does not allow. So the two are
//! narrowed to this one type here, and nothing above it knows which it holds.
//!
//! It is deliberately thin. Both transports are the same QUIC implementation —
//! iroh's `Connection` and `noq`'s are both `noq`, and iroh re-exports `noq`'s
//! `SendStream`/`RecvStream` unchanged — so every stream operation below is
//! one `match` and a delegation, with no wrapper types of its own and nothing
//! copied on the way through.
//!
//! What is *not* uniform is where the two facts above the transport come from.
//! On iroh, the peer's `NodeId` and the negotiated ALPN are properties of the
//! connection. On the obfuscated transport they are read once out of the TLS
//! handshake by whoever built the connection (`crate::obfuscated_endpoint`)
//! and carried here, because `noq` has no notion of an endpoint identity of
//! its own.

use iroh::endpoint::Connection as IrohConnection;
use iroh_base::PublicKey as NodeId;

use crate::transport_error::{Result, TransportError};
use noq::{
    AcceptBi, AcceptUni, Connection as ObfuscatedConnection, ConnectionError, OpenBi, OpenUni,
    VarInt,
};

/// Which transport carries a [`PeerConnection`].
#[derive(Debug, Clone)]
enum Transport {
    /// The iroh endpoint: relay-capable, address-lookup-capable, and what
    /// every session used before the obfuscated transport existed.
    Iroh(IrohConnection),
    /// Direct obfuscated QUIC, never relayed (ADR 0052).
    Obfuscated(ObfuscatedConnection),
}

/// An established QUIC connection with one peer on one ALPN.
///
/// Cloning is cheap and shares the underlying connection, exactly as cloning
/// either wrapped type does: the connection lives as long as any handle does.
#[derive(Debug, Clone)]
pub struct PeerConnection {
    transport: Transport,
    peer: NodeId,
    alpn: Vec<u8>,
}

impl PeerConnection {
    /// Wraps a connection made or accepted through the iroh endpoint.
    ///
    /// The peer identity and ALPN are read off the connection here, once, so
    /// that reading them later costs nothing and cannot fail — the same shape
    /// the obfuscated side is forced into.
    #[must_use]
    pub fn from_iroh(connection: IrohConnection) -> Self {
        let peer = connection.remote_id();
        let alpn = connection.alpn().to_vec();
        Self {
            transport: Transport::Iroh(connection),
            peer,
            alpn,
        }
    }

    /// Wraps a connection made or accepted on the obfuscated transport.
    ///
    /// `peer` is the identity its TLS certificate proved and `alpn` the
    /// protocol its handshake negotiated; `crate::obfuscated_endpoint` reads
    /// both before calling this, since neither is something `noq` tracks.
    #[must_use]
    pub fn from_obfuscated(connection: ObfuscatedConnection, peer: NodeId, alpn: Vec<u8>) -> Self {
        Self {
            transport: Transport::Obfuscated(connection),
            peer,
            alpn,
        }
    }

    /// Authenticated identity of the peer at the other end (§7).
    ///
    /// Authenticated on both transports and by the same key: iroh's TLS binds
    /// the connection to the peer's endpoint key, and the obfuscated
    /// transport's certificates carry that same ed25519 identity, which is why
    /// one node has one `NodeId` however it was reached.
    #[must_use]
    pub const fn peer(&self) -> NodeId {
        self.peer
    }

    /// The negotiated ALPN, which decides the channel this connection carries
    /// ([`crate::Channel::from_alpn`], §4.1).
    #[must_use]
    pub fn alpn(&self) -> &[u8] {
        &self.alpn
    }

    /// Whether this connection is on the obfuscated transport rather than the
    /// iroh one.
    ///
    /// Only for reporting what a session is actually using — nothing may take
    /// a *decision* from it, because the transport says nothing about what a
    /// peer is allowed to do (§2.3).
    #[must_use]
    pub const fn is_obfuscated(&self) -> bool {
        matches!(self.transport, Transport::Obfuscated(_))
    }

    /// The underlying iroh connection, or `None` on the obfuscated transport.
    ///
    /// For the handful of diagnostics that are iroh's own — which of its paths
    /// are open, and through which relay. The obfuscated transport has no such
    /// notion: it is one direct path and never a relay (ADR 0052).
    #[must_use]
    pub const fn iroh(&self) -> Option<&IrohConnection> {
        match &self.transport {
            Transport::Iroh(connection) => Some(connection),
            Transport::Obfuscated(_) => None,
        }
    }

    /// Opens a bidirectional stream.
    #[must_use]
    pub fn open_bi(&self) -> OpenBi<'_> {
        match &self.transport {
            Transport::Iroh(connection) => connection.open_bi(),
            Transport::Obfuscated(connection) => connection.open_bi(),
        }
    }

    /// Accepts the next bidirectional stream the peer opens.
    #[must_use]
    pub fn accept_bi(&self) -> AcceptBi<'_> {
        match &self.transport {
            Transport::Iroh(connection) => connection.accept_bi(),
            Transport::Obfuscated(connection) => connection.accept_bi(),
        }
    }

    /// Opens a unidirectional stream.
    #[must_use]
    pub fn open_uni(&self) -> OpenUni<'_> {
        match &self.transport {
            Transport::Iroh(connection) => connection.open_uni(),
            Transport::Obfuscated(connection) => connection.open_uni(),
        }
    }

    /// Accepts the next unidirectional stream the peer opens.
    #[must_use]
    pub fn accept_uni(&self) -> AcceptUni<'_> {
        match &self.transport {
            Transport::Iroh(connection) => connection.accept_uni(),
            Transport::Obfuscated(connection) => connection.accept_uni(),
        }
    }

    /// The largest datagram the connection takes right now, or `None` when
    /// the peer does not take datagrams at all (RFC 9221; ADR 0189).
    ///
    /// Follows the path's discovered MTU, so it is read again for every frame.
    #[must_use]
    pub fn max_datagram_size(&self) -> Option<usize> {
        match &self.transport {
            Transport::Iroh(connection) => connection.max_datagram_size(),
            Transport::Obfuscated(connection) => connection.max_datagram_size(),
        }
    }

    /// Sends one unreliable datagram, waiting for room in the send buffer
    /// rather than dropping an older one queued there (ADR 0189): every
    /// datagram of a frame is part of it, and the frame is only worth sending
    /// whole.
    ///
    /// # Errors
    /// `noq`'s own reason, so a caller can tell a datagram the path no
    /// longer takes (`TooLarge`, after the MTU fell) from a connection that
    /// is gone.
    pub async fn send_datagram_wait(
        &self,
        data: Vec<u8>,
    ) -> core::result::Result<(), noq::SendDatagramError> {
        let data = bytes::Bytes::from(data);
        match &self.transport {
            Transport::Iroh(connection) => connection.send_datagram_wait(data).await,
            Transport::Obfuscated(connection) => connection.send_datagram_wait(data).await,
        }
    }

    /// Receives the next datagram the peer sent (ADR 0189).
    ///
    /// # Errors
    /// [`TransportError::Io`] once the connection has closed.
    pub async fn read_datagram(&self) -> Result<bytes::Bytes> {
        match &self.transport {
            Transport::Iroh(connection) => connection.read_datagram().await,
            Transport::Obfuscated(connection) => connection.read_datagram().await,
        }
        .map_err(|e| TransportError::Io(e.to_string()))
    }

    /// Closes the connection with an application close code (§18).
    pub fn close(&self, error_code: VarInt, reason: &[u8]) {
        match &self.transport {
            Transport::Iroh(connection) => connection.close(error_code, reason),
            Transport::Obfuscated(connection) => connection.close(error_code, reason),
        }
    }

    /// Waits until the connection is closed, by either side or by the network.
    pub async fn closed(&self) -> ConnectionError {
        match &self.transport {
            Transport::Iroh(connection) => connection.closed().await,
            Transport::Obfuscated(connection) => connection.closed().await,
        }
    }

    /// Whether the far side closed this connection with application close
    /// code `code` (§18). `false` while it is live, and for any other ending:
    /// a lost link, a timeout, or this side's own close.
    #[must_use]
    pub fn closed_by_peer_with(&self, code: u32) -> bool {
        matches!(
            self.close_reason(),
            Some(ConnectionError::ApplicationClosed(ref close)) if close.error_code == VarInt::from_u32(code)
        )
    }

    /// Whether the far side closed this connection deliberately, whichever
    /// code it used (§18).
    ///
    /// The distinction a guest needs after a connection it was waiting on
    /// ends: a peer that closed said something — it refused, it could not
    /// queue the request, it ended the session — and asking again only
    /// collects the same answer. A link that timed out, was reset, or failed
    /// at the transport said nothing at all, and is worth dialing again
    /// (ADR 0096). `false` while the connection is live and for this side's
    /// own close.
    #[must_use]
    pub fn closed_by_peer(&self) -> bool {
        matches!(
            self.close_reason(),
            Some(ConnectionError::ApplicationClosed(_))
        )
    }

    /// Why the connection closed, or `None` while it is still live.
    #[must_use]
    pub fn close_reason(&self) -> Option<ConnectionError> {
        match &self.transport {
            Transport::Iroh(connection) => connection.close_reason(),
            Transport::Obfuscated(connection) => connection.close_reason(),
        }
    }

    /// What QUIC itself knows about the path carrying this connection right
    /// now, or `None` while no path is selected.
    ///
    /// For diagnostics only — the statistics overlay and the host's periodic
    /// media log line. Nothing may take a decision from it, for the same reason
    /// nothing may take one from [`Self::is_obfuscated`].
    #[must_use]
    pub fn path_snapshot(&self) -> Option<PathSnapshot> {
        match &self.transport {
            Transport::Iroh(connection) => {
                let paths = connection.paths();
                let path = paths.iter().find(iroh::endpoint::Path::is_selected)?;
                Some(PathSnapshot::from_stats(&path.stats(), path.is_relay()))
            }
            // One direct path, and never a relay (ADR 0052).
            Transport::Obfuscated(connection) => connection
                .path_stats(noq::PathId::ZERO)
                .map(|stats| PathSnapshot::from_stats(&stats, false)),
        }
    }
}

/// One reading of a connection's selected QUIC path
/// ([`PeerConnection::path_snapshot`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathSnapshot {
    /// QUIC's own smoothed round trip on this path.
    pub rtt: std::time::Duration,
    /// Congestion window, in bytes.
    pub cwnd: u64,
    /// Packets this path has lost since it opened.
    pub lost_packets: u64,
    /// UDP datagrams this side has sent on this path since it opened, the
    /// count `lost_packets` is a share of (ADR 0189).
    pub sent_packets: u64,
    /// Times the congestion controller has backed off on this path.
    pub congestion_events: u64,
    /// The largest QUIC packet this path carries, as MTU discovery found it.
    pub current_mtu: u16,
    /// Whether the path goes through a relay rather than straight to the peer.
    pub relay: bool,
}

impl PathSnapshot {
    fn from_stats(stats: &noq::PathStats, relay: bool) -> Self {
        Self {
            rtt: stats.rtt,
            cwnd: stats.cwnd,
            lost_packets: stats.lost_packets,
            sent_packets: stats.udp_tx.datagrams,
            congestion_events: stats.congestion_events,
            current_mtu: stats.current_mtu,
            relay,
        }
    }
}
