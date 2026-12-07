//! Asks other servers something: `load`, `post`, `put`, `patch` and `delete` in the
//! code of a server, and the `api` blocks.
//!
//! Connections stay open, so the second call to a server is fast. While
//! one waits, nobody else does: what it did with the database is stored first, and on
//! Windows another thread takes over its place.
//!
//! A message never has an address in it, only the name of the other server: there can
//! be a key in the address, and a visitor may get to see the message.

use std::collections::{HashMap, VecDeque};
use std::fmt::{Display, Write};
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use blast::json::{Json, JsonValue, parse};
use ureq::config::Config;
use ureq::http::{Request, Response, Uri};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use ureq::{Agent, Body, Error};

use crate::{Schema, Secret, TypeInfo, fits};

/// How often `load` tries. The others can change something, and then twice is wrong.
const TRIES: u32 = 3;
const MAX_REDIRECTS: u32 = 5;
/// More than this is not read.
const MAX_REPLY: u64 = 16 * 1024 * 1024;
/// How long a connection stays open for the next call.
const KEEP_OPEN: Duration = Duration::from_secs(30);
/// How long the address of a name is remembered. Every new connection needs it.
const KEEP_NAME: Duration = Duration::from_secs(10);

type Free = HashMap<String, VecDeque<(Instant, Agent)>>;

/// Every free [`Agent`], by the server it talked to, with when that was. An agent is
/// used for one call at a time, so each has one connection. With one agent for all
/// calls, they would wait for each other: it looks at its connections one by one.
static FREE: LazyLock<Mutex<Free>> = LazyLock::new(Mutex::default);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The agent that talked to this server last, or else a new one.
fn take(server: &str) -> Agent {
    let free = lock(&FREE).get_mut(server).and_then(VecDeque::pop_back);
    free.map_or_else(new_agent, |(_, agent)| agent)
}

/// For the next call. Closes what nobody needed for a while.
fn give_back(server: &str, agent: Agent) {
    let now = Instant::now();
    let mut old = Vec::new();
    let mut free = lock(&FREE);
    free.retain(|_, agents| {
        while agents.front().is_some_and(|(used, _)| now - *used > KEEP_OPEN) {
            old.extend(agents.pop_front());
        }
        !agents.is_empty()
    });
    match free.get_mut(server) {
        Some(agents) => agents.push_back((now, agent)),
        None => {
            free.insert(server.into(), VecDeque::from([(now, agent)]));
        }
    }
    // Closing takes a moment, and others can go on.
    drop(free);
    drop(old);
}

fn new_agent() -> Agent {
    let config = Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects_will_error(false)
        .tls_config(crate::tls())
        .user_agent("BLAST")
        // Enough for most answers. A larger one comes in pieces.
        .input_buffer_size(16 * 1024)
        .output_buffer_size(16 * 1024)
        .max_idle_age(KEEP_OPEN);
    Agent::with_parts(config.build(), DefaultConnector::default(), Names::default())
}

/// Finds the address of a name. `ureq` asks for it at every call, also when there is a
/// connection already, and starts a thread for it. So remember it for a moment.
#[derive(Debug, Default)]
struct Names(DefaultResolver);

type Known = HashMap<String, (Instant, Vec<SocketAddr>)>;
static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);

impl Resolver for Names {
    fn resolve(&self, uri: &Uri, config: &Config, left: NextTimeout) -> Result<ResolvedSocketAddrs, Error> {
        let name = format!("{:?} {:?} {:?}", uri.scheme_str(), uri.host(), uri.port_u16());
        let now = Instant::now();
        let known = lock(&KNOWN).get(&name).filter(|(when, _)| now - *when < KEEP_NAME).cloned();
        if let Some((_, addresses)) = known {
            let mut found = self.empty();
            addresses.into_iter().for_each(|a| found.push(a));
            return Ok(found);
        }
        let found = self.0.resolve(uri, config, left)?;
        let mut known = lock(&KNOWN);
        known.retain(|_, (when, _)| now.saturating_duration_since(*when) < KEEP_NAME);
        known.insert(name, (Instant::now(), found.to_vec()));
        Ok(found)
    }
}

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

/// What came back.
struct Came {
    status: u16,
    json: bool,
    text: String,
}

impl Call<'_> {
    /// Asks, and gives what comes back.
    pub fn ask<T: JsonValue>(self, schema: &Schema, types: &[TypeInfo]) -> Result<T, String> {
        let name = self.who();
        let came = self.run()?;
        let json = if matches!(schema, Schema::Text) && !came.json {
            // A page or a plain text is a Text too.
            Json::from(came.text.as_str())
        } else if came.text.trim().is_empty() {
            return Err(format!("{name} gives nothing back, and {} is needed", schema.a()));
        } else {
            parse(&came.text).map_err(|e| format!("{name} gives something that is not JSON: {e}"))?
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
        wait(|| self.tries())
    }

    fn tries(&self) -> Result<Came, String> {
        let name = self.who();
        let address = self.address();
        // `https://api.shop.com`
        let start = address.find("://").map_or(0, |at| at + 3);
        let server = &address[..address[start..].find(['/', '?', '#']).map_or(address.len(), |at| start + at)];
        if address.contains(WRONG_PART) {
            return Err(format!("a part of the address for {name} is empty or `..`"));
        }
        if !address.starts_with("https://") && !address.starts_with("http://") {
            return Err(format!("the address of {name} does not start with https:// or http://"));
        }
        let agent = take(server);
        let came = self.ask_agent(&agent, &name, &address);
        give_back(server, agent);
        came
    }

    fn ask_agent(&self, agent: &Agent, name: &str, address: &str) -> Result<Came, String> {
        let end = Instant::now() + Duration::from_secs(self.seconds);
        let mut pause = Duration::from_millis(200);
        for attempt in 1.. {
            let last = self.method != "GET" || attempt == TRIES;
            let left = end.saturating_duration_since(Instant::now());
            let came = self.once(agent, address, left);
            let again = match &came {
                Ok(came) => matches!(came.status, 408 | 429 | 500..),
                Err(e) => !matches!(e, Error::Timeout(_) | Error::BadUri(_) | Error::Http(_)),
            };
            if again && !last && Instant::now() + pause < end {
                std::thread::sleep(pause);
                pause *= 2;
                continue;
            }
            return self.result(name, came);
        }
        unreachable!("the last try always gives something")
    }

    fn once(&self, agent: &Agent, address: &str, left: Duration) -> Result<Came, Error> {
        let mut request = Request::builder().method(self.method).uri(address);
        request = request.header("Accept", "application/json, */*;q=0.5");
        for (name, value) in &self.headers {
            request = request.header(*name, value);
        }
        // A key must not go along to another address, and what was sent neither.
        let follow = self.method == "GET" && self.headers.is_empty();
        let redirects = if follow { MAX_REDIRECTS } else { 0 };
        // Nothing is left: it is too late, and 0 would mean something else.
        let left = left.max(Duration::from_millis(1));
        macro_rules! run {
            ($request:expr) => {{
                let config = agent.configure_request($request);
                agent.run(config.timeout_global(Some(left)).max_redirects(redirects).build())?
            }};
        }
        let reply = match &self.body {
            Some(body) => run!(request.header("Content-Type", "application/json").body(body.as_str())?),
            // Servers want to hear that nothing comes.
            None if matches!(self.method, "POST" | "PUT" | "PATCH") => run!(request.body("")?),
            None => run!(request.body(())?),
        };
        read(reply)
    }

    fn result(&self, name: &str, came: Result<Came, Error>) -> Result<Came, String> {
        match came {
            Ok(came) if (200..300).contains(&came.status) => Ok(came),
            Ok(came) => {
                // Why is for whoever runs the server. It can be about things that a
                // visitor must not know.
                if let Some(why) = why(&came) {
                    eprintln!("{name} answers {} to {}: {why}", came.status, self.method);
                }
                Err(format!("{name} answers {}", came.status))
            }
            Err(Error::Timeout(_)) => {
                let s = if self.seconds == 1 { "" } else { "s" };
                Err(format!("{name} takes longer than {} second{s}", self.seconds))
            }
            Err(Error::BodyExceedsLimit(_)) => Err(format!("{name} gives more than 16 MB back")),
            Err(Error::BadUri(_)) => Err(format!("the address for {name} is not right")),
            Err(Error::Http(_)) => Err(format!("the address or a header for {name} is not right")),
            Err(Error::Io(e)) if known(e.kind()) => Err(format!("cannot reach {name}: {}", e.kind())),
            // Every system has its own words for a name that nobody has.
            Err(Error::HostNotFound | Error::Io(_)) => {
                Err(format!("cannot reach {name}: is its address right?"))
            }
            Err(e) => {
                eprintln!("cannot reach {name}: {e}");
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

fn read(mut reply: Response<Body>) -> Result<Came, Error> {
    let kind = reply.headers().get("Content-Type").and_then(|v| v.to_str().ok());
    let json = kind.is_some_and(|k| k.to_ascii_lowercase().contains("json"));
    let status = reply.status().as_u16();
    let text = reply.body_mut().with_config().limit(MAX_REPLY).lossy_utf8(true).read_to_string()?;
    Ok(Came { status, json, text })
}

/// What the other server says about a problem. They all do it in their own way.
fn why(came: &Came) -> Option<String> {
    let json = parse(&came.text).ok()?;
    let error = json.get("error");
    let places = [error.get("message"), error, json.get("message"), json.get("detail"), json.get("title")];
    let said = places.into_iter().find_map(|p| p.as_str())?;
    Some(said.chars().filter(|c| !c.is_control()).take(300).collect())
}

#[cfg(windows)]
fn wait<T>(call: impl FnOnce() -> T) -> T {
    crate::shared::wait(call)
}

/// Here every connection has its own thread.
#[cfg(not(windows))]
fn wait<T>(call: impl FnOnce() -> T) -> T {
    call()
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

/// The same, after the `?`.
pub fn query(value: impl Display) -> String {
    let mut out = String::new();
    for b in value.to_string().bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b.into());
        } else {
            write!(out, "%{b:02X}").expect("a String takes everything");
        }
    }
    out
}

/// The text of a secret, for the one place where it may go: a call to another server.
pub fn open(secret: &Secret) -> &str {
    secret.text()
}

#[cfg(test)]
#[path = "outside_tests.rs"]
mod tests;
