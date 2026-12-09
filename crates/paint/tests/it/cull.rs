//! What paint culls: a box whose ink, with what snapping may add, is
//! outside the cull rect of the state it is judged in records nothing, nor
//! does what is in it but the stacked boxes, judged where they are painted.
//! A state's cull rect is its clips', mapped into its space, out to a
//! transform the compositor moves (the scroll of a container that is a
//! layer or of the main frame, a sticky box it moves) or to the output clip
//! of a filter that moves pixels. (Debug builds check the targets for hit
//! testing against the fragment tree, culled the same.)

use std::sync::Arc;

use gfx::{ImageData, PointF, Size, SizeF};
use paint::{DisplayItemKind, PaintArtifact, PaintController};

use crate::page::{Frames, Page};

const VIEWPORT: SizeF = SizeF::new(800.0, 600.0);

/// `page` painted with its scroll containers `scroll`ed (by id), at
/// `device_scale_factor`, and how many boxes it culled.
fn paint_scrolled(
    page: &mut Page,
    scroll: &[(&str, PointF)],
    device_scale_factor: f32,
    images: &dyn paint::BackgroundImages,
) -> (Arc<PaintArtifact>, usize) {
    let view = page.lay_out(VIEWPORT);
    let offsets: paint::ScrollOffsets = scroll
        .iter()
        .map(|&(id, offset)| (page.id(id), offset))
        .collect();
    let pre = paint::pre_paint(&view, &offsets, device_scale_factor);
    let mut controller = PaintController::default();
    let artifact = controller.paint(&view, &pre, layout::document_size(&view), images);
    (artifact, controller.culled_for_testing())
}

/// `html` painted, its page, and how many boxes it culled.
fn paint(html: &str) -> (Arc<PaintArtifact>, Page, usize) {
    let mut page = Page::new(html);
    let (artifact, culled) = paint_scrolled(&mut page, &[], 1.0, &());
    (artifact, page, culled)
}

/// Those of the elements `ids` that have items in `artifact`.
fn painted<'a>(artifact: &PaintArtifact, page: &Page, ids: &[&'a str]) -> Vec<&'a str> {
    ids.iter()
        .copied()
        .filter(|id| {
            let node = page.id(id);
            artifact.items.iter().any(|item| item.client == Some(node))
        })
        .collect()
}

const CLIPS: &str = "<style>html, body { margin: 0 } \
    .s { width: 100px; height: 50px; overflow: hidden } \
    .box { width: 10px; height: 10px; background-color: green }</style>";

/// A box wholly outside the clip of an `overflow: hidden` box records
/// nothing, neither items nor targets for hit testing; one inside or
/// across its edge does, and so does one outside by less than snapping may
/// add (3 device pixels).
#[test]
fn boxes_outside_a_clip_record_nothing() {
    let (artifact, page, _) = paint(
        "<style>html, body { margin: 0 } #s { width: 100px; height: 50px; overflow: hidden } \
         #s > div { width: 20px; height: 10px; background-color: green }</style>\
         <div id=s><div id=right style='margin-left: 104px'></div><div id=inside></div>\
         <div id=across style='margin-top: 25px'></div><div id=near style='margin-top: -3px'></div>\
         <div id=below></div></div>",
    );
    let ids = ["right", "inside", "across", "near", "below"];
    assert_eq!(
        painted(&artifact, &page, &ids),
        ["inside", "across", "near"]
    );
    let targets = &artifact.hit_test.rects;
    for (x, y, recorded) in [
        (104.0, 0.0, false),
        (0.0, 10.0, true),
        (0.0, 45.0, true),
        (0.0, 52.0, true),
        (0.0, 62.0, false),
    ] {
        let target = gfx::RectF::new(x, y, 20.0, 10.0);
        assert_eq!(
            targets.contains(&target),
            recorded,
            "{target:?} in {targets:?}"
        );
    }
}

/// On each side, a box as far outside the clip as snapping may add (3
/// device pixels) is culled, one a pixel less isn't. Nothing shows in an
/// empty clip.
#[test]
fn a_box_is_culled_on_each_side_of_the_clip() {
    let (artifact, page, culled) = paint(&format!(
        "{CLIPS}\
         <div class=s><div id=above class=box style='margin-top: -13px'></div></div>\
         <div class=s><div id=above_near class=box style='margin-top: -12px'></div></div>\
         <div class=s><div id=left class=box style='margin-left: -13px'></div></div>\
         <div class=s><div id=left_near class=box style='margin-left: -12px'></div></div>\
         <div class=s><div id=right class=box style='margin-left: 103px'></div></div>\
         <div class=s><div id=right_near class=box style='margin-left: 102px'></div></div>\
         <div class=s><div id=below class=box style='margin-top: 53px'></div></div>\
         <div class=s><div id=below_near class=box style='margin-top: 52px'></div></div>\
         <div class=s style='height: 0'><div id=empty class=box></div></div>"
    ));
    let ids = [
        "above",
        "above_near",
        "left",
        "left_near",
        "right",
        "right_near",
        "below",
        "below_near",
        "empty",
    ];
    assert_eq!(
        painted(&artifact, &page, &ids),
        ["above_near", "left_near", "right_near", "below_near"]
    );
    assert_eq!(culled, 5);
}

/// What snapping may add is in device pixels: a box 2 CSS px outside the
/// clip is kept at 1 device pixel per CSS px, culled at 3.
#[test]
fn the_slack_for_snapping_is_in_device_pixels() {
    let html = format!("{CLIPS}<div class=s><div class=box style='margin-top: 52px'></div></div>");
    for (device_scale_factor, culled) in [(1.0, 0), (3.0, 1)] {
        let mut page = Page::new(&html);
        let (_, counted) = paint_scrolled(&mut page, &[], device_scale_factor, &());
        assert_eq!(counted, culled, "at {device_scale_factor}");
    }
}

/// Nothing in a culled box is painted but what is stacked: not its text,
/// its outline, the boxes and floats in it; nor those of a culled float,
/// stacking context, atomic inline or flex item. Nor is what is in those
/// walked: the floats in them aren't looked for, and so not culled each.
#[test]
fn nothing_in_a_culled_box_is_painted() {
    let (artifact, page, culled) = paint(&format!(
        "{CLIPS}\
         <div class=s><div style='height: 60px'></div>\
         <div id=outlined class=box style='outline: 1px solid'>text<div id=child class=box></div>\
         <div class=box style='float: left'></div></div></div>\
         <div class=s><div id=context class=box style='position: relative; z-index: 0; margin-top: 60px'>\
         text<div id=context_child class=box></div></div></div>\
         <div class=s><div style='height: 10px'><div id=float class=box style='float: left; margin-top: 60px'>\
         <div id=float_child class=box>text</div></div></div></div>\
         <div class=s style='white-space: nowrap'><span style='display: inline-block; width: 200px'></span>\
         <span id=atomic class=box style='display: inline-block'>text<span style='float: left'>f</span></span></div>\
         <div class=s style='display: flex'><div style='flex: none; width: 200px'></div>\
         <div id=item class=box style='flex: none'>text<div style='float: left'>f</div></div></div>"
    ));
    let ids = [
        "outlined",
        "child",
        "context",
        "context_child",
        "float",
        "float_child",
        "atomic",
        "item",
    ];
    assert_eq!(painted(&artifact, &page, &ids), [""; 0]);
    let text = artifact
        .items
        .iter()
        .filter(|item| item.kind == DisplayItemKind::Text)
        .count();
    assert_eq!(text, 0);
    assert_eq!(culled, 5);
}

/// What is in a culled box but stacked is judged where it is painted: a
/// box positioned inside the clip is painted, one left outside isn't. A
/// float pulled into the clip is in its parent's ink, which then isn't
/// culled.
#[test]
fn stacked_boxes_and_floats_in_a_box_outside_the_clip() {
    let (artifact, page, _) = paint(
        "<style>html, body { margin: 0 } \
         #s { width: 100px; height: 50px; overflow: hidden; position: relative } \
         .box { width: 10px; height: 10px; background-color: green }</style>\
         <div id=s><div id=far class=box style='margin-top: 200px'>\
         <div id=placed class=box style='position: absolute; top: 0; left: 0'></div>\
         <div id=left class=box style='position: relative'></div></div>\
         <div id=parent class=box style='margin-top: 100px'>\
         <div id=pulled class=box style='float: left; margin-top: -300px'></div></div></div>",
    );
    let ids = ["far", "placed", "left", "parent", "pulled"];
    assert_eq!(
        painted(&artifact, &page, &ids),
        ["placed", "parent", "pulled"]
    );
}

/// A box under a transform is judged in its space, against the clip mapped
/// into it, through each transform between: one moved out by a
/// translation is culled, one moved in isn't; one moved out by two, or by
/// a translation and then a scale, is; one outside is culled, but not
/// turned so that it reaches in.
#[test]
fn the_cull_rect_is_mapped_through_transforms() {
    let (artifact, page, _) = paint(&format!(
        "{CLIPS}<style>.bar {{ width: 100px; height: 4px; background-color: green }}</style>\
         <div class=s><div id=moved_out class=bar style='transform: translateY(60px)'></div></div>\
         <div class=s><div id=moved_in class=bar style='margin-top: 100px; transform: translateY(-100px)'></div></div>\
         <div class=s><div style='transform: translateY(30px)'>\
         <div id=twice class=bar style='transform: translateY(30px)'></div></div></div>\
         <div class=s><div style='transform: scale(2); transform-origin: 0 0'>\
         <div id=scaled_after class=bar style='transform: translateY(30px)'></div></div></div>\
         <div class=s><div id=flat class=bar style='margin-top: 93px'></div></div>\
         <div class=s><div id=turned class=bar style='margin-top: 93px; transform: rotate(90deg)'></div></div>"
    ));
    let ids = [
        "moved_out",
        "moved_in",
        "twice",
        "scaled_after",
        "flat",
        "turned",
    ];
    assert_eq!(painted(&artifact, &page, &ids), ["moved_in", "turned"]);
}

/// A clip around a filter that moves pixels culls nothing under it: what
/// the filter draws may be moved into the clip. One in the filter does, as
/// it cuts what goes in. A filter that only changes colours culls as none
/// does. A box with a filter of its own that moves pixels is judged
/// outside it, by its ink, which takes in how far the filter reaches: kept
/// near the clip, culled far from it.
#[test]
fn filters_that_move_pixels() {
    let (artifact, page, _) = paint(&format!(
        "{CLIPS}\
         <div class=s><div style='filter: blur(2px)'><div style='height: 200px'></div>\
         <div id=under_blur class=box></div></div></div>\
         <div class=s><div style='filter: blur(2px)'><div class=s><div style='height: 200px'></div>\
         <div id=clipped_in_blur class=box></div></div></div></div>\
         <div class=s><div style='filter: grayscale(1)'><div style='height: 200px'></div>\
         <div id=under_grayscale class=box></div></div></div>\
         <div class=s><div id=blurred_near class=box style='margin-top: 58px; filter: blur(4px)'></div></div>\
         <div class=s><div id=plain_near class=box style='margin-top: 58px'></div></div>\
         <div class=s><div id=blurred_far class=box style='margin-top: 80px; filter: blur(4px)'></div></div>"
    ));
    let ids = [
        "under_blur",
        "clipped_in_blur",
        "under_grayscale",
        "blurred_near",
        "plain_near",
        "blurred_far",
    ];
    assert_eq!(
        painted(&artifact, &page, &ids),
        ["under_blur", "blurred_near"]
    );
}

/// What the compositor scrolls without paint isn't culled: the content of
/// a scroll container that is a layer, and the main frame's document.
#[test]
fn what_the_compositor_scrolls_is_not_culled() {
    let (artifact, page, _) = paint(
        "<style>html, body { margin: 0 } .s { width: 100px; height: 50px } \
         .box { width: 10px; height: 10px; background-color: green }</style>\
         <div class=s style='overflow: scroll'><div id=scrolled class=box style='margin-top: 200px'></div></div>\
         <div class=s style='overflow: hidden'><div id=hidden class=box style='margin-top: 200px'></div></div>\
         <div id=below class=box style='margin-top: 5000px'></div>",
    );
    let ids = ["scrolled", "hidden", "below"];
    assert_eq!(painted(&artifact, &page, &ids), ["scrolled", "below"]);
}

/// A sticky box the compositor moves (stuck to the main frame's viewport)
/// may be moved into a clip around it: what is in it isn't culled by that
/// clip. A box not sticky there is.
#[test]
fn a_sticky_box_the_compositor_moves_is_not_culled_by_clips_around_it() {
    for (position, shown) in [("sticky", true), ("relative", false)] {
        let (artifact, page, _) = paint(&format!(
            "<style>html, body {{ margin: 0 }}</style>\
             <div style='overflow: clip; height: 50px'><div style='height: 100px'></div>\
             <div style='position: {position}; top: 0'>\
             <div id=in style='height: 10px; background-color: green'></div></div></div>\
             <div style='height: 2000px'></div>"
        ));
        assert_eq!(
            painted(&artifact, &page, &["in"]).len(),
            usize::from(shown),
            "{position}"
        );
    }
}

/// A child frame's document is culled by its viewport when the user can't
/// scroll it (`scrolling=no`): only script moves it, and paint follows.
/// When the user can, the compositor scrolls it: nothing is culled.
#[test]
fn a_child_frame_the_user_cant_scroll_is_culled_by_its_viewport() {
    for scrollable in [true, false] {
        let mut frames = Frames::new();
        let page = frames.lay_out(
            "<style>body { margin: 0 }</style>\
             <iframe id=f style='display: block; border: 0; width: 100px; height: 60px'></iframe>",
            VIEWPORT,
        );
        let child = frames.lay_out(
            "<style>body { margin: 0 } div { height: 10px; background-color: green }</style>\
             <div id=top></div><div id=far style='margin-top: 200px'></div>",
            SizeF::new(100.0, 60.0),
        );
        let mut frame = frames.child_frame(&child, PointF::new(0.0, 0.0));
        frame.user_scrollable_x = scrollable;
        frame.user_scrollable_y = scrollable;
        let child_frames = paint::ChildFrames::from_iter([(frames.id("f"), frame)]);
        let pre = paint::pre_paint_frame_tree(
            &page,
            &Default::default(),
            &Default::default(),
            &child_frames,
            1.0,
            PointF::new(0.0, 0.0),
            None,
        );
        let artifact = paint::paint(&page, &pre, layout::document_size(&page), &());
        let has = |id| {
            let node = frames.id(id);
            artifact.items.iter().any(|item| item.client == Some(node))
        };
        assert!(has("top"), "{scrollable}");
        assert_eq!(has("far"), scrollable);
    }
}

/// A culled box's caret isn't painted either, though it may reach past the
/// box (in an empty editable element shorter than a line, which here has
/// no height): it is painted with the box, after the same check (Blink's
/// `BoxFragmentPainter::PaintInternal` returns before
/// `PaintCaretsIfNeeded`).
#[test]
fn a_culled_boxs_caret_is_not_painted() {
    struct Caret(paint::Caret);
    impl paint::BackgroundImages for Caret {
        fn image(&self, _: &str) -> Option<(ImageData, Size)> {
            None
        }

        fn caret(&self) -> Option<paint::Caret> {
            Some(self.0)
        }
    }
    let html = "<style>html, body { margin: 0 } \
                #s { width: 100px; height: 50px; overflow: hidden }</style>\
                <div id=s><div id=e contenteditable style='height: 0'></div>\
                <div style='height: 200px'></div></div>";
    for (scrolled, painted) in [(0.0, 1), (30.0, 0)] {
        let mut page = Page::new(html);
        let e = page.id("e");
        let caret = Caret(paint::Caret {
            at: paint::CaretPosition::Empty {
                element: e,
                ascent: 16.0,
                descent: 4.0,
                line_height: 20.0,
            },
            block: e,
        });
        let scroll = [("s", PointF::new(0.0, scrolled))];
        let (artifact, _) = paint_scrolled(&mut page, &scroll, 1.0, &caret);
        let carets = artifact
            .items
            .iter()
            .filter(|item| item.kind == DisplayItemKind::Caret)
            .count();
        assert_eq!(carets, painted, "scrolled {scrolled}");
    }
}
