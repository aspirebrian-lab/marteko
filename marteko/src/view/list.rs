//! Keyed lists: the heart of fast data rendering.
//!
//! When the items change, `each` works out the smallest set of DOM changes:
//!
//! - rows whose key and value are unchanged are **reused** as they are;
//! - removed rows are disposed (their effects and handlers go with them);
//! - new rows are created;
//! - rows that moved are moved, but only the ones that must: Marteko keeps the
//!   *longest increasing subsequence* of old positions in place and moves
//!   the rest. Appending a message to a chat therefore costs one insert,
//!   whatever the length of the list.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;
use std::rc::Rc;

use crate::dom::{self, NodeId};
use crate::reactive::{Owner, effect, untrack};

use super::{IntoView, View};

struct Row<K, T> {
    key: K,
    value: T,
    nodes: Vec<NodeId>,
    owner: Owner,
}

/// Renders one row per item, keyed by `key`.
///
/// - `items` returns the current items; it is reactive.
/// - `key` gives each item a stable identity, usually its id.
/// - `row` builds the view for one item. It runs once per item: when an
///   item with the same key gets a different value, only that row is rebuilt.
///
/// ```
/// use marteko::prelude::*;
///
/// let names = signal(vec!["Ada".to_string(), "Grace".to_string()]);
/// let list = ul().child(each(
///     move || names.get(),
///     |name| name.clone(),
///     |name| li().text(name),
/// ));
/// ```
pub fn each<T, K, V>(
    items: impl Fn() -> Vec<T> + 'static,
    key: impl Fn(&T) -> K + 'static,
    row: impl Fn(T) -> V + 'static,
) -> View
where
    T: Clone + PartialEq + 'static,
    K: Eq + Hash + Clone + 'static,
    V: IntoView,
{
    // Rows must outlive re-runs of the effect below, so they belong to the
    // owner that called `each`, not to the effect.
    let parent = Owner::current();
    let marker = dom::create_comment();
    let rows: Rc<RefCell<Vec<Row<K, T>>>> = Rc::new(RefCell::new(Vec::new()));
    let first_nodes: Rc<RefCell<Option<Vec<NodeId>>>> = Rc::new(RefCell::new(None));
    let is_first = Rc::new(std::cell::Cell::new(true));

    let build = Rc::new(move |value: T| -> (Vec<NodeId>, Owner) {
        let owner = match parent {
            Some(p) => p.run(Owner::new_child),
            None => crate::reactive::with_no_owner(Owner::new_child),
        };
        let mut nodes = owner.run(|| row(value).into_view().nodes);
        if nodes.is_empty() {
            // Every row needs at least one node to act as its position.
            nodes.push(dom::create_comment());
        }
        (nodes, owner)
    });

    {
        let rows = Rc::clone(&rows);
        let first_nodes = Rc::clone(&first_nodes);
        effect(move || {
            let new_items = items();
            untrack(|| {
                let mut old_rows = rows.borrow_mut();
                let first = is_first.get();
                is_first.set(false);
                let new_rows = reconcile(&mut old_rows, new_items, &key, &*build, marker, first);
                if first {
                    let nodes = new_rows
                        .iter()
                        .flat_map(|r| r.nodes.iter().copied())
                        .collect();
                    *first_nodes.borrow_mut() = Some(nodes);
                }
                *old_rows = new_rows;
            });
        });
    }

    let mut nodes = first_nodes.borrow_mut().take().unwrap_or_default();
    nodes.push(marker);
    View { nodes }
}

fn reconcile<T, K>(
    old_rows: &mut Vec<Row<K, T>>,
    new_items: Vec<T>,
    key: &impl Fn(&T) -> K,
    build: &dyn Fn(T) -> (Vec<NodeId>, Owner),
    marker: NodeId,
    first: bool,
) -> Vec<Row<K, T>>
where
    T: Clone + PartialEq,
    K: Eq + Hash + Clone,
{
    // Fast path: nothing changed at all.
    if old_rows.len() == new_items.len()
        && old_rows
            .iter()
            .zip(&new_items)
            .all(|(r, v)| r.value == *v && r.key == key(v))
    {
        return std::mem::take(old_rows);
    }

    // Where was each key before?
    let mut old_index: HashMap<K, usize> = HashMap::with_capacity(old_rows.len());
    for (i, row) in old_rows.iter().enumerate() {
        old_index.insert(row.key.clone(), i);
    }
    let mut old_slots: Vec<Option<Row<K, T>>> = old_rows.drain(..).map(Some).collect();

    // Build the new list, taking over old rows where possible.
    // `previous[i]` is the old position of new row i, or None if it is new.
    let mut new_rows: Vec<Row<K, T>> = Vec::with_capacity(new_items.len());
    let mut previous: Vec<Option<usize>> = Vec::with_capacity(new_items.len());
    for value in new_items {
        let k = key(&value);
        let reused = old_index
            .remove(&k)
            .and_then(|i| old_slots[i].take().map(|row| (i, row)))
            .and_then(|(i, row)| {
                if row.value == value {
                    Some((i, row))
                } else {
                    // Same key, new value: rebuild this one row.
                    dispose_row(row);
                    None
                }
            });
        match reused {
            Some((i, row)) => {
                previous.push(Some(i));
                new_rows.push(row);
            }
            None => {
                let (nodes, owner) = build(value.clone());
                previous.push(None);
                new_rows.push(Row {
                    key: k,
                    value,
                    nodes,
                    owner,
                });
            }
        }
    }

    // Rows that are gone.
    for row in old_slots.into_iter().flatten() {
        dispose_row(row);
    }

    if first {
        return new_rows;
    }

    // Place rows. Rows on the longest increasing run of old positions are
    // already in the right order relative to each other and stay put.
    let stable = longest_increasing(&previous);
    let mut next = marker;
    for i in (0..new_rows.len()).rev() {
        if !stable[i] {
            for node in &new_rows[i].nodes {
                dom::insert_before(*node, next);
            }
        }
        next = new_rows[i].nodes[0];
    }
    new_rows
}

fn dispose_row<K, T>(row: Row<K, T>) {
    for node in &row.nodes {
        dom::remove(*node);
    }
    row.owner.dispose();
}

/// Marks the entries that form the longest strictly increasing subsequence
/// of old positions (new rows, `None`, are never part of it).
/// Classic O(n log n) algorithm with patience sorting.
fn longest_increasing(previous: &[Option<usize>]) -> Vec<bool> {
    let mut tails: Vec<usize> = Vec::new(); // indices into `previous`
    let mut parent: Vec<Option<usize>> = vec![None; previous.len()];
    for (i, value) in previous.iter().enumerate() {
        let Some(v) = value else { continue };
        let pos = tails.partition_point(|&t| previous[t].unwrap() < *v);
        if pos > 0 {
            parent[i] = Some(tails[pos - 1]);
        }
        if pos == tails.len() {
            tails.push(i);
        } else {
            tails[pos] = i;
        }
    }
    let mut stable = vec![false; previous.len()];
    let mut current = tails.last().copied();
    while let Some(i) = current {
        stable[i] = true;
        current = parent[i];
    }
    stable
}

#[cfg(test)]
mod tests {
    use super::longest_increasing;

    #[test]
    fn lis_keeps_the_longest_run() {
        let marks = longest_increasing(&[Some(0), Some(3), Some(1), Some(2), None]);
        assert_eq!(marks, vec![true, false, true, true, false]);
    }

    #[test]
    fn lis_on_append_keeps_everything() {
        let marks = longest_increasing(&[Some(0), Some(1), Some(2), None]);
        assert_eq!(marks, vec![true, true, true, false]);
    }
}
