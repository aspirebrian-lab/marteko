use crate::link::Done;
use crate::question::{Compare, MatchStep, Question, Table, Value, What};

use super::plan::{Plan, Row};
use super::query::{Query, Term, Want};
use super::state::{Cell, State};
use super::{Connection, text};

pub(super) struct MatchPlan {
    pub plan: Plan,
    pub columns: usize,
    pub key: Option<usize>,
    pub optional: bool,
}

pub(super) fn key_test(field: &str) -> Want {
    Want::Compare(Compare::Is, Term::Field(field.into()), Term::Given)
}

pub(super) fn run(
    state: &State,
    steps: &[MatchPlan],
    depth: usize,
    cells: &mut Vec<Cell>,
    output: &mut impl FnMut(&[Cell]) -> Done<()>,
) -> Done<()> {
    let Some(step) = steps.get(depth) else {
        return output(cells);
    };
    let value = step
        .key
        .map(|at| match cells[at] {
            Cell::Whole(key) => Ok(Value::Whole(key)),
            Cell::Null => Ok(Value::Whole(0)),
            _ => Err("a match key must be a whole number".to_string()),
        })
        .transpose()?;
    let mut found = false;
    let mut result = Ok(());
    let width = cells.len();
    step.plan
        .run(
            &state.lists[step.plan.list],
            None,
            value.as_slice(),
            true,
            &mut |row| {
                if result.is_err() {
                    return;
                }
                found = true;
                cells.extend((0..row.len()).map(|i| row.view(i).cell()));
                result = run(state, steps, depth + 1, cells, output);
                cells.truncate(width);
            },
        )
        .map_err(text)?;
    result?;
    if !found && step.optional {
        cells.resize(width + step.columns, Cell::Null);
        let result = run(state, steps, depth + 1, cells, output);
        cells.truncate(width);
        result?;
    }
    Ok(())
}

impl Connection {
    pub(crate) fn stored_match(
        &mut self,
        first: &'static Table,
        steps: &[MatchStep],
        mut row: impl FnMut(&Row),
    ) -> Done<bool> {
        self.make(false);
        let state = self.with_state(Clone::clone);
        let query = |table| Query::from(&Question::new(What::Items, table));
        let mut plans = vec![MatchPlan {
            plan: Plan::new(&state, &query(first))?,
            columns: 1 + first.columns.len(),
            key: None,
            optional: false,
        }];
        let mut tables = vec![first];
        for step in steps {
            let mut query = query(step.table);
            query.tests.push(key_test(step.field));
            let plan = Plan::new(&state, &query)?;
            if !plan.indexed() {
                return Ok(false);
            }
            let from = tables[step.earlier];
            let field = if step.earlier_field == "id" {
                0
            } else {
                1 + from
                    .columns
                    .iter()
                    .position(|c| c.name == step.earlier_field)
                    .expect("the compiler resolves the match key")
            };
            let key = plans[..step.earlier]
                .iter()
                .map(|plan| plan.columns)
                .sum::<usize>()
                + field;
            plans.push(MatchPlan {
                plan,
                columns: 1 + step.table.columns.len(),
                key: Some(key),
                optional: step.optional,
            });
            tables.push(step.table);
        }
        run(&state, &plans, 0, &mut Vec::new(), &mut |cells| {
            row(&Row::Group(cells));
            Ok(())
        })?;
        Ok(true)
    }
}
