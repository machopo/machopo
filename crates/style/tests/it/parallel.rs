//! Comprehensive parity and stress tests for on-demand `FlatTree` + `rayon`
//! parallel style recalculation: compares 4-thread `StylePool` execution
//! bit-for-bit against single-threaded `Walk` across every selector, hint,
//! pseudo-element, cache, and delegation boundary.

use std::sync::Arc;

use computed_style::{ComputedStyle, PseudoStyles};
use dom::{Cx, NodeKind, NodeRef, QualName, names};
use gfx::{Color, SizeF};
use style::StylePool;

use crate::{Page, attach_shadow, find};

/// Snapshot of every element's computed style, pseudo styles, selector flags,
/// and state dependencies in document flat-tree DFS preorder.
#[derive(PartialEq, Debug)]
struct ElementSnapshot {
    tag: String,
    id: Option<String>,
    style: Option<Arc<ComputedStyle>>,
    pseudo: Option<Box<PseudoStyles>>,
    selector_flags: u16,
    state_dependencies: u32,
}

#[derive(PartialEq, Debug)]
struct StepSnapshot {
    elements: Vec<ElementSnapshot>,
    images: Vec<style::StyledImage>,
}

fn snapshot_step(page: &mut Page) -> StepSnapshot {
    let mut elements = Vec::new();
    let Page {
        dom,
        document,
        token,
        ..
    } = page;
    dom.read(|cx| {
        let doc = document.get(cx.gc);
        collect_snapshots(cx, token, doc, &mut elements);
    });
    StepSnapshot {
        elements,
        images: page.engine.take_images(),
    }
}

fn collect_snapshots<'gc>(
    cx: &Cx<'_, 'gc>,
    token: &dom::LocalToken,
    root: NodeRef<'gc>,
    out: &mut Vec<ElementSnapshot>,
) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if cx.kind(node) == NodeKind::Element {
            let tag = cx
                .qualified_name(node)
                .map(|q| names::get(q.local()).to_string())
                .unwrap_or_default();
            let id = cx
                .attribute_value_by_id(node, names::ID)
                .map(|v| v.borrow().to_string());
            let style = cx.computed_style(node, token).cloned();
            let pseudo = cx.element_style(node, token).and_then(|s| s.pseudo.clone());
            out.push(ElementSnapshot {
                tag,
                id,
                style,
                pseudo,
                selector_flags: cx.selector_flags(node),
                state_dependencies: cx.state_dependencies(node),
            });
        }
        let base = stack.len();
        for child in cx.flat_tree_children(node) {
            stack.push(child);
        }
        if cx.is_shadow_host(node) {
            let mut child = cx.first_child(node);
            while let Some(at) = child {
                child = cx.next_sibling(at);
                if cx.assigned_slot(at).is_none() {
                    stack.push(at);
                }
            }
        }
        stack[base..].reverse();
    }
}

/// Runs `scenario` once single-threaded (`pool = None`) and once on a 4-thread
/// `StylePool` with `threshold` (keeping one `LocalToken` alive at a time),
/// asserting bit-for-bit equality of every recorded step's snapshot.
fn compare_single_vs_parallel(
    html: &str,
    threshold: usize,
    scenario: impl Fn(&mut Page, bool) -> Vec<(&'static str, StepSnapshot)>,
) {
    let single_steps = {
        let mut page = Page::parsed(html);
        scenario(&mut page, false)
    };
    let parallel_steps = {
        let mut page = Page::parsed(html);
        page.engine.set_pool(Some(Arc::new(StylePool::new(4))));
        page.engine.set_parallel_threshold_for_testing(threshold);
        let steps = scenario(&mut page, true);
        assert_eq!(
            page.engine.fallback_selectors_for_testing(),
            0,
            "unexpected selector fallback in parallel run"
        );
        steps
    };
    assert_eq!(single_steps.len(), parallel_steps.len());
    for ((label, s), (_, p)) in single_steps.iter().zip(&parallel_steps) {
        assert_eq!(
            s.elements.len(),
            p.elements.len(),
            "{label}: element counts differ"
        );
        for (i, (se, pe)) in s.elements.iter().zip(&p.elements).enumerate() {
            assert_eq!(
                se.style, pe.style,
                "{label}: ComputedStyle mismatch at elem #{i} <{} id={:?}>",
                se.tag, se.id
            );
            assert_eq!(
                se.pseudo, pe.pseudo,
                "{label}: PseudoStyles mismatch at elem #{i} <{} id={:?}>",
                se.tag, se.id
            );
            assert_eq!(
                se.selector_flags, pe.selector_flags,
                "{label}: selector_flags mismatch at elem #{i} <{} id={:?}>",
                se.tag, se.id
            );
            assert_eq!(
                se.state_dependencies, pe.state_dependencies,
                "{label}: state_dependencies mismatch at elem #{i} <{} id={:?}>",
                se.tag, se.id
            );
        }
        assert_eq!(s.images, p.images, "{label}: images mismatch");
    }
}

#[test]
fn wide_flat_tree_and_deep_unbalanced_tree_match_single_threaded() {
    let mut html = String::from(
        "<!doctype html><style>
            .list > li { color: rgb(10, 20, 30); padding: 4px; }
            .list > li.odd { color: rgb(200, 10, 10); }
            .list > li:nth-child(3n) { background-color: rgb(240, 240, 240); }
            .deep .branch .leaf { margin-left: 12px; font-weight: bold; }
            .deep .branch:first-child .leaf { padding-right: 7px; }
            .deep x-stage5-card[data-stage5-k='v'].Stage5Dyn { color: rgb(1, 2, 3); }
        </style><ul class='list' id='list'>",
    );
    for i in 0..320 {
        let cls = if i % 2 == 1 { " class='odd'" } else { "" };
        html.push_str(&format!("<li id='li{i}'{cls}>item {i}</li>"));
    }
    html.push_str("</ul><div class='deep' id='deep'>");
    for _ in 0..20 {
        html.push_str("<div class='wrap'>");
    }
    html.push_str("<div class='branch' id='b1'>");
    for i in 0..80 {
        html.push_str(&format!(
            "<div class='leaf'><x-stage5-card class='Stage5Dyn' data-stage5-k='v' id='dyn{i}'>d</x-stage5-card></div>"
        ));
    }
    html.push_str("</div><div class='branch' id='b2'>");
    for i in 0..80 {
        html.push_str(&format!("<span class='leaf' id='sp{i}'>s</span>"));
    }
    html.push_str("</div>");
    for _ in 0..20 {
        html.push_str("</div>");
    }
    html.push_str("</div>");

    compare_single_vs_parallel(&html, 64, |page, is_parallel| {
        page.recalc();
        if is_parallel {
            assert!(
                page.engine.parallel_walks_for_testing() >= 1,
                "expected parallel FlatTree walk on wide+deep 500-node tree"
            );
            assert!(
                page.engine.parallel_elements_for_testing() >= 480,
                "expected most elements styled in parallel, got {}",
                page.engine.parallel_elements_for_testing()
            );
        }
        assert_eq!(page.style("dyn0").color, Color::rgb(1, 2, 3));
        assert_eq!(page.style("li1").color, Color::rgb(200, 10, 10));
        let s1 = snapshot_step(page);
        // Incremental append directly under `b2` (the 2nd `.branch`): makes
        // `b2` a context ancestor with `ancestor_positional && !ancestor_sibling_or_type`
        // so `.branch:first-child .leaf` relies on O(1) `sibling_element_index`!
        page.with("b2", |cx, b2| {
            let doc = cx.document_of(b2);
            for i in 80..150 {
                let sp = cx.create_element(doc, QualName::html("span"));
                cx.set_attribute(sp, "class", "leaf");
                cx.set_attribute(sp, "id", &format!("sp{i}"));
                cx.append_child(b2, sp).unwrap();
            }
        });
        page.recalc();
        if is_parallel {
            assert!(page.engine.parallel_walks_for_testing() >= 2);
        }
        let s2 = snapshot_step(page);
        vec![
            ("wide+deep initial", s1),
            ("wide+deep context ancestor positional", s2),
        ]
    });
}

#[test]
fn svg_large_chart_parallel_hints_l1_l2_and_long_d() {
    let long_d = "M0,0 ".to_owned() + &"L10,10 ".repeat(20) + "Z";
    let mut html = String::from(
        "<!doctype html><style>
            svg rect.bar { opacity: 0.9; }
            svg path.line { fill: none; }
        </style><svg id='chart' width='800' height='400'>",
    );
    for i in 0..160 {
        let color = if i % 4 == 0 {
            "steelblue"
        } else if i % 4 == 1 {
            "#ff5500"
        } else {
            "rgb(12, 34, 56)"
        };
        html.push_str(&format!(
            "<rect class='bar' id='r{i}' fill='{color}' stroke='black' stroke-width='2' stroke-dasharray='4 2' transform='translate(10, 20)' data-idx='{i}'/>"
        ));
    }
    for i in 0..80 {
        let d = if i % 2 == 0 { "M0 0 L10 10 Z" } else { &long_d };
        html.push_str(&format!(
            "<path class='line' id='p{i}' d='{d}' stroke='green' stroke-dasharray='6 3'/>"
        ));
    }
    html.push_str("</svg>");

    compare_single_vs_parallel(&html, 64, |page, is_parallel| {
        page.recalc();
        if is_parallel {
            assert!(page.engine.parallel_walks_for_testing() >= 1);
            assert!(
                page.engine.whole_presentation_hits_for_testing() > 0,
                "expected WholeElementPresentationCache L1/L2 hits across repeated SVG bars"
            );
            assert!(
                page.engine.presentation_attributes_for_testing() > 0,
                "expected PresentationAttributeCache L1->L2 merge for stroke-dasharray"
            );
        }
        let s1 = snapshot_step(page);
        page.with("chart", |cx, svg| {
            cx.set_attribute(svg, "class", "active");
        });
        page.recalc();
        let s2 = snapshot_step(page);
        vec![("svg initial", s1), ("svg after mutation", s2)]
    });
}

#[test]
fn html_presentational_hints_tables_dir_and_contenteditable() {
    let mut html = String::from(
        "<!doctype html><style>
            td { font-size: 14px; }
            div:dir(rtl) { color: rgb(90, 10, 10); }
        </style>
        <div id='ed' contenteditable='true'>editable</div>
        <div id='rtl' dir='rtl'><span id='inrtl'>x</span></div>
        <div id='autodir' dir='auto'>\u{05D0}\u{05D1}</div>
        <bdi id='bdi'>abc</bdi>
        <img id='img' width='40' height='20'>
        <button id='pseudo' pseudo='-webkit-media-controls-play-button'></button>
        <ol id='ol' start='5' reversed><li id='oli' value='9'>x</li></ol>
        <table id='tbl' border='2' cellpadding='6' bordercolor='navy'>
            <thead><tr><th id='th0' align='right'>H</th></tr></thead>
            <tbody id='tb'>",
    );
    for i in 0..40 {
        html.push_str(&format!(
            "<tr><td id='td{i}' width='50' bgcolor='#eeeeee' valign='top' nowrap>c{i}</td></tr>"
        ));
    }
    html.push_str("</tbody></table>");

    compare_single_vs_parallel(&html, 8, |page, is_parallel| {
        page.recalc();
        if is_parallel {
            assert!(page.engine.parallel_walks_for_testing() >= 1);
        }
        let s1 = snapshot_step(page);
        page.with("tb", |cx, tb| {
            let doc = cx.document_of(tb);
            for i in 40..60 {
                let tr = cx.create_element(doc, QualName::html("tr"));
                let td = cx.create_element(doc, QualName::html("td"));
                cx.set_attribute(td, "id", &format!("td{i}"));
                cx.append_child(tr, td).unwrap();
                cx.append_child(tb, tr).unwrap();
            }
        });
        page.recalc();
        if is_parallel {
            assert!(page.engine.parallel_walks_for_testing() >= 2);
        }
        let s2 = snapshot_step(page);
        vec![("html hints initial", s1), ("html table appended rows", s2)]
    });
}

#[test]
fn complex_selectors_combinators_nth_lang_dir_quirks_and_ancestor_siblings() {
    // No doctype -> quirks mode (tests case-insensitive `#MyId` & `.MyClass` too).
    let mut html = String::from(
        "<style>
            header + main .item { color: rgb(11, 22, 33); }
            section:first-child .a { margin-top: 3px; }
            section:nth-child(2) .b { margin-top: 5px; }
            section:nth-of-type(2) .c { margin-top: 7px; }
            div:nth-child(odd of .hit) span { padding-left: 9px; }
            p:empty { display: none; }
            :root div[data-x^='foo'] { border-top-width: 2px; border-top-style: solid; }
            [style] { opacity: 0.8; }
            [class*='bar'] { z-index: 3; position: relative; }
            [id='t1'] { margin-bottom: 4px; }
            :lang(fr) { letter-spacing: 2px; }
            a:link { text-decoration-line: underline; }
            #MyMain .item { margin-right: 6px; }
            .MyWrap .item { padding-right: 8px; }
            .item:hover { opacity: 0.5; }
        </style>
        <header id='hdr'>h</header>
        <main id='mymain' class='mywrap' lang='fr'>
            <section id='s1'><div class='a item myclass' id='myid' data-x='foobar' style='padding-top: 1px'>x</div></section>
            <section id='s2'>",
    );
    for i in 0..40 {
        let hit = if i % 2 == 0 { " hit bar" } else { "" };
        html.push_str(&format!(
            "<div class='b c{hit}' id='t{i}'><span class='item' id='sp{i}'>t</span><p id='ep{i}'></p><a href='#x' id='lk{i}'>a</a></div>"
        ));
    }
    html.push_str("</section></main>");

    compare_single_vs_parallel(&html, 8, |page, is_parallel| {
        // Its check of what is below those that moved is made on one thread.
        page.engine.set_verify_for_testing(false);
        page.recalc();
        if is_parallel {
            assert!(page.engine.parallel_walks_for_testing() >= 1);
        }
        let s1 = snapshot_step(page);
        page.with("s2", |cx, s2| {
            let doc = cx.document_of(s2);
            for i in 40..60 {
                let d = cx.create_element(doc, QualName::html("div"));
                cx.set_attribute(d, "class", "b c hit bar");
                cx.set_attribute(d, "id", &format!("t{i}"));
                let sp = cx.create_element(doc, QualName::html("span"));
                cx.set_attribute(sp, "class", "item");
                cx.append_child(d, sp).unwrap();
                cx.append_child(s2, d).unwrap();
            }
        });
        page.recalc();
        if is_parallel {
            assert!(page.engine.parallel_walks_for_testing() >= 2);
        }
        let s2 = snapshot_step(page);
        vec![
            ("complex quirks initial", s1),
            ("complex recalc-root under s2", s2),
        ]
    });

    // Isolated descended sibling combinator (`header + main .item`, no `:nth-of-type`
    // or `of S`): verifies `Features::ancestor_sibling_or_type` triggers shallow
    // ancestor-sibling materialization when `scope_parent` is `main`.
    let mut sib_html = String::from(
        "<!doctype html><style>header + main .item { color: rgb(44, 55, 66); }</style>
        <header id='h'>h</header><main id='m'>",
    );
    for i in 0..16 {
        sib_html.push_str(&format!("<div class='item' id='i{i}'>x</div>"));
    }
    sib_html.push_str("</main>");
    compare_single_vs_parallel(&sib_html, 8, |page, is_parallel| {
        page.recalc();
        let s1 = snapshot_step(page);
        page.with("m", |cx, m| {
            let doc = cx.document_of(m);
            for i in 16..32 {
                let d = cx.create_element(doc, QualName::html("div"));
                cx.set_attribute(d, "class", "item");
                cx.set_attribute(d, "id", &format!("i{i}"));
                cx.append_child(m, d).unwrap();
            }
        });
        page.recalc();
        if is_parallel {
            assert!(page.engine.parallel_walks_for_testing() >= 2);
        }
        assert_eq!(page.style("i20").color, Color::rgb(44, 55, 66));
        vec![
            ("ancestor+ initial", s1),
            ("ancestor+ under main", snapshot_step(page)),
        ]
    });
}

#[test]
fn pseudo_elements_marker_selection_content_attr_and_images() {
    let mut html = String::from(
        "<!doctype html><style>
            .card::before { content: attr(data-label) '!'; color: rgb(1, 2, 3); }
            .card::after { content: 'end'; width: 10vw; background: url('https://example.test/after.png'); }
            .card::selection { color: rgb(255, 255, 0); background-color: rgb(0, 0, 128); }
            li { display: list-item; }
            li::marker { color: rgb(120, 40, 20); }
            .bg { background-image: url('https://example.test/bg.png'); }
            .hidden { display: none; }
        </style><div id='wrap'>",
    );
    for i in 0..30 {
        let cls = if i % 5 == 0 {
            "card bg hidden"
        } else {
            "card bg"
        };
        html.push_str(&format!(
            "<div class='{cls}' id='c{i}' data-label='L{i}'><ul><li id='li{i}'>x</li></ul></div>"
        ));
    }
    html.push_str("</div>");

    compare_single_vs_parallel(&html, 8, |page, is_parallel| {
        page.set_viewport(SizeF::new(1000.0, 800.0), 1.0);
        page.recalc();
        if is_parallel {
            assert!(page.engine.parallel_walks_for_testing() >= 1);
        }
        let s1 = snapshot_step(page);
        // Resize viewport immediately after the parallel pass so `viewport_used`
        // must have been propagated by `restyle_children_parallel`.
        assert!(page.set_viewport(SizeF::new(500.0, 800.0), 1.0));
        page.recalc();
        let s2 = snapshot_step(page);
        page.with("c1", |cx, c1| {
            cx.set_attribute(c1, "data-label", "UPDATED");
        });
        page.recalc();
        let s3 = snapshot_step(page);
        vec![
            ("pseudo+attr+bg initial", s1),
            ("viewport resize after parallel", s2),
            ("pseudo content attr updated", s3),
        ]
    });
}

#[test]
fn inline_delegation_for_shadow_hosts_animations_forms_contents_and_local_recalc() {
    let mut html = String::from(
        "<!doctype html><style>
            @keyframes fade { from { opacity: 0; } to { opacity: 1; } }
            .anim { animation-name: fade; animation-duration: 1s; }
            .trans { transition: color 0.5s; color: rgb(10, 10, 10); }
            .trans.on { color: rgb(200, 20, 20); }
            .flex { display: flex; }
            .contents { display: contents; }
            .inh-parent { border-color: rgb(30, 60, 90); color: rgb(15, 25, 35); }
            .inh-parent.alt { border-color: rgb(90, 60, 30); color: rgb(15, 25, 35); }
            .inh-child { border-color: inherit; }
            .local-parent { color: rgb(1, 1, 1); }
            .local-parent.red { color: rgb(222, 0, 0); }
            .pad.dirty { opacity: 0.9; }
            .pseudo-anim.go::before { content: 'p'; animation-name: fade; animation-duration: 1s; }
            input:checked { opacity: 0.5; }
            input:disabled { opacity: 0.25; }
            textarea:placeholder-shown { color: rgb(77, 77, 77); }
        </style><div id='root'>
            <div id='host'><span id='slotted'>S</span></div>
            <div class='flex'><div class='contents' id='dc'><span id='dc_item'>I</span></div></div>
            <div class='inh-parent' id='inhp'><div class='inh-child' id='inhc'>C</div></div>
            <div class='local-parent' id='lp'><span id='lc1'>a</span><span id='lc2'>b</span></div>
            <div class='local-parent' id='lp2'><span id='lc_dirty' class='pad'>a</span><span id='lc_clean'>b</span></div>
            <div class='local-parent' id='lp3'><div id='cc'><span id='cc_dirty' class='pad'>c</span></div></div>
            <div class='pseudo-anim' id='pa0'>P</div>
            <div class='anim' id='anim0'>A</div>
            <div class='trans' id='tr0'>T</div>
            <form id='fm'>
                <input id='chk' type='checkbox' checked>
                <input id='dis' type='text' disabled>
                <textarea id='ta' placeholder='hint'></textarea>
                <select id='sel'><option id='opt' selected>O</option></select>
            </form>
            <meter id='meter' value='1'></meter><progress id='progress' value='1'></progress>
            <img id='img' src='' width='40' height='30'><img id='img2' src='' alt='A'>
            <details id='det'><summary id='sum'>S</summary><summary id='sum2'>T</summary></details>
            <details id='det2' open>r</details>
            <summary id='sum3'>U</summary>",
    );
    for i in 0..30 {
        html.push_str(&format!("<div id='pad{i}' class='pad'>p{i}</div>"));
    }
    html.push_str("</div>");

    compare_single_vs_parallel(&html, 8, |page, is_parallel| {
        page.with("host", |cx, host| {
            attach_shadow(
                cx,
                host,
                "<style>:host { border-left-width: 4px; border-left-style: solid; } ::slotted(span) { color: rgb(0, 128, 0); }</style><slot></slot>",
            );
        });
        page.ensure_ua_trees();
        page.recalc();
        if is_parallel {
            assert!(page.engine.parallel_walks_for_testing() >= 1);
        }
        // The UA's rule for a `<details>`' main summary alone.
        let list_item = computed_style::Display::ListItem;
        assert_eq!(page.style("sum").display, list_item);
        for other in ["sum2", "sum3"] {
            assert_ne!(page.style(other).display, list_item, "{other}");
        }
        let s1 = snapshot_step(page);
        page.with("root", |cx, root| {
            let doc = cx.document_of(root);
            let lp = find(cx, doc, "lp").unwrap();
            cx.set_attribute(lp, "class", "local-parent red");
            let lp2 = find(cx, doc, "lp2").unwrap();
            cx.set_attribute(lp2, "class", "local-parent red");
            let lc_dirty = find(cx, doc, "lc_dirty").unwrap();
            cx.set_attribute(lc_dirty, "class", "pad dirty");
            let lp3 = find(cx, doc, "lp3").unwrap();
            cx.set_attribute(lp3, "class", "local-parent red");
            let cc_dirty = find(cx, doc, "cc_dirty").unwrap();
            cx.set_attribute(cc_dirty, "class", "pad dirty");
            let pa0 = find(cx, doc, "pa0").unwrap();
            cx.set_attribute(pa0, "class", "pseudo-anim go");
            let inhp = find(cx, doc, "inhp").unwrap();
            cx.set_attribute(inhp, "class", "inh-parent alt");
            let tr0 = find(cx, doc, "tr0").unwrap();
            cx.set_attribute(tr0, "class", "trans on");
            for i in 0..16 {
                let pad = find(cx, doc, &format!("pad{i}")).unwrap();
                cx.set_attribute(pad, "class", "pad dirty");
            }
        });
        page.recalc();
        if is_parallel {
            assert!(page.engine.parallel_walks_for_testing() >= 2);
        }
        assert_eq!(page.style("lc1").color, Color::rgb(222, 0, 0));
        assert_eq!(page.style("lc_clean").color, Color::rgb(222, 0, 0));
        assert_eq!(page.style("cc_dirty").color, Color::rgb(222, 0, 0));
        let s2 = snapshot_step(page);
        vec![("delegation initial", s1), ("delegation incremental", s2)]
    });
}

#[test]
fn below_threshold_single_thread_pool_and_has_selector_stay_single_threaded() {
    // 1. Small tree below default threshold (128) keeps `StylePool` uninitialized.
    {
        let pool = Arc::new(StylePool::new(4));
        let mut small = Page::parsed(
            "<!doctype html><style>div { color: red; }</style><div>a</div><div>b</div>",
        );
        small.engine.set_pool(Some(Arc::clone(&pool)));
        small.recalc();
        assert_eq!(small.engine.parallel_walks_for_testing(), 0);
        assert!(!pool.is_initialized());
    }

    // 2. `:has()` stylesheet stays strictly single-threaded even above threshold.
    let mut has_html =
        String::from("<!doctype html><style>div:has(span) { color: blue; }</style><div id='w'>");
    for i in 0..32 {
        has_html.push_str(&format!("<div id='d{i}'><span>x</span></div>"));
    }
    has_html.push_str("</div>");
    compare_single_vs_parallel(&has_html, 4, |page, is_parallel| {
        page.recalc();
        if is_parallel {
            assert_eq!(page.engine.parallel_walks_for_testing(), 0);
        }
        vec![(":has() single-thread fallback", snapshot_step(page))]
    });

    // 2b. A shadow tree's `:has()` keeps the document's so only while its
    // sheet is there, its media matching.
    {
        let light: String = (0..32).map(|i| format!("<b id='b{i}'>x</b>")).collect();
        let mut page = Page::with_shadows(
            &format!("<!doctype html><div id=host></div><div id=w>{light}</div>"),
            &[(
                "host",
                "<style id=sheet>@media (max-width: 500px) { p:has(b) { color: blue } }</style><p></p>",
            )],
        );
        page.engine.set_pool(Some(Arc::new(StylePool::new(4))));
        page.engine.set_parallel_threshold_for_testing(4);
        let walks = |page: &mut Page, width: f32| {
            page.engine.set_viewport(SizeF::new(width, 100.0), 1.0);
            // What inherits, below `#w`.
            page.with("w", |cx, w| cx.set_attribute(w, "style", "color: red"));
            page.recalc();
            let before = page.engine.parallel_walks_for_testing();
            page.with("w", |cx, w| cx.set_attribute(w, "style", "color: blue"));
            page.recalc();
            page.engine.parallel_walks_for_testing() - before
        };
        assert!(walks(&mut page, 800.0) > 0);
        assert_eq!(walks(&mut page, 400.0), 0);
        assert!(walks(&mut page, 800.0) > 0, "its media don't match");
        assert_eq!(walks(&mut page, 400.0), 0);
        page.with("sheet", |cx, sheet| cx.remove(sheet));
        assert!(walks(&mut page, 400.0) > 0, "it is gone");
    }

    // 3. `StylePool::new(1)` never spawns threads or runs parallel path.
    {
        let mut one = Page::parsed(&has_html.replace(":has(span)", ""));
        one.engine.set_pool(Some(Arc::new(StylePool::new(1))));
        one.engine.set_parallel_threshold_for_testing(4);
        one.recalc();
        assert_eq!(one.engine.parallel_walks_for_testing(), 0);
    }

    // 4. Clean siblings do not count toward the dirty parallel threshold.
    {
        let mut clean_html =
            String::from("<!doctype html><style>.on { color: red; }</style><div id='c'>");
        for i in 0..24 {
            clean_html.push_str(&format!("<div id='n{i}'>x</div>"));
        }
        clean_html.push_str("</div>");
        let mut page = Page::parsed(&clean_html);
        page.engine.set_pool(Some(Arc::new(StylePool::new(4))));
        page.engine.set_parallel_threshold_for_testing(10);
        page.recalc();
        let before = page.engine.parallel_walks_for_testing();
        assert!(before >= 1);
        page.with("n0", |cx, n0| cx.set_attribute(n0, "class", "on"));
        page.with("n1", |cx, n1| cx.set_attribute(n1, "class", "on"));
        page.recalc();
        assert_eq!(
            page.engine.parallel_walks_for_testing(),
            before,
            "2 dirty elements among 24 clean siblings must stay below threshold=10"
        );
    }

    // 5. An animated wrapper with many non-animated children is skipped by the
    // outer threshold probe (avoiding wasted outer flatten/delegation) while
    // its non-animated children still parallelize once the wrapper is styled.
    {
        let mut anim_wrap_html = String::from(
            "<!doctype html><style>
                @keyframes pulse { from { opacity: 0.5; } to { opacity: 1; } }
                .anim-wrap { animation-name: pulse; animation-duration: 1s; }
                .item { color: rgb(20, 40, 60); }
                .item.on { color: rgb(200, 40, 60); }
            </style><div id='outer'><div id='sib' class='item'>s</div><div id='wrap' class='anim-wrap'>",
        );
        for i in 0..80 {
            anim_wrap_html.push_str(&format!("<span id='it{i}' class='item'>x</span>"));
        }
        anim_wrap_html.push_str("</div></div>");
        compare_single_vs_parallel(&anim_wrap_html, 40, |page, is_parallel| {
            page.recalc();
            let s1 = snapshot_step(page);
            // Wrapper now has `element_has_animations == true`; mutating both
            // `sib` (raising `style_recalc_root` to `outer`) and all 80
            // children inside `wrap` must skip flattening `outer` (only 1
            // non-delegated dirty node) and parallelize directly under `wrap`.
            page.with("outer", |cx, outer| {
                let doc = cx.document_of(outer);
                let sib = find(cx, doc, "sib").unwrap();
                cx.set_attribute(sib, "class", "item on");
                for i in 0..80 {
                    let it = find(cx, doc, &format!("it{i}")).unwrap();
                    cx.set_attribute(it, "class", "item on");
                }
            });
            let before = page.engine.parallel_walks_for_testing();
            page.recalc();
            if is_parallel {
                assert!(
                    page.engine.parallel_walks_for_testing() > before,
                    "non-animated children inside animated wrapper should parallelize"
                );
            }
            assert_eq!(page.style("it0").color, Color::rgb(200, 40, 60));
            vec![
                ("anim-wrap initial", s1),
                ("anim-wrap inner parallel", snapshot_step(page)),
            ]
        });
    }
}

#[test]
fn incremental_recalc_root_and_arena_reuse_across_many_recalcs() {
    let mut html = String::from(
        "<!doctype html><style>
            .dark .row { background-color: rgb(20, 20, 20); color: rgb(230, 230, 230); }
            .row { color: rgb(10, 10, 10); }
            .row.hi { font-weight: bold; }
        </style><div id='app'>",
    );
    for i in 0..100 {
        html.push_str(&format!("<div class='row' id='r{i}'>r{i}</div>"));
    }
    html.push_str("</div>");

    compare_single_vs_parallel(&html, 16, |page, is_parallel| {
        page.recalc();
        if is_parallel {
            assert_eq!(page.engine.parallel_walks_for_testing(), 1);
        }
        let s1 = snapshot_step(page);

        page.with("app", |cx, app| {
            cx.set_attribute(app, "class", "dark");
        });
        page.recalc();
        if is_parallel {
            assert_eq!(page.engine.parallel_walks_for_testing(), 2);
        }
        let s2 = snapshot_step(page);

        page.with("app", |cx, app| {
            let doc = cx.document_of(app);
            for i in 100..150 {
                let d = cx.create_element(doc, QualName::html("div"));
                cx.set_attribute(d, "class", "row hi");
                cx.set_attribute(d, "id", &format!("r{i}"));
                cx.append_child(app, d).unwrap();
            }
        });
        page.recalc();
        if is_parallel {
            assert_eq!(page.engine.parallel_walks_for_testing(), 3);
        }
        let s3 = snapshot_step(page);

        page.with("app", |cx, app| {
            cx.remove_attribute(app, "class");
        });
        page.recalc();
        if is_parallel {
            assert_eq!(page.engine.parallel_walks_for_testing(), 4);
        }
        let s4 = snapshot_step(page);

        vec![
            ("reuse step 1 initial", s1),
            ("reuse step 2 dark toggle", s2),
            ("reuse step 3 append under clean", s3),
            ("reuse step 4 dark off", s4),
        ]
    });
}

#[test]
fn fullscreen_pseudo_and_modal_match_identically_in_parallel_walk() {
    let mut html = String::from(
        "<!doctype html><style>
            :fullscreen { color: rgb(12, 34, 56); }
            .item:modal { font-size: 20px; }
            #host:fullscreen .child { background-color: rgb(0, 128, 0); }
            .dirty .item { letter-spacing: 1px; }
        </style><div id='host'>",
    );
    for i in 0..80 {
        html.push_str(&format!(
            "<div class='item' id='i{i}'><span class='child' id='c{i}'>x</span></div>"
        ));
    }
    html.push_str("</div>");

    compare_single_vs_parallel(&html, 16, |page, is_parallel| {
        page.recalc();
        if is_parallel {
            assert_eq!(page.engine.parallel_walks_for_testing(), 1);
        }
        let s1 = snapshot_step(page);

        page.with("host", |cx, host| {
            let doc = cx.document_of(host);
            cx.enter_fullscreen_element(doc, host);
            cx.set_attribute(host, "class", "dirty");
        });
        page.with("i5", |cx, item| {
            let doc = cx.document_of(item);
            cx.enter_fullscreen_element(doc, item);
        });
        page.recalc();
        if is_parallel {
            assert_eq!(page.engine.parallel_walks_for_testing(), 2);
        }
        let s2 = snapshot_step(page);

        page.with("host", |cx, host| {
            let doc = cx.document_of(host);
            cx.exit_fullscreen_element(doc, host);
            cx.remove_attribute(host, "class");
        });
        page.with("i5", |cx, item| {
            let doc = cx.document_of(item);
            cx.exit_fullscreen_element(doc, item);
        });
        page.recalc();
        if is_parallel {
            assert_eq!(page.engine.parallel_walks_for_testing(), 3);
        }
        let s3 = snapshot_step(page);

        vec![
            ("fullscreen step 1 initial", s1),
            ("fullscreen step 2 active", s2),
            ("fullscreen step 3 exited", s3),
        ]
    });
}

#[test]
fn deep_tree_10000_chain_and_comb_restyle_in_parallel_without_stack_overflow() {
    const CHAIN_DEPTH: usize = 10_000;
    const COMB_DEPTH: usize = 200;

    // 1. 10,000-deep single-child `<span>` chain (`display: none`, matching
    //    Blink's `deep-tree-clonenode`) exercises iterative `flatten_children`,
    //    iterative single-large spine descent, and sequential tail walk.
    let html = "<!doctype html><style>\
        .hot span { color: rgb(20, 40, 60); }\
        #deep-leaf { font-size: 22px; }\
        </style><div id='root' style='display:none'></div>";
    compare_single_vs_parallel(html, 64, |page, is_parallel| {
        page.with("root", |cx, root| {
            let doc = cx.document_of(root);
            let mut parent = root;
            for level in 0..CHAIN_DEPTH {
                let span = cx.create_element(doc, QualName::html("span"));
                if level + 1 == CHAIN_DEPTH {
                    cx.set_attribute(span, "id", "deep-leaf");
                }
                cx.append_child(parent, span).unwrap();
                parent = span;
            }
        });
        page.recalc();
        if is_parallel {
            assert!(page.engine.parallel_walks_for_testing() >= 1);
        }
        assert_eq!(page.style("deep-leaf").font.size, 22.0);
        let s1 = snapshot_step(page);

        page.with("root", |cx, root| {
            cx.set_attribute(root, "class", "hot");
        });
        page.recalc();
        assert_eq!(page.style("deep-leaf").color, Color::rgb(20, 40, 60));
        let s2 = snapshot_step(page);
        vec![("deep chain initial", s1), ("deep chain hot", s2)]
    });

    // 2. Deep comb tree (each level has a leaf sibling plus a large subtree,
    //    exceeding `MAX_PARALLEL_FANOUT_DEPTH`) verifies bit-for-bit parity
    //    between single-threaded and parallel paths across multi-chunk fan-out
    //    and sequential fallback.
    let comb_html = "<!doctype html><style>\
        .comb p { color: rgb(5, 15, 25); }\
        .comb .b { letter-spacing: 2px; }\
        </style><div id='comb' class='comb'></div>";
    compare_single_vs_parallel(comb_html, 16, |page, is_parallel| {
        page.with("comb", |cx, comb| {
            let doc = cx.document_of(comb);
            let mut parent = comb;
            for level in 0..COMB_DEPTH {
                let leaf = cx.create_element(doc, QualName::html("p"));
                cx.set_attribute(leaf, "id", &format!("p{level}"));
                cx.append_child(parent, leaf).unwrap();
                let next = cx.create_element(doc, QualName::html("div"));
                cx.set_attribute(next, "class", "b");
                cx.set_attribute(next, "id", &format!("d{level}"));
                cx.append_child(parent, next).unwrap();
                parent = next;
            }
        });
        page.recalc();
        if is_parallel {
            assert!(page.engine.parallel_walks_for_testing() >= 1);
        }
        vec![("comb initial", snapshot_step(page))]
    });
}

/// Each `lang`, in a tree of one and of many threads: HTML's (alone on an
/// element of no other hint, and beside others), SVG's and what has none.
#[test]
fn a_wide_tree_in_many_languages() {
    let languages = ["ja", "ko", "zh-CN", "zh-TW", ""];
    let mut html = String::from("<!doctype html><div id=top lang=en>");
    for (i, language) in languages.iter().cycle().take(100).enumerate() {
        html.push_str(&format!(
            "<p id=p{i} lang='{language}'><b id=b{i}>x</b></p>\
             <p id=h{i} lang='{language}' dir=rtl></p><p id=n{i}></p>\
             <table><tr><td id=t{i} lang='{language}' width=5></table>\
             <svg><g id=g{i} lang='{language}' fill=red><rect id=r{i} fill=red /></g></svg>"
        ));
    }
    html.push_str("</div>");
    compare_single_vs_parallel(&html, 8, |page, is_parallel| {
        page.recalc();
        if is_parallel {
            assert!(page.engine.parallel_walks_for_testing() >= 1);
        }
        for (i, language) in languages.iter().cycle().take(100).enumerate() {
            let want = (!language.is_empty()).then_some(*language);
            for id in ["p", "b", "h", "t", "g", "r"] {
                let style = page.style(&format!("{id}{i}"));
                assert_eq!(style.font.locale.as_deref(), want, "{id}{i}");
            }
            let style = page.style(&format!("n{i}"));
            assert_eq!(style.font.locale.as_deref(), Some("en"));
        }
        let first = snapshot_step(page);
        page.with("top", |cx, top| cx.set_attribute(top, "lang", "ja"));
        page.recalc();
        assert_eq!(page.style("n7").font.locale.as_deref(), Some("ja"));
        vec![("languages", first), ("another", snapshot_step(page))]
    });
}
