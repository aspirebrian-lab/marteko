//! A Marteko database in a folder on this computer.
//!
//! `5.log` has every change since `5.items`, and that one has everything that was there by
//! then. When the log is long, `6.log` starts, and then comes `6.items`. Meanwhile everyone
//! goes on: what changes while that is written is also in `6.log`, and doing a change again
//! gives the same.
//!
//! A visitor only hears that something worked when Windows or Linux has it. So nothing is
//! lost when the program stops, however that happens. Once a second, everything goes to the
//! disk: that second is what a power cut can take.

use std::fs::{File, OpenOptions, TryLockError, create_dir_all, read_dir, remove_file, rename};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use super::record::{self, START};
use super::state::{Change, State};
use super::{lock, look};

/// A log that is shorter than this is never too long.
pub(super) const LONG: u64 = 64 << 20;
/// How many items are written before others can change something again.
const PART: usize = 2000;
/// How much memory stays for the next changes.
const KEEP: usize = 1 << 20;
/// `marteko dev` starts the new server when the old one is not quite gone.
const WAIT: Duration = Duration::from_secs(10);

pub(super) struct Log {
    folder: PathBuf,
    /// What was not written yet.
    next: Mutex<Next>,
    /// Whoever has this, writes everyone's changes.
    file: Mutex<Open>,
    /// How much was written since the start, of all logs together.
    written: AtomicU64,
    /// The last time, it could not be written.
    trouble: AtomicBool,
    long: u64,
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
    /// How long the last `items` file was.
    items: u64,
    /// Something is not on the disk yet.
    waits: bool,
    spare: Vec<u8>,
}

fn at(what: &Path) -> impl Fn(io::Error) -> String + '_ {
    move |e| format!("{}: {e}", what.display())
}

fn damaged(file: &Path) -> String {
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

impl Log {
    /// Reads everything that is there.
    pub fn open(folder: &Path, state: &mut State, long: u64) -> Result<Log, String> {
        create_dir_all(folder).map_err(at(folder))?;
        let door = close_door(folder)?;
        let path = |number: u64, end: &str| folder.join(format!("{number}.{end}"));
        let (mut items, mut logs) = (Vec::new(), Vec::new());
        for entry in read_dir(folder).map_err(at(folder))? {
            let name = entry.map_err(at(folder))?.file_name();
            match name.to_str().and_then(|n| n.split_once('.')).map(|(n, end)| (n.parse::<u64>(), end)) {
                Some((Ok(n), "items")) => items.push(n),
                Some((Ok(n), "log")) => logs.push(n),
                // The program stopped in the middle of it.
                Some((Ok(n), "new")) => drop(remove_file(path(n, "new"))),
                _ => {}
            }
        }
        let first = items.iter().copied().max().unwrap_or(1);
        let mut size = 0;
        if items.contains(&first) {
            let path = path(first, "items");
            let bytes = std::fs::read(&path).map_err(at(&path))?;
            size = bytes.len() as u64;
            if replay(&bytes, state) != Some(bytes.len()) {
                return Err(damaged(&path));
            }
        }
        // What is in these is also in `items`.
        for old in logs.iter().filter(|n| **n < first) {
            let _ = remove_file(path(*old, "log"));
        }
        for old in items.iter().filter(|n| **n < first) {
            let _ = remove_file(path(*old, "items"));
        }
        let last = logs.into_iter().max().unwrap_or(first).max(first);
        for number in first..last {
            let path = path(number, "log");
            let bytes = std::fs::read(&path).map_err(at(&path))?;
            if replay(&bytes, state) != Some(bytes.len()) {
                return Err(damaged(&path));
            }
        }
        let path = path(last, "log");
        let (file, good) = open_last(&path, state)?;
        Ok(Log {
            folder: folder.into(),
            next: Mutex::default(),
            file: Mutex::new(Open { file, number: last, good, items: size, waits: true, spare: Vec::new() }),
            written: AtomicU64::new(0),
            trouble: AtomicBool::new(false),
            long,
            _lock: door,
        })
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

    /// Nobody changes anything while nothing can be stored.
    pub fn ready(&self) -> Result<(), String> {
        if self.trouble.load(Ordering::Relaxed) { self.write(&mut lock(&self.file)) } else { Ok(()) }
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
            self.trouble.store(true, Ordering::Relaxed);
            return Err(at(&self.folder)(e));
        }
        open.good += bytes.len() as u64;
        open.waits = true;
        bytes.clear();
        bytes.shrink_to(KEEP);
        open.spare = bytes;
        self.trouble.store(false, Ordering::Relaxed);
        self.written.store(end, Ordering::Release);
        Ok(())
    }

    /// Once a second: everything goes to the disk, and a log that is too long ends.
    pub fn tidy(&self, state: &RwLock<State>) -> Result<(), String> {
        self.to_disk()?;
        let path = |number: u64, end: &str| self.folder.join(format!("{number}.{end}"));
        // They only change when the program starts.
        let shapes = Change::Shapes(look(state).shapes());
        let new = {
            let mut open = lock(&self.file);
            if open.good <= self.long.max(open.items) {
                return Ok(());
            }
            self.write(&mut open)?;
            open.file.sync_data().map_err(at(&self.folder))?;
            let path = path(open.number + 1, "log");
            let mut start = START.to_vec();
            record::write(&mut start, [&shapes]).ok_or("there are too many lists")?;
            // It gets its name when it is whole, so there is never half of one.
            let making = path.with_extension("new");
            let mut file = File::create(&making).map_err(at(&making))?;
            file.write_all(&start).and_then(|()| file.sync_all()).map_err(at(&making))?;
            drop(file);
            rename(&making, &path).map_err(at(&path))?;
            let mut file = OpenOptions::new().write(true).open(&path).map_err(at(&path))?;
            file.seek(SeekFrom::End(0)).map_err(at(&path))?;
            (open.file, open.good) = (file, start.len() as u64);
            open.number += 1;
            open.number
        };
        let (making, done) = (path(new, "new"), path(new, "items"));
        let mut file = BufWriter::with_capacity(1 << 20, File::create(&making).map_err(at(&making))?);
        let mut size = START.len() as u64;
        file.write_all(START).map_err(at(&making))?;
        everything(state, &mut |record| {
            size += record.len() as u64;
            file.write_all(record).map_err(at(&making))
        })?;
        let file = file.into_inner().map_err(|e| at(&making)(e.into_error()))?;
        file.sync_all().map_err(at(&making))?;
        drop(file);
        // What is in it must also be in the log. Or else it could have a part of a unit.
        let end = lock(&self.next).end;
        self.store(end)?;
        self.to_disk()?;
        rename(&making, &done).map_err(at(&done))?;
        #[cfg(unix)]
        File::open(&self.folder).and_then(|f| f.sync_all()).map_err(at(&self.folder))?;
        lock(&self.file).items = size;
        for old in (1..new).rev() {
            let _ = remove_file(path(old, "items"));
            if remove_file(path(old, "log")).is_err() {
                break;
            }
        }
        Ok(())
    }

    fn to_disk(&self) -> Result<(), String> {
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

/// Gives records with everything that is there. Others can change it meanwhile, but not
/// what the lists look like.
pub(super) fn everything(state: &RwLock<State>, on: &mut dyn FnMut(&[u8]) -> Result<(), String>) -> Result<(), String> {
    let mut out = Vec::new();
    let mut give = |changes: &[Change]| {
        out.clear();
        record::write(&mut out, changes).ok_or("too much is in a few items")?;
        on(&out)
    };
    let (number, shapes, logins) = {
        let state = look(state);
        let logins = state.logins.iter().map(|(token, login)| Change::LogIn(token.clone(), login.clone()));
        (state.number, state.shapes(), logins.collect::<Vec<_>>())
    };
    let lists = shapes.len();
    give(&[Change::Shapes(shapes)])?;
    logins.chunks(PART).try_for_each(&mut give)?;
    for list in 0..lists {
        let mut from = Some(i64::MIN);
        while let Some(first) = from {
            let part: Vec<Change> = {
                let state = look(state);
                if state.number != number {
                    return Err("a new version of the program started".into());
                }
                let list_now = &state.lists[list];
                let items = list_now.items.range(first..).take(PART).map(|(_, item)| Change::Put(list, item.clone()));
                items.chain([Change::Used(list, list_now.last)]).collect()
            };
            give(&part)?;
            from = match part.iter().nth_back(1) {
                Some(Change::Put(_, item)) if part.len() > PART => item.id.checked_add(1),
                _ => None,
            };
        }
    }
    Ok(())
}

/// Makes every change in a file. Gives where the last whole record ends. `None`: it is not
/// such a file, or a whole record means nothing.
fn replay(bytes: &[u8], state: &mut State) -> Option<usize> {
    let records = bytes.strip_prefix(START)?;
    Some(START.len() + record::read_all(records, |change| state.repeat(&change))?)
}
