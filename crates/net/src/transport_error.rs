//! What the transport can fail with.
//!
//! Only what the transport itself does: sockets, invites, sealed datagrams
//! and the keystore. A product built on it has its own, wider error and turns
//! this one into it ([`crate::error::NetError`] for Lumepeer).

/// Errors of the transport: endpoints, invites, obfuscation and the keystore.
///
/// A protocol violation closes exactly one stream or connection; it never
/// panics and never tears down the process.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    /// Endpoint could not be created or bound.
    #[error("endpoint setup failed: {0}")]
    Endpoint(String),

    /// Dialing the peer failed.
    #[error("dial failed: {0}")]
    Dial(String),

    /// Stream I/O failed or the peer closed the connection.
    #[error("stream i/o failed: {0}")]
    Io(String),

    /// Invite ticket is expired, retired by the host, or its signature is
    /// invalid.
    #[error("invalid invite ticket")]
    InvalidTicket,

    /// Ticket string could not be decoded.
    #[error("malformed invite ticket encoding")]
    MalformedTicket,

    /// An obfuscated datagram could not be opened: too short, corrupt, padded
    /// wrong, or sealed under a different key (ADR 0051). The variant is
    /// deliberately opaque and carries no detail — the input is untrusted, so
    /// distinguishing the reasons would hand an observer a decryption oracle.
    /// The caller drops the datagram silently and keeps the connection, exactly
    /// as a QUIC stack drops a packet that fails its own authentication.
    #[error("obfuscated datagram rejected")]
    Obfuscation,

    /// Keystore is unavailable or refused the operation.
    #[error("keystore unavailable: {0}")]
    Keystore(String),
}

/// Convenience alias for transport results.
pub type Result<T> = core::result::Result<T, TransportError>;
