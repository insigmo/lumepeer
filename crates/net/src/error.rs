//! Transport-level errors (design doc §6).

use lumepeer_core::CoreError;

use crate::transport_error::TransportError;

/// Errors of the Iroh endpoint, framing and reconnect layers.
///
/// A protocol violation closes exactly one stream or connection; it never
/// panics and never tears down the process (§2.4).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NetError {
    /// Endpoint could not be created or bound.
    #[error("endpoint setup failed: {0}")]
    Endpoint(String),

    /// Dialing the peer failed.
    #[error("dial failed: {0}")]
    Dial(String),

    /// Stream I/O failed or the peer closed the connection.
    #[error("stream i/o failed: {0}")]
    Io(String),

    /// Frame violated the wire format (§9.1).
    #[error("framing error: {0}")]
    Framing(#[from] CoreError),

    /// Invite ticket is expired, retired by the host, or its signature is
    /// invalid (§7, ADR 0016).
    #[error("invalid invite ticket")]
    InvalidTicket,

    /// An obfuscated datagram could not be opened: too short, corrupt, padded
    /// wrong, or sealed under a different key (task 17 Fase 2, ADR 0051). The
    /// variant is deliberately opaque and carries no detail — the input is
    /// untrusted, so distinguishing the reasons would hand an observer a
    /// decryption oracle. The caller drops the datagram silently and keeps the
    /// connection, exactly as a QUIC stack drops a packet that fails its own
    /// authentication.
    #[error("obfuscated datagram rejected")]
    Obfuscation,

    /// This node already holds a control connection to the host it was asked
    /// to dial. Guest-side only: a second dial would replace the live
    /// connection and its teardown would end the session that was working.
    #[error("already connected to this host")]
    AlreadyConnected,

    /// Ticket string could not be decoded.
    #[error("malformed invite ticket encoding")]
    MalformedTicket,

    /// Host cannot take another consent decision right now: the pending queue
    /// is full or the peer is rate limited (§8.1, §9.2). Raised on the host
    /// side to close a connection it can no longer make progress on, and on
    /// the guest side when that close ends its handshake.
    #[error("host cannot accept another consent request")]
    ConsentUnavailable,

    /// Reconnect came from a different peer or for a different session (§10).
    /// Raised on the host side to refuse a resume claim, and on the guest side
    /// when that refusal ends its handshake.
    #[error("reconnect rejected")]
    ReconnectRejected,

    /// The host is an older version that limits session time by the day, and
    /// today's is used up (ADR 0186). This version never sends it; raised on
    /// the guest side when that close ends its handshake.
    #[error("the host runs an older version with no session time left today")]
    FreeLimit,

    /// Keystore is unavailable or refused the operation (§11.2).
    #[error("keystore unavailable: {0}")]
    Keystore(String),

    /// The local endpoint has no address a peer could dial yet — it has not
    /// reached a relay and has no usable direct address either. Raised on the
    /// host side instead of issuing an invite nobody can act on (§7).
    #[error("this device is not reachable yet")]
    Offline,

    /// The host was not found on the local network or VPN, and that is the only
    /// place this dial could look (ADR 0195): one side of it keeps to them.
    #[error("the host was not found on the local network or VPN")]
    LanUnreachable,

    /// More than `MAX_CONCURRENT_FILE_TRANSFERS` transfers are active (§9.2).
    #[error("too many concurrent file transfers")]
    TooManyTransfers,

    /// Chunk for a transfer id that was never registered (§9.2).
    #[error("unknown file transfer")]
    UnknownTransfer,

    /// Chunk offset is not the resume point; chunks are strictly sequential.
    #[error("chunk gap: expected offset {expected}, got {got}")]
    ChunkGap {
        /// Offset the receiver had reached.
        expected: u64,
        /// Offset the chunk claimed.
        got: u64,
    },

    /// Chunk would extend the transfer past its announced size (§9.2).
    #[error("chunk overruns the announced file size")]
    ChunkOverrun,

    /// Chunk length outside `1..=FILE_CHUNK_MAX_BYTES` (§9.2, §3.2).
    #[error("file chunk size {0} outside 1..=FILE_CHUNK_MAX_BYTES")]
    ChunkTooLarge(usize),

    /// Transfer already ended; no further chunks are accepted.
    #[error("transfer already closed")]
    TransferClosed,

    /// Chunk accounting overflowed; treated as hostile input.
    #[error("offset arithmetic overflow")]
    Overflow,

    /// Peer stream ended mid-frame; the partial data must be discarded.
    #[error("peer closed the stream mid-{0}")]
    TruncatedStream(&'static str),
}

impl NetError {
    /// Whether a failed attempt is a **verdict** — something the far side decided
    /// about this guest, which asking again can only collect a second time (ADR
    /// 0050, ADR 0100).
    ///
    /// Four of them, and they are the whole list:
    ///
    /// * the invite does not decode, or does not verify — a different code is the
    ///   only thing that changes that;
    /// * this build and that host do not speak the same protocol major;
    /// * this node already holds a control connection to that host;
    /// * a resume was refused, which is §10's business and not a connect's;
    /// * the host said it has no way to admit this guest at all — nobody is at it
    ///   and it has no device password to check (ADR 0085 §2), or something else
    ///   on that machine holds the host role. It is the host speaking, and a
    ///   second ask collects the same sentence.
    ///
    /// Everything else is retried. That is the inversion ADR 0100 made: the list
    /// used to be the other way round — *only* `Dial` and `Io` were retried — so
    /// every failure nobody had classified landed in "give up", and a keystore
    /// that was busy, an endpoint that had not reached a relay yet, a datagram
    /// that failed its own authentication or a stream that ended mid-frame all
    /// reached the user as "the host refused the connection". None of those is a
    /// host refusing anything.
    #[must_use]
    pub const fn is_verdict(&self) -> bool {
        matches!(
            *self,
            Self::InvalidTicket
                | Self::MalformedTicket
                | Self::AlreadyConnected
                | Self::ReconnectRejected
                | Self::ConsentUnavailable
                | Self::FreeLimit
                | Self::Framing(CoreError::IncompatibleVersion { .. })
        )
    }
}

/// The transport's failure as the application's: one variant each, same text.
impl From<TransportError> for NetError {
    fn from(error: TransportError) -> Self {
        match error {
            TransportError::Endpoint(detail) => Self::Endpoint(detail),
            TransportError::Dial(detail) => Self::Dial(detail),
            TransportError::Io(detail) => Self::Io(detail),
            TransportError::InvalidTicket => Self::InvalidTicket,
            TransportError::MalformedTicket => Self::MalformedTicket,
            TransportError::Obfuscation => Self::Obfuscation,
            TransportError::Keystore(detail) => Self::Keystore(detail),
        }
    }
}

/// Convenience alias for net results.
pub type Result<T> = core::result::Result<T, NetError>;

/// Application-level close codes carried on QUIC stream/connection close (§18).
pub mod close_code {
    /// Frame length outside `1..=MAX_CONTROL_FRAME_BYTES` (§9.1).
    pub const FRAME_SIZE: &str = "FRAME_SIZE";
    /// Duplicate or skipped `seq` (§9.1).
    pub const REPLAY_OR_ORDER: &str = "REPLAY_OR_ORDER";
    /// Protocol major mismatch (§9.1).
    pub const INCOMPATIBLE_VERSION: &str = "IncompatibleVersion";
    /// Message could not be decoded.
    pub const MALFORMED: &str = "MALFORMED";
    /// Host cannot queue another consent decision (§8.1, §9.2).
    pub const CONSENT_UNAVAILABLE: &str = "CONSENT_UNAVAILABLE";
    /// This node is ending the connection on purpose, not reporting a fault
    /// (docs/bugs/02-connect-form.md task 3, docs/bugs/03-connection-list.md
    /// task 3).
    pub const NORMAL: &str = "NORMAL";
    /// The host has no session of this peer to resume under that id (§10).
    pub const RESUME_REFUSED: &str = "RESUME_REFUSED";
    /// A guest checked the host is there and asked for nothing (ADR 0127).
    pub const PRESENCE: &str = "PRESENCE";
    /// This process is restarting into an update (ADR 0148).
    pub const RESTARTING: &str = "RESTARTING";
    /// The closing side is an older version whose daily session time is used
    /// up (ADR 0186). Read, never sent.
    pub const FREE_LIMIT: &str = "FREE_LIMIT";
    /// The peer stopped reading its control stream (ADR 0180).
    pub const BACKLOG: &str = "BACKLOG";
}
