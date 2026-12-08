//! Toasts: short messages in the corner that disappear by themselves.
//!
//! Put `toaster()` once near the top of your app. After that, any component
//! below it can call `toast("Saved")`.

use crate::browser::set_timeout;
use crate::reactive::{Owner, Signal, provide_context, signal, use_context};
use crate::view::{IntoView, View, div, each, span};

use super::button::Button;
use super::display::Tone;
use super::icon::{Icon, icon};

#[derive(Clone, PartialEq)]
struct Toast {
    id: u32,
    message: String,
    tone: Tone,
}

#[derive(Clone, Copy)]
struct Toaster {
    items: Signal<Vec<Toast>>,
    next_id: Signal<u32>,
    owner: Option<Owner>,
}

const VISIBLE_MS: u32 = 4000;

/// The place where toasts appear. Add it once, near the top of your app.
pub fn toaster() -> View {
    let toaster = Toaster {
        items: signal(Vec::new()),
        next_id: signal(0),
        owner: Owner::current(),
    };
    provide_context(toaster);
    let items = toaster.items;

    div()
        .class("mk-toaster")
        .attr("role", "status")
        .attr("aria-live", "polite")
        .child(each(
            move || items.get(),
            |t| t.id,
            move |t| {
                let id = t.id;
                div()
                    .class("mk-toast")
                    .attr("data-tone", t.tone.attr())
                    .child((
                        icon(if t.tone == Tone::Fire {
                            Icon::Alert
                        } else {
                            Icon::Bolt
                        }),
                        span().class("mk-toast-text").text(t.message),
                        Button::icon_only(Icon::Close, "Dismiss")
                            .small()
                            .on_click(move |_| items.update(|list| list.retain(|x| x.id != id))),
                    ))
            },
        ))
        .into_view()
}

fn push(message: String, tone: Tone) {
    let Some(toaster) = use_context::<Toaster>() else {
        crate::browser::warn(&format!("toast without a toaster(): {message}"));
        return;
    };
    let id = toaster.next_id.get_untracked();
    toaster.next_id.set(id + 1);
    toaster
        .items
        .update(|list| list.push(Toast { id, message, tone }));
    // The timer belongs to the toaster, not to the caller: the caller may be
    // a dialog that closes right away.
    let items = toaster.items;
    let remove = move || {
        set_timeout(VISIBLE_MS, move || {
            items.update(|list| list.retain(|t| t.id != id))
        })
    };
    match toaster.owner {
        Some(owner) => owner.run(remove),
        None => remove(),
    }
}

/// Shows a short message.
pub fn toast(message: impl Into<String>) {
    push(message.into(), Tone::Spark);
}

/// Shows a short error message.
pub fn toast_error(message: impl Into<String>) {
    push(message.into(), Tone::Fire);
}
