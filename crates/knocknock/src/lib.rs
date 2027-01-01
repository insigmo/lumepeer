//! `knocknock` — peer-to-peer transport on top of iroh: endpoints, signed
//! invites, the rendezvous that finds a host again, an obfuscated QUIC path,
//! video datagrams with forward error correction, and a keystore for the
//! identity.
//!
//! It authenticates peers and never authorizes them: what a connected peer may
//! do is the application's decision.
//!
//! Nothing here belongs to one product. The ALPNs, the key contexts, the
//! keystore names and the signalling event kind come in as [`AppSettings`],
//! which has no default, so that two products cannot end up sharing them by
//! accident. A relay is handed in by the caller: the crate reads no
//! environment and no build-time variable.
//!
//! In a browser (`wasm32-unknown-unknown`) only what a guest needs is here:
//! the modules gated below talk to sockets or the DHT, which a page has none
//! of.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod constants;
#[cfg(not(target_family = "wasm"))]
pub mod dns;
pub mod endpoint;
pub mod fec;
pub mod keystore;
pub mod lan;
#[cfg(not(target_family = "wasm"))]
pub mod loss_tolerant;
#[cfg(not(target_family = "wasm"))]
pub mod nostr;
#[cfg(not(target_family = "wasm"))]
pub mod obfuscate;
#[cfg(not(target_family = "wasm"))]
pub mod obfuscated_endpoint;
pub mod peer_connection;
#[cfg(not(target_family = "wasm"))]
pub mod relay;
#[cfg(not(target_family = "wasm"))]
pub mod rendezvous;
pub mod settings;
pub mod signed_ticket;
#[cfg(not(target_family = "wasm"))]
pub mod stun;
pub mod transport_error;
pub mod video_datagram;

/// The iroh this crate is built on. A product uses this one, so that the two
/// never diverge.
pub use iroh;

pub use endpoint::PeerEndpoint;
pub use peer_connection::{PathSnapshot, PeerConnection};
pub use settings::{AppSettings, KeyContexts, KeystoreNames};
pub use signed_ticket::{Ticket, TicketRegistry, TicketState, TicketTerms};
pub use transport_error::TransportError;
