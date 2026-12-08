//! Two ways to have more than one page.
//!
//! [`pages`] gives every page its own address, like `/docs/lists`. Pages in Marteko use this, and
//! `marteko build` makes an HTML file for each of them.
//!
//! [`path`] is a tiny hash router: the part of the URL after `#` decides the page.
//!
//! ```
//! use marteko::prelude::*;
//!
//! fn app() -> View {
//!     switch(
//!         || marteko::router::path(),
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
use crate::reactive::{Signal, effect, signal, with_no_owner};
use crate::view::{IntoView, View, el, switch};

/// A page with its own address.
pub struct Page {
    pub path: &'static str,
    /// Its title in the browser. Empty: that of the site.
    pub title: &'static str,
    /// One line about it, for search engines.
    pub about: &'static str,
    pub show: fn() -> View,
}

/// The page that is shown for an address that does not exist.
pub const NOT_FOUND: &str = "/404";

/// Shows the page at the address in the browser. When there is only one, it is for every address.
pub fn pages(all: &'static [Page]) -> View {
    if let [only] = all {
        return (only.show)();
    }
    ALL.set(all);
    let here = path_signal();
    effect(move || platform::set_title(find(&here.get()).map_or("", |p| p.title)));
    switch(
        move || find(&here.get()).map(|p| p.path),
        |path| match path.and_then(find) {
            Some(page) => (page.show)(),
            None => el("main")
                .class("page")
                .child((
                    el("h1").child("This page does not exist"),
                    el("a").attr("href", "/").child("To the start"),
                ))
                .into_view(),
        },
    )
}

/// Is this the address of the page on the screen? A link to it can look different then.
pub fn is_here(path: &str) -> bool {
    path_signal().with(|here| here == path)
}

fn find(path: &str) -> Option<&'static Page> {
    let all = ALL.get();
    let at = |path: &str| all.iter().find(|p| p.path == path);
    at(path).or_else(|| at(NOT_FOUND))
}

/// Shows another page, if the app has it.
pub(crate) fn go(path: &str) -> bool {
    let path = plain(path);
    let known = ALL.get().iter().any(|p| p.path == path);
    if known {
        with_flush(|| path_signal().set_if_changed(path));
    }
    known
}

/// Web servers show the same file for `/docs/lists`, `/docs/lists/` and `/docs/lists/index.html`.
fn plain(path: &str) -> String {
    let path = path.strip_suffix("index.html").unwrap_or(path);
    format!("/{}", path.trim_matches('/'))
}

fn path_signal() -> Signal<String> {
    if let Some(s) = PATH.get() {
        return s;
    }
    let s = with_no_owner(|| signal(plain(&platform::location_path())));
    PATH.set(Some(s));
    s
}

thread_local! {
    static ALL: Cell<&'static [Page]> = const { Cell::new(&[]) };
    static PATH: Cell<Option<Signal<String>>> = const { Cell::new(None) };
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
