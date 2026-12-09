//! Where names are used and changed. The compiler uses this to borrow or
//! move values instead of copying them.

use std::collections::{HashMap, HashSet};

use crate::parser::{Expr, ExprKind, HowRan, StepKind, Stmt, TestStep, TextPart};

/// Calls `f` on `expr` and every expression inside it.
pub(super) fn visit_expr(expr: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(expr);
    match &expr.kind {
        ExprKind::Number(_)
        | ExprKind::Decimal(_)
        | ExprKind::Bool(_)
        | ExprKind::Name(_)
        | ExprKind::EmptyList
        | ExprKind::Case(_) => {}
        ExprKind::Text(parts) => {
            for part in parts {
                if let TextPart::Expr(e) = part {
                    visit_expr(e, f);
                }
            }
        }
        ExprKind::Field(a, _)
        | ExprKind::Count(a)
        | ExprKind::First(a)
        | ExprKind::Last(a)
        | ExprKind::NextId(a)
        | ExprKind::Load(a)
        | ExprKind::Round(_, a)
        | ExprKind::IsEmpty(a, _)
        | ExprKind::HasNoItems(a)
        | ExprKind::IsCase(a, _, _)
        | ExprKind::Not(a) => visit_expr(a, f),
        ExprKind::Send(_, value, url) => {
            if let Some(value) = value {
                visit_expr(value, f);
            }
            visit_expr(url, f);
        }
        ExprKind::Aggregate(_, a, b)
        | ExprKind::Find(a, b)
        | ExprKind::CountWhere(a, b)
        | ExprKind::Any(a, b)
        | ExprKind::All(a, b)
        | ExprKind::Math(_, a, b)
        | ExprKind::Compare(_, a, b)
        | ExprKind::And(a, b)
        | ExprKind::Or(a, b) => {
            visit_expr(a, f);
            visit_expr(b, f);
        }
        ExprKind::New(_, from, fields) => {
            if let Some(e) = from {
                visit_expr(e, f);
            }
            for (_, _, e) in fields {
                visit_expr(e, f);
            }
        }
        ExprKind::List(items) | ExprKind::Call(_, items) | ExprKind::Run(_, items) => {
            for e in items {
                visit_expr(e, f);
            }
        }
        ExprKind::Method(base, _, args) => {
            visit_expr(base, f);
            for e in args {
                visit_expr(e, f);
            }
        }
        ExprKind::Query(source, steps) => {
            visit_expr(source, f);
            for step in steps {
                match &step.kind {
                    StepKind::Alias(..) => {}
                    StepKind::Match { list, condition, .. } => {
                        visit_expr(list, f);
                        visit_expr(condition, f);
                    }
                    StepKind::Where(e)
                    | StepKind::Sort(e, _)
                    | StepKind::Take(e)
                    | StepKind::Skip(e)
                    | StepKind::Select(e) => visit_expr(e, f),
                    StepKind::Group(by, e) => {
                        for field in by {
                            visit_expr(field, f);
                        }
                        visit_expr(e, f);
                    }
                    StepKind::Distinct => {}
                }
            }
        }
    }
}

/// Calls `on_stmt` on every statement (nested ones too) and `on_expr` on
/// every expression in them.
pub(super) fn visit_stmts(
    stmts: &[Stmt],
    on_stmt: &mut dyn FnMut(&Stmt),
    on_expr: &mut dyn FnMut(&Expr),
) {
    for stmt in stmts {
        on_stmt(stmt);
        match stmt {
            Stmt::Let {
                value,
                nothing,
                fails,
                ..
            } => {
                visit_expr(value, on_expr);
                for (_, block) in nothing.iter().chain(fails.iter()) {
                    visit_stmts(block, on_stmt, on_expr);
                }
            }
            Stmt::Set { target, value, .. } => {
                visit_expr(target, on_expr);
                visit_expr(value, on_expr);
            }
            Stmt::Add { items, list, .. } => {
                for e in items {
                    visit_expr(e, on_expr);
                }
                visit_expr(list, on_expr);
            }
            Stmt::Remove { item, list, .. } | Stmt::Update { item, list, .. } => {
                visit_expr(item, on_expr);
                visit_expr(list, on_expr);
            }
            Stmt::ChangeAll { list, wheres, sets, .. } => {
                visit_expr(list, on_expr);
                wheres.iter().chain(sets.iter().map(|(_, _, value)| value)).for_each(|e| visit_expr(e, on_expr));
            }
            Stmt::Log { user, .. } => {
                if let Some(user) = user {
                    visit_expr(user, on_expr);
                }
            }
            Stmt::Print { value, .. }
            | Stmt::Note { value, .. }
            | Stmt::Announce { value, .. }
            | Stmt::Send { value, .. } => visit_expr(value, on_expr),
            Stmt::If {
                branches,
                otherwise,
                ..
            } => {
                for (cond, body) in branches {
                    visit_expr(cond, on_expr);
                    visit_stmts(body, on_stmt, on_expr);
                }
                if let Some(body) = otherwise {
                    visit_stmts(body, on_stmt, on_expr);
                }
            }
            Stmt::ForEach { list, body, .. } => {
                visit_expr(list, on_expr);
                visit_stmts(body, on_stmt, on_expr);
            }
            Stmt::Repeat { count, body, .. } => {
                visit_expr(count, on_expr);
                visit_stmts(body, on_stmt, on_expr);
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    visit_expr(v, on_expr);
                }
            }
            Stmt::Fail { message, .. } => {
                if let Some(v) = message {
                    visit_expr(v, on_expr);
                }
            }
            Stmt::Call { expr, fails } => {
                visit_expr(expr, on_expr);
                if let Some((_, block)) = fails {
                    visit_stmts(block, on_stmt, on_expr);
                }
            }
            Stmt::Together { body, .. } => visit_stmts(body, on_stmt, on_expr),
            Stmt::Try { body, fails, .. } => {
                visit_stmts(body, on_stmt, on_expr);
                visit_stmts(&fails.1, on_stmt, on_expr);
            }
            Stmt::Post {
                value,
                url,
                works,
                fails,
                ..
            } => {
                visit_expr(value, on_expr);
                visit_expr(url, on_expr);
                for (_, block) in works.iter().chain(fails.iter()) {
                    visit_stmts(block, on_stmt, on_expr);
                }
            }
            Stmt::Check {
                name,
                name_tok,
                branches,
                otherwise,
                ..
            } => {
                // The checked name counts as a use.
                visit_expr(
                    &Expr {
                        kind: ExprKind::Name(name.clone()),
                        tok: name_tok.clone(),
                    },
                    on_expr,
                );
                for b in branches {
                    visit_stmts(&b.body, on_stmt, on_expr);
                }
                if let Some((_, body)) = otherwise {
                    visit_stmts(body, on_stmt, on_expr);
                }
            }
            Stmt::Test(step) => match step {
                TestStep::ActFails(act, _) => {
                    visit_stmts(std::slice::from_ref(act), on_stmt, on_expr);
                }
                TestStep::That(e) | TestStep::Fails(Some(e), _) => visit_expr(e, on_expr),
                TestStep::Fake(fake) => {
                    for answer in &fake.answers {
                        visit_expr(&answer.value, on_expr);
                    }
                }
                TestStep::Ran(ran) => match &ran.how {
                    HowRan::Times(n) => visit_expr(n, on_expr),
                    HowRan::With(values) => values.iter().for_each(|e| visit_expr(e, on_expr)),
                },
                TestStep::Line(_) | TestStep::Fails(None, _) => {}
            },
            Stmt::Stop { .. } | Stmt::Reload { .. } => {}
        }
    }
}

/// Is `name` replaced as a whole (`set name to ...`) somewhere in these statements?
pub(super) fn replaced(stmts: &[Stmt], name: &str) -> bool {
    let mut found = false;
    visit_stmts(
        stmts,
        &mut |s| {
            if let Stmt::Set { target, .. } = s
                && matches!(&target.kind, ExprKind::Name(n) if n == name)
            {
                found = true;
            }
        },
        &mut |_| {},
    );
    found
}

/// How often each name is mentioned.
pub(super) fn name_counts(stmts: &[Stmt]) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    visit_stmts(stmts, &mut |_| {}, &mut |e| {
        if let ExprKind::Name(n) = &e.kind {
            *counts.entry(n.clone()).or_insert(0) += 1;
        }
    });
    counts
}

/// The name at the root of `in order customer name`: `order`.
pub(super) fn root_name(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Name(n) => Some(n),
        ExprKind::Field(base, _) | ExprKind::Method(base, _, _) => root_name(base),
        _ => None,
    }
}

/// The names that may change in these statements: everything that is `set`,
/// added to or removed from, and everything a function of a class is used on.
pub(super) fn changed_names(stmts: &[Stmt]) -> HashSet<String> {
    let mut changed = HashSet::new();
    let add = |e: &Expr, changed: &mut HashSet<String>| {
        if let Some(n) = root_name(e) {
            changed.insert(n.to_string());
        }
    };
    let mut from_stmts = HashSet::new();
    visit_stmts(
        stmts,
        &mut |s| match s {
            Stmt::Set { target, .. } => add(target, &mut from_stmts),
            Stmt::Add { items, list, stored, .. } => {
                add(list, &mut from_stmts);
                // Each one gets its id.
                let names = items.iter().filter(|e| *stored && matches!(e.kind, ExprKind::Name(_)));
                names.for_each(|e| add(e, &mut from_stmts));
            }
            Stmt::Remove { list, .. } | Stmt::Update { list, .. } | Stmt::ChangeAll { list, .. } => add(list, &mut from_stmts),
            // `in book size` may be a function of a class, which can change it.
            Stmt::Call { expr, .. } if matches!(expr.kind, ExprKind::Field(..)) => {
                add(expr, &mut from_stmts)
            }
            _ => {}
        },
        &mut |e| {
            if let ExprKind::Method(base, _, _) = &e.kind
                && let Some(n) = root_name(base)
            {
                changed.insert(n.to_string());
            }
        },
    );
    changed.extend(from_stmts);
    changed
}

/// Do these statements call any function?
pub(super) fn has_calls(stmts: &[Stmt]) -> bool {
    let mut found = false;
    let mut announces = false;
    let mut on_stmt = |s: &Stmt| announces |= matches!(s, Stmt::Announce { .. });
    visit_stmts(stmts, &mut on_stmt, &mut |e| {
        if matches!(
            e.kind,
            ExprKind::Call(..) | ExprKind::Run(..) | ExprKind::Method(..) | ExprKind::Field(..)
        ) {
            found = true;
        }
    });
    found || announces
}
