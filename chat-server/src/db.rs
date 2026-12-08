//! The "database": everything in memory, saved to a JSON file after every
//! change so it survives a restart.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use marteko::json::{Json, parse};
use chat_shared::{Channel, InitialData, JsonValue, Message, MessagePage, PAGE_SIZE};

pub struct Db {
    pub channels: Vec<Channel>,
    pub messages: Vec<Message>,
    next_channel_id: u64,
    next_message_id: u64,
    path: PathBuf,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl Db {
    /// Loads the data file, or starts with example data if there is none.
    pub fn open(path: PathBuf) -> Db {
        if let Some(db) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| Db::from_text(&text, path.clone()))
        {
            return db;
        }
        let mut db = Db {
            channels: Vec::new(),
            messages: Vec::new(),
            next_channel_id: 1,
            next_message_id: 1,
            path,
        };
        db.seed();
        db.save();
        db
    }

    fn from_text(text: &str, path: PathBuf) -> Option<Db> {
        let json = parse(text).ok()?;
        let channels: Vec<Channel> = json
            .get("channels")
            .as_array()
            .iter()
            .filter_map(Channel::from_json)
            .collect();
        let messages: Vec<Message> = json
            .get("messages")
            .as_array()
            .iter()
            .filter_map(Message::from_json)
            .collect();
        let next_channel_id = channels.iter().map(|c| c.id).max().unwrap_or(0) + 1;
        let next_message_id = messages.iter().map(|m| m.id).max().unwrap_or(0) + 1;
        Some(Db {
            channels,
            messages,
            next_channel_id,
            next_message_id,
            path,
        })
    }

    pub fn save(&self) {
        let json = Json::object([
            (
                "channels",
                Json::Array(self.channels.iter().map(JsonValue::to_json).collect()),
            ),
            (
                "messages",
                Json::Array(self.messages.iter().map(JsonValue::to_json).collect()),
            ),
        ]);
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // Write to a temporary file first, then swap: a crash halfway never
        // leaves a broken data file behind.
        let tmp = self.path.with_extension("json.tmp");
        if std::fs::write(&tmp, json.to_string()).is_ok() {
            let _ = std::fs::rename(&tmp, &self.path);
        }
    }

    pub fn add_channel(&mut self, name: String, topic: String) -> Channel {
        let channel = Channel {
            id: self.next_channel_id,
            name,
            topic,
        };
        self.next_channel_id += 1;
        self.channels.push(channel.clone());
        channel
    }

    pub fn add_message(
        &mut self,
        channel_id: u64,
        author: String,
        text: String,
        sent_at: u64,
    ) -> Message {
        let message = Message {
            id: self.next_message_id,
            channel_id,
            author,
            text,
            sent_at,
        };
        self.next_message_id += 1;
        self.messages.push(message.clone());
        message
    }

    /// Up to `PAGE_SIZE` messages of a channel older than `before` (a message id).
    pub fn page(&self, channel_id: u64, before: Option<u64>) -> MessagePage {
        let older: Vec<&Message> = self
            .messages
            .iter()
            .filter(|m| m.channel_id == channel_id && before.is_none_or(|b| m.id < b))
            .collect();
        let start = older.len().saturating_sub(PAGE_SIZE);
        MessagePage {
            messages: older[start..].iter().map(|m| (*m).clone()).collect(),
            has_more: start > 0,
        }
    }

    pub fn initial_data(&self) -> InitialData {
        let mut data = InitialData {
            channels: self.channels.clone(),
            ..Default::default()
        };
        for channel in &self.channels {
            let page = self.page(channel.id, None);
            if page.has_more {
                data.has_more.push(channel.id);
            }
            data.messages.extend(page.messages);
        }
        data.messages.sort_by_key(|m| m.id);
        data
    }

    fn seed(&mut self) {
        let general = self
            .add_channel("general".into(), "Say hi. Be kind.".into())
            .id;
        let rust = self
            .add_channel(
                "rust".into(),
                "Ownership, borrowing and other mysteries".into(),
            )
            .id;
        let marteko = self
            .add_channel(
                "marteko".into(),
                "Building the fastest framework in town".into(),
            )
            .id;

        // A conversation from "earlier today", a few minutes apart.
        let start = now_ms() - 3 * 60 * 60 * 1000;
        let script: &[(u64, &str, &str)] = &[
            (general, "Mira", "Morning everyone! Coffee is on."),
            (
                general,
                "Tomas",
                "Morning! Did anyone try the new build yet?",
            ),
            (
                general,
                "Mira",
                "Yes. The list with 100k rows scrolls like butter.",
            ),
            (
                general,
                "Ines",
                "Only the visible rows exist, right? That's the trick.",
            ),
            (
                general,
                "Tomas",
                "Exactly. About 30 rows on screen, the rest is an empty spacer.",
            ),
            (rust, "Kai", "Why are signals Copy if they hold a String?"),
            (
                rust,
                "Ines",
                "They don't hold it. A signal is just an index into the runtime's arena.",
            ),
            (rust, "Kai", "Oh. So copying one copies two numbers."),
            (
                rust,
                "Ines",
                "And a generation counter catches use after free. No unsafe needed for that.",
            ),
            (
                marteko,
                "Mira",
                "Idea: one WebAssembly call per event instead of one per DOM change.",
            ),
            (marteko, "Tomas", "That's the command buffer. It's in."),
            (
                marteko,
                "Mira",
                "Next: a CLI, so anyone can start a new app with one command.",
            ),
            (marteko, "Tomas", "marteko new my-app. Then marteko dev. Done."),
        ];
        for (i, (channel, author, text)) in script.iter().enumerate() {
            self.add_message(
                *channel,
                author.to_string(),
                text.to_string(),
                start + i as u64 * 4 * 60 * 1000,
            );
        }
    }
}
