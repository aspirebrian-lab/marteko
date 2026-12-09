//! A named pair of rows in a query.

use super::*;

impl Compiler {
    fn join_source(&mut self, list: &Expr, keyword: &str) -> Result<(String, Type), Error> {
        if let Some(stored) = self.stored_query(list, &[]) {
            let (code, item, _) = stored?;
            Ok((code, item))
        } else {
            self.list_of(list, keyword)
        }
    }

    pub(super) fn join_query(
        &mut self,
        source: &Expr,
        steps: &[Step],
    ) -> Result<(String, Type), Error> {
        let [
            Step {
                kind: StepKind::Alias(left, left_at),
                ..
            },
            Step {
                kind:
                    StepKind::Match {
                        list,
                        name: right,
                        name_tok: right_at,
                        condition,
                        optional,
                    },
                ..
            },
            Step {
                kind: StepKind::Select(selected),
                ..
            },
        ] = steps
        else {
            return Err(tok_err(&steps[0].tok, "a match query needs a named from, one match and a select")
                .help("write `from orders as order`, `match customers as customer where ...`, and `select ...`"));
        };
        if left == right || self.lookup(right).is_some() {
            return Err(tok_err(right_at, format!("`{right}` exists already")));
        }
        if self.lookup(left).is_some() {
            return Err(tok_err(left_at, format!("`{left}` exists already")));
        }
        let (left_list, left_type) = self.join_source(source, "`from`")?;
        let (right_list, right_type) = self.join_source(list, "`match`")?;

        self.next_item += 1;
        let id = self.next_item;
        let l = format!("__left{id}");
        let r = format!("__right{id}");
        let maybe = format!("__match{id}");
        let left_var = self
            .index
            .made(left_at, left, Var::new(left_type, format!("(*{l})")));
        let right_var = self.index.made(
            right_at,
            right,
            Var::new(right_type.clone(), format!("(*{r})")),
        );
        self.scopes.push(HashMap::from([
            (left.clone(), left_var),
            (right.clone(), right_var),
        ]));
        self.closures += 1;
        let predicate = self.condition(condition);
        if *optional {
            let var = self.index.made(
                right_at,
                right,
                Var::new(Type::Maybe(Box::new(right_type)), &maybe),
            );
            self.scopes.last_mut().unwrap().insert(right.clone(), var);
        }
        let result = predicate.and_then(|predicate| {
            let (select, ty) = self.expr(selected, None)?;
            Ok((predicate, select, ty))
        });
        self.closures -= 1;
        self.scopes.pop();
        let (predicate, select, ty) = result?;

        let matched = if *optional {
            format!("let {maybe} = Some((*{r}).clone()); __found = true;")
        } else {
            String::new()
        };
        let found = if *optional {
            "let mut __found = false;"
        } else {
            ""
        };
        let unmatched = if *optional {
            format!("if !__found {{ let {maybe} = None; __joined.push({select}); }}")
        } else {
            String::new()
        };
        let code = format!(
            "{{ let __left_list = &({left_list}); let __right_list = &({right_list});
                let mut __joined = Vec::new();
                for {l} in __left_list.iter() {{
                    {found}
                    for {r} in __right_list.iter() {{
                        if {predicate} {{ {matched} __joined.push({select}); }}
                    }}
                    {unmatched}
                }}
                __joined
            }}"
        );
        Ok((code, Type::List(Box::new(ty))))
    }
}
