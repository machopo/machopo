//! Bounded per-document DOM undo/redo history and active `contenteditable` IME
//! composition state (Blink's `UndoStack`, `UndoStep`, `SimpleEditCommand`, and
//! `InputMethodController` composition range).
//!
//! Both structures are lazily allocated on [`DocumentData`] as GC-traced
//! `elise` objects (`None` until a page actually edits or composes in
//! `contenteditable`), using zero `Persistent` roots and zero `unsafe`.
//!
//! Each [`DomUndoStep`] keeps every DOM node touched by its transaction
//! (including removed detached subtrees) in a GC-traced [`HeapVector<Node>`],
//! while primitive operations reference those nodes by `u32` index inside a pure
//! Rust [`DomUndoStepMeta`]. Evicting a step by the entry/byte budget or
//! collecting the owning document immediately releases detached subtrees for GC.

use std::cell::{Cell, RefCell};

use elise::{Gc, GcObject, HeapVector, LocalExternal, Member};
use gfx::CaretAffinity;

use crate::{BoundaryPoint, Cx, DomString, Node, NodeKind, NodeRef, UndoEditKind, sites};

/// Maximum undo steps retained per document's `contenteditable` history.
pub const MAX_DOM_UNDO_ENTRIES: usize = 100;
/// Maximum total estimated bytes across all undo and redo steps in one
/// document's `contenteditable` history (4 MiB).
pub const MAX_DOM_UNDO_BYTES: usize = 4 * 1024 * 1024;
/// Conservative per-node overhead estimate for retained DOM nodes.
const BYTES_PER_RETAINED_NODE: usize = 64;
/// Conservative per-operation overhead estimate.
const BYTES_PER_OP: usize = 32;

/// A single primitive reversible DOM mutation referencing GC nodes by index
/// into its owning [`DomUndoStep`]'s `nodes` vector.
#[derive(Debug, Clone)]
pub enum DomUndoOp {
    /// Replaced UTF-16 range `[offset, offset + old_text.utf16_len())` with
    /// `new_text` on `Text` node `nodes[node_idx]`.
    ReplaceText {
        node_idx: u32,
        offset: u32,
        old_text: DomString,
        new_text: DomString,
    },
    /// Inserted `nodes[node_idx]` into `nodes[parent_idx]` before
    /// `next_sibling_idx.map(|i| nodes[i])` (or at the end when `None`).
    InsertNode {
        parent_idx: u32,
        node_idx: u32,
        next_sibling_idx: Option<u32>,
    },
    /// Removed `nodes[node_idx]` from `nodes[parent_idx]`, where it had been
    /// immediately before `next_sibling_idx.map(|i| nodes[i])`.
    RemoveNode {
        parent_idx: u32,
        node_idx: u32,
        next_sibling_idx: Option<u32>,
    },
}

/// A boundary point encoded by index into its owning [`DomUndoStep`]'s `nodes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DomSelectionPoint {
    pub node_idx: u32,
    pub offset: u32,
}

/// Captured DOM selection endpoints and caret affinity before or after a
/// `contenteditable` editing transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DomSelectionSnapshot {
    pub anchor: DomSelectionPoint,
    pub focus: DomSelectionPoint,
    pub affinity: CaretAffinity,
}

#[derive(Debug, Clone)]
struct DomUndoStepMeta {
    ops: Vec<DomUndoOp>,
    before_sel: DomSelectionSnapshot,
    after_sel: DomSelectionSnapshot,
    /// UTF-16 length of `after_sel.focus` if it is a `Text` node, checked
    /// before coalescing the next consecutive keystroke so external script
    /// mutations to that text node break coalescing.
    after_focus_text_len: Option<u32>,
    kind: UndoEditKind,
    coalesce: bool,
    bytes: usize,
}

/// One reversible `contenteditable` editing transaction (Blink's `UndoStep`).
#[derive(GcObject)]
pub struct DomUndoStep {
    editing_host: Member<Node>,
    /// All DOM nodes referenced by `meta.ops` and `meta.{before,after}_sel`,
    /// kept alive by the GC while this step remains in history.
    nodes: Member<HeapVector<Node>>,
    meta: LocalExternal<RefCell<DomUndoStepMeta>>,
}

/// Bounded per-document `contenteditable` undo/redo stacks (Blink's `UndoStack`).
#[derive(GcObject)]
pub struct DomUndoHistory {
    undo: Member<HeapVector<DomUndoStep>>,
    redo: Member<HeapVector<DomUndoStep>>,
    total_bytes: Cell<usize>,
}

/// Outcome of applying one step from [`DomUndoHistory`].
#[derive(Debug, Clone, Copy)]
pub enum DomUndoApplyOutcome<'gc> {
    /// Step replayed cleanly; caller should restore the document selection and
    /// dispatch `input`.
    Applied {
        editing_host: NodeRef<'gc>,
        anchor: BoundaryPoint<'gc>,
        focus: BoundaryPoint<'gc>,
        affinity: CaretAffinity,
    },
    /// No valid undo/redo step remained (stack empty or all remaining steps
    /// were invalidated by external script mutations).
    Empty,
}

/// Stack-local builder collecting primitive DOM mutations during one
/// `contenteditable` editing turn (zero GC allocation if nothing mutates).
pub struct DomUndoRecorder<'gc> {
    editing_host: NodeRef<'gc>,
    nodes: Vec<NodeRef<'gc>>,
    ops: Vec<DomUndoOp>,
    before_anchor: BoundaryPoint<'gc>,
    before_focus: BoundaryPoint<'gc>,
    before_affinity: CaretAffinity,
    before_focus_text_len: Option<u32>,
}

impl<'gc> DomUndoRecorder<'gc> {
    /// Starts recording a transaction inside `editing_host`, capturing the
    /// pre-edit selection endpoints and focus text length.
    pub fn new(
        cx: &Cx<'_, 'gc>,
        editing_host: NodeRef<'gc>,
        before_anchor: BoundaryPoint<'gc>,
        before_focus: BoundaryPoint<'gc>,
        before_affinity: CaretAffinity,
    ) -> Self {
        let before_focus_text_len =
            (cx.kind(before_focus.0) == NodeKind::Text).then(|| cx.node_length(before_focus.0));
        Self {
            editing_host,
            nodes: Vec::new(),
            ops: Vec::new(),
            before_anchor,
            before_focus,
            before_affinity,
            before_focus_text_len,
        }
    }

    /// Reopens a stashed [`DomUndoStep`] (such as an active IME composition's
    /// pre-composition transaction) so final commit operations append into the
    /// same atomic undo entry.
    pub fn from_step(cx: &Cx<'_, 'gc>, step: Gc<'gc, DomUndoStep>) -> Option<Self> {
        let editing_host = step.editing_host.get(cx.gc)?;
        let vec = step.nodes.get(cx.gc)?;
        let mut nodes = Vec::with_capacity(vec.len());
        for i in 0..vec.len() {
            nodes.push(vec.get(cx.gc, i)?);
        }
        let meta = step.meta.borrow();
        let anchor_node = *nodes.get(usize::try_from(meta.before_sel.anchor.node_idx).ok()?)?;
        let focus_node = *nodes.get(usize::try_from(meta.before_sel.focus.node_idx).ok()?)?;
        Some(Self {
            editing_host,
            nodes,
            ops: meta.ops.clone(),
            before_anchor: (anchor_node, meta.before_sel.anchor.offset),
            before_focus: (focus_node, meta.before_sel.focus.offset),
            before_affinity: meta.before_sel.affinity,
            before_focus_text_len: None,
        })
    }

    /// Whether any primitive mutation has been recorded.
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    fn intern(&mut self, node: NodeRef<'gc>) -> u32 {
        if let Some(pos) = self.nodes.iter().position(|&n| Gc::ptr_eq(n, node)) {
            return u32::try_from(pos).unwrap_or(u32::MAX);
        }
        let idx = u32::try_from(self.nodes.len()).unwrap_or(u32::MAX);
        self.nodes.push(node);
        idx
    }

    /// Records a UTF-16 text replacement BEFORE `cx.replace_data` executes.
    pub fn record_replace_text(
        &mut self,
        cx: &Cx<'_, 'gc>,
        text_node: NodeRef<'gc>,
        utf16_offset: u32,
        utf16_count: u32,
        replacement: &str,
    ) {
        if utf16_count == 0 && replacement.is_empty() {
            return;
        }
        if cx.kind(text_node) != NodeKind::Text {
            return;
        }
        let off = usize::try_from(utf16_offset).unwrap_or(usize::MAX);
        let cnt = usize::try_from(utf16_count).unwrap_or(usize::MAX);
        let old_text = {
            let Some(current) = cx.text_data(text_node) else {
                return;
            };
            DomString::from(current.borrow().utf16_substring(off, cnt))
        };
        if old_text.to_str() == replacement {
            return;
        }
        let node_idx = self.intern(text_node);
        self.ops.push(DomUndoOp::ReplaceText {
            node_idx,
            offset: utf16_offset,
            old_text,
            new_text: DomString::new(replacement),
        });
    }

    /// Records a node insertion (or reparenting move) BEFORE `cx.insert`
    /// executes. If `node` currently has a parent, a matching `RemoveNode` is
    /// emitted first so undo restores `node` to its original parent and sibling
    /// slot.
    pub fn record_insert_node(
        &mut self,
        cx: &Cx<'_, 'gc>,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        before: Option<NodeRef<'gc>>,
    ) {
        if before.is_some_and(|b| Gc::ptr_eq(b, node)) {
            return;
        }
        if let Some(old_parent) = cx.parent(node) {
            let old_next = cx.next_sibling(node);
            let same_place = Gc::ptr_eq(old_parent, parent)
                && match (old_next, before) {
                    (Some(a), Some(b)) => Gc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                };
            if same_place {
                return;
            }
            let old_parent_idx = self.intern(old_parent);
            let node_idx = self.intern(node);
            let old_next_idx = old_next.map(|n| self.intern(n));
            self.ops.push(DomUndoOp::RemoveNode {
                parent_idx: old_parent_idx,
                node_idx,
                next_sibling_idx: old_next_idx,
            });
        }
        let parent_idx = self.intern(parent);
        let node_idx = self.intern(node);
        let next_sibling_idx = before.map(|n| self.intern(n));
        self.ops.push(DomUndoOp::InsertNode {
            parent_idx,
            node_idx,
            next_sibling_idx,
        });
    }

    /// Records a node removal BEFORE `cx.remove` executes.
    pub fn record_remove_node(&mut self, cx: &Cx<'_, 'gc>, node: NodeRef<'gc>) {
        let Some(parent) = cx.parent(node) else {
            return;
        };
        let next_sibling = cx.next_sibling(node);
        let parent_idx = self.intern(parent);
        let node_idx = self.intern(node);
        let next_sibling_idx = next_sibling.map(|n| self.intern(n));
        self.ops.push(DomUndoOp::RemoveNode {
            parent_idx,
            node_idx,
            next_sibling_idx,
        });
    }

    /// Materializes the recorded transaction as a GC-traced [`DomUndoStep`].
    pub fn into_step(
        mut self,
        cx: &Cx<'_, 'gc>,
        after_anchor: BoundaryPoint<'gc>,
        after_focus: BoundaryPoint<'gc>,
        after_affinity: CaretAffinity,
        kind: UndoEditKind,
        coalesce: bool,
    ) -> Gc<'gc, DomUndoStep> {
        let before_sel = DomSelectionSnapshot {
            anchor: DomSelectionPoint {
                node_idx: self.intern(self.before_anchor.0),
                offset: self.before_anchor.1,
            },
            focus: DomSelectionPoint {
                node_idx: self.intern(self.before_focus.0),
                offset: self.before_focus.1,
            },
            affinity: self.before_affinity,
        };
        let after_sel = DomSelectionSnapshot {
            anchor: DomSelectionPoint {
                node_idx: self.intern(after_anchor.0),
                offset: after_anchor.1,
            },
            focus: DomSelectionPoint {
                node_idx: self.intern(after_focus.0),
                offset: after_focus.1,
            },
            affinity: after_affinity,
        };
        let after_focus_text_len =
            (cx.kind(after_focus.0) == NodeKind::Text).then(|| cx.node_length(after_focus.0));
        let bytes = estimate_step_bytes(cx, &self.nodes, &self.ops);
        let vec = HeapVector::new(cx.gc, self.nodes.len().max(1));
        for node in self.nodes {
            vec.push(cx.gc, node);
        }
        cx.gc.alloc_in(
            &sites::OTHER,
            DomUndoStepInit {
                editing_host: Some(self.editing_host),
                nodes: Some(vec),
                meta: LocalExternal::new(RefCell::new(DomUndoStepMeta {
                    ops: self.ops,
                    before_sel,
                    after_sel,
                    after_focus_text_len,
                    kind,
                    coalesce,
                    bytes,
                })),
            },
        )
    }
}

/// Active `contenteditable` IME composition range read by `renderer` (for
/// underline painting) and `dom_api` (for `isComposing` and commit/cancel).
#[derive(Debug, Clone, Copy)]
pub struct DomCompositionView<'gc> {
    pub editing_host: NodeRef<'gc>,
    pub text_node: NodeRef<'gc>,
    pub range_start: u32,
    pub range_end: u32,
    pub preedit_cursor: Option<(u32, u32)>,
    pub had_selection_delete: bool,
}

/// Lazily allocated active IME composition state for `contenteditable` on
/// [`DocumentData`] (Blink's `InputMethodController` composition range).
#[derive(GcObject)]
pub struct DomComposition {
    editing_host: Member<Node>,
    text_node: Member<Node>,
    /// Pre-composition transaction (initial selection deletion and/or scratch
    /// text node creation) held until commit/finalize/cancel collapses the
    /// entire composition into one [`DomUndoStep`].
    pending_undo: Member<DomUndoStep>,
    range_start: Cell<u32>,
    range_end: Cell<u32>,
    has_cursor: Cell<bool>,
    cursor_start: Cell<u32>,
    cursor_end: Cell<u32>,
    had_selection_delete: Cell<bool>,
}

fn estimate_step_bytes<'gc>(cx: &Cx<'_, 'gc>, nodes: &[NodeRef<'gc>], ops: &[DomUndoOp]) -> usize {
    let mut bytes = 0usize;
    for op in ops {
        bytes = bytes.saturating_add(BYTES_PER_OP);
        if let DomUndoOp::ReplaceText {
            old_text, new_text, ..
        } = op
        {
            bytes = bytes
                .saturating_add(old_text.len())
                .saturating_add(new_text.len());
        }
    }
    for &node in nodes {
        bytes = bytes.saturating_add(BYTES_PER_RETAINED_NODE);
        // Detached root nodes kept alive solely by this undo step also hold
        // their entire detached subtree in GC memory; account for all
        // descendants so deleting a large subtree cannot bypass the byte cap.
        if !cx.is_connected(node) && cx.parent(node).is_none() {
            bytes = bytes.saturating_add(estimate_detached_subtree_bytes(cx, node));
        }
    }
    bytes
}

fn estimate_detached_subtree_bytes<'gc>(cx: &Cx<'_, 'gc>, root: NodeRef<'gc>) -> usize {
    let mut bytes = 0usize;
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if !Gc::ptr_eq(node, root) {
            bytes = bytes.saturating_add(BYTES_PER_RETAINED_NODE);
        }
        if let Some(text) = cx.text_data(node) {
            bytes = bytes.saturating_add(text.borrow().len());
        }
        let mut child = cx.first_child(node);
        while let Some(c) = child {
            stack.push(c);
            child = cx.next_sibling(c);
        }
        if bytes >= MAX_DOM_UNDO_BYTES.saturating_mul(2) {
            break;
        }
    }
    bytes
}

fn can_accept_children(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Element | NodeKind::DocumentFragment | NodeKind::Document
    )
}

impl<'gc> Cx<'_, 'gc> {
    fn ensure_dom_undo_history(&self, document: NodeRef<'gc>) -> Gc<'gc, DomUndoHistory> {
        let data = self.ensure_document_data(document);
        if let Some(history) = data.dom_undo.get(self.gc) {
            return history;
        }
        let undo = HeapVector::new(self.gc, 4);
        let redo = HeapVector::new(self.gc, 2);
        let history = self.gc.alloc_in(
            &sites::OTHER,
            DomUndoHistoryInit {
                undo: Some(undo),
                redo: Some(redo),
                total_bytes: Cell::new(0),
            },
        );
        data.dom_undo.set(self.gc, Some(history));
        history
    }

    fn dom_undo_history(&self, document: NodeRef<'gc>) -> Option<Gc<'gc, DomUndoHistory>> {
        self.document_data(document)?.dom_undo.get(self.gc)
    }

    /// Commits a recorded `contenteditable` editing transaction onto
    /// `document`'s bounded DOM undo stack, coalescing consecutive compatible
    /// edits and enforcing [`MAX_DOM_UNDO_ENTRIES`] and [`MAX_DOM_UNDO_BYTES`].
    #[expect(
        clippy::too_many_arguments,
        reason = "commits a complete DOM undo transaction with post-edit selection, kind, and coalescing flag"
    )]
    pub fn record_dom_undo(
        &self,
        document: NodeRef<'gc>,
        recorder: DomUndoRecorder<'gc>,
        after_anchor: BoundaryPoint<'gc>,
        after_focus: BoundaryPoint<'gc>,
        after_affinity: CaretAffinity,
        kind: UndoEditKind,
        coalesce: bool,
    ) {
        if recorder.ops.is_empty() {
            return;
        }
        let history = self.ensure_dom_undo_history(document);
        let (Some(undo), Some(redo)) = (history.undo.get(self.gc), history.redo.get(self.gc))
        else {
            return;
        };
        // Any new edit clears the redo branch and reclaims its byte budget.
        let mut total_bytes = history.total_bytes.get();
        for i in 0..redo.len() {
            if let Some(step) = redo.get(self.gc, i) {
                total_bytes = total_bytes.saturating_sub(step.meta.borrow().bytes);
            }
        }
        redo.clear(self.gc);
        history.total_bytes.set(total_bytes);

        if coalesce
            && let Some(last_idx) = undo.len().checked_sub(1)
            && let Some(last) = undo.get(self.gc, last_idx)
            && self.try_coalesce_dom_undo(
                history,
                last,
                &recorder,
                after_anchor,
                after_focus,
                after_affinity,
                kind,
            )
        {
            self.enforce_dom_undo_budget(history);
            return;
        }

        let step = recorder.into_step(
            self,
            after_anchor,
            after_focus,
            after_affinity,
            kind,
            coalesce,
        );
        let step_bytes = step.meta.borrow().bytes;
        undo.push(self.gc, step);
        history
            .total_bytes
            .set(history.total_bytes.get().saturating_add(step_bytes));
        self.enforce_dom_undo_budget(history);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "merges a compatible consecutive edit transaction into the top undo step"
    )]
    fn try_coalesce_dom_undo(
        &self,
        history: Gc<'gc, DomUndoHistory>,
        last: Gc<'gc, DomUndoStep>,
        recorder: &DomUndoRecorder<'gc>,
        after_anchor: BoundaryPoint<'gc>,
        after_focus: BoundaryPoint<'gc>,
        after_affinity: CaretAffinity,
        kind: UndoEditKind,
    ) -> bool {
        let Some(last_host) = last.editing_host.get(self.gc) else {
            return false;
        };
        if !Gc::ptr_eq(last_host, recorder.editing_host) {
            return false;
        }
        let Some(last_nodes) = last.nodes.get(self.gc) else {
            return false;
        };
        {
            let meta = last.meta.borrow();
            if !meta.coalesce || meta.kind != kind {
                return false;
            }
            if meta.after_focus_text_len != recorder.before_focus_text_len {
                return false;
            }
            let Some(last_anchor_node) = usize::try_from(meta.after_sel.anchor.node_idx)
                .ok()
                .and_then(|i| last_nodes.get(self.gc, i))
            else {
                return false;
            };
            let Some(last_focus_node) = usize::try_from(meta.after_sel.focus.node_idx)
                .ok()
                .and_then(|i| last_nodes.get(self.gc, i))
            else {
                return false;
            };
            if !Gc::ptr_eq(last_anchor_node, recorder.before_anchor.0)
                || meta.after_sel.anchor.offset != recorder.before_anchor.1
                || !Gc::ptr_eq(last_focus_node, recorder.before_focus.0)
                || meta.after_sel.focus.offset != recorder.before_focus.1
            {
                return false;
            }
        }

        // Intern `recorder.nodes` into `last_nodes` and remap indices.
        let mut existing: Vec<NodeRef<'gc>> = Vec::with_capacity(last_nodes.len());
        for i in 0..last_nodes.len() {
            if let Some(n) = last_nodes.get(self.gc, i) {
                existing.push(n);
            }
        }
        let mut intern_into_last = |node: NodeRef<'gc>| -> u32 {
            if let Some(pos) = existing.iter().position(|&n| Gc::ptr_eq(n, node)) {
                return u32::try_from(pos).unwrap_or(u32::MAX);
            }
            let idx = u32::try_from(existing.len()).unwrap_or(u32::MAX);
            existing.push(node);
            last_nodes.push(self.gc, node);
            idx
        };
        let remap: Vec<u32> = recorder
            .nodes
            .iter()
            .map(|&n| intern_into_last(n))
            .collect();
        let map_idx = |old: u32| -> u32 {
            usize::try_from(old)
                .ok()
                .and_then(|i| remap.get(i).copied())
                .unwrap_or(old)
        };
        let new_after_anchor_idx = intern_into_last(after_anchor.0);
        let new_after_focus_idx = intern_into_last(after_focus.0);
        let after_focus_text_len =
            (self.kind(after_focus.0) == NodeKind::Text).then(|| self.node_length(after_focus.0));

        let mut meta = last.meta.borrow_mut();
        let old_bytes = meta.bytes;
        for op in &recorder.ops {
            let remapped = match op {
                DomUndoOp::ReplaceText {
                    node_idx,
                    offset,
                    old_text,
                    new_text,
                } => DomUndoOp::ReplaceText {
                    node_idx: map_idx(*node_idx),
                    offset: *offset,
                    old_text: old_text.clone(),
                    new_text: new_text.clone(),
                },
                DomUndoOp::InsertNode {
                    parent_idx,
                    node_idx,
                    next_sibling_idx,
                } => DomUndoOp::InsertNode {
                    parent_idx: map_idx(*parent_idx),
                    node_idx: map_idx(*node_idx),
                    next_sibling_idx: next_sibling_idx.map(map_idx),
                },
                DomUndoOp::RemoveNode {
                    parent_idx,
                    node_idx,
                    next_sibling_idx,
                } => DomUndoOp::RemoveNode {
                    parent_idx: map_idx(*parent_idx),
                    node_idx: map_idx(*node_idx),
                    next_sibling_idx: next_sibling_idx.map(map_idx),
                },
            };
            meta.ops.push(remapped);
        }
        meta.after_sel = DomSelectionSnapshot {
            anchor: DomSelectionPoint {
                node_idx: new_after_anchor_idx,
                offset: after_anchor.1,
            },
            focus: DomSelectionPoint {
                node_idx: new_after_focus_idx,
                offset: after_focus.1,
            },
            affinity: after_affinity,
        };
        meta.after_focus_text_len = after_focus_text_len;
        let new_bytes = estimate_step_bytes(self, &existing, &meta.ops);
        meta.bytes = new_bytes;
        history.total_bytes.set(
            history
                .total_bytes
                .get()
                .saturating_sub(old_bytes)
                .saturating_add(new_bytes),
        );
        true
    }

    fn enforce_dom_undo_budget(&self, history: Gc<'gc, DomUndoHistory>) {
        let Some(undo) = history.undo.get(self.gc) else {
            return;
        };
        while undo.len() > MAX_DOM_UNDO_ENTRIES
            || (undo.len() > 1 && history.total_bytes.get() > MAX_DOM_UNDO_BYTES)
        {
            let evicted = undo.remove(self.gc, 0);
            let evicted_bytes = evicted.meta.borrow().bytes;
            history
                .total_bytes
                .set(history.total_bytes.get().saturating_sub(evicted_bytes));
        }
    }

    /// Returns the editing host of the next live undo step in `document`
    /// without mutating the stack, for dispatching `beforeinput("historyUndo")`.
    pub fn peek_dom_undo_host(&self, document: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let history = self.dom_undo_history(document)?;
        let undo = history.undo.get(self.gc)?;
        for i in (0..undo.len()).rev() {
            let Some(step) = undo.get(self.gc, i) else {
                continue;
            };
            if let Some(eh) = step.editing_host.get(self.gc)
                && self.is_connected(eh)
                && Gc::ptr_eq(self.document_of(eh), document)
                && self.is_editable(eh)
            {
                return Some(eh);
            }
        }
        None
    }

    /// Returns the editing host of the next live redo step in `document`
    /// without mutating the stack, for dispatching `beforeinput("historyRedo")`.
    pub fn peek_dom_redo_host(&self, document: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let history = self.dom_undo_history(document)?;
        let redo = history.redo.get(self.gc)?;
        for i in (0..redo.len()).rev() {
            let Some(step) = redo.get(self.gc, i) else {
                continue;
            };
            if let Some(eh) = step.editing_host.get(self.gc)
                && self.is_connected(eh)
                && Gc::ptr_eq(self.document_of(eh), document)
                && self.is_editable(eh)
            {
                return Some(eh);
            }
        }
        None
    }

    /// Pops and replays the top valid undo transaction on `document`, moving
    /// it to the redo stack. Steps invalidated by external script mutations
    /// (such as `innerHTML = ...` or removing the host) are discarded cleanly
    /// without panicking or corrupting unrelated DOM.
    pub fn apply_dom_undo(&self, document: NodeRef<'gc>) -> DomUndoApplyOutcome<'gc> {
        self.apply_dom_history_step(document, true)
    }

    /// Pops and replays the top valid redo transaction on `document`, moving
    /// it back to the undo stack.
    pub fn apply_dom_redo(&self, document: NodeRef<'gc>) -> DomUndoApplyOutcome<'gc> {
        self.apply_dom_history_step(document, false)
    }

    fn apply_dom_history_step(
        &self,
        document: NodeRef<'gc>,
        is_undo: bool,
    ) -> DomUndoApplyOutcome<'gc> {
        let Some(history) = self.dom_undo_history(document) else {
            return DomUndoApplyOutcome::Empty;
        };
        let (Some(undo), Some(redo)) = (history.undo.get(self.gc), history.redo.get(self.gc))
        else {
            return DomUndoApplyOutcome::Empty;
        };
        let (src, dst) = if is_undo { (undo, redo) } else { (redo, undo) };
        while let Some(last_idx) = src.len().checked_sub(1) {
            let step = src.remove(self.gc, last_idx);
            if let Some((editing_host, anchor, focus, affinity)) =
                self.replay_step(document, step, is_undo)
            {
                dst.push(self.gc, step);
                return DomUndoApplyOutcome::Applied {
                    editing_host,
                    anchor,
                    focus,
                    affinity,
                };
            }
            // Step was invalidated by external DOM mutation; drop it and
            // release its accounted bytes.
            let dropped_bytes = step.meta.borrow().bytes;
            history
                .total_bytes
                .set(history.total_bytes.get().saturating_sub(dropped_bytes));
        }
        DomUndoApplyOutcome::Empty
    }

    /// Reverts a stashed pre-composition step in place when an IME composition
    /// with no initial selection deletion is canceled (e.g., removing a scratch
    /// text node and restoring a placeholder `<br>`).
    pub fn revert_dom_undo_step_in_place(
        &self,
        document: NodeRef<'gc>,
        step: Gc<'gc, DomUndoStep>,
    ) -> Option<(
        NodeRef<'gc>,
        BoundaryPoint<'gc>,
        BoundaryPoint<'gc>,
        CaretAffinity,
    )> {
        self.replay_step(document, step, true)
    }

    fn replay_step(
        &self,
        document: NodeRef<'gc>,
        step: Gc<'gc, DomUndoStep>,
        reverse: bool,
    ) -> Option<(
        NodeRef<'gc>,
        BoundaryPoint<'gc>,
        BoundaryPoint<'gc>,
        CaretAffinity,
    )> {
        let eh = step.editing_host.get(self.gc)?;
        if !self.is_connected(eh)
            || !Gc::ptr_eq(self.document_of(eh), document)
            || !self.is_editable(eh)
        {
            return None;
        }
        let vec = step.nodes.get(self.gc)?;
        let mut nodes = Vec::with_capacity(vec.len());
        for i in 0..vec.len() {
            nodes.push(vec.get(self.gc, i)?);
        }
        let (ops, target_sel) = {
            let meta = step.meta.borrow();
            let sel = if reverse {
                meta.before_sel
            } else {
                meta.after_sel
            };
            (meta.ops.clone(), sel)
        };
        if ops.is_empty() {
            return None;
        }

        let mut applied_any = false;
        let indices: Box<dyn Iterator<Item = usize>> = if reverse {
            Box::new((0..ops.len()).rev())
        } else {
            Box::new(0..ops.len())
        };
        for idx in indices {
            let Some(op) = ops.get(idx) else {
                break;
            };
            if !self.replay_single_op(eh, &nodes, op, reverse) {
                if !applied_any {
                    return None;
                }
                break;
            }
            applied_any = true;
        }
        if !applied_any {
            return None;
        }

        let resolve_sel = |pt: DomSelectionPoint| -> BoundaryPoint<'gc> {
            let Some(&node) = usize::try_from(pt.node_idx).ok().and_then(|i| nodes.get(i)) else {
                return (eh, 0);
            };
            if !self.is_connected(node) || !self.is_inclusive_ancestor(eh, node) {
                return (eh, 0);
            }
            (node, pt.offset.min(self.node_length(node)))
        };
        Some((
            eh,
            resolve_sel(target_sel.anchor),
            resolve_sel(target_sel.focus),
            target_sel.affinity,
        ))
    }

    fn replay_single_op(
        &self,
        eh: NodeRef<'gc>,
        nodes: &[NodeRef<'gc>],
        op: &DomUndoOp,
        reverse: bool,
    ) -> bool {
        let get = |idx: u32| -> Option<NodeRef<'gc>> {
            usize::try_from(idx)
                .ok()
                .and_then(|i| nodes.get(i).copied())
        };
        let allowed_container = |node: NodeRef<'gc>| -> bool {
            !self.is_connected(node) || self.is_inclusive_ancestor(eh, node)
        };
        match op {
            DomUndoOp::ReplaceText {
                node_idx,
                offset,
                old_text,
                new_text,
            } => {
                let Some(text_node) = get(*node_idx) else {
                    return false;
                };
                if self.kind(text_node) != NodeKind::Text || !allowed_container(text_node) {
                    return false;
                }
                let (expected, replacement) = if reverse {
                    (new_text, old_text)
                } else {
                    (old_text, new_text)
                };
                let cur_len = self.node_length(text_node);
                let expected_u16 = u32::try_from(expected.utf16_len()).unwrap_or(u32::MAX);
                let Some(end) = offset.checked_add(expected_u16) else {
                    return false;
                };
                if end > cur_len {
                    return false;
                }
                let off = usize::try_from(*offset).unwrap_or(usize::MAX);
                let cnt = expected.utf16_len();
                let matches = self
                    .text_data(text_node)
                    .is_some_and(|t| t.borrow().utf16_substring(off, cnt) == expected.to_str());
                if !matches {
                    return false;
                }
                self.replace_data(text_node, off, cnt, &replacement.to_str());
                true
            }
            DomUndoOp::InsertNode {
                parent_idx,
                node_idx,
                next_sibling_idx,
            } if reverse => {
                let (Some(parent), Some(node)) = (get(*parent_idx), get(*node_idx)) else {
                    return false;
                };
                let _ = next_sibling_idx;
                if !allowed_container(parent) {
                    return false;
                }
                if !self.parent(node).is_some_and(|p| Gc::ptr_eq(p, parent)) {
                    return false;
                }
                self.remove(node);
                true
            }
            DomUndoOp::RemoveNode {
                parent_idx,
                node_idx,
                next_sibling_idx,
            } if !reverse => {
                let (Some(parent), Some(node)) = (get(*parent_idx), get(*node_idx)) else {
                    return false;
                };
                let _ = next_sibling_idx;
                if !allowed_container(parent) {
                    return false;
                }
                if !self.parent(node).is_some_and(|p| Gc::ptr_eq(p, parent)) {
                    return false;
                }
                self.remove(node);
                true
            }
            DomUndoOp::RemoveNode {
                parent_idx,
                node_idx,
                next_sibling_idx,
            }
            | DomUndoOp::InsertNode {
                parent_idx,
                node_idx,
                next_sibling_idx,
            } => {
                let (Some(parent), Some(node)) = (get(*parent_idx), get(*node_idx)) else {
                    return false;
                };
                if !can_accept_children(self.kind(parent))
                    || !allowed_container(parent)
                    || self.is_inclusive_ancestor(node, parent)
                {
                    return false;
                }
                let next_sibling = match next_sibling_idx {
                    Some(sib_idx) => {
                        let Some(sib) = get(*sib_idx) else {
                            return false;
                        };
                        if !self.parent(sib).is_some_and(|p| Gc::ptr_eq(p, parent)) {
                            return false;
                        }
                        Some(sib)
                    }
                    None => None,
                };
                self.insert(parent, node, next_sibling);
                true
            }
        }
    }

    /// Returns `(undo_len, redo_len, total_bytes)` for `document`'s
    /// `contenteditable` undo/redo history (0s if lazily unallocated).
    pub fn dom_undo_counts(&self, document: NodeRef<'gc>) -> (usize, usize, usize) {
        let Some(history) = self.dom_undo_history(document) else {
            return (0, 0, 0);
        };
        let undo_len = history.undo.get(self.gc).map_or(0, |v| v.len());
        let redo_len = history.redo.get(self.gc).map_or(0, |v| v.len());
        (undo_len, redo_len, history.total_bytes.get())
    }

    // -----------------------------------------------------------------------
    // Active `contenteditable` IME composition state
    // -----------------------------------------------------------------------

    /// Returns the active `contenteditable` IME composition state on `document`
    /// if it is still valid (editing host connected & editable, text node still
    /// inside the host, and range within text bounds).
    pub fn dom_composition_state(&self, document: NodeRef<'gc>) -> Option<DomCompositionView<'gc>> {
        let comp = self.document_data(document)?.dom_composition.get(self.gc)?;
        let eh = comp.editing_host.get(self.gc)?;
        let text_node = comp.text_node.get(self.gc)?;
        if !self.is_connected(eh)
            || !Gc::ptr_eq(self.document_of(eh), document)
            || !self.is_editable(eh)
            || self.kind(text_node) != NodeKind::Text
            || !self.is_connected(text_node)
            || !self.is_inclusive_ancestor(eh, text_node)
        {
            return None;
        }
        let range_start = comp.range_start.get();
        let range_end = comp.range_end.get();
        let len = self.node_length(text_node);
        if range_start > range_end || range_end > len {
            return None;
        }
        let preedit_cursor = comp
            .has_cursor
            .get()
            .then(|| (comp.cursor_start.get(), comp.cursor_end.get()));
        Some(DomCompositionView {
            editing_host: eh,
            text_node,
            range_start,
            range_end,
            preedit_cursor,
            had_selection_delete: comp.had_selection_delete.get(),
        })
    }

    /// Whether `document` currently has a valid active `contenteditable` IME
    /// composition (used for `KeyboardEvent.isComposing` and key guards).
    pub fn has_dom_composition(&self, document: NodeRef<'gc>) -> bool {
        self.dom_composition_state(document).is_some()
    }

    /// Sets (or replaces) the active `contenteditable` IME composition state
    /// on `document` and marks the tree changed so underlines repaint.
    #[expect(
        clippy::too_many_arguments,
        reason = "initializes all fields of a lazily allocated DomComposition GC object"
    )]
    pub fn set_dom_composition(
        &self,
        document: NodeRef<'gc>,
        editing_host: NodeRef<'gc>,
        text_node: NodeRef<'gc>,
        pending_undo: Option<Gc<'gc, DomUndoStep>>,
        range_start: u32,
        range_end: u32,
        preedit_cursor: Option<(u32, u32)>,
        had_selection_delete: bool,
    ) {
        let data = self.ensure_document_data(document);
        let (has_cursor, cursor_start, cursor_end) = match preedit_cursor {
            Some((s, e)) => (true, s, e),
            None => (false, 0, 0),
        };
        let comp = self.gc.alloc_in(
            &sites::OTHER,
            DomCompositionInit {
                editing_host: Some(editing_host),
                text_node: Some(text_node),
                pending_undo,
                range_start: Cell::new(range_start),
                range_end: Cell::new(range_end),
                has_cursor: Cell::new(has_cursor),
                cursor_start: Cell::new(cursor_start),
                cursor_end: Cell::new(cursor_end),
                had_selection_delete: Cell::new(had_selection_delete),
            },
        );
        data.dom_composition.set(self.gc, Some(comp));
        self.tree_changed();
    }

    /// Updates the UTF-16 preedit range and clause cursor of `document`'s
    /// active `contenteditable` IME composition in place.
    pub fn update_dom_composition_range(
        &self,
        document: NodeRef<'gc>,
        range_start: u32,
        range_end: u32,
        preedit_cursor: Option<(u32, u32)>,
    ) -> bool {
        let Some(comp) = self
            .document_data(document)
            .and_then(|d| d.dom_composition.get(self.gc))
        else {
            return false;
        };
        comp.range_start.set(range_start);
        comp.range_end.set(range_end);
        match preedit_cursor {
            Some((s, e)) => {
                comp.has_cursor.set(true);
                comp.cursor_start.set(s);
                comp.cursor_end.set(e);
            }
            None => {
                comp.has_cursor.set(false);
                comp.cursor_start.set(0);
                comp.cursor_end.set(0);
            }
        }
        self.tree_changed();
        true
    }

    /// Removes and returns `document`'s active `contenteditable` IME
    /// composition (if valid) along with its stashed pre-composition undo step.
    pub fn take_dom_composition(
        &self,
        document: NodeRef<'gc>,
    ) -> Option<(DomCompositionView<'gc>, Option<Gc<'gc, DomUndoStep>>)> {
        let data = self.document_data(document)?;
        let comp = data.dom_composition.get(self.gc)?;
        let view = self.dom_composition_state(document);
        data.dom_composition.set(self.gc, None);
        self.tree_changed();
        let view = view?;
        Some((view, comp.pending_undo.get(self.gc)))
    }

    /// Unconditionally clears any stale or active `contenteditable` IME
    /// composition on `document`.
    pub fn clear_dom_composition(&self, document: NodeRef<'gc>) {
        if let Some(data) = self.document_data(document)
            && data.dom_composition.get(self.gc).is_some()
        {
            data.dom_composition.set(self.gc, None);
            self.tree_changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Dom, QualName};

    fn make_editable_host(dom: &mut Dom) -> (crate::NodeRoot, crate::NodeRoot) {
        dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let host = cx.create_element(doc, QualName::html("div"));
            cx.set_attribute(host, "contenteditable", "true");
            cx.insert(doc, host, None);
            (cx.root(doc), cx.root(host))
        })
    }

    #[test]
    fn dom_undo_coalesces_consecutive_typing_and_replays_node_identity() {
        let mut dom = Dom::new();
        let (doc_r, host_r) = make_editable_host(&mut dom);

        // Type 'a', then 'b', then 'c' as coalescing inserts.
        let text_r = dom.mutate(|cx| {
            let doc = doc_r.get(cx.gc);
            let host = host_r.get(cx.gc);
            let mut rec =
                DomUndoRecorder::new(cx, host, (host, 0), (host, 0), CaretAffinity::Downstream);
            let text = cx.create_text(doc, "a");
            rec.record_insert_node(cx, host, text, None);
            cx.insert(host, text, None);
            cx.record_dom_undo(
                doc,
                rec,
                (text, 1),
                (text, 1),
                CaretAffinity::Downstream,
                UndoEditKind::Insert,
                true,
            );
            cx.root(text)
        });

        for (offset, ch) in [(1u32, "b"), (2u32, "c")] {
            dom.mutate(|cx| {
                let doc = doc_r.get(cx.gc);
                let host = host_r.get(cx.gc);
                let text = text_r.get(cx.gc);
                let mut rec = DomUndoRecorder::new(
                    cx,
                    host,
                    (text, offset),
                    (text, offset),
                    CaretAffinity::Downstream,
                );
                rec.record_replace_text(cx, text, offset, 0, ch);
                cx.replace_data(text, usize::try_from(offset).unwrap(), 0, ch);
                let next_off = offset + 1;
                cx.record_dom_undo(
                    doc,
                    rec,
                    (text, next_off),
                    (text, next_off),
                    CaretAffinity::Downstream,
                    UndoEditKind::Insert,
                    true,
                );
            });
        }

        // All 3 keystrokes coalesced into 1 undo step.
        dom.mutate(|cx| {
            let doc = doc_r.get(cx.gc);
            let host = host_r.get(cx.gc);
            let text = text_r.get(cx.gc);
            assert_eq!(cx.dom_undo_counts(doc).0, 1);
            assert_eq!(cx.text_data(text).unwrap().borrow().to_str(), "abc");

            // Undo removes the text node and restores selection to (host, 0).
            let DomUndoApplyOutcome::Applied { anchor, focus, .. } = cx.apply_dom_undo(doc) else {
                panic!("expected undo applied");
            };
            assert!(Gc::ptr_eq(anchor.0, host) && anchor.1 == 0);
            assert!(Gc::ptr_eq(focus.0, host) && focus.1 == 0);
            assert!(cx.first_child(host).is_none());
            assert_eq!(cx.dom_undo_counts(doc).0, 0);
            assert_eq!(cx.dom_undo_counts(doc).1, 1);
        });

        // Force a GC cycle while the removed text node is kept alive ONLY by the redo step.
        dom.collect();

        dom.mutate(|cx| {
            let doc = doc_r.get(cx.gc);
            let host = host_r.get(cx.gc);
            let text = text_r.get(cx.gc);
            let DomUndoApplyOutcome::Applied { anchor, focus, .. } = cx.apply_dom_redo(doc) else {
                panic!("expected redo applied");
            };
            let restored = cx.first_child(host).expect("text node restored");
            assert!(
                Gc::ptr_eq(restored, text),
                "redo must re-insert the exact same DOM Text node instance"
            );
            assert_eq!(cx.text_data(restored).unwrap().borrow().to_str(), "abc");
            assert!(Gc::ptr_eq(anchor.0, text) && anchor.1 == 3);
            assert!(Gc::ptr_eq(focus.0, text) && focus.1 == 3);
        });
    }

    #[test]
    fn dom_undo_enforces_entry_and_byte_budgets_and_survives_script_clobber() {
        let mut dom = Dom::new();
        let (doc_r, host_r) = make_editable_host(&mut dom);

        // Push 115 non-coalescing edits and verify MAX_DOM_UNDO_ENTRIES (100) cap.
        dom.mutate(|cx| {
            let doc = doc_r.get(cx.gc);
            let host = host_r.get(cx.gc);
            let text = cx.create_text(doc, "");
            cx.insert(host, text, None);
            for i in 0..115u32 {
                let mut rec =
                    DomUndoRecorder::new(cx, host, (text, i), (text, i), CaretAffinity::Downstream);
                rec.record_replace_text(cx, text, i, 0, "x");
                cx.replace_data(text, usize::try_from(i).unwrap(), 0, "x");
                cx.record_dom_undo(
                    doc,
                    rec,
                    (text, i + 1),
                    (text, i + 1),
                    CaretAffinity::Downstream,
                    UndoEditKind::Replace,
                    false,
                );
            }
            let (undo_len, redo_len, _) = cx.dom_undo_counts(doc);
            assert_eq!(undo_len, MAX_DOM_UNDO_ENTRIES);
            assert_eq!(redo_len, 0);
        });

        // Push large deletions exceeding MAX_DOM_UNDO_BYTES (4 MiB) and verify eviction.
        let chunk = "A".repeat(1_500_000);
        dom.mutate(|cx| {
            let doc = doc_r.get(cx.gc);
            let host = host_r.get(cx.gc);
            for _ in 0..4 {
                let big_el = cx.create_element(doc, QualName::html("p"));
                let big_text = cx.create_text(doc, &chunk);
                cx.insert(big_el, big_text, None);
                cx.insert(host, big_el, None);
                let mut rec = DomUndoRecorder::new(
                    cx,
                    host,
                    (big_text, 0),
                    (big_text, 0),
                    CaretAffinity::Downstream,
                );
                rec.record_remove_node(cx, big_el);
                cx.remove(big_el);
                cx.record_dom_undo(
                    doc,
                    rec,
                    (host, 0),
                    (host, 0),
                    CaretAffinity::Downstream,
                    UndoEditKind::Replace,
                    false,
                );
            }
            let (undo_len, _, total_bytes) = cx.dom_undo_counts(doc);
            assert!(
                undo_len <= 2 && total_bytes <= MAX_DOM_UNDO_BYTES,
                "expected byte budget <= {MAX_DOM_UNDO_BYTES}, got undo_len={undo_len}, total_bytes={total_bytes}"
            );
        });

        // Script clobbers the host's contents completely: undo must abort cleanly
        // without panicking or mutating unrelated content.
        dom.mutate(|cx| {
            let doc = doc_r.get(cx.gc);
            let host = host_r.get(cx.gc);
            while let Some(c) = cx.first_child(host) {
                cx.remove(c);
            }
            let fresh = cx.create_text(doc, "clobbered");
            cx.insert(host, fresh, None);
            let mut rec =
                DomUndoRecorder::new(cx, host, (fresh, 9), (fresh, 9), CaretAffinity::Downstream);
            rec.record_replace_text(cx, fresh, 9, 0, "!");
            cx.replace_data(fresh, 9, 0, "!");
            cx.record_dom_undo(
                doc,
                rec,
                (fresh, 10),
                (fresh, 10),
                CaretAffinity::Downstream,
                UndoEditKind::Replace,
                false,
            );
            // Script replaces `fresh` data with a same-length string so the recorded
            // "!" slice at offset 9 no longer matches (testing the content precondition).
            cx.replace_data(fresh, 0, 10, "REWRITTEN?");
            let outcome = cx.apply_dom_undo(doc);
            // The invalidated step is dropped; `fresh` stays "REWRITTEN?" untouched.
            assert_eq!(cx.text_data(fresh).unwrap().borrow().to_str(), "REWRITTEN?");
            let _ = outcome;

            // `dom_composition_state` returns `None` once text is shrunk below `range_end`.
            cx.set_dom_composition(doc, host, fresh, None, 2, 8, Some((0, 6)), false);
            assert!(cx.dom_composition_state(doc).is_some());
            cx.replace_data(fresh, 4, 6, "");
            assert!(cx.dom_composition_state(doc).is_none());
        });
    }
}
