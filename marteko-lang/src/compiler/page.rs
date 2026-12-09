//! Pages: what a page keeps, its functions, and `show`.
//!
//! A page compiles to the Marteko framework:
//!
//! - every value the page keeps becomes a signal in a small `__Page` struct
//!   (it is `Copy`, so every event handler can hold it);
//! - the functions of the page become methods of `__Page`;
//! - `show` becomes elements; anything that reads a kept value becomes a
//!   closure, so exactly that text, attribute or list follows the value.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use super::{Compiler, Type, Var, err, ident, indent, stmt_tok, tok_err};
use crate::error::{Error, closest};
use crate::lexer::Token;
use crate::parser::{Expr, ExprKind, Handler, Program, Prop, PropValue, Stmt, TypeDef, ViewNode};

/// Marteko words for things on the screen: word, HTML tag, Marteko class.
const WORDS: &[(&str, &str, Option<&str>)] = &[
    ("title", "h1", None),
    ("heading", "h2", None),
    ("subheading", "h3", None),
    ("paragraph", "p", None),
    ("text", "span", None),
    ("bold", "strong", None),
    ("section", "section", None),
    ("list", "ul", None),
    ("item", "li", None),
    ("form", "form", None),
    ("button", "button", Some("mk-button")),
    ("input", "input", Some("mk-input")),
    ("row", "div", Some("mk-row")),
    ("stack", "div", Some("mk-stack")),
    ("link", "a", None),
    ("image", "img", None),
];

/// Real HTML tags, the escape hatch.
const HTML_TAGS: &[&str] = &[
    "div",
    "span",
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "ul",
    "ol",
    "li",
    "a",
    "img",
    "nav",
    "header",
    "footer",
    "main",
    "aside",
    "article",
    "section",
    "label",
    "strong",
    "em",
    "small",
    "code",
    "pre",
    "table",
    "thead",
    "tbody",
    "tr",
    "td",
    "th",
    "hr",
    "br",
    "blockquote",
    "figure",
    "figcaption",
    "time",
    "textarea",
];

const EVENTS: &[&str] = &["clicked", "sent", "typed"];
const BUTTON_STYLES: &[&str] = &["primary", "ghost", "danger"];

/// Can this be on the screen?
pub(super) fn is_element(word: &str) -> bool {
    WORDS.iter().any(|(w, _, _)| *w == word) || HTML_TAGS.contains(&word)
}

impl Compiler {
    /// What the page keeps, as names in scope.
    pub(super) fn page_scope(&self) -> HashMap<String, Var> {
        self.state
            .iter()
            .map(|(name, ty)| {
                let mut var = Var::new(ty.clone(), format!("page.{}", ident(name)));
                var.signal = true;
                (name.clone(), self.kept(name, var))
            })
            .collect()
    }

    /// For editors: something that a page or a part keeps, or that a part got.
    fn kept(&self, name: &str, var: Var) -> Var {
        let note = match &self.screen {
            screen if self.given.iter().any(|g| g == name) => {
                if screen.starts_with("part ") { "given to the part" } else { "from the page address" }
            }
            screen if screen.starts_with("part ") => "kept by the part",
            _ => "kept by the page",
        };
        self.index.described(&format!("{}.{name}", self.screen), note.into(), var)
    }

    /// `x` or `name of x` where `x` is kept by the page: the signal, the
    /// field path inside it, and the type.
    pub(super) fn signal_target(
        &mut self,
        expr: &Expr,
    ) -> Result<Option<(String, String, Type)>, Error> {
        match &expr.kind {
            ExprKind::Name(n) => Ok(match self.lookup(n) {
                Some(v) if v.signal => {
                    self.index.see_var(&expr.tok, n, v);
                    Some((v.path.clone(), String::new(), v.ty.clone()))
                }
                _ => None,
            }),
            ExprKind::Field(base, field) => match self.signal_target(base)? {
                Some((sig, rest, ty)) => {
                    let fty = self.field_type(&ty, field, expr)?;
                    Ok(Some((sig, format!("{rest}.{}", ident(field)), fty)))
                }
                None => Ok(None),
            },
            _ => Ok(None),
        }
    }

    /// Can this type be sent as JSON, and read from it?
    pub(super) fn json_able(&self, ty: &Type) -> bool {
        match ty {
            Type::Number | Type::Id | Type::Text | Type::Boolean | Type::Decimal => true,
            Type::Password | Type::Secret => false,
            Type::List(t) => self.json_able(t),
            Type::Named(n, _) => self.types.contains_key(n),
            Type::Nothing | Type::Param(_) => false,
            Type::Maybe(t) => self.json_able(t),
        }
    }

    /// Includes record fields so a change inside a list or record invalidates old state.
    fn reload_shape(&self, ty: &Type, seen: &mut HashSet<String>) -> Option<String> {
        Some(match ty {
            Type::Number | Type::Id | Type::Text | Type::Boolean | Type::Decimal => ty.show(),
            Type::List(item) => format!("list({})", self.reload_shape(item, seen)?),
            Type::Maybe(item) => format!("optional({})", self.reload_shape(item, seen)?),
            Type::Named(name, args) if args.is_empty() && !self.choices.contains_key(name) => {
                let fields = self.types.get(name)?;
                if !seen.insert(name.clone()) {
                    return Some(name.clone());
                }
                let mut fields: Vec<_> = fields.iter().collect();
                fields.sort_by(|(left, _), (right, _)| left.cmp(right));
                let shape = fields.into_iter().map(|(field, ty)| {
                    Some(format!("{field}:{}", self.reload_shape(ty, seen)?))
                }).collect::<Option<Vec<_>>>()?;
                format!("{name}({})", shape.join(","))
            }
            _ => return None,
        })
    }

    pub(super) fn reload_record(&self, def: &TypeDef) -> String {
        let ty = Type::Named(def.name.clone(), Vec::new());
        if self.reload_shape(&ty, &mut HashSet::new()).is_none() {
            return String::new();
        }
        let mut to = Vec::new();
        let mut from = Vec::new();
        for (name, _) in &self.types[&def.name] {
            let field = ident(name);
            to.push(format!("({name:?}, ::marteko::reload::Value::save(&self.{field}))"));
            from.push(format!("{field}: ::marteko::reload::Value::restore(value.get({name:?}))?"));
        }
        format!(
            "impl ::marteko::reload::Value for {} {{\n    fn save(&self) -> ::marteko::json::Json {{ ::marteko::json::Json::object::<&str>([{}]) }}\n    fn restore(value: &::marteko::json::Json) -> Option<Self> {{ if !matches!(value, ::marteko::json::Json::Object(_)) {{ return None; }} Some(Self {{ {} }}) }}\n}}\n\n",
            def.name, to.join(", "), from.join(", ")
        )
    }

    /// `impl JsonValue` for a `type`: its fields by name.
    pub(super) fn json_impl(&self, def: &TypeDef) -> String {
        let fields = &self.types[&def.name];
        let to: Vec<String> = fields
            .iter()
            .map(|(n, _)| {
                format!(
                    "({n:?}, ::marteko::json::JsonValue::to_json(&self.{}))",
                    ident(n)
                )
            })
            .collect();
        // The same as text, without making a `Json` first.
        let mut write = String::new();
        for (i, (n, _)) in fields.iter().enumerate() {
            let start = format!("{}\"{n}\":", if i == 0 { "{" } else { "," });
            write.push_str(&format!(
                "        out.push_str({start:?});\n        ::marteko::json::JsonValue::write_json(&self.{}, out);\n",
                ident(n)
            ));
        }
        let end = if fields.is_empty() { "{}" } else { "}" };
        let from: Vec<String> = fields
            .iter()
            .map(|(n, _)| {
                format!(
                    "{}: ::marteko::json::JsonValue::from_json(json.get({n:?}))?",
                    ident(n)
                )
            })
            .collect();
        format!(
            "impl ::marteko::json::JsonValue for {name} {{\n    fn to_json(&self) -> ::marteko::json::Json {{\n        ::marteko::json::Json::object([{to}])\n    }}\n    fn write_json(&self, out: &mut String) {{\n{write}        out.push_str({end:?});\n    }}\n    fn from_json(json: &::marteko::json::Json) -> Option<Self> {{\n        Some({name} {{ {from} }})\n    }}\n}}\n\n",
            name = def.name,
            to = to.join(", "),
            from = from.join(", "),
        )
    }

    /// Rust code that copies the local names a closure uses, and the same
    /// names as readonly, for the scope inside the closure.
    pub(super) fn capture(&self) -> (String, Vec<(String, Var)>) {
        let mut names: Vec<(&String, &Var)> = Vec::new();
        let mut seen = HashSet::new();
        for scope in self.scopes.iter().rev() {
            for (name, var) in scope {
                if seen.insert(name.clone()) && !var.signal && var.path == ident(name) {
                    names.push((name, var));
                }
            }
        }
        names.sort_by(|a, b| a.0.cmp(b.0));
        let mut code = String::new();
        let mut shadows = Vec::new();
        for (name, var) in names {
            write!(code, "let {0} = {0}.clone(); ", var.path).unwrap();
            let mut copy = Var::new(var.ty.clone(), var.path.clone());
            copy.readonly = true;
            copy.def = var.def;
            copy.note.clone_from(&var.note);
            shadows.push((name.clone(), copy));
        }
        (code, shadows)
    }

    /// Statements that run later (an event, a server reply), in a closure.
    pub(super) fn later(
        &mut self,
        body: &[Stmt],
        depth: usize,
        shadows: Vec<(String, Var)>,
        handler: bool,
    ) -> Result<String, Error> {
        let in_function = self.in_function.take();
        let can_fail = std::mem::replace(&mut self.can_fail, false);
        let fail_handler = self.handler.take();
        let in_handler = std::mem::replace(&mut self.in_handler, 0);
        self.scopes.push(shadows.into_iter().collect());
        let result = if handler {
            self.handler_code(body, depth)
        } else {
            self.block(body, depth)
        };
        self.scopes.pop();
        self.in_function = in_function;
        self.can_fail = can_fail;
        self.handler = fail_handler;
        self.in_handler = in_handler;
        result
    }

    /// `post value to "/api/..."`, with `if it works` and `if it fails`.
    pub(super) fn post(
        &mut self,
        value: &Expr,
        url: &Expr,
        tok: &Token,
        works: Option<&Handler>,
        fails: Option<&Handler>,
        depth: usize,
    ) -> Result<String, Error> {
        if !self.page_mode {
            return Err(tok_err(tok, "`post` is for pages").help(
                "it sends something from the browser to a server; a program cannot do that yet",
            ));
        }
        let (body, ty) = self.expr(value, None)?;
        if !self.json_able(&ty) {
            return Err(
                err(value, format!("a {} cannot be sent to a server", ty.show()))
                    .help("send a `type` (data), a text, a number or a list of those"),
            );
        }
        let address = self.expect(url, &Type::Text)?;
        let pad = indent(depth);
        let inner = indent(depth + 3);
        let (cap, shadows) = self.capture();
        let works_code = match works {
            Some((_, block)) => self.later(block, depth + 3, shadows.clone(), false)?,
            None => String::new(),
        };
        let fails_code = match fails {
            Some((_, block)) => self.later(block, depth + 3, shadows, true)?,
            None => format!(
                "{inner}::marteko::browser::warn(&format!(\"Could not post to {{}}: {{}}\", __what, error));\n"
            ),
        };
        Ok(format!(
            "{pad}{{\n\
             {pad}    let __body = ::marteko::json::JsonValue::to_json_string(&{body});\n\
             {pad}    let __url: String = {address};\n\
             {pad}    let __what = __url.clone();\n\
             {pad}    ::marteko::net::post_json(&__url, &__body, {{ {cap}move |__reply: ::marteko::net::Response| {{\n\
             {pad}        if __reply.ok() {{\n\
             {works_code}\
             {pad}        }} else {{\n\
             {pad}            let error = __reply.error_text();\n\
             {fails_code}\
             {pad}        }}\n\
             {pad}    }} }});\n\
             {pad}}}\n"
        ))
    }

    // ------------------------------------------------------------------
    // The page
    // ------------------------------------------------------------------

    /// A whole page or part: what it keeps, its functions, and `show_name`, which makes it.
    /// `inputs` is what a part gets.
    pub(super) fn page(&mut self, program: &Program, show_name: &str, inputs: &[(String, Type)], events: &[(String, Type)]) -> Result<String, Error> {
        let part = program.part.is_some();
        let what = if part { "part" } else { "page" };
        self.in_page = true;
        self.in_function = None;
        self.can_fail = false;
        self.class = None;
        self.scopes = vec![HashMap::new()];

        // What the page keeps.
        let mut fields = String::new();
        let mut make = String::new();
        let mut init = String::new();
        let mut args = Vec::new();
        let mut reload_fields = Vec::new();
        let mut reload_types = Vec::new();
        for (name, ty) in inputs {
            let id = ident(name);
            writeln!(fields, "    {id}: ::marteko::Signal<{}>,", ty.rust()).unwrap();
            writeln!(make, "        {id},").unwrap();
            args.push(format!("{id}: ::marteko::Signal<{}>", ty.rust()));
            let mut var = Var::new(ty.clone(), format!("page.{id}"));
            var.signal = true;
            let var = self.kept(name, var);
            self.scopes[0].insert(name.clone(), var);
            self.state.push((name.clone(), ty.clone()));
        }
        for (i, (_, ty)) in events.iter().enumerate() {
            let slot = format!("__event_{i}");
            let callback = format!("Option<::std::rc::Rc<dyn Fn({})>>", ty.rust());
            writeln!(fields, "    {slot}: ::marteko::Signal<{callback}>,").unwrap();
            writeln!(make, "        {slot}: ::marteko::signal({slot}),").unwrap();
            args.push(format!("{slot}: {callback}"));
        }
        for stmt in &program.main {
            let Stmt::Let {
                ty,
                name,
                tok,
                value,
                nothing,
                fails,
            } = stmt
            else {
                return Err(
                    tok_err(stmt_tok(stmt), format!("a {what} only keeps values at the top"))
                        .help(format!("put this in a `when` block inside `show`, or in a function of the {what}")),
                );
            };
            if let Some((t, _)) = nothing.as_ref().or(fails.as_ref()) {
                return Err(
                    tok_err(t, format!("what a {what} keeps cannot have an `if ...` block"))
                        .help(format!("do this in a function of the {what}, or in a `when` block")),
                );
            }
            let declared = self.resolve(ty)?;
            if self.has_class(&declared) {
                return Err(err(value, format!("a {what} cannot keep a class yet"))
                    .help("keep data: a `type`, texts, numbers or lists"));
            }
            if self.lookup(name).is_some() {
                return Err(
                    tok_err(tok, format!("`{name}` exists already")).help("pick another name")
                );
            }
            let id = ident(name);
            let rust = declared.rust();
            writeln!(fields, "    {id}: ::marteko::Signal<{rust}>,").unwrap();
            writeln!(
                make,
                "        {id}: ::marteko::signal(<{rust} as Default>::default()),"
            )
            .unwrap();
            if let ExprKind::Load(url) = &value.kind {
                if !self.json_able(&declared) {
                    return Err(err(
                        value,
                        format!("a {} cannot come from a server", declared.show()),
                    )
                    .help("load a `type` (data), a text, a number or a list of those"));
                }
                let address = self.expect(url, &Type::Text)?;
                writeln!(fields, "    __reload_{name}: ::marteko::Signal<u64>,").unwrap();
                writeln!(make, "        __reload_{name}: ::marteko::signal(0u64),").unwrap();
                writeln!(
                    init,
                    "    ::marteko::net::load_into(page.{id}, move || {address}, page.__reload_{name});"
                )
                .unwrap();
                self.loaded.push(name.clone());
            } else {
                let code = self.let_value(value, &declared, name)?;
                if !part && let Some(shape) = self.reload_shape(&declared, &mut HashSet::new()) {
                    reload_types.push(format!("{name}:{shape}"));
                    reload_fields.push(format!("({name:?}, page.{id}.with_untracked(::marteko::reload::Value::save))"));
                    writeln!(init, "    page.{id}.set(__dev_saved.as_ref().and_then(|v| ::marteko::reload::Value::restore(v.get({name:?}))).unwrap_or_else(|| {code}));").unwrap();
                } else {
                    writeln!(init, "    page.{id}.set({code});").unwrap();
                }
            }
            let mut var = Var::new(declared.clone(), format!("page.{id}"));
            var.signal = true;
            let var = self.kept(name, var);
            self.scopes[0].insert(name.clone(), var);
            self.state.push((name.clone(), declared));
        }

        if !reload_fields.is_empty() {
            reload_types.sort();
            let schema = format!("{}:{}", self.screen, reload_types.join(";"));
            let dev = "cfg!(target_arch = \"wasm32\") && option_env!(\"MARTEKO_DEV_RELOAD\") == Some(\"1\")";
            init.insert_str(0, &format!("    let __dev_saved = if {dev} {{ ::marteko::reload::restore({schema:?}) }} else {{ None }};\n"));
            writeln!(
                init,
                "    if {dev} {{ ::marteko::reload::watch({schema:?}, move || ::marteko::json::Json::object([{}])); }}",
                reload_fields.join(", ")
            ).unwrap();
        }

        // Live events: `listen to "/api/events" with ServerEvent event`.
        for listen in &program.listens {
            let ty = self.resolve(&listen.ty)?;
            if !self.json_able(&ty) {
                return Err(tok_err(
                    &listen.name_tok,
                    format!("a {} cannot come from a server", ty.show()),
                )
                .help("listen with a `type` (data) that describes what the server sends"));
            }
            if self.lookup(&listen.name).is_some() {
                return Err(tok_err(
                    &listen.name_tok,
                    format!("`{}` exists already", listen.name),
                )
                .help("pick another name for each event"));
            }
            let address = self.expect(&listen.url, &Type::Text)?;
            let n = ident(&listen.name);
            let rust = ty.rust();
            let var = Var::new(ty, n.clone());
            let var = self.index.made(&listen.name_tok, &listen.name, var);
            let body = self.later(
                &listen.body,
                2,
                vec![(listen.name.clone(), var)],
                false,
            )?;
            writeln!(
                init,
                "    {{
        let __what: String = {address};
        ::marteko::net::subscribe(&__what.clone(), move |__data: String| {{
            let Some(mut {n}) = <{rust} as ::marteko::json::JsonValue>::from_json_str(&__data) else {{
                ::marteko::browser::warn(&format!(\"{{}} sent something that is not a {}: {{}}\", __what, __data));
                return;
            }};
{body}        }});
    }}",
                listen.ty.show()
            )
            .unwrap();
        }

        // The functions of the page.
        let mut methods = String::new();
        for f in &program.functions {
            let code = self.function(f, None);
            let code = self.tolerate(code)?;
            for line in code.lines() {
                if line.is_empty() {
                    methods.push('\n');
                } else {
                    writeln!(methods, "    {line}").unwrap();
                }
            }
        }

        // What is on the screen.
        self.in_function = None;
        self.can_fail = false;
        self.scopes = vec![self.page_scope()];
        let (_, nodes) = program.show.as_ref().expect("checked in check_files");
        let (kids, _) = self.view_nodes(nodes, None, false)?;
        let root = match part {
            true => format!("vec![{}]", kids.join(", ")),
            false => format!("::marteko::el(\"main\").class(\"page\").child(vec![{}])", kids.join(", ")),
        };
        let (name, _) = program.screen().expect("checked in check_files");
        let kept = format!("__{}{name}", if part { "Part" } else { "Page" });

        Ok(format!(
            "/// What {what} {name} keeps. Every value is a signal: the screen follows it.\n\
             #[derive(Clone, Copy)]\n\
             struct {kept} {{\n{fields}}}\n\n\
             impl {kept} {{\n{methods}}}\n\n\
             fn {show_name}({args}) -> ::marteko::View {{\n\
             \x20   let page = {kept} {{\n{make}    }};\n\
             {init}\
             \x20   ::marteko::IntoView::into_view({root})\n\
             }}\n\n",
            args = args.join(", ")
        ))
    }

    pub(super) fn has_class(&self, ty: &Type) -> bool {
        match ty {
            Type::List(t) => self.has_class(t),
            Type::Named(n, _) => self.classes.contains_key(n),
            _ => false,
        }
    }

    // ------------------------------------------------------------------
    // show
    // ------------------------------------------------------------------

    /// Children of an element (or of `show`), and the `when` and `disabled`
    /// lines that change the element itself.
    fn view_nodes(
        &mut self,
        nodes: &[ViewNode],
        parent: Option<&str>,
        in_form: bool,
    ) -> Result<(Vec<String>, Vec<String>), Error> {
        let mut kids = Vec::new();
        let mut changes = Vec::new();
        let mut events: Vec<&str> = Vec::new();
        self.check_examples(nodes)?;
        for node in nodes {
            match node {
                ViewNode::Use { part, tok, given, handlers } => kids.push(self.use_part(part, tok, given, handlers)?),
                ViewNode::Code { example, file, .. } => {
                    let code = self.example(example, file.as_ref().map(|(name, _)| name.as_str()));
                    kids.push(format!("::marteko::IntoView::into_view({code})"));
                }
                ViewNode::Element { .. } => {
                    let code = self.element(node, in_form)?;
                    kids.push(format!("::marteko::IntoView::into_view({code})"));
                }
                ViewNode::Chart { bar, list, across, series } => {
                    kids.push(self.chart(*bar, list, across, series)?);
                }
                ViewNode::OpenUi { source, parts } => kids.push(self.openui(source, parts)?),
                ViewNode::ForEach {
                    ty,
                    name,
                    name_tok,
                    list,
                    body,
                    ..
                } => {
                    let declared = self.resolve(ty)?;
                    self.reads_signal = false;
                    let (items, list_ty) = self.expr(list, None)?;
                    let Type::List(item) = list_ty else {
                        return Err(err(
                            list,
                            format!("`for each` needs a list, and this is a {}", list_ty.show()),
                        ));
                    };
                    if *item != declared {
                        return Err(tok_err(
                            name_tok,
                            format!(
                                "the items in this list are {}, not {}",
                                item.show(),
                                declared.show()
                            ),
                        )
                        .help(format!("write `for each {} {name} in ...`", item.show())));
                    }
                    if self.lookup(name).is_some() {
                        return Err(tok_err(name_tok, format!("`{name}` exists already"))
                            .help("pick another name for the items"));
                    }
                    let (cap, _) = self.capture();
                    let key = self.key_of(&declared);
                    let n = ident(name);
                    let var = Var::new(declared.clone(), n.clone());
                    let var = self.index.made(name_tok, name, var);
                    self.scopes.push(HashMap::from([(name.clone(), var)]));
                    let result = self.view_nodes(body, None, in_form);
                    self.scopes.pop();
                    let (row, _) = result?;
                    let rust = declared.rust();
                    kids.push(format!(
                        "::marteko::each({{ {cap}move || {items} }}, |__x: &{rust}| {key}, {{ {cap}move |mut {n}: {rust}| -> ::marteko::View {{ ::marteko::IntoView::into_view(vec![{}]) }} }})",
                        row.join(", ")
                    ));
                }
                ViewNode::If {
                    branches,
                    otherwise,
                    ..
                } => {
                    let code = self.view_if(branches, otherwise.as_deref(), in_form)?;
                    kids.push(code);
                }
                ViewNode::When { event, tok, body } => {
                    let Some(tag) = parent else {
                        return Err(tok_err(tok, "`when` belongs to something on the screen")
                            .help("put it below a `button` or a `form`, indented one step more"));
                    };
                    if !EVENTS.contains(&event.as_str()) {
                        let e = tok_err(tok, format!("`when {event}` is not an event"));
                        return Err(match closest(event, EVENTS.iter().copied()) {
                            Some(s) => e.help(format!("did you mean `when {s}`?")),
                            None => e.help("use `when clicked`, `when sent` (a form) or `when typed` (an input)"),
                        });
                    }
                    if events.contains(&event.as_str()) {
                        return Err(tok_err(
                            tok,
                            format!("there is already a `when {event}` here"),
                        )
                        .help("put everything that should happen in one block"));
                    }
                    events.push(event);
                    let fits = match event.as_str() {
                        "sent" => tag == "form",
                        "typed" => tag == "input" || tag == "textarea",
                        _ => true,
                    };
                    if !fits {
                        let what = if event == "sent" {
                            "a `form`"
                        } else {
                            "an `input`"
                        };
                        return Err(tok_err(tok, format!("only {what} can be {event}"))
                            .help(format!("move `when {event}` below {what}")));
                    }
                    let (cap, shadows) = self.capture();
                    let code = self.later(body, 2, shadows, false)?;
                    changes.push(match event.as_str() {
                        "clicked" => format!(".on_click({{ {cap}move |_| {{\n{code}}} }})"),
                        "sent" => format!(".on_submit({{ {cap}move || {{\n{code}}} }})"),
                        _ => format!(".on(\"input\", {{ {cap}move |_| {{\n{code}}} }})"),
                    });
                }
                ViewNode::Disabled { cond, tok } => {
                    let Some(tag) = parent else {
                        return Err(tok_err(
                            tok,
                            "`disabled when` belongs to a button or an input",
                        )
                        .help("put it below a `button` or an `input`, indented one step more"));
                    };
                    if !matches!(tag, "button" | "input" | "textarea") {
                        return Err(tok_err(tok, "only a button or an input can be disabled"));
                    }
                    let (cap, _) = self.capture();
                    let code = self.condition(cond)?;
                    changes.push(format!(".disabled({{ {cap}move || {code} }})"));
                }
            }
        }
        Ok((kids, changes))
    }

    fn chart(
        &mut self,
        bar: bool,
        list: &Expr,
        across: &(String, Token),
        series: &[(Expr, (String, Token))],
    ) -> Result<String, Error> {
        let (items, ty) = self.expr(list, None)?;
        let Type::List(item) = ty else {
            return Err(err(list, format!("a chart needs a list, and this is a {}", ty.show())));
        };
        let field_type = |field: &(String, Token)| {
            self.field_type(&item, &field.0, &Expr { kind: ExprKind::Name(field.0.clone()), tok: field.1.clone() })
        };
        let axis_type = field_type(across)?;
        if !(axis_type.numeric() || bar && axis_type == Type::Text) {
            let wanted = if bar { "Number, Decimal or Text" } else { "Number or Decimal" };
            return Err(tok_err(&across.1, format!("the chart's `across` field needs {wanted}, and `{}` is {}", across.0, axis_type.show())));
        }
        let mut values = Vec::new();
        for (_, field) in series {
            let ty = field_type(field)?;
            if !ty.numeric() {
                return Err(tok_err(&field.1, format!("chart series need a Number or Decimal field, and `{}` is {}", field.0, ty.show())));
            }
            let field = ident(&field.0);
            values.push(format!("(__row.{field} as f64, __row.{field}.to_string())"));
        }
        let mut names = Vec::new();
        for (label, _) in series {
            let (code, ty) = self.expr(label, None)?;
            if ty != Type::Text {
                return Err(err(label, format!("a chart label needs Text, and this is {}", ty.show())));
            }
            names.push(code);
        }
        let axis = ident(&across.0);
        let x = if bar { "0.0".into() } else { format!("__row.{axis} as f64") };
        let (cap, _) = self.capture();
        Ok(format!(
            "::marteko::IntoView::into_view({{ {cap}move || ::marteko::chart({bar}, {:?}, vec![{}], ({items}).iter().map(|__row| (__row.{axis}.to_string(), {x}, vec![{}])).collect()) }})",
            across.0, names.join(", "), values.join(", ")
        ))
    }

    /// How `each` recognises an item: its `id`, or the item itself.
    fn key_of(&self, item: &Type) -> String {
        match item {
            Type::Number | Type::Id | Type::Text | Type::Boolean => "__x.clone()".into(),
            Type::Named(n, _)
                if self.types.get(n).is_some_and(|f| {
                    f.iter().any(|(name, t)| {
                        name == "id" && matches!(t, Type::Id | Type::Number | Type::Text)
                    })
                }) =>
            {
                "__x.id.clone()".into()
            }
            _ => "format!(\"{:?}\", __x)".into(),
        }
    }

    fn view_if(
        &mut self,
        branches: &[(Expr, Vec<ViewNode>)],
        otherwise: Option<&[ViewNode]>,
        in_form: bool,
    ) -> Result<String, Error> {
        let (cond, body) = &branches[0];
        let (cap, _) = self.capture();
        let test = self.condition(cond)?;
        let (then, _) = self.view_nodes(body, None, in_form)?;
        let then = format!(
            "{{ {cap}move || -> ::marteko::View {{ ::marteko::IntoView::into_view(vec![{}]) }} }}",
            then.join(", ")
        );
        let rest = if branches.len() > 1 {
            Some(self.view_if(&branches[1..], otherwise, in_form)?)
        } else if let Some(other) = otherwise {
            let (kids, _) = self.view_nodes(other, None, in_form)?;
            Some(format!(
                "::marteko::IntoView::into_view(vec![{}])",
                kids.join(", ")
            ))
        } else {
            None
        };
        Ok(match rest {
            Some(rest) => format!(
                "::marteko::show_else({{ {cap}move || {test} }}, {then}, {{ {cap}move || -> ::marteko::View {{ {rest} }} }})"
            ),
            None => format!("::marteko::show({{ {cap}move || {test} }}, {then})"),
        })
    }

    /// A text on the screen. Live when it reads something the page keeps.
    fn view_text(&mut self, expr: &Expr) -> Result<String, Error> {
        self.reads_signal = false;
        let (code, ty) = self.expr(expr, None)?;
        if !ty.printable() {
            return Err(
                err(expr, format!("a {} cannot be shown as a whole", ty.show())).help(match ty {
                    Type::List(_) => "show its items with `for each`, or `count of ...`",
                    _ => "show one of its fields, like `name of channel`",
                }),
            );
        }
        let code = if ty == Type::Text {
            code
        } else {
            format!("{code}.to_string()")
        };
        Ok(if self.reads_signal {
            let (cap, _) = self.capture();
            format!("{{ {cap}move || {code} }}")
        } else {
            code
        })
    }

    fn element(
        &mut self,
        node: &ViewNode,
        in_form: bool,
    ) -> Result<String, Error> {
        let ViewNode::Element { tag: word, tok, content, props, children, to } = node else {
            unreachable!("only for elements")
        };
        let word = word.as_str();
        let (tag, class) = match WORDS.iter().find(|(w, _, _)| *w == word) {
            Some((_, tag, class)) => (*tag, *class),
            None if HTML_TAGS.contains(&word) => (word, None),
            None => {
                let e = tok_err(tok, format!("`{word}` is not something Marteko can show"));
                let all = WORDS
                    .iter()
                    .map(|(w, _, _)| *w)
                    .chain(HTML_TAGS.iter().copied());
                return Err(match closest(word, all) {
                    Some(s) => e.help(format!("did you mean `{s}`?")),
                    None => e.help("use a Marteko word like `heading`, `paragraph`, `list`, `item`, `button`, `input`, or an HTML tag like `div`"),
                });
            }
        };
        let mut code = format!("::marteko::el({tag:?})");
        if let Some(class) = class {
            write!(code, ".class({class:?})").unwrap();
        }
        if tag == "button" {
            let clicked = children
                .iter()
                .any(|n| matches!(n, ViewNode::When { event, .. } if event == "clicked"));
            // A button in a form sends the form, unless it does something itself.
            let kind = if in_form && !clicked {
                "submit"
            } else {
                "button"
            };
            write!(code, ".attr(\"type\", {kind:?})").unwrap();
        }

        if let Some((page, tok)) = to {
            code = self.link_to(code, tag, page, tok, props)?;
        }
        for prop in props {
            if to.as_ref().is_some_and(|(page, _)| self.is_route_input(page, &prop.name)) {
                continue;
            }
            code.push_str(&self.prop(tag, prop)?);
        }

        if let Some(content) = content {
            match tag {
                "input" | "textarea" => {
                    self.check_change(content)?;
                    let target = match &content.kind {
                        ExprKind::Name(n) => {
                            self.lookup(n).filter(|v| v.signal && v.ty == Type::Text)
                        }
                        _ => None,
                    };
                    let Some(var) = target else {
                        return Err(err(content, "an input needs a Text that the page keeps")
                            .help("keep one at the top of the page, like `Text draft = \"\"`, and write `input draft`"));
                    };
                    if let ExprKind::Name(n) = &content.kind {
                        self.index.see_var(&content.tok, n, var);
                    }
                    write!(code, ".bind_value({})", var.path).unwrap();
                }
                "img" => {
                    let text = self.view_text(content)?;
                    let value = if text.starts_with('{') {
                        format!("::marteko::reactive({text})")
                    } else {
                        text
                    };
                    write!(code, ".attr(\"src\", {value})").unwrap();
                }
                "button" => {
                    let text = self.view_text(content)?;
                    write!(code, ".child(::marteko::el(\"span\").child({text}))").unwrap();
                }
                _ => {
                    let text = self.view_text(content)?;
                    write!(code, ".child({text})").unwrap();
                }
            }
        } else if matches!(tag, "input" | "textarea") {
            return Err(tok_err(tok, "an input needs something to fill")
                .help("write `input draft`, where the page keeps `Text draft = \"\"`"));
        }

        let (kids, changes) = self.view_nodes(children, Some(tag), in_form || tag == "form")?;
        if !kids.is_empty() {
            if matches!(tag, "input" | "img" | "br" | "hr") {
                return Err(tok_err(tok, format!("`{word}` cannot hold other things"))
                    .help("put the lines below it next to it instead, not indented"));
            }
            write!(code, ".child(vec![{}])", kids.join(", ")).unwrap();
        }
        for change in changes {
            code.push_str(&change);
        }
        Ok(code)
    }

    /// `with class "card"`, `with style primary`, `with placeholder "..."`.
    fn prop(&mut self, tag: &str, prop: &Prop) -> Result<String, Error> {
        if prop.when.is_some() && prop.name != "class" {
            return Err(tok_err(&prop.tok, "only `with class` can have `when`")
                .help("write `with class \"active\" when ...`; other properties follow their value by themselves"));
        }
        match (prop.name.as_str(), &prop.value) {
            ("style", PropValue::Word(w, wtok)) => {
                if tag != "button" {
                    return Err(tok_err(&prop.tok, "`with style` is for buttons")
                        .help("style other things with `with class \"...\"` and your CSS"));
                }
                if !BUTTON_STYLES.contains(&w.as_str()) {
                    let e = tok_err(wtok, format!("`{w}` is not a button style"));
                    return Err(match closest(w, BUTTON_STYLES.iter().copied()) {
                        Some(s) => e.help(format!("did you mean `{s}`?")),
                        None => e.help("the styles are `primary`, `ghost` and `danger`"),
                    });
                }
                Ok(format!(".attr(\"data-variant\", {w:?})"))
            }
            ("class", PropValue::Expr(e)) => {
                match &e.kind {
                    ExprKind::Text(parts)
                        if matches!(parts.as_slice(), [crate::parser::TextPart::Lit(_)]) =>
                    {
                        let crate::parser::TextPart::Lit(s) = &parts[0] else {
                            unreachable!()
                        };
                        let Some(cond) = &prop.when else {
                            return Ok(format!(".class({s:?})"));
                        };
                        if s.split_whitespace().count() != 1 {
                            return Err(err(e, "`when` switches one class at a time")
                                .help("write one class: `with class \"active\" when ...`"));
                        }
                        let (cap, _) = self.capture();
                        let test = self.condition(cond)?;
                        Ok(format!(".class_when({s:?}, {{ {cap}move || {test} }})"))
                    }
                    _ => Err(err(e, "a class is a fixed text in quotes")
                        .help("write `with class \"card\"`")),
                }
            }
            (name, PropValue::Expr(e)) => {
                let attr = name.replace('_', "-");
                self.reads_signal = false;
                let (code, ty) = self.expr(e, None)?;
                if !ty.printable() {
                    return Err(err(e, format!("a {} cannot be a property", ty.show())));
                }
                // `disabled` is there or not, but `aria-pressed` says `true` or `false`.
                let code = match ty {
                    Type::Boolean if attr.starts_with("aria-") => format!("({code}).to_string()"),
                    _ => code,
                };
                Ok(if self.reads_signal {
                    let (cap, _) = self.capture();
                    format!(".attr({attr:?}, ::marteko::reactive({{ {cap}move || {code} }}))")
                } else {
                    format!(".attr({attr:?}, {code})")
                })
            }
            (_, PropValue::Word(_, _)) => unreachable!("only `style` takes a word"),
        }
    }
}
