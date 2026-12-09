//! A query that combines rows from named lists.

use super::*;

struct SqlSource {
    alias: String,
    table: String,
    item: String,
    optional: bool,
    fields: Vec<(String, Type)>,
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn join_column<'a>(expr: &'a Expr, sources: &[SqlSource]) -> Option<(usize, &'a str, Type)> {
    let ExprKind::Field(base, field) = &expr.kind else {
        return None;
    };
    let ExprKind::Name(alias) = &base.kind else {
        return None;
    };
    let index = sources
        .iter()
        .position(|source| &source.alias == alias && !source.optional)?;
    let (_, ty) = sources[index]
        .fields
        .iter()
        .find(|(name, _)| name == field)?;
    matches!(ty, Type::Id | Type::Number).then(|| (index, field.as_str(), ty.clone()))
}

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
        let (mut loops, select, ty) = result?;
        write!(loops, "__joined.push({select});").unwrap();
        loops.push_str(&"}".repeat(matches.len()));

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
        if let Some((query, bindings)) = self.database_join(source, left, matches, id) {
            code = format!(
                "{{ if let Some(__rows) = {query} {{
                __rows.into_iter().map(|({bindings})| {{ {select} }}).collect::<Vec<_>>()
            }} else {{ {code} }} }}"
            );
        }
        Ok((code, Type::List(Box::new(ty))))
    }

    fn join_rows(
        &mut self,
        id: usize,
        matches: &[Step],
        lists: &[(String, Type)],
        selected: &Expr,
    ) -> Result<(String, String, Type), Error> {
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
        Ok((loops, select, ty))
    }

    fn database_join(
        &mut self,
        source: &Expr,
        left: &str,
        steps: &[Step],
        id: usize,
    ) -> Option<(String, String)> {
        if steps.len() >= 64 {
            return None;
        }
        let (table, item) = self.stored_list(source)?;
        let first = self.table_index(&table)?;
        let mut from = format!("FROM {} AS t0", quote(&table));
        let mut sources = vec![SqlSource {
            alias: left.into(),
            table,
            fields: self.stored_fields(&item),
            item,
            optional: false,
        }];
        let mut indexes = Vec::new();
        let mut remote_steps = String::new();
        for (i, step) in steps.iter().enumerate() {
            let StepKind::Match {
                list,
                name,
                condition,
                optional,
                ..
            } = &step.kind
            else {
                return None;
            };
            let ExprKind::Compare(Cmp::Is, a, b) = &condition.kind else {
                return None;
            };
            let (table, item) = self.stored_list(list)?;
            // Inside its own condition the new row always exists.
            sources.push(SqlSource {
                alias: name.clone(),
                table,
                fields: self.stored_fields(&item),
                item,
                optional: false,
            });
            let (a, a_field, a_type) = join_column(a, &sources)?;
            let (b, b_field, b_type) = join_column(b, &sources)?;
            let current = i + 1;
            if a_type != b_type || (a == current) == (b == current) {
                return None;
            }
            let source = &mut sources[current];
            source.optional = *optional;
            let kind = if *optional { "LEFT JOIN" } else { "JOIN" };
            write!(
                from,
                " {kind} {} AS t{current} ON t{a}.{} = t{b}.{}",
                quote(&source.table),
                quote(a_field),
                quote(b_field)
            )
            .unwrap();
            let key = if a == current { a_field } else { b_field };
            let (earlier, earlier_field) = if a == current { (b, b_field) } else { (a, a_field) };
            let table_at = self.table_index(&source.table)?;
            write!(remote_steps,
                "::marteko_server::MatchStep {{ table: &__TABLES[{table_at}], field: {key:?}, earlier: {earlier}, earlier_field: {earlier_field:?}, optional: {optional} }},"
            ).unwrap();
            if key != "id" {
                indexes.push((source.table.clone(), vec![key.to_string()]));
            }
        }
        let mut columns = Vec::new();
        let mut order = Vec::new();
        let mut read = String::new();
        let mut bindings = String::new();
        for (i, source) in sources.iter().enumerate() {
            let offset = columns.len();
            columns.extend(
                source
                    .fields
                    .iter()
                    .map(|(field, _)| format!("t{i}.{}", quote(field))),
            );
            order.push(format!("t{i}.\"id\""));
            let item = &source.item;
            write!(read, "__match_row.match_item::<{item}>({offset})").unwrap();
            if source.optional {
                write!(bindings, "__match{id}_{},", i - 1).unwrap();
            } else {
                let row = if i == 0 {
                    format!("__left{id}")
                } else {
                    format!("__right{id}_{}", i - 1)
                };
                read.push_str(".unwrap()");
                write!(bindings, "ref {row},").unwrap();
            }
            read.push(',');
        }
        if columns.len() > 2000 {
            return None;
        }
        self.indexes.extend(indexes);
        let sql = format!(
            "SELECT {} {from} ORDER BY {}",
            columns.join(", "),
            order.join(", ")
        );
        let data = database::DATA;
        Some((format!(
            "{{ let __decode_match = |__match_row: &::marteko_server::Row| ({read});
                self.{data}.sqlite_match({sql:?}, __decode_match).or_else(||
                    self.{data}.standalone_match(&__TABLES[{first}], const {{ &[{remote_steps}] }}, __decode_match)) }}"
        ), bindings))
    }
}
