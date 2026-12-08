//! What every name in a program means, for editors: the compiler writes it
//! down while it checks (see `analysis.rs` for how it is used).
//!
//! Only names with a lowercase letter are here: values, fields and functions.
//! A name with a capital letter always means one thing in the whole project,
//! so `analysis.rs` finds those without the compiler.

use super::*;
use crate::parser::PathPart;

/// A name in one of the files: 1-based line and column, in characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    /// Which file, in the order they were given.
    pub file: usize,
    pub line: usize,
    pub col: usize,
    pub len: usize,
}

impl Place {
    pub fn new(file: usize, tok: &Token) -> Place {
        Place {
            file,
            line: tok.line,
            col: tok.col,
            len: tok.len,
        }
    }
}

/// A name that is used (or made) somewhere, and what it means.
#[derive(Clone, Debug, PartialEq)]
pub struct Ref {
    pub place: Place,
    /// Where it was made. `None` for what Marteko makes itself, like `error`.
    pub def: Option<Place>,
    /// `Text name`. `None` for a function: its own lines say it best.
    pub code: Option<String>,
    /// One line more about it, like "field of Channel". Can be empty.
    pub note: String,
}

#[derive(Default)]
pub(super) struct Index {
    /// Looking for names, so errors do not stop the walk.
    pub on: bool,
    /// The first error: the one a normal compile stops at.
    pub error: Option<Error>,
    /// The file being compiled.
    pub file: usize,
    /// Where things are described: `largest`, `Channel.name`, `Book.open`,
    /// and `page.draft` for what belongs to the page.
    places: HashMap<String, Place>,
    /// A name can be compiled more than once; the last time knows the most.
    refs: RefCell<HashMap<(usize, usize, usize), Ref>>,
}

impl Index {
    pub fn into_refs(self) -> Vec<Ref> {
        let mut refs: Vec<Ref> = self.refs.into_inner().into_values().collect();
        for r in &mut refs {
            r.note = server::plain(&r.note);
        }
        refs
    }

    fn add(&self, r: Ref) {
        if self.on {
            let key = (r.place.file, r.place.line, r.place.col);
            self.refs.borrow_mut().insert(key, r);
        }
    }

    /// Something that is described here: it means itself.
    fn describe(&mut self, key: String, tok: &Token, code: Option<String>, note: String) {
        let place = Place::new(self.file, tok);
        self.places.insert(key, place);
        self.add(Ref {
            place,
            def: Some(place),
            code,
            note,
        });
    }

    /// Finds every field and function before the walk starts.
    pub fn learn(&mut self, programs: &[(String, Program)]) {
        if !self.on {
            return;
        }
        let show = |f: &Field| {
            let optional = if f.optional { "optional " } else { "" };
            let rules: Vec<String> = f.rules.iter().map(|r| r.kind.show()).collect();
            let code = format!("{optional}{} {} {}", f.ty.show(), f.name, rules.join(", "));
            Some(code.trim_end().to_string())
        };
        for (i, (_, p)) in programs.iter().enumerate() {
            self.file = i;
            let types = p.types.iter().map(|d| (&d.name, &d.fields));
            let cases = p.choices.iter().flat_map(|d| &d.cases);
            for (owner, fields) in types.chain(cases.map(|c| (&c.name, &c.fields))) {
                for f in fields {
                    let key = format!("{owner}.{}", f.name);
                    self.describe(key, &f.tok, show(f), format!("field of {owner}"));
                }
            }
            for d in &p.classes {
                for f in &d.inputs {
                    let key = format!("{}.{}", d.name, f.name);
                    self.describe(key, &f.tok, show(f), format!("kept by {}", d.name));
                }
                for k in &d.keep {
                    if let Some(f) = d.inputs.iter().find(|f| f.name == k.name) {
                        self.add(Ref {
                            place: Place::new(i, &k.tok),
                            def: Some(Place::new(i, &f.tok)),
                            code: show(f),
                            note: format!("kept by {}", d.name),
                        });
                    }
                }
                for f in &d.uses {
                    let key = format!("{}.{}", d.name, f.name);
                    self.describe(key, &f.tok, show(f), format!("service of {}", d.name));
                }
                for f in &d.settings {
                    let key = format!("{}.{}", d.name, f.name);
                    self.describe(key, &f.tok, show(f), format!("from {}", crate::parser::FILE));
                }
                for f in &d.methods {
                    let key = format!("{}.{}", d.name, f.name);
                    self.describe(key, &f.tok, None, format!("function of {}", d.name));
                }
            }
            for d in &p.databases {
                for f in &d.lists {
                    let key = format!("{}.{}", d.name, f.name);
                    self.describe(key, &f.tok, show(f), format!("in the database {}", d.name));
                }
            }
            for d in &p.contracts {
                for f in &d.functions {
                    let key = format!("{}.{}", d.name, f.name);
                    self.describe(key, &f.tok, None, format!("function of {}", d.name));
                }
            }
            for f in &p.functions {
                let key = if let Some(screen) = screens::key(p) {
                    format!("{screen}.{}", f.name)
                } else if p.server.is_some() {
                    format!("{}.{}", server::SERVER, f.name)
                } else {
                    f.name.clone()
                };
                self.describe(key, &f.tok, None, String::new());
            }
            for a in &p.answers {
                for part in &a.path {
                    let PathPart::Input(name, tok) = part else {
                        continue;
                    };
                    if let Some(f) = a.function.params.iter().find(|f| f.name == *name) {
                        self.add(Ref {
                            place: Place::new(i, tok),
                            def: Some(Place::new(i, &f.tok)),
                            code: show(f),
                            note: "part of the address".into(),
                        });
                    }
                }
            }
            for f in &p.actions {
                self.describe(format!("{}.{}", server::SERVER, f.name), &f.tok, None, String::new());
            }
            let screen = screens::key(p);
            let keeper = match &screen {
                _ if p.server.is_some() => Some((server::SERVER, "kept by the server")),
                Some(key) => Some((key.as_str(), if p.part.is_some() { "kept by the part" } else { "kept by the page" })),
                None => None,
            };
            for f in &p.screen_inputs {
                let key = format!("{}.{}", screen.as_deref().unwrap_or(""), f.name);
                let note = if p.part.is_some() { "given to the part" } else { "from the page address" };
                self.describe(key, &f.tok, show(f), note.into());
            }
            if let Some((owner, note)) = keeper {
                for stmt in &p.main {
                    if let Stmt::Let { ty, name, tok, .. } = stmt {
                        let code = Some(format!("{} {name}", ty.show()));
                        self.describe(format!("{owner}.{name}"), tok, code, note.into());
                    }
                }
            }
        }
        self.file = 0;
    }

    /// A function that is called, or a field that is given to `new`.
    pub fn see(&self, tok: &Token, key: &str, code: Option<String>, note: String) {
        if let Some(def) = self.places.get(key) {
            self.add(Ref {
                place: Place::new(self.file, tok),
                def: Some(*def),
                code,
                note,
            });
        }
    }

    /// A value that is used.
    pub fn see_var(&self, tok: &Token, name: &str, var: &Var) {
        if self.on {
            self.add(Ref {
                place: Place::new(self.file, tok),
                def: var.def,
                code: Some(format!("{} {name}", var.ty.show())),
                note: var.note.clone(),
            });
        }
    }

    /// A value that is made here.
    pub fn made(&self, tok: &Token, name: &str, mut var: Var) -> Var {
        var.def = Some(Place::new(self.file, tok));
        self.see_var(tok, name, &var);
        var
    }

    /// A value that was described as `key`: a field, or what a class keeps.
    pub fn described(&self, key: &str, note: String, mut var: Var) -> Var {
        var.def = self.places.get(key).copied();
        var.note = note;
        var
    }
}

impl Compiler {
    /// In a normal compile, an error stops. When looking for names, the first
    /// error is kept and the walk goes on after it.
    pub(super) fn tolerate(&mut self, result: Result<String, Error>) -> Result<String, Error> {
        match result {
            Err(e) if self.index.on => {
                let e = e.in_file(&self.file);
                self.index.error.get_or_insert(e);
                Ok(String::new())
            }
            other => other,
        }
    }
}

/// Checks a program like [`compile`], but goes on after an error, and gives
/// back what every name means. `true`: the whole program was looked at.
pub fn index(programs: &[(String, Program)]) -> (Vec<Ref>, Option<Error>, bool) {
    let mut c = Compiler::default();
    c.index.on = true;
    let result = compile_with(&mut c, programs);
    let whole = result.is_ok();
    let first = c.index.error.take().or(result.err());
    (c.index.into_refs(), first.map(Error::plain), whole)
}
