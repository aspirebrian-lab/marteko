//! How to find something in a Marteko database.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

use super::numbers::Numbers;
use super::part::{Load, Stop};
use super::state::{Cell, Field, Item, List, Search, Shape, State};
use super::view::{Seen, View};
use super::query::{Query, Term, Want};
use crate::question::{ColumnKind, Compare, Extremum, Most, Value, What};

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
    fn view<'a>(self, item: Seen<'a>, values: &'a [Value]) -> View<'a> {
        match self {
            Part::Id => View::Whole(item.id()),
            Part::Cell(at) => item.view(at),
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
    fn holds(&self, item: Seen, values: &[Value]) -> bool {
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
    pub name: Box<str>,
    pub what: What,
    from: From,
    checks: Vec<Check>,
    sort: Option<(Part, bool)>,
    take: Option<Part>,
    skip: Option<Part>,
    /// For `What::Groups`.
    by: Vec<Part>,
    sums: Vec<Part>,
    extrema: Vec<(Part, Extremum)>,
    /// For `What::UpdateAll`: where the fields that change are in an item.
    pub set: Vec<usize>,
    /// For a computed Decimal update, multiply the one set field by the first value.
    pub scale: bool,
    /// Where the columns of the question are in an item.
    columns: Vec<usize>,
    /// How many values it needs.
    given: usize,
    /// For what another computer wants to store: what fits where those values go.
    #[cfg_attr(not(feature = "own-server"), allow(dead_code))]
    stores: Vec<(usize, Field)>,
    /// What a new item has where the program gives no value.
    blank: Box<[Cell]>,
}

struct Planner<'a> {
    shape: &'a Shape,
    given: usize,
}

impl Planner<'_> {
    fn cell(&self, name: &str) -> Result<usize, String> {
        self.shape.position(name).ok_or_else(|| format!("`{}` has no field `{name}`", self.shape.name))
    }

    fn field(&self, name: &str) -> Result<Part, String> {
        if name == "id" { Ok(Part::Id) } else { self.cell(name).map(Part::Cell) }
    }

    fn part(&mut self, term: &Term) -> Result<Part, String> {
        Ok(match term {
            Term::Field(name) => self.field(name)?,
            Term::Given => self.next(),
            Term::Whole(n) => Part::Whole(*n),
            Term::Boolean(b) => Part::Boolean(*b),
            Term::Empty => Part::Empty,
        })
    }

    fn next(&mut self) -> Part {
        self.given += 1;
        Part::Given(self.given - 1)
    }

    fn check(&mut self, test: &Want) -> Result<Check, String> {
        Ok(match test {
            Want::And(a, b) => Check::And(Box::new(self.check(a)?), Box::new(self.check(b)?)),
            Want::Or(a, b) => Check::Or(Box::new(self.check(a)?), Box::new(self.check(b)?)),
            Want::Not(a) => Check::Not(Box::new(self.check(a)?)),
            Want::Compare(how, a, b) => Check::Compare(*how, self.part(a)?, self.part(b)?),
            // `Plan::new` does this.
            Want::LoggedIn => return Err("who is logged in is a question of its own".into()),
        })
    }
}

impl Plan {
    pub(super) fn indexed(&self) -> bool {
        matches!(self.from, From::Id(_) | From::Index(..))
    }

    pub fn new(state: &State, q: &Query) -> Result<Plan, String> {
        let list = state.lists.iter().position(|l| l.shape.name == q.list);
        let mut plan = Plan { list: list.unwrap_or(0), name: (&*q.list).into(), what: q.what, from: From::Everything, checks: Vec::new(), sort: None, take: None, skip: None, by: Vec::new(), sums: Vec::new(), extrema: Vec::new(), set: Vec::new(), scale: q.scale, columns: Vec::new(), blank: Box::default(), given: 0, stores: Vec::new() };
        // Who is logged in is not in a list.
        plan.given = match q.what {
            What::LogIn => 4,
            What::LogOut | What::CleanLogins => 1,
            _ => 0,
        };
        if plan.given > 0 {
            return Ok(plan);
        }
        let found = &state.lists[list.ok_or_else(|| format!("there is no list `{}`", q.list))?];
        // The new values come first.
        let mut planner = Planner { shape: &found.shape, given: q.set.len() };
        plan.columns = q.columns.iter().map(|name| planner.cell(name)).collect::<Result<_, _>>()?;
        plan.blank = found.shape.fields.iter().map(Field::blank).collect();
        plan.set = q.set.iter().map(|name| planner.cell(name)).collect::<Result<_, _>>()?;
        if q.scale {
            if q.what != What::UpdateAll || plan.set.len() != 1 || found.shape.fields[plan.set[0]].kind != ColumnKind::Decimal {
                return Err("a computed update needs one Decimal field in a bulk update".into());
            }
        }
        let (first, stored) = match q.what {
            What::Add | What::Update => (1, &plan.columns[..]),
            _ => (0, &plan.set[..]),
        };
        plan.stores = stored.iter().enumerate().map(|(i, at)| (first + i, found.shape.fields[*at].clone())).collect();
        plan.given = match q.what {
            What::Add | What::Update => 1 + plan.columns.len(),
            What::Remove => 1,
            _ => 0,
        };
        if plan.given > 0 {
            return Ok(plan);
        }
        if let [Want::LoggedIn] = q.tests[..] {
            plan.from = From::Token;
            plan.given = 2;
            return Ok(plan);
        }
        plan.checks = q.tests.iter().map(|t| planner.check(t)).collect::<Result<_, _>>()?;
        plan.from = plan.best(&found.searches);
        if let Some((name, down)) = &q.sort {
            plan.sort = Some((planner.field(name)?, *down));
        }
        if q.what == What::Groups {
            let keys = if q.keys.is_empty() { std::slice::from_ref(&q.by) } else { &q.keys };
            plan.by = keys.iter().map(|name| planner.field(name)).collect::<Result<_, _>>()?;
            plan.sums = q.sums.iter().map(|name| planner.field(name)).collect::<Result<_, _>>()?;
            plan.extrema = q.extrema.iter().map(|(name, how)| Ok((planner.field(name)?, *how))).collect::<Result<_, String>>()?;
        }
        plan.take = match q.most {
            Most::All => None,
            Most::One => Some(Part::Whole(1)),
            Most::Given => Some(planner.next()),
        };
        plan.skip = q.skip.then(|| planner.next());
        plan.given = planner.given;
        Ok(plan)
    }

    /// Are these the values that it needs? The compiler knows that, and another computer can
    /// send anything.
    #[cfg_attr(not(feature = "own-server"), allow(dead_code))]
    pub fn fits(&self, values: &[Value]) -> Result<(), String> {
        if values.len() != self.given {
            return Err(format!("this needs {} values, and there are {}", self.given, values.len()));
        }
        for (at, field) in &self.stores {
            let right = match (&values[*at], field.kind) {
                // What is not a number is stored as nothing.
                (Value::Null, kind) => field.optional || kind == ColumnKind::Decimal,
                (Value::Whole(_), ColumnKind::Whole) | (Value::Real(_), ColumnKind::Decimal) | (Value::Boolean(_), ColumnKind::Boolean) => true,
                (Value::Text(_), kind) => !matches!(kind, ColumnKind::Whole | ColumnKind::Decimal | ColumnKind::Boolean),
                _ => false,
            };
            if !right {
                return Err(match values[*at] {
                    Value::Null => format!("`{}` in `{}` needs a value", field.name, self.name),
                    _ => format!("`{}` in `{}` is of another type", field.name, self.name),
                });
            }
        }
        Ok(())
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

    fn best(&self, searches: &[Search]) -> From {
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
        let usable = searches.iter().enumerate().filter_map(|(i, search)| {
            let values: Option<Vec<Part>> = search.fields.iter().map(|f| value(*f)).collect();
            values.filter(|v| !v.is_empty()).map(|values| (i, values))
        });
        // The one that says the most.
        usable.max_by_key(|(_, values)| values.len()).map_or(From::Everything, |(i, values)| From::Index(i, values))
    }

    /// Who has the token of this question, when it asks that.
    pub fn who(&self, state: &State, values: &[Value]) -> Option<i64> {
        let (From::Token, [Value::Text(token), Value::Whole(now)]) = (&self.from, values) else { return None };
        let login = state.logins.get(&**token).filter(|l| l.until > *now)?;
        (*login.list == *state.lists.get(self.list)?.shape.name).then_some(login.user)
    }

    /// Calls `on` for every item that it finds, or once with a number. `wait`: what is not in
    /// memory comes from the disk. Without it, this can stop halfway; asking the same list
    /// again then gives the same, from the start.
    pub fn run(&self, list: &List, who: Option<i64>, values: &[Value], wait: bool, on: &mut dyn FnMut(Row)) -> Result<(), Stop> {
        let many = |part: Option<Part>, none: usize| match part.map(|p| p.fixed(values)) {
            Some(View::Whole(n)) => usize::try_from(n).unwrap_or(0),
            _ => none,
        };
        let (take, skip) = (many(self.take, usize::MAX), many(self.skip, 0));
        let by = self.sort.filter(|(by, _)| !matches!(by, Part::Id));
        let load = match self.from {
            _ if !wait => Load::Never,
            // Only the newest ones, for example: that is asked often.
            From::Everything if by.is_some() || !self.checks.is_empty() || self.take.is_none() => Load::Room,
            _ => Load::Keep,
        };
        let each = |see: &mut dyn FnMut(Seen) -> bool| self.each(list, who, values, load, see);
        match self.what {
            What::Count => {
                let mut count = 0;
                each(&mut |_| {
                    count += 1;
                    true
                })?;
                on(Row::Number(count));
            }
            What::Any => {
                let mut any = false;
                each(&mut |_| {
                    any = true;
                    false
                })?;
                on(Row::Number(any.into()));
            }
            What::Groups => {
                let mut groups = Groups::default();
                each(&mut |item| {
                    groups.add(self, item);
                    true
                })?;
                if self.extrema.iter().any(|(_, how)| *how == Extremum::Average) {
                    each(&mut |item| {
                        groups.average(self, item);
                        true
                    })?;
                }
                groups.all.iter().for_each(|group| on(Row::Group(group)));
            }
            _ if take == 0 => {}
            _ => {
                let Some((by, down)) = by else {
                    let (mut skip, mut left) = (skip, take);
                    return each(&mut |item| {
                        if skip > 0 {
                            skip -= 1;
                            return true;
                        }
                        on(Row::Item(item, &self.columns));
                        left -= 1;
                        left > 0
                    });
                };
                let order = |a: Seen, b: Seen| {
                    let order = by.view(a, values).order(by.view(b, values));
                    (if down { order.reverse() } else { order }).then(a.id().cmp(&b.id()))
                };
                // Only the first ones stay, so there never are very many in memory.
                let end = skip.saturating_add(take);
                let full = end.saturating_mul(2).max(1000);
                let mut all: Vec<Arc<Item>> = Vec::new();
                let compare = |a: &Arc<Item>, b: &Arc<Item>| order(Seen::Item(a), Seen::Item(b));
                let shorten = |all: &mut Vec<Arc<Item>>| {
                    (end < all.len()).then(|| {
                        all.select_nth_unstable_by(end - 1, compare);
                        all.truncate(end);
                        all[end - 1].clone()
                    })
                };
                // What comes after this one is never in the answer.
                let mut worst = None;
                each(&mut |item| {
                    if worst.as_ref().is_some_and(|worst| order(item, Seen::Item(worst)).is_gt()) {
                        return true;
                    }
                    all.push(item.item());
                    if all.len() >= full {
                        worst = shorten(&mut all).or(worst.take());
                    }
                    true
                })?;
                shorten(&mut all);
                all.sort_unstable_by(compare);
                all.iter().skip(skip).for_each(|item| on(Row::Item(Seen::Item(item), &self.columns)));
            }
        }
        Ok(())
    }

    /// Calls `see` for everything that fits, until it gives `false`.
    fn each(&self, list: &List, who: Option<i64>, values: &[Value], load: Load, see: &mut dyn FnMut(Seen) -> bool) -> Result<(), Stop> {
        let down = matches!(self.sort, Some((Part::Id, true)));
        let mut look = |item: Seen| !self.checks.iter().all(|c| c.holds(item, values)) || see(item);
        let id = match &self.from {
            From::Everything => return list.walk(down, load, &mut look),
            From::Index(at, parts) => {
                let number = number_of(list.numbers, parts.iter().map(|p| p.fixed(values)));
                return list.search(*at, number, down, load, &mut look);
            }
            From::Id(id) => match id.fixed(values) {
                View::Whole(id) => Some(id),
                _ => None,
            },
            From::Token => who,
        };
        id.map_or(Ok(()), |id| list.with(id, load, &mut |item| _ = look(item)))
    }
}

/// Puts everything that is the same together.
#[derive(Default)]
struct Groups {
    keys: HashMap<Vec<GroupKey>, usize>,
    /// What is the same, how many there are, and the sums.
    all: Vec<Vec<Cell>>,
}

#[derive(PartialEq, Eq, Hash)]
enum GroupKey {
    Text(Box<str>),
    Whole(i64),
    Boolean(bool),
    Null,
}

impl Groups {
    fn key(plan: &Plan, item: Seen) -> Vec<GroupKey> {
        plan.by.iter().map(|part| match part.view(item, &[]) {
            View::Text(text) => GroupKey::Text(text.into()),
            View::Whole(n) => GroupKey::Whole(n),
            View::Boolean(b) => GroupKey::Boolean(b),
            View::Null | View::Real(_) => GroupKey::Null,
        }).collect()
    }

    fn add(&mut self, plan: &Plan, item: Seen) {
        let next = self.all.len();
        let at = *self.keys.entry(Self::key(plan, item)).or_insert(next);
        let count = plan.by.len();
        let first = count + 1;
        if at == next {
            let mut group: Vec<_> = plan.by.iter().map(|part| part.view(item, &[]).cell()).collect();
            group.push(Cell::Whole(0));
            group.resize(first + plan.sums.len() + plan.extrema.len(), Cell::Null);
            self.all.push(group);
        }
        let group = &mut self.all[at];
        if let Cell::Whole(n) = &mut group[count] {
            *n += 1;
        }
        for (sum, part) in group[first..].iter_mut().zip(&plan.sums) {
            *sum = match (&*sum, part.view(item, &[])) {
                (Cell::Null, number) => number.cell(),
                (Cell::Whole(a), View::Whole(b)) => Cell::Whole(a + b),
                (Cell::Real(a), View::Real(b)) => Cell::Real(a + b),
                // What is not a number is null, and that reads as 0.
                (same, _) => same.clone(),
            };
        }
        for (out, (part, how)) in group[first + plan.sums.len()..].iter_mut().zip(&plan.extrema) {
            let next = part.view(item, &[]);
            let order = match (next, View::of(out)) {
                (View::Real(a), View::Real(b)) => a.total_cmp(&b),
                (a, b) => a.order(b),
            };
            if *how != Extremum::Average && (matches!(out, Cell::Null)
                || (*how == Extremum::Lowest && order.is_lt())
                || (*how == Extremum::Highest && order.is_gt()))
            {
                *out = next.cell();
            }
        }
    }

    fn average(&mut self, plan: &Plan, item: Seen) {
        let at = self.keys[&Self::key(plan, item)];
        let group = &mut self.all[at];
        let count = View::of(&group[plan.by.len()]).real();
        let first = plan.by.len() + 1 + plan.sums.len();
        for (out, (part, how)) in group[first..].iter_mut().zip(&plan.extrema) {
            if *how == Extremum::Average {
                let sum = match *out { Cell::Real(n) => n, _ => 0.0 };
                *out = Cell::Real(sum + part.view(item, &[]).real() / count);
            }
        }
    }
}

impl Search {
    /// A number for what is in these fields.
    pub fn number(&self, numbers: Numbers, item: Seen) -> u64 {
        number_of(numbers, self.fields.iter().map(|f| item.view(*f)))
    }
}

/// Never change this: these numbers are in the files.
fn number_of<'a>(numbers: Numbers, views: impl Iterator<Item = View<'a>>) -> u64 {
    let mut adder = numbers.start();
    for view in views {
        match view {
            View::Whole(n) => adder.add(&n.to_le_bytes()),
            View::Text(text) => {
                adder.add(text.as_bytes());
                // So "ab" and "c" are not "a" and "bc".
                adder.add(&[0xFF]);
            }
            View::Boolean(b) => adder.add(&[b.into()]),
            // The compiler never asks for an index on these. They only have to be the same.
            View::Null | View::Real(_) => adder.add(&[0]),
        }
    }
    adder.end()
}

/// What a question gives.
#[derive(Clone, Copy)]
pub enum Row<'a> {
    #[doc(hidden)]
    #[allow(private_interfaces)]
    Item(Seen<'a>, &'a [usize]),
    #[doc(hidden)]
    Number(i64),
    #[doc(hidden)]
    #[allow(private_interfaces)]
    Group(&'a [Cell]),
}

impl Row<'_> {
    pub(super) fn len(&self) -> usize {
        match self {
            Row::Number(_) => 1,
            Row::Group(cells) => cells.len(),
            Row::Item(_, columns) => 1 + columns.len(),
        }
    }

    /// How many cells there are, and each of them.
    #[cfg(feature = "own-server")]
    pub(super) fn write(&self, out: &mut Vec<u8>) {
        super::wire::values(out, (0..self.len()).map(|i| self.view(i)));
    }

    pub(super) fn view(&self, i: usize) -> View<'_> {
        match self {
            Row::Number(n) => View::Whole(*n),
            Row::Group(cells) => View::of(&cells[i]),
            Row::Item(item, _) if i == 0 => View::Whole(item.id()),
            Row::Item(item, columns) => item.view(columns[i - 1]),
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
