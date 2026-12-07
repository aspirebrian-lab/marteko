//! `database ChatData`, with its lists, and `uses: ChatData`.

use super::*;

/// `database ChatData`, with a list on every line below it.
#[derive(Clone, Debug)]
pub struct DatabaseDef {
    pub name: String,
    pub tok: Token,
    pub lists: Vec<Field>,
    /// `= startChannels`: what is in a list when it is new, by the name of the list.
    pub starts: Vec<(String, Expr)>,
}

pub(super) fn parse_database(lines: &[Line], i: &mut usize) -> Result<DatabaseDef, Error> {
    let line = &lines[*i];
    let mut c = Cursor::new(&line.tokens, line.number);
    c.next();
    let (name, tok) = c.type_name()?;
    c.end()?;
    *i += 1;
    let end = child_block_range(lines, *i, line.indent);
    let mut lists = Vec::new();
    let mut starts = Vec::new();
    while *i < end {
        let line = &lines[*i];
        let mut c = Cursor::new(&line.tokens, line.number);
        let ty = c.type_expr()?;
        let (name, tok) = c.name("a name for this list")?;
        if c.eat(&Tok::Equals) {
            starts.push((name.clone(), c.expr()?));
        }
        c.end()?;
        lists.push(Field {
            ty,
            name,
            tok,
            optional: false,
            comment: line.comment.clone(),
            rules: Vec::new(),
        });
        *i += 1;
    }
    if lists.is_empty() {
        return Err(tok_error(&tok, format!("database {name} keeps nothing"))
            .help("name its lists below it, indented, one per line: `List of Message messages`"));
    }
    Ok(DatabaseDef { name, tok, lists, starts })
}

/// After `uses:`: services with a name, and a database without one.
pub(super) fn parse_uses(
    c: &mut Cursor,
    services: &mut Vec<Field>,
    data: &mut Vec<(String, Token)>,
) -> Result<(), Error> {
    loop {
        let ty = c.type_expr()?;
        if ty.words.len() == 1 && c.peek().is_none_or(|t| t.tok == Tok::Comma) {
            let (_, name, tok) = ty.words.into_iter().next().expect("one word");
            data.push((name, tok));
        } else {
            let (name, tok) = c.name("a name for this service")?;
            services.push(Field {
                ty,
                name,
                tok,
                optional: false,
                comment: String::new(),
                rules: Vec::new(),
            });
        }
        if !c.eat(&Tok::Comma) {
            return Ok(());
        }
    }
}

/// Finds every `add` to a list of a database. The value that is added gets its id
/// there, so it changes.
pub(crate) fn mark_stored(programs: &mut [(String, Program)]) {
    let lists: Vec<String> = programs
        .iter()
        .flat_map(|(_, p)| &p.databases)
        .flat_map(|d| d.lists.iter().map(|l| l.name.clone()))
        .collect();
    if lists.is_empty() {
        return;
    }
    for (_, p) in programs {
        let answers = p.answers.iter_mut().flat_map(|a| {
            std::iter::once(&mut a.function).chain(a.live.iter_mut().map(|l| &mut l.function))
        });
        let blocks = answers
            .chain(&mut p.actions)
            .chain(p.listeners.iter_mut().map(|l| &mut l.function))
            .chain(p.hooks.iter_mut().map(|h| &mut h.function))
            .chain(p.every.iter_mut().map(|e| &mut e.function))
            .chain(p.tests.iter_mut().map(|t| &mut t.function))
            .filter(|f| !f.data.is_empty());
        let classes = p.classes.iter_mut().filter(|d| !d.data.is_empty());
        for f in blocks.chain(classes.flat_map(|d| &mut d.methods)) {
            mark(&mut f.body, &lists);
        }
    }
}

fn mark(stmts: &mut [Stmt], lists: &[String]) {
    for stmt in stmts {
        match stmt {
            Stmt::Add { list, stored, .. } => {
                *stored = matches!(&list.kind, ExprKind::Name(n) if lists.contains(n));
            }
            Stmt::Let { nothing, fails, .. } => {
                for (_, block) in nothing.iter_mut().chain(fails) {
                    mark(block, lists);
                }
            }
            Stmt::If { branches, otherwise, .. } => {
                branches.iter_mut().for_each(|(_, block)| mark(block, lists));
                otherwise.iter_mut().for_each(|block| mark(block, lists));
            }
            Stmt::ForEach { body, .. } | Stmt::Repeat { body, .. } => mark(body, lists),
            Stmt::Call { fails, .. } => fails.iter_mut().for_each(|(_, b)| mark(b, lists)),
            Stmt::Try { body, fails, .. } => {
                mark(body, lists);
                mark(&mut fails.1, lists);
            }
            Stmt::Post { works, fails, .. } => {
                works.iter_mut().chain(fails).for_each(|(_, b)| mark(b, lists));
            }
            Stmt::Check { branches, otherwise, .. } => {
                branches.iter_mut().for_each(|b| mark(&mut b.body, lists));
                otherwise.iter_mut().for_each(|(_, b)| mark(b, lists));
            }
            Stmt::Test(TestStep::ActFails(act, _)) => mark(std::slice::from_mut(act), lists),
            Stmt::Set { .. }
            | Stmt::Remove { .. }
            | Stmt::Update { .. }
            | Stmt::Print { .. }
            | Stmt::Log { .. }
            | Stmt::Return { .. }
            | Stmt::Stop { .. }
            | Stmt::Fail { .. }
            | Stmt::Reload { .. }
            | Stmt::Announce { .. }
            | Stmt::Send { .. }
            | Stmt::Test(_) => {}
        }
    }
}
