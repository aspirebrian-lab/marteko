//! For editors: what is the name under the mouse, and where was it made?
//!
//! ```text
//! analyze(files) --> Analysis: the error (if any), and every name
//!     .hover(...)       what a name is, in Marteko
//!     .definition(...)  where it was made
//! ```
//!
//! Names with a lowercase letter come from the compiler (`compiler/index.rs`),
//! which knows their types. Names with a capital letter are types, cases, and
//! names after `of`; those are found here, from the words alone.

use std::collections::HashMap;

use crate::compiler::index;
pub use crate::compiler::index::{Place, Ref};
use crate::error::Error;
use crate::lexer::{self, Line, StrPart, Tok, Token};
use crate::parser::{self, Program};

const BUILT_IN: &[(&str, &str)] = &[
    ("Number", "a whole number, like `3` or `-12`"),
    ("Decimal", "a number with a decimal point, like `3.5`"),
    ("Id", "a whole number that tells things apart; never negative"),
    ("Text", "text in quotes, like `\"Ada\"`"),
    ("Boolean", "`true` or `false`"),
    ("Password", "a text that nobody can read any more; `password is text` says whether it fits"),
    ("Secret", "a text that is never shown or sent; `key is text` says whether it is the same"),
    ("List", "many values of one type, in order: `List of Text`"),
];

/// Longer descriptions are cut off here.
const MAX_LINES: usize = 24;

/// What is known about a program, also when it has a mistake.
pub struct Analysis {
    /// The files it was made from: `(file name, text)`.
    pub files: Vec<(String, String)>,
    /// The same error a normal compile gives.
    pub error: Option<Error>,
    /// Every name was looked at. `false` when an error was too early for that.
    pub whole: bool,
    refs: Vec<Ref>,
}

/// What to show for a name.
#[derive(Debug, PartialEq)]
pub struct Hover {
    /// The name itself, to mark it.
    pub place: Place,
    /// Marteko code: `Text name`, or the first lines of a type or function.
    pub code: String,
    /// What it is, in words. Can be empty.
    pub note: String,
    /// The comment above it. Can be empty.
    pub comment: String,
}

/// Checks a program (the start file first) and finds every name in it.
pub fn analyze(files: Vec<(String, String)>) -> Analysis {
    let (refs, error, whole) = match read(&files) {
        Err(e) => (Vec::new(), Some(e), false),
        Ok((lines, programs)) => {
            let (mut refs, error, whole) = index::index(&programs);
            refs.extend(type_refs(&lines, &programs));
            (refs, error, whole)
        }
    };
    Analysis {
        files,
        error,
        whole,
        refs,
    }
}

/// The words of every file, and the tree made from them.
pub(crate) type Read = (Vec<Vec<Line>>, Vec<(String, Program)>);

pub(crate) fn read(files: &[(String, String)]) -> Result<Read, Error> {
    let mut all = Vec::new();
    let mut blocks = 0;
    let mut programs = Vec::new();
    for (name, source) in files {
        let lines = lexer::lex(source).map_err(|e| e.in_file(name))?;
        let program = if name == crate::architecture::FILE {
            crate::architecture::Architecture::parse(&lines).map(|architecture| Program {
                architecture: Some(architecture),
                ..Program::default()
            })
        } else if parser::is_settings(name) {
            parser::parse_settings(name, &lines)
        } else {
            parser::parse(&lines)
        };
        let mut program = program.map_err(|e| e.in_file(name))?;
        crate::compiler::actions::number(&mut program, &mut blocks);
        all.push(lines);
        programs.push((name.clone(), program));
    }
    parser::mark_stored(&mut programs);
    parser::mark_settings(&mut programs);
    parser::mark_apis(&mut programs)?;
    Ok((all, programs))
}

/// Every name with a capital letter, and what it means.
fn type_refs<'a>(lines: &'a [Vec<Line>], programs: &'a [(String, Program)]) -> Vec<Ref> {
    let mut known: HashMap<&str, (Place, String)> = HashMap::new();
    // `type Box of Item`: the names after `of`, and what they belong to.
    let mut params: Vec<(&str, &Token, Place)> = Vec::new();
    for (i, (_, p)) in programs.iter().enumerate() {
        let mut learn = |name, tok, of: &'a [(String, Token)], note| {
            known.entry(name).or_insert((Place::new(i, tok), note));
            add_params(&mut params, i, name, of);
        };
        for d in &p.types {
            learn(&d.name, &d.tok, &d.type_params, String::new());
        }
        for d in &p.classes {
            learn(&d.name, &d.tok, &d.type_params, String::new());
        }
        for d in &p.contracts {
            learn(&d.name, &d.tok, &[], String::new());
        }
        for d in &p.databases {
            learn(&d.name, &d.tok, &[], String::new());
        }
        for d in &p.choices {
            learn(&d.name, &d.tok, &d.type_params, String::new());
            for case in &d.cases {
                learn(&case.name, &case.tok, &[], format!("case of {}", d.name));
            }
        }
        for (name, tok) in p.screen().into_iter().chain(&p.server) {
            learn(name, tok, &[], String::new());
        }
        for f in &p.actions {
            learn(f.name.trim_start_matches("__action_"), &f.tok, &[], String::new());
        }
        let methods = p.classes.iter().flat_map(|d| &d.methods);
        for f in p.functions.iter().chain(methods) {
            add_params(&mut params, i, &f.name, &f.type_params);
        }
    }

    let mut words = Vec::new();
    for (i, lines) in lines.iter().enumerate() {
        for line in lines {
            capital_words(&line.tokens, i, &mut words);
        }
    }
    words
        .into_iter()
        .filter_map(|(name, place)| {
            if let Some((def, note)) = known.get(name) {
                return Some(Ref {
                    place,
                    def: Some(*def),
                    code: None,
                    note: note.clone(),
                });
            }
            // `Item` belongs to the last thing above it that names it.
            let owner = params
                .iter()
                .filter(|(_, tok, def)| {
                    tok.is(name) && def.file == place.file && def.line <= place.line
                })
                .max_by_key(|(_, _, def)| def.line);
            if let Some((owner, _, def)) = owner {
                return Some(Ref {
                    place,
                    def: Some(*def),
                    code: Some(name.to_string()),
                    note: format!("stands for any type: decided where `{owner}` is used"),
                });
            }
            let (_, note) = BUILT_IN.iter().find(|(n, _)| *n == name)?;
            Some(Ref {
                place,
                def: None,
                code: Some(name.to_string()),
                note: note.to_string(),
            })
        })
        .collect()
}

fn add_params<'a>(
    params: &mut Vec<(&'a str, &'a Token, Place)>,
    file: usize,
    owner: &'a str,
    of: &'a [(String, Token)],
) {
    params.extend(of.iter().map(|(_, tok)| (owner, tok, Place::new(file, tok))));
}

fn capital_words<'a>(tokens: &'a [Token], file: usize, out: &mut Vec<(&'a str, Place)>) {
    for t in tokens {
        match &t.tok {
            Tok::Word(w) if w.starts_with(char::is_uppercase) => {
                out.push((w, Place::new(file, t)));
            }
            Tok::Str(parts) => {
                for part in parts {
                    if let StrPart::Expr(inner) = part {
                        capital_words(inner, file, out);
                    }
                }
            }
            _ => {}
        }
    }
}

impl Analysis {
    /// The name at a place: 1-based line and column, in characters. Right
    /// behind the last letter counts too.
    fn at(&self, file: usize, line: usize, col: usize) -> Option<&Ref> {
        self.refs
            .iter()
            .filter(|r| {
                let p = r.place;
                p.file == file && p.line == line && p.col <= col && col <= p.col + p.len
            })
            .max_by_key(|r| r.place.col)
    }

    pub fn definition(&self, file: usize, line: usize, col: usize) -> Option<Place> {
        self.at(file, line, col)?.def
    }

    pub fn hover(&self, file: usize, line: usize, col: usize) -> Option<Hover> {
        let r = self.at(file, line, col)?;
        let (code, comment) = match (&r.code, r.def) {
            (Some(code), _) => (code.clone(), String::new()),
            (None, Some(def)) => describe(&self.files[def.file].1, def.line),
            (None, None) => return None,
        };
        Some(Hover {
            place: r.place,
            code,
            note: r.note.clone(),
            comment,
        })
    }
}

/// The lines that say what the thing on `line` is, and the comment above it:
/// a type or a case with its fields, a function with its inputs, a class with
/// its inputs and the names of its functions.
fn describe(source: &str, line: usize) -> (String, String) {
    let lines: Vec<&str> = source.lines().map(str::trim_end).collect();
    let depth = |l: &str| l.len() - l.trim_start().len();
    let first_word = |l: &str| l.split_whitespace().next().unwrap_or("").to_string();
    let header = lines[line - 1];
    let base = depth(header);
    let below = lines[line..].iter().copied();
    let mut code = vec![header];
    match first_word(header).as_str() {
        "function" | "action" | "class" | "contract" | "api" => {
            let label = |l: &&str| {
                ["input:", "keep:", "returns:", "can", "uses:", "acts", "sends:", "address:", "header:", "wait"]
                    .contains(&first_word(l).as_str())
            };
            code.extend(below.clone().take_while(label));
            let owner = |l: &str| ["class ", "contract ", "api "].iter().any(|w| l.starts_with(w));
            if owner(header) {
                code.extend(
                    below
                        .take_while(|l| !owner(l))
                        .filter(|l| l.starts_with("function ")),
                );
            }
        }
        "page" | "part" | "server" => {}
        _ => code.extend(
            below
                .take_while(|l| l.is_empty() || depth(l) > base)
                .filter(|l| !l.is_empty()),
        ),
    }
    let cut = code.len() > MAX_LINES;
    code.truncate(MAX_LINES);
    let mut code: Vec<&str> = code.iter().map(|l| &l[base..]).collect();
    if cut {
        code.push("...");
    }

    let mut comment: Vec<&str> = lines[..line - 1]
        .iter()
        .rev()
        .map_while(|l| l.trim_start().strip_prefix("//"))
        .map(str::trim)
        .take_while(|l| !l.contains("---")) // a line that only divides the file
        .collect();
    comment.reverse();
    (code.join("\n"), comment.join("\n"))
}
