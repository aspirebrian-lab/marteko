//! Tabs and segmented controls.

use std::rc::Rc;

use crate::reactive::Signal;
use crate::view::{IntoView, View, button, div, reactive, span, switch};

use super::icon::{Icon, icon};
use super::unique_id;

/// Tabs. Only the selected panel exists; switching builds the new one and
/// disposes the old one.
///
/// ```
/// use marteko::prelude::*;
/// use marteko::ui::*;
///
/// let selected = signal(0);
/// let tabs = Tabs::new(selected)
///     .tab("Profile", || p().text("Your profile"))
///     .tab("Settings", || p().text("Settings"));
/// ```
pub struct Tabs {
    selected: Signal<usize>,
    tabs: Vec<(String, Rc<dyn Fn() -> View>)>,
}

impl Tabs {
    pub fn new(selected: Signal<usize>) -> Tabs {
        Tabs {
            selected,
            tabs: Vec::new(),
        }
    }

    pub fn tab<V: IntoView>(
        mut self,
        label: impl Into<String>,
        panel: impl Fn() -> V + 'static,
    ) -> Self {
        self.tabs
            .push((label.into(), Rc::new(move || panel().into_view())));
        self
    }
}

impl IntoView for Tabs {
    fn into_view(self) -> View {
        let selected = self.selected;
        let count = self.tabs.len();
        let base = unique_id("mk-tabs");
        let panels: Vec<Rc<dyn Fn() -> View>> =
            self.tabs.iter().map(|(_, p)| Rc::clone(p)).collect();

        let tablist = div()
            .class("mk-tablist")
            .attr("role", "tablist")
            // Arrow keys move between tabs, as screen reader users expect.
            .on_keydown(move |e| {
                let current = selected.get_untracked();
                match e.key.as_str() {
                    "ArrowRight" => selected.set((current + 1) % count),
                    "ArrowLeft" => selected.set((current + count - 1) % count),
                    _ => {}
                }
            })
            .children(self.tabs.iter().enumerate().map(|(i, (label, _))| {
                button()
                    .class("mk-tab")
                    .attr("type", "button")
                    .attr("role", "tab")
                    .attr("id", format!("{base}-tab-{i}"))
                    .attr(
                        "aria-selected",
                        reactive(move || if selected.get() == i { "true" } else { "false" }),
                    )
                    .attr(
                        "tabindex",
                        reactive(move || if selected.get() == i { "0" } else { "-1" }),
                    )
                    .on_click(move |_| selected.set(i))
                    .text(label.clone())
            }));

        let panel = div()
            .attr("role", "tabpanel")
            .attr(
                "aria-labelledby",
                reactive(move || format!("{base}-tab-{}", selected.get())),
            )
            .child(switch(
                move || selected.get(),
                move |i| panels.get(i).map(|p| p()).unwrap_or_default(),
            ));

        div().class("mk-tabs").child((tablist, panel)).into_view()
    }
}

/// A row of options where exactly one is chosen, like a radio group.
pub struct Segmented<T: Clone + PartialEq + 'static> {
    value: Signal<T>,
    label: String,
    options: Vec<(T, String, Option<Icon>)>,
}

impl<T: Clone + PartialEq + 'static> Segmented<T> {
    /// `label` names the group for screen readers.
    pub fn new(value: Signal<T>, label: impl Into<String>) -> Self {
        Segmented {
            value,
            label: label.into(),
            options: Vec::new(),
        }
    }

    pub fn option(mut self, value: T, label: impl Into<String>) -> Self {
        self.options.push((value, label.into(), None));
        self
    }

    pub fn option_with_icon(mut self, value: T, label: impl Into<String>, icon: Icon) -> Self {
        self.options.push((value, label.into(), Some(icon)));
        self
    }
}

impl<T: Clone + PartialEq + 'static> IntoView for Segmented<T> {
    fn into_view(self) -> View {
        let value = self.value;
        div()
            .class("mk-segmented")
            .attr("role", "radiogroup")
            .attr("aria-label", self.label)
            .children(self.options.into_iter().map(|(option, label, ic)| {
                let checked = option.clone();
                button()
                    .attr("type", "button")
                    .attr("role", "radio")
                    .attr(
                        "aria-checked",
                        reactive(move || {
                            if value.with(|v| *v == checked) {
                                "true"
                            } else {
                                "false"
                            }
                        }),
                    )
                    .on_click(move |_| value.set(option.clone()))
                    .child((ic.map(icon), span().text(label)))
            }))
            .into_view()
    }
}
