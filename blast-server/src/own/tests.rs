//! What only BLAST's own database can do wrong: its files. `database_tests.rs` has the rest.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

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

struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        Folder(std::env::temp_dir().join(format!("blast-own-{}-{next}", std::process::id())))
    }

    fn open(&self, tables: &[Table], long: u64) -> Result<Arc<Store>, String> {
        let mut opened = Store::open_with(&self.0, tables, long)?;
        opened.unit.commit().map_err(|e| e.text)?;
        Ok(opened.store)
    }

    /// The names of the files, without the one that is always there.
    fn files(&self) -> Vec<String> {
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
    let store = folder.open(&NOTES, u64::MAX).unwrap();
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
        let store = folder.open(&NOTES, u64::MAX).unwrap();
        let found = all(&store);
        let at = after[seen..].iter().position(|a| *a == found).unwrap_or_else(|| panic!("{end}: half a unit: {found:?}"));
        seen += at;
        // It goes on from there.
        add(&mut Connection::new(&store), "more", 3);
        let more = all(&store);
        drop(store);
        assert_eq!(all(&folder.open(&NOTES, u64::MAX).unwrap()), more);
    }

    assert_eq!(seen, after.len() - 1);
}

#[test]
fn a_damaged_file_is_not_used() {
    let folder = Folder::new();
    let store = folder.open(&NOTES, 0).unwrap();
    add(&mut Connection::new(&store), "a", 1);
    store.tidy().unwrap();
    assert_eq!(folder.files(), ["2.items", "2.log"]);
    drop(store);
    let items = folder.0.join("2.items");
    let mut bytes = std::fs::read(&items).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&items, bytes).unwrap();

    let error = folder.open(&NOTES, 0).err().unwrap();

    assert!(error.contains("2.items is damaged"), "{error}");
}

#[test]
fn a_new_log_while_everyone_is_busy() {
    let folder = Folder::new();
    let store = folder.open(&NOTES, 2000).unwrap();
    let busy = AtomicBool::new(true);
    std::thread::scope(|s| {
        let writers: Vec<_> = (0..4).map(|i| {
            let store = &store;
            s.spawn(move || {
                let mut mine = Vec::new();
                for n in 0..500 {
                    let mut c = Connection::new(store);
                    c.begin(false).unwrap();
                    // Two that belong together.
                    let id = add(&mut c, &format!("{i} {n}"), 1);
                    assert_eq!(add(&mut c, &format!("{i} {n}"), 2), id + 1);
                    mine.push(id);
                    if n % 3 == 0 {
                        let old = mine.swap_remove(n % mine.len());
                        c.change(&REMOVE, &[Value::Whole(old)]).unwrap();
                        c.change(&REMOVE, &[Value::Whole(old + 1)]).unwrap();
                    }
                    c.commit().unwrap();
                }
            })
        }).collect();
        s.spawn(|| {
            while busy.load(Ordering::Relaxed) {
                store.tidy().unwrap();
            }
        });
        s.spawn(|| {
            while busy.load(Ordering::Relaxed) {
                assert_eq!(all(&store).len() % 2, 0);
            }
        });
        writers.into_iter().for_each(|w| w.join().unwrap());
        busy.store(false, Ordering::Relaxed);
    });
    let before = all(&store);
    assert!(store.tidy().is_ok());
    drop(store);

    let files = folder.files();
    let store = folder.open(&NOTES, 2000).unwrap();

    assert!(files.len() == 2 && files[0] != "1.log", "{files:?}");
    assert_eq!(all(&store), before);
    // Also after the last one was removed, nobody gets its id again.
    let last = *before.keys().next_back().unwrap();
    assert!(add(&mut Connection::new(&store), "next", 0) > last);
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
    store.tidy().unwrap();
    drop(store);

    let store = folder.open(&NOTES, 0).unwrap();

    assert_eq!((ids, add(&mut Connection::new(&store), "c", 1)), ([1, 2], 3));
}

#[test]
fn it_stopped_before_the_items_were_whole() {
    let folder = Folder::new();
    let store = folder.open(&NOTES, 0).unwrap();
    add(&mut Connection::new(&store), "a", 1);
    let first = std::fs::read(folder.0.join("1.log")).unwrap();
    store.tidy().unwrap();
    add(&mut Connection::new(&store), "b", 1);
    let before = all(&store);
    drop(store);
    std::fs::write(folder.0.join("1.log"), first).unwrap();
    std::fs::rename(folder.0.join("2.items"), folder.0.join("2.new")).unwrap();

    let store = folder.open(&NOTES, 0).unwrap();

    assert_eq!(all(&store), before);
    assert_eq!(folder.files(), ["1.log", "2.log"]);
    store.tidy().unwrap();
    assert_eq!(folder.files(), ["3.items", "3.log"]);
}

#[test]
fn what_the_program_does_not_know_stays() {
    const UPDATE: Question = Question::new(What::Update, &ONLY_TEXT[0]);
    let folder = Folder::new();
    add(&mut Connection::new(&folder.open(&NOTES, u64::MAX).unwrap()), "a", 5);

    // Without its stars, and then without the whole list.
    let store = folder.open(&ONLY_TEXT, u64::MAX).unwrap();
    Connection::new(&store).change(&UPDATE, &[Value::Whole(1), Value::Text("b".into())]).unwrap();
    drop(store);
    drop(folder.open(&[], u64::MAX).unwrap());

    assert_eq!(all(&folder.open(&NOTES, u64::MAX).unwrap()), [(1, ("b".to_string(), 5))].into());
}

/// Not a test: the next one runs it, and stops it.
#[test]
#[ignore]
fn writes_until_someone_stops_it() {
    let Some(folder) = std::env::var_os("BLAST_TEST_FOLDER") else { return };
    let opened = Store::open_with(Path::new(&folder), &NOTES, 100_000);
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
                opened.store.tidy().unwrap();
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
            .env("BLAST_TEST_FOLDER", &folder.0)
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

        let found = all(&folder.open(&NOTES, u64::MAX).unwrap());

        assert!(!told.is_empty());
        assert!(told.iter().all(|id| found.contains_key(id)), "something is lost");
        assert_eq!(found.len() % 2, 0, "half a unit");
    }
}

#[test]
fn only_one_program_at_a_time() {
    let folder = Folder::new();
    let store = folder.open(&NOTES, u64::MAX).unwrap();
    std::thread::scope(|s| {
        // It waits until the other one is gone.
        let second = s.spawn(|| folder.open(&NOTES, u64::MAX).map(|store| all(&store).len()));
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
    let store = folder.open(&NOTES, u64::MAX).unwrap();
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
    store.tidy().unwrap();
    println!("written again in {:?}: {} bytes", begin.elapsed(), std::fs::metadata(folder.0.join("2.items")).unwrap().len());
    drop(store);
    let begin = Instant::now();
    let _store = folder.open(&NOTES, 0).unwrap();
    println!("opened in {:?}; look at the memory now", begin.elapsed());
    std::thread::sleep(Duration::from_secs(4));
}
