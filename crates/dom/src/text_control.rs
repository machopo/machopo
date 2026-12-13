//! HTML's text controls (https://html.spec.whatwg.org/#textFieldSelection):
//! a `<textarea>`'s value, and the selection of a textarea and of the
//! inputs whose type has one (Blink's `TextControlElement` and
//! `HTMLTextAreaElement`). A textarea's raw value is its child text
//! content until it is dirty: then its own, kept in its state (Blink's
//! `value_` and `is_dirty_`); its API value has its newlines normalized.
//! The selection is state only (nothing draws a text control's text yet),
//! in UTF-16 code units as script's, and read within the value as it is
//! then (Blink clamps it as the value changes; the same but for a value
//! that shrinks, then grows back before the selection is read).
//!
//! A textarea's children changing (`TEXTAREA_CHILDREN` in its `scope`)
//! changes its value while it isn't dirty: `:placeholder-shown` noted.

use std::cell::Cell;

use elise::{Gc, GcObject, LocalExternal};

use crate::form::TEXTAREA;
use crate::{AttributeChanges, Cx, DomString, InputKind, NodeKind, NodeRef, sites};

/// `Node::scope`'s: the node is a textarea, whose children's changes may
/// change its value.
pub(crate) const TEXTAREA_CHILDREN: u8 = 1 << 7;

/// A text control's selection direction (HTML's; Blink's
/// `TextFieldSelectionDirection`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SelectionDirection {
    #[default]
    None,
    Forward,
    Backward,
}

impl SelectionDirection {
    /// `forward` or `backward`; anything else is none.
    pub fn from_keyword(keyword: &str) -> Self {
        match keyword {
            "forward" => Self::Forward,
            "backward" => Self::Backward,
            _ => Self::None,
        }
    }

    pub fn keyword(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Forward => "forward",
            Self::Backward => "backward",
        }
    }

    fn from_raw(raw: u8) -> Self {
        match raw {
            1 => Self::Forward,
            2 => Self::Backward,
            _ => Self::None,
        }
    }

    fn raw(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Forward => 1,
            Self::Backward => 2,
        }
    }
}

/// A text control's selection: from `start` to `end`, UTF-16 code units
/// into its value (`start <= end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextSelection {
    pub start: u32,
    pub end: u32,
    pub direction: SelectionDirection,
}

/// `setRangeText()`'s `selectionMode` (HTML's `SelectionMode`): where the
/// selection is after the text is replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionMode {
    Select,
    Start,
    End,
    Preserve,
}

impl SelectionMode {
    /// The WebIDL enum's value of `keyword`; none for another.
    pub fn from_keyword(keyword: &str) -> Option<Self> {
        match keyword {
            "select" => Some(Self::Select),
            "start" => Some(Self::Start),
            "end" => Some(Self::End),
            "preserve" => Some(Self::Preserve),
            _ => None,
        }
    }
}

/// Maximum undo steps retained per text control.
const MAX_UNDO_ENTRIES: usize = 100;
/// Maximum total UTF-16 code units across all snapshots in one control's undo
/// and redo stacks (1 MiB of UTF-16 units) to bound browser memory.
const MAX_UNDO_UTF16_UNITS: usize = 1_048_576;

/// Coarse edit classification used to coalesce consecutive typing or
/// single-step deletions into a single undo entry (Blink's `TypingCommand`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndoEditKind {
    Insert,
    DeleteBackward,
    DeleteForward,
    Replace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct UndoSnapshot {
    value: DomString,
    selection: TextSelection,
}

#[derive(Debug, Clone)]
struct UndoEntry {
    before: UndoSnapshot,
    after: UndoSnapshot,
    kind: UndoEditKind,
    coalesce: bool,
}

impl UndoEntry {
    fn utf16_units(&self) -> usize {
        self.before
            .value
            .utf16_len()
            .saturating_add(self.after.value.utf16_len())
    }
}

/// Bounded per-control undo/redo stack (Blink's `UndoStack`).
#[derive(Debug, Default)]
pub(crate) struct UndoStack {
    undo: Vec<UndoEntry>,
    redo: Vec<UndoEntry>,
    total_utf16: usize,
}

impl UndoStack {
    fn record(
        &mut self,
        before: UndoSnapshot,
        after: UndoSnapshot,
        kind: UndoEditKind,
        coalesce: bool,
    ) {
        if before.value == after.value {
            return;
        }
        // Any new edit invalidates the redo branch.
        for entry in self.redo.drain(..) {
            self.total_utf16 = self.total_utf16.saturating_sub(entry.utf16_units());
        }
        if coalesce
            && let Some(last) = self.undo.last_mut()
            && last.coalesce
            && last.kind == kind
            && last.after.selection == before.selection
            && last.after.value == before.value
        {
            let old_units = last.utf16_units();
            last.after = after;
            let new_units = last.utf16_units();
            self.total_utf16 = self
                .total_utf16
                .saturating_sub(old_units)
                .saturating_add(new_units);
            self.enforce_budget();
            return;
        }
        let entry = UndoEntry {
            before,
            after,
            kind,
            coalesce,
        };
        self.total_utf16 = self.total_utf16.saturating_add(entry.utf16_units());
        self.undo.push(entry);
        self.enforce_budget();
    }

    fn enforce_budget(&mut self) {
        while self.undo.len() > MAX_UNDO_ENTRIES
            || (self.undo.len() > 1 && self.total_utf16 > MAX_UNDO_UTF16_UNITS)
        {
            let removed = self.undo.remove(0);
            self.total_utf16 = self.total_utf16.saturating_sub(removed.utf16_units());
        }
    }

    fn pop_undo(&mut self) -> Option<UndoSnapshot> {
        let entry = self.undo.pop()?;
        let target = entry.before.clone();
        self.redo.push(entry);
        Some(target)
    }

    fn pop_redo(&mut self) -> Option<UndoSnapshot> {
        let entry = self.redo.pop()?;
        let target = entry.after.clone();
        self.undo.push(entry);
        Some(target)
    }
}

/// Active IME composition state on a text control (Blink's
/// `InputMethodController` composition range).
///
/// All offsets are UTF-16 code units into [`Cx::text_control_display_value`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompositionState {
    /// Start offset of the active preedit text in the control's display value.
    pub range_start: u32,
    /// End offset of the active preedit text in the control's display value.
    pub range_end: u32,
    /// Caret or highlighted clause subrange relative to `range_start` (UTF-16
    /// offsets within the preedit text), if provided by the platform IME.
    pub preedit_cursor: Option<(u32, u32)>,
}

/// Lazily allocated active IME composition state paired with the pre-composition
/// undo snapshot so intermediate preedit updates do not pollute `UndoStack`
/// while committing produces a single undo step.
#[derive(Debug, Clone)]
pub(crate) struct CompositionData {
    state: CompositionState,
    before: UndoSnapshot,
}

/// A textarea's state.
#[derive(GcObject)]
pub struct TextArea {
    /// Its raw value once dirty (HTML's dirty value flag set), as it was
    /// set; none while it is its child text content. In a `Cell`, taken and
    /// put back.
    value: LocalExternal<Cell<Option<DomString>>>,
    pub(crate) selection_start: Cell<u32>,
    pub(crate) selection_end: Cell<u32>,
    pub(crate) selection_direction: Cell<u8>,
    /// Whether the caret attaches upstream at a soft-wrap boundary (`CaretAffinity::Upstream`).
    pub(crate) selection_upstream: Cell<bool>,
    /// Whether `selectionchange` is scheduled at it (`selection`).
    pub(crate) selectionchange_scheduled: Cell<bool>,
    /// Its API value before the user's first change since the last commit
    /// (`note_edit`): what a commit compares with.
    before_edit: LocalExternal<Cell<Option<DomString>>>,
    /// Bounded per-control undo/redo history, allocated lazily on the first
    /// user edit.
    pub(crate) undo: LocalExternal<Cell<Option<Box<UndoStack>>>>,
    /// Active IME composition range and pre-composition undo snapshot,
    /// allocated lazily only while composing.
    pub(crate) composition: LocalExternal<Cell<Option<Box<CompositionData>>>>,
}

/// Where a text control's selection is kept: its textarea's state, or its
/// input's type's object.
struct SelectionCells<'a> {
    start: &'a Cell<u32>,
    end: &'a Cell<u32>,
    direction: &'a Cell<u8>,
    upstream: &'a Cell<bool>,
    selectionchange_scheduled: &'a Cell<bool>,
}

/// HTML's newline normalization: CR LF and CR become LF.
fn normalize_newlines(value: &str) -> String {
    value.replace("\r\n", "\n").replace('\r', "\n")
}

/// The UTF-16 length of `value`, as a selection's offsets are.
fn utf16_len(value: &DomString) -> u32 {
    u32::try_from(value.utf16_len()).unwrap_or(u32::MAX)
}

impl<'gc> Cx<'_, 'gc> {
    /// A textarea was made (`form_element_made`): its state, empty.
    pub(crate) fn textarea_made(&self, element: NodeRef<'gc>) {
        let textarea = self.gc.alloc_in(
            &sites::OTHER,
            TextAreaInit {
                value: LocalExternal::new(Cell::new(None)),
                selection_start: Cell::new(0),
                selection_end: Cell::new(0),
                selection_direction: Cell::new(0),
                selection_upstream: Cell::new(false),
                selectionchange_scheduled: Cell::new(false),
                before_edit: LocalExternal::new(Cell::new(None)),
                undo: LocalExternal::new(Cell::new(None)),
                composition: LocalExternal::new(Cell::new(None)),
            },
        );
        self.association_or_new(element)
            .textarea
            .set(self.gc, Some(textarea));
        element.scope.set(element.scope.get() | TEXTAREA_CHILDREN);
    }

    /// `element`'s state, if it is an HTML `<textarea>`.
    fn textarea(&self, element: NodeRef<'gc>) -> Option<Gc<'gc, TextArea>> {
        if !self.is_textarea(element) {
            return None;
        }
        self.association(element)?.textarea.get(self.gc)
    }

    /// Whether `element` is an HTML `<textarea>`.
    pub fn is_textarea(&self, element: NodeRef<'gc>) -> bool {
        self.form_kind(element) & TEXTAREA != 0
    }

    /// Whether the selection API (`selectionStart` and its kin,
    /// `setSelectionRange()`, `setRangeText()`) applies to `element`: a
    /// textarea, or an input of type text, search, url, tel or password.
    pub fn selection_applies(&self, element: NodeRef<'gc>) -> bool {
        self.is_textarea(element)
            || matches!(
                self.input_kind(element),
                Some(
                    InputKind::Text
                        | InputKind::Search
                        | InputKind::Url
                        | InputKind::Tel
                        | InputKind::Password
                )
            )
    }

    /// Whether the user can type into and edit `element` as a text control
    /// (Blink's `TextFieldInputType` and `HTMLTextAreaElement`): every type
    /// `selection_applies` covers plus `<input type=email>` and
    /// `<input type=number>`, which have internal editing selection and a
    /// caret even though HTML hides their WebIDL `selectionStart`/`End`.
    pub fn is_text_editable(&self, element: NodeRef<'gc>) -> bool {
        self.selection_applies(element)
            || matches!(
                self.input_kind(element),
                Some(InputKind::Email | InputKind::Number)
            )
    }

    /// Whether `select()` applies: where the selection API does, and the
    /// input types whose text a user selects too (email, number, the date
    /// and time types, color, file), which have no selection of their own
    /// here.
    pub fn select_applies(&self, element: NodeRef<'gc>) -> bool {
        self.selection_applies(element)
            || matches!(
                self.input_kind(element),
                Some(
                    InputKind::Email
                        | InputKind::Number
                        | InputKind::Date
                        | InputKind::Month
                        | InputKind::Week
                        | InputKind::Time
                        | InputKind::DatetimeLocal
                        | InputKind::Color
                        | InputKind::File
                )
            )
    }

    /// The cells of `element`'s selection, if the WebIDL selection API applies.
    fn selection_cells(&self, element: NodeRef<'gc>) -> Option<SelectionCells<'gc>> {
        if !self.selection_applies(element) {
            return None;
        }
        self.editable_selection_cells(element)
    }

    /// The cells of `element`'s selection for any text-editable control
    /// (including `email` and `number`).
    fn editable_selection_cells(&self, element: NodeRef<'gc>) -> Option<SelectionCells<'gc>> {
        if !self.is_text_editable(element) {
            return None;
        }
        if let Some(textarea) = self.textarea(element) {
            let textarea = textarea.into_ref();
            return Some(SelectionCells {
                start: &textarea.selection_start,
                end: &textarea.selection_end,
                direction: &textarea.selection_direction,
                upstream: &textarea.selection_upstream,
                selectionchange_scheduled: &textarea.selectionchange_scheduled,
            });
        }
        let input = self.input(element)?.into_ref();
        Some(SelectionCells {
            start: &input.selection_start,
            end: &input.selection_end,
            direction: &input.selection_direction,
            upstream: &input.selection_upstream,
            selectionchange_scheduled: &input.selectionchange_scheduled,
        })
    }

    /// The value a text control's selection is of (HTML's relevant value):
    /// an input's value, a textarea's API value.
    pub fn text_control_value(&self, element: NodeRef<'gc>) -> DomString {
        if self.is_textarea(element) {
            self.textarea_value(element)
        } else {
            self.input_value(element)
        }
    }

    /// The text shown inside a text control's inner editor (Blink's
    /// `TextControlElement::InnerEditorValue`): for `<input>` with unsanitized
    /// user text in progress (such as `"-"` or `"1e"` in `type=number`, or
    /// trailing whitespace in `type=email`/`url`), returns that raw display
    /// text; otherwise returns [`Self::text_control_value`].
    pub fn text_control_display_value(&self, element: NodeRef<'gc>) -> DomString {
        if self.is_textarea(element) {
            return self.textarea_value(element);
        }
        self.input_editing_value(element)
            .unwrap_or_else(|| self.input_value(element))
    }

    /// `node`'s child text content (DOM's): its text children's data
    /// joined.
    pub fn child_text_content(&self, node: NodeRef<'gc>) -> DomString {
        let mut joined = String::new();
        let mut child = self.first_child(node);
        while let Some(at) = child {
            if self.kind(at) == NodeKind::Text
                && let Some(data) = self.text_data(at)
            {
                joined.push_str(&data.borrow().to_str());
            }
            child = self.next_sibling(at);
        }
        DomString::from(joined)
    }

    /// A textarea's raw value: its own once dirty, else its child text
    /// content.
    fn textarea_raw_value(&self, element: NodeRef<'gc>) -> DomString {
        let kept = self.textarea(element).and_then(|textarea| {
            let cell = textarea.into_ref().value.get();
            let kept = cell.take();
            cell.set(kept.clone());
            kept
        });
        kept.unwrap_or_else(|| self.child_text_content(element))
    }

    /// Whether `element` is a `<textarea>` whose dirty value flag is set.
    pub(crate) fn textarea_value_is_dirty(&self, element: NodeRef<'gc>) -> bool {
        let Some(textarea) = self.textarea(element) else {
            return false;
        };
        let cell = textarea.into_ref().value.get();
        let kept = cell.take();
        let dirty = kept.is_some();
        cell.set(kept);
        dirty
    }

    /// A textarea's `value`: its API value, its raw value with its newlines
    /// normalized.
    pub fn textarea_value(&self, element: NodeRef<'gc>) -> DomString {
        let raw = self.textarea_raw_value(element);
        if !raw.to_str().contains('\r') {
            return raw;
        }
        DomString::from(normalize_newlines(&raw.to_str()))
    }

    /// Setting a textarea's `value`: its raw value, dirty now; the cursor
    /// to the end if the API value changed.
    pub fn set_textarea_value(&self, element: NodeRef<'gc>, value: &str) {
        let Some(textarea) = self.textarea(element) else {
            return;
        };
        let old = self.textarea_value(element);
        textarea
            .into_ref()
            .value
            .get()
            .set(Some(DomString::new(value)));
        textarea.into_ref().undo.get().set(None);
        textarea.into_ref().composition.get().set(None);
        self.set_last_change_was_user_edit(element, false);
        self.mark_validity_dirty(element);
        self.state_changed(element, AttributeChanges::VALUE);
        self.shadow_tree_changed(element);
        if *normalize_newlines(value) != *old.to_str() {
            self.cursor_to_end(element);
        }
    }

    /// HTML's reset algorithm of a textarea: not dirty, so its raw value is
    /// its child text content again. The selection stays (HTML has no step
    /// for it), within the value as it is read.
    pub(crate) fn textarea_reset(&self, element: NodeRef<'gc>) {
        if let Some(textarea) = self.textarea(element) {
            textarea.into_ref().value.get().set(None);
            textarea.into_ref().undo.get().set(None);
            textarea.into_ref().composition.get().set(None);
            self.set_last_change_was_user_edit(element, false);
            self.mark_validity_dirty(element);
            self.state_changed(element, AttributeChanges::VALUE);
            self.shadow_tree_changed(element);
        }
    }

    /// HTML's cloning steps of a textarea: the copy has `original`'s raw
    /// value and dirty value flag.
    pub(crate) fn textarea_cloned(&self, original: NodeRef<'gc>, copy: NodeRef<'gc>) {
        let (Some(from), Some(to)) = (self.textarea(original), self.textarea(copy)) else {
            return;
        };
        let value = from.into_ref().value.get().take();
        from.into_ref().value.get().set(value.clone());
        to.into_ref().value.get().set(value);
        if self.last_change_was_user_edit(original) {
            self.set_last_change_was_user_edit(copy, true);
        }
    }

    /// A textarea's children changed (`children_changed`, or a text
    /// child's data): its value is them while it isn't dirty.
    pub(crate) fn textarea_children_changed(&self, element: NodeRef<'gc>) {
        let Some(textarea) = self.textarea(element) else {
            return;
        };
        let cell = textarea.into_ref().value.get();
        let kept = cell.take();
        let dirty = kept.is_some();
        cell.set(kept);
        if !dirty {
            self.mark_validity_dirty(element);
            self.state_changed(element, AttributeChanges::VALUE);
            self.shadow_tree_changed(element);
        }
    }

    /// Whether `selectionchange` is scheduled at text control `element`;
    /// none where the WebIDL selection API does not apply (`email`, `number`).
    pub(crate) fn text_control_selectionchange_cell(
        &self,
        element: NodeRef<'gc>,
    ) -> Option<&'gc Cell<bool>> {
        Some(self.selection_cells(element)?.selectionchange_scheduled)
    }

    /// A text control's selection for the WebIDL selection API, within its
    /// value as it is now; none where the selection API doesn't apply.
    pub fn text_selection(&self, element: NodeRef<'gc>) -> Option<TextSelection> {
        let cells = self.selection_cells(element)?;
        let length = utf16_len(&self.text_control_display_value(element));
        Some(TextSelection {
            start: cells.start.get().min(length),
            end: cells.end.get().min(length),
            direction: SelectionDirection::from_raw(cells.direction.get()),
        })
    }

    /// A text-editable control's internal editing selection (including
    /// `<input type=email>` and `<input type=number>`), clamped to its current
    /// display value.
    pub fn editable_text_selection(&self, element: NodeRef<'gc>) -> Option<TextSelection> {
        let cells = self.editable_selection_cells(element)?;
        let length = utf16_len(&self.text_control_display_value(element));
        Some(TextSelection {
            start: cells.start.get().min(length),
            end: cells.end.get().min(length),
            direction: SelectionDirection::from_raw(cells.direction.get()),
        })
    }

    /// HTML's "set the selection range": `start` and `end` within the
    /// value, an empty selection at `end` if `start` is after it. Whether
    /// it changed (the caller queues `select`); nothing where the WebIDL
    /// selection API doesn't apply.
    pub fn set_selection_range(
        &self,
        element: NodeRef<'gc>,
        start: u32,
        end: u32,
        direction: SelectionDirection,
    ) -> bool {
        if !self.selection_applies(element) {
            return false;
        }
        self.set_editable_selection_range(element, start, end, direction)
    }

    /// Sets the internal editing selection of any text-editable control
    /// (including `email` and `number`). Returns whether the selection changed.
    pub fn set_editable_selection_range(
        &self,
        element: NodeRef<'gc>,
        start: u32,
        end: u32,
        direction: SelectionDirection,
    ) -> bool {
        let Some(old) = self.editable_text_selection(element) else {
            return false;
        };
        let cells = self
            .editable_selection_cells(element)
            .expect("the control is text-editable");
        let length = utf16_len(&self.text_control_display_value(element));
        let end = end.min(length);
        let new = TextSelection {
            start: start.min(end),
            end,
            direction,
        };
        cells.start.set(new.start);
        cells.end.set(new.end);
        cells.direction.set(new.direction.raw());
        cells.upstream.set(false);
        // What the frame draws of it (the caret, the selected text), and
        // `selectionchange` at it (HTML's, Chrome's).
        if new != old {
            self.tree_changed();
            self.schedule_selectionchange(element);
        }
        new != old
    }

    /// The caret affinity at soft-wrap boundaries for text-editable `element`.
    pub fn editable_caret_affinity(&self, element: NodeRef<'gc>) -> gfx::CaretAffinity {
        if self
            .editable_selection_cells(element)
            .is_some_and(|cells| cells.upstream.get())
        {
            gfx::CaretAffinity::Upstream
        } else {
            gfx::CaretAffinity::Downstream
        }
    }

    /// Updates the caret affinity at soft-wrap boundaries for text-editable
    /// `element`, triggering repaint if it changed.
    pub fn set_editable_caret_affinity(&self, element: NodeRef<'gc>, affinity: gfx::CaretAffinity) {
        if let Some(cells) = self.editable_selection_cells(element) {
            let upstream = affinity == gfx::CaretAffinity::Upstream;
            if cells.upstream.replace(upstream) != upstream {
                self.tree_changed();
            }
        }
    }

    /// The text entry cursor at the end of the value, nothing selected,
    /// the direction none: where a value set by script that changed it
    /// leaves it.
    pub(crate) fn cursor_to_end(&self, element: NodeRef<'gc>) {
        let length = utf16_len(&self.text_control_display_value(element));
        self.move_cursor(element, length);
    }

    /// The text entry cursor at `at`, the direction none; `selectionchange`
    /// at it if that moved it (Chrome's `SetSelectionRange` of a value
    /// set).
    fn move_cursor(&self, element: NodeRef<'gc>, at: u32) {
        if let Some(cells) = self.editable_selection_cells(element) {
            let moved = (cells.start.get(), cells.end.get()) != (at, at);
            cells.start.set(at);
            cells.end.set(at);
            cells.direction.set(SelectionDirection::None.raw());
            cells.upstream.set(false);
            if moved {
                self.schedule_selectionchange(element);
            }
        }
    }

    /// The text entry cursor at the start, the direction none: an input
    /// whose new type has a selection and whose old one didn't (HTML's type
    /// change steps).
    pub(crate) fn cursor_to_start(&self, element: NodeRef<'gc>) {
        self.move_cursor(element, 0);
    }

    /// HTML's `setRangeText()` once its arguments are checked (the
    /// selection API applies, `start` isn't after `end`): `replacement` in
    /// place of the code units from `start` to `end` (the selection's if
    /// `range` is none), the value dirty now; the selection after it as
    /// `mode` says. Whether the selection changed (the caller queues
    /// `select`). A UTF-16 offset that splits a character leaves a
    /// replacement character (machopo's strings hold no lone surrogate).
    pub fn set_range_text(
        &self,
        element: NodeRef<'gc>,
        replacement: &str,
        range: Option<(u32, u32)>,
        mode: SelectionMode,
    ) -> bool {
        let Some(current) = self.text_selection(element) else {
            return false;
        };
        let value = self.text_control_value(element);
        let mut units: Vec<u16> = value.to_str().encode_utf16().collect();
        let length = u32::try_from(units.len()).unwrap_or(u32::MAX);
        let (start, end) = range.unwrap_or((current.start, current.end));
        let (start, end) = (start.min(length), end.min(length));
        let inserted: Vec<u16> = replacement.encode_utf16().collect();
        let inserted_length = u32::try_from(inserted.len()).unwrap_or(u32::MAX);
        units.splice(
            usize::try_from(start).unwrap_or(usize::MAX)
                ..usize::try_from(end).unwrap_or(usize::MAX),
            inserted,
        );
        let new_end = start.saturating_add(inserted_length);
        let (selection_start, selection_end) = match mode {
            SelectionMode::Select => (start, new_end),
            SelectionMode::Start => (start, start),
            SelectionMode::End => (new_end, new_end),
            SelectionMode::Preserve => {
                // A position after the replaced text moves with it, one
                // within it goes to its edge.
                let shift = |position: u32, within: u32| {
                    if position > end {
                        position
                            .saturating_sub(end.saturating_sub(start))
                            .saturating_add(inserted_length)
                    } else if position > start {
                        within
                    } else {
                        position
                    }
                };
                (shift(current.start, start), shift(current.end, new_end))
            }
        };
        let value = String::from_utf16_lossy(&units);
        if let Some(textarea) = self.textarea(element) {
            textarea
                .into_ref()
                .value
                .get()
                .set(Some(DomString::from(value)));
            textarea.into_ref().undo.get().set(None);
            textarea.into_ref().composition.get().set(None);
            self.set_last_change_was_user_edit(element, false);
            self.mark_validity_dirty(element);
            self.state_changed(element, AttributeChanges::VALUE);
            self.shadow_tree_changed(element);
        } else {
            // A text input's value mode is the element's value.
            self.set_input_value_keeping_selection(element, &value);
        }
        self.set_selection_range(
            element,
            selection_start,
            selection_end,
            SelectionDirection::None,
        )
    }

    /// Where `element`'s value before the user's change is kept, if it is
    /// a text control.
    fn before_edit_cell(&self, element: NodeRef<'gc>) -> Option<&'gc Cell<Option<DomString>>> {
        if let Some(textarea) = self.textarea(element) {
            return Some(textarea.into_ref().before_edit.get());
        }
        let input = self.input(element)?;
        Some(input.into_ref().before_edit.get())
    }

    /// Where `element`'s undo stack cell lives, if it is a text control.
    fn undo_cell(&self, element: NodeRef<'gc>) -> Option<&'gc Cell<Option<Box<UndoStack>>>> {
        if let Some(textarea) = self.textarea(element) {
            return Some(textarea.into_ref().undo.get());
        }
        let input = self.input(element)?;
        Some(input.into_ref().undo.get())
    }

    /// Where `element`'s active IME composition cell lives, if it is a text
    /// control.
    fn composition_cell(
        &self,
        element: NodeRef<'gc>,
    ) -> Option<&'gc Cell<Option<Box<CompositionData>>>> {
        if let Some(textarea) = self.textarea(element) {
            return Some(textarea.into_ref().composition.get());
        }
        let input = self.input(element)?;
        Some(input.into_ref().composition.get())
    }

    /// Returns the active IME composition range on `element`, if any.
    pub fn composition_state(&self, element: NodeRef<'gc>) -> Option<CompositionState> {
        let cell = self.composition_cell(element)?;
        let data = cell.take();
        let state = data.as_ref().map(|d| d.state);
        cell.set(data);
        state
    }

    fn splice_display_value(
        &self,
        element: NodeRef<'gc>,
        start: u32,
        end: u32,
        text: &str,
    ) -> (DomString, u32, u32) {
        let before = self.text_control_display_value(element);
        let mut units: Vec<u16> = before.to_str().encode_utf16().collect();
        let length = u32::try_from(units.len()).unwrap_or(u32::MAX);
        let start = start.min(length);
        let end = end.min(length).max(start);
        let inserted: Vec<u16> = text.encode_utf16().collect();
        let inserted_len = u32::try_from(inserted.len()).unwrap_or(u32::MAX);
        let new_end = start.saturating_add(inserted_len);
        units.splice(
            usize::try_from(start).unwrap_or(usize::MAX)
                ..usize::try_from(end).unwrap_or(usize::MAX),
            inserted,
        );
        (
            DomString::from(String::from_utf16_lossy(&units)),
            start,
            new_end,
        )
    }

    fn write_user_display_value(
        &self,
        element: NodeRef<'gc>,
        before_api: DomString,
        after_display: &DomString,
    ) {
        if let Some(cell) = self.before_edit_cell(element) {
            let kept = cell.take();
            cell.set(Some(kept.unwrap_or(before_api)));
        }
        if let Some(textarea) = self.textarea(element) {
            textarea
                .into_ref()
                .value
                .get()
                .set(Some(after_display.clone()));
            self.mark_validity_dirty(element);
            self.state_changed(element, AttributeChanges::VALUE);
            self.shadow_tree_changed(element);
        } else {
            self.set_input_user_display_value(element, &after_display.to_str());
        }
        self.set_last_change_was_user_edit(element, true);
    }

    /// Starts or updates active IME preedit text on `element` without pushing
    /// intermediate steps onto `UndoStack`. `preedit_cursor` is given in UTF-16
    /// code units relative to the start of `text`.
    pub fn update_composition_text(
        &self,
        element: NodeRef<'gc>,
        text: &str,
        preedit_cursor: Option<(u32, u32)>,
    ) -> Option<CompositionState> {
        if !self.is_text_editable(element) {
            return None;
        }
        let cell = self.composition_cell(element)?;
        let before_api = self.text_control_value(element);
        let (range_start, range_end, before) = match cell.take() {
            Some(existing) => (
                existing.state.range_start,
                existing.state.range_end,
                existing.before,
            ),
            None => {
                let before_display = self.text_control_display_value(element);
                let before_selection = self.editable_text_selection(element).unwrap_or_default();
                (
                    before_selection.start,
                    before_selection.end,
                    UndoSnapshot {
                        value: before_display,
                        selection: before_selection,
                    },
                )
            }
        };
        let (after_display, clamped_start, new_end) =
            self.splice_display_value(element, range_start, range_end, text);
        self.write_user_display_value(element, before_api, &after_display);
        let preedit_len = new_end.saturating_sub(clamped_start);
        let clamped_cursor = preedit_cursor.map(|(a, b)| {
            let a = a.min(preedit_len);
            let b = b.min(preedit_len);
            if a <= b { (a, b) } else { (b, a) }
        });
        let caret_at = clamped_cursor.map_or(new_end, |(_, cursor_end)| {
            clamped_start.saturating_add(cursor_end)
        });
        self.set_editable_selection_range(element, caret_at, caret_at, SelectionDirection::None);
        let state = CompositionState {
            range_start: clamped_start,
            range_end: new_end,
            preedit_cursor: clamped_cursor,
        };
        cell.set(Some(Box::new(CompositionData { state, before })));
        self.tree_changed();
        Some(state)
    }

    /// Cancels an active IME composition on `element` by replacing its preedit
    /// span with the empty string. If the value still differs from the
    /// pre-composition snapshot (e.g. an initial selection was cleared), a
    /// single undo entry is recorded.
    pub fn cancel_composition(&self, element: NodeRef<'gc>) -> bool {
        let Some(cell) = self.composition_cell(element) else {
            return false;
        };
        let Some(data) = cell.take() else {
            return false;
        };
        let before_api = self.text_control_value(element);
        let (after_display, clamped_start, _) =
            self.splice_display_value(element, data.state.range_start, data.state.range_end, "");
        self.write_user_display_value(element, before_api, &after_display);
        self.set_editable_selection_range(
            element,
            clamped_start,
            clamped_start,
            SelectionDirection::None,
        );
        let after_selection = self.editable_text_selection(element).unwrap_or_default();
        self.with_undo_stack(element, true, |stack| {
            stack.record(
                data.before,
                UndoSnapshot {
                    value: after_display,
                    selection: after_selection,
                },
                UndoEditKind::Replace,
                false,
            );
        });
        self.tree_changed();
        true
    }

    /// Commits an active IME composition on `element` with `text`, collapsing
    /// the caret to the end of the committed text and recording a single undo
    /// entry from the pre-composition snapshot.
    pub fn commit_composition(&self, element: NodeRef<'gc>, text: &str) -> bool {
        let Some(cell) = self.composition_cell(element) else {
            return false;
        };
        let Some(data) = cell.take() else {
            return false;
        };
        let before_api = self.text_control_value(element);
        let (after_display, _, new_end) =
            self.splice_display_value(element, data.state.range_start, data.state.range_end, text);
        self.write_user_display_value(element, before_api, &after_display);
        self.set_editable_selection_range(element, new_end, new_end, SelectionDirection::None);
        let after_selection = self.editable_text_selection(element).unwrap_or_default();
        self.with_undo_stack(element, true, |stack| {
            stack.record(
                data.before,
                UndoSnapshot {
                    value: after_display,
                    selection: after_selection,
                },
                UndoEditKind::Replace,
                false,
            );
        });
        self.tree_changed();
        true
    }

    /// Finalizes an active IME composition in place (on blur or pointer
    /// click), keeping the current preedit text as committed text, recording a
    /// single undo entry, and returning the finalized preedit substring for
    /// `compositionend.data`.
    pub fn finish_composition_in_place(&self, element: NodeRef<'gc>) -> Option<DomString> {
        let cell = self.composition_cell(element)?;
        let data = cell.take()?;
        let after_display = self.text_control_display_value(element);
        let units: Vec<u16> = after_display.to_str().encode_utf16().collect();
        let start = usize::try_from(data.state.range_start)
            .unwrap_or(usize::MAX)
            .min(units.len());
        let end = usize::try_from(data.state.range_end)
            .unwrap_or(usize::MAX)
            .min(units.len())
            .max(start);
        let committed = DomString::from(String::from_utf16_lossy(
            units.get(start..end).unwrap_or_default(),
        ));
        let after_selection = self.editable_text_selection(element).unwrap_or_default();
        self.with_undo_stack(element, true, |stack| {
            stack.record(
                data.before,
                UndoSnapshot {
                    value: after_display,
                    selection: after_selection,
                },
                UndoEditKind::Replace,
                false,
            );
        });
        self.tree_changed();
        Some(committed)
    }

    fn with_undo_stack<R>(
        &self,
        element: NodeRef<'gc>,
        create: bool,
        f: impl FnOnce(&mut UndoStack) -> R,
    ) -> Option<R> {
        let cell = self.undo_cell(element)?;
        let mut stack = cell.take();
        if stack.is_none() && create {
            stack = Some(Box::default());
        }
        let result = stack.as_deref_mut().map(f);
        cell.set(stack);
        result
    }

    /// Clears `element`'s undo/redo history.
    pub fn clear_undo_stack(&self, element: NodeRef<'gc>) {
        if let Some(cell) = self.undo_cell(element) {
            cell.set(None);
        }
    }

    /// Whether `element` has an undo entry available.
    pub fn can_undo(&self, element: NodeRef<'gc>) -> bool {
        self.with_undo_stack(element, false, |stack| !stack.undo.is_empty())
            .unwrap_or(false)
    }

    /// Whether `element` has a redo entry available.
    pub fn can_redo(&self, element: NodeRef<'gc>) -> bool {
        self.with_undo_stack(element, false, |stack| !stack.redo.is_empty())
            .unwrap_or(false)
    }

    /// The user replaced the code units `start..end` (UTF-16 offsets) of
    /// `element`'s display value with `text` (an edit, its events the caller's):
    /// the value dirty, the cursor after the text, the value before the
    /// user's first change since the last commit kept (Blink's
    /// `TextFieldInputType::SubtreeHasChanged`, `SetValueBeforeFirstUserEdit`),
    /// and the change recorded in the control's bounded undo stack.
    pub fn replace_by_user(&self, element: NodeRef<'gc>, start: u32, end: u32, text: &str) {
        self.replace_by_user_with_kind(element, start, end, text, UndoEditKind::Replace, false);
    }

    /// Like [`Self::replace_by_user`], with explicit undo grouping metadata.
    pub fn replace_by_user_with_kind(
        &self,
        element: NodeRef<'gc>,
        start: u32,
        end: u32,
        text: &str,
        kind: UndoEditKind,
        coalesce: bool,
    ) {
        let before_display = self.text_control_display_value(element);
        let before_api = self.text_control_value(element);
        let before_selection = self.editable_text_selection(element).unwrap_or_default();
        if let Some(cell) = self.composition_cell(element) {
            cell.set(None);
        }
        let (after_display, _, at) = self.splice_display_value(element, start, end, text);
        self.write_user_display_value(element, before_api, &after_display);
        self.set_editable_selection_range(element, at, at, SelectionDirection::None);
        let after_selection = self.editable_text_selection(element).unwrap_or_default();
        self.with_undo_stack(element, true, |stack| {
            stack.record(
                UndoSnapshot {
                    value: before_display,
                    selection: before_selection,
                },
                UndoSnapshot {
                    value: after_display,
                    selection: after_selection,
                },
                kind,
                coalesce,
            );
        });
    }

    fn apply_undo_snapshot(&self, element: NodeRef<'gc>, snapshot: UndoSnapshot) -> TextSelection {
        let before_api = self.text_control_value(element);
        if let Some(cell) = self.composition_cell(element) {
            cell.set(None);
        }
        self.write_user_display_value(element, before_api, &snapshot.value);
        self.set_editable_selection_range(
            element,
            snapshot.selection.start,
            snapshot.selection.end,
            snapshot.selection.direction,
        );
        self.editable_text_selection(element).unwrap_or_default()
    }

    /// Undoes the latest user edit on `element`, returning the restored
    /// selection if an undo entry existed.
    pub fn undo_edit(&self, element: NodeRef<'gc>) -> Option<TextSelection> {
        let snapshot = self.with_undo_stack(element, false, UndoStack::pop_undo)??;
        Some(self.apply_undo_snapshot(element, snapshot))
    }

    /// Redoes the latest undone edit on `element`, returning the restored
    /// selection if a redo entry existed.
    pub fn redo_edit(&self, element: NodeRef<'gc>) -> Option<TextSelection> {
        let snapshot = self.with_undo_stack(element, false, UndoStack::pop_redo)??;
        Some(self.apply_undo_snapshot(element, snapshot))
    }

    /// The user changed `element`'s value from `before` (a step of a
    /// number's spin button or keys): `before` kept as the value before
    /// the user's first change since the last commit, unless one is.
    pub fn note_edit(&self, element: NodeRef<'gc>, before: DomString) {
        if let Some(cell) = self.before_edit_cell(element) {
            let kept = cell.take();
            cell.set(Some(kept.unwrap_or(before)));
        }
    }

    /// HTML's committing of the user's change of `element`'s value (as it
    /// loses the focus, or an input's Enter): whether the value differs
    /// from what it was before the user's first change since the last
    /// commit (the caller fires `change`). None to commit: false.
    pub fn commit_edit(&self, element: NodeRef<'gc>) -> bool {
        // For `email` and `url`, committing collapses unsanitized surrounding
        // whitespace in the visible editor back to the sanitized value (as
        // Chrome's `UpdateView` does on blur). For `number`, invalid text stays
        // visible so the user sees what failed and `badInput` stays true.
        if matches!(
            self.input_kind(element),
            Some(InputKind::Email | InputKind::Url)
        ) && self.input_editing_value(element).is_some()
        {
            self.set_input_editing_value(element, None);
            self.shadow_tree_changed(element);
        }
        let Some(before) = self.before_edit_cell(element).and_then(Cell::take) else {
            return false;
        };
        // Any user edit session marks the control interacted once committed,
        // even when deleting text restores the pre-edit value (no `change`).
        self.set_user_validity(element, true);
        *before.to_str() != *self.text_control_value(element).to_str()
    }

    /// No change of the user's left to commit (WebDriver's clear sets the
    /// value as script does, and fires `change` itself).
    pub fn forget_edit(&self, element: NodeRef<'gc>) {
        if let Some(cell) = self.before_edit_cell(element) {
            cell.set(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(value: &str, at: u32) -> UndoSnapshot {
        UndoSnapshot {
            value: DomString::new(value),
            selection: TextSelection {
                start: at,
                end: at,
                direction: SelectionDirection::None,
            },
        }
    }

    #[test]
    fn undo_stack_coalesces_adjacent_edits_and_invalidates_redo() {
        let mut stack = UndoStack::default();
        stack.record(snap("", 0), snap("a", 1), UndoEditKind::Insert, true);
        stack.record(snap("a", 1), snap("ab", 2), UndoEditKind::Insert, true);
        stack.record(snap("ab", 2), snap("ab ", 3), UndoEditKind::Insert, false);
        stack.record(snap("ab ", 3), snap("ab c", 4), UndoEditKind::Insert, true);
        assert_eq!(stack.undo.len(), 3);

        assert_eq!(stack.pop_undo(), Some(snap("ab ", 3)));
        assert_eq!(stack.pop_undo(), Some(snap("ab", 2)));
        assert_eq!(stack.redo.len(), 2);

        // Redo restores the undone snapshot.
        assert_eq!(stack.pop_redo(), Some(snap("ab ", 3)));
        assert_eq!(stack.redo.len(), 1);

        // A new edit invalidates any remaining redo entries.
        stack.record(snap("ab ", 3), snap("ab x", 4), UndoEditKind::Insert, true);
        assert!(stack.redo.is_empty());
        assert_eq!(stack.pop_redo(), None);
    }

    #[test]
    fn undo_stack_enforces_entry_and_utf16_unit_budgets() {
        let mut stack = UndoStack::default();
        for i in 0..120u32 {
            let before = format!("{i}");
            let after = format!("{}", i + 1);
            stack.record(
                snap(&before, 0),
                snap(&after, 0),
                UndoEditKind::Replace,
                false,
            );
        }
        assert_eq!(stack.undo.len(), MAX_UNDO_ENTRIES);
        assert_eq!(stack.undo.first().unwrap().before.value.to_str(), "20");

        // Large snapshots exceeding MAX_UNDO_UTF16_UNITS evict older entries
        // while always keeping at least the most recent step.
        let mut big = UndoStack::default();
        let half_meg = "a".repeat(600_000);
        big.record(
            snap("", 0),
            snap(&half_meg, 0),
            UndoEditKind::Replace,
            false,
        );
        assert_eq!(big.undo.len(), 1);
        big.record(
            snap(&half_meg, 0),
            snap(&format!("{half_meg}b"), 0),
            UndoEditKind::Replace,
            false,
        );
        assert_eq!(big.undo.len(), 1);
        assert!(big.total_utf16 <= 2 * 600_001);
        assert_eq!(big.pop_undo().unwrap().value.utf16_len(), 600_000);
    }
}
