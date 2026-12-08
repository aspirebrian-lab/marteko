//! Views: building what is on the screen.
//!
//! A component is a plain function that returns a `View`. It runs **once**.
//! The parts that can change are closures (`move || ...`) or signals; Marteko
//! wraps each of them in its own small effect, so a change updates exactly
//! one text node, one attribute or one list row, and nothing else.
//!
//! ```
//! use marteko::prelude::*;
//!
//! fn counter() -> View {
//!     let count = signal(0);
//!     div().class("counter").child((
//!         p().child(("Clicked ", count, " times")),
//!         button().text("Click me").on_click(move |_| count.update(|n| *n += 1)),
//!     ))
//!     .into()
//! }
//! # marteko::testing::mount_test(counter);
//! ```

mod chart;
mod element;
mod list;

pub use chart::chart;
pub use element::*;
pub use list::each;

use std::cell::RefCell;
use std::fmt::Display;
use std::rc::Rc;

use crate::dom::{self, NodeId};
use crate::reactive::{Memo, Owner, Signal, effect, memo, untrack};

/// Something that can be put on the screen: a list of top-level nodes.
///
/// Views are cheap: the nodes already exist, a `View` only remembers which
/// ones are at the top so a parent can attach them.
#[derive(Default)]
pub struct View {
    pieces: Vec<Piece>,
}

/// Adds the nodes that a part has now.
type Nodes = dyn Fn(&mut Vec<NodeId>);

/// What is at the top of a view.
#[derive(Clone)]
enum Piece {
    Node(NodeId),
    /// A part that changes by itself. It says which nodes it has now; the marker comes after
    /// them and stays.
    Region(Rc<Nodes>, NodeId),
}

/// The nodes that are there now.
fn nodes_of(pieces: &[Piece], out: &mut Vec<NodeId>) {
    for piece in pieces {
        match piece {
            Piece::Node(node) => out.push(*node),
            Piece::Region(nodes, marker) => {
                nodes(out);
                out.push(*marker);
            }
        }
    }
}

impl std::fmt::Debug for View {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("View").field(&self.nodes()).finish()
    }
}

impl View {
    /// A view that shows nothing.
    pub fn empty() -> View {
        View::default()
    }

    pub(crate) fn one(node: NodeId) -> View {
        View { pieces: vec![Piece::Node(node)] }
    }

    fn region(nodes: impl Fn(&mut Vec<NodeId>) + 'static, marker: NodeId) -> View {
        View { pieces: vec![Piece::Region(Rc::new(nodes), marker)] }
    }

    /// The first node. A row of a list always has one.
    fn first(&self) -> NodeId {
        match &self.pieces[0] {
            Piece::Node(node) => *node,
            Piece::Region(..) => self.nodes()[0],
        }
    }

    /// The nodes that are there now. Something can change after this, so whoever wants to
    /// remove or move a view asks again.
    pub(crate) fn nodes(&self) -> Vec<NodeId> {
        let mut nodes = Vec::with_capacity(self.pieces.len());
        nodes_of(&self.pieces, &mut nodes);
        nodes
    }
}

/// Anything that can become a `View`: elements, text, numbers, signals,
/// closures, `Option`s, `Vec`s and tuples of those.
pub trait IntoView {
    fn into_view(self) -> View;

    /// Text-like values return their text here. A reactive closure that
    /// returns text then updates one text node in place instead of
    /// replacing nodes. You never need to call this yourself.
    #[doc(hidden)]
    fn into_text(self) -> Result<String, Self>
    where
        Self: Sized,
    {
        Err(self)
    }
}

impl IntoView for View {
    fn into_view(self) -> View {
        self
    }
}

impl IntoView for () {
    fn into_view(self) -> View {
        View::empty()
    }
}

macro_rules! text_like {
    ($($t:ty),*) => {$(
        impl IntoView for $t {
            fn into_view(self) -> View {
                View::one(dom::create_text(&self.to_string()))
            }
            fn into_text(self) -> Result<String, Self> {
                Ok(self.to_string())
            }
        }
    )*};
}
text_like!(
    &str, String, char, i8, i16, i32, i64, isize, u8, u16, u32, u64, usize, f32, f64
);

impl IntoView for &String {
    fn into_view(self) -> View {
        self.as_str().into_view()
    }
    fn into_text(self) -> Result<String, Self> {
        Ok(self.clone())
    }
}

impl<V: IntoView> IntoView for Option<V> {
    fn into_view(self) -> View {
        match self {
            Some(v) => v.into_view(),
            None => View::empty(),
        }
    }
}

impl<V: IntoView> IntoView for Vec<V> {
    fn into_view(self) -> View {
        let mut pieces = Vec::new();
        for v in self {
            pieces.extend(v.into_view().pieces);
        }
        View { pieces }
    }
}

macro_rules! tuples {
    ($($name:ident),+) => {
        impl<$($name: IntoView),+> IntoView for ($($name,)+) {
            #[allow(non_snake_case)]
            fn into_view(self) -> View {
                let ($($name,)+) = self;
                let mut pieces = Vec::new();
                $(pieces.extend($name.into_view().pieces);)+
                View { pieces }
            }
        }
    };
}
tuples!(A);
tuples!(A, B);
tuples!(A, B, C);
tuples!(A, B, C, D);
tuples!(A, B, C, D, E);
tuples!(A, B, C, D, E, F);
tuples!(A, B, C, D, E, F, G);
tuples!(A, B, C, D, E, F, G, H);
tuples!(A, B, C, D, E, F, G, H, I);
tuples!(A, B, C, D, E, F, G, H, I, J);
tuples!(A, B, C, D, E, F, G, H, I, J, K);
tuples!(A, B, C, D, E, F, G, H, I, J, K, L);
tuples!(A, B, C, D, E, F, G, H, I, J, K, L, M);
tuples!(A, B, C, D, E, F, G, H, I, J, K, L, M, N);
tuples!(A, B, C, D, E, F, G, H, I, J, K, L, M, N, O);
tuples!(A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P);

/// A signal shows its current value as text and keeps it up to date.
impl<T: Display + 'static> IntoView for Signal<T> {
    fn into_view(self) -> View {
        reactive_text(move || self.with(|v| v.to_string()))
    }
}

impl<T: Display + 'static> IntoView for Memo<T> {
    fn into_view(self) -> View {
        reactive_text(move || self.with(|v| v.to_string()))
    }
}

/// A closure becomes a reactive part of the view: it runs again when the
/// signals it reads change. If it returns text, one text node is updated in
/// place. Otherwise the old nodes are replaced by the new ones.
impl<F, V> IntoView for F
where
    F: Fn() -> V + 'static,
    V: IntoView,
{
    fn into_view(self) -> View {
        dynamic(self)
    }
}

/// One text node, updated in place whenever `f` returns something new.
pub fn reactive_text(f: impl Fn() -> String + 'static) -> View {
    let node = dom::create_text("");
    effect(move || dom::set_text(node, &f()));
    View::one(node)
}

/// Shows whatever `f` returns, and swaps it when the signals `f` reads change.
///
/// An invisible marker node (a comment) stays at the end of the region so
/// new content can be inserted in the right place.
pub fn dynamic<V: IntoView>(f: impl Fn() -> V + 'static) -> View {
    let marker = dom::create_comment();
    let current: Rc<RefCell<View>> = Rc::default();
    let text_node: Rc<RefCell<Option<NodeId>>> = Rc::new(RefCell::new(None));
    let is_first = Rc::new(std::cell::Cell::new(true));

    {
        let current = Rc::clone(&current);
        effect(move || {
            // Each run gets a fresh owner, so everything the previous view
            // created (components, requests, timers, streams) is disposed
            // when the view is replaced.
            let owner = Owner::new_child();
            let value = owner.run_tracked(&f);
            // Building the view must not subscribe this effect to signals the
            // children read; only `f` itself decides when to rebuild.
            // (`run` clears the observer, so this part is untracked.)
            let new = owner.run(|| match value.into_text() {
                Ok(text) => {
                    let existing = *text_node.borrow();
                    match existing {
                        Some(node) if !is_first.get() => {
                            dom::set_text(node, &text);
                            None
                        }
                        _ => {
                            let node = dom::create_text(&text);
                            *text_node.borrow_mut() = Some(node);
                            Some(View::one(node))
                        }
                    }
                }
                Err(value) => {
                    *text_node.borrow_mut() = None;
                    Some(value.into_view())
                }
            });
            let Some(new) = new else { return };
            // The first time, whoever asked for this view puts it on the screen.
            if !is_first.replace(false) {
                for node in current.borrow().nodes() {
                    dom::remove(node);
                }
                for node in new.nodes() {
                    dom::insert_before(node, marker);
                }
            }
            *current.borrow_mut() = new;
        });
    }

    View::region(move |out| nodes_of(&current.borrow().pieces, out), marker)
}

/// Shows `view` while `when` is true.
///
/// Faster than a plain closure: the condition goes through a memo, so the
/// content is only rebuilt when the condition flips, not every time the
/// signals behind it change.
///
/// ```
/// use marteko::prelude::*;
/// let open = signal(false);
/// let panel = show(move || open.get(), || p().text("Hello"));
/// ```
pub fn show<V: IntoView>(
    when: impl Fn() -> bool + 'static,
    view: impl Fn() -> V + 'static,
) -> View {
    let condition = memo(when);
    dynamic(move || {
        if condition.get() {
            Some(untrack(&view))
        } else {
            None
        }
    })
}

/// Like `show`, with something to display when the condition is false.
pub fn show_else<A: IntoView, B: IntoView>(
    when: impl Fn() -> bool + 'static,
    view: impl Fn() -> A + 'static,
    fallback: impl Fn() -> B + 'static,
) -> View {
    let condition = memo(when);
    dynamic(move || {
        if condition.get() {
            untrack(&view).into_view()
        } else {
            untrack(&fallback).into_view()
        }
    })
}

/// Shows a different view per value of `key`, rebuilding only when the key
/// changes. Handy for routes and tabs.
pub fn switch<K, V>(key: impl Fn() -> K + 'static, view: impl Fn(K) -> V + 'static) -> View
where
    K: Clone + PartialEq + 'static,
    V: IntoView,
{
    let key = memo(key);
    dynamic(move || {
        let k = key.get();
        untrack(|| view(k)).into_view()
    })
}
