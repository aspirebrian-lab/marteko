//! The browser platform: a thin bridge to `assets/marteko.js`.
//!
//! WebAssembly can only pass numbers to JavaScript. Strings travel as a
//! pointer into WebAssembly memory plus a length. In the other direction,
//! JavaScript asks Rust for memory with `marteko_alloc`, writes the bytes, and
//! passes the pointer back. That is all the magic there is.

use crate::dom::{Event, dispatch};

use super::{LogLevel, bridge};

#[link(wasm_import_module = "marteko")]
unsafe extern "C" {
    #[link_name = "flush"]
    fn js_flush(words: *const u32, word_count: usize, bytes: *const u8, byte_count: usize);
    #[link_name = "log"]
    fn js_log(level: u32, ptr: *const u8, len: usize);
    #[link_name = "fetch"]
    fn js_fetch(
        id: u32,
        method: *const u8,
        method_len: usize,
        url: *const u8,
        url_len: usize,
        body: *const u8,
        body_len: usize,
        has_body: u32,
    );
    #[link_name = "sse_open"]
    fn js_sse_open(id: u32, url: *const u8, url_len: usize);
    #[link_name = "sse_close"]
    fn js_sse_close(id: u32);
    #[link_name = "set_timeout"]
    fn js_set_timeout(id: u32, ms: f64);
    #[link_name = "clear_timeout"]
    fn js_clear_timeout(id: u32);
    #[link_name = "storage_get"]
    fn js_storage_get(key: *const u8, key_len: usize) -> *mut u8;
    #[link_name = "storage_set"]
    fn js_storage_set(key: *const u8, key_len: usize, value: *const u8, value_len: usize);
    #[link_name = "initial_data"]
    fn js_initial_data() -> *mut u8;
    #[link_name = "reload_enabled"]
    fn js_reload_enabled() -> u32;
    #[link_name = "take_reload_state"]
    fn js_take_reload_state() -> *mut u8;
    #[link_name = "save_reload_state"]
    fn js_save_reload_state(ptr: *const u8, len: usize);
    #[link_name = "location_hash"]
    fn js_location_hash() -> *mut u8;
    #[link_name = "set_hash"]
    fn js_set_hash(ptr: *const u8, len: usize);
    #[link_name = "location_path"]
    fn js_location_path() -> *mut u8;
    #[link_name = "set_title"]
    fn js_set_title(ptr: *const u8, len: usize);
    #[link_name = "timezone_offset"]
    fn js_timezone_offset() -> f64;
    #[link_name = "now"]
    fn js_now() -> f64;
}

// ----------------------------------------------------------------------
// Memory shared with JavaScript
// ----------------------------------------------------------------------

/// JavaScript calls this to get `len` bytes of memory to write a string into.
#[unsafe(no_mangle)]
pub extern "C" fn marteko_alloc(len: usize) -> *mut u8 {
    let boxed: Box<[u8]> = vec![0u8; len].into_boxed_slice();
    Box::into_raw(boxed) as *mut u8
}

/// Takes back memory handed out by `marteko_alloc` and turns it into a String.
fn take_string(ptr: *mut u8, len: usize) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: `ptr` came from `marteko_alloc(len)`, and JavaScript gives it back
    // exactly once.
    let boxed = unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) };
    String::from_utf8_lossy(&boxed).into_owned()
}

/// For strings JavaScript *returns*: the first 4 bytes hold the length.
/// A null pointer means "no value".
fn take_prefixed(ptr: *mut u8) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: JavaScript allocated `4 + len` bytes with `marteko_alloc` and
    // wrote the length (little endian) into the first 4.
    let len = unsafe { u32::from_le_bytes([*ptr, *ptr.add(1), *ptr.add(2), *ptr.add(3)]) } as usize;
    let boxed = unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len + 4)) };
    Some(String::from_utf8_lossy(&boxed[4..]).into_owned())
}

// ----------------------------------------------------------------------
// Calls into JavaScript
// ----------------------------------------------------------------------

pub(crate) fn flush(words: &[u32], bytes: &[u8]) {
    unsafe { js_flush(words.as_ptr(), words.len(), bytes.as_ptr(), bytes.len()) }
}

pub(crate) fn log(level: LogLevel, message: &str) {
    unsafe { js_log(level as u32, message.as_ptr(), message.len()) }
}

pub(crate) fn fetch(id: u32, method: &str, url: &str, body: Option<&str>) {
    let b = body.unwrap_or("");
    unsafe {
        js_fetch(
            id,
            method.as_ptr(),
            method.len(),
            url.as_ptr(),
            url.len(),
            b.as_ptr(),
            b.len(),
            body.is_some() as u32,
        )
    }
}

pub(crate) fn sse_open(id: u32, url: &str) {
    unsafe { js_sse_open(id, url.as_ptr(), url.len()) }
}

pub(crate) fn sse_close(id: u32) {
    unsafe { js_sse_close(id) }
}

pub(crate) fn set_timeout(id: u32, ms: f64) {
    unsafe { js_set_timeout(id, ms) }
}

pub(crate) fn clear_timeout(id: u32) {
    unsafe { js_clear_timeout(id) }
}

pub(crate) fn storage_get(key: &str) -> Option<String> {
    take_prefixed(unsafe { js_storage_get(key.as_ptr(), key.len()) })
}

pub(crate) fn storage_set(key: &str, value: &str) {
    unsafe { js_storage_set(key.as_ptr(), key.len(), value.as_ptr(), value.len()) }
}

pub(crate) fn initial_data() -> Option<String> {
    take_prefixed(unsafe { js_initial_data() })
}

pub(crate) fn reload_enabled() -> bool {
    unsafe { js_reload_enabled() != 0 }
}

pub(crate) fn take_reload_state() -> Option<String> {
    take_prefixed(unsafe { js_take_reload_state() })
}

pub(crate) fn save_reload_state(data: &str) {
    unsafe { js_save_reload_state(data.as_ptr(), data.len()) }
}

pub(crate) fn location_hash() -> String {
    take_prefixed(unsafe { js_location_hash() }).unwrap_or_default()
}

pub(crate) fn set_hash(hash: &str) {
    unsafe { js_set_hash(hash.as_ptr(), hash.len()) }
}

pub(crate) fn location_path() -> String {
    take_prefixed(unsafe { js_location_path() }).unwrap_or_default()
}

pub(crate) fn set_title(title: &str) {
    unsafe { js_set_title(title.as_ptr(), title.len()) }
}

pub(crate) fn timezone_offset_minutes() -> i32 {
    unsafe { js_timezone_offset() as i32 }
}

pub(crate) fn now_ms() -> f64 {
    unsafe { js_now() }
}

// ----------------------------------------------------------------------
// Calls from JavaScript
// ----------------------------------------------------------------------

/// An event fired. Returns 1 when the handler called `prevent_default`.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn marteko_dispatch(
    handler: u32,
    value_ptr: *mut u8,
    value_len: usize,
    key_ptr: *mut u8,
    key_len: usize,
    scroll_top: f64,
    client_height: f64,
    scroll_height: f64,
    flags: u32,
) -> u32 {
    let event = Event {
        value: take_string(value_ptr, value_len),
        key: take_string(key_ptr, key_len),
        checked: flags & 1 != 0,
        shift: flags & 2 != 0,
        ctrl: flags & 4 != 0,
        alt: flags & 8 != 0,
        on_self: flags & 16 != 0,
        scroll_top,
        client_height,
        scroll_height,
        ..Event::default()
    };
    dispatch(handler, event) as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn marteko_fetch_done(id: u32, status: u32, ptr: *mut u8, len: usize) {
    bridge::fetch_done(id, status as u16, take_string(ptr, len));
}

#[unsafe(no_mangle)]
pub extern "C" fn marteko_stream_message(id: u32, ptr: *mut u8, len: usize) {
    bridge::stream_message(id, take_string(ptr, len));
}

#[unsafe(no_mangle)]
pub extern "C" fn marteko_timer_fired(id: u32) {
    bridge::timer_fired(id);
}

#[unsafe(no_mangle)]
pub extern "C" fn marteko_hash_changed(ptr: *mut u8, len: usize) {
    crate::router::hash_changed(take_string(ptr, len));
}

/// A link to another page was clicked, or the back button. Returns 1 when the app has that page.
#[unsafe(no_mangle)]
pub extern "C" fn marteko_go(ptr: *mut u8, len: usize) -> u32 {
    crate::router::go(&take_string(ptr, len)) as u32
}

/// Sends Rust panics to the browser console instead of failing silently.
pub(crate) fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        log(LogLevel::Error, &format!("Marteko panic: {info}"));
    }));
}
