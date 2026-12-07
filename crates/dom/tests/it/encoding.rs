//! Document character encoding storage, cloning, `<base href>` cache
//! invalidation, `resolve_url`, and `resolve_context_url`.

use dom::Dom;
use url::Url;

#[test]
fn resolve_url_and_base_href_follow_document_encoding() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(true);
        cx.set_document_url(doc, "https://example.com/dir/page.html");
        assert_eq!(cx.document_encoding(doc), encoding_rs::UTF_8);
        assert_eq!(cx.document_character_set(doc).to_str(), "UTF-8");

        // Warm the cached base URL while UTF-8, with a `<base href>` query.
        let html = cx.create_element(doc, dom::QualName::html("html"));
        let base = cx.create_element(doc, dom::QualName::html("base"));
        cx.set_attribute(base, "href", "https://example.com/sub/?k=é");
        cx.append_child(doc, html).unwrap();
        cx.append_child(html, base).unwrap();
        assert_eq!(
            cx.document_base_url(doc).unwrap().as_str(),
            "https://example.com/sub/?k=%C3%A9"
        );
        assert_eq!(
            cx.resolve_url(doc, "?q=é#é").unwrap().as_str(),
            "https://example.com/sub/?q=%C3%A9#%C3%A9"
        );

        // Changing encoding invalidates the cached `<base href>` as well.
        cx.set_document_encoding(doc, encoding_rs::WINDOWS_1252);
        assert_eq!(cx.document_character_set(doc).to_str(), "windows-1252");
        assert_eq!(
            cx.document_base_url(doc).unwrap().as_str(),
            "https://example.com/sub/?k=%E9"
        );
        assert_eq!(
            cx.resolve_url(doc, "?q=é#é").unwrap().as_str(),
            "https://example.com/sub/?q=%E9#%C3%A9"
        );

        // `about:blank` base URL resolves `<base href>` with document encoding too.
        let blank = cx.create_document(true);
        cx.set_document_url(blank, "about:blank");
        cx.set_about_base_url(blank, Url::parse("https://example.com/").unwrap());
        cx.set_document_encoding(blank, encoding_rs::BIG5);
        let bhtml = cx.create_element(blank, dom::QualName::html("html"));
        let bbase = cx.create_element(blank, dom::QualName::html("base"));
        cx.set_attribute(bbase, "href", "https://example.com/p?x=†");
        cx.append_child(blank, bhtml).unwrap();
        cx.append_child(bhtml, bbase).unwrap();
        assert_eq!(
            cx.document_base_url(blank).unwrap().as_str(),
            "https://example.com/p?x=%26%238224%3B"
        );

        // Cloning a document preserves its encoding.
        let copy = cx.clone_node(doc, None, false);
        assert_eq!(cx.document_encoding(copy), encoding_rs::WINDOWS_1252);
        assert_eq!(cx.document_character_set(copy).to_str(), "windows-1252");
    });
}

#[test]
fn context_encoding_tracks_window_and_fixes_worker_to_utf8() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let doc = cx.create_document(true);
        cx.set_document_url(doc, "https://example.com/page.html");
        cx.set_document_encoding(doc, encoding_rs::WINDOWS_1252);
        let win = cx.create_window(doc);
        let win_ctx = cx.window_context(win);
        assert_eq!(cx.context_encoding(win_ctx), encoding_rs::WINDOWS_1252);
        assert_eq!(
            cx.resolve_context_url(win_ctx, "next?q=é#é")
                .unwrap()
                .as_str(),
            "https://example.com/next?q=%E9#%C3%A9"
        );

        let worker_url = Url::parse("https://example.com/worker.js").unwrap();
        let origin = worker_url.origin();
        let worker = cx.create_worker_global(worker_url, origin, dom::DomString::new(""));
        let worker_ctx = cx.worker_global_context(worker);
        assert_eq!(cx.context_encoding(worker_ctx), encoding_rs::UTF_8);
        assert_eq!(
            cx.resolve_context_url(worker_ctx, "sub?q=é#é")
                .unwrap()
                .as_str(),
            "https://example.com/sub?q=%C3%A9#%C3%A9"
        );
    });
}

#[test]
fn text_decoder_and_encoder_survive_gc_and_keep_state() {
    let mut dom = Dom::new();
    let (decoder, encoder) = dom.mutate(|cx| {
        let dec = cx.create_text_decoder(encoding_rs::SHIFT_JIS, true, true);
        let enc = cx.create_text_encoder();
        cx.with_text_decoder_state(dec, |s| s.do_not_flush = true);
        (
            elise::Persistent::new(cx.gc, dec),
            elise::Persistent::new(cx.gc, enc),
        )
    });
    dom.collect();
    dom.read(|cx| {
        let dec = decoder.get(cx.gc);
        assert_eq!(cx.text_decoder_encoding(dec), encoding_rs::SHIFT_JIS);
        assert!(cx.text_decoder_fatal(dec));
        assert!(cx.text_decoder_ignore_bom(dec));
        cx.with_text_decoder_state(dec, |s| assert!(s.do_not_flush));
        let _ = encoder.get(cx.gc);
    });
}
