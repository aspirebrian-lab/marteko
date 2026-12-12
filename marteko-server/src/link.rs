//! One connection to a database, of any kind.

use std::borrow::Cow;

use crate::question::{Question, Value};
use crate::sql::Dialect;
#[cfg(feature = "postgres")]
use crate::postgres;
#[cfg(feature = "sqlserver")]
use crate::sqlserver;
#[cfg(feature = "mongodb")]
use crate::mongodb;
#[cfg(feature = "own")]
use crate::own;
use crate::sqlite;

/// Why the database did not do it.
#[derive(Debug)]
pub(crate) struct Trouble {
    pub text: String,
    /// Nothing happened, and it can work when the whole unit starts again: someone else
    /// was busy with the same items, or the connection is gone.
    pub again: bool,
    /// It waited too long for another unit. Maybe that one waits for this one too.
    pub waited: bool,
}

impl From<String> for Trouble {
    fn from(text: String) -> Trouble {
        Trouble { text, again: false, waited: false }
    }
}

pub(crate) type Done<T> = Result<T, Trouble>;

/// For a database on another computer.
#[cfg(any(feature = "postgres", feature = "sqlserver", feature = "mongodb", feature = "own-far"))]
pub(crate) use far::*;

#[cfg(any(feature = "postgres", feature = "sqlserver", feature = "mongodb", feature = "own-far"))]
mod far {
    use std::io::{self, ErrorKind};
    use std::time::Duration;

    use super::Trouble;

    /// How long it may take to reach the server.
    pub(crate) const REACH: Duration = Duration::from_secs(15);
    /// How long one question may take.
    pub(crate) const PATIENCE: Duration = Duration::from_secs(30);
    /// How long a unit waits for another one, in milliseconds. When two wait for each other, a
    /// server only sees that after a second, or 5. So whoever waits this long starts again.
    #[cfg(any(feature = "postgres", feature = "sqlserver"))]
    pub(crate) const MAX_WAIT: u32 = 250;
    /// How much memory a connection keeps.
    pub(crate) const KEEP_SPACE: usize = 64 * 1024;
    /// So many changes do not wait for the next question.
    pub(crate) const MAX_OWED: usize = 100;
    #[cfg(any(feature = "postgres", feature = "sqlserver"))]
    pub(crate) const MAX_WAITING: usize = 64 * 1024;

    /// The server did not answer, or not well.
    pub(crate) fn lost(e: &io::Error) -> Trouble {
        let late = matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock);
        let text = if late { "it takes too long".into() } else { format!("the connection is gone: {e}") };
        // What takes too long once will do that again.
        Trouble { text, again: !late, waited: false }
    }

    /// There is no connection yet.
    pub(crate) fn not_open(e: io::Error) -> Trouble {
        match e.kind() {
            ErrorKind::TimedOut | ErrorKind::WouldBlock => Trouble { text: "it does not answer".into(), again: true, waited: false },
            // This will not be better next time.
            ErrorKind::Other | ErrorKind::InvalidData | ErrorKind::InvalidInput => e.to_string().into(),
            _ => Trouble { text: e.to_string(), again: true, waited: false },
        }
    }
}

pub(crate) enum Link {
    File(sqlite::Connection),
    #[cfg(feature = "postgres")]
    Postgres(Box<postgres::Connection>),
    #[cfg(feature = "sqlserver")]
    SqlServer(Box<sqlserver::Connection>),
    #[cfg(feature = "mongodb")]
    MongoDb(Box<mongodb::Connection>),
    #[cfg(feature = "own")]
    Own(own::Connection),
    #[cfg(feature = "own-far")]
    OwnFar(Box<own::far::Connection>),
}

/// Does the same with every kind.
macro_rules! each {
    ($link:expr, $c:ident => $do:expr) => {
        match $link {
            Link::File($c) => $do,
            #[cfg(feature = "postgres")]
            Link::Postgres($c) => $do,
            #[cfg(feature = "sqlserver")]
            Link::SqlServer($c) => $do,
            #[cfg(feature = "mongodb")]
            Link::MongoDb($c) => $do,
            #[cfg(feature = "own")]
            Link::Own($c) => $do,
            #[cfg(feature = "own-far")]
            Link::OwnFar($c) => $do,
        }
    };
}

impl Link {
    pub fn match_rows(
        &mut self,
        first: &'static crate::Table,
        steps: &[crate::MatchStep],
        mut row: impl FnMut(&Row),
    ) -> Done<bool> {
        let dialect = match self {
            Self::File(_) => crate::sql::Dialect::Sqlite,
            #[cfg(feature = "postgres")]
            Self::Postgres(c) => {
                let sql = crate::sql::Dialect::Postgres.match_words(first, steps);
                c.match_once(&sql, |r| row(&Row::Postgres(r)))?;
                return Ok(true);
            }
            #[cfg(feature = "sqlserver")]
            Self::SqlServer(c) => {
                if 1 + first.columns.len() + steps.iter().map(|s| 1 + s.table.columns.len()).sum::<usize>() > 1024 {
                    return Ok(false);
                }
                let sql = crate::sql::Dialect::SqlServer.match_words(first, steps);
                c.match_once(&sql, |r| row(&Row::SqlServer(r)))?;
                return Ok(true);
            }
            #[cfg(feature = "mongodb")]
            Self::MongoDb(c) => return c.match_rows(first, steps, |r| row(&Row::MongoDb(r))),
            #[cfg(feature = "own")]
            Self::Own(c) => return c.stored_match(first, steps, |r| row(&Row::Own(r))),
            #[cfg(feature = "own-far")]
            Self::OwnFar(c) => return c.match_rows(first, steps, |r| row(&Row::OwnFar(r))),
        };
        self.run_once(&dialect.match_words(first, steps), &mut row)?;
        Ok(true)
    }

    pub fn dialect(&self) -> Dialect {
        match self {
            Link::File(_) => Dialect::Sqlite,
            #[cfg(feature = "postgres")]
            Link::Postgres(_) => Dialect::Postgres,
            #[cfg(feature = "sqlserver")]
            Link::SqlServer(_) => Dialect::SqlServer,
            #[cfg(feature = "mongodb")]
            Link::MongoDb(_) => Dialect::MongoDb,
            #[cfg(feature = "own")]
            Link::Own(_) => Dialect::Marteko,
            #[cfg(feature = "own-far")]
            Link::OwnFar(_) => Dialect::Marteko,
        }
    }

    /// Calls `row` for every row that comes back.
    pub fn ask(&mut self, q: &'static Question, values: &[Value], mut row: impl FnMut(&Row)) -> Done<()> {
        match self {
            Link::File(c) => Ok(c.ask(q, values, |r| row(&Row::File(r)))?),
            #[cfg(feature = "postgres")]
            Link::Postgres(c) => c.ask(q, values, |r| row(&Row::Postgres(r))),
            #[cfg(feature = "sqlserver")]
            Link::SqlServer(c) => c.ask(q, values, |r| row(&Row::SqlServer(r))),
            #[cfg(feature = "mongodb")]
            Link::MongoDb(c) => c.ask(q, values, |r| row(&Row::MongoDb(r))),
            #[cfg(feature = "own")]
            Link::Own(c) => c.ask(q, values, |r| row(&Row::Own(r))),
            #[cfg(feature = "own-far")]
            Link::OwnFar(c) => c.ask(q, values, |r| row(&Row::OwnFar(r))),
        }
    }

    /// A new item. Gives back its id.
    pub fn add(&mut self, q: &'static Question, values: &[Value]) -> Done<i64> {
        each!(self, c => Ok(c.add(q, values)?))
    }

    /// Add an item whose generated id is unused. Remote SQL drivers can queue these writes.
    pub fn add_without_id(&mut self, q: &'static Question, values: &[Value]) -> Done<()> {
        match self {
            #[cfg(feature = "postgres")]
            Link::Postgres(c) => c.add_without_id(q, values),
            #[cfg(feature = "sqlserver")]
            Link::SqlServer(c) => c.add_without_id(q, values),
            _ => self.add(q, values).map(drop),
        }
    }

    /// A new item, and then the unit is done: that goes there and back once.
    #[cfg(feature = "far")]
    pub fn add_last(&mut self, q: &'static Question, values: &[Value]) -> Done<i64> {
        match self {
            Link::File(c) => {
                let id = c.add(q, values)?;
                c.commit()?;
                Ok(id)
            }
            #[cfg(feature = "postgres")]
            Link::Postgres(c) => c.add_last(q, values),
            #[cfg(feature = "sqlserver")]
            Link::SqlServer(c) => c.add_last(q, values),
            #[cfg(feature = "mongodb")]
            Link::MongoDb(c) => c.add_last(q, values),
            #[cfg(feature = "own")]
            Link::Own(_) => unreachable!("it is not far away"),
            #[cfg(feature = "own-far")]
            Link::OwnFar(c) => c.add_last(q, values),
        }
    }

    /// Changes something. In a unit, a database far away can wait with this until there is
    /// more to send. When it goes wrong, the next one hears it, or `commit`.
    pub fn change(&mut self, q: &'static Question, values: &[Value]) -> Done<()> {
        each!(self, c => Ok(c.change(q, values)?))
    }

    /// Runs one final database change without the wider unit lock when it is safe.
    /// Returns false when this connection cannot safely take that path.
    pub fn change_last(&mut self, q: &'static Question, values: &[Value]) -> Done<bool> {
        #[cfg(not(any(feature = "postgres", feature = "sqlserver", feature = "mongodb")))]
        let _ = (q, values);
        match self {
            #[cfg(feature = "postgres")]
            Link::Postgres(c) => c.change_last(q, values),
            #[cfg(feature = "sqlserver")]
            Link::SqlServer(c) => c.change_last(q, values),
            #[cfg(feature = "mongodb")]
            Link::MongoDb(c) => c.change_last(q, values),
            _ => Ok(false),
        }
    }

    /// For other SQL, which runs once. Not for what comes from a visitor.
    pub fn run_once(&mut self, sql: &str, mut row: impl FnMut(&Row)) -> Done<()> {
        match self {
            Link::File(c) => Ok(c.run_once(sql, |r| row(&Row::File(r)))?),
            #[cfg(feature = "postgres")]
            Link::Postgres(c) => c.run_once(sql, |r| row(&Row::Postgres(r))),
            #[cfg(feature = "sqlserver")]
            Link::SqlServer(c) => c.run_once(sql, |r| row(&Row::SqlServer(r))),
            #[cfg(feature = "mongodb")]
            Link::MongoDb(_) => unreachable!("it has no SQL"),
            #[cfg(feature = "own")]
            Link::Own(_) => unreachable!("it has no SQL"),
            #[cfg(feature = "own-far")]
            Link::OwnFar(_) => unreachable!("it has no SQL"),
        }
    }

    /// Starts a unit. `alone`: no other one is busy until it ends.
    pub fn begin(&mut self, alone: bool) -> Done<()> {
        each!(self, c => Ok(c.begin(alone)?))
    }

    /// Starts to make the tables. Only one program at a time does that.
    #[cfg(feature = "far")]
    pub fn begin_setup(&mut self) -> Done<()> {
        each!(self, c => Ok(c.begin_setup()?))
    }

    /// Waits until everything is done.
    pub fn finish(&mut self) -> Done<()> {
        each!(self, c => Ok(c.finish()?))
    }

    /// Can the next one use it?
    #[cfg(feature = "far")]
    pub fn is_good(&self) -> bool {
        each!(self, c => c.is_good())
    }

    /// After a while without work: is the other side still there?
    #[cfg(feature = "far")]
    pub fn is_open(&mut self) -> bool {
        each!(self, c => c.is_open())
    }

    pub fn commit(&mut self) -> Done<()> {
        each!(self, c => Ok(c.commit()?))
    }

    pub fn rollback(&mut self) -> Done<()> {
        each!(self, c => Ok(c.rollback()?))
    }

    /// Starts a unit inside a unit. `depth` is 1 for the first one.
    pub fn save(&mut self, depth: usize) -> Done<()> {
        each!(self, c => Ok(c.save(depth)?))
    }

    /// Such a unit worked.
    pub fn release(&mut self, depth: usize) -> Done<()> {
        each!(self, c => Ok(c.release(depth)?))
    }

    /// Nothing of such a unit happened.
    pub fn undo(&mut self, depth: usize) -> Done<()> {
        each!(self, c => Ok(c.undo(depth)?))
    }
}

/// A row that came back.
pub enum Row<'a> {
    #[doc(hidden)]
    File(&'a sqlite::Row<'a>),
    #[cfg(feature = "postgres")]
    #[doc(hidden)]
    Postgres(&'a postgres::Row<'a>),
    #[cfg(feature = "sqlserver")]
    #[doc(hidden)]
    SqlServer(&'a sqlserver::Row<'a>),
    #[cfg(feature = "mongodb")]
    #[doc(hidden)]
    MongoDb(&'a mongodb::Row<'a>),
    #[cfg(feature = "own")]
    #[doc(hidden)]
    Own(&'a own::Row<'a>),
    #[cfg(feature = "own-far")]
    #[doc(hidden)]
    OwnFar(&'a own::far::Row<'a>),
    #[doc(hidden)]
    Window(&'a Row<'a>, usize),
}

macro_rules! read {
    ($($(#[$doc:meta])* $name:ident: $t:ty),*) => {
        impl Row<'_> {
            $($(#[$doc])* pub fn $name(&self, i: usize) -> $t {
                match self {
                    Row::File(row) => row.$name(i),
                    #[cfg(feature = "postgres")]
                    Row::Postgres(row) => row.$name(i),
                    #[cfg(feature = "sqlserver")]
                    Row::SqlServer(row) => row.$name(i),
                    #[cfg(feature = "mongodb")]
                    Row::MongoDb(row) => row.$name(i),
                    #[cfg(feature = "own")]
                    Row::Own(row) => row.$name(i),
                    #[cfg(feature = "own-far")]
                    Row::OwnFar(row) => row.$name(i),
                    Row::Window(row, offset) => row.$name(offset + i),
                }
            })*
        }
    };
}

read!(
    is_null: bool,
    /// Also a Boolean: 1 or 0.
    whole: i64,
    real: f64,
    text: Cow<'_, str>
);

impl Row<'_> {
    /// Reads one table's columns in a compiler-generated join.
    #[doc(hidden)]
    pub fn match_item<T: crate::Stored>(&self, offset: usize) -> Option<T> {
        (!self.is_null(offset)).then(|| T::read(&Row::Window(self, offset)))
    }
}
