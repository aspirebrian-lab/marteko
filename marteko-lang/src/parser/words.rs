//! One question or change for a MartekoDB server. It is the same language as in a program:
//!
//! ```text
//! from pens
//! where colour is wanted
//! ```

use super::*;

#[allow(clippy::large_enum_variant)] // There is only one at a time.
pub enum Words {
    /// `from pens`, and the steps below it.
    Query(Expr, Vec<Step>),
    /// `count of pens`
    Value(Expr),
    /// `set`, `remove` or `add`.
    Change(Stmt),
}

/// More is not a question any more: how long it is, and how many words there are in a line.
const MOST: usize = 20_000;
const MOST_WORDS: usize = 1_000;

pub fn parse_words(text: &str) -> Result<Words, Error> {
    let too_long = |line| Error::new(line, 1, 1, "this question is too long").help("put the values in `with`, and only their names in the question");
    if text.len() > MOST {
        return Err(too_long(1));
    }
    let lines = crate::lexer::lex(text)?;
    if let Some(line) = lines.iter().find(|l| words_in(&l.tokens) > MOST_WORDS) {
        return Err(too_long(line.number));
    }
    let first = lines.first().ok_or_else(|| Error::new(1, 1, 1, "there is no question").help("start with `from pens`, for example"))?;
    let mut i = 0;
    let words = match first.tokens[0].word() {
        Some("from") => {
            let changes = |l: &Line| l.tokens[0].is("set") || l.tokens[0].is("remove");
            if lines.iter().any(changes) {
                i = 1;
                Words::Change(changes::parse_change(&lines, &mut i, first)?)
            } else {
                let (list, steps) = query_lines(&lines, &mut i, lines.len())?;
                Words::Query(list, steps)
            }
        }
        Some("add") => Words::Change(parse_statement(&lines, &mut i, false)?),
        _ => {
            let mut c = Cursor::new(&first.tokens, first.number);
            let value = c.expr()?;
            c.end()?;
            i = 1;
            Words::Value(value)
        }
    };
    match lines.get(i) {
        Some(line) => Err(tok_error(&line.tokens[0], "this is a second question").help("ask one thing at a time")),
        None => Ok(words),
    }
}

fn words_in(tokens: &[Token]) -> usize {
    let inside = |part: &StrPart| if let StrPart::Expr(tokens) = part { words_in(tokens) } else { 0 };
    tokens.iter().map(|t| 1 + if let Tok::Str(parts) = &t.tok { parts.iter().map(inside).sum() } else { 0 }).sum()
}
