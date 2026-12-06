//! Which selectors an element is matched against: only those in the
//! buckets of its id, classes and name (and the rest's), which must give
//! every element the style matching every selector gives; and few of them.

use computed_style::{ComputedStyle, LengthPercentage, Size};
use style::SelectorQuery;

use crate::Page;

/// Every element's `id` and computed style in tree order, and how many
/// selectors were matched in full, with `adopted` as the document's
/// adopted sheets; matching every selector if `linear`.
fn run(html: &str, adopted: &[&str], linear: bool) -> (Vec<Styled>, usize) {
    let mut page = Page::parsed(html);
    page.engine.set_linear_matching_for_testing(linear);
    page.with_document(|cx, document| {
        for (at, css) in adopted.iter().enumerate() {
            let sheet = cx.create_style_sheet(document, crate::sheet(css), "", false);
            cx.set_adopted_style_sheet(document, at, sheet);
        }
    });
    page.recalc();
    let Page {
        dom,
        document,
        token,
        engine,
        ..
    } = &page;
    let styles = dom.read(|cx| {
        let mut out = Vec::new();
        crate::each_element(cx, document.get(cx.gc), &mut |element| {
            out.push((
                crate::id_of(cx, element),
                cx.computed_style(element, token)
                    .map(|style| (**style).clone()),
            ));
        });
        out
    });
    if !linear {
        assert_eq!(engine.fallback_selectors_for_testing(), 0);
    }
    (styles, engine.matched_selectors_for_testing())
}

type Styled = (Option<String>, Option<ComputedStyle>);

/// The buckets give each element the style every selector gives.
fn same_as_linear(html: &str, adopted: &[&str]) -> Vec<Styled> {
    let (buckets, matched) = run(html, adopted, false);
    let (linear, matched_linearly) = run(html, adopted, true);
    // Linearly is every selector against every element.
    assert!(
        matched_linearly > matched * 2,
        "{matched_linearly} against {matched}"
    );
    assert_eq!(buckets.len(), linear.len());
    for (index, (buckets, linear)) in buckets.iter().zip(&linear).enumerate() {
        assert_eq!(buckets, linear, "element {index}");
    }
    buckets
}

/// The style of the element with `id`.
fn style<'a>(styles: &'a [Styled], id: &str) -> &'a ComputedStyle {
    styles
        .iter()
        .find(|(of, _)| of.as_deref() == Some(id))
        .and_then(|(_, style)| style.as_ref())
        .unwrap_or_else(|| panic!("#{id}'s style"))
}

fn px(v: f32) -> Size {
    Size::LengthPercentage(LengthPercentage::Px(v))
}

const SHEETS: &str = "<style>
  #a { width: 1px } .b { height: 2px } div { margin-left: 3px } * { padding-top: 1px }
  [data-x] { width: 4px } [data-x=y] { width: 5px }
  .c.d { width: 6px } .d { min-width: 7px !important }
  span:is(.e, .f) { width: 8px } :where(.g) { width: 9px } p:not(.h) { width: 10px }
  .i:has(> .j) { width: 11px } .k > .l { width: 12px } .k .m { width: 13px }
  .n + .o { width: 14px } .n ~ .p { height: 15px }
  .Upper { width: 16px } #Mixed { height: 17px } DIV.v { min-height: 1px }
  SECTION { min-height: 2px }
  .w, #w { height: 50px } div.w { height: 51px }
  section, .q, #r { width: 18px } .q, .s { height: 19px }
  li:first-child { width: 20px } li:nth-child(2n) { height: 21px }
  input:checked { width: 22px } a:link { width: 23px } a { height: 1px }
  svg clipPath { width: 24px } svg clippath { height: 25px } svg rect.t { width: 26px }
</style>
<style>.b { height: 30px } .c { width: 31px } * { padding-bottom: 2px }</style>";

const BODY: &str = "
  <div id=a class='b c d v'></div>
  <div data-x=y class=Upper></div><div class=upper id=mixed></div><div id=Mixed></div>
  <span class=e></span><span class='f g'></span><p></p><p class=h></p>
  <div class=i><span class=j></span></div>
  <div class=k><div class=l></div><div><div class=m></div></div></div>
  <div class=n></div><div class=o></div><div class=p></div><div id=w class=w></div>
  <section></section><div class='q s'></div><div id=r></div>
  <ul><li></li><li></li><li class=t></li></ul>
  <input type=checkbox checked><a href=u></a><a></a>
  <svg><clipPath></clipPath><rect class=t></rect></svg>";

/// In a standards mode document, a quirks mode one, and with adopted
/// sheets after the document's own.
#[test]
fn the_buckets_give_the_same_styles() {
    let styles = same_as_linear(&format!("<!DOCTYPE html>{SHEETS}{BODY}"), &[]);
    // Not just the same, but styled, the same in both: `#a`'s width is
    // from the document's first sheet, its height from the second (later
    // wins); a rule counts with its most specific matching selector
    // (`#w`, not `.w`, against `div.w`).
    assert_eq!(style(&styles, "a").box_data.width, px(1.0));
    assert_eq!(style(&styles, "a").box_data.height, px(30.0));
    assert_eq!(style(&styles, "w").box_data.height, px(50.0));
    same_as_linear(&format!("{SHEETS}{BODY}"), &[]);
    let styles = same_as_linear(
        &format!("<!DOCTYPE html>{SHEETS}{BODY}"),
        &[
            ".b { height: 40px } #r { width: 41px }",
            "div { width: 42px }",
        ],
    );
    // The adopted sheets come after the document's.
    assert_eq!(style(&styles, "a").box_data.height, px(40.0));
    assert_eq!(style(&styles, "r").box_data.width, px(41.0));
}

const ANCESTOR_SHEET: &str = "<style>
  .a p { width: 1px } .a .b p { height: 2px } section p { min-width: 3px }
  #x .y { width: 4px } .c > .d .e { height: 5px } :is(.f) p { min-height: 6px }
  .Upper p { height: 7px } svg g rect { width: 8px } svg clipPath rect { height: 9px }
  div.g p.h { width: 10px } .gone p { width: 11px } .k .k .k { height: 12px }
</style>";

/// Elements whose ancestors come and go between them: after a subtree,
/// what was pushed for it is popped (`.gone` doesn't count for later
/// elements), and what a later element's parent chain has is pushed.
const ANCESTOR_BODY: &str = "
  <div class=gone><div class=a><div class=b><p id=p1></p></div></div></div>
  <div class=a><p id=p2></p><span><p id=p3></p></span></div><p id=p4></p>
  <section><div><p id=p5></p></div></section>
  <div id=x><div><span class=y id=y></span></div></div><span class=y id=y2></span>
  <div class=c><div class=d><div><span class=e id=e></span></div></div></div>
  <div class=f><p id=p6></p></div><div class=upper><p id=p7></p></div>
  <svg><g><rect id=r1></rect></g><clipPath><rect id=r2></rect></clipPath></svg>
  <div class=g><p class=h id=h></p></div>
  <div class=k><div class=k><div class=k id=k></div></div></div>";

/// The ancestor bloom filter passes over only what wouldn't match: every
/// element gets the style matching every selector gives, in a standards
/// mode document and a quirks mode one (where `.Upper` matches `upper`);
/// and it passes over some.
#[test]
fn the_bloom_filter_gives_the_same_styles() {
    let styles = same_as_linear(
        &format!("<!DOCTYPE html>{ANCESTOR_SHEET}{ANCESTOR_BODY}"),
        &[],
    );
    assert_eq!(style(&styles, "p1").box_data.height, px(2.0));
    assert_eq!(style(&styles, "p3").box_data.width, px(1.0));
    assert_eq!(style(&styles, "p4").box_data.width, Size::Auto);
    assert_eq!(style(&styles, "y").box_data.width, px(4.0));
    assert_eq!(style(&styles, "y2").box_data.width, Size::Auto);
    assert_eq!(style(&styles, "e").box_data.height, px(5.0));
    assert_eq!(style(&styles, "r1").box_data.width, px(8.0));
    assert_eq!(style(&styles, "r2").box_data.height, px(9.0));
    assert_eq!(style(&styles, "h").box_data.width, px(10.0));
    assert_eq!(style(&styles, "k").box_data.height, px(12.0));
    let quirks = same_as_linear(&format!("{ANCESTOR_SHEET}{ANCESTOR_BODY}"), &[]);
    assert_eq!(style(&quirks, "p7").box_data.height, px(7.0));
    // `.zz p` against `p`s with no `.zz` above them.
    assert_eq!(extra_matched(".zz p { width: 1px }", "<p></p><p></p>"), 0);
}

/// `:has()`'s filter of an element's subtree (made the second time one
/// of its `:has()`s is matched) has its descendants' names: a later
/// `:has()` that should match isn't rejected by it.
#[test]
fn has_s_filter_has_the_subtree_s_names() {
    let (styles, _) = run(
        "<!DOCTYPE html><style>.box:has(.a) { width: 1px } .box:has(.b) { height: 2px }
           .box:has(#c) { width: 3px } .box:has(em) { min-height: 4px }</style>
         <div class=box id=box><span><i class=b id=c></i></span></div>",
        &[],
        false,
    );
    assert_eq!(style(&styles, "box").box_data.width, px(3.0));
    assert_eq!(style(&styles, "box").box_data.height, px(2.0));
}

/// How many selectors a document with `rules` matches in full, beyond one
/// without them.
fn extra_matched(rules: &str, body: &str) -> usize {
    let (_, with) = run(
        &format!("<!DOCTYPE html><style>{rules}</style>{body}"),
        &[],
        false,
    );
    let (_, without) = run(&format!("<!DOCTYPE html><style></style>{body}"), &[], false);
    with - without
}

/// Of a thousand rules, an element is matched against those in its own
/// buckets only, and single-key `covered` rules skip full matching altogether.
#[test]
fn few_selectors_are_matched() {
    let thousand = |rule: &dyn Fn(usize) -> String| (0..1000).map(rule).collect::<String>();
    let body = "<div id=i7 class='c7 x'></div>";
    // Single-key rules are `covered`: 0 full `matches_selector` calls while
    // still applying their declarations.
    assert_eq!(
        extra_matched(&thousand(&|n| format!(".c{n} {{ width: 1px }}")), body),
        0
    );
    assert_eq!(
        extra_matched(&thousand(&|n| format!("#i{n} {{ width: 1px }}")), body),
        0
    );
    assert_eq!(
        extra_matched(
            &thousand(&|n| format!("t{n} {{ width: 1px }}")),
            "<t7></t7><div></div>"
        ),
        0
    );
    assert_eq!(
        extra_matched("* { padding-top: 1px }", "<div></div><p></p>"),
        0
    );
    // Non-covered, non-easy rules still narrow to 1 candidate out of 1,000 via
    // buckets (here `:not(.z)` forces full matching without attribute bloom rejection).
    assert_eq!(
        extra_matched(
            &thousand(&|n| format!(".c{n}:not(.z) {{ width: 1px }}")),
            body
        ),
        1
    );
    assert_eq!(
        extra_matched(
            &thousand(&|n| format!("#i{n}:not(.z) {{ width: 1px }}")),
            body
        ),
        1
    );
    assert_eq!(
        extra_matched(
            &thousand(&|n| format!("t{n}:not(.z) {{ width: 1px }}")),
            "<t7></t7><div></div>"
        ),
        1
    );
    // Attribute `subject_bloom` rejects absent `[data-a]` before `matches_selector`.
    assert_eq!(
        extra_matched(
            &thousand(&|n| format!(".c{n}[data-a] {{ width: 1px }}")),
            body
        ),
        0
    );
    // `StyleBloom` passes over `.x .cN` when no ancestor has class `x` (0
    // matched) and narrows to 1 bytecode evaluation when `<section class=x>` is
    // present (with 0 `selectors::matching` fallbacks).
    assert_eq!(
        extra_matched(&thousand(&|n| format!(".x .c{n} {{ width: 1px }}")), body),
        0
    );
    assert_eq!(
        extra_matched(
            &thousand(&|n| format!(".x .c{n} {{ width: 1px }}")),
            "<section class=x><div class=c7></div></section>"
        ),
        1
    );
    assert_eq!(
        extra_matched(
            &thousand(&|n| format!(".x .c{n}:not(.z) {{ width: 1px }}")),
            body
        ),
        0
    );
    assert_eq!(
        extra_matched(
            &thousand(&|n| format!(".x .c{n}:not(.z) {{ width: 1px }}")),
            "<section class=x><div class=c7></div></section>"
        ),
        1
    );
    // Nor once what had it is behind: it was popped.
    assert_eq!(
        extra_matched(
            &thousand(&|n| format!(".x .c{n}:not(.z) {{ width: 1px }}")),
            "<section class=x><i></i></section><div class=c7></div>"
        ),
        0
    );
    // A class's case doesn't matter to the buckets; classes that differ
    // only in case look in the bucket once, and `eval_covered` resolves
    // single-class `.C7` directly from `keys.classes` in either order (0 full
    // selector evaluations).
    assert_eq!(
        extra_matched(
            &thousand(&|n| format!(".C{n} {{ width: 1px }}")),
            "<div class='c7 C7'></div>"
        ),
        0
    );
    assert_eq!(
        extra_matched(
            &thousand(&|n| format!(".C{n} {{ width: 1px }}")),
            "<div class='C7 c7'></div>"
        ),
        0
    );
    // A selector two classes share a lowercase bucket for is matched once,
    // whatever came between.
    assert_eq!(
        extra_matched(
            &format!(
                "{} .y:not(.z) {{ width: 1px }}",
                thousand(&|n| format!(".c{n}:not(.z) {{ width: 1px }}"))
            ),
            "<div class='c7 y C7'></div>"
        ),
        2
    );
    // `[data-a]` without `data-a` on any element is rejected by attribute
    // `subject_bloom` (0 full matches), while `:not(.z)` in `other` matches
    // every element (`html`, `head`, `style`, `body` and these two).
    assert_eq!(
        extra_matched("[data-a] { width: 1px }", "<div></div><p></p>"),
        0
    );
    assert_eq!(
        extra_matched(":not(.z) { width: 1px }", "<div></div><p></p>"),
        6
    );
}

/// A rule for a pseudo-element is in its element's bucket (`.a::before`
/// in `a`'s, as Blink's `FindBestRuleSetAndAdd`), matched only against the
/// elements that may have it, and gives them a pseudo-element style; the
/// element's own style doesn't take its declarations. A selector query
/// with a pseudo-element matches no element (not a `SyntaxError`).
#[test]
fn pseudo_element_rules_are_in_their_elements_buckets() {
    let body = "<div id=one class=a></div><div id=two></div><div id=three></div><p id=four></p>";
    let html = format!(
        "<style>.a::before {{ content: 'x'; color: red }} p::after {{ color: blue }}</style>{body}"
    );
    // The UA's rules are matched either way, `<style>` too; `.z` is in a
    // bucket no element looks in.
    let (_, without) = run(
        &format!("<style>.z {{ color: red }}</style>{body}"),
        &[],
        false,
    );
    // Non-covered, non-easy pseudo rules narrow to 2 elements (`#one` and `#four`),
    // while absent `[data-x]` is rejected by attribute `subject_bloom`.
    assert_eq!(
        extra_matched(
            ".a[data-x]::before { content: 'x' } p[data-x]::after { content: 'y' }",
            body
        ),
        0
    );
    assert_eq!(
        extra_matched(
            ".a:not(.z)::before { content: 'x' } p:not(.z)::after { content: 'y' }",
            body
        ),
        2
    );
    let mut page = Page::new(&html);
    // Both `.a::before` and `p::after` are single-key `covered` rules: 0 full
    // selector matches.
    assert_eq!(page.engine.matched_selectors_for_testing() - without, 0);
    let found: Vec<(&str, bool, bool)> = ["one", "two", "three", "four"]
        .into_iter()
        .map(|id| {
            let pseudo = page.pseudo(id);
            let has = |pseudo_id| {
                pseudo
                    .as_ref()
                    .is_some_and(|styles| styles.get(pseudo_id).is_some())
            };
            (
                id,
                has(computed_style::PseudoId::Before),
                has(computed_style::PseudoId::After),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            ("one", true, false),
            ("two", false, false),
            ("three", false, false),
            ("four", false, true),
        ]
    );
    // The pseudo-element's `color`, not its element's.
    assert_ne!(
        page.style("one").color,
        page.pseudo("one").unwrap().before.unwrap().color
    );
    let query = SelectorQuery::parse("p::after").expect("a valid selector");
    assert!(!page.with("four", |cx, four| query.matches(cx, four)));
    assert!(SelectorQuery::parse("div:before").is_some());
}

/// A list item's `::marker` has a style, with the user-agent's `white-space:
/// pre`, whether a rule of the page matches it or not; any other element's
/// has none. Only the properties that apply to a marker cascade: its
/// `display` is its position's (an outside one's `inline-block`, an inside
/// one's `inline`), it has no `text-indent`, and the list properties are
/// its list item's, which it inherits.
#[test]
fn a_list_items_marker_has_a_style() {
    let html = "<style>::marker { color: red; display: block; font-size: 20px;
          list-style-type: decimal; text-shadow: 1px 1px; text-decoration: underline }
          #b::marker { content: 'x' attr(data-x) }</style>
        <ul style='text-indent: 5px'><li id=a><li id=b data-x=y style='list-style-position: inside'></ul>
        <div id=div></div>";
    let mut page = Page::new(html);
    let mut marker = |id: &str| page.pseudo(id).and_then(|styles| styles.marker);
    let a = marker("a").expect("a list item's marker");
    assert_eq!(a.color, gfx::Color::rgb(255, 0, 0));
    assert_eq!(a.font.size, 20.0);
    // Outside: laid out as an inline-block, whatever its `display`.
    assert_eq!(a.display, computed_style::Display::InlineBlock);
    assert_eq!(
        a.rare_inherited.list_style_type,
        computed_style::ListStyleType::Disc
    );
    assert_eq!(
        a.white_space_collapse,
        computed_style::WhiteSpaceCollapse::Preserve
    );
    assert_eq!(a.rare.content, computed_style::Content::Normal);
    // `text-shadow` applies, a decoration doesn't (Blink's).
    assert_eq!(a.rare_inherited.text_shadow.len(), 1);
    assert!(a.rare_inherited.applied_text_decorations.is_empty());
    let b = marker("b").unwrap();
    // Inside: an inline box; never its list item's indent.
    assert_eq!(b.display, computed_style::Display::Inline);
    assert_eq!(
        b.rare_inherited.text_indent,
        computed_style::LengthPercentage::Px(0.0)
    );
    assert_eq!(
        b.rare.content,
        computed_style::Content::Items(
            [
                computed_style::ContentItem::String("x".into()),
                computed_style::ContentItem::Attr {
                    name: "data-x".into(),
                    value: "y".into()
                }
            ]
            .into()
        )
    );
    assert!(marker("div").is_none());
    let query = SelectorQuery::parse("li::marker").expect("a valid selector");
    assert!(SelectorQuery::parse("li:marker").is_none());
    assert!(!page.with("a", |cx, li| query.matches(cx, li)));
}

#[test]
fn subject_bloom_rejects_mismatched_tag_class_and_id_without_full_match() {
    let body = "<div id=mine class='c7 x'></div>";
    // Mismatched tag (`span.c7`), second class (`.c7.missing`), and id
    // (`#other.c7`) are rejected by `subject_bloom` before `matches_selector`.
    assert_eq!(extra_matched("span.c7 { width: 1px }", body), 0);
    assert_eq!(extra_matched(".c7.missing { width: 1px }", body), 0);
    assert_eq!(extra_matched("#other.c7 { width: 1px }", body), 0);
    assert_eq!(extra_matched("span#mine { width: 1px }", body), 0);

    // Matching multi-feature compounds still pass `subject_bloom` and apply.
    let styles = same_as_linear(
        "<!DOCTYPE html><style>
            div.c7 { width: 11px }
            .c7.x { height: 12px }
            #mine.c7 { min-width: 13px }
            span.c7 { width: 99px }
            .c7.missing { height: 99px }
            #other.c7 { min-width: 99px }
        </style><div id=mine class='c7 x'></div>",
        &[],
    );
    let s = style(&styles, "mine");
    assert_eq!(s.box_data.width, px(11.0));
    assert_eq!(s.box_data.height, px(12.0));
    assert_eq!(
        s.box_data.min_width,
        computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(13.0))
    );
}

#[test]
fn covered_shortcut_respects_case_namespace_and_quirks() {
    // HTML element with uppercase local name created via `createElementNS`
    // must NOT match `DIV` (HTML elements in HTML documents match `lower_name`),
    // while SVG `<div xmlns="...svg">` must NOT match UA `div { display: block }`.
    let mut page = Page::parsed(
        "<!DOCTYPE html><style>
            DIV { width: 10px }
            clipPath { height: 20px }
            .Mixed { margin-left: 30px }
            #CaseId { margin-right: 40px }
        </style><div id=html-div class='mixed Mixed'></div><div id=lower-only class='mixed'></div>",
    );
    page.with_document(|cx, doc| {
        let html_div = crate::find(cx, doc, "html-div").expect("no #html-div");
        let body = cx.parent(html_div).expect("body");
        let upper_html_div = cx.create_element(
            doc,
            dom::QualName {
                namespace: Some("http://www.w3.org/1999/xhtml"),
                prefix: None,
                local: "DIV",
            },
        );
        cx.set_attribute(upper_html_div, "id", "upper-html-div");
        cx.append_child(body, upper_html_div).unwrap();

        let svg_div = cx.create_element(
            doc,
            dom::QualName {
                namespace: Some("http://www.w3.org/2000/svg"),
                prefix: None,
                local: "div",
            },
        );
        cx.set_attribute(svg_div, "id", "svg-div");
        cx.append_child(body, svg_div).unwrap();

        let svg_clip = cx.create_element(
            doc,
            dom::QualName {
                namespace: Some("http://www.w3.org/2000/svg"),
                prefix: None,
                local: "clipPath",
            },
        );
        cx.set_attribute(svg_clip, "id", "svg-clip");
        cx.append_child(body, svg_clip).unwrap();

        let svg_clip_lower = cx.create_element(
            doc,
            dom::QualName {
                namespace: Some("http://www.w3.org/2000/svg"),
                prefix: None,
                local: "clippath",
            },
        );
        cx.set_attribute(svg_clip_lower, "id", "svg-clip-lower");
        cx.append_child(body, svg_clip_lower).unwrap();
    });
    page.recalc();

    assert_eq!(page.style("html-div").box_data.width, px(10.0));
    assert_eq!(
        page.style("html-div").surround.margin.left,
        computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(30.0))
    );
    assert_eq!(
        page.style("lower-only").surround.margin.left,
        computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(0.0))
    );
    assert_eq!(page.style("upper-html-div").box_data.width, Size::Auto);
    assert_eq!(
        page.style("html-div").display,
        computed_style::Display::Block
    );
    // UA's `div { display: block }` has HTML default namespace, so SVG `div` stays inline.
    assert_eq!(
        page.style("svg-div").display,
        computed_style::Display::Inline
    );
    assert_eq!(page.style("svg-clip").box_data.height, px(20.0));
    assert_eq!(page.style("svg-clip-lower").box_data.height, Size::Auto);
    drop(page);

    // Quirks mode: `.Mixed` and `#CaseId` match case-insensitively and match linear mode.
    // A second element with many classes (saturating `element_bloom`) and a different id
    // must NOT falsely match `#CaseId` via `Covered::Id`.
    let many_classes: String = (0..80)
        .map(|i| format!("k{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let quirks = same_as_linear(
        &format!(
            "<style>.Mixed {{ width: 15px }} #CaseId {{ height: 25px }}</style>
             <div id=caseid class=mixed></div>
             <div id=other class='{many_classes}'></div>"
        ),
        &[],
    );
    assert_eq!(style(&quirks, "caseid").box_data.width, px(15.0));
    assert_eq!(style(&quirks, "caseid").box_data.height, px(25.0));
    assert_eq!(style(&quirks, "other").box_data.height, Size::Auto);
}

#[test]
fn multi_selector_rules_merge_max_specificity_over_threshold() {
    // 25 multi-selector rules (exceeding the 16-entry inline merge threshold)
    // each matched by BOTH a class selector and an id selector on `#target`,
    // plus an interleaved higher-class competing rule that only loses if the
    // multi-selector rule keeps its `#target` specificity rather than `.c0`.
    let mut css = String::new();
    for i in 0..25 {
        css.push_str(&format!(".c{i}, #target {{ padding-left: {i}px }}\n"));
    }
    css.push_str("div.c24.c23 { padding-left: 999px }\n");
    let classes: String = (0..25)
        .map(|i| format!("c{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let html =
        format!("<!DOCTYPE html><style>{css}</style><div id=target class='{classes}'></div>");
    let styles = same_as_linear(&html, &[]);
    // Rule 24's `#target` specificity (0,1,0,0) beats `div.c24.c23` (0,0,2,1).
    assert_eq!(
        style(&styles, "target").surround.padding.left,
        LengthPercentage::Px(24.0)
    );

    // `explain()` must report each multi-selector rule once with both selector indices.
    let mut page = Page::new(&html);
    let Page {
        dom,
        document,
        engine,
        ..
    } = &mut page;
    let explained = dom
        .read(|cx| {
            let el = crate::find(cx, document.get(cx.gc), "target").expect("no #target");
            engine.explain(cx, el)
        })
        .expect("explained");
    let author_rules: Vec<_> = explained
        .rules
        .iter()
        .filter(|r| r.origin == css::stylesheet::Origin::Author)
        .collect();
    // 25 multi-selector rules + 1 competing `div.c24.c23` rule = 26 author rules total.
    assert_eq!(author_rules.len(), 26);
    for rule in author_rules
        .iter()
        .filter(|r| r.rule.selectors.slice().len() == 2)
    {
        assert_eq!(rule.matching_selectors, vec![0, 1]);
    }
}

#[test]
fn attribute_subject_bloom_handles_present_absent_svg_case_and_cssom_style() {
    // Absent attribute rules (exists, value, and wildcard-namespace `AttributeOther`)
    // do 0 full `matches_selector` calls.
    assert_eq!(
        extra_matched(
            "[data-absent] { width: 1px } [data-absent=v] { height: 2px } [*|data-ns] { min-width: 3px }",
            "<div class=a></div><span></span>"
        ),
        0
    );
    // Mixed-case SVG attribute (`viewBox`) and HTML attributes match identically to linear.
    let styles = same_as_linear(
        "<!DOCTYPE html><style>
            [data-k] { width: 11px }
            [data-k=v] { height: 12px }
            [viewBox] { min-width: 13px }
        </style><div id=d data-k=v></div><div id=no></div><svg id=s viewBox='0 0 10 10'></svg>",
        &[],
    );
    assert_eq!(style(&styles, "d").box_data.width, px(11.0));
    assert_eq!(style(&styles, "d").box_data.height, px(12.0));
    assert_eq!(style(&styles, "no").box_data.width, Size::Auto);
    assert_eq!(
        style(&styles, "s").box_data.min_width,
        computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(13.0))
    );

    // CSSOM `set_inline_style` on a zero-attribute element (no `id` so nothing
    // synchronizes attributes before `for_each_attribute_local`) marks
    // `STYLE_ATTRIBUTE_DIRTY`; `[style]` must still NOT be rejected by `subject_bloom`.
    let mut page = Page::new(
        "<!DOCTYPE html><style>[style] { width: 42px }</style><section id=wrap><div></div></section>",
    );
    let initial_width = page.dom.read(|cx| {
        let wrap = crate::find(cx, page.document.get(cx.gc), "wrap").unwrap();
        let div = cx.first_child(wrap).unwrap();
        cx.computed_style(div, &page.token).unwrap().box_data.width
    });
    assert_eq!(initial_width, Size::Auto);
    page.with("wrap", |cx, wrap| {
        let div = cx.first_child(wrap).unwrap();
        let mut block = (*cx.take_inline_style(div)).clone();
        block.set_property("color", "red", "");
        cx.set_inline_style(div, std::sync::Arc::new(block));
    });
    page.recalc();
    let updated_width = page.dom.read(|cx| {
        let wrap = crate::find(cx, page.document.get(cx.gc), "wrap").unwrap();
        let div = cx.first_child(wrap).unwrap();
        cx.computed_style(div, &page.token).unwrap().box_data.width
    });
    assert_eq!(updated_width, px(42.0));
}

#[test]
fn easy_selector_handles_compounds_backtracking_quirks_namespaces_and_shadow_boundaries() {
    let css = "
        div.card { width: 10px }
        .a.b { height: 11px }
        .p > .q > .r { width: 12px }
        .x .y .z { height: 13px }
        .outer > .mid .leaf { width: 14px }
        * > .has-parent { height: 15px }
        #RootId .desc { width: 16px }
        .Mixed .Sub { height: 17px }
        svg clipPath rect.bar { width: 18px }
        .box .item::before { content: 'ok'; color: red }
    ";
    // `.outer > .mid .leaf` tests backtracking: nearest `.mid` is under `.nope`,
    // while an outer `.mid` IS a direct child of `.outer`.
    let body = "
        <div id=c class='card a b'></div>
        <div class=p><div class=q><span id=r class=r></span></div></div>
        <div class=x><div><div class=y><div><span id=z class=z></span></div></div></div></div>
        <div class=outer><div class=mid><div class=nope><div class=mid><span id=bt class=leaf></span></div></div></div></div>
        <div class=nope><div class=mid><span id=no-bt class=leaf></span></div></div>
        <div id=hp class=has-parent></div>
        <div id=RootId><div><span id=desc class=desc></span></div></div>
        <div id=rootid><div><span id=desc-low class=desc></span></div></div>
        <div class=mixed><span id=sub-low class=sub></span></div>
        <div class=Mixed><span id=sub-exact class=Sub></span></div>
        <svg><clipPath><rect id=bar class=bar></rect></clipPath></svg>
        <div class=box><span id=item class=item></span></div>
    ";
    // Standards mode parity with linear matching (and zero `selectors::matching`
    // fallbacks, asserted inside `run`).
    let std_styles = same_as_linear(&format!("<!DOCTYPE html><style>{css}</style>{body}"), &[]);
    assert_eq!(style(&std_styles, "c").box_data.width, px(10.0));
    assert_eq!(style(&std_styles, "c").box_data.height, px(11.0));
    assert_eq!(style(&std_styles, "r").box_data.width, px(12.0));
    assert_eq!(style(&std_styles, "z").box_data.height, px(13.0));
    assert_eq!(style(&std_styles, "bt").box_data.width, px(14.0));
    assert_eq!(style(&std_styles, "no-bt").box_data.width, Size::Auto);
    assert_eq!(style(&std_styles, "hp").box_data.height, px(15.0));
    assert_eq!(style(&std_styles, "desc").box_data.width, px(16.0));
    assert_eq!(style(&std_styles, "desc-low").box_data.width, Size::Auto);
    assert_eq!(style(&std_styles, "sub-low").box_data.height, Size::Auto);
    assert_eq!(style(&std_styles, "sub-exact").box_data.height, px(17.0));
    assert_eq!(style(&std_styles, "bar").box_data.width, px(18.0));

    // Quirks mode parity: `#RootId .desc` and `.Mixed .Sub` match case-insensitively.
    let quirks_styles = same_as_linear(&format!("<style>{css}</style>{body}"), &[]);
    assert_eq!(style(&quirks_styles, "desc-low").box_data.width, px(16.0));
    assert_eq!(style(&quirks_styles, "sub-low").box_data.height, px(17.0));

    // Shadow tree boundary: light-DOM `.outer` above the host must NOT match
    // `.outer .inner` inside the shadow tree, while `.in-shadow > .inner` inside
    // the shadow tree DOES match. Also verify UA `hgroup > p` (`Op::HtmlNamespace`)
    // matches HTML `<hgroup><p>` (zeroing margin) but NOT SVG `<hgroup><p>`.
    let mut page = Page::new(
        "<!DOCTYPE html><div class=outer><div id=host></div></div>\
         <hgroup><p id=html-hg-p></p></hgroup><svg id=svg-root></svg>",
    );
    page.with("svg-root", |cx, svg| {
        let doc = cx.owner_document(svg).unwrap();
        let svg_hg = cx.create_element(
            doc,
            dom::QualName {
                namespace: Some("http://www.w3.org/2000/svg"),
                prefix: None,
                local: "hgroup",
            },
        );
        let svg_p = cx.create_element(
            doc,
            dom::QualName {
                namespace: Some("http://www.w3.org/2000/svg"),
                prefix: None,
                local: "p",
            },
        );
        cx.set_attribute(svg_p, "id", "svg-hg-p");
        cx.append_child(svg_hg, svg_p).unwrap();
        cx.append_child(svg, svg_hg).unwrap();
    });
    page.with("host", |cx, host| {
        crate::attach_shadow(
            cx,
            host,
            "<style>.outer .inner { width: 99px } .in-shadow > .inner { width: 25px }</style>\
             <div class=in-shadow><span id=s1 class=inner></span></div>\
             <span id=s2 class=inner></span>",
        );
    });
    page.recalc();
    assert_eq!(page.style("s1").box_data.width, px(25.0));
    assert_eq!(page.style("s2").box_data.width, Size::Auto);
    assert_eq!(
        page.style("html-hg-p").surround.margin.top,
        computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(0.0))
    );
    assert_eq!(
        page.style("svg-hg-p").display,
        computed_style::Display::Inline
    );
}

#[test]
fn bytecode_attributes_operators_namespaces_and_attr_bucket() {
    let px = |v| Size::LengthPercentage(LengthPercentage::Px(v));
    let css = "
        [data-flag] { width: 10px }
        [data-eq='Foo'] { height: 11px }
        [data-ci='Foo' i] { width: 12px }
        [data-cs='Foo' s] { height: 13px }
        [data-word~='mid'] { width: 14px }
        [data-dash|='en'] { height: 15px }
        [data-pre^='ab'] { width: 16px }
        [data-suf$='yz'] { height: 17px }
        [data-sub*='klm'] { width: 18px }
        [viewBox] { width: 19px }
        [viewBox='0 0 10 10'] { height: 20px }
        [*|viewBox='0 0 20 20'] { height: 21px }
    ";
    let body = "
        <div id=a1 data-flag></div>
        <div id=a2 data-eq='Foo' data-cs='Foo'></div>
        <div id=a3 data-eq='foo' data-cs='foo' data-ci='fOO'></div>
        <div id=a4 data-word='pre mid post' data-dash='en-US'></div>
        <div id=a5 data-word='prefix' data-dash='english'></div>
        <div id=a6 data-pre='abcd' data-suf='wxyz'></div>
        <div id=a7 data-sub='jklmn'></div>
        <svg><rect id=s1 viewBox='0 0 10 10'></rect><rect id=s2 viewBox='0 0 20 20'></rect></svg>
    ";
    let std_styles = same_as_linear(&format!("<!DOCTYPE html><style>{css}</style>{body}"), &[]);
    assert_eq!(style(&std_styles, "a1").box_data.width, px(10.0));
    assert_eq!(style(&std_styles, "a2").box_data.height, px(13.0));
    assert_eq!(style(&std_styles, "a3").box_data.width, px(12.0));
    assert_eq!(style(&std_styles, "a3").box_data.height, Size::Auto);
    assert_eq!(style(&std_styles, "a4").box_data.width, px(14.0));
    assert_eq!(style(&std_styles, "a4").box_data.height, px(15.0));
    assert_eq!(style(&std_styles, "a5").box_data.width, Size::Auto);
    assert_eq!(style(&std_styles, "a5").box_data.height, Size::Auto);
    assert_eq!(style(&std_styles, "a6").box_data.width, px(16.0));
    assert_eq!(style(&std_styles, "a6").box_data.height, px(17.0));
    assert_eq!(style(&std_styles, "a7").box_data.width, px(18.0));
    assert_eq!(style(&std_styles, "s1").box_data.width, px(19.0));
    assert_eq!(style(&std_styles, "s1").box_data.height, px(20.0));
    assert_eq!(style(&std_styles, "s2").box_data.height, px(21.0));

    // Bare attribute bucket narrows 1000 `[data-kN]` rules to 0 when absent and
    // 1 when present.
    let attr_rules: String = (0..1000)
        .map(|n| format!("[data-k{n}] {{ width: 1px }}\n"))
        .collect();
    assert_eq!(extra_matched(&attr_rules, "<div data-other=1></div>"), 0);
    assert_eq!(extra_matched(&attr_rules, "<div data-k7=1></div>"), 1);

    // Author stylesheet without attribute selectors still matches UA `[hidden]`
    // and `[dir=rtl i]` even when unrelated `data-*` attributes are present.
    let ua_styles = same_as_linear(
        "<!DOCTYPE html><style>.plain { width: 5px }</style>\
         <div id=h class=plain data-x=1 hidden></div>\
         <div id=r class=plain data-y=2 dir=RTL></div>",
        &[],
    );
    assert_eq!(
        style(&ua_styles, "h").display,
        computed_style::Display::None
    );
    assert_eq!(
        style(&ua_styles, "r").rare_inherited.direction,
        computed_style::Direction::Rtl
    );
}

#[test]
fn bytecode_quirks_hover_active_links_lang_dir_and_forced_states() {
    let px = |v| Size::LengthPercentage(LengthPercentage::Px(v));
    let lp_auto =
        |v| computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(v));
    let lp_none =
        |v| computed_style::LengthPercentageOrNone::LengthPercentage(LengthPercentage::Px(v));

    // Quirks mode `:hover` / `:active` quirk: bare `:hover` and `:hover:active`
    // only match links (`<a href>`/`<area href>`), whereas compound `div:hover`,
    // `:is(:hover)`, and `:hover::before` match non-links too.
    let quirks_css = "
        :hover { width: 10px }
        :active { height: 11px }
        div:hover { min-width: 12px }
        :is(:hover) { max-width: 13px }
        :hover::before { content: 'h' }
        :link { min-height: 14px }
        :any-link { max-height: 15px }
        :visited { width: 99px }
        :not(:visited) { margin-top: 2px }
        :lang(en) { margin-left: 3px }
        :dir(rtl) { margin-right: 4px }
        :dir(bogus) { margin-bottom: 99px }
    ";
    let html_body = "
        <div id=d lang=en-US dir=rtl></div>
        <a id=lnk href='https://example.com'>link</a>
        <a id=nolnk>plain</a>
        <area id=ar href='https://example.com'>
    ";

    // Test both quirks mode (no doctype) and standards mode (`<!DOCTYPE html>`).
    for (quirks, prefix) in [(true, ""), (false, "<!DOCTYPE html>")] {
        let mut page = Page::parsed(&format!("{prefix}<style>{quirks_css}</style>{html_body}"));
        page.with("d", |cx, d| {
            let doc = cx.document_of(d);
            cx.set_hover_element(doc, Some(d));
            cx.set_active_element(doc, Some(d));
        });
        page.recalc();
        assert_eq!(page.engine.fallback_selectors_for_testing(), 0);
        let d_style = page.style("d");
        if quirks {
            assert_eq!(d_style.box_data.width, Size::Auto);
            assert_eq!(d_style.box_data.height, Size::Auto);
        } else {
            assert_eq!(d_style.box_data.width, px(10.0));
            assert_eq!(d_style.box_data.height, px(11.0));
        }
        assert_eq!(d_style.box_data.min_width, lp_auto(12.0));
        assert_eq!(d_style.box_data.max_width, lp_none(13.0));
        assert!(page.pseudo("d").and_then(|p| p.before).is_some());
        assert_eq!(d_style.surround.margin.left, lp_auto(3.0));
        assert_eq!(d_style.surround.margin.right, lp_auto(4.0));
        assert_eq!(d_style.surround.margin.bottom, lp_auto(0.0));
        assert_eq!(d_style.surround.margin.top, lp_auto(2.0));

        // Hover/active on `<a href>` matches even bare `:hover`/`:active` in quirks mode.
        page.with("lnk", |cx, lnk| {
            let doc = cx.document_of(lnk);
            cx.set_hover_element(doc, Some(lnk));
            cx.set_active_element(doc, Some(lnk));
        });
        page.recalc();
        assert_eq!(page.style("lnk").box_data.width, px(10.0));
        assert_eq!(page.style("lnk").box_data.height, px(11.0));
        assert_eq!(page.style("lnk").box_data.min_height, lp_auto(14.0));
        assert_eq!(page.style("lnk").box_data.max_height, lp_none(15.0));
        assert_eq!(
            page.style("nolnk").box_data.min_height,
            computed_style::LengthPercentageOrAuto::Auto
        );
        assert_eq!(page.style("ar").box_data.min_height, lp_auto(14.0));

        // DevTools forced pseudo-classes override real DOM state via cold path.
        page.with("nolnk", |cx, nolnk| {
            cx.set_forced_pseudo_classes(
                nolnk,
                dom::ForcedPseudoClasses::from_names(["hover", "focus"]),
            );
        });
        page.recalc();
        if quirks {
            // Forced `:hover` on non-link `<a>` without `href` still obeys quirks quirk!
            assert_eq!(page.style("nolnk").box_data.width, Size::Auto);
        } else {
            assert_eq!(page.style("nolnk").box_data.width, px(10.0));
        }
        assert_eq!(page.style("nolnk").box_data.max_width, lp_none(13.0));
        assert_eq!(page.engine.fallback_selectors_for_testing(), 0);
    }
}

#[test]
fn bytecode_structural_nth_sibling_backtracking_and_invalidation() {
    let px = |v| Size::LengthPercentage(LengthPercentage::Px(v));
    let lp_auto =
        |v| computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(v));
    let lp_none =
        |v| computed_style::LengthPercentageOrNone::LengthPercentage(LengthPercentage::Px(v));
    let css = "
        :root { width: 100px }
        .box:empty { height: 10px }
        .item:first-child { width: 11px }
        .item:last-child { height: 12px }
        .solo:only-child { width: 13px }
        .item:nth-child(2n) { min-width: 14px }
        .item:nth-last-child(2) { min-height: 15px }
        span:nth-of-type(2) { width: 16px }
        span:nth-last-of-type(1) { height: 17px }
        em:only-of-type { width: 18px }
        .item:nth-child(2 of .hit) { max-width: 19px }
        .item:nth-last-child(1 of .hit) { max-height: 20px }
        .a > .b ~ .c { width: 21px }
        .a1 > .b1 > .c1 .d1 { width: 24px }
        .p + .q .leaf { height: 22px }
        .hover-parent:hover .hover-child { width: 23px }
    ";
    let body = "
        <div id=empty class=box><!-- comment only --></div>
        <div id=nonempty class=box>text</div>
        <div id=list>
            <p id=i1 class='item hit'></p>
            <span id=i2 class=item></span>
            <span id=i3 class='item hit'></span>
            <em id=i4 class=item></em>
        </div>
        <div><b id=solo class=solo></b></div>
        <div class=a><i class=b></i><b></b><u id=sib class=c></u></div>
        <div class=a1><div class=b1><div class=c1><div class=nope><div class=b1><div class=c1><span id=deep-bt class=d1></span></div></div></div></div></div></div>
        <div class=p></div><div class=q><span id=leaf class=leaf></span></div>
        <div id=hp class=hover-parent><span id=hc class=hover-child></span></div>
    ";
    let std_styles = same_as_linear(&format!("<!DOCTYPE html><style>{css}</style>{body}"), &[]);
    assert_eq!(style(&std_styles, "empty").box_data.height, px(10.0));
    assert_eq!(style(&std_styles, "nonempty").box_data.height, Size::Auto);
    assert_eq!(style(&std_styles, "i1").box_data.width, px(11.0));
    assert_eq!(style(&std_styles, "i2").box_data.min_width, lp_auto(14.0));
    assert_eq!(style(&std_styles, "i3").box_data.min_height, lp_auto(15.0));
    assert_eq!(style(&std_styles, "i3").box_data.width, px(16.0));
    assert_eq!(style(&std_styles, "i3").box_data.height, px(17.0));
    assert_eq!(style(&std_styles, "i3").box_data.max_width, lp_none(19.0));
    assert_eq!(style(&std_styles, "i3").box_data.max_height, lp_none(20.0));
    assert_eq!(style(&std_styles, "i4").box_data.width, px(18.0));
    assert_eq!(style(&std_styles, "i4").box_data.height, px(12.0));
    assert_eq!(style(&std_styles, "solo").box_data.width, px(13.0));
    assert_eq!(style(&std_styles, "sib").box_data.width, px(21.0));
    assert_eq!(style(&std_styles, "deep-bt").box_data.width, px(24.0));
    assert_eq!(style(&std_styles, "leaf").box_data.height, px(22.0));

    // Verify `DomSink` recorded selector flags and state dependencies so dynamic
    // mutations invalidate `:empty`, `:nth-child(of S)`, and `:hover`.
    let mut page = Page::new(&format!("<!DOCTYPE html><style>{css}</style>{body}"));
    assert_eq!(page.style("empty").box_data.height, px(10.0));
    page.with("empty", |cx, empty| {
        let doc = cx.owner_document(empty).unwrap();
        let text = cx.create_text(doc, "now non-empty");
        cx.append_child(empty, text).unwrap();
    });
    page.recalc();
    assert_eq!(page.style("empty").box_data.height, Size::Auto);

    // Prepending a `.hit` item shifts `#i1` to `2 of .hit` and clears `:first-child`.
    page.with("list", |cx, list| {
        let doc = cx.owner_document(list).unwrap();
        let inserted = cx.create_element(doc, dom::QualName::html("p"));
        cx.set_attribute(inserted, "class", "item hit");
        let first = cx.first_child(list);
        cx.insert(list, inserted, first);
    });
    page.recalc();
    assert_eq!(page.style("i1").box_data.width, Size::Auto);
    assert_eq!(page.style("i1").box_data.max_width, lp_none(19.0));

    // Hovering `#hp` invalidates `.hover-child` via `DomSink`'s state dependency.
    assert_eq!(page.style("hc").box_data.width, Size::Auto);
    page.with("hp", |cx, hp| {
        cx.set_hover_element(cx.document_of(hp), Some(hp));
    });
    page.recalc();
    assert_eq!(page.style("hc").box_data.width, px(23.0));
    assert_eq!(page.engine.fallback_selectors_for_testing(), 0);
}

#[test]
fn bytecode_has_marker_selection_skip_key_and_multi_rule_index_caches() {
    let px = |v| Size::LengthPercentage(LengthPercentage::Px(v));
    let lp_auto =
        |v| computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(v));

    // Two separate `RuleIndex`es (sheet 1 exceeds `LARGE_SHEET_RULES = 512` so
    // it forms its own index) both use `:has(...)` (rel_idx = 0) and
    // `:nth-child(of S)` (selectors_list = 0), so `MatchCaches` must isolate
    // entries by `store_addr`.
    let padding: String = (0..520)
        .map(|n| format!(".pad-{n} {{ width: 1px }}\n"))
        .collect();
    let html = format!(
        "<!DOCTYPE html>
        <style>
            {padding}
            .card:has(> .badge) {{ width: 30px }}
            .card:has(.deep) {{ height: 31px }}
            .card:has(+ .next) {{ min-width: 32px }}
            .card:has(~ .later) {{ min-height: 33px }}
            .card:has(+ .next .nested) {{ margin-top: 5px }}
            .item:nth-child(1 of .k1) {{ width: 41px }}
            .btn.active {{ height: 42px }}
            #MyId {{ width: 43px }}
            #MyId.on {{ height: 44px }}
            :is(ul, ol) {{ margin-left: 6px }}
            div, .dup {{ width: 45px }}
            li::marker {{ color: rgb(255, 0, 0) }}
            div::marker {{ color: rgb(0, 255, 0) }}
            ::selection {{ color: rgb(0, 0, 255) }}
            ::selection:window-inactive {{ background-color: rgb(1, 2, 3) }}
        </style>
        <style>
            .card:has(> .other-badge) {{ width: 99px }}
            .item:nth-child(2 of .k2) {{ height: 46px }}
        </style>
        <div id=c1 class=card><span class=badge><i class=deep></i></span></div>
        <div class=next><b class=nested></b></div>
        <div class=later></div>
        <div>
            <span class='item k2'></span>
            <span id=k12 class='item k1 k2'></span>
        </div>
        <div id=mixed1 class='BTN btn active'></div>
        <div id=mixed2 class='BTN active'></div>
        <div id=MyId class=on></div>
        <ul id=ul><li id=li>item</li></ul>
        <div id=not-li>plain</div>
        <div id=as-li style='display: list-item'>item</div>
        <div id=dup class=dup></div>
    "
    );
    let std_styles = same_as_linear(&html, &[]);
    assert_eq!(style(&std_styles, "c1").box_data.width, px(30.0));
    assert_eq!(style(&std_styles, "c1").box_data.height, px(31.0));
    assert_eq!(style(&std_styles, "c1").box_data.min_width, lp_auto(32.0));
    assert_eq!(style(&std_styles, "c1").box_data.min_height, lp_auto(33.0));
    assert_eq!(style(&std_styles, "c1").surround.margin.top, lp_auto(5.0));
    assert_eq!(style(&std_styles, "k12").box_data.width, px(41.0));
    assert_eq!(style(&std_styles, "k12").box_data.height, px(46.0));
    assert_eq!(style(&std_styles, "mixed1").box_data.height, px(42.0));
    assert_eq!(style(&std_styles, "mixed2").box_data.height, Size::Auto);
    assert_eq!(style(&std_styles, "MyId").box_data.width, px(43.0));
    assert_eq!(style(&std_styles, "MyId").box_data.height, px(44.0));
    assert_eq!(style(&std_styles, "ul").surround.margin.left, lp_auto(6.0));
    assert_eq!(style(&std_styles, "dup").box_data.width, px(45.0));

    // Quirks mode parity for `Covered::Id`, `SkipKey::Id`, and `SkipKey::LowerClass`:
    // `#other.on` must NOT falsely match `#MyId.on` even when its `element_bloom`
    // is saturated so `subject_bloom` passes and reaches `can_skip_first_op`.
    let bloom_fill: String = (0..120).map(|n| format!(" bf{n}")).collect();
    let quirks_html = format!(
        "
        <style>
            #MyId {{ width: 43px }}
            #MyId.on {{ height: 44px }}
            .btn.active {{ min-width: 50px }}
        </style>
        <div id=myid class='on BTN active'></div>
        <div id=other class='on{bloom_fill}'></div>
    "
    );
    let quirks_styles = same_as_linear(&quirks_html, &[]);
    assert_eq!(style(&quirks_styles, "myid").box_data.width, px(43.0));
    assert_eq!(style(&quirks_styles, "myid").box_data.height, px(44.0));
    assert_eq!(
        style(&quirks_styles, "myid").box_data.min_width,
        lp_auto(50.0)
    );
    assert_eq!(style(&quirks_styles, "other").box_data.height, Size::Auto);

    // Deferred `::marker`, `::selection` + `:window-inactive`, and `explain()` parity.
    let mut page = Page::new(&html);
    assert!(page.pseudo("not-li").and_then(|p| p.marker).is_none());
    assert!(page.pseudo("not-li").and_then(|p| p.before).is_none());
    assert_eq!(
        page.pseudo("li").and_then(|p| p.marker).unwrap().color,
        gfx::Color::rgba(255, 0, 0, 255)
    );
    assert_eq!(
        page.pseudo("as-li").and_then(|p| p.marker).unwrap().color,
        gfx::Color::rgba(0, 255, 0, 255)
    );
    // `explain()` still reports `li::marker` even though normal cascade defers it.
    let explained = {
        let Page {
            dom,
            document,
            engine,
            ..
        } = &mut page;
        dom.read(|cx| {
            let li = crate::find(cx, document.get(cx.gc), "li").expect("no #li");
            engine.explain(cx, li).unwrap()
        })
    };
    assert!(
        explained.pseudo[2]
            .iter()
            .any(|r| r.origin == css::stylesheet::Origin::Author)
    );
    // `::selection` applies and responds to `:window-inactive`.
    let sel_active = page
        .style("not-li")
        .rare_inherited
        .highlight
        .as_ref()
        .unwrap()
        .color
        .clone();
    assert_eq!(
        sel_active,
        computed_style::StyleColor::Rgba(gfx::Color::rgba(0, 0, 255, 255))
    );
    page.with_document(|cx, doc| {
        if let Some(win) = cx.window_of(doc) {
            cx.set_page_focused(win, false);
        }
    });
    page.recalc();
    let sel_inactive = page
        .style("not-li")
        .rare_inherited
        .highlight
        .as_ref()
        .unwrap()
        .background_color
        .clone();
    assert_eq!(
        sel_inactive,
        computed_style::StyleColor::Rgba(gfx::Color::rgba(1, 2, 3, 255))
    );
    assert_eq!(page.engine.fallback_selectors_for_testing(), 0);
}

#[test]
fn bytecode_shadow_host_slotted_parts_and_namespaced_attrs_zero_fallback() {
    let px = |v| Size::LengthPercentage(LengthPercentage::Px(v));
    let mut page = Page::new(
        "<!DOCTYPE html>
        <style>
            [*|flag] { width: 11px }
            [|flag] { min-width: 99px }
            [*|k='val'] { height: 12px }
            input::placeholder { color: rgb(10, 20, 30) }
        </style>
        <div id=ns></div>
        <div id=nons flag=1></div>
        <input id=inp placeholder='hi'>
        <div id=host class=active><span id=slotted class=item></span></div>",
    );
    page.with("ns", |cx, ns| {
        cx.set_attribute_ns(
            ns,
            dom::QualName {
                namespace: Some("urn:test"),
                prefix: None,
                local: "flag",
            },
            "1",
        );
        cx.set_attribute_ns(
            ns,
            dom::QualName {
                namespace: Some("urn:test"),
                prefix: None,
                local: "k",
            },
            "val",
        );
    });
    page.with("host", |cx, host| {
        crate::attach_shadow(
            cx,
            host,
            "<style>
                :host { width: 20px }
                :host(.active) { height: 21px }
                :host::before { content: 'h' }
                :host::selection { color: rgb(40, 50, 60) }
                :host > .child { width: 22px }
                slot.s::slotted(.item) { width: 23px }
                ::slotted(.item)::before { content: 's' }
                div:host(.active) { min-width: 99px }
            </style>
            <div id=child class=child></div>
            <slot class=s></slot>",
        );
    });
    page.recalc();
    assert_eq!(page.style("ns").box_data.width, px(11.0));
    assert_eq!(
        page.style("ns").box_data.min_width,
        computed_style::LengthPercentageOrAuto::Auto
    );
    assert_eq!(page.style("ns").box_data.height, px(12.0));
    assert_eq!(
        page.style("nons").box_data.min_width,
        computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(99.0))
    );
    assert_eq!(page.style("host").box_data.width, px(20.0));
    assert_eq!(page.style("host").box_data.height, px(21.0));
    assert_eq!(
        page.style("host").box_data.min_width,
        computed_style::LengthPercentageOrAuto::Auto
    );
    assert!(page.pseudo("host").and_then(|p| p.before).is_some());
    assert_eq!(
        page.style("host")
            .rare_inherited
            .highlight
            .as_ref()
            .unwrap()
            .color,
        computed_style::StyleColor::Rgba(gfx::Color::rgba(40, 50, 60, 255))
    );
    assert_eq!(page.style("child").box_data.width, px(22.0));
    assert_eq!(page.style("slotted").box_data.width, px(23.0));
    assert!(page.pseudo("slotted").and_then(|p| p.before).is_some());
    assert_eq!(page.engine.fallback_selectors_for_testing(), 0);
}
