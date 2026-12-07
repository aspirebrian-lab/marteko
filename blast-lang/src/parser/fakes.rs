//! `fake MailSender mail` in `arrange`, and `send of mail ran once` in `assert`.

use super::*;

/// Stands in for a contract in one test.
#[derive(Clone, Debug)]
pub struct Fake {
    pub contract: String,
    /// The contract.
    pub tok: Token,
    pub name: String,
    pub name_tok: Token,
    pub answers: Vec<FakeAnswer>,
}

/// `waiting gives 3`, or `send fails with "no internet"`.
#[derive(Clone, Debug)]
pub struct FakeAnswer {
    pub function: String,
    pub tok: Token,
    pub fails: bool,
    /// What it gives, or what it fails with.
    pub value: Expr,
}

/// `send of mail ran once`
#[derive(Clone, Debug)]
pub struct Ran {
    pub function: String,
    pub tok: Token,
    pub fake: String,
    pub fake_tok: Token,
    pub how: HowRan,
}

#[derive(Clone, Debug)]
pub enum HowRan {
    /// Also `once`, and 0 for `never ran`.
    Times(Expr),
    With(Vec<Expr>),
}

const ANSWERS: &str = "write `waiting gives 3` or `send fails with \"no internet\"`";

/// The rest of `fake MailSender mail`, and what is below it. `i` is past the
/// first line already.
pub(super) fn parse_fake(lines: &[Line], i: &mut usize, line: &Line) -> Result<Fake, Error> {
    let mut c = Cursor::new(&line.tokens, line.number);
    c.next();
    let (contract, tok) = c.type_name()?;
    let (name, name_tok) = c
        .name("a name for this fake")
        .map_err(|e| e.help(format!("write `fake {contract} {}`", lower_first(&contract))))?;
    c.end()
        .map_err(|e| e.help("put what its functions do below it, indented"))?;
    let end = child_block_range(lines, *i, line.indent);
    let indent = lines.get(*i).map_or(0, |l| l.indent);
    let mut answers: Vec<FakeAnswer> = Vec::new();
    while *i < end {
        let line = &lines[*i];
        if line.indent != indent {
            return Err(checks::different_indent(line, indent));
        }
        let mut c = Cursor::new(&line.tokens, line.number);
        let (function, tok) = c
            .function("a function of the contract")
            .map_err(|e| e.help(ANSWERS))?;
        let fails = c.eat_word("fails");
        c.expect_word(if fails { "with" } else { "gives" })
            .map_err(|e| e.help(ANSWERS))?;
        let value = c.expr()?;
        c.end()?;
        if answers.iter().any(|a| a.function == function) {
            let message = format!("what `{function}` does is above this line already");
            return Err(tok_error(&tok, message)
                .help("keep one of them; make a second test for the other"));
        }
        answers.push(FakeAnswer {
            function,
            tok,
            fails,
            value,
        });
        *i += 1;
    }
    Ok(Fake {
        contract,
        tok,
        name,
        name_tok,
        answers,
    })
}

/// Is this line in `assert` about a fake? `send of mail ran ...`
pub(super) fn starts_ran(line: &Line) -> bool {
    let is = |i: usize, word: &str| line.tokens.get(i).is_some_and(|t| t.is(word));
    is(1, "of") && (is(3, "ran") || is(3, "never"))
}

pub(super) fn parse_ran(c: &mut Cursor) -> Result<Ran, Error> {
    const HOW: &str = "write `ran once`, `ran 2 times`, `never ran` or `ran with \"hi\"`";
    let (function, tok) = c.function("a function of the fake")?;
    c.expect_word("of")?;
    let (fake, fake_tok) = c.name("the name of the fake")?;
    let number = |n, tok: &Token| {
        HowRan::Times(Expr {
            kind: ExprKind::Number(n),
            tok: tok.clone(),
        })
    };
    let how = if c.eat_word("never") {
        c.expect_word("ran").map_err(|e| e.help(HOW))?;
        number(0, &tok)
    } else {
        c.expect_word("ran")?;
        if c.eat_word("once") {
            number(1, &tok)
        } else if c.eat_word("with") {
            let mut values = vec![c.value()?];
            while c.eat(&Tok::Comma) {
                values.push(c.value()?);
            }
            HowRan::With(values)
        } else {
            let times = c.value().map_err(|e| e.help(HOW))?;
            if !c.eat_word("time") {
                c.expect_word("times").map_err(|e| e.help(HOW))?;
            }
            HowRan::Times(times)
        }
    };
    Ok(Ran {
        function,
        tok,
        fake,
        fake_tok,
        how,
    })
}
