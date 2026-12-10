//! A question for MartekoDB. The compiler makes some of them ([`Question`]), others come from
//! another computer (`wire.rs`), and people write them as text. All of them become this.

use marteko::json::Json;

use crate::question::{Column, ColumnKind, Compare, Extremum, Most, Question, Side, Table, Test, Value, What};

use super::state::{Field, Shape};

/// The same as [`Question`], without a program that it belongs to.
#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub what: What,
    pub list: String,
    /// The fields that it gives or stores, after the id.
    pub columns: Vec<String>,
    /// All of them must be true.
    pub tests: Vec<Want>,
    pub sort: Option<(String, bool)>,
    pub most: Most,
    pub skip: bool,
    pub by: String,
    pub keys: Vec<String>,
    pub sums: Vec<String>,
    pub extrema: Vec<(String, Extremum)>,
    pub set: Vec<String>,
    /// Multiply one Decimal field by the first value in a bulk update.
    pub scale: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Want {
    And(Box<Want>, Box<Want>),
    Or(Box<Want>, Box<Want>),
    Not(Box<Want>),
    Compare(Compare, Term, Term),
    LoggedIn,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Term {
    Field(String),
    /// The next value.
    Given,
    Whole(i64),
    Boolean(bool),
    /// A Text without anything in it.
    Empty,
}

impl Query {
    pub fn new(what: What, list: &str) -> Query {
        Query {
            what,
            list: list.into(),
            columns: Vec::new(),
            tests: Vec::new(),
            sort: None,
            most: Most::All,
            skip: false,
            by: String::new(),
            keys: Vec::new(),
            sums: Vec::new(),
            extrema: Vec::new(),
            set: Vec::new(),
            scale: false,
        }
    }
}

fn texts(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

impl From<&Question> for Query {
    fn from(q: &Question) -> Query {
        Query {
            columns: q.table.columns.iter().map(|c| c.name.into()).collect(),
            tests: q.tests.iter().map(Want::from).collect(),
            sort: q.sort.map(|(name, down)| (name.into(), down)),
            most: q.most,
            skip: q.skip,
            by: q.by.into(),
            keys: texts(q.keys),
            sums: texts(q.sums),
            extrema: q.extrema.iter().map(|(name, how)| ((*name).into(), *how)).collect(),
            set: texts(q.set),
            scale: q.scale,
            ..Query::new(q.what, q.table.name)
        }
    }
}

impl From<&Test> for Want {
    fn from(test: &Test) -> Want {
        let want = |test: &Test| Box::new(Want::from(test));
        match test {
            Test::And(a, b) => Want::And(want(a), want(b)),
            Test::Or(a, b) => Want::Or(want(a), want(b)),
            Test::Not(a) => Want::Not(want(a)),
            Test::Compare(how, a, b, _) => Want::Compare(*how, (*a).into(), (*b).into()),
            Test::Is(name) => Want::Compare(Compare::Is, Term::Field(name.to_string()), Term::Boolean(true)),
            Test::LoggedIn => Want::LoggedIn,
        }
    }
}

impl From<Side> for Term {
    fn from(side: Side) -> Term {
        match side {
            Side::Field(name) => Term::Field(name.into()),
            Side::Given => Term::Given,
            Side::Whole(n) => Term::Whole(n),
            Side::Boolean(b) => Term::Boolean(b),
            Side::Empty => Term::Empty,
        }
    }
}

/// What someone asks in words.
pub struct Asked {
    pub query: Query,
    pub values: Vec<Value<'static>>,
    pub show: Show,
}

/// What someone gets to see of each row: the places of some values in it. The id is 0, and then
/// come the columns. For a group it is what is the same, how many there are, and the sums.
#[derive(Debug, PartialEq)]
pub enum Show {
    /// An object, with these names.
    Fields(Vec<(String, usize)>),
    /// Only this value.
    One(usize),
}

/// A list, as someone who asks something in words sees it.
pub struct Seen {
    pub name: String,
    /// The name, the kind, and whether it is optional.
    pub fields: Vec<(String, ColumnKind, bool)>,
}

/// Turns words into a question. `with`: the values that someone gives with them.
pub type Words = fn(&str, &[(String, Json)], &[Seen]) -> Result<Asked, String>;

/// What a program wants a list to look like, and what it searches by.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Look {
    pub shape: Shape,
    pub searches: Vec<Vec<String>>,
}

impl From<&Table> for Look {
    fn from(table: &Table) -> Look {
        let field = |c: &Column| Field { name: c.name.into(), kind: c.kind, optional: c.optional, gone: false };
        Look {
            shape: Shape { name: table.name.into(), fields: table.columns.iter().map(field).collect() },
            searches: table.indexes.iter().map(|names| texts(names)).collect(),
        }
    }
}

impl Look {
    pub fn all(tables: &[Table]) -> Vec<Look> {
        tables.iter().map(Look::from).collect()
    }
}
