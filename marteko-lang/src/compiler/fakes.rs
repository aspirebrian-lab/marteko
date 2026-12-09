//! `fake`: stands in for a contract in one test.
//!
//! For every contract that some test fakes, a Rust type is made that writes
//! down each call and gives what the test says. A test says which fakes it
//! wants before its server is made, so the fake is everywhere the real service
//! would be. All of this is only in the program of `marteko test`.

use super::*;
use crate::parser::{Fake, FakeAnswer, HowRan, Ran};
use checks::WRONG;

/// What a fake knows about one function.
const FAKED: &str = r#"struct __Faked<I, O> {
    calls: Vec<I>,
    gives: Option<Result<O, String>>,
}

impl<I, O> Default for __Faked<I, O> {
    fn default() -> Self {
        __Faked { calls: Vec::new(), gives: None }
    }
}

"#;

/// The fakes in the tests of a program.
fn fakes(p: &Program) -> impl Iterator<Item = &Fake> {
    p.tests.iter().flat_map(|t| fakes_in(&t.function))
}

fn fakes_in(f: &Function) -> impl Iterator<Item = &Fake> {
    f.body.iter().filter_map(|s| match s {
        Stmt::Test(TestStep::Fake(fake)) => Some(fake),
        _ => None,
    })
}

/// The fakes of a test, for `__fresh`.
pub(super) fn wanted(f: &Function) -> String {
    let list: String =
        fakes_in(f).map(|f| format!("{}: Some(Default::default()), ", f.contract)).collect();
    format!("__Fakes {{ {list}..Default::default() }}")
}

impl Compiler {
    /// Checks every `fake` line, and learns which contracts have one.
    pub(super) fn learn_fakes(&mut self, programs: &[(String, Program)]) -> Result<(), Error> {
        for (file, p) in programs {
            self.file.clone_from(file);
            for fake in fakes(p) {
                self.check_fake(fake, programs).map_err(|e| e.in_file(file))?;
                if self.testing {
                    self.faked.insert(fake.contract.clone());
                }
            }
        }
        Ok(())
    }

    fn check_fake(&self, fake: &Fake, programs: &[(String, Program)]) -> Result<(), Error> {
        let name = &fake.contract;
        self.access(name, &fake.tok)?;
        if !self.server_mode {
            return Err(tok_err(&fake.tok, "only a server has services to fake")
                .help("make what you need with `new`"));
        }
        if self.classes.contains_key(name) {
            let e = tok_err(&fake.tok, format!("{name} is a class, and a fake stands in for a contract"));
            let by = self.services.values().filter(|s| s.class == *name);
            let contract = by.filter_map(|s| s.contract.as_ref()).map(|(c, _)| c).min();
            return Err(match contract {
                Some(contract) => e.help(format!("write `fake {contract} {}`", fake.name)),
                None => e.help(format!(
                    "describe its functions in a `contract`, write `acts as:` in {name}, and use the contract"
                )),
            });
        }
        self.check_used(&fake.contract, &fake.tok, &fake.name, programs)
    }

    /// In `arrange`: says what the functions of the fake do.
    pub(super) fn fake(&mut self, fake: &Fake, depth: usize) -> Result<String, Error> {
        let pad = indent(depth);
        if !self.in_test() || self.scopes.len() > 1 {
            return Err(tok_err(&fake.tok, "`fake` stands directly in `arrange` of a test")
                .help("move it there; it counts for the whole test"));
        }
        let contract = &fake.contract;
        if self.fakes_here.values().any(|c| c == contract) {
            return Err(tok_err(&fake.tok, format!("this test has a fake {contract} already"))
                .help("put what its functions do below the first one"));
        }
        let mut code = String::new();
        for answer in &fake.answers {
            let value = self.fake_answer(contract, answer)?;
            writeln!(
                code,
                "{pad}{{ let __value = {value}; {}.{}.gives = Some(__value); }}",
                state(contract),
                ident(&answer.function)
            )
            .unwrap();
        }
        let ty = Type::Named(contract.clone(), Vec::new());
        let mut var = Var::new(ty, ident(&fake.name));
        var.note = format!("stands in for {contract} in this test");
        self.declare(&fake.name, &fake.name_tok, var)?;
        // From here it is a service, like one after `uses:`.
        let var = self.scopes[0].remove(&fake.name).expect("just declared");
        self.use_service(&fake.name, contract, var.def);
        self.fakes_here.insert(fake.name.clone(), contract.clone());
        let ty = self.service_type(contract);
        writeln!(
            code,
            "{pad}let {}: {ty} = ::marteko_server::service(self.__fakes.{contract}.clone().unwrap());",
            ident(&fake.name)
        )
        .unwrap();
        Ok(code)
    }

    /// A function of the contract, by name.
    fn faked_function(&self, contract: &str, name: &str, tok: &Token) -> Result<Signature, Error> {
        let functions = &self.contracts[contract];
        if let Some(sig) = functions.get(name) {
            self.index.see(tok, &format!("{contract}.{name}"), None, format!("function of {contract}"));
            return Ok(sig.clone());
        }
        let mut names: Vec<&str> = functions.keys().map(String::as_str).collect();
        names.sort();
        let e = tok_err(tok, format!("{contract} has no function `{name}`"));
        Err(match closest(name, names.iter().copied()) {
            Some(s) => e.help(format!("did you mean `{s}`?")),
            None => e.help(format!("its functions are: {}", names.join(", "))),
        })
    }

    fn fake_answer(&mut self, contract: &str, answer: &FakeAnswer) -> Result<String, Error> {
        let name = &answer.function;
        let sig = self.faked_function(contract, name, &answer.tok)?;
        if answer.fails {
            if !sig.can_fail {
                return Err(tok_err(&answer.tok, format!("`{name}` of {contract} cannot fail"))
                    .help(format!("add `can fail` to `{name}` in {contract}, or remove this line")));
            }
            return Ok(format!("Err({})", self.expect(&answer.value, &Type::Text)?));
        }
        if sig.returns == Type::Nothing {
            return Err(tok_err(&answer.tok, format!("`{name}` gives nothing back"))
                .help("remove this line: a fake does nothing by itself"));
        }
        Ok(format!("Ok({})", self.expect(&answer.value, &sig.returns)?))
    }

    /// In `assert`: `send of mail ran once`.
    pub(super) fn fake_ran(&mut self, ran: &Ran, depth: usize) -> Result<String, Error> {
        let pad = indent(depth);
        let Some(contract) = self.fakes_here.get(&ran.fake).cloned() else {
            let e = tok_err(&ran.fake_tok, format!("`{}` is not a fake", ran.fake));
            return Err(match closest(&ran.fake, self.fakes_here.keys().map(String::as_str)) {
                Some(s) => e.help(format!("did you mean `{s}`?")),
                None => e.help(format!(
                    "only a fake knows what ran; write `fake MyContract {}` in `arrange`",
                    ran.fake
                )),
            });
        };
        self.see_service(&ran.fake_tok, &ran.fake);
        let sig = self.faked_function(&contract, &ran.function, &ran.tok)?;
        let calls = format!("{}.{}.calls", state(&contract), ident(&ran.function));
        let values = match &ran.how {
            HowRan::Times(n) => {
                let n = self.expect(n, &Type::Number)?;
                return Ok(format!(
                    "{pad}{{
{pad}    let __other: i64 = {n};
{pad}    let __found = {calls}.len();
{pad}    if __found as i64 != __other {{ return Err(format!(\"{WRONG}it ran {{__found}} time{{}}\", if __found == 1 {{ \"\" }} else {{ \"s\" }})); }}
{pad}}}\n"
                ));
            }
            HowRan::With(values) => values,
        };
        if values.len() != sig.params.len() {
            let list: Vec<String> =
                sig.params.iter().map(|(n, t)| format!("{} {n}", t.show())).collect();
            let help = if list.is_empty() {
                "it has no inputs; write `ran once`".into()
            } else {
                format!("its inputs are: {}", list.join(", "))
            };
            return Err(tok_err(
                &ran.tok,
                format!("`{}` has {} input(s), not {}", ran.function, sig.params.len(), values.len()),
            )
            .help(help));
        }
        let mut wanted = String::new();
        for (value, (_, ty)) in values.iter().zip(&sig.params) {
            write!(wanted, "{}, ", self.expect(value, ty)?).unwrap();
        }
        // "Bo", 3
        let shown = vec!["{:?}"; values.len()].join(", ");
        let parts: String = (0..values.len()).map(|i| format!(", __call.{i}")).collect();
        let types: String = sig.params.iter().map(|(_, t)| format!("{}, ", t.rust())).collect();
        Ok(format!(
            "{pad}{{
{pad}    let __other: ({types}) = ({wanted});
{pad}    let __state = {};
{pad}    let __calls = &__state.{}.calls;
{pad}    if !__calls.contains(&__other) {{
{pad}        let mut __why = String::from(if __calls.is_empty() {{ \"{WRONG}it never ran\" }} else {{ \"{WRONG}it ran with:\" }});
{pad}        for __call in __calls {{ __why.push_str(&format!(\"\\n  {shown}\"{parts})); }}
{pad}        return Err(__why);
{pad}    }}
{pad}}}\n",
            state(&contract),
            ident(&ran.function)
        ))
    }

    /// The Rust type of every fake, and `__Fakes`: which ones a test has.
    pub(super) fn fake_defs(&self) -> String {
        let mut out = String::from(FAKED);
        let mut all = String::from("#[derive(Clone, Default)]\nstruct __Fakes {\n");
        for contract in &self.faked {
            writeln!(all, "    {contract}: Option<__Fake{contract}>,").unwrap();
            let mut names: Vec<&String> = self.contracts[contract].keys().collect();
            names.sort();
            let mut fields = String::new();
            let mut functions = String::new();
            for name in names {
                let sig = &self.contracts[contract][name];
                let field = ident(name);
                let types: String =
                    sig.params.iter().map(|(_, t)| format!("{}, ", t.rust())).collect();
                writeln!(fields, "    {field}: __Faked<({types}), {}>,", sig.returns.rust()).unwrap();
                let inputs: String =
                    (0..sig.params.len()).map(|i| format!("__{i}.clone(), ")).collect();
                let silent = if sig.returns == Type::Nothing {
                    "Ok(())".to_string()
                } else {
                    let why = format!(
                        "`{name}` of the fake {contract} ran, and the test does not say what it gives; write `{name} gives ...` below `fake {contract}`"
                    );
                    format!("panic!(\"{{}}\", {why:?})")
                };
                // Like the real one.
                let before = if self.is_api(contract) { "        ::marteko_server::before_call();\n" } else { "" };
                let result = if sig.can_fail { "__out" } else { "__out.unwrap()" };
                writeln!(
                    functions,
                    "    {} {{
{before}        let __gives = {{
            let mut __state = self.state();
            __state.{field}.calls.push(({inputs}));
            __state.{field}.gives.clone()
        }};
        let __out: Result<{}, String> = match __gives {{ Some(__value) => __value, None => {silent} }};
        {result}
    }}",
                    self.contract_header(contract, name),
                    sig.returns.rust()
                )
                .unwrap();
            }
            write!(
                out,
                "#[derive(Default)]
struct __State{contract} {{
{fields}}}

#[derive(Clone, Default)]
struct __Fake{contract}(::std::sync::Arc<::std::sync::Mutex<__State{contract}>>);

impl __Fake{contract} {{
    fn state(&self) -> ::std::sync::MutexGuard<'_, __State{contract}> {{
        self.0.lock().unwrap_or_else(::std::sync::PoisonError::into_inner)
    }}
}}

impl {contract} for __Fake{contract} {{
{functions}}}

"
            )
            .unwrap();
        }
        out.push_str(&all);
        out.push_str("}\n\n");
        out
    }
}

/// Rust code for what the fake of this test knows.
fn state(contract: &str) -> String {
    format!("self.__fakes.{contract}.as_ref().unwrap().state()")
}
