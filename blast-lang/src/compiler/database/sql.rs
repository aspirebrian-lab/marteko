//! Questions about a list of the database, in SQL.
//!
//! Everything is checked by the normal code first, so an error is the same as for
//! any other list. Then each `where`, `sort by`, `take` and `skip` goes into SQL as
//! long as it means exactly the same there. At the first one that does not fit,
//! Rust goes on with what SQL found.
//!
//! Which fields a program searches by is known here too, so the compiler also says
//! which indexes the database needs.

use super::super::*;
use super::DATA;

/// A piece of SQL. Every value that comes from the program is a `?`, so it can
/// never be read as SQL.
#[derive(Default)]
struct Sql {
    text: String,
    /// Rust code for each `?`.
    values: Vec<String>,
}

impl Sql {
    fn new(text: impl Into<String>) -> Sql {
        Sql { text: text.into(), values: Vec::new() }
    }

    /// Rust code for a call with this question.
    fn ask(&self, function: &str) -> String {
        format!("self.{DATA}.{function}({:?}, &[{}])", self.text, self.values.join(", "))
    }
}

/// Rust code for the items that SQL finds, their type, and the steps that are left.
type InSql<'a> = (String, Type, &'a [Step]);

/// One side of a comparison.
enum Side {
    /// A field of the item.
    Column(String),
    /// Something that is the same for every item.
    Fixed(Sql),
}

impl Side {
    fn sql(self) -> Sql {
        match self {
            Side::Column(name) => Sql::new(quoted(&name)),
            Side::Fixed(sql) => sql,
        }
    }
}

/// A name in SQL. A BLAST name has no quotes in it.
fn quoted(name: &str) -> String {
    format!("\"{name}\"")
}

/// The Rust code for one `?`.
fn value(code: &str) -> String {
    format!("::blast_server::Field::value(&{code})")
}

/// `a and b and c`, apart.
fn parts<'a>(cond: &'a Expr, out: &mut Vec<&'a Expr>) {
    if let ExprKind::And(x, y) = &cond.kind {
        parts(x, out);
        parts(y, out);
    } else {
        out.push(cond);
    }
}

impl Compiler {
    /// Is this expression a list of the database? Gives its name, and the type of
    /// what is in it.
    fn stored_list(&self, expr: &Expr) -> Option<(String, String)> {
        let ExprKind::Name(n) = &expr.kind else {
            return None;
        };
        let var = self.lookup(n).filter(|v| v.table)?;
        self.index.see_var(&expr.tok, n, var);
        self.list_named(n).cloned()
    }

    fn select_from(&self, list: &str, item: &str) -> String {
        let fields = self.stored_fields(item);
        let columns: Vec<String> = fields.iter().map(|(n, _)| quoted(n)).collect();
        format!("SELECT {} FROM {}", columns.join(", "), quoted(list))
    }

    /// Rust code that reads the whole list.
    pub(super) fn everything(&self, list: &str, item: &str) -> String {
        let text = self.select_from(list, item) + " ORDER BY \"id\"";
        Sql::new(text).ask(&format!("select::<{item}>"))
    }

    // ------------------------------------------------------------------
    // Conditions
    // ------------------------------------------------------------------

    /// One side of a comparison, if it fits in SQL. `v` is the Rust name of the
    /// item, whose fields are in scope now.
    fn side(&mut self, expr: &Expr, v: &str, want: Option<&Type>) -> Option<(Side, Type)> {
        let (code, ty) = match &expr.kind {
            ExprKind::Number(_) | ExprKind::Bool(_) | ExprKind::Decimal(_) => {
                let (code, ty) = self.expr(expr, want).ok()?;
                // A fixed number is part of the question itself.
                let text = match &expr.kind {
                    ExprKind::Number(n) if ty != Type::Decimal => Some(n.to_string()),
                    ExprKind::Bool(b) => Some(i32::from(*b).to_string()),
                    _ => None,
                };
                if let Some(text) = text {
                    return Some((Side::Fixed(Sql::new(text)), ty));
                }
                (code, ty)
            }
            ExprKind::Text(parts) => {
                let mut inside = parts.iter().filter_map(|p| match p {
                    TextPart::Lit(_) => None,
                    TextPart::Expr(e) => Some(e),
                });
                if !inside.all(|e| self.borrowable(e).is_some_and(|(path, _)| !of_item(&path, v))) {
                    return None;
                }
                self.expr(expr, want).ok()?
            }
            ExprKind::Name(_) | ExprKind::Field(..) => {
                let (path, ty) = self.borrowable(expr)?;
                if of_item(&path, v) {
                    // Only a field of the item itself, and not one of something in it.
                    let (ExprKind::Name(name) | ExprKind::Field(_, name)) = &expr.kind else {
                        return None;
                    };
                    let field = ident(name);
                    let own = path == format!("{v}.{field}") || path == format!("(*{v}).{field}");
                    return (own && ty.printable()).then(|| (Side::Column(name.clone()), ty));
                }
                (path, ty)
            }
            _ => return None,
        };
        let fixed = Sql { text: "?".into(), values: vec![value(&code)] };
        ty.printable().then_some((Side::Fixed(fixed), ty))
    }

    /// A condition in SQL. `None` when Rust has to look at every item. A field that
    /// can be missing never gets here, so every part is true or false.
    fn sql_condition(&mut self, cond: &Expr, v: &str) -> Option<Sql> {
        match &cond.kind {
            ExprKind::And(x, y) | ExprKind::Or(x, y) => {
                let word = if matches!(cond.kind, ExprKind::And(..)) { "AND" } else { "OR" };
                let (x, y) = (self.sql_condition(x, v)?, self.sql_condition(y, v)?);
                Some(Sql {
                    text: format!("({} {word} {})", x.text, y.text),
                    values: [x.values, y.values].concat(),
                })
            }
            ExprKind::Not(x) => {
                let x = self.sql_condition(x, v)?;
                Some(Sql { text: format!("(NOT {})", x.text), ..x })
            }
            ExprKind::Compare(op, left, right) => {
                let (left, lty) = self.side(left, v, None)?;
                let (right, rty) = self.side(right, v, Some(&lty))?;
                if lty != rty {
                    return None;
                }
                let (left, right) = (left.sql(), right.sql());
                let (l, r) = (left.text, right.text);
                let text = match op {
                    Cmp::Is => format!("({l} = {r})"),
                    Cmp::IsNot => format!("({l} <> {r})"),
                    Cmp::MoreThan => format!("({l} > {r})"),
                    Cmp::LessThan => format!("({l} < {r})"),
                    Cmp::AtLeast => format!("({l} >= {r})"),
                    Cmp::AtMost => format!("({l} <= {r})"),
                    // `instr` says where a text starts: 1 is the first letter.
                    Cmp::Contains => format!("(instr({l}, {r}) > 0)"),
                    Cmp::StartsWith => format!("(instr({l}, {r}) = 1)"),
                    Cmp::EndsWith => return None,
                };
                // Rust knows a Decimal that is not a number, and SQL makes that null:
                // it is not the same as anything, and not more or less.
                let text = match lty {
                    Type::Decimal => format!("ifnull({text}, {})", i32::from(*op == Cmp::IsNot)),
                    _ => text,
                };
                Some(Sql { text, values: [left.values, right.values].concat() })
            }
            ExprKind::IsEmpty(x, negated) => match self.side(x, v, None)? {
                (Side::Column(name), Type::Text) => {
                    let symbol = if *negated { "<>" } else { "=" };
                    Some(Sql::new(format!("({} {symbol} '')", quoted(&name))))
                }
                _ => None,
            },
            ExprKind::Name(_) | ExprKind::Field(..) => match self.side(cond, v, None)? {
                (Side::Column(name), Type::Boolean) => Some(Sql::new(format!("({} <> 0)", quoted(&name)))),
                _ => None,
            },
            _ => None,
        }
    }

    /// The field in `channel_id is channel`.
    fn searched_field(&mut self, cond: &Expr, v: &str) -> Option<(String, Type)> {
        let ExprKind::Compare(Cmp::Is, left, right) = &cond.kind else {
            return None;
        };
        let (left, ty) = self.side(left, v, None)?;
        let (right, _) = self.side(right, v, Some(&ty))?;
        match (left, right) {
            (Side::Column(name), Side::Fixed(_)) | (Side::Fixed(_), Side::Column(name)) => {
                // With `ifnull` around it, an index does not help.
                (ty != Type::Decimal).then_some((name, ty))
            }
            _ => None,
        }
    }

    /// Conditions about the items of a stored list, which are checked already, as
    /// ` WHERE ...`. `true`: SQL does all of it. Otherwise SQL only leaves out
    /// items that do not fit anyway.
    fn sql_where(&mut self, list: &str, item: &str, conditions: &[&Expr]) -> (Sql, bool) {
        // Editors know these names already.
        let on = std::mem::replace(&mut self.index.on, false);
        let v = self.enter_item(&Type::Named(item.into(), Vec::new()));
        let mut all = Vec::new();
        conditions.iter().for_each(|c| parts(c, &mut all));
        let mut whole = true;
        let mut texts = Vec::new();
        let mut values = Vec::new();
        let mut searched: Vec<(String, Type)> = Vec::new();
        for cond in all {
            let Some(sql) = self.sql_condition(cond, &v) else {
                whole = false;
                continue;
            };
            texts.push(sql.text);
            values.extend(sql.values);
            searched.extend(self.searched_field(cond, &v));
        }
        self.leave_item();
        self.index.on = on;
        // An id is found fast already, and half of everything is `true`.
        if !searched.iter().any(|(n, _)| n == "id")
            && searched.iter().any(|(_, ty)| *ty != Type::Boolean)
            && self.starts_with != "test"
        {
            let fields: BTreeSet<String> = searched.into_iter().map(|(n, _)| n).collect();
            self.indexes.insert((list.to_string(), fields.into_iter().collect()));
        }
        let text = if texts.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", texts.join(" AND "))
        };
        (Sql { text, values }, whole)
    }

    // ------------------------------------------------------------------
    // Questions
    // ------------------------------------------------------------------

    /// `find in messages where ...`, `first of messages` and `last of messages`:
    /// Rust code for an `Option`. `None` when this is about another list.
    pub(in super::super) fn stored_maybe(
        &mut self,
        expr: &Expr,
    ) -> Option<Result<(String, Type), Error>> {
        let (source, cond) = match &expr.kind {
            ExprKind::Find(list, cond) => (list, Some(cond)),
            ExprKind::First(list) | ExprKind::Last(list) => (list, None),
            _ => return None,
        };
        let (list, item) = self.stored_list(source)?;
        let ty = Type::Named(item.clone(), Vec::new());
        let select = self.select_from(&list, &item);
        let Some(cond) = cond else {
            let order = if matches!(expr.kind, ExprKind::First(_)) { "" } else { " DESC" };
            let sql = Sql::new(format!("{select} ORDER BY \"id\"{order} LIMIT 1"));
            return Some(Ok((sql.ask(&format!("find::<{item}>")), ty)));
        };
        let (v, c) = match self.item_condition(&ty, cond) {
            Ok(code) => code,
            Err(e) => return Some(Err(e)),
        };
        let (mut sql, whole) = self.sql_where(&list, &item, &[cond]);
        sql.text = format!("{select}{} ORDER BY \"id\"", sql.text);
        let code = if whole {
            sql.text.push_str(" LIMIT 1");
            sql.ask(&format!("find::<{item}>"))
        } else {
            format!("{}.into_iter().find(|{v}| {c})", sql.ask(&format!("select::<{item}>")))
        };
        Some(Ok((code, ty)))
    }

    /// `count of messages`, `any in messages where ...` and so on. `None` when this
    /// is about another list.
    pub(in super::super) fn stored_question(
        &mut self,
        expr: &Expr,
    ) -> Option<Result<(String, Type), Error>> {
        let (source, cond) = match &expr.kind {
            ExprKind::Count(list)
            | ExprKind::IsEmpty(list, _)
            | ExprKind::HasNoItems(list)
            | ExprKind::NextId(list) => (list, None),
            ExprKind::CountWhere(list, cond)
            | ExprKind::Any(list, cond)
            | ExprKind::All(list, cond) => (list, Some(cond)),
            _ => return None,
        };
        let (list, item) = self.stored_list(source)?;
        Some(match cond {
            Some(cond) => self.ask_where(expr, &list, &item, cond),
            None => ask_all(expr, &quoted(&list)),
        })
    }

    fn ask_where(
        &mut self,
        expr: &Expr,
        list: &str,
        item: &str,
        cond: &Expr,
    ) -> Result<(String, Type), Error> {
        let (v, c) = self.item_condition(&Type::Named(item.into(), Vec::new()), cond)?;
        let (mut sql, whole) = self.sql_where(list, item, &[cond]);
        let table = quoted(list);
        let select = format!("select::<{item}>");
        Ok(match &expr.kind {
            ExprKind::All(..) if whole => {
                let cond = sql.text.trim_start_matches(" WHERE ");
                sql.text = format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE NOT ({cond}))");
                (format!("({} == 0)", sql.ask("number")), Type::Boolean)
            }
            ExprKind::All(..) => {
                // It is about the items that do not fit too.
                let items = Sql::new(self.select_from(list, item)).ask(&select);
                (format!("{items}.iter().all(|{v}| {c})"), Type::Boolean)
            }
            ExprKind::Any(..) if whole => {
                sql.text = format!("SELECT EXISTS(SELECT 1 FROM {table}{})", sql.text);
                (format!("({} != 0)", sql.ask("number")), Type::Boolean)
            }
            _ if whole => {
                sql.text = format!("SELECT COUNT(*) FROM {table}{}", sql.text);
                (sql.ask("number"), Type::Number)
            }
            kind => {
                sql.text = self.select_from(list, item) + &sql.text;
                let items = sql.ask(&select);
                if matches!(kind, ExprKind::Any(..)) {
                    (format!("{items}.iter().any(|{v}| {c})"), Type::Boolean)
                } else {
                    (format!("({items}.iter().filter(|{v}| {c}).count() as i64)"), Type::Number)
                }
            }
        })
    }

    /// `messages contains message`
    pub(in super::super) fn stored_contains(
        &mut self,
        list: &Expr,
        wanted: &Expr,
    ) -> Option<Result<(String, Type), Error>> {
        let (list, item) = self.stored_list(list)?;
        let code = self.expect(wanted, &Type::Named(item.clone(), Vec::new()));
        let sql = Sql {
            text: self.select_from(&list, &item) + " WHERE \"id\" = ?",
            values: vec![value("__wanted.id")],
        };
        let found = sql.ask(&format!("find::<{item}>"));
        Some(code.map(|code| {
            let code = format!("{{ let __wanted = {code}; {found}.as_ref() == Some(&__wanted) }}");
            (code, Type::Boolean)
        }))
    }

    /// `from messages`, with as many of its steps as fit in SQL: Rust code for what
    /// they give, the type of the items, and the steps that are left.
    pub(in super::super) fn stored_query<'a>(
        &mut self,
        source: &Expr,
        steps: &'a [Step],
    ) -> Option<Result<InSql<'a>, Error>> {
        let (list, item) = self.stored_list(source)?;
        Some(self.steps_in_sql(&list, &item, steps))
    }

    fn steps_in_sql<'a>(
        &mut self,
        list: &str,
        item: &str,
        steps: &'a [Step],
    ) -> Result<InSql<'a>, Error> {
        let ty = Type::Named(item.into(), Vec::new());
        let mut wheres: Vec<&Expr> = Vec::new();
        let mut order = None;
        let (mut take, mut skip) = (None, None);
        let mut done = 0;
        for step in steps {
            let cut = take.is_some() || skip.is_some();
            match &step.kind {
                StepKind::Where(cond) if !cut => {
                    self.item_condition(&ty, cond)?;
                    wheres.push(cond);
                    // Rust looks at this step again, at fewer items.
                    if !self.fits(item, cond) {
                        break;
                    }
                }
                StepKind::Sort(key, how) if order.is_none() && !cut => {
                    let v = self.enter_item(&ty);
                    let side = self.side(key, &v, None);
                    self.leave_item();
                    let Some((Side::Column(name), kty)) = side else {
                        break;
                    };
                    let for_text = how.as_ref().map(|(o, _)| matches!(o.words(), "a to z" | "z to a"));
                    // The normal code explains what is wrong with these.
                    if kty == Type::Boolean || for_text.is_some_and(|t| t != (kty == Type::Text)) {
                        break;
                    }
                    order = Some((name, how.as_ref().is_some_and(|(o, _)| o.descending())));
                }
                StepKind::Take(n) if take.is_none() => take = Some(self.expect(n, &Type::Number)?),
                StepKind::Skip(n) if !cut => skip = Some(self.expect(n, &Type::Number)?),
                _ => break,
            }
            done += 1;
        }
        // All of them together, so one index can serve them all.
        let (mut sql, _) = self.sql_where(list, item, &wheres);
        // Items that are equal stay in the order of their ids.
        let order = match order {
            Some((name, down)) => {
                let down = if down { " DESC" } else { "" };
                let then = if name == "id" { "" } else { ", \"id\"" };
                format!("{}{down}{then}", quoted(&name))
            }
            None => quoted("id"),
        };
        sql.text = format!("{}{} ORDER BY {order}", self.select_from(list, item), sql.text);
        if take.is_some() || skip.is_some() {
            sql.text.push_str(if take.is_some() { " LIMIT ?" } else { " LIMIT -1" });
            if skip.is_some() {
                sql.text.push_str(" OFFSET ?");
            }
            // Below 0 is 0, like for other lists.
            let numbers = take.into_iter().chain(skip);
            sql.values.extend(numbers.map(|n| value(&format!("({n}).max(0)"))));
        }
        Ok((sql.ask(&format!("select::<{item}>")), ty, &steps[done..]))
    }

    /// Does SQL understand all of this condition?
    fn fits(&mut self, item: &str, cond: &Expr) -> bool {
        let v = self.enter_item(&Type::Named(item.into(), Vec::new()));
        let fits = self.sql_condition(cond, &v).is_some();
        self.leave_item();
        fits
    }

    // ------------------------------------------------------------------
    // Changes
    // ------------------------------------------------------------------

    /// The fields of a new item, in the order of `Stored::values`.
    pub(super) fn insert_into(&self, list: &str, item: &str) -> String {
        let columns: Vec<String> = self.stored_fields(item).iter().map(|(n, _)| quoted(n)).collect();
        let marks = vec!["?"; columns.len()].join(", ");
        format!("INSERT INTO {} ({}) VALUES ({marks})", quoted(list), columns.join(", "))
    }

    /// `add message to messages`. When `message` is a name, it has its id after this.
    pub(in super::super) fn stored_add(
        &mut self,
        items: &[Expr],
        list: &Expr,
        pad: &str,
    ) -> Option<Result<String, Error>> {
        let (list, item) = self.stored_list(list)?;
        let ty = Type::Named(item.clone(), Vec::new());
        let sql = self.insert_into(&list, &item);
        let mut out = String::new();
        for new in items {
            let code = match self.expect(new, &ty) {
                Ok(code) => code,
                Err(e) => return Some(Err(e)),
            };
            let line = match self.own_name(new, &ty) {
                Some(path) => format!("self.{DATA}.add({sql:?}, &mut {path});"),
                None => format!(
                    "{{ let mut __new: {item} = {code}; self.{DATA}.add({sql:?}, &mut __new); }}"
                ),
            };
            writeln!(out, "{pad}{line}").unwrap();
        }
        Some(Ok(out))
    }

    /// A name for exactly this type: then no copy is needed.
    fn own_name(&self, expr: &Expr, ty: &Type) -> Option<String> {
        let ExprKind::Name(n) = &expr.kind else {
            return None;
        };
        self.lookup(n).filter(|v| !v.readonly && v.ty == *ty).map(|v| v.path.clone())
    }

    /// `update message in messages`
    pub(in super::super) fn stored_update(
        &mut self,
        new: &Expr,
        list: &Expr,
        pad: &str,
    ) -> Option<Result<String, Error>> {
        let (list, item) = self.stored_list(list)?;
        let ty = Type::Named(item.clone(), Vec::new());
        let code = match self.expect(new, &ty) {
            Ok(code) => code,
            Err(e) => return Some(Err(e)),
        };
        // `Stored::values` starts with the id. With no other field, nothing changes.
        let fields = self.stored_fields(&item);
        let mut set: Vec<String> =
            fields.iter().enumerate().map(|(i, (n, _))| format!("{} = ?{}", quoted(n), i + 1)).collect();
        if set.len() > 1 {
            set.remove(0);
        }
        let sql = format!("UPDATE {} SET {} WHERE \"id\" = ?1", quoted(&list), set.join(", "));
        Some(Ok(match self.own_name(new, &ty) {
            Some(path) => format!("{pad}self.{DATA}.update({sql:?}, &{path});\n"),
            None => {
                format!("{pad}{{ let __new: {item} = {code}; self.{DATA}.update({sql:?}, &__new); }}\n")
            }
        }))
    }

    /// `remove message from messages`
    pub(in super::super) fn stored_remove(
        &mut self,
        gone: &Expr,
        list: &Expr,
        pad: &str,
    ) -> Option<Result<String, Error>> {
        let (list, item) = self.stored_list(list)?;
        let code = self.expect(gone, &Type::Named(item, Vec::new()));
        let sql = Sql {
            text: format!("DELETE FROM {} WHERE \"id\" = ?", quoted(&list)),
            values: vec![value("__gone.id")],
        };
        Some(code.map(|code| format!("{pad}{{ let __gone = {code}; {}; }}\n", sql.ask("change"))))
    }
}

/// Is this Rust path the item, or a part of it?
fn of_item(path: &str, v: &str) -> bool {
    path.starts_with(&format!("{v}.")) || path.starts_with(&format!("(*{v})"))
}

/// A question about a whole table.
fn ask_all(expr: &Expr, table: &str) -> Result<(String, Type), Error> {
    let symbol = match &expr.kind {
        ExprKind::Count(_) => {
            let sql = Sql::new(format!("SELECT COUNT(*) FROM {table}"));
            return Ok((sql.ask("number"), Type::Number));
        }
        ExprKind::NextId(_) => {
            return Err(err(expr, "the database gives every item its id")
                .help("leave it out of `new`; after `add`, it is filled in"));
        }
        ExprKind::IsEmpty(_, true) => "!=",
        _ => "==",
    };
    let some = Sql::new(format!("SELECT EXISTS(SELECT 1 FROM {table})"));
    Ok((format!("({} {symbol} 0)", some.ask("number")), Type::Boolean))
}
