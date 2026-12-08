//! Everything that is in a Marteko database: what changed lately is in memory, and below that
//! are the parts on the disk. The newest one that knows an item is right.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::numbers::Numbers;
use super::part::{self, Key, Load, Map, Place, Stop, weight};
use super::tree::{self, Tree};
use super::view::Seen;
use crate::question::{ColumnKind, Value};

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Cell {
    Null,
    Whole(i64),
    Real(f64),
    Boolean(bool),
    Text(Box<str>),
}

impl Cell {
    /// A Decimal that is not a number is null, as in the other databases.
    pub fn of(value: &Value) -> Cell {
        match value {
            Value::Whole(n) => Cell::Whole(*n),
            Value::Real(n) if !n.is_nan() => Cell::Real(*n),
            Value::Boolean(b) => Cell::Boolean(*b),
            Value::Text(text) => Cell::Text((&**text).into()),
            Value::Null | Value::Real(_) => Cell::Null,
        }
    }
}

/// One item of a list. It never changes: an update puts another one in its place.
#[derive(Debug, PartialEq)]
pub(super) struct Item {
    pub id: i64,
    pub cells: Box<[Cell]>,
}

/// A field, as it is stored.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Field {
    pub name: String,
    pub kind: ColumnKind,
    pub optional: bool,
    /// The program does not have it any more. What was stored stays.
    pub gone: bool,
}

/// What a list looks like. A list that is gone from the program stays too.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Shape {
    pub name: String,
    pub fields: Vec<Field>,
}

/// A change. Doing some of them again, in the same order, gives the same.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Change {
    /// From here on, the lists look like this.
    Shapes(Vec<Shape>),
    /// A new item, or another one in its place.
    Put(usize, Arc<Item>),
    Remove(usize, i64),
    /// No new item gets this id, or a lower one.
    Used(usize, i64),
    LogIn(Box<str>, Login),
    LogOut(Box<str>),
    /// Everyone who was logged in until then or earlier.
    CleanLogins(i64),
    /// Who wrote what follows: no two of these are the same. It changes nothing.
    Mark([u8; 16]),
    /// This log is done. The next changes are in the one with this name.
    End(Box<str>),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Login {
    pub list: Box<str>,
    pub user: i64,
    pub until: i64,
}

/// What memory knows about an item. `None`: it is gone, and a part can still have it.
pub(super) type Entry = Option<Arc<Item>>;

/// The changes of a list that are not in a part yet.
#[derive(Clone, Default)]
pub(super) struct Fresh {
    pub items: Tree<i64, Entry>,
    /// For every search: the number of what is searched, and the id. Two kinds can have the
    /// same number, so whoever uses this still looks at the items.
    pub indexes: Vec<Tree<Key, ()>>,
}

/// What one part has of a list.
#[derive(Clone)]
pub(super) struct Layer {
    pub items: Place,
    /// Where to find them by some fields. `None`: it has nothing to find.
    pub indexes: Vec<(Vec<String>, Option<Place>)>,
    /// For every search of the list: which one of these.
    by: Vec<Option<usize>>,
}

impl Layer {
    pub fn new(items: Place, indexes: Vec<(Vec<String>, Option<Place>)>) -> Layer {
        Layer { items, indexes, by: Vec::new() }
    }

    fn search_by(&mut self, searches: &[Search]) {
        self.by = searches.iter().map(|s| self.indexes.iter().position(|(names, _)| *names == s.names)).collect();
    }
}

/// Some fields that the program searches by.
#[derive(Clone, Debug)]
pub(super) struct Search {
    pub names: Vec<String>,
    pub fields: Vec<usize>,
}

/// A copy of it costs almost nothing, and stays as it is.
#[derive(Clone, Default)]
pub(super) struct List {
    pub shape: Arc<Shape>,
    pub last: i64,
    pub searches: Arc<Vec<Search>>,
    pub numbers: Numbers,
    pub fresh: Fresh,
    /// On its way to a part.
    pub frozen: Option<Arc<Fresh>>,
    /// The newest first.
    pub layers: Arc<Vec<Layer>>,
}

#[derive(Clone)]
pub(super) struct State {
    pub lists: Vec<List>,
    pub logins: Tree<Box<str>, Login>,
    /// Another one when the lists look different. So a plan that has this number is right.
    pub number: u64,
    /// Another one after every unit that is stored, so what someone saw is still the same.
    /// Always 0 in the cloud: another server can change it too.
    pub version: u64,
    /// About how many bytes of memory what is fresh needs.
    pub weight: usize,
    /// What the program searches by, in every list.
    searches: Vec<(String, Vec<Vec<String>>)>,
    pub numbers: Numbers,
}

impl Default for State {
    fn default() -> State {
        State::with(Numbers::default())
    }
}

fn next_number() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Relaxed)
}

/// What was there before a change.
pub(super) enum Before {
    /// What memory knew about it, and the last id of the list.
    Item(usize, i64, Option<Entry>, i64),
    Login(Box<str>, Option<Login>),
}

impl State {
    pub fn with(numbers: Numbers) -> State {
        State { lists: Vec::new(), logins: Tree::default(), number: next_number(), version: 0, weight: 0, searches: Vec::new(), numbers }
    }

    /// Makes one change. `before` gets what is needed to undo it.
    pub fn change(&mut self, change: &Change, mut before: Option<&mut Vec<Before>>) {
        let mut remember = |b: Before| {
            if let Some(before) = &mut before {
                before.push(b);
            }
        };
        match change {
            Change::Shapes(shapes) => self.adopt(shapes),
            Change::Put(list, item) => {
                let last = self.lists[*list].last;
                let old = self.set(*list, item.id, Some(Some(item.clone())));
                self.lists[*list].last = last.max(item.id);
                remember(Before::Item(*list, item.id, old, last));
            }
            Change::Remove(list, id) => {
                let found = &self.lists[*list];
                let (last, older) = (found.last, found.has_older());
                let old = self.set(*list, *id, older.then_some(None));
                remember(Before::Item(*list, *id, old, last));
            }
            Change::Used(list, id) => self.lists[*list].last = self.lists[*list].last.max(*id),
            Change::LogIn(token, login) => {
                let old = self.logins.insert(token.clone(), login.clone());
                remember(Before::Login(token.clone(), old));
            }
            Change::LogOut(token) => {
                let old = self.logins.remove(token);
                remember(Before::Login(token.clone(), old));
            }
            Change::CleanLogins(until) => {
                let done = self.logins.walk(None, false).filter(|(_, login)| login.until <= *until);
                for token in done.map(|(token, _)| token.clone()).collect::<Vec<_>>() {
                    let old = self.logins.remove(&token);
                    remember(Before::Login(token, old));
                }
            }
            Change::Mark(_) | Change::End(_) => {}
        }
    }

    /// Makes a change that was stored. `None`: it does not fit what is here.
    pub fn repeat(&mut self, change: &Change) -> Option<()> {
        match change {
            Change::Put(list, item) if self.lists.get(*list)?.shape.fields.len() != item.cells.len() => return None,
            Change::Remove(list, _) | Change::Used(list, _) if *list >= self.lists.len() => return None,
            _ => self.change(change, None),
        }
        Some(())
    }

    pub fn undo(&mut self, before: Before) {
        match before {
            Before::Item(list, id, old, last) => {
                self.set(list, id, old);
                self.lists[list].last = last;
            }
            Before::Login(token, Some(old)) => drop(self.logins.insert(token, old)),
            Before::Login(token, None) => drop(self.logins.remove(&token)),
        }
    }

    /// What memory knows about an item from now on. Gives what it knew.
    fn set(&mut self, list: usize, id: i64, new: Option<Entry>) -> Option<Entry> {
        let heavy = |entry: &Option<Entry>| entry.as_ref().map_or(0, |e| 64 + e.as_ref().map_or(0, |item| weight(item)));
        self.weight += heavy(&new);
        let old = self.lists[list].set(id, new);
        self.weight = self.weight.saturating_sub(heavy(&old));
        old
    }

    pub fn shapes(&self) -> Vec<Shape> {
        self.lists.iter().map(|l| (*l.shape).clone()).collect()
    }

    /// Makes everything that is there fit these shapes: fields move, and a field that an item
    /// does not have gets an empty value.
    fn adopt(&mut self, shapes: &[Shape]) {
        if self.lists.iter().map(|l| &*l.shape).eq(shapes) {
            return;
        }
        let mut old = std::mem::take(&mut self.lists);
        for shape in shapes {
            let mut list = match old.iter().position(|l| l.shape.name == shape.name) {
                Some(at) => old.swap_remove(at),
                None => List { numbers: self.numbers, ..List::default() },
            };
            if list.shape.fields != shape.fields {
                list.adopt(shape);
            }
            list.shape = Arc::new(shape.clone());
            self.lists.push(list);
        }
        self.number = next_number();
        self.make_indexes();
    }

    /// From now on, it can search by what these need. Not yet in the parts that have no such
    /// index: see [`List::missing`].
    pub fn search_by(&mut self, searches: Vec<(String, Vec<Vec<String>>)>) {
        self.searches = searches;
        self.number = next_number();
        self.make_indexes();
    }

    /// The same as this one.
    #[cfg(feature = "own-azure")]
    pub fn search_as(&mut self, other: &State) {
        self.searches = other.searches.clone();
        self.number = next_number();
        self.make_indexes();
    }

    fn make_indexes(&mut self) {
        for list in &mut self.lists {
            let searches = self.searches.iter().find(|(name, _)| list.shape.name == *name).map_or(&[][..], |(_, s)| s);
            let search = |names: &Vec<String>| Search {
                names: names.clone(),
                fields: names.iter().filter_map(|n| list.shape.position(n)).collect(),
            };
            list.search_by(searches.iter().map(search).collect());
        }
    }

    /// What is fresh goes to a part now. It stays where everyone finds it.
    pub fn freeze(&mut self) {
        for list in &mut self.lists {
            let next = Fresh { items: Tree::default(), indexes: vec![Tree::default(); list.searches.len()] };
            let fresh = std::mem::replace(&mut list.fresh, next);
            list.frozen = (!fresh.items.is_empty()).then(|| Arc::new(fresh));
        }
        self.weight = 0;
    }
}

impl Shape {
    pub fn position(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.name == name)
    }
}

/// What an item gets that has no value for a field.
pub(super) fn empty(kind: ColumnKind) -> Option<Cell> {
    Some(match kind {
        ColumnKind::Whole => Cell::Whole(0),
        ColumnKind::Decimal => Cell::Real(0.0),
        ColumnKind::Boolean => Cell::Boolean(false),
        // No password fits an empty one.
        ColumnKind::Text | ColumnKind::Password => Cell::Text("".into()),
        ColumnKind::List => Cell::Text("[]".into()),
        ColumnKind::Type => return None,
    })
}

impl Field {
    /// The cell for something that has no value for this field.
    pub fn blank(&self) -> Cell {
        if self.optional { Cell::Null } else { empty(self.kind).unwrap_or(Cell::Null) }
    }
}

/// Where someone looks for something: in memory, or in a part.
enum Source<'a> {
    Items(Option<&'a (i64, Entry)>, tree::Walk<'a, i64, Entry>),
    Index(Option<&'a (Key, ())>, tree::Walk<'a, Key, ()>),
    Part(part::Walk<'a>),
}

impl<'a> Source<'a> {
    fn items(tree: &'a Tree<i64, Entry>, from: Option<&i64>, down: bool) -> Source<'a> {
        let mut walk = tree.walk(from, down);
        Source::Items(walk.next(), walk)
    }

    fn index(tree: &'a Tree<Key, ()>, from: &Key, down: bool) -> Source<'a> {
        let mut walk = tree.walk(Some(from), down);
        Source::Index(walk.next(), walk)
    }

    fn key(&self) -> Option<Key> {
        match self {
            Source::Items(now, _) => now.map(|(id, _)| (0, *id)),
            Source::Index(now, _) => now.map(|(key, ())| *key),
            Source::Part(walk) => walk.key(),
        }
    }

    fn item(&self) -> Option<Seen<'_>> {
        match self {
            Source::Items(now, _) => now.and_then(|(_, entry)| entry.as_ref()).map(Seen::Item),
            Source::Index(..) => None,
            Source::Part(walk) => walk.item(),
        }
    }

    fn step(&mut self) -> Result<(), Stop> {
        match self {
            Source::Items(now, walk) => *now = walk.next(),
            Source::Index(now, walk) => *now = walk.next(),
            Source::Part(walk) => walk.step()?,
        }
        Ok(())
    }
}

/// Walks through all of them at once, in order. The newest is first, and with the same key it
/// is the one that counts.
struct Together<'a> {
    sources: Vec<Source<'a>>,
    down: bool,
}

impl Together<'_> {
    fn first(&self) -> Option<(Key, &Source<'_>)> {
        let mut best: Option<(Key, &Source)> = None;
        for source in &self.sources {
            let Some(key) = source.key() else { continue };
            if best.is_none_or(|(b, _)| if self.down { key > b } else { key < b }) {
                best = Some((key, source));
            }
        }
        best
    }

    fn pass(&mut self, key: Key) -> Result<(), Stop> {
        self.sources.iter_mut().filter(|s| s.key() == Some(key)).try_for_each(Source::step)
    }
}

/// Gives everything in these parts, in order. An entry that is gone comes too.
pub(super) fn merge(places: &[&Place], load: Load, mut on: impl FnMut(i64, Option<Seen<'_>>) -> Result<(), Stop>) -> Result<(), Stop> {
    let sources = places.iter().map(|p| Ok(Source::Part(p.walk(None, false, load)?))).collect::<Result<_, Stop>>()?;
    let mut all = Together { sources, down: false };
    while let Some((key, source)) = all.first() {
        on(key.1, source.item())?;
        all.pass(key)?;
    }
    Ok(())
}

impl List {
    /// Can something that is removed still be in a part?
    fn has_older(&self) -> bool {
        self.frozen.is_some() || !self.layers.is_empty()
    }

    fn set(&mut self, id: i64, new: Option<Entry>) -> Option<Entry> {
        let item = |entry: &Option<Entry>| entry.clone().flatten();
        let after = item(&new);
        let old = match new {
            Some(entry) => self.fresh.items.insert(id, entry),
            None => self.fresh.items.remove(&id),
        };
        let before = item(&old);
        for (index, search) in self.fresh.indexes.iter_mut().zip(&*self.searches) {
            let number = |item: &Arc<Item>| search.number(self.numbers, Seen::Item(item));
            let (before, after) = (before.as_ref().map(number), after.as_ref().map(number));
            if before != after {
                before.map(|n| index.remove(&(n, id)));
                after.map(|n| index.insert((n, id), ()));
            }
        }
        old
    }

    fn adopt(&mut self, shape: &Shape) {
        let from: Vec<Option<(usize, bool)>> = shape.fields.iter()
            .map(|f| self.shape.position(&f.name).map(|at| (at, self.shape.fields[at].optional)))
            .collect();
        // What is there when nothing was: that can only change for a field that was optional.
        let none = |field: &Field, old: Cell, optional: bool| if optional && old == Cell::Null { field.blank() } else { old };
        let mut fresh = Tree::default();
        for (id, entry) in self.fresh.items.walk(None, false) {
            let item = |item: &Arc<Item>| {
                let cells = shape.fields.iter().zip(&from).map(|(field, from)| match from {
                    Some((at, optional)) => none(field, item.cells[*at].clone(), *optional),
                    None => field.blank(),
                });
                Arc::new(Item { id: *id, cells: cells.collect() })
            };
            fresh.insert(*id, entry.as_ref().map(item));
        }
        self.fresh.items = fresh;
        for layer in Arc::make_mut(&mut self.layers) {
            let map = &layer.items.map;
            let old = |at: usize| map.fields.as_ref().map_or((Some(at), Cell::Null), |fields| fields[at].clone());
            let fields = shape.fields.iter().zip(&from).map(|(field, from)| match from {
                Some((at, optional)) => {
                    let (place, value) = old(*at);
                    (place, none(field, value, *optional))
                }
                None => (None, field.blank()),
            });
            let fields: Vec<_> = fields.collect();
            // An index is wrong when something else is there now for what had no value.
            layer.indexes.retain(|(names, _)| names.iter().all(|name| {
                let (before, after) = (self.shape.position(name), shape.position(name));
                before.zip(after).is_some_and(|(before, after)| old(before).1 == fields[after].1)
            }));
            layer.items.map = Arc::new(Map { width: map.width, fields: Some(fields) });
            layer.items.part.forget();
        }
    }

    fn search_by(&mut self, searches: Vec<Search>) {
        self.fresh.indexes = searches.iter().map(|search| {
            let mut index = Tree::default();
            for (id, entry) in self.fresh.items.walk(None, false) {
                entry.as_ref().map(|item| index.insert((search.number(self.numbers, Seen::Item(item)), *id), ()));
            }
            index
        }).collect();
        Arc::make_mut(&mut self.layers).iter_mut().for_each(|layer| layer.search_by(&searches));
        self.searches = Arc::new(searches);
    }

    /// The layers that cannot search by something yet, and what that is.
    pub fn missing(&self) -> Vec<(usize, Vec<Search>)> {
        let missing = |layer: &Layer| layer.by.iter().zip(&*self.searches).filter(|(by, _)| by.is_none()).map(|(_, s)| s.clone()).collect();
        self.layers.iter().map(missing).enumerate().filter(|(_, m): &(_, Vec<_>)| !m.is_empty()).collect()
    }

    pub fn set_layers(&mut self, mut layers: Vec<Layer>) {
        layers.iter_mut().for_each(|layer| layer.search_by(&self.searches));
        self.layers = Arc::new(layers);
    }

    fn memory(&self) -> impl Iterator<Item = &Fresh> {
        [Some(&self.fresh), self.frozen.as_deref()].into_iter().flatten()
    }

    /// Calls `on` with the item that has this id, when it is there.
    pub fn with(&self, id: i64, load: Load, on: &mut dyn FnMut(Seen)) -> Result<(), Stop> {
        if let Some(entry) = self.memory().find_map(|fresh| fresh.items.get(&id)) {
            entry.iter().map(Seen::Item).for_each(on);
            return Ok(());
        }
        for layer in &*self.layers {
            if layer.items.with(id, load, |item| item.into_iter().for_each(&mut *on))?.is_some() {
                break;
            }
        }
        Ok(())
    }

    /// Calls `on` with every item, in the order of their ids, until it gives `false`.
    pub fn walk(&self, down: bool, load: Load, on: &mut dyn FnMut(Seen) -> bool) -> Result<(), Stop> {
        self.walk_from(None, down, load, on)
    }

    /// The same, from this id on.
    pub fn walk_from(&self, from: Option<i64>, down: bool, load: Load, on: &mut dyn FnMut(Seen) -> bool) -> Result<(), Stop> {
        if !self.has_older() {
            let _ = self.fresh.items.walk(from.as_ref(), down).filter_map(|(_, entry)| entry.as_ref()).map(Seen::Item).all(on);
            return Ok(());
        }
        let mut sources: Vec<Source> = self.memory().map(|fresh| Source::items(&fresh.items, from.as_ref(), down)).collect();
        for layer in &*self.layers {
            sources.push(Source::Part(layer.items.walk(from.map(|id| (0, id)), down, load)?));
        }
        let mut all = Together { sources, down };
        while let Some((key, source)) = all.first() {
            if source.item().is_some_and(|item| !on(item)) {
                break;
            }
            all.pass(key)?;
        }
        Ok(())
    }

    /// The same for the items that can have this number. Not all of them have it.
    pub fn search(&self, search: usize, number: u64, down: bool, load: Load, on: &mut dyn FnMut(Seen) -> bool) -> Result<(), Stop> {
        let from = (number, if down { i64::MAX } else { i64::MIN });
        if !self.has_older() {
            let found = self.fresh.indexes[search].walk(Some(&from), down).take_while(|((n, _), ())| *n == number);
            let _ = found.filter_map(|((_, id), ())| self.fresh.items.get(id)?.as_ref()).map(Seen::Item).all(on);
            return Ok(());
        }
        let mut sources: Vec<Source> = self.memory().map(|fresh| Source::index(&fresh.indexes[search], &from, down)).collect();
        for layer in &*self.layers {
            let at = layer.by[search].expect("every part has an index for it");
            if let Some(place) = layer.indexes[at].1.as_ref().filter(|place| place.can_have(number)) {
                sources.push(Source::Part(place.walk(Some(from), down, load)?));
            }
        }
        let mut all = Together { sources, down };
        while let Some((key, _)) = all.first().filter(|(key, _)| key.0 == number) {
            let mut go_on = true;
            self.with(key.1, load, &mut |item| go_on = on(item))?;
            if !go_on {
                break;
            }
            all.pass(key)?;
        }
        Ok(())
    }
}
