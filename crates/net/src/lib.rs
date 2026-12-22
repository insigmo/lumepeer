//! `lumepeer-net` — Iroh endpoint, invite tickets, control streams, framing
//! and reconnect (design doc §4). Part of the application TCB: it authenticates
//! peers but never authorizes them; every authorization decision belongs to
//! `lumepeer-core` (§2.3).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod connection;
pub mod dns;
pub mod endpoint;
pub mod error;
pub mod fec;
pub mod file_transfer;
pub mod framing;
pub mod keystore;
pub mod lan;
pub mod loss_tolerant;
pub mod media;
pub mod nostr;
pub mod obfuscate;
pub mod obfuscated_endpoint;
pub mod peer_connection;
pub mod reconnect;
pub mod relay;
pub mod rendezvous;
pub mod run_as;
pub mod stun;
pub mod terminal;
pub mod ticket;
pub mod tunnel;
pub mod video_datagram;
pub mod wake;

pub use connection::{
    Channel, ControlConnection, ControlReader, ControlWriter, HelloInfo, guest_handshake,
    guest_resume_handshake, host_handshake,
};
pub use endpoint::{
    ALPN_CONTROL, ALPN_FILE, ALPN_MEDIA, ALPN_TERMINAL, ALPN_TUNNEL, ALPN_WAKE, PeerEndpoint,
};
pub use error::{NetError, Result};
pub use media::{
    DATAGRAM_SWITCH, DatagramRequest, MediaFrameReader, MediaFrameWriter, STREAM_ACKS,
    STREAM_AUDIO, STREAM_DATAGRAMS, STREAM_MIC, STREAM_VIDEO, accept_audio_media_stream,
    accept_media_stream, accept_tagged_media_stream, check_media_frame_length,
    decode_audio_payload, decode_frame_ack, encode_audio_payload, encode_frame_ack,
    open_media_stream, open_tagged_media_stream,
};
pub use peer_connection::{PathSnapshot, PeerConnection};
pub use ticket::InviteTicket;
