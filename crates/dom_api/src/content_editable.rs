//! Core DOM text and structural editing engine for `contenteditable="true"`
//! and `contenteditable="plaintext-only"` (Blink's `Editor`, `TypingCommand`,
//! `InsertParagraphSeparatorCommand`, `InsertLineBreakCommand`,
//! `DeleteSelectionCommand`, and `CompositeEditCommand::RebalanceWhitespaceAt`).
//!
//! All DOM mutations are centralized through primitive helpers
//! (`edit_replace_text`, `edit_insert_node`, `edit_remove_node`) so bounded DOM
//! undo/redo transaction recording can attach directly without rewriting the
//! editing commands.
//!
//! Every user edit enforces:
//! - Editing-host confinement (`cx.editing_host_of`): no mutation ever escapes
//!   the active editing host.
//! - `contenteditable="false"` atomicity: non-editable islands are never split
//!   or mutated internally; deletion removes them whole when struck or enclosed.
//! - Input Events Level 2 semantics: cancelable `beforeinput` with accurate
//!   `StaticRange` `getTargetRanges()` (and `ReadOnly` -> `Protected`
//!   `dataTransfer` for rich `insertFromPaste`), followed after DOM re-check by
//!   mutation, selection update, `input` (empty `getTargetRanges()`), and
//!   scroll-focus-into-view.

use std::cmp::Ordering;

use dom::names::{event, local};
use dom::{
    BoundaryPoint, DataTransferMode, DomString, DomUndoApplyOutcome, DomUndoRecorder, EventFlags,
    InputEventInfo, NameId, NodeKind, NodeRef, NodeRoot, QualName, Selection, TargetRef,
    TargetRoot, UndoEditKind,
};
use elise::{Gc, Persistent};
use gfx::{CaretAffinity, ScrollAlignment, ScrollIntoViewParams};
use icu_segmenter::GraphemeClusterSegmenter;

use crate::editing::EditCommand;
use crate::selection_modify::{ModifyDirection, ModifyGranularity};
use crate::typed::ScriptHost;
use crate::{ApiCx, dispatch};

const NBSP: char = '\u{00A0}';

type RootedPoint = (NodeRoot, u32);

// ---------------------------------------------------------------------------
// Centralized primitive DOM mutation choke points
// ---------------------------------------------------------------------------

fn edit_replace_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    text_node: NodeRef<'gc>,
    utf16_offset: u32,
    utf16_count: u32,
    replacement: &str,
) {
    rec.record_replace_text(cx, text_node, utf16_offset, utf16_count, replacement);
    let off = usize::try_from(utf16_offset).unwrap_or(usize::MAX);
    let cnt = usize::try_from(utf16_count).unwrap_or(usize::MAX);
    cx.replace_data(text_node, off, cnt, replacement);
}

fn edit_insert_node<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    parent: NodeRef<'gc>,
    node: NodeRef<'gc>,
    before: Option<NodeRef<'gc>>,
) {
    rec.record_insert_node(cx, parent, node, before);
    cx.insert(parent, node, before);
}

fn edit_remove_node<'gc>(cx: &ApiCx<'_, 'gc>, rec: &mut DomUndoRecorder<'gc>, node: NodeRef<'gc>) {
    rec.record_remove_node(cx, node);
    cx.remove(node);
}

// ---------------------------------------------------------------------------
// Public (`pub(crate)`) editing entry points
// ---------------------------------------------------------------------------

/// Handles deletion (`Backspace`/`Delete`, word and line variants) and
/// Undo/Redo commands on `keydown` when focus is inside a `contenteditable`
/// editing host.
pub(crate) fn handle_keydown<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    key: &str,
    modifiers: u16,
    mac: bool,
    preferred_x: &mut Option<(NodeRoot, f32)>,
) -> bool {
    let Some(command) = crate::editing::contenteditable_command_for(key, modifiers, mac) else {
        return false;
    };
    if matches!(command, EditCommand::Undo | EditCommand::Redo) {
        return handle_undo_redo(host, document, command == EditCommand::Undo, preferred_x);
    }

    struct DeletePlan {
        eh: NodeRoot,
        event_target: NodeRoot,
        del_start: (NodeRoot, u32),
        del_end: (NodeRoot, u32),
        sel_start: (NodeRoot, u32),
        sel_end: (NodeRoot, u32),
        input_type: &'static str,
    }

    enum KeyDecision {
        NotEditable,
        ConsumeNoOp,
        Delete(DeletePlan),
    }

    let decision = host.mutate(|cx| {
        let doc = document.get(cx.gc);
        let Some(eh) = active_editing_host_for_doc(cx, doc) else {
            return KeyDecision::NotEditable;
        };
        let selection = cx.document_selection(doc);
        let Some((sel_start, sel_end)) = ensure_selection_in_host(cx, eh, selection) else {
            return KeyDecision::ConsumeNoOp;
        };
        let collapsed = same_bp(sel_start, sel_end);
        let input_type = match command {
            EditCommand::DeleteBackward => "deleteContentBackward",
            EditCommand::DeleteForward => "deleteContentForward",
            EditCommand::DeleteWordBackward => {
                if collapsed {
                    "deleteWordBackward"
                } else {
                    "deleteContentBackward"
                }
            }
            EditCommand::DeleteWordForward => {
                if collapsed {
                    "deleteWordForward"
                } else {
                    "deleteContentForward"
                }
            }
            EditCommand::DeleteLineBackward => {
                if collapsed {
                    "deleteSoftLineBackward"
                } else {
                    "deleteContentBackward"
                }
            }
            EditCommand::DeleteLineForward => {
                if collapsed {
                    "deleteSoftLineForward"
                } else {
                    "deleteContentForward"
                }
            }
            _ => return KeyDecision::NotEditable,
        };
        let (del_start, del_end) = if !collapsed {
            (sel_start, sel_end)
        } else {
            match compute_collapsed_delete_range(cx, eh, selection, sel_start, command) {
                Some((s, e)) if !same_bp(s, e) => (s, e),
                _ => return KeyDecision::ConsumeNoOp,
            }
        };
        let event_target = associated_element_of(cx, del_start.0).unwrap_or(eh);
        KeyDecision::Delete(DeletePlan {
            eh: cx.root(eh),
            event_target: cx.root(event_target),
            del_start: root_bp(cx, del_start),
            del_end: root_bp(cx, del_end),
            sel_start: root_bp(cx, sel_start),
            sel_end: root_bp(cx, sel_end),
            input_type,
        })
    });

    let plan = match decision {
        KeyDecision::NotEditable => return false,
        KeyDecision::ConsumeNoOp => {
            *preferred_x = None;
            return true;
        }
        KeyDecision::Delete(plan) => plan,
    };

    *preferred_x = None;
    let input_type = plan.input_type;

    if !fire_beforeinput(
        host,
        &plan.event_target,
        input_type,
        None,
        None,
        Some((&plan.del_start, &plan.del_end)),
    ) {
        return true;
    }

    let post_target = host.mutate(|cx| {
        let doc = document.get(cx.gc);
        let eh = plan.eh.get(cx.gc);
        if !still_editable_host(cx, doc, eh) {
            return None;
        }
        let selection = cx.document_selection(doc);
        let (cur_start, cur_end) = current_selection_in_host(cx, eh, selection)?;
        let orig_sel_s = resolve_bp_in_host(cx, eh, &plan.sel_start);
        let orig_sel_e = resolve_bp_in_host(cx, eh, &plan.sel_end);
        let selection_unchanged = orig_sel_s.is_some_and(|s| same_bp(s, cur_start))
            && orig_sel_e.is_some_and(|e| same_bp(e, cur_end));

        let (del_start, del_end) = if !same_bp(cur_start, cur_end) {
            (cur_start, cur_end)
        } else if selection_unchanged
            && let (Some(s), Some(e)) = (
                resolve_bp_in_host(cx, eh, &plan.del_start),
                resolve_bp_in_host(cx, eh, &plan.del_end),
            )
            && !same_bp(s, e)
        {
            order_pair(cx, s, e)
        } else {
            compute_collapsed_delete_range(cx, eh, selection, cur_start, command)?
        };

        let was_collapsed = same_bp(cur_start, cur_end);
        let (before_anchor, before_focus, before_affinity) =
            selection_before(cx, selection, cur_start, cur_end);
        let mut rec = DomUndoRecorder::new(cx, eh, before_anchor, before_focus, before_affinity);
        let richly = cx.is_richly_editable(del_start.0) || cx.is_richly_editable(del_end.0);
        let (caret, changed) = delete_range(cx, &mut rec, doc, eh, del_start, del_end, richly);
        if !changed {
            return None;
        }
        set_collapsed_caret(cx, selection, caret, CaretAffinity::Downstream);
        let (undo_kind, coalesce) = match command {
            EditCommand::DeleteBackward => (UndoEditKind::DeleteBackward, was_collapsed),
            EditCommand::DeleteForward => (UndoEditKind::DeleteForward, was_collapsed),
            _ => (UndoEditKind::Replace, false),
        };
        cx.record_dom_undo(
            doc,
            rec,
            caret,
            caret,
            CaretAffinity::Downstream,
            undo_kind,
            coalesce,
        );
        let ev_target = associated_element_of(cx, caret.0)
            .filter(|&el| cx.is_inclusive_ancestor(eh, el))
            .unwrap_or(eh);
        Some(cx.root(ev_target))
    });

    if let Some(ev_target) = post_target {
        fire_input(host, &ev_target, input_type, None);
        reveal_selection_focus(host, document);
    }
    true
}

/// Handles printable text and Enter / Shift+Enter typing after a non-canceled
/// `keypress` when focus is inside a `contenteditable` editing host.
pub(crate) fn type_text<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    target: &NodeRoot,
    text: &str,
    modifiers: u16,
) -> bool {
    if text.is_empty() {
        return false;
    }
    let is_enter = text == "\r";
    let shift = modifiers & dom::modifiers::SHIFT != 0;

    struct TypePlan {
        eh: NodeRoot,
        event_target: NodeRoot,
        sel_start: (NodeRoot, u32),
        sel_end: (NodeRoot, u32),
        richly: bool,
    }

    let plan = host.mutate(|cx| {
        let doc = document.get(cx.gc);
        let _ = cx.with_layout(doc, |layout| layout.update_style(cx));
        let target_node = target.get(cx.gc);
        if cx.is_text_editable(target_node) {
            return None;
        }
        let eh = active_editing_host_for_node(cx, doc, target_node)
            .or_else(|| active_editing_host_for_doc(cx, doc))?;
        let selection = cx.document_selection(doc);
        let (sel_start, sel_end) = ensure_selection_in_host(cx, eh, selection)?;
        let richly = cx.is_richly_editable(sel_start.0)
            || (same_bp(sel_start, sel_end) && cx.is_richly_editable(eh));
        let event_target = associated_element_of(cx, sel_start.0).unwrap_or(eh);
        Some(TypePlan {
            eh: cx.root(eh),
            event_target: cx.root(event_target),
            sel_start: root_bp(cx, sel_start),
            sel_end: root_bp(cx, sel_end),
            richly,
        })
    });

    let Some(plan) = plan else {
        return false;
    };

    if is_enter {
        let input_type = if shift {
            "insertLineBreak"
        } else {
            "insertParagraph"
        };
        if !fire_beforeinput(
            host,
            &plan.event_target,
            input_type,
            None,
            None,
            Some((&plan.sel_start, &plan.sel_end)),
        ) {
            return true;
        }
        if !crate::editing::fire_text_input(host, &plan.event_target, "\n") {
            return true;
        }
        let post_target = host.mutate(|cx| {
            let doc = document.get(cx.gc);
            let eh = plan.eh.get(cx.gc);
            if !still_editable_host(cx, doc, eh) {
                return None;
            }
            let selection = cx.document_selection(doc);
            let (sel_start, sel_end) = ensure_selection_in_host(cx, eh, selection)?;
            let (before_anchor, before_focus, before_affinity) =
                selection_before(cx, selection, sel_start, sel_end);
            let mut rec =
                DomUndoRecorder::new(cx, eh, before_anchor, before_focus, before_affinity);
            let richly = cx.is_richly_editable(sel_start.0);
            let caret = if !same_bp(sel_start, sel_end) {
                delete_range(cx, &mut rec, doc, eh, sel_start, sel_end, richly).0
            } else {
                sel_start
            };
            let new_caret = if !richly {
                insert_plaintext_line_break(cx, &mut rec, doc, eh, caret)
            } else if shift {
                insert_rich_line_break(cx, &mut rec, doc, eh, caret)
            } else {
                insert_paragraph_separator(cx, &mut rec, doc, eh, caret)
            };
            set_collapsed_caret(cx, selection, new_caret, CaretAffinity::Downstream);
            cx.record_dom_undo(
                doc,
                rec,
                new_caret,
                new_caret,
                CaretAffinity::Downstream,
                UndoEditKind::Replace,
                false,
            );
            let ev_target = associated_element_of(cx, new_caret.0)
                .filter(|&el| cx.is_inclusive_ancestor(eh, el))
                .unwrap_or(eh);
            Some(cx.root(ev_target))
        });
        if let Some(ev_target) = post_target {
            fire_input(host, &ev_target, input_type, None);
            reveal_selection_focus(host, document);
        }
        return true;
    }

    // Printable character insertion (`insertText`).
    if !fire_beforeinput(
        host,
        &plan.event_target,
        "insertText",
        Some(text),
        None,
        Some((&plan.sel_start, &plan.sel_end)),
    ) {
        return true;
    }
    if !crate::editing::fire_text_input(host, &plan.event_target, text) {
        return true;
    }

    let post_target = host.mutate(|cx| {
        let doc = document.get(cx.gc);
        let eh = plan.eh.get(cx.gc);
        if !still_editable_host(cx, doc, eh) {
            return None;
        }
        let selection = cx.document_selection(doc);
        let (sel_start, sel_end) = ensure_selection_in_host(cx, eh, selection)?;
        let was_collapsed = same_bp(sel_start, sel_end);
        let (before_anchor, before_focus, before_affinity) =
            selection_before(cx, selection, sel_start, sel_end);
        let mut rec = DomUndoRecorder::new(cx, eh, before_anchor, before_focus, before_affinity);
        let richly = plan.richly && cx.is_richly_editable(sel_start.0);
        let caret = if !was_collapsed {
            delete_range(cx, &mut rec, doc, eh, sel_start, sel_end, richly).0
        } else {
            sel_start
        };
        let new_caret = insert_plain_text_run(cx, &mut rec, doc, eh, caret, text);
        set_collapsed_caret(cx, selection, new_caret, CaretAffinity::Downstream);
        let coalesce = was_collapsed && !text.chars().all(char::is_whitespace);
        cx.record_dom_undo(
            doc,
            rec,
            new_caret,
            new_caret,
            CaretAffinity::Downstream,
            UndoEditKind::Insert,
            coalesce,
        );
        let ev_target = associated_element_of(cx, new_caret.0)
            .filter(|&el| cx.is_inclusive_ancestor(eh, el))
            .unwrap_or(eh);
        Some(cx.root(ev_target))
    });

    if let Some(ev_target) = post_target {
        fire_input(host, &ev_target, "insertText", Some(text));
        reveal_selection_focus(host, document);
    }
    true
}

/// Handles a non-canceled trusted `Cut` shortcut when `target` is inside a
/// `contenteditable` editing host (invoked from `editing::handle_cut`).
pub(crate) fn handle_cut<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    preferred_x: &mut Option<(NodeRoot, f32)>,
) -> Option<String> {
    finalize_composition(host, target);
    struct CutPlan {
        doc: NodeRoot,
        eh: NodeRoot,
        event_target: NodeRoot,
        sel_start: (NodeRoot, u32),
        sel_end: (NodeRoot, u32),
        selected_text: String,
    }

    let plan = host.mutate(|cx| {
        let node = target.get(cx.gc);
        let doc = cx.document_of(node);
        let selection = cx.document_selection(doc);
        let (sel_start, sel_end) = cx.selection_composed_endpoints(selection)?;
        if same_bp(sel_start, sel_end) {
            return None;
        }
        let eh = cx.editing_host_of(sel_start.0)?;
        if !cx.is_inclusive_ancestor(eh, sel_end.0) || !still_editable_host(cx, doc, eh) {
            return None;
        }
        let selected_text = crate::selection::selected_text_for_copy(cx, doc)?;
        if selected_text.is_empty() && visually_empty_range(cx, sel_start, sel_end) {
            return None;
        }
        let event_target = associated_element_of(cx, sel_start.0).unwrap_or(eh);
        Some(CutPlan {
            doc: cx.root(doc),
            eh: cx.root(eh),
            event_target: cx.root(event_target),
            sel_start: root_bp(cx, sel_start),
            sel_end: root_bp(cx, sel_end),
            selected_text,
        })
    })?;

    if !fire_beforeinput(
        host,
        &plan.event_target,
        "deleteByCut",
        None,
        None,
        Some((&plan.sel_start, &plan.sel_end)),
    ) {
        return None;
    }

    let result = host.mutate(|cx| {
        let doc = plan.doc.get(cx.gc);
        let eh = plan.eh.get(cx.gc);
        if !still_editable_host(cx, doc, eh) {
            return None;
        }
        let selection = cx.document_selection(doc);
        let (cur_start, cur_end) = current_selection_in_host(cx, eh, selection)?;
        if same_bp(cur_start, cur_end) {
            return None;
        }
        let (before_anchor, before_focus, before_affinity) =
            selection_before(cx, selection, cur_start, cur_end);
        let mut rec = DomUndoRecorder::new(cx, eh, before_anchor, before_focus, before_affinity);
        let text = crate::selection::selected_text_for_copy(cx, doc)
            .unwrap_or_else(|| plan.selected_text.clone());
        let richly = cx.is_richly_editable(cur_start.0) || cx.is_richly_editable(cur_end.0);
        let (caret, changed) = delete_range(cx, &mut rec, doc, eh, cur_start, cur_end, richly);
        if !changed {
            return None;
        }
        set_collapsed_caret(cx, selection, caret, CaretAffinity::Downstream);
        cx.record_dom_undo(
            doc,
            rec,
            caret,
            caret,
            CaretAffinity::Downstream,
            UndoEditKind::Replace,
            false,
        );
        let ev_target = associated_element_of(cx, caret.0)
            .filter(|&el| cx.is_inclusive_ancestor(eh, el))
            .unwrap_or(eh);
        Some((cx.root(ev_target), text))
    })?;

    *preferred_x = None;
    fire_input(host, &result.0, "deleteByCut", None);
    reveal_selection_focus(host, &plan.doc);
    Some(result.1)
}

/// Handles plain-text clipboard delivery for a non-canceled trusted `Paste`
/// shortcut when `target` is inside a `contenteditable` editing host (invoked
/// from `editing::handle_paste`).
pub(crate) fn handle_paste<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    raw: &str,
    preferred_x: &mut Option<(NodeRoot, f32)>,
) {
    finalize_composition(host, target);
    if raw.is_empty() {
        return;
    }
    let normalized = normalize_newlines(raw);
    if normalized.is_empty() {
        return;
    }

    struct PastePlan {
        doc: NodeRoot,
        eh: NodeRoot,
        event_target: NodeRoot,
        sel_start: (NodeRoot, u32),
        sel_end: (NodeRoot, u32),
        richly: bool,
    }

    let plan = host.mutate(|cx| {
        let node = target.get(cx.gc);
        let doc = cx.document_of(node);
        let _ = cx.with_layout(doc, |layout| layout.update_style(cx));
        let eh = active_editing_host_for_node(cx, doc, node)
            .or_else(|| active_editing_host_for_doc(cx, doc))?;
        let selection = cx.document_selection(doc);
        let (sel_start, sel_end) = ensure_selection_in_host(cx, eh, selection)?;
        let richly = cx.is_richly_editable(sel_start.0);
        let event_target = associated_element_of(cx, sel_start.0).unwrap_or(eh);
        Some(PastePlan {
            doc: cx.root(doc),
            eh: cx.root(eh),
            event_target: cx.root(event_target),
            sel_start: root_bp(cx, sel_start),
            sel_end: root_bp(cx, sel_end),
            richly,
        })
    });
    let Some(plan) = plan else {
        return;
    };

    // Per Input Events Level 2 and Blink (`IsRichlyEditablePosition`):
    // - `contenteditable="true"` carries `data = null` and a ReadOnly
    //   `DataTransfer` seeded with `text/plain` on `beforeinput` (flipped to
    //   `Protected` immediately after dispatch).
    // - `contenteditable="plaintext-only"` carries `data = normalized` and
    //   `dataTransfer = null`.
    let before_data = (!plan.richly).then_some(normalized.as_str());
    let before_dt = plan.richly.then_some(normalized.as_str());
    if !fire_beforeinput(
        host,
        &plan.event_target,
        "insertFromPaste",
        before_data,
        before_dt,
        Some((&plan.sel_start, &plan.sel_end)),
    ) {
        return;
    }

    let post = host.mutate(|cx| {
        let doc = plan.doc.get(cx.gc);
        let eh = plan.eh.get(cx.gc);
        if !still_editable_host(cx, doc, eh) {
            return None;
        }
        let selection = cx.document_selection(doc);
        let (sel_start, sel_end) = ensure_selection_in_host(cx, eh, selection)?;
        let (before_anchor, before_focus, before_affinity) =
            selection_before(cx, selection, sel_start, sel_end);
        let mut rec = DomUndoRecorder::new(cx, eh, before_anchor, before_focus, before_affinity);
        let richly = cx.is_richly_editable(sel_start.0);
        let mut caret = if !same_bp(sel_start, sel_end) {
            delete_range(cx, &mut rec, doc, eh, sel_start, sel_end, richly).0
        } else {
            sel_start
        };
        let lines: Vec<&str> = normalized.split('\n').collect();
        for (i, line) in lines.iter().enumerate() {
            if i > 0 {
                caret = if richly {
                    insert_paragraph_separator(cx, &mut rec, doc, eh, caret)
                } else {
                    insert_plaintext_line_break(cx, &mut rec, doc, eh, caret)
                };
            }
            if !line.is_empty() {
                caret = insert_plain_text_run(cx, &mut rec, doc, eh, caret, line);
            }
        }
        set_collapsed_caret(cx, selection, caret, CaretAffinity::Downstream);
        cx.record_dom_undo(
            doc,
            rec,
            caret,
            caret,
            CaretAffinity::Downstream,
            UndoEditKind::Replace,
            false,
        );
        let ev_target = associated_element_of(cx, caret.0)
            .filter(|&el| cx.is_inclusive_ancestor(eh, el))
            .unwrap_or(eh);
        Some((cx.root(ev_target), richly))
    });

    if let Some((ev_target, richly)) = post {
        *preferred_x = None;
        let input_data = (!richly).then_some(normalized.as_str());
        fire_input(host, &ev_target, "insertFromPaste", input_data);
        reveal_selection_focus(host, &plan.doc);
    }
}

// ---------------------------------------------------------------------------
// Bounded DOM Undo / Redo (`historyUndo` / `historyRedo`)
// ---------------------------------------------------------------------------

fn handle_undo_redo<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    is_undo: bool,
    preferred_x: &mut Option<(NodeRoot, f32)>,
) -> bool {
    let target_eh = host.read(|cx| {
        let doc = document.get(cx.gc);
        let _active_eh = active_editing_host_for_doc(cx, doc)?;
        let step_eh = if is_undo {
            cx.peek_dom_undo_host(doc)
        } else {
            cx.peek_dom_redo_host(doc)
        };
        Some(step_eh.map(|eh| cx.root(eh)))
    });
    let Some(step_eh_opt) = target_eh else {
        return false;
    };
    let Some(event_target) = step_eh_opt else {
        *preferred_x = None;
        return true;
    };

    let input_type = if is_undo {
        "historyUndo"
    } else {
        "historyRedo"
    };
    *preferred_x = None;
    if !fire_beforeinput(host, &event_target, input_type, None, None, None) {
        return true;
    }

    let post_target = host.mutate(|cx| {
        let doc = document.get(cx.gc);
        if cx.window_of(doc).is_none() || cx.is_discarded(doc) {
            return None;
        }
        let outcome = if is_undo {
            cx.apply_dom_undo(doc)
        } else {
            cx.apply_dom_redo(doc)
        };
        match outcome {
            DomUndoApplyOutcome::Applied {
                editing_host,
                anchor,
                focus,
                affinity,
            } => {
                let selection = cx.document_selection(doc);
                restore_selection(cx, selection, anchor, focus, affinity);
                let ev_target = associated_element_of(cx, focus.0)
                    .filter(|&el| cx.is_inclusive_ancestor(editing_host, el))
                    .unwrap_or(editing_host);
                Some(cx.root(ev_target))
            }
            DomUndoApplyOutcome::Empty => None,
        }
    });

    if let Some(ev_target) = post_target {
        fire_input(host, &ev_target, input_type, None);
        reveal_selection_focus(host, document);
    }
    true
}

// ---------------------------------------------------------------------------
// System IME composition for `contenteditable` (Blink's `InputMethodController`)
// ---------------------------------------------------------------------------

/// Finalizes any active `contenteditable` IME composition in `element`'s
/// document (called on blur, cut, or paste).
pub(crate) fn finalize_composition<H: ScriptHost>(host: &mut H, element: &NodeRoot) {
    let doc = host.read(|cx| cx.root(cx.document_of(element.get(cx.gc))));
    finalize_document_composition(host, &doc);
}

/// Finalizes any active `contenteditable` IME composition in `document` in
/// place (keeping preedit text as committed text, recording a single undo
/// step, and dispatching `compositionend`).
pub(crate) fn finalize_document_composition<H: ScriptHost>(host: &mut H, document: &NodeRoot) {
    let finalized = host.mutate(|cx| {
        let doc = document.get(cx.gc);
        let (comp, pending_undo) = cx.take_dom_composition(doc)?;
        let off = usize::try_from(comp.range_start).unwrap_or(usize::MAX);
        let cnt =
            usize::try_from(comp.range_end.saturating_sub(comp.range_start)).unwrap_or(usize::MAX);
        let committed = cx
            .text_data(comp.text_node)
            .map(|t| t.borrow().utf16_substring(off, cnt))
            .unwrap_or_default();
        // Temporarily strip transient preedit so we can re-apply it through
        // `DomUndoRecorder`, coalescing any pre-composition deletion and the
        // finalized text into one undo step.
        if cnt > 0 {
            cx.replace_data(comp.text_node, off, cnt, "");
        }
        let mut rec = pending_undo
            .and_then(|step| DomUndoRecorder::from_step(cx, step))
            .unwrap_or_else(|| {
                DomUndoRecorder::new(
                    cx,
                    comp.editing_host,
                    (comp.text_node, comp.range_start),
                    (comp.text_node, comp.range_start),
                    CaretAffinity::Downstream,
                )
            });
        if !committed.is_empty() {
            edit_replace_text(
                cx,
                &mut rec,
                comp.text_node,
                comp.range_start,
                0,
                &committed,
            );
        }
        let end_off = comp
            .range_start
            .saturating_add(utf16_len(&committed))
            .min(cx.node_length(comp.text_node));
        let end_pt = (comp.text_node, end_off);
        cx.record_dom_undo(
            doc,
            rec,
            end_pt,
            end_pt,
            CaretAffinity::Downstream,
            UndoEditKind::Replace,
            false,
        );
        let ev_target = associated_element_of(cx, comp.text_node)
            .filter(|&el| cx.is_inclusive_ancestor(comp.editing_host, el))
            .unwrap_or(comp.editing_host);
        Some((cx.root(ev_target), committed))
    });
    if let Some((ev_target, committed)) = finalized {
        let _ = crate::editing::fire_composition_event(
            host,
            &ev_target,
            event::COMPOSITIONEND,
            &committed,
        );
    }
}

/// Handles an OS IME preedit update (`InputEvent::ImePreedit`) inside a
/// `contenteditable` editing host.
pub(crate) fn handle_ime_preedit<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    text: &str,
    cursor: Option<(u32, u32)>,
    preferred_x: &mut Option<(NodeRoot, f32)>,
) {
    struct PreeditPlan {
        doc: NodeRoot,
        eh: NodeRoot,
        event_target: NodeRoot,
        was_composing: bool,
        selected_data: String,
        replace_range: (RootedPoint, RootedPoint),
    }

    // If an active composition exists on a different editing host in this
    // document, finalize it cleanly before starting a new one.
    let finalize_doc = host.read(|cx| {
        let node = target.get(cx.gc);
        let doc = cx.document_of(node);
        let comp = cx.dom_composition_state(doc)?;
        let eh = active_editing_host_for_node(cx, doc, node)
            .or_else(|| active_editing_host_for_doc(cx, doc));
        let different = eh.is_none_or(|cur| !Gc::ptr_eq(cur, comp.editing_host));
        different.then(|| cx.root(doc))
    });
    if let Some(doc) = finalize_doc {
        finalize_document_composition(host, &doc);
    }

    let plan = host.mutate(|cx| {
        let node = target.get(cx.gc);
        let doc = cx.document_of(node);
        let _ = cx.with_layout(doc, |layout| layout.update_style(cx));
        let eh = active_editing_host_for_node(cx, doc, node)
            .or_else(|| active_editing_host_for_doc(cx, doc))?;
        if let Some(comp) = cx.dom_composition_state(doc) {
            let ev_target = associated_element_of(cx, comp.text_node)
                .filter(|&el| cx.is_inclusive_ancestor(eh, el))
                .unwrap_or(eh);
            return Some(PreeditPlan {
                doc: cx.root(doc),
                eh: cx.root(eh),
                event_target: cx.root(ev_target),
                was_composing: true,
                selected_data: String::new(),
                replace_range: (
                    root_bp(cx, (comp.text_node, comp.range_start)),
                    root_bp(cx, (comp.text_node, comp.range_end)),
                ),
            });
        }
        // Clear any stale invalid composition object left behind by script DOM
        // mutations before starting fresh.
        cx.clear_dom_composition(doc);
        let selection = cx.document_selection(doc);
        let (sel_start, sel_end) = ensure_selection_in_host(cx, eh, selection)?;
        let selected_data = if !same_bp(sel_start, sel_end) {
            crate::selection::selected_text_for_copy(cx, doc).unwrap_or_default()
        } else {
            String::new()
        };
        let ev_target = associated_element_of(cx, sel_start.0).unwrap_or(eh);
        Some(PreeditPlan {
            doc: cx.root(doc),
            eh: cx.root(eh),
            event_target: cx.root(ev_target),
            was_composing: false,
            selected_data,
            replace_range: (root_bp(cx, sel_start), root_bp(cx, sel_end)),
        })
    });
    let Some(plan) = plan else {
        return;
    };
    *preferred_x = None;

    // Empty preedit cancels an active composition.
    if text.is_empty() {
        if !plan.was_composing {
            return;
        }
        let _ = fire_beforeinput_with_flags(
            host,
            &plan.event_target,
            "insertCompositionText",
            Some(""),
            None,
            Some((&plan.replace_range.0, &plan.replace_range.1)),
            true,
            false,
        );
        let canceled_target = host.mutate(|cx| {
            let doc = plan.doc.get(cx.gc);
            let eh = plan.eh.get(cx.gc);
            let (comp, pending_undo) = cx.take_dom_composition(doc)?;
            if !still_editable_host(cx, doc, eh) {
                return None;
            }
            let off = usize::try_from(comp.range_start).unwrap_or(usize::MAX);
            let cnt = usize::try_from(comp.range_end.saturating_sub(comp.range_start))
                .unwrap_or(usize::MAX);
            if cnt > 0 {
                cx.replace_data(comp.text_node, off, cnt, "");
            }
            let selection = cx.document_selection(doc);
            let final_caret = if comp.had_selection_delete {
                let mut rec = pending_undo
                    .and_then(|s| DomUndoRecorder::from_step(cx, s))
                    .unwrap_or_else(|| {
                        DomUndoRecorder::new(
                            cx,
                            eh,
                            (comp.text_node, comp.range_start),
                            (comp.text_node, comp.range_start),
                            CaretAffinity::Downstream,
                        )
                    });
                let mut caret = (comp.text_node, comp.range_start);
                if cx.node_length(comp.text_node) == 0
                    && let Some(parent) = cx.parent(comp.text_node)
                {
                    let idx = child_index(cx, comp.text_node);
                    edit_remove_node(cx, &mut rec, comp.text_node);
                    caret = (parent, idx);
                }
                let block = enclosing_block_in(cx, doc, eh, caret.0);
                caret = post_delete_cleanup(cx, &mut rec, doc, eh, block, caret, false);
                set_collapsed_caret(cx, selection, caret, CaretAffinity::Downstream);
                cx.record_dom_undo(
                    doc,
                    rec,
                    caret,
                    caret,
                    CaretAffinity::Downstream,
                    UndoEditKind::Replace,
                    false,
                );
                caret
            } else if let Some(pending) = pending_undo
                && let Some((_, anchor, focus, affinity)) =
                    cx.revert_dom_undo_step_in_place(doc, pending)
            {
                restore_selection(cx, selection, anchor, focus, affinity);
                focus
            } else {
                let caret = (
                    comp.text_node,
                    comp.range_start.min(cx.node_length(comp.text_node)),
                );
                set_collapsed_caret(cx, selection, caret, CaretAffinity::Downstream);
                caret
            };
            let ev_target = associated_element_of(cx, final_caret.0)
                .filter(|&el| cx.is_inclusive_ancestor(eh, el))
                .unwrap_or(eh);
            Some(cx.root(ev_target))
        });
        if let Some(ev_target) = canceled_target {
            fire_input_with_flags(host, &ev_target, "insertCompositionText", Some(""), true);
            let _ =
                crate::editing::fire_composition_event(host, &ev_target, event::COMPOSITIONEND, "");
            reveal_selection_focus(host, &plan.doc);
        }
        return;
    }

    let normalized = normalize_newlines(text);
    let cursor_u16 =
        cursor.map(|c| crate::editing::utf8_cursor_to_utf16(text, &normalized, true, c));
    let mut replace_range = plan.replace_range;

    if !plan.was_composing {
        let _ = crate::editing::fire_composition_event(
            host,
            &plan.event_target,
            event::COMPOSITIONSTART,
            &plan.selected_data,
        );
        // Re-read selection in case a `compositionstart` listener moved it.
        let refreshed = host.mutate(|cx| {
            let doc = plan.doc.get(cx.gc);
            let eh = plan.eh.get(cx.gc);
            if !still_editable_host(cx, doc, eh) {
                return None;
            }
            let selection = cx.document_selection(doc);
            let (s, e) = ensure_selection_in_host(cx, eh, selection)?;
            Some((root_bp(cx, s), root_bp(cx, e)))
        });
        let Some(r) = refreshed else {
            return;
        };
        replace_range = r;
    }

    let _ = fire_beforeinput_with_flags(
        host,
        &plan.event_target,
        "insertCompositionText",
        Some(&normalized),
        None,
        Some((&replace_range.0, &replace_range.1)),
        true,
        false,
    );

    let updated_target = host.mutate(|cx| {
        let doc = plan.doc.get(cx.gc);
        let eh = plan.eh.get(cx.gc);
        if !still_editable_host(cx, doc, eh) {
            cx.clear_dom_composition(doc);
            return None;
        }
        let selection = cx.document_selection(doc);
        let preedit_u16 = utf16_len(&normalized);
        let clamped_cursor = cursor_u16.map(|(a, b)| {
            let a = a.min(preedit_u16);
            let b = b.min(preedit_u16);
            if a <= b { (a, b) } else { (b, a) }
        });

        let (text_node, range_start, new_end) = if let Some(comp) = cx.dom_composition_state(doc)
            && Gc::ptr_eq(comp.editing_host, eh)
        {
            let off = usize::try_from(comp.range_start).unwrap_or(usize::MAX);
            let cnt = usize::try_from(comp.range_end.saturating_sub(comp.range_start))
                .unwrap_or(usize::MAX);
            cx.replace_data(comp.text_node, off, cnt, &normalized);
            let new_end = comp.range_start.saturating_add(preedit_u16);
            cx.update_dom_composition_range(doc, comp.range_start, new_end, clamped_cursor);
            (comp.text_node, comp.range_start, new_end)
        } else {
            cx.clear_dom_composition(doc);
            let (sel_start, sel_end) = ensure_selection_in_host(cx, eh, selection)?;
            let had_sel_delete = !same_bp(sel_start, sel_end);
            let (before_anchor, before_focus, before_affinity) =
                selection_before(cx, selection, sel_start, sel_end);
            let mut rec =
                DomUndoRecorder::new(cx, eh, before_anchor, before_focus, before_affinity);
            let richly = cx.is_richly_editable(sel_start.0) || cx.is_richly_editable(eh);
            let caret = if had_sel_delete {
                delete_range(cx, &mut rec, doc, eh, sel_start, sel_end, richly).0
            } else {
                sel_start
            };
            let (text_node, range_start) =
                prepare_composition_text_node(cx, &mut rec, doc, eh, caret)?;
            let pending_undo = (!rec.is_empty()).then(|| {
                rec.into_step(
                    cx,
                    (text_node, range_start),
                    (text_node, range_start),
                    CaretAffinity::Downstream,
                    UndoEditKind::Replace,
                    false,
                )
            });
            let off = usize::try_from(range_start).unwrap_or(usize::MAX);
            cx.replace_data(text_node, off, 0, &normalized);
            let new_end = range_start.saturating_add(preedit_u16);
            cx.set_dom_composition(
                doc,
                eh,
                text_node,
                pending_undo,
                range_start,
                new_end,
                clamped_cursor,
                had_sel_delete,
            );
            (text_node, range_start, new_end)
        };

        let caret_at = clamped_cursor
            .map_or(new_end, |(_, c_end)| range_start.saturating_add(c_end))
            .min(cx.node_length(text_node));
        set_collapsed_caret(
            cx,
            selection,
            (text_node, caret_at),
            CaretAffinity::Downstream,
        );
        let ev_target = associated_element_of(cx, text_node)
            .filter(|&el| cx.is_inclusive_ancestor(eh, el))
            .unwrap_or(eh);
        Some(cx.root(ev_target))
    });

    if let Some(ev_target) = updated_target {
        let _ = crate::editing::fire_composition_event(
            host,
            &ev_target,
            event::COMPOSITIONUPDATE,
            &normalized,
        );
        fire_input_with_flags(
            host,
            &ev_target,
            "insertCompositionText",
            Some(&normalized),
            true,
        );
        reveal_selection_focus(host, &plan.doc);
    }
}

/// Handles an OS IME commit (`InputEvent::ImeCommit`) inside a `contenteditable`
/// editing host, collapsing the entire composition into one DOM undo step.
pub(crate) fn handle_ime_commit<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    text: &str,
    preferred_x: &mut Option<(NodeRoot, f32)>,
) {
    let normalized = normalize_newlines(text);

    struct CommitPlan {
        doc: NodeRoot,
        eh: NodeRoot,
        event_target: NodeRoot,
        active_range: Option<(RootedPoint, RootedPoint)>,
    }

    let plan = host.mutate(|cx| {
        let node = target.get(cx.gc);
        let doc = cx.document_of(node);
        let _ = cx.with_layout(doc, |layout| layout.update_style(cx));
        let eh = active_editing_host_for_node(cx, doc, node)
            .or_else(|| active_editing_host_for_doc(cx, doc))?;
        if let Some(comp) = cx.dom_composition_state(doc)
            && Gc::ptr_eq(comp.editing_host, eh)
        {
            let ev_target = associated_element_of(cx, comp.text_node)
                .filter(|&el| cx.is_inclusive_ancestor(eh, el))
                .unwrap_or(eh);
            Some(CommitPlan {
                doc: cx.root(doc),
                eh: cx.root(eh),
                event_target: cx.root(ev_target),
                active_range: Some((
                    root_bp(cx, (comp.text_node, comp.range_start)),
                    root_bp(cx, (comp.text_node, comp.range_end)),
                )),
            })
        } else {
            cx.clear_dom_composition(doc);
            Some(CommitPlan {
                doc: cx.root(doc),
                eh: cx.root(eh),
                event_target: cx.root(eh),
                active_range: None,
            })
        }
    });
    let Some(plan) = plan else {
        return;
    };
    *preferred_x = None;

    // Direct IME commit without a preceding preedit delegates to `type_text`
    // (`insertText`), matching text controls.
    let Some((r_start, r_end)) = plan.active_range else {
        if !normalized.is_empty() {
            if !normalized.contains('\n') {
                let _ = type_text(host, &plan.doc, target, &normalized, 0);
            } else {
                for (i, line) in normalized.split('\n').enumerate() {
                    if i > 0 {
                        let _ = type_text(host, &plan.doc, target, "\r", 0);
                    }
                    if !line.is_empty() {
                        let _ = type_text(host, &plan.doc, target, line, 0);
                    }
                }
            }
        }
        return;
    };

    let _ = fire_beforeinput_with_flags(
        host,
        &plan.event_target,
        "insertCompositionText",
        Some(&normalized),
        None,
        Some((&r_start, &r_end)),
        true,
        false,
    );

    let post_target = host.mutate(|cx| {
        let doc = plan.doc.get(cx.gc);
        let eh = plan.eh.get(cx.gc);
        let (comp, pending_undo) = cx.take_dom_composition(doc)?;
        if !still_editable_host(cx, doc, eh) {
            return None;
        }
        let off = usize::try_from(comp.range_start).unwrap_or(usize::MAX);
        let cnt =
            usize::try_from(comp.range_end.saturating_sub(comp.range_start)).unwrap_or(usize::MAX);
        if cnt > 0 {
            cx.replace_data(comp.text_node, off, cnt, "");
        }
        let mut rec = pending_undo
            .and_then(|s| DomUndoRecorder::from_step(cx, s))
            .unwrap_or_else(|| {
                DomUndoRecorder::new(
                    cx,
                    eh,
                    (comp.text_node, comp.range_start),
                    (comp.text_node, comp.range_start),
                    CaretAffinity::Downstream,
                )
            });
        let selection = cx.document_selection(doc);
        let richly = cx.is_richly_editable(comp.text_node);
        let mut caret = (
            comp.text_node,
            comp.range_start.min(cx.node_length(comp.text_node)),
        );
        if normalized.is_empty() {
            if cx.node_length(comp.text_node) == 0
                && let Some(parent) = cx.parent(comp.text_node)
            {
                let idx = child_index(cx, comp.text_node);
                edit_remove_node(cx, &mut rec, comp.text_node);
                caret = (parent, idx);
            }
            let block = enclosing_block_in(cx, doc, eh, caret.0);
            caret = post_delete_cleanup(cx, &mut rec, doc, eh, block, caret, false);
        } else {
            let lines: Vec<&str> = normalized.split('\n').collect();
            for (i, line) in lines.iter().enumerate() {
                if i > 0 {
                    caret = if richly {
                        insert_paragraph_separator(cx, &mut rec, doc, eh, caret)
                    } else {
                        insert_plaintext_line_break(cx, &mut rec, doc, eh, caret)
                    };
                }
                if !line.is_empty() {
                    caret = insert_plain_text_run(cx, &mut rec, doc, eh, caret, line);
                }
            }
        }
        set_collapsed_caret(cx, selection, caret, CaretAffinity::Downstream);
        cx.record_dom_undo(
            doc,
            rec,
            caret,
            caret,
            CaretAffinity::Downstream,
            UndoEditKind::Replace,
            false,
        );
        let ev_target = associated_element_of(cx, caret.0)
            .filter(|&el| cx.is_inclusive_ancestor(eh, el))
            .unwrap_or(eh);
        Some(cx.root(ev_target))
    });

    if let Some(ev_target) = post_target {
        fire_input_with_flags(
            host,
            &ev_target,
            "insertCompositionText",
            Some(&normalized),
            false,
        );
        let _ = crate::editing::fire_composition_event(
            host,
            &ev_target,
            event::COMPOSITIONEND,
            &normalized,
        );
        reveal_selection_focus(host, &plan.doc);
    }
}

/// Resolves or creates an editable `#text` node at `caret` for an active IME
/// preedit span, removing any trailing placeholder `<br>` at the insertion
/// point (all permanent DOM setup is recorded in `rec`).
fn prepare_composition_text_node<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    doc: NodeRef<'gc>,
    eh: NodeRef<'gc>,
    caret: BoundaryPoint<'gc>,
) -> Option<(NodeRef<'gc>, u32)> {
    if atomic_non_editable_ancestor(cx, eh, caret.0).is_some() {
        return None;
    }
    let pos = normalize_insertion_point(cx, doc, eh, caret);
    let block = enclosing_block_in(cx, doc, eh, pos.0);
    let pos = remove_redundant_placeholder_br_at_insert(cx, rec, block, pos);
    if cx.kind(pos.0) == NodeKind::Text && cx.is_editable(pos.0) {
        return Some((pos.0, pos.1.min(cx.node_length(pos.0))));
    }
    if cx.kind(pos.0) == NodeKind::Element
        && cx.is_editable(pos.0)
        && !cx.editing_ignores_content(pos.0)
        && !is_br(cx, pos.0)
    {
        let parent = pos.0;
        let idx = pos.1;
        let after = child_at(cx, parent, idx);
        let before = idx.checked_sub(1).and_then(|i| child_at(cx, parent, i));
        if let Some(prev) = before
            && cx.kind(prev) == NodeKind::Text
            && cx.is_editable(prev)
        {
            return Some((prev, cx.node_length(prev)));
        }
        if let Some(next) = after
            && cx.kind(next) == NodeKind::Text
            && cx.is_editable(next)
        {
            return Some((next, 0));
        }
        let new_text = cx.create_text(doc, "");
        edit_insert_node(cx, rec, parent, new_text, after);
        return Some((new_text, 0));
    }
    let parent = cx
        .parent(pos.0)
        .filter(|&p| cx.is_inclusive_ancestor(eh, p))?;
    let after = if pos.1 == 0 {
        Some(pos.0)
    } else {
        cx.next_sibling(pos.0)
    };
    let new_text = cx.create_text(doc, "");
    edit_insert_node(cx, rec, parent, new_text, after);
    Some((new_text, 0))
}

// ---------------------------------------------------------------------------
// InputEvent Level 2 dispatch helpers
// ---------------------------------------------------------------------------

fn fire_beforeinput<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    input_type: &str,
    data: Option<&str>,
    data_transfer_plain: Option<&str>,
    target_range: Option<(&RootedPoint, &RootedPoint)>,
) -> bool {
    fire_beforeinput_with_flags(
        host,
        target,
        input_type,
        data,
        data_transfer_plain,
        target_range,
        false,
        true,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "dispatches an InputEvent Level 2 beforeinput event with data, DataTransfer, targetRange, isComposing, and cancelable flags"
)]
fn fire_beforeinput_with_flags<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    input_type: &str,
    data: Option<&str>,
    data_transfer_plain: Option<&str>,
    target_range: Option<(&RootedPoint, &RootedPoint)>,
    is_composing: bool,
    cancelable: bool,
) -> bool {
    let info = InputEventInfo {
        detail: 0,
        data: data.map(DomString::new),
        input_type: DomString::new(input_type),
        is_composing,
    };
    let (event, dt_root) = host.mutate(|cx| {
        let node = target.get(cx.gc);
        let window = cx.target_window(TargetRef::Node(node));
        let dt = data_transfer_plain.map(|plain| {
            let dt = cx.create_data_transfer(DataTransferMode::ReadOnly, "uninitialized");
            cx.data_transfer_seed(dt, "text/plain", plain);
            dt
        });
        let ranges: Vec<Gc<'_, dom::Range>> = target_range
            .map(|(s, e)| {
                let s_node = s.0.get(cx.gc);
                let e_node = e.0.get(cx.gc);
                let s_off = s.1.min(cx.node_length(s_node));
                let e_off = e.1.min(cx.node_length(e_node));
                vec![cx.create_static_range((s_node, s_off), (e_node, e_off))]
            })
            .unwrap_or_default();
        let ev = cx.create_event(
            event::BEFOREINPUT,
            EventFlags {
                bubbles: true,
                cancelable,
                composed: true,
                trusted: true,
            },
            window.map(|w| cx.window_context(w)),
        );
        cx.set_input_event_data_with_extras(ev, window, &info, dt, &ranges);
        (
            Persistent::new(cx.gc, ev),
            dt.map(|d| Persistent::new(cx.gc, d)),
        )
    });
    let not_canceled = dispatch(host, &TargetRoot::Node(target.clone()), &event);
    if let Some(dt_root) = dt_root {
        host.mutate(|cx| {
            cx.data_transfer_set_mode(dt_root.get(cx.gc), DataTransferMode::Protected)
        });
    }
    not_canceled
}

fn fire_input<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    input_type: &str,
    data: Option<&str>,
) {
    fire_input_with_flags(host, target, input_type, data, false);
}

fn fire_input_with_flags<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    input_type: &str,
    data: Option<&str>,
    is_composing: bool,
) {
    let info = InputEventInfo {
        detail: 0,
        data: data.map(DomString::new),
        input_type: DomString::new(input_type),
        is_composing,
    };
    let event = host.mutate(|cx| {
        let node = target.get(cx.gc);
        let window = cx.target_window(TargetRef::Node(node));
        let ev = cx.create_event(
            event::INPUT,
            EventFlags {
                bubbles: true,
                cancelable: false,
                composed: true,
                trusted: true,
            },
            window.map(|w| cx.window_context(w)),
        );
        cx.set_input_event_data_with_extras(ev, window, &info, None, &[]);
        Persistent::new(cx.gc, ev)
    });
    let _ = dispatch(host, &TargetRoot::Node(target.clone()), &event);
}

fn reveal_selection_focus<H: ScriptHost>(host: &mut H, document: &NodeRoot) {
    host.mutate(|cx| {
        let doc = document.get(cx.gc);
        if cx.window_of(doc).is_none() || cx.is_discarded(doc) {
            return;
        }
        let params = ScrollIntoViewParams {
            block: ScrollAlignment::Nearest,
            inline: ScrollAlignment::Nearest,
            nearest_only: false,
            behavior: gfx::ScrollBehaviorOption::Instant,
        };
        let _ = cx.with_layout(doc, |layout| {
            layout.update_style_and_layout_for_selected(cx);
            layout.scroll_selection_focus_into_view(cx, doc, params)
        });
    });
}

// ---------------------------------------------------------------------------
// Editing host, selection, and white-space queries
// ---------------------------------------------------------------------------

fn active_editing_host_for_doc<'gc>(
    cx: &ApiCx<'_, 'gc>,
    doc: NodeRef<'gc>,
) -> Option<NodeRef<'gc>> {
    let focused = cx.focused_element(doc)?;
    active_editing_host_for_node(cx, doc, focused)
}

fn active_editing_host_for_node<'gc>(
    cx: &ApiCx<'_, 'gc>,
    doc: NodeRef<'gc>,
    node: NodeRef<'gc>,
) -> Option<NodeRef<'gc>> {
    if cx.is_text_editable(node)
        || cx.is_inert(node)
        || !cx.is_connected(node)
        || !cx.is_editable(node)
    {
        return None;
    }
    let eh = cx.editing_host_of(node)?;
    still_editable_host(cx, doc, eh).then_some(eh)
}

fn still_editable_host<'gc>(cx: &ApiCx<'_, 'gc>, doc: NodeRef<'gc>, eh: NodeRef<'gc>) -> bool {
    cx.window_of(doc).is_some()
        && !cx.is_discarded(doc)
        && cx.is_connected(eh)
        && !cx.is_inert(eh)
        && cx.is_editable(eh)
        && Gc::ptr_eq(cx.root_node(eh, true), doc)
}

fn current_selection_in_host<'gc>(
    cx: &ApiCx<'_, 'gc>,
    eh: NodeRef<'gc>,
    selection: Gc<'gc, Selection>,
) -> Option<(BoundaryPoint<'gc>, BoundaryPoint<'gc>)> {
    let (s, e) = cx.selection_composed_endpoints(selection)?;
    if cx.is_inclusive_ancestor(eh, s.0) && cx.is_inclusive_ancestor(eh, e.0) {
        Some((s, e))
    } else {
        None
    }
}

fn ensure_selection_in_host<'gc>(
    cx: &ApiCx<'_, 'gc>,
    eh: NodeRef<'gc>,
    selection: Gc<'gc, Selection>,
) -> Option<(BoundaryPoint<'gc>, BoundaryPoint<'gc>)> {
    if let Some(pair) = current_selection_in_host(cx, eh, selection) {
        return Some(pair);
    }
    let point = cx
        .with_layout(eh, |layout| layout.first_caret_position(cx, eh))
        .unwrap_or_else(|| first_editable_caret_in(cx, eh));
    set_collapsed_caret(cx, selection, point, CaretAffinity::Downstream);
    Some((point, point))
}

fn set_collapsed_caret<'gc>(
    cx: &ApiCx<'_, 'gc>,
    selection: Gc<'gc, Selection>,
    caret: BoundaryPoint<'gc>,
    affinity: CaretAffinity,
) {
    let clamped = (caret.0, caret.1.min(cx.node_length(caret.0)));
    crate::selection::set_modified(cx, selection, clamped, clamped, false, affinity, None);
}

fn selection_before<'gc>(
    cx: &ApiCx<'_, 'gc>,
    selection: Gc<'gc, Selection>,
    sel_start: BoundaryPoint<'gc>,
    sel_end: BoundaryPoint<'gc>,
) -> (BoundaryPoint<'gc>, BoundaryPoint<'gc>, CaretAffinity) {
    let affinity = cx.selection_caret_affinity(selection);
    if same_bp(sel_start, sel_end) {
        (sel_start, sel_start, affinity)
    } else if cx.selection_is_backward(selection) {
        (sel_end, sel_start, affinity)
    } else {
        (sel_start, sel_end, affinity)
    }
}

fn restore_selection<'gc>(
    cx: &ApiCx<'_, 'gc>,
    selection: Gc<'gc, Selection>,
    anchor: BoundaryPoint<'gc>,
    focus: BoundaryPoint<'gc>,
    affinity: CaretAffinity,
) {
    let a = (anchor.0, anchor.1.min(cx.node_length(anchor.0)));
    let f = (focus.0, focus.1.min(cx.node_length(focus.0)));
    let (start, end, backward) = if same_bp(a, f) {
        (a, a, false)
    } else if cx.shadow_including_position(a, f) == Ordering::Greater {
        (f, a, true)
    } else {
        (a, f, false)
    };
    crate::selection::set_modified(cx, selection, start, end, backward, affinity, None);
}

#[derive(Debug, Clone, Copy)]
struct WhiteSpaceBehavior {
    preserves_newlines: bool,
    collapses_spaces: bool,
}

fn white_space_of<'gc>(
    cx: &ApiCx<'_, 'gc>,
    doc: NodeRef<'gc>,
    node: NodeRef<'gc>,
) -> WhiteSpaceBehavior {
    let el = associated_element_of(cx, node);
    if let Some(el) = el
        && let Some(style) = cx
            .peek_layout(doc, |layout| layout.computed_style(cx, el))
            .flatten()
    {
        return WhiteSpaceBehavior {
            preserves_newlines: style.white_space_collapse.preserves_newlines(),
            collapses_spaces: style.white_space_collapse.collapses_spaces(),
        };
    }
    // Fallback when no layout is attached: `<pre>` preserves both.
    let in_pre =
        std::iter::successors(el, |&n| cx.parent(n)).any(|n| is_html_tag(cx, n, local::PRE));
    WhiteSpaceBehavior {
        preserves_newlines: in_pre,
        collapses_spaces: !in_pre,
    }
}

fn is_block_container<'gc>(cx: &ApiCx<'_, 'gc>, doc: NodeRef<'gc>, node: NodeRef<'gc>) -> bool {
    if cx.kind(node) != NodeKind::Element {
        return false;
    }
    if let Some(style) = cx
        .peek_layout(doc, |layout| layout.computed_style(cx, node))
        .flatten()
    {
        use computed_style::Display;
        return matches!(
            style.display,
            Display::Block
                | Display::FlowRoot
                | Display::ListItem
                | Display::Flex
                | Display::Grid
                | Display::Table(_)
        );
    }
    is_html_block_tag(cx, node)
}

fn is_html_block_tag<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    let Some(qn) = cx.qualified_name(node) else {
        return false;
    };
    if qn.namespace() != dom::names::HTML_NAMESPACE {
        return false;
    }
    matches!(
        qn.local(),
        local::ADDRESS
            | local::ARTICLE
            | local::ASIDE
            | local::BLOCKQUOTE
            | local::BODY
            | local::CAPTION
            | local::DD
            | local::DETAILS
            | local::DIALOG
            | local::DIV
            | local::DL
            | local::DT
            | local::FIELDSET
            | local::FIGCAPTION
            | local::FIGURE
            | local::FOOTER
            | local::FORM
            | local::H1
            | local::H2
            | local::H3
            | local::H4
            | local::H5
            | local::H6
            | local::HEADER
            | local::HGROUP
            | local::HR
            | local::LI
            | local::MAIN
            | local::NAV
            | local::OL
            | local::P
            | local::PRE
            | local::SECTION
            | local::SUMMARY
            | local::TABLE
            | local::TBODY
            | local::TD
            | local::TFOOT
            | local::TH
            | local::THEAD
            | local::TR
            | local::UL
    )
}

fn is_heading_tag<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    let Some(qn) = cx.qualified_name(node) else {
        return false;
    };
    qn.namespace() == dom::names::HTML_NAMESPACE
        && matches!(
            qn.local(),
            local::H1 | local::H2 | local::H3 | local::H4 | local::H5 | local::H6
        )
}

fn is_list_container<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    is_html_tag(cx, node, local::UL) || is_html_tag(cx, node, local::OL)
}

fn is_table_boundary<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    let Some(qn) = cx.qualified_name(node) else {
        return false;
    };
    qn.namespace() == dom::names::HTML_NAMESPACE
        && matches!(
            qn.local(),
            local::TABLE
                | local::THEAD
                | local::TBODY
                | local::TFOOT
                | local::TR
                | local::TD
                | local::TH
                | local::CAPTION
        )
}

fn is_non_splittable_block<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    is_list_container(cx, node) || is_html_tag(cx, node, local::DL) || is_table_boundary(cx, node)
}

fn is_html_tag<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>, tag: NameId) -> bool {
    cx.qualified_name(node)
        .is_some_and(|qn| qn.namespace() == dom::names::HTML_NAMESPACE && qn.local() == tag)
}

fn is_br<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    is_html_tag(cx, node, local::BR)
}

/// Outermost non-editable (`contenteditable="false"`) ancestor strictly inside
/// `eh`, if `node` sits inside one.
fn atomic_non_editable_ancestor<'gc>(
    cx: &ApiCx<'_, 'gc>,
    eh: NodeRef<'gc>,
    node: NodeRef<'gc>,
) -> Option<NodeRef<'gc>> {
    if Gc::ptr_eq(node, eh) || cx.is_editable(node) {
        return None;
    }
    let mut outer = None;
    let mut cur = Some(node);
    while let Some(n) = cur {
        if Gc::ptr_eq(n, eh) {
            break;
        }
        if !cx.is_editable(n) {
            outer = Some(n);
        }
        cur = cx.parent(n);
    }
    outer
}

/// Whether `node` is an atomic editing leaf inside `eh` (cannot be entered or
/// mutated internally): `contenteditable="false"` element, replaced/void
/// element (`editing_ignores_content`), or `<br>`.
fn is_atomic_leaf<'gc>(cx: &ApiCx<'_, 'gc>, eh: NodeRef<'gc>, node: NodeRef<'gc>) -> bool {
    if Gc::ptr_eq(node, eh) {
        return false;
    }
    if cx.kind(node) == NodeKind::Element {
        !cx.is_editable(node) || cx.editing_ignores_content(node) || is_br(cx, node)
    } else {
        false
    }
}

/// Nearest enclosing block container of `node` inside `eh` (returns `eh` if no
/// intermediate block exists).
fn enclosing_block_in<'gc>(
    cx: &ApiCx<'_, 'gc>,
    doc: NodeRef<'gc>,
    eh: NodeRef<'gc>,
    node: NodeRef<'gc>,
) -> NodeRef<'gc> {
    let mut cur = if cx.kind(node) == NodeKind::Element {
        Some(node)
    } else {
        cx.parent(node)
    };
    while let Some(n) = cur {
        if Gc::ptr_eq(n, eh) {
            return eh;
        }
        if is_block_container(cx, doc, n) {
            return n;
        }
        cur = cx.parent(n);
    }
    eh
}

/// Nearest structural sub-root (`eh`, `<td>`, `<th>`) that paragraph splits and
/// cross-block merges must not cross.
fn enclosing_structural_root<'gc>(
    cx: &ApiCx<'_, 'gc>,
    eh: NodeRef<'gc>,
    node: NodeRef<'gc>,
) -> NodeRef<'gc> {
    let mut cur = Some(node);
    while let Some(n) = cur {
        if Gc::ptr_eq(n, eh) || is_html_tag(cx, n, local::TD) || is_html_tag(cx, n, local::TH) {
            return n;
        }
        cur = cx.parent(n);
    }
    eh
}

// ---------------------------------------------------------------------------
// Text insertion & NBSP whitespace rebalancing
// ---------------------------------------------------------------------------

/// Inserts plain single-line text `text` at `caret` inside `eh`, removing any
/// redundant placeholder `<br>` right after the caret, merging/creating `#text`,
/// and rebalancing whitespace when `white-space` collapses spaces.
fn insert_plain_text_run<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    doc: NodeRef<'gc>,
    eh: NodeRef<'gc>,
    caret: BoundaryPoint<'gc>,
    text: &str,
) -> BoundaryPoint<'gc> {
    if text.is_empty() {
        return caret;
    }
    // Never mutate inside a `contenteditable="false"` island.
    if atomic_non_editable_ancestor(cx, eh, caret.0).is_some() {
        return caret;
    }

    let pos = normalize_insertion_point(cx, doc, eh, caret);
    let block = enclosing_block_in(cx, doc, eh, pos.0);
    let ws = white_space_of(cx, doc, pos.0);
    let inserted_u16 = utf16_len(text);

    // Remove a redundant trailing placeholder `<br>` directly at the insertion
    // point (e.g. typing in `<p><br></p>` or on a blank line `a<br>|<br>`).
    let pos = remove_redundant_placeholder_br_at_insert(cx, rec, block, pos);

    let (text_node, insert_offset) = if cx.kind(pos.0) == NodeKind::Text && cx.is_editable(pos.0) {
        let off = pos.1.min(cx.node_length(pos.0));
        edit_replace_text(cx, rec, pos.0, off, 0, text);
        (pos.0, off)
    } else if cx.kind(pos.0) == NodeKind::Element
        && cx.is_editable(pos.0)
        && !cx.editing_ignores_content(pos.0)
        && !is_br(cx, pos.0)
    {
        let parent = pos.0;
        let idx = pos.1;
        let after = child_at(cx, parent, idx);
        let before = idx.checked_sub(1).and_then(|i| child_at(cx, parent, i));
        if let Some(prev) = before
            && cx.kind(prev) == NodeKind::Text
            && cx.is_editable(prev)
        {
            let off = cx.node_length(prev);
            edit_replace_text(cx, rec, prev, off, 0, text);
            (prev, off)
        } else if let Some(next) = after
            && cx.kind(next) == NodeKind::Text
            && cx.is_editable(next)
        {
            edit_replace_text(cx, rec, next, 0, 0, text);
            (next, 0)
        } else {
            let new_text = cx.create_text(doc, text);
            edit_insert_node(cx, rec, parent, new_text, after);
            (new_text, 0)
        }
    } else {
        // Fallback: insert beside a void/ignored element in its editable parent.
        let Some(parent) = cx
            .parent(pos.0)
            .filter(|&p| cx.is_inclusive_ancestor(eh, p))
        else {
            return pos;
        };
        let after = if pos.1 == 0 {
            Some(pos.0)
        } else {
            cx.next_sibling(pos.0)
        };
        let new_text = cx.create_text(doc, text);
        edit_insert_node(cx, rec, parent, new_text, after);
        (new_text, 0)
    };

    let end_offset = insert_offset.saturating_add(inserted_u16);
    if ws.collapses_spaces {
        rebalance_whitespace_in_text(cx, rec, block, text_node, insert_offset, end_offset);
    }
    (text_node, end_offset.min(cx.node_length(text_node)))
}

/// If inserting visible text at `pos` inside `block` sits right before a
/// trailing placeholder `<br>` that is preceded by nothing or by another `<br>`,
/// removes that placeholder `<br>` so no phantom blank line remains.
fn remove_redundant_placeholder_br_at_insert<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    block: NodeRef<'gc>,
    pos: BoundaryPoint<'gc>,
) -> BoundaryPoint<'gc> {
    if cx.kind(pos.0) != NodeKind::Element {
        return pos;
    }
    let parent = pos.0;
    let idx = pos.1;
    let Some(next) = child_at(cx, parent, idx) else {
        return pos;
    };
    if !is_br(cx, next) {
        return pos;
    }
    if has_visible_content_after_in_block(cx, block, next) {
        return pos;
    }
    let preceded_by_nothing_or_br = match previous_meaningful_in_block(cx, block, (parent, idx)) {
        None => true,
        Some(prev) => is_br(cx, prev),
    };
    if preceded_by_nothing_or_br {
        edit_remove_node(cx, rec, next);
    }
    (parent, idx.min(cx.node_length(parent)))
}

/// Rebalances contiguous ASCII space / NBSP runs touching `[range_start,
/// range_end]` (UTF-16 offsets) in `text_node` within `block`, preserving
/// leading, trailing, and consecutive spaces while converting interior single
/// NBSP back to ASCII `' '` so normal word wrapping works.
fn rebalance_whitespace_in_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    block: NodeRef<'gc>,
    text_node: NodeRef<'gc>,
    range_start: u32,
    range_end: u32,
) {
    let Some(raw_str) = text_string(cx, text_node) else {
        return;
    };
    if raw_str.is_empty() {
        return;
    }
    let chars: Vec<(usize, u32, char)> = {
        let mut u16_off = 0u32;
        let mut v = Vec::new();
        for (byte, ch) in raw_str.char_indices() {
            v.push((byte, u16_off, ch));
            u16_off = u16_off.saturating_add(u32::try_from(ch.len_utf16()).unwrap_or(1));
        }
        v
    };
    let is_ws = |c: char| c == ' ' || c == NBSP;

    // Collect every contiguous space/NBSP run in `text_node` that overlaps or
    // directly touches `[range_start, range_end]`.
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        if !is_ws(chars[i].2) {
            i = i.saturating_add(1);
            continue;
        }
        let start = i;
        while i < chars.len() && is_ws(chars[i].2) {
            i = i.saturating_add(1);
        }
        let end = i;
        let run_u16_start = chars[start].1;
        let run_u16_end = if end < chars.len() {
            chars[end].1
        } else {
            utf16_len(&raw_str)
        };
        if run_u16_end >= range_start && run_u16_start <= range_end {
            runs.push((start, end));
        }
    }
    if runs.is_empty() {
        return;
    }

    let before_node_has_content = has_visible_content_before_in_block(cx, block, text_node);
    let after_node_has_content = has_visible_content_after_in_block(cx, block, text_node);

    // Apply from right to left so UTF-16 offsets of earlier runs stay exact.
    for (start, end) in runs.into_iter().rev() {
        let at_start = start == 0 && !before_node_has_content;
        let at_end = end == chars.len() && !after_node_has_content;
        let len = end.saturating_sub(start);
        let desired = rebalance_space_run(len, at_start, at_end);
        let orig_u16_start = chars[start].1;
        let orig_u16_count = u32::try_from(len).unwrap_or(u32::MAX);
        let current_slice: String = chars[start..end].iter().map(|&(_, _, c)| c).collect();
        if current_slice != desired {
            edit_replace_text(cx, rec, text_node, orig_u16_start, orig_u16_count, &desired);
        }
    }
}

/// Computes the balanced ASCII space / NBSP sequence for a contiguous space
/// run of `len` characters (`at_start` / `at_end` relative to visible content
/// in its line/block):
/// - No two ASCII `' '` are ever adjacent.
/// - Leading space (`at_start`) is always `NBSP`.
/// - Trailing space (`at_end`) is always `NBSP`.
/// - A single interior space (`len == 1, !at_start, !at_end`) is always `' '`.
fn rebalance_space_run(len: usize, at_start: bool, at_end: bool) -> String {
    let mut out = String::with_capacity(len.saturating_mul(2));
    if len == 0 {
        return out;
    }
    if len == 1 {
        out.push(if at_start || at_end { NBSP } else { ' ' });
        return out;
    }
    for i in 0..len {
        let ch = if (i == 0 && at_start) || (i.saturating_add(1) == len && at_end) {
            NBSP
        } else if at_end {
            // Alternate from the right end so the final char is NBSP and the
            // char immediately before it can be `' '` (e.g. `" \u{00A0}"`).
            let from_right = len.saturating_sub(1).saturating_sub(i);
            if from_right % 2 == 1 { ' ' } else { NBSP }
        } else if i % 2 == 1 {
            ' '
        } else {
            NBSP
        };
        out.push(ch);
    }
    out
}

/// Rebalances whitespace touching `caret` (e.g. after a deletion or block
/// split/merge exposed a leading, trailing, or doubled space).
fn rebalance_whitespace_at_point<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    doc: NodeRef<'gc>,
    block: NodeRef<'gc>,
    caret: BoundaryPoint<'gc>,
) {
    let ws = white_space_of(cx, doc, caret.0);
    if !ws.collapses_spaces {
        return;
    }
    if cx.kind(caret.0) == NodeKind::Text && cx.is_editable(caret.0) {
        let off = caret.1.min(cx.node_length(caret.0));
        rebalance_whitespace_in_text(cx, rec, block, caret.0, off, off);
        return;
    }
    if cx.kind(caret.0) == NodeKind::Element {
        if let Some(prev_idx) = caret.1.checked_sub(1)
            && let Some(prev) = child_at(cx, caret.0, prev_idx)
            && cx.kind(prev) == NodeKind::Text
            && cx.is_editable(prev)
        {
            let len = cx.node_length(prev);
            rebalance_whitespace_in_text(cx, rec, block, prev, len, len);
        }
        if let Some(next) = child_at(cx, caret.0, caret.1)
            && cx.kind(next) == NodeKind::Text
            && cx.is_editable(next)
        {
            rebalance_whitespace_in_text(cx, rec, block, next, 0, 0);
        }
    }
}

// ---------------------------------------------------------------------------
// Line breaks & paragraph splitting
// ---------------------------------------------------------------------------

/// `Enter` or `Shift+Enter` inside `contenteditable="plaintext-only"`:
/// follows Blink's `ShouldUseBreakElement` (`\n` when `white-space` preserves
/// newlines, `<br>` when it collapses newlines), never creating or splitting
/// block elements.
fn insert_plaintext_line_break<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    doc: NodeRef<'gc>,
    eh: NodeRef<'gc>,
    caret: BoundaryPoint<'gc>,
) -> BoundaryPoint<'gc> {
    let ws = white_space_of(cx, doc, caret.0);
    if ws.preserves_newlines {
        // Layout enables `line_after_final_break` for `preserves_newlines`
        // editing hosts, so a single trailing `\n` renders an empty caret line.
        insert_plain_text_run(cx, rec, doc, eh, caret, "\n")
    } else {
        insert_rich_line_break(cx, rec, doc, eh, caret)
    }
}

/// Inserts a `<br>` line break at `caret` (`Shift+Enter` in `true`, or Enter
/// in `white-space: normal` `plaintext-only`), appending a trailing placeholder
/// `<br>` when at the end of its block so the caret lands visibly on the new
/// line.
fn insert_rich_line_break<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    doc: NodeRef<'gc>,
    eh: NodeRef<'gc>,
    caret: BoundaryPoint<'gc>,
) -> BoundaryPoint<'gc> {
    if atomic_non_editable_ancestor(cx, eh, caret.0).is_some() {
        return caret;
    }
    let pos = normalize_insertion_point(cx, doc, eh, caret);
    let block = enclosing_block_in(cx, doc, eh, pos.0);
    let (parent, before) = split_text_for_element_insert(cx, rec, doc, eh, pos);
    let br = cx.create_element(doc, QualName::html("br"));
    edit_insert_node(cx, rec, parent, br, before);

    // Rebalance any space immediately before the inserted `<br>` (now at end of
    // line!).
    if let Some(prev) = cx.previous_sibling(br)
        && cx.kind(prev) == NodeKind::Text
        && cx.is_editable(prev)
        && white_space_of(cx, doc, prev).collapses_spaces
    {
        let len = cx.node_length(prev);
        rebalance_whitespace_in_text(cx, rec, block, prev, len, len);
    }

    let after_br_idx = child_index(cx, br).saturating_add(1);
    // If nothing visible follows the new `<br>` in this block, append a second
    // placeholder `<br>` so the new line has height and can hold the caret.
    if !has_visible_content_after_in_block(cx, block, br) {
        let placeholder = cx.create_element(doc, QualName::html("br"));
        let next = cx.next_sibling(br);
        edit_insert_node(cx, rec, parent, placeholder, next);
        return (parent, after_br_idx);
    }

    // Rebalance any leading space right after the `<br>`.
    if let Some(next) = cx.next_sibling(br)
        && cx.kind(next) == NodeKind::Text
        && cx.is_editable(next)
        && white_space_of(cx, doc, next).collapses_spaces
    {
        rebalance_whitespace_in_text(cx, rec, block, next, 0, 0);
    }

    if let Some(next) = cx.next_sibling(br)
        && cx.kind(next) == NodeKind::Text
        && cx.is_editable(next)
    {
        (next, 0)
    } else {
        (parent, after_br_idx)
    }
}

/// `Enter` (`insertParagraph`) in `contenteditable="true"` (Blink's
/// `InsertParagraphSeparatorCommand`).
fn insert_paragraph_separator<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    doc: NodeRef<'gc>,
    eh: NodeRef<'gc>,
    caret: BoundaryPoint<'gc>,
) -> BoundaryPoint<'gc> {
    if atomic_non_editable_ancestor(cx, eh, caret.0).is_some() {
        return caret;
    }
    let pos = normalize_insertion_point(cx, doc, eh, caret);
    let structural_root = enclosing_structural_root(cx, eh, pos.0);
    let block = enclosing_block_in(cx, doc, eh, pos.0);

    // 1. Inside `<pre>`: insert a newline (plus a trailing placeholder `<br>`
    //    if `<pre>` is an inner block — not the editing host itself — and the
    //    caret is at its very end).
    if is_html_tag(cx, block, local::PRE) {
        let after = insert_plain_text_run(cx, rec, doc, eh, pos, "\n");
        if !Gc::ptr_eq(block, eh) && !has_visible_content_after_point_in_block(cx, block, after) {
            let placeholder = cx.create_element(doc, QualName::html("br"));
            edit_insert_node(cx, rec, block, placeholder, None);
        }
        return after;
    }

    // 2. Empty `<li>` inside a `<ul>`/`<ol>` within `structural_root`: exit the
    //    list into a fresh `<div><br></div>`.
    if !Gc::ptr_eq(block, structural_root)
        && is_html_tag(cx, block, local::LI)
        && !block_has_real_content(cx, block)
        && let Some(list) = cx.parent(block)
        && !Gc::ptr_eq(list, eh)
        && is_list_container(cx, list)
        && cx.is_inclusive_ancestor(structural_root, list)
        && let Some(list_parent) = cx.parent(list)
    {
        return exit_empty_list_item(cx, rec, doc, list_parent, list, block);
    }

    // 3. Inside a splittable block (`<p>`, `<div>`, `<li>`, `<blockquote>`,
    //    `<h1>`..`<h6>`, etc.) strictly inside `structural_root`.
    if !Gc::ptr_eq(block, structural_root)
        && cx.is_inclusive_ancestor(structural_root, block)
        && !is_non_splittable_block(cx, block)
        && let Some(block_parent) = cx.parent(block)
    {
        let (split_parent, mut right_first) =
            split_inline_ancestors_up_to(cx, rec, doc, eh, pos, block);
        debug_assert!(Gc::ptr_eq(split_parent, block));

        let right_has_content = siblings_have_visible_content(cx, right_first);
        let second_block = if is_heading_tag(cx, block) && !right_has_content {
            cx.create_element(doc, QualName::html("div"))
        } else {
            clone_element_without_id(cx, doc, block)
        };

        while let Some(node) = right_first {
            right_first = cx.next_sibling(node);
            edit_insert_node(cx, rec, second_block, node, None);
        }
        let after_block = cx.next_sibling(block);
        edit_insert_node(cx, rec, block_parent, second_block, after_block);

        prune_empty_inline_wrappers(cx, rec, block);
        prune_empty_inline_wrappers(cx, rec, second_block);
        rebalance_block_edges(cx, rec, doc, block);
        rebalance_block_edges(cx, rec, doc, second_block);
        ensure_block_not_empty(cx, rec, doc, block);
        ensure_block_not_empty(cx, rec, doc, second_block);
        return first_editable_caret_in(cx, second_block);
    }

    // 4. Directly inside `structural_root` (`eh`, `<td>`, or `<th>`) with no
    //    inner splittable block: wrap/split inline run into Chrome's default
    //    `<div>` paragraph separator.
    let (split_parent, right_first) =
        split_inline_ancestors_up_to(cx, rec, doc, eh, pos, structural_root);
    debug_assert!(Gc::ptr_eq(split_parent, structural_root));

    // Collect the trailing inline run starting at `right_first`, stopping
    // before the next block-level sibling (if any).
    let mut right_nodes = Vec::new();
    let mut stop_before = right_first;
    while let Some(node) = stop_before {
        if is_block_container(cx, doc, node) {
            break;
        }
        right_nodes.push(node);
        stop_before = cx.next_sibling(node);
    }

    // Check whether there is any inline content immediately before the split
    // point in `structural_root`.
    let has_left_inline = {
        let mut prev = match right_nodes.first().copied().or(stop_before) {
            Some(ref_node) => cx.previous_sibling(ref_node),
            None => cx.last_child(structural_root),
        };
        let mut found = false;
        while let Some(p) = prev {
            if is_block_container(cx, doc, p) {
                break;
            }
            if node_has_visible_content(cx, p) {
                found = true;
                break;
            }
            prev = cx.previous_sibling(p);
        }
        found
    };

    if !has_left_inline {
        // Pressing Enter at the start of an empty host / empty inline run
        // produces a visible first `<div><br></div>` before the new second
        // `<div>` (Chrome behavior).
        let first_block = cx.create_element(doc, QualName::html("div"));
        let br = cx.create_element(doc, QualName::html("br"));
        edit_insert_node(cx, rec, first_block, br, None);
        edit_insert_node(cx, rec, structural_root, first_block, stop_before);
    }

    let second_block = cx.create_element(doc, QualName::html("div"));
    for node in right_nodes {
        edit_insert_node(cx, rec, second_block, node, None);
    }
    edit_insert_node(cx, rec, structural_root, second_block, stop_before);

    prune_empty_inline_wrappers(cx, rec, second_block);
    rebalance_block_edges(cx, rec, doc, second_block);
    if has_left_inline
        && let Some(prev) = cx.previous_sibling(second_block)
        && cx.kind(prev) == NodeKind::Text
        && cx.is_editable(prev)
        && white_space_of(cx, doc, prev).collapses_spaces
    {
        let len = cx.node_length(prev);
        rebalance_whitespace_in_text(cx, rec, structural_root, prev, len, len);
    }
    ensure_block_not_empty(cx, rec, doc, second_block);
    first_editable_caret_in(cx, second_block)
}

fn exit_empty_list_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    doc: NodeRef<'gc>,
    list_parent: NodeRef<'gc>,
    list: NodeRef<'gc>,
    empty_li: NodeRef<'gc>,
) -> BoundaryPoint<'gc> {
    let mut following = Vec::new();
    let mut cur = cx.next_sibling(empty_li);
    while let Some(sib) = cur {
        following.push(sib);
        cur = cx.next_sibling(sib);
    }
    edit_remove_node(cx, rec, empty_li);

    let new_div = cx.create_element(doc, QualName::html("div"));
    let br = cx.create_element(doc, QualName::html("br"));
    edit_insert_node(cx, rec, new_div, br, None);

    let after_list = cx.next_sibling(list);
    let list_is_now_empty = cx.first_child(list).is_none();
    if list_is_now_empty {
        edit_insert_node(cx, rec, list_parent, new_div, Some(list));
        edit_remove_node(cx, rec, list);
    } else {
        edit_insert_node(cx, rec, list_parent, new_div, after_list);
    }

    if !following.is_empty() {
        let second_list = clone_element_without_id(cx, doc, list);
        for item in following {
            edit_insert_node(cx, rec, second_list, item, None);
        }
        let after_div = cx.next_sibling(new_div);
        edit_insert_node(cx, rec, list_parent, second_list, after_div);
    }

    (new_div, 0)
}

/// Splits text node (if inside one) and all inline ancestors strictly below
/// `stop_block`, returning `(stop_block, first_child_on_right_side)`.
fn split_inline_ancestors_up_to<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    doc: NodeRef<'gc>,
    eh: NodeRef<'gc>,
    pos: BoundaryPoint<'gc>,
    stop_block: NodeRef<'gc>,
) -> (NodeRef<'gc>, Option<NodeRef<'gc>>) {
    let (mut cur_parent, mut right_first) = split_text_for_element_insert(cx, rec, doc, eh, pos);
    while !Gc::ptr_eq(cur_parent, stop_block) {
        let Some(outer) = cx.parent(cur_parent) else {
            break;
        };
        if !cx.is_inclusive_ancestor(stop_block, outer) {
            break;
        }
        let right_inline = clone_element_without_id(cx, doc, cur_parent);
        let mut moving = right_first;
        while let Some(node) = moving {
            moving = cx.next_sibling(node);
            edit_insert_node(cx, rec, right_inline, node, None);
        }
        let after_cur = cx.next_sibling(cur_parent);
        edit_insert_node(cx, rec, outer, right_inline, after_cur);
        cur_parent = outer;
        right_first = Some(right_inline);
    }
    (cur_parent, right_first)
}

/// Converts `pos` into `(parent_element, next_sibling_after_split)` by
/// splitting a `#text` node at `pos.1` if `pos` is strictly inside it.
fn split_text_for_element_insert<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    doc: NodeRef<'gc>,
    eh: NodeRef<'gc>,
    pos: BoundaryPoint<'gc>,
) -> (NodeRef<'gc>, Option<NodeRef<'gc>>) {
    if cx.kind(pos.0) == NodeKind::Text
        && let Some(parent) = cx.parent(pos.0)
        && cx.is_inclusive_ancestor(eh, parent)
    {
        let len = cx.node_length(pos.0);
        let off = pos.1.min(len);
        if off == 0 {
            return (parent, Some(pos.0));
        }
        if off >= len {
            return (parent, cx.next_sibling(pos.0));
        }
        let text_str = text_string(cx, pos.0).unwrap_or_default();
        let split_byte = utf16_to_byte(&text_str, off);
        let right_str = &text_str[split_byte..];
        let right_node = cx.create_text(doc, right_str);
        edit_replace_text(cx, rec, pos.0, off, len.saturating_sub(off), "");
        let after = cx.next_sibling(pos.0);
        edit_insert_node(cx, rec, parent, right_node, after);
        return (parent, Some(right_node));
    }
    if cx.kind(pos.0) == NodeKind::Element && !is_atomic_leaf(cx, eh, pos.0) {
        return (pos.0, child_at(cx, pos.0, pos.1));
    }
    if let Some(parent) = cx.parent(pos.0)
        && cx.is_inclusive_ancestor(eh, parent)
    {
        let after = if pos.1 == 0 {
            Some(pos.0)
        } else {
            cx.next_sibling(pos.0)
        };
        return (parent, after);
    }
    (eh, None)
}

// ---------------------------------------------------------------------------
// Cross-node deletion, block merge & atomic protection
// ---------------------------------------------------------------------------

/// Computes the ordered `(start, end)` range to delete for a collapsed
/// deletion command (`Backspace`/`Delete`, word, or visual line boundary).
fn compute_collapsed_delete_range<'gc>(
    cx: &ApiCx<'_, 'gc>,
    eh: NodeRef<'gc>,
    selection: Gc<'gc, Selection>,
    caret: BoundaryPoint<'gc>,
    command: EditCommand,
) -> Option<(BoundaryPoint<'gc>, BoundaryPoint<'gc>)> {
    let (direction, granularity) = match command {
        EditCommand::DeleteBackward => (ModifyDirection::Backward, ModifyGranularity::Character),
        EditCommand::DeleteForward => (ModifyDirection::Forward, ModifyGranularity::Character),
        EditCommand::DeleteWordBackward => (ModifyDirection::Backward, ModifyGranularity::Word),
        EditCommand::DeleteWordForward => (ModifyDirection::Forward, ModifyGranularity::Word),
        EditCommand::DeleteLineBackward => {
            (ModifyDirection::Backward, ModifyGranularity::LineBoundary)
        }
        EditCommand::DeleteLineForward => {
            (ModifyDirection::Forward, ModifyGranularity::LineBoundary)
        }
        _ => return None,
    };

    // For single Backspace / Delete directly adjacent to an atomic leaf
    // (`contenteditable="false"`, `<br>`, `<img>`, `<hr>`) or inside a text
    // node / at a block boundary, check layout-driven `selection_modify` first
    // (requiring real layout visual lines so `NoLayout` falls through to the
    // block-aware structural DOM step), then fall back to `dom_step_delete_range`.
    let single_step = matches!(
        command,
        EditCommand::DeleteBackward | EditCommand::DeleteForward
    );
    if let Some((s, e)) = crate::selection_modify::compute_extend_range(
        cx,
        selection,
        direction,
        granularity,
        single_step,
    ) && cx.is_inclusive_ancestor(eh, s.0)
        && cx.is_inclusive_ancestor(eh, e.0)
        && !same_bp(s, e)
        && !visually_empty_range(cx, s, e)
    {
        return Some(order_pair(cx, s, e));
    }

    if single_step {
        let backward = command == EditCommand::DeleteBackward;
        return dom_step_delete_range(cx, eh, caret, backward);
    }
    None
}

/// Structural DOM fallback for single-step `Backspace` / `Delete` when layout
/// is absent (`NoLayout`) or at an empty block / trailing `<br>` boundary.
fn dom_step_delete_range<'gc>(
    cx: &ApiCx<'_, 'gc>,
    eh: NodeRef<'gc>,
    caret: BoundaryPoint<'gc>,
    backward: bool,
) -> Option<(BoundaryPoint<'gc>, BoundaryPoint<'gc>)> {
    if atomic_non_editable_ancestor(cx, eh, caret.0).is_some() {
        return None;
    }

    // 1. Inside a `#text` node with characters in the requested direction.
    if cx.kind(caret.0) == NodeKind::Text {
        let text = text_string(cx, caret.0)?;
        let len = utf16_len(&text);
        let off = caret.1.min(len);
        if backward && off > 0 {
            let prev = prev_grapheme_u16(&text, off);
            return Some(((caret.0, prev), (caret.0, off)));
        }
        if !backward && off < len {
            let next = next_grapheme_u16(&text, off);
            return Some(((caret.0, off), (caret.0, next)));
        }
    }

    // 2. Walk to the previous / next editable leaf, `<br>`, or atomic node
    //    within `eh`.
    let neighbor = if backward {
        previous_leaf_in_host(cx, eh, caret)
    } else {
        next_leaf_in_host(cx, eh, caret)
    }?;

    if is_atomic_leaf(cx, eh, neighbor) {
        let parent = cx.parent(neighbor)?;
        let idx = child_index(cx, neighbor);
        let before = (parent, idx);
        let after = (parent, idx.saturating_add(1));
        return Some((before, after));
    }

    if cx.kind(neighbor) == NodeKind::Text {
        let doc = cx.document_of(eh);
        let caret_block = enclosing_block_in(cx, doc, eh, caret.0);
        let neigh_block = enclosing_block_in(cx, doc, eh, neighbor);
        let len = cx.node_length(neighbor);
        if !Gc::ptr_eq(caret_block, neigh_block) {
            // Crossing a block boundary: merge the two blocks without eating a
            // character from the neighboring block.
            let target = if backward {
                (neighbor, len)
            } else {
                (neighbor, 0)
            };
            return Some(order_pair(cx, target, caret));
        }
        let text = text_string(cx, neighbor)?;
        if backward && len > 0 {
            let prev = prev_grapheme_u16(&text, len);
            return Some(((neighbor, prev), (neighbor, len)));
        }
        if !backward && len > 0 {
            let next = next_grapheme_u16(&text, 0);
            return Some(((neighbor, 0), (neighbor, next)));
        }
    }

    None
}

/// Deletes `[start, end]` inside `eh`, preserving `contenteditable="false"`
/// atomicity, merging adjacent compatible blocks when `richly` is true,
/// rebalancing whitespace at the seam, and maintaining placeholder `<br>`s.
/// Returns `(resulting_collapsed_caret, dom_was_mutated)`.
fn delete_range<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    doc: NodeRef<'gc>,
    eh: NodeRef<'gc>,
    raw_start: BoundaryPoint<'gc>,
    raw_end: BoundaryPoint<'gc>,
    richly: bool,
) -> (BoundaryPoint<'gc>, bool) {
    let (mut start, mut end) = order_pair(cx, raw_start, raw_end);
    if !cx.is_inclusive_ancestor(eh, start.0) || !cx.is_inclusive_ancestor(eh, end.0) {
        return (start, false);
    }

    // Protect `contenteditable="false"` subtrees strictly inside `eh`: never
    // mutate inside them. If both endpoints sit inside the same non-editable
    // island, refuse the edit; if the selection crosses into one, expand the
    // endpoint to the outer atomic element boundary.
    let start_atomic = atomic_non_editable_ancestor(cx, eh, start.0);
    let end_atomic = atomic_non_editable_ancestor(cx, eh, end.0);
    if let (Some(sa), Some(ea)) = (start_atomic, end_atomic)
        && Gc::ptr_eq(sa, ea)
    {
        return (start, false);
    }
    if let Some(sa) = start_atomic
        && let Some(p) = cx.parent(sa)
    {
        start = (p, child_index(cx, sa));
    }
    if let Some(ea) = end_atomic
        && let Some(p) = cx.parent(ea)
    {
        end = (p, child_index(cx, ea).saturating_add(1));
    }

    if same_bp(start, end) {
        return (start, false);
    }

    // Fast path: deletion strictly inside a single editable `#text` node.
    if Gc::ptr_eq(start.0, end.0) && cx.kind(start.0) == NodeKind::Text {
        let text_node = start.0;
        let len = cx.node_length(text_node);
        let s = start.1.min(len);
        let e = end.1.min(len);
        if s >= e {
            return (start, false);
        }
        let block = enclosing_block_in(cx, doc, eh, text_node);
        edit_replace_text(cx, rec, text_node, s, e.saturating_sub(s), "");
        let mut caret = (text_node, s);
        if cx.node_length(text_node) == 0
            && let Some(parent) = cx.parent(text_node)
        {
            let idx = child_index(cx, text_node);
            edit_remove_node(cx, rec, text_node);
            caret = (parent, idx);
            caret = prune_empty_inline_ancestors(cx, rec, eh, block, caret);
        }
        caret = post_delete_cleanup(cx, rec, doc, eh, block, caret, false);
        return (caret, true);
    }

    let start_block = enclosing_block_in(cx, doc, eh, start.0);
    let end_block = enclosing_block_in(cx, doc, eh, end.0);
    let start_root = enclosing_structural_root(cx, eh, start.0);
    let end_root = enclosing_structural_root(cx, eh, end.0);
    let same_structural_root = Gc::ptr_eq(start_root, end_root);

    // Track whether a `<br>` was explicitly removed so we can clean up a
    // trailing placeholder `<br>` when deleting back onto the previous line.
    let mut removed_br = false;
    let mut mutated = false;

    // Collect top-most nodes strictly contained between `start` and `end`.
    let contained = collect_fully_contained_nodes(cx, eh, start, end);

    // 1. Trim partial `#text` at `start` (delete `start.1..len`) and remember
    //    the surviving anchor side.
    let mut caret = start;
    if cx.kind(start.0) == NodeKind::Text && cx.is_editable(start.0) {
        let len = cx.node_length(start.0);
        let off = start.1.min(len);
        if off < len {
            edit_replace_text(cx, rec, start.0, off, len.saturating_sub(off), "");
            mutated = true;
        }
        if cx.node_length(start.0) == 0
            && let Some(parent) = cx.parent(start.0)
        {
            let idx = child_index(cx, start.0);
            edit_remove_node(cx, rec, start.0);
            mutated = true;
            caret = (parent, idx);
        } else {
            caret = (start.0, off);
        }
    }

    // 2. Trim partial `#text` at `end` (delete `0..end.1`).
    let mut end_text_surviving: Option<NodeRef<'gc>> = None;
    let mut end_empty_point: Option<BoundaryPoint<'gc>> = None;
    if cx.kind(end.0) == NodeKind::Text && cx.is_editable(end.0) {
        let len = cx.node_length(end.0);
        let off = end.1.min(len);
        if off > 0 {
            edit_replace_text(cx, rec, end.0, 0, off, "");
            mutated = true;
        }
        if cx.node_length(end.0) == 0 {
            if let Some(parent) = cx.parent(end.0) {
                end_empty_point = Some((parent, child_index(cx, end.0)));
            }
            edit_remove_node(cx, rec, end.0);
            mutated = true;
        } else {
            end_text_surviving = Some(end.0);
        }
    }

    // 3. Remove all top-most fully contained nodes (respecting `eh` and
    //    removing `contenteditable="false"` islands as whole nodes).
    for node in contained {
        if Gc::ptr_eq(node, eh) || !cx.is_connected(node) {
            continue;
        }
        if Gc::ptr_eq(node, caret.0)
            && let Some(p) = cx.parent(node)
        {
            caret = (p, child_index(cx, node));
        }
        if is_br(cx, node) {
            removed_br = true;
        }
        edit_remove_node(cx, rec, node);
        mutated = true;
    }

    // 4. Prune any empty inline elements left behind around `caret` and `end`.
    if cx.is_connected(caret.0) {
        caret = prune_empty_inline_ancestors(cx, rec, eh, start_block, caret);
    }
    if let Some(ep) = end_empty_point
        && cx.is_connected(ep.0)
    {
        let _ = prune_empty_inline_ancestors(cx, rec, eh, end_block, ep);
    }

    // 5. Merge `end_block` into `start_block` when crossing a block boundary in
    //    rich mode within the same structural root (never across table cells).
    let final_block = if richly
        && same_structural_root
        && !Gc::ptr_eq(start_block, end_block)
        && cx.is_connected(start_block)
        && cx.is_connected(end_block)
    {
        if let Some(merged_caret) = merge_blocks(cx, rec, eh, start_block, end_block, caret) {
            caret = merged_caret;
            mutated = true;
            if cx.is_connected(start_block) {
                start_block
            } else {
                enclosing_block_in(cx, doc, eh, caret.0)
            }
        } else {
            enclosing_block_in(cx, doc, eh, caret.0)
        }
    } else {
        // Same block: merge adjacent `#text` nodes if the deletion brought two
        // `#text` siblings directly together.
        if let Some(merged) = merge_adjacent_text_at(cx, rec, caret, end_text_surviving) {
            caret = merged;
            mutated = true;
        }
        enclosing_block_in(cx, doc, eh, caret.0)
    };

    if !mutated {
        return (caret, false);
    }

    caret = post_delete_cleanup(cx, rec, doc, eh, final_block, caret, removed_br);
    (caret, true)
}

/// Merges `end_block`'s remaining children into `start_block` (handling block +
/// block, host + child block, and child block + host trailing inline run).
fn merge_blocks<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    eh: NodeRef<'gc>,
    start_block: NodeRef<'gc>,
    end_block: NodeRef<'gc>,
    caret_hint: BoundaryPoint<'gc>,
) -> Option<BoundaryPoint<'gc>> {
    // Case A: `end_block` is strictly inside `eh` (block + block or host + child block).
    if !Gc::ptr_eq(end_block, eh) && !cx.is_inclusive_ancestor(end_block, start_block) {
        // Remove sole placeholder `<br>` from `start_block` if `start_block`
        // has no other real content (e.g. merging `<p><br></p>` + `<p>hi</p>`).
        let start_was_placeholder = remove_sole_placeholder_br(cx, rec, start_block);

        let end_has_real = block_has_real_content(cx, end_block);
        let mut children_to_move = Vec::new();
        if end_has_real {
            let mut c = cx.first_child(end_block);
            while let Some(child) = c {
                children_to_move.push(child);
                c = cx.next_sibling(child);
            }
        }

        // Insertion point inside `start_block`: if `start_block` is an ancestor
        // of `end_block` (e.g. `eh` containing `<div>world</div>`), insert
        // right before the ancestor child containing `end_block`; otherwise
        // append at the end of `start_block`.
        let insert_before = if cx.is_inclusive_ancestor(start_block, end_block) {
            let mut cur = end_block;
            while let Some(p) = cx.parent(cur) {
                if Gc::ptr_eq(p, start_block) {
                    break;
                }
                cur = p;
            }
            Some(cur)
        } else {
            None
        };

        let seam_prev = match insert_before {
            Some(before) => cx.previous_sibling(before),
            None => cx.last_child(start_block),
        };
        let first_moved = children_to_move.first().copied();

        for child in children_to_move {
            edit_insert_node(cx, rec, start_block, child, insert_before);
        }

        // Remove `end_block` and any now-empty wrapper ancestors between
        // `end_block` and `eh` (such as an empty `<ul>` after its last `<li>`
        // merged out), never removing `start_block` or `eh`.
        let mut to_remove = end_block;
        loop {
            let parent = cx.parent(to_remove);
            edit_remove_node(cx, rec, to_remove);
            let Some(p) = parent else {
                break;
            };
            if Gc::ptr_eq(p, eh)
                || Gc::ptr_eq(p, start_block)
                || cx.is_inclusive_ancestor(p, start_block)
                || cx.first_child(p).is_some()
            {
                break;
            }
            to_remove = p;
        }

        // Determine the exact seam caret and merge adjacent `#text` siblings if
        // both sides of the seam are editable `#text`.
        if let (Some(prev), Some(next)) = (seam_prev, first_moved)
            && cx.kind(prev) == NodeKind::Text
            && cx.kind(next) == NodeKind::Text
            && cx.is_editable(prev)
            && cx.is_editable(next)
            && cx
                .parent(prev)
                .zip(cx.parent(next))
                .is_some_and(|(a, b)| Gc::ptr_eq(a, b))
        {
            let join_off = cx.node_length(prev);
            let next_str = text_string(cx, next).unwrap_or_default();
            if !next_str.is_empty() {
                edit_replace_text(cx, rec, prev, join_off, 0, &next_str);
            }
            edit_remove_node(cx, rec, next);
            return Some((prev, join_off));
        }
        if let Some(prev) = seam_prev
            && cx.is_connected(prev)
        {
            if cx.kind(prev) == NodeKind::Text {
                return Some((prev, cx.node_length(prev)));
            }
            if let Some(p) = cx.parent(prev) {
                return Some((p, child_index(cx, prev).saturating_add(1)));
            }
        }
        if let Some(first) = first_moved
            && cx.is_connected(first)
        {
            if cx.kind(first) == NodeKind::Text {
                return Some((first, 0));
            }
            if let Some(p) = cx.parent(first) {
                return Some((p, child_index(cx, first)));
            }
        }
        if start_was_placeholder {
            return Some((start_block, 0));
        }
        return Some(if cx.is_connected(caret_hint.0) {
            caret_hint
        } else {
            (start_block, cx.node_length(start_block))
        });
    }

    // Case B: `start_block` is a child block inside `end_block` (e.g.
    // `<div ce><p>hello</p>world</div>` -> move `world` inline run into `<p>`).
    if cx.is_inclusive_ancestor(end_block, start_block) && !Gc::ptr_eq(start_block, eh) {
        let mut top_start = start_block;
        while let Some(p) = cx.parent(top_start) {
            if Gc::ptr_eq(p, end_block) {
                break;
            }
            top_start = p;
        }
        let doc = cx.document_of(eh);
        let mut to_move = Vec::new();
        let mut cur = cx.next_sibling(top_start);
        while let Some(n) = cur {
            if is_block_container(cx, doc, n) {
                break;
            }
            to_move.push(n);
            cur = cx.next_sibling(n);
        }
        if to_move.is_empty() {
            return None;
        }
        let _ = remove_sole_placeholder_br(cx, rec, start_block);
        let seam_prev = cx.last_child(start_block);
        let first_moved = to_move.first().copied();
        for node in to_move {
            edit_insert_node(cx, rec, start_block, node, None);
        }
        if let (Some(prev), Some(next)) = (seam_prev, first_moved)
            && cx.kind(prev) == NodeKind::Text
            && cx.kind(next) == NodeKind::Text
            && cx.is_editable(prev)
            && cx.is_editable(next)
        {
            let join_off = cx.node_length(prev);
            let next_str = text_string(cx, next).unwrap_or_default();
            if !next_str.is_empty() {
                edit_replace_text(cx, rec, prev, join_off, 0, &next_str);
            }
            edit_remove_node(cx, rec, next);
            return Some((prev, join_off));
        }
        if let Some(prev) = seam_prev
            && cx.kind(prev) == NodeKind::Text
        {
            return Some((prev, cx.node_length(prev)));
        }
        return Some((start_block, cx.node_length(start_block)));
    }

    None
}

/// Post-deletion cleanup: merges adjacent `#text`, cleans up redundant
/// placeholder `<br>`s after removing a `<br>`, rebalances whitespace at the
/// caret, ensures inner blocks stay non-empty with a placeholder `<br>`, and
/// ensures a line following a trailing `<br>` retains a second `<br>` so the
/// caret stays visible on that line.
fn post_delete_cleanup<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    doc: NodeRef<'gc>,
    eh: NodeRef<'gc>,
    block: NodeRef<'gc>,
    mut caret: BoundaryPoint<'gc>,
    removed_br: bool,
) -> BoundaryPoint<'gc> {
    if !cx.is_connected(caret.0) || !cx.is_inclusive_ancestor(eh, caret.0) {
        caret = first_editable_caret_in(cx, eh);
    }

    // If a `<br>` was just deleted and the caret now sits immediately before a
    // trailing placeholder `<br>` that is preceded by real non-`<br>` content
    // (e.g. `hello<br>|<br>` + Backspace -> `hello|<br>`), remove that leftover
    // placeholder `<br>` so we get clean `hello|`.
    if removed_br
        && let Some(trailing_br) = immediate_next_br(cx, caret)
        && !has_visible_content_after_in_block(cx, block, trailing_br)
        && let Some(prev) = previous_meaningful_in_block(cx, block, caret)
        && !is_br(cx, prev)
    {
        edit_remove_node(cx, rec, trailing_br);
        if cx.kind(prev) == NodeKind::Text && cx.is_editable(prev) {
            caret = (prev, cx.node_length(prev));
        }
    }

    // If deleting the last character on a line right after a `<br>` left that
    // `<br>` at the very end of the block (e.g. `hello<br>a|` + Backspace ->
    // `hello<br>|`), append a placeholder `<br>` so line 2 stays alive.
    if !removed_br
        && let Some(prev) = previous_meaningful_in_block(cx, block, caret)
        && is_br(cx, prev)
        && !has_visible_content_after_in_block(cx, block, prev)
        && let Some(br_parent) = cx.parent(prev)
        && cx.is_inclusive_ancestor(eh, br_parent)
    {
        let placeholder = cx.create_element(doc, QualName::html("br"));
        let next = cx.next_sibling(prev);
        edit_insert_node(cx, rec, br_parent, placeholder, next);
        caret = (br_parent, child_index(cx, prev).saturating_add(1));
    }

    rebalance_whitespace_at_point(cx, rec, doc, block, caret);

    // An inner child block strictly inside `eh` has no `HasLineIfEmpty`
    // (only editing hosts do): keep it clickable/caret-able with a placeholder `<br>`.
    if !Gc::ptr_eq(block, eh) && cx.is_connected(block) && !block_has_any_visible_or_br(cx, block) {
        ensure_block_not_empty(cx, rec, doc, block);
        return (block, 0);
    }

    // Re-clamp caret in case rebalancing or cleanup adjusted offsets.
    (caret.0, caret.1.min(cx.node_length(caret.0)))
}

// ---------------------------------------------------------------------------
// DOM tree traversal, range collection & normalization helpers
// ---------------------------------------------------------------------------

/// Collects the top-most nodes strictly inside `[start, end]` within `eh`
/// (excluding ancestors of `start` or `end`, and never descending inside
/// `contenteditable="false"` islands).
fn collect_fully_contained_nodes<'gc>(
    cx: &ApiCx<'_, 'gc>,
    eh: NodeRef<'gc>,
    start: BoundaryPoint<'gc>,
    end: BoundaryPoint<'gc>,
) -> Vec<NodeRef<'gc>> {
    let mut out = Vec::new();
    let mut stack = vec![eh];
    while let Some(node) = stack.pop() {
        if !Gc::ptr_eq(node, eh) {
            let Some(parent) = cx.parent(node) else {
                continue;
            };
            let idx = child_index(cx, node);
            let before = (parent, idx);
            let after = (parent, idx.saturating_add(1));
            let starts_in_or_after = cx.shadow_including_position(before, start) != Ordering::Less;
            let ends_in_or_before = cx.shadow_including_position(after, end) != Ordering::Greater;
            if starts_in_or_after && ends_in_or_before {
                out.push(node);
                continue;
            }
            // Skip subtrees completely outside `[start, end]`.
            let ends_before_start = cx.shadow_including_position(after, start) != Ordering::Greater;
            let starts_after_end = cx.shadow_including_position(before, end) != Ordering::Less;
            if ends_before_start || starts_after_end {
                continue;
            }
            // Never descend into a `contenteditable="false"` island.
            if !cx.is_editable(node) {
                continue;
            }
        }
        let mut children: Vec<NodeRef<'gc>> =
            std::iter::successors(cx.first_child(node), |&c| cx.next_sibling(c)).collect();
        children.reverse();
        stack.extend(children);
    }
    out
}

fn normalize_insertion_point<'gc>(
    cx: &ApiCx<'_, 'gc>,
    doc: NodeRef<'gc>,
    eh: NodeRef<'gc>,
    pos: BoundaryPoint<'gc>,
) -> BoundaryPoint<'gc> {
    if cx.kind(pos.0) == NodeKind::Text {
        return (pos.0, pos.1.min(cx.node_length(pos.0)));
    }
    if cx.kind(pos.0) == NodeKind::Element && is_atomic_leaf(cx, eh, pos.0) {
        if let Some(parent) = cx.parent(pos.0)
            && cx.is_inclusive_ancestor(eh, parent)
        {
            let idx = child_index(cx, pos.0);
            return (
                parent,
                if pos.1 == 0 {
                    idx
                } else {
                    idx.saturating_add(1)
                },
            );
        }
        return pos;
    }
    // If caret is at `(eh, 0)` and the first child is an empty/placeholder
    // block (like `<p><br></p>`), step into the first editable block if the
    // host has block children so typing doesn't create orphan text before `<p>`.
    if Gc::ptr_eq(pos.0, eh)
        && let Some(child) = child_at(cx, eh, pos.1)
        && is_block_container(cx, doc, child)
        && cx.is_editable(child)
        && !is_non_splittable_block(cx, child)
    {
        return first_editable_caret_in(cx, child);
    }
    (pos.0, pos.1.min(cx.node_length(pos.0)))
}

fn first_editable_caret_in<'gc>(cx: &ApiCx<'_, 'gc>, root: NodeRef<'gc>) -> BoundaryPoint<'gc> {
    let mut cur = cx.first_child(root);
    while let Some(node) = cur {
        if cx.kind(node) == NodeKind::Text && cx.is_editable(node) {
            return (node, 0);
        }
        if is_br(cx, node) {
            return (root, child_index(cx, node));
        }
        if cx.kind(node) == NodeKind::Element
            && cx.is_editable(node)
            && !cx.editing_ignores_content(node)
        {
            return first_editable_caret_in(cx, node);
        }
        cur = cx.next_sibling(node);
    }
    (root, 0)
}

fn clone_element_without_id<'gc>(
    cx: &ApiCx<'_, 'gc>,
    doc: NodeRef<'gc>,
    element: NodeRef<'gc>,
) -> NodeRef<'gc> {
    let copy = cx.clone_node(element, Some(doc), false);
    let _ = cx.remove_attribute(copy, "id");
    copy
}

fn ensure_block_not_empty<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    doc: NodeRef<'gc>,
    block: NodeRef<'gc>,
) {
    if !block_has_any_visible_or_br(cx, block) {
        let br = cx.create_element(doc, QualName::html("br"));
        edit_insert_node(cx, rec, block, br, None);
    }
}

/// Removes a sole placeholder `<br>` from `block` when `block` contains no
/// other real content. Returns whether a `<br>` was removed.
fn remove_sole_placeholder_br<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    block: NodeRef<'gc>,
) -> bool {
    if block_has_real_content(cx, block) {
        return false;
    }
    let mut brs = Vec::new();
    let mut stack = vec![block];
    while let Some(node) = stack.pop() {
        if is_br(cx, node) {
            brs.push(node);
            continue;
        }
        let mut c = cx.first_child(node);
        while let Some(child) = c {
            stack.push(child);
            c = cx.next_sibling(child);
        }
    }
    if brs.len() == 1 {
        edit_remove_node(cx, rec, brs[0]);
        return true;
    }
    false
}

fn prune_empty_inline_wrappers<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    block: NodeRef<'gc>,
) {
    let doc = cx.document_of(block);
    let mut stack: Vec<NodeRef<'gc>> =
        std::iter::successors(cx.first_child(block), |&c| cx.next_sibling(c)).collect();
    while let Some(node) = stack.pop() {
        if !cx.is_connected(node) || Gc::ptr_eq(node, block) {
            continue;
        }
        if cx.kind(node) == NodeKind::Element
            && cx.is_editable(node)
            && cx.content_editable(node) == Some(dom::ContentEditable::Inherit)
            && !is_block_container(cx, doc, node)
            && !is_br(cx, node)
            && !cx.editing_ignores_content(node)
        {
            // First descend so nested empty inlines prune bottom-up.
            if cx.first_child(node).is_some() {
                let mut children: Vec<NodeRef<'gc>> =
                    std::iter::successors(cx.first_child(node), |&c| cx.next_sibling(c)).collect();
                let had_children = !children.is_empty();
                if had_children {
                    for c in &children {
                        if cx.kind(*c) == NodeKind::Text && cx.node_length(*c) == 0 {
                            edit_remove_node(cx, rec, *c);
                        }
                    }
                    children.retain(|c| cx.is_connected(*c));
                    if !children.is_empty() {
                        // Check if any remaining child is an empty inline element.
                        for c in children {
                            if cx.kind(c) == NodeKind::Element
                                && cx.is_editable(c)
                                && !is_block_container(cx, doc, c)
                                && !is_br(cx, c)
                                && !cx.editing_ignores_content(c)
                                && !node_has_any_visible_or_br(cx, c)
                            {
                                edit_remove_node(cx, rec, c);
                            }
                        }
                    }
                }
            }
            if cx.first_child(node).is_none() {
                edit_remove_node(cx, rec, node);
            }
        }
    }
}

fn prune_empty_inline_ancestors<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    eh: NodeRef<'gc>,
    block: NodeRef<'gc>,
    mut caret: BoundaryPoint<'gc>,
) -> BoundaryPoint<'gc> {
    let doc = cx.document_of(eh);
    while !Gc::ptr_eq(caret.0, eh)
        && !Gc::ptr_eq(caret.0, block)
        && cx.kind(caret.0) == NodeKind::Element
        && cx.is_editable(caret.0)
        && cx.content_editable(caret.0) == Some(dom::ContentEditable::Inherit)
        && !is_block_container(cx, doc, caret.0)
        && !is_br(cx, caret.0)
        && !cx.editing_ignores_content(caret.0)
        && cx.first_child(caret.0).is_none()
    {
        let Some(parent) = cx.parent(caret.0) else {
            break;
        };
        let idx = child_index(cx, caret.0);
        edit_remove_node(cx, rec, caret.0);
        caret = (parent, idx);
    }
    caret
}

fn merge_adjacent_text_at<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    caret: BoundaryPoint<'gc>,
    surviving_end: Option<NodeRef<'gc>>,
) -> Option<BoundaryPoint<'gc>> {
    if cx.kind(caret.0) == NodeKind::Text
        && let Some(next) = cx.next_sibling(caret.0)
        && cx.kind(next) == NodeKind::Text
        && cx.is_editable(caret.0)
        && cx.is_editable(next)
    {
        let join_off = cx.node_length(caret.0);
        let next_str = text_string(cx, next).unwrap_or_default();
        if !next_str.is_empty() {
            edit_replace_text(cx, rec, caret.0, join_off, 0, &next_str);
        }
        edit_remove_node(cx, rec, next);
        return Some((caret.0, caret.1.min(join_off)));
    }
    if cx.kind(caret.0) == NodeKind::Element {
        let prev = caret
            .1
            .checked_sub(1)
            .and_then(|i| child_at(cx, caret.0, i));
        let next = child_at(cx, caret.0, caret.1);
        if let (Some(p), Some(n)) = (prev, next)
            && cx.kind(p) == NodeKind::Text
            && cx.kind(n) == NodeKind::Text
            && cx.is_editable(p)
            && cx.is_editable(n)
        {
            let join_off = cx.node_length(p);
            let next_str = text_string(cx, n).unwrap_or_default();
            if !next_str.is_empty() {
                edit_replace_text(cx, rec, p, join_off, 0, &next_str);
            }
            edit_remove_node(cx, rec, n);
            return Some((p, join_off));
        }
        if let Some(end_t) = surviving_end
            && cx.is_connected(end_t)
            && cx.parent(end_t).is_some_and(|p| Gc::ptr_eq(p, caret.0))
            && child_index(cx, end_t) == caret.1
        {
            return Some((end_t, 0));
        }
    }
    None
}

fn rebalance_block_edges<'gc>(
    cx: &ApiCx<'_, 'gc>,
    rec: &mut DomUndoRecorder<'gc>,
    doc: NodeRef<'gc>,
    block: NodeRef<'gc>,
) {
    if !white_space_of(cx, doc, block).collapses_spaces {
        return;
    }
    if let Some(first_text) = first_editable_text_in(cx, block) {
        rebalance_whitespace_in_text(cx, rec, block, first_text, 0, 0);
    }
    if let Some(last_text) = last_editable_text_in(cx, block) {
        let len = cx.node_length(last_text);
        rebalance_whitespace_in_text(cx, rec, block, last_text, len, len);
    }
}

fn first_editable_text_in<'gc>(cx: &ApiCx<'_, 'gc>, root: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
    let mut stack: Vec<NodeRef<'gc>> =
        std::iter::successors(cx.first_child(root), |&c| cx.next_sibling(c)).collect();
    stack.reverse();
    while let Some(node) = stack.pop() {
        if !cx.is_editable(node) {
            return None;
        }
        if is_br(cx, node) || cx.editing_ignores_content(node) {
            return None;
        }
        if cx.kind(node) == NodeKind::Text && cx.node_length(node) > 0 {
            return Some(node);
        }
        let mut children: Vec<NodeRef<'gc>> =
            std::iter::successors(cx.first_child(node), |&c| cx.next_sibling(c)).collect();
        children.reverse();
        stack.extend(children);
    }
    None
}

fn last_editable_text_in<'gc>(cx: &ApiCx<'_, 'gc>, root: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
    let mut stack: Vec<NodeRef<'gc>> =
        std::iter::successors(cx.first_child(root), |&c| cx.next_sibling(c)).collect();
    while let Some(node) = stack.pop() {
        if !cx.is_editable(node) {
            return None;
        }
        if is_br(cx, node) || cx.editing_ignores_content(node) {
            return None;
        }
        if cx.kind(node) == NodeKind::Text && cx.node_length(node) > 0 {
            return Some(node);
        }
        let children: Vec<NodeRef<'gc>> =
            std::iter::successors(cx.first_child(node), |&c| cx.next_sibling(c)).collect();
        stack.extend(children);
    }
    None
}

/// Whether `block` has real content (non-empty text, replaced/ignored element,
/// or non-editable atomic island — NOT counting a sole `<br>`).
fn block_has_real_content<'gc>(cx: &ApiCx<'_, 'gc>, block: NodeRef<'gc>) -> bool {
    let mut br_count = 0usize;
    let mut stack = vec![block];
    while let Some(node) = stack.pop() {
        if !Gc::ptr_eq(node, block) {
            if cx.kind(node) == NodeKind::Text && cx.node_length(node) > 0 {
                return true;
            }
            if cx.kind(node) == NodeKind::Element {
                if is_br(cx, node) {
                    br_count = br_count.saturating_add(1);
                    if br_count >= 2 {
                        return true;
                    }
                    continue;
                }
                if !cx.is_editable(node) || cx.editing_ignores_content(node) {
                    return true;
                }
            }
        }
        let mut c = cx.first_child(node);
        while let Some(child) = c {
            stack.push(child);
            c = cx.next_sibling(child);
        }
    }
    false
}

fn block_has_any_visible_or_br<'gc>(cx: &ApiCx<'_, 'gc>, block: NodeRef<'gc>) -> bool {
    let mut c = cx.first_child(block);
    while let Some(child) = c {
        if node_has_any_visible_or_br(cx, child) {
            return true;
        }
        c = cx.next_sibling(child);
    }
    false
}

fn node_has_any_visible_or_br<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if cx.kind(n) == NodeKind::Text && cx.node_length(n) > 0 {
            return true;
        }
        if cx.kind(n) == NodeKind::Element {
            if is_br(cx, n) || !cx.is_editable(n) || cx.editing_ignores_content(n) {
                return true;
            }
            let mut c = cx.first_child(n);
            while let Some(child) = c {
                stack.push(child);
                c = cx.next_sibling(child);
            }
        }
    }
    false
}

fn node_has_visible_content<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if cx.kind(n) == NodeKind::Text && cx.node_length(n) > 0 {
            return true;
        }
        if cx.kind(n) == NodeKind::Element {
            if is_br(cx, n) {
                continue;
            }
            if !cx.is_editable(n) || cx.editing_ignores_content(n) {
                return true;
            }
            let mut c = cx.first_child(n);
            while let Some(child) = c {
                stack.push(child);
                c = cx.next_sibling(child);
            }
        }
    }
    false
}

fn siblings_have_visible_content<'gc>(cx: &ApiCx<'_, 'gc>, first: Option<NodeRef<'gc>>) -> bool {
    let mut cur = first;
    while let Some(node) = cur {
        if node_has_any_visible_or_br(cx, node) {
            return true;
        }
        cur = cx.next_sibling(node);
    }
    false
}

fn has_visible_content_before_in_block<'gc>(
    cx: &ApiCx<'_, 'gc>,
    block: NodeRef<'gc>,
    node: NodeRef<'gc>,
) -> bool {
    let mut cur = node;
    while !Gc::ptr_eq(cur, block) {
        let mut prev = cx.previous_sibling(cur);
        while let Some(p) = prev {
            if is_br(cx, p) {
                return false;
            }
            if node_has_visible_content(cx, p) {
                return true;
            }
            if subtree_contains_br(cx, p) {
                return false;
            }
            prev = cx.previous_sibling(p);
        }
        let Some(parent) = cx.parent(cur) else {
            break;
        };
        cur = parent;
    }
    false
}

fn has_visible_content_after_in_block<'gc>(
    cx: &ApiCx<'_, 'gc>,
    block: NodeRef<'gc>,
    node: NodeRef<'gc>,
) -> bool {
    let mut cur = node;
    while !Gc::ptr_eq(cur, block) {
        let mut next = cx.next_sibling(cur);
        while let Some(n) = next {
            if is_br(cx, n) {
                return false;
            }
            if node_has_visible_content(cx, n) {
                return true;
            }
            if subtree_contains_br(cx, n) {
                return false;
            }
            next = cx.next_sibling(n);
        }
        let Some(parent) = cx.parent(cur) else {
            break;
        };
        cur = parent;
    }
    false
}

fn has_visible_content_after_point_in_block<'gc>(
    cx: &ApiCx<'_, 'gc>,
    block: NodeRef<'gc>,
    pos: BoundaryPoint<'gc>,
) -> bool {
    if cx.kind(pos.0) == NodeKind::Text {
        if pos.1 < cx.node_length(pos.0) {
            return true;
        }
        return has_visible_content_after_in_block(cx, block, pos.0);
    }
    if let Some(next) = child_at(cx, pos.0, pos.1) {
        if node_has_any_visible_or_br(cx, next) {
            return true;
        }
        return has_visible_content_after_in_block(cx, block, next);
    }
    has_visible_content_after_in_block(cx, block, pos.0)
}

fn subtree_contains_br<'gc>(cx: &ApiCx<'_, 'gc>, root: NodeRef<'gc>) -> bool {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if is_br(cx, n) {
            return true;
        }
        let mut c = cx.first_child(n);
        while let Some(child) = c {
            stack.push(child);
            c = cx.next_sibling(child);
        }
    }
    false
}

fn immediate_next_br<'gc>(cx: &ApiCx<'_, 'gc>, pos: BoundaryPoint<'gc>) -> Option<NodeRef<'gc>> {
    if cx.kind(pos.0) == NodeKind::Element {
        let next = child_at(cx, pos.0, pos.1)?;
        return is_br(cx, next).then_some(next);
    }
    if cx.kind(pos.0) == NodeKind::Text && pos.1 >= cx.node_length(pos.0) {
        let next = cx.next_sibling(pos.0)?;
        return is_br(cx, next).then_some(next);
    }
    None
}

/// Immediately preceding meaningful leaf (non-empty `#text`, `<br>`, atomic
/// `contenteditable="false"`, or `editing_ignores_content`) before `pos` inside
/// `block`.
fn previous_meaningful_in_block<'gc>(
    cx: &ApiCx<'_, 'gc>,
    block: NodeRef<'gc>,
    pos: BoundaryPoint<'gc>,
) -> Option<NodeRef<'gc>> {
    if cx.kind(pos.0) == NodeKind::Text && pos.1 > 0 {
        return Some(pos.0);
    }
    let cur = if cx.kind(pos.0) == NodeKind::Element {
        if let Some(prev_idx) = pos.1.checked_sub(1)
            && let Some(prev) = child_at(cx, pos.0, prev_idx)
        {
            return last_meaningful_in(cx, prev)
                .or_else(|| previous_meaningful_before(cx, block, prev));
        }
        pos.0
    } else {
        pos.0
    };
    previous_meaningful_before(cx, block, cur)
}

fn previous_meaningful_before<'gc>(
    cx: &ApiCx<'_, 'gc>,
    block: NodeRef<'gc>,
    mut cur: NodeRef<'gc>,
) -> Option<NodeRef<'gc>> {
    while !Gc::ptr_eq(cur, block) {
        let mut prev = cx.previous_sibling(cur);
        while let Some(p) = prev {
            if let Some(found) = last_meaningful_in(cx, p) {
                return Some(found);
            }
            prev = cx.previous_sibling(p);
        }
        cur = cx.parent(cur)?;
    }
    None
}

fn last_meaningful_in<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
    if cx.kind(node) == NodeKind::Text {
        return (cx.node_length(node) > 0).then_some(node);
    }
    if cx.kind(node) == NodeKind::Element {
        if is_br(cx, node) || !cx.is_editable(node) || cx.editing_ignores_content(node) {
            return Some(node);
        }
        let mut c = cx.last_child(node);
        while let Some(child) = c {
            if let Some(found) = last_meaningful_in(cx, child) {
                return Some(found);
            }
            c = cx.previous_sibling(child);
        }
    }
    None
}

fn previous_leaf_in_host<'gc>(
    cx: &ApiCx<'_, 'gc>,
    eh: NodeRef<'gc>,
    pos: BoundaryPoint<'gc>,
) -> Option<NodeRef<'gc>> {
    previous_meaningful_in_block(cx, eh, pos)
}

fn next_leaf_in_host<'gc>(
    cx: &ApiCx<'_, 'gc>,
    eh: NodeRef<'gc>,
    pos: BoundaryPoint<'gc>,
) -> Option<NodeRef<'gc>> {
    if cx.kind(pos.0) == NodeKind::Text && pos.1 < cx.node_length(pos.0) {
        return Some(pos.0);
    }
    let cur = if cx.kind(pos.0) == NodeKind::Element {
        if let Some(next) = child_at(cx, pos.0, pos.1) {
            return first_meaningful_in(cx, next).or_else(|| next_meaningful_after(cx, eh, next));
        }
        pos.0
    } else {
        pos.0
    };
    next_meaningful_after(cx, eh, cur)
}

fn next_meaningful_after<'gc>(
    cx: &ApiCx<'_, 'gc>,
    eh: NodeRef<'gc>,
    mut cur: NodeRef<'gc>,
) -> Option<NodeRef<'gc>> {
    while !Gc::ptr_eq(cur, eh) {
        let mut next = cx.next_sibling(cur);
        while let Some(n) = next {
            if let Some(found) = first_meaningful_in(cx, n) {
                return Some(found);
            }
            next = cx.next_sibling(n);
        }
        cur = cx.parent(cur)?;
    }
    None
}

fn first_meaningful_in<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
    if cx.kind(node) == NodeKind::Text {
        return (cx.node_length(node) > 0).then_some(node);
    }
    if cx.kind(node) == NodeKind::Element {
        if is_br(cx, node) || !cx.is_editable(node) || cx.editing_ignores_content(node) {
            return Some(node);
        }
        let mut c = cx.first_child(node);
        while let Some(child) = c {
            if let Some(found) = first_meaningful_in(cx, child) {
                return Some(found);
            }
            c = cx.next_sibling(child);
        }
    }
    None
}

fn visually_empty_range<'gc>(
    cx: &ApiCx<'_, 'gc>,
    a: BoundaryPoint<'gc>,
    b: BoundaryPoint<'gc>,
) -> bool {
    if same_bp(a, b) {
        return true;
    }
    let normalize = |bp: BoundaryPoint<'gc>| -> BoundaryPoint<'gc> {
        if cx.kind(bp.0) == NodeKind::Element {
            if let Some(after) = child_at(cx, bp.0, bp.1)
                && cx.kind(after) == NodeKind::Text
            {
                return (after, 0);
            }
            if let Some(prev_idx) = bp.1.checked_sub(1)
                && let Some(before) = child_at(cx, bp.0, prev_idx)
                && cx.kind(before) == NodeKind::Text
            {
                return (before, cx.node_length(before));
            }
        }
        bp
    };
    same_bp(normalize(a), normalize(b))
}

// ---------------------------------------------------------------------------
// Utility helpers
// ---------------------------------------------------------------------------

fn text_string<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> Option<String> {
    cx.text_data(node).map(|d| d.borrow().to_str().into_owned())
}

fn associated_element_of<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
    let mut cur = Some(node);
    while let Some(n) = cur {
        if cx.kind(n) == NodeKind::Element {
            return Some(n);
        }
        cur = cx.parent(n);
    }
    None
}

fn root_bp<'gc>(cx: &ApiCx<'_, 'gc>, bp: BoundaryPoint<'gc>) -> (NodeRoot, u32) {
    (cx.root(bp.0), bp.1)
}

fn resolve_bp_in_host<'gc>(
    cx: &ApiCx<'_, 'gc>,
    eh: NodeRef<'gc>,
    rooted: &(NodeRoot, u32),
) -> Option<BoundaryPoint<'gc>> {
    let node = rooted.0.get(cx.gc);
    if !cx.is_inclusive_ancestor(eh, node) {
        return None;
    }
    Some((node, rooted.1.min(cx.node_length(node))))
}

fn order_pair<'gc>(
    cx: &ApiCx<'_, 'gc>,
    a: BoundaryPoint<'gc>,
    b: BoundaryPoint<'gc>,
) -> (BoundaryPoint<'gc>, BoundaryPoint<'gc>) {
    if cx.shadow_including_position(a, b) == Ordering::Greater {
        (b, a)
    } else {
        (a, b)
    }
}

fn same_bp<'gc>(a: BoundaryPoint<'gc>, b: BoundaryPoint<'gc>) -> bool {
    Gc::ptr_eq(a.0, b.0) && a.1 == b.1
}

fn child_at<'gc>(cx: &ApiCx<'_, 'gc>, parent: NodeRef<'gc>, index: u32) -> Option<NodeRef<'gc>> {
    let idx = usize::try_from(index).ok()?;
    std::iter::successors(cx.first_child(parent), |&c| cx.next_sibling(c)).nth(idx)
}

fn child_index<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> u32 {
    let mut index = 0u32;
    let mut prev = cx.previous_sibling(node);
    while let Some(p) = prev {
        index = index.saturating_add(1);
        prev = cx.previous_sibling(p);
    }
    index
}

fn normalize_newlines(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

fn utf16_len(s: &str) -> u32 {
    u32::try_from(s.encode_utf16().count()).unwrap_or(u32::MAX)
}

fn utf16_to_byte(s: &str, unit: u32) -> usize {
    let mut units = 0u32;
    for (byte, ch) in s.char_indices() {
        if units >= unit {
            return byte;
        }
        units = units.saturating_add(u32::try_from(ch.len_utf16()).unwrap_or(2));
    }
    s.len()
}

fn prev_grapheme_u16(value: &str, at: u32) -> u32 {
    let seg = GraphemeClusterSegmenter::new();
    let mut best = 0u32;
    for byte in seg.segment_str(value) {
        let u = utf16_len(&value[..byte]);
        if u < at {
            best = u;
        } else {
            break;
        }
    }
    best
}

fn next_grapheme_u16(value: &str, at: u32) -> u32 {
    let seg = GraphemeClusterSegmenter::new();
    for byte in seg.segment_str(value) {
        let u = utf16_len(&value[..byte]);
        if u > at {
            return u;
        }
    }
    utf16_len(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nbsp_rebalancing_preserves_edges_doubles_and_restores_interior_space() {
        // Single space at edges becomes NBSP; interior single space becomes ASCII `' '`.
        assert_eq!(rebalance_space_run(1, true, false), "\u{00A0}");
        assert_eq!(rebalance_space_run(1, false, true), "\u{00A0}");
        assert_eq!(rebalance_space_run(1, true, true), "\u{00A0}");
        assert_eq!(rebalance_space_run(1, false, false), " ");

        // Consecutive spaces never leave two ASCII spaces adjacent and protect edges.
        assert_eq!(rebalance_space_run(2, false, true), " \u{00A0}");
        assert_eq!(rebalance_space_run(2, false, false), "\u{00A0} ");
        assert_eq!(rebalance_space_run(2, true, false), "\u{00A0} ");
        assert_eq!(rebalance_space_run(2, true, true), "\u{00A0}\u{00A0}");
        assert_eq!(rebalance_space_run(3, false, true), "\u{00A0} \u{00A0}");
        assert_eq!(rebalance_space_run(3, false, false), "\u{00A0} \u{00A0}");
    }

    #[test]
    fn normalize_newlines_converts_crlf_and_cr() {
        assert_eq!(normalize_newlines("a\r\nb\rc\nd"), "a\nb\nc\nd");
    }
}
