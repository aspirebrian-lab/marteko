//! Dialogs, built on the browser's own `<dialog>` element: it handles focus,
//! the Escape key and the backdrop for us, and is accessible out of the box.

use std::rc::Rc;

use crate::dom;
use crate::reactive::{Signal, effect};
use crate::view::{IntoView, View, dialog, div, h2, p, show};

use super::button::Button;
use super::icon::Icon;
use super::unique_id;

/// A modal dialog, open while `open` is true.
///
/// The body is only built while the dialog is open, and disposed when it
/// closes, so a closed dialog costs nothing.
///
/// ```
/// use marteko::prelude::*;
/// use marteko::ui::*;
///
/// let open = signal(false);
/// let view = (
///     Button::new("Delete…").on_click(move |_| open.set(true)),
///     Dialog::new(open, "Delete channel?")
///         .description("This cannot be undone.")
///         .actions(move || (
///             Button::new("Cancel").on_click(move |_| open.set(false)),
///             Button::new("Delete").danger(),
///         )),
/// );
/// ```
pub struct Dialog {
    open: Signal<bool>,
    title: String,
    description: Option<String>,
    body: Option<Rc<dyn Fn() -> View>>,
    actions: Option<Rc<dyn Fn() -> View>>,
    dismissible: bool,
}

impl Dialog {
    pub fn new(open: Signal<bool>, title: impl Into<String>) -> Dialog {
        Dialog {
            open,
            title: title.into(),
            description: None,
            body: None,
            actions: None,
            dismissible: true,
        }
    }
    pub fn description(mut self, text: impl Into<String>) -> Self {
        self.description = Some(text.into());
        self
    }
    /// The content, built each time the dialog opens.
    pub fn body<V: IntoView>(mut self, body: impl Fn() -> V + 'static) -> Self {
        self.body = Some(Rc::new(move || body().into_view()));
        self
    }
    /// Buttons at the bottom, built each time the dialog opens.
    pub fn actions<V: IntoView>(mut self, actions: impl Fn() -> V + 'static) -> Self {
        self.actions = Some(Rc::new(move || actions().into_view()));
        self
    }
    /// Without this, Escape, the close button and the backdrop do not close
    /// the dialog. Use it when the user must make a choice.
    pub fn not_dismissible(mut self) -> Self {
        self.dismissible = false;
        self
    }
}

impl IntoView for Dialog {
    fn into_view(self) -> View {
        let open = self.open;
        let title_id = unique_id("mk-dialog-title");
        let dismissible = self.dismissible;
        let body = self.body;
        let actions = self.actions;
        let description = self.description;
        let title = self.title;
        let tid = title_id.clone();

        let el = dialog()
            .class("mk-dialog")
            .attr("aria-labelledby", title_id)
            // Escape fires `cancel`. Keep the signal in sync, or block it.
            .on("cancel", move |e| {
                e.prevent_default();
                if dismissible {
                    open.set(false);
                }
            })
            // A click on the dialog element itself (not its content) is a click on the backdrop.
            .on("click", move |e| {
                if dismissible && e.on_self {
                    open.set(false);
                }
            })
            .child(show(
                move || open.get(),
                move || {
                    let body = body.clone();
                    let actions = actions.clone();
                    (
                        div().class("mk-dialog-header").child((
                            div().child((
                                h2().class("mk-dialog-title")
                                    .attr("id", tid.clone())
                                    .text(title.clone()),
                                description
                                    .clone()
                                    .map(|d| p().class("mk-dialog-description").text(d)),
                            )),
                            dismissible.then(|| {
                                Button::icon_only(Icon::Close, "Close")
                                    .small()
                                    .on_click(move |_| open.set(false))
                            }),
                        )),
                        body.map(|b| div().class("mk-dialog-body").child(b())),
                        actions.map(|a| div().class("mk-dialog-actions").child(a())),
                    )
                },
            ));

        let node = el.node();
        effect(move || {
            if open.get() {
                dom::call(node, "showModal");
            } else {
                dom::call(node, "close");
            }
        });
        el.into_view()
    }
}
