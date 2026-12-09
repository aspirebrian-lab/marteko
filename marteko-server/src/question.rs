//! What a program asks its database, without the words of one kind of database.
//!
//! The compiler makes every [`Question`] while it compiles. Each kind of database turns
//! it into its own words (`sql.rs`), so one program works with all of them.

use std::borrow::Cow;

/// One list in the database.
pub struct Table {
    pub name: &'static str,
    /// Without `id`: every table has that.
    pub columns: &'static [Column],
    /// The fields that the program searches by, together.
    pub indexes: &'static [&'static [&'static str]],
    /// Does something that changes the database look for items here, by more than their id?
    pub searched: bool,
    /// Puts the first items in it, when the table is new.
    pub start: Option<Start>,
}

pub type Start = fn(&mut crate::database::First) -> Result<(), String>;

pub struct Column {
    pub name: &'static str,
    pub kind: ColumnKind,
    pub optional: bool,
}

/// One indexed step in a compiler-generated match over stored lists.
#[doc(hidden)]
pub struct MatchStep {
    pub table: &'static Table,
    pub field: &'static str,
    pub earlier: usize,
    pub earlier_field: &'static str,
    pub optional: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColumnKind {
    Whole,
    Decimal,
    Boolean,
    Text,
    /// Not a Text: what was stored as that can still be read.
    Password,
    /// A list of values or of another type, kept as JSON.
    List,
    /// A value of another type, kept as JSON.
    Type,
}

pub struct Question {
    pub what: What,
    pub table: &'static Table,
    /// All of them must be true.
    pub tests: &'static [Test],
    /// The field to sort by, and whether it is the other way around. Items that are equal
    /// stay in the order of their ids.
    pub sort: Option<(&'static str, bool)>,
    pub most: Most,
    /// The last value says how many to leave out.
    pub skip: bool,
    /// For [`What::Groups`]: the field that is the same in a group.
    pub by: &'static str,
    /// Multiple grouping keys, in projection order. Empty uses the original `by`.
    pub keys: &'static [&'static str],
    /// For [`What::Groups`]: the fields with numbers to put together.
    pub sums: &'static [&'static str],
    pub extrema: &'static [(&'static str, Extremum)],
    /// For [`What::UpdateAll`]: the fields that change. Their new values come first.
    pub set: &'static [&'static str],
    /// Scale one Decimal field by the first value, or check its range with `Any`.
    pub scale: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extremum {
    Lowest,
    Highest,
    Average,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    /// The items: the id first, and then the columns in the order of the table.
    Items,
    /// How many there are.
    Count,
    /// 1 when there is one, or else 0.
    Any,
    /// One row for each group: what is the same in it, how many items there are, and the
    /// sums. The group with the first item comes first.
    Groups,
    /// A new item. Its values are in the order of `Items`. When the id is null, the
    /// database gives it one.
    Add,
    /// The item with the id in the first value gets the other values.
    Update,
    /// The item with this id goes.
    Remove,
    /// Every item that fits gets new values in some of its fields.
    UpdateAll,
    /// Every item that fits goes.
    RemoveAll,
    /// For `login.rs`: a token, a list, an id in it, and until when.
    LogIn,
    /// This token is not good any more.
    LogOut,
    /// Every token that is too old goes.
    CleanLogins,
}

/// How many items, when more of them fit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Most {
    All,
    One,
    /// A value after those of the tests says it.
    Given,
}

/// Something that is true or not for an item. Every [`Side::Given`] is the next value.
pub enum Test {
    And(&'static Test, &'static Test),
    Or(&'static Test, &'static Test),
    Not(&'static Test),
    /// Both sides are of this kind. A field that can be missing is never here.
    Compare(Compare, Side, Side, ColumnKind),
    /// A Boolean field.
    Is(&'static str),
    /// The item whose token this is, when it is still good. Takes the token and the time.
    LoggedIn,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Compare {
    Is,
    IsNot,
    MoreThan,
    LessThan,
    AtLeast,
    AtMost,
    Contains,
    StartsWith,
}

#[derive(Clone, Copy)]
pub enum Side {
    Field(&'static str),
    Given,
    Whole(i64),
    Boolean(bool),
    /// A Text without anything in it.
    Empty,
}

impl Question {
    pub const fn new(what: What, table: &'static Table) -> Question {
        Question { what, table, tests: &[], sort: None, most: Most::All, skip: false, by: "", keys: &[], sums: &[], extrema: &[], set: &[], scale: false }
    }

    pub(crate) fn group_keys(&self) -> &[&str] {
        if self.keys.is_empty() { std::slice::from_ref(&self.by) } else { self.keys }
    }

    /// Does it only read?
    #[cfg(any(feature = "mongodb", feature = "sqlserver"))]
    pub(crate) fn reads(&self) -> bool {
        matches!(self.what, What::Items | What::Count | What::Any | What::Groups)
    }

    /// Does it ask for no items at all? Not every database understands that.
    pub(crate) fn asks_nothing(&self, values: &[Value]) -> bool {
        let at = values.len().checked_sub(1 + usize::from(self.skip));
        self.most == Most::Given && at.is_some_and(|at| matches!(values[at], Value::Whole(0)))
    }
}

impl Value<'_> {
    /// The same, without who gave it.
    #[cfg(feature = "screen")]
    pub(crate) fn kept(self) -> Value<'static> {
        match self {
            Value::Null => Value::Null,
            Value::Whole(n) => Value::Whole(n),
            Value::Real(n) => Value::Real(n),
            Value::Boolean(b) => Value::Boolean(b),
            Value::Text(text) => Value::Text(text.into_owned().into()),
        }
    }
}

/// Something that goes into the database.
#[derive(Debug, PartialEq)]
pub enum Value<'a> {
    Null,
    Whole(i64),
    Real(f64),
    Boolean(bool),
    Text(Cow<'a, str>),
}
