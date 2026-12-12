//! A [`Question`] in SQL. Every kind of database has its own words for some things.
//!
//! All of them must mean exactly what it means in Rust: a text is the same when all of
//! its letters are, and texts are in the order of their letters. Every value is apart from
//! the SQL, so it can never be read as SQL.

use std::fmt::Write;

use crate::question::{ColumnKind, Compare, Extremum, MatchStep, Most, Question, Side, Table, Test, What};

/// A program only has the kinds that its `app.settings` names.
#[cfg_attr(not(all(feature = "postgres", feature = "sqlserver", feature = "mongodb", feature = "own")), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Dialect {
    Sqlite,
    Postgres,
    SqlServer,
    /// Without SQL: see `mongodb.rs`.
    MongoDb,
    /// MartekoDB, also without SQL: see `own/`.
    Marteko,
}

use Dialect::*;

/// SQL, with what kind of value belongs in every open place.
pub(crate) struct Words {
    pub text: String,
    #[cfg_attr(not(any(feature = "postgres", feature = "sqlserver")), allow(dead_code))]
    pub kinds: Vec<ColumnKind>,
}

/// Who is logged in. Its name has a `:`, so no list can be called that.
pub(crate) const LOGINS: &str = "marteko:logins";

/// What every column is: not every database can say that.
pub(crate) const FIELDS: &str = "marteko:fields";

struct Writer<'a> {
    dialect: Dialect,
    table: &'a Table,
    kinds: Vec<ColumnKind>,
    returns_id: bool,
}

impl Dialect {
    pub(crate) fn match_words(self, first: &Table, steps: &[MatchStep]) -> String {
        let quoted = |name: &str| match self {
            SqlServer => format!("[{}]", name.replace(']', "]]")),
            _ => format!("\"{}\"", name.replace('"', "\"\"")),
        };
        let mut columns = Vec::new();
        let mut order = Vec::new();
        for (i, table) in std::iter::once(first).chain(steps.iter().map(|s| s.table)).enumerate() {
            order.push(format!("t{i}.{}", quoted("id")));
            columns.extend(std::iter::once("id").chain(table.columns.iter().map(|c| c.name))
                .map(|column| format!("t{i}.{}", quoted(column))));
        }
        let mut sql = format!("SELECT {} FROM {} AS t0", columns.join(", "), quoted(first.name));
        for (i, step) in steps.iter().enumerate() {
            let current = i + 1;
            let kind = if step.optional { "LEFT JOIN" } else { "JOIN" };
            let key = |alias, field: &str| format!("t{alias}.{}", quoted(field));
            let right = key(current, step.field);
            let earlier = key(step.earlier, step.earlier_field);
            // The stored Number decoder reads null as zero. Keep the
            // right-hand column bare so the database can use its index.
            let earlier = if step.earlier_field == "id" { earlier } else { format!("COALESCE({earlier}, 0)") };
            // A plain equality lets PostgreSQL and SQL Server use hash and merge joins.
            let normalized_right = matches!(self, Postgres | SqlServer) && step.field != "id";
            let right_key = if self == SqlServer
                && normalized_right
                && step.table.indexes.iter().any(|fields| *fields == [step.field])
                && step.table.columns.iter().any(|column| column.name == step.field
                    && column.kind == ColumnKind::Whole && !column.optional)
            {
                key(current, &format!("marteko:match:{}", step.field))
            } else if normalized_right {
                format!("COALESCE({right}, 0)")
            } else {
                right.clone()
            };
            write!(sql, " {kind} {} AS t{current} ON {right_key} = {earlier}", quoted(step.table.name)).unwrap();
            if step.field != "id" && !normalized_right {
                write!(sql, " OR ({right} IS NULL AND {earlier} = 0)").unwrap();
            }
        }
        write!(sql, " ORDER BY {}", order.join(", ")).unwrap();
        sql
    }

    /// The name that OpenTelemetry has for it.
    pub fn name(self) -> &'static str {
        match self {
            Sqlite => "sqlite",
            Postgres => "postgresql",
            SqlServer => "microsoft.sql_server",
            MongoDb => "mongodb",
            Marteko => "marteko",
        }
    }

    /// A name in SQL. A Marteko name has no quotes in it.
    pub fn quoted(self, name: &str) -> String {
        match self {
            SqlServer => format!("[{name}]"),
            _ => format!("\"{name}\""),
        }
    }

    /// The open place for value `n`, from 1.
    fn place(self, n: usize) -> String {
        match self {
            Sqlite => format!("?{n}"),
            Postgres => format!("${n}"),
            SqlServer => format!("@p{n}"),
            MongoDb | Marteko => unreachable!("it has no SQL"),
        }
    }

    /// A question without its values, for who watches the server.
    pub fn shown(self, q: &Question) -> String {
        #[cfg(feature = "mongodb")]
        if self == MongoDb {
            return crate::mongodb::words(q);
        }
        // It has no words of its own, and everyone knows these.
        let words = if self == Marteko { Sqlite } else { self };
        words.words(q, false).text
    }

    /// `own_id`: the id of a new item is not null. Only for [`What::Add`].
    pub fn words(self, q: &Question, own_id: bool) -> Words {
        self.write(q, own_id, true)
    }

    /// An insert whose generated id is not used by the program.
    #[cfg(any(feature = "postgres", feature = "sqlserver"))]
    pub fn words_without_id(self, q: &Question) -> Words {
        self.write(q, false, false)
    }

    fn write(self, q: &Question, own_id: bool, returns_id: bool) -> Words {
        let mut w = Writer { dialect: self, table: q.table, kinds: Vec::new(), returns_id };
        let text = w.question(q, own_id);
        Words { text, kinds: w.kinds }
    }
}

/// The column that SQL Server searches by instead of a long text.
pub(crate) fn hash_of(column: &str) -> String {
    format!("marteko:hash:{column}")
}

/// `SELECT messages`, for who watches the server.
pub(crate) fn name_of(q: &Question) -> String {
    let verb = match q.what {
        What::Items | What::Count | What::Any | What::Groups => "SELECT",
        What::Add | What::LogIn => "INSERT",
        What::Update | What::UpdateAll => "UPDATE",
        What::Remove | What::RemoveAll | What::LogOut | What::CleanLogins => "DELETE",
    };
    format!("{verb} {}", q.table.name)
}

impl Writer<'_> {
    fn given(&mut self, kind: ColumnKind) -> String {
        self.kinds.push(kind);
        self.dialect.place(self.kinds.len())
    }

    /// The id, and every column.
    fn fields(&self) -> impl Iterator<Item = (&'static str, ColumnKind)> {
        [("id", ColumnKind::Whole)].into_iter().chain(self.table.columns.iter().map(|c| (c.name, c.kind)))
    }

    fn question(&mut self, q: &Question, own_id: bool) -> String {
        let quoted = |name: &str| self.dialect.quoted(name);
        let (table, id, logins) = (quoted(q.table.name), quoted("id"), quoted(LOGINS));
        let (token, until) = (quoted("token"), quoted("until"));
        match q.what {
            What::Items => self.items(q, &table),
            What::Count => {
                let count = match self.dialect {
                    SqlServer => "COUNT_BIG",
                    _ => "COUNT",
                };
                format!("SELECT {count}(*) FROM {table}{}", self.all(q.tests))
            }
            What::Any => {
                let mut filter = self.all(q.tests);
                if q.scale {
                    let [column] = q.set else { unreachable!("a scale check has one column") };
                    let column = self.dialect.quoted(column);
                    let next = if filter.is_empty() { " WHERE " } else { " AND " };
                    write!(filter, "{next}(abs({column}) > 1e100 OR (abs({column}) < 1e-100 AND {column} <> 0))").unwrap();
                }
                let some = format!("EXISTS(SELECT 1 FROM {table}{filter})");
                match self.dialect {
                    Sqlite => format!("SELECT {some}"),
                    _ => format!("SELECT CASE WHEN {some} THEN 1 ELSE 0 END"),
                }
            }
            What::Groups => self.groups(q, &table),
            What::Add => self.add(own_id, &table),
            What::Update => {
                let id_is = format!("{id} = {}", self.given(ColumnKind::Whole));
                let set: Vec<String> = self.table.columns.iter()
                    .map(|c| format!("{} = {}", self.dialect.quoted(c.name), self.given(c.kind)))
                    .collect();
                format!("UPDATE {table} SET {} WHERE {id_is}", set.join(", "))
            }
            What::Remove => format!("DELETE FROM {table} WHERE {id} = {}", self.given(ColumnKind::Whole)),
            What::UpdateAll => {
                let set: Vec<String> = q.set.iter()
                    .filter_map(|name| self.table.columns.iter().find(|c| c.name == *name))
                    .map(|c| {
                        let column = self.dialect.quoted(c.name);
                        let parameter = self.given(c.kind);
                        let new = if q.scale { format!("{column} * {parameter}") } else { parameter };
                        format!("{column} = {new}")
                    })
                    .collect();
                format!("UPDATE {table} SET {}{}", set.join(", "), self.all(q.tests))
            }
            What::RemoveAll => format!("DELETE FROM {table}{}", self.all(q.tests)),
            What::LogIn => {
                let kinds = [ColumnKind::Text, ColumnKind::Text, ColumnKind::Whole, ColumnKind::Whole];
                let columns = [token, quoted("list"), quoted("user"), until].join(", ");
                let values = kinds.map(|k| self.given(k)).join(", ");
                format!("INSERT INTO {logins} ({columns}) VALUES ({values})")
            }
            What::LogOut => format!("DELETE FROM {logins} WHERE {token} = {}", self.given(ColumnKind::Text)),
            What::CleanLogins => format!("DELETE FROM {logins} WHERE {until} <= {}", self.given(ColumnKind::Whole)),
        }
    }

    fn add(&mut self, own_id: bool, table: &str) -> String {
        // The first value is the id, also when the database makes it.
        let fields: Vec<(String, String)> =
            self.fields().collect::<Vec<_>>().into_iter().map(|(n, k)| (self.dialect.quoted(n), self.given(k))).collect();
        let leave_out = usize::from(!own_id && self.dialect != Sqlite);
        let join = |of: fn(&(String, String)) -> &str| {
            fields[leave_out..].iter().map(of).collect::<Vec<_>>().join(", ")
        };
        let (columns, values) = (join(|f| &f.0), join(|f| &f.1));
        match self.dialect {
            Sqlite => format!("INSERT INTO {table} ({columns}) VALUES ({values})"),
            Postgres if columns.is_empty() => format!("INSERT INTO {table} DEFAULT VALUES{}", if self.returns_id { " RETURNING \"id\"" } else { "" }),
            Postgres => format!("INSERT INTO {table} ({columns}) VALUES ({values}){}", if self.returns_id { " RETURNING \"id\"" } else { "" }),
            SqlServer if columns.is_empty() => format!("INSERT INTO {table}{} DEFAULT VALUES", if self.returns_id { " OUTPUT INSERTED.[id]" } else { "" }),
            SqlServer => {
                let output = if self.returns_id { " OUTPUT INSERTED.[id]" } else { "" };
                let insert = format!("INSERT INTO {table} ({columns}){output} VALUES ({values})");
                if own_id {
                    format!("SET IDENTITY_INSERT {table} ON; {insert}; SET IDENTITY_INSERT {table} OFF")
                } else {
                    insert
                }
            }
            MongoDb | Marteko => unreachable!("it has no SQL"),
        }
    }

    fn items(&mut self, q: &Question, table: &str) -> String {
        let columns: Vec<String> = self.fields().map(|(n, _)| self.dialect.quoted(n)).collect();
        let columns = columns.join(", ");
        let tests = self.all(q.tests);
        let mut order = match q.sort {
            Some((name, down)) => self.order(name, down),
            None => String::new(),
        };
        if q.sort.is_none_or(|(name, _)| name != "id") {
            let comma = if order.is_empty() { "" } else { ", " };
            write!(order, "{comma}{}", self.dialect.quoted("id")).expect("a String takes everything");
        }
        let take = match q.most {
            Most::All => None,
            Most::One => Some("1".to_string()),
            Most::Given => Some(self.given(ColumnKind::Whole)),
        };
        let skip = q.skip.then(|| self.given(ColumnKind::Whole));
        // It thinks that this is slow with a small list, and then reads all of it.
        let seek = if self.dialect == SqlServer && self.in_one_index(q) { " WITH (FORCESEEK)" } else { "" };
        let rest = format!("FROM {table}{seek}{tests} ORDER BY {order}");
        match self.dialect {
            SqlServer => match (take, skip) {
                (None, None) => format!("SELECT {columns} {rest}"),
                (Some(take), None) => format!("SELECT TOP ({take}) {columns} {rest}"),
                (None, Some(skip)) => format!("SELECT {columns} {rest} OFFSET {skip} ROWS"),
                (Some(take), Some(skip)) => {
                    format!("SELECT {columns} {rest} OFFSET {skip} ROWS FETCH NEXT {take} ROWS ONLY")
                }
            },
            _ => {
                let mut out = format!("SELECT {columns} {rest}");
                match take {
                    Some(take) => write!(out, " LIMIT {take}").expect("a String takes everything"),
                    // SQLite has no OFFSET without it.
                    None if skip.is_some() && self.dialect == Sqlite => out.push_str(" LIMIT -1"),
                    None => {}
                }
                if let Some(skip) = skip {
                    write!(out, " OFFSET {skip}").expect("a String takes everything");
                }
                out
            }
        }
    }

    fn groups(&mut self, q: &Question, table: &str) -> String {
        let kind = |name: &str| self.fields().find(|(n, _)| *n == name).map(|(_, kind)| kind);
        let keys: Vec<_> = q.group_keys().iter().map(|name| {
            let column = self.dialect.quoted(name);
            match kind(name).and_then(|kind| kind.empty(self.dialect)) {
                Some(default) if *name != "id" => format!("COALESCE({column}, {default})"),
                _ => column,
            }
        }).collect();
        let mut same = keys.clone();
        if self.dialect == SqlServer {
            // SQL Server ignores spaces at the end without the length.
            same.extend(q.group_keys().iter().zip(&keys).filter(|(name, _)| kind(name) == Some(ColumnKind::Text))
                .map(|(_, key)| format!("DATALENGTH({key})")));
        }
        let count = if self.dialect == SqlServer { "COUNT_BIG" } else { "COUNT" };
        let mut columns = format!("{}, {count}(*)", keys.join(", "));
        for name in q.sums {
            let sum = format!("SUM({})", self.dialect.quoted(name));
            // Postgres makes a larger kind of number of it.
            let whole = self.dialect == Postgres && kind(name) == Some(ColumnKind::Whole);
            write!(columns, ", {sum}{}", if whole { "::bigint" } else { "" }).expect("a String takes everything");
        }
        for (name, how) in q.extrema {
            let column = self.dialect.quoted(name);
            let function = match how {
                Extremum::Lowest => "MIN",
                Extremum::Highest => "MAX",
                Extremum::Average => unreachable!("SQL averages use the exact application calculation"),
            };
            write!(columns, ", {function}(COALESCE({column}, 0))").unwrap();
        }
        let id = self.dialect.quoted("id");
        format!("SELECT {columns} FROM {table}{} GROUP BY {} ORDER BY MIN({id})", self.all(q.tests), same.join(", "))
    }

    /// The first items of one kind, in the order of their ids: an index on that kind has them
    /// next to each other, so nothing can be faster.
    fn in_one_index(&self, q: &Question) -> bool {
        let [Test::Compare(Compare::Is, Side::Field(field), Side::Given, _) | Test::Compare(Compare::Is, Side::Given, Side::Field(field), _)] = q.tests else {
            return false;
        };
        q.most != Most::All && q.sort.is_none_or(|(name, _)| name == "id") && self.table.indexes.contains(&&[*field][..])
    }

    fn order(&self, name: &str, down: bool) -> String {
        let column = self.dialect.quoted(name);
        let down = if down { " DESC" } else { "" };
        let kind = self.fields().find(|(n, _)| *n == name).map(|(_, kind)| kind);
        match (self.dialect, kind) {
            // What is not a number is null, and comes first. See `Compare`.
            (Postgres, Some(ColumnKind::Decimal)) => {
                format!("{column}{down} NULLS {}", if down.is_empty() { "FIRST" } else { "LAST" })
            }
            // It does not see spaces at the end.
            (SqlServer, Some(ColumnKind::Text)) => format!("{column}{down}, DATALENGTH({column}){down}"),
            _ => format!("{column}{down}"),
        }
    }

    /// ` WHERE ...`
    fn all(&mut self, tests: &[Test]) -> String {
        if tests.is_empty() {
            return String::new();
        }
        let tests: Vec<String> = tests.iter().map(|t| self.test(t)).collect();
        format!(" WHERE {}", tests.join(" AND "))
    }

    fn test(&mut self, test: &Test) -> String {
        match test {
            Test::And(a, b) => format!("({} AND {})", self.test(a), self.test(b)),
            Test::Or(a, b) => format!("({} OR {})", self.test(a), self.test(b)),
            Test::Not(a) => format!("(NOT {})", self.test(a)),
            Test::Is(field) => {
                let field = self.dialect.quoted(field);
                match self.dialect {
                    Postgres => field,
                    _ => format!("({field} <> 0)"),
                }
            }
            Test::Compare(how, a, b, kind) => {
                // A long text does not fit in an index of these, so its hash is there.
                if self.dialect != Sqlite
                    && let (Compare::Is, ColumnKind::Text) = (how, kind)
                    && let (Side::Field(field), Side::Given) | (Side::Given, Side::Field(field)) = (a, b)
                    && self.table.indexes.iter().any(|i| i.contains(field))
                {
                    let given = self.given(ColumnKind::Text);
                    return match self.dialect {
                        SqlServer => format!("([{}] = HASHBYTES('SHA2_256', {given}))", hash_of(field)),
                        // Two texts can have the same one here.
                        _ => format!("(hashtextextended(\"{field}\", 0) = hashtextextended({given}, 0) AND \"{field}\" = {given})"),
                    };
                }
                let (a, b) = (self.side(*a, *kind), self.side(*b, *kind));
                self.compare(*how, &a, &b, *kind)
            }
            Test::LoggedIn => {
                let d = self.dialect;
                format!(
                    "{} = (SELECT {} FROM {} WHERE {} = {} AND {} = '{}' AND {} > {})",
                    d.quoted("id"),
                    d.quoted("user"),
                    d.quoted(LOGINS),
                    d.quoted("token"),
                    self.given(ColumnKind::Text),
                    d.quoted("list"),
                    self.table.name,
                    d.quoted("until"),
                    self.given(ColumnKind::Whole),
                )
            }
        }
    }

    fn side(&mut self, side: Side, kind: ColumnKind) -> String {
        match side {
            Side::Field(name) => self.dialect.quoted(name),
            Side::Given => self.given(kind),
            Side::Whole(n) => n.to_string(),
            Side::Boolean(b) => match self.dialect {
                Postgres => b.to_string(),
                _ => i32::from(b).to_string(),
            },
            Side::Empty => "''".into(),
        }
    }

    fn compare(&self, how: Compare, a: &str, b: &str, kind: ColumnKind) -> String {
        let symbol = match how {
            Compare::Is => "=",
            Compare::IsNot => "<>",
            Compare::MoreThan => ">",
            Compare::LessThan => "<",
            Compare::AtLeast => ">=",
            Compare::AtMost => "<=",
            Compare::Contains | Compare::StartsWith => {
                let end = if how == Compare::Contains { "> 0" } else { "= 1" };
                // Where a text starts in another one: 1 is the first letter.
                return match self.dialect {
                    Sqlite => format!("(instr({a}, {b}) {end})"),
                    Postgres => format!("(strpos({a}, {b}) {end})"),
                    SqlServer if how == Compare::StartsWith => {
                        let start = format!("SUBSTRING({a}, 1, DATALENGTH({b}) / 2)");
                        format!("({start} = {b} COLLATE {BINARY} AND DATALENGTH({start}) = DATALENGTH({b}))")
                    }
                    // It does not find an empty text anywhere.
                    SqlServer => {
                        format!("(CHARINDEX({b}, {a} COLLATE {BINARY}) {end} OR DATALENGTH({b}) = 0)")
                    }
                    MongoDb | Marteko => unreachable!("it has no SQL"),
                };
            }
        };
        // Rust knows a Decimal that is not a number, and that is null in a database. It is
        // not the same as anything, and not more or less.
        if kind == ColumnKind::Decimal {
            let not = how == Compare::IsNot;
            return match self.dialect {
                Sqlite => format!("ifnull({a} {symbol} {b}, {})", i32::from(not)),
                Postgres => format!("coalesce({a} {symbol} {b}, {not})"),
                SqlServer => {
                    let symbol = if not { "=" } else { symbol };
                    let (yes, no) = if not { (0, 1) } else { (1, 0) };
                    format!("(CASE WHEN {a} {symbol} {b} THEN {yes} ELSE {no} END = 1)")
                }
                MongoDb | Marteko => unreachable!("it has no SQL"),
            };
        }
        let text = kind == ColumnKind::Text;
        match self.dialect {
            Postgres if text && !matches!(how, Compare::Is | Compare::IsNot) => {
                format!("({a} {symbol} {b} COLLATE \"C\")")
            }
            // It does not see spaces at the end, so it has to look at the lengths too.
            SqlServer if text => {
                let (a_size, b_size) = (format!("DATALENGTH({a})"), format!("DATALENGTH({b})"));
                let b = format!("{b} COLLATE {BINARY}");
                match how {
                    Compare::Is => format!("({a} = {b} AND {a_size} = {b_size})"),
                    Compare::IsNot => format!("({a} <> {b} OR {a_size} <> {b_size})"),
                    _ => {
                        let strict = &symbol[..1];
                        format!("({a} {strict} {b} OR ({a} = {b} AND {a_size} {symbol} {b_size}))")
                    }
                }
            }
            _ => format!("({a} {symbol} {b})"),
        }
    }
}

/// How SQL Server has to look at texts: letter by letter.
pub(crate) const BINARY: &str = "Latin1_General_100_BIN2";

#[cfg(test)]
#[path = "sql_tests.rs"]
mod tests;
