//! A border image (css-backgrounds 3, "Border Images"): the nine pieces its
//! slices and widths make of the image and of the area it is drawn in
//! (Blink's `NinePieceImageGrid`), and what draws them
//! (`NinePieceImagePainter`): the corners scaled, the edges and the middle
//! stretched or tiled.

use std::sync::Arc;

use compositor_paint::{
    DisplayItemList, FilterQuality, GradientShader, PaintFlags, PaintOp, ShaderImage, TiledShader,
};
use computed_style::{
    BackgroundImage, BackgroundSize, BorderImageRepeat, BorderImageSlice, BorderImageWidth,
    ComputedStyle, NumberOrPercentage, Sides,
};
use gfx::{Affine, ImageData, NodeId, RectF, SizeF};

use crate::background::{
    BackgroundImages, Source, find_image, gradient_shader, image_filter, tile_size,
};
use crate::{snap, snap_border_width};

/// The box a border image goes round.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BorderImageBox {
    pub(crate) border_box: RectF,
    /// Its border's widths, 0 on a side it doesn't have.
    pub(crate) border: Sides<f32>,
    /// The sides it has: an inline element's part on a line has the start's
    /// only where it starts, and the end's where it ends.
    pub(crate) sides: Sides<bool>,
}

/// What draws `style`'s border image round `area`, each op with where it
/// draws: nothing while the image loads. `None` if there is none, or none
/// that can be shown, as one that failed to load: the border is drawn as its
/// style says then.
pub(crate) fn border_image_ops(
    style: &ComputedStyle,
    images: &dyn BackgroundImages,
    client: Option<NodeId>,
    area: &BorderImageBox,
    dsf: f32,
) -> Option<Vec<(PaintOp, RectF)>> {
    let border_image = &style.rare.border_image;
    if border_image.source == BackgroundImage::None {
        return None;
    }
    let Some((source, natural, resolution)) = find_image(&border_image.source, images, dsf) else {
        // No URL: an `image-set()` of nothing that can be shown.
        let failed = border_image
            .source
            .shown_url(dsf)
            .is_none_or(|url| images.image_failed(&url.url));
        return (!failed).then(Vec::new);
    };
    let place = snap(outset_border_box(style, area), dsf);
    let size = tile_size(&BackgroundSize::AUTO, natural, place.size());
    if size.width <= 0.0 || size.height <= 0.0 || place.width <= 0.0 || place.height <= 0.0 {
        return Some(Vec::new());
    }
    let content = match source {
        Source::Image(data) => Content::Image {
            data,
            resolution,
            filter: image_filter(style),
        },
        Source::Svg(svg) => match images.svg_image(svg, size, client) {
            Some((record, space)) => Content::Record { record, space },
            // It is painted for that size next, and the box again.
            None => return Some(Vec::new()),
        },
        Source::Gradient(gradient) => Content::Gradient(gradient_shader(style, gradient, size)),
    };
    let edges = edges(
        &border_image.slice,
        &border_image.width,
        size,
        area,
        place.size(),
        dsf,
    );
    Some(
        pieces(
            edges,
            border_image.slice.fill,
            border_image.repeat,
            size,
            place,
        )
        .into_iter()
        .map(|piece| (content.draw(&piece, size), piece.dst))
        .collect(),
    )
}

/// The border box with `border-image-outset` outside each side it has.
fn outset_border_box(style: &ComputedStyle, area: &BorderImageBox) -> RectF {
    let outsets = style.border_image_outsets();
    let on = |outset: f32, side: bool| if side { outset } else { 0.0 };
    let b = area.border_box;
    let (left, top) = (
        on(outsets.left, area.sides.left),
        on(outsets.top, area.sides.top),
    );
    RectF::new(
        b.x - left,
        b.y - top,
        b.width + left + on(outsets.right, area.sides.right),
        b.height + top + on(outsets.bottom, area.sides.bottom),
    )
}

/// One side: how far into the image its slice goes, and how far into the
/// area it is drawn (`NinePieceImageGrid::Edge`), CSS px.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Edge {
    slice: f32,
    width: f32,
}

impl Edge {
    fn is_drawable(self) -> bool {
        self.slice > 0.0 && self.width > 0.0
    }

    /// What scales the image to the area along it.
    fn scale(self) -> f32 {
        self.width / self.slice
    }
}

/// `v`, which isn't negative, as Blink's `LayoutUnit`: in 64ths, rounded
/// down, and no more than one holds.
fn layout_unit(v: f32) -> f32 {
    const MAX: f32 = 33_554_431.0;
    (v.min(MAX) * 64.0).floor() / 64.0
}

/// The four sides of an image `size` big drawn in an area `place` big: no
/// slice more than the image, and the widths scaled down together to fit in
/// the area, in whole device pixels.
fn edges(
    slice: &BorderImageSlice,
    width: &Sides<BorderImageWidth>,
    size: SizeF,
    area: &BorderImageBox,
    place: SizeF,
    dsf: f32,
) -> Sides<Edge> {
    let slice_of = |value: NumberOrPercentage, image: f32| {
        let slice = match value {
            NumberOrPercentage::Number(number) => number,
            NumberOrPercentage::Percent(percent) => percent / 100.0 * image,
        };
        (slice.min(image) * 64.0).round() / 64.0
    };
    let slices = Sides {
        top: slice_of(slice.sides.top, size.height),
        right: slice_of(slice.sides.right, size.width),
        bottom: slice_of(slice.sides.bottom, size.height),
        left: slice_of(slice.sides.left, size.width),
    };
    // In device pixels.
    let width_of = |value: &BorderImageWidth, side: bool, border: f32, slice: f32, extent: f32| {
        if !side {
            return 0.0;
        }
        let width = match value {
            BorderImageWidth::Number(number) => number * snap_border_width(border, dsf),
            BorderImageWidth::Auto => slice,
            BorderImageWidth::LengthPercentage(length) => length.resolve(extent),
        };
        layout_unit(width.max(0.0) * dsf)
    };
    let (s, b) = (&area.sides, &area.border);
    let widths = Sides {
        top: width_of(&width.top, s.top, b.top, slices.top, place.height),
        right: width_of(&width.right, s.right, b.right, slices.right, place.width),
        bottom: width_of(
            &width.bottom,
            s.bottom,
            b.bottom,
            slices.bottom,
            place.height,
        ),
        left: width_of(&width.left, s.left, b.left, slices.left, place.width),
    };
    let (across, down) = ((place.width * dsf).round(), (place.height * dsf).round());
    let fit = (across / (widths.left + widths.right)).min(down / (widths.top + widths.bottom));
    let fitted = |width: f32| {
        if fit < 1.0 {
            layout_unit(width * fit)
        } else {
            width
        }
    };
    let (left, right) = snap_widths(fitted(widths.left), fitted(widths.right), across);
    let (top, bottom) = snap_widths(fitted(widths.top), fitted(widths.bottom), down);
    let edge = |slice: f32, width: f32| Edge {
        slice,
        width: width / dsf,
    };
    Sides {
        top: edge(slices.top, top),
        right: edge(slices.right, right),
        bottom: edge(slices.bottom, bottom),
        left: edge(slices.left, left),
    }
}

/// The widths of two opposite sides in whole device pixels, `extent` of
/// them between their outer edges: rounded down, as a border's are; two that
/// meet still do (Blink's `SnapEdgeWidths`).
fn snap_widths(start: f32, end: f32, extent: f32) -> (f32, f32) {
    if extent - (start + end) <= 1.0 / 64.0 {
        let start = start.round();
        (start, extent - start)
    } else {
        (start.floor(), end.floor())
    }
}

/// A piece to draw: `src` of the image, in its CSS px, in `dst`
/// (`NinePieceImageGrid::NinePieceDrawInfo`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Piece {
    src: RectF,
    dst: RectF,
    /// How it is tiled; stretched to `dst` if it isn't.
    tiles: Option<Tiles>,
}

/// The first tile, where it is drawn, and the gaps between them. On an axis
/// that doesn't repeat, the tile is as long as the piece.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Tiles {
    tile: RectF,
    spacing: SizeF,
    repeat_x: bool,
    repeat_y: bool,
}

/// Less than a device pixel at any scale, CSS px.
const SLIVER: f32 = 1.0 / 64.0;

/// The pieces that draw something, of an image `size` big in `place`.
fn pieces(
    edges: Sides<Edge>,
    fill: bool,
    (horizontal, vertical): (BorderImageRepeat, BorderImageRepeat),
    size: SizeF,
    place: RectF,
) -> Vec<Piece> {
    let Sides {
        top,
        right,
        bottom,
        left,
    } = edges;
    // The lines that cut the image and the area, each from its own edge.
    let src_x = [0.0, left.slice, size.width - right.slice];
    let src_y = [0.0, top.slice, size.height - bottom.slice];
    let dst_x = [place.x, place.x + left.width, place.right() - right.width];
    let dst_y = [place.y, place.y + top.width, place.bottom() - bottom.width];
    // What is between them, less than nothing if the slices overlap.
    let src_middle = SizeF::new(src_x[2] - src_x[1], src_y[2] - src_y[1]);
    let dst_middle = SizeF::new(dst_x[2] - dst_x[1], dst_y[2] - dst_y[1]);
    // Widths that meet leave nothing of the area but what a sum of f32s is
    // off by: no device pixel is that small.
    let (across, down) = (dst_middle.width > SLIVER, dst_middle.height > SLIVER);
    let mut pieces = Vec::with_capacity(9);
    for (x, side_x) in [(0, left), (2, right)] {
        for (y, side_y) in [(0, top), (2, bottom)] {
            if side_x.is_drawable() && side_y.is_drawable() {
                pieces.push(Piece {
                    src: RectF::new(src_x[x], src_y[y], side_x.slice, side_y.slice),
                    dst: RectF::new(dst_x[x], dst_y[y], side_x.width, side_y.width),
                    tiles: None,
                });
            }
        }
    }
    let stretch = BorderImageRepeat::Stretch;
    for (y, side) in [(0, top), (2, bottom)] {
        if side.is_drawable() && src_middle.width > 0.0 && across {
            pieces.extend(tiled(
                RectF::new(src_x[1], src_y[y], src_middle.width, side.slice),
                RectF::new(dst_x[1], dst_y[y], dst_middle.width, side.width),
                (side.scale(), side.scale()),
                (horizontal, stretch),
            ));
        }
    }
    for (x, side) in [(0, left), (2, right)] {
        if side.is_drawable() && src_middle.height > 0.0 && down {
            pieces.extend(tiled(
                RectF::new(src_x[x], src_y[1], side.slice, src_middle.height),
                RectF::new(dst_x[x], dst_y[1], side.width, dst_middle.height),
                (side.scale(), side.scale()),
                (stretch, vertical),
            ));
        }
    }
    let has_middle = src_middle.width > 0.0 && src_middle.height > 0.0 && across && down;
    if fill && has_middle {
        // Its tiles are scaled as the sides next to them are.
        let scale = |first: Edge, second: Edge| {
            if first.is_drawable() {
                first.scale()
            } else if second.is_drawable() {
                second.scale()
            } else {
                1.0
            }
        };
        pieces.extend(tiled(
            RectF::new(src_x[1], src_y[1], src_middle.width, src_middle.height),
            RectF::new(dst_x[1], dst_y[1], dst_middle.width, dst_middle.height),
            (scale(top, bottom), scale(left, right)),
            (horizontal, vertical),
        ));
    }
    pieces
}

/// The piece that draws `src`, scaled by `scale`, in `dst` as the rules say
/// (`ComputeTileParameters`). `None` if `space` has no room for one.
fn tiled(
    src: RectF,
    dst: RectF,
    scale: (f32, f32),
    rules: (BorderImageRepeat, BorderImageRepeat),
) -> Option<Piece> {
    let x = tile_axis(rules.0, src.width * scale.0, dst.width)?;
    let y = tile_axis(rules.1, src.height * scale.1, dst.height)?;
    let tiles = (x.repeats || y.repeats).then(|| Tiles {
        tile: RectF::new(dst.x + x.start, dst.y + y.start, x.size, y.size),
        spacing: SizeF::new(x.spacing, y.spacing),
        repeat_x: x.repeats,
        repeat_y: y.repeats,
    });
    Some(Piece { src, dst, tiles })
}

/// How one axis of a piece tiles: the size of a tile, where the first is
/// from the piece's start, and the gap after each.
struct TileAxis {
    size: f32,
    start: f32,
    spacing: f32,
    repeats: bool,
}

fn tile_axis(rule: BorderImageRepeat, size: f32, extent: f32) -> Option<TileAxis> {
    let axis = |size, start, spacing, repeats| TileAxis {
        size,
        start,
        spacing,
        repeats,
    };
    Some(match rule {
        BorderImageRepeat::Stretch => axis(extent, 0.0, 0.0, false),
        // One of them centered, the others on both sides of it.
        BorderImageRepeat::Repeat => axis(size, (extent - size) / 2.0, 0.0, true),
        BorderImageRepeat::Round => axis(extent / (extent / size).round().max(1.0), 0.0, 0.0, true),
        BorderImageRepeat::Space => {
            let count = (extent / size).floor();
            if count < 1.0 {
                return None;
            }
            let space = (extent - size * count) / (count + 1.0);
            axis(size, space, space, true)
        }
    })
}

/// What the pieces are cut from.
enum Content {
    /// `resolution` of its pixels for each of its CSS px.
    Image {
        data: ImageData,
        resolution: f32,
        filter: FilterQuality,
    },
    /// An SVG image's paint, in a space `space` big.
    Record {
        record: Arc<DisplayItemList>,
        space: SizeF,
    },
    Gradient(GradientShader),
}

impl Content {
    /// The op that draws `piece` of it, `size` big.
    fn draw(&self, piece: &Piece, size: SizeF) -> PaintOp {
        let Some(tiles) = &piece.tiles else {
            return self.stretched(piece.src, piece.dst, size);
        };
        // Raster's tiles are whole images: the piece is made one.
        let mut record = DisplayItemList::record();
        let whole = RectF::new(0.0, 0.0, piece.src.width, piece.src.height);
        record.push(self.stretched(piece.src, whole, size), Some(whole));
        record.finalize();
        let shader = TiledShader {
            image: ShaderImage::Record {
                record: Arc::new(record),
                size: whole.size(),
            },
            tile: tiles.tile,
            spacing: tiles.spacing,
            repeat_x: tiles.repeat_x,
            repeat_y: tiles.repeat_y,
            transform: Affine::IDENTITY,
            filter: FilterQuality::Medium,
            decal: false,
        };
        PaintOp::DrawRect {
            rect: piece.dst,
            flags: PaintFlags::shader(shader),
        }
    }

    /// `src` of it stretched to `dst`.
    fn stretched(&self, src: RectF, dst: RectF, size: SizeF) -> PaintOp {
        match self {
            Self::Image {
                data,
                resolution,
                filter,
            } => PaintOp::DrawImage {
                image: data.clone(),
                src: Some(src.scale(*resolution)),
                dst,
                filter: *filter,
                flags: None,
            },
            // The whole of it, moved so that `src` is all that shows.
            Self::Record { record, space } => {
                let mut part = DisplayItemList::record();
                part.push(
                    PaintOp::DrawRecord {
                        record: record.clone(),
                        size: *space,
                        dst: RectF::new(-src.x, -src.y, size.width, size.height),
                    },
                    Some(RectF::new(0.0, 0.0, src.width, src.height)),
                );
                part.finalize();
                PaintOp::DrawRecord {
                    record: Arc::new(part),
                    size: src.size(),
                    dst,
                }
            }
            Self::Gradient(shader) => {
                let scale = Affine::scale(dst.width / src.width, dst.height / src.height);
                let mut shader = shader.clone();
                shader.transform = Affine::translate(dst.x, dst.y)
                    .then(&scale)
                    .then(&Affine::translate(-src.x, -src.y))
                    .then(&shader.transform);
                PaintOp::DrawRect {
                    rect: dst,
                    flags: PaintFlags::shader(shader),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use computed_style::LengthPercentage;

    use super::*;

    const ALL: Sides<bool> = Sides::all(true);

    fn slice(top: f32, right: f32, bottom: f32, left: f32) -> BorderImageSlice {
        BorderImageSlice {
            sides: Sides {
                top: NumberOrPercentage::Number(top),
                right: NumberOrPercentage::Number(right),
                bottom: NumberOrPercentage::Number(bottom),
                left: NumberOrPercentage::Number(left),
            },
            fill: false,
        }
    }

    /// The slices and the widths, top, right, bottom, left, of a 30x60
    /// image in an area of `place`, the border `border` wide.
    fn widths(
        slice: &BorderImageSlice,
        width: &Sides<BorderImageWidth>,
        (border, sides): (f32, Sides<bool>),
        place: SizeF,
        dsf: f32,
    ) -> [(f32, f32); 4] {
        let area = BorderImageBox {
            border_box: RectF::new(0.0, 0.0, place.width, place.height),
            border: Sides::all(border),
            sides,
        };
        let edges = edges(slice, width, SizeF::new(30.0, 60.0), &area, place, dsf);
        [edges.top, edges.right, edges.bottom, edges.left].map(|edge| (edge.slice, edge.width))
    }

    #[test]
    fn slices_and_widths_are_of_the_image_the_border_and_the_area() {
        let place = SizeF::new(200.0, 100.0);
        // Slices no more than the image, a percentage of its height or
        // width.
        let mut slices = slice(5.0, 100.0, 7.0, 8.0);
        slices.sides.bottom = NumberOrPercentage::Percent(50.0);
        slices.sides.left = NumberOrPercentage::Percent(50.0);
        // A number is of the border's width, in whole device pixels first;
        // `auto` the slice; a percentage of the area.
        let width = Sides {
            top: BorderImageWidth::Number(2.0),
            right: BorderImageWidth::Auto,
            bottom: BorderImageWidth::LengthPercentage(LengthPercentage::Percent(10.0)),
            left: BorderImageWidth::LengthPercentage(LengthPercentage::Percent(10.0)),
        };
        assert_eq!(
            widths(&slices, &width, (3.5, ALL), place, 1.0),
            [(5.0, 6.0), (30.0, 30.0), (30.0, 10.0), (15.0, 20.0)]
        );
        // Across for the ends, down for the top and the bottom.
        let tenth = BorderImageWidth::LengthPercentage(LengthPercentage::Percent(10.0));
        assert_eq!(
            widths(&slices, &Sides::all_cloned(tenth), (3.5, ALL), place, 1.0)
                .map(|(_, width)| width),
            [10.0, 20.0, 10.0, 20.0]
        );
        // Of the sides it has.
        let without_ends = Sides {
            right: false,
            left: false,
            ..ALL
        };
        assert_eq!(
            widths(&slices, &width, (3.5, without_ends), place, 1.0),
            [(5.0, 6.0), (30.0, 0.0), (30.0, 10.0), (15.0, 0.0)]
        );
    }

    #[test]
    fn widths_that_do_not_fit_are_scaled_down_together() {
        let slices = slice(1.0, 1.0, 1.0, 1.0);
        let px = |px| BorderImageWidth::LengthPercentage(LengthPercentage::Px(px));
        let width = Sides {
            top: px(10.0),
            right: px(150.0),
            bottom: px(20.0),
            left: px(50.0),
        };
        let only = |place| widths(&slices, &width, (0.0, ALL), place, 1.0).map(|(_, width)| width);
        // Half as much of them all, for the 200 across to fit in 100.
        assert_eq!(only(SizeF::new(100.0, 100.0)), [5.0, 75.0, 10.0, 25.0]);
        // And here for the 30 down to fit in 15.
        assert_eq!(only(SizeF::new(400.0, 15.0)), [5.0, 75.0, 10.0, 25.0]);
        assert_eq!(only(SizeF::new(200.0, 30.0)), [10.0, 150.0, 20.0, 50.0]);
    }

    #[test]
    fn widths_are_whole_device_pixels_and_meet_if_they_did() {
        // Rounded down, each on its own.
        assert_eq!(snap_widths(1.75, 2.75, 10.0), (1.0, 2.0));
        // All of an odd extent: the first rounded, the rest the other's.
        assert_eq!(snap_widths(2.5, 2.5, 5.0), (3.0, 2.0));
        assert_eq!(snap_widths(2.25, 2.75, 5.0), (2.0, 3.0));
        // 1/64 short of it, which the scaling down can lose.
        assert_eq!(snap_widths(2.5, 2.484_375, 5.0), (3.0, 2.0));
        let slices = slice(1.0, 1.0, 1.0, 1.0);
        let width = Sides::all_cloned(BorderImageWidth::LengthPercentage(LengthPercentage::Px(
            1.25,
        )));
        let place = SizeF::new(100.0, 100.0);
        assert_eq!(
            widths(&slices, &width, (0.0, ALL), place, 2.0).map(|(_, width)| width),
            [1.0; 4]
        );
    }

    fn edge(slice: f32, width: f32) -> Edge {
        Edge { slice, width }
    }

    /// An image 30x30 in 100x100 at (10, 20), all sides `edge`.
    fn grid(edges: Sides<Edge>, fill: bool, rule: BorderImageRepeat) -> Vec<Piece> {
        pieces(
            edges,
            fill,
            (rule, rule),
            SizeF::new(30.0, 30.0),
            RectF::new(10.0, 20.0, 100.0, 100.0),
        )
    }

    #[test]
    fn the_nine_pieces_cut_the_image_and_the_area() {
        let edges = Sides {
            top: edge(5.0, 10.0),
            right: edge(6.0, 12.0),
            bottom: edge(7.0, 14.0),
            left: edge(8.0, 16.0),
        };
        let r = RectF::new;
        let of = |pieces: Vec<Piece>| -> Vec<(RectF, RectF)> {
            assert!(pieces.iter().all(|piece| piece.tiles.is_none()));
            pieces.iter().map(|piece| (piece.src, piece.dst)).collect()
        };
        let around = [
            // The corners.
            (r(0.0, 0.0, 8.0, 5.0), r(10.0, 20.0, 16.0, 10.0)),
            (r(0.0, 23.0, 8.0, 7.0), r(10.0, 106.0, 16.0, 14.0)),
            (r(24.0, 0.0, 6.0, 5.0), r(98.0, 20.0, 12.0, 10.0)),
            (r(24.0, 23.0, 6.0, 7.0), r(98.0, 106.0, 12.0, 14.0)),
            // Top, bottom, left, right.
            (r(8.0, 0.0, 16.0, 5.0), r(26.0, 20.0, 72.0, 10.0)),
            (r(8.0, 23.0, 16.0, 7.0), r(26.0, 106.0, 72.0, 14.0)),
            (r(0.0, 5.0, 8.0, 18.0), r(10.0, 30.0, 16.0, 76.0)),
            (r(24.0, 5.0, 6.0, 18.0), r(98.0, 30.0, 12.0, 76.0)),
        ];
        assert_eq!(of(grid(edges, false, BorderImageRepeat::Stretch)), around);
        let filled = of(grid(edges, true, BorderImageRepeat::Stretch));
        assert_eq!(filled[..8], around);
        assert_eq!(
            filled[8..],
            [(r(8.0, 5.0, 16.0, 18.0), r(26.0, 30.0, 72.0, 76.0))]
        );
        // Without a top there are no top corners, and the sides go up to
        // the edge of the area.
        let open = Sides {
            top: edge(0.0, 0.0),
            ..edges
        };
        assert_eq!(
            of(grid(open, false, BorderImageRepeat::Stretch))
                .iter()
                .map(|(_, dst)| *dst)
                .collect::<Vec<_>>(),
            [
                r(10.0, 106.0, 16.0, 14.0),
                r(98.0, 106.0, 12.0, 14.0),
                r(26.0, 106.0, 72.0, 14.0),
                r(10.0, 20.0, 16.0, 86.0),
                r(98.0, 20.0, 12.0, 86.0),
            ]
        );
        // Slices that meet, as the initial ones do, leave no edges nor
        // middle.
        let whole = Sides::all(edge(30.0, 10.0));
        assert_eq!(grid(whole, true, BorderImageRepeat::Stretch).len(), 4);
        // Nor do widths that do.
        let wide = Sides::all(edge(10.0, 50.0));
        assert_eq!(grid(wide, true, BorderImageRepeat::Stretch).len(), 4);
        // Nor the sliver that the sums leave of them at 1.5x: 1 and 3 device
        // pixels in 4, from the first.
        let px = |v: f32| v / 1.5;
        let meeting = Sides {
            right: edge(10.0, px(3.0)),
            ..Sides::all(edge(10.0, px(1.0)))
        };
        let place = RectF::new(px(1.0), px(1.0), px(4.0), px(4.0));
        assert!(place.right() - px(3.0) > place.x + px(1.0));
        let stretch = (BorderImageRepeat::Stretch, BorderImageRepeat::Stretch);
        let pieces = pieces(meeting, true, stretch, SizeF::new(30.0, 30.0), place);
        // The corners and the sides, no top, bottom or middle.
        assert_eq!(pieces.len(), 6, "{pieces:?}");
    }

    #[test]
    fn edges_and_the_middle_tile_along_their_axes() {
        // The top's tiles 20 long (10 at twice the size), the left's 30 (at
        // three times); 60 and 50 long to fill.
        let edges = Sides {
            top: edge(10.0, 20.0),
            right: edge(10.0, 10.0),
            bottom: edge(10.0, 30.0),
            left: edge(10.0, 30.0),
        };
        let tiled = |rule| -> Vec<Tiles> {
            let pieces = grid(edges, true, rule);
            assert!(pieces[..4].iter().all(|corner| corner.tiles.is_none()));
            pieces[4..].iter().filter_map(|piece| piece.tiles).collect()
        };
        let tiles = |tile, repeat_x, repeat_y| Tiles {
            tile,
            spacing: SizeF::new(0.0, 0.0),
            repeat_x,
            repeat_y,
        };
        let r = RectF::new;
        // One in the middle: the top from 40 to 100, the left from 40 to 90.
        assert_eq!(
            tiled(BorderImageRepeat::Repeat),
            [
                tiles(r(60.0, 20.0, 20.0, 20.0), true, false),
                tiles(r(55.0, 90.0, 30.0, 30.0), true, false),
                tiles(r(10.0, 50.0, 30.0, 30.0), false, true),
                tiles(r(100.0, 60.0, 10.0, 10.0), false, true),
                // Across as the top is scaled, down as the left.
                tiles(r(60.0, 50.0, 20.0, 30.0), true, true),
            ]
        );
        // Two of 25 in 50, for 30 fits 1.67 times.
        let round = tiled(BorderImageRepeat::Round);
        assert_eq!(
            round[2],
            tiles(r(10.0, 40.0, 30.0, 25.0), false, true),
            "{round:?}"
        );
        // And two of 35 in 70, for it fits 2.33 times.
        let down = tile_axis(BorderImageRepeat::Round, 30.0, 70.0);
        assert_eq!(down.map(|axis| axis.size), Some(35.0));
        // One of 30, with 10 before and after it.
        let space = tiled(BorderImageRepeat::Space);
        assert_eq!(
            space[2],
            Tiles {
                spacing: SizeF::new(0.0, 10.0),
                ..tiles(r(10.0, 50.0, 30.0, 30.0), false, true)
            }
        );
        // With room for none, `space` draws nothing and `round` one.
        assert!(tile_axis(BorderImageRepeat::Space, 30.0, 29.0).is_none());
        assert_eq!(
            tile_axis(BorderImageRepeat::Round, 100.0, 29.0)
                .unwrap()
                .size,
            29.0
        );
    }

    #[test]
    fn the_middle_is_scaled_as_a_side_that_is_drawn() {
        let none = edge(0.0, 0.0);
        let side = edge(10.0, 20.0);
        let middle = |edges: Sides<Edge>| {
            let tiles = grid(edges, true, BorderImageRepeat::Repeat)
                .last()
                .and_then(|piece| piece.tiles)
                .unwrap();
            (tiles.tile.width, tiles.tile.height)
        };
        let all = Sides::all(none);
        assert_eq!(middle(all), (30.0, 30.0));
        // The bottom's, for no top; the right's, for no left.
        assert_eq!(
            middle(Sides {
                bottom: side,
                ..all
            }),
            (60.0, 20.0)
        );
        assert_eq!(middle(Sides { right: side, ..all }), (20.0, 60.0));
    }
}
