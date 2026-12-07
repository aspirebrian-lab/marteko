use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::database::{Column, ColumnKind, Database, Field, Start, Stored, Table, fill};
use crate::live::Lines;
use crate::sqlite::{Row, Value};

#[derive(Clone, Debug, PartialEq)]
struct Note {
    id: u64,
    text: String,
    stars: Option<i64>,
}

impl Stored for Note {
    fn read(row: &Row) -> Note {
        Note { id: Field::read(row, 0), text: Field::read(row, 1), stars: Field::read(row, 2) }
    }
    fn values(&self) -> Vec<Value<'_>> {
        vec![self.id.value(), self.text.value(), self.stars.value()]
    }
    fn id(&mut self) -> &mut u64 {
        &mut self.id
    }
}

const TEXT: Column = Column { name: "text", kind: ColumnKind::Text, optional: false };
const STARS: Column = Column { name: "stars", kind: ColumnKind::Whole, optional: true };
const NOTES: &[Table] = &[table(&[TEXT, STARS], &[&["text"]])];
const ALL: &str = "SELECT \"id\", \"text\", \"stars\" FROM \"notes\" ORDER BY \"id\"";
const ADD: &str = "INSERT INTO \"notes\" (\"id\", \"text\", \"stars\") VALUES (?1, ?2, ?3)";

const fn table(columns: &'static [Column], indexes: &'static [&'static [&'static str]]) -> Table {
    Table { name: "notes", columns, indexes, start: None }
}

fn add(db: &Database, text: &str) -> u64 {
    let mut note = Note { id: 0, text: text.into(), stars: None };
    db.add(ADD, &mut note);
    note.id
}

fn texts(db: &Database) -> Vec<String> {
    db.select::<Note>(ALL, &[]).into_iter().map(|n| n.text).collect()
}

/// A file that is gone after the test.
struct TempFile(PathBuf);

impl TempFile {
    fn new() -> TempFile {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!("blast-{}-{}.db", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        TempFile(std::env::temp_dir().join(name))
    }

    fn open(&self, tables: &[Table]) -> Result<Database, String> {
        Database::open_file(self.0.to_str().unwrap(), tables)
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        for end in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{end}", self.0.display()));
        }
    }
}

#[test]
fn keeps_what_was_added() {
    let file = TempFile::new();
    let db = file.open(NOTES).unwrap();
    assert_eq!((add(&db, "a\0é"), add(&db, "")), (1, 2));
    let mut own = Note { id: 9, text: "c".into(), stars: Some(-3) };
    db.add(ADD, &mut own);
    db.change("DELETE FROM \"notes\" WHERE \"id\" = ?1", &[Value::Whole(9)]);
    drop(db);
    let db = file.open(NOTES).unwrap();
    assert_eq!(texts(&db), ["a\0é", ""]);
    // 9 is gone, and no other note gets its id.
    assert_eq!(add(&db, "d"), 10);
}

#[test]
fn updates_the_one_with_the_same_id() {
    const UPDATE: &str = "UPDATE \"notes\" SET \"text\" = ?2, \"stars\" = ?3 WHERE \"id\" = ?1";
    let db = Database::in_memory(NOTES);
    add(&db, "a");
    add(&db, "b");
    let new = Note { id: 2, text: "c".into(), stars: Some(5) };
    db.update(UPDATE, &new);
    db.update(UPDATE, &Note { id: 7, text: "nobody".into(), stars: None });
    assert_eq!(db.select::<Note>(ALL, &[]), [Note { id: 1, text: "a".into(), stars: None }, new]);
}

#[test]
fn a_new_list_starts_with_something() {
    fn items(ids: [u64; 2]) -> Vec<Note> {
        ids.map(|id| Note { id, text: format!("first {id}"), stars: None }).into()
    }
    fn with(start: Start) -> [Table; 1] {
        [Table { start: Some(start), ..table(&[TEXT, STARS], &[]) }]
    }
    let file = TempFile::new();
    // Two with the same id do not fit. Then there is no table either.
    let Err(e) = file.open(&with(|c| fill(c, ADD, items([3, 3])))) else { panic!("it opened") };
    assert!(e.contains("the first items do not fit in `notes`"), "{e}");
    let good = with(|c| fill(c, ADD, items([3, 0])));
    let db = file.open(&good).unwrap();
    assert_eq!(texts(&db), ["first 3", "first 0"]);
    assert_eq!(add(&db, "more"), 5);
    db.change("DELETE FROM \"notes\"", &[]);
    drop(db);
    // Only once, also when everything is removed.
    assert!(texts(&file.open(&good).unwrap()).is_empty());
    // A list that was there already is not new.
    let old = TempFile::new();
    drop(old.open(NOTES).unwrap());
    assert!(texts(&old.open(&good).unwrap()).is_empty());
    assert!(texts(&Database::in_memory(&good)).is_empty());
}

#[test]
fn a_unit_keeps_nobody_waiting_before_it_uses_the_database() {
    let db = Database::in_memory(NOTES);
    for worked in [true, false] {
        let unit = db.begin();
        std::thread::scope(|s| s.spawn(|| add(&db, "other")).join().unwrap());
        unit.end(worked);
    }
    let unit = db.begin();
    let inner = db.begin();
    add(&db, "mine");
    inner.end(true);
    unit.end(false);
    assert_eq!(texts(&db), ["other", "other"]);
}

#[test]
fn a_unit_is_stored_as_a_whole_or_not_at_all() {
    for db in [TempFile::new().open(NOTES).unwrap(), Database::in_memory(NOTES)] {
        let unit = db.begin();
        add(&db, "a");
        let inner = db.begin();
        add(&db, "b");
        inner.end(false);
        assert_eq!(texts(&db), ["a"]);
        unit.end(true);
        assert_eq!(texts(&db), ["a"]);

        let unit = db.begin();
        add(&db, "c");
        let inner = db.begin();
        add(&db, "d");
        inner.end(true);
        assert_eq!(texts(&db), ["a", "c", "d"]);
        unit.end(false);
        assert_eq!(texts(&db), ["a"]);

        let broken = catch_unwind(AssertUnwindSafe(|| {
            let _unit = db.begin();
            add(&db, "e");
            let _inner = db.begin();
            panic!("on purpose");
        }));
        assert!(broken.is_err());
        // The connection came back, so others can go on.
        std::thread::scope(|s| s.spawn(|| add(&db, "f")).join()).unwrap();
        assert_eq!(texts(&db), ["a", "f"]);
    }
}

#[test]
fn the_same_id_twice_is_refused() {
    let db = Database::in_memory(NOTES);
    let mut note = Note { id: 1, text: "a".into(), stars: None };
    db.add(ADD, &mut note);
    assert!(catch_unwind(AssertUnwindSafe(|| db.add(ADD, &mut note))).is_err());
    assert_eq!(texts(&db), ["a"]);
}

#[test]
fn many_threads_read_and_write() {
    let file = TempFile::new();
    let db = file.open(NOTES).unwrap();
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                for _ in 0..50 {
                    // Nobody else can write between these two.
                    let unit = db.begin();
                    let count = texts(&db).len();
                    add(&db, &count.to_string());
                    unit.end(true);
                    assert!(texts(&db).len() > count);
                }
            });
        }
    });
    let wanted: Vec<String> = (0..400).map(|n| n.to_string()).collect();
    assert_eq!(texts(&db), wanted);
}

#[test]
fn news_waits_until_it_is_stored() {
    let db = Database::in_memory(NOTES);
    let lines: Lines<()> = Lines::default();
    let (me, open) = lines.join(());
    let news = || {
        let mut out = Vec::new();
        open.write_news(&mut out);
        String::from_utf8(out).unwrap()
    };
    let unit = db.begin();
    me.line.send(&1i64);
    let inner = db.begin();
    me.line.send(&2i64);
    inner.end(false);
    assert_eq!(news(), "");
    unit.end(true);
    assert_eq!(news(), "data: 1\n\n");
    let unit = db.begin();
    me.line.send(&3i64);
    unit.end(false);
    me.line.send(&4i64);
    assert_eq!(news(), "data: 4\n\n");
}

#[test]
fn the_file_follows_the_type() {
    const DONE: Column = Column { name: "done", kind: ColumnKind::Boolean, optional: false };
    const OWNER: Column = Column { name: "owner", kind: ColumnKind::Type, optional: false };
    let file = TempFile::new();
    let open = |tables: &[Table]| file.open(tables).map(|db| texts(&db));
    add(&file.open(NOTES).unwrap(), "a");

    // A new field, and one that is gone.
    const MORE: &[Table] = &[table(&[TEXT, STARS, DONE], &[&["done", "text"]])];
    let db = file.open(MORE).unwrap();
    assert_eq!(db.number("SELECT COUNT(*) FROM \"notes\" WHERE \"done\" = 0", &[]), 1);
    let index = "SELECT COUNT(*) FROM sqlite_master WHERE name = 'blast:notes:done,text'";
    assert_eq!(db.number(index, &[]), 1);
    drop(db);
    let db = file.open(NOTES).unwrap();
    assert_eq!(db.number("SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'blast:notes:%'", &[]), 1);
    add(&db, "b");
    drop(db);
    assert_eq!(open(MORE).unwrap(), ["a", "b"]);

    // Not optional any more.
    const NEEDED: Column = Column { name: "stars", kind: ColumnKind::Whole, optional: false };
    let db = file.open(&[table(&[TEXT, NEEDED], &[])]).unwrap();
    assert_eq!(db.number("SELECT COUNT(*) FROM \"notes\" WHERE \"stars\" = 0", &[]), 2);
    drop(db);

    // What cannot be done changes nothing.
    const OTHER: Column = Column { name: "text", kind: ColumnKind::Whole, optional: false };
    let error = open(&[table(&[OTHER, STARS], &[])]).unwrap_err();
    assert!(error.contains("`text` in `notes` was stored as another type"), "{error}");
    let error = open(&[table(&[TEXT, STARS, OWNER], &[])]).unwrap_err();
    assert!(error.contains("make it `optional`"), "{error}");
    assert_eq!(open(NOTES).unwrap(), ["a", "b"]);
}

#[test]
fn a_call_to_another_server_keeps_nobody_waiting() {
    let db = Database::in_memory(NOTES);
    let lines: Lines<()> = Lines::default();
    let (me, open) = lines.join(());
    let news = || {
        let mut out = Vec::new();
        open.write_news(&mut out);
        String::from_utf8(out).unwrap()
    };
    let other = |text: &str| {
        std::thread::scope(|s| s.spawn(|| add(&db, text)).join().unwrap());
    };

    // What was done before the call stays, what comes after it can still be undone.
    let unit = db.begin();
    add(&db, "a");
    me.line.send(&1i64);
    let inner = db.begin();
    add(&db, "b");
    me.line.send(&2i64);
    crate::before_call();
    other("other");
    assert_eq!(news(), "data: 1\n\ndata: 2\n\n");
    add(&db, "c");
    me.line.send(&3i64);
    inner.end(false);
    assert_eq!(texts(&db), ["a", "b", "other"]);
    add(&db, "d");
    me.line.send(&4i64);
    let inner = db.begin();
    add(&db, "e");
    inner.end(true);
    assert_eq!(news(), "");
    unit.end(true);
    assert_eq!(news(), "data: 4\n\n");
    assert_eq!(texts(&db), ["a", "b", "other", "d", "e"]);

    // Nothing after the call, and nothing before it.
    let unit = db.begin();
    add(&db, "f");
    crate::before_call();
    unit.end(false);
    let unit = db.begin();
    let inner = db.begin();
    crate::before_call();
    other("last");
    inner.end(true);
    unit.end(true);
    crate::before_call();
    assert_eq!(texts(&db)[5..], ["f", "last"]);
}
