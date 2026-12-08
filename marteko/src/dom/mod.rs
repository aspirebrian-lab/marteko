//! The document: how Marteko changes what is on the screen.
//!
//! ## The command buffer
//!
//! Every call from WebAssembly into JavaScript costs time. A naive framework
//! makes one call per DOM change; a list of 1,000 rows then costs thousands
//! of crossings. Marteko instead writes every change as a few numbers into a
//! buffer (`Buffer`). When the current event is fully handled, the buffer is
//! handed to JavaScript in **one** call (`flush`), and a small loop in
//! `assets/marteko.js` applies all changes in order.
//!
//! The same buffer is applied by `platform::native::MiniDom` when Marteko runs
//! outside the browser (tests and server-side rendering). Both sides read the
//! exact same format, so the tests exercise the real protocol.

#[cfg_attr(target_arch = "wasm32", allow(dead_code))] // the browser reads the commands itself
pub(crate) mod ops;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::platform;
use crate::reactive::{batch, on_cleanup};
use ops::{Buffer, Op};

/// A handle to a node (element, text or comment) on the screen.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct NodeId(pub(crate) u32);

/// What an event handler receives. Only the fields that apply are filled in:
/// `value` for inputs, `key` for keyboard events, the scroll fields for scrolls.
#[derive(Debug, Default)]
pub struct Event {
    /// The `value` of the input, textarea or select that fired the event.
    pub value: String,
    /// The key for keyboard events, like `"Enter"` or `"a"`.
    pub key: String,
    /// Whether a checkbox is checked.
    pub checked: bool,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    /// True when the event happened on the element itself, not on a child.
    /// A dialog uses this to close when its backdrop is clicked.
    pub on_self: bool,
    pub scroll_top: f64,
    pub client_height: f64,
    pub scroll_height: f64,
    pub(crate) prevented: Cell<bool>,
}

impl Event {
    /// An empty event. Mostly useful in tests.
    pub fn new() -> Event {
        Event::default()
    }

    /// An event carrying an input value.
    pub fn with_value(value: impl Into<String>) -> Event {
        Event {
            value: value.into(),
            ..Event::default()
        }
    }

    /// A keyboard event.
    pub fn with_key(key: impl Into<String>) -> Event {
        Event {
            key: key.into(),
            ..Event::default()
        }
    }

    /// Stops the browser's default action (like submitting a form or
    /// typing a newline).
    pub fn prevent_default(&self) {
        self.prevented.set(true);
    }

    pub(crate) fn was_prevented(&self) -> bool {
        self.prevented.get()
    }

    /// True for Enter without Shift: the usual "send" key in a chat.
    pub fn is_plain_enter(&self) -> bool {
        self.key == "Enter" && !self.shift && !self.ctrl && !self.alt
    }

    /// Distance in pixels from the bottom of a scrolled element.
    pub fn distance_from_bottom(&self) -> f64 {
        self.scroll_height - self.scroll_top - self.client_height
    }
}

type Handler = Rc<dyn Fn(&Event)>;

struct Doc {
    buffer: RefCell<Buffer>,
    next_node: Cell<u32>,
    handlers: RefCell<Vec<Option<Handler>>>,
    free_handlers: RefCell<Vec<u32>>,
    /// How deep we are inside `with_flush`. We only flush at the outermost level.
    depth: Cell<u32>,
}

thread_local! {
    static DOC: Doc = Doc {
        buffer: RefCell::new(Buffer::default()),
        next_node: Cell::new(1),
        handlers: RefCell::new(Vec::new()),
        free_handlers: RefCell::new(Vec::new()),
        depth: Cell::new(0),
    };
}

fn push(op: Op, args: impl FnOnce(&mut Buffer)) {
    DOC.with(|doc| {
        let mut buffer = doc.buffer.borrow_mut();
        buffer.word(op as u32);
        args(&mut buffer);
    });
}

fn new_node() -> NodeId {
    DOC.with(|doc| {
        let id = doc.next_node.get();
        doc.next_node.set(id + 1);
        NodeId(id)
    })
}

/// Runs `f` as one unit of work: effects are batched, and every DOM change
/// made inside is sent to the screen in a single flush at the end.
/// All entry points (events, network replies, timers) go through here.
pub(crate) fn with_flush<R>(f: impl FnOnce() -> R) -> R {
    DOC.with(|doc| doc.depth.set(doc.depth.get() + 1));
    let result = batch(f);
    let outermost = DOC.with(|doc| {
        doc.depth.set(doc.depth.get() - 1);
        doc.depth.get() == 0
    });
    if outermost {
        flush_now();
    }
    result
}

/// Flushes right away if we are not inside an event, reply or timer.
/// The reactive runtime calls this after it has run all pending effects, so
/// changes made from anywhere (for example a test) still reach the screen.
pub(crate) fn flush_if_idle() {
    if DOC.with(|doc| doc.depth.get() == 0) {
        flush_now();
    }
}

/// Sends the buffered changes to the platform. The buffer is taken out first,
/// so no borrow is held while JavaScript (or the test DOM) runs.
pub(crate) fn flush_now() {
    let buffer = DOC.with(|doc| std::mem::take(&mut *doc.buffer.borrow_mut()));
    if !buffer.is_empty() {
        platform::flush(&buffer.words, &buffer.bytes);
    }
}

// ----------------------------------------------------------------------
// Operations. Each one writes a single command into the buffer.
// ----------------------------------------------------------------------

pub(crate) fn create_element(tag: &str) -> NodeId {
    let id = new_node();
    push(Op::CreateElement, |b| {
        b.word(id.0);
        b.str(tag);
    });
    id
}

pub(crate) fn create_svg_element(tag: &str) -> NodeId {
    let id = new_node();
    push(Op::CreateSvgElement, |b| {
        b.word(id.0);
        b.str(tag);
    });
    id
}

pub(crate) fn create_text(text: &str) -> NodeId {
    let id = new_node();
    push(Op::CreateText, |b| {
        b.word(id.0);
        b.str(text);
    });
    id
}

pub(crate) fn create_comment() -> NodeId {
    let id = new_node();
    push(Op::CreateComment, |b| b.word(id.0));
    id
}

pub(crate) fn set_attr(node: NodeId, name: &str, value: &str) {
    push(Op::SetAttr, |b| {
        b.word(node.0);
        b.str(name);
        b.str(value);
    });
}

pub(crate) fn remove_attr(node: NodeId, name: &str) {
    push(Op::RemoveAttr, |b| {
        b.word(node.0);
        b.str(name);
    });
}

pub(crate) fn set_text(node: NodeId, text: &str) {
    push(Op::SetText, |b| {
        b.word(node.0);
        b.str(text);
    });
}

pub(crate) fn append(parent: NodeId, child: NodeId) {
    push(Op::Append, |b| {
        b.word(parent.0);
        b.word(child.0);
    });
}

/// Moves or inserts `child` right before `reference`, in whatever parent
/// `reference` has. Lists and dynamic views use this with a marker node.
pub(crate) fn insert_before(child: NodeId, reference: NodeId) {
    push(Op::InsertBefore, |b| {
        b.word(child.0);
        b.word(reference.0);
    });
}

/// Removes a node (and its children) from the screen and forgets it.
pub(crate) fn remove(node: NodeId) {
    push(Op::Remove, |b| b.word(node.0));
}

pub(crate) fn set_prop(node: NodeId, name: &str, value: &str) {
    push(Op::SetProp, |b| {
        b.word(node.0);
        b.str(name);
        b.str(value);
    });
}

pub(crate) fn set_bool(node: NodeId, name: &str, on: bool) {
    push(Op::SetBool, |b| {
        b.word(node.0);
        b.str(name);
        b.word(on as u32);
    });
}

pub(crate) fn toggle_class(node: NodeId, class: &str, on: bool) {
    push(Op::ToggleClass, |b| {
        b.word(node.0);
        b.str(class);
        b.word(on as u32);
    });
}

pub(crate) fn set_style(node: NodeId, property: &str, value: &str) {
    push(Op::SetStyle, |b| {
        b.word(node.0);
        b.str(property);
        b.str(value);
    });
}

/// Calls a method without arguments on a node: `focus`, `showModal`, `close`...
pub(crate) fn call(node: NodeId, method: &str) {
    push(Op::Call, |b| {
        b.word(node.0);
        b.str(method);
    });
}

pub(crate) fn mount(selector: &str, nodes: &[NodeId]) {
    push(Op::Mount, |b| {
        b.str(selector);
        b.word(nodes.len() as u32);
        for node in nodes {
            b.word(node.0);
        }
    });
}

/// Sets (or with an empty value removes) an attribute on `<html>`,
/// for example `data-theme`.
pub(crate) fn set_root_attr(name: &str, value: &str) {
    push(Op::SetRootAttr, |b| {
        b.str(name);
        b.str(value);
    });
}

/// Listens for an event. The handler belongs to the current owner and is
/// freed together with it.
pub(crate) fn listen(node: NodeId, event: &str, handler: impl Fn(&Event) + 'static) {
    // The handler runs inside the owner that created it, so anything it
    // creates (a toast, a timer) is cleaned up together with the component.
    let owner = crate::reactive::Owner::current();
    let handler: Handler = Rc::new(move |event: &Event| match owner {
        Some(owner) if owner.is_alive() => owner.run(|| handler(event)),
        Some(_) => {}
        None => handler(event),
    });
    let id = DOC.with(|doc| {
        let mut handlers = doc.handlers.borrow_mut();
        match doc.free_handlers.borrow_mut().pop() {
            Some(id) => {
                handlers[id as usize] = Some(handler);
                id
            }
            None => {
                handlers.push(Some(handler));
                handlers.len() as u32 - 1
            }
        }
    });
    push(Op::Listen, |b| {
        b.word(node.0);
        b.str(event);
        b.word(id);
    });
    on_cleanup(move || {
        DOC.with(|doc| {
            doc.handlers.borrow_mut()[id as usize] = None;
            doc.free_handlers.borrow_mut().push(id);
        });
    });
}

/// Called by the platform when an event fires. Returns true if the handler
/// asked to prevent the browser's default action.
pub(crate) fn dispatch(handler: u32, event: Event) -> bool {
    let handler = DOC.with(|doc| {
        doc.handlers
            .borrow()
            .get(handler as usize)
            .cloned()
            .flatten()
    });
    match handler {
        Some(handler) => {
            with_flush(|| handler(&event));
            event.was_prevented()
        }
        // The node was removed while the event was on its way. Nothing to do.
        None => false,
    }
}

/// Number of live event handlers. Tests use this to prove nothing leaks.
pub fn live_handler_count() -> usize {
    DOC.with(|doc| doc.handlers.borrow().iter().filter(|h| h.is_some()).count())
}
