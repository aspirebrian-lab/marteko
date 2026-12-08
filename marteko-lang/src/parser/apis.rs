//! `api Payments`: another server, and what you can ask it.
//!
//! An api becomes three things that exist already: a contract with its functions, a
//! class that does them, and a service that everyone shares. So `uses:` and `fake`
//! need nothing new.

use super::*;

/// How a call to another server starts. `load` has its own place in the tree, because
/// a page has it too.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sending {
    Post,
    Put,
    Patch,
    Delete,
}

impl Sending {
    

    pub fn word(self) -> &'static str {
        match self {
            Sending::Post => "post",
            Sending::Put => "put",
            Sending::Patch => "patch",
            Sending::Delete => "delete",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ApiDef {
    pub name: String,
    pub tok: Token,
    /// What every address starts with.
    pub address: Expr,
    /// `header: "Authorization" is "Bearer {key of pay}"`
    pub headers: Vec<(String, Token, Expr)>,
    /// `wait at most: 30 seconds`
    pub seconds: i64,
}

/// How long a call may take, when nobody says it.
pub const PATIENCE: i64 = 10;

/// The class that does what is in an api.
pub(crate) fn api_class(name: &str) -> String {
    format!("__Api{name}")
}

/// Headers that belong to how a call is sent.
const OURS: &[&str] =
    &["accept", "connection", "content-length", "content-type", "host", "transfer-encoding"];

pub(super) fn starts_api(line: &Line) -> bool {
    line.tokens[0].is("api") && second_is_type(line)
}

/// `api Payments`, the lines like `address:`, and its functions. It goes on until the
/// end of its file, or the next `api`.
pub(super) fn parse_api(lines: &[Line], i: &mut usize, program: &mut Program) -> Result<(), Error> {
    const ADDRESS: &str = "write `address: url of pay` (with `uses: Pay pay`, and `settings Pay` in app.settings), or `address: \"https://api.example.com\"`";
    let header = &lines[*i];
    let mut c = Cursor::new(&header.tokens, header.number);
    c.next();
    let (name, tok) = c.type_name()?;
    c.end()?;
    *i += 1;

    let (mut uses, mut data) = (Vec::new(), Vec::new());
    let mut address = None;
    let mut headers: Vec<(String, Token, Expr)> = Vec::new();
    let mut seconds = None;
    while let Some(line) = lines.get(*i).filter(|l| l.indent == 0) {
        let first = &line.tokens[0];
        let mut c = Cursor::new(&line.tokens, line.number);
        c.next();
        let twice = |there: bool| match there {
            false => Ok(()),
            true => Err(tok_error(first, format!("{name} has this line already")).help("keep one of them")),
        };
        if first.is("wait") {
            twice(seconds.is_some())?;
            seconds = Some(parse_wait(&mut c)?);
        } else if ["uses", "address", "header"].iter().any(|w| first.is(w)) {
            c.expect(&Tok::Colon, "`:` after the label")?;
            if first.is("uses") {
                databases::parse_uses(&mut c, &mut uses, &mut data)?;
            } else if first.is("address") {
                twice(address.is_some())?;
                address = Some(c.value().map_err(|e| e.help(ADDRESS))?);
            } else {
                let (header, tok, value) = parse_header_line(&mut c)?;
                if headers.iter().any(|(h, ..)| h.eq_ignore_ascii_case(&header)) {
                    return Err(tok_error(&tok, format!("the header \"{header}\" is here already"))
                        .help("keep one of them"));
                }
                headers.push((header, tok, value));
            }
        } else {
            break;
        }
        c.end()?;
        *i += 1;
    }
    let Some(address) = address else {
        return Err(tok_error(&tok, format!("where is {name}? It has no `address:`")).help(ADDRESS));
    };

    let mut methods = Vec::new();
    while let Some(line) = lines.get(*i) {
        let first = &line.tokens[0];
        if first.is("class") || starts_api(line) {
            break;
        } else if first.is("function") {
            methods.push(parse_call(lines, i)?);
        } else if first.is("type") {
            program.types.push(parse_type_def(lines, i)?);
        } else if checks::starts_test(line) {
            program.tests.push(checks::parse_test(lines, i)?);
        } else {
            return Err(tok_error(first, format!("this line is inside api {name}, but it is not a function"))
                .help("an api goes on until the end of its file; first come `uses:`, `address:`, `header:` and `wait at most:`, and then its functions"));
        }
    }
    if methods.is_empty() {
        return Err(tok_error(&tok, format!("there is nothing to ask {name}"))
            .help("add a function below it: `function today`, `returns: Weather`, and then `load \"/today\"`, indented"));
    }

    let functions = methods.iter().map(|f| Function { body: Vec::new(), ..f.clone() }).collect();
    program.contracts.push(ContractDef { name: name.clone(), tok: tok.clone(), functions });
    program.classes.push(ClassDef {
        name: api_class(&name),
        tok: tok.clone(),
        type_params: Vec::new(),
        acts_as: vec![(name.clone(), tok.clone())],
        uses,
        data,
        settings: Vec::new(),
        inputs: Vec::new(),
        keep: Vec::new(),
        methods,
    });
    let seconds = seconds.unwrap_or(PATIENCE);
    program.apis.push(ApiDef { name, tok, address, headers, seconds });
    Ok(())
}

/// `"Authorization" is "Bearer {key of pay}"`
fn parse_header_line(c: &mut Cursor) -> Result<(String, Token, Expr), Error> {
    const EXAMPLE: &str = "write it like `header: \"Authorization\" is \"Bearer {key of pay}\"`";
    let tok = c.peek().cloned();
    let name = match tok.as_ref().map(|t| &t.tok) {
        Some(Tok::Str(parts)) => match parts.as_slice() {
            [StrPart::Text(name)] => name.clone(),
            _ => return Err(c.error("the name of a header is a plain text").help(EXAMPLE)),
        },
        _ => return Err(c.error("expected the name of a header here, in quotes").help(EXAMPLE)),
    };
    if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) {
        return Err(c.error("a header has only letters, digits and `-` in its name").help(EXAMPLE));
    }
    if OURS.contains(&name.to_ascii_lowercase().as_str()) {
        return Err(c.error(format!("Marteko sends \"{name}\" itself")).help("remove this line"));
    }
    c.next();
    c.expect_word("is").map_err(|e| e.help(EXAMPLE))?;
    Ok((name, tok.expect("it is a text"), c.value()?))
}

/// `at most: 30 seconds`, after `wait`.
fn parse_wait(c: &mut Cursor) -> Result<i64, Error> {
    const EXAMPLE: &str = "write it like `wait at most: 30 seconds`";
    for word in ["at", "most"] {
        c.expect_word(word).map_err(|e| e.help(EXAMPLE))?;
    }
    c.expect(&Tok::Colon, "`:` after the label").map_err(|e| e.help(EXAMPLE))?;
    let count = match c.peek().map(|t| &t.tok) {
        Some(Tok::Number(n)) if (1..=600).contains(n) => *n,
        _ => return Err(c.error("expected a whole number from 1 to 600 here").help(EXAMPLE)),
    };
    c.next();
    let one = count == 1;
    let words = if one { [("second", 1), ("minute", 60)] } else { [("seconds", 1), ("minutes", 60)] };
    let Some((_, size)) = words.into_iter().find(|(word, _)| c.eat_word(word)) else {
        return Err(c.error(format!("expected `{}` or `{}` here", words[0].0, words[1].0)).help(EXAMPLE));
    };
    if count * size > 600 {
        return Err(c.error("this is too long: at most 10 minutes").help(EXAMPLE));
    }
    Ok(count * size)
}

/// A function of an api. It can always fail, and its last line is what it gives.
fn parse_call(lines: &[Line], i: &mut usize) -> Result<Function, Error> {
    let header = &lines[*i];
    let mut f = parse_header(lines, i, true)?;
    f.can_fail = true;
    f.body = parse_block(lines, i, header, true)?;
    if f.returns.is_none() {
        return Ok(f);
    }
    let last = f.body.pop().expect("a block has a line");
    f.body.push(match last {
        Stmt::Call { expr, fails: None } if matches!(expr.kind, ExprKind::Load(_) | ExprKind::Send(..)) => {
            Stmt::Return { tok: expr.tok.clone(), value: Some(expr) }
        }
        Stmt::Post { value, url, tok, works: None, fails: None } => {
            let kind = ExprKind::Send(Sending::Post, Some(Box::new(value)), Box::new(url));
            Stmt::Return { value: Some(Expr { kind, tok: tok.clone() }), tok }
        }
        other => other,
    });
    Ok(f)
}

/// Every api is a service that everyone shares. The start file has those.
pub(crate) fn mark_apis(programs: &mut [(String, Program)]) -> Result<(), Error> {
    let mut services = Vec::new();
    for (file, p) in programs.iter() {
        for api in &p.apis {
            let (name, tok) = (&api.name, &api.tok);
            if programs[0].1.server.is_none() {
                return Err(tok_error(tok, "only a server has an `api`")
                    .help(format!("start {} with `server` and a name, like `server Shop`; a page asks its own server", programs[0].0))
                    .in_file(file));
            }
            if let Some(s) = programs[0].1.services.iter().find(|s| s.key() == name) {
                return Err(tok_error(&s.tok, format!("{name} is an `api`, and Marteko makes that itself"))
                    .help(format!("remove this line; `uses: {name} {}` works without it", lower_first(name)))
                    .in_file(&programs[0].0));
            }
            let class = api_class(name);
            services.push(ServiceDef {
                life: Life::Everyone,
                make: Expr { kind: ExprKind::New(class.clone(), None, Vec::new()), tok: tok.clone() },
                class,
                tok: tok.clone(),
                contract: Some((name.clone(), tok.clone())),
            });
        }
    }
    programs[0].1.services.extend(services);
    Ok(())
}
