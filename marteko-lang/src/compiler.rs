//! The compiler: checks the program with strict rules and writes Rust.
//!
//! Checking and writing Rust happen in one walk over the tree. Every
//! expression returns its Rust code and its Marteko type. Whenever something
//! does not add up, the walk stops with an error that says how to fix it.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use crate::error::{Error, closest};
use crate::lexer::{Example, Token};
use crate::parser::{
    DatabaseKind, CheckBranch, ChoiceDef, ClassDef, Cmp, Expr, ExprKind, Field, Function, Handler, MathOp,
    Program, Rounding, STATEMENT_WORDS, ServiceDef, SettingsFile, Step, StepKind, Stmt, TestStep, TextPart, TypeDef, TypeExpr,
};
use generics::{Bindings, Can, rust_args, rust_bounds};

pub(crate) mod actions;
mod changes;
mod checks;
mod database;
mod fakes;
mod generics;
mod groups;
mod joins;
pub mod index;
mod notes;
mod outside;
mod page;
mod screens;
mod server;
mod services;
mod settings;
mod together;
mod usage;

#[derive(Clone, Debug, PartialEq)]
pub enum Type {
    Number,
    /// A number with a decimal point (a 64-bit float).
    Decimal,
    Id,
    Text,
    Boolean,
    /// A text that nobody can read any more: you can only ask whether one fits.
    Password,
    /// A text from the settings that is never shown or sent.
    Secret,
    List(Box<Type>),
    /// A `type`, `choice` or `class`, and what comes after its `of`.
    Named(String, Vec<Type>),
    /// `Item` inside something described with `of Item`: any type.
    Param(String),
    /// What a function without `returns:` gives back.
    Nothing,
    /// An `optional` field: it can be missing.
    Maybe(Box<Type>),
}

impl Type {
    pub fn show(&self) -> String {
        match self {
            Type::Number => "Number".into(),
            Type::Id => "Id".into(),
            Type::Text => "Text".into(),
            Type::Boolean => "Boolean".into(),
            Type::Decimal => "Decimal".into(),
            Type::Password => "Password".into(),
            Type::Secret => "Secret".into(),
            Type::List(t) => format!("List of {}", t.show()),
            Type::Named(n, args) if args.is_empty() => n.clone(),
            Type::Named(n, args) => {
                let list: Vec<String> = args.iter().map(Type::show).collect();
                format!("{n} of {}", list.join(" and "))
            }
            Type::Param(n) => n.clone(),
            Type::Nothing => "nothing".into(),
            Type::Maybe(t) => format!("optional {}", t.show()),
        }
    }

    fn rust(&self) -> String {
        match self {
            Type::Number => "i64".into(),
            Type::Id => "u64".into(),
            Type::Text => "String".into(),
            Type::Boolean => "bool".into(),
            Type::Decimal => "f64".into(),
            Type::Password => "::marteko_server::Password".into(),
            Type::Secret => "::marteko_server::Secret".into(),
            Type::List(t) => format!("Vec<{}>", t.rust()),
            Type::Named(n, args) => format!("{n}{}", rust_args(args)),
            Type::Param(n) => n.clone(),
            Type::Nothing => "()".into(),
            Type::Maybe(t) => format!("Option<{}>", t.rust()),
        }
    }

    /// A Password or a Secret.
    fn hidden(&self) -> bool {
        matches!(self, Type::Password | Type::Secret)
    }

    fn printable(&self) -> bool {
        matches!(
            self,
            Type::Number | Type::Id | Type::Text | Type::Boolean | Type::Decimal
        )
    }

    /// Number or Decimal: something you can calculate with.
    fn numeric(&self) -> bool {
        matches!(self, Type::Number | Type::Decimal)
    }
}

const BUILT_IN_TYPES: &[&str] = &["Number", "Decimal", "Id", "Text", "Boolean", "Password", "Secret", "List"];

/// Rust words that cannot be used as names as they are.
const RUST_KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "dyn", "else", "enum", "extern", "false",
    "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
    "return", "static", "struct", "trait", "true", "type", "unsafe", "use", "where", "while",
    "abstract", "become", "box", "do", "final", "macro", "override", "priv", "typeof", "unsized",
    "virtual", "yield", "try", "gen",
];

/// Names Rust already uses for its own types: a Marteko type with such a name
/// would break the Rust that Marteko writes.
const RUST_TYPE_NAMES: &[&str] = &[
    "Option", "Some", "None", "Result", "Ok", "Err", "String", "Vec", "Self",
];

fn rust_name_error(name: &str, tok: &Token) -> Error {
    tok_err(
        tok,
        format!("`{name}` is a name Rust uses underneath Marteko, so it cannot be a type or a case"),
    )
    .help("pick another name")
}

/// "a Circle", "an Owl", "a User".
fn a(name: &str) -> String {
    let like_you = name.starts_with("Us") || name.starts_with("Uni");
    let an = name.starts_with(['A', 'E', 'I', 'O', 'U', 'o']) && !like_you;
    format!("{} {name}", if an { "an" } else { "a" })
}

fn lower_first(w: &str) -> String {
    let mut c = w.chars();
    c.next()
        .map(|f| f.to_lowercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// "a Circle, a Square or a Dot".
fn one_of(names: &[&str]) -> String {
    let all: Vec<String> = names.iter().map(|n| a(n)).collect();
    match all.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => all.join(""),
    }
}

fn ident(name: &str) -> String {
    if RUST_KEYWORDS.contains(&name) {
        format!("r#{name}")
    } else {
        name.to_string()
    }
}

#[derive(Clone)]
struct Var {
    ty: Type,
    /// The Rust expression that reaches it (`channel`, `self.channels`, `__item1.name`).
    path: String,
    /// Kept with `keep: readonly ...`, or captured by a `when` block: it cannot be changed.
    readonly: bool,
    /// Something a page keeps: a signal. Reading it makes the screen follow it.
    signal: bool,
    /// A local value this code owns, so its last use can move it instead of copying.
    owned: bool,
    /// A list of the database.
    table: bool,
    /// Why it cannot be changed, when that is not the usual reason.
    readonly_why: Option<&'static str>,
    /// Inside `is Circle` below `check`: the name as it was before, and how
    /// many loops deep the `check` was.
    narrowed: Option<(Box<Var>, usize)>,
    /// For editors: where it was made, and one line about it.
    def: Option<index::Place>,
    note: String,
}

impl Var {
    fn new(ty: Type, path: impl Into<String>) -> Var {
        Var {
            ty,
            path: path.into(),
            readonly: false,
            signal: false,
            owned: false,
            table: false,
            readonly_why: None,
            narrowed: None,
            def: None,
            note: String::new(),
        }
    }

    /// A local name with its own value.
    fn owned(ty: Type, path: impl Into<String>) -> Var {
        Var {
            owned: true,
            ..Var::new(ty, path)
        }
    }
}

#[derive(Clone)]
struct Signature {
    /// The names after `of`: any type, decided by each call.
    type_params: Vec<String>,
    params: Vec<(String, Type)>,
    /// Per input: borrowed (`&T`) because the function never changes it.
    by_ref: Vec<bool>,
    returns: Type,
    can_fail: bool,
}

/// What the compiler knows about a `class`.
struct ClassInfo {
    /// The kept inputs: name, type, readonly.
    fields: Vec<(String, Type, bool)>,
    methods: HashMap<String, Signature>,
    /// The services it uses: name, and contract or class.
    uses: Vec<(String, String)>,
    /// It uses the database.
    data: bool,
    /// The settings it uses, like `uses`.
    settings: Vec<(String, String)>,
}

/// The code of an `if it fails` block that is waiting for a call that can fail.
struct FailHandler {
    code: String,
    used: bool,
}

#[derive(Default)]
struct Compiler {
    architecture: Option<crate::architecture::Architecture>,
    /// Every `type`, and every case of a `choice` that has fields.
    types: HashMap<String, Vec<(String, Type)>>,
    /// Every `choice`, with its cases in order.
    choices: HashMap<String, Vec<String>>,
    /// The choice each case belongs to.
    case_of: HashMap<String, String>,
    /// How many loops (`for each`, `repeat`) we are inside.
    loops: usize,
    classes: HashMap<String, ClassInfo>,
    functions: HashMap<String, Signature>,
    scopes: Vec<HashMap<String, Var>>,
    /// `Some(return type)` inside a function, `None` in the main program.
    in_function: Option<Type>,
    /// The function being compiled is marked `can fail`.
    can_fail: bool,
    /// The class whose function is being compiled.
    class: Option<String>,
    /// The `if it fails` block that handles calls on this line or in this `try`.
    handler: Option<FailHandler>,
    /// How many `if it fails` blocks we are inside (a bare `fail` needs one).
    in_handler: usize,
    /// In the `select` below a `group by`.
    group: Option<groups::Group>,
    /// How many `where` conditions (Rust closures) we are inside.
    closures: usize,
    /// Counters for unique Rust names.
    next_item: usize,
    next_label: usize,
    /// Compiling an app with a page (for the browser), not a program.
    page_mode: bool,
    /// Compiling the page itself: what it keeps, its functions, `show`.
    in_page: bool,
    /// The functions in the file of the page or part that is being compiled.
    page_functions: HashMap<String, Signature>,
    /// The same, for every file.
    functions_of: HashMap<String, HashMap<String, Signature>>,
    /// Every page and part, by its name.
    screens: HashMap<String, screens::Screen>,
    /// The one that is being compiled: `page Home` or `part Menu`.
    screen: String,
    /// What it got with `use`: those names cannot change.
    given: Vec<String>,
    /// What the page keeps, in order.
    state: Vec<(String, Type)>,
    /// What the page keeps that was made with `load`.
    loaded: Vec<String>,
    /// Set when an expression reads something the page keeps.
    reads_signal: bool,
    /// Names whose last use is in the line being compiled: they are moved.
    movable: HashSet<String>,
    /// Above 0, nothing is moved (inside a `try` block, whose names live on below it).
    moves_off: usize,
    /// In a line of `at the same time`: how many scopes are outside it.
    together: Option<usize>,
    /// The names after `of`, for every type, choice, case and class that has them.
    type_params: HashMap<String, Vec<String>>,
    /// Which of those end up in a value: (type, name).
    used_params: HashSet<(String, String)>,
    /// The names that stand for any type in the code being compiled.
    params_here: Vec<String>,
    /// The function being compiled: `largest`, or `Stack.push`.
    current: String,
    /// What each function needs its types to be able to do.
    needs: HashMap<String, BTreeSet<(String, Can)>>,
    needs_grew: bool,
    /// Which types are filled in where, to find types that never stop growing.
    edges: Vec<generics::Edge>,
    /// The file being compiled.
    file: String,
    /// What every name means, for editors.
    index: index::Index,
    /// Compiling a server.
    server_mode: bool,
    /// The functions of a class, contract or server that only read what it
    /// keeps: `MemoryStore.inChannel`.
    readers: HashSet<String>,
    contracts: HashMap<String, HashMap<String, Signature>>,
    /// The services of the server, by the name that `uses:` gives them.
    services: HashMap<String, ServiceDef>,
    /// The names that stand for a service in the code being compiled.
    services_here: HashMap<String, services::ServiceVar>,
    /// Rust code for the services of the class that `new` makes next.
    given_services: Option<Vec<(String, String)>>,
    /// The start file.
    start: String,
    /// Every event, with the blocks that wait for it.
    events: HashMap<String, Vec<String>>,
    /// The blocks around every action: before it or after it, and their names.
    hooks: Vec<(bool, String)>,
    /// The word that starts the function that is being compiled: `function`,
    /// `answer` or `action`. Empty for blocks that cannot return or fail.
    starts_with: &'static str,
    /// What the `answer listen` that is being compiled sends.
    sends: Option<Type>,
    /// Where an answer stores something as the last thing it does, and what it returns then.
    last_add: Option<database::LastAdd>,
    /// A direct database change that is the last thing an answer does.
    last_change: Option<database::LastChange>,
    /// Who listens: the fields that the server has for that.
    lines: Vec<(String, String)>,
    /// The comments of every type and its fields, for the documentation.
    comments: HashMap<String, (String, Vec<String>)>,
    /// The rules of every field, as Rust: `NewMessage.text`.
    rules: HashMap<String, String>,
    /// For `marteko test`: make a program that runs the tests.
    testing: bool,
    /// The text of every file, to show the line where a test failed.
    sources: Vec<String>,
    /// For `marteko test`: the contracts that a test has a `fake` for.
    faked: BTreeSet<String>,
    /// The fakes in the test that is being compiled: name and contract.
    fakes_here: HashMap<String, String>,
    database: Option<database::Database>,
    /// The functions that may change the database: `SavedMessages.save`.
    writers: HashSet<String>,
    /// The lists where something that changes the database looks for items.
    searched: HashSet<String>,
    /// What the program searches by: a list of the database, and fields.
    indexes: BTreeSet<(String, Vec<String>)>,
    /// Every `api`, by the name of its class.
    apis: HashMap<String, crate::parser::ApiDef>,
    /// The functions that ask another server something: `Shop.pay`.
    outside: HashSet<String>,
    /// Which functions each function can start.
    starts_of: HashMap<String, HashSet<String>>,
    /// The code asks other servers something, and these types come back.
    goes_outside: bool,
    asked_types: BTreeSet<String>,
    /// Some answer or `every` block changes what the server keeps.
    server_changes: bool,
    settings: Option<SettingsFile>,
    /// What `app.local.settings` says: `Mail__key` and its value.
    local_settings: Vec<(String, String)>,
}

/// The Rust code Marteko made, and whether it is a page app.
pub struct Compiled {
    pub rust: String,
    pub page: bool,
    /// A server: the Rust code needs `marteko-server`.
    pub server: bool,
    /// The server has a database: `marteko-server` needs its feature for that.
    pub database: bool,
    /// Some environment keeps the database in a file or a folder.
    pub file: bool,
    /// Some environment has one of these: more features.
    pub postgres: bool,
    pub sqlserver: bool,
    pub mongodb: bool,
    /// Some environment has MartekoDB, in a folder.
    pub own: bool,
    /// The same, in Azure.
    pub own_azure: bool,
    /// MartekoDB as a server of its own.
    pub own_far: bool,
    /// The server has secrets in a vault: the same, with another feature.
    pub secrets: bool,
    /// The server asks other servers something: another feature.
    pub outside: bool,
    /// The server accepts HTTPS itself.
    pub server_tls: bool,
    /// The environment that is for your own computer.
    pub environment: Option<String>,
    /// What `app.local.settings` says, for that environment: `Mail__key` and its
    /// value. These are never in the Rust code.
    pub local_settings: Vec<(String, String)>,
}

/// Compiles a program into the text of a Rust `main.rs`. Every program is
/// `(file name, tree)`; the first one is the start file.
pub fn compile(programs: &[(String, Program)]) -> Result<Compiled, Error> {
    compile_with(&mut Compiler::default(), programs).map_err(Error::plain)
}

/// Compiles the tests of a program into a `main.rs` that runs them. `sources`
/// is the text of every file.
pub fn compile_tests(
    programs: &[(String, Program)],
    sources: Vec<String>,
) -> Result<Compiled, Error> {
    let mut c = Compiler {
        testing: true,
        sources,
        ..Compiler::default()
    };
    compile_with(&mut c, programs).map_err(Error::plain)
}

fn compile_with(c: &mut Compiler, programs: &[(String, Program)]) -> Result<Compiled, Error> {
    let start = &programs[0].0;
    if start == crate::architecture::FILE {
        return Err(Error::new(1, 1, 1, "set the app start to a source file in a project").in_file(start));
    }
    if let Some(mut architecture) = programs.iter().find_map(|(_, program)| program.architecture.clone()) {
        architecture.learn(programs)?;
        c.architecture = Some(architecture);
    }
    settings::check_files(programs)?;
    c.page_mode = screens::check_files(programs)?;
    c.server_mode = server::check_files(programs)?;
    services::check_files(programs)?;
    actions::check_files(programs)?;
    checks::check_files(programs)?;
    c.start.clone_from(start);
    c.index.learn(programs);

    // Only the start file may have loose code.
    for (file, p) in &programs[1..] {
        if p.screen().is_some() {
            continue; // what it keeps
        }
        if let Some(stmt) = p.main.first() {
            let t = stmt_tok(stmt);
            return Err(Error::new(
                t.line,
                t.col,
                t.len,
                "only one file can contain code outside a function",
            )
            .help(format!("move this into a function, or into {start}"))
            .in_file(file));
        }
    }

    // First learn every type, class and function, so the order does not matter.
    for (file, p) in programs {
        let names = p
            .types
            .iter()
            .map(|d| (&d.name, &d.tok))
            .chain(p.classes.iter().map(|d| (&d.name, &d.tok)))
            .chain(p.contracts.iter().map(|d| (&d.name, &d.tok)));
        for (name, tok) in names {
            if RUST_TYPE_NAMES.contains(&name.as_str()) {
                return Err(rust_name_error(name, tok).in_file(file));
            }
            if BUILT_IN_TYPES.contains(&name.as_str())
                || c.types.contains_key(name)
                || c.classes.contains_key(name)
                || c.contracts.contains_key(name)
            {
                return Err(Error::new(
                    tok.line,
                    tok.col,
                    tok.len,
                    format!("the type `{name}` exists already"),
                )
                .help("pick another name")
                .in_file(file));
            }
            if p.classes.iter().any(|d| &d.name == name) {
                c.classes.insert(
                    name.clone(),
                    ClassInfo {
                        fields: Vec::new(),
                        methods: HashMap::new(),
                        uses: Vec::new(),
                        data: false,
                        settings: Vec::new(),
                    },
                );
            } else if p.contracts.iter().any(|d| &d.name == name) {
                c.contracts.insert(name.clone(), HashMap::new());
            } else {
                c.types.insert(name.clone(), Vec::new());
            }
        }
    }
    for (file, p) in programs {
        for def in &p.choices {
            c.learn_choice(def).map_err(|e| e.in_file(file))?;
        }
    }
    for (file, p) in programs {
        let owners = p
            .types
            .iter()
            .map(|d| (&d.name, &d.type_params))
            .chain(p.classes.iter().map(|d| (&d.name, &d.type_params)))
            .chain(p.choices.iter().flat_map(|d| {
                std::iter::once(&d.name)
                    .chain(d.cases.iter().map(|case| &case.name))
                    .map(move |name| (name, &d.type_params))
            }));
        for (owner, params) in owners {
            c.learn_params(owner, params).map_err(|e| e.in_file(file))?;
        }
    }
    for (file, p) in programs {
        c.file.clone_from(file);
        for def in &p.types {
            c.params_here = generics::names(&def.type_params);
            let fields = c
                .fields(&def.fields, "field")
                .map_err(|e| e.in_file(file))?;
            c.types.insert(def.name.clone(), fields);
        }
        for def in &p.choices {
            c.params_here = generics::names(&def.type_params);
            for case in &def.cases {
                if !case.fields.is_empty() {
                    let fields = c
                        .fields(&case.fields, "field")
                        .map_err(|e| e.in_file(file))?;
                    c.types.insert(case.name.clone(), fields);
                }
            }
        }
        for def in &p.classes {
            c.params_here = generics::names(&def.type_params);
            let info = c.class_info(def).map_err(|e| e.in_file(file))?;
            c.classes.insert(def.name.clone(), info);
        }
        c.params_here.clear();
        for f in &p.functions {
            if c.server_mode && file == start {
                continue; // these belong to the server, see below
            }
            if p.screen().is_some() {
                // The functions of a page file belong to the page.
                if c.functions_of.get(file).is_some_and(|all| all.contains_key(&f.name)) {
                    return Err(tok_err(
                        &f.tok,
                        format!("the function `{}` exists already", f.name),
                    )
                    .help("pick another name")
                    .in_file(file));
                }
                let sig = c.signature(f).map_err(|e| e.in_file(file))?;
                c.functions_of.entry(file.clone()).or_default().insert(f.name.clone(), sig);
                continue;
            }
            if c.functions.contains_key(&f.name) {
                return Err(Error::new(
                    f.tok.line,
                    f.tok.col,
                    f.tok.len,
                    format!("the function `{}` exists already", f.name),
                )
                .help("pick another name")
                .in_file(file));
            }
            let sig = c.signature(f).map_err(|e| e.in_file(file))?;
            c.functions.insert(f.name.clone(), sig);
        }
    }

    c.learn_screens(programs)?;
    c.learn_rules(programs)?;
    c.learn_settings(programs)?;
    c.learn_database(programs)?;
    for (file, p) in programs {
        c.file.clone_from(file);
        for def in &p.contracts {
            c.learn_contract(def).map_err(|e| e.in_file(file))?;
        }
    }
    for (file, p) in programs {
        c.file.clone_from(file);
        for def in &p.classes {
            c.check_acts_as(def).map_err(|e| e.in_file(file))?;
            c.find_readers(def);
        }
    }
    c.find_contract_readers(programs);

    let server = if c.server_mode {
        c.file.clone_from(start);
        let def = server::class_of(&programs[0].1).map_err(|e| e.in_file(start))?;
        let mut info = c.class_info(&def).map_err(|e| e.in_file(start))?;
        // Every file writes its own blocks, but they belong together.
        let mut all = def.clone();
        for (file, p) in &programs[1..] {
            c.file.clone_from(file);
            for f in actions::functions(p) {
                let sig = c.signature(f).map_err(|e| e.in_file(file))?;
                info.methods.insert(f.name.clone(), sig);
                all.methods.push(f.clone());
            }
        }
        c.classes.insert(def.name.clone(), info);
        c.learn_actions(programs)?;
        c.learn_services(programs)?;
        c.learn_fakes(programs)?;
        c.check_endless(programs)?;
        c.find_writers(programs);
        c.find_readers(&all);
        c.learn_apis(programs);
        c.find_outside(programs);
        c.check_waiting(programs)?;
        c.check_together(programs)?;
        c.lines = c.lines(programs);
        for d in programs.iter().flat_map(|(_, p)| &p.types) {
            let fields = d.fields.iter().map(|f| f.comment.clone()).collect();
            c.comments.insert(d.name.clone(), (d.comment.clone(), fields));
        }
        Some(def)
    } else {
        c.learn_fakes(programs)?;
        None
    };

    let mut out = String::new();
    let files: Vec<&str> = programs.iter().map(|(f, _)| f.as_str()).collect();
    writeln!(
        out,
        "// Generated by Marteko from {}. Do not edit: change the .mko files instead.",
        files.join(", ")
    )
    .unwrap();
    writeln!(
        out,
        "#![allow(unused_mut, unused_variables, unused_parens, dead_code, unreachable_code, non_snake_case, unused_braces)]\n"
    )
    .unwrap();
    c.check_generic_types(programs)?;
    // A value cannot hold itself directly: it would never end.
    for (file, p) in programs {
        c.file.clone_from(file);
        let fields = p
            .types
            .iter()
            .flat_map(|d| d.fields.iter().map(move |f| (&d.name, &d.type_params, f)))
            .chain(p.choices.iter().flat_map(|d| {
                d.cases
                    .iter()
                    .flat_map(|case| case.fields.iter())
                    .map(move |f| (&d.name, &d.type_params, f))
            }));
        for (owner, params, f) in fields {
            c.params_here = generics::names(params);
            let ty = c.resolve(&f.ty).map_err(|e| e.in_file(file))?;
            if c.holds(&ty, owner, &mut HashSet::new()) {
                return Err(tok_err(
                    &f.tok,
                    format!("a {owner} cannot hold a {owner} directly, because it would never end"),
                )
                .help(format!(
                    "hold a `List of {owner}` instead; it can be empty"
                ))
                .in_file(file));
            }
        }
    }
    for (file, p) in programs {
        c.file.clone_from(file);
        for def in &p.types {
            out.push_str(&c.type_def(def));
        }
        for def in &p.choices {
            out.push_str(&c.choice_def(def));
        }
        for def in p.contracts.iter().filter(|_| c.server_mode) {
            out.push_str(&c.contract_def(def));
        }
    }
    // What a function needs from `Item` depends on the functions it calls, so
    // go over them again until nothing new is needed.
    let functions = loop {
        c.needs_grew = false;
        c.edges.clear();
        let mut code = String::new();
        for (i, (file, p)) in programs.iter().enumerate() {
            c.file.clone_from(file);
            c.index.file = i;
            for def in &p.classes {
                code.push_str(&c.class_def(def).map_err(|e| e.in_file(file))?);
            }
            if let Some(def) = server.as_ref().filter(|_| i == 0) {
                code.push_str(&c.class_def(def).map_err(|e| e.in_file(file))?);
                continue;
            }
            if p.screen().is_some() {
                continue;
            }
            if actions::functions(p).next().is_some() {
                writeln!(code, "impl {} {{", server::SERVER).unwrap();
                let blocks = c.class_functions(actions::functions(p), server::SERVER);
                code.push_str(&blocks.map_err(|e| e.in_file(file))?);
                code.push_str("}\n\n");
            }
            for f in &p.functions {
                let function = c.function(f, None);
                code.push_str(&c.tolerate(function).map_err(|e| e.in_file(file))?);
            }
        }
        if !c.needs_grew {
            break code;
        }
    };
    c.check_growth()?;
    if c.needs.values().flatten().any(|(_, can)| *can == Can::Sort) {
        out.push_str(generics::SORT_TRAIT);
    }
    out.push_str(&functions);
    let tests = c.test_functions(programs)?;
    if c.testing {
        out.push_str(&tests);
    }
    c.file.clone_from(start);
    c.index.file = 0;
    if c.page_mode {
        let page = c.screens(programs)?;
        out.push_str(&if c.testing { c.tests_main(programs) } else { page });
        return Ok(Compiled {
            rust: out,
            page: true,
            server: false,
            database: false,
            file: false,
            postgres: false,
            sqlserver: false,
            mongodb: false,
            own: false,
            own_azure: false,
            own_far: false,
            secrets: false,
            outside: false,
            server_tls: false,
            environment: None,
            local_settings: Vec::new(),
        });
    }
    c.in_function = None;
    c.can_fail = false;
    c.class = None;
    c.current.clear();
    c.params_here.clear();
    c.scopes = vec![HashMap::new()];
    if let Some(def) = &server {
        out.push_str(&c.request_def());
        out.push_str(&c.settings_def());
        out.push_str(&c.asked_def());
        out.push_str(&c.database_def(programs)?);
        out.push_str(&c.glue(programs));
        let main = c.server_main(programs, def);
        out.push_str(&main.map_err(|e| e.in_file(start))?);
        if c.testing {
            out.push_str(&c.tests_main(programs));
        }
        return Ok(Compiled {
            rust: out,
            page: false,
            server: true,
            database: c.database.is_some(),
            file: c.database.is_some() && (!c.has_place() || c.has_kind(DatabaseKind::Sqlite) || c.has_kind(DatabaseKind::Marteko)),
            postgres: !c.testing && c.has_kind(DatabaseKind::Postgres),
            sqlserver: !c.testing && c.has_kind(DatabaseKind::SqlServer),
            mongodb: !c.testing && c.has_kind(DatabaseKind::MongoDb),
            own: !c.testing && c.has_kind(DatabaseKind::Marteko),
            own_azure: !c.testing && (c.has_kind(DatabaseKind::MartekoAzure) || c.backups().any(|b| b.azure)),
            own_far: !c.testing && c.has_kind(DatabaseKind::MartekoFar),
            secrets: c.has_secrets(),
            outside: c.goes_outside,
            server_tls: !c.testing
                && c.settings
                    .as_ref()
                    .is_some_and(|s| s.groups.iter().any(|g| g.name == "Https")),
            environment: c.settings.as_ref().and_then(|s| Some(s.environments.first()?.0.clone())),
            local_settings: std::mem::take(&mut c.local_settings),
        });
    }
    let body = c
        .block(&programs[0].1.main, 1)
        .map_err(|e| e.in_file(start))?;
    if c.testing {
        out.push_str(&c.tests_main(programs));
    } else {
        writeln!(out, "fn main() {{\n{body}}}").unwrap();
    }
    Ok(Compiled {
        rust: out,
        page: false,
        server: false,
        database: false,
        file: false,
        postgres: false,
        sqlserver: false,
        mongodb: false,
        own: false,
        own_azure: false,
        own_far: false,
        secrets: false,
        outside: false,
        server_tls: false,
        environment: None,
        local_settings: Vec::new(),
    })
}

fn err(expr: &Expr, message: impl Into<String>) -> Error {
    Error::new(expr.tok.line, expr.tok.col, expr.tok.len, message)
}

fn tok_err(tok: &Token, message: impl Into<String>) -> Error {
    Error::new(tok.line, tok.col, tok.len, message)
}

fn indent(depth: usize) -> String {
    "    ".repeat(depth)
}

pub(crate) fn stmt_tok(stmt: &Stmt) -> &Token {
    match stmt {
        Stmt::Let { tok, .. }
        | Stmt::Set { tok, .. }
        | Stmt::Add { tok, .. }
        | Stmt::Remove { tok, .. }
        | Stmt::Update { tok, .. }
        | Stmt::ChangeAll { tok, .. }
        | Stmt::Print { tok, .. }
        | Stmt::Note { tok, .. }
        | Stmt::Log { tok, .. }
        | Stmt::If { tok, .. }
        | Stmt::ForEach { tok, .. }
        | Stmt::Return { tok, .. }
        | Stmt::Stop { tok }
        | Stmt::Repeat { tok, .. }
        | Stmt::Try { tok, .. }
        | Stmt::Together { tok, .. }
        | Stmt::Fail { tok, .. }
        | Stmt::Post { tok, .. }
        | Stmt::Announce { tok, .. }
        | Stmt::Send { tok, .. }
        | Stmt::Reload { tok, .. }
        | Stmt::Check { tok, .. } => tok,
        Stmt::Call { expr, .. } | Stmt::Test(TestStep::That(expr)) => &expr.tok,
        Stmt::Test(TestStep::Line(tok) | TestStep::ActFails(_, tok) | TestStep::Fails(_, tok)) => tok,
        Stmt::Test(TestStep::Fake(fake)) => &fake.tok,
        Stmt::Test(TestStep::Ran(ran)) => &ran.tok,
    }
}

impl Compiler {
    // ------------------------------------------------------------------
    // Types and classes
    // ------------------------------------------------------------------

    fn access(&self, name: &str, tok: &Token) -> Result<(), Error> {
        if let Some(architecture) = &self.architecture {
            architecture.access(&self.file, name, tok)?;
        }
        Ok(())
    }

    fn access_type(&self, ty: &Type, tok: &Token) -> Result<(), Error> {
        match ty {
            Type::Named(name, arguments) => {
                self.access(name, tok)?;
                for arg in arguments {
                    self.access_type(arg, tok)?;
                }
            }
            Type::List(item) | Type::Maybe(item) => self.access_type(item, tok)?,
            _ => {}
        }
        Ok(())
    }

    /// A single name in a type, without what comes after its `of`.
    fn resolve_name(&self, name: &str, tok: &Token) -> Result<Type, Error> {
        Ok(match name {
            "Number" => Type::Number,
            "Id" => Type::Id,
            "Text" => Type::Text,
            "Boolean" => Type::Boolean,
            "Decimal" => Type::Decimal,
            "Password" if !self.server_mode => {
                return Err(tok_err(tok, "only a server keeps a Password")
                    .help("a page has it as a Text, and posts that"));
            }
            "Password" => Type::Password,
            "Secret" if !self.server_mode => {
                return Err(tok_err(tok, "only a server has a Secret").help("use a Text here"));
            }
            "Secret" => Type::Secret,
            _ if self.params_here.iter().any(|p| p == name) => Type::Param(name.to_string()),
            _ if self.case_of.contains_key(name) => {
                let choice = &self.case_of[name];
                return Err(tok_err(tok, format!("`{name}` is one case of {choice}, not a type of its own"))
                    .help(format!("write `{choice}` here, like `{choice} {} = ...`; below `check`, `is {name}` tells you which case it is", lower_first(choice))));
            }
            _ if self.types.contains_key(name)
                || self.classes.contains_key(name)
                || self.choices.contains_key(name) =>
            {
                self.access(name, tok)?;
                Type::Named(name.to_string(), Vec::new())
            }
            _ if self.contracts.contains_key(name) => {
                return Err(tok_err(tok, format!("{name} is a contract, and a value cannot be one"))
                    .help(format!("an answer or a class of a server can use it: `uses: {name} {}`", lower_first(name))));
            }
            _ if self.database.as_ref().is_some_and(|d| d.name == name) => {
                return Err(tok_err(tok, format!("{name} is the database, and a value cannot be one"))
                    .help(format!("write `uses: {name}`, and use its lists by their own names")));
            }
            _ => {
                let all: Vec<&str> = BUILT_IN_TYPES
                    .iter()
                    .copied()
                    .chain(self.types.keys().map(String::as_str))
                    .chain(self.classes.keys().map(String::as_str))
                    .chain(self.choices.keys().map(String::as_str))
                    .filter(|n| !self.case_of.contains_key(*n))
                    .collect();
                let e = tok_err(tok, format!("unknown type `{name}`"));
                return Err(match closest(name, all) {
                    Some(s) => e.help(format!("did you mean `{s}`?")),
                    None => e.help("the built-in types are Number, Id, Text, Boolean and List of ...; or describe your own with `type` or `class`"),
                });
            }
        })
    }

    fn fields(&self, fields: &[Field], what: &str) -> Result<Vec<(String, Type)>, Error> {
        let mut out: Vec<(String, Type)> = Vec::new();
        for f in fields {
            if out.iter().any(|(n, _)| *n == f.name) {
                return Err(tok_err(
                    &f.tok,
                    format!("there is already a {what} called `{}`", f.name),
                ));
            }
            let ty = self.resolve(&f.ty)?;
            out.push((
                f.name.clone(),
                if f.optional {
                    Type::Maybe(Box::new(ty))
                } else {
                    ty
                },
            ));
        }
        Ok(out)
    }

    fn signature(&mut self, f: &Function) -> Result<Signature, Error> {
        let outer = self.params_here.clone();
        self.check_params(&f.type_params, &outer)?;
        self.params_here.extend(generics::names(&f.type_params));
        let sig = self.read_signature(f);
        self.params_here = outer;
        sig
    }

    fn read_signature(&self, f: &Function) -> Result<Signature, Error> {
        let params = self.fields(&f.params, "input")?;
        // An input the function never changes is borrowed: the caller keeps
        // its value and nothing is copied.
        let changed = usage::changed_names(&f.body);
        let by_ref = params
            .iter()
            .map(|(name, ty)| self.worth_borrowing(ty) && !changed.contains(name))
            .collect();
        for (name, tok) in &f.type_params {
            let uses = |t: &TypeExpr| t.words.iter().any(|(_, n, _)| n == name);
            if !f.params.iter().any(|p| uses(&p.ty)) && !f.returns.as_ref().is_some_and(uses) {
                return Err(tok_err(tok, format!("no input of `{}` uses `{name}`", f.name)).help(
                    format!("use it, like `input: {name} value`, or remove it after `of`"),
                ));
            }
        }
        Ok(Signature {
            type_params: generics::names(&f.type_params),
            params,
            by_ref,
            returns: match &f.returns {
                Some(t) => self.resolve(t)?,
                None => Type::Nothing,
            },
            can_fail: f.can_fail,
        })
    }

    /// Texts, lists and data are worth borrowing; numbers are cheaper to copy,
    /// and a class is changed by its own functions.
    fn worth_borrowing(&self, ty: &Type) -> bool {
        match ty {
            Type::Text | Type::List(_) | Type::Param(_) => true,
            Type::Named(n, _) => self.types.contains_key(n) || self.choices.contains_key(n),
            _ => false,
        }
    }

    /// Checks `input:` and `keep:` of a class and learns its functions.
    fn class_info(&mut self, def: &ClassDef) -> Result<ClassInfo, Error> {
        let inputs = self.fields(&def.inputs, "input")?;
        let mut fields = Vec::new();
        for k in &def.keep {
            let Some((_, ty)) = inputs.iter().find(|(n, _)| *n == k.name) else {
                return Err(tok_err(
                    &k.tok,
                    format!("`{}` is not an input of {}", k.name, def.name),
                )
                .help("`keep:` keeps inputs; add it to `input:` first, with its type"));
            };
            if fields
                .iter()
                .any(|(n, _, _): &(String, Type, bool)| *n == k.name)
            {
                return Err(tok_err(&k.tok, format!("`{}` is kept twice", k.name)));
            }
            fields.push((k.name.clone(), ty.clone(), k.readonly));
        }
        for (f, (name, _)) in def.inputs.iter().zip(&inputs) {
            if !fields.iter().any(|(n, _, _)| n == name) {
                return Err(
                    tok_err(&f.tok, format!("the input `{name}` is never kept")).help(format!(
                        "add it to `keep:`, so the functions of {} can use it; or remove it",
                        def.name
                    )),
                );
            }
        }
        let mut uses: Vec<(String, String)> = Vec::new();
        for f in &def.uses {
            if inputs.iter().any(|(n, _)| *n == f.name) || uses.iter().any(|(n, _)| *n == f.name) {
                return Err(tok_err(&f.tok, format!("`{}` exists already", f.name))
                    .help("give this service another name"));
            }
            uses.push((f.name.clone(), f.ty.show()));
        }
        let mut methods = HashMap::new();
        for f in &def.methods {
            if methods.contains_key(&f.name) {
                return Err(tok_err(
                    &f.tok,
                    format!("{} already has a function `{}`", def.name, f.name),
                )
                .help("pick another name"));
            }
            if fields.iter().any(|(n, _, _)| *n == f.name) || uses.iter().any(|(n, _)| *n == f.name)
            {
                return Err(tok_err(
                    &f.tok,
                    format!("{} keeps something called `{}` already", def.name, f.name),
                )
                .help("give the function another name"));
            }
            methods.insert(f.name.clone(), self.signature(f)?);
        }
        Ok(ClassInfo {
            fields,
            methods,
            uses,
            data: !def.data.is_empty(),
            settings: def.settings.iter().map(|f| (f.name.clone(), f.ty.show())).collect(),
        })
    }

    /// Learns a `choice` and its cases. Every case name is used once in the
    /// whole project, so `Circle` always means the same thing.
    fn learn_choice(&mut self, def: &ChoiceDef) -> Result<(), Error> {
        if self.page_mode {
            return Err(tok_err(&def.tok, "choice types work in programs, not yet on pages")
                .help("use a `type` with a Text field for now; choice types on pages are planned"));
        }
        let names = std::iter::once((&def.name, &def.tok))
            .chain(def.cases.iter().map(|c| (&c.name, &c.tok)));
        for (name, tok) in names {
            if RUST_TYPE_NAMES.contains(&name.as_str()) {
                return Err(rust_name_error(name, tok));
            }
            let taken = if let Some(choice) = self.case_of.get(name) {
                Some(format!("as a case of {choice}"))
            } else if BUILT_IN_TYPES.contains(&name.as_str())
                || self.types.contains_key(name)
                || self.classes.contains_key(name)
                || self.choices.contains_key(name)
                || *name == def.name && def.cases.iter().any(|c| c.name == *name)
            {
                Some("as a type".to_string())
            } else {
                None
            };
            if let Some(how) = taken {
                return Err(tok_err(tok, format!("`{name}` exists already, {how}")).help(
                    "every type and case name is used once in the whole project, so it always means one thing; pick another name",
                ));
            }
            if *name != def.name {
                self.case_of.insert(name.clone(), def.name.clone());
            }
        }
        self.choices.insert(
            def.name.clone(),
            def.cases.iter().map(|c| c.name.clone()).collect(),
        );
        Ok(())
    }

    /// Does a value of type `ty` hold a `target` directly (not in a list)?
    fn holds(&self, ty: &Type, target: &str, seen: &mut HashSet<String>) -> bool {
        match ty {
            Type::Maybe(inner) => self.holds(inner, target, seen),
            Type::Named(n, _) if n == target => true,
            Type::Named(n, args) if seen.insert(ty.show()) => {
                let fields_hold = |name: &str, seen: &mut HashSet<String>| {
                    self.fields_of(name, args)
                        .is_some_and(|f| f.iter().any(|(_, t)| self.holds(t, target, seen)))
                };
                if let Some(cases) = self.choices.get(n) {
                    cases.iter().any(|c| fields_hold(c, seen))
                } else {
                    fields_hold(n, seen)
                }
            }
            _ => false,
        }
    }

    /// A `choice` in Rust: a struct for each case with fields, and an enum.
    fn choice_def(&self, def: &ChoiceDef) -> String {
        let mut out = String::new();
        let mut variants = String::new();
        for case in &def.cases {
            if case.fields.is_empty() {
                writeln!(variants, "    {},", case.name).unwrap();
                continue;
            }
            let args = rust_args(&self.case_args(&case.name));
            writeln!(variants, "    {0}({0}{args}),", case.name).unwrap();
            writeln!(out, "#[derive(Clone, Debug, PartialEq)]\nstruct {}{args} {{", case.name).unwrap();
            for (name, ty) in &self.types[&case.name] {
                writeln!(out, "    {}: {},", ident(name), ty.rust()).unwrap();
            }
            out.push_str("}\n\n");
        }
        writeln!(
            out,
            "#[derive(Clone, Debug, PartialEq)]\nenum {}{} {{\n{variants}}}\n",
            def.name,
            rust_args(&self.own_args(&def.name))
        )
        .unwrap();
        out
    }

    /// The Rust pattern for one case: `Shape::Circle(bind)` or `Status::Online`.
    fn case_pattern(&self, case: &str, bind: &str) -> String {
        let choice = &self.case_of[case];
        if self.types.contains_key(case) {
            format!("{choice}::{case}({bind})")
        } else {
            format!("{choice}::{case}")
        }
    }

    fn type_def(&self, def: &TypeDef) -> String {
        let derive = if self.page_mode {
            "Clone, Debug, PartialEq, Default"
        } else {
            "Clone, Debug, PartialEq"
        };
        let args = rust_args(&self.own_args(&def.name));
        let mut out = format!("#[derive({derive})]\nstruct {}{args} {{\n", def.name);
        for (name, ty) in &self.types[&def.name] {
            writeln!(out, "    {}: {},", ident(name), ty.rust()).unwrap();
        }
        out.push_str("}\n\n");
        let itself = Type::Named(def.name.clone(), Vec::new());
        let sent = self.server_mode && self.not_sendable(&itself, &mut HashSet::new()).is_none();
        if self.page_mode || sent {
            out.push_str(&self.json_impl(def));
        }
        if self.page_mode {
            out.push_str(&self.reload_record(def));
        }
        out
    }

    fn class_def(&mut self, def: &ClassDef) -> Result<String, Error> {
        let args = rust_args(&self.own_args(&def.name));
        let bounds = rust_bounds(self.params_of(&def.name));
        let services = if self.server_mode {
            self.service_fields(&def.name)
        } else {
            Vec::new()
        };
        let derive = if services.is_empty() {
            "Clone, Debug, PartialEq"
        } else {
            "Clone"
        };
        let mut out = format!("#[derive({derive})]\nstruct {}{args} {{\n", def.name);
        for (name, ty, _) in &self.classes[&def.name].fields {
            writeln!(out, "    {}: {},", ident(name), ty.rust()).unwrap();
        }
        for (name, ty) in &services {
            writeln!(out, "    {name}: {ty},").unwrap();
        }
        out.push_str("}\n\n");
        if !services.is_empty() {
            out.push_str(&services::plain_impls(&def.name));
        }
        if self.server_mode {
            out.push_str(&self.acts_as_impls(def));
        }
        writeln!(out, "impl{bounds} {}{args} {{", def.name).unwrap();
        out.push_str(&self.class_functions(def.methods.iter(), &def.name)?);
        out.push_str("}\n\n");
        Ok(out)
    }

    fn class_functions<'a>(
        &mut self,
        functions: impl Iterator<Item = &'a Function>,
        class: &str,
    ) -> Result<String, Error> {
        let mut out = String::new();
        for f in functions {
            let code = self.function(f, Some(class));
            let code = self.tolerate(code)?;
            for line in code.lines() {
                if line.is_empty() {
                    out.push('\n');
                } else {
                    writeln!(out, "    {line}").unwrap();
                }
            }
        }
        Ok(out)
    }

    // ------------------------------------------------------------------
    // Functions and blocks
    // ------------------------------------------------------------------

    fn function(&mut self, f: &Function, class: Option<&str>) -> Result<String, Error> {
        let sig = match class {
            // Nothing calls a test, so nobody else has to know it.
            _ if f.name.starts_with(checks::TEST) => self.signature(f)?,
            Some(c) => self.classes[c].methods[&f.name].clone(),
            None if self.in_page => self.page_functions[&f.name].clone(),
            None => self.functions[&f.name].clone(),
        };
        self.current = match class {
            Some(c) => format!("{c}.{}", f.name),
            None => f.name.clone(),
        };
        self.params_here = class.map_or(Vec::new(), |c| self.params_of(c).to_vec());
        self.params_here.extend(sig.type_params.iter().cloned());
        self.in_function = Some(sig.returns.clone());
        self.can_fail = sig.can_fail;
        self.class = class.map(str::to_string);
        self.scopes = vec![HashMap::new()];
        self.services_here.clear();
        self.fakes_here.clear();
        if let Some(c) = class.filter(|c| {
            *c != server::SERVER || self.architecture.as_ref().is_none_or(|architecture| {
                architecture.same_project(&self.file, &self.start)
            })
        }) {
            for (name, ty, readonly) in &self.classes[c].fields {
                let mut var = Var::new(ty.clone(), format!("self.{}", ident(name)));
                var.readonly = *readonly;
                let var = self.index.described(&format!("{c}.{name}"), format!("kept by {c}"), var);
                self.scopes[0].insert(name.clone(), var);
            }
        }
        if self.in_page {
            self.scopes[0] = self.page_scope();
        }
        self.starts_with = actions::word_of(f);
        self.enter_data(f, class)?;
        if let Some(c) = class {
            self.enter_class_services(c);
        }
        self.sends = match &f.sends {
            Some(t) => Some(self.resolve(t)?),
            None => None,
        };
        let services = self.enter_answer_services(f)?;
        self.enter_settings(f, class)?;
        for (p, (name, ty)) in f.params.iter().zip(&sig.params) {
            if f.settings.iter().any(|s| s.name == *name) {
                return Err(tok_err(&p.tok, format!("`{name}` is the name of settings here already"))
                    .help("give this input another name"));
            }
            if f.uses.iter().any(|u| u.name == *name) {
                return Err(tok_err(&p.tok, format!("`{name}` is a service here already"))
                    .help("give this input another name"));
            }
            if self.lookup(name).is_some_and(|v| v.table) {
                return Err(tok_err(&p.tok, format!("`{name}` is a list of the database here already"))
                    .help("give this input another name"));
            }
            if self.lookup(name).is_some() || self.services_here.contains_key(name) {
                let owner = class.unwrap_or("the page");
                return Err(tok_err(
                    &p.tok,
                    format!("{owner} keeps something called `{name}` already"),
                )
                .help("give this input another name"));
            }
            let mut var = Var::new(ty.clone(), ident(name));
            var.note = format!("input of `{}`", f.name);
            let var = self.index.made(&p.tok, name, var);
            self.scopes[0].insert(name.clone(), var);
        }
        self.last_add = database::last_add(f);
        self.last_change = database::last_change(f);
        let mut body = self.block(&f.body, 1)?;
        body.insert_str(0, &services);
        if sig.returns != Type::Nothing && !diverges(&f.body) {
            return Err(tok_err(
                &f.tok,
                format!(
                    "`{}` does not always return a {}",
                    f.name,
                    sig.returns.show()
                ),
            )
            .help("end the function with `return ...`, also at the end of every `if` and `else`"));
        }
        if sig.can_fail && sig.returns == Type::Nothing {
            body.push_str("    Ok(())\n");
        }
        body = self.as_unit(f, &sig, body);
        if let Some(action) = f.name.strip_prefix(actions::ACTION) {
            // For who wants to see how long it takes.
            body.insert_str(0, &format!("    let __span = ::marteko_server::span({action:?});\n"));
        }
        let mut args: Vec<String> = sig
            .params
            .iter()
            .zip(&sig.by_ref)
            .map(|((n, t), by_ref)| {
                if *by_ref {
                    format!("{}: &{}", ident(n), t.rust())
                } else {
                    format!("mut {}: {}", ident(n), t.rust())
                }
            })
            .collect();
        if class.is_some() {
            let reads = self.readers.contains(&self.current);
            args.insert(0, if reads { "&self" } else { "&mut self" }.into());
            if class == Some(server::SERVER) {
                args.insert(1, "__request: &__Request".into());
                if self.sends.is_some() {
                    args.insert(2, "__line: &::marteko_server::Line".into());
                }
            }
        }
        if self.in_page {
            args.insert(0, "self".into());
            body.insert_str(0, "    let page = self;\n");
        }
        let ret = match (&sig.returns, sig.can_fail) {
            (t, true) => format!(" -> Result<{}, String>", t.rust()),
            (Type::Nothing, false) => String::new(),
            (t, false) => format!(" -> {}", t.rust()),
        };
        Ok(format!(
            "fn {}{}({}){ret}{} {{\n{body}}}\n\n",
            ident(&f.name),
            rust_bounds(&sig.type_params),
            args.join(", "),
            self.rust_needs(&self.current)
        ))
    }

    fn block(&mut self, stmts: &[Stmt], depth: usize) -> Result<String, Error> {
        let mut out = String::new();
        let before: HashSet<String> = self.scopes.last().unwrap().keys().cloned().collect();
        for (i, stmt) in stmts.iter().enumerate() {
            // A name made in this block, used once in this line and never
            // after it, is moved here instead of copied.
            let movable: HashSet<String> = if self.moves_off > 0 {
                HashSet::new()
            } else {
                let later = usage::name_counts(&stmts[i + 1..]);
                let here = usage::name_counts(std::slice::from_ref(stmt));
                self.scopes
                    .last()
                    .unwrap()
                    .iter()
                    .filter(|(n, v)| {
                        v.owned
                            && !before.contains(*n)
                            && !later.contains_key(*n)
                            && here.get(*n) == Some(&1)
                    })
                    .map(|(n, _)| n.clone())
                    .collect()
            };
            let code = match self.inline_number(stmt, &stmts[i + 1..]) {
                Ok(true) => continue,
                Ok(false) => {
                    let old = std::mem::replace(&mut self.movable, movable);
                    let code = self.statement(stmt, depth);
                    self.movable = old;
                    code
                }
                Err(e) => Err(e),
            };
            let failed = code.is_err();
            out.push_str(&self.tolerate(code)?);
            let made = match stmt {
                Stmt::Together { body, .. } => body.as_slice(),
                _ => std::slice::from_ref(stmt),
            };
            for stmt in made.iter().filter(|_| failed) {
                // Its value is wrong, but the lines below can still use it.
                if let Stmt::Let { ty, name, tok, .. } = stmt {
                    let declared = self.resolve(ty);
                    let _ = declared.and_then(|t| self.declare(name, tok, Var::owned(t, ident(name))));
                }
            }
        }
        Ok(out)
    }

    /// `Number b = n - 2`, used once later and with nothing in it changing:
    /// the calculation is put where `b` is used instead. Then it is not kept
    /// across a function call in between, which makes recursion faster.
    fn inline_number(&mut self, stmt: &Stmt, rest: &[Stmt]) -> Result<bool, Error> {
        let Stmt::Let {
            ty,
            name,
            tok,
            value,
            nothing: None,
            fails: None,
        } = stmt
        else {
            return Ok(false);
        };
        let declared = self.resolve(ty)?;
        if !matches!(
            declared,
            Type::Number | Type::Id | Type::Boolean | Type::Decimal
        ) || self.lookup(name).is_some()
        {
            return Ok(false);
        }
        let mut reads = Vec::new();
        if !self.pure_number(value, &mut reads) {
            return Ok(false);
        }
        let changed = usage::changed_names(rest);
        if usage::name_counts(rest).get(name) != Some(&1)
            || changed.contains(name)
            || reads.iter().any(|r| changed.contains(r))
        {
            return Ok(false);
        }
        let code = self.let_value(value, &declared, name)?;
        self.declare(name, tok, Var::new(declared, format!("({code})")))?;
        Ok(true)
    }

    /// Only numbers, `+ - *` and local numbers that nothing else depends on.
    fn pure_number(&self, expr: &Expr, reads: &mut Vec<String>) -> bool {
        match &expr.kind {
            ExprKind::Number(_) | ExprKind::Decimal(_) | ExprKind::Bool(_) => true,
            ExprKind::Name(n) => {
                reads.push(n.clone());
                self.lookup(n).is_some_and(|v| {
                    !v.signal
                        && matches!(
                            v.ty,
                            Type::Number | Type::Id | Type::Boolean | Type::Decimal
                        )
                })
            }
            ExprKind::Math(_, a, b) => self.pure_number(a, reads) && self.pure_number(b, reads),
            _ => false,
        }
    }

    fn scoped(
        &mut self,
        stmts: &[Stmt],
        depth: usize,
        vars: Vec<(String, Var)>,
    ) -> Result<String, Error> {
        self.scopes.push(vars.into_iter().collect());
        let result = self.block(stmts, depth);
        self.scopes.pop();
        result
    }

    fn lookup(&self, name: &str) -> Option<&Var> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    fn declare(&mut self, name: &str, tok: &Token, var: Var) -> Result<(), Error> {
        if self.services_here.contains_key(name) {
            return Err(tok_err(tok, format!("`{name}` is a service here already"))
                .help("pick another name"));
        }
        if self.lookup(name).is_some_and(|v| v.table) {
            return Err(tok_err(tok, format!("`{name}` is a list of the database here already"))
                .help("pick another name"));
        }
        if self.lookup(name).is_some() {
            return Err(
                tok_err(tok, format!("`{name}` exists already")).help(format!(
                    "to change it, write `set {name} to ...`; or pick another name"
                )),
            );
        }
        let var = self.index.made(tok, name, var);
        self.scopes
            .last_mut()
            .unwrap()
            .insert(name.to_string(), var);
        Ok(())
    }

    fn in_test(&self) -> bool {
        self.in_function.is_some() && self.starts_with == "test"
    }

    /// The word that leaves the current code: `return` in a function, `stop` in the program.
    fn leave_word(&self) -> &'static str {
        if self.in_test() {
            "fail"
        } else if self.in_function.is_some() {
            "return"
        } else {
            "stop"
        }
    }

    /// Compiles an `if it fails` block; inside it, `error` is the message.
    fn handler_code(&mut self, block: &[Stmt], depth: usize) -> Result<String, Error> {
        self.in_handler += 1;
        let mut error = Var::new(Type::Text, "error");
        error.note = "what went wrong".into();
        let result = self.scoped(block, depth, vec![("error".to_string(), error)]);
        self.in_handler -= 1;
        result
    }

    /// Runs `compile` with `handler` handling the calls that can fail.
    /// Returns the code, and whether a call actually used the handler.
    fn with_handler<T>(
        &mut self,
        code: String,
        compile: impl FnOnce(&mut Self) -> Result<T, Error>,
    ) -> Result<(T, bool), Error> {
        let old = self.handler.replace(FailHandler { code, used: false });
        let result = compile(self);
        let handler = std::mem::replace(&mut self.handler, old).unwrap();
        Ok((result?, handler.used))
    }

    fn statement(&mut self, stmt: &Stmt, depth: usize) -> Result<String, Error> {
        let pad = indent(depth);
        match stmt {
            Stmt::Let {
                ty,
                name,
                tok,
                value,
                nothing,
                fails,
            } => {
                let declared = self.resolve(ty)?;
                let maybe = matches!(
                    value.kind,
                    ExprKind::Find(..) | ExprKind::First(_) | ExprKind::Last(_)
                ) || self.is_optional(value);
                let code = if maybe {
                    if let Some((t, _)) = fails {
                        return Err(Error::new(
                            t.line,
                            t.col,
                            12,
                            "this line cannot fail, but it can find nothing",
                        )
                        .help("write `if nothing` instead of `if it fails`"));
                    }
                    let (option, item) = self.maybe(value)?;
                    if item != declared {
                        return Err(err(
                            value,
                            format!(
                                "this gives a {}, but `{name}` is a {}",
                                item.show(),
                                declared.show()
                            ),
                        ));
                    }
                    let Some((nothing_tok, block)) = nothing else {
                        let what = match value.kind {
                            ExprKind::Find(..) => "`find` can find nothing",
                            ExprKind::First(_) => "`first of` can find nothing",
                            ExprKind::Last(_) => "`last of` can find nothing",
                            _ => "this field is optional, so it can be missing",
                        };
                        return Err(err(value, format!("{what}, and that is not handled"))
                            .help("add an `if nothing` block below this line, indented, saying what to do then"));
                    };
                    if !diverges(block) {
                        return Err(Error::new(nothing_tok.line, nothing_tok.col, 10, format!("after this block, `{name}` would have no value"))
                            .help(format!("end the `if nothing` block with `{}`, so the code below only runs when something was found", self.leave_word())));
                    }
                    let inner = self.scoped(block, depth + 2, Vec::new())?;
                    format!(
                        "match {option} {{\n{pad}    Some(found) => found,\n{pad}    None => {{\n{inner}{pad}    }}\n{pad}}}"
                    )
                } else {
                    if let Some((nothing_tok, _)) = nothing {
                        return Err(Error::new(nothing_tok.line, nothing_tok.col, 10, "this can never be nothing")
                            .help("`if nothing` is only for `find`, `first of`, `last of` and optional fields; remove this block"));
                    }
                    match fails {
                        None => self.let_value(value, &declared, name)?,
                        Some((fails_tok, block)) => {
                            if !diverges(block) {
                                return Err(Error::new(fails_tok.line, fails_tok.col, 12, format!("after this block, `{name}` would have no value"))
                                    .help(format!("end the `if it fails` block with {}`fail`, so the code below only runs when it worked", match self.leave_word() { "fail" => String::new(), word => format!("`{word}` or ") })));
                            }
                            let handler = self.handler_code(block, depth + 2)?;
                            let (code, used) = self
                                .with_handler(handler, |c| c.let_value(value, &declared, name))?;
                            if !used {
                                return Err(Error::new(fails_tok.line, fails_tok.col, 12, "this line cannot fail")
                                    .help("only a function marked `can fail` can fail; remove this `if it fails` block"));
                            }
                            code
                        }
                    }
                };
                self.declare(name, tok, Var::owned(declared.clone(), ident(name)))?;
                Ok(format!(
                    "{pad}let mut {}: {} = {code};\n",
                    ident(name),
                    declared.rust()
                ))
            }
            Stmt::Set { target, value, .. } => {
                self.check_change(target)?;
                if let ExprKind::Name(n) = &target.kind
                    && let Some((before, loops)) = self.lookup(n).and_then(|v| v.narrowed.clone())
                {
                    // `set shape to ...` inside `is Circle`: from here on it can be any case again.
                    if self.loops > loops {
                        return Err(err(target, format!("`{n}` is being checked, so it cannot be replaced inside a loop here"))
                            .help(format!("replace `{n}` outside the loop, or after the `check` block")));
                    }
                    let code = self.expect(value, &before.ty)?;
                    if let Some(scope) = self.scopes.iter_mut().rev().find(|s| s.contains_key(n)) {
                        scope.insert(n.clone(), *before);
                    }
                    let (path, _) = self.changeable(target)?;
                    return Ok(format!("{pad}{path} = {code};\n"));
                }
                if let Some((sig, rest, ty)) = self.signal_target(target)? {
                    let code = self.expect(value, &ty)?;
                    return Ok(if rest.is_empty() {
                        format!("{pad}{sig}.set({code});\n")
                    } else {
                        format!(
                            "{pad}{{ let __new = {code}; {sig}.update(|__s| __s{rest} = __new); }}\n"
                        )
                    });
                }
                let (path, ty) = self.changeable(target)?;
                let code = self.expect(value, &ty)?;
                Ok(format!("{pad}{path} = {code};\n"))
            }
            Stmt::Add { items, list, stored, tok } => {
                self.check_change(list)?;
                // Each one gets its id.
                items.iter().filter(|_| *stored).try_for_each(|item| self.check_change(item))?;
                if let Some(code) = self.stored_add(items, list, tok, &pad) {
                    return code;
                }
                if let Some((sig, rest, ty)) = self.signal_target(list)? {
                    let Type::List(item_ty) = ty else {
                        return Err(err(
                            list,
                            format!("you can only add to a list, and this is a {}", ty.show()),
                        ));
                    };
                    let mut out = String::new();
                    for item in items {
                        let code = self.expect(item, &item_ty)?;
                        writeln!(out, "{pad}{{ let __new = {code}; {sig}.update(|__s| __s{rest}.push(__new)); }}").unwrap();
                    }
                    return Ok(out);
                }
                let (path, ty) = self.changeable(list)?;
                let Type::List(item_ty) = ty else {
                    return Err(err(
                        list,
                        format!("you can only add to a list, and this is a {}", ty.show()),
                    ));
                };
                let mut out = String::new();
                for item in items {
                    let code = self.expect(item, &item_ty)?;
                    writeln!(out, "{pad}{path}.push({code});").unwrap();
                }
                Ok(out)
            }
            Stmt::Remove { item, list, .. } => {
                self.check_change(list)?;
                if let Some(code) = self.stored_remove(item, list, &pad) {
                    return code;
                }
                if let Some((sig, rest, ty)) = self.signal_target(list)? {
                    let Type::List(item_ty) = ty else {
                        return Err(err(
                            list,
                            format!(
                                "you can only remove from a list, and this is a {}",
                                ty.show()
                            ),
                        ));
                    };
                    let code = self.expect(item, &item_ty)?;
                    return Ok(format!(
                        "{pad}{{ let __gone = {code}; {sig}.update(|__s| __s{rest}.retain(|x| *x != __gone)); }}\n"
                    ));
                }
                let (path, ty) = self.changeable(list)?;
                let Type::List(item_ty) = ty else {
                    return Err(err(
                        list,
                        format!(
                            "you can only remove from a list, and this is a {}",
                            ty.show()
                        ),
                    ));
                };
                let code = self.expect(item, &item_ty)?;
                Ok(format!(
                    "{pad}{{ let gone = {code}; {path}.retain(|x| *x != gone); }}\n"
                ))
            }
            Stmt::Update { item, list, .. } => {
                self.check_change(list)?;
                if let Some(code) = self.stored_update(item, list, &pad) {
                    return code;
                }
                let signal = self.signal_target(list)?;
                let (path, ty) = match &signal {
                    Some((_, rest, ty)) => (format!("__s{rest}"), ty.clone()),
                    None => self.changeable(list)?,
                };
                let Type::List(item_ty) = ty else {
                    return Err(err(
                        list,
                        format!("you can only update something in a list, and this is a {}", ty.show()),
                    ));
                };
                let code = self.expect(item, &item_ty)?;
                let has_id = matches!(&*item_ty, Type::Named(n, _) if self
                    .types
                    .get(n)
                    .is_some_and(|fields| fields.iter().any(|(f, t)| f == "id" && *t == Type::Id)));
                if !has_id {
                    let one = a(&item_ty.show());
                    return Err(err(item, format!("{one} has no `Id id`, so `update` cannot find the old one"))
                        .help("`update` takes the place of the one with the same id; here, use `remove` and `add`"));
                }
                let change = format!(
                    "if let Some(__old) = {path}.iter_mut().find(|x| x.id == __new.id) {{ *__old = __new; }}"
                );
                Ok(match signal {
                    Some((sig, ..)) => {
                        format!("{pad}{{ let __new = {code}; {sig}.update(|__s| {change}); }}\n")
                    }
                    None => format!("{pad}{{ let __new = {code}; {change} }}\n"),
                })
            }
            Stmt::ChangeAll { list, wheres, sets, tok } => self.change_all(list, wheres, sets, tok, &pad),
            Stmt::Print { value, .. } => {
                let (code, ty) = self.expr(value, None)?;
                if !self.can(&ty, Can::Print) {
                    return Err(err(
                        value,
                        format!("a {} cannot be printed as a whole", ty.show()),
                    )
                    .help(match ty {
                        Type::Named(..) => {
                            "print one of its fields, like `print name of channel`".to_string()
                        }
                        Type::List(_) => {
                            "print its items one by one with `for each`, or `print count of ...`"
                                .to_string()
                        }
                        _ => "print a value instead".to_string(),
                    }));
                }
                if self.page_mode {
                    // In the browser, `print` writes to the console (F12).
                    return Ok(format!(
                        "{pad}::marteko::browser::log(&format!(\"{{}}\", {code}));\n"
                    ));
                }
                Ok(format!("{pad}println!(\"{{}}\", {code});\n"))
            }
            Stmt::If {
                branches,
                otherwise,
                ..
            } => {
                let mut out = String::new();
                for (i, (cond, body)) in branches.iter().enumerate() {
                    let code = self.condition(cond)?;
                    let inner = self.scoped(body, depth + 1, Vec::new())?;
                    let keyword = if i == 0 {
                        format!("{pad}if")
                    } else {
                        " else if".to_string()
                    };
                    write!(out, "{keyword} {code} {{\n{inner}{pad}}}").unwrap();
                }
                if let Some(body) = otherwise {
                    let inner = self.scoped(body, depth + 1, Vec::new())?;
                    write!(out, " else {{\n{inner}{pad}}}").unwrap();
                }
                out.push('\n');
                Ok(out)
            }
            Stmt::ForEach {
                ty,
                name,
                name_tok,
                list,
                body,
                ..
            } => {
                let declared = self.resolve(ty)?;
                // Borrow the list when the loop changes neither the list nor
                // the item: then nothing is copied.
                let changed = usage::changed_names(body);
                let borrow = match self.borrowable(list) {
                    Some((path, ty)) => {
                        let root = usage::root_name(list).unwrap_or("");
                        let in_class = path.starts_with("self.") && usage::has_calls(body);
                        (!changed.contains(root) && !changed.contains(name) && !in_class)
                            .then_some((format!("{path}.iter()"), ty))
                    }
                    None => None,
                };
                let borrowed = borrow.is_some();
                let (code, list_ty) = match borrow {
                    Some(b) => b,
                    None => self.expr(list, None)?,
                };
                let Type::List(item) = list_ty else {
                    return Err(err(
                        list,
                        format!("`for each` needs a list, and this is a {}", list_ty.show()),
                    ));
                };
                if *item != declared {
                    return Err(tok_err(
                        name_tok,
                        format!(
                            "the items in this list are {}, not {}",
                            item.show(),
                            declared.show()
                        ),
                    )
                    .help(format!("write `for each {} {name} in ...`", item.show())));
                }
                if self.lookup(name).is_some() {
                    return Err(tok_err(name_tok, format!("`{name}` exists already"))
                        .help("pick another name for the items"));
                }
                let var = if borrowed {
                    Var::new(declared, ident(name))
                } else {
                    Var::owned(declared, ident(name))
                };
                let var = self.index.made(name_tok, name, var);
                self.loops += 1;
                let inner = self.scoped(body, depth + 1, vec![(name.clone(), var)]);
                self.loops -= 1;
                let inner = inner?;
                let binding = if borrowed { "" } else { "mut " };
                Ok(format!(
                    "{pad}for {binding}{} in {code} {{\n{inner}{pad}}}\n",
                    ident(name)
                ))
            }
            Stmt::Test(step) => self.test_step(step, depth),
            Stmt::Return { tok, .. } | Stmt::Stop { tok } if self.in_test() => {
                Err(tok_err(tok, "a test goes on until its last check")
                    .help("remove this line; when something is wrong already, write `fail \"...\"`"))
            }
            Stmt::Return { value, tok } => {
                let can_fail = self.can_fail;
                let wrap = move |code: &str| {
                    if can_fail {
                        format!("Ok({code})")
                    } else {
                        code.to_string()
                    }
                };
                match (&self.in_function, value) {
                    (None, _) => Err(tok_err(tok, "`return` is only for functions")
                        .help("to end the program, write `stop`")),
                    (Some(Type::Nothing), None) => {
                        Ok(format!("{pad}{};\n", self.leave(&wrap("()"))))
                    }
                    (Some(Type::Nothing), Some(v)) if self.sends.is_some() => {
                        Err(err(v, "`answer listen` does not return, it sends")
                            .help("write `send` instead of `return`"))
                    }
                    (Some(Type::Nothing), Some(v)) if self.starts_with.is_empty() => {
                        Err(err(v, "nobody waits for what this block gives back")
                            .help("remove the value after `return`"))
                    }
                    (Some(Type::Nothing), Some(v)) => {
                        let word = self.starts_with;
                        Err(err(v, format!("this {word} returns nothing")).help(format!(
                            "add `returns: <Type>` below `{word}`, or remove the value"
                        )))
                    }
                    (Some(t), None) => Err(tok_err(
                        tok,
                        format!("this {} must return {}", self.starts_with, a(&t.show())),
                    )
                    .help("write `return <value>`")),
                    (Some(t), Some(v)) => {
                        let t = t.clone();
                        let code = self.expect(v, &t)?;
                        Ok(format!("{pad}{};\n", self.leave(&wrap(&code))))
                    }
                }
            }
            Stmt::Post {
                value,
                url,
                tok,
                works,
                fails,
            } => {
                if self.server_mode {
                    return self.post_outside(stmt, depth);
                }
                self.post(value, url, tok, works.as_ref(), fails.as_ref(), depth)
            }
            Stmt::Reload {
                name,
                name_tok,
                tok,
            } => {
                if !self.loaded.contains(name) || !self.lookup(name).is_some_and(|v| v.signal) {
                    let _ = tok;
                    return Err(tok_err(name_tok, format!("`{name}` was not made with `load`"))
                        .help("`reload` loads something again that the page keeps with `load \"/api/...\"`"));
                }
                if let Some(v) = self.lookup(name) {
                    self.index.see_var(name_tok, name, v);
                }
                Ok(format!("{pad}page.__reload_{name}.update(|n| *n += 1);\n"))
            }
            Stmt::Repeat {
                count,
                counter,
                body,
                ..
            } => {
                let times = self.expect(count, &Type::Number)?;
                self.loops += 1;
                let result = self.repeat(counter.as_ref(), body, &times, depth);
                self.loops -= 1;
                result
            }
            Stmt::Check {
                name,
                name_tok,
                branches,
                otherwise,
                tok,
            } => self.check(name, name_tok, branches, otherwise.as_ref(), tok, depth),
            Stmt::Stop { tok } => {
                if self.in_function.is_some() {
                    return Err(
                        tok_err(tok, "`stop` ends the program, but this is a function")
                            .help("write `return` to leave the function"),
                    );
                }
                Ok(format!("{pad}return;\n"))
            }
            Stmt::Fail { message, tok } => self.fail(message.as_ref(), tok, depth),
            Stmt::Try {
                body,
                fails: (fails_tok, block),
                tok,
            } => self.try_block(body, fails_tok, block, tok, depth),
            Stmt::Together { body, tok } => self.at_the_same_time(body, tok, depth),
            Stmt::Note { level, value, tok } => self.note(*level, value, tok, &pad),
            Stmt::Log { user, tok } => self.log(user.as_ref(), tok, &pad),
            Stmt::Announce { event, value, tok } => self.announce(event, value, tok, depth),
            Stmt::Send { value, event: Some((name, at)), .. } => self.send_part_event(name, at, value, depth),
            Stmt::Send { value, event: None, tok } => self.send(value, tok, depth),
            Stmt::Call { expr, fails } => self.call_statement(expr, fails.as_ref(), depth),
        }
    }

    /// The block of `repeat`, with its counter if it has one.
    fn repeat(
        &mut self,
        counter: Option<&(TypeExpr, String, Token)>,
        body: &[Stmt],
        times: &str,
        depth: usize,
    ) -> Result<String, Error> {
        let pad = indent(depth);
        let Some((ty, name, name_tok)) = counter else {
            let inner = self.scoped(body, depth + 1, Vec::new())?;
            return Ok(format!(
                "{pad}for _ in 0..({times}).max(0) {{\n{inner}{pad}}}\n"
            ));
        };
        let declared = self.resolve(ty)?;
        if declared != Type::Number {
            return Err(tok_err(
                name_tok,
                format!(
                    "the counter of `repeat` is a Number, not a {}",
                    declared.show()
                ),
            )
            .help(format!("write `repeat ... times with Number {name}`")));
        }
        if self.lookup(name).is_some() {
            return Err(tok_err(name_tok, format!("`{name}` exists already"))
                .help("pick another name for the counter"));
        }
        // The counter goes 1, 2, 3 ... up to the count, and belongs to the loop.
        let mut var = Var::new(Type::Number, ident(name));
        var.readonly = true;
        var.readonly_why = Some(
            "it is the counter of `repeat`, and counts by itself; make your own Number if you need one that changes",
        );
        var.note = "the counter of `repeat`: 1, 2, 3, ...".into();
        let var = self.index.made(name_tok, name, var);
        let inner = self.scoped(body, depth + 1, vec![(name.clone(), var)])?;
        Ok(format!(
            "{pad}for {} in 1i64..=({times}) {{\n{inner}{pad}}}\n",
            ident(name)
        ))
    }

    /// `fail`, with a message, or without one inside `if it fails`.
    fn fail(&mut self, message: Option<&Expr>, tok: &Token, depth: usize) -> Result<String, Error> {
        let pad = indent(depth);
        if !self.can_fail {
            let word = self.starts_with;
            return Err(if self.in_function.is_some() && word.is_empty() {
                tok_err(tok, "this block cannot fail: nobody waits for it")
                    .help("`fail` in the action, before it announces something")
            } else if self.in_function.is_some() {
                tok_err(tok, format!("this {word} cannot fail")).help(format!(
                    "add a line `can fail` below `{word}`, next to `input:` and `returns:`"
                ))
            } else {
                tok_err(tok, "`fail` is for functions marked `can fail`")
                    .help("to end the program, write `stop`")
            });
        }
        match message {
            Some(m) => {
                let code = self.expect(m, &Type::Text)?;
                Ok(format!("{pad}{};\n", self.leave(&format!("Err({code})"))))
            }
            // It can be the error of a block around this line, which others use too.
            None if self.in_handler > 0 && self.together.is_some() => {
                Ok(format!("{pad}{};\n", self.leave("Err(error.clone())")))
            }
            None if self.in_handler > 0 => Ok(format!("{pad}return Err(error);\n")),
            None => Err(tok_err(
                tok,
                "a `fail` without a message only works inside `if it fails`",
            )
            .help("say what went wrong: `fail \"no chat with that id\"`")),
        }
    }

    /// `try` with its block, and the `if it fails` block below it.
    fn try_block(
        &mut self,
        body: &[Stmt],
        fails_tok: &Token,
        block: &[Stmt],
        tok: &Token,
        depth: usize,
    ) -> Result<String, Error> {
        let pad = indent(depth);
        let (code, used) = if diverges(block) {
            // The handler leaves, so names made in the try block stay usable below it.
            let handler = self.handler_code(block, depth + 2)?;
            self.moves_off += 1;
            let result = self.with_handler(handler, |c| c.block(body, depth));
            self.moves_off -= 1;
            let (code, used) = result?;
            (format!("{pad}// try\n{code}"), used)
        } else {
            // The handler does not leave: skip the rest of the try block.
            self.next_label += 1;
            let label = format!("'try{}", self.next_label);
            let mut handler = self.handler_code(block, depth + 2)?;
            writeln!(handler, "{}break {label};", indent(depth + 2)).unwrap();
            let (code, used) =
                self.with_handler(handler, |c| c.scoped(body, depth + 1, Vec::new()))?;
            (format!("{pad}{label}: {{\n{code}{pad}}}\n"), used)
        };
        if !used {
            let _ = fails_tok;
            return Err(tok_err(tok, "nothing in this `try` block can fail")
                .help("remove `try` and its `if it fails` block"));
        }
        Ok(code)
    }

    /// A line that calls a function, and uses nothing it gives back.
    fn call_statement(
        &mut self,
        expr: &Expr,
        fails: Option<&Handler>,
        depth: usize,
    ) -> Result<String, Error> {
        let pad = indent(depth);
        let is_call = match &expr.kind {
            ExprKind::Call(..) | ExprKind::Method(..) | ExprKind::Run(..) => true,
            ExprKind::Load(_) | ExprKind::Send(..) => true,
            ExprKind::Name(n) => {
                self.lookup(n).is_none()
                    && (self.functions.contains_key(n)
                        || self.own_method(n).is_some()
                        || (self.in_page && self.page_functions.contains_key(n)))
            }
            ExprKind::Field(base, _)
                if matches!(&base.kind, ExprKind::Name(n) if self.services_here.contains_key(n)) =>
            {
                true
            }
            ExprKind::Field(base, f) => {
                let (_, bty) = self.place_or_value(base)?;
                matches!(&bty, Type::Named(c, _) if self.classes.get(c).is_some_and(|ci| ci.methods.contains_key(f)))
            }
            _ => false,
        };
        if !is_call {
            if let ExprKind::Name(n) = &expr.kind {
                let e = err(expr, format!("unknown word `{n}`"));
                return Err(match closest(n, STATEMENT_WORDS.iter().copied()) {
                    Some(s) => e.help(format!("did you mean `{s}`?")),
                    None => e.help("a line starts with `print`, `if`, `for each`, `set`, `add`, `remove`, `update`, `return`, a type, or a function name"),
                });
            }
            return Err(err(
                expr,
                "this line only reads a value, and does nothing with it",
            )
            .help("store it with its type in front (`Text topic = ...`), or `print` it"));
        }
        let (code, ty) = match fails {
            None => self.expr(expr, None)?,
            Some((fails_tok, block)) => {
                let handler = self.handler_code(block, depth + 2)?;
                let (result, used) = self.with_handler(handler, |c| c.expr(expr, None))?;
                if !used {
                    return Err(Error::new(fails_tok.line, fails_tok.col, 12, "this line cannot fail")
                        .help("only a function marked `can fail` can fail; remove this `if it fails` block"));
                }
                result
            }
        };
        if ty != Type::Nothing {
            return Err(err(
                expr,
                format!("this gives back a {} that is not used", ty.show()),
            )
            .help(format!("store it: `{} result = ...`", ty.show())));
        }
        Ok(format!("{pad}{code};\n"))
    }

    /// `check name`: a Rust `match` with a block per case. Every case must be
    /// handled. Inside `is Circle`, `name` is a Circle, so its fields can be read.
    fn check(
        &mut self,
        name: &str,
        name_tok: &Token,
        branches: &[CheckBranch],
        otherwise: Option<&(Token, Vec<Stmt>)>,
        tok: &Token,
        depth: usize,
    ) -> Result<String, Error> {
        let pad = indent(depth);
        let at = Expr {
            kind: ExprKind::Name(name.to_string()),
            tok: name_tok.clone(),
        };
        let Some(var) = self.lookup(name).cloned() else {
            return Err(self.unknown_name(&at, name));
        };
        self.index.see_var(name_tok, name, &var);
        let (choice, args) = match &var.ty {
            Type::Named(n, args) if self.choices.contains_key(n) => (n.clone(), args.clone()),
            Type::Named(n, _) if self.case_of.contains_key(n) => {
                return Err(err(&at, format!("`{name}` is known to be {} here already", a(n)))
                    .help("you are inside `is` below another `check`; use it as it is"));
            }
            ty => {
                return Err(err(&at, format!("`check` is for choice types, and `{name}` is a {}", ty.show()))
                    .help("to compare a value, use `if`"));
            }
        };
        let cases = self.choices[&choice].clone();

        // Every case once, and none forgotten.
        let mut handled: Vec<&str> = Vec::new();
        for b in branches {
            for (case, ctok) in &b.cases {
                self.access(case, ctok)?;
                let case_at = Expr {
                    kind: ExprKind::Case(case.clone()),
                    tok: ctok.clone(),
                };
                if !cases.contains(case) {
                    return Err(self.not_a_case(&case_at, &choice, case));
                }
                if handled.contains(&case.as_str()) {
                    return Err(err(&case_at, format!("`{case}` is handled twice"))
                        .help(format!("remove `{case}` from one of the `is` lines")));
                }
                handled.push(case);
            }
        }
        let missing: Vec<&str> = cases
            .iter()
            .map(String::as_str)
            .filter(|c| !handled.contains(c))
            .collect();
        match (otherwise, missing.is_empty()) {
            (Some((otok, _)), true) => {
                return Err(tok_err(otok, "every case is handled already, so `otherwise` never runs")
                    .help("remove `otherwise` and its block"));
            }
            (None, false) => {
                let lines: Vec<String> = missing.iter().map(|c| format!("`is {c}`")).collect();
                return Err(tok_err(tok, format!("`{name}` can also be {}, and that is not handled", one_of(&missing)))
                    .help(format!(
                        "add {} below `check {name}`, or `otherwise` for every case not named",
                        lines.join(" and ")
                    )));
            }
            _ => {}
        }

        // How to look at the value: borrow it, borrow it to change it, or
        // (when a block replaces it as a whole) take a copy of the case.
        let all: Vec<Stmt> = branches
            .iter()
            .flat_map(|b| b.body.iter().cloned())
            .chain(otherwise.iter().flat_map(|(_, b)| b.iter().cloned()))
            .collect();
        let in_class = var.path.starts_with("self.") && usage::has_calls(&all);
        let copy = usage::replaced(&all, name) || in_class;
        let change = !copy && usage::changed_names(&all).contains(name);
        let subject = if change {
            format!("&mut {}", var.path)
        } else {
            format!("&{}", var.path)
        };

        let mut out = format!("{pad}match {subject} {{\n");
        for b in branches {
            let narrow = match b.cases.as_slice() {
                [(case, _)] if self.types.contains_key(case) => Some(case.clone()),
                _ => None,
            };
            let Some(case) = narrow else {
                let patterns: Vec<String> = b
                    .cases
                    .iter()
                    .map(|(c, _)| self.case_pattern(c, "_"))
                    .collect();
                let inner = self.scoped(&b.body, depth + 2, Vec::new())?;
                writeln!(out, "{pad}    {} => {{\n{inner}{pad}    }}", patterns.join(" | ")).unwrap();
                continue;
            };
            self.next_item += 1;
            let bind = format!("__case{}", self.next_item);
            let mut narrowed = Var::new(Type::Named(case.clone(), args.clone()), bind.clone());
            narrowed.def = var.def;
            narrowed.note.clone_from(&var.note);
            narrowed.readonly = var.readonly;
            narrowed.readonly_why = var.readonly_why;
            if copy {
                narrowed.readonly = true;
                narrowed.readonly_why = Some(
                    "this block replaces it as a whole, so change it with `set ... to new ...` instead",
                );
            }
            narrowed.narrowed = Some((Box::new(var.clone()), self.loops));
            let mut inner = if copy {
                format!("{pad}        let {bind} = {bind}.clone();\n")
            } else {
                String::new()
            };
            inner.push_str(&self.scoped(&b.body, depth + 2, vec![(name.to_string(), narrowed)])?);
            let pattern = self.case_pattern(&case, &bind);
            writeln!(out, "{pad}    {pattern} => {{\n{inner}{pad}    }}").unwrap();
        }
        if let Some((_, body)) = otherwise {
            let inner = self.scoped(body, depth + 2, Vec::new())?;
            writeln!(out, "{pad}    _ => {{\n{inner}{pad}    }}").unwrap();
        }
        writeln!(out, "{pad}}}").unwrap();
        Ok(out)
    }

    /// The value of `Type name = value`, with a hint for queries.
    fn let_value(&mut self, value: &Expr, declared: &Type, name: &str) -> Result<String, Error> {
        let (code, got) = self.expr(value, Some(declared))?;
        if *declared == Type::Decimal && got == Type::Number {
            return Ok(format!("({code} as f64)"));
        }
        if let Some(wide) = self.widen(&code, &got, declared) {
            return Ok(wide);
        }
        if got != *declared {
            let e = err(
                value,
                format!(
                    "expected {}, but this is {}",
                    a(&declared.show()),
                    a(&got.show())
                ),
            );
            return Err(match (&value.kind, declared) {
                (ExprKind::Query(..), Type::List(_)) => e.help(format!(
                    "add a `select` step, so each item becomes what `{name}` holds"
                )),
                (_, Type::Number) if got == Type::Decimal => e.help(format!(
                    "make `{name}` a Decimal, or turn it into a whole number with `round of`, `round down of` or `round up of`"
                )),
                _ => e,
            });
        }
        Ok(code)
    }

    // ------------------------------------------------------------------
    // Expressions
    // ------------------------------------------------------------------

    /// Is this an optional field, which can be missing?
    fn is_optional(&mut self, expr: &Expr) -> bool {
        matches!(expr.kind, ExprKind::Field(..) | ExprKind::Aggregate(..))
            && matches!(self.expr(expr, None), Ok((_, Type::Maybe(_))))
    }

    /// Compiles `expr` and checks that it is a `want`.
    fn expect(&mut self, expr: &Expr, want: &Type) -> Result<String, Error> {
        let (code, got) = self.expr(expr, Some(want))?;
        if let Type::Maybe(inner) = want
            && **inner == got
        {
            // A value where an optional field expects one: it is there.
            return Ok(format!("Some({code})"));
        }
        if matches!(want, Type::Maybe(_)) && got == *want {
            return Ok(code);
        }
        if let Type::Maybe(inner) = &got {
            return Err(err(
                expr,
                format!(
                    "this is optional, so it can be missing, and a {} is needed here",
                    want.show()
                ),
            )
            .help(format!(
                "store it first, with an `if nothing` block below: `{} value = ...`",
                inner.show()
            )));
        }
        if *want == Type::Decimal && got == Type::Number {
            // A whole number fits in a Decimal.
            return Ok(format!("({code} as f64)"));
        }
        if let Some(wide) = self.widen(&code, &got, want) {
            return Ok(wide);
        }
        if got != *want {
            return Err(err(
                expr,
                format!("expected {}, but this is {}", a(&want.show()), a(&got.show())),
            ));
        }
        Ok(code)
    }

    fn condition(&mut self, expr: &Expr) -> Result<String, Error> {
        let (code, ty) = self.expr(expr, Some(&Type::Boolean))?;
        if ty != Type::Boolean {
            return Err(err(
                expr,
                format!("this needs a yes/no question, and this is a {}", ty.show()),
            )
            .help("compare it, for example `count is 0` or `name is \"Ada\"`"));
        }
        Ok(code)
    }

    /// A place you can read without copying: a name, or a field of one.
    fn place(&mut self, expr: &Expr) -> Result<(String, Type), Error> {
        match &expr.kind {
            ExprKind::Name(n) => match self.lookup(n) {
                Some(v) if v.signal => {
                    self.index.see_var(&expr.tok, n, v);
                    let out = (format!("{}.get()", v.path), v.ty.clone());
                    self.reads_signal = true;
                    Ok(out)
                }
                Some(v) => {
                    self.index.see_var(&expr.tok, n, v);
                    Ok((v.path.clone(), v.ty.clone()))
                }
                None => Err(self.unknown_name(expr, n)),
            },
            ExprKind::Field(base, field) => {
                let (path, ty) = self.place(base)?;
                let fty = self.field_type(&ty, field, expr)?;
                Ok((format!("{path}.{}", ident(field)), fty))
            }
            _ => Err(err(expr, "this cannot be changed")
                .help("you can change a name, or a field: `set name of channel to \"news\"`")),
        }
    }

    /// A place you can change with `set`, `add`, `remove` or `update`.
    fn changeable(&mut self, expr: &Expr) -> Result<(String, Type), Error> {
        let mut root = expr;
        while let ExprKind::Field(base, _) = &root.kind {
            root = base;
        }
        if let ExprKind::Name(n) = &root.kind
            && self.lookup(n).is_some_and(|v| v.readonly)
        {
            if let Some(why) = self.lookup(n).and_then(|v| v.readonly_why) {
                return Err(err(root, format!("`{n}` cannot be changed")).help(why));
            }
            return Err(match &self.class {
                Some(class) => err(root, format!("`{n}` is readonly, so it cannot be changed"))
                    .help(format!("it is kept with `readonly` in class {class}; remove `readonly` there if it should change")),
                None => err(root, format!("`{n}` cannot be changed here"))
                    .help("a `when` block can change what the page keeps; store a changed copy in something the page keeps"),
            });
        }
        self.place(expr)
    }

    /// For editors: a field of `owner` is used here.
    fn see_field(&self, tok: &Token, owner: &str, field: &str, ty: &Type) {
        let what = if self.classes.contains_key(owner) {
            "kept by"
        } else {
            "field of"
        };
        self.index.see(
            tok,
            &format!("{owner}.{field}"),
            Some(format!("{} {field}", ty.show())),
            format!("{what} {owner}"),
        );
    }

    fn field_type(&self, ty: &Type, field: &str, at: &Expr) -> Result<Type, Error> {
        let Type::Named(type_name, args) = ty else {
            let e = err(at, format!("{} has no fields", a(&ty.show())));
            return Err(match ty {
                Type::Param(p) => e.help(format!(
                    "`{p}` can be any type here, so Marteko does not know its fields; write this for one type to use them"
                )),
                _ => e,
            });
        };
        self.access(type_name, &at.tok)?;
        if self.classes.contains_key(type_name) {
            return Err(self.class_member_error(type_name, field, at));
        }
        if let Some(cases) = self.choices.get(type_name) {
            let names: Vec<&str> = cases.iter().map(String::as_str).collect();
            let with_field = cases
                .iter()
                .find(|c| self.types.get(*c).is_some_and(|f| f.iter().any(|(n, _)| n == field)));
            let name = match &at.kind {
                ExprKind::Field(base, _) => usage::root_name(base).unwrap_or("it"),
                _ => "it",
            };
            let e = err(
                at,
                format!(
                    "{} can be {}, so it does not always have `{field}`",
                    a(type_name),
                    one_of(&names)
                ),
            );
            return Err(match with_field {
                Some(case) => e.help(format!(
                    "write `check {name}`, and read `{field}` below `is {case}`"
                )),
                None => e.help(format!("no case of {type_name} has a field `{field}`")),
            });
        }
        let fields = self.fields_of(type_name, args).unwrap_or_default();
        match fields.iter().find(|(n, _)| n == field) {
            Some((_, t)) => {
                self.see_field(&at.tok, type_name, field, t);
                Ok(t.clone())
            }
            None => {
                let e = err(at, format!("a {type_name} has no field `{field}`"));
                let names: Vec<&str> = fields.iter().map(|(n, _)| n.as_str()).collect();
                Err(match closest(field, names.iter().copied()) {
                    Some(s) => e.help(format!("did you mean `{s}`?")),
                    None => e.help(format!("its fields are: {}", names.join(", "))),
                })
            }
        }
    }

    /// `field` is not a function of class `class`: say why.
    fn class_member_error(&self, class: &str, field: &str, at: &Expr) -> Error {
        let info = &self.classes[class];
        if info.fields.iter().any(|(n, _, _)| n == field) {
            return err(at, format!("what a {class} keeps is private")).help(format!(
                "add a function to {class} that returns `{field}`, and use that"
            ));
        }
        let e = err(at, format!("{class} has no function `{field}`"));
        let names: Vec<&str> = info.methods.keys().map(String::as_str).collect();
        match closest(field, names.iter().copied()) {
            Some(s) => e.help(format!("did you mean `{s}`?")),
            None if names.is_empty() => e.help(format!("{class} has no functions yet")),
            None => e.help(format!("its functions are: {}", names.join(", "))),
        }
    }

    /// `new Message from sent`: Rust code for `sent`, and for every field of
    /// the new value that is copied from it.
    fn copied_fields(
        &mut self,
        type_name: &str,
        fields: &[(String, Type)],
        from: &Expr,
        given: &[(String, Token, Expr)],
    ) -> Result<(String, Vec<(String, String)>), Error> {
        if !self.types.contains_key(type_name) || !self.params_of(type_name).is_empty() {
            return Err(err(from, format!("{type_name} cannot be made `from` something"))
                .help("`from` copies the fields of a `type`; give them after `with` here"));
        }
        let (code, ty) = self.place_or_value(from)?;
        let source = match &ty {
            Type::Named(n, args) if self.types.contains_key(n) => self.fields_of(n, args),
            _ => None,
        };
        let Some(source) = source else {
            return Err(err(from, format!("{} has no fields to copy", a(&ty.show())))
                .help("write the name of a value of your own `type` after `from`"));
        };
        let mut copied = Vec::new();
        for (name, want) in fields {
            if given.iter().any(|(g, _, _)| g == name) {
                continue;
            }
            let Some((_, have)) = source.iter().find(|(n, _)| n == name) else {
                continue;
            };
            let value = format!("__from.{}.clone()", ident(name));
            let value = match want {
                _ if have == want => value,
                Type::Maybe(inner) if **inner == *have => format!("Some({value})"),
                _ if self.widen(&value, have, want).is_some() => {
                    self.widen(&value, have, want).expect("just checked")
                }
                _ => {
                    let (have, want) = (have.show(), want.show());
                    return Err(err(
                        from,
                        format!("`{name}` is {} here, and {type_name} needs {}", a(&have), a(&want)),
                    )
                    .help(format!("give it yourself: `with {name} ...`")));
                }
            };
            copied.push((name.clone(), value));
        }
        if copied.is_empty() {
            return Err(err(from, format!("there is nothing to copy from {}", a(&ty.show())))
                .help(format!("no field of it is still needed for {type_name}; remove `from`")));
        }
        Ok((code, copied))
    }

    fn unknown_name(&self, expr: &Expr, name: &str) -> Error {
        if self.services_here.contains_key(name) {
            return err(expr, format!("`{name}` is a service, so you can only use its functions"))
                .help(format!("write `in {name} ...` and the name of a function"));
        }
        if let Some(e) = self.not_the_same(expr, name) {
            return e;
        }
        if let Some((message, help)) = self.not_used_here(name) {
            return err(expr, message).help(help);
        }
        let mut known: Vec<&str> = self
            .scopes
            .iter()
            .flat_map(|s| s.keys().map(String::as_str))
            .collect();
        known.extend(self.functions.keys().map(String::as_str));
        let e = err(expr, format!("unknown name `{name}`"));
        match closest(name, known) {
            Some(s) => e.help(format!("did you mean `{s}`?")),
            None => e.help("make it first, for example `Text name = \"Ada\"`"),
        }
    }

    /// `case` is not one of the cases of `choice`.
    fn not_a_case(&self, at: &Expr, choice: &str, case: &str) -> Error {
        let cases = &self.choices[choice];
        let e = err(at, format!("`{case}` is not a case of {choice}"));
        match closest(case, cases.iter().map(String::as_str)) {
            Some(s) => e.help(format!("did you mean `{s}`?")),
            None => e.help(format!("the cases of {choice} are: {}", cases.join(", "))),
        }
    }

    /// A narrowed value (a Circle, inside `is Circle`) where its choice is
    /// wanted: wrap it back into the choice.
    fn widen(&self, code: &str, got: &Type, want: &Type) -> Option<String> {
        match (got, want) {
            (Type::Named(case, got), Type::Named(choice, want))
                if self.case_of.get(case) == Some(choice) && got == want =>
            {
                Some(format!("{choice}::{case}({code})"))
            }
            (Type::Text, hidden) if hidden.hidden() => Some(format!("{}::new(&{code})", hidden.rust())),
            (Type::Text, Type::Maybe(t)) if t.hidden() => {
                Some(format!("Some({}::new(&{code}))", t.rust()))
            }
            _ => None,
        }
    }

    /// A function of the class we are in.
    fn own_method(&self, name: &str) -> Option<Signature> {
        let class = self.class.as_ref()?;
        self.classes[class].methods.get(name).cloned()
    }

    /// Opens the scope of a `where`: the fields of each item can be used by name,
    /// and `item` is the item itself. Returns the Rust name of the item.
    fn enter_item(&mut self, item: &Type) -> String {
        self.next_item += 1;
        let v = format!("__item{}", self.next_item);
        let mut vars = HashMap::new();
        if let Type::Named(type_name, args) = item
            && let Some(fields) = self.fields_of(type_name, args)
        {
            for (fname, fty) in fields {
                let var = Var::new(fty, format!("{v}.{}", ident(&fname)));
                let key = format!("{type_name}.{fname}");
                let var = self.index.described(&key, format!("field of {type_name}"), var);
                vars.insert(fname, var);
            }
        }
        let mut var = Var::new(item.clone(), format!("(*{v})"));
        var.note = "each item of the list".into();
        vars.insert("item".to_string(), var);
        self.scopes.push(vars);
        self.closures += 1;
        v
    }

    fn leave_item(&mut self) {
        self.scopes.pop();
        self.closures -= 1;
    }

    /// A condition about each item of `item` type: the Rust closure argument and body.
    fn item_condition(&mut self, item: &Type, cond: &Expr) -> Result<(String, String), Error> {
        let v = self.enter_item(item);
        let code = self.condition(cond);
        self.leave_item();
        Ok((v, code?))
    }

    /// A list for `find`, `any`, `count of ... where`: its code and item type.
    fn list_of(&mut self, list: &Expr, what: &str) -> Result<(String, Type), Error> {
        let (code, ty) = self.place_or_value(list)?;
        match ty {
            Type::List(item) => Ok((code, *item)),
            _ => Err(err(
                list,
                format!("{what} needs a list, and this is a {}", ty.show()),
            )),
        }
    }

    fn query_list(&mut self, list: &Expr, what: &str) -> Result<(String, Type), Error> {
        if let Some(stored) = self.stored_query(list, &[]) {
            let (code, item, _) = stored?;
            Ok((code, item))
        } else {
            self.list_of(list, what)
        }
    }

    /// `find`, `first of`, `last of`: Rust code for an `Option`, and the item type.
    fn maybe(&mut self, expr: &Expr) -> Result<(String, Type), Error> {
        if let Some(found) = self.stored_maybe(expr) {
            return found;
        }
        match &expr.kind {
            ExprKind::Find(list, cond) => {
                let (lcode, item) = self.list_of(list, "`find`")?;
                let (v, c) = self.item_condition(&item, cond)?;
                Ok((format!("{lcode}.iter().find(|{v}| {c}).cloned()"), item))
            }
            ExprKind::First(list) | ExprKind::Last(list) => {
                let (lcode, item) = self.list_of(list, "this")?;
                let which = if matches!(expr.kind, ExprKind::First(_)) {
                    "first"
                } else {
                    "last"
                };
                Ok((format!("{lcode}.{which}().cloned()"), item))
            }
            _ => match self.expr(expr, None)? {
                (code, Type::Maybe(inner)) => Ok((code, *inner)),
                _ => unreachable!("only optional fields get here"),
            },
        }
    }

    /// For reading without copying: a place if possible, otherwise a value.
    fn place_or_value(&mut self, expr: &Expr) -> Result<(String, Type), Error> {
        match &expr.kind {
            ExprKind::Name(n) if self.lookup(n).is_some() => self.place(expr),
            ExprKind::Field(..) => self.place(expr).or_else(|_| self.expr(expr, None)),
            _ => self.expr(expr, None),
        }
    }

    /// A Rust path that reads `expr` without copying it: a name, or a field of
    /// one. Not for what a page keeps (a signal) or what a class keeps.
    fn borrowable(&mut self, expr: &Expr) -> Option<(String, Type)> {
        match &expr.kind {
            ExprKind::Name(n) => {
                let v = self.lookup(n)?;
                self.index.see_var(&expr.tok, n, v);
                (!v.signal && !v.table).then(|| (v.path.clone(), v.ty.clone()))
            }
            ExprKind::Field(base, field) => {
                let (path, ty) = self.borrowable(base)?;
                if matches!(&ty, Type::Named(c, _) if self.classes.contains_key(c)) {
                    return None;
                }
                let fty = self.field_type(&ty, field, expr).ok()?;
                Some((format!("{path}.{}", ident(field)), fty))
            }
            _ => None,
        }
    }

    /// Checks the inputs of a call to `key` and compiles them. A borrowed input
    /// gets a reference instead of a copy. `b` knows the types of the class the
    /// function belongs to. Gives the Rust `::<types>(inputs)` and the type of
    /// the result.
    fn arguments(
        &mut self,
        expr: &Expr,
        key: &str,
        sig: &Signature,
        args: &[Expr],
        want: Option<&Type>,
        b: Bindings,
    ) -> Result<(String, Type), Error> {
        let (types, codes, returns) = self.argument_list(expr, key, sig, args, want, b)?;
        Ok((format!("{types}({})", codes.join(", ")), returns))
    }

    /// The same, with `::<types>` and each input apart.
    fn argument_list(
        &mut self,
        expr: &Expr,
        key: &str,
        sig: &Signature,
        args: &[Expr],
        want: Option<&Type>,
        mut b: Bindings,
    ) -> Result<(String, Vec<String>, Type), Error> {
        let name = key.rsplit('.').next().unwrap_or(key);
        let Signature { params, by_ref, .. } = sig;
        if args.len() != params.len() {
            let list: Vec<String> = params
                .iter()
                .map(|(n, t)| format!("{} {n}", t.fill(&b).show()))
                .collect();
            let fix = if params.is_empty() {
                "its inputs are: none, so leave out `with ...`".to_string()
            } else {
                format!("its inputs are: {}", list.join(", "))
            };
            return Err(err(
                expr,
                format!(
                    "`{name}` needs {} input(s), but gets {}",
                    params.len(),
                    args.len()
                ),
            )
            .help(fix));
        }
        let slots: Vec<(&Expr, &Type)> = args.iter().zip(params.iter().map(|(_, t)| t)).collect();
        self.infer(expr, &sig.type_params, &slots, &sig.returns, want, &mut b)?;
        let mut codes = Vec::new();
        for ((arg, (_, ty)), borrowed) in args.iter().zip(params).zip(by_ref) {
            let code = self.expect_filled(arg, ty, &b)?;
            let ty = &ty.fill(&b);
            codes.push(if !borrowed {
                code
            } else if let Some((path, _)) = self.borrowable(arg).filter(|(_, t)| t == ty) {
                format!("&{path}")
            } else {
                format!("&{code}")
            });
        }
        self.check_call(key, name, &b, expr)?;
        let types: Vec<Type> = sig.type_params.iter().map(|p| b[p].clone()).collect();
        if !types.is_empty() {
            let is: Vec<String> = sig
                .type_params
                .iter()
                .map(|p| format!("`{p}` is {}", b[p].show()))
                .collect();
            self.index
                .see(&expr.tok, key, None, format!("{} here", is.join(" and ")));
        }
        let types = if types.is_empty() {
            String::new()
        } else {
            format!("::{}", rust_args(&types))
        };
        let returns = sig.returns.fill(&b);
        if self.architecture.is_some() {
            self.access_type(&returns, &expr.tok)?;
        }
        Ok((types, codes, returns))
    }

    /// A call that may fail: handle it with the `if it fails` block, pass the
    /// failure on in a `can fail` function, or refuse.
    fn fallible(&mut self, call: String, name: &str, at: &Expr) -> Result<String, Error> {
        if self.closures > 0 {
            return Err(err(
                at,
                format!("`{name}` can fail, so it cannot be used inside `where`"),
            )
            .help("call it on its own line first, handle a failure there, and use the result"));
        }
        if let Some(h) = &mut self.handler {
            h.used = true;
            return Ok(format!(
                "match {call} {{ Ok(__value) => __value, Err(error) => {{\n{}}} }}",
                h.code
            ));
        }
        if self.can_fail && self.together.is_some() {
            let leave = self.leave("Err(__error)");
            return Ok(format!("match {call} {{ Ok(__value) => __value, Err(__error) => {leave} }}"));
        }
        if self.can_fail {
            return Ok(format!("{call}?"));
        }
        let mark = if self.in_function.is_some() {
            "; or mark this function `can fail` to pass the failure on"
        } else {
            ""
        };
        Err(err(at, format!("`{name}` can fail, and that is not handled")).help(format!(
            "add an `if it fails` block below this line, indented, or put it in a `try` block{mark}"
        )))
    }

    /// `in book open with ...`: a function of a class, on `base`.
    fn method_call(
        &mut self,
        expr: &Expr,
        base: &str,
        (class, class_args): (&str, &[Type]),
        name: &str,
        args: &[Expr],
        want: Option<&Type>,
    ) -> Result<(String, Type), Error> {
        self.access(class, &expr.tok)?;
        let Some(sig) = self.classes[class].methods.get(name).cloned() else {
            return Err(self.class_member_error(class, name, expr));
        };
        if self.closures > 0 {
            return Err(
                err(expr, "functions of a class cannot be used inside `where`").help(format!(
                    "call `{name}` on its own line first, and use the result"
                )),
            );
        }
        let key = format!("{class}.{name}");
        self.index
            .see(&expr.tok, &key, None, format!("function of {class}"));
        let b = self.bind(class, class_args);
        let (types, mut inputs, returns) = self.argument_list(expr, &key, &sig, args, want, b)?;
        // Rust does not lend something out twice. When an input uses what the
        // function belongs to, it is worked out first.
        let root = base.split('.').next().unwrap_or(base);
        self.check_changer(expr, &key)?;
        let reads = self.readers.contains(&key);
        let mut first = String::new();
        if inputs.iter().any(|code| code.contains(&format!("{root}."))) {
            for (i, code) in inputs.iter_mut().enumerate() {
                let kept = !reads && base == "self" && code.starts_with("&self.");
                let copy = if kept { ".clone()" } else { "" };
                write!(first, "let __in{i} = {code}{copy}; ").unwrap();
                *code = format!("__in{i}");
            }
        }
        if class == server::SERVER {
            inputs.insert(0, "__request".into());
        }
        let mut call = format!("{base}.{}{types}({})", ident(name), inputs.join(", "));
        if !first.is_empty() {
            call = format!("{{ {first}{call} }}");
        }
        let code = if sig.can_fail {
            self.fallible(call, name, expr)?
        } else {
            call
        };
        Ok((code, returns))
    }

    /// A function by name: of the class we are in, or of the program.
    fn function_call(
        &mut self,
        expr: &Expr,
        name: &str,
        args: &[Expr],
        want: Option<&Type>,
    ) -> Result<(String, Type), Error> {
        if self.own_method(name).is_some() {
            let class = self.class.clone().unwrap();
            if class == server::SERVER {
                self.access(name, &expr.tok)?;
            }
            let own = self.own_args(&class);
            return self.method_call(expr, "self", (&class, &own), name, args, want);
        }
        if self.in_page
            && let Some(sig) = self.page_functions.get(name).cloned()
        {
            self.index
                .see(&expr.tok, &format!("{}.{name}", self.screen), None, String::new());
            let (given, returns) =
                self.arguments(expr, name, &sig, args, want, Bindings::new())?;
            let call = format!("page.{}{given}", ident(name));
            let code = if sig.can_fail {
                self.fallible(call, name, expr)?
            } else {
                call
            };
            return Ok((code, returns));
        }
        let Some(sig) = self.functions.get(name).cloned() else {
            let mut names: Vec<&str> = self.functions.keys().map(String::as_str).collect();
            if self.in_page {
                names.extend(self.page_functions.keys().map(String::as_str));
            }
            if let Some(c) = &self.class {
                names.extend(self.classes[c].methods.keys().map(String::as_str));
            }
            if self.server_mode && self.classes[server::SERVER].methods.contains_key(name) {
                return Err(err(expr, format!("`{name}` is a function of the server, so only answers and other functions of the server can use it"))
                    .help("put it in its own file to use it here too"));
            }
            let e = err(expr, format!("unknown function `{name}`"));
            return Err(match closest(name, names) {
                Some(s) => e.help(format!("did you mean `{s}`?")),
                None => e.help("describe it first with `function`"),
            });
        };
        self.access(name, &expr.tok)?;
        self.index.see(&expr.tok, name, None, String::new());
        let (given, returns) = self.arguments(expr, name, &sig, args, want, Bindings::new())?;
        let call = format!("{}{given}", ident(name));
        let code = if sig.can_fail {
            self.fallible(call, name, expr)?
        } else {
            call
        };
        Ok((code, returns))
    }

    fn expr(&mut self, expr: &Expr, want: Option<&Type>) -> Result<(String, Type), Error> {
        if let Some(answer) = self.stored_question(expr) {
            return answer;
        }
        match &expr.kind {
            ExprKind::Number(n) => Ok(match want {
                Some(Type::Id) => {
                    if *n < 0 {
                        return Err(err(expr, "an Id cannot be negative"));
                    }
                    (format!("{n}u64"), Type::Id)
                }
                // A whole number where a Decimal is wanted is that Decimal.
                Some(Type::Decimal) => (format!("{n}f64"), Type::Decimal),
                _ => (format!("{n}i64"), Type::Number),
            }),
            ExprKind::Decimal(d) => Ok((format!("{d:?}f64"), Type::Decimal)),
            ExprKind::Round(how, inner) => {
                let (code, ty) = self.expr(inner, None)?;
                match ty {
                    Type::Number => Ok((code, Type::Number)),
                    Type::Decimal => {
                        let method = match how {
                            Rounding::Nearest => "round",
                            Rounding::Down => "floor",
                            Rounding::Up => "ceil",
                        };
                        Ok((format!("({code}.{method}() as i64)"), Type::Number))
                    }
                    _ => Err(err(inner, format!("only a number can be rounded, and this is a {}", ty.show()))),
                }
            }
            ExprKind::Bool(b) => Ok((b.to_string(), Type::Boolean)),
            ExprKind::Text(parts) => {
                if let [TextPart::Lit(s)] = parts.as_slice() {
                    return Ok((format!("String::from({s:?})"), Type::Text));
                }
                let mut pattern = String::new();
                let mut args = Vec::new();
                for part in parts {
                    match part {
                        TextPart::Lit(s) => pattern.push_str(&s.replace('{', "{{").replace('}', "}}")),
                        TextPart::Expr(e) => {
                            let (code, ty) = self.expr(e, None)?;
                            if !self.can(&ty, Can::Print) {
                                return Err(err(e, format!("a {} cannot be put in a text as a whole", ty.show()))
                                    .help("use one of its fields, like `{name of channel}`"));
                            }
                            pattern.push_str("{}");
                            args.push(code);
                        }
                    }
                }
                Ok((format!("format!({pattern:?}, {})", args.join(", ")), Type::Text))
            }
            ExprKind::Name(n) => {
                if let Some(v) = self.lookup(n) {
                    self.index.see_var(&expr.tok, n, v);
                    if v.signal {
                        let out = (format!("{}.get()", v.path), v.ty.clone());
                        self.reads_signal = true;
                        return Ok(out);
                    }
                    if v.table {
                        // It was read for this line only.
                        return Ok((v.path.clone(), v.ty.clone()));
                    }
                    if v.owned && self.closures == 0 && self.movable.contains(n) {
                        // Its last use: hand the value over instead of copying it.
                        return Ok((v.path.clone(), v.ty.clone()));
                    }
                    return Ok((format!("{}.clone()", v.path), v.ty.clone()));
                }
                if self.own_method(n).is_some()
                    || self.functions.contains_key(n)
                    || (self.in_page && self.page_functions.contains_key(n))
                {
                    return self.function_call(expr, n, &[], want);
                }
                Err(self.unknown_name(expr, n))
            }
            ExprKind::Field(base, field) => {
                if field == "sum" && let Some(sum) = self.sum_of(expr, base) {
                    return sum;
                }
                if matches!(field.as_str(), "highest" | "lowest" | "average")
                    && let Some(aggregate) = self.aggregate_of(expr, field, base)
                {
                    return aggregate;
                }
                if let Some(call) = self.service_call(expr, base, field, &[], want) {
                    return call;
                }
                let (bcode, bty) = self.place_or_value(base)?;
                if let Type::Named(c, cargs) = &bty
                    && self.classes.contains_key(c)
                {
                    return self.method_call(expr, &bcode, (c, cargs), field, &[], want);
                }
                let (path, ty) = self.place(expr)?;
                Ok((format!("{path}.clone()"), ty))
            }
            ExprKind::Method(base, name, args) => {
                if let Some(call) = self.service_call(expr, base, name, args, want) {
                    return call;
                }
                let (bcode, bty) = self.place_or_value(base)?;
                let Type::Named(c, cargs) = &bty else {
                    return Err(err(base, format!("a {} has no functions", bty.show()))
                        .help("`in x doSomething with ...` works on a class"));
                };
                if !self.classes.contains_key(c) {
                    return Err(err(expr, format!("a {c} is data, and has no functions"))
                        .help(format!("read a field with `{name} of ...`; functions belong to a `class`")));
                }
                self.method_call(expr, &bcode, (c, cargs), name, args, want)
            }
            ExprKind::Count(list) => {
                if let Some(count) = self.counted_group(list) {
                    return Ok(count);
                }
                let (code, ty) = self.place_or_value(list)?;
                match ty {
                    Type::List(_) | Type::Text => Ok((format!("({code}.len() as i64)"), Type::Number)),
                    _ => Err(err(list, format!("`count of` needs a list or a text, and this is a {}", ty.show()))),
                }
            }
            ExprKind::NextId(list) => {
                let (lcode, item) = self.list_of(list, "`next id of`")?;
                let id = match &item {
                    Type::Named(n, args) => self.fields_of(n, args).and_then(|f| {
                        f.into_iter().find(|(n, t)| n == "id" && matches!(t, Type::Id | Type::Number))
                    }),
                    _ => None,
                };
                let Some((_, ty)) = id else {
                    return Err(err(expr, format!("{} has no `Id id`, so there is no next one", a(&item.show())))
                        .help("`next id of` works on a list of a `type` with the field `Id id`"));
                };
                Ok((format!("({lcode}.iter().map(|__x| __x.id).max().unwrap_or(0) + 1)"), ty))
            }
            ExprKind::CountWhere(list, cond) => {
                let (lcode, item) = self.list_of(list, "`count of ... where`")?;
                let (v, c) = self.item_condition(&item, cond)?;
                Ok((format!("({lcode}.iter().filter(|{v}| {c}).count() as i64)"), Type::Number))
            }
            ExprKind::Any(list, cond) | ExprKind::All(list, cond) => {
                let word = if matches!(expr.kind, ExprKind::Any(..)) { "any" } else { "all" };
                let (lcode, item) = self.list_of(list, &format!("`{word} in`"))?;
                let (v, c) = self.item_condition(&item, cond)?;
                Ok((format!("{lcode}.iter().{word}(|{v}| {c})"), Type::Boolean))
            }
            ExprKind::Query(source, steps) => self.query(source, steps),
            ExprKind::Aggregate(how, value, list) => self.aggregate_in(expr, how, value, list),
            ExprKind::Math(op, left, right) => {
                let (l, lty) = self.expr(left, None)?;
                let (r, rty) = self.expr(right, None)?;
                let sign = match op {
                    MathOp::Plus => "+",
                    MathOp::Minus => "-",
                    MathOp::Times => "*",
                    MathOp::Divide => "/",
                };
                for (side, ty) in [(left, &lty), (right, &rty)] {
                    if !ty.numeric() {
                        let e = err(side, format!("`{sign}` works on numbers, and this is {}", a(&ty.show())));
                        return Err(match ty {
                            Type::Text => e.help("to join texts, put them in one text: `\"{first} {last}\"`"),
                            Type::Param(p) => e.help(format!("`{p}` can be any type here, also one you cannot calculate with")),
                            _ => e,
                        });
                    }
                }
                // Dividing always gives a Decimal: `7 / 2` is 3.5. Mixing a
                // Number and a Decimal gives a Decimal too.
                if *op == MathOp::Divide || lty == Type::Decimal || rty == Type::Decimal {
                    let l = if lty == Type::Number { format!("({l} as f64)") } else { l };
                    let r = if rty == Type::Number { format!("({r} as f64)") } else { r };
                    return Ok((format!("({l} {sign} {r})"), Type::Decimal));
                }
                Ok((format!("({l} {sign} {r})"), Type::Number))
            }
            ExprKind::Load(url) if !self.page_mode => {
                self.ask(expr, &outside::Asked { word: "load", value: None, url }, want)
            }
            ExprKind::Send(how, value, url) => {
                let asked = outside::Asked { word: how.word(), value: value.as_deref(), url };
                self.ask(expr, &asked, want)
            }
            ExprKind::Load(_) => Err(err(expr, "`load` is only for what a page keeps")
                .help("put it at the top of the page file: `List of Channel channels = load \"/api/channels\"`")),
            ExprKind::First(_) | ExprKind::Last(_) | ExprKind::Find(..) => Err(err(expr, "this can find nothing, so it must be stored first")
                .help("put it on its own line, like `Channel found = find in ...`, with an `if nothing` block below")),
            ExprKind::Run(name, args) => self.run_action(expr, name, args, want),
            ExprKind::New(type_name, from, given) => {
                self.access(type_name, &expr.tok)?;
                let services = self.given_services.take();
                let uses = self.classes.get(type_name).is_some_and(|c| !c.uses.is_empty() || c.data);
                if uses && services.is_none() {
                    return Err(err(expr, format!("{} uses services, so Marteko makes it for you", a(type_name)))
                        .help(format!("write `uses: {type_name} {}` in the answer or class that needs it", lower_first(type_name))));
                }
                if let Some(cases) = self.choices.get(type_name) {
                    let example = cases.iter().find(|c| self.types.contains_key(*c)).unwrap_or(&cases[0]);
                    let names: Vec<&str> = cases.iter().map(String::as_str).collect();
                    return Err(err(expr, format!("{} is always one of its cases: {}", a(type_name), one_of(&names)))
                        .help(format!("make one of them, like `new {example} with ...`")));
                }
                if self.case_of.contains_key(type_name) && !self.types.contains_key(type_name) {
                    return Err(err(expr, format!("{} has no fields, so there is nothing to make", a(type_name)))
                        .help(format!("write `{type_name}` without `new`")));
                }
                let fields: Vec<(String, Type)> = if let Some(f) = self.types.get(type_name) {
                    f.clone()
                } else if let Some(c) = self.classes.get(type_name) {
                    c.fields.iter().map(|(n, t, _)| (n.clone(), t.clone())).collect()
                } else {
                    let names: Vec<&str> = self.types.keys().chain(self.classes.keys()).map(String::as_str).collect();
                    let e = err(expr, format!("unknown type `{type_name}`"));
                    return Err(match closest(type_name, names) {
                        Some(s) => e.help(format!("did you mean `{s}`?")),
                        None => e.help("describe it first with `type` or `class`"),
                    });
                };
                let what = if self.classes.contains_key(type_name) { "input" } else { "field" };
                let mut slots = Vec::new();
                for (fname, ftok, value) in given {
                    let Some((_, fty)) = fields.iter().find(|(n, _)| n == fname) else {
                        let names: Vec<&str> = fields.iter().map(|(n, _)| n.as_str()).collect();
                        let e = tok_err(ftok, format!("a {type_name} has no {what} `{fname}`"));
                        return Err(match closest(fname, names.iter().copied()) {
                            Some(s) => e.help(format!("did you mean `{s}`?")),
                            None => e.help(format!("its {what}s are: {}", names.join(", "))),
                        });
                    };
                    self.see_field(ftok, type_name, fname, fty);
                    if given.iter().filter(|(n, _, _)| n == fname).count() > 1 {
                        return Err(tok_err(ftok, format!("`{fname}` is given twice")));
                    }
                    slots.push((value, fty));
                }
                let copied = match from {
                    Some(from) => Some(self.copied_fields(type_name, &fields, from, given)?),
                    None => None,
                };
                let there = |name: &str| {
                    given.iter().any(|(g, _, _)| g == name)
                        || copied.iter().any(|(_, c)| c.iter().any(|(n, _)| n == name))
                };
                // The database fills it in.
                let no_id = !there("id") && self.is_stored(type_name);
                let missing: Vec<&str> = fields.iter().filter(|(n, t)| !matches!(t, Type::Maybe(_)) && !there(n) && !(no_id && n == "id")).map(|(n, _)| n.as_str()).collect();
                if !missing.is_empty() {
                    return Err(err(expr, format!("a new {type_name} needs a value for: {}", missing.join(", ")))
                        .help(format!("add them after `with`, like `{} ...`", missing[0])));
                }
                // What it is: a case is always a value of its choice.
                let choice = self.case_of.get(type_name).cloned();
                let params = self.params_of(type_name).to_vec();
                let made = Type::Named(choice.clone().unwrap_or_else(|| type_name.clone()), self.own_args(type_name));
                let mut b = Bindings::new();
                self.infer(expr, &params, &slots, &made, want, &mut b)?;
                let mut parts = Vec::new();
                for ((fname, _, _), (value, fty)) in given.iter().zip(&slots) {
                    let code = self.expect_filled(value, fty, &b)?;
                    parts.push(format!("{}: {code}", ident(fname)));
                }
                for (n, t) in &fields {
                    if matches!(t, Type::Maybe(_)) && !there(n) {
                        parts.push(format!("{}: None", ident(n)));
                    }
                }
                if no_id {
                    parts.push("id: 0".into());
                }
                for (name, code) in copied.iter().flat_map(|(_, fields)| fields) {
                    parts.push(format!("{}: {code}", ident(name)));
                }
                for (name, code) in services.unwrap_or_default() {
                    parts.push(format!("{}: {code}", ident(&name)));
                }
                let made = made.fill(&b);
                let Type::Named(_, args) = &made else { unreachable!() };
                let turbo = if args.is_empty() { String::new() } else { format!("::{}", rust_args(args)) };
                let code = match choice {
                    Some(choice) => format!("{choice}{turbo}::{type_name}({type_name} {{ {} }})", parts.join(", ")),
                    None => format!("{type_name}{turbo} {{ {} }}", parts.join(", ")),
                };
                let code = match copied {
                    Some((from, _)) => format!("{{ let __from = &{from}; {code} }}"),
                    None => code,
                };
                Ok((code, made))
            }
            ExprKind::Case(name) => {
                self.access(name, &expr.tok)?;
                if let Some(choice) = self.case_of.get(name) {
                    if let Some(fields) = self.types.get(name) {
                        let list: Vec<String> = fields.iter().map(|(n, _)| format!("{n} ...")).collect();
                        return Err(err(expr, format!("{} needs values for its fields", a(name)))
                            .help(format!("write `new {name} with {}`", list.join(", "))));
                    }
                    let choice = choice.clone();
                    let params = self.params_of(name).to_vec();
                    let made = Type::Named(choice.clone(), self.own_args(name));
                    let mut b = Bindings::new();
                    self.infer(expr, &params, &[], &made, want, &mut b)?;
                    let made = made.fill(&b);
                    let Type::Named(_, args) = &made else { unreachable!() };
                    let turbo = if args.is_empty() { String::new() } else { format!("::{}", rust_args(args)) };
                    return Ok((format!("{choice}{turbo}::{name}"), made));
                }
                if self.types.contains_key(name) || self.classes.contains_key(name) || self.choices.contains_key(name) || BUILT_IN_TYPES.contains(&name.as_str()) {
                    return Err(err(expr, format!("`{name}` is a type, not a value"))
                        .help(format!("make one with `new {name} with ...`, or use a name that holds one")));
                }
                let plain: Vec<&str> = self.case_of.keys().filter(|c| !self.types.contains_key(*c)).map(String::as_str).collect();
                let e = err(expr, format!("unknown case `{name}`"));
                Err(match closest(name, plain) {
                    Some(s) => e.help(format!("did you mean `{s}`?")),
                    None => e.help("names start with a lowercase letter; a capital letter is for types and the cases of a `choice`"),
                })
            }
            ExprKind::IsCase(value, case, negated) => {
                self.access(case, &expr.tok)?;
                let (code, ty) = self.place_or_value(value)?;
                let not = if *negated { "!" } else { "" };
                match &ty {
                    Type::Named(n, _) if self.case_of.contains_key(n) => Err(err(value, format!("this is known to be {} here already", a(n)))
                        .help("you are inside `is` below `check`; remove this question")),
                    Type::Named(n, _) if self.choices.contains_key(n) => {
                        if self.case_of.get(case) != Some(n) {
                            return Err(self.not_a_case(expr, n, case));
                        }
                        let pattern = self.case_pattern(case, "_");
                        Ok((format!("{not}matches!({code}, {pattern})"), Type::Boolean))
                    }
                    _ => Err(err(value, format!("`is a` asks which case of a choice something is, and this is a {}", ty.show()))
                        .help("compare it with `is` instead")),
                }
            }
            ExprKind::EmptyList => match want {
                Some(t @ Type::List(item)) => Ok((format!("Vec::<{}>::new()", item.rust()), t.clone())),
                _ => Err(err(expr, "Marteko cannot tell what kind of list this is").help("store it first: `List of Text names = empty list`")),
            },
            ExprKind::List(items) => {
                let Some(Type::List(item_ty)) = want else {
                    return Err(err(expr, "Marteko cannot tell what kind of list this is").help("store it first: `List of Text names = list \"a\", \"b\"`"));
                };
                let item_ty = (**item_ty).clone();
                let mut codes = Vec::new();
                for item in items {
                    codes.push(self.expect(item, &item_ty)?);
                }
                Ok((format!("vec![{}]", codes.join(", ")), Type::List(Box::new(item_ty))))
            }
            ExprKind::Call(name, args) => self.function_call(expr, name, args, want),
            ExprKind::Compare(op, left, right) => self.compare(*op, left, right),
            ExprKind::IsEmpty(value, negated) => {
                let (code, ty) = self.place_or_value(value)?;
                if !matches!(ty, Type::Text | Type::List(_)) {
                    return Err(err(value, format!("only a text or a list can be empty, and this is a {}", ty.show())));
                }
                let not = if *negated { "!" } else { "" };
                Ok((format!("{not}{code}.is_empty()"), Type::Boolean))
            }
            ExprKind::HasNoItems(value) => {
                let (code, ty) = self.place_or_value(value)?;
                if !matches!(ty, Type::List(_)) {
                    return Err(err(value, format!("`has no items` is for lists, and this is a {}", ty.show())).help("for a text, write `is empty`"));
                }
                Ok((format!("{code}.is_empty()"), Type::Boolean))
            }
            ExprKind::And(a, b) | ExprKind::Or(a, b) => {
                let ca = self.condition(a)?;
                let cb = self.condition(b)?;
                let op = if matches!(expr.kind, ExprKind::And(..)) { "&&" } else { "||" };
                Ok((format!("({ca} {op} {cb})"), Type::Boolean))
            }
            ExprKind::Not(inner) => {
                let c = self.condition(inner)?;
                Ok((format!("!({c})"), Type::Boolean))
            }
        }
    }

    /// A query block: start from a list, then each step changes it.
    fn query(&mut self, source: &Expr, steps: &[Step]) -> Result<(String, Type), Error> {
        if steps.iter().any(|step| matches!(step.kind, StepKind::Alias(..) | StepKind::Match { .. })) {
            return self.join_query(source, steps);
        }
        let stored = match self.stored_query(source, steps) {
            Some(query) => Some(query?),
            None => None,
        };
        if let Some((code, item, [])) = stored {
            return Ok((code, Type::List(Box::new(item))));
        }
        let in_database = stored.is_some();
        let (src, mut item, mut steps) = match stored {
            Some(query) => query,
            None => {
                let (src, item) = self.list_of(source, "`from`")?;
                (src, item, steps)
            }
        };
        // The query works with references to the items, and only copies
        // what is left at the end (or what `select` makes). Numbers are as
        // cheap to copy as a reference, and sort faster as themselves.
        let small = matches!(item, Type::Number | Type::Id | Type::Boolean);
        // The source list is not used after the query: take it over and
        // filter it in place, like Rust's `into_iter().filter().collect()`.
        let moved = match &source.kind {
            ExprKind::Name(n) => {
                self.closures == 0
                    && self.movable.contains(n)
                    && self.lookup(n).is_some_and(|v| v.owned && !v.signal)
            }
            _ => false,
        } || in_database;
        let mut refs = !small && !moved;
        // A first `where` filters while collecting: one pass instead of two.
        let mut filter = String::new();
        if let Some(Step {
            kind: StepKind::Where(cond),
            ..
        }) = steps.first()
        {
            let (v, c) = self.item_condition(&item, cond)?;
            filter = format!(".filter(|{v}| {c})");
            steps = &steps[1..];
        }
        let mut code = if moved {
            format!(
                "{{\n    let __src = {src};\n    let mut __q: Vec<{}> = __src.into_iter(){filter}.collect();\n",
                item.rust()
            )
        } else if small {
            format!(
                "{{\n    let __src = &{src};\n    let mut __q: Vec<{}> = __src.iter(){filter}.copied().collect();\n",
                item.rust()
            )
        } else {
            format!(
                "{{\n    let __src = &{src};\n    let mut __q: Vec<&{}> = __src.iter(){filter}.collect();\n",
                item.rust()
            )
        };
        for step in steps {
            match &step.kind {
                StepKind::Where(cond) => {
                    let (v, c) = self.item_condition(&item, cond)?;
                    writeln!(code, "    __q.retain(|{v}| {c});").unwrap();
                }
                StepKind::Alias(..) | StepKind::Match { .. } => unreachable!("joins are compiled separately"),
                StepKind::Sort(key, order) => {
                    // A field or the item itself is compared in place; anything
                    // else is worked out once per item.
                    let va = self.enter_item(&item);
                    let in_place_a = self.borrowable(key);
                    let computed = self.expr(key, None);
                    self.leave_item();
                    let vb = self.enter_item(&item);
                    let in_place_b = self.borrowable(key);
                    let computed_b = self.expr(key, None);
                    self.leave_item();
                    let (k, kty) = computed?;
                    let family = match kty {
                        Type::Number | Type::Id | Type::Decimal => "number",
                        Type::Text => "text",
                        Type::Param(_) if self.can(&kty, Can::Sort) => "any",
                        _ => {
                            return Err(err(key, format!("a {} cannot be sorted", kty.show()))
                                .help("sort by a number, an Id or a text, like `sort by name`"));
                        }
                    };
                    let mut descending = false;
                    if let Some((o, otok)) = order {
                        let for_text = matches!(o.words(), "a to z" | "z to a");
                        if family == "any" && for_text {
                            return Err(Error::new(
                                otok.line,
                                otok.col,
                                o.words().len(),
                                format!("`{}` is not always a text, so it cannot be sorted `{}`", kty.show(), o.words()),
                            )
                            .help("leave it out: `sort by` goes from low to high, and from a to z"));
                        }
                        if family == "any" {
                            // `highest first` says it is a number.
                            self.can(&kty, Can::Compare);
                        }
                        let fits = if family == "text" {
                            matches!(o.words(), "a to z" | "z to a")
                        } else {
                            !matches!(o.words(), "a to z" | "z to a")
                        };
                        if !fits {
                            let fix = if family == "text" {
                                "for a text, write `a to z` or `z to a`"
                            } else {
                                "for a number, write `lowest first`, `highest first`, `oldest first` or `newest first`"
                            };
                            return Err(Error::new(
                                otok.line,
                                otok.col,
                                o.words().len(),
                                format!("a {} cannot be sorted `{}`", kty.show(), o.words()),
                            )
                            .help(fix));
                        }
                        descending = o.descending();
                    }
                    // Equal numbers cannot be told apart, so sorting numbers by
                    // themselves may use the faster unstable sort.
                    let by_itself = matches!(&key.kind, ExprKind::Name(n) if n == "item")
                        && matches!(item, Type::Number | Type::Id | Type::Boolean);
                    let sort = if by_itself {
                        "sort_unstable_by"
                    } else {
                        "sort_by"
                    };
                    if matches!(kty, Type::Decimal | Type::Param(_)) {
                        // Decimals have a total order through `total_cmp`.
                        let cmp = if kty == Type::Decimal { "total_cmp" } else { "__order" };
                        let (pa, pb) = match (in_place_a, in_place_b) {
                            (Some((pa, _)), Some((pb, _))) => (pa, pb),
                            _ => (k.clone(), computed_b?.0),
                        };
                        let (first, second) = if descending { (pb, pa) } else { (pa, pb) };
                        writeln!(
                            code,
                            "    __q.sort_by(|{va}, {vb}| {first}.{cmp}(&{second}));"
                        )
                        .unwrap();
                        continue;
                    }
                    match (in_place_a, in_place_b) {
                        (Some((pa, _)), Some((pb, _))) => {
                            let (first, second) = if descending { (pb, pa) } else { (pa, pb) };
                            writeln!(code, "    __q.{sort}(|{va}, {vb}| {first}.cmp(&{second}));")
                                .unwrap();
                        }
                        _ if descending => {
                            writeln!(
                                code,
                                "    __q.sort_by_cached_key(|{va}| std::cmp::Reverse({k}));"
                            )
                            .unwrap();
                        }
                        _ => {
                            writeln!(code, "    __q.sort_by_cached_key(|{va}| {k});").unwrap();
                        }
                    }
                }
                StepKind::Take(n) | StepKind::Skip(n) => {
                    let n = self.expect(n, &Type::Number)?;
                    if matches!(step.kind, StepKind::Take(_)) {
                        writeln!(code, "    __q.truncate(({n}).max(0) as usize);").unwrap();
                    } else {
                        writeln!(
                            code,
                            "    __q.drain(..(({n}).max(0) as usize).min(__q.len()));"
                        )
                        .unwrap();
                    }
                }
                StepKind::Select(e) => {
                    let v = self.enter_item(&item);
                    let result = self.expr(e, None);
                    self.leave_item();
                    let (c, ty) = result?;
                    if ty == Type::Nothing {
                        return Err(err(e, "this gives nothing to select"));
                    }
                    writeln!(
                        code,
                        "    let mut __q: Vec<{}> = __q.iter().map(|{v}| {c}).collect();",
                        ty.rust()
                    )
                    .unwrap();
                    item = ty;
                    refs = false;
                }
                StepKind::Group(by, select) => {
                    let (groups, ty) = self.group_step(&item, refs, by, select)?;
                    code.push_str(&groups);
                    item = ty;
                    refs = false;
                }
                StepKind::Distinct => {
                    let amp = if refs { "&" } else { "" };
                    writeln!(
                        code,
                        "    let mut __seen: Vec<{amp}{}> = Vec::new();",
                        item.rust()
                    )
                    .unwrap();
                    code.push_str("    __q.retain(|__x| if __seen.contains(__x) { false } else { __seen.push(__x.clone()); true });\n");
                }
            }
        }
        if refs {
            writeln!(
                code,
                "    __q.into_iter().cloned().collect::<Vec<{}>>()",
                item.rust()
            )
            .unwrap();
        } else {
            code.push_str("    __q\n");
        }
        code.push('}');
        Ok((code, Type::List(Box::new(item))))
    }

    /// A text as a `&str`, without copying it: a literal stays a literal, a
    /// name or field is borrowed.
    fn text_view(&mut self, expr: &Expr, code: &str) -> String {
        if let ExprKind::Text(parts) = &expr.kind
            && let [TextPart::Lit(s)] = parts.as_slice()
        {
            return format!("{s:?}");
        }
        match self.borrowable(expr) {
            Some((path, Type::Text)) => format!("{path}.as_str()"),
            _ => format!("({code}).as_str()"),
        }
    }

    fn compare(&mut self, op: Cmp, left: &Expr, right: &Expr) -> Result<(String, Type), Error> {
        if op == Cmp::Contains
            && let Some(answer) = self.stored_contains(left, right)
        {
            return answer;
        }
        let (lcode, lty) = self.expr(left, None)?;
        if let Type::Maybe(inner) = &lty {
            return Err(err(
                left,
                "this is optional, so it can be missing, and then there is nothing to compare",
            )
            .help(format!(
                "store it first, with an `if nothing` block below: `{} value = ...`",
                inner.show()
            )));
        }
        match op {
            Cmp::Contains => {
                return match &lty {
                    Type::Text => {
                        let r = self.expect(right, &Type::Text)?;
                        let l = self.text_view(left, &lcode);
                        let r = self.text_view(right, &r);
                        Ok((format!("{l}.contains({r})"), Type::Boolean))
                    }
                    Type::List(item) => {
                        let item = (**item).clone();
                        let r = self.expect(right, &item)?;
                        let (list, _) = self.place_or_value(left)?;
                        Ok((format!("{list}.contains(&{r})"), Type::Boolean))
                    }
                    _ => Err(err(
                        left,
                        format!(
                            "`contains` is for texts and lists, and this is a {}",
                            lty.show()
                        ),
                    )),
                };
            }
            Cmp::StartsWith | Cmp::EndsWith => {
                if lty != Type::Text {
                    return Err(err(
                        left,
                        format!(
                            "only a text starts or ends with something, and this is a {}",
                            lty.show()
                        ),
                    ));
                }
                let r = self.expect(right, &Type::Text)?;
                let l = self.text_view(left, &lcode);
                let r = self.text_view(right, &r);
                let method = if op == Cmp::StartsWith {
                    "starts_with"
                } else {
                    "ends_with"
                };
                return Ok((format!("{l}.{method}({r})"), Type::Boolean));
            }
            _ => {}
        }
        // Compare like with like; a plain number on the right follows the left side (Id or Number).
        let (mut rcode, rty) = self.expr(right, Some(&lty))?;
        if lty.hidden() || rty.hidden() {
            let name = if lty.hidden() { lty.show() } else { rty.show() };
            let help = format!("compare a {name} with the Text that someone sent");
            let (hidden, text, code) = match (&lty, &rty) {
                (l, Type::Text) if l.hidden() => (left, right, (lcode, rcode)),
                (Type::Text, _) => (right, left, (rcode, lcode)),
                (l, r) if l == r => {
                    return Err(err(right, format!("two {name}s cannot be compared, because nobody can read them"))
                        .help(help));
                }
                _ => {
                    return Err(err(right, format!("{} cannot be compared with {}", a(&lty.show()), a(&rty.show())))
                        .help(help));
                }
            };
            let not = match op {
                Cmp::Is => "",
                Cmp::IsNot => "!",
                _ => return Err(err(left, format!("you can only ask whether a {name} `is` a text, or `is not`"))),
            };
            let given = self.text_view(text, &code.1);
            let hidden = self.borrowable(hidden).map_or(code.0, |(path, _)| path);
            return Ok((format!("{not}({hidden}).fits({given})"), Type::Boolean));
        }
        // A Number and a Decimal compare as Decimals.
        let mut lcode = lcode;
        let mut lty = lty;
        if lty.numeric() && rty.numeric() && lty != rty {
            if lty == Type::Number {
                lcode = format!("({lcode} as f64)");
            } else {
                rcode = format!("({rcode} as f64)");
            }
            lty = Type::Decimal;
        }
        let rty = if rty.numeric() && lty == Type::Decimal {
            Type::Decimal
        } else {
            rty
        };
        if lty != rty {
            return Err(err(
                right,
                format!("a {} cannot be compared with a {}", lty.show(), rty.show()),
            ));
        }
        let symbol = match op {
            Cmp::Is => "==",
            Cmp::IsNot => "!=",
            Cmp::MoreThan => ">",
            Cmp::LessThan => "<",
            Cmp::AtLeast => ">=",
            Cmp::AtMost => "<=",
            _ => unreachable!(),
        };
        if !matches!(op, Cmp::Is | Cmp::IsNot) && !self.can(&lty, Can::Compare) {
            return Err(err(
                left,
                format!(
                    "only numbers can be more or less, and this is a {}",
                    lty.show()
                ),
            ));
        }
        if lty == Type::Text {
            // Compare texts where they are, without copying them.
            let l = self.text_view(left, &lcode);
            let r = self.text_view(right, &rcode);
            return Ok((format!("({l} {symbol} {r})"), Type::Boolean));
        }
        Ok((format!("({lcode} {symbol} {rcode})"), Type::Boolean))
    }
}

/// Does this block always leave (with `return`, `stop` or `fail`)?
fn diverges(stmts: &[Stmt]) -> bool {
    match stmts.last() {
        Some(Stmt::Return { .. }) | Some(Stmt::Stop { .. }) | Some(Stmt::Fail { .. }) => true,
        Some(Stmt::If {
            branches,
            otherwise: Some(other),
            ..
        }) => branches.iter().all(|(_, b)| diverges(b)) && diverges(other),
        // The compiler makes sure a `check` handles every case.
        Some(Stmt::Check {
            branches,
            otherwise,
            ..
        }) => {
            branches.iter().all(|b| diverges(&b.body))
                && otherwise.as_ref().is_none_or(|(_, b)| diverges(b))
        }
        _ => false,
    }
}
