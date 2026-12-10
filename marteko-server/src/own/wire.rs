//! How an app and MartekoDB on another computer talk: HTTP, with the same bytes that are in the
//! files (`record.rs`). People ask it in words; an app does not, because a program can ask
//! more than the words can say, and this is exact and fast.
//!
//! There are no locks over the network. A unit stays with the app. When it reads something, it
//! sends what it did before that, and the server does that, reads, and undoes it. At the end
//! it sends everything. The server does all of it at once, unless something that the unit read
//! is different now: then it says so, and the unit starts again.

use crate::question::{ColumnKind, Compare, Extremum, Most, Value, What};

use super::query::{Look, Query, Term, Want};
use super::record::{self, Reader, number, text};
use super::view::View;

/// Every address has this in it, so an older app never gets an answer that it reads wrong.
pub(super) const UNIT: &str = "/app/1/unit";
pub(super) const IDS: &str = "/app/1/ids";
/// A copy of everything, piece by piece. The question is empty, or it has the name of the copy
/// and the number of the piece. The answer has the name, and the piece: nothing after the last.
pub(super) const BACKUP: &str = "/app/1/backup";
pub(super) const LISTS: &str = "/app/1/lists";
pub(super) const KIND: &str = "application/octet-stream";
/// Outside the tags used by single-table queries.
pub(super) const MATCH: u8 = 255;

/// So deep can tests be inside each other.
const DEEP: usize = 1000;

/// Never change the order of these three: an app and a server can be of different versions.
const WHATS: [What; 12] = [
    What::Items,
    What::Count,
    What::Any,
    What::Groups,
    What::Add,
    What::Update,
    What::Remove,
    What::UpdateAll,
    What::RemoveAll,
    What::LogIn,
    What::LogOut,
    What::CleanLogins,
];
const MOSTS: [Most; 3] = [Most::All, Most::One, Most::Given];
const COMPARES: [Compare; 8] = [
    Compare::Is,
    Compare::IsNot,
    Compare::MoreThan,
    Compare::LessThan,
    Compare::AtLeast,
    Compare::AtMost,
    Compare::Contains,
    Compare::StartsWith,
];

fn place<T: PartialEq>(all: &[T], one: &T) -> u8 {
    all.iter().position(|o| o == one).expect("all of them are there") as u8
}

fn texts(out: &mut Vec<u8>, all: &[String]) {
    number(out, all.len() as u64);
    all.iter().for_each(|t| text(out, t));
}

impl Query {
    pub(super) fn write(&self, out: &mut Vec<u8>) {
        out.push(place(&WHATS, &self.what));
        text(out, &self.list);
        texts(out, &self.columns);
        number(out, self.tests.len() as u64);
        self.tests.iter().for_each(|t| t.write(out));
        match &self.sort {
            None => out.push(0),
            Some((name, down)) => {
                out.push(1 + u8::from(*down));
                text(out, name);
            }
        }
        out.extend([place(&MOSTS, &self.most), self.skip.into()]);
        text(out, &self.by);
        texts(out, &self.sums);
        texts(out, &self.set);
        if !self.keys.is_empty() || !self.extrema.is_empty() {
            texts(out, &self.keys);
            number(out, self.extrema.len() as u64);
            for (field, how) in &self.extrema {
                text(out, field);
                out.push(match how { Extremum::Lowest => 0, Extremum::Highest => 1, Extremum::Average => 2 });
            }
        }
        // Old servers reject unknown trailing fields. Keep ordinary queries byte-for-byte
        // compatible and send this only for the new computed-update operation.
        if self.scale {
            out.push(1);
        }
    }

    pub(super) fn read(bytes: &[u8]) -> Option<Query> {
        let mut r = Reader(bytes);
        let mut query = Query {
            what: *WHATS.get(usize::from(r.byte()?))?,
            list: r.text()?.into(),
            columns: r.texts()?,
            tests: (0..r.count()?).map(|_| Want::read(&mut r, 0)).collect::<Option<_>>()?,
            sort: match r.byte()? {
                0 => None,
                down => Some((r.text()?.into(), down == 2)),
            },
            most: *MOSTS.get(usize::from(r.byte()?))?,
            skip: r.byte()? == 1,
            by: r.text()?.into(),
            keys: Vec::new(),
            sums: r.texts()?,
            extrema: Vec::new(),
            set: r.texts()?,
            scale: false,
        };
        if !r.0.is_empty() && query.what == What::Groups {
            query.keys = r.texts()?;
            query.extrema = (0..r.count()?).map(|_| {
                let field = r.text()?.into();
                let how = match r.byte()? {
                    0 => Extremum::Lowest,
                    1 => Extremum::Highest,
                    2 => Extremum::Average,
                    _ => return None,
                };
                Some((field, how))
            }).collect::<Option<_>>()?;
        }
        if !r.0.is_empty() {
            query.scale = r.byte()? == 1;
        }
        r.0.is_empty().then_some(query)
    }
}

impl Want {
    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Want::And(a, b) | Want::Or(a, b) => {
                out.push(if matches!(self, Want::And(..)) { 0 } else { 1 });
                a.write(out);
                b.write(out);
            }
            Want::Not(a) => {
                out.push(2);
                a.write(out);
            }
            Want::Compare(how, a, b) => {
                out.extend([3, place(&COMPARES, how)]);
                a.write(out);
                b.write(out);
            }
            Want::LoggedIn => out.push(4),
        }
    }

    fn read(r: &mut Reader, deep: usize) -> Option<Want> {
        if deep > DEEP {
            return None;
        }
        let next = |r: &mut Reader| Want::read(r, deep + 1).map(Box::new);
        Some(match r.byte()? {
            0 => Want::And(next(r)?, next(r)?),
            1 => Want::Or(next(r)?, next(r)?),
            2 => Want::Not(next(r)?),
            3 => Want::Compare(*COMPARES.get(usize::from(r.byte()?))?, Term::read(r)?, Term::read(r)?),
            4 => Want::LoggedIn,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computed_update_flag_roundtrips_and_old_queries_stay_unchanged() {
        let mut plain = Query::new(What::UpdateAll, "prices");
        plain.set.push("price".into());
        let mut bytes = Vec::new();
        plain.write(&mut bytes);
        assert_eq!(Query::read(&bytes), Some(plain));

        let mut scaled = Query::new(What::UpdateAll, "prices");
        scaled.set.push("price".into());
        scaled.scale = true;
        let mut bytes = Vec::new();
        scaled.write(&mut bytes);
        assert_eq!(bytes.last(), Some(&1));
        assert_eq!(Query::read(&bytes), Some(scaled));
    }
}

impl Term {
    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Term::Field(name) => {
                out.push(0);
                text(out, name);
            }
            Term::Given => out.push(1),
            Term::Whole(n) => {
                out.push(2);
                record::whole(out, *n);
            }
            Term::Boolean(b) => out.extend([3, (*b).into()]),
            Term::Empty => out.push(4),
        }
    }

    fn read(r: &mut Reader) -> Option<Term> {
        Some(match r.byte()? {
            0 => Term::Field(r.text()?.into()),
            1 => Term::Given,
            2 => Term::Whole(r.whole()?),
            3 => Term::Boolean(r.byte()? == 1),
            4 => Term::Empty,
            _ => return None,
        })
    }
}

/// How many there are, and each of them.
pub(super) fn values<'a>(out: &mut Vec<u8>, values: impl ExactSizeIterator<Item = View<'a>>) {
    number(out, values.len() as u64);
    values.for_each(|v| record::view(out, v));
}

impl<'a> Reader<'a> {
    fn texts(&mut self) -> Option<Vec<String>> {
        (0..self.count()?).map(|_| self.text().map(String::from)).collect()
    }

    /// Something with its length in front.
    pub fn piece(&mut self) -> Option<&'a [u8]> {
        let count = self.count()?;
        self.bytes(count)
    }

    pub fn values(&mut self) -> Option<Vec<Value<'a>>> {
        let count = self.count()?;
        (0..count).map(|_| Some(match self.cell()? {
            View::Null => Value::Null,
            View::Whole(n) => Value::Whole(n),
            View::Real(n) => Value::Real(n),
            View::Boolean(b) => Value::Boolean(b),
            View::Text(text) => Value::Text(text.into()),
        })).collect()
    }
}

/// One thing that a unit does.
pub(super) enum Step<'a> {
    /// Reads something. With what it saw before, in short, when this is not the first time.
    Ask(&'a [u8], Vec<Value<'a>>, Option<u64>),
    /// `true`: the server gave the id before. `false`: the program chose it, or there is none.
    Add(&'a [u8], Vec<Value<'a>>, bool),
    Change(&'a [u8], Vec<Value<'a>>),
}

/// A unit, or a part of it.
pub(super) struct Unit<'a> {
    /// Which server the app thinks that this is: another one after every start.
    pub server: u64,
    /// The app asked this before, and did not hear whether it worked.
    pub again: bool,
    /// Two with the same name are the same unit.
    pub name: [u8; 16],
    /// Nothing that it read can be different while this is the version.
    pub version: u64,
    /// Everything is stored at the end. If not, nothing is.
    pub ends: bool,
    pub steps: Vec<Step<'a>>,
}

/// What is in front of the steps.
pub(super) fn head(server: u64, again: bool, name: [u8; 16], version: u64, ends: bool) -> Vec<u8> {
    let mut out = server.to_le_bytes().to_vec();
    out.push(again.into());
    out.extend(name);
    number(&mut out, version);
    out.push(ends.into());
    out
}

/// What kind of step it is, and its question with the length in front.
pub(super) const ASK: u8 = 0;
pub(super) const ASKED: u8 = 1;
pub(super) const ADD: u8 = 2;
pub(super) const CHANGE: u8 = 3;
/// An item that has an id from [`IDS`].
pub(super) const ADD_GIVEN: u8 = 4;

impl<'a> Unit<'a> {
    pub fn read(bytes: &'a [u8]) -> Option<Unit<'a>> {
        let mut r = Reader(bytes);
        let mut unit = Unit {
            server: u64::from_le_bytes(*r.bytes(8)?.first_chunk()?),
            again: r.byte()? == 1,
            name: *r.bytes(16)?.first_chunk()?,
            version: r.number()?,
            ends: r.byte()? == 1,
            steps: Vec::new(),
        };
        while !r.0.is_empty() {
            let kind = r.byte()?;
            let (query, values) = (r.piece()?, r.values()?);
            unit.steps.push(match kind {
                ASK => Step::Ask(query, values, None),
                ASKED => Step::Ask(query, values, Some(u64::from_le_bytes(*r.bytes(8)?.first_chunk()?))),
                ADD | ADD_GIVEN => Step::Add(query, values, kind == ADD_GIVEN),
                CHANGE => Step::Change(query, values),
                _ => return None,
            });
        }
        Some(unit)
    }
}

/// The lists of an app.
pub(super) fn write_looks(out: &mut Vec<u8>, looks: &[Look]) {
    number(out, looks.len() as u64);
    for look in looks {
        record::shape(out, &look.shape);
        number(out, look.searches.len() as u64);
        look.searches.iter().for_each(|names| texts(out, names));
    }
}

pub(super) fn read_looks(r: &mut Reader) -> Option<Vec<Look>> {
    let count = r.count()?;
    (0..count).map(|_| {
        let shape = r.shape()?;
        let count = r.count()?;
        Some(Look { shape, searches: (0..count).map(|_| r.texts()).collect::<Option<_>>()? })
    }).collect()
}

/// How an app writes the kind of a field, for a message.
pub fn kind_name(kind: ColumnKind) -> &'static str {
    match kind {
        ColumnKind::Whole => "Whole Number",
        ColumnKind::Decimal => "Decimal",
        ColumnKind::Boolean => "Boolean",
        ColumnKind::Text => "Text",
        ColumnKind::Password => "Password",
        ColumnKind::List => "List",
        ColumnKind::Type => "another type",
    }
}
