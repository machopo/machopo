//! Border images: what each piece of the image is drawn as, round boxes and
//! an inline element's parts, in place of the border, which is drawn when
//! the image fails.

use std::sync::Arc;

use compositor_paint::{
    DisplayItemList, FilterQuality, GradientShaderKind, PaintFlags, PaintOp, PaintShader,
    ShaderImage, TiledShader,
};
use gfx::{Color, NodeId, RectF, Size, SizeF};
use layout::SvgNaturalSize;
use paint::{BackgroundImages, DisplayItem, DisplayItemKind, PaintArtifact};

const STYLE: &str = "<style>html, body { margin: 0 } body { font: 20px/1 Ahem }\
     div { width: 80px; height: 80px; border: 10px solid red }</style>";

/// `a.png`, 30x30, and `a.svg`, 15x15; `failed.png` failed, and anything
/// else is loading.
struct Images;

impl BackgroundImages for Images {
    fn image(&self, url: &str) -> Option<(gfx::ImageData, Size)> {
        url.ends_with("a.png")
            .then(|| (gfx::ImageData::new(&b""[..]), Size::new(30, 30)))
    }

    fn image_failed(&self, url: &str) -> bool {
        url.ends_with("failed.png")
    }

    fn svg_url(&self, url: &str) -> Option<(u64, SvgNaturalSize)> {
        let natural = SvgNaturalSize {
            width: Some(15.0),
            height: Some(15.0),
            ratio: None,
        };
        url.ends_with("a.svg").then_some((7, natural))
    }

    fn svg_image(
        &self,
        image: u64,
        size: SizeF,
        _: Option<NodeId>,
    ) -> Option<(Arc<DisplayItemList>, SizeF)> {
        assert_eq!((image, size), (7, SizeF::new(15.0, 15.0)));
        let mut record = DisplayItemList::record();
        record.finalize();
        // In device pixels.
        Some((Arc::new(record), SizeF::new(30.0, 30.0)))
    }
}

fn paint_at(html: &str, dsf: f32) -> PaintArtifact {
    let (view, _) = crate::page::lay_out(&format!("{STYLE}{html}"), SizeF::new(800.0, 600.0));
    let pre = paint::pre_paint(&view, &Default::default(), dsf);
    paint::paint(&view, &pre, layout::document_size(&view), &Images)
}

fn paint_html(html: &str) -> PaintArtifact {
    paint_at(html, 1.0)
}

fn r(x: f32, y: f32, width: f32, height: f32) -> RectF {
    RectF::new(x, y, width, height)
}

fn pieces(artifact: &PaintArtifact) -> Vec<&DisplayItem> {
    artifact
        .items
        .iter()
        .filter(|item| item.kind == DisplayItemKind::BorderImage)
        .collect()
}

/// The part of the image `op` draws, and where.
fn stretched(op: &PaintOp) -> (RectF, RectF) {
    let PaintOp::DrawImage { src, dst, .. } = op else {
        panic!("{op:?}")
    };
    (src.expect("a part of it"), *dst)
}

/// Where the pieces of `html`'s border images are drawn.
fn places(html: &str) -> Vec<RectF> {
    pieces(&paint_html(html))
        .iter()
        .map(|item| item.visual_rect)
        .collect()
}

/// The tiles `op` fills with, and the only op of the record they are.
fn tiled(op: &PaintOp) -> (&TiledShader, &PaintOp, SizeF) {
    let PaintOp::DrawRect {
        flags: PaintFlags {
            shader: Some(shader),
            ..
        },
        ..
    } = op
    else {
        panic!("{op:?}")
    };
    let PaintShader::Tiled(tiled) = &**shader else {
        panic!("{shader:?}")
    };
    let ShaderImage::Record { record, size } = &tiled.image else {
        panic!("{tiled:?}")
    };
    let [op] = record.ops() else {
        panic!("{record:?}")
    };
    (tiled, op, *size)
}

fn draws_red(artifact: &PaintArtifact) -> bool {
    artifact.items.iter().any(|item| {
        matches!(&item.op, PaintOp::DrawPath { flags, .. } | PaintOp::DrawDRRect { flags, .. }
            if flags.color == Color::rgb(255, 0, 0))
    })
}

/// The corners and the edges in place of the border, over the background.
#[test]
fn a_border_image_is_drawn_in_place_of_the_border() {
    let artifact =
        paint_html("<div style='background: lime; border-image: url(http://t/a.png) 10'></div>");
    assert!(!draws_red(&artifact));
    assert_eq!(
        artifact.items[0].kind,
        DisplayItemKind::BoxDecorationBackground
    );
    let drawn: Vec<_> = pieces(&artifact)
        .iter()
        .map(|item| {
            let drawn = stretched(&item.op);
            assert_eq!(item.visual_rect, drawn.1);
            drawn
        })
        .collect();
    assert_eq!(artifact.items.len(), drawn.len() + 1);
    assert_eq!(
        drawn,
        [
            (r(0.0, 0.0, 10.0, 10.0), r(0.0, 0.0, 10.0, 10.0)),
            (r(0.0, 20.0, 10.0, 10.0), r(0.0, 90.0, 10.0, 10.0)),
            (r(20.0, 0.0, 10.0, 10.0), r(90.0, 0.0, 10.0, 10.0)),
            (r(20.0, 20.0, 10.0, 10.0), r(90.0, 90.0, 10.0, 10.0)),
            (r(10.0, 0.0, 10.0, 10.0), r(10.0, 0.0, 80.0, 10.0)),
            (r(10.0, 20.0, 10.0, 10.0), r(10.0, 90.0, 80.0, 10.0)),
            (r(0.0, 10.0, 10.0, 10.0), r(0.0, 10.0, 10.0, 80.0)),
            (r(20.0, 10.0, 10.0, 10.0), r(90.0, 10.0, 10.0, 80.0)),
        ]
    );
}

/// Neither is drawn while the image loads; the border is once it failed, and
/// for an `image-set()` of nothing that can be shown.
#[test]
fn the_border_is_drawn_for_an_image_that_failed() {
    let red = |source: &str| {
        let artifact = paint_html(&format!("<div style='border-image: {source} 10'></div>"));
        assert!(pieces(&artifact).is_empty());
        draws_red(&artifact)
    };
    assert!(!red("url(http://t/loading.png)"));
    assert!(red("url(http://t/failed.png)"));
    assert!(red(
        "image-set(url(http://t/a.png) type(\"image/unknown\"))"
    ));
    assert!(red("none"));
}

/// The image's size and its slices are in CSS px, two of its pixels each in
/// an `image-set()`'s `2x`; the area is in whole device pixels.
#[test]
fn an_image_sets_slices_are_in_css_pixels() {
    let artifact = paint_at(
        "<div style='border-image: image-set(url(http://t/a.png) 2x) 5 / 7.25px'></div>",
        2.0,
    );
    let (src, dst) = stretched(&pieces(&artifact)[3].op);
    assert_eq!(src, r(20.0, 20.0, 10.0, 10.0));
    assert_eq!(dst, r(93.0, 93.0, 7.0, 7.0));
}

/// `image-rendering` samples it.
#[test]
fn a_border_image_is_sampled_as_image_rendering_says() {
    let filter = |rendering: &str| {
        let artifact = paint_html(&format!(
            "<div style='border-image: url(http://t/a.png) 10 round; \
               image-rendering: {rendering}'></div>"
        ));
        let pieces = pieces(&artifact);
        let of = |op: &PaintOp| match op {
            PaintOp::DrawImage { filter, .. } => *filter,
            op => panic!("{op:?}"),
        };
        // A tile's image as a corner's.
        assert_eq!(of(&pieces[0].op), of(tiled(&pieces[4].op).1));
        of(&pieces[0].op)
    };
    assert_eq!(filter("auto"), FilterQuality::Medium);
    assert_eq!(filter("pixelated"), FilterQuality::None);
}

/// A tiled piece is a record of its part of the image, repeated.
#[test]
fn a_tiled_piece_is_a_record_of_it() {
    let artifact =
        paint_html("<div style='border-image: url(http://t/a.png) 10 / 20px space stretch'></div>");
    let pieces = pieces(&artifact);
    assert_eq!(pieces.len(), 8);
    // The top: 60 long, three tiles of 20 with nothing left.
    let (tiles, op, size) = tiled(&pieces[4].op);
    assert_eq!(pieces[4].visual_rect, r(20.0, 0.0, 60.0, 20.0));
    assert_eq!(tiles.tile, r(20.0, 0.0, 20.0, 20.0));
    assert_eq!((tiles.repeat_x, tiles.repeat_y), (true, false));
    assert_eq!(size, SizeF::new(10.0, 10.0));
    assert_eq!(
        stretched(op),
        (r(10.0, 0.0, 10.0, 10.0), r(0.0, 0.0, 10.0, 10.0))
    );
    // The left isn't tiled.
    assert_eq!(
        stretched(&pieces[6].op),
        (r(0.0, 10.0, 10.0, 10.0), r(0.0, 20.0, 20.0, 60.0))
    );
    let artifact =
        paint_html("<div style='border-image: url(http://t/a.png) 10 / 25px space'></div>");
    let (tiles, ..) = tiled(&self::pieces(&artifact)[4].op);
    // 50 long: two of 25.
    assert_eq!(tiles.spacing, SizeF::new(0.0, 0.0));
    let artifact =
        paint_html("<div style='border-image: url(http://t/a.png) 10 / 15px space'></div>");
    let (tiles, ..) = tiled(&self::pieces(&artifact)[4].op);
    // 70 long: four of 15, and 2 round each.
    assert_eq!(tiles.tile, r(17.0, 0.0, 15.0, 15.0));
    assert_eq!(tiles.spacing, SizeF::new(2.0, 0.0));
}

/// A gradient has no size: it is as big as the area, and each piece shows
/// its part of it.
#[test]
fn a_gradient_is_as_big_as_the_area() {
    let artifact = paint_html(
        "<div style='border-image: linear-gradient(to right, red, blue) 20 fill'></div>",
    );
    let pieces = pieces(&artifact);
    assert_eq!(pieces.len(), 9);
    // Where the start and the end of the gradient are, in the page.
    let line = |item: &DisplayItem| {
        let PaintOp::DrawRect { rect, flags } = &item.op else {
            panic!("{:?}", item.op)
        };
        assert_eq!(*rect, item.visual_rect);
        let Some(PaintShader::Gradient(shader)) = flags.shader.as_deref() else {
            panic!("{flags:?}")
        };
        let GradientShaderKind::Linear { start, end } = shader.kind else {
            panic!("{shader:?}")
        };
        (
            shader.transform.map_point(start).x,
            shader.transform.map_point(end).x,
        )
    };
    // The first 20 of 100 in the 10 of the corner, half as big.
    assert_eq!(pieces[0].visual_rect, r(0.0, 0.0, 10.0, 10.0));
    assert_eq!(line(pieces[0]), (0.0, 50.0));
    // The last 20.
    assert_eq!(pieces[2].visual_rect, r(90.0, 0.0, 10.0, 10.0));
    assert_eq!(line(pieces[2]), (50.0, 100.0));
    // The 60 in the middle in 80.
    assert_eq!(pieces[8].visual_rect, r(10.0, 10.0, 80.0, 80.0));
    let (start, end) = line(pieces[8]);
    assert!(
        (start - (10.0 - 20.0 * 80.0 / 60.0)).abs() < 1e-3,
        "{start}"
    );
    assert!((end - start - 100.0 * 80.0 / 60.0).abs() < 1e-3, "{end}");
}

/// An SVG image's paint is drawn whole, moved for the piece to show, and cut
/// to it.
#[test]
fn an_svg_images_pieces_are_records() {
    let artifact =
        paint_html("<div style='border-image: url(http://t/a.svg) 5 / 10px repeat'></div>");
    let pieces = pieces(&artifact);
    let part = |op: &PaintOp| {
        let PaintOp::DrawRecord { record, size, dst } = op else {
            panic!("{op:?}")
        };
        let [
            PaintOp::DrawRecord {
                size: space,
                dst: whole,
                ..
            },
        ] = record.ops()
        else {
            panic!("{record:?}")
        };
        assert_eq!(*space, SizeF::new(30.0, 30.0));
        (*whole, *size, *dst)
    };
    // The bottom right corner.
    assert_eq!(
        part(&pieces[3].op),
        (
            r(-10.0, -10.0, 15.0, 15.0),
            SizeF::new(5.0, 5.0),
            r(90.0, 90.0, 10.0, 10.0)
        )
    );
    // The right edge's tile.
    let (tiles, op, size) = tiled(&pieces[7].op);
    assert_eq!(
        (part(op).0, size, tiles.tile),
        (
            r(-10.0, -5.0, 15.0, 15.0),
            SizeF::new(5.0, 5.0),
            r(90.0, 45.0, 10.0, 10.0)
        )
    );
}

/// `border-image-outset`: numbers of the border's width, and lengths. What
/// is drawn out there is in the box's ink, or it would be culled.
#[test]
fn an_outset_moves_the_pieces_out() {
    let html = "<div style='margin: 100px; border-image: url(http://t/a.png) 10 / 1 / 2 5px 0 1px'>\
         </div>";
    // From 20 above the border box and 1 to its left, to 5 to its right.
    let places = places(html);
    assert_eq!(places[0], r(99.0, 80.0, 10.0, 10.0));
    assert_eq!(places[3], r(195.0, 190.0, 10.0, 10.0));
    let (view, _) = crate::page::lay_out(&format!("{STYLE}{html}"), SizeF::new(800.0, 600.0));
    let body = &view.children[0].fragment.children[0].fragment;
    assert_eq!(body.children[0].fragment.ink, r(-1.0, -20.0, 106.0, 120.0));
    // Not without an image.
    let html = "<div style='border-image-outset: 2'></div>";
    let (view, _) = crate::page::lay_out(&format!("{STYLE}{html}"), SizeF::new(800.0, 600.0));
    let body = &view.children[0].fragment.children[0].fragment;
    assert_eq!(body.children[0].fragment.ink, r(0.0, 0.0, 100.0, 100.0));
}

/// Without a border there is still one with widths of its own, but nothing
/// for `border-image-width`'s initial 1.
#[test]
fn a_border_image_does_not_need_a_border() {
    let html = |width: &str| {
        format!("<div style='border: none; border-image: url(http://t/a.png) 10 {width}'></div>")
    };
    assert!(places(&html("")).is_empty());
    assert_eq!(places(&html("/ 10px")).len(), 8);
    // The middle alone.
    assert_eq!(places(&html("fill")), [r(0.0, 0.0, 80.0, 80.0)]);
    assert!(places(&html("fill; visibility: hidden")).is_empty());
}

/// An inline element's part on each line has the start's side where it
/// starts and the end's where it ends.
#[test]
fn an_inline_elements_lines_have_their_sides() {
    let places = places(
        "<div style='border: none; width: 60px; line-height: 100px'>\
           <span style='border: 2px solid red; \
             border-image: url(http://t/a.png) 10 / 2px / 1px'>XX XX XX</span></div>",
    );
    let line = |y: f32| {
        let on = |place: &&RectF| place.y >= y && place.bottom() <= y + 100.0;
        let pieces: Vec<_> = places.iter().filter(on).copied().collect();
        let all = pieces.iter().copied().reduce(|a, b| a.union(&b));
        (pieces.len(), all.unwrap())
    };
    // The border goes 2 out of the text, and the image 1 more: at the top
    // and the bottom of each, but the start and the end alone.
    assert_eq!(line(0.0), (5, r(-1.0, 37.0, 43.0, 26.0)));
    assert_eq!(line(100.0), (2, r(0.0, 137.0, 40.0, 26.0)));
    assert_eq!(line(200.0), (5, r(0.0, 237.0, 43.0, 26.0)));
}

/// `border-collapse: collapse`: css-backgrounds 3 gives the tables' inner
/// elements none, and the table draws the borders.
#[test]
fn collapsed_borders_have_no_image() {
    let table = |collapse: &str| {
        places(&format!(
            "<table style='border-collapse: {collapse}'><td style='width: 50px; height: 50px; \
               border: 10px solid red; border-image: url(http://t/a.png) 10'></td></table>"
        ))
        .len()
    };
    assert_eq!(table("separate"), 8);
    assert_eq!(table("collapse"), 0);
}
