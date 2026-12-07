//! SQLite, which keeps a database in one file. Windows comes with it
//! (`winsqlite3.dll`); on other systems it becomes a part of the program.
//!
//! All `unsafe` code for databases is in this file. What keeps it right:
//! - Only one thread at a time has a [`Connection`]: everything needs `&mut`.
//! - The texts that SQLite borrows live longer than the [`Connection::run`] that
//!   lends them, and at its end SQLite forgets them.

use std::borrow::Cow;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::marker::PhantomData;
use std::ptr::{null, null_mut};
use std::slice;
use std::sync::Once;

// Only for its SQLite.
#[cfg(not(windows))]
use libsqlite3_sys as _;

#[repr(C)]
struct RawDb(c_void);
#[repr(C)]
struct RawStatement(c_void);

#[cfg_attr(windows, link(name = "winsqlite3", kind = "raw-dylib"))]
unsafe extern "C" {
    fn sqlite3_config(what: c_int, ...) -> c_int;
    fn sqlite3_open_v2(file: *const c_char, db: *mut *mut RawDb, flags: c_int, vfs: *const c_char) -> c_int;
    fn sqlite3_close_v2(db: *mut RawDb) -> c_int;
    fn sqlite3_errmsg(db: *mut RawDb) -> *const c_char;
    fn sqlite3_busy_timeout(db: *mut RawDb, ms: c_int) -> c_int;
    fn sqlite3_last_insert_rowid(db: *mut RawDb) -> i64;
    fn sqlite3_prepare_v3(
        db: *mut RawDb,
        sql: *const c_char,
        len: c_int,
        flags: u32,
        statement: *mut *mut RawStatement,
        rest: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_finalize(s: *mut RawStatement) -> c_int;
    fn sqlite3_step(s: *mut RawStatement) -> c_int;
    fn sqlite3_reset(s: *mut RawStatement) -> c_int;
    fn sqlite3_clear_bindings(s: *mut RawStatement) -> c_int;
    fn sqlite3_bind_null(s: *mut RawStatement, i: c_int) -> c_int;
    fn sqlite3_bind_int64(s: *mut RawStatement, i: c_int, value: i64) -> c_int;
    fn sqlite3_bind_double(s: *mut RawStatement, i: c_int, value: f64) -> c_int;
    fn sqlite3_bind_text(
        s: *mut RawStatement,
        i: c_int,
        text: *const c_char,
        len: c_int,
        free: *const c_void,
    ) -> c_int;
    fn sqlite3_column_type(s: *mut RawStatement, i: c_int) -> c_int;
    fn sqlite3_column_int64(s: *mut RawStatement, i: c_int) -> i64;
    fn sqlite3_column_double(s: *mut RawStatement, i: c_int) -> f64;
    fn sqlite3_column_text(s: *mut RawStatement, i: c_int) -> *const u8;
    fn sqlite3_column_bytes(s: *mut RawStatement, i: c_int) -> c_int;
}

const OK: c_int = 0;
const ROW: c_int = 100;
const DONE: c_int = 101;
const NULL: c_int = 5;
/// Read and write, make the file when it is not there, and no locks of its own:
/// a connection is never used by two threads at once.
const OPEN: c_int = 0x2 | 0x4 | 0x8000;
/// The statement is kept for later.
const PERSISTENT: u32 = 1;
/// Counting how much memory is used: every thread waits for that one counter.
const COUNT_MEMORY: c_int = 9;
/// How long to wait for another program that uses the same file.
const PATIENCE_MS: c_int = 5000;

/// Something that goes into the database.
pub enum Value<'a> {
    Null,
    Whole(i64),
    Real(f64),
    Text(Cow<'a, str>),
}

pub struct Connection {
    db: *mut RawDb,
    /// What was read already, by where its text is: every text is fixed.
    ready: Vec<(&'static str, *mut RawStatement)>,
}

// SAFETY: SQLite may move between threads, as long as it is used by one at a time.
unsafe impl Send for Connection {}

impl Connection {
    /// Opens a file, or with `:memory:` a new one that is gone when this closes.
    pub fn open(file: &str) -> Result<Connection, String> {
        let name = CString::new(file).map_err(|_| "this is not a file name".to_string())?;
        static FIRST: Once = Once::new();
        // SAFETY: this setting takes one whole number. When SQLite is in use already
        // it refuses, and that is fine: then it is only slower.
        FIRST.call_once(|| unsafe {
            sqlite3_config(COUNT_MEMORY, 0 as c_int);
        });
        let mut db = null_mut();
        // SAFETY: `name` ends with a zero, and `db` is written before this returns.
        let code = unsafe { sqlite3_open_v2(name.as_ptr(), &mut db, OPEN, null()) };
        // Also after an error there is something to close.
        let connection = Connection { db, ready: Vec::new() };
        if code != OK {
            return Err(connection.error());
        }
        // SAFETY: `db` is open.
        unsafe { sqlite3_busy_timeout(db, PATIENCE_MS) };
        Ok(connection)
    }

    fn error(&self) -> String {
        if self.db.is_null() {
            return "there is no memory left".into();
        }
        // SAFETY: SQLite gives a text that ends with a zero, and we copy it at once.
        unsafe { CStr::from_ptr(sqlite3_errmsg(self.db)) }.to_string_lossy().into_owned()
    }

    fn prepare(&self, sql: &str, flags: u32) -> Result<*mut RawStatement, String> {
        let len = c_int::try_from(sql.len()).map_err(|_| "this is too long".to_string())?;
        let mut statement = null_mut();
        // SAFETY: `sql` has `len` bytes, and SQLite makes its own copy.
        let code = unsafe {
            sqlite3_prepare_v3(self.db, sql.as_ptr().cast(), len, flags, &mut statement, null_mut())
        };
        if code == OK { Ok(statement) } else { Err(self.error()) }
    }

    /// Runs a statement, and calls `row` for every row it gives. SQLite reads the
    /// statement only the first time.
    pub fn run(
        &mut self,
        sql: &'static str,
        values: &[Value],
        row: impl FnMut(&Row),
    ) -> Result<(), String> {
        let known = self.ready.iter().find(|(s, _)| std::ptr::eq(*s, sql));
        let statement = match known {
            Some((_, statement)) => *statement,
            None => {
                let statement = self.prepare(sql, PERSISTENT)?;
                self.ready.push((sql, statement));
                statement
            }
        };
        self.step(statement, values, row)
    }

    /// The same, for a statement that runs only once.
    pub fn run_once(&mut self, sql: &str, row: impl FnMut(&Row)) -> Result<(), String> {
        let statement = self.prepare(sql, 0)?;
        let result = self.step(statement, &[], row);
        // SAFETY: nobody else has this statement.
        unsafe { sqlite3_finalize(statement) };
        result
    }

    fn step(
        &mut self,
        statement: *mut RawStatement,
        values: &[Value],
        mut row: impl FnMut(&Row),
    ) -> Result<(), String> {
        // Also when `row` panics.
        let _clean = Clean(statement);
        for (i, value) in (1..).zip(values) {
            // SAFETY: the statement is not running. `values` lives until `_clean`
            // makes SQLite forget its texts.
            let code = unsafe {
                match value {
                    Value::Null => sqlite3_bind_null(statement, i),
                    Value::Whole(n) => sqlite3_bind_int64(statement, i, *n),
                    Value::Real(n) => sqlite3_bind_double(statement, i, *n),
                    Value::Text(text) => {
                        let len = c_int::try_from(text.len())
                            .map_err(|_| "a text is too long to store".to_string())?;
                        sqlite3_bind_text(statement, i, text.as_ptr().cast(), len, null())
                    }
                }
            };
            if code != OK {
                return Err(self.error());
            }
        }
        loop {
            // SAFETY: the statement belongs to this connection.
            match unsafe { sqlite3_step(statement) } {
                ROW => row(&Row(statement, PhantomData)),
                DONE => return Ok(()),
                _ => return Err(self.error()),
            }
        }
    }

    /// The id that the last new row got.
    pub fn last_id(&self) -> i64 {
        // SAFETY: `db` is open.
        unsafe { sqlite3_last_insert_rowid(self.db) }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        for (_, statement) in &self.ready {
            // SAFETY: nothing is running, and nobody uses it after this.
            unsafe { sqlite3_finalize(*statement) };
        }
        // SAFETY: as above.
        unsafe { sqlite3_close_v2(self.db) };
    }
}

struct Clean(*mut RawStatement);

impl Drop for Clean {
    fn drop(&mut self) {
        // SAFETY: the statement lives as long as its connection.
        unsafe {
            sqlite3_reset(self.0);
            sqlite3_clear_bindings(self.0);
        }
    }
}

/// The row where SQLite is now.
pub struct Row<'a>(*mut RawStatement, PhantomData<&'a ()>);

// SAFETY, for all of these: a `Row` only exists while SQLite stands on a row. A
// column that is not there gives null.
impl Row<'_> {
    pub fn is_null(&self, i: usize) -> bool {
        unsafe { sqlite3_column_type(self.0, i as c_int) == NULL }
    }

    pub fn whole(&self, i: usize) -> i64 {
        unsafe { sqlite3_column_int64(self.0, i as c_int) }
    }

    pub fn real(&self, i: usize) -> f64 {
        unsafe { sqlite3_column_double(self.0, i as c_int) }
    }

    pub fn text(&self, i: usize) -> Cow<'_, str> {
        // The text must be asked for before its length.
        unsafe {
            let text = sqlite3_column_text(self.0, i as c_int);
            if text.is_null() {
                return Cow::Borrowed("");
            }
            let len = sqlite3_column_bytes(self.0, i as c_int) as usize;
            String::from_utf8_lossy(slice::from_raw_parts(text, len))
        }
    }
}
