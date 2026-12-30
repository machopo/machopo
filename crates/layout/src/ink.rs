//! Where a box and what is in it paint: its ink, from its border box's
//! origin (Blink's ink overflow, `PhysicalBoxFragment::RecalcInkOverflow`
//! and `LayoutBox::ComputeVisualEffectOverflowOutsets`; WebKit's visual
//! overflow; Firefox's ink overflow area). Paint draws what it records for
//! a box, and for the boxes it walks into from it, inside it, so a box
//! whose ink is outside what can show needn't be walked. In CSS px, where
//! layout puts things: paint snaps what it draws to device pixels, which
//! moves an edge a few of them further, and tests the ink grown by that.

use computed_style::{
    ComputedStyle, CounterSymbol, FilterFunction, LengthPercentage, OutlineStyle, SvgPaint,
    TextDecorationLine, TextDecorationStyle, TextDecorationThickness,
};
use gfx::{Path, PointF, RectF};

use crate::fragment::{BoxFragment, LineFragment, TextFragment};
use crate::svg::{SvgFragment, SvgNode, SvgNodeKind};

/// How far the focus ring paint draws for `outline-style: auto` reaches
/// past `outline-offset` (Chrome's for `outline: auto 1px`): 2px of the
/// outline color and 1px of white.
pub const FOCUS_RING_WIDTH: f32 = 3.0;

/// Sets `fragment`'s ink (`BoxFragment::ink`) and how far each of its
/// lines reaches in the block direction (`LineFragment::ink_top` and
/// `ink_bottom`): its box's (an empty one's too, judged where it is), its
/// ink's, and that of the atomic inlines painted on it, which the box takes
/// in as its children. And, of the same lines, whether an inline element on
/// them has a fixed background (`BoxFragment::fixed_background_on_lines`).
pub(crate) fn set(fragment: &mut BoxFragment) {
    let mut lines = RectF::default();
    fragment.fixed_background_on_lines = false;
    for line in &mut fragment.lines {
        let ink = line_ink(line);
        let mut on_line = line.boxes.iter();
        fragment.fixed_background_on_lines |=
            on_line.any(|part| part.style.has_fixed_background_image());
        lines = lines.union(&ink);
        let (mut top, mut bottom) = (line.rect.y, line.rect.bottom());
        let mut reach = |rect: RectF| {
            if !rect.is_empty() {
                (top, bottom) = (top.min(rect.y), bottom.max(rect.bottom()));
            }
        };
        reach(ink);
        // One `text-overflow` hides, or a line clamp, isn't painted; a
        // stacked one is painted from its stacking context.
        for atomic in line
            .atomic_inlines
            .iter()
            .filter(|a| !a.hidden && !line.hidden)
        {
            let child = &fragment.children[atomic.child];
            if !child.fragment.stacked {
                reach(moved(child.fragment.ink, child.offset));
            }
        }
        (line.ink_top, line.ink_bottom) = (top, bottom);
    }
    fragment.ink = of_box(fragment, lines);
}

/// `fragment`'s ink (`BoxFragment::ink`), its lines' `lines`: its border
/// box with its outer shadows and outline, its lines' ink, its SVG
/// content's or replaced content's, and the ink of its children that aren't
/// stacked (paint walks into those from it; a stacked one it paints from
/// its stacking context); what it clips cut to where it clips it; all of it
/// grown by a `filter` that moves pixels. Each child has its own already:
/// this looks one level down, as `Reach::of_box` does.
fn of_box(fragment: &BoxFragment, lines: RectF) -> RectF {
    let style = &fragment.style;
    let border_box = RectF::new(0.0, 0.0, fragment.size.width, fragment.size.height);
    // A table's collapsed borders are in its border box: its own border
    // is half the widest edge along each side.
    let mut ink = effects(border_box, style);
    let mut contents = lines;
    for child in &fragment.children {
        let inner = &child.fragment;
        // Hidden by layout: neither it nor what is in it is painted.
        if inner.stacked || inner.hidden {
            continue;
        }
        contents = contents.union(&moved(inner.ink, child.offset));
    }
    if let Some(svg) = &fragment.svg {
        let (b, p) = (&fragment.border, &fragment.padding);
        let content_origin = PointF::new(b.left + p.left, b.top + p.top);
        contents = contents.union(&moved(svg_ink(svg), content_origin));
    }
    if let Some(object) = fragment.object_rect {
        // A circle's line is half outside its shape.
        let line = match fragment.symbol {
            Some(CounterSymbol::Circle) => 0.5,
            _ => 0.0,
        };
        contents = contents.union(&spread(object, line));
    }
    if crate::clips_content(style) {
        // Cut to its border box: where it clips (its padding box; an
        // `<svg>`'s or a replaced element's content box) is inside it, and
        // the border box is in the ink anyway.
        contents = clipped(contents, border_box, style);
    }
    ink = ink.union(&contents);
    grown_by_filter(ink, style)
}

/// What a box draws of its own around its border box `rect` (an inline
/// element's part of a line too): the box, its border image as far as it is
/// outside it, its outer shadows (`inset` ones are inside it) moved, spread
/// and blurred (three standard deviations of a blur twice the radius, as
/// paint draws them), and its outline.
pub(crate) fn effects(rect: RectF, style: &ComputedStyle) -> RectF {
    let outsets = style.border_image_outsets();
    let mut ink = RectF::new(
        rect.x - outsets.left,
        rect.y - outsets.top,
        rect.width + outsets.left + outsets.right,
        rect.height + outsets.top + outsets.bottom,
    );
    for shadow in style.effects.box_shadow.iter().filter(|s| !s.inset) {
        let shape = spread(moved(rect, PointF::new(shadow.x, shadow.y)), shadow.spread);
        if shape.width > 0.0 && shape.height > 0.0 {
            ink = ink.union(&spread(shape, 1.5 * shadow.blur));
        }
    }
    ink.union(&outline(rect, style))
}

/// Where `style`'s outline around `rect` is drawn: `outline-offset` and
/// `outline-width` out from it, or the focus ring's width for `auto`; an
/// outline an offset turns inside out at least twice its width each way,
/// around the middle (css-ui 4). Nothing if none is drawn.
fn outline(rect: RectF, style: &ComputedStyle) -> RectF {
    let offset = style.rare.outline_offset;
    match style.rare.outline_style {
        // Turned inside out, empty: nothing is drawn.
        OutlineStyle::Auto => spread(rect, offset + FOCUS_RING_WIDTH),
        OutlineStyle::Line(line) => {
            let width = style.rare.outline_width;
            if !line.is_drawn() || width <= 0.0 {
                return RectF::default();
            }
            let outer = spread(rect, offset + width);
            let (w, h) = (outer.width.max(2.0 * width), outer.height.max(2.0 * width));
            let (x, y) = (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
            RectF::new(x - w / 2.0, y - h / 2.0, w, h)
        }
    }
}

/// How far a `filter` draws past what it filters (cc's
/// `FilterOperations::MapRect`, as the compositor takes it): three
/// standard deviations of a blur, and a drop shadow's offset and blur too;
/// nothing for one that changes colors only.
pub(crate) fn filter_reach(style: &ComputedStyle) -> f32 {
    style
        .rare
        .filter
        .iter()
        .map(|function| match function {
            FilterFunction::Blur(sigma) => 3.0 * sigma,
            FilterFunction::DropShadow(shadow) => {
                shadow.x.abs().max(shadow.y.abs()) + 1.5 * shadow.blur
            }
            _ => 0.0,
        })
        .sum()
}

fn grown_by_filter(ink: RectF, style: &ComputedStyle) -> RectF {
    let reach = filter_reach(style);
    if reach > 0.0 && !ink.is_empty() {
        spread(ink, reach)
    } else {
        ink
    }
}

/// `contents` cut to `clip` on the axes `style` clips: both, unless
/// `overflow` is `clip` on one and `visible` on the other (paint
/// containment cuts both).
fn clipped(contents: RectF, clip: RectF, style: &ComputedStyle) -> RectF {
    use computed_style::Overflow;
    let both = crate::paint_contained(style);
    let (x, width) = if both || style.overflow_x != Overflow::Visible {
        (clip.x, clip.width)
    } else {
        (contents.x, contents.width)
    };
    let (y, height) = if both || style.overflow_y != Overflow::Visible {
        (clip.y, clip.height)
    } else {
        (contents.y, contents.height)
    };
    contents.intersect(&RectF::new(x, y, width, height))
}

/// A line's ink, from its block's border box's origin: each run's, each
/// inline element's part on it (its own, as a box's: `InlineBoxPainter`),
/// and the box a selection over its end draws (as tall as the line or the
/// font there, whichever reaches further). Nothing for a line a line
/// clamp hides, which isn't painted.
fn line_ink(line: &LineFragment) -> RectF {
    if line.hidden {
        return RectF::default();
    }
    let mut ink = RectF::default();
    for run in &line.runs {
        ink = ink.union(&run_ink(run, line.rect));
    }
    for inline_box in &line.boxes {
        ink = ink.union(&effects(inline_box.rect, &inline_box.style));
    }
    if let Some(end) = &line.end {
        let (left, right) = end.reach();
        let top = line.rect.y.min(end.baseline - end.ascent);
        let bottom = line.rect.bottom().max(end.baseline + end.descent);
        ink = ink.union(&RectF::new(left, top, right - left, bottom - top));
    }
    ink
}

/// A run's ink on a line whose box is `line`: its text's (`TextFragment::
/// ink`) with its decorations, and their shadows; its stroke, which casts
/// none; and what a selection
/// over it draws (paint's `text_run`): a background over its advance as
/// tall as the line, and the text again with the `::selection` style's
/// decoration and shadows as well.
fn run_ink(run: &TextFragment, line: RectF) -> RectF {
    let style = run.style();
    let text = moved(run.ink, PointF::new(run.x, run.baseline));
    let decorations =
        style
            .rare_inherited
            .applied_text_decorations
            .iter()
            .fold(RectF::default(), |ink, d| {
                ink.union(&decoration(
                    run,
                    d.lines,
                    d.style,
                    &d.thickness,
                    d.underline_offset.as_ref(),
                ))
            });
    let drawn = text.union(&decorations);
    let mut ink = shadowed(drawn, &style.rare_inherited.text_shadow);
    if style.rare_inherited.text_stroke_width > 0.0 {
        ink = ink.union(&spread(text, run.stroke_reach()));
    }
    // A selection's background over its whole advance: over the glyphs
    // `text-overflow` hides too, which its text box in `run.ink` leaves
    // out.
    ink = ink.union(&RectF::new(run.x, line.y, run.advance, line.height));
    if let Some(highlight) = &style.rare_inherited.highlight {
        let own = decoration(
            run,
            highlight.text_decoration_line,
            highlight.text_decoration_style,
            &highlight.text_decoration_thickness,
            highlight.text_underline_offset.as_ref(),
        );
        ink = ink.union(&shadowed(drawn.union(&own), &highlight.text_shadow));
    }
    ink
}

/// `drawn` with each of `shadows` of it: moved, and blurred as paint
/// blurs a text's shadow (three standard deviations of half the radius).
fn shadowed(drawn: RectF, shadows: &[computed_style::BoxShadow]) -> RectF {
    if drawn.is_empty() {
        return drawn;
    }
    shadows.iter().fold(drawn, |ink, shadow| {
        let at = moved(drawn, PointF::new(shadow.x, shadow.y));
        ink.union(&spread(at, 1.5 * shadow.blur))
    })
}

/// Where a decoration of `lines` in `style`, `thickness` thick (an
/// underline `underline_offset` down) is drawn on `run`, from its block's
/// origin: each line's place and thickness as paint works them out
/// (`text_decoration::line_ops`, Blink's `TextDecorationInfo`), at least 1
/// px thick, `double`'s second line and a wave's height with it, before
/// paint rounds them to device pixels. Over the run's visible advance.
fn decoration(
    run: &TextFragment,
    lines: TextDecorationLine,
    style: TextDecorationStyle,
    thickness: &TextDecorationThickness,
    underline_offset: Option<&LengthPercentage>,
) -> RectF {
    let width = run.visible_advance;
    let size = run.font_size();
    let (ascent, descent) = (run.ascent(), run.descent());
    let t = match thickness {
        TextDecorationThickness::Auto => size / 10.0,
        TextDecorationThickness::FromFont if run.underline_size() > 0.0 => run.underline_size(),
        TextDecorationThickness::FromFont => size / 10.0,
        TextDecorationThickness::Length(length) => length.resolve(size),
    }
    .max(1.0);
    let top = run.baseline - ascent;
    let left = run.x + run.visible_start;
    // A line `offset` below the text's top; `double`'s second line, and a
    // wave's middle, `apart` from it (down for an underline, up for an
    // overline, the second line down for a line-through, its wave not
    // moved).
    let line = |offset: f32, apart: f32, wave_moved: f32| {
        let y = top + offset;
        let (low, high) = match style {
            TextDecorationStyle::Solid
            | TextDecorationStyle::Dotted
            | TextDecorationStyle::Dashed => (y, y + t),
            TextDecorationStyle::Double => (y.min(y + apart), (y + t).max(y + apart + t)),
            TextDecorationStyle::Wavy => {
                let middle = y + 0.5 + wave_moved;
                let control = 3.0 * t + 1.5;
                let reach = 3.0 * control * 0.096_225 + t / 2.0;
                (middle - reach, middle + reach)
            }
        };
        RectF::new(left, low, width, high - low)
    };
    let mut ink = RectF::default();
    if lines.underline {
        let moved = underline_offset.map_or(0.0, |offset| offset.resolve(size));
        let position = run.style().rare_inherited.text_underline_position;
        let offset = if position.under {
            ascent + size * descent / (ascent + descent).max(1e-3) + moved + 1.0
        } else if position.from_font && run.underline_size() > 0.0 {
            ascent - run.underline_offset() + moved
        } else {
            let gap = if underline_offset.is_none() {
                (t / 2.0).ceil()
            } else {
                0.0
            };
            ascent + gap + moved
        };
        ink = ink.union(&line(offset, t + 1.0, t + 1.0));
    }
    if lines.overline {
        ink = ink.union(&line(-t, -(t + 1.0), -(t + 1.0)));
    }
    if lines.line_through {
        ink = ink.union(&line(2.0 * ascent / 3.0 - t / 2.0, t + 1.0, 0.0));
    }
    ink
}

/// Where an `<svg>`'s content paints, from its content box's origin.
fn svg_ink(svg: &SvgFragment) -> RectF {
    let content = svg
        .children
        .iter()
        .fold(RectF::default(), |ink, node| ink.union(&svg_node_ink(node)));
    svg.content_transform.map_rect(content)
}

/// Where an SVG element paints, in its parent's content's space: a
/// shape's fill and stroke, a text's runs' glyphs and stroke, a group's
/// content cut by its viewport; its outline; grown by its `filter`. A
/// stroke as far as paint takes it to reach: half its width, times how far
/// past that a miter or a square cap may go, for a rect, a circle or an
/// ellipse as well, whose corners don't (layout's stroke bounding box
/// leaves those at half the width): what paint records is in the ink.
fn svg_node_ink(node: &SvgNode) -> RectF {
    let style = &node.style;
    let stroke = |width: f32, style: &ComputedStyle| {
        if width <= 0.0 || style.svg.stroke == SvgPaint::None {
            0.0
        } else {
            width / 2.0 * crate::svg_geometry::stroke_reach(style)
        }
    };
    let mut ink = match &node.kind {
        SvgNodeKind::Shape(shape) => {
            let Some(bounds) = shape.path.as_ref().and_then(Path::bounds) else {
                return RectF::default();
            };
            spread(bounds, stroke(shape.stroke_width, style))
        }
        SvgNodeKind::Text(text) => text.runs.iter().fold(RectF::default(), |ink, run| {
            ink.union(&spread(run.ink, stroke(run.stroke_width, &run.style)))
        }),
        SvgNodeKind::Container(children) => {
            let inner = children.iter().fold(RectF::default(), |ink, child| {
                ink.union(&svg_node_ink(child))
            });
            let own = node.content_transform.map_rect(inner);
            match node.clip {
                Some(clip) => own.intersect(&clip),
                None => own,
            }
        }
        SvgNodeKind::Hidden(_) => return RectF::default(),
    };
    if style.rare.outline_style.is_drawn()
        && let Some(rect) = node.outline_rect()
    {
        ink = ink.union(&outline(rect, style));
    }
    node.transform.map_rect(grown_by_filter(ink, style))
}

/// `rect` with its origin at `at`'s.
fn moved(rect: RectF, at: PointF) -> RectF {
    RectF::new(rect.x + at.x, rect.y + at.y, rect.width, rect.height)
}

/// `rect` grown by `d` on each side (shrunk for a negative one, past
/// empty: a rect to work out the middle of, not to draw).
fn spread(rect: RectF, d: f32) -> RectF {
    RectF::new(
        rect.x - d,
        rect.y - d,
        rect.width + 2.0 * d,
        rect.height + 2.0 * d,
    )
}
