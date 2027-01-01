//! `lumepeer-net` — Iroh endpoint, invite tickets, control streams, framing
//! and reconnect (design doc §4). Part of the application TCB: it authenticates
//! peers but never authorizes them; every authorization decision belongs to
//! `lumepeer-core` (§2.3).
//!
//! What is Lumepeer's own — protocols, key contexts, keystore names, relay
//! variables — is in [`app`] and reaches the transport as [`AppSettings`].
//!
//! In a browser (`wasm32-unknown-unknown`) only what a guest needs is here:
//! the modules gated below talk to sockets, disks or the DHT, which a page has
//! none of (ADR 0201).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod app;
pub mod connection;
pub mod constants;
#[cfg(not(target_family = "wasm"))]
pub mod dns;
pub mod endpoint;
pub mod error;
pub mod fec;
pub mod file_transfer;
pub mod framing;
pub mod lan;
#[cfg(not(target_family = "wasm"))]
pub mod loss_tolerant;
pub mod media;
#[cfg(not(target_family = "wasm"))]
pub mod nostr;
#[cfg(not(target_family = "wasm"))]
pub mod obfuscate;
#[cfg(not(target_family = "wasm"))]
pub mod obfuscated_endpoint;
pub mod peer_connection;
pub mod reconnect;
#[cfg(not(target_family = "wasm"))]
pub mod relay;
#[cfg(not(target_family = "wasm"))]
pub mod rendezvous;
#[cfg(not(target_family = "wasm"))]
pub mod run_as;
pub mod settings;
pub mod signed_ticket;
#[cfg(not(target_family = "wasm"))]
pub mod stun;
pub mod terminal;
pub mod ticket;
pub mod transport_error;
pub mod tunnel;
pub mod video_datagram;
#[cfg(not(target_family = "wasm"))]
pub mod wake;

/// The transport's keystore (`keystore.rs`), published as [`keystore`] with
/// Lumepeer's names filled in.
#[path = "keystore.rs"]
mod transport_keystore;

/// The platform keystore for the endpoint identity and the host's other
/// secrets (design doc §11.2), under Lumepeer's names and entries.
pub mod keystore {
    pub use crate::app::{
        AUDIT_SALT_ENTRY, IDENTITY_ENTRY, UNATTENDED_PASSWORD_ENTRY, UNATTENDED_ROLE_ENTRY,
        UNATTENDED_TOTP_ENTRY, load_or_create, open_keystore as open,
    };
    pub use crate::transport_keystore::*;
}

pub use app::{
    ALPN_CONTROL, ALPN_FILE, ALPN_MEDIA, ALPN_TERMINAL, ALPN_TUNNEL, ALPN_WAKE, LUMEPEER,
    SUPPORTED_ALPNS,
};
pub use connection::{
    Channel, ControlConnection, ControlReader, ControlWriter, HelloInfo, guest_handshake,
    guest_resume_handshake, host_handshake,
};
pub use endpoint::PeerEndpoint;
pub use error::{NetError, Result};
pub use media::{
    DATAGRAM_SWITCH, DatagramRequest, MediaFrameReader, MediaFrameWriter, STREAM_ACKS,
    STREAM_AUDIO, STREAM_DATAGRAMS, STREAM_MIC, STREAM_VIDEO, accept_audio_media_stream,
    accept_media_stream, accept_tagged_media_stream, check_media_frame_length,
    decode_audio_payload, decode_frame_ack, encode_audio_payload, encode_frame_ack,
    open_media_stream, open_tagged_media_stream,
};
pub use peer_connection::{PathSnapshot, PeerConnection};
pub use settings::{AppSettings, KeyContexts, KeystoreNames};
pub use ticket::InviteTicket;
pub use transport_error::TransportError;
