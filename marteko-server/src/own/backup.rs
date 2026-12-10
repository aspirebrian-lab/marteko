//! A copy of a whole MartekoDB in one file, and how to put it back.
//!
//! Nothing that was stored ever changes: a change puts something else in its place. So a copy
//! of the state costs almost nothing, and stays as it was at that moment. It goes to the file
//! while everyone goes on.
//!
//! The file has the same records as a log: what the lists look like, every item, and at the
//! end a record that says so. Who is logged in is not in it: after putting it back, everyone
//! logs in again.

use std::fs::{File, OpenOptions, create_dir_all, read_dir, remove_dir_all, remove_file, rename};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use super::file::{self, at};
use super::part::Load;
use super::query::Look;
use super::record;
use super::state::{Change, State};
use super::{Connection, Log, Store, door, look, text};
use crate::clock::{Moment, When, daily, repeat};
use crate::log::{self, Level};

const START: &[u8] = b"Marteko backup 1\n";
const END: &str = "backup";
/// Of the files that two programs leave for each other.
const NAME: &str = "backup";
/// About how much goes into one record.
const RECORD: usize = 2 << 20;
/// How much is read or sent at once.
const PIECE: usize = 8 << 20;

/// Everything as it was at one moment.
pub struct Snapshot {
    state: State,
    #[cfg(feature = "own-azure")]
    _local: Option<Arc<super::cloud::Local>>,
    /// The list that comes next, and from which id.
    list: usize,
    from: Option<i64>,
    started: bool,
}

impl Snapshot {
    pub(super) fn of(store: &Store) -> Snapshot {
        Snapshot::new(look(&store.state).clone())
    }

    pub(super) fn new(state: State) -> Snapshot {
        Snapshot { state, #[cfg(feature = "own-azure")] _local: None, list: 0, from: None, started: false }
    }

    /// The next piece of the file. `None`: that was all.
    pub fn next(&mut self) -> Result<Option<Vec<u8>>, String> {
        let lists = &self.state.lists;
        let mut changes = Vec::new();
        let mut out = Vec::new();
        if !self.started {
            self.started = true;
            out.extend(START);
            changes.push(Change::Shapes(self.state.shapes()));
        } else if let Some(list) = lists.get(self.list) {
            let (number, mut heavy, mut last) = (self.list, 0, None);
            list.walk_from(self.from, false, Load::Once, &mut |item| {
                let item = item.item();
                heavy += super::part::weight(&item);
                last = Some(item.id);
                changes.push(Change::Put(number, item));
                heavy < RECORD
            }).map_err(text)?;
            self.from = last.filter(|_| heavy >= RECORD).and_then(|id| id.checked_add(1));
            if self.from.is_none() {
                changes.push(Change::Used(number, list.last));
                self.list += 1;
            }
        } else if self.list == lists.len() {
            self.list += 1;
            changes.push(Change::End(END.into()));
        } else {
            return Ok(None);
        }
        record::write(&mut out, &changes).ok_or("too much is in a few items")?;
        Ok(Some(out))
    }
}

/// Where a copy goes, or where it is.
pub enum Place {
    File(PathBuf),
    /// A container in Azure, and the name in it.
    #[cfg(feature = "own-azure")]
    Azure(super::blob::Container, String),
}

impl Place {
    /// A file, or `https://shop.blob.core.windows.net/backups/shop.backup`.
    pub fn read(place: &str) -> Result<Place, String> {
        if !place.contains("://") {
            return Ok(Place::File(place.into()));
        }
        #[cfg(feature = "own-azure")]
        {
            let (address, key) = place.split_once('?').unwrap_or((place, ""));
            let (folder, name) = address.rsplit_once('/').unwrap_or((address, ""));
            Ok(Place::Azure(super::blob::Container::new(&format!("{folder}?{key}"), "")?, name.into()))
        }
        #[cfg(not(feature = "own-azure"))]
        Err("this program cannot use Azure: name a file".into())
    }

    /// Writes all pieces that `next` gives. Nobody sees half of it. Gives how long it is, or
    /// `None` when it was there already.
    pub fn write(&self, next: &mut dyn FnMut() -> Result<Option<Vec<u8>>, String>) -> Result<Option<u64>, String> {
        let mut size = 0;
        match self {
            Place::File(path) => {
                if path.exists() {
                    return Ok(None);
                }
                if let Some(folder) = path.parent() {
                    create_dir_all(folder).map_err(at(folder))?;
                }
                let making = PathBuf::from(format!("{}.new", path.display()));
                let mut write = || {
                    let mut file = File::create(&making).map_err(at(&making))?;
                    while let Some(piece) = next()? {
                        file.write_all(&piece).map_err(at(&making))?;
                        size += piece.len() as u64;
                    }
                    file.sync_all().map_err(at(&making))
                };
                let done = write().and_then(|()| rename(&making, path).map_err(at(path)));
                if done.is_err() {
                    let _ = remove_file(&making);
                }
                done?;
            }
            #[cfg(feature = "own-azure")]
            Place::Azure(container, name) => {
                use super::blob::No;
                use super::cloud::patiently;
                if self.others()?.contains(name) {
                    return Ok(None);
                }
                // Another copy of this server can be busy with the same one.
                let me: String = crate::login::random::<4>().iter().map(|b| format!("{b:02x}")).collect();
                let (mut out, mut pieces) = (Vec::new(), 0);
                loop {
                    let piece = next()?;
                    let last = piece.is_none();
                    out.extend(piece.unwrap_or_default());
                    if out.len() >= PIECE || (last && !out.is_empty()) {
                        patiently(|| container.put_piece(name, &me, pieces, &out)).map_err(No::text)?;
                        pieces += 1;
                        size += out.len() as u64;
                        out.clear();
                    }
                    if last {
                        break;
                    }
                }
                match patiently(|| container.finish(name, &me, pieces, true)) {
                    // The answer to the first try can be lost: then this one is ours.
                    Ok(()) | Err(No::Other) => {}
                    Err(no) => return Err(no.text()),
                }
            }
        }
        Ok(Some(size))
    }

    /// Gives every record to `on`, and checks that all of them are there.
    fn records(&self, on: &mut dyn FnMut(Vec<Change>) -> Result<(), String>) -> Result<(), String> {
        let damaged = || format!("{} is not a whole backup of MartekoDB", self.name());
        let mut source: Box<dyn FnMut(u64) -> Result<Vec<u8>, String>> = match self {
            Place::File(path) => {
                let mut file = File::open(path).map_err(at(path))?;
                Box::new(move |_| {
                    let mut piece = Vec::new();
                    (&mut file).take(PIECE as u64).read_to_end(&mut piece).map_err(at(path))?;
                    Ok(piece)
                })
            }
            #[cfg(feature = "own-azure")]
            Place::Azure(container, name) => Box::new(move |from| {
                super::cloud::patiently(|| container.read_piece(name, from)).map_err(super::blob::No::text)
            }),
        };
        let (mut bytes, mut read, mut begun, mut ended) = (Vec::new(), 0, false, false);
        loop {
            let piece = source(read)?;
            read += piece.len() as u64;
            let last = piece.is_empty();
            bytes.extend(piece);
            if !begun {
                if !bytes.starts_with(START) {
                    return Err(damaged());
                }
                bytes.drain(..START.len());
                begun = true;
            }
            let mut used = 0;
            while let Some(record) = record::next(&bytes[used..]) {
                let mut changes = Vec::new();
                record::read(record, |change| {
                    changes.push(change);
                    Some(())
                }).ok_or_else(damaged)?;
                used += record::HEAD + record.len();
                if ended {
                    return Err(damaged());
                }
                if changes == [Change::End(END.into())] {
                    ended = true;
                } else {
                    on(changes)?;
                }
            }
            bytes.drain(..used);
            if last {
                return if ended && bytes.is_empty() { Ok(()) } else { Err(damaged()) };
            }
        }
    }

    /// Is everything there? Gives what the lists look like, and how many items there are.
    fn check(&self) -> Result<(Vec<Look>, u64), String> {
        let wrong = || format!("{} is not a backup of MartekoDB", self.name());
        let mut looks: Option<Vec<Look>> = None;
        let mut items = 0;
        self.records(&mut |changes| {
            for change in changes {
                let fits = match (&mut looks, change) {
                    (looks @ None, Change::Shapes(shapes)) => {
                        *looks = Some(shapes.into_iter().map(|shape| Look { shape, searches: Vec::new() }).collect());
                        true
                    }
                    (Some(looks), Change::Put(list, item)) => {
                        items += 1;
                        looks.get(list).is_some_and(|l| l.shape.fields.len() == item.cells.len())
                    }
                    (Some(looks), Change::Used(list, _)) => list < looks.len(),
                    _ => false,
                };
                if !fits {
                    return Err(wrong());
                }
            }
            Ok(())
        })?;
        Ok((looks.ok_or_else(wrong)?, items))
    }

    /// The names of everything that is in the same folder.
    fn others(&self) -> Result<Vec<String>, String> {
        match self {
            Place::File(path) => {
                let folder = path.parent().unwrap_or(path);
                Ok(read_dir(folder).map_err(at(folder))?.flatten().filter_map(|f| f.file_name().into_string().ok()).collect())
            }
            #[cfg(feature = "own-azure")]
            Place::Azure(container, _) => super::cloud::patiently(|| container.names()).map_err(super::blob::No::text),
        }
    }

    /// For a message. Never the key of an address.
    pub fn name(&self) -> String {
        match self {
            Place::File(path) => path.display().to_string(),
            #[cfg(feature = "own-azure")]
            Place::Azure(_, name) => name.clone(),
        }
    }

    /// Puts everything in a store that has the same lists, and nothing in them.
    fn fill(&self, store: &Arc<Store>) -> Result<(), String> {
        let mut first = true;
        self.records(&mut |changes| {
            // What the lists look like.
            if std::mem::take(&mut first) {
                return Ok(());
            }
            let mut c = Connection::new(store);
            c.begin(false).map_err(|e| e.text)?;
            c.work.changes = changes;
            c.commit().map_err(|e| e.text)?;
            // There is no thread that does this.
            store.file().map_or(Ok(()), |log| log.tidy(store).and_then(|()| log.merge(store)))
        })
    }
}

/// `12.3 MB`
fn shown(size: u64) -> String {
    match size {
        0..100_000 => format!("{:.1} KB", size as f64 / 1e3),
        100_000..1_000_000_000 => format!("{:.1} MB", size as f64 / 1e6),
        _ => format!("{:.1} GB", size as f64 / 1e9),
    }
}

pub fn made(file: &Path, size: u64) -> String {
    format!("Made {} ({}). Everything is in it, also what is secret: keep it safe.", file.display(), shown(size))
}

#[cfg(any(feature = "own-azure", feature = "own-far"))]
pub fn to_file(file: &Path, next: &mut dyn FnMut() -> Result<Option<Vec<u8>>, String>) -> Result<String, String> {
    let size = Place::File(file.into()).write(next)?.ok_or_else(|| there_already(file))?;
    Ok(made(file, size))
}

/// Makes a copy of the database in this folder. When a program uses it now, that one does it.
/// Gives how long it is.
pub fn of_folder(folder: &Path, to: &Path) -> Result<u64, String> {
    if !folder.join("lock").exists() {
        return Err(format!("there is no database in {} yet", folder.display()));
    }
    if to.exists() {
        return Err(there_already(to));
    }
    if !file::is_free(folder)? {
        let to = std::path::absolute(to).map_err(at(to))?;
        let said = ask(folder, NAME, to.to_str().ok_or("this name has strange letters")?)?;
        return said.parse().map_err(|_| said);
    }
    let (log, state) = file::Log::open(folder, file::Limits::of_this_computer(None))?;
    // The parts must not go while we read them.
    let mut snapshot = Snapshot::new(state);
    let size = Place::File(to.into()).write(&mut || snapshot.next())?;
    drop(log);
    size.ok_or_else(|| there_already(to))
}

pub fn there_already(to: &Path) -> String {
    format!("{} is there already. Choose another name", to.display())
}

/// How someone asks a program that runs: a file in the folder of the database. Whoever can
/// write there, can do everything with the data already.
pub(super) fn ask(folder: &Path, name: &str, words: &str) -> Result<String, String> {
    use std::time::Instant;
    let (question, answer) = (folder.join(format!("{name}.ask")), folder.join(format!("{name}.said")));
    let _ = remove_file(&answer);
    let making = folder.join(format!("{name}.ask.new"));
    let mut file = OpenOptions::new();
    file.create(true).truncate(true).write(true);
    // There is a key in it.
    #[cfg(unix)]
    if name == door::NAME {
        let _ = remove_file(&making);
        std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
    }
    file.open(&making).and_then(|mut f| f.write_all(words.as_bytes())).map_err(at(&making))?;
    rename(&making, &question).map_err(at(&question))?;
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        std::thread::sleep(Duration::from_millis(50));
        if let Ok(said) = std::fs::read_to_string(&answer) {
            let _ = remove_file(&answer);
            return Ok(said);
        }
        if Instant::now() > until {
            // Nobody took the question, or whoever did is gone.
            if remove_file(&question).is_ok() {
                return Err("a program uses the database, and it does not answer. Is it made with an older version of Marteko?".into());
            }
            if file::is_free(folder)? && !answer.exists() {
                return Err("the program that uses the database stopped before it answered".into());
            }
        }
    }
}

/// Once a second: does someone ask for something?
pub(super) fn listen(folder: &Path, store: &Arc<Store>) {
    let asked = |name: &str| {
        let question = folder.join(format!("{name}.ask"));
        let words = std::fs::read_to_string(&question).ok()?;
        remove_file(&question).ok().map(|()| words)
    };
    if let Some(key) = asked(door::NAME) {
        say(folder, door::NAME, &door::open(key, store).unwrap_or_else(|e| e));
    }
    if let Some(to) = asked(NAME) {
        // Not the store itself: a server can close that meanwhile, for new lists.
        let (mut snapshot, folder) = (Snapshot::of(store), folder.to_path_buf());
        let work = move || {
            let to = PathBuf::from(to);
            let done = Place::File(to.clone()).write(&mut || snapshot.next()).and_then(|size| size.ok_or_else(|| there_already(&to)));
            say(&folder, NAME, &done.map_or_else(|e| e, |size| size.to_string()));
        };
        let _ = std::thread::Builder::new().name("marteko backup".into()).spawn(work);
    }
}

fn say(folder: &Path, name: &str, words: &str) {
    let making = folder.join(format!("{name}.said.new"));
    let _ = std::fs::write(&making, words).and_then(|()| rename(&making, folder.join(format!("{name}.said"))));
}

/// What happened when a copy was put back.
pub struct Restored {
    pub items: u64,
    /// Where the old data is now.
    pub old: Option<PathBuf>,
}

impl std::fmt::Display for Restored {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Everything is back: {} items. Whoever was logged in has to log in again.", self.items)?;
        self.old.iter().try_for_each(|old| write!(f, "\nWhat was there before is now in {}.", old.display()))
    }
}

/// Puts a copy back in this folder. What was there goes to another folder next to it.
pub fn to_folder(from: &Place, folder: &Path) -> Result<Restored, String> {
    let busy = || "a program uses the database now: stop it first".to_string();
    if folder.exists() && !file::is_free(folder)? {
        return Err(busy());
    }
    let (looks, items) = from.check()?;
    let end = folder.file_name().and_then(|n| n.to_str()).ok_or("this is not a folder for a database")?;
    let name = end.strip_suffix(".data").unwrap_or(end);
    let making = folder.with_file_name(format!("{name}-restoring.data"));
    if making.exists() {
        // The last time, it stopped halfway.
        remove_dir_all(&making).map_err(at(&making))?;
    }
    let fill = || {
        let (log, state) = file::Log::open(&making, file::Limits::of_this_computer(None))?;
        #[cfg(feature = "own-azure")]
        let mut opened = Store::start(state, &looks, false, Log::File(Box::new(log)), None)?;
        #[cfg(not(feature = "own-azure"))]
        let mut opened = Store::start(state, &looks, false, Log::File(Box::new(log)))?;
        opened.unit.commit().map_err(|e| e.text)?;
        from.fill(&opened.store)?;
        opened.store.file().map_or(Ok(()), file::Log::to_disk)
    };
    if let Err(e) = fill() {
        let _ = remove_dir_all(&making);
        return Err(e);
    }
    // Someone can have started it meanwhile.
    let there = folder.exists();
    if there && !file::is_free(folder)? {
        let _ = remove_dir_all(&making);
        return Err(busy());
    }
    let old = there.then(|| free_name(&|more| folder.with_file_name(format!("{name}-before-{}{more}.data", Moment::now().name()))));
    if let Some(old) = &old {
        rename(folder, old).map_err(at(folder))?;
    }
    if let Err(e) = rename(&making, folder) {
        // Everything stays as it was.
        if let Some(old) = &old {
            let _ = rename(old, folder);
        }
        return Err(at(folder)(e));
    }
    Ok(Restored { items, old })
}

fn free_name(name: &dyn Fn(&str) -> PathBuf) -> PathBuf {
    let more = (2..).map(|n| name(&format!("-{n}")));
    std::iter::once(name("")).chain(more).find(|path| !path.exists()).expect("there is always a next one")
}

/// Whoever only looks must not make an empty one.
#[cfg(feature = "own-azure")]
pub fn is_in_azure(address: &str, name: &str) -> Result<(), String> {
    match super::blob::Container::new(address, name)?.names().map_err(super::blob::No::text)?.is_empty() {
        true => Err("there is no database at this address yet".into()),
        false => Ok(()),
    }
}

/// A copy of the database at this address in Azure.
#[cfg(feature = "own-azure")]
pub fn of_azure(address: &str, name: &str) -> Result<Snapshot, String> {
    use super::blob::{Container, No};
    is_in_azure(address, name)?;
    let container = Container::new(address, name)?;
    let local = super::cloud::Local::new(None)?;
    let (_, state) = super::cloud::Talker::open(container, super::cloud::Log::new(), local.clone(), super::cloud::LIMITS).map_err(No::text)?;
    let mut snapshot = Snapshot::new(state);
    snapshot._local = Some(local);
    Ok(snapshot)
}

/// Puts a copy back in Azure. What was there goes to a file in `aside` first. No server may use
/// it meanwhile.
#[cfg(feature = "own-azure")]
pub fn to_azure(from: &Place, address: &str, name: &str, aside: &Path) -> Result<Restored, String> {
    use super::blob::{Container, No};
    let (looks, items) = from.check()?;
    let container = Container::new(address, name)?;
    let names = container.names().map_err(No::text)?;
    let mut old = None;
    if !names.is_empty() {
        let path = free_name(&|more| aside.join(format!("{name}-before-{}{more}.backup", Moment::now().name())));
        let mut snapshot = of_azure(address, name)?;
        Place::File(path.clone()).write(&mut || snapshot.next())?;
        old = Some(path);
    }
    let fill = || {
        names.iter().try_for_each(|name| super::cloud::patiently(|| container.remove(name)).map_err(No::text))?;
        let mut opened = Store::open_azure_with(address, name, &looks, false, None, super::cloud::LIMITS).map_err(|e| e.text)?;
        opened.unit.commit().map_err(|e| e.text)?;
        from.fill(&opened.store)
    };
    fill().map_err(|e| match &old {
        Some(old) => format!("{e}. The database is not whole now: try it again. What was there is in {}", old.display()),
        None => format!("{e}. The database is not whole now: try it again"),
    })?;
    Ok(Restored { items, old })
}

/// Where the copies go that the program makes itself.
#[derive(Clone, Debug, PartialEq)]
pub enum Keeper {
    Folder(PathBuf),
    #[cfg(feature = "own-azure")]
    Azure(String),
}

impl Keeper {
    /// `https://...` is a container in Azure. A folder without a whole path is in the one of the
    /// data.
    pub fn read(place: &str) -> Result<Keeper, String> {
        if !place.contains("://") {
            let data = std::env::var("MARTEKO_DATA").unwrap_or_default();
            return Ok(Keeper::Folder(Path::new(&data).join(place)));
        }
        #[cfg(feature = "own-azure")]
        return Ok(Keeper::Azure(place.into()));
        #[cfg(not(feature = "own-azure"))]
        Err("this program was made without Azure: write `to azure` in app.settings".into())
    }

    #[cfg_attr(not(feature = "own-azure"), allow(unused_variables))]
    fn place(&self, name: &str, file: &str) -> Result<Place, String> {
        Ok(match self {
            Keeper::Folder(folder) => Place::File(folder.join(file)),
            #[cfg(feature = "own-azure")]
            Keeper::Azure(address) => Place::Azure(super::blob::Container::new(address, &format!("{name}-backups"))?, file.into()),
        })
    }

    /// When the last copy was made.
    pub(super) fn last(&self, name: &str) -> Result<Option<Moment>, String> {
        let names = self.place(name, "any.backup")?.others()?;
        Ok(names.iter().filter_map(|n| made_at(name, n)).max_by_key(|m| m.minutes()))
    }

    /// Makes a copy with the time in its name, and removes the ones that are older than `keep`
    /// days. Gives its name and how long it is, or `None` when another server made it.
    pub(super) fn run(&self, name: &str, snapshot: &mut Snapshot, keep: Option<u32>, now: Moment) -> Result<Option<(String, u64)>, String> {
        let file = format!("{name}-{}.backup", now.name());
        let place = self.place(name, &file)?;
        let Some(size) = place.write(&mut || snapshot.next())? else { return Ok(None) };
        let age = |other: &str| Some(now.days() - made_at(name, other)?.days());
        let old = |other: &str| match other.strip_suffix(".new") {
            // The program stopped in the middle of it.
            Some(half) => age(half) > Some(1),
            None => keep.is_some_and(|keep| age(other) > Some(keep.into())),
        };
        // Only when the new one is there. What cannot go now, goes the next time.
        for other in place.others().unwrap_or_default().iter().filter(|n| old(n)) {
            match &place {
                Place::File(path) => drop(remove_file(path.with_file_name(other))),
                #[cfg(feature = "own-azure")]
                Place::Azure(container, _) => drop(container.remove(other)),
            }
        }
        Ok(Some((file, size)))
    }
}

/// The time in the name of a copy that the program made itself.
fn made_at(name: &str, file: &str) -> Option<Moment> {
    Moment::read(file.strip_prefix(name)?.strip_prefix('-')?.strip_suffix(".backup")?)
}

/// `backup: every day at 03:00 to "D:/backups"`, and `keep: 7 days`.
pub struct Backups {
    pub when: When,
    pub to: Keeper,
    /// So many days. `None`: for ever.
    pub keep: Option<u32>,
}

impl Backups {
    /// Makes a copy every time, on a thread of its own. `look` gives what there is, or `None`
    /// when nobody uses the database any more.
    pub(super) fn start(self, name: &str, look: impl Fn() -> Option<Snapshot> + Send + 'static) -> Result<(), String> {
        #[cfg_attr(not(feature = "own-azure"), allow(irrefutable_let_patterns))]
        if let Keeper::Folder(folder) = &self.to {
            can_write(folder).map_err(|e| format!("the backups cannot go there: {e}"))?;
        }
        let name = name.to_string();
        let work = move || {
            let often = match self.when {
                When::Every(seconds) => seconds as i64 / 60,
                When::At(_) => 24 * 60,
            };
            let age = || self.to.last(&name).map(|last| last.map(|last| Moment::now().minutes() - last.minutes()));
            let run = || {
                // Another server can do this too, and it did not start in the same minute.
                if matches!(self.when, When::Every(_)) && matches!(age(), Ok(Some(age)) if (0..often).contains(&age)) {
                    return;
                }
                let Some(mut snapshot) = look() else { return };
                match self.to.run(&name, &mut snapshot, self.keep, Moment::now()) {
                    Ok(Some((file, size))) => log::log(Level::Info, format_args!("Made the backup {file} ({})", shown(size)), &[]),
                    Ok(None) => {}
                    Err(e) => log::error(format_args!("There is no backup of {name}: {e}")),
                }
            };
            // The server was not there at the right time, or this is the first one.
            match age() {
                Ok(age) if age.is_none_or(|age| age > often) => run(),
                Ok(_) => {}
                Err(e) => log::error(format_args!("The backups of {name} cannot go to their place: {e}")),
            }
            match self.when {
                When::Every(seconds) => repeat(Duration::from_secs(seconds), run),
                When::At(second) => daily(second, run),
            }
        };
        std::thread::Builder::new().name("marteko backups".into()).spawn(work).map(drop).map_err(|e| e.to_string())
    }

    pub(crate) fn start_for(self, name: &str, store: &Arc<Store>) -> Result<(), String> {
        let store: Weak<Store> = Arc::downgrade(store);
        self.start(name, move || store.upgrade().map(|store| Snapshot::of(&store)))
    }
}

/// Can we write here? It is better to know that at the start than at night.
fn can_write(folder: &Path) -> Result<(), String> {
    create_dir_all(folder).map_err(at(folder))?;
    let path = folder.join("marteko.new");
    OpenOptions::new().create(true).truncate(true).write(true).open(&path).map_err(at(folder))?;
    let _ = remove_file(&path);
    Ok(())
}
