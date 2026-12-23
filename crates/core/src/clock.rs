//! The clock every portable crate reads (ADR 0201).
//!
//! `std::time::Instant::now` and `SystemTime::now` compile for
//! `wasm32-unknown-unknown` and panic when called. These are `std`'s own types
//! everywhere else and the browser's clock there, so code that may run in a
//! guest on a page takes its time from here and never from `std::time`.

pub use web_time::{Duration, Instant, SystemTime, UNIX_EPOCH};
