//! Postgres: its own protocol, version 3, over a connection of `wire.rs`.
//!
//! The server reads each question once per connection, and then only gets the values. What
//! nobody has to wait for (the start of a unit, a change) goes along with the next question.
//! So an answer goes back and forth only a few times, also when it changes a lot.

use std::borrow::Cow;
use std::io;
use std::time::{Duration, Instant};

use aws_lc_rs::{digest, hmac, pbkdf2};

use crate::link::{Done, Trouble};
use crate::login;
use crate::md5::md5;
use crate::place::{Address, Safety};
use crate::question::{ColumnKind, Question, Value};
use crate::sql::Dialect;
use crate::wire::{Line, base64, elsewhere, trusted};

/// How long it may take to reach the server.
const REACH: Duration = Duration::from_secs(15);
/// How long one question may take.
const PATIENCE: Duration = Duration::from_secs(30);
/// How much memory a connection keeps.
const KEEP_SPACE: usize = 64 * 1024;
/// So many changes do not wait for the next question.
const MAX_OWED: usize = 100;
const MAX_WAITING: usize = 64 * 1024;

/// Every unit has this one, shared or alone. A `LOCK` does not look at the data yet, so
/// whoever waited sees what the others did.
pub(crate) const TURNS: &str = "blast:turns";

pub(crate) struct Connection {
    line: Line,
    /// What was not sent yet.
    out: Vec<u8>,
    /// What the server knows: where the question is, with an own id or not, and its number.
    ready: Vec<(*const Question, bool, usize)>,
    /// So many of those are sure. The others were not answered yet.
    sure: usize,
    next: usize,
    /// How many answers come before the next one.
    owed: usize,
    /// It is in the middle of something, or closed: it cannot be used any more.
    broken: bool,
    cells: Vec<(usize, i32)>,
}

// SAFETY: the pointers are only compared.
unsafe impl Send for Connection {}

/// One message from the server.
struct Message<'a> {
    kind: u8,
    body: &'a [u8],
}

fn strange(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the server says something that is not Postgres: {what}"))
}

/// The server did not answer, or not well.
fn lost(e: &io::Error) -> Trouble {
    let late = matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock);
    let text = if late { "it takes too long".into() } else { format!("the connection is gone: {e}") };
    // What takes too long once will do that again.
    Trouble { text, again: !late }
}

/// What is in an `E`: the code, and a text for people.
fn said(body: &[u8]) -> (String, String) {
    let (mut code, mut text, mut more) = (String::new(), String::new(), String::new());
    for part in body.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        let value = String::from_utf8_lossy(&part[1..]).into_owned();
        match part[0] {
            b'C' => code = value,
            b'M' => text = value,
            b'D' => more = format!(" ({value})"),
            _ => {}
        }
    }
    (code, text + &more)
}

fn trouble(body: &[u8]) -> Trouble {
    let (code, text) = said(body);
    // Two units at the same items, or the server stops.
    let again = matches!(code.as_str(), "40001" | "40P01" | "57P01" | "57P02" | "57P03");
    Trouble { text, again }
}

/// Reads one message. What it gives is gone when the next one is read.
fn hear(line: &mut Line) -> io::Result<Message<'_>> {
    let head = line.next(5)?;
    let kind = head[0];
    let length = i32::from_be_bytes([head[1], head[2], head[3], head[4]]);
    let length = usize::try_from(length).ok().and_then(|l| l.checked_sub(4)).ok_or_else(|| strange("a length"))?;
    Ok(Message { kind, body: line.next(length)? })
}

/// Adds a message. `fill` writes what is in it.
fn message(out: &mut Vec<u8>, kind: u8, fill: impl FnOnce(&mut Vec<u8>)) {
    out.push(kind);
    let start = out.len();
    out.extend([0; 4]);
    fill(out);
    let length = (out.len() - start) as i32;
    out[start..start + 4].copy_from_slice(&length.to_be_bytes());
}

fn text(out: &mut Vec<u8>, text: &str) {
    out.extend(text.as_bytes());
    out.push(0);
}

fn count(out: &mut Vec<u8>, n: usize) {
    out.extend((n as u16).to_be_bytes());
}

impl Connection {
    pub fn open(address: &Address) -> Done<Connection> {
        let until = Instant::now() + REACH;
        let line = elsewhere(|| {
            let mut line = Line::open(&address.host, address.port, until)?;
            if address.safety == Safety::Off {
                return Ok(line);
            }
            // "Can we talk in private?"
            line.stream.send(&[0, 0, 0, 8, 4, 210, 22, 47])?;
            if line.next(1)? != b"S" {
                return Err(io::Error::other(
                    "it cannot keep secret what we say to each other. On a network that you trust, add sslmode=disable to its address",
                ));
            }
            if !line.there().is_empty() {
                return Err(strange("too much"));
            }
            let trust = trusted(&["postgresql"], address.safety == Safety::Checked).map_err(io::Error::other)?;
            line.safe(&address.host, trust)
        });
        let problem = |e: io::Error| match e.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Trouble { text: "it does not answer".into(), again: true },
            // This will not be better next time.
            io::ErrorKind::Other | io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput => e.to_string().into(),
            _ => Trouble { text: e.to_string(), again: true },
        };
        let mut connection = Connection {
            line: line.map_err(problem)?,
            out: Vec::new(),
            ready: Vec::new(),
            sure: 0,
            next: 0,
            owed: 0,
            broken: false,
            cells: Vec::new(),
        };
        connection.enter(address).map_err(problem)?;
        Ok(connection)
    }

    fn send(&mut self) -> io::Result<()> {
        let sent = self.line.stream.send(&self.out);
        self.out.clear();
        if self.out.capacity() > KEEP_SPACE {
            self.out = Vec::new();
        }
        sent
    }

    /// Says who we are.
    fn enter(&mut self, address: &Address) -> io::Result<()> {
        let no = |what: &str| io::Error::other(what.to_string());
        for part in [&address.user, &address.password, &address.database] {
            if part.contains('\0') {
                return Err(no("its address has a sign that is not text"));
            }
        }
        message(&mut self.out, 0, |out| {
            out.extend([0, 3, 0, 0]);
            let parts = [
                ("user", address.user.as_str()),
                ("database", &address.database),
                ("client_encoding", "UTF8"),
                ("application_name", "BLAST"),
            ];
            for (name, value) in parts {
                text(out, name);
                text(out, value);
            }
            out.push(0);
        });
        // The first message has no kind.
        self.out.remove(0);
        self.send()?;
        let mut proof: Option<Scram> = None;
        loop {
            let Message { kind, body } = hear(&mut self.line)?;
            match kind {
                b'E' => {
                    let trouble = trouble(body);
                    // It starts or stops just now.
                    let kind = if trouble.again { io::ErrorKind::ConnectionRefused } else { io::ErrorKind::Other };
                    return Err(io::Error::new(kind, trouble.text));
                }
                b'Z' => return Ok(()),
                b'R' => {}
                // What it is called, how it can be stopped, and news.
                _ => continue,
            }
            let (how, rest) = body.split_first_chunk::<4>().ok_or_else(|| strange("a login"))?;
            let answer = match i32::from_be_bytes(*how) {
                0 => {
                    if proof.as_ref().is_some_and(|p| !p.right) {
                        return Err(strange("a login without proof"));
                    }
                    continue;
                }
                3 => format!("{}\0", address.password).into_bytes(),
                5 => {
                    let first = md5(format!("{}{}", address.password, address.user).as_bytes());
                    format!("md5{}\0", md5(&[first.as_bytes(), rest].concat())).into_bytes()
                }
                10 if rest.split(|b| *b == 0).any(|name| name == b"SCRAM-SHA-256") => {
                    let scram = proof.insert(Scram::new());
                    let first = scram.first();
                    let mut out = b"SCRAM-SHA-256\0".to_vec();
                    out.extend((first.len() as i32).to_be_bytes());
                    out.extend(first.as_bytes());
                    out
                }
                11 => {
                    let scram = proof.as_mut().ok_or_else(|| strange("a login"))?;
                    scram.second(&address.password, rest).ok_or_else(|| strange("a login"))?.into_bytes()
                }
                12 => {
                    let scram = proof.as_mut().ok_or_else(|| strange("a login"))?;
                    // Someone who does not know the password cannot say this.
                    if !scram.check(rest) {
                        return Err(no("the server does not know our password itself"));
                    }
                    continue;
                }
                _ => return Err(no("it wants another way to log in than with a password")),
            };
            message(&mut self.out, b'p', |out| out.extend(answer));
            self.send()?;
        }
    }

    /// Can the next one use it?
    pub fn is_good(&self) -> bool {
        !self.broken && self.owed == 0 && self.out.is_empty()
    }

    /// After a while without work: is the server still there?
    pub fn is_open(&mut self) -> bool {
        self.line.is_open()
    }

    /// Adds a question to what is sent next.
    fn add_question(&mut self, q: &'static Question, own_id: bool, values: &[Value]) -> Done<()> {
        for value in values {
            if let Value::Text(text) = value
                && text.contains('\0')
            {
                return Err("Postgres cannot keep a text with the sign 0 in it".to_string().into());
            }
        }
        let known = self.ready.iter().find(|(k, own, _)| std::ptr::eq(*k, q) && *own == own_id);
        let name = match known {
            Some((_, _, number)) => format!("b{number}"),
            None => {
                let words = Dialect::Postgres.words(q, own_id);
                self.next += 1;
                let name = format!("b{}", self.next);
                self.ready.push((q, own_id, self.next));
                message(&mut self.out, b'P', |out| {
                    text(out, &name);
                    text(out, &words.text);
                    count(out, words.kinds.len());
                    for kind in &words.kinds {
                        let kind: i32 = match kind {
                            ColumnKind::Whole => 20,
                            ColumnKind::Decimal => 701,
                            ColumnKind::Boolean => 16,
                            _ => 25,
                        };
                        out.extend(kind.to_be_bytes());
                    }
                });
                name
            }
        };
        message(&mut self.out, b'B', |out| {
            out.push(0);
            text(out, &name);
            // Everything goes there and comes back as bytes, not as text.
            count(out, 1);
            count(out, 1);
            count(out, values.len());
            for value in values {
                let mut add = |bytes: &[u8]| {
                    out.extend((bytes.len() as i32).to_be_bytes());
                    out.extend(bytes);
                };
                match value {
                    Value::Whole(n) => add(&n.to_be_bytes()),
                    Value::Real(n) if !n.is_nan() => add(&n.to_be_bytes()),
                    Value::Boolean(b) => add(&[u8::from(*b)]),
                    Value::Text(text) => add(text.as_bytes()),
                    Value::Null | Value::Real(_) => out.extend((-1i32).to_be_bytes()),
                }
            }
            count(out, 1);
            count(out, 1);
        });
        message(&mut self.out, b'E', |out| out.extend([0; 5]));
        message(&mut self.out, b'S', |_| {});
        self.owed += 1;
        Ok(())
    }

    /// Adds fixed SQL to what is sent next.
    fn add_sql(&mut self, sql: &str) {
        message(&mut self.out, b'Q', |out| text(out, sql));
        self.owed += 1;
    }

    /// Sends everything, and waits for every answer. `row` gets the rows of the last one.
    fn settle(&mut self, mut row: impl FnMut(&Row)) -> Done<()> {
        if self.owed == 0 {
            return Ok(());
        }
        if self.broken {
            return Err(Trouble { text: "the connection is gone".into(), again: true });
        }
        // Also when `row` panics, or someone else says that we must stop.
        self.broken = true;
        self.line.stream.wire().until = Instant::now() + PATIENCE;
        let first = self.talk(&mut row).map_err(|e| lost(&e))?;
        self.owed = 0;
        self.broken = false;
        self.line.clear(KEEP_SPACE);
        match first {
            None => {
                self.sure = self.ready.len();
                Ok(())
            }
            Some(trouble) => {
                // Who knows which of these it read.
                self.ready.truncate(self.sure);
                Err(trouble)
            }
        }
    }

    /// Gives the first thing that went wrong.
    fn talk(&mut self, row: &mut impl FnMut(&Row)) -> io::Result<Option<Trouble>> {
        self.send()?;
        let mut first = None;
        let mut left = self.owed;
        while left > 0 {
            let Message { kind, body } = hear(&mut self.line)?;
            match kind {
                b'D' if left == 1 => {
                    cells(body, &mut self.cells).ok_or_else(|| strange("a row"))?;
                    row(&Row { bytes: body, cells: &self.cells });
                }
                b'E' => {
                    first.get_or_insert_with(|| trouble(body));
                }
                b'Z' => left -= 1,
                _ => {}
            }
        }
        Ok(first)
    }

    pub fn ask(&mut self, q: &'static Question, values: &[Value], row: impl FnMut(&Row)) -> Done<()> {
        self.add_question(q, true, values)?;
        self.settle(row)
    }

    pub fn add(&mut self, q: &'static Question, values: &[Value]) -> Done<i64> {
        let own_id = !matches!(values[0], Value::Null);
        self.add_question(q, own_id, values)?;
        let mut id = 0;
        self.settle(|row| id = row.whole(0))?;
        if own_id {
            // The ones that the database gives come after it.
            self.add_sql(&format!(
                "SELECT setval(s, {id}) FROM (SELECT pg_get_serial_sequence('\"{}\"', 'id')::regclass AS s) AS t WHERE {id} > coalesce(pg_sequence_last_value(s), 0)",
                q.table.name
            ));
            self.settle(|_| {})?;
        }
        Ok(id)
    }

    /// See `Link::change`.
    pub fn change(&mut self, q: &'static Question, values: &[Value]) -> Done<()> {
        self.add_question(q, true, values)?;
        if self.owed >= MAX_OWED || self.out.len() >= MAX_WAITING { self.settle(|_| {}) } else { Ok(()) }
    }

    pub fn run_once(&mut self, sql: &str, row: impl FnMut(&Row)) -> Done<()> {
        self.add_sql(sql);
        self.settle(row)
    }

    /// The server finds out itself when two units cannot both be right: then one of them
    /// starts again.
    pub fn begin(&mut self, alone: bool) -> Done<()> {
        let how = if alone { "EXCLUSIVE" } else { "ROW EXCLUSIVE" };
        self.add_sql(&format!("BEGIN ISOLATION LEVEL SERIALIZABLE; LOCK TABLE \"{TURNS}\" IN {how} MODE"));
        Ok(())
    }

    /// For `tables.rs`. The number only has to be the same in every program.
    pub fn begin_setup(&mut self) -> Done<()> {
        self.add_sql("BEGIN");
        self.add_sql("SELECT pg_advisory_xact_lock(4271830)");
        self.settle(|_| {})
    }

    /// When something went wrong before, this does not store anything, and says what it was.
    pub fn commit(&mut self) -> Done<()> {
        // Never again after this: nobody knows whether it was stored.
        self.add_sql("COMMIT");
        self.settle(|_| {}).map_err(|t| Trouble { again: t.again && !self.broken, ..t })
    }

    pub fn rollback(&mut self) -> Done<()> {
        // What went wrong before does not matter any more.
        self.add_sql("ROLLBACK");
        match self.settle(|_| {}) {
            Err(trouble) if self.broken => Err(trouble),
            _ => Ok(()),
        }
    }

    pub fn save(&mut self, _: usize) -> Done<()> {
        self.add_sql("SAVEPOINT unit");
        Ok(())
    }

    pub fn release(&mut self, _: usize) -> Done<()> {
        self.add_sql("RELEASE SAVEPOINT unit");
        Ok(())
    }

    pub fn undo(&mut self, _: usize) -> Done<()> {
        // First what went wrong before this.
        self.settle(|_| {})?;
        self.add_sql("ROLLBACK TO SAVEPOINT unit; RELEASE SAVEPOINT unit");
        Ok(())
    }

    /// Waits until everything is done.
    pub fn finish(&mut self) -> Done<()> {
        self.settle(|_| {})
    }
}

/// Where every value of a row is, and how long. -1: there is none.
fn cells(body: &[u8], out: &mut Vec<(usize, i32)>) -> Option<()> {
    out.clear();
    let mut at = 2;
    for _ in 0..u16::from_be_bytes(*body.first_chunk()?) {
        let length = i32::from_be_bytes(*body.get(at..)?.first_chunk()?);
        at += 4;
        out.push((at, length));
        at += usize::try_from(length).unwrap_or(0);
    }
    (at <= body.len()).then_some(())
}

pub struct Row<'a> {
    bytes: &'a [u8],
    cells: &'a [(usize, i32)],
}

impl Row<'_> {
    fn cell(&self, i: usize) -> Option<&[u8]> {
        let (at, length) = *self.cells.get(i)?;
        Some(&self.bytes[at..at + usize::try_from(length).ok()?])
    }

    pub fn is_null(&self, i: usize) -> bool {
        self.cell(i).is_none()
    }

    pub fn whole(&self, i: usize) -> i64 {
        match self.cell(i).unwrap_or_default() {
            [b] => i64::from(*b),
            &[a, b, c, d] => i32::from_be_bytes([a, b, c, d]).into(),
            bytes => bytes.try_into().map_or(0, i64::from_be_bytes),
        }
    }

    pub fn real(&self, i: usize) -> f64 {
        self.cell(i).and_then(|b| b.try_into().ok()).map_or(0.0, f64::from_be_bytes)
    }

    pub fn text(&self, i: usize) -> Cow<'_, str> {
        String::from_utf8_lossy(self.cell(i).unwrap_or_default())
    }
}

// ----------------------------------------------------------------------
// Logging in without sending the password (RFC 5802 and 7677)
// ----------------------------------------------------------------------

struct Scram {
    ours: String,
    /// What the server has to say at the end.
    expected: Vec<u8>,
    right: bool,
}

/// More work than this is not a password check any more.
const MAX_ROUNDS: u32 = 10_000_000;

impl Scram {
    fn new() -> Scram {
        Scram { ours: base64(&login::random::<18>()), expected: Vec::new(), right: false }
    }

    /// Postgres knows our name already.
    fn first(&self) -> String {
        format!("n,,n=,r={}", self.ours)
    }

    fn second(&mut self, password: &str, challenge: &[u8]) -> Option<String> {
        let challenge = std::str::from_utf8(challenge).ok()?;
        let part = |name: &str| challenge.split(',').find_map(|p| p.strip_prefix(name));
        let (both, salt) = (part("r=")?, from_base64(part("s=")?)?);
        let rounds = part("i=")?.parse().ok().filter(|n| *n <= MAX_ROUNDS).and_then(std::num::NonZeroU32::new)?;
        if !both.starts_with(&self.ours) || both.len() == self.ours.len() {
            return None;
        }
        let mut salted = [0; 32];
        pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, rounds, &salt, password.as_bytes(), &mut salted);
        let sign = |key: &[u8], what: &[u8]| hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), what);
        let key = sign(&salted, b"Client Key");
        let stored = digest::digest(&digest::SHA256, key.as_ref());
        let end = format!("c=biws,r={both}");
        let all = format!("n=,r={},{challenge},{end}", self.ours);
        let signature = sign(stored.as_ref(), all.as_bytes());
        let proof: Vec<u8> = key.as_ref().iter().zip(signature.as_ref()).map(|(a, b)| a ^ b).collect();
        self.expected = sign(sign(&salted, b"Server Key").as_ref(), all.as_bytes()).as_ref().to_vec();
        Some(format!("{end},p={}", base64(&proof)))
    }

    fn check(&mut self, last: &[u8]) -> bool {
        let given = std::str::from_utf8(last).ok().and_then(|l| l.strip_prefix("v=")).and_then(from_base64);
        self.right = !self.expected.is_empty() && given.as_ref() == Some(&self.expected);
        self.right
    }
}

fn from_base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut bits, mut size) = (0u32, 0);
    for b in text.trim_end_matches('=').bytes() {
        let value = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        size += 6;
        if size >= 8 {
            size -= 8;
            out.push((bits >> size) as u8);
            bits &= (1 << size) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_in_without_the_password() {
        // The example of RFC 7677, which has a name in it. Postgres does not want one.
        let mut scram = Scram { ours: "rOprNGfwEbeRWgbNEkqO".into(), expected: Vec::new(), right: false };
        let challenge = "r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096";

        let answer = scram.second("pencil", challenge.as_bytes()).unwrap();

        assert!(answer.starts_with("c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,p="), "{answer}");
        assert!(!scram.check(b"v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4="));
        let right = format!("v={}", base64(&scram.expected));
        assert!(scram.check(right.as_bytes()));
        assert!(scram.second("pencil", b"r=other,s=W22Z,i=4096").is_none());
    }

    #[test]
    fn bytes_as_text() {
        for bytes in [&b""[..], b"a", b"ab", b"abc", &[0, 255, 7, 9]] {
            assert_eq!(from_base64(&base64(bytes)).unwrap(), bytes);
        }
        assert_eq!(from_base64("a*"), None);
    }

    #[test]
    fn rows() {
        let mut body = vec![0, 4];
        for cell in [Some(&5i32.to_be_bytes()[..]), None, Some(&[1]), Some("é".as_bytes())] {
            body.extend(cell.map_or(-1, |c| c.len() as i32).to_be_bytes());
            body.extend(cell.unwrap_or_default());
        }
        let mut found = Vec::new();
        cells(&body, &mut found).unwrap();

        let row = Row { bytes: &body, cells: &found };

        assert_eq!((row.whole(0), row.is_null(1), row.whole(2), row.text(3)), (5, true, 1, "é".into()));
        assert!(cells(&body[..body.len() - 1], &mut found).is_none());
    }
}
