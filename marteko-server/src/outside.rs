//! Asks other servers something: `load`, `post`, `put`, `patch` and `delete` in the
//! code of a server, and the `api` blocks.
//!
//! `client.rs` does the talking. While one waits, nobody else does: what it did with the database is stored first, and on
//! Windows another thread takes over its place.
//!
//! A message never has an address in it, only the name of the other server: there can
//! be a key in the address, and a visitor may get to see the message.

use std::fmt::Display;
use std::io::ErrorKind;
#[cfg(not(windows))]
use std::thread::sleep;
use std::time::{Duration, Instant};

use marteko::json::{Json, JsonValue, parse};

use crate::client::{Ask, Came, Problem, query};
#[cfg(windows)]
use crate::fibers::sleep;
use crate::{Schema, Secret, TypeInfo, fits, log, trace};

/// How often `load` tries. The others can change something, and then twice is wrong.
const TRIES: u32 = 3;
const MAX_REDIRECTS: usize = 5;
/// One call to another server.
pub struct Call<'a> {
    /// The `api`, for messages. Empty: the name of the other computer.
    pub name: &'a str,
    /// "GET"
    pub method: &'static str,
    /// What is after `address:`. Empty without an `api`.
    pub base: String,
    pub path: String,
    pub headers: Vec<(&'a str, String)>,
    /// What it sends, as JSON.
    pub body: Option<String>,
    /// How long it may take in all.
    pub seconds: u64,
}

impl Call<'_> {
    /// Asks, and gives what comes back.
    pub fn ask<T: JsonValue>(self, schema: &Schema, types: &[TypeInfo]) -> Result<T, String> {
        let name = self.who();
        let came = self.run()?;
        let json = if matches!(schema, Schema::Text) && !came.json {
            // A page or a plain text is a Text too.
            Json::from(&*came.text())
        } else if came.text().trim().is_empty() {
            return Err(format!("{name} gives nothing back, and {} is needed", schema.a()));
        } else {
            parse(&came.text()).map_err(|e| format!("{name} gives something that is not JSON: {e}"))?
        };
        fits(types, &json, schema, "")
            .map_err(|e| format!("{name} gives something else than expected: {e}"))?;
        T::from_json(&json).ok_or_else(|| format!("{name} gives something else than expected"))
    }

    /// Asks, and only looks whether it worked.
    pub fn tell(self) -> Result<(), String> {
        self.run().map(|_| ())
    }

    fn address(&self) -> String {
        format!("{}{}", self.base.trim_end_matches('/'), self.path)
    }

    /// The name of the other server, for messages.
    fn who(&self) -> String {
        if !self.name.is_empty() {
            return self.name.into();
        }
        let address = self.address();
        let host = address.split_once("://").map_or("", |(_, rest)| rest);
        let host = host.split(['/', '?', '#']).next().unwrap_or_default();
        // `user:password@host`
        let host = host.rsplit('@').next().unwrap_or_default();
        if host.is_empty() { "the other server".into() } else { host.into() }
    }

    fn run(&self) -> Result<Came, String> {
        crate::before_call();
        self.tries()
    }

    fn tries(&self) -> Result<Came, String> {
        let name = self.who();
        let address = self.address();
        if address.contains(WRONG_PART) {
            return Err(format!("a part of the address for {name} is empty or `..`"));
        }
        if !address.starts_with("https://") && !address.starts_with("http://") {
            return Err(format!("the address of {name} does not start with https:// or http://"));
        }
        let patience = Duration::from_secs(self.seconds);
        let watch = trace::outside(self.method, &name);
        let parent = watch.span.header();
        let own = self.headers.iter().map(|(name, value)| (*name, value.as_str()));
        let ask = Ask {
            method: self.method,
            url: &address,
            headers: own.chain(parent.as_deref().map(|p| ("traceparent", p))).collect(),
            body: self.body.as_deref().map(|body| ("application/json", body.as_bytes())),
            until: Instant::now() + patience,
            patience,
            // A key must not go along to another address.
            redirects: if self.headers.is_empty() { MAX_REDIRECTS } else { 0 },
            most: crate::client::MAX_REPLY,
            far: true,
        };
        let mut pause = Duration::from_millis(200);
        for attempt in 1.. {
            let last = self.method != "GET" || attempt == TRIES;
            let came = ask.run();
            let again = match &came {
                Ok(came) => matches!(came.status, 408 | 429 | 500..),
                Err(e) => matches!(e, Problem::Network(_) | Problem::Strange(_)),
            };
            if again && !last && Instant::now() + pause < ask.until {
                sleep(pause);
                pause *= 2;
                continue;
            }
            watch.done(came.as_ref().ok().map(|c| c.status));
            return self.result(&name, came);
        }
        unreachable!("the last try always gives something")
    }

    fn result(&self, name: &str, came: Result<Came, Problem>) -> Result<Came, String> {
        match came {
            Ok(came) if (200..300).contains(&came.status) => Ok(came),
            Ok(came) => {
                // Why is for whoever runs the server. It can be about things that a
                // visitor must not know.
                if let Some(why) = why(&came) {
                    log::warning(format_args!("{name} answers {} to {}: {why}", came.status, self.method));
                }
                Err(format!("{name} answers {}", came.status))
            }
            Err(Problem::TooLate) => {
                let s = if self.seconds == 1 { "" } else { "s" };
                Err(format!("{name} takes longer than {} second{s}", self.seconds))
            }
            Err(Problem::TooMuch) => Err(format!("{name} gives more than 16 MB back")),
            Err(Problem::Address) => Err(format!("the address for {name} is not right")),
            Err(Problem::Header) => Err(format!("a header for {name} is not right")),
            Err(Problem::Network(e)) if known(e.kind()) => Err(format!("cannot reach {name}: {}", e.kind())),
            // Every system has its own words for a name that nobody has.
            Err(Problem::Network(_)) => Err(format!("cannot reach {name}: is its address right?")),
            Err(e) => {
                log::warning(format_args!("cannot reach {name}: {e}"));
                Err(format!("cannot reach {name}"))
            }
        }
    }
}

/// Problems of the network that have a clear name.
fn known(kind: ErrorKind) -> bool {
    use ErrorKind::*;
    matches!(
        kind,
        ConnectionRefused | ConnectionReset | ConnectionAborted | HostUnreachable | NetworkUnreachable | BrokenPipe | UnexpectedEof
    )
}

/// What the other server says about a problem. They all do it in their own way.
fn why(came: &Came) -> Option<String> {
    let json = parse(&came.text()).ok()?;
    let error = json.get("error");
    let places = [error.get("message"), error, json.get("message"), json.get("detail"), json.get("title")];
    let said = places.into_iter().find_map(|p| p.as_str())?;
    Some(said.chars().filter(|c| !c.is_control()).take(300).collect())
}

/// Cannot be in an address, so this is how a part says that it is wrong.
const WRONG_PART: char = '\0';

/// A value that becomes a part of an address: `/payments/{payment}`. It stays that one
/// part, whatever is in it.
pub fn part(value: impl Display) -> String {
    let text = value.to_string();
    // `/users/{name}` without a name is all of them, and with `..` it is something else.
    if matches!(text.as_str(), "" | "." | "..") { WRONG_PART.into() } else { query(text) }
}

/// The text of a secret, for the one place where it may go: a call to another server.
pub fn open(secret: &Secret) -> &str {
    secret.text()
}

#[cfg(test)]
#[path = "outside_tests.rs"]
mod tests;
