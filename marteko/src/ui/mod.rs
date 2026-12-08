//! The Marteko component library.
//!
//! Every component is a small builder: create it with `new`, chain options,
//! and pass it anywhere a view is expected.
//!
//! ```
//! use marteko::prelude::*;
//! use marteko::ui::*;
//!
//! let name = signal(String::new());
//! let view = stack().child((
//!     TextField::new("Name", name).placeholder("Ada Lovelace"),
//!     Button::new("Save").primary().on_click(move |_| println!("{}", name.get())),
//! ));
//! ```
//!
//! ## How the components stay fast
//!
//! - All visual states (hover, pressed, focus, loading, open/closed
//!   animations, tooltips) are pure CSS. No Rust code runs for them.
//! - Reactive options (`disabled`, `loading`, `error`...) update one
//!   attribute each, never the whole component.
//! - Content that is not visible is not built: a dialog creates its body
//!   when it opens and disposes it when it closes; tabs only build the
//!   selected panel; `VirtualList` only builds the visible rows.
//!
//! ## Styling
//!
//! Components only set `mk-*` classes and `data-*` attributes. The look lives
//! in `assets/marteko.css`, inside CSS cascade layers, so your own CSS always
//! wins. Restyle with tokens, override a class, or bring your own CSS.

mod button;
mod dialog;
mod display;
mod field;
mod icon;
mod tabs;
mod theme;
mod toast;
mod virtual_list;

pub use button::{Button, Size, Variant};
pub use dialog::Dialog;
pub use display::{
    Avatar, Badge, Card, EmptyState, Tone, keycap, row, skeleton, spinner, stack, tooltip,
};
pub use field::{Switch, TextArea, TextField};
pub use icon::{Icon, icon};
pub use tabs::{Segmented, Tabs};
pub use theme::{ThemeMode, ThemeSwitch, theme};
pub use toast::{toast, toast_error, toaster};
pub use virtual_list::VirtualList;

use std::cell::Cell;

/// A stored event handler.
pub(crate) type Handler = Box<dyn Fn(&crate::Event)>;

thread_local! {
    static NEXT_ID: Cell<u32> = const { Cell::new(0) };
}

/// A unique id for linking labels to inputs (`for` / `id`).
pub(crate) fn unique_id(prefix: &str) -> String {
    NEXT_ID.with(|n| {
        n.set(n.get() + 1);
        format!("{prefix}-{}", n.get())
    })
}
