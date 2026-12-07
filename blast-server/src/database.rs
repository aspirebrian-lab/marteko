//! `database ChatData`: lists that stay when the server stops.
//!
//! SQLite lets one change at a time in, while everyone goes on reading. So there
//! is one connection that writes, and there are as many that read as needed.
//!
//! An answer or action that changes something is a [`Unit`]: it has the writing
//! connection until it is done, and everything it changed is stored together, or
//! nothing is. A request stays on one thread (or fiber), so that thread remembers its unit:
//! every class that is used on the way takes part in it by itself.

use std::cell::RefCell;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use blast::json::JsonValue;

use crate::live;
use crate::login::{self, Password};
use crate::sqlite::{Connection, Row, Value};
use crate::trace;

/// One list in the database.
pub struct Table {
    pub name: &'static str,
    /// Without `id`: every table has that.
    pub columns: &'static [Column],
    /// The fields that the program searches by, together.
    pub indexes: &'static [&'static [&'static str]],
    /// Puts the first items in it, when the table is new.
    pub start: Option<Start>,
}

pub type Start = fn(&mut Connection) -> Result<(), String>;

pub struct Column {
    pub name: &'static str,
    pub kind: ColumnKind,
    pub optional: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum ColumnKind {
    Whole,
    Decimal,
    Boolean,
    Text,
    /// Not a Text: what was stored as that can still be read.
    Password,
    /// A list of values or of another type, kept as JSON.
    List,
    /// A value of another type, kept as JSON.
    Type,
}

impl ColumnKind {
    fn sql(self) -> &'static str {
        match self {
            ColumnKind::Whole => "INTEGER",
            ColumnKind::Decimal => "REAL",
            ColumnKind::Boolean => "BOOLEAN",
            ColumnKind::Text => "TEXT",
            ColumnKind::Password => "PASSWORD TEXT",
            ColumnKind::List => "LIST TEXT",
            ColumnKind::Type => "TYPE TEXT",
        }
    }

    /// What a row has that was stored before the field was there.
    fn empty(self) -> Option<&'static str> {
        match self {
            ColumnKind::Whole | ColumnKind::Boolean => Some("0"),
            ColumnKind::Decimal => Some("0.0"),
            // No password fits an empty one.
            ColumnKind::Text | ColumnKind::Password => Some("''"),
            ColumnKind::List => Some("'[]'"),
            ColumnKind::Type => None,
        }
    }
}

/// A `type` that is in a database. The first column is its id.
pub trait Stored: Sized {
    fn read(row: &Row) -> Self;
    fn values(&self) -> Vec<Value<'_>>;
    fn id(&mut self) -> &mut u64;
}

/// A value that is stored in one column.
pub trait Field {
    fn value(&self) -> Value<'_>;
    fn read(row: &Row, i: usize) -> Self;
}

impl Field for i64 {
    fn value(&self) -> Value<'_> {
        Value::Whole(*self)
    }
    fn read(row: &Row, i: usize) -> Self {
        row.whole(i)
    }
}

impl Field for u64 {
    fn value(&self) -> Value<'_> {
        Value::Whole(*self as i64)
    }
    fn read(row: &Row, i: usize) -> Self {
        row.whole(i) as u64
    }
}

impl Field for f64 {
    fn value(&self) -> Value<'_> {
        Value::Real(*self)
    }
    fn read(row: &Row, i: usize) -> Self {
        row.real(i)
    }
}

impl Field for bool {
    fn value(&self) -> Value<'_> {
        Value::Whole(*self as i64)
    }
    fn read(row: &Row, i: usize) -> Self {
        row.whole(i) != 0
    }
}

impl Field for String {
    fn value(&self) -> Value<'_> {
        Value::Text(self.as_str().into())
    }
    fn read(row: &Row, i: usize) -> Self {
        row.text(i).into_owned()
    }
}

impl Field for Password {
    fn value(&self) -> Value<'_> {
        self.0.value()
    }
    fn read(row: &Row, i: usize) -> Self {
        Password(Field::read(row, i))
    }
}

impl<T: Field> Field for Option<T> {
    fn value(&self) -> Value<'_> {
        self.as_ref().map_or(Value::Null, T::value)
    }
    fn read(row: &Row, i: usize) -> Self {
        (!row.is_null(i)).then(|| T::read(row, i))
    }
}

/// Anything else, as JSON.
pub fn pack<T: JsonValue>(value: &T) -> Value<'static> {
    Value::Text(value.to_json_string().into())
}

pub fn unpack<T: JsonValue>(row: &Row, i: usize) -> T {
    T::from_json_str(&row.text(i)).unwrap_or_else(|| {
        panic!("the database has a value that does not fit its type any more: {}", row.text(i))
    })
}

pub fn pack_optional<T: JsonValue>(value: &Option<T>) -> Value<'static> {
    value.as_ref().map_or(Value::Null, pack)
}

pub fn unpack_optional<T: JsonValue>(row: &Row, i: usize) -> Option<T> {
    (!row.is_null(i)).then(|| unpack(row, i))
}

#[derive(Clone)]
pub struct Database(Arc<Inner>);

struct Inner {
    file: String,
    /// `None` while someone has it.
    writer: Mutex<Option<Connection>>,
    back: Condvar,
    readers: Mutex<Vec<Connection>>,
}

const MEMORY: &str = ":memory:";

thread_local! {
    /// The unit that this thread is in.
    static NOW: RefCell<Option<Now>> = const { RefCell::new(None) };
}

pub(crate) struct Now {
    /// `None` until the unit uses the database: what it does before that, like
    /// making a password unreadable, keeps nobody waiting.
    writer: Option<Connection>,
    /// Units inside units: an action that an answer runs. With a `writer`, every one
    /// of them has its own savepoint.
    depth: usize,
    /// Who gets the writer back.
    db: Database,
}

/// For `together.rs`: this thread goes on with something else.
pub(crate) fn swap(now: Option<Now>) -> Option<Now> {
    NOW.replace(now)
}

/// This thread is going to wait for another server. Whatever that one does cannot be
/// undone here, so what the units did until now is stored, and others can write.
/// When they use the database again, they start again.
pub(crate) fn pause() {
    let stored = NOW.with_borrow_mut(|now| {
        let now = now.as_mut()?;
        let db = now.db.clone();
        let Some(writer) = now.writer.take() else {
            live::send_now();
            return Some(Ok(()));
        };
        let mut writer = Lent(&db, Some(writer));
        let connection = writer.1.as_mut().expect("it is only taken at the end");
        let stored = connection.run("COMMIT", &[], |_| {});
        if stored.is_err() {
            let _ = connection.run("ROLLBACK", &[], |_| {});
        } else {
            // Before the next one can store something: see `Unit::keep`.
            live::send_now();
        }
        Some(stored)
    });
    must(stored.unwrap_or(Ok(())));
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Something is wrong with the file or the disk. The visitor gets status 500, and
/// whoever runs the server sees why.
fn must<T>(result: Result<T, String>) -> T {
    result.unwrap_or_else(|e| panic!("the database says: {e}"))
}

fn open(file: &str) -> Result<Connection, String> {
    let mut connection = Connection::open(file)?;
    // With a log next to the file, reading and writing do not wait for each other.
    // After a power cut the last changes can be gone, but the file is never broken.
    for sql in ["PRAGMA journal_mode = WAL", "PRAGMA synchronous = NORMAL"] {
        connection.run_once(sql, |_| {})?;
    }
    Ok(connection)
}

/// Stores a new item, and gives back its id.
fn insert<T: Stored>(c: &mut Connection, sql: &'static str, item: &T) -> Result<i64, String> {
    let mut values = item.values();
    if let Value::Whole(0) = values[0] {
        values[0] = Value::Null;
    }
    c.run(sql, &values, |_| {})?;
    Ok(c.last_id())
}

/// The first items of a new list.
pub fn fill<T: Stored>(c: &mut Connection, sql: &'static str, items: Vec<T>) -> Result<(), String> {
    items.iter().try_for_each(|item| insert(c, sql, item).map(|_| ()))
}

impl Database {
    /// Opens `<name>.db` in the folder `BLAST_DATA`, or in the folder where the
    /// server is started. Makes it when it is not there.
    pub fn open(name: &str, tables: &[Table]) -> Database {
        let folder = std::env::var("BLAST_DATA").unwrap_or_default();
        let file = Path::new(&folder).join(format!("{name}.db"));
        Database::open_file(&file.to_string_lossy(), tables).unwrap_or_else(|e| {
            eprintln!("error: cannot use the database {}: {e}", file.display());
            std::process::exit(1);
        })
    }

    /// An empty database that nobody else sees: for a test.
    pub fn in_memory(tables: &[Table]) -> Database {
        must(Database::open_file(MEMORY, tables))
    }

    pub(crate) fn open_file(file: &str, tables: &[Table]) -> Result<Database, String> {
        let mut writer = open(file)?;
        writer.run_once("BEGIN IMMEDIATE", |_| {})?;
        // When this fails the connection closes, and nothing has changed.
        for table in tables {
            let new = fit(&mut writer, table)?;
            // A test says itself what it needs.
            if let Some(start) = table.start.filter(|_| new && file != MEMORY) {
                start(&mut writer)
                    .map_err(|e| format!("the first items do not fit in `{}`: {e}", table.name))?;
            }
        }
        for sql in login::TABLE {
            writer.run_once(sql, |_| {})?;
        }
        writer.run_once("COMMIT", |_| {})?;
        Ok(Database(Arc::new(Inner {
            file: file.to_string(),
            writer: Mutex::new(Some(writer)),
            back: Condvar::new(),
            readers: Mutex::default(),
        })))
    }

    fn take_writer(&self) -> Connection {
        let mut writer = lock(&self.0.writer);
        loop {
            match writer.take() {
                Some(connection) => return connection,
                None => writer = self.0.back.wait(writer).unwrap_or_else(PoisonError::into_inner),
            }
        }
    }

    fn give_back(&self, writer: Connection) {
        *lock(&self.0.writer) = Some(writer);
        self.0.back.notify_one();
    }

    /// The writing connection of a unit.
    fn begun<'a>(&self, now: &'a mut Now) -> Result<&'a mut Connection, String> {
        if now.writer.is_none() {
            let mut writer = Lent(self, Some(self.take_writer()));
            writer.1.as_mut().expect("just taken").run("BEGIN IMMEDIATE", &[], |_| {})?;
            now.writer = writer.1.take();
            // After a pause, the units that were there already are still inside.
            let writer = now.writer.as_mut().expect("just taken");
            for _ in 0..now.depth {
                writer.run("SAVEPOINT unit", &[], |_| {})?;
            }
        }
        Ok(now.writer.as_mut().expect("just taken"))
    }

    /// Runs `work` in the unit of this thread, or else on its own.
    fn with<T>(&self, writes: bool, work: impl FnOnce(&mut Connection) -> Result<T, String>) -> T {
        // `work` only talks to SQLite, so it never gets here again.
        let result = NOW.with_borrow_mut(|now| match now {
            Some(now) => Ok(self.begun(now).and_then(work)),
            None => Err(work),
        });
        let work = match result {
            Ok(done) => return must(done),
            Err(work) => work,
        };
        // What is in memory belongs to one connection, so that one reads too.
        if writes || self.0.file == MEMORY {
            let mut writer = Lent(self, Some(self.take_writer()));
            let result = work(writer.1.as_mut().expect("it is only taken at the end"));
            drop(writer);
            return must(result);
        }
        let reader = lock(&self.0.readers).pop();
        let mut reader = reader.unwrap_or_else(|| must(open(&self.0.file)));
        let result = work(&mut reader);
        lock(&self.0.readers).push(reader);
        must(result)
    }

    /// The rows that a query gives.
    pub fn select<T: Stored>(&self, sql: &'static str, values: &[Value]) -> Vec<T> {
        let _span = trace::database(sql);
        self.with(false, |c| {
            let mut found = Vec::new();
            c.run(sql, values, |row| found.push(T::read(row)))?;
            Ok(found)
        })
    }

    /// The first row, if there is one.
    pub fn find<T: Stored>(&self, sql: &'static str, values: &[Value]) -> Option<T> {
        let _span = trace::database(sql);
        self.with(false, |c| {
            let mut found = None;
            c.run(sql, values, |row| found = Some(T::read(row)))?;
            Ok(found)
        })
    }

    /// A query that gives one number.
    pub fn number(&self, sql: &'static str, values: &[Value]) -> i64 {
        let _span = trace::database(sql);
        self.with(false, |c| {
            let mut found = 0;
            c.run(sql, values, |row| found = row.whole(0))?;
            Ok(found)
        })
    }

    /// `add message to messages`. Without an id yet, it gets one.
    pub fn add<T: Stored>(&self, sql: &'static str, item: &mut T) {
        let _span = trace::database(sql);
        let id = self.with(true, |c| insert(c, sql, item));
        *item.id() = id as u64;
    }

    /// `update message in messages`. When its id is not there, nothing changes.
    pub fn update<T: Stored>(&self, sql: &'static str, item: &T) {
        self.change(sql, &item.values());
    }

    /// A statement that changes something and gives nothing back.
    pub fn change(&self, sql: &'static str, values: &[Value]) {
        let _span = trace::database(sql);
        self.with(true, |c| c.run(sql, values, |_| {}));
    }

    /// Starts something that is stored as a whole, or not at all.
    pub fn begin(&self) -> Unit {
        let inside = NOW.with_borrow_mut(|now| {
            let now = now.as_mut()?;
            let begun = self.begun(now).and_then(|c| c.run("SAVEPOINT unit", &[], |_| {}));
            now.depth += 1;
            Some(begun)
        });
        // From here on, a panic gives everything back.
        let unit = |news| Unit { db: self.clone(), done: false, news };
        if let Some(started) = inside {
            let unit = unit(live::held());
            must(started);
            return unit;
        }
        NOW.set(Some(Now { writer: None, depth: 0, db: self.clone() }));
        live::hold();
        unit(0)
    }
}

/// The writing connection, which always comes back.
struct Lent<'a>(&'a Database, Option<Connection>);

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        if let Some(writer) = self.1.take() {
            self.0.give_back(writer);
        }
    }
}

/// An answer or action that changes the database. It has the writing connection from
/// the first moment that it uses the database. Live news that it sends waits
/// until everything is stored. When nobody says it worked, nothing happened.
#[must_use]
pub struct Unit {
    db: Database,
    done: bool,
    /// How much news was waiting when this started.
    news: usize,
}

impl Unit {
    /// Keeps the changes when it worked, or else forgets them.
    pub fn end(mut self, worked: bool) {
        if worked {
            must(self.keep());
        }
    }

    fn keep(&mut self) -> Result<(), String> {
        let whole = NOW.with_borrow_mut(|now| {
            let now = now.as_mut().expect("we are in a unit");
            let sql = if now.depth == 0 { "COMMIT" } else { "RELEASE unit" };
            if let Some(writer) = &mut now.writer {
                writer.run(sql, &[], |_| {})?;
            }
            Ok::<bool, String>(now.depth == 0)
        })?;
        self.done = true;
        if whole {
            // The next one can only store something after this, so the news is in
            // the same order as what was stored.
            live::let_go();
        }
        self.leave();
        Ok(())
    }

    /// Goes back to the unit around this one, or gives the connection back.
    fn leave(&self) {
        let now = NOW.with_borrow_mut(|now| match now {
            Some(inner) if inner.depth > 0 => {
                inner.depth -= 1;
                None
            }
            _ => now.take(),
        });
        if let Some(writer) = now.and_then(|now| now.writer) {
            self.db.give_back(writer);
        }
    }
}

impl Drop for Unit {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        // When SQLite gave up itself there is nothing left to undo, and it says so.
        NOW.with_borrow_mut(|now| {
            let now = now.as_mut().expect("we are in a unit");
            let undo: &[&'static str] =
                if now.depth == 0 { &["ROLLBACK"] } else { &["ROLLBACK TO unit", "RELEASE unit"] };
            if let Some(writer) = &mut now.writer {
                for sql in undo {
                    let _ = writer.run(sql, &[], |_| {});
                }
            }
            live::forget(self.news, now.depth == 0);
        });
        self.leave();
    }
}

/// Makes the table, or makes the one that is there fit the type. Nothing that was
/// stored is removed: a field that is gone from the type stays in the file. Gives
/// back whether the table is new.
fn fit(c: &mut Connection, table: &Table) -> Result<bool, String> {
    let name = table.name;
    let mut new = true;
    c.run_once(&format!("PRAGMA table_info(\"{name}\")"), |_| new = false)?;
    let column = |c: &Column| {
        let start = match c.kind.empty() {
            Some(empty) if !c.optional => format!(" DEFAULT {empty}"),
            _ => String::new(),
        };
        format!("\"{}\" {}{start}", c.name, c.kind.sql())
    };
    let columns: String = table.columns.iter().map(|c| format!(", {}", column(c))).collect();
    // `AUTOINCREMENT`: the id of something that was removed is never used again.
    c.run_once(
        &format!("CREATE TABLE IF NOT EXISTS \"{name}\" (\"id\" INTEGER PRIMARY KEY AUTOINCREMENT{columns})"),
        |_| {},
    )?;
    // What is there: name, kind, and whether it has a start value.
    let mut there: Vec<(String, String, bool)> = Vec::new();
    c.run_once(&format!("PRAGMA table_info(\"{name}\")"), |row| {
        there.push((row.text(1).into_owned(), row.text(2).into_owned(), !row.is_null(4)));
    })?;
    let mut some = false;
    c.run_once(&format!("SELECT 1 FROM \"{name}\" LIMIT 1"), |_| some = true)?;
    for new in table.columns {
        let needed = some && !new.optional;
        let field = new.name;
        let Some((_, kind, has_start)) =
            there.iter().find(|(n, _, _)| n.eq_ignore_ascii_case(field))
        else {
            if needed && new.kind.empty().is_none() {
                return Err(format!(
                    "`{field}` is new, and what is in `{name}` already has no value for it; make it `optional`"
                ));
            }
            c.run_once(&format!("ALTER TABLE \"{name}\" ADD COLUMN {}", column(new)), |_| {})?;
            continue;
        };
        if kind != new.kind.sql() {
            return Err(format!(
                "`{field}` in `{name}` was stored as another type; give the field a new name, or remove the file to start again"
            ));
        }
        if needed && !has_start {
            // It was optional before.
            let missing = format!("\"{name}\" WHERE \"{field}\" IS NULL");
            if let Some(empty) = new.kind.empty() {
                c.run_once(&format!("UPDATE \"{name}\" SET \"{field}\" = {empty} WHERE \"{field}\" IS NULL"), |_| {})?;
            } else {
                let mut without = false;
                c.run_once(&format!("SELECT 1 FROM {missing} LIMIT 1"), |_| without = true)?;
                if without {
                    return Err(format!(
                        "`{field}` is not optional any more, and something in `{name}` has no value for it"
                    ));
                }
            }
        }
    }
    fit_indexes(c, table)?;
    Ok(new)
}

/// Makes what is needed to search fast, and removes what is not needed any more.
fn fit_indexes(c: &mut Connection, table: &Table) -> Result<(), String> {
    let name = table.name;
    let start = format!("blast:{name}:");
    let mut old = Vec::new();
    c.run_once(&format!("PRAGMA index_list(\"{name}\")"), |row| {
        let index = row.text(1).into_owned();
        if index.starts_with(&start) {
            old.push(index);
        }
    })?;
    let wanted: Vec<String> =
        table.indexes.iter().map(|fields| format!("{start}{}", fields.join(","))).collect();
    for index in old.iter().filter(|i| !wanted.contains(i)) {
        c.run_once(&format!("DROP INDEX \"{index}\""), |_| {})?;
    }
    for (index, fields) in wanted.iter().zip(table.indexes) {
        c.run_once(
            &format!(
                "CREATE INDEX IF NOT EXISTS \"{index}\" ON \"{name}\" (\"{}\")",
                fields.join("\", \"")
            ),
            |_| {},
        )?;
    }
    Ok(())
}
