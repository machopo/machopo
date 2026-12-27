//! A field to type a line of text in ([`TextField`]).

use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use gfx::{PointF, RRectF, RectF, SizeF};
use taffy::{AvailableSpace, Size};

use super::{ControlColor, ControlTheme, FOCUS_RING_WIDTH};
use crate::element::Component;
use crate::event::{Cursor, Handled, ImeEvent, KeyEvent, PointerButton, PointerEvent};
use crate::text_input::{TextInput, TextInputColors};
use crate::view::{App, CreateCtx, EventCtx, MeasureCtx, PaintCtx, View};

/// CSS px.
const FONT_SIZE: f32 = 13.0;
const HEIGHT: f32 = 30.0;
/// Between the text and the field's sides.
const PADDING: f32 = 8.0;
const RADIUS: f32 = 6.0;

/// A field to type a line of text in (Views' `Textfield`), as wide as its
/// style says. What is typed is its own state, which whoever needs it asks
/// for ([`TextField::text`]). Given the focus, all of it is selected, so
/// that typing replaces it; a press gives it the focus too, but puts the
/// caret where it is. Enter and Escape are left to the views around it: they
/// are a dialog's.
pub struct TextField {
    props: TextFieldProps,
    input: TextInput,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextFieldProps {
    /// What is in it at first. Changed later, it takes the place of what
    /// was typed.
    pub text: String,
    /// Editing keys as on macOS, or as elsewhere.
    pub mac: bool,
}

impl TextField {
    pub fn text(&self) -> &str {
        self.input.editor.text()
    }

    pub fn selected_text(&self) -> Option<&str> {
        self.input.editor.selected_text()
    }

    /// Where the input method's candidate window should avoid, in the
    /// field's coordinates.
    pub fn ime_cursor_area<A: App>(&mut self, ctx: &mut EventCtx<'_, A>) -> RectF {
        let area = text_area(ctx.size());
        let caret = self.input.ime_cursor_area(ctx.text());
        let top = ((area.height - caret.height) / 2.0).round();
        RectF::new(area.x + caret.x, area.y + top, caret.width, caret.height)
    }
}

/// Where the text goes in a field `size` large.
fn text_area(size: SizeF) -> RectF {
    let width = (size.width - 2.0 * PADDING).max(0.0);
    RectF::new(PADDING, 0.0, width, size.height)
}

impl<A: App<Theme: ControlTheme>> Component<A> for TextField {
    type Props = TextFieldProps;

    fn create(props: &TextFieldProps, _: &mut CreateCtx<'_, A>) -> Self {
        let mut input = TextInput::new(FONT_SIZE, props.mac);
        input.show(&props.text);
        Self {
            props: props.clone(),
            input,
        }
    }

    fn set_props(&mut self, props: &TextFieldProps, ctx: &mut EventCtx<'_, A>) {
        self.input.set_mac(props.mac);
        if self.props.text != props.text {
            self.input.show(&props.text);
            ctx.request_paint();
        }
        self.props = props.clone();
    }
}

impl<A: App<Theme: ControlTheme>> View<A> for TextField {
    fn measure(
        &mut self,
        _: &mut MeasureCtx<'_, A>,
        _: Size<Option<f32>>,
        _: Size<AvailableSpace>,
    ) -> SizeF {
        SizeF::new(0.0, HEIGHT)
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, A>, list: &mut DisplayItemList) {
        let field = RectF::from_size(ctx.size());
        let focused = ctx.is_focused();
        let (text, theme) = ctx.text_and_theme();
        list.push(
            PaintOp::DrawRRect {
                rrect: RRectF::uniform(field, RADIUS),
                flags: PaintFlags::fill(theme.control_color(ControlColor::Field)),
            },
            Some(field),
        );
        let (edge, width) = if focused {
            (ControlColor::FocusRing, FOCUS_RING_WIDTH)
        } else {
            (ControlColor::Border, 1.0)
        };
        let middle = width / 2.0;
        list.push(
            PaintOp::DrawRRect {
                rrect: RRectF::uniform(field.inset(middle), RADIUS - middle),
                flags: PaintFlags::stroke(theme.control_color(edge), width),
            },
            Some(field),
        );
        let colors = TextInputColors {
            text: theme.control_color(ControlColor::Text),
            selection: theme.control_color(ControlColor::Selection),
        };
        self.input
            .paint(text, list, text_area(field.size()), focused, colors);
    }

    fn on_pointer(&mut self, ctx: &mut EventCtx<'_, A>, event: &PointerEvent) -> Handled {
        let area = text_area(ctx.size());
        let p = event.position();
        let in_text = PointF::new(p.x - area.x, p.y - area.y);
        match *event {
            PointerEvent::Down {
                button: PointerButton::Primary,
                modifiers,
                ..
            } => {
                self.input.mouse_down(ctx.text(), in_text, modifiers.shift);
                ctx.request_focus();
                ctx.request_paint();
                Handled::Yes
            }
            PointerEvent::Move { .. } if self.input.is_selecting() => {
                self.input.mouse_move(ctx.text(), in_text);
                ctx.request_paint();
                Handled::Yes
            }
            PointerEvent::Up {
                button: PointerButton::Primary,
                ..
            } => {
                self.input.mouse_up();
                Handled::Yes
            }
            _ => Handled::No,
        }
    }

    fn on_key(&mut self, ctx: &mut EventCtx<'_, A>, event: &KeyEvent) -> Handled {
        if !event.pressed {
            return Handled::No;
        }
        let (text, clipboard) = ctx.text_and_clipboard();
        let handled = self.input.key(
            text,
            &event.key,
            event.text.as_deref(),
            event.modifiers,
            clipboard,
        );
        if handled.is_handled() {
            ctx.request_paint();
        }
        handled
    }

    fn on_ime(&mut self, ctx: &mut EventCtx<'_, A>, event: &ImeEvent) -> Handled {
        match event {
            ImeEvent::Preedit { text, cursor } => self.input.preedit(text, *cursor),
            ImeEvent::Commit(text) => self.input.commit(text),
        }
        ctx.request_paint();
        Handled::Yes
    }

    fn is_focusable(&self) -> bool {
        true
    }

    fn on_focus(&mut self, ctx: &mut EventCtx<'_, A>, focused: bool) {
        if !focused {
            self.input.mouse_up();
            // What was being composed stays, as typed.
            self.input.editor.confirm_compose();
        } else if !self.input.is_selecting() {
            self.input.editor.select_all();
        }
        ctx.request_paint();
    }

    fn cursor(&self, _: PointF) -> Cursor {
        Cursor::Text
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::super::tests::{
        TestApp, column, down, fills, glyph_colors, key, move_to, ops, paints, shade, sized,
        strokes, tree_of, up,
    };
    use super::*;
    use crate::event::{Clipboard, Key, Modifiers, NamedKey};
    use crate::{Element, TextContexts, TextLine, ViewId, ViewTree};

    /// What was copied, shared with the test.
    #[derive(Clone, Default)]
    struct Copied(Rc<RefCell<Option<String>>>);

    impl Clipboard for Copied {
        fn read(&mut self) -> Option<String> {
            self.0.borrow().clone()
        }
        fn write(&mut self, text: &str) -> bool {
            *self.0.borrow_mut() = Some(text.to_owned());
            true
        }
    }

    struct Field {
        tree: ViewTree<TestApp>,
        id: ViewId<TextField>,
        copied: Copied,
    }

    const NONE: Modifiers = Modifiers::NONE;
    const SHIFT: Modifiers = Modifiers {
        shift: true,
        ..NONE
    };
    const CTRL: Modifiers = Modifiers { ctrl: true, ..NONE };
    const ALT: Modifiers = Modifiers { alt: true, ..NONE };
    const META: Modifiers = Modifiers { meta: true, ..NONE };

    fn element(text: &str, mac: bool) -> Element<TestApp> {
        Element::new::<TextField>(TextFieldProps {
            text: text.to_owned(),
            mac,
        })
        .name("field")
    }

    /// The field at the tree's top left, 100 wide: its text from 8 to 92.
    impl Field {
        fn new(text: &str, mac: bool) -> Self {
            let mut tree = tree_of(column(vec![element(text, mac)]));
            let copied = Copied::default();
            tree.set_clipboard(Box::new(copied.clone()));
            let id = tree.find("field").unwrap();
            Self { tree, id, copied }
        }

        fn focused(text: &str, mac: bool) -> Self {
            let mut field = Self::new(text, mac);
            field.tree.set_focus(Some(field.id.any()));
            field
        }

        fn text(&self) -> &str {
            self.tree.get(self.id).unwrap().text()
        }

        fn selected(&self) -> Option<&str> {
            self.tree.get(self.id).unwrap().selected_text()
        }

        /// Its text and what of it is selected, after a named key.
        fn named(&mut self, name: NamedKey, modifiers: Modifiers) -> (&str, Option<&str>) {
            let handled = self.tree.key(&key(Key::Named(name), None, modifiers));
            assert_eq!(handled, Handled::Yes, "{name:?}");
            (self.text(), self.selected())
        }

        fn character(&mut self, c: &str, modifiers: Modifiers) -> Handled {
            let event = key(Key::Character(c.to_owned()), Some(c), modifiers);
            self.tree.key(&event)
        }

        fn type_text(&mut self, text: &str) {
            for c in text.chars() {
                assert_eq!(self.character(&c.to_string(), NONE), Handled::Yes);
            }
        }

        /// The x of the caret, the last thing painted.
        fn caret(&mut self) -> f32 {
            let rects = fills(&ops(&mut self.tree));
            let (rect, color) = *rects.last().unwrap();
            assert_eq!((rect.width, color), (1.0, shade(ControlColor::Text)));
            rect.x
        }
    }

    /// `text` as the field shapes it.
    fn line(text: &str) -> TextLine {
        TextContexts::new(true).label(text, FONT_SIZE)
    }

    #[test]
    fn given_the_focus_all_is_selected_and_typing_replaces_it() {
        let mut field = Field::new("first", true);
        assert_eq!((field.text(), field.selected()), ("first", None));
        let root = field.tree.root();
        assert_eq!(field.tree.advance_focus(root, false), Some(field.id.any()));
        assert_eq!(field.selected(), Some("first"));
        field.type_text("ab c");
        assert_eq!((field.text(), field.selected()), ("ab c", None));
        assert!(field.tree.paint().is_some());
        assert_eq!(field.tree.stale_views(), []);
    }

    #[test]
    fn a_press_puts_the_caret_where_it_is_and_dragging_selects() {
        let mut field = Field::new("abcdef", true);
        field.tree.layout();
        let ab = PADDING + line("ab").width();
        let press = |x: f32| down(x, 15.0, PointerButton::Primary);
        assert_eq!(field.tree.pointer(press(ab)), Handled::Yes);
        assert_eq!(field.tree.focused(), Some(field.id.any()));
        assert_eq!(field.selected(), None);
        assert_eq!(field.caret(), ab);
        field.tree.pointer(move_to(99.0, 15.0));
        assert_eq!(field.selected(), Some("cdef"));
        ops(&mut field.tree);
        field.tree.pointer(up(99.0, 15.0, PointerButton::Primary));
        // The button up, moving selects no more.
        field.tree.pointer(move_to(0.0, 15.0));
        assert_eq!(field.selected(), Some("cdef"));
        // With Shift the caret takes the selection's end along.
        let PointerEvent::Down {
            position,
            button,
            click_count,
            ..
        } = press(0.0)
        else {
            unreachable!()
        };
        field.tree.pointer(PointerEvent::Down {
            position,
            button,
            click_count,
            modifiers: SHIFT,
        });
        field.tree.pointer(up(0.0, 15.0, PointerButton::Primary));
        assert_eq!(field.selected(), Some("ab"));
        ops(&mut field.tree);
        // Another button does nothing.
        let middle = down(50.0, 15.0, PointerButton::Middle);
        assert_eq!(field.tree.pointer(middle), Handled::No);
        assert_eq!(field.selected(), Some("ab"));
    }

    #[test]
    fn the_focus_lost_while_the_button_is_down_ends_the_selecting() {
        let mut field = Field::new("abcdef", true);
        field.tree.layout();
        field.tree.pointer(down(8.0, 15.0, PointerButton::Primary));
        field.tree.set_focus(None);
        field.tree.pointer(move_to(99.0, 15.0));
        assert_eq!(field.selected(), None);
        // And the next focus isn't taken for that press's.
        field.tree.set_focus(Some(field.id.any()));
        assert_eq!(field.selected(), Some("abcdef"));
    }

    #[test]
    fn the_caret_moves_and_selects_by_letter_word_and_line() {
        use NamedKey::{ArrowLeft, ArrowRight, End, Home};
        // The word's modifier, and the line's (as well as Home and End).
        for (mac, word, to_line) in [(true, ALT, Some(META)), (false, CTRL, None)] {
            let shift = |m: Modifiers| Modifiers { shift: true, ..m };
            let mut field = Field::focused("one two", mac);
            let all = "one two";
            // From all of it selected, to an end.
            assert_eq!(field.named(ArrowLeft, NONE), (all, None));
            assert_eq!(field.named(ArrowRight, SHIFT), (all, Some("o")));
            assert_eq!(field.named(ArrowRight, shift(word)), (all, Some("one")));
            assert_eq!(field.named(ArrowRight, NONE), (all, None));
            assert_eq!(field.named(ArrowLeft, SHIFT), (all, Some("e")));
            assert_eq!(field.named(ArrowLeft, shift(word)), (all, Some("one")));
            assert_eq!(field.named(ArrowRight, word), (all, None));
            assert_eq!(field.named(End, SHIFT), (all, Some(" two")));
            assert_eq!(field.named(ArrowRight, NONE), (all, None));
            assert_eq!(field.named(ArrowLeft, word), (all, None));
            assert_eq!(field.named(Home, SHIFT), (all, Some("one ")));
            assert_eq!(field.named(End, NONE), (all, None));
            assert_eq!(field.named(ArrowLeft, SHIFT), (all, Some("o")));
            assert_eq!(field.named(Home, NONE), (all, None));
            assert_eq!(field.named(ArrowRight, SHIFT), (all, Some("o")));
            if let Some(line) = to_line {
                assert_eq!(field.named(ArrowRight, line), (all, None));
                assert_eq!(field.named(ArrowLeft, SHIFT), (all, Some("o")));
                assert_eq!(field.named(ArrowLeft, shift(line)), (all, Some(all)));
                assert_eq!(field.named(ArrowLeft, line), (all, None));
                assert_eq!(field.named(ArrowRight, SHIFT), (all, Some("o")));
                assert_eq!(field.named(ArrowRight, shift(line)), (all, Some(all)));
            }
        }
    }

    #[test]
    fn deleting_by_letter_word_and_line() {
        use NamedKey::{ArrowLeft, ArrowRight, Backspace, Delete};
        for (mac, word) in [(true, ALT), (false, CTRL)] {
            let mut field = Field::focused("one two six", mac);
            field.named(ArrowRight, NONE);
            assert_eq!(field.named(Backspace, NONE).0, "one two si");
            assert_eq!(field.named(Backspace, word).0, "one two ");
            field.named(NamedKey::Home, NONE);
            assert_eq!(field.named(Delete, NONE).0, "ne two ");
            assert_eq!(field.named(Delete, word).0, " two ");
            // What is selected, whatever the key.
            field.named(ArrowRight, SHIFT);
            assert_eq!(field.named(Delete, word).0, "two ");
        }
        let mut field = Field::focused("one two", true);
        field.named(ArrowRight, NONE);
        field.named(ArrowLeft, ALT);
        assert_eq!(field.named(Backspace, META).0, "two");
        field.named(ArrowRight, NONE);
        assert_eq!(field.named(Delete, META).0, "t");
    }

    #[test]
    fn keys_that_mean_something_to_a_dialog_are_left_to_it() {
        let mut field = Field::focused("text", true);
        for name in [
            NamedKey::Enter,
            NamedKey::Escape,
            NamedKey::Tab,
            NamedKey::ArrowUp,
            NamedKey::ArrowDown,
        ] {
            // Enter and Tab type a character of their own on some
            // platforms.
            for typed in [None, Some("\r")] {
                let event = key(Key::Named(name), typed, NONE);
                assert_eq!(field.tree.key(&event), Handled::No, "{name:?}");
            }
        }
        // Shortcuts it doesn't know, and a key let go of.
        assert_eq!(field.character("z", META), Handled::No);
        assert_eq!(field.character("a", CTRL), Handled::No);
        let mut elsewhere = Field::focused("text", false);
        assert_eq!(elsewhere.character("a", META), Handled::No);
        assert_eq!(elsewhere.text(), "text");
        let up = KeyEvent {
            pressed: false,
            ..key(Key::Character("a".into()), Some("a"), NONE)
        };
        assert_eq!(field.tree.key(&up), Handled::No);
        assert_eq!((field.text(), field.selected()), ("text", Some("text")));
    }

    #[test]
    fn copy_cut_and_paste() {
        for (mac, primary) in [(true, META), (false, CTRL)] {
            let mut field = Field::focused("some text", mac);
            field.character("c", primary);
            assert_eq!(field.copied.0.borrow().as_deref(), Some("some text"));
            field.named(NamedKey::ArrowRight, NONE);
            field.named(NamedKey::ArrowLeft, SHIFT);
            field.character("X", primary);
            assert_eq!(field.copied.0.borrow().as_deref(), Some("t"));
            assert_eq!(field.text(), "some tex");
            // With nothing selected, what was copied stays.
            field.character("c", primary);
            field.character("x", primary);
            assert_eq!(field.copied.0.borrow().as_deref(), Some("t"));
            // One line of it.
            *field.copied.0.borrow_mut() = Some(" a\r\nb\n".into());
            field.character("v", primary);
            assert_eq!(field.text(), "some texa  b");
            field.character("a", primary);
            assert_eq!(field.selected(), Some("some texa  b"));
        }
    }

    #[test]
    fn composing_shows_the_text_underlined_and_leaving_keeps_it() {
        let mut field = Field::focused("", true);
        field.type_text("a");
        let preedit = |text: &str| ImeEvent::Preedit {
            text: text.to_owned(),
            cursor: None,
        };
        field.tree.ime(&preedit("bc"));
        assert_eq!(field.text(), "abc");
        let rects = fills(&ops(&mut field.tree));
        let height = line("abc").height();
        let top = ((HEIGHT - height) / 2.0).round();
        let (a, abc) = (line("a").width(), line("abc").width());
        let under = RectF::new(PADDING + a, top + height - 1.0, abc - a, 1.0);
        assert_eq!(rects[0], (under, shade(ControlColor::Text)));
        assert_eq!(rects.len(), 2, "and the caret");
        // What the input method selects of it.
        field.tree.ime(&ImeEvent::Preedit {
            text: "bc".into(),
            cursor: Some((0, 1)),
        });
        assert_eq!(field.selected(), Some("b"));
        // Composing on replaces it, and so does the text it ends as.
        field.tree.ime(&preedit("d"));
        assert_eq!(field.text(), "ad");
        field.tree.ime(&preedit(""));
        assert_eq!(field.text(), "a");
        field.tree.ime(&preedit("e"));
        field.tree.ime(&ImeEvent::Commit("f".into()));
        assert_eq!(field.text(), "af");
        assert_eq!(fills(&ops(&mut field.tree)).len(), 1, "the caret alone");
        // Going elsewhere ends the composing, not the text.
        field.tree.ime(&preedit("gh"));
        field.tree.set_focus(None);
        assert_eq!(field.text(), "afgh");
        assert_eq!(fills(&ops(&mut field.tree)), []);
        assert_eq!(field.tree.stale_views(), []);
        field.tree.set_focus(Some(field.id.any()));
        field.named(NamedKey::ArrowRight, NONE);
        field.type_text("i");
        assert_eq!(field.text(), "afghi");
    }

    #[test]
    fn its_edge_text_and_selection_have_the_themes_colors() {
        let mut field = Field::new("abc", true);
        let area = RectF::new(0.0, 0.0, 100.0, HEIGHT);
        let before = ops(&mut field.tree);
        assert_eq!(paints(&before), [(area, shade(ControlColor::Field))]);
        let edge = strokes(&before);
        assert_eq!(edge, [(area.inset(0.5), 1.0, shade(ControlColor::Border))]);
        assert_eq!(glyph_colors(&before), [shade(ControlColor::Text)]);
        assert_eq!(fills(&before), [], "no caret, nothing selected");
        field.tree.set_focus(Some(field.id.any()));
        let after = ops(&mut field.tree);
        assert_eq!(
            strokes(&after),
            [(area.inset(1.0), 2.0, shade(ControlColor::FocusRing))]
        );
        let abc = line("abc");
        let top = ((HEIGHT - abc.height()) / 2.0).round();
        let selected = RectF::new(PADDING, top, abc.width(), abc.height());
        let rects = fills(&after);
        assert_eq!(rects[0], (selected, shade(ControlColor::Selection)));
        assert_eq!(rects[1].1, shade(ControlColor::Text));
        assert_eq!(rects.len(), 2);
        let clip = after.iter().find_map(|op| match op {
            PaintOp::ClipRect { rect, .. } => Some(*rect),
            _ => None,
        });
        assert_eq!(clip, Some(RectF::new(PADDING, 0.0, 84.0, HEIGHT)));
        // The selection isn't lost with the focus, but isn't seen.
        field.tree.set_focus(None);
        assert_eq!(field.selected(), Some("abc"));
        assert_eq!(fills(&ops(&mut field.tree)), []);
    }

    #[test]
    fn the_text_scrolls_to_keep_the_caret_in_view() {
        let mut field = Field::focused("", true);
        field.type_text(&"w".repeat(50));
        assert!((field.caret() - 91.0).abs() < 0.01, "at the right edge");
        // A press there is on the text's end, not on its start.
        field.tree.pointer(down(91.0, 15.0, PointerButton::Primary));
        field.tree.pointer(up(91.0, 15.0, PointerButton::Primary));
        field.type_text("x");
        assert!(field.text().ends_with("wx"));
        field.caret();
        // Dragged over what is seen, it selects that, not all there is.
        field.tree.pointer(down(91.0, 15.0, PointerButton::Primary));
        field.tree.pointer(move_to(PADDING, 15.0));
        field
            .tree
            .pointer(up(PADDING, 15.0, PointerButton::Primary));
        let seen = field.selected().unwrap().len();
        assert!((5..15).contains(&seen), "{seen}");
        field.named(NamedKey::Home, NONE);
        assert_eq!(field.caret(), PADDING);
        field.named(NamedKey::End, NONE);
        assert!((field.caret() - 91.0).abs() < 0.01);
        // Not edited, it shows its start.
        field.tree.set_focus(None);
        let start = ops(&mut field.tree).iter().find_map(|op| match op {
            PaintOp::DrawGlyphs { positions, .. } => Some(positions[0].x),
            _ => None,
        });
        assert_eq!(start, Some(PADDING));
    }

    #[test]
    fn the_candidate_window_avoids_the_caret() {
        let mut field = Field::focused("abc", true);
        field.tree.layout();
        let caret = field.caret();
        let area = field
            .tree
            .update(field.id, |field, ctx| field.ime_cursor_area(ctx))
            .unwrap();
        let height = line("abc").height();
        let top = ((HEIGHT - height) / 2.0).round();
        assert_eq!(area, RectF::new(caret, top, 1.0, height));
        // Where it is seen, the text scrolled; and at once where another
        // text puts it, before that is painted.
        field.type_text(&"w".repeat(50));
        let caret = field.caret();
        let area = |field: &mut Field| {
            let area =
                |field: &mut TextField, ctx: &mut EventCtx<'_, TestApp>| field.ime_cursor_area(ctx);
            field.tree.update(field.id, area).unwrap().x
        };
        assert_eq!(area(&mut field), caret);
        field.tree.describe(column(vec![element("another", true)]));
        assert_eq!(area(&mut field), PADDING);
    }

    #[test]
    fn only_another_text_in_its_props_takes_the_place_of_what_was_typed() {
        let mut field = Field::focused("first", true);
        field.type_text("typed");
        let describe = |field: &mut Field, text, mac| {
            field.tree.describe(column(vec![element(text, mac)]));
        };
        describe(&mut field, "first", true);
        assert_eq!(field.text(), "typed");
        // Its keys as elsewhere now: Ctrl selects all.
        describe(&mut field, "first", false);
        assert_eq!(field.text(), "typed");
        assert_eq!(field.character("a", CTRL), Handled::Yes);
        ops(&mut field.tree);
        describe(&mut field, "second", false);
        assert_eq!(field.text(), "second");
        assert!(field.tree.paint().is_some());
        describe(&mut field, "first", false);
        assert_eq!(field.text(), "first", "another than the last one");
        ops(&mut field.tree);
        assert_eq!(field.tree.stale_views(), []);
    }

    #[test]
    fn it_is_as_wide_as_its_style_says_under_an_i_beam() {
        let field = element("text", true).style(sized(60.0, HEIGHT));
        let mut tree = tree_of(column(vec![field, element("", true).name("other")]));
        tree.layout();
        let id = tree.find::<TextField>("field").unwrap();
        assert_eq!(tree.bounds(id), Some(RectF::new(0.0, 0.0, 60.0, HEIGHT)));
        let other = tree.find::<TextField>("other").unwrap();
        // The column stretches it.
        let below = RectF::new(0.0, HEIGHT, 100.0, HEIGHT);
        assert_eq!(tree.bounds(other), Some(below));
        assert_eq!(tree.cursor(PointF::new(10.0, 10.0)), Cursor::Text);
    }
}
