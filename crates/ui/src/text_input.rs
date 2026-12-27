//! A line of text being edited in a field, whatever the field looks like:
//! the keys, the pointer and the input method on a [`SingleLineEditor`],
//! how far it is scrolled, and painting it (what Views' `Textfield` does
//! apart from its background and border). A [`crate::TextField`] is made of
//! one, and so is a field of another look (the address bar).

use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use gfx::{Color, PointF, RectF};

use crate::event::{Clipboard, Handled, Key, Modifiers, NamedKey};
use crate::text::TextContexts;
use crate::text_editor::SingleLineEditor;

/// The colors a [`TextInput`] is painted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextInputColors {
    /// The text, the caret and the line under what is being composed.
    pub text: Color,
    /// Behind the selection.
    pub selection: Color,
}

pub struct TextInput {
    pub editor: SingleLineEditor,
    /// How far the text is scrolled left to keep the caret in view.
    scroll_x: f32,
    /// The primary button is down in the field: moving selects.
    selecting: bool,
    /// Editing keys as on macOS, or not.
    mac: bool,
}

impl TextInput {
    /// Its text `font_size` CSS px, its keys as on macOS (`mac`) or as
    /// elsewhere.
    pub fn new(font_size: f32, mac: bool) -> Self {
        Self {
            editor: SingleLineEditor::new(font_size),
            scroll_x: 0.0,
            selecting: false,
            mac,
        }
    }

    /// Editing keys as on macOS (`mac`) or as elsewhere.
    pub fn set_mac(&mut self, mac: bool) {
        self.mac = mac;
    }

    /// Shows `text` from its start, in the place of what was edited.
    pub fn show(&mut self, text: &str) {
        self.editor.set_text(text);
        self.scroll_x = 0.0;
    }

    /// Whether a press in the field is still down, so moving selects.
    pub fn is_selecting(&self) -> bool {
        self.selecting
    }

    /// The primary button went down at `point`, in the text's coordinates
    /// (see [`TextInput::paint`]): it places the caret, or with `shift`
    /// moves the selection's end, and starts selecting.
    pub fn mouse_down(&mut self, text: &mut TextContexts, point: PointF, shift: bool) {
        let x = point.x + self.scroll_x;
        if shift {
            self.editor.shift_click_extension(text, x);
        } else {
            self.editor.move_to_point(text, x);
        }
        self.selecting = true;
    }

    pub fn mouse_move(&mut self, text: &mut TextContexts, point: PointF) {
        if self.selecting {
            let x = point.x + self.scroll_x;
            self.editor.extend_selection_to_point(text, x);
        }
    }

    pub fn mouse_up(&mut self) {
        self.selecting = false;
    }

    /// A key while the field has the focus. `typed` is what the key types,
    /// if anything. Those that mean something to the field around the text
    /// aren't handled: Enter, Escape, Tab, up and down, shortcuts it
    /// doesn't know.
    pub fn key(
        &mut self,
        text: &mut TextContexts,
        key: &Key,
        typed: Option<&str>,
        modifiers: Modifiers,
        clipboard: Option<&mut (dyn Clipboard + 'static)>,
    ) -> Handled {
        let mac = self.mac;
        let shift = modifiers.shift;
        // Cmd on macOS, Ctrl elsewhere: select all, copy, cut, paste.
        let primary = if mac { modifiers.meta } else { modifiers.ctrl };
        // A word at a time: Option on macOS, Ctrl elsewhere.
        let word = if mac { modifiers.alt } else { modifiers.ctrl };
        // To the line's end: Cmd+arrow on macOS.
        let line = mac && modifiers.meta;
        match key {
            Key::Named(NamedKey::Backspace) => match () {
                _ if line => {
                    self.editor.select_to_line_start();
                    self.editor.delete_selection();
                }
                _ if word => self.editor.backdelete_word(),
                _ => self.editor.backdelete(),
            },
            Key::Named(NamedKey::Delete) => match () {
                _ if line => {
                    self.editor.select_to_line_end();
                    self.editor.delete_selection();
                }
                _ if word => self.editor.delete_word(),
                _ => self.editor.delete(),
            },
            Key::Named(NamedKey::ArrowLeft) => match (shift, line, word) {
                (true, true, _) => self.editor.select_to_line_start(),
                (true, _, true) => self.editor.select_word_left(text),
                (true, _, _) => self.editor.select_left(text),
                (false, true, _) => self.editor.move_to_line_start(),
                (false, _, true) => self.editor.move_word_left(text),
                (false, _, _) => self.editor.move_left(text),
            },
            Key::Named(NamedKey::ArrowRight) => match (shift, line, word) {
                (true, true, _) => self.editor.select_to_line_end(),
                (true, _, true) => self.editor.select_word_right(text),
                (true, _, _) => self.editor.select_right(text),
                (false, true, _) => self.editor.move_to_line_end(),
                (false, _, true) => self.editor.move_word_right(text),
                (false, _, _) => self.editor.move_right(text),
            },
            Key::Named(NamedKey::Home) if shift => self.editor.select_to_line_start(),
            Key::Named(NamedKey::Home) => self.editor.move_to_line_start(),
            Key::Named(NamedKey::End) if shift => self.editor.select_to_line_end(),
            Key::Named(NamedKey::End) => self.editor.move_to_line_end(),
            Key::Character(c) if primary => match c.to_lowercase().as_str() {
                "a" => self.editor.select_all(),
                "c" => {
                    if let (Some(selected), Some(clipboard)) =
                        (self.editor.selected_text(), clipboard)
                    {
                        clipboard.write(selected);
                    }
                }
                "x" => {
                    if let (Some(selected), Some(clipboard)) =
                        (self.editor.selected_text(), clipboard)
                    {
                        clipboard.write(selected);
                        self.editor.delete_selection();
                    }
                }
                "v" => {
                    if let Some(pasted) = clipboard.and_then(|clipboard| clipboard.read()) {
                        // One line, as Chrome's omnibox makes it.
                        let line: String = pasted
                            .chars()
                            .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
                            .collect();
                        self.editor.insert_or_replace_selection(line.trim());
                    }
                }
                _ => return Handled::No,
            },
            _ => match typed {
                // Ctrl or Cmd with a key types nothing, nor do Enter,
                // Escape and Tab, whose characters are controls.
                Some(typed)
                    if !modifiers.ctrl
                        && !modifiers.meta
                        && !typed.chars().any(char::is_control) =>
                {
                    self.editor.insert_or_replace_selection(typed);
                }
                _ => return Handled::No,
            },
        }
        Handled::Yes
    }

    /// `Ime::Preedit`: text being composed, shown underlined in place;
    /// empty when composing stops.
    pub fn preedit(&mut self, composed: &str, cursor: Option<(usize, usize)>) {
        if composed.is_empty() {
            self.editor.clear_compose();
        } else {
            self.editor.set_compose(composed, cursor);
        }
    }

    /// `Ime::Commit`: text the input method finished.
    pub fn commit(&mut self, committed: &str) {
        self.editor.clear_compose();
        self.editor.insert_or_replace_selection(committed);
    }

    /// Where the IME's candidate window should avoid, in the text's
    /// coordinates.
    pub fn ime_cursor_area(&mut self, text: &mut TextContexts) -> RectF {
        let area = self.editor.ime_cursor_area(text);
        RectF::new(area.x - self.scroll_x, area.y, area.width, area.height)
    }

    /// Paints the text into `area` (its top left is the text's origin; the
    /// text is centred vertically and clipped to it): the glyphs, the IME's
    /// underline and, while the field has the focus (`focused`), the
    /// selection and the caret, which it scrolls to keep in view.
    pub fn paint(
        &mut self,
        text: &mut TextContexts,
        list: &mut DisplayItemList,
        area: RectF,
        focused: bool,
        colors: TextInputColors,
    ) {
        self.editor.refresh_layout(text);
        let layout = self.editor.try_layout().expect("just laid out");
        let top = area.y + ((area.height - layout.height()) / 2.0).round();
        // Keep the caret in view.
        if focused {
            if let Some(caret) = self.editor.cursor_geometry(1.0) {
                let x = caret.x;
                if x - self.scroll_x > area.width - 1.0 {
                    self.scroll_x = x - area.width + 1.0;
                } else if x < self.scroll_x {
                    self.scroll_x = x;
                }
            }
        } else {
            self.scroll_x = 0.0;
        }
        let origin = PointF::new(area.x - self.scroll_x, top);
        let at = |r: RectF| RectF::new(origin.x + r.x, origin.y + r.y, r.width, r.height);
        list.push_op(PaintOp::Save);
        list.push_op(PaintOp::ClipRect {
            rect: area,
            anti_alias: false,
        });
        if focused {
            for rect in self.editor.selection_geometry() {
                let rect = at(rect);
                list.push(
                    PaintOp::DrawRect {
                        rect,
                        flags: PaintFlags::fill(colors.selection),
                    },
                    Some(rect),
                );
            }
        }
        crate::text::paint_glyphs(list, layout, origin, colors.text);
        // Under the text being composed, a line.
        for rect in self.editor.compose_geometry() {
            let underline = RectF::new(
                origin.x + rect.x,
                origin.y + rect.bottom() - 1.0,
                rect.width,
                1.0,
            );
            list.push(
                PaintOp::DrawRect {
                    rect: underline,
                    flags: PaintFlags::fill(colors.text),
                },
                Some(underline),
            );
        }
        if focused && let Some(caret) = self.editor.cursor_geometry(1.0) {
            let rect = at(caret);
            list.push(
                PaintOp::DrawRect {
                    rect,
                    flags: PaintFlags::fill(colors.text),
                },
                Some(rect),
            );
        }
        list.push_op(PaintOp::Restore);
    }
}
