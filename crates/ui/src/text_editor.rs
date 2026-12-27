//! Single-line plain text editing state and geometry (Chromium's
//! `gfx::RenderText` single-line editing model).
//!
//! Stores a single-line UTF-8 buffer, logical selection (`anchor` / `focus`
//! byte offsets plus bidi caret [`Affinity`]), optional IME composition range,
//! and a lazily refreshed [`TextLine`]. Horizontal arrow navigation moves
//! visually along the UAX #9 reordered runs while edits and selections operate
//! on logical byte ranges.

use std::ops::Range;

use gfx::RectF;
use text::{
    next_grapheme_boundary, next_word_boundary, prev_grapheme_boundary, prev_word_boundary,
};

use crate::text::{LabelStyle, TextContexts, TextLine};

/// Which side of a byte boundary the caret attaches to at bidi run edges
/// (Chromium's `gfx::LogicalCursorDirection`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Affinity {
    /// Attached to the grapheme starting at `focus` (`CURSOR_FORWARD`).
    #[default]
    Downstream,
    /// Attached to the grapheme ending at `focus` (`CURSOR_BACKWARD`).
    Upstream,
}

/// One visual grapheme cell along a shaped line, in left-to-right screen order.
#[derive(Debug, Clone, Copy)]
struct VisualCell {
    byte_start: usize,
    byte_end: usize,
    is_rtl: bool,
    x_left: f32,
    x_right: f32,
}

impl VisualCell {
    /// Caret `(byte_offset, affinity)` at this cell's visual left edge.
    fn left_caret(self) -> (usize, Affinity) {
        if self.is_rtl {
            (self.byte_end, Affinity::Upstream)
        } else {
            (self.byte_start, Affinity::Downstream)
        }
    }

    /// Caret `(byte_offset, affinity)` at this cell's visual right edge.
    fn right_caret(self) -> (usize, Affinity) {
        if self.is_rtl {
            (self.byte_start, Affinity::Downstream)
        } else {
            (self.byte_end, Affinity::Upstream)
        }
    }
}

/// Single-line plain text editor backing UI text fields such as the omnibox.
pub struct SingleLineEditor {
    text: String,
    font_size: f32,
    /// Selection start byte offset (UTF-8 char boundary in `text`).
    anchor: usize,
    /// Active caret byte offset (UTF-8 char boundary in `text`).
    focus: usize,
    affinity: Affinity,
    /// Active IME preedit byte range within `text`.
    compose: Option<Range<usize>>,
    /// Cached shaped single line; `None` until [`Self::refresh_layout`].
    line: Option<TextLine>,
}

impl SingleLineEditor {
    /// Creates an empty single-line editor at `font_size` CSS px.
    pub fn new(font_size: f32) -> Self {
        Self {
            text: String::new(),
            font_size,
            anchor: 0,
            focus: 0,
            affinity: Affinity::Downstream,
            compose: None,
            line: None,
        }
    }

    /// The current full text buffer (including any active IME preedit).
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Replaces the entire buffer, clearing any selection and IME composition,
    /// and placing the caret at the start.
    pub fn set_text(&mut self, text: &str) {
        self.text.clear();
        self.text.push_str(text);
        self.anchor = 0;
        self.focus = 0;
        self.affinity = Affinity::Downstream;
        self.compose = None;
        self.line = None;
    }

    /// Returns the currently selected slice, or `None` when the selection is
    /// collapsed.
    pub fn selected_text(&self) -> Option<&str> {
        let range = self.selection_range()?;
        self.text.get(range)
    }

    /// Returns the logical `start..end` byte range of a non-empty selection.
    pub fn selection_range(&self) -> Option<Range<usize>> {
        if self.anchor == self.focus {
            None
        } else {
            Some(self.anchor.min(self.focus)..self.anchor.max(self.focus))
        }
    }

    /// Whether an IME composition is currently active.
    pub fn is_composing(&self) -> bool {
        self.compose.is_some()
    }

    /// The byte range of the active IME composition in [`Self::text`], if any.
    pub fn raw_compose(&self) -> Option<Range<usize>> {
        self.compose.clone()
    }

    /// Ensures the cached [`TextLine`] matches the current text buffer.
    pub fn refresh_layout(&mut self, ctx: &mut TextContexts) {
        if self.line.is_none() {
            self.line = Some(ctx.label_styled(&self.text, LabelStyle::new(self.font_size)));
        }
    }

    /// Returns the cached [`TextLine`] if [`Self::refresh_layout`] has run
    /// since the last text mutation.
    pub fn try_layout(&self) -> Option<&TextLine> {
        self.line.as_ref()
    }

    /// Replaces the active selection (or inserts at the caret) with `inserted`,
    /// collapsing the selection to the end of the inserted text.
    pub fn insert_or_replace_selection(&mut self, inserted: &str) {
        let range = self.replace_range();
        let start = range.start;
        self.text.replace_range(range, inserted);
        let end = start.saturating_add(inserted.len());
        self.anchor = end;
        self.focus = end;
        self.affinity = Affinity::Upstream;
        self.compose = None;
        self.line = None;
    }

    /// Deletes the active selection if non-empty.
    pub fn delete_selection(&mut self) {
        let Some(range) = self.selection_range() else {
            return;
        };
        let start = range.start;
        self.text.replace_range(range, "");
        self.anchor = start;
        self.focus = start;
        self.affinity = Affinity::Downstream;
        self.compose = None;
        self.line = None;
    }

    /// Deletes the active selection, or the grapheme cluster logically before
    /// the caret.
    pub fn backdelete(&mut self) {
        if self.selection_range().is_some() {
            self.delete_selection();
            return;
        }
        let prev = prev_grapheme_boundary(&self.text, self.focus);
        if prev < self.focus {
            self.text.replace_range(prev..self.focus, "");
            self.anchor = prev;
            self.focus = prev;
            self.affinity = Affinity::Downstream;
            self.compose = None;
            self.line = None;
        }
    }

    /// Deletes the active selection, or the word logically before the caret.
    pub fn backdelete_word(&mut self) {
        if self.selection_range().is_some() {
            self.delete_selection();
            return;
        }
        let prev = prev_word_boundary(&self.text, self.focus);
        if prev < self.focus {
            self.text.replace_range(prev..self.focus, "");
            self.anchor = prev;
            self.focus = prev;
            self.affinity = Affinity::Downstream;
            self.compose = None;
            self.line = None;
        }
    }

    /// Deletes the active selection, or the grapheme cluster logically after
    /// the caret.
    pub fn delete(&mut self) {
        if self.selection_range().is_some() {
            self.delete_selection();
            return;
        }
        let next = next_grapheme_boundary(&self.text, self.focus);
        if next > self.focus {
            self.text.replace_range(self.focus..next, "");
            self.anchor = self.focus;
            self.affinity = Affinity::Downstream;
            self.compose = None;
            self.line = None;
        }
    }

    /// Deletes the active selection, or the word logically after the caret.
    pub fn delete_word(&mut self) {
        if self.selection_range().is_some() {
            self.delete_selection();
            return;
        }
        let next = next_word_boundary(&self.text, self.focus);
        if next > self.focus {
            self.text.replace_range(self.focus..next, "");
            self.anchor = self.focus;
            self.affinity = Affinity::Downstream;
            self.compose = None;
            self.line = None;
        }
    }

    /// Selects the entire buffer.
    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.focus = self.text.len();
        self.affinity = Affinity::Upstream;
    }

    /// Moves the caret to the logical start of the text (`0`).
    pub fn move_to_text_start(&mut self) {
        self.anchor = 0;
        self.focus = 0;
        self.affinity = Affinity::Downstream;
    }

    /// Moves the caret to the start of the line.
    pub fn move_to_line_start(&mut self) {
        self.move_to_text_start();
    }

    /// Extends the selection to the start of the line.
    pub fn select_to_line_start(&mut self) {
        self.focus = 0;
        self.affinity = Affinity::Downstream;
    }

    /// Moves the caret to the end of the line.
    pub fn move_to_line_end(&mut self) {
        let end = self.text.len();
        self.anchor = end;
        self.focus = end;
        self.affinity = Affinity::Upstream;
    }

    /// Extends the selection to the end of the line.
    pub fn select_to_line_end(&mut self) {
        self.focus = self.text.len();
        self.affinity = Affinity::Upstream;
    }

    /// Moves the caret one grapheme visually left, or collapses an active
    /// selection to its visually leftmost edge.
    pub fn move_left(&mut self, ctx: &mut TextContexts) {
        self.step_visual_grapheme(ctx, false, false);
    }

    /// Moves the caret one grapheme visually right, or collapses an active
    /// selection to its visually rightmost edge.
    pub fn move_right(&mut self, ctx: &mut TextContexts) {
        self.step_visual_grapheme(ctx, true, false);
    }

    /// Extends the selection one grapheme visually left.
    pub fn select_left(&mut self, ctx: &mut TextContexts) {
        self.step_visual_grapheme(ctx, false, true);
    }

    /// Extends the selection one grapheme visually right.
    pub fn select_right(&mut self, ctx: &mut TextContexts) {
        self.step_visual_grapheme(ctx, true, true);
    }

    /// Moves the caret one word visually left.
    pub fn move_word_left(&mut self, ctx: &mut TextContexts) {
        self.step_visual_word(ctx, false, false);
    }

    /// Moves the caret one word visually right.
    pub fn move_word_right(&mut self, ctx: &mut TextContexts) {
        self.step_visual_word(ctx, true, false);
    }

    /// Extends the selection one word visually left.
    pub fn select_word_left(&mut self, ctx: &mut TextContexts) {
        self.step_visual_word(ctx, false, true);
    }

    /// Extends the selection one word visually right.
    pub fn select_word_right(&mut self, ctx: &mut TextContexts) {
        self.step_visual_word(ctx, true, true);
    }

    /// Places the caret at visual horizontal coordinate `x` (px from text
    /// origin), clearing any selection.
    pub fn move_to_point(&mut self, ctx: &mut TextContexts, x: f32) {
        let (byte, affinity) = self.hit_test_x(ctx, x);
        self.anchor = byte;
        self.focus = byte;
        self.affinity = affinity;
    }

    /// Extends the selection from `anchor` to visual horizontal coordinate `x`.
    pub fn extend_selection_to_point(&mut self, ctx: &mut TextContexts, x: f32) {
        let (byte, affinity) = self.hit_test_x(ctx, x);
        self.focus = byte;
        self.affinity = affinity;
    }

    /// Shift-click extension to visual horizontal coordinate `x`.
    pub fn shift_click_extension(&mut self, ctx: &mut TextContexts, x: f32) {
        self.extend_selection_to_point(ctx, x);
    }

    /// Updates or starts an IME preedit string at the current caret/selection.
    /// `cursor` gives optional `(anchor, focus)` byte offsets relative to
    /// `composed`.
    pub fn set_compose(&mut self, composed: &str, cursor: Option<(usize, usize)>) {
        let range = self.replace_range();
        let start = range.start;
        self.text.replace_range(range, composed);
        let end = start.saturating_add(composed.len());
        self.compose = Some(start..end);
        let (c_anchor, c_focus) = match cursor {
            Some((a, b)) => (
                start.saturating_add(clamp_char_boundary(composed, a)),
                start.saturating_add(clamp_char_boundary(composed, b)),
            ),
            None => (end, end),
        };
        self.anchor = c_anchor;
        self.focus = c_focus;
        self.affinity = Affinity::Upstream;
        self.line = None;
    }

    /// Cancels any active IME composition, removing the preedit text and
    /// restoring the caret to where composition began.
    pub fn clear_compose(&mut self) {
        let Some(range) = self.compose.take() else {
            return;
        };
        let start = range.start.min(self.text.len());
        let end = range.end.min(self.text.len());
        if start <= end && self.text.is_char_boundary(start) && self.text.is_char_boundary(end) {
            self.text.replace_range(start..end, "");
        }
        self.anchor = start;
        self.focus = start;
        self.affinity = Affinity::Downstream;
        self.line = None;
    }

    /// Keeps the text of any active IME composition as if it had been typed,
    /// with the caret after it (Chromium's `ConfirmCompositionText`).
    pub fn confirm_compose(&mut self) {
        let Some(range) = self.compose.take() else {
            return;
        };
        self.anchor = range.end;
        self.focus = range.end;
        self.affinity = Affinity::Upstream;
    }

    /// Visual caret rectangle (`width` px wide, full line height) relative to
    /// the text origin, or `None` if layout has not been refreshed yet.
    pub fn cursor_geometry(&self, width: f32) -> Option<RectF> {
        let line = self.line.as_ref()?;
        let cells = build_visual_cells(&self.text, line);
        let x = caret_x_from_cells(&cells, self.focus, self.affinity);
        Some(RectF::new(x, 0.0, width, line.height()))
    }

    /// Visual highlight rectangles for the active selection (splits cleanly
    /// across mixed bidi runs), relative to the text origin.
    pub fn selection_geometry(&self) -> Vec<RectF> {
        let (Some(line), Some(range)) = (self.line.as_ref(), self.selection_range()) else {
            return Vec::new();
        };
        let height = line.height();
        line.shaped
            .selection_rects(range)
            .into_iter()
            .map(|(x0, x1)| RectF::new(x0, 0.0, (x1 - x0).max(0.0), height))
            .collect()
    }

    /// Visual rectangles covering the active IME composition range, relative to
    /// the text origin (used to draw the preedit underline).
    pub fn compose_geometry(&self) -> Vec<RectF> {
        let (Some(line), Some(range)) = (self.line.as_ref(), self.compose.clone()) else {
            return Vec::new();
        };
        let height = line.height();
        line.shaped
            .selection_rects(range)
            .into_iter()
            .map(|(x0, x1)| RectF::new(x0, 0.0, (x1 - x0).max(0.0), height))
            .collect()
    }

    /// Bounding rectangle the OS IME candidate window should avoid, relative to
    /// the text origin.
    pub fn ime_cursor_area(&mut self, ctx: &mut TextContexts) -> RectF {
        self.refresh_layout(ctx);
        let compose_rects = self.compose_geometry();
        if let Some(first) = compose_rects.first() {
            let mut min_x = first.x;
            let mut max_x = first.right();
            for rect in compose_rects.iter().skip(1) {
                min_x = min_x.min(rect.x);
                max_x = max_x.max(rect.right());
            }
            return RectF::new(min_x, 0.0, (max_x - min_x).max(1.0), first.height);
        }
        self.cursor_geometry(1.0)
            .unwrap_or(RectF::new(0.0, 0.0, 0.0, 0.0))
    }

    /// Byte range to replace on text insertion or compose update: active
    /// composition range if composing, else active selection, else empty range
    /// at `focus`.
    fn replace_range(&self) -> Range<usize> {
        if let Some(compose) = &self.compose {
            compose.clone()
        } else if let Some(sel) = self.selection_range() {
            sel
        } else {
            self.focus..self.focus
        }
    }

    fn hit_test_x(&mut self, ctx: &mut TextContexts, x: f32) -> (usize, Affinity) {
        self.refresh_layout(ctx);
        let Some(line) = self.line.as_ref() else {
            return (0, Affinity::Downstream);
        };
        let cells = build_visual_cells(&self.text, line);
        visual_hit_test(&cells, x)
    }

    fn step_visual_grapheme(&mut self, ctx: &mut TextContexts, right: bool, extend: bool) {
        self.refresh_layout(ctx);
        let Some(line) = self.line.as_ref() else {
            return;
        };
        let cells = build_visual_cells(&self.text, line);
        if cells.is_empty() {
            self.anchor = 0;
            self.focus = 0;
            self.affinity = Affinity::Downstream;
            return;
        }

        // Without Shift, collapsing a non-empty selection lands on its visually
        // leftmost (ArrowLeft) or rightmost (ArrowRight) edge.
        if !extend && let Some(range) = self.selection_range() {
            let edge = if right {
                cells
                    .iter()
                    .rev()
                    .find(|c| c.byte_start < range.end && range.start < c.byte_end)
                    .map(|c| c.right_caret())
            } else {
                cells
                    .iter()
                    .find(|c| c.byte_start < range.end && range.start < c.byte_end)
                    .map(|c| c.left_caret())
            };
            if let Some((byte, affinity)) = edge {
                self.anchor = byte;
                self.focus = byte;
                self.affinity = affinity;
                return;
            }
        }

        let slot = visual_slot(&cells, self.focus, self.affinity);
        let (byte, affinity) = if right {
            if slot < cells.len() {
                cells[slot].right_caret()
            } else {
                cells[cells.len().saturating_sub(1)].right_caret()
            }
        } else if slot > 0 {
            cells[slot.saturating_sub(1)].left_caret()
        } else {
            cells[0].left_caret()
        };

        self.focus = byte;
        self.affinity = affinity;
        if !extend {
            self.anchor = byte;
        }
    }

    fn step_visual_word(&mut self, ctx: &mut TextContexts, right: bool, extend: bool) {
        self.refresh_layout(ctx);
        let Some(line) = self.line.as_ref() else {
            return;
        };
        let cells = build_visual_cells(&self.text, line);
        if cells.is_empty() {
            self.anchor = 0;
            self.focus = 0;
            self.affinity = Affinity::Downstream;
            return;
        }

        let slot = visual_slot(&cells, self.focus, self.affinity);
        let (byte, affinity) = if right {
            if slot >= cells.len() {
                cells[cells.len().saturating_sub(1)].right_caret()
            } else {
                let cell = cells[slot];
                if cell.is_rtl {
                    let target = prev_word_boundary(&self.text, cell.byte_end);
                    (target, Affinity::Downstream)
                } else {
                    let target = next_word_boundary(&self.text, cell.byte_start);
                    (target, Affinity::Upstream)
                }
            }
        } else if slot == 0 {
            cells[0].left_caret()
        } else {
            let cell = cells[slot.saturating_sub(1)];
            if cell.is_rtl {
                let target = next_word_boundary(&self.text, cell.byte_start);
                (target, Affinity::Upstream)
            } else {
                let target = prev_word_boundary(&self.text, cell.byte_end);
                (target, Affinity::Downstream)
            }
        };

        self.focus = byte;
        self.affinity = affinity;
        if !extend {
            self.anchor = byte;
        }
    }
}

/// Clamps `offset` to `text.len()` and rounds down to a valid UTF-8 char
/// boundary.
fn clamp_char_boundary(text: &str, offset: usize) -> usize {
    let mut pos = offset.min(text.len());
    while pos > 0 && !text.is_char_boundary(pos) {
        pos = pos.saturating_sub(1);
    }
    pos
}

/// Builds the left-to-right list of visual grapheme cells for `line`.
fn build_visual_cells(text: &str, line: &TextLine) -> Vec<VisualCell> {
    let mut cells = Vec::new();
    for line_run in &line.shaped.runs {
        let mut cx = line_run.x;
        for cluster in line_run.span.clusters(&line.shaped.shaped) {
            let cs = cluster.text_range.start;
            let ce = cluster.text_range.end;
            if cs >= ce || ce > text.len() {
                cx += cluster.advance;
                continue;
            }
            let slice = &text[cs..ce];
            let mut graphemes: Vec<(usize, usize)> = Vec::new();
            let mut pos = 0;
            while pos < slice.len() {
                let next = next_grapheme_boundary(slice, pos);
                let end = if next > pos { next } else { slice.len() };
                graphemes.push((cs.saturating_add(pos), cs.saturating_add(end)));
                pos = end;
            }
            let count = graphemes.len();
            if count <= 1 {
                cells.push(VisualCell {
                    byte_start: cs,
                    byte_end: ce,
                    is_rtl: cluster.is_rtl,
                    x_left: cx,
                    x_right: cx + cluster.advance,
                });
            } else {
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "a single ligature cluster contains at most a handful of graphemes"
                )]
                let step = cluster.advance / count as f32;
                let mut gx = cx;
                if cluster.is_rtl {
                    for &(gs, ge) in graphemes.iter().rev() {
                        cells.push(VisualCell {
                            byte_start: gs,
                            byte_end: ge,
                            is_rtl: true,
                            x_left: gx,
                            x_right: gx + step,
                        });
                        gx += step;
                    }
                } else {
                    for &(gs, ge) in &graphemes {
                        cells.push(VisualCell {
                            byte_start: gs,
                            byte_end: ge,
                            is_rtl: false,
                            x_left: gx,
                            x_right: gx + step,
                        });
                        gx += step;
                    }
                }
            }
            cx += cluster.advance;
        }
    }
    cells
}

/// Maps `(byte_offset, affinity)` to its visual caret slot in `0..=cells.len()`.
fn visual_slot(cells: &[VisualCell], byte_offset: usize, affinity: Affinity) -> usize {
    if cells.is_empty() {
        return 0;
    }
    let find_downstream = || {
        cells.iter().enumerate().find_map(|(i, c)| {
            (c.byte_start == byte_offset).then_some(if c.is_rtl { i.saturating_add(1) } else { i })
        })
    };
    let find_upstream = || {
        cells.iter().enumerate().find_map(|(i, c)| {
            (c.byte_end == byte_offset).then_some(if c.is_rtl { i } else { i.saturating_add(1) })
        })
    };
    let found = match affinity {
        Affinity::Downstream => find_downstream().or_else(find_upstream),
        Affinity::Upstream => find_upstream().or_else(find_downstream),
    };
    if let Some(slot) = found {
        return slot;
    }
    if let Some((i, c)) = cells
        .iter()
        .enumerate()
        .find(|(_, c)| c.byte_start < byte_offset && byte_offset < c.byte_end)
    {
        return if c.is_rtl { i.saturating_add(1) } else { i };
    }
    if byte_offset == 0 { 0 } else { cells.len() }
}

/// Visual X coordinate for `(byte_offset, affinity)` from `cells`.
fn caret_x_from_cells(cells: &[VisualCell], byte_offset: usize, affinity: Affinity) -> f32 {
    if cells.is_empty() {
        return 0.0;
    }
    let slot = visual_slot(cells, byte_offset, affinity);
    if let Some(cell) = cells.get(slot) {
        cell.x_left
    } else {
        cells[cells.len().saturating_sub(1)].x_right
    }
}

/// Maps visual horizontal coordinate `x` to the nearest `(byte_offset, affinity)`.
fn visual_hit_test(cells: &[VisualCell], x: f32) -> (usize, Affinity) {
    let Some(first) = cells.first() else {
        return (0, Affinity::Downstream);
    };
    if x <= first.x_left {
        return first.left_caret();
    }
    let last = cells[cells.len().saturating_sub(1)];
    if x >= last.x_right {
        return last.right_caret();
    }
    for cell in cells {
        if x <= cell.x_right {
            let mid = (cell.x_left + cell.x_right) * 0.5;
            return if x < mid {
                cell.left_caret()
            } else {
                cell.right_caret()
            };
        }
    }
    last.right_caret()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_editor_keeps_nonzero_line_and_caret_height() {
        let mut ctx = TextContexts::new(true);
        let mut ed = SingleLineEditor::new(14.0);
        ed.refresh_layout(&mut ctx);
        let (width, height) = {
            let layout = ed.try_layout().expect("refreshed");
            (layout.width(), layout.height())
        };
        assert_eq!(width, 0.0);
        assert!(height > 10.0, "height={height}");

        let caret = ed.cursor_geometry(1.0).expect("caret");
        assert_eq!(caret.x, 0.0);
        assert_eq!(caret.width, 1.0);
        assert_eq!(caret.height, height);

        let ime = ed.ime_cursor_area(&mut ctx);
        assert_eq!(ime.x, 0.0);
        assert_eq!(ime.height, height);
    }

    #[test]
    fn a_composition_confirmed_is_text_with_the_caret_after_it() {
        let mut ed = SingleLineEditor::new(14.0);
        ed.insert_or_replace_selection("ad");
        ed.move_to_line_start();
        ed.set_compose("bc", Some((0, 1)));
        assert!(ed.is_composing());
        ed.confirm_compose();
        assert!(!ed.is_composing());
        assert_eq!((ed.text(), ed.selected_text()), ("bcad", None));
        ed.insert_or_replace_selection("x");
        assert_eq!(ed.text(), "bcxad");
        // With nothing composed the caret stays.
        ed.move_to_line_start();
        ed.confirm_compose();
        ed.insert_or_replace_selection("y");
        assert_eq!(ed.text(), "ybcxad");
    }

    #[test]
    fn basic_insert_select_delete_and_word_operations() {
        let mut ctx = TextContexts::new(true);
        let mut ed = SingleLineEditor::new(14.0);
        ed.insert_or_replace_selection("one two three");
        assert_eq!(ed.text(), "one two three");
        assert_eq!(ed.selected_text(), None);

        // Word backdelete removes "three", keeping the preceding space.
        ed.backdelete_word();
        assert_eq!(ed.text(), "one two ");

        // Move word left lands at start of "two".
        ed.move_word_left(&mut ctx);
        ed.select_word_right(&mut ctx);
        assert_eq!(ed.selected_text(), Some("two"));
        ed.delete_selection();
        assert_eq!(ed.text(), "one  ");

        // Move to start and delete word removes "one".
        ed.move_to_line_start();
        ed.delete_word();
        assert_eq!(ed.text(), "  ");

        // Select all and replace.
        ed.select_all();
        assert_eq!(ed.selected_text(), Some("  "));
        ed.insert_or_replace_selection("ok");
        assert_eq!(ed.text(), "ok");
        ed.backdelete();
        assert_eq!(ed.text(), "o");
        ed.move_to_line_start();
        ed.delete();
        assert_eq!(ed.text(), "");
    }

    #[test]
    fn grapheme_clusters_and_combining_marks_delete_and_step_whole() {
        let mut ctx = TextContexts::new(true);
        let mut ed = SingleLineEditor::new(14.0);
        // "e\u{0301}" is one grapheme cluster (3 UTF-8 bytes).
        ed.insert_or_replace_selection("ae\u{0301}b");
        ed.move_left(&mut ctx); // before 'b'
        ed.select_left(&mut ctx); // selects "e\u{0301}" whole
        assert_eq!(ed.selected_text(), Some("e\u{0301}"));
        ed.move_right(&mut ctx); // collapses to visual right of selection (before 'b')
        assert_eq!(ed.selected_text(), None);
        ed.backdelete(); // removes whole "e\u{0301}"
        assert_eq!(ed.text(), "ab");
    }

    #[test]
    fn mixed_bidi_moves_visually_left_and_right_and_splits_selection() {
        let mut ctx = TextContexts::new(true);
        // Use Ahem via a dedicated FontContext? Test fonts include Lato (and
        // Ahem); Lato covers Latin + Hebrew? Check with Hebrew U+05D0/U+05D1:
        // even if missing glyphs fall back to `.notdef` of positive advance,
        // UAX #9 bidi reordering still places Hebrew RTL in visual order!
        let mut ed = SingleLineEditor::new(14.0);
        let mixed = "ab \u{05D0}\u{05D1} cd";
        ed.set_text(mixed);
        ed.refresh_layout(&mut ctx);

        // Step visually right from start (slot 0) to end (slot 8): caret X must
        // be strictly non-decreasing at every single step!
        let mut xs = vec![ed.cursor_geometry(1.0).unwrap().x];
        for _ in 0..8 {
            ed.move_right(&mut ctx);
            xs.push(ed.cursor_geometry(1.0).unwrap().x);
        }
        for pair in xs.windows(2) {
            assert!(
                pair[1] > pair[0],
                "ArrowRight must move visually right across mixed bidi: {xs:?}"
            );
        }
        assert!((xs[8] - ed.try_layout().unwrap().width()).abs() < 1e-3);

        // Step visually left back to 0: caret X must strictly decrease at every step.
        let mut back_xs = vec![xs[8]];
        for _ in 0..8 {
            ed.move_left(&mut ctx);
            back_xs.push(ed.cursor_geometry(1.0).unwrap().x);
        }
        for pair in back_xs.windows(2) {
            assert!(
                pair[1] < pair[0],
                "ArrowLeft must move visually left across mixed bidi: {back_xs:?}"
            );
        }
        assert!(back_xs[8].abs() < 1e-3);

        // Selecting bytes 1..5 ("b \u{05D0}") produces two disjoint visual rects
        // because "\u{05D1}" sits visually between "b " and "\u{05D0}".
        ed.anchor = 1;
        ed.focus = 5;
        let rects = ed.selection_geometry();
        assert_eq!(rects.len(), 2, "expected split bidi selection: {rects:?}");
        assert!(rects[0].right() < rects[1].x);

        // Visual ArrowLeft without Shift collapses to the leftmost selected edge.
        ed.move_left(&mut ctx);
        assert_eq!(ed.selected_text(), None);
        assert!((ed.cursor_geometry(1.0).unwrap().x - rects[0].x).abs() < 1e-3);
    }

    #[test]
    fn mixed_bidi_word_navigation_advances_monotonically() {
        let mut ctx = TextContexts::new(true);
        let mut ed = SingleLineEditor::new(14.0);
        ed.set_text("ab \u{05D0}\u{05D1} cd");
        ed.refresh_layout(&mut ctx);

        let mut prev_x = ed.cursor_geometry(1.0).unwrap().x;
        let mut steps = 0;
        while prev_x < ed.try_layout().unwrap().width() - 0.5 && steps < 10 {
            ed.move_word_right(&mut ctx);
            let x = ed.cursor_geometry(1.0).unwrap().x;
            assert!(
                x > prev_x,
                "word_right stalled or reversed: {prev_x} -> {x}"
            );
            prev_x = x;
            steps += 1;
        }
        assert!((2..=4).contains(&steps), "steps={steps}");

        let mut back_steps = 0;
        while prev_x > 0.5 && back_steps < 10 {
            ed.move_word_left(&mut ctx);
            let x = ed.cursor_geometry(1.0).unwrap().x;
            assert!(x < prev_x, "word_left stalled or reversed: {prev_x} -> {x}");
            prev_x = x;
            back_steps += 1;
        }
        assert!((2..=4).contains(&back_steps), "back_steps={back_steps}");
    }

    #[test]
    fn pointer_click_drag_and_shift_click_select_ranges() {
        let mut ctx = TextContexts::new(true);
        let mut ed = SingleLineEditor::new(14.0);
        ed.set_text("abcdef");
        ed.refresh_layout(&mut ctx);
        let width = ed.try_layout().unwrap().width();

        // Click at left edge places caret at 0; drag to far right selects all.
        ed.move_to_point(&mut ctx, 0.0);
        assert_eq!(ed.selected_text(), None);
        ed.extend_selection_to_point(&mut ctx, width + 50.0);
        assert_eq!(ed.selected_text(), Some("abcdef"));

        // Click near middle, then shift-click to start selects prefix.
        ed.move_to_point(&mut ctx, width * 0.5);
        assert_eq!(ed.selected_text(), None);
        ed.shift_click_extension(&mut ctx, 0.0);
        let prefix = ed.selected_text().expect("prefix selected");
        assert!(
            prefix.starts_with('a') && prefix.len() < 6,
            "prefix={prefix:?}"
        );

        // Clicking past the midpoint of the first character places the caret
        // after it, while clicking before the midpoint places it before it.
        ed.set_text("ab");
        ed.refresh_layout(&mut ctx);
        let first_w = ed.try_layout().unwrap().width() * 0.5;
        ed.move_to_point(&mut ctx, first_w * 0.25);
        assert_eq!(ed.focus, 0);
        ed.move_to_point(&mut ctx, first_w * 0.75);
        assert_eq!(ed.focus, 1);
    }

    #[test]
    fn ime_compose_replaces_updates_and_clears_cleanly() {
        let mut ctx = TextContexts::new(true);
        let mut ed = SingleLineEditor::new(14.0);
        ed.insert_or_replace_selection("a");

        // Start compose.
        ed.set_compose("ㄗˋ", Some((0, 0)));
        assert!(ed.is_composing());
        assert_eq!(ed.text(), "aㄗˋ");
        assert_eq!(ed.raw_compose(), Some(1..1 + "ㄗˋ".len()));

        let ime_area = ed.ime_cursor_area(&mut ctx);
        let compose_rects = ed.compose_geometry();
        assert_eq!(compose_rects.len(), 1);
        assert!((compose_rects[0].x - ime_area.x).abs() < 1e-3);
        assert!((compose_rects[0].width - ime_area.width).abs() < 1e-3);
        assert!(ime_area.width > 2.0 && ime_area.height > 0.0);

        // Update preedit in place.
        ed.set_compose("字", Some((0, 3)));
        assert_eq!(ed.text(), "a字");
        assert_eq!(ed.raw_compose(), Some(1..4));

        // Clear compose restores text before composition and caret at 1.
        ed.clear_compose();
        assert!(!ed.is_composing());
        assert_eq!(ed.text(), "a");
        assert_eq!(ed.raw_compose(), None);

        // Commit inserts committed text at caret.
        ed.insert_or_replace_selection("字");
        assert_eq!(ed.text(), "a字");
    }

    #[test]
    fn ligature_cluster_subdivides_for_caret_stepping() {
        let mut ctx = TextContexts::new(true);
        let mut ed = SingleLineEditor::new(20.0);
        ed.set_text("fi");
        ed.refresh_layout(&mut ctx);
        let width = ed.try_layout().unwrap().width();

        // Even if Lato shapes "fi" as a single ligature cluster, visual cells
        // subdivide it so ArrowRight lands strictly between 'f' and 'i'.
        let x0 = ed.cursor_geometry(1.0).unwrap().x;
        ed.move_right(&mut ctx);
        let x1 = ed.cursor_geometry(1.0).unwrap().x;
        ed.move_right(&mut ctx);
        let x2 = ed.cursor_geometry(1.0).unwrap().x;
        assert!(x0.abs() < 1e-3);
        assert!(x1 > 0.0 && x1 < width, "x1={x1}, width={width}");
        assert!((x2 - width).abs() < 1e-3);
    }
}
