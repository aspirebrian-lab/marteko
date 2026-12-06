//! # BLAST
//!
//! A fast, readable frontend framework for Rust.
//!
//! - **Fine-grained reactivity**: a change updates exactly the text node,
//!   attribute or list row that depends on it. No virtual DOM.
//! - **One crossing per event**: DOM changes are batched into a command
//!   buffer and applied by JavaScript in a single call.
//! - **Server-side rendering**: the same components produce HTML on the server.
//! - **Components and styling included**: see [`ui`] and `assets/blast.css`.
//! - **No dependencies**.
//!
//! ```
//! use blast::prelude::*;
//!
//! fn counter() -> View {
//!     let count = signal(0);
//!     let double = memo(move || count.get() * 2);
//!
//!     div().class("counter").child((
//!         p().child(("Clicked ", count, " times (double: ", double, ")")),
//!         button().text("Click me").on_click(move |_| count.update(|n| *n += 1)),
//!     ))
//!     .into()
//! }
//! # let app = blast::testing::mount_test(counter);
//! # app.click("button");
//! # assert_eq!(app.text_of("p"), "Clicked 1 times (double: 2)");
//! ```
//!
//! ## Reading order for the source
//!
//! 1. `reactive/` – signals, memos, effects, owners
//! 2. `view/` – elements, dynamic views, keyed lists
//! 3. `dom/` – the command buffer
//! 4. `platform/` – the browser bridge and the in-memory test document
//! 5. `ui/` – the component library

mod app;
mod dom;
mod platform;
mod reactive;
mod view;

pub mod browser;
pub mod json;
pub mod net;
pub mod router;
pub mod ui;

#[cfg(not(target_arch = "wasm32"))]
pub mod ssr;
#[cfg(not(target_arch = "wasm32"))]
pub mod testing;

pub use app::{initial_data, mount};
pub use dom::{Event, NodeId, live_handler_count};
pub use reactive::*;
pub use view::*;

/// The files the browser needs: the JavaScript bridge and the stylesheet.
/// A server can serve these directly.
pub mod assets {
    /// The JavaScript bridge (`blast.js`).
    pub const JS: &str = include_str!("../assets/blast.js");
    /// The BLAST design system (`blast.css`).
    pub const CSS: &str = include_str!("../assets/blast.css");
}

/// Everything you need in one line: `use blast::prelude::*;`
pub mod prelude {
    pub use crate::dom::Event;
    pub use crate::reactive::{
        Memo, Owner, Signal, batch, effect, expect_context, memo, on_cleanup, provide_context,
        root, signal, untrack, use_context,
    };
    pub use crate::view::*;
    pub use crate::{mount, ui};
}
