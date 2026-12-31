//! What an `<img>` without its image is laid out as (HTML's "Images"): its
//! text and an icon in a box of its own, or a frame in the size it is given.
//! The sizes are Chrome 160's.

use gfx::RectF;
use layout::BoxFragment;

use crate::page::{Page, find, has_fragment, r, raster};

/// 20px text, whose figures are 20px wide.
const AHEM: &str = "<style>body { margin: 0; font: 20px/1 Ahem }</style>";

/// `html`, each of whose images fails to load.
fn broken(html: &str) -> Page {
    let mut page = Page::build(html);
    page.request_images();
    page.image_fetched("bad.png", None);
    page.change(|cx, _| cx.create_scheduled_shadow_trees());
    page
}

/// The width and height of an `<img>` with `attributes`, alone in a block of
/// 800px, in a document that starts with `doctype`.
fn size(doctype: &str, attributes: &str) -> (f32, f32) {
    let page = &mut broken(&format!(
        "{doctype}{AHEM}<div><img id=i {attributes}></div>"
    ));
    let rect = page.lay_out().rect("i");
    (rect.width, rect.height)
}

fn assert_sizes(doctype: &str, source: &str, cases: &[(&str, (f32, f32))]) {
    for (attributes, expected) in cases {
        let all = format!("{source} {attributes}");
        assert_eq!(size(doctype, &all), *expected, "{all}");
    }
}

/// As big as its text and the icon before it, whatever its `width` and
/// `height`, unless it has no `alt` and both sizes; of another `display`, a
/// block container that goes by them. An empty `alt` stands for nothing.
#[test]
fn a_broken_images_size() {
    assert_sizes(
        "<!DOCTYPE html>",
        "src=bad.png",
        &[
            ("alt=AB", (56.0, 20.0)),
            ("alt=AB width=100 height=50", (56.0, 20.0)),
            ("", (16.0, 16.0)),
            ("width=100 height=50", (100.0, 50.0)),
            ("alt width=100 height=50", (100.0, 50.0)),
            ("width=100", (16.0, 16.0)),
            ("height=50", (16.0, 16.0)),
            ("style='width: 100px; aspect-ratio: 2'", (100.0, 50.0)),
            ("style='width: 10px; height: 50px'", (10.0, 50.0)),
            ("width=18 height=18", (18.0, 18.0)),
            ("style='width: 50%; height: 30px'", (400.0, 30.0)),
            ("alt", (0.0, 0.0)),
            ("title=AB", (56.0, 20.0)),
            ("alt title=AB", (0.0, 0.0)),
            ("title=AB width=100 height=50", (100.0, 50.0)),
            ("alt=AB style='display: block; width: 100px'", (100.0, 20.0)),
            ("style='display: block'", (800.0, 16.0)),
            ("alt style='display: block'", (800.0, 0.0)),
            ("alt=AB style='display: flex; width: 90px'", (90.0, 20.0)),
            (
                "alt=AB style='display: inline-grid; width: 90px'",
                (90.0, 20.0),
            ),
            ("alt=AB style='display: table'", (800.0, 20.0)),
            (
                "alt=AB style='display: inline-table; height: 60px'",
                (56.0, 60.0),
            ),
            ("alt='AB CD' style='max-width: 60px'", (60.0, 40.0)),
            (
                "alt=AB style='border: 2px solid; padding: 3px'",
                (66.0, 30.0),
            ),
            (
                "width=100 height=50 style='border: 2px solid; padding: 3px'",
                (110.0, 60.0),
            ),
            (
                "width=100 height=50 style='max-width: 50px; height: auto'",
                (50.0, 25.0),
            ),
            ("width=100 height=50 style='max-width: 50px'", (50.0, 50.0)),
            // As flat as its image would be (Firefox's; Chrome's has room for
            // its icon).
            (
                "width=1000 height=60 style='max-width: 200px; height: auto'",
                (200.0, 12.0),
            ),
            ("alt=AB style='float: left'", (56.0, 20.0)),
            (
                "alt=AB style='position: absolute; width: 30px; height: 10px'",
                (30.0, 10.0),
            ),
            (
                "alt=AB style='min-width: 70px; min-height: 30px'",
                (70.0, 30.0),
            ),
            (
                "alt=AB style='display: list-item; margin-left: 40px'",
                (760.0, 20.0),
            ),
            (
                "alt=AB style='display: inline-block; width: 100px; aspect-ratio: 2'",
                (100.0, 50.0),
            ),
        ],
    );
}

/// In quirks mode one of its sizes is both, and they hold with an `alt` too.
#[test]
fn a_broken_images_size_in_quirks_mode() {
    assert_sizes(
        "",
        "src=bad.png",
        &[
            ("alt=AB", (56.0, 20.0)),
            ("alt=AB width=100 height=50", (100.0, 50.0)),
            ("width=100", (100.0, 100.0)),
            ("height=50", (50.0, 50.0)),
            ("alt=AB width=100", (100.0, 100.0)),
            ("alt=AB height=10", (10.0, 10.0)),
            ("style='display: flex; width: 90px'", (90.0, 90.0)),
            (
                "width=100 height=50 style='max-width: 50px; height: auto'",
                (50.0, 100.0),
            ),
            ("alt=AB style='display: block; height: 30px'", (30.0, 30.0)),
            ("", (16.0, 16.0)),
        ],
    );
}

/// One that never had a source is there only if it has text.
#[test]
fn an_image_with_no_source() {
    assert_sizes(
        "<!DOCTYPE html>",
        "",
        &[
            ("", (0.0, 0.0)),
            ("width=30 height=20", (30.0, 20.0)),
            ("width=30", (30.0, 0.0)),
            ("alt", (0.0, 0.0)),
            ("title=AB", (56.0, 20.0)),
            ("alt=AB", (56.0, 20.0)),
            ("alt=AB width=30 height=20", (56.0, 20.0)),
            ("style='display: block'", (0.0, 0.0)),
        ],
    );
    // An empty one is one that failed.
    assert_eq!(size("<!DOCTYPE html>", "src=''"), (0.0, 0.0));
    assert_eq!(size("<!DOCTYPE html>", "src='' alt=AB"), (56.0, 20.0));
    let framed = "src='' width=30 height=20";
    assert_eq!(size("<!DOCTYPE html>", framed), (30.0, 20.0));
}

/// The border boxes of what `#i` shows and of its icon (`None` if it has no
/// box), in the viewport.
fn shown(page: &mut Page) -> (RectF, Option<RectF>) {
    let nodes = page.read(|cx, document| {
        let root = cx
            .user_agent_shadow_root(find(cx, document, "i"))
            .expect("its tree");
        let shown = cx.first_child(root).expect("what it shows");
        [shown, cx.first_child(shown).expect("its icon")].map(|node| cx.node_id(node))
    });
    fn rect(fragment: &BoxFragment, node: dom::NodeId) -> Option<RectF> {
        if fragment.node == Some(node) {
            let size = fragment.size;
            return Some(r(0.0, 0.0, size.width, size.height));
        }
        fragment.children.iter().find_map(|child| {
            Some(rect(&child.fragment, node)?.offset(child.offset.x, child.offset.y))
        })
    }
    let view = page.view();
    let [shown, icon] = nodes.map(|node| rect(&view, node));
    (shown.unwrap_or_default(), icon)
}

/// The frame of one laid out in its size fills its content box, whatever says
/// how big that is; its icon is in the frame's corner where its line starts,
/// if it has the room.
#[test]
fn a_broken_images_frame() {
    for (style, frame, icon) in [
        ("width: 100px; height: 50px", (100.0, 50.0), Some(2.0)),
        ("width: 50%; height: 50px", (400.0, 50.0), Some(2.0)),
        ("width: 100px; aspect-ratio: 2", (100.0, 50.0), Some(2.0)),
        ("width: 18px; height: 18px", (18.0, 18.0), Some(2.0)),
        ("width: 17px; height: 18px", (17.0, 18.0), None),
        ("width: 18px; height: 17px", (18.0, 17.0), None),
        (
            "width: 100px; height: 50px; direction: rtl",
            (100.0, 50.0),
            Some(82.0),
        ),
    ] {
        let page = &mut broken(&format!(
            "<!DOCTYPE html>{AHEM}<div><img id=i src=bad.png style='{style}'></div>"
        ));
        let expected = r(0.0, page.lay_out().rect("i").y, frame.0, frame.1);
        let icon = icon.map(|x| r(x, expected.y + 2.0, 16.0, 16.0));
        assert_eq!(shown(page), (expected, icon), "{style}");
    }
    let page = &mut broken(&format!(
        "<!DOCTYPE html>{AHEM}<div><img id=i src=bad.png width=100 height=50 \
         style='display: block; box-sizing: border-box; padding: 10px'></div>"
    ));
    assert_eq!(shown(page).0, r(10.0, 10.0, 80.0, 30.0));
}

/// What doesn't fit in the frame is cut off, though the image's `overflow` be
/// visible.
#[test]
fn a_broken_images_frame_clips() {
    let page = &mut broken(
        "<!DOCTYPE html><style>body { margin: 0; font: 300px/1 Ahem }</style>\
         <img id=i src=bad.png title='A B C D' \
         style='display: block; width: 60px; height: 40px; overflow: visible'>",
    );
    assert_eq!(layout::document_size(&page.view()).height, 600.0);
}

/// In a line it is all in one place, its text in lines of its own. Its
/// letters stand on the line's baseline.
#[test]
fn a_broken_image_in_a_line() {
    let page = &mut broken(&format!(
        "<!DOCTYPE html>{AHEM}<div id=d style='width: 100px'>XX<img id=i src=bad.png \
         alt='AB CD EF'>X</div>"
    ));
    let laid = page.lay_out();
    // It doesn't fit beside the text; and is as wide as its longest line.
    assert_eq!(laid.rect("i"), r(0.0, 20.0, 100.0, 40.0));
    let lines = laid.lines("d");
    assert_eq!(
        lines.iter().map(|line| line.y).collect::<Vec<_>>(),
        [0.0, 20.0, 60.0]
    );
}

/// Its text goes beside its icon where a line fits there without the space at
/// its end, as in any box.
#[test]
fn a_broken_images_first_line() {
    for (width, lines) in [(56.0, 2.0), (60.0, 2.0), (76.0, 2.0), (116.0, 1.0)] {
        let page = &mut broken(&format!(
            "<!DOCTYPE html>{AHEM}<div style='width: {width}px'><img id=i src=bad.png \
             alt='AB CD'></div>"
        ));
        assert_eq!(page.lay_out().rect("i").height, 20.0 * lines, "{width}");
    }
}

/// Its text is of its own lines, which its `text-overflow` cuts.
#[test]
fn a_broken_images_text_is_cut() {
    let page = &mut broken(&format!(
        "<!DOCTYPE html>{AHEM}<img id=i src=bad.png alt=XXXXXXXX style='display: block; \
         width: 90px; overflow: hidden; text-overflow: ellipsis'>"
    ));
    let laid = page.lay_out();
    // Below its icon: the text, and an ellipsis, which has no source.
    let last = laid.fragment("i").lines.last().expect("the text's line");
    let of_text: Vec<_> = last.runs.iter().map(|run| run.source.is_some()).collect();
    assert_eq!(of_text, [true, false]);
}

/// One with room beside it stays there.
#[test]
fn a_broken_image_beside_text() {
    let page = &mut broken(&format!(
        "<!DOCTYPE html>{AHEM}<div>XX<img id=i src=bad.png alt=AB>X</div>"
    ));
    assert_eq!(page.lay_out().rect("i"), r(40.0, 0.0, 56.0, 20.0));
}

/// Its boxes follow its image: gone as another one is on its way, and back
/// if that fails too.
#[test]
fn a_broken_image_that_gets_its_image() {
    let mut page = broken(&format!(
        "<!DOCTYPE html>{AHEM}<div><img id=i src=bad.png alt=AB></div>"
    ));
    let size = |page: &mut Page| {
        let rect = page.lay_out().rect("i");
        (rect.width, rect.height)
    };
    assert_eq!(size(&mut page), (56.0, 20.0));
    let set = |page: &mut Page, name: &'static str, value: &'static str| {
        page.change(|cx, document| {
            cx.set_attribute(find(cx, document, "i"), name, value);
            cx.create_scheduled_shadow_trees();
        });
    };
    set(&mut page, "alt", "ABC");
    assert_eq!(size(&mut page), (76.0, 20.0));
    set(&mut page, "alt", "");
    assert_eq!(size(&mut page), (0.0, 0.0));
    set(&mut page, "width", "40");
    set(&mut page, "height", "30");
    assert_eq!(size(&mut page), (40.0, 30.0));
    set(&mut page, "alt", "A");
    assert_eq!(size(&mut page), (36.0, 20.0));
    set(&mut page, "src", "good.png");
    page.request_images();
    page.update();
    assert_eq!(size(&mut page), (40.0, 30.0));
    page.image_fetched("good.png", Some(raster(10, 10)));
    assert_eq!(size(&mut page), (40.0, 30.0));
    let laid = page.lay_out();
    assert!(laid.fragments["i"].children.is_empty());
    set(&mut page, "src", "bad.png");
    page.request_images();
    page.image_fetched("bad.png", None);
    page.change(|cx, _| cx.create_scheduled_shadow_trees());
    assert_eq!(size(&mut page), (36.0, 20.0));
}

/// An image of its `content` replaces it, unless that failed as well.
#[test]
fn a_broken_image_of_other_content() {
    let sized = |content: &str| {
        size(
            "<!DOCTYPE html>",
            &format!("src=bad.png alt=AB style='content: {content}'"),
        )
    };
    assert_eq!(sized("url(30x10.png)"), (30.0, 10.0));
    assert_eq!(
        sized("url(30x10.png); width: 100px; height: 50px"),
        (100.0, 50.0)
    );
    assert_eq!(sized("url(loading.png)"), (0.0, 0.0));
    assert_eq!(sized("url(failed.png)"), (56.0, 20.0));
    assert_eq!(sized("image-set(url(failed.png) 1x)"), (56.0, 20.0));
    assert_eq!(sized("image-set(url(30x10.png) 1x)"), (30.0, 10.0));
    assert_eq!(sized("linear-gradient(red, blue)"), (0.0, 0.0));
}

/// Of no box, or none but its text's.
#[test]
fn a_broken_image_without_a_box() {
    for display in ["none", "contents"] {
        let page = &mut broken(&format!(
            "<!DOCTYPE html>{AHEM}<div id=d><img id=i src=bad.png alt=AB \
             style='display: {display}'></div>"
        ));
        let node = page.id("i");
        assert!(!has_fragment(&page.view(), node), "{display}");
    }
    // Nor as the root element, whose `display` no parent looks at.
    let page = &mut broken("<!DOCTYPE html>");
    page.change(|cx, document| {
        let root = cx.last_child(document).expect("the root element");
        cx.remove(root);
        let image = cx.create_element(document, dom::QualName::html("img"));
        for (name, value) in [("id", "i"), ("alt", "AB"), ("style", "display: none")] {
            cx.set_attribute(image, name, value);
        }
        cx.append_child(document, image).expect("a root element");
        cx.create_scheduled_shadow_trees();
    });
    let node = page.id("i");
    assert!(!has_fragment(&page.view(), node));
}
