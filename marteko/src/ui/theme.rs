//! Light, dark, or follow the system.

use std::cell::Cell;

use crate::browser::{set_document_attr, storage_get, storage_set};
use crate::reactive::{Signal, effect, signal, with_no_owner};
use crate::view::{IntoView, View};

use super::icon::Icon;
use super::tabs::Segmented;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThemeMode {
    Light,
    Dark,
    /// Follow the operating system setting.
    System,
}

const STORAGE_KEY: &str = "marteko-theme";

thread_local! {
    static THEME: Cell<Option<Signal<ThemeMode>>> = const { Cell::new(None) };
}

/// The app-wide theme. Setting it changes the page right away and is
/// remembered for the next visit.
pub fn theme() -> Signal<ThemeMode> {
    THEME.with(|cell| {
        if let Some(s) = cell.get() {
            return s;
        }
        let s = with_no_owner(|| {
            let initial = match storage_get(STORAGE_KEY).as_deref() {
                Some("light") => ThemeMode::Light,
                Some("dark") => ThemeMode::Dark,
                _ => ThemeMode::System,
            };
            let s = signal(initial);
            effect(move || {
                let (attr, stored) = match s.get() {
                    ThemeMode::Light => ("light", "light"),
                    ThemeMode::Dark => ("dark", "dark"),
                    ThemeMode::System => ("", "system"),
                };
                set_document_attr("data-theme", attr);
                storage_set(STORAGE_KEY, stored);
            });
            s
        });
        cell.set(Some(s));
        s
    })
}

/// A ready-made light / dark / system switch.
pub struct ThemeSwitch;

impl IntoView for ThemeSwitch {
    fn into_view(self) -> View {
        Segmented::new(theme(), "Theme")
            .option_with_icon(ThemeMode::Light, "Light", Icon::Sun)
            .option_with_icon(ThemeMode::Dark, "Dark", Icon::Moon)
            .option_with_icon(ThemeMode::System, "Auto", Icon::Monitor)
            .into_view()
    }
}
