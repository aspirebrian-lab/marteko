//! A map in the order of its keys. A copy of it costs nothing: both use the same pieces, until
//! one of them changes. So someone can go on reading what was there, while others write.

use std::borrow::Borrow;
use std::sync::Arc;

/// How many are in one piece.
const MOST: usize = 64;

#[derive(Clone)]
enum Node<K, V> {
    Leaf(Vec<(K, V)>),
    /// Every key in a piece is at least the key next to it. Only the first piece can also have
    /// lower ones.
    Branch(Vec<(K, Arc<Node<K, V>>)>),
}

#[derive(Clone)]
pub(super) struct Tree<K, V> {
    root: Arc<Node<K, V>>,
    len: usize,
}

impl<K, V> Default for Tree<K, V> {
    fn default() -> Tree<K, V> {
        Tree { root: Arc::new(Node::Leaf(Vec::new())), len: 0 }
    }
}

/// The piece that has this key, when there is one.
fn piece<K: Borrow<Q>, Q: Ord + ?Sized, T>(pieces: &[(K, T)], key: &Q) -> usize {
    pieces.partition_point(|(first, _)| first.borrow() <= key).saturating_sub(1)
}

fn place<K: Borrow<Q>, Q: Ord + ?Sized, T>(pairs: &[(K, T)], key: &Q) -> Result<usize, usize> {
    pairs.binary_search_by(|(k, _)| k.borrow().cmp(key))
}

/// Cuts a piece that is too full. `end`: the last change was at its end. Then the next ones
/// are mostly there too, and the first half stays full.
fn cut<K: Clone, T>(pairs: &mut Vec<(K, T)>, end: bool) -> Option<(K, Vec<(K, T)>)> {
    if pairs.len() <= MOST {
        return None;
    }
    let second = pairs.split_off(if end { MOST } else { MOST / 2 });
    Some((second[0].0.clone(), second))
}

type Second<K, V> = Option<(K, Arc<Node<K, V>>)>;

fn insert<K: Ord + Clone, V: Clone>(node: &mut Arc<Node<K, V>>, key: K, value: V) -> (Option<V>, Second<K, V>) {
    match Arc::make_mut(node) {
        Node::Leaf(pairs) => match place(pairs, &key) {
            Ok(at) => (Some(std::mem::replace(&mut pairs[at].1, value)), None),
            Err(at) => {
                pairs.insert(at, (key, value));
                let end = at + 1 == pairs.len();
                (None, cut(pairs, end).map(|(first, second)| (first, Arc::new(Node::Leaf(second)))))
            }
        },
        Node::Branch(pieces) => {
            let at = piece(pieces, &key);
            let (old, second) = insert(&mut pieces[at].1, key, value);
            let Some(second) = second else { return (old, None) };
            pieces.insert(at + 1, second);
            let end = at + 2 == pieces.len();
            (old, cut(pieces, end).map(|(first, second)| (first, Arc::new(Node::Branch(second)))))
        }
    }
}

/// The key must be there. Also says whether nothing is left.
fn remove<K: Borrow<Q> + Clone, V: Clone, Q: Ord + ?Sized>(node: &mut Arc<Node<K, V>>, key: &Q) -> (Option<V>, bool) {
    match Arc::make_mut(node) {
        Node::Leaf(pairs) => {
            let old = place(pairs, key).ok().map(|at| pairs.remove(at).1);
            (old, pairs.is_empty())
        }
        Node::Branch(pieces) => {
            let at = piece(pieces, key);
            let (old, empty) = remove(&mut pieces[at].1, key);
            if empty {
                pieces.remove(at);
            }
            (old, pieces.is_empty())
        }
    }
}

impl<K: Ord + Clone, V: Clone> Tree<K, V> {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn get<Q: Ord + ?Sized>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        let mut node = &self.root;
        loop {
            match &**node {
                Node::Leaf(pairs) => return place(pairs, key).ok().map(|at| &pairs[at].1),
                Node::Branch(pieces) => node = &pieces[piece(pieces, key)].1,
            }
        }
    }

    /// Gives the old one.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        let (old, second) = insert(&mut self.root, key, value);
        if let Some((key, second)) = second {
            let first = match &*self.root {
                Node::Leaf(pairs) => pairs[0].0.clone(),
                Node::Branch(pieces) => pieces[0].0.clone(),
            };
            self.root = Arc::new(Node::Branch(vec![(first, self.root.clone()), (key, second)]));
        }
        self.len += usize::from(old.is_none());
        old
    }

    pub fn remove<Q: Ord + ?Sized>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
    {
        // So nothing is copied when it is not there.
        self.get(key)?;
        let (old, empty) = remove(&mut self.root, key);
        self.len -= 1;
        if empty {
            *self = Tree::default();
        }
        while let Node::Branch(pieces) = &*self.root
            && let [(_, only)] = &pieces[..]
        {
            self.root = only.clone();
        }
        old
    }

    /// From this key on, or from the first one. `down`: from this key or the last one, back to
    /// the start.
    pub fn walk(&self, from: Option<&K>, down: bool) -> Walk<'_, K, V> {
        let mut walk = Walk { path: Vec::with_capacity(4), down };
        let mut node = &*self.root;
        loop {
            let at = match (node, from) {
                (_, None) => walk.start(node),
                (Node::Leaf(pairs), Some(key)) if down => pairs.partition_point(|(k, _)| k <= key),
                (Node::Leaf(pairs), Some(key)) => pairs.partition_point(|(k, _)| k < key),
                (Node::Branch(pieces), Some(key)) => {
                    let at = piece(pieces, key);
                    walk.path.push((node, if down { at } else { at + 1 }));
                    node = &pieces[at].1;
                    continue;
                }
            };
            walk.path.push((node, at));
            return walk;
        }
    }
}

pub(super) struct Walk<'a, K, V> {
    /// The pieces that it is in, and what comes next in each of them. When it goes down, that
    /// is the one before it.
    path: Vec<(&'a Node<K, V>, usize)>,
    down: bool,
}

impl<K, V> Walk<'_, K, V> {
    fn start(&self, node: &Node<K, V>) -> usize {
        match node {
            _ if !self.down => 0,
            Node::Leaf(pairs) => pairs.len(),
            Node::Branch(pieces) => pieces.len(),
        }
    }
}

impl<'a, K, V> Iterator for Walk<'a, K, V> {
    type Item = &'a (K, V);

    fn next(&mut self) -> Option<&'a (K, V)> {
        loop {
            let (node, next) = self.path.last_mut()?;
            let at = if self.down { next.checked_sub(1) } else { Some(*next) };
            *next = if self.down { next.saturating_sub(1) } else { *next + 1 };
            let found = match *node {
                Node::Leaf(pairs) => at.and_then(|at| pairs.get(at)).map(Ok),
                Node::Branch(pieces) => at.and_then(|at| pieces.get(at)).map(|(_, node)| Err(&**node)),
            };
            match found {
                Some(Ok(pair)) => return Some(pair),
                Some(Err(node)) => self.path.push((node, self.start(node))),
                None => drop(self.path.pop()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn the_same_as_a_map_of_rust() {
        let (mut tree, mut map) = (Tree::default(), BTreeMap::new());
        let mut copies = Vec::new();
        let mut random = 1u64;
        for step in 0..60_000u64 {
            random = random.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            // First mostly new ones, and then mostly fewer.
            let key = if step < 5_000 { step * 2 } else { (random >> 33) % 12_000 };
            let less = random >> 60 < if step < 30_000 { 4 } else { 13 };
            if less {
                assert_eq!(tree.remove(&key), map.remove(&key));
            } else {
                assert_eq!(tree.insert(key, step), map.insert(key, step));
            }
            assert_eq!(tree.get(&key), map.get(&key));
            if step % 6_000 == 0 {
                copies.push((tree.clone(), map.clone()));
            }
        }
        copies.push((tree.clone(), map.clone()));
        map.keys().copied().collect::<Vec<_>>().iter().for_each(|key| assert!(tree.remove(key).is_some()));
        assert!(tree.is_empty() && tree.walk(None, false).next().is_none() && tree.walk(Some(&5), true).next().is_none());

        // What was copied did not change after that.
        for (tree, map) in &copies {
            let pairs = |walk: Walk<u64, u64>| walk.copied().collect::<Vec<_>>();
            let pair = |(k, v): (&u64, &u64)| (*k, *v);
            assert_eq!(tree.len(), map.len());
            assert_eq!(pairs(tree.walk(None, false)), map.iter().map(pair).collect::<Vec<_>>());
            assert_eq!(pairs(tree.walk(None, true)), map.iter().rev().map(pair).collect::<Vec<_>>());
            for from in (0..12_100).step_by(97) {
                assert_eq!(pairs(tree.walk(Some(&from), false)), map.range(from..).map(pair).collect::<Vec<_>>());
                assert_eq!(pairs(tree.walk(Some(&from), true)), map.range(..=from).rev().map(pair).collect::<Vec<_>>());
            }
        }
    }
}
