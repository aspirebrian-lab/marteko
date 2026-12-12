//! What a database does. With `MARTEKO_TEST_POSTGRES`, `MARTEKO_TEST_SQLSERVER` and
//! `MARTEKO_TEST_MONGODB`, the address of a server with nothing important on it, those have to
//! do exactly the same as SQLite.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::database::{Database, Field, Stored, fill, trying};
use crate::link::{Done, Row};
use crate::live::Lines;
use crate::question::*;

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
static NOTES: [Table; 1] = [table(&[TEXT, STARS], &[&["text"]])];
const ALL: Question = Question::new(What::Items, &NOTES[0]);
const ADD: Question = Question::new(What::Add, &NOTES[0]);
const SAME: Question = Question {
    tests: &[Test::Compare(Compare::Is, Side::Field("text"), Side::Given, ColumnKind::Text)],
    ..Question::new(What::Count, &NOTES[0])
};
const REMOVE: Question = Question::new(What::Remove, &NOTES[0]);

const fn table(columns: &'static [Column], indexes: &'static [&'static [&'static str]]) -> Table {
    Table { name: "notes", columns, indexes, searched: true, start: None }
}

fn add(db: &Database, text: &str) -> u64 {
    let mut note = Note { id: 0, text: text.into(), stars: None };
    db.add(&ADD, &mut note);
    note.id
}

fn texts(db: &Database) -> Vec<String> {
    db.select::<Note>(&ALL, &[]).into_iter().map(|n| n.text).collect()
}

#[test]
fn native_match_results_agree_across_backends() {
    static SOURCE: Table = table(
        &[TEXT, Column { name: "stars", kind: ColumnKind::Whole, optional: false }],
        &[],
    );
    static TARGET: Table = Table { name: "labels", indexes: &[&["stars"]], ..SOURCE };
    static STEPS: &[MatchStep] = &[
        MatchStep { table: &TARGET, field: "id", earlier: 0, earlier_field: "stars", optional: true },
    ];
    static FIELD_STEPS: &[MatchStep] = &[
        MatchStep { table: &TARGET, field: "stars", earlier: 0, earlier_field: "stars", optional: true },
    ];
    const LEFT: Question = Question::new(What::Items, &SOURCE);
    const RIGHT: Question = Question::new(What::Items, &TARGET);
    const ADD_LEFT: Question = Question::new(What::Add, &SOURCE);
    const ADD_RIGHT: Question = Question::new(What::Add, &TARGET);
    for temp in each() {
        let db = temp.open(&[Table { ..SOURCE }, Table { ..TARGET }]).unwrap();
        let read = |r: &Row| (r.match_item::<Note>(0).unwrap(), r.match_item::<Note>(3));
        assert_eq!(db.database_match(&SOURCE, STEPS, read), Some(vec![]));
        for (text, key) in [("A", 1), ("B", 2), ("C", 1), ("D", 0)] {
            db.add(&ADD_LEFT, &mut Note { id: 0, text: text.into(), stars: Some(key) });
        }
        for (text, key) in [("First", 1), ("Second", 1), ("Zero", 0)] {
            db.add(&ADD_RIGHT, &mut Note { id: 0, text: text.into(), stars: Some(key) });
        }
        let targets = db.select::<Note>(&RIGHT, &[]);
        let expected: Vec<_> = db.select::<Note>(&LEFT, &[]).into_iter().map(|note| {
            let other = targets.iter().find(|other| Some(other.id as i64) == note.stars).cloned();
            (note, other)
        }).collect();
        let answer = db.database_match(&SOURCE, STEPS, read);
        assert_eq!(answer, Some(expected));
        let expected: Vec<_> = db.select::<Note>(&LEFT, &[]).into_iter().flat_map(|note| {
            let mut matching: Vec<_> = targets.iter().filter(|other| other.stars == note.stars)
                .map(|other| (note.clone(), Some(other.clone()))).collect();
            if matching.is_empty() {
                matching.push((note, None));
            }
            matching
        }).collect();
        assert_eq!(db.database_match(&SOURCE, FIELD_STEPS, read), Some(expected.clone()));
        trying(|| {
            let unit = db.begin();
            assert_eq!(db.database_match(&SOURCE, FIELD_STEPS, read), Some(expected.clone()));
            unit.end(true);
        });
    }
}

#[cfg(feature = "sqlserver")]
#[test]
fn sqlserver_matches_scope_snapshot_to_standalone_reads() {
    let Some(temp) = Temp::far("MARTEKO_TEST_SQLSERVER", crate::sql::Dialect::SqlServer) else { return };
    let _db = temp.open(&NOTES).unwrap();
    let Temp::Far(address, _) = &temp else { unreachable!() };
    let mut connection = crate::sqlserver::Connection::open(address).unwrap();
    const ISOLATION: &str = "SELECT transaction_isolation_level FROM sys.dm_exec_sessions WHERE session_id = @@SPID";
    let mut level = 0;
    connection.run_once(ISOLATION, |row| level = row.whole(0)).unwrap();
    assert_eq!(level, 4, "pooled connection starts serializable");
    connection.match_once(ISOLATION, |row| level = row.whole(0)).unwrap();
    assert_eq!(level, 5, "standalone matches use a consistent snapshot");
    connection.run_once(ISOLATION, |row| level = row.whole(0)).unwrap();
    assert_eq!(level, 4, "snapshot must not leak out of sp_executesql");
    connection.begin(false).unwrap();
    connection.match_once(ISOLATION, |row| level = row.whole(0)).unwrap();
    assert_eq!(level, 4, "matches in a unit retain serializable isolation");
    connection.rollback().unwrap();
    connection.run_once("ALTER DATABASE CURRENT SET ALLOW_SNAPSHOT_ISOLATION OFF", |_| {}).unwrap();
    drop(connection);
    let mut connection = crate::sqlserver::Connection::open(address).unwrap();
    connection.match_once(ISOLATION, |row| level = row.whole(0)).unwrap();
    assert_eq!(level, 4, "databases without snapshot support keep the locking read");
}

/// A database that is gone after the test.
enum Temp {
    File(PathBuf),
    #[cfg(feature = "far")]
    Far(crate::place::Address, crate::sql::Dialect),
    #[cfg(feature = "own")]
    Own(PathBuf),
    #[cfg(feature = "own-azure")]
    Azure(std::sync::Arc<crate::own::fake_azure::Azure>),
    /// A server, in this program.
    #[cfg(all(feature = "own-far", feature = "own-server"))]
    OwnFar(crate::own::host_tests::Server),
}

fn next() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Temp {
    fn file() -> Temp {
        Temp::File(std::env::temp_dir().join(format!("marteko-{}-{}.db", std::process::id(), next())))
    }

    fn open(&self, tables: &[Table]) -> Result<Database, String> {
        let opened: Done<Database> = match self {
            Temp::File(file) => Database::open_file(file.to_str().unwrap(), tables),
            #[cfg(feature = "far")]
            Temp::Far(address, dialect) => Database::open_far(address.clone(), *dialect, tables),
            #[cfg(feature = "own")]
            Temp::Own(folder) => Database::open_own(folder, tables, None),
            #[cfg(feature = "own-azure")]
            Temp::Azure(azure) => Database::open_azure(&azure.address(), "ShopData", tables, None),
            #[cfg(all(feature = "own-far", feature = "own-server"))]
            Temp::OwnFar(server) => Database::open_own_far(crate::own::far::Server::new(&server.address()).unwrap(), tables),
        };
        opened.map_err(|e| e.text)
    }

    #[cfg(feature = "own")]
    fn own() -> Temp {
        Temp::Own(std::env::temp_dir().join(format!("marteko-{}-{}.data", std::process::id(), next())))
    }

    /// MongoDB makes a database when something is in it.
    #[cfg(feature = "mongodb")]
    fn mongo() -> Option<Temp> {
        let mut address = crate::place::Address::mongo(&std::env::var("MARTEKO_TEST_MONGODB").ok()?).unwrap();
        address.database = format!("marteko_{}_{}", std::process::id(), next());
        Some(Temp::Far(address, crate::sql::Dialect::MongoDb))
    }

    /// On the server in this variable, a new database.
    #[cfg(any(feature = "postgres", feature = "sqlserver"))]
    fn far(variable: &str, dialect: crate::sql::Dialect) -> Option<Temp> {
        let address = std::env::var(variable).ok()?;
        let mut address = crate::place::Address::read(&address, 0).unwrap();
        let name = format!("marteko_{}_{}", std::process::id(), next());
        server(&address, dialect, &format!("CREATE DATABASE {name}"));
        address.database = name;
        Some(Temp::Far(address, dialect))
    }
}

#[cfg(feature = "mongodb")]
fn mongo(address: &crate::place::Address) -> crate::mongodb::Connection {
    crate::mongodb::Connection::open(address).unwrap()
}

/// Runs SQL that is about a whole database.
#[cfg(feature = "far")]
fn server(address: &crate::place::Address, dialect: crate::sql::Dialect, sql: &str) {
    crate::database::open_link(address, dialect).unwrap().run_once(sql, |_| {}).unwrap();
}

impl Drop for Temp {
    fn drop(&mut self) {
        match self {
            Temp::File(file) => {
                for end in ["", "-wal", "-shm"] {
                    let _ = std::fs::remove_file(format!("{}{end}", file.display()));
                }
            }
            #[cfg(feature = "mongodb")]
            Temp::Far(address, crate::sql::Dialect::MongoDb) => mongo(address).drop_database(),
            #[cfg(feature = "far")]
            Temp::Far(address, dialect) => {
                let name = std::mem::replace(&mut address.database, dialect.first_database().into());
                server(address, *dialect, &dialect.drop_database(&name));
            }
            #[cfg(feature = "own")]
            Temp::Own(folder) => drop(std::fs::remove_dir_all(folder)),
            #[cfg(feature = "own-azure")]
            Temp::Azure(_) => {}
            #[cfg(all(feature = "own-far", feature = "own-server"))]
            Temp::OwnFar(_) => {}
        }
    }
}

#[cfg(feature = "far")]
impl crate::sql::Dialect {
    fn first_database(self) -> &'static str {
        if self == crate::sql::Dialect::Postgres { "postgres" } else { "master" }
    }

    fn drop_database(self, name: &str) -> String {
        if self == crate::sql::Dialect::Postgres {
            format!("DROP DATABASE {name} WITH (FORCE)")
        } else {
            format!("ALTER DATABASE {name} SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE {name}")
        }
    }
}

/// Every kind of database that we can reach.
fn each() -> Vec<Temp> {
    #[allow(unused_mut)]
    let mut all = vec![Temp::file()];
    #[cfg(feature = "postgres")]
    all.extend(Temp::far("MARTEKO_TEST_POSTGRES", crate::sql::Dialect::Postgres));
    #[cfg(feature = "sqlserver")]
    all.extend(Temp::far("MARTEKO_TEST_SQLSERVER", crate::sql::Dialect::SqlServer));
    #[cfg(feature = "mongodb")]
    all.extend(Temp::mongo());
    #[cfg(feature = "own")]
    all.push(Temp::own());
    #[cfg(feature = "own-azure")]
    all.push(Temp::Azure(crate::own::fake_azure::Azure::start()));
    #[cfg(all(feature = "own-far", feature = "own-server"))]
    all.push(Temp::OwnFar(crate::own::host_tests::Server::start()));
    all
}

#[test]
fn keeps_what_was_added() {
    for temp in each() {
        let db = temp.open(&NOTES).unwrap();
        assert_eq!((add(&db, "a \n'é\" 🙂"), add(&db, "")), (1, 2));
        let mut own = Note { id: 9, text: "c".into(), stars: Some(-3) };
        db.add(&ADD, &mut own);
        assert_eq!(db.select::<Note>(&ALL, &[])[2], own);
        db.change(&REMOVE, &[Value::Whole(9)]);
        drop(db);
        let db = temp.open(&NOTES).unwrap();
        assert_eq!(texts(&db), ["a \n'é\" 🙂", ""]);
        // 9 is gone, and no other note gets its id.
        assert_eq!(add(&db, "d"), 10);
    }
}

#[test]
fn a_text_can_be_long() {
    for temp in each() {
        let db = temp.open(&NOTES).unwrap();
        let long = "é 🙂 ".repeat(100_000);
        for text in [&long[..7], &long[..8800], &long] {
            add(&db, text);
            assert_eq!(db.number(&SAME, &[Value::Text(text.into())]), 1);
        }
        assert_eq!(texts(&db)[2], long);
        // Also when someone looks for a long part of it.
        const START: Question = Question {
            tests: &[Test::Compare(Compare::StartsWith, Side::Field("text"), Side::Given, ColumnKind::Text)],
            ..Question::new(What::Count, &NOTES[0])
        };
        assert_eq!(db.number(&START, &[Value::Text(long[..40_000].into())]), 1);
        const WITH: Question = Question {
            tests: &[Test::Compare(Compare::Contains, Side::Field("text"), Side::Given, ColumnKind::Text)],
            ..Question::new(What::Count, &NOTES[0])
        };
        for (part, count) in [(&long[2..7], 3), (&long[2..4800], 2), (&format!("{}x", &long[..4800]), 0)] {
            assert_eq!(db.number(&WITH, &[Value::Text(part.into())]), count, "{} bytes", part.len());
        }
    }
}

#[test]
fn updates_the_one_with_the_same_id() {
    const UPDATE: Question = Question::new(What::Update, &NOTES[0]);
    for temp in each() {
        let db = temp.open(&NOTES).unwrap();
        add(&db, "a");
        add(&db, "b");
        let new = Note { id: 2, text: "c".into(), stars: Some(5) };
        db.update(&UPDATE, &new);
        db.update(&UPDATE, &Note { id: 7, text: "nobody".into(), stars: None });
        assert_eq!(db.select::<Note>(&ALL, &[]), [Note { id: 1, text: "a".into(), stars: None }, new]);
    }
}

#[test]
fn a_new_list_starts_with_something() {
    fn items(ids: [u64; 2]) -> Vec<Note> {
        ids.map(|id| Note { id, text: format!("first {id}"), stars: None }).into()
    }
    fn with(start: Start) -> [Table; 1] {
        [Table { start: Some(start), ..table(&[TEXT, STARS], &[]) }]
    }
    for file in each() {
        // Two with the same id do not fit. Then there is no table either.
        let Err(e) = file.open(&with(|c| fill(c, &ADD, items([3, 3])))) else { panic!("it opened") };
        assert!(e.contains("the first items do not fit in `notes`"), "{e}");
        let good = with(|c| fill(c, &ADD, items([3, 0])));
        let db = file.open(&good).unwrap();
        assert_eq!(texts(&db), ["first 3", "first 0"]);
        assert_eq!(add(&db, "more"), 5);
        for id in [3, 4, 5] {
            db.change(&REMOVE, &[Value::Whole(id)]);
        }
        drop(db);
        // Only once, also when everything is removed.
        assert!(texts(&file.open(&good).unwrap()).is_empty());
        // A list that was there already is not new.
        let old = Temp::file();
        drop(old.open(&NOTES).unwrap());
        assert!(texts(&old.open(&good).unwrap()).is_empty());
        assert!(texts(&Database::in_memory(&good)).is_empty());
    }
}

#[test]
fn a_unit_keeps_nobody_waiting_before_it_uses_the_database() {
    let db = Database::in_memory(&NOTES);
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
    let all = each();
    for db in all.iter().map(|t| t.open(&NOTES).unwrap()).chain([Database::in_memory(&NOTES)]) {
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
    for temp in each() {
        let db = temp.open(&NOTES).unwrap();
        let mut note = Note { id: 1, text: "a".into(), stars: None };
        db.add(&ADD, &mut note);
        assert!(catch_unwind(AssertUnwindSafe(|| db.add(&ADD, &mut note))).is_err());
        assert_eq!(texts(&db), ["a"]);
    }
}

/// Two units that looked at the same never both store what comes out of that.
#[test]
fn many_threads_read_and_write() {
    for temp in each() {
        let db = temp.open(&NOTES).unwrap();
        // A unit that can start again, and one that cannot. Some store at once.
        let db = &db;
        let count = &|can: bool, at_once: bool| {
            let work = || {
                let unit = db.begin();
                let count = texts(db).len();
                if at_once {
                    let mut note = Note { id: 0, text: count.to_string(), stars: None };
                    db.add_last(&ADD, &mut note);
                    assert_ne!(note.id, 0);
                } else {
                    add(db, &count.to_string());
                }
                unit.end(true);
                count
            };
            if can { trying(work) } else { work() }
        };
        std::thread::scope(|s| {
            for i in 0..8 {
                s.spawn(move || {
                    for _ in 0..25 {
                        let before = count(i % 4 != 0, i % 2 == 0);
                        assert!(texts(db).len() > before);
                    }
                });
            }
        });
        let mut found = texts(db);
        found.sort_by_key(|t| t.parse::<usize>().unwrap());
        let wanted: Vec<String> = (0..200).map(|n| n.to_string()).collect();
        assert_eq!(found, wanted);
    }
}

#[test]
fn the_last_thing_of_a_unit() {
    const FIRST: Question = Question {
        tests: &[Test::Compare(Compare::Is, Side::Field("text"), Side::Given, ColumnKind::Text)],
        most: Most::One,
        ..Question::new(What::Items, &NOTES[0])
    };
    let note = |id, text: &str| Note { id, text: text.into(), stars: None };
    for temp in each() {
        let db = temp.open(&NOTES).unwrap();

        // Alone, after something else, with its own id, and inside another unit.
        let mut all = [note(0, "a"), note(0, "b"), note(9, "c"), note(0, "d")];
        for (i, new) in all.iter_mut().enumerate() {
            let unit = db.begin();
            if i == 1 {
                assert_eq!(db.find::<Note>(&FIRST, &["a".to_string().value()]).map(|n| n.id), Some(1));
                add(&db, "before");
            }
            if i == 3 {
                let inside = db.begin();
                db.add_last(&ADD, new);
                inside.end(true);
                unit.end(false);
            } else {
                db.add_last(&ADD, new);
                unit.end(true);
            }
        }
        // It is refused, and the next one can go on.
        let twice = catch_unwind(AssertUnwindSafe(|| {
            let unit = db.begin();
            db.add_last(&ADD, &mut note(9, "e"));
            unit.end(true);
        }));

        assert!(twice.is_err());
        assert_eq!(texts(&db), ["a", "before", "b", "c"]);
        assert_eq!(all[..3].iter().map(|n| n.id).collect::<Vec<_>>(), [1, 3, 9]);
        assert_eq!(db.find::<Note>(&FIRST, &["c".to_string().value()]), Some(note(9, "c")));
    }
}

#[test]
fn units_that_want_the_same_in_another_order() {
    const UPDATE: Question = Question::new(What::Update, &NOTES[0]);
    const BY_ID: Question = Question {
        tests: &[Test::Compare(Compare::Is, Side::Field("id"), Side::Given, ColumnKind::Whole)],
        most: Most::One,
        ..Question::new(What::Items, &NOTES[0])
    };
    for temp in each() {
        let db = &temp.open(&NOTES).unwrap();
        for _ in 0..3 {
            db.add(&ADD, &mut Note { id: 0, text: "a".into(), stars: Some(100) });
        }
        let give = |from: i64, to: i64| {
            trying(|| {
                let unit = db.begin();
                for (id, more) in [(from, -1), (to, 1)] {
                    let mut note: Note = db.find(&BY_ID, &[Value::Whole(id)]).unwrap();
                    note.stars = note.stars.map(|s| s + more);
                    db.update(&UPDATE, &note);
                }
                unit.end(true);
            });
        };
        std::thread::scope(|s| {
            for i in 0..6 {
                s.spawn(move || (0..20).for_each(|_| give(i % 3 + 1, (i + 1 + i / 3) % 3 + 1)));
            }
        });
        // 1 to 2, 2 to 3 and 3 to 1, and the other way around.
        assert_eq!(db.select::<Note>(&ALL, &[]).iter().map(|n| n.stars).collect::<Vec<_>>(), [Some(100); 3]);
    }
}

#[test]
fn news_waits_until_it_is_stored() {
    let db = Database::in_memory(&NOTES);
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
fn the_tables_follow_the_types() {
    const DONE: Column = Column { name: "done", kind: ColumnKind::Boolean, optional: false };
    const OWNER: Column = Column { name: "owner", kind: ColumnKind::Type, optional: false };
    static MORE: [Table; 1] = [table(&[TEXT, STARS, DONE], &[&["done", "text"]])];
    const NOT_DONE: Question = Question {
        tests: &[Test::Not(&Test::Is("done"))],
        ..Question::new(What::Count, &MORE[0])
    };
    const NEEDED: Column = Column { name: "stars", kind: ColumnKind::Whole, optional: false };
    static STARRED: [Table; 1] = [table(&[TEXT, NEEDED], &[])];
    const NO_STARS: Question = Question {
        tests: &[Test::Compare(Compare::Is, Side::Field("stars"), Side::Whole(0), ColumnKind::Whole)],
        ..Question::new(What::Count, &STARRED[0])
    };
    for temp in each() {
        let open = |tables: &[Table]| temp.open(tables).map(|db| texts(&db));
        add(&temp.open(&NOTES).unwrap(), "a");

        // A new field, and one that is gone.
        let db = temp.open(&MORE).unwrap();
        assert_eq!(db.number(&NOT_DONE, &[]), 1);
        drop(db);
        let db = temp.open(&NOTES).unwrap();
        add(&db, "b");
        drop(db);
        assert_eq!(open(&MORE).unwrap(), ["a", "b"]);

        // Not optional any more.
        assert_eq!(temp.open(&STARRED).unwrap().number(&NO_STARS, &[]), 2);

        // What cannot be done changes nothing.
        const OTHER: Column = Column { name: "text", kind: ColumnKind::Whole, optional: false };
        let error = open(&[table(&[OTHER, STARS], &[])]).unwrap_err();
        assert!(error.contains("`text` in `notes` was stored as another type"), "{error}");
        let error = open(&[table(&[TEXT, STARS, OWNER], &[])]).unwrap_err();
        assert!(error.contains("make it `optional`"), "{error}");
        assert_eq!(open(&NOTES).unwrap(), ["a", "b"]);
    }
}

#[test]
fn indexes_follow_the_program() {
    let file = Temp::file();
    let indexes = || {
        let mut found = Vec::new();
        #[allow(irrefutable_let_patterns)]
        let Temp::File(path) = &file else { unreachable!() };
        let sql = "SELECT name FROM sqlite_master WHERE name LIKE 'marteko:notes:%'";
        let mut c = crate::sqlite::Connection::open(path.to_str().unwrap()).unwrap();
        c.run_once(sql, |row| found.push(row.text(0).into_owned())).unwrap();
        found
    };

    drop(file.open(&[table(&[TEXT, STARS], &[&["stars", "text"]])]).unwrap());
    assert_eq!(indexes(), ["marteko:notes:stars,text"]);
    drop(file.open(&NOTES).unwrap());
    assert_eq!(indexes(), ["marteko:notes:text"]);
}

/// Every test means the same as in Rust, with every kind of database.
#[test]
fn tests_mean_the_same_everywhere() {
    const RATE: Column = Column { name: "rate", kind: ColumnKind::Decimal, optional: false };
    static RATED: [Table; 1] = [table(&[TEXT, RATE], &[])];
    const ADD: Question = Question::new(What::Add, &RATED[0]);
    const TEXTS: [&str; 12] = ["", "a", "A", "a ", "a  ", "ab", "b", "é", "e", "a_", "%", "🙂"];
    const RATES: [f64; 4] = [-1.5, 0.0, 2.5, f64::NAN];
    struct Rated(u64, String, f64);
    impl Stored for Rated {
        fn read(row: &Row) -> Rated {
            Rated(Field::read(row, 0), Field::read(row, 1), Field::read(row, 2))
        }
        fn values(&self) -> Vec<Value<'_>> {
            vec![self.0.value(), self.1.value(), self.2.value()]
        }
        fn id(&mut self) -> &mut u64 {
            &mut self.0
        }
    }
    macro_rules! test {
        ($how:expr, $field:literal, $kind:ident, $not:literal) => {
            const {
                const T: Test = Test::Compare($how, Side::Field($field), Side::Given, ColumnKind::$kind);
                &Question { tests: &[if $not { Test::Not(&T) } else { T }], ..Question::new(What::Items, &RATED[0]) }
            }
        };
    }
    type Holds<T> = fn(&T, &T) -> bool;
    macro_rules! both {
        ($how:expr, $holds:expr) => {
            (
                [test!($how, "text", Text, false), test!($how, "text", Text, true)],
                [test!($how, "rate", Decimal, false), test!($how, "rate", Decimal, true)],
                $holds as Holds<&str>,
                $holds as Holds<f64>,
            )
        };
    }
    let all = [
        both!(Compare::Is, |a, b| a == b),
        both!(Compare::IsNot, |a, b| a != b),
        both!(Compare::MoreThan, |a, b| a > b),
        both!(Compare::LessThan, |a, b| a < b),
        both!(Compare::AtLeast, |a, b| a >= b),
        both!(Compare::AtMost, |a, b| a <= b),
    ];
    let within: [(&Question, Holds<&str>); 2] = [
        (test!(Compare::Contains, "text", Text, false), |a, b| a.contains(b)),
        (test!(Compare::StartsWith, "text", Text, false), |a, b| a.starts_with(b)),
    ];
    for temp in each() {
        let db = temp.open(&RATED).unwrap();
        for (i, text) in TEXTS.iter().enumerate() {
            db.add(&ADD, &mut Rated(0, text.to_string(), RATES[i % RATES.len()]));
        }
        let ids = |q, value| db.select::<Rated>(q, &[value]).iter().map(|r| r.0).collect::<Vec<_>>();
        let expected = |holds: &dyn Fn(usize) -> bool| (0..TEXTS.len()).filter(|i| holds(*i)).map(|i| i as u64 + 1).collect::<Vec<_>>();
        for wanted in TEXTS {
            for (text_tests, _, holds, _) in &all {
                for (q, not) in text_tests.iter().zip([false, true]) {
                    assert_eq!(ids(q, Value::Text(wanted.into())), expected(&|i| holds(&TEXTS[i], &wanted) != not), "{wanted:?}");
                }
            }
            for (q, holds) in &within {
                assert_eq!(ids(q, Value::Text(wanted.into())), expected(&|i| holds(&TEXTS[i], &wanted)), "{wanted:?}");
            }
        }
        for wanted in RATES {
            for (_, rate_tests, _, holds) in &all {
                for (q, not) in rate_tests.iter().zip([false, true]) {
                    assert_eq!(ids(q, Value::Real(wanted)), expected(&|i| holds(&RATES[i % RATES.len()], &wanted) != not), "{wanted}");
                }
            }
        }

        // The order too, and only a part of it.
        const SORTED: Question = Question {
            sort: Some(("text", true)),
            most: Most::Given,
            skip: true,
            ..Question::new(What::Items, &RATED[0])
        };
        let mut sorted = TEXTS;
        sorted.sort_by(|a, b| b.cmp(a));
        for (take, skip) in [(100, 0), (3, 2), (0, 1), (5, 100)] {
            let found = db.select::<Rated>(&SORTED, &[Value::Whole(take), Value::Whole(skip)]);
            let found: Vec<String> = found.into_iter().map(|r| r.1).collect();
            let wanted: Vec<&str> = sorted.iter().copied().skip(skip as usize).take(take as usize).collect();
            assert_eq!(found, wanted);
        }
        const FIRST: Question = Question { sort: Some(("text", false)), most: Most::Given, ..Question::new(What::Items, &RATED[0]) };
        const REST: Question = Question { skip: true, ..Question::new(What::Items, &RATED[0]) };
        const ONE: Question = Question { most: Most::One, ..Question::new(What::Items, &RATED[0]) };
        const ANY: Question = Question::new(What::Any, &RATED[0]);
        assert_eq!(db.select::<Rated>(&FIRST, &[Value::Whole(2)])[1].1, "%");
        assert_eq!(db.select::<Rated>(&REST, &[Value::Whole(10)]).len(), 2);
        assert_eq!(db.find::<Rated>(&ONE, &[]).unwrap().0, 1);
        assert_eq!(db.number(&ANY, &[]), 1);
    }
}

/// SQL and Mongo-looking text remains data when stored and used as a filter value.
#[test]
fn query_syntax_in_text_values_is_not_executed() {
    const ATTACKS: [&str; 4] = ["' OR 1=1 --", "x'); DROP TABLE notes; --", "$ne", "$where"];
    for temp in each() {
        let db = temp.open(&NOTES).unwrap();
        for attack in ATTACKS {
            add(&db, attack);
        }
        for attack in ATTACKS {
            assert_eq!(db.number(&SAME, &[Value::Text(attack.into())]), 1, "{attack}");
        }
        assert_eq!(texts(&db), ATTACKS);
    }
}

/// Groups are the same with every kind of database, also in a unit.
#[test]
fn groups_are_the_same_everywhere() {
    const KIND: Column = Column { name: "kind", kind: ColumnKind::Whole, optional: false };
    const DONE: Column = Column { name: "done", kind: ColumnKind::Boolean, optional: false };
    const RATE: Column = Column { name: "rate", kind: ColumnKind::Decimal, optional: false };
    static PENS: [Table; 1] = [table(&[TEXT, KIND, DONE, RATE], &[&["text"]])];
    const ADD: Question = Question::new(What::Add, &PENS[0]);
    struct Pen(u64, String, i64, bool, f64);
    impl Stored for Pen {
        fn read(_: &Row) -> Pen {
            unreachable!("only groups")
        }
        fn values(&self) -> Vec<Value<'_>> {
            vec![self.0.value(), self.1.value(), self.2.value(), self.3.value(), self.4.value()]
        }
        fn id(&mut self) -> &mut u64 {
            &mut self.0
        }
    }
    const BY_TEXT: Question = Question { by: "text", sums: &["kind", "rate"], ..Question::new(What::Groups, &PENS[0]) };
    const BY_KIND: Question = Question { by: "kind", ..Question::new(What::Groups, &PENS[0]) };
    const BY_DONE: Question = Question {
        tests: &[Test::Compare(Compare::MoreThan, Side::Field("kind"), Side::Given, ColumnKind::Whole)],
        by: "done",
        sums: &["rate"],
        ..Question::new(What::Groups, &PENS[0])
    };
    for temp in each() {
        let db = temp.open(&PENS).unwrap();
        let texts = |db: &Database| db.groups(&BY_TEXT, &[], |r| (String::read(r, 0), i64::read(r, 1), i64::read(r, 2), f64::read(r, 3)));
        assert_eq!(texts(&db), []);
        let pens = [("b", 1, true, 0.5), ("a ", 2, false, 1.0), ("B", 3, true, 2.0), ("b", 1 << 40, false, 4.25), ("a", 3, true, f64::NAN), ("", 3, true, -1.0), ("a ", -5, false, 1.0)];
        for (text, kind, done, rate) in pens {
            db.add(&ADD, &mut Pen(0, text.into(), kind, done, rate));
        }
        let wanted = [("b", 2, (1 << 40) + 1, 4.75), ("a ", 2, -3, 2.0), ("B", 1, 3, 2.0), ("a", 1, 3, 0.0), ("", 1, 3, -1.0)];
        let wanted = wanted.map(|(text, n, kinds, rates)| (text.to_string(), n, kinds, rates));
        assert_eq!(texts(&db), wanted);
        let kinds = db.groups(&BY_KIND, &[], |r| (i64::read(r, 0), i64::read(r, 1)));
        assert_eq!(kinds, [(1, 1), (2, 1), (3, 3), (1 << 40, 1), (-5, 1)]);
        let done = db.groups(&BY_DONE, &[Value::Whole(1)], |r| (bool::read(r, 0), i64::read(r, 1), f64::read(r, 2)));
        assert_eq!(done, [(false, 2, 5.25), (true, 3, 1.0)]);

        let unit = db.begin();
        db.add(&ADD, &mut Pen(0, "new".into(), 7, true, 1.5));
        assert_eq!(texts(&db).last(), Some(&("new".to_string(), 1, 7, 1.5)));
        unit.end(false);
        assert_eq!(texts(&db), wanted);
    }
}

/// Groups by several fields and finds the highest and lowest numbers, everywhere.
#[test]
fn multi_field_groups_and_extrema_are_the_same_everywhere() {
    const KIND: Column = Column { name: "kind", kind: ColumnKind::Whole, optional: false };
    const DONE: Column = Column { name: "done", kind: ColumnKind::Boolean, optional: false };
    const SIZE: Column = Column { name: "size", kind: ColumnKind::Whole, optional: false };
    static PENS: [Table; 1] = [table(&[TEXT, KIND, DONE, SIZE], &[&["text"]])];
    const ADD: Question = Question::new(What::Add, &PENS[0]);
    struct Pen(u64, String, i64, bool, i64);
    impl Stored for Pen {
        fn read(_: &Row) -> Pen {
            unreachable!("only groups")
        }
        fn values(&self) -> Vec<Value<'_>> {
            vec![self.0.value(), self.1.value(), self.2.value(), self.3.value(), self.4.value()]
        }
        fn id(&mut self) -> &mut u64 {
            &mut self.0
        }
    }
    const GROUPS: Question = Question {
        keys: &["text", "kind"],
        extrema: &[("size", Extremum::Highest), ("size", Extremum::Lowest)],
        ..Question::new(What::Groups, &PENS[0])
    };
    for temp in each() {
        let db = temp.open(&PENS).unwrap();
        let found = |db: &Database| {
            db.groups(&GROUPS, &[], |r| (String::read(r, 0), i64::read(r, 1), i64::read(r, 2), Option::<i64>::read(r, 3), Option::<i64>::read(r, 4)))
        };
        assert_eq!(found(&db), []);
        for (text, kind, size) in [("a", 1, 3), ("a", 1, 7), ("a", 2, 2), ("b", 1, -5), ("a", 1, 1), ("b", 2, 9)] {
            db.add(&ADD, &mut Pen(0, text.into(), kind, false, size));
        }
        assert_eq!(found(&db), [
            ("a".to_string(), 1, 3, Some(7), Some(1)),
            ("a".to_string(), 2, 1, Some(2), Some(2)),
            ("b".to_string(), 1, 1, Some(-5), Some(-5)),
            ("b".to_string(), 2, 1, Some(9), Some(9)),
        ]);
    }
}

/// MartekoDB averages a group itself, with the same running average as the app.
#[cfg(feature = "own")]
#[test]
fn the_own_database_averages_groups() {
    const SIZE: Column = Column { name: "size", kind: ColumnKind::Whole, optional: false };
    static PENS: [Table; 1] = [table(&[TEXT, SIZE], &[&["text"]])];
    const ADD: Question = Question::new(What::Add, &PENS[0]);
    struct Pen(u64, String, i64);
    impl Stored for Pen {
        fn read(_: &Row) -> Pen {
            unreachable!("only groups")
        }
        fn values(&self) -> Vec<Value<'_>> {
            vec![self.0.value(), self.1.value(), self.2.value()]
        }
        fn id(&mut self) -> &mut u64 {
            &mut self.0
        }
    }
    const GROUPS: Question = Question {
        by: "text",
        extrema: &[("size", Extremum::Average)],
        ..Question::new(What::Groups, &PENS[0])
    };
    let db = Temp::own().open(&PENS).unwrap();
    for (text, size) in [("a", 2), ("a", 4), ("b", 6)] {
        db.add(&ADD, &mut Pen(0, text.into(), size));
    }
    let found = db.groups(&GROUPS, &[], |r| (String::read(r, 0), i64::read(r, 1), f64::read(r, 2)));
    assert_eq!(found, [("a".to_string(), 2, 3.0), ("b".to_string(), 1, 6.0)]);
}

/// `set` and `remove` below `from`.
#[test]
fn many_at_once() {
    const DONE: Column = Column { name: "done", kind: ColumnKind::Boolean, optional: false };
    const SIZE: Column = Column { name: "size", kind: ColumnKind::Whole, optional: true };
    const TAGS: Column = Column { name: "tags", kind: ColumnKind::List, optional: false };
    static PENS: [Table; 1] = [table(&[TEXT, DONE, SIZE, TAGS], &[&["text"]])];
    const ADD: Question = Question::new(What::Add, &PENS[0]);
    const ALL: Question = Question::new(What::Items, &PENS[0]);
    #[derive(Debug, PartialEq)]
    struct Pen(u64, String, bool, Option<i64>, Vec<i64>);
    impl Stored for Pen {
        fn read(r: &Row) -> Pen {
            Pen(Field::read(r, 0), Field::read(r, 1), Field::read(r, 2), Field::read(r, 3), crate::database::unpack(r, 4))
        }
        fn values(&self) -> Vec<Value<'_>> {
            vec![self.0.value(), self.1.value(), self.2.value(), self.3.value(), crate::database::pack(&self.4)]
        }
        fn id(&mut self) -> &mut u64 {
            &mut self.0
        }
    }
    const IS_TEXT: &[Test] = &[Test::Compare(Compare::Is, Side::Field("text"), Side::Given, ColumnKind::Text)];
    // The change itself decides which ones fit the next time.
    const MOVE: Question = Question { tests: IS_TEXT, set: &["text"], ..Question::new(What::UpdateAll, &PENS[0]) };
    const FILL: Question = Question { tests: &[Test::Not(&Test::Is("done"))], set: &["size", "tags", "done"], ..Question::new(What::UpdateAll, &PENS[0]) };
    const GONE: Question = Question { tests: IS_TEXT, ..Question::new(What::RemoveAll, &PENS[0]) };
    const EMPTY: Question = Question::new(What::RemoveAll, &PENS[0]);
    for temp in each() {
        let db = temp.open(&PENS).unwrap();
        let all = |db: &Database| -> Vec<(u64, String)> { db.select::<Pen>(&ALL, &[]).into_iter().map(|p| (p.0, p.1)).collect() };
        let is = |wanted: &[(u64, &str)]| assert_eq!(all(&db), wanted.iter().map(|(id, t)| (*id, t.to_string())).collect::<Vec<_>>());
        for (text, done) in [("a", true), ("b", false), ("a", false), ("a ", true)] {
            db.add(&ADD, &mut Pen(0, text.into(), done, Some(1), vec![1]));
        }
        db.change(&MOVE, &["c".to_string().value(), "a".to_string().value()]);
        is(&[(1, "c"), (2, "b"), (3, "c"), (4, "a ")]);
        // Nothing fits any more.
        db.change(&MOVE, &["d".to_string().value(), "a".to_string().value()]);
        is(&[(1, "c"), (2, "b"), (3, "c"), (4, "a ")]);

        db.change(&FILL, &[Value::Null, crate::database::pack(&vec![7i64, 8]), Value::Boolean(true)]);
        let pens = db.select::<Pen>(&ALL, &[]);
        assert_eq!(pens[0], Pen(1, "c".into(), true, Some(1), vec![1]));
        assert_eq!(pens[2], Pen(3, "c".into(), true, None, vec![7, 8]));

        // In a unit it sees what that did before, and all of it can be undone.
        for worked in [false, true] {
            let unit = db.begin();
            db.add(&ADD, &mut Pen(9, "c".into(), true, None, Vec::new()));
            db.change(&GONE, &["c".to_string().value()]);
            is(&[(2, "b"), (4, "a ")]);
            db.change(&MOVE, &["c".to_string().value(), "b".to_string().value()]);
            is(&[(2, "c"), (4, "a ")]);
            unit.end(worked);
            if !worked {
                is(&[(1, "c"), (2, "b"), (3, "c"), (4, "a ")]);
            }
        }
        is(&[(2, "c"), (4, "a ")]);
        // The index followed.
        db.change(&GONE, &["c".to_string().value()]);
        is(&[(4, "a ")]);
        db.change(&EMPTY, &[]);
        is(&[]);
    }
}

#[test]
fn decimal_scale_matches_row_updates() {
    const PRICE: Column = Column { name: "price", kind: ColumnKind::Decimal, optional: false };
    static PRICES: [Table; 1] = [table(&[TEXT, PRICE], &[&["text"]])];
    const ADD: Question = Question::new(What::Add, &PRICES[0]);
    const ALL: Question = Question::new(What::Items, &PRICES[0]);
    const UPDATE: Question = Question::new(What::Update, &PRICES[0]);
    const FILTER: &[Test] = &[Test::Compare(Compare::Is, Side::Field("text"), Side::Given, ColumnKind::Text)];
    const MATCHES: Question = Question { tests: FILTER, ..ALL };
    const SCALE: Question = Question { tests: FILTER, set: &["price"], scale: true, ..Question::new(What::UpdateAll, &PRICES[0]) };
    const CHECK: Question = Question { what: What::Any, ..SCALE };

    #[derive(Debug, PartialEq)]
    struct Price(u64, String, f64);
    impl Stored for Price {
        fn read(row: &Row) -> Self {
            Price(Field::read(row, 0), Field::read(row, 1), Field::read(row, 2))
        }
        fn values(&self) -> Vec<Value<'_>> {
            vec![self.0.value(), self.1.value(), self.2.value()]
        }
        fn id(&mut self) -> &mut u64 {
            &mut self.0
        }
    }

    let label = "red\nmedium";
    let factor = -1.5;
    let seed = |db: &Database| {
        for (text, price) in [(label, 2.5), ("red", 5.0), (label, -4.0), ("blue", 0.25)] {
            db.add(&ADD, &mut Price(0, text.into(), price));
        }
    };
    let sqlite = Temp::file();
    let reference = sqlite.open(&PRICES).unwrap();
    seed(&reference);
    assert!(reference.try_scale_decimal(&SCALE, &CHECK, &[Value::Real(factor), Value::Text(label.into())]));
    let expected = reference.select::<Price>(&ALL, &[]);
    assert_eq!(expected.iter().map(|row| row.2).collect::<Vec<_>>(), [-3.75, 5.0, 6.0, 0.25]);

    for temp in each() {
        let db = temp.open(&PRICES).unwrap();
        seed(&db);
        let native = db.begin();
        assert!(db.try_scale_decimal(&SCALE, &CHECK, &[Value::Real(factor), Value::Text(label.into())]));
        assert_eq!(db.select::<Price>(&ALL, &[]), expected);
        native.end(false);
        let before = db.select::<Price>(&ALL, &[]);
        for commit in [false, true] {
            let unit = db.begin();
            for mut row in db.select::<Price>(&MATCHES, &[Value::Text(label.into())]) {
                row.2 *= factor;
                db.update(&UPDATE, &row);
            }
            assert_eq!(db.select::<Price>(&ALL, &[]), expected);
            unit.end(commit);
            assert_eq!(db.select::<Price>(&ALL, &[]), if commit { &expected } else { &before }.as_slice());
        }
        #[cfg(feature = "postgres")]
        if matches!(&temp, Temp::Far(_, crate::sql::Dialect::Postgres)) {
            let unit = db.begin();
            db.add(&ADD, &mut Price(0, "extreme".into(), f64::MAX));
            let values = [Value::Real(2.0), Value::Text(label.into())];
            assert!(db.try_scale_decimal(&SCALE, &CHECK, &values));
            let rows = db.select::<Price>(&ALL, &[]);
            assert_eq!(rows.iter().map(|row| row.2).collect::<Vec<_>>(), [-7.5, 5.0, 12.0, 0.25, f64::MAX]);
            assert!(!db.try_scale_decimal(&SCALE, &CHECK, &[Value::Real(2.0), Value::Text("extreme".into())]));
            assert!(!db.try_scale_decimal(&SCALE, &CHECK, &[Value::Real(1e-200), Value::Text(label.into())]));
            assert_eq!(db.select::<Price>(&ALL, &[]), rows);
            unit.end(false);
            assert_eq!(db.select::<Price>(&ALL, &[]), expected);
        }
    }
}

#[cfg(feature = "far")]
#[test]
fn a_lost_connection_comes_back() {

    for temp in each().into_iter().skip(1) {
        let db = temp.open(&NOTES).unwrap();
        add(&db, "a");
        #[allow(irrefutable_let_patterns)]
        let Temp::Far(address, dialect) = &temp else { continue };
        // It does not close them when someone asks: see the next test.
        if *dialect == crate::sql::Dialect::MongoDb {
            continue;
        }
        let close = if *dialect == crate::sql::Dialect::Postgres {
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = current_database() AND pid <> pg_backend_pid()"
        } else {
            "DECLARE @s NVARCHAR(MAX) = N''; SELECT @s += N'KILL ' + CONVERT(NVARCHAR(10), session_id) + N';' FROM sys.dm_exec_sessions WHERE database_id = DB_ID() AND is_user_process = 1 AND session_id <> @@SPID; EXEC (@s)"
        };
        // While nobody uses it, and halfway a unit.
        server(address, *dialect, close);
        assert_eq!(texts(&db), ["a"]);
        let first = std::cell::Cell::new(true);
        trying(|| {
            let unit = db.begin();
            add(&db, "b");
            if first.replace(false) {
                server(address, *dialect, close);
            }
            add(&db, "c");
            unit.end(true);
        });
        assert_eq!(texts(&db), ["a", "b", "c"]);
    }
}

/// What a database far away cannot see in this program: another copy of it.
#[cfg(feature = "mongodb")]
#[test]
fn two_copies_with_one_mongodb() {
    fn start(c: &mut crate::database::First) -> Result<(), String> {
        fill(c, &ADD, (0..3).map(|n| Note { id: 0, text: format!("first {n}"), stars: None }).collect())
    }
    let Some(temp) = Temp::mongo() else { return };
    let Temp::Far(here, dialect) = &temp else { unreachable!() };
    // With another name they do not know about each other.
    let there = crate::place::Address { host: "localhost".into(), ..here.clone() };
    let tables = [Table { start: Some(start), ..table(&[TEXT, STARS], &[&["text"]]) }];

    std::thread::scope(|s| {
        for i in 0..6 {
            let (address, tables) = ([here, &there][i % 2], &tables);
            s.spawn(move || {
                let db = Database::open_far(address.clone(), *dialect, tables).map_err(|e| e.text).unwrap();
                for turn in 0..10 {
                    let work = || {
                        let unit = db.begin();
                        add(&db, &texts(&db).len().to_string());
                        unit.end(true);
                    };
                    // Some can start again, and some cannot.
                    trying(|| if (i + turn) % 3 > 0 { work() } else { crate::database::pause(); work() });
                }
            });
        }
    });

    let found = texts(&temp.open(&tables).unwrap());
    let mut numbers: Vec<usize> = found.iter().filter_map(|t| t.parse().ok()).collect();
    numbers.sort();
    assert_eq!(numbers, (3..63).collect::<Vec<_>>());
    assert_eq!(found.len(), 63);
}

#[cfg(feature = "mongodb")]
#[test]
fn many_new_items_at_once() {
    let Some(temp) = Temp::mongo() else { return };
    let db = temp.open(&NOTES).unwrap();

    let unit = db.begin();
    for n in 0..5000 {
        assert!(add(&db, &"é".repeat(n % 700)) > n as u64);
    }
    let inside = db.begin();
    add(&db, "not this one");
    inside.end(false);
    unit.end(true);

    // More than fits in one answer of MongoDB. No ids are left out, except the one that
    // was used inside.
    let long = "x".repeat(7_000_000);
    for n in 0..3 {
        assert_eq!(add(&db, &long), 5002 + n);
    }
    let found = texts(&db);
    assert_eq!(found.len(), 5003);
    assert!(found[..5000].iter().enumerate().all(|(n, text)| *text == "é".repeat(n % 700)));
    assert!(found[5000..].iter().all(|text| *text == long));
}

#[cfg(feature = "mongodb")]
#[test]
fn documents_in_mongodb() {
    use crate::bson::{Cell, Doc, find};
    const TAGS: Column = Column { name: "tags", kind: ColumnKind::List, optional: false };
    const OWNER: Column = Column { name: "owner", kind: ColumnKind::Type, optional: true };
    const A: Column = Column { name: "a", kind: ColumnKind::Decimal, optional: false };
    const B: Column = Column { name: "b", kind: ColumnKind::Decimal, optional: false };
    static DEEP: [Table; 1] = [table(&[TAGS, OWNER, A, B], &[])];
    const ADD: Question = Question::new(What::Add, &DEEP[0]);
    #[derive(Debug, PartialEq)]
    struct Deep(u64, String, Option<String>, f64, f64);
    impl Stored for Deep {
        fn read(row: &Row) -> Deep {
            Deep(Field::read(row, 0), Field::read(row, 1), Field::read(row, 2), Field::read(row, 3), Field::read(row, 4))
        }
        fn values(&self) -> Vec<Value<'_>> {
            vec![self.0.value(), self.1.value(), self.2.value(), self.3.value(), self.4.value()]
        }
        fn id(&mut self) -> &mut u64 {
            &mut self.0
        }
    }
    macro_rules! fields {
        ($how:ident) => {
            const { &Question { tests: &[Test::Compare(Compare::$how, Side::Field("a"), Side::Field("b"), ColumnKind::Decimal)], ..Question::new(What::Items, &DEEP[0]) } }
        };
    }
    const VISITOR: Question = Question { tests: &[Test::LoggedIn], ..Question::new(What::Items, &DEEP[0]) };
    const LOG_IN: Question = Question::new(What::LogIn, &DEEP[0]);
    let Some(temp) = Temp::mongo() else { return };
    let Temp::Far(address, _) = &temp else { unreachable!() };
    let db = temp.open(&DEEP).unwrap();
    let owner = r#"{"name":"$é","old":[1,2.5,null]}"#;

    for (a, b) in [(1.0, 2.0), (2.0, 2.0), (3.0, 2.0), (f64::NAN, 2.0), (f64::NAN, f64::NAN)] {
        db.add(&ADD, &mut Deep(0, r#"["$a","b"]"#.into(), (a == 1.0).then(|| owner.into()), a, b));
    }
    db.change(&LOG_IN, &[Value::Text("secret".into()), Value::Text("notes".into()), Value::Whole(1), Value::Whole(50)]);

    // For someone who looks in the database, they are real lists and documents.
    let first = mongo(address).first("notes", Doc::new().text("owner.name", "$é")).unwrap().unwrap();
    assert_eq!(find(&first, "tags").and_then(Cell::docs), Some(vec![]));
    assert_eq!(find(&first, "tags").unwrap().json().to_string(), r#"["$a","b"]"#);
    let visitor = |now| db.find::<Deep>(&VISITOR, &[Value::Text("secret".into()), Value::Whole(now)]);
    assert_eq!(visitor(49), Some(Deep(1, r#"["$a","b"]"#.into(), Some(owner.into()), 1.0, 2.0)));
    assert_eq!(visitor(50), None);
    let ids = |q| db.select::<Deep>(q, &[]).iter().map(|d| d.0).collect::<Vec<_>>();
    assert_eq!(ids(fields!(LessThan)), [1]);
    assert_eq!(ids(fields!(AtLeast)), [2, 3]);
    assert_eq!(ids(fields!(Is)), [2]);
    assert_eq!(ids(fields!(IsNot)), [1, 3, 4, 5]);
    // For who watches the server.
    assert_eq!(crate::mongodb::words(&SAME), r#"{"aggregate":"notes","pipeline":[{"$match":{"text":{"$eq":"?"}}},{"$count":"n"}],"cursor":{}}"#);
}

#[cfg(feature = "mongodb")]
#[test]
fn how_mongodb_refuses() {
    use crate::bson::Doc;
    let Some(temp) = Temp::mongo() else { return };
    let Temp::Far(address, dialect) = &temp else { unreachable!() };
    // Without names it refuses nobody.
    if address.user.is_empty() {
        return;
    }
    let error = |address: crate::place::Address| Database::open_far(address, *dialect, &NOTES).err().unwrap().text;

    let said = error(crate::place::Address { password: "other".into(), ..address.clone() });
    assert!(said.contains("Authentication failed"), "{said}");
    let said = error(crate::place::Address { safety: crate::place::Safety::Checked, ..address.clone() });
    assert!(said.contains("add tls=false"), "{said}");

    // What someone else put there stays as it is.
    mongo(address).insert_one("notes", Doc::new().text("_id", "mine"));
    let said = error(address.clone());
    assert!(said.contains("Marteko did not make it"), "{said}");

    // The older way to log in.
    let old = crate::place::Address { user: format!("old{}", std::process::id()), password: "pencil é".into(), login_at: address.database.clone(), ..address.clone() };
    mongo(address).older_user(&old);
    let opened = crate::mongodb::Connection::open(&old).map(drop).map_err(|e| e.text);
    mongo(address).remove_user(&old);
    assert_eq!(opened, Ok(()));
}

/// The same, with something in between that stops.
#[cfg(feature = "mongodb")]
#[test]
fn a_lost_connection_to_mongodb() {
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::sync::Mutex;

    static OPEN: Mutex<Vec<TcpStream>> = Mutex::new(Vec::new());
    let cut = || OPEN.lock().unwrap().drain(..).for_each(|s| drop(s.shutdown(Shutdown::Both)));
    let Some(mut temp) = Temp::mongo() else { return };
    let Temp::Far(address, _) = &mut temp else { unreachable!() };
    let between = TcpListener::bind("127.0.0.1:0").unwrap();
    let there = (address.host.clone(), std::mem::replace(&mut address.port, between.local_addr().unwrap().port()));
    std::thread::spawn(move || {
        for here in between.incoming().flatten() {
            let there = TcpStream::connect(&there).unwrap();
            for (mut from, mut to) in [(&here, &there), (&there, &here)].map(|(a, b)| (a.try_clone().unwrap(), b.try_clone().unwrap())) {
                std::thread::spawn(move || std::io::copy(&mut from, &mut to));
            }
            OPEN.lock().unwrap().extend([here, there]);
        }
    });
    let db = temp.open(&NOTES).unwrap();
    add(&db, "a");

    cut();
    let read = texts(&db);
    let first = std::cell::Cell::new(true);
    trying(|| {
        let unit = db.begin();
        add(&db, "b");
        // It is sent before this.
        assert_eq!(texts(&db).len(), 2);
        if first.replace(false) {
            cut();
        }
        add(&db, "c");
        unit.end(true);
    });

    assert_eq!(read, ["a"]);
    assert_eq!(texts(&db), ["a", "b", "c"]);
}

#[test]
fn a_call_to_another_server_keeps_nobody_waiting() {
    let db = Database::in_memory(&NOTES);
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

// ----------------------------------------------------------------------
// Export and import
// ----------------------------------------------------------------------

const fn column(name: &'static str, kind: ColumnKind, optional: bool) -> Column {
    Column { name, kind, optional }
}

static MOVED: [Table; 2] = [
    Table {
        name: "things",
        columns: &[
            column("whole", ColumnKind::Whole, false),
            column("real", ColumnKind::Decimal, false),
            column("yes", ColumnKind::Boolean, false),
            column("text", ColumnKind::Text, false),
            column("password", ColumnKind::Password, false),
            column("many", ColumnKind::List, false),
            column("other", ColumnKind::Type, true),
            column("maybe", ColumnKind::Text, true),
        ],
        indexes: &[],
        searched: false,
        start: None,
    },
    table(&[TEXT, STARS], &[&["text"]]),
];

fn things(id: i64) -> Vec<Value<'static>> {
    let texts = ["", "a;b,\"c\"\r\n{[\\", " é 🙂 ", "null", "x"];
    let text = texts[id as usize % texts.len()];
    let other = (id % 2 == 0).then_some("{\"a\":[9007199254740991,\"}\\\"\"]}");
    let maybe = [None, Some(""), Some("5")][id as usize % 3];
    let optional = |text: Option<&'static str>| text.map_or(Value::Null, |t| Value::Text(t.into()));
    vec![
        Value::Whole(id),
        Value::Whole(i64::MAX - id),
        Value::Real(id as f64 / 3.0 - 2e-9),
        Value::Boolean(id % 2 == 0),
        Value::Text(text.into()),
        Value::Text("pbkdf2-sha512$1$a$b".into()),
        Value::Text("[1,\"]\"]".into()),
        optional(other),
        optional(maybe),
    ]
}

/// Only shows the first line that is different.
fn same(one: &str, two: &str) {
    one.lines().zip(two.lines()).for_each(|(a, b)| assert_eq!(a, b));
    assert_eq!(one.len(), two.len());
}

/// Everything in the first list, as the words in a file.
fn moved(db: &Database) -> String {
    let folder = Folder::new();
    crate::moves::export(db, &MOVED, &folder.0, false).unwrap();
    std::fs::read_to_string(folder.0.join("things.json")).unwrap()
}

struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        Folder(std::env::temp_dir().join(format!("marteko-{}-{}-files", std::process::id(), next())))
    }

    fn import(&self, db: &Database) -> Result<String, String> {
        crate::moves::import(db, &crate::moves::files(&MOVED, &self.0)?)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn from_every_database_to_every_other() {
    let all = each();
    let dbs: Vec<Database> = all.iter().map(|t| t.open(&MOVED).unwrap()).collect();
    const NEW: Question = Question::new(What::Add, &MOVED[0]);
    let mut link = dbs[0].take(true).unwrap();
    link.begin(false).unwrap();
    // More than what goes at once, and some ids are missing.
    let ids = || (1..=2300).filter(|id| id % 7 != 0);
    ids().for_each(|id| assert_eq!(link.add(&NEW, &things(id)).unwrap(), id));
    link.commit().unwrap();
    dbs[0].give_back(link, true);
    let wanted = moved(&dbs[0]);
    assert_eq!(wanted.lines().count(), ids().count() + 2);
    assert!(wanted.contains("\"whole\":9223372036854775806,"), "{}", &wanted[..500]);

    // Each gets it from the one before it.
    for (i, db) in dbs.iter().enumerate().skip(1) {
        let folder = Folder::new();
        crate::moves::export(&dbs[i - 1], &MOVED, &folder.0, i % 2 == 1).unwrap();
        assert!(crate::moves::export(&dbs[i - 1], &MOVED, &folder.0, false).unwrap_err().contains("is there already"));
        assert_eq!(folder.import(db).unwrap(), format!("  notes: 0 items\n  things: {} items", ids().count()));
        same(&moved(db), &wanted);
        // A second time does nothing.
        assert!(folder.import(db).unwrap().ends_with(&format!("things: 0 items, and {} that were there already", ids().count())));
        same(&moved(db), &wanted);
        let mut link = db.take(true).unwrap();
        let mut more = things(1);
        more[0] = Value::Null;
        link.begin(false).unwrap();
        assert!(link.add(&NEW, &more).unwrap() > 2300);
        link.rollback().unwrap();
        db.give_back(link, true);
    }
}

#[test]
fn files_that_others_made() {
    let db = Database::in_memory(&MOVED);
    let folder = Folder::new();
    std::fs::create_dir(&folder.0).unwrap();
    let try_it = |name: &str, text: &str| {
        let path = folder.0.join(name);
        std::fs::write(&path, text).unwrap();
        let done = folder.import(&db);
        std::fs::remove_file(path).unwrap();
        done
    };
    let says = |name: &str, text: &str, part: &str| {
        let e = try_it(name, text).unwrap_err();
        assert!(e.contains(part), "{e}");
    };
    // From Excel, and without ids.
    try_it("notes.csv", "\u{feff}stars;text\r\n5;\"a;b\"\r\n;c,d\r\n\r\n").unwrap();
    try_it("notes.json", " [ { \"text\" : \"e\\u00e9\" } , {\"stars\":7,\"text\":\"f\",\"id\": 9}]\n").unwrap();
    assert_eq!(texts(&db), ["a;b", "c,d", "eé", "f"]);

    says("notes.json", "[{\"id\":20,\"text\":\"new\"},{\"id\":9,\"text\":\"other\"}]", "item 2: the database has another item with the id 9");
    says("notes.json", "[{\"id\":20,\"text\":\"new\"},{\"id\":20,\"text\":\"new\"}]", "the id 20 is here twice");
    says("notes.json", "[{\"id\":0,\"text\":\"new\"}]", "an id is 1 or more");
    says("notes.json", "[{\"stars\":1}]", "there is no `text`");
    says("notes.json", "[{\"text\":null}]", "`text` has no value");
    says("notes.json", "[{\"text\":5}]", "`text` is not a text");
    says("notes.json", "[{\"text\":\"a\",\"stars\":1.5}]", "`stars` is not a whole number");
    says("notes.json", "[{\"text\":\"a\",\"size\":1}]", "`notes` has no field `size`");
    for broken in ["", "{}", "[", "[{]", "[{\"text\":\"a\"}", "[{\"text\":\"a\"}] x", "[{\"text\":\"a}]", "[{\"text\"}]", "[{\"text\":}]", "[1]", "[{\"text\":\"a\" \"b\"}]"] {
        says("notes.json", broken, "this is not a list of items");
    }
    says("notes.csv", "", "this file is empty");
    says("notes.csv", "text,stars\na,1\nb", "line 3, there are 1 values here, and 2 names");
    says("notes.csv", "text,stars\n\"a,1\n", "it does not end");
    says("notes.csv", "text,stars\n\"a\"b,1\n", "behind the quote");
    says("pens.json", "[]", "the program has no list `pens`. It has these: things, notes");
    says("notes.txt", "", "there are no files");
    std::fs::write(folder.0.join("notes.csv"), "").unwrap();
    says("notes.json", "[]", "`notes` has two files");
    // Nothing of what was wrong is in it.
    assert_eq!(texts(&db).len(), 4);
}

// ----------------------------------------------------------------------
// `marteko data`
// ----------------------------------------------------------------------

#[cfg(feature = "screen")]
mod screen {
    use super::*;
    use crate::http::Request;
    use crate::own::door::Folder;
    use crate::own::query::{Asked, Query, Seen, Show, Term, Want};
    use crate::screen::{Screen, Source};

    /// Stands in for the Marteko language: `martekodb` has tests for that.
    fn words(words: &str, _: &[(String, marteko::json::Json)], lists: &[Seen]) -> Result<Asked, String> {
        let all: Vec<String> = lists[0].fields.iter().map(|f| f.0.clone()).collect();
        let fields = |names: &[(&str, usize)]| Show::Fields(names.iter().map(|(n, at)| (n.to_string(), *at)).collect());
        let compare = |how, field: &str| Want::Compare(how, Term::Field(field.into()), Term::Given);
        let items = Query { columns: all.clone(), ..Query::new(What::Items, "notes") };
        let few = compare(Compare::AtMost, "stars");
        let text = |text: &str| Value::Text(text.to_string().into());
        let (query, values, show) = match words {
            "all" => (items, vec![], fields(&[("id", 0), ("text", 1), ("stars", 2)])),
            "stars" => (Query { columns: vec!["stars".into()], skip: true, ..items }, vec![Value::Whole(1)], Show::One(1)),
            "few" => (Query { tests: vec![few], sort: Some(("text".into(), true)), most: Most::One, ..items }, vec![Value::Whole(2)], fields(&[("text", 1)])),
            "not" => (Query { tests: vec![Want::Not(Box::new(compare(Compare::Is, "text")))], ..Query::new(What::Count, "notes") }, vec![text("a")], fields(&[])),
            "any" => (Query { tests: vec![compare(Compare::Is, "text")], ..Query::new(What::Any, "notes") }, vec![text("b")], fields(&[])),
            "groups" => (Query { by: "text".into(), sums: vec!["stars".into()], ..Query::new(What::Groups, "notes") }, vec![], fields(&[("text", 0), ("sum", 2), ("count", 1)])),
            "add" => (Query { columns: all, ..Query::new(What::Add, "notes") }, vec![Value::Null, text("c"), Value::Null], fields(&[])),
            "change" => (Query { set: vec!["stars".into()], tests: vec![few], ..Query::new(What::UpdateAll, "notes") }, vec![Value::Whole(0), Value::Whole(2)], fields(&[])),
            "remove" => (Query { tests: vec![compare(Compare::Is, "text")], ..Query::new(What::RemoveAll, "notes") }, vec![text("a")], fields(&[])),
            _ => return Err("not a question".into()),
        };
        Ok(Asked { query, values, show })
    }

    const KEY: &str = "right";

    fn say(screen: &Screen, key: &str, method: &str, path: &str, body: &str) -> (u16, String) {
        let mut request = Request::new(method, path, body);
        request.authorization = format!("Bearer {key}");
        let r = screen.respond(&request, KEY);
        (r.status, String::from_utf8(r.body).unwrap())
    }

    /// Without how long it took.
    fn ask(screen: &Screen, words: &str, sure: bool) -> String {
        let (status, said) = say(screen, KEY, "POST", "/ask", &format!("{{\"ask\":\"{words}\",\"sure\":{sure}}}"));
        assert_eq!(status, 200, "{words}: {said}");
        said.split(",\"ms\"").next().unwrap().into()
    }

    fn fill(db: &Database) {
        for (text, stars) in [("a", Some(1)), ("b", Some(2)), ("a", Some(5)), ("b", None)] {
            db.add(&ADD, &mut Note { id: 0, text: text.into(), stars });
        }
    }

    fn look(screen: &Screen) {
        assert_eq!(ask(screen, "all", false), r#"{"columns":["id","text","stars"],"rows":[[1,"a",1],[2,"b",2],[3,"a",5],[4,"b",null]],"more":false"#);
        assert_eq!(ask(screen, "stars", false), r#"{"columns":["value"],"rows":[[2],[5],[null]],"more":false"#);
        assert_eq!(ask(screen, "few", false), r#"{"columns":["text"],"rows":[["b"]],"more":false"#);
        assert_eq!(ask(screen, "not", false), r#"{"columns":["count"],"rows":[[2]],"more":false"#);
        assert_eq!(ask(screen, "any", false), r#"{"columns":["any"],"rows":[[true]],"more":false"#);
        assert_eq!(ask(screen, "groups", false), r#"{"columns":["text","sum","count"],"rows":[["a",6,2],["b",2,2]],"more":false"#);
    }

    fn change(screen: &Screen) {
        assert_eq!(ask(screen, "change", false), r#"{"change":"change","list":"notes","count":2}"#);
        assert_eq!(ask(screen, "remove", false), r#"{"change":"remove","list":"notes","count":2}"#);
        assert_eq!(ask(screen, "add", false), r#"{"change":"add","list":"notes","count":1}"#);
        // Nothing happened yet.
        look(screen);
        assert_eq!(ask(screen, "change", true), r#"{"done":"change","list":"notes","count":2}"#);
        assert_eq!(ask(screen, "remove", true), r#"{"done":"remove","list":"notes","count":2}"#);
        assert_eq!(ask(screen, "add", true), r#"{"done":"add","list":"notes","count":1}"#);
        assert_eq!(ask(screen, "all", false), r#"{"columns":["id","text","stars"],"rows":[[2,"b",0],[4,"b",null],[5,"c",null]],"more":false"#);
        assert!(say(screen, KEY, "GET", "/lists", "").1.ends_with(r#""lists":[{"name":"notes","fields":[{"name":"text","kind":"Text"},{"name":"stars","kind":"optional Whole Number"}],"count":3}]}"#));
    }

    #[test]
    fn every_database() {
        for temp in each() {
            fill(&temp.open(&NOTES).unwrap());
            let db = temp.open(&[]).unwrap();
            let screen = Screen::new("ShopData", &NOTES, words, Source::Database(db));
            change(&screen);
            drop(screen);
            assert_eq!(texts(&temp.open(&NOTES).unwrap()), ["b", "b", "c"]);
        }
    }

    #[test]
    fn while_the_app_runs_and_after_that() {
        let temp = Temp::own();
        let Temp::Own(folder) = &temp else { unreachable!() };
        assert!(Folder::new(folder).is_err());
        let app = temp.open(&NOTES).unwrap();
        fill(&app);
        let screen = Screen::new("ShopData", &NOTES, words, Source::Folder(Folder::new(folder).unwrap()));
        look(&screen);
        add(&app, "d");
        assert!(ask(&screen, "all", false).contains("[5,\"d\",null]"));
        app.change(&REMOVE, &[Value::Whole(5)]);
        // The app stops, and starts again.
        drop(app);
        while !crate::own::is_free(folder) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        look(&screen);
        let app = temp.open(&NOTES).unwrap();
        look(&screen);
        assert_eq!(ask(&screen, "remove", true), r#"{"done":"remove","list":"notes","count":2}"#);
        assert_eq!(texts(&app), ["b", "b"]);
    }

    #[test]
    fn only_who_has_the_key() {
        let screen = Screen::new("ShopData", &NOTES, words, Source::Database(Database::in_memory(&NOTES)));
        for key in ["", "wrong", "righ", "rightt"] {
            assert_eq!(say(&screen, key, "POST", "/ask", "{\"ask\":\"all\"}").0, 401);
            assert_eq!(say(&screen, key, "GET", "/lists", "").0, 401);
        }
        let (status, page) = say(&screen, "", "GET", "/", "");
        assert!(status == 200 && !page.contains("notes"));
        for body in ["", "x", "{}", "{\"ask\":5}", "{\"ask\":\"what\"}"] {
            assert_eq!(say(&screen, KEY, "POST", "/ask", body).0, 400);
        }
    }
}
