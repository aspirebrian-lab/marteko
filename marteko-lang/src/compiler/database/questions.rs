//! Questions about a list of the database.
//!
//! Everything is checked by the normal code first, so an error is the same as for
//! any other list. Then each `where`, `sort by`, `take` and `skip` goes into the question
//! (`marteko-server/src/question.rs`) as long as every database can do exactly the same. At
//! the first one that does not fit, Rust goes on with what the database found.
//!
//! Which fields a program searches by is known here too, so the compiler also says
//! which indexes the database needs.

use super::super::changes::NewValue;
use super::super::*;
use super::DATA;

/// Rust code for something that is true or not, or for one side of a comparison. Every
/// value that comes from the program stays apart, so it can never be read as SQL.
struct Piece {
    code: String,
    /// Rust code for each `Given` in it.
    values: Vec<String>,
}

impl Piece {
    fn new(code: impl Into<String>) -> Piece {
        Piece { code: code.into(), values: Vec::new() }
    }
}

/// What the program wants to know.
#[derive(Default)]
struct Ask {
    /// Rust code. All of them must be true.
    tests: Vec<String>,
    /// More fields of the question, with a comma behind each.
    more: String,
    values: Vec<String>,
}

/// Rust code for the items that the database finds, their type, and the steps that are left.
type Found<'a> = (String, Type, &'a [Step]);

/// One side of a comparison.
enum Side {
    /// A field of the item.
    Column(String),
    /// Something that is the same for every item.
    Fixed(Piece),
}

impl Side {
    fn piece(self) -> Piece {
        match self {
            Side::Column(name) => Piece::new(format!("{Q}::Side::Field({name:?})")),
            Side::Fixed(piece) => piece,
        }
    }
}

/// The name that the generated code has for `marteko_server`: a program can have a type
/// `Question` itself.
pub(super) const Q: &str = "__ask";

/// How a type is stored.
pub(super) fn kind(ty: &Type) -> String {
    let kind = match ty {
        Type::Number | Type::Id => "Whole",
        Type::Decimal => "Decimal",
        Type::Boolean => "Boolean",
        Type::Text => "Text",
        Type::Password => "Password",
        Type::List(_) => "List",
        _ => "Type",
    };
    format!("{Q}::ColumnKind::{kind}")
}

/// The Rust code for one value.
fn value(code: &str) -> String {
    format!("({code}).value()")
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
    pub(in crate::compiler) fn stored_list(&self, expr: &Expr) -> Option<(String, String)> {
        let ExprKind::Name(n) = &expr.kind else {
            return None;
        };
        let var = self.lookup(n).filter(|v| v.table)?;
        self.index.see_var(&expr.tok, n, var);
        self.list_named(n).cloned()
    }

    /// Rust code for a question. `what` is a `What`.
    pub(super) fn question(&self, what: &str, list: &str, ask: &str) -> String {
        let at = self.table_index(list).expect("it is a list of the database");
        let new = format!("{Q}::Question::new({Q}::What::{what}, &__TABLES[{at}])");
        let all = if ask.is_empty() { new } else { format!("{Q}::Question {{ {ask}..{new} }}") };
        format!("const {{ &{all} }}")
    }

    /// Rust code that asks it.
    fn ask_for(&self, function: &str, what: &str, list: &str, ask: &Ask) -> String {
        let tests = match ask.tests.join(", ") {
            none if none.is_empty() => none,
            tests => format!("tests: &[{tests}], "),
        };
        let question = self.question(what, list, &format!("{tests}{}", ask.more));
        format!("self.{DATA}.{function}({question}, &[{}])", ask.values.join(", "))
    }

    fn ask_items(&self, list: &str, item: &str, ask: &Ask) -> String {
        self.ask_for(&format!("select::<{item}>"), "Items", list, ask)
    }

    fn ask_one(&self, list: &str, item: &str, mut ask: Ask) -> String {
        ask.more.push_str(&format!("most: {Q}::Most::One, "));
        self.ask_for(&format!("find::<{item}>"), "Items", list, &ask)
    }

    /// Rust code that reads the whole list.
    pub(super) fn everything(&self, list: &str, item: &str) -> String {
        self.ask_items(list, item, &Ask::default())
    }

    // ------------------------------------------------------------------
    // Conditions
    // ------------------------------------------------------------------

    /// One side of a comparison, if it fits in a question. `v` is the Rust name of the
    /// item, whose fields are in scope now.
    fn side(&mut self, expr: &Expr, v: &str, want: Option<&Type>) -> Option<(Side, Type)> {
        let (code, ty) = match &expr.kind {
            ExprKind::Number(_) | ExprKind::Bool(_) | ExprKind::Decimal(_) => {
                let (code, ty) = self.expr(expr, want).ok()?;
                // A fixed number is part of the question itself.
                let fixed = match &expr.kind {
                    ExprKind::Number(n) if ty != Type::Decimal => Some(format!("{Q}::Side::Whole({n})")),
                    ExprKind::Bool(b) => Some(format!("{Q}::Side::Boolean({b})")),
                    _ => None,
                };
                if let Some(fixed) = fixed {
                    return Some((Side::Fixed(Piece::new(fixed)), ty));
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
        let fixed = Piece { code: format!("{Q}::Side::Given"), values: vec![value(&code)] };
        ty.printable().then_some((Side::Fixed(fixed), ty))
    }

    /// A condition as a `Test`. `None` when Rust has to look at every item. A field that
    /// can be missing never gets here, so every part is true or false.
    fn test_of(&mut self, cond: &Expr, v: &str) -> Option<Piece> {
        match &cond.kind {
            ExprKind::And(x, y) | ExprKind::Or(x, y) => {
                let word = if matches!(cond.kind, ExprKind::And(..)) { "And" } else { "Or" };
                let (x, y) = (self.test_of(x, v)?, self.test_of(y, v)?);
                Some(Piece {
                    code: format!("{Q}::Test::{word}(&{}, &{})", x.code, y.code),
                    values: [x.values, y.values].concat(),
                })
            }
            ExprKind::Not(x) => {
                let x = self.test_of(x, v)?;
                Some(Piece { code: format!("{Q}::Test::Not(&{})", x.code), ..x })
            }
            ExprKind::Compare(op, left, right) => {
                let (left, lty) = self.side(left, v, None)?;
                let (right, rty) = self.side(right, v, Some(&lty))?;
                if lty != rty {
                    return None;
                }
                let how = match op {
                    Cmp::Is => "Is",
                    Cmp::IsNot => "IsNot",
                    Cmp::MoreThan => "MoreThan",
                    Cmp::LessThan => "LessThan",
                    Cmp::AtLeast => "AtLeast",
                    Cmp::AtMost => "AtMost",
                    Cmp::Contains => "Contains",
                    Cmp::StartsWith => "StartsWith",
                    Cmp::EndsWith => return None,
                };
                let (left, right) = (left.piece(), right.piece());
                Some(Piece {
                    code: compare(how, &left.code, &right.code, &lty),
                    values: [left.values, right.values].concat(),
                })
            }
            ExprKind::IsEmpty(x, negated) => match self.side(x, v, None)? {
                (Side::Column(name), Type::Text) => {
                    let how = if *negated { "IsNot" } else { "Is" };
                    let column = Side::Column(name).piece().code;
                    Some(Piece::new(compare(how, &column, &format!("{Q}::Side::Empty"), &Type::Text)))
                }
                _ => None,
            },
            ExprKind::Name(_) | ExprKind::Field(..) => match self.side(cond, v, None)? {
                (Side::Column(name), Type::Boolean) => Some(Piece::new(format!("{Q}::Test::Is({name:?})"))),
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

    /// Conditions about the items of a stored list, which are checked already. `true`: the
    /// database does all of it. Otherwise it only leaves out items that do not fit anyway.
    fn tests(&mut self, list: &str, item: &str, conditions: &[&Expr]) -> (Ask, bool) {
        // Editors know these names already.
        let on = std::mem::replace(&mut self.index.on, false);
        let v = self.enter_item(&Type::Named(item.into(), Vec::new()));
        let mut all = Vec::new();
        conditions.iter().for_each(|c| parts(c, &mut all));
        let mut whole = true;
        let mut ask = Ask::default();
        let mut searched: Vec<(String, Type)> = Vec::new();
        // `where true` is about everything.
        for cond in all.into_iter().filter(|c| !matches!(c.kind, ExprKind::Bool(true))) {
            let Some(test) = self.test_of(cond, &v) else {
                whole = false;
                continue;
            };
            ask.tests.push(test.code);
            ask.values.extend(test.values);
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
        (ask, whole)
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
        let Some(cond) = cond else {
            let more = if matches!(expr.kind, ExprKind::First(_)) { "" } else { "sort: Some((\"id\", true)), " };
            let ask = Ask { more: more.into(), ..Ask::default() };
            return Some(Ok((self.ask_one(&list, &item, ask), ty)));
        };
        let (v, c) = match self.item_condition(&ty, cond) {
            Ok(code) => code,
            Err(e) => return Some(Err(e)),
        };
        let (ask, whole) = self.tests(&list, &item, &[cond]);
        let code = if whole {
            self.ask_one(&list, &item, ask)
        } else {
            format!("{}.into_iter().find(|{v}| {c})", self.ask_items(&list, &item, &ask))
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
            None => self.ask_all(expr, &list),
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
        let (mut ask, whole) = self.tests(list, item, &[cond]);
        Ok(match &expr.kind {
            ExprKind::All(..) if whole => {
                // Is there one that does not fit?
                let all = std::mem::take(&mut ask.tests).into_iter();
                let all = all.reduce(|a, b| format!("{Q}::Test::And(&{a}, &{b})")).expect("there is a condition");
                ask.tests.push(format!("{Q}::Test::Not(&{all})"));
                (format!("({} == 0)", self.ask_for("number", "Any", list, &ask)), Type::Boolean)
            }
            ExprKind::All(..) => {
                // It is about the items that do not fit too.
                (format!("{}.iter().all(|{v}| {c})", self.everything(list, item)), Type::Boolean)
            }
            ExprKind::Any(..) if whole => {
                (format!("({} != 0)", self.ask_for("number", "Any", list, &ask)), Type::Boolean)
            }
            _ if whole => (self.ask_for("number", "Count", list, &ask), Type::Number),
            kind => {
                let items = self.ask_items(list, item, &ask);
                if matches!(kind, ExprKind::Any(..)) {
                    (format!("{items}.iter().any(|{v}| {c})"), Type::Boolean)
                } else {
                    (format!("({items}.iter().filter(|{v}| {c}).count() as i64)"), Type::Number)
                }
            }
        })
    }

    /// A question about a whole list.
    fn ask_all(&self, expr: &Expr, list: &str) -> Result<(String, Type), Error> {
        let all = Ask::default();
        let symbol = match &expr.kind {
            ExprKind::Count(_) => return Ok((self.ask_for("number", "Count", list, &all), Type::Number)),
            ExprKind::NextId(_) => {
                return Err(err(expr, "the database gives every item its id")
                    .help("leave it out of `new`; after `add`, it is filled in"));
            }
            ExprKind::IsEmpty(_, true) => "!=",
            _ => "==",
        };
        Ok((format!("({} {symbol} 0)", self.ask_for("number", "Any", list, &all)), Type::Boolean))
    }

    /// `messages contains message`
    pub(in super::super) fn stored_contains(
        &mut self,
        list: &Expr,
        wanted: &Expr,
    ) -> Option<Result<(String, Type), Error>> {
        let (list, item) = self.stored_list(list)?;
        let code = self.expect(wanted, &Type::Named(item.clone(), Vec::new()));
        let same = compare("Is", &format!("{Q}::Side::Field(\"id\")"), &format!("{Q}::Side::Given"), &Type::Id);
        let ask = Ask { tests: vec![same], values: vec![value("__wanted.id")], ..Ask::default() };
        let found = self.ask_one(&list, &item, ask);
        Some(code.map(|code| {
            let code = format!("{{ let __wanted = {code}; {found}.as_ref() == Some(&__wanted) }}");
            (code, Type::Boolean)
        }))
    }

    /// `from messages`, with as many of its steps as the database can do: Rust code for what
    /// they give, the type of the items, and the steps that are left.
    pub(in super::super) fn stored_query<'a>(
        &mut self,
        source: &Expr,
        steps: &'a [Step],
    ) -> Option<Result<Found<'a>, Error>> {
        let (list, item) = self.stored_list(source)?;
        Some(self.first_steps(&list, &item, steps))
    }

    fn first_steps<'a>(
        &mut self,
        list: &str,
        item: &str,
        steps: &'a [Step],
    ) -> Result<Found<'a>, Error> {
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
                StepKind::Group(fields, select) if order.is_none() && !cut => {
                    if let Some((code, ty)) = self.stored_groups(list, item, &wheres, fields, select)? {
                        return Ok((code, ty, &steps[done + 1..]));
                    }
                    break;
                }
                _ => break,
            }
            done += 1;
        }
        // All of them together, so one index can serve them all.
        let (mut ask, _) = self.tests(list, item, &wheres);
        if let Some((name, down)) = order {
            write!(ask.more, "sort: Some(({name:?}, {down})), ").unwrap();
        }
        if take.is_some() {
            write!(ask.more, "most: {Q}::Most::Given, ").unwrap();
        }
        if skip.is_some() {
            ask.more.push_str("skip: true, ");
        }
        // Below 0 is 0, like for other lists.
        let numbers = take.into_iter().chain(skip);
        ask.values.extend(numbers.map(|n| value(&format!("({n}).max(0)"))));
        Ok((self.ask_items(list, item, &ask), ty, &steps[done..]))
    }

    /// `group by`, when the database can do it: Rust code for what `select` makes.
    fn stored_groups(&mut self, list: &str, item: &str, wheres: &[&Expr], keys: &[Expr], select: &Expr) -> Result<Option<(String, Type)>, Error> {
        // Only a field of the item itself.
        if !keys.iter().all(|key| matches!(key.kind, ExprKind::Name(_))) {
            return Ok(None);
        }
        let ty = Type::Named(item.into(), Vec::new());
        let Some(groups) = self.group_in_database(&ty, keys, select)? else {
            return Ok(None);
        };
        let (mut ask, _) = self.tests(list, item, wheres);
        let extended = groups.keys.len() > 1 || !groups.extrema.is_empty();
        if groups.keys.len() == 1 {
            write!(ask.more, "by: {:?}, ", groups.keys[0]).unwrap();
        } else {
            write!(ask.more, "keys: &{:?}, ", groups.keys).unwrap();
        }
        write!(ask.more, "sums: &{:?}, ", groups.sums).unwrap();
        if !groups.extrema.is_empty() {
            write!(ask.more, "extrema: &[").unwrap();
            for (field, how) in &groups.extrema {
                let how = if how == "highest" { "Highest" } else { "Lowest" };
                write!(ask.more, "({field:?}, {Q}::Extremum::{how}), ").unwrap();
            }
            ask.more.push_str("], ");
        }
        // It also needs to know how to read a row.
        let asked = self.ask_for(if extended { "groups_checked" } else { "groups" }, "Groups", list, &ask);
        let asked = asked.strip_suffix(')').expect("it is a call");
        if extended {
            let (filters, _) = self.tests(list, item, wheres);
            let input = self.ask_items(list, item, &filters);
            let (fallback, _) = self.group_step(&ty, false, keys, select)?;
            let code = format!("{{ if let Some(__groups) = {asked}, {}) {{
                __groups{}
            }} else {{ let __q = {input}; {fallback} __q }} }}", groups.read, groups.after);
            return Ok(Some((code, groups.ty)));
        }
        Ok(Some((format!("{asked}, {}){}", groups.read, groups.after), groups.ty)))
    }

    /// Can the database do all of this condition?
    fn fits(&mut self, item: &str, cond: &Expr) -> bool {
        if matches!(cond.kind, ExprKind::Bool(true)) {
            return true;
        }
        let v = self.enter_item(&Type::Named(item.into(), Vec::new()));
        let fits = self.test_of(cond, &v).is_some();
        self.leave_item();
        fits
    }

    // ------------------------------------------------------------------
    // Changes
    // ------------------------------------------------------------------

    /// `add message to messages`. When `message` is a name, it has its id after this.
    pub(in super::super) fn stored_add(
        &mut self,
        items: &[Expr],
        list: &Expr,
        tok: &Token,
        pad: &str,
    ) -> Option<Result<String, Error>> {
        let (list, item) = self.stored_list(list)?;
        let ty = Type::Named(item.clone(), Vec::new());
        let last = self.is_last_add(tok);
        let add = if last { "add_last" } else { "add" };
        let q = self.question("Add", &list, "");
        let mut out = String::new();
        for new in items {
            let code = match self.expect(new, &ty) {
                Ok(code) => code,
                Err(e) => return Some(Err(e)),
            };
            let line = match self.own_name(new, &ty) {
                Some(path) => format!("self.{DATA}.{add}({q}, &mut {path});"),
                None if last => format!("{{ let mut __new: {item} = {code}; self.{DATA}.add_last({q}, &mut __new); }}"),
                None => format!("{{ let __new: {item} = {code}; self.{DATA}.add_without_id({q}, &__new); }}"),
            };
            writeln!(out, "{pad}{line}").unwrap();
        }
        Some(Ok(out))
    }

    /// After it, the answer does not need the database, and nothing can go wrong.
    fn is_last_add(&self, tok: &Token) -> bool {
        self.last_add.as_ref().is_some_and(|last| {
            let returns = last.returns.as_ref();
            last.at == (tok.line, tok.col) && returns.is_none_or(|n| self.lookup(n).is_some_and(|v| !v.table))
        })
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
        let q = self.question("Update", &list, "");
        Some(Ok(match self.own_name(new, &ty) {
            Some(path) => format!("{pad}self.{DATA}.update({q}, &{path});\n"),
            None => {
                format!("{pad}{{ let __new: {item} = {code}; self.{DATA}.update({q}, &__new); }}\n")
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
        let ask = Ask { values: vec![value("__gone.id")], ..Ask::default() };
        let remove = self.ask_for("change", "Remove", &list, &ask);
        Some(code.map(|code| format!("{pad}{{ let __gone = {code}; {remove}; }}\n")))
    }

    /// `set` or `remove` below `from pens`: see `changes.rs`.
    pub(in super::super) fn stored_change_all(
        &mut self,
        list: &Expr,
        wheres: &[Expr],
        sets: &[(String, Token, Expr)],
        tok: &Token,
        pad: &str,
    ) -> Option<Result<String, Error>> {
        let (list, item) = self.stored_list(list)?;
        Some(self.change_stored(&list, &item, wheres, sets, tok, pad))
    }

    fn change_stored(&mut self, list: &str, item: &str, wheres: &[Expr], sets: &[(String, Token, Expr)], tok: &Token, pad: &str) -> Result<String, Error> {
        if let Some((_, tok, _)) = sets.iter().find(|(field, ..)| field == "id") {
            return Err(tok_err(tok, "the id of something in a database never changes").help("the database gives every item its id, and others can use it already"));
        }
        let ty = Type::Named(item.into(), Vec::new());
        let (v, fits) = self.fits_all(&ty, wheres)?;
        let new = self.new_values(&ty, sets)?;
        let (mut ask, whole) = self.tests(list, item, &wheres.iter().collect::<Vec<_>>());
        let once: String = new.iter().enumerate().map(|(at, new)| new.once(at)).collect();
        if whole && new.iter().all(|new| new.fixed) {
            let what = if new.is_empty() { "RemoveAll" } else { "UpdateAll" };
            if !new.is_empty() {
                let fields: Vec<&String> = new.iter().map(|new| &new.field).collect();
                write!(ask.more, "set: &{fields:?}, ").unwrap();
            }
            let values = new.iter().enumerate().map(|(at, new)| super::stored_value(&new.ty, &format!("__new{at}")));
            ask.values.splice(0..0, values.collect::<Vec<_>>());
            let change = if self.is_last_change(tok) { "change_last" } else { "change" };
            let tests = if ask.tests.is_empty() { String::new() } else { format!("tests: &[{}], ", ask.tests.join(", ")) };
            let q = self.question(what, list, &format!("{tests}{}", ask.more));
            return Ok(format!("{pad}{{ {once}self.{DATA}.{change}({q}, &[{}]); }}\n", ask.values.join(", ")));
        }
        let scale = if whole && let [(field, _, expr)] = sets && new[0].ty == Type::Decimal {
            self.scale_factor(&ty, field, expr).map(|factor| {
                let mut scale = Ask { tests: ask.tests.clone(), more: format!("set: &[{field:?}], scale: true, "), values: vec![] };
                scale.values.push(value("__scale"));
                scale.values.extend(ask.values.iter().cloned());
                let update = self.question("UpdateAll", list, &format!("tests: &[{}], {}", scale.tests.join(", "), scale.more));
                let check = self.question("Any", list, &format!("tests: &[{}], {}", scale.tests.join(", "), scale.more));
                (factor, format!("self.{DATA}.try_scale_decimal({update}, {check}, &[{}])", scale.values.join(", ")))
            })
        } else {
            None
        };
        // Rust does the rest, with what the database found.
        let mut found = self.ask_items(list, item, &ask);
        if !whole {
            found = format!("{found}.into_iter().filter(|{v}| {fits}).collect()");
        }
        let found = format!("{pad}{{ let __found: Vec<{item}> = {found}; ");
        if new.is_empty() {
            let gone = Ask { values: vec![value("__gone.id")], ..Ask::default() };
            return Ok(format!("{found}for __gone in &__found {{ {}; }} }}\n", self.ask_for("change", "Remove", list, &gone)));
        }
        let (mut each, mut change) = (String::new(), String::new());
        for (at, NewValue { field, ty, code, item, fixed }) in new.iter().enumerate() {
            if !fixed {
                write!(each, "let __new{at}: {} = {{ let {item} = &__x; {code} }}; ", ty.rust()).unwrap();
            }
            write!(change, "__x.{} = __new{at}.clone(); ", ident(field)).unwrap();
        }
        let q = self.question("Update", list, "");
        let fallback = format!(
            "{found}{once}let __found: Vec<{item}> = __found.into_iter().map(|mut __x| {{ {each}{change}__x }}).collect(); for __x in &__found {{ self.{DATA}.update({q}, __x); }} }}\n"
        );
        Ok(match scale {
            Some((factor, change)) => format!(
                "{pad}{{ let __scale: f64 = {factor}; if !{change} {{ {fallback} }} }}\n"
            ),
            None => fallback,
        })
    }

    fn is_last_change(&self, tok: &Token) -> bool {
        self.last_change.as_ref().is_some_and(|last| {
            last.at == (tok.line, tok.col)
                && last.returns.as_ref().is_none_or(|name| self.lookup(name).is_some_and(|var| !var.table))
        })
    }

    fn scale_factor(&mut self, item: &Type, field: &str, expr: &Expr) -> Option<String> {
        let ExprKind::Math(MathOp::Times, own, factor) = &expr.kind else { return None };
        let row = self.enter_item(item);
        let result = (|| {
            let (own, _) = self.borrowable(own)?;
            let field = ident(field);
            if own != format!("{row}.{field}") && own != format!("(*{row}).{field}") {
                return None;
            }
            match &factor.kind {
                ExprKind::Number(_) | ExprKind::Decimal(_) => {}
                ExprKind::Name(_) | ExprKind::Field(..) if self.borrowable(factor).is_some_and(|(path, _)| !of_item(&path, &row)) => {}
                _ => return None,
            }
            self.expect(factor, &Type::Decimal).ok()
        })();
        self.leave_item();
        result
    }
}

/// Is this Rust path the item, or a part of it?
fn of_item(path: &str, v: &str) -> bool {
    path.starts_with(&format!("{v}.")) || path.starts_with(&format!("(*{v})"))
}

/// Rust code for a comparison.
fn compare(how: &str, left: &str, right: &str, ty: &Type) -> String {
    format!("{Q}::Test::Compare({Q}::Compare::{how}, {left}, {right}, {})", kind(ty))
}
