//! Strict streaming XML 1.0 + Namespaces 1.0 parser tests.

use std::time::{Duration, Instant};

use dom::{Dom, NodeKind, NodeRoot, QualName};
use html::parser::{InScopeNamespaces, ParserHost, XmlParser, XmlParserState};

struct TestHost {
    dom: Dom,
}

impl ParserHost for TestHost {
    fn parser_dom(&mut self) -> &mut Dom {
        &mut self.dom
    }

    fn create_custom_element(
        &mut self,
        _document: &NodeRoot,
        _local: &str,
        _attributes: &[(QualName<'_>, &str)],
    ) -> Option<NodeRoot> {
        None
    }

    fn run_custom_element_reactions(&mut self) {}
}

fn parse_image(input: &str) -> (String, String) {
    let mut dom = Dom::new();
    let document = html::parser::parse_xml_image_document(&mut dom, input).expect("valid XML");
    let content_type = dom.mutate(|cx| {
        let document = document.root().get(cx.gc);
        assert!(!cx.is_html_document(document));
        cx.set_document_content_type(document, "image/svg+xml");
        cx.document_content_type(document).to_string()
    });
    (crate::harness::dump(&mut dom, &document), content_type)
}

#[test]
fn an_svg_file_becomes_a_tree_with_xmlns_and_cdata() {
    let (dump, content_type) = parse_image(
        "\u{FEFF}<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!-- before -->\n\
         <?xml-stylesheet href=\"a.css\"?>\n\
         <svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"10\">\
         <use xlink:href=\"#a\"/><text>a&amp;b&#65;<![CDATA[<c>]]>tail</text></svg>",
    );
    assert_eq!(content_type, "image/svg+xml");
    assert_eq!(
        dump,
        "\
| <!--  before  -->
| <?xml-stylesheet href=\"a.css\">
| <svg svg>
|   width=\"10\"
|   xmlns xlink=\"http://www.w3.org/1999/xlink\"
|   xmlns xmlns=\"http://www.w3.org/2000/svg\"
|   <svg use>
|     xlink href=\"#a\"
|   <svg text>
|     \"a&bA\"
|     <![CDATA[<c>]]>
|     \"tail\"
"
    );
}

#[test]
fn doctype_internal_entities_expand_and_external_skipped_in_content() {
    let (dump, _) = parse_image(
        "<?xml version=\"1.0\"?>\n\
         <!-- a comment --><?pi before?>\n\
         <!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"svg[11].dtd\" [\n\
         \t<!ATTLIST svg a CDATA \"]>\">\n\
         \t<!ENTITY ns_svg \"http://www.w3.org/2000/svg\">\n\
         \t<!ENTITY ns_svg \"not this one\">\n\
         \t<!-- ] > in a comment -->\n\
         \t<!ENTITY w '1&n;'>\n\
         \t<!ENTITY n \"0\">\n\
         \t<!ENTITY % p \"parameter\">\n\
         \t<!ENTITY ext SYSTEM \"ext.xml\">\n\
         ]>\n\
         <svg xmlns=\"&ns_svg;\" width=\"&w;\"><!-- &w; --><text>&w;&ext;<![CDATA[&w;]]></text><?pi &w;?></svg>",
    );
    assert_eq!(
        dump,
        "\
| <!--  a comment  -->
| <?pi before>
| <!DOCTYPE svg \"-//W3C//DTD SVG 1.1//EN\" \"svg[11].dtd\">
| <svg svg>
|   width=\"10\"
|   xmlns xmlns=\"http://www.w3.org/2000/svg\"
|   <!--  &w;  -->
|   <svg text>
|     \"10\"
|     <![CDATA[&w;]]>
|   <?pi &w;>
"
    );
}

#[test]
fn billion_laughs_and_circular_entities_fail_fast() {
    let mut subset = String::from("<!ENTITY l0 \"lol\">");
    for level in 1..10 {
        subset.push_str(&format!(
            "<!ENTITY l{level} \"{}\">",
            format!("&l{};", level - 1).repeat(10)
        ));
    }
    let billion_laughs = format!(
        "<!DOCTYPE svg [{subset}]><svg xmlns=\"http://www.w3.org/2000/svg\"><text>&l9;</text></svg>"
    );
    let start = Instant::now();
    let mut dom = Dom::new();
    let err =
        dom.mutate(|cx| html::parser::parse_xml_document_in(cx, &billion_laughs).unwrap_err());
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(
        err.message.contains("size limit") || err.message.contains("depth"),
        "{err}"
    );

    let circular = "<!DOCTYPE svg [<!ENTITY a \"x&b;\"><!ENTITY b \"&a;\">]><svg>&a;</svg>";
    let err = dom.mutate(|cx| html::parser::parse_xml_document_in(cx, circular).unwrap_err());
    assert!(err.message.contains("Circular"), "{err}");

    let circular_attr = "<!DOCTYPE svg [<!ENTITY a \"x&b;\"><!ENTITY b \"&a;\">]><svg v=\"&a;\"/>";
    let err = dom.mutate(|cx| html::parser::parse_xml_document_in(cx, circular_attr).unwrap_err());
    assert!(err.message.contains("Circular"), "{err}");
}

#[test]
fn many_entity_and_char_refs_coalesce_in_linear_time() {
    // Coalescing buffered text in `XmlCore` keeps 20,000 consecutive entity
    // and character references O(N) instead of O(N^2) on `DomString`.
    const REPS: usize = 20_000;
    let body = "&amp;&#x61;".repeat(REPS);
    let xml = format!("<root>{body}<child/>tail</root>");
    let start = Instant::now();
    let mut dom = Dom::new();
    let (first_len, tail) = dom.mutate(|cx| {
        let doc = html::parser::parse_xml_document_in(cx, &xml).expect("valid xml");
        let root = cx.first_child(doc).expect("root");
        let first = cx.first_child(root).expect("coalesced text");
        let child = cx.next_sibling(first).expect("child");
        let after = cx.next_sibling(child).expect("tail text");
        (
            cx.text_data(first).expect("text data").borrow().len(),
            cx.text_data(after).expect("tail data").borrow().to_string(),
        )
    });
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "elapsed: {:?}",
        start.elapsed()
    );
    assert_eq!(first_len, REPS * 2);
    assert_eq!(tail, "tail");
}

#[test]
fn xml_pending_text_flushes_at_fragment_eof_and_streaming_boundaries() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(false);
        let in_scope = InScopeNamespaces {
            default_namespace: None,
            prefixes: Vec::new(),
        };
        let frag =
            html::parser::parse_xml_fragment_in(cx, doc, &in_scope, "hello &amp; &#x77;orld")
                .expect("valid text-only XML fragment");
        let text = cx
            .first_child(frag)
            .expect("trailing fragment text flushed");
        assert_eq!(cx.data(text).unwrap().to_str(), "hello & world");
        assert!(cx.next_sibling(text).is_none());
    });

    // Streaming chunks must flush buffered text before returning `NeedsInput`,
    // so incremental DOM readers see text before the closing tag arrives.
    let mut dom = Dom::new();
    let doc_root = dom.mutate(|cx| cx.root(cx.create_document(false)));
    let mut parser = XmlParser::<TestHost>::new(&dom, &doc_root);
    let mut host = Box::new(TestHost { dom });
    parser.push("<root>hello &amp; world");
    let (state, back) = parser.resume(host);
    host = back;
    assert!(matches!(state, XmlParserState::NeedsInput));
    host.dom.read(|cx| {
        let doc = doc_root.get(cx.gc);
        let root = cx.first_child(doc).expect("root");
        let text = cx.first_child(root).expect("flushed streaming text");
        // Trailing 2 bytes (`ld`) are retained until more input rules out `]]>`.
        assert_eq!(cx.data(text).unwrap().to_str(), "hello & wor");
    });

    parser.push("</root>");
    let (state, back) = parser.finish(host);
    host = back;
    assert!(matches!(state, XmlParserState::Finished));
    host.dom.read(|cx| {
        let doc = doc_root.get(cx.gc);
        let root = cx.first_child(doc).expect("root");
        let text = cx.first_child(root).expect("complete text");
        assert_eq!(cx.data(text).unwrap().to_str(), "hello & world");
        assert!(cx.next_sibling(text).is_none());
    });
    drop(parser);
    drop(doc_root);
    drop(host);
}

#[test]
fn malformed_svg_image_returns_none() {
    let mut dom = Dom::new();
    assert!(
        html::parser::parse_xml_image_document(
            &mut dom,
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><g><rect/></svg>"
        )
        .is_none()
    );
    assert!(
        html::parser::parse_xml_image_document(
            &mut dom,
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><g>"
        )
        .is_none()
    );

    // An element without an SVG namespace declaration stays in no namespace.
    let document = html::parser::parse_xml_image_document(&mut dom, "<svg/>").unwrap();
    dom.read(|cx| {
        let root = cx.first_child(document.root().get(cx.gc)).unwrap();
        let namespace = cx.element_name(root).unwrap().namespace;
        assert_eq!(&*dom::names::get(namespace), "");
    });
}

#[test]
fn xhtml_public_ids_enable_html_named_entities_and_plain_xml_rejects_them() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        // Without an XHTML DOCTYPE public ID, `&times;` and `&nbsp;` are errors.
        assert!(html::parser::parse_xml_document_in(cx, "<foo>&times;</foo>").is_err());
        assert!(
            html::parser::parse_xml_document_in(
                cx,
                "<!DOCTYPE html PUBLIC \"-//CUSTOM//DTD FOO//EN\" \"foo.dtd\"><foo>&nbsp;</foo>"
            )
            .is_err()
        );

        // With any of the 9 HTML §13.3 XHTML/MathML public IDs, HTML entities work.
        let xhtml = "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\" \
                     \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd\">\
                     <html xmlns=\"http://www.w3.org/1999/xhtml\"><body>&times;&nbsp;&copy;</body></html>";
        let doc = html::parser::parse_xml_document_in(cx, xhtml).expect("XHTML entities");
        let html_el = cx.first_child(doc).and_then(|dt| cx.next_sibling(dt)).unwrap();
        let body = cx.first_child(html_el).unwrap();
        let text = cx.first_child(body).unwrap();
        assert_eq!(cx.data(text).unwrap().to_str(), "\u{00D7}\u{00A0}\u{00A9}");
    });
}

#[test]
fn strict_xml_and_namespaces_errors_match_domparser_wpt_cases() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        for bad in [
            "",
            "   \n\t ",
            "plain text",
            "<a/>trailing",
            "leading<a/>",
            "<a/><b/>",
            "<a><b></a>",
            "<a>unclosed",
            "<?xml version=\"1.0\"<a/>",
            " <?xml version=\"1.0\"?><a/>",
            "<?XML version=\"1.0\"?><a/>",
            "<?xml version=\"2.0\"?><a/>",
            "<?xml encoding=\"UTF-8\" version=\"1.0\"?><a/>",
            "<a attr=\"unterminated/>",
            "<a x=\"1\" x=\"2\"/>",
            "<a><!-- bad -- comment --></a>",
            "<a><!-- bad ---></a>",
            "<a>&undeclared;</a>",
            "<a>\u{000B}</a>",
            "<a>\u{000C}</a>",
            "<a>&#0;</a>",
            "<a>&#xFFFE;</a>",
            "<a>]]></a>",
            "<a x=\"1<2\"/>",
            "<a x=\"1\"y=\"2\"/>",
            // WPT DOMParser-parseFromString-xml-parsererror.html cases:
            "<span x:test=\"testing\">1</span>",
            "< span>2</span>",
            "<span :test=\"testing\">3</span>",
            "<span><em>4</span></em>",
            "<span>5",
            "6</span>",
            "<span>7< /span>",
            "<span>8</ span>",
            "<span novalue>9</span>",
            "<span =\"noattr\">10</span>",
            "<span ::=\"test\">11</span>",
            "<span xmlns:=\"urn:x-test:test\">12</span>",
            "<span xmlns:xmlns=\"\">13</span>",
            "<span data-test=testing>14</span>",
            "15<span",
            "<8:test xmlns:8=\"urn:x-test:test\">16</8:test>",
            "<span xmlns:p1 xmlns:p2=\"urn:x-test:test\"/>",
            // Namespaces in XML 1.0 strict rules:
            "<a xmlns:p=\"\"/>",
            "<a xmlns:p=\"http://www.w3.org/2000/xmlns/\"/>",
            "<a xmlns:p=\"http://www.w3.org/XML/1998/namespace\"/>",
            "<a xmlns:xml=\"urn:wrong\"/>",
            "<a xmlns=\"http://www.w3.org/2000/xmlns/\"/>",
            "<a xmlns=\"http://www.w3.org/XML/1998/namespace\"/>",
            "<xmlns:a/>",
            "<a xmlns:p=\"urn:x\" xmlns:q=\"urn:x\" p:k=\"1\" q:k=\"2\"/>",
            "<![CDATA[top]]><a/>",
            "<?a:b data?><a/>",
            "<!DOCTYPE a><!DOCTYPE a><a/>",
        ] {
            assert!(
                html::parser::parse_xml_document_in(cx, bad).is_err(),
                "expected fatal XML error for: {bad:?}"
            );
            assert!(
                html::parser::parse_xml_document_checked_in(cx, bad).is_none(),
                "expected None for checked XML: {bad:?}"
            );
        }
    });
}

#[test]
fn streaming_xml_parser_byte_by_byte_matches_oneshot_and_pauses_only_on_html_and_svg_scripts() {
    let doc_src = "\u{FEFF}<?xml version=\"1.0\"?>\r\n\
        <html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:svg=\"http://www.w3.org/2000/svg\" xmlns:other=\"urn:other\">\r\n\
        <head><script>a = 1;</script></head>\r\n\
        <body>\r\n\
        <other:script>not a browser script</other:script>\r\n\
        <svg:svg><svg:script><![CDATA[b = 2;]]></svg:script><svg:script href=\"ext.js\"/></svg:svg>\r\n\
        <template><p>inside template</p></template>\r\n\
        </body></html>";

    let mut dom = Dom::new();
    let doc_root = dom.mutate(|cx| cx.root(cx.create_document(false)));
    let mut parser = XmlParser::<TestHost>::new(&dom, &doc_root);
    let mut host = Box::new(TestHost { dom });
    let mut paused_scripts: Vec<(String, String)> = Vec::new();

    // Feed 1 UTF-8 char at a time to stress every chunk boundary.
    for ch in doc_src.chars() {
        let mut buf = [0u8; 4];
        parser.push(ch.encode_utf8(&mut buf));
        loop {
            let (state, back) = parser.resume(host);
            host = back;
            match state {
                XmlParserState::NeedsInput => break,
                XmlParserState::Script { element, .. } => {
                    let info = host.dom.read(|cx| {
                        let el = element.root().get(cx.gc);
                        let name = cx.element_name(el).unwrap();
                        (
                            dom::names::get(name.namespace).to_string(),
                            dom::names::get(name.local).to_string(),
                        )
                    });
                    paused_scripts.push(info);
                }
                XmlParserState::Error(err) => panic!("unexpected XML error: {err}"),
                XmlParserState::Finished => break,
            }
        }
    }
    loop {
        let (state, back) = parser.finish(host);
        host = back;
        match state {
            XmlParserState::Finished => break,
            XmlParserState::Script { element, .. } => {
                let info = host.dom.read(|cx| {
                    let el = element.root().get(cx.gc);
                    let name = cx.element_name(el).unwrap();
                    (
                        dom::names::get(name.namespace).to_string(),
                        dom::names::get(name.local).to_string(),
                    )
                });
                paused_scripts.push(info);
            }
            XmlParserState::Error(err) => panic!("unexpected XML error at EOF: {err}"),
            XmlParserState::NeedsInput => panic!("NeedsInput after finish"),
        }
    }

    assert_eq!(
        paused_scripts,
        vec![
            (
                "http://www.w3.org/1999/xhtml".to_owned(),
                "script".to_owned()
            ),
            ("http://www.w3.org/2000/svg".to_owned(), "script".to_owned()),
            ("http://www.w3.org/2000/svg".to_owned(), "script".to_owned()),
        ]
    );

    // Verify `<template>` children landed inside `template_content`.
    host.dom.read(|cx| {
        let doc = doc_root.get(cx.gc);
        let html = cx.first_child(doc).unwrap();
        let body = cx.last_child(html).unwrap();
        let mut cursor = cx.first_child(body);
        let mut found_template = false;
        while let Some(node) = cursor {
            if cx.kind(node) == NodeKind::Element
                && cx
                    .element_name(node)
                    .is_some_and(|n| &*dom::names::get(n.local) == "template")
            {
                found_template = true;
                assert!(
                    cx.first_child(node).is_none(),
                    "template has no direct children"
                );
                let content = cx
                    .template_content(node)
                    .expect("template content fragment");
                let p = cx.first_child(content).expect("p inside template content");
                assert_eq!(&*dom::names::get(cx.element_name(p).unwrap().local), "p");
            }
            cursor = cx.next_sibling(node);
        }
        assert!(found_template);
    });
    // Drop roots held by the parser and test before `host.dom` is dropped.
    drop(parser);
    drop(doc_root);
    drop(host);
}

#[test]
fn xml_fragment_inherits_in_scope_namespaces() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(false);
        let in_scope = InScopeNamespaces {
            default_namespace: Some("http://www.w3.org/1999/xhtml".to_owned()),
            prefixes: vec![("s".to_owned(), "http://www.w3.org/2000/svg".to_owned())],
        };
        let frag = html::parser::parse_xml_fragment_in(cx, doc, &in_scope, "hello<span/><s:rect/>")
            .expect("valid XML fragment");
        let first = cx.first_child(frag).unwrap();
        assert_eq!(cx.data(first).unwrap().to_str(), "hello");
        let span = cx.next_sibling(first).unwrap();
        assert_eq!(
            &*dom::names::get(cx.element_name(span).unwrap().namespace),
            "http://www.w3.org/1999/xhtml"
        );
        let rect = cx.next_sibling(span).unwrap();
        assert_eq!(
            &*dom::names::get(cx.element_name(rect).unwrap().namespace),
            "http://www.w3.org/2000/svg"
        );
        assert_eq!(
            &*dom::names::get(cx.element_name(rect).unwrap().local),
            "rect"
        );

        // Undeclared prefix or DOCTYPE in fragment fails.
        assert!(html::parser::parse_xml_fragment_in(cx, doc, &in_scope, "<u:x/>").is_err());
        assert!(
            html::parser::parse_xml_fragment_in(cx, doc, &in_scope, "<!DOCTYPE a><a/>").is_err()
        );
    });
}

#[test]
fn attribute_whitespace_normalization_preserves_char_refs() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let doc = html::parser::parse_xml_document_in(
            cx,
            "<a literal=\"x\ty\r\nz\" charref=\"x&#9;y&#10;z&#13;w\"/>",
        )
        .unwrap();
        let root = cx.first_child(doc).unwrap();
        assert_eq!(
            cx.get_attribute_ns(root, None, "literal").unwrap().to_str(),
            "x y z"
        );
        assert_eq!(
            cx.get_attribute_ns(root, None, "charref").unwrap().to_str(),
            "x\ty\nz\rw"
        );
    });
}

#[test]
fn xml_declaration_encoding_extracts_label() {
    assert_eq!(
        html::parser::xml_declaration_encoding(
            b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><a/>"
        )
        .as_deref(),
        Some("ISO-8859-1")
    );
    assert_eq!(
        html::parser::xml_declaration_encoding(
            b"\xEF\xBB\xBF<?xml version='1.0' encoding = 'shift_jis' ?><a/>"
        )
        .as_deref(),
        Some("shift_jis")
    );
    assert_eq!(
        html::parser::xml_declaration_encoding(b"<?xml version=\"1.0\"?><a/>"),
        None
    );
    assert_eq!(
        html::parser::xml_declaration_encoding(b" <?xml version=\"1.0\" encoding=\"latin1\"?><a/>"),
        None
    );
    assert_eq!(
        html::parser::xml_declaration_encoding(b"<?xml version=\"1.0\" encoding=\"latin1\""),
        None
    );
}

#[test]
fn serialize_xml_document_handles_namespaces_escaping_pi_and_doctype() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(false);
        let dt = cx.create_doctype(doc, "root", "-//TEST//EN", "http://example.test/r.dtd");
        cx.append_child(doc, dt).unwrap();
        let pi = cx.create_processing_instruction(doc, "pi", "k=\"v\"");
        cx.append_child(doc, pi).unwrap();
        let root = cx.create_element(
            doc,
            dom::QualName {
                namespace: Some("http://example.test/ns"),
                prefix: None,
                local: "root",
            },
        );
        cx.set_attribute(root, "attr", "a&b<c>\"d\"\t\n\r");
        cx.append_child(doc, root).unwrap();
        let plain = cx.create_element(doc, dom::QualName::local("plain"));
        let txt = cx.create_text(doc, "1<2&3>4\r5");
        cx.append_child(plain, txt).unwrap();
        cx.append_child(root, plain).unwrap();
        let prefixed = cx.create_element(
            doc,
            dom::QualName {
                namespace: Some("http://other.test/p"),
                prefix: Some("p"),
                local: "item",
            },
        );
        cx.append_child(root, prefixed).unwrap();
        assert_eq!(
            html::parser::serialize_xml_document(cx, doc),
            "<!DOCTYPE root PUBLIC \"-//TEST//EN\" \"http://example.test/r.dtd\">\
             <?pi k=\"v\"?>\
             <root xmlns=\"http://example.test/ns\" attr=\"a&amp;b&lt;c&gt;&quot;d&quot;&#9;&#10;&#13;\">\
             <plain xmlns=\"\">1&lt;2&amp;3&gt;4&#13;5</plain>\
             <p:item xmlns:p=\"http://other.test/p\"/>\
             </root>"
        );
    });
}

#[test]
fn serialize_xml_edge_cases_prefix_fixup_template_html_void_and_well_formed_errors() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(false);

        // 1) Shadowed prefix rebinding on a child element must generate `ns1`
        //    rather than reusing the rebound prefix `p`.
        let parent = cx.create_element(
            doc,
            dom::QualName {
                namespace: Some("urn:a"),
                prefix: Some("p"),
                local: "outer",
            },
        );
        cx.set_attribute_ns(
            parent,
            dom::QualName {
                namespace: Some("http://www.w3.org/2000/xmlns/"),
                prefix: Some("xmlns"),
                local: "p",
            },
            "urn:a",
        );
        let child = cx.create_element(
            doc,
            dom::QualName {
                namespace: Some("urn:a"),
                prefix: Some("p"),
                local: "inner",
            },
        );
        cx.set_attribute_ns(
            child,
            dom::QualName {
                namespace: Some("http://www.w3.org/2000/xmlns/"),
                prefix: Some("xmlns"),
                local: "p",
            },
            "urn:b",
        );
        cx.append_child(parent, child).unwrap();
        assert_eq!(
            html::parser::serialize_xml_node(cx, parent, false).unwrap(),
            "<p:outer xmlns:p=\"urn:a\"><ns1:inner xmlns:ns1=\"urn:a\" xmlns:p=\"urn:b\"/></p:outer>"
        );

        // 2) Preferred prefix preserves element's own bound prefix when multiple
        //    prefixes map to the same URI.
        let multi = cx.create_element(
            doc,
            dom::QualName {
                namespace: Some("urn:same"),
                prefix: Some("a"),
                local: "el",
            },
        );
        cx.set_attribute_ns(
            multi,
            dom::QualName {
                namespace: Some("http://www.w3.org/2000/xmlns/"),
                prefix: Some("xmlns"),
                local: "a",
            },
            "urn:same",
        );
        cx.set_attribute_ns(
            multi,
            dom::QualName {
                namespace: Some("http://www.w3.org/2000/xmlns/"),
                prefix: Some("xmlns"),
                local: "b",
            },
            "urn:same",
        );
        assert_eq!(
            html::parser::serialize_xml_node(cx, multi, false).unwrap(),
            "<a:el xmlns:a=\"urn:same\" xmlns:b=\"urn:same\"/>"
        );

        // 3) HTML void element uses ` />`, non-void uses `></tag>`, `<template>`
        //    serializes its template content, non-HTML uses `/>`.
        let wrap = cx.create_element(doc, dom::QualName::html("div"));
        let br = cx.create_element(doc, dom::QualName::html("br"));
        let span = cx.create_element(doc, dom::QualName::html("span"));
        let tmpl = cx.create_element(doc, dom::QualName::html("template"));
        let tmpl_p = cx.create_element(doc, dom::QualName::html("p"));
        let tmpl_txt = cx.create_text(doc, "hi");
        cx.append_child(tmpl_p, tmpl_txt).unwrap();
        cx.append_child(cx.template_content(tmpl).unwrap(), tmpl_p)
            .unwrap();
        cx.append_child(wrap, br).unwrap();
        cx.append_child(wrap, span).unwrap();
        cx.append_child(wrap, tmpl).unwrap();
        assert_eq!(
            html::parser::serialize_xml_node(cx, wrap, true).unwrap(),
            "<div xmlns=\"http://www.w3.org/1999/xhtml\"><br /><span></span><template><p>hi</p></template></div>"
        );
        assert_eq!(
            html::parser::serialize_xml_children(cx, tmpl, true).unwrap(),
            "<p xmlns=\"http://www.w3.org/1999/xhtml\">hi</p>"
        );

        // 4) `require_well_formed = true` rejects invalid comments, CDATA,
        //    NUL text, and empty documents, while `false` succeeds.
        let bad_comment = cx.create_comment(doc, "a--b");
        assert!(html::parser::serialize_xml_node(cx, bad_comment, true).is_err());
        assert_eq!(
            html::parser::serialize_xml_node(cx, bad_comment, false).unwrap(),
            "<!--a--b-->"
        );
        let trailing_dash = cx.create_comment(doc, "end-");
        assert!(html::parser::serialize_xml_node(cx, trailing_dash, true).is_err());

        let bad_text = cx.create_text(doc, "a\x00b");
        assert!(html::parser::serialize_xml_node(cx, bad_text, true).is_err());

        let empty_doc = cx.create_document(false);
        assert!(html::parser::serialize_xml_node(cx, empty_doc, true).is_err());
        assert_eq!(
            html::parser::serialize_xml_node(cx, empty_doc, false).unwrap(),
            ""
        );

        // 5) Attribute in an undeclared non-XML namespace generates `ns1:` and
        //    `Attr` nodes serialize to `""`.
        let attr_el = cx.create_element(doc, dom::QualName::local("x"));
        cx.set_attribute_ns(
            attr_el,
            dom::QualName {
                namespace: Some("urn:attr"),
                prefix: Some("q"),
                local: "k",
            },
            "v",
        );
        assert_eq!(
            html::parser::serialize_xml_node(cx, attr_el, false).unwrap(),
            "<x xmlns:ns1=\"urn:attr\" ns1:k=\"v\"/>"
        );
        let attr_node = cx.create_attr(doc, dom::QualName::local("k"), "v");
        assert_eq!(
            html::parser::serialize_xml_node(cx, attr_node, false).unwrap(),
            ""
        );
    });
}
