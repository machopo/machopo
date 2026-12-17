//! The flat tree (DOM's "flat tree", Blink's `FlatTreeTraversal`): what
//! style, layout and their dirty bits walk. A shadow host's children are
//! its shadow root's children; a slot's are its assigned nodes, or its own
//! children (its fallback content) if it has none; a host's child is
//! reached only through its slot (none: not in the flat tree). Worked out
//! as it is walked from the slots' assigned lists, not kept as a tree of
//! its own (Blink's too); the lists are made fresh before
//! style (`recalc_slot_assignments`), and a stale one is found by name.

use elise::{Gc, HeapVector};

use crate::shadow::{SHADOW_HOST, SHADOW_ROOT};
use crate::{Cx, Node, NodeRef};

/// A node's children in the flat tree, in order (`Cx::flat_tree_children`).
pub struct FlatChildren<'a, 'b, 'gc> {
    cx: &'a Cx<'b, 'gc>,
    at: FlatAt<'gc>,
}

enum FlatAt<'gc> {
    /// Siblings from this one on (a node's own children, a slot's
    /// fallback, a shadow root's children).
    Siblings(Option<NodeRef<'gc>>),
    /// A slot's assigned nodes from this index on.
    Assigned(Gc<'gc, HeapVector<Node>>, usize),
    /// A slot of a stale assignment: its host's children from this one on
    /// that find it.
    Found(NodeRef<'gc>, Option<NodeRef<'gc>>),
}

impl<'gc> Iterator for FlatChildren<'_, '_, 'gc> {
    type Item = NodeRef<'gc>;

    fn next(&mut self) -> Option<NodeRef<'gc>> {
        let cx = self.cx;
        match &mut self.at {
            FlatAt::Siblings(at) => {
                let node = (*at)?;
                *at = cx.next_sibling(node);
                Some(node)
            }
            FlatAt::Assigned(list, index) => {
                let node = list.get(cx.gc, *index)?;
                *index = index.saturating_add(1);
                Some(node)
            }
            FlatAt::Found(slot, at) => {
                while let Some(node) = *at {
                    *at = cx.next_sibling(node);
                    if cx
                        .assigned_slot(node)
                        .is_some_and(|of| Gc::ptr_eq(of, *slot))
                    {
                        return Some(node);
                    }
                }
                None
            }
        }
    }
}

impl<'b, 'gc> Cx<'b, 'gc> {
    /// `node`'s parent in the flat tree, for its dirty bits (Blink's
    /// `GetStyleRecalcParent`): a host's child's slot (none if it has
    /// none), a shadow root's child's host, a shadow root's host, else its
    /// parent. One read of the parent's `scope` for most.
    #[inline]
    pub fn flat_tree_parent(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        match self.parent(node) {
            Some(parent) if parent.scope.get() & (SHADOW_HOST | SHADOW_ROOT) == 0 => Some(parent),
            Some(parent) => self.flat_tree_parent_through(node, parent),
            None if node.scope.get() & SHADOW_ROOT != 0 => self.shadow_host(node),
            None => None,
        }
    }

    #[cold]
    #[inline(never)]
    fn flat_tree_parent_through(
        &self,
        node: NodeRef<'gc>,
        parent: NodeRef<'gc>,
    ) -> Option<NodeRef<'gc>> {
        if parent.scope.get() & SHADOW_HOST != 0 {
            return self.assigned_slot(node);
        }
        self.shadow_host(parent)
    }

    /// `node`'s children in the flat tree.
    pub fn flat_tree_children<'a>(&'a self, node: NodeRef<'gc>) -> FlatChildren<'a, 'b, 'gc> {
        let at = if node.scope.get() & SHADOW_HOST != 0 {
            let root = self.shadow_root(node).expect("a host's shadow root");
            FlatAt::Siblings(self.first_child(root))
        } else if self.is_slot(node) {
            self.slot_flat_children(node)
        } else {
            FlatAt::Siblings(self.first_child(node))
        };
        FlatChildren { cx: self, at }
    }

    /// A slot's: its assigned nodes as worked out, found by name if the
    /// assignment is stale; its own children if it has none.
    #[cold]
    fn slot_flat_children(&self, slot: NodeRef<'gc>) -> FlatAt<'gc> {
        let root = self
            .containing_shadow_root(slot)
            .expect("a slot is in a shadow tree");
        let host = self.shadow_host(root).expect("a shadow root's host");
        let stale = self
            .shadow_data(root)
            .is_some_and(|data| data.slot_state.get() & crate::slot::ASSIGNMENT_STALE != 0);
        if stale {
            let mut found = FlatChildren {
                cx: self,
                at: FlatAt::Found(slot, self.first_child(host)),
            };
            return match found.next() {
                Some(first) => FlatAt::Found(slot, Some(first)),
                None => FlatAt::Siblings(self.first_child(slot)),
            };
        }
        match self.assigned_vector(slot).filter(|list| !list.is_empty()) {
            Some(list) => FlatAt::Assigned(list, 0),
            None => FlatAt::Siblings(self.first_child(slot)),
        }
    }

    /// Whether `<slot>` element `slot` currently has at least one assigned
    /// node (meaning its light DOM fallback children are NOT in the flat tree).
    pub fn slot_has_assigned_nodes(&self, slot: NodeRef<'gc>) -> bool {
        if !self.is_slot(slot) {
            return false;
        }
        let Some(root) = self.containing_shadow_root(slot) else {
            return false;
        };
        let Some(host) = self.shadow_host(root) else {
            return false;
        };
        let stale = self
            .shadow_data(root)
            .is_some_and(|data| data.slot_state.get() & crate::slot::ASSIGNMENT_STALE != 0);
        if stale {
            let mut at = self.first_child(host);
            while let Some(child) = at {
                if self
                    .assigned_slot(child)
                    .is_some_and(|of| Gc::ptr_eq(of, slot))
                {
                    return true;
                }
                at = self.next_sibling(child);
            }
            return false;
        }
        self.assigned_vector(slot)
            .is_some_and(|list| !list.is_empty())
    }

    /// Whether `node` participates in the flat tree rooted at `root` (false
    /// for unslotted shadow host children, inactive `<slot>` fallback
    /// descendants, or disconnected nodes).
    pub fn is_in_flat_tree(&self, node: NodeRef<'gc>, root: NodeRef<'gc>) -> bool {
        let mut cur = node;
        while !Gc::ptr_eq(cur, root) {
            let Some(parent) = self.flat_tree_parent(cur) else {
                return false;
            };
            // A light DOM child of a `<slot>` is fallback content and leaves
            // the flat tree whenever the `<slot>` has assigned nodes.
            if self.is_slot(parent)
                && self.parent(cur).is_some_and(|p| Gc::ptr_eq(p, parent))
                && self.slot_has_assigned_nodes(parent)
            {
                return false;
            }
            cur = parent;
        }
        true
    }

    /// The next sibling of `node` in flat-tree order, if any.
    pub fn flat_tree_next_sibling(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let parent = self.flat_tree_parent(node)?;
        if parent.scope.get() & SHADOW_HOST == 0 && !self.is_slot(parent) {
            return self.next_sibling(node);
        }
        let mut children = self.flat_tree_children(parent);
        for child in children.by_ref() {
            if Gc::ptr_eq(child, node) {
                return children.next();
            }
        }
        None
    }

    /// The first node strictly after `node`'s flat-tree subtree in flat-tree
    /// preorder (for a `ShadowRoot`, after its shadow host's subtree).
    pub fn flat_tree_after_subtree(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let mut at = if self.is_shadow_root(node) {
            self.shadow_host(node)
        } else {
            Some(node)
        };
        while let Some(cur) = at {
            if let Some(next) = self.flat_tree_next_sibling(cur) {
                return Some(next);
            }
            at = self.flat_tree_parent(cur);
        }
        None
    }

    /// Common inclusive ancestor of `a` and `b` in the flat tree.
    pub fn common_flat_ancestor(&self, a: NodeRef<'gc>, b: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let mut anc_a = Vec::new();
        let mut cur = Some(a);
        while let Some(node) = cur {
            anc_a.push(node);
            cur = self.flat_tree_parent(node);
        }
        let mut cur = Some(b);
        while let Some(node) = cur {
            if anc_a.iter().any(|&x| Gc::ptr_eq(x, node)) {
                return Some(node);
            }
            cur = self.flat_tree_parent(node);
        }
        None
    }

    /// Resolves a DOM boundary point `(node, offset)` into a flat-tree
    /// boundary within `document` for flat-tree painting and text extraction.
    pub fn to_flat_boundary(
        &self,
        (node, offset): crate::BoundaryPoint<'gc>,
        document: NodeRef<'gc>,
    ) -> FlatBoundary<'gc> {
        let after_or_end = |target: NodeRef<'gc>| match self.flat_tree_after_subtree(target) {
            Some(next) => FlatBoundary::BeforeNode(next),
            None => FlatBoundary::EndOfDocument,
        };
        let child_at = |container: NodeRef<'gc>, idx: u32| -> Option<NodeRef<'gc>> {
            let idx = usize::try_from(idx).ok()?;
            std::iter::successors(self.first_child(container), |&c| self.next_sibling(c)).nth(idx)
        };
        let nearest_flat_after = |start: NodeRef<'gc>| {
            let mut cur = self.parent(start);
            while let Some(anc) = cur {
                if self.is_in_flat_tree(anc, document) {
                    return after_or_end(anc);
                }
                cur = self.parent(anc);
            }
            FlatBoundary::EndOfDocument
        };

        if self.kind(node).is_character_data() {
            if !self.is_in_flat_tree(node, document) {
                return nearest_flat_after(node);
            }
            if self.kind(node) == crate::NodeKind::Text {
                return FlatBoundary::TextPoint(node, offset);
            }
            return FlatBoundary::BeforeNode(node);
        }

        if self.is_shadow_root(node) {
            let Some(host) = self.shadow_host(node) else {
                return FlatBoundary::EndOfDocument;
            };
            if !self.is_in_flat_tree(host, document) {
                return nearest_flat_after(host);
            }
            return match child_at(node, offset) {
                Some(child) => FlatBoundary::BeforeNode(child),
                None => after_or_end(host),
            };
        }

        if !self.is_in_flat_tree(node, document) {
            return nearest_flat_after(node);
        }

        if self.is_shadow_host(node) {
            if offset == 0 {
                return FlatBoundary::BeforeNode(node);
            }
            if let Some(child) = child_at(node, offset)
                && self.is_in_flat_tree(child, document)
            {
                return FlatBoundary::BeforeNode(child);
            }
            return after_or_end(node);
        }

        if self.is_slot(node) && self.slot_has_assigned_nodes(node) {
            return if offset == 0 {
                FlatBoundary::BeforeNode(node)
            } else {
                after_or_end(node)
            };
        }

        match child_at(node, offset) {
            Some(child) => FlatBoundary::BeforeNode(child),
            None => after_or_end(node),
        }
    }

    /// Compares two resolved [`FlatBoundary`] positions in flat-tree preorder.
    pub fn flat_boundary_cmp(
        &self,
        a: FlatBoundary<'gc>,
        b: FlatBoundary<'gc>,
    ) -> std::cmp::Ordering {
        use std::cmp::Ordering;

        let (node_a, text_a) = match a {
            FlatBoundary::TextPoint(n, off) => (n, Some(off)),
            FlatBoundary::BeforeNode(n) => (n, None),
            FlatBoundary::EndOfDocument => {
                return if matches!(b, FlatBoundary::EndOfDocument) {
                    Ordering::Equal
                } else {
                    Ordering::Greater
                };
            }
        };
        let (node_b, text_b) = match b {
            FlatBoundary::TextPoint(n, off) => (n, Some(off)),
            FlatBoundary::BeforeNode(n) => (n, None),
            FlatBoundary::EndOfDocument => return Ordering::Less,
        };

        if Gc::ptr_eq(node_a, node_b) {
            return match (text_a, text_b) {
                (Some(x), Some(y)) => x.cmp(&y),
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Less,
                (Some(_), None) => Ordering::Greater,
            };
        }

        let flat_path = |mut cur: NodeRef<'gc>| -> Vec<usize> {
            let mut path = Vec::new();
            while let Some(parent) = self.flat_tree_parent(cur) {
                let idx = self
                    .flat_tree_children(parent)
                    .position(|child| Gc::ptr_eq(child, cur))
                    .unwrap_or(usize::MAX);
                path.push(idx);
                cur = parent;
            }
            path.reverse();
            path
        };

        flat_path(node_a).cmp(&flat_path(node_b))
    }
}

/// A DOM boundary point resolved into a flat-tree preorder position.
#[derive(Clone, Copy)]
pub enum FlatBoundary<'gc> {
    /// Inside a rendered `#text` node at UTF-16 offset.
    TextPoint(NodeRef<'gc>, u32),
    /// Immediately before entering `NodeRef` in flat-tree preorder.
    BeforeNode(NodeRef<'gc>),
    /// Past the end of the document's flat tree.
    EndOfDocument,
}
