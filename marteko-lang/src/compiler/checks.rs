//! Rules on the fields of a `type`, and `test`.
//!
//! The server checks a rule when data comes in (see `App::check` in
//! `marteko-server`); here we only check that the rule fits the field.
//!
//! A test becomes a Rust function that gives an `Err` when something is not
//! right: on a server a function of the server class, so it can do what an
//! action can. Every compile checks the tests; only `marteko test` runs them.

use super::*;
use crate::parser::{Rule, RuleKind, Unit};
use server::SERVER;

/// The start of the name of a test in Rust.
pub(super) const TEST: &str = "__test";

/// Starts every `Err` of `assert`, to tell it from something that failed.
pub(super) const WRONG: &str = "\\u{1}";

/// Runs every test and says how it went. Exit code 3: a test failed.
const RUNNER: &str = r#"static __LINE: ::std::sync::atomic::AtomicUsize = ::std::sync::atomic::AtomicUsize::new(0);

struct __Test {
    name: &'static str,
    file: &'static str,
    /// The lines of the test, by number.
    lines: &'static [(usize, &'static str)],
    run: fn() -> Result<(), String>,
}

fn __run_tests(tests: &[__Test]) {
    static WHY: ::std::sync::Mutex<String> = ::std::sync::Mutex::new(String::new());
    ::std::panic::set_hook(Box::new(|info| {
        let why = info.payload();
        let why = why.downcast_ref::<String>().cloned().or(why.downcast_ref::<&str>().map(|s| s.to_string()));
        *WHY.lock().unwrap() = why.unwrap_or_default();
    }));
    let mut failed = 0;
    println!();
    for test in tests {
        __LINE.store(0, ::std::sync::atomic::Ordering::Relaxed);
        let wrong = match ::std::panic::catch_unwind(test.run) {
            Ok(Ok(())) => {
                println!("  ok    {}", test.name);
                continue;
            }
            Ok(Err(why)) => match why.strip_prefix('\u{1}') {
                Some(why) => why.to_string(),
                None => format!("it failed with {why:?}"),
            },
            Err(_) => format!("it stopped: {}", WHY.lock().unwrap()),
        };
        failed += 1;
        println!("  FAIL  {}", test.name);
        let line = __LINE.load(::std::sync::atomic::Ordering::Relaxed);
        match test.lines.iter().find(|(n, _)| *n == line) {
            Some((_, text)) => println!("        {}:{line}  {text}", test.file),
            None => println!("        before the test, when the server was made"),
        }
        for line in wrong.lines() {
            println!("        {line}");
        }
    }
    let s = if tests.len() == 1 { "" } else { "s" };
    if failed > 0 {
        println!("\n  {failed} of {} test{s} failed.", tests.len());
        ::std::process::exit(3);
    }
    println!("\n  {} test{s}, all good.", tests.len());
}

"#;

/// Checks what does not need types.
pub(super) fn check_files(programs: &[(String, Program)]) -> Result<(), Error> {
    let server = programs[0].1.server.is_some();
    let mut names: HashMap<&str, (&String, usize)> = HashMap::new();
    for (file, p) in programs {
        for t in &p.tests {
            let tok = &t.function.tok;
            if let Some((other, line)) = names.insert(&t.name, (file, tok.line)) {
                let place = if other == file {
                    String::new()
                } else {
                    format!(" of {other}")
                };
                let message = format!("line {line}{place} has a test with this name already");
                return Err(tok_err(tok, message)
                    .help("say what is different about this one")
                    .in_file(file));
            }
            if let Some(used) = t.function.uses.first().filter(|_| !server) {
                return Err(tok_err(&used.tok, "only a server has services")
                    .help(format!(
                        "make what you need in `arrange`: `{} {} = new ...`",
                        used.ty.show(),
                        used.name
                    ))
                    .in_file(file));
            }
        }
        let mut fields = p.types.iter().flat_map(|d| &d.fields);
        if let Some(rule) = fields.find_map(|f| f.rules.first()).filter(|_| !server) {
            return Err(tok_err(&rule.tok, "only a server checks rules on a field")
                .help("they are for data that comes in with `answer post`; use `if` here")
                .in_file(file));
        }
    }
    Ok(())
}

/// Does this rule fit the type of its field?
fn check_rule(rule: &Rule, field: &Field, ty: &Type) -> Result<(), Error> {
    let wrong = |message: String, help: String| Err(tok_err(&rule.tok, message).help(help));
    let shown = a(&ty.show());
    let unit = match ty {
        Type::Text => Some(Unit::Letters),
        Type::List(_) => Some(Unit::Items),
        Type::Number | Type::Decimal | Type::Id => None,
        _ => {
            return wrong(
                format!("{shown} cannot have a rule"),
                "rules are for a Text, a Number, a Decimal, an Id and a List".into(),
            );
        }
    };
    match &rule.kind {
        RuleKind::NotEmpty if unit.is_none() => wrong(
            format!("{shown} is never empty"),
            format!("remove this rule: without `optional`, `{}` must be there already", field.name),
        ),
        RuleKind::Part(cmp, _) if *ty != Type::Text => wrong(
            format!("`{}` is a rule for a Text, and this is {shown}", cmp.words()),
            "remove this rule".into(),
        ),
        RuleKind::Limit(cmp, n, given) if *given != unit => match (unit, given) {
            (Some(unit), _) => {
                let low = matches!(cmp, Cmp::AtLeast | Cmp::MoreThan);
                let cmp = if low { Cmp::AtLeast } else { Cmp::AtMost };
                wrong(
                    format!("for {shown}, say that you count {}", unit.word()),
                    format!("write `{} {n} {}`", cmp.words(), unit.word()),
                )
            }
            (None, given) => wrong(
                format!("{shown} has no {}", given.map_or("", Unit::word)),
                format!("write `{} {n}`", cmp.words()),
            ),
        },
        _ => Ok(()),
    }
}

/// Finds two rules that no value can follow both.
fn check_together(rules: &[Rule]) -> Result<(), Error> {
    // The limit, and whether the limit itself is too far already.
    let mut low = (f64::NEG_INFINITY, false);
    let mut high = (f64::INFINITY, false);
    for rule in rules {
        match &rule.kind {
            RuleKind::NotEmpty if low.0 < 1.0 => low = (1.0, false),
            RuleKind::Limit(Cmp::AtLeast, n, _) if *n > low.0 => low = (*n, false),
            RuleKind::Limit(Cmp::MoreThan, n, _) if *n >= low.0 => low = (*n, true),
            RuleKind::Limit(Cmp::AtMost, n, _) if *n < high.0 => high = (*n, false),
            RuleKind::Limit(Cmp::LessThan, n, _) if *n <= high.0 => high = (*n, true),
            _ => {}
        }
        if low.0 > high.0 || (low.0 == high.0 && (low.1 || high.1)) {
            return Err(tok_err(&rule.tok, "nothing fits both this rule and the ones before it")
                .help("change one of them"));
        }
    }
    Ok(())
}

/// A rule for `marteko-server`.
fn rust_rule(rule: &RuleKind) -> String {
    let inner = match rule {
        RuleKind::NotEmpty => "MinSize(1)".into(),
        RuleKind::Limit(Cmp::AtLeast, n, Some(_)) => format!("MinSize({n})"),
        RuleKind::Limit(_, n, Some(_)) => format!("MaxSize({n})"),
        RuleKind::Limit(cmp, n, None) => format!("{cmp:?}({n:?})"),
        RuleKind::Part(cmp, text) => format!("{cmp:?}({text:?})"),
    };
    format!("::marteko_server::Rule::{inner}")
}

impl Compiler {
    /// Checks and learns the rules of every field.
    pub(super) fn learn_rules(&mut self, programs: &[(String, Program)]) -> Result<(), Error> {
        for (file, p) in programs {
            for def in &p.types {
                for (f, (_, ty)) in def.fields.iter().zip(&self.types[&def.name]) {
                    let ty = match ty {
                        Type::Maybe(t) => t,
                        t => t,
                    };
                    let fits = f.rules.iter().try_for_each(|rule| check_rule(rule, f, ty));
                    fits.and_then(|()| check_together(&f.rules))
                        .map_err(|e| e.in_file(file))?;
                    let rules: Vec<String> = f.rules.iter().map(|r| rust_rule(&r.kind)).collect();
                    self.rules.insert(format!("{}.{}", def.name, f.name), rules.join(", "));
                }
            }
        }
        Ok(())
    }

    /// Checks every test, and gives its Rust function.
    pub(super) fn test_functions(
        &mut self,
        programs: &[(String, Program)],
    ) -> Result<String, Error> {
        let mut out = String::new();
        for (i, (file, p)) in programs.iter().enumerate() {
            self.file.clone_from(file);
            self.index.file = i;
            let tests = p.tests.iter().map(|t| &t.function);
            if self.server_mode {
                let code = self.class_functions(tests, SERVER).map_err(|e| e.in_file(file))?;
                write!(out, "impl {SERVER} {{\n{code}}}\n\n").unwrap();
            } else {
                for f in tests {
                    let code = self.function(f, None);
                    out.push_str(&self.tolerate(code).map_err(|e| e.in_file(file))?);
                }
            }
        }
        Ok(out)
    }

    /// `main` for `marteko test`.
    pub(super) fn tests_main(&self, programs: &[(String, Program)]) -> String {
        let quick = if self.server_mode { "    ::marteko_server::quick_passwords();\n" } else { "" };
        let mut out = format!("{RUNNER}fn main() {{\n{quick}    __run_tests(&[\n");
        for (i, (file, p)) in programs.iter().enumerate() {
            let source: Vec<&str> =
                self.sources.get(i).map_or(Vec::new(), |s| s.lines().collect());
            for t in &p.tests {
                let f = &t.function;
                let lines: Vec<String> = f
                    .body
                    .iter()
                    .filter_map(|s| match s {
                        Stmt::Test(TestStep::Line(tok)) => Some(tok.line),
                        _ => None,
                    })
                    .map(|n| format!("({n}, {:?})", source.get(n - 1).map_or("", |l| l.trim())))
                    .collect();
                let run = if self.server_mode {
                    // Every test has its own server, with new services.
                    format!(
                        "|| {{ let mut __new = None; __fresh(&mut __new, {}); __new.expect(\"the server did not start\").{}(&__Request::default()) }}",
                        fakes::wanted(f),
                        f.name
                    )
                } else {
                    f.name.clone()
                };
                writeln!(
                    out,
                    "        __Test {{ name: {:?}, file: {file:?}, lines: &[{}], run: {run} }},",
                    t.name,
                    lines.join(", ")
                )
                .unwrap();
            }
        }
        out.push_str("    ]);\n}\n");
        out
    }

    pub(super) fn test_step(&mut self, step: &TestStep, depth: usize) -> Result<String, Error> {
        let pad = indent(depth);
        match step {
            TestStep::Line(tok) => Ok(format!(
                "{pad}__LINE.store({}, ::std::sync::atomic::Ordering::Relaxed);\n",
                tok.line
            )),
            TestStep::ActFails(act, tok) => {
                let handler = format!("{}break '__act Some(error);\n", indent(depth + 2));
                let (code, used) = self.with_handler(handler, |c| match &**act {
                    // It fails, so what it gives back does not matter.
                    Stmt::Call { expr, fails: None } => {
                        let (code, _) = c.expr(expr, None)?;
                        Ok(format!("{pad}    let _ = {code};\n"))
                    }
                    other => c.statement(other, depth + 1),
                })?;
                if !used {
                    return Err(
                        tok_err(tok, "this cannot fail, but `assert` says that it does").help(
                            "only something marked `can fail` can fail; remove `it fails`, or test something else",
                        ),
                    );
                }
                Ok(format!(
                    "{pad}let __failed: Option<String> = '__act: {{\n{code}{pad}    None\n{pad}}};\n"
                ))
            }
            TestStep::Fake(fake) => self.fake(fake, depth),
            TestStep::Ran(ran) => self.fake_ran(ran, depth),
            TestStep::That(expr) => self.assert_that(expr, depth),
            TestStep::Fails(None, _) => Ok(format!(
                "{pad}if __failed.is_none() {{ return Err(String::from(\"{WRONG}it did not fail\")); }}\n"
            )),
            TestStep::Fails(Some(message), _) => {
                let wanted = self.expect(message, &Type::Text)?;
                Ok(format!(
                    "{pad}match &__failed {{
{pad}    None => return Err(String::from(\"{WRONG}it did not fail\")),
{pad}    Some(__why) if *__why != {wanted} => return Err(format!(\"{WRONG}it failed with {{__why:?}}\")),
{pad}    _ => {{}}
{pad}}}\n"
                ))
            }
        }
    }

    /// Something that must be true. When it is not, a comparison says what it
    /// found.
    fn assert_that(&mut self, expr: &Expr, depth: usize) -> Result<String, Error> {
        let pad = indent(depth);
        let plain = self.condition(expr)?;
        let ExprKind::Compare(op, left, right) = &expr.kind else {
            return Ok(format!(
                "{pad}if !({plain}) {{ return Err(String::from(\"{WRONG}this is not true\")); }}\n"
            ));
        };
        // Once more, with both sides stored first: they are worked out only
        // once. Editors know the names from the first time.
        let on = std::mem::replace(&mut self.index.on, false);
        self.scopes.push(HashMap::new());
        let code = self.compare_stored(*op, left, right);
        self.scopes.pop();
        self.index.on = on;
        let (lets, cond, message) = code?;
        Ok(format!(
            "{pad}{{\n{lets}{pad}    if !({cond}) {{ return Err(format!(\"{WRONG}{message}\")); }}\n{pad}}}\n"
        ))
    }

    /// Rust code that stores both sides, the comparison, and what to say.
    fn compare_stored(
        &mut self,
        op: Cmp,
        left: &Expr,
        right: &Expr,
    ) -> Result<(String, String, &'static str), Error> {
        let (mut lets, found, ty) = self.stored("__found", left, None)?;
        // A fixed value is in the line itself already.
        let fixed = match &right.kind {
            ExprKind::Text(parts) => parts.iter().all(|p| matches!(p, TextPart::Lit(_))),
            ExprKind::Number(_)
            | ExprKind::Decimal(_)
            | ExprKind::Bool(_)
            | ExprKind::Case(_)
            | ExprKind::EmptyList => true,
            _ => false,
        };
        if fixed || matches!(op, Cmp::Contains | Cmp::StartsWith | Cmp::EndsWith) {
            let (cond, _) = self.compare(op, &found, right)?;
            return Ok((lets, cond, "found: {__found:?}"));
        }
        let (more, other, _) = self.stored("__other", right, Some(&ty))?;
        lets.push_str(&more);
        let (cond, _) = self.compare(op, &found, &other)?;
        Ok((lets, cond, "found: {__found:?}\\ncompared with: {__other:?}"))
    }

    /// Keeps a value under a name that only exists in Rust.
    fn stored(
        &mut self,
        name: &str,
        expr: &Expr,
        want: Option<&Type>,
    ) -> Result<(String, Expr, Type), Error> {
        let (code, ty) = self.expr(expr, want)?;
        let var = Var::new(ty.clone(), name);
        self.scopes.last_mut().unwrap().insert(name.into(), var);
        let kept = Expr {
            kind: ExprKind::Name(name.into()),
            tok: expr.tok.clone(),
        };
        Ok((format!("        let {name}: {} = {code};\n", ty.rust()), kept, ty))
    }
}
