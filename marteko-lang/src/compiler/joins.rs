//! A query that combines rows from named lists.

use super::*;

impl Compiler {
    pub(super) fn join_query(
        &mut self,
        source: &Expr,
        steps: &[Step],
    ) -> Result<(String, Type), Error> {
        let [
            Step {
                kind: StepKind::Alias(left, at),
                ..
            },
            matches @ ..,
            Step {
                kind: StepKind::Select(selected),
                ..
            },
        ] = steps
        else {
            return Err(tok_err(
                &steps[0].tok,
                "a match query needs a named from, at least one match and a final select",
            ));
        };
        if matches.is_empty() {
            return Err(tok_err(at, "a named from needs at least one match"));
        }
        if self.lookup(left).is_some() {
            return Err(tok_err(at, format!("`{left}` exists already")));
        }

        // Every input list is read once, before introducing the row aliases.
        let (left_list, left_type) = self.query_list(source, "`from`")?;
        let mut lists = Vec::new();
        for step in matches {
            let StepKind::Match { list, .. } = &step.kind else {
                return Err(tok_err(&step.tok, "only match steps go between a named from and select")
                    .help("filter or sort an input list before matching, or query the selected rows afterwards"));
            };
            lists.push(self.query_list(list, "`match`")?);
        }

        self.next_item += 1;
        let id = self.next_item;
        let left_row = format!("__left{id}");
        let left_var = self
            .index
            .made(at, left, Var::new(left_type, format!("(*{left_row})")));
        self.scopes.push(HashMap::from([(left.clone(), left_var)]));
        self.closures += 1;
        let result = self.join_rows(id, matches, &lists, selected);
        self.closures -= 1;
        self.scopes.pop();
        let (loops, ty) = result?;

        let mut code =
            format!("{{ let __left_list = &({left_list}); let mut __joined = Vec::new();");
        for (i, (list, _)) in lists.iter().enumerate() {
            write!(code, "let __list{id}_{i} = &({list});").unwrap();
        }
        write!(
            code,
            "for {left_row} in __left_list.iter() {{ {loops} }} __joined }}"
        )
        .unwrap();
        Ok((code, Type::List(Box::new(ty))))
    }

    fn join_rows(
        &mut self,
        id: usize,
        matches: &[Step],
        lists: &[(String, Type)],
        selected: &Expr,
    ) -> Result<(String, Type), Error> {
        let mut loops = String::new();
        for (i, (step, (_, item))) in matches.iter().zip(lists).enumerate() {
            let StepKind::Match {
                name,
                name_tok,
                condition,
                optional,
                ..
            } = &step.kind
            else {
                unreachable!("match steps were checked before reading the lists");
            };
            if self.lookup(name).is_some() {
                return Err(tok_err(name_tok, format!("`{name}` exists already")));
            }
            let row = format!("__right{id}_{i}");
            let alias =
                self.index
                    .made(name_tok, name, Var::new(item.clone(), format!("(*{row})")));
            self.scopes.last_mut().unwrap().insert(name.clone(), alias);
            let predicate = self.condition(condition)?;
            let found = format!("__list{id}_{i}.iter().filter(|&{row}| {predicate})");
            if *optional {
                let hits = format!("__hits{id}_{i}");
                let fallback = format!("__fallback{id}_{i}");
                let maybe = format!("__match{id}_{i}");
                let alias = self.index.made(
                    name_tok,
                    name,
                    Var::new(Type::Maybe(Box::new(item.clone())), &maybe),
                );
                self.scopes.last_mut().unwrap().insert(name.clone(), alias);
                // Peek once per incoming row. A miss takes the same path through
                // the later steps as a hit, with an empty optional value.
                write!(
                    loops,
                    "let mut {hits} = {found}.peekable();
                     let {fallback} = {hits}.peek().is_none().then_some(None);
                     for {row} in {hits}.map(Some).chain({fallback}) {{
                         let {maybe} = {row}.cloned();"
                )
                .unwrap();
            } else {
                write!(loops, "for {row} in {found} {{").unwrap();
            }
        }
        let (select, ty) = self.expr(selected, None)?;
        write!(loops, "__joined.push({select});").unwrap();
        loops.push_str(&"}".repeat(matches.len()));
        Ok((loops, ty))
    }
}
