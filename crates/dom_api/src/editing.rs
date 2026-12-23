//! Typing and keyboard editing in a text control: the user's keys in a
//! `<textarea>` or a text-editable `<input>` (including `email` and `number`),
//! at its internal editing selection (Blink's `Editor` and `TypingCommand` on
//! a `TextControlElement`'s inner editor). The edit changes the control's
//! value and selection (`dom`'s `replace_by_user_with_kind`), which its UA
//! shadow tree follows, and records bounded per-control undo/redo history.
//!
//! A key that types text, its `keypress` not canceled, goes in through
//! [`type_text`]: `beforeinput` (cancelable), `textInput` (cancelable, the
//! legacy `TextEvent`), the value changed and the cursor after the text,
//! `input`, and the caret revealed in view. Navigation, deletion, select-all,
//! and undo/redo keys are handled on `keydown` ([`handle_keydown`]). Deleting
//! and moving go by UAX #29 grapheme cluster or word boundary. A change the
//! user made is committed, firing `change`, as the control loses the focus or,
//! for an `<input>`, on Enter ([`commit`]).

use dom::names::{event, local};
use dom::{
    DataTransferMode, EventFlags, InputEventInfo, InputKind, NameId, NodeRef, NodeRoot,
    SelectionDirection, TargetRef, TargetRoot, TextSelection, UndoEditKind,
};
use elise::Persistent;
use gfx::{CaretAffinity, PointF, ScrollAlignment, ScrollIntoViewParams};
use icu_segmenter::options::WordBreakInvariantOptions;
use icu_segmenter::{GraphemeClusterSegmenter, WordSegmenter};

use crate::layout::VerticalStep;
use crate::typed::ScriptHost;
use crate::{ApiCx, dispatch};

/// Selection granularity of an active mouse drag inside a text control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextDragGranularity {
    Character,
    Word,
    Line,
}

/// Active primary-button text-selection drag inside a text control
/// (`FrameMouse::text_drag`).
pub(crate) struct TextControlDrag {
    control: NodeRoot,
    /// Anchor UTF-16 span: collapsed for single/Shift-click, initial word for
    /// double-click, initial line for triple-click.
    anchor_start: u32,
    anchor_end: u32,
    granularity: TextDragGranularity,
    /// Last pointer position in the frame's viewport CSS px (used by the
    /// 50 ms drag-autoscroll timer).
    last_point: PointF,
}

impl TextControlDrag {
    pub(crate) fn control(&self) -> &NodeRoot {
        &self.control
    }

    pub(crate) fn last_point(&self) -> PointF {
        self.last_point
    }
}

/// Whether `(key, modifiers, mac)` matches the platform `SelectAll` shortcut
/// (`Cmd+A` on macOS, `Ctrl+A` elsewhere).
pub(crate) fn is_select_all_shortcut(key: &str, modifiers: u16, mac: bool) -> bool {
    matches!(
        editing_command_for(key, modifiers, mac, false),
        Some(EditCommand::SelectAll)
    )
}

/// Maps a DOM `keydown` (`key`, `modifiers`, `mac`) to a navigation-only
/// [`EditCommand`] for multi-line `contenteditable` regions (reusing the same
/// platform keybinding table as `<textarea>`).
pub(crate) fn navigation_command_for(key: &str, modifiers: u16, mac: bool) -> Option<EditCommand> {
    let cmd = editing_command_for(key, modifiers, mac, true)?;
    match cmd {
        EditCommand::MoveLeft { .. }
        | EditCommand::MoveRight { .. }
        | EditCommand::MoveUp { .. }
        | EditCommand::MoveDown { .. }
        | EditCommand::MovePageUp { .. }
        | EditCommand::MovePageDown { .. }
        | EditCommand::MoveWordLeft { .. }
        | EditCommand::MoveWordRight { .. }
        | EditCommand::MoveLineStart { .. }
        | EditCommand::MoveLineEnd { .. }
        | EditCommand::MoveDocStart { .. }
        | EditCommand::MoveDocEnd { .. } => Some(cmd),
        _ => None,
    }
}

/// Maps a DOM `keydown` (`key`, `modifiers`, `mac`) to a deletion or undo/redo
/// [`EditCommand`] for `contenteditable` regions (reusing the same platform
/// keybinding table as `<textarea>`).
pub(crate) fn contenteditable_command_for(
    key: &str,
    modifiers: u16,
    mac: bool,
) -> Option<EditCommand> {
    let cmd = editing_command_for(key, modifiers, mac, true)?;
    match cmd {
        EditCommand::Undo
        | EditCommand::Redo
        | EditCommand::DeleteBackward
        | EditCommand::DeleteForward
        | EditCommand::DeleteWordBackward
        | EditCommand::DeleteWordForward
        | EditCommand::DeleteLineBackward
        | EditCommand::DeleteLineForward => Some(cmd),
        _ => None,
    }
}

/// A keyboard editing or navigation command in a text control or editing host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditCommand {
    SelectAll,
    Undo,
    Redo,
    DeleteBackward,
    DeleteForward,
    DeleteWordBackward,
    DeleteWordForward,
    DeleteLineBackward,
    DeleteLineForward,
    MoveLeft { extend: bool },
    MoveRight { extend: bool },
    MoveUp { extend: bool },
    MoveDown { extend: bool },
    MovePageUp { extend: bool },
    MovePageDown { extend: bool },
    MoveWordLeft { extend: bool },
    MoveWordRight { extend: bool },
    MoveLineStart { extend: bool },
    MoveLineEnd { extend: bool },
    MoveDocStart { extend: bool },
    MoveDocEnd { extend: bool },
}

/// Maps a DOM `keydown` (`key`, `modifiers`) to an [`EditCommand`] for the
/// target platform (`mac`: macOS shortcut conventions vs Windows/Linux).
fn editing_command_for(
    key: &str,
    modifiers: u16,
    mac: bool,
    is_textarea: bool,
) -> Option<EditCommand> {
    let shift = modifiers & dom::modifiers::SHIFT != 0;
    let ctrl = modifiers & dom::modifiers::CTRL != 0;
    let alt = modifiers & dom::modifiers::ALT != 0;
    let meta = modifiers & dom::modifiers::META != 0;
    let primary = if mac {
        meta && !ctrl && !alt
    } else {
        ctrl && !meta && !alt
    };
    let word = if mac {
        alt && !ctrl && !meta
    } else {
        ctrl && !alt && !meta
    };
    let plain = !ctrl && !alt && !meta;

    if primary && !shift && key.eq_ignore_ascii_case("a") {
        return Some(EditCommand::SelectAll);
    }
    if primary && !shift && key.eq_ignore_ascii_case("z") {
        return Some(EditCommand::Undo);
    }
    if (primary && shift && key.eq_ignore_ascii_case("z"))
        || (!mac && primary && !shift && key.eq_ignore_ascii_case("y"))
    {
        return Some(EditCommand::Redo);
    }

    match key {
        "Backspace" => {
            if mac && primary {
                Some(EditCommand::DeleteLineBackward)
            } else if word {
                Some(EditCommand::DeleteWordBackward)
            } else if plain {
                Some(EditCommand::DeleteBackward)
            } else {
                None
            }
        }
        "Delete" => {
            if mac && primary {
                Some(EditCommand::DeleteLineForward)
            } else if word {
                Some(EditCommand::DeleteWordForward)
            } else if plain {
                Some(EditCommand::DeleteForward)
            } else {
                None
            }
        }
        "ArrowLeft" => {
            if mac && primary {
                Some(EditCommand::MoveLineStart { extend: shift })
            } else if word {
                Some(EditCommand::MoveWordLeft { extend: shift })
            } else if plain {
                Some(EditCommand::MoveLeft { extend: shift })
            } else {
                None
            }
        }
        "ArrowRight" => {
            if mac && primary {
                Some(EditCommand::MoveLineEnd { extend: shift })
            } else if word {
                Some(EditCommand::MoveWordRight { extend: shift })
            } else if plain {
                Some(EditCommand::MoveRight { extend: shift })
            } else {
                None
            }
        }
        "ArrowUp" => {
            if mac && primary {
                Some(EditCommand::MoveDocStart { extend: shift })
            } else if plain && is_textarea {
                Some(EditCommand::MoveUp { extend: shift })
            } else {
                None
            }
        }
        "ArrowDown" => {
            if mac && primary {
                Some(EditCommand::MoveDocEnd { extend: shift })
            } else if plain && is_textarea {
                Some(EditCommand::MoveDown { extend: shift })
            } else {
                None
            }
        }
        "PageUp" if plain && is_textarea => Some(EditCommand::MovePageUp { extend: shift }),
        "PageDown" if plain && is_textarea => Some(EditCommand::MovePageDown { extend: shift }),
        "Home" => {
            if !mac && primary {
                Some(EditCommand::MoveDocStart { extend: shift })
            } else if plain {
                Some(EditCommand::MoveLineStart { extend: shift })
            } else {
                None
            }
        }
        "End" => {
            if !mac && primary {
                Some(EditCommand::MoveDocEnd { extend: shift })
            } else if plain {
                Some(EditCommand::MoveLineEnd { extend: shift })
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Whether `element` is a text control the user types in: `<textarea>` and
/// text-editable `<input>` types (including `email` and `number`).
pub(crate) fn is_text_field<'gc>(cx: &ApiCx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
    cx.is_text_editable(element)
}

/// Whether the user may change its value: not inert, not read-only, not disabled.
pub(crate) fn is_mutable<'gc>(cx: &ApiCx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
    !cx.is_inert(element)
        && cx.attribute_value_by_id(element, local::READONLY).is_none()
        && !cx.is_disabled_form_control(element)
}

fn utf16_len(text: &str) -> u32 {
    u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX)
}

/// The UTF-16 offset of byte `byte` of `value`.
fn unit_at(value: &str, byte: usize) -> u32 {
    utf16_len(&value[..byte])
}

/// The byte offset of the UTF-16 offset `unit` in `value` (its end past
/// it).
fn byte_at(value: &str, unit: u32) -> usize {
    let mut units = 0u32;
    for (byte, c) in value.char_indices() {
        if units >= unit {
            return byte;
        }
        // A char is one or two UTF-16 units: no overflow below a JS
        // string's length.
        units = units.saturating_add(u32::try_from(c.len_utf16()).unwrap_or(2));
    }
    value.len()
}

/// The grapheme cluster boundaries of `value`, as UTF-16 offsets.
fn boundaries(value: &str) -> Vec<u32> {
    GraphemeClusterSegmenter::new()
        .segment_str(value)
        .map(|byte| unit_at(value, byte))
        .collect()
}

/// The boundary before `at` (0 at the start).
fn previous_boundary(value: &str, at: u32) -> u32 {
    boundaries(value)
        .into_iter()
        .filter(|b| *b < at)
        .max()
        .unwrap_or(0)
}

/// The boundary after `at` (the end at the end).
fn next_boundary(value: &str, at: u32) -> u32 {
    boundaries(value)
        .into_iter()
        .find(|b| *b > at)
        .unwrap_or_else(|| utf16_len(value))
}

/// The previous UAX #29 word boundary strictly before UTF-16 offset `at`,
/// skipping pure whitespace runs so word-left lands on the start of a word.
pub(crate) fn previous_word_boundary(value: &str, at: u32) -> u32 {
    let clamped = byte_at(value, at);
    let seg = WordSegmenter::new_auto(WordBreakInvariantOptions::default());
    let boundaries: Vec<usize> = seg.segment_str(value).collect();
    let mut idx = boundaries.partition_point(|&b| b < clamped);
    while idx > 0 {
        idx = idx.saturating_sub(1);
        let start = boundaries[idx];
        let end = boundaries
            .get(idx.saturating_add(1))
            .copied()
            .unwrap_or(clamped)
            .min(clamped);
        if start < end && !value[start..end].chars().all(char::is_whitespace) {
            return unit_at(value, start);
        }
    }
    0
}

/// The next UAX #29 word boundary strictly after UTF-16 offset `at`,
/// skipping pure whitespace runs so word-right lands at the end of a word.
pub(crate) fn next_word_boundary(value: &str, at: u32) -> u32 {
    let clamped = byte_at(value, at);
    let seg = WordSegmenter::new_auto(WordBreakInvariantOptions::default());
    let boundaries: Vec<usize> = seg.segment_str(value).collect();
    let mut idx = boundaries.partition_point(|&b| b <= clamped);
    while idx < boundaries.len() {
        let end = boundaries[idx];
        let start = idx
            .checked_sub(1)
            .map_or(clamped, |p| boundaries[p].max(clamped));
        if start < end && !value[start..end].chars().all(char::is_whitespace) {
            return unit_at(value, end);
        }
        idx = idx.saturating_add(1);
    }
    utf16_len(value)
}

/// UTF-16 `(start, end)` range of the UAX #29 word segment around UTF-16
/// offset `at` (for double-click word selection). When `at` sits at the
/// boundary between a word and trailing whitespace, prefers the preceding
/// non-whitespace word (matching Chrome).
pub(crate) fn word_range_at(value: &str, at: u32) -> (u32, u32) {
    if value.is_empty() {
        return (0, 0);
    }
    let clamped = byte_at(value, at);
    let seg = WordSegmenter::new_auto(WordBreakInvariantOptions::default());
    let boundaries: Vec<usize> = seg.segment_str(value).collect();
    if boundaries.len() < 2 {
        return (0, utf16_len(value));
    }
    if clamped >= value.len() {
        let last_start = boundaries[boundaries.len().saturating_sub(2)];
        return (unit_at(value, last_start), utf16_len(value));
    }
    // Find segment `i` such that `boundaries[i] <= clamped < boundaries[i + 1]`.
    let seg_idx = boundaries
        .partition_point(|&b| b <= clamped)
        .saturating_sub(1)
        .min(boundaries.len().saturating_sub(2));
    let mut start_b = boundaries[seg_idx];
    let mut end_b = boundaries[seg_idx.saturating_add(1)];
    if clamped == start_b && seg_idx > 0 && value[start_b..end_b].chars().all(char::is_whitespace) {
        let prev_start = boundaries[seg_idx.saturating_sub(1)];
        if !value[prev_start..start_b].chars().all(char::is_whitespace) {
            start_b = prev_start;
            end_b = clamped;
        }
    }
    (unit_at(value, start_b), unit_at(value, end_b))
}

/// Resolves the text-editable control hit by a mouse event on `target`,
/// excluding UA shadow spin/search-cancel buttons and disabled/inert controls.
fn text_control_for_mouse<'gc>(cx: &ApiCx<'_, 'gc>, target: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
    if cx.spin_button_field(target).is_some() || cx.cancel_button_field(target).is_some() {
        return None;
    }
    let control = if cx.is_text_editable(target) {
        target
    } else {
        let root = cx.root_node(target, false);
        let host = cx.shadow_host(root)?;
        if cx
            .user_agent_shadow_root(host)
            .is_some_and(|ua| elise::Gc::ptr_eq(ua, root))
            && cx.is_text_editable(host)
        {
            host
        } else {
            return None;
        }
    };
    (!cx.is_inert(control) && !cx.is_disabled_form_control(control)).then_some(control)
}

/// Handles a non-canceled primary-button `mousedown` on `target` at viewport
/// point `point`: places the caret (single-click), extends from anchor
/// (Shift+click), selects a word (double-click), or selects a line / all
/// (triple-click), and returns drag tracking state for subsequent `mousemove`s.
pub(crate) fn mouse_down<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    point: PointF,
    click_count: i32,
    modifiers: u16,
    script_selected_control: Option<dom::NodeId>,
) -> Option<TextControlDrag> {
    let shift = modifiers & dom::modifiers::SHIFT != 0;
    let control_for_finalize = host.read(|cx| {
        let control = text_control_for_mouse(cx, target.get(cx.gc))?;
        cx.composition_state(control).map(|_| cx.root(control))
    });
    if let Some(control) = control_for_finalize {
        finalize_composition(host, &control);
    }
    let drag = host.mutate(|cx| {
        let control = text_control_for_mouse(cx, target.get(cx.gc))?;
        // If a `focus` listener during `mouse_focus` explicitly set this
        // control's selection via `select()` / `setSelectionRange()`, preserve
        // that selection on a plain single-click instead of collapsing it.
        if click_count == 1 && !shift && script_selected_control == Some(cx.node_id(control)) {
            return None;
        }
        let (offset, affinity) = cx
            .with_layout(control, |layout| {
                layout.text_control_offset_for_point(cx, control, point)
            })
            .flatten()?;
        let value = cx.text_control_display_value(control).to_str().into_owned();
        let current = cx.editable_text_selection(control).unwrap_or_default();
        let is_textarea = cx.is_textarea(control);
        let (new_sel, new_affinity, anchor_start, anchor_end, granularity) = if click_count >= 3 {
            let (l_start, l_end) = if is_textarea {
                cx.with_layout(control, |layout| {
                    layout.text_control_visual_line_bounds(cx, control, offset, affinity)
                })
                .flatten()
                .unwrap_or_else(|| (line_start(&value, offset), line_end(&value, offset)))
            } else {
                (0, utf16_len(&value))
            };
            (
                selection_between(l_start, l_end),
                CaretAffinity::Downstream,
                l_start,
                l_end,
                TextDragGranularity::Line,
            )
        } else if click_count == 2 {
            let (w_start, w_end) = word_range_at(&value, offset);
            (
                selection_between(w_start, w_end),
                CaretAffinity::Downstream,
                w_start,
                w_end,
                TextDragGranularity::Word,
            )
        } else if shift {
            let (anchor, _) = anchor_and_focus(current);
            (
                selection_between(anchor, offset),
                affinity,
                anchor,
                anchor,
                TextDragGranularity::Character,
            )
        } else {
            (
                selection_between(offset, offset),
                affinity,
                offset,
                offset,
                TextDragGranularity::Character,
            )
        };
        select_by_user(cx, control, new_sel);
        cx.set_editable_caret_affinity(control, new_affinity);
        Some(TextControlDrag {
            control: cx.root(control),
            anchor_start,
            anchor_end,
            granularity,
            last_point: point,
        })
    })?;
    reveal_caret(host, &drag.control);
    Some(drag)
}

/// Extends an active text control mouse selection drag to viewport `point`
/// and scrolls the moving selection endpoint into view.
pub(crate) fn mouse_drag<H: ScriptHost>(host: &mut H, drag: &mut TextControlDrag, point: PointF) {
    drag.last_point = point;
    let updated = host.mutate(|cx| {
        let control = drag.control.get(cx.gc);
        if !cx.is_connected(control) || !cx.is_text_editable(control) {
            return false;
        }
        let Some((offset, affinity)) = cx
            .with_layout(control, |layout| {
                layout.text_control_offset_for_point(cx, control, point)
            })
            .flatten()
        else {
            return false;
        };
        let (new_sel, new_affinity) = match drag.granularity {
            TextDragGranularity::Character => {
                (selection_between(drag.anchor_start, offset), affinity)
            }
            TextDragGranularity::Word => {
                let value = cx.text_control_display_value(control).to_str().into_owned();
                let (w_start, w_end) = word_range_at(&value, offset);
                if offset < drag.anchor_start {
                    (
                        selection_between(drag.anchor_end, w_start),
                        CaretAffinity::Downstream,
                    )
                } else if offset > drag.anchor_end {
                    (
                        selection_between(drag.anchor_start, w_end),
                        CaretAffinity::Upstream,
                    )
                } else {
                    (
                        selection_between(drag.anchor_start, drag.anchor_end),
                        CaretAffinity::Downstream,
                    )
                }
            }
            TextDragGranularity::Line => {
                let is_textarea = cx.is_textarea(control);
                let (l_start, l_end) = if is_textarea {
                    let value = cx.text_control_display_value(control).to_str().into_owned();
                    cx.with_layout(control, |layout| {
                        layout.text_control_visual_line_bounds(cx, control, offset, affinity)
                    })
                    .flatten()
                    .unwrap_or_else(|| (line_start(&value, offset), line_end(&value, offset)))
                } else {
                    let len = u32::try_from(cx.text_control_display_value(control).utf16_len())
                        .unwrap_or(u32::MAX);
                    (0, len)
                };
                if offset < drag.anchor_start {
                    (
                        selection_between(drag.anchor_end, l_start),
                        CaretAffinity::Downstream,
                    )
                } else if offset > drag.anchor_end {
                    (
                        selection_between(drag.anchor_start, l_end),
                        CaretAffinity::Upstream,
                    )
                } else {
                    (
                        selection_between(drag.anchor_start, drag.anchor_end),
                        CaretAffinity::Downstream,
                    )
                }
            }
        };
        select_by_user(cx, control, new_sel);
        cx.set_editable_caret_affinity(control, new_affinity);
        true
    });
    if updated {
        reveal_caret(host, &drag.control);
    }
}

/// Where the line `at` is on starts: after the newline before it.
fn line_start(value: &str, at: u32) -> u32 {
    let byte = byte_at(value, at);
    value[..byte]
        .rfind('\n')
        .map_or(0, |newline| unit_at(value, newline.saturating_add(1)))
}

/// Where it ends: at the newline after it, or the value's end.
fn line_end(value: &str, at: u32) -> u32 {
    let byte = byte_at(value, at);
    value[byte..].find('\n').map_or_else(
        || utf16_len(value),
        |newline| unit_at(value, byte.saturating_add(newline)),
    )
}

/// The selection's anchor and focus: the focus is the end that moves.
fn anchor_and_focus(selection: TextSelection) -> (u32, u32) {
    match selection.direction {
        SelectionDirection::Backward => (selection.end, selection.start),
        _ => (selection.start, selection.end),
    }
}

/// The selection from `anchor` to `focus`: backward if the focus is
/// before, forward if after, none if they are one.
fn selection_between(anchor: u32, focus: u32) -> TextSelection {
    let direction = match focus.cmp(&anchor) {
        std::cmp::Ordering::Less => SelectionDirection::Backward,
        std::cmp::Ordering::Greater => SelectionDirection::Forward,
        std::cmp::Ordering::Equal => SelectionDirection::None,
    };
    TextSelection {
        start: anchor.min(focus),
        end: anchor.max(focus),
        direction,
    }
}

/// HTML's `maxlength` as a valid non-negative integer, if it has one.
fn max_length<'gc>(cx: &ApiCx<'_, 'gc>, element: NodeRef<'gc>) -> Option<u32> {
    let value = cx.attribute_value_by_id(element, local::MAXLENGTH)?;
    let value = value.borrow().to_str().into_owned();
    value
        .trim_matches(|c: char| c.is_ascii_whitespace())
        .parse::<u32>()
        .ok()
}

/// `text` cut to what fits in `room` UTF-16 code units, whole grapheme
/// clusters only.
fn fitting(text: &str, room: u32) -> &str {
    let mut end = 0;
    for byte in GraphemeClusterSegmenter::new().segment_str(text) {
        if utf16_len(&text[..byte]) > room {
            break;
        }
        end = byte;
    }
    &text[..end]
}

/// A trusted UI event of `event_type` at `element` (bubbling, composed,
/// its view the element's window), made by `data` (an input event's or a
/// text event's), cancelable if `cancelable`: whether nobody canceled it.
fn fire_ui<H: ScriptHost>(
    host: &mut H,
    element: &NodeRoot,
    event_type: NameId,
    cancelable: bool,
    data: impl for<'gc> FnOnce(
        &ApiCx<'_, 'gc>,
        elise::Gc<'gc, dom::Event>,
        Option<elise::Gc<'gc, dom::Window>>,
    ),
) -> bool {
    let event = host.mutate(|cx| {
        let window = cx.target_window(TargetRef::Node(element.get(cx.gc)));
        let event = cx.create_event(
            event_type,
            EventFlags {
                bubbles: true,
                cancelable,
                composed: true,
                trusted: true,
            },
            window.map(|window| cx.window_context(window)),
        );
        data(cx, event, window);
        Persistent::new(cx.gc, event)
    });
    dispatch(host, &TargetRoot::Node(element.clone()), &event)
}

/// A trusted `beforeinput` (cancelable unless `insertCompositionText`) or
/// `input` (not cancelable), an `InputEvent` with `input_type`, `data`, and
/// `is_composing`: whether nobody canceled it.
fn fire_input_event<H: ScriptHost>(
    host: &mut H,
    element: &NodeRoot,
    event_type: NameId,
    input_type: &str,
    data: Option<&str>,
    is_composing: bool,
) -> bool {
    let info = InputEventInfo {
        detail: 0,
        data: data.map(dom::DomString::new),
        input_type: dom::DomString::new(input_type),
        is_composing,
    };
    let cancelable = event_type == event::BEFOREINPUT && input_type != "insertCompositionText";
    fire_ui(
        host,
        element,
        event_type,
        cancelable,
        |cx, event, window| {
            cx.set_input_event_data(event, window, &info);
        },
    )
}

/// Dispatches a trusted `CompositionEvent` (`compositionstart`,
/// `compositionupdate`, or `compositionend`) at `element` (bubbling, composed;
/// only `compositionstart` is cancelable per UI Events).
pub(crate) fn fire_composition_event<H: ScriptHost>(
    host: &mut H,
    element: &NodeRoot,
    event_type: NameId,
    data: &str,
) -> bool {
    fire_ui(
        host,
        element,
        event_type,
        event_type == event::COMPOSITIONSTART,
        |cx, event, window| {
            cx.set_composition_event_data(event, window, 0, data);
        },
    )
}

/// A trusted `textInput` (the legacy `TextEvent`, cancelable) with `data`:
/// whether nobody canceled it.
pub(crate) fn fire_text_input<H: ScriptHost>(host: &mut H, element: &NodeRoot, data: &str) -> bool {
    fire_ui(
        host,
        element,
        event::TEXT_INPUT,
        true,
        |cx, event, window| {
            cx.set_text_event_data(event, window, data);
        },
    )
}

/// A trusted `change` at `element`: bubbling, not cancelable, not
/// composed.
pub(crate) fn fire_change<H: ScriptHost>(host: &mut H, element: &NodeRoot) {
    host.mutate(|cx| cx.set_user_validity(element.get(cx.gc), true));
    fire_plain(host, element, event::CHANGE, false);
}

/// A trusted plain `input` at `element` (HTML's "fire an event named
/// input", as WebDriver's clear does): bubbling, composed, not cancelable.
/// Then what a media element's controls do.
pub(crate) fn fire_plain_input<H: ScriptHost>(host: &mut H, element: &NodeRoot) {
    fire_plain(host, element, event::INPUT, true);
    crate::media_controls::changed(host, element);
}

fn fire_plain<H: ScriptHost>(host: &mut H, element: &NodeRoot, event_type: NameId, composed: bool) {
    let event = host.mutate(|cx| {
        let window = cx.target_window(TargetRef::Node(element.get(cx.gc)));
        let event = cx.create_event(
            event_type,
            EventFlags {
                bubbles: true,
                cancelable: false,
                composed,
                trusted: true,
            },
            window.map(|window| cx.window_context(window)),
        );
        Persistent::new(cx.gc, event)
    });
    dispatch(host, &TargetRoot::Node(element.clone()), &event);
}

/// Whether the element is still one to edit, and connected, after
/// script ran.
fn still_editable<H: ScriptHost>(host: &mut H, element: &NodeRoot) -> bool {
    host.read(|cx| {
        let node = element.get(cx.gc);
        is_text_field(cx, node) && is_mutable(cx, node) && cx.is_connected(node)
    })
}

/// Scrolls `element`'s caret (the selection's moving focus endpoint) into view
/// through its inner editor, the control itself, and any ancestor scrollers
/// (Blink's `FrameSelection::RevealSelection`).
pub(crate) fn reveal_caret<H: ScriptHost>(host: &mut H, element: &NodeRoot) {
    let params = ScrollIntoViewParams {
        block: ScrollAlignment::Nearest,
        inline: ScrollAlignment::Nearest,
        nearest_only: false,
        behavior: gfx::ScrollBehaviorOption::Instant,
    };
    host.mutate(|cx| {
        let node = element.get(cx.gc);
        let Some(selection) = cx.editable_text_selection(node) else {
            return;
        };
        let (_, focus) = anchor_and_focus(selection);
        let _ = cx.with_layout(node, |layout| {
            layout.scroll_text_control_offset_into_view(cx, node, focus, params)
        });
    });
}

/// Resets single-line `<input>` horizontal inner-editor scroll back to 0 on
/// blur only when `text-overflow: ellipsis` applies so unfocused ellipsis
/// truncation starts from the beginning, while preserving `scrollLeft` on
/// plain `text-overflow: clip` inputs (matching Chrome).
pub(crate) fn did_blur<H: ScriptHost>(host: &mut H, element: &NodeRoot) {
    host.mutate(|cx| {
        let node = element.get(cx.gc);
        if !cx.is_text_editable(node) || cx.is_textarea(node) {
            return;
        }
        let Some(editor) = cx.inner_editor(node) else {
            return;
        };
        let document = cx.document_of(node);
        let has_ellipsis = cx
            .peek_layout(document, |layout| {
                layout.computed_style(cx, node).is_some_and(|style| {
                    style.text_overflow == computed_style::TextOverflow::Ellipsis
                })
            })
            .unwrap_or(false);
        if !has_ellipsis {
            return;
        }
        let (doc_id, editor_id) = (cx.node_id(document), cx.node_id(editor));
        cx.lend_layout(document, |layout| {
            layout.scroll_to(doc_id, editor_id, PointF::new(0.0, 0.0));
        });
    });
}

/// An edit of the control's selection, or of `range` (UTF-16 offsets)
/// if given, to `text`, as the user's: `beforeinput` with `input_type`
/// and `data`, then (with `text_input`) `textInput` with it, each may
/// cancel it; then the change, `input`, and caret scroll-into-view.
#[expect(
    clippy::too_many_arguments,
    reason = "internal helper threading DOM edit range, inputType/data, legacy textInput, and undo grouping"
)]
fn edit<H: ScriptHost>(
    host: &mut H,
    element: &NodeRoot,
    range: Option<(u32, u32)>,
    text: &str,
    input_type: &str,
    data: Option<&str>,
    text_input: Option<&str>,
    undo_kind: UndoEditKind,
    coalesce: bool,
) {
    if !fire_input_event(host, element, event::BEFOREINPUT, input_type, data, false)
        || !still_editable(host, element)
    {
        return;
    }
    if let Some(typed) = text_input
        && (!fire_text_input(host, element, typed) || !still_editable(host, element))
    {
        return;
    }
    host.mutate(|cx| {
        let node = element.get(cx.gc);
        let (start, end) = range.unwrap_or_else(|| {
            let current = cx.editable_text_selection(node).unwrap_or_default();
            (current.start, current.end)
        });
        cx.replace_by_user_with_kind(node, start, end, text, undo_kind, coalesce);
    });
    fire_input_event(host, element, event::INPUT, input_type, data, false);
    reveal_caret(host, element);
}

/// What the user typed, `text`, in `element` (the key's `keypress` wasn't
/// canceled; Blink's `EventHandler::HandleTextInputEvent`): in a text
/// control, it takes the selection's place, as much of it as `maxlength`
/// leaves room for; Enter (`"\r"`) is a line break in a `<textarea>`, and
/// commits an `<input>`'s change and triggers HTML implicit submission.
/// Whether `element` is a text control (or Enter-submittable `<input>`),
/// which takes the key: it does nothing else (a Space doesn't scroll).
pub fn type_text<H: ScriptHost>(host: &mut H, element: &NodeRoot, text: &str) -> bool {
    let (field, textarea, mutable, has_selection, room, enter_submits) = host.read(|cx| {
        let node = element.get(cx.gc);
        let current = cx.editable_text_selection(node).unwrap_or_default();
        let has_selection = current.start != current.end;
        let room = max_length(cx, node).map(|max| {
            let length =
                u32::try_from(cx.text_control_display_value(node).utf16_len()).unwrap_or(u32::MAX);
            // The selection is within the value: start <= end <= length.
            let unselected = length.saturating_sub(current.end.saturating_sub(current.start));
            max.saturating_sub(unselected)
        });
        (
            is_text_field(cx, node),
            cx.is_textarea(node),
            is_mutable(cx, node),
            has_selection,
            room,
            text == "\r" && crate::forms::can_implicit_submit_on_enter(cx, node),
        )
    });
    if !field {
        if enter_submits {
            crate::forms::implicit_submit(host, element);
            return true;
        }
        return false;
    }
    if text == "\r" && !textarea {
        commit(host, element);
        crate::forms::implicit_submit(host, element);
        return true;
    }
    if !mutable {
        return true;
    }
    if text == "\r" {
        edit(
            host,
            element,
            None,
            "\n",
            "insertLineBreak",
            None,
            Some("\n"),
            UndoEditKind::Replace,
            false,
        );
        return true;
    }
    let text = match room {
        Some(room) => fitting(text, room),
        None => text,
    };
    if !text.is_empty() {
        let coalesce = !has_selection && !text.chars().all(char::is_whitespace);
        edit(
            host,
            element,
            None,
            text,
            "insertText",
            Some(text),
            Some(text),
            UndoEditKind::Insert,
            coalesce,
        );
    }
    true
}

/// The user's selection: a new one that isn't empty queues `select`, as
/// the user selecting text does.
fn select_by_user<'gc>(cx: &ApiCx<'_, 'gc>, element: NodeRef<'gc>, new: TextSelection) {
    if cx.set_editable_selection_range(element, new.start, new.end, new.direction)
        && new.start != new.end
    {
        cx.queue_element_task(element, event::SELECT);
    }
}

/// Handles a non-canceled `keydown` on `element` if it is a text control and
/// `(key, modifiers)` maps to a text editing or navigation command. Returns
/// `true` when the key was consumed by the text control.
pub(crate) fn handle_keydown<H: ScriptHost>(
    host: &mut H,
    element: &NodeRoot,
    key: &str,
    modifiers: u16,
    mac: bool,
    preferred_x: &mut Option<(NodeRoot, f32)>,
) -> bool {
    let Some((value, current, cur_affinity, mutable, is_textarea)) = host.read(|cx| {
        let node = element.get(cx.gc);
        is_text_field(cx, node).then(|| {
            (
                cx.text_control_display_value(node).to_str().into_owned(),
                cx.editable_text_selection(node).unwrap_or_default(),
                cx.editable_caret_affinity(node),
                is_mutable(cx, node),
                cx.is_textarea(node),
            )
        })
    }) else {
        return false;
    };
    let Some(command) = editing_command_for(key, modifiers, mac, is_textarea) else {
        return false;
    };
    let (anchor, focus) = anchor_and_focus(current);
    let collapsed = current.start == current.end;
    let is_vertical = matches!(
        command,
        EditCommand::MoveUp { .. }
            | EditCommand::MoveDown { .. }
            | EditCommand::MovePageUp { .. }
            | EditCommand::MovePageDown { .. }
    );
    if !is_vertical {
        *preferred_x = None;
    }
    match command {
        EditCommand::MoveUp { extend }
        | EditCommand::MoveDown { extend }
        | EditCommand::MovePageUp { extend }
        | EditCommand::MovePageDown { extend } => {
            let step = match command {
                EditCommand::MoveUp { .. } => VerticalStep::Lines(-1),
                EditCommand::MoveDown { .. } => VerticalStep::Lines(1),
                EditCommand::MovePageUp { .. } => VerticalStep::Pages(-1),
                EditCommand::MovePageDown { .. } => VerticalStep::Pages(1),
                _ => VerticalStep::Lines(0),
            };
            let up = matches!(
                command,
                EditCommand::MoveUp { .. } | EditCommand::MovePageUp { .. }
            );
            let saved_x = preferred_x.as_ref().and_then(|(node, x)| {
                host.read(|cx| elise::Gc::ptr_eq(node.get(cx.gc), element.get(cx.gc)))
                    .then_some(*x)
            });
            let moved = host.mutate(|cx| {
                let node = element.get(cx.gc);
                cx.with_layout(node, |layout| {
                    layout.text_control_move_vertical(cx, node, focus, cur_affinity, saved_x, step)
                })
                .flatten()
            });
            if let Some((target, new_affinity, next_x)) = moved {
                *preferred_x = Some((element.clone(), next_x));
                let new = if extend {
                    selection_between(anchor, target)
                } else {
                    selection_between(target, target)
                };
                host.mutate(|cx| {
                    let node = element.get(cx.gc);
                    select_by_user(cx, node, new);
                    cx.set_editable_caret_affinity(node, new_affinity);
                });
                reveal_caret(host, element);
            } else {
                let fallback = if extend {
                    let target = if up { 0 } else { utf16_len(&value) };
                    Some((
                        selection_between(anchor, target),
                        if up {
                            CaretAffinity::Downstream
                        } else {
                            CaretAffinity::Upstream
                        },
                    ))
                } else if !collapsed {
                    let target = if up { current.start } else { current.end };
                    Some((selection_between(target, target), CaretAffinity::Downstream))
                } else if mac
                    && matches!(
                        command,
                        EditCommand::MoveUp { .. } | EditCommand::MoveDown { .. }
                    )
                {
                    let target = if up { 0 } else { utf16_len(&value) };
                    Some((
                        selection_between(target, target),
                        if up {
                            CaretAffinity::Downstream
                        } else {
                            CaretAffinity::Upstream
                        },
                    ))
                } else {
                    None
                };
                if let Some((new, affinity)) = fallback {
                    *preferred_x = None;
                    host.mutate(|cx| {
                        let node = element.get(cx.gc);
                        select_by_user(cx, node, new);
                        cx.set_editable_caret_affinity(node, affinity);
                    });
                    reveal_caret(host, element);
                }
            }
        }
        EditCommand::SelectAll => {
            let end = utf16_len(&value);
            let new = selection_between(0, end);
            host.mutate(|cx| select_by_user(cx, element.get(cx.gc), new));
        }
        EditCommand::Undo => {
            if !mutable || !host.read(|cx| cx.can_undo(element.get(cx.gc))) {
                return true;
            }
            if !fire_input_event(
                host,
                element,
                event::BEFOREINPUT,
                "historyUndo",
                None,
                false,
            ) || !still_editable(host, element)
            {
                return true;
            }
            let applied = host.mutate(|cx| cx.undo_edit(element.get(cx.gc)).is_some());
            if applied {
                fire_input_event(host, element, event::INPUT, "historyUndo", None, false);
                reveal_caret(host, element);
            }
        }
        EditCommand::Redo => {
            if !mutable || !host.read(|cx| cx.can_redo(element.get(cx.gc))) {
                return true;
            }
            if !fire_input_event(
                host,
                element,
                event::BEFOREINPUT,
                "historyRedo",
                None,
                false,
            ) || !still_editable(host, element)
            {
                return true;
            }
            let applied = host.mutate(|cx| cx.redo_edit(element.get(cx.gc)).is_some());
            if applied {
                fire_input_event(host, element, event::INPUT, "historyRedo", None, false);
                reveal_caret(host, element);
            }
        }
        EditCommand::DeleteBackward
        | EditCommand::DeleteForward
        | EditCommand::DeleteWordBackward
        | EditCommand::DeleteWordForward
        | EditCommand::DeleteLineBackward
        | EditCommand::DeleteLineForward => {
            if !mutable {
                return true;
            }
            let (start, end) = if !collapsed {
                (current.start, current.end)
            } else {
                match command {
                    EditCommand::DeleteBackward => {
                        (previous_boundary(&value, current.start), current.start)
                    }
                    EditCommand::DeleteForward => {
                        (current.start, next_boundary(&value, current.start))
                    }
                    EditCommand::DeleteWordBackward => {
                        (previous_word_boundary(&value, current.start), current.start)
                    }
                    EditCommand::DeleteWordForward => {
                        (current.start, next_word_boundary(&value, current.start))
                    }
                    EditCommand::DeleteLineBackward => {
                        (line_start(&value, current.start), current.start)
                    }
                    EditCommand::DeleteLineForward => {
                        (current.start, line_end(&value, current.start))
                    }
                    _ => (current.start, current.end),
                }
            };
            let (input_type, undo_kind, coalesce) = match command {
                EditCommand::DeleteBackward => (
                    "deleteContentBackward",
                    UndoEditKind::DeleteBackward,
                    collapsed,
                ),
                EditCommand::DeleteForward => (
                    "deleteContentForward",
                    UndoEditKind::DeleteForward,
                    collapsed,
                ),
                EditCommand::DeleteWordBackward => (
                    if collapsed {
                        "deleteWordBackward"
                    } else {
                        "deleteContentBackward"
                    },
                    UndoEditKind::Replace,
                    false,
                ),
                EditCommand::DeleteWordForward => (
                    if collapsed {
                        "deleteWordForward"
                    } else {
                        "deleteContentForward"
                    },
                    UndoEditKind::Replace,
                    false,
                ),
                EditCommand::DeleteLineBackward => (
                    if collapsed {
                        "deleteSoftLineBackward"
                    } else {
                        "deleteContentBackward"
                    },
                    UndoEditKind::Replace,
                    false,
                ),
                EditCommand::DeleteLineForward => (
                    if collapsed {
                        "deleteSoftLineForward"
                    } else {
                        "deleteContentForward"
                    },
                    UndoEditKind::Replace,
                    false,
                ),
                _ => ("deleteContentBackward", UndoEditKind::Replace, false),
            };
            if start != end {
                edit(
                    host,
                    element,
                    Some((start, end)),
                    "",
                    input_type,
                    None,
                    None,
                    undo_kind,
                    coalesce,
                );
            }
        }
        EditCommand::MoveLeft { extend }
        | EditCommand::MoveRight { extend }
        | EditCommand::MoveWordLeft { extend }
        | EditCommand::MoveWordRight { extend }
        | EditCommand::MoveLineStart { extend }
        | EditCommand::MoveLineEnd { extend }
        | EditCommand::MoveDocStart { extend }
        | EditCommand::MoveDocEnd { extend } => {
            let (target, new_affinity) = match command {
                EditCommand::MoveLeft { extend } if collapsed || extend => {
                    (previous_boundary(&value, focus), CaretAffinity::Downstream)
                }
                EditCommand::MoveLeft { .. } => (current.start, CaretAffinity::Downstream),
                EditCommand::MoveRight { extend } if collapsed || extend => {
                    (next_boundary(&value, focus), CaretAffinity::Downstream)
                }
                EditCommand::MoveRight { .. } => (current.end, CaretAffinity::Downstream),
                EditCommand::MoveWordLeft { .. } => (
                    previous_word_boundary(&value, focus),
                    CaretAffinity::Downstream,
                ),
                EditCommand::MoveWordRight { .. } => {
                    (next_word_boundary(&value, focus), CaretAffinity::Downstream)
                }
                EditCommand::MoveLineStart { .. } => {
                    let start = host
                        .mutate(|cx| {
                            let node = element.get(cx.gc);
                            cx.with_layout(node, |layout| {
                                layout.text_control_visual_line_bounds(
                                    cx,
                                    node,
                                    focus,
                                    cur_affinity,
                                )
                            })
                            .flatten()
                            .map(|(s, _)| s)
                        })
                        .unwrap_or_else(|| line_start(&value, focus));
                    (start, CaretAffinity::Downstream)
                }
                EditCommand::MoveLineEnd { .. } => {
                    let end = host
                        .mutate(|cx| {
                            let node = element.get(cx.gc);
                            cx.with_layout(node, |layout| {
                                layout.text_control_visual_line_bounds(
                                    cx,
                                    node,
                                    focus,
                                    cur_affinity,
                                )
                            })
                            .flatten()
                            .map(|(_, e)| e)
                        })
                        .unwrap_or_else(|| line_end(&value, focus));
                    (end, CaretAffinity::Upstream)
                }
                EditCommand::MoveDocStart { .. } => (0, CaretAffinity::Downstream),
                EditCommand::MoveDocEnd { .. } => (utf16_len(&value), CaretAffinity::Upstream),
                _ => (focus, CaretAffinity::Downstream),
            };
            let new = if extend {
                selection_between(anchor, target)
            } else {
                selection_between(target, target)
            };
            host.mutate(|cx| {
                let node = element.get(cx.gc);
                select_by_user(cx, node, new);
                cx.set_editable_caret_affinity(node, new_affinity);
            });
            reveal_caret(host, element);
        }
    }
    true
}

/// Commits the user's change of `element`'s value (HTML's "committing"
/// a text control's value, as it loses the focus or on Enter): `change`
/// if the value differs from what it was before the user's first change
/// since the last commit.
pub fn commit<H: ScriptHost>(host: &mut H, element: &NodeRoot) {
    if host.mutate(|cx| cx.commit_edit(element.get(cx.gc))) {
        fire_change(host, element);
    }
}

/// Returns the currently selected substring of a non-password text control for
/// `Selection.toString()`, or `None` if `node` is not a text control, is a
/// password input, or has no non-empty selection.
pub(crate) fn selected_text_for_selection_string<'gc>(
    cx: &ApiCx<'_, 'gc>,
    node: NodeRef<'gc>,
) -> Option<String> {
    if cx.input_kind(node) == Some(InputKind::Password) {
        return None;
    }
    selected_text_of(cx, node)
}

/// Returns the currently selected substring of a text control, or `None` if
/// the control has no non-empty selection or is not a text control.
fn selected_text_of<'gc>(cx: &ApiCx<'_, 'gc>, node: NodeRef<'gc>) -> Option<String> {
    if !is_text_field(cx, node) {
        return None;
    }
    let selection = cx.editable_text_selection(node)?;
    if selection.start >= selection.end {
        return None;
    }
    let value = cx.text_control_display_value(node);
    let text = value.to_str();
    let start_byte = byte_at(&text, selection.start);
    let end_byte = byte_at(&text, selection.end);
    (start_byte < end_byte).then(|| text[start_byte..end_byte].to_owned())
}

/// Normalizes pasted plain text for a text control: strips `\r`/`\n` for
/// single-line `<input>`, and converts `\r\n` and `\r` to `\n` for `<textarea>`.
fn normalize_pasted_text(text: &str, is_textarea: bool) -> String {
    if is_textarea {
        let mut out = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\r' {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                out.push('\n');
            } else {
                out.push(c);
            }
        }
        out
    } else {
        text.chars().filter(|c| !matches!(c, '\r' | '\n')).collect()
    }
}

/// Dispatches a trusted `ClipboardEvent` (`copy`, `cut`, or `paste`) with a
/// freshly created `DataTransfer` in `mode`, transitions the `DataTransfer` to
/// [`DataTransferMode::Protected`] immediately after dispatch finishes, runs a
/// microtask checkpoint, and returns `(not_canceled, modified, plain_text)`.
fn fire_clipboard_event<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    event_type: NameId,
    mode: DataTransferMode,
    seed_plain_text: Option<&str>,
) -> (bool, bool, String) {
    let (event, dt) = host.mutate(|cx| {
        let node = target.get(cx.gc);
        let window = cx.target_window(TargetRef::Node(node));
        let dt = cx.create_data_transfer(mode, "uninitialized");
        if let Some(text) = seed_plain_text {
            cx.data_transfer_seed(dt, "text/plain", text);
        }
        let event = cx.create_event(
            event_type,
            EventFlags {
                bubbles: true,
                cancelable: true,
                composed: true,
                trusted: true,
            },
            window.map(|window| cx.window_context(window)),
        );
        cx.set_clipboard_event_data(event, Some(dt));
        (Persistent::new(cx.gc, event), Persistent::new(cx.gc, dt))
    });
    let not_canceled = dispatch(host, &TargetRoot::Node(target.clone()), &event);
    let (modified, plain_text) = host.mutate(|cx| {
        let dt = dt.get(cx.gc);
        cx.data_transfer_set_mode(dt, DataTransferMode::Protected);
        (
            cx.data_transfer_was_modified(dt),
            cx.data_transfer_plain_text_internal(dt),
        )
    });
    host.perform_microtask_checkpoint();
    (not_canceled, modified, plain_text)
}

/// Handles a trusted `Copy` shortcut on `target`. Password inputs refuse copy
/// outright so their value never enters JS or the OS clipboard. Returns the
/// plain text to write to the browser's clipboard, if any.
pub(crate) fn handle_copy<H: ScriptHost>(host: &mut H, target: &NodeRoot) -> Option<String> {
    let is_password = host.read(|cx| cx.input_kind(target.get(cx.gc)) == Some(InputKind::Password));
    if is_password {
        return None;
    }
    let (not_canceled, modified, custom_text) =
        fire_clipboard_event(host, target, event::COPY, DataTransferMode::WriteOnly, None);
    if !not_canceled {
        return modified.then_some(custom_text);
    }
    host.mutate(|cx| {
        let node = target.get(cx.gc);
        if cx.input_kind(node) == Some(InputKind::Password) {
            return None;
        }
        selected_text_of(cx, node)
            .or_else(|| crate::selection::selected_text_for_copy(cx, cx.document_of(node)))
    })
}

/// Handles a trusted `Cut` shortcut on `target`. Password inputs and read-only
/// text controls refuse cut. Returns the plain text to write to the browser's
/// clipboard, if any.
pub(crate) fn handle_cut<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    preferred_x: &mut Option<(NodeRoot, f32)>,
) -> Option<String> {
    let (is_password, is_field, mutable) = host.read(|cx| {
        let node = target.get(cx.gc);
        (
            cx.input_kind(node) == Some(InputKind::Password),
            is_text_field(cx, node),
            is_mutable(cx, node),
        )
    });
    if is_password || (is_field && !mutable) {
        return None;
    }
    let (not_canceled, modified, custom_text) =
        fire_clipboard_event(host, target, event::CUT, DataTransferMode::WriteOnly, None);
    if !not_canceled {
        return modified.then_some(custom_text);
    }
    if !is_field {
        return crate::content_editable::handle_cut(host, target, preferred_x);
    }
    let selected = host.read(|cx| {
        let node = target.get(cx.gc);
        if cx.input_kind(node) == Some(InputKind::Password)
            || !is_text_field(cx, node)
            || !is_mutable(cx, node)
            || !cx.is_connected(node)
        {
            return None;
        }
        selected_text_of(cx, node)
    })?;
    if !fire_input_event(host, target, event::BEFOREINPUT, "deleteByCut", None, false)
        || !still_editable(host, target)
    {
        return None;
    }
    let cut_text = host.mutate(|cx| {
        let node = target.get(cx.gc);
        if cx.input_kind(node) == Some(InputKind::Password) {
            return None;
        }
        let current = cx.editable_text_selection(node)?;
        if current.start >= current.end {
            return None;
        }
        let text = selected_text_of(cx, node).unwrap_or(selected);
        cx.replace_by_user_with_kind(
            node,
            current.start,
            current.end,
            "",
            UndoEditKind::Replace,
            false,
        );
        Some(text)
    })?;
    *preferred_x = None;
    fire_input_event(host, target, event::INPUT, "deleteByCut", None, false);
    reveal_caret(host, target);
    Some(cut_text)
}

/// Handles plain-text clipboard delivery for a trusted `Paste` shortcut on
/// `target`: dispatches `paste` with a read-only `DataTransfer`, and if not
/// canceled and `target` is a mutable text control, inserts the sanitized and
/// `maxlength`-capped text via `beforeinput("insertFromPaste")` -> edit ->
/// `input("insertFromPaste")`.
pub(crate) fn handle_paste<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    text: Option<&str>,
    preferred_x: &mut Option<(NodeRoot, f32)>,
) {
    let (not_canceled, _, _) =
        fire_clipboard_event(host, target, event::PASTE, DataTransferMode::ReadOnly, text);
    if !not_canceled {
        return;
    }
    let Some(raw) = text else {
        return;
    };
    if raw.is_empty() {
        return;
    }
    let (is_field, editable, is_textarea, room) = host.read(|cx| {
        let node = target.get(cx.gc);
        if !is_text_field(cx, node) {
            return (false, false, false, None);
        }
        if !is_mutable(cx, node) || !cx.is_connected(node) {
            return (true, false, false, None);
        }
        let current = cx.editable_text_selection(node).unwrap_or_default();
        let room = max_length(cx, node).map(|max| {
            let length =
                u32::try_from(cx.text_control_display_value(node).utf16_len()).unwrap_or(u32::MAX);
            let unselected = length.saturating_sub(current.end.saturating_sub(current.start));
            max.saturating_sub(unselected)
        });
        (true, true, cx.is_textarea(node), room)
    });
    if !is_field {
        crate::content_editable::handle_paste(host, target, raw, preferred_x);
        return;
    }
    if !editable {
        return;
    }
    let normalized = normalize_pasted_text(raw, is_textarea);
    let to_insert = match room {
        Some(room) => fitting(&normalized, room),
        None => &normalized,
    };
    if to_insert.is_empty() {
        return;
    }
    *preferred_x = None;
    edit(
        host,
        target,
        None,
        to_insert,
        "insertFromPaste",
        Some(to_insert),
        None,
        UndoEditKind::Replace,
        false,
    );
}

/// Converts a platform IME preedit UTF-8 byte range `(start, end)` into UTF-16
/// code-unit offsets within `normalized`.
pub(crate) fn utf8_cursor_to_utf16(
    raw: &str,
    normalized: &str,
    is_textarea: bool,
    cursor: (u32, u32),
) -> (u32, u32) {
    let map_offset = |byte: u32| -> u32 {
        let mut b = usize::try_from(byte).unwrap_or(usize::MAX).min(raw.len());
        while b > 0 && !raw.is_char_boundary(b) {
            b = b.saturating_sub(1);
        }
        if raw == normalized {
            unit_at(raw, b)
        } else {
            let prefix = normalize_pasted_text(&raw[..b], is_textarea);
            utf16_len(&prefix).min(utf16_len(normalized))
        }
    };
    (map_offset(cursor.0), map_offset(cursor.1))
}

/// Finalizes any active IME composition on `element` in place (on blur or
/// pointer click), keeping its preedit text as committed text and dispatching
/// `compositionend`. Handles both text controls and `contenteditable` regions.
pub(crate) fn finalize_composition<H: ScriptHost>(host: &mut H, element: &NodeRoot) {
    let committed = host.mutate(|cx| cx.finish_composition_in_place(element.get(cx.gc)));
    if let Some(committed) = committed {
        let _ = fire_composition_event(host, element, event::COMPOSITIONEND, &committed.to_str());
        return;
    }
    crate::content_editable::finalize_composition(host, element);
}

/// Handles an OS IME preedit update (`InputEvent::ImePreedit`) on `target`:
/// starts a composition on first non-empty preedit (`compositionstart`),
/// replaces the active preedit span (`beforeinput("insertCompositionText")` ->
/// DOM update -> `compositionupdate` -> `input("insertCompositionText")`), or
/// cancels an active composition when `text` is empty (`compositionend`).
pub(crate) fn handle_ime_preedit<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    text: &str,
    cursor: Option<(u32, u32)>,
    preferred_x: &mut Option<(NodeRoot, f32)>,
) {
    let (is_field, editable, is_textarea, is_password, was_composing, selected_data) =
        host.read(|cx| {
            let node = target.get(cx.gc);
            let is_field = is_text_field(cx, node);
            let editable = is_field && is_mutable(cx, node) && cx.is_connected(node);
            let is_textarea = cx.is_textarea(node);
            let is_password = cx.input_kind(node) == Some(InputKind::Password);
            let was_composing = cx.composition_state(node).is_some();
            let selected_data = if !was_composing {
                selected_text_of(cx, node).unwrap_or_default()
            } else {
                String::new()
            };
            (
                is_field,
                editable,
                is_textarea,
                is_password,
                was_composing,
                selected_data,
            )
        });
    if !is_field {
        crate::content_editable::handle_ime_preedit(host, target, text, cursor, preferred_x);
        return;
    }
    if !editable || is_password {
        return;
    }
    *preferred_x = None;
    if text.is_empty() {
        if !was_composing {
            return;
        }
        let _ = fire_input_event(
            host,
            target,
            event::BEFOREINPUT,
            "insertCompositionText",
            Some(""),
            true,
        );
        if !still_editable(host, target) {
            return;
        }
        let canceled = host.mutate(|cx| cx.cancel_composition(target.get(cx.gc)));
        if canceled {
            let _ = fire_input_event(
                host,
                target,
                event::INPUT,
                "insertCompositionText",
                Some(""),
                true,
            );
            let _ = fire_composition_event(host, target, event::COMPOSITIONEND, "");
            reveal_caret(host, target);
        }
        return;
    }
    if !was_composing {
        let _ = fire_composition_event(host, target, event::COMPOSITIONSTART, &selected_data);
        if !still_editable(host, target) {
            return;
        }
    }
    let normalized = normalize_pasted_text(text, is_textarea);
    let cursor_u16 = cursor.map(|c| utf8_cursor_to_utf16(text, &normalized, is_textarea, c));
    let _ = fire_input_event(
        host,
        target,
        event::BEFOREINPUT,
        "insertCompositionText",
        Some(&normalized),
        true,
    );
    if !still_editable(host, target) {
        return;
    }
    host.mutate(|cx| {
        let _ = cx.update_composition_text(target.get(cx.gc), &normalized, cursor_u16);
    });
    let _ = fire_composition_event(host, target, event::COMPOSITIONUPDATE, &normalized);
    let _ = fire_input_event(
        host,
        target,
        event::INPUT,
        "insertCompositionText",
        Some(&normalized),
        true,
    );
    reveal_caret(host, target);
}

/// Handles an OS IME commit (`InputEvent::ImeCommit`) on `target`: commits an
/// active composition into a single undo step and dispatches
/// `beforeinput("insertCompositionText")` -> `input("insertCompositionText")` ->
/// `compositionend`, or delegates direct commits without a preceding preedit
/// to [`type_text`] (`insertText`).
pub(crate) fn handle_ime_commit<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    text: &str,
    preferred_x: &mut Option<(NodeRoot, f32)>,
) {
    let (is_field, editable, is_textarea, is_password, comp_state, room) = host.read(|cx| {
        let node = target.get(cx.gc);
        let is_field = is_text_field(cx, node);
        let editable = is_field && is_mutable(cx, node) && cx.is_connected(node);
        let is_textarea = cx.is_textarea(node);
        let is_password = cx.input_kind(node) == Some(InputKind::Password);
        let comp_state = cx.composition_state(node);
        let room = comp_state.and_then(|comp| {
            max_length(cx, node).map(|max| {
                let length = u32::try_from(cx.text_control_display_value(node).utf16_len())
                    .unwrap_or(u32::MAX);
                let comp_len = comp.range_end.saturating_sub(comp.range_start);
                let outside = length.saturating_sub(comp_len);
                max.saturating_sub(outside)
            })
        });
        (
            is_field,
            editable,
            is_textarea,
            is_password,
            comp_state,
            room,
        )
    });
    if !is_field {
        crate::content_editable::handle_ime_commit(host, target, text, preferred_x);
        return;
    }
    if !editable || is_password {
        return;
    }
    *preferred_x = None;
    let normalized = normalize_pasted_text(text, is_textarea);
    if comp_state.is_none() {
        if !normalized.is_empty() {
            let _ = type_text(host, target, &normalized);
        }
        return;
    }
    let committed = match room {
        Some(room) => fitting(&normalized, room),
        None => &normalized,
    };
    let _ = fire_input_event(
        host,
        target,
        event::BEFOREINPUT,
        "insertCompositionText",
        Some(committed),
        true,
    );
    if !still_editable(host, target) {
        return;
    }
    let did_commit = host.mutate(|cx| cx.commit_composition(target.get(cx.gc), committed));
    if did_commit {
        let _ = fire_input_event(
            host,
            target,
            event::INPUT,
            "insertCompositionText",
            Some(committed),
            false,
        );
        let _ = fire_composition_event(host, target, event::COMPOSITIONEND, committed);
        reveal_caret(host, target);
    }
}

#[cfg(test)]
mod tests {
    use dom::modifiers;

    use super::*;

    #[test]
    fn boundaries_are_grapheme_clusters_in_utf16() {
        // e + combining acute, an emoji with a skin tone (two surrogate
        // pairs), x.
        let value = "e\u{301}\u{1F44D}\u{1F3FD}x";
        assert_eq!(boundaries(value), [0, 2, 6, 7]);
        assert_eq!(previous_boundary(value, 6), 2);
        assert_eq!(previous_boundary(value, 0), 0);
        assert_eq!(next_boundary(value, 2), 6);
        assert_eq!(next_boundary(value, 7), 7);
        assert_eq!(byte_at(value, 2), 3);
        assert_eq!(fitting(value, 5), "e\u{301}");
        assert_eq!(fitting(value, 6), "e\u{301}\u{1F44D}\u{1F3FD}");
    }

    #[test]
    fn lines_end_at_newlines() {
        let value = "ab\ncd\n";
        assert_eq!((line_start(value, 4), line_end(value, 4)), (3, 5));
        assert_eq!((line_start(value, 2), line_end(value, 2)), (0, 2));
        assert_eq!((line_start(value, 6), line_end(value, 6)), (6, 6));
    }

    #[test]
    fn word_boundaries_skip_whitespace_and_handle_surrogates() {
        let value = "hello   world, \u{1F600} ok";
        // "hello" (0..5), "   " (5..8), "world" (8..13), "," (13..14),
        // " " (14..15), emoji (15..17), " " (17..18), "ok" (18..20).
        assert_eq!(next_word_boundary(value, 0), 5);
        assert_eq!(next_word_boundary(value, 5), 13);
        assert_eq!(next_word_boundary(value, 13), 14);
        assert_eq!(next_word_boundary(value, 14), 17);
        assert_eq!(next_word_boundary(value, 17), 20);
        assert_eq!(next_word_boundary(value, 20), 20);

        assert_eq!(previous_word_boundary(value, 20), 18);
        assert_eq!(previous_word_boundary(value, 18), 15);
        assert_eq!(previous_word_boundary(value, 15), 13);
        assert_eq!(previous_word_boundary(value, 13), 8);
        assert_eq!(previous_word_boundary(value, 8), 0);
        assert_eq!(previous_word_boundary(value, 0), 0);

        // Trailing/leading whitespace collapses to the ends.
        assert_eq!(previous_word_boundary("   abc", 3), 0);
        assert_eq!(next_word_boundary("abc   ", 3), 6);
    }

    #[test]
    fn editing_shortcuts_match_windows_and_macos_conventions() {
        // Non-mac (Windows/Linux): Ctrl is primary and word modifier.
        assert_eq!(
            editing_command_for("a", modifiers::CTRL, false, false),
            Some(EditCommand::SelectAll)
        );
        assert_eq!(
            editing_command_for("A", modifiers::CTRL, false, false),
            Some(EditCommand::SelectAll)
        );
        assert_eq!(
            editing_command_for("a", modifiers::META, false, false),
            None
        );
        assert_eq!(
            editing_command_for("z", modifiers::CTRL, false, false),
            Some(EditCommand::Undo)
        );
        assert_eq!(
            editing_command_for("z", modifiers::CTRL | modifiers::SHIFT, false, false),
            Some(EditCommand::Redo)
        );
        assert_eq!(
            editing_command_for("y", modifiers::CTRL, false, false),
            Some(EditCommand::Redo)
        );
        assert_eq!(
            editing_command_for("ArrowLeft", modifiers::CTRL, false, false),
            Some(EditCommand::MoveWordLeft { extend: false })
        );
        assert_eq!(
            editing_command_for(
                "ArrowRight",
                modifiers::CTRL | modifiers::SHIFT,
                false,
                false
            ),
            Some(EditCommand::MoveWordRight { extend: true })
        );
        assert_eq!(
            editing_command_for("Backspace", modifiers::CTRL, false, false),
            Some(EditCommand::DeleteWordBackward)
        );
        assert_eq!(
            editing_command_for("Delete", modifiers::CTRL, false, false),
            Some(EditCommand::DeleteWordForward)
        );
        assert_eq!(
            editing_command_for("Home", modifiers::CTRL, false, true),
            Some(EditCommand::MoveDocStart { extend: false })
        );
        assert_eq!(
            editing_command_for("End", modifiers::CTRL | modifiers::SHIFT, false, true),
            Some(EditCommand::MoveDocEnd { extend: true })
        );
        // Non-editing shortcuts stay unconsumed.
        assert_eq!(
            editing_command_for("r", modifiers::CTRL, false, false),
            None
        );
        assert_eq!(editing_command_for("ArrowUp", 0, false, false), None);

        // macOS: Meta is primary, Alt is word modifier.
        assert_eq!(
            editing_command_for("a", modifiers::META, true, false),
            Some(EditCommand::SelectAll)
        );
        assert_eq!(
            editing_command_for("z", modifiers::META, true, false),
            Some(EditCommand::Undo)
        );
        assert_eq!(
            editing_command_for("z", modifiers::META | modifiers::SHIFT, true, false),
            Some(EditCommand::Redo)
        );
        assert_eq!(editing_command_for("y", modifiers::META, true, false), None);
        assert_eq!(
            editing_command_for("ArrowLeft", modifiers::ALT, true, false),
            Some(EditCommand::MoveWordLeft { extend: false })
        );
        assert_eq!(
            editing_command_for(
                "ArrowRight",
                modifiers::META | modifiers::SHIFT,
                true,
                false
            ),
            Some(EditCommand::MoveLineEnd { extend: true })
        );
        assert_eq!(
            editing_command_for("ArrowUp", modifiers::META, true, true),
            Some(EditCommand::MoveDocStart { extend: false })
        );
        assert_eq!(
            editing_command_for("ArrowDown", modifiers::META | modifiers::SHIFT, true, true),
            Some(EditCommand::MoveDocEnd { extend: true })
        );
        assert_eq!(
            editing_command_for("Backspace", modifiers::ALT, true, false),
            Some(EditCommand::DeleteWordBackward)
        );
        assert_eq!(
            editing_command_for("Backspace", modifiers::META, true, false),
            Some(EditCommand::DeleteLineBackward)
        );
        assert_eq!(
            editing_command_for("Delete", modifiers::META, true, false),
            Some(EditCommand::DeleteLineForward)
        );

        // Textarea vertical & page navigation (unmodified on textarea only; not on input).
        assert_eq!(
            editing_command_for("ArrowUp", 0, false, true),
            Some(EditCommand::MoveUp { extend: false })
        );
        assert_eq!(
            editing_command_for("ArrowDown", modifiers::SHIFT, false, true),
            Some(EditCommand::MoveDown { extend: true })
        );
        assert_eq!(
            editing_command_for("PageUp", 0, false, true),
            Some(EditCommand::MovePageUp { extend: false })
        );
        assert_eq!(
            editing_command_for("PageDown", modifiers::SHIFT, true, true),
            Some(EditCommand::MovePageDown { extend: true })
        );
        assert_eq!(editing_command_for("PageUp", 0, false, false), None);
        assert_eq!(editing_command_for("ArrowDown", 0, false, false), None);
    }

    #[test]
    fn word_range_at_selects_word_and_handles_edges_and_surrogates() {
        let value = "hello   world \u{1F600}";
        assert_eq!(word_range_at(value, 0), (0, 5));
        assert_eq!(word_range_at(value, 2), (0, 5));
        // Boundary between word and trailing whitespace prefers the preceding word.
        assert_eq!(word_range_at(value, 5), (0, 5));
        // Inside whitespace selects the whitespace run.
        assert_eq!(word_range_at(value, 6), (5, 8));
        assert_eq!(word_range_at(value, 10), (8, 13));
        // End of string selects the last token (surrogate pair emoji: 14..16).
        assert_eq!(word_range_at(value, 14), (14, 16));
        assert_eq!(word_range_at(value, 16), (14, 16));
        assert_eq!(word_range_at("", 0), (0, 0));
    }
}
