//! Rules on the fields of a `type`, and `test` with `arrange`, `act` and
//! `assert`.

use super::*;

/// What a value that comes in must be like: `is at most 500 letters`.
#[derive(Clone, Debug)]
pub struct Rule {
    pub kind: RuleKind,
    pub tok: Token,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RuleKind {
    NotEmpty,
    /// `is at least 18`, or `is at most 500 letters`.
    Limit(Cmp, f64, Option<Unit>),
    /// `contains "@"`, `starts with "+"`, `ends with ".com"`
    Part(Cmp, String),
}

/// What is counted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Unit {
    Letters,
    Items,
}

impl Unit {
    pub fn word(self) -> &'static str {
        match self {
            Unit::Letters => "letters",
            Unit::Items => "items",
        }
    }
}

impl RuleKind {
    /// The rule as it is written.
    pub fn show(&self) -> String {
        match self {
            RuleKind::NotEmpty => "is not empty".into(),
            RuleKind::Limit(cmp, n, unit) => {
                let unit = unit.map_or(String::new(), |u| format!(" {}", u.word()));
                format!("{} {n}{unit}", cmp.words())
            }
            RuleKind::Part(cmp, text) => format!("{} \"{text}\"", cmp.words()),
        }
    }
}

impl Cmp {
    pub fn words(self) -> &'static str {
        match self {
            Cmp::Is => "is",
            Cmp::IsNot => "is not",
            Cmp::MoreThan => "is more than",
            Cmp::LessThan => "is less than",
            Cmp::AtLeast => "is at least",
            Cmp::AtMost => "is at most",
            Cmp::Contains => "contains",
            Cmp::StartsWith => "starts with",
            Cmp::EndsWith => "ends with",
        }
    }
}

/// `test "a message gets an id"`
#[derive(Clone, Debug)]
pub struct TestDef {
    pub name: String,
    /// Its services, and `arrange`, `act` and `assert` in one block.
    pub function: Function,
}

/// What only a test has.
#[derive(Clone, Debug)]
pub enum TestStep {
    /// The next statement starts here.
    Line(Token),
    /// The line in `act`, when `assert` says that it fails.
    ActFails(Box<Stmt>, Token),
    /// A line in `assert`.
    That(Expr),
    /// `it fails`, or `it fails with "write something first"`.
    Fails(Option<Expr>, Token),
    /// `fake MailSender mail`, in `arrange`.
    Fake(Fake),
    /// `send of mail ran once`
    Ran(Ran),
}

const RULES: &str = "write `is not empty`, `is at least 18`, `is at most 500 letters`, `contains \"@\"` or `starts with \"+\"`, with a comma between two rules";

/// The rules after the name of a field.
pub(super) fn parse_rules(c: &mut Cursor) -> Result<Vec<Rule>, Error> {
    let mut rules = Vec::new();
    let starts = |t: &Token| ["is", "contains", "starts", "ends"].iter().any(|w| t.is(w));
    if !c.peek().is_some_and(starts) {
        return Ok(rules);
    }
    loop {
        let Some(tok) = c.peek().filter(|t| starts(t)).cloned() else {
            return Err(c.error("expected a rule here").help(RULES));
        };
        let kind = parse_rule(c).map_err(|e| if e.help.is_some() { e } else { e.help(RULES) })?;
        rules.push(Rule { kind, tok });
        if !c.eat(&Tok::Comma) {
            break;
        }
    }
    c.end().map_err(|e| e.help(RULES))?;
    Ok(rules)
}

fn parse_rule(c: &mut Cursor) -> Result<RuleKind, Error> {
    if !c.eat_word("is") {
        let cmp = if c.eat_word("contains") {
            Cmp::Contains
        } else {
            let starts = c.eat_word("starts");
            if !starts {
                c.expect_word("ends")?;
            }
            c.expect_word("with")?;
            if starts { Cmp::StartsWith } else { Cmp::EndsWith }
        };
        let text = plain_text(c).filter(|(text, _)| !text.is_empty());
        let (text, _) = text.ok_or_else(|| c.error("expected a text here, in quotes"))?;
        return Ok(RuleKind::Part(cmp, text));
    }
    if c.eat_word("not") {
        c.expect_word("empty")?;
        return Ok(RuleKind::NotEmpty);
    }
    let cmp = if c.eat_word("at") {
        if c.eat_word("least") {
            Cmp::AtLeast
        } else {
            c.expect_word("most")?;
            Cmp::AtMost
        }
    } else if c.eat_word("more") {
        c.expect_word("than")?;
        Cmp::MoreThan
    } else if c.eat_word("less") {
        c.expect_word("than")?;
        Cmp::LessThan
    } else {
        return Err(c.error("this is not a rule for a field"));
    };
    let at = c.error("expected a whole number here, 0 or more");
    let minus = c.eat(&Tok::Minus);
    let number = match c.peek().map(|t| &t.tok) {
        Some(Tok::Number(n)) => *n as f64,
        Some(Tok::Decimal(d)) => *d,
        _ => return Err(c.error("expected a number here")),
    };
    c.next();
    let number = if minus { -number } else { number };
    let unit = if c.eat_word("letters") || c.eat_word("letter") {
        Some(Unit::Letters)
    } else if c.eat_word("items") || c.eat_word("item") {
        Some(Unit::Items)
    } else {
        None
    };
    if let Some(unit) = unit {
        if number < 0.0 || number.fract() != 0.0 {
            return Err(at);
        }
        if !matches!(cmp, Cmp::AtLeast | Cmp::AtMost) {
            let word = unit.word();
            return Err(at.say(format!("a number of {word} is at least or at most something"))
                .help(format!("write `is at least 3 {word}` or `is at most 3 {word}`")));
        }
    }
    Ok(RuleKind::Limit(cmp, number, unit))
}

/// A text without `{ }` in it.
fn plain_text(c: &mut Cursor) -> Option<(String, Token)> {
    let tok = c.peek()?.clone();
    let Tok::Str(parts) = &tok.tok else {
        return None;
    };
    let mut text = String::new();
    for part in parts {
        match part {
            StrPart::Text(t) => text.push_str(t),
            StrPart::Expr(_) => return None,
        }
    }
    c.next();
    Some((text, tok))
}

/// Does a test start here? `test` can also be the name of a function.
pub(super) fn starts_test(line: &Line) -> bool {
    line.tokens[0].is("test") && line.tokens.get(1).is_some_and(|t| matches!(t.tok, Tok::Str(_)))
}

const PARTS: [&str; 3] = ["arrange", "act", "assert"];

/// `test "a message gets an id"`, with `arrange`, `act` and `assert` below it.
pub(super) fn parse_test(lines: &[Line], i: &mut usize) -> Result<TestDef, Error> {
    let header = &lines[*i];
    let mut c = Cursor::new(&header.tokens, header.number);
    c.next();
    let (name, tok) = plain_text(&mut c)
        .filter(|(name, _)| !name.trim().is_empty() && !name.contains('\n'))
        .ok_or_else(|| {
            c.error("the name of a test is a plain text")
                .help("say what must be true, like `test \"a message gets an id\"`")
        })?;
    c.end()?;
    *i += 1;
    let mut function = parse_labels(lines, i, header, ("__test".into(), tok.clone()), Vec::new())?;
    only_uses(&function, "a test", true)?;
    if function.can_fail {
        return Err(tok_error(&tok, "a test does not need `can fail`")
            .help("remove that line: when something fails that should not, the test fails"));
    }
    function.can_fail = true;

    let end = child_block_range(lines, *i, header.indent);
    let indent = lines.get(*i).map_or(0, |l| l.indent);
    let mut act = None;
    let mut checks = Vec::new();
    // The parts before this one are behind us.
    let mut next = 0;
    while *i < end {
        let line = &lines[*i];
        let first = &line.tokens[0];
        if line.indent != indent {
            return Err(different_indent(line, indent));
        }
        let Some(part) = PARTS.iter().position(|p| first.is(p)) else {
            return Err(tok_error(first, "this line is not in `arrange`, `act` or `assert`")
                .help("write `arrange` (what you need), `act` (the one thing you test) or `assert` (what must be true) above it, and indent it one step more"));
        };
        if line.tokens.len() > 1 {
            return Err(tok_error(&line.tokens[1], format!("`{}` stands on its own line", PARTS[part]))
                .help("put this on the next line, indented"));
        }
        if part < next {
            let message = if part + 1 == next {
                format!("this test has `{}` already", PARTS[part])
            } else {
                format!("`{}` comes before `{}`", PARTS[part], PARTS[next - 1])
            };
            return Err(tok_error(first, message)
                .help("the order is `arrange`, `act`, `assert`, each one once; make a second test for the rest"));
        }
        next = part + 1;
        *i += 1;
        match PARTS[part] {
            "arrange" => {
                let start = *i;
                // Once for the usual messages, and then line by line.
                parse_block(lines, i, line, true)?;
                let stop = std::mem::replace(i, start);
                while *i < stop {
                    let tok = lines[*i].tokens[0].clone();
                    function.body.push(Stmt::Test(TestStep::Line(tok)));
                    function.body.push(parse_statement(lines, i, true)?);
                }
            }
            "act" => act = Some(parse_act(lines, i, line)?),
            _ => checks = parse_asserts(lines, i, line)?,
        }
    }
    let Some((act, act_tok)) = act else {
        return Err(tok_error(&tok, "this test has no `act`")
            .help("add `act` below it, indented, with the one thing you test below that"));
    };
    if checks.is_empty() {
        return Err(tok_error(&tok, "this test has no `assert`")
            .help("add `assert` below `act`, with what must be true below that, like `count of items is 1`"));
    }
    let fails = checks.iter().any(|s| matches!(s, Stmt::Test(TestStep::Fails(..))));
    function.body.push(Stmt::Test(TestStep::Line(act_tok.clone())));
    function.body.push(match act {
        Stmt::Let { name, tok, .. } if fails => {
            return Err(tok_error(&tok, format!("when it fails, there is no `{name}`"))
                .help("`assert` says that it fails; write only what comes after `=` here"));
        }
        act if fails => Stmt::Test(TestStep::ActFails(Box::new(act), act_tok)),
        act => act,
    });
    function.body.append(&mut checks);
    Ok(TestDef { name, function })
}

pub(super) fn different_indent(line: &Line, indent: usize) -> Error {
    Error::new(
        line.number,
        1,
        line.indent.max(1),
        "this line is indented differently from the lines above it",
    )
    .help(format!("use {indent} spaces, like the other lines in this block"))
}

/// The one thing that is tested.
fn parse_act(lines: &[Line], i: &mut usize, parent: &Line) -> Result<(Stmt, Token), Error> {
    let start = *i;
    parse_block(lines, i, parent, true)?;
    let end = std::mem::replace(i, start);
    let tok = lines[start].tokens[0].clone();
    let act = parse_statement(lines, i, true)?;
    if *i < end {
        return Err(tok_error(&lines[*i].tokens[0], "`act` does one thing")
            .help("move what must be there first to `arrange`, or make a second test"));
    }
    match act {
        Stmt::Let { .. }
        | Stmt::Set { .. }
        | Stmt::Add { .. }
        | Stmt::Remove { .. }
        | Stmt::Update { .. }
        | Stmt::ChangeAll { .. }
        | Stmt::Call { .. }
        | Stmt::Announce { .. } => Ok((act, tok)),
        _ => Err(tok_error(&tok, "`act` is the one thing you test, and this is not")
            .help("write a line that does something, like `run SendMessage with sent` or `Number total = sum with prices`")),
    }
}

/// Every line is something that must be true.
fn parse_asserts(lines: &[Line], i: &mut usize, parent: &Line) -> Result<Vec<Stmt>, Error> {
    const EXAMPLE: &str = "every line in `assert` is something that must be true, like `id of message is 1` or `it fails with \"no\"`";
    let end = child_block_range(lines, *i, parent.indent);
    if end == *i {
        return Err(tok_error(&parent.tokens[0], "this needs an indented block below it").help(EXAMPLE));
    }
    let indent = lines[*i].indent;
    let mut checks = Vec::new();
    while *i < end {
        let line = &lines[*i];
        if line.indent != indent {
            return Err(different_indent(line, indent));
        }
        let tok = line.tokens[0].clone();
        let mut c = Cursor::new(&line.tokens, line.number);
        let step = if tok.is("it") && line.tokens.get(1).is_some_and(|t| t.is("fails")) {
            c.next();
            c.next();
            let message = if c.eat_word("with") { Some(c.expr()?) } else { None };
            TestStep::Fails(message, tok.clone())
        } else if fakes::starts_ran(line) {
            TestStep::Ran(fakes::parse_ran(&mut c)?)
        } else {
            TestStep::That(c.expr()?)
        };
        c.end().map_err(|e| e.help(EXAMPLE))?;
        *i += 1;
        checks.push(Stmt::Test(TestStep::Line(tok)));
        checks.push(Stmt::Test(step));
    }
    Ok(checks)
}
