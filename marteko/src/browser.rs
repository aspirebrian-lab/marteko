//! Small browser services: timers, local storage, time and logging.

use crate::platform::{self, LogLevel, bridge};

/// True in the browser, false on the server (and in tests). Use it to skip
/// things that only make sense in a browser, like opening a live stream.
pub fn is_browser() -> bool {
    cfg!(target_arch = "wasm32")
}

/// Runs `f` once after `ms` milliseconds. Cancelled automatically when the
/// current owner is disposed.
pub fn set_timeout(ms: u32, f: impl FnOnce() + 'static) {
    let id = bridge::register_timer(f);
    platform::set_timeout(id, ms as f64);
}

/// Reads a value saved in the browser's local storage.
pub fn storage_get(key: &str) -> Option<String> {
    platform::storage_get(key)
}

/// Saves a value in the browser's local storage.
pub fn storage_set(key: &str, value: &str) {
    platform::storage_set(key, value);
}

/// The current time in milliseconds since 1 January 1970 (UTC).
pub fn now_ms() -> f64 {
    platform::now_ms()
}

/// Minutes to add to UTC to get the user's local time.
pub fn timezone_offset_minutes() -> i32 {
    platform::timezone_offset_minutes()
}

/// Writes to the browser console.
pub fn log(message: &str) {
    platform::log(LogLevel::Info, message);
}

pub fn warn(message: &str) {
    platform::log(LogLevel::Warn, message);
}

pub fn error(message: &str) {
    platform::log(LogLevel::Error, message);
}

/// Sets an attribute on the `<html>` element. An empty value removes it.
/// For example `set_document_attr("data-theme", "dark")`.
pub fn set_document_attr(name: &str, value: &str) {
    crate::dom::set_root_attr(name, value);
}
