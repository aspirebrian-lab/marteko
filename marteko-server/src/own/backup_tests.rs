//! A copy is only good when everything comes back.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::backup::{Backups, Keeper, Place, Snapshot, of_folder, to_folder};
use super::tests::{Folder, NOTES, ONLY_TEXT, REMOVE, add, all, tidy};
use super::{Connection, Store, file};
use crate::clock::{Moment, When};
use crate::question::Value;

const LARGE: usize = 1 << 30;

fn fill(store: &Arc<Store>, many: i64, long: usize) {
    let mut c = Connection::new(store);
    c.begin(false).unwrap();
    for n in 0..many {
        add(&mut c, &format!("é{n} {}", "x".repeat(long)), n % 5);
    }
    c.commit().unwrap();
}

fn write(store: &Store, to: &Place) -> u64 {
    let mut snapshot = Snapshot::of(store);
    to.write(&mut || snapshot.next()).unwrap().unwrap()
}

/// Every folder and file next to the database whose name starts like this.
fn next_to(folder: &Folder, start: &str) -> Vec<PathBuf> {
    let files = std::fs::read_dir(folder.0.parent().unwrap()).unwrap().map(|f| f.unwrap().path());
    files.filter(|p| p.file_name().unwrap().to_str().unwrap().starts_with(start)).collect()
}

#[test]
fn everything_comes_back() {
    let (from, to, files) = (Folder::new(), Folder::new(), Folder::new());
    // Some of it is in parts, some is fresh, and it is more than one record.
    let store = from.open(&NOTES, 1 << 20).unwrap();
    for _ in 0..5 {
        fill(&store, 1000, 1500);
        tidy(&store).unwrap();
    }
    fill(&store, 50, 10);
    let mut c = Connection::new(&store);
    for id in [1, 700, 5050] {
        c.change(&REMOVE, &[Value::Whole(id)]).unwrap();
    }
    drop(c);
    let before = all(&store);

    // Others go on while it is written. Nothing of that is in the copy.
    let place = Place::File(files.0.join("deep/shop.backup"));
    let mut snapshot = Snapshot::of(&store);
    let stop = AtomicBool::new(false);
    let mut pieces = 0;
    std::thread::scope(|s| {
        s.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                let id = add(&mut Connection::new(&store), "later", 1);
                Connection::new(&store).change(&REMOVE, &[Value::Whole(id % 5000)]).unwrap();
                tidy(&store).unwrap();
            }
        });
        place.write(&mut || {
            pieces += 1;
            snapshot.next()
        }).unwrap().unwrap();
        stop.store(true, Ordering::Relaxed);
    });
    assert!(pieces > 5, "{pieces}");
    assert!(all(&store) != before);
    drop(snapshot);

    let restored = to_folder(&place, &to.0).unwrap();

    assert_eq!((restored.items, restored.old), (before.len() as u64, None));
    let store = to.open(&NOTES, LARGE).unwrap();
    assert!(all(&store) == before);
    // The id of what was removed is not used again.
    assert_eq!(add(&mut Connection::new(&store), "next", 1), 5051);
    drop(store);
    // It is stored, and not only in memory.
    assert_eq!(all(&to.open(&NOTES, LARGE).unwrap()).len(), before.len() + 1);
    // A second time does not write over it.
    assert_eq!(place.write(&mut || unreachable!()), Ok(None));
}

#[test]
fn the_old_data_goes_aside() {
    let (folder, files) = (Folder::new(), Folder::new());
    let path = files.0.join("shop.backup");
    let store = folder.open(&NOTES, LARGE).unwrap();
    fill(&store, 10, 1);
    let first = all(&store);
    drop(store);
    let size = of_folder(&folder.0, &path).unwrap();
    assert_eq!(size, path.metadata().unwrap().len());
    assert!(of_folder(&folder.0, &path).unwrap_err().contains("is there already"));
    let store = folder.open(&NOTES, LARGE).unwrap();
    fill(&store, 5, 1);
    let second = all(&store);
    let place = Place::File(path);
    assert_eq!(to_folder(&place, &folder.0).err().unwrap(), "a program uses the database now: stop it first");
    drop(store);

    let old = [to_folder(&place, &folder.0), to_folder(&place, &folder.0)].map(|r| Folder(r.unwrap().old.unwrap()));

    assert_eq!(all(&folder.open(&NOTES, LARGE).unwrap()), first);
    assert_eq!(all(&old[0].open(&NOTES, LARGE).unwrap()), second);
    assert_eq!(all(&old[1].open(&NOTES, LARGE).unwrap()), first);
}

#[test]
fn fields_of_an_older_version_come_back() {
    let (from, to, files) = (Folder::new(), Folder::new(), Folder::new());
    let store = from.open(&NOTES, LARGE).unwrap();
    fill(&store, 3, 1);
    let before = all(&store);
    drop(store);
    // This version does not have the stars.
    let place = Place::File(files.0.join("shop.backup"));
    write(&from.open(&ONLY_TEXT, LARGE).unwrap(), &place);
    to_folder(&place, &to.0).unwrap();
    assert_eq!(all(&to.open(&NOTES, LARGE).unwrap()), before);
}

#[test]
fn half_a_copy_changes_nothing() {
    let (folder, files) = (Folder::new(), Folder::new());
    let store = folder.open(&NOTES, LARGE).unwrap();
    fill(&store, 4, 3);
    let before = all(&store);
    let path = files.0.join("shop.backup");
    let place = Place::File(path.clone());
    write(&store, &place);
    drop(store);
    let whole = std::fs::read(&path).unwrap();
    let mut bad: Vec<Vec<u8>> = (0..whole.len()).map(|end| whole[..end].to_vec()).collect();
    bad.extend((0..whole.len()).map(|at| {
        let mut other = whole.clone();
        other[at] ^= 4;
        other
    }));
    bad.push([&whole[..], b"x"].concat());
    for bytes in bad {
        std::fs::write(&path, &bytes).unwrap();
        let e = to_folder(&place, &folder.0).err().unwrap();
        assert!(e.ends_with("is not a whole backup of MartekoDB"), "{e}");
    }
    assert_eq!(all(&folder.open(&NOTES, LARGE).unwrap()), before);
    let name = folder.0.file_name().unwrap().to_str().unwrap();
    assert_eq!(next_to(&folder, &format!("{name}-")), Vec::<PathBuf>::new());

    // What goes wrong halfway leaves no file.
    let place = Place::File(files.0.join("other.backup"));
    let mut pieces = [Err("the disk broke".to_string()), Ok(Some(vec![1]))].into_iter();
    let mut next = || pieces.next_back().unwrap();
    assert_eq!(place.write(&mut next), Err("the disk broke".into()));
    assert_eq!(files.files(), ["shop.backup"]);
}

#[test]
fn a_program_that_runs_makes_it_when_asked() {
    let (from, to, files) = (Folder::new(), Folder::new(), Folder::new());
    let store = from.open(&NOTES, LARGE).unwrap();
    file::start(&store).unwrap();
    fill(&store, 20, 5);
    let path = files.0.join("shop.backup");

    let size = of_folder(&from.0, &path).unwrap();

    assert_eq!(size, path.metadata().unwrap().len());
    to_folder(&Place::File(path), &to.0).unwrap();
    assert_eq!(all(&to.open(&NOTES, LARGE).unwrap()), all(&store));
    // Not a folder: the error comes back too.
    std::fs::write(files.0.join("file"), "").unwrap();
    assert!(of_folder(&from.0, &files.0.join("file/shop.backup")).unwrap_err().contains("file"));
    assert!(from.files().iter().all(|f| !f.contains("backup")), "{:?}", from.files());
    assert!(of_folder(&to.0.join("nothing"), &files.0.join("x")).unwrap_err().starts_with("there is no database"));
}

#[test]
fn old_copies_go() {
    let (folder, files) = (Folder::new(), Folder::new());
    let store = folder.open(&NOTES, LARGE).unwrap();
    fill(&store, 2, 1);
    let keeper = Keeper::Folder(files.0.clone());
    assert!(keeper.last("Shop").is_err());
    std::fs::create_dir(&files.0).unwrap();
    assert_eq!(keeper.last("Shop"), Ok(None));
    let half = files.0.join("Shop-2026-12-05-0300.backup.new");
    std::fs::write(&half, "").unwrap();
    let mine = ["notes.txt", "Shop-old.backup", "Shop-2020-01-01-0300-2.backup", "ShopMore-2020-01-01-0300.backup"];
    for name in mine {
        std::fs::write(files.0.join(name), "").unwrap();
    }
    let at = |name: &str| Moment::read(name).unwrap();
    for day in ["2026-11-29", "2026-11-30", "2026-12-01", "2026-12-07"] {
        assert!(keeper.run("Shop", &mut Snapshot::of(&store), None, at(&format!("{day}-0300"))).unwrap().is_some());
    }
    let now = at("2026-12-08-0300");

    let (name, _) = keeper.run("Shop", &mut Snapshot::of(&store), Some(7), now).unwrap().unwrap();

    assert_eq!(name, "Shop-2026-12-08-0300.backup");
    let left = ["Shop-2026-12-01-0300.backup", "Shop-2026-12-07-0300.backup", &name];
    assert_eq!(files.files().into_iter().collect::<BTreeSet<_>>(), left.into_iter().chain(mine).map(String::from).collect());
    assert_eq!(keeper.run("Shop", &mut Snapshot::of(&store), Some(7), now), Ok(None));
    assert_eq!(keeper.last("Shop"), Ok(Some(now)));
}

/// The first one is there at once, and after a start only when one was missed.
#[test]
fn a_copy_that_was_missed() {
    let (folder, files) = (Folder::new(), Folder::new());
    let store = folder.open(&NOTES, LARGE).unwrap();
    // At another time than now.
    let when = When::At((crate::clock::local_time().1 + 12 * 60 * 60) % (24 * 60 * 60));
    let start = || Backups { when, to: Keeper::Folder(files.0.clone()), keep: None }.start_for("Shop", &store).unwrap();
    let wait_for = |count: usize| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while files.files().iter().filter(|f| f.ends_with(".backup")).count() < count {
            assert!(std::time::Instant::now() < until, "{:?}", files.files());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    start();
    wait_for(1);
    start();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(files.files().len(), 1);
    std::fs::rename(files.0.join(&files.files()[0]), files.0.join("Shop-2026-01-01-0300.backup")).unwrap();
    start();
    wait_for(2);
    let file = Keeper::Folder(files.0.join("Shop-2026-01-01-0300.backup"));
    assert!(Backups { when, to: file, keep: None }.start_for("Shop", &store).unwrap_err().contains("cannot go there"));
}

#[cfg(feature = "own-azure")]
#[test]
fn to_azure_and_back() {
    use super::backup::{of_azure, to_azure};
    use super::fake_azure::Azure;
    use super::query::Look;
    let (folder, files, azure, data) = (Folder::new(), Folder::new(), Azure::start(), Azure::start());
    let store = folder.open(&NOTES, LARGE).unwrap();
    fill(&store, 9000, 1500);
    let before = all(&store);
    azure.bad.store(7, Ordering::Relaxed);
    let keeper = Keeper::Azure(azure.address());
    let now = Moment::read("2026-12-08-0300").unwrap();
    for day in ["2026-11-01-0300", "2026-12-07-0300"] {
        // Azure has to say what is there, and it can be busy just then.
        while keeper.run("Shop", &mut Snapshot::of(&store), None, Moment::read(day).unwrap()).is_err() {}
    }
    azure.bad.store(0, Ordering::Relaxed);
    let (name, size) = keeper.run("Shop", &mut Snapshot::of(&store), Some(7), now).unwrap().unwrap();
    assert!(size > 12 << 20);
    assert_eq!(keeper.run("Shop", &mut Snapshot::of(&store), Some(7), now), Ok(None));
    assert_eq!(azure.names(), ["Shop-backups/Shop-2026-12-07-0300.backup".to_string(), format!("Shop-backups/{name}")]);

    // Over another database in Azure.
    let open = || {
        let mut opened = Store::open_azure_with(&data.address(), "Shop", &Look::all(&NOTES), false, None, super::cloud::LIMITS).unwrap();
        opened.unit.commit().unwrap();
        opened.store
    };
    let store = open();
    fill(&store, 3, 1);
    let old = all(&store);
    drop(store);
    let (address, key) = azure.address().split_once('?').map(|(a, k)| (a.to_string(), k.to_string())).unwrap();
    let place = Place::read(&format!("{address}/Shop-backups/{name}?{key}")).unwrap();
    assert_eq!(place.name(), name);

    let restored = to_azure(&place, &data.address(), "Shop", &files.0).unwrap();

    assert_eq!(restored.items, 9000);
    let store = open();
    assert!(all(&store) == before);
    drop(store);
    // What was there is in a file, and that one also goes to a folder.
    let aside = Folder::new();
    to_folder(&Place::File(restored.old.unwrap()), &aside.0).unwrap();
    assert_eq!(all(&aside.open(&NOTES, LARGE).unwrap()), old);
    let path = Place::File(files.0.join("azure.backup"));
    let mut snapshot = of_azure(&data.address(), "Shop").unwrap();
    path.write(&mut || snapshot.next()).unwrap().unwrap();
    to_folder(&path, &aside.0).map(|r| Folder(r.old.unwrap())).unwrap();
    assert!(all(&aside.open(&NOTES, LARGE).unwrap()) == before);
    assert!(of_azure(&data.address(), "Other").err().unwrap().starts_with("there is no database"));
}

/// `cargo test --release --features own how_long_a_copy_takes -- --ignored --nocapture`
#[test]
#[ignore = "this is to look at, and it takes long"]
fn how_long_a_copy_takes() {
    use std::time::Instant;
    let (folder, to, files) = (Folder::new(), Folder::new(), Folder::new());
    let store = folder.open(&NOTES, 64 << 20).unwrap();
    file::start(&store).unwrap();
    for _ in 0..100 {
        fill(&store, 20_000, 100);
    }
    let slowest = |stop: &AtomicBool| {
        let (mut slowest, mut count) = (std::time::Duration::ZERO, 0);
        while !stop.load(Ordering::Relaxed) {
            let start = Instant::now();
            add(&mut Connection::new(&store), "one more", 1);
            slowest = slowest.max(start.elapsed());
            count += 1;
        }
        (slowest, count)
    };
    let place = Place::File(files.0.join("large.backup"));
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        let others = s.spawn(|| slowest(&stop));
        let start = Instant::now();
        let size = write(&store, &place);
        let took = start.elapsed();
        stop.store(true, Ordering::Relaxed);
        println!("{} MB in {took:?}; meanwhile (slowest, stored): {:?}", size / 1_000_000, others.join().unwrap());
    });
    let start = Instant::now();
    let items = to_folder(&place, &to.0).unwrap().items;
    println!("{items} items back in {:?}", start.elapsed());
}
