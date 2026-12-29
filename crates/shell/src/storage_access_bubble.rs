//! Storage Access API omnibox indicator and floating permission / management
//! bubble (Chromium's `StorageAccessIconView` and
//! `StorageAccessBubbleContents`).
//!
//! Both the trailing `24x24` omnibox button and the floating bubble live in
//! `Chrome`'s `ViewTree`, sharing geometry and theme tokens with
//! [`crate::popup_bubble`]: the button sits beside the popup indicator inside
//! [`crate::omnibox::Omnibox`], and the bubble is an out-of-flow
//! (`Position::Absolute`) root-level subtree with `paints_to_layer() == true`
//! lifted above the web view surface and floating sidebar.

use browser::StorageAccessPromptResponse;
use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use gfx::{Color, PointF, RRectF, RectF, SizeF};
use ui::taffy::prelude::{auto, length};
use ui::taffy::{
    AlignItems, AvailableSpace, FlexDirection, JustifyContent, Overflow, Point, Position, Rect,
    Size, Style,
};
use ui::{
    Component, CreateCtx, Cursor, Element, EventCtx, Handled, LabelStyle, MeasureCtx, PaintCtx,
    PointerButton, PointerEvent, ScrollView, TextContexts, TextLine, View,
};

use crate::chrome::{BrowserUi, UiMessage};
use crate::popup_bubble::{OUTER_WIDTH, SHADOW_MARGIN};
use crate::theme::{ColorToken, SizeToken};

const CARD_RADIUS: f32 = 8.0;
const CARD_PADDING: f32 = 12.0;
const HEADER_HEIGHT: f32 = 24.0;
const CLOSE_SIZE: f32 = 20.0;
const SITE_LINE_HEIGHT: f32 = 20.0;
const NOTE_HEIGHT: f32 = 18.0;
const ACTION_ROW_HEIGHT: f32 = 28.0;
const ACTION_BTN_WIDTH: f32 = 76.0;
const ENTRY_ROW_HEIGHT: f32 = 28.0;
const TOGGLE_PILL_WIDTH: f32 = 72.0;
const TOGGLE_PILL_HEIGHT: f32 = 22.0;
const SECTION_GAP: f32 = 8.0;
const ROW_RADIUS: f32 = 6.0;
const FADE_WIDTH: f32 = 20.0;
const FADE_STEPS: u8 = 8;

/// State of the trailing Storage Access icon inside the address field.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StorageAccessIndicator {
    /// No pending prompt and no recorded decisions for the active top-level site.
    #[default]
    Hidden,
    /// An unanswered `requestStorageAccess()` prompt is waiting for the user.
    Prompting,
    /// One or more stored Allow/Deny entries exist for the active top-level site.
    Active,
}

/// One persisted Allow/Deny entry shown in the manage list of
/// [`StorageAccessBubble`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageAccessGrantEntry {
    /// Serialized schemeful embedded site (e.g. `"https://idp.example"`).
    pub embedded_site: String,
    /// `true` for 30-day `Allow`, `false` for persistent `Deny`.
    pub allowed: bool,
}

/// Snapshot describing the open Storage Access permission/management bubble.
#[derive(Debug, Clone, PartialEq)]
pub struct StorageAccessBubbleState {
    /// Serialized schemeful top-level site (e.g. `"https://shop.example"`).
    pub top_level_site: String,
    /// Pending embedded site requesting Storage Access, when in prompt mode.
    pub pending: Option<String>,
    /// Stored Allow/Deny entries under `top_level_site` for management/revocation.
    pub entries: Vec<StorageAccessGrantEntry>,
    /// Top-left corner of the visible card in window CSS px.
    pub card_origin: PointF,
    /// Maximum visible card height clamped to the remaining window height.
    pub card_max_height: f32,
}

/// Props for [`StorageAccessButton`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageAccessButtonProps {
    pub indicator: StorageAccessIndicator,
    pub active: bool,
}

/// Trailing `24x24` omnibox button showing Storage Access prompt or active
/// grant management status.
pub struct StorageAccessButton {
    props: StorageAccessButtonProps,
    hovered: bool,
}

impl Component<BrowserUi> for StorageAccessButton {
    type Props = StorageAccessButtonProps;

    fn create(props: &StorageAccessButtonProps, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            props: *props,
            hovered: false,
        }
    }

    fn set_props(&mut self, props: &StorageAccessButtonProps, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.props != *props {
            self.props = *props;
            ctx.request_paint();
        }
    }
}

impl View<BrowserUi> for StorageAccessButton {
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
        // Stylized horizontal key (`14x8` centered in `24x24`): circular bow on
        // the left, shaft extending right, and two teeth pointing down.
        let icon_color = theme.color(ColorToken::Icon);
        let cy = size.height / 2.0;
        let left = (size.width - 14.0) / 2.0;
        let bow = RectF::new(left, cy - 3.25, 6.5, 6.5);
        list.push(
            PaintOp::DrawRRect {
                rrect: RRectF::uniform(bow, 3.25),
                flags: PaintFlags::stroke(icon_color, 1.5),
            },
            Some(bow.inset(-1.0)),
        );
        let shaft_start = bow.right();
        let shaft_end = left + 14.0;
        list.push_op(PaintOp::DrawLine {
            p0: PointF::new(shaft_start, cy),
            p1: PointF::new(shaft_end, cy),
            flags: PaintFlags::stroke(icon_color, 1.5),
        });
        for tooth_x in [shaft_end - 3.5, shaft_end - 0.75] {
            list.push_op(PaintOp::DrawLine {
                p0: PointF::new(tooth_x, cy),
                p1: PointF::new(tooth_x, cy + 3.0),
                flags: PaintFlags::stroke(icon_color, 1.5),
            });
        }
        if self.props.indicator == StorageAccessIndicator::Prompting {
            // Accent notification dot at the bottom-right corner while a prompt
            // awaits user response.
            let r = 3.5;
            let cx = size.width - 5.0;
            let dot_y = size.height - 5.0;
            let dot = RectF::new(cx - r, dot_y - r, r * 2.0, r * 2.0);
            list.push(
                PaintOp::DrawRRect {
                    rrect: RRectF::uniform(dot, r),
                    flags: PaintFlags::fill(theme.color(ColorToken::BubbleAccent)),
                },
                Some(dot),
            );
        }
    }

    fn on_pointer(&mut self, ctx: &mut EventCtx<'_, BrowserUi>, event: &PointerEvent) -> Handled {
        match *event {
            PointerEvent::Down {
                button: PointerButton::Primary,
                ..
            } => {
                ctx.submit(UiMessage::ToggleStorageAccessBubble);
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

/// Builds the floating `Position::Absolute` Storage Access bubble element to
/// mount as a child of `Chrome`'s root container.
pub fn describe_bubble(state: &StorageAccessBubbleState) -> Element<BrowserUi> {
    let title_text = if state.pending.is_some() {
        "Allow third-party cookies?"
    } else {
        "Third-party cookies"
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
                .name("storage-access-bubble-close")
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

    if let Some(embedded_site) = &state.pending {
        let prompt_body = Element::container()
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
                Element::new::<BubbleLine>(BubbleLineProps {
                    text: embedded_site.clone(),
                    bold: true,
                    muted: false,
                })
                .style(fixed_row_style(SITE_LINE_HEIGHT)),
            )
            .child(
                Element::new::<BubbleLine>(BubbleLineProps {
                    text: format!("wants to use cookies on {}", state.top_level_site),
                    bold: false,
                    muted: true,
                })
                .style(fixed_row_style(NOTE_HEIGHT)),
            )
            .child(
                Element::new::<BubbleLine>(BubbleLineProps {
                    text: "Allowed access lasts 30 days.".to_owned(),
                    bold: false,
                    muted: true,
                })
                .style(fixed_row_style(NOTE_HEIGHT)),
            );
        let actions = Element::container()
            .style(Style {
                flex_direction: FlexDirection::Row,
                flex_shrink: 0.0,
                justify_content: JustifyContent::FLEX_END,
                align_items: AlignItems::CENTER,
                gap: Size {
                    width: length(8.0),
                    height: length(0.0),
                },
                size: Size {
                    width: auto(),
                    height: length(ACTION_ROW_HEIGHT),
                },
                ..Style::default()
            })
            .child(
                Element::new::<PromptActionButton>(PromptActionProps {
                    label: "Block",
                    primary: false,
                    response: StorageAccessPromptResponse::Deny,
                })
                .name("storage-access-block-btn")
                .style(Style {
                    flex_shrink: 0.0,
                    size: Size {
                        width: length(ACTION_BTN_WIDTH),
                        height: length(ACTION_ROW_HEIGHT),
                    },
                    ..Style::default()
                }),
            )
            .child(
                Element::new::<PromptActionButton>(PromptActionProps {
                    label: "Allow",
                    primary: true,
                    response: StorageAccessPromptResponse::Allow,
                })
                .name("storage-access-allow-btn")
                .style(Style {
                    flex_shrink: 0.0,
                    size: Size {
                        width: length(ACTION_BTN_WIDTH),
                        height: length(ACTION_ROW_HEIGHT),
                    },
                    ..Style::default()
                }),
            );
        content = content.child(prompt_body).child(actions);
    }

    if state.pending.is_some() && !state.entries.is_empty() {
        content = content.child(Element::new::<BubbleSeparator>(()).style(Style {
            flex_shrink: 0.0,
            size: Size {
                width: auto(),
                height: length(1.0),
            },
            ..Style::default()
        }));
    }

    if !state.entries.is_empty() {
        if state.pending.is_none() {
            content = content.child(
                Element::new::<BubbleLine>(BubbleLineProps {
                    text: format!("Sites on {}", state.top_level_site),
                    bold: false,
                    muted: true,
                })
                .style(fixed_row_style(NOTE_HEIGHT)),
            );
        }
        let rows = state.entries.iter().enumerate().map(|(index, entry)| {
            Element::container()
                .key(index as u64)
                .style(Style {
                    flex_direction: FlexDirection::Row,
                    flex_shrink: 0.0,
                    align_items: AlignItems::CENTER,
                    gap: Size {
                        width: length(6.0),
                        height: length(0.0),
                    },
                    size: Size {
                        width: auto(),
                        height: length(ENTRY_ROW_HEIGHT),
                    },
                    ..Style::default()
                })
                .child(
                    Element::new::<BubbleLine>(BubbleLineProps {
                        text: entry.embedded_site.clone(),
                        bold: false,
                        muted: false,
                    })
                    .style(Style {
                        flex_grow: 1.0,
                        flex_shrink: 1.0,
                        min_size: Size {
                            width: length(0.0),
                            height: length(ENTRY_ROW_HEIGHT),
                        },
                        ..Style::default()
                    }),
                )
                .child(
                    Element::new::<EntryToggleButton>(EntryToggleProps {
                        embedded_site: entry.embedded_site.clone(),
                        allowed: entry.allowed,
                    })
                    .style(Style {
                        flex_shrink: 0.0,
                        size: Size {
                            width: length(TOGGLE_PILL_WIDTH),
                            height: length(TOGGLE_PILL_HEIGHT),
                        },
                        ..Style::default()
                    }),
                )
                .child(
                    Element::new::<EntryRemoveButton>(EntryRemoveProps {
                        embedded_site: entry.embedded_site.clone(),
                    })
                    .style(Style {
                        flex_shrink: 0.0,
                        size: Size {
                            width: length(CLOSE_SIZE),
                            height: length(CLOSE_SIZE),
                        },
                        ..Style::default()
                    }),
                )
        });
        let list = Element::new::<ScrollView>(())
            .name("storage-access-bubble-list")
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
                    height: length(4.0),
                },
                ..Style::default()
            })
            .children(rows);
        content = content.child(list);
    }

    let outer_max_height = state.card_max_height + 2.0 * SHADOW_MARGIN;
    Element::new::<StorageAccessBubble>(())
        .name("storage-access-bubble")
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

/// Root container of the floating Storage Access bubble: paints outer drop
/// shadow, rounded card surface, and border in its own layer
/// (`paints_to_layer() == true`).
pub struct StorageAccessBubble {
    size: SizeF,
}

impl StorageAccessBubble {
    fn card_rect(size: SizeF) -> RectF {
        RectF::from_size(size).inset(SHADOW_MARGIN)
    }
}

impl Component<BrowserUi> for StorageAccessBubble {
    type Props = ();

    fn create(_: &(), _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            size: SizeF::default(),
        }
    }

    fn set_props(&mut self, _: &(), _: &mut EventCtx<'_, BrowserUi>) {}
}

impl View<BrowserUi> for StorageAccessBubble {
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
                    ctx.submit(UiMessage::CloseStorageAccessBubble);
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
struct BubbleLineProps {
    text: String,
    bold: bool,
    muted: bool,
}

struct BubbleLine {
    props: BubbleLineProps,
}

impl Component<BrowserUi> for BubbleLine {
    type Props = BubbleLineProps;

    fn create(props: &BubbleLineProps, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            props: props.clone(),
        }
    }

    fn set_props(&mut self, props: &BubbleLineProps, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.props != *props {
            self.props = props.clone();
            ctx.request_paint();
        }
    }
}

impl View<BrowserUi> for BubbleLine {
    fn hit_test(&self, _: PointF) -> bool {
        false
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        let area = RectF::from_size(ctx.size());
        let (text, theme) = ctx.text_and_theme();
        let color = if self.props.muted {
            theme.color(ColorToken::BubbleMutedText)
        } else {
            theme.color(ColorToken::BubbleText)
        };
        let background = theme.color(ColorToken::BubbleBackground);
        let font_size = if self.props.muted { 11.5 } else { 12.5 };
        paint_faded_label(
            list,
            text,
            &self.props.text,
            font_size,
            self.props.bold,
            area,
            color,
            background,
        );
    }
}

/// Primary ("Allow") or secondary ("Block") action button in the pending
/// prompt card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptActionProps {
    pub label: &'static str,
    pub primary: bool,
    pub response: StorageAccessPromptResponse,
}

pub struct PromptActionButton {
    props: PromptActionProps,
    hovered: bool,
    pressed: bool,
}

impl Component<BrowserUi> for PromptActionButton {
    type Props = PromptActionProps;

    fn create(props: &PromptActionProps, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            props: *props,
            hovered: false,
            pressed: false,
        }
    }

    fn set_props(&mut self, props: &PromptActionProps, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.props != *props {
            self.props = *props;
            ctx.request_paint();
        }
    }
}

impl View<BrowserUi> for PromptActionButton {
    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        let rect = RectF::from_size(ctx.size());
        let (text, theme) = ctx.text_and_theme();
        let rrect = RRectF::uniform(rect, ROW_RADIUS);
        let text_color = if self.props.primary {
            let fill = theme.color(ColorToken::BubbleAccent);
            list.push(
                PaintOp::DrawRRect {
                    rrect,
                    flags: PaintFlags::fill(fill),
                },
                Some(rect),
            );
            if self.hovered {
                list.push(
                    PaintOp::DrawRRect {
                        rrect,
                        flags: PaintFlags::fill(Color::rgba(0, 0, 0, 28)),
                    },
                    Some(rect),
                );
            }
            theme.color(ColorToken::PopupBadgeGlyph)
        } else {
            if self.hovered {
                list.push(
                    PaintOp::DrawRRect {
                        rrect,
                        flags: PaintFlags::fill(theme.color(ColorToken::BubbleRowHover)),
                    },
                    Some(rect),
                );
            }
            let border = rect.inset(0.5);
            list.push(
                PaintOp::DrawRRect {
                    rrect: RRectF::uniform(border, (ROW_RADIUS - 0.5).max(0.0)),
                    flags: PaintFlags::stroke(theme.color(ColorToken::BubbleBorder), 1.0),
                },
                Some(rect),
            );
            theme.color(ColorToken::BubbleText)
        };
        let layout = bold_label(text, self.props.label, 12.0);
        let left = ((rect.width - layout.width()) / 2.0).round();
        let top = ((rect.height - layout.height()) / 2.0).round();
        ui::text::paint_glyphs(list, &layout, PointF::new(left, top), text_color);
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
                    ctx.submit(UiMessage::RespondStorageAccess(self.props.response));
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

    fn cursor(&self, _: PointF) -> Cursor {
        Cursor::Default
    }
}

/// Toggle pill ("Allowed" / "Blocked") for an existing Storage Access entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryToggleProps {
    pub embedded_site: String,
    pub allowed: bool,
}

pub struct EntryToggleButton {
    props: EntryToggleProps,
    hovered: bool,
    pressed: bool,
}

impl Component<BrowserUi> for EntryToggleButton {
    type Props = EntryToggleProps;

    fn create(props: &EntryToggleProps, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            props: props.clone(),
            hovered: false,
            pressed: false,
        }
    }

    fn set_props(&mut self, props: &EntryToggleProps, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.props != *props {
            self.props = props.clone();
            ctx.request_paint();
        }
    }
}

impl View<BrowserUi> for EntryToggleButton {
    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        let rect = RectF::from_size(ctx.size());
        let (text, theme) = ctx.text_and_theme();
        let rrect = RRectF::uniform(rect, rect.height / 2.0);
        if self.hovered {
            list.push(
                PaintOp::DrawRRect {
                    rrect,
                    flags: PaintFlags::fill(theme.color(ColorToken::BubbleRowHover)),
                },
                Some(rect),
            );
        }
        let accent = if self.props.allowed {
            theme.color(ColorToken::BubbleAccent)
        } else {
            theme.color(ColorToken::PopupBadge)
        };
        let border = rect.inset(0.5);
        list.push(
            PaintOp::DrawRRect {
                rrect: RRectF::uniform(border, (border.height / 2.0).max(0.0)),
                flags: PaintFlags::stroke(accent, 1.0),
            },
            Some(rect),
        );
        let label = if self.props.allowed {
            "Allowed"
        } else {
            "Blocked"
        };
        let layout = text.label(label, 11.0);
        let left = ((rect.width - layout.width()) / 2.0).round();
        let top = ((rect.height - layout.height()) / 2.0).round();
        ui::text::paint_glyphs(list, &layout, PointF::new(left, top), accent);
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
                    ctx.submit(UiMessage::SetStorageAccessAllowed {
                        embedded_site: self.props.embedded_site.clone(),
                        allowed: !self.props.allowed,
                    });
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

    fn cursor(&self, _: PointF) -> Cursor {
        Cursor::Default
    }
}

/// Small `×` button removing a stored Allow/Deny entry (resetting to `Prompt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryRemoveProps {
    pub embedded_site: String,
}

pub struct EntryRemoveButton {
    props: EntryRemoveProps,
    hovered: bool,
    pressed: bool,
}

impl Component<BrowserUi> for EntryRemoveButton {
    type Props = EntryRemoveProps;

    fn create(props: &EntryRemoveProps, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self {
            props: props.clone(),
            hovered: false,
            pressed: false,
        }
    }

    fn set_props(&mut self, props: &EntryRemoveProps, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.props != *props {
            self.props = props.clone();
            ctx.request_paint();
        }
    }
}

impl View<BrowserUi> for EntryRemoveButton {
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
        let d = 3.5;
        let color = theme.color(ColorToken::Icon);
        for (from, to) in [((-d, -d), (d, d)), ((-d, d), (d, -d))] {
            list.push_op(PaintOp::DrawLine {
                p0: PointF::new(cx + from.0, cy + from.1),
                p1: PointF::new(cx + to.0, cy + to.1),
                flags: PaintFlags::stroke(color, 1.4),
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
                    ctx.submit(UiMessage::ClearStorageAccessEntry(
                        self.props.embedded_site.clone(),
                    ));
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

    fn cursor(&self, _: PointF) -> Cursor {
        Cursor::Default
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

fn bold_label(text: &mut TextContexts, label: &str, font_size: f32) -> TextLine {
    text.label_styled(label, LabelStyle::new(font_size).bold(true))
}

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors popup_bubble::paint_faded_label helper parameters"
)]
fn paint_faded_label(
    list: &mut DisplayItemList,
    text: &mut TextContexts,
    label: &str,
    font_size: f32,
    bold: bool,
    area: RectF,
    color: Color,
    background: Color,
) {
    let layout = if bold {
        bold_label(text, label, font_size)
    } else {
        text.label(label, font_size)
    };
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
    use crate::popup_bubble::{CARD_WIDTH, PopupIndicator};
    use crate::theme::{BrowserTheme, ColorMode};

    struct NoClipboard;
    impl Clipboard for NoClipboard {
        fn read(&mut self) -> Option<String> {
            None
        }
        fn write(&mut self, _: &str) -> bool {
            false
        }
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
    fn storage_access_indicator_sits_beside_popup_indicator_in_both_layouts() {
        for layout in [UiLayout::Horizontal, UiLayout::Sidebar] {
            let mut chrome = Chrome::new(true, Box::new(NoClipboard));
            chrome.update(UiState {
                layout,
                width: 800.0,
                height: 600.0,
                url: "https://shop.example/checkout".into(),
                popup_indicator: PopupIndicator::Blocked,
                storage_access_indicator: StorageAccessIndicator::Prompting,
                ..UiState::default()
            });
            chrome.tree.layout();
            let omni = chrome.tree.absolute_bounds(chrome.omnibox).unwrap();
            let sa_btn = chrome
                .storage_access_indicator_rect()
                .expect("storage access indicator mounted");
            let pop_btn = chrome
                .popup_indicator_rect()
                .expect("popup indicator mounted");
            assert_eq!(sa_btn.size(), SizeF::new(24.0, 24.0));
            assert!(
                sa_btn.x >= omni.x && sa_btn.right() <= pop_btn.x,
                "storage access icon sits cleanly left of popup icon inside omnibox in {layout:?}"
            );
            assert_eq!(chrome.tree.cursor(center(sa_btn)), Cursor::Default);

            // Clicking emits ToggleStorageAccessBubble without focusing omnibox.
            click(&mut chrome.tree, center(sa_btn));
            assert!(!chrome.omnibox_focused());
            assert_eq!(
                chrome.tree.take_messages(),
                [UiMessage::ToggleStorageAccessBubble]
            );

            // Prompting state paints accent notification dot; Active state omits it.
            let frame_prompting = chrome.tree.paint().unwrap();
            let accent = BrowserTheme::light().color(ColorToken::BubbleAccent);
            assert!(
                frame_prompting.layers[0]
                    .display_list
                    .ops()
                    .iter()
                    .any(|op| {
                        matches!(op, PaintOp::DrawRRect { flags, .. } if flags.color == accent)
                    })
            );

            chrome.update(UiState {
                layout,
                width: 800.0,
                height: 600.0,
                url: "https://shop.example/checkout".into(),
                popup_indicator: PopupIndicator::Blocked,
                storage_access_indicator: StorageAccessIndicator::Active,
                ..UiState::default()
            });
            let frame_active = chrome.tree.paint().unwrap();
            assert!(!frame_active.layers[0].display_list.ops().iter().any(|op| {
                matches!(op, PaintOp::DrawRRect { flags, .. } if flags.color == accent)
            }));
            assert_eq!(chrome.tree.stale_views(), []);
        }
    }

    #[test]
    fn bubble_handles_prompt_buttons_manage_entries_hit_test_and_dark_mode() {
        let mut chrome = Chrome::new(true, Box::new(NoClipboard));
        let bubble_state = StorageAccessBubbleState {
            top_level_site: "https://shop.example".into(),
            pending: Some("https://idp.example".into()),
            entries: vec![
                StorageAccessGrantEntry {
                    embedded_site: "https://sso.example".into(),
                    allowed: true,
                },
                StorageAccessGrantEntry {
                    embedded_site: "https://ads.example".into(),
                    allowed: false,
                },
            ],
            card_origin: PointF::new(470.0, 70.0),
            card_max_height: 300.0,
        };
        chrome.update(UiState {
            width: 800.0,
            height: 600.0,
            storage_access_indicator: StorageAccessIndicator::Prompting,
            storage_access_bubble: Some(bubble_state),
            ..UiState::default()
        });
        let frame = chrome.tree.paint().unwrap();
        let bubble_id = chrome
            .storage_access_bubble_view()
            .expect("storage access bubble mounted");
        let list_id = chrome
            .tree
            .find::<ScrollView>("storage-access-bubble-list")
            .expect("entries list mounted");
        assert!(chrome.tree.is_within(list_id, bubble_id));
        assert_eq!(frame.layers.len(), 3);
        assert_eq!(frame.layers[1].owner, Some(bubble_id.any()));

        let card = chrome.storage_access_bubble_card_rect().unwrap();
        assert_eq!(card.x, 470.0);
        assert_eq!(card.y, 70.0);
        assert_eq!(card.width, CARD_WIDTH);

        // Transparent shadow margin outside the card is NOT hit by the bubble.
        assert!(
            chrome
                .tree
                .hit_test(PointF::new(card.x - 4.0, card.y + 10.0))
                .is_none_or(|(id, _)| !chrome.tree.is_within(id, bubble_id))
        );

        let allow_btn = chrome
            .tree
            .find::<PromptActionButton>("storage-access-allow-btn")
            .unwrap();
        let block_btn = chrome
            .tree
            .find::<PromptActionButton>("storage-access-block-btn")
            .unwrap();
        let rows = chrome.tree.children(list_id).to_vec();
        let row0_children = chrome.tree.children(rows[0]).to_vec();
        let row1_children = chrome.tree.children(rows[1]).to_vec();
        let toggle_0 = row0_children[1];
        let remove_1 = row1_children[2];
        let close_btn = chrome
            .tree
            .find::<BubbleCloseButton>("storage-access-bubble-close")
            .unwrap();

        let allow_pos = center(chrome.tree.absolute_bounds(allow_btn).unwrap());
        let block_pos = center(chrome.tree.absolute_bounds(block_btn).unwrap());
        let toggle_pos = center(chrome.tree.absolute_bounds(toggle_0).unwrap());
        let remove_pos = center(chrome.tree.absolute_bounds(remove_1).unwrap());
        let close_pos = center(chrome.tree.absolute_bounds(close_btn).unwrap());
        click(&mut chrome.tree, allow_pos);
        click(&mut chrome.tree, block_pos);
        click(&mut chrome.tree, toggle_pos);
        click(&mut chrome.tree, remove_pos);
        click(&mut chrome.tree, close_pos);
        assert_eq!(
            chrome.tree.take_messages(),
            [
                UiMessage::RespondStorageAccess(StorageAccessPromptResponse::Allow),
                UiMessage::RespondStorageAccess(StorageAccessPromptResponse::Deny),
                UiMessage::SetStorageAccessAllowed {
                    embedded_site: "https://sso.example".into(),
                    allowed: false,
                },
                UiMessage::ClearStorageAccessEntry("https://ads.example".into()),
                UiMessage::CloseStorageAccessBubble,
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
    }
}
