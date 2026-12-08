//! Who can do what in a MartekoDB server:
//!
//! ```text
//! user Website
//!     identity: "the object id of an app in Azure"
//!     can read pens, orders
//!     can add orders
//! ```
//!
//! What is not there is not allowed.

use std::fmt::{self, Write};

use crate::login::{random, sha512};

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct User {
    pub name: String,
    /// The object id of who it is in Azure.
    pub identity: Option<String>,
    /// It has a key: `Some(None)` until the server made that. Only a hash of it is kept.
    pub key: Option<Option<String>>,
    pub rights: Rights,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Rights {
    pub read: Lists,
    pub add: Lists,
    pub change: Lists,
    pub remove: Lists,
    /// Make lists, and change how they look.
    pub lists: bool,
    pub users: bool,
    /// A copy has everything in it, also the users.
    pub backups: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Lists {
    These(Vec<String>),
    Everything,
}

impl Default for Lists {
    fn default() -> Lists {
        Lists::These(Vec::new())
    }
}

impl Lists {
    pub fn has(&self, list: &str) -> bool {
        match self {
            Lists::Everything => true,
            Lists::These(lists) => lists.iter().any(|l| l == list),
        }
    }
}

const WORDS: &str = "a right is like `can read pens, orders`, `can read everything`, `can change lists` or `can make backups`";

impl Rights {
    pub fn everything() -> Rights {
        let all = || Lists::Everything;
        Rights { read: all(), add: all(), change: all(), remove: all(), lists: true, users: true, backups: true }
    }

    /// `read pens, orders`, after `can`.
    fn add(&mut self, right: &str) -> Result<(), String> {
        let (word, what) = right.split_once(' ').ok_or(WORDS)?;
        if (word, what.trim()) == ("make", "backups") {
            self.backups = true;
            return Ok(());
        }
        let lists = match word {
            "read" => &mut self.read,
            "add" => &mut self.add,
            "change" => &mut self.change,
            "remove" => &mut self.remove,
            _ => return Err(format!("there is no right `can {word}`: {WORDS}")),
        };
        for name in what.split(',').map(str::trim) {
            match (word, name) {
                ("change", "lists") => self.lists = true,
                ("change", "users") => self.users = true,
                (_, "everything") => *lists = Lists::Everything,
                (_, name) if !is_name(name) => return Err(format!("`{name}` is not the name of a list: {WORDS}")),
                (_, name) => {
                    if let Lists::These(all) = lists
                        && !lists_have(all, name)
                    {
                        all.push(name.into());
                    }
                }
            }
        }
        Ok(())
    }
}

fn lists_have(all: &[String], name: &str) -> bool {
    all.iter().any(|n| n == name)
}

fn is_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_alphabetic()) && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// As someone writes it. The key itself is never in it.
impl fmt::Display for User {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "user {}", self.name)?;
        if let Some(identity) = &self.identity {
            write!(f, "\n    identity: \"{identity}\"")?;
        }
        if self.key.is_some() {
            write!(f, "\n    key")?;
        }
        write!(f, "{}", self.rights)
    }
}

impl fmt::Display for Rights {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for (word, lists) in [("read", &self.read), ("add", &self.add), ("change", &self.change), ("remove", &self.remove)] {
            match lists {
                Lists::Everything => write!(f, "\n    can {word} everything")?,
                Lists::These(lists) if lists.is_empty() => {}
                Lists::These(lists) => write!(f, "\n    can {word} {}", lists.join(", "))?,
            }
        }
        for (word, can) in [("lists", self.lists), ("users", self.users)] {
            if can {
                write!(f, "\n    can change {word}")?;
            }
        }
        if self.backups {
            write!(f, "\n    can make backups")?;
        }
        Ok(())
    }
}

impl std::str::FromStr for Rights {
    type Err = String;

    fn from_str(text: &str) -> Result<Rights, String> {
        let mut rights = Rights::default();
        text.lines().filter_map(|l| l.trim().strip_prefix("can ")).try_for_each(|r| rights.add(r.trim()))?;
        Ok(rights)
    }
}

/// Reads `user Website`, with what belongs to it, and the next ones.
pub(super) fn read(text: &str) -> Result<Vec<User>, String> {
    let mut users: Vec<User> = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let at = |e: String| format!("line {}: {e}", number + 1);
        let words = line.trim();
        if words.is_empty() {
            continue;
        }
        if !line.starts_with([' ', '\t']) {
            let name = words.strip_prefix("user ").map(str::trim).filter(|n| is_name(n));
            let name = name.ok_or_else(|| at("a user starts with its name, like `user Website`".into()))?;
            if users.iter().any(|u| u.name == name) {
                return Err(at(format!("`{name}` is here twice")));
            }
            users.push(User { name: name.into(), ..User::default() });
            continue;
        }
        let user = users.last_mut().ok_or_else(|| at("a user starts with its name, like `user Website`".into()))?;
        if words == "key" {
            user.key = Some(None);
        } else if let Some(identity) = words.strip_prefix("identity:") {
            let id = identity.trim().strip_prefix('"').and_then(|i| i.strip_suffix('"'));
            let id = id.filter(|i| is_id(i)).ok_or_else(|| at("an identity is an object id from Azure, like `identity: \"11111111-2222-3333-4444-555555555555\"`".into()))?;
            user.identity = Some(id.to_ascii_lowercase());
        } else if let Some(right) = words.strip_prefix("can ") {
            user.rights.add(right.trim()).map_err(at)?;
        } else {
            return Err(at(format!("`{words}` is not something of a user: it can have `identity:`, `key` and `can ...`")));
        }
    }
    if let Some(nobody) = users.iter().find(|u| u.identity.is_none() && u.key.is_none()) {
        return Err(format!("`{}` cannot log in: give it a `key` or an `identity:`", nobody.name));
    }
    Ok(users)
}

/// `11111111-2222-3333-4444-555555555555`
pub(super) fn is_id(text: &str) -> bool {
    text.len() == 36 && text.bytes().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() })
}

/// Nobody can guess it, so a quick hash is enough.
pub(super) fn new_key() -> String {
    let mut key = String::from("mko_");
    random::<32>().iter().for_each(|b| write!(key, "{b:02x}").expect("a String takes everything"));
    key
}

pub(super) fn hash(key: &str) -> String {
    sha512(key.as_bytes())[..32].iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "11111111-2222-3333-4444-55555555abcd";

    #[test]
    fn what_someone_writes() {
        let text = format!("user Website\n    identity: \"{ID}\"\n    can read pens, orders\n    can add orders\n\nuser Boss\n    key\n    can read everything\n    can change lists\n    can change users\n    can make backups");
        let users = read(&text).unwrap();
        assert_eq!(users.iter().map(User::to_string).collect::<Vec<_>>().join("\n\n"), text);
        let (website, boss) = (&users[0].rights, &users[1].rights);
        assert!(website.read.has("pens") && website.add.has("orders") && boss.read.has("pens") && boss.lists && boss.users && boss.backups);
        assert!(!website.add.has("pens") && !website.change.has("orders") && !website.lists && !website.backups && !boss.add.has("pens") && !boss.change.has("lists"));
        assert_eq!(website.to_string().parse(), Ok(website.clone()));
    }

    #[test]
    fn mistakes() {
        let says = |text: &str, part: &str| {
            let e = read(text).unwrap_err();
            assert!(e.contains(part), "{e}");
        };
        says("user Boss\n    can read pens", "cannot log in");
        says("user Boss\n    key\n    can see pens", "line 3: there is no right `can see`");
        says("user Boss\n    key\n    can make pens", "there is no right `can make`");
        says("user Boss\n    key\n    can read pens orders", "`pens orders` is not the name");
        says("user Boss\n    key\n    can read marteko:users", "not the name of a list");
        says("user Boss\n    key\nuser Boss\n    key", "`Boss` is here twice");
        says("    key", "starts with its name");
        says("user Boss\n    identity: \"me\"", "object id");
        says("user Boss\n    password", "`password` is not something of a user");
    }
}
