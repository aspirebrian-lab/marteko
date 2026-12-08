//! Talking to a server: HTTP requests and live event streams.
//!
//! Callbacks run inside the owner that started the request. If the component
//! is gone by the time the reply arrives, the reply is simply dropped.

use crate::json::JsonValue;
use crate::platform::{self, bridge};
use crate::reactive::{Signal, signal};

/// A server reply.
#[derive(Clone, Debug)]
pub struct Response {
    /// HTTP status code. 0 means the request never reached the server.
    pub status: u16,
    pub body: String,
}

impl Response {
    /// True for status 200 to 299.
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// What went wrong, in words: the server's `{"error": "..."}` if it sent
    /// one, otherwise a short description of the status.
    pub fn error_text(&self) -> String {
        if let Some(text) = crate::json::parse(&self.body)
            .ok()
            .and_then(|j| j.get("error").as_str().map(String::from))
        {
            return text;
        }
        match self.status {
            0 => "the server could not be reached".to_string(),
            404 => "the server does not know this address (404)".to_string(),
            s => format!("the server answered with status {s}"),
        }
    }
}

/// Sends an HTTP request and calls `on_reply` with the response.
pub fn request(
    method: &str,
    url: &str,
    body: Option<&str>,
    on_reply: impl FnOnce(Response) + 'static,
) {
    let id = bridge::register_fetch(move |status, body| on_reply(Response { status, body }));
    platform::fetch(id, method, url, body);
}

/// `GET url`.
///
/// ```no_run
/// marteko::net::get("/api/channels", |res| {
///     if res.ok() { /* parse res.body */ }
/// });
/// ```
pub fn get(url: &str, on_reply: impl FnOnce(Response) + 'static) {
    request("GET", url, None, on_reply);
}

/// `POST url` with a JSON body.
pub fn post_json(url: &str, body: &str, on_reply: impl FnOnce(Response) + 'static) {
    request("POST", url, Some(body), on_reply);
}

/// Opens a live stream of server events (Server-Sent Events) and calls
/// `on_message` for every message. The stream closes by itself when the
/// current owner is disposed.
pub fn subscribe(url: &str, on_message: impl Fn(String) + 'static) {
    let id = bridge::register_stream(on_message);
    platform::sse_open(id, url);
}

/// Loads JSON from `url` into a signal. The signal starts with the default
/// value (an empty list, an empty text...) and fills itself when the server
/// answers. Shows a warning in the browser console when loading fails.
///
/// ```no_run
/// use marteko::prelude::*;
/// use marteko::net;
///
/// let names: Signal<Vec<String>> = net::load("/api/names");
/// ```
pub fn load<T: JsonValue + Default + 'static>(url: &str) -> Signal<T> {
    let value = signal(T::default());
    let what = url.to_string();
    get(url, move |res| match T::from_json_str(&res.body) {
        Some(data) if res.ok() => value.set(data),
        _ => crate::browser::warn(&format!("Could not load {what} (status {})", res.status)),
    });
    value
}

/// Keeps `value` filled with the JSON at `url()`. Loads again whenever a
/// signal that `url` reads changes, and whenever `again` changes. Only the
/// newest answer counts: a slow, older reply never overwrites a newer one.
/// The Marteko language uses this for `load` and `reload`.
pub fn load_into<T: JsonValue + 'static>(
    value: Signal<T>,
    url: impl Fn() -> String + 'static,
    again: Signal<u64>,
) {
    let latest = std::rc::Rc::new(std::cell::Cell::new(0u64));
    crate::reactive::effect(move || {
        again.get();
        let address = url();
        let number = latest.get() + 1;
        latest.set(number);
        let latest = std::rc::Rc::clone(&latest);
        let what = address.clone();
        get(&address, move |res| {
            if latest.get() != number {
                return;
            }
            match T::from_json_str(&res.body) {
                Some(data) if res.ok() => value.set(data),
                _ => crate::browser::warn(&format!("Could not load {what}: {}", res.error_text())),
            }
        });
    });
}

/// `GET url` and turn the answer into `T`. `on_data` only runs when that worked.
///
/// ```no_run
/// use marteko::net;
///
/// net::get_json("/api/names", |names: Vec<String>| {
///     println!("{} names", names.len());
/// });
/// ```
pub fn get_json<T: JsonValue + 'static>(url: &str, on_data: impl FnOnce(T) + 'static) {
    let what = url.to_string();
    get(url, move |res| match T::from_json_str(&res.body) {
        Some(data) if res.ok() => on_data(data),
        _ => crate::browser::warn(&format!("Could not load {what} (status {})", res.status)),
    });
}
