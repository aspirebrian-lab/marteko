//! A small set of line icons, drawn on a 24×24 grid.

use crate::view::{El, IntoView, View, svg_el};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Alert,
    ArrowDown,
    Bolt,
    Check,
    ChevronDown,
    Close,
    Hash,
    Info,
    Menu,
    Monitor,
    Moon,
    Plus,
    Search,
    Send,
    Settings,
    Sun,
    User,
    Users,
}

impl Icon {
    fn path(self) -> &'static str {
        match self {
            Icon::Alert => "M12 4 21 20H3Z M12 10v4 M12 17h.01",
            Icon::ArrowDown => "M12 5v14 M6 13l6 6 6-6",
            Icon::Bolt => "M13 3 5 14h6l-1 7 9-12h-6z",
            Icon::Check => "M5 12.5 10 17 19 7",
            Icon::ChevronDown => "M6 9l6 6 6-6",
            Icon::Close => "M6 6l12 12 M18 6 6 18",
            Icon::Hash => "M5 9h14 M5 15h14 M10 4 8 20 M16 4l-2 16",
            Icon::Info => "M3 12a9 9 0 1 0 18 0a9 9 0 1 0-18 0 M12 11v5 M12 8h.01",
            Icon::Menu => "M4 7h16 M4 12h16 M4 17h16",
            Icon::Monitor => "M4 5h16v11H4z M9 20h6 M12 16v4",
            Icon::Moon => "M20 14.5A8 8 0 1 1 9.5 4a6.5 6.5 0 0 0 10.5 10.5z",
            Icon::Plus => "M12 5v14 M5 12h14",
            Icon::Search => "M5 11a6 6 0 1 0 12 0a6 6 0 1 0-12 0 M16 16l4 4",
            Icon::Send => "M4 12 20 4l-6 16-3-7z M11 13l9-9",
            Icon::Settings => {
                "M4 7h9 M17 7h3 M4 17h3 M11 17h9 M13 7a2 2 0 1 0 4 0a2 2 0 1 0-4 0 M7 17a2 2 0 1 0 4 0a2 2 0 1 0-4 0"
            }
            Icon::Sun => {
                "M8 12a4 4 0 1 0 8 0a4 4 0 1 0-8 0 M12 2v2 M12 20v2 M2 12h2 M20 12h2 M4.9 4.9l1.4 1.4 M17.7 17.7l1.4 1.4 M4.9 19.1l1.4-1.4 M17.7 6.3l1.4-1.4"
            }
            Icon::User => "M8 8a4 4 0 1 0 8 0a4 4 0 1 0-8 0 M4 20c1.5-4 4.5-6 8-6s6.5 2 8 6",
            Icon::Users => {
                "M5 8a3.5 3.5 0 1 0 7 0a3.5 3.5 0 1 0-7 0 M2 20c1-3.5 3.5-5.5 6.5-5.5S14 16.5 15 20 M15 4.5a3.5 3.5 0 0 1 0 7 M17 14.6c2.3.6 3.8 2.5 4.6 5.4"
            }
        }
    }
}

/// An icon as an element, so you can add classes or attributes.
pub fn icon(icon: Icon) -> El {
    svg_el("svg")
        .attr("viewBox", "0 0 24 24")
        .attr("aria-hidden", "true")
        .class("bl-icon")
        .child(svg_el("path").attr("d", icon.path()))
}

impl IntoView for Icon {
    fn into_view(self) -> View {
        icon(self).into_view()
    }
}
