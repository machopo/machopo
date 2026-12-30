//! A button with a line of text ([`Button`]).

use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use gfx::{Color, PointF, RRectF, RectF, SizeF};
use taffy::{AvailableSpace, Size};

use super::{ControlColor, ControlTheme, Press, paint_focus_ring};
use crate::element::Component;
use crate::event::{Handled, Key, KeyEvent, Modifiers, NamedKey, PointerEvent};
use crate::text::{LabelStyle, TextContexts, TextLine};
use crate::view::{App, CreateCtx, EventCtx, MeasureCtx, PaintCtx, View};

/// CSS px.
const FONT_SIZE: f32 = 12.0;
const HEIGHT: f32 = 28.0;
/// Between the text and the button's edge.
const PADDING: f32 = 16.0;
const MIN_WIDTH: f32 = 76.0;
const RADIUS: f32 = 6.0;

/// Over a prominent button while the pointer is over it: a shade darker,
/// whatever its color.
const PROMINENT_HOVER: Color = Color::rgba(0, 0, 0, 28);

/// A button with a line of text that sends a message when it is clicked, or
/// pressed with the keyboard while it has the focus (Views'
/// `MdTextButton`). A click doesn't give it the focus: what had it, a text
/// field say, goes on having it.
#[derive(Debug)]
pub struct Button<M> {
    props: ButtonProps<M>,
    hovered: bool,
    press: Press,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ButtonProps<M> {
    pub text: String,
    /// Filled with the accent color: the one of a row most likely wanted.
    pub prominent: bool,
    /// Keys as on macOS, where Enter is the dialog's whichever of its
    /// buttons has the focus; elsewhere it presses the one that has it.
    pub mac: bool,
    /// What pressing it sends.
    pub on_press: M,
}

fn label(text: &mut TextContexts, label: &str) -> TextLine {
    text.label_styled(label, LabelStyle::new(FONT_SIZE).bold(true))
}

impl<M> Button<M> {
    pub fn text(&self) -> &str {
        &self.props.text
    }

    pub fn is_prominent(&self) -> bool {
        self.props.prominent
    }
}

impl<A> Component<A> for Button<A::Message>
where
    A: App<Theme: ControlTheme, Message: Clone + PartialEq>,
{
    type Props = ButtonProps<A::Message>;

    fn create(props: &Self::Props, _: &mut CreateCtx<'_, A>) -> Self {
        Self {
            props: props.clone(),
            hovered: false,
            press: Press::default(),
        }
    }

    fn set_props(&mut self, props: &Self::Props, ctx: &mut EventCtx<'_, A>) {
        if self.props.text != props.text {
            ctx.request_layout();
        }
        if self.props.prominent != props.prominent {
            ctx.request_paint();
        }
        self.props = props.clone();
    }
}

impl<A> View<A> for Button<A::Message>
where
    A: App<Theme: ControlTheme, Message: Clone + PartialEq>,
{
    fn measure(
        &mut self,
        ctx: &mut MeasureCtx<'_, A>,
        _: Size<Option<f32>>,
        _: Size<AvailableSpace>,
    ) -> SizeF {
        let text = label(ctx.text(), &self.props.text).width();
        SizeF::new((text.ceil() + 2.0 * PADDING).max(MIN_WIDTH), HEIGHT)
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, A>, list: &mut DisplayItemList) {
        let rect = RectF::from_size(ctx.size());
        let focused = ctx.is_focused();
        let (text, theme) = ctx.text_and_theme();
        let mut fill = |color| {
            list.push(
                PaintOp::DrawRRect {
                    rrect: RRectF::uniform(rect, RADIUS),
                    flags: PaintFlags::fill(color),
                },
                Some(rect),
            );
        };
        let color = if self.props.prominent {
            fill(theme.control_color(ControlColor::Accent));
            if self.hovered {
                fill(PROMINENT_HOVER);
            }
            ControlColor::OnAccent
        } else {
            if self.hovered {
                fill(theme.control_color(ControlColor::ButtonHover));
            }
            list.push(
                PaintOp::DrawRRect {
                    rrect: RRectF::uniform(rect.inset(0.5), RADIUS - 0.5),
                    flags: PaintFlags::stroke(theme.control_color(ControlColor::Border), 1.0),
                },
                Some(rect),
            );
            ControlColor::Text
        };
        let line = label(text, &self.props.text);
        // Too long for it, it is cut off at the end, not at both.
        let left = ((rect.width - line.width()) / 2.0).round().max(0.0);
        let top = ((rect.height - line.height()) / 2.0).round();
        list.push_op(PaintOp::Save);
        list.push_op(PaintOp::ClipRect {
            rect,
            anti_alias: false,
        });
        crate::text::paint_glyphs(
            list,
            &line,
            PointF::new(left, top),
            theme.control_color(color),
        );
        list.push_op(PaintOp::Restore);
        if focused {
            let ring = theme.control_color(ControlColor::FocusRing);
            paint_focus_ring(list, rect, RADIUS, ring);
        }
    }

    fn on_pointer(&mut self, ctx: &mut EventCtx<'_, A>, event: &PointerEvent) -> Handled {
        let (handled, clicked) = self.press.on_pointer(ctx.size(), event);
        if clicked {
            ctx.submit(self.props.on_press.clone());
        }
        handled
    }

    fn on_hover(&mut self, ctx: &mut EventCtx<'_, A>, hovered: bool) {
        if self.hovered != hovered {
            self.hovered = hovered;
            ctx.request_paint();
        }
    }

    fn on_key(&mut self, ctx: &mut EventCtx<'_, A>, event: &KeyEvent) -> Handled {
        let presses = match event.key {
            Key::Named(NamedKey::Space) => true,
            Key::Named(NamedKey::Enter) => !self.props.mac,
            _ => false,
        };
        if !presses || !event.pressed || event.modifiers != Modifiers::NONE {
            return Handled::No;
        }
        // Held down, it is one press: what it opened may put a button
        // under the same key.
        if !event.repeat {
            ctx.submit(self.props.on_press.clone());
        }
        Handled::Yes
    }

    fn is_focusable(&self) -> bool {
        true
    }

    fn on_focus(&mut self, ctx: &mut EventCtx<'_, A>, _: bool) {
        ctx.request_paint();
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{
        TestApp, clips, column, down, glyph_colors, key, move_to, ops, paints, shade, sized,
        strokes, tree_of, up,
    };
    use super::*;
    use crate::event::PointerButton;
    use crate::{Element, TextField, TextFieldProps, ViewTree};

    type TestButton = Button<&'static str>;

    fn props(text: &str) -> ButtonProps<&'static str> {
        ButtonProps {
            text: text.to_owned(),
            prominent: false,
            mac: true,
            on_press: "pressed",
        }
    }

    fn element(props: ButtonProps<&'static str>) -> Element<TestApp> {
        Element::new::<TestButton>(props)
            .name("button")
            .style(sized(80.0, HEIGHT))
    }

    /// A button 80 × 28 at the tree's top left.
    fn button(props: ButtonProps<&'static str>) -> ViewTree<TestApp> {
        tree_of(column(vec![element(props)]))
    }

    const AREA: RectF = RectF::new(0.0, 0.0, 80.0, HEIGHT);

    #[test]
    fn it_is_as_wide_as_its_text_but_not_too_narrow() {
        let width = |tree: &mut ViewTree<TestApp>| {
            tree.layout();
            let id = tree.find::<TestButton>("button").unwrap();
            let bounds = tree.bounds(id).unwrap();
            assert_eq!(bounds.height, HEIGHT);
            bounds.width
        };
        let of = |text: &str| {
            let own_size = taffy::Style {
                align_self: Some(taffy::AlignItems::START),
                flex_shrink: 0.0,
                ..taffy::Style::default()
            };
            let button = Element::new::<TestButton>(props(text)).name("button");
            column(vec![button.style(own_size)])
        };
        let mut tree = tree_of(of("OK"));
        assert_eq!(width(&mut tree), MIN_WIDTH);
        // Another text lays it out again.
        let long = "A button with a long text";
        tree.describe(of(long));
        let text = label(tree.text(), long).width();
        assert_eq!(width(&mut tree), text.ceil() + 2.0 * PADDING);
    }

    #[test]
    fn a_plain_one_has_an_edge_and_a_prominent_one_is_filled() {
        let mut tree = button(props("OK"));
        let plain = ops(&mut tree);
        assert_eq!(paints(&plain), []);
        let edge = (AREA.inset(0.5), 1.0, shade(ControlColor::Border));
        assert_eq!(strokes(&plain), [edge]);
        assert_eq!(glyph_colors(&plain), [shade(ControlColor::Text)]);
        tree.pointer(move_to(40.0, 14.0));
        let hovered = ops(&mut tree);
        assert_eq!(paints(&hovered), [(AREA, shade(ControlColor::ButtonHover))]);
        assert_eq!(strokes(&hovered), [edge]);

        tree.describe(column(vec![element(ButtonProps {
            prominent: true,
            ..props("OK")
        })]));
        let hovered = ops(&mut tree);
        let accent = (AREA, shade(ControlColor::Accent));
        assert_eq!(paints(&hovered), [accent, (AREA, PROMINENT_HOVER)]);
        tree.pointer(move_to(40.0, 50.0));
        let prominent = ops(&mut tree);
        assert_eq!(paints(&prominent), [accent]);
        assert_eq!(strokes(&prominent), []);
        assert_eq!(glyph_colors(&prominent), [shade(ControlColor::OnAccent)]);
        assert_eq!(tree.stale_views(), []);
    }

    #[test]
    fn its_text_is_bold_in_the_middle_and_too_long_cut_off_at_the_end() {
        let long = "A button with a text far too long for it";
        for text in ["OK", long] {
            let mut tree = button(props(text));
            let line = label(tree.text(), text);
            let left = if text == long {
                0.0
            } else {
                ((80.0 - line.width()) / 2.0).round()
            };
            let origin = PointF::new(left, ((HEIGHT - line.height()) / 2.0).round());
            let mut expected = DisplayItemList::default();
            crate::text::paint_glyphs(&mut expected, &line, origin, shade(ControlColor::Text));
            let mut not_bold = DisplayItemList::default();
            let plain = tree.text().label(text, FONT_SIZE);
            crate::text::paint_glyphs(&mut not_bold, &plain, origin, shade(ControlColor::Text));
            assert_ne!(expected.ops(), not_bold.ops());
            let ops = ops(&mut tree);
            assert!(ops.contains(&expected.ops()[0]), "{text}");
            assert_eq!(clips(&ops), [AREA]);
        }
    }

    #[test]
    fn a_click_sends_its_message_and_leaves_the_focus_where_it_was() {
        let both = |on_press| {
            let field = Element::new::<TextField>(TextFieldProps {
                text: String::new(),
                mac: true,
            });
            let button = element(ButtonProps {
                on_press,
                ..props("OK")
            });
            column(vec![button, field.name("field")])
        };
        let mut tree = tree_of(both("pressed"));
        tree.layout();
        let field = tree.find::<TextField>("field").unwrap();
        tree.set_focus(Some(field.any()));
        let click = |tree: &mut ViewTree<TestApp>, at: f32| {
            tree.pointer(down(40.0, 14.0, PointerButton::Primary));
            tree.pointer(up(at, 14.0, PointerButton::Primary));
            tree.take_messages()
        };
        assert_eq!(click(&mut tree, 40.0), ["pressed"]);
        assert_eq!(click(&mut tree, 90.0), Vec::<&str>::new());
        tree.describe(both("another"));
        assert_eq!(click(&mut tree, 40.0), ["another"]);
        assert_eq!(tree.focused(), Some(field.any()));
    }

    #[test]
    fn space_presses_it_and_enter_but_on_macos() {
        for mac in [true, false] {
            let mut tree = button(ButtonProps { mac, ..props("OK") });
            let id = tree.find::<TestButton>("button").unwrap();
            tree.set_focus(Some(id.any()));
            let none = Modifiers::NONE;
            let mut press = |event: &KeyEvent| (tree.key(event), tree.take_messages());
            let space = key(Key::Named(NamedKey::Space), Some(" "), none);
            let enter = key(Key::Named(NamedKey::Enter), Some("\r"), none);
            let pressed = (Handled::Yes, vec!["pressed"]);
            let ignored = (Handled::No, vec![]);
            assert_eq!(press(&space), pressed);
            let on_enter = if mac { &ignored } else { &pressed };
            assert_eq!(press(&enter), *on_enter);
            // Held down, once; let go of, not again; with a modifier it is
            // a shortcut.
            let repeat = KeyEvent {
                repeat: true,
                ..space.clone()
            };
            assert_eq!(press(&repeat), (Handled::Yes, vec![]));
            let up = KeyEvent {
                pressed: false,
                ..space.clone()
            };
            assert_eq!(press(&up), ignored);
            let ctrl = KeyEvent {
                modifiers: Modifiers { ctrl: true, ..none },
                ..space
            };
            assert_eq!(press(&ctrl), ignored);
            let letter = key(Key::Character("o".into()), Some("o"), none);
            assert_eq!(press(&letter), ignored);
        }
    }

    #[test]
    fn tab_stops_at_it_and_a_ring_shows_it() {
        let mut tree = button(props("OK"));
        let without = ops(&mut tree);
        let id = tree.find::<TestButton>("button").unwrap();
        assert_eq!(tree.advance_focus(tree.root(), false), Some(id.any()));
        let ring = (AREA.inset(-2.0), 2.0, shade(ControlColor::FocusRing));
        assert_eq!(strokes(&ops(&mut tree)).last(), Some(&ring));
        tree.set_focus(None);
        assert_eq!(ops(&mut tree), without);
        assert_eq!(tree.stale_views(), []);
    }
}
