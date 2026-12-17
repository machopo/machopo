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
