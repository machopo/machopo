//! Editability from the DOM: the nearest HTML element whose
//! `contenteditable` isn't inherit decides, through the nodes a parent's
//! editability reaches (an HTML element, an `<svg>`, a `<math>`, a node
//! that isn't an element under an HTML element); an editing host is the
//! outermost editable element of its run; what a caret can't be in.

use dom::{ContentEditable, QualName};

const SVG: &str = "http://www.w3.org/2000/svg";

#[test]
fn editability_reaches_through_the_tree() {
    let mut dom = dom::Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(true);
        let element = |name: QualName<'_>, parent| {
            let element = cx.create_element(doc, name);
            cx.append_child(parent, element).unwrap();
            element
        };
        let host = cx.create_element(doc, QualName::html("div"));
        cx.append_child(doc, host).unwrap();
        cx.set_attribute(host, "contenteditable", "");
        let text = cx.create_text(doc, "x");
        cx.append_child(host, text).unwrap();
        let comment = cx.create_comment(doc, "c");
        cx.append_child(host, comment).unwrap();
        let svg = element(
            QualName {
                namespace: Some(SVG),
                prefix: None,
                local: "svg",
            },
            host,
        );
        let g = element(
            QualName {
                namespace: Some(SVG),
                prefix: None,
                local: "g",
            },
            svg,
        );
        let svg_text = cx.create_text(doc, "in svg");
        cx.append_child(svg, svg_text).unwrap();
        let off = element(QualName::html("b"), host);
        cx.set_attribute(off, "contenteditable", "false");
        let off_text = cx.create_text(doc, "y");
        cx.append_child(off, off_text).unwrap();
        let inner = element(QualName::html("i"), off);
        cx.set_attribute(inner, "contenteditable", "TRUE");
        let span = element(QualName::html("span"), inner);
        assert_eq!(
            [
                host, text, comment, svg, g, svg_text, off, off_text, inner, span
            ]
            .map(|node| cx.is_editable(node)),
            [
                true, true, true, true, false, false, false, false, true, true
            ]
        );
        assert!(!cx.is_editable(doc));
        assert_eq!(cx.content_editable(inner), Some(ContentEditable::True));
        assert_eq!(cx.content_editable(svg), None);
        assert_eq!(cx.content_editable(span), Some(ContentEditable::Inherit));
        assert_eq!(
            [host, svg, off, inner, span].map(|node| cx.is_editing_host(node)),
            [true, false, false, true, false]
        );
        // The outermost of each run: an inner one's, past one not
        // editable; a text's by its parent.
        let host_of = |node| cx.editing_host_of(node);
        assert!(host_of(text).is_some_and(|found| dom::NodeRef::ptr_eq(found, host)));
        assert!(host_of(svg).is_some_and(|found| dom::NodeRef::ptr_eq(found, host)));
        assert!(host_of(span).is_some_and(|found| dom::NodeRef::ptr_eq(found, inner)));
        assert!(host_of(off_text).is_none());
        assert!(host_of(g).is_none());
        // A host inside an editable element is the outer one's.
        let outer = cx.create_element(doc, QualName::html("section"));
        cx.set_attribute(outer, "contenteditable", "plaintext-only");
        cx.append_child(outer, host).unwrap();
        assert!(!cx.is_editing_host(host));
        assert!(host_of(text).is_some_and(|found| dom::NodeRef::ptr_eq(found, outer)));
    });
}

#[test]
fn a_caret_isnt_in_what_ignores_content() {
    let mut dom = dom::Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(true);
        for (name, ignores) in [
            ("img", true),
            ("input", true),
            ("hr", true),
            ("textarea", true),
            ("div", false),
            ("table", false),
        ] {
            let element = cx.create_element(doc, QualName::html(name));
            assert_eq!(cx.editing_ignores_content(element), ignores, "{name}");
        }
        let svg_img = cx.create_element(
            doc,
            QualName {
                namespace: Some(SVG),
                prefix: None,
                local: "img",
            },
        );
        assert!(!cx.editing_ignores_content(svg_img));
    });
}

#[test]
fn fast_flags_track_id_inline_style_dir_and_contenteditable() {
    let mut dom = dom::Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(true);
        assert!(!cx.has_seen_content_editable());
        assert!(!cx.has_seen_dir());

        let plain = cx.create_html_element_with_attributes(
            doc,
            dom::names::local::DIV,
            &[(dom::names::CLASS, "card")],
        );
        assert!(cx.attribute_value_by_id(plain, dom::names::ID).is_none());
        assert!(cx.inline_style(plain).is_none());
        assert_eq!(cx.content_editable(plain), Some(ContentEditable::Inherit));
        assert!(!cx.is_editable(plain));

        // Parser fast path sets HAS_ID, HAS_STYLE_ATTRIBUTE and EDITING_SEEN.
        let parsed = cx.create_html_element_with_attributes(
            doc,
            dom::names::local::DIV,
            &[
                (dom::names::ID, "p1"),
                (dom::names::local::STYLE, "color: red"),
                (dom::names::local::CONTENTEDITABLE, "true"),
            ],
        );
        assert!(cx.has_seen_content_editable());
        assert_eq!(
            cx.attribute_value_by_id(parsed, dom::names::ID)
                .map(|v| v.borrow().to_str().into_owned()),
            Some("p1".to_owned())
        );
        assert_eq!(
            cx.inline_style(parsed).unwrap().property_value("color"),
            "red"
        );
        assert_eq!(cx.content_editable(parsed), Some(ContentEditable::True));
        assert!(cx.is_editable(parsed));

        // CSSOM inline style without prior `style` attribute: `for_each_attribute_local`
        // reports `STYLE` while `STYLE_ATTRIBUTE_DIRTY` is set without synchronizing,
        // then remove & re-add.
        let mut block = (*cx.take_inline_style(plain)).clone();
        block.set_property("color", "blue", "");
        cx.set_inline_style(plain, std::sync::Arc::new(block));
        let mut attrs = Vec::new();
        cx.for_each_attribute_local(plain, |local| attrs.push(local));
        assert!(attrs.contains(&dom::names::local::STYLE));
        assert_eq!(
            cx.inline_style(plain).unwrap().property_value("color"),
            "blue"
        );
        cx.remove_attribute(plain, "style");
        assert!(cx.inline_style(plain).is_none());
        cx.set_attribute(plain, "style", "color: green");
        assert_eq!(
            cx.inline_style(plain).unwrap().property_value("color"),
            "green"
        );

        // `clone_node` preserves HAS_ID and HAS_STYLE_ATTRIBUTE.
        let cloned = cx.clone_node(parsed, None, false);
        assert_eq!(
            cx.attribute_value_by_id(cloned, dom::names::ID)
                .map(|v| v.borrow().to_str().into_owned()),
            Some("p1".to_owned())
        );
        assert_eq!(
            cx.inline_style(cloned).unwrap().property_value("color"),
            "red"
        );

        // `<bdi>` creation sets `has_seen_dir`.
        let bdi = cx.create_element(doc, QualName::html("bdi"));
        assert!(cx.has_seen_dir());
        assert!(cx.is_dir_auto(bdi));
    });

    // Separate DOM: `dir` attribute alone sets `has_seen_dir`.
    let mut dom2 = dom::Dom::new();
    dom2.mutate(|cx| {
        let doc = cx.create_document(true);
        assert!(!cx.has_seen_dir());
        let div = cx.create_element(doc, QualName::html("div"));
        cx.set_attribute(div, "dir", "rtl");
        assert!(cx.has_seen_dir());
    });
}
