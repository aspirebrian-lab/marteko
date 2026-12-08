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

/// A page whose path supplies whole numbers, in the order they appear.
#[doc(hidden)]
pub struct Route {
    pub path: &'static str,
    pub title: &'static str,
    pub show: fn(&[i64]) -> View,
}

/// The page that is shown for an address that does not exist.
pub const NOT_FOUND: &str = "/404";

/// Shows the page at the address in the browser. When there is only one, it is for every address.
pub fn pages(all: &'static [Page]) -> View {
    pages_with_routes(all, &[])
}

/// Shows fixed addresses and pages with inputs.
#[doc(hidden)]
pub fn pages_with_routes(all: &'static [Page], routes: &'static [Route]) -> View {
    if let ([only], []) = (all, routes) {
        ALL.set(&[]);
        ROUTES.set(&[]);
        return (only.show)();
    }
    ALL.set(all);
    ROUTES.set(routes);
    let here = path_signal();
    effect(move || platform::set_title(find(&here.get(), true).map_or("", |p| p.title())));
    switch(
        move || here.get(),
        |path| match find(&path, true) {
            Some(found) => found.show(),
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

enum Found {
    Fixed(&'static Page),
    WithInputs(&'static Route, Vec<i64>),
}

impl Found {
    fn title(&self) -> &'static str {
        match self {
            Self::Fixed(page) => page.title,
            Self::WithInputs(route, _) => route.title,
        }
    }

    fn show(self) -> View {
        match self {
            Self::Fixed(page) => (page.show)(),
            Self::WithInputs(route, values) => (route.show)(&values),
        }
    }
}

fn find(path: &str, fallback: bool) -> Option<Found> {
    let all = ALL.get();
    let fixed = |path: &str| all.iter().find(|p| p.path == path).map(Found::Fixed);
    fixed(path).or_else(|| {
        ROUTES.get().iter().filter_map(|route| {
            let values = route_values(route.path, path)?;
            Some((route, values))
        }).min_by(|(left, left_values), (right, right_values)| {
            left_values.len().cmp(&right_values.len()).then_with(|| {
                let parts = |route: &Route| route.path.split('/').map(|s| s.starts_with('{'));
                parts(left).cmp(parts(right))
            })
        }).map(|(route, values)| Found::WithInputs(route, values))
    }).or_else(|| if fallback { fixed(NOT_FOUND) } else { None })
}

fn route_values(pattern: &str, path: &str) -> Option<Vec<i64>> {
    let mut actual = path.split('/');
    let mut values = Vec::new();
    for segment in pattern.split('/') {
        let value = actual.next()?;
        if segment.starts_with('{') {
            values.push(value.parse().ok()?);
        } else if segment != value {
            return None;
        }
    }
    actual.next().is_none().then_some(values)
}

/// Shows another page, if the app has it.
pub(crate) fn go(path: &str) -> bool {
    let path = plain(path);
    let known = find(&path, false).is_some();
    if known {
        with_flush(|| path_signal().set_if_changed(path));
    }
    known
}

/// Web servers show the same file for `/docs/lists`, `/docs/lists/` and `/docs/lists/index.html`.
fn plain(path: &str) -> String {
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix("/index.html").unwrap_or(path);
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
    static ROUTES: Cell<&'static [Route]> = const { Cell::new(&[]) };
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
