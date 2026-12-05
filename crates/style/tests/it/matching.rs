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
    // The rightmost compound's: `.x .cN` is handled by `EasySelector` (0 full
    // matches); with `:not(.z)`, `StyleBloom` still passes over it when no
    // ancestor has class `x` and narrows to 1 when one does.
    assert_eq!(
        extra_matched(&thousand(&|n| format!(".x .c{n} {{ width: 1px }}")), body),
        0
    );
    assert_eq!(
        extra_matched(
            &thousand(&|n| format!(".x .c{n} {{ width: 1px }}")),
            "<section class=x><div class=c7></div></section>"
        ),
        0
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
    // only in case look in the bucket once. When `c7` precedes `C7`, `.C7`
    // cannot short-circuit on `c7` and runs one full match; when `C7` comes
    // first, it is covered directly.
    assert_eq!(
        extra_matched(
            &thousand(&|n| format!(".C{n} {{ width: 1px }}")),
            "<div class='c7 C7'></div>"
        ),
        1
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
    // Zero full `matches_selector` calls for all of these easy rules!
    assert_eq!(extra_matched(css, body), 0);

    // Standards mode parity with linear matching.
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
    // the shadow tree DOES match. Also verify UA `hgroup > p` (`EasyOp::HtmlNamespace`)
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
