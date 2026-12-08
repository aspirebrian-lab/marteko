//! Types shared by the chat server and the chat app.
//!
//! Both sides are Rust, so they use the very same structs and the same
//! JSON conversion. A field renamed here is renamed everywhere.

use marteko::json::{Json, parse};

/// The JSON trait comes from Marteko, so `net::load` and friends understand
/// these types.
pub use marteko::json::JsonValue;

/// How many messages one page holds.
pub const PAGE_SIZE: usize = 50;

#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    pub id: u64,
    pub name: String,
    pub topic: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub id: u64,
    pub channel_id: u64,
    pub author: String,
    pub text: String,
    /// Milliseconds since 1 January 1970, UTC.
    pub sent_at: u64,
}

/// Everything the app needs to show its first screen, embedded in the page
/// by the server so the app does not have to ask for it.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct InitialData {
    pub channels: Vec<Channel>,
    /// The latest messages of every channel, oldest first.
    pub messages: Vec<Message>,
    /// Channels that have older messages than the ones included.
    pub has_more: Vec<u64>,
}

/// A page of older messages.
#[derive(Clone, Debug, PartialEq)]
pub struct MessagePage {
    pub messages: Vec<Message>,
    pub has_more: bool,
}

/// What the server pushes to every connected app.
#[derive(Clone, Debug, PartialEq)]
pub enum ServerEvent {
    MessageCreated(Message),
    ChannelCreated(Channel),
}

// ----------------------------------------------------------------------
// JSON
// ----------------------------------------------------------------------

fn str_field(json: &Json, key: &str) -> Option<String> {
    json.get(key).as_str().map(String::from)
}

impl JsonValue for Channel {
    fn to_json(&self) -> Json {
        Json::object([
            ("id", Json::from(self.id)),
            ("name", Json::from(&self.name)),
            ("topic", Json::from(&self.topic)),
        ])
    }

    fn from_json(json: &Json) -> Option<Self> {
        Some(Channel {
            id: json.get("id").as_u64()?,
            name: str_field(json, "name")?,
            topic: str_field(json, "topic").unwrap_or_default(),
        })
    }
}

impl JsonValue for Message {
    fn to_json(&self) -> Json {
        Json::object([
            ("id", Json::from(self.id)),
            ("channel_id", Json::from(self.channel_id)),
            ("author", Json::from(&self.author)),
            ("text", Json::from(&self.text)),
            ("sent_at", Json::from(self.sent_at)),
        ])
    }

    fn from_json(json: &Json) -> Option<Self> {
        Some(Message {
            id: json.get("id").as_u64()?,
            channel_id: json.get("channel_id").as_u64()?,
            author: str_field(json, "author")?,
            text: str_field(json, "text")?,
            sent_at: json.get("sent_at").as_u64()?,
        })
    }
}

fn list<T: JsonValue>(json: &Json) -> Option<Vec<T>> {
    json.as_array().iter().map(T::from_json).collect()
}

fn to_list<T: JsonValue>(items: &[T]) -> Json {
    Json::Array(items.iter().map(T::to_json).collect())
}

impl JsonValue for InitialData {
    fn to_json(&self) -> Json {
        Json::object([
            ("channels", to_list(&self.channels)),
            ("messages", to_list(&self.messages)),
            ("has_more", Json::from(self.has_more.clone())),
        ])
    }

    fn from_json(json: &Json) -> Option<Self> {
        Some(InitialData {
            channels: list(json.get("channels"))?,
            messages: list(json.get("messages"))?,
            has_more: json
                .get("has_more")
                .as_array()
                .iter()
                .filter_map(Json::as_u64)
                .collect(),
        })
    }
}

impl JsonValue for MessagePage {
    fn to_json(&self) -> Json {
        Json::object([
            ("messages", to_list(&self.messages)),
            ("has_more", Json::from(self.has_more)),
        ])
    }

    fn from_json(json: &Json) -> Option<Self> {
        Some(MessagePage {
            messages: list(json.get("messages"))?,
            has_more: json.get("has_more").as_bool().unwrap_or(false),
        })
    }
}

impl JsonValue for ServerEvent {
    fn to_json(&self) -> Json {
        match self {
            ServerEvent::MessageCreated(m) => {
                Json::object([("type", Json::from("message")), ("message", m.to_json())])
            }
            ServerEvent::ChannelCreated(c) => {
                Json::object([("type", Json::from("channel")), ("channel", c.to_json())])
            }
        }
    }

    fn from_json(json: &Json) -> Option<Self> {
        match json.get("type").as_str()? {
            "message" => Some(ServerEvent::MessageCreated(Message::from_json(
                json.get("message"),
            )?)),
            "channel" => Some(ServerEvent::ChannelCreated(Channel::from_json(
                json.get("channel"),
            )?)),
            _ => None,
        }
    }
}

/// The body of `POST /api/channels/{id}/messages`.
pub fn new_message_body(author: &str, text: &str) -> String {
    Json::object([("author", Json::from(author)), ("text", Json::from(text))]).to_string()
}

/// The body of `POST /api/channels`.
pub fn new_channel_body(name: &str, topic: &str) -> String {
    Json::object([("name", Json::from(name)), ("topic", Json::from(topic))]).to_string()
}

/// Reads `{"error": "..."}` from an error response.
pub fn error_message(body: &str) -> String {
    parse(body)
        .ok()
        .and_then(|j| j.get("error").as_str().map(String::from))
        .unwrap_or_else(|| "Something went wrong".to_string())
}

// ----------------------------------------------------------------------
// Validation: the same rules on both sides
// ----------------------------------------------------------------------

pub const MAX_NAME: usize = 32;
pub const MAX_TEXT: usize = 2000;

pub fn validate_author(name: &str) -> Result<String, &'static str> {
    let name = name.trim();
    match name.chars().count() {
        0 => Err("Pick a name first"),
        n if n > MAX_NAME => Err("Names can be 32 characters at most"),
        _ => Ok(name.to_string()),
    }
}

pub fn validate_text(text: &str) -> Result<String, &'static str> {
    let text = text.trim();
    match text.chars().count() {
        0 => Err("A message cannot be empty"),
        n if n > MAX_TEXT => Err("Messages can be 2000 characters at most"),
        _ => Ok(text.to_string()),
    }
}

/// Channel names: 2 to 24 characters, lowercase letters, digits and dashes.
pub fn validate_channel_name(name: &str) -> Result<String, &'static str> {
    let name = name.trim().to_lowercase().replace(' ', "-");
    if name.len() < 2 {
        return Err("At least 2 characters");
    }
    if name.len() > 24 {
        return Err("24 characters at most");
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err("Only letters, digits and dashes");
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_round_trip() {
        let data = InitialData {
            channels: vec![Channel {
                id: 1,
                name: "general".into(),
                topic: "Hi <there>".into(),
            }],
            messages: vec![Message {
                id: 7,
                channel_id: 1,
                author: "Mira".into(),
                text: "héllo 🚀\n\"quoted\"".into(),
                sent_at: 1_765_000_000_000,
            }],
            has_more: vec![1],
        };
        assert_eq!(
            InitialData::from_json_str(&data.to_json_string()),
            Some(data)
        );
    }

    #[test]
    fn events_round_trip() {
        let event = ServerEvent::ChannelCreated(Channel {
            id: 2,
            name: "rust".into(),
            topic: String::new(),
        });
        assert_eq!(
            ServerEvent::from_json_str(&event.to_json_string()),
            Some(event)
        );
    }

    #[test]
    fn validation() {
        assert_eq!(validate_channel_name(" New Ideas "), Ok("new-ideas".into()));
        assert!(validate_channel_name("x").is_err());
        assert!(validate_channel_name("héllo").is_err());
        assert!(validate_text("   ").is_err());
        assert_eq!(validate_author("  Kai "), Ok("Kai".into()));
    }
}
