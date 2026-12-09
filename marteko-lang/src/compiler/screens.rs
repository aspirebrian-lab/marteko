//! Apps with more than one page, and the parts that pages use.
//!
//! Every page and every part has its own file. What belongs to one of them (what it keeps, its
//! functions, what it shows) is in `page.rs`; what they have to do with each other is here.

use super::*;
use crate::parser::{Field, PartHandler, Prop, PropValue, ViewNode};

/// What others need to know about a page or a part.
pub(super) struct Screen {
    part: bool,
    /// The address of a page.
    address: String,
    /// What a part gets.
    inputs: Vec<(String, Type)>,
    events: Vec<(String, Type)>,
}

/// `page Home` or `part Menu`, to tell apart what belongs to which.
pub(super) fn key(p: &Program) -> Option<String> {
    let (name, _) = p.screen()?;
    Some(format!("{} {name}", if p.part.is_some() { "part" } else { "page" }))
}

/// Where a page without an address is.
const START: &str = "/";

fn address(p: &Program) -> &str {
    p.address.as_ref().map_or(START, |(a, _)| a)
}

fn parameter(segment: &str) -> Option<&str> {
    segment.strip_prefix('{')?.strip_suffix('}')
}

/// Checks which files are pages and parts. Returns true for an app with pages.
pub(super) fn check_files(programs: &[(String, Program)]) -> Result<bool, Error> {
    let (start_file, start) = &programs[0];
    let mut names: HashMap<&str, &str> = HashMap::new();
    let mut addresses: HashMap<&str, &str> = HashMap::new();
    let mut routes = HashMap::new();
    for (file, p) in programs {
        let own = (|| {
            let Some((name, tok)) = p.screen() else {
                if let Some((tok, _)) = &p.show {
                    return Err(tok_err(tok, "`show` belongs to a page")
                        .help("start this file with `page` and a name, like `page Home`, or with `part` and a name"));
                }
                if let Some(l) = p.listens.first() {
                    return Err(tok_err(&l.tok, "`listen to` is for pages")
                        .help("live events come to a page in the browser; start this file with `page Home`"));
                }
                return match &p.about {
                    Some((_, tok)) => Err(tok_err(tok, "`about` is for pages")
                        .help("it says what a page is about, for search engines")),
                    None => Ok(()),
                };
            };
            let what = if p.part.is_some() { "part" } else { "page" };
            if p.show.is_none() {
                return Err(tok_err(tok, format!("{what} {name} has no `show` block"))
                    .help("add `show` at the left edge, with what is on the screen indented below it"));
            }
            if let Some(other) = names.insert(name, file) {
                return Err(tok_err(tok, format!("{other} is called {name} already")).help("pick another name"));
            }
            if p.part.is_some() {
                return match &p.about {
                    Some((_, tok)) => Err(tok_err(tok, "only a page has an `about`")
                        .help("search engines show pages, not parts")),
                    None => Ok(()),
                };
            }
            if let Some((a, tok)) = &p.address {
                check_address(a, tok)?;
                if a.contains('{') {
                    let shape = a.split('/').map(|s| if parameter(s).is_some() { "{}" } else { s }).collect::<Vec<_>>().join("/");
                    if let Some(other) = routes.insert(shape, file) {
                        return Err(tok_err(tok, format!("this route has the same pattern as {other}")));
                    }
                }
            }
            if let Some(other) = addresses.insert(address(p), file) {
                let tok = p.address.as_ref().map_or(tok, |(_, tok)| tok);
                return Err(tok_err(tok, format!("{other} is at `{}` already", address(p)))
                    .help(format!("give every page its own address: `page {name} at \"/{}\"`", name.to_lowercase())));
            }
            Ok(())
        })();
        own.map_err(|e: Error| e.in_file(file))?;
    }
    if start.page.is_none() {
        let Some((file, p)) = programs.iter().find(|(_, p)| p.screen().is_some()) else {
            return Ok(false);
        };
        let (_, tok) = p.screen().expect("just found");
        return Err(tok_err(tok, "pages and parts belong in an app")
            .help(format!("{start_file} is where this program starts, and it is not a page; give the app its own folder (see `marteko new`)"))
            .in_file(file));
    }
    if !addresses.contains_key(START) {
        let (_, tok) = start.address.as_ref().expect("without one, it is at the start");
        return Err(tok_err(tok, "no page is at `/`, where everybody starts")
            .help("give one page that address: `page Home at \"/\"`")
            .in_file(start_file));
    }
    check_endless(programs)?;
    Ok(true)
}

fn check_address(address: &str, tok: &Token) -> Result<(), Error> {
    let good = |c: char| c.is_ascii_alphanumeric() || "-_/.{}".contains(c);
    let wrong = if !address.starts_with('/') {
        "an address starts with `/`"
    } else if address != START && address.ends_with('/') || address.contains("//") {
        "there is a `/` too many in this address"
    } else if !address.chars().all(good) || address.contains("..") {
        "an address has letters, digits, `-`, `_` and `/`"
    } else if address == "/api" || address.starts_with("/api/") {
        "everything below `/api` goes to your server"
    } else if address == "/__marteko_route.html" {
        "this address is reserved for the page router"
    } else if address.split('/').any(|s| s.contains(['{', '}']) && !parameter(s).is_some_and(|p| {
        !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })) {
        "a route input must be a whole part of the address, like `/pens/{id}`"
    } else {
        return Ok(());
    };
    Err(tok_err(tok, wrong).help("write it like this: `page Lists at \"/docs/lists\"`"))
}

/// A part that always shows itself never ends.
fn check_endless(programs: &[(String, Program)]) -> Result<(), Error> {
    // What is below `if` and `for each` is not always there.
    fn always<'a>(nodes: &'a [ViewNode], out: &mut Vec<(&'a str, &'a Token)>) {
        for node in nodes {
            match node {
                ViewNode::Use { part, tok, .. } => out.push((part, tok)),
                ViewNode::Element { children, .. } => always(children, out),
                _ => {}
            }
        }
    }
    let uses: HashMap<&str, Vec<(&str, &Token)>> = programs
        .iter()
        .filter_map(|(_, p)| {
            let mut out = Vec::new();
            always(&p.show.as_ref()?.1, &mut out);
            Some((p.part.as_ref()?.0.as_str(), out))
        })
        .collect();
    for (file, p) in programs {
        let Some((name, _)) = &p.part else { continue };
        for (first, tok) in &uses[name.as_str()] {
            let (mut seen, mut next) = (HashSet::new(), vec![*first]);
            while let Some(part) = next.pop() {
                if part == name {
                    return Err(tok_err(tok, format!("part {name} shows itself, so it never ends"))
                        .help("put `use` below an `if` or a `for each`, so that it stops somewhere")
                        .in_file(file));
                }
                if seen.insert(part) {
                    next.extend(uses.get(part).into_iter().flatten().map(|(p, _)| *p));
                }
            }
        }
    }
    Ok(())
}

/// The first `title` that is always the same: what the browser calls the page.
fn title(nodes: &[ViewNode]) -> Option<&str> {
    nodes.iter().find_map(|node| {
        let ViewNode::Element { tag, content, children, .. } = node else { return None };
        match content.as_ref().map(|c| &c.kind) {
            Some(ExprKind::Text(parts)) if tag == "title" => match parts.as_slice() {
                [crate::parser::TextPart::Lit(text)] => Some(text.as_str()),
                _ => None,
            },
            _ => title(children),
        }
    })
}

/// The Rust function that makes a page or a part.
fn show_name(name: &str) -> String {
    format!("__show_{name}")
}

impl Compiler {
    pub(super) fn learn_screens(&mut self, programs: &[(String, Program)]) -> Result<(), Error> {
        for (file, p) in programs {
            self.file.clone_from(file);
            let Some((name, _)) = p.screen() else { continue };
            let inputs = self.fields(&p.screen_inputs, "input").map_err(|e| e.in_file(file))?;
            if p.page.is_some() {
                let mut seen = HashSet::new();
                let at = p.address.as_ref().map_or_else(|| &p.page.as_ref().unwrap().1, |(_, tok)| tok);
                for name in address(p).split('/').filter_map(parameter) {
                    if !seen.insert(name) {
                        return Err(tok_err(at, format!("`{name}` occurs twice in the address")).in_file(file));
                    }
                    if !inputs.iter().any(|(input, _)| input == name) {
                        return Err(tok_err(at, format!("the address needs an `input: Number {name}`")).in_file(file));
                    }
                }
                for (field, (_, ty)) in p.screen_inputs.iter().zip(&inputs) {
                    if !seen.contains(field.name.as_str()) {
                        return Err(tok_err(&field.tok, format!("`{}` is not in the page address", field.name)).in_file(file));
                    }
                    if *ty != Type::Number {
                        return Err(tok_err(&field.tok, "a page address input must be a Number").in_file(file));
                    }
                }
            }
            for (Field { tok, .. }, (_, ty)) in p.screen_inputs.iter().zip(&inputs) {
                if self.has_class(ty) {
                    return Err(tok_err(tok, "a part cannot get a class yet")
                        .help("give it data: a `type`, texts, numbers or lists")
                        .in_file(file));
                }
            }
            let events = self.fields(&p.part_events, "event").map_err(|e| e.in_file(file))?;
            for (field, (_, ty)) in p.part_events.iter().zip(&events) {
                if self.has_class(ty) {
                    return Err(tok_err(&field.tok, "a part event needs a data value").in_file(file));
                }
            }
            let screen = Screen { part: p.part.is_some(), address: address(p).to_string(), inputs, events };
            self.screens.insert(name.clone(), screen);
        }
        Ok(())
    }

    /// All pages and parts, and the app that shows them.
    pub(super) fn screens(&mut self, programs: &[(String, Program)]) -> Result<String, Error> {
        let mut out = String::new();
        let mut pages = Vec::new();
        let mut routes = Vec::new();
        for (i, (file, p)) in programs.iter().enumerate() {
            let Some((name, _)) = p.screen() else { continue };
            self.file.clone_from(file);
            self.index.file = i;
            self.screen = key(p).expect("just checked");
            self.page_functions = self.functions_of.remove(file).unwrap_or_default();
            self.state.clear();
            self.loaded.clear();
            self.given = p.screen_inputs.iter().map(|f| f.name.clone()).collect();
            let inputs = self.screens[name].inputs.clone();
            let events = self.screens[name].events.clone();
            let code = self.page(p, &show_name(name), &inputs, &events).map_err(|e| e.in_file(file));
            out.push_str(&self.tolerate(code)?);
            if p.page.is_some() {
                let title = if address(p) == START { None } else { p.show.as_ref().and_then(|(_, nodes)| title(nodes)) };
                if inputs.is_empty() {
                    pages.push(format!(
                    "    ::marteko::router::Page {{ path: {:?}, title: {:?}, about: {:?}, show: {} }},\n",
                    address(p),
                    title.unwrap_or(""),
                    p.about.as_ref().map_or("", |(about, _)| about),
                    show_name(name),
                    ));
                } else {
                    let keys: Vec<_> = address(p).split('/').filter_map(parameter).collect();
                    let args: Vec<_> = inputs.iter().map(|(input, _)| {
                        let at = keys.iter().position(|key| *key == input).expect("checked route input");
                        format!("::marteko::signal(values[{at}])")
                    }).collect();
                    routes.push(format!(
                        "    ::marteko::router::Route {{ path: {:?}, title: {:?}, show: |values| {}({}) }},\n",
                        address(p), title.unwrap_or(""), show_name(name), args.join(", ")
                    ));
                }
            }
        }
        self.given.clear();
        write!(
            out,
            "/// Every page, with its address.\n\
             pub static __PAGES: [::marteko::router::Page; {}] = [\n{}];\n\n\
             pub static __ROUTES: [::marteko::router::Route; {}] = [\n{}];\n\n\
             pub fn __marteko_app() -> ::marteko::View {{\n    ::marteko::router::pages_with_routes(&__PAGES, &__ROUTES)\n}}\n\n\
             ::marteko::main!(__marteko_app);\n",
            pages.len(),
            pages.concat(), routes.len(), routes.concat()
        )
        .unwrap();
        Ok(out)
    }

    /// The closest name of a page, or of a part.
    fn unknown_screen(&self, name: &str, tok: &Token, part: bool) -> Error {
        let what = if part { "part" } else { "page" };
        if let Some(other) = self.screens.get(name) {
            let is = if other.part { "part" } else { "page" };
            return tok_err(tok, format!("{name} is a {is}, not a {what}")).help(if part {
                "write `link \"...\" to` and its name to go there"
            } else {
                "a link goes to a page; write `use` and its name to show a part"
            });
        }
        let names = self.screens.iter().filter(|(_, s)| s.part == part).map(|(n, _)| n.as_str());
        let e = tok_err(tok, format!("there is no {what} {name}"));
        match closest(name, names) {
            Some(s) => e.help(format!("did you mean `{s}`?")),
            None => e.help(format!("make a file that starts with `{what} {name}`")),
        }
    }

    /// `link "Next" to Queries`: its address, and a mark when you are there.
    pub(super) fn link_to(&mut self, code: String, tag: &str, page: &str, tok: &Token, props: &[Prop]) -> Result<String, Error> {
        self.access(page, tok)?;
        if tag != "a" {
            return Err(tok_err(tok, "only a `link` can go to a page").help(format!("write `link \"...\" to {page}`")));
        }
        let Some(screen) = self.screens.get(page).filter(|s| !s.part) else {
            return Err(self.unknown_screen(page, tok, false));
        };
        let a = screen.address.clone();
        if !screen.inputs.is_empty() {
            if let Some(prop) = props.iter().find(|prop| prop.name == "href" && !self.is_route_input(page, "href")) {
                return Err(tok_err(&prop.tok, "a link to a page with inputs gets its href from the page address"));
            }
            let mut args = Vec::new();
            for name in a.split('/').filter_map(parameter) {
                let mut matches = props.iter().filter(|prop| prop.name == name);
                let Some(prop) = matches.next() else {
                    return Err(tok_err(tok, format!("a link to {page} needs `with {name} ...`")));
                };
                if let Some(duplicate) = matches.next() {
                    return Err(tok_err(&duplicate.tok, format!("`{name}` is given twice")));
                }
                let PropValue::Expr(value) = &prop.value else {
                    return Err(tok_err(&prop.tok, "a route input needs a Number"));
                };
                if prop.when.is_some() {
                    return Err(tok_err(&prop.tok, "a route input cannot have `when`"));
                }
                args.push(self.expect(value, &Type::Number)?);
            }
            let pattern = a.split('/').map(|s| if parameter(s).is_some() { "{}" } else { s }).collect::<Vec<_>>().join("/");
            let (cap, _) = self.capture();
            return Ok(format!(
                "{{ {cap}let __href = ::marteko::follow(move || format!({pattern:?}, {})); {code}.attr(\"href\", __href).attr(\"aria-current\", ::marteko::reactive(move || __href.with(|href| ::marteko::router::is_here(href)).then_some(\"page\"))) }}",
                args.join(", ")
            ));
        }
        Ok(format!(
            "{code}.attr(\"href\", {a:?}).attr(\"aria-current\", ::marteko::reactive(|| ::marteko::router::is_here({a:?}).then_some(\"page\")))"
        ))
    }

    pub(super) fn is_route_input(&self, page: &str, name: &str) -> bool {
        self.screens.get(page).is_some_and(|s| !s.part && s.inputs.iter().any(|(n, _)| n == name))
    }

    pub(super) fn openui(&mut self, source: &Expr, parts: &[(String, Token)]) -> Result<String, Error> {
        let mut arms = Vec::new();
        for (index, (part, at)) in parts.iter().enumerate() {
            self.access(part, at)?;
            let Some(screen) = self.screens.get(part).filter(|screen| screen.part) else {
                return Err(self.unknown_screen(part, at, true));
            };
            if matches!(part.as_str(), "Stack" | "Query" | "Mutation" | "Action")
                || !part.starts_with(|c: char| c.is_ascii_uppercase())
                || !part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            {
                return Err(tok_err(at, format!("{part} cannot be an OpenUI component name")));
            }
            if parts[..index].iter().any(|(name, _)| name == part) {
                return Err(tok_err(at, format!("{part} is already allowed here")));
            }
            let mut values = String::new();
            let mut args = Vec::new();
            for (index, (name, ty)) in screen.inputs.iter().enumerate() {
                if !self.json_able(ty) {
                    return Err(tok_err(at, format!("OpenUI input {part}.{name} must be data")));
                }
                let ty = ty.rust();
                writeln!(values, "let __arg{index} = <{ty} as ::marteko::json::JsonValue>::from_json(&__args[{index}])?;").unwrap();
                args.push(format!("::marteko::signal(__arg{index})"));
            }
            args.extend(screen.events.iter().map(|_| "None".to_owned()));
            arms.push(format!(
                "{part:?} if __args.len() == {} => {{ {values} Some(Box::new(move || {}({}))) }},",
                screen.inputs.len(), show_name(part), args.join(", ")
            ));
        }
        self.reads_signal = false;
        let text = self.expect(source, &Type::Text)?;
        let render = format!(
            "::marteko::openui::render(&({text}), |__name, __args| match __name {{ {} _ => None }})",
            arms.join(" ")
        );
        if self.reads_signal {
            let (cap, _) = self.capture();
            Ok(format!("::marteko::IntoView::into_view({{ {cap}move || {render} }})"))
        } else {
            Ok(render)
        }
    }

    /// `use Example with name "Lists"`. What it gets stays the same as what was given.
    pub(super) fn use_part(&mut self, part: &str, tok: &Token, given: &[(String, Token, Expr)], handlers: &[PartHandler]) -> Result<String, Error> {
        self.access(part, tok)?;
        let Some(screen) = self.screens.get(part).filter(|s| s.part) else {
            return Err(self.unknown_screen(part, tok, true));
        };
        let inputs = screen.inputs.clone();
        let events = screen.events.clone();
        for (i, (name, at, _)) in given.iter().enumerate() {
            if !inputs.iter().any(|(n, _)| n == name) {
                let e = tok_err(at, format!("part {part} does not get `{name}`"));
                return Err(match closest(name, inputs.iter().map(|(n, _)| n.as_str())) {
                    Some(s) => e.help(format!("did you mean `{s}`?")),
                    None => e.help(format!("add it to the first line of its file: `part {part} with Text {name}`")),
                });
            }
            if given[..i].iter().any(|(n, ..)| n == name) {
                return Err(tok_err(at, format!("`{name}` is given twice")));
            }
        }
        let mut args = Vec::new();
        for (name, ty) in &inputs {
            let Some((_, at, value)) = given.iter().find(|(n, ..)| n == name) else {
                return Err(tok_err(tok, format!("part {part} also needs `{name}`"))
                    .help(format!("write `use {part} with {name} ...`; it is a {}", ty.show())));
            };
            self.index.see(at, &format!("part {part}.{name}"), Some(format!("{} {name}", ty.show())), "given to the part".into());
            self.reads_signal = false;
            let code = self.expect(value, ty)?;
            args.push(if self.reads_signal {
                let (cap, _) = self.capture();
                format!("::marteko::follow({{ {cap}move || {code} }})")
            } else {
                format!("::marteko::signal({code})")
            });
        }
        for (i, handler) in handlers.iter().enumerate() {
            if !events.iter().any(|(name, _)| name == &handler.event) {
                return Err(tok_err(&handler.tok, format!("part {part} does not send `{}`", handler.event)));
            }
            if handlers[..i].iter().any(|other| other.event == handler.event) {
                return Err(tok_err(&handler.tok, format!("there is already a `when {}` here", handler.event)));
            }
        }
        for (name, ty) in &events {
            let Some(handler) = handlers.iter().find(|handler| &handler.event == name) else {
                args.push("None".into());
                continue;
            };
            let declared = self.resolve(&handler.value.ty)?;
            if &declared != ty {
                return Err(tok_err(&handler.value.tok, format!("event `{name}` sends {}, so this handler needs the same type", ty.show())));
            }
            let binding = &handler.value.name;
            let rust = ident(binding);
            let (cap, mut shadows) = self.capture();
            let var = self.index.made(&handler.value.tok, binding, Var::new(ty.clone(), rust.clone()));
            shadows.retain(|(name, _)| name != binding);
            shadows.push((binding.clone(), var));
            let body = self.later(&handler.body, 2, shadows, false)?;
            args.push(format!("{{ {cap}Some(::std::rc::Rc::new(move |mut {rust}: {}| {{\n{body}}})) }}", ty.rust()));
        }
        Ok(format!("{}({})", show_name(part), args.join(", ")))
    }

    pub(super) fn send_part_event(&mut self, name: &str, tok: &Token, value: &Expr, depth: usize) -> Result<String, Error> {
        let Some(part) = self.screen.strip_prefix("part ").filter(|_| self.in_page) else {
            return Err(tok_err(tok, "`send ... to` can only send a part's event"));
        };
        let events = &self.screens[part].events;
        let Some((at, (_, ty))) = events.iter().enumerate().find(|(_, (event, _))| event == name) else {
            return Err(tok_err(tok, format!("part {part} does not send `{name}`"))
                .help(format!("declare the event with `sends: Number {name}`")));
        };
        let ty = ty.clone();
        let code = self.expect(value, &ty)?;
        Ok(format!("{}{{ let __value = {code}; if let Some(__send) = page.__event_{at}.get_untracked() {{ __send(__value); }} }}\n", indent(depth)))
    }

    /// The examples that are next to each other. Each is a whole program, so that who reads it
    /// can use it. Those with a file belong together, as in one folder.
    pub(super) fn check_examples(&self, nodes: &[ViewNode]) -> Result<(), Error> {
        let mut folder = Vec::new();
        for node in nodes {
            let ViewNode::Code { example, file, .. } = node else { continue };
            match file {
                None => check_example(&[("example.mko".to_string(), example)])?,
                Some((name, tok)) => {
                    if !name.ends_with(".mko") && !crate::parser::is_settings(name) {
                        return Err(tok_err(tok, "an example is Marteko, in a `.mko` file or in app.settings")
                            .help("show other text with `pre \"...\"`"));
                    }
                    if folder.iter().any(|(n, _)| n == name) {
                        return Err(tok_err(tok, format!("there is a {name} next to this one already"))
                            .help("examples next to each other are one program; put another one in its own `section`"));
                    }
                    folder.push((name.clone(), example));
                }
            }
        }
        if folder.is_empty() { Ok(()) } else { check_example(&folder) }
    }

    /// An example on the screen, in colours.
    pub(super) fn example(&self, example: &Example, file: Option<&str>) -> String {
        let parts = crate::colours::colour(&example.text, &page::is_element);
        let code = format!("::marteko::code_block(&{parts:?})");
        match file {
            Some(file) => format!(
                "::marteko::el(\"figure\").class(\"mk-code-file\").child((::marteko::el(\"figcaption\").child({file:?}), {code}))"
            ),
            None => code,
        }
    }
}

/// Compiles an example. An error shows the line on the page.
fn check_example(files: &[(String, &Example)]) -> Result<(), Error> {
    let mut texts: Vec<(String, String)> = files.iter().map(|(name, e)| (name.clone(), e.text.clone())).collect();
    texts.sort_by_key(|(name, _)| crate::parser::is_settings(name));
    let Err(mut e) = crate::compile_app(&texts) else { return Ok(()) };
    let at = e.file.take().unwrap_or_else(|| texts[0].0.clone());
    let (_, example) = files.iter().find(|(name, _)| *name == at).unwrap_or(&files[0]);
    e.line += example.line - 1;
    e.col += example.indent;
    e.message = format!("this example does not work: {}", e.message);
    Err(e)
}
