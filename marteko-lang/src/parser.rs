//! The parser: turns lines of tokens into a tree (the AST) that describes
//! the program. Indentation decides which lines belong to which block.

use crate::error::{Error, closest};
use crate::lexer::{Example, Line, StrPart, Tok, Token};
pub(crate) use apis::{api_class, mark_apis};
pub use apis::{ApiDef, PATIENCE, Sending};
pub use checks::{Rule, RuleKind, TestDef, TestStep, Unit};
pub use databases::DatabaseDef;
pub(crate) use databases::mark_stored;
pub use fakes::{Fake, FakeAnswer, HowRan, Ran};
pub use settings::{BackupDef, DatabaseKind, FILE, LOCAL_FILE, LocalSetting, PlaceDef, SettingValue, SettingsDef, SettingsFile, is_settings};
pub(crate) use settings::{mark_settings, parse as parse_settings, value_text};

mod apis;
mod changes;
mod checks;
mod databases;
mod fakes;
mod settings;
pub mod words;

// ----------------------------------------------------------------------
// The tree
// ----------------------------------------------------------------------

/// What stands before a name in a type.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TypeLink {
    Start,
    Of,
    And,
}

/// A type as it is written: `Text`, `List of Channel`, `Pair of Text and Number`.
/// Only the compiler knows how many types `Pair` takes, so it decides what
/// each `and` belongs to; the parser keeps the names in a row.
#[derive(Clone, Debug)]
pub struct TypeExpr {
    pub words: Vec<(TypeLink, String, Token)>,
}

impl TypeExpr {
    pub fn token(&self) -> &Token {
        &self.words[0].2
    }

    /// The type as text, as it was written.
    pub fn show(&self) -> String {
        self.words
            .iter()
            .map(|(link, name, _)| match link {
                TypeLink::Start => name.clone(),
                TypeLink::Of => format!(" of {name}"),
                TypeLink::And => format!(" and {name}"),
            })
            .collect()
    }
}

/// The names after `of` in `type Pair of Left and Right`: each one stands for
/// any type.
pub type TypeParams = Vec<(String, Token)>;

#[derive(Clone, Debug)]
pub struct Field {
    pub ty: TypeExpr,
    pub name: String,
    pub tok: Token,
    /// `optional Message message`: the field can be missing (only in a `type`).
    pub optional: bool,
    /// The comment above a field of a `type`.
    pub comment: String,
    /// What it must be like when it comes in (only in a `type`).
    pub rules: Vec<Rule>,
}

/// `listen to "/api/events" with ServerEvent event`, and what to do with each event.
#[derive(Clone, Debug)]
pub struct Listen {
    pub url: Expr,
    pub ty: TypeExpr,
    pub name: String,
    pub name_tok: Token,
    pub body: Vec<Stmt>,
    pub tok: Token,
}

#[derive(Clone, Debug)]
pub struct TypeDef {
    pub name: String,
    pub tok: Token,
    pub type_params: TypeParams,
    pub fields: Vec<Field>,
    pub comment: String,
}

/// A part of the address of an answer.
#[derive(Clone, Debug)]
pub enum PathPart {
    Text(String),
    /// `{channel}`: an input.
    Input(String, Token),
}

/// What an answer is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnswerKind {
    Load,
    Post,
    /// Stays open, and sends something every time there is news.
    Listen,
}

/// `when announced MessageSent news`: what to do with news.
#[derive(Clone, Debug)]
pub struct Listener {
    pub event: String,
    pub tok: Token,
    /// The block as a function; the news is its last input.
    pub function: Function,
}

/// `every 5 minutes` or `every day at 03:00`, with a block.
#[derive(Clone, Debug)]
pub struct Every {
    pub when: EveryWhen,
    /// The line as it was written, for messages.
    pub shown: String,
    pub function: Function,
}

#[derive(Clone, Copy, Debug)]
pub enum EveryWhen {
    /// After this many seconds.
    Seconds(i64),
    /// At this second of the day.
    At(i64),
}

impl EveryWhen {
    /// As `When` of `marteko-server`.
    pub(crate) fn rust(self) -> String {
        match self {
            EveryWhen::Seconds(n) => format!("Every({n})"),
            EveryWhen::At(n) => format!("At({n})"),
        }
    }
}

/// `before every action` or `after every action`.
#[derive(Clone, Debug)]
pub struct Hook {
    pub before: bool,
    /// The block as a function; its input is the name of the action.
    pub function: Function,
}

/// `answer load "/api/channels"`, `answer post "..."` or `answer listen "..."`.
#[derive(Clone, Debug)]
pub struct Answer {
    pub kind: AnswerKind,
    pub path: Vec<PathPart>,
    /// The address.
    pub tok: Token,
    pub comment: String,
    /// Its inputs, what it returns and its block, as a function with a name
    /// that Marteko makes up.
    pub function: Function,
    /// The `when announced` blocks of `answer listen`.
    pub live: Vec<Listener>,
}

/// One case of a `choice`: a name, and its fields (maybe none).
#[derive(Clone, Debug)]
pub struct Case {
    pub name: String,
    pub tok: Token,
    pub fields: Vec<Field>,
}

/// `choice Shape` with its cases: a value is exactly one of them.
#[derive(Clone, Debug)]
pub struct ChoiceDef {
    pub name: String,
    pub tok: Token,
    pub type_params: TypeParams,
    pub cases: Vec<Case>,
}

/// One `is Circle` (or `is Square or Dot`) line below `check`, with its block.
#[derive(Clone, Debug)]
pub struct CheckBranch {
    pub cases: Vec<(String, Token)>,
    pub body: Vec<Stmt>,
}

#[derive(Clone, Debug)]
pub struct Function {
    pub name: String,
    pub tok: Token,
    pub type_params: TypeParams,
    pub params: Vec<Field>,
    pub returns: Option<TypeExpr>,
    /// Marked `can fail`: callers must handle a failure.
    pub can_fail: bool,
    /// `uses: MessageStore store`: the services of an answer.
    pub uses: Vec<Field>,
    /// `uses: ChatData`: the database.
    pub data: Vec<(String, Token)>,
    /// `uses: Mail mail`: the settings.
    pub settings: Vec<Field>,
    /// `sends: Message`: what `answer listen` sends.
    pub sends: Option<TypeExpr>,
    /// `needs: User user`: only for an answer. `user` is also the last of `params`.
    pub needs: Option<Needs>,
    /// `at most: 5 per minute`: only for an answer too.
    pub at_most: Option<AtMost>,
    /// Empty in a contract.
    pub body: Vec<Stmt>,
}

/// `at most: 5 per minute`: how often one visitor may use an answer.
#[derive(Clone, Debug)]
pub struct AtMost {
    pub count: i64,
    /// "Minute"
    pub per: &'static str,
}

/// `needs: User user where admin`: who may use an answer.
#[derive(Clone, Debug)]
pub struct Needs {
    pub name: String,
    /// The type.
    pub tok: Token,
    pub cond: Option<Expr>,
}

/// `contract Name`, and the first lines of its functions: what a class must be
/// able to do.
#[derive(Clone, Debug)]
pub struct ContractDef {
    pub name: String,
    pub tok: Token,
    pub functions: Vec<Function>,
}

/// How long a service lives.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Life {
    Everyone,
    Request,
    EveryTime,
}

impl Life {
    const ALL: [Life; 3] = [Life::Everyone, Life::Request, Life::EveryTime];

    /// How it is written in the server file.
    pub fn words(self) -> &'static str {
        match self {
            Life::Everyone => "one for everyone",
            Life::Request => "one per request",
            Life::EveryTime => "new every time",
        }
    }
}

/// `one for everyone: MemoryStore as MessageStore with messages empty list`
#[derive(Clone, Debug)]
pub struct ServiceDef {
    pub life: Life,
    pub class: String,
    /// The class.
    pub tok: Token,
    pub contract: Option<(String, Token)>,
    /// `new MemoryStore with messages empty list`
    pub make: Expr,
}

impl ServiceDef {
    /// What `uses:` calls it: its contract, or else its class.
    pub fn key(&self) -> &str {
        self.contract.as_ref().map_or(&self.class, |(name, _)| name)
    }
}

/// One name after `keep:`.
#[derive(Clone, Debug)]
pub struct Keep {
    pub name: String,
    pub tok: Token,
    pub readonly: bool,
}

/// `class Name` with `acts as:`, `uses:`, `input:`, `keep:` and its functions.
#[derive(Clone, Debug)]
pub struct ClassDef {
    pub name: String,
    pub tok: Token,
    pub type_params: TypeParams,
    /// `acts as: MessageStore`
    pub acts_as: Vec<(String, Token)>,
    /// `uses: MessageStore store`
    pub uses: Vec<Field>,
    /// `uses: ChatData`: the database.
    pub data: Vec<(String, Token)>,
    /// `uses: Mail mail`: the settings.
    pub settings: Vec<Field>,
    pub inputs: Vec<Field>,
    pub keep: Vec<Keep>,
    pub methods: Vec<Function>,
}

#[derive(Clone, Debug, Default)]
pub struct Program {
    pub(crate) architecture: Option<crate::architecture::Architecture>,
    pub types: Vec<TypeDef>,
    pub choices: Vec<ChoiceDef>,
    pub classes: Vec<ClassDef>,
    pub functions: Vec<Function>,
    /// Code outside any function: the program itself, or the values a page keeps.
    pub main: Vec<Stmt>,
    /// `page Name`: this file is a page in the browser.
    pub page: Option<(String, Token)>,
    /// `page Lists at "/docs/lists"`: its address.
    pub address: Option<(String, Token)>,
    /// `about "How lists work"`: for search engines.
    pub about: Option<(String, Token)>,
    /// `part Menu with Text title`: something that pages can use.
    pub part: Option<(String, Token)>,
    pub screen_inputs: Vec<Field>,
    /// Events a part can send to the view that uses it.
    pub part_events: Vec<Field>,
    /// `show` and what is on the screen.
    pub show: Option<(Token, Vec<ViewNode>)>,
    /// `listen to` blocks: live events from a server.
    pub listens: Vec<Listen>,
    /// `server Name`: this file is a server.
    pub server: Option<(String, Token)>,
    pub server_comment: String,
    pub answers: Vec<Answer>,
    /// Who gives which service, and how long it lives.
    pub services: Vec<ServiceDef>,
    pub contracts: Vec<ContractDef>,
    /// Every `api`. Its functions are in `contracts` and `classes` too.
    pub apis: Vec<ApiDef>,
    /// The names of the types that are an `event`.
    pub events: Vec<(String, Token)>,
    pub databases: Vec<DatabaseDef>,
    /// `action SendMessage`, as a function called `__action_SendMessage`.
    pub actions: Vec<Function>,
    pub listeners: Vec<Listener>,
    pub hooks: Vec<Hook>,
    pub every: Vec<Every>,
    pub tests: Vec<TestDef>,
    /// This file is `app.settings`.
    pub settings: Option<SettingsFile>,
    /// This file is `app.local.settings`.
    pub local_settings: Vec<LocalSetting>,
}

impl Program {
    /// The page or the part that this file is.
    pub fn screen(&self) -> Option<&(String, Token)> {
        self.page.as_ref().or(self.part.as_ref())
    }

    /// Everything that can have `uses:`, except the classes.
    fn blocks_mut(&mut self) -> impl Iterator<Item = &mut Function> {
        let answers = self.answers.iter_mut().flat_map(|a| {
            std::iter::once(&mut a.function).chain(a.live.iter_mut().map(|l| &mut l.function))
        });
        answers
            .chain(&mut self.actions)
            .chain(self.listeners.iter_mut().map(|l| &mut l.function))
            .chain(self.hooks.iter_mut().map(|h| &mut h.function))
            .chain(self.every.iter_mut().map(|e| &mut e.function))
            .chain(self.tests.iter_mut().map(|t| &mut t.function))
    }
}

/// The value of `with name value` on an element.
#[derive(Clone, Debug)]
pub enum PropValue {
    Expr(Expr),
    /// `with style primary`: a word, not a value.
    Word(String, Token),
}

#[derive(Clone, Debug)]
pub struct Prop {
    pub name: String,
    pub tok: Token,
    pub value: PropValue,
    /// `with class "active" when id of channel is selected`
    pub when: Option<Expr>,
}

/// One line inside `show`.
#[derive(Clone, Debug)]
pub enum ViewNode {
    /// `heading "Hi" with class "big"`, with what is indented below it.
    Element {
        tag: String,
        tok: Token,
        content: Option<Expr>,
        props: Vec<Prop>,
        children: Vec<ViewNode>,
        /// `link "Next" to Queries`: the page that it goes to.
        to: Option<(String, Token)>,
    },
    /// `use Menu with title "Docs"`
    Use {
        part: String,
        tok: Token,
        given: Vec<(String, Token, Expr)>,
        handlers: Vec<PartHandler>,
    },
    /// `code`, with an example below it.
    Code {
        tok: Token,
        example: Example,
        /// `with file "shop.mko"`
        file: Option<(String, Token)>,
    },
    Chart {
        bar: bool,
        list: Expr,
        across: (String, Token),
        series: Vec<(Expr, (String, Token))>,
    },
    OpenUi {
        source: Expr,
        parts: Vec<(String, Token)>,
    },
    ForEach {
        ty: TypeExpr,
        name: String,
        name_tok: Token,
        list: Expr,
        body: Vec<ViewNode>,
        tok: Token,
    },
    If {
        branches: Vec<(Expr, Vec<ViewNode>)>,
        otherwise: Option<Vec<ViewNode>>,
        tok: Token,
    },
    /// `when clicked` with statements below.
    When {
        event: String,
        tok: Token,
        body: Vec<Stmt>,
    },
    /// `disabled when draft is empty`
    Disabled { cond: Expr, tok: Token },
}

#[derive(Clone, Debug)]
pub struct PartHandler {
    pub event: String,
    pub tok: Token,
    pub value: Field,
    pub body: Vec<Stmt>,
}

/// A block that handles something that went wrong: `if nothing` or `if it fails`.
pub type Handler = (Token, Vec<Stmt>);

#[derive(Clone, Debug)]
pub enum Stmt {
    Let {
        ty: TypeExpr,
        name: String,
        tok: Token,
        value: Expr,
        nothing: Option<Handler>,
        fails: Option<Handler>,
    },
    Set {
        target: Expr,
        value: Expr,
        tok: Token,
    },
    Add {
        items: Vec<Expr>,
        list: Expr,
        /// The list is in a database.
        stored: bool,
        tok: Token,
    },
    Remove {
        item: Expr,
        list: Expr,
        tok: Token,
    },
    /// `update message in messages`: takes the place of the one with the same id.
    Update {
        item: Expr,
        list: Expr,
        tok: Token,
    },
    /// `from pens`, `where ...`, and then `set sold to true`, or `remove` when `sets` is empty.
    ChangeAll {
        list: Expr,
        wheres: Vec<Expr>,
        /// A field, where that is, and its new value.
        sets: Vec<(String, Token, Expr)>,
        tok: Token,
    },
    Print {
        value: Expr,
        tok: Token,
    },
    /// `log warning "Only {left} pens left"`
    Note {
        level: NoteLevel,
        value: Expr,
        tok: Token,
    },
    /// `log in user`, or `log out` without one.
    Log {
        user: Option<Expr>,
        tok: Token,
    },
    If {
        branches: Vec<(Expr, Vec<Stmt>)>,
        otherwise: Option<Vec<Stmt>>,
        tok: Token,
    },
    ForEach {
        ty: TypeExpr,
        name: String,
        name_tok: Token,
        list: Expr,
        body: Vec<Stmt>,
        tok: Token,
    },
    Return {
        value: Option<Expr>,
        tok: Token,
    },
    Stop {
        tok: Token,
    },
    /// `repeat 1000 times`, or `repeat 1000 times with Number round`, with a block.
    Repeat {
        count: Expr,
        counter: Option<(TypeExpr, String, Token)>,
        body: Vec<Stmt>,
        tok: Token,
    },
    Call {
        expr: Expr,
        fails: Option<Handler>,
    },
    /// `try` with a block, then `if it fails` with a block.
    Try {
        body: Vec<Stmt>,
        fails: Handler,
        tok: Token,
    },
    /// `at the same time` with a block: every line runs while the others wait.
    Together {
        body: Vec<Stmt>,
        tok: Token,
    },
    /// `fail "message"`, or a bare `fail` inside `if it fails` to pass the error on.
    Fail {
        message: Option<Expr>,
        tok: Token,
    },
    /// `post value to "/api/..."`, with `if it works` and `if it fails` below.
    Post {
        value: Expr,
        url: Expr,
        tok: Token,
        works: Option<Handler>,
        fails: Option<Handler>,
    },
    /// `reload messages`: load something made with `load` again.
    Reload {
        name: String,
        name_tok: Token,
        tok: Token,
    },
    /// `announce new MessageSent with message message`
    Announce {
        event: String,
        value: Expr,
        tok: Token,
    },
    /// `send message`, in `answer listen`.
    Send {
        value: Expr,
        event: Option<(String, Token)>,
        tok: Token,
    },
    /// Only in a test.
    Test(TestStep),
    /// `check shape` with an `is ...` block per case, and maybe `otherwise`.
    Check {
        name: String,
        name_tok: Token,
        branches: Vec<CheckBranch>,
        otherwise: Option<(Token, Vec<Stmt>)>,
        tok: Token,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MathOp {
    Plus,
    Minus,
    Times,
    Divide,
}

/// `round of`, `round down of`, `round up of`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rounding {
    Nearest,
    Down,
    Up,
}

/// How `sort by` orders.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Order {
    NewestFirst,
    OldestFirst,
    HighestFirst,
    LowestFirst,
    AToZ,
    ZToA,
}

impl Order {
    pub fn words(self) -> &'static str {
        match self {
            Order::NewestFirst => "newest first",
            Order::OldestFirst => "oldest first",
            Order::HighestFirst => "highest first",
            Order::LowestFirst => "lowest first",
            Order::AToZ => "a to z",
            Order::ZToA => "z to a",
        }
    }

    pub fn descending(self) -> bool {
        matches!(self, Order::NewestFirst | Order::HighestFirst | Order::ZToA)
    }
}

/// One line of a query block.
#[derive(Clone, Debug)]
pub enum StepKind {
    Alias(String, Token),
    Match {
        list: Expr,
        name: String,
        name_tok: Token,
        condition: Expr,
        optional: bool,
    },
    Where(Expr),
    Sort(Expr, Option<(Order, Token)>),
    Take(Expr),
    Skip(Expr),
    Select(Expr),
    /// `group by colour`, and the `select` below it.
    Group(Vec<Expr>, Expr),
    Distinct,
}

#[derive(Clone, Debug)]
pub struct Step {
    pub kind: StepKind,
    pub tok: Token,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmp {
    Is,
    IsNot,
    MoreThan,
    LessThan,
    AtLeast,
    AtMost,
    Contains,
    StartsWith,
    EndsWith,
}

#[derive(Clone, Debug)]
pub enum TextPart {
    Lit(String),
    Expr(Expr),
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Number(i64),
    Decimal(f64),
    /// `round of x`: a Decimal to a whole Number.
    Round(Rounding, Box<Expr>),
    Text(Vec<TextPart>),
    Bool(bool),
    Name(String),
    Field(Box<Expr>, String),
    Count(Box<Expr>),
    First(Box<Expr>),
    Last(Box<Expr>),
    /// `next id of messages`: one more than the highest `id` in the list.
    NextId(Box<Expr>),
    /// `new Message from sent with id 1`: the type, what is copied, what is given.
    New(String, Option<Box<Expr>>, Vec<(String, Token, Expr)>),
    /// `run SendMessage with channel, sent`
    Run(String, Vec<Expr>),
    EmptyList,
    List(Vec<Expr>),
    Find(Box<Expr>, Box<Expr>),
    /// `count of messages where ...`
    CountWhere(Box<Expr>, Box<Expr>),
    /// `any in messages where ...`
    Any(Box<Expr>, Box<Expr>),
    /// `all in messages where ...`
    All(Box<Expr>, Box<Expr>),
    /// A query block: `from` a list, then steps.
    Query(Box<Expr>, Vec<Step>),
    Aggregate(String, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    /// `count + 1`
    Math(MathOp, Box<Expr>, Box<Expr>),
    /// `load "/api/channels"`: JSON from the server, on a page.
    Load(Box<Expr>),
    /// `post order to "..."` or `delete "..."`: what comes back from another server.
    Send(Sending, Option<Box<Expr>>, Box<Expr>),
    /// `in book open with 4, "random"`: a function of a class.
    Method(Box<Expr>, String, Vec<Expr>),
    Compare(Cmp, Box<Expr>, Box<Expr>),
    IsEmpty(Box<Expr>, bool),
    HasNoItems(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    /// A case without fields as a value: `Online`.
    Case(String),
    /// `shape is a Circle`; `true` for `is not a`.
    IsCase(Box<Expr>, String, bool),
}

/// How bad it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NoteLevel {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    /// The first token, for error messages.
    pub tok: Token,
}

// ----------------------------------------------------------------------
// Words with a special meaning
// ----------------------------------------------------------------------

/// Words that end a chain like `in order customer name`.
const STOP_WORDS: &[&str] = &[
    "is", "and", "or", "not", "of", "to", "from", "where", "with", "contains", "starts", "ends",
    "has", "in",
];

/// Words that always mean something, so they can never be a name.
const RESERVED: &[&str] = &[
    "is",
    "and",
    "or",
    "not",
    "of",
    "to",
    "from",
    "where",
    "with",
    "contains",
    "in",
    "new",
    "list",
    "find",
    "load",
    "true",
    "false",
    "nothing",
    "optional",
    "readonly",
    "check",
    "otherwise",
];

/// These can be the name of a function of an `api`: it is always used with `in`.
const OF_AN_API: &[&str] = &["find", "load", "list", "check"];

/// What a line can start with, for "did you mean" suggestions.
pub const STATEMENT_WORDS: &[&str] = &[
    "if",
    "else",
    "for each",
    "print",
    "log",
    "set",
    "add",
    "remove",
    "update",
    "log in",
    "log out",
    "return",
    "stop",
    "type",
    "choice",
    "check",
    "function",
    "class",
    "try",
    "at the same time",
    "fail",
    "post",
    "reload",
    "load",
    "put",
    "patch",
    "delete",
    "api",
    "listen to",
    "repeat",
    "answer",
    "contract",
    "event",
    "action",
    "announce",
    "run",
    "send",
    "test",
    "fake",
    "database",
    "every",
];

/// What a line in a query block can start with.
const STEP_WORDS: &[&str] = &[
    "from", "where", "sort by", "take", "skip", "select", "distinct", "group by",
];

// ----------------------------------------------------------------------
// Blocks and statements
// ----------------------------------------------------------------------

pub fn parse(lines: &[Line]) -> Result<Program, Error> {
    let mut program = Program::default();
    let mut i = 0;
    while i < lines.len() {
        let line = &lines[i];
        if line.indent != 0 {
            return Err(stray_handler(line).unwrap_or_else(|| {
                Error::new(
                    line.number,
                    1,
                    line.indent,
                    "this line is indented, but there is nothing above it to belong to",
                )
                .help("remove the spaces at the start of the line")
            }));
        }
        let first = &line.tokens[0];
        if first.is("type") {
            program.types.push(parse_type_def(lines, &mut i)?);
        } else if first.is("event") && second_is_type(line) {
            let def = parse_type_def(lines, &mut i)?;
            program.events.push((def.name.clone(), def.tok.clone()));
            program.types.push(def);
        } else if first.is("action") && second_is_type(line) {
            program.actions.push(parse_action(lines, &mut i)?);
        } else if announced(line) {
            let mut l = parse_listener(lines, &mut i)?;
            let header = line;
            let f = parse_labels(lines, &mut i, header, ("__when".into(), l.tok.clone()), Vec::new())?;
            only_uses(&f, "`when announced`", false)?;
            l.function.uses = f.uses;
            l.function.data = f.data;
            l.function.body = parse_block(lines, &mut i, header, true)?;
            program.listeners.push(l);
        } else if (first.is("before") || first.is("after"))
            && line.tokens.get(1).is_some_and(|t| t.is("every"))
        {
            program.hooks.push(parse_hook(lines, &mut i)?);
        } else if first.is("every")
            && match line.tokens.get(1) {
                Some(t) => !t.is("with") && t.tok != Tok::Equals,
                // Without a block, it is a call to your own function.
                None => lines.get(i + 1).is_some_and(|next| next.indent > line.indent),
            }
        {
            program.every.push(parse_every(lines, &mut i)?);
        } else if checks::starts_test(line) {
            program.tests.push(checks::parse_test(lines, &mut i)?);
        } else if first.is("choice") {
            program.choices.push(parse_choice(lines, &mut i)?);
        } else if first.is("function") {
            program.functions.push(parse_function(lines, &mut i)?);
        } else if first.is("class") {
            let class = parse_class(lines, &mut i, &mut program)?;
            program.classes.push(class);
        } else if first.is("page") {
            let mut c = Cursor::new(&line.tokens, line.number);
            c.next();
            let (name, tok) = c.type_name()?;
            if c.eat_word("at") {
                let (parts, tok) = c.address_parts()?;
                if parts.iter().any(|part| matches!(part, PathPart::Text(text) if text.contains(['{', '}']))) {
                    return Err(tok_error(&tok, "an address has letters, digits, `-`, `_` and `/`, with inputs like `{id}`"));
                }
                let address = parts.into_iter().map(|part| match part {
                    PathPart::Text(text) => text,
                    PathPart::Input(name, _) => format!("{{{name}}}"),
                }).collect();
                program.address = Some((address, tok));
            }
            c.end().map_err(|e| e.help("a page can have an address: `page Lists at \"/docs/lists\"`"))?;
            one_screen(&program, first)?;
            program.page = Some((name, tok));
            i += 1;
        } else if program.page.is_some() && first.is("input") {
            let mut c = Cursor::new(&line.tokens, line.number);
            c.next();
            c.expect(&Tok::Colon, "`:` after `input`")?;
            if !program.screen_inputs.is_empty() {
                return Err(tok_error(first, "a page has only one `input:` line"));
            }
            program.screen_inputs = c.typed_names("the name of a route input")?;
            c.end()?;
            i += 1;
        } else if first.is("part") && second_is_type(line) {
            let mut c = Cursor::new(&line.tokens, line.number);
            c.next();
            let part = c.type_name()?;
            if c.eat_word("with") {
                program.screen_inputs = c.typed_names("a name for what the part gets")?;
            }
            c.end().map_err(|e| e.help("say what it gets with `with`: `part Example with Text name`"))?;
            one_screen(&program, first)?;
            program.part = Some(part);
            i += 1;
        } else if program.part.is_some() && first.is("sends") {
            let mut c = Cursor::new(&line.tokens, line.number);
            c.next();
            c.expect(&Tok::Colon, "`:` after `sends`")?;
            program.part_events.extend(c.typed_names("the name of an event")?);
            c.end()?;
            i += 1;
        } else if first.is("about") && matches!(line.tokens.get(1), Some(Token { tok: Tok::Str(_), .. })) {
            let mut c = Cursor::new(&line.tokens, line.number);
            c.next();
            let about = c.fixed_text("one line about the page")?;
            c.end()?;
            if program.about.is_some() {
                return Err(tok_error(first, "a page has only one `about`"));
            }
            program.about = Some(about);
            i += 1;
        } else if first.is("server") {
            let mut c = Cursor::new(&line.tokens, line.number);
            c.next();
            let (name, tok) = c.type_name()?;
            c.end()?;
            if program.server.is_some() {
                return Err(tok_error(first, "a file can only be one server")
                    .help("put every `answer` below the first `server` line"));
            }
            program.server = Some((name, tok));
            program.server_comment.clone_from(&line.comment);
            i += 1;
        } else if first.is("answer") {
            program.answers.push(parse_answer(lines, &mut i)?);
        } else if first.is("settings") && second_is_type(line) {
            return Err(tok_error(first, "settings have their own file")
                .help(format!("put this in a file with the name {FILE}, in the same folder")));
        } else if first.is("database") {
            program.databases.push(databases::parse_database(lines, &mut i)?);
        } else if first.is("contract") {
            program.contracts.push(parse_contract(lines, &mut i)?);
        } else if apis::starts_api(line) {
            apis::parse_api(lines, &mut i, &mut program)?;
        } else if let Some(life) = life_of(line) {
            program.services.push(parse_service(line, life)?);
            i += 1;
        } else if first.is("show") {
            let mut c = Cursor::new(&line.tokens, line.number);
            c.next();
            c.end()?;
            if program.show.is_some() {
                return Err(tok_error(first, "a page has only one `show`")
                    .help("put everything that is on the screen in one `show` block"));
            }
            i += 1;
            let nodes = parse_view_block(lines, &mut i, line)?;
            program.show = Some((first.clone(), nodes));
        } else if first.is("listen") {
            let mut c = Cursor::new(&line.tokens, line.number);
            c.next();
            c.expect_word("to")
                .map_err(|e| e.help("write `listen to \"/api/events\" with ServerEvent event`"))?;
            let url = c.value()?;
            c.expect_word("with").map_err(|e| {
                e.help("say what arrives and give it a name: `with ServerEvent event`")
            })?;
            let ty = c.type_expr()?;
            let (name, name_tok) = c.name("a name for each event")?;
            c.end()?;
            i += 1;
            let body = parse_block(lines, &mut i, line, false)?;
            program.listens.push(Listen {
                url,
                ty,
                name,
                name_tok,
                body,
                tok: first.clone(),
            });
        } else {
            program.main.push(parse_statement(lines, &mut i, false)?);
        }
    }
    Ok(program)
}

fn one_screen(program: &Program, tok: &Token) -> Result<(), Error> {
    match program.screen() {
        Some(_) => Err(tok_error(tok, "a file can only be one page or one part")
            .help("give every page and every part its own file")),
        None => Ok(()),
    }
}

/// The lines indented below line `i - 1` (the header that was just read).
fn child_block_range(lines: &[Line], i: usize, parent_indent: usize) -> usize {
    let mut end = i;
    while end < lines.len() && lines[end].indent > parent_indent {
        end += 1;
    }
    end
}

fn parse_block(
    lines: &[Line],
    i: &mut usize,
    parent: &Line,
    in_function: bool,
) -> Result<Vec<Stmt>, Error> {
    let end = child_block_range(lines, *i, parent.indent);
    if end == *i {
        let last = parent.tokens.last().unwrap();
        return Err(Error::new(
            parent.number,
            last.col + last.len,
            1,
            "this needs an indented block below it",
        )
        .help("write the lines that belong to it below, indented with 4 more spaces"));
    }
    let indent = lines[*i].indent;
    let mut stmts = Vec::new();
    while *i < end {
        let line = &lines[*i];
        if line.indent != indent {
            if let Some(e) = stray_handler(line) {
                return Err(e);
            }
            return Err(Error::new(
                line.number,
                1,
                line.indent.max(1),
                "this line is indented differently from the lines above it",
            )
            .help(format!(
                "use {indent} spaces, like the other lines in this block"
            )));
        }
        stmts.push(parse_statement(lines, i, in_function)?);
    }
    Ok(stmts)
}

/// `type Channel` or `event MessageSent`, with its fields.
fn parse_type_def(lines: &[Line], i: &mut usize) -> Result<TypeDef, Error> {
    let line = &lines[*i];
    let mut c = Cursor::new(&line.tokens, line.number);
    let event = c.eat_word("event");
    if !event {
        c.expect_word("type")?;
    }
    let (name, tok) = c.type_name()?;
    let type_params = if event { Vec::new() } else { c.type_params()? };
    c.end()?;
    *i += 1;
    let end = child_block_range(lines, *i, line.indent);
    if end == *i && !event {
        return Err(Error::new(
            line.number,
            tok.col,
            tok.len,
            format!("type {name} has no fields"),
        )
        .help("list its fields below it, indented, one per line: `Text name`"));
    }
    let mut fields = Vec::new();
    while *i < end {
        let field_line = &lines[*i];
        let mut c = Cursor::new(&field_line.tokens, field_line.number);
        let optional = c.eat_word("optional");
        let ty = c.type_expr()?;
        let (name, tok) = c.name("a field name")?;
        let rules = checks::parse_rules(&mut c)?;
        c.end()?;
        if let Some(rule) = rules.first().filter(|_| event) {
            return Err(tok_error(&rule.tok, "a field of an event has no rules")
                .help("rules are for what comes in from outside, and your own code makes an event; put them in a `type`"));
        }
        fields.push(Field {
            ty,
            name,
            tok,
            optional,
            comment: field_line.comment.clone(),
            rules,
        });
        *i += 1;
    }
    Ok(TypeDef {
        name,
        tok,
        type_params,
        fields,
        comment: line.comment.clone(),
    })
}

/// `choice Shape`, its cases one step in, and the fields of a case one step further.
fn parse_choice(lines: &[Line], i: &mut usize) -> Result<ChoiceDef, Error> {
    let line = &lines[*i];
    let mut c = Cursor::new(&line.tokens, line.number);
    c.expect_word("choice")?;
    let (name, tok) = c.type_name()?;
    let type_params = c.type_params()?;
    c.end()?;
    *i += 1;
    let end = child_block_range(lines, *i, line.indent);
    let case_indent = lines.get(*i).map(|l| l.indent).unwrap_or(0);
    let mut cases = Vec::new();
    while *i < end {
        let case_line = &lines[*i];
        if case_line.indent != case_indent {
            return Err(Error::new(
                case_line.number,
                1,
                case_line.indent.max(1),
                "this line is indented differently from the cases above it",
            )
            .help(format!(
                "use {case_indent} spaces for a case, and put its fields one step further"
            )));
        }
        let mut c = Cursor::new(&case_line.tokens, case_line.number);
        let (case, case_tok) = c.type_name().map_err(|e| {
            e.help("a case is a name with a capital letter, like `Circle`, on its own line")
        })?;
        c.end().map_err(|e| {
            e.help("put the fields of a case below it, indented, one per line: `Decimal radius`")
        })?;
        *i += 1;
        let fields_end = child_block_range(lines, *i, case_line.indent);
        let mut fields = Vec::new();
        while *i < fields_end {
            let field_line = &lines[*i];
            let mut c = Cursor::new(&field_line.tokens, field_line.number);
            let optional = c.eat_word("optional");
            let ty = c.type_expr()?;
            let (fname, ftok) = c.name("a field name")?;
            c.end()?;
            fields.push(Field {
                ty,
                name: fname,
                tok: ftok,
                optional,
                comment: String::new(),
                rules: Vec::new(),
            });
            *i += 1;
        }
        cases.push(Case {
            name: case,
            tok: case_tok,
            fields,
        });
    }
    if cases.len() < 2 {
        return Err(
            tok_error(&tok, format!("choice {name} needs at least two cases")).help(
                "list the cases below it, indented, one per line; for a single shape, use `type`",
            ),
        );
    }
    Ok(ChoiceDef {
        name,
        tok,
        type_params,
        cases,
    })
}

/// `check name` and the `is ...` and `otherwise` blocks below it.
fn parse_check(
    lines: &[Line],
    i: &mut usize,
    line: &Line,
    in_function: bool,
) -> Result<Stmt, Error> {
    let first = &line.tokens[0];
    let mut c = Cursor::new(&line.tokens, line.number);
    c.next();
    let subject = c.value()?;
    let store_first = "store it first, like `Shape shape = ...`, then write `check shape`";
    c.end()
        .map_err(|e| e.help(format!("`check` works on a name; {store_first}")))?;
    let ExprKind::Name(name) = subject.kind else {
        return Err(tok_error(&subject.tok, "`check` works on a name").help(store_first));
    };
    let end = child_block_range(lines, *i, line.indent);
    if end == *i {
        return Err(
            tok_error(first, "`check` needs an `is` block for each case below it")
                .help("write `is Circle` below it, indented, with what to do then below that"),
        );
    }
    let indent = lines[*i].indent;
    let mut branches = Vec::new();
    let mut otherwise = None;
    while *i < end {
        let b = &lines[*i];
        if b.indent != indent {
            return Err(Error::new(
                b.number,
                1,
                b.indent.max(1),
                "this line is indented differently from the lines above it",
            )
            .help(format!(
                "use {indent} spaces, like the other `is` lines of this `check`"
            )));
        }
        let bfirst = &b.tokens[0];
        if otherwise.is_some() {
            return Err(
                tok_error(bfirst, "`otherwise` must be the last block of a `check`")
                    .help("move `otherwise` and its block to the end"),
            );
        }
        let mut c = Cursor::new(&b.tokens, b.number);
        *i += 1;
        if c.eat_word("otherwise") {
            c.end()?;
            otherwise = Some((bfirst.clone(), parse_block(lines, i, b, in_function)?));
            continue;
        }
        if !c.eat_word("is") {
            return Err(tok_error(
                bfirst,
                "inside `check`, each line starts with `is` and a case",
            )
            .help("write `is Circle`, or `otherwise` for every case that is not named"));
        }
        let mut cases = vec![
            c.type_name()
                .map_err(|e| e.help("name a case: `is Circle`"))?,
        ];
        while c.eat_word("or") {
            cases.push(c.type_name()?);
        }
        c.end()?;
        let body = parse_block(lines, i, b, in_function)?;
        branches.push(CheckBranch { cases, body });
    }
    Ok(Stmt::Check {
        name,
        name_tok: subject.tok,
        branches,
        otherwise,
        tok: first.clone(),
    })
}

fn parse_function(lines: &[Line], i: &mut usize) -> Result<Function, Error> {
    let header = &lines[*i];
    let mut f = parse_header(lines, i, false)?;
    f.body = parse_block(lines, i, header, true)?;
    Ok(f)
}

/// A function without its block.
fn parse_header(lines: &[Line], i: &mut usize, api: bool) -> Result<Function, Error> {
    let header = &lines[*i];
    let mut c = Cursor::new(&header.tokens, header.number);
    c.expect_word("function")?;
    let what = "a function name";
    let name = if api { c.function(what)? } else { c.name(what)? };
    let type_params = c.type_params()?;
    c.end()?;
    *i += 1;
    let f = parse_labels(lines, i, header, name, type_params)?;
    no_sends(&f)?;
    if let Some(tok) = f.uses.first().map(|u| &u.tok).or(f.data.first().map(|(_, tok)| tok)) {
        return Err(
            tok_error(tok, "a function has no services of its own").help(
                "`uses:` belongs to an `answer` or a `class`; give this function what it needs with `input:`",
            ),
        );
    }
    Ok(f)
}

/// `contract MessageStore`, and the first lines of its functions.
fn parse_contract(lines: &[Line], i: &mut usize) -> Result<ContractDef, Error> {
    let header = &lines[*i];
    let mut c = Cursor::new(&header.tokens, header.number);
    c.next();
    let (name, tok) = c.type_name()?;
    c.end()?;
    *i += 1;
    let mut functions = Vec::new();
    while *i < lines.len() && lines[*i].indent == 0 && lines[*i].tokens[0].is("function") {
        functions.push(parse_header(lines, i, false)?);
        if let Some(line) = lines.get(*i).filter(|l| l.indent > 0) {
            return Err(tok_error(
                &line.tokens[0],
                format!("contract {name} only says what its functions look like"),
            )
            .help("put this block in a class that `acts as:` the contract; a function that is not part of it goes in another file"));
        }
    }
    if functions.is_empty() {
        return Err(tok_error(&tok, format!("contract {name} has no functions"))
            .help("write the first lines of its functions below it: `function save`, `input: Message message`"));
    }
    Ok(ContractDef {
        name,
        tok,
        functions,
    })
}

/// Does this line say who gives a service? `one for everyone: ...`
fn life_of(line: &Line) -> Option<Life> {
    let starts = |words: &str| {
        let mut words = words.split(' ').zip(&line.tokens);
        words.all(|(word, tok)| tok.is(word))
    };
    // Two words are enough, so a mistake in the third one is explained.
    Life::ALL.into_iter().find(|life| {
        let (two, _) = life.words().rsplit_once(' ').expect("three words");
        line.tokens.len() > 2 && starts(two)
    })
}

fn parse_service(line: &Line, life: Life) -> Result<ServiceDef, Error> {
    let example = format!("write `{}: MemoryStore as MessageStore`", life.words());
    let mut c = Cursor::new(&line.tokens, line.number);
    for word in life.words().split(' ') {
        c.expect_word(word).map_err(|e| e.help(example.clone()))?;
    }
    c.expect(&Tok::Colon, "`:` after the label")
        .map_err(|e| e.help(example.clone()))?;
    let (class, tok) = c.type_name()?;
    let contract = if c.eat_word("as") {
        Some(c.type_name()?)
    } else {
        None
    };
    let given = c.given_fields()?;
    c.end()?;
    Ok(ServiceDef {
        life,
        make: Expr {
            kind: ExprKind::New(class.clone(), None, given),
            tok: tok.clone(),
        },
        class,
        tok,
        contract,
    })
}

/// Is the second word a name with a capital letter?
fn second_is_type(line: &Line) -> bool {
    let word = line.tokens.get(1).and_then(|t| t.word());
    word.is_some_and(|w| w.starts_with(char::is_uppercase))
}

/// `when announced ...`
fn announced(line: &Line) -> bool {
    line.tokens[0].is("when") && line.tokens.get(1).is_some_and(|t| t.is("announced"))
}

/// A block that is not called by name only has `uses:` (and maybe `can fail`).
fn only_uses(f: &Function, what: &str, may_fail: bool) -> Result<(), Error> {
    let extra = f.params.first().map(|p| (&p.tok, "input:"));
    let extra = extra.or(f.returns.as_ref().map(|t| (t.token(), "returns:")));
    let extra = extra.or(f.sends.as_ref().map(|t| (t.token(), "sends:")));
    if let Some((tok, label)) = extra {
        return Err(tok_error(tok, format!("{what} has no `{label}`"))
            .help("Marteko starts this block by itself; remove this line"));
    }
    if f.can_fail && !may_fail {
        return Err(tok_error(&f.tok, format!("{what} cannot fail"))
            .help("nobody waits for it; remove `can fail`, and handle a failure with `if it fails`"));
    }
    Ok(())
}

/// `action SendMessage`, and the rest like a function.
fn parse_action(lines: &[Line], i: &mut usize) -> Result<Function, Error> {
    let header = &lines[*i];
    let mut c = Cursor::new(&header.tokens, header.number);
    c.next();
    let (name, tok) = c.type_name()?;
    c.end()?;
    *i += 1;
    let name = (format!("__action_{name}"), tok);
    let mut f = parse_labels(lines, i, header, name, Vec::new())?;
    no_sends(&f)?;
    f.body = parse_block(lines, i, header, true)?;
    Ok(f)
}

fn no_sends(f: &Function) -> Result<(), Error> {
    match &f.sends {
        None => Ok(()),
        Some(t) => Err(tok_error(t.token(), "`sends:` belongs to `answer listen`")
            .help("to give something back once, write `returns:`")),
    }
}

/// The line `when announced MessageSent news`. The block is still empty.
fn parse_listener(lines: &[Line], i: &mut usize) -> Result<Listener, Error> {
    let line = &lines[*i];
    let mut c = Cursor::new(&line.tokens, line.number);
    c.next();
    c.next();
    let (event, tok) = c.type_name()?;
    let (name, name_tok) = c.name("a name for the news").map_err(|e| {
        e.help(format!("write `when announced {event} news`"))
    })?;
    c.end()?;
    *i += 1;
    let news = Field {
        ty: TypeExpr {
            words: vec![(TypeLink::Start, event.clone(), tok.clone())],
        },
        name,
        tok: name_tok,
        optional: false,
        comment: String::new(),
        rules: Vec::new(),
    };
    Ok(Listener {
        event,
        function: Function {
            name: "__when".into(),
            tok: tok.clone(),
            type_params: Vec::new(),
            params: vec![news],
            returns: None,
            can_fail: false,
            uses: Vec::new(),
            data: Vec::new(),
            settings: Vec::new(),
            sends: None,
            needs: None,
            at_most: None,
            body: Vec::new(),
        },
        tok,
    })
}

/// `before every action`, with a block. Inside it, `action` is the name of the
/// action.
fn parse_hook(lines: &[Line], i: &mut usize) -> Result<Hook, Error> {
    let header = &lines[*i];
    let mut c = Cursor::new(&header.tokens, header.number);
    let before = header.tokens[0].is("before");
    c.next();
    c.next();
    c.expect_word("action")?;
    c.end()?;
    *i += 1;
    let tok = header.tokens[2].clone();
    let word = if before { "before" } else { "after" };
    let name = (format!("__{word}"), tok.clone());
    let mut f = parse_labels(lines, i, header, name, Vec::new())?;
    only_uses(&f, &format!("`{word} every action`"), before)?;
    f.params = vec![Field {
        ty: TypeExpr {
            words: vec![(TypeLink::Start, "Text".into(), tok.clone())],
        },
        name: "action".into(),
        tok,
        optional: false,
        comment: String::new(),
        rules: Vec::new(),
    }];
    f.body = parse_block(lines, i, header, true)?;
    Ok(Hook {
        before,
        function: f,
    })
}

/// `every 5 minutes` or `every day at 03:00`, and what happens then.
fn parse_every(lines: &[Line], i: &mut usize) -> Result<Every, Error> {
    const EXAMPLE: &str = "write it like `every 5 minutes`, `every hour` or `every day at 03:00`";
    let header = &lines[*i];
    let mut c = Cursor::new(&header.tokens, header.number);
    c.next();
    let (when, shown) = every_when(&mut c, EXAMPLE)?;
    c.end()?;
    *i += 1;
    let name = ("__every".to_string(), header.tokens[0].clone());
    let mut function = parse_labels(lines, i, header, name, Vec::new())?;
    only_uses(&function, "`every`", true)?;
    // Nobody waits for it, so it does not have to say that it can fail.
    function.can_fail = true;
    function.body = parse_block(lines, i, header, true)?;
    Ok(Every { when, shown, function })
}

/// What comes after `every`: `5 minutes`, or `day at 03:00`. Also gives the words.
fn every_when(c: &mut Cursor, example: &str) -> Result<(EveryWhen, String), Error> {
    const DAY: i64 = 24 * 60 * 60;
    let count = match c.peek().map(|t| &t.tok) {
        Some(Tok::Number(n)) if (1..=1_000_000).contains(n) => Some(*n),
        Some(Tok::Number(_)) => {
            return Err(c.error("expected a whole number from 1 to 1000000 here").help(example));
        }
        _ => None,
    };
    if count.is_some() {
        c.next();
    }
    let units = [("second", 1), ("minute", 60), ("hour", 60 * 60), ("day", DAY)];
    let more = |word: &str| format!("{word}s");
    let found = units.into_iter().find(|(word, _)| match count {
        None | Some(1) => c.eat_word(word),
        Some(_) => c.eat_word(&more(word)),
    });
    let Some((word, seconds)) = found else {
        let words = if count.is_some_and(|n| n > 1) {
            "expected `seconds`, `minutes`, `hours` or `days` here"
        } else {
            "expected `second`, `minute`, `hour` or `day` here"
        };
        return Err(c.error(words).help(example));
    };
    let mut shown = match count {
        None => format!("every {word}"),
        Some(1) => format!("every 1 {word}"),
        Some(n) => format!("every {n} {}", more(word)),
    };
    let mut when = EveryWhen::Seconds(count.unwrap_or(1) * seconds);
    if c.peek().is_some_and(|t| t.is("at")) {
        if shown != "every day" {
            return Err(c.error("only `every day` can have a time").help(example));
        }
        c.next();
        let time = match &c.toks[c.pos..] {
            [h, colon, m, ..] if colon.tok == Tok::Colon && m.len == 2 => match (&h.tok, &m.tok) {
                (Tok::Number(h @ 0..24), Tok::Number(m @ 0..60)) => Some((*h, *m)),
                _ => None,
            },
            _ => None,
        };
        let Some((h, m)) = time else {
            return Err(c.error("expected a time here, from 00:00 to 23:59").help(example));
        };
        c.pos += 3;
        shown = format!("every day at {h:02}:{m:02}");
        when = EveryWhen::At(h * 60 * 60 + m * 60);
    }
    Ok((when, shown))
}

/// The block of `answer listen`: what happens when a page starts to listen
/// (often nothing), and then a `when announced` for each kind of news.
fn parse_live(
    lines: &[Line],
    i: &mut usize,
    header: &Line,
    f: &mut Function,
) -> Result<Vec<Listener>, Error> {
    let end = child_block_range(lines, *i, header.indent);
    let indent = lines.get(*i).map_or(0, |l| l.indent);
    let mut live: Vec<Listener> = Vec::new();
    while *i < end {
        let line = &lines[*i];
        if line.indent != indent {
            return Err(Error::new(
                line.number,
                1,
                line.indent.max(1),
                "this line is indented differently from the lines above it",
            )
            .help(format!("use {indent} spaces, like the other lines in this block")));
        }
        if announced(line) {
            let mut l = parse_listener(lines, i)?;
            l.function.params.splice(0..0, f.params.iter().cloned());
            l.function.uses.clone_from(&f.uses);
            l.function.data.clone_from(&f.data);
            l.function.sends.clone_from(&f.sends);
            l.function.body = parse_block(lines, i, line, true)?;
            live.push(l);
        } else if live.is_empty() {
            f.body.push(parse_statement(lines, i, true)?);
        } else {
            return Err(tok_error(&line.tokens[0], "this line is below a `when announced` block")
                .help("put what happens once, when a page starts to listen, above the first `when announced`"));
        }
    }
    if live.is_empty() {
        return Err(tok_error(&f.tok, "this answer never has news")
            .help("add `when announced MessageSent news` below it, indented, with `send ...` below that"));
    }
    Ok(live)
}

/// `answer load "/api/channels/{channel}"`, and the rest like a function.
fn parse_answer(lines: &[Line], i: &mut usize) -> Result<Answer, Error> {
    let header = &lines[*i];
    let mut c = Cursor::new(&header.tokens, header.number);
    c.next();
    let kind = if c.eat_word("load") {
        AnswerKind::Load
    } else if c.eat_word("post") {
        AnswerKind::Post
    } else if c.eat_word("listen") {
        AnswerKind::Listen
    } else {
        return Err(c.error("expected `load`, `post` or `listen` here").help(
            "a page asks with `load`, sends with `post`, and stays up to date with `listen to`; write `answer load \"/api/channels\"`",
        ));
    };
    let (path, tok) = c.address_parts()?;
    c.end()?;
    *i += 1;
    // `actions::number` gives it a number that no other block has.
    let name = ("__answer".to_string(), tok.clone());
    let mut function = parse_labels(lines, i, header, name, Vec::new())?;
    let mut live = Vec::new();
    if kind == AnswerKind::Listen {
        if function.sends.is_none() {
            return Err(tok_error(&tok, "`answer listen` must say what it sends")
                .help("add `sends:` below it, like `sends: Message`"));
        }
        if let Some(t) = &function.returns {
            return Err(tok_error(t.token(), "`answer listen` sends more than once")
                .help("write `sends:` instead of `returns:`"));
        }
        live = parse_live(lines, i, header, &mut function)?;
    } else {
        no_sends(&function)?;
        function.body = parse_block(lines, i, header, true)?;
    }
    Ok(Answer {
        kind,
        path,
        tok,
        comment: header.comment.clone(),
        function,
        live,
    })
}

/// What comes below the first line of a function, before the block: `input:`,
/// `uses:`, `returns:`, `sends:`, `needs:`, `at most:` and `can fail`.
fn parse_labels(
    lines: &[Line],
    i: &mut usize,
    header: &Line,
    (name, tok): (String, Token),
    type_params: TypeParams,
) -> Result<Function, Error> {
    let mut params = Vec::new();
    let mut uses = Vec::new();
    let mut data = Vec::new();
    let mut returns = None;
    let mut sends = None;
    let mut needs = None;
    let mut at_most = None;
    let mut user = None;
    let mut can_fail = false;
    // These lines are directly below, at the same indentation.
    while *i < lines.len() && lines[*i].indent == header.indent {
        let line = &lines[*i];
        let first = &line.tokens[0];
        if first.is("can") {
            let mut c = Cursor::new(&line.tokens, line.number);
            c.next();
            c.expect_word("fail")?;
            c.end()?;
            can_fail = true;
            *i += 1;
            continue;
        }
        if first.is("at") && line.tokens.get(1).is_some_and(|t| t.is("most")) {
            if !header.tokens[0].is("answer") {
                return Err(tok_error(first, "`at most:` belongs to an `answer`")
                    .help("it counts how often one visitor asks something"));
            }
            if at_most.is_some() {
                return Err(tok_error(first, "this answer has an `at most:` already").help("remove one"));
            }
            at_most = Some(parse_at_most(line)?);
            *i += 1;
            continue;
        }
        if !["input", "uses", "returns", "sends", "needs"].iter().any(|w| first.is(w))
            || line.tokens.get(1).is_none_or(|t| t.tok != Tok::Colon)
        {
            break;
        }
        let mut c = Cursor::new(&line.tokens, line.number);
        let label = c.word_any()?.0;
        c.expect(&Tok::Colon, "`:` after the label")?;
        if label == "input" {
            params.extend(c.typed_names("a name for this input")?);
        } else if label == "uses" {
            databases::parse_uses(&mut c, &mut uses, &mut data)?;
        } else if label == "sends" {
            sends = Some(c.type_expr()?);
        } else if label == "needs" {
            if !header.tokens[0].is("answer") {
                return Err(tok_error(first, "`needs:` belongs to an `answer`")
                    .help("the answer lets only the right people in; give what you need from the user with `input:`"));
            }
            if user.is_some() {
                return Err(tok_error(first, "this answer has a `needs:` already")
                    .help("one person asks, so there is one; put both conditions behind `where`, with `and`"));
            }
            let ty = c.type_expr()?;
            let (name, tok) = c.name("a name for who is logged in")?;
            let cond = if c.eat_word("where") { Some(c.expr()?) } else { None };
            needs = Some(Needs { name: name.clone(), tok: ty.token().clone(), cond });
            user = Some(Field {
                ty,
                name,
                tok,
                optional: false,
                comment: String::new(),
                rules: Vec::new(),
            });
        } else {
            returns = Some(c.type_expr()?);
        }
        c.end()?;
        *i += 1;
    }
    params.extend(user);
    Ok(Function {
        name,
        tok,
        type_params,
        params,
        returns,
        can_fail,
        uses,
        data,
        settings: Vec::new(),
        sends,
        needs,
        at_most,
        body: Vec::new(),
    })
}

/// `at most: 5 per minute`
fn parse_at_most(line: &Line) -> Result<AtMost, Error> {
    const EXAMPLE: &str = "write it like `at most: 5 per minute`; it can also be per second, per hour or per day";
    let mut c = Cursor::new(&line.tokens, line.number);
    c.next();
    c.next();
    c.expect(&Tok::Colon, "`:` after the label")?;
    let count = match c.peek().map(|t| &t.tok) {
        Some(Tok::Number(n)) if *n > 0 => *n,
        _ => return Err(c.error("expected a whole number of 1 or more here").help(EXAMPLE)),
    };
    c.next();
    c.expect_word("per").map_err(|e| e.help(EXAMPLE))?;
    let units = [("second", "Second"), ("minute", "Minute"), ("hour", "Hour"), ("day", "Day")];
    let Some((_, per)) = units.into_iter().find(|(word, _)| c.eat_word(word)) else {
        return Err(c.error("expected `second`, `minute`, `hour` or `day` here").help(EXAMPLE));
    };
    c.end()?;
    Ok(AtMost { count, per })
}

/// `class Name`, the lines like `input:` and `keep:`, and every function below it.
/// A class goes on until the end of its file (or the next `class`).
fn parse_class(lines: &[Line], i: &mut usize, program: &mut Program) -> Result<ClassDef, Error> {
    let header = &lines[*i];
    let mut c = Cursor::new(&header.tokens, header.number);
    c.expect_word("class")?;
    let (name, tok) = c.type_name()?;
    let type_params = c.type_params()?;
    c.end()?;
    *i += 1;

    let mut acts_as = Vec::new();
    let mut uses = Vec::new();
    let mut data = Vec::new();
    let mut inputs = Vec::new();
    let mut keep = Vec::new();
    while *i < lines.len() {
        let line = &lines[*i];
        let first = &line.tokens[0];
        if line.indent != 0 {
            return Err(Error::new(
                line.number,
                1,
                line.indent,
                "this line is indented, but there is nothing above it to belong to",
            )
            .help("remove the spaces at the start of the line"));
        }
        if ["input", "keep", "uses", "acts"].iter().any(|w| first.is(w)) {
            let mut c = Cursor::new(&line.tokens, line.number);
            let label = c.word_any()?.0;
            if label == "acts" {
                c.expect_word("as")
                    .map_err(|e| e.help("write `acts as: MessageStore`"))?;
            }
            c.expect(&Tok::Colon, "`:` after the label")?;
            if label == "input" {
                inputs.extend(c.typed_names("a name for this input")?);
                c.end()?;
                *i += 1;
                continue;
            }
            if label == "uses" {
                databases::parse_uses(&mut c, &mut uses, &mut data)?;
                c.end()?;
                *i += 1;
                continue;
            }
            loop {
                if label == "acts" {
                    acts_as.push(c.type_name()?);
                } else {
                    let readonly = c.eat_word("readonly");
                    let (kname, ktok) = c.name("the name of an input to keep")?;
                    keep.push(Keep {
                        name: kname,
                        tok: ktok,
                        readonly,
                    });
                }
                if !c.eat(&Tok::Comma) {
                    break;
                }
            }
            c.end()?;
            *i += 1;
        } else {
            break;
        }
    }

    let mut methods = Vec::new();
    while *i < lines.len() {
        let line = &lines[*i];
        let first = &line.tokens[0];
        if first.is("class") || apis::starts_api(line) {
            break;
        } else if first.is("function") {
            methods.push(parse_function(lines, i)?);
        } else if first.is("type") {
            program.types.push(parse_type_def(lines, i)?);
        } else if checks::starts_test(line) {
            program.tests.push(checks::parse_test(lines, i)?);
        } else {
            return Err(Error::new(line.number, first.col, first.len, format!("this line is inside class {name}, but it is not a function"))
                .help(format!("a class goes on until the end of its file; put loose code in the start file, or above `class {name}`")));
        }
    }
    Ok(ClassDef {
        name,
        tok,
        type_params,
        acts_as,
        uses,
        data,
        settings: Vec::new(),
        inputs,
        keep,
        methods,
    })
}

/// An `if nothing` or `if it fails` block directly below a line, indented.
fn handler_below(
    lines: &[Line],
    i: &mut usize,
    line: &Line,
    in_function: bool,
) -> Result<(Option<Handler>, Option<Handler>), Error> {
    if *i >= lines.len() || lines[*i].indent <= line.indent || !lines[*i].tokens[0].is("if") {
        return Ok((None, None));
    }
    let below = &lines[*i];
    let Some(kind) = handler_kind(below) else {
        return Ok((None, None));
    };
    if kind == "it works" {
        return Err(tok_error(&below.tokens[0], "`if it works` is only for `post`")
            .help("the lines below this line already run only when it worked; remove `if it works` and un-indent them"));
    }
    let used = if kind == "nothing" { 2 } else { 3 };
    if below.tokens.len() > used {
        let extra = &below.tokens[used];
        return Err(Error::new(
            below.number,
            extra.col,
            extra.len,
            format!("`if {kind}` stands on its own line"),
        )
        .help("put what should happen on the lines below it, indented"));
    }
    *i += 1;
    let block = parse_block(lines, i, below, in_function)?;
    let handler = Some((below.tokens[0].clone(), block));
    Ok(if kind == "nothing" {
        (handler, None)
    } else {
        (None, handler)
    })
}

fn tok_error(tok: &Token, message: impl Into<String>) -> Error {
    Error::new(tok.line, tok.col, tok.len, message)
}

/// The lines indented below `parent`, as things on the screen.
fn parse_view_block(lines: &[Line], i: &mut usize, parent: &Line) -> Result<Vec<ViewNode>, Error> {
    let end = child_block_range(lines, *i, parent.indent);
    if end == *i {
        let last = parent.tokens.last().unwrap();
        return Err(Error::new(
            parent.number,
            last.col + last.len,
            1,
            "this needs an indented block below it",
        )
        .help("write what is on the screen below it, indented with 4 more spaces"));
    }
    let indent = lines[*i].indent;
    let mut nodes = Vec::new();
    while *i < end {
        let line = &lines[*i];
        if line.indent != indent {
            return Err(Error::new(
                line.number,
                1,
                line.indent.max(1),
                "this line is indented differently from the lines above it",
            )
            .help(format!(
                "use {indent} spaces, like the other lines in this block"
            )));
        }
        nodes.push(parse_view_line(lines, i)?);
    }
    Ok(nodes)
}

/// What is indented below an element: its children, or nothing.
fn view_children(lines: &[Line], i: &mut usize, line: &Line) -> Result<Vec<ViewNode>, Error> {
    if *i < lines.len() && lines[*i].indent > line.indent {
        parse_view_block(lines, i, line)
    } else {
        Ok(Vec::new())
    }
}

fn parse_view_line(lines: &[Line], i: &mut usize) -> Result<ViewNode, Error> {
    let line = &lines[*i];
    let first = &line.tokens[0];
    let word = first.word().unwrap_or("");
    let mut c = Cursor::new(&line.tokens, line.number);
    c.next();
    *i += 1;
    match word {
        "openui" => {
            c.calls = false;
            let source = c.expr()?;
            c.expect_word("with")?;
            let mut parts = vec![c.type_name()?];
            while c.eat(&Tok::Comma) {
                parts.push(c.type_name()?);
            }
            c.end()?;
            Ok(ViewNode::OpenUi { source, parts })
        }
        "line" | "bar" if c.eat_word("chart") => {
            c.expect_word("of")?;
            let list = c.expr()?;
            c.end()?;
            let end = child_block_range(lines, *i, line.indent);
            if *i == end {
                return Err(tok_error(first, "a chart needs an `across` line and at least one series"));
            }
            let axis = &lines[*i];
            let mut axis_words = Cursor::new(&axis.tokens, axis.number);
            axis_words.expect_word("across")?;
            let across = axis_words.name("a field for the horizontal axis")?;
            axis_words.end()?;
            *i += 1;
            let mut series = Vec::new();
            while *i < end {
                let row = &lines[*i];
                if row.indent != axis.indent {
                    return Err(tok_error(&row.tokens[0], "indent chart series like the `across` line"));
                }
                let mut words = Cursor::new(&row.tokens, row.number);
                words.expect_word(word)?;
                words.calls = false;
                let label = words.expr()?;
                words.expect_word("with")?;
                let field = words.name("a numeric field for this series")?;
                words.end()?;
                series.push((label, field));
                *i += 1;
            }
            if series.is_empty() {
                return Err(tok_error(first, format!("a {word} chart needs at least one `{word}` series")));
            }
            Ok(ViewNode::Chart { bar: word == "bar", list, across, series })
        }
        "when" => {
            let (event, _) = c.word_any().map_err(|e| e.help("say what happens: `when clicked`, `when sent` or `when typed`"))?;
            c.end()?;
            let body = parse_block(lines, i, line, false)?;
            Ok(ViewNode::When { event, tok: first.clone(), body })
        }
        "disabled" if line.tokens.get(1).is_some_and(|t| t.is("when")) => {
            c.next();
            let cond = c.expr()?;
            c.end()?;
            Ok(ViewNode::Disabled { cond, tok: first.clone() })
        }
        "for" => {
            c.expect_word("each")?;
            let ty = c.type_expr()?;
            let (name, name_tok) = c.name("a name for each item")?;
            c.expect_word("in")?;
            let list = c.expr()?;
            c.end()?;
            let body = parse_view_block(lines, i, line)?;
            Ok(ViewNode::ForEach { ty, name, name_tok, list, body, tok: first.clone() })
        }
        "if" => {
            let cond = c.expr()?;
            c.end()?;
            let mut branches = vec![(cond, parse_view_block(lines, i, line)?)];
            let mut otherwise = None;
            while *i < lines.len() && lines[*i].indent == line.indent && lines[*i].tokens[0].is("else") {
                let else_line = &lines[*i];
                let mut c = Cursor::new(&else_line.tokens, else_line.number);
                c.next();
                *i += 1;
                if c.eat_word("if") {
                    let cond = c.expr()?;
                    c.end()?;
                    branches.push((cond, parse_view_block(lines, i, else_line)?));
                } else {
                    c.end()?;
                    otherwise = Some(parse_view_block(lines, i, else_line)?);
                    break;
                }
            }
            Ok(ViewNode::If { branches, otherwise, tok: first.clone() })
        }
        "else" => Err(tok_error(first, "`else` without an `if` above it")
            .help("put `else` directly below the block of an `if`, at the same indentation as the `if`")),
        "use" => {
            let (part, tok) = c.type_name().map_err(|e| e.help("write the name of a part: `use Menu`"))?;
            let given = c.given_fields()?;
            c.end()?;
            let end = child_block_range(lines, *i, line.indent);
            let mut handlers = Vec::new();
            let indent = lines.get(*i).map_or(0, |row| row.indent);
            while *i < end {
                let row = &lines[*i];
                if row.indent != indent || !row.tokens[0].is("when") {
                    return Err(tok_error(&row.tokens[0], format!("only a `when` event handler can be below `use {part}`"))
                        .help("write `when chosen Number id`, then indent what should happen"));
                }
                let mut words = Cursor::new(&row.tokens, row.number);
                words.next();
                let (event, tok) = words.name("the name of the part's event")?;
                let mut fields = words.typed_names("a name for the event value")?;
                words.end()?;
                if fields.len() != 1 {
                    return Err(tok_error(&tok, "a part event handler takes one value"));
                }
                let value = fields.pop().unwrap();
                *i += 1;
                let body = parse_block(lines, i, row, false)?;
                handlers.push(PartHandler { event, tok, value, body });
            }
            Ok(ViewNode::Use { part, tok, given, handlers })
        }
        "code" if line.example.is_some() => {
            let example = line.example.clone().expect("checked above");
            let mut file = None;
            if c.eat_word("with") {
                c.expect_word("file").map_err(|e| e.help("`code` only has a file: `code with file \"shop.mko\"`"))?;
                file = Some(c.fixed_text("the name of a file")?);
            }
            c.end()?;
            Ok(ViewNode::Code { tok: first.clone(), example, file })
        }
        _ if word.starts_with(|ch: char| ch.is_lowercase()) => {
            let mut content = None;
            if !c.done() && !c.peek().is_some_and(|t| t.is("with")) {
                // `with` after the content always starts the properties.
                c.calls = false;
                content = Some(c.expr()?);
                c.calls = true;
            }
            let mut to = None;
            if c.eat_word("to") {
                to = Some(c.type_name().map_err(|e| e.help("say which page: `link \"Next\" to Queries`; for an address, use `with href \"...\"`"))?);
            }
            let mut props = Vec::new();
            if c.eat_word("with") {
                loop {
                    let (name, tok) = c.name("a property, like `class`").map_err(|e| e.help("write `with class \"card\"` or `with placeholder \"Message\"`"))?;
                    let value = if name == "style" && to.is_none() {
                        let (w, wtok) = c.word_any().map_err(|e| e.help("write `with style primary`, `ghost` or `danger`"))?;
                        PropValue::Word(w, wtok)
                    } else {
                        // `with aria_pressed open is "x", title "y"`
                        c.calls = false;
                        let value = c.expr()?;
                        c.calls = true;
                        PropValue::Expr(value)
                    };
                    let when = if c.eat_word("when") { Some(c.expr()?) } else { None };
                    props.push(Prop { name, tok, value, when });
                    if !c.eat(&Tok::Comma) {
                        break;
                    }
                }
            }
            c.end()?;
            let children = view_children(lines, i, line)?;
            Ok(ViewNode::Element { tag: word.to_string(), tok: first.clone(), content, props, children, to })
        }
        _ => Err(tok_error(first, "this cannot start a line in `show`")
            .help("a line in `show` starts with something on the screen (`heading`, `button`...), `for each`, `if` or `when`")),
    }
}

/// An `if nothing` or `if it fails` that is not directly below its line.
fn stray_handler(line: &Line) -> Option<Error> {
    let kind = handler_kind(line)?;
    let first = &line.tokens[0];
    let what = match kind {
        "nothing" => "a `find`, `first of` or `last of` line",
        "it works" => "a `post` line",
        _ => "the line that can fail",
    };
    Some(
        Error::new(
            line.number,
            first.col,
            first.len,
            format!("this `if {kind}` is not directly below {what}"),
        )
        .help(format!(
            "move it right below {what}, indented one step more than that line"
        )),
    )
}

/// `nothing` for `if nothing`, `it fails` for `if it fails`.
fn handler_kind(line: &Line) -> Option<&'static str> {
    let t = &line.tokens;
    if !t[0].is("if") {
        return None;
    }
    if t.get(1).is_some_and(|t| t.is("nothing")) {
        Some("nothing")
    } else if t.get(1).is_some_and(|t| t.is("it")) && t.get(2).is_some_and(|t| t.is("fails")) {
        Some("it fails")
    } else if t.get(1).is_some_and(|t| t.is("it")) && t.get(2).is_some_and(|t| t.is("works")) {
        Some("it works")
    } else {
        None
    }
}

/// The lines of a query block, below `List of Text latest =`.
fn parse_query(lines: &[Line], i: &mut usize, parent: &Line) -> Result<Expr, Error> {
    let end = child_block_range(lines, *i, parent.indent);
    let eq = parent.tokens.last().unwrap();
    if end == *i {
        return Err(
            Error::new(parent.number, eq.col, eq.len, "there is no value after `=`").help(
                "write a value after `=`, or a query below it, indented, starting with `from`",
            ),
        );
    }
    let (source, steps) = query_lines(lines, i, end)?;
    if steps.is_empty() {
        return Err(Error::new(parent.number, eq.col, eq.len, "this query only has `from`")
            .help("add a step like `where ...`, `sort by ...` or `take 10`; or write the list directly after `=`"));
    }
    Ok(Expr {
        tok: source.tok.clone(),
        kind: ExprKind::Query(Box::new(source), steps),
    })
}

/// `from messages`, and the steps until `end`. There is at least one line.
fn query_lines(lines: &[Line], i: &mut usize, end: usize) -> Result<(Expr, Vec<Step>), Error> {
    let mut indent = lines[*i].indent;
    let mut source = None;
    let mut steps = Vec::new();
    while *i < end {
        let line = &lines[*i];
        *i += 1;
        if line.indent != indent {
            if let Some(e) = stray_handler(line) {
                return Err(e);
            }
            return Err(Error::new(
                line.number,
                1,
                line.indent.max(1),
                "this line is indented differently from the lines above it",
            )
            .help(format!(
                "use {indent} spaces, like the other lines of this query"
            )));
        }
        let first = &line.tokens[0];
        let word = first.word().unwrap_or("");
        let mut c = Cursor::new(&line.tokens, line.number);
        c.next();
        if source.is_none() {
            if word != "from" {
                return Err(Error::new(
                    line.number,
                    first.col,
                    first.len,
                    "a query starts with `from`",
                )
                .help("say which list the query starts from: `from messages`"));
            }
            let list = c.value()?;
            if c.eat_word("as") {
                let (name, tok) = c.name("a name for each item")?;
                steps.push(Step { tok: tok.clone(), kind: StepKind::Alias(name, tok) });
                if let Some(next) = lines.get(*i).filter(|_| *i < end) {
                    indent = indent.max(next.indent);
                }
            }
            c.end()?;
            source = Some(list);
            continue;
        }
        let kind = match word {
            "from" => {
                return Err(Error::new(
                    line.number,
                    first.col,
                    first.len,
                    "a query has only one `from`",
                )
                .help("to combine two lists, make a list of both first"));
            }
            "match" => {
                let optional = c.eat_word("if");
                if optional {
                    c.expect_word("found")?;
                }
                let list = c.value()?;
                c.expect_word("as")?;
                let (name, name_tok) = c.name("a name for each matching item")?;
                c.expect_word("where")?;
                StepKind::Match { list, name, name_tok, condition: c.expr()?, optional }
            }
            "where" => StepKind::Where(c.expr()?),
            "sort" => {
                c.expect_word("by")?;
                let key = c.value()?;
                let order = if c.eat(&Tok::Comma) {
                    let at = c.peek().cloned();
                    let mut words = Vec::new();
                    while let Some(t) = c.peek() {
                        words.push(t.word().unwrap_or("?").to_string());
                        c.next();
                    }
                    let said = words.join(" ");
                    let all = [
                        Order::NewestFirst,
                        Order::OldestFirst,
                        Order::HighestFirst,
                        Order::LowestFirst,
                        Order::AToZ,
                        Order::ZToA,
                    ];
                    match (all.into_iter().find(|o| o.words() == said), at) {
                        (Some(o), Some(t)) => Some((o, t)),
                        (_, at) => {
                            let (col, len) =
                                at.map(|t| (t.col, t.len)).unwrap_or((first.col, first.len));
                            let e = Error::new(
                                line.number,
                                col,
                                len,
                                format!("`{said}` is not a way to sort"),
                            );
                            let names: Vec<&str> = all.iter().map(|o| o.words()).collect();
                            return Err(match closest(&said, names.iter().copied()) {
                                Some(s) => e.help(format!("did you mean `{s}`?")),
                                None => e.help("write `newest first`, `oldest first`, `highest first`, `lowest first`, `a to z` or `z to a`"),
                            });
                        }
                    }
                } else {
                    None
                };
                StepKind::Sort(key, order)
            }
            "take" => StepKind::Take(c.value()?),
            "skip" => StepKind::Skip(c.value()?),
            "select" => StepKind::Select(c.expr()?),
            "distinct" => StepKind::Distinct,
            "group" => {
                c.expect_word("by")?;
                let mut by = vec![c.value()?];
                let wrong = |message: &str| Error::new(line.number, first.col, first.len, message);
                while c.eat(&Tok::Comma) {
                    by.push(c.value()?);
                }
                c.end()?;
                let Some(next) = lines[*i..end].first().filter(|l| l.indent == indent && l.tokens[0].is("select")) else {
                    return Err(wrong("after `group by`, the next line is a `select`").help(
                        "say what you want to know of each group, like `select new ColourCount with colour colour, pens count of group`",
                    ));
                };
                *i += 1;
                c = Cursor::new(&next.tokens, next.number);
                c.next();
                StepKind::Group(by, c.expr()?)
            }
            _ => {
                let e = Error::new(
                    line.number,
                    first.col,
                    first.len,
                    format!("`{word}` is not a step of a query"),
                );
                return Err(match closest(word, STEP_WORDS.iter().copied()) {
                    Some(s) => e.help(format!("did you mean `{s}`?")),
                    None => e.help("a query line starts with `match`, `where`, `sort by`, `take`, `skip`, `select`, `group by` or `distinct`"),
                });
            }
        };
        c.end()?;
        steps.push(Step {
            kind,
            tok: first.clone(),
        });
    }
    Ok((source.unwrap(), steps))
}

fn parse_statement(lines: &[Line], i: &mut usize, in_function: bool) -> Result<Stmt, Error> {
    let line = &lines[*i];
    let toks = &line.tokens;
    let first = &toks[0];
    let mut c = Cursor::new(toks, line.number);
    let word = first.word().unwrap_or("");
    *i += 1;

    match word {
        "if" => {
            if let Some(kind) = handler_kind(line) {
                let place = match kind {
                    "nothing" => {
                        "directly below a `find`, `first of` or `last of` line, indented one step"
                    }
                    "it works" => "directly below a `post` line, indented one step",
                    _ => {
                        "directly below a line that can fail, indented one step; or below a `try` block, at the same indentation as `try`"
                    }
                };
                return Err(Error::new(
                    line.number,
                    first.col,
                    first.len,
                    format!("this `if {kind}` does not belong to anything"),
                )
                .help(format!("put it {place}")));
            }
            c.next();
            let cond = c.expr()?;
            c.end()?;
            let mut branches = vec![(cond, parse_block(lines, i, line, in_function)?)];
            let mut otherwise = None;
            while *i < lines.len()
                && lines[*i].indent == line.indent
                && lines[*i].tokens[0].is("else")
            {
                let else_line = &lines[*i];
                let mut c = Cursor::new(&else_line.tokens, else_line.number);
                c.next();
                *i += 1;
                if c.eat_word("if") {
                    let cond = c.expr()?;
                    c.end()?;
                    branches.push((cond, parse_block(lines, i, else_line, in_function)?));
                } else {
                    c.end()?;
                    otherwise = Some(parse_block(lines, i, else_line, in_function)?);
                    break;
                }
            }
            Ok(Stmt::If {
                branches,
                otherwise,
                tok: first.clone(),
            })
        }
        "else" => Err(Error::new(
            line.number,
            first.col,
            first.len,
            "`else` without an `if` above it",
        )
        .help(
            "put `else` directly below the block of an `if`, at the same indentation as the `if`",
        )),
        "for" => {
            c.next();
            c.expect_word("each")?;
            let ty = c.type_expr()?;
            let (name, name_tok) = c.name("a name for each item")?;
            c.expect_word("in")?;
            let list = c.expr()?;
            c.end()?;
            let body = parse_block(lines, i, line, in_function)?;
            Ok(Stmt::ForEach {
                ty,
                name,
                name_tok,
                list,
                body,
                tok: first.clone(),
            })
        }
        "fake" if second_is_type(line) => {
            Ok(Stmt::Test(TestStep::Fake(fakes::parse_fake(lines, i, line)?)))
        }
        "print" => {
            c.next();
            let value = c.expr()?;
            c.end()?;
            Ok(Stmt::Print {
                value,
                tok: first.clone(),
            })
        }
        "set" => {
            c.next();
            let target = c.value()?;
            c.expect_word("to")?;
            let value = c.expr()?;
            c.end()?;
            Ok(Stmt::Set {
                target,
                value,
                tok: first.clone(),
            })
        }
        "from" if toks.get(1).is_some_and(|t| !t.is("with") && t.tok != Tok::Equals) => changes::parse_change(lines, i, line),
        "add" => {
            c.next();
            let mut items = vec![c.value()?];
            while c.eat(&Tok::Comma) {
                items.push(c.value()?);
            }
            if c.peek()
                .is_some_and(|t| matches!(t.tok, Tok::Plus | Tok::Minus | Tok::Times))
            {
                return Err(c.error("`add` takes a value, not a calculation")
                    .help("work it out on its own line first: `Number square = n * n`, then `add square to ...`"));
            }
            c.expect_word("to")?;
            let list = c.value()?;
            c.end()?;
            Ok(Stmt::Add {
                items,
                list,
                stored: false,
                tok: first.clone(),
            })
        }
        "remove" => {
            c.next();
            let item = c.value()?;
            c.expect_word("from")?;
            let list = c.value()?;
            c.end()?;
            Ok(Stmt::Remove {
                item,
                list,
                tok: first.clone(),
            })
        }
        // `log with 1` is still a call to your own function.
        "log" if toks.get(1).is_some_and(|t| t.is("in") || t.is("out")) => {
            c.next();
            let user = if c.eat_word("in") {
                Some(c.value()?)
            } else {
                c.next();
                None
            };
            c.end()?;
            Ok(Stmt::Log { user, tok: first.clone() })
        }
        "log" if toks.get(1).is_some_and(|t| !t.is("with") && t.tok != Tok::Equals) => {
            c.next();
            let level = if c.eat_word("warning") {
                NoteLevel::Warning
            } else if toks[1].is("error") {
                // `log error` alone shows the `error` of `if it fails`.
                if toks.len() > 2 {
                    c.next();
                }
                NoteLevel::Error
            } else {
                c.eat_word("info");
                NoteLevel::Info
            };
            let value = c.expr()?;
            c.end().map_err(|e| e.help("for the log, put a text between quotes: `log \"Hello {name}\"`. For who it is: `log in user` or `log out`"))?;
            Ok(Stmt::Note { level, value, tok: first.clone() })
        }
        // A function can be called `update` too.
        "update" if toks.get(1).is_some_and(|t| !t.is("with") && t.tok != Tok::Equals) => {
            c.next();
            let item = c.value()?;
            c.expect_word("in")?;
            let list = c.value()?;
            c.end()?;
            Ok(Stmt::Update {
                item,
                list,
                tok: first.clone(),
            })
        }
        "return" => {
            c.next();
            let value = if c.done() { None } else { Some(c.expr()?) };
            c.end()?;
            Ok(Stmt::Return {
                value,
                tok: first.clone(),
            })
        }
        "stop" => {
            c.next();
            c.end()?;
            Ok(Stmt::Stop { tok: first.clone() })
        }
        "repeat" => {
            c.next();
            let count = c.expr()?;
            c.expect_word("times")
                .map_err(|e| e.help("write `repeat 10 times`, with the block below it"))?;
            let counter = if c.eat_word("with") {
                let ty = c.type_expr()?;
                let (name, name_tok) = c.name("a name for the counter")?;
                Some((ty, name, name_tok))
            } else {
                None
            };
            c.end()?;
            let body = parse_block(lines, i, line, in_function)?;
            Ok(Stmt::Repeat {
                count,
                counter,
                body,
                tok: first.clone(),
            })
        }
        // `at with 1` is still a call to your own function.
        "at" if toks.get(1).is_some_and(|t| t.is("the") || t.is("same")) => {
            c.next();
            for word in ["the", "same", "time"] {
                c.expect_word(word)
                    .map_err(|e| e.help("write `at the same time`, with the lines below it, indented"))?;
            }
            c.end()?;
            let body = parse_block(lines, i, line, in_function)?;
            for stmt in &body {
                if !matches!(stmt, Stmt::Let { .. } | Stmt::Call { .. } | Stmt::Post { .. }) {
                    let at = crate::compiler::stmt_tok(stmt);
                    return Err(tok_error(at, "this line does not fit in `at the same time`")
                        .help("every line here makes a value or calls a function: `Weather weather = load \"...\"`; put the rest in a function, or below the block"));
                }
            }
            if body.len() < 2 {
                return Err(tok_error(first, "there is only one line in this block")
                    .help("add another line that can run at the same time, or remove `at the same time`"));
            }
            Ok(Stmt::Together { body, tok: first.clone() })
        }
        "try" => {
            c.next();
            c.end()?;
            let body = parse_block(lines, i, line, in_function)?;
            let below = lines.get(*i);
            match below {
                Some(b) if b.indent == line.indent && handler_kind(b) == Some("it fails") => {
                    if b.tokens.len() > 3 {
                        let extra = &b.tokens[3];
                        return Err(Error::new(b.number, extra.col, extra.len, "`if it fails` stands on its own line")
                            .help("put what should happen on the lines below it, indented"));
                    }
                    *i += 1;
                    let handler = parse_block(lines, i, b, in_function)?;
                    Ok(Stmt::Try { body, fails: (b.tokens[0].clone(), handler), tok: first.clone() })
                }
                _ => Err(Error::new(line.number, first.col, first.len, "a `try` block needs an `if it fails` block below it")
                    .help("write `if it fails` below the try block, at the same indentation as `try`, with what to do then")),
            }
        }
        // `send with 1` is still a call to your own function.
        "announce" | "send" if toks.get(1).is_some_and(|t| !t.is("with") && t.tok != Tok::Equals) => {
            c.next();
            let value = c.value()?;
            let event = if word == "send" && c.eat_word("to") {
                Some(c.name("the name of an event")?)
            } else {
                None
            };
            c.end()?;
            let tok = first.clone();
            if word == "send" {
                return Ok(Stmt::Send { value, event, tok });
            }
            let ExprKind::New(event, ..) = &value.kind else {
                return Err(tok_error(&value.tok, "`announce` needs a new event")
                    .help("write `announce new MessageSent with message message`"));
            };
            Ok(Stmt::Announce {
                event: event.clone(),
                value,
                tok,
            })
        }
        "post" => {
            c.next();
            let value = c.value()?;
            c.expect_word("to")
                .map_err(|e| e.help("write `post <value> to \"/api/...\"`"))?;
            let url = c.value()?;
            c.end()?;
            let mut works = None;
            let mut fails = None;
            while let Some(b) = lines.get(*i) {
                if b.indent <= line.indent {
                    break;
                }
                let Some(kind) = handler_kind(b) else { break };
                let slot = match kind {
                    "it works" => &mut works,
                    "it fails" => &mut fails,
                    _ => {
                        return Err(tok_error(&b.tokens[0], "`post` cannot find nothing")
                            .help("below `post` you can write `if it works` and `if it fails`"));
                    }
                };
                if slot.is_some() {
                    return Err(tok_error(
                        &b.tokens[0],
                        format!("there is already an `if {kind}` block below this `post`"),
                    ));
                }
                if b.tokens.len() > 3 {
                    let extra = &b.tokens[3];
                    return Err(
                        tok_error(extra, format!("`if {kind}` stands on its own line"))
                            .help("put what should happen on the lines below it, indented"),
                    );
                }
                *i += 1;
                let block = parse_block(lines, i, b, in_function)?;
                *slot = Some((b.tokens[0].clone(), block));
            }
            Ok(Stmt::Post {
                value,
                url,
                tok: first.clone(),
                works,
                fails,
            })
        }
        "reload" => {
            c.next();
            let (name, name_tok) = c.name("the name of something made with `load`")?;
            c.end()?;
            Ok(Stmt::Reload {
                name,
                name_tok,
                tok: first.clone(),
            })
        }
        "page" | "part" | "show" | "listen" if word != "part" || second_is_type(line) => Err(tok_error(
            first,
            format!("`{word}` cannot be inside another block"),
        )
        .help(format!("move `{word}` to the left edge of the page file"))),
        "fail" => {
            c.next();
            let message = if c.done() { None } else { Some(c.expr()?) };
            c.end()?;
            Ok(Stmt::Fail {
                message,
                tok: first.clone(),
            })
        }
        "class" => Err(Error::new(
            line.number,
            first.col,
            first.len,
            "a `class` cannot be inside another block",
        )
        .help("move this `class` to the left edge of the file")),
        "check" => parse_check(lines, i, line, in_function),
        "otherwise" => Err(tok_error(first, "`otherwise` without a `check` above it")
            .help("`otherwise` is the last block below `check`; after an `if`, write `else`")),
        "type" | "choice" | "function" => Err(Error::new(
            line.number,
            first.col,
            first.len,
            format!("a `{word}` cannot be inside another block"),
        )
        .help(format!("move this `{word}` to the left edge of the file"))),
        _ if word.starts_with(|ch: char| ch.is_uppercase()) => {
            // `Type name = value`
            let ty = c.type_expr()?;
            let (name, tok) = c.name("a name")?;
            c.expect(&Tok::Equals, "`=` and a value")?;
            if c.done() {
                // `List of Text latest =` with a query block below.
                let value = parse_query(lines, i, line)?;
                return Ok(Stmt::Let {
                    ty,
                    name,
                    tok,
                    value,
                    nothing: None,
                    fails: None,
                });
            }
            let value = c.expr()?;
            c.end()?;
            // `find` can find nothing, a function can fail: a block below may say what to do then.
            let (nothing, fails) = handler_below(lines, i, line, in_function)?;
            Ok(Stmt::Let {
                ty,
                name,
                tok,
                value,
                nothing,
                fails,
            })
        }
        _ => {
            if toks.get(1).is_some_and(|t| t.tok == Tok::Equals) {
                return Err(Error::new(line.number, first.col, first.len, format!("`{word}` needs a type in front of it"))
                    .help(format!("to make a new value, write the type first: `Text {word} = ...`; to change an existing one, write `set {word} to ...`")));
            }
            if word.is_empty() {
                return Err(Error::new(
                    line.number,
                    first.col,
                    first.len,
                    "a line cannot start with this",
                )
                .help("start with a word like `print`, `if`, `set` or a type like `Text`"));
            }
            let expr = c.expr()?;
            if !c.done() {
                return Err(unknown_start(line, first));
            }
            match &expr.kind {
                ExprKind::Call(..)
                | ExprKind::Run(..)
                | ExprKind::Load(_)
                | ExprKind::Send(..)
                | ExprKind::Name(_)
                | ExprKind::Method(..)
                | ExprKind::Field(..) => {
                    let (nothing, fails) = handler_below(lines, i, line, in_function)?;
                    if let Some((t, _)) = nothing {
                        return Err(Error::new(t.line, t.col, 10, "this line can never be nothing")
                            .help("`if nothing` is only for `find`, `first of` and `last of`; remove this block"));
                    }
                    Ok(Stmt::Call { expr, fails })
                }
                _ => Err(unknown_start(line, first)),
            }
        }
    }
}

fn unknown_start(line: &Line, first: &Token) -> Error {
    let word = first.word().unwrap_or("");
    let err = Error::new(
        line.number,
        first.col,
        first.len,
        format!("unknown word `{word}`"),
    );
    match closest(word, STATEMENT_WORDS.iter().copied()) {
        Some(s) => err.help(format!("did you mean `{s}`?")),
        None => err.help("a line starts with `print`, `if`, `for each`, `set`, `add`, `remove`, `update`, `return`, a type, or a function name"),
    }
}

// ----------------------------------------------------------------------
// Expressions
// ----------------------------------------------------------------------

struct Cursor<'a> {
    toks: &'a [Token],
    pos: usize,
    line: usize,
    /// `name with ...` is a call. Off for the content of an element in `show`,
    /// where `with` starts the properties.
    calls: bool,
    /// How many values we are inside of.
    deep: usize,
}

/// Nobody can read more than this, and it must not break on words from outside.
const DEEPEST: usize = 30;

impl<'a> Cursor<'a> {
    fn new(toks: &'a [Token], line: usize) -> Self {
        Cursor {
            toks,
            pos: 0,
            line,
            calls: true,
            deep: 0,
        }
    }

    fn deeper(&mut self, read: fn(&mut Self) -> Result<Expr, Error>) -> Result<Expr, Error> {
        if self.deep == DEEPEST {
            return Err(self.error("there are too many things inside each other here"));
        }
        self.deep += 1;
        let read = read(self);
        self.deep -= 1;
        read
    }

    fn peek(&self) -> Option<&'a Token> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<&'a Token> {
        let t = self.toks.get(self.pos);
        self.pos += 1;
        t
    }

    fn done(&self) -> bool {
        self.pos >= self.toks.len()
    }

    fn here(&self) -> (usize, usize) {
        match self.peek() {
            Some(t) => (t.col, t.len),
            None => self
                .toks
                .last()
                .map(|t| (t.col + t.len, 1))
                .unwrap_or((1, 1)),
        }
    }

    fn error(&self, message: impl Into<String>) -> Error {
        let (col, len) = self.here();
        Error::new(self.line, col, len, message)
    }

    fn end(&self) -> Result<(), Error> {
        match self.peek() {
            None => Ok(()),
            Some(t) => Err(Error::new(
                self.line,
                t.col,
                t.len,
                "unexpected words at the end of this line",
            )
            .help(
                "Marteko does one thing per line; remove these words or put them on their own line",
            )),
        }
    }

    fn eat(&mut self, tok: &Tok) -> bool {
        if self.peek().is_some_and(|t| &t.tok == tok) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn eat_word(&mut self, word: &str) -> bool {
        if self.peek().is_some_and(|t| t.is(word)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, tok: &Tok, what: &str) -> Result<(), Error> {
        if self.eat(tok) {
            Ok(())
        } else {
            Err(self.error(format!("expected {what} here")))
        }
    }

    fn expect_word(&mut self, word: &str) -> Result<(), Error> {
        if self.eat_word(word) {
            Ok(())
        } else {
            Err(self.error(format!("expected `{word}` here")))
        }
    }

    fn word_any(&mut self) -> Result<(String, Token), Error> {
        match self.peek() {
            Some(t) if t.word().is_some() => {
                self.pos += 1;
                Ok((t.word().unwrap().to_string(), t.clone()))
            }
            _ => Err(self.error("expected a word here")),
        }
    }

    /// A lowercase name.
    fn name(&mut self, what: &str) -> Result<(String, Token), Error> {
        match self.peek() {
            Some(t) if t.word().is_some_and(|w| RESERVED.contains(&w)) => {
                let w = t.word().unwrap();
                Err(self
                    .error(format!("`{w}` is a Marteko word, so it cannot be a name"))
                    .help(format!(
                        "pick another name, like `{w}_item` or a word that says what it holds"
                    )))
            }
            Some(t)
                if t.word()
                    .is_some_and(|w| w.starts_with(|c: char| c.is_lowercase() || c == '_')) =>
            {
                self.pos += 1;
                Ok((t.word().unwrap().to_string(), t.clone()))
            }
            Some(t) if t.word().is_some() => {
                Err(self.error(format!("expected {what} here")).help(format!(
                    "names start with a lowercase letter: `{}`",
                    lower_first(t.word().unwrap())
                )))
            }
            _ => Err(self.error(format!("expected {what} here"))),
        }
    }

    /// The name of a function of a contract or an `api`.
    fn function(&mut self, what: &str) -> Result<(String, Token), Error> {
        match self.peek() {
            Some(t) if OF_AN_API.iter().any(|w| t.is(w)) => self.word_any(),
            _ => self.name(what),
        }
    }

    /// An uppercase type name.
    fn type_name(&mut self) -> Result<(String, Token), Error> {
        match self.peek() {
            Some(t)
                if t.word()
                    .is_some_and(|w| w.starts_with(|c: char| c.is_uppercase())) =>
            {
                self.pos += 1;
                Ok((t.word().unwrap().to_string(), t.clone()))
            }
            Some(t) if t.word().is_some() => Err(self.error("expected a type here").help(format!(
                "types start with a capital letter: `{}`",
                upper_first(t.word().unwrap())
            ))),
            _ => Err(self.error("expected a type here, like `Text` or `Number`")),
        }
    }

    fn type_expr(&mut self) -> Result<TypeExpr, Error> {
        let mut words = Vec::new();
        let mut link = TypeLink::Start;
        loop {
            let (name, tok) = self.type_name()?;
            let list = name == "List";
            words.push((link, name, tok));
            link = if self.eat_word("of") {
                TypeLink::Of
            } else if list {
                return Err(self
                    .error("expected `of` here")
                    .help("write `List of Channel`"));
            } else if words.len() > 1 && self.eat_word("and") {
                TypeLink::And
            } else {
                return Ok(TypeExpr { words });
            };
        }
    }

    /// `Id channel, NewMessage sent`, after a label.
    fn typed_names(&mut self, what: &str) -> Result<Vec<Field>, Error> {
        let mut fields = Vec::new();
        loop {
            let ty = self.type_expr()?;
            let (name, tok) = self.name(what)?;
            fields.push(Field {
                ty,
                name,
                tok,
                optional: false,
                comment: String::new(),
                rules: Vec::new(),
            });
            if !self.eat(&Tok::Comma) {
                return Ok(fields);
            }
        }
    }

    /// An address template contains literal text and named inputs.
    fn address_parts(&mut self) -> Result<(Vec<PathPart>, Token), Error> {
        let Some((tok, Tok::Str(parts))) = self.peek().map(|t| (t.clone(), &t.tok)) else {
            return Err(self.error("expected an address in quotes"));
        };
        let mut path = Vec::new();
        for part in parts {
            path.push(match part {
                StrPart::Text(text) => PathPart::Text(text.clone()),
                StrPart::Expr(tokens) => {
                    let mut inner = Cursor::new(tokens, tok.line);
                    let (name, tok) = inner.name("the name of an input")?;
                    inner.end().map_err(|e| e.help("between { and } is only the name of an input, like `{id}`"))?;
                    PathPart::Input(name, tok)
                }
            });
        }
        self.next();
        Ok((path, tok))
    }

    /// A text without values in it.
    fn fixed_text(&mut self, what: &str) -> Result<(String, Token), Error> {
        match self.peek() {
            Some(t) if let Tok::Str(parts) = &t.tok => match parts.as_slice() {
                [StrPart::Text(text)] => {
                    self.next();
                    Ok((text.clone(), t.clone()))
                }
                _ => Err(tok_error(t, "this must be a fixed text, without `{...}`")),
            },
            _ => Err(self.error(format!("expected {what}, in quotes"))),
        }
    }

    /// `with id 1, name "general"`, or nothing.
    fn given_fields(&mut self) -> Result<Vec<(String, Token, Expr)>, Error> {
        let mut fields = Vec::new();
        if !self.eat_word("with") {
            return Ok(fields);
        }
        loop {
            let (name, tok) = self.name("a field name").map_err(|e| {
                e.help("give each value its field name: `new Channel with id 1, name \"general\"`")
            })?;
            if self.peek().is_some_and(|t| t.is("list")) {
                return Err(self.error("a list inside `new` must be made on its own line first")
                    .help(format!("write `List of ... {name} = list ...` above this line, then `{name} {name}` here")));
            }
            let value = self.value()?;
            fields.push((name, tok, value));
            // `list new A with x 1, new A with x 2` or `..., Dot`: the comma
            // belongs to the list (field names start with a lowercase letter).
            let next_is_new = self.toks.get(self.pos + 1).is_some_and(|t| {
                t.is("new")
                    || t.word()
                        .is_some_and(|w| w.starts_with(|c: char| c.is_uppercase()))
            });
            if next_is_new || !self.eat(&Tok::Comma) {
                return Ok(fields);
            }
        }
    }

    /// `of Item`, or `of Left and Right`, after the name of something new.
    fn type_params(&mut self) -> Result<TypeParams, Error> {
        let mut params = Vec::new();
        if self.eat_word("of") {
            loop {
                params.push(self.type_name().map_err(|e| {
                    e.help("a name that stands for any type, with a capital letter: `of Item`")
                })?);
                if !self.eat_word("and") {
                    break;
                }
            }
        }
        Ok(params)
    }

    // or := and ("or" and)*
    fn expr(&mut self) -> Result<Expr, Error> {
        let mut left = self.and()?;
        while self.peek().is_some_and(|t| t.is("or")) {
            let tok = self.next().unwrap().clone();
            let right = self.and()?;
            left = Expr {
                kind: ExprKind::Or(Box::new(left), Box::new(right)),
                tok,
            };
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<Expr, Error> {
        let mut left = self.not()?;
        while self.peek().is_some_and(|t| t.is("and")) {
            let tok = self.next().unwrap().clone();
            let right = self.not()?;
            left = Expr {
                kind: ExprKind::And(Box::new(left), Box::new(right)),
                tok,
            };
        }
        Ok(left)
    }

    fn not(&mut self) -> Result<Expr, Error> {
        if self.peek().is_some_and(|t| t.is("not")) {
            let tok = self.next().unwrap().clone();
            let inner = self.deeper(Self::not)?;
            return Ok(Expr {
                kind: ExprKind::Not(Box::new(inner)),
                tok,
            });
        }
        self.compare()
    }

    // sum := product (("+" | "-") product)*
    fn sum(&mut self) -> Result<Expr, Error> {
        let mut left = self.product()?;
        loop {
            let op = match self.peek().map(|t| &t.tok) {
                Some(Tok::Plus) => MathOp::Plus,
                Some(Tok::Minus) => MathOp::Minus,
                _ => return Ok(left),
            };
            let tok = self.next().unwrap().clone();
            let right = self.product()?;
            left = Expr {
                kind: ExprKind::Math(op, Box::new(left), Box::new(right)),
                tok,
            };
        }
    }

    // product := value ("*" value)*
    fn product(&mut self) -> Result<Expr, Error> {
        let mut left = self.value()?;
        loop {
            let op = match self.peek().map(|t| &t.tok) {
                Some(Tok::Times) => MathOp::Times,
                Some(Tok::Slash) => MathOp::Divide,
                _ => return Ok(left),
            };
            let tok = self.next().unwrap().clone();
            let right = self.value()?;
            left = Expr {
                kind: ExprKind::Math(op, Box::new(left), Box::new(right)),
                tok,
            };
        }
    }

    fn compare(&mut self) -> Result<Expr, Error> {
        let left = self.sum()?;
        let Some(t) = self.peek() else {
            return Ok(left);
        };
        let tok = t.clone();
        let wrap = |kind| {
            Ok(Expr {
                kind,
                tok: left.tok.clone(),
            })
        };
        let word = t.word().unwrap_or("");
        match word {
            "is" => {
                self.next();
                let negated = self.eat_word("not");
                if self.eat_word("empty") {
                    return wrap(ExprKind::IsEmpty(Box::new(left.clone()), negated));
                }
                // `shape is a Circle`: `a` or `an`, then a case.
                if self.peek().is_some_and(|t| t.is("a") || t.is("an"))
                    && self.toks.get(self.pos + 1).is_some_and(|t| {
                        t.word()
                            .is_some_and(|w| w.starts_with(|c: char| c.is_uppercase()))
                    })
                {
                    self.next();
                    let (case, _) = self.type_name()?;
                    return wrap(ExprKind::IsCase(Box::new(left.clone()), case, negated));
                }
                let op = if self.eat_word("more") {
                    self.expect_word("than")?;
                    Cmp::MoreThan
                } else if self.eat_word("less") {
                    self.expect_word("than")?;
                    Cmp::LessThan
                } else if self.eat_word("at") {
                    if self.eat_word("least") {
                        Cmp::AtLeast
                    } else {
                        self.expect_word("most")
                            .map_err(|e| e.help("write `is at least` or `is at most`"))?;
                        Cmp::AtMost
                    }
                } else if negated {
                    Cmp::IsNot
                } else {
                    Cmp::Is
                };
                if negated && op != Cmp::IsNot {
                    return Err(Error::new(
                        self.line,
                        tok.col,
                        tok.len,
                        "`is not` cannot be combined with this comparison",
                    )
                    .help("turn it around: `is not more than 5` is `is at most 5`"));
                }
                let right = self.sum()?;
                wrap(ExprKind::Compare(
                    op,
                    Box::new(left.clone()),
                    Box::new(right),
                ))
            }
            "contains" => {
                self.next();
                let right = self.value()?;
                wrap(ExprKind::Compare(
                    Cmp::Contains,
                    Box::new(left.clone()),
                    Box::new(right),
                ))
            }
            "starts" | "ends" => {
                self.next();
                self.expect_word("with")?;
                let right = self.value()?;
                let op = if word == "starts" {
                    Cmp::StartsWith
                } else {
                    Cmp::EndsWith
                };
                wrap(ExprKind::Compare(
                    op,
                    Box::new(left.clone()),
                    Box::new(right),
                ))
            }
            "has" => {
                self.next();
                self.expect_word("no")?;
                self.expect_word("items")?;
                wrap(ExprKind::HasNoItems(Box::new(left.clone())))
            }
            _ => Ok(left),
        }
    }

    /// After `post`: is there a value, or is `post` a name?
    fn sends_something(&self) -> bool {
        self.peek().is_some_and(|t| match &t.tok {
            Tok::Word(w) => !STOP_WORDS.contains(&w.as_str()) && w.starts_with(char::is_lowercase),
            Tok::Str(_) | Tok::Number(_) | Tok::Decimal(_) => true,
            _ => false,
        })
    }

    fn value(&mut self) -> Result<Expr, Error> {
        self.deeper(Self::one_value)
    }

    fn one_value(&mut self) -> Result<Expr, Error> {
        let Some(t) = self.next() else {
            return Err(self.error("expected a value here"));
        };
        let tok = t.clone();
        let expr = |kind| {
            Ok(Expr {
                kind,
                tok: tok.clone(),
            })
        };
        match &t.tok {
            Tok::Number(n) => expr(ExprKind::Number(*n)),
            Tok::Decimal(d) => expr(ExprKind::Decimal(*d)),
            Tok::Minus if matches!(self.peek().map(|t| &t.tok), Some(Tok::Decimal(_))) => {
                let Some(Tok::Decimal(d)) = self.next().map(|t| &t.tok) else {
                    unreachable!()
                };
                expr(ExprKind::Decimal(-d))
            }
            Tok::Minus if matches!(self.peek().map(|t| &t.tok), Some(Tok::Number(_))) => {
                let Some(Tok::Number(n)) = self.next().map(|t| &t.tok) else {
                    unreachable!()
                };
                expr(ExprKind::Number(-n))
            }
            Tok::Str(parts) => {
                let mut out = Vec::new();
                for part in parts {
                    match part {
                        StrPart::Text(s) => out.push(TextPart::Lit(s.clone())),
                        StrPart::Expr(toks) => {
                            let mut inner = Cursor::new(toks, self.line);
                            let e = inner.expr()?;
                            inner.end()?;
                            out.push(TextPart::Expr(e));
                        }
                    }
                }
                expr(ExprKind::Text(out))
            }
            Tok::Word(w) => match w.as_str() {
                "true" => expr(ExprKind::Bool(true)),
                "false" => expr(ExprKind::Bool(false)),
                "in" => {
                    // `in channel name`: a value, then fields.
                    let (base, base_tok) = self.name("a name after `in`")?;
                    let mut e = Expr {
                        kind: ExprKind::Name(base),
                        tok: base_tok,
                    };
                    while let Some(next) = self.peek() {
                        match next.word() {
                            Some(f)
                                if !STOP_WORDS.contains(&f)
                                    && f.starts_with(|c: char| c.is_lowercase()) =>
                            {
                                let ftok = self.next().unwrap().clone();
                                if self.calls && self.eat_word("with") {
                                    // `in book open with 4, "random"`
                                    let mut args = vec![self.value()?];
                                    while self.eat(&Tok::Comma) {
                                        args.push(self.value()?);
                                    }
                                    return Ok(Expr {
                                        kind: ExprKind::Method(Box::new(e), f.to_string(), args),
                                        tok: ftok,
                                    });
                                }
                                e = Expr {
                                    kind: ExprKind::Field(Box::new(e), f.to_string()),
                                    tok: ftok,
                                };
                            }
                            _ => break,
                        }
                    }
                    Ok(e)
                }
                "next" if self.peek().is_some_and(|t| t.is("id"))
                    && self.toks.get(self.pos + 1).is_some_and(|t| t.is("of")) =>
                {
                    self.next();
                    self.next();
                    let list = Box::new(self.value()?);
                    expr(ExprKind::NextId(list))
                }
                "highest" | "lowest" | "average" if self.eat_word("of") => {
                    let value = Box::new(self.value()?);
                    if self.eat_word("in") {
                        let list = Box::new(self.value()?);
                        expr(ExprKind::Aggregate(w.clone(), value, list))
                    } else {
                        expr(ExprKind::Field(value, w.clone()))
                    }
                }
                "count" | "first" | "last" if self.peek().is_some_and(|t| t.is("of")) => {
                    self.next();
                    let inner = Box::new(self.value()?);
                    if w == "count" && self.eat_word("where") {
                        let cond = self.expr()?;
                        return expr(ExprKind::CountWhere(inner, Box::new(cond)));
                    }
                    expr(match w.as_str() {
                        "count" => ExprKind::Count(inner),
                        "first" => ExprKind::First(inner),
                        _ => ExprKind::Last(inner),
                    })
                }
                "new" => {
                    let (ty, _) = self.type_name()?;
                    let mut from = None;
                    if self.eat_word("from") {
                        // In `from sent with id 1`, `with` is not a call.
                        let calls = std::mem::replace(&mut self.calls, false);
                        let value = self.value();
                        self.calls = calls;
                        from = Some(Box::new(value?));
                    }
                    expr(ExprKind::New(ty, from, self.given_fields()?))
                }
                "run" if self
                    .peek()
                    .and_then(|t| t.word())
                    .is_some_and(|w| w.starts_with(char::is_uppercase)) =>
                {
                    let (name, tok) = self.type_name()?;
                    let mut args = Vec::new();
                    if self.calls && self.eat_word("with") {
                        args.push(self.value()?);
                        while self.eat(&Tok::Comma) {
                            args.push(self.value()?);
                        }
                    }
                    Ok(Expr {
                        kind: ExprKind::Run(name, args),
                        tok,
                    })
                }
                "empty" if self.peek().is_some_and(|t| t.is("list")) => {
                    self.next();
                    expr(ExprKind::EmptyList)
                }
                "list" => {
                    let mut items = vec![self.value()?];
                    while self.eat(&Tok::Comma) {
                        items.push(self.value()?);
                    }
                    expr(ExprKind::List(items))
                }
                "any" | "all" if self.peek().is_some_and(|t| t.is("in")) => {
                    self.next();
                    let list = self.value()?;
                    self.expect_word("where")?;
                    let cond = self.expr()?;
                    expr(if w == "any" {
                        ExprKind::Any(Box::new(list), Box::new(cond))
                    } else {
                        ExprKind::All(Box::new(list), Box::new(cond))
                    })
                }
                "round"
                    if self
                        .peek()
                        .is_some_and(|t| t.is("of") || t.is("down") || t.is("up")) =>
                {
                    let how = if self.eat_word("down") {
                        Rounding::Down
                    } else if self.eat_word("up") {
                        Rounding::Up
                    } else {
                        Rounding::Nearest
                    };
                    self.expect_word("of").map_err(|e| {
                        e.help("write `round of x`, `round down of x` or `round up of x`")
                    })?;
                    let inner = self.value()?;
                    expr(ExprKind::Round(how, Box::new(inner)))
                }
                "load" if self.peek().is_some_and(|t| matches!(t.tok, Tok::Str(_))) => {
                    let url = self.value()?;
                    expr(ExprKind::Load(Box::new(url)))
                }
                "delete" if self.peek().is_some_and(|t| matches!(t.tok, Tok::Str(_))) => {
                    let url = self.value()?;
                    expr(ExprKind::Send(Sending::Delete, None, Box::new(url)))
                }
                "post" | "put" | "patch" if self.sends_something() => {
                    let how = match w.as_str() {
                        "post" => Sending::Post,
                        "put" => Sending::Put,
                        _ => Sending::Patch,
                    };
                    let value = self.value()?;
                    self.expect_word("to")
                        .map_err(|e| e.help(format!("write `{w} <value> to \"...\"`")))?;
                    let url = self.value()?;
                    expr(ExprKind::Send(how, Some(Box::new(value)), Box::new(url)))
                }
                "find" => {
                    self.expect_word("in")?;
                    let list = self.value()?;
                    self.expect_word("where")?;
                    let cond = self.expr()?;
                    expr(ExprKind::Find(Box::new(list), Box::new(cond)))
                }
                _ if w.starts_with(|c: char| c.is_lowercase() || c == '_')
                    && !STOP_WORDS.contains(&w.as_str()) =>
                {
                    if self.eat_word("of") {
                        // `name of channel`
                        let base = self.value()?;
                        return expr(ExprKind::Field(Box::new(base), w.clone()));
                    }
                    if self.calls && self.eat_word("with") {
                        // `greet with "Ada", 3`
                        let mut args = vec![self.value()?];
                        while self.eat(&Tok::Comma) {
                            args.push(self.value()?);
                        }
                        return expr(ExprKind::Call(w.clone(), args));
                    }
                    expr(ExprKind::Name(w.clone()))
                }
                _ if w.starts_with(|c: char| c.is_uppercase()) => expr(ExprKind::Case(w.clone())),
                _ => Err(Error::new(
                    self.line,
                    tok.col,
                    tok.len,
                    format!("`{w}` cannot be used as a value here"),
                )),
            },
            _ => Err(Error::new(
                self.line,
                tok.col,
                tok.len,
                "expected a value here",
            )),
        }
    }
}

fn lower_first(w: &str) -> String {
    let mut c = w.chars();
    c.next()
        .map(|f| f.to_lowercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

fn upper_first(w: &str) -> String {
    let mut c = w.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}
