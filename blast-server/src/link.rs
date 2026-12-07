//! One connection to a database, of any kind.

use std::borrow::Cow;

use crate::question::{Question, Value};
use crate::sql::Dialect;
#[cfg(feature = "postgres")]
use crate::postgres;
#[cfg(feature = "sqlserver")]
use crate::sqlserver;
use crate::sqlite;

/// Why the database did not do it.
#[derive(Debug)]
pub(crate) struct Trouble {
    pub text: String,
    /// Nothing happened, and it can work when the whole unit starts again: someone else
    /// was busy with the same items, or the connection is gone.
    pub again: bool,
}

impl From<String> for Trouble {
    fn from(text: String) -> Trouble {
        Trouble { text, again: false }
    }
}

pub(crate) type Done<T> = Result<T, Trouble>;

pub(crate) enum Link {
    File(sqlite::Connection),
    #[cfg(feature = "postgres")]
    Postgres(Box<postgres::Connection>),
    #[cfg(feature = "sqlserver")]
    SqlServer(Box<sqlserver::Connection>),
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
        }
    };
}

impl Link {
    pub fn dialect(&self) -> Dialect {
        match self {
            Link::File(_) => Dialect::Sqlite,
            #[cfg(feature = "postgres")]
            Link::Postgres(_) => Dialect::Postgres,
            #[cfg(feature = "sqlserver")]
            Link::SqlServer(_) => Dialect::SqlServer,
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
        }
    }

    /// A new item. Gives back its id.
    pub fn add(&mut self, q: &'static Question, values: &[Value]) -> Done<i64> {
        each!(self, c => Ok(c.add(q, values)?))
    }

    /// Changes something. In a unit, a database far away can wait with this until there is
    /// more to send. When it goes wrong, the next one hears it, or `commit`.
    pub fn change(&mut self, q: &'static Question, values: &[Value]) -> Done<()> {
        each!(self, c => Ok(c.change(q, values)?))
    }

    /// For other SQL, which runs once. Not for what comes from a visitor.
    pub fn run_once(&mut self, sql: &str, mut row: impl FnMut(&Row)) -> Done<()> {
        match self {
            Link::File(c) => Ok(c.run_once(sql, |r| row(&Row::File(r)))?),
            #[cfg(feature = "postgres")]
            Link::Postgres(c) => c.run_once(sql, |r| row(&Row::Postgres(r))),
            #[cfg(feature = "sqlserver")]
            Link::SqlServer(c) => c.run_once(sql, |r| row(&Row::SqlServer(r))),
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
