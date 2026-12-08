//! An item, as someone sees it: in memory, or as it is on the disk.

use std::cmp::Ordering;
use std::sync::Arc;

use super::part::Map;
use super::record::Reader;
use super::state::{Cell, Item};
use crate::question::Value;

impl<'a> From<&'a Value<'_>> for View<'a> {
    fn from(value: &'a Value) -> View<'a> {
        View::given(value)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum View<'a> {
    Null,
    Whole(i64),
    Real(f64),
    Boolean(bool),
    Text(&'a str),
}

impl<'a> View<'a> {
    pub fn of(cell: &'a Cell) -> View<'a> {
        match cell {
            Cell::Null => View::Null,
            Cell::Whole(n) => View::Whole(*n),
            Cell::Real(n) => View::Real(*n),
            Cell::Boolean(b) => View::Boolean(*b),
            Cell::Text(text) => View::Text(text),
        }
    }

    pub fn given(value: &'a Value) -> View<'a> {
        match value {
            Value::Null => View::Null,
            Value::Whole(n) => View::Whole(*n),
            Value::Real(n) => View::Real(*n),
            Value::Boolean(b) => View::Boolean(*b),
            Value::Text(text) => View::Text(text),
        }
    }

    pub fn cell(self) -> Cell {
        match self {
            View::Null => Cell::Null,
            View::Whole(n) => Cell::Whole(n),
            View::Real(n) => Cell::Real(n),
            View::Boolean(b) => Cell::Boolean(b),
            View::Text(text) => Cell::Text(text.into()),
        }
    }

    pub fn value(self) -> Value<'static> {
        match self {
            View::Null => Value::Null,
            View::Whole(n) => Value::Whole(n),
            View::Real(n) => Value::Real(n),
            View::Boolean(b) => Value::Boolean(b),
            View::Text(text) => Value::Text(text.to_string().into()),
        }
    }

    pub fn real(self) -> f64 {
        match self {
            View::Whole(n) => n as f64,
            View::Real(n) => n,
            _ => f64::NAN,
        }
    }

    /// `None`: one of them is not a number.
    pub fn compare(self, other: View) -> Option<Ordering> {
        match (self, other) {
            (View::Whole(a), View::Whole(b)) => Some(a.cmp(&b)),
            (View::Text(a), View::Text(b)) => Some(a.cmp(b)),
            (View::Boolean(a), View::Boolean(b)) => Some(a.cmp(&b)),
            (a, b) => a.real().partial_cmp(&b.real()),
        }
    }

    /// For `sort by`: what is missing, or is not a number, comes first.
    pub fn order(self, other: View) -> Ordering {
        match (self, other) {
            (View::Null, View::Null) => Ordering::Equal,
            (View::Null, _) => Ordering::Less,
            (_, View::Null) => Ordering::Greater,
            (a, b) => a.compare(b).unwrap_or(Ordering::Equal),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Seen<'a> {
    Item(&'a Arc<Item>),
    /// The cells, as `record.rs` writes them. Whoever makes this, knows that they are right.
    Raw(i64, &'a [u8], &'a Map),
}

impl<'a> Seen<'a> {
    pub fn id(self) -> i64 {
        match self {
            Seen::Item(item) => item.id,
            Seen::Raw(id, ..) => id,
        }
    }

    pub fn view(self, at: usize) -> View<'a> {
        match self {
            Seen::Item(item) => View::of(&item.cells[at]),
            Seen::Raw(_, bytes, map) => {
                let (from, none) = match &map.fields {
                    None => (Some(at), &Cell::Null),
                    Some(fields) => (fields[at].0, &fields[at].1),
                };
                match from.and_then(|at| Reader(bytes).view(at)) {
                    None | Some(View::Null) => View::of(none),
                    Some(view) => view,
                }
            }
        }
    }

    pub fn item(self) -> Arc<Item> {
        match self {
            Seen::Item(item) => item.clone(),
            Seen::Raw(id, _, map) => {
                let count = map.fields.as_ref().map_or(map.width, Vec::len);
                Arc::new(Item { id, cells: (0..count).map(|at| self.view(at).cell()).collect() })
            }
        }
    }
}
