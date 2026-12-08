//! Text fields, text areas and switches.

use std::rc::Rc;

use crate::dom::Event;
use crate::reactive::Signal;
use crate::view::{El, IntoView, NodeRef, View, div, input, label, reactive, show, span, textarea};

use super::unique_id;

/// A labelled text input bound to a signal.
///
/// ```
/// use marteko::prelude::*;
/// use marteko::ui::*;
///
/// let email = signal(String::new());
/// let field = TextField::new("Email", email)
///     .kind("email")
///     .hint("We never share it.")
///     .error(move || (!email.with(|e| e.is_empty() || e.contains('@'))).then(|| "That is not an email address".into()));
/// ```
#[must_use = "a field does nothing until it is added to a view"]
pub struct TextField {
    label: String,
    value: Signal<String>,
    kind: &'static str,
    placeholder: Option<String>,
    hint: Option<String>,
    error: Option<Box<dyn Fn() -> Option<String>>>,
    autofocus: bool,
    max_length: Option<usize>,
    node_ref: Option<NodeRef>,
    on_keydown: Option<super::Handler>,
}

impl TextField {
    pub fn new(label: impl Into<String>, value: Signal<String>) -> TextField {
        TextField {
            label: label.into(),
            value,
            kind: "text",
            placeholder: None,
            hint: None,
            error: None,
            autofocus: false,
            max_length: None,
            node_ref: None,
            on_keydown: None,
        }
    }

    /// The input type: `"text"`, `"email"`, `"password"`, `"search"`...
    pub fn kind(mut self, kind: &'static str) -> Self {
        self.kind = kind;
        self
    }
    pub fn placeholder(mut self, text: impl Into<String>) -> Self {
        self.placeholder = Some(text.into());
        self
    }
    /// Small help text under the field.
    pub fn hint(mut self, text: impl Into<String>) -> Self {
        self.hint = Some(text.into());
        self
    }
    /// A validation message; `None` means the value is fine.
    pub fn error(mut self, check: impl Fn() -> Option<String> + 'static) -> Self {
        self.error = Some(Box::new(check));
        self
    }
    pub fn autofocus(mut self) -> Self {
        self.autofocus = true;
        self
    }
    pub fn max_length(mut self, n: usize) -> Self {
        self.max_length = Some(n);
        self
    }
    pub fn node_ref(mut self, node_ref: NodeRef) -> Self {
        self.node_ref = Some(node_ref);
        self
    }
    pub fn on_keydown(mut self, handler: impl Fn(&Event) + 'static) -> Self {
        self.on_keydown = Some(Box::new(handler));
        self
    }
}

impl IntoView for TextField {
    fn into_view(self) -> View {
        let id = unique_id("mk-field");
        let error_id = format!("{id}-error");
        let error: Option<Rc<dyn Fn() -> Option<String>>> = self.error.map(Rc::from);

        let mut field = input()
            .class("mk-input")
            .attr("id", id.clone())
            .attr("type", self.kind)
            .attr("placeholder", self.placeholder)
            .attr("maxlength", self.max_length)
            .attr("autofocus", self.autofocus)
            .bind_value(self.value);
        if let Some(node_ref) = self.node_ref {
            field = field.node_ref(node_ref);
        }
        if let Some(handler) = self.on_keydown {
            field = field.on_keydown(handler);
        }
        if let Some(check) = error.clone() {
            field = field
                .attr(
                    "aria-invalid",
                    reactive(move || if check().is_some() { "true" } else { "false" }),
                )
                .attr("aria-describedby", error_id.clone());
        }
        // The message only exists while there is an error.
        let error_view = error.map(|check| {
            let message = Rc::clone(&check);
            show(
                move || check().is_some(),
                move || {
                    let message = Rc::clone(&message);
                    span()
                        .class("mk-field-error")
                        .attr("id", error_id.clone())
                        .attr("role", "alert")
                        .child(move || message().unwrap_or_default())
                },
            )
        });

        div()
            .class("mk-field")
            .child((
                label()
                    .class("mk-field-label")
                    .attr("for", id)
                    .text(self.label),
                field,
                self.hint.map(|h| span().class("mk-field-hint").text(h)),
                error_view,
            ))
            .into_view()
    }
}

/// A multi-line text field that grows with its content (CSS only).
#[must_use = "a text area does nothing until it is added to a view"]
pub struct TextArea {
    value: Signal<String>,
    label: Option<String>,
    placeholder: Option<String>,
    rows: u32,
    node_ref: Option<NodeRef>,
    on_keydown: Option<super::Handler>,
}

impl TextArea {
    pub fn new(value: Signal<String>) -> TextArea {
        TextArea {
            value,
            label: None,
            placeholder: None,
            rows: 1,
            node_ref: None,
            on_keydown: None,
        }
    }
    /// A visible label. Without one, set a placeholder: it doubles as the
    /// label for screen readers.
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.label = Some(text.into());
        self
    }
    pub fn placeholder(mut self, text: impl Into<String>) -> Self {
        self.placeholder = Some(text.into());
        self
    }
    pub fn rows(mut self, rows: u32) -> Self {
        self.rows = rows;
        self
    }
    pub fn node_ref(mut self, node_ref: NodeRef) -> Self {
        self.node_ref = Some(node_ref);
        self
    }
    pub fn on_keydown(mut self, handler: impl Fn(&Event) + 'static) -> Self {
        self.on_keydown = Some(Box::new(handler));
        self
    }
}

impl IntoView for TextArea {
    fn into_view(self) -> View {
        let id = unique_id("mk-textarea");
        let mut area: El = textarea()
            .class("mk-textarea")
            .attr("id", id.clone())
            .attr("rows", self.rows)
            .attr(
                "aria-label",
                if self.label.is_none() {
                    self.placeholder.clone()
                } else {
                    None
                },
            )
            .attr("placeholder", self.placeholder)
            .bind_value(self.value);
        if let Some(node_ref) = self.node_ref {
            area = area.node_ref(node_ref);
        }
        if let Some(handler) = self.on_keydown {
            area = area.on_keydown(handler);
        }
        match self.label {
            Some(text) => div()
                .class("mk-field")
                .child((
                    label().class("mk-field-label").attr("for", id).text(text),
                    area,
                ))
                .into_view(),
            None => area.into_view(),
        }
    }
}

/// An on/off switch bound to a signal.
#[must_use = "a switch does nothing until it is added to a view"]
pub struct Switch {
    label: String,
    checked: Signal<bool>,
}

impl Switch {
    pub fn new(label: impl Into<String>, checked: Signal<bool>) -> Switch {
        Switch {
            label: label.into(),
            checked,
        }
    }
}

impl IntoView for Switch {
    fn into_view(self) -> View {
        label()
            .class("mk-switch")
            .child((
                input()
                    .attr("type", "checkbox")
                    .attr("role", "switch")
                    .bind_checked(self.checked),
                span().text(self.label),
            ))
            .into_view()
    }
}
