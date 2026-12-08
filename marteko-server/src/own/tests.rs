//! What only MartekoDB can do wrong: its files. `database_tests.rs` has the rest.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use super::*;
use crate::question::{Column, ColumnKind};

pub(super) const TEXT: Column = Column { name: "text", kind: ColumnKind::Text, optional: false };
const STARS: Column = Column { name: "stars", kind: ColumnKind::Whole, optional: true };
pub(super) static NOTES: [Table; 1] = [note_table(&[TEXT, STARS])];
pub(super) static ONLY_TEXT: [Table; 1] = [note_table(&[TEXT])];
pub(super) const ALL: Question = Question::new(What::Items, &NOTES[0]);
const ADD: Question = Question::new(What::Add, &NOTES[0]);
pub(super) const REMOVE: Question = Question::new(What::Remove, &NOTES[0]);

pub(super) const fn note_table(columns: &'static [Column]) -> Table {
    Table { name: "notes", columns, indexes: &[&["text"]], searched: true, start: None }
}

pub(super) struct Folder(pub PathBuf);

impl Folder {
    pub fn new() -> Folder {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        Folder(std::env::temp_dir().join(format!("marteko-own-{}-{next}", std::process::id())))
    }

    /// `fresh`: how much can be in memory before it goes to a part.
    pub fn open(&self, tables: &[Table], fresh: usize) -> Result<Arc<Store>, String> {
        self.open_with(tables, file::Limits { fresh, cache: 1 << 30 })
    }

    pub fn open_with(&self, tables: &[Table], limits: file::Limits) -> Result<Arc<Store>, String> {
        let mut opened = Store::open_with(&self.0, tables, limits)?;
        opened.unit.commit().map_err(|e| e.text)?;
        Ok(opened.store)
    }

    /// The names of the files, without the one that is always there.
    pub fn files(&self) -> Vec<String> {
        let names = std::fs::read_dir(&self.0).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<String> = names.filter(|n| n != "lock").collect();
        names.sort();
        names
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn add(c: &mut Connection, text: &str, stars: i64) -> i64 {
    c.add(&ADD, &[Value::Null, Value::Text(text.into()), Value::Whole(stars)]).unwrap()
}

pub(super) fn tidy(store: &Arc<Store>) -> Result<(), String> {
    store.file().map_or(Ok(()), |log| log.tidy(store))
}

pub(super) type Found = BTreeMap<i64, (String, i64)>;

pub(super) fn all(store: &Arc<Store>) -> Found {
    let mut found = Found::new();
    let keep = |row: &Row| drop(found.insert(row.whole(0), (row.text(1).into_owned(), row.whole(2))));
    Connection::new(store).ask(&ALL, &[], keep).unwrap();
    found
}

#[test]
fn a_log_that_stops_anywhere() {
    let folder = Folder::new();
    let store = folder.open(&NOTES, usize::MAX).unwrap();
    // What was there after every unit.
    let mut after = vec![Found::new(), all(&store)];
    for unit in 0..6 {
        let mut c = Connection::new(&store);
        c.begin(false).unwrap();
        let first = add(&mut c, &format!("unit {unit}"), 1);
        add(&mut c, "é", 2);
        if unit % 2 == 1 {
            c.change(&REMOVE, &[Value::Whole(first - 2)]).unwrap();
        }
        c.commit().unwrap();
        after.push(all(&store));
    }
    drop(store);
    let log = folder.0.join("1.log");
    let whole = std::fs::read(&log).unwrap();

    let mut seen = 0;
    for end in 0..=whole.len() {
        // As a power cut leaves it: nothing, or something else in its place.
        let mut cut = whole[..end].to_vec();
        cut.extend(match end % 3 {
            0 => vec![],
            1 => vec![0; 40],
            _ => vec![7; 40],
        });
        if end < record::START.len() {
            cut.truncate(end);
        }
        std::fs::write(&log, &cut).unwrap();
        let store = folder.open(&NOTES, usize::MAX).unwrap();
        let found = all(&store);
        let at = after[seen..].iter().position(|a| *a == found).unwrap_or_else(|| panic!("{end}: half a unit: {found:?}"));
        seen += at;
        // It goes on from there.
        add(&mut Connection::new(&store), "more", 3);
        let more = all(&store);
        drop(store);
        assert_eq!(all(&folder.open(&NOTES, usize::MAX).unwrap()), more);
    }

    assert_eq!(seen, after.len() - 1);
}

#[test]
fn the_last_id_stays_used() {
    let folder = Folder::new();
    let store = folder.open(&NOTES, 0).unwrap();
    let mut c = Connection::new(&store);
    let ids = [add(&mut c, "a", 1), add(&mut c, "b", 1)];
    c.change(&REMOVE, &[Value::Whole(2)]).unwrap();
    // Not one that never was there.
    c.change(&REMOVE, &[Value::Whole(50)]).unwrap();
    drop(c);
    tidy(&store).unwrap();
    drop(store);

    let store = folder.open(&NOTES, 0).unwrap();

    assert_eq!((ids, add(&mut Connection::new(&store), "c", 1)), ([1, 2], 3));
}

/// Not a test: the next one runs it, and stops it.
#[test]
#[ignore]
fn writes_until_someone_stops_it() {
    let Some(folder) = std::env::var_os("MARTEKO_TEST_FOLDER") else { return };
    let opened = Store::open_with(Path::new(&folder), &NOTES, file::Limits { fresh: 100_000, cache: 100_000 });
    let mut opened = opened.unwrap();
    opened.unit.commit().unwrap();
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                loop {
                    let mut c = Connection::new(&opened.store);
                    c.begin(false).unwrap();
                    let id = add(&mut c, "a", 1);
                    add(&mut c, "a", 2);
                    c.commit().unwrap();
                    println!("stored {id}");
                }
            });
        }
        s.spawn(|| {
            loop {
                tidy(&opened.store).unwrap();
                opened.store.file().unwrap().merge(&opened.store.clone()).unwrap();
            }
        });
    });
}

#[test]
fn a_program_that_is_stopped_loses_nothing() {
    let folder = Folder::new();
    for round in 0..8 {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "--nocapture", "own::tests::writes_until_someone_stops_it"])
            .env("MARTEKO_TEST_FOLDER", &folder.0)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok);
        let number = |line: String| line.rsplit_once("stored ").and_then(|(_, id)| id.parse::<i64>().ok());
        let mut told: Vec<i64> = lines.by_ref().filter_map(number).take(200 + round * 137).collect();
        child.kill().unwrap();
        // The last line can be half a number.
        let mut rest: Vec<i64> = lines.filter_map(number).collect();
        rest.pop();
        told.extend(rest);
        child.wait().unwrap();

        let found = all(&folder.open(&NOTES, usize::MAX).unwrap());

        assert!(!told.is_empty());
        assert!(told.iter().all(|id| found.contains_key(id)), "something is lost");
        assert_eq!(found.len() % 2, 0, "half a unit");
    }
}

#[test]
fn only_one_program_at_a_time() {
    let folder = Folder::new();
    let store = folder.open(&NOTES, usize::MAX).unwrap();
    std::thread::scope(|s| {
        // It waits until the other one is gone.
        let second = s.spawn(|| folder.open(&NOTES, usize::MAX).map(|store| all(&store).len()));
        std::thread::sleep(Duration::from_millis(100));
        add(&mut Connection::new(&store), "a", 1);
        drop(store);
        assert_eq!(second.join().unwrap(), Ok(1));
    });
}

/// Not a test: how long a start takes with a million items.
#[test]
#[ignore]
fn how_long_a_start_takes() {
    let folder = Folder::new();
    let store = folder.open(&NOTES, usize::MAX).unwrap();
    let mut c = Connection::new(&store);
    c.begin(false).unwrap();
    (0..1_000_000).for_each(|n| drop(c.add(&ADD, &[Value::Null, Value::Text(format!("this is note {n}").into()), Value::Whole(n)])));
    let begin = Instant::now();
    c.commit().unwrap();
    println!("stored in {:?}", begin.elapsed());
    drop((c, store));
    let begin = Instant::now();

    let store = folder.open(&NOTES, 0).unwrap();

    println!("opened in {:?}", begin.elapsed());
    let begin = Instant::now();
    tidy(&store).unwrap();
    println!("a part in {:?}: {} bytes", begin.elapsed(), std::fs::metadata(folder.0.join("1.part")).unwrap().len());
    drop(store);
    let begin = Instant::now();
    let _store = folder.open(&NOTES, 0).unwrap();
    println!("opened in {:?}; look at the memory now", begin.elapsed());
    std::thread::sleep(Duration::from_secs(4));
}
