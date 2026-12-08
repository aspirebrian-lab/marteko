//! Buttons.

use crate::dom::Event;
use crate::view::{El, IntoView, View, button, reactive, span};

use super::icon::{Icon, icon};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Variant {
    /// The one main action on a screen: spark yellow, with a hard shadow.
    Primary,
    /// Everything else.
    #[default]
    Secondary,
    /// No border; for toolbars and quiet actions.
    Ghost,
    /// Deleting or other actions that cannot be undone.
    Danger,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Size {
    Small,
    #[default]
    Medium,
    Large,
}

impl Size {
    pub(crate) fn attr(self) -> Option<&'static str> {
        match self {
            Size::Small => Some("s"),
            Size::Medium => None,
            Size::Large => Some("l"),
        }
    }
}

/// A button.
///
/// ```
/// use marteko::prelude::*;
/// use marteko::ui::*;
///
/// let saving = signal(false);
/// let save = Button::new("Save")
///     .primary()
///     .icon(Icon::Check)
///     .loading(move || saving.get())
///     .on_click(move |_| saving.set(true));
/// ```
#[must_use = "a button does nothing until it is added to a view"]
pub struct Button {
    label: String,
    icon: Option<Icon>,
    icon_only: bool,
    variant: Variant,
    size: Size,
    submit: bool,
    full_width: bool,
    tooltip: Option<String>,
    on_click: Option<super::Handler>,
    disabled: Option<Box<dyn Fn() -> bool>>,
    loading: Option<Box<dyn Fn() -> bool>>,
}

impl Button {
    pub fn new(label: impl Into<String>) -> Button {
        Button {
            label: label.into(),
            icon: None,
            icon_only: false,
            variant: Variant::Secondary,
            size: Size::Medium,
            submit: false,
            full_width: false,
            tooltip: None,
            on_click: None,
            disabled: None,
            loading: None,
        }
    }

    /// A square button with only an icon. `label` is read by screen readers
    /// and shown as a tooltip.
    pub fn icon_only(icon: Icon, label: impl Into<String>) -> Button {
        let label = label.into();
        let mut b = Button::new(label.clone());
        b.icon = Some(icon);
        b.icon_only = true;
        b.variant = Variant::Ghost;
        b.tooltip = Some(label);
        b
    }

    pub fn primary(mut self) -> Self {
        self.variant = Variant::Primary;
        self
    }
    pub fn ghost(mut self) -> Self {
        self.variant = Variant::Ghost;
        self
    }
    pub fn danger(mut self) -> Self {
        self.variant = Variant::Danger;
        self
    }
    pub fn variant(mut self, variant: Variant) -> Self {
        self.variant = variant;
        self
    }
    pub fn small(mut self) -> Self {
        self.size = Size::Small;
        self
    }
    pub fn large(mut self) -> Self {
        self.size = Size::Large;
        self
    }
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
    /// Makes this the submit button of its form.
    pub fn submit(mut self) -> Self {
        self.submit = true;
        self
    }
    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }
    pub fn tooltip(mut self, text: impl Into<String>) -> Self {
        self.tooltip = Some(text.into());
        self
    }
    pub fn on_click(mut self, handler: impl Fn(&Event) + 'static) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
    pub fn disabled(mut self, when: impl Fn() -> bool + 'static) -> Self {
        self.disabled = Some(Box::new(when));
        self
    }
    /// Shows a spinner and ignores clicks while `when` is true.
    pub fn loading(mut self, when: impl Fn() -> bool + 'static) -> Self {
        self.loading = Some(Box::new(when));
        self
    }

    fn build(self) -> El {
        let mut el = button()
            .class("mk-button")
            .attr("type", if self.submit { "submit" } else { "button" });
        if self.variant != Variant::Secondary {
            el = el.attr(
                "data-variant",
                match self.variant {
                    Variant::Primary => "primary",
                    Variant::Ghost => "ghost",
                    Variant::Danger => "danger",
                    Variant::Secondary => "secondary",
                },
            );
        }
        if let Some(size) = self.size.attr() {
            el = el.attr("data-size", size);
        }
        if self.full_width {
            el = el.attr("data-full", true);
        }
        if let Some(tip) = self.tooltip {
            el = el.attr("data-tip", tip);
        }
        if let Some(i) = self.icon {
            el = el.child(icon(i));
        }
        if self.icon_only {
            el = el
                .attr("aria-label", self.label)
                .attr("data-icon-only", true);
        } else {
            el = el.child(span().text(self.label));
        }
        if let Some(disabled) = self.disabled {
            el = el.disabled(disabled);
        }
        if let Some(loading) = self.loading {
            el = el.attr(
                "aria-busy",
                reactive(move || if loading() { "true" } else { "false" }),
            );
        }
        if let Some(handler) = self.on_click {
            el = el.on_click(handler);
        }
        el
    }
}

impl IntoView for Button {
    fn into_view(self) -> View {
        self.build().into_view()
    }
}
