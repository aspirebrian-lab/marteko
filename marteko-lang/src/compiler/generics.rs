//! Types and functions that work with any type: `type Box of Item`,
//! `function largest of Item` (decision 19).
//!
//! They become Rust generics. `Item` is a [`Type::Param`]: inside the
//! function it can be stored, copied, compared with `is` and put in lists.
//! Anything more (printing, sorting, `is more than`) is remembered as a need
//! of that function, and checked where it is called.

use std::collections::{BTreeSet, HashMap, HashSet};

use super::{
    BUILT_IN_TYPES, Compiler, RUST_TYPE_NAMES, Type, a, err, rust_name_error, tok_err,
};
use crate::error::Error;
use crate::lexer::Token;
use crate::parser::{Expr, ExprKind, Program, TypeExpr, TypeLink, TypeParams};

/// What each `Item` stands for in one call.
pub(super) type Bindings = HashMap<String, Type>;

/// Something not every type can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Can {
    Print,
    Sort,
    /// `is more than` and the like: only numbers.
    Compare,
}

/// Every value of a generic type can be copied and compared with `is`.
const ALWAYS: &str = "::std::clone::Clone + ::std::cmp::PartialEq";

/// The order `sort by` uses when the type is not known yet.
pub(super) const SORT_TRAIT: &str = "\
trait __Sort { fn __order(&self, other: &Self) -> ::std::cmp::Ordering; }
impl __Sort for i64 { fn __order(&self, other: &Self) -> ::std::cmp::Ordering { self.cmp(other) } }
impl __Sort for u64 { fn __order(&self, other: &Self) -> ::std::cmp::Ordering { self.cmp(other) } }
impl __Sort for String { fn __order(&self, other: &Self) -> ::std::cmp::Ordering { self.cmp(other) } }
impl __Sort for f64 { fn __order(&self, other: &Self) -> ::std::cmp::Ordering { self.total_cmp(other) } }

";

/// `from` is filled in for `to` somewhere; `grows` when it is wrapped in
/// another type first (`Item` becomes `List of Item`).
pub(super) struct Edge {
    from: String,
    to: String,
    grows: bool,
    tok: Token,
    file: String,
}

impl Type {
    /// This type with every `Item` filled in.
    pub(super) fn fill(&self, b: &Bindings) -> Type {
        match self {
            Type::Param(p) => b.get(p).cloned().unwrap_or_else(|| self.clone()),
            Type::List(t) => Type::List(Box::new(t.fill(b))),
            Type::Maybe(t) => Type::Maybe(Box::new(t.fill(b))),
            Type::Named(n, args) => {
                Type::Named(n.clone(), args.iter().map(|t| t.fill(b)).collect())
            }
            _ => self.clone(),
        }
    }

    /// The names in this type that stand for any type.
    fn params(&self, out: &mut Vec<String>) {
        match self {
            Type::Param(p) => out.push(p.clone()),
            Type::List(t) | Type::Maybe(t) => t.params(out),
            Type::Named(_, args) => args.iter().for_each(|t| t.params(out)),
            _ => {}
        }
    }

    /// Is something in this type not known yet?
    fn open(&self, b: &Bindings) -> bool {
        let mut names = Vec::new();
        self.params(&mut names);
        names.iter().any(|n| !b.contains_key(n))
    }

    /// Learns what `Item` is, by laying `got` next to this type. `false` when
    /// they can never be the same.
    fn learn(&self, got: &Type, b: &mut Bindings) -> bool {
        match (self, got) {
            (_, Type::Maybe(got)) if !matches!(self, Type::Maybe(_)) => self.learn(got, b),
            (Type::Param(p), _) => {
                if !b.contains_key(p) {
                    b.insert(p.clone(), got.clone());
                }
                true
            }
            (Type::Maybe(t), Type::Maybe(got)) | (Type::List(t), Type::List(got)) => {
                t.learn(got, b)
            }
            (Type::Maybe(t), _) => t.learn(got, b),
            (Type::Named(n, args), Type::Named(m, got)) => {
                n == m && args.iter().zip(got).all(|(t, g)| t.learn(g, b))
            }
            _ => self == got,
        }
    }
}

/// `<Left, Right>` after a name in Rust, or nothing.
pub(super) fn rust_args(args: &[Type]) -> String {
    if args.is_empty() {
        return String::new();
    }
    let list: Vec<String> = args.iter().map(Type::rust).collect();
    format!("<{}>", list.join(", "))
}

/// `<Item: Clone + PartialEq>` after `fn` or `impl` in Rust, or nothing.
pub(super) fn rust_bounds(params: &[String]) -> String {
    if params.is_empty() {
        return String::new();
    }
    let list: Vec<String> = params.iter().map(|p| format!("{p}: {ALWAYS}")).collect();
    format!("<{}>", list.join(", "))
}

pub(super) fn names(params: &TypeParams) -> Vec<String> {
    params.iter().map(|(n, _)| n.clone()).collect()
}

/// How sure the type of this value is. Plain values first, then what is put
/// together from values, then `3` (which can also be an Id or a Decimal), and
/// `empty list`, which says nothing.
fn rank(expr: &Expr) -> usize {
    match &expr.kind {
        ExprKind::New(..) | ExprKind::List(_) => 1,
        ExprKind::Number(_) => 2,
        ExprKind::Math(_, l, r) if rank(l) == 2 && rank(r) == 2 => 2,
        ExprKind::EmptyList | ExprKind::Case(_) => 3,
        _ => 0,
    }
}

impl Compiler {
    // ------------------------------------------------------------------
    // Describing them
    // ------------------------------------------------------------------

    /// The names after `of` where the type, choice or class `name` is described.
    pub(super) fn params_of(&self, name: &str) -> &[String] {
        self.type_params.get(name).map_or(&[], Vec::as_slice)
    }

    /// Those names as types: what `Item` is inside `name` itself.
    pub(super) fn own_args(&self, name: &str) -> Vec<Type> {
        self.params_of(name)
            .iter()
            .map(|p| Type::Param(p.clone()))
            .collect()
    }

    /// What each name after `of` stands for in `name of args`.
    pub(super) fn bind(&self, name: &str, args: &[Type]) -> Bindings {
        self.params_of(name)
            .iter()
            .cloned()
            .zip(args.iter().cloned())
            .collect()
    }

    /// The fields of `name of args`, with the types filled in.
    pub(super) fn fields_of(&self, name: &str, args: &[Type]) -> Option<Vec<(String, Type)>> {
        let fields = self.types.get(name)?;
        if args.is_empty() {
            return Some(fields.clone());
        }
        let b = self.bind(name, args);
        Some(fields.iter().map(|(n, t)| (n.clone(), t.fill(&b))).collect())
    }

    /// Checks the names after `of`. `outer` are the ones of the class around it.
    pub(super) fn check_params(&self, params: &TypeParams, outer: &[String]) -> Result<(), Error> {
        for (i, (name, tok)) in params.iter().enumerate() {
            if self.page_mode {
                return Err(
                    tok_err(tok, "`of` works in programs, not yet in an app with a page")
                        .help("write it for one type for now; `of` on pages is planned"),
                );
            }
            if RUST_TYPE_NAMES.contains(&name.as_str()) {
                return Err(rust_name_error(name, tok));
            }
            if BUILT_IN_TYPES.contains(&name.as_str())
                || self.types.contains_key(name)
                || self.classes.contains_key(name)
                || self.choices.contains_key(name)
                || self.case_of.contains_key(name)
            {
                return Err(tok_err(
                    tok,
                    format!("`{name}` exists already, so it cannot stand for any type"),
                )
                .help("pick a new name here, like `Item`"));
            }
            if outer.contains(name) || params[..i].iter().any(|(n, _)| n == name) {
                return Err(tok_err(tok, format!("`{name}` is named twice after `of`"))
                    .help("pick another name"));
            }
        }
        Ok(())
    }

    pub(super) fn learn_params(&mut self, owner: &str, params: &TypeParams) -> Result<(), Error> {
        self.check_params(params, &[])?;
        if !params.is_empty() {
            self.type_params.insert(owner.to_string(), names(params));
        }
        Ok(())
    }

    /// The type that is written: decides how many types belong to each `of`.
    pub(super) fn resolve(&self, t: &TypeExpr) -> Result<Type, Error> {
        let mut at = 0;
        let ty = self.resolve_at(t, &mut at)?;
        match t.words.get(at) {
            Some((_, name, tok)) => Err(tok_err(tok, format!("`{name}` is one type too many"))
                .help(format!("{} is complete without it", ty.show()))),
            None => Ok(ty),
        }
    }

    fn resolve_at(&self, t: &TypeExpr, at: &mut usize) -> Result<Type, Error> {
        let (_, name, tok) = &t.words[*at];
        *at += 1;
        if name == "List" {
            return Ok(Type::List(Box::new(self.resolve_at(t, at)?)));
        }
        let plain = self.resolve_name(name, tok)?;
        let params = match &plain {
            Type::Named(n, _) => self.params_of(n),
            _ => &[],
        };
        if params.is_empty() {
            if let Some((TypeLink::Of, _, _)) = t.words.get(*at) {
                return Err(tok_err(tok, format!("{} is not made of another type", a(name)))
                    .help(format!("write `{name}` without `of`")));
            }
            return Ok(plain);
        }
        let mut args = Vec::new();
        for i in 0..params.len() {
            let link = if i == 0 { TypeLink::Of } else { TypeLink::And };
            if t.words.get(*at).is_none_or(|(l, _, _)| *l != link) {
                let example: Vec<&str> = ["Text", "Number"]
                    .into_iter()
                    .cycle()
                    .take(params.len())
                    .collect();
                return Err(tok_err(
                    tok,
                    format!(
                        "`{name}` needs to know what `{}` is",
                        params[i..].join("` and `")
                    ),
                )
                .help(format!(
                    "say it with `of`, like `{name} of {}`",
                    example.join(" and ")
                )));
            }
            args.push(self.resolve_at(t, at)?);
        }
        Ok(Type::Named(name.clone(), args))
    }

    /// After every type is known: each name after `of` is used, and no type
    /// keeps growing inside itself.
    pub(super) fn check_generic_types(&mut self, programs: &[(String, Program)]) -> Result<(), Error> {
        // Which names after `of` end up in a value, also through other types.
        let mut all: Vec<(String, Vec<Type>)> = self
            .types
            .iter()
            .map(|(n, f)| (n.clone(), f.iter().map(|(_, t)| t.clone()).collect()))
            .collect();
        all.extend(self.classes.iter().map(|(n, c)| {
            let fields = c.fields.iter().map(|(_, t, _)| t.clone()).collect();
            (n.clone(), fields)
        }));
        all.extend(self.choices.iter().map(|(n, cases)| {
            let args = self.own_args(n);
            let fields = cases
                .iter()
                .filter(|c| self.types.contains_key(*c))
                .map(|c| Type::Named(c.clone(), args.clone()))
                .collect();
            (n.clone(), fields)
        }));
        loop {
            let mut grew = false;
            for (name, fields) in &all {
                for p in self.params_of(name).to_vec() {
                    let key = (name.clone(), p.clone());
                    if !self.used_params.contains(&key)
                        && fields.iter().any(|t| self.uses(t, &p))
                    {
                        self.used_params.insert(key);
                        grew = true;
                    }
                }
            }
            if !grew {
                break;
            }
        }
        for (file, p) in programs {
            let defs = p
                .types
                .iter()
                .map(|d| (&d.name, &d.type_params))
                .chain(p.choices.iter().map(|d| (&d.name, &d.type_params)))
                .chain(p.classes.iter().map(|d| (&d.name, &d.type_params)));
            for (owner, params) in defs {
                for (name, tok) in params {
                    if !self.used_params.contains(&(owner.clone(), name.clone())) {
                        return Err(tok_err(tok, format!("{owner} never holds a value of type `{name}`"))
                            .help(format!("use it, like `{name} value`, or remove it after `of`"))
                            .in_file(file));
                    }
                }
            }
            let fields = p
                .types
                .iter()
                .flat_map(|d| d.fields.iter().map(move |f| (&d.name, &d.type_params, f)))
                .chain(p.choices.iter().flat_map(|d| {
                    let cases = d.cases.iter().flat_map(|c| c.fields.iter());
                    cases.map(move |f| (&d.name, &d.type_params, f))
                }))
                .chain(p.classes.iter().flat_map(|d| {
                    d.inputs.iter().map(move |f| (&d.name, &d.type_params, f))
                }));
            self.file.clone_from(file);
            for (owner, params, f) in fields {
                self.params_here = names(params);
                let ty = self.resolve(&f.ty).map_err(|e| e.in_file(file))?;
                self.type_edges(owner, &ty, f.ty.token());
            }
        }
        self.params_here.clear();
        self.check_growth()
    }

    fn uses(&self, ty: &Type, param: &str) -> bool {
        match ty {
            Type::Param(p) => p == param,
            Type::List(t) | Type::Maybe(t) => self.uses(t, param),
            Type::Named(n, args) => self.params_of(n).iter().zip(args).any(|(p, t)| {
                self.used_params.contains(&(n.clone(), p.clone())) && self.uses(t, param)
            }),
            _ => false,
        }
    }

    /// The names after `of` that the case `case` holds itself: a Rust struct
    /// cannot have others.
    pub(super) fn case_args(&self, case: &str) -> Vec<Type> {
        self.params_of(case)
            .iter()
            .filter(|p| self.used_params.contains(&(case.to_string(), p.to_string())))
            .map(|p| Type::Param(p.clone()))
            .collect()
    }

    // ------------------------------------------------------------------
    // Types that never stop growing
    // ------------------------------------------------------------------

    fn type_edges(&mut self, owner: &str, ty: &Type, tok: &Token) {
        match ty {
            Type::List(t) | Type::Maybe(t) => self.type_edges(owner, t, tok),
            Type::Named(n, args) => {
                let b = self.bind(n, args);
                self.edges_for(owner, n, &b, tok);
                for t in args {
                    self.type_edges(owner, t, tok);
                }
            }
            _ => {}
        }
    }

    fn edges_for(&mut self, owner: &str, to: &str, b: &Bindings, tok: &Token) {
        for (param, ty) in b {
            let mut used = Vec::new();
            ty.params(&mut used);
            for p in used {
                self.edges.push(Edge {
                    from: format!("{owner}.{p}"),
                    to: format!("{to}.{param}"),
                    grows: !matches!(ty, Type::Param(_)),
                    tok: tok.clone(),
                    file: self.file.clone(),
                });
            }
        }
    }

    /// `Item` that becomes `List of Item`, and so on, in a circle: Rust would
    /// have to make endlessly many versions.
    pub(super) fn check_growth(&mut self) -> Result<(), Error> {
        let edges = std::mem::take(&mut self.edges);
        for e in edges.iter().filter(|e| e.grows) {
            let mut seen = HashSet::from([e.to.as_str()]);
            let mut todo = vec![e.to.as_str()];
            while let Some(at) = todo.pop() {
                if at == e.from {
                    return Err(tok_err(
                        &e.tok,
                        "this uses itself with a bigger type every time, so it would never end",
                    )
                    .help("use the same type again here, instead of putting it inside another type")
                    .in_file(&e.file));
                }
                for next in edges.iter().filter(|n| n.from == at) {
                    if seen.insert(&next.to) {
                        todo.push(&next.to);
                    }
                }
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // What a function needs from its types
    // ------------------------------------------------------------------

    /// Can a `ty` do this? For `Item` the answer is yes, and the function that
    /// is being compiled remembers that it needs it.
    pub(super) fn can(&mut self, ty: &Type, can: Can) -> bool {
        match ty {
            Type::Param(p) => {
                let needs = self.needs.entry(self.current.clone()).or_default();
                self.needs_grew |= needs.insert((p.clone(), can));
                true
            }
            Type::Number | Type::Id | Type::Decimal => true,
            Type::Text => can != Can::Compare,
            Type::Boolean => can == Can::Print,
            _ => false,
        }
    }

    /// `where Item: Display` for the function `key`, or nothing.
    pub(super) fn rust_needs(&self, key: &str) -> String {
        let empty = BTreeSet::new();
        let list: Vec<String> = self
            .needs
            .get(key)
            .unwrap_or(&empty)
            .iter()
            .map(|(p, can)| {
                let bound = match can {
                    Can::Print => "::std::fmt::Display",
                    Can::Sort => "__Sort",
                    Can::Compare => "::std::cmp::PartialOrd",
                };
                format!("{p}: {bound}")
            })
            .collect();
        if list.is_empty() {
            String::new()
        } else {
            format!(" where {}", list.join(", "))
        }
    }

    /// The types of a call are known: can they do what the function needs?
    pub(super) fn check_call(
        &mut self,
        key: &str,
        name: &str,
        b: &Bindings,
        at: &Expr,
    ) -> Result<(), Error> {
        if b.is_empty() {
            return Ok(());
        }
        let current = self.current.clone();
        self.edges_for(&current, key, b, &at.tok);
        for (param, can) in self.needs.get(key).cloned().unwrap_or_default() {
            let Some(ty) = b.get(&param) else { continue };
            if self.can(ty, can) {
                continue;
            }
            let (does, not, which) = match can {
                Can::Print => (
                    "prints",
                    "cannot be printed as a whole",
                    "a Number, Decimal, Id, Text or Boolean",
                ),
                Can::Sort => ("sorts by", "cannot be sorted", "a Number, Decimal, Id or Text"),
                Can::Compare => (
                    "asks which is more or less of",
                    "is not a number",
                    "a Number, Decimal or Id",
                ),
            };
            return Err(err(
                at,
                format!(
                    "`{name}` {does} `{param}`, and here that is {}, which {not}",
                    a(&ty.show())
                ),
            )
            .help(format!("`{name}` only works when `{param}` is {which}")));
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Working out what `Item` is
    // ------------------------------------------------------------------

    /// Fills `b` with what each of `params` is, from the values that are given
    /// (`slots`: value and the type as it was described) and from the type
    /// that is wanted.
    pub(super) fn infer(
        &mut self,
        at: &Expr,
        params: &[String],
        slots: &[(&Expr, &Type)],
        returns: &Type,
        want: Option<&Type>,
        b: &mut Bindings,
    ) -> Result<(), Error> {
        if params.is_empty() {
            return Ok(());
        }
        let learn_from_want = |b: &mut Bindings| {
            let mut tried = b.clone();
            if let Some(w) = want
                && *w != Type::Nothing
                && returns.learn(w, &mut tried)
            {
                *b = tried;
            }
        };
        // A `Box of Item` that must be a `Box of Decimal` leaves no doubt. But
        // an `Item` that must be a Decimal can still be a Number, which fits.
        if !matches!(returns, Type::Param(_)) {
            learn_from_want(b);
        }
        for level in 0..4 {
            if level == 2 {
                learn_from_want(b);
            }
            for (value, ty) in slots {
                if rank(value) == level {
                    self.infer_from(value, ty, b)?;
                }
            }
        }
        match params.iter().find(|p| !b.contains_key(*p)) {
            None => Ok(()),
            Some(p) => Err(
                err(at, format!("Marteko cannot tell what `{p}` is here")).help(
                    "store it on its own line first, with its full type in front, like `List of Text names = empty list`",
                ),
            ),
        }
    }

    fn infer_from(&mut self, value: &Expr, ty: &Type, b: &mut Bindings) -> Result<(), Error> {
        if !ty.open(b) {
            return Ok(());
        }
        match &value.kind {
            ExprKind::EmptyList => return Ok(()),
            // `Missing` of `choice Answer of Value` does not say what `Value` is.
            ExprKind::Case(c) if !self.params_of(c).is_empty() => return Ok(()),
            ExprKind::List(items) => {
                // What the items are, from the surest one.
                let item = match ty {
                    Type::List(item) => (**item).clone(),
                    _ => Type::Param("list item".into()),
                };
                let mut inner = b.clone();
                for level in 0..4 {
                    for i in items.iter().filter(|i| rank(i) == level) {
                        self.infer_from(i, &item, &mut inner)?;
                    }
                }
                if let Some(found) = inner.remove("list item") {
                    return self.learned(value, ty, Type::List(Box::new(found)), b);
                }
                *b = inner;
                return Ok(());
            }
            _ => {}
        }
        let filled = ty.fill(b);
        let hint = (!ty.open(b)).then_some(&filled);
        let (_, got) = self.expr(value, hint)?;
        // Inside `is Circle`, a shape is still a Shape for others.
        let got = match got {
            Type::Named(n, args) if self.case_of.contains_key(&n) => {
                Type::Named(self.case_of[&n].clone(), args)
            }
            other => other,
        };
        self.learned(value, ty, got, b)
    }

    fn learned(&self, value: &Expr, ty: &Type, got: Type, b: &mut Bindings) -> Result<(), Error> {
        if got == Type::Nothing {
            return Err(err(value, "this gives nothing back, and a value is needed here"));
        }
        if !ty.learn(&got, b) {
            return Err(err(
                value,
                format!(
                    "expected {}, but this is {}",
                    a(&ty.fill(b).show()),
                    a(&got.show())
                ),
            ));
        }
        Ok(())
    }

    /// `expect` for a value whose type came from `of`: says what `Item` is
    /// when the value does not fit.
    pub(super) fn expect_filled(
        &mut self,
        value: &Expr,
        ty: &Type,
        b: &Bindings,
    ) -> Result<String, Error> {
        let filled = ty.fill(b);
        self.expect(value, &filled).map_err(|e| {
            let mut used = Vec::new();
            ty.params(&mut used);
            used.dedup();
            if used.is_empty() || e.help.is_some() || !e.message.starts_with("expected a") {
                return e;
            }
            let known: Vec<String> = used
                .iter()
                .filter_map(|p| Some(format!("`{p}` is {}", b.get(p)?.show())))
                .collect();
            e.help(format!("{} here", known.join(" and ")))
        })
    }
}
