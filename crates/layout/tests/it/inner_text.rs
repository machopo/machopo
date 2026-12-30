//! HTML § 3.2.6.1 rendered text collection (`BoxTree::rendered_text`) tests.

use dom::{NodeKind, NodeRef, QualName, ShadowRootInit, ShadowRootMode, names::local};

use crate::page::Page;

fn find_by_id<'gc>(cx: &dom::Cx<'_, 'gc>, root: NodeRef<'gc>, id: &str) -> Option<NodeRef<'gc>> {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if cx.kind(node) == NodeKind::Element
            && cx
                .attribute_value_by_id(node, local::ID)
                .is_some_and(|val| val.borrow().to_str() == id)
        {
            return Some(node);
        }
        let mut children = Vec::new();
        let mut child = cx.first_child(node);
        while let Some(c) = child {
            children.push(c);
            child = cx.next_sibling(c);
        }
        for c in children.into_iter().rev() {
            stack.push(c);
        }
    }
    None
}

fn rendered_of(html: &str, target_id: &str) -> Option<String> {
    let page = Page::new(html);
    page.dom.read(|cx| {
        let doc = page.document.get(cx.gc);
        let target = find_by_id(cx, doc, target_id)
            .unwrap_or_else(|| panic!("missing #{target_id} in {html}"));
        page.tree.rendered_text(cx, &page.token, target)
    })
}

#[test]
fn white_space_modes_and_text_transform() {
    assert_eq!(
        rendered_of("<div id=t>  abc   def  </div>", "t").as_deref(),
        Some("abc def")
    );
    assert_eq!(
        rendered_of("<div id=t>abc\t\ndef</div>", "t").as_deref(),
        Some("abc def")
    );
    assert_eq!(
        rendered_of("<pre id=t>  abc  \n def </pre>", "t").as_deref(),
        Some("  abc  \n def ")
    );
    assert_eq!(
        rendered_of(
            "<div id=t style='white-space:pre-line'>  a  \n  b  </div>",
            "t"
        )
        .as_deref(),
        Some("a\nb")
    );
    assert_eq!(
        rendered_of("<div id=t style='width:0'>abc def</div>", "t").as_deref(),
        Some("abc def")
    );
    assert_eq!(
        rendered_of("<div id=t style='width:0'>abc&shy;def</div>", "t").as_deref(),
        Some("abc\u{AD}def")
    );
    assert_eq!(
        rendered_of(
            "<div id=t style='text-transform:uppercase'>Ma\u{DF}</div>",
            "t"
        )
        .as_deref(),
        Some("MASS")
    );
    assert_eq!(
        rendered_of("<div id=t><span>abc </span><span></span> def</div>", "t").as_deref(),
        Some("abc def")
    );
    assert_eq!(
        rendered_of(
            "<div id=t>abc <span style='display:inline-block'></span> def</div>",
            "t"
        )
        .as_deref(),
        Some("abc  def")
    );
    assert_eq!(
        rendered_of(
            "<div id=t>abc <span style='display:inline-block'> def </span> ghi</div>",
            "t"
        )
        .as_deref(),
        Some("abc def ghi")
    );
}

#[test]
fn display_visibility_and_generated_content() {
    assert_eq!(
        rendered_of("<div id=t style='display:none'>abc  def</div>", "t"),
        None
    );
    assert_eq!(
        rendered_of("<div style='display:none'><span id=t>abc</span></div>", "t"),
        None
    );
    assert_eq!(
        rendered_of("<div id=t style='display:contents'>   </div>", "t").as_deref(),
        Some("")
    );
    assert_eq!(
        rendered_of(
            "<div id=t>123<span style='display:contents'>abc</span></div>",
            "t"
        )
        .as_deref(),
        Some("123abc")
    );
    assert_eq!(rendered_of("<br id=t style='display:contents'>", "t"), None);
    assert_eq!(
        rendered_of(
            "<div id=t style='visibility:hidden'>123<span style='visibility:visible'>abc</span></div>",
            "t"
        )
        .as_deref(),
        Some("abc")
    );
    assert_eq!(
        rendered_of(
            "<div id=t style='visibility:hidden'><p><span style='visibility:visible'>abc</span></p><div style='visibility:visible'>def</div></div>",
            "t"
        )
        .as_deref(),
        Some("abc\ndef")
    );
    assert_eq!(
        rendered_of(
            "<div id=t style='display:flex'><span style='visibility:collapse'>1</span><span>2</span></div>",
            "t"
        )
        .as_deref(),
        Some("2")
    );
    assert_eq!(
        rendered_of(
            "<div id=t style='display:grid'><span style='visibility:collapse'>1</span><span>2</span></div>",
            "t"
        )
        .as_deref(),
        Some("2")
    );
    assert_eq!(
        rendered_of(
            "<style>.b::before { content: 'gen'; }</style><div id=t class=b>real</div>",
            "t"
        )
        .as_deref(),
        Some("real")
    );
    assert_eq!(
        rendered_of("<div id=t><ol><li>abc</li></ol></div>", "t").as_deref(),
        Some("abc")
    );
}

#[test]
fn blocks_paragraphs_breaks_floats_and_positioning() {
    assert_eq!(
        rendered_of("<div id=t>123<div>abc</div>def</div>", "t").as_deref(),
        Some("123\nabc\ndef")
    );
    assert_eq!(
        rendered_of("<div id=t>abc<div></div><div></div>def</div>", "t").as_deref(),
        Some("abc\ndef")
    );
    assert_eq!(
        rendered_of("<div id=t><p>abc</p><p>def</p></div>", "t").as_deref(),
        Some("abc\n\ndef")
    );
    assert_eq!(
        rendered_of(
            "<div id=t>123<p style='display:inline-block'>abc</p></div>",
            "t"
        )
        .as_deref(),
        Some("123\n\nabc")
    );
    assert_eq!(
        rendered_of("<div id=t><pre>abc\n\n</pre><p>def</p></div>", "t").as_deref(),
        Some("abc\n\n\n\ndef")
    );
    assert_eq!(
        rendered_of("<div id=t>abc<br></div>", "t").as_deref(),
        Some("abc\n")
    );
    assert_eq!(rendered_of("<br id=t>", "t").as_deref(), Some(""));
    assert_eq!(
        rendered_of("<div id=t>abc<hr><hr>def</div>", "t").as_deref(),
        Some("abc\ndef")
    );
    assert_eq!(
        rendered_of(
            "<div id=t>abc<span style='float:left'>123</span>def</div>",
            "t"
        )
        .as_deref(),
        Some("abc\n123\ndef")
    );
    assert_eq!(
        rendered_of(
            "<div id=t>abc<span style='position:absolute'>123</span>def</div>",
            "t"
        )
        .as_deref(),
        Some("abc\n123\ndef")
    );
    assert_eq!(
        rendered_of(
            "<div id=t style='display:flex'><div style='order:2'>1</div><div style='order:1'>2</div></div>",
            "t"
        )
        .as_deref(),
        Some("1\n2")
    );
    assert_eq!(
        rendered_of(
            "<div id=t>abc<span>123<div>456</div>789</span>def</div>",
            "t"
        )
        .as_deref(),
        Some("abc123\n456\n789def")
    );
}

#[test]
fn tables_captions_and_visibility_collapse() {
    assert_eq!(
        rendered_of("<div id=t><table><tr><td>abc<td><td>def</table></div>", "t").as_deref(),
        Some("abc\t\tdef")
    );
    assert_eq!(
        rendered_of("<div id=t><table><tr><td>abc<td><td></table></div>", "t").as_deref(),
        Some("abc\t\t")
    );
    assert_eq!(
        rendered_of(
            "<table id=t><tfoot><tr><td>footer</tfoot><thead><tr><td style='visibility:collapse'>thead</thead><tbody><tr><td>tbody</tbody></table>",
            "t"
        )
        .as_deref(),
        Some("footer\n\ntbody")
    );
    assert_eq!(
        rendered_of(
            "<table><tr style='visibility:collapse'><td id=t style='visibility:visible'>abc</td></tr></table>",
            "t"
        )
        .as_deref(),
        Some("abc")
    );
    assert_eq!(
        rendered_of(
            "<table id=t><tbody style='visibility:collapse'><tr><td style='visibility:visible'>abc</td></tr></tbody></table>",
            "t"
        )
        .as_deref(),
        Some("abc")
    );
    assert_eq!(
        rendered_of(
            "<table id=t><tbody style='visibility:collapse'><tr><td>abc</td></tr></tbody></table>",
            "t"
        )
        .as_deref(),
        Some("")
    );
    assert_eq!(
        rendered_of("<table><tr><td id=t>abc</td><td>def</td></tr></table>", "t").as_deref(),
        Some("abc")
    );
    assert_eq!(
        rendered_of(
            "<table><tr id=t><td>abc</td><td>def</td></tr><tr><td>ghi</td></tr></table>",
            "t"
        )
        .as_deref(),
        Some("abc\tdef")
    );
    assert_eq!(
        rendered_of(
            "<div id=t><table><tr><td>abc<caption>def</caption></table></div>",
            "t"
        )
        .as_deref(),
        Some("abc\ndef")
    );
    assert_eq!(
        rendered_of(
            "<div id=t>abc<div style='display:inline-table'><span style='display:table-row'><span style='display:table-cell'>def</span></span><span style='display:table-row'><span style='display:table-cell'>123</span></span></div>ghi</div>",
            "t"
        )
        .as_deref(),
        Some("abcdef\n123ghi")
    );
    assert_eq!(
        rendered_of(
            "<div id=t><div style='display:table'><span style='display:table-cell'>abc</span>\n<span style='display:table-cell'>def</span></div></div>",
            "t"
        )
        .as_deref(),
        Some("abc\tdef")
    );
}

#[test]
fn select_replaced_svg_and_shadow_dom() {
    assert_eq!(
        rendered_of(
            "<select id=t size='1'><option>abc</option><option>def</option></select>",
            "t"
        )
        .as_deref(),
        Some("abc\ndef")
    );
    assert_eq!(
        rendered_of(
            "<select id=t size='2'><option>abc</option><option>def</option></select>",
            "t"
        )
        .as_deref(),
        Some("abc\ndef")
    );
    assert_eq!(
        rendered_of(
            "<select size='1'><option id=t>  abc   def  </option></select>",
            "t"
        )
        .as_deref(),
        Some("abc def")
    );
    assert_eq!(
        rendered_of("<div id=t>a<select></select>bc</div>", "t").as_deref(),
        Some("abc")
    );
    assert_eq!(
        rendered_of(
            "<div id=t>a<select><optgroup></optgroup></select>bc</div>",
            "t"
        )
        .as_deref(),
        Some("a\nbc")
    );
    assert_eq!(
        rendered_of(
            "<select id=t><option>one</option><div><optgroup label='g'><div><option><span>two</span></option></div></optgroup></div></select>",
            "t"
        )
        .as_deref(),
        Some("one\ntwo")
    );
    // Replaced/embedded elements ignore light-DOM children when rendered;
    // descendants inside them are not rendered (`None` -> textContent fallback).
    assert_eq!(
        rendered_of("<textarea id=t>abc</textarea>", "t").as_deref(),
        Some("")
    );
    assert_eq!(
        rendered_of("<canvas id=t>abc</canvas>", "t").as_deref(),
        Some("")
    );
    assert_eq!(
        rendered_of("<canvas><div id=t>abc</div></canvas>", "t"),
        None
    );
    assert_eq!(
        rendered_of("<audio id=t controls>abc</audio>", "t").as_deref(),
        Some("")
    );
    // Without controls it has no box, whatever the page says.
    assert_eq!(
        rendered_of("<audio id=t style='display:block'>abc</audio>", "t"),
        None
    );
    assert_eq!(
        rendered_of(
            "<audio style='display:block'><source id=t style='display:block'></audio>",
            "t"
        ),
        None
    );
    assert_eq!(
        rendered_of("<div id=t>abc <img style='display:block'> def</div>", "t").as_deref(),
        Some("abc\ndef")
    );
    // SVG `<text>` vs `<defs>` and `<stop>`, plus HTML child of `<svg>`.
    assert_eq!(
        rendered_of("<div id=t><svg><text>abc</text></svg></div>", "t").as_deref(),
        Some("abc")
    );
    assert_eq!(
        rendered_of(
            "<div id=t><svg><defs><text>abc</text></defs></svg></div>",
            "t"
        )
        .as_deref(),
        Some("")
    );
    assert_eq!(
        rendered_of("<div id=t><svg><stop>abc</stop></svg></div>", "t").as_deref(),
        Some("")
    );
    // HTML child dynamically appended inside `<svg>` (not broken out by the
    // HTML parser) is not rendered -> `None`.
    let svg_child_page = Page::build_with("<svg id=s></svg>", |cx, doc| {
        let svg = find_by_id(cx, doc, "s").unwrap();
        let div = cx.create_element(doc, QualName::html("div"));
        cx.set_attribute(div, "id", "t");
        let txt = cx.create_text(doc, "abc");
        cx.append_child(div, txt).unwrap();
        cx.append_child(svg, div).unwrap();
    });
    let svg_child_text = svg_child_page.dom.read(|cx| {
        let doc = svg_child_page.document.get(cx.gc);
        let t = find_by_id(cx, doc, "t").unwrap();
        svg_child_page
            .tree
            .rendered_text(cx, &svg_child_page.token, t)
    });
    assert_eq!(svg_child_text, None);
    drop(svg_child_page);
    // Shadow DOM host ignores shadow root text; unslotted light-DOM child returns None.
    let shadow_page = Page::build_with(
        "<div id=host><span id=unslotted>  a  b  </span></div>",
        |cx, doc| {
            let host = find_by_id(cx, doc, "host").unwrap();
            let root = cx.attach_shadow(
                host,
                ShadowRootInit {
                    mode: ShadowRootMode::Open,
                    delegates_focus: false,
                    slot_assignment: dom::SlotAssignmentMode::Named,
                    clonable: false,
                    serializable: false,
                },
            );
            let text = cx.create_text(doc, "shadow-only");
            cx.append_child(root, text).unwrap();
        },
    );
    let (host_text, unslotted_text) = shadow_page.dom.read(|cx| {
        let doc = shadow_page.document.get(cx.gc);
        let host = find_by_id(cx, doc, "host").unwrap();
        let unslotted = find_by_id(cx, doc, "unslotted").unwrap();
        (
            shadow_page.tree.rendered_text(cx, &shadow_page.token, host),
            shadow_page
                .tree
                .rendered_text(cx, &shadow_page.token, unslotted),
        )
    });
    assert_eq!(host_text.as_deref(), Some(""));
    assert_eq!(unslotted_text, None);
}

#[test]
fn select_option_with_block_child_and_dynamic_update() {
    let mut page =
        Page::new("<select id=sel><option id=opt>123</option></select><div id=dyn>abc</div>");
    page.change(|cx, doc| {
        let opt = find_by_id(cx, doc, "opt").unwrap();
        let div = cx.create_element(doc, QualName::html("div"));
        let txt = cx.create_text(doc, "abc");
        cx.append_child(div, txt).unwrap();
        cx.append_child(opt, div).unwrap();

        let dyn_div = find_by_id(cx, doc, "dyn").unwrap();
        cx.set_attribute(dyn_div, "style", "text-transform: uppercase");
    });
    let (sel_text, dyn_text) = page.dom.read(|cx| {
        let doc = page.document.get(cx.gc);
        let sel = find_by_id(cx, doc, "sel").unwrap();
        let dyn_div = find_by_id(cx, doc, "dyn").unwrap();
        (
            page.tree.rendered_text(cx, &page.token, sel),
            page.tree.rendered_text(cx, &page.token, dyn_div),
        )
    });
    assert_eq!(sel_text.as_deref(), Some("123\nabc"));
    assert_eq!(dyn_text.as_deref(), Some("ABC"));
}

#[test]
fn rendered_text_in_range_respects_bounds_user_select_none_visibility_and_blocks() {
    let page = Page::new(
        "<div id=root>\
           <p id=p1>hello world</p>\
           <div id=us style='user-select:none'>nope<span id=ok style='user-select:text'>YES</span>nope2</div>\
           <div id=hid style='display:none'>gone</div>\
           <div id=vis style='visibility:hidden'>invis</div>\
           <div id=ed contenteditable style='user-select:none'>edit-me</div>\
           <p id=p2>line1<br>line2</p>\
           <table><tr><td id=c1>A</td><td id=c2>B</td></tr><tr><td id=c3>C</td></tr></table>\
         </div>",
    );
    page.dom.read(|cx| {
        let doc = page.document.get(cx.gc);
        let root = find_by_id(cx, doc, "root").unwrap();
        let p1 = find_by_id(cx, doc, "p1").unwrap();
        let p1_text = cx.first_child(p1).unwrap();
        let p2 = find_by_id(cx, doc, "p2").unwrap();
        let p2_last = cx.last_child(p2).unwrap();
        let hid = find_by_id(cx, doc, "hid").unwrap();
        let hid_text = cx.first_child(hid).unwrap();

        // Single-text fast path substring.
        let sub =
            page.tree
                .rendered_text_in_range(cx, &page.token, (p1_text, 2), (p1_text, 8), true);
        assert_eq!(sub, "llo wo");

        // Entire `display: none` range returns empty string.
        let hidden =
            page.tree
                .rendered_text_in_range(cx, &page.token, (hid_text, 0), (hid_text, 4), true);
        assert_eq!(hidden, "");

        // Multi-node range: excludes `user-select: none`, includes nested `user-select: text`
        // and editable `user-select: none`, omits `display: none` & `visibility: hidden`,
        // preserves `<p>`, `<br>`, and table separators.
        let whole =
            page.tree
                .rendered_text_in_range(cx, &page.token, (p1_text, 6), (p2_last, 5), true);
        assert_eq!(whole, "world\n\nYES\nedit-me\n\nline1\nline2");

        // Including table cells at end of root.
        let full_root =
            page.tree
                .rendered_text_in_range(cx, &page.token, (root, 0), (root, 7), true);
        assert_eq!(
            full_root,
            "hello world\n\nYES\nedit-me\n\nline1\nline2\n\nA\tB\nC"
        );
    });
}

#[test]
fn rendered_text_in_range_across_shadow_dom_and_slots() {
    let page = Page::build_with(
        "<div id=root>\
           <p id=lead>Lead</p>\
           <div id=host1>Slotted</div>\
           <div id=mid>Mid</div>\
           <div id=host2></div>\
           <div id=tail>Tail</div>\
           <table><tr id=row><td id=c1>X</td><td id=c2>Y</td></tr></table>\
         </div>",
        |cx, doc| {
            let host1 = find_by_id(cx, doc, "host1").unwrap();
            let root1 = cx.attach_shadow(
                host1,
                ShadowRootInit {
                    mode: ShadowRootMode::Open,
                    delegates_focus: false,
                    slot_assignment: dom::SlotAssignmentMode::Named,
                    clonable: false,
                    serializable: false,
                },
            );
            let t_before = cx.create_text(doc, "First ");
            let slot = cx.create_element(doc, QualName::html("slot"));
            let t_after = cx.create_text(doc, " Third");
            let hidden = cx.create_element(doc, QualName::html("span"));
            cx.set_attribute(hidden, "style", "user-select:none");
            let hidden_t = cx.create_text(doc, " SKIP");
            cx.append_child(hidden, hidden_t).unwrap();
            cx.append_child(root1, t_before).unwrap();
            cx.append_child(root1, slot).unwrap();
            cx.append_child(root1, t_after).unwrap();
            cx.append_child(root1, hidden).unwrap();

            let host2 = find_by_id(cx, doc, "host2").unwrap();
            let root2 = cx.attach_shadow(
                host2,
                ShadowRootInit {
                    mode: ShadowRootMode::Closed,
                    delegates_focus: false,
                    slot_assignment: dom::SlotAssignmentMode::Named,
                    clonable: false,
                    serializable: false,
                },
            );
            let closed_text = cx.create_text(doc, "ClosedShadow");
            cx.append_child(root2, closed_text).unwrap();
        },
    );

    page.dom.read(|cx| {
        let doc = page.document.get(cx.gc);
        let lead_text = cx
            .first_child(find_by_id(cx, doc, "lead").unwrap())
            .unwrap();
        let host1 = find_by_id(cx, doc, "host1").unwrap();
        let slotted_text = cx.first_child(host1).unwrap();
        let root1 = cx.shadow_root(host1).unwrap();
        let third_text = cx
            .next_sibling(cx.next_sibling(cx.first_child(root1).unwrap()).unwrap())
            .unwrap();
        let host2 = find_by_id(cx, doc, "host2").unwrap();
        let root2 = cx.shadow_root(host2).unwrap();
        let closed_text = cx.first_child(root2).unwrap();
        let row = find_by_id(cx, doc, "row").unwrap();

        // Cross-shadow from light DOM through open shadow (skipping `user-select: none`)
        // into closed shadow.
        let cross = page.tree.rendered_text_in_range(
            cx,
            &page.token,
            (lead_text, 2),
            (closed_text, 6),
            true,
        );
        assert_eq!(cross, "ad\n\nFirst Slotted Third\nMid\nClosed");

        // `<slot>` visual reordering: `third_text` precedes `slotted_text` in
        // shadow-including order, yet `rendered_text_in_range` swaps to flat-tree order.
        let slot_reordered = page.tree.rendered_text_in_range(
            cx,
            &page.token,
            (third_text, 4),
            (slotted_text, 4),
            true,
        );
        assert_eq!(slot_reordered, "ted Thi");

        // Container end at `(root2, 1)` stops at end of `host2` without bleeding into `Tail`.
        let to_root_end =
            page.tree
                .rendered_text_in_range(cx, &page.token, (lead_text, 0), (root2, 1), true);
        assert_eq!(
            to_root_end,
            "Lead\n\nFirst Slotted Third\nMid\nClosedShadow"
        );

        // Selecting a single table cell `(row, 0)..(row, 1)` omits trailing tab.
        let single_cell =
            page.tree
                .rendered_text_in_range(cx, &page.token, (row, 0), (row, 1), true);
        assert_eq!(single_cell, "X");
    });
}

/// What is in contents that are skipped has no rendered text, nor has the
/// element that skips them, which makes no line of its own either (Blink's);
/// in a slot of a shadow tree too, for its host's children. An inline box
/// skips nothing.
#[test]
fn skipped_contents_have_no_text() {
    const SKIPS: &str = "style='content-visibility: hidden'";
    let html = format!(
        "<div id=t>a<div id=s {SKIPS}>b<p id=in>c</p></div>d<span {SKIPS}>e</span></div>\
         <div id=v>a<svg {SKIPS}><text>b</text></svg>c</div>"
    );
    for (id, text) in [("t", "ade"), ("s", ""), ("in", ""), ("v", "ac")] {
        assert_eq!(rendered_of(&html, id).as_deref(), Some(text), "{id}");
    }
    for (open, text) in [("", "abc"), ("open", "abc\n123\n4")] {
        let html = format!("<div id=t><details {open}><summary>abc</summary>123<p>4</p></details>");
        let text = text.replace("123\n4", "123\n\n4");
        assert_eq!(rendered_of(&html, "t").as_deref(), Some(&*text), "{open}");
        let details = html.replace("<div id=t><details", "<div><details id=t");
        assert_eq!(rendered_of(&details, "t").as_deref(), Some(&*text));
    }

    let page = Page::new(&format!(
        "<p id=a>one</p><div {SKIPS}><p id=b>two</p></div><p {SKIPS}>x</p>\
         <svg {SKIPS}><text>y</text></svg><p id=c>three</p>"
    ));
    page.dom.read(|cx| {
        let document = page.document.get(cx.gc);
        let [a, b, c] = ["a", "b", "c"].map(|id| {
            cx.first_child(find_by_id(cx, document, id).unwrap())
                .unwrap()
        });
        for (start, end, text) in [
            ((a, 1), (c, 2), "ne\n\nth"),
            ((b, 0), (b, 3), ""),
            ((b, 1), (c, 5), "three"),
        ] {
            let got = page
                .tree
                .rendered_text_in_range(cx, &page.token, start, end, true);
            assert_eq!(got, text);
        }
    });
}
