//! A part: a file with many items, in order, that never changes after it is written. What is
//! used often stays in memory, as far as there is room ([`Cache`]).
//!
//! It has sections: the items of one list, in the order of their ids, or where to find them by
//! some of their fields. A section is cut in pages. The end of the file says where every page
//! is and what it starts with, and that always is in memory. So one page is enough to find
//! something.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use std::fs::{File, remove_file};
use std::io::{self, BufWriter, Write};
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, RwLock, Weak};

use super::record::{Reader, cells, check, number, text, whole};
use super::state::{Cell, Item};
use super::view::Seen;
use super::{lock, look};

const START: &[u8] = b"Marteko part 1\n";
/// How many bytes a page has, or a bit more. An item that is larger has its own page.
const PAGE: usize = 8 << 10;
/// How many places in an index are sorted at once. In the tests, also a few are too many.
const SORT: usize = if cfg!(all(test, debug_assertions)) { 50 } else { 1 << 20 };

/// The id, with 0 in front. In an index: the number of what is searched, and the id.
pub(super) type Key = (u64, i64);

/// Why a question has no answer.
#[derive(Debug)]
pub(super) enum Stop {
    /// It is on the disk, and the question may not wait for that.
    Waits,
    Broken(String),
}

/// What to do with a page that is not in memory.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Load {
    /// Do not wait for the disk.
    Never,
    /// Probably someone needs it again.
    Keep,
    /// It is one of many. It stays when there is room, and nothing goes away for it.
    Room,
    Once,
}

// ----------------------------------------------------------------------
// What stays in memory
// ----------------------------------------------------------------------

pub(super) struct Cache {
    /// About how many bytes there may be.
    pub most: usize,
    pub used: AtomicUsize,
    /// The pages that are in memory. The first one goes, unless someone used it since its
    /// last turn.
    turns: Mutex<VecDeque<(Weak<Part>, u32, u32)>>,
}

impl Cache {
    pub fn new(most: usize) -> Arc<Cache> {
        Arc::new(Cache { most, used: AtomicUsize::new(0), turns: Mutex::default() })
    }

    fn keep(&self, part: &Arc<Part>, section: usize, at: usize, page: &Arc<Page>, load: Load) {
        let room = self.used.load(Relaxed) + page.weight <= self.most;
        if load == Load::Once || load == Load::Room && !room {
            return;
        }
        let slot = &part.sections[section].slots[at];
        // Others can be busy with it. Then it is not kept now.
        let Ok(mut place) = slot.page.try_write() else { return };
        if place.is_some() {
            return;
        }
        *place = Some(page.clone());
        drop(place);
        self.used.fetch_add(page.weight, Relaxed);
        let mut turns = lock(&self.turns);
        turns.push_back((Arc::downgrade(part), section as u32, at as u32));
        // Everyone can have a second turn, but not a third.
        let mut tries = 2 * turns.len();
        while self.used.load(Relaxed) > self.most && tries > 0 {
            tries -= 1;
            let Some(turn) = turns.pop_front() else { return };
            let Some(part) = turn.0.upgrade() else { continue };
            let slot = &part.sections[turn.1 as usize].slots[turn.2 as usize];
            if slot.used.swap(false, Relaxed) {
                turns.push_back(turn);
                continue;
            }
            match slot.page.try_write() {
                Ok(mut place) => {
                    let old = place.take();
                    self.used.fetch_sub(old.map_or(0, |p| p.weight), Relaxed);
                }
                Err(_) => turns.push_back(turn),
            }
        }
    }
}

pub(super) struct Page {
    weight: usize,
    pairs: Pairs,
}

enum Pairs {
    /// The page as it is on the disk, and every id with where its cells are. That needs much
    /// less memory than the items themselves.
    Items(Vec<u8>, Vec<(i64, Cells)>),
    Index(Vec<Key>),
}

/// Where they start and end in the page. `None`: the item is gone. That is also here, because
/// an older part can still have it.
type Cells = Option<(u32, u32)>;

impl Page {
    /// The item at this place, when it is not gone.
    fn item<'a>(&'a self, at: usize, map: &'a Map) -> Option<Seen<'a>> {
        let Pairs::Items(bytes, items) = &self.pairs else { return None };
        let (id, (from, to)) = (items[at].0, items[at].1?);
        Some(Seen::Raw(id, &bytes[from as usize..to as usize], map))
    }

    fn len(&self) -> usize {
        match &self.pairs {
            Pairs::Items(_, items) => items.len(),
            Pairs::Index(keys) => keys.len(),
        }
    }

    fn key(&self, at: usize) -> Key {
        match &self.pairs {
            Pairs::Items(_, items) => (0, items[at].0),
            Pairs::Index(keys) => keys[at],
        }
    }

    /// The first one that is not before this key.
    fn place(&self, key: Key) -> usize {
        match &self.pairs {
            Pairs::Items(_, items) => items.partition_point(|(id, _)| (0, *id) < key),
            Pairs::Index(keys) => keys.partition_point(|k| *k < key),
        }
    }
}

/// About how much memory an item needs.
pub(super) fn weight(item: &Item) -> usize {
    let texts = item.cells.iter().map(|cell| if let Cell::Text(text) = cell { text.len() + 8 } else { 0 });
    64 + size_of::<Cell>() * item.cells.len() + texts.sum::<usize>()
}

// ----------------------------------------------------------------------
// Reading
// ----------------------------------------------------------------------

/// How the items of a part become the items that the program knows now.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Map {
    /// How many cells an item has there.
    pub width: usize,
    /// For every field now: where it is there, and what it is when there is nothing. `None`:
    /// they are the same.
    pub fields: Option<Vec<(Option<usize>, Cell)>>,
}

struct Slot {
    first: Key,
    at: u64,
    size: u32,
    used: AtomicBool,
    page: RwLock<Option<Arc<Page>>>,
}

pub(super) struct Section {
    pub list: String,
    /// The fields that it finds by. `None`: it has the items themselves.
    pub by: Option<Vec<String>>,
    pub count: u64,
    slots: Vec<Slot>,
    filter: Filter,
}

pub(super) struct Part {
    pub number: u64,
    pub size: u64,
    pub sections: Vec<Section>,
    path: PathBuf,
    file: Option<File>,
    cache: Arc<Cache>,
    /// Nobody needs the file any more.
    pub gone: AtomicBool,
}

#[cfg(unix)]
fn read_at(file: &File, bytes: &mut [u8], at: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, bytes, at)
}

#[cfg(windows)]
fn read_at(file: &File, mut bytes: &mut [u8], mut at: u64) -> io::Result<()> {
    while !bytes.is_empty() {
        match std::os::windows::fs::FileExt::seek_read(file, bytes, at)? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            count => {
                bytes = &mut bytes[count..];
                at += count as u64;
            }
        }
    }
    Ok(())
}

pub(super) fn path(folder: &Path, number: u64) -> PathBuf {
    folder.join(format!("{number}.part"))
}

impl Part {
    pub fn open(folder: &Path, number: u64, cache: &Arc<Cache>) -> Result<Arc<Part>, String> {
        let path = path(folder, number);
        let at = |e: io::Error| format!("{}: {e}", path.display());
        let damaged = || super::file::damaged(&path);
        let file = File::open(&path).map_err(at)?;
        let size = file.metadata().map_err(at)?.len();
        // The last bytes: how long the end is, and whether it is whole.
        let tail = size.checked_sub(12).ok_or_else(damaged)?;
        let mut last = [0; 12];
        read_at(&file, &mut last, tail).map_err(at)?;
        let (long, wanted) = last.split_at(8);
        let long = u64::from_le_bytes(*long.first_chunk().expect("8 bytes"));
        let begin = tail.checked_sub(long).ok_or_else(damaged)?;
        let mut bytes = vec![0; usize::try_from(long).map_err(|_| damaged())?];
        read_at(&file, &mut bytes, begin).map_err(at)?;
        if check(&bytes).to_le_bytes() != wanted {
            return Err(damaged());
        }
        let sections = bytes.strip_prefix(START).and_then(|b| sections(b, begin)).ok_or_else(damaged)?;
        Ok(Arc::new(Part { number, size, sections, path, file: Some(file), cache: cache.clone(), gone: AtomicBool::new(false) }))
    }

    fn page(self: &Arc<Part>, section: usize, at: usize, map: &Map, load: Load) -> Result<Arc<Page>, Stop> {
        let slot = &self.sections[section].slots[at];
        if let Some(page) = &*look(&slot.page) {
            if !slot.used.load(Relaxed) {
                slot.used.store(true, Relaxed);
            }
            return Ok(page.clone());
        }
        if load == Load::Never {
            return Err(Stop::Waits);
        }
        let mut bytes = vec![0; slot.size as usize];
        let file = self.file.as_ref().expect("it is open until it is dropped");
        read_at(file, &mut bytes, slot.at).map_err(|e| Stop::Broken(format!("{}: {e}", self.path.display())))?;
        let page = decode(bytes, self.sections[section].by.is_some(), map.width);
        let page = Arc::new(page.ok_or_else(|| Stop::Broken(super::file::damaged(&self.path)))?);
        self.cache.keep(self, section, at, &page, load);
        Ok(page)
    }

    /// The pages in memory are not right any more.
    pub fn forget(&self) {
        for slot in self.sections.iter().flat_map(|s| &s.slots) {
            let old = slot.page.write().unwrap_or_else(|e| e.into_inner()).take();
            self.cache.used.fetch_sub(old.map_or(0, |p| p.weight), Relaxed);
        }
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        self.forget();
        self.file = None;
        if self.gone.load(Relaxed) {
            let _ = remove_file(&self.path);
        }
    }
}

/// `None`: these bytes are not a page.
fn decode(mut bytes: Vec<u8>, index: bool, width: usize) -> Option<Page> {
    let (page, wanted) = bytes.split_last_chunk::<4>()?;
    if check(page) != u32::from_le_bytes(*wanted) {
        return None;
    }
    bytes.truncate(page.len());
    let mut reader = Reader(&bytes);
    if index {
        let mut keys = Vec::with_capacity(bytes.len() / 10);
        while !reader.0.is_empty() {
            keys.push((u64::from_le_bytes(*reader.bytes(8)?.first_chunk()?), reader.whole()?));
        }
        return Some(Page { weight: 128 + size_of::<Key>() * keys.capacity(), pairs: Pairs::Index(keys) });
    }
    let mut items = Vec::new();
    while !reader.0.is_empty() {
        let id = reader.whole()?;
        let item = match reader.count_after_one()? {
            None => None,
            Some(count) if count == width => {
                let from = (bytes.len() - reader.0.len()) as u32;
                for _ in 0..count {
                    reader.cell()?;
                }
                Some((from, (bytes.len() - reader.0.len()) as u32))
            }
            Some(_) => return None,
        };
        items.push((id, item));
    }
    items.shrink_to_fit();
    bytes.shrink_to_fit();
    Some(Page { weight: 128 + bytes.len() + size_of::<(i64, Cells)>() * items.len(), pairs: Pairs::Items(bytes, items) })
}

fn sections(bytes: &[u8], end: u64) -> Option<Vec<Section>> {
    let mut reader = Reader(bytes);
    let mut all = Vec::new();
    for _ in 0..reader.count()? {
        let list = reader.text()?.to_string();
        let by = match reader.count_after_one()? {
            None => None,
            Some(many) => Some((0..many).map(|_| Some(reader.text()?.to_string())).collect::<Option<_>>()?),
        };
        let count = reader.number()?;
        let many = reader.count()?;
        let mut slots = Vec::with_capacity(many);
        let mut at = reader.number()?;
        for _ in 0..many {
            let first = (u64::from_le_bytes(*reader.bytes(8)?.first_chunk()?), reader.whole()?);
            let size = u32::try_from(reader.number()?).ok()?;
            slots.push(Slot { first, at, size, used: AtomicBool::new(false), page: RwLock::new(None) });
            at = at.checked_add(size.into()).filter(|at| *at <= end)?;
        }
        let words = reader.count()?;
        let words = reader.bytes(words.checked_mul(8)?)?.as_chunks::<8>().0;
        all.push(Section { list, by, count, slots, filter: Filter(words.iter().map(|w| u64::from_le_bytes(*w)).collect()) });
    }
    Some(all)
}

/// A section of a part, and what its items are now.
#[derive(Clone)]
pub(super) struct Place {
    pub part: Arc<Part>,
    pub section: usize,
    pub map: Arc<Map>,
}

impl Place {
    pub fn section(&self) -> &Section {
        &self.part.sections[self.section]
    }

    /// Can something with this id be here? In an index: with this number.
    pub fn can_have(&self, what: u64) -> bool {
        self.section().filter.has(what)
    }

    /// What is here for this id. `Some(None)`: it is gone.
    pub fn with<T>(&self, id: i64, load: Load, on: impl FnOnce(Option<Seen>) -> T) -> Result<Option<T>, Stop> {
        if !self.can_have(id as u64) {
            return Ok(None);
        }
        let slots = &self.section().slots;
        let Some(at) = slots.partition_point(|s| s.first <= (0, id)).checked_sub(1) else { return Ok(None) };
        let page = self.part.page(self.section, at, &self.map, load)?;
        let Pairs::Items(_, items) = &page.pairs else { return Ok(None) };
        Ok(items.binary_search_by_key(&id, |(id, _)| *id).ok().map(|at| on(page.item(at, &self.map))))
    }

    /// From this key on, or back from it.
    pub fn walk(&self, from: Option<Key>, down: bool, load: Load) -> Result<Walk<'_>, Stop> {
        let slots = &self.section().slots;
        let at = match from {
            Some(key) => slots.partition_point(|s| s.first <= key).saturating_sub(1),
            None if down => slots.len().saturating_sub(1),
            None => 0,
        };
        let mut walk = Walk { place: self, down, load, at, page: None, next: 0 };
        if slots.is_empty() {
            return Ok(walk);
        }
        let page = self.part.page(self.section, at, &self.map, load)?;
        // When it goes down, `next` is one more than where it is.
        walk.next = match from {
            Some(key) => {
                let next = page.place(key);
                next + usize::from(down && next < page.len() && page.key(next) == key)
            }
            None if down => page.len(),
            None => 0,
        };
        walk.page = Some(page);
        walk.settle()?;
        Ok(walk)
    }
}

pub(super) struct Walk<'a> {
    place: &'a Place,
    down: bool,
    load: Load,
    at: usize,
    /// `None`: it is at the end.
    page: Option<Arc<Page>>,
    next: usize,
}

impl Walk<'_> {
    /// Goes to the next page when this one is done.
    fn settle(&mut self) -> Result<(), Stop> {
        while let Some(page) = &self.page {
            if if self.down { self.next > 0 } else { self.next < page.len() } {
                return Ok(());
            }
            self.at = if self.down { self.at.wrapping_sub(1) } else { self.at + 1 };
            if self.at >= self.place.section().slots.len() {
                self.page = None;
                return Ok(());
            }
            let page = self.place.part.page(self.place.section, self.at, &self.place.map, self.load)?;
            self.next = if self.down { page.len() } else { 0 };
            self.page = Some(page);
        }
        Ok(())
    }

    pub fn key(&self) -> Option<Key> {
        self.page.as_ref().map(|page| page.key(self.next - usize::from(self.down)))
    }

    /// `None`: it is gone, or this is an index.
    pub fn item(&self) -> Option<Seen<'_>> {
        self.page.as_ref()?.item(self.next - usize::from(self.down), &self.place.map)
    }

    pub fn step(&mut self) -> Result<(), Stop> {
        self.next = if self.down { self.next - 1 } else { self.next + 1 };
        self.settle()
    }
}

/// Says that something is not there, without looking on the disk. Once in about a hundred
/// times, it does not know. Every key has some bits in one group of eight words.
struct Filter(Vec<u64>);

const GROUP: usize = 8;

impl Filter {
    /// Ten bits for each of them.
    fn new(count: u64) -> Filter {
        Filter(vec![0; GROUP * (count as usize * 10).div_ceil(GROUP * 64)])
    }

    fn bits(&self, what: u64) -> (usize, impl Iterator<Item = (usize, u64)> + use<>) {
        // The last step of SplitMix64: every bit of what comes out depends on all of them.
        let mut n = what.wrapping_add(0x9E37_79B9_7F4A_7C15);
        n = (n ^ n >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        n = (n ^ n >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        n ^= n >> 31;
        let groups = (self.0.len() / GROUP) as u128;
        let group = ((u128::from(n) * groups) >> 64) as usize * GROUP;
        let more = n.wrapping_mul(0xD6E8_FEB8_6659_FD93);
        (group, (0..6).map(move |i| more >> (i * 9) & 511).map(|bit| ((bit / 64) as usize, 1 << (bit % 64))))
    }

    fn add(&mut self, what: u64) {
        let (group, bits) = self.bits(what);
        bits.for_each(|(word, bit)| self.0[group + word] |= bit);
    }

    fn has(&self, what: u64) -> bool {
        let (group, mut bits) = self.bits(what);
        !self.0.is_empty() && bits.all(|(word, bit)| self.0[group + word] & bit != 0)
    }
}

// ----------------------------------------------------------------------
// Writing
// ----------------------------------------------------------------------

/// Writes a part, one section after the other.
pub(super) struct Maker {
    folder: PathBuf,
    number: u64,
    /// `None`: it is whole. When this stops earlier, the file goes.
    file: Option<BufWriter<File>>,
    at: u64,
    /// The end of the file, as far as it is known.
    end: Vec<u8>,
    sections: usize,
    /// The section that it is in now.
    head: Vec<u8>,
    start: u64,
    count: u64,
    pages: Vec<u8>,
    many: usize,
    first: Key,
    page: Vec<u8>,
    filter: Filter,
}

impl Maker {
    pub fn new(folder: &Path, number: u64) -> Result<Maker, String> {
        let path = path(folder, number);
        let file = File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Maker {
            folder: folder.into(),
            number,
            file: Some(BufWriter::with_capacity(1 << 20, file)),
            at: 0,
            end: Vec::new(),
            sections: 0,
            head: Vec::new(),
            start: 0,
            count: 0,
            pages: Vec::new(),
            many: 0,
            first: (0, 0),
            page: Vec::new(),
            filter: Filter(Vec::new()),
        })
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
        let done = self.file.as_mut().map_or(Ok(()), |file| file.write_all(bytes));
        done.map_err(|e| format!("{}: {e}", path(&self.folder, self.number).display()))
    }

    /// `most`: how many there can be.
    pub fn begin(&mut self, list: &str, by: Option<&[String]>, most: u64) {
        self.head.clear();
        text(&mut self.head, list);
        number(&mut self.head, by.map_or(0, |by| 1 + by.len() as u64));
        by.into_iter().flatten().for_each(|name| text(&mut self.head, name));
        (self.start, self.count, self.many) = (self.at, 0, 0);
        self.pages.clear();
        self.filter = Filter::new(most);
    }

    /// `None`: it is gone.
    pub fn item(&mut self, id: i64, item: Option<Seen>) -> Result<(), String> {
        self.key((0, id), id as u64);
        whole(&mut self.page, id);
        match item {
            None => number(&mut self.page, 0),
            Some(Seen::Raw(_, bytes, Map { width, fields: None })) => {
                number(&mut self.page, 1 + *width as u64);
                self.page.extend_from_slice(bytes);
            }
            Some(item) => {
                let item = item.item();
                number(&mut self.page, 1 + item.cells.len() as u64);
                cells(&mut self.page, &item.cells);
            }
        }
        if self.page.len() >= PAGE { self.end_page() } else { Ok(()) }
    }

    pub fn place(&mut self, key: Key) -> Result<(), String> {
        self.key(key, key.0);
        self.page.extend(key.0.to_le_bytes());
        whole(&mut self.page, key.1);
        if self.page.len() >= PAGE { self.end_page() } else { Ok(()) }
    }

    fn key(&mut self, key: Key, what: u64) {
        if self.page.is_empty() {
            self.first = key;
        }
        self.filter.add(what);
        self.count += 1;
    }

    fn end_page(&mut self) -> Result<(), String> {
        if self.page.is_empty() {
            return Ok(());
        }
        let check = check(&self.page);
        self.page.extend(check.to_le_bytes());
        let size = u32::try_from(self.page.len()).map_err(|_| "an item is too large")?;
        let page = std::mem::take(&mut self.page);
        self.write(&page)?;
        self.page = page;
        self.pages.extend(self.first.0.to_le_bytes());
        whole(&mut self.pages, self.first.1);
        number(&mut self.pages, size.into());
        self.many += 1;
        self.at += u64::from(size);
        self.page.clear();
        Ok(())
    }

    /// A section with nothing in it does not count.
    pub fn end(&mut self) -> Result<(), String> {
        self.end_page()?;
        if self.many == 0 {
            return Ok(());
        }
        self.sections += 1;
        self.end.append(&mut self.head);
        number(&mut self.end, self.count);
        number(&mut self.end, self.many as u64);
        number(&mut self.end, self.start);
        self.end.append(&mut self.pages);
        number(&mut self.end, self.filter.0.len() as u64);
        self.filter.0.iter().for_each(|word| self.end.extend(word.to_le_bytes()));
        Ok(())
    }

    /// `None`: there was nothing to write, so there is no file.
    pub fn finish(mut self, cache: &Arc<Cache>) -> Result<Option<Arc<Part>>, String> {
        if self.sections == 0 {
            return Ok(None);
        }
        let mut end = START.to_vec();
        number(&mut end, self.sections as u64);
        end.append(&mut self.end);
        let (long, check) = (end.len() as u64, check(&end));
        end.extend(long.to_le_bytes());
        end.extend(check.to_le_bytes());
        self.write(&end)?;
        self.write_out().map_err(|e| format!("{}: {e}", path(&self.folder, self.number).display()))?;
        self.file = None;
        Part::open(&self.folder, self.number, cache).map(Some)
    }

    fn write_out(&mut self) -> io::Result<()> {
        let Some(file) = &mut self.file else { return Ok(()) };
        file.flush()?;
        file.get_ref().sync_all()
    }
}

impl Drop for Maker {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            // Not what still waits: nobody needs it.
            drop(file.into_parts().0);
            let _ = remove_file(path(&self.folder, self.number));
        }
    }
}

/// Sorts the places of an index, also when there are more than fit in memory: then some of
/// them wait on the disk.
pub(super) struct Sorter<'a> {
    folder: &'a Path,
    cache: &'a Arc<Cache>,
    /// Gives the number of a new file.
    next: &'a dyn Fn() -> u64,
    most: usize,
    keys: Vec<Key>,
    count: u64,
    waits: Vec<Place>,
}

impl<'a> Sorter<'a> {
    pub fn new(folder: &'a Path, cache: &'a Arc<Cache>, next: &'a dyn Fn() -> u64, count: u64) -> Sorter<'a> {
        // So there never are very many files.
        Self::with_most(folder, cache, next, SORT.max(count as usize / 256))
    }

    /// Like `new`, with an explicit bound for memory-sensitive callers.
    #[cfg(feature = "own-azure")]
    pub fn bounded(folder: &'a Path, cache: &'a Arc<Cache>, next: &'a dyn Fn() -> u64, most: usize) -> Sorter<'a> {
        Self::with_most(folder, cache, next, most.max(1))
    }

    fn with_most(folder: &'a Path, cache: &'a Arc<Cache>, next: &'a dyn Fn() -> u64, most: usize) -> Sorter<'a> {
        Sorter { folder, cache, next, most, keys: Vec::new(), count: 0, waits: Vec::new() }
    }

    pub fn add(&mut self, key: Key) -> Result<(), String> {
        self.keys.push(key);
        self.count += 1;
        if self.keys.len() < self.most {
            return Ok(());
        }
        self.keys.sort_unstable();
        let mut maker = Maker::new(self.folder, (self.next)())?;
        maker.begin("", Some(&[]), self.keys.len() as u64);
        self.keys.drain(..).try_for_each(|key| maker.place(key))?;
        maker.end()?;
        if let Some(part) = maker.finish(self.cache)? {
            part.gone.store(true, Relaxed);
            self.waits.push(Place { part, section: 0, map: Arc::new(Map { width: 0, fields: None }) });
        }
        Ok(())
    }

    pub fn write(mut self, maker: &mut Maker, list: &str, by: &[String]) -> Result<(), String> {
        maker.begin(list, Some(by), self.count);
        self.keys.sort_unstable();
        let broken = |stop| match stop {
            Stop::Broken(text) => text,
            Stop::Waits => unreachable!("it may wait"),
        };
        let mut walks = self.waits.iter().map(|p| p.walk(None, false, Load::Once)).collect::<Result<Vec<_>, _>>().map_err(broken)?;
        let mut first: BinaryHeap<_> = walks.iter().enumerate().filter_map(|(i, w)| Some(Reverse((w.key()?, i)))).collect();
        let mut keys = self.keys.iter().copied().peekable();
        while let Some(Reverse((key, i))) = first.pop() {
            while let Some(key) = keys.next_if(|k| *k < key) {
                maker.place(key)?;
            }
            maker.place(key)?;
            walks[i].step().map_err(broken)?;
            first.extend(walks[i].key().map(|key| Reverse((key, i))));
        }
        keys.try_for_each(|key| maker.place(key))?;
        maker.end()
    }
}
