//! `from pens`, `where colour is "red"`, and then `set sold to true` or `remove`: changes
//! everything in a list that fits.

use super::*;

/// The lines after `from`. They have the same indentation.
pub(super) fn parse_change(lines: &[Line], i: &mut usize, from: &Line) -> Result<Stmt, Error> {
    let tok = &from.tokens[0];
    let mut c = Cursor::new(&from.tokens, from.number);
    c.next();
    let list = c.value()?;
    c.end()?;
    let mut wheres = Vec::new();
    while let Some(line) = lines.get(*i).filter(|l| l.indent == from.indent) {
        let first = &line.tokens[0];
        let mut c = Cursor::new(&line.tokens, line.number);
        c.next();
        let sets = match first.word().unwrap_or("") {
            "where" => {
                wheres.push(c.expr()?);
                c.end()?;
                *i += 1;
                continue;
            }
            "set" => vec![parse_set(&mut c)?],
            "remove" => {
                c.end().map_err(|e| e.say("`remove` is alone on its line here").help("everything that fits goes, so it needs no name"))?;
                Vec::new()
            }
            word if word != "from" && STEP_WORDS.iter().any(|step| step.split(' ').next() == Some(word)) => {
                return Err(tok_error(first, format!("`{word}` does not go together with `set` or `remove`"))
                    .help("between `from` and the change there is only `where`; to read a list, write the query below `List of ... =`"));
            }
            _ => break,
        };
        if wheres.is_empty() {
            let word = first.word().unwrap_or_default();
            return Err(tok_error(first, format!("which ones must it {}?", if word == "set" { "change" } else { word }))
                .help("put a `where` above it; for everything in the list, write `where true`"));
        }
        *i += 1;
        return Ok(Stmt::ChangeAll { list, wheres, sets, tok: tok.clone() });
    }
    Err(tok_error(tok, "nothing happens with what this finds")
        .help("end with `set sold to true` or `remove`, at the same indentation; to read a list, write the query below `List of ... =`"))
}

/// `sold to true`, after `set`.
fn parse_set(c: &mut Cursor) -> Result<(String, Token, Expr), Error> {
    const EXAMPLE: &str = "write the name of a field, like `set sold to true`";
    let target = c.value()?;
    let ExprKind::Name(field) = target.kind else {
        return Err(tok_error(&target.tok, "expected a field of the items here").help(EXAMPLE));
    };
    c.expect_word("to")?;
    let value = c.expr()?;
    c.end()?;
    Ok((field, target.tok, value))
}
