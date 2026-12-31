//! Floating exit hint bubble shown briefly when entering tab fullscreen
//! (Chromium's `ExclusiveAccessBubbleViews` / `SubtleNotificationView`).
//!
//! Mounted as an out-of-flow (`Position::Absolute`) root-level overlay with
//! `paints_to_layer() == true` so `BrowserView` composites it above the
//! fullscreen `Layer::Surface`, while `hit_test() == false` ensures clicks and
//! hover pass straight through to the web page underneath.

use std::time::Duration;

use compositor_paint::{DisplayItemList, PaintFlags, PaintOp};
use gfx::{Color, PointF, RRectF, RectF, SizeF};
use ui::taffy::prelude::{auto, length};
use ui::taffy::{
    AlignItems, AvailableSpace, Display, FlexDirection, JustifyContent, Position, Rect, Size, Style,
};
use ui::{
    Component, CreateCtx, Element, EventCtx, LayerAway, LayerTransition, MeasureCtx, PaintCtx,
    TextContexts, TextLine, View,
};

use crate::chrome::BrowserUi;
use crate::theme::{ColorToken, motion};

/// How long the fullscreen exit hint remains visible before auto-hiding.
pub const DURATION: Duration = Duration::from_secs(3);

/// Transparent margin around the visible pill inside [`FullscreenBubble`]'s own
/// layer so its drop shadow is never clipped by the layer's bounds.
pub const SHADOW_MARGIN: f32 = 12.0;

/// Distance from the top of the window to the top of the visible pill, CSS px.
pub const TOP_MARGIN: f32 = 16.0;

/// Minimum horizontal distance between the visible pill and the window edges on
/// narrow windows, CSS px.
pub const SIDE_MARGIN: f32 = 8.0;

const FONT_SIZE: f32 = 13.0;
const PILL_PADDING_X: f32 = 16.0;
const PILL_PADDING_Y: f32 = 10.0;
const PILL_RADIUS: f32 = 20.0;
const KEYCAP_PADDING_X: f32 = 6.0;
const KEYCAP_PADDING_Y: f32 = 2.0;
const KEYCAP_RADIUS: f32 = 4.0;
const KEY_GAP: f32 = 4.0;
const SHADOW_COLOR: Color = Color::rgba(0, 0, 0, 72);

const PREFIX_TEXT: &str = "Press";
const KEY_TEXT: &str = "Esc";
const SUFFIX_TEXT: &str = "to exit full screen";

/// Props for [`FullscreenBubble`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FullscreenBubbleProps {
    /// Current window width in CSS px, used to clamp the pill inside narrow
    /// windows while preserving [`SIDE_MARGIN`] on both sides.
    pub window_width: f32,
}

/// Builds the floating `Position::Absolute` exit hint overlay to mount as a
/// child of `Chrome`'s root container.
pub fn describe_bubble(window_width: f32) -> Element<BrowserUi> {
    Element::container()
        .name("fullscreen-bubble-overlay")
        .style(Style {
            position: Position::Absolute,
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::CENTER,
            align_items: AlignItems::FLEX_START,
            inset: Rect {
                left: length(0.0),
                top: length(TOP_MARGIN - SHADOW_MARGIN),
                right: auto(),
                bottom: auto(),
            },
            size: Size {
                width: length(window_width.max(0.0)),
                height: auto(),
            },
            ..Style::default()
        })
        .child(
            Element::new::<FullscreenBubble>(FullscreenBubbleProps { window_width })
                .name("fullscreen-bubble")
                .style(Style {
                    flex_shrink: 0.0,
                    ..Style::default()
                }),
        )
}

struct MeasuredParts {
    prefix: TextLine,
    key: TextLine,
    suffix: TextLine,
    keycap_size: SizeF,
    natural_pill_size: SizeF,
}

impl MeasuredParts {
    fn measure(text: &mut TextContexts) -> Self {
        let prefix = text.label(PREFIX_TEXT, FONT_SIZE);
        let key = text.label(KEY_TEXT, FONT_SIZE);
        let suffix = text.label(SUFFIX_TEXT, FONT_SIZE);
        let keycap_width = key.width().ceil() + 2.0 * KEYCAP_PADDING_X;
        let keycap_height = key.height() + 2.0 * KEYCAP_PADDING_Y;
        let content_width =
            prefix.width().ceil() + KEY_GAP + keycap_width + KEY_GAP + suffix.width().ceil();
        let content_height = prefix.height().max(suffix.height()).max(keycap_height);
        let natural_pill_size = SizeF::new(
            content_width + 2.0 * PILL_PADDING_X,
            content_height + 2.0 * PILL_PADDING_Y,
        );
        Self {
            prefix,
            key,
            suffix,
            keycap_size: SizeF::new(keycap_width, keycap_height),
            natural_pill_size,
        }
    }
}

/// Non-interactive pill showing `Press [Esc] to exit full screen` in its own
/// layer (`paints_to_layer() == true`, `hit_test() == false`), which fades in
/// and out.
pub struct FullscreenBubble {
    props: FullscreenBubbleProps,
}

impl FullscreenBubble {
    /// Visible pill bounds inside the view's own layer coordinates (excluding
    /// transparent outer shadow padding).
    pub fn pill_rect(size: SizeF) -> RectF {
        RectF::from_size(size).inset(SHADOW_MARGIN)
    }
}

impl Component<BrowserUi> for FullscreenBubble {
    type Props = FullscreenBubbleProps;

    fn create(props: &FullscreenBubbleProps, _: &mut CreateCtx<'_, BrowserUi>) -> Self {
        Self { props: *props }
    }

    fn set_props(&mut self, props: &FullscreenBubbleProps, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.props != *props {
            self.props = *props;
            ctx.request_layout();
        }
    }
}

impl View<BrowserUi> for FullscreenBubble {
    fn measure(
        &mut self,
        ctx: &mut MeasureCtx<'_, BrowserUi>,
        _: Size<Option<f32>>,
        _: Size<AvailableSpace>,
    ) -> SizeF {
        let parts = MeasuredParts::measure(ctx.text());
        let pill_width = if self.props.window_width > 0.0 {
            let max_pill_width = (self.props.window_width - 2.0 * SIDE_MARGIN).max(0.0);
            parts.natural_pill_size.width.min(max_pill_width)
        } else {
            parts.natural_pill_size.width
        };
        SizeF::new(
            pill_width + 2.0 * SHADOW_MARGIN,
            parts.natural_pill_size.height + 2.0 * SHADOW_MARGIN,
        )
    }

    fn paints_to_layer(&self) -> bool {
        true
    }

    fn layer_transition(&self, _: SizeF) -> Option<LayerTransition> {
        let away = LayerAway {
            opacity: Some((0.0, motion::FADE)),
            ..LayerAway::default()
        };
        Some(LayerTransition {
            enter: away,
            exit: away,
            scale_origin: PointF::default(),
        })
    }

    fn hit_test(&self, _: PointF) -> bool {
        false
    }

    fn paint(&mut self, ctx: &mut PaintCtx<'_, BrowserUi>, list: &mut DisplayItemList) {
        let pill = Self::pill_rect(ctx.size());
        if pill.is_empty() {
            return;
        }
        let (text, theme) = ctx.text_and_theme();
        let parts = MeasuredParts::measure(text);
        let radius = PILL_RADIUS.min(pill.height / 2.0);
        let rrect = RRectF::uniform(pill, radius);

        let shadow_flags = PaintFlags {
            blur: 4.0,
            ..PaintFlags::fill(SHADOW_COLOR)
        };
        list.push_op(PaintOp::DrawShadow {
            shape: RRectF::uniform(pill.offset(0.0, 2.0), radius),
            hole: None,
            clip: rrect,
            inside: false,
            flags: shadow_flags,
        });
        list.push(
            PaintOp::DrawRRect {
                rrect,
                flags: PaintFlags::fill(theme.color(ColorToken::FullscreenBubbleBackground)),
            },
            Some(pill),
        );
        let border = pill.inset(0.5);
        list.push(
            PaintOp::DrawRRect {
                rrect: RRectF::uniform(border, (radius - 0.5).max(0.0)),
                flags: PaintFlags::stroke(theme.color(ColorToken::FullscreenBubbleBorder), 1.0),
            },
            Some(pill),
        );

        let text_color = theme.color(ColorToken::FullscreenBubbleText);
        let clip_pad = (PILL_PADDING_X * 0.5).min(pill.width * 0.5);
        let clip_rect = RectF::new(
            pill.x + clip_pad,
            pill.y,
            (pill.width - 2.0 * clip_pad).max(0.0),
            pill.height,
        );
        list.push_op(PaintOp::Save);
        list.push_op(PaintOp::ClipRect {
            rect: clip_rect,
            anti_alias: false,
        });

        let mut x = pill.x + PILL_PADDING_X;
        let prefix_y = pill.y + ((pill.height - parts.prefix.height()) / 2.0).round();
        ui::text::paint_glyphs(list, &parts.prefix, PointF::new(x, prefix_y), text_color);
        x += parts.prefix.width().ceil() + KEY_GAP;

        let keycap_y = pill.y + ((pill.height - parts.keycap_size.height) / 2.0).round();
        let keycap = RectF::new(
            x,
            keycap_y,
            parts.keycap_size.width,
            parts.keycap_size.height,
        );
        let keycap_rrect = RRectF::uniform(keycap, KEYCAP_RADIUS);
        list.push(
            PaintOp::DrawRRect {
                rrect: keycap_rrect,
                flags: PaintFlags::fill(theme.color(ColorToken::FullscreenBubbleKeyBackground)),
            },
            Some(keycap),
        );
        let keycap_border = keycap.inset(0.5);
        list.push(
            PaintOp::DrawRRect {
                rrect: RRectF::uniform(keycap_border, (KEYCAP_RADIUS - 0.5).max(0.0)),
                flags: PaintFlags::stroke(theme.color(ColorToken::FullscreenBubbleKeyBorder), 1.0),
            },
            Some(keycap),
        );
        let key_x = keycap.x + ((keycap.width - parts.key.width()) / 2.0).round();
        let key_y = keycap.y + ((keycap.height - parts.key.height()) / 2.0).round();
        ui::text::paint_glyphs(list, &parts.key, PointF::new(key_x, key_y), text_color);
        x += keycap.width + KEY_GAP;

        let suffix_y = pill.y + ((pill.height - parts.suffix.height()) / 2.0).round();
        ui::text::paint_glyphs(list, &parts.suffix, PointF::new(x, suffix_y), text_color);

        list.push_op(PaintOp::Restore);
    }
}

#[cfg(test)]
mod tests {
    use ui::Clipboard;

    use super::*;
    use crate::chrome::{Chrome, UiLayout, UiState};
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

    #[test]
    fn bubble_centers_at_top_in_both_layouts_clamps_narrow_window_and_passes_hit_tests() {
        for layout in [UiLayout::Horizontal, UiLayout::Sidebar] {
            let mut chrome = Chrome::new(true, Box::new(NoClipboard));
            chrome.update(UiState {
                layout,
                width: 1024.0,
                height: 768.0,
                fullscreen: true,
                fullscreen_bubble: true,
                ..UiState::default()
            });
            let frame = chrome.tree.paint().unwrap();
            let bubble_id = chrome
                .fullscreen_bubble_view()
                .expect("fullscreen bubble mounted");
            assert_eq!(frame.layers.len(), 2);
            assert_eq!(frame.layers[1].owner, Some(bubble_id.any()));

            let pill = chrome
                .fullscreen_bubble_pill_rect()
                .expect("pill rect computed");
            assert_eq!(pill.y, TOP_MARGIN);
            assert!(
                pill.height >= 34.0 && pill.height <= 44.0,
                "unexpected pill height {} in {layout:?}",
                pill.height
            );
            let center_x = pill.x + pill.width / 2.0;
            assert!(
                (center_x - 512.0).abs() <= 1.0,
                "expected centered around 512, got {center_x} ({pill:?}) in {layout:?}"
            );

            // Pointer hit-testing passes straight through the pill.
            let pill_center = PointF::new(center_x, pill.y + pill.height / 2.0);
            assert!(
                chrome
                    .tree
                    .hit_test(pill_center)
                    .is_none_or(|(id, _)| !chrome.tree.is_within(id, bubble_id)),
                "fullscreen bubble must not intercept pointer hits in {layout:?}"
            );

            // Light and dark themes paint with the exact same dark fill color.
            let expected_bg = BrowserTheme::light().color(ColorToken::FullscreenBubbleBackground);
            let expected_key_border =
                BrowserTheme::light().color(ColorToken::FullscreenBubbleKeyBorder);
            let has_colors = |ops: &[PaintOp]| {
                ops.iter().any(|op| {
                    matches!(op, PaintOp::DrawRRect { flags, .. } if flags.color == expected_bg)
                }) && ops.iter().any(|op| {
                    matches!(op, PaintOp::DrawRRect { flags, .. } if flags.color == expected_key_border)
                })
            };
            assert!(has_colors(frame.layers[1].display_list.ops()));
            chrome.set_color_mode(ColorMode::Dark);
            let dark_frame = chrome.tree.paint().unwrap();
            assert!(has_colors(dark_frame.layers[1].display_list.ops()));

            // Narrow window clamps visible pill within 8px margins on both sides.
            chrome.update(UiState {
                layout,
                width: 180.0,
                height: 400.0,
                fullscreen: true,
                fullscreen_bubble: true,
                ..UiState::default()
            });
            chrome.tree.paint();
            let narrow = chrome.fullscreen_bubble_pill_rect().unwrap();
            assert!(
                (narrow.x - SIDE_MARGIN).abs() <= 1.0,
                "narrow pill left {} should clamp to {SIDE_MARGIN} in {layout:?}",
                narrow.x
            );
            assert!(
                (narrow.right() - (180.0 - SIDE_MARGIN)).abs() <= 1.0,
                "narrow pill right {} should clamp to {} in {layout:?}",
                narrow.right(),
                180.0 - SIDE_MARGIN
            );
            assert_eq!(chrome.tree.stale_views(), []);
        }
    }
}
