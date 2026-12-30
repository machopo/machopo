//! Presentational hints: HTML's attributes that map to CSS, below every
//! author rule; a cell's that are its table's, styled again when its
//! table's change; a document's link colors from its `<body>`; an editing
//! host's `overflow-wrap`.

use computed_style::{LengthPercentage, ListStyleType, Size};
use gfx::Color;

use crate::Page;

const GREEN: Color = Color::rgb(0, 128, 0);

fn px(px: f32) -> Size {
    Size::Px(px)
}

#[test]
fn attributes_map_to_css_below_the_rules() {
    let mut page = Page::new(
        "<!doctype html><style>.w { width: 7px }</style>\
         <table id=t width=300 cellpadding=4 border=2><tr id=r valign=top>\
         <td id=c width=50 nowrap>x</td><td id=w class=w width=60>y</td></tr></table>\
         <ol id=o type=I start=3><li id=l value=9>a</ol><font id=f color=green size=5>f</font>\
         <hr id=h width=40 noshade>",
    );
    assert_eq!(page.style("t").box_data.width, px(300.0));
    assert_eq!(page.style("c").box_data.width, px(50.0));
    assert_eq!(
        page.style("w").box_data.width,
        px(7.0),
        "a rule wins over a hint"
    );
    assert_eq!(
        page.style("c").surround.padding.left,
        LengthPercentage::Px(4.0),
        "its table's cellpadding"
    );
    assert_eq!(page.style("c").border.width.left, 1.0, "its table's border");
    assert_eq!(
        page.style("o").rare_inherited.list_style_type,
        ListStyleType::UpperRoman
    );
    assert_eq!(page.style("o").rare.counter_reset[0].value, Some(2));
    assert_eq!(page.style("l").rare.counter_set[0].value, 9);
    assert_eq!(page.style("f").color, GREEN);
    assert_eq!(page.style("h").box_data.width, px(40.0));
}

/// `contenteditable` true or plaintext-only wraps long words
/// (`overflow-wrap: break-word`, which descendants inherit), below the
/// rules; false or another value doesn't; styled again as it changes.
#[test]
fn an_editing_hosts_long_words_wrap() {
    use computed_style::OverflowWrap;
    let mut page = Page::new(
        "<!doctype html><style>.n { overflow-wrap: normal }</style>\
         <div id=t contenteditable><i id=in>x</i></div><div id=p contenteditable=PlainText-Only></div>\
         <div id=f contenteditable=false></div><div id=b contenteditable=bogus></div>\
         <div id=r class=n contenteditable></div><svg><g id=g contenteditable></g></svg>",
    );
    let wrap = |page: &mut Page, id: &str| page.style(id).rare_inherited.overflow_wrap;
    for (id, want) in [
        ("t", OverflowWrap::BreakWord),
        ("in", OverflowWrap::BreakWord),
        ("p", OverflowWrap::BreakWord),
        ("f", OverflowWrap::Normal),
        ("b", OverflowWrap::Normal),
        ("r", OverflowWrap::Normal),
        ("g", OverflowWrap::Normal),
    ] {
        assert_eq!(wrap(&mut page, id), want, "{id}");
    }
    page.with("t", |cx, t| cx.set_attribute(t, "contenteditable", "false"));
    page.with("f", |cx, f| cx.set_attribute(f, "contenteditable", ""));
    page.recalc();
    assert_eq!(wrap(&mut page, "t"), OverflowWrap::Normal);
    assert_eq!(wrap(&mut page, "in"), OverflowWrap::Normal);
    assert_eq!(wrap(&mut page, "f"), OverflowWrap::BreakWord);
}

/// `dir`: `ltr` and `rtl` give `direction` (another value `ltr` on a
/// `<body>` only), below the rules; with `auto` and either, the UA
/// stylesheet isolates the element, `<bdo>` overrides, and `auto` makes a
/// search field and a `<textarea>` plaintext; a telephone field is `ltr`
/// in any; styled again as it changes.
#[test]
fn dir_maps_to_direction_and_unicode_bidi() {
    use computed_style::{Direction, UnicodeBidi};
    let mut page = Page::new(
        "<!doctype html><html dir=rtl><style>.l { direction: ltr }</style>\
         <body id=body dir=bogus><div id=r dir=rtl><span id=in>x</span><div id=l dir=LTR></div>\
         <span id=rs dir=rtl></span><input id=tel type=tel></div><div id=b dir=bogus></div>\
         <p id=rule class=l dir=rtl></p><span id=plain></span><span id=auto dir=auto></span>\
         <input id=search type=search dir=auto><input id=text dir=auto>\
         <textarea id=area dir=auto></textarea><bdo id=bdo dir=rtl></bdo><bdi id=bdi></bdi>",
    );
    let style = |page: &mut Page, id: &str| {
        let style = page.style(id);
        (style.rare_inherited.direction, style.unicode_bidi)
    };
    use Direction::{Ltr, Rtl};
    use UnicodeBidi::*;
    for (id, want) in [
        ("r", (Rtl, Isolate)),
        ("in", (Rtl, Normal)),
        ("l", (Ltr, Isolate)),
        ("rs", (Rtl, Isolate)),
        ("b", (Ltr, Isolate)),
        ("rule", (Ltr, Isolate)),
        ("plain", (Ltr, Normal)),
        ("auto", (Ltr, Isolate)),
        ("search", (Ltr, Plaintext)),
        ("text", (Ltr, Isolate)),
        ("area", (Ltr, Plaintext)),
        ("bdo", (Rtl, IsolateOverride)),
        ("bdi", (Ltr, Isolate)),
        ("tel", (Ltr, Normal)),
    ] {
        assert_eq!(style(&mut page, id), want, "{id}");
    }
    // The `<html>`'s `rtl` not inherited: a bogus `dir` on a `<body>` is `ltr`.
    assert_eq!(style(&mut page, "body"), (Ltr, Normal));
    page.with("r", |cx, r| cx.set_attribute(r, "dir", "ltr"));
    page.recalc();
    assert_eq!(style(&mut page, "in"), (Ltr, Normal));
}

/// `dir=auto` (and a `<bdi>`) has the `direction` of its text, styled
/// again as its text changes: two alike but for their text don't share
/// a style; a rule for the element after one sees its new direction, and
/// after a telephone field that is one no more.
#[test]
fn dir_auto_is_its_texts_direction() {
    use computed_style::Direction::{Ltr, Rtl};
    let mut page = Page::new(
        "<!doctype html><style>#a:dir(rtl) + p, #tel:dir(ltr) + span { color: green }</style>\
         <div id=a dir=auto>a</div><p id=after></p><div id=b dir=auto>\u{5d0}</div>\
         <bdi id=bdi>\u{5d0}</bdi><div dir=rtl><input id=tel type=tel><span id=s></span></div>",
    );
    let direction = |page: &mut Page, id: &str| page.style(id).rare_inherited.direction;
    assert_eq!(direction(&mut page, "a"), Ltr);
    assert_eq!(
        direction(&mut page, "b"),
        Rtl,
        "not the style of the one alike"
    );
    assert_eq!(direction(&mut page, "bdi"), Rtl);
    assert_ne!(page.style("after").color, GREEN);
    page.with("a", |cx, a| {
        let text = cx.first_child(a).unwrap();
        cx.replace_data(text, 0, 1, "\u{5d0}");
    });
    page.recalc();
    assert_eq!(direction(&mut page, "a"), Rtl);
    assert_eq!(page.style("after").color, GREEN, "the rule after it");
    assert_eq!(page.style("s").color, GREEN);
    page.with("tel", |cx, tel| cx.set_attribute(tel, "type", "text"));
    page.recalc();
    assert_ne!(page.style("s").color, GREEN, "the field is rtl now");
}

#[test]
fn a_tables_attributes_style_its_cells_again() {
    let mut page = Page::new(
        "<!doctype html><table id=t cellpadding=1><tbody><tr><td id=c>x</td></tr></tbody></table>",
    );
    assert_eq!(
        page.style("c").surround.padding.left,
        LengthPercentage::Px(1.0)
    );
    page.with("t", |cx, t| cx.set_attribute(t, "cellpadding", "6"));
    page.recalc();
    assert_eq!(
        page.style("c").surround.padding.left,
        LengthPercentage::Px(6.0)
    );
    page.with("t", |cx, t| cx.set_attribute(t, "border", "3"));
    page.recalc();
    assert_eq!(page.style("c").border.width.left, 1.0);
}

#[test]
fn a_bodys_link_is_the_documents_link_color() {
    let mut page = Page::new("<!doctype html><body id=b link=green><a id=a href=x>a</a>");
    assert_eq!(page.style("a").color, GREEN);
    page.with("b", |cx, b| cx.set_attribute(b, "link", "#0000ff"));
    page.recalc();
    assert_eq!(page.style("a").color, Color::rgb(0, 0, 255));
}

/// The matched properties cache keys on the attributes the hints are of:
/// elements whose rules are the same but whose hints aren't don't share a
/// style.
#[test]
fn hints_key_the_matched_properties_cache() {
    let mut page = Page::new(
        "<!doctype html><table><tr><td id=a width=50>a<td id=b width=60>b<td id=c width=50>c</table>",
    );
    assert_eq!(page.style("a").box_data.width, px(50.0));
    assert_eq!(page.style("b").box_data.width, px(60.0));
    assert_eq!(page.style("c").box_data.width, px(50.0));
}

/// Only HTML elements have HTML's hints.
#[test]
fn another_namespaces_element_has_no_hints() {
    let mut page = Page::new("<!doctype html><div id=d></div>");
    page.with("d", |cx, d| {
        let document = cx.owner_document(d).unwrap();
        let cell = cx.create_element(
            document,
            dom::QualName {
                namespace: Some("urn:x"),
                prefix: None,
                local: "td",
            },
        );
        cx.set_attribute(cell, "id", "x");
        cx.set_attribute(cell, "width", "50");
        cx.append_child(d, cell).unwrap();
    });
    page.recalc();
    assert_eq!(page.style("x").box_data.width, Size::Auto);
}

/// A cell's table is its row's parent, or its row group's: a cell put
/// right in a row group (by the DOM; the parser makes a row) has none.
#[test]
fn a_cell_outside_a_row_has_no_table() {
    let mut page = Page::new(
        "<!doctype html><table cellpadding=4><tbody id=g><tr><td id=c>x</td></tr></tbody></table>",
    );
    page.with("g", |cx, g| {
        let document = cx.owner_document(g).unwrap();
        let cell = cx.create_element(
            document,
            dom::QualName {
                namespace: Some("http://www.w3.org/1999/xhtml"),
                prefix: None,
                local: "td",
            },
        );
        cx.set_attribute(cell, "id", "out");
        cx.append_child(g, cell).unwrap();
    });
    page.recalc();
    assert_eq!(
        page.style("c").surround.padding.left,
        LengthPercentage::Px(4.0)
    );
    assert_eq!(
        page.style("out").surround.padding.left,
        LengthPercentage::Px(1.0),
        "the UA stylesheet's, not its table's"
    );
}

/// An SVG element's presentation attributes: the properties' values (a
/// number a length), below the rules; the geometry ones only on the
/// elements that have them (`r` on a `<circle>`, not a `<rect>`); a
/// `transform`, a `<path>`'s `d`; an animation element's `fill` its own;
/// one that doesn't parse ignored; a change styles it again.
#[test]
fn svg_presentation_attributes() {
    use computed_style::{StyleColor, SvgPaint};
    let mut page = Page::new(
        "<!doctype html><style>.s { stroke-width: 7px }</style>\
         <svg><circle id=c r=5 fill=green stroke-width=3 class=s></circle>\
         <rect id=r r=5 width=10 x=2 fill=nonsense transform='translate(1 2)'></rect>\
         <path id=p d='M0 0 L5 5'></path><animate id=a fill=freeze></animate><g id=g></g></svg>",
    );
    let circle = page.style("c");
    assert_eq!(circle.svg_non_inherited.r, LengthPercentage::Px(5.0));
    assert_eq!(circle.svg.fill, SvgPaint::Color(StyleColor::Rgba(GREEN)));
    assert_eq!(
        circle.svg.stroke_width,
        LengthPercentage::Px(7.0),
        "a rule wins over a presentation attribute"
    );
    let rect = page.style("r");
    assert_eq!(
        rect.svg_non_inherited.r,
        LengthPercentage::Px(0.0),
        "no `r` on a rect"
    );
    assert_eq!(rect.box_data.width, px(10.0));
    assert_eq!(rect.svg_non_inherited.x, LengthPercentage::Px(2.0));
    let none = page.style("g").svg.fill.clone();
    assert_eq!(rect.svg.fill, none, "nonsense ignored");
    assert!(!rect.effects.transform.is_empty());
    assert!(page.style("p").svg_non_inherited.d.is_some());
    assert_eq!(
        page.style("a").svg.fill,
        none,
        "an animation's `fill` isn't the property"
    );
    page.with("c", |cx, c| cx.set_attribute(c, "r", "9"));
    page.recalc();
    assert_eq!(
        page.style("c").svg_non_inherited.r,
        LengthPercentage::Px(9.0)
    );
}

#[test]
fn dynamic_dir_bdi_contenteditable_and_svg_single_pass_hints() {
    use computed_style::{Direction, OverflowWrap, StyleColor, SvgPaint};
    // Initial document has neither `dir`, `<bdi>`, nor `contenteditable`, plus a
    // zero-attribute `<td>` that still inherits its table's `cellpadding`.
    let mut page = Page::new(
        "<!doctype html><div id=a class=plain>hi</div><div id=b>world</div>\
         <table cellpadding=4><tr id=row><td>cell</td></tr></table>\
         <svg><rect id=r1 class=box style='opacity: 0.5' data-k='1' fill='green' width='12'></rect>\
         <rect id=r2 class=other style='opacity: 0.5' data-k='1' fill='green' width='12'></rect>\
         <rect id=r3 data-k='2' fill='green' width='12'></rect><rect id=rns></rect></svg>",
    );
    assert_eq!(page.style("a").rare_inherited.direction, Direction::Ltr);
    assert_eq!(
        page.style("a").rare_inherited.overflow_wrap,
        OverflowWrap::Normal
    );
    let zero_attr_td_padding = page.dom.read(|cx| {
        let row = crate::find(cx, page.document.get(cx.gc), "row").unwrap();
        let td = cx.first_child(row).unwrap();
        assert_eq!(cx.attribute_count(td), 0);
        cx.computed_style(td, &page.token)
            .unwrap()
            .surround
            .padding
            .left
            .clone()
    });
    assert_eq!(zero_attr_td_padding, LengthPercentage::Px(4.0));
    assert_eq!(
        page.style("r1").svg.fill,
        SvgPaint::Color(StyleColor::Rgba(GREEN))
    );
    assert_eq!(page.style("r1").box_data.width, px(12.0));
    assert_eq!(page.style("r2").box_data.width, px(12.0));
    assert_eq!(page.style("r3").box_data.width, px(12.0));

    // A namespaced `x:fill` attribute on an SVG element is NOT a presentation attribute.
    let default_fill = page.style("rns").svg.fill.clone();
    page.with("rns", |cx, rns| {
        cx.set_attribute_ns(
            rns,
            dom::QualName {
                namespace: Some("http://example.com/ns"),
                prefix: Some("x"),
                local: "fill",
            },
            "red",
        );
    });
    // Dynamically add `dir="rtl"`, `contenteditable="true"`, and a zero-attribute `<bdi>` child.
    page.with("a", |cx, a| {
        cx.set_attribute(a, "dir", "rtl");
        cx.set_attribute(a, "contenteditable", "true");
    });
    page.with("b", |cx, b| {
        let doc = cx.owner_document(b).unwrap();
        let bdi = cx.create_element(doc, dom::QualName::html("bdi"));
        let rtl_text = cx.create_text(doc, "\u{05D0}");
        cx.append_child(bdi, rtl_text).unwrap();
        cx.append_child(b, bdi).unwrap();
    });
    page.recalc();
    assert_eq!(page.style("rns").svg.fill, default_fill);
    assert_eq!(page.style("a").rare_inherited.direction, Direction::Rtl);
    assert_eq!(
        page.style("a").rare_inherited.overflow_wrap,
        OverflowWrap::BreakWord
    );
    let zero_attr_bdi_dir = page.dom.read(|cx| {
        let b = crate::find(cx, page.document.get(cx.gc), "b").unwrap();
        let bdi = cx.last_child(b).unwrap();
        assert_eq!(cx.attribute_count(bdi), 0);
        cx.computed_style(bdi, &page.token)
            .unwrap()
            .rare_inherited
            .direction
    });
    assert_eq!(zero_attr_bdi_dir, Direction::Rtl);
}

/// HTML `width` / `height` attributes map to `aspect-ratio: auto w / h` on
/// `<img>`, `<video>`, `<input type="image">` (dimension rules, rejecting `%`), and
/// `<canvas>` (non-negative integers, without mapping CSS `width` / `height`),
/// while leaving `<iframe>` and other `<input>` types at `auto`.
#[test]
fn aspect_ratio_presentational_hints() {
    use computed_style::{AspectRatio, ObjectFit, Size};
    let mut page = Page::new(
        "<img id=img1 width=10 height=20>
         <img id=img-dec width=0.5 height=1.5>
         <img id=img-tail width=50pp height=25xx>
         <img id=img-zero width=0 height=1>
         <img id=img-pct width=10% height=20>
         <img id=img-one width=10>
         <input id=inp-img type=image width=16 height=9>
         <input id=inp-sub type=submit width=16 height=9>
         <canvas id=cv-int width=10 height=20></canvas>
         <canvas id=cv-dec width=0.5 height=1.5></canvas>
         <canvas id=cv-pct width=10% height=20></canvas>
         <canvas id=cv-bad width=xx height=20></canvas>
         <video id=vid width=160 height=90></video>
         <video id=vid-pct width=50% height=90></video>
         <iframe id=ifr width=300 height=150></iframe>",
    );
    let ar = |page: &mut Page, id: &str| page.style(id).rare.aspect_ratio;
    assert_eq!(ar(&mut page, "img1"), AspectRatio::AutoAndRatio(10.0, 20.0));
    assert_eq!(
        ar(&mut page, "img-dec"),
        AspectRatio::AutoAndRatio(0.5, 1.5)
    );
    assert_eq!(
        ar(&mut page, "img-tail"),
        AspectRatio::AutoAndRatio(50.0, 25.0)
    );
    assert_eq!(
        ar(&mut page, "img-zero"),
        AspectRatio::AutoAndRatio(0.0, 1.0)
    );
    assert_eq!(ar(&mut page, "img-pct"), AspectRatio::Auto);
    assert_eq!(ar(&mut page, "img-one"), AspectRatio::Auto);
    assert_eq!(
        ar(&mut page, "inp-img"),
        AspectRatio::AutoAndRatio(16.0, 9.0)
    );
    assert_eq!(ar(&mut page, "inp-sub"), AspectRatio::Auto);
    assert_eq!(ar(&mut page, "vid"), AspectRatio::AutoAndRatio(160.0, 90.0));
    assert_eq!(page.style("vid").box_data.width, px(160.0));
    assert_eq!(page.style("vid").box_data.height, px(90.0));
    assert_eq!(ar(&mut page, "vid-pct"), AspectRatio::Auto);
    assert_eq!(page.style("vid-pct").box_data.width, Size::Percent(50.0));
    // Its pictures keep their shape in it, unless the page says otherwise.
    let fit = |page: &mut Page, id: &str| page.style(id).rare.object_fit;
    assert_eq!(fit(&mut page, "vid"), ObjectFit::Contain);
    assert_eq!(fit(&mut page, "img1"), ObjectFit::Fill);
    assert_eq!(
        ar(&mut page, "cv-int"),
        AspectRatio::AutoAndRatio(10.0, 20.0)
    );
    assert_eq!(page.style("cv-int").box_data.width, Size::Auto);
    assert_eq!(page.style("cv-int").box_data.height, Size::Auto);
    assert_eq!(ar(&mut page, "cv-dec"), AspectRatio::AutoAndRatio(0.0, 1.0));
    assert_eq!(
        ar(&mut page, "cv-pct"),
        AspectRatio::AutoAndRatio(10.0, 20.0)
    );
    assert_eq!(ar(&mut page, "cv-bad"), AspectRatio::Auto);
    assert_eq!(ar(&mut page, "ifr"), AspectRatio::Auto);

    // Changing `<input type>` updates its `aspect-ratio` hint.
    page.with("inp-sub", |cx, el| cx.set_attribute(el, "type", "IMAGE"));
    page.recalc();
    assert_eq!(
        ar(&mut page, "inp-sub"),
        AspectRatio::AutoAndRatio(16.0, 9.0)
    );
}

/// `lang` says the language of the text below it, whose fonts Chinese
/// characters are in: HTML's and SVG's elements', `""` that no one says; a
/// rule wins. The document's own is the root's.
#[test]
fn lang_is_the_language_text_is_in() {
    let mut page = Page::new(
        "<!doctype html><html id=html><style>.k { -webkit-locale: \"ko\" }</style>\
         <body id=body><p id=ja lang=ja><b id=in></b><i id=none lang=''><u id=innone></u></i>\
         <b id=odd lang=' No_Language '></b></p><td id=td></td>\
         <table><tr><td id=cell lang=zh-TW></table><p id=rule class=k lang=ja></p>\
         <x-y id=custom lang=yue></x-y><bdi id=bdi lang=he dir=rtl></bdi>\
         <svg lang=zh-CN><g id=g><text id=text lang=ja></text></g><rect id=rect width=9 /></svg>\
         <math id=math lang=ja></math><p id=xml xml:lang=ja></p>",
    );
    let locale =
        |page: &mut Page, id: &str| page.style(id).font.locale.as_deref().map(str::to_owned);
    for (id, want) in [
        ("html", None),
        ("ja", Some("ja")),
        ("in", Some("ja")),
        ("none", None),
        ("innone", None),
        ("odd", Some(" No_Language ")),
        ("cell", Some("zh-TW")),
        ("rule", Some("ko")),
        ("custom", Some("yue")),
        ("bdi", Some("he")),
        ("g", Some("zh-CN")),
        ("text", Some("ja")),
        ("rect", Some("zh-CN")),
        // As Chrome.
        ("math", None),
        ("xml", None),
    ] {
        assert_eq!(locale(&mut page, id).as_deref(), want, "{id}");
    }

    // As it changes, and goes.
    page.with("ja", |cx, p| cx.set_attribute(p, "lang", "ko"));
    page.with("g", |cx, g| cx.set_attribute(g, "lang", "zh-HK"));
    page.recalc();
    assert_eq!(locale(&mut page, "in").as_deref(), Some("ko"));
    assert_eq!(locale(&mut page, "innone"), None);
    assert_eq!(locale(&mut page, "g").as_deref(), Some("zh-HK"));
    page.with("ja", |cx, p| cx.remove_attribute(p, "lang"));
    page.recalc();
    assert_eq!(locale(&mut page, "in"), None);

    // The document's (its response's, or a `<meta>`'s): what no one else
    // says.
    page.change(|cx, document| cx.set_content_language(document, Some("ja")));
    for (id, want) in [
        ("html", Some("ja")),
        ("in", Some("ja")),
        ("none", None),
        ("cell", Some("zh-TW")),
        ("math", Some("ja")),
    ] {
        assert_eq!(locale(&mut page, id).as_deref(), want, "{id}");
    }
    page.change(|cx, document| cx.set_content_language(document, None));
    assert_eq!(locale(&mut page, "html"), None);
}

/// A shadow tree's elements inherit their host's, a slotted one its slot's.
#[test]
fn a_shadow_tree_is_in_its_hosts_language() {
    let mut page = Page::with_shadows(
        "<!doctype html><div id=host lang=ja><b id=slotted></b></div>",
        &[("host", "<i id=in></i><p lang=ko><slot></slot></p>")],
    );
    assert_eq!(page.style("in").font.locale.as_deref(), Some("ja"));
    assert_eq!(page.style("slotted").font.locale.as_deref(), Some("ko"));
}
