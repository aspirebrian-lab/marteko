//! `database ChatData`: lists that stay when the server stops.
//!
//! A list of a database can be used like any other one. When nothing better is
//! known, it is read as a whole and the rest is ordinary Rust. But mostly a database can
//! find what is asked itself, and then only the answer leaves it (`database/questions.rs`).
//!
//! An answer or an action that changes the database becomes one unit: everything
//! it changed is stored together, or nothing is.

use super::*;
use crate::parser::{DatabaseDef, DatabaseKind};
use server::SERVER;

mod login;
mod questions;
pub(super) use login::check_answer as check_login;
use questions::{Q, kind};

pub(super) struct Database {
    pub name: String,
    /// The name of each list, and the type of what is in it.
    lists: Vec<(String, String)>,
    /// What is in a list when it is new, by the name of the list.
    starts: Vec<(String, Expr)>,
    /// The number of the file it is in.
    file: usize,
}

impl Database {
    /// The name of one of its lists, for an example.
    pub fn first(&self) -> &str {
        &self.lists[0].0
    }
}

/// The field of the server, and of every class that uses the database.
pub(super) const DATA: &str = "__data";

/// Two names that are the same for some databases: those see no difference between `a`
/// and `A`.
fn same<'a>(names: impl Iterator<Item = &'a str>) -> Option<(&'a str, &'a str)> {
    let mut seen: Vec<&str> = Vec::new();
    for name in names {
        if let Some(other) = seen.iter().find(|n| n.eq_ignore_ascii_case(name)) {
            return Some((other, name));
        }
        seen.push(name);
    }
    None
}

impl Compiler {
    /// Learns the database, and checks everything that uses it.
    pub(super) fn learn_database(&mut self, programs: &[(String, Program)]) -> Result<(), Error> {
        let files = programs.iter().enumerate();
        let mut all = files.flat_map(|(i, (file, p))| p.databases.iter().map(move |d| (i, file, d)));
        if let Some((i, file, def)) = all.next() {
            self.file.clone_from(file);
            self.learn_lists(def, i, programs).map_err(|e| e.in_file(file))?;
        }
        self.check_place(programs)?;
        if let Some((_, file, second)) = all.next() {
            return Err(tok_err(&second.tok, "a server has one database")
                .help("put every list below the first `database`; then they are stored together too")
                .in_file(file));
        }
        for (file, p) in programs {
            self.file.clone_from(file);
            let tests = p.tests.iter().map(|t| &t.function);
            let blocks = actions::functions(p).chain(tests).map(|f| &f.data);
            for used in blocks.chain(p.classes.iter().map(|d| &d.data)) {
                self.check_data(used).map_err(|e| e.in_file(file))?;
            }
            for d in p.classes.iter().filter(|d| !d.data.is_empty()) {
                let inputs = d.inputs.iter().chain(&d.uses).chain(&d.settings).map(|f| (&f.name, &f.tok));
                let mut names = inputs.chain(d.methods.iter().map(|f| (&f.name, &f.tok)));
                if let Some((name, tok)) = names.find(|(name, _)| self.list_named(name).is_some()) {
                    return Err(tok_err(tok, format!("`{name}` is a list of the database here already"))
                        .help("pick another name")
                        .in_file(file));
                }
            }
        }
        Ok(())
    }

    /// `database ShopData` in app.settings must be about the database of the program.
    fn check_place(&self, programs: &[(String, Program)]) -> Result<(), Error> {
        let Some(place) = self.settings.as_ref().and_then(|s| s.database.as_ref()) else {
            return Ok(());
        };
        if self.database.as_ref().is_some_and(|d| d.name == place.name) {
            return Ok(());
        }
        let e = tok_err(&place.tok, format!("there is no database `{}`", place.name));
        let e = match &self.database {
            Some(d) => e.help(format!("the database of this server is called `{}`", d.name)),
            None => e.help(format!("describe it in a .mko file first: `database {}`, with its lists below it", place.name)),
        };
        let (file, _) = programs.iter().find(|(_, p)| p.settings.is_some()).expect("there are settings");
        Err(e.in_file(file))
    }

    /// The names without a service after `uses:`.
    fn check_data(&self, used: &[(String, Token)]) -> Result<(), Error> {
        for (i, (name, tok)) in used.iter().enumerate() {
            let db = self.database.as_ref().map(|d| d.name.as_str());
            if db == Some(name) {
                self.access(name, tok)?;
            }
            if db != Some(name) {
                if let Some(e) = self.settings_without_name(name, tok) {
                    return Err(e);
                }
                if self.contracts.contains_key(name) || self.classes.contains_key(name) {
                    return Err(tok_err(tok, "this service has no name yet")
                        .help(format!("write `uses: {name} {}`", lower_first(name))));
                }
                let known = self.contracts.keys().chain(self.classes.keys()).map(String::as_str);
                let known = known.filter(|n| *n != SERVER).chain(db);
                let e = tok_err(tok, format!("there is no database or service `{name}`"));
                return Err(match closest(name, known) {
                    Some(s) => e.help(format!("did you mean `{s}`?")),
                    None => e.help(format!(
                        "describe a database with `database {name}`, and its lists below it"
                    )),
                });
            }
            if i > 0 {
                return Err(tok_err(tok, format!("`{name}` is here twice")).help("remove one"));
            }
        }
        Ok(())
    }

    fn learn_lists(
        &mut self,
        def: &DatabaseDef,
        file: usize,
        programs: &[(String, Program)],
    ) -> Result<(), Error> {
        let name = &def.name;
        if !self.server_mode {
            return Err(tok_err(&def.tok, "only a server has a database").help(format!(
                "start {} with `server` and a name, like `server Chat`",
                programs[0].0
            )));
        }
        let action = format!("__action_{name}");
        if self.types.contains_key(name)
            || self.classes.contains_key(name)
            || self.contracts.contains_key(name)
            || self.choices.contains_key(name)
            || self.case_of.contains_key(name)
            || BUILT_IN_TYPES.contains(&name.as_str())
            || programs.iter().flat_map(|(_, p)| &p.actions).any(|f| f.name == action)
        {
            return Err(tok_err(&def.tok, format!("`{name}` exists already"))
                .help("give the database another name, like `ShopData`"));
        }
        let mut lists: Vec<(String, String)> = Vec::new();
        for l in &def.lists {
            let ty = self.resolve(&l.ty)?;
            let Type::List(item) = &ty else {
                let message = format!("a database keeps lists, and this is {}", a(&ty.show()));
                return Err(tok_err(l.ty.token(), message)
                    .help(format!("write `List of {} {}`", ty.show(), l.name)));
            };
            let item = match &**item {
                Type::Named(n, args) if args.is_empty() && self.types.contains_key(n) => n.clone(),
                other => {
                    let message = format!(
                        "a database keeps lists of your own `type`, and not of {}",
                        other.show()
                    );
                    return Err(tok_err(l.ty.token(), message)
                        .help("describe what is in it, like `type Message`, with `Id id` and its other fields below it"));
                }
            };
            self.check_stored(&item, l.ty.token())?;
            let names = lists.iter().map(|(n, _)| n.as_str()).chain([l.name.as_str()]);
            if let Some((one, two)) = same(names) {
                let why = if one == two {
                    ""
                } else {
                    "a database sees no difference between small and capital letters; "
                };
                return Err(tok_err(&l.tok, format!("{name} has a list `{one}` already"))
                    .help(format!("{why}pick another name")));
            }
            let lower = l.name.to_ascii_lowercase();
            if let Some(start) = ["sqlite_", "pg_"].into_iter().find(|s| lower.starts_with(s)) {
                let message = format!("a database keeps names that start with `{start}` for itself");
                return Err(tok_err(&l.tok, message).help("pick another name"));
            }
            lists.push((l.name.clone(), item));
        }
        self.database = Some(Database { name: name.clone(), lists, starts: def.starts.clone(), file });
        Ok(())
    }

    /// Can this `type` be kept in a database?
    fn check_stored(&self, name: &str, tok: &Token) -> Result<(), Error> {
        let fields = &self.types[name];
        let one = a(name);
        match fields.iter().find(|(n, _)| n == "id") {
            Some((_, Type::Id)) => {}
            Some((_, other)) => {
                let message =
                    format!("the `id` of {one} is {}, and a database needs an Id", a(&other.show()));
                return Err(tok_err(tok, message).help(format!("write `Id id` in `type {name}`")));
            }
            None => {
                let message = format!("{one} has no `Id id`, so a database cannot tell them apart");
                return Err(tok_err(tok, message).help(format!(
                    "add `Id id` below `type {name}`; the database fills it in"
                )));
            }
        }
        let wrong = fields.iter().find_map(|(_, ty)| match ty {
            Type::Password => None,
            Type::Maybe(t) if **t == Type::Password => None,
            _ => self.not_sendable(ty, &mut HashSet::from([name.to_string()])),
        });
        if let Some(part) = wrong {
            let message =
                format!("{one} cannot be stored yet, because it holds {}", a(&part.show()));
            if part == Type::Password {
                return Err(tok_err(tok, format!("{one} has a Password inside something else"))
                    .help(format!("a database keeps a Password only as a field of its own: put `Password password` in `type {name}`")));
            }
            return Err(tok_err(tok, message).help(
                "a database keeps texts, numbers, Booleans, your own `type` (data) and lists of those",
            ));
        }
        if let Some((x, y)) = same(fields.iter().map(|(n, _)| n.as_str())) {
            let message = format!("{one} has `{x}` and `{y}`, and a database sees no difference");
            return Err(tok_err(tok, message).help("give one of them another name"));
        }
        Ok(())
    }

    /// Is this type in the database? Then `new` can leave out its id.
    pub(super) fn is_stored(&self, name: &str) -> bool {
        self.database.as_ref().is_some_and(|d| d.lists.iter().any(|(_, t)| t == name))
    }

    /// A list of the database: its name, and the type of what is in it.
    fn list_named(&self, name: &str) -> Option<&(String, String)> {
        self.database.as_ref()?.lists.iter().find(|(n, _)| n == name)
    }

    pub(super) fn table_index(&self, name: &str) -> Option<usize> {
        self.database.as_ref()?.lists.iter().position(|(list, _)| list == name)
    }

    /// The fields of a stored type: `id` first.
    pub(super) fn stored_fields(&self, item: &str) -> Vec<(String, Type)> {
        let mut fields = self.types[item].clone();
        let id = fields.iter().position(|(n, _)| n == "id").expect("checked in check_stored");
        fields[..=id].rotate_right(1);
        fields
    }

    /// Finds every function that may change the database, also through others.
    pub(super) fn find_writers(&mut self, programs: &[(String, Program)]) {
        if self.database.is_none() {
            return;
        }
        let classes: Vec<&ClassDef> = programs.iter().flat_map(|(_, p)| &p.classes).collect();
        let own = programs[0].1.functions.iter();
        let blocks = programs.iter().flat_map(|(_, p)| actions::functions(p)).chain(own);
        let blocks = blocks.map(|f| (SERVER, !f.data.is_empty(), f));
        let methods = classes.iter().flat_map(|d| {
            let data = !d.data.is_empty();
            d.methods.iter().map(move |f| (d.name.as_str(), data, f))
        });
        let mut calls: HashMap<String, HashSet<String>> = HashMap::new();
        let mut writers = HashSet::new();
        let mut searches: HashMap<String, HashSet<String>> = HashMap::new();
        for (class, data, f) in blocks.chain(methods) {
            let key = format!("{class}.{}", f.name);
            let mut services: HashMap<String, String> =
                self.classes[class].uses.iter().cloned().collect();
            services.extend(f.uses.iter().map(|used| (used.name.clone(), used.ty.show())));
            let own = self.starts(&f.body).into_iter().map(|n| format!("{class}.{n}"));
            let mut starts: HashSet<String> = own.collect();
            let mut writes = false;
            // How often it names a list, without where it is only about one item.
            let named: RefCell<HashMap<String, i32>> = RefCell::default();
            let mut on_stmt = |s: &Stmt| {
                if let Stmt::Add { list, .. } | Stmt::Remove { list, .. } | Stmt::Update { list, .. } = s
                    && let ExprKind::Name(n) = &list.kind
                {
                    writes |= data && self.list_named(n).is_some();
                    *named.borrow_mut().entry(n.clone()).or_default() -= 1;
                }
                if let Stmt::ChangeAll { list, wheres, .. } = s
                    && let ExprKind::Name(n) = &list.kind
                    && self.list_named(n).is_some()
                {
                    writes |= data;
                    if wheres.iter().any(|cond| self.finds_by_id(n, cond)) {
                        *named.borrow_mut().entry(n.clone()).or_default() -= 1;
                    }
                }
            };
            let mut on_expr = |e: &Expr| {
                if let ExprKind::Name(list) = &e.kind
                    && self.list_named(list).is_some()
                {
                    *named.borrow_mut().entry(list.clone()).or_default() += 1;
                }
                if let ExprKind::Find(list, cond) = &e.kind
                    && let ExprKind::Name(list) = &list.kind
                    && self.finds_by_id(list, cond)
                {
                    *named.borrow_mut().entry(list.clone()).or_default() -= 1;
                }
                if let ExprKind::Method(base, name, _) | ExprKind::Field(base, name) = &e.kind
                    && let ExprKind::Name(base) = &base.kind
                    && let Some(service) = services.get(base)
                {
                    // Any class that acts as the contract can be behind it.
                    let behind = classes.iter().filter(|d| {
                        d.name == *service || d.acts_as.iter().any(|(c, _)| c == service)
                    });
                    starts.extend(behind.map(|d| format!("{}.{name}", d.name)));
                }
            };
            usage::visit_stmts(&f.body, &mut on_stmt, &mut on_expr);
            if writes {
                writers.insert(key.clone());
            }
            searches.insert(key.clone(), named.into_inner().into_iter().filter(|(_, n)| *n > 0).map(|(list, _)| list).collect());
            calls.insert(key, starts);
        }
        loop {
            let more: Vec<String> = calls
                .iter()
                .filter(|(key, starts)| !writers.contains(*key) && !starts.is_disjoint(&writers))
                .map(|(key, _)| key.clone())
                .collect();
            if more.is_empty() {
                break;
            }
            writers.extend(more);
        }
        // Also in what they use.
        let mut todo: Vec<&String> = writers.iter().collect();
        let mut seen: HashSet<&String> = HashSet::new();
        while let Some(key) = todo.pop() {
            if seen.insert(key) {
                self.searched.extend(searches.get(key).into_iter().flatten().cloned());
                todo.extend(calls.get(key).into_iter().flatten());
            }
        }
        self.writers = writers;
    }

    /// `id is wanted`, maybe with more conditions. What is wanted is the same for every item.
    fn finds_by_id(&self, list: &str, cond: &Expr) -> bool {
        match &cond.kind {
            ExprKind::And(a, b) => self.finds_by_id(list, a) || self.finds_by_id(list, b),
            ExprKind::Compare(Cmp::Is, a, b) => {
                let is_id = |e: &Expr| matches!(&e.kind, ExprKind::Name(n) if n == "id");
                let item = self.list_named(list).map(|(_, item)| &self.types[item]);
                let fixed = |e: &Expr| {
                    let mut fixed = true;
                    usage::visit_expr(e, &mut |e| {
                        if let ExprKind::Name(n) = &e.kind {
                            fixed &= item.is_some_and(|fields| fields.iter().all(|(f, _)| f != n));
                        }
                    });
                    fixed
                };
                (is_id(a) && fixed(b)) || (is_id(b) && fixed(a))
            }
            _ => false,
        }
    }

    /// The block of an answer, an action or `every` that changes the database: all
    /// of it happens, or nothing.
    pub(super) fn as_unit(&self, f: &Function, sig: &Signature, body: String) -> String {
        let whole = ["__action_", "__answer", "__every"].iter().any(|start| f.name.starts_with(start));
        if !whole || !self.writers.contains(&self.current) {
            return body;
        }
        let (returns, worked) = if sig.can_fail {
            (format!("Result<{}, String>", sig.returns.rust()), "__out.is_ok()")
        } else {
            (sig.returns.rust(), "true")
        };
        let begin = if self.changes_memory() { "begin_once" } else { "begin" };
        format!(
            "    let __unit = self.{DATA}.{begin}();\n    let __out = (|| -> {returns} {{\n{body}    }})();\n    __unit.end({worked});\n    __out\n"
        )
    }

    /// Is the database on another computer, in some environment?
    pub(super) fn is_far(&self) -> bool {
        use DatabaseKind::{MartekoAzure, MartekoFar, MongoDb, Postgres, SqlServer};
        [Postgres, SqlServer, MongoDb, MartekoAzure, MartekoFar].into_iter().any(|k| self.has_kind(k))
    }

    /// Does app.settings say where the database is?
    pub(super) fn has_place(&self) -> bool {
        self.settings.as_ref().is_some_and(|s| s.database.is_some())
    }

    /// Does some environment have this kind of database?
    pub(super) fn has_kind(&self, kind: DatabaseKind) -> bool {
        let place = self.settings.as_ref().and_then(|s| s.database.as_ref());
        place.is_some_and(|p| p.places.iter().any(|p| p.kind == kind))
    }

    /// Does this part of the program use a list of the database itself?
    pub(super) fn uses_lists(&self, part: &[Stmt]) -> bool {
        let mut found = false;
        let is_list = |e: &Expr| matches!(&e.kind, ExprKind::Name(n) if self.list_named(n).is_some());
        let mut lists = false;
        usage::visit_stmts(
            part,
            &mut |s| {
                if let Stmt::Add { list, .. } | Stmt::Remove { list, .. } | Stmt::Update { list, .. } = s {
                    lists |= is_list(list);
                }
            },
            &mut |e| found |= is_list(e),
        );
        found || lists
    }

    /// A database on another computer can ask for a unit again. Does this one change
    /// something in memory, in a service that everyone has? That cannot be done twice.
    fn changes_memory(&self) -> bool {
        if !self.is_far() {
            return false;
        }
        let mut todo = vec![&self.current];
        let mut seen: HashSet<&String> = HashSet::new();
        while let Some(key) = todo.pop() {
            if !seen.insert(key) {
                continue;
            }
            let class = key.split('.').next().unwrap_or_default();
            if class != SERVER && self.classes.contains_key(class) && !self.readers.contains(key) {
                return true;
            }
            todo.extend(self.starts_of.get(key).into_iter().flatten());
        }
        false
    }

    /// `messages` in code that does not use the database: what is wrong, and help.
    pub(super) fn not_used_here(&self, name: &str) -> Option<(String, String)> {
        self.list_named(name)?;
        let db = &self.database.as_ref()?.name;
        let place = match (&self.class, self.starts_with) {
            (Some(c), _) if c != SERVER => format!("`class {c}`"),
            (Some(_), word @ ("answer" | "action" | "test")) => format!("the first line of this {word}"),
            (Some(_), word) if word != "function" => "the first line of this block".into(),
            _ => {
                return Some((
                    format!("`{name}` is a list of {db}, and a function cannot use that"),
                    format!("give the function what it needs with `input:`, or put it in a class with `uses: {db}`"),
                ));
            }
        };
        Some((
            format!("`{name}` is a list of {db}, and that is not used here"),
            format!("add `uses: {db}` below {place}"),
        ))
    }

    /// The start of a function: the lists of the database that it can use.
    pub(super) fn enter_data(&mut self, f: &Function, class: Option<&str>) -> Result<(), Error> {
        let from_class = class.is_some_and(|c| self.classes[c].data);
        let Some(db) = self.database.as_ref().filter(|_| from_class || !f.data.is_empty()) else {
            return Ok(());
        };
        for (list, item) in &db.lists {
            if self.scopes[0].contains_key(list) {
                let tok = f.data.first().map_or(&f.tok, |(_, tok)| tok);
                return Err(tok_err(tok, format!("the server keeps something called `{list}` too"))
                    .help(format!("give it another name than the list of {}", db.name)));
            }
            let ty = Type::List(Box::new(Type::Named(item.clone(), Vec::new())));
            let mut var = Var::new(ty, self.everything(list, item));
            var.table = true;
            var.readonly = true;
            var.readonly_why = Some("a list of a database changes with `add`, `remove` and `update`");
            let key = format!("{}.{list}", db.name);
            let var = self.index.described(&key, format!("in the database {}", db.name), var);
            self.scopes[0].insert(list.clone(), var);
        }
        Ok(())
    }

    /// What cannot be used behind `=` in a database.
    fn check_start(&self, list: &str, start: &Expr) -> Result<(), Error> {
        let mut wrong = None;
        usage::visit_expr(start, &mut |e| {
            let (ExprKind::Name(n) | ExprKind::Call(n, _)) = &e.kind else {
                return;
            };
            let found = if self.list_named(n).is_some() {
                err(e, format!("`{n}` is a list of the database, and that is not there yet"))
                    .help(format!("give `{list}` its first items with a function"))
            } else if self.classes[SERVER].methods.contains_key(n) {
                err(e, format!("`{n}` belongs to the server, and that is not there yet"))
                    .help("put this function in another file, like `start.mko`")
            } else if self.functions.get(n).is_some_and(|sig| sig.can_fail) {
                err(e, format!("`{n}` can fail, and nobody can handle that here"))
                    .help("use a function that always gives a list back")
            } else {
                return;
            };
            wrong.get_or_insert(found);
        });
        wrong.map_or(Ok(()), Err)
    }

    /// What is in every list when it is new. Nothing of the server is there yet, so
    /// it can only use functions.
    fn first_items(&mut self, programs: &[(String, Program)]) -> Result<HashMap<String, String>, Error> {
        let Some(db) = &self.database else {
            return Ok(HashMap::new());
        };
        let (starts, lists, file) = (db.starts.clone(), db.lists.clone(), db.file);
        self.file.clone_from(&programs[file].0);
        self.index.file = file;
        let mut out = HashMap::new();
        for (list, start) in starts {
            let item = lists.iter().find(|(n, _)| *n == list).map(|(_, item)| item.clone());
            let ty = Type::List(Box::new(Type::Named(item.expect("it is a list"), Vec::new())));
            let code = self.check_start(&list, &start).and_then(|()| self.expect(&start, &ty));
            out.insert(list, self.tolerate(code).map_err(|e| e.in_file(&programs[file].0))?);
        }
        self.file.clone_from(&programs[0].0);
        self.index.file = 0;
        Ok(out)
    }

    /// The Rust code that stores every type of the database, and the tables.
    pub(super) fn database_def(&mut self, programs: &[(String, Program)]) -> Result<String, Error> {
        let first = self.first_items(programs)?;
        let Some(db) = &self.database else {
            return Ok(String::new());
        };
        let mut out = String::new();
        let items: BTreeSet<&String> = db.lists.iter().map(|(_, item)| item).collect();
        for item in items {
            let mut read = String::new();
            let mut values = String::new();
            for (i, (name, ty)) in self.stored_fields(item).iter().enumerate() {
                let name = ident(name);
                let (inner, optional) = match ty {
                    Type::Maybe(t) => (&**t, "_optional"),
                    t => (t, ""),
                };
                if in_column(inner) {
                    write!(read, "{name}: ::marteko_server::Field::read(row, {i}), ").unwrap();
                } else {
                    write!(read, "{name}: ::marteko_server::unpack{optional}(row, {i}), ").unwrap();
                }
                write!(values, "{}, ", stored_value(ty, &format!("self.{name}"))).unwrap();
            }
            write!(
                out,
                "impl ::marteko_server::Stored for {item} {{
    fn read(row: &::marteko_server::Row) -> Self {{ {item} {{ {read}}} }}
    fn values(&self) -> Vec<::marteko_server::Value<'_>> {{ vec![{values}] }}
    fn id(&mut self) -> &mut u64 {{ &mut self.id }}
}}

"
            )
            .unwrap();
        }
        // For `.value()` in the questions.
        write!(
            out,
            "#[allow(unused_imports)]\nuse ::marteko_server::{{self as {Q}, Field as _}};\n\nstatic __TABLES: [::marteko_server::Table; {}] = [\n",
            db.lists.len()
        )
        .unwrap();
        for (list, item) in &db.lists {
            writeln!(out, "    ::marteko_server::Table {{\n        name: {list:?},\n        columns: &[")
                .unwrap();
            for (name, ty) in self.stored_fields(item).iter().skip(1) {
                let (inner, optional) = match ty {
                    Type::Maybe(t) => (&**t, true),
                    t => (t, false),
                };
                let kind = kind(inner);
                writeln!(
                    out,
                    "            ::marteko_server::Column {{ name: {name:?}, kind: {kind}, optional: {optional} }},"
                )
                .unwrap();
            }
            let indexes = self.indexes.iter().filter(|(l, _)| l == list);
            let indexes: Vec<String> = indexes.map(|(_, fields)| format!("&{fields:?}")).collect();
            let start = first.get(list).map_or("None".to_string(), |code| {
                format!("Some(|__first| ::marteko_server::fill(__first, {}, {code}))", self.question("Add", list, ""))
            });
            writeln!(
                out,
                "        ],\n        indexes: &[{}],\n        searched: {},\n        start: {start},\n    }},",
                indexes.join(", "),
                self.searched.contains(list)
            )
            .unwrap();
        }
        out.push_str("];\n\n");
        Ok(out)
    }

    /// Where the database is, as Rust code.
    fn database_place(&self) -> &'static str {
        match self.settings.as_ref().and_then(|s| s.database.as_ref()) {
            Some(_) => "&__SETTINGS.__database",
            None => "&::marteko_server::Place::Sqlite",
        }
    }

    /// In `main`: `shop backup to shop.backup` does not start the server.
    pub(super) fn run_tool(&self) -> String {
        self.database.as_ref().map_or(String::new(), |db| format!("    ::marteko_server::tool({:?}, &__TABLES, {});\n", db.name, self.database_place()))
    }

    /// In `main`, or at the start of a test: opens the database.
    pub(super) fn open_database(&self) -> String {
        let open = match &self.database {
            None => return String::new(),
            Some(_) if self.testing => "in_memory(&__TABLES)".to_string(),
            Some(db) => {
                format!("open({:?}, &__TABLES, {})", db.name, self.database_place())
            }
        };
        let backups = match &self.database {
            Some(db) if self.backups().next().is_some() => {
                format!("    {DATA}.keep_backups({:?}, __SETTINGS.__backups.lock().unwrap().take());\n", db.name)
            }
            _ => String::new(),
        };
        format!("    let {DATA} = ::marteko_server::Database::{open};\n{backups}")
    }
}

/// Does a database know this kind of value itself? Anything else is stored as JSON.
fn in_column(ty: &Type) -> bool {
    ty.printable() || *ty == Type::Password
}

/// Rust code for what is in this place, as a value for the database.
fn stored_value(ty: &Type, place: &str) -> String {
    let (inner, optional) = match ty {
        Type::Maybe(t) => (&**t, "_optional"),
        t => (t, ""),
    };
    if in_column(inner) {
        format!("::marteko_server::Field::value(&{place})")
    } else {
        format!("::marteko_server::pack{optional}(&{place})")
    }
}

/// See `Compiler::last_add`.
pub(super) struct LastAdd {
    pub at: (usize, usize),
    /// The name that comes after `return`.
    pub returns: Option<String>,
}

/// A direct database change that may run as one atomic statement.
pub(super) struct LastChange {
    pub at: (usize, usize),
    /// A returned local value must not be a database list.
    pub returns: Option<String>,
}

pub(super) fn last_change(f: &Function) -> Option<LastChange> {
    if !f.name.starts_with("__answer") {
        return None;
    }
    let (change, returns) = match &f.body[..] {
        [.., change, Stmt::Return { value: None, .. }] => (change, None),
        [.., change, Stmt::Return { value: Some(value), .. }] => {
            let mut value = value;
            while let ExprKind::Field(of, _) = &value.kind {
                value = of;
            }
            let returns = match &value.kind {
                ExprKind::Text(parts) if parts.iter().all(|part| matches!(part, TextPart::Lit(_))) => None,
                ExprKind::Number(_) | ExprKind::Decimal(_) | ExprKind::Bool(_) => None,
                ExprKind::Name(name) => Some(name.clone()),
                _ => return None,
            };
            (change, returns)
        }
        [.., change] => (change, None),
        [] => return None,
    };
    match change {
        Stmt::ChangeAll { tok, .. } => Some(LastChange { at: (tok.line, tok.col), returns }),
        _ => None,
    }
}

pub(super) fn last_add(f: &Function) -> Option<LastAdd> {
    // Only an answer: around an action there can be more.
    if !f.name.starts_with("__answer") {
        return None;
    }
    let (add, returns) = match &f.body[..] {
        [.., add, Stmt::Return { value: None, .. }] => (add, None),
        [.., add, Stmt::Return { value: Some(value), .. }] => {
            let mut value = value;
            while let ExprKind::Field(of, _) = &value.kind {
                value = of;
            }
            let ExprKind::Name(name) = &value.kind else {
                return None;
            };
            (add, Some(name.clone()))
        }
        [.., add] => (add, None),
        [] => return None,
    };
    match add {
        Stmt::Add { items, tok, .. } if items.len() == 1 => Some(LastAdd { at: (tok.line, tok.col), returns }),
        _ => None,
    }
}
