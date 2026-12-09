//! From the words that someone asks to a question for the database. It is the language of
//! Marteko, as far as the database can do it alone.

use marteko::json::Json;
use marteko_lang::Error;
use marteko_lang::error::closest;
use marteko_lang::parser::{Cmp, Expr, ExprKind, MathOp, Step, StepKind, Stmt, TextPart};
use marteko_lang::parser::words::{Words, parse_words};
use marteko_server::martekodb::{Asked, Query, Seen, Show, Term, Want, kind_name};
use marteko_server::{ColumnKind, Compare, Extremum, Field, Most, Password, Value, What};

pub fn read(text: &str, with: &[(String, Json)], lists: &[Seen]) -> Result<Asked, String> {
    let show = |e: Error| e.render("ask", text);
    let words = parse_words(text).map_err(show)?;
    asked(&words, with, lists).map_err(show)
}

fn err(at: &Expr, message: impl Into<String>) -> Error {
    Error::new(at.tok.line, at.tok.col, at.tok.len, message)
}

/// Someone asks something about this list.
struct Reader<'a> {
    list: &'a Seen,
    with: &'a [(String, Json)],
    query: Query,
    values: Vec<Value<'static>>,
}

/// One side of a comparison.
enum Side {
    Field(String, ColumnKind),
    Fixed(Json),
}

fn asked(words: &Words, with: &[(String, Json)], lists: &[Seen]) -> Result<Asked, Error> {
    let on = |list: &Expr, what: What| Reader::new(list, what, with, lists);
    let all = |r: &mut Reader| {
        r.query.columns = r.list.fields.iter().map(|f| f.0.clone()).collect();
        Show::Fields([("id".into(), 0)].into_iter().chain(r.query.columns.iter().cloned().zip(1..)).collect())
    };
    let nothing = Show::Fields(Vec::new());
    let (reader, show) = match words {
        Words::Query(list, steps) => {
            let mut r = on(list, What::Items)?;
            let show = match r.steps(steps)? {
                Some(show) => show,
                None => all(&mut r),
            };
            (r, show)
        }
        Words::Value(value) => match &value.kind {
            ExprKind::Count(list) => (on(list, What::Count)?, nothing),
            ExprKind::CountWhere(list, cond) => (on(list, What::Count)?.only(cond)?, nothing),
            ExprKind::Any(list, cond) => (on(list, What::Any)?.only(cond)?, nothing),
            ExprKind::Find(list, cond) => {
                let mut r = on(list, What::Items)?.only(cond)?;
                r.query.most = Most::One;
                let show = all(&mut r);
                (r, show)
            }
            _ => {
                return Err(err(value, "this is not a question for the database")
                    .help("ask something like `from pens`, `count of pens`, `any in pens where sold` or `find in pens where id is 1`"));
            }
        },
        Words::Change(Stmt::ChangeAll { list, wheres, sets, .. }) => {
            let mut r = on(list, if sets.is_empty() { What::RemoveAll } else { What::UpdateAll })?;
            for (field, tok, value) in sets {
                let at = Expr { kind: ExprKind::Name(field.clone()), tok: tok.clone() };
                let new = r.stored(&at, field, value)?;
                r.query.set.push(field.clone());
                r.values.push(new);
            }
            for cond in wheres {
                r = r.only(cond)?;
            }
            (r, nothing)
        }
        Words::Change(Stmt::Add { items, list, .. }) => {
            let mut r = on(list, What::Add)?;
            let [item] = &items[..] else {
                return Err(err(list, "this adds more than one item").help("add one at a time"));
            };
            r.add(item)?;
            (r, nothing)
        }
        Words::Change(_) => return Err(Error::new(1, 1, 1, "this is not a question for the database")),
    };
    Ok(Asked { query: reader.query, values: reader.values, show })
}

impl<'a> Reader<'a> {
    fn new(list: &Expr, what: What, with: &'a [(String, Json)], lists: &'a [Seen]) -> Result<Reader<'a>, Error> {
        let ExprKind::Name(name) = &list.kind else {
            return Err(err(list, "expected the name of a list here"));
        };
        let Some(found) = lists.iter().find(|l| l.name == *name) else {
            let e = err(list, format!("there is no list `{name}`, or you cannot use it"));
            return Err(match closest(name, lists.iter().map(|l| l.name.as_str())) {
                Some(other) => e.help(format!("did you mean `{other}`?")),
                None => e,
            });
        };
        Ok(Reader { list: found, with, query: Query::new(what, name), values: Vec::new() })
    }

    /// `None`: it gives the items as they are.
    fn steps(&mut self, steps: &[Step]) -> Result<Option<Show>, Error> {
        let not_now = |step: &Step, text: &str| Err(Error::new(step.tok.line, step.tok.col, step.tok.len, text));
        let mut show = None;
        let (mut take, mut skip) = (None, None);
        for step in steps {
            if show.is_some() {
                return not_now(step, "`select` comes last");
            }
            let cut = take.is_some() || skip.is_some();
            match &step.kind {
                StepKind::Where(cond) if !cut => self.test(cond)?,
                StepKind::Sort(key, how) if !cut && self.query.sort.is_none() => {
                    let (name, kind) = self.field(key)?;
                    if !matches!(kind, ColumnKind::Whole | ColumnKind::Decimal | ColumnKind::Text) {
                        return Err(err(key, format!("`{name}` is {}, and that has no order", kind_name(kind))));
                    }
                    if let Some((order, tok)) = how
                        && matches!(order.words(), "a to z" | "z to a") != (kind == ColumnKind::Text)
                    {
                        return Err(Error::new(tok.line, tok.col, tok.len, format!("`{}` does not fit `{name}`: that is {}", order.words(), kind_name(kind))));
                    }
                    self.query.sort = Some((name, how.as_ref().is_some_and(|(o, _)| o.descending())));
                }
                StepKind::Take(n) if take.is_none() => take = Some(self.count(n)?),
                StepKind::Skip(n) if !cut => skip = Some(self.count(n)?),
                StepKind::Select(what) => show = Some(self.select(what)?),
                StepKind::Group(fields, select) if !cut && self.query.sort.is_none() => show = Some(self.group(fields, select)?),
                StepKind::Distinct => return not_now(step, "the database cannot do `distinct` yet: use `group by`"),
                _ => return not_now(step, "this step comes too late: first `where`, then `sort by`, then `skip` and `take`"),
            }
        }
        if let Some(take) = take {
            self.query.most = Most::Given;
            self.values.push(take);
        }
        if let Some(skip) = skip {
            self.query.skip = true;
            self.values.push(skip);
        }
        Ok(show)
    }

    fn count(&self, n: &Expr) -> Result<Value<'static>, Error> {
        match self.fixed(n)?.and_then(|n| whole(&n)) {
            Some(n) => Ok(Value::Whole(n.max(0))),
            None => Err(err(n, "expected a whole number here")),
        }
    }

    /// `select colour`, or `select new Short with name colour`.
    fn select(&mut self, what: &Expr) -> Result<Show, Error> {
        if let ExprKind::New(_, None, given) = &what.kind {
            let fields = given.iter().map(|(name, _, value)| Ok((name.clone(), self.column(value)?)));
            return Ok(Show::Fields(fields.collect::<Result<_, Error>>()?));
        }
        Ok(Show::One(self.column(what)?))
    }

    /// Where this field comes in a row.
    fn column(&mut self, field: &Expr) -> Result<usize, Error> {
        let (name, _) = self.field(field)?;
        if name == "id" {
            return Ok(0);
        }
        Ok(1 + place(&mut self.query.columns, name))
    }

    /// `group by colour`, and then `select new ColourCount with colour colour, pens count of group`.
    fn group(&mut self, fields: &[Expr], select: &Expr) -> Result<Show, Error> {
        let mut keys = Vec::new();
        for by in fields {
            let (name, kind) = self.field(by)?;
            if !matches!(kind, ColumnKind::Whole | ColumnKind::Boolean | ColumnKind::Text) {
                return Err(err(by, format!("the database cannot group by {}", kind_name(kind))));
            }
            if keys.contains(&name) {
                return Err(err(by, format!("`{name}` is already in this group by")));
            }
            keys.push(name);
        }
        self.query.what = What::Groups;
        if keys.len() == 1 { self.query.by = keys[0].clone(); } else { self.query.keys.clone_from(&keys); }
        enum Column { First(usize), Extreme(usize) }
        let base = keys.len() + 1;
        let mut part = |value: &Expr| match &value.kind {
            ExprKind::Name(n) if keys.contains(n) => Ok(Column::First(keys.iter().position(|key| key == n).unwrap())),
            ExprKind::Count(of) if matches!(&of.kind, ExprKind::Name(n) if n == "group") => Ok(Column::First(keys.len())),
            ExprKind::Field(of, sum) if sum == "sum" => {
                let (name, kind) = self.field(of)?;
                if !matches!(kind, ColumnKind::Whole | ColumnKind::Decimal) || name == "id" {
                    return Err(err(of, format!("`sum of` needs a number, and `{name}` is {}", if name == "id" { "an Id" } else { kind_name(kind) })));
                }
                Ok(Column::First(base + place(&mut self.query.sums, name)))
            }
            ExprKind::Aggregate(how, field, list) if matches!(&list.kind, ExprKind::Name(n) if n == "group") => {
                let (name, kind) = self.field(field)?;
                if !matches!(kind, ColumnKind::Whole | ColumnKind::Decimal) || name == "id" {
                    return Err(err(field, "this aggregate needs a Number or Decimal field"));
                }
                let how = match how.as_str() {
                    "highest" => Extremum::Highest,
                    "lowest" => Extremum::Lowest,
                    "average" => Extremum::Average,
                    _ => return Err(err(value, "unknown group aggregate")),
                };
                let i = self.query.extrema.iter().position(|(field, op)| *field == name && *op == how)
                    .unwrap_or_else(|| {
                        self.query.extrema.push((name, how));
                        self.query.extrema.len() - 1
                    });
                Ok(Column::Extreme(i))
            }
            _ => Err(err(value, "the database cannot do this for a group").help("select a group key, count of group, or a numeric aggregate")),
        };
        let index = |column, sums| match column {
            Column::First(i) => i,
            Column::Extreme(i) => base + sums + i,
        };
        if let ExprKind::New(_, None, given) = &select.kind {
            let fields = given.iter().map(|(name, _, value)| Ok((name.clone(), part(value)?)))
                .collect::<Result<Vec<_>, Error>>()?;
            return Ok(Show::Fields(fields.into_iter().map(|(name, column)| (name, index(column, self.query.sums.len()))).collect()));
        }
        let column = part(select)?;
        Ok(Show::One(index(column, self.query.sums.len())))
    }

    // ------------------------------------------------------------------
    // Conditions
    // ------------------------------------------------------------------

    fn only(mut self, cond: &Expr) -> Result<Reader<'a>, Error> {
        self.test(cond)?;
        Ok(self)
    }

    fn test(&mut self, cond: &Expr) -> Result<(), Error> {
        match &cond.kind {
            // Apart, so it can use an index for each.
            ExprKind::And(a, b) => {
                self.test(a)?;
                self.test(b)?;
            }
            ExprKind::Bool(true) => {}
            _ => {
                let want = self.want(cond)?;
                self.query.tests.push(want);
            }
        }
        Ok(())
    }

    fn want(&mut self, cond: &Expr) -> Result<Want, Error> {
        Ok(match &cond.kind {
            ExprKind::And(a, b) => Want::And(Box::new(self.want(a)?), Box::new(self.want(b)?)),
            ExprKind::Or(a, b) => Want::Or(Box::new(self.want(a)?), Box::new(self.want(b)?)),
            ExprKind::Not(a) => Want::Not(Box::new(self.want(a)?)),
            ExprKind::Compare(how, a, b) => self.compare(cond, *how, a, b)?,
            ExprKind::IsEmpty(what, not) => {
                let (name, kind) = self.field(what)?;
                if kind != ColumnKind::Text {
                    return Err(err(what, format!("only a Text can be empty here, and `{name}` is {}", kind_name(kind))));
                }
                Want::Compare(if *not { Compare::IsNot } else { Compare::Is }, Term::Field(name), Term::Empty)
            }
            _ => match self.side(cond)? {
                Side::Field(name, ColumnKind::Boolean) => Want::Compare(Compare::Is, Term::Field(name), Term::Boolean(true)),
                Side::Fixed(Json::Bool(b)) => Want::Compare(Compare::Is, Term::Boolean(b), Term::Boolean(true)),
                _ => return Err(err(cond, "this is not a yes/no question").help("compare it with something, like `colour is \"red\"`")),
            },
        })
    }

    fn compare(&mut self, cond: &Expr, how: Cmp, a: &Expr, b: &Expr) -> Result<Want, Error> {
        let how = match how {
            Cmp::Is => Compare::Is,
            Cmp::IsNot => Compare::IsNot,
            Cmp::MoreThan => Compare::MoreThan,
            Cmp::LessThan => Compare::LessThan,
            Cmp::AtLeast => Compare::AtLeast,
            Cmp::AtMost => Compare::AtMost,
            Cmp::Contains => Compare::Contains,
            Cmp::StartsWith => Compare::StartsWith,
            Cmp::EndsWith => return Err(err(cond, "the database cannot do `ends with` yet")),
        };
        let (left, right) = (self.side(a)?, self.side(b)?);
        let kind = match (&left, &right) {
            (Side::Field(_, kind), _) | (_, Side::Field(_, kind)) => *kind,
            _ => return Err(err(cond, "this is the same for every item").help("compare a field of the list with something")),
        };
        match kind {
            ColumnKind::Whole | ColumnKind::Decimal | ColumnKind::Text | ColumnKind::Boolean => {}
            _ => return Err(err(cond, format!("the database cannot compare {}", kind_name(kind)))),
        }
        let words = matches!(how, Compare::Contains | Compare::StartsWith);
        let order = !words && !matches!(how, Compare::Is | Compare::IsNot);
        if (words && kind != ColumnKind::Text) || (order && kind == ColumnKind::Boolean) {
            return Err(err(cond, format!("this does not work for {}", kind_name(kind))));
        }
        // The values come in the same order as in the question.
        let mut term = |side: Side, at: &Expr| match side {
            Side::Field(name, other) if other == kind => Ok(Term::Field(name)),
            Side::Field(name, other) => Err(err(at, format!("`{name}` is {}, and the other side is {}", kind_name(other), kind_name(kind)))),
            Side::Fixed(value) => {
                self.values.push(value_of(&value, kind).ok_or_else(|| err(at, format!("this must be {}", kind_name(kind))))?);
                Ok(Term::Given)
            }
        };
        Ok(Want::Compare(how, term(left, a)?, term(right, b)?))
    }

    fn side(&self, expr: &Expr) -> Result<Side, Error> {
        if let Some(value) = self.fixed(expr)? {
            return Ok(Side::Fixed(value));
        }
        self.field(expr).map(|(name, kind)| Side::Field(name, kind))
    }

    fn field(&self, expr: &Expr) -> Result<(String, ColumnKind), Error> {
        let ExprKind::Name(name) = &expr.kind else {
            return Err(err(expr, "the database cannot do this").help("use a field of the list, or a fixed value"));
        };
        if name == "id" {
            return Ok((name.clone(), ColumnKind::Whole));
        }
        match self.list.fields.iter().find(|(n, ..)| n == name) {
            Some((_, kind, _)) => Ok((name.clone(), *kind)),
            None => {
                let e = err(expr, format!("`{}` has no field `{name}`, and it is not in `with`", self.list.name));
                let names = self.list.fields.iter().map(|f| f.0.as_str()).chain(self.with.iter().map(|w| w.0.as_str()));
                Err(match closest(name, names) {
                    Some(other) => e.help(format!("did you mean `{other}`?")),
                    None => e,
                })
            }
        }
    }

    /// The value of something that is the same for every item. `None`: it is not that.
    fn fixed(&self, expr: &Expr) -> Result<Option<Json>, Error> {
        Ok(Some(match &expr.kind {
            ExprKind::Number(n) => Json::Number(*n as f64),
            ExprKind::Decimal(n) => Json::Number(*n),
            ExprKind::Bool(b) => Json::Bool(*b),
            ExprKind::Text(parts) => {
                let mut text = String::new();
                for part in parts {
                    match part {
                        TextPart::Lit(part) => text.push_str(part),
                        TextPart::Expr(e) => match self.fixed(e)? {
                            Some(Json::String(part)) => text.push_str(&part),
                            Some(other) => text.push_str(&other.to_string()),
                            None => return Ok(None),
                        },
                    }
                }
                Json::String(text)
            }
            ExprKind::Name(name) => {
                let Some((_, value)) = self.with.iter().find(|(n, _)| n == name) else { return Ok(None) };
                if name == "id" || self.list.fields.iter().any(|f| f.0 == *name) {
                    return Err(err(expr, format!("`{name}` is in `with`, and it is also a field of `{}`", self.list.name))
                        .help(format!("give it another name in `with`, like `wanted_{name}`")));
                }
                value.clone()
            }
            ExprKind::Math(op, a, b) => {
                let (Some(Json::Number(a)), Some(Json::Number(b))) = (self.fixed(a)?, self.fixed(b)?) else { return Ok(None) };
                Json::Number(match op {
                    MathOp::Plus => a + b,
                    MathOp::Minus => a - b,
                    MathOp::Times => a * b,
                    MathOp::Divide => a / b,
                })
            }
            _ => return Ok(None),
        }))
    }

    // ------------------------------------------------------------------
    // Changes
    // ------------------------------------------------------------------

    /// The new value of a field.
    fn stored(&self, at: &Expr, name: &str, value: &Expr) -> Result<Value<'static>, Error> {
        if name == "id" {
            return Err(err(at, "the database gives every item its id"));
        }
        let (_, kind) = self.field(at)?;
        let Some(new) = self.fixed(value)? else {
            // Maybe there is a better reason.
            if matches!(value.kind, ExprKind::Name(_)) {
                self.field(value)?;
            }
            return Err(err(value, "the new value must be the same for every item").help("a value that is different for each item is something for a program, for now"));
        };
        let optional = self.list.fields.iter().any(|(n, _, optional)| n == name && *optional);
        if new.is_null() && optional {
            return Ok(Value::Null);
        }
        value_of(&new, kind).ok_or_else(|| err(value, format!("`{name}` must be {}", kind_name(kind))))
    }

    /// `new Pen with colour "red"`
    fn add(&mut self, item: &Expr) -> Result<(), Error> {
        let ExprKind::New(_, None, given) = &item.kind else {
            return Err(err(item, "expected a new item here").help("write it like `add new Pen with colour \"red\" to pens`"));
        };
        // The database makes the id.
        self.values.push(Value::Null);
        for (name, tok, _) in given {
            let at = Expr { kind: ExprKind::Name(name.clone()), tok: tok.clone() };
            self.field(&at)?;
        }
        for (name, _, optional) in &self.list.fields {
            let value = match given.iter().find(|(n, ..)| n == name) {
                Some((_, tok, value)) => self.stored(&Expr { kind: ExprKind::Name(name.clone()), tok: tok.clone() }, name, value)?,
                None if *optional => Value::Null,
                None => return Err(err(item, format!("`{name}` has no value")).help(format!("add it: `{name} ...`"))),
            };
            self.query.columns.push(name.clone());
            self.values.push(value);
        }
        if given.iter().any(|(n, ..)| n == "id") {
            return Err(err(item, "the database gives every item its id").help("leave `id` out"));
        }
        Ok(())
    }
}

/// Where this name is. Adds it when it is not there.
fn place(names: &mut Vec<String>, name: String) -> usize {
    names.iter().position(|n| *n == name).unwrap_or_else(|| {
        names.push(name);
        names.len() - 1
    })
}

fn whole(value: &Json) -> Option<i64> {
    value.as_f64().filter(|n| n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_992.0).map(|n| n as i64)
}

/// As the database stores it. `None`: it is of another kind.
fn value_of(value: &Json, kind: ColumnKind) -> Option<Value<'static>> {
    let text = |text: &str| Value::Text(text.to_string().into());
    Some(match (kind, value) {
        (ColumnKind::Whole, n) => Value::Whole(whole(n)?),
        (ColumnKind::Decimal, Json::Number(n)) => Value::Real(*n),
        (ColumnKind::Boolean, Json::Bool(b)) => Value::Boolean(*b),
        (ColumnKind::Text, Json::String(t)) => text(t),
        (ColumnKind::Password, Json::String(t)) => match Password::new(t).value() {
            Value::Text(t) => text(&t),
            _ => return None,
        },
        (ColumnKind::List, Json::Array(_)) | (ColumnKind::Type, Json::Object(_) | Json::String(_)) => text(&value.to_string()),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lists() -> Vec<Seen> {
        let field = |name: &str, kind, optional| (name.to_string(), kind, optional);
        vec![Seen {
            name: "pens".into(),
            fields: vec![
                field("colour", ColumnKind::Text, false),
                field("price", ColumnKind::Decimal, false),
                field("amount", ColumnKind::Whole, false),
                field("sold", ColumnKind::Boolean, false),
                field("note", ColumnKind::Text, true),
                field("secret", ColumnKind::Password, true),
            ],
        }]
    }

    fn with() -> Vec<(String, Json)> {
        vec![("wanted".into(), Json::from("red")), ("sold".into(), Json::Bool(true)), ("most".into(), Json::Number(3.0))]
    }

    fn ask(text: &str) -> Asked {
        read(text, &with(), &lists()).unwrap_or_else(|e| panic!("{e}"))
    }

    fn says(text: &str, part: &str) {
        let e = read(text, &with(), &lists()).err().unwrap_or_else(|| panic!("it works: {text}"));
        assert!(e.contains(part), "{e}");
    }

    fn field(name: &str) -> Term {
        Term::Field(name.into())
    }

    #[test]
    fn questions() {
        let a = ask("from pens");
        assert_eq!((a.query.what, a.query.columns.len(), a.values.len()), (What::Items, 6, 0));
        let a = ask("from pens\nwhere colour is wanted and price is more than 2\nsort by amount, highest first\nskip 2\ntake most\nselect colour");
        assert_eq!(a.query.tests, [Want::Compare(Compare::Is, field("colour"), Term::Given), Want::Compare(Compare::MoreThan, field("price"), Term::Given)]);
        assert_eq!(a.values, [Value::Text("red".into()), Value::Real(2.0), Value::Whole(3), Value::Whole(2)]);
        assert_eq!((a.query.sort, a.query.most, a.query.skip, a.query.columns), (Some(("amount".into(), true)), Most::Given, true, vec!["colour".into()]));
        assert_eq!(a.show, Show::One(1));
        assert_eq!(ask("from pens\nselect new Short with number id, name colour").show, Show::Fields(vec![("number".into(), 0), ("name".into(), 1)]));
        let a = ask("from pens\ngroup by colour\nselect new Count with pens count of group, total sum of price, colour colour");
        assert_eq!((a.query.what, a.query.by.as_str(), a.query.sums), (What::Groups, "colour", vec!["price".into()]));
        assert_eq!(a.show, Show::Fields(vec![("pens".into(), 1), ("total".into(), 2), ("colour".into(), 0)]));
        let a = ask("from pens\ngroup by colour, amount\nselect new Count with pens count of group, high highest of amount in group, low lowest of amount in group, mean average of amount in group, colour colour");
        assert_eq!(a.query.keys, ["colour", "amount"]);
        assert_eq!(a.query.extrema, [("amount".into(), Extremum::Highest), ("amount".into(), Extremum::Lowest), ("amount".into(), Extremum::Average)]);
        assert_eq!(a.show, Show::Fields(vec![("pens".into(), 2), ("high".into(), 3), ("low".into(), 4), ("mean".into(), 5), ("colour".into(), 0)]));
        let a = ask("count of pens where not colour is empty or 5 is less than amount");
        assert_eq!((a.query.what, a.query.tests.len(), a.values), (What::Count, 1, vec![Value::Whole(5)]));
        assert_eq!(ask("any in pens where colour starts with \"r{most}\"").values, [Value::Text("r3".into())]);
        assert_eq!(ask("find in pens where id is 1").query.most, Most::One);
    }

    #[test]
    fn changes() {
        let a = ask("from pens\nwhere colour is \"red\"\nset price to 5, note to wanted");
        assert_eq!((a.query.what, a.query.set), (What::UpdateAll, vec!["price".into(), "note".into()]));
        assert_eq!(a.values, [Value::Real(5.0), Value::Text("red".into()), Value::Text("red".into())]);
        let a = ask("from pens\nwhere true\nremove");
        assert_eq!((a.query.what, a.query.tests.len()), (What::RemoveAll, 0));
        let lists = lists();
        let a = read("add new Pen with colour \"red\", price 1, amount 2, sold false, secret \"hi\" to pens", &[], &lists).unwrap();
        assert_eq!(a.values[..6], [Value::Null, Value::Text("red".into()), Value::Real(1.0), Value::Whole(2), Value::Boolean(false), Value::Null]);
        // Nobody can read it any more.
        assert!(matches!(&a.values[6], Value::Text(t) if t.starts_with("pbkdf2")));
    }

    #[test]
    fn update_parameters_are_data_only() {
        let query = "from pens\nwhere colour is chosen\nset price to factor";
        let chosen = "first line\nsecond line";
        let allowed = [("chosen".into(), Json::from(chosen)), ("factor".into(), Json::Number(2.0))];
        let parsed = read(query, &allowed, &lists()).unwrap();
        assert_eq!(parsed.query.list, "pens");
        assert_eq!(parsed.query.set, ["price"]);
        assert_eq!(parsed.query.tests, [Want::Compare(Compare::Is, field("colour"), Term::Given)]);
        assert_eq!(parsed.values, [Value::Real(2.0), Value::Text(chosen.into())]);
        let wrong_type = [("chosen".into(), Json::from(chosen)), ("factor".into(), Json::from("2 units"))];
        assert!(read(query, &wrong_type, &lists()).is_err());
        assert!(read("from chosen", &allowed, &lists()).is_err());
    }

    #[test]
    fn mistakes() {
        says("from pen", "did you mean `pens`?");
        says("from pens\nwhere color is \"red\"", "did you mean `colour`?");
        says("from pens\nwhere colour is 5", "this must be Text");
        says("from pens\nwhere colour is amount", "`amount` is Whole Number");
        says("from pens\nwhere sold", "`sold` is in `with`");
        says("from pens\nwhere secret is \"x\"", "cannot compare Password");
        says("from pens\nwhere amount", "yes/no question");
        says("from pens\nwhere amount is 1.5", "must be Whole Number");
        says("from pens\nsort by colour, highest first", "does not fit `colour`");
        says("from pens\ntake 1\nwhere amount is 1", "comes too late");
        says("from pens\nset price to 1", "which ones must it change?");
        says("from pens\nwhere true\nset price to price * 2", "the same for every item");
        says("from pens\nwhere true\nset id to 1", "gives every item its id");
        says("add new Pen with colour \"red\" to pens", "`price` has no value");
        says("add new Pen with color \"red\" to pens", "did you mean `colour`?");
        says("from pens\nwhere true\nremove\nfrom pens\nwhere true\nremove", "second question");
        says("", "there is no question");
        says("print \"hi\"", "--> ask:1:");
        says(&"not ".repeat(10_000), "too long");
        // It does not break on something silly.
        says(&format!("from pens\nwhere {}amount is 1", "not ".repeat(900)), "inside each other");
        says(&format!("from pens\nwhere {}amount is 1", "count of ".repeat(450)), "inside each other");
        ask(&format!("from pens\nwhere amount is 1{}", " or amount is 1".repeat(240)));
        ask(&format!("from pens\nwhere amount is 1{}", "+1".repeat(490)));
        says(&format!("from pens\nwhere amount is 1{}", "+1".repeat(5_000)), "too long");
        says(&format!("from pens\nwhere colour is \"{{1{}}}\"", "+1".repeat(5_000)), "too long");
    }
}
