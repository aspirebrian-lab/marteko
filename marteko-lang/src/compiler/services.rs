//! Services: `contract`, `acts as:`, `uses:`, and who makes what and when
//! (`one for everyone:`, `one per request:`, `new every time:`).
//!
//! Everything is decided here, while compiling: a server has no container that
//! looks services up while it runs. A service is an `Arc<RwLock<...>>`, and a
//! call to one of its functions locks it for that call only. Services never
//! use each other in a circle, so two calls can never wait for each other.

use super::*;
use crate::parser::{ContractDef, Life, ServiceDef};

/// A service that a name stands for, in the code being compiled.
#[derive(Clone)]
pub(super) struct ServiceVar {
    /// The contract or class after `uses:`.
    pub service: String,
    /// The Rust code that reaches it.
    path: String,
    def: Option<index::Place>,
}

/// The Rust field and name of a service that everyone shares.
fn shared_name(service: &str) -> String {
    format!("__one_{service}")
}

/// A class with services cannot compare or show those, but a list or a `type`
/// that holds one asks for it: it is only the same as itself.
pub(super) fn plain_impls(class: &str) -> String {
    format!(
        "impl PartialEq for {class} {{
    fn eq(&self, other: &Self) -> bool {{ ::std::ptr::eq(self, other) }}
}}

impl ::std::fmt::Debug for {class} {{
    fn fmt(&self, f: &mut ::std::fmt::Formatter) -> ::std::fmt::Result {{ f.write_str({class:?}) }}
}}

"
    )
}

/// A name followed by `, which uses ...` for every next one.
fn chain(path: &[&str]) -> String {
    path.join(", which uses ")
}

/// Checks in which file `contract`, `uses:` and the services can be.
pub(super) fn check_files(programs: &[(String, Program)]) -> Result<(), Error> {
    for (i, (file, p)) in programs.iter().enumerate() {
        if let Some(s) = p.services.first()
            && (i > 0 || p.server.is_none())
        {
            let e = tok_err(&s.tok, format!("`{}:` belongs in the server file", s.life.words()));
            return Err(e
                .help("put it below the line that starts with `server`")
                .in_file(file));
        }
        if programs[0].1.server.is_none()
            && let Some(tok) = p.classes.iter().find_map(|d| {
                d.uses.first().map(|f| &f.tok).or(d.data.first().map(|(_, tok)| tok))
            })
        {
            return Err(tok_err(tok, "only a server has services")
                .help("write `input:` instead of `uses:`, and keep it with `keep:`")
                .in_file(file));
        }
    }
    Ok(())
}

impl Compiler {
    /// Learns the functions of a contract.
    pub(super) fn learn_contract(&mut self, def: &ContractDef) -> Result<(), Error> {
        let mut functions = HashMap::new();
        for f in &def.functions {
            if let Some((_, tok)) = f.type_params.first() {
                return Err(tok_err(tok, "a function of a contract cannot be for any type")
                    .help("write it for one type"));
            }
            let mut sig = self.signature(f)?;
            // The classes decide what they do with an input, so lend it.
            sig.by_ref = sig.params.iter().map(|(_, t)| self.worth_borrowing(t)).collect();
            if functions.insert(f.name.clone(), sig).is_some() {
                let message = format!("{} already has a function `{}`", def.name, f.name);
                return Err(tok_err(&f.tok, message).help("pick another name"));
            }
        }
        self.contracts.insert(def.name.clone(), functions);
        Ok(())
    }

    /// Does the class have every function of the contracts it acts as?
    pub(super) fn check_acts_as(&self, def: &ClassDef) -> Result<(), Error> {
        let class = &def.name;
        for (i, (contract, tok)) in def.acts_as.iter().enumerate() {
            self.access(contract, tok)?;
            let Some(wanted) = self.contracts.get(contract) else {
                let e = tok_err(tok, format!("there is no contract `{contract}`"));
                return Err(match closest(contract, self.contracts.keys().map(String::as_str)) {
                    Some(s) => e.help(format!("did you mean `{s}`?")),
                    None => e.help(format!(
                        "describe it in its own file: `contract {contract}`, with the first lines of its functions below it"
                    )),
                });
            };
            if def.acts_as[..i].iter().any(|(c, _)| c == contract) {
                return Err(tok_err(tok, format!("`{contract}` is here twice")).help("remove one"));
            }
            if let Some((_, tok)) = def.type_params.first() {
                return Err(tok_err(tok, "a class for any type cannot act as a contract yet")
                    .help("write the class for one type"));
            }
            let mut names: Vec<&String> = wanted.keys().collect();
            names.sort();
            for name in names {
                let want = &wanted[name];
                let Some(have) = self.classes[class].methods.get(name) else {
                    return Err(tok_err(
                        tok,
                        format!("{class} has no function `{name}`, and {contract} needs it"),
                    )
                    .help(format!("add `function {name}` to {class}, with {}", shape(want))));
                };
                let f = def.methods.iter().find(|f| f.name == *name).expect("it has this function");
                let types = |s: &Signature| -> Vec<Type> {
                    s.params.iter().map(|(_, t)| t.clone()).collect()
                };
                if !have.type_params.is_empty()
                    || types(have) != types(want)
                    || have.returns != want.returns
                {
                    return Err(tok_err(
                        &f.tok,
                        format!("`{name}` is not like `{name}` in {contract}"),
                    )
                    .help(format!("{contract} wants {}", shape(want))));
                }
                if have.can_fail && !want.can_fail {
                    return Err(tok_err(
                        &f.tok,
                        format!("`{name}` can fail, but {contract} says it never does"),
                    )
                    .help(format!(
                        "add `can fail` to `{name}` in {contract}, or handle the failure here"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Learns the services of the server, and checks that each one can be made.
    pub(super) fn learn_services(&mut self, programs: &[(String, Program)]) -> Result<(), Error> {
        let start = &programs[0].0;
        self.file.clone_from(start);
        for s in &programs[0].1.services {
            self.learn_service(s, programs).map_err(|e| e.in_file(start))?;
        }
        // Everything after `uses:` must be there.
        for (file, p) in programs {
            self.file.clone_from(file);
            let classes = p.classes.iter().flat_map(|d| &d.uses);
            let tests = p.tests.iter().map(|t| &t.function);
            let blocks = actions::functions(p).chain(tests).flat_map(|f| &f.uses);
            for f in classes.chain(blocks) {
                self.access(&f.ty.show(), f.ty.token())?;
                self.check_used(&f.ty.show(), f.ty.token(), &f.name, programs).map_err(|e| e.in_file(file))?;
            }
        }
        for s in &programs[0].1.services {
            self.check_service(s.key(), &mut Vec::new())
                .map_err(|(message, help)| {
                    tok_err(&s.tok, message).help(help).in_file(start)
                })?;
        }
        Ok(())
    }

    fn learn_service(
        &mut self,
        s: &ServiceDef,
        programs: &[(String, Program)],
    ) -> Result<(), Error> {
        let class = &s.class;
        let auto_api = programs.iter().flat_map(|(_, p)| &p.apis).any(|api| {
            api.name == s.key() && crate::parser::api_class(&api.name) == *class
        });
        if !auto_api {
            self.access(class, &s.tok)?;
            self.access(s.key(), &s.tok)?;
        }
        if self.contracts.contains_key(class) {
            return Err(tok_err(&s.tok, format!("{class} is a contract, so it does nothing itself"))
                .help(format!("name the class that does it: `{}: MyClass as {class}`", s.life.words())));
        }
        if !self.classes.contains_key(class) {
            let e = tok_err(&s.tok, format!("there is no class `{class}`"));
            return Err(match closest(class, self.classes.keys().map(String::as_str)) {
                Some(s) => e.help(format!("did you mean `{s}`?")),
                None => e.help("a service is a `class`, in its own file"),
            });
        }
        if !self.params_of(class).is_empty() {
            return Err(tok_err(&s.tok, "a class for any type cannot be a service yet")
                .help("write the class for one type"));
        }
        if let Some((contract, tok)) = &s.contract {
            let def = programs.iter().flat_map(|(_, p)| &p.classes).find(|d| d.name == *class);
            if !def.is_some_and(|d| d.acts_as.iter().any(|(c, _)| c == contract)) {
                return Err(tok_err(tok, format!("{class} does not act as {contract}"))
                    .help(format!("add `acts as: {contract}` below `class {class}`")));
            }
        }
        if let Some(old) = self.services.insert(s.key().to_string(), s.clone()) {
            let message = format!("line {} gives {} already", old.tok.line, a(s.key()));
            return Err(tok_err(&s.tok, message).help("keep one of them"));
        }
        Ok(())
    }

    /// The contract or class after `uses:`. `Err` when it is not a service.
    pub(super) fn check_used(
        &self,
        name: &str,
        tok: &Token,
        var: &str,
        programs: &[(String, Program)],
    ) -> Result<(), Error> {
        if self.services.contains_key(name) {
            return Ok(());
        }
        if let Some(db) = self.database.as_ref().filter(|d| d.name == name) {
            return Err(tok_err(tok, format!("{name} is the database, and needs no other name"))
                .help(format!("write `uses: {name}`, and use its lists by their own names, like `{}`", db.first())));
        }
        // Registered, but under the name of its contract.
        let through = self.services.values().filter(|s| s.class == name);
        if let Some(s) = through.min_by_key(|s| s.key()) {
            return Err(
                tok_err(tok, format!("{name} is used through its contract, {}", s.key()))
                    .help(format!("write `uses: {} {var}`", s.key())),
            );
        }
        let line = if self.contracts.contains_key(name) {
            let acts = |d: &&ClassDef| d.acts_as.iter().any(|(c, _)| *c == name);
            let class = programs.iter().flat_map(|(_, p)| &p.classes).find(acts);
            let class = class.map_or("MyClass", |d| &d.name);
            format!("one for everyone: {class} as {name}")
        } else if self.classes.contains_key(name) {
            format!("one per request: {name}")
        } else {
            let known = self.contracts.keys().chain(self.classes.keys());
            let known = known.map(String::as_str).filter(|n| *n != server::SERVER);
            let e = tok_err(tok, format!("there is no contract or class `{name}`"));
            return Err(match closest(name, known) {
                Some(s) => e.help(format!("did you mean `{s}`?")),
                None => e.help("a service is a `contract` or a `class`, in its own file"),
            });
        };
        Err(tok_err(tok, format!("the server does not know who gives {}", a(name)))
            .help(format!("add `{line}` in {}, below `server`", programs[0].0)))
    }

    /// Follows what a service uses: no circles, and nothing that lives longer
    /// than what it holds. `path` is how we got here.
    fn check_service<'a>(
        &'a self,
        key: &'a str,
        path: &mut Vec<&'a str>,
    ) -> Result<(), (String, String)> {
        if let Some(at) = path.iter().position(|p| *p == key) {
            let mut circle = path[at..].to_vec();
            circle.push(key);
            return Err((
                format!("these services go in a circle: {}", chain(&circle)),
                "none of them can be made first; move what they share to a class that uses neither"
                    .into(),
            ));
        }
        path.push(key);
        let service = &self.services[key];
        let first = &self.services[path[0]];
        if service.life == Life::Request && first.life == Life::Everyone {
            return Err((
                format!(
                    "{} is one for everyone, but holds one per request: {}",
                    path[0],
                    chain(path)
                ),
                format!(
                    "the first visitor's {key} would stay forever; make {} `one per request:` too",
                    path[0]
                ),
            ));
        }
        for (_, used) in &self.classes[&service.class].uses {
            self.check_service(used, path)?;
        }
        path.pop();
        Ok(())
    }

    /// Every service that this one needs, and itself.
    fn with_needs<'a>(&'a self, key: &'a str, out: &mut Vec<&'a ServiceDef>) {
        let service = &self.services[key];
        out.push(service);
        for (_, used) in &self.classes[&service.class].uses {
            self.with_needs(used, out);
        }
    }

    /// The functions of a class that only read what it keeps: those can be
    /// used by many visitors at the same time.
    pub(super) fn find_readers(&mut self, def: &ClassDef) {
        let info = &self.classes[&def.name];
        // Any function of a class may change it.
        let classes: Vec<&String> = info
            .fields
            .iter()
            .filter(|(_, ty, _)| self.has_class_inside(ty, &mut HashSet::new()))
            .map(|(n, _, _)| n)
            .collect();
        // Per function that only reads: every name it mentions.
        let mut readers: HashMap<&str, HashSet<String>> = HashMap::new();
        for f in &def.methods {
            let changed = usage::changed_names(&f.body);
            let mut names = self.starts(&f.body);
            let mut on_expr = |e: &Expr| {
                if let ExprKind::Call(n, _) | ExprKind::Name(n) = &e.kind {
                    names.insert(n.clone());
                }
            };
            // What is given to the services that are made for this answer.
            let mut made = Vec::new();
            for used in &f.uses {
                self.with_needs(&used.ty.words[0].1, &mut made);
            }
            for s in made.iter().filter(|s| s.life != Life::Everyone) {
                usage::visit_expr(&s.make, &mut on_expr);
            }
            let reads = !info.fields.iter().any(|(n, _, _)| changed.contains(n))
                && !classes.iter().any(|n| names.contains(*n));
            if reads {
                readers.insert(&f.name, names);
            }
        }
        // A function that uses one that changes something, changes it too.
        loop {
            let changer = readers.iter().find(|(_, names)| {
                def.methods
                    .iter()
                    .any(|f| names.contains(&f.name) && !readers.contains_key(f.name.as_str()))
            });
            let Some(name) = changer.map(|(n, _)| *n) else {
                break;
            };
            readers.remove(name);
        }
        let found: Vec<String> =
            readers.into_keys().map(|f| format!("{}.{f}", def.name)).collect();
        self.readers.extend(found);
    }

    fn has_class_inside(&self, ty: &Type, seen: &mut HashSet<String>) -> bool {
        match ty {
            Type::List(t) | Type::Maybe(t) => self.has_class_inside(t, seen),
            Type::Named(n, _) if self.classes.contains_key(n) => true,
            Type::Named(n, args) => {
                if !seen.insert(ty.show()) {
                    return false;
                }
                let cases = self.choices.get(n).cloned().unwrap_or(vec![n.clone()]);
                args.iter().any(|t| self.has_class_inside(t, seen))
                    || cases.iter().any(|c| {
                        self.types
                            .get(c)
                            .is_some_and(|f| f.iter().any(|(_, t)| self.has_class_inside(t, seen)))
                    })
            }
            // `Item` can be a class too.
            Type::Param(_) => true,
            _ => false,
        }
    }

    /// Finds which functions of a contract only read, in every class that
    /// acts as it.
    pub(super) fn find_contract_readers(&mut self, programs: &[(String, Program)]) {
        let classes: Vec<&ClassDef> = programs.iter().flat_map(|(_, p)| &p.classes).collect();
        let mut found = Vec::new();
        for (contract, functions) in &self.contracts {
            for name in functions.keys() {
                let reads = classes
                    .iter()
                    .filter(|d| d.acts_as.iter().any(|(c, _)| c == contract))
                    .all(|d| self.readers.contains(&format!("{}.{name}", d.name)));
                if reads {
                    found.push(format!("{contract}.{name}"));
                }
            }
        }
        self.readers.extend(found);
    }

    fn receiver(&self, owner: &str, name: &str) -> &'static str {
        if self.readers.contains(&format!("{owner}.{name}")) {
            "&self"
        } else {
            "&mut self"
        }
    }

    /// A contract in Rust: a trait.
    pub(super) fn contract_def(&self, def: &ContractDef) -> String {
        let mut out = format!("trait {}: Send + Sync {{\n", def.name);
        for f in &def.functions {
            writeln!(out, "    {};", self.contract_header(&def.name, &f.name)).unwrap();
        }
        out.push_str("}\n\n");
        out
    }

    /// `fn save(&mut self, __0: &Message)`
    pub(super) fn contract_header(&self, contract: &str, name: &str) -> String {
        let sig = &self.contracts[contract][name];
        let mut args = vec![self.receiver(contract, name).to_string()];
        for (i, ((_, ty), by_ref)) in sig.params.iter().zip(&sig.by_ref).enumerate() {
            args.push(format!("__{i}: {}{}", if *by_ref { "&" } else { "" }, ty.rust()));
        }
        let returns = if sig.can_fail {
            format!("Result<{}, String>", sig.returns.rust())
        } else {
            sig.returns.rust()
        };
        format!("fn {}({}) -> {returns}", ident(name), args.join(", "))
    }

    /// A class that acts as a contract: passes every call on to its function.
    pub(super) fn acts_as_impls(&self, def: &ClassDef) -> String {
        let mut out = String::new();
        for (contract, _) in &def.acts_as {
            writeln!(out, "impl {contract} for {} {{", def.name).unwrap();
            let mut names: Vec<&String> = self.contracts[contract].keys().collect();
            names.sort();
            for name in names {
                let want = &self.contracts[contract][name];
                let have = &self.classes[&def.name].methods[name];
                let args: String = want
                    .by_ref
                    .iter()
                    .zip(&have.by_ref)
                    .enumerate()
                    .map(|(i, (lent, borrows))| match (lent, borrows) {
                        (true, false) => format!(", __{i}.clone()"),
                        _ => format!(", __{i}"),
                    })
                    .collect();
                // The class has its own function with this name; Rust takes that one.
                let call = format!("{}::{}(self{args})", def.name, ident(name));
                let call = if want.can_fail && !have.can_fail {
                    format!("Ok({call})")
                } else {
                    call
                };
                writeln!(out, "    {} {{ {call} }}", self.contract_header(contract, name)).unwrap();
            }
            out.push_str("}\n\n");
        }
        out
    }

    /// The Rust type of a service.
    pub(super) fn service_type(&self, key: &str) -> String {
        let what = if self.contracts.contains_key(key) {
            format!("dyn {key}")
        } else {
            key.to_string()
        };
        format!("::marteko_server::Service<{what}>")
    }

    /// The fields of a class for the services it has: the ones it uses, or for
    /// the server itself, the ones everyone shares.
    pub(super) fn service_fields(&self, class: &str) -> Vec<(String, String)> {
        let data = || (database::DATA.to_string(), "::marteko_server::Database".to_string());
        if class == server::SERVER {
            return self
                .shared_services()
                .iter()
                .map(|key| (shared_name(key), self.service_type(key)))
                .chain(self.lines.iter().cloned())
                .chain(self.database.iter().map(|_| data()))
                .chain((!self.faked.is_empty()).then(|| ("__fakes".into(), "__Fakes".into())))
                .collect();
        }
        let info = &self.classes[class];
        let services = info.uses.iter().map(|(n, key)| (ident(n), self.service_type(key)));
        services.chain(info.data.then(data)).collect()
    }

    fn shared_services(&self) -> Vec<String> {
        let mut keys: Vec<String> = self
            .services
            .iter()
            .filter(|(_, s)| s.life == Life::Everyone)
            .map(|(key, _)| key.clone())
            .collect();
        keys.sort();
        keys
    }

    /// Inside a function of a class: the services the class uses.
    pub(super) fn enter_class_services(&mut self, class: &str) {
        for (name, service) in self.classes[class].uses.clone() {
            let found = self.index.described(
                &format!("{class}.{name}"),
                String::new(),
                Var::new(Type::Nothing, ""),
            );
            let var = ServiceVar {
                service,
                path: format!("self.{}", ident(&name)),
                def: found.def,
            };
            self.services_here.insert(name, var);
        }
    }

    /// The start of an answer: finds or makes every service it uses.
    pub(super) fn enter_answer_services(&mut self, f: &Function) -> Result<String, Error> {
        let mut code = String::new();
        for used in &f.uses {
            let key = used.ty.words[0].1.clone();
            let value = self.give(&key, "self.")?;
            writeln!(code, "    let {} = {value};", ident(&used.name)).unwrap();
        }
        for used in &f.uses {
            if self.lookup(&used.name).is_some() || self.services_here.contains_key(&used.name) {
                return Err(tok_err(&used.tok, format!("`{}` exists already", used.name))
                    .help("give this service another name"));
            }
            let service = used.ty.words[0].1.clone();
            let mut var = Var::new(Type::Named(service.clone(), Vec::new()), "");
            var.note = self.life_note(&service);
            let var = self.index.made(&used.tok, &used.name, var);
            self.use_service(&used.name, &service, var.def);
        }
        Ok(code)
    }

    /// From here, `name` is a service.
    pub(super) fn use_service(&mut self, name: &str, service: &str, def: Option<index::Place>) {
        let here = ServiceVar {
            service: service.to_string(),
            path: ident(name),
            def,
        };
        self.services_here.insert(name.to_string(), here);
    }

    /// For editors: a name that is a service.
    pub(super) fn see_service(&self, tok: &Token, name: &str) {
        let here = &self.services_here[name];
        let service = &here.service;
        let mut shown = Var::new(Type::Named(service.clone(), Vec::new()), "");
        shown.def = here.def;
        shown.note = if self.fakes_here.contains_key(name) {
            format!("stands in for {service} in this test")
        } else {
            self.life_note(service)
        };
        self.index.see_var(tok, name, &shown);
    }

    fn life_note(&self, service: &str) -> String {
        self.services.get(service).map_or(String::new(), |s| {
            let by = if s.class == service {
                String::new()
            } else {
                format!(", given by {}", s.class)
            };
            format!("service: {}{by}", s.life.words())
        })
    }

    /// Rust code for a service: the shared one, the one of this request, or a
    /// new one. `shared` is how to reach the shared ones from here.
    fn give(&mut self, key: &str, shared: &str) -> Result<String, Error> {
        let service = self.services[key].clone();
        let name = shared_name(key);
        if service.life == Life::Everyone {
            return Ok(format!("{shared}{name}.clone()"));
        }
        let value = self.make(&service, shared)?;
        let ty = self.service_type(key);
        Ok(if service.life == Life::Request {
            format!("__request.{name}.get_or_init(|| -> {ty} {{ {value} }}).clone()")
        } else {
            format!("{{ let __new: {ty} = {value}; __new }}")
        })
    }

    /// Rust code that makes a service, with everything it uses.
    fn make(&mut self, service: &ServiceDef, shared: &str) -> Result<String, Error> {
        let mut given = Vec::new();
        for (name, used) in self.classes[&service.class].uses.clone() {
            given.push((name, self.give(&used, shared)?));
        }
        if self.classes[&service.class].data {
            given.push((database::DATA.into(), format!("{shared}{}.clone()", database::DATA)));
        }
        // What is after `with` stands in the server file, wherever it is made.
        let (file, i) = (self.file.clone(), self.index.file);
        self.file.clone_from(&self.start);
        self.index.file = 0;
        self.given_services = Some(given);
        let value = self.expr(&service.make, None).map_err(|e| e.in_file(&self.file));
        self.given_services = None;
        (self.file, self.index.file) = (file, i);
        let value = format!("::marteko_server::service({})", value?.0);
        let key = service.key();
        if !self.faked.contains(key) {
            return Ok(value);
        }
        let ty = self.service_type(key);
        Ok(format!(
            "match {shared}__fakes.{key}.clone() {{ Some(__fake) => {{ let __fake: {ty} = ::marteko_server::service(__fake); __fake }} None => {value} }}"
        ))
    }

    /// The services of one request: each is made when it is needed first.
    pub(super) fn request_def(&self) -> String {
        let mut keys: Vec<&String> = self.services.keys().collect();
        keys.retain(|k| self.services[*k].life == Life::Request);
        keys.sort();
        let mut out = String::from("#[derive(Default)]\nstruct __Request {\n");
        for key in keys {
            let ty = self.service_type(key);
            writeln!(out, "    {}: ::std::sync::OnceLock<{ty}>,", shared_name(key)).unwrap();
        }
        out.push_str("}\n\n");
        out
    }

    /// In `main`: makes the services that everyone shares. Gives their names.
    pub(super) fn make_shared(&mut self, code: &mut String) -> Result<Vec<String>, Error> {
        let shared = self.shared_services();
        // What a service uses is made before it.
        let mut order: Vec<String> = Vec::new();
        for key in &shared {
            let mut needs = Vec::new();
            self.with_needs(key, &mut needs);
            for s in needs.iter().rev().filter(|s| s.life == Life::Everyone) {
                if !order.iter().any(|k| k == s.key()) {
                    order.push(s.key().to_string());
                }
            }
        }
        for key in &order {
            let value = self.make(&self.services[key].clone(), "")?;
            let (name, ty) = (shared_name(key), self.service_type(key));
            writeln!(code, "    let {name}: {ty} = {value};").unwrap();
        }
        // The others are made later; check here that they can be.
        let mut others: Vec<String> =
            self.services.keys().filter(|k| !shared.contains(k)).cloned().collect();
        others.sort();
        for key in others {
            self.give(&key, "")?;
        }
        Ok(shared.iter().map(|key| shared_name(key)).collect())
    }

    /// `in store save with message`, when `store` is a service.
    pub(super) fn service_call(
        &mut self,
        expr: &Expr,
        base: &Expr,
        name: &str,
        args: &[Expr],
        want: Option<&Type>,
    ) -> Option<Result<(String, Type), Error>> {
        let ExprKind::Name(n) = &base.kind else {
            return None;
        };
        let var = self.services_here.get(n)?.clone();
        Some(self.call_service(expr, (base, n), &var, name, args, want))
    }

    fn call_service(
        &mut self,
        expr: &Expr,
        (base, base_name): (&Expr, &str),
        var: &ServiceVar,
        name: &str,
        args: &[Expr],
        want: Option<&Type>,
    ) -> Result<(String, Type), Error> {
        let service = &var.service;
        self.see_service(&base.tok, base_name);
        let contract = self.contracts.get(service);
        let sig = match contract {
            Some(functions) => functions.get(name),
            None => self.classes[service].methods.get(name),
        };
        let Some(sig) = sig.cloned() else {
            let Some(functions) = contract else {
                return Err(self.class_member_error(service, name, expr));
            };
            let mut names: Vec<&str> = functions.keys().map(String::as_str).collect();
            names.sort();
            let e = err(expr, format!("{service} has no function `{name}`"));
            return Err(match closest(name, names.iter().copied()) {
                Some(s) => e.help(format!("did you mean `{s}`?")),
                None => e.help(format!("its functions are: {}", names.join(", "))),
            });
        };
        if self.closures > 0 {
            return Err(
                err(expr, "a service cannot be used inside `where`").help(format!(
                    "call `{name}` on its own line first, and use the result"
                )),
            );
        }
        let key = format!("{service}.{name}");
        self.index.see(&expr.tok, &key, None, format!("function of {service}"));
        let (types, inputs, returns) =
            self.argument_list(expr, &key, &sig, args, want, Bindings::new())?;
        // The inputs come first: they can use the same service, and it is
        // locked only while its function runs.
        let mut call = String::from("{ ");
        let mut names = Vec::new();
        for (i, input) in inputs.iter().enumerate() {
            write!(call, "let __in{i} = {input}; ").unwrap();
            names.push(format!("__in{i}"));
        }
        let lock = if self.readers.contains(&key) {
            "read"
        } else {
            "change"
        };
        write!(
            call,
            "::marteko_server::{lock}(&{}).{}{types}({}) }}",
            var.path,
            ident(name),
            names.join(", ")
        )
        .unwrap();
        let code = if sig.can_fail {
            self.fallible(call, name, expr)?
        } else {
            call
        };
        Ok((code, returns))
    }
}

/// "`input: Id, Text`, `returns: Number` and `can fail`"
fn shape(sig: &Signature) -> String {
    let mut parts = Vec::new();
    if !sig.params.is_empty() {
        let inputs: Vec<String> =
            sig.params.iter().map(|(n, t)| format!("{} {n}", t.show())).collect();
        parts.push(format!("`input: {}`", inputs.join(", ")));
    }
    if sig.returns != Type::Nothing {
        parts.push(format!("`returns: {}`", sig.returns.show()));
    }
    if sig.can_fail {
        parts.push("`can fail`".into());
    }
    match parts.split_last() {
        None => "no inputs, and nothing it gives back".into(),
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}
