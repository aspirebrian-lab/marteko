//! Servers: `server Chat`, what it keeps, and an `answer` for every address.
//!
//! A server becomes a class that Marteko makes itself (`__Server`): what stands
//! at the top of the file is what it keeps, and its functions and answers are
//! its functions. `marteko-server` reads the requests and writes the replies.

use super::*;
use crate::parser::{Answer, AnswerKind, Keep, PathPart};

/// The name of that class. `plain` keeps it out of messages.
pub(super) const SERVER: &str = "__Server";

/// Addresses every server has already.
const BUILT_IN: &[&str] = &["/docs", "/openapi.json"];

/// Names that only exist inside the compiler, in words.
pub(super) fn plain(text: &str) -> String {
    let mut out = text
        .replace("class __Server", "the server")
        .replace("a __Server", "the server")
        .replace(SERVER, "the server")
        .replace("__action_", "")
        .replace("__Api", "")
        .replace("__run_", "");
    let blocks = [
        ("`__answer", "this answer"),
        ("`__live", "this block"),
        ("`__when", "this block"),
        ("`__before", "this block"),
        ("`__after", "this block"),
        ("`__every", "this block"),
        ("`__test", "this test"),
    ];
    for (start, words) in blocks {
        while let Some(at) = out.find(start) {
            let end = out[at + 1..].find('`').map_or(out.len(), |e| at + e + 2);
            out.replace_range(at..end, words);
        }
    }
    out
}

impl Error {
    pub(super) fn plain(mut self) -> Error {
        self.message = plain(&self.message);
        self.help = self.help.map(|h| plain(&h));
        self
    }
}

/// Checks which file is the server. Returns true for a server.
pub(super) fn check_files(programs: &[(String, Program)]) -> Result<bool, Error> {
    let (start_file, start) = &programs[0];
    for (file, p) in &programs[1..] {
        if let Some((name, tok)) = &p.server {
            return Err(tok_err(tok, format!("the server {name} must be the start file"))
                .help(format!("run {file} itself; or, if {start_file} is another program, give each its own folder"))
                .in_file(file));
        }
    }
    let answers = || {
        programs
            .iter()
            .flat_map(|(file, p)| p.answers.iter().map(move |a| (file, a)))
    };
    let Some((name, tok)) = &start.server else {
        return match answers().next() {
            Some((file, a)) => Err(tok_err(&a.tok, "`answer` belongs to a server")
                .help(format!("start {start_file} with `server` and a name, like `server Chat`"))
                .in_file(file)),
            None => Ok(false),
        };
    };
    if let Some((_, page)) = &start.page {
        return Err(tok_err(page, "a file is a page or a server, not both")
            .help("the page runs in the browser and the server does not; give each its own folder")
            .in_file(start_file));
    }
    if answers().next().is_none() {
        return Err(tok_err(tok, format!("server {name} answers nothing"))
            .help("add an answer, like `answer load \"/api/hello\"` with `returns: Text` below it")
            .in_file(start_file));
    }
    let mut seen: HashMap<(bool, String), (&String, usize)> = HashMap::new();
    for (file, a) in answers() {
        check_path(a).map_err(|e| e.in_file(file))?;
        database::check_login(a).map_err(|e| e.in_file(file))?;
        // `/a/{x}` and `/a/{y}` are the same address.
        let shape = a.path.iter().map(|p| match p {
            PathPart::Text(t) => t.as_str(),
            PathPart::Input(..) => "{}",
        });
        let here = (file, a.tok.line);
        if let Some((other, line)) = seen.insert((a.kind == AnswerKind::Post, shape.collect()), here) {
            let place = if other == file {
                String::new()
            } else {
                format!(" of {other}")
            };
            return Err(
                tok_err(&a.tok, format!("line {line}{place} answers this address already"))
                    .help("every address has one answer; use another address, or put it in one block")
                    .in_file(file),
            );
        }
    }
    Ok(true)
}

/// The address as it was written: `/api/channels/{channel}`.
fn address(a: &Answer) -> String {
    a.path
        .iter()
        .map(|p| match p {
            PathPart::Text(t) => t.clone(),
            PathPart::Input(n, _) => format!("{{{n}}}"),
        })
        .collect()
}

fn check_path(a: &Answer) -> Result<(), Error> {
    let path = address(a);
    if !path.starts_with('/') {
        return Err(
            tok_err(&a.tok, "an address starts with `/`").help(format!("write \"/{path}\""))
        );
    }
    if path.contains('?') {
        return Err(tok_err(&a.tok, "what comes after `?` is not part of the address").help(
            "leave it out and name it in `input:`; Marteko finds `?search=x` as `input: Text search`",
        ));
    }
    if path.len() > 1 && (path.ends_with('/') || path.contains("//")) {
        return Err(tok_err(&a.tok, "this address has an empty part").help("remove the extra `/`"));
    }
    let odd = path
        .chars()
        .find(|c| !c.is_ascii_alphanumeric() && !"/-_.~{}".contains(*c));
    if let Some(c) = odd {
        return Err(tok_err(&a.tok, format!("`{c}` cannot be in an address"))
            .help("use letters, digits, `-`, `_`, `.` and `/`"));
    }
    if BUILT_IN.contains(&path.as_str()) {
        return Err(
            tok_err(&a.tok, format!("Marteko answers \"{path}\" itself"))
                .help("it shows what this server can do; use another address"),
        );
    }
    for part in path.split('/') {
        let whole = part.starts_with('{') && part.find('}') == Some(part.len() - 1);
        if part.contains(['{', '}']) && !whole {
            return Err(
                tok_err(&a.tok, format!("`{part}` mixes a text and an input")).help(
                    "an input is a whole part of the address, like \"/api/channels/{channel}\"",
                ),
            );
        }
    }
    let mut inputs: Vec<&str> = Vec::new();
    for p in &a.path {
        let PathPart::Input(name, tok) = p else {
            continue;
        };
        if inputs.contains(&name.as_str()) {
            return Err(tok_err(tok, format!("`{name}` is in this address twice"))
                .help("give each part its own name"));
        }
        inputs.push(name);
        if !a.function.params.iter().any(|f| f.name == *name) {
            return Err(
                tok_err(tok, format!("`{name}` is in the address, but not in `input:`"))
                    .help(format!("say what it is below this line: `input: Id {name}`")),
            );
        }
    }
    Ok(())
}

/// The class that a server becomes.
pub(super) fn class_of(p: &Program) -> Result<ClassDef, Error> {
    let (_, tok) = p.server.as_ref().expect("checked in check_files");
    let mut inputs: Vec<Field> = Vec::new();
    for stmt in &p.main {
        let Stmt::Let { ty, name, tok, .. } = stmt else {
            continue;
        };
        if inputs.iter().any(|f| f.name == *name) {
            return Err(
                tok_err(tok, format!("`{name}` exists already")).help(format!(
                    "to change it, write `set {name} to ...`; or pick another name"
                )),
            );
        }
        inputs.push(Field {
            ty: ty.clone(),
            name: name.clone(),
            tok: tok.clone(),
            optional: false,
            comment: String::new(),
            rules: Vec::new(),
        });
    }
    let keep = inputs
        .iter()
        .map(|f| Keep {
            name: f.name.clone(),
            tok: f.tok.clone(),
            readonly: false,
        })
        .collect();
    let blocks = actions::functions(p).cloned();
    Ok(ClassDef {
        name: SERVER.into(),
        tok: tok.clone(),
        type_params: Vec::new(),
        acts_as: Vec::new(),
        uses: Vec::new(),
        data: Vec::new(),
        settings: Vec::new(),
        inputs,
        keep,
        methods: p.functions.iter().cloned().chain(blocks).collect(),
    })
}

impl Compiler {
    /// Can this be sent as JSON? Gives the first part that cannot.
    pub(super) fn not_sendable(&self, ty: &Type, seen: &mut HashSet<String>) -> Option<Type> {
        match ty {
            Type::Number | Type::Id | Type::Text | Type::Boolean | Type::Decimal => None,
            Type::List(t) | Type::Maybe(t) => self.not_sendable(t, seen),
            Type::Named(n, args) => {
                let data = args.is_empty()
                    && !self.case_of.contains_key(n)
                    && self.params_of(n).is_empty();
                match self.types.get(n).filter(|_| data) {
                    Some(_) if !seen.insert(n.clone()) => None,
                    Some(fields) => fields.iter().find_map(|(_, t)| self.not_sendable(t, seen)),
                    None => Some(ty.clone()),
                }
            }
            Type::Nothing | Type::Param(_) | Type::Password | Type::Secret => Some(ty.clone()),
        }
    }

    fn check_sendable(&self, ty: &Type, tok: &Token) -> Result<(), Error> {
        let Some(part) = self.not_sendable(ty, &mut HashSet::new()) else {
            return Ok(());
        };
        if part == Type::Secret {
            let holds = if *ty == part { String::new() } else { format!(", and {} has one", a(&ty.show())) };
            return Err(tok_err(tok, format!("a Secret stays on the server{holds}"))
                .help("make a `type` with only what others may see; to receive one, write `Text` in what comes in"));
        }
        if part == Type::Password {
            let holds = if *ty == part { String::new() } else { format!(", and {} has one", a(&ty.show())) };
            return Err(tok_err(tok, format!("a Password stays on the server{holds}")).help(
                "to send something back, make a `type` without it, and use `new ... from`; to receive one, write `Text password` in what comes in",
            ));
        }
        let mut message = format!("{} cannot be sent yet", a(&ty.show()));
        if part != *ty {
            message.push_str(&format!(", because it holds {}", a(&part.show())));
        }
        Err(tok_err(tok, message)
            .help("send a `type` (data), a text, a number, a Boolean or a list of those"))
    }

    /// `main`: fills what the server keeps, and starts it.
    pub(super) fn server_main(
        &mut self,
        programs: &[(String, Program)],
        def: &ClassDef,
    ) -> Result<String, Error> {
        let p = &programs[0].1;
        // What is kept lives on after the last line, so nothing is moved away.
        self.moves_off += 1;
        let body = self.block(&p.main, 1);
        self.moves_off -= 1;
        let mut out = body?;
        out.push_str(&self.open_database());
        let shared = self.make_shared(&mut out)?;
        let mut kept: Vec<String> = def
            .inputs
            .iter()
            .filter_map(|f| Some(format!("{}: {}", ident(&f.name), self.lookup(&f.name)?.path)))
            .collect();
        kept.extend(shared);
        kept.extend(self.lines.iter().map(|(name, _)| format!("{name}: Default::default()")));

        let mut routes = String::new();
        let mut used = BTreeSet::new();
        for (i, (file, p)) in programs.iter().enumerate() {
            self.file.clone_from(file);
            self.index.file = i;
            for answer in &p.answers {
                let route = self.route(answer, &mut used);
                routes.push_str(&self.tolerate(route).map_err(|e| e.in_file(file))?);
            }
        }
        if self.database.is_some() {
            kept.push(database::DATA.into());
        }
        if !self.faked.is_empty() {
            kept.push("__fakes".into());
        }
        let kept = format!("{SERVER} {{ {} }}", kept.join(", "));
        if self.testing {
            // `stop` can end it early.
            return Ok(format!(
                "{}fn __fresh(__out: &mut Option<{SERVER}>, __fakes: __Fakes) {{\n{out}    *__out = Some({kept});\n}}\n\n",
                self.fake_defs()
            ));
        }
        let mut jobs = String::new();
        for (file, p) in programs {
            for e in &p.every {
                let f = &e.function;
                let when = e.when.rust();
                let shown = format!("{} ({file}, line {})", e.shown, f.tok.line);
                writeln!(
                    jobs,
                    "                ::marteko_server::Job {{ name: {shown:?}, when: ::marteko_server::When::{when}, run: |__kept: &::marteko_server::Kept<{SERVER}>| {}.{}(&__Request::default()) }},",
                    self.server_for(&f.name),
                    f.name
                )
                .unwrap();
            }
        }
        let (name, _) = p.server.as_ref().expect("checked in check_files");
        let serve = if self.is_settings("Https") {
            "::marteko_server::serve_https"
        } else {
            "::marteko_server::serve"
        };
        let args = if self.is_settings("Https") {
            ",\n        __SETTINGS.Https.certificate.clone(),\n        __SETTINGS.Https.key.clone(),"
        } else {
            ""
        };
        write!(
            out,
            "    {serve}(
        ::marteko_server::Server {{
            name: {name:?},
            about: {:?},
            routes: vec![
{routes}            ],
            jobs: vec![
{jobs}            ],
            types: vec![
{}            ],
        }},
        {kept}{args}
    );
}}
",
            p.server_comment,
            self.type_infos(used)
        )
        .unwrap();
        Ok(format!("fn main() {{\n{}{}{out}", self.read_settings(), self.run_tool()))
    }

    /// One address: what goes in, what comes out, and the code in between.
    fn route(&mut self, answer: &Answer, used: &mut BTreeSet<String>) -> Result<String, Error> {
        let f = &answer.function;
        let sig = self.classes[SERVER].methods[&f.name].clone();
        let in_path = |name: &str| {
            answer
                .path
                .iter()
                .any(|p| matches!(p, PathPart::Input(n, _) if n == name))
        };
        let mut inputs = String::new();
        let mut code = String::new();
        let mut args = Vec::new();
        let mut body: Option<&str> = None;
        let params = f.params.iter().zip(sig.params.iter().zip(&sig.by_ref));
        for (i, (p, ((name, ty), by_ref))) in params.enumerate() {
            if f.needs.as_ref().is_some_and(|n| n.name == *name) {
                writeln!(code, "                        let __in{i}: {} = __given.user()?;", ty.rust()).unwrap();
                args.push(format!("{}__in{i}", if *by_ref { "&" } else { "" }));
                continue;
            }
            let simple = ty.printable();
            let from = if in_path(name) {
                if !simple {
                    return Err(tok_err(
                        &p.tok,
                        format!("{} does not fit in an address", a(&ty.show())),
                    )
                    .help("a part of an address is an Id, a Text, a Number, a Decimal or a Boolean"));
                }
                "Path"
            } else if answer.kind == AnswerKind::Post {
                if let Some(first) = body {
                    return Err(tok_err(
                        &p.tok,
                        format!("`post` sends one thing, and that is `{first}` already"),
                    )
                    .help(format!(
                        "put both in one `type`, or put `{{{name}}}` in the address"
                    )));
                }
                body = Some(name);
                self.check_sendable(ty, &p.tok)?;
                "Body"
            } else {
                if !simple {
                    return Err(tok_err(
                        &p.tok,
                        format!("{} does not fit in an address", a(&ty.show())),
                    )
                    .help("`load` and `listen` only have an address; use `answer post` to receive data"));
                }
                "Query"
            };
            writeln!(
                inputs,
                "                        ::marteko_server::Input {{ name: {name:?}, from: ::marteko_server::Source::{from}, schema: {} }},",
                self.schema(ty, used)
            )
            .unwrap();
            writeln!(
                code,
                "                        let __in{i}: {} = __given.get({name:?})?;",
                ty.rust()
            )
            .unwrap();
            args.push(format!("{}__in{i}", if *by_ref { "&" } else { "" }));
        }
        let needs = match (&f.needs, sig.params.last()) {
            (Some(needs), Some((_, ty))) => self.needs(needs, ty)?,
            _ => "None".into(),
        };
        let at_most = f.at_most.as_ref().map_or("None".to_string(), |m| {
            format!("Some(::marteko_server::Limit::new({}, ::marteko_server::Per::{}))", m.count, m.per)
        });
        let returns = match &f.returns {
            Some(t) => {
                self.check_sendable(&sig.returns, t.token())?;
                format!("Some({})", self.schema(&sig.returns, used))
            }
            None if f.sends.is_some() => {
                let ty = self.resolve(f.sends.as_ref().unwrap())?;
                self.check_sendable(&ty, f.sends.as_ref().unwrap().token())?;
                format!("Some({})", self.schema(&ty, used))
            }
            None if answer.kind == AnswerKind::Load => {
                return Err(tok_err(&answer.tok, "`answer load` must give something back")
                    .help("add `returns:` below it, like `returns: List of Channel`"));
            }
            None => "None".into(),
        };
        let server = self.server_for(&f.name);
        // The value is kept apart first, so others do not wait for the JSON.
        let question = if sig.can_fail { "?" } else { "" };
        let pad = "                        ";
        if answer.kind == AnswerKind::Listen {
            // First listen, and then the block: so no news is missed in between.
            let inputs: String = (0..args.len()).map(|i| format!(", __in{i}")).collect();
            let comma = if inputs.is_empty() { "," } else { "" };
            writeln!(
                code,
                "{pad}let __lines = __kept.read().{}.clone();
{pad}let (__me, __open) = __lines.join((__Request::default(){inputs}{comma}));
{pad}let __who = &__me.who;
{pad}let __out = {server}.{}(&__who.0, &__me.line, {});
{pad}let () = __out{question};
{pad}Ok(::marteko_server::Reply::Live(__open))",
                actions::line_name(answer),
                f.name,
                actions::line_inputs(&sig.by_ref)
            )
            .unwrap();
        } else {
            args.insert(0, "&__Request::default()".into());
            writeln!(code, "{pad}let __out = {server}.{}({});", f.name, args.join(", "))
                .unwrap();
        }
        if answer.kind == AnswerKind::Listen {
            Ok(())
        } else if f.returns.is_some() {
            writeln!(
                code,
                "                        ::marteko_server::reply(&__out{question})"
            )
        } else {
            writeln!(
                code,
                "                        let () = __out{question};\n                        Ok(::marteko_server::Reply::Nothing)"
            )
        }
        .unwrap();
        Ok(format!(
            "                ::marteko_server::Route {{
                    kind: ::marteko_server::Kind::{:?},
                    path: {:?},
                    about: {:?},
                    can_fail: {},
                    inputs: vec![
{inputs}                    ],
                    returns: {returns},
                    needs: {needs},
                    at_most: {at_most},
                    run: |__kept: &::marteko_server::Kept<{SERVER}>, __given| {{
{code}                    }},
                }},
",
            answer.kind,
            address(answer),
            answer.comment,
            sig.can_fail,
        ))
    }

    /// A type, described for the documentation and for checking what arrives.
    pub(super) fn schema(&self, ty: &Type, used: &mut BTreeSet<String>) -> String {
        let inner = match ty {
            Type::List(t) => format!("List(Box::new({}))", self.schema(t, used)),
            Type::Maybe(t) => return self.schema(t, used),
            Type::Named(n, _) => {
                used.insert(n.clone());
                format!("Type({n:?})")
            }
            simple => simple.show(),
        };
        format!("::marteko_server::Schema::{inner}")
    }

    /// Every type that is sent, also through a field of another one.
    pub(super) fn type_infos(&self, mut todo: BTreeSet<String>) -> String {
        let mut out = String::new();
        let mut done = BTreeSet::new();
        while let Some(name) = todo.pop_first() {
            if !done.insert(name.clone()) {
                continue;
            }
            let (about, comments) = self.comments.get(&name).cloned().unwrap_or_default();
            write!(
                out,
                "                ::marteko_server::TypeInfo {{
                    name: {name:?},
                    about: {about:?},
                    fields: vec![
"
            )
            .unwrap();
            for (i, (field, ty)) in self.types[&name].iter().enumerate() {
                let mut used = BTreeSet::new();
                writeln!(
                    out,
                    "                        ::marteko_server::FieldInfo {{ name: {field:?}, about: {:?}, optional: {}, schema: {}, rules: vec![{}] }},",
                    comments.get(i).map_or("", String::as_str),
                    matches!(ty, Type::Maybe(_)),
                    self.schema(ty, &mut used),
                    self.rules.get(&format!("{name}.{field}")).map_or("", String::as_str)
                )
                .unwrap();
                todo.extend(used);
            }
            out.push_str("                    ],\n                },\n");
        }
        out
    }
}
