//! MongoDB: its own protocol (`OP_MSG`), over a connection of `wire.rs`.
//!
//! A list is a collection, and an item is a document with its id as `_id`. What others keep
//! as JSON is a real document or list here.
//!
//! MongoDB has no locks to wait for. A unit sees everything as it was at its start, and
//! when someone else changed the same document meanwhile, it is refused. Then all of it
//! starts again: `database.rs` does that, or [`Connection::settle`], which repeats every step
//! and checks that it sees the same. What this file adds:
//! - The units of this server have turns (`turns.rs`), so one that was refused goes alone.
//! - A unit that looks for items by something else than their id also changes the document
//!   of that list in `marteko:turns`. So does everyone who changes that list. So two units
//!   never both find that a name is free.
//! - MongoDB has no numbers for new items, and no units inside units: see `marteko:ids` and
//!   [`Connection::undo`].

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hasher};
use std::io;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use marteko::json;

use crate::bson::{Cell, Doc, each, find};
use crate::link::{Done, KEEP_SPACE, MAX_OWED, PATIENCE, REACH, Trouble, lost, not_open};
use crate::login;
use crate::md5::md5;
use crate::numbers::Numbers;
use crate::place::{Address, Safety};
use crate::question::{Column, ColumnKind, Compare, Extremum, MatchStep, Most, Question, Side, Table, Test, Value, What};
use crate::scram::{Hash, Scram};
use crate::sql::{FIELDS, LOGINS, name_of};
use crate::tables::index_name;
use crate::turns::{Turn, Turns};
use crate::wire::{Line, elsewhere, lock, trusted};

/// The highest id of every list.
const IDS: &str = "marteko:ids";
const TURNS: &str = "marteko:turns";
/// Who is refused while it is alone, meets another copy of this server. It tries so often.
const MAX_ALONE: u32 = 40;
/// How many ids a unit takes at once, when it stores a lot.
const MAX_IDS: i64 = 1000;
/// New items go together until they are so big.
const MAX_TOGETHER: usize = 1 << 20;
/// Everything in one piece. MongoDB still sends at most 16 MB at once.
const PIECE: i64 = 1_000_000;

const MESSAGE: i32 = 2013;
const EXISTS: i64 = 48;
const NO_INDEX: i64 = 27;

/// What all connections to the same database share.
#[derive(Default)]
struct Shared {
    turns: Arc<Turns>,
    /// For every list in `marteko:turns`: only one unit at a time gets there.
    lists: Mutex<HashMap<&'static str, Arc<Turns>>>,
    numbers: Arc<Numbers>,
    /// Units of connections that are gone. The server does not see that, and would keep others
    /// away from what they changed for a minute.
    lost: Mutex<Vec<([u8; 16], i64)>>,
}

pub(crate) struct Connection {
    line: Line,
    /// What was not sent yet, and how many answers it gives.
    out: Vec<u8>,
    owed: usize,
    number: i32,
    database: String,
    shared: Arc<Shared>,
    /// Our name for what we do, and which unit this is.
    session: [u8; 16],
    unit: i64,
    /// `None`: there is no unit.
    turn: Option<Turn>,
    /// Its turn in the first list that it needs for itself.
    list_turn: Option<Turn>,
    /// Everything that the unit does. The first `done` of them were sent in this try.
    steps: Vec<Step>,
    done: usize,
    /// How many steps there were when the units inside it started.
    saves: Vec<usize>,
    ids: HashMap<&'static str, Ids>,
    /// What is sent next ends the unit.
    ends: bool,
    /// It is in the middle of something, or closed: it cannot be used any more.
    broken: bool,
}

/// What this unit can still give: the next one, until `end`. And how many it took before.
#[derive(Clone, Copy, Default)]
struct Ids {
    next: i64,
    end: i64,
    took: i64,
}

struct Step {
    what: Doc,
    /// New items, one after the other, and their list.
    items: Vec<u8>,
    list: Option<&'static str>,
    /// It changes the turn of this list.
    turn: Option<&'static str>,
    /// It reads, from this collection.
    reads: Option<&'static str>,
    /// What it saw, in short.
    saw: Option<u64>,
}

impl Step {
    fn new(what: Doc) -> Step {
        Step { what, items: Vec::new(), list: None, turn: None, reads: None, saw: None }
    }
}

fn strange(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the server says something that is not MongoDB: {what}"))
}

/// Others can use the thread meanwhile.
fn sleep(time: Duration) {
    #[cfg(windows)]
    crate::fibers::sleep(time);
    #[cfg(not(windows))]
    std::thread::sleep(time);
}

fn shared(address: &Address) -> Arc<Shared> {
    static ALL: LazyLock<Mutex<HashMap<String, Arc<Shared>>>> = LazyLock::new(Mutex::default);
    let name = format!("{}:{}/{}", address.host, address.port, address.database);
    lock(&ALL).entry(name).or_default().clone()
}

/// What went wrong, with the number that MongoDB has for it.
type Wrong = (i64, Trouble);

/// What is wrong in an answer.
fn said(doc: &[u8]) -> Option<Wrong> {
    let code = |doc: &[u8]| find(doc, "code").and_then(Cell::whole).unwrap_or(0);
    let text = |doc: &[u8]| find(doc, "errmsg").and_then(Cell::text).unwrap_or("it does not say why").to_string();
    if find(doc, "ok").and_then(Cell::real) == Some(1.0) {
        let write = find(doc, "writeErrors").and_then(Cell::docs).and_then(|all| all.first().copied());
        let wrong = write.or_else(|| find(doc, "writeConcernError").and_then(Cell::doc))?;
        return Some((code(wrong), text(wrong).into()));
    }
    let mut refused = false;
    if let Some(labels) = find(doc, "errorLabels").and_then(Cell::doc) {
        each(labels, |_, label| refused |= label.text() == Some("TransientTransactionError"));
    }
    let code = code(doc);
    // Two units wanted the same document. So the next try is alone.
    let waited = refused || matches!(code, 112 | 246 | 251);
    Some((code, Trouble { text: text(doc), again: waited || moves(code), waited }))
}

/// Another server does the work now, or this one stops.
fn moves(code: i64) -> bool {
    matches!(code, 91 | 189 | 10107 | 11600 | 11602 | 13435 | 13436)
}

// ----------------------------------------------------------------------
// Questions as documents
// ----------------------------------------------------------------------

/// The name of a field in a document.
fn field(name: &str) -> &str {
    if name == "id" { "_id" } else { name }
}

/// A Decimal that is not a number is null, as in the other databases.
fn put(doc: Doc, name: &str, value: &Value) -> Doc {
    match value {
        Value::Whole(n) => doc.whole(name, *n),
        Value::Real(n) if !n.is_nan() => doc.real(name, *n),
        Value::Boolean(b) => doc.truth(name, *b),
        Value::Text(text) => doc.text(name, text),
        Value::Null | Value::Real(_) => doc.nothing(name),
    }
}

fn is_null(value: &Value) -> bool {
    matches!(value, Value::Null) || matches!(value, Value::Real(n) if n.is_nan())
}

/// The columns of an item, without its id.
fn columns(doc: Doc, table: &Table, values: &[Value]) -> Doc {
    table.columns.iter().zip(values).fold(doc, |doc, (column, value)| one_column(doc, column, value))
}

fn one_column(doc: Doc, column: &Column, value: &Value) -> Doc {
    match (column.kind, value) {
        (ColumnKind::List | ColumnKind::Type, Value::Text(text)) => {
            doc.json(column.name, &json::parse(text).expect("`pack` made it"))
        }
        _ => put(doc, column.name, value),
    }
}

/// Turns the tests of a question into a filter, with the next value for every open place.
struct Filter<'a>(std::slice::Iter<'a, Value<'a>>);

impl<'a> Filter<'a> {
    fn next(&mut self) -> &'a Value<'a> {
        self.0.next().expect("there is a value for every place")
    }

    fn all(&mut self, tests: &[Test]) -> Doc {
        match tests {
            [] => Doc::new(),
            [test] => self.test(test),
            tests => Doc::new().docs("$and", tests.iter().map(|t| self.test(t))),
        }
    }

    fn test(&mut self, test: &Test) -> Doc {
        match test {
            Test::And(a, b) => Doc::new().docs("$and", [a, b].map(|t| self.test(t))),
            Test::Or(a, b) => Doc::new().docs("$or", [a, b].map(|t| self.test(t))),
            Test::Not(a) => not(self.test(a)),
            Test::Is(name) => Doc::new().truth(name, true),
            Test::Compare(Compare::IsNot, a, b, kind) => not(self.compare(Compare::Is, *a, *b, *kind)),
            Test::Compare(how, a, b, kind) => self.compare(*how, *a, *b, *kind),
            Test::LoggedIn => unreachable!("`reading` does this"),
        }
    }

    fn compare(&mut self, how: Compare, a: Side, b: Side, kind: ColumnKind) -> Doc {
        let symbol = match how {
            Compare::Contains | Compare::StartsWith => {
                // Where a text starts in another one: 0 is the first letter, and -1 is nowhere.
                let place = Doc::new().docs("$indexOfBytes", [self.operand(a), self.operand(b)]);
                let symbol = if how == Compare::Contains { "$gte" } else { "$eq" };
                return Doc::new().doc("$expr", Doc::new().list(symbol, Doc::new().doc("0", place).whole("1", 0)));
            }
            Compare::Is | Compare::IsNot => "$eq",
            Compare::MoreThan => "$gt",
            Compare::LessThan => "$lt",
            Compare::AtLeast => "$gte",
            Compare::AtMost => "$lte",
        };
        // A field and a value: this can use an index.
        let (name, value, symbol) = match (a, b) {
            (Side::Field(_), Side::Field(_)) => return self.fields(symbol, a, b, kind),
            (Side::Field(name), value) => (name, value, symbol),
            (value, Side::Field(name)) => (name, value, turned(symbol)),
            _ => return self.fields(symbol, a, b, kind),
        };
        match self.side(symbol, value) {
            Some(test) => Doc::new().doc(field(name), test),
            None => never(),
        }
    }

    /// Two fields, or two values.
    fn fields(&mut self, symbol: &str, a: Side, b: Side, kind: ColumnKind) -> Doc {
        let (a, b) = (self.operand(a), self.operand(b));
        let test = Doc::new().docs(symbol, [a.clone(), b.clone()]);
        if kind != ColumnKind::Decimal {
            return Doc::new().doc("$expr", test);
        }
        // What is not a number is not more or less than something, and not the same.
        let number = |of: Doc| Doc::new().doc("$isNumber", of);
        Doc::new().doc("$expr", Doc::new().docs("$and", [number(a), number(b), test]))
    }

    /// `{name: value}`. `None`: it is not a number.
    fn side(&mut self, name: &str, side: Side) -> Option<Doc> {
        let doc = Doc::new();
        Some(match side {
            Side::Given => match self.next() {
                value if is_null(value) => return None,
                value => put(doc, name, value),
            },
            Side::Whole(n) => doc.whole(name, n),
            Side::Boolean(b) => doc.truth(name, b),
            Side::Empty => doc.text(name, ""),
            Side::Field(_) => unreachable!("a field is not a value"),
        })
    }

    /// In an `$expr`, where a text that starts with `$` is a field.
    fn operand(&mut self, side: Side) -> Doc {
        match side {
            Side::Field(name) => {
                let path = format!("${}", field(name));
                Doc::new().list("$ifNull", Doc::new().text("0", &path).nothing("1"))
            }
            value => self.side("$literal", value).unwrap_or_else(|| Doc::new().nothing("$literal")),
        }
    }
}

fn turned(symbol: &'static str) -> &'static str {
    match symbol {
        "$gt" => "$lt",
        "$lt" => "$gt",
        "$gte" => "$lte",
        "$lte" => "$gte",
        same => same,
    }
}

fn not(test: Doc) -> Doc {
    Doc::new().docs("$nor", [test])
}

/// No item has this.
fn never() -> Doc {
    Doc::new().doc("_id", Doc::new().list("$in", Doc::new()))
}

/// Does it look for one item, by its id?
fn by_id(q: &Question) -> bool {
    q.tests.iter().any(|test| {
        matches!(
            test,
            Test::LoggedIn
                | Test::Compare(Compare::Is, Side::Field("id"), Side::Given | Side::Whole(_), _)
                | Test::Compare(Compare::Is, Side::Given | Side::Whole(_), Side::Field("id"), _)
        )
    })
}

/// Do these changes change which rows a query can find? The compiler puts every searched
/// field in an index; changing some other field does not need the collection-wide turn.
fn changes_search(q: &Question) -> bool {
    matches!(q.what, What::Remove | What::RemoveAll)
        || q.set.iter().any(|set| q.table.indexes.iter().any(|index| index.contains(set)))
}

/// What asks for something without changing it.
fn reading(q: &Question, values: &[Value]) -> Doc {
    let name = q.table.name;
    if let [Test::LoggedIn] = q.tests {
        let [token, now] = values else { unreachable!("a token and the time") };
        let good = put(Doc::new(), "_id", token).text("list", name).doc("until", put(Doc::new(), "$gt", now));
        let user = Doc::new().text("from", name).text("localField", "user").text("foreignField", "_id").text("as", "found");
        let steps = [
            Doc::new().doc("$match", good),
            Doc::new().doc("$lookup", user),
            Doc::new().text("$unwind", "$found"),
            Doc::new().text("$replaceWith", "$found"),
        ];
        return Doc::new().text("aggregate", LOGINS).docs("pipeline", steps).doc("cursor", Doc::new());
    }
    let mut filter = Filter(values.iter());
    let mut tests = filter.all(q.tests);
    if q.what == What::Any && q.scale {
        let [column] = q.set else { unreachable!("a scale check has one column") };
        let path = format!("${}", field(column));
        let number = Doc::new().text("$isNumber", &path);
        let absolute = Doc::new().text("$abs", &path);
        let too_large = Doc::new().docs("$gt", [absolute.clone(), Doc::new().real("$literal", 1e100)]);
        let too_small = Doc::new().docs("$and", [
            Doc::new().docs("$lt", [absolute, Doc::new().real("$literal", 1e-100)]),
            Doc::new().docs("$ne", [Doc::new().text("0", &path), Doc::new().real("$literal", 0.0)]),
        ]);
        let not_number = Doc::new().list("$not", Doc::new().doc("0", number));
        // These are aggregation expressions (`$isNumber`, `$abs`, and array forms of
        // `$gt`/`$lt`), so MongoDB only accepts them under `$expr` in a match filter.
        let unsafe_value = Doc::new().doc("$expr", Doc::new().docs("$or", [not_number, too_large, too_small]));
        tests = if q.tests.is_empty() { unsafe_value } else { Doc::new().docs("$and", [tests, unsafe_value]) };
    }
    if q.what == What::Count {
        let steps = [Doc::new().doc("$match", tests), Doc::new().text("$count", "n")];
        return Doc::new().text("aggregate", name).docs("pipeline", steps).doc("cursor", Doc::new());
    }
    if q.what == What::Groups {
        let path = |name: &str| format!("${}", field(name));
        // An older copy of the program stores items without a new field.
        let fallback = |name| {
            let by = Doc::new().text("0", &path(name));
            let by = match q.table.columns.iter().find(|c| c.name == name).map(|c| c.kind) {
                Some(ColumnKind::Text) => by.text("1", ""),
                Some(ColumnKind::Boolean) => by.truth("1", false),
                _ => by.whole("1", 0),
            };
            Doc::new().list("$ifNull", by)
        };
        let by = if q.keys.is_empty() { fallback(q.by) } else {
            q.keys.iter().enumerate().fold(Doc::new(), |keys, (i, name)| keys.doc(&format!("k{i}"), fallback(name)))
        };
        let group = Doc::new().doc("_id", by).doc("n", Doc::new().whole("$sum", 1));
        let group = q.sums.iter().enumerate().fold(group, |group, (i, name)| group.doc(&format!("s{i}"), Doc::new().text("$sum", &path(name))));
        let group = q.extrema.iter().enumerate().fold(group, |group, (i, (name, how))| {
            let op = match how {
                Extremum::Lowest => "$min",
                Extremum::Highest => "$max",
                Extremum::Average => unreachable!("MongoDB averages use the exact application calculation"),
            };
            group.doc(&format!("e{i}"), Doc::new().doc(op, fallback(name)))
        });
        let group = group.doc("first", Doc::new().text("$min", "$_id"));
        let steps = [Doc::new().doc("$match", tests), Doc::new().doc("$group", group), Doc::new().doc("$sort", Doc::new().whole("first", 1))];
        return Doc::new().text("aggregate", name).docs("pipeline", steps).doc("cursor", Doc::new()).truth("allowDiskUse", true);
    }
    let ask = Doc::new().text("find", name).doc("filter", tests);
    let one = |ask: Doc| ask.whole("limit", 1).truth("singleBatch", true);
    if q.what == What::Any {
        return one(ask.doc("projection", Doc::new().whole("_id", 0).doc("n", Doc::new().whole("$literal", 1))));
    }
    let sort = q.sort.map_or(Doc::new(), |(by, down)| Doc::new().whole(field(by), if down { -1 } else { 1 }));
    let sort = if q.sort.is_some_and(|(by, _)| by == "id") { sort } else { sort.whole("_id", 1) };
    let ask = if by_id(q) { ask } else { ask.doc("sort", sort) };
    let ask = match q.most {
        Most::All => ask.whole("batchSize", PIECE),
        Most::One => one(ask),
        Most::Given => put(ask, "limit", filter.next()).whole("batchSize", PIECE),
    };
    if q.skip { put(ask, "skip", filter.next()) } else { ask }
}

/// A question without its values, for who watches the server.
pub(crate) fn words(q: &Question) -> String {
    if !q.reads() {
        return name_of(q);
    }
    let open: Vec<Value> = (0..places(q)).map(|_| Value::Text("?".into())).collect();
    let mut bytes = Vec::new();
    reading(q, &open).end(&mut bytes);
    Cell::of(&bytes).json().to_string()
}

/// How many values a question needs.
fn places(q: &Question) -> usize {
    fn of(test: &Test) -> usize {
        match test {
            Test::And(a, b) | Test::Or(a, b) => of(a) + of(b),
            Test::Not(a) => of(a),
            Test::Compare(_, a, b, _) => [a, b].iter().filter(|s| matches!(s, Side::Given)).count(),
            Test::Is(_) => 0,
            Test::LoggedIn => 2,
        }
    }
    q.tests.iter().map(of).sum::<usize>() + usize::from(q.most == Most::Given) + usize::from(q.skip)
}

/// What does `What::Update` and the other changes, but not `What::Add`.
fn changing(q: &Question, values: &[Value]) -> Doc {
    let remove = |from: &str, which: Doc, most: i64| {
        Doc::new().text("delete", from).docs("deletes", [Doc::new().doc("q", which).whole("limit", most)])
    };
    let the_id = || put(Doc::new(), "_id", &values[0]);
    match q.what {
        What::Update => {
            let new = Doc::new().doc("$set", columns(Doc::new(), q.table, &values[1..]));
            update(q.table.name, Doc::new().doc("q", the_id()).doc("u", new))
        }
        What::Remove => remove(q.table.name, the_id(), 1),
        What::UpdateAll => {
            let (new, rest) = values.split_at(q.set.len());
            let new = q.set.iter().zip(new).fold(Doc::new(), |doc, (name, value)| {
                let column = q.table.columns.iter().find(|c| c.name == *name);
                one_column(doc, column.expect("the list has this field"), value)
            });
            let which = Filter(rest.iter()).all(q.tests);
            let operation = if q.scale { "$mul" } else { "$set" };
            update(q.table.name, Doc::new().doc("q", which).doc("u", Doc::new().doc(operation, new)).truth("multi", true))
        }
        What::RemoveAll => remove(q.table.name, Filter(values.iter()).all(q.tests), 0),
        What::LogIn => {
            let names = ["_id", "list", "user", "until"];
            let login = names.iter().zip(values).fold(Doc::new(), |doc, (name, value)| put(doc, name, value));
            Doc::new().text("insert", LOGINS).docs("documents", [login])
        }
        What::LogOut => remove(LOGINS, the_id(), 1),
        What::CleanLogins => remove(LOGINS, Doc::new().doc("until", put(Doc::new(), "$lte", &values[0])), 0),
        What::Items | What::Count | What::Any | What::Groups | What::Add => unreachable!("these give something back"),
    }
}

fn update(list: &str, change: Doc) -> Doc {
    Doc::new().text("update", list).docs("updates", [change])
}

/// Changes the document of a list, and makes it when it is not there.
fn upsert(into: &str, list: &str, change: Doc) -> Doc {
    update(into, Doc::new().doc("q", Doc::new().text("_id", list)).doc("u", change).truth("upsert", true))
}

/// It is stored on most servers before we hear that it worked.
fn safely(doc: Doc) -> Doc {
    doc.doc("writeConcern", Doc::new().text("w", "majority"))
}

/// Only for ids. What is stored with one later takes it along to the other servers.
fn quickly(doc: Doc) -> Doc {
    doc.doc("writeConcern", Doc::new().whole("w", 1))
}

// ----------------------------------------------------------------------
// Connections
// ----------------------------------------------------------------------

impl Connection {
    /// Finds the server that does the work: the others only have a copy.
    pub fn open(address: &Address) -> Done<Connection> {
        let until = Instant::now() + REACH;
        let mut hosts = vec![(address.host.clone(), address.port)];
        hosts.extend(address.others.iter().cloned());
        if address.behind_dns {
            hosts = elsewhere(|| crate::srv::servers(&address.host))
                .map_err(|e| Trouble { text: format!("DNS does not say where it is: {e}"), again: true, waited: false })?;
        }
        let mut problem = Trouble { text: "none of its servers does the work now".into(), again: true, waited: false };
        let mut tried = Vec::new();
        while !hosts.is_empty() {
            let host = hosts.remove(0);
            if tried.contains(&host) {
                continue;
            }
            // One that does not answer leaves time for the others.
            let left = until.saturating_duration_since(Instant::now());
            let mine = Instant::now() + if hosts.is_empty() { left } else { left / 2 };
            match Connection::reach(address, &host, mine) {
                Ok(Reached::Works(connection)) => return Ok(*connection),
                Ok(Reached::Copy(next)) => hosts.splice(0..0, next).for_each(drop),
                Err(trouble) if trouble.again => problem = trouble,
                Err(trouble) => return Err(trouble),
            }
            tried.push(host);
        }
        Err(problem)
    }

    fn reach(address: &Address, (host, port): &(String, u16), until: Instant) -> Done<Reached> {
        let line = elsewhere(|| {
            let line = Line::open(host, *port, until)?;
            if address.safety == Safety::Off {
                return Ok(line);
            }
            let trust = trusted(&[], address.safety == Safety::Checked).map_err(io::Error::other)?;
            line.safe(host, trust).map_err(|e| match e.kind() {
                io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted => {
                    io::Error::other("it does not speak TLS, so others could read along. On a network that you trust, add tls=false to its address")
                }
                _ => e,
            })
        });
        let mut c = Connection {
            line: line.map_err(not_open)?,
            out: Vec::new(),
            owed: 0,
            number: 0,
            database: address.database.clone(),
            shared: shared(address),
            session: login::random(),
            unit: 0,
            turn: None,
            list_turn: None,
            steps: Vec::new(),
            done: 0,
            saves: Vec::new(),
            ids: HashMap::new(),
            ends: false,
            broken: false,
        };
        let us = Doc::new()
            .doc("driver", Doc::new().text("name", "Marteko").text("version", env!("CARGO_PKG_VERSION")))
            .doc("os", Doc::new().text("type", std::env::consts::OS));
        let mut hello = Doc::new().whole("hello", 1).doc("client", us);
        if !address.user.is_empty() {
            hello = hello.text("saslSupportedMechs", &format!("{}.{}", address.login_at, address.user));
        }
        let hello = c.call_in("admin", hello)?;
        let text = |name: &str| find(&hello, name).and_then(Cell::text);
        if text("setName").is_none() && text("msg") != Some("isdbgrid") {
            // Nobody told it yet, or it is alone.
            return Err("it must be a replica set, also with one server, or it cannot store things together. Start it with `mongod --replSet rs0`, and run `rs.initiate()` in it once".to_string().into());
        }
        if find(&hello, "maxWireVersion").and_then(Cell::whole).unwrap_or(0) < 13 {
            return Err("it is too old: Marteko needs MongoDB 5 or newer".to_string().into());
        }
        if find(&hello, "isWritablePrimary").and_then(Cell::whole) != Some(1) {
            let mut others: Vec<&str> = text("primary").into_iter().collect();
            if let Some(hosts) = find(&hello, "hosts").and_then(Cell::doc) {
                each(hosts, |_, host| others.extend(host.text()));
            }
            let split = |host: &str| {
                let (name, port) = host.rsplit_once(':')?;
                Some((name.trim_matches(['[', ']']).to_string(), port.parse().ok()?))
            };
            return Ok(Reached::Copy(others.into_iter().filter_map(split).collect()));
        }
        if !address.user.is_empty() {
            let mut newer = false;
            if let Some(ways) = find(&hello, "saslSupportedMechs").and_then(Cell::doc) {
                each(ways, |_, way| newer |= way.text() == Some("SCRAM-SHA-256"));
            }
            c.enter(address, newer)?;
        }
        Ok(Reached::Works(Box::new(c)))
    }

    /// Says who we are.
    fn enter(&mut self, address: &Address, newer: bool) -> Done<()> {
        let other = || Trouble::from("it wants another way to log in".to_string());
        let (hash, way, password) = if newer {
            (Hash::Sha256, "SCRAM-SHA-256", address.password.clone())
        } else {
            (Hash::Sha1, "SCRAM-SHA-1", md5(format!("{}:mongo:{}", address.user, address.password).as_bytes()))
        };
        let mut scram = Scram::new(hash, &address.user);
        let start = Doc::new()
            .whole("saslStart", 1)
            .text("mechanism", way)
            .bytes("payload", 0, scram.first().as_bytes())
            .doc("options", Doc::new().truth("skipEmptyExchange", true));
        let mut said = self.call_in(&address.login_at, start)?;
        loop {
            let payload = find(&said, "payload").and_then(Cell::bytes).ok_or_else(other)?;
            let answer = if scram.right {
                String::new()
            } else if payload.starts_with(b"v=") {
                if !scram.check(payload) {
                    return Err("the server does not know our password itself".to_string().into());
                }
                String::new()
            } else {
                scram.second(&password, payload).ok_or_else(other)?
            };
            if find(&said, "done").and_then(Cell::whole) == Some(1) {
                return if scram.right { Ok(()) } else { Err(other()) };
            }
            let talk = find(&said, "conversationId").and_then(Cell::whole).unwrap_or(1);
            let next = Doc::new().whole("saslContinue", 1).short("conversationId", talk as i32).bytes("payload", 0, answer.as_bytes());
            said = self.call_in(&address.login_at, next)?;
        }
    }

    /// Can the next one use it?
    pub fn is_good(&self) -> bool {
        !self.broken && self.turn.is_none() && self.owed == 0
    }

    /// After a while without work: is the server still there?
    pub fn is_open(&mut self) -> bool {
        self.line.is_open()
    }

    // ------------------------------------------------------------------
    // Messages
    // ------------------------------------------------------------------

    /// Adds a message to what is sent next. `items`: whole documents, for `insert`.
    fn say(&mut self, database: &str, what: Doc, items: &[u8]) {
        self.number = self.number.wrapping_add(1);
        let start = self.out.len();
        for n in [0, self.number, 0, MESSAGE, 0] {
            self.out.extend(n.to_le_bytes());
        }
        self.out.push(0);
        what.text("$db", database).end(&mut self.out);
        if !items.is_empty() {
            const NAME: &[u8] = b"documents\0";
            self.out.push(1);
            self.out.extend(((4 + NAME.len() + items.len()) as i32).to_le_bytes());
            self.out.extend(NAME);
            self.out.extend(items);
        }
        let length = (self.out.len() - start) as i32;
        self.out[start..start + 4].copy_from_slice(&length.to_le_bytes());
        self.owed += 1;
    }

    /// The same, in the unit.
    fn say_in_unit(&mut self, database: &str, what: Doc, items: &[u8], first: bool) {
        let mut what = in_unit(what, &self.session, self.unit);
        if first {
            what = what.truth("startTransaction", true).doc("readConcern", Doc::new().text("level", "snapshot"));
        }
        self.say(database, what, items);
    }

    /// Sends everything, and waits for every answer. Gives the last one, or the first thing
    /// that went wrong.
    fn exchange(&mut self) -> Result<Vec<u8>, Wrong> {
        let owed = std::mem::take(&mut self.owed);
        if self.broken {
            self.out.clear();
            return Err((0, Trouble { text: "the connection is gone".into(), again: true, waited: false }));
        }
        // Also when someone else says that we must stop.
        self.broken = true;
        self.line.stream.wire().until = Instant::now() + PATIENCE;
        let ends = std::mem::take(&mut self.ends);
        let (last, wrong) = self.talk(owed, ends).map_err(|e| (0, lost(&e)))?;
        self.line.clear(KEEP_SPACE);
        // The next connection goes to the server that does the work then.
        self.broken = wrong.as_ref().is_some_and(|(code, _)| moves(*code));
        wrong.map_or(Ok(last), Err)
    }

    /// `ends`: the last two answers are about the end of a unit.
    fn talk(&mut self, owed: usize, ends: bool) -> io::Result<(Vec<u8>, Option<Wrong>)> {
        let sent = self.line.stream.send(&self.out);
        self.out.clear();
        self.out.shrink_to(KEEP_SPACE);
        sent?;
        let (mut last, mut wrong) = (Vec::new(), None);
        for left in (0..owed).rev() {
            let length = i32::from_le_bytes(*self.line.next(4)?.first_chunk().expect("4 bytes"));
            let length = usize::try_from(length).ok().filter(|l| (26..=64 << 20).contains(l)).ok_or_else(|| strange("a length"))?;
            // Who answers what, the kind of message, what is in it, and that it is one document.
            let message = self.line.next(length - 4)?;
            if message[8..12] != MESSAGE.to_le_bytes() || message[16] != 0 {
                return Err(strange("a message"));
            }
            last.clear();
            last.extend(&message[17..]);
            each(&last, |_, _| {}).ok_or_else(|| strange("a document"))?;
            if wrong.is_none() {
                wrong = said(&last);
                if ends && left == 1 && wrong.is_none() {
                    (self.turn, self.list_turn) = (None, None);
                } else if ends && left == 0 {
                    // It happened, so not again.
                    wrong = wrong.map(|(code, trouble)| (code, trouble.text.into()));
                }
            }
        }
        Ok((last, wrong))
    }

    fn call_in(&mut self, database: &str, what: Doc) -> Done<Vec<u8>> {
        self.say(database, what, &[]);
        self.exchange().map_err(|(_, trouble)| trouble)
    }

    /// Something that is not a part of a unit.
    fn call(&mut self, what: Doc, items: &[u8]) -> Done<Vec<u8>> {
        let database = self.database.clone();
        self.say(&database, what, items);
        self.exchange().map_err(|(_, trouble)| trouble)
    }

    /// The same, when this can go wrong.
    fn call_unless(&mut self, what: Doc, fine: i64) -> Done<()> {
        let database = self.database.clone();
        self.say(&database, what, &[]);
        match self.exchange() {
            Err((code, trouble)) if code != fine => Err(trouble),
            _ => Ok(()),
        }
    }

    /// Reads the rest of what was found, after the first piece.
    fn pieces(&mut self, first: Vec<u8>, from: &str) -> Done<Vec<Vec<u8>>> {
        let mut all = vec![first];
        loop {
            let last = all.last().expect("there is one");
            let more = find(last, "cursor").and_then(Cell::doc).and_then(|c| find(c, "id")).and_then(Cell::whole);
            let Some(more) = more.filter(|id| *id != 0) else {
                return Ok(all);
            };
            let ask = Doc::new().whole("getMore", more).text("collection", from).whole("batchSize", PIECE);
            let database = self.database.clone();
            if self.turn.is_some() {
                self.say_in_unit(&database, ask, &[], false);
            } else {
                self.say(&database, ask, &[]);
            }
            all.push(self.exchange().map_err(|(_, trouble)| trouble)?);
        }
    }

    // ------------------------------------------------------------------
    // Units
    // ------------------------------------------------------------------

    /// Does every step that was not done yet. `end`: then everything is stored. Gives what the
    /// last step read.
    fn settle(&mut self, end: bool) -> Done<Vec<Vec<u8>>> {
        let mut tried = 0;
        loop {
            match self.go(end) {
                // The others of this server wait, so this was another copy of it.
                Err(trouble) if trouble.waited && self.is_alone() && tried < MAX_ALONE => {
                    self.forget();
                    tried += 1;
                    let [part] = login::random();
                    sleep(Duration::from_micros(200 + 4 * u64::from(part) * u64::from(tried)));
                }
                done => return done,
            }
        }
    }

    fn is_alone(&self) -> bool {
        !self.broken && self.turn.as_ref().is_some_and(|t| t.alone)
    }

    fn go(&mut self, end: bool) -> Done<Vec<Vec<u8>>> {
        let database = self.database.clone();
        let mut found = Vec::new();
        while self.done < self.steps.len() {
            let at = self.done;
            // Also when it goes wrong: then there is something to undo.
            self.done += 1;
            let items = std::mem::take(&mut self.steps[at].items);
            self.say_in_unit(&database, self.steps[at].what.clone(), &items, at == 0);
            self.steps[at].items = items;
            let Some(from) = self.steps[at].reads else { continue };
            let first = self.exchange().map_err(|(_, trouble)| trouble)?;
            found = self.pieces(first, from)?;
            let sees = in_short(&found);
            if self.steps[at].saw.replace(sees).is_some_and(|saw| saw != sees) {
                let text = "someone else changed the same at the same time".into();
                return Err(Trouble { text, again: true, waited: false });
            }
        }
        if end {
            self.return_ids(&database);
        }
        if end && !self.steps.is_empty() {
            // Commit once with majority durability. Sending a w:1 commit first and then
            // repeating it with majority adds a network round trip to every unit.
            self.say_in_unit("admin", safely(Doc::new().whole("commitTransaction", 1)), &[], false);
            self.ends = true;
        }
        if self.owed > 0 {
            self.exchange().map_err(|(_, trouble)| trouble)?;
        }
        Ok(found)
    }

    /// Nothing of this try counts.
    fn forget(&mut self) {
        self.out.clear();
        self.owed = 0;
        if self.done > 0 && !self.broken {
            self.say_in_unit("admin", Doc::new().whole("abortTransaction", 1), &[], false);
            // Mostly the server did this already, and says so.
            let _ = self.exchange();
        }
        self.lose();
        self.unit += 1;
    }

    /// When the connection is gone, another one has to say that this unit stops.
    fn lose(&mut self) {
        if std::mem::take(&mut self.done) > 0 && self.broken {
            lock(&self.shared.lost).push((self.session, self.unit));
        }
    }

    fn stop_lost(&mut self) -> Done<()> {
        let lost = std::mem::take(&mut *lock(&self.shared.lost));
        for (session, unit) in &lost {
            self.say("admin", in_unit(Doc::new().whole("abortTransaction", 1), session, *unit), &[]);
            let said = self.exchange();
            if self.broken {
                return said.map(drop).map_err(|(_, trouble)| trouble);
            }
        }
        Ok(())
    }

    /// Nobody else can look in this list and change something at the same time.
    fn take_list(&mut self, list: &'static str) {
        if !self.steps.iter().any(|s| s.turn == Some(list)) {
            // Waiting is faster than being refused. With a second list, two could wait for
            // each other.
            if self.list_turn.is_none() && !self.is_alone() {
                let turns = lock(&self.shared.lists).entry(list).or_default().clone();
                self.list_turn = Some(turns.take(true));
                // So it sees what the others did meanwhile.
                if self.done > 0 {
                    self.forget();
                }
            }
            let what = upsert(TURNS, list, Doc::new().doc("$inc", Doc::new().whole("turn", 1)));
            self.steps.push(Step { turn: Some(list), ..Step::new(what) });
        }
    }

    /// A change in a list. It can wait until there is more to send.
    fn change_step(&mut self, step: Step, list: &'static str, needs_turn: bool) -> Done<()> {
        if needs_turn {
            self.take_list(list);
        }
        let start = self.saves.last().copied().unwrap_or(0).max(self.done);
        let together = match self.steps.get_mut(start..).and_then(<[Step]>::last_mut) {
            Some(last) if step.list.is_some() && last.list == step.list => {
                last.items.extend(&step.items);
                last.items.len()
            }
            _ => {
                self.steps.push(step);
                0
            }
        };
        if together >= MAX_TOGETHER || self.steps.len() - self.done >= MAX_OWED { self.settle(false).map(drop) } else { Ok(()) }
    }

    pub fn begin(&mut self, alone: bool) -> Done<()> {
        let turn = self.shared.turns.take(alone);
        self.stop_lost()?;
        self.turn = Some(turn);
        self.unit += 1;
        Ok(())
    }

    pub fn begin_setup(&mut self) -> Done<()> {
        self.begin(true)
    }

    /// The unit is over.
    fn leave(&mut self) {
        self.steps.clear();
        self.saves.clear();
        self.ids.clear();
        self.done = 0;
        (self.turn, self.list_turn) = (None, None);
    }

    pub fn commit(&mut self) -> Done<()> {
        self.settle(true).map_err(|trouble| self.last_time(trouble))?;
        self.leave();
        Ok(())
    }

    /// When the connection is gone, nobody knows whether it was stored. So not again.
    fn last_time(&self, trouble: Trouble) -> Trouble {
        Trouble { again: trouble.again && !self.broken, ..trouble }
    }

    pub fn rollback(&mut self) -> Done<()> {
        self.forget();
        self.leave();
        Ok(())
    }

    pub fn save(&mut self, _: usize) -> Done<()> {
        self.saves.push(self.steps.len());
        Ok(())
    }

    pub fn release(&mut self, _: usize) -> Done<()> {
        self.saves.pop();
        Ok(())
    }

    /// Everything starts again, without the last steps.
    pub fn undo(&mut self, _: usize) -> Done<()> {
        let keep = self.saves.pop().unwrap_or(0);
        if self.done > keep {
            self.forget();
        }
        self.steps.truncate(keep);
        Ok(())
    }

    /// Outside a unit, nothing waits.
    pub fn finish(&mut self) -> Done<()> {
        Ok(())
    }

    /// A change outside a unit, in a list where units look for something.
    fn in_own_unit<T>(&mut self, work: impl FnOnce(&mut Connection) -> Done<T>) -> Done<T> {
        self.begin(true)?;
        let done = work(self).and_then(|done| self.commit().map(|()| done));
        if done.is_err() {
            self.rollback()?;
        }
        done
    }

    // ------------------------------------------------------------------
    // Questions
    // ------------------------------------------------------------------

    pub fn ask(&mut self, q: &'static Question, values: &[Value], mut row: impl FnMut(&Row)) -> Done<()> {
        let what = reading(q, values);
        let from = if matches!(q.tests, [Test::LoggedIn]) { LOGINS } else { q.table.name };
        let found = if self.turn.is_some() {
            if !by_id(q) {
                self.take_list(q.table.name);
            }
            self.steps.push(Step { reads: Some(from), ..Step::new(what) });
            self.settle(false)?
        } else {
            let first = self.call(what, &[])?;
            self.pieces(first, from)?
        };
        let table = (q.what == What::Items).then_some(q.table);
        for piece in &found {
            let done = if q.what == What::Groups { groups(piece, &mut row) } else { rows(piece, table, &mut row) };
            done.ok_or_else(|| lost(&strange("an item")))?;
        }
        Ok(())
    }

    pub fn match_rows(
        &mut self,
        first: &'static Table,
        steps: &[MatchStep],
        mut row: impl FnMut(&Row),
    ) -> Done<bool> {
        let mut pipeline = vec![Doc::new().doc("$project", Doc::new().whole("_id", 0).text("m0", "$$ROOT"))];
        let mut order = Doc::new().whole("m0._id", 1);
        for (i, step) in steps.iter().enumerate() {
            let alias = format!("m{}", i + 1);
            let key = format!("$m{}.{}", step.earlier, field(step.earlier_field));
            let key = Doc::new().list("$ifNull", Doc::new().text("0", &key).whole("1", 0));
            pipeline.push(Doc::new().doc("$set", Doc::new().doc("joinKey", key)));
            if step.field != "id" {
                // Stored required numbers decode missing and null as zero.
                // An array of lookup keys keeps the foreign field indexable.
                let zero = Doc::new().list("$eq", Doc::new().text("0", "$joinKey").whole("1", 0));
                let lookup_keys = Doc::new().list("$cond", Doc::new().doc("0", zero)
                    .list("1", Doc::new().whole("0", 0).nothing("1"))
                    .text("2", "$joinKey"));
                pipeline.push(Doc::new().doc("$set", Doc::new().doc("joinKey", lookup_keys)));
            }
            let lookup = Doc::new().text("from", step.table.name)
                .text("localField", "joinKey").text("foreignField", field(step.field)).text("as", &alias);
            pipeline.push(Doc::new().doc("$lookup", lookup));
            let unwind = Doc::new().text("path", &format!("${alias}"))
                .truth("preserveNullAndEmptyArrays", step.optional);
            pipeline.push(Doc::new().doc("$unwind", unwind));
            order = order.whole(&format!("{alias}._id"), 1);
        }
        pipeline.push(Doc::new().doc("$sort", order));
        let command = Doc::new().text("aggregate", first.name)
            .docs("pipeline", pipeline).doc("cursor", Doc::new()).truth("allowDiskUse", true);
        let pieces = if self.turn.is_some() {
            for table in std::iter::once(first).chain(steps.iter().map(|step| step.table)) {
                self.take_list(table.name);
            }
            self.steps.push(Step { reads: Some(first.name), ..Step::new(command) });
            self.settle(false)?
        } else {
            let first_piece = self.call(command, &[])?;
            self.pieces(first_piece, first.name)?
        };
        for piece in pieces {
            let items = items(&piece).ok_or_else(|| lost(&strange("a match")))?;
            for item in items {
                let mut cells = Vec::new();
                for (i, table) in std::iter::once(first).chain(steps.iter().map(|s| s.table)).enumerate() {
                    let doc = find(item, &format!("m{i}")).and_then(Cell::doc);
                    cells.push(doc.and_then(|doc| find(doc, "_id")));
                    cells.extend(table.columns.iter().map(|column| {
                        doc.and_then(|doc| find(doc, column.name)
                            .or_else(|| (column.kind == ColumnKind::List && !column.optional).then_some(Cell::NO_ITEMS)))
                    }));
                }
                row(&Row(&cells));
            }
        }
        Ok(true)
    }

    /// A number that no item of this list had before. It does not wait for other units.
    fn new_id(&mut self, list: &'static str) -> Done<i64> {
        let mut ids = self.ids.get(list).copied().unwrap_or_default();
        if ids.next == ids.end {
            // The more it stores, the more it takes at once.
            let size = ids.took.clamp(1, MAX_IDS);
            let numbers = self.shared.numbers.clone();
            let next = numbers.take(list, size, |size| self.take_ids(list, size))?;
            ids = Ids { next, end: next + size, took: ids.took + size };
        }
        ids.next += 1;
        if self.turn.is_some() {
            self.ids.insert(list, ids);
        }
        Ok(ids.next - 1)
    }

    /// What it did not need is for the next one, unless someone took more already.
    fn return_ids(&mut self, database: &str) {
        for (list, Ids { next, end, .. }) in std::mem::take(&mut self.ids) {
            if next < end {
                let same = Doc::new().text("_id", list).whole("last", end - 1);
                let back = Doc::new().doc("q", same).doc("u", Doc::new().doc("$set", Doc::new().whole("last", next - 1)));
                self.say(database, quickly(update(IDS, back)), &[]);
            }
        }
    }

    /// Gives the last one of them.
    fn take_ids(&mut self, list: &str, size: i64) -> Done<i64> {
        let ask = Doc::new()
            .text("findAndModify", IDS)
            .doc("query", Doc::new().text("_id", list))
            .doc("update", Doc::new().doc("$inc", Doc::new().whole("last", size)))
            .truth("new", true)
            .truth("upsert", true);
        let said = self.call(quickly(ask), &[])?;
        let last = find(&said, "value").and_then(Cell::doc).and_then(|v| find(v, "last")).and_then(Cell::whole);
        last.ok_or_else(|| lost(&strange("a number")))
    }

    /// A new item as a step, with its id, and whether the program chose that.
    fn new_item(&mut self, q: &'static Question, values: &[Value]) -> Done<(Step, i64, bool)> {
        let list = q.table.name;
        let (id, own) = match values[0] {
            Value::Whole(id) => {
                // The ones that we give come after it.
                let most = upsert(IDS, list, Doc::new().doc("$max", Doc::new().whole("last", id)));
                self.call(quickly(most), &[])?;
                self.ids.remove(list);
                (id, true)
            }
            _ => (self.new_id(list)?, false),
        };
        let mut step = Step { list: Some(list), ..Step::new(Doc::new().text("insert", list)) };
        columns(Doc::new().whole("_id", id), q.table, &values[1..]).end(&mut step.items);
        Ok((step, id, own))
    }

    pub fn add(&mut self, q: &'static Question, values: &[Value]) -> Done<i64> {
        if self.turn.is_none() && q.table.searched {
            return self.in_own_unit(|c| c.add(q, values));
        }
        let (step, id, own) = self.new_item(q, values)?;
        if self.turn.is_none() {
            self.call(safely(step.what), &step.items)?;
            return Ok(id);
        }
        self.change_step(step, q.table.name, q.table.searched)?;
        // Maybe there is one with that id.
        if own {
            self.settle(false)?;
        }
        Ok(id)
    }

    /// See `Link::add_last`.
    pub fn add_last(&mut self, q: &'static Question, values: &[Value]) -> Done<i64> {
        let (step, id, _) = self.new_item(q, values)?;
        if self.steps.is_empty() {
            // An insert cannot change a document a query already found. Share the list turn
            // with other inserts, while query-based changes still take it exclusively.
            if q.table.searched && self.list_turn.is_none() {
                let turns = lock(&self.shared.lists).entry(q.table.name).or_default().clone();
                self.list_turn = Some(turns.take(false));
            }
            self.turn = None;
            self.call(safely(step.what), &step.items).map_err(|trouble| self.last_time(trouble))?;
            self.leave();
            return Ok(id);
        }
        self.change_step(step, q.table.name, q.table.searched)?;
        self.commit()?;
        Ok(id)
    }

    /// See `Link::change`.
    pub fn change(&mut self, q: &'static Question, values: &[Value]) -> Done<()> {
        let many = matches!(q.what, What::UpdateAll | What::RemoveAll);
        let in_list = many || matches!(q.what, What::Update | What::Remove);
        // It looks in the list, and then it must be stored as a whole.
        let looks = many && !by_id(q);
        if self.turn.is_some() {
            let step = Step::new(changing(q, values));
            let needs_turn = q.table.searched && changes_search(q);
            if in_list {
                return self.change_step(step, q.table.name, needs_turn);
            }
            self.steps.push(step);
            return Ok(());
        }
        if looks || (in_list && q.table.searched) {
            return self.in_own_unit(|c| c.change(q, values));
        }
        self.call(safely(changing(q, values)), &[]).map(drop)
    }

    /// One final change needs its Mongo transaction, but not the wider list turn. The
    /// compiler only uses this when the whole unit is one database change.
    pub fn change_last(&mut self, q: &'static Question, values: &[Value]) -> Done<bool> {
        let single = self.turn.as_ref().is_some_and(|turn| !turn.alone)
            && self.steps.is_empty()
            && self.done == 0
            && self.owed == 0
            && self.list_turn.is_none();
        if !single {
            return Ok(false);
        }
        self.steps.push(Step::new(changing(q, values)));
        self.commit().map(|()| true)
    }

    // ------------------------------------------------------------------
    // Lists that fit the types: what `tables.rs` does for the others
    // ------------------------------------------------------------------

    /// Makes every list fit. MongoDB cannot do most of this in a unit, so first it looks
    /// whether everything is possible. Doing this twice is fine: another copy of this
    /// server can start at the same time.
    pub fn prepare(&mut self, all: &[Table]) -> Done<()> {
        let mut fills = Vec::new();
        for table in all {
            let known = self.first(FIELDS, Doc::new().text("_id", table.name))?;
            let some = self.first(table.name, Doc::new())?.is_some();
            fills.push(match known {
                Some(known) if some => self.look(table, &known)?,
                // Whatever is in there, we do not know what it means.
                None if some => {
                    return Err(format!("there is a collection `{}` already, and Marteko did not make it; give the list another name", table.name).into());
                }
                _ => Vec::new(),
            });
        }
        for name in [LOGINS, FIELDS, IDS, TURNS].into_iter().chain(all.iter().map(|t| t.name)) {
            self.call_unless(Doc::new().text("create", name), EXISTS)?;
        }
        self.make_index(LOGINS, "marteko:logins:until", Doc::new().whole("until", 1))?;
        for (table, fills) in all.iter().zip(fills) {
            for (without, value) in fills {
                let change = Doc::new().doc("q", without).doc("u", Doc::new().doc("$set", value)).truth("multi", true);
                self.call(safely(update(table.name, change)), &[])?;
            }
            self.fit_indexes(table)?;
        }
        Ok(())
    }

    /// What has to change in the items that are there: which ones, and what they get.
    fn look(&mut self, table: &Table, known: &[u8]) -> Done<Vec<(Doc, Doc)>> {
        let list = table.name;
        let there = fields_of(known, list)?;
        same_kinds(table, &there)?;
        let mut fills = Vec::new();
        for new in table.columns.iter().filter(|c| !c.optional) {
            let name = new.name;
            let old = there.iter().find(|f| f.name == name);
            let without = match old {
                Some(old) if old.optional => Doc::new().nothing(name),
                // What was stored without it, and not a Decimal that is not a number.
                Some(old) if !old.gone => continue,
                _ => Doc::new().doc(name, Doc::new().truth("$exists", false)),
            };
            if let Some(value) = empty(new) {
                fills.push((without, value));
            } else if self.first(list, without)?.is_some() {
                return Err(match old {
                    Some(old) if !old.gone => format!("`{name}` is not optional any more, and something in `{list}` has no value for it"),
                    _ => format!("`{name}` is new, and what is in `{list}` already has no value for it; make it `optional`"),
                }
                .into());
            }
        }
        Ok(fills)
    }

    /// The first document that fits.
    pub fn first(&mut self, list: &str, filter: Doc) -> Done<Option<Vec<u8>>> {
        let ask = Doc::new().text("find", list).doc("filter", filter).whole("limit", 1).truth("singleBatch", true);
        let said = self.call(ask, &[])?;
        Ok(items(&said).and_then(|all| all.first().map(|doc| doc.to_vec())))
    }

    /// Remembers what the fields are, after `prepare`. Gives back whether the list is new.
    pub fn fit(&mut self, table: &Table) -> Done<bool> {
        let list = table.name;
        // Another copy of this server does not do this at the same time.
        self.take_list(FIELDS);
        let ask = Doc::new().text("find", FIELDS).doc("filter", Doc::new().text("_id", list)).whole("limit", 1);
        self.steps.push(Step { reads: Some(FIELDS), ..Step::new(ask) });
        let found = self.settle(false)?;
        let known = items(&found[0]).and_then(|all| all.first().map(|doc| doc.to_vec()));
        let there = known.as_deref().map_or(Ok(Vec::new()), |known| fields_of(known, list))?;
        let gone: Vec<&Known> = there.iter().filter(|f| table.columns.iter().all(|c| c.name != f.name)).collect();
        let now = remembered(table, &gone);
        self.steps.push(Step::new(upsert(FIELDS, list, Doc::new().doc("$set", Doc::new().docs("fields", now)))));
        Ok(known.is_none())
    }

    fn fit_indexes(&mut self, table: &Table) -> Done<()> {
        let said = self.call(Doc::new().text("listIndexes", table.name).doc("cursor", Doc::new()), &[])?;
        let names = items(&said).unwrap_or_default().into_iter().filter_map(|index| find(index, "name")?.text());
        let old: Vec<String> = names.filter(|n| n.starts_with("marteko:")).map(String::from).collect();
        let wanted: Vec<String> = table.indexes.iter().map(|fields| index_name(table.name, fields)).collect();
        for index in old.iter().filter(|i| !wanted.contains(i)) {
            self.call_unless(Doc::new().text("dropIndexes", table.name).text("index", index), NO_INDEX)?;
        }
        for (index, fields) in wanted.iter().zip(table.indexes).filter(|(i, _)| !old.contains(i)) {
            // With the id, so the newest of one kind are next to each other.
            let keys = fields.iter().filter(|f| **f != "id").fold(Doc::new(), |keys, f| keys.whole(f, 1));
            self.make_index(table.name, index, keys.whole("_id", 1))?;
        }
        Ok(())
    }

    fn make_index(&mut self, list: &str, name: &str, keys: Doc) -> Done<()> {
        let index = Doc::new().doc("key", keys).text("name", name);
        self.call(Doc::new().text("createIndexes", list).docs("indexes", [index]), &[]).map(drop)
    }

}

#[cfg(test)]
impl Connection {
    pub fn drop_database(&mut self) {
        self.call(Doc::new().whole("dropDatabase", 1), &[]).unwrap();
    }

    pub fn insert_one(&mut self, list: &str, doc: Doc) {
        self.call(Doc::new().text("insert", list).docs("documents", [doc]), &[]).unwrap();
    }

    pub fn older_user(&mut self, who: &Address) {
        let user = Doc::new().text("createUser", &who.user).text("pwd", &who.password);
        let role = Doc::new().text("role", "readWrite").text("db", &who.database);
        let ways = Doc::new().text("0", "SCRAM-SHA-1");
        self.call(user.docs("roles", [role]).list("mechanisms", ways), &[]).unwrap();
    }

    pub fn remove_user(&mut self, who: &Address) {
        self.call(Doc::new().text("dropUser", &who.user), &[]).unwrap();
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.broken = true;
        self.lose();
    }
}

#[cfg(test)]
mod computed_update_tests {
    use super::*;

    const PRICE: Column = Column { name: "price", kind: ColumnKind::Decimal, optional: false };
    static PRICES: Table = Table { name: "prices", columns: &[PRICE], indexes: &[], searched: false, start: None };
    const FILTER: &[Test] = &[Test::Compare(Compare::Is, Side::Field("price"), Side::Given, ColumnKind::Decimal)];
    const SCALE: Question = Question { tests: FILTER, set: &["price"], scale: true, ..Question::new(What::UpdateAll, &PRICES) };
    const CHECK: Question = Question { what: What::Any, ..SCALE };

    #[test]
    fn computed_update_uses_mul_and_check_rejects_unsafe_values() {
        let update = changing(&SCALE, &[Value::Real(2.0), Value::Real(1.0)]);
        let mut bytes = Vec::new();
        update.end(&mut bytes);
        let update = Cell::of(&bytes).json().to_string();
        assert!(update.contains("$mul"), "{update}");
        assert!(!update.contains("$set"), "{update}");

        let check = words(&CHECK);
        assert!(check.contains("$isNumber"), "{check}");
        assert!(check.contains("$abs"), "{check}");
        assert!(check.contains("$or"), "{check}");
    }
}

enum Reached {
    Works(Box<Connection>),
    /// It only has a copy. These can know more.
    Copy(Vec<(String, u16)>),
}

fn in_unit(what: Doc, session: &[u8; 16], unit: i64) -> Doc {
    what.doc("lsid", Doc::new().bytes("id", 4, session)).whole("txnNumber", unit).truth("autocommit", false)
}

// ----------------------------------------------------------------------
// What comes back
// ----------------------------------------------------------------------

/// The items in an answer.
fn items(said: &[u8]) -> Option<Vec<&[u8]>> {
    let cursor = find(said, "cursor")?.doc()?;
    find(cursor, "firstBatch").or_else(|| find(cursor, "nextBatch"))?.docs()
}

fn in_short(pieces: &[Vec<u8>]) -> u64 {
    let mut hash = DefaultHasher::new();
    pieces.iter().filter_map(|piece| items(piece)).flatten().for_each(|item| hash.write(item));
    hash.finish()
}

/// Gives every item to `on`. Without a table, they have one number each.
/// The rows of `What::Groups`: they are in the order that we asked.
fn groups(piece: &[u8], on: &mut impl FnMut(&Row)) -> Option<()> {
    for group in items(piece)? {
        let mut cells = Vec::new();
        let mut valid = true;
        each(group, |name, cell| {
            if name == "_id" && let Some(keys) = cell.doc() {
                valid &= each(keys, |_, key| cells.push(Some(key))).is_some();
            } else {
                cells.push(Some(cell));
            }
        })?;
        if !valid { return None; }
        on(&Row(&cells));
    }
    Some(())
}

fn rows(piece: &[u8], table: Option<&Table>, on: &mut impl FnMut(&Row)) -> Option<()> {
    let columns = table.map_or(&[][..], |t| t.columns);
    let mut cells = Vec::new();
    for item in items(piece)? {
        cells.clear();
        // An older copy of the program stores items without a new list.
        let missing = |c: &Column| (c.kind == ColumnKind::List && !c.optional).then_some(Cell::NO_ITEMS);
        cells.extend([None].into_iter().chain(columns.iter().map(missing)));
        let mut next = 0;
        each(item, |name, cell| {
            // They are mostly in the same order.
            let is = |at: &usize| if *at == 0 { table.is_none() || name == "_id" } else { columns.get(at - 1).is_some_and(|c| c.name == name) };
            if let Some(at) = Some(next).filter(is).or_else(|| (0..=columns.len()).find(is)) {
                cells[at] = Some(cell);
                next = at + 1;
            }
        })?;
        on(&Row(&cells));
    }
    Some(())
}

pub struct Row<'a>(&'a [Option<Cell<'a>>]);

impl Row<'_> {
    fn cell(&self, i: usize) -> Option<Cell<'_>> {
        self.0[i].filter(|cell| !cell.is_null())
    }

    pub fn is_null(&self, i: usize) -> bool {
        self.cell(i).is_none()
    }

    pub fn whole(&self, i: usize) -> i64 {
        self.cell(i).and_then(Cell::whole).unwrap_or(0)
    }

    pub fn real(&self, i: usize) -> f64 {
        self.cell(i).and_then(Cell::real).unwrap_or(0.0)
    }

    /// A list or another type gives its JSON.
    pub fn text(&self, i: usize) -> Cow<'_, str> {
        match self.cell(i) {
            Some(cell) if cell.doc().is_some() => cell.json().to_string().into(),
            Some(cell) => cell.text().unwrap_or_default().into(),
            None => "".into(),
        }
    }
}

// ----------------------------------------------------------------------
// What `marteko:fields` remembers
// ----------------------------------------------------------------------

struct Known {
    name: String,
    kind: String,
    optional: bool,
    /// The program did not have it, the last time. So what was stored then is without it.
    gone: bool,
}

fn fields_of(known: &[u8], list: &str) -> Done<Vec<Known>> {
    let one = |field: &[u8]| {
        let text = |name: &str| find(field, name)?.text().map(String::from);
        let yes = |name: &str| find(field, name).and_then(Cell::whole) == Some(1);
        Some(Known { name: text("name")?, kind: text("kind")?, optional: yes("optional"), gone: yes("gone") })
    };
    let all = find(known, "fields").and_then(Cell::docs).and_then(|all| all.into_iter().map(one).collect());
    all.ok_or_else(|| format!("what `{FIELDS}` says about `{list}` is not right").into())
}

fn remembered(table: &Table, gone: &[&Known]) -> Vec<Doc> {
    let one = |name: &str, kind: &str, optional: bool, gone: bool| {
        Doc::new().text("name", name).text("kind", kind).truth("optional", optional).truth("gone", gone)
    };
    let now = table.columns.iter().map(|c| one(c.name, c.kind.word(), c.optional, false));
    now.chain(gone.iter().map(|f| one(&f.name, &f.kind, f.optional, true))).collect()
}

fn same_kinds(table: &Table, there: &[Known]) -> Done<()> {
    let other = |c: &&Column| there.iter().any(|f| f.name == c.name && f.kind != c.kind.word());
    table.columns.iter().find(other).map_or(Ok(()), |c| {
        let (field, list) = (c.name, table.name);
        Err(format!("`{field}` in `{list}` was stored as another type; give the field a new name, or remove the collection to start again").into())
    })
}

/// What an item gets that was stored before the field was there.
fn empty(column: &Column) -> Option<Doc> {
    let (doc, name) = (Doc::new(), column.name);
    Some(match column.kind {
        ColumnKind::Whole => doc.whole(name, 0),
        ColumnKind::Decimal => doc.real(name, 0.0),
        ColumnKind::Boolean => doc.truth(name, false),
        // No password fits an empty one.
        ColumnKind::Text | ColumnKind::Password => doc.text(name, ""),
        ColumnKind::List => doc.list(name, Doc::new()),
        ColumnKind::Type => return None,
    })
}
