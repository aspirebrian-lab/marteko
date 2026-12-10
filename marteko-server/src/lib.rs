//! What a server written in Marteko runs on. The compiler makes a [`Server`]
//! (every address, with what goes in and out) and calls [`serve`].
//!
//! - `http.rs`: reads requests and writes replies
//! - `shared.rs` (Windows) and `threads.rs` (other systems): the connections
//! - `settings.rs` and `azure.rs`: what is different everywhere, and secrets
//! - `fibers.rs`: how an answer waits without a thread (Windows)
//! - `outside.rs` and `client.rs`: asks other servers something
//! - `together.rs`: work that waits at the same time
//! - `clock.rs`: work that starts by itself
//! - `limits.rs`: how often one visitor may use an answer
//! - `live.rs`: who listens to live news
//! - `docs.rs`: `/docs` and `/openapi.json`, made from the same description
//! - `database.rs`: lists that stay, and what is stored together
//! - `question.rs` and `sql.rs`: what a program asks, and in the words of each database
//! - `tables.rs`: makes the tables fit the types
//! - `link.rs`, `sqlite.rs` and `postgres.rs`: one connection, for each kind of database
//! - `own/`: MartekoDB
//! - `place.rs` and `pool.rs`: a database far away, and the connections to it
//! - `login.rs`: who is it, and passwords
//! - `log.rs`, `trace.rs` and `otlp.rs`: what happens, how long it takes, and who wants to know
//! - `rules.rs`: what a field must be like, such as `is not empty`
//! - `stop.rs`: lets the answers finish when the server must stop (not on Windows)
//! - this file: finds the answer for a request and checks what arrives
//!
//! What the server keeps is shared: answers that only read it run at the same
//! time, an answer that changes it runs alone.

// Without a database nobody stores or logs in, and some parts have nothing to do.
#![cfg_attr(not(any(windows, feature = "database")), allow(dead_code))]
// The same for what only other databases far away need.
#![cfg_attr(all(feature = "own-far", not(any(feature = "postgres", feature = "sqlserver", feature = "mongodb"))), allow(dead_code))]

#[cfg(feature = "azure")]
mod azure;
#[cfg(feature = "client")]
mod client;
#[cfg(feature = "mongodb")]
mod bson;
#[cfg(feature = "bell")]
mod bell;
mod clock;
#[cfg(target_os = "linux")]
mod crew;
#[cfg(any(windows, feature = "database"))]
mod database;
#[cfg(all(test, any(windows, feature = "database")))]
mod database_tests;
mod docs;
#[cfg(windows)]
mod fibers;
mod http;
#[cfg(feature = "server-tls")]
mod https;
mod limits;
#[cfg(any(windows, feature = "database"))]
mod link;
mod live;
mod log;
mod login;
#[cfg(any(feature = "postgres", feature = "mongodb"))]
mod md5;
#[cfg(feature = "mongodb")]
mod mongodb;
#[cfg(any(windows, feature = "database"))]
mod moves;
#[cfg(feature = "mongodb")]
mod numbers;
#[cfg(feature = "telemetry")]
mod otlp;
#[cfg(feature = "outside")]
mod outside;
#[cfg(feature = "own")]
mod own;
#[cfg_attr(not(feature = "far"), allow(dead_code))]
mod place;
#[cfg(feature = "far")]
mod pool;
#[cfg(feature = "postgres")]
mod postgres;
mod rules;
#[cfg(feature = "screen")]
mod screen;
#[cfg(any(feature = "postgres", feature = "mongodb"))]
mod scram;
mod settings;
#[cfg(windows)]
mod shared;
#[cfg(any(windows, feature = "database"))]
mod question;
#[cfg(any(windows, feature = "database"))]
mod sql;
#[cfg(any(windows, feature = "database"))]
mod sqlite;
#[cfg(feature = "sqlserver")]
mod sqlserver;
#[cfg(feature = "mongodb")]
mod srv;
#[cfg(not(windows))]
mod stop;
#[cfg(any(windows, feature = "database"))]
mod tables;
#[cfg(test)]
mod tests;
#[cfg(any(not(any(windows, target_os = "linux")), feature = "server-tls", test))]
mod threads;
mod together;
#[cfg(any(windows, feature = "database"))]
mod tool;
mod trace;
#[cfg(any(feature = "mongodb", feature = "own-far"))]
mod turns;
#[cfg(feature = "net")]
mod wire;

/// The one of musl is slow when many threads ask for memory.
#[cfg(target_env = "musl")]
#[global_allocator]
static MEMORY: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::any::Any;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use marteko::json::{Json, JsonValue, parse};
#[cfg(any(windows, feature = "database"))]
pub use database::{
    Database, Field, First, Stored, Unit, fill, pack, pack_optional, unpack, unpack_optional,
};
pub use clock::{Job, When};
pub use http::{Request, Response};
pub use limits::{Limit, Per};
pub use log::{Level, log, no_log};
pub use trace::{Span, span};
pub use live::{Line, Lines, Listener, Open};
pub use login::{Password, quick_passwords};
#[cfg(any(windows, feature = "database"))]
pub use login::{log_in, log_out, visitor};
#[cfg(feature = "outside")]
pub use {client::query, outside::{Call, open, part}};
pub use rules::Rule;
pub use together::{Work, one_by_one, together};
pub use place::Place;
#[cfg(feature = "own")]
pub use own::backup::Backups;
#[cfg(any(windows, feature = "database"))]
pub use tool::tool;
#[cfg(feature = "screen")]
pub use screen::screen;
pub use settings::{Secret, Setting, SettingType, Settings};
#[cfg(any(windows, feature = "database"))]
pub use link::Row;
/// MartekoDB as a server, and what people ask it in words.
#[cfg(feature = "own")]
pub mod martekodb {
    pub use crate::own::query::{Asked, Query, Seen, Show, Term, Want, Words};
    pub use crate::own::wire::kind_name;
    #[cfg(feature = "own-server")]
    pub use server::*;
    #[cfg(feature = "own-server")]
    mod server {
        pub use crate::http::{allow_body, listen};
        pub use crate::clock::When;
        pub use crate::own::backup::{Backups, Keeper};
        pub use crate::own::host::{Home, Host};
    }
}
#[cfg(any(windows, feature = "database"))]
pub use question::{Column, ColumnKind, Compare, Extremum, MatchStep, Most, Question, Side, Table, Test, Value, What};

/// Whole numbers above this cannot be told apart in JSON.
const MAX_WHOLE: f64 = 9_007_199_254_740_991.0;

pub struct Server<S> {
    pub name: &'static str,
    /// The comment above it, for the documentation. Also in the types below.
    pub about: &'static str,
    pub routes: Vec<Route<S>>,
    pub types: Vec<TypeInfo>,
    /// Every `every`.
    pub jobs: Vec<Job<S>>,
}

/// The word after `answer`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Load,
    Post,
    Listen,
}

/// One `answer`.
pub struct Route<S> {
    pub kind: Kind,
    /// `/api/channels/{channel}/messages`
    pub path: &'static str,
    pub about: &'static str,
    pub can_fail: bool,
    pub inputs: Vec<Input>,
    /// What comes back; for `listen`, what it sends every time.
    pub returns: Option<Schema>,
    /// `needs: User user`: only for someone who is logged in.
    pub needs: Option<Needs<S>>,
    /// `at most: 5 per minute`
    pub at_most: Option<Limit>,
    pub run: Run<S>,
}

/// Finds who has this token, or says why they may not come in.
pub type Needs<S> = fn(&Kept<S>, Option<&str>) -> Result<Box<dyn Any>, Problem>;

pub type Run<S> = fn(&Kept<S>, &Given) -> Result<Reply, Problem>;

/// What an answer gives.
pub enum Reply {
    Nothing,
    Json(String),
    /// The connection stays open for news.
    Live(Open),
}

pub struct Input {
    pub name: &'static str,
    pub from: Source,
    pub schema: Schema,
}

/// Where an input comes from.
#[derive(Clone, Copy, PartialEq)]
pub enum Source {
    /// `/api/channels/{channel}`
    Path,
    /// `/api/channels?search=x`
    Query,
    /// What `post` sends.
    Body,
}

/// A Marteko type.
pub enum Schema {
    Number,
    Decimal,
    Id,
    Text,
    Boolean,
    List(Box<Schema>),
    /// A `type`, by name.
    Type(&'static str),
}

pub struct TypeInfo {
    pub name: &'static str,
    pub about: &'static str,
    pub fields: Vec<FieldInfo>,
}

pub struct FieldInfo {
    pub name: &'static str,
    pub about: &'static str,
    pub optional: bool,
    pub schema: Schema,
    pub rules: Vec<Rule>,
}

/// A class that answers and other classes use, or a contract (`dyn`) it acts as.
pub type Service<T> = Arc<RwLock<T>>;

pub fn service<T>(value: T) -> Service<T> {
    Arc::new(RwLock::new(value))
}

/// To use a function that only reads: others can do that at the same time.
pub fn read<T: ?Sized>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

/// To use a function that changes something: alone.
pub fn change<T: ?Sized>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

/// What the server keeps, shared by everyone who asks something.
pub struct Kept<S> {
    now: RwLock<S>,
    /// A copy of `now`, until it changes.
    copy: Mutex<Option<Arc<S>>>,
}

impl<S> Kept<S> {
    pub fn new(kept: S) -> Kept<S> {
        Kept { now: RwLock::new(kept), copy: Mutex::new(None) }
    }

    pub fn read(&self) -> RwLockReadGuard<'_, S> {
        read(&self.now)
    }

    pub fn change(&self) -> RwLockWriteGuard<'_, S> {
        let now = change(&self.now);
        // Nobody can make a new one before this change is done.
        let old = self.copy.lock().unwrap_or_else(PoisonError::into_inner).take();
        drop(old);
        now
    }

    /// As it is now, for an answer that takes a while: others can go on changing it.
    pub fn copy(&self) -> Arc<S>
    where
        S: Clone,
    {
        let now = self.read();
        let mut copy = self.copy.lock().unwrap_or_else(PoisonError::into_inner);
        copy.get_or_insert_with(|| Arc::new(now.clone())).clone()
    }
}

/// The inputs of one request, checked already.
pub struct Given {
    inputs: HashMap<&'static str, Json>,
    /// What [`Route::needs`] found.
    user: Option<Box<dyn Any>>,
}

impl Given {
    pub fn get<T: JsonValue>(&self, name: &str) -> Result<T, Problem> {
        self.inputs
            .get(name)
            .and_then(T::from_json)
            .ok_or_else(|| Problem::new(400, format!("`{name}` is not right")))
    }

    /// Who is logged in.
    pub fn user<T: Clone + 'static>(&self) -> Result<T, Problem> {
        let user = self.user.as_ref().and_then(|u| u.downcast_ref::<T>());
        user.cloned().ok_or_else(|| Problem::new(401, "log in first"))
    }
}

/// Why there is no answer: an HTTP status and a message for the visitor.
#[derive(Debug, PartialEq)]
pub struct Problem {
    pub status: u16,
    pub message: String,
    /// Try again after this many seconds.
    pub wait: Option<u64>,
}

impl Problem {
    fn new(status: u16, message: impl Into<String>) -> Problem {
        Problem {
            status,
            message: message.into(),
            wait: None,
        }
    }

    /// Someone is logged in, but the `where` of `needs:` is not true.
    pub fn not_allowed() -> Problem {
        Problem::new(403, "you are not allowed to do this")
    }
}

/// `fail "..."` in an answer.
impl From<String> for Problem {
    fn from(message: String) -> Problem {
        Problem::new(400, message)
    }
}

pub fn reply<T: JsonValue>(value: &T) -> Result<Reply, Problem> {
    Ok(Reply::Json(value.to_json_string()))
}

/// Starts the server. It runs until the program is stopped.
///
/// It listens on this computer only, on port 8080. `PORT` and `HOST` in the
/// environment change that, and `MARTEKO_DOCS=off` hides the documentation.
pub fn serve<S: Send + Sync + 'static>(server: Server<S>, kept: S) {
    serve_with(server, kept, |name, docs, respond| {
        http::listen(name, docs, move |request| respond(request))
    });
}

/// Starts HTTPS. Certificate and private-key files reload for new connections.
#[cfg(feature = "server-tls")]
pub fn serve_https<S: Send + Sync + 'static>(
    server: Server<S>,
    kept: S,
    certificate: String,
    key: String,
) {
    let config = match https::config(certificate, key) {
        Ok(config) => config,
        Err(message) => {
            eprintln!("error: HTTPS setup failed: {message}");
            std::process::exit(1);
        }
    };
    serve_with(server, kept, move |name, docs, respond| {
        http::listen_https(name, docs, config, move |request| respond(request))
    });
}

fn serve_with<S: Send + Sync + 'static>(
    server: Server<S>,
    kept: S,
    listen: impl FnOnce(&str, bool, Box<http::Respond>) -> Result<(), String>,
) {
    let docs = std::env::var("MARTEKO_DOCS").as_deref() != Ok("off");
    let name = server.name;
    log::show_panics();
    #[cfg(feature = "telemetry")]
    otlp::start(name);
    let app = Arc::new(App::new(server, kept, docs));
    let listen = || {
        clock::start(&app)?;
        let app = app.clone();
        listen(name, docs, Box::new(move |request| app.respond(request)))
    };
    if let Err(message) = listen() {
        eprintln!("error: {message}");
        std::process::exit(1);
    }
}

/// A server that is ready to answer.
pub struct App<S> {
    server: Server<S>,
    kept: Kept<S>,
    /// `/openapi.json`, or `None` when the documentation is off.
    openapi: Option<String>,
    /// The name of the cookie of someone who is logged in.
    cookie: String,
}

/// Does it, and does it again when the database asks for that.
pub(crate) fn start_again<T>(work: impl Fn() -> T) -> T {
    let work = || {
        login::forget();
        work()
    };
    #[cfg(any(windows, feature = "database"))]
    return database::trying(work);
    #[cfg(not(any(windows, feature = "database")))]
    work()
}

impl<S> App<S> {
    pub fn new(server: Server<S>, kept: S, docs: bool) -> App<S> {
        App {
            openapi: docs.then(|| docs::openapi(&server).to_string()),
            cookie: login::cookie_name(server.name),
            kept: Kept::new(kept),
            server,
        }
    }

    pub fn respond(&self, request: &Request) -> Response {
        if let Some(openapi) = &self.openapi
            && request.reads()
        {
            match request.path.as_str() {
                "/docs" => return Response::html(docs::PAGE),
                "/openapi.json" => return Response::json(200, openapi.clone()),
                _ => {}
            }
        }
        let watch = trace::request(request);
        // A bug in one answer must not stop the server.
        let response = catch_unwind(AssertUnwindSafe(|| self.reply(request)))
            .unwrap_or_else(|_| Response::problem(500, "something went wrong on the server"));
        watch.done(request, response.status);
        response
    }

    fn reply(&self, request: &Request) -> Response {
        login::forget();
        let mut response = match self.answer(request) {
            Ok(Reply::Json(json)) => Response::json(200, json),
            Ok(Reply::Nothing) => Response::empty(204),
            Ok(Reply::Live(open)) => Response::live(open),
            Err(p) => {
                return Response { wait: p.wait, ..Response::problem(p.status, &p.message) };
            }
        };
        response.cookie = login::finish(request, &self.cookie);
        response
    }

    fn answer(&self, request: &Request) -> Result<Reply, Problem> {
        let parts: Vec<String> = request
            .path
            .split('/')
            .map(|p| http::decode(p, false))
            .collect::<Option<_>>()
            .ok_or_else(|| Problem::new(400, "this address is not valid UTF-8"))?;
        // `/channels/new` goes before `/channels/{channel}`.
        let mut routes: Vec<&Route<S>> = self
            .server
            .routes
            .iter()
            .filter(|r| fit(r.path, &parts).is_some())
            .collect();
        routes.sort_by_key(|r| {
            r.path
                .split('/')
                .map(|p| p.starts_with('{'))
                .collect::<Vec<bool>>()
        });
        if routes.is_empty() {
            let message = format!("there is nothing at {}", request.path);
            return Err(Problem::new(404, message));
        }
        let route = routes
            .into_iter()
            .find(|r| match r.kind {
                Kind::Load => request.reads(),
                Kind::Post => request.method == "POST",
                Kind::Listen => request.method == "GET",
            })
            .ok_or_else(|| {
                let message = format!("{} is not for {}", request.path, request.method);
                Problem::new(405, message)
            })?;
        trace::found(route.path);
        // Such a page cannot read the answer, so it can only do harm: like logging
        // someone in with the account of another person.
        if route.kind == Kind::Post && request.from_elsewhere {
            return Err(Problem::new(403, "a page on another website cannot post here"));
        }
        if let Some(limit) = &route.at_most {
            limit.pass(request.visitor())?;
        }
        // First who it is: a stranger does not hear what is wrong with the inputs.
        let user = match route.needs {
            Some(needs) => Some(needs(&self.kept, request.cookie(&self.cookie))?),
            None => None,
        };
        let inputs = self.inputs(route, &parts, request)?;
        let given = Given { inputs, user };
        start_again(|| (route.run)(&self.kept, &given))
    }

    /// Finds and checks every input.
    fn inputs(
        &self,
        route: &Route<S>,
        parts: &[String],
        request: &Request,
    ) -> Result<HashMap<&'static str, Json>, Problem> {
        let bad = |message: String| Problem::new(400, message);
        let path = fit(route.path, parts).unwrap_or_default();
        let mut given = HashMap::new();
        for input in &route.inputs {
            let name = input.name;
            let from_address = |text: &str| {
                read_text(text, &input.schema)
                    .ok_or_else(|| bad(format!("`{name}` in the address must be {}", input.schema.a())))
            };
            let json = match input.from {
                Source::Path => {
                    from_address(path.iter().find(|(n, _)| *n == name).map_or("", |(_, t)| t))?
                }
                Source::Query => from_address(&request.query(name).ok_or_else(|| {
                    bad(format!("`{name}` is missing: add ?{name}=... to the address"))
                })?)?,
                Source::Body => {
                    let text = std::str::from_utf8(&request.body)
                        .map_err(|_| bad("what was sent is not valid UTF-8".into()))?;
                    if text.trim().is_empty() {
                        let needed = input.schema.a();
                        return Err(bad(format!("nothing was sent, and {needed} is needed")));
                    }
                    let json =
                        parse(text).map_err(|e| bad(format!("what was sent is not JSON: {e}")))?;
                    fits(&self.server.types, &json, &input.schema, "")
                        .map_err(bad)?;
                    json
                }
            };
            given.insert(name, json);
        }
        Ok(given)
    }

}

/// Does `json` fit the type? `at` is where we are: `messages[2].text`.
pub(crate) fn fits(types: &[TypeInfo], json: &Json, schema: &Schema, at: &str) -> Result<(), String> {
    let whole = |n: f64| n.fract() == 0.0 && n.abs() <= MAX_WHOLE;
    match (schema, json) {
        (Schema::Number, Json::Number(n)) if whole(*n) => Ok(()),
        (Schema::Id, Json::Number(n)) if whole(*n) && *n >= 0.0 => Ok(()),
        (Schema::Decimal, Json::Number(_))
        | (Schema::Text, Json::String(_))
        | (Schema::Boolean, Json::Bool(_)) => Ok(()),
        (Schema::List(item), Json::Array(items)) => items
            .iter()
            .enumerate()
            .try_for_each(|(i, json)| fits(types, json, item, &format!("{at}[{i}]"))),
        (Schema::Type(name), Json::Object(_)) => {
            let info = types.iter().find(|t| t.name == *name);
            for field in info.into_iter().flat_map(|t| &t.fields) {
                let value = json.get(field.name);
                let at = if at.is_empty() {
                    field.name.to_string()
                } else {
                    format!("{at}.{}", field.name)
                };
                if !value.is_null() {
                    fits(types, value, &field.schema, &at)?;
                    if let Some(wrong) = field.rules.iter().find_map(|r| r.broken(value)) {
                        return Err(format!("`{at}` {wrong}"));
                    }
                } else if !field.optional {
                    return Err(format!("`{at}` is missing: it must be {}", field.schema.a()));
                }
            }
            Ok(())
        }
        _ if at.is_empty() => Err(format!("what was sent must be {}", schema.a())),
        _ => Err(format!("`{at}` must be {}", schema.a())),
    }
}

/// Does `/api/channels/{channel}` fit these parts? Gives the inputs in it.
fn fit<'a>(path: &'static str, parts: &'a [String]) -> Option<Vec<(&'static str, &'a str)>> {
    let mut inputs = Vec::new();
    let mut given = parts.iter();
    for part in path.split('/') {
        let text = given.next()?;
        match part.strip_prefix('{').and_then(|p| p.strip_suffix('}')) {
            Some(_) if text.is_empty() => return None,
            Some(name) => inputs.push((name, text.as_str())),
            None if part == text => {}
            None => return None,
        }
    }
    given.next().is_none().then_some(inputs)
}

/// A value from an address. `None` when it does not fit the type.
fn read_text(text: &str, schema: &Schema) -> Option<Json> {
    let number = |ok: fn(f64) -> bool| {
        // Rust also reads `inf` and `nan`, which are not numbers here.
        let plain = text
            .bytes()
            .all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b));
        text.parse::<f64>()
            .ok()
            .filter(|n| plain && n.is_finite() && ok(*n))
            .map(Json::Number)
    };
    match schema {
        Schema::Text => Some(Json::from(text)),
        Schema::Boolean => text.parse::<bool>().ok().map(Json::Bool),
        Schema::Decimal => number(|_| true),
        Schema::Number => number(|n| n.fract() == 0.0 && n.abs() <= MAX_WHOLE),
        Schema::Id => number(|n| n.fract() == 0.0 && (0.0..=MAX_WHOLE).contains(&n)),
        Schema::List(_) | Schema::Type(_) => None,
    }
}

impl Schema {
    /// "a Text", "an Id (a whole number, 0 or more)": for whoever sent it.
    fn a(&self) -> String {
        let name = self.show();
        let like_you = name.starts_with("Us") || name.starts_with("Uni");
        let an = name.starts_with(['A', 'E', 'I', 'O', 'U']) && !like_you;
        let more = match self {
            Schema::Number => " (a whole number)",
            Schema::Decimal => " (a number)",
            Schema::Id => " (a whole number, 0 or more)",
            Schema::Boolean => " (true or false)",
            _ => "",
        };
        format!("{} {name}{more}", if an { "an" } else { "a" })
    }

    /// The type as it is written in Marteko.
    fn show(&self) -> String {
        match self {
            Schema::Number => "Number".into(),
            Schema::Decimal => "Decimal".into(),
            Schema::Id => "Id".into(),
            Schema::Text => "Text".into(),
            Schema::Boolean => "Boolean".into(),
            Schema::List(t) => format!("List of {}", t.show()),
            Schema::Type(name) => name.to_string(),
        }
    }
}

/// This answer is going to ask another server something, and that cannot be undone. So
/// what it did until now is stored, and the database is free for others while it waits.
pub fn before_call() {
    #[cfg(any(windows, feature = "database"))]
    database::pause();
}
