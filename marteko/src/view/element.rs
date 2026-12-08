//! Elements and their builder methods.
//!
//! ```
//! use marteko::prelude::*;
//!
//! let name = signal(String::new());
//! let form = div()
//!     .class("card")
//!     .attr("title", "Profile")
//!     .class_when("filled", move || !name.with(|n| n.is_empty()))
//!     .child(input().bind_value(name).attr("placeholder", "Your name"));
//! ```

use crate::dom::{self, Event, NodeId};
use crate::reactive::{Signal, effect, signal};

use super::{IntoView, View};

/// An element under construction. Every method changes the real element
/// right away and returns it, so calls can be chained.
#[must_use = "an element does nothing until it is added to a view"]
pub struct El {
    pub(crate) node: NodeId,
}

impl From<El> for View {
    fn from(el: El) -> View {
        View::one(el.node)
    }
}

impl IntoView for El {
    fn into_view(self) -> View {
        View::one(self.node)
    }
}

/// Creates any HTML element by tag name. Most tags also have a shortcut
/// function, like `div()` or `button()`.
pub fn el(tag: &str) -> El {
    El {
        node: dom::create_element(tag),
    }
}

/// A piece of code, in colours. Every part has the kind of word that it is (`word`, `type`,
/// `text`, `number`, `note`, or nothing), and the letters themselves.
pub fn code_block(parts: &[(&str, &str)]) -> El {
    let spans = parts.iter().map(|(kind, text)| match *kind {
        "" => text.into_view(),
        _ => el("span").class(&format!("mk-code-{kind}")).child(*text).into_view(),
    });
    // With a keyboard, long lines can only be read when it can have the focus.
    el("pre").class("mk-code").attr("tabindex", "0").child(el("code").children(spans))
}

/// Creates an SVG element (`svg`, `path`, `circle`...). SVG needs its own
/// namespace in the browser, so it has its own constructor.
pub fn svg_el(tag: &str) -> El {
    El {
        node: dom::create_svg_element(tag),
    }
}

macro_rules! tags {
    ($($name:ident => $tag:literal),* $(,)?) => {$(
        #[doc = concat!("Creates a `<", $tag, ">` element.")]
        pub fn $name() -> El { el($tag) }
    )*};
}

tags!(
    a => "a", article => "article", aside => "aside", b => "b", button => "button",
    code => "code", details => "details", dialog => "dialog", div => "div", em => "em",
    footer => "footer", form => "form", h1 => "h1", h2 => "h2", h3 => "h3", h4 => "h4",
    header => "header", hr => "hr", i => "i", img => "img", input => "input", kbd => "kbd",
    label => "label", li => "li", main_el => "main", nav => "nav", ol => "ol", p => "p",
    pre => "pre", section => "section", select => "select", option => "option",
    small => "small", span => "span", strong => "strong", summary => "summary",
    table => "table", tbody => "tbody", td => "td", textarea => "textarea", th => "th",
    thead => "thead", time => "time", tr => "tr", ul => "ul",
);

/// The plain values an attribute can take.
pub trait AttrPrimitive {
    /// `None` removes the attribute.
    fn to_attr(&self) -> Option<String>;
}

impl AttrPrimitive for &str {
    fn to_attr(&self) -> Option<String> {
        Some(self.to_string())
    }
}
impl AttrPrimitive for String {
    fn to_attr(&self) -> Option<String> {
        Some(self.clone())
    }
}
impl AttrPrimitive for bool {
    fn to_attr(&self) -> Option<String> {
        self.then(String::new)
    }
}
impl<T: AttrPrimitive> AttrPrimitive for Option<T> {
    fn to_attr(&self) -> Option<String> {
        self.as_ref().and_then(|v| v.to_attr())
    }
}
macro_rules! number_attr {
    ($($t:ty),*) => {$(
        impl AttrPrimitive for $t {
            fn to_attr(&self) -> Option<String> { Some(self.to_string()) }
        }
    )*};
}
number_attr!(i32, i64, u32, u64, usize, f32, f64);

fn write_attr(node: NodeId, name: &str, value: Option<String>) {
    match value {
        Some(v) => dom::set_attr(node, name, &v),
        None => dom::remove_attr(node, name),
    }
}

/// A reactive value: see [`reactive`].
pub struct Reactive<F>(pub F);

/// A reference to an element, to call methods on it later (focus, scroll...).
///
/// ```
/// use marteko::prelude::*;
/// let field = NodeRef::new();
/// let view = input().node_ref(field);
/// // later, for example in a click handler:
/// field.focus();
/// ```
#[derive(Clone, Copy)]
pub struct NodeRef(Signal<Option<NodeId>>);

impl NodeRef {
    pub fn new() -> NodeRef {
        NodeRef(signal(None))
    }

    /// The node, once the element was created.
    pub fn get(&self) -> Option<NodeId> {
        self.0.get_untracked()
    }

    pub fn focus(&self) {
        self.call("focus");
    }

    /// Calls a method without arguments on the element.
    pub fn call(&self, method: &str) {
        if let Some(node) = self.get() {
            dom::call(node, method);
        }
    }

    /// Sets a DOM property, like `scrollTop` or `value`.
    pub fn set_prop(&self, name: &str, value: &str) {
        if let Some(node) = self.get() {
            dom::set_prop(node, name, value);
        }
    }

    /// Scrolls a scrollable element to its very bottom, after the current
    /// DOM changes are on the screen.
    pub fn scroll_to_bottom(&self) {
        self.call("scrollToBottom");
    }
}

impl Default for NodeRef {
    fn default() -> Self {
        NodeRef::new()
    }
}

impl El {
    /// Sets an attribute. The value may be fixed or a closure.
    pub fn attr(self, name: &'static str, value: impl IntoAttr) -> Self {
        value.into_attr().apply(self.node, name);
        self
    }

    /// Adds one or more classes, separated by spaces.
    pub fn class(self, classes: &str) -> Self {
        for class in classes.split_whitespace() {
            dom::toggle_class(self.node, class, true);
        }
        self
    }

    /// Adds `class` while `when` is true. Only that one class is touched when
    /// the condition changes.
    pub fn class_when(self, class: &'static str, when: impl Fn() -> bool + 'static) -> Self {
        let node = self.node;
        effect(move || dom::toggle_class(node, class, when()));
        self
    }

    /// Sets an inline style property, for example a CSS variable:
    /// `.style("--progress", move || format!("{}%", p.get()))`.
    pub fn style(self, property: &'static str, value: impl IntoAttr) -> Self {
        let node = self.node;
        match value.into_attr() {
            AttrInput::Fixed(v) => dom::set_style(node, property, &v.unwrap_or_default()),
            AttrInput::Dynamic(f) => {
                effect(move || dom::set_style(node, property, &f().unwrap_or_default()))
            }
        }
        self
    }

    /// Sets a DOM property (not an attribute), like `value`.
    pub fn prop(self, name: &'static str, value: impl IntoAttr) -> Self {
        let node = self.node;
        match value.into_attr() {
            AttrInput::Fixed(v) => dom::set_prop(node, name, &v.unwrap_or_default()),
            AttrInput::Dynamic(f) => {
                effect(move || dom::set_prop(node, name, &f().unwrap_or_default()))
            }
        }
        self
    }

    /// Sets a true/false DOM property, like `disabled` or `checked`.
    pub fn bool_prop(self, name: &'static str, value: impl Fn() -> bool + 'static) -> Self {
        let node = self.node;
        effect(move || dom::set_bool(node, name, value()));
        self
    }

    /// `disabled` while the condition is true.
    pub fn disabled(self, when: impl Fn() -> bool + 'static) -> Self {
        self.bool_prop("disabled", when)
    }

    /// Adds a child: an element, text, a signal, a closure, or a tuple of those.
    pub fn child(self, child: impl IntoView) -> Self {
        for node in child.into_view().nodes() {
            dom::append(self.node, node);
        }
        self
    }

    /// Adds several children from an iterator.
    pub fn children<V: IntoView>(self, children: impl IntoIterator<Item = V>) -> Self {
        for child in children {
            for node in child.into_view().nodes() {
                dom::append(self.node, node);
            }
        }
        self
    }

    /// Adds text. Same as `child`, reads better for plain text.
    pub fn text(self, text: impl IntoView) -> Self {
        self.child(text)
    }

    /// Listens for any DOM event by name.
    pub fn on(self, event: &str, handler: impl Fn(&Event) + 'static) -> Self {
        dom::listen(self.node, event, handler);
        self
    }

    pub fn on_click(self, handler: impl Fn(&Event) + 'static) -> Self {
        self.on("click", handler)
    }

    /// Runs on every keystroke in an input, with the new text.
    pub fn on_input(self, handler: impl Fn(String) + 'static) -> Self {
        self.on("input", move |e| handler(e.value.clone()))
    }

    pub fn on_keydown(self, handler: impl Fn(&Event) + 'static) -> Self {
        self.on("keydown", handler)
    }

    /// Runs when a form is submitted. The page does not reload.
    pub fn on_submit(self, handler: impl Fn() + 'static) -> Self {
        self.on("submit", move |e| {
            e.prevent_default();
            handler();
        })
    }

    /// Two-way binding: the input shows the signal, and typing updates it.
    pub fn bind_value(self, value: Signal<String>) -> Self {
        let node = self.node;
        effect(move || value.with(|v| dom::set_prop(node, "value", v)));
        self.on("input", move |e| value.set(e.value.clone()))
    }

    /// Two-way binding for checkboxes.
    pub fn bind_checked(self, checked: Signal<bool>) -> Self {
        let node = self.node;
        effect(move || dom::set_bool(node, "checked", checked.get()));
        self.on("change", move |e| checked.set(e.checked))
    }

    /// Stores this element in a `NodeRef`.
    pub fn node_ref(self, node_ref: NodeRef) -> Self {
        node_ref.0.set(Some(self.node));
        self
    }

    /// Escape hatch: anything you like, with access to the node.
    pub fn with(self, f: impl FnOnce(&El)) -> Self {
        f(&self);
        self
    }

    /// The underlying node.
    pub fn node(&self) -> NodeId {
        self.node
    }
}

/// Values accepted by `attr`, `style` and `prop`: fixed values or closures.
pub trait IntoAttr {
    fn into_attr(self) -> AttrInput;
}

#[doc(hidden)]
pub enum AttrInput {
    Fixed(Option<String>),
    Dynamic(Box<dyn Fn() -> Option<String>>),
}

impl AttrInput {
    fn apply(self, node: NodeId, name: &'static str) {
        match self {
            AttrInput::Fixed(v) => write_attr(node, name, v),
            AttrInput::Dynamic(f) => effect(move || write_attr(node, name, f())),
        }
    }
}

impl<T: AttrPrimitive> IntoAttr for T {
    fn into_attr(self) -> AttrInput {
        AttrInput::Fixed(self.to_attr())
    }
}

impl<F, T> IntoAttr for Reactive<F>
where
    F: Fn() -> T + 'static,
    T: AttrPrimitive,
{
    fn into_attr(self) -> AttrInput {
        let f = self.0;
        AttrInput::Dynamic(Box::new(move || f().to_attr()))
    }
}

impl<T: AttrPrimitive + Clone + 'static> IntoAttr for Signal<T> {
    fn into_attr(self) -> AttrInput {
        AttrInput::Dynamic(Box::new(move || self.with(|v| v.to_attr())))
    }
}

/// Wraps a closure so it can be used as a reactive attribute, style or prop:
/// `.attr("aria-expanded", reactive(move || open.get()))`.
///
/// Closures cannot be accepted directly here, because `&str` and closures
/// would then clash in Rust's trait system. One word is a small price.
pub fn reactive<F, T>(f: F) -> Reactive<F>
where
    F: Fn() -> T + 'static,
    T: AttrPrimitive,
{
    Reactive(f)
}
