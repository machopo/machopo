//! A range `<input>` worked with the mouse (Blink's
//! `RangeInputType::HandleMouseDownEvent` and `SliderThumbElement`), and
//! which of its arrow keys go up. A press on its track brings the thumb
//! there, one on the thumb leaves it where it is; either has the thumb
//! follow the pointer until the release, wherever that goes: the thumb
//! captures it, so the page sees the moves, the release and the click at
//! the range. `input` at each value on the way, `change` at the end if it
//! isn't the one from before.
//!
//! All of it goes by the range's writing direction, as its layout does.

use computed_style::{WritingDirectionMode, WritingMode};
use dom::{MOUSE_POINTER_ID, NodeRef, NodeRoot, RangeKey};
use elise::Gc;
use gfx::{BlockBox, PointF, RectF};

use crate::ApiCx;
use crate::typed::ScriptHost;

/// A range whose thumb the primary button holds.
pub(crate) struct Slider {
    range: NodeRoot,
    thumb: NodeRoot,
    /// The media element that waits for the release to play on.
    waits: Option<NodeRoot>,
}

/// A press of the primary button on `target` (its `mousedown` not
/// canceled), at `point`: of a range that isn't disabled, its thumb is held
/// from now on.
pub(crate) fn pressed<H: ScriptHost>(
    host: &mut H,
    target: &NodeRoot,
    point: PointF,
) -> Option<Slider> {
    let (mut slider, on_thumb) = host.mutate(|cx| {
        let target = target.get(cx.gc);
        let (range, thumb) = cx
            .slider_at(target)
            .filter(|&(range, _)| !cx.is_disabled_form_control(range))?;
        // The page may have taken it out by now.
        cx.set_pointer_capture(thumb, MOUSE_POINTER_ID).ok()?;
        let slider = Slider {
            range: cx.root(range),
            thumb: cx.root(thumb),
            waits: None,
        };
        Some((slider, Gc::ptr_eq(target, thumb)))
    })?;
    slider.waits = crate::media_controls::scrubs(host, &slider.range);
    if !on_thumb {
        slide_to(host, &slider, point);
    }
    Some(slider)
}

/// The pointer moved to `point`, the button down and the `mousemove` not
/// canceled. False if the thumb isn't held any more: the range has been
/// disabled or taken out, or the page gave the pointer to another element.
pub(crate) fn moved<H: ScriptHost>(host: &mut H, slider: &Slider, point: PointF) -> bool {
    let held = host.read(|cx| {
        cx.has_pointer_capture(slider.thumb.get(cx.gc), MOUSE_POINTER_ID)
            && !cx.is_disabled_form_control(slider.range.get(cx.gc))
    });
    if held {
        slide_to(host, slider, point);
    }
    held
}

/// The thumb isn't held any more: `change`, if the value isn't the one from
/// before the press.
pub(crate) fn released<H: ScriptHost>(host: &mut H, slider: &Slider) {
    host.mutate(|cx| {
        // It may have lost the pointer before.
        let _ = cx.release_pointer_capture(slider.thumb.get(cx.gc), MOUSE_POINTER_ID);
    });
    crate::editing::commit(host, &slider.range);
    if let Some(element) = &slider.waits {
        crate::media_controls::scrubbed(host, element);
    }
}

/// The value where the middle of the thumb is at `point`, or as near as it
/// gets (Blink's `SliderThumbElement::SetPositionFromPoint`).
fn slide_to<H: ScriptHost>(host: &mut H, slider: &Slider, point: PointF) {
    let changed = host.mutate(|cx| {
        let range = slider.range.get(cx.gc);
        let proportion = proportion_at(cx, range, slider.thumb.get(cx.gc), point)?;
        let value = cx.range_value_at(range, proportion)?;
        let before = cx.input_value(range);
        let _ = cx.set_input_value(range, &value);
        cx.note_edit(range, before);
        Some(())
    });
    if changed.is_some() {
        crate::editing::fire_plain_input(host, &slider.range);
    }
}

/// How far along its track `range`'s `thumb` is, from 0 to 1, with its
/// middle at `point`. None without a box.
fn proportion_at<'gc>(
    cx: &ApiCx<'_, 'gc>,
    range: NodeRef<'gc>,
    thumb: NodeRef<'gc>,
    point: PointF,
) -> Option<f64> {
    let track = cx.parent(thumb)?;
    cx.with_layout(range, |layout| {
        let direction = layout.computed_style(cx, range)?.writing_direction();
        let track_rect =
            crate::geometry::bounding_rect(&crate::geometry::client_rects_in(cx, layout, track));
        let track = layout.element_box(cx.node_id(track))?;
        let thumb = layout.element_box(cx.node_id(thumb))?;
        // In the track's own px: its rect is as transforms leave it.
        let scale = |own: f32, shown: f32| if shown > 0.0 { own / shown } else { 0.0 };
        let point = PointF::new(
            (point.x - track_rect.x) * scale(track.border_box.width, track_rect.width),
            (point.y - track_rect.y) * scale(track.border_box.height, track_rect.height),
        );
        Some(proportion(
            direction,
            Track {
                size: track.border_box,
                block: track.block?,
            },
            Thumb {
                size: thumb.border_box,
                margin: thumb.block?.margin,
            },
            point,
        ))
    })?
}

struct Track {
    size: RectF,
    block: BlockBox,
}

struct Thumb {
    size: RectF,
    /// Top, right, bottom, left.
    margin: [f32; 4],
}

/// How far along `track` `thumb` is with its middle at `point`, which is
/// from the track's border box's corner.
fn proportion(direction: WritingDirectionMode, track: Track, thumb: Thumb, point: PointF) -> f64 {
    // The top, right, bottom and left of a box, as its start and its end
    // along the axis the thumb goes.
    let along = |[top, right, bottom, left]: [f32; 4]| {
        if direction.is_horizontal() {
            (left, right)
        } else {
            (top, bottom)
        }
    };
    let (length, thumb_length, at) = if direction.is_horizontal() {
        (track.size.width, thumb.size.width, point.x)
    } else {
        (track.size.height, thumb.size.height, point.y)
    };
    let border = along(track.block.border);
    let padding = along(track.block.padding);
    let margin = along(thumb.margin);
    let start = border.0 + padding.0 + margin.0;
    let end = border.1 + padding.1 + margin.1;
    let room = length - start - end - thumb_length;
    if room <= 0.0 {
        return 0.0;
    }
    let ratio = f64::from(((at - start - thumb_length / 2.0) / room).clamp(0.0, 1.0));
    if direction.is_flipped_inlines() {
        1.0 - ratio
    } else {
        ratio
    }
}

/// What the arrow key `key` does to `range`: towards the end of its track
/// and over its line is up, towards the start and under it is down (Blink's
/// `RangeInputType::HandleKeydownEvent`).
pub(crate) fn arrow_key<'gc>(
    cx: &ApiCx<'_, 'gc>,
    range: NodeRef<'gc>,
    key: &str,
) -> Option<RangeKey> {
    // Not laid out for another key.
    if !key.starts_with("Arrow") {
        return None;
    }
    let direction = cx
        .with_layout(range, |layout| layout.computed_style(cx, range))
        .flatten()
        .map(|style| style.writing_direction())
        .unwrap_or_default();
    arrow_in(direction, key)
}

fn arrow_in(direction: WritingDirectionMode, key: &str) -> Option<RangeKey> {
    let (mut end, mut start) = if direction.is_horizontal() {
        ("ArrowRight", "ArrowLeft")
    } else {
        ("ArrowDown", "ArrowUp")
    };
    if direction.is_flipped_inlines() {
        std::mem::swap(&mut start, &mut end);
    }
    let (over, under) = match direction.writing_mode {
        WritingMode::HorizontalTb => ("ArrowUp", "ArrowDown"),
        WritingMode::VerticalRl | WritingMode::VerticalLr | WritingMode::SidewaysRl => {
            ("ArrowRight", "ArrowLeft")
        }
        WritingMode::SidewaysLr => ("ArrowLeft", "ArrowRight"),
    };
    if key == end || key == over {
        Some(RangeKey::Up)
    } else if key == start || key == under {
        Some(RangeKey::Down)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use computed_style::Direction;

    use super::*;

    const LTR: WritingDirectionMode =
        WritingDirectionMode::new(WritingMode::HorizontalTb, Direction::Ltr);
    const RTL: WritingDirectionMode =
        WritingDirectionMode::new(WritingMode::HorizontalTb, Direction::Rtl);

    fn vertical(writing_mode: WritingMode, direction: Direction) -> WritingDirectionMode {
        WritingDirectionMode::new(writing_mode, direction)
    }

    /// A track 129px long and a thumb of 16px, neither with anything around
    /// it but what is given (top, right, bottom, left).
    fn at(direction: WritingDirectionMode, around: [[f32; 4]; 3], point: PointF) -> f64 {
        let size = |long: f32, across: f32| {
            if direction.is_horizontal() {
                RectF::new(0.0, 0.0, long, across)
            } else {
                RectF::new(0.0, 0.0, across, long)
            }
        };
        let [border, padding, margin] = around;
        let none = [0.0; 4];
        proportion(
            direction,
            Track {
                size: size(129.0, 16.0),
                block: BlockBox {
                    border,
                    padding,
                    margin: none,
                    inset: none,
                    scroll: None,
                },
            },
            Thumb {
                size: size(16.0, 16.0),
                margin,
            },
            point,
        )
    }

    /// The middle of the thumb goes from half of it in to half of it before
    /// the end, whichever way the track runs.
    #[test]
    fn the_thumbs_middle_is_where_the_pointer_is() {
        let none = [[0.0; 4]; 3];
        // A quarter of the 113px it has: 8 + 28.25.
        let quarter = PointF::new(36.25, 3.0);
        assert_eq!(at(LTR, none, quarter), 0.25);
        assert_eq!(at(RTL, none, quarter), 0.75);
        let quarter = PointF::new(3.0, 36.25);
        for (writing_mode, down, up) in [
            (WritingMode::VerticalLr, Direction::Ltr, Direction::Rtl),
            (WritingMode::VerticalRl, Direction::Ltr, Direction::Rtl),
            (WritingMode::SidewaysRl, Direction::Ltr, Direction::Rtl),
            (WritingMode::SidewaysLr, Direction::Rtl, Direction::Ltr),
        ] {
            assert_eq!(at(vertical(writing_mode, down), none, quarter), 0.25);
            assert_eq!(at(vertical(writing_mode, up), none, quarter), 0.75);
        }
        // No further than the ends.
        assert_eq!(at(LTR, none, PointF::new(-50.0, 0.0)), 0.0);
        assert_eq!(at(LTR, none, PointF::new(500.0, 0.0)), 1.0);
        assert_eq!(at(RTL, none, PointF::new(500.0, 0.0)), 0.0);
    }

    /// What is around the thumb and in the track isn't gone along.
    #[test]
    fn the_thumb_goes_along_the_tracks_content() {
        // 1 + 2 + 4 at the left, 8 + 16 + 32 at the right.
        let around = [
            [100.0, 8.0, 100.0, 1.0],
            [100.0, 16.0, 100.0, 2.0],
            [100.0, 32.0, 100.0, 4.0],
        ];
        // 129 - 7 - 56 - 16 = 50 to go along.
        let half = PointF::new(7.0 + 8.0 + 25.0, 0.0);
        assert_eq!(at(LTR, around, half), 0.5);
        assert_eq!(at(LTR, around, PointF::new(7.0 + 8.0, 0.0)), 0.0);
        assert_eq!(at(LTR, around, PointF::new(7.0 + 8.0 + 50.0, 0.0)), 1.0);
        let around = around.map(|[top, right, bottom, left]| [left, top, right, bottom]);
        let down = vertical(WritingMode::VerticalLr, Direction::Ltr);
        assert_eq!(at(down, around, PointF::new(0.0, 7.0 + 8.0)), 0.0);
        assert_eq!(at(down, around, PointF::new(0.0, 7.0 + 8.0 + 25.0)), 0.5);
        // No room at all.
        let around = [[0.0, 60.0, 0.0, 60.0], [0.0; 4], [0.0; 4]];
        assert_eq!(at(LTR, around, PointF::new(70.0, 0.0)), 0.0);
        assert_eq!(at(LTR, around, PointF::new(0.0, 0.0)), 0.0);
    }

    /// As Chrome's do, in each direction.
    #[test]
    fn arrows_go_by_the_writing_direction() {
        let up = |direction: WritingDirectionMode| {
            ["ArrowUp", "ArrowRight", "ArrowDown", "ArrowLeft"]
                .map(|key| arrow_in(direction, key).unwrap() == RangeKey::Up)
        };
        assert_eq!(up(LTR), [true, true, false, false]);
        assert_eq!(up(RTL), [true, false, false, true]);
        for writing_mode in [
            WritingMode::VerticalLr,
            WritingMode::VerticalRl,
            WritingMode::SidewaysRl,
        ] {
            let ltr = vertical(writing_mode, Direction::Ltr);
            assert_eq!(up(ltr), [false, true, true, false]);
            let rtl = vertical(writing_mode, Direction::Rtl);
            assert_eq!(up(rtl), [true, true, false, false]);
        }
        let ltr = vertical(WritingMode::SidewaysLr, Direction::Ltr);
        assert_eq!(up(ltr), [true, false, false, true]);
        let rtl = vertical(WritingMode::SidewaysLr, Direction::Rtl);
        assert_eq!(up(rtl), [false, false, true, true]);
        assert_eq!(arrow_in(LTR, "Home"), None);
    }
}
