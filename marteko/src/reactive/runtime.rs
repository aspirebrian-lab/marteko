//! The reactive runtime: the engine under signals, memos, effects and owners.
//!
//! Read this file last. Users of Marteko never see it; its job is to keep all the
//! hard Rust in one place.
//!
//! ## The idea
//!
//! - Every signal value lives in one list (an *arena*). A `Signal` is just an
//!   index plus a *generation* number. Copying it is free, which is why signals
//!   are `Copy`. The generation catches use-after-free: when a slot is reused,
//!   its generation goes up and old handles stop matching.
//! - Every effect lives in a second list, together with the signals it read
//!   (`sources`). Every signal knows the effects that read it (`subscribers`).
//! - Reading a signal inside an effect records a dependency (`track`). Writing
//!   a signal queues its subscribers (`notify`) and runs them (`flush`).
//! - **Owners** form a tree. Everything created while an owner is current
//!   (signals, effects, child owners, cleanup callbacks) belongs to it.
//!   Disposing an owner disposes all of that. A component that disappears from
//!   the screen therefore cleans up after itself, with no work for the user.

use std::any::{Any, TypeId};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

/// A signal handle: slot index plus generation.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) struct SignalId {
    index: u32,
    generation: u32,
}

/// An effect handle. Effects are internal, so no generation is needed:
/// the runtime removes every reference to an effect when it is disposed.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) struct EffectId(u32);

/// An owner handle, with a generation like signals.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct OwnerId {
    index: u32,
    generation: u32,
}

/// A stored value of any type. `dyn Any` lets one list hold every type;
/// reading converts it back with `downcast_ref`.
pub(crate) type Value = Rc<RefCell<dyn Any>>;
type EffectFn = Rc<RefCell<dyn FnMut()>>;

struct SignalSlot {
    generation: u32,
    value: Option<Value>,
    subscribers: BTreeSet<EffectId>,
}

struct EffectSlot {
    /// `None` once the effect is disposed.
    f: Option<EffectFn>,
    sources: Vec<SignalId>,
    /// The owner for everything this effect creates while it runs.
    /// It is cleared before every re-run.
    owner: OwnerId,
    /// Creation order. Effects run in this order, so a memo (created before
    /// its readers) is always up to date before they run. See `flush`.
    order: u64,
}

struct OwnerSlot {
    generation: u32,
    alive: bool,
    parent: Option<OwnerId>,
    children: Vec<OwnerId>,
    signals: Vec<SignalId>,
    effects: Vec<EffectId>,
    cleanups: Vec<Box<dyn FnOnce()>>,
    contexts: Vec<(TypeId, Rc<dyn Any>)>,
}

pub(crate) struct Runtime {
    signals: RefCell<Vec<SignalSlot>>,
    free_signals: RefCell<Vec<u32>>,
    effects: RefCell<Vec<EffectSlot>>,
    free_effects: RefCell<Vec<u32>>,
    owners: RefCell<Vec<OwnerSlot>>,
    free_owners: RefCell<Vec<u32>>,
    /// The effect that is running now. Signals read now subscribe it.
    observer: Cell<Option<EffectId>>,
    /// The owner that new things are attached to.
    owner: Cell<Option<OwnerId>>,
    batch_depth: Cell<usize>,
    pending: RefCell<BTreeSet<(u64, EffectId)>>,
    flushing: Cell<bool>,
    next_order: Cell<u64>,
}

thread_local! {
    static RUNTIME: Runtime = Runtime::new();
}

pub(crate) fn with_runtime<R>(f: impl FnOnce(&Runtime) -> R) -> R {
    RUNTIME.with(f)
}

impl Runtime {
    fn new() -> Self {
        Runtime {
            signals: RefCell::new(Vec::new()),
            free_signals: RefCell::new(Vec::new()),
            effects: RefCell::new(Vec::new()),
            free_effects: RefCell::new(Vec::new()),
            owners: RefCell::new(Vec::new()),
            free_owners: RefCell::new(Vec::new()),
            observer: Cell::new(None),
            owner: Cell::new(None),
            batch_depth: Cell::new(0),
            pending: RefCell::new(BTreeSet::new()),
            flushing: Cell::new(false),
            next_order: Cell::new(0),
        }
    }

    // ------------------------------------------------------------------
    // Owners
    // ------------------------------------------------------------------

    pub(crate) fn current_owner(&self) -> Option<OwnerId> {
        self.owner.get()
    }

    pub(crate) fn create_owner(&self, parent: Option<OwnerId>) -> OwnerId {
        let mut owners = self.owners.borrow_mut();
        let id = match self.free_owners.borrow_mut().pop() {
            Some(index) => {
                let slot = &mut owners[index as usize];
                slot.alive = true;
                slot.parent = parent;
                OwnerId {
                    index,
                    generation: slot.generation,
                }
            }
            None => {
                owners.push(OwnerSlot {
                    generation: 0,
                    alive: true,
                    parent,
                    children: Vec::new(),
                    signals: Vec::new(),
                    effects: Vec::new(),
                    cleanups: Vec::new(),
                    contexts: Vec::new(),
                });
                OwnerId {
                    index: owners.len() as u32 - 1,
                    generation: 0,
                }
            }
        };
        if let Some(parent) = parent
            && let Some(p) = slot_mut(&mut owners, parent)
        {
            p.children.push(id);
        }
        id
    }

    pub(crate) fn owner_alive(&self, id: OwnerId) -> bool {
        let owners = self.owners.borrow();
        owners
            .get(id.index as usize)
            .is_some_and(|s| s.generation == id.generation && s.alive)
    }

    /// Runs `f` with `owner` as the current owner (and no observer).
    pub(crate) fn with_owner<R>(&self, owner: Option<OwnerId>, f: impl FnOnce() -> R) -> R {
        let previous_owner = self.owner.replace(owner);
        let previous_observer = self.observer.replace(None);
        let result = f();
        self.owner.set(previous_owner);
        self.observer.set(previous_observer);
        result
    }

    /// Like `with_owner`, but keeps the current observer, so signals read
    /// inside are still tracked by the running effect.
    pub(crate) fn with_owner_tracked<R>(&self, owner: OwnerId, f: impl FnOnce() -> R) -> R {
        let previous_owner = self.owner.replace(Some(owner));
        let result = f();
        self.owner.set(previous_owner);
        result
    }

    pub(crate) fn on_cleanup(&self, f: Box<dyn FnOnce()>) {
        match self.owner.get() {
            Some(owner) => {
                let mut owners = self.owners.borrow_mut();
                if let Some(slot) = slot_mut(&mut owners, owner) {
                    slot.cleanups.push(f);
                }
            }
            // Without an owner nothing will ever be disposed, so the cleanup
            // would never run. That is fine: it is simply dropped.
            None => drop(f),
        }
    }

    /// Disposes everything an owner holds, but keeps the owner itself.
    /// Effects call this before every re-run.
    pub(crate) fn dispose_contents(&self, owner: OwnerId) {
        let (children, signals, effects, cleanups) = {
            let mut owners = self.owners.borrow_mut();
            let Some(slot) = slot_mut(&mut owners, owner) else {
                return;
            };
            slot.contexts.clear();
            (
                std::mem::take(&mut slot.children),
                std::mem::take(&mut slot.signals),
                std::mem::take(&mut slot.effects),
                std::mem::take(&mut slot.cleanups),
            )
        };
        // Children first (deepest things go first), then our own things.
        for child in children {
            self.dispose_owner_inner(child, false);
        }
        // Cleanups run in reverse order of registration, like destructors.
        for cleanup in cleanups.into_iter().rev() {
            cleanup();
        }
        for effect in effects {
            self.dispose_effect(effect);
        }
        for signal in signals {
            self.dispose_signal(signal);
        }
    }

    pub(crate) fn dispose_owner(&self, owner: OwnerId) {
        self.dispose_owner_inner(owner, true);
    }

    fn dispose_owner_inner(&self, owner: OwnerId, detach_from_parent: bool) {
        if !self.owner_alive(owner) {
            return;
        }
        self.dispose_contents(owner);
        let parent = {
            let mut owners = self.owners.borrow_mut();
            let slot = &mut owners[owner.index as usize];
            slot.alive = false;
            slot.generation = slot.generation.wrapping_add(1);
            slot.parent.take()
        };
        if detach_from_parent && let Some(parent) = parent {
            let mut owners = self.owners.borrow_mut();
            if let Some(p) = slot_mut(&mut owners, parent) {
                p.children.retain(|c| *c != owner);
            }
        }
        self.free_owners.borrow_mut().push(owner.index);
    }

    pub(crate) fn provide_context(&self, value: Rc<dyn Any>) {
        let Some(owner) = self.owner.get() else {
            panic!("Marteko: provide_context needs an owner. Call it inside a component or `root`.");
        };
        let type_id = (*value).type_id();
        let mut owners = self.owners.borrow_mut();
        if let Some(slot) = slot_mut(&mut owners, owner) {
            slot.contexts.retain(|(t, _)| *t != type_id);
            slot.contexts.push((type_id, value));
        }
    }

    pub(crate) fn use_context(&self, type_id: TypeId) -> Option<Rc<dyn Any>> {
        let owners = self.owners.borrow();
        let mut current = self.owner.get();
        while let Some(id) = current {
            let slot = owners.get(id.index as usize)?;
            if slot.generation != id.generation {
                return None;
            }
            if let Some((_, value)) = slot.contexts.iter().find(|(t, _)| *t == type_id) {
                return Some(Rc::clone(value));
            }
            current = slot.parent;
        }
        None
    }

    // ------------------------------------------------------------------
    // Signals
    // ------------------------------------------------------------------

    pub(crate) fn create_signal<T: 'static>(&self, value: T) -> SignalId {
        let value: Value = Rc::new(RefCell::new(value));
        let id = {
            let mut signals = self.signals.borrow_mut();
            match self.free_signals.borrow_mut().pop() {
                Some(index) => {
                    let slot = &mut signals[index as usize];
                    slot.value = Some(value);
                    SignalId {
                        index,
                        generation: slot.generation,
                    }
                }
                None => {
                    signals.push(SignalSlot {
                        generation: 0,
                        value: Some(value),
                        subscribers: BTreeSet::new(),
                    });
                    SignalId {
                        index: signals.len() as u32 - 1,
                        generation: 0,
                    }
                }
            }
        };
        if let Some(owner) = self.owner.get() {
            let mut owners = self.owners.borrow_mut();
            if let Some(slot) = slot_mut(&mut owners, owner) {
                slot.signals.push(id);
            }
        }
        id
    }

    /// Gives shared access to a signal's value without keeping the arena
    /// borrowed, so user code may create or read other signals meanwhile.
    pub(crate) fn value(&self, id: SignalId) -> Value {
        let signals = self.signals.borrow();
        match signals.get(id.index as usize) {
            Some(slot) if slot.generation == id.generation => Rc::clone(
                slot.value
                    .as_ref()
                    .expect("Marteko: signal slot without a value"),
            ),
            _ => panic!(
                "Marteko: a signal was used after its owner was disposed. \
                 This usually means a closure outlived the component that created the signal."
            ),
        }
    }

    pub(crate) fn signal_alive(&self, id: SignalId) -> bool {
        let signals = self.signals.borrow();
        signals
            .get(id.index as usize)
            .is_some_and(|s| s.generation == id.generation)
    }

    fn dispose_signal(&self, id: SignalId) {
        let value = {
            let mut signals = self.signals.borrow_mut();
            let Some(slot) = signals.get_mut(id.index as usize) else {
                return;
            };
            if slot.generation != id.generation {
                return;
            }
            slot.generation = slot.generation.wrapping_add(1);
            slot.subscribers.clear();
            slot.value.take()
        };
        self.free_signals.borrow_mut().push(id.index);
        // Drop the value after releasing the borrow: its destructor may run code.
        drop(value);
    }

    pub(crate) fn track(&self, signal: SignalId) {
        let Some(effect) = self.observer.get() else {
            return;
        };
        {
            let mut signals = self.signals.borrow_mut();
            match signals.get_mut(signal.index as usize) {
                Some(slot) if slot.generation == signal.generation => {
                    slot.subscribers.insert(effect);
                }
                _ => return,
            }
        }
        let mut effects = self.effects.borrow_mut();
        let sources = &mut effects[effect.0 as usize].sources;
        if !sources.contains(&signal) {
            sources.push(signal);
        }
    }

    pub(crate) fn notify(&self, signal: SignalId) {
        {
            let signals = self.signals.borrow();
            let Some(slot) = signals.get(signal.index as usize) else {
                return;
            };
            if slot.generation != signal.generation {
                return;
            }
            let effects = self.effects.borrow();
            let mut pending = self.pending.borrow_mut();
            for effect in &slot.subscribers {
                pending.insert((effects[effect.0 as usize].order, *effect));
            }
        }
        if self.batch_depth.get() == 0 {
            self.flush();
        }
    }

    // ------------------------------------------------------------------
    // Effects
    // ------------------------------------------------------------------

    pub(crate) fn create_effect(&self, f: impl FnMut() + 'static) {
        let parent = self.owner.get();
        let owner = self.create_owner(parent);
        let order = self.next_order.get();
        self.next_order.set(order + 1);
        let slot = EffectSlot {
            f: Some(Rc::new(RefCell::new(f))),
            sources: Vec::new(),
            owner,
            order,
        };
        let id = {
            let mut effects = self.effects.borrow_mut();
            match self.free_effects.borrow_mut().pop() {
                Some(index) => {
                    effects[index as usize] = slot;
                    EffectId(index)
                }
                None => {
                    effects.push(slot);
                    EffectId(effects.len() as u32 - 1)
                }
            }
        };
        if let Some(parent) = parent {
            let mut owners = self.owners.borrow_mut();
            if let Some(p) = slot_mut(&mut owners, parent) {
                p.effects.push(id);
            }
        }
        // The first run happens inside a batch: if the effect writes a signal,
        // the consequences wait until this run is finished.
        self.batch(|| self.run_effect(id));
    }

    fn run_effect(&self, id: EffectId) {
        let (f, owner, old_sources) = {
            let mut effects = self.effects.borrow_mut();
            let slot = &mut effects[id.0 as usize];
            let Some(f) = slot.f.clone() else { return };
            (f, slot.owner, std::mem::take(&mut slot.sources))
        };
        // 1. Forget old dependencies. An effect with an `if` may read
        //    different signals each time, so we start clean every run.
        {
            let mut signals = self.signals.borrow_mut();
            for signal in old_sources {
                if let Some(slot) = signals.get_mut(signal.index as usize)
                    && slot.generation == signal.generation
                {
                    slot.subscribers.remove(&id);
                }
            }
        }
        // 2. Dispose what the previous run created (child views, timers...).
        self.dispose_contents(owner);
        // 3. Run with this effect as observer and owner.
        let previous_observer = self.observer.replace(Some(id));
        let previous_owner = self.owner.replace(Some(owner));
        (*f.borrow_mut())();
        self.observer.set(previous_observer);
        self.owner.set(previous_owner);
    }

    fn dispose_effect(&self, id: EffectId) {
        let (sources, owner, order) = {
            let mut effects = self.effects.borrow_mut();
            let slot = &mut effects[id.0 as usize];
            if slot.f.take().is_none() {
                return;
            }
            (std::mem::take(&mut slot.sources), slot.owner, slot.order)
        };
        {
            let mut signals = self.signals.borrow_mut();
            for signal in sources {
                if let Some(slot) = signals.get_mut(signal.index as usize)
                    && slot.generation == signal.generation
                {
                    slot.subscribers.remove(&id);
                }
            }
        }
        self.pending.borrow_mut().remove(&(order, id));
        self.dispose_owner(owner);
        self.free_effects.borrow_mut().push(id.0);
    }

    /// Runs every queued effect until the queue is empty.
    ///
    /// The effect with the lowest creation order goes first. A memo is
    /// always created before the effects that read it, so it is up to date
    /// before they run, and readers never see a mix of old and new values.
    fn flush(&self) {
        if self.flushing.get() {
            // A flush further up the call stack picks up new work by itself.
            return;
        }
        self.flushing.set(true);
        loop {
            let next = self.pending.borrow_mut().pop_first();
            match next {
                Some((_, id)) => self.run_effect(id),
                None => break,
            }
        }
        self.flushing.set(false);
        // Send the DOM changes these effects made to the screen.
        crate::dom::flush_if_idle();
    }

    // ------------------------------------------------------------------
    // Helpers
    // ------------------------------------------------------------------

    pub(crate) fn batch<R>(&self, f: impl FnOnce() -> R) -> R {
        self.batch_depth.set(self.batch_depth.get() + 1);
        let result = f();
        self.batch_depth.set(self.batch_depth.get() - 1);
        if self.batch_depth.get() == 0 {
            self.flush();
        }
        result
    }

    pub(crate) fn untrack<R>(&self, f: impl FnOnce() -> R) -> R {
        let previous = self.observer.replace(None);
        let result = f();
        self.observer.set(previous);
        result
    }

    /// Counts live effects. Used by tests to prove that nothing leaks.
    pub(crate) fn live_effects(&self) -> usize {
        self.effects
            .borrow()
            .iter()
            .filter(|e| e.f.is_some())
            .count()
    }
}

fn slot_mut(owners: &mut [OwnerSlot], id: OwnerId) -> Option<&mut OwnerSlot> {
    owners
        .get_mut(id.index as usize)
        .filter(|s| s.generation == id.generation && s.alive)
}
