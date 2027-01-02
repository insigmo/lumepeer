//! `lumepeer-net` — Lumepeer's side of the network: invites, control streams,
//! framing and reconnect (design doc §4). Part of the application TCB: it
//! authenticates peers but never authorizes them; every authorization decision
//! belongs to `lumepeer-core` (§2.3).
//!
//! The transport underneath is `knocknock`, which knows nothing of Lumepeer
//! (ADR 0220); its modules are re-exported here under the names they had in
//! this crate. What is Lumepeer's own — protocols, key contexts, keystore
//! names, relay variables — is in [`app`] and reaches the transport as
//! [`AppSettings`].
//!
//! In a browser (`wasm32-unknown-unknown`) only what a guest needs is here:
//! the modules gated below talk to sockets, disks or the DHT, which a page has
//! none of (ADR 0201).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod app;
pub mod connection;
pub mod error;
pub mod file_transfer;
pub mod framing;
pub mod media;
pub mod reconnect;
#[cfg(not(target_family = "wasm"))]
pub mod run_as;
pub mod terminal;
pub mod ticket;
pub mod tunnel;
#[cfg(not(target_family = "wasm"))]
pub mod wake;

pub use knocknock::{
    constants, endpoint, fec, lan, peer_connection, settings, signed_ticket, transport_error,
    video_datagram,
};
#[cfg(not(target_family = "wasm"))]
pub use knocknock::{
    dns, loss_tolerant, nostr, obfuscate, obfuscated_endpoint, relay, rendezvous, stun,
};

/// The platform keystore for the endpoint identity and the host's other
/// secrets (design doc §11.2), under Lumepeer's names and entries.
pub mod keystore {
    pub use crate::app::{
        AUDIT_SALT_ENTRY, IDENTITY_ENTRY, UNATTENDED_PASSWORD_ENTRY, UNATTENDED_ROLE_ENTRY,
        UNATTENDED_TOTP_ENTRY, load_or_create, open_keystore as open,
    };
    pub use knocknock::keystore::*;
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
pub use settings::{AppSettings, KeyContexts, KeyExchange, KeystoreNames, Traffic};
pub use ticket::InviteTicket;
pub use transport_error::TransportError;
