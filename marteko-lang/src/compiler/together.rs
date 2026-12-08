//! `at the same time`: lines that do not wait for each other.
//!
//! Every line becomes a Rust closure, and `marteko_server::together` runs them. A line
//! can leave the whole function (`return`, `fail`, or a failure that is passed on). It
//! cannot do that from a closure, so it gives that to the code below, which does.

use super::*;
use server::SERVER;

/// Refuses what cannot be done while other lines are busy.
pub(super) const BELOW: &str = "do this below the block: there, every line is done";

impl Compiler {
    /// Rust code that leaves the function with this value.
    pub(super) fn leave(&self, value: &str) -> String {
        if self.together.is_some() { format!("return Err(Ok({value}))") } else { format!("return {value}") }
    }

    pub(super) fn at_the_same_time(&mut self, body: &[Stmt], tok: &Token, depth: usize) -> Result<String, Error> {
        if self.page_mode || !self.server_mode {
            return Err(tok_err(tok, "only a server can use `at the same time`")
                .help("a page never waits: every `load` at the top goes at the same time already"));
        }
        if self.in_test() {
            return Err(tok_err(tok, "a test does one thing at a time")
                .help("`run` the action or function that has this block"));
        }
        let pad = indent(depth);
        self.next_label += 1;
        let out = format!("__out{}_", self.next_label);
        let returns = self.in_function.as_ref().map_or("()".into(), Type::rust);
        let returns = if self.can_fail { format!("Result<{returns}, String>") } else { returns };
        let left = format!("Result<{returns}, String>");

        // What is around the block also counts for its lines, but runs below them.
        let movable = std::mem::take(&mut self.movable);
        let around = self.handler.take();
        let before = self.together.replace(self.scopes.len());
        self.moves_off += 1;
        let mut failed = false;
        let mut lines = Vec::new();
        let mut result = Ok(());
        for (i, stmt) in body.iter().enumerate() {
            self.handler = around.as_ref().map(|_| FailHandler {
                code: format!("{pad}            return Err(Err(error));\n"),
                used: false,
            });
            self.scopes.push(HashMap::new());
            let code = self.check_line(&body[..i], &body[i..]).and_then(|()| self.statement(stmt, depth + 3));
            let made = self.scopes.pop().unwrap_or_default().into_iter().next();
            failed |= self.handler.take().is_some_and(|h| h.used);
            let made = match stmt {
                // Its value is wrong, but the lines below the block can still use it.
                Stmt::Let { ty, name, .. } if code.is_err() => {
                    self.resolve(ty).ok().map(|t| (name.clone(), Var::owned(t, ident(name))))
                }
                _ => made,
            };
            match self.tolerate(code) {
                Ok(code) => lines.push((code, made)),
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        self.moves_off -= 1;
        self.together = before;
        self.handler = around;
        self.movable = movable;
        result?;

        let (mut slots, mut work, mut names, mut types, mut values, mut gone) = Default::default();
        let parts: [&mut String; 6] = [&mut slots, &mut work, &mut names, &mut types, &mut values, &mut gone];
        let [slots, work, names, types, values, gone] = parts;
        for (i, (code, made)) in lines.into_iter().enumerate() {
            let (name, value, ty) = match &made {
                Some((_, var)) => (format!("mut {}", var.path), var.path.clone(), var.ty.rust()),
                None => ("_".into(), "()".into(), "()".into()),
            };
            writeln!(slots, "{pad}    let mut {out}{i}: Option<Result<{ty}, {left}>> = None;").unwrap();
            write!(
                work,
                "{pad}        &mut || {{\n{pad}            let __line = (|| -> Result<{ty}, {left}> {{\n{code}{pad}            Ok({value})\n{pad}            }})();\n{pad}            let __worked = __line.is_ok();\n{pad}            {out}{i} = Some(__line);\n{pad}            __worked\n{pad}        }},\n"
            )
            .unwrap();
            write!(names, "{name}, ").unwrap();
            write!(types, "{ty}, ").unwrap();
            write!(values, "{out}{i}.and_then(Result::ok).expect(\"every line worked\"), ").unwrap();
            write!(gone, "{out}{i}.and_then(Result::err), ").unwrap();
            if let Some((name, var)) = made {
                self.scopes.last_mut().unwrap().insert(name, var);
            }
        }
        let fails = match &mut self.handler {
            Some(handler) if failed => {
                handler.used = true;
                handler.code.clone()
            }
            _ => format!("{pad}                unreachable!(\"{{error}}\")\n"),
        };
        // A test does them in order, so it is the same every time.
        let run = if self.testing { "one_by_one" } else { "together" };
        let leave = self.leave("__left");
        Ok(format!(
            "{pad}// at the same time
{pad}let ({names}): ({types}) = {{
{slots}{pad}    match ::marteko_server::{run}(&mut [
{work}{pad}    ]) {{
{pad}        None => ({values}),
{pad}        Some(__first) => match [{gone}].into_iter().nth(__first).flatten().expect(\"this line left\") {{
{pad}            Ok(__left) => {leave},
{pad}            Err(error) => {{
{fails}{pad}            }}
{pad}        }},
{pad}    }}
{pad}}};
"
        ))
    }

    /// Can the first of `rest` run while the others do?
    fn check_line(&self, above: &[Stmt], rest: &[Stmt]) -> Result<(), Error> {
        let name_of = |s: &Stmt| if let Stmt::Let { name, .. } = s { Some(name.clone()) } else { None };
        let (line, below) = rest.split_first().expect("there is a line");
        if let Stmt::Let { name, tok, .. } = line
            && above.iter().any(|s| name_of(s).as_ref() == Some(name))
        {
            return Err(tok_err(tok, format!("`{name}` exists already")).help("pick another name"));
        }
        let others: Vec<String> = above.iter().chain(below).filter_map(name_of).collect();
        let mut wrong = None;
        usage::visit_stmts(std::slice::from_ref(line), &mut |_| {}, &mut |e| {
            if let ExprKind::Name(n) = &e.kind
                && wrong.is_none()
                && self.lookup(n).is_none()
                && others.contains(n)
            {
                wrong = Some(
                    err(e, format!("`{n}` is not there yet: these lines do not wait for each other"))
                        .help(format!("put the line that needs `{n}` below the block, not indented")),
                );
            }
        });
        wrong.map_or(Ok(()), Err)
    }

    /// Two lines cannot change the same thing: is this name from outside the line?
    pub(super) fn check_change(&self, target: &Expr) -> Result<(), Error> {
        if let Some(n) = usage::root_name(target)
            && self.given.iter().any(|g| g == n)
            && self.lookup(n).is_some_and(|v| v.signal)
        {
            if self.screen.starts_with("page ") {
                return Err(err(target, format!("`{n}` comes from the page address and cannot change here")));
            }
            return Err(err(target, format!("`{n}` is given to this part, so it cannot change here"))
                .help(format!("keep your own copy at the top of the part, and change that one; `{n}` follows whoever uses the part")));
        }
        let Some(outside) = self.together else {
            return Ok(());
        };
        match usage::root_name(target) {
            Some(n) if self.scopes[..outside].iter().any(|s| s.get(n).is_some_and(|v| !v.table)) => {
                Err(err(target, format!("`{n}` cannot change here: other lines are busy at the same time")).help(BELOW))
            }
            _ => Ok(()),
        }
    }

    /// The same for a function that changes what it belongs to.
    pub(super) fn check_changer(&self, at: &Expr, key: &str) -> Result<(), Error> {
        let (owner, name) = key.split_once('.').unwrap_or(("", key));
        let reads = match name.strip_prefix("__run_") {
            // An action, with the blocks around every action.
            Some(action) if owner == SERVER => {
                let hooks = self.hooks.iter().map(|(_, hook)| hook.clone());
                hooks.chain([format!("{}{action}", actions::ACTION)]).all(|f| self.reads(SERVER, &f))
            }
            _ => self.readers.contains(key),
        };
        if self.together.is_none() || reads {
            return Ok(());
        }
        let name = name.trim_start_matches("__run_").trim_start_matches(actions::ACTION);
        let owner = if owner == SERVER { "the server" } else { owner };
        Err(err(at, format!("`{name}` changes what {owner} keeps, and other lines are busy at the same time")).help(BELOW))
    }

    /// The same through other functions. A class that is made for one visitor is locked
    /// while it changes, also while it waits. Another line would wait for it forever.
    pub(super) fn check_together(&self, programs: &[(String, Program)]) -> Result<(), Error> {
        let classes: Vec<&ClassDef> = programs.iter().flat_map(|(_, p)| &p.classes).collect();
        let own: HashMap<String, (&str, &str)> = self
            .services
            .values()
            .filter(|s| s.life != crate::parser::Life::Everyone)
            .flat_map(|s| {
                let functions = self.classes[&s.class].methods.keys();
                functions.filter(|f| !self.reads(s.key(), f)).map(|f| (format!("{}.{f}", s.class), (s.class.as_str(), f.as_str())))
            })
            .collect();
        if own.is_empty() {
            return Ok(());
        }
        for (i, (file, p)) in programs.iter().enumerate() {
            let loose = p.functions.iter().map(|f| (if i == 0 { SERVER } else { "" }, f));
            let methods = p.classes.iter().flat_map(|d| d.methods.iter().map(|f| (d.name.as_str(), f)));
            for (class, f) in actions::functions(p).map(|f| (SERVER, f)).chain(loose).chain(methods) {
                let mut lines = Vec::new();
                usage::visit_stmts(
                    &f.body,
                    &mut |s| {
                        if let Stmt::Together { body, .. } = s {
                            lines.extend(body.iter().cloned());
                        }
                    },
                    &mut |_| {},
                );
                for line in lines {
                    let mut seen = self.calls_of(class, f, std::slice::from_ref(&line), &classes).1;
                    let mut todo: Vec<String> = seen.iter().cloned().collect();
                    todo.sort();
                    while let Some(key) = todo.pop() {
                        if let Some((class, name)) = own.get(&key) {
                            let e = tok_err(stmt_tok(&line), format!("this line uses `{name}` of {class}, which changes what it keeps, and other lines are busy at the same time"));
                            return Err(e.help(BELOW).in_file(file));
                        }
                        let next = self.starts_of.get(&key).into_iter().flatten();
                        todo.extend(next.filter(|k| seen.insert((*k).clone())).cloned());
                    }
                }
            }
        }
        Ok(())
    }
}
