//! `database ChatData`: lists that stay when the server stops.
//!
//! An answer or action that changes something is a [`Unit`]: it has a connection until it is
//! done, and everything it changed is stored together, or nothing is. A request stays on one
//! thread (or fiber), so that thread remembers its unit: every class that is used on the
//! way takes part in it by itself.
//!
//! Units always do the same as when they came one by one:
//! - SQLite lets one change at a time in, while everyone goes on reading. So there is one
//!   connection that writes, and there are as many that read as needed.
//! - Other databases let units work at the same time, and notice when that gives something
//!   else. Then one of them starts again ([`trying`]), and the visitor only waits a bit
//!   longer. A unit that cannot start again, because it asked another server something,
//!   works alone.

use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
#[cfg(any(feature = "far", feature = "own-azure"))]
use std::time::{Duration, Instant};

use marteko::json::JsonValue;

use crate::link::{Done, Link, Row, Trouble};
use crate::live;
use crate::login::Password;
#[cfg(feature = "own")]
use crate::own;
use crate::place::Place;
#[cfg(feature = "far")]
use crate::{place::Address, pool::{Got, Pool}};
use crate::question::{ColumnKind, Question, Table, Value, What};
use crate::sql::Dialect;
use crate::{sqlite, tables, trace};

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
        Value::Boolean(*self)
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
    dialect: Dialect,
    from: From,
}

/// Where the connections come from.
#[allow(clippy::large_enum_variant)] // There is one for the whole program.
enum From {
    File {
        file: String,
        /// `None` while someone has it.
        writer: Mutex<Option<Link>>,
        back: Condvar,
        readers: Mutex<Vec<Link>>,
    },
    #[cfg(feature = "far")]
    Far { address: Address, pool: Pool<Link> },
    /// In this program. A connection costs nothing there.
    #[cfg(feature = "own")]
    Own(Arc<own::Store>),
    /// MartekoDB on another computer. `client.rs` keeps the connections.
    #[cfg(feature = "own-far")]
    OwnFar(Arc<own::far::Server>),
}

const MEMORY: &str = ":memory:";
/// A connection that did nothing for so long can be closed by the other side.
#[cfg(feature = "far")]
const FRESH: Duration = Duration::from_secs(1);
/// How long a server waits at its start for a database that is not there yet.
#[cfg(any(feature = "far", feature = "own-azure"))]
const START: Duration = Duration::from_secs(30);

thread_local! {
    /// The unit that this thread is in.
    static NOW: RefCell<Option<Now>> = const { RefCell::new(None) };
    /// Can what this thread does start again? Then: how often did it do that already?
    static TRIED: Cell<Option<u32>> = const { Cell::new(None) };
}

pub(crate) struct Now {
    /// `None` until the unit uses the database: what it does before that, like
    /// making a password unreadable, keeps nobody waiting.
    link: Option<Link>,
    /// Units inside units: an action that an answer runs. With a `link`, every one
    /// of them has its own savepoint.
    depth: usize,
    /// It cannot start again: it changes something that is not in the database.
    alone: bool,
    /// Who gets the connection back.
    db: Database,
}

/// What `together.rs` takes along when this thread goes on with something else.
pub(crate) type Here = (Option<Now>, Option<u32>);

pub(crate) fn swap(here: Here) -> Here {
    (NOW.replace(here.0), TRIED.replace(here.1))
}

/// Says that all of it must start again. Not an error: nobody sees it.
struct Again {
    /// It waited too long for another unit, so the next time it works alone.
    waited: bool,
}

/// From this time on, a unit works alone, so nobody gets in its way.
pub(crate) const ALONE_AFTER: u32 = 3;
pub(crate) const MAX_TRIES: u32 = 6;

/// Does something that can start again when the database asks for that. Only what it does
/// in the database counts, and that did not happen then.
pub(crate) fn trying<T>(work: impl Fn() -> T) -> T {
    let mut count = 0;
    loop {
        TRIED.set(Some(count));
        let done = catch_unwind(AssertUnwindSafe(&work));
        TRIED.set(None);
        match done {
            Ok(done) => return done,
            // `give_up` stops this after a few times.
            Err(panic) => match panic.downcast::<Again>() {
                Ok(again) if again.waited => count = ALONE_AFTER.max(count + 1),
                Ok(_) => count += 1,
                Err(panic) => resume_unwind(panic),
            },
        }
    }
}

/// This thread is going to wait for another server. Whatever that one does cannot be
/// undone here, so what the units did until now is stored, and others can write.
/// When they use the database again, they start again.
pub(crate) fn pause() {
    let db = NOW.with_borrow(|now| now.as_ref().map(|now| now.db.clone()));
    if let Some(db) = db {
        let stored = with_now(|now| now.link.as_mut().map_or(Ok(()), Link::commit));
        stored.unwrap_or_else(|trouble| db.give_up(trouble));
        // Before the next one can store something: see `Unit::end`.
        live::send_now();
        db.release();
    }
    TRIED.set(None);
}

/// Waiting can give this thread to someone else, so the unit is not in its place then.
fn with_now<T>(work: impl FnOnce(&mut Now) -> T) -> T {
    struct Back(Option<Now>);
    impl Drop for Back {
        fn drop(&mut self) {
            NOW.set(self.0.take());
        }
    }
    let mut now = Back(NOW.take());
    work(now.0.as_mut().expect("we are in a unit"))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Something is wrong with the file, the disk or the other computer. The visitor gets
/// status 500, and whoever runs the server sees why.
fn fail(trouble: &Trouble) -> ! {
    panic!("the database says: {}", trouble.text)
}

fn open_file(file: &str) -> Done<Link> {
    let mut connection = sqlite::Connection::open(file)?;
    // With a log next to the file, reading and writing do not wait for each other.
    // After a power cut the last changes can be gone, but the file is never broken.
    for sql in ["PRAGMA journal_mode = WAL", "PRAGMA synchronous = NORMAL"] {
        connection.run_once(sql, |_| {})?;
    }
    Ok(Link::File(connection))
}

/// What to store for a new item. Without an id, the database makes one.
fn new_values<T: Stored>(item: &T) -> Vec<Value<'_>> {
    let mut values = item.values();
    if let Value::Whole(0) = values[0] {
        values[0] = Value::Null;
    }
    values
}

/// Stores a new item, and gives back its id.
fn insert<T: Stored>(c: &mut Link, q: &'static Question, item: &T) -> Done<i64> {
    c.add(q, &new_values(item))
}

/// Where a MartekoDB on this computer is.
#[cfg(feature = "own")]
pub(crate) fn own_folder(name: &str) -> std::path::PathBuf {
    Path::new(&std::env::var("MARTEKO_DATA").unwrap_or_default()).join(format!("{name}.data"))
}

/// A database that gets its first items.
pub struct First<'a>(&'a mut Link);

/// The first items of a new list.
pub fn fill<T: Stored>(first: &mut First, q: &'static Question, items: Vec<T>) -> Result<(), String> {
    items.iter().try_for_each(|item| insert(first.0, q, item).map(|_| ()).map_err(|t| t.text))
}

/// Makes every table fit. When this fails, nothing has changed.
fn prepare(c: &mut Link, all: &[Table], first_items: bool) -> Done<()> {
    tables::prepare(c, all)?;
    for table in all {
        let new = tables::fit(c, table)?;
        // A test says itself what it needs.
        if new && first_items {
            start(c, table)?;
        }
    }
    Ok(())
}

/// Puts the first items in a new list.
fn start(c: &mut Link, table: &Table) -> Done<()> {
    if let Some(start) = table.start {
        start(&mut First(c)).map_err(|e| format!("the first items do not fit in `{}`: {e}", table.name))?;
    }
    Ok(())
}

impl Database {
    /// SQLite has the file `<name>.db` in the folder `MARTEKO_DATA`, or in the folder where
    /// the server is started. Makes it when it is not there.
    pub fn open(name: &str, tables: &[Table], place: &Place) -> Database {
        let stop = |what: String, e: Trouble| -> ! {
            eprintln!("error: cannot use the database {what}: {}", e.text);
            std::process::exit(1);
        };
        match place {
            Place::Sqlite => {
                let folder = std::env::var("MARTEKO_DATA").unwrap_or_default();
                let file = Path::new(&folder).join(format!("{name}.db"));
                Database::open_file(&file.to_string_lossy(), tables)
                    .unwrap_or_else(|e| stop(file.display().to_string(), e))
            }
            #[cfg(feature = "postgres")]
            Place::Postgres(address) => Address::read(address, 5432)
                .map_err(Trouble::from)
                .and_then(|address| Database::open_far(address, Dialect::Postgres, tables))
                .unwrap_or_else(|e| stop(name.into(), e)),
            #[cfg(feature = "sqlserver")]
            Place::SqlServer(address) => Address::read(address, 1433)
                .map_err(Trouble::from)
                .and_then(|address| Database::open_far(address, Dialect::SqlServer, tables))
                .unwrap_or_else(|e| stop(name.into(), e)),
            #[cfg(feature = "mongodb")]
            Place::MongoDb(address) => Address::mongo(address)
                .map_err(Trouble::from)
                .and_then(|address| Database::open_far(address, Dialect::MongoDb, tables))
                .unwrap_or_else(|e| stop(name.into(), e)),
            #[cfg(feature = "own")]
            Place::Marteko(memory) => {
                let folder = own_folder(name);
                Database::open_own(&folder, tables, *memory).unwrap_or_else(|e| stop(folder.display().to_string(), e))
            }
            #[cfg(feature = "own-azure")]
            Place::MartekoAzure(address, memory) => Database::open_azure(address, name, tables, *memory).unwrap_or_else(|e| stop(name.into(), e)),
            #[cfg(feature = "own-far")]
            Place::MartekoFar(address) => own::far::Server::new(address)
                .map_err(Trouble::from)
                .and_then(|server| Database::open_own_far(server, tables))
                .unwrap_or_else(|e| stop(name.into(), e)),
            #[cfg(not(all(feature = "postgres", feature = "sqlserver", feature = "mongodb", feature = "own-azure", feature = "own-far")))]
            _ => stop(name.into(), "this program was made without that kind of database".to_string().into()),
        }
    }

    /// Makes a copy of everything, every time that app.settings says.
    #[cfg(feature = "own")]
    pub fn keep_backups(&self, name: &str, backups: Option<own::backup::Backups>) {
        if let (Some(backups), From::Own(store)) = (backups, &self.0.from)
            && let Err(e) = backups.start_for(name, store)
        {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }

    /// An empty database that nobody else sees: for a test.
    pub fn in_memory(tables: &[Table]) -> Database {
        Database::open_file(MEMORY, tables).unwrap_or_else(|e| fail(&e))
    }

    pub(crate) fn open_file(file: &str, tables: &[Table]) -> Done<Database> {
        let mut writer = open_file(file)?;
        writer.begin(true)?;
        prepare(&mut writer, tables, file != MEMORY)?;
        writer.commit()?;
        let from = From::File {
            file: file.to_string(),
            writer: Mutex::new(Some(writer)),
            back: Condvar::new(),
            readers: Mutex::default(),
        };
        Ok(Database(Arc::new(Inner { dialect: Dialect::Sqlite, from })))
    }

    #[cfg(feature = "far")]
    pub(crate) fn open_far(address: Address, dialect: Dialect, tables: &[Table]) -> Done<Database> {
        let link = patiently(&address.host, || open_link(&address, dialect).and_then(|link| set_up(link, tables)))?;
        let pool = Pool::new(address.most);
        // As if someone had opened it.
        pool.take();
        pool.give_back(link);
        Ok(Database(Arc::new(Inner { dialect, from: From::Far { address, pool } })))
    }

    #[cfg(feature = "own")]
    pub(crate) fn open_own(folder: &Path, tables: &[Table], memory: Option<usize>) -> Done<Database> {
        Database::fill_own(own::Store::open(folder, tables, memory)?, tables)
    }

    #[cfg(feature = "own-azure")]
    pub(crate) fn open_azure(address: &str, name: &str, tables: &[Table], memory: Option<usize>) -> Done<Database> {
        patiently("Azure", || own::Store::open_azure(address, name, tables, memory).and_then(|opened| Database::fill_own(opened, tables)))
    }

    #[cfg(feature = "own-far")]
    pub(crate) fn open_own_far(server: own::far::Server, tables: &[Table]) -> Done<Database> {
        let server = Arc::new(server);
        patiently(server.place(), || {
            let new = server.lists(tables, None)?;
            if new.is_empty() {
                return Ok(());
            }
            let mut link = Link::OwnFar(Box::new(own::far::Connection::collecting(&server)));
            tables.iter().filter(|t| new.iter().any(|n| n == t.name)).try_for_each(|table| start(&mut link, table))?;
            if let Link::OwnFar(first) = &link {
                server.lists(tables, Some(first))?;
            }
            Ok(())
        })?;
        Ok(Database(Arc::new(Inner { dialect: Dialect::Marteko, from: From::OwnFar(server) })))
    }

    #[cfg(feature = "own")]
    fn fill_own(own::Opened { store, unit, new }: own::Opened, tables: &[Table]) -> Done<Database> {
        let mut link = Link::Own(unit);
        new.into_iter().try_for_each(|at| start(&mut link, &tables[at]))?;
        link.commit()?;
        Ok(Database(Arc::new(Inner { dialect: Dialect::Marteko, from: From::Own(store) })))
    }

    #[cfg(feature = "screen")]
    pub(crate) fn dialect(&self) -> Dialect {
        self.0.dialect
    }

    /// When it is a MartekoDB in this program.
    #[cfg(feature = "screen")]
    pub(crate) fn own_store(&self) -> Option<&Arc<own::Store>> {
        if let From::Own(store) = &self.0.from { Some(store) } else { None }
    }

    /// For one use, or for a unit. Waits when others have all of them.
    pub(crate) fn take(&self, writes: bool) -> Done<Link> {
        match &self.0.from {
            // What is in memory belongs to one connection, so that one reads too.
            From::File { file, writer, back, .. } if writes || file == MEMORY => {
                let mut writer = lock(writer);
                loop {
                    match writer.take() {
                        Some(link) => return Ok(link),
                        None => writer = back.wait(writer).unwrap_or_else(PoisonError::into_inner),
                    }
                }
            }
            From::File { file, readers, .. } => {
                let reader = lock(readers).pop();
                reader.map_or_else(|| open_file(file), Ok)
            }
            #[cfg(feature = "far")]
            From::Far { address, pool } => {
                /// Also when someone else says that we must stop.
                struct Place<'a>(&'a Pool<Link>);
                impl Drop for Place<'_> {
                    fn drop(&mut self) {
                        self.0.gone();
                    }
                }
                if let Got::Open(mut link, used) = pool.take()
                    && (used.elapsed() < FRESH || link.is_open())
                {
                    return Ok(link);
                }
                let place = Place(pool);
                let link = open_link(address, self.0.dialect)?;
                std::mem::forget(place);
                Ok(link)
            }
            #[cfg(feature = "own")]
            From::Own(store) => Ok(Link::Own(own::Connection::new(store))),
            #[cfg(feature = "own-far")]
            From::OwnFar(server) => Ok(Link::OwnFar(Box::new(own::far::Connection::new(server)))),
        }
    }

    pub(crate) fn give_back(&self, link: Link, writes: bool) {
        match &self.0.from {
            From::File { file, writer, back, .. } if writes || file == MEMORY => {
                *lock(writer) = Some(link);
                back.notify_one();
            }
            From::File { readers, .. } => lock(readers).push(link),
            #[cfg(feature = "far")]
            From::Far { pool, .. } => {
                if link.is_good() {
                    pool.give_back(link);
                } else {
                    drop(link);
                    pool.gone();
                }
            }
            #[cfg(feature = "own")]
            From::Own(_) => drop(link),
            #[cfg(feature = "own-far")]
            From::OwnFar(_) => drop(link),
        }
    }

    fn is_far(&self) -> bool {
        #[cfg(feature = "own-far")]
        if matches!(self.0.from, From::OwnFar(_)) {
            return true;
        }
        #[cfg(feature = "far")]
        return matches!(self.0.from, From::Far { .. });
        #[cfg(not(feature = "far"))]
        false
    }

    /// The unit does not need its connection any more.
    fn release(&self) {
        let link = NOW.with_borrow_mut(|now| now.as_mut().and_then(|now| now.link.take()));
        if let Some(link) = link {
            self.give_back(link, true);
        }
    }

    /// Nobody knows what the connection of the unit is doing.
    fn throw_away(&self) {
        let link = NOW.with_borrow_mut(|now| now.as_mut().and_then(|now| now.link.take()));
        if link.is_some() {
            drop(link);
            #[cfg(feature = "far")]
            if let From::Far { pool, .. } = &self.0.from {
                pool.gone();
            }
        }
    }

    /// A unit did not work. Others do not have to wait for that.
    fn give_up(&self, trouble: Trouble) -> ! {
        let ended = with_now(|now| now.link.as_mut().is_none_or(|link| link.rollback().is_ok()));
        if ended || !self.is_far() {
            self.release();
        } else {
            self.throw_away();
        }
        if trouble.again && TRIED.get().is_some_and(|n| n < MAX_TRIES) {
            resume_unwind(Box::new(Again { waited: trouble.waited }));
        }
        fail(&trouble)
    }

    /// The connection of a unit.
    fn begun<'a>(&self, now: &'a mut Now) -> Done<&'a mut Link> {
        if now.link.is_none() {
            let mut lent = Lent { db: self, link: Some(self.take(true)?), writes: true };
            let link = lent.link.as_mut().expect("just taken");
            let alone = now.alone || TRIED.get().is_none_or(|n| n >= ALONE_AFTER);
            link.begin(alone)?;
            // After a pause, the units that were there already are still inside.
            for depth in 1..=now.depth {
                link.save(depth)?;
            }
            now.link = lent.link.take();
        }
        Ok(now.link.as_mut().expect("just taken"))
    }

    /// Runs `work` in the unit of this thread, or else on its own.
    fn with<T>(&self, writes: bool, mut work: impl FnMut(&mut Link) -> Done<T>) -> T {
        if NOW.with_borrow(Option::is_some) {
            // `work` only talks to the database, so it never gets here again.
            let done = with_now(|now| self.begun(now).and_then(&mut work));
            return done.unwrap_or_else(|trouble| self.give_up(trouble));
        }
        let mut tried = false;
        loop {
            let done = self.take(writes).and_then(|link| {
                let mut lent = Lent { db: self, link: Some(link), writes };
                let link = lent.link.as_mut().expect("it is only taken at the end");
                let done = work(link)?;
                link.finish()?;
                Ok(done)
            });
            match done {
                Ok(done) => return done,
                // To ask something twice is fine, and to change something twice is not.
                Err(trouble) if trouble.again && !writes && !tried => tried = true,
                Err(trouble) => fail(&trouble),
            }
        }
    }

    /// The items that a question gives.
    pub fn select<T: Stored>(&self, q: &'static Question, values: &[Value]) -> Vec<T> {
        if q.asks_nothing(values) {
            return Vec::new();
        }
        let _span = trace::database(self.0.dialect, q);
        self.with(false, |c| {
            let mut found = Vec::new();
            c.ask(q, values, |row| found.push(T::read(row)))?;
            Ok(found)
        })
    }

    /// Runs one compiler-generated joined read when the connection supports it.
    #[doc(hidden)]
    pub fn database_match<T>(
        &self,
        first: &'static Table,
        steps: &'static [crate::MatchStep],
        read: impl Fn(&Row) -> T,
    ) -> Option<Vec<T>> {
        self.with(false, |c| {
            let mut found = Vec::new();
            let supported = c.match_rows(first, steps, |row| found.push(read(row)))?;
            Ok(supported.then_some(found))
        })
    }

    /// The first item, if there is one.
    pub fn find<T: Stored>(&self, q: &'static Question, values: &[Value]) -> Option<T> {
        let _span = trace::database(self.0.dialect, q);
        self.with(false, |c| {
            let mut found = None;
            c.ask(q, values, |row| found = Some(T::read(row)))?;
            Ok(found)
        })
    }

    /// A question that gives one number.
    pub fn number(&self, q: &'static Question, values: &[Value]) -> i64 {
        let _span = trace::database(self.0.dialect, q);
        self.with(false, |c| {
            let mut found = 0;
            c.ask(q, values, |row| found = row.whole(0))?;
            Ok(found)
        })
    }

    /// What `read` makes of each row of a [`What::Groups`](crate::question::What::Groups).
    pub fn groups<T>(&self, q: &'static Question, values: &[Value], read: impl Fn(&Row) -> T) -> Vec<T> {
        self.groups_checked(q, values, read).expect("a single-key query is supported")
    }

    /// Old standalone servers cannot decode the extended grouping fields.
    #[doc(hidden)]
    pub fn groups_checked<T>(&self, q: &'static Question, values: &[Value], read: impl Fn(&Row) -> T) -> Option<Vec<T>> {
        let _span = trace::database(self.0.dialect, q);
        self.with(false, |c| {
            let mut found = Vec::new();
            let result = c.ask(q, values, |row| found.push(read(row)));
            #[cfg(feature = "own-far")]
            if matches!(c, Link::OwnFar(_)) && (!q.keys.is_empty() || !q.extrema.is_empty())
                && result.as_ref().is_err_and(|e| !e.again && e.text == "this is not a question")
            {
                return Ok(None);
            }
            result?;
            Ok(Some(found))
        })
    }

    /// `add message to messages`. Without an id yet, it gets one.
    pub fn add<T: Stored>(&self, q: &'static Question, item: &mut T) {
        let _span = trace::database(self.0.dialect, q);
        let id = self.with(true, |c| insert(c, q, item));
        *item.id() = id as u64;
    }

    /// Stores an item whose generated id is not used by the program. Remote SQL writes can
    /// wait in the current unit and travel together, instead of waiting for every id.
    #[doc(hidden)]
    pub fn add_without_id<T: Stored>(&self, q: &'static Question, item: &T) {
        let _span = trace::database(self.0.dialect, q);
        let values = new_values(item);
        let can_queue = NOW.with_borrow(Option::is_some)
            && matches!(self.0.dialect, Dialect::Postgres | Dialect::SqlServer)
            && matches!(values.first(), Some(Value::Null));
        self.with(true, |c| {
            if can_queue { c.add_without_id(q, &values) } else { c.add(q, &values).map(drop) }
        });
    }

    /// The same, when the answer does nothing after it that can go wrong or that needs the
    /// database. So it can be stored at once.
    pub fn add_last<T: Stored>(&self, q: &'static Question, item: &mut T) {
        #[cfg(feature = "far")]
        if self.is_far() && NOW.with_borrow(|now| now.as_ref().is_some_and(|now| now.depth == 0)) {
            let _span = trace::database(self.0.dialect, q);
            let values = new_values(item);
            let added = with_now(|now| self.begun(now).and_then(|link| link.add_last(q, &values)));
            drop(values);
            *item.id() = added.unwrap_or_else(|trouble| self.give_up(trouble)) as u64;
            // `Unit::end` has nothing left to store.
            return self.release();
        }
        self.add(q, item);
    }

    /// `update message in messages`. When its id is not there, nothing changes.
    pub fn update<T: Stored>(&self, q: &'static Question, item: &T) {
        // With only an id, there is nothing to change.
        if !q.table.columns.is_empty() {
            self.change(q, &item.values());
        }
    }

    /// Changes something and gives nothing back.
    pub fn change(&self, q: &'static Question, values: &[Value]) {
        assert!(!q.scale, "use try_scale_decimal for a computed update");
        let _span = trace::database(self.0.dialect, q);
        self.with(true, |c| c.change(q, values));
    }

    /// One final database change can skip the wider list turn when its backend can keep the
    /// statement atomic on its own. Other connections keep the regular unit transaction.
    #[doc(hidden)]
    pub fn change_last(&self, q: &'static Question, values: &[Value]) {
        assert!(!q.scale, "use try_scale_decimal for a computed update");
        let _span = trace::database(self.0.dialect, q);
        if NOW.with_borrow(|now| now.as_ref().is_none_or(|now| now.depth != 0))
            || !matches!(self.0.dialect, Dialect::Postgres | Dialect::SqlServer | Dialect::MongoDb)
        {
            return self.change(q, values);
        }
        let changed = with_now(|now| {
            self.begun(now).and_then(|link| {
                link.change_last(q, values).and_then(|fast| {
                    if fast { Ok(true) } else { link.change(q, values).map(|()| false) }
                })
            })
        });
        match changed {
            Ok(true) => self.release(),
            Ok(false) => (),
            Err(trouble) => self.give_up(trouble),
        }
    }

    #[doc(hidden)]
    pub fn try_scale_decimal(&self, update: &'static Question, check: &'static Question, values: &[Value]) -> bool {
        if update.what != What::UpdateAll
            || check.what != What::Any
            || !std::ptr::eq(update.table, check.table)
            || update.set.len() != 1
            || update.set != check.set
            || !update.table.columns.iter().any(|column| column.name == update.set[0] && column.kind == ColumnKind::Decimal)
        {
            return false;
        }
        let [Value::Real(factor), filter @ ..] = values else { return false };
        if !factor.is_finite() {
            return false;
        }
        let guarded = matches!(self.0.dialect, Dialect::Postgres | Dialect::SqlServer | Dialect::MongoDb);
        if guarded {
            // Check a conservative range in the same unit as the update. PostgreSQL
            // rejects numeric overflow, SQL Server FLOAT can overflow, and MongoDB's
            // `$mul` must not turn a missing or non-numeric value into zero.
            if (*factor != 0.0 && !(1e-100..=1e100).contains(&factor.abs())) || NOW.with_borrow(Option::is_none) {
                return false;
            }
        } else if !matches!(self.0.dialect, Dialect::Sqlite | Dialect::Marteko) {
            return false;
        }
        let _span = trace::database(self.0.dialect, update);
        self.with(true, |link| {
            if guarded {
                let mut outside = false;
                link.ask(check, filter, |row| outside = row.whole(0) != 0)?;
                if outside {
                    return Ok(false);
                }
            }
            link.change(update, values)?;
            Ok(true)
        })
    }

    /// Starts something that is stored as a whole, or not at all.
    pub fn begin(&self) -> Unit {
        self.unit(false)
    }

    /// The same, for something that cannot start again: it also changes what the server
    /// keeps in memory.
    pub fn begin_once(&self) -> Unit {
        self.unit(true)
    }

    fn unit(&self, alone: bool) -> Unit {
        // Once there is a `Unit`, a panic gives everything back.
        let unit = |news| Unit { db: self.clone(), done: false, news };
        if NOW.with_borrow(Option::is_none) {
            NOW.set(Some(Now { link: None, depth: 0, alone, db: self.clone() }));
            live::hold();
            return unit(0);
        }
        let news = live::held();
        let saved = with_now(|now| {
            now.depth += 1;
            let depth = now.depth;
            now.link.as_mut().map_or(Ok(()), |link| link.save(depth))
        });
        let unit = unit(news);
        saved.unwrap_or_else(|trouble| self.give_up(trouble));
        unit
    }
}

/// The database can start at the same time as this server.
#[cfg(any(feature = "far", feature = "own-azure"))]
fn patiently<T>(place: &str, open: impl Fn() -> Done<T>) -> Done<T> {
    let until = Instant::now() + START;
    let mut told = false;
    loop {
        match open() {
            Err(e) if e.again && Instant::now() < until => {
                if !std::mem::replace(&mut told, true) {
                    println!("Waiting for the database at {place}: {}", e.text);
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            opened => return opened,
        }
    }
}

/// Another copy of this server can do this at the same time.
#[cfg(feature = "far")]
fn set_up(mut link: Link, tables: &[Table]) -> Done<Link> {
    link.begin_setup()?;
    prepare(&mut link, tables, true)?;
    link.commit()?;
    Ok(link)
}

#[cfg(feature = "far")]
#[cfg_attr(not(any(feature = "postgres", feature = "sqlserver", feature = "mongodb")), allow(unused_variables))]
pub(crate) fn open_link(address: &Address, dialect: Dialect) -> Done<Link> {
    match dialect {
        #[cfg(feature = "postgres")]
        Dialect::Postgres => Ok(Link::Postgres(Box::new(crate::postgres::Connection::open(address)?))),
        #[cfg(feature = "sqlserver")]
        Dialect::SqlServer => Ok(Link::SqlServer(Box::new(crate::sqlserver::Connection::open(address)?))),
        #[cfg(feature = "mongodb")]
        Dialect::MongoDb => Ok(Link::MongoDb(Box::new(crate::mongodb::Connection::open(address)?))),
        _ => unreachable!("`Database::open` knows which ones there are"),
    }
}

/// A connection, which always comes back.
struct Lent<'a> {
    db: &'a Database,
    link: Option<Link>,
    writes: bool,
}

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        if let Some(link) = self.link.take() {
            self.db.give_back(link, self.writes);
        }
    }
}

/// An answer or action that changes the database. It has a connection from the first moment
/// that it uses the database. Live news that it sends waits until everything is stored.
/// When nobody says it worked, nothing happened.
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
        let ended = with_now(|now| {
            let (depth, Some(link)) = (now.depth, &mut now.link) else {
                return Ok(());
            };
            match (worked, depth) {
                (true, 0) => link.commit(),
                (true, _) => link.release(depth),
                (false, 0) => link.rollback(),
                (false, _) => link.undo(depth),
            }
        });
        ended.unwrap_or_else(|trouble| self.db.give_up(trouble));
        self.done = true;
        let whole = NOW.with_borrow(|now| now.as_ref().is_some_and(|now| now.depth == 0));
        if !worked {
            live::forget(self.news, whole);
        } else if whole {
            // With SQLite the next one can only store something after this, so the news is
            // in the same order as what was stored.
            live::let_go();
            TRIED.set(None);
        }
        self.leave();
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
        if let Some(link) = now.and_then(|now| now.link) {
            self.db.give_back(link, true);
        }
    }
}

impl Drop for Unit {
    /// After `end` there is nothing to do. So this is a panic, and then nothing may wait:
    /// this thread cannot do something else now.
    fn drop(&mut self) {
        if self.done {
            return;
        }
        if self.db.is_far() {
            // The other side undoes everything when a connection closes.
            self.db.throw_away();
        }
        let whole = NOW.with_borrow_mut(|now| {
            let now = now.as_mut().expect("we are in a unit");
            if let Some(link) = &mut now.link {
                // When SQLite gave up itself there is nothing left to undo, and it says so.
                let _ = if now.depth == 0 { link.rollback() } else { link.undo(now.depth) };
            }
            now.depth == 0
        });
        live::forget(self.news, whole);
        self.leave();
    }
}
