//! Actions and events on a server: `action`, `run`, `event`, `announce`,
//! `when announced`, `before every action`, and the live answers
//! (`answer listen`, `send`).
//!
//! All of them are functions of the server class, so Rust calls them directly:
//! who listens to what is decided while compiling. Two kinds of functions are
//! made here: `__announce_X` starts every block that waits for X, and `__run_X`
//! puts the `before` and `after` blocks around an action.

use super::*;
use crate::parser::{Answer, AnswerKind, Listener};
use server::SERVER;

pub(super) const ACTION: &str = "__action_";

/// Every function of the server that is not written with `function`.
pub(super) fn functions(p: &Program) -> impl Iterator<Item = &Function> {
    let answers = p.answers.iter().flat_map(|a| {
        std::iter::once(&a.function).chain(a.live.iter().map(|l| &l.function))
    });
    answers
        .chain(&p.actions)
        .chain(p.listeners.iter().map(|l| &l.function))
        .chain(p.hooks.iter().map(|h| &h.function))
        .chain(p.every.iter().map(|e| &e.function))
}

/// Gives every block without a name its own one: no other file uses it.
/// `next` counts through all files.
pub(crate) fn number(p: &mut Program, next: &mut usize) {
    let mut name = |f: &mut Function| {
        *next += 1;
        f.name = format!("{}{}", f.name.trim_end_matches(char::is_numeric), *next - 1);
    };
    for a in &mut p.answers {
        name(&mut a.function);
        for l in &mut a.live {
            l.function.name = "__live".into();
            name(&mut l.function);
        }
    }
    for l in &mut p.listeners {
        name(&mut l.function);
    }
    for h in &mut p.hooks {
        name(&mut h.function);
    }
    for e in &mut p.every {
        name(&mut e.function);
    }
    for t in &mut p.tests {
        name(&mut t.function);
    }
}

/// The word that a function starts with, for messages.
pub(super) fn word_of(f: &Function) -> &'static str {
    let is = |start| f.name.starts_with(start);
    if is("__answer") {
        "answer"
    } else if is(ACTION) {
        "action"
    } else if is("__before") {
        "before every action"
    } else if is(checks::TEST) {
        "test"
    } else if is("__") {
        ""
    } else {
        "function"
    }
}

/// Only a server has these.
pub(super) fn check_files(programs: &[(String, Program)]) -> Result<(), Error> {
    if programs[0].1.server.is_some() {
        return Ok(());
    }
    for (file, p) in programs {
        let event = p.events.first().map(|(_, tok)| (tok, "`event`"));
        let found = event
            .or(p.actions.first().map(|f| (&f.tok, "`action`")))
            .or(p.listeners.first().map(|l| (&l.tok, "`when announced`")))
            .or(p.hooks.first().map(|h| (&h.function.tok, "`every action`")))
            .or(p.every.first().map(|e| (&e.function.tok, "`every`")));
        if let Some((tok, what)) = found {
            return Err(tok_err(tok, format!("{what} belongs to a server"))
                .help(format!(
                    "start {} with `server` and a name, like `server Chat`",
                    programs[0].0
                ))
                .in_file(file));
        }
    }
    Ok(())
}

/// The field of the server that knows who is listening to this answer.
pub(super) fn line_name(answer: &Answer) -> String {
    format!("__lines_{}", answer.function.name.trim_start_matches('_'))
}

impl Compiler {
    /// Learns who waits for which event, and what stands around the actions.
    /// The server class must know its functions already.
    pub(super) fn learn_actions(&mut self, programs: &[(String, Program)]) -> Result<(), Error> {
        for (file, p) in programs {
            for (name, _) in &p.events {
                self.events.insert(name.clone(), Vec::new());
            }
            for f in &p.actions {
                let name = &f.name[ACTION.len()..];
                let twice = programs.iter().flat_map(|(_, p)| &p.actions);
                let twice = twice.filter(|o| o.name == f.name).count() > 1;
                if twice
                    || self.types.contains_key(name)
                    || self.classes.contains_key(name)
                    || self.contracts.contains_key(name)
                    || self.choices.contains_key(name)
                    || self.case_of.contains_key(name)
                    || BUILT_IN_TYPES.contains(&name)
                {
                    return Err(tok_err(&f.tok, format!("`{name}` exists already"))
                        .help("give this action another name")
                        .in_file(file));
                }
            }
            for h in &p.hooks {
                self.hooks.push((h.before, h.function.name.clone()));
            }
        }
        for (file, p) in programs {
            self.file.clone_from(file);
            let live = p.answers.iter().flat_map(|a| &a.live);
            for l in p.listeners.iter().chain(live) {
                self.learn_listener(l).map_err(|e| e.in_file(file))?;
            }
        }
        if !self.hooks.is_empty() {
            let server = &self.classes[SERVER].methods;
            let fails = self.hooks.iter().any(|(_, name)| server[name].can_fail);
            let run: Vec<(String, Signature)> = server
                .iter()
                .filter(|(name, _)| name.starts_with(ACTION))
                .map(|(name, sig)| {
                    let mut sig = sig.clone();
                    sig.can_fail |= fails;
                    (name.replace(ACTION, "__run_"), sig)
                })
                .collect();
            self.classes.get_mut(SERVER).unwrap().methods.extend(run);
        }
        Ok(())
    }

    fn learn_listener(&mut self, l: &Listener) -> Result<(), Error> {
        self.access(&l.event, &l.tok)?;
        match self.events.get_mut(&l.event) {
            Some(blocks) => {
                blocks.push(l.function.name.clone());
                Ok(())
            }
            None => Err(self.not_an_event(&l.event, &l.tok)),
        }
    }

    fn not_an_event(&self, name: &str, tok: &Token) -> Error {
        if self.types.contains_key(name) {
            return tok_err(tok, format!("{name} is a type, not an event"))
                .help(format!("describe it with `event {name}` instead of `type {name}`"));
        }
        let e = tok_err(tok, format!("there is no event `{name}`"));
        match closest(name, self.events.keys().map(String::as_str)) {
            Some(s) => e.help(format!("did you mean `{s}`?")),
            None => e.help(format!(
                "describe it first: `event {name}`, with its fields below it"
            )),
        }
    }

    /// Every function that this one can start.
    pub(super) fn starts(&self, part: &[Stmt]) -> HashSet<String> {
        let mut names: HashSet<String> = usage::name_counts(part).into_keys().collect();
        let mut actions = HashSet::new();
        let mut events = HashSet::new();
        usage::visit_stmts(
            part,
            &mut |s| {
                if let Stmt::Announce { event, .. } = s {
                    events.extend(self.events.get(event).into_iter().flatten().cloned());
                }
            },
            &mut |e| match &e.kind {
                ExprKind::Call(n, _) => {
                    names.insert(n.clone());
                }
                ExprKind::Run(n, _) => {
                    actions.insert(format!("{ACTION}{n}"));
                    actions.extend(self.hooks.iter().map(|(_, name)| name.clone()));
                }
                _ => {}
            },
        );
        names.extend(actions);
        names.extend(events);
        names
    }

    /// A block that starts itself again never ends.
    pub(super) fn check_endless(&self, programs: &[(String, Program)]) -> Result<(), Error> {
        let mut starts: HashMap<&str, HashSet<String>> = HashMap::new();
        for (i, (_, p)) in programs.iter().enumerate() {
            let own = p.functions.iter().filter(|_| i == 0);
            for f in functions(p).chain(own) {
                starts.insert(&f.name, self.starts(&f.body));
            }
        }
        let again = |name: &str| {
            let mut seen = HashSet::new();
            let mut todo = vec![name];
            while let Some(next) = todo.pop() {
                for n in starts.get(next).into_iter().flatten() {
                    if n == name {
                        return true;
                    }
                    if seen.insert(n.as_str()) {
                        todo.push(n);
                    }
                }
            }
            false
        };
        for (file, p) in programs {
            let live = p.answers.iter().flat_map(|a| &a.live);
            for l in p.listeners.iter().chain(live) {
                if again(&l.function.name) {
                    return Err(tok_err(
                        &l.tok,
                        format!("this block announces {} again, so it would never end", l.event),
                    )
                    .help("announce another event here, or do the work in this block")
                    .in_file(file));
                }
            }
            for h in &p.hooks {
                if again(&h.function.name) {
                    return Err(tok_err(
                        &h.function.tok,
                        "this block runs an action, and starts again before that one: it would never end",
                    )
                    .help("use a service or a function here instead of `run`")
                    .in_file(file));
                }
            }
        }
        Ok(())
    }

    /// `run` and `announce` need the server.
    fn in_server(&self, tok: &Token, what: &str) -> Result<(), Error> {
        if self.class.as_deref() == Some(SERVER) {
            return Ok(());
        }
        let e = tok_err(tok, format!("`{what}` works in an answer, an action or `when announced`"));
        Err(if !self.server_mode {
            e.help("only a server has actions and events")
        } else if self.class.is_some() {
            e.help(format!(
                "a class does its own work; give back what happened, and `{what}` in the action that uses this class"
            ))
        } else {
            e.help(format!("put `{what}` in an answer or an action"))
        })
    }

    /// `run SendMessage with channel, sent`
    pub(super) fn run_action(
        &mut self,
        expr: &Expr,
        name: &str,
        args: &[Expr],
        want: Option<&Type>,
    ) -> Result<(String, Type), Error> {
        self.in_server(&expr.tok, "run")?;
        self.access(name, &expr.tok)?;
        let methods = &self.classes[SERVER].methods;
        if !methods.contains_key(&format!("{ACTION}{name}")) {
            let e = err(expr, format!("there is no action `{name}`"));
            let known = methods.keys().filter_map(|n| n.strip_prefix(ACTION));
            return Err(match closest(name, known) {
                Some(s) => e.help(format!("did you mean `{s}`?")),
                None => e.help(format!("describe it first: `action {name}`, like a function")),
            });
        }
        let start = if self.hooks.is_empty() { ACTION } else { "__run_" };
        self.method_call(expr, "self", (SERVER, &[]), &format!("{start}{name}"), args, want)
    }

    pub(super) fn announce(
        &mut self,
        event: &str,
        value: &Expr,
        tok: &Token,
        depth: usize,
    ) -> Result<String, Error> {
        self.in_server(tok, "announce")?;
        self.access(event, tok)?;
        if !self.events.contains_key(event) {
            return Err(self.not_an_event(event, &value.tok));
        }
        if let Some(block) = self.events[event].iter().find(|b| !self.reads(SERVER, b)) {
            let at = Expr { kind: ExprKind::Name(event.into()), tok: tok.clone() };
            self.check_changer(&at, &format!("{SERVER}.{block}")).map_err(|_| {
                err(&at, format!("a block that waits for {event} changes what the server keeps, and other lines are busy at the same time"))
                    .help(together::BELOW)
            })?;
        }
        let (code, _) = self.expr(value, None)?;
        Ok(format!(
            "{}{{ let __news = {code}; self.__announce_{event}(__request, &__news); }}\n",
            indent(depth)
        ))
    }

    pub(super) fn send(&mut self, value: &Expr, tok: &Token, depth: usize) -> Result<String, Error> {
        let Some(ty) = self.sends.clone() else {
            return Err(tok_err(tok, "`send` only works in `answer listen`")
                .help("to give something back once, write `return`; to tell everyone who listens, `announce` an event"));
        };
        let code = self.expect(value, &ty)?;
        Ok(format!("{}__line.send(&{code});\n", indent(depth)))
    }

    /// `&self` when everything it starts only reads.
    fn self_for<'a>(&mut self, name: &str, starts: impl IntoIterator<Item = &'a String>) -> &'static str {
        let mut starts = starts.into_iter();
        if starts.all(|f| self.readers.contains(&format!("{SERVER}.{f}"))) {
            self.readers.insert(format!("{SERVER}.{name}"));
            "&self"
        } else {
            "&mut self"
        }
    }

    /// The functions that Marteko adds: `__announce_X` and `__run_X`.
    pub(super) fn glue(&mut self, programs: &[(String, Program)]) -> String {
        let mut out = format!("impl {SERVER} {{\n");
        let mut events: Vec<(String, Vec<String>)> = self.events.clone().into_iter().collect();
        events.sort();
        for (event, blocks) in events {
            let name = format!("__announce_{event}");
            let me = self.self_for(&name, &blocks);
            writeln!(out, "    fn {name}({me}, __request: &__Request, __news: &{event}) {{").unwrap();
            for block in &blocks {
                let sig = &self.classes[SERVER].methods[block];
                let lent = *sig.by_ref.last().expect("the news is an input");
                let news = if lent { "__news" } else { "__news.clone()" };
                let mut answers = programs.iter().flat_map(|(_, p)| &p.answers);
                match answers.find(|a| a.live.iter().any(|l| l.function.name == *block)) {
                    None => writeln!(out, "        self.{block}(__request, {news});"),
                    Some(answer) => writeln!(
                        out,
                        "        let __lines = self.{}.clone();\n        __lines.each(|__who, __line| self.{block}(&__who.0, __line, {}{news}));",
                        line_name(answer),
                        line_inputs(&sig.by_ref[..sig.by_ref.len() - 1])
                    ),
                }
                .unwrap();
            }
            out.push_str("    }\n\n");
        }
        if !self.hooks.is_empty() {
            let actions: Vec<&Function> =
                programs.iter().flat_map(|(_, p)| &p.actions).collect();
            for f in actions {
                out.push_str(&self.run_glue(&f.name[ACTION.len()..]));
            }
        }
        out.push_str("}\n\n");
        out
    }

    /// An action with the `before` and `after` blocks around it.
    fn run_glue(&mut self, action: &str) -> String {
        let name = format!("__run_{action}");
        let inner = format!("{ACTION}{action}");
        let hooks = self.hooks.clone();
        let starts: Vec<String> =
            hooks.iter().map(|(_, n)| n.clone()).chain([inner.clone()]).collect();
        let me = self.self_for(&name, &starts);
        let methods = &self.classes[SERVER].methods;
        let sig = &methods[&name];
        let mut inputs = String::new();
        let mut given = String::new();
        for (i, ((_, ty), by_ref)) in sig.params.iter().zip(&sig.by_ref).enumerate() {
            let lent = if *by_ref { "&" } else { "" };
            write!(inputs, ", __in{i}: {lent}{}", ty.rust()).unwrap();
            write!(given, ", __in{i}").unwrap();
        }
        let returns = if sig.can_fail {
            format!("Result<{}, String>", sig.returns.rust())
        } else {
            sig.returns.rust()
        };
        let hook = |before: bool| -> String {
            hooks
                .iter()
                .filter(|(b, _)| *b == before)
                .map(|(_, n)| {
                    let lent = if methods[n].by_ref[0] { "&" } else { "" };
                    let question = if methods[n].can_fail { "?" } else { "" };
                    format!("        self.{n}(__request, {lent}String::from({action:?})){question};\n")
                })
                .collect()
        };
        let result = if sig.can_fail && !methods[&inner].can_fail {
            "Ok(__out)"
        } else {
            "__out"
        };
        format!(
            "    fn {name}({me}, __request: &__Request{inputs}) -> {returns} {{\n{}        let __out = self.{inner}(__request{given});\n{}        {result}\n    }}\n\n",
            hook(true),
            hook(false)
        )
    }

    /// For every `answer listen`: its field in the server, and the Rust type.
    pub(super) fn lines(&self, programs: &[(String, Program)]) -> Vec<(String, String)> {
        let answers = programs.iter().flat_map(|(_, p)| &p.answers);
        answers
            .filter(|a| a.kind == AnswerKind::Listen)
            .map(|a| {
                let sig = &self.classes[SERVER].methods[&a.function.name];
                let types: String =
                    sig.params.iter().map(|(_, t)| format!(", {}", t.rust())).collect();
                let comma = if types.is_empty() { "," } else { "" };
                (line_name(a), format!("::marteko_server::Lines<(__Request{types}{comma})>"))
            })
            .collect()
    }
}

/// The inputs of someone who listens, for a call: `__who.1.clone(), &__who.2, `
pub(super) fn line_inputs(by_ref: &[bool]) -> String {
    by_ref
        .iter()
        .enumerate()
        .map(|(i, by_ref)| match by_ref {
            true => format!("&__who.{}, ", i + 1),
            false => format!("__who.{}.clone(), ", i + 1),
        })
        .collect()
}
