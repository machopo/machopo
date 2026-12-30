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
use l10n::{Part, UiStrings};
use ui::taffy::prelude::{auto, length};
use ui::taffy::{
    AlignItems, AvailableSpace, Display, FlexDirection, JustifyContent, Position, Rect, Size, Style,
};
use ui::{
    Component, CreateCtx, Element, EventCtx, LayerAway, LayerTransition, MeasureCtx, PaintCtx,
    TextContexts, TextLine, View,
};

use crate::chrome::BrowserUi;
use crate::theme::{BrowserTheme, ColorToken, motion};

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

/// The key that ends full screen, as it is written on keyboards.
const EXIT_KEY: &str = "Esc";

/// Props for [`FullscreenBubble`].
#[derive(Debug, Clone, PartialEq)]
pub struct FullscreenBubbleProps {
    /// What it says, in order: a key is drawn as one.
    pub hint: Vec<Part>,
    /// Current window width in CSS px, used to clamp the pill inside narrow
    /// windows while preserving [`SIDE_MARGIN`] on both sides.
    pub window_width: f32,
}

/// Builds the floating `Position::Absolute` exit hint overlay to mount as a
/// child of `Chrome`'s root container.
pub fn describe_bubble(window_width: f32, strings: &mut UiStrings) -> Element<BrowserUi> {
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
            Element::new::<FullscreenBubble>(FullscreenBubbleProps {
                hint: strings.fullscreen_exit(EXIT_KEY),
                window_width,
            })
            .name("fullscreen-bubble")
            .style(Style {
                flex_shrink: 0.0,
                ..Style::default()
            }),
        )
}

/// A stretch of the hint, laid out.
struct Piece {
    line: TextLine,
    is_key: bool,
}

impl Piece {
    fn size(&self) -> SizeF {
        let text = SizeF::new(self.line.width().ceil(), self.line.height());
        if self.is_key {
            SizeF::new(
                text.width + 2.0 * KEYCAP_PADDING_X,
                text.height + 2.0 * KEYCAP_PADDING_Y,
            )
        } else {
            text
        }
    }
}

/// `hint`, one piece after another, [`KEY_GAP`] apart: whether its sentence
/// has spaces around the key is its language's, how far off the key is
/// drawn isn't.
fn pieces(hint: &[Part], text: &mut TextContexts) -> Vec<Piece> {
    hint.iter()
        .filter_map(|part| {
            let (words, is_key) = match part {
                Part::Text(words) => (words.trim(), false),
                Part::Key(words) => (words.as_str(), true),
            };
            (!words.is_empty()).then(|| Piece {
                line: text.label(words, FONT_SIZE),
                is_key,
            })
        })
        .collect()
}

/// The size of the pill that has all of `pieces` in it.
fn natural_pill_size(pieces: &[Piece]) -> SizeF {
    let sizes = pieces.iter().map(Piece::size);
    let width: f32 = sizes.clone().map(|size| size.width + KEY_GAP).sum();
    let height = sizes.map(|size| size.height).fold(0.0, f32::max);
    SizeF::new(
        (width - KEY_GAP).max(0.0) + 2.0 * PILL_PADDING_X,
        height + 2.0 * PILL_PADDING_Y,
    )
}

/// Non-interactive pill showing the hint (`Press [Esc] to exit full screen`) in
/// its own layer (`paints_to_layer() == true`, `hit_test() == false`), which
/// fades in and out.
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
        Self {
            props: props.clone(),
        }
    }

    fn set_props(&mut self, props: &FullscreenBubbleProps, ctx: &mut EventCtx<'_, BrowserUi>) {
        if self.props != *props {
            self.props = props.clone();
            ctx.request_layout();
            ctx.request_paint();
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
        let natural = natural_pill_size(&pieces(&self.props.hint, ctx.text()));
        let pill_width = if self.props.window_width > 0.0 {
            let max_pill_width = (self.props.window_width - 2.0 * SIDE_MARGIN).max(0.0);
            natural.width.min(max_pill_width)
        } else {
            natural.width
        };
        SizeF::new(
            pill_width + 2.0 * SHADOW_MARGIN,
            natural.height + 2.0 * SHADOW_MARGIN,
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
        let pieces = pieces(&self.props.hint, text);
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
        for piece in &pieces {
            let size = piece.size();
            let top = |height: f32| pill.y + ((pill.height - height) / 2.0).round();
            let mut at = PointF::new(x, top(piece.line.height()));
            if piece.is_key {
                let keycap = RectF::new(x, top(size.height), size.width, size.height);
                paint_keycap(list, keycap, theme);
                at = PointF::new(
                    keycap.x + ((keycap.width - piece.line.width()) / 2.0).round(),
                    keycap.y + ((keycap.height - piece.line.height()) / 2.0).round(),
                );
            }
            ui::text::paint_glyphs(list, &piece.line, at, text_color);
            x += size.width + KEY_GAP;
        }

        list.push_op(PaintOp::Restore);
    }
}

/// What is behind a key's name, so that it looks like the key.
fn paint_keycap(list: &mut DisplayItemList, keycap: RectF, theme: &BrowserTheme) {
    list.push(
        PaintOp::DrawRRect {
            rrect: RRectF::uniform(keycap, KEYCAP_RADIUS),
            flags: PaintFlags::fill(theme.color(ColorToken::FullscreenBubbleKeyBackground)),
        },
        Some(keycap),
    );
    list.push(
        PaintOp::DrawRRect {
            rrect: RRectF::uniform(keycap.inset(0.5), (KEYCAP_RADIUS - 0.5).max(0.0)),
            flags: PaintFlags::stroke(theme.color(ColorToken::FullscreenBubbleKeyBorder), 1.0),
        },
        Some(keycap),
    );
}

#[cfg(test)]
mod tests {
    use ui::Clipboard;

    use super::*;
    use crate::chrome::{Chrome, UiLayout, UiState};
    use crate::theme::ColorMode;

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

    #[test]
    fn the_spaces_around_a_key_are_no_part_of_the_hint_s_width() {
        let mut text = TextContexts::new(true);
        let mut size = |before: &str, after: &str| {
            let text_part = |words: &str| Part::Text(words.to_owned());
            let hint = [text_part(before), Part::Key("Esc".into()), text_part(after)];
            natural_pill_size(&pieces(&hint, &mut text))
        };
        let spaced = size("Press ", " now");
        assert_eq!(size("Press", "now"), spaced);
        // Nothing before it, and no gap for that.
        assert!(size("", "now").width < spaced.width - KEY_GAP);
        assert_eq!(size("", "now"), size(" ", "now"));
    }

    /// Before all of the sentence, after it or in it.
    #[test]
    fn the_key_is_where_the_language_has_it() {
        let key_color = BrowserTheme::light().color(ColorToken::FullscreenBubbleKeyBackground);
        for locale in l10n::LOCALES_WITH_STRINGS.iter().chain(&["en-XA"]) {
            let locale: l10n::Locale = locale.parse().unwrap();
            let hint = UiStrings::new(&locale).fullscreen_exit(EXIT_KEY);
            let is_key = |part: &Part| matches!(part, Part::Key(_));
            let before = hint.iter().position(is_key).unwrap();

            let mut chrome = Chrome::new(true, Box::new(NoClipboard));
            chrome.set_application_locale(&locale);
            chrome.update(UiState {
                width: 1024.0,
                height: 768.0,
                fullscreen: true,
                fullscreen_bubble: true,
                ..UiState::default()
            });
            let frame = chrome.tree.paint().unwrap();
            let ops = frame.layers[1].display_list.ops();
            let keycaps: Vec<RectF> = ops
                .iter()
                .filter_map(|op| match op {
                    PaintOp::DrawRRect { rrect, flags } if flags.color == key_color => {
                        Some(rrect.rect)
                    }
                    _ => None,
                })
                .collect();
            let [keycap] = keycaps[..] else {
                panic!("{locale}: {keycaps:?}");
            };
            let runs = |ops: &[PaintOp]| {
                let runs = ops.iter().filter_map(|op| match op {
                    PaintOp::DrawGlyphs {
                        glyphs, positions, ..
                    } => Some((glyphs.to_vec(), positions.first()?.x, positions.last()?.x)),
                    _ => None,
                });
                runs.collect::<Vec<_>>()
            };
            let texts = runs(ops);
            // What is on each side of the key is what the sentence has there.
            // (The marks around the key's name are runs too, on the key.)
            let drawn = |parts: &[Part]| {
                let mut list = DisplayItemList::new();
                for piece in pieces(parts, &mut TextContexts::new(true)) {
                    ui::text::paint_glyphs(&mut list, &piece.line, PointF::default(), key_color);
                }
                runs(list.ops())
                    .into_iter()
                    .flat_map(|(glyphs, ..)| glyphs)
                    .collect::<Vec<_>>()
            };
            let (mut left, mut right) = (Vec::new(), Vec::new());
            for (glyphs, first, last) in &texts {
                if *last < keycap.x {
                    left.extend_from_slice(glyphs);
                } else if *first >= keycap.right() + KEY_GAP {
                    right.extend_from_slice(glyphs);
                } else {
                    let on_key = *first > keycap.x && *last < keycap.right();
                    assert!(on_key, "{locale}: {first} to {last}, {keycap:?}");
                }
            }
            assert_eq!(left, drawn(&hint[..before]), "{locale}");
            assert_eq!(right, drawn(&hint[before + 1..]), "{locale}");
            // All of it in the pill.
            let layer = chrome
                .tree
                .absolute_bounds(chrome.fullscreen_bubble_view().unwrap());
            let pill = FullscreenBubble::pill_rect(layer.unwrap().size());
            let end = texts
                .iter()
                .map(|(.., last)| *last)
                .fold(keycap.right(), f32::max);
            let start = texts
                .iter()
                .map(|(_, first, _)| *first)
                .fold(keycap.x, f32::min);
            assert_eq!(start, pill.x + PILL_PADDING_X, "{locale}");
            assert!(end <= pill.right() - PILL_PADDING_X, "{locale}");
        }
    }
}
