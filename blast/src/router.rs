//! A tiny hash router: the part of the URL after `#` decides the page.
//!
//! ```
//! use blast::prelude::*;
//!
//! fn app() -> View {
//!     switch(
//!         || blast::router::path(),
//!         |path| match path.as_str() {
//!             "/settings" => p().text("Settings").into_view(),
//!             _ => p().text("Home").into_view(),
//!         },
//!     )
//! }
//! ```

use std::cell::Cell;

use crate::dom::with_flush;
use crate::platform;
use crate::reactive::{Signal, signal, with_no_owner};

thread_local! {
    static HASH: Cell<Option<Signal<String>>> = const { Cell::new(None) };
}

fn hash_signal() -> Signal<String> {
    HASH.with(|cell| match cell.get() {
        Some(s) => s,
        None => {
            // Lives for the whole app, so it has no owner.
            let s = with_no_owner(|| signal(platform::location_hash()));
            cell.set(Some(s));
            s
        }
    })
}

/// The current path, for example `/c/3` for the URL `.../#/c/3`.
/// Reactive: reading it inside a view re-renders when the URL changes.
pub fn path() -> String {
    let hash = hash_signal().get();
    let path = hash.trim_start_matches('#');
    if path.is_empty() {
        "/".to_string()
    } else {
        path.to_string()
    }
}

/// Goes to another path, for example `navigate("/c/3")`.
pub fn navigate(path: &str) {
    platform::set_hash(&format!("#{path}"));
}

/// A link to a path in this app.
pub fn href(path: &str) -> String {
    format!("#{path}")
}

pub(crate) fn hash_changed(hash: String) {
    with_flush(|| hash_signal().set_if_changed(hash));
}
