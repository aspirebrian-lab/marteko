//! `database ChatData`: lists that stay when the server stops.
//!
//! A list of a database can be used like any other one. When nothing better is
//! known, it is read as a whole and the rest is ordinary Rust. But what a query
//! asks mostly fits in SQL, and then only the answer leaves the database
//! (`database/sql.rs`).
//!
//! An answer or an action that changes the database becomes one unit: everything
//! it changed is stored together, or nothing is.

use super::*;
use crate::parser::DatabaseDef;
use server::SERVER;

mod login;
mod sql;
pub(super) use login::check_answer as check_login;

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

/// Two names that are the same for SQLite, which sees no difference between `a`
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
            self.learn_lists(def, i, programs).map_err(|e| e.in_file(file))?;
        }
        if let Some((_, file, second)) = all.next() {
            return Err(tok_err(&second.tok, "a server has one database")
                .help("put every list below the first `database`; then they are stored together too")
                .in_file(file));
        }
        for (file, p) in programs {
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

    /// The names without a service after `uses:`.
    fn check_data(&self, used: &[(String, Token)]) -> Result<(), Error> {
        for (i, (name, tok)) in used.iter().enumerate() {
            let db = self.database.as_ref().map(|d| d.name.as_str());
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
            if l.name.to_ascii_lowercase().starts_with("sqlite_") {
                let message = "SQLite keeps names that start with `sqlite_` for itself";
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

    /// The fields of a stored type: `id` first.
    fn stored_fields(&self, item: &str) -> Vec<(String, Type)> {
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
        for (class, data, f) in blocks.chain(methods) {
            let key = format!("{class}.{}", f.name);
            let mut services: HashMap<String, String> =
                self.classes[class].uses.iter().cloned().collect();
            services.extend(f.uses.iter().map(|used| (used.name.clone(), used.ty.show())));
            let own = self.starts(&f.body).into_iter().map(|n| format!("{class}.{n}"));
            let mut starts: HashSet<String> = own.collect();
            let mut writes = false;
            let mut on_stmt = |s: &Stmt| {
                if let Stmt::Add { list, .. } | Stmt::Remove { list, .. } | Stmt::Update { list, .. } = s
                    && let ExprKind::Name(n) = &list.kind
                {
                    writes |= data && self.list_named(n).is_some();
                }
            };
            let mut on_expr = |e: &Expr| {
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
        self.writers = writers;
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
        format!(
            "    let __unit = self.{DATA}.begin();\n    let __out = (|| -> {returns} {{\n{body}    }})();\n    __unit.end({worked});\n    __out\n"
        )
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
                    .help("put this function in another file, like `start.blast`")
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
                if inner.printable() || *inner == Type::Password {
                    write!(read, "{name}: ::blast_server::Field::read(row, {i}), ").unwrap();
                    write!(values, "::blast_server::Field::value(&self.{name}), ").unwrap();
                } else {
                    write!(read, "{name}: ::blast_server::unpack{optional}(row, {i}), ").unwrap();
                    write!(values, "::blast_server::pack{optional}(&self.{name}), ").unwrap();
                }
            }
            write!(
                out,
                "impl ::blast_server::Stored for {item} {{
    fn read(row: &::blast_server::Row) -> Self {{ {item} {{ {read}}} }}
    fn values(&self) -> Vec<::blast_server::Value<'_>> {{ vec![{values}] }}
    fn id(&mut self) -> &mut u64 {{ &mut self.id }}
}}

"
            )
            .unwrap();
        }
        // For `.value()` in the questions.
        out.push_str("#[allow(unused_imports)]\nuse ::blast_server::Field as _;\n\nstatic __TABLES: &[::blast_server::Table] = &[\n");
        for (list, item) in &db.lists {
            writeln!(out, "    ::blast_server::Table {{\n        name: {list:?},\n        columns: &[")
                .unwrap();
            for (name, ty) in self.stored_fields(item).iter().skip(1) {
                let (inner, optional) = match ty {
                    Type::Maybe(t) => (&**t, true),
                    t => (t, false),
                };
                let kind = match inner {
                    Type::Number | Type::Id => "Whole",
                    Type::Decimal => "Decimal",
                    Type::Boolean => "Boolean",
                    Type::Text => "Text",
                    Type::Password => "Password",
                    Type::List(_) => "List",
                    _ => "Type",
                };
                writeln!(
                    out,
                    "            ::blast_server::Column {{ name: {name:?}, kind: ::blast_server::ColumnKind::{kind}, optional: {optional} }},"
                )
                .unwrap();
            }
            let indexes = self.indexes.iter().filter(|(l, _)| l == list);
            let indexes: Vec<String> = indexes.map(|(_, fields)| format!("&{fields:?}")).collect();
            let start = first.get(list).map_or("None".to_string(), |code| {
                format!("Some(|c| ::blast_server::fill(c, {:?}, {code}))", self.insert_into(list, item))
            });
            writeln!(
                out,
                "        ],\n        indexes: &[{}],\n        start: {start},\n    }},",
                indexes.join(", ")
            )
            .unwrap();
        }
        out.push_str("];\n\n");
        Ok(out)
    }

    /// In `main`, or at the start of a test: opens the database.
    pub(super) fn open_database(&self) -> String {
        let open = match &self.database {
            None => return String::new(),
            Some(_) if self.testing => "in_memory(__TABLES)".to_string(),
            Some(db) => format!("open({:?}, __TABLES)", db.name),
        };
        format!("    let {DATA} = ::blast_server::Database::{open};\n")
    }
}
