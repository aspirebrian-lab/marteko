//! Testing apps without a browser.
//!
//! `mount_test` renders a component into the in-memory document. You can
//! then find elements with simple CSS selectors, click, type, and check the
//! resulting HTML. Network requests are recorded; answer them with `respond`.
//!
//! ```
//! use marteko::prelude::*;
//! use marteko::testing::mount_test;
//!
//! let app = mount_test(|| {
//!     let count = signal(0);
//!     button().text(count).on_click(move |_| count.update(|n| *n += 1))
//! });
//! app.click("button");
//! assert_eq!(app.text_of("button"), "1");
//! ```
//!
//! Supported selectors: `tag`, `.class`, `#id`, `[attr]`, `[attr=value]`,
//! combinations like `button.primary[type=submit]`, and descendants
//! separated by spaces (`nav .item`).

#![cfg(not(target_arch = "wasm32"))]

use std::cell::Cell;

use crate::dom::{self, Event, with_flush};
use crate::platform::bridge;
pub use crate::platform::native::Request;
use crate::platform::native::{Kind, MiniDom, with_world};
use crate::reactive::{Owner, root};
use crate::view::IntoView;

thread_local! {
    static COUNTER: Cell<u32> = const { Cell::new(0) };
}

/// An app mounted in the in-memory document.
pub struct TestApp {
    selector: String,
    owner: Owner,
}

/// Mounts a component for testing.
pub fn mount_test<V: IntoView>(app: impl FnOnce() -> V) -> TestApp {
    let n = COUNTER.with(|c| {
        c.set(c.get() + 1);
        c.get()
    });
    let selector = format!("#test-{n}");
    let sel = selector.clone();
    let (_, owner) = root(move || {
        with_flush(move || {
            let view = app().into_view();
            dom::mount(&sel, &view.nodes());
        })
    });
    TestApp { selector, owner }
}

impl TestApp {
    fn root(&self) -> u32 {
        with_world(|w| w.dom.root(&self.selector))
    }

    /// The HTML inside the app, without the invisible marker comments.
    pub fn html(&self) -> String {
        let root = self.root();
        with_world(|w| w.dom.inner_html(root)).replace("<!---->", "")
    }

    /// All text in the app.
    pub fn text(&self) -> String {
        let root = self.root();
        with_world(|w| w.dom.text_content(root))
    }

    pub fn find_all(&self, selector: &str) -> Vec<u32> {
        let root = self.root();
        with_world(|w| find_all(&w.dom, root, selector))
    }

    pub fn find(&self, selector: &str) -> Option<u32> {
        self.find_all(selector).into_iter().next()
    }

    pub fn exists(&self, selector: &str) -> bool {
        self.find(selector).is_some()
    }

    pub fn count(&self, selector: &str) -> usize {
        self.find_all(selector).len()
    }

    fn expect(&self, selector: &str) -> u32 {
        self.find(selector).unwrap_or_else(|| {
            panic!(
                "no element matches `{selector}`. The app contains:\n{}",
                self.html()
            )
        })
    }

    /// The text of the first element that matches.
    pub fn text_of(&self, selector: &str) -> String {
        let node = self.expect(selector);
        with_world(|w| w.dom.text_content(node))
    }

    /// The outer HTML of the first element that matches.
    pub fn html_of(&self, selector: &str) -> String {
        let node = self.expect(selector);
        with_world(|w| w.dom.outer_html(node)).replace("<!---->", "")
    }

    pub fn attr(&self, selector: &str, name: &str) -> Option<String> {
        let node = self.expect(selector);
        with_world(|w| w.dom.nodes[&node].attr(name).map(String::from))
    }

    pub fn has_class(&self, selector: &str, class: &str) -> bool {
        self.attr(selector, "class")
            .is_some_and(|c| c.split_whitespace().any(|x| x == class))
    }

    /// A DOM property set by Marteko (like `value`).
    pub fn prop(&self, selector: &str, name: &str) -> Option<String> {
        let node = self.expect(selector);
        with_world(|w| w.dom.nodes[&node].props.get(name).cloned())
    }

    /// Methods called on elements, like `focus` or `showModal`, in order.
    pub fn calls(&self) -> Vec<String> {
        with_world(|w| w.dom.calls.iter().map(|(_, m)| m.clone()).collect())
    }

    /// Fires an event on the first match. It bubbles up to the parents,
    /// like in a browser. Returns true if a handler prevented the default.
    pub fn fire(&self, selector: &str, event: &str, make: impl Fn() -> Event) -> bool {
        let node = self.expect(selector);
        fire_on(node, event, &make)
    }

    /// Clicks an element. Clicking a submit button also submits its form.
    pub fn click(&self, selector: &str) {
        let node = self.expect(selector);
        let prevented = fire_on(node, "click", &Event::new);
        if prevented {
            return;
        }
        let submit = with_world(|w| {
            // The click may have removed the element (a close button).
            let n = w.dom.nodes.get(&node)?;
            let is_button = matches!(&n.kind, Kind::Element { tag, .. } if tag == "button");
            let disabled = n.attr("disabled").is_some();
            let kind = n.attr("type").unwrap_or("submit");
            if is_button && !disabled && kind == "submit" {
                closest(&w.dom, node, "form")
            } else {
                None
            }
        });
        if let Some(form) = submit {
            fire_on(form, "submit", &Event::new);
        }
    }

    /// Types into an input: sets its value and fires `input`.
    pub fn input(&self, selector: &str, value: &str) {
        let node = self.expect(selector);
        with_world(|w| {
            if let Some(n) = w.dom.nodes.get_mut(&node) {
                n.props.insert("value".into(), value.into());
            }
        });
        fire_on(node, "input", &|| Event::with_value(value));
    }

    /// Presses a key in an element. Returns true if a handler prevented the default.
    pub fn key(&self, selector: &str, key: &str) -> bool {
        let node = self.expect(selector);
        let value = with_world(|w| {
            w.dom.nodes[&node]
                .props
                .get("value")
                .cloned()
                .unwrap_or_default()
        });
        fire_on(node, "keydown", &|| {
            let mut event = Event::with_key(key);
            event.value = value.clone();
            event
        })
    }

    /// Submits a form.
    pub fn submit(&self, selector: &str) {
        let node = self.expect(selector);
        fire_on(node, "submit", &Event::new);
    }

    /// Removes the app and disposes everything it owns.
    pub fn unmount(self) {
        with_flush(|| self.owner.dispose());
        let root = self.root();
        with_world(|w| {
            let children = w.dom.nodes[&root].children.clone();
            for child in children {
                w.dom.nodes.remove(&child);
            }
        });
    }
}

fn fire_on(node: u32, event: &str, make: &dyn Fn() -> Event) -> bool {
    // Collect the handlers on the path first: handlers may change the DOM.
    let mut handlers = Vec::new();
    with_world(|w| {
        let mut current = Some(node);
        while let Some(id) = current {
            let Some(n) = w.dom.nodes.get(&id) else { break };
            for (name, handler) in &n.listeners {
                if name == event {
                    handlers.push((*handler, id == node));
                }
            }
            current = n.parent;
        }
    });
    let mut prevented = false;
    for (handler, on_self) in handlers {
        let mut event = make();
        event.on_self = on_self;
        prevented |= dom::dispatch(handler, event);
    }
    prevented
}

fn closest(dom: &MiniDom, node: u32, tag: &str) -> Option<u32> {
    let mut current = dom.nodes.get(&node).and_then(|n| n.parent);
    while let Some(id) = current {
        let n = dom.nodes.get(&id)?;
        if matches!(&n.kind, Kind::Element { tag: t, .. } if t == tag) {
            return Some(id);
        }
        current = n.parent;
    }
    None
}

// ----------------------------------------------------------------------
// Selectors
// ----------------------------------------------------------------------

struct Compound {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<(String, Option<String>)>,
}

fn parse_compound(s: &str) -> Compound {
    let mut c = Compound {
        tag: None,
        id: None,
        classes: Vec::new(),
        attrs: Vec::new(),
    };
    let mut rest = s;
    let take_name = |r: &str| -> (String, usize) {
        let end = r.find(['.', '#', '[']).unwrap_or(r.len());
        (r[..end].to_string(), end)
    };
    if !rest.starts_with(['.', '#', '[']) {
        let (name, end) = take_name(rest);
        c.tag = Some(name);
        rest = &rest[end..];
    }
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('.') {
            let (name, end) = take_name(r);
            c.classes.push(name);
            rest = &r[end..];
        } else if let Some(r) = rest.strip_prefix('#') {
            let (name, end) = take_name(r);
            c.id = Some(name);
            rest = &r[end..];
        } else if let Some(r) = rest.strip_prefix('[') {
            let end = r.find(']').expect("unclosed [ in selector");
            let inner = &r[..end];
            match inner.split_once('=') {
                Some((k, v)) => c
                    .attrs
                    .push((k.to_string(), Some(v.trim_matches(['"', '\'']).to_string()))),
                None => c.attrs.push((inner.to_string(), None)),
            }
            rest = &r[end + 1..];
        } else {
            panic!("unsupported selector: {s}");
        }
    }
    c
}

fn matches(dom: &MiniDom, id: u32, c: &Compound) -> bool {
    let Some(node) = dom.nodes.get(&id) else {
        return false;
    };
    let Kind::Element { tag, .. } = &node.kind else {
        return false;
    };
    if c.tag.as_ref().is_some_and(|t| t != tag) {
        return false;
    }
    if c.id
        .as_ref()
        .is_some_and(|i| node.attr("id") != Some(i.as_str()))
    {
        return false;
    }
    let classes: Vec<&str> = node
        .attr("class")
        .unwrap_or("")
        .split_whitespace()
        .collect();
    if !c.classes.iter().all(|k| classes.contains(&k.as_str())) {
        return false;
    }
    c.attrs.iter().all(|(k, v)| match v {
        Some(v) => node.attr(k) == Some(v.as_str()),
        None => node.attr(k).is_some(),
    })
}

fn find_all(dom: &MiniDom, root: u32, selector: &str) -> Vec<u32> {
    let parts: Vec<Compound> = selector.split_whitespace().map(parse_compound).collect();
    let Some((last, ancestors)) = parts.split_last() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut stack: Vec<u32> = dom
        .nodes
        .get(&root)
        .map(|n| n.children.iter().rev().copied().collect())
        .unwrap_or_default();
    while let Some(id) = stack.pop() {
        if matches(dom, id, last) && ancestors_match(dom, id, root, ancestors) {
            out.push(id);
        }
        if let Some(n) = dom.nodes.get(&id) {
            stack.extend(n.children.iter().rev());
        }
    }
    out
}

fn ancestors_match(dom: &MiniDom, id: u32, root: u32, ancestors: &[Compound]) -> bool {
    let mut remaining = ancestors.len();
    let mut current = dom.nodes.get(&id).and_then(|n| n.parent);
    while remaining > 0 {
        let Some(node) = current else { return false };
        if node == root {
            return false;
        }
        if matches(dom, node, &ancestors[remaining - 1]) {
            remaining -= 1;
        }
        current = dom.nodes.get(&node).and_then(|n| n.parent);
    }
    true
}

// ----------------------------------------------------------------------
// The outside world
// ----------------------------------------------------------------------

/// Requests sent so far that have not been answered.
pub fn requests() -> Vec<Request> {
    with_world(|w| w.requests.clone())
}

/// The last request sent, if any.
pub fn last_request() -> Option<Request> {
    with_world(|w| w.requests.last().cloned())
}

/// Answers a request.
pub fn respond(id: u32, status: u16, body: &str) {
    with_world(|w| w.requests.retain(|r| r.id != id));
    bridge::fetch_done(id, status, body.to_string());
}

/// Answers the oldest request whose URL contains `url_part`.
pub fn respond_to(url_part: &str, status: u16, body: &str) {
    let id = with_world(|w| {
        w.requests
            .iter()
            .find(|r| r.url.contains(url_part))
            .map(|r| r.id)
    })
    .unwrap_or_else(|| panic!("no pending request for `{url_part}`"));
    respond(id, status, body);
}

/// Sends a message to every open live stream whose URL contains `url_part`.
pub fn push_stream_message(url_part: &str, data: &str) {
    let ids: Vec<u32> = with_world(|w| {
        w.streams
            .iter()
            .filter(|(_, u)| u.contains(url_part))
            .map(|(id, _)| *id)
            .collect()
    });
    for id in ids {
        bridge::stream_message(id, data.to_string());
    }
}

/// Number of open live streams.
pub fn open_streams() -> usize {
    with_world(|w| w.streams.len())
}

/// Fires every pending timer, oldest first.
pub fn run_timers() {
    for id in bridge::pending_timer_ids() {
        bridge::timer_fired(id);
    }
}

pub fn set_initial_data(data: &str) {
    with_world(|w| w.initial_data = Some(data.to_string()));
}

pub fn storage_get(key: &str) -> Option<String> {
    crate::platform::storage_get(key)
}

pub fn set_storage(key: &str, value: &str) {
    crate::platform::storage_set(key, value);
}

/// Changes the URL hash, as if the user clicked a link.
pub fn set_hash(hash: &str) {
    crate::platform::set_hash(hash);
}

/// Goes to another page of the app, as if the user clicked a link. `false`: there is no such page.
pub fn go(path: &str) -> bool {
    crate::router::go(path)
}

/// The title of the page in the browser, without the name of the site.
pub fn title() -> String {
    with_world(|w| w.title.clone())
}

/// Attributes set on `<html>` (for example `data-theme`).
pub fn document_attr(name: &str) -> Option<String> {
    with_world(|w| {
        w.dom
            .root_attrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
    })
}

/// Everything logged to the console.
pub fn logs() -> Vec<String> {
    with_world(|w| w.logs.clone())
}

/// Starts keeping a copy of every command buffer sent to the document.
/// Marteko's own tests replay them in a real browser with `marteko.js`.
pub fn record() {
    with_world(|w| w.recorded = Some(Vec::new()));
}

/// The buffers recorded since the last call, as `(words, string bytes)`.
pub fn take_recorded() -> Vec<(Vec<u32>, Vec<u8>)> {
    with_world(|w| w.recorded.as_mut().map(std::mem::take).unwrap_or_default())
}

impl TestApp {
    /// The CSS selector this app is mounted on (for example `#test-1`).
    pub fn selector(&self) -> &str {
        &self.selector
    }
}
