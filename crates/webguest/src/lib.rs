//! The guest of `lumepeer-guest` as a WebAssembly module, for the page that
//! opens a session without an installed application (ADR 0203).
//!
//! Only a bridge: what a guest does is in `lumepeer_guest::session`, what a
//! person sees is in `apps/desktop/src/web`. Control messages cross as the
//! JSON of the protocol's own types, so there is no third list of them.

#![warn(missing_docs)]

pub mod wire;

#[cfg(target_family = "wasm")]
pub mod page;
