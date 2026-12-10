//! A Marteko database in a folder on this computer.
//!
//! `base` says which parts there are, and `5.log` has every change that is not in one of them.
//! When there are many, `6.log` starts, and what was in memory goes to a new part. Meanwhile
//! everyone goes on. Then comes a new `base`, with that part and `6.log`, and `5.log` goes.
//!
//! Some parts that are about as large become one larger part, so there never are many. That
//! is also when what was removed leaves the disk.
//!
//! A visitor only hears that something worked when Windows or Linux has it. So nothing is
//! lost when the program stops, however that happens. Once a second, everything goes to the
//! disk: that second is what a power cut can take.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fs::{File, OpenOptions, TryLockError, create_dir_all, read_dir, remove_file, rename};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::numbers::Numbers;
use super::part::{self, Cache, Load, Maker, Map, Part, Place, Sorter, Stop};
use super::record::{self, Reader, START, number, text};
use super::state::{Change, Layer, List, Login, Search, Shape, State, merge};
use super::tree::Tree;
use super::view::Seen;
use super::{Store, lock, look, memory};

const BASE: &[u8] = b"Marteko base 1\n";
/// How much memory stays for the next changes.
const KEEP: usize = 1 << 20;
/// `marteko dev` starts the new server when the old one is not quite gone.
const WAIT: Duration = Duration::from_secs(10);
/// So many parts become one, or more.
const MERGE: usize = 4;

#[derive(Clone, Copy)]
pub(super) struct Limits {
    /// How much memory the changes get before they go to a part.
    pub fresh: usize,
    /// How much memory there is for what is used often.
    pub cache: usize,
}

impl Limits {
    /// `most`: in megabytes, from `app.settings`.
    pub fn of_this_computer(most: Option<usize>) -> Limits {
        let all = memory::for_data(most);
        let fresh = (all / 8).min(64 << 20);
        // There is a second one while the first one goes to the disk.
        Limits { fresh, cache: all - 2 * fresh }
    }
}

pub(super) struct Log {
    folder: PathBuf,
    limits: Limits,
    /// What was not written yet.
    next: Mutex<Next>,
    /// Whoever has this, writes everyone's changes.
    file: Mutex<Open>,
    /// How much was written since the start, of all logs together.
    written: AtomicU64,
    /// The last time, it could not be written.
    trouble: AtomicBool,
    /// How much memory the changes need now.
    weight: AtomicUsize,
    /// Wakes whoever writes the parts.
    bell: Arc<Bell>,
    /// Why the last part could not be written.
    stuck: Mutex<Option<String>>,
    pub cache: Arc<Cache>,
    /// The number of the next part.
    number: AtomicU64,
    /// What is on its way to a part. Whoever has this, writes it.
    cut: Mutex<Option<Cut>>,
    base: Mutex<Base>,
    /// The parts fit what the program knows now, and not what is in `base`. So a new one
    /// comes first.
    must: AtomicBool,
    /// Nobody else uses this folder while this is open.
    _lock: File,
}

#[derive(Default)]
struct Next {
    bytes: Vec<u8>,
    end: u64,
}

struct Open {
    file: File,
    number: u64,
    /// Where the last whole record ends.
    good: u64,
    /// Something is not on the disk yet.
    waits: bool,
    spare: Vec<u8>,
}

/// Everything that is not in the parts, at the start of a log.
struct Cut {
    log: u64,
    shapes: Vec<Shape>,
    last: Vec<i64>,
    logins: Tree<Box<str>, Login>,
}

#[derive(Clone)]
struct Base {
    /// The first log that counts.
    log: u64,
    /// Records with what the lists look like and who is logged in.
    head: Vec<u8>,
    /// The newest first.
    parts: Vec<Arc<Part>>,
}

#[derive(Default)]
struct Bell {
    rang: Mutex<bool>,
    waits: Condvar,
}

impl Bell {
    fn ring(&self) {
        *lock(&self.rang) = true;
        self.waits.notify_one();
    }

    fn wait(&self, most: Duration) {
        let rang = lock(&self.rang);
        let (mut rang, _) = self.waits.wait_timeout_while(rang, most, |rang| !*rang).unwrap_or_else(PoisonError::into_inner);
        *rang = false;
    }
}

pub(super) fn at(what: &Path) -> impl Fn(io::Error) -> String + '_ {
    move |e| format!("{}: {e}", what.display())
}

pub(super) fn damaged(file: &Path) -> String {
    format!("{} is damaged. Put back a copy of the folder, or remove the folder to start again", file.display())
}

/// Only one program at a time.
fn close_door(folder: &Path) -> Result<File, String> {
    let path = folder.join("lock");
    let door = OpenOptions::new().create(true).truncate(false).write(true).open(&path).map_err(at(&path))?;
    let until = Instant::now() + WAIT;
    loop {
        match door.try_lock() {
            Ok(()) => return Ok(door),
            Err(TryLockError::WouldBlock) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            Err(TryLockError::WouldBlock) => {
                return Err("another program uses it now, and only one at a time can do that".into());
            }
            Err(TryLockError::Error(e)) => return Err(at(&path)(e)),
        }
    }
}

/// Does nobody use the database in this folder?
pub(super) fn is_free(folder: &Path) -> Result<bool, String> {
    let path = folder.join("lock");
    let door = OpenOptions::new().create(true).truncate(false).write(true).open(&path).map_err(at(&path))?;
    match door.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(e)) => Err(at(&path)(e)),
    }
}

/// The names in a folder go to the disk. Windows does that by itself.
fn names_to_disk(_folder: &Path) -> Result<(), String> {
    #[cfg(unix)]
    File::open(_folder).and_then(|f| f.sync_all()).map_err(at(_folder))?;
    Ok(())
}

/// Gets every id of a list, and the item when it is not gone.
type OnItem<'a> = dyn FnMut(&mut Maker, i64, Option<Seen>) -> Result<(), String> + 'a;
type Job = fn(&Log, &Arc<Store>) -> Result<(), String>;

/// Two threads that run until nobody uses the store any more: one writes the changes, and one
/// makes a large part of many small ones.
pub(super) fn start(store: &Arc<Store>) -> Result<(), String> {
    let Some(log) = store.file() else { return Ok(()) };
    let jobs: [(&str, Arc<Bell>, Job); 2] = [("marteko data", log.bell.clone(), Log::tidy), ("marteko parts", Arc::default(), Log::merge)];
    for (name, bell, job) in jobs {
        let store = Arc::downgrade(store);
        let run = move || {
            let mut told = String::new();
            loop {
                bell.wait(Duration::from_secs(1));
                let Some(store) = store.upgrade() else { return };
                let Some(log) = store.file() else { return };
                match job(log, &store) {
                    Ok(()) => told.clear(),
                    Err(e) if e == told => {}
                    Err(e) => {
                        eprintln!("error: the database cannot go to the disk: {e}");
                        told = e;
                    }
                }
            }
        };
        std::thread::Builder::new().name(name.into()).spawn(run).map_err(|e| e.to_string())?;
    }
    Ok(())
}

impl Log {
    /// Reads what is not in the parts.
    pub fn open(folder: &Path, limits: Limits) -> Result<(Log, State), String> {
        create_dir_all(folder).map_err(at(folder))?;
        let door = close_door(folder)?;
        let path = |number: u64, end: &str| folder.join(format!("{number}.{end}"));
        let (mut items, mut logs, mut parts) = (Vec::new(), Vec::new(), Vec::new());
        for entry in read_dir(folder).map_err(at(folder))? {
            let name = entry.map_err(at(folder))?.file_name();
            match name.to_str().and_then(|n| n.split_once('.')).map(|(n, end)| (n.parse::<u64>(), end)) {
                Some((Ok(n), "items")) => items.push(n),
                Some((Ok(n), "log")) => logs.push(n),
                Some((Ok(n), "part")) => parts.push(n),
                // The program stopped in the middle of it.
                Some((Ok(n), "new")) => drop(remove_file(path(n, "new"))),
                _ => {}
            }
        }
        let cache = Cache::new(limits.cache);
        let known = folder.join("base");
        let mut used: HashMap<u64, Arc<Part>> = HashMap::new();
        let (mut state, base, old) = match std::fs::read(&known) {
            Ok(bytes) => {
                let read = Base::read(&bytes, &mut |number| match used.entry(number) {
                    Entry::Occupied(part) => Ok(part.get().clone()),
                    Entry::Vacant(place) => Ok(place.insert(Part::open(folder, number, &cache)?).clone()),
                })?;
                let (state, base) = read.ok_or_else(|| damaged(&known))?;
                items.iter().for_each(|n| drop(remove_file(path(*n, "items"))));
                (state, base, false)
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(at(&known)(e)),
            Err(_) if !parts.is_empty() && items.is_empty() && !logs.contains(&1) => {
                return Err(format!("{} is gone. Put back a copy of the folder", known.display()));
            }
            Err(_) => {
                // An older version of Marteko had everything in one file.
                let first = items.iter().copied().max().unwrap_or(1);
                let mut state = State::default();
                if items.contains(&first) {
                    let path = path(first, "items");
                    let bytes = std::fs::read(&path).map_err(at(&path))?;
                    if replay(&bytes, &mut state) != Some(bytes.len()) {
                        return Err(damaged(&path));
                    }
                }
                (state, Base { log: first, head: Vec::new(), parts: Vec::new() }, !items.is_empty())
            }
        };
        // The program stopped before these counted, or just after that.
        for part in parts.iter().filter(|n| !used.contains_key(n)) {
            let _ = remove_file(part::path(folder, *part));
        }
        // What is in these is also in the parts.
        for old in logs.iter().filter(|n| **n < base.log) {
            let _ = remove_file(path(*old, "log"));
        }
        let last = logs.into_iter().max().unwrap_or(base.log).max(base.log);
        for number in base.log..last {
            let path = path(number, "log");
            let bytes = std::fs::read(&path).map_err(at(&path))?;
            if replay(&bytes, &mut state) != Some(bytes.len()) {
                return Err(damaged(&path));
            }
        }
        let (file, good) = open_last(&path(last, "log"), &mut state)?;
        let log = Log {
            folder: folder.into(),
            limits,
            next: Mutex::default(),
            file: Mutex::new(Open { file, number: last, good, waits: true, spare: Vec::new() }),
            written: AtomicU64::new(0),
            trouble: AtomicBool::new(false),
            weight: AtomicUsize::new(0),
            bell: Arc::default(),
            stuck: Mutex::default(),
            cache,
            number: AtomicU64::new(parts.into_iter().max().unwrap_or(0) + 1),
            cut: Mutex::default(),
            base: Mutex::new(base),
            must: AtomicBool::new(old),
            _lock: door,
        };
        Ok((log, state))
    }

    /// Adds a record. Gives what [`Log::store`] needs. Whoever calls this has the turn, so the
    /// records are in the order of the changes.
    pub fn add(&self, record: &[u8]) -> u64 {
        let mut next = lock(&self.next);
        next.bytes.extend_from_slice(record);
        next.end += record.len() as u64;
        next.end
    }

    /// Waits until everything before `end` is out of our hands.
    pub fn store(&self, end: u64) -> Result<(), String> {
        let done = || self.written.load(Ordering::Acquire) >= end;
        if done() {
            return Ok(());
        }
        let mut open = lock(&self.file);
        if done() { Ok(()) } else { self.write(&mut open) }
    }

    /// Nobody changes anything while nothing can be stored, or while there is far too much in
    /// memory.
    pub fn ready(&self) -> Result<(), String> {
        if self.trouble.load(Relaxed) {
            self.write(&mut lock(&self.file))?;
        }
        let most = self.limits.fresh.max(KEEP).saturating_mul(4);
        while self.weight.load(Relaxed) > most {
            if let Some(why) = &*lock(&self.stuck) {
                return Err(why.clone());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    /// How much memory the changes need now. Whoever calls this has the turn.
    pub fn weigh(&self, weight: usize) {
        let before = self.weight.swap(weight, Relaxed);
        if before <= self.limits.fresh && weight > self.limits.fresh {
            self.bell.ring();
        }
    }

    fn write(&self, open: &mut Open) -> Result<(), String> {
        let spare = std::mem::take(&mut open.spare);
        let (mut bytes, end) = {
            let mut next = lock(&self.next);
            (std::mem::replace(&mut next.bytes, spare), next.end)
        };
        if let Err(e) = open.file.write_all(&bytes) {
            // It stays in front of what comes next, so nothing is ever left out in between.
            let _ = open.file.set_len(open.good);
            let _ = open.file.seek(SeekFrom::Start(open.good));
            let mut next = lock(&self.next);
            bytes.append(&mut next.bytes);
            next.bytes = bytes;
            self.trouble.store(true, Relaxed);
            return Err(at(&self.folder)(e));
        }
        open.good += bytes.len() as u64;
        open.waits = true;
        bytes.clear();
        bytes.shrink_to(KEEP);
        open.spare = bytes;
        self.trouble.store(false, Relaxed);
        self.written.store(end, Ordering::Release);
        Ok(())
    }

    pub fn to_disk(&self) -> Result<(), String> {
        // Others go on writing meanwhile.
        let file = {
            let mut open = lock(&self.file);
            if !std::mem::take(&mut open.waits) {
                return Ok(());
            }
            open.file.try_clone()
        };
        let done = file.and_then(|f| f.sync_data());
        if done.is_err() {
            lock(&self.file).waits = true;
        }
        done.map_err(at(&self.folder))
    }

    /// Once a second, or when there is a lot: everything goes to the disk, and many changes go
    /// to a part.
    pub fn tidy(&self, store: &Arc<Store>) -> Result<(), String> {
        super::backup::listen(&self.folder, store);
        let done = self.to_disk().and_then(|()| self.make_part(store));
        *lock(&self.stuck) = done.clone().err();
        done
    }

    fn make_part(&self, store: &Store) -> Result<(), String> {
        let mut cut = lock(&self.cut);
        if cut.is_none() {
            let long = lock(&self.file).good - START.len() as u64;
            let full = look(&store.state).weight > self.limits.fresh;
            if !full && long <= (self.limits.fresh as u64).saturating_mul(2) && !self.must.load(Relaxed) {
                return Ok(());
            }
            *cut = Some(self.cut(store)?);
        }
        // When this fails, the next time goes on from here.
        let Some(now) = &*cut else { return Ok(()) };
        let lists = look(&store.state).lists.clone();
        let mut maker = Maker::new(&self.folder, self.next_number())?;
        for list in &lists {
            let Some(fresh) = &list.frozen else { continue };
            maker.begin(&list.shape.name, None, fresh.items.len() as u64);
            fresh.items.walk(None, false).try_for_each(|(id, entry)| maker.item(*id, entry.as_ref().map(Seen::Item)))?;
            maker.end()?;
            for (index, search) in fresh.indexes.iter().zip(&*list.searches) {
                maker.begin(&list.shape.name, Some(&search.names), index.len() as u64);
                index.walk(None, false).try_for_each(|(key, ())| maker.place(*key))?;
                maker.end()?;
            }
        }
        drop(lists);
        let part = maker.finish(&self.cache)?;
        let (first, head) = (now.log, now.head()?);
        self.publish(store, true, |base, lists| {
            (base.log, base.head) = (first, head);
            for list in lists {
                if let Some(layer) = part.as_ref().and_then(|part| layer(part, list)) {
                    list.set_layers([layer].into_iter().chain(list.layers.iter().cloned()).collect());
                }
            }
            base.parts.splice(0..0, part);
        })?;
        *cut = None;
        self.must.store(false, Relaxed);
        for old in (1..first).rev() {
            let path = |end: &str| self.folder.join(format!("{old}.{end}"));
            let _ = remove_file(path("items"));
            if remove_file(path("log")).is_err() {
                break;
            }
        }
        Ok(())
    }

    fn next_number(&self) -> u64 {
        self.number.fetch_add(1, Relaxed)
    }

    /// Starts a new log. What was in memory is frozen.
    fn cut(&self, store: &Store) -> Result<Cut, String> {
        // It gets its name when it is whole, so there is never half of one.
        let number = lock(&self.file).number + 1;
        let path = self.folder.join(format!("{number}.log"));
        let making = path.with_extension("new");
        let mut file = File::create(&making).map_err(at(&making))?;
        file.write_all(START).and_then(|()| file.sync_all()).map_err(at(&making))?;
        drop(file);
        // No unit is halfway now.
        let _turn = lock(&store.turn);
        let mut open = lock(&self.file);
        self.write(&mut open)?;
        // The last one must be whole before there is a next one.
        open.file.sync_data().map_err(at(&self.folder))?;
        rename(&making, &path).map_err(at(&path))?;
        let mut file = OpenOptions::new().write(true).open(&path).map_err(at(&path))?;
        file.seek(SeekFrom::End(0)).map_err(at(&path))?;
        (open.file, open.good, open.number) = (file, START.len() as u64, number);
        let mut state = store.state.write().unwrap_or_else(PoisonError::into_inner);
        state.freeze();
        self.weight.store(0, Relaxed);
        Ok(Cut { log: number, shapes: state.shapes(), last: state.lists.iter().map(|l| l.last).collect(), logins: state.logins.clone() })
    }

    /// Changes which parts there are: first on the disk, and then for everyone. `thaw`: what
    /// was frozen is in them now.
    fn publish(&self, store: &Store, thaw: bool, change: impl FnOnce(&mut Base, &mut [List])) -> Result<(), String> {
        let mut base = lock(&self.base);
        let (mut lists, numbers) = {
            let state = look(&store.state);
            (state.lists.clone(), state.numbers)
        };
        let mut new = base.clone();
        change(&mut new, &mut lists);
        new.write(&self.folder, &lists, numbers)?;
        *base = new;
        let mut state = store.state.write().unwrap_or_else(PoisonError::into_inner);
        for (list, new) in state.lists.iter_mut().zip(lists) {
            list.layers = new.layers;
            if thaw {
                list.frozen = None;
            }
        }
        Ok(())
    }

    /// Before anyone uses the store: makes the indexes that the parts do not have. `different`:
    /// the lists do not look as they did.
    pub fn complete(&self, state: &mut State, different: bool) -> Result<(), String> {
        let mut must = different && state.lists.iter().any(|l| !l.layers.is_empty());
        for list in &mut state.lists {
            let missing = list.missing();
            if missing.is_empty() {
                continue;
            }
            must = true;
            let mut layers = (*list.layers).clone();
            for (at, searches) in missing {
                let layer = &mut layers[at];
                let mut maker = Maker::new(&self.folder, self.next_number())?;
                self.write_list(&mut maker, list, &[&layer.items], &searches, &mut |_, _, _| Ok(()))?;
                let part = maker.finish(&self.cache)?;
                layer.indexes.extend(searches.into_iter().map(|s| {
                    let found = part.as_ref().and_then(|part| place(part, &list.shape.name, Some(&s.names), 0));
                    (s.names, found)
                }));
            }
            list.set_layers(layers);
        }
        if must {
            self.must.store(true, Relaxed);
        }
        Ok(())
    }

    /// Gives everything in these places to `on`, and then writes how to find it.
    fn write_list(
        &self,
        maker: &mut Maker,
        list: &List,
        places: &[&Place],
        searches: &[Search],
        on: &mut OnItem,
    ) -> Result<(), String> {
        let count = places.iter().map(|p| p.section().count).sum();
        let next = || self.next_number();
        let mut sorters: Vec<Sorter> = searches.iter().map(|_| Sorter::new(&self.folder, &self.cache, &next, count)).collect();
        merge(places, Load::Once, |id, item| {
            on(maker, id, item).map_err(Stop::Broken)?;
            let Some(item) = item else { return Ok(()) };
            let mut add = |(search, sorter): (&Search, &mut Sorter)| sorter.add((search.number(list.numbers, item), id));
            searches.iter().zip(&mut sorters).try_for_each(&mut add).map_err(Stop::Broken)
        }).map_err(super::text)?;
        maker.end()?;
        searches.iter().zip(sorters).try_for_each(|(search, sorter)| sorter.write(maker, &list.shape.name, &search.names))
    }

    /// Makes one part of some that are next to each other, as long as there are too many.
    pub fn merge(&self, store: &Arc<Store>) -> Result<(), String> {
        while !self.must.load(Relaxed) {
            let parts = lock(&self.base).parts.clone();
            let Some(count) = too_many(&parts.iter().map(|p| p.size).collect::<Vec<_>>()) else { break };
            if !self.merge_first(store, &parts[..count], count == parts.len())? {
                break;
            }
        }
        Ok(())
    }

    /// `all`: there are no older ones. Gives `false` when nobody uses the database any more.
    fn merge_first(&self, store: &Arc<Store>, parts: &[Arc<Part>], all: bool) -> Result<bool, String> {
        let is_one = |layer: &Layer| parts.iter().any(|p| Arc::ptr_eq(p, &layer.items.part));
        let mut maker = Maker::new(&self.folder, self.next_number())?;
        let lists = look(&store.state).lists.clone();
        let (mut seen, mut alone) = (0u32, false);
        for list in &lists {
            let places: Vec<&Place> = list.layers.iter().filter(|l| is_one(l)).map(|l| &l.items).collect();
            maker.begin(&list.shape.name, None, places.iter().map(|p| p.section().count).sum());
            let done = self.write_list(&mut maker, list, &places, &list.searches, &mut |maker, id, item| {
                seen = seen.wrapping_add(1);
                if seen.is_multiple_of(1024) && Arc::strong_count(store) == 1 {
                    alone = true;
                    return Err(String::new());
                }
                if item.is_none() && all { Ok(()) } else { maker.item(id, item) }
            });
            if alone {
                return Ok(false);
            }
            done?;
        }
        drop(lists);
        let part = maker.finish(&self.cache)?;
        let mut gone = parts.to_vec();
        self.publish(store, false, |base, lists| {
            for list in lists {
                let mut new = part.as_ref().and_then(|part| layer(part, list));
                let mut layers = Vec::new();
                for old in &*list.layers {
                    if is_one(old) {
                        gone.extend(old.indexes.iter().filter_map(|(_, place)| Some(place.as_ref()?.part.clone())));
                        layers.extend(new.take());
                    } else {
                        layers.push(old.clone());
                    }
                }
                list.set_layers(layers);
            }
            let from = base.parts.iter().position(|p| Arc::ptr_eq(p, &parts[0])).expect("only this removes parts");
            base.parts.splice(from..from + parts.len(), part);
        })?;
        // The files go when the last reader is done.
        gone.iter().for_each(|part| part.gone.store(true, Relaxed));
        Ok(true)
    }
}

/// How many of the first ones become one: the newer ones are together at least as large as the
/// oldest of them. So nothing is written again very often, and there are never many parts.
fn too_many(sizes: &[u64]) -> Option<usize> {
    let (mut newer, mut count) = (0, None);
    for (i, size) in sizes.iter().enumerate() {
        if i + 1 >= MERGE && *size <= newer {
            count = Some(i + 1);
        }
        newer += size;
    }
    count
}

fn place(part: &Arc<Part>, list: &str, by: Option<&Vec<String>>, width: usize) -> Option<Place> {
    let section = part.sections.iter().position(|s| s.list == list && s.by.as_ref() == by)?;
    Some(Place { part: part.clone(), section, map: Arc::new(Map { width, fields: None }) })
}

/// What a part that was just made has of this list.
pub(super) fn layer(part: &Arc<Part>, list: &List) -> Option<Layer> {
    let items = place(part, &list.shape.name, None, list.shape.fields.len())?;
    let index = |names: &Vec<String>| (names.clone(), place(part, &list.shape.name, Some(names), 0));
    Some(Layer::new(items, list.searches.iter().map(|s| index(&s.names)).collect()))
}

impl Cut {
    fn head(&self) -> Result<Vec<u8>, String> {
        let mut head = Vec::new();
        let mut give = |changes: &[Change]| record::write(&mut head, changes).ok_or("there are too many lists");
        give(&[Change::Shapes(self.shapes.clone())])?;
        give(&self.last.iter().enumerate().map(|(list, last)| Change::Used(list, *last)).collect::<Vec<_>>())?;
        let logins: Vec<Change> = self.logins.walk(None, false).map(|(token, login)| Change::LogIn(token.clone(), login.clone())).collect();
        logins.chunks(1000).try_for_each(give)?;
        Ok(head)
    }
}

impl Base {
    fn write(&self, folder: &Path, lists: &[List], numbers: Numbers) -> Result<(), String> {
        let mut out = BASE.to_vec();
        numbers.0.iter().for_each(|n| out.extend(n.to_le_bytes()));
        number(&mut out, self.log);
        number(&mut out, self.head.len() as u64);
        out.extend(&self.head);
        number(&mut out, self.parts.len() as u64);
        self.parts.iter().for_each(|part| number(&mut out, part.number));
        let place = |out: &mut Vec<u8>, place: &Place| {
            number(out, place.part.number);
            number(out, place.section as u64);
        };
        for list in lists {
            number(&mut out, list.layers.len() as u64);
            for layer in &*list.layers {
                place(&mut out, &layer.items);
                let map = &layer.items.map;
                number(&mut out, map.width as u64);
                number(&mut out, map.fields.as_ref().map_or(0, |f| 1 + f.len() as u64));
                for (from, none) in map.fields.iter().flatten() {
                    number(&mut out, from.map_or(0, |at| 1 + at as u64));
                    record::cells(&mut out, std::slice::from_ref(none));
                }
                number(&mut out, layer.indexes.len() as u64);
                for (names, found) in &layer.indexes {
                    number(&mut out, names.len() as u64);
                    names.iter().for_each(|name| text(&mut out, name));
                    out.push(found.is_some().into());
                    found.iter().for_each(|found| place(&mut out, found));
                }
            }
        }
        let check = record::check(&out);
        out.extend(check.to_le_bytes());
        let (making, path) = (folder.join("base.new"), folder.join("base"));
        let mut file = File::create(&making).map_err(at(&making))?;
        file.write_all(&out).and_then(|()| file.sync_all()).map_err(at(&making))?;
        drop(file);
        names_to_disk(folder)?;
        rename(&making, &path).map_err(at(&path))?;
        names_to_disk(folder)
    }

    /// `Ok(None)`: it is damaged.
    fn read(bytes: &[u8], part: &mut dyn FnMut(u64) -> Result<Arc<Part>, String>) -> Result<Option<(State, Base)>, String> {
        let mut trouble = None;
        let read = Base::read_with(bytes, &mut |number| part(number).map_err(|e| trouble = Some(e)).ok());
        trouble.map_or(Ok(read), Err)
    }

    fn read_with(bytes: &[u8], part: &mut dyn FnMut(u64) -> Option<Arc<Part>>) -> Option<(State, Base)> {
        let (bytes, wanted) = bytes.split_last_chunk()?;
        if record::check(bytes) != u32::from_le_bytes(*wanted) {
            return None;
        }
        let mut reader = Reader(bytes.strip_prefix(BASE)?);
        let mut word = || Some(u64::from_le_bytes(*reader.bytes(8)?.first_chunk()?));
        let numbers = Numbers([word()?, word()?]);
        let log = reader.number()?;
        let long = reader.count()?;
        let head = reader.bytes(long)?.to_vec();
        let mut state = State::with(numbers);
        if record::read_all(&head, |change| state.repeat(&change))? != head.len() {
            return None;
        }
        let parts = (0..reader.count()?).map(|_| part(reader.number()?)).collect::<Option<_>>()?;
        let mut place = |reader: &mut Reader, index: bool| {
            let (part, section) = (part(reader.number()?)?, reader.number()? as usize);
            let right = part.sections.get(section)?.by.is_some() == index;
            right.then(|| Place { part, section, map: Arc::new(Map { width: 0, fields: None }) })
        };
        for list in &mut state.lists {
            let mut layers = Vec::new();
            for _ in 0..reader.number()? {
                let mut items = place(&mut reader, false)?;
                let width = reader.number()? as usize;
                let fields = match reader.count_after_one()? {
                    None => None,
                    Some(count) => Some((0..count).map(|_| {
                        let from = reader.number()?.checked_sub(1).map(|at| at as usize);
                        let none = reader.cells(1)?.into_iter().next()?;
                        from.is_none_or(|at| at < width).then_some((from, none))
                    }).collect::<Option<Vec<_>>>()?),
                };
                if fields.as_ref().map_or(width, Vec::len) != list.shape.fields.len() {
                    return None;
                }
                items.map = Arc::new(Map { width, fields });
                let mut indexes = Vec::new();
                for _ in 0..reader.number()? {
                    let names = (0..reader.number()?).map(|_| Some(reader.text()?.to_string())).collect::<Option<_>>()?;
                    let found = if reader.byte()? == 1 { Some(place(&mut reader, true)?) } else { None };
                    indexes.push((names, found));
                }
                layers.push(Layer::new(items, indexes));
            }
            list.set_layers(layers);
        }
        reader.0.is_empty().then_some((state, Base { log, head, parts }))
    }
}

/// Opens the log that gets the next changes, or makes it. What is not whole at its end goes.
fn open_last(path: &Path, state: &mut State) -> Result<(File, u64), String> {
    let mut file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path).map_err(at(path))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(at(path))?;
    let mut good = match replay(&bytes, state) {
        Some(good) => good,
        // The program stopped when it just made this one.
        None if bytes.len() < START.len() && (START.starts_with(&bytes) || bytes.iter().all(|b| *b == 0)) => 0,
        None => return Err(damaged(path)),
    };
    let rest = &bytes[good..];
    if good > 0 && rest.iter().any(|b| *b != 0) {
        // Mostly this is what was on its way when the power went. But who knows.
        let kept = path.with_extension("cut");
        std::fs::write(&kept, rest).map_err(at(&kept))?;
        println!("The end of {} is not whole, so it does not count. Those {} bytes are in {} now", path.display(), rest.len(), kept.display());
    }
    if good == 0 {
        file.seek(SeekFrom::Start(0)).and_then(|_| file.write_all(START)).map_err(at(path))?;
        good = START.len();
    }
    file.set_len(good as u64).and_then(|()| file.seek(SeekFrom::End(0))).map_err(at(path))?;
    Ok((file, good as u64))
}

/// Makes every change in a file. Gives where the last whole record ends. `None`: it is not
/// such a file, or a whole record means nothing.
fn replay(bytes: &[u8], state: &mut State) -> Option<usize> {
    let records = bytes.strip_prefix(START)?;
    Some(START.len() + record::read_all(records, |change| state.repeat(&change))?)
}
