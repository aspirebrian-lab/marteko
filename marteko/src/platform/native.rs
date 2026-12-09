//! The native platform: Marteko without a browser.
//!
//! DOM commands are applied to `MiniDom`, a small in-memory document that
//! can be turned into HTML. That powers server-side rendering and tests.
//! Network calls, live streams and timers are recorded so tests can
//! answer them by hand (see `crate::testing`).

use std::cell::RefCell;
use std::collections::HashMap;

use crate::dom::ops::{Op, Reader};

use super::LogLevel;

// ----------------------------------------------------------------------
// The in-memory document
// ----------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) enum Kind {
    #[allow(dead_code)]
    Element {
        tag: String,
        svg: bool,
    },
    Text(String),
    Comment,
}

#[derive(Clone, Debug)]
pub(crate) struct MNode {
    pub(crate) kind: Kind,
    pub(crate) parent: Option<u32>,
    pub(crate) children: Vec<u32>,
    pub(crate) attrs: Vec<(String, String)>,
    pub(crate) props: HashMap<String, String>,
    pub(crate) listeners: Vec<(String, u32)>,
}

impl MNode {
    fn new(kind: Kind) -> MNode {
        MNode {
            kind,
            parent: None,
            children: Vec::new(),
            attrs: Vec::new(),
            props: HashMap::new(),
            listeners: Vec::new(),
        }
    }

    pub(crate) fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn set_attr(&mut self, name: &str, value: &str) {
        match self.attrs.iter_mut().find(|(n, _)| n == name) {
            Some(entry) => entry.1 = value.to_string(),
            None => self.attrs.push((name.to_string(), value.to_string())),
        }
    }

    fn remove_attr(&mut self, name: &str) {
        self.attrs.retain(|(n, _)| n != name);
    }
}

#[derive(Default)]
pub(crate) struct MiniDom {
    pub(crate) nodes: HashMap<u32, MNode>,
    /// Mount points: selector -> a virtual container node.
    pub(crate) roots: HashMap<String, u32>,
    pub(crate) root_attrs: Vec<(String, String)>,
    /// Every `call` (focus, showModal...) in order, for tests.
    pub(crate) calls: Vec<(u32, String)>,
    next_virtual: u32,
}

impl MiniDom {
    fn detach(&mut self, child: u32) {
        let parent = self.nodes.get_mut(&child).and_then(|n| n.parent.take());
        if let Some(parent) = parent
            && let Some(p) = self.nodes.get_mut(&parent)
        {
            p.children.retain(|c| *c != child);
        }
    }

    fn remove_tree(&mut self, id: u32) {
        self.detach(id);
        let mut stack = vec![id];
        while let Some(id) = stack.pop() {
            if let Some(node) = self.nodes.remove(&id) {
                stack.extend(node.children);
            }
        }
    }

    pub(crate) fn root(&mut self, selector: &str) -> u32 {
        if let Some(id) = self.roots.get(selector) {
            return *id;
        }
        // Virtual containers use ids from the top of the range so they never
        // collide with ids handed out by Marteko.
        self.next_virtual += 1;
        let id = u32::MAX - self.next_virtual;
        self.nodes.insert(
            id,
            MNode::new(Kind::Element {
                tag: "div".into(),
                svg: false,
            }),
        );
        self.roots.insert(selector.to_string(), id);
        id
    }

    fn element(&mut self, id: u32) -> Option<&mut MNode> {
        self.nodes.get_mut(&id)
    }

    pub(crate) fn apply(&mut self, words: &[u32], bytes: &[u8]) {
        let mut r = Reader::new(words, bytes);
        while !r.done() {
            let op = Op::from_u32(r.word()).expect("Marteko: unknown command in buffer");
            match op {
                Op::CreateElement | Op::CreateSvgElement => {
                    let id = r.word();
                    let tag = r.str().to_string();
                    let svg = op == Op::CreateSvgElement;
                    self.nodes
                        .insert(id, MNode::new(Kind::Element { tag, svg }));
                }
                Op::CreateText => {
                    let id = r.word();
                    let text = r.str().to_string();
                    self.nodes.insert(id, MNode::new(Kind::Text(text)));
                }
                Op::CreateComment => {
                    let id = r.word();
                    self.nodes.insert(id, MNode::new(Kind::Comment));
                }
                Op::SetAttr => {
                    let (id, name, value) = (r.word(), r.str(), r.str());
                    if let Some(n) = self.element(id) {
                        n.set_attr(name, value);
                    }
                }
                Op::RemoveAttr => {
                    let (id, name) = (r.word(), r.str());
                    if let Some(n) = self.element(id) {
                        n.remove_attr(name);
                    }
                }
                Op::SetText => {
                    let (id, text) = (r.word(), r.str());
                    if let Some(n) = self.element(id) {
                        n.kind = Kind::Text(text.to_string());
                    }
                }
                Op::Append => {
                    let (parent, child) = (r.word(), r.word());
                    self.detach(child);
                    if let Some(c) = self.nodes.get_mut(&child) {
                        c.parent = Some(parent);
                    }
                    if let Some(p) = self.nodes.get_mut(&parent) {
                        p.children.push(child);
                    }
                }
                Op::InsertBefore => {
                    let (child, reference) = (r.word(), r.word());
                    self.detach(child);
                    let parent = self.nodes.get(&reference).and_then(|n| n.parent);
                    if let Some(parent) = parent {
                        if let Some(c) = self.nodes.get_mut(&child) {
                            c.parent = Some(parent);
                        }
                        let p = self.nodes.get_mut(&parent).unwrap();
                        let pos = p.children.iter().position(|c| *c == reference).unwrap();
                        p.children.insert(pos, child);
                    }
                }
                Op::Remove => {
                    let id = r.word();
                    self.remove_tree(id);
                }
                Op::Listen => {
                    let (id, event, handler) = (r.word(), r.str().to_string(), r.word());
                    if let Some(n) = self.element(id) {
                        n.listeners.push((event, handler));
                    }
                }
                Op::SetProp => {
                    let (id, name, value) = (r.word(), r.str(), r.str());
                    if let Some(n) = self.element(id) {
                        n.props.insert(name.to_string(), value.to_string());
                    }
                }
                Op::SetBool => {
                    let (id, name, on) = (r.word(), r.str(), r.word() != 0);
                    if let Some(n) = self.element(id) {
                        // Reflect boolean properties as attributes so that
                        // server-rendered HTML shows them too.
                        if on {
                            n.set_attr(name, "");
                        } else {
                            n.remove_attr(name);
                        }
                    }
                }
                Op::ToggleClass => {
                    let (id, class, on) = (r.word(), r.str(), r.word() != 0);
                    if let Some(n) = self.element(id) {
                        let mut classes: Vec<String> = n
                            .attr("class")
                            .unwrap_or("")
                            .split_whitespace()
                            .filter(|c| *c != class)
                            .map(String::from)
                            .collect();
                        if on {
                            classes.push(class.to_string());
                        }
                        if classes.is_empty() {
                            n.remove_attr("class");
                        } else {
                            n.set_attr("class", &classes.join(" "));
                        }
                    }
                }
                Op::SetStyle => {
                    let (id, property, value) = (r.word(), r.str(), r.str());
                    if let Some(n) = self.element(id) {
                        let mut parts: Vec<(String, String)> = n
                            .attr("style")
                            .unwrap_or("")
                            .split(';')
                            .filter_map(|p| p.split_once(':'))
                            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                            .filter(|(k, _)| k != property)
                            .collect();
                        if !value.is_empty() {
                            parts.push((property.to_string(), value.to_string()));
                        }
                        let style: Vec<String> =
                            parts.iter().map(|(k, v)| format!("{k}: {v}")).collect();
                        if style.is_empty() {
                            n.remove_attr("style");
                        } else {
                            n.set_attr("style", &style.join("; "));
                        }
                    }
                }
                Op::Call => {
                    let (id, method) = (r.word(), r.str().to_string());
                    self.calls.push((id, method));
                }
                Op::Mount => {
                    let selector = r.str().to_string();
                    let count = r.word();
                    let root = self.root(&selector);
                    let old: Vec<u32> = self.nodes[&root].children.clone();
                    for child in old {
                        self.remove_tree(child);
                    }
                    for _ in 0..count {
                        let child = r.word();
                        self.detach(child);
                        if let Some(c) = self.nodes.get_mut(&child) {
                            c.parent = Some(root);
                        }
                        self.nodes.get_mut(&root).unwrap().children.push(child);
                    }
                }
                Op::SetRootAttr => {
                    let (name, value) = (r.str().to_string(), r.str().to_string());
                    self.root_attrs.retain(|(n, _)| *n != name);
                    if !value.is_empty() {
                        self.root_attrs.push((name, value));
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // HTML output
    // ------------------------------------------------------------------

    pub(crate) fn inner_html(&self, id: u32) -> String {
        let mut out = String::new();
        if let Some(node) = self.nodes.get(&id) {
            for child in &node.children {
                self.write_html(*child, &mut out);
            }
        }
        out
    }

    pub(crate) fn outer_html(&self, id: u32) -> String {
        let mut out = String::new();
        self.write_html(id, &mut out);
        out
    }

    fn write_html(&self, id: u32, out: &mut String) {
        let Some(node) = self.nodes.get(&id) else {
            return;
        };
        match &node.kind {
            Kind::Text(text) => out.push_str(&escape_text(text)),
            Kind::Comment => out.push_str("<!---->"),
            Kind::Element { tag, .. } => {
                out.push('<');
                out.push_str(tag);
                for (name, value) in &node.attrs {
                    out.push(' ');
                    out.push_str(name);
                    if !value.is_empty() {
                        out.push_str("=\"");
                        out.push_str(&escape_attr(value));
                        out.push('"');
                    }
                }
                // Show a text field's value in server-rendered HTML.
                if tag == "input"
                    && node.attr("value").is_none()
                    && let Some(v) = node.props.get("value").filter(|v| !v.is_empty())
                {
                    out.push_str(&format!(" value=\"{}\"", escape_attr(v)));
                }
                out.push('>');
                if is_void(tag) {
                    return;
                }
                if tag == "textarea"
                    && let Some(v) = node.props.get("value")
                {
                    out.push_str(&escape_text(v));
                }
                for child in &node.children {
                    self.write_html(*child, out);
                }
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
        }
    }

    /// The text content of a node and all its children.
    pub(crate) fn text_content(&self, id: u32) -> String {
        let mut out = String::new();
        let mut stack = vec![id];
        while let Some(id) = stack.pop() {
            if let Some(node) = self.nodes.get(&id) {
                if let Kind::Text(t) = &node.kind {
                    out.push_str(t);
                }
                stack.extend(node.children.iter().rev());
            }
        }
        out
    }
}

fn is_void(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "source"
            | "track"
            | "wbr"
    )
}

pub(crate) fn escape_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub(crate) fn escape_attr(s: &str) -> String {
    escape_text(s).replace('"', "&quot;")
}

// ----------------------------------------------------------------------
// Recorded calls, for tests
// ----------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Request {
    pub id: u32,
    pub method: String,
    pub url: String,
    pub body: Option<String>,
}

#[derive(Default)]
pub(crate) struct World {
    pub(crate) dom: MiniDom,
    pub(crate) requests: Vec<Request>,
    pub(crate) streams: Vec<(u32, String)>,
    pub(crate) storage: HashMap<String, String>,
    pub(crate) hash: String,
    pub(crate) path: String,
    pub(crate) title: String,
    pub(crate) initial_data: Option<String>,
    pub(crate) logs: Vec<String>,
    /// When set, every flushed command buffer is kept (see `testing::record`).
    pub(crate) recorded: Option<Vec<(Vec<u32>, Vec<u8>)>>,
}

thread_local! {
    pub(crate) static WORLD: RefCell<World> = RefCell::new(World::default());
}

pub(crate) fn with_world<R>(f: impl FnOnce(&mut World) -> R) -> R {
    WORLD.with(|w| f(&mut w.borrow_mut()))
}

// ----------------------------------------------------------------------
// The platform functions
// ----------------------------------------------------------------------

pub(crate) fn flush(words: &[u32], bytes: &[u8]) {
    with_world(|w| {
        if let Some(recorded) = &mut w.recorded {
            recorded.push((words.to_vec(), bytes.to_vec()));
        }
        w.dom.apply(words, bytes)
    });
}

pub(crate) fn log(level: LogLevel, message: &str) {
    with_world(|w| w.logs.push(format!("{level:?}: {message}")));
}

pub(crate) fn fetch(id: u32, method: &str, url: &str, body: Option<&str>) {
    with_world(|w| {
        w.requests.push(Request {
            id,
            method: method.to_string(),
            url: url.to_string(),
            body: body.map(String::from),
        })
    });
}

pub(crate) fn sse_open(id: u32, url: &str) {
    with_world(|w| w.streams.push((id, url.to_string())));
}

pub(crate) fn sse_close(id: u32) {
    with_world(|w| w.streams.retain(|(s, _)| *s != id));
}

pub(crate) fn set_timeout(_id: u32, _ms: f64) {
    // Timers are fired by hand in tests: `testing::run_timers()`.
}

pub(crate) fn clear_timeout(_id: u32) {}

pub(crate) fn storage_get(key: &str) -> Option<String> {
    with_world(|w| w.storage.get(key).cloned())
}

pub(crate) fn storage_set(key: &str, value: &str) {
    with_world(|w| w.storage.insert(key.to_string(), value.to_string()));
}

pub(crate) fn initial_data() -> Option<String> {
    with_world(|w| w.initial_data.clone())
}

pub(crate) fn take_reload_state() -> Option<String> {
    None
}

pub(crate) fn location_hash() -> String {
    with_world(|w| w.hash.clone())
}

pub(crate) fn set_hash(hash: &str) {
    with_world(|w| w.hash = hash.to_string());
    crate::router::hash_changed(hash.to_string());
}

pub(crate) fn location_path() -> String {
    with_world(|w| w.path.clone())
}

pub(crate) fn set_title(title: &str) {
    with_world(|w| w.title = title.to_string());
}

pub(crate) fn timezone_offset_minutes() -> i32 {
    0
}

pub(crate) fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}
