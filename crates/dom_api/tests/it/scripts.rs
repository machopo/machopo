//! "Prepare the script element" for a wasm document's parser's script
//! (`prepare_wasm_script`): its request carries what its document's
//! Content Security Policy asks of it, its element's nonce and that the
//! parser inserted it, as a JS document's script's does.

use dom::{Dom, QualName, ScriptFlags};
use dom_api::Prepared;
use site::csp::FetchMetadata;

#[test]
fn a_wasm_scripts_request_carries_its_nonce_and_the_parsers_mark() {
    let mut dom = Dom::new();
    let request = dom.mutate(|cx| {
        let document = cx.create_document(true);
        cx.create_window(document);
        cx.set_document_url(document, "https://example.test/dir/");
        let html = cx.create_element(document, QualName::html("html"));
        cx.append_child(document, html).unwrap();
        let script = cx.create_element(document, QualName::html("script"));
        for (name, value) in [
            ("type", "application/wasm"),
            ("src", "page.wasm"),
            ("nonce", "abc"),
        ] {
            cx.set_attribute(script, name, value);
        }
        cx.set_script_flags(
            script,
            ScriptFlags {
                parser_inserted: true,
                ..ScriptFlags::default()
            },
        );
        cx.append_child(html, script).unwrap();
        match dom_api::prepare_wasm_script(cx, script) {
            Prepared::Wasm(request) => request,
            _ => panic!("a wasm script's request"),
        }
    });
    assert_eq!(request.url, "https://example.test/dir/page.wasm");
    assert_eq!(
        request.metadata,
        FetchMetadata {
            nonce: "abc".into(),
            parser_inserted: true,
            integrity: Vec::new(),
        }
    );
}
