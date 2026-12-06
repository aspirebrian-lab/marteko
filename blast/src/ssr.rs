//! Server-side rendering: run a component on the server and get HTML.
//!
//! The browser shows this HTML immediately, before any WebAssembly has
//! loaded. When the app starts, `mount` swaps in the live version.
//!
//! ```
//! use blast::prelude::*;
//!
//! let html = blast::ssr::render_to_string(|| h1().text("Hello"));
//! assert_eq!(html, "<h1>Hello</h1>");
//! ```

#![cfg(not(target_arch = "wasm32"))]

use std::cell::Cell;

use crate::dom::{self, flush_now, with_flush};
use crate::platform::native::with_world;
use crate::reactive::root;
use crate::view::IntoView;

thread_local! {
    static COUNTER: Cell<u32> = const { Cell::new(0) };
}

/// Renders a view to an HTML string.
pub fn render_to_string<V: IntoView>(app: impl FnOnce() -> V) -> String {
    let n = COUNTER.with(|c| {
        c.set(c.get() + 1);
        c.get()
    });
    let selector = format!("__ssr_{n}");
    let sel = selector.clone();
    let (_, owner) = root(move || {
        with_flush(move || {
            let view = app().into_view();
            dom::mount(&sel, view.nodes());
        })
    });
    let html = with_world(|w| {
        let container = w.dom.root(&selector);
        let html = w.dom.inner_html(container);
        w.dom.roots.remove(&selector);
        w.dom.nodes.remove(&container);
        html
    });
    owner.dispose();
    flush_now();
    // Forget the rendered nodes: nothing will update them.
    with_world(|w| w.dom.nodes.clear());
    html
}

/// Escapes text for use inside HTML.
pub fn escape_html(text: &str) -> String {
    crate::platform::native::escape_attr(text)
}
