//! MartekoDB on another computer, for an app: `prd = marteko "https://shopdata.example.com"`.
//! See `wire.rs` for what they say to each other.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant};

use marteko::json;

use crate::azure::{Identity, Token};
use crate::client::{Ask, Problem};
use crate::http::decode;
use crate::link::{Done, PATIENCE, REACH, Trouble};
use crate::login::random;
use crate::place::is_home;
use crate::question::{MatchStep, Question, Table, Value};
use crate::turns::{Turn, Turns};

use super::query::{Look, Query};
use super::record::{Reader, number, text};
use super::view::View;
use super::{lock, wire};

/// The most that one question can give.
const MOST: usize = 256 << 20;
/// So many ids can a unit take at once, when it stores a lot.
const MAX_IDS: i64 = 1000;
/// When nobody heard whether a unit was stored, it asks that so often.
const ASKS: u32 = 5;

pub(crate) struct Server {
    /// Without a `/` at the end.
    address: String,
    login: Login,
    /// What the server calls itself: another number after every start.
    number: AtomicU64,
    /// The units of this app wait for each other when they did not get through together.
    turns: Arc<Turns>,
}

enum Login {
    Key(String),
    /// Azure knows who this app is. The app registration of the database, and the last token.
    Azure(Box<Identity>, String, Mutex<Option<Token>>),
}

fn strange() -> Trouble {
    "the server says something that is not MartekoDB".to_string().into()
}

impl Server {
    /// `https://shopdata.example.com?app=...`, or `https://key:mko_...@shopdata.example.com`.
    /// Never says what is in it: there can be a key in it.
    pub fn new(address: &str) -> Result<Server, String> {
        const HOW: &str = "its address is not right: it looks like https://shopdata.example.com";
        let (start, rest) = address.trim().split_once("://").ok_or(HOW)?;
        let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
        let option = |name: &str| query.split('&').find_map(|pair| pair.split_once('=').filter(|(n, _)| *n == name)).map(|(_, value)| value);
        let (login, place) = rest.rsplit_once('@').map_or((None, rest), |(login, place)| (Some(login), place));
        let place = place.trim_end_matches('/');
        let server = place.split('/').next().unwrap_or_default();
        let host = match server.strip_prefix('[') {
            Some(v6) => v6.split(']').next().unwrap_or_default(),
            None => server.split(':').next().unwrap_or_default(),
        };
        match start {
            _ if host.is_empty() => return Err(HOW.into()),
            "https" => {}
            "http" if is_home(host) || option("tls") == Some("off") => {}
            "http" => return Err("its address must start with https://, or everyone on the way can read along. In a network of your own, you can put ?tls=off behind it".into()),
            _ => return Err(HOW.into()),
        }
        let key = login.map(|l| l.split_once(':').map_or(l, |(_, key)| key)).and_then(|k| decode(k, false)).filter(|k| !k.is_empty());
        let login = match (key, option("app")) {
            (Some(key), _) => Login::Key(key),
            (None, Some(app)) => Login::Azure(Box::new(Identity::new()), format!("api://{}", app.trim_start_matches("api://")), Mutex::default()),
            (None, None) => {
                return Err("its address does not say who this app is. In Azure: put ?app= behind it, with the id of the app registration of the database. Elsewhere: put a key in it, like https://key:mko_...@shopdata.example.com".into());
            }
        };
        Ok(Server { address: format!("{start}://{place}"), login, number: AtomicU64::new(0), turns: Arc::default() })
    }

    /// Where it is, for a message.
    pub fn place(&self) -> &str {
        &self.address
    }

    fn token(&self, again: bool) -> Done<Cow<'_, str>> {
        let (identity, app, last) = match &self.login {
            Login::Key(key) => return Ok(key.into()),
            Login::Azure(identity, app, last) => (identity, app, last),
        };
        if let Some(token) = &*lock(last)
            && !again
            && token.until > Instant::now() + Duration::from_secs(60)
        {
            return Ok(token.text.clone().into());
        }
        let token = identity.token(app).map_err(|text| Trouble { text, again: true, waited: false })?;
        let text = token.text.clone();
        *lock(last) = Some(token);
        Ok(text.into())
    }

    /// `Err(None)`: nobody knows whether it arrived.
    fn ask(&self, path: &str, body: &[u8]) -> Result<Vec<u8>, Option<Trouble>> {
        let url = format!("{}{path}", self.address);
        let mut again = false;
        loop {
            let token = format!("Bearer {}", self.token(again)?);
            let ask = Ask {
                method: "POST",
                url: &url,
                headers: vec![("Authorization", &token)],
                body: Some((wire::KIND, body)),
                until: Instant::now() + PATIENCE,
                patience: REACH,
                redirects: 0,
                most: MOST,
                far: true,
            };
            let came = match ask.run() {
                Ok(came) => came,
                Err(Problem::Network(_)) => return Err(None),
                Err(Problem::TooMuch) => return Err(Some("the answer is larger than 256 MB: ask for less, with `take`".to_string().into())),
                Err(problem) => return Err(Some(problem.to_string().into())),
            };
            if came.status == 200 {
                return Ok(came.body);
            }
            // The token can be too old for the server.
            if came.status == 401 && !std::mem::replace(&mut again, true) && matches!(self.login, Login::Azure(..)) {
                continue;
            }
            let said = json::parse(&came.text()).ok().and_then(|j| j.get("error").as_str().map(String::from));
            // What is in front of the server says this, when the server is not there yet.
            let away = matches!(came.status, 502..=504) || (said.is_none() && came.status == 404);
            return Err(Some(Trouble {
                text: said.unwrap_or_else(|| format!("the server answers {}", came.status)),
                again: away || came.status == 409,
                waited: came.status == 409,
            }));
        }
    }

    /// For what can be asked twice.
    fn ask_safely(&self, path: &str, body: &[u8]) -> Done<Vec<u8>> {
        let gone = || Trouble { text: "it does not answer".into(), again: true, waited: false };
        let answer = match self.ask(path, body) {
            // The connection was closed, mostly because nobody used it for a while.
            Err(None) => self.ask(path, body),
            done => done,
        };
        answer.map_err(|trouble| trouble.unwrap_or_else(gone))
    }

    /// A copy of everything, piece by piece.
    pub fn backup(&self) -> impl Iterator<Item = Result<Vec<u8>, String>> {
        let (mut name, mut number, mut done) = (Vec::new(), 0u64, false);
        std::iter::from_fn(move || {
            if done {
                return None;
            }
            let question = if name.is_empty() { Vec::new() } else { [&name[..], &number.to_le_bytes()].concat() };
            let answer = patient(|| self.ask_safely(wire::BACKUP, &question));
            let piece = answer.and_then(|mut answer| {
                if answer.len() < 16 {
                    return Err(strange());
                }
                let piece = answer.split_off(16);
                name = answer;
                number += 1;
                Ok(piece)
            });
            done = !matches!(&piece, Ok(piece) if !piece.is_empty());
            match piece {
                Ok(piece) if piece.is_empty() => None,
                piece => Some(piece.map_err(|e| e.text)),
            }
        })
    }

    /// Says which lists this app has. Gives the new ones: they need their first items, and
    /// those are in `first` the next time.
    pub fn lists(&self, tables: &[Table], first: Option<&Connection>) -> Done<Vec<String>> {
        let mut body = Vec::new();
        wire::write_looks(&mut body, &Look::all(tables));
        body.push(first.is_some().into());
        if let Some(first) = first {
            body.extend(wire::head(0, false, random(), 0, true));
            first.steps.iter().for_each(|s| s.write(&mut body));
        }
        let answer = self.ask_safely(wire::LISTS, &body)?;
        let mut r = Reader(&answer);
        self.read_number(&mut r).ok_or_else(strange)?;
        let new = match r.byte() {
            Some(0) => Some(Vec::new()),
            Some(1) => r.count().and_then(|count| (0..count).map(|_| r.text().map(String::from)).collect()),
            _ => None,
        };
        new.ok_or_else(strange)
    }

    fn read_number(&self, r: &mut Reader) -> Option<()> {
        self.number.store(u64::from_le_bytes(*r.bytes(8)?.first_chunk()?), Relaxed);
        Some(())
    }
}

/// The network can be away for a moment, and this takes long.
fn patient<T>(work: impl Fn() -> Done<T>) -> Done<T> {
    for wait in [1, 2, 4, 8] {
        match work() {
            Err(e) if e.again => std::thread::sleep(Duration::from_secs(wait)),
            done => return done,
        }
    }
    work()
}

/// A question of this program as bytes. It is always the same, so this happens once.
fn bytes_of(q: &'static Question) -> Arc<[u8]> {
    static KNOWN: LazyLock<RwLock<HashMap<usize, Arc<[u8]>>>> = LazyLock::new(RwLock::default);
    let key = std::ptr::from_ref(q) as usize;
    if let Some(bytes) = super::look(&KNOWN).get(&key) {
        return bytes.clone();
    }
    let mut bytes = Vec::new();
    Query::from(q).write(&mut bytes);
    let bytes: Arc<[u8]> = bytes.into();
    KNOWN.write().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, bytes.clone());
    bytes
}

/// Something that the unit did.
struct Step {
    kind: u8,
    /// The question, and the values.
    bytes: Vec<u8>,
    /// What it saw, in short.
    saw: Option<[u8; 8]>,
}

impl Step {
    fn new(kind: u8, q: &'static Question, values: &[Value]) -> Step {
        Step::with(kind, q, values.iter().map(View::given))
    }

    fn with<'a>(kind: u8, q: &'static Question, values: impl ExactSizeIterator<Item = View<'a>>) -> Step {
        let question = bytes_of(q);
        let mut bytes = Vec::with_capacity(question.len() + 64);
        number(&mut bytes, question.len() as u64);
        bytes.extend_from_slice(&question);
        wire::values(&mut bytes, values);
        Step { kind, bytes, saw: None }
    }

    fn write(&self, out: &mut Vec<u8>) {
        out.push(if self.saw.is_some() { wire::ASKED } else { self.kind });
        out.extend_from_slice(&self.bytes);
        out.extend(self.saw.iter().flatten());
    }
}

/// What this unit can still give: the next id, until `end`. And how many it took before.
#[derive(Clone, Copy, Default)]
struct Ids {
    next: i64,
    end: i64,
    took: i64,
}

pub(crate) struct Connection {
    server: Arc<Server>,
    /// `None`: there is no unit.
    turn: Option<Turn>,
    /// It only collects the first items of new lists.
    collects: bool,
    steps: Vec<Step>,
    /// How many steps there were when the units inside this one started.
    saves: Vec<usize>,
    ids: HashMap<&'static str, Ids>,
    /// The version of the database in which all of it was right.
    version: u64,
    /// What came back last, after the part that is always there.
    answer: Vec<u8>,
    at: usize,
}

impl Connection {
    pub fn new(server: &Arc<Server>) -> Connection {
        Connection {
            server: server.clone(),
            turn: None,
            collects: false,
            steps: Vec::new(),
            saves: Vec::new(),
            ids: HashMap::new(),
            version: 0,
            answer: Vec::new(),
            at: 0,
        }
    }

    /// For the first items: see [`Server::lists`].
    pub fn collecting(server: &Arc<Server>) -> Connection {
        Connection { collects: true, ..Connection::new(server) }
    }

    /// Sends every step, and this one. What comes back is in `answer`.
    fn send(&mut self, last: Option<&Step>, ends: bool) -> Done<()> {
        let name = random();
        let number = self.server.number.load(Relaxed);
        let body = |again: bool| {
            let mut body = wire::head(number, again, name, self.version, ends);
            self.steps.iter().chain(last).for_each(|s| s.write(&mut body));
            body
        };
        let mut answer = if ends { self.server.ask(wire::UNIT, &body(false)) } else { self.server.ask_safely(wire::UNIT, &body(false)).map_err(Some) };
        // The server knows the name of a unit that was stored, so it never happens twice.
        for tries in 0..ASKS {
            if !matches!(answer, Err(None)) {
                break;
            }
            sleep(Duration::from_millis(100) * tries * tries);
            answer = self.server.ask(wire::UNIT, &body(true));
        }
        let lost = || Trouble::from("the server does not answer, and nobody knows whether this was stored".to_string());
        self.answer = answer.map_err(|trouble| trouble.unwrap_or_else(lost))?;
        let mut r = Reader(&self.answer);
        self.server.read_number(&mut r).ok_or_else(strange)?;
        self.version = r.number().ok_or_else(strange)?;
        self.at = self.answer.len() - r.0.len();
        Ok(())
    }

    fn rest(&self) -> Reader<'_> {
        Reader(&self.answer[self.at..])
    }

    pub fn begin(&mut self, alone: bool) -> Done<()> {
        self.turn = Some(self.server.turns.take(alone));
        Ok(())
    }

    fn leave(&mut self) {
        self.steps.clear();
        self.saves.clear();
        self.ids.clear();
        self.version = 0;
        self.turn = None;
    }

    pub fn commit(&mut self) -> Done<()> {
        // What it only read was right, all at the same moment.
        if self.steps.iter().any(|s| s.kind != wire::ASK) {
            self.send(None, true)?;
        }
        self.leave();
        Ok(())
    }

    pub fn rollback(&mut self) -> Done<()> {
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

    pub fn undo(&mut self, _: usize) -> Done<()> {
        let keep = self.saves.pop().unwrap_or(0);
        self.steps.truncate(keep);
        Ok(())
    }

    pub fn finish(&mut self) -> Done<()> {
        Ok(())
    }

    /// The server makes the lists: see [`Server::lists`].
    pub fn begin_setup(&mut self) -> Done<()> {
        self.begin(true)
    }

    /// `client.rs` keeps the real connections.
    pub fn is_good(&self) -> bool {
        true
    }

    pub fn is_open(&self) -> bool {
        true
    }

    pub fn ask(&mut self, q: &'static Question, values: &[Value], mut row: impl FnMut(&Row)) -> Done<()> {
        let mut step = Step::new(wire::ASK, q, values);
        self.send(Some(&step), false)?;
        let mut r = self.rest();
        let saw = read_rows(&mut r, &mut row).ok_or_else(strange)?;
        if self.turn.is_some() {
            step.saw = Some(saw);
            self.steps.push(step);
        }
        self.answer = Vec::new();
        Ok(())
    }

    pub fn match_rows(
        &mut self,
        first: &Table,
        steps: &[MatchStep],
        mut row: impl FnMut(&Row),
    ) -> Done<bool> {
        let mut query = vec![wire::MATCH];
        let table = |out: &mut Vec<u8>, table: &Table| {
            text(out, table.name);
            number(out, table.columns.len() as u64);
            for column in table.columns {
                text(out, column.name);
            }
        };
        table(&mut query, first);
        number(&mut query, steps.len() as u64);
        for step in steps {
            table(&mut query, step.table);
            text(&mut query, step.field);
            number(&mut query, step.earlier as u64);
            text(&mut query, step.earlier_field);
            query.push(step.optional.into());
        }
        let mut bytes = Vec::new();
        number(&mut bytes, query.len() as u64);
        bytes.extend(query);
        number(&mut bytes, 0);
        let mut step = Step { kind: wire::ASK, bytes, saw: None };
        if let Err(error) = self.send(Some(&step), false) {
            // Older hosts do not recognize the match tag. An unavailable
            // index or an oversized result can also use the existing path.
            if !error.again && matches!(error.text.as_str(),
                "this is not a question" | "a match needs an index" | "the matched rows exceed 64 MB"
            ) {
                return Ok(false);
            }
            return Err(error);
        }
        let expected = 1 + first.columns.len() + steps.iter().map(|s| 1 + s.table.columns.len()).sum::<usize>();
        let mut r = self.rest();
        let mut valid = true;
        let saw = read_rows(&mut r, &mut |matched| {
            valid &= matched.0.len() == expected;
            if valid { row(matched); }
        }).filter(|_| valid && r.0.is_empty()).ok_or_else(strange)?;
        if self.turn.is_some() {
            step.saw = Some(saw);
            self.steps.push(step);
        }
        self.answer.clear();
        Ok(true)
    }

    fn new_id(&mut self, list: &'static str) -> Done<i64> {
        let mut ids = self.ids.get(list).copied().unwrap_or_default();
        if ids.next == ids.end {
            // The more it stores, the more it takes at once.
            let size = ids.took.clamp(1, MAX_IDS);
            let mut body = Vec::new();
            text(&mut body, list);
            number(&mut body, size as u64);
            let answer = self.server.ask_safely(wire::IDS, &body)?;
            let next = Reader(&answer).whole().ok_or_else(strange)?;
            ids = Ids { next, end: next + size, took: ids.took + size };
        }
        ids.next += 1;
        self.ids.insert(list, ids);
        Ok(ids.next - 1)
    }

    /// Stores an item and everything before it. The server gives it an id, if it has none.
    fn add_and_end(&mut self, q: &'static Question, values: &[Value]) -> Done<i64> {
        self.send(Some(&Step::new(wire::ADD, q, values)), true)?;
        match values[0] {
            Value::Whole(id) => Ok(id),
            _ => self.rest().whole().ok_or_else(strange),
        }
    }

    pub fn add(&mut self, q: &'static Question, values: &[Value]) -> Done<i64> {
        let chosen = if let Value::Whole(id) = values[0] { Some(id) } else { None };
        if self.collects {
            self.steps.push(Step::new(wire::ADD, q, values));
            return Ok(chosen.unwrap_or(0));
        }
        if self.turn.is_none() {
            return self.add_and_end(q, values);
        }
        if let Some(id) = chosen {
            self.steps.push(Step::new(wire::ADD, q, values));
            return Ok(id);
        }
        let id = self.new_id(q.table.name)?;
        let with_id = values.iter().enumerate().map(|(i, v)| if i == 0 { View::Whole(id) } else { View::given(v) });
        self.steps.push(Step::with(wire::ADD_GIVEN, q, with_id));
        Ok(id)
    }

    /// See `Link::add_last`.
    pub fn add_last(&mut self, q: &'static Question, values: &[Value]) -> Done<i64> {
        let id = self.add_and_end(q, values)?;
        self.leave();
        Ok(id)
    }

    pub fn change(&mut self, q: &'static Question, values: &[Value]) -> Done<()> {
        let step = Step::new(wire::CHANGE, q, values);
        if self.turn.is_none() {
            return self.send(Some(&step), true);
        }
        self.steps.push(step);
        Ok(())
    }
}

/// Others can use the thread meanwhile.
fn sleep(time: Duration) {
    #[cfg(windows)]
    crate::fibers::sleep(time);
    #[cfg(not(windows))]
    std::thread::sleep(time);
}

/// Gives what the server calls it, in short.
fn read_rows(r: &mut Reader, on: &mut dyn FnMut(&Row)) -> Option<[u8; 8]> {
    let saw = *r.bytes(8)?.first_chunk()?;
    let count = u32::from_le_bytes(*r.bytes(4)?.first_chunk()?);
    let mut row = Row(Vec::new());
    for _ in 0..count {
        row.0.clear();
        for _ in 0..r.count()? {
            row.0.push(r.cell()?);
        }
        on(&row);
    }
    Some(saw)
}

pub struct Row<'a>(Vec<View<'a>>);

impl Row<'_> {
    pub fn is_null(&self, i: usize) -> bool {
        matches!(self.0[i], View::Null)
    }

    pub fn whole(&self, i: usize) -> i64 {
        match self.0[i] {
            View::Whole(n) => n,
            View::Boolean(b) => b.into(),
            _ => 0,
        }
    }

    pub fn real(&self, i: usize) -> f64 {
        match self.0[i] {
            View::Real(n) => n,
            _ => 0.0,
        }
    }

    pub fn text(&self, i: usize) -> Cow<'_, str> {
        match self.0[i] {
            View::Text(text) => text.into(),
            _ => "".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let wrong = |address: &str| Server::new(address).err().unwrap_or_default();
        let key = Server::new("https://key:mko_a%2Fb@shop.example.com/data/?x=1").unwrap();
        assert!(key.address == "https://shop.example.com/data" && matches!(key.login, Login::Key(k) if k == "mko_a/b"));
        let azure = Server::new("https://shop.example.com?app=11").unwrap();
        assert!(azure.address == "https://shop.example.com" && matches!(azure.login, Login::Azure(_, app, _) if app == "api://11"));
        assert!(Server::new("http://key:x@localhost:8080").is_ok() && Server::new("http://x@[::1]:8080").is_ok());
        assert!(Server::new("http://key:x@data:8080?tls=off").is_ok());

        assert!(wrong("http://key:geheim@shop.example.com").contains("https://"));
        assert!(wrong("https://shop.example.com").contains("who this app is"));
        assert!(wrong("geheim").contains("looks like https://"));
        assert!(wrong("ftp://geheim@x").contains("looks like https://"));
        assert!(wrong("https://key:geheim@").contains("looks like https://"));
        assert!(!wrong("http://key:geheim@shop.example.com").contains("geheim"));
    }
}
