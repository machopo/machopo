//! The sheets a document has loaded, given again to whoever of it asks alike
//! after that: any before its `load`, those still fresh after it; the same
//! contents for a text that came again; let go of once no one has them and
//! there are too many, or their origin's cache is to be cleared.

use std::sync::Arc;

use css::{StyleSheetContents, UrlContext};
use dom::{Cx, Dom, NodeRef, SentSheet, SheetRequest};

const NOW: i64 = 1_000;
/// What was fresh till before `NOW`, and what is still.
const STALE: Option<i64> = Some(NOW);
const FRESH: Option<i64> = Some(NOW + 1);

/// A document at `https://example.test/` with a window.
fn page<'gc>(cx: &Cx<'_, 'gc>) -> NodeRef<'gc> {
    let document = cx.create_document(true);
    cx.create_window(document);
    cx.set_document_url(document, "https://example.test/");
    document
}

/// What `document` asks for the sheet at `url` as.
fn ask<'gc>(cx: &Cx<'_, 'gc>, document: NodeRef<'gc>, url: &str) -> SentSheet {
    SentSheet {
        owner: cx.node_id(document),
        import: None,
        document: cx.node_id(document),
        url: url.to_owned(),
        blocks_render: false,
        blocks_scripts: false,
        metadata: Default::default(),
        integrity: String::new(),
        request: Some(SheetRequest {
            cors: None,
            encoding: "UTF-8",
            upgrade_if_insecure: false,
            timed: true,
        }),
    }
}

/// `sent`'s came: `text`, from `url`.
fn came_from<'gc>(
    cx: &Cx<'_, 'gc>,
    document: NodeRef<'gc>,
    sent: &SentSheet,
    url: &str,
    text: &str,
    fresh_until: Option<i64>,
) -> Arc<StyleSheetContents> {
    let context = UrlContext::new(url.parse().unwrap(), url);
    cx.sheet_loaded(document, sent, text, context, fresh_until)
}

fn came<'gc>(
    cx: &Cx<'_, 'gc>,
    document: NodeRef<'gc>,
    sent: &SentSheet,
    text: &str,
    fresh_until: Option<i64>,
) -> Arc<StyleSheetContents> {
    came_from(cx, document, sent, &sent.url, text, fresh_until)
}

fn is(found: Option<Arc<StyleSheetContents>>, sheet: &Arc<StyleSheetContents>) -> bool {
    found.is_some_and(|found| Arc::ptr_eq(&found, sheet))
}

#[test]
fn a_loaded_sheet_does_till_its_document_loaded_and_then_while_it_is_fresh() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let document = page(cx);
        let [stale, fresh, never] =
            ["a", "b", "c"].map(|name| ask(cx, document, &format!("https://example.test/{name}")));
        assert!(cx.loaded_sheet(document, &stale, NOW).is_none(), "none has");
        let stale_sheet = came(cx, document, &stale, "a {}", STALE);
        let fresh_sheet = came(cx, document, &fresh, "a {}", FRESH);
        came(cx, document, &never, "a {}", None);
        assert!(!Arc::ptr_eq(&stale_sheet, &fresh_sheet));

        assert!(is(cx.loaded_sheet(document, &stale, NOW), &stale_sheet));
        assert!(is(cx.loaded_sheet(document, &fresh, NOW), &fresh_sheet));
        assert!(cx.loaded_sheet(document, &never, NOW).is_none());
        cx.set_completely_loaded(document);
        assert!(cx.loaded_sheet(document, &stale, NOW).is_none());
        assert!(is(cx.loaded_sheet(document, &fresh, NOW), &fresh_sheet));
        assert!(cx.loaded_sheet(document, &never, NOW).is_none());

        // Asked for in another way, by another document, or refused.
        let mut other = fresh.clone();
        other.integrity.push('a');
        assert!(cx.loaded_sheet(document, &other, NOW).is_none());
        let elsewhere = page(cx);
        let other = ask(cx, elsewhere, &fresh.url);
        assert!(cx.loaded_sheet(elsewhere, &other, NOW).is_none());
        let mut refused = ask(cx, document, "https://example.test/refused");
        refused.request = None;
        came(cx, document, &refused, "a {}", FRESH);
        assert!(cx.loaded_sheet(document, &refused, NOW).is_none());
    });
}

/// One asked for again takes the place of the one before, of its contents if
/// it came the same: its text, where from, and whether script may read it.
#[test]
fn a_sheet_that_came_the_same_is_of_the_same_contents() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let document = page(cx);
        cx.set_completely_loaded(document);
        let sent = ask(cx, document, "https://example.test/a.css");
        let first = came(cx, document, &sent, "a {}", STALE);
        let again = came(cx, document, &sent, "a {}", FRESH);
        assert!(Arc::ptr_eq(&first, &again));
        assert!(
            is(cx.loaded_sheet(document, &sent, NOW), &first),
            "fresh now"
        );

        let changed = came(cx, document, &sent, "b {}", FRESH);
        assert!(!Arc::ptr_eq(&first, &changed));
        assert_eq!(changed.rules().len(), 1);
        assert!(is(cx.loaded_sheet(document, &sent, NOW), &changed));

        let moved = came_from(
            cx,
            document,
            &sent,
            "https://example.test/dir/b.css",
            "b {}",
            FRESH,
        );
        assert!(!Arc::ptr_eq(&changed, &moved), "its URLs are others");
        let context =
            UrlContext::new(sent.url.parse().unwrap(), &sent.url).with_origin_clean(false);
        let hidden = cx.sheet_loaded(document, &sent, "b {}", context, None);
        assert!(!Arc::ptr_eq(&changed, &hidden));
        assert!(cx.loaded_sheet(document, &sent, NOW).is_none(), "not kept");
    });
}

/// A policy that came since was asked of a sheet's URL, but not of what that
/// redirected to.
#[test]
fn a_redirected_sheet_is_asked_for_again_under_another_policy() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let document = page(cx);
        let plain = ask(cx, document, "https://example.test/a.css");
        let redirected = ask(cx, document, "https://example.test/b.css");
        came(cx, document, &plain, "a {}", FRESH);
        let elsewhere = "https://other.test/b.css";
        came_from(cx, document, &redirected, elsewhere, "a {}", FRESH);
        assert!(cx.loaded_sheet(document, &plain, NOW).is_some());
        assert!(cx.loaded_sheet(document, &redirected, NOW).is_some());
        let policy = site::csp::Policy::parse(
            "style-src 'self'",
            site::csp::Disposition::Enforce,
            site::csp::Delivery::Meta,
            &site::csp::SelfSource::new("https", "example.test", Some(443)),
        );
        cx.set_document_content_security_policies(document, [policy].into());
        assert!(cx.loaded_sheet(document, &plain, NOW).is_some());
        assert!(cx.loaded_sheet(document, &redirected, NOW).is_none());
    });
}

/// Those that no one has are kept up to a limit, the one asked for longest
/// ago the first to go; those someone has are, however many.
#[test]
fn sheets_no_one_has_are_kept_up_to_a_limit() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let document = page(cx);
        let text = format!("/*{}*/", "x".repeat(900 << 10));
        let sheets: Vec<SentSheet> = (0..6)
            .map(|n| ask(cx, document, &format!("https://example.test/{n}.css")))
            .collect();
        let there = || -> Vec<usize> {
            // Looking at one makes it the last asked for, so in their order.
            (0..sheets.len())
                .filter(|&n| cx.loaded_sheet(document, &sheets[n], NOW).is_some())
                .collect()
        };
        let had = came(cx, document, &sheets[0], &text, FRESH);
        for sheet in &sheets[1..4] {
            came(cx, document, sheet, &text, FRESH);
        }
        assert_eq!(there(), [0, 1, 2, 3], "two unused, and the last");
        cx.loaded_sheet(document, &sheets[1], NOW);
        came(cx, document, &sheets[4], &text, FRESH);
        assert_eq!(there(), [0, 1, 3, 4], "asked for before the others");
        drop(had);
        came(cx, document, &sheets[5], &text, FRESH);
        assert_eq!(there(), [3, 4, 5], "no one has the first any more");
    });
}

#[test]
fn an_origins_sheets_are_forgotten() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let document = page(cx);
        let own = ask(cx, document, "https://example.test/a.css");
        let other = ask(cx, document, "https://other.test/a.css");
        came(cx, document, &own, "a {}", FRESH);
        came(cx, document, &other, "a {}", FRESH);
        let origin = |url: &str| url.parse::<url::Url>().unwrap().origin();
        cx.forget_loaded_sheets(document, &origin("https://other.test/"));
        assert!(cx.loaded_sheet(document, &own, NOW).is_some());
        assert!(cx.loaded_sheet(document, &other, NOW).is_none());
    });
}
