//! A box that is checked or not, with text beside it ([`Checkbox`]).

use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use gfx::{PointF, RRectF, RectF, SizeF};
use taffy::{AvailableSpace, Size};

use super::paragraph::{BrokenLines, room_for_lines};
use super::{ControlColor, ControlTheme, FOCUS_RING_WIDTH, Press, paint_focus_ring};
use crate::element::Component;
use crate::event::{Handled, Key, KeyEvent, Modifiers, NamedKey, PointerEvent};
use crate::text::{LabelStyle, TextLine};
use crate::view::{App, CreateCtx, EventCtx, MeasureCtx, PaintCtx, View};

/// CSS px.
const FONT_SIZE: f32 = 12.5;
/// Each line of the text, and what is over the first and under the last.
const LINE_HEIGHT: f32 = 18.0;
const PADDING: f32 = 3.0;
const BOX_SIZE: f32 = 14.0;
const BOX_RADIUS: f32 = 3.0;
const BOX_BORDER: f32 = 1.5;
/// Before the box: room for its focus ring.
const BOX_LEFT: f32 = FOCUS_RING_WIDTH + 1.0;
/// Before the text.
const TEXT_LEFT: f32 = 25.0;
/// The mark, from the box's top left: down to its lowest point, then up.
const MARK: [(f32, f32); 3] = [(3.0, 7.5), (6.0, 10.5), (11.0, 4.0)];

/// A box that is checked or not, with text beside it (Views' `Checkbox`), over
/// as many lines as it takes, the box beside the first: a click on either, or Space while it has the focus, checks
/// it or no longer. Whether it is checked is its own state, which whoever
/// needs it asks for ([`Checkbox::is_checked`]); as with a [`super::Button`]
/// a click doesn't give it the focus, and Enter is the dialog's.
#[derive(Debug)]
pub struct Checkbox {
    props: CheckboxProps,
    checked: bool,
    press: Press,
    lines: BrokenLines,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckboxProps {
    pub text: String,
    /// Whether it is checked at first. Changed later, it is as the new one
    /// says, whatever it was made.
    pub checked: bool,
}

impl Checkbox {
    pub fn text(&self) -> &str {
        &self.props.text
    }

    pub fn is_checked(&self) -> bool {
        self.checked
    }

    fn toggle<A: App>(&mut self, ctx: &mut EventCtx<'_, A>) {
        self.checked = !self.checked;
        ctx.request_paint();
    }
}

impl<A: App<Theme: ControlTheme>> Component<A> for Checkbox {
    type Props = CheckboxProps;

    fn create(props: &CheckboxProps, _: &mut CreateCtx<'_, A>) -> Self {
        Self {
            props: props.clone(),
            checked: props.checked,
            press: Press::default(),
            lines: BrokenLines::default(),
        }
    }

    fn set_props(&mut self, props: &CheckboxProps, ctx: &mut EventCtx<'_, A>) {
        if self.props.text != props.text {
            self.lines.clear();
            ctx.request_layout();
        }
        if self.props.checked != props.checked {
            self.checked = props.checked;
            ctx.request_paint();
        }
        self.props = props.clone();
    }
}

impl<A: App<Theme: ControlTheme>> View<A> for Checkbox {
    fn measure(
        &mut self,
        ctx: &mut MeasureCtx<'_, A>,
        known: Size<Option<f32>>,
        available: Size<AvailableSpace>,
    ) -> SizeF {
        let width = room_for_lines(known, available) - TEXT_LEFT;
        let style = LabelStyle::new(FONT_SIZE);
        let lines = self.lines.of(ctx.text(), &self.props.text, style, width);
        let widest = lines.iter().map(TextLine::width).fold(0.0, f32::max);
        let height = lines.iter().map(|_| LINE_HEIGHT).sum::<f32>();
        SizeF::new(TEXT_LEFT + widest.ceil(), height + 2.0 * PADDING)
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, A>, list: &mut DisplayItemList) {
        let area = RectF::from_size(ctx.size());
        let focused = ctx.is_focused();
        let (text, theme) = ctx.text_and_theme();
        let top = PADDING + ((LINE_HEIGHT - BOX_SIZE) / 2.0).round();
        let square = RectF::new(BOX_LEFT, top, BOX_SIZE, BOX_SIZE);
        if self.checked {
            list.push(
                PaintOp::DrawRRect {
                    rrect: RRectF::uniform(square, BOX_RADIUS),
                    flags: PaintFlags::fill(theme.control_color(ControlColor::Accent)),
                },
                Some(square),
            );
            let mark = MARK.map(|(x, y)| PointF::new(square.x + x, square.y + y));
            for ends in mark.windows(2) {
                let color = theme.control_color(ControlColor::OnAccent);
                list.push(
                    PaintOp::DrawLine {
                        p0: ends[0],
                        p1: ends[1],
                        flags: PaintFlags::stroke(color, 2.0),
                    },
                    Some(square),
                );
            }
        } else {
            let color = theme.control_color(ControlColor::CheckboxBorder);
            let middle = BOX_BORDER / 2.0;
            list.push(
                PaintOp::DrawRRect {
                    rrect: RRectF::uniform(square.inset(middle), BOX_RADIUS - middle),
                    flags: PaintFlags::stroke(color, BOX_BORDER),
                },
                Some(square),
            );
        }
        let color = theme.control_color(ControlColor::Text);
        let style = LabelStyle::new(FONT_SIZE);
        let width = area.width - TEXT_LEFT;
        let mut top = PADDING;
        list.push_op(PaintOp::Save);
        list.push_op(PaintOp::ClipRect {
            rect: area,
            anti_alias: false,
        });
        for line in self.lines.of(text, &self.props.text, style, width) {
            let middle = ((LINE_HEIGHT - line.height()) / 2.0).round();
            let origin = PointF::new(TEXT_LEFT, top + middle);
            crate::text::paint_glyphs(list, line, origin, color);
            top += LINE_HEIGHT;
        }
        list.push_op(PaintOp::Restore);
        if focused {
            let ring = theme.control_color(ControlColor::FocusRing);
            paint_focus_ring(list, square, BOX_RADIUS, ring);
        }
    }

    fn on_pointer(&mut self, ctx: &mut EventCtx<'_, A>, event: &PointerEvent) -> Handled {
        let (handled, clicked) = self.press.on_pointer(ctx.size(), event);
        if clicked {
            self.toggle(ctx);
        }
        handled
    }

    fn on_key(&mut self, ctx: &mut EventCtx<'_, A>, event: &KeyEvent) -> Handled {
        if event.key != Key::Named(NamedKey::Space)
            || !event.pressed
            || event.modifiers != Modifiers::NONE
        {
            return Handled::No;
        }
        // Held down, it is one press.
        if !event.repeat {
            self.toggle(ctx);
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
        TestApp, clips, column, down, glyph_colors, key, ops, paints, shade, sized, strokes,
        tree_of, up,
    };
    use super::*;
    use crate::event::PointerButton;
    use crate::{Element, ViewId, ViewTree};

    /// Of one with a line of text.
    const HEIGHT: f32 = 24.0;

    fn described(text: &str, checked: bool) -> Element<TestApp> {
        let checkbox = Element::new::<Checkbox>(CheckboxProps {
            text: text.to_owned(),
            checked,
        });
        column(vec![checkbox.name("checkbox").style(sized(90.0, HEIGHT))])
    }

    /// A checkbox 90 × 24 at the tree's top left.
    fn checkbox(checked: bool) -> (ViewTree<TestApp>, ViewId<Checkbox>) {
        let mut tree = tree_of(described("Always", checked));
        tree.layout();
        let id = tree.find("checkbox").unwrap();
        (tree, id)
    }

    fn is_checked(tree: &ViewTree<TestApp>, id: ViewId<Checkbox>) -> bool {
        tree.get(id).unwrap().is_checked()
    }

    const SQUARE: RectF = RectF::new(BOX_LEFT, 5.0, BOX_SIZE, BOX_SIZE);

    #[test]
    fn a_click_on_the_box_or_its_text_checks_it_and_another_no_longer() {
        let (mut tree, id) = checkbox(false);
        for (x, checked) in [(10.0, true), (60.0, false), (60.0, true)] {
            tree.pointer(down(x, 12.0, PointerButton::Primary));
            assert_ne!(is_checked(&tree, id), checked, "not yet: only pressed");
            tree.pointer(up(x, 12.0, PointerButton::Primary));
            assert_eq!(is_checked(&tree, id), checked);
            assert_eq!(paints(&ops(&mut tree)).len(), usize::from(checked));
        }
        tree.pointer(down(10.0, 12.0, PointerButton::Primary));
        tree.pointer(up(10.0, 60.0, PointerButton::Primary));
        assert!(is_checked(&tree, id), "let go of elsewhere");
        assert_eq!(tree.focused(), None);
        assert_eq!(tree.stale_views(), []);
    }

    #[test]
    fn space_checks_it_and_enter_is_left_to_the_dialog() {
        let (mut tree, id) = checkbox(false);
        assert_eq!(tree.advance_focus(tree.root(), false), Some(id.any()));
        let none = Modifiers::NONE;
        let space = key(Key::Named(NamedKey::Space), Some(" "), none);
        assert_eq!(tree.key(&space), Handled::Yes);
        assert!(is_checked(&tree, id));
        let repeat = KeyEvent {
            repeat: true,
            ..space.clone()
        };
        assert_eq!(tree.key(&repeat), Handled::Yes);
        let up = KeyEvent {
            pressed: false,
            ..space.clone()
        };
        let shift = KeyEvent {
            modifiers: Modifiers {
                shift: true,
                ..none
            },
            ..space.clone()
        };
        let enter = key(Key::Named(NamedKey::Enter), Some("\r"), none);
        for ignored in [up, shift, enter] {
            assert_eq!(tree.key(&ignored), Handled::No);
        }
        assert!(is_checked(&tree, id));
        assert_eq!(tree.key(&space), Handled::Yes);
        assert!(!is_checked(&tree, id));
    }

    #[test]
    fn it_has_an_edge_or_is_filled_with_a_mark() {
        let (mut tree, _) = checkbox(false);
        let unchecked = ops(&mut tree);
        let edge = (
            SQUARE.inset(BOX_BORDER / 2.0),
            BOX_BORDER,
            shade(ControlColor::CheckboxBorder),
        );
        assert_eq!(strokes(&unchecked), [edge]);
        assert_eq!(paints(&unchecked), []);
        assert_eq!(glyph_colors(&unchecked), [shade(ControlColor::Text)]);

        let (mut tree, _) = checkbox(true);
        let checked = ops(&mut tree);
        assert_eq!(strokes(&checked), []);
        assert_eq!(paints(&checked), [(SQUARE, shade(ControlColor::Accent))]);
        let mark: Vec<_> = checked
            .iter()
            .filter_map(|op| match op {
                PaintOp::DrawLine { p0, p1, flags } => Some((*p0, *p1, flags.color)),
                _ => None,
            })
            .collect();
        let color = shade(ControlColor::OnAccent);
        let [a, b, c] = MARK.map(|(x, y)| PointF::new(SQUARE.x + x, SQUARE.y + y));
        assert_eq!(mark, [(a, b, color), (b, c, color)]);
        assert!([a, b, c].iter().all(|&p| SQUARE.inset(1.0).contains(p)));
        assert_eq!(clips(&checked), [RectF::new(0.0, 0.0, 90.0, HEIGHT)]);
    }

    #[test]
    fn a_ring_around_the_box_shows_that_it_has_the_focus() {
        let (mut tree, id) = checkbox(true);
        let without = ops(&mut tree);
        tree.set_focus(Some(id.any()));
        let ring = (SQUARE.inset(-2.0), 2.0, shade(ControlColor::FocusRing));
        assert_eq!(strokes(&ops(&mut tree)), [ring]);
        assert_eq!(ring.0.x - 1.0, 0.0, "all of it within the checkbox");
        tree.set_focus(None);
        assert_eq!(ops(&mut tree), without);
        assert_eq!(tree.stale_views(), []);
    }

    #[test]
    fn only_another_state_in_its_props_takes_the_place_of_the_users() {
        let (mut tree, id) = checkbox(false);
        let space = key(Key::Named(NamedKey::Space), Some(" "), Modifiers::NONE);
        tree.set_focus(Some(id.any()));
        tree.key(&space);
        ops(&mut tree);
        tree.describe(described("Always allow", false));
        assert!(is_checked(&tree, id), "another text leaves it");
        assert!(tree.paint().is_some());
        tree.describe(described("Always allow", true));
        tree.describe(described("Always allow", false));
        assert!(!is_checked(&tree, id));
        assert!(tree.paint().is_some());
        assert_eq!(tree.stale_views(), []);
    }

    #[test]
    fn another_text_is_drawn_in_the_same_room() {
        let (mut tree, _) = checkbox(false);
        ops(&mut tree);
        tree.describe(described("Never", false));
        let line = tree.text().label("Never", FONT_SIZE);
        let origin = PointF::new(TEXT_LEFT, 3.0 + ((18.0 - line.height()) / 2.0).round());
        let mut wanted = DisplayItemList::default();
        crate::text::paint_glyphs(&mut wanted, &line, origin, shade(ControlColor::Text));
        let drawn = ops(&mut tree);
        assert!(drawn.contains(&wanted.ops()[0]), "{drawn:?}");
    }

    #[test]
    fn it_is_as_wide_as_its_text() {
        let own_size = taffy::Style {
            align_self: Some(taffy::AlignItems::START),
            ..taffy::Style::default()
        };
        let of = |text: &str| {
            let checkbox = Element::new::<Checkbox>(CheckboxProps {
                text: text.to_owned(),
                checked: false,
            });
            column(vec![checkbox.name("checkbox").style(own_size.clone())])
        };
        let mut tree = tree_of(of("Always"));
        tree.layout();
        for text in ["Always", "Never"] {
            tree.describe(of(text));
            tree.layout();
            let id = tree.find::<Checkbox>("checkbox").unwrap();
            let width = TEXT_LEFT + tree.text().label(text, FONT_SIZE).width().ceil();
            assert_eq!(tree.bounds(id), Some(RectF::new(0.0, 0.0, width, HEIGHT)));
        }
    }

    #[test]
    fn a_text_too_long_for_a_line_goes_on_under_it() {
        let text = "Always allow this site to";
        let of = |text: &str, width: f32| {
            let checkbox = Element::new::<Checkbox>(CheckboxProps {
                text: text.to_owned(),
                checked: false,
            });
            let style = taffy::Style {
                flex_shrink: 0.0,
                align_self: Some(taffy::AlignItems::START),
                max_size: Size {
                    width: taffy::prelude::length(width),
                    height: taffy::prelude::auto(),
                },
                ..taffy::Style::default()
            };
            column(vec![checkbox.name("checkbox").style(style)])
        };
        let mut tree = tree_of(of("Always", 100.0));
        let one_line = ops(&mut tree);
        let glyphs = |ops: &[PaintOp]| -> Vec<PaintOp> {
            let is_glyphs = |op: &&PaintOp| matches!(op, PaintOp::DrawGlyphs { .. });
            ops.iter().filter(is_glyphs).cloned().collect()
        };
        for (width, lines) in [
            (100.0, &["Always allow", "this site to"][..]),
            (80.0, &["Always", "allow this", "site to"]),
        ] {
            tree.describe(of(text, width));
            tree.layout();
            let id = tree.find::<Checkbox>("checkbox").unwrap();
            let bounds = tree.bounds(id).unwrap();
            let height = 18.0 * lines.len() as f32 + 6.0;
            assert_eq!(bounds.height, height, "{width} wide");
            assert!(bounds.width <= width, "{bounds:?} in {width}");
            let drawn = ops(&mut tree);
            assert_eq!(strokes(&drawn), strokes(&one_line), "the box stays");
            let mut wanted = DisplayItemList::default();
            let mut top = 3.0;
            for line in lines {
                let line = tree.text().label(line, FONT_SIZE);
                let middle = ((18.0 - line.height()) / 2.0).round();
                let origin = PointF::new(TEXT_LEFT, top + middle);
                let color = shade(ControlColor::Text);
                crate::text::paint_glyphs(&mut wanted, &line, origin, color);
                top += 18.0;
            }
            assert_eq!(glyphs(&drawn), glyphs(wanted.ops()), "{width} wide");
            // A click on any of its lines is one on it.
            let y = bounds.height - 6.0;
            tree.pointer(down(40.0, y, PointerButton::Primary));
            tree.pointer(up(40.0, y, PointerButton::Primary));
            assert!(is_checked(&tree, id));
            tree.pointer(down(40.0, y, PointerButton::Primary));
            tree.pointer(up(40.0, y, PointerButton::Primary));
            assert_eq!(tree.stale_views(), []);
        }
    }
}
