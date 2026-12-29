//! The images of `content` and of list items' markers: what each is drawn
//! as, where layout put it.

use std::sync::Arc;

use compositor_paint::{
    DisplayItemList, FilterQuality, GradientShaderKind, PaintOp, PaintShader, ShaderImage,
};
use gfx::{Affine, NodeId, RectF, SizeF};
use paint::{DisplayItem, DisplayItemKind, PaintArtifact, PaintImages};

const STYLE: &str = "<style>html, body { margin: 0 } body { font: 20px/1 Ahem }\
     ul { margin: 0; padding-left: 100px }</style>";

/// The one SVG image there is.
struct Images;

impl PaintImages for Images {
    fn svg_image(
        &self,
        image: u64,
        size: SizeF,
        _: Option<NodeId>,
    ) -> Option<(Arc<DisplayItemList>, SizeF)> {
        assert_eq!(image, crate::page::SVG_IMAGE);
        let mut record = DisplayItemList::record();
        record.finalize();
        Some((Arc::new(record), size))
    }
}

fn paint_at(html: &str, dsf: f32) -> PaintArtifact {
    let (view, _) = crate::page::lay_out(&format!("{STYLE}{html}"), SizeF::new(800.0, 600.0));
    let pre = paint::pre_paint(&view, &Default::default(), dsf);
    paint::paint(
        &view,
        &pre,
        layout::document_size(&view),
        &Images,
        &mut Default::default(),
    )
}

fn images(artifact: &PaintArtifact) -> Vec<&DisplayItem> {
    let items = artifact.items.iter();
    items
        .filter(|item| item.kind == DisplayItemKind::Image)
        .collect()
}

fn r(x: f32, y: f32, width: f32, height: f32) -> RectF {
    RectF::new(x, y, width, height)
}

/// Each kind of image, in a pseudo-element, in a marker and in place of an
/// element; none that is hidden, loading or failed.
#[test]
fn each_kind_of_image_is_drawn() {
    let gradient = "linear-gradient(red, blue)";
    for (image, size) in [
        ("url(http://t/a.png)", (20.0, 10.0)),
        ("url(http://t/a.svg)", (15.0, 15.0)),
    ] {
        let artifact = paint_at(
            &format!(
                "<style>div::before {{ content: {image} }}</style><div></div>
                 <ul><li style='list-style-image: {image}'></ul><p style='content: {image}; margin: 0'>"
            ),
            1.0,
        );
        let (width, height) = size;
        let want = [
            r(0.0, 16.0 - height, width, height),
            r(100.0 - 7.0 - width, 36.0 - height, width, height),
            r(0.0, 40.0, width, height),
        ];
        let items = images(&artifact);
        let got: Vec<_> = items.iter().map(|item| item.visual_rect).collect();
        assert_eq!(got, want, "{image}");
        for item in items {
            let dst = match &item.op {
                PaintOp::DrawImage { src: None, dst, .. } if width == 20.0 => dst,
                PaintOp::DrawRecord { size, dst, .. } if width == 15.0 => {
                    assert_eq!(*size, SizeF::new(15.0, 15.0));
                    dst
                }
                op => panic!("{image}: {op:?}"),
            };
            assert_eq!(*dst, item.visual_rect);
        }
    }
    for (content, style) in [
        (gradient, "visibility: hidden; height: 20px"),
        ("url(http://t/a.png)", "visibility: hidden"),
        ("url(http://t/a.svg)", "visibility: hidden"),
        ("url(http://t/loading.png)", ""),
        ("url(http://t/failed.png)", ""),
        // As high as its box: not at all.
        (gradient, ""),
    ] {
        let artifact = paint_at(
            &format!(
                "<style>div::before {{ content: {content} }}</style><div style='{style}'></div>"
            ),
            1.0,
        );
        assert_eq!(images(&artifact).len(), 0, "{content} {style}");
    }
}

/// A gradient is made for its box's size, in whole device pixels, and drawn
/// there once.
#[test]
fn a_gradient_is_drawn_as_big_as_its_box() {
    let artifact = paint_at(
        "<style>div { width: 40.3px; height: 30px; margin: 5.2px 0 0 1px; image-rendering: pixelated }
           div::before { content: linear-gradient(90deg, red, blue) }</style><div></div>",
        2.0,
    );
    let items = images(&artifact);
    let [item] = &items[..] else {
        panic!("{items:?}")
    };
    let PaintOp::DrawRect { rect, flags } = &item.op else {
        panic!("{:?}", item.op)
    };
    let at = r(1.0, 5.0, 40.5, 30.0);
    assert_eq!((*rect, item.visual_rect), (at, at));
    let Some(PaintShader::Tiled(tiled)) = flags.shader.as_deref() else {
        panic!("{flags:?}")
    };
    assert_eq!(
        (tiled.tile, tiled.repeat_x, tiled.repeat_y, tiled.transform),
        (at, false, false, Affine::IDENTITY)
    );
    assert_eq!(tiled.filter, FilterQuality::None);
    let ShaderImage::Gradient(gradient) = &tiled.image else {
        panic!("{:?}", tiled.image)
    };
    let GradientShaderKind::Linear { start, end } = &gradient.kind else {
        panic!("{gradient:?}")
    };
    assert_eq!((start.x, end.x), (0.0, 40.5));
}
