//! `group by colour`, with the `select` below it.
//!
//! In that `select` there are two names: the field that is the same in the whole group, and
//! `group`, the list of its items. `sum of price` puts the prices of those items together.
//!
//! A database does it itself when the `select` only needs the field, `count of group` and
//! sums of fields. Otherwise Rust does it, with the items that the database found.

use super::*;

/// What a `select` below `group by` is about.
#[derive(Clone)]
pub(super) struct Group {
    /// The type of the items in it.
    item: Type,
    /// The fields whose sums the database gives. `None`: the items are here.
    sums: Option<Vec<String>>,
    extrema: Vec<(String, String)>,
}

/// The field that is the same in a group.
pub(super) struct By {
    pub name: String,
    pub ty: Type,
    /// The Rust name of an item, and the path of the field in it.
    item: String,
    path: String,
}

struct GroupKey {
    bind: String,
    lookup: String,
    insert: String,
    display_type: String,
    display: String,
}

impl GroupKey {
    fn new(fields: &[By]) -> Self {
        if let [by] = fields {
            let path = &by.path;
            let (lookup, insert) = match by.ty {
                Type::Text => (format!("{path}.as_str()"), format!("{path}.clone()")),
                Type::Decimal => (format!("&({path} + 0.0).to_bits()"), format!("({path} + 0.0).to_bits()")),
                _ => (format!("&{path}"), path.clone()),
            };
            return Self {
                bind: format!("let {} = &__x;", by.item),
                lookup,
                insert,
                display_type: by.ty.rust(),
                display: format!("{path}.clone()"),
            };
        }
        let mut bind = String::new();
        let mut types = Vec::new();
        let mut display = Vec::new();
        let mut hash_values = Vec::new();
        for by in fields {
            let path = &by.path;
            writeln!(bind, "let {} = &__x;", by.item).unwrap();
            types.push(by.ty.rust());
            display.push(format!("{path}.clone()"));
            // Same equality as the single-field keys, including -0 and 0.
            hash_values.push(match by.ty {
                Type::Decimal => format!("({path} + 0.0).to_bits()"),
                Type::Text => format!("{path}.clone()"),
                _ => path.clone(),
            });
        }
        // Nested pairs avoid Rust's trait limits for flat tuples.
        let hash = hash_values.into_iter().rev().fold("()".to_owned(), |tail, value| format!("({value}, {tail})"));
        writeln!(bind, "let __hash = {hash};").unwrap();
        Self {
            bind,
            lookup: "&__hash".into(),
            insert: "__hash".into(),
            display_type: format!("({})", types.join(", ")),
            display: format!("({})", display.join(", ")),
        }
    }
}

impl Compiler {
    pub(super) fn group_by(&mut self, item: &Type, by: &Expr) -> Result<By, Error> {
        let (ExprKind::Name(name) | ExprKind::Field(_, name)) = &by.kind else {
            return Err(err(by, "`group by` needs a field").help("write the name of a field, like `group by colour`"));
        };
        if name == "group" {
            return Err(err(by, "a field with the name `group` cannot be grouped by")
                .help("below `group by`, `group` is the list of everything that is the same; give the field another name"));
        }
        let v = self.enter_item(item);
        let found = self.borrowable(by).filter(|(path, _)| path.starts_with(&format!("{v}.")) || path.starts_with(&format!("(*{v})")));
        let checked = self.expr(by, None);
        self.leave_item();
        let (_, ty) = checked?;
        let Some((path, _)) = found else {
            return Err(err(by, format!("`{name}` is not a field of the items, so it is the same for all of them")));
        };
        if !matches!(ty, Type::Number | Type::Id | Type::Decimal | Type::Boolean | Type::Text) {
            return Err(err(by, format!("{} cannot be grouped by", a(&ty.show())))
                .help("group by a Text, a Number, a Decimal, a Boolean or an Id"));
        }
        Ok(By { name: name.clone(), ty, item: v, path })
    }

    /// The `select`: Rust code that uses `__key` and what is in the group.
    fn group_select(&mut self, fields: &[By], select: &Expr, group: Group) -> Result<(String, Type), Error> {
        let mut vars = HashMap::new();
        for (index, by) in fields.iter().enumerate() {
            let path = if fields.len() == 1 { "(*__key)".into() } else { format!("__key.{index}") };
            let mut key = Var::new(by.ty.clone(), path);
            key.note = "the same in the whole group".into();
            vars.insert(by.name.clone(), key);
        }
        let mut items = Var::new(Type::List(Box::new(group.item.clone())), "(*__group)");
        items.note = "everything in this group".into();
        vars.insert("group".to_string(), items);
        self.scopes.push(vars);
        self.closures += 1;
        let outside = self.group.replace(group);
        let made = self.expr(select, None);
        self.group = outside;
        self.closures -= 1;
        self.scopes.pop();
        let (code, ty) = made?;
        if ty == Type::Nothing {
            return Err(err(select, "this gives nothing to select"));
        }
        Ok((code, ty))
    }

    /// Rust code that turns the list `__q` into a list of what `select` makes. `refs`: they
    /// are references to the items.
    fn group_keys(&mut self, item: &Type, fields: &[Expr]) -> Result<Vec<By>, Error> {
        let mut names = HashSet::new();
        let mut by = Vec::new();
        for field in fields {
            let key = self.group_by(item, field)?;
            if !names.insert(key.name.clone()) {
                return Err(err(field, format!("`{}` is already in this group by", key.name)));
            }
            by.push(key);
        }
        Ok(by)
    }

    pub(super) fn group_step(&mut self, item: &Type, refs: bool, fields: &[Expr], select: &Expr) -> Result<(String, Type), Error> {
        let by = self.group_keys(item, fields)?;
        let (made, ty) = self.group_select(&by, select, Group { item: item.clone(), sums: None, extrema: Vec::new() })?;
        let mut code = String::new();
        // Who wants the list itself needs the items, and not references to them.
        let copy = refs && (!matches!(item, Type::Named(..)) || needs_items(select));
        if copy {
            writeln!(code, "    let __q: Vec<{}> = __q.into_iter().cloned().collect();", item.rust()).unwrap();
        }
        let amp = if refs && !copy { "&" } else { "" };
        let key = GroupKey::new(&by);
        let GroupKey { bind, lookup, insert, display_type, display } = key;
        write!(
            code,
            "    let mut __groups: Vec<({display_type}, Vec<{amp}{}>)> = Vec::new();
    let mut __places = std::collections::HashMap::new();
    for __x in __q {{
        {bind}
        let __place = match __places.get({lookup}) {{
            Some(__place) => *__place,
            None => {{
                __places.insert({insert}, __groups.len());
                __groups.push(({display}, Vec::new()));
                __groups.len() - 1
            }}
        }};
        __groups[__place].1.push(__x);
    }}
    let mut __q: Vec<{}> = __groups.iter().map(|(__key, __group)| {made}).collect();
",
            item.rust(),
            ty.rust()
        )
        .unwrap();
        Ok((code, ty))
    }

    /// The same, when the database gives the groups: Rust code for what reads a row, the fields
    /// to put together, and Rust code that makes the list of it. `None`: it needs the items.
    pub(super) fn group_in_database(&mut self, item: &Type, keys: &[Expr], select: &Expr) -> Result<Option<InDatabase>, Error> {
        let by = self.group_keys(item, keys)?;
        // What is not a number is null there, and 0 here.
        if by.iter().any(|key| key.ty == Type::Decimal) || needs_items(select) {
            return Ok(None);
        }
        let mut sums: Vec<String> = Vec::new();
        let mut extrema = Vec::new();
        let mut fits = true;
        let fields = match item {
            Type::Named(name, args) => self.fields_of(name, args).unwrap_or_default(),
            _ => return Ok(None),
        };
        usage::visit_expr(select, &mut |e| match &e.kind {
            ExprKind::CountWhere(list, _) | ExprKind::Any(list, _) | ExprKind::All(list, _) if is_group(list) => fits = false,
            ExprKind::Aggregate(how, field, list) if is_group(list) => match &field.kind {
                ExprKind::Name(name) if matches!(how.as_str(), "highest" | "lowest")
                    && fields.iter().any(|(f, ty)| f == name && *ty == Type::Number) =>
                {
                    let pair = (name.clone(), how.clone());
                    if !extrema.contains(&pair) { extrema.push(pair); }
                }
                _ => fits = false,
            },
            ExprKind::Field(of, sum) if sum == "sum" => match &of.kind {
                ExprKind::Name(n) if fields.iter().any(|(f, ty)| f == n && matches!(ty, Type::Number | Type::Decimal)) => {
                    if !sums.contains(n) {
                        sums.push(n.clone());
                    }
                }
                _ => fits = false,
            },
            _ => {}
        });
        if !fits {
            return Ok(None);
        }
        let types = sums.iter().map(|n| fields.iter().find(|(f, _)| f == n).expect("just found").1.rust());
        let read = |i, ty| format!("<{ty} as ::marteko_server::Field>::read(__row, {i})");
        let key_reads: Vec<_> = by.iter().enumerate().map(|(i, by)| read(i, by.ty.rust())).collect();
        let key = if key_reads.len() == 1 { key_reads[0].clone() } else { format!("({})", key_reads.join(", ")) };
        let columns = [Type::Number.rust()].into_iter().chain(types).chain(extrema.iter().map(|_| "Option<i64>".into()));
        let reads: Vec<_> = std::iter::once(key).chain(columns.enumerate().map(|(i, ty)| read(by.len() + i, ty))).collect();
        let names: String = (0..sums.len()).map(|i| format!(", __sum{i}"))
            .chain((0..extrema.len()).map(|i| format!(", __extreme{i}"))).collect();
        let group = Group { item: item.clone(), sums: Some(sums.clone()), extrema: extrema.clone() };
        let (made, ty) = self.group_select(&by, select, group)?;
        let after = format!(".iter().map(|(__key, __count{names})| {made}).collect::<Vec<{}>>()", ty.rust());
        Ok(Some(InDatabase { read: format!("|__row| ({})", reads.join(", ")), keys: by.into_iter().map(|by| by.name).collect(), sums, extrema, after, ty }))
    }

    /// `count of group`, when only the database has seen the items.
    pub(super) fn counted_group(&self, list: &Expr) -> Option<(String, Type)> {
        let counted = is_group(list) && self.group.as_ref().is_some_and(|g| g.sums.is_some());
        counted.then(|| ("(*__count)".into(), Type::Number))
    }

    /// `average of price in pens`, with the same item scope as `where`.
    pub(super) fn aggregate_in(&mut self, expr: &Expr, how: &str, value: &Expr, list: &Expr) -> Result<(String, Type), Error> {
        if is_group(list)
            && let ExprKind::Name(field) = &value.kind
            && let Some(i) = self.group.as_ref().and_then(|group| group.extrema.iter().position(|(name, kind)| name == field && kind == how))
        {
            return Ok((format!("(*__extreme{i})"), Type::Maybe(Box::new(Type::Number))));
        }
        let (list, item) = self.query_list(list, "an aggregate")?;
        let row = self.enter_item(&item);
        let selected = self.expr(value, None);
        self.leave_item();
        let (selected, ty) = selected?;
        let (code, ty) = aggregate(expr, how, &format!("__aggregate_source.iter().map(|{row}| {selected})"), ty)?;
        Ok((format!("{{ let __aggregate_source = &({list}); {code} }}"), ty))
    }

    /// `highest of scores`. Other records can still have a field with that name.
    pub(super) fn aggregate_of(&mut self, expr: &Expr, how: &str, of: &Expr) -> Option<Result<(String, Type), Error>> {
        let (list, ty) = self.place_or_value(of).ok()?;
        let Type::List(item) = ty else { return None };
        Some(aggregate(expr, how, "__aggregate_source.iter().copied()", *item).map(|(code, ty)| {
            (format!("{{ let __aggregate_source = &({list}); {code} }}"), ty)
        }))
    }

    /// `sum of price` below `group by`, or `sum of prices` for a list. `None` when it is a field
    /// with the name `sum`.
    pub(super) fn sum_of(&mut self, expr: &Expr, of: &Expr) -> Option<Result<(String, Type), Error>> {
        if let Some(group) = self.group.clone() {
            // Only the names of the items count here, and not the one that is the same.
            let v = self.enter_item(&group.item);
            self.group = None;
            let found = self.expr(of, None);
            self.group = Some(group.clone());
            self.leave_item();
            if let Ok((code, ty @ (Type::Number | Type::Decimal))) = found {
                let place = match (&group.sums, &of.kind) {
                    (Some(sums), ExprKind::Name(n)) => sums.iter().position(|s| s == n),
                    _ => None,
                };
                let code = match place {
                    Some(i) => format!("(*__sum{i})"),
                    None => added(&format!("(*__group).iter().map(|{v}| {code})"), &ty),
                };
                return Some(Ok((code, ty)));
            }
        }
        // A wrong name gets its own error.
        let (code, ty) = match self.place_or_value(of) {
            Ok(found) => found,
            Err(e) => return Some(Err(e)),
        };
        match &ty {
            Type::List(item) if matches!(**item, Type::Number | Type::Decimal) => {
                Some(Ok((added(&format!("{code}.iter().copied()"), item), (**item).clone())))
            }
            Type::Named(name, args) if self.classes.contains_key(name) || self.fields_of(name, args).is_some_and(|f| f.iter().any(|(f, _)| f == "sum")) => None,
            _ => Some(Err(err(expr, format!("`sum of` needs numbers, and this is {}", a(&ty.show())))
                .help("give it a list of numbers, or write `group by` first, and then `sum of` a field with a number"))),
        }
    }

    /// `name` is a field of the items in the group, and they do not have to be the same.
    pub(super) fn not_the_same(&self, expr: &Expr, name: &str) -> Option<Error> {
        let Type::Named(item, args) = &self.group.as_ref()?.item else { return None };
        let fields = self.fields_of(item, args)?;
        let (_, ty) = fields.iter().find(|(f, _)| f == name)?;
        let help = match ty {
            Type::Number | Type::Decimal => format!("write `sum of {name}`, or group by `{name}`"),
            _ => format!("group by `{name}`, or leave it out"),
        };
        Some(err(expr, format!("`{name}` can be different for everything in the group")).help(help))
    }
}

pub(super) struct InDatabase {
    pub read: String,
    pub keys: Vec<String>,
    pub sums: Vec<String>,
    pub extrema: Vec<(String, String)>,
    pub after: String,
    pub ty: Type,
}

fn is_group(expr: &Expr) -> bool {
    matches!(&expr.kind, ExprKind::Name(n) if n == "group")
}

/// Does it use `group` for more than a question about it?
fn needs_items(select: &Expr) -> bool {
    let (mut all, mut asked) = (0, 0);
    usage::visit_expr(select, &mut |e| match &e.kind {
        ExprKind::Count(list) | ExprKind::CountWhere(list, _) | ExprKind::Any(list, _) | ExprKind::All(list, _) => {
            asked += usize::from(is_group(list));
        }
        ExprKind::Aggregate(_, _, list) => asked += usize::from(is_group(list)),
        _ => all += usize::from(is_group(e)),
    });
    all > asked
}

/// The first one starts from 0: without that, Rust gives -0 for no Decimals.
fn added(numbers: &str, ty: &Type) -> String {
    format!("{numbers}.fold(0 as {}, |__a, __b| __a + __b)", ty.rust())
}

fn aggregate(expr: &Expr, how: &str, numbers: &str, ty: Type) -> Result<(String, Type), Error> {
    if !matches!(ty, Type::Number | Type::Decimal) {
        return Err(err(expr, format!("`{how} of` needs numbers, and this gives {}", a(&ty.show()))));
    }
    let order = if how == "highest" { "max" } else { "min" };
    let (code, result) = match how {
        "average" => (format!("{{ let __values = {numbers}; let __count = __values.len() as f64; (__count > 0.0).then(|| __values.map(|__value| (__value as f64) / __count).sum::<f64>()) }}"), Type::Decimal),
        _ if ty == Type::Number => (format!("{numbers}.{order}()"), ty),
        _ => (format!("{numbers}.{order}_by(f64::total_cmp)"), ty),
    };
    Ok((code, Type::Maybe(Box::new(result))))
}
