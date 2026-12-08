//! Everything that is in a Marteko database, in memory, and how to find something in it.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{BuildHasher, Hash, Hasher, RandomState};
use std::ops::Bound;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::question::{ColumnKind, Compare, Most, Question, Side, Table, Test, Value, What};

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

#[derive(Clone, Default)]
pub(super) struct List {
    pub shape: Shape,
    pub items: BTreeMap<i64, Arc<Item>>,
    pub last: i64,
    indexes: Vec<Index>,
}

/// Finds items by some of their fields. Two kinds can have the same number, so whoever
/// uses this still looks at the items.
#[derive(Clone)]
struct Index {
    fields: Vec<usize>,
    /// In the order of their ids, for every kind.
    found: BTreeSet<(u64, i64)>,
}

#[derive(Clone)]
pub(super) struct State {
    pub lists: Vec<List>,
    pub logins: HashMap<Box<str>, Login>,
    /// Another one when the lists look different. So a plan that has this number is right.
    pub number: u64,
    /// What the program searches by, in every list.
    searches: Vec<(&'static str, Searches)>,
    numbers: RandomState,
}

type Searches = &'static [&'static [&'static str]];

impl Default for State {
    fn default() -> State {
        let numbers = RandomState::new();
        State { lists: Vec::new(), logins: HashMap::new(), number: next_number(), searches: Vec::new(), numbers }
    }
}

fn next_number() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Relaxed)
}

/// What was there before a change.
pub(super) enum Before {
    /// Also the last id of the list.
    Item(usize, i64, Option<Arc<Item>>, i64),
    Login(Box<str>, Option<Login>),
}

impl State {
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
                let old = self.lists[*list].put(item.id, Some(item.clone()), &self.numbers);
                remember(Before::Item(*list, item.id, old, last));
            }
            Change::Remove(list, id) => {
                let last = self.lists[*list].last;
                let old = self.lists[*list].put(*id, None, &self.numbers);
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
            Change::CleanLogins(until) => self.logins.retain(|token, login| {
                let stays = login.until > *until;
                if !stays {
                    remember(Before::Login(token.clone(), Some(login.clone())));
                }
                stays
            }),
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
                self.lists[list].put(id, old, &self.numbers);
                self.lists[list].last = last;
            }
            Before::Login(token, Some(old)) => drop(self.logins.insert(token, old)),
            Before::Login(token, None) => drop(self.logins.remove(&token)),
        }
    }

    pub fn shapes(&self) -> Vec<Shape> {
        self.lists.iter().map(|l| l.shape.clone()).collect()
    }

    /// Makes everything that is there fit these shapes: fields move, and a field that an item
    /// does not have gets an empty value.
    fn adopt(&mut self, shapes: &[Shape]) {
        if self.lists.iter().map(|l| &l.shape).eq(shapes) {
            return;
        }
        let mut old = std::mem::take(&mut self.lists);
        for shape in shapes {
            let mut list = match old.iter().position(|l| l.shape.name == shape.name) {
                Some(at) => old.swap_remove(at),
                None => List::default(),
            };
            list.indexes.clear();
            if list.shape.fields != shape.fields {
                list.adopt(shape);
            }
            list.shape = shape.clone();
            self.lists.push(list);
        }
        self.number = next_number();
        self.make_indexes();
    }

    /// From now on, it can search by what these need.
    pub fn search_by(&mut self, tables: &[Table]) {
        self.searches = tables.iter().map(|t| (t.name, t.indexes)).collect();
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
        for (name, searches) in &self.searches {
            let Some(list) = self.lists.iter_mut().find(|l| l.shape.name == *name) else { continue };
            list.indexes = searches.iter().map(|names| {
                let fields: Vec<usize> = names.iter().filter_map(|n| list.shape.position(n)).collect();
                let found = list.items.values().map(|item| (number(&self.numbers, item, &fields), item.id)).collect();
                Index { fields, found }
            }).collect();
        }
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

/// A number for what is in these fields.
fn number(numbers: &RandomState, item: &Item, fields: &[usize]) -> u64 {
    number_of(numbers, fields.iter().map(|f| View::of(&item.cells[*f])))
}

fn number_of<'a>(numbers: &RandomState, views: impl Iterator<Item = View<'a>>) -> u64 {
    let mut hasher = numbers.build_hasher();
    for view in views {
        match view {
            View::Whole(n) => n.hash(&mut hasher),
            View::Text(text) => text.hash(&mut hasher),
            View::Boolean(b) => b.hash(&mut hasher),
            // The compiler never asks for an index on these. They only have to be the same.
            View::Null | View::Real(_) => 0u8.hash(&mut hasher),
        }
    }
    hasher.finish()
}

impl List {
    /// Puts an item in the place of the one with this id. Gives the old one.
    fn put(&mut self, id: i64, item: Option<Arc<Item>>, numbers: &RandomState) -> Option<Arc<Item>> {
        let new = item.clone();
        let old = match item {
            Some(item) => {
                self.last = self.last.max(id);
                self.items.insert(id, item)
            }
            None => self.items.remove(&id),
        };
        for index in &mut self.indexes {
            let before = old.as_ref().map(|i| number(numbers, i, &index.fields));
            let after = new.as_ref().map(|i| number(numbers, i, &index.fields));
            if before != after {
                before.map(|n| index.found.remove(&(n, id)));
                after.map(|n| index.found.insert((n, id)));
            }
        }
        old
    }

    fn adopt(&mut self, shape: &Shape) {
        let from: Vec<Option<(usize, bool)>> = shape.fields.iter()
            .map(|f| self.shape.position(&f.name).map(|at| (at, self.shape.fields[at].optional)))
            .collect();
        for item in self.items.values_mut() {
            let cells = shape.fields.iter().zip(&from).map(|(field, from)| {
                match from.map(|(at, optional)| (&item.cells[at], optional)) {
                    // What is not a number stays that.
                    Some((cell, false)) => cell.clone(),
                    Some((cell, true)) if *cell != Cell::Null || field.optional => cell.clone(),
                    _ if field.optional => Cell::Null,
                    _ => empty(field.kind).unwrap_or(Cell::Null),
                }
            });
            *item = Arc::new(Item { id: item.id, cells: cells.collect() });
        }
    }
}

// ----------------------------------------------------------------------
// Questions
// ----------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum View<'a> {
    Null,
    Whole(i64),
    Real(f64),
    Boolean(bool),
    Text(&'a str),
}

impl<'a> View<'a> {
    fn of(cell: &'a Cell) -> View<'a> {
        match cell {
            Cell::Null => View::Null,
            Cell::Whole(n) => View::Whole(*n),
            Cell::Real(n) => View::Real(*n),
            Cell::Boolean(b) => View::Boolean(*b),
            Cell::Text(text) => View::Text(text),
        }
    }

    fn given(value: &'a Value) -> View<'a> {
        match value {
            Value::Null => View::Null,
            Value::Whole(n) => View::Whole(*n),
            Value::Real(n) => View::Real(*n),
            Value::Boolean(b) => View::Boolean(*b),
            Value::Text(text) => View::Text(text),
        }
    }

    fn cell(self) -> Cell {
        match self {
            View::Null => Cell::Null,
            View::Whole(n) => Cell::Whole(n),
            View::Real(n) => Cell::Real(n),
            View::Boolean(b) => Cell::Boolean(b),
            View::Text(text) => Cell::Text(text.into()),
        }
    }

    fn real(self) -> f64 {
        match self {
            View::Whole(n) => n as f64,
            View::Real(n) => n,
            _ => f64::NAN,
        }
    }

    /// `None`: one of them is not a number.
    fn compare(self, other: View) -> Option<Ordering> {
        match (self, other) {
            (View::Whole(a), View::Whole(b)) => Some(a.cmp(&b)),
            (View::Text(a), View::Text(b)) => Some(a.cmp(b)),
            (View::Boolean(a), View::Boolean(b)) => Some(a.cmp(&b)),
            (a, b) => a.real().partial_cmp(&b.real()),
        }
    }

    /// For `sort by`: what is missing, or is not a number, comes first.
    fn order(self, other: View) -> Ordering {
        match (self, other) {
            (View::Null, View::Null) => Ordering::Equal,
            (View::Null, _) => Ordering::Less,
            (_, View::Null) => Ordering::Greater,
            (a, b) => a.compare(b).unwrap_or(Ordering::Equal),
        }
    }
}

/// One side of a test, with the places of fields and values instead of their names.
#[derive(Clone, Copy)]
enum Part {
    Id,
    Cell(usize),
    Given(usize),
    Whole(i64),
    Boolean(bool),
    Empty,
}

impl Part {
    fn view<'a>(self, item: &'a Item, values: &'a [Value]) -> View<'a> {
        match self {
            Part::Id => View::Whole(item.id),
            Part::Cell(at) => View::of(&item.cells[at]),
            fixed => fixed.fixed(values),
        }
    }

    /// The same for every item.
    fn fixed<'a>(self, values: &'a [Value]) -> View<'a> {
        match self {
            Part::Given(at) => View::given(&values[at]),
            Part::Whole(n) => View::Whole(n),
            Part::Boolean(b) => View::Boolean(b),
            Part::Empty => View::Text(""),
            Part::Id | Part::Cell(_) => unreachable!("every item has its own"),
        }
    }

    fn is_fixed(self) -> bool {
        !matches!(self, Part::Id | Part::Cell(_))
    }
}

enum Check {
    And(Box<Check>, Box<Check>),
    Or(Box<Check>, Box<Check>),
    Not(Box<Check>),
    Compare(Compare, Part, Part),
}

impl Check {
    fn holds(&self, item: &Item, values: &[Value]) -> bool {
        match self {
            Check::And(a, b) => a.holds(item, values) && b.holds(item, values),
            Check::Or(a, b) => a.holds(item, values) || b.holds(item, values),
            Check::Not(a) => !a.holds(item, values),
            Check::Compare(how, a, b) => {
                let (a, b) = (a.view(item, values), b.view(item, values));
                if let (Compare::Contains | Compare::StartsWith, View::Text(a), View::Text(b)) = (how, a, b) {
                    return if *how == Compare::Contains { a.contains(b) } else { a.starts_with(b) };
                }
                let order = a.compare(b);
                match how {
                    Compare::Is => order == Some(Ordering::Equal),
                    Compare::IsNot => order != Some(Ordering::Equal),
                    Compare::MoreThan => order == Some(Ordering::Greater),
                    Compare::LessThan => order == Some(Ordering::Less),
                    Compare::AtLeast => matches!(order, Some(Ordering::Greater | Ordering::Equal)),
                    Compare::AtMost => matches!(order, Some(Ordering::Less | Ordering::Equal)),
                    Compare::Contains | Compare::StartsWith => false,
                }
            }
        }
    }
}

/// Where to look.
enum From {
    Everything,
    Id(Part),
    Index(usize, Vec<Part>),
    /// Whose token this is.
    Token,
}

/// How to answer a question, while the lists look like this.
pub(super) struct Plan {
    pub list: usize,
    what: What,
    from: From,
    checks: Vec<Check>,
    sort: Option<(Part, bool)>,
    take: Option<Part>,
    skip: Option<Part>,
    /// For `What::Groups`.
    by: Option<Part>,
    sums: Vec<Part>,
    /// Where the columns of the question are in an item.
    columns: Vec<usize>,
    /// What a new item has where the program gives no value.
    blank: Box<[Cell]>,
}

struct Planner<'a> {
    shape: &'a Shape,
    given: usize,
}

impl Planner<'_> {
    fn part(&mut self, side: Side) -> Part {
        match side {
            Side::Field("id") => Part::Id,
            Side::Field(name) => Part::Cell(self.shape.position(name).expect("the list has this field")),
            Side::Given => self.next(),
            Side::Whole(n) => Part::Whole(n),
            Side::Boolean(b) => Part::Boolean(b),
            Side::Empty => Part::Empty,
        }
    }

    fn next(&mut self) -> Part {
        self.given += 1;
        Part::Given(self.given - 1)
    }

    fn check(&mut self, test: &Test) -> Check {
        match test {
            Test::And(a, b) => Check::And(Box::new(self.check(a)), Box::new(self.check(b))),
            Test::Or(a, b) => Check::Or(Box::new(self.check(a)), Box::new(self.check(b))),
            Test::Not(a) => Check::Not(Box::new(self.check(a))),
            Test::Compare(how, a, b, _) => Check::Compare(*how, self.part(*a), self.part(*b)),
            Test::Is(name) => Check::Compare(Compare::Is, self.part(Side::Field(name)), Part::Boolean(true)),
            Test::LoggedIn => unreachable!("`Plan::new` does this"),
        }
    }
}

impl Plan {
    pub fn new(state: &State, q: &Question) -> Plan {
        let list = state.lists.iter().position(|l| l.shape.name == q.table.name).unwrap_or(0);
        let mut plan = Plan { list, what: q.what, from: From::Everything, checks: Vec::new(), sort: None, take: None, skip: None, by: None, sums: Vec::new(), columns: Vec::new(), blank: Box::default() };
        // Who is logged in is not in a list.
        let Some(found) = state.lists.get(list).filter(|l| l.shape.name == q.table.name) else {
            return plan;
        };
        plan.columns = q.table.columns.iter().map(|c| found.shape.position(c.name).expect("the list has this field")).collect();
        let blank = |f: &Field| if f.optional { Cell::Null } else { empty(f.kind).unwrap_or(Cell::Null) };
        plan.blank = found.shape.fields.iter().map(blank).collect();
        let mut planner = Planner { shape: &found.shape, given: 0 };
        if let [Test::LoggedIn] = q.tests {
            plan.from = From::Token;
            return plan;
        }
        plan.checks = q.tests.iter().map(|t| planner.check(t)).collect();
        plan.from = plan.best(&found.indexes);
        plan.sort = q.sort.map(|(name, down)| (planner.part(Side::Field(name)), down));
        if q.what == What::Groups {
            plan.by = Some(planner.part(Side::Field(q.by)));
            plan.sums = q.sums.iter().map(|name| planner.part(Side::Field(name))).collect();
        }
        plan.take = match q.most {
            Most::All => None,
            Most::One => Some(Part::Whole(1)),
            Most::Given => Some(planner.next()),
        };
        plan.skip = q.skip.then(|| planner.next());
        plan
    }

    /// The cells for these values. What the program does not know stays as it was.
    pub fn cells(&self, values: &[Value], old: Option<&Item>) -> Box<[Cell]> {
        // Mostly it knows everything, in this order.
        if self.columns.iter().copied().eq(0..self.blank.len()) {
            return values.iter().map(Cell::of).collect();
        }
        let mut cells = old.map_or(&self.blank, |old| &old.cells).clone();
        for (at, value) in self.columns.iter().zip(values) {
            cells[*at] = Cell::of(value);
        }
        cells
    }

    fn best(&self, indexes: &[Index]) -> From {
        // The fields that must be the same as something fixed.
        let same: Vec<(Part, Part)> = self.checks.iter().filter_map(|check| match check {
            Check::Compare(Compare::Is, a, b) if b.is_fixed() && !a.is_fixed() => Some((*a, *b)),
            Check::Compare(Compare::Is, a, b) if a.is_fixed() && !b.is_fixed() => Some((*b, *a)),
            _ => None,
        }).collect();
        if let Some((_, id)) = same.iter().find(|(field, _)| matches!(field, Part::Id)) {
            return From::Id(*id);
        }
        let value = |field: usize| same.iter().find(|(f, _)| matches!(f, Part::Cell(at) if *at == field)).map(|(_, v)| *v);
        let usable = indexes.iter().enumerate().filter_map(|(i, index)| {
            let values: Option<Vec<Part>> = index.fields.iter().map(|f| value(*f)).collect();
            values.filter(|v| !v.is_empty()).map(|values| (i, values))
        });
        // The one that says the most.
        usable.max_by_key(|(_, values)| values.len()).map_or(From::Everything, |(i, values)| From::Index(i, values))
    }

    /// Calls `on` for every item that it finds, or once with a number.
    pub fn run(&self, state: &State, values: &[Value], on: &mut dyn FnMut(Row)) {
        let Some(list) = state.lists.get(self.list) else { return };
        let down = matches!(self.sort, Some((Part::Id, true)));
        match &self.from {
            From::Token => {
                let [Value::Text(token), Value::Whole(now)] = values else { unreachable!("a token and the time") };
                let login = state.logins.get(&**token).filter(|l| l.until > *now && *l.list == *list.shape.name);
                self.pick(login.and_then(|l| list.items.get(&l.user)).into_iter(), values, on);
            }
            From::Id(id) => match id.fixed(values) {
                View::Whole(id) => self.pick(list.items.get(&id).into_iter(), values, on),
                _ => self.pick(std::iter::empty(), values, on),
            },
            From::Index(at, parts) => {
                let number = number_of(&state.numbers, parts.iter().map(|p| p.fixed(values)));
                let found = list.indexes[*at].found.range((Bound::Included((number, i64::MIN)), Bound::Included((number, i64::MAX))));
                let item = |(_, id): &(u64, i64)| &list.items[id];
                if down { self.pick(found.rev().map(item), values, on) } else { self.pick(found.map(item), values, on) }
            }
            From::Everything if down => self.pick(list.items.values().rev(), values, on),
            From::Everything => self.pick(list.items.values(), values, on),
        }
    }

    fn pick<'a>(&self, items: impl Iterator<Item = &'a Arc<Item>>, values: &[Value], on: &mut dyn FnMut(Row)) {
        let mut fits = items.filter(|item| self.checks.iter().all(|c| c.holds(item, values)));
        match self.what {
            What::Count => return on(Row::Number(fits.count() as i64)),
            What::Any => return on(Row::Number(fits.next().is_some().into())),
            What::Groups => return self.groups(fits, on),
            _ => {}
        }
        let many = |part: Option<Part>, none: usize| match part.map(|p| p.fixed(values)) {
            Some(View::Whole(n)) => usize::try_from(n).unwrap_or(0),
            _ => none,
        };
        let (take, skip) = (many(self.take, usize::MAX), many(self.skip, 0));
        let mut show = |item: &Arc<Item>| on(Row::Item(item, &self.columns));
        let Some((by, down)) = self.sort.filter(|(by, _)| !matches!(by, Part::Id)) else {
            return fits.skip(skip).take(take).for_each(show);
        };
        let mut all: Vec<&Arc<Item>> = fits.collect();
        let order = |a: &&Arc<Item>, b: &&Arc<Item>| {
            let order = by.view(a, values).order(by.view(b, values));
            (if down { order.reverse() } else { order }).then(a.id.cmp(&b.id))
        };
        let end = skip.saturating_add(take);
        if end == 0 {
            return;
        }
        if end < all.len() {
            all.select_nth_unstable_by(end - 1, order);
            all.truncate(end);
        }
        all.sort_unstable_by(order);
        all.into_iter().skip(skip).for_each(&mut show);
    }
}

impl Plan {
    fn groups<'a>(&self, items: impl Iterator<Item = &'a Arc<Item>>, on: &mut dyn FnMut(Row)) {
        let Some(by) = self.by else { return };
        let mut places = HashMap::new();
        // What is the same, how many there are, and the sums.
        let mut groups: Vec<Vec<Cell>> = Vec::new();
        for item in items {
            let same = by.view(item, &[]);
            let at = *places.entry(Same::of(same)).or_insert_with(|| {
                groups.push(vec![same.cell(), Cell::Whole(0)]);
                groups.len() - 1
            });
            let group = &mut groups[at];
            group.resize(2 + self.sums.len(), Cell::Null);
            if let Cell::Whole(n) = &mut group[1] {
                *n += 1;
            }
            for (sum, part) in group[2..].iter_mut().zip(&self.sums) {
                *sum = match (&*sum, part.view(item, &[])) {
                    (Cell::Null, number) => number.cell(),
                    (Cell::Whole(a), View::Whole(b)) => Cell::Whole(a + b),
                    (Cell::Real(a), View::Real(b)) => Cell::Real(a + b),
                    // What is not a number is null, and that reads as 0.
                    (same, _) => same.clone(),
                };
            }
        }
        groups.iter().for_each(|group| on(Row::Group(group)));
    }
}

/// What is the same in a group. The compiler never groups by a Decimal here.
#[derive(PartialEq, Eq, Hash)]
enum Same<'a> {
    Nothing,
    Whole(i64),
    Boolean(bool),
    Text(&'a str),
}

impl<'a> Same<'a> {
    fn of(view: View<'a>) -> Same<'a> {
        match view {
            View::Whole(n) => Same::Whole(n),
            View::Boolean(b) => Same::Boolean(b),
            View::Text(text) => Same::Text(text),
            View::Null | View::Real(_) => Same::Nothing,
        }
    }
}

/// What a question gives.
#[derive(Clone, Copy)]
pub enum Row<'a> {
    #[doc(hidden)]
    #[allow(private_interfaces)]
    Item(&'a Item, &'a [usize]),
    #[doc(hidden)]
    Number(i64),
    #[doc(hidden)]
    #[allow(private_interfaces)]
    Group(&'a [Cell]),
}

impl Row<'_> {
    fn view(&self, i: usize) -> View<'_> {
        match self {
            Row::Number(n) => View::Whole(*n),
            Row::Group(cells) => View::of(&cells[i]),
            Row::Item(item, _) if i == 0 => View::Whole(item.id),
            Row::Item(item, columns) => View::of(&item.cells[columns[i - 1]]),
        }
    }

    pub fn is_null(&self, i: usize) -> bool {
        matches!(self.view(i), View::Null)
    }

    pub fn whole(&self, i: usize) -> i64 {
        match self.view(i) {
            View::Whole(n) => n,
            View::Boolean(b) => b.into(),
            _ => 0,
        }
    }

    pub fn real(&self, i: usize) -> f64 {
        match self.view(i) {
            View::Real(n) => n,
            _ => 0.0,
        }
    }

    pub fn text(&self, i: usize) -> Cow<'_, str> {
        match self.view(i) {
            View::Text(text) => text.into(),
            _ => "".into(),
        }
    }
}
