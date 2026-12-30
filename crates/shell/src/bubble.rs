//! What the icons at the end of the address field, and the bubble each opens,
//! have in common (Chromium's `PageActionIconView` and
//! `LocationBarBubbleDelegateView`): [`crate::popup_bubble`],
//! [`crate::storage_access_bubble`] and [`crate::external_protocol_bubble`]
//! say what is in them.
//!
//! An icon's button is a child of [`crate::omnibox::Omnibox`]. A bubble is an
//! out-of-flow subtree of `Chrome`'s root painted to a layer of its own,
//! which `BrowserView` puts above the page and the floating sidebar.

use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use gfx::{PointF, RRectF, RectF, SizeF};
use ui::taffy::prelude::{auto, length};
use ui::taffy::{
    AlignItems, AvailableSpace, FlexDirection, Overflow, Point, Position, Rect, Size, Style,
};
use ui::{
    CloseButton, CloseButtonProps, Component, ControlColor, CreateCtx, Cursor, Element, EventCtx,
    Handled, LayerAway, LayerTransition, MeasureCtx, PaintCtx, Paragraph, ParagraphProps,
    PointerButton, PointerEvent, ScrollView, View,
};

use crate::card::{SHADOW_MARGIN, card_rect, paint_card};
use crate::chrome::{BrowserUi, UiMessage};
use crate::theme::{BrowserTheme, ColorToken, SizeToken, motion};

/// Visible card width, CSS px.
pub const CARD_WIDTH: f32 = 320.0;

/// Maximum visible card height, CSS px; what doesn't fit scrolls inside the
/// bubble.
const CARD_MAX_HEIGHT: f32 = 320.0;

const CARD_PADDING: f32 = 12.0;
/// At least: a title may take two lines.
const HEADER_HEIGHT: f32 = 24.0;
const TITLE_FONT_SIZE: f32 = 13.5;
/// Between the title and the close button.
const TITLE_GAP: f32 = 8.0;
const CLOSE_SIZE: f32 = 20.0;
const SECTION_GAP: f32 = 8.0;
const ANCHOR_GAP: f32 = 4.0;
const WINDOW_MARGIN: f32 = 8.0;
const MIN_CARD_HEIGHT: f32 = 80.0;

/// How much a card's list shrinks where there isn't room for all of it, beside
/// the 1 of [`words_of_a_site`]: nearly all that has to be.
pub const LIST_SHRINK: f32 = 10_000.0;

/// What an icon at the end of the address field shows, and what a press on
/// it asks for.
pub trait Indicator: Copy + PartialEq + 'static {
    const ON_PRESS: UiMessage;

    /// Paints it in its button, `size` large.
    fn paint(self, size: SizeF, theme: &BrowserTheme, list: &mut DisplayItemList);
}

/// Props for [`IndicatorButton`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndicatorButtonProps<I> {
    pub indicator: I,
    /// Its bubble is open.
    pub active: bool,
}

/// The `24x24` button of an [`Indicator`].
pub struct IndicatorButton<I> {
    props: IndicatorButtonProps<I>,
    hovered: bool,
}

impl<I: Indicator> Component<BrowserUi> for IndicatorButton<I> {
    type Props = IndicatorButtonProps<I>;

    fn create(props: &Self::Props, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            props: *props,
            hovered: false,
        }
    }

    fn set_props(&mut self, props: &Self::Props, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.props != *props {
            self.props = *props;
            ctx.request_paint();
        }
    }
}

impl<I: Indicator> View<BrowserUi> for IndicatorButton<I> {
    fn measure(
        &mut self,
        ctx: &mut MeasureCtx<'_, BrowserUi>,
        _: Size<Option<f32>>,
        _: Size<AvailableSpace>,
    ) -> SizeF {
        let size = ctx.theme().size(SizeToken::OmniboxActionButton);
        SizeF::new(size, size)
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        let size = ctx.size();
        let rect = RectF::from_size(size);
        let theme = ctx.theme();
        if self.hovered || self.props.active {
            list.push(
                PaintOp::DrawRRect {
                    rrect: RRectF::uniform(rect, rect.width / 2.0),
                    flags: PaintFlags::fill(theme.color(ColorToken::ButtonHover)),
                },
                Some(rect),
            );
        }
        self.props.indicator.paint(size, theme, list);
    }

    fn on_pointer(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, event: &PointerEvent) -> Handled {
        match *event {
            PointerEvent::Down {
                button: PointerButton::Primary,
                ..
            } => {
                ctx.submit(I::ON_PRESS);
                Handled::Yes
            }
            PointerEvent::Up {
                button: PointerButton::Primary,
                ..
            } => Handled::Yes,
            _ => Handled::No,
        }
    }

    fn on_hover(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, hovered: bool) {
        if self.hovered != hovered {
            self.hovered = hovered;
            ctx.request_paint();
        }
    }

    fn cursor(&self, _: PointF) -> Cursor {
        Cursor::Default
    }
}

/// Where an open bubble's card is, in window CSS px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardPlace {
    /// Its top left corner.
    pub origin: PointF,
    /// As high as it may be: down to a little above the window's bottom.
    pub max_height: f32,
    /// Where it grows out of: the middle of its icon's lower edge.
    pub grows_from: PointF,
}

impl CardPlace {
    /// Places the visible card below `anchor` (the omnibox indicator button),
    /// right-aligned when space allows and clamped inside `window` so narrow
    /// sidebars let the card extend cleanly across the web view.
    pub fn below(anchor: RectF, window: SizeF) -> Self {
        let max_x = (window.width - WINDOW_MARGIN - CARD_WIDTH).max(WINDOW_MARGIN);
        let x = (anchor.right() - CARD_WIDTH).clamp(WINDOW_MARGIN, max_x);
        let max_y = (window.height - WINDOW_MARGIN - MIN_CARD_HEIGHT).max(WINDOW_MARGIN);
        let y = (anchor.bottom() + ANCHOR_GAP).clamp(WINDOW_MARGIN, max_y);
        let room = (window.height - y - WINDOW_MARGIN).max(MIN_CARD_HEIGHT);
        Self {
            origin: PointF::new(x, y),
            max_height: CARD_MAX_HEIGHT.min(room),
            grows_from: PointF::new(anchor.x + anchor.width / 2.0, anchor.bottom()),
        }
    }
}

/// What a card says, over as many lines as it takes. A site's name in it may be
/// long, and in some languages what matters comes after it: cut off, nobody
/// could tell what they allow from what they block.
pub fn text(text: String, font_size: f32, color: ControlColor) -> Element<BrowserUi> {
    paragraph(ParagraphProps {
        text,
        font_size,
        bold: false,
        color,
    })
}

/// [`text`] that stands out.
pub fn bold_text(text: String, font_size: f32) -> Element<BrowserUi> {
    paragraph(ParagraphProps {
        text,
        font_size,
        bold: true,
        color: ControlColor::Text,
    })
}

fn paragraph(props: ParagraphProps) -> Element<BrowserUi> {
    Element::new::<Paragraph>(props).style(Style {
        flex_shrink: 0.0,
        ..Style::default()
    })
}

/// What takes the rest of its row, however long what it says is.
pub fn rest_of_row() -> Style {
    Style {
        flex_grow: 1.0,
        flex_shrink: 1.0,
        flex_basis: length(0.0),
        min_size: Size {
            width: length(0.0),
            height: length(0.0),
        },
        ..Style::default()
    }
}

/// A section named `name` of what a site's name is in, `gap` between its rows,
/// for the card to have room for the longest: it scrolls once the card's list
/// ([`LIST_SHRINK`]) is as small as it gets.
pub fn words_of_a_site(name: &'static str, gap: f32) -> Element<BrowserUi> {
    Element::new::<ScrollView>(()).name(name).style(Style {
        flex_direction: FlexDirection::Column,
        flex_shrink: 1.0,
        min_size: Size {
            width: length(0.0),
            height: length(0.0),
        },
        overflow: Point {
            x: Overflow::Visible,
            y: Overflow::Scroll,
        },
        gap: Size {
            width: length(0.0),
            height: length(gap),
        },
        ..Style::default()
    })
}

/// What a bubble has on its card, for its sections to be put in: a row with
/// its `title`, and a button named `close_name` that sends `on_close`.
pub fn content(title: String, close_name: &'static str, on_close: UiMessage) -> Element<BrowserUi> {
    let title = bold_text(title, TITLE_FONT_SIZE).style(rest_of_row());
    let close = Element::new::<CloseButton<UiMessage>>(CloseButtonProps { on_press: on_close })
        .name(close_name)
        .style(Style {
            flex_shrink: 0.0,
            size: Size {
                width: length(CLOSE_SIZE),
                height: length(CLOSE_SIZE),
            },
            ..Style::default()
        });
    let header = Element::container()
        .style(Style {
            flex_direction: FlexDirection::Row,
            flex_shrink: 0.0,
            align_items: AlignItems::CENTER,
            gap: Size {
                width: length(TITLE_GAP),
                height: length(0.0),
            },
            min_size: Size {
                width: length(0.0),
                height: length(HEADER_HEIGHT),
            },
            ..Style::default()
        })
        .child(title)
        .child(close);
    Element::container()
        .style(Style {
            flex_direction: FlexDirection::Column,
            flex_grow: 1.0,
            flex_shrink: 1.0,
            min_size: Size {
                width: length(0.0),
                height: length(0.0),
            },
            padding: Rect {
                left: length(CARD_PADDING),
                right: length(CARD_PADDING),
                top: length(CARD_PADDING),
                bottom: length(CARD_PADDING),
            },
            gap: Size {
                width: length(0.0),
                height: length(SECTION_GAP),
            },
            ..Style::default()
        })
        .child(header)
}

/// The bubble `name`, its card at `place` with `content` on it.
pub fn describe(
    name: &'static str,
    place: CardPlace,
    content: Element<BrowserUi>,
) -> Element<BrowserUi> {
    let top_left = PointF::new(
        place.origin.x - SHADOW_MARGIN,
        place.origin.y - SHADOW_MARGIN,
    );
    let grows_from = PointF::new(
        place.grows_from.x - top_left.x,
        place.grows_from.y - top_left.y,
    );
    Element::new::<BubbleView>(BubbleViewProps { grows_from })
        // Another bubble's views are others: how far one is scrolled is
        // nothing to the one opened in its place.
        .key(name)
        .name(name)
        .style(Style {
            position: Position::Absolute,
            flex_direction: FlexDirection::Column,
            inset: Rect {
                left: length(top_left.x),
                top: length(top_left.y),
                right: auto(),
                bottom: auto(),
            },
            padding: Rect {
                left: length(SHADOW_MARGIN),
                right: length(SHADOW_MARGIN),
                top: length(SHADOW_MARGIN),
                bottom: length(SHADOW_MARGIN),
            },
            size: Size {
                width: length(CARD_WIDTH + 2.0 * SHADOW_MARGIN),
                height: auto(),
            },
            max_size: Size {
                width: auto(),
                height: length(place.max_height + 2.0 * SHADOW_MARGIN),
            },
            ..Style::default()
        })
        .child(content)
}

/// A row `height` high, however little room there is.
pub fn fixed_row_style(height: f32) -> Style {
    Style {
        flex_shrink: 0.0,
        size: Size {
            width: auto(),
            height: length(height),
        },
        ..Style::default()
    }
}

/// Props for [`BubbleView`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BubbleViewProps {
    /// [`CardPlace::grows_from`], in the view's coordinates.
    pub grows_from: PointF,
}

/// A bubble's root: paints the outer drop shadow, rounded card surface, and
/// border in its own layer (`paints_to_layer() == true`), which grows out of
/// the bubble's icon and fades out where it is (Safari's).
pub struct BubbleView {
    props: BubbleViewProps,
    size: SizeF,
}

impl Component<BrowserUi> for BubbleView {
    type Props = BubbleViewProps;

    fn create(props: &BubbleViewProps, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            props: *props,
            size: SizeF::default(),
        }
    }

    fn set_props(&mut self, props: &BubbleViewProps, _: &mut EventCtx<'_, BrowserUi>) {
        self.props = *props;
    }
}

impl View<BrowserUi> for BubbleView {
    fn on_layout(&mut self, ctx: &mut EventCtx<'_, BrowserUi>) {
        self.size = ctx.size();
    }

    fn paints_to_layer(&self) -> bool {
        true
    }

    fn layer_transition(&self, _: SizeF) -> Option<LayerTransition> {
        Some(LayerTransition {
            enter: LayerAway {
                scale: Some((0.0, motion::BUBBLE)),
                opacity: Some((0.0, motion::BUBBLE_FADE)),
                ..LayerAway::default()
            },
            exit: LayerAway {
                opacity: Some((0.0, motion::FADE)),
                ..LayerAway::default()
            },
            scale_origin: self.props.grows_from,
        })
    }

    fn hit_test(&self, point: PointF) -> bool {
        card_rect(self.size).contains(point)
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        paint_card(ctx, list);
    }

    fn on_pointer(&mut self, _: &mut EventCtx<'_, BrowserUi>, event: &PointerEvent) -> Handled {
        match event {
            PointerEvent::Down {
                button: PointerButton::Primary,
                ..
            } => Handled::Yes,
            _ => Handled::No,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_is_right_aligned_in_a_wide_window_and_clamped_in_a_narrow_sidebar() {
        let below = |x, y, height| {
            let anchor = RectF::new(x, y, 24.0, 24.0);
            CardPlace::below(anchor, SizeF::new(800.0, height))
        };
        // Horizontal omnibox right edge near 790 in an 800x600 window.
        let place = below(766.0, 42.0, 600.0);
        assert_eq!(place.origin, PointF::new(790.0 - CARD_WIDTH, 70.0));
        assert_eq!(place.max_height, CARD_MAX_HEIGHT);

        // Narrow 260px sidebar: right-aligning would go negative, so clamp to left margin.
        let place = below(224.0, 50.0, 600.0);
        assert_eq!(place.origin, PointF::new(WINDOW_MARGIN, 78.0));
        assert_eq!(place.max_height, CARD_MAX_HEIGHT);

        // Short window clamps max card height to available space.
        let place = below(400.0, 42.0, 200.0);
        assert_eq!(place.max_height, 200.0 - 70.0 - WINDOW_MARGIN);
    }
}
