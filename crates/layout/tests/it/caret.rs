//! Where a caret can first be in an editing host
//! (`first_caret_position`) reads each run's first cluster's start, worked
//! out alone (`TextFragment::first_cluster_start`): what the clusters say,
//! with none of the runs' clusters worked out (a host taking the focus
//! would work out every cluster of its text).

use layout::{BoxFragment, TextFragment};

use crate::page::{Page, find};

fn runs(fragment: &BoxFragment) -> Vec<&TextFragment> {
    let mut out: Vec<&TextFragment> = fragment.lines.iter().flat_map(|line| &line.runs).collect();
    for child in &fragment.children {
        out.extend(runs(&child.fragment));
    }
    out
}

/// White space that collapses away at the start, a combining mark, right
/// to left text, several lines: the first cluster's start alone is the
/// clusters' first's.
#[test]
fn a_runs_first_cluster_start_is_its_clusters_firsts() {
    let mut page = Page::build(
        "<div style='width: 80px'>   e\u{301}xyz <b>abc</b> \u{5e9}\u{5dc}\u{5d5}\u{5dd} \
         long words wrap here</div>",
    );
    let view = page.lay_out().view;
    let runs = runs(&view);
    assert!(runs.len() > 3, "several runs: {}", runs.len());
    for run in runs {
        let first = run.first_cluster_start();
        assert!(!run.clusters_made(), "worked out alone");
        assert_eq!(first, run.clusters().first().map(|cluster| cluster.start));
    }
}

/// The caret's first place in a host, before its first character that
/// didn't collapse away, found with no run's clusters worked out.
#[test]
fn the_carets_first_place_works_out_no_clusters() {
    let mut page = Page::build(
        "<div id=host contenteditable>  <p id=p>  one two</p><p>three four five</p></div>",
    );
    let view = page.lay_out().view;
    page.read(|cx, document| {
        let host = find(cx, document, "host");
        let (node, offset) = layout::first_caret_position(cx, &page.tree, &view, host);
        let p = find(cx, document, "p");
        assert!(
            cx.node_id(cx.parent(node).unwrap()) == cx.node_id(p),
            "in the first paragraph's text"
        );
        assert_eq!(offset, 2, "past the white space that collapsed away");
    });
    assert!(runs(&view).iter().all(|run| !run.clusters_made()));
}

#[test]
fn position_for_point_resolves_text_replaced_user_select_none_and_editable() {
    let mut page = Page::build(
        "<style>html, body { margin: 0; font: 16px/20px monospace; }</style>\
         <p id=p1>hello world</p>\
         <div id=none style='user-select: none'>skip<span id=inner style='user-select: text'>keep</span></div>\
         <div id=ed contenteditable style='user-select: none'>edit</div>\
         <div id=imgrow><img id=pic style='display:inline-block;width:100px;height:20px'></div>\
         <input id=inp value='secret'>",
    );
    let view = page.lay_out().view;
    let scroll = layout::ScrollOffsets::default();
    let sticky = layout::StickyOffsets::default();
    let geom = page
        .tree
        .geometry(&view, gfx::PointF::new(0.0, 0.0), &scroll, &sticky);

    page.read(|cx, document| {
        let p1 = find(cx, document, "p1");
        let p1_text = cx.first_child(p1).unwrap();
        let p1_rect = geom.client_rects(cx.node_id(p1))[0];
        let is_atomic = |id| {
            cx.node_by_id(id)
                .is_some_and(|n| cx.editing_ignores_content(n))
        };
        let is_editable = |id| {
            cx.node_by_id(id)
                .is_some_and(|n| cx.editing_host_of(n).is_some())
        };

        // Direct text hit near start vs near end.
        let hit_start = geom
            .position_for_point(
                gfx::PointF::new(p1_rect.x + 1.0, p1_rect.y + 10.0),
                Some(cx.node_id(p1)),
                Some(cx.node_id(p1_text)),
                &is_atomic,
                &is_editable,
            )
            .expect("start hit");
        let hit_end = geom
            .position_for_point(
                gfx::PointF::new(p1_rect.x + 200.0, p1_rect.y + 10.0),
                Some(cx.node_id(p1)),
                Some(cx.node_id(p1_text)),
                &is_atomic,
                &is_editable,
            )
            .expect("end hit");
        assert!(matches!(
            hit_start,
            layout::CaretHit::Text { node, offset: 0, .. } if node == cx.node_id(p1_text)
        ));
        assert!(matches!(
            hit_end,
            layout::CaretHit::Text { node, offset: 11, .. } if node == cx.node_id(p1_text)
        ));

        // Searching `user-select: none` container skips `skip` and lands on nested `user-select: text` `keep`.
        let none_div = find(cx, document, "none");
        let inner_text = cx.first_child(find(cx, document, "inner")).unwrap();
        let none_rect = geom.client_rects(cx.node_id(none_div))[0];
        let hit_inner = geom
            .position_for_point(
                gfx::PointF::new(none_rect.x + 1.0, none_rect.y + 10.0),
                Some(cx.node_id(none_div)),
                None,
                &is_atomic,
                &is_editable,
            )
            .expect("inner selectable hit");
        assert!(matches!(
            hit_inner,
            layout::CaretHit::Text { node, .. } if node == cx.node_id(inner_text)
        ));

        // Editable element ignores `user-select: none` and clamps inside its subtree.
        let ed = find(cx, document, "ed");
        let ed_text = cx.first_child(ed).unwrap();
        let ed_rect = geom.client_rects(cx.node_id(ed))[0];
        let hit_ed = geom
            .position_for_point_in_element(
                gfx::PointF::new(ed_rect.x + 500.0, ed_rect.y + 10.0),
                cx.node_id(ed),
                &is_atomic,
                &is_editable,
            )
            .expect("editable clamp");
        assert!(matches!(
            hit_ed,
            layout::CaretHit::Text { node, offset: 4, .. } if node == cx.node_id(ed_text)
        ));

        // Replaced `<img>` maps left/center to `after: false` and strictly right half to `after: true`.
        let pic = find(cx, document, "pic");
        let pic_rect = geom.client_rects(cx.node_id(pic))[0];
        let pic_left = geom
            .position_for_point(
                gfx::PointF::new(pic_rect.x + pic_rect.width * 0.5, pic_rect.y + 10.0),
                Some(cx.node_id(pic)),
                None,
                &is_atomic,
                &is_editable,
            )
            .expect("pic center");
        let pic_right = geom
            .position_for_point(
                gfx::PointF::new(pic_rect.x + pic_rect.width * 0.75, pic_rect.y + 10.0),
                Some(cx.node_id(pic)),
                None,
                &is_atomic,
                &is_editable,
            )
            .expect("pic right");
        assert_eq!(
            pic_left,
            layout::CaretHit::ElementEdge {
                node: cx.node_id(pic),
                after: false
            }
        );
        assert_eq!(
            pic_right,
            layout::CaretHit::ElementEdge {
                node: cx.node_id(pic),
                after: true
            }
        );

        // Atomic `<input>` maps to `ElementEdge` and never leaks its UA shadow `#text`.
        let inp = find(cx, document, "inp");
        let inp_rect = geom.client_rects(cx.node_id(inp))[0];
        let inp_hit = geom
            .position_for_point(
                gfx::PointF::new(inp_rect.x + 2.0, inp_rect.y + 5.0),
                Some(cx.node_id(inp)),
                None,
                &is_atomic,
                &is_editable,
            )
            .expect("input edge");
        assert_eq!(
            inp_hit,
            layout::CaretHit::ElementEdge {
                node: cx.node_id(inp),
                after: false
            }
        );
    });
}

/// What script asks is only in the element hit: whether it can be selected
/// doesn't matter, floats and out-of-flow boxes come last, and an element
/// with no text is the answer.
#[test]
fn closest_position_is_in_the_element_hit() {
    let mut page = Page::build(
        "<style>html, body { margin: 0; font: 16px/20px monospace; }</style>\
         <p id=p>above</p>\
         <div id=none style='user-select: none'>none</div>\
         <div id=over style='position: relative'><b id=menu style='position: absolute; left: 300px'>menu</b>\
         <i id=side style='float: right'>side</i>flow</div>\
         <div id=only><b style='float: left'>side</b></div>\
         <div id=empty style='height: 20px'></div>\
         <div id=hidden style='visibility: hidden'>hidden</div>",
    );
    let view = page.lay_out().view;
    let scroll = layout::ScrollOffsets::default();
    let sticky = layout::StickyOffsets::default();
    let geom = page
        .tree
        .geometry(&view, gfx::PointF::new(0.0, 0.0), &scroll, &sticky);
    page.read(|cx, document| {
        let is_atomic = |_| false;
        // The text (or the element) found, and the offset in it.
        let ask = |id: &str, x: f32| {
            let element = find(cx, document, id);
            let rect = geom.client_rects(cx.node_id(element))[0];
            let point = gfx::PointF::new(x, rect.y + 5.0);
            match geom.closest_position_for_point(point, cx.node_id(element), None, &is_atomic) {
                layout::CaretHit::Text { node, offset, .. } => {
                    let text = cx.node_by_id(node).unwrap();
                    (cx.data(text).unwrap().to_string(), offset)
                }
                layout::CaretHit::EmptyContainer { node } => {
                    assert_eq!(node, cx.node_id(element));
                    ("itself".to_owned(), 0)
                }
                hit => panic!("{hit:?}"),
            }
        };
        assert_eq!(ask("none", 500.0), ("none".to_owned(), 4));
        // Beside the out-of-flow box, and over the float.
        assert_eq!(ask("over", 290.0), ("flow".to_owned(), 4));
        assert_eq!(ask("over", 799.0), ("flow".to_owned(), 4));
        assert_eq!(ask("only", 500.0).1, 4);
        assert_eq!(ask("empty", 5.0), ("itself".to_owned(), 0));
        assert_eq!(ask("hidden", 5.0), ("itself".to_owned(), 0));
    });
}

/// On a line, between two things the one after the point; above an image the
/// caret goes before it, and below its line after it, wherever the point is
/// across it.
#[test]
fn positions_between_and_around_things() {
    let mut page = Page::build(
        "<style>html, body { margin: 0; font: 16px/20px monospace; }</style>\
         <div id=gap>ab<span id=pad style='padding: 0 40px'></span>cd</div>\
         <div><img width=40 height=20><span id=beside style='padding-left: 10px'>text</span></div>\
         <div id=tall style='padding: 20px 0'><img id=img width=40 height=10></div>",
    );
    let view = page.lay_out().view;
    let scroll = layout::ScrollOffsets::default();
    let sticky = layout::StickyOffsets::default();
    let geom = page
        .tree
        .geometry(&view, gfx::PointF::new(0.0, 0.0), &scroll, &sticky);
    page.read(|cx, document| {
        let is_atomic = |id| cx.is_img(cx.node_by_id(id).unwrap());
        // At a point of the element's box.
        let ask = |id: &str, x: f32, y: f32| {
            let element = find(cx, document, id);
            let rect = geom.client_rects(cx.node_id(element))[0];
            let point = gfx::PointF::new(rect.x + x, rect.y + y);
            geom.closest_position_for_point(point, cx.node_id(element), None, &is_atomic)
        };
        let text = |hit| match hit {
            layout::CaretHit::Text { node, offset, .. } => {
                let text = cx.node_by_id(node).unwrap();
                (cx.data(text).unwrap().to_string(), offset)
            }
            hit => panic!("{hit:?}"),
        };
        assert_eq!(text(ask("pad", 5.0, 5.0)), ("cd".to_owned(), 0));
        assert_eq!(text(ask("pad", 75.0, 5.0)), ("cd".to_owned(), 0));
        // Past the image that is closer, too.
        assert_eq!(text(ask("beside", 2.0, 5.0)), ("text".to_owned(), 0));
        let img = cx.node_id(find(cx, document, "img"));
        let around = |x, y| match ask("tall", x, y) {
            layout::CaretHit::ElementEdge { node, after } => {
                assert_eq!(node, img);
                after
            }
            hit => panic!("{hit:?}"),
        };
        assert!(!around(5.0, 30.0) && around(35.0, 30.0) && around(500.0, 30.0));
        assert!(!around(5.0, 5.0) && !around(35.0, 5.0));
        assert!(around(5.0, 55.0) && around(35.0, 55.0));
    });
}

#[test]
fn empty_editing_host_has_line_if_empty_and_visual_lines() {
    let mut page = Page::build(
        "<style>html,body{margin:0;font:20px/30px Ahem}</style>\
         <div id=empty contenteditable></div>\
         <div id=clamped contenteditable style='max-height:12px'></div>\
         <div id=nested contenteditable><div id=inner></div></div>\
         <div id=nonempty contenteditable><div style='height:5px'></div></div>\
         <div id=dyn></div>\
         <div id=rich contenteditable style='white-space:pre'>ab<span id=ne contenteditable=false>XY</span>cd\nef</div>",
    );
    let scroll = layout::ScrollOffsets::default();
    let sticky = layout::StickyOffsets::default();
    let (empty_id, clamped_id, nested_id, inner_id, nonempty_id, dyn_id, rich_id, ne_id) = page
        .read(|cx, doc| {
            (
                cx.node_id(find(cx, doc, "empty")),
                cx.node_id(find(cx, doc, "clamped")),
                cx.node_id(find(cx, doc, "nested")),
                cx.node_id(find(cx, doc, "inner")),
                cx.node_id(find(cx, doc, "nonempty")),
                cx.node_id(find(cx, doc, "dyn")),
                cx.node_id(find(cx, doc, "rich")),
                cx.node_id(find(cx, doc, "ne")),
            )
        });

    let view = page.lay_out().view;
    let rect_h = |page: &Page, view: &BoxFragment, id| {
        page.tree
            .geometry(view, gfx::PointF::new(0.0, 0.0), &scroll, &sticky)
            .client_rects(id)[0]
            .height
    };
    assert_eq!(
        rect_h(&page, &view, empty_id),
        30.0,
        "empty editing host gets 1 line height"
    );
    assert_eq!(
        rect_h(&page, &view, clamped_id),
        12.0,
        "max-height clamps HasLineIfEmpty"
    );
    assert_eq!(
        rect_h(&page, &view, nested_id),
        30.0,
        "host with empty child still gets 1 line height"
    );
    assert_eq!(
        rect_h(&page, &view, inner_id),
        0.0,
        "inner empty div stays 0 height per Blink HasLineIfEmpty"
    );
    assert_eq!(
        rect_h(&page, &view, nonempty_id),
        5.0,
        "non-empty editing host keeps real content height"
    );
    assert_eq!(
        rect_h(&page, &view, dyn_id),
        0.0,
        "non-editable empty div has 0 height"
    );

    // Visual lines on `rich`: atomic `contenteditable="false"` coalesced, newline split into 2 lines.
    page.read(|cx, _| {
        let rich = cx.node_by_id(rich_id).unwrap();
        let geom = page
            .tree
            .geometry(&view, gfx::PointF::new(0.0, 0.0), &scroll, &sticky);
        let is_atomic = |id| {
            cx.node_by_id(id).is_some_and(|n| {
                cx.is_inclusive_ancestor(rich, n)
                    && !dom::NodeRef::ptr_eq(n, rich)
                    && !cx.is_editable(n)
            })
        };
        let atomic_ancestor = |id| {
            let mut cur = cx.node_by_id(id)?;
            if !cx.is_inclusive_ancestor(rich, cur) || dom::NodeRef::ptr_eq(cur, rich) {
                return None;
            }
            let mut outer = None;
            while !dom::NodeRef::ptr_eq(cur, rich) {
                if cx.kind(cur) == dom::NodeKind::Element && !cx.is_editable(cur) {
                    outer = Some(cur);
                }
                cur = cx.parent(cur)?;
            }
            outer.map(|n| cx.node_id(n))
        };
        let include = |id| {
            cx.node_by_id(id).is_some_and(|n| {
                cx.is_inclusive_ancestor(rich, n) && (cx.is_editable(n) || is_atomic(id))
            })
        };
        let is_empty = |id| id == rich_id;
        let vlines = geom.visual_lines(
            Some(rich_id),
            &layout::VisualLineQuery {
                include_node: &include,
                is_atomic: &is_atomic,
                atomic_ancestor: &atomic_ancestor,
                is_empty_caret_block: &is_empty,
            },
        );
        assert_eq!(vlines.len(), 2, "expected 2 visual lines across newline");
        assert!(
            vlines[0].items.iter().any(
                |it| matches!(it, &layout::VisualLineItem::Atomic { node, .. } if node == ne_id)
            ),
            "non-editable span must be coalesced into an Atomic item"
        );
        assert!(matches!(
            vlines[0].end,
            layout::VisualLineEnd::Newline { .. }
        ));

        let empty_vlines = geom.visual_lines(
            Some(empty_id),
            &layout::VisualLineQuery {
                include_node: &|id| id == empty_id,
                is_atomic: &|_| false,
                atomic_ancestor: &|_| None,
                is_empty_caret_block: &|id| id == empty_id,
            },
        );
        assert_eq!(empty_vlines.len(), 1);
        assert_eq!(empty_vlines[0].empty_block, Some(empty_id));
    });

    // Dynamic `contenteditable` toggle rebuilds empty_line cleanly and matches
    // from-scratch layout (`page.change` asserts incremental parity).
    page.change(|cx, _| {
        let d = cx.node_by_id(dyn_id).unwrap();
        cx.set_attribute(d, "contenteditable", "true");
    });
    let view = page.lay_out().view;
    assert_eq!(
        rect_h(&page, &view, dyn_id),
        30.0,
        "adding contenteditable dynamically enables HasLineIfEmpty"
    );

    page.change(|cx, _| {
        let d = cx.node_by_id(dyn_id).unwrap();
        cx.remove_attribute(d, "contenteditable");
    });
    let view = page.lay_out().view;
    assert_eq!(
        rect_h(&page, &view, dyn_id),
        0.0,
        "removing contenteditable dynamically collapses empty div back to 0 height"
    );
}

#[test]
fn non_empty_editing_host_lays_out_once_and_restyles_incrementally() {
    let html = r#"<!doctype html>
    <style>
      .scroller { display: flex; width: 400px; }
      #ed { flex: 1; font-size: 16px; line-height: 20px; padding-bottom: 10px; }
      #ed p { margin: 0; }
    </style>
    <div class="scroller">
      <div id="ed" contenteditable="true">
        <p>Line one of the document</p>
        <p>Line two of the document</p>
        <p>Line three of the document</p>
      </div>
    </div>"#;
    let mut page = crate::page::Page::new(html);
    let first = page.lay_out();
    let ed_id = page.id("ed");
    assert_eq!(
        first.rect("ed").height,
        70.0,
        "3 lines (60px) + 10px padding-bottom"
    );
    // Each paragraph's inline content should break once in PerformLayout, not
    // twice from an eager empty_line probe or ComputeSize -> PerformLayout upgrade.
    assert!(
        first.layout.lines_broken <= 3,
        "non-empty editing host broke lines too many times: {}",
        first.layout.lines_broken
    );

    // Changing a layout property that does not alter font/line-height/white-space
    // on the editing host should restyle incrementally without rebuilding or
    // reshaping its child boxes.
    let update = page.change(|cx, _| {
        let ed = cx.node_by_id(ed_id).unwrap();
        cx.set_attribute(ed, "style", "padding-bottom: 24px;");
    });
    let second = page.lay_out();
    assert_eq!(
        second.rect("ed").height,
        84.0,
        "3 lines (60px) + 24px padding-bottom"
    );
    assert_eq!(
        update.built, 0,
        "padding-bottom change on editing host should not rebuild its box subtree"
    );
    assert_eq!(
        update.shaped, 0,
        "padding-bottom change on editing host should not reshape its child paragraphs"
    );
    assert!(
        update.restyled > 0,
        "padding-bottom change on editing host should take the incremental restyle path"
    );
}

/// No caret goes into contents that are skipped: not by a point over them,
/// not as a host's first place, and they have no line to move to.
#[test]
fn no_caret_in_skipped_contents() {
    let mut page = Page::build(
        "<style>html, body { margin: 0; font: 20px/1 Ahem } .s { content-visibility: hidden }</style>\
         <div id=host contenteditable><div id=s class=s style='height: 20px'>ab<p id=in>cd</p></div>\
         <p id=p>ef</p></div><div id=skips contenteditable class=s style='height: 20px'>gh</div>",
    );
    let view = page.lay_out().view;
    let scroll = layout::ScrollOffsets::default();
    let sticky = layout::StickyOffsets::default();
    let geom = page
        .tree
        .geometry(&view, gfx::PointF::new(0.0, 0.0), &scroll, &sticky);
    page.read(|cx, document| {
        let text = |id| cx.node_id(cx.first_child(find(cx, document, id)).unwrap());
        let host = find(cx, document, "host");
        let (node, offset) = layout::first_caret_position(cx, &page.tree, &view, host);
        // In the box itself, as in one that is empty, not in its text (as
        // in Chrome).
        let skipping = cx.node_id(find(cx, document, "s"));
        assert_eq!((cx.node_id(node), offset), (skipping, 0));

        let hit = geom.closest_position_for_point(
            gfx::PointF::new(5.0, 5.0),
            cx.node_id(host),
            None,
            &|_| false,
        );
        assert!(
            matches!(hit, layout::CaretHit::Text { node, .. } if node == text("p")),
            "{hit:?}"
        );

        let lines = |id: &str| {
            geom.visual_lines(
                Some(cx.node_id(find(cx, document, id))),
                &layout::VisualLineQuery {
                    include_node: &|_| true,
                    is_atomic: &|_| false,
                    atomic_ancestor: &|_| None,
                    is_empty_caret_block: &|_| true,
                },
            )
        };
        let nodes: Vec<_> = lines("host")
            .into_iter()
            .flat_map(|line| line.items)
            .filter_map(|item| match item {
                layout::VisualLineItem::Text { node, .. } => Some(node),
                layout::VisualLineItem::Atomic { .. } => None,
            })
            .collect();
        assert_eq!(nodes, [text("p")]);
        assert_eq!(lines("skips"), []);
    });
}
