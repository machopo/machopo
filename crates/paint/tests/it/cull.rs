//! What paint culls: a box whose ink, with what snapping may add, is
//! outside the cull rect of the state it is judged in records nothing, nor
//! does what is in it but the stacked boxes, judged where they are painted.
//! A state's cull rect is its clips', mapped into its space, out to a
//! transform the compositor moves (the scroll of a container that is a
//! layer or of the main frame, a sticky box it moves) or to the output clip
//! of a filter that moves pixels. Where the compositor scrolls, paint
//! records as far as a rect around the scrollport, kept until scrolled far
//! enough, if the frame gives it the scroll offsets first (the renderer
//! always does). (Debug builds check the targets for hit testing against
//! the fragment tree, culled the same.)

use std::sync::Arc;

use gfx::{PointF, SizeF};
use paint::{DisplayItemKind, PaintArtifact, PaintController};

use crate::page::{Frames, Page, find};

const VIEWPORT: SizeF = SizeF::new(800.0, 600.0);

/// `page` painted with its scroll containers `scroll`ed (by id), at
/// `device_scale_factor`, and how many boxes it culled.
fn paint_scrolled(
    page: &mut Page,
    scroll: &[(&str, PointF)],
    device_scale_factor: f32,
    images: &dyn paint::PaintImages,
) -> (Arc<PaintArtifact>, usize) {
    let view = page.lay_out(VIEWPORT);
    let offsets: paint::ScrollOffsets = scroll
        .iter()
        .map(|&(id, offset)| (page.id(id), offset))
        .collect();
    let pre = paint::pre_paint(&view, &offsets, device_scale_factor);
    let mut controller = PaintController::default();
    let artifact = controller.paint(
        &view,
        &pre,
        layout::document_size(&view),
        images,
        &mut Default::default(),
    );
    (artifact, controller.culled_for_testing())
}

/// The frame's viewport as a test gives it to paint, which records what
/// the compositor scrolls around it.
#[derive(Clone, Copy)]
struct Frame {
    size: SizeF,
    /// Its scroll offset.
    at: PointF,
    user_scrollable: bool,
    main_frame: bool,
}

impl Frame {
    /// The main frame's, 800×600, the user scrolling it, scrolled to `y`.
    fn at(y: f32) -> Self {
        Self {
            size: VIEWPORT,
            at: PointF::new(0.0, y),
            user_scrollable: true,
            main_frame: true,
        }
    }
}

/// `page` laid out in `frame`'s viewport (800×600 if none) and painted by
/// `controller` recording what the compositor scrolls as the frame does:
/// around its viewport, if it has one (`frame`), and its scroll containers
/// `scroll`ed (by id). With whether a record changed first.
fn paint_recording(
    page: &mut Page,
    controller: &mut PaintController,
    frame: Option<Frame>,
    scroll: &[(&str, PointF)],
) -> (Arc<PaintArtifact>, bool) {
    let size = frame.map_or(VIEWPORT, |frame| frame.size);
    let view = page.lay_out(size);
    let offsets: paint::ScrollOffsets = scroll
        .iter()
        .map(|&(id, offset)| (page.id(id), offset))
        .collect();
    let pre = paint::pre_paint(&view, &offsets, 1.0);
    let document = layout::document_size(&view);
    let viewport = frame.map(|frame| {
        let viewport = paint::Viewport {
            size,
            document,
            origin: layout::document_origin(&view),
            user_scrollable_x: frame.user_scrollable,
            user_scrollable_y: frame.user_scrollable,
            main_frame: frame.main_frame,
        };
        (viewport, frame.at)
    });
    let composited = paint::composited_scrollers(&pre.trees);
    let viewport = viewport.as_ref().map(|(viewport, at)| (viewport, *at));
    let recorded_anew = controller.update_scroll_records(&pre, &composited, &offsets, viewport);
    let artifact = controller.paint(&view, &pre, document, &(), &mut Default::default());
    (artifact, recorded_anew)
}

/// `html` painted recording what the compositor scrolls as the main frame
/// does, its viewport at the document's start, and its page.
fn paint_near(html: &str) -> (Arc<PaintArtifact>, Page) {
    paint_near_in(html, Frame::at(0.0))
}

/// `html` painted recording what the compositor scrolls as a frame with
/// viewport `frame` does, and its page.
fn paint_near_in(html: &str, frame: Frame) -> (Arc<PaintArtifact>, Page) {
    let mut page = Page::new(html);
    let (artifact, _) =
        paint_recording(&mut page, &mut PaintController::default(), Some(frame), &[]);
    (artifact, page)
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
        let artifact = paint::paint(
            &page,
            &pre,
            layout::document_size(&page),
            &(),
            &mut Default::default(),
        );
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
    impl paint::PaintImages for Caret {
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
                color: None,
                allow_lines: false,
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

const NEAR: &str = "<style>html, body { margin: 0 } \
    .box { height: 10px; background-color: green }</style>";

/// The frame's viewport, which the user scrolls only down, records the
/// document as far as 4000 px below it (Blink's default): a box 3 px
/// farther, as far as snapping may add, isn't painted. Nor one above the
/// document's start, which no scrolling shows.
#[test]
fn the_viewport_records_the_document_near_it() {
    let (artifact, page) = paint_near(&format!(
        "{NEAR}<div id=above class=box style='position: absolute; top: -50px; width: 10px'></div>\
         <div id=top class=box></div>\
         <div id=near class=box style='margin-top: 4580px'></div>\
         <div id=far class=box style='margin-top: 23px'></div>\
         <div style='height: 20000px'></div>"
    ));
    let ids = ["above", "top", "near", "far"];
    assert_eq!(painted(&artifact, &page, &ids), ["top", "near"]);
}

/// The viewport's record stays where it was until the viewport is scrolled
/// 512 px from there (Blink's default) toward what it doesn't record,
/// either way, to where the record reaches more than 512 px past it: then
/// it records around where it is. Scrolled to where the record reaches the
/// document's end, though no farther than that past it, it records anew
/// too: scrolling on would never show more. Not once it reaches all there
/// is that way.
#[test]
fn the_viewports_record_moves_once_scrolled_far_enough() {
    let mut page = Page::new(&format!(
        "{NEAR}<div id=top class=box></div>\
         <div id=far class=box style='margin-top: 4630px'></div>\
         <div id=end class=box style='margin-top: 4840px'></div>"
    ));
    let mut controller = PaintController::default();
    let ids = ["top", "far", "end"];
    let mut scroll_to = |y: f32| {
        let frame = Some(Frame::at(y));
        let (artifact, recorded_anew) = paint_recording(&mut page, &mut controller, frame, &[]);
        (painted(&artifact, &page, &ids), recorded_anew)
    };
    assert_eq!(scroll_to(0.0), (vec!["top"], true));
    assert_eq!(scroll_to(511.0), (vec!["top"], false));
    // Up from there is no farther.
    assert_eq!(scroll_to(0.0), (vec!["top"], false));
    // Reaching 5112 px, as far as 4600 and 512.
    assert_eq!(scroll_to(512.0), (vec!["top"], false));
    assert_eq!(scroll_to(513.0), (vec!["top", "far"], true));
    // From 388 px to 8988.
    assert_eq!(scroll_to(4388.0), (vec!["far"], true));
    // Reaching the end, 9500 px, as far as 8988 and 512.
    assert_eq!(scroll_to(4900.0), (vec!["far", "end"], true));
    assert_eq!(scroll_to(5500.0), (vec!["far", "end"], false));
    // Back up, toward the start it doesn't reach.
    assert_eq!(scroll_to(4300.0), (vec!["far"], true));
    // Reaching the start, as far as 300 and 512.
    assert_eq!(scroll_to(3788.0), (vec!["top", "far"], true));
}

/// A viewport the user scrolls both ways records half as far each way,
/// 2000 px; what one way can't use, as far as it doesn't scroll, goes to
/// the other.
#[test]
fn a_viewport_scrolled_both_ways_records_half_as_far_each_way() {
    let style = "<style>html, body { margin: 0 } \
                 .box { position: absolute; width: 10px; height: 10px; background-color: green }</style>";
    let (artifact, page) = paint_near(&format!(
        "{style}<div id=right class=box style='left: 2780px; top: 0'></div>\
         <div id=past_right class=box style='left: 2810px; top: 0'></div>\
         <div id=below class=box style='left: 0; top: 2580px'></div>\
         <div id=past_below class=box style='left: 0; top: 2610px'></div>\
         <div style='width: 5000px; height: 9000px'></div>"
    ));
    let ids = ["right", "past_right", "below", "past_below"];
    assert_eq!(painted(&artifact, &page, &ids), ["right", "below"]);
    // 300 px to scroll across: the other 1700 go down.
    let (artifact, page) = paint_near(&format!(
        "{style}<div id=below class=box style='left: 0; top: 2610px'></div>\
         <div id=far_below class=box style='left: 0; top: 4280px'></div>\
         <div id=past_far_below class=box style='left: 0; top: 4310px'></div>\
         <div style='width: 1100px; height: 9000px'></div>"
    ));
    let ids = ["below", "far_below", "past_far_below"];
    assert_eq!(painted(&artifact, &page, &ids), ["below", "far_below"]);
    // 300 px to scroll down: the other 1700 go across.
    let (artifact, page) = paint_near(&format!(
        "{style}<div id=far_right class=box style='left: 4480px; top: 0'></div>\
         <div id=past_far_right class=box style='left: 4510px; top: 0'></div>\
         <div style='width: 9000px; height: 900px'></div>"
    ));
    let ids = ["far_right", "past_far_right"];
    assert_eq!(painted(&artifact, &page, &ids), ["far_right"]);
}

/// A viewport the user can't scroll (`overflow: hidden`), which script
/// scrolls, records only what it shows, anew wherever it is scrolled.
#[test]
fn a_viewport_the_user_cant_scroll_records_what_it_shows() {
    let mut page = Page::new(&format!(
        "{NEAR}<style>html {{ overflow: hidden }}</style>\
         <div id=top class=box></div>\
         <div id=below class=box style='margin-top: 600px'></div>\
         <div style='width: 2000px; height: 9000px'></div>"
    ));
    let mut controller = PaintController::default();
    let ids = ["top", "below"];
    let mut scroll_to = |x: f32, y: f32| {
        let frame = Frame {
            at: PointF::new(x, y),
            user_scrollable: false,
            ..Frame::at(y)
        };
        let (artifact, recorded_anew) =
            paint_recording(&mut page, &mut controller, Some(frame), &[]);
        (painted(&artifact, &page, &ids), recorded_anew)
    };
    assert_eq!(scroll_to(0.0, 0.0), (vec!["top"], true));
    assert_eq!(scroll_to(0.0, 0.0), (vec!["top"], false));
    assert_eq!(scroll_to(0.0, 1.0), (vec!["top"], true));
    assert_eq!(scroll_to(1.0, 1.0), (vec!["top"], true));
    assert_eq!(scroll_to(1.0, 100.0), (vec!["below"], true));
}

/// A document laid out right to left starts scrolled to its right end,
/// the scroll origin: the viewport records as far left of it.
#[test]
fn a_right_to_left_viewport_records_to_its_left() {
    let (artifact, page) = paint_near(
        "<html dir=rtl><style>html, body { margin: 0 } \
         .box { position: absolute; width: 10px; height: 10px; background-color: green }</style>\
         <div id=left class=box style='left: -1990px; top: 0'></div>\
         <div id=past_left class=box style='left: -2030px; top: 0'></div>\
         <div style='width: 5000px; height: 9000px'></div>",
    );
    let ids = ["left", "past_left"];
    assert_eq!(painted(&artifact, &page, &ids), ["left"]);
}

/// The viewport of an out-of-process child frame no larger than
/// 100000 px² is a small scroller's: it records only 1024 px past it. The
/// main frame's never is.
#[test]
fn a_child_frames_small_viewport_records_the_least() {
    for (main_frame, reach) in [(false, 1324.0), (true, 4300.0)] {
        let frame = Frame {
            size: SizeF::new(300.0, 300.0),
            main_frame,
            ..Frame::at(0.0)
        };
        let (artifact, page) = paint_near_in(
            &format!(
                "{NEAR}<div id=near class=box style='margin-top: {}px'></div>\
                 <div id=far class=box style='margin-top: 23px'></div>\
                 <div style='height: 20000px'></div>",
                reach - 10.0
            ),
            frame,
        );
        let ids = ["near", "far"];
        assert_eq!(
            painted(&artifact, &page, &ids),
            ["near"],
            "main frame: {main_frame}"
        );
    }
}

/// A scroll container that is a layer records what is in it as far as
/// 4000 px past its scrollport; one whose scrollport is no larger than
/// 100000 px², only 1024 px: as far each way if it scrolls both, the least
/// a record reaches.
#[test]
fn a_container_that_is_a_layer_records_what_is_near_its_scrollport() {
    for (size, reach) in [
        ("width: 400px; height: 300px", 4300.0),
        ("width: 400px; height: 250px", 1274.0),
        ("width: 200px; height: 200px", 1224.0),
    ] {
        let (artifact, page) = paint_near(&format!(
            "{NEAR}<div style='overflow: auto; {size}'>\
             <div id=near class=box style='margin-top: {}px'></div>\
             <div id=far class=box style='margin-top: 23px'></div>\
             <div style='height: 20000px'></div></div>",
            reach - 10.0
        ));
        assert_eq!(
            painted(&artifact, &page, &["near", "far"]),
            ["near"],
            "{size}"
        );
    }
    let (artifact, page) = paint_near(&format!(
        "{NEAR}<div style='overflow: auto; position: relative; width: 200px; height: 200px'>\
         <div id=right class=box style='position: absolute; width: 10px; left: 1214px'></div>\
         <div id=past_right class=box style='position: absolute; width: 10px; left: 1247px'></div>\
         <div style='width: 5000px; height: 5000px'></div></div>"
    ));
    assert_eq!(
        painted(&artifact, &page, &["right", "past_right"]),
        ["right"]
    );
}

/// A container that is a layer under a scale records as far as 4000 px of
/// the root's space reach into its own, the least if it is scaled
/// unevenly: under `scale(0.5)` 8000 px, under `scale(0.5, 2)` 2000. Under
/// a scale so small that would pass 2^25 px, it is taken as flat, and
/// records 4000 px.
#[test]
fn a_scaled_container_records_as_far_as_the_roots_space_reaches() {
    for (scale, reach) in [("0.5", 8300.0), ("0.5, 2", 2300.0), ("0.0001", 4300.0)] {
        let (artifact, page) = paint_near(&format!(
            "{NEAR}<div style='overflow: auto; width: 400px; height: 300px; \
             transform: scale({scale}); transform-origin: 0 0'>\
             <div id=near class=box style='margin-top: {}px'></div>\
             <div id=far class=box style='margin-top: 23px'></div>\
             <div style='height: 20000px'></div></div>",
            reach - 10.0
        ));
        assert_eq!(
            painted(&artifact, &page, &["near", "far"]),
            ["near"],
            "scale({scale})"
        );
    }
}

/// A container that is a layer whose bounds changed records anew where it
/// is. Painted before that, paint not told where to record, nothing past
/// the container cuts what is in it: no record was worked out for it as it
/// is.
#[test]
fn a_container_that_changed_records_anew() {
    let mut page = Page::new(&format!(
        "{NEAR}<div id=s style='overflow: auto; width: 400px; height: 300px'>\
         <div id=far class=box style='margin-top: 4400px'></div>\
         <div style='height: 20000px'></div></div>"
    ));
    let mut controller = PaintController::default();
    let frame = Some(Frame::at(0.0));
    let (artifact, _) = paint_recording(&mut page, &mut controller, frame, &[]);
    assert!(painted(&artifact, &page, &["far"]).is_empty());
    page.change(|cx, document| {
        let style = "overflow: auto; width: 400px; height: 1000px";
        cx.set_attribute(find(cx, document, "s"), "style", style);
    });
    let view = page.lay_out(VIEWPORT);
    let pre = paint::pre_paint(&view, &paint::ScrollOffsets::default(), 1.0);
    let artifact = controller.paint(
        &view,
        &pre,
        layout::document_size(&view),
        &(),
        &mut Default::default(),
    );
    assert_eq!(painted(&artifact, &page, &["far"]), ["far"]);
    let (artifact, recorded_anew) = paint_recording(&mut page, &mut controller, frame, &[]);
    assert_eq!(
        (painted(&artifact, &page, &["far"]), recorded_anew),
        (vec!["far"], true)
    );
}

/// A record that goes is a change too: a container's once it is no longer
/// a layer (the user can't scroll it), the viewport's once the frame has
/// none. A container that isn't a layer has none: scrolled (by script), it
/// changes no record.
#[test]
fn a_record_that_goes_is_a_change() {
    let mut page = Page::new(&format!(
        "{NEAR}<div id=s style='overflow: auto; width: 400px; height: 300px'>\
         <div style='height: 1000px'></div></div>"
    ));
    let mut controller = PaintController::default();
    let mut paint = |page: &mut Page, frame: Option<Frame>, scroll: &[(&str, PointF)]| {
        paint_recording(page, &mut controller, frame, scroll).1
    };
    let frame = Some(Frame::at(0.0));
    assert!(paint(&mut page, frame, &[]));
    assert!(!paint(&mut page, frame, &[]));
    page.change(|cx, document| {
        let style = "overflow: hidden; width: 400px; height: 300px";
        cx.set_attribute(find(cx, document, "s"), "style", style);
    });
    assert!(paint(&mut page, frame, &[]));
    assert!(!paint(&mut page, frame, &[("s", PointF::new(0.0, 600.0))]));
    assert!(paint(&mut page, None, &[]));
    assert!(!paint(&mut page, None, &[]));
}

/// What is in a container that is a layer is judged by its record however
/// the container is scrolled; but all of it is culled if the container is
/// outside what is recorded around it, the viewport's record: a box
/// stacked in it isn't painted.
#[test]
fn a_container_outside_the_viewports_record_records_nothing() {
    for (top, shown) in [(4000, true), (5000, false)] {
        let (artifact, page) = paint_near(&format!(
            "{NEAR}<div style='height: {top}px'></div>\
             <div style='overflow: auto; width: 400px; height: 300px'>\
             <div id=stacked class=box style='position: relative'></div>\
             <div style='height: 1000px'></div></div>\
             <div style='height: 5000px'></div>"
        ));
        assert_eq!(
            painted(&artifact, &page, &["stacked"]).len(),
            usize::from(shown),
            "{top}"
        );
    }
}

/// The bottoms of the lines whose text in element `id` is painted (one run
/// each), from the document's top: what each line's text item covers, the
/// glyphs of Ahem as tall as the line.
fn painted_lines(artifact: &PaintArtifact, page: &Page, id: &str) -> Vec<f32> {
    let node = page.id(id);
    let mut bottoms: Vec<f32> = artifact
        .items
        .iter()
        .filter(|item| item.client == Some(node) && item.kind == DisplayItemKind::Text)
        .map(|item| item.visual_rect.bottom())
        .collect();
    bottoms.dedup();
    bottoms
}

/// `lines` lines of an `X` each, 20 px tall.
fn lines(lines: usize) -> String {
    "X<br>".repeat(lines)
}

/// Of a box it paints, paint skips the lines whose ink, with what snapping
/// may add, is outside the cull rect of the box's contents in the block
/// direction: their items and their targets for hit testing. One across the
/// edge is painted, and one whose shadow reaches in.
#[test]
fn lines_outside_the_cull_rect_record_nothing() {
    let (artifact, page, culled) = paint(&format!(
        "<style>html, body {{ margin: 0 }}</style>\
         <div id=s style='height: 50px; overflow: hidden; font: 20px/1 Ahem'>{}\
         <span id=shadow style='text-shadow: 0 -93px'>X</span><br>X</div>",
        lines(6)
    ));
    assert_eq!(culled, 0, "the box is in the clip");
    // The third line, from 40 to 60, reaches into the clip's 53 px; the
    // seventh's shadow, from 120 - 93 = 27.
    assert_eq!(painted_lines(&artifact, &page, "s"), [20.0, 40.0, 60.0]);
    // Its shadow, then its glyphs.
    assert_eq!(painted_lines(&artifact, &page, "shadow"), [47.0, 140.0]);
    let targets = &artifact.hit_test.rects;
    for (y, recorded) in [
        (0.0, true),
        (40.0, true),
        (60.0, false),
        (120.0, true),
        (140.0, false),
    ] {
        let line = targets
            .iter()
            .any(|target| target.y == y && target.height == 20.0);
        assert_eq!(line, recorded, "the line at {y} in {targets:?}");
    }
}

/// A box whose contents a clip with no area hides, its border showing,
/// paints none of its lines: not the first, at the clip's edge, which the
/// slack for snapping would reach.
#[test]
fn a_clip_with_no_area_culls_every_line() {
    let (artifact, page, culled) = paint(&format!(
        "<style>html, body {{ margin: 0 }}</style>\
         <div id=s style='height: 0; overflow: hidden; border: 10px solid; font: 20px/1 Ahem'>\
         {}</div>",
        lines(3)
    ));
    assert_eq!(culled, 0, "the box shows its border");
    assert_eq!(painted_lines(&artifact, &page, "s"), [] as [f32; 0]);
}

/// The frame's viewport records a long block's lines near it only, and
/// those of the outline of an inline element across them.
#[test]
fn the_viewport_records_a_blocks_lines_near_it() {
    let (artifact, page) = paint_near(&format!(
        "<style>html, body {{ margin: 0 }}</style>\
         <div style='font: 20px/1 Ahem'><span id=s style='outline: 1px solid'>{}</span></div>",
        lines(1000)
    ));
    // Down to 4600 px and the 3 px of snapping: the line from 4600.
    let bottoms = painted_lines(&artifact, &page, "s");
    assert_eq!(bottoms.len(), 231);
    assert_eq!(bottoms.last(), Some(&4620.0));
    let outlines = artifact
        .items
        .iter()
        .filter(|item| item.kind == DisplayItemKind::Outline)
        .count();
    // Four sides of a line's part of the span on each line.
    assert!((231..=4 * 231).contains(&outlines), "{outlines}");
}
