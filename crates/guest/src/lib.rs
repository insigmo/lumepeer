//! The guest half of a session, on every machine a guest runs on: desktop,
//! phone, browser (design doc §4.1, §9; ADR 0201).
//!
//! Nothing here opens a window, reads a disk or decodes a picture. Encoded
//! frames and Opus packets come out, input and files go in, and the front end
//! does the rest with what its platform gives it. Tasks and timers run through
//! `n0-future`, time comes from `lumepeer_core::clock` and the guest's key is
//! kept behind [`identity::IdentityStore`], so the same code builds for
//! `wasm32-unknown-unknown`, Android and iOS.
//!
//! The guest never authorizes anything (§2.3): the host decides, and this only
//! reports what it decided.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod files;
pub mod identity;
pub mod picture;
pub mod reception;
pub mod route;
pub mod session;

use std::pin::Pin;

/// `Send` where tasks move between threads, nothing in a browser, whose
/// objects never leave the thread that made them.
#[cfg(not(target_family = "wasm"))]
pub trait MaybeSend: Send {}
#[cfg(not(target_family = "wasm"))]
impl<T: Send + ?Sized> MaybeSend for T {}
/// `Send` where tasks move between threads, nothing in a browser, whose
/// objects never leave the thread that made them.
#[cfg(target_family = "wasm")]
pub trait MaybeSend {}
#[cfg(target_family = "wasm")]
impl<T: ?Sized> MaybeSend for T {}

/// What a platform's own asynchronous call returns.
#[cfg(not(target_family = "wasm"))]
pub type Pending<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
/// What a platform's own asynchronous call returns.
#[cfg(target_family = "wasm")]
pub type Pending<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;
