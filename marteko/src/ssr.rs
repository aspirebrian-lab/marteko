//! Server-side rendering: run a component on the server and get HTML.
//!
//! The browser shows this HTML immediately, before any WebAssembly has
//! loaded. When the app starts, `mount` swaps in the live version.
//!
//! ```
//! use marteko::prelude::*;
//!
//! let html = marteko::ssr::render_to_string(|| h1().text("Hello"));
//! assert_eq!(html, "<h1>Hello</h1>");
//! ```

#![cfg(not(target_arch = "wasm32"))]

use std::cell::Cell;

use crate::dom::{self, flush_now, with_flush};
use crate::platform::native::with_world;
use crate::reactive::root;
use crate::router::{self, Page};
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
            dom::mount(&sel, &view.nodes());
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

/// Gives every page its own HTML file: `docs/lists/index.html` for `/docs/lists`. So it is on the
/// screen before the app has loaded, and search engines can read it. `template` is `index.html`.
pub fn pages(template: &str, all: &'static [Page]) -> Vec<(String, String)> {
    let site = between(template, "<title>", "</title>").map_or("", |(from, to)| &template[from..to]).to_string();
    let mut files = Vec::new();
    for page in all {
        // Only then, `is_here` and `pages` know where they are.
        render_to_string(|| router::pages(all));
        router::go(page.path);
        let body = render_to_string(|| router::pages(all));
        let mut html = template.to_string();
        if let Some(at) = html.find("<html") {
            html.insert_str(at + "<html".len(), &format!(" data-site=\"{site}\""));
        }
        if !page.title.is_empty() && escape_html(page.title) != site
            && let Some((from, to)) = between(&html, "<title>", "</title>")
        {
            html.replace_range(from..to, &format!("{} | {site}", escape_html(page.title)));
        }
        if !page.about.is_empty() {
            let about = format!("<meta name=\"description\" content=\"{}\">", escape_html(page.about));
            if let Some(from) = html.find("<meta name=\"description\"")
                && let Some(length) = html[from..].find('>')
            {
                html.replace_range(from..=from + length, &about);
            } else if let Some(end) = html.find("</head>") {
                html.insert_str(end, &format!("{about}\n"));
            }
        }
        html = html.replacen("<div id=\"app\"></div>", &format!("<div id=\"app\">{body}</div>"), 1);
        let path = page.path.trim_matches('/');
        files.push(match page.path {
            "/" => ("index.html".to_string(), html),
            // Most places that keep websites show this one for an address that does not exist.
            router::NOT_FOUND => ("404.html".to_string(), html),
            _ => (format!("{path}/index.html"), html),
        });
    }
    files
}

/// The place of what is between two pieces of text.
fn between(text: &str, start: &str, end: &str) -> Option<(usize, usize)> {
    let from = text.find(start)? + start.len();
    Some((from, from + text[from..].find(end)?))
}

/// For `marteko build`: writes [`pages`] into a folder that has an `index.html`.
pub fn write_pages(folder: &std::path::Path, all: &'static [Page]) -> std::io::Result<()> {
    write_pages_with_routes(folder, all, &[])
}

/// Writes fixed pages and, when needed, the browser entry point for routes with inputs.
#[doc(hidden)]
pub fn write_pages_with_routes(
    folder: &std::path::Path, all: &'static [Page], routes: &'static [router::Route],
) -> std::io::Result<()> {
    let template = std::fs::read_to_string(folder.join("index.html"))?;
    if !routes.is_empty() {
        let shell = folder.join("__marteko_route.html");
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(shell)?;
        std::io::Write::write_all(&mut file, template.as_bytes())?;
    }
    for (name, html) in pages(&template, all) {
        let file = folder.join(name);
        std::fs::create_dir_all(file.parent().expect("it is in the folder"))?;
        std::fs::write(file, html)?;
    }
    Ok(())
}

/// Escapes text for use inside HTML.
pub fn escape_html(text: &str) -> String {
    crate::platform::native::escape_attr(text)
}
