//! The loads no one waits for any more, which the host cancels after a
//! task (`Cx::take_unwanted_loads`): an image no element of a document
//! still there waits for, nor a background; a `<link>`'s sheet whose
//! `<link>` left its document or is no stylesheet; the scripts of a
//! document discarded. An `<img>` taken out of its document, a load wanted
//! again before the task ends and one another document still uses go on.

use dom::{
    Cx, Dom, NodeRef, QualName, ScriptRequest, SentImage, SentScript, SentSheet, UnwantedLoads,
};

/// A document at `https://example.test/` with a window and a `<body>`:
/// the `<body>`.
fn page<'gc>(cx: &Cx<'_, 'gc>) -> NodeRef<'gc> {
    let document = cx.create_document(true);
    cx.create_window(document);
    cx.set_document_url(document, "https://example.test/");
    let html = cx.create_element(document, QualName::html("html"));
    cx.append_child(document, html).unwrap();
    let body = cx.create_element(document, QualName::html("body"));
    cx.append_child(html, body).unwrap();
    body
}

/// An `<img src=src>` in `body`, its update's microtask run.
fn img<'gc>(cx: &Cx<'_, 'gc>, body: NodeRef<'gc>, src: &str) -> NodeRef<'gc> {
    let element = cx.create_element(cx.document_of(body), QualName::html("img"));
    cx.set_attribute(element, "src", src);
    cx.append_child(body, element).unwrap();
    run_updates(cx);
    element
}

/// The microtasks of the images' updates queued, run.
fn run_updates(cx: &Cx<'_, '_>) {
    for element in cx.take_image_updates() {
        cx.run_image_update(element, cx.image_src(element));
    }
}

/// The images queued to fetch sent as requests numbered from `first`, in
/// the order queued; their URLs.
fn send_images(dom: &Dom, first: u64) -> Vec<String> {
    dom.take_image_fetches()
        .into_iter()
        .zip(first..)
        .map(|(fetch, request_id)| {
            let url = fetch.key.url.clone();
            dom.note_image_sent(
                request_id,
                SentImage {
                    key: fetch.key,
                    document: fetch.document,
                },
            );
            url
        })
        .collect()
}

/// The unwanted loads, all the caller's, in order.
fn unwanted(cx: &Cx<'_, '_>) -> Vec<u64> {
    let mut taken = cx.take_unwanted_loads(|_| true).requests;
    taken.sort_unstable();
    taken
}

#[test]
fn an_image_its_element_waits_no_more_for_is_unwanted() {
    let mut dom = crate::run::dom();
    let element = dom.mutate(|cx| cx.root(img(cx, page(cx), "a.png")));
    assert_eq!(send_images(&dom, 1), ["https://example.test/a.png"]);
    dom.mutate(|cx| {
        assert!(unwanted(cx).is_empty(), "its element waits");
        let element = element.get(cx.gc);
        cx.set_attribute(element, "src", "b.png");
        run_updates(cx);
        let taken = UnwantedLoads {
            requests: vec![1],
            scripts_unblocked: false,
        };
        assert_eq!(cx.take_unwanted_loads(|_| true), taken);
        assert!(unwanted(cx).is_empty(), "taken once");
    });
    assert!(dom.sent_image(1).is_none(), "no longer recorded");
    assert_eq!(send_images(&dom, 2), ["https://example.test/b.png"]);
    // Asked for again, it is fetched again.
    dom.mutate(|cx| {
        cx.set_attribute(element.get(cx.gc), "src", "a.png");
        run_updates(cx);
        assert_eq!(unwanted(cx), [2]);
    });
    assert_eq!(send_images(&dom, 3), ["https://example.test/a.png"]);
}

/// A request deferred till its lazy load waits for nothing: an `<img>`
/// whose image is cancelled as it asks for a lazy one far away isn't held
/// for it (Blink's deferred `ImageLoader` is no client of a resource).
#[test]
fn a_lazy_request_waits_for_nothing() {
    let mut dom = crate::run::dom();
    let element = dom.mutate(|cx| cx.root(img(cx, page(cx), "a.png")));
    send_images(&dom, 1);
    dom.mutate(|cx| {
        let element = element.get(cx.gc);
        let window = cx.window_of(cx.document_of(element)).unwrap();
        cx.set_attribute(element, "loading", "lazy");
        cx.set_attribute(element, "src", "b.png");
        run_updates(cx);
        assert!(cx.image_waits_for_lazy_load(element));
        assert_eq!(unwanted(cx), [1]);
        assert_eq!(cx.pending_images_for_testing(window), 0);
    });
    assert!(
        dom.take_image_fetches().is_empty(),
        "b.png waits for its lazy load"
    );
}

/// Blink cancels a loader with no client only when its timer of no delay
/// fires, if it still has none: what took it back meanwhile keeps it, and
/// what was never sent is never sent.
#[test]
fn an_image_wanted_again_within_the_task_goes_on() {
    let mut dom = crate::run::dom();
    let element = dom.mutate(|cx| cx.root(img(cx, page(cx), "a.png")));
    send_images(&dom, 1);
    dom.mutate(|cx| {
        let element = element.get(cx.gc);
        cx.set_attribute(element, "src", "b.png");
        run_updates(cx);
        cx.set_attribute(element, "src", "a.png");
        run_updates(cx);
        assert!(unwanted(cx).is_empty());
    });
    assert!(dom.sent_image(1).is_some());
    assert!(
        dom.take_image_fetches().is_empty(),
        "b.png, queued and wanted no more, isn't sent"
    );
}

/// A pending request waits as the current does: an `<img>` showing one
/// image while it waits for the next wants the next.
#[test]
fn a_pending_request_wants_its_image() {
    let mut dom = crate::run::dom();
    let first = dom.mutate(|cx| cx.root(img(cx, page(cx), "a.png")));
    send_images(&dom, 1);
    dom.mutate(|cx| {
        let image = dom::Image::Raster(gfx::ImageData::new(vec![0; 4]), gfx::Size::new(1, 1));
        cx.image_fetched("https://example.test/a.png", Some(image), true);
        let first = first.get(cx.gc);
        cx.set_attribute(first, "src", "b.png");
        run_updates(cx);
        assert!(cx.image_has_pending_request(first));
    });
    assert_eq!(send_images(&dom, 2), ["https://example.test/b.png"]);
    dom.mutate(|cx| {
        let body = cx.parent(first.get(cx.gc)).unwrap();
        let second = img(cx, body, "b.png");
        cx.remove_attribute(second, "src");
        run_updates(cx);
        assert!(unwanted(cx).is_empty(), "the first's pending request waits");
    });
}

/// An `<img>` taken out of its document still loads (and fires `load`):
/// in Chromium, Firefox and WebKit alike.
#[test]
fn an_img_taken_out_still_wants_its_image() {
    let mut dom = crate::run::dom();
    let element = dom.mutate(|cx| cx.root(img(cx, page(cx), "a.png")));
    send_images(&dom, 1);
    dom.mutate(|cx| {
        cx.remove(element.get(cx.gc));
        assert!(unwanted(cx).is_empty());
    });
}

#[test]
fn an_image_no_element_waits_for_lets_its_elements_go() {
    let mut dom = crate::run::dom();
    let element = dom.mutate(|cx| cx.root(img(cx, page(cx), "a.png")));
    send_images(&dom, 1);
    dom.mutate(|cx| {
        let window = cx.window_of(cx.document_of(element.get(cx.gc))).unwrap();
        assert_eq!(cx.pending_images_for_testing(window), 1, "held for it");
        cx.remove_attribute(element.get(cx.gc), "src");
        run_updates(cx);
        assert_eq!(unwanted(cx), [1]);
        assert_eq!(cx.pending_images_for_testing(window), 0);
    });
}

/// The images a document used go with it when it shuts down, but one
/// another document's element waits for: Blink's `ResourceFetcher::
/// StopFetching` cancels every loader of the document's, though another
/// document uses its resource.
#[test]
fn a_documents_images_go_with_it_but_those_another_uses() {
    let mut dom = crate::run::dom();
    let (first, second) = dom.mutate(|cx| {
        let first = page(cx);
        img(cx, first, "a.png");
        img(cx, first, "b.png");
        (cx.root(cx.document_of(first)), cx.root(page(cx)))
    });
    assert_eq!(
        send_images(&dom, 1),
        ["https://example.test/a.png", "https://example.test/b.png"]
    );
    dom.mutate(|cx| {
        img(cx, second.get(cx.gc), "a.png");
    });
    assert!(dom.take_image_fetches().is_empty(), "loading already");
    dom.mutate(|cx| {
        cx.release_document_images(first.get(cx.gc));
        assert_eq!(unwanted(cx), [2]);
        cx.release_document_images(cx.document_of(second.get(cx.gc)));
        assert_eq!(unwanted(cx), [1]);
    });
}

#[test]
fn a_background_wants_its_image_while_its_document_is_there() {
    let mut dom = crate::run::dom();
    let (document, element) = dom.mutate(|cx| {
        let body = page(cx);
        let document = cx.document_of(body);
        let url = "https://example.test/bg.png";
        assert!(
            cx.background_image(url, cx.node_id(document), None)
                .is_none()
        );
        (cx.root(document), cx.root(img(cx, body, "bg.png")))
    });
    send_images(&dom, 1);
    dom.mutate(|cx| {
        cx.remove_attribute(element.get(cx.gc), "src");
        run_updates(cx);
        assert!(unwanted(cx).is_empty(), "the background waits on");
        assert!(cx.background_images_loading());
        cx.release_document_images(document.get(cx.gc));
        assert!(!cx.background_images_loading(), "its load waits no more");
        assert_eq!(unwanted(cx), [1]);
    });
}

/// An `<img>` adopted while it loads waits on in its new document, which
/// uses the image now: its old document's shutting down leaves it.
#[test]
fn an_adopted_img_keeps_its_image_from_its_old_document() {
    let mut dom = crate::run::dom();
    let (element, first, second) = dom.mutate(|cx| {
        let first = page(cx);
        let element = img(cx, first, "a.png");
        let second = page(cx);
        (
            cx.root(element),
            cx.root(cx.document_of(first)),
            cx.root(second),
        )
    });
    send_images(&dom, 1);
    dom.mutate(|cx| {
        let (element, second) = (element.get(cx.gc), second.get(cx.gc));
        cx.adopt_node(element, cx.document_of(second));
        cx.append_child(second, element).unwrap();
        run_updates(cx);
        cx.release_document_images(first.get(cx.gc));
        assert!(unwanted(cx).is_empty());
    });
    assert!(dom.take_image_fetches().is_empty(), "not asked for again");
}

/// A load another caller sent is left to it: a renderer's local roots
/// share the DOM, each cancelling what it sent.
#[test]
fn each_caller_takes_its_own() {
    let mut dom = crate::run::dom();
    let document = dom.mutate(|cx| {
        let body = page(cx);
        img(cx, body, "a.png");
        img(cx, body, "b.png");
        cx.root(cx.document_of(body))
    });
    send_images(&dom, 1);
    dom.mutate(|cx| {
        cx.release_document_images(document.get(cx.gc));
        assert_eq!(
            cx.take_unwanted_loads(|request_id| request_id == 2)
                .requests,
            [2]
        );
        assert_eq!(unwanted(cx), [1], "left for its caller");
    });
}

/// `<link rel=stylesheet href=a.css>` in `body`, its sheet sent as
/// `request_id`, blocking scripts and rendering.
fn sheet<'gc>(cx: &Cx<'_, 'gc>, body: NodeRef<'gc>, request_id: u64) -> NodeRef<'gc> {
    let document = cx.document_of(body);
    let link = cx.create_element(document, QualName::html("link"));
    cx.set_attribute(link, "rel", "stylesheet");
    cx.set_attribute(link, "href", "a.css");
    cx.append_child(body, link).unwrap();
    cx.set_sheet_requested(link);
    cx.sheet_sent(
        link,
        request_id,
        SentSheet {
            owner: cx.node_id(link),
            import: None,
            document: cx.node_id(document),
            url: "https://example.test/a.css".to_owned(),
            blocks_render: true,
            blocks_scripts: true,
            metadata: Default::default(),
            integrity: String::new(),
            request: None,
        },
    );
    link
}

/// Blink's `LinkStyle` lets go of its resource as its `<link>` is
/// removed, or no longer a stylesheet; its loader, with no client, cancels.
/// What it blocked it blocks no more, and its `<link>` asks again once
/// put back.
#[test]
fn a_links_sheet_is_unwanted_once_the_link_is_out_or_no_stylesheet() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = page(cx);
        let document = cx.document_of(body);
        let link = sheet(cx, body, 1);
        assert!(unwanted(cx).is_empty());
        cx.remove(link);
        cx.append_child(body, link).unwrap();
        assert!(unwanted(cx).is_empty(), "back within the task");
        cx.remove(link);
        let taken = UnwantedLoads {
            requests: vec![1],
            scripts_unblocked: true,
        };
        assert_eq!(cx.take_unwanted_loads(|_| true), taken, "no response comes");
        assert!(!cx.has_load_requests(document));
        assert!(!cx.render_blocking_sheet_loading(document));
        assert!(!cx.sheet_requested(link), "asks again if put back");

        let other = sheet(cx, body, 2);
        cx.set_attribute(other, "disabled", "");
        assert_eq!(unwanted(cx), [2]);
        let moved = sheet(cx, body, 3);
        let elsewhere = page(cx);
        cx.adopt_node(moved, cx.document_of(elsewhere));
        cx.append_child(elsewhere, moved).unwrap();
        assert_eq!(unwanted(cx), [3], "in another document");
    });
}

#[test]
fn the_sheets_and_scripts_of_a_discarded_document_are_unwanted() {
    let mut dom = Dom::new();
    let document = dom.mutate(|cx| {
        let body = page(cx);
        sheet(cx, body, 1);
        let document = cx.document_of(body);
        let script = cx.create_element(document, QualName::html("script"));
        cx.append_child(body, script).unwrap();
        let request = ScriptRequest {
            url: "https://example.test/a.js".to_owned(),
            cors: None,
            charset: None,
            referrer_policy: dom::ReferrerPolicy::Default,
            metadata: Default::default(),
            integrity: String::new(),
            module: None,
        };
        cx.queue_script(script, request, false);
        cx.root(document)
    });
    let id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
    let [fetch] = <[_; 1]>::try_from(dom.take_script_fetches()).unwrap();
    dom.note_script_sent(
        2,
        SentScript {
            url: fetch.request.url,
            key: fetch.key,
            document: id,
            charset: None,
            module: None,
            wasm: false,
            metadata: Default::default(),
            integrity: String::new(),
        },
    );
    dom.mutate(|cx| {
        assert!(unwanted(cx).is_empty());
        cx.discard_document(document.get(cx.gc));
        assert_eq!(unwanted(cx), [1, 2]);
    });
    assert!(dom.sent_script(2).is_none());
    assert_eq!(dom.scripts_fetching_for_testing(), 0, "no response comes");
    assert_eq!(dom.sent_sheets_of(id), 0);
}

/// A request that several sheets wait for goes on while one wants it: one
/// taken out blocks nothing any more, asks again if put back, and gets
/// nothing as the response comes. With none left it is cancelled.
#[test]
fn a_sheets_request_goes_on_while_another_waits_for_it() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = page(cx);
        let document = cx.document_of(body);
        let (first, second) = (sheet(cx, body, 1), sheet(cx, body, 1));
        assert!(unwanted(cx).is_empty());
        cx.remove(first);
        let taken = UnwantedLoads {
            requests: vec![],
            scripts_unblocked: true,
        };
        assert_eq!(cx.take_unwanted_loads(|_| true), taken);
        assert!(!cx.sheet_requested(first), "asks again if put back");
        assert!(cx.sheet_requested(second));
        assert!(cx.has_load_requests(document));
        assert!(cx.sheets_block_scripts(document), "the second does");

        // One of another's that waits is left as it is.
        cx.remove(second);
        assert!(cx.take_unwanted_loads(|_| false).requests.is_empty());
        assert!(cx.sheet_requested(second));
        cx.append_child(body, second).unwrap();
        let waiting = cx.take_sent_sheets(1);
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].0.owner, cx.node_id(second));

        let both = [sheet(cx, body, 2), sheet(cx, body, 2)];
        for link in both {
            cx.remove(link);
        }
        assert_eq!(unwanted(cx), [2]);
        assert!(!cx.has_load_requests(document));
        assert!(!cx.render_blocking_sheet_loading(document));
    });
}
