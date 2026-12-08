//! The lexer: turns the text of a `.mko` file into lines of tokens.
//!
//! Marteko is line based. Every non-empty line becomes a `Line` with its
//! indentation and its tokens. The parser then builds blocks from the
//! indentation, so there are no `{` and `}` anywhere.

use crate::error::Error;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    /// A word: a keyword like `if`, a name like `channel`, a type like `Text`.
    Word(String),
    Number(i64),
    /// A number with a decimal point: `3.5`.
    Decimal(f64),
    Slash,
    /// A text in quotes, split into plain parts and `{expression}` parts.
    Str(Vec<StrPart>),
    Equals,
    Comma,
    Colon,
    Plus,
    Minus,
    Times,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StrPart {
    Text(String),
    Expr(Vec<Token>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub tok: Tok,
    /// 1-based line and column, for error messages.
    pub line: usize,
    pub col: usize,
    pub len: usize,
}

impl Token {
    pub fn word(&self) -> Option<&str> {
        match &self.tok {
            Tok::Word(w) => Some(w),
            _ => None,
        }
    }

    pub fn is(&self, word: &str) -> bool {
        self.word() == Some(word)
    }
}

#[derive(Clone, Debug)]
pub struct Line {
    pub number: usize,
    pub indent: usize,
    pub tokens: Vec<Token>,
    /// The comment lines directly above it, for documentation.
    pub comment: String,
    /// What is below `code` in `show`: an example, as it was written.
    pub example: Option<Example>,
}

/// The lines of an example, without the spaces in front of all of them.
#[derive(Clone, Debug)]
pub struct Example {
    pub text: String,
    /// The number of its first line, and how many spaces were in front.
    pub line: usize,
    pub indent: usize,
}

/// The example below the line `code` or `code with file "shop.mko"`. Everything that is
/// indented more belongs to it, also what is not Marteko.
fn example_below(above: &[Token], indent: usize, below: &[&str], line: usize) -> Option<Example> {
    let starts = match above {
        [code] => code.is("code"),
        [code, with, name, value, ..] => {
            code.is("code") && with.is("with") && name.word().is_some() && matches!(value.tok, Tok::Str(_))
        }
        _ => false,
    };
    let depth = |l: &str| l.len() - l.trim_start_matches(' ').len();
    let empty = |l: &&str| l.trim().is_empty();
    let first = below.iter().position(|l| !empty(l)).filter(|_| starts)?;
    let end = below.iter().position(|l| !empty(l) && depth(l) <= indent).unwrap_or(below.len());
    // `code` can also be a function that fails.
    if end <= first || below[first].trim() == "if it fails" {
        return None;
    }
    let lines = &below[first..end];
    let front = lines.iter().filter(|l| !empty(l)).map(|l| depth(l)).min()?;
    let text: Vec<&str> = lines.iter().map(|l| l.get(front..).unwrap_or("").trim_end()).collect();
    Some(Example { text: text.join("\n").trim_end().to_string(), line: line + first, indent: front })
}

pub fn lex(source: &str) -> Result<Vec<Line>, Error> {
    let mut lines = Vec::new();
    let mut comment: Vec<&str> = Vec::new();
    let all: Vec<&str> = source.lines().collect();
    let mut next = 0;
    while let Some(text) = all.get(next) {
        next += 1;
        let number = next;
        let chars: Vec<char> = text.chars().collect();
        let mut indent = 0;
        while indent < chars.len() && chars[indent] == ' ' {
            indent += 1;
        }
        if indent < chars.len() && chars[indent] == '\t' {
            return Err(
                Error::new(number, indent + 1, 1, "a tab is used for indentation")
                    .help("use spaces to indent (4 per level); most editors can do this for you"),
            );
        }
        let tokens = lex_line(&chars, indent, number)?;
        if !tokens.is_empty() {
            let example = example_below(&tokens, indent, &all[next..], number + 1);
            if let Some(e) = &example {
                next = e.line - 1 + e.text.lines().count();
            }
            lines.push(Line {
                example,
                number,
                indent,
                tokens,
                comment: comment.join("\n"),
            });
            comment.clear();
        } else if let Some(c) = text.trim().strip_prefix("//").filter(|c| !c.contains("---")) {
            comment.push(c.trim());
        } else {
            comment.clear(); // an empty line, or a line that only divides the file
        }
    }
    Ok(lines)
}

fn lex_line(chars: &[char], start: usize, line: usize) -> Result<Vec<Token>, Error> {
    let mut tokens = Vec::new();
    let mut i = start;
    while i < chars.len() {
        let c = chars[i];
        let col = i + 1;
        if c == ' ' || c == '\t' || c == '\r' {
            i += 1;
        } else if c == '/' && chars.get(i + 1) == Some(&'/') {
            break; // a comment: the rest of the line
        } else if c.is_alphabetic() || c == '_' {
            let begin = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[begin..i].iter().collect();
            tokens.push(Token {
                tok: Tok::Word(word),
                line,
                col,
                len: i - begin,
            });
        } else if c.is_ascii_digit() {
            let begin = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
                i += 1;
            }
            // `3.5`: a point between two digits makes a Decimal.
            let mut decimal = false;
            if i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
                decimal = true;
                i += 1;
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
                    i += 1;
                }
            }
            let digits: String = chars[begin..i].iter().filter(|c| **c != '_').collect();
            let tok = if decimal {
                Tok::Decimal(digits.parse::<f64>().map_err(|_| {
                    Error::new(line, col, i - begin, "this is not a number Marteko can read")
                })?)
            } else {
                Tok::Number(
                    digits
                        .parse::<i64>()
                        .map_err(|_| Error::new(line, col, i - begin, "this number is too big"))?,
                )
            };
            tokens.push(Token {
                tok,
                line,
                col,
                len: i - begin,
            });
        } else if c == '"' {
            let (parts, end) = lex_string(chars, i, line)?;
            tokens.push(Token {
                tok: Tok::Str(parts),
                line,
                col,
                len: end - i,
            });
            i = end;
        } else {
            let tok = match c {
                '=' => Tok::Equals,
                ',' => Tok::Comma,
                ':' => Tok::Colon,
                '+' => Tok::Plus,
                '-' => Tok::Minus,
                '*' => Tok::Times,
                '/' => Tok::Slash,
                _ => {
                    let help = match c {
                        '.' => {
                            "Marteko uses words instead of dots: write `in user name` or `name of user`"
                        }
                        '(' | ')' => "Marteko does not use brackets: write `doSomething with a, b`",
                        '<' | '>' => "write `is less than` or `is more than` instead",
                        '!' => "write `not` or `is not` instead",
                        '&' | '|' => "write `and` or `or` instead",
                        '{' | '}' => "blocks are made with indentation, not braces",
                        _ => "remove it",
                    };
                    return Err(
                        Error::new(line, col, 1, format!("`{c}` has no meaning in Marteko"))
                            .help(help),
                    );
                }
            };
            tokens.push(Token {
                tok,
                line,
                col,
                len: 1,
            });
            i += 1;
        }
    }
    Ok(tokens)
}

/// Reads a text starting at the opening quote. Returns its parts and the
/// position right after the closing quote.
fn lex_string(chars: &[char], start: usize, line: usize) -> Result<(Vec<StrPart>, usize), Error> {
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut i = start + 1;
    loop {
        let Some(&c) = chars.get(i) else {
            return Err(Error::new(
                line,
                start + 1,
                chars.len() - start,
                "this text has no closing quote",
            )
            .help("add a `\"` at the end of the text"));
        };
        match c {
            '"' => {
                if !text.is_empty() || parts.is_empty() {
                    parts.push(StrPart::Text(std::mem::take(&mut text)));
                }
                return Ok((parts, i + 1));
            }
            '\\' => {
                let escaped = match chars.get(i + 1) {
                    Some('n') => '\n',
                    Some('"') => '"',
                    Some('\\') => '\\',
                    Some('{') => '{',
                    Some('}') => '}',
                    _ => {
                        return Err(Error::new(line, i + 1, 2, "unknown escape in text")
                            .help("use \\n for a new line, \\\" for a quote, \\{ for a brace"));
                    }
                };
                text.push(escaped);
                i += 2;
            }
            '{' => {
                let close = chars[i..]
                    .iter()
                    .position(|c| *c == '}')
                    .map(|p| p + i)
                    .ok_or_else(|| {
                        Error::new(line, i + 1, 1, "`{` in a text needs a closing `}`").help(
                            "write `{name}` to put a value in a text, or `\\{` for a real brace",
                        )
                    })?;
                if !text.is_empty() {
                    parts.push(StrPart::Text(std::mem::take(&mut text)));
                }
                let inner = lex_line(&chars[..close], i + 1, line)?;
                if inner.is_empty() {
                    return Err(Error::new(line, i + 1, 2, "`{}` is empty")
                        .help("put a value inside, like `{name}`"));
                }
                parts.push(StrPart::Expr(inner));
                i = close + 1;
            }
            _ => {
                text.push(c);
                i += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_indentation() {
        let lines =
            lex("type Channel\n    Id id\n\n// comment\nprint \"Hi {name of c}!\"").unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[1].indent, 4);
        let Tok::Str(parts) = &lines[2].tokens[1].tok else {
            panic!()
        };
        assert_eq!(parts.len(), 3);
        assert!(matches!(&parts[1], StrPart::Expr(t) if t.len() == 3));
    }

    #[test]
    fn helpful_errors() {
        let err = lex("print user.name").unwrap_err();
        assert!(err.message.contains("`.`"));
        assert!(lex("\tprint 1").is_err());
        assert!(lex("print \"open").is_err());
    }
}
