//! Components that display things: avatars, badges, cards, empty states,
//! layout helpers and small bits.

use crate::view::{El, IntoView, View, div, h3, kbd as kbd_el, p, span};

use super::button::Size;
use super::icon::{Icon, icon};

/// A vertical stack with even gaps. Change the gap with
/// `.style("--mk-gap", "8px")`.
pub fn stack() -> El {
    div().class("mk-stack")
}

/// A horizontal row with even gaps that wraps on small screens.
pub fn row() -> El {
    div().class("mk-row")
}

/// A keyboard key, like <kbd>Enter</kbd>.
pub fn keycap(key: &str) -> El {
    kbd_el().class("mk-kbd").text(key.to_string())
}

/// A loading spinner.
pub fn spinner() -> El {
    span()
        .class("mk-spinner")
        .attr("role", "status")
        .attr("aria-label", "Loading")
}

/// A grey placeholder shape that shimmers while content loads.
pub fn skeleton(width: &str, height: &str) -> El {
    div()
        .class("mk-skeleton")
        .style("width", width.to_string())
        .style("height", height.to_string())
}

/// Wraps any view in a CSS-only tooltip.
pub fn tooltip(text: &str, child: impl IntoView) -> El {
    span()
        .attr("data-tip", text.to_string())
        .attr("tabindex", "0")
        .child(child)
}

/// The colour of a badge or toast.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tone {
    #[default]
    Neutral,
    Spark,
    Fire,
    Good,
    Ink,
}

impl Tone {
    pub(crate) fn attr(self) -> Option<&'static str> {
        match self {
            Tone::Neutral => None,
            Tone::Spark => Some("spark"),
            Tone::Fire => Some("fire"),
            Tone::Good => Some("good"),
            Tone::Ink => Some("ink"),
        }
    }
}

/// A person's initials on a colour that comes from their name, so the same
/// person always gets the same colour.
pub struct Avatar {
    name: String,
    size: Size,
}

impl Avatar {
    pub fn new(name: impl Into<String>) -> Avatar {
        Avatar {
            name: name.into(),
            size: Size::Medium,
        }
    }
    pub fn small(mut self) -> Self {
        self.size = Size::Small;
        self
    }
    pub fn large(mut self) -> Self {
        self.size = Size::Large;
        self
    }

    /// "Ada Lovelace" -> "AL", "grace" -> "G".
    pub fn initials(name: &str) -> String {
        name.split_whitespace()
            .filter_map(|word| word.chars().next())
            .take(2)
            .flat_map(char::to_uppercase)
            .collect()
    }

    /// A stable hue (0-359) from a name.
    pub fn hue(name: &str) -> u32 {
        // FNV-1a: tiny, fast, and good enough to spread names over colours.
        let mut hash: u32 = 0x811c9dc5;
        for byte in name.bytes() {
            hash ^= byte as u32;
            hash = hash.wrapping_mul(0x01000193);
        }
        hash % 360
    }
}

impl IntoView for Avatar {
    fn into_view(self) -> View {
        div()
            .class("mk-avatar")
            .attr("data-size", self.size.attr())
            .attr("aria-hidden", "true")
            .style("--mk-hue", Avatar::hue(&self.name).to_string())
            .text(Avatar::initials(&self.name))
            .into_view()
    }
}

/// A small label or counter.
pub struct Badge {
    content: View,
    tone: Tone,
}

impl Badge {
    /// A badge with any content: text, a number, or a reactive closure.
    pub fn new(content: impl IntoView) -> Badge {
        Badge {
            content: content.into_view(),
            tone: Tone::Neutral,
        }
    }
    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }
}

impl IntoView for Badge {
    fn into_view(self) -> View {
        span()
            .class("mk-badge")
            .attr("data-tone", self.tone.attr())
            .child(self.content)
            .into_view()
    }
}

/// A raised panel with an optional title.
pub struct Card {
    title: Option<String>,
    children: Vec<View>,
}

impl Card {
    pub fn new() -> Card {
        Card {
            title: None,
            children: Vec::new(),
        }
    }
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }
    pub fn child(mut self, child: impl IntoView) -> Self {
        self.children.push(child.into_view());
        self
    }
}

impl Default for Card {
    fn default() -> Self {
        Card::new()
    }
}

impl IntoView for Card {
    fn into_view(self) -> View {
        div()
            .class("mk-card")
            .child(self.title.map(|t| h3().class("mk-card-title").text(t)))
            .children(self.children)
            .into_view()
    }
}

/// What to show when there is nothing to show.
pub struct EmptyState {
    icon: Icon,
    title: String,
    text: Option<String>,
    action: Option<View>,
}

impl EmptyState {
    pub fn new(icon: Icon, title: impl Into<String>) -> EmptyState {
        EmptyState {
            icon,
            title: title.into(),
            text: None,
            action: None,
        }
    }
    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.text = Some(text.into());
        self
    }
    pub fn action(mut self, action: impl IntoView) -> Self {
        self.action = Some(action.into_view());
        self
    }
}

impl IntoView for EmptyState {
    fn into_view(self) -> View {
        div()
            .class("mk-empty")
            .child((
                div().class("mk-empty-icon").child(icon(self.icon)),
                p().class("mk-empty-title").text(self.title),
                self.text.map(|t| p().text(t)),
                self.action,
            ))
            .into_view()
    }
}
