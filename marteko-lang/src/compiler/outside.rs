//! Asking other servers something: `load`, `post`, `put`, `patch` and `delete` in the
//! code of a server, and the `api` blocks (`parser/apis.rs`).
//!
//! Another server can take seconds. Nobody else may have to wait for that, and this is
//! checked here: whatever asks another server never holds something that others want to
//! change (`check_waiting`). `marteko-server` does the same for the database and the
//! threads.

use super::*;
use crate::parser::{ApiDef, Life, PATIENCE, Sending, api_class};
use server::SERVER;

/// One call, as it was written.
pub(super) struct Asked<'a> {
    pub word: &'static str,
    /// What it sends: nothing for `load` and `delete`.
    pub value: Option<&'a Expr>,
    pub url: &'a Expr,
}

impl Asked<'_> {
    fn method(&self) -> &'static str {
        match self.word {
            "load" => "GET",
            "post" => "POST",
            "put" => "PUT",
            "patch" => "PATCH",
            _ => "DELETE",
        }
    }
}

/// ", because it holds a Secret"
fn because(part: &Type, whole: &Type) -> String {
    if part == whole { String::new() } else { format!(", because it holds {}", a(&part.show())) }
}

const SENDABLE: &str = "a `type` (data), a text, a number, a Boolean or a list of those";

impl Compiler {
    pub(super) fn learn_apis(&mut self, programs: &[(String, Program)]) {
        for api in programs.iter().flat_map(|(_, p)| &p.apis) {
            self.apis.insert(api_class(&api.name), api.clone());
        }
    }

    pub(super) fn is_api(&self, contract: &str) -> bool {
        self.apis.contains_key(&api_class(contract))
    }

    /// Asks another server. `want` is what must come back: `None` for nothing.
    pub(super) fn ask(
        &mut self,
        expr: &Expr,
        asked: &Asked,
        want: Option<&Type>,
    ) -> Result<(String, Type), Error> {
        let word = asked.word;
        if self.page_mode {
            return Err(err(expr, format!("a page cannot use `{word}` here"))
                .help("a page has `List of Channel channels = load \"/api/channels\"` at the top, and `post channel to \"/api/channels\"` on its own line"));
        }
        if !self.server_mode {
            return Err(err(expr, format!("only a server and a page can use `{word}`"))
                .help("start this file with `server` and a name, like `server Shop`"));
        }
        let want = want.cloned().unwrap_or(Type::Nothing);
        if word == "load" && want == Type::Nothing {
            return Err(err(expr, "nothing is done with what comes back")
                .help("store it with its type in front: `Weather weather = load \"...\"`; or in an `api`, write `returns: Weather`"));
        }
        if want != Type::Nothing
            && let Some(part) = self.not_sendable(&want, &mut HashSet::new())
        {
            let why = because(&part, &want);
            return Err(err(expr, format!("{} cannot come from another server{why}", a(&want.show())))
                .help(format!("ask for {SENDABLE}")));
        }
        let body = match asked.value {
            None => "None".to_string(),
            Some(value) => {
                let (code, ty) = self.expr(value, None)?;
                if let Some(part) = self.not_sendable(&ty, &mut HashSet::new()) {
                    let help = if part == Type::Secret {
                        "a Secret can go in a `header:` of an `api`, or in the address".into()
                    } else {
                        format!("send {SENDABLE}")
                    };
                    let why = because(&part, &ty);
                    return Err(err(value, format!("{} cannot be sent{why}", a(&ty.show()))).help(help));
                }
                format!("Some(::marteko::json::JsonValue::to_json_string(&{code}))")
            }
        };
        let api = self.class.as_ref().and_then(|c| self.apis.get(c)).cloned();
        let path = self.address(asked.url, api.as_ref())?;
        let mut headers = String::new();
        let (name, base, seconds) = match &api {
            None => ("", "String::new()".to_string(), PATIENCE),
            Some(api) => {
                for (name, _, value) in &api.headers {
                    write!(headers, "({name:?}, {}), ", self.open_text(value)?).unwrap();
                }
                (api.name.as_str(), self.open_text(&api.address)?, api.seconds)
            }
        };
        let call = if self.testing {
            let (who, help) = match &api {
                Some(api) => (name, format!("write `fake {name} {}` in `arrange`", lower_first(&api.name))),
                None => ("another server", "put this call in an `api`, so a test can have a `fake` for it".into()),
            };
            let why = format!("this asks {who}, and a test never goes outside; {help}");
            format!("{{ fn __outside() -> Result<{}, String> {{ panic!(\"{{}}\", {why:?}) }} __outside() }}", want.rust())
        } else {
            self.goes_outside = true;
            let run = if want == Type::Nothing {
                "__call.tell()".to_string()
            } else {
                let mut used = BTreeSet::new();
                let schema = self.schema(&want, &mut used);
                self.asked_types.extend(used);
                format!(
                    "{{ static __SCHEMA: ::std::sync::LazyLock<::marteko_server::Schema> = ::std::sync::LazyLock::new(|| {schema}); __call.ask::<{}>(&__SCHEMA, &__ASKED) }}",
                    want.rust()
                )
            };
            format!(
                "{{ let __call = ::marteko_server::Call {{ name: {name:?}, method: {:?}, body: {body}, base: {base}, path: {path}, headers: vec![{headers}], seconds: {seconds} }}; {run} }}",
                asked.method()
            )
        };
        Ok((self.fallible(call, word, expr)?, want))
    }

    /// `post wanted to "..."` on its own line, on a server.
    pub(super) fn post_outside(&mut self, stmt: &Stmt, depth: usize) -> Result<String, Error> {
        let Stmt::Post { value, url, tok, works, fails } = stmt else {
            unreachable!("only for `post`");
        };
        if let Some((tok, _)) = works {
            return Err(tok_err(tok, "`if it works` is for a page, which goes on while it sends")
                .help("a server waits for the answer; put these lines below `post`, not indented, and write `if it fails` for the other case"));
        }
        let kind = ExprKind::Send(Sending::Post, Some(Box::new(value.clone())), Box::new(url.clone()));
        self.call_statement(&Expr { kind, tok: tok.clone() }, fails.as_ref(), depth)
    }

    /// Rust code for an address. What is filled in stays one part of it.
    fn address(&mut self, url: &Expr, api: Option<&ApiDef>) -> Result<String, Error> {
        const WHOLE: &str = "write it like \"https://api.example.com/items\", or with a setting: \"{url of shop}/items\"";
        let ExprKind::Text(parts) = &url.kind else {
            return Err(err(url, "an address is a text in quotes").help(WHOLE));
        };
        let start = match parts.first() {
            Some(TextPart::Lit(text)) => Some(text.as_str()),
            Some(TextPart::Expr(_)) => None,
            None => Some(""),
        };
        match (api, start) {
            (Some(api), _) if !start.is_some_and(|s| s.starts_with('/')) => {
                let help = format!("the first part is in `address:` of {} already; here comes the rest, like \"/items\"", api.name);
                return Err(err(url, "in an `api`, an address starts with `/`").help(help));
            }
            (None, Some(s)) if !s.starts_with("https://") && !s.starts_with("http://") => {
                return Err(err(url, "this is not the whole address of another server").help(WHOLE));
            }
            _ => {}
        }
        // Where are we? First the name of the server, then the path, then the `?`.
        let mut seen = String::from(if api.is_some() { "https://x" } else { "" });
        let mut pattern = String::new();
        let mut args = Vec::new();
        for part in parts {
            match part {
                TextPart::Lit(text) => {
                    if text.contains(|c: char| c.is_whitespace() || c.is_control()) {
                        return Err(err(url, "there is a space in this address")
                            .help("write %20 instead; in a value between { and }, Marteko does that itself"));
                    }
                    seen.push_str(text);
                    pattern.push_str(&text.replace('{', "{{").replace('}', "}}"));
                }
                TextPart::Expr(e) => {
                    let code = self.open_value(e)?;
                    let rest = seen.split_once("://").map_or("", |(_, rest)| rest);
                    args.push(if rest.contains('?') {
                        format!("::marteko_server::query({code})")
                    } else if rest.contains('/') {
                        format!("::marteko_server::part({code})")
                    } else {
                        code
                    });
                    // `{url of shop}/items`: a whole start.
                    seen.push_str(if seen.is_empty() { "https://x" } else { "x" });
                    pattern.push_str("{}");
                }
            }
        }
        Ok(format!("format!({pattern:?}, {})", args.join(", ")))
    }

    /// A text that goes to another server, so a Secret can be in it.
    fn open_text(&mut self, value: &Expr) -> Result<String, Error> {
        let ExprKind::Text(parts) = &value.kind else {
            return Ok(format!("({}).to_string()", self.open_value(value)?));
        };
        let mut pattern = String::new();
        let mut args = Vec::new();
        for part in parts {
            match part {
                TextPart::Lit(text) => pattern.push_str(&text.replace('{', "{{").replace('}', "}}")),
                TextPart::Expr(e) => {
                    pattern.push_str("{}");
                    args.push(self.open_value(e)?);
                }
            }
        }
        Ok(format!("format!({pattern:?}, {})", args.join(", ")))
    }

    fn open_value(&mut self, e: &Expr) -> Result<String, Error> {
        let (code, ty) = self.expr(e, None)?;
        match ty {
            Type::Secret => Ok(format!("::marteko_server::open(&{code})")),
            _ if ty.printable() => Ok(code),
            _ => Err(err(e, format!("{} does not fit here", a(&ty.show())))
                .help("use a text, a number, a Secret, or one field: `{name of item}`")),
        }
    }

    /// The types that come from other servers, to check what comes back.
    pub(super) fn asked_def(&self) -> String {
        if !self.goes_outside {
            return String::new();
        }
        format!(
            "static __ASKED: ::std::sync::LazyLock<Vec<::marteko_server::TypeInfo>> = ::std::sync::LazyLock::new(|| vec![\n{}]);\n\n",
            self.type_infos(self.asked_types.clone())
        )
    }

    // ------------------------------------------------------------------
    // Only who asked waits for another server
    // ------------------------------------------------------------------

    /// Finds every function that asks another server, also through others.
    pub(super) fn find_outside(&mut self, programs: &[(String, Program)]) {
        let classes: Vec<&ClassDef> = programs.iter().flat_map(|(_, p)| &p.classes).collect();
        let blocks = programs.iter().flat_map(|(_, p)| actions::functions(p));
        let blocks = blocks.chain(&programs[0].1.functions).map(|f| (SERVER, f));
        let methods = classes.iter().flat_map(|d| d.methods.iter().map(|f| (d.name.as_str(), f)));
        let loose = programs[1..].iter().flat_map(|(_, p)| &p.functions).map(|f| ("", f));
        let mut calls: HashMap<String, HashSet<String>> = HashMap::new();
        for (class, f) in blocks.chain(methods).chain(loose) {
            let (asks, starts) = self.calls_of(class, f, &f.body, &classes);
            let key = format!("{class}.{}", f.name);
            // A database on another computer is another server too.
            if asks || (self.is_far() && self.uses_lists(&f.body)) {
                self.outside.insert(key.clone());
            }
            calls.insert(key, starts);
        }
        loop {
            let before = self.outside.len();
            for (key, starts) in &calls {
                if !starts.is_disjoint(&self.outside) {
                    self.outside.insert(key.clone());
                }
            }
            if self.outside.len() == before {
                self.starts_of = calls;
                return;
            }
        }
    }

    /// Does this part of a function ask another server itself? And which functions does
    /// it start?
    pub(super) fn calls_of(
        &self,
        class: &str,
        f: &Function,
        part: &[Stmt],
        classes: &[&ClassDef],
    ) -> (bool, HashSet<String>) {
        let info = self.classes.get(class);
        let own = |n: &String| info.is_some_and(|i| i.methods.contains_key(n));
        let mut starts: HashSet<String> = self
            .starts(part)
            .into_iter()
            .map(|n| if own(&n) { format!("{class}.{n}") } else { format!(".{n}") })
            .collect();
        // What every name is: a service, or a value with functions of its own.
        let mut types: Vec<(String, String)> = Vec::new();
        if let Some(info) = info {
            types.extend(info.uses.iter().cloned());
            types.extend(info.fields.iter().map(|(n, ty, _)| (n.clone(), ty.show())));
        }
        types.extend(f.uses.iter().chain(&f.params).map(|p| (p.name.clone(), p.ty.show())));
        let (mut posts, mut asks) = (false, false);
        let mut used: Vec<(Option<String>, String)> = Vec::new();
        usage::visit_stmts(
            &f.body,
            &mut |s| {
                if let Stmt::Let { ty, name, .. } | Stmt::ForEach { ty, name, .. } = s {
                    types.push((name.clone(), ty.show()));
                }
            },
            &mut |_| {},
        );
        usage::visit_stmts(
            part,
            // Its lines wait for each other, whatever they do.
            &mut |s| posts |= matches!(s, Stmt::Post { .. } | Stmt::Together { .. }),
            &mut |e| match &e.kind {
                ExprKind::Load(_) | ExprKind::Send(..) => asks = true,
                ExprKind::Method(base, name, _) | ExprKind::Field(base, name) => {
                    let base = match &base.kind {
                        ExprKind::Name(n) => Some(n.clone()),
                        _ => None,
                    };
                    used.push((base, name.clone()));
                }
                _ => {}
            },
        );
        for (base, name) in used {
            // Any class that acts as the contract can be behind it.
            let behind = |d: &&&ClassDef| match &base {
                Some(base) => types.iter().any(|(n, ty)| {
                    let ty = ty.split(' ').next().unwrap_or_default();
                    n == base && (d.name == ty || d.acts_as.iter().any(|(c, _)| c == ty))
                }),
                // Part of something larger: it can be any of them.
                None => true,
            };
            starts.extend(classes.iter().filter(behind).map(|d| format!("{}.{name}", d.name)));
        }
        (posts || asks, starts)
    }

    pub(super) fn reads(&self, owner: &str, function: &str) -> bool {
        self.readers.contains(&format!("{owner}.{function}"))
    }

    /// Refuses code that would let everybody wait for another server.
    pub(super) fn check_waiting(&mut self, programs: &[(String, Program)]) -> Result<(), Error> {
        for (file, p) in programs {
            // What starts by itself: the others are part of these.
            let answers = p.answers.iter().map(|a| (&a.function, "answer"));
            for (f, what) in answers.chain(p.every.iter().map(|e| (&e.function, "block"))) {
                if self.reads(SERVER, &f.name) {
                    continue;
                }
                self.server_changes = true;
                if self.outside.contains(&format!("{SERVER}.{}", f.name)) {
                    return Err(self.waits(f, what).in_file(file));
                }
            }
        }
        for s in &programs[0].1.services {
            self.check_service_waits(s, programs).map_err(|e| e.in_file(&programs[0].0))?;
        }
        Ok(())
    }

    /// What takes long.
    fn asks(&self) -> &'static str {
        if self.is_far() { "asks another server or a database on another computer" } else { "asks another server" }
    }

    fn waits(&self, f: &Function, what: &str) -> Error {
        let changed = usage::changed_names(&f.body);
        let name = self.classes[SERVER].fields.iter().map(|(n, ..)| n).find(|n| changed.contains(*n));
        let (shown, it) = match name {
            Some(n) => (format!("`{n}`"), format!("`{n}`")),
            None => ("what the server keeps".into(), "that".into()),
        };
        tok_err(&f.tok, format!("this {what} changes {shown} and {}, so everyone would wait for that one", self.asks()))
            .help(format!("keep {it} in a `database`, or in a class with `one for everyone:`; then nobody waits"))
    }

    fn check_service_waits(&self, s: &ServiceDef, programs: &[(String, Program)]) -> Result<(), Error> {
        let (key, class) = (s.key(), &s.class);
        if s.life != Life::Everyone {
            return Ok(()); // nobody else has it
        }
        let mut functions: Vec<&String> = self.classes[class].methods.keys().collect();
        functions.sort();
        let asks = |f: &&&String| self.outside.contains(&format!("{class}.{f}"));
        let Some(asking) = functions.iter().find(asks).copied() else {
            return Ok(());
        };
        if let Some(contract) = self.contracts.get(key) {
            functions.retain(|f| contract.contains_key(*f));
        }
        let Some(changing) = functions.into_iter().find(|f| !self.reads(key, f)) else {
            return Ok(());
        };
        if !self.reads(class, changing) {
            return Err(tok_err(&s.tok, format!("{class} is one for everyone: `{changing}` changes what it keeps, and `{asking}` {}, so everyone would wait for that one", self.asks()))
                .help(format!("move what it keeps to a class of its own, and let {class} use that")));
        }
        let other = programs.iter().flat_map(|(_, p)| &p.classes).find(|d| {
            d.acts_as.iter().any(|(c, _)| c == key) && !self.reads(&d.name, changing)
        });
        let other = other.map_or("another class", |d| &d.name);
        Err(tok_err(&s.tok, format!("`{changing}` of {key} changes something in {other}, so it runs for one visitor at a time, and {class} {}", self.asks()))
            .help(format!("let {other} keep nothing; for a test, `fake {key} {}` is easier than a class", lower_first(key))))
    }

    /// Rust code that reaches the server, for this answer or `every` block.
    pub(super) fn server_for(&self, name: &str) -> &'static str {
        if !self.reads(SERVER, name) {
            "__kept.change()"
        } else if self.server_changes && self.outside.contains(&format!("{SERVER}.{name}")) {
            // It can take a while, and others want to change it.
            "__kept.copy()"
        } else {
            "__kept.read()"
        }
    }
}
