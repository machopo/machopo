//! The small views any app's UI is made of, whatever it is about: a
//! [`Title`], a [`Paragraph`], a [`CloseButton`], a [`Separator`], a
//! [`Button`], a [`Checkbox`], a [`TextField`] (as Chromium's
//! `//ui/views/controls`).
//! They don't know the app: what they send is in their props, and their
//! colors are what its theme says they are ([`ControlTheme`]).

use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use gfx::{Color, PointF, RRectF, RectF, SizeF};

use crate::element::Component;
use crate::event::{Handled, PointerButton, PointerEvent};
use crate::text::LabelStyle;
use crate::view::{App, CreateCtx, EventCtx, PaintCtx, View};

mod button;
mod checkbox;
mod paragraph;
mod text_field;

pub use button::{Button, ButtonProps};
pub use checkbox::{Checkbox, CheckboxProps};
pub use paragraph::{Paragraph, ParagraphProps};
pub use text_field::{TextField, TextFieldProps};

/// What a control paints that has a color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ControlColor {
    /// Text: a [`Title`]'s, a [`Paragraph`]'s, a [`Button`]'s, a
    /// [`Checkbox`]'s, what is in a [`TextField`].
    Text,
    /// A [`Separator`]'s line.
    Separator,
    /// The `×` of a [`CloseButton`].
    Icon,
    /// What is behind an icon while the pointer is over it.
    IconHover,
    /// What is behind a [`Button`]'s text while the pointer is over it.
    ButtonHover,
    /// The edge of a [`Button`] and of a [`TextField`].
    Border,
    /// The edge of a [`Checkbox`] not checked, which shows alone that it is
    /// there.
    CheckboxBorder,
    /// What is behind a prominent [`Button`]'s text and a [`Checkbox`]'s
    /// mark.
    Accent,
    /// That text, and that mark.
    OnAccent,
    /// What is behind the text of a [`TextField`].
    Field,
    /// Behind the text selected in it.
    Selection,
    /// Around the control that has the focus.
    FocusRing,
}

/// A theme that says what color the controls are (Chromium's
/// `ui::ColorProvider`, which controls ask by `ColorId`). Asked as they
/// paint rather than given in their props: with another theme the tree only
/// paints again, and nothing is described again.
pub trait ControlTheme {
    fn control_color(&self, color: ControlColor) -> Color;
}

/// A press of the primary button on a control, until it is let go of.
#[derive(Debug, Default)]
struct Press {
    down: bool,
}

impl Press {
    /// Whether `event`, on a control `size` large, is of a press on it, and
    /// whether it is the click: let go of elsewhere, it isn't one.
    fn on_pointer(&mut self, size: SizeF, event: &PointerEvent) -> (Handled, bool) {
        match *event {
            PointerEvent::Down {
                button: PointerButton::Primary,
                ..
            } => {
                self.down = true;
                (Handled::Yes, false)
            }
            PointerEvent::Up {
                button: PointerButton::Primary,
                position,
                ..
            } if self.down => {
                self.down = false;
                (Handled::Yes, RectF::from_size(size).contains(position))
            }
            _ => (Handled::No, false),
        }
    }
}

/// How thick the ring around the control that has the focus is, CSS px.
const FOCUS_RING_WIDTH: f32 = 2.0;

/// The ring around the control at `rect`, its corners of `radius`, while it
/// has the focus: outside it, a pixel apart.
fn paint_focus_ring(list: &mut DisplayItemList, rect: RectF, radius: f32, color: Color) {
    let gap = 1.0;
    let middle = gap + FOCUS_RING_WIDTH / 2.0;
    list.push(
        PaintOp::DrawRRect {
            rrect: RRectF::uniform(rect.inset(-middle), radius + middle),
            flags: PaintFlags::stroke(color, FOCUS_RING_WIDTH),
        },
        Some(rect.inset(-(gap + FOCUS_RING_WIDTH))),
    );
}

/// A [`Title`]'s font size, CSS px.
const TITLE_FONT_SIZE: f32 = 13.5;

/// A line of bold text at the top of a card, in the middle of its height
/// and cut off where it is too long. It isn't hit.
#[derive(Debug)]
pub struct Title {
    text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleProps {
    pub text: String,
}

impl<A: App<Theme: ControlTheme>> Component<A> for Title {
    type Props = TitleProps;

    fn create(props: &TitleProps, _: &mut CreateCtx<'_, A>) -> Self {
        Self {
            text: props.text.clone(),
        }
    }

    fn set_props(&mut self, props: &TitleProps, ctx: &mut EventCtx<'_, A>) {
        if self.text != props.text {
            self.text.clone_from(&props.text);
            ctx.request_paint();
        }
    }
}

impl<A: App<Theme: ControlTheme>> View<A> for Title {
    fn hit_test(&self, _: PointF) -> bool {
        false
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, A>, list: &mut DisplayItemList) {
        let area = RectF::from_size(ctx.size());
        let (text, theme) = ctx.text_and_theme();
        let layout = text.label_styled(&self.text, LabelStyle::new(TITLE_FONT_SIZE).bold(true));
        let top = area.y + ((area.height - layout.height()) / 2.0).round();
        list.push_op(PaintOp::Save);
        list.push_op(PaintOp::ClipRect {
            rect: area,
            anti_alias: false,
        });
        crate::text::paint_glyphs(
            list,
            &layout,
            PointF::new(area.x, top),
            theme.control_color(ControlColor::Text),
        );
        list.push_op(PaintOp::Restore);
    }
}

/// How far the strokes of a [`CloseButton`]'s `×` reach from its middle,
/// each way, CSS px.
const CLOSE_GLYPH_REACH: f32 = 4.0;

/// A small round button with a `×` that sends a message when it is clicked.
#[derive(Debug)]
pub struct CloseButton<M> {
    on_press: M,
    hovered: bool,
    press: Press,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseButtonProps<M> {
    /// What a click sends.
    pub on_press: M,
}

impl<A> Component<A> for CloseButton<A::Message>
where
    A: App<Theme: ControlTheme, Message: Clone + PartialEq>,
{
    type Props = CloseButtonProps<A::Message>;

    fn create(props: &Self::Props, _: &mut CreateCtx<'_, A>) -> Self {
        Self {
            on_press: props.on_press.clone(),
            hovered: false,
            press: Press::default(),
        }
    }

    fn set_props(&mut self, props: &Self::Props, _: &mut EventCtx<'_, A>) {
        self.on_press = props.on_press.clone();
    }
}

impl<A> View<A> for CloseButton<A::Message>
where
    A: App<Theme: ControlTheme, Message: Clone + PartialEq>,
{
    fn paint(&mut self, ctx: &mut PaintCtx<'_, A>, list: &mut DisplayItemList) {
        let rect = RectF::from_size(ctx.size());
        let theme = ctx.theme();
        if self.hovered {
            list.push(
                PaintOp::DrawRRect {
                    rrect: RRectF::uniform(rect, rect.width / 2.0),
                    flags: PaintFlags::fill(theme.control_color(ControlColor::IconHover)),
                },
                Some(rect),
            );
        }
        let cx = rect.width / 2.0;
        let cy = rect.height / 2.0;
        let d = CLOSE_GLYPH_REACH;
        let color = theme.control_color(ControlColor::Icon);
        for (from, to) in [((-d, -d), (d, d)), ((-d, d), (d, -d))] {
            list.push_op(PaintOp::DrawLine {
                p0: PointF::new(cx + from.0, cy + from.1),
                p1: PointF::new(cx + to.0, cy + to.1),
                flags: PaintFlags::stroke(color, 1.5),
            });
        }
    }

    fn on_pointer(&mut self, ctx: &mut EventCtx<'_, A>, event: &PointerEvent) -> Handled {
        let (handled, clicked) = self.press.on_pointer(ctx.size(), event);
        if clicked {
            ctx.submit(self.on_press.clone());
        }
        handled
    }

    fn on_hover(&mut self, ctx: &mut EventCtx<'_, A>, hovered: bool) {
        if self.hovered != hovered {
            self.hovered = hovered;
            ctx.request_paint();
        }
    }
}

/// A line between two parts of a card: it fills itself, so its style says
/// how thick and how long it is. It isn't hit.
#[derive(Debug)]
pub struct Separator;

impl<A: App<Theme: ControlTheme>> Component<A> for Separator {
    type Props = ();

    fn create(_: &(), _: &mut CreateCtx<'_, A>) -> Self {
        Self
    }

    fn set_props(&mut self, _: &(), _: &mut EventCtx<'_, A>) {}
}

impl<A: App<Theme: ControlTheme>> View<A> for Separator {
    fn hit_test(&self, _: PointF) -> bool {
        false
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, A>, list: &mut DisplayItemList) {
        let rect = RectF::from_size(ctx.size());
        let color = ctx.theme().control_color(ControlColor::Separator);
        list.push(
            PaintOp::DrawRect {
                rect,
                flags: PaintFlags::fill(color),
            },
            Some(rect),
        );
    }
}

#[cfg(test)]
mod tests {
    use compositor_paint::PaintStyle;
    use taffy::prelude::{auto, length};
    use taffy::{FlexDirection, Size, Style};

    use super::*;
    use crate::{Element, Key, KeyEvent, Modifiers, TextContexts, ViewTree};

    pub(super) struct TestApp;

    impl App for TestApp {
        type Message = &'static str;
        type Theme = Shades;
    }

    /// Every control color another shade: `base` red, and green for which.
    pub(super) struct Shades {
        base: u8,
    }

    impl ControlTheme for Shades {
        fn control_color(&self, color: ControlColor) -> Color {
            let which = match color {
                ControlColor::Text => 1,
                ControlColor::Separator => 2,
                ControlColor::Icon => 3,
                ControlColor::IconHover => 4,
                ControlColor::ButtonHover => 5,
                ControlColor::Border => 6,
                ControlColor::CheckboxBorder => 7,
                ControlColor::Accent => 8,
                ControlColor::OnAccent => 9,
                ControlColor::Field => 10,
                ControlColor::Selection => 11,
                ControlColor::FocusRing => 12,
            };
            Color::rgb(self.base, which, 0)
        }
    }

    pub(super) fn sized(width: f32, height: f32) -> Style {
        Style {
            flex_shrink: 0.0,
            size: Size {
                width: length(width),
                height: length(height),
            },
            ..Style::default()
        }
    }

    /// A title 100 × 24, a close button 20 × 20 at (0, 24) and a separator
    /// 100 × 1 at (0, 44), one under the other.
    fn card(title: &str, on_press: &'static str) -> Element<TestApp> {
        Element::container()
            .style(Style {
                flex_direction: FlexDirection::Column,
                size: Size {
                    width: length(100.0),
                    height: auto(),
                },
                ..Style::default()
            })
            .child(
                Element::new::<Title>(TitleProps {
                    text: title.to_owned(),
                })
                .name("title")
                .style(sized(100.0, 24.0)),
            )
            .child(
                Element::new::<CloseButton<&'static str>>(CloseButtonProps { on_press })
                    .name("close")
                    .style(sized(20.0, 20.0)),
            )
            .child(
                Element::new::<Separator>(())
                    .name("separator")
                    .style(sized(100.0, 1.0)),
            )
    }

    fn tree() -> ViewTree<TestApp> {
        let mut tree = ViewTree::new(Shades { base: 10 }, TextContexts::new(true));
        tree.set_size(SizeF::new(100.0, 100.0));
        tree.describe(card("Pop-ups", "closed"));
        tree
    }

    pub(super) fn ops(tree: &mut ViewTree<TestApp>) -> Vec<PaintOp> {
        let frame = tree.paint().expect("something changed");
        frame.layers[0].display_list.ops().to_vec()
    }

    pub(super) fn down(x: f32, y: f32, button: PointerButton) -> PointerEvent {
        PointerEvent::Down {
            position: PointF::new(x, y),
            button,
            click_count: 1,
            modifiers: Modifiers::NONE,
        }
    }

    pub(super) fn up(x: f32, y: f32, button: PointerButton) -> PointerEvent {
        PointerEvent::Up {
            position: PointF::new(x, y),
            button,
            click_count: 1,
            modifiers: Modifiers::NONE,
        }
    }

    pub(super) fn move_to(x: f32, y: f32) -> PointerEvent {
        PointerEvent::Move {
            position: PointF::new(x, y),
            modifiers: Modifiers::NONE,
        }
    }

    /// The color of [`tree_of`]'s theme.
    pub(super) fn shade(color: ControlColor) -> Color {
        Shades { base: 10 }.control_color(color)
    }

    /// `children` one under the other, 100 wide.
    pub(super) fn column(children: Vec<Element<TestApp>>) -> Element<TestApp> {
        Element::container()
            .style(Style {
                flex_direction: FlexDirection::Column,
                align_items: taffy::AlignItems::STRETCH,
                size: Size {
                    width: length(100.0),
                    height: auto(),
                },
                ..Style::default()
            })
            .children(children)
    }

    pub(super) fn tree_of(described: Element<TestApp>) -> ViewTree<TestApp> {
        let mut tree = ViewTree::new(Shades { base: 10 }, TextContexts::new(true));
        tree.set_size(SizeF::new(100.0, 100.0));
        tree.describe(described);
        tree
    }

    pub(super) fn key(key: Key, text: Option<&str>, modifiers: Modifiers) -> KeyEvent {
        KeyEvent {
            key,
            text: text.map(str::to_owned),
            modifiers,
            pressed: true,
            repeat: false,
        }
    }

    /// The rounded rectangles filled, in order.
    pub(super) fn paints(ops: &[PaintOp]) -> Vec<(RectF, Color)> {
        ops.iter()
            .filter_map(|op| match op {
                PaintOp::DrawRRect { rrect, flags } if flags.style == PaintStyle::Fill => {
                    Some((rrect.rect, flags.color))
                }
                _ => None,
            })
            .collect()
    }

    /// The rounded rectangles stroked, and how thick, in order.
    pub(super) fn strokes(ops: &[PaintOp]) -> Vec<(RectF, f32, Color)> {
        ops.iter()
            .filter_map(|op| match op {
                PaintOp::DrawRRect { rrect, flags } => match flags.style {
                    PaintStyle::Stroke { width } => Some((rrect.rect, width, flags.color)),
                    PaintStyle::Fill => None,
                },
                _ => None,
            })
            .collect()
    }

    /// The rectangles filled, in order.
    pub(super) fn fills(ops: &[PaintOp]) -> Vec<(RectF, Color)> {
        ops.iter()
            .filter_map(|op| match op {
                PaintOp::DrawRect { rect, flags } => Some((*rect, flags.color)),
                _ => None,
            })
            .collect()
    }

    pub(super) fn clips(ops: &[PaintOp]) -> Vec<RectF> {
        ops.iter()
            .filter_map(|op| match op {
                PaintOp::ClipRect { rect, .. } => Some(*rect),
                _ => None,
            })
            .collect()
    }

    pub(super) fn glyph_colors(ops: &[PaintOp]) -> Vec<Color> {
        colors(ops, glyphs)
    }

    /// The colors of the ops of `which` kind, in order.
    fn colors(ops: &[PaintOp], which: fn(&PaintOp) -> Option<&PaintFlags>) -> Vec<Color> {
        ops.iter().filter_map(which).map(|f| f.color).collect()
    }

    fn glyphs(op: &PaintOp) -> Option<&PaintFlags> {
        match op {
            PaintOp::DrawGlyphs { flags, .. } => Some(flags),
            _ => None,
        }
    }

    fn rects(op: &PaintOp) -> Option<&PaintFlags> {
        match op {
            PaintOp::DrawRect { flags, .. } => Some(flags),
            _ => None,
        }
    }

    fn rrects(op: &PaintOp) -> Option<&PaintFlags> {
        match op {
            PaintOp::DrawRRect { flags, .. } => Some(flags),
            _ => None,
        }
    }

    fn lines(op: &PaintOp) -> Option<&PaintFlags> {
        match op {
            PaintOp::DrawLine { flags, .. } => Some(flags),
            _ => None,
        }
    }

    #[test]
    fn each_control_has_its_own_color_of_the_theme_and_another_theme_needs_no_description() {
        let mut tree = tree();
        tree.layout();
        for base in [10, 20] {
            // The pointer over the close button, for what is behind it.
            tree.pointer(move_to(10.0, 34.0));
            let ops = ops(&mut tree);
            assert_eq!(colors(&ops, glyphs), [Color::rgb(base, 1, 0)]);
            assert_eq!(colors(&ops, rects), [Color::rgb(base, 2, 0)]);
            assert_eq!(colors(&ops, lines), [Color::rgb(base, 3, 0); 2]);
            assert_eq!(colors(&ops, rrects), [Color::rgb(base, 4, 0)]);
            tree.set_theme(Shades { base: 20 });
        }
    }

    #[test]
    fn a_title_is_bold_in_the_middle_of_its_height_and_cut_off_at_its_width() {
        let mut tree = tree();
        let line = tree
            .text()
            .label_styled("Pop-ups", LabelStyle::new(TITLE_FONT_SIZE).bold(true));
        let mut expected = DisplayItemList::default();
        let top = ((24.0 - line.height()) / 2.0).round();
        assert!(top > 0.0, "the test's title is taller than its text");
        crate::text::paint_glyphs(
            &mut expected,
            &line,
            PointF::new(0.0, top),
            Color::rgb(10, 1, 0),
        );
        let ops = ops(&mut tree);
        let at = ops.iter().position(|op| glyphs(op).is_some()).unwrap();
        assert_eq!(ops[at], expected.ops()[0]);
        assert_eq!(
            ops[at - 1],
            PaintOp::ClipRect {
                rect: RectF::new(0.0, 0.0, 100.0, 24.0),
                anti_alias: false,
            }
        );
        // The same letters not bold are another op.
        let plain = tree.text().label("Pop-ups", TITLE_FONT_SIZE);
        let mut not_bold = DisplayItemList::default();
        crate::text::paint_glyphs(
            &mut not_bold,
            &plain,
            PointF::new(0.0, top),
            Color::rgb(10, 1, 0),
        );
        assert_ne!(expected.ops(), not_bold.ops());
    }

    #[test]
    fn a_title_paints_again_only_for_another_text() {
        let mut tree = tree();
        let before = ops(&mut tree);
        tree.describe(card("Pop-ups", "closed"));
        assert!(tree.paint().is_none());
        tree.describe(card("Cookies", "closed"));
        let after = ops(&mut tree);
        assert_ne!(before, after);
        assert_eq!(tree.stale_views(), []);
    }

    #[test]
    fn a_click_on_the_close_button_sends_what_its_props_say_now() {
        let mut tree = tree();
        tree.layout();
        tree.pointer(down(10.0, 34.0, PointerButton::Primary));
        assert_eq!(
            tree.take_messages(),
            Vec::<&str>::new(),
            "not yet: only pressed"
        );
        tree.pointer(up(10.0, 34.0, PointerButton::Primary));
        assert_eq!(tree.take_messages(), ["closed"]);

        tree.describe(card("Pop-ups", "closed another"));
        tree.pointer(down(10.0, 34.0, PointerButton::Primary));
        tree.pointer(up(10.0, 34.0, PointerButton::Primary));
        assert_eq!(tree.take_messages(), ["closed another"]);
    }

    #[test]
    fn the_close_button_isnt_clicked_by_another_button_or_a_release_elsewhere() {
        let mut tree = tree();
        tree.layout();
        tree.pointer(down(10.0, 34.0, PointerButton::Middle));
        tree.pointer(up(10.0, 34.0, PointerButton::Middle));
        assert_eq!(tree.take_messages(), Vec::<&str>::new());

        // Pressed on it, let go of beside it; and that press is over: the
        // next release over it, of a press elsewhere, isn't a click.
        tree.pointer(down(10.0, 34.0, PointerButton::Primary));
        tree.pointer(up(50.0, 34.0, PointerButton::Primary));
        tree.pointer(down(50.0, 34.0, PointerButton::Primary));
        tree.pointer(up(10.0, 34.0, PointerButton::Primary));
        assert_eq!(tree.take_messages(), Vec::<&str>::new());
    }

    #[test]
    fn the_close_button_shows_that_the_pointer_is_over_it() {
        let mut tree = tree();
        assert_eq!(colors(&ops(&mut tree), rrects), []);
        tree.pointer(move_to(10.0, 34.0));
        assert_eq!(colors(&ops(&mut tree), rrects), [Color::rgb(10, 4, 0)]);
        tree.pointer(move_to(50.0, 34.0));
        assert_eq!(colors(&ops(&mut tree), rrects), []);
        assert_eq!(tree.stale_views(), []);
    }

    #[test]
    fn only_the_close_button_is_hit() {
        let mut tree = tree();
        tree.layout();
        let close = tree.find::<CloseButton<&'static str>>("close").unwrap();
        let hit =
            |tree: &ViewTree<TestApp>, y| tree.hit_test(PointF::new(10.0, y)).map(|(id, _)| id);
        assert_eq!(hit(&tree, 34.0), Some(close.any()));
        for (name, y) in [("title", 12.0), ("separator", 44.5)] {
            assert_eq!(hit(&tree, y), None, "{name}");
        }
    }

    #[test]
    fn a_separator_fills_itself() {
        let mut tree = tree();
        let ops = ops(&mut tree);
        let rect = ops.iter().find_map(|op| match op {
            PaintOp::DrawRect { rect, .. } => Some(*rect),
            _ => None,
        });
        assert_eq!(rect, Some(RectF::new(0.0, 0.0, 100.0, 1.0)));
    }
}
