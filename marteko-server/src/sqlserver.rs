//! SQL Server and Azure SQL: their own protocol, TDS 7.4, over a connection of `wire.rs`.
//!
//! Every question is a call of `sp_executesql`, so the server remembers how to do it, and the
//! values are apart from the SQL. What nobody has to wait for (the start of a unit, a change)
//! goes along with the next question: one message can have many calls.

use std::borrow::Cow;
use std::io::{self, Read, Write};
use std::net::IpAddr;
use std::time::Instant;

use crate::link::{Done, KEEP_SPACE, MAX_OWED, MAX_WAIT, MAX_WAITING, PATIENCE, REACH, Trouble, lost, not_open};
use crate::place::{Address, Safety};
use crate::question::{ColumnKind, Question, Value};
use crate::sql::Dialect;
use crate::wire::{Line, Wire, elsewhere, trusted_old};

/// The kinds of messages.
const SQL: u8 = 1;
const CALLS: u8 = 3;
const LOGIN: u8 = 16;
const HELLO: u8 = 18;

/// A message goes in packets of at most this size, until the server wants another one.
const PACKET: usize = 4096;
/// The size that we ask for.
const BIG_PACKET: u32 = 8000;
/// A longer text is `NVARCHAR(MAX)`.
const LONG: usize = 4000;
/// Azure can send us to another computer.
const MAX_MOVES: usize = 5;

/// What every connection starts with. Any mistake ends the whole unit.
const START: &str = "SET NOCOUNT ON; SET XACT_ABORT ON; SET TRANSACTION ISOLATION LEVEL SERIALIZABLE";
/// Can a question see how everything was when it started? Then it waits for nobody.
const SNAPSHOT: &str = "SELECT 1 FROM sys.databases WHERE database_id = DB_ID() AND snapshot_isolation_state = 1";
/// When the unit is gone because of a mistake, nothing after it may happen.
const IN_UNIT: &str = "IF @@TRANCOUNT = 0 THROW 50000, 'the unit is gone', 1; ";

pub(crate) struct Connection {
    line: Line,
    /// Calls that were not sent yet.
    out: Vec<u8>,
    owed: usize,
    /// The last answer.
    heard: Vec<u8>,
    /// Questions as the server wants them.
    known: Vec<Known>,
    /// The size of a packet.
    packet: usize,
    /// The server gives every unit a number, and wants to hear it every time.
    unit: [u8; 8],
    turn: Turn,
    snapshot: bool,
    /// It is in the middle of something, or closed: it cannot be used any more.
    broken: bool,
    /// The next one cannot use it.
    odd: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Turn {
    /// There is no unit.
    None,
    /// Together with other units.
    Shared,
    Alone,
    /// One new item is a unit by itself. When it waits for another unit, it stops first, so
    /// that one never has to start again for this.
    Single,
}

struct Known {
    question: *const Question,
    own_id: bool,
    returns_id: bool,
    turn: Turn,
    sql: Vec<u8>,
    kinds: Vec<ColumnKind>,
}

// SAFETY: the pointers are only compared.
unsafe impl Send for Connection {}

fn strange(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("the server says something that is not SQL Server: {what}"))
}

/// The server writes text in pairs of bytes.
fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn narrow(bytes: &[u8]) -> String {
    let units = bytes.as_chunks::<2>().0.iter().map(|two| u16::from_le_bytes(*two));
    char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
}

/// A message in packets.
fn packets(kind: u8, body: &[u8], size: usize) -> Vec<u8> {
    let room = size - 8;
    let count = body.len().div_ceil(room).max(1);
    let mut out = Vec::with_capacity(body.len() + 8 * count);
    for i in 0..count {
        let part = &body[i * room..body.len().min((i + 1) * room)];
        let length = ((part.len() + 8) as u16).to_be_bytes();
        out.extend([kind, u8::from(i + 1 == count), length[0], length[1], 0, 0, (i + 1) as u8, 0]);
        out.extend(part);
    }
    out
}

/// Reads all packets of a message.
fn hear(line: &mut Line, into: &mut Vec<u8>) -> io::Result<()> {
    into.clear();
    loop {
        let head = line.next(8)?;
        let (last, length) = (head[1] & 1 != 0, u16::from_be_bytes([head[2], head[3]]));
        let length = usize::from(length).checked_sub(8).ok_or_else(|| strange("a length"))?;
        into.extend(line.next(length)?);
        if last {
            return Ok(());
        }
    }
}

/// Two units wait for each other, also for a turn: see `begin`.
fn waited(number: i32) -> bool {
    matches!(number, 1205 | 1222 | 50001)
}

/// Other things that are over soon.
fn again(number: i32) -> bool {
    matches!(
        number,
        // The table changed just now.
        3961
        // Azure moves the database, or is too busy.
        | 615 | 4221 | 10928 | 10929 | 40197 | 40501 | 40613 | 49918 | 49919 | 49920
        // The server stops.
        | 6005
    )
}

/// Not a mistake: a call started or ended a unit.
const UNIT_CHANGED: i32 = 266;

/// The handshake of TLS goes inside packets. After that, it is the other way around.
struct Packed<'a> {
    wire: &'a mut Wire,
    out: Vec<u8>,
    left: usize,
}

impl Read for Packed<'_> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        self.flush()?;
        while self.left == 0 {
            let mut head = [0; 8];
            self.wire.read_exact(&mut head)?;
            let length = usize::from(u16::from_be_bytes([head[2], head[3]]));
            self.left = length.checked_sub(8).filter(|_| head[0] == HELLO).ok_or_else(|| strange("a packet"))?;
        }
        let most = into.len().min(self.left);
        let count = self.wire.read(&mut into[..most])?;
        self.left -= count;
        Ok(count)
    }
}

impl Write for Packed<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.out.extend(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.out.is_empty() {
            return Ok(());
        }
        let all = packets(HELLO, &std::mem::take(&mut self.out), PACKET);
        self.wire.write_all(&all)
    }
}

/// Says hello. Gives back a connection that nobody can read along with, when that is asked.
fn reach(host: &str, port: u16, safety: Safety, until: Instant) -> io::Result<Line> {
    let mut line = Line::open(host, port, until)?;
    let private: u8 = if safety == Safety::Off { 2 } else { 1 };
    // Our version, and whether we want to talk in private. Each with where it is, and how long.
    let hello = [0, 0, 11, 0, 6, 1, 0, 17, 0, 1, 255, 1, 0, 0, 0, 0, 0, private];
    line.stream.send(&packets(HELLO, &hello, PACKET))?;
    let mut heard = Vec::new();
    hear(&mut line, &mut heard)?;
    let mut options = heard.as_chunks::<5>().0.iter().take_while(|o| o[0] != 255);
    let place = options.find(|o| o[0] == 1).map(|o| usize::from(u16::from_be_bytes([o[1], o[2]])));
    let theirs = *place.and_then(|at| heard.get(at)).ok_or_else(|| strange("a hello"))?;
    match (safety, theirs) {
        (Safety::Off, 0 | 2) => return Ok(line),
        (Safety::Off, _) => {
            return Err(io::Error::other("it only talks in private. Add Encrypt=true to its address"));
        }
        (_, 2) => return Err(io::Error::other("it cannot keep secret what we say to each other")),
        _ => {}
    }
    if !line.there().is_empty() {
        return Err(strange("too much"));
    }
    let trust = trusted_old(safety == Safety::Checked).map_err(io::Error::other)?;
    line.safe_by(host, trust, |tls, wire| {
        let mut packed = Packed { wire, out: Vec::new(), left: 0 };
        while tls.is_handshaking() {
            tls.complete_io(&mut packed)?;
        }
        packed.flush()
    })
}

/// The message with who we are. The server does not want the password as it is, but this
/// does not hide it: only TLS does.
fn login(address: &Address, host: &str) -> Vec<u8> {
    let password = wide(&address.password).into_iter().map(|b| b.rotate_left(4) ^ 0xA5).collect();
    // Every text has where it is, and its size in letters.
    let texts: [Vec<u8>; 9] = [
        Vec::new(),
        wide(&address.user),
        password,
        wide("Marteko"),
        wide(host),
        Vec::new(),
        wide("Marteko"),
        Vec::new(),
        wide(&address.database),
    ];
    let mut out = vec![0; 4];
    out.extend(0x7400_0004u32.to_le_bytes());
    out.extend(BIG_PACKET.to_le_bytes());
    out.extend([0; 12]);
    // The database must be there, and SQL means what the standard says.
    out.extend([0xE0, 0x03, 0, 0]);
    out.extend([0; 8]);
    let mut at = 94;
    let mut place = |out: &mut Vec<u8>, size: usize| {
        out.extend((at as u16).to_le_bytes());
        out.extend(((size / 2) as u16).to_le_bytes());
        at += size;
    };
    for text in &texts {
        place(&mut out, text.len());
    }
    out.extend([0; 6]);
    for _ in 0..3 {
        place(&mut out, 0);
    }
    out.extend([0; 4]);
    texts.iter().for_each(|t| out.extend(t));
    let length = out.len() as u32;
    out[..4].copy_from_slice(&length.to_le_bytes());
    out
}

/// Adds a text as a value of a call.
fn add_text(out: &mut Vec<u8>, bytes: &[u8]) {
    let long = bytes.len() > 2 * LONG;
    add_kind(out, if long { u16::MAX } else { 2 * LONG as u16 });
    if long {
        out.extend((bytes.len() as u64).to_le_bytes());
        out.extend((bytes.len() as u32).to_le_bytes());
        out.extend(bytes);
        out.extend([0; 4]);
    } else {
        out.extend((bytes.len() as u16).to_le_bytes());
        out.extend(bytes);
    }
}

/// A text with at most so many bytes, without a name. The order of letters in it does not
/// matter: the SQL says that itself.
fn add_kind(out: &mut Vec<u8>, most: u16) {
    out.extend([0, 0, 0xE7]);
    out.extend(most.to_le_bytes());
    out.extend([0x09, 0x04, 0xD0, 0x00, 0x34]);
}

fn is_home(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

impl Connection {
    pub fn open(address: &Address) -> Done<Connection> {
        let until = Instant::now() + REACH;
        // Every SQL Server can do this, and without it everyone on the way sees the password.
        let safety = match address.safety {
            Safety::Off if !is_home(&address.host) => Safety::Unchecked,
            safety => safety,
        };
        let names = [&address.user, &address.password, &address.database];
        if names.iter().any(|n| n.encode_utf16().count() > 128) {
            return Err("a name or the password in its address is too long".to_string().into());
        }
        let (mut host, mut port) = (address.host.clone(), address.port);
        for _ in 0..MAX_MOVES {
            // Azure can add the name of an instance, which is not a part of the name.
            let name = host.split('\\').next().unwrap_or_default();
            let mut connection = Connection {
                line: elsewhere(|| reach(name, port, safety, until)).map_err(not_open)?,
                out: Vec::new(),
                owed: 0,
                heard: Vec::new(),
                known: Vec::new(),
                packet: PACKET,
                unit: [0; 8],
                turn: Turn::None,
                snapshot: false,
                broken: false,
                odd: false,
            };
            let mut moved = None;
            let first = connection.talk(LOGIN, &login(address, &host), &mut |_| {}, &mut moved);
            if let Some(trouble) = first.map_err(not_open)? {
                return Err(trouble);
            }
            if let Some(there) = moved {
                (host, port) = there;
                continue;
            }
            connection.run_once(START, |_| {})?;
            connection.look_for_snapshot()?;
            return Ok(connection);
        }
        Err("it keeps sending us to another server".to_string().into())
    }

    fn look_for_snapshot(&mut self) -> Done<()> {
        let mut found = false;
        self.run_once(SNAPSHOT, |_| found = true)?;
        self.snapshot = found;
        Ok(())
    }

    /// Can the next one use it?
    pub fn is_good(&self) -> bool {
        !self.broken && !self.odd && self.turn == Turn::None && self.owed == 0
    }

    /// After a while without work: is the server still there?
    pub fn is_open(&mut self) -> bool {
        self.line.is_open()
    }

    /// Starts a call. The values come after it.
    fn add_call(&mut self, sql: &[u8]) {
        if self.owed > 0 {
            self.out.push(0xFF);
        }
        // sp_executesql
        self.out.extend([0xFF, 0xFF, 10, 0, 0, 0]);
        add_text(&mut self.out, sql);
        self.owed += 1;
    }

    /// Adds fixed SQL to what is sent next.
    fn add_sql(&mut self, sql: &str) {
        self.add_call(&wide(sql));
    }

    /// Where the question is in `known`.
    fn know(&mut self, q: &'static Question, own_id: bool, returns_id: bool) -> usize {
        let same = |k: &Known| {
            std::ptr::eq(k.question, q) && k.own_id == own_id && k.returns_id == returns_id && k.turn == self.turn
        };
        if let Some(at) = self.known.iter().position(same) {
            return at;
        }
        let mut words = if returns_id { Dialect::SqlServer.words(q, own_id) } else { Dialect::SqlServer.words_without_id(q) };
        let reads = q.reads();
        if self.turn != Turn::None {
            if reads {
                // Who reads something in a unit mostly changes it later. Without this, two of
                // them wait for each other.
                let table = format!("FROM {}", Dialect::SqlServer.quoted(q.table.name));
                let hint = format!("{table} WITH (");
                words.text = if words.text.contains(&hint) {
                    words.text.replacen(&hint, &format!("{hint}UPDLOCK, "), 1)
                } else {
                    words.text.replacen(&table, &format!("{hint}UPDLOCK)"), 1)
                };
            }
            if matches!(self.turn, Turn::Shared | Turn::Single) {
                words.text.insert_str(0, &format!("SET LOCK_TIMEOUT {MAX_WAIT}; "));
            }
            if self.turn != Turn::Single {
                words.text.insert_str(0, IN_UNIT);
            }
        } else if reads && self.snapshot {
            words.text.insert_str(0, "SET TRANSACTION ISOLATION LEVEL SNAPSHOT; ");
        }
        let (sql, turn) = (wide(&words.text), self.turn);
        self.known.push(Known { question: q, own_id, returns_id, turn, sql, kinds: words.kinds });
        self.known.len() - 1
    }

    fn add_question(&mut self, q: &'static Question, own_id: bool, values: &[Value]) -> Done<()> {
        self.add_question_as(q, own_id, true, values)
    }

    fn add_question_as(&mut self, q: &'static Question, own_id: bool, returns_id: bool, values: &[Value]) -> Done<()> {
        if values.iter().any(|v| matches!(v, Value::Real(n) if n.is_infinite())) {
            return Err("SQL Server cannot keep a Decimal that has no end".to_string().into());
        }
        let at = self.know(q, own_id, returns_id);
        let sql = std::mem::take(&mut self.known[at].sql);
        self.add_call(&sql);
        self.known[at].sql = sql;
        if values.is_empty() {
            return Ok(());
        }
        let texts: Vec<Vec<u8>> =
            values.iter().map(|v| if let Value::Text(text) = v { wide(text) } else { Vec::new() }).collect();
        let kinds = &self.known[at].kinds;
        let mut names = String::new();
        for (i, (kind, text)) in kinds.iter().zip(&texts).enumerate() {
            let kind = match kind {
                ColumnKind::Whole => "BIGINT",
                ColumnKind::Decimal => "FLOAT",
                ColumnKind::Boolean => "BIT",
                _ if text.len() > 2 * LONG => "NVARCHAR(MAX)",
                _ => "NVARCHAR(4000)",
            };
            let comma = if i == 0 { "" } else { "," };
            names.push_str(&format!("{comma}@p{} {kind}", i + 1));
        }
        let out = &mut self.out;
        add_text(out, &wide(&names));
        for ((value, kind), text) in values.iter().zip(kinds).zip(&texts) {
            let mut add = |kind: u8, size: u8, bytes: &[u8]| {
                out.extend([0, 0, kind, size, bytes.len() as u8]);
                out.extend(bytes);
            };
            match (value, kind) {
                (Value::Whole(n), _) => add(0x26, 8, &n.to_le_bytes()),
                (Value::Real(n), _) if !n.is_nan() => add(0x6D, 8, &n.to_le_bytes()),
                (Value::Boolean(b), _) => add(0x68, 1, &[u8::from(*b)]),
                (Value::Text(_), _) => add_text(out, text),
                // Empty.
                (_, ColumnKind::Whole) => add(0x26, 8, &[]),
                (_, ColumnKind::Decimal) => add(0x6D, 8, &[]),
                (_, ColumnKind::Boolean) => add(0x68, 1, &[]),
                _ => {
                    add_kind(out, 2 * LONG as u16);
                    out.extend([0xFF, 0xFF]);
                }
            }
        }
        Ok(())
    }

    /// Sends everything, and waits for every answer. Only the last call has rows.
    fn settle(&mut self, mut row: impl FnMut(&Row)) -> Done<()> {
        if self.owed == 0 {
            return Ok(());
        }
        let mut calls = std::mem::take(&mut self.out);
        self.owed = 0;
        let done = self.exchange(CALLS, &calls, &mut row);
        if calls.capacity() <= KEEP_SPACE {
            calls.clear();
            self.out = calls;
        }
        done
    }

    fn exchange(&mut self, kind: u8, what: &[u8], row: &mut dyn FnMut(&Row)) -> Done<()> {
        if self.broken {
            return Err(Trouble { text: "the connection is gone".into(), again: true, waited: false });
        }
        // Also when `row` panics, or someone else says that we must stop.
        self.broken = true;
        self.line.stream.wire().until = Instant::now() + PATIENCE;
        // In which unit this is, and that it is the only question.
        let mut body = Vec::with_capacity(22 + what.len());
        body.extend([22, 0, 0, 0, 18, 0, 0, 0, 2, 0]);
        body.extend(self.unit);
        body.extend([1, 0, 0, 0]);
        body.extend(what);
        let first = self.talk(kind, &body, row, &mut None).map_err(|e| lost(&e))?;
        self.broken = false;
        self.line.clear(KEEP_SPACE);
        first.map_or(Ok(()), Err)
    }

    /// Gives the first thing that went wrong. `moved`: we have to go there.
    fn talk(
        &mut self,
        kind: u8,
        body: &[u8],
        row: &mut dyn FnMut(&Row),
        moved: &mut Option<(String, u16)>,
    ) -> io::Result<Option<Trouble>> {
        self.line.stream.send_in(&packets(kind, body, self.packet), self.packet)?;
        let mut heard = std::mem::take(&mut self.heard);
        hear(&mut self.line, &mut heard)?;
        let mut first = None;
        self.read(&heard, row, &mut first, moved).ok_or_else(|| strange("an answer"))?;
        if heard.capacity() <= KEEP_SPACE {
            self.heard = heard;
        }
        Ok(first)
    }

    fn read(
        &mut self,
        heard: &[u8],
        row: &mut dyn FnMut(&Row),
        first: &mut Option<Trouble>,
        moved: &mut Option<(String, u16)>,
    ) -> Option<()> {
        let mut r = Reader(heard);
        let mut columns = Vec::new();
        let mut cells = Vec::new();
        while let Some(token) = r.byte() {
            match token {
                // What is in the rows.
                0x81 => {
                    columns.clear();
                    let count = r.short()?;
                    if count != u16::MAX {
                        for _ in 0..count {
                            columns.push(r.column()?);
                        }
                    }
                }
                // A row, and one that first says what is empty.
                0xD1 | 0xD2 => {
                    cells.clear();
                    let empty = if token == 0xD2 { r.take(columns.len().div_ceil(8))? } else { &[] };
                    for (i, column) in columns.iter().enumerate() {
                        let none = empty.get(i / 8).is_some_and(|b| (b >> (i % 8)) & 1 != 0);
                        cells.push(if none { None } else { r.cell(*column)? });
                    }
                    row(&Row { cells: &cells });
                }
                0xAA => {
                    let mut e = Reader(r.sized()?);
                    let number = i32::from_le_bytes(*e.take(4)?.first_chunk()?);
                    e.take(2)?;
                    let size = e.short()?;
                    let text = narrow(e.take(2 * usize::from(size))?);
                    if number != UNIT_CHANGED && first.is_none() {
                        *first = Some(Trouble { text, again: again(number) || waited(number), waited: waited(number) });
                    }
                }
                0xE3 => self.changed(Reader(r.sized()?), moved)?,
                // Done: with a whole question, a call, or a line in it.
                0xFD..=0xFF => {
                    r.take(12)?;
                }
                // What a call gives back.
                0x79 => {
                    r.take(4)?;
                }
                // News, who the server is, and how the rows are sorted.
                0xA4 | 0xA5 | 0xA9 | 0xAB | 0xAD => {
                    r.sized()?;
                }
                _ => return None,
            }
        }
        Some(())
    }

    /// The server changed something about this connection.
    fn changed(&mut self, mut r: Reader, moved: &mut Option<(String, u16)>) -> Option<()> {
        match r.byte()? {
            4 => {
                let size = r.byte()?;
                let size = narrow(r.take(2 * usize::from(size))?).parse().ok()?;
                self.packet = Some(size).filter(|s| (512..=32767).contains(s))?;
            }
            // A unit starts, or ends.
            8 => {
                let size = r.byte()?;
                self.unit = r.take(size.into())?.try_into().ok()?;
            }
            9 | 10 => self.unit = [0; 8],
            20 => {
                r.take(3)?;
                let port = r.short()?;
                let size = r.short()?;
                *moved = Some((narrow(r.take(2 * usize::from(size))?), port));
            }
            _ => {}
        }
        Some(())
    }

    pub fn ask(&mut self, q: &'static Question, values: &[Value], row: impl FnMut(&Row)) -> Done<()> {
        self.add_question(q, true, values)?;
        self.settle(row).map_err(|trouble| {
            if trouble.text.starts_with("String or binary data would be truncated") {
                return "SQL Server cannot look for a part of more than 4000 letters".to_string().into();
            }
            trouble
        })
    }

    pub fn add(&mut self, q: &'static Question, values: &[Value]) -> Done<i64> {
        let own_id = !matches!(values[0], Value::Null);
        self.add_question(q, own_id, values)?;
        let mut id = 0;
        let added = self.settle(|row| id = row.whole(0));
        // It can still think that every new item has an id.
        self.odd |= own_id && added.is_err();
        added.map(|()| id)
    }

    /// Queue an auto-id insert when the caller discards the generated id.
    pub fn add_without_id(&mut self, q: &'static Question, values: &[Value]) -> Done<()> {
        if !matches!(values.first(), Some(Value::Null)) {
            return self.add(q, values).map(drop);
        }
        self.add_question_as(q, false, false, values)?;
        if self.owed >= MAX_OWED || self.out.len() >= MAX_WAITING { self.settle(|_| {}) } else { Ok(()) }
    }

    /// See `Link::add_last`.
    pub fn add_last(&mut self, q: &'static Question, values: &[Value]) -> Done<i64> {
        let own_id = !matches!(values[0], Value::Null);
        // Only its begin is there, and that was not sent.
        let single = self.owed == 1 && self.unit == [0; 8] && self.turn == Turn::Shared && !own_id;
        if single {
            self.out.clear();
            self.owed = 0;
            self.turn = Turn::Single;
        }
        self.add_question(q, own_id, values)?;
        if !single {
            self.add_sql(&format!("{IN_UNIT}COMMIT"));
        }
        self.turn = Turn::None;
        let mut id = 0;
        let added = self.settle(|row| id = row.whole(0));
        self.odd |= own_id && added.is_err();
        // See `commit`.
        added.map(|()| id).map_err(|t| Trouble { again: t.again && !self.broken, ..t })
    }

    /// See `Link::change`.
    pub fn change(&mut self, q: &'static Question, values: &[Value]) -> Done<()> {
        self.add_question(q, true, values)?;
        if self.owed >= MAX_OWED || self.out.len() >= MAX_WAITING { self.settle(|_| {}) } else { Ok(()) }
    }

    /// A sole atomic statement needs no surrounding transaction or turn lock.
    pub fn change_last(&mut self, q: &'static Question, values: &[Value]) -> Done<bool> {
        let single = self.owed == 1 && self.unit == [0; 8] && self.turn == Turn::Shared;
        if !single {
            return Ok(false);
        }
        self.out.clear(); // Drop the still-unsent BEGIN and application lock.
        self.owed = 0;
        self.turn = Turn::Single;
        self.add_question(q, true, values)?;
        self.turn = Turn::None;
        self.settle(|_| {}).map(|()| true)
    }

    /// Like other reads, a match outside a unit can use one consistent snapshot.
    /// Run the isolation change inside sp_executesql so it cannot leak into a
    /// later unit on the pooled connection. Active units retain their isolation.
    pub fn match_once(&mut self, sql: &str, row: impl FnMut(&Row)) -> Done<()> {
        self.settle(|_| {})?;
        if self.turn == Turn::None && self.snapshot {
            self.add_sql(&format!("SET TRANSACTION ISOLATION LEVEL SNAPSHOT; {sql}"));
        } else {
            self.add_sql(sql);
        }
        self.settle(row)
    }

    pub fn run_once(&mut self, sql: &str, mut row: impl FnMut(&Row)) -> Done<()> {
        self.settle(|_| {})?;
        self.exchange(SQL, &wide(sql), &mut row)
    }

    /// `SERIALIZABLE` does most of it. Every unit also has a turn, shared or alone.
    pub fn begin(&mut self, alone: bool) -> Done<()> {
        let (how, turn) = if alone { ("Exclusive", Turn::Alone) } else { ("Shared", Turn::Shared) };
        self.add_sql(&format!(
            "BEGIN TRANSACTION; DECLARE @r INT; EXEC @r = sp_getapplock 'marteko:turns', '{how}', 'Transaction', 25000; \
             IF @r = -3 THROW 50001, 'two units wait for each other', 1; IF @r < 0 THROW 50002, 'it takes too long', 1"
        ));
        self.turn = turn;
        Ok(())
    }

    /// For `tables.rs`.
    pub fn begin_setup(&mut self) -> Done<()> {
        if !self.snapshot {
            // Azure has this already. Who may not change it does without.
            let _ = self.run_once("ALTER DATABASE CURRENT SET ALLOW_SNAPSHOT_ISOLATION ON", |_| {});
            self.look_for_snapshot()?;
        }
        self.turn = Turn::Alone;
        self.run_once(
            "BEGIN TRANSACTION; DECLARE @r INT; EXEC @r = sp_getapplock 'marteko:setup', 'Exclusive', 'Transaction', 25000; \
             IF @r < 0 THROW 50002, 'another program is busy with the tables', 1",
            |_| {},
        )
    }

    pub fn commit(&mut self) -> Done<()> {
        self.add_sql(&format!("{IN_UNIT}COMMIT"));
        self.turn = Turn::None;
        // Never again after this: nobody knows whether it was stored.
        self.settle(|_| {}).map_err(|t| Trouble { again: t.again && !self.broken, ..t })
    }

    pub fn rollback(&mut self) -> Done<()> {
        // What was not sent did not happen.
        self.out.clear();
        self.owed = 0;
        self.turn = Turn::None;
        if self.unit == [0; 8] && !self.broken {
            return Ok(());
        }
        self.run_once("IF @@TRANCOUNT > 0 ROLLBACK", |_| {})
    }

    pub fn save(&mut self, depth: usize) -> Done<()> {
        self.add_sql(&format!("{IN_UNIT}SAVE TRANSACTION u{depth}"));
        Ok(())
    }

    /// It stays a part of the unit around it.
    pub fn release(&mut self, _: usize) -> Done<()> {
        Ok(())
    }

    pub fn undo(&mut self, depth: usize) -> Done<()> {
        self.add_sql(&format!("{IN_UNIT}ROLLBACK TRANSACTION u{depth}"));
        Ok(())
    }

    /// Waits until everything is done.
    pub fn finish(&mut self) -> Done<()> {
        self.settle(|_| {})
    }
}

/// How the value of a column is written.
#[derive(Clone, Copy)]
enum Cell {
    /// Always this long.
    Fixed(usize),
    /// A byte with its size goes before it.
    Small,
    /// Two bytes, and `u16::MAX` is empty.
    Text,
    /// Eight bytes, and then in parts.
    Long,
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn short(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(*self.take(2)?.first_chunk()?))
    }

    fn sized(&mut self) -> Option<&'a [u8]> {
        let size = self.short()?;
        self.take(size.into())
    }

    fn column(&mut self) -> Option<Cell> {
        self.take(6)?;
        let cell = match self.byte()? {
            // TINYINT, BIT, SMALLINT, INT, FLOAT and BIGINT that are never empty.
            0x30 | 0x32 => Cell::Fixed(1),
            0x34 => Cell::Fixed(2),
            0x38 => Cell::Fixed(4),
            0x3E | 0x7F => Cell::Fixed(8),
            0x26 | 0x68 | 0x6D => {
                self.byte()?;
                Cell::Small
            }
            0xE7 => {
                let most = self.short()?;
                self.take(5)?;
                if most == u16::MAX { Cell::Long } else { Cell::Text }
            }
            _ => return None,
        };
        let name = self.byte()?;
        self.take(2 * usize::from(name))?;
        Some(cell)
    }

    /// `None` inside: it is empty.
    fn cell(&mut self, kind: Cell) -> Option<Option<Cow<'a, [u8]>>> {
        Some(match kind {
            Cell::Fixed(size) => Some(self.take(size)?.into()),
            Cell::Small => {
                let size = self.byte()?;
                if size == 0 { None } else { Some(self.take(size.into())?.into()) }
            }
            Cell::Text => {
                let size = self.short()?;
                if size == u16::MAX { None } else { Some(self.take(size.into())?.into()) }
            }
            Cell::Long => {
                if u64::from_le_bytes(*self.take(8)?.first_chunk()?) == u64::MAX {
                    return Some(None);
                }
                let mut all: Cow<[u8]> = Cow::Borrowed(&[]);
                loop {
                    let size = u32::from_le_bytes(*self.take(4)?.first_chunk()?);
                    if size == 0 {
                        break Some(all);
                    }
                    let part = self.take(size as usize)?;
                    if all.is_empty() { all = part.into() } else { all.to_mut().extend(part) }
                }
            }
        })
    }
}

pub struct Row<'a> {
    cells: &'a [Option<Cow<'a, [u8]>>],
}

impl Row<'_> {
    fn cell(&self, i: usize) -> Option<&[u8]> {
        self.cells.get(i)?.as_deref()
    }

    pub fn is_null(&self, i: usize) -> bool {
        self.cell(i).is_none()
    }

    pub fn whole(&self, i: usize) -> i64 {
        match self.cell(i).unwrap_or_default() {
            [b] => i64::from(*b),
            &[a, b] => i16::from_le_bytes([a, b]).into(),
            &[a, b, c, d] => i32::from_le_bytes([a, b, c, d]).into(),
            bytes => bytes.try_into().map_or(0, i64::from_le_bytes),
        }
    }

    pub fn real(&self, i: usize) -> f64 {
        self.cell(i).and_then(|b| b.try_into().ok()).map_or(0.0, f64::from_le_bytes)
    }

    pub fn text(&self, i: usize) -> Cow<'_, str> {
        narrow(self.cell(i).unwrap_or_default()).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_in_packets() {
        let all = packets(CALLS, &[7; 20], 8 + 16);

        assert_eq!(all[..8], [3, 0, 0, 24, 0, 0, 1, 0]);
        assert_eq!(all[24..], [3, 1, 0, 12, 0, 0, 2, 0, 7, 7, 7, 7]);
        assert_eq!(packets(SQL, &[], 512), [1, 1, 0, 8, 0, 0, 1, 0]);
    }

    #[test]
    fn values() {
        // A text in two parts, an empty one, a short one and a number.
        let mut bytes = 4u64.to_le_bytes().to_vec();
        bytes.extend([2, 0, 0, 0, b'a', 0, 2, 0, 0, 0, b'b', 0, 0, 0, 0, 0]);
        bytes.extend([255; 8]);
        bytes.extend([2, 0, 0xE9, 0, 4, 5, 0, 0, 0]);
        let kinds = [Cell::Long, Cell::Long, Cell::Text, Cell::Small];
        let read = |bytes: &[u8]| {
            let mut r = Reader(bytes);
            let cells: Vec<_> = kinds.iter().map(|k| r.cell(*k)).collect::<Option<_>>()?;
            let row = Row { cells: &cells };
            Some((row.text(0).into_owned(), row.is_null(1), row.text(2).into_owned(), row.whole(3)))
        };

        assert_eq!(read(&bytes), Some(("ab".into(), true, "é".into(), 5)));
        // Whatever is missing, it does not go wrong.
        assert!((0..bytes.len()).all(|end| read(&bytes[..end]).is_none()));
    }
}
