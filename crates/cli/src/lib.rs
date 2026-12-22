//! What `lumepeer-cli` and the running application say to each other, and over
//! what (ADR 0194).
//!
//! The command line does nothing itself: it has no identity, no network and no
//! stores. It asks the application that is already running, through a channel
//! only the same user can open, and prints the answer. Everything it can ask
//! for is something the application's own main window can do; there is no
//! request that answers a consent dialog, changes a permission or reads a
//! password (§2.3, §8).
//!
//! The application links this library for [`protocol`] and [`channel`]; the
//! rest is the binary's.

pub mod args;
pub mod channel;
pub mod output;
pub mod protocol;
pub mod run;
