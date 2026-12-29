//! A text run's decorations as Blink draws them (`TextDecorationInfo`,
//! `TextDecorationOffset` and `DecorationLinePainter`), and its shadows
//! (`TextPainter`'s `cc::DrawLooper`): each line's place, thickness and
//! style from the run's font, worked out in device pixels as Blink, which
//! lays out in them, rounds there. Blink places an ancestor's decoration
//! with the decorating box's font where it can (`InlinePaintContext`);
//! machopo with each run's own. Where the run's glyphs cross a line under or
//! over it, there is a gap in it (`text-decoration-skip-ink`).

use std::ops::Range;
use std::sync::Arc;

use compositor_paint::{Dash, DisplayItemList, ImageFilter, LayerFlags};
use compositor_paint::{LineCap, PaintFlags, PaintOp};
use computed_style::{
    AppliedTextDecoration, BoxShadow, TextDecorationSkipInk, TextDecorationStyle,
    TextDecorationThickness,
};
use gfx::{Color, Path, PointF, RectF};
use layout::{GlyphInk, TextFragment};
use smallvec::{SmallVec, smallvec};

/// Which of a decoration's lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Line {
    Under,
    Over,
    Through,
}

/// Where a run's lines go, in CSS px.
#[derive(Debug, Clone)]
pub(crate) struct Place {
    pub left: f32,
    pub width: f32,
    /// The run's baseline, at a whole device pixel.
    pub baseline: f32,
    pub selected: Option<SelectedPart>,
}

/// The part of a run that is selected.
#[derive(Debug, Clone)]
pub(crate) struct SelectedPart {
    /// Of its text node's data.
    pub chars: Range<u32>,
    /// From where to where it is painted, at whole device pixels.
    pub painted: (f32, f32),
}

/// `decoration`'s `line` on `run`, at `place`: what to draw, each with what
/// it may touch, in CSS px; `dsf` device pixels to one. Where the run's
/// glyphs are is asked of `glyph_ink`.
pub(crate) fn line_ops(
    run: &TextFragment,
    decoration: &AppliedTextDecoration,
    line: Line,
    place: &Place,
    color: Color,
    dsf: f32,
    glyph_ink: &mut GlyphInk,
) -> Vec<(PaintOp, RectF)> {
    // Device pixels, as Blink's are.
    let font_size = run.font_size() * dsf;
    let ascent = ascent(run, dsf);
    let thickness = match decoration.thickness {
        TextDecorationThickness::Auto => font_size / 10.0,
        TextDecorationThickness::FromFont if run.underline_size() > 0.0 => {
            run.underline_size() * dsf
        }
        TextDecorationThickness::FromFont => font_size / 10.0,
        TextDecorationThickness::Length(ref length) => {
            (length.resolve(run.font_size()) * dsf).round()
        }
    }
    .max(1.0);
    // From the top of the text: `TextDecorationOffset`. Then from the
    // baseline, which is at a whole pixel: what is asked of the glyphs is
    // the same wherever the run is.
    let offset = match line {
        Line::Under => underline_offset(run, decoration, thickness, dsf),
        // Above the text, its bottom edge at its top.
        Line::Over => -thickness.floor(),
        Line::Through => 2.0 * ascent / 3.0 - thickness / 2.0,
    } - ascent;
    let rect = RectF::new(
        place.left * dsf,
        place.baseline * dsf + offset,
        place.width * dsf,
        thickness,
    );
    if rect.width <= 0.0 {
        return Vec::new();
    }
    // The second line of `double`, and the wave's middle: below an
    // underline, above an overline (`ComputeLineData`).
    let apart = thickness + 1.0;
    let (double, wavy) = match line {
        Line::Under => (apart, apart),
        Line::Over => (-apart, -apart),
        Line::Through => (apart.floor(), 0.0),
    };
    let css = 1.0 / dsf;
    let within = reach(decoration.style, offset, thickness, double, wavy);
    let gaps = gaps(run, line, place, within, thickness, dsf, glyph_ink);
    match decoration.style {
        TextDecorationStyle::Solid => solid(rect, &gaps, color, css).collect(),
        TextDecorationStyle::Double => {
            let second = RectF::new(rect.x, rect.y + double, rect.width, rect.height);
            solid(rect, &gaps, color, css)
                .chain(solid(second, &gaps, color, css))
                .collect()
        }
        TextDecorationStyle::Dotted | TextDecorationStyle::Dashed => {
            stroked(rect, &gaps, decoration.style, color, css)
                .into_iter()
                .collect()
        }
        TextDecorationStyle::Wavy => wave(rect, wavy, &gaps, color, css).into_iter().collect(),
    }
}

/// From where to where a line is drawn down the page, its top at `y` (the
/// second line of `double`, or the wave's middle, that much further):
/// Blink's `DecorationLinePainter::Bounds`, before a solid one is snapped to
/// whole pixels.
fn reach(style: TextDecorationStyle, y: f32, thickness: f32, double: f32, wavy: f32) -> Range<f32> {
    match style {
        TextDecorationStyle::Solid => y..y + thickness,
        TextDecorationStyle::Double => y + double.min(0.0)..y + thickness + double.max(0.0),
        TextDecorationStyle::Dotted | TextDecorationStyle::Dashed => {
            let (middle, thickness) = (stroke_middle(y, thickness), thickness.round());
            middle - thickness / 2.0..middle + thickness / 2.0
        }
        TextDecorationStyle::Wavy => {
            let reach = Wave::of(thickness).reach;
            y + wavy + (0.5 - reach).floor()..y + wavy + (0.5 + reach).ceil()
        }
    }
}

/// A line's stretches with nothing drawn, or what is left of it, from left
/// to right in device pixels, whole ones.
type Stretches = SmallVec<[(f32, f32); 4]>;

/// The gaps in `run`'s `line`, which is drawn `within` below its baseline,
/// where its glyphs, painted at `place`, cross it (Blink's
/// `TextPainter::ClipDecorationLine`): from the glyph's leftmost there to
/// its rightmost, and as far again as the line is thick on each side. None
/// in a line through the text, or under `text-decoration-skip-ink: none`;
/// `auto` leaves it whole at some characters. A selected part and what is
/// on either side of it each have the gaps of their own glyphs only (Blink
/// paints them one by one).
fn gaps(
    run: &TextFragment,
    line: Line,
    place: &Place,
    within: Range<f32>,
    thickness: f32,
    dsf: f32,
    glyph_ink: &mut GlyphInk,
) -> Stretches {
    let mut gaps = Stretches::new();
    let skip_ink = run.style().rare_inherited.text_decoration_skip_ink;
    if line == Line::Through || skip_ink == TextDecorationSkipInk::None {
        return gaps;
    }
    // A glyph half a pixel into the line isn't in its way.
    let within = (within.start + 0.5) / dsf..(within.end - 0.5) / dsf;
    // Blink's `kDecorationClipMaxDilation`.
    let around = thickness.min(13.0);
    let every_glyph = skip_ink == TextDecorationSkipInk::All;
    let start = place.left - run.visible_start;
    let selected = place.selected.as_ref().map(|part| {
        let painted = (part.painted.0 * dsf, part.painted.1 * dsf);
        (run.visible_glyphs_of(&part.chars), painted)
    });
    run.for_each_crossing(within, every_glyph, glyph_ink, |glyph, left, right| {
        let mut left = ((start + left) * dsf - around).round();
        let mut right = ((start + right) * dsf + around).round();
        if let Some((glyphs, painted)) = &selected {
            if glyph >= glyphs.end {
                left = left.max(painted.1);
            } else if glyph >= glyphs.start {
                left = left.max(painted.0);
                right = right.min(painted.1);
            } else {
                right = right.min(painted.0);
            }
        }
        if left < right {
            gaps.push((left, right));
        }
    });
    // Mostly in order already: not where a glyph is drawn back over the
    // one before it.
    gaps.sort_by(|a, b| a.0.total_cmp(&b.0));
    gaps
}

/// What `gaps` leave of a line from `left` to `right`.
fn left_of_line(left: f32, right: f32, gaps: &[(f32, f32)]) -> Stretches {
    let mut left_of_line = Stretches::new();
    let mut at = left;
    for &(from, to) in gaps {
        if from > at {
            left_of_line.push((at, from.min(right)));
        }
        at = at.max(to);
        if at >= right {
            return left_of_line;
        }
    }
    left_of_line.push((at, right));
    left_of_line
}

/// An underline's top below the text's top (device px): the font's
/// ascent and a gap of half the thickness (at least 1, as the thickness
/// is) for `auto`, the font's underline position for `from-font`, the em
/// box's bottom for `under`; moved by `text-underline-offset`
/// (`ComputeUnderlineOffset`).
fn underline_offset(
    run: &TextFragment,
    decoration: &AppliedTextDecoration,
    thickness: f32,
    dsf: f32,
) -> f32 {
    let ascent = ascent(run, dsf);
    let moved = decoration
        .underline_offset
        .as_ref()
        .map_or(0.0, |offset| offset.resolve(run.font_size()) * dsf);
    let auto = || {
        let gap = if decoration.underline_offset.is_none() {
            (thickness / 2.0).ceil()
        } else {
            0.0
        };
        ascent + gap + moved.round()
    };
    let position = run.style().rare_inherited.text_underline_position;
    if position.under {
        // The em box's share of the descent (Blink's `EmHeightDescent`
        // normalizes the font's ascent and descent to the em).
        let em_descent =
            run.font_size() * dsf * run.descent() / (run.ascent() + run.descent()).max(1e-3);
        return (ascent + em_descent + moved).floor() + 1.0;
    }
    if position.from_font && run.underline_size() > 0.0 {
        return (ascent - run.underline_offset() * dsf + moved).round();
    }
    auto()
}

/// How far the text's top is above its baseline (device px): whole pixels,
/// as Blink's `FontMetrics` rounds a font's ascent.
fn ascent(run: &TextFragment, dsf: f32) -> f32 {
    (run.ascent() * dsf).round()
}

/// A solid line: its top at a whole device pixel, its thickness whole
/// (Blink's `SnapYAxis`), so it isn't blurred over two; its ends too, as
/// a background's (Blink lays out in device pixels, the text where they
/// meet). `rect` in device px, what is drawn in px `css` of them: what
/// `gaps` leave of it.
fn solid(
    rect: RectF,
    gaps: &[(f32, f32)],
    color: Color,
    css: f32,
) -> impl Iterator<Item = (PaintOp, RectF)> + use<> {
    let (left, right) = (rect.x.round(), (rect.x + rect.width).round());
    let (top, height) = ((rect.y + 0.5).floor(), rect.height.floor().max(1.0));
    left_of_line(left, right, gaps)
        .into_iter()
        .map(move |(left, right)| {
            let rect = scale_rect(RectF::new(left, top, right - left, height), css);
            let op = PaintOp::DrawRect {
                rect,
                flags: PaintFlags::fill(color),
            };
            (op, rect)
        })
}

/// The middle of a stroked line whose top is at `y`: a whole pixel (Blink's
/// `GetSnappedPointsForTextLine`).
fn stroke_middle(y: f32, thickness: f32) -> f32 {
    (y + (thickness / 2.0).max(0.5)).floor()
}

/// A dotted or dashed line, stroked along its middle (Blink's
/// `DrawLineAsStroke`): whole pixels across, its dashes as
/// `StyledStrokeData` sizes them; dots inset by half a dot, so the
/// round caps stay inside. The dashes are where they are without `gaps`, cut
/// at them; `None` if they leave nothing.
fn stroked(
    rect: RectF,
    gaps: &[(f32, f32)],
    style: TextDecorationStyle,
    color: Color,
    css: f32,
) -> Option<(PaintOp, RectF)> {
    let middle = stroke_middle(rect.y, rect.height);
    let (start, end) = (rect.x.trunc(), (rect.x + rect.width).trunc());
    let thickness = rect.height.round();
    let y = if thickness % 2.0 == 1.0 {
        middle + 0.5
    } else {
        middle
    };
    let dashed = style == TextDecorationStyle::Dashed || thickness <= 3.0;
    let (mut x0, mut x1) = (start, end);
    if !dashed {
        x0 += thickness / 2.0;
        x1 -= thickness / 2.0;
    }
    let mut flags = PaintFlags::stroke(color, rect.height * css);
    if let Some((intervals, cap)) = dashes(style, thickness, end - start) {
        flags.dash = Dash::new(&intervals.map(|i| i * css), 0.0);
        flags.cap = cap;
    }
    // What it is stroked over: half a pixel below what Blink says of an odd
    // one, and a clip cuts what is outside.
    let reach = thickness.max(rect.height) / 2.0;
    let bounds = RectF::new(start, y - reach, end - start, 2.0 * reach);
    let op = PaintOp::DrawLine {
        p0: PointF::new(x0 * css, y * css),
        p1: PointF::new(x1 * css, y * css),
        flags,
    };
    if gaps.is_empty() {
        return Some((op, scale_rect(bounds, css)));
    }
    cut(op, bounds, &left_of_line(start, end, gaps), css)
}

/// `op`, a line drawn in `bounds`, where it is within `parts` of it: with
/// what it may touch, in px `css` of theirs. `None` for no parts.
fn cut(op: PaintOp, bounds: RectF, parts: &[(f32, f32)], css: f32) -> Option<(PaintOp, RectF)> {
    let (top, bottom) = (bounds.y * css, bounds.bottom() * css);
    let mut polygon = Vec::with_capacity(parts.len().saturating_mul(5));
    for &(left, right) in parts {
        let (left, right) = (left * css, right * css);
        polygon.extend([
            PointF::new(left, top),
            PointF::new(right, top),
            PointF::new(right, bottom),
            PointF::new(left, bottom),
        ]);
        // Back to where it began: on to the next one along the top, which
        // the way back from the last covers again, so nothing is between
        // them.
        if parts.len() > 1 {
            polygon.push(PointF::new(left, top));
        }
    }
    let (left, right) = (parts.first()?.0, parts.last()?.1);
    let op = PaintOp::DrawClipped {
        polygon: polygon.into(),
        op: Box::new(op),
    };
    let touched = RectF::new(left, bounds.y, right - left, bounds.height);
    Some((op, scale_rect(touched, css)))
}

/// Blink's `DashEffectFromStrokeStyle` for a line `length` long: dashes
/// two widths long a width apart (three and two below 3), the gap fitted
/// to the length; dots of 3 and less as dashes as long as they are wide,
/// wider ones round, about two widths apart. `None` for a solid line.
fn dashes(style: TextDecorationStyle, width: f32, length: f32) -> Option<([f32; 2], LineCap)> {
    let dashed = style == TextDecorationStyle::Dashed || width <= 3.0;
    if dashed {
        let (mut dash, mut gap) = (width, width);
        if style == TextDecorationStyle::Dashed {
            let (dash_ratio, gap_ratio) = if width >= 3.0 { (2.0, 1.0) } else { (3.0, 2.0) };
            dash *= dash_ratio;
            gap *= gap_ratio;
        }
        if length <= 2.0 * dash {
            return None;
        }
        let two = 2.0 * dash + gap;
        if length <= two {
            let scale = length / two;
            return Some(([dash * scale, gap * scale], LineCap::Butt));
        }
        if style == TextDecorationStyle::Dashed {
            gap = best_dash_gap(length, dash, gap);
        }
        return Some(([dash, gap], LineCap::Butt));
    }
    let per_dot = 2.0 * width;
    if length < per_dot {
        return Some(([0.0, per_dot], LineCap::Round));
    }
    let gap = best_dash_gap(length, width, width);
    // A hair short, so the last dot isn't lost to rounding.
    Some(([0.0, gap + width - 1e-2], LineCap::Round))
}

/// Blink's `SelectBestDashGap` for an open line.
fn best_dash_gap(length: f32, dash: f32, gap: f32) -> f32 {
    let fewer = ((length + gap) / (dash + gap)).floor();
    let more = fewer + 1.0;
    let fewer_gap = (length - fewer * dash) / (fewer - 1.0);
    let more_gap = (length - more * dash) / (more - 1.0);
    if more_gap <= 0.0 || (fewer_gap - gap).abs() < (more_gap - gap).abs() {
        fewer_gap
    } else {
        more_gap
    }
}

/// A wavy line's curve, from its thickness (Blink's `MakeWave`).
struct Wave {
    length: f32,
    /// How far from its middle its control points are.
    control: f32,
    /// How far from its middle it is drawn, either way.
    reach: f32,
}

impl Wave {
    fn of(thickness: f32) -> Self {
        let t = thickness.max(1.0);
        let control = 0.5 + (3.0 * t + 0.5).round();
        Self {
            length: 1.0 + 2.0 * (2.0 * t + 0.5).round(),
            control,
            // 3c·t(1 − t)(1 − 2t) peaks at t = (3 − √3) / 6.
            reach: 3.0 * control * 0.096_225 + thickness / 2.0,
        }
    }
}

/// A wavy line: cubic curves along the line moved by `offset`, stroked and
/// cut to the line's length (Blink's `WavyGeometry`, which tiles the same
/// curve), and at its `gaps`; `None` if they leave nothing.
fn wave(
    rect: RectF,
    offset: f32,
    gaps: &[(f32, f32)],
    color: Color,
    css: f32,
) -> Option<(PaintOp, RectF)> {
    let thickness = rect.height;
    let Wave {
        length: wavelength,
        control,
        reach,
    } = Wave::of(thickness);
    let middle = rect.y + offset + 0.5;
    let mut path = Path::new();
    let mut x = rect.x - wavelength;
    path.move_to(PointF::new(x, middle));
    while x < rect.x + rect.width + wavelength {
        let half = x + wavelength / 2.0;
        path.cubic_to(
            PointF::new(half, middle + control),
            PointF::new(half, middle - control),
            PointF::new(x + wavelength, middle),
        );
        x += wavelength;
    }
    let top = (rect.y + offset + 0.5 - reach).floor();
    let bottom = (rect.y + offset + 0.5 + reach).ceil();
    let bounds = RectF::new(rect.x, top, rect.width, bottom - top);
    path.transform(&gfx::Affine::scale(css, css));
    let flags = PaintFlags::stroke(color, thickness * css);
    let parts = if gaps.is_empty() {
        smallvec![(rect.x, rect.x + rect.width)]
    } else {
        left_of_line(rect.x, rect.x + rect.width, gaps)
    };
    cut(PaintOp::DrawPath { path, flags }, bounds, &parts, css)
}

fn scale_rect(rect: RectF, by: f32) -> RectF {
    RectF::new(rect.x * by, rect.y * by, rect.width * by, rect.height * by)
}

/// The shadow `shadow` that `lines` cast together, if it is blurred: as
/// Blink draws them all in a layer that casts it, so that at a gap, or where
/// a line is cut to its length, it fades as at any other end. `None` for a
/// shadow with sharp edges, or of one line drawn whole: each line's is its
/// own then ([`shadow_of`]).
pub(crate) fn blurred_shadow_of(
    lines: &[(PaintOp, RectF)],
    shadow: &BoxShadow,
    current_color: &computed_style::ComputedColor,
) -> Option<(PaintOp, RectF)> {
    let in_parts = match lines {
        [] => false,
        [(line, _)] => matches!(line, PaintOp::DrawClipped { .. }),
        _ => true,
    };
    if shadow.blur <= 0.0 || !in_parts || shadow.color.resolve_srgb(current_color).a == 0 {
        return None;
    }
    let sharp = BoxShadow {
        blur: 0.0,
        ..shadow.clone()
    };
    let cast: Vec<(PaintOp, RectF)> = lines
        .iter()
        .map(|(line, bounds)| shadow_of(line, *bounds, &sharp, current_color))
        .collect();
    let filter = ImageFilter::Blur {
        sigma: shadow.blur / 2.0,
    };
    let touched = cast
        .iter()
        .map(|(_, bounds)| *bounds)
        .reduce(|a, b| a.union(&b))?
        .inset(-filter.reach());
    let mut record = DisplayItemList::record();
    record.push(
        PaintOp::Translate {
            dx: -touched.x,
            dy: -touched.y,
        },
        None,
    );
    record.push(
        PaintOp::SaveLayer {
            bounds: None,
            flags: LayerFlags {
                image_filter: Some(filter),
                ..LayerFlags::default()
            },
        },
        None,
    );
    for (op, bounds) in cast {
        record.push(op, Some(bounds));
    }
    record.push(PaintOp::Restore, None);
    record.finalize();
    let op = PaintOp::DrawRecord {
        record: Arc::new(record),
        size: touched.size(),
        dst: touched,
    };
    Some((op, touched))
}

/// `op` as the shadow `shadow` of text in `current_color` casts it: moved
/// by its offset, filled with its color (whatever the text's alpha:
/// Blink's `kShadowIgnoresAlpha`), blurred by half its blur radius; and
/// what it may touch, `bounds` moved and spread by the blur.
pub(crate) fn shadow_of(
    op: &PaintOp,
    bounds: RectF,
    shadow: &BoxShadow,
    current_color: &computed_style::ComputedColor,
) -> (PaintOp, RectF) {
    let (dx, dy) = (shadow.x, shadow.y);
    let sigma = shadow.blur / 2.0;
    let color = shadow.color.resolve_srgb(current_color);
    let flags = |flags: &PaintFlags| PaintFlags {
        color,
        shader: None,
        blur: sigma,
        ..flags.clone()
    };
    fn shift(op: &PaintOp, dx: f32, dy: f32, flags: &dyn Fn(&PaintFlags) -> PaintFlags) -> PaintOp {
        let moved = |p: PointF| PointF::new(p.x + dx, p.y + dy);
        match op {
            PaintOp::DrawRect { rect, flags: f } => PaintOp::DrawRect {
                rect: RectF::new(rect.x + dx, rect.y + dy, rect.width, rect.height),
                flags: flags(f),
            },
            PaintOp::DrawLine { p0, p1, flags: f } => PaintOp::DrawLine {
                p0: moved(*p0),
                p1: moved(*p1),
                flags: flags(f),
            },
            PaintOp::DrawClipped { polygon, op } => PaintOp::DrawClipped {
                polygon: polygon.iter().map(|&p| moved(p)).collect(),
                op: Box::new(shift(op, dx, dy, flags)),
            },
            PaintOp::DrawPath { path, flags: f } => {
                let mut path = path.clone();
                path.transform(&gfx::Affine::translate(dx, dy));
                PaintOp::DrawPath {
                    path,
                    flags: flags(f),
                }
            }
            PaintOp::DrawGlyphs {
                font,
                size,
                glyphs,
                positions,
                rotations,
                flags: f,
                embolden,
                skew,
                variations,
                bounds,
            } => PaintOp::DrawGlyphs {
                font: font.clone(),
                size: *size,
                glyphs: glyphs.clone(),
                positions: positions.iter().map(|&p| moved(p)).collect(),
                rotations: rotations.clone(),
                flags: flags(f),
                embolden: *embolden,
                skew: *skew,
                variations: variations.clone(),
                bounds: RectF::new(bounds.x + dx, bounds.y + dy, bounds.width, bounds.height),
            },
            op => unreachable!("not a text's: {op:?}"),
        }
    }
    let op = shift(op, dx, dy, &flags);
    let reach = 3.0 * sigma;
    let bounds = RectF::new(
        bounds.x + dx - reach,
        bounds.y + dy - reach,
        bounds.width + 2.0 * reach,
        bounds.height + 2.0 * reach,
    );
    (op, bounds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_gaps_leave_of_a_line() {
        let left = |gaps: &[(f32, f32)]| left_of_line(10.0, 50.0, gaps).to_vec();
        assert_eq!(left(&[]), [(10.0, 50.0)]);
        assert_eq!(left(&[(20.0, 30.0)]), [(10.0, 20.0), (30.0, 50.0)]);
        // At its ends, and past them.
        assert_eq!(left(&[(5.0, 15.0), (45.0, 55.0)]), [(15.0, 45.0)]);
        assert_eq!(left(&[(0.0, 5.0), (55.0, 60.0)]), [(10.0, 50.0)]);
        assert_eq!(left(&[(10.0, 50.0)]), []);
        // Over one another, one within another, and end to end.
        assert_eq!(
            left(&[(20.0, 30.0), (25.0, 40.0)]),
            [(10.0, 20.0), (40.0, 50.0)]
        );
        assert_eq!(
            left(&[(20.0, 40.0), (25.0, 30.0)]),
            [(10.0, 20.0), (40.0, 50.0)]
        );
        assert_eq!(
            left(&[(20.0, 30.0), (30.0, 40.0)]),
            [(10.0, 20.0), (40.0, 50.0)]
        );
    }
}
