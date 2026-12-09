//! The XML parser: SVG files into the DOM, with xml5ever, the entities a
//! DOCTYPE declares expanded first (as libxml2, Chrome's, does).

use std::time::{Duration, Instant};

use dom::Dom;

/// The tree of `input` parsed as an SVG file, in html5lib's format (an SVG
/// element as `<svg name>`, an attribute's namespace before its name), and
/// the document's content type, as an SVG image's document is given it.
/// No HTML document: an element's names are as written.
fn parse(input: &str) -> (String, String) {
    let mut dom = Dom::new();
    let document = html::parser::parse_xml_document(&mut dom, input);
    let content_type = dom.mutate(|cx| {
        let document = document.root().get(cx.gc);
        assert!(!cx.is_html_document(document));
        cx.set_document_content_type(document, "image/svg+xml");
        cx.document_content_type(document).to_string()
    });
    (crate::harness::dump(&mut dom, &document), content_type)
}

#[test]
fn an_svg_file_becomes_a_tree() {
    let (dump, content_type) = parse(
        "\u{FEFF}<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!-- before -->\n\
         <?xml-stylesheet href=\"a.css\"?>\n\
         <svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"10\">\
         <use xlink:href=\"#a\"/><text>a&amp;b&#65;<![CDATA[<c>]]></text></svg>",
    );
    assert_eq!(content_type, "image/svg+xml");
    // No byte order mark, no node for the XML declaration; the namespaces
    // as declared, the declarations themselves not kept as attributes
    // (libxml2 keeps them; a document an image is made of is script's to
    // see no more than xml5ever's); a CDATA section as text (xml5ever makes
    // no nodes of them).
    assert_eq!(
        dump,
        "\
| <!--  before  -->
| <?xml-stylesheet href=\"a.css\">
| <svg svg>
|   width=\"10\"
|   <svg use>
|     xlink href=\"#a\"
|   <svg text>
|     \"a&bA<c>\"
"
    );
}

/// A DOCTYPE's general entities, as Illustrator writes them (the SVG
/// namespace as one), expanded in content and attribute values, in each
/// other, not in comments, CDATA sections or processing instructions; the
/// internal subset gone from the DOCTYPE. External and parameter entities,
/// and undeclared ones, are left as they are; the first declaration wins.
#[test]
fn a_doctypes_entities_are_expanded() {
    let (dump, _) = parse(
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
         <svg xmlns=\"&ns_svg;\" width=\"&w;\"><!-- &w; --><text>&w;&ext;&p;<![CDATA[&w;]]></text><?pi &w;?></svg>",
    );
    assert_eq!(
        dump,
        "\
| <!--  a comment  -->
| <?pi before>
| <!DOCTYPE svg \"-//W3C//DTD SVG 1.1//EN\" \"svg[11].dtd\">
| <svg svg>
|   width=\"10\"
|   <!--  &w;  -->
|   <svg text>
|     \"10&ext;&p;&w;\"
|   <?pi &w;>
"
    );
}

/// An entity made of ten of another, ten levels deep ("billion laughs"),
/// stops expanding when its expansion grows too big, rather than taking
/// gigabytes: the rest of the references are left as they are.
#[test]
fn entities_stop_expanding_when_too_big() {
    let mut subset = String::from("<!ENTITY l0 \"lol\">");
    for level in 1..10 {
        subset.push_str(&format!(
            "<!ENTITY l{level} \"{}\">",
            format!("&l{};", level - 1).repeat(10)
        ));
    }
    let input = format!(
        "<!DOCTYPE svg [{subset}]><svg xmlns=\"http://www.w3.org/2000/svg\"><text>&l9;</text></svg>"
    );
    let start = Instant::now();
    let (dump, _) = parse(&input);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(dump.len() < 4 << 20, "{} bytes", dump.len());
    assert!(dump.contains("lollol"), "some of it expanded");
    assert!(dump.contains("&l"), "the rest left as references");
}

/// Malformed XML is parsed as xml5ever recovers it (Chrome breaks the image
/// at the first error): a missing end tag, an end tag of another element.
#[test]
fn malformed_xml_is_recovered() {
    let (dump, _) = parse("<svg xmlns=\"http://www.w3.org/2000/svg\"><g><rect/></svg><circle/>");
    assert!(
        dump.starts_with("| <svg svg>\n|   <svg g>\n|     <svg rect>\n"),
        "{dump}"
    );
    // An element out of the SVG namespace is in none.
    let mut dom = Dom::new();
    let document = html::parser::parse_xml_document(&mut dom, "<svg/>");
    dom.read(|cx| {
        let root = cx.first_child(document.root().get(cx.gc)).unwrap();
        let namespace = cx.element_name(root).unwrap().namespace;
        assert_eq!(&*dom::names::get(namespace), "");
    });
}

/// An entity that refers to itself, or to one that refers back, stops
/// expanding some levels down rather than for ever.
#[test]
fn entities_referring_to_themselves_stop() {
    let (dump, _) = parse(
        "<!DOCTYPE svg [<!ENTITY a \"x&b;\"><!ENTITY b \"&a;\">]>\
         <svg xmlns=\"http://www.w3.org/2000/svg\"><text>&a;</text></svg>",
    );
    assert!(dump.contains("xxxx"), "{dump}");
    assert!(dump.contains("&"), "the last reference left as it is");
    assert!(dump.len() < 1000, "{} bytes", dump.len());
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
fn parse_xml_document_checked_accepts_well_formed_and_rejects_malformed() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let doc = html::parser::parse_xml_document_checked_in(
            cx,
            "\u{FEFF}<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- c --><root a=\"1\"><child>x &amp; y</child><br/></root>\n",
        )
        .expect("well-formed XML");
        assert!(!cx.is_html_document(doc));
        assert!(cx.is_xml_document_interface(doc));
        let serialized = html::parser::serialize_xml_document(cx, doc);
        assert_eq!(
            serialized,
            "<!-- c --><root a=\"1\"><child>x &amp; y</child><br/></root>"
        );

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
            "<a attr=\"unterminated/>",
            "<a x=\"1\" x=\"2\"/>",
            "<a><!-- bad -- comment --></a>",
            "<a>&undeclared;</a>",
            "<a>\u{000B}</a>",
            "<a x=\"1<2\"/>",
            "<a x=\"1\"y=\"2\"/>",
        ] {
            assert!(
                html::parser::parse_xml_document_checked_in(cx, bad).is_none(),
                "expected None for malformed XML: {bad:?}"
            );
        }
    });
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
