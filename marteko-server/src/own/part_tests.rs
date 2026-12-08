//! A Marteko database with parts on the disk gives the same as one that has all in memory.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::tests::{ALL, Folder, Found, NOTES, ONLY_TEXT, REMOVE, TEXT, add, all, note_table, tidy};
use super::state::Cell;
use super::*;
use crate::question::{Column, ColumnKind, Compare, Most, Side, Test};

/// So small that almost nothing stays.
const SMALL: file::Limits = file::Limits { fresh: 0, cache: 20_000 };

const UPDATE: Question = Question::new(What::Update, &NOTES[0]);
const BY_TEXT: Test = Test::Compare(Compare::Is, Side::Field("text"), Side::Given, ColumnKind::Text);
const BY_ID: Test = Test::Compare(Compare::Is, Side::Field("id"), Side::Given, ColumnKind::Whole);
const MORE: Test = Test::Compare(Compare::MoreThan, Side::Field("id"), Side::Given, ColumnKind::Whole);

const WITH_ID: Question = Question { tests: &[BY_ID], ..ALL };
const WITH_TEXT: Question = Question { tests: &[BY_TEXT], ..ALL };
const LAST_WITH_TEXT: Question = Question { tests: &[BY_TEXT], sort: Some(("id", true)), most: Most::Given, ..ALL };
const LAST: Question = Question { sort: Some(("id", true)), most: Most::Given, skip: true, ..ALL };
const BY_STARS: Question = Question { sort: Some(("stars", true)), most: Most::Given, skip: true, ..ALL };
const ALL_BY_TEXT: Question = Question { sort: Some(("text", false)), ..ALL };
const COUNT: Question = Question { what: What::Count, tests: &[MORE], ..ALL };
const ANY: Question = Question { what: What::Any, tests: &[MORE], ..ALL };
const GROUPS: Question = Question { what: What::Groups, by: "text", ..ALL };

fn ask(store: &Arc<Store>, q: &'static Question, values: &[Value]) -> Vec<(String, i64, i64)> {
    let mut rows = Vec::new();
    let mut keep = |row: &Row| {
        rows.push(match q.what {
            What::Items => (row.text(1).into_owned(), row.whole(0), row.whole(2)),
            What::Groups => (row.text(0).into_owned(), row.whole(1), 0),
            _ => (String::new(), row.whole(0), 0),
        });
    };
    Connection::new(store).ask(q, values, &mut keep).unwrap();
    rows
}

fn merge(store: &Arc<Store>) {
    // It stops when only itself has the store.
    let mine = store.clone();
    mine.file().unwrap().merge(&mine).unwrap();
}

/// The same numbers every time.
struct Random(u64);

impl Random {
    fn below(&mut self, most: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % most
    }
}

#[test]
fn the_same_as_in_memory() {
    let (one, two) = (Folder::new(), Folder::new());
    let memory = one.open(&NOTES, usize::MAX).unwrap();
    let mut parts = two.open_with(&NOTES, SMALL).unwrap();
    let mut random = Random(7);
    let mut last = 0;
    for round in 0..60 {
        for _ in 0..random.below(8) {
            let mut units = [&memory, &parts].map(Connection::new);
            units.iter_mut().for_each(|c| c.begin(false).unwrap());
            let stays = random.below(5) > 0;
            let before = last;
            for _ in 0..random.below(60) {
                let (what, id) = (random.below(10), 1 + random.below(last + 2) as i64);
                let (text, stars) = (format!("text {}", random.below(12)), random.below(40) as i64);
                let given = units.each_mut().map(|c| match what {
                    0..5 => add(c, &text, stars),
                    5..8 => c.change(&UPDATE, &[Value::Whole(id), Value::Text(text.as_str().into()), Value::Whole(stars)]).map(|()| 0).unwrap(),
                    _ => c.change(&REMOVE, &[Value::Whole(id)]).map(|()| 0).unwrap(),
                });
                assert_eq!(given[0], given[1]);
                last = last.max(given[0] as u64);
            }
            units.iter_mut().for_each(|c| if stays { c.commit().unwrap() } else { c.rollback().unwrap() });
            if !stays {
                last = before;
            }
        }
        match random.below(6) {
            0 | 1 => tidy(&parts).unwrap(),
            2 => {
                tidy(&parts).unwrap();
                merge(&parts);
            }
            3 => {
                drop(parts);
                parts = two.open_with(&NOTES, SMALL).unwrap();
            }
            _ => {}
        }
        let whole = |n: u64| Value::Whole(n as i64);
        let same = |q: &'static Question, values: &[Value]| {
            assert_eq!(ask(&parts, q, values), ask(&memory, q, values), "round {round}");
        };
        for _ in 0..10 {
            let text = || Value::Text(format!("text {}", round % 13).into());
            let (a, b, c) = (random.below(last + 2), random.below(30), random.below(300));
            same(&WITH_ID, &[whole(a)]);
            same(&WITH_TEXT, &[text()]);
            same(&LAST_WITH_TEXT, &[text(), whole(b)]);
            same(&LAST, &[whole(b), whole(c)]);
            same(&BY_STARS, &[whole(b), whole(c)]);
            same(&COUNT, &[whole(a)]);
            same(&ANY, &[whole(a)]);
        }
        for q in [&ALL, &ALL_BY_TEXT, &GROUPS] {
            same(q, &[]);
        }
    }
    assert!(two.files().iter().any(|f| f.ends_with(".part")), "{:?}", two.files());
}

#[test]
fn more_than_fits_in_memory() {
    let folder = Folder::new();
    let limits = file::Limits { fresh: 100_000, cache: 100_000 };
    let store = folder.open_with(&NOTES, limits).unwrap();
    let long = "x".repeat(200);
    for n in 0..20_000 {
        add(&mut Connection::new(&store), &format!("{} {long}", n % 5_000), n);
        if n % 400 == 0 {
            tidy(&store).unwrap();
            merge(&store);
        }
    }
    tidy(&store).unwrap();
    let cache = store.file().unwrap().cache.clone();

    assert_eq!(all(&store).len(), 20_000);
    for id in (1..=20_000).rev().step_by(37) {
        assert_eq!(ask(&store, &WITH_ID, &[Value::Whole(id)])[0].2, id - 1);
        let found = ask(&store, &WITH_TEXT, &[Value::Text(format!("{} {long}", id % 5_000).into())]);
        assert_eq!(found.len(), 4);
    }

    let used = cache.used.load(Ordering::Relaxed);
    assert!((50_000..=100_000).contains(&used), "{used}");
    // Reading it all did not make it any larger, and there are only a few files.
    assert!(folder.files().len() < 15, "{:?}", folder.files());
    drop(store);
    assert_eq!(cache.used.load(Ordering::Relaxed), 0);
    assert_eq!(all(&folder.open_with(&NOTES, limits).unwrap()).len(), 20_000);
}

#[test]
fn everyone_is_busy_while_parts_come_and_go() {
    let folder = Folder::new();
    let limits = file::Limits { fresh: 20_000, cache: 30_000 };
    let store = folder.open_with(&NOTES, limits).unwrap();
    let busy = AtomicBool::new(true);
    std::thread::scope(|s| {
        let writers: Vec<_> = (0..4).map(|i| {
            let store = &store;
            s.spawn(move || {
                let mut mine = Vec::new();
                for n in 0..1500 {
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
                    let seen = ask(store, &WITH_TEXT, &[Value::Text(format!("{i} {n}").into())]);
                    assert_eq!(seen.len() % 2, 0);
                }
            })
        }).collect();
        for job in [|store: &Arc<Store>| tidy(store).unwrap(), merge, |store: &Arc<Store>| assert_eq!(all(store).len() % 2, 0)] {
            s.spawn({
                let (busy, store) = (&busy, &store);
                move || while busy.load(Ordering::Relaxed) { job(store) }
            });
        }
        let done: Vec<_> = writers.into_iter().map(|w| w.join()).collect();
        busy.store(false, Ordering::Relaxed);
        assert!(done.iter().all(Result::is_ok));
    });
    let before = all(&store);
    assert_eq!(before.len(), 4 * 2 * 1000);
    drop(store);

    let store = folder.open_with(&NOTES, limits).unwrap();

    assert_eq!(all(&store), before);
    let last = *before.keys().next_back().unwrap();
    assert!(add(&mut Connection::new(&store), "next", 0) > last);
}

/// Every change of the program here comes after what is stored is in a part.
#[test]
fn the_program_changes() {
    const fn text(optional: bool) -> Column {
        Column { name: "text", kind: ColumnKind::Text, optional }
    }
    const SHELF: Column = Column { name: "shelf", kind: ColumnKind::Text, optional: false };
    static OPTIONAL: [Table; 1] = [note_table(&[text(true)])];
    static SHELVES: [Table; 1] = [Table { indexes: &[&["shelf"], &["text", "shelf"]], ..note_table(&[SHELF, TEXT]) }];
    const ADD_NOTHING: Question = Question::new(What::Add, &OPTIONAL[0]);
    const ON_SHELF: Question = Question {
        tests: &[Test::Compare(Compare::Is, Side::Field("shelf"), Side::Given, ColumnKind::Text)],
        ..Question::new(What::Items, &SHELVES[0])
    };
    let folder = Folder::new();
    let open = |tables| {
        let store = folder.open(tables, 0).unwrap();
        tidy(&store).unwrap();
        store
    };
    add(&mut Connection::new(&open(&NOTES)), "a", 5);
    // Without its stars, and then without the whole list.
    drop(open(&ONLY_TEXT));
    drop(open(&[]));
    assert_eq!(all(&open(&NOTES)), [(1, ("a".to_string(), 5))].into());

    // One that has no text. Then every note has one again: an empty text.
    let store = open(&OPTIONAL);
    Connection::new(&store).add(&ADD_NOTHING, &[Value::Null, Value::Null]).unwrap();
    tidy(&store).unwrap();
    drop(store);
    let store = open(&NOTES);
    assert_eq!(ask(&store, &WITH_TEXT, &[Value::Text("".into())]), [(String::new(), 2, 0)]);
    assert_eq!(ask(&store, &WITH_TEXT, &[Value::Text("a".into())]).len(), 1);
    drop(store);

    // A new field, and the program searches by it at once.
    for _ in 0..2 {
        let store = open(&SHELVES);
        let mut found = Vec::new();
        Connection::new(&store).ask(&ON_SHELF, &[Value::Text("".into())], |row| found.push((row.whole(0), row.text(2).into_owned()))).unwrap();
        assert_eq!(found, [(1, "a".to_string()), (2, String::new())]);
    }
}

#[test]
fn a_damaged_file_is_not_used() {
    let folder = Folder::new();
    let store = folder.open(&NOTES, 0).unwrap();
    add(&mut Connection::new(&store), "a", 1);
    tidy(&store).unwrap();
    drop(store);
    assert_eq!(folder.files(), ["1.part", "2.log", "base"]);
    let with = |name: &str, at: fn(usize) -> usize| {
        let path = folder.0.join(name);
        let good = std::fs::read(&path).unwrap();
        let mut bad = good.clone();
        bad[at(good.len())] ^= 1;
        std::fs::write(&path, bad).unwrap();
        let opened = folder.open(&NOTES, 0);
        let error = opened.map(|store| Connection::new(&store).ask(&ALL, &[], |_| {}).unwrap_err().text);
        std::fs::write(&path, good).unwrap();
        error
    };

    // Its end is read at the start, and a page when someone needs it. The first one is needed
    // at once, to see whether the list has something.
    assert!(with("1.part", |len| len - 1).unwrap_err().contains("1.part is damaged"));
    assert!(with("1.part", |len| len - 40).unwrap_err().contains("1.part is damaged"));
    assert!(with("1.part", |_| 2).unwrap_or_else(|e| e).contains("1.part is damaged"));
    assert!(with("base", |len| len / 2).unwrap_err().contains("base is damaged"));
    assert_eq!(all(&folder.open(&NOTES, 0).unwrap()).len(), 1);
    std::fs::remove_file(folder.0.join("base")).unwrap();
    assert!(folder.open(&NOTES, 0).err().unwrap().contains("base is gone"));
}

#[test]
fn it_stopped_before_the_part_counted() {
    let folder = Folder::new();
    let store = folder.open(&NOTES, 0).unwrap();
    add(&mut Connection::new(&store), "a", 1);
    let first = std::fs::read(folder.0.join("1.log")).unwrap();
    tidy(&store).unwrap();
    add(&mut Connection::new(&store), "b", 1);
    let before = all(&store);
    drop(store);
    let base = std::fs::read(folder.0.join("base")).unwrap();
    // `base` was not there yet, or the old log was not gone yet.
    std::fs::write(folder.0.join("1.log"), &first).unwrap();
    assert_eq!(all(&folder.open(&NOTES, 0).unwrap()), before);
    assert_eq!(folder.files(), ["1.part", "2.log", "base"]);
    std::fs::write(folder.0.join("1.log"), &first).unwrap();
    std::fs::rename(folder.0.join("base"), folder.0.join("base.new")).unwrap();

    let store = folder.open(&NOTES, 0).unwrap();

    assert_eq!(all(&store), before);
    assert_eq!(folder.files(), ["1.log", "2.log", "base.new"]);
    tidy(&store).unwrap();
    assert_eq!(folder.files(), ["2.part", "3.log", "base"]);
    assert_ne!(std::fs::read(folder.0.join("base")).unwrap(), base);
    drop(store);
    assert_eq!(all(&folder.open(&NOTES, 0).unwrap()), before);
}

/// What was removed leaves the disk, and nothing from an old part comes back.
#[test]
fn what_is_removed_goes() {
    let folder = Folder::new();
    let store = folder.open(&NOTES, 0).unwrap();
    let mut c = Connection::new(&store);
    for round in 0..8 {
        (0..10).for_each(|n| _ = add(&mut c, "a", n));
        (0..9).for_each(|n| c.change(&REMOVE, &[Value::Whole(round * 10 + n)]).unwrap());
        tidy(&store).unwrap();
    }
    let before = all(&store);
    assert_eq!(folder.files().len(), 10);

    merge(&store);

    assert_eq!(folder.files().len(), 3, "{:?}", folder.files());
    assert_eq!(all(&store), before);
    drop((c, store));
    assert_eq!(all(&folder.open(&NOTES, 0).unwrap()), before);
}

/// As an older version of Marteko made it.
#[test]
fn a_folder_with_everything_in_one_file() {
    let folder = Folder::new();
    std::fs::create_dir(&folder.0).unwrap();
    let field = |name: &str, kind, optional| Field { name: name.into(), kind, optional, gone: false };
    let fields = vec![field("text", ColumnKind::Text, false), field("stars", ColumnKind::Whole, true)];
    let shapes = Change::Shapes(vec![Shape { name: "notes".into(), fields }]);
    let put = |id| Change::Put(0, Arc::new(Item { id, cells: [Cell::Text("old".into()), Cell::Whole(id)].into() }));
    let write = |name: &str, changes: &[Change]| {
        let mut bytes = record::START.to_vec();
        record::write(&mut bytes, changes).unwrap();
        std::fs::write(folder.0.join(name), bytes).unwrap();
    };
    write("3.items", &[shapes.clone(), put(1), put(2), Change::Used(0, 9)]);
    write("3.log", &[shapes, Change::Remove(0, 1), put(4)]);
    let found: Found = [(2, ("old".into(), 2)), (4, ("old".into(), 4))].into();

    let store = folder.open(&NOTES, usize::MAX).unwrap();
    assert_eq!(all(&store), found);
    tidy(&store).unwrap();
    drop(store);

    assert_eq!(folder.files(), ["1.part", "4.log", "base"]);
    let store = folder.open(&NOTES, usize::MAX).unwrap();
    assert_eq!(all(&store), found);
    assert_eq!(add(&mut Connection::new(&store), "new", 1), 10);
}

/// Not a test: how long a question takes when it is in memory, in a part, and on the disk.
#[test]
#[ignore]
fn how_fast() {
    const MANY: i64 = 1_000_000;
    let folder = Folder::new();
    let time = |what: &str, count: i64, work: &mut dyn FnMut(i64)| {
        let begin = Instant::now();
        (0..count).for_each(work);
        println!("{what}: {:.2} us", begin.elapsed().as_secs_f64() * 1e6 / count as f64);
    };
    let questions = |store: &Arc<Store>, count: i64| {
        let mut c = Connection::new(store);
        let mut random = Random(5);
        time("  find by id", count, &mut |_| c.ask(&WITH_ID, &[Value::Whole(1 + random.below(MANY as u64) as i64)], |_| {}).unwrap());
        time("  the last 20 of a text", count / 10, &mut |_| {
            let text = format!("this is note {}", random.below(1000));
            c.ask(&LAST_WITH_TEXT, &[Value::Text(text.into()), Value::Whole(20)], |_| {}).unwrap();
        });
        time("  count them all", 3, &mut |_| c.ask(&COUNT, &[Value::Whole(5)], |_| {}).unwrap());
    };
    let store = folder.open(&NOTES, usize::MAX).unwrap();
    time("store, one by one", MANY, &mut |n| _ = add(&mut Connection::new(&store), &format!("this is note {}", n % 1000), n));
    println!("in memory");
    questions(&store, 300_000);
    drop(store);
    let store = folder.open(&NOTES, 60_000_000).unwrap();
    time("to a part", 1, &mut |_| tidy(&store).unwrap());
    println!("in a part, and then in the cache");
    Connection::new(&store).ask(&ALL, &[], |_| {}).unwrap();
    questions(&store, 300_000);
    println!("cache: {} MB, files: {:?}", store.file().unwrap().cache.used.load(Ordering::Relaxed) >> 20, folder.files());
    drop(store);
    println!("on the disk (Windows or Linux may still have it in memory)");
    let store = folder.open_with(&NOTES, file::Limits { fresh: 1 << 20, cache: 1 << 20 }).unwrap();
    questions(&store, 30_000);
}

#[test]
fn the_disk_does_not_work_for_a_while() {
    let folder = Folder::new();
    let store = folder.open(&NOTES, 0).unwrap();
    add(&mut Connection::new(&store), "a", 1);
    // Nobody can make a file with this name now.
    std::fs::create_dir(folder.0.join("1.part")).unwrap();

    assert!(tidy(&store).unwrap_err().contains("1.part"));

    // Everyone goes on, with what is on its way and with what came after it.
    let mut c = Connection::new(&store);
    add(&mut c, "b", 2);
    c.change(&REMOVE, &[Value::Whole(1)]).unwrap();
    assert_eq!(all(&store), [(2, ("b".to_string(), 2))].into());
    assert_eq!(ask(&store, &WITH_TEXT, &[Value::Text("a".into())]), []);
    std::fs::remove_dir(folder.0.join("1.part")).unwrap();
    (0..2).for_each(|_| tidy(&store).unwrap());
    assert_eq!(folder.files(), ["2.part", "3.log", "3.part", "base"]);
    drop((c, store));
    assert_eq!(all(&folder.open(&NOTES, 0).unwrap()), [(2, ("b".to_string(), 2))].into());
}

/// Not a test: ten million notes, with 64 MB for them.
#[test]
#[ignore]
fn how_large() {
    const MANY: u64 = 10_000_000;
    let folder = Folder::new();
    let limits = file::Limits { fresh: 8 << 20, cache: 48 << 20 };
    let store = folder.open_with(&NOTES, limits).unwrap();
    file::start(&store).unwrap();
    let begin = Instant::now();
    std::thread::scope(|s| (0..8).for_each(|_| {
        s.spawn(|| (0..MANY / 8).for_each(|n| _ = add(&mut Connection::new(&store), &format!("this is a note with some more text, for shelf {}", n % 100_000), 1)));
    }));
    println!("stored in {:?}", begin.elapsed());
    std::thread::sleep(Duration::from_secs(15));
    let size: u64 = std::fs::read_dir(&folder.0).unwrap().map(|f| f.unwrap().metadata().unwrap().len()).sum();
    println!("{} MB on the disk, in {:?}", size >> 20, folder.files());
    let mut random = Random(3);
    for (what, many) in [("find by id", 200_000), ("the last 20 of a text", 20_000)] {
        let begin = Instant::now();
        for _ in 0..many {
            let mut c = Connection::new(&store);
            if what == "find by id" {
                c.ask(&WITH_ID, &[Value::Whole(1 + random.below(MANY) as i64)], |_| {}).unwrap();
            } else {
                let text = format!("this is a note with some more text, for shelf {}", random.below(100_000));
                c.ask(&LAST_WITH_TEXT, &[Value::Text(text.into()), Value::Whole(20)], |_| {}).unwrap();
            }
        }
        println!("{what}: {:.1} us", begin.elapsed().as_secs_f64() * 1e6 / f64::from(many));
    }
    println!("look at the memory now");
    std::thread::sleep(Duration::from_secs(6));
    drop(store);
    let begin = Instant::now();
    let store = folder.open_with(&NOTES, limits).unwrap();
    println!("opened in {:?}", begin.elapsed());
    assert_eq!(ask(&store, &COUNT, &[Value::Whole(0)])[0].1, MANY as i64);
}
