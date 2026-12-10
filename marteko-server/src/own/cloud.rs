//! A Marteko database in Azure Blob Storage: `marteko azure "https://shop.blob.core.windows.net/data"`.
//!
//! Every server has everything in memory, and all of them add to the same log. Azure only
//! takes something when the end of the log is still where the server thinks it is. So when
//! another server was first, nothing is stored: the units are undone, what the other one did
//! comes in, and they start again. That always gives the same as when they came one by one.
//!
//! One thread talks to Azure. While it stores something, the next units come together, and
//! go all at once. A visitor only hears that it worked when Azure has it, and others only see
//! it then: so a server that stops, or a whole data center, loses nothing.
//!
//! A unit that cannot start again asks for the log first (a lease): nobody else can add
//! something then. When such a server stops, the others wait at most [`LEASE`].
//!
//! `5-x.items` has everything that was there when `5-x.log` started, as in `file.rs`. The end of
//! a log has the name of the next one. No name is used twice: or else a server that was
//! away for a while could go on in a log that nobody reads any more.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, PoisonError, RwLock, Weak};
use std::fs::{create_dir_all, remove_dir_all};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::blob::{Container, MOST, No, PIECE};
use super::record::{self, START};
use super::part::{Cache, Load, Maker, Sorter};
use super::state::{Before, Change, State};
use super::view::Seen;
use super::{Store, lock, look};
use crate::bell::Bell;
use crate::link::{Done, Trouble};
use crate::login::random;

/// Azure has at most 50,000 pieces in one log.
const MOST_PIECES: u64 = 40_000;
/// Units only go together up to this size.
const MOST_BYTES: usize = 4 << 20;
/// How often to look whether another server did something.
const LOOK: Duration = Duration::from_secs(1);
/// How long the log stays ours when this server stops, in seconds.
const LEASE: u32 = 30;
const RENEW: Duration = Duration::from_secs(10);
/// How long a visitor waits for Azure.
const PATIENCE: Duration = Duration::from_secs(30);
/// When Azure does not answer for so long, nobody has to start something new.
const TROUBLE: Duration = Duration::from_secs(5);
/// A log that is shorter than this is never too long.
const LONG: u64 = 64 << 20;
/// How many items are written before others can change something again.
const ITEMS: usize = 128;

/// A log that gets this many bytes ends, and everything is written again.
pub(super) struct Limits {
    pub long: u64,
    pub pieces: u64,
    pub look: Duration,
}

pub(super) const LIMITS: Limits = Limits { long: LONG, pieces: MOST_PIECES, look: LOOK };

/// Local parts are a rebuildable cache. Azure remains the source of truth.
pub(super) struct Local {
    folder: PathBuf,
    cache: Arc<Cache>,
    next: AtomicU64,
    fresh: usize,
}

impl Local {
    pub fn new(memory: Option<usize>) -> Result<Arc<Local>, String> {
        let limits = super::file::Limits::of_this_computer(memory);
        let folder = std::env::temp_dir().join(format!("marteko-azure-{}", new_id()));
        create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        Ok(Arc::new(Local { folder, cache: Cache::new(limits.cache), next: AtomicU64::new(0), fresh: limits.fresh }))
    }

    pub fn complete(&self, state: &mut State) -> Result<(), String> {
        if state.lists.iter().any(|list| !list.missing().is_empty()) {
            self.merge(state)?;
        }
        Ok(())
    }

    fn compact_if_needed(&self, state: &mut State) -> Result<(), String> {
        if state.weight < self.fresh {
            return Ok(());
        }
        state.freeze();
        let lists = state.lists.clone();
        let mut maker = Maker::new(&self.folder, self.next.fetch_add(1, Relaxed))?;
        for list in &lists {
            let Some(fresh) = &list.frozen else { continue };
            maker.begin(&list.shape.name, None, fresh.items.len() as u64);
            fresh.items.walk(None, false).try_for_each(|(id, item)| maker.item(*id, item.as_ref().map(Seen::Item)))?;
            maker.end()?;
            for (index, search) in fresh.indexes.iter().zip(&*list.searches) {
                maker.begin(&list.shape.name, Some(&search.names), index.len() as u64);
                index.walk(None, false).try_for_each(|(key, ())| maker.place(*key))?;
                maker.end()?;
            }
        }
        let part = maker.finish(&self.cache)?;
        for list in &mut state.lists {
            let layer = part.as_ref().and_then(|part| super::file::layer(part, list));
            if let Some(layer) = layer {
                list.set_layers(std::iter::once(layer).chain(list.layers.iter().cloned()).collect());
            }
            list.frozen = None;
        }
        if state.lists.iter().any(|list| list.layers.len() > 16) {
            self.merge(state)?;
        }
        Ok(())
    }

    /// Bounds temporary disk use by merging a list's old local parts into one current part.
    fn merge(&self, state: &mut State) -> Result<(), String> {
        let next = || self.next.fetch_add(1, Relaxed);
        let mut maker = Maker::new(&self.folder, next())?;
        for list in &state.lists {
            let count = list.fresh.items.len() as u64 + list.layers.iter().map(|layer| layer.items.section().count).sum::<u64>();
            maker.begin(&list.shape.name, None, count);
            let sorter_keys = (self.fresh / 8 / list.searches.len().max(1) / std::mem::size_of::<(u64, i64)>()).max(32);
            let mut sorters: Vec<Sorter> = list.searches.iter()
                .map(|_| Sorter::bounded(&self.folder, &self.cache, &next, sorter_keys)).collect();
            let mut failed = None;
            list.walk(false, Load::Once, &mut |seen| {
                let item = seen.item();
                if let Err(error) = maker.item(item.id, Some(Seen::Item(&item))) { failed = Some(error); return false; }
                for (search, sorter) in list.searches.iter().zip(&mut sorters) {
                    if let Err(error) = sorter.add((search.number(list.numbers, seen), item.id)) {
                        failed = Some(error);
                        return false;
                    }
                }
                true
            }).map_err(super::text)?;
            if let Some(error) = failed { return Err(error); }
            maker.end()?;
            for (search, sorter) in list.searches.iter().zip(sorters) {
                sorter.write(&mut maker, &list.shape.name, &search.names)?;
            }
        }
        let part = maker.finish(&self.cache)?;
        let old: Vec<_> = state.lists.iter().flat_map(|list| list.layers.iter().map(|layer| layer.items.part.clone()))
            .fold(Vec::new(), |mut all, part| {
                if !all.iter().any(|seen: &Arc<super::part::Part>| Arc::ptr_eq(seen, &part)) { all.push(part); }
                all
            });
        for list in &mut state.lists {
            let layers = part.as_ref().and_then(|part| super::file::layer(part, list)).into_iter().collect();
            list.set_layers(layers);
        }
        old.iter().for_each(|part| part.gone.store(true, Relaxed));
        Ok(())
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        let _ = remove_dir_all(&self.folder);
    }
}

/// What the units and the thread share.
pub(super) struct Log {
    queue: Mutex<Queue>,
    more: Condvar,
}

#[derive(Default)]
struct Queue {
    units: Vec<Unit>,
    /// Who waits until the log is ours.
    want: Vec<Arc<Waiter>>,
    /// How many units need that, also when they have it.
    alone: usize,
    /// The thread stores something now.
    busy: bool,
    /// Since when Azure does not answer, and what is wrong.
    trouble: Option<(Instant, String)>,
    /// Nothing works any more.
    broken: Option<String>,
    stop: bool,
}

/// A unit that waits until it is stored.
pub(super) struct Unit {
    pub record: Vec<u8>,
    pub changes: Vec<Change>,
    pub before: Vec<Before>,
    /// It also changed what the lists look like. That cannot be undone.
    pub first: bool,
    waiter: Arc<Waiter>,
}

struct Waiter {
    since: Instant,
    bell: Bell,
    got: Mutex<Got>,
}

enum Got {
    Nothing,
    Told(Done<()>),
    Heard,
}

impl Waiter {
    fn new() -> Arc<Waiter> {
        Arc::new(Waiter { since: Instant::now(), bell: Bell::new(), got: Mutex::new(Got::Nothing) })
    }

    /// Only the first one counts.
    fn tell(&self, done: Done<()>) {
        let mut got = lock(&self.got);
        if matches!(*got, Got::Nothing) {
            *got = Got::Told(done);
            drop(got);
            self.bell.ring();
        }
    }

    fn wait(&self) -> Done<()> {
        self.bell.wait();
        match std::mem::replace(&mut *lock(&self.got), Got::Heard) {
            Got::Told(done) => done,
            _ => unreachable!("the bell rings after that"),
        }
    }
}

fn again() -> Trouble {
    Trouble { text: "another server changed something at the same time".into(), again: true, waited: false }
}

/// The log is ours while this is there.
pub(super) struct Alone(Arc<Log>);

impl Drop for Alone {
    fn drop(&mut self) {
        lock(&self.0.queue).alone -= 1;
        self.0.more.notify_one();
    }
}

impl Log {
    pub fn new() -> Arc<Log> {
        Arc::new(Log { queue: Mutex::default(), more: Condvar::new() })
    }

    /// Nobody changes anything while nothing can be stored.
    pub fn ready(&self) -> Result<(), String> {
        let queue = lock(&self.queue);
        match (&queue.broken, &queue.trouble) {
            (Some(text), _) => Err(text.clone()),
            (_, Some((since, text))) if since.elapsed() > TROUBLE => Err(text.clone()),
            _ => Ok(()),
        }
    }

    /// Waits until no other server can change anything.
    pub fn alone(self: &Arc<Log>) -> Done<Alone> {
        let waiter = Waiter::new();
        {
            let mut queue = lock(&self.queue);
            queue.alone += 1;
            queue.want.push(waiter.clone());
        }
        let alone = Alone(self.clone());
        self.more.notify_one();
        waiter.wait()?;
        Ok(alone)
    }

    /// Is this too large for Azure?
    pub fn too_much(record: &[u8]) -> bool {
        record.len() + 100 > MOST
    }

    /// Adds a unit. Whoever calls this has the turn, so they are in the right order. `None`:
    /// there is nothing to wait for.
    pub fn add(&self, record: Vec<u8>, changes: Vec<Change>, before: Vec<Before>, first: bool) -> Option<Wait> {
        let mut queue = lock(&self.queue);
        // What it saw can still be undone, and then it did not see that.
        if record.is_empty() && !queue.busy && queue.units.is_empty() {
            return None;
        }
        let waiter = Waiter::new();
        queue.units.push(Unit { record, changes, before, first, waiter: waiter.clone() });
        drop(queue);
        self.more.notify_one();
        Some(Wait(waiter))
    }

    /// The thread does not have to wait for anyone any more.
    pub fn stop(&self) {
        lock(&self.queue).stop = true;
        self.more.notify_one();
    }
}

#[must_use]
pub(super) struct Wait(Arc<Waiter>);

impl Wait {
    pub fn wait(self) -> Done<()> {
        self.0.wait()
    }
}

// ----------------------------------------------------------------------
// The thread
// ----------------------------------------------------------------------

/// Talks to Azure for one server.
pub(super) struct Talker {
    blobs: Arc<Container>,
    log: Arc<Log>,
    local: Arc<Local>,
    limits: Limits,
    at: At,
    /// Since when the log is ours.
    lease: Option<Instant>,
    /// Azure can think that it is ours: we asked for it, and did not give it back yet.
    owes: bool,
    /// The name of that.
    id: String,
    looked: Instant,
    /// Everything is being written again, or that just went wrong.
    writing: Arc<Writing>,
}

/// Where we are in the log.
struct At {
    name: String,
    end: u64,
    pieces: u64,
}

struct Writing {
    busy: AtomicBool,
    /// How many bytes of changes there are since the last `items`, and how long that is.
    since: AtomicU64,
    not_before: Mutex<Option<Instant>>,
}

/// The first log. All others have something behind the number.
const FIRST: &str = "1";

impl At {
    fn start(name: &str) -> At {
        At { name: name.into(), end: 0, pieces: 0 }
    }

    fn log(&self) -> String {
        format!("{}.log", self.name)
    }

    fn items(&self) -> String {
        format!("{}.items", self.name)
    }
}

fn number(name: &str) -> Option<u64> {
    name.split(['-', '.']).next()?.parse().ok()
}

const DAMAGED: &str = "the files of the database in Azure are damaged";

/// How long to wait before the next try.
struct Pause(Duration);

impl Pause {
    fn new() -> Pause {
        Pause(Duration::from_millis(10))
    }

    fn wait(&mut self) {
        std::thread::sleep(self.0);
        self.0 = (self.0 * 2).min(Duration::from_secs(1));
    }
}

/// What was in a log.
struct Part {
    changes: Vec<Change>,
    pieces: u64,
    /// This log goes on.
    next: Option<Box<str>>,
}

fn read_part(bytes: &[u8]) -> Result<Part, String> {
    let mut part = Part { changes: Vec::new(), pieces: 0, next: None };
    let read = record::read_all(bytes, |change| {
        match change {
            Change::Mark(_) => part.pieces += 1,
            Change::End(next) => part.next = Some(next),
            change => part.changes.push(change),
        }
        Some(())
    });
    // Azure keeps every piece whole.
    if read == Some(bytes.len()) { Ok(part) } else { Err(DAMAGED.into()) }
}

/// Reads a snapshot a piece at a time; only an unfinished record and one change group stay in RAM.
fn read_items(blobs: &Container, name: &str, state: &mut State, local: &Local) -> Result<u64, No> {
    let first = blobs.read_piece(name, 0)?;
    let Some(rest) = first.strip_prefix(START) else { return Err(No::Never(DAMAGED.into())) };
    let mut pending = rest.to_vec();
    let mut offset = first.len() as u64;
    let mut total = offset;
    let mut piece = first;
    loop {
        let mut at = 0;
        while let Some(record) = record::next(&pending[at..]) {
            let mut changes = Vec::new();
            record::read(record, |change| { changes.push(change); Some(()) }).ok_or_else(|| No::Never(DAMAGED.into()))?;
            repeat(state, &changes).map_err(No::Never)?;
            local.compact_if_needed(state).map_err(No::Never)?;
            at += record::HEAD + record.len();
        }
        if at > 0 { pending.drain(..at); }
        if piece.len() < PIECE {
            if pending.is_empty() { return Ok(total); }
            return Err(No::Never(DAMAGED.into()));
        }
        if pending.len() > MOST { return Err(No::Never(DAMAGED.into())); }
        piece = blobs.read_piece(name, offset)?;
        if piece.is_empty() { return if pending.is_empty() { Ok(total) } else { Err(No::Never(DAMAGED.into())) }; }
        offset += piece.len() as u64;
        total += piece.len() as u64;
        pending.extend_from_slice(&piece);
    }
}

fn repeat(state: &mut State, changes: &[Change]) -> Result<(), String> {
    changes.iter().try_for_each(|c| state.repeat(c)).ok_or_else(|| DAMAGED.into())
}

/// What to send: no other piece is the same.
fn piece(records: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(records.len() + 32);
    record::write(&mut out, [&Change::Mark(random())]).expect("it is short");
    out.extend_from_slice(records);
    out
}

struct StartAgain(Vec<Arc<Waiter>>);

impl Drop for StartAgain {
    fn drop(&mut self) {
        self.0.iter().for_each(|w| w.tell(Err(again())));
    }
}

enum Sent {
    /// It is stored. Others can have added something after it.
    Stored(Vec<u8>),
    /// Others were first.
    Others(Vec<u8>),
}

impl Talker {
    /// Reads everything that is there.
    pub fn open(blobs: Container, log: Arc<Log>, local: Arc<Local>, limits: Limits) -> Result<(Talker, State), No> {
        let writing = Writing { busy: AtomicBool::new(false), since: AtomicU64::new(0), not_before: Mutex::default() };
        let mut talker = Talker {
            blobs: Arc::new(blobs),
            log,
            local,
            limits,
            at: At::start(FIRST),
            lease: None,
            owes: false,
            id: new_id(),
            looked: Instant::now(),
            writing: Arc::new(writing),
        };
        let mut tries = 0;
        loop {
            match talker.load() {
                Ok(state) => {
                    talker.blobs.worked();
                    return Ok((talker, state));
                }
                // Another server removed an old part while we read it.
                Err(No::Gone) if tries < 5 => tries += 1,
                Err(no) => return Err(no),
            }
        }
    }

    fn load(&mut self) -> Result<State, No> {
        let names = self.blobs.names()?;
        let items = names.iter().filter_map(|n| n.strip_suffix(".items")).max_by_key(|n| number(n));
        let mut state = State::default();
        self.at = At::start(items.unwrap_or(FIRST));
        self.writing.since.store(0, Relaxed);
        if items.is_some() {
            read_items(&self.blobs, &self.at.items(), &mut state, &self.local)?;
        } else if names.is_empty() {
            self.blobs.make_log(&self.at.log())?;
            // Was it really the first one?
            if self.blobs.names()?.iter().any(|name| number(name) > Some(1)) {
                return Err(No::Gone);
            }
        }
        loop {
            let mut bytes = self.enter()?;
            let part = read_part(&bytes.split_off(START.len())).map_err(No::Never)?;
            repeat(&mut state, &part.changes).map_err(No::Never)?;
            self.local.compact_if_needed(&mut state).map_err(No::Never)?;
            self.at.pieces = part.pieces;
            let Some(next) = part.next else {
                self.looked = Instant::now();
                return Ok(state);
            };
            self.at = At::start(&next);
        }
    }

    /// Gives a new log its first piece, unless it has one.
    fn make_first(&self, name: &str, shapes: Vec<super::state::Shape>) -> Result<Vec<u8>, No> {
        let mut records = Vec::new();
        record::write(&mut records, [&Change::Shapes(shapes)]).ok_or_else(|| No::Never("there are too many lists".into()))?;
        let first = [START, &piece(&records)].concat();
        let mut pause = Pause::new();
        loop {
            let bytes = self.blobs.read(name, 0)?;
            if !bytes.is_empty() {
                return Ok(bytes);
            }
            match self.blobs.append(name, 0, &first, None) {
                Ok(()) => {}
                Err(No::Other | No::Busy(_)) => pause.wait(),
                Err(no) => return Err(no),
            }
        }
    }

    /// Reads a log from the start.
    fn enter(&mut self) -> Result<Vec<u8>, No> {
        // Only the very first one can be empty.
        let bytes = self.make_first(&self.at.log(), Vec::new())?;
        if !bytes.starts_with(START) {
            return Err(No::Never(DAMAGED.into()));
        }
        self.at.end = bytes.len() as u64;
        self.writing.since.fetch_add(self.at.end, Relaxed);
        Ok(bytes)
    }

    /// Runs until nobody uses the store any more.
    pub fn run(mut self, store: &Weak<Store>) {
        let log = self.log.clone();
        let mut broken: Option<String> = None;
        loop {
            let work = {
                let mut queue = lock(&log.queue);
                queue.busy = false;
                loop {
                    let wants = !queue.want.is_empty() || (queue.alone == 0 && self.owes);
                    if queue.stop || wants || !queue.units.is_empty() {
                        break;
                    }
                    let left = self.limits.look.saturating_sub(self.looked.elapsed());
                    if left.is_zero() {
                        break;
                    }
                    queue = log.more.wait_timeout(queue, left).unwrap_or_else(PoisonError::into_inner).0;
                }
                !queue.stop
            };
            // When everyone is gone, nobody waits either.
            let Some(store) = store.upgrade().filter(|_| work) else {
                self.refuse("the database is closed");
                return self.let_go();
            };
            if let Some(text) = &broken {
                self.refuse(text);
                // It keeps answering them, without asking Azure all the time.
                self.looked = Instant::now();
                continue;
            }
            if let Err(text) = self.turn(&store) {
                if !text.is_empty() {
                    crate::log::error(format_args!("The database stops: {text}"));
                }
                self.let_go();
                lock(&log.queue).broken = Some(text.clone());
                self.refuse(&text);
                broken = Some(text);
            }
        }
    }

    /// Nothing can be stored.
    fn refuse(&self, text: &str) {
        let mut queue = lock(&self.log.queue);
        let units = std::mem::take(&mut queue.units);
        let want = std::mem::take(&mut queue.want);
        drop(queue);
        for waiter in units.into_iter().map(|u| u.waiter).chain(want) {
            waiter.tell(Err(text.to_string().into()));
        }
    }

    fn turn(&mut self, store: &Arc<Store>) -> Result<(), String> {
        self.keep_lease(store)?;
        // Not before that: others can have been first, and then nothing that waits is right.
        let units = {
            let mut queue = lock(&self.log.queue);
            queue.busy = !queue.units.is_empty();
            std::mem::take(&mut queue.units)
        };
        if !units.is_empty() {
            self.send_units(store, units)?;
        } else if self.looked.elapsed() >= self.limits.look {
            self.look(store)?;
        }
        self.maybe_end(store)
    }

    /// Asks for the log when someone needs it alone, and gives it back when nobody does.
    fn keep_lease(&mut self, store: &Store) -> Result<(), String> {
        let (wanted, alone) = {
            let queue = lock(&self.log.queue);
            (!queue.want.is_empty(), queue.alone > 0)
        };
        if !alone {
            self.let_go();
            return Ok(());
        }
        let fresh = self.lease.is_some_and(|at| at.elapsed() < RENEW);
        if fresh && !wanted {
            return Ok(());
        }
        if !fresh {
            (self.lease, self.owes) = (None, true);
            let asked = Instant::now();
            // With the same name: maybe we have it, and did not hear that.
            match self.blobs.lease(&self.at.log(), &self.id, LEASE) {
                Ok(()) => {
                    // Nobody can add something from now on, but they could until now.
                    let log = self.at.name.clone();
                    if self.look(store)? && self.at.name == log {
                        self.lease = Some(asked);
                    }
                }
                Err(No::Never(text)) => return Err(text),
                // The log ended, or another server has it.
                Err(no) => {
                    let busy = matches!(no, No::Busy(_));
                    if busy {
                        self.trouble(no.text(), &[]);
                    }
                    std::thread::sleep(Duration::from_millis(if busy { 250 } else { 25 }));
                    return self.look(store).map(drop);
                }
            }
        }
        if self.lease.is_some() {
            let want = std::mem::take(&mut lock(&self.log.queue).want);
            want.iter().for_each(|w| w.tell(Ok(())));
        }
        Ok(())
    }

    fn let_go(&mut self) {
        self.lease = None;
        let mut pause = Pause::new();
        // The others wait for this. When it does not work, it ends by itself.
        while std::mem::take(&mut self.owes) && pause.0 < Duration::from_secs(1) {
            if let Err(No::Busy(_)) = self.blobs.release(&self.at.log(), &self.id) {
                self.owes = true;
                pause.wait();
            }
        }
    }

    /// Azure does not answer well. Whoever waits too long hears that. Maybe it is stored
    /// after all: nobody can know that now.
    fn trouble(&self, text: String, units: &[Unit]) {
        let late = |w: &Waiter| w.since.elapsed() > PATIENCE;
        let mut queue = lock(&self.log.queue);
        let mut told: Vec<Arc<Waiter>> = queue.want.extract_if(.., |w| late(w)).collect();
        told.extend(units.iter().chain(&queue.units).map(|u| &u.waiter).filter(|w| late(w)).cloned());
        if queue.trouble.is_none() {
            crate::log::warning(format_args!("The database waits for Azure: {text}"));
            queue.trouble = Some((Instant::now(), text.clone()));
        }
        drop(queue);
        told.iter().for_each(|w| w.tell(Err(text.clone().into())));
    }

    fn fine(&self) {
        lock(&self.log.queue).trouble = None;
    }

    /// Stores this, unless another server was first. Only stops when one of these is sure.
    fn send(&mut self, bytes: &[u8], units: &[Unit]) -> Result<Sent, No> {
        let name = self.at.log();
        let mut pause = Pause::new();
        let mut ours = self.lease.is_some();
        loop {
            if lock(&self.log.queue).stop {
                return Err(No::Never("the database is closed".into()));
            }
            let sent = self.blobs.append(&name, self.at.end, bytes, ours.then_some(&self.id));
            let refused = sent == Err(No::Other);
            match sent {
                Ok(()) => {
                    self.fine();
                    self.looked = Instant::now();
                    return Ok(Sent::Stored(Vec::new()));
                }
                Err(No::Busy(text)) => self.trouble(text, units),
                Err(No::Other) => {}
                Err(no) => return Err(no),
            }
            // Maybe it did come through.
            match self.blobs.read(&name, self.at.end) {
                Ok(there) => {
                    self.fine();
                    if let Some(rest) = there.strip_prefix(bytes) {
                        return Ok(Sent::Stored(rest.to_vec()));
                    }
                    if !there.is_empty() {
                        return Ok(Sent::Others(there));
                    }
                    // So it is about the lease. Ours can be too old, or we have one and did
                    // not hear that.
                    if refused {
                        self.lease = None;
                        ours = !ours && self.owes;
                    }
                }
                Err(No::Busy(text)) => self.trouble(text, units),
                Err(no) => return Err(no),
            }
            pause.wait();
        }
    }

    fn send_units(&mut self, store: &Store, mut units: Vec<Unit>) -> Result<(), String> {
        while !units.is_empty() {
            let mut size = 0;
            let fits = units.iter().take_while(|u| {
                size += u.record.len();
                size <= MOST_BYTES
            });
            let rest = units.split_off(fits.count().max(1));
            let now = std::mem::replace(&mut units, rest);
            let records: Vec<u8> = now.iter().flat_map(|u| &u.record).copied().collect();
            // They only looked, and what they saw is stored by now.
            if records.is_empty() {
                now.iter().for_each(|u| u.waiter.tell(Ok(())));
                continue;
            }
            let bytes = piece(&records);
            match self.send(&bytes, &now) {
                Ok(Sent::Stored(after)) => {
                    self.moved(bytes.len(), 1);
                    {
                        let mut seen = store.state.write().unwrap_or_else(PoisonError::into_inner);
                        // What a start changed is there already.
                        now.iter().flat_map(|u| &u.changes).for_each(|c| seen.change(c, None));
                        if let Err(text) = self.local.compact_if_needed(&mut seen) {
                            crate::log::warning(format_args!("the local Azure data cache could not compact: {text}"));
                        }
                        if let Some(turn) = lock(&store.turn).as_mut()
                            && let Err(text) = self.local.compact_if_needed(turn)
                        {
                            crate::log::warning(format_args!("the local Azure working cache could not compact: {text}"));
                        }
                    }
                    now.iter().for_each(|u| u.waiter.tell(Ok(())));
                    if !after.is_empty() {
                        return self.others(store, &after, units);
                    }
                }
                Ok(Sent::Others(there)) => {
                    units.splice(0..0, now);
                    return self.others(store, &there, units);
                }
                Err(No::Gone) => {
                    units.splice(0..0, now);
                    return self.reload(store, units);
                }
                Err(no) => {
                    let text = no.text();
                    now.iter().chain(&units).for_each(|u| u.waiter.tell(Err(text.clone().into())));
                    return Err(text);
                }
            }
        }
        Ok(())
    }

    fn moved(&mut self, bytes: usize, pieces: u64) {
        self.at.end += bytes as u64;
        self.at.pieces += pieces;
        self.writing.since.fetch_add(bytes as u64, Relaxed);
    }

    /// Did another server do something? Gives false when Azure does not say it.
    fn look(&mut self, store: &Store) -> Result<bool, String> {
        self.looked = Instant::now();
        match self.blobs.read(&self.at.log(), self.at.end) {
            Ok(there) => {
                self.fine();
                if !there.is_empty() {
                    self.others(store, &there, Vec::new())?;
                }
                Ok(true)
            }
            Err(No::Busy(text)) => {
                self.trouble(text, &[]);
                Ok(false)
            }
            Err(No::Gone) => self.reload(store, Vec::new()).map(|()| true),
            Err(no) => Err(no.text()),
        }
    }

    /// Other servers added this to the log. Nothing of `units` is stored, or of the ones that
    /// came after them: they start again.
    fn others(&mut self, store: &Store, there: &[u8], units: Vec<Unit>) -> Result<(), String> {
        let mut part = read_part(there)?;
        self.moved(there.len(), part.pieces);
        // The next one goes on where this one ends.
        while let Some(next) = part.next.take() {
            (self.lease, self.owes) = (None, false);
            self.at = At::start(&next);
            let mut pause = Pause::new();
            let mut bytes = loop {
                match self.enter() {
                    Ok(bytes) => break bytes,
                    Err(No::Gone) => return self.reload(store, units),
                    Err(No::Never(text)) => return Err(text),
                    Err(no) => self.trouble(no.text(), &units),
                }
                pause.wait();
            };
            let next = read_part(&bytes.split_off(START.len()))?;
            self.at.pieces = next.pieces;
            part.changes.extend(next.changes);
            part.next = next.next;
        }
        let now = look(&store.state).shapes();
        if part.changes.iter().all(|c| matches!(c, Change::Shapes(shapes) if *shapes == now)) {
            // Only a new log: what waits is still right.
            let mut queue = lock(&self.log.queue);
            queue.units.splice(0..0, units);
            return Ok(());
        }
        let mut newest = lock(&store.turn);
        let state = newest.as_mut().expect("it has one in the cloud");
        let _told = self.undo(state, units)?;
        repeat(state, &part.changes)?;
        self.local.compact_if_needed(state)?;
        let mut seen = store.state.write().unwrap_or_else(PoisonError::into_inner);
        repeat(&mut seen, &part.changes)?;
        self.local.compact_if_needed(&mut seen)
    }

    /// Nothing of these happened. Whoever calls this has the turn, so nobody adds another one.
    /// They hear it when what comes back is dropped: then everyone can see what is new.
    fn undo(&self, state: &mut State, mut units: Vec<Unit>) -> Result<StartAgain, String> {
        units.append(&mut lock(&self.log.queue).units);
        let starts = units.iter().any(|u| u.first);
        for unit in units.iter_mut().rev() {
            unit.before.drain(..).rev().for_each(|b| state.undo(b));
        }
        let all = StartAgain(units.into_iter().map(|u| u.waiter).collect());
        // Whoever opened this store opens another one.
        if starts { Err(String::new()) } else { Ok(all) }
    }

    /// We were away so long that a part of the log is gone.
    fn reload(&mut self, store: &Store, units: Vec<Unit>) -> Result<(), String> {
        (self.lease, self.owes) = (None, false);
        let mut pause = Pause::new();
        let mut tries = 0;
        let mut state = loop {
            match self.load() {
                Ok(state) => break state,
                Err(No::Never(text)) => return Err(text),
                Err(No::Gone) if tries == 5 => return Err("the files of the database are gone from Azure".into()),
                Err(No::Gone) => tries += 1,
                Err(no) => self.trouble(no.text(), &units),
            }
            pause.wait();
        };
        let mut newest = lock(&store.turn);
        let old = newest.as_mut().expect("it has one in the cloud");
        let _told = self.undo(old, units)?;
        state.search_as(old);
        *old = state.clone();
        *store.state.write().unwrap_or_else(PoisonError::into_inner) = state;
        Ok(())
    }

    /// Starts a new log when this one is too long, and then writes everything again.
    fn maybe_end(&mut self, store: &Arc<Store>) -> Result<(), String> {
        let writing = &self.writing;
        // Keep the replayable log bounded by the chosen memory budget, even when the snapshot
        // itself is much larger. Otherwise a 20 GB database could accumulate a 20 GB log.
        let long = writing.since.load(Relaxed) > self.limits.long.min(self.local.fresh as u64).max(1);
        let can_write = !writing.busy.load(Relaxed) && lock(&writing.not_before).is_none_or(|t| t < Instant::now());
        // Someone who has the log alone, has this one.
        if self.lease.is_some() || !(self.at.pieces > self.limits.pieces || (long && can_write)) {
            return Ok(());
        }
        let next = format!("{}-{}", number(&self.at.name).unwrap_or(1) + 1, &new_id()[..13]);
        let (name, shapes) = (format!("{next}.log"), look(&store.state).shapes());
        match self.blobs.make_log(&name).and_then(|()| self.make_first(&name, shapes)) {
            Ok(_) => {}
            Err(No::Never(text)) => return Err(text),
            Err(no) => {
                self.trouble(no.text(), &[]);
                return Ok(());
            }
        }
        let mut end = Vec::new();
        record::write(&mut end, [&Change::End(next.into())]).expect("it is short");
        let bytes = piece(&end);
        match self.send(&bytes, &[]) {
            Ok(Sent::Stored(_)) => {}
            Ok(Sent::Others(there)) => {
                let _ = self.blobs.remove(&name);
                return self.others(store, &there, Vec::new());
            }
            Err(No::Gone) => return self.reload(store, Vec::new()),
            Err(no) => return Err(no.text()),
        }
        // As if another server did it: then we are in the next log.
        let number = look(&store.state).number;
        self.others(store, &bytes, Vec::new())?;
        if long && can_write && look(&store.state).number == number {
            self.write_everything(store, number);
        }
        Ok(())
    }

    /// While everyone goes on.
    fn write_everything(&self, store: &Arc<Store>, shapes: u64) {
        let (store, blobs, writing, at) = (store.clone(), self.blobs.clone(), self.writing.clone(), At::start(&self.at.name));
        writing.busy.store(true, Relaxed);
        let before = writing.since.load(Relaxed);
        let work = move || {
            match write_items(&store, &blobs, &at, shapes) {
                Ok(_size) => {
                    writing.since.fetch_sub(before, Relaxed);
                }
                Err(text) => {
                    crate::log::warning(format_args!("The database could not be written again, so its log becomes longer: {text}"));
                    *lock(&writing.not_before) = Some(Instant::now() + Duration::from_secs(60));
                }
            }
            writing.busy.store(false, Relaxed);
        };
        // Without a thread, the log only becomes longer.
        if std::thread::Builder::new().name("marteko items".into()).spawn(work).is_err() {
            self.writing.busy.store(false, Relaxed);
        }
    }
}

/// Tries again when Azure is busy.
pub(super) fn patiently<T>(work: impl Fn() -> Result<T, No>) -> Result<T, No> {
    let mut pause = Pause::new();
    for _ in 0..8 {
        match work() {
            Err(No::Busy(_)) => pause.wait(),
            done => return done,
        }
    }
    work()
}

/// Gives how long it is.
fn write_items(store: &Store, blobs: &Container, at: &At, shapes: u64) -> Result<u64, String> {
    let name = at.items();
    let (mut out, mut pieces, mut size) = (START.to_vec(), 0, 0);
    let mut send = |out: &mut Vec<u8>| {
        patiently(|| blobs.put_piece(&name, "", pieces, out)).map_err(No::text)?;
        pieces += 1;
        size += out.len() as u64;
        out.clear();
        Ok(())
    };
    everything(&store.state, &mut |record| {
        if look(&store.state).number != shapes {
            return Err("a new version of the program started".into());
        }
        out.extend_from_slice(record);
        if out.len() >= PIECE { send(&mut out) } else { Ok(()) }
    })?;
    if !out.is_empty() {
        send(&mut out)?;
    }
    patiently(|| blobs.finish(&name, "", pieces, false)).map_err(No::text)?;
    // From old to new. A server that is a bit behind still needs the last log. What does not
    // work now, works the next time.
    let names = blobs.names().unwrap_or_default();
    let mut old: Vec<(u64, &String)> = names.iter().filter_map(|name| {
        let n = number(name)?;
        (Some(n + u64::from(name.ends_with(".log"))) < number(&at.name)).then_some((n, name))
    }).collect();
    old.sort();
    let _ = old.iter().try_for_each(|(_, name)| patiently(|| blobs.remove(name)));
    Ok(size)
}

/// Gives records with everything that is there. Others can change it meanwhile, but not
/// what the lists look like.
fn everything(state: &RwLock<State>, on: &mut dyn FnMut(&[u8]) -> Result<(), String>) -> Result<(), String> {
    let mut out = Vec::new();
    let mut give = |changes: &[Change]| {
        out.clear();
        record::write(&mut out, changes).ok_or("too much is in a few items")?;
        on(&out)
    };
    let (number, shapes) = {
        let state = look(state);
        (state.number, state.shapes())
    };
    let lists = shapes.len();
    give(&[Change::Shapes(shapes)])?;
    let mut login_from: Option<Box<str>> = None;
    loop {
        let batch: Vec<Change> = {
            let state = look(state);
            if state.number != number { return Err("a new version of the program started".into()); }
        state.logins.walk(login_from.as_ref(), false).take(ITEMS)
                .map(|(token, login)| Change::LogIn(token.clone(), login.clone())).collect()
        };
        if batch.is_empty() { break; }
        login_from = match batch.last() { Some(Change::LogIn(token, _)) => Some(token.clone()), _ => unreachable!() };
        give(&batch)?;
    }
    for list in 0..lists {
        let mut from = None;
        loop {
            let (mut batch, last, used) = {
                let state = look(state);
                if state.number != number {
                    return Err("a new version of the program started".into());
                }
                let list_now = &state.lists[list];
                let mut batch = Vec::with_capacity(ITEMS + 1);
                let mut last = None;
                list_now.walk_from(from, false, Load::Once, &mut |seen| {
                    last = Some(seen.id());
                    batch.push(Change::Put(list, seen.item()));
                    batch.len() < ITEMS
                }).map_err(super::text)?;
                (batch, last, list_now.last)
            };
            batch.push(Change::Used(list, used));
            give(&batch)?;
            let Some(last) = last else { break };
            from = last.checked_add(1);
            if from.is_none() { break; }
        }
    }
    Ok(())
}

/// A new name for a lease: Azure wants a GUID.
fn new_id() -> String {
    let hex: String = random::<16>().iter().map(|b| format!("{b:02x}")).collect();
    [&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]].join("-")
}

#[cfg(test)]
mod local_tests {
    use super::*;
    use crate::question::ColumnKind;

    #[test]
    fn spills_rows_to_local_parts_and_reads_them_back() {
        let local = Local::new(Some(16)).unwrap();
        let shape = super::super::state::Shape {
            name: "notes".into(),
            fields: vec![super::super::state::Field { name: "text".into(), kind: ColumnKind::Text, optional: false, gone: false }],
        };
        let mut state = State::default();
        state.search_by(vec![(shape.name.clone(), vec![])]);
        state.change(&Change::Shapes(vec![shape]), None);
        let text = "x".repeat(3 << 20);
        state.change(&Change::Put(0, Arc::new(super::super::state::Item { id: 1, cells: vec![super::super::state::Cell::Text(text.clone().into())].into() })), None);
        assert!(state.weight >= 2 << 20);

        local.compact_if_needed(&mut state).unwrap();
        assert_eq!(state.weight, 0);
        assert!(state.lists[0].fresh.items.is_empty());
        assert_eq!(state.lists[0].layers.len(), 1);
        let mut found = None;
        state.lists[0].walk(false, Load::Once, &mut |item| {
            found = match item.view(0) { super::super::view::View::Text(text) => Some(text.to_string()), _ => None };
            false
        }).unwrap();
        assert_eq!(found.as_deref(), Some(text.as_str()));
        state.search_by(vec![("notes".into(), vec![vec!["text".into()]])]);
        local.complete(&mut state).unwrap();
        assert!(state.lists[0].missing().is_empty(), "the merged local part must have the current index");

        for version in 0..16 {
            let next = char::from(b'a' + (version % 26) as u8).to_string().repeat(3 << 20);
            state.change(&Change::Put(0, Arc::new(super::super::state::Item {
                id: 1,
                cells: vec![super::super::state::Cell::Text(next.into())].into(),
            })), None);
            local.compact_if_needed(&mut state).unwrap();
        }
        assert_eq!(state.lists[0].layers.len(), 1);
        let parts: Vec<_> = std::fs::read_dir(&local.folder).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(parts.len(), 1, "old temporary parts should be removed after merging: {parts:?}");
    }

    #[test]
    fn reads_a_snapshot_across_blob_ranges() {
        let azure = super::super::fake_azure::Azure::start();
        let blobs = Container::new(&azure.address(), "ShopData").unwrap();
        blobs.names().unwrap();
        let shape = super::super::state::Shape {
            name: "notes".into(),
            fields: vec![super::super::state::Field { name: "text".into(), kind: ColumnKind::Text, optional: false, gone: false }],
        };
        let text = "y".repeat(9 << 20);
        let item = Arc::new(super::super::state::Item { id: 7, cells: vec![super::super::state::Cell::Text(text.clone().into())].into() });
        let mut bytes = START.to_vec();
        record::write(&mut bytes, [&Change::Shapes(vec![shape.clone()])]).unwrap();
        record::write(&mut bytes, [&Change::Put(0, item), &Change::Used(0, 7)]).unwrap();
        for (number, piece) in bytes.chunks(PIECE).enumerate() {
            blobs.put_piece("1.items", "snapshot", number, piece).unwrap();
        }
        blobs.finish("1.items", "snapshot", bytes.len().div_ceil(PIECE), true).unwrap();

        let local = Local::new(Some(16)).unwrap();
        let mut state = State::default();
        state.search_by(vec![(shape.name.clone(), vec![])]);
        assert_eq!(read_items(&blobs, "1.items", &mut state, &local).unwrap(), bytes.len() as u64);
        let mut found = None;
        state.lists[0].walk(false, Load::Once, &mut |seen| {
            found = match seen.view(0) { super::super::view::View::Text(text) => Some(text.to_string()), _ => None };
            false
        }).unwrap();
        assert_eq!(found.as_deref(), Some(text.as_str()));
        assert_eq!(state.weight, 0);
    }
}
