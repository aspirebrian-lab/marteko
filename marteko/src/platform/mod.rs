//! The platform: everything Marteko needs from the outside world.
//!
//! - In the browser (`wasm32`), `wasm.rs` forwards each call to
//!   `assets/marteko.js` through a handful of imported functions.
//! - Everywhere else (tests, the server), `native.rs` applies DOM commands to
//!   an in-memory document and records network calls, so tests can answer
//!   them by hand.
//!
//! Replies coming back (a network response, a timer, an event) arrive in
//! `bridge.rs`, which finds the right callback and runs it.

pub(crate) mod bridge;

#[cfg(any(target_arch = "wasm32", marteko_check_wasm))]
#[allow(dead_code)]
pub(crate) mod wasm;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod native;

#[cfg(target_arch = "wasm32")]
pub(crate) use wasm::*;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use native::*;

#[derive(Clone, Copy, Debug)]
pub(crate) enum LogLevel {
    Info = 0,
    Warn = 1,
    Error = 2,
}
