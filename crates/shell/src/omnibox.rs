//! The address bar's text field (`OmniboxViewViews`, a Views `Textfield`),
//! a view of the toolbar. Editing is [`ui::TextInput`], as any text field's:
//! the caret, selection, deleting by character or word, and IME
//! composition. What is its own is the URL it goes back to, Enter that
//! navigates, and its look.

use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use gfx::{PointF, RRectF, RectF, SizeF};
use ui::taffy::{AvailableSpace, Size};
use ui::{
    Component, CreateCtx, Cursor, EventCtx, Handled, ImeEvent, Key, KeyEvent, MeasureCtx,
    Modifiers, NamedKey, PaintCtx, PointerButton, PointerEvent, TextContexts, TextInput,
    TextInputColors, View,
};

use crate::chrome::{BrowserUi, UiMessage};
use crate::theme::{BrowserTheme, ColorToken, SizeToken};

pub use ui::Clipboard;

/// Maximum number of UTF-16 code units shown in the address bar (Chromium's
/// `content::kMaxURLDisplayChars`).
pub const MAX_URL_DISPLAY_CHARS: usize = 32 * 1024;

/// Truncates `url` to at most [`MAX_URL_DISPLAY_CHARS`] UTF-16 code units on a
/// valid Unicode scalar boundary for address bar display and editing.
pub fn display_url(url: &str) -> &str {
    protocol::truncate_utf16_units(url, MAX_URL_DISPLAY_CHARS)
}

/// What a key did in the field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyResult {
    /// The field used it.
    Handled,
    /// Not for the field (Tab, shortcuts it doesn't know).
    Ignored,
    /// Enter: navigate to what was typed, as typed (the caller fixes it
    /// up into a URL).
    Navigate(String),
}

/// What the field shows while not editing, and how it edits.
#[derive(Debug, Clone, PartialEq)]
pub struct OmniboxProps {
    /// The page's URL.
    pub url: String,
    /// Editing keys as on macOS.
    pub mac: bool,
    /// Right-side inset reserved inside the pill for trailing action icons
    /// (CSS px; `0.0` uses the default `FieldPadding`).
    pub trailing_inset: f32,
}

pub struct Omnibox {
    input: TextInput,
    focused: bool,
    /// The URL shown while not editing, and what Escape goes back to.
    url: String,
    /// Width reserved on the right side for trailing action icons.
    trailing_inset: f32,
}

impl Omnibox {
    /// Its text `font_size` CSS px.
    pub fn new(font_size: f32) -> Self {
        Self {
            input: TextInput::new(font_size, cfg!(target_os = "macos")),
            focused: false,
            url: String::new(),
            trailing_inset: 0.0,
        }
    }

    pub fn text(&self) -> String {
        self.input.editor.text().to_owned()
    }

    pub fn is_focused(&self) -> bool {
        self.focused
    }

    /// How much of its end the icons in it take.
    pub fn trailing_inset(&self) -> f32 {
        self.trailing_inset
    }

    pub fn selected_text(&self) -> Option<&str> {
        self.input.editor.selected_text()
    }

    /// Editing keys as on macOS (`mac`) or as elsewhere.
    pub fn set_mac(&mut self, mac: bool) {
        self.input.set_mac(mac);
    }

    /// The page's URL, truncated to [`MAX_URL_DISPLAY_CHARS`] UTF-16 code
    /// units. Shown unless the user is editing. Whether the field shows
    /// anything differently.
    pub fn set_url(&mut self, _text: &mut TextContexts, url: &str) -> bool {
        let shown = display_url(url);
        if self.url == shown {
            return false;
        }
        self.url = shown.to_owned();
        if self.focused {
            return false;
        }
        self.input.show(&self.url);
        true
    }

    /// Focus, with everything selected (Cmd+L, or a click while
    /// unfocused), so typing replaces the URL.
    pub fn focus(&mut self, _text: &mut TextContexts) {
        self.focused = true;
        self.input.editor.select_all();
    }

    /// Focus goes elsewhere (the page): the URL comes back.
    pub fn blur(&mut self, _text: &mut TextContexts) {
        self.focused = false;
        self.input.mouse_up();
        self.input.show(&self.url);
    }

    /// The primary button went down at `point`, in the text's coordinates
    /// (see [`Omnibox::paint_text`]), the field already focused: it places
    /// the caret and starts selecting.
    pub fn mouse_down(&mut self, text: &mut TextContexts, point: PointF, shift: bool) {
        self.input.mouse_down(text, point, shift);
    }

    pub fn mouse_move(&mut self, text: &mut TextContexts, point: PointF) {
        self.input.mouse_move(text, point);
    }

    pub fn mouse_up(&mut self) {
        self.input.mouse_up();
    }

    /// A key while focused (listed for users in the crate's README.md,
    /// "鍵盤和滑鼠"; keep it in step). `typed` is what the key types, if
    /// anything.
    pub fn key(
        &mut self,
        text: &mut TextContexts,
        key: &Key,
        typed: Option<&str>,
        modifiers: Modifiers,
        clipboard: Option<&mut (dyn Clipboard + 'static)>,
    ) -> KeyResult {
        match key {
            Key::Named(NamedKey::Enter) => KeyResult::Navigate(self.text()),
            Key::Named(NamedKey::Escape) => {
                self.input.editor.set_text(&self.url);
                self.input.editor.select_all();
                KeyResult::Handled
            }
            // Chrome's omnibox moves through suggestions; there are none.
            Key::Named(NamedKey::ArrowUp | NamedKey::ArrowDown) => KeyResult::Handled,
            _ => match self.input.key(text, key, typed, modifiers, clipboard) {
                Handled::Yes => KeyResult::Handled,
                Handled::No => KeyResult::Ignored,
            },
        }
    }

    /// `Ime::Preedit`: text being composed, shown underlined in place;
    /// empty when composing stops.
    pub fn preedit(
        &mut self,
        _text: &mut TextContexts,
        composed: &str,
        cursor: Option<(usize, usize)>,
    ) {
        self.input.preedit(composed, cursor);
    }

    /// `Ime::Commit`: text the input method finished.
    pub fn commit(&mut self, _text: &mut TextContexts, committed: &str) {
        self.input.commit(committed);
    }

    /// Where the IME's candidate window should avoid, in the text's
    /// coordinates.
    pub fn ime_cursor_area(&mut self, text: &mut TextContexts) -> RectF {
        self.input.ime_cursor_area(text)
    }

    /// Paints the field's text into `area`, in the theme's colors
    /// ([`TextInput::paint`]).
    pub fn paint_text(
        &mut self,
        text: &mut TextContexts,
        theme: &BrowserTheme,
        list: &mut DisplayItemList,
        area: RectF,
    ) {
        let colors = TextInputColors {
            text: theme.color(ColorToken::FieldText),
            selection: theme.color(ColorToken::FieldSelection),
        };
        self.input.paint(text, list, area, self.focused, colors);
    }
}

/// Where the field's text goes within the field: the field without its
/// leading padding and the wider of its trailing padding or trailing action
/// inset.
fn text_area(theme: &BrowserTheme, size: SizeF, trailing_inset: f32) -> RectF {
    let padding = theme.size(SizeToken::FieldPadding);
    let right = padding.max(trailing_inset);
    RectF::new(
        padding,
        0.0,
        (size.width - padding - right).max(0.0),
        size.height,
    )
}

impl Component<BrowserUi> for Omnibox {
    type Props = OmniboxProps;

    fn create(props: &OmniboxProps, ctx: &mut CreateCtx<'_, BrowserUi>) -> Self {
        let mut omnibox = Self::new(ctx.theme().size(SizeToken::FieldFontSize));
        omnibox.set_mac(props.mac);
        omnibox.trailing_inset = props.trailing_inset;
        omnibox.set_url(ctx.text(), &props.url);
        omnibox
    }

    fn set_props(&mut self, props: &OmniboxProps, ctx: &mut EventCtx<'_, BrowserUi>) {
        self.set_mac(props.mac);
        let mut changed = self.set_url(ctx.text(), &props.url);
        if self.trailing_inset != props.trailing_inset {
            self.trailing_inset = props.trailing_inset;
            changed = true;
        }
        if changed {
            ctx.request_paint();
        }
    }
}

impl View<BrowserUi> for Omnibox {
    fn measure(
        &mut self,
        ctx: &mut MeasureCtx<'_, BrowserUi>,
        _: Size<Option<f32>>,
        _: Size<AvailableSpace>,
    ) -> SizeF {
        // As wide as the toolbar leaves it (its style grows it).
        SizeF::new(0.0, ctx.theme().size(SizeToken::FieldHeight))
    }

    /// The field, rounded, with a focus ring while it has the keys, and
    /// its text.
    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        let field = RectF::from_size(ctx.size());
        let theme = ctx.theme();
        let (ring_color, focused_color, field_color) = (
            theme.color(ColorToken::FocusRing),
            theme.color(ColorToken::FieldFocused),
            theme.color(ColorToken::Field),
        );
        let area = text_area(theme, field.size(), self.trailing_inset);
        if self.focused {
            let ring = field.inset(-1.0);
            list.push(
                PaintOp::DrawRRect {
                    rrect: RRectF::uniform(ring, ring.height / 2.0),
                    flags: PaintFlags::fill(ring_color),
                },
                Some(ring),
            );
        }
        list.push(
            PaintOp::DrawRRect {
                rrect: RRectF::uniform(field, field.height / 2.0),
                flags: PaintFlags::fill(if self.focused {
                    focused_color
                } else {
                    field_color
                }),
            },
            Some(field),
        );
        let (shared_text, theme) = ctx.text_and_theme();
        self.paint_text(shared_text, theme, list, area);
    }

    fn on_pointer(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, event: &PointerEvent) -> Handled {
        let area = text_area(ctx.theme(), ctx.size(), self.trailing_inset);
        let p = event.position();
        let in_text = PointF::new(p.x - area.x, p.y - area.y);
        match *event {
            PointerEvent::Down {
                button: PointerButton::Primary,
                modifiers,
                ..
            } => {
                // The first click focuses and selects all, as in Chrome;
                // later ones place the caret and start selecting.
                if self.focused {
                    self.mouse_down(ctx.text(), in_text, modifiers.shift);
                    ctx.request_paint();
                } else {
                    ctx.request_focus();
                }
                Handled::Yes
            }
            PointerEvent::Move { .. } if self.input.is_selecting() => {
                self.mouse_move(ctx.text(), in_text);
                ctx.request_paint();
                Handled::Yes
            }
            PointerEvent::Up {
                button: PointerButton::Primary,
                ..
            } => {
                self.mouse_up();
                Handled::Yes
            }
            _ => Handled::No,
        }
    }

    fn on_focus(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, focused: bool) {
        if focused {
            self.focus(ctx.text());
        } else {
            self.blur(ctx.text());
        }
        ctx.request_paint();
    }

    fn on_key(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, event: &KeyEvent) -> Handled {
        if !event.pressed {
            return Handled::No;
        }
        let (text, clipboard) = ctx.text_and_clipboard();
        match self.key(
            text,
            &event.key,
            event.text.as_deref(),
            event.modifiers,
            clipboard,
        ) {
            KeyResult::Navigate(typed) => ctx.submit(UiMessage::Navigate(typed)),
            KeyResult::Handled => ctx.request_paint(),
            KeyResult::Ignored => return Handled::No,
        }
        Handled::Yes
    }

    fn on_ime(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, event: &ImeEvent) -> Handled {
        match event {
            ImeEvent::Preedit { text, cursor } => self.preedit(ctx.text(), text, *cursor),
            ImeEvent::Commit(text) => self.commit(ctx.text(), text),
        }
        ctx.request_paint();
        Handled::Yes
    }

    fn cursor(&self, _: PointF) -> Cursor {
        Cursor::Text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeClipboard(Option<String>);

    impl Clipboard for FakeClipboard {
        fn read(&mut self) -> Option<String> {
            self.0.clone()
        }
        fn write(&mut self, text: &str) -> bool {
            self.0 = Some(text.to_owned());
            true
        }
    }

    const NONE: Modifiers = Modifiers::NONE;
    const SHIFT: Modifiers = Modifiers {
        shift: true,
        ..Modifiers::NONE
    };
    const CTRL: Modifiers = Modifiers {
        ctrl: true,
        ..Modifiers::NONE
    };
    const ALT: Modifiers = Modifiers {
        alt: true,
        ..Modifiers::NONE
    };
    const META: Modifiers = Modifiers {
        meta: true,
        ..Modifiers::NONE
    };

    struct Field {
        omnibox: Omnibox,
        text: TextContexts,
        clipboard: FakeClipboard,
    }

    impl Field {
        fn new(url: &str, mac: bool) -> Self {
            let mut text = TextContexts::new(true);
            let mut omnibox = Omnibox::new(14.0);
            omnibox.set_mac(mac);
            omnibox.set_url(&mut text, url);
            Self {
                omnibox,
                text,
                clipboard: FakeClipboard::default(),
            }
        }

        fn key(&mut self, key: Key, typed: Option<&str>, modifiers: Modifiers) -> KeyResult {
            self.omnibox.key(
                &mut self.text,
                &key,
                typed,
                modifiers,
                Some(&mut self.clipboard),
            )
        }

        fn named(&mut self, key: NamedKey, modifiers: Modifiers) -> KeyResult {
            self.key(Key::Named(key), None, modifiers)
        }

        fn shortcut(&mut self, c: &str, modifiers: Modifiers) -> KeyResult {
            self.key(Key::Character(c.into()), Some(c), modifiers)
        }

        fn type_text(&mut self, text: &str) {
            for c in text.chars() {
                let s = c.to_string();
                let result = self.key(Key::Character(s.clone()), Some(&s), NONE);
                assert_eq!(result, KeyResult::Handled);
            }
        }

        fn focus(&mut self) {
            self.omnibox.focus(&mut self.text);
        }

        fn text(&self) -> String {
            self.omnibox.text()
        }
    }

    #[test]
    fn focus_selects_the_url_and_typing_replaces_it() {
        let mut field = Field::new("https://a.test/", true);
        assert_eq!(field.text(), "https://a.test/");
        field.focus();
        assert_eq!(field.omnibox.selected_text(), Some("https://a.test/"));
        field.type_text("b.test");
        assert_eq!(
            field.named(NamedKey::Enter, NONE),
            KeyResult::Navigate("b.test".into())
        );
        // A new URL while editing doesn't overwrite the edit…
        field.omnibox.set_url(&mut field.text, "https://c.test/");
        assert_eq!(field.text(), "b.test");
        // …Escape goes back to it, and losing focus shows it.
        field.named(NamedKey::Escape, NONE);
        assert_eq!(field.text(), "https://c.test/");
        field.type_text("x");
        field.omnibox.blur(&mut field.text);
        assert_eq!(field.text(), "https://c.test/");
        assert!(!field.omnibox.is_focused());
    }

    #[test]
    fn caret_movement_and_deleting_by_platform() {
        // macOS: Option is a word, Cmd the whole line.
        let mut field = Field::new("", true);
        field.focus();
        field.type_text("one two three");
        field.named(NamedKey::Backspace, ALT);
        assert_eq!(field.text(), "one two ");
        field.named(NamedKey::ArrowLeft, META);
        field.named(NamedKey::Delete, NONE);
        assert_eq!(field.text(), "ne two ");
        field.named(NamedKey::ArrowRight, META);
        field.named(NamedKey::Backspace, META);
        assert_eq!(field.text(), "");
        // Elsewhere: Ctrl is a word.
        let mut field = Field::new("", false);
        field.focus();
        field.type_text("one two");
        field.named(NamedKey::Backspace, CTRL);
        assert_eq!(field.text(), "one ");
        field.named(NamedKey::Home, NONE);
        field.named(NamedKey::End, SHIFT);
        assert_eq!(field.omnibox.selected_text(), Some("one "));
    }

    #[test]
    fn copy_cut_and_paste() {
        let mut field = Field::new("https://a.test/path", true);
        field.focus();
        let cmd = META;
        field.shortcut("c", cmd);
        assert_eq!(field.clipboard.0.as_deref(), Some("https://a.test/path"));
        // Select "path" and cut it.
        field.named(NamedKey::End, NONE);
        for _ in 0..4 {
            field.named(NamedKey::ArrowLeft, SHIFT);
        }
        field.shortcut("x", cmd);
        assert_eq!(field.clipboard.0.as_deref(), Some("path"));
        assert_eq!(field.text(), "https://a.test/");
        // Pasting makes one line.
        field.clipboard.0 = Some("p\nq\r\n".into());
        field.shortcut("v", cmd);
        assert_eq!(field.text(), "https://a.test/p q");
        // Ctrl does nothing on macOS, and types nothing.
        assert_eq!(field.shortcut("a", CTRL), KeyResult::Ignored);
        assert_eq!(field.text(), "https://a.test/p q");
        // Elsewhere it is Ctrl.
        let mut field = Field::new("x", false);
        field.focus();
        field.shortcut("c", CTRL);
        assert_eq!(field.clipboard.0.as_deref(), Some("x"));
    }

    #[test]
    fn ime_composition_then_commit() {
        let mut field = Field::new("", true);
        field.focus();
        field.type_text("a");
        field.omnibox.preedit(&mut field.text, "ㄗˋ", Some((0, 0)));
        assert!(field.omnibox.input.editor.is_composing());
        field.omnibox.preedit(&mut field.text, "", None);
        field.omnibox.commit(&mut field.text, "字");
        assert_eq!(field.text(), "a字");
        assert!(!field.omnibox.input.editor.is_composing());
    }

    #[test]
    fn clicks_focus_then_place_the_caret() {
        // On the tree: the first click focuses it, which selects all.
        let mut tree =
            ui::ViewTree::<BrowserUi>::new(BrowserTheme::light(), TextContexts::new(true));
        tree.set_size(SizeF::new(200.0, 30.0));
        tree.set_style(
            tree.root(),
            ui::taffy::Style {
                align_items: ui::taffy::AlignItems::STRETCH,
                ..ui::taffy::Style::default()
            },
        );
        let id = tree.insert(Omnibox::new(14.0));
        tree.append_child(tree.root(), id);
        tree.set_style(
            id,
            ui::taffy::Style {
                flex_grow: 1.0,
                ..ui::taffy::Style::default()
            },
        );
        tree.update(id, |omnibox, ctx| omnibox.set_url(ctx.text(), "abcdef"));
        tree.layout();
        let at = |x: f32, down: bool| {
            let position = PointF::new(x, 5.0);
            if down {
                PointerEvent::Down {
                    position,
                    button: PointerButton::Primary,
                    click_count: 1,
                    modifiers: NONE,
                }
            } else {
                PointerEvent::Up {
                    position,
                    button: PointerButton::Primary,
                    click_count: 1,
                    modifiers: NONE,
                }
            }
        };
        let moved = |x: f32| PointerEvent::Move {
            position: PointF::new(x, 5.0),
            modifiers: NONE,
        };
        tree.pointer(at(190.0, true));
        assert!(tree.get(id).unwrap().is_focused());
        assert_eq!(tree.focused(), Some(id.any()));
        assert_eq!(tree.get(id).unwrap().selected_text(), Some("abcdef"));
        tree.pointer(at(190.0, false));
        // Then a click at the start puts the caret there; dragging to the
        // end selects all of it.
        tree.pointer(at(0.0, true));
        assert_eq!(tree.get(id).unwrap().selected_text(), None);
        tree.pointer(moved(190.0));
        tree.pointer(at(190.0, false));
        assert_eq!(tree.get(id).unwrap().selected_text(), Some("abcdef"));
        // Moving without the button changes nothing.
        tree.pointer(moved(0.0));
        assert_eq!(tree.get(id).unwrap().selected_text(), Some("abcdef"));
        // Losing the keys brings the URL back, unselected.
        tree.set_focus(None);
        assert!(!tree.get(id).unwrap().is_focused());
        assert_eq!(tree.get(id).unwrap().selected_text(), None);
    }

    #[test]
    fn paint_clips_text_and_keeps_the_caret_in_view() {
        let mut field = Field::new("", true);
        field.focus();
        field.type_text(&"w".repeat(100));
        let mut list = DisplayItemList::new();
        let area = RectF::new(10.0, 5.0, 100.0, 20.0);
        field
            .omnibox
            .paint_text(&mut field.text, &BrowserTheme::light(), &mut list, area);
        // Scrolled so the caret, at the end, is at the area's right edge.
        let caret = list
            .ops()
            .iter()
            .rev()
            .find_map(|op| match op {
                PaintOp::DrawRect { rect, .. } => Some(*rect),
                _ => None,
            })
            .unwrap();
        assert!(caret.x > 100.0 && caret.right() <= 110.0, "{caret:?}");
        assert!(matches!(list.ops()[1], PaintOp::ClipRect { rect, .. } if rect == area));
        assert!(
            list.ops()
                .iter()
                .any(|op| matches!(op, PaintOp::DrawGlyphs { .. }))
        );
    }

    #[test]
    fn up_and_down_are_the_fields_and_escape_selects_the_url_again() {
        let mut field = Field::new("https://a.test/", true);
        field.focus();
        for key in [NamedKey::ArrowUp, NamedKey::ArrowDown] {
            assert_eq!(field.named(key, NONE), KeyResult::Handled);
            assert_eq!(field.omnibox.selected_text(), Some("https://a.test/"));
        }
        assert_eq!(field.named(NamedKey::Tab, NONE), KeyResult::Ignored);
        // Escape selects the URL it goes back to, as the focus did.
        field.type_text("b");
        assert_eq!(field.named(NamedKey::Escape, NONE), KeyResult::Handled);
        assert_eq!(field.omnibox.selected_text(), Some("https://a.test/"));
    }

    #[test]
    fn text_and_selection_have_the_fields_colors_and_a_press_ends_with_the_focus() {
        let mut field = Field::new("abc", true);
        field.focus();
        let theme = BrowserTheme::light();
        let mut list = DisplayItemList::new();
        let area = RectF::new(0.0, 0.0, 100.0, 30.0);
        field
            .omnibox
            .paint_text(&mut field.text, &theme, &mut list, area);
        let colors: Vec<_> = list
            .ops()
            .iter()
            .filter_map(|op| match op {
                PaintOp::DrawRect { flags, .. } | PaintOp::DrawGlyphs { flags, .. } => {
                    Some(flags.color)
                }
                _ => None,
            })
            .collect();
        let text = theme.color(ColorToken::FieldText);
        let selection = theme.color(ColorToken::FieldSelection);
        assert_eq!(colors, [selection, text, text], "selection, glyphs, caret");
        // The focus lost with the button down: moving selects nothing.
        let press = PointF::new(0.0, 5.0);
        field.omnibox.mouse_down(&mut field.text, press, false);
        field.omnibox.blur(&mut field.text);
        field
            .omnibox
            .mouse_move(&mut field.text, PointF::new(90.0, 5.0));
        assert_eq!(field.omnibox.selected_text(), None);
    }

    #[test]
    fn trailing_inset_shrinks_text_area_without_changing_zero_inset() {
        let theme = BrowserTheme::light();
        let size = SizeF::new(200.0, 30.0);
        let pad = theme.size(SizeToken::FieldPadding);
        assert_eq!(
            text_area(&theme, size, 0.0),
            RectF::new(pad, 0.0, 200.0 - 2.0 * pad, 30.0)
        );
        assert_eq!(
            text_area(&theme, size, 32.0),
            RectF::new(pad, 0.0, 200.0 - pad - 32.0, 30.0)
        );
    }

    #[test]
    fn set_url_truncates_to_max_url_display_chars_and_dedups_prefix() {
        let mut field = Field::new("", true);
        let prefix = "https://a.test/";
        let base = format!(
            "{prefix}{}",
            "a".repeat(MAX_URL_DISPLAY_CHARS - prefix.len())
        );
        let long_a = format!("{base}tail-one");
        let long_b = format!("{base}tail-two");

        assert!(field.omnibox.set_url(&mut field.text, &long_a));
        assert_eq!(field.omnibox.text(), base);
        assert!(
            !field.omnibox.set_url(&mut field.text, &long_b),
            "identical truncated prefix must not trigger a repaint"
        );

        // Non-BMP emoji (2 UTF-16 code units) straddling the limit is excluded cleanly.
        let mut straddle = "b".repeat(MAX_URL_DISPLAY_CHARS - 1);
        straddle.push('😀');
        straddle.push('z');
        assert!(field.omnibox.set_url(&mut field.text, &straddle));
        assert_eq!(field.omnibox.text().len(), MAX_URL_DISPLAY_CHARS - 1);
        assert!(field.omnibox.text().encode_utf16().count() <= MAX_URL_DISPLAY_CHARS);
    }
}
