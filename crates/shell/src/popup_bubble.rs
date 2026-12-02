//! Popup blocker omnibox indicator and floating permission/reopen bubble
//! (Chromium's `ContentSettingImageView` and `ContentSettingBubbleContents`).
//!
//! Both the trailing `24x24` omnibox button and the floating bubble live in
//! `Chrome`'s `ViewTree`: the button is a trailing flex child of [`Omnibox`],
//! and the bubble is an out-of-flow (`Position::Absolute`) root-level subtree
//! with `paints_to_layer() == true` that `BrowserView` lifts above the web
//! view surface and floating sidebar.

use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use gfx::{Color, PointF, RRectF, RectF, SizeF};
use parley::{FontWeight, StyleProperty};
use ui::taffy::prelude::{auto, length};
use ui::taffy::{
    AlignItems, AvailableSpace, FlexDirection, JustifyContent, Overflow, Point, Position, Rect,
    Size, Style,
};
use ui::{
    Component, CreateCtx, Cursor, Element, EventCtx, Handled, MeasureCtx, PaintCtx, PointerButton,
    PointerEvent, ScrollView, TextContexts, View,
};

use crate::chrome::{BrowserUi, UiMessage};
use crate::theme::{ColorToken, SizeToken};

/// Transparent margin around the visible card inside [`PopupBubble`]'s own
/// layer so the outer drop shadow is never clipped by the layer's bounds.
pub const SHADOW_MARGIN: f32 = 12.0;

/// Visible card width, CSS px.
pub const CARD_WIDTH: f32 = 320.0;

/// Maximum visible card height, CSS px; overflowing blocked URLs scroll inside
/// the bubble's [`ScrollView`].
pub const CARD_MAX_HEIGHT: f32 = 320.0;

/// Outer bubble layer width (`CARD_WIDTH + 2 * SHADOW_MARGIN`).
pub const OUTER_WIDTH: f32 = CARD_WIDTH + 2.0 * SHADOW_MARGIN;

/// Maximum outer bubble layer height (`CARD_MAX_HEIGHT + 2 * SHADOW_MARGIN`).
pub const OUTER_MAX_HEIGHT: f32 = CARD_MAX_HEIGHT + 2.0 * SHADOW_MARGIN;

const CARD_RADIUS: f32 = 8.0;
const CARD_PADDING: f32 = 12.0;
const HEADER_HEIGHT: f32 = 24.0;
const CLOSE_SIZE: f32 = 20.0;
const RADIO_HEIGHT: f32 = 26.0;
const ITEM_HEIGHT: f32 = 28.0;
const NOTE_HEIGHT: f32 = 20.0;
const SECTION_GAP: f32 = 8.0;
const ROW_RADIUS: f32 = 4.0;
const ANCHOR_GAP: f32 = 4.0;
const WINDOW_MARGIN: f32 = 8.0;
const MIN_CARD_HEIGHT: f32 = 80.0;
const FADE_WIDTH: f32 = 20.0;
const FADE_STEPS: u8 = 8;

/// State of the trailing popup blocker icon inside the address field.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PopupIndicator {
    /// No popups were blocked or explicitly allowed on the active document.
    #[default]
    Hidden,
    /// One or more unprompted popups were blocked on the active document.
    Blocked,
    /// Unprompted popups are allowed for the active document's top-level origin.
    Allowed,
}

/// Snapshot describing the open popup blocker bubble, built from the active
/// tab's `WebContents` state.
#[derive(Debug, Clone, PartialEq)]
pub struct PopupBubbleState {
    /// Serialized top-level tuple origin, or `None` for opaque origins.
    pub origin: Option<String>,
    /// Whether `origin` is currently allowed to open unprompted popups.
    pub allowed: bool,
    /// Pre-validated display URLs of blocked popups retained for this document.
    pub urls: Vec<String>,
    /// Count of blocked popups dropped past the per-page retention cap.
    pub extra_blocked: u32,
    /// Top-left corner of the visible card in window CSS px.
    pub card_origin: PointF,
    /// Maximum visible card height clamped to the remaining window height.
    pub card_max_height: f32,
}

/// Places the visible card below `anchor` (the omnibox indicator button),
/// right-aligned when space allows and clamped inside `window` so narrow
/// sidebars let the card extend cleanly across the web view.
pub fn anchor_card_origin(anchor: RectF, window: SizeF) -> (PointF, f32) {
    let max_x = (window.width - WINDOW_MARGIN - CARD_WIDTH).max(WINDOW_MARGIN);
    let x = (anchor.right() - CARD_WIDTH).clamp(WINDOW_MARGIN, max_x);
    let max_y = (window.height - WINDOW_MARGIN - MIN_CARD_HEIGHT).max(WINDOW_MARGIN);
    let y = (anchor.bottom() + ANCHOR_GAP).clamp(WINDOW_MARGIN, max_y);
    let max_height = CARD_MAX_HEIGHT.min((window.height - y - WINDOW_MARGIN).max(MIN_CARD_HEIGHT));
    (PointF::new(x, y), max_height)
}

/// Props for [`PopupBlockedButton`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopupBlockedButtonProps {
    pub indicator: PopupIndicator,
    pub active: bool,
}

/// Trailing `24x24` omnibox button showing popup-blocked or popup-allowed
/// status (`ContentSettingImageView`).
pub struct PopupBlockedButton {
    props: PopupBlockedButtonProps,
    hovered: bool,
}

impl Component<BrowserUi> for PopupBlockedButton {
    type Props = PopupBlockedButtonProps;

    fn create(props: &PopupBlockedButtonProps, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            props: *props,
            hovered: false,
        }
    }

    fn set_props(&mut self, props: &PopupBlockedButtonProps, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.props != *props {
            self.props = *props;
            ctx.request_paint();
        }
    }
}

impl View<BrowserUi> for PopupBlockedButton {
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
        // Stylized browser window (`14x11` centered in `24x24`) with a title
        // bar divider line.
        let win = RectF::new(
            (size.width - 14.0) / 2.0,
            (size.height - 11.0) / 2.0,
            14.0,
            11.0,
        );
        let icon_color = theme.color(ColorToken::Icon);
        list.push(
            PaintOp::DrawRRect {
                rrect: RRectF::uniform(win, 2.0),
                flags: PaintFlags::stroke(icon_color, 1.5),
            },
            Some(win.inset(-1.0)),
        );
        let bar_y = win.y + 3.25;
        list.push_op(PaintOp::DrawLine {
            p0: PointF::new(win.x + 0.75, bar_y),
            p1: PointF::new(win.right() - 0.75, bar_y),
            flags: PaintFlags::stroke(icon_color, 1.25),
        });
        if self.props.indicator == PopupIndicator::Blocked {
            // Red circular badge at the bottom-right corner with a crisp `×`.
            let r = 4.5;
            let cx = win.right() - 1.5;
            let cy = win.bottom() - 1.0;
            let badge = RectF::new(cx - r, cy - r, r * 2.0, r * 2.0);
            list.push(
                PaintOp::DrawRRect {
                    rrect: RRectF::uniform(badge, r),
                    flags: PaintFlags::fill(theme.color(ColorToken::PopupBadge)),
                },
                Some(badge),
            );
            let glyph_color = theme.color(ColorToken::PopupBadgeGlyph);
            let d = 1.9;
            for (from, to) in [((-d, -d), (d, d)), ((-d, d), (d, -d))] {
                list.push_op(PaintOp::DrawLine {
                    p0: PointF::new(cx + from.0, cy + from.1),
                    p1: PointF::new(cx + to.0, cy + to.1),
                    flags: PaintFlags::stroke(glyph_color, 1.4),
                });
            }
        }
    }

    fn on_pointer(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, event: &PointerEvent) -> Handled {
        match *event {
            PointerEvent::Down {
                button: PointerButton::Primary,
                ..
            } => {
                ctx.submit(UiMessage::TogglePopupBubble);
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

/// Builds the floating `Position::Absolute` popup blocker bubble element to
/// mount as a child of `Chrome`'s root container.
pub fn describe_bubble(state: &PopupBubbleState) -> Element<BrowserUi> {
    let title_text = if state.allowed {
        "Pop-ups allowed"
    } else {
        "Pop-ups blocked"
    };
    let header = Element::container()
        .style(Style {
            flex_direction: FlexDirection::Row,
            flex_shrink: 0.0,
            align_items: AlignItems::CENTER,
            justify_content: JustifyContent::SPACE_BETWEEN,
            size: Size {
                width: auto(),
                height: length(HEADER_HEIGHT),
            },
            ..Style::default()
        })
        .child(
            Element::new::<BubbleTitle>(BubbleTitleProps {
                text: title_text.to_owned(),
            })
            .style(Style {
                flex_grow: 1.0,
                flex_shrink: 1.0,
                min_size: Size {
                    width: length(0.0),
                    height: length(HEADER_HEIGHT),
                },
                ..Style::default()
            }),
        )
        .child(
            Element::new::<BubbleCloseButton>(())
                .name("popup-bubble-close")
                .style(Style {
                    flex_shrink: 0.0,
                    size: Size {
                        width: length(CLOSE_SIZE),
                        height: length(CLOSE_SIZE),
                    },
                    ..Style::default()
                }),
        );

    let mut content = Element::container()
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
        .child(header);

    if let Some(origin) = &state.origin {
        let radios = Element::container()
            .style(Style {
                flex_direction: FlexDirection::Column,
                flex_shrink: 0.0,
                gap: Size {
                    width: length(0.0),
                    height: length(2.0),
                },
                ..Style::default()
            })
            .child(
                Element::new::<BubbleRadioRow>(BubbleRadioProps {
                    label: format!("Always allow pop-ups from {origin}"),
                    selected: state.allowed,
                    allow: true,
                })
                .name("popup-allow-radio")
                .style(fixed_row_style(RADIO_HEIGHT)),
            )
            .child(
                Element::new::<BubbleRadioRow>(BubbleRadioProps {
                    label: format!("Continue blocking pop-ups from {origin}"),
                    selected: !state.allowed,
                    allow: false,
                })
                .name("popup-block-radio")
                .style(fixed_row_style(RADIO_HEIGHT)),
            );
        content = content.child(radios);
    }

    if !state.urls.is_empty() {
        content = content.child(Element::new::<BubbleSeparator>(()).style(Style {
            flex_shrink: 0.0,
            size: Size {
                width: auto(),
                height: length(1.0),
            },
            ..Style::default()
        }));
        let rows = state.urls.iter().enumerate().map(|(index, url)| {
            Element::new::<BubblePopupRow>(BubblePopupRowProps {
                index,
                url: url.clone(),
            })
            .key(index as u64)
            .style(fixed_row_style(ITEM_HEIGHT))
        });
        let list = Element::new::<ScrollView>(())
            .name("popup-bubble-list")
            .style(Style {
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
                    height: length(2.0),
                },
                ..Style::default()
            })
            .children(rows);
        content = content.child(list);

        if state.extra_blocked > 0 {
            content = content.child(
                Element::new::<BubbleNote>(BubbleNoteProps {
                    text: format!("+{} more blocked", state.extra_blocked),
                })
                .style(fixed_row_style(NOTE_HEIGHT)),
            );
        }
    } else if state.allowed
        && let Some(origin) = &state.origin
    {
        content = content.child(
            Element::new::<BubbleNote>(BubbleNoteProps {
                text: format!("Pop-ups from {origin} are now allowed."),
            })
            .style(fixed_row_style(NOTE_HEIGHT)),
        );
    }

    let outer_max_height = state.card_max_height + 2.0 * SHADOW_MARGIN;
    Element::new::<PopupBubble>(())
        .name("popup-bubble")
        .style(Style {
            position: Position::Absolute,
            flex_direction: FlexDirection::Column,
            inset: Rect {
                left: length(state.card_origin.x - SHADOW_MARGIN),
                top: length(state.card_origin.y - SHADOW_MARGIN),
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
                width: length(OUTER_WIDTH),
                height: auto(),
            },
            max_size: Size {
                width: auto(),
                height: length(outer_max_height),
            },
            ..Style::default()
        })
        .child(content)
}

fn fixed_row_style(height: f32) -> Style {
    Style {
        flex_shrink: 0.0,
        size: Size {
            width: auto(),
            height: length(height),
        },
        ..Style::default()
    }
}

/// Root container of the floating popup blocker bubble: paints the outer drop
/// shadow, rounded card surface, and border in its own layer
/// (`paints_to_layer() == true`).
pub struct PopupBubble {
    size: SizeF,
}

impl PopupBubble {
    fn card_rect(size: SizeF) -> RectF {
        RectF::from_size(size).inset(SHADOW_MARGIN)
    }
}

impl Component<BrowserUi> for PopupBubble {
    type Props = ();

    fn create(_: &(), _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            size: SizeF::default(),
        }
    }

    fn set_props(&mut self, _: &(), _: &mut EventCtx<'_, BrowserUi>) {}
}

impl View<BrowserUi> for PopupBubble {
    fn on_layout(&mut self, ctx: &mut EventCtx<'_, BrowserUi>) {
        self.size = ctx.size();
    }

    fn paints_to_layer(&self) -> bool {
        true
    }

    fn hit_test(&self, point: PointF) -> bool {
        Self::card_rect(self.size).contains(point)
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        let card = Self::card_rect(ctx.size());
        if card.is_empty() {
            return;
        }
        let theme = ctx.theme();
        let rrect = RRectF::uniform(card, CARD_RADIUS);
        let shadow_flags = PaintFlags {
            blur: 4.0,
            ..PaintFlags::fill(theme.color(ColorToken::BubbleShadow))
        };
        list.push_op(PaintOp::DrawShadow {
            shape: RRectF::uniform(card.offset(0.0, 2.0), CARD_RADIUS),
            hole: None,
            clip: rrect,
            inside: false,
            flags: shadow_flags,
        });
        list.push(
            PaintOp::DrawRRect {
                rrect,
                flags: PaintFlags::fill(theme.color(ColorToken::BubbleBackground)),
            },
            Some(card),
        );
        let border = card.inset(0.5);
        list.push(
            PaintOp::DrawRRect {
                rrect: RRectF::uniform(border, (CARD_RADIUS - 0.5).max(0.0)),
                flags: PaintFlags::stroke(theme.color(ColorToken::BubbleBorder), 1.0),
            },
            Some(card),
        );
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct BubbleTitleProps {
    text: String,
}

struct BubbleTitle {
    text: String,
}

impl Component<BrowserUi> for BubbleTitle {
    type Props = BubbleTitleProps;

    fn create(props: &BubbleTitleProps, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            text: props.text.clone(),
        }
    }

    fn set_props(&mut self, props: &BubbleTitleProps, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.text != props.text {
            self.text = props.text.clone();
            ctx.request_paint();
        }
    }
}

impl View<BrowserUi> for BubbleTitle {
    fn hit_test(&self, _: PointF) -> bool {
        false
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        let area = RectF::from_size(ctx.size());
        let (text, theme) = ctx.text_and_theme();
        let layout = bold_label(text, &self.text, 13.5);
        let top = area.y + ((area.height - layout.height()) / 2.0).round();
        list.push_op(PaintOp::Save);
        list.push_op(PaintOp::ClipRect {
            rect: area,
            anti_alias: false,
        });
        ui::text::paint_glyphs(
            list,
            &layout,
            PointF::new(area.x, top),
            theme.color(ColorToken::BubbleText),
        );
        list.push_op(PaintOp::Restore);
    }
}

/// Small `×` close button in the top-right corner of the bubble header.
pub struct BubbleCloseButton {
    hovered: bool,
    pressed: bool,
}

impl Component<BrowserUi> for BubbleCloseButton {
    type Props = ();

    fn create(_: &(), _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            hovered: false,
            pressed: false,
        }
    }

    fn set_props(&mut self, _: &(), _: &mut EventCtx<'_, BrowserUi>) {}
}

impl View<BrowserUi> for BubbleCloseButton {
    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        let rect = RectF::from_size(ctx.size());
        let theme = ctx.theme();
        if self.hovered {
            list.push(
                PaintOp::DrawRRect {
                    rrect: RRectF::uniform(rect, rect.width / 2.0),
                    flags: PaintFlags::fill(theme.color(ColorToken::ButtonHover)),
                },
                Some(rect),
            );
        }
        let cx = rect.width / 2.0;
        let cy = rect.height / 2.0;
        let d = 4.0;
        let color = theme.color(ColorToken::Icon);
        for (from, to) in [((-d, -d), (d, d)), ((-d, d), (d, -d))] {
            list.push_op(PaintOp::DrawLine {
                p0: PointF::new(cx + from.0, cy + from.1),
                p1: PointF::new(cx + to.0, cy + to.1),
                flags: PaintFlags::stroke(color, 1.5),
            });
        }
    }

    fn on_pointer(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, event: &PointerEvent) -> Handled {
        match *event {
            PointerEvent::Down {
                button: PointerButton::Primary,
                ..
            } => {
                self.pressed = true;
                Handled::Yes
            }
            PointerEvent::Up {
                button: PointerButton::Primary,
                position,
                ..
            } if self.pressed => {
                self.pressed = false;
                if RectF::from_size(ctx.size()).contains(position) {
                    ctx.submit(UiMessage::ClosePopupBubble);
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }

    fn on_hover(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, hovered: bool) {
        if self.hovered != hovered {
            self.hovered = hovered;
            ctx.request_paint();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BubbleRadioProps {
    pub label: String,
    pub selected: bool,
    pub allow: bool,
}

/// One radio choice row ("Always allow pop-ups from ..." / "Continue blocking ...").
pub struct BubbleRadioRow {
    props: BubbleRadioProps,
    hovered: bool,
    pressed: bool,
}

impl Component<BrowserUi> for BubbleRadioRow {
    type Props = BubbleRadioProps;

    fn create(props: &BubbleRadioProps, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            props: props.clone(),
            hovered: false,
            pressed: false,
        }
    }

    fn set_props(&mut self, props: &BubbleRadioProps, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.props != *props {
            self.props = props.clone();
            ctx.request_paint();
        }
    }
}

impl View<BrowserUi> for BubbleRadioRow {
    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        let size = ctx.size();
        let row = RectF::from_size(size);
        let (text, theme) = ctx.text_and_theme();
        let bg = if self.hovered {
            let color = theme.color(ColorToken::BubbleRowHover);
            list.push(
                PaintOp::DrawRRect {
                    rrect: RRectF::uniform(row, ROW_RADIUS),
                    flags: PaintFlags::fill(color),
                },
                Some(row),
            );
            color
        } else {
            theme.color(ColorToken::BubbleBackground)
        };
        let cx = 10.0;
        let cy = size.height / 2.0;
        let r = 6.0;
        let ring = RectF::new(cx - r, cy - r, r * 2.0, r * 2.0);
        let ring_color = if self.props.selected {
            theme.color(ColorToken::BubbleAccent)
        } else {
            theme.color(ColorToken::BubbleMutedText)
        };
        list.push(
            PaintOp::DrawRRect {
                rrect: RRectF::uniform(ring, r),
                flags: PaintFlags::stroke(ring_color, 1.5),
            },
            Some(ring.inset(-1.0)),
        );
        if self.props.selected {
            let dot_r = 3.0;
            let dot = RectF::new(cx - dot_r, cy - dot_r, dot_r * 2.0, dot_r * 2.0);
            list.push(
                PaintOp::DrawRRect {
                    rrect: RRectF::uniform(dot, dot_r),
                    flags: PaintFlags::fill(ring_color),
                },
                Some(dot),
            );
        }
        let text_area = RectF::new(24.0, 0.0, (size.width - 28.0).max(0.0), size.height);
        paint_faded_label(
            text,
            list,
            &self.props.label,
            12.5,
            theme.color(ColorToken::BubbleText),
            text_area,
            bg,
        );
    }

    fn on_pointer(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, event: &PointerEvent) -> Handled {
        match *event {
            PointerEvent::Down {
                button: PointerButton::Primary,
                ..
            } => {
                self.pressed = true;
                Handled::Yes
            }
            PointerEvent::Up {
                button: PointerButton::Primary,
                position,
                ..
            } if self.pressed => {
                self.pressed = false;
                if RectF::from_size(ctx.size()).contains(position) {
                    ctx.submit(UiMessage::SetPopupAllowed(self.props.allow));
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }

    fn on_hover(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, hovered: bool) {
        if self.hovered != hovered {
            self.hovered = hovered;
            ctx.request_paint();
        }
    }
}

struct BubbleSeparator;

impl Component<BrowserUi> for BubbleSeparator {
    type Props = ();

    fn create(_: &(), _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self
    }

    fn set_props(&mut self, _: &(), _: &mut EventCtx<'_, BrowserUi>) {}
}

impl View<BrowserUi> for BubbleSeparator {
    fn hit_test(&self, _: PointF) -> bool {
        false
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        let rect = RectF::from_size(ctx.size());
        list.push(
            PaintOp::DrawRect {
                rect,
                flags: PaintFlags::fill(ctx.theme().color(ColorToken::BubbleSeparator)),
            },
            Some(rect),
        );
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BubblePopupRowProps {
    pub index: usize,
    pub url: String,
}

/// One blocked popup URL row inside the bubble's scrollable list.
pub struct BubblePopupRow {
    props: BubblePopupRowProps,
    hovered: bool,
    pressed: bool,
}

impl Component<BrowserUi> for BubblePopupRow {
    type Props = BubblePopupRowProps;

    fn create(props: &BubblePopupRowProps, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            props: props.clone(),
            hovered: false,
            pressed: false,
        }
    }

    fn set_props(&mut self, props: &BubblePopupRowProps, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.props != *props {
            self.props = props.clone();
            ctx.request_paint();
        }
    }
}

impl View<BrowserUi> for BubblePopupRow {
    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        let size = ctx.size();
        let row = RectF::from_size(size);
        let (text, theme) = ctx.text_and_theme();
        let bg = if self.hovered {
            let color = theme.color(ColorToken::BubbleRowHover);
            list.push(
                PaintOp::DrawRRect {
                    rrect: RRectF::uniform(row, ROW_RADIUS),
                    flags: PaintFlags::fill(color),
                },
                Some(row),
            );
            color
        } else {
            theme.color(ColorToken::BubbleBackground)
        };
        let text_area = RectF::new(6.0, 0.0, (size.width - 12.0).max(0.0), size.height);
        paint_faded_label(
            text,
            list,
            &self.props.url,
            12.5,
            theme.color(ColorToken::BubbleLink),
            text_area,
            bg,
        );
    }

    fn on_pointer(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, event: &PointerEvent) -> Handled {
        match *event {
            PointerEvent::Down {
                button: PointerButton::Primary,
                ..
            } => {
                self.pressed = true;
                Handled::Yes
            }
            PointerEvent::Up {
                button: PointerButton::Primary,
                position,
                ..
            } if self.pressed => {
                self.pressed = false;
                if RectF::from_size(ctx.size()).contains(position) {
                    ctx.submit(UiMessage::OpenBlockedPopup(self.props.index));
                }
                Handled::Yes
            }
            // Let wheel events bubble up to the parent `ScrollView`.
            _ => Handled::No,
        }
    }

    fn on_hover(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, hovered: bool) {
        if self.hovered != hovered {
            self.hovered = hovered;
            ctx.request_paint();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BubbleNoteProps {
    text: String,
}

struct BubbleNote {
    text: String,
}

impl Component<BrowserUi> for BubbleNote {
    type Props = BubbleNoteProps;

    fn create(props: &BubbleNoteProps, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            text: props.text.clone(),
        }
    }

    fn set_props(&mut self, props: &BubbleNoteProps, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.text != props.text {
            self.text = props.text.clone();
            ctx.request_paint();
        }
    }
}

impl View<BrowserUi> for BubbleNote {
    fn hit_test(&self, _: PointF) -> bool {
        false
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        let area = RectF::from_size(ctx.size());
        let (text, theme) = ctx.text_and_theme();
        paint_faded_label(
            text,
            list,
            &self.text,
            12.0,
            theme.color(ColorToken::BubbleMutedText),
            area,
            theme.color(ColorToken::BubbleBackground),
        );
    }
}

fn bold_label(text: &mut TextContexts, content: &str, size: f32) -> parley::Layout<()> {
    let mut builder = text
        .layouts
        .ranged_builder(&mut text.fonts, content, 1.0, true);
    builder.push_default(ui::text::font_family());
    builder.push_default(StyleProperty::FontSize(size));
    builder.push_default(StyleProperty::FontWeight(FontWeight::BOLD));
    let mut layout = builder.build(content);
    layout.break_all_lines(None);
    layout
}

fn paint_faded_label(
    text: &mut TextContexts,
    list: &mut DisplayItemList,
    label: &str,
    font_size: f32,
    color: Color,
    area: RectF,
    background: Color,
) {
    let layout = text.label(label, font_size);
    list.push_op(PaintOp::Save);
    list.push_op(PaintOp::ClipRect {
        rect: area,
        anti_alias: false,
    });
    let top = area.y + ((area.height - layout.height()) / 2.0).round();
    ui::text::paint_glyphs(list, &layout, PointF::new(area.x, top), color);
    if layout.width() > area.width && area.width > 0.0 {
        let fade = FADE_WIDTH.min(area.width);
        let step = fade / f32::from(FADE_STEPS);
        for i in 0..FADE_STEPS {
            #[expect(
                clippy::arithmetic_side_effects,
                clippy::cast_possible_truncation,
                reason = "i < FADE_STEPS: (i + 1) * 255 / FADE_STEPS is 255 at most"
            )]
            let alpha = (u16::from(i + 1) * 255 / u16::from(FADE_STEPS)) as u8;
            let rect = RectF::new(
                area.right() - fade + f32::from(i) * step,
                area.y,
                step,
                area.height,
            );
            list.push(
                PaintOp::DrawRect {
                    rect,
                    flags: PaintFlags::fill(Color::rgba(
                        background.r,
                        background.g,
                        background.b,
                        alpha,
                    )),
                },
                Some(rect),
            );
        }
    }
    list.push_op(PaintOp::Restore);
}

#[cfg(test)]
mod tests {
    use ui::{Clipboard, Modifiers, ViewTree};

    use super::*;
    use crate::chrome::{Chrome, UiLayout, UiState};
    use crate::theme::{BrowserTheme, ColorMode};

    struct NoClipboard;
    impl Clipboard for NoClipboard {
        fn read(&mut self) -> Option<String> {
            None
        }
        fn write(&mut self, _: &str) {}
    }

    fn center(r: RectF) -> PointF {
        PointF::new(r.x + r.width / 2.0, r.y + r.height / 2.0)
    }

    fn click(tree: &mut ViewTree<BrowserUi>, at: PointF) {
        tree.pointer(PointerEvent::Down {
            position: at,
            button: PointerButton::Primary,
            click_count: 1,
            modifiers: Modifiers::NONE,
        });
        tree.pointer(PointerEvent::Up {
            position: at,
            button: PointerButton::Primary,
            click_count: 1,
            modifiers: Modifiers::NONE,
        });
    }

    #[test]
    fn anchor_card_origin_right_aligns_in_wide_window_and_clamps_in_narrow_sidebar() {
        // Horizontal omnibox right edge near 790 in an 800x600 window.
        let (origin, max_h) = anchor_card_origin(
            RectF::new(766.0, 42.0, 24.0, 24.0),
            SizeF::new(800.0, 600.0),
        );
        assert_eq!(origin, PointF::new(790.0 - CARD_WIDTH, 70.0));
        assert_eq!(max_h, CARD_MAX_HEIGHT);

        // Narrow 260px sidebar: right-aligning would go negative, so clamp to left margin.
        let (origin, max_h) = anchor_card_origin(
            RectF::new(224.0, 50.0, 24.0, 24.0),
            SizeF::new(800.0, 600.0),
        );
        assert_eq!(origin, PointF::new(WINDOW_MARGIN, 78.0));
        assert_eq!(max_h, CARD_MAX_HEIGHT);

        // Short window clamps max card height to available space.
        let (_, short_h) = anchor_card_origin(
            RectF::new(400.0, 42.0, 24.0, 24.0),
            SizeF::new(800.0, 200.0),
        );
        assert_eq!(short_h, 200.0 - 70.0 - WINDOW_MARGIN);
    }

    #[test]
    fn omnibox_trailing_indicator_works_in_both_layouts_and_does_not_focus_omnibox() {
        for layout in [UiLayout::Horizontal, UiLayout::Sidebar] {
            let mut chrome = Chrome::new(true, Box::new(NoClipboard));
            chrome.update(UiState {
                layout,
                width: 800.0,
                height: 600.0,
                url: "https://example.com/very/long/path".into(),
                popup_indicator: PopupIndicator::Blocked,
                ..UiState::default()
            });
            chrome.tree.layout();
            let omni = chrome.tree.absolute_bounds(chrome.omnibox).unwrap();
            let btn = chrome.popup_indicator_rect().expect("indicator mounted");
            assert_eq!(btn.size(), SizeF::new(24.0, 24.0));
            assert!(
                btn.x >= omni.x && btn.right() <= omni.right(),
                "indicator sits inside omnibox pill in {layout:?}"
            );
            assert_eq!(chrome.tree.cursor(center(btn)), Cursor::Default);
            assert_eq!(
                chrome
                    .tree
                    .cursor(PointF::new(omni.x + 20.0, omni.y + 15.0)),
                Cursor::Text
            );

            // Clicking the indicator emits TogglePopupBubble without focusing omnibox.
            click(&mut chrome.tree, center(btn));
            assert!(!chrome.omnibox_focused());
            assert_eq!(chrome.tree.take_messages(), [UiMessage::TogglePopupBubble]);

            // Blocked state paints the red badge; Allowed state omits it.
            let frame_blocked = chrome.tree.paint().unwrap();
            let badge_color = BrowserTheme::light().color(ColorToken::PopupBadge);
            assert!(frame_blocked.layers[0].display_list.ops().iter().any(|op| {
                matches!(op, PaintOp::DrawRRect { flags, .. } if flags.color == badge_color)
            }));

            chrome.update(UiState {
                layout,
                width: 800.0,
                height: 600.0,
                url: "https://example.com/very/long/path".into(),
                popup_indicator: PopupIndicator::Allowed,
                ..UiState::default()
            });
            let frame_allowed = chrome.tree.paint().unwrap();
            assert!(
                !frame_allowed.layers[0].display_list.ops().iter().any(|op| {
                    matches!(op, PaintOp::DrawRRect { flags, .. } if flags.color == badge_color)
                })
            );
            assert_eq!(chrome.tree.stale_views(), []);
        }
    }

    #[test]
    fn bubble_paints_in_own_layer_handles_radios_list_scroll_opaque_and_dark_mode() {
        let mut chrome = Chrome::new(true, Box::new(NoClipboard));
        let bubble_state = PopupBubbleState {
            origin: Some("https://example.com".into()),
            allowed: false,
            urls: (0..12)
                .map(|i| format!("https://pop.example/item-{i}"))
                .collect(),
            extra_blocked: 3,
            card_origin: PointF::new(470.0, 70.0),
            card_max_height: 220.0,
        };
        chrome.update(UiState {
            width: 800.0,
            height: 600.0,
            popup_indicator: PopupIndicator::Blocked,
            popup_bubble: Some(bubble_state.clone()),
            ..UiState::default()
        });
        let frame = chrome.tree.paint().unwrap();
        let bubble_id = chrome.popup_bubble_view().expect("bubble mounted");
        let list_id = chrome
            .tree
            .find::<ScrollView>("popup-bubble-list")
            .expect("scroll list mounted");
        assert!(chrome.tree.is_within(list_id, bubble_id));
        // Root layer + bubble layer + scroll list layer.
        assert_eq!(frame.layers.len(), 3);
        assert_eq!(frame.layers[1].owner, Some(bubble_id.any()));
        assert_eq!(frame.layers[2].owner, Some(list_id.any()));

        let card = chrome.popup_bubble_card_rect().unwrap();
        assert_eq!(card.x, 470.0);
        assert_eq!(card.y, 70.0);
        assert_eq!(card.width, CARD_WIDTH);
        assert!(card.height <= 220.0 + 0.5);

        // Transparent shadow margin outside the card is NOT hit by PopupBubble.
        assert!(
            chrome
                .tree
                .hit_test(PointF::new(card.x - 4.0, card.y + 10.0))
                .is_none_or(|(id, _)| !chrome.tree.is_within(id, bubble_id))
        );

        // Clicking radio options, a popup link, and close emits the expected messages.
        let allow_radio = chrome
            .tree
            .find::<BubbleRadioRow>("popup-allow-radio")
            .unwrap();
        let block_radio = chrome
            .tree
            .find::<BubbleRadioRow>("popup-block-radio")
            .unwrap();
        let close_btn = chrome
            .tree
            .find::<BubbleCloseButton>("popup-bubble-close")
            .unwrap();
        let allow_pos = center(chrome.tree.absolute_bounds(allow_radio).unwrap());
        let block_pos = center(chrome.tree.absolute_bounds(block_radio).unwrap());
        let first_row = chrome.tree.children(list_id)[0];
        let row_pos = center(chrome.tree.absolute_bounds(first_row).unwrap());
        let close_pos = center(chrome.tree.absolute_bounds(close_btn).unwrap());
        click(&mut chrome.tree, allow_pos);
        click(&mut chrome.tree, block_pos);
        click(&mut chrome.tree, row_pos);
        click(&mut chrome.tree, close_pos);
        assert_eq!(
            chrome.tree.take_messages(),
            [
                UiMessage::SetPopupAllowed(true),
                UiMessage::SetPopupAllowed(false),
                UiMessage::OpenBlockedPopup(0),
                UiMessage::ClosePopupBubble,
            ]
        );

        // Dark mode repaints with dark bubble background and no stale views.
        chrome.set_color_mode(ColorMode::Dark);
        let dark = chrome.tree.paint().unwrap();
        let dark_bg = BrowserTheme::dark().color(ColorToken::BubbleBackground);
        assert!(dark.layers[1].display_list.ops().iter().any(|op| {
            matches!(op, PaintOp::DrawRRect { flags, .. } if flags.color == dark_bg)
        }));
        assert_eq!(chrome.tree.stale_views(), []);

        // Opaque origin omits permission radio rows.
        chrome.update(UiState {
            width: 800.0,
            height: 600.0,
            popup_indicator: PopupIndicator::Blocked,
            popup_bubble: Some(PopupBubbleState {
                origin: None,
                urls: vec!["about:blank".into()],
                extra_blocked: 0,
                ..bubble_state
            }),
            ..UiState::default()
        });
        chrome.tree.paint();
        assert!(
            chrome
                .tree
                .find::<BubbleRadioRow>("popup-allow-radio")
                .is_none()
        );
        assert!(
            chrome
                .tree
                .find::<BubbleRadioRow>("popup-block-radio")
                .is_none()
        );
        assert_eq!(chrome.tree.stale_views(), []);
    }
}
