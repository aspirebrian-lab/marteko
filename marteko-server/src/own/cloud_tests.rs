//! More than one server with one database in Azure, and an Azure that does not always work.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use super::cloud::Limits;
use super::fake_azure::Azure;
use super::tests::{Found, NOTES, ONLY_TEXT, REMOVE, TEXT, add, all, note_table};
use super::query::Look;
use super::{Connection, Store};
use crate::question::{Column, ColumnKind, Question, Table, Value, What};

fn limits(long: u64, pieces: u64) -> Limits {
    Limits { long, pieces, look: Duration::from_millis(20) }
}

fn open_with(azure: &Azure, tables: &[Table], limits: impl Fn() -> Limits) -> Arc<Store> {
    open_with_memory(azure, tables, None, limits)
}

fn open_with_memory(azure: &Azure, tables: &[Table], memory: Option<usize>, limits: impl Fn() -> Limits) -> Arc<Store> {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let opened = Store::open_azure_with(&azure.address(), "ShopData", &Look::all(tables), false, memory, limits());
        match opened.and_then(|mut o| o.unit.commit().map(|()| o.store.clone())) {
            Ok(store) => return store,
            Err(e) => assert!(e.again && Instant::now() < until, "{}", e.text),
        }
    }
}

/// A real Azure check, deliberately opt-in so normal test runs never create cloud resources.
/// Run one test with MARTEKO_AZURE_TEST_ADDRESS set to a private Blob container URL.
#[test]
#[ignore = "requires an explicitly provisioned Azure Storage account and az login"]
fn live_blob_larger_than_memory_survives_abrupt_stop() {
    const MEMORY_MB: usize = 16;
    const ROWS: usize = 72;
    const ROW_BYTES: usize = 1 << 20;
    const TEST: &str = "own::cloud_tests::live_blob_larger_than_memory_survives_abrupt_stop";

    let address = std::env::var("MARTEKO_AZURE_TEST_ADDRESS")
        .expect("set MARTEKO_AZURE_TEST_ADDRESS to https://<account>.blob.core.windows.net/<private-container>");
    let database = std::env::var("MARTEKO_AZURE_TEST_DATABASE").unwrap_or_else(|_| "asp27-live".into());

    if std::env::var("MARTEKO_AZURE_TEST_STAGE").as_deref() == Ok("write") {
        let stats = super::blob::live_stats();
        stats.reset();
        let started = Instant::now();
        let (baseline, _) = working_set_bytes();
        let store = loop {
            match Store::open_azure(&address, &database, &NOTES, Some(MEMORY_MB)) {
                Ok(mut opened) => {
                    opened.unit.commit().unwrap();
                    break opened.store;
                }
                Err(e) if e.again => std::thread::sleep(Duration::from_secs(1)),
                Err(e) => panic!("cannot open Azure-backed database: {}", e.text),
            }
        };
        for index in 0..ROWS {
            let fill = (b'a' + (index % 26) as u8) as char;
            let text = fill.to_string().repeat(ROW_BYTES);
            let id = add(&mut Connection::new(&store), &text, index as i64);
            assert_eq!(id, index as i64 + 1);
        }
        let write_time = started.elapsed();
        let (requests, reads, writes, deletes, request_bytes, response_bytes) = stats.snapshot();
        let (peak, current) = working_set_bytes();
        println!(
            "ASP-27 live Azure write phase: {ROWS} rows, {} MiB logical data, MartekoDB memory budget {MEMORY_MB} MiB; {requests} HTTP operations ({reads} reads, {writes} writes, {deletes} deletes), {request_bytes} request-body bytes, {response_bytes} response-body bytes, {write_time:?}; test-process working set baseline {baseline} MiB, peak {peak} MiB, at end {current} MiB (includes Rust test harness)",
            ROWS * ROW_BYTES / (1 << 20)
        );
        use std::io::Write;
        std::io::stdout().flush().unwrap();
        // Deliberately do not drop the store or join its Azure worker. This models an abrupt stop.
        std::process::exit(0);
    }

    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", TEST, "--ignored", "--nocapture"])
        .env("MARTEKO_AZURE_TEST_STAGE", "write")
        .output()
        .expect("start the isolated write process");
    let child_output = String::from_utf8_lossy(&child.stdout);
    print!("{child_output}");
    let child_error = String::from_utf8_lossy(&child.stderr);
    eprint!("{child_error}");
    assert!(child.status.success(), "write process failed: {}", child.status);

    let reopen_started = Instant::now();
    let (baseline, _) = working_set_bytes();
    let stats = super::blob::live_stats();
    stats.reset();
    let opened = Store::open_azure(&address, &database, &NOTES, Some(MEMORY_MB))
        .unwrap_or_else(|e| panic!("after abrupt stop, Azure data could not reopen: {}", e.text));
    let store = opened.store;
    let verified = AtomicUsize::new(0);
    let bytes = AtomicUsize::new(0);
    let keep = |row: &super::Row| {
        let id = row.whole(0);
        let text = row.text(1);
        assert!((1..=ROWS as i64).contains(&id));
        let fill = (b'a' + ((id - 1) as usize % 26) as u8) as char;
        assert_eq!(text.len(), ROW_BYTES);
        assert!(text.bytes().all(|byte| byte == fill as u8), "row {id} changed after restart");
        assert_eq!(row.whole(2), id - 1);
        verified.fetch_add(1, Ordering::Relaxed);
        bytes.fetch_add(text.len(), Ordering::Relaxed);
    };
    Connection::new(&store).ask(&super::tests::ALL, &[], keep).unwrap();
    let (verified, bytes) = (verified.into_inner(), bytes.into_inner());
    assert_eq!(verified, ROWS, "some Azure rows were lost on abrupt stop");
    assert_eq!(bytes, ROWS * ROW_BYTES);
    let (requests, reads, writes, deletes, request_bytes, response_bytes) = stats.snapshot();
    let (peak, current) = working_set_bytes();
    println!(
        "ASP-27 live Azure recovery phase: verified {verified} rows / {} MiB after abrupt process exit, MartekoDB memory budget {MEMORY_MB} MiB; {requests} HTTP operations ({reads} reads, {writes} writes, {deletes} deletes), {request_bytes} request-body bytes, {response_bytes} response-body bytes; reopen+scan {:?}; test-process working set baseline {baseline} MiB, peak {peak} MiB, at end {current} MiB (includes Rust test harness)",
        bytes / (1 << 20), reopen_started.elapsed()
    );
}

#[cfg(windows)]
fn working_set_bytes() -> (u64, u64) {
    #[repr(C)]
    struct Counters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
    }
    #[link(name = "psapi")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn GetProcessMemoryInfo(process: *mut std::ffi::c_void, counters: *mut Counters, size: u32) -> i32;
    }
    let mut counters = Counters {
        cb: std::mem::size_of::<Counters>() as u32,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
        private_usage: 0,
    };
    // SAFETY: the OS writes a PROCESS_MEMORY_COUNTERS_EX-sized struct to valid stack memory.
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
    assert_ne!(ok, 0, "GetProcessMemoryInfo failed");
    (counters.peak_working_set_size as u64 / (1 << 20), counters.working_set_size as u64 / (1 << 20))
}

#[cfg(not(windows))]
fn working_set_bytes() -> (u64, u64) { (0, 0) }

#[test]
fn a_blob_snapshot_larger_than_memory_reopens() {
    let azure = Azure::start();
    let started = Instant::now();
    let quick_snapshot = || limits(0, u64::MAX);
    let store = open_with_memory(&azure, &NOTES, Some(16), quick_snapshot);
    let text = "z".repeat(9 << 20);
    let id = add(&mut Connection::new(&store), &text, 9);
    drop(store);

    let until = Instant::now() + Duration::from_secs(20);
    while !azure.names().iter().any(|name| name.ends_with(".items")) {
        assert!(Instant::now() < until, "Azure snapshot was not written");
        std::thread::sleep(Duration::from_millis(10));
    }
    let reopened = open_with_memory(&azure, &NOTES, Some(16), quick_snapshot);
    let found = all(&reopened);
    assert_eq!(found.get(&id), Some(&(text, 9)));
    println!(
        "fake Azure large-snapshot check: memory limit 16 MB, row 9 MiB, {} reads / {} writes, {} read bytes / {} written bytes, {:?}",
        azure.reads.load(Ordering::Relaxed), azure.writes.load(Ordering::Relaxed),
        azure.read_bytes.load(Ordering::Relaxed), azure.write_bytes.load(Ordering::Relaxed), started.elapsed()
    );
}

fn open(azure: &Azure) -> Arc<Store> {
    open_with(azure, &NOTES, || limits(u64::MAX, u64::MAX))
}

/// What the others did comes in a bit later.
fn wait_for(store: &Arc<Store>, wanted: &Found) {
    let until = Instant::now() + Duration::from_secs(20);
    while all(store) != *wanted {
        assert!(Instant::now() < until, "{} and not {}", all(store).len(), wanted.len());
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A unit that counts, and stores that. Another one can never store the same number. Starts
/// again when it has to, as `trying` does.
fn count(store: &Arc<Store>, alone: bool) -> usize {
    for tries in 0.. {
        let mut c = Connection::new(store);
        c.begin(alone || tries >= 3).unwrap();
        let mut many = 0;
        c.ask(&super::tests::ALL, &[], |_| many += 1).unwrap();
        let id = add(&mut c, &many.to_string(), many);
        match c.commit() {
            Ok(()) => {
                // This server shows it at once.
                assert!(all(store).contains_key(&id));
                return tries;
            }
            Err(e) => assert!(e.again && !alone && tries < 3, "{}", e.text),
        }
    }
    unreachable!()
}

fn numbers(found: &Found) -> Vec<i64> {
    let mut numbers: Vec<i64> = found.values().map(|(_, stars)| *stars).collect();
    numbers.sort();
    numbers
}

#[test]
fn everything_comes_back() {
    let azure = Azure::start();
    let store = open(&azure);
    for text in ["a", "b", "c"] {
        add(&mut Connection::new(&store), text, 1);
    }
    Connection::new(&store).change(&REMOVE, &[Value::Whole(3)]).unwrap();
    let before = all(&store);
    drop(store);

    let store = open(&azure);

    assert_eq!((all(&store), before.len()), (before, 2));
    assert_eq!(add(&mut Connection::new(&store), "d", 1), 4);
    assert_eq!(azure.names(), ["ShopData/1.log"]);
}

#[test]
fn many_visitors_go_together() {
    let azure = Azure::start();
    let store = open(&azure);
    azure.slow.store(10, Ordering::Relaxed);

    std::thread::scope(|s| {
        for _ in 0..40 {
            s.spawn(|| (0..5).for_each(|_| { add(&mut Connection::new(&store), "a", 1); }));
        }
    });

    assert_eq!(all(&store).len(), 200);
    let appends = azure.blobs.lock().unwrap()["ShopData/1.log"].appends.unwrap();
    assert!(appends < 30, "{appends}");
}

/// Three servers that start and write at the same time, with logs that end all the time.
#[test]
fn servers_never_do_the_same() {
    for bad in [0, 7] {
        let azure = Azure::start();
        azure.bad.store(bad, Ordering::Relaxed);
        let begin = Barrier::new(3);
        let (again, stores) = (AtomicUsize::new(0), std::sync::Mutex::new(Vec::new()));
        std::thread::scope(|s| {
            for _ in 0..3 {
                s.spawn(|| {
                    begin.wait();
                    let store = open_with(&azure, &NOTES, || limits(3000, 12));
                    std::thread::scope(|s| {
                        for i in 0..4 {
                            let (store, again) = (&store, &again);
                            s.spawn(move || {
                                for n in 0..10 {
                                    // Some cannot start again.
                                    again.fetch_add(count(store, i == 0 && n % 3 == 0), Ordering::Relaxed);
                                }
                            });
                        }
                    });
                    stores.lock().unwrap().push(store);
                });
            }
        });
        azure.bad.store(0, Ordering::Relaxed);
        let stores = stores.into_inner().unwrap();
        let new = open(&azure);
        let found = all(&new);

        // As if they came one by one.
        assert_eq!(numbers(&found), (0..120).collect::<Vec<_>>());
        stores.iter().for_each(|s| wait_for(s, &found));
        assert!(again.into_inner() > 0);
        // What is old goes, a bit later.
        let until = Instant::now() + Duration::from_secs(20);
        while azure.names().contains(&"ShopData/1.log".to_string()) {
            assert!(Instant::now() < until, "{:?}", azure.names());
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn a_change_outside_a_unit_also_starts_again() {
    let azure = Azure::start();
    let stores = [open(&azure), open(&azure)];

    std::thread::scope(|s| {
        for store in &stores {
            s.spawn(|| (0..40).for_each(|_| { add(&mut Connection::new(store), "a", 1); }));
        }
    });

    let found = all(&open(&azure));
    assert_eq!(found.len(), 80);
    stores.iter().for_each(|s| wait_for(s, &found));
}

#[test]
fn nobody_sees_what_is_not_stored() {
    let azure = Azure::start();
    let store = open(&azure);
    azure.slow.store(200, Ordering::Relaxed);
    let done = AtomicBool::new(false);

    std::thread::scope(|s| {
        s.spawn(|| {
            add(&mut Connection::new(&store), "a", 1);
            done.store(true, Ordering::SeqCst);
        });
        loop {
            let late = done.load(Ordering::SeqCst);
            let seen = all(&store).len();
            let stored = azure.blobs.lock().unwrap()["ShopData/1.log"].appends;
            assert!(seen == 0 || stored == Some(3), "{stored:?}");
            if late {
                break assert_eq!(seen, 1);
            }
        }
    });
}

/// Units that came after one that was too late are undone too, and the last id as well.
#[test]
fn what_is_undone_leaves_nothing() {
    let azure = Azure::start();
    // It does not look by itself.
    let quiet = || Limits { look: Duration::from_secs(60), ..limits(u64::MAX, u64::MAX) };
    let (one, two) = (open_with(&azure, &NOTES, quiet), open_with(&azure, &NOTES, quiet));
    add(&mut Connection::new(&one), "first", 1);
    let mut c = Connection::new(&two);
    c.begin(false).unwrap();
    assert_eq!(add(&mut c, "late", 1), 1);

    let late = c.commit().unwrap_err();

    assert!(late.again);
    assert_eq!(all(&two), all(&one));
    assert_eq!(add(&mut Connection::new(&two), "second", 1), 2);
}

#[test]
fn a_new_version_while_the_old_one_runs() {
    const DONE: Column = Column { name: "done", kind: ColumnKind::Boolean, optional: false };
    static NEW: [Table; 2] = [Table { name: "more", ..note_table(&[TEXT]) }, note_table(&[DONE, TEXT])];
    const NEW_ADD: Question = Question::new(What::Add, &NEW[1]);
    const NEW_ALL: Question = Question::new(What::Items, &NEW[1]);
    let azure = Azure::start();
    let old = open(&azure);
    add(&mut Connection::new(&old), "a", 5);

    let new = open_with(&azure, &NEW, || limits(0, 2));
    let values = [Value::Null, Value::Boolean(true), Value::Text("b".into())];
    Connection::new(&new).add(&NEW_ADD, &values).unwrap();
    wait_for(&old, &[(1, ("a".into(), 5)), (2, ("b".into(), 0))].into());
    // The old one does not know `done`, and the new one does not know `stars`.
    assert_eq!(add(&mut Connection::new(&old), "c", 7), 3);

    let mut seen = Vec::new();
    let until = Instant::now() + Duration::from_secs(20);
    while seen.len() < 3 && Instant::now() < until {
        seen.clear();
        let keep = |row: &super::Row| seen.push((row.whole(1) != 0, row.is_null(1), row.text(2).into_owned()));
        Connection::new(&new).ask(&NEW_ALL, &[], keep).unwrap();
    }
    assert_eq!(seen, [(false, false, "a".into()), (true, false, "b".into()), (false, false, "c".into())]);
    drop((old, new));
    assert_eq!(all(&open(&azure))[&3], ("c".to_string(), 7));
    drop(open_with(&azure, &ONLY_TEXT, || limits(0, 2)));
}

#[test]
fn a_server_that_was_away_too_long() {
    let azure = Azure::start();
    let sleepy = open_with(&azure, &NOTES, || Limits { look: Duration::from_secs(60), ..limits(u64::MAX, u64::MAX) });
    let store = open_with(&azure, &NOTES, || limits(500, 5));
    let until = Instant::now() + Duration::from_secs(20);
    while azure.names().contains(&"ShopData/1.log".to_string()) {
        assert!(Instant::now() < until, "{:?}", azure.names());
        add(&mut Connection::new(&store), "a", 1);
    }

    // The first try is undone, and the next one works.
    add(&mut Connection::new(&sleepy), "back", 1);

    let found = all(&sleepy);
    assert!(found.values().any(|(text, _)| text == "back"));
    wait_for(&store, &found);
}

#[test]
fn what_azure_refuses() {
    let wrong = |address: &str| Store::open_azure(address, "ShopData", &NOTES, None).map(|_| ()).unwrap_err().text;

    assert!(wrong("http://shop.blob.core.windows.net/data").contains("must start with https://"));
    // Nothing of the key shows.
    let nobody = wrong("http://127.0.0.1:1/account/data?sig=geheim");
    assert!(nobody.contains("cannot reach Azure") && !nobody.contains("geheim"), "{nobody}");
}

/// Not a test: how fast it is when Azure needs 10 ms.
#[test]
#[ignore]
fn how_fast() {
    for visitors in [1, 64, 512] {
        let azure = Azure::start();
        let store = open(&azure);
        azure.slow.store(10, Ordering::Relaxed);
        let (done, begin) = (AtomicUsize::new(0), Instant::now());
        std::thread::scope(|s| {
            for _ in 0..visitors {
                s.spawn(|| {
                    while begin.elapsed() < Duration::from_secs(3) {
                        add(&mut Connection::new(&store), "a new note", 1);
                        done.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
        });
        println!("{visitors} visitors: {} a second", done.into_inner() / 3);
    }
}
