//! Live DOM traversal positions. The tree holds weak references so an
//! iterator and its JavaScript filter can be collected independently of it.
use crate::{DocumentTree, DomError, NodeId};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy)]
struct Position {
    node: NodeId,
    before: bool,
}

pub struct NodeIterator {
    root: NodeId,
    reference: Cell<Position>,
    candidate: Cell<Position>,
}

impl DocumentTree {
    /// Advance in tree order, pruning the current subtree after FILTER_REJECT.
    pub fn next_traversal_node(&self, root: NodeId, node: NodeId, descend: bool) -> Option<NodeId> {
        if descend && let Some(child) = self.first_child(node).ok()? {
            return Some(child);
        }
        following(self, root, node)
    }

    pub fn create_node_iterator(&mut self, root: NodeId) -> Result<Rc<NodeIterator>, DomError> {
        self.get(root)?;
        let initial = Position {
            node: root,
            before: true,
        };
        let cursor = Rc::new(NodeIterator {
            root,
            reference: Cell::new(initial),
            candidate: Cell::new(initial),
        });
        if self.iterators.len() == self.iterators.capacity() {
            self.iterators.retain(|weak| weak.strong_count() != 0);
            self.iterators.reserve(self.iterators.len().max(1));
        }
        self.iterators.push(Rc::downgrade(&cursor));
        Ok(cursor)
    }

    pub(crate) fn adjust_iterators_before_removal(&mut self, removed: NodeId) {
        let mut iterators = std::mem::take(&mut self.iterators);
        iterators.retain(|weak| {
            let Some(it) = weak.upgrade() else {
                return false;
            };
            // A removal above the root carries the entire iterator with it.
            if !self.contains(removed, it.root) {
                for cursor in [&it.reference, &it.candidate] {
                    let pos = cursor.get();
                    if !self.contains(removed, pos.node) {
                        continue;
                    }
                    if pos.before {
                        if let Some(node) = following(self, it.root, removed) {
                            cursor.set(Position { node, before: true });
                            continue;
                        }
                    }
                    // The removed node is strictly below root and still attached.
                    cursor.set(Position {
                        node: preceding(self, removed).unwrap(),
                        before: false,
                    });
                }
            }
            true
        });
        self.iterators = iterators;
    }
}

fn following(tree: &DocumentTree, root: NodeId, mut node: NodeId) -> Option<NodeId> {
    while node != root {
        if let Some(next) = tree.next_sibling(node).ok()? {
            return Some(next);
        }
        node = tree.parent_of(node).ok()??;
    }
    None
}

fn preceding(tree: &DocumentTree, node: NodeId) -> Option<NodeId> {
    if let Some(mut prev) = tree.previous_sibling(node).ok()? {
        while let Some(last) = tree.last_child(prev).ok()? {
            prev = last;
        }
        Some(prev)
    } else {
        tree.parent_of(node).ok()?
    }
}

impl NodeIterator {
    pub fn reference(&self) -> NodeId {
        self.reference.get().node
    }
    pub fn before(&self) -> bool {
        self.reference.get().before
    }
    pub fn begin(&self) {
        self.candidate.set(self.reference.get());
    }
    pub fn accept(&self) {
        self.reference.set(self.candidate.get());
    }

    pub fn advance(&self, tree: &DocumentTree, forward: bool, mask: u32) -> Option<NodeId> {
        if mask == 0 {
            return None;
        }
        let mut pos = self.candidate.get();
        loop {
            if pos.before != forward {
                pos.node = if forward {
                    tree.next_traversal_node(self.root, pos.node, true)?
                } else {
                    if pos.node == self.root {
                        return None;
                    }
                    preceding(tree, pos.node)?
                };
            }
            pos.before = !forward;
            if mask == u32::MAX
                || mask & (1 << (tree.get(pos.node).ok()?.kind.node_type() - 1)) != 0
            {
                self.candidate.set(pos);
                return Some(pos.node);
            }
        }
    }
}
