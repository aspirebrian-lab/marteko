//! MartekoDB: `database ShopData = marteko`.
//!
//! Every change goes to memory, and to the end of a log (`file.rs`), which is read when the
//! program starts. When there are many changes, they go together to a part on the disk
//! (`part.rs`). What is used often stays in memory, so most questions never leave the program.
//!
//! Units that change something go one after the other, from the first time that they use the
//! database. What they change waits until they are done, or until they ask something. So
//! others can read almost all the time, and never see half a unit. Waiting for the log comes
//! after that, with everyone together.
//!
//! In the cloud (`cloud.rs`) that takes longer, and another server can be first. So there is a
//! second [`State`] for the units, and the one that others see only has what is stored. Both
//! have the same items, so that costs little memory. There, everything is in memory.

use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::transmute;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use crate::database::{ALONE_AFTER, MAX_TRIES};
use crate::link::{Done, Trouble};
use crate::question::{Question, Table, Value, What};
use query::{Look, Query};

pub mod backup;
#[cfg(test)]
mod backup_tests;
#[cfg(feature = "own-azure")]
mod blob;
#[cfg(feature = "own-azure")]
mod cloud;
#[cfg(all(test, feature = "own-azure"))]
mod cloud_tests;
#[cfg(all(test, feature = "own-azure"))]
pub(crate) mod fake_azure;
pub mod door;
#[cfg(feature = "own-server")]
mod entra;
#[cfg(feature = "own-far")]
pub(crate) mod far;
mod file;
#[cfg(feature = "own-server")]
pub mod host;
#[cfg(all(test, feature = "own-far", feature = "own-server"))]
pub(crate) mod host_tests;
mod memory;
mod matches;
mod numbers;
mod part;
#[cfg(feature = "own-server")]
mod people;
mod plan;
pub mod query;
mod record;
mod state;
mod tree;
#[cfg(feature = "own-server")]
mod users;
mod view;
#[cfg_attr(not(all(feature = "own-far", feature = "own-server")), allow(dead_code))]
pub mod wire;
#[cfg(test)]
mod part_tests;
#[cfg(test)]
mod tests;

#[cfg(all(test, feature = "screen"))]
pub(crate) fn is_free(folder: &Path) -> bool {
    file::is_free(folder) == Ok(true)
}

pub use plan::Row;
use part::{Load, Stop};
use plan::Plan;
use state::{Before, Cell, Change, Field, Item, List, Login, Shape, State};
use view::{Seen, View};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn look<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) struct Store {
    /// What everyone sees.
    state: RwLock<State>,
    /// Whoever changes something has this. In the cloud, there is a newer state in it.
    turn: Mutex<Option<State>>,
    log: Log,
}

enum Log {
    File(Box<file::Log>),
    #[cfg(feature = "own-azure")]
    Cloud(Arc<cloud::Log>),
}

/// A store that is open, and a unit in it. The program puts the first items in the new lists,
/// and then ends the unit: so a list and its first items are stored together.
pub(crate) struct Opened {
    pub store: Arc<Store>,
    pub unit: Connection,
    /// Which of the lists are new.
    pub new: Vec<usize>,
}

impl Store {
    /// Opens the database in this folder, or makes it. `memory`: at most this many megabytes.
    pub fn open(folder: &Path, tables: &[Table], memory: Option<usize>) -> Result<Opened, String> {
        let opened = Store::open_with(folder, tables, file::Limits::of_this_computer(memory))?;
        file::start(&opened.store)?;
        Ok(opened)
    }

    fn open_with(folder: &Path, tables: &[Table], limits: file::Limits) -> Result<Opened, String> {
        Store::open_looks(folder, &Look::all(tables), false, limits)
    }

    fn open_looks(folder: &Path, looks: &[Look], shared: bool, limits: file::Limits) -> Result<Opened, String> {
        let (log, state) = file::Log::open(folder, limits)?;
        #[cfg(feature = "own-azure")]
        return Store::start(state, looks, shared, Log::File(Box::new(log)), None);
        #[cfg(not(feature = "own-azure"))]
        Store::start(state, looks, shared, Log::File(Box::new(log)))
    }

    /// Opens the database at this address in Azure, or makes it. `name`: the folder in there.
    #[cfg(feature = "own-azure")]
    pub fn open_azure(address: &str, name: &str, tables: &[Table], memory: Option<usize>) -> Done<Opened> {
        Store::open_azure_with(address, name, &Look::all(tables), false, memory, cloud::LIMITS)
    }

    #[cfg(feature = "own-azure")]
    fn open_azure_with(address: &str, name: &str, looks: &[Look], shared: bool, memory: Option<usize>, limits: cloud::Limits) -> Done<Opened> {
        let log = cloud::Log::new();
        let local = cloud::Local::new(memory).map_err(|text| Trouble { text, again: false, waited: false })?;
        let (talker, state) = cloud::Talker::open(blob::Container::new(address, name)?, log.clone(), local.clone(), limits)
            .map_err(|no| crate::link::Trouble { again: !matches!(no, blob::No::Never(_)), text: no.text(), waited: false })?;
        let opened = Store::start(state, looks, shared, Log::Cloud(log), Some(&local))?;
        let store = Arc::downgrade(&opened.store);
        std::thread::Builder::new().name("marteko data".into()).spawn(move || talker.run(&store)).map_err(|e| e.to_string())?;
        Ok(opened)
    }

    /// `shared`: other programs use it too, and they can have more lists and fields.
    fn start(
        mut state: State,
        looks: &[Look],
        shared: bool,
        log: Log,
        #[cfg(feature = "own-azure")] local: Option<&cloud::Local>,
    ) -> Result<Opened, String> {
        let (shapes, new) = fit(&state, looks, shared)?;
        let shapes = (shapes != state.shapes()).then_some(Change::Shapes(shapes));
        if let Some(shapes) = &shapes {
            state.change(shapes, None);
        }
        let mut searches: Vec<_> = looks.iter().map(|l| (l.shape.name.clone(), l.searches.clone())).collect();
        if shared {
            known_searches(&state, &mut searches)?;
        }
        state.search_by(searches);
        #[cfg(feature = "own-azure")]
        if let Some(local) = local {
            local.complete(&mut state)?;
        }
        #[cfg_attr(not(feature = "own-azure"), allow(irrefutable_let_patterns))]
        if let Log::File(log) = &log {
            log.complete(&mut state, shapes.is_some())?;
        }
        let newest = match log {
            Log::File(_) => None,
            #[cfg(feature = "own-azure")]
            Log::Cloud(_) => Some(state.clone()),
        };
        let store = Arc::new(Store { state: RwLock::new(state), turn: Mutex::new(newest), log });
        let mut unit = Connection::new(&store);
        unit.begin(false).map_err(|e| e.text)?;
        unit.first = shapes;
        Ok(Opened { store, unit, new })
    }

    fn file(&self) -> Option<&file::Log> {
        match &self.log {
            Log::File(log) => Some(log),
            #[cfg(feature = "own-azure")]
            Log::Cloud(_) => None,
        }
    }
}

#[cfg(feature = "own-azure")]
impl Drop for Store {
    fn drop(&mut self) {
        if let Log::Cloud(log) = &self.log {
            log.stop();
        }
    }
}

/// What all programs together search by, for a store that more of them use: a list, and fields
/// with a comma in between.
const KNOWN: &str = "marteko:searches";

fn known_searches(state: &State, searches: &mut Vec<(String, Vec<Vec<String>>)>) -> Result<(), String> {
    let Some(known) = state.lists.iter().find(|l| l.shape.name == KNOWN) else { return Ok(()) };
    known.walk(false, Load::Room, &mut |item| {
        if let (View::Text(list), View::Text(fields)) = (item.view(0), item.view(1)) {
            let fields: Vec<String> = fields.split(',').map(String::from).collect();
            let at = searches.iter().position(|(l, _)| l == list).unwrap_or_else(|| {
                searches.push((list.into(), Vec::new()));
                searches.len() - 1
            });
            if !searches[at].1.contains(&fields) {
                searches[at].1.push(fields);
            }
        }
        true
    }).map_err(text)
}

/// Is there an item like this?
fn any(list: &List, like: &dyn Fn(Seen) -> bool) -> Result<bool, String> {
    let mut any = false;
    let done = list.walk(false, Load::Room, &mut |item| {
        any = like(item);
        !any
    });
    done.map(|()| any).map_err(text)
}

/// For someone who can wait.
fn text(stop: Stop) -> String {
    match stop {
        Stop::Broken(text) => text,
        Stop::Waits => unreachable!("it may wait for the disk"),
    }
}

/// What the lists will look like, and which ones are new. Nothing that was stored goes: a
/// field or a list that the program does not have any more stays.
fn fit(state: &State, looks: &[Look], shared: bool) -> Result<(Vec<Shape>, Vec<usize>), String> {
    let (mut shapes, mut new) = (Vec::new(), Vec::new());
    for (number, look) in looks.iter().enumerate() {
        let (list, mut fields) = (&look.shape.name, look.shape.fields.clone());
        let Some(old) = state.lists.iter().find(|l| l.shape.name == *list) else {
            new.push(number);
            shapes.push(look.shape.clone());
            continue;
        };
        let some = any(old, &|_| true)?;
        for field in &fields {
            let (name, before) = (&field.name, old.shape.position(&field.name));
            if some && before.is_some_and(|at| old.shape.fields[at].kind != field.kind) {
                return Err(format!("`{name}` in `{list}` was stored as another type; give the field a new name, or remove the folder to start again"));
            }
            if field.optional || state::empty(field.kind).is_some() {
                continue;
            }
            if some && before.is_none() {
                return Err(format!("`{name}` is new, and what is in `{list}` already has no value for it; make it `optional`"));
            }
            if let Some(at) = before
                && any(old, &|item| matches!(item.view(at), View::Null))?
            {
                return Err(format!("`{name}` is not optional any more, and something in `{list}` has no value for it"));
            }
        }
        let others = old.shape.fields.iter().filter(|f| look.shape.position(&f.name).is_none());
        if shared {
            // They stay in their places, so it does not matter which program starts last.
            let empty = |f: &Field| Field { optional: f.optional || state::empty(f.kind).is_none(), ..f.clone() };
            let same = |f: &Field| look.shape.position(&f.name).map_or_else(|| empty(f), |at| look.shape.fields[at].clone());
            let more = fields.iter().filter(|f| old.shape.position(&f.name).is_none()).cloned();
            fields = old.shape.fields.iter().map(same).chain(more).collect();
        } else {
            // New items have no value for these.
            fields.extend(others.map(|f| Field { optional: true, gone: true, ..f.clone() }));
        }
        shapes.push(Shape { name: list.clone(), fields });
    }
    let others = state.lists.iter().filter(|l| looks.iter().all(|k| k.shape.name != l.shape.name));
    shapes.extend(others.map(|l| (*l.shape).clone()));
    if shared {
        shapes.sort_by_key(|shape| state.lists.iter().position(|l| l.shape.name == shape.name).unwrap_or(usize::MAX));
    }
    Ok((shapes, new))
}

thread_local! {
    /// How to answer every question, by the number of a state and its place in the program.
    static PLANS: RefCell<HashMap<(u64, usize), Rc<Plan>>> = RefCell::default();
}

fn plan(state: &State, q: &'static Question) -> Rc<Plan> {
    let key = (state.number, std::ptr::from_ref(q) as usize);
    let new = || Rc::new(Plan::new(state, &Query::from(q)).expect("the lists fit the program"));
    PLANS.with_borrow_mut(|plans| plans.entry(key).or_insert_with(new).clone())
}

/// Something that a unit holds.
struct Held<T>(T);

// SAFETY: a unit stays on its thread. Only a connection without a unit goes to another one,
// and that holds nothing.
unsafe impl<T> Send for Held<T> {}

/// The changes of a unit.
#[derive(Default)]
struct Work {
    changes: Vec<Change>,
    /// For every change that is made in memory already: how many `before` there were.
    made: Vec<usize>,
    before: Vec<Before>,
    /// How many changes there were when each of the units inside this one started.
    saves: Vec<usize>,
    /// The last id of the lists that got something new.
    last: Vec<(usize, i64)>,
}

pub(crate) struct Connection {
    /// Nobody can read now: some changes are made, and can still be undone. This one and
    /// the next are gone before `store` is.
    state: Option<Held<RwLockWriteGuard<'static, State>>>,
    turn: Option<Held<MutexGuard<'static, Option<State>>>>,
    /// No other server can change anything.
    #[cfg(feature = "own-azure")]
    alone: Option<cloud::Alone>,
    work: Work,
    /// Made already, and it comes first in the record.
    first: Option<Change>,
    store: Arc<Store>,
}

impl Connection {
    pub fn new(store: &Arc<Store>) -> Connection {
        Connection {
            state: None,
            turn: None,
            #[cfg(feature = "own-azure")]
            alone: None,
            work: Work::default(),
            first: None,
            store: store.clone(),
        }
    }

    fn with_state<T>(&self, work: impl FnOnce(&State) -> T) -> T {
        if let Some(newest) = self.turn.as_ref().and_then(|turn| turn.0.as_ref()) {
            return work(newest);
        }
        match &self.state {
            Some(state) => work(&state.0),
            None => work(&look(&self.store.state)),
        }
    }

    /// In a unit nobody else changes how the lists look, so this stays right until its end.
    fn plan(&self, q: &'static Question) -> Rc<Plan> {
        self.with_state(|state| plan(state, q))
    }

    /// Makes what was waiting in memory. `forever`: nobody is going to undo it.
    fn make(&mut self, forever: bool) {
        let work = &mut self.work;
        if work.made.len() == work.changes.len() {
            return;
        }
        let store = &self.store;
        let newest = self.turn.as_mut().and_then(|turn| turn.0.as_mut());
        let state = newest.unwrap_or_else(|| {
            &mut self.state.get_or_insert_with(|| {
                let guard = store.state.write().unwrap_or_else(PoisonError::into_inner);
                // SAFETY: this only changes how long it may live. The store lives as long as
                // we do, and the guard is dropped first.
                Held(unsafe { transmute::<RwLockWriteGuard<'_, State>, RwLockWriteGuard<'static, State>>(guard) })
            }).0
        });
        for change in &work.changes[work.made.len()..] {
            if forever {
                state.change(change, None);
            } else {
                work.made.push(work.before.len());
                state.change(change, Some(&mut work.before));
            }
        }
    }

    pub fn begin(&mut self, _alone: bool) -> Done<()> {
        match &self.store.log {
            Log::File(log) => log.ready().map_err(not_stored)?,
            #[cfg(feature = "own-azure")]
            Log::Cloud(log) => {
                log.ready().map_err(not_stored)?;
                if _alone {
                    self.alone = Some(log.alone()?);
                }
            }
        }
        let guard = lock(&self.store.turn);
        // SAFETY: as in `make`.
        self.turn = Some(Held(unsafe { transmute::<MutexGuard<'_, Option<State>>, MutexGuard<'static, Option<State>>>(guard) }));
        Ok(())
    }

    pub fn commit(&mut self) -> Done<()> {
        if self.work.changes.is_empty() && self.first.is_none() {
            #[cfg(feature = "own-azure")]
            if let (Log::Cloud(log), true) = (&self.store.log, self.turn.is_some()) {
                let wait = log.add(Vec::new(), Vec::new(), Vec::new(), false);
                self.rollback()?;
                return wait.map_or(Ok(()), cloud::Wait::wait);
            }
            return self.rollback();
        }
        let mut bytes = Vec::with_capacity(256);
        let fits = record::write(&mut bytes, self.first.iter().chain(&self.work.changes)).is_some();
        #[cfg(feature = "own-azure")]
        let fits = fits && !(matches!(self.store.log, Log::Cloud(_)) && cloud::Log::too_much(&bytes));
        if !fits {
            self.rollback()?;
            return Err("this is too much to store at once".to_string().into());
        }
        let _first = self.first.take().is_some();
        self.make(matches!(self.store.log, Log::File(_)));
        match &self.store.log {
            Log::File(log) => {
                if let Some(state) = &mut self.state {
                    state.0.version += 1;
                }
                log.weigh(self.with_state(|state| state.weight));
                self.state = None;
                let end = log.add(&bytes);
                self.turn = None;
                self.work = Work::default();
                log.store(end).map_err(|e| not_stored(e).into())
            }
            #[cfg(feature = "own-azure")]
            Log::Cloud(log) => {
                let work = std::mem::take(&mut self.work);
                let wait = log.add(bytes, work.changes, work.before, _first);
                self.turn = None;
                let done = wait.map_or(Ok(()), cloud::Wait::wait);
                self.alone = None;
                done
            }
        }
    }

    pub fn rollback(&mut self) -> Done<()> {
        self.back_to(0);
        self.work = Work::default();
        (self.state, self.turn) = (None, None);
        #[cfg(feature = "own-azure")]
        {
            self.alone = None;
        }
        Ok(())
    }

    /// Undoes every change after the first ones.
    fn back_to(&mut self, count: usize) {
        let work = &mut self.work;
        let newest = self.turn.as_mut().and_then(|turn| turn.0.as_mut());
        let state = newest.or_else(|| self.state.as_mut().map(|state| &mut *state.0));
        if let (Some(state), Some(&from)) = (state, work.made.get(count)) {
            work.before.drain(from..).rev().for_each(|b| state.undo(b));
            work.made.truncate(count);
        }
        work.changes.truncate(count);
        work.last.clear();
    }

    pub fn save(&mut self, _depth: usize) -> Done<()> {
        self.work.saves.push(self.work.changes.len());
        Ok(())
    }

    pub fn release(&mut self, _depth: usize) -> Done<()> {
        self.work.saves.pop();
        Ok(())
    }

    pub fn undo(&mut self, _depth: usize) -> Done<()> {
        if let Some(count) = self.work.saves.pop() {
            self.back_to(count);
        }
        Ok(())
    }

    pub fn finish(&mut self) -> Done<()> {
        Ok(())
    }

    #[cfg(feature = "far")]
    pub fn begin_setup(&mut self) -> Done<()> {
        self.begin(true)
    }

    /// It is never lost: it is in this program.
    #[cfg(feature = "far")]
    pub fn is_good(&self) -> bool {
        true
    }

    #[cfg(feature = "far")]
    pub fn is_open(&self) -> bool {
        true
    }

    /// A change outside a unit is one itself.
    fn in_unit<T>(&mut self, work: impl Fn(&mut Connection) -> Done<T>) -> Done<T> {
        if self.turn.is_some() {
            return work(self);
        }
        // Another server can be first. Once we are alone, that cannot happen.
        let mut tries = 0;
        loop {
            self.begin(tries >= ALONE_AFTER)?;
            let done = work(self);
            let ended = if done.is_ok() { self.commit() } else { self.rollback() };
            match ended {
                Err(trouble) if trouble.again && tries < MAX_TRIES => tries += 1,
                ended => return ended.and(done),
            }
        }
    }

    pub fn ask(&mut self, q: &'static Question, values: &[Value], row: impl FnMut(&Row)) -> Done<()> {
        self.ask_with(|state| Ok(plan(state, q)), values, row).map(drop)
    }

    /// `find` gives the plan for how the lists look now. Gives the version that it saw.
    fn ask_with(&mut self, find: impl FnOnce(&State) -> Done<Rc<Plan>>, values: &[Value], mut row: impl FnMut(&Row)) -> Done<u64> {
        self.make(false);
        let mut given = 0;
        let mut version = 0;
        let waits = self.with_state(|state| {
            version = state.version;
            let plan = find(state)?;
            let Some(list) = state.lists.get(plan.list) else { return Ok(None) };
            let who = plan.who(state, values);
            let done = plan.run(list, who, values, false, &mut |r| {
                given += 1;
                row(&r);
            });
            match done {
                Ok(()) => Ok(None),
                // Others go on while we read the disk. This list stays as it is now.
                Err(Stop::Waits) => Ok(Some((plan, list.clone(), who))),
                Err(Stop::Broken(text)) => Err(Trouble::from(text)),
            }
        })?;
        let Some((plan, list, who)) = waits else { return Ok(version) };
        // It had these already.
        plan.run(&list, who, values, true, &mut |r| match given {
            0 => row(&r),
            _ => given -= 1,
        }).map_err(text)?;
        Ok(version)
    }

    fn find(&self, list: usize, id: i64) -> Done<Option<Arc<Item>>> {
        let mut found = None;
        let mut keep = |item: Seen| found = Some(item.item());
        let waits = self.with_state(|state| match state.lists[list].with(id, Load::Never, &mut keep) {
            Ok(()) => Ok(None),
            Err(Stop::Waits) => Ok(Some(state.lists[list].clone())),
            Err(Stop::Broken(text)) => Err(text),
        })?;
        if let Some(list) = waits {
            list.with(id, Load::Keep, &mut keep).map_err(text)?;
        }
        Ok(found)
    }

    pub fn add(&mut self, q: &'static Question, values: &[Value]) -> Done<i64> {
        self.in_unit(|c| c.add_one(&c.plan(q), values, 0))
    }

    /// The id is above `above`.
    fn add_one(&mut self, plan: &Plan, values: &[Value], above: i64) -> Done<i64> {
        let last = self.last(plan.list);
        let id = match values[0] {
            Value::Whole(id) => {
                self.make(false);
                if self.find(plan.list, id)?.is_some() {
                    return Err(format!("something in `{}` has the id {id} already", plan.name).into());
                }
                id
            }
            _ => last.max(above).checked_add(1).ok_or_else(|| format!("`{}` has no ids left", plan.name))?,
        };
        self.work.last.retain(|(list, _)| *list != plan.list);
        self.work.last.push((plan.list, last.max(id)));
        let cells = plan.cells(&values[1..], None);
        self.work.changes.push(Change::Put(plan.list, Arc::new(Item { id, cells })));
        Ok(id)
    }

    /// The last id that something in this list has or had.
    fn last(&self, list: usize) -> i64 {
        let known = self.work.last.iter().find(|(l, _)| *l == list);
        known.map_or_else(
            || {
                let waits = self.work.changes[self.work.made.len()..].iter().filter_map(|change| match change {
                    Change::Put(l, item) if *l == list => Some(item.id),
                    _ => None,
                });
                waits.fold(self.with_state(|state| state.lists[list].last), i64::max)
            },
            |(_, last)| *last,
        )
    }

    /// Changes or removes every item that fits.
    fn change_all(&mut self, plan: &Rc<Plan>, values: &[Value]) -> Done<()> {
        // It looks at everything first, so a change never decides about the next one.
        let factor = if plan.scale {
            let [Value::Real(factor), ..] = values else {
                return Err("a computed update needs a Decimal factor".to_string().into());
            };
            if !factor.is_finite() {
                return Err("a computed update factor must be finite".to_string().into());
            }
            Some(*factor)
        } else {
            None
        };
        let mut changes = Vec::new();
        self.ask_with(|_| Ok(plan.clone()), values, |row| {
            let Row::Item(item, _) = row else { return };
            changes.push(if plan.what == What::RemoveAll {
                Change::Remove(plan.list, item.id())
            } else {
                let mut cells = item.item().cells.clone();
                if let Some(factor) = factor {
                    let [at] = plan.set[..] else { unreachable!("the plan checks a computed update") };
                    let old = View::of(&cells[at]).real();
                    cells[at] = Cell::of(&Value::Real(old * factor));
                } else {
                    plan.set.iter().zip(values).for_each(|(at, value)| cells[*at] = Cell::of(value));
                }
                Change::Put(plan.list, Arc::new(Item { id: item.id(), cells }))
            });
        })?;
        self.work.changes.append(&mut changes);
        Ok(())
    }

    pub fn change(&mut self, q: &'static Question, values: &[Value]) -> Done<()> {
        self.in_unit(|c| c.change_one(&c.plan(q), values))
    }

    fn change_one(&mut self, plan: &Rc<Plan>, values: &[Value]) -> Done<()> {
        let change = match (plan.what, values) {
            (What::UpdateAll | What::RemoveAll, _) => return self.change_all(plan, values),
            (What::Update, [Value::Whole(id), new @ ..]) => {
                self.make(false);
                let Some(old) = self.find(plan.list, *id)? else { return Ok(()) };
                Change::Put(plan.list, Arc::new(Item { id: *id, cells: plan.cells(new, Some(&old)) }))
            }
            (What::Remove, [Value::Whole(id)]) => Change::Remove(plan.list, *id),
            (What::LogIn, [Value::Text(token), Value::Text(list), Value::Whole(user), Value::Whole(until)]) => {
                Change::LogIn((&**token).into(), Login { list: (&**list).into(), user: *user, until: *until })
            }
            (What::LogOut, [Value::Text(token)]) => Change::LogOut((&**token).into()),
            (What::CleanLogins, [Value::Whole(until)]) => Change::CleanLogins(*until),
            // The compiler makes no other ones, but another computer can.
            _ => return Err("this is not a change that fits its values".to_string().into()),
        };
        self.work.changes.push(change);
        Ok(())
    }
}

fn not_stored(e: String) -> String {
    format!("it cannot be stored: {e}")
}

impl Drop for Connection {
    /// When something went wrong halfway.
    fn drop(&mut self) {
        let _ = self.rollback();
    }
}
