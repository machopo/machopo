//! An `<img>`'s requests: "update the image data" (the image the list of
//! available images has at once, else in its microtask), the fetches the
//! host makes and hands back, the pending request that keeps the current
//! image showing, the list shared by the DOM's documents (an image still
//! loading in it too), `load` and `error` in tasks, the load event they
//! delay, and `decode()`'s promises.

use dom::{
    Cx, Dom, ElementTaskKind, ImageEvent, ImageRequestState, ImageState, ImageTaskAction,
    NativeResizeObserver, NodeRef, QualName,
};

/// A document with a window, at `https://example.test/`.
fn window_document<'gc>(cx: &Cx<'_, 'gc>) -> NodeRef<'gc> {
    let document = cx.create_document(true);
    cx.create_window(document);
    cx.set_document_url(document, "https://example.test/");
    document
}

fn img<'gc>(cx: &Cx<'_, 'gc>, document: NodeRef<'gc>, src: &str) -> NodeRef<'gc> {
    let element = cx.create_element(document, QualName::html("img"));
    cx.set_attribute(element, "src", src);
    element
}

/// An image of `width` by 1.
fn image(width: u32) -> dom::Image {
    dom::Image::Raster(
        gfx::ImageData::new(vec![0u8; 4]),
        gfx::Size { width, height: 1 },
    )
}

/// The microtasks of the updates queued, run.
fn run_updates(cx: &Cx<'_, '_>) {
    for element in cx.take_image_updates() {
        cx.run_image_update(element, cx.image_src(element));
    }
}

/// `document`'s window's element tasks, taken: the images'.
fn tasks<'gc>(cx: &Cx<'_, 'gc>, document: NodeRef<'gc>) -> Vec<(NodeRef<'gc>, ImageTaskAction)> {
    let window = cx.window_of(document).unwrap();
    crate::run::take_element_tasks(cx, &[cx.window_context(window)])
        .into_iter()
        .map(|(element, kind, _)| match kind {
            ElementTaskKind::Image(action) => (element.expect("an image"), action),
            _ => panic!("an image's task"),
        })
        .collect()
}

fn state<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> Option<(ImageRequestState, String)> {
    cx.image_request(element)
}

fn shows<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> Option<u32> {
    match cx.image_state(element)? {
        ImageState::Loaded(image) => Some(image.size().width),
        ImageState::Loading | ImageState::Failed => None,
    }
}

/// The URLs the DOM's images wait for, taken (`Dom::take_image_fetches`
/// without the documents).
fn fetched_urls(dom: &Dom) -> Vec<String> {
    dom.take_image_fetches()
        .into_iter()
        .map(|fetch| fetch.key.url)
        .collect()
}

/// The event of a task, its generation's request's: fired or not.
fn event<'gc>(
    cx: &Cx<'_, 'gc>,
    element: NodeRef<'gc>,
    action: ImageTaskAction,
) -> Option<ImageEvent> {
    match action {
        ImageTaskAction::Event { load, generation } => {
            cx.take_image_event(element, load, generation)
        }
        _ => panic!("an event's task"),
    }
}

#[test]
fn a_request_waits_for_its_fetch_and_delays_the_load_event() {
    let mut dom = crate::run::dom();
    let (document, element) = dom.mutate(|cx| {
        let document = window_document(cx);
        let element = img(cx, document, "a.png");
        // Nothing the list has: the rest in a microtask.
        assert!(cx.image_update_queued(element));
        assert_eq!(
            state(cx, element).map(|(state, _)| state),
            Some(ImageRequestState::Unavailable)
        );
        (cx.root(document), cx.root(element))
    });
    assert!(dom.take_microtasks().images());
    assert!(dom.take_image_fetches().is_empty(), "the microtask fetches");
    dom.mutate(|cx| {
        let (document, element) = (document.get(cx.gc), element.get(cx.gc));
        run_updates(cx);
        assert_eq!(
            state(cx, element),
            Some((
                ImageRequestState::Unavailable,
                "https://example.test/a.png".into()
            ))
        );
        assert!(matches!(cx.image_state(element), Some(ImageState::Loading)));
        assert!(cx.load_event_delayed(document));
        assert!(tasks(cx, document).is_empty());
    });
    // Its document's, which asked, the element asking.
    let (id, asker, origin) = dom.read(|cx| {
        let doc = document.get(cx.gc);
        (
            cx.node_id(doc),
            cx.node_id(element.get(cx.gc)),
            cx.image_origin_key(doc),
        )
    });
    assert_eq!(
        dom.take_image_fetches(),
        [dom::ImageFetch {
            key: dom::ImageCacheKey {
                url: "https://example.test/a.png".to_owned(),
                cors: None,
                origin,
            },
            document: id,
            initiator: dom::LoadInitiator::Element(asker),
            told: true,
            referrer_policy: dom::ReferrerPolicy::StrictOriginWhenCrossOrigin,
            upgrade_if_insecure: false,
        }]
    );
}

#[test]
fn a_fetched_image_is_the_current_requests_its_load_in_a_task() {
    let mut dom = crate::run::dom();
    let fetches = dom.mutate(|cx| {
        let document = window_document(cx);
        let element = img(cx, document, "a.png");
        run_updates(cx);
        (cx.root(document), cx.root(element))
    });
    assert_eq!(fetched_urls(&dom), ["https://example.test/a.png"]);
    dom.mutate(|cx| {
        let (document, element) = (fetches.0.get(cx.gc), fetches.1.get(cx.gc));
        cx.image_fetched("https://example.test/a.png", Some(image(7)), true);
        assert_eq!(shows(cx, element), Some(7));
        assert_eq!(cx.image_natural_size(element).width, 7);
        assert_eq!(
            state(cx, element).unwrap().0,
            ImageRequestState::CompletelyAvailable
        );
        // The load event waits for `load` to have fired.
        assert!(cx.load_event_delayed(document));
        let queued = tasks(cx, document);
        assert_eq!(queued.len(), 1);
        let fired = event(cx, element, queued[0].1).expect("its request's");
        assert!(fired.load);
        assert!(!cx.load_event_delayed(document));
    });
}

#[test]
fn the_list_of_available_images_is_the_doms_documents() {
    let mut dom = crate::run::dom();
    let first = dom.mutate(|cx| {
        let document = window_document(cx);
        let element = img(cx, document, "a.png");
        run_updates(cx);
        cx.root(element)
    });
    dom.take_image_fetches();
    dom.mutate(|cx| {
        // Another document's, while it loads: it waits for the same fetch.
        let other = window_document(cx);
        let waiting = img(cx, other, "https://example.test/a.png");
        run_updates(cx);
        assert_eq!(
            state(cx, waiting).unwrap().0,
            ImageRequestState::Unavailable
        );
        cx.image_fetched("https://example.test/a.png", Some(image(3)), true);
        assert_eq!(shows(cx, waiting), Some(3));
        assert_eq!(shows(cx, first.get(cx.gc)), Some(3));
        // Once loaded, a third's is available at once, `load` queued: no
        // microtask, no fetch.
        let third = window_document(cx);
        let element = img(cx, third, "a.png");
        assert!(!cx.image_update_queued(element));
        assert_eq!(shows(cx, element), Some(3));
        assert_eq!(tasks(cx, third).len(), 1);
    });
    assert!(dom.take_image_fetches().is_empty());
}

/// An image stays in the list while a document that used it hasn't shut
/// down (Blink's weak memory cache, each document's fetcher keeping what
/// it used): one document's going leaves it for another that took it; the
/// last one's takes it out, an element's request still showing it. One
/// that comes when no document uses it any more isn't kept.
#[test]
fn an_image_leaves_the_list_with_the_documents_that_used_it() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let first = window_document(cx);
        let element = img(cx, first, "a.png");
        run_updates(cx);
        cx.image_fetched("https://example.test/a.png", Some(image(3)), true);
        let second = window_document(cx);
        let taken = img(cx, second, "a.png");
        assert_eq!(shows(cx, taken), Some(3), "from the list");
        let url = "https://example.test/a.png";
        cx.release_document_images(first);
        assert!(
            cx.cached_image_for(second, url, None).is_some(),
            "the second uses it"
        );
        cx.release_document_images(second);
        assert!(cx.cached_image_for(second, url, None).is_none());
        assert_eq!(shows(cx, element), Some(3), "its request holds it");
        // A background's document uses it too.
        let third = window_document(cx);
        assert!(cx.background_image(url, cx.node_id(third), None).is_none());
        cx.image_fetched(url, Some(image(3)), true);
        assert!(cx.cached_image_for(third, url, None).is_some());
        cx.release_document_images(third);
        assert!(cx.cached_image_for(third, url, None).is_none());
        // Released while it loads.
        let fourth = window_document(cx);
        let waiting = img(cx, fourth, "b.png");
        run_updates(cx);
        cx.release_document_images(fourth);
        cx.image_fetched("https://example.test/b.png", Some(image(5)), true);
        assert_eq!(shows(cx, waiting), Some(5));
        assert!(
            cx.cached_image_for(fourth, "https://example.test/b.png", None)
                .is_none()
        );
    });
}

#[test]
fn a_new_src_is_the_pending_request_the_old_image_showing() {
    let mut dom = crate::run::dom();
    let (document, element) = dom.mutate(|cx| {
        let document = window_document(cx);
        let element = img(cx, document, "a.png");
        run_updates(cx);
        cx.image_fetched("https://example.test/a.png", Some(image(1)), true);
        tasks(cx, document);
        cx.set_attribute(element, "src", "b.png");
        run_updates(cx);
        // The pending request loads; the current shows its image still.
        assert!(cx.image_has_pending_request(element));
        assert_eq!(shows(cx, element), Some(1));
        assert_eq!(cx.image_natural_size(element).width, 1);
        assert!(cx.load_event_delayed(document));
        (cx.root(document), cx.root(element))
    });
    assert_eq!(dom.take_image_fetches().len(), 2);
    dom.mutate(|cx| {
        let (document, element) = (document.get(cx.gc), element.get(cx.gc));
        cx.image_fetched("https://example.test/b.png", Some(image(2)), true);
        assert!(!cx.image_has_pending_request(element));
        assert_eq!(shows(cx, element), Some(2));
        assert_eq!(state(cx, element).unwrap().1, "https://example.test/b.png");
        let queued = tasks(cx, document);
        assert!(event(cx, element, queued[0].1).unwrap().load);
    });
}

#[test]
fn a_failed_fetch_is_a_broken_image_and_leaves_the_list() {
    let mut dom = crate::run::dom();
    let (document, element) = dom.mutate(|cx| {
        let document = window_document(cx);
        let element = img(cx, document, "a.png");
        run_updates(cx);
        cx.image_fetched("https://example.test/a.png", None, true);
        assert_eq!(state(cx, element).unwrap().0, ImageRequestState::Broken);
        assert!(matches!(cx.image_state(element), Some(ImageState::Failed)));
        let queued = tasks(cx, document);
        let failed = event(cx, element, queued[0].1).unwrap();
        assert!(!failed.load && failed.fire);
        (cx.root(document), cx.root(element))
    });
    dom.take_image_fetches();
    // Asked again, it is fetched again (Blink drops an errored resource).
    dom.mutate(|cx| {
        let element = element.get(cx.gc);
        cx.set_attribute(element, "src", "a.png");
        run_updates(cx);
        let _ = document;
    });
    assert_eq!(fetched_urls(&dom), ["https://example.test/a.png"]);
}

/// An image selected again as the environment changed (HTML's "react to
/// environment changes") that fails fires no `error`: its task still
/// ends its load delay; the next update of the image data fires one again.
#[test]
fn a_reselected_image_that_fails_fires_no_error() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = window_document(cx);
        let element = img(cx, document, "a.png");
        run_updates(cx);
        cx.image_fetched("https://example.test/a.png", Some(image(4)), true);
        drop(tasks(cx, document));
        cx.set_attribute(element, "srcset", "b.png");
        drop(tasks(cx, document));
        cx.reselect_image(element);
        let selected = Some(("b.png".to_owned(), 1.0));
        for element in cx.take_image_updates() {
            cx.run_image_update(element, selected.clone());
        }
        cx.image_fetched("https://example.test/b.png", None, true);
        let queued = tasks(cx, document);
        let failed = event(cx, element, queued[0].1).unwrap();
        assert!(!failed.load && !failed.fire, "no error");
        cx.set_attribute(element, "srcset", "c.png");
        let selected = Some(("c.png".to_owned(), 1.0));
        for element in cx.take_image_updates() {
            cx.run_image_update(element, selected.clone());
        }
        cx.image_fetched("https://example.test/c.png", None, true);
        let queued = tasks(cx, document);
        let failed = event(cx, element, queued.last().unwrap().1).unwrap();
        assert!(failed.fire, "an update of its own");
    });
}

#[test]
fn no_src_clears_the_image_at_once_and_fires_nothing() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = window_document(cx);
        let element = img(cx, document, "a.png");
        run_updates(cx);
        cx.image_fetched("https://example.test/a.png", Some(image(5)), true);
        tasks(cx, document);
        cx.remove_attribute(element, "src");
        // Gone before the microtask (Blink's loader clears it at once).
        assert_eq!(cx.image_state(element).map(|_| ()), None);
        assert_eq!(cx.image_natural_size(element).width, 0);
        run_updates(cx);
        assert!(tasks(cx, document).is_empty(), "no event without a `src`");
        assert!(!cx.load_event_delayed(document));
        // An empty one is an error.
        cx.set_attribute(element, "src", "");
        run_updates(cx);
        let queued = tasks(cx, document);
        assert!(!event(cx, element, queued[0].1).unwrap().load);
    });
}

#[test]
fn an_image_of_a_document_with_no_window_doesnt_load() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = cx.create_document(true);
        let element = img(cx, document, "https://example.test/a.png");
        run_updates(cx);
        assert!(!cx.load_event_delayed(document));
        assert!(!cx.image_has_pending_request(element));
    });
    assert!(dom.take_image_fetches().is_empty());
}

/// An update whose image the list has is done at once: the microtask an
/// earlier one queued does nothing, no fetch, one `load`.
#[test]
fn an_image_available_at_once_ends_an_earlier_update() {
    let mut dom = crate::run::dom();
    let (document, element) = dom.mutate(|cx| {
        let document = window_document(cx);
        let other = img(cx, document, "a.png");
        run_updates(cx);
        cx.image_fetched("https://example.test/a.png", Some(image(4)), true);
        tasks(cx, document);
        let element = img(cx, document, "x.png");
        assert!(cx.image_update_queued(element));
        cx.set_attribute(element, "src", "a.png");
        assert!(!cx.image_update_queued(element));
        run_updates(cx);
        assert_eq!(tasks(cx, document).len(), 1, "one `load`");
        let _ = other;
        (cx.root(document), cx.root(element))
    });
    // `a.png`'s alone: `x.png`'s microtask did nothing.
    assert_eq!(fetched_urls(&dom), ["https://example.test/a.png"]);
    dom.mutate(|cx| {
        assert_eq!(shows(cx, element.get(cx.gc)), Some(4));
        assert!(!cx.image_has_pending_request(element.get(cx.gc)));
        let _ = document;
    });
}

#[test]
fn an_update_since_makes_an_older_event_do_nothing() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = window_document(cx);
        let element = img(cx, document, "a.png");
        run_updates(cx);
        cx.image_fetched("https://example.test/a.png", Some(image(1)), true);
        // Another update before the task runs.
        cx.set_attribute(element, "src", "a.png#again");
        let queued = tasks(cx, document);
        assert!(event(cx, element, queued[0].1).is_none());
    });
}

#[test]
fn decode_waits_for_the_request_it_is_asked_of() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = window_document(cx);
        let element = img(cx, document, "a.png");
        // Asked before the update's microtask: the request it makes.
        let dom::ImageDecode::Pending(first) = cx.image_decode(element) else {
            panic!("a window's");
        };
        run_updates(cx);
        cx.image_fetched("https://example.test/a.png", Some(image(1)), true);
        let queued = tasks(cx, document);
        let fired = event(cx, element, queued[0].1).unwrap();
        assert_eq!(fired.decodes, [first]);
        // Asked of an available image: resolved in a task, if it is still
        // the current one.
        let dom::ImageDecode::Pending(second) = cx.image_decode(element) else {
            panic!("a window's");
        };
        let queued = tasks(cx, document);
        assert_eq!(queued[0].1, ImageTaskAction::Decode { promise: second });
        assert!(cx.take_ready_decode(element, second));
        // One whose image was replaced (by another available one) before
        // its task: rejected.
        let other = img(cx, document, "o.png");
        run_updates(cx);
        cx.image_fetched("https://example.test/o.png", Some(image(2)), true);
        tasks(cx, document);
        let dom::ImageDecode::Pending(replaced) = cx.image_decode(element) else {
            panic!("a window's");
        };
        cx.set_attribute(element, "src", "o.png");
        assert!(!cx.take_ready_decode(element, replaced));
        let _ = other;
        tasks(cx, document);
        // Asked, then `src` changed before the microtask: rejected.
        cx.set_attribute(element, "src", "b.png");
        let dom::ImageDecode::Pending(third) = cx.image_decode(element) else {
            panic!("a window's");
        };
        cx.set_attribute(element, "src", "c.png");
        let queued = tasks(cx, document);
        assert!(
            queued
                .iter()
                .any(|(at, action)| elise::Gc::ptr_eq(*at, element)
                    && *action == ImageTaskAction::Reject { promise: third })
        );
        // Of a document with no window: rejected now.
        let inert = cx.create_document(true);
        let other = img(cx, inert, "https://example.test/a.png");
        assert_eq!(cx.image_decode(other), dom::ImageDecode::Reject);
    });
}

#[test]
fn adoption_updates_the_image_data() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let inert = cx.create_document(true);
        let element = img(cx, inert, "https://example.test/a.png");
        run_updates(cx);
        let document = window_document(cx);
        let body = cx.create_element(document, QualName::html("body"));
        cx.append_child(document, body).unwrap();
        cx.append_child(body, element).unwrap();
        assert!(cx.image_update_queued(element));
        run_updates(cx);
        assert!(cx.load_event_delayed(document));
    });
    assert_eq!(fetched_urls(&dom), ["https://example.test/a.png"]);
}

/// In a `<picture>`: an `<img>` coming or going, a `<source>` before it
/// coming or going or changing its `srcset`, `sizes`, `media` or `type`
/// update its image data (HTML's relevant mutations); a `<source>` after
/// it, another attribute, or another parent don't.
#[test]
fn a_pictures_relevant_mutations() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = window_document(cx);
        let picture = cx.create_element(document, QualName::html("picture"));
        let source = cx.create_element(document, QualName::html("source"));
        cx.append_child(picture, source).unwrap();
        let element = img(cx, document, "a.png");
        run_updates(cx);
        let queued = || {
            let queued = cx.image_update_queued(element);
            run_updates(cx);
            queued
        };
        cx.append_child(picture, element).unwrap();
        assert!(queued(), "into a <picture>");
        for (name, value) in [
            ("srcset", "b.png"),
            ("sizes", "1px"),
            ("media", "all"),
            ("type", "image/png"),
        ] {
            cx.set_attribute(source, name, value);
            assert!(queued(), "{name}");
        }
        cx.set_attribute(source, "title", "x");
        assert!(!queued(), "another attribute");
        let after = cx.create_element(document, QualName::html("source"));
        cx.append_child(picture, after).unwrap();
        assert!(!queued(), "a <source> after it");
        cx.set_attribute(after, "srcset", "c.png");
        assert!(!queued(), "a <source> after it changed");
        let before = cx.create_element(document, QualName::html("source"));
        cx.insert(picture, before, Some(source));
        assert!(queued(), "a <source> before it came");
        cx.remove(before);
        assert!(queued(), "a <source> before it went");
        // Out of the <picture>, its image had: available at once, `load`.
        cx.image_fetched("https://example.test/a.png", Some(image(1)), true);
        tasks(cx, document);
        cx.remove(element);
        assert_eq!(tasks(cx, document).len(), 1, "out of the <picture>");
        // Out of one: a <source> before it in another parent is nothing.
        let div = cx.create_element(document, QualName::html("div"));
        let other = cx.create_element(document, QualName::html("source"));
        cx.append_child(div, other).unwrap();
        cx.append_child(div, element).unwrap();
        cx.set_attribute(other, "srcset", "d.png");
        assert!(!queued(), "a <source> of a <div>");
    });
}

/// The `<img>`s that use `srcset` or a `<picture>` are their document's to
/// select again as the environment changes: listed at their update, once;
/// those that no longer use them, or left for another document, aren't.
#[test]
fn the_images_to_select_again() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = window_document(cx);
        let plain = img(cx, document, "a.png");
        let set = img(cx, document, "a.png");
        cx.set_attribute(set, "srcset", "b.png 2x");
        let picture = cx.create_element(document, QualName::html("picture"));
        let pictured = img(cx, document, "a.png");
        cx.append_child(picture, pictured).unwrap();
        // Selected by the engine; here, as the `src` alone.
        run_updates(cx);
        let listed = cx.responsive_images(document);
        assert_eq!(listed.len(), 2);
        assert!(!listed.iter().any(|&at| elise::Gc::ptr_eq(at, plain)));
        cx.set_attribute(set, "srcset", "c.png 2x");
        run_updates(cx);
        assert_eq!(cx.responsive_images(document).len(), 2, "listed once");
        cx.remove_attribute(set, "srcset");
        assert_eq!(cx.responsive_images(document).len(), 1, "no longer");
        cx.set_attribute(set, "srcset", "d.png 2x");
        run_updates(cx);
        let other = window_document(cx);
        cx.adopt_node(set, other);
        run_updates(cx);
        let listed = cx.responsive_images(document);
        assert!(
            !listed.iter().any(|&at| elise::Gc::ptr_eq(at, set)),
            "another document's"
        );
        assert!(listed.iter().any(|&at| elise::Gc::ptr_eq(at, pictured)));
        assert_eq!(cx.responsive_images(other).len(), 1, "its new document's");
    });
}

/// A source's density: the natural size is the image's over it (truncated
/// for `naturalWidth`, as Chrome's; rounded for its box); the same image at
/// another density changes it alone.
#[test]
fn a_density_is_the_natural_sizes() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = window_document(cx);
        let element = img(cx, document, "a.png");
        let selected = Some(("a.png".to_owned(), 2.0));
        for element in cx.take_image_updates() {
            cx.run_image_update(element, selected.clone());
        }
        cx.image_fetched("https://example.test/a.png", Some(image(9)), true);
        assert_eq!(cx.image_natural_size(element).width, 4, "4.5 truncated");
        assert_eq!(shows(cx, element), Some(5), "4.5 rounded");
        assert!(cx.set_image_density(element, "https://example.test/a.png", 0.5));
        assert_eq!(cx.image_natural_size(element).width, 18);
        assert!(
            !cx.set_image_density(element, "https://example.test/b.png", 1.0),
            "another image"
        );
    });
}

/// An SVG image the host made: its natural size as `naturalWidth` says it
/// (one missing through the other and its ratio, else 300×150, with a
/// ratio alone the height through it), over its source's density where
/// the image gave the dimension (not the default's), as layout's
/// dimensions are, and as what a canvas draws: with only what it says itself.
#[test]
fn an_svg_images_natural_size() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = window_document(cx);
        let element = img(cx, document, "a.svg");
        let plain = img(cx, document, "b.svg");
        let wide = img(cx, document, "c.svg");
        for element in cx.take_image_updates() {
            let selected = cx.image_src(element).map(|(src, _)| (src, 2.0));
            cx.run_image_update(element, selected);
        }
        let natural = gfx::svg::SvgNaturalSize {
            width: Some(20.0),
            height: None,
            ratio: Some(2.0),
        };
        cx.image_fetched(
            "https://example.test/a.svg",
            Some(dom::Image::Svg(dom::SvgImageRef::new(7), natural)),
            true,
        );
        let none = gfx::svg::SvgNaturalSize {
            width: None,
            height: None,
            ratio: Some(3.0),
        };
        cx.image_fetched(
            "https://example.test/b.svg",
            Some(dom::Image::Svg(dom::SvgImageRef::new(8), none)),
            true,
        );
        let width_alone = gfx::svg::SvgNaturalSize {
            width: Some(20.0),
            height: None,
            ratio: None,
        };
        cx.image_fetched(
            "https://example.test/c.svg",
            Some(dom::Image::Svg(dom::SvgImageRef::new(9), width_alone)),
            true,
        );
        assert_eq!(cx.image_natural_size(element), gfx::Size::new(10, 5));
        assert_eq!(
            cx.image_natural_size(plain),
            gfx::Size::new(300, 100),
            "the default's"
        );
        assert_eq!(cx.image_natural_size(wide), gfx::Size::new(10, 150));
        match cx.image_state(element) {
            Some(ImageState::Loaded(dom::Image::Svg(image, shown))) if image.id() == 7 => {
                assert_eq!(
                    shown,
                    gfx::svg::SvgNaturalSize {
                        width: Some(10.0),
                        height: None,
                        ratio: Some(2.0)
                    }
                )
            }
            _ => panic!("the SVG image"),
        }
        let as_canvases_draw = |element| match cx.image_for_canvas(element) {
            dom::ImageForCanvas::Svg(svg) => (
                svg.image.id(),
                svg.natural.width,
                svg.natural.ratio,
                svg.origin_clean,
            ),
            _ => panic!("the SVG image"),
        };
        assert_eq!(as_canvases_draw(element), (7, Some(10.0), Some(2.0), true));
        assert_eq!(as_canvases_draw(plain), (8, None, Some(3.0), true));
        assert_eq!(as_canvases_draw(wide), (9, Some(10.0), None, true));
    });
}

/// An image the list is loading is waited for at once (Blink's memory cache
/// has it): no microtask, one fetch; put into a `<picture>` then, its
/// update selects the same image, the request goes on, its `decode()`
/// standing (WPT's `image-decode-with-quick-attach.html`).
#[test]
fn an_image_loading_is_taken_at_once() {
    let mut dom = crate::run::dom();
    let (document, second, promise) = dom.mutate(|cx| {
        let document = window_document(cx);
        img(cx, document, "a.png");
        run_updates(cx);
        let second = img(cx, document, "a.png");
        assert!(!cx.image_update_queued(second), "at once");
        assert_eq!(
            state(cx, second),
            Some((
                ImageRequestState::Unavailable,
                "https://example.test/a.png".into()
            ))
        );
        let dom::ImageDecode::Pending(promise) = cx.image_decode(second) else {
            panic!("a window's");
        };
        let picture = cx.create_element(document, QualName::html("picture"));
        cx.append_child(picture, second).unwrap();
        run_updates(cx);
        assert!(
            tasks(cx, document).is_empty(),
            "nothing rejected, no event yet"
        );
        (cx.root(document), cx.root(second), promise)
    });
    assert_eq!(fetched_urls(&dom), ["https://example.test/a.png"]);
    dom.mutate(|cx| {
        let (document, second) = (document.get(cx.gc), second.get(cx.gc));
        cx.image_fetched("https://example.test/a.png", Some(image(3)), true);
        let fired: Vec<_> = tasks(cx, document)
            .into_iter()
            .filter(|(element, _)| elise::Gc::ptr_eq(*element, second))
            .collect();
        assert_eq!(fired.len(), 1);
        assert_eq!(event(cx, second, fired[0].1).unwrap().decodes, [promise]);
    });
}

/// With `srcset` or in a `<picture>`, an update keeps the image till its
/// microtask selects (no source at once is a `src`'s alone); the same image
/// the current has is kept, its `decode()` standing, `load` again.
#[test]
fn a_responsive_images_update_keeps_its_image() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = window_document(cx);
        let picture = cx.create_element(document, QualName::html("picture"));
        let source = cx.create_element(document, QualName::html("source"));
        cx.append_child(picture, source).unwrap();
        let element = cx.create_element(document, QualName::html("img"));
        cx.set_attribute(element, "srcset", "a.png");
        cx.append_child(picture, element).unwrap();
        let select = |cx: &Cx<'_, '_>| {
            for at in cx.take_image_updates() {
                cx.run_image_update(at, Some(("a.png".to_owned(), 1.0)));
            }
        };
        select(cx);
        cx.image_fetched("https://example.test/a.png", Some(image(6)), true);
        tasks(cx, document);
        let dom::ImageDecode::Pending(promise) = cx.image_decode(element) else {
            panic!("a window's");
        };
        cx.set_attribute(element, "sizes", "10px");
        assert_eq!(shows(cx, element), Some(6), "kept till selected");
        cx.set_attribute(source, "media", "print");
        select(cx);
        assert_eq!(shows(cx, element), Some(6));
        assert!(!cx.image_has_pending_request(element));
        let queued = tasks(cx, document);
        assert!(queued.contains_decode(element, promise));
        assert!(cx.take_ready_decode(element, promise), "the same request");
        assert!(
            queued
                .iter()
                .any(|(at, action)| elise::Gc::ptr_eq(*at, element)
                    && matches!(action, ImageTaskAction::Event { load: true, .. })),
            "load again"
        );
    });
}

trait ContainsDecode<'gc> {
    fn contains_decode(&self, element: NodeRef<'gc>, promise: u64) -> bool;
}

impl<'gc> ContainsDecode<'gc> for Vec<(NodeRef<'gc>, ImageTaskAction)> {
    fn contains_decode(&self, element: NodeRef<'gc>, promise: u64) -> bool {
        self.iter().any(|(at, action)| {
            elise::Gc::ptr_eq(*at, element) && *action == ImageTaskAction::Decode { promise }
        })
    }
}

/// A lazy `<img>` (its `loading` lazy, a window) waits for its lazy load:
/// not fetched, its document's lazy load observer observing it, its load
/// event not delayed; resumed, fetched (still not delaying), no longer
/// observed, and its `load` fires once it comes.
#[test]
fn a_lazy_image_waits_for_its_lazy_load() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = window_document(cx);
        let element = cx.create_element(document, QualName::html("img"));
        cx.set_attribute(element, "loading", "LAZY");
        cx.set_attribute(element, "src", "a.png");
        run_updates(cx);
        assert!(cx.image_waits_for_lazy_load(element));
        assert_eq!(
            state(cx, element),
            Some((
                ImageRequestState::Unavailable,
                "https://example.test/a.png".to_owned()
            ))
        );
        assert!(!cx.load_event_delayed(document));
        let window = cx.window_of(document).unwrap();
        let observers = cx.window_intersection_observers(window);
        assert_eq!(observers.len(), 1);
        assert_eq!(
            cx.intersection_observer_options(observers[0]).purpose,
            dom::IntersectionObserverPurpose::LazyLoad
        );
        assert_eq!(cx.intersection_observations(observers[0]).len(), 1);
        // The same `src` again: it still waits.
        cx.set_attribute(element, "src", "a.png");
        run_updates(cx);
        assert!(cx.image_waits_for_lazy_load(element));
        cx.resume_lazy_image(element);
        assert!(cx.image_update_queued(element));
        assert!(
            cx.intersection_observations(observers[0]).is_empty(),
            "unobserved"
        );
        run_updates(cx);
        assert!(!cx.image_waits_for_lazy_load(element));
        assert!(
            !cx.load_event_delayed(document),
            "a lazy one doesn't delay it"
        );
        cx.image_fetched("https://example.test/a.png", Some(image(3)), true);
        assert_eq!(shows(cx, element), Some(3));
        let events: Vec<bool> = tasks(cx, document)
            .into_iter()
            .filter_map(|(element, action)| event(cx, element, action).map(|e| e.load))
            .collect();
        assert_eq!(events, [true]);
        // Resumed again: nothing waits, nothing done.
        cx.resume_lazy_image(element);
        assert!(!cx.image_update_queued(element));
    });
    assert_eq!(fetched_urls(&dom), ["https://example.test/a.png"]);
}

/// A lazy `<img>` takes an image the list of available images has at once
/// (Chrome's `ShouldLoadImmediately`); one in a document with no window
/// isn't lazy (scripting is disabled).
#[test]
fn a_lazy_image_takes_an_available_one() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = window_document(cx);
        let first = img(cx, document, "a.png");
        run_updates(cx);
        cx.image_fetched("https://example.test/a.png", Some(image(3)), true);
        let element = cx.create_element(document, QualName::html("img"));
        cx.set_attribute(element, "loading", "lazy");
        cx.set_attribute(element, "src", "a.png");
        run_updates(cx);
        assert!(!cx.image_waits_for_lazy_load(element));
        assert_eq!(shows(cx, element), Some(3));
        // One with `srcset` selects in its microtask: there too.
        let responsive = cx.create_element(document, QualName::html("img"));
        cx.set_attribute(responsive, "loading", "lazy");
        cx.set_attribute(responsive, "srcset", "a.png 1x");
        cx.set_attribute(responsive, "src", "a.png");
        run_updates(cx);
        assert!(!cx.image_waits_for_lazy_load(responsive));
        assert_eq!(shows(cx, responsive), Some(3));
        let _ = first;
    });
}

/// A lazy `<img>` showing its image, given another `src`: the new request
/// (the pending one, the old image showing) waits for its lazy load, and
/// resumed is fetched.
#[test]
fn a_lazy_pending_request_waits_and_resumes() {
    let mut dom = crate::run::dom();
    let element = dom.mutate(|cx| {
        let document = window_document(cx);
        let element = cx.create_element(document, QualName::html("img"));
        cx.set_attribute(element, "src", "a.png");
        run_updates(cx);
        cx.image_fetched("https://example.test/a.png", Some(image(3)), true);
        cx.set_attribute(element, "loading", "lazy");
        cx.set_attribute(element, "src", "b.png");
        run_updates(cx);
        assert!(cx.image_has_pending_request(element));
        assert!(cx.image_waits_for_lazy_load(element));
        assert_eq!(shows(cx, element), Some(3), "the old image showing");
        cx.root(element)
    });
    assert_eq!(fetched_urls(&dom), ["https://example.test/a.png"]);
    dom.mutate(|cx| {
        let element = element.get(cx.gc);
        cx.resume_lazy_image(element);
        run_updates(cx);
        assert!(!cx.image_waits_for_lazy_load(element));
    });
    assert_eq!(fetched_urls(&dom), ["https://example.test/b.png"]);
}

/// `loading` eager resumes one that waits: fetched, and (the update having
/// begun lazy) its load still not delayed. The parser sets `src` before
/// `loading`: the update, its microtask not run yet, begins as lazy as
/// `loading` is then (Blink's parser sets every attribute first).
#[test]
fn loading_eager_resumes_and_an_update_begins_as_lazy_as_loading_is() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = window_document(cx);
        let element = cx.create_element(document, QualName::html("img"));
        cx.set_attribute(element, "src", "a.png");
        cx.set_attribute(element, "loading", "lazy");
        run_updates(cx);
        assert!(cx.image_waits_for_lazy_load(element));
        cx.set_attribute(element, "loading", "eager");
        assert!(cx.image_update_queued(element));
        run_updates(cx);
        assert!(!cx.image_waits_for_lazy_load(element));
        assert!(!cx.load_event_delayed(document));
        // An update that begins eager delays it.
        let other = img(cx, document, "b.png");
        run_updates(cx);
        assert!(cx.load_event_delayed(document));
        let _ = other;
    });
    assert_eq!(
        fetched_urls(&dom),
        ["https://example.test/a.png", "https://example.test/b.png"]
    );
}

/// The document's observer of its lazy `<img>`s with `sizes="auto"`:
/// made at the first, first among the window's resize observers, and
/// what allows auto-sizes (lazy, `sizes` `auto` or starting with
/// `auto,`).
#[test]
fn the_auto_sizes_observer() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = window_document(cx);
        let window = cx.window_of(document).unwrap();
        let script = cx.create_resize_observer(window);
        let element = cx.create_element(document, QualName::html("img"));
        for (loading, sizes, allows) in [
            ("lazy", "auto", true),
            ("lazy", "AUTO, 100px", true),
            ("lazy", "auto 100px", false),
            ("eager", "auto", false),
        ] {
            cx.set_attribute(element, "loading", loading);
            cx.set_attribute(element, "sizes", sizes);
            assert_eq!(cx.allows_auto_sizes(element), allows, "{loading} {sizes}");
        }
        cx.observe_auto_sizes(element, true);
        let observers = cx.window_resize_observers(window);
        assert_eq!(observers.len(), 2);
        assert_eq!(
            cx.native_resize_observer_of(observers[0]),
            Some(NativeResizeObserver::AutoSizes)
        );
        assert!(elise::Gc::ptr_eq(observers[1], script));
        assert_eq!(cx.resize_observations(observers[0]).len(), 1);
        cx.observe_auto_sizes(element, false);
        assert!(cx.resize_observations(observers[0]).is_empty());
    });
}

/// An `<img>` nothing else holds (a `new Image()`) stays alive while its
/// request waits for its image: its window holds it, and lets it go once
/// the image came (the task queued holds it then), so that its `load`
/// still fires.
#[test]
fn a_waiting_image_is_held_by_its_window() {
    let mut dom = crate::run::dom();
    let (document, id) = dom.mutate(|cx| {
        let document = window_document(cx);
        let element = img(cx, document, "held.png");
        run_updates(cx);
        (cx.root(document), cx.node_id(element))
    });
    let _ = dom.take_microtasks();
    assert_eq!(fetched_urls(&dom), ["https://example.test/held.png"]);
    dom.collect();
    dom.read(|cx| {
        let window = cx.window_of(document.get(cx.gc)).unwrap();
        assert!(cx.node_by_id(id).is_some(), "held while it waits");
        assert_eq!(cx.pending_images_for_testing(window), 1);
    });
    dom.mutate(|cx| {
        cx.image_fetched("https://example.test/held.png", Some(image(3)), true);
        let window = cx.window_of(document.get(cx.gc)).unwrap();
        assert_eq!(
            cx.pending_images_for_testing(window),
            0,
            "its task holds it now"
        );
    });
    dom.collect();
    dom.mutate(|cx| {
        let document = document.get(cx.gc);
        let tasks = tasks(cx, document);
        assert_eq!(tasks.len(), 1);
        assert_eq!(cx.node_id(tasks[0].0), id);
    });
    dom.collect();
    dom.read(|cx| {
        assert!(
            cx.node_by_id(id).is_none(),
            "nothing holds it after its task"
        )
    });
}

#[test]
fn referrerpolicy_relevant_mutations_compare_canonical_state() {
    let mut dom = crate::run::dom();
    let (document, element) = dom.mutate(|cx| {
        let document = window_document(cx);
        let element = img(cx, document, "a.png");
        run_updates(cx);
        cx.image_fetched("https://example.test/a.png", None, true);
        (cx.root(document), cx.root(element))
    });
    let mut queued_after = |value: Option<&str>| {
        dom.mutate(|cx| {
            let el = element.get(cx.gc);
            match value {
                Some(v) => cx.set_attribute(el, "referrerpolicy", v),
                None => {
                    cx.remove_attribute(el, "referrerpolicy");
                }
            }
            let queued = cx.image_update_queued(el);
            if queued {
                run_updates(cx);
                cx.image_fetched("https://example.test/a.png", None, true);
            }
            queued
        })
    };

    // Absent -> invalid stays in the default state.
    assert!(!queued_after(Some("invalid")));
    // Invalid -> other invalid stays in the default state.
    assert!(!queued_after(Some("other-invalid")));
    // Invalid -> empty stays in the default state.
    assert!(!queued_after(Some("")));
    // Empty -> empty stays in the default state.
    assert!(!queued_after(Some("")));
    // Empty -> invalid stays in the default state.
    assert!(!queued_after(Some("bogus")));
    // Invalid -> absent stays in the default state.
    assert!(!queued_after(None));

    // Default -> `no-referrer` is a state change.
    assert!(queued_after(Some("no-referrer")));
    // Case-only change stays in `no-referrer`.
    assert!(!queued_after(Some("NO-REFERRER")));
    // `no-referrer` -> `origin` is a state change and snapshots onto ImageFetch.
    assert!(queued_after(Some("origin")));
    let _ = dom.take_image_fetches();
    dom.mutate(|cx| {
        cx.set_document_referrer_policy(document.get(cx.gc), dom::ReferrerPolicy::NoReferrer);
        cx.set_attribute(element.get(cx.gc), "src", "b.png");
        run_updates(cx);
    });
    let fetches = dom.take_image_fetches();
    assert_eq!(fetches.len(), 1);
    assert_eq!(fetches[0].referrer_policy, dom::ReferrerPolicy::Origin);
}

#[test]
fn script_cors_from_attribute_and_as_keyword() {
    for value in [
        "",
        "anonymous",
        "ANONYMOUS",
        "bogus",
        // HTML's CORS settings attribute does not strip ASCII whitespace.
        " use-credentials",
        "use-credentials ",
        "\tuse-credentials",
    ] {
        let parsed = dom::ScriptCors::from_attribute(value);
        assert_eq!(parsed, dom::ScriptCors::Anonymous, "{value:?}");
        assert_eq!(parsed.as_keyword(), "anonymous");
    }
    for value in ["use-credentials", "USE-CREDENTIALS", "Use-Credentials"] {
        let parsed = dom::ScriptCors::from_attribute(value);
        assert_eq!(parsed, dom::ScriptCors::UseCredentials, "{value:?}");
        assert_eq!(parsed.as_keyword(), "use-credentials");
    }
}

#[test]
fn crossorigin_relevant_mutations_compare_canonical_state() {
    let mut dom = crate::run::dom();
    let element = dom.mutate(|cx| {
        let document = window_document(cx);
        let element = img(cx, document, "a.png");
        run_updates(cx);
        cx.root(element)
    });
    let initial = dom.take_image_fetches();
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].key.cors, None);
    dom.mutate(|cx| cx.image_fetched_for(&initial[0].key, None, true));

    let mut mutate_attr = |value: Option<&str>| -> Option<Option<dom::ScriptCors>> {
        let queued = dom.mutate(|cx| {
            let el = element.get(cx.gc);
            match value {
                Some(v) => cx.set_attribute(el, "crossorigin", v),
                None => {
                    cx.remove_attribute(el, "crossorigin");
                }
            }
            let queued = cx.image_update_queued(el);
            if queued {
                run_updates(cx);
            }
            queued
        });
        if !queued {
            assert!(dom.take_image_fetches().is_empty());
            return None;
        }
        let fetches = dom.take_image_fetches();
        assert_eq!(fetches.len(), 1);
        let cors = fetches[0].key.cors;
        dom.mutate(|cx| cx.image_fetched_for(&fetches[0].key, None, true));
        Some(cors)
    };

    // Absent -> empty switches from No CORS to Anonymous.
    assert_eq!(
        mutate_attr(Some("")),
        Some(Some(dom::ScriptCors::Anonymous))
    );
    // Changes inside the Anonymous state do not restart "update the image data".
    assert_eq!(mutate_attr(Some("anonymous")), None);
    assert_eq!(mutate_attr(Some("ANONYMOUS")), None);
    assert_eq!(mutate_attr(Some("invalid")), None);
    assert_eq!(mutate_attr(Some(" use-credentials ")), None);
    // Anonymous -> UseCredentials restarts with UseCredentials.
    assert_eq!(
        mutate_attr(Some("use-credentials")),
        Some(Some(dom::ScriptCors::UseCredentials))
    );
    // Case-only changes inside UseCredentials stay in the same state.
    assert_eq!(mutate_attr(Some("USE-CREDENTIALS")), None);
    assert_eq!(mutate_attr(Some("Use-Credentials")), None);
    // UseCredentials -> Anonymous (explicit or empty) restarts.
    assert_eq!(
        mutate_attr(Some("anonymous")),
        Some(Some(dom::ScriptCors::Anonymous))
    );
    assert_eq!(
        mutate_attr(Some("use-credentials")),
        Some(Some(dom::ScriptCors::UseCredentials))
    );
    assert_eq!(
        mutate_attr(Some("")),
        Some(Some(dom::ScriptCors::Anonymous))
    );
    // Removing the attribute switches back to No CORS.
    assert_eq!(mutate_attr(None), Some(None));
    // Removing an already-absent attribute is a no-op.
    assert_eq!(mutate_attr(None), None);
}

#[test]
fn image_cache_key_isolates_cors_modes_and_origins() {
    let mut dom = crate::run::dom();
    fn origin_clean_of<'gc>(cx: &Cx<'_, 'gc>, el: NodeRef<'gc>) -> bool {
        match cx.image_for_canvas(el) {
            dom::ImageForCanvas::Image { origin_clean, .. } => origin_clean,
            _ => panic!("expected loaded raster image"),
        }
    }
    fn doc_at<'gc>(cx: &Cx<'_, 'gc>, url: &str) -> NodeRef<'gc> {
        let doc = cx.create_document(true);
        cx.create_window(doc);
        cx.set_document_url(doc, url);
        doc
    }

    // 1. Same document, same URL under No CORS / Anonymous / UseCredentials:
    //    3 distinct keys; concurrent responses settle independently with
    //    their own `origin_clean` flags, and survive `release_document_images`.
    let (doc_a, no_cors, anon, creds) = dom.mutate(|cx| {
        let doc = doc_at(cx, "https://a.example.test/page1");
        let no_cors = img(cx, doc, "https://cdn.example.test/pic.png");
        let anon = cx.create_element(doc, QualName::html("img"));
        cx.set_attribute(anon, "crossorigin", "");
        cx.set_attribute(anon, "src", "https://cdn.example.test/pic.png");
        let creds = cx.create_element(doc, QualName::html("img"));
        cx.set_attribute(creds, "crossorigin", "use-credentials");
        cx.set_attribute(creds, "src", "https://cdn.example.test/pic.png");
        run_updates(cx);
        (
            cx.root(doc),
            cx.root(no_cors),
            cx.root(anon),
            cx.root(creds),
        )
    });
    let fetches = dom.take_image_fetches();
    assert_eq!(fetches.len(), 3);
    assert_eq!(fetches[0].key.cors, None);
    assert_eq!(fetches[1].key.cors, Some(dom::ScriptCors::Anonymous));
    assert_eq!(fetches[2].key.cors, Some(dom::ScriptCors::UseCredentials));
    assert_eq!(fetches[0].key.origin, fetches[1].key.origin);
    assert_eq!(fetches[1].key.origin, fetches[2].key.origin);

    // Settle `anonymous` first (clean), then `no-cors` (tainted), then `creds` (clean).
    dom.mutate(|cx| {
        cx.image_fetched_for(&fetches[1].key, Some(image(2)), true);
        assert_eq!(shows(cx, anon.get(cx.gc)), Some(2));
        assert_eq!(shows(cx, no_cors.get(cx.gc)), None);
        assert_eq!(shows(cx, creds.get(cx.gc)), None);

        cx.image_fetched_for(&fetches[0].key, Some(image(1)), false);
        cx.image_fetched_for(&fetches[2].key, Some(image(3)), true);

        assert_eq!(shows(cx, no_cors.get(cx.gc)), Some(1));
        assert_eq!(shows(cx, anon.get(cx.gc)), Some(2));
        assert_eq!(shows(cx, creds.get(cx.gc)), Some(3));
        assert!(!origin_clean_of(cx, no_cors.get(cx.gc)));
        assert!(origin_clean_of(cx, anon.get(cx.gc)));
        assert!(origin_clean_of(cx, creds.get(cx.gc)));
    });

    // 2. Same-origin document hits the cache synchronously and preserves `origin_clean`.
    dom.mutate(|cx| {
        let same = doc_at(cx, "https://a.example.test/page2");
        let same_no_cors = img(cx, same, "https://cdn.example.test/pic.png");
        let same_anon = cx.create_element(same, QualName::html("img"));
        cx.set_attribute(same_anon, "crossorigin", "anonymous");
        cx.set_attribute(same_anon, "src", "https://cdn.example.test/pic.png");
        assert_eq!(shows(cx, same_no_cors), Some(1));
        assert_eq!(shows(cx, same_anon), Some(2));
        assert!(!origin_clean_of(cx, same_no_cors));
        assert!(origin_clean_of(cx, same_anon));
        run_updates(cx);
    });
    assert!(dom.take_image_fetches().is_empty());

    // 3. Cross-origin (even same-site) tuple document sharing the DOM must NOT
    //    reuse `a`'s `no-cors` entry or its `origin_clean`.
    let other_img = dom.mutate(|cx| {
        let doc_cdn = doc_at(cx, "https://cdn.example.test/frame");
        let clean = img(cx, doc_cdn, "https://cdn.example.test/pic.png");
        assert_eq!(shows(cx, clean), None, "must not hit a.example.test entry");
        run_updates(cx);
        cx.root(clean)
    });
    let cdn_fetches = dom.take_image_fetches();
    assert_eq!(cdn_fetches.len(), 1);
    assert_ne!(cdn_fetches[0].key.origin, fetches[0].key.origin);
    dom.mutate(|cx| {
        cx.image_fetched_for(&cdn_fetches[0].key, Some(image(9)), true);
        assert_eq!(shows(cx, other_img.get(cx.gc)), Some(9));
        assert!(origin_clean_of(cx, other_img.get(cx.gc)));
        // `a`'s no-cors element stays tainted.
        assert!(!origin_clean_of(cx, no_cors.get(cx.gc)));
    });

    // 4. `origin_clean` lives on the request and survives `release_document_images`.
    dom.mutate(|cx| {
        cx.release_document_images(doc_a.get(cx.gc));
        assert!(!origin_clean_of(cx, no_cors.get(cx.gc)));
        assert!(origin_clean_of(cx, anon.get(cx.gc)));
        assert!(origin_clean_of(cx, creds.get(cx.gc)));
    });
}

#[test]
fn opaque_origin_image_cache_keys_are_stable_and_isolated() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let tuple_parent = cx.create_document(true);
        cx.create_window(tuple_parent);
        cx.commit_document_origin(tuple_parent, Some("https://a.example.test/"), false, None);
        let parent_img = img(cx, tuple_parent, "https://a.example.test/p.png");
        run_updates(cx);
        let key = cx.image_cache_key(tuple_parent, "https://a.example.test/p.png".into(), None);
        cx.image_fetched_for(&key, Some(image(4)), true);
        assert_eq!(shows(cx, parent_img), Some(4));

        // Sandboxed child of tuple parent gets its own opaque `Document` key.
        let sandboxed_a = cx.create_document(true);
        cx.create_window(sandboxed_a);
        cx.commit_document_origin(
            sandboxed_a,
            Some("https://a.example.test/"),
            true,
            Some(tuple_parent),
        );
        assert_eq!(
            cx.image_origin_key(sandboxed_a),
            cx.image_origin_key(sandboxed_a),
            "opaque key must be stable across calls"
        );
        assert_ne!(
            cx.image_origin_key(sandboxed_a),
            cx.image_origin_key(tuple_parent)
        );
        let first = img(cx, sandboxed_a, "https://a.example.test/p.png");
        assert_eq!(
            shows(cx, first),
            None,
            "sandboxed child does not hit parent"
        );
        run_updates(cx);
        let key_a = cx.image_cache_key(sandboxed_a, "https://a.example.test/p.png".into(), None);
        cx.image_fetched_for(&key_a, Some(image(7)), false);
        assert_eq!(shows(cx, first), Some(7));

        // Same opaque document hits its own cache synchronously.
        let second = img(cx, sandboxed_a, "https://a.example.test/p.png");
        assert_eq!(shows(cx, second), Some(7));

        // Non-sandboxed `about:blank` child inherits `sandboxed_a`'s canonical origin.
        let inherited = cx.create_document(true);
        cx.create_window(inherited);
        cx.commit_document_origin(inherited, Some("about:blank"), false, Some(sandboxed_a));
        assert_eq!(
            cx.image_origin_key(inherited),
            cx.image_origin_key(sandboxed_a)
        );
        let child_hit = img(cx, inherited, "https://a.example.test/p.png");
        assert_eq!(shows(cx, child_hit), Some(7));

        // Distinct opaque document does NOT share `sandboxed_a`'s cache.
        let sandboxed_b = cx.create_document(true);
        cx.create_window(sandboxed_b);
        cx.commit_document_origin(sandboxed_b, Some("https://a.example.test/"), true, None);
        assert_ne!(
            cx.image_origin_key(sandboxed_b),
            cx.image_origin_key(sandboxed_a)
        );
        let isolated = img(cx, sandboxed_b, "https://a.example.test/p.png");
        assert_eq!(shows(cx, isolated), None);
    });
}

#[test]
fn lazy_image_respects_crossorigin_cache_and_resets_resuming_on_mutation() {
    let mut dom = crate::run::dom();
    let element = dom.mutate(|cx| {
        let document = window_document(cx);
        // Populate `no-cors` cache entry for `lazy.png`.
        let eager = img(cx, document, "lazy.png");
        run_updates(cx);
        cx.image_fetched("https://example.test/lazy.png", Some(image(5)), false);
        assert_eq!(shows(cx, eager), Some(5));

        // A lazy `<img>` with `crossorigin="anonymous"` must NOT hit the `no-cors` cache.
        let lazy = cx.create_element(document, QualName::html("img"));
        cx.set_attribute(lazy, "loading", "lazy");
        cx.set_attribute(lazy, "crossorigin", "anonymous");
        cx.set_attribute(lazy, "src", "lazy.png");
        run_updates(cx);
        assert_eq!(shows(cx, lazy), None);
        assert!(cx.image_waits_for_lazy_load(lazy));
        cx.root(lazy)
    });
    assert_eq!(fetched_urls(&dom), ["https://example.test/lazy.png"]);

    // Queue a lazy resumption, then mutate `crossorigin` before the microtask runs:
    // the fresh update resets `resuming`, keeping the new request lazy until resumed again.
    dom.mutate(|cx| {
        let lazy = element.get(cx.gc);
        cx.resume_lazy_image(lazy);
        cx.set_attribute(lazy, "crossorigin", "use-credentials");
        run_updates(cx);
        assert!(cx.image_waits_for_lazy_load(lazy));
    });
    assert!(dom.take_image_fetches().is_empty());

    // Resuming now fetches under `use-credentials`.
    dom.mutate(|cx| {
        let lazy = element.get(cx.gc);
        cx.resume_lazy_image(lazy);
        run_updates(cx);
        assert!(!cx.image_waits_for_lazy_load(lazy));
    });
    let fetches = dom.take_image_fetches();
    assert_eq!(fetches.len(), 1);
    assert_eq!(fetches[0].key.url, "https://example.test/lazy.png");
    assert_eq!(fetches[0].key.cors, Some(dom::ScriptCors::UseCredentials));
}

#[test]
fn stale_inflight_response_with_different_cors_or_origin_does_not_settle_request() {
    let mut dom = crate::run::dom();
    let element = dom.mutate(|cx| {
        let document = window_document(cx);
        let el = img(cx, document, "race.png");
        run_updates(cx);
        // Switch CORS mode while the `no-cors` fetch is still in flight.
        cx.set_attribute(el, "crossorigin", "anonymous");
        run_updates(cx);
        cx.root(el)
    });
    let fetches = dom.take_image_fetches();
    assert_eq!(fetches.len(), 2);
    assert_eq!(fetches[0].key.cors, None);
    assert_eq!(fetches[1].key.cors, Some(dom::ScriptCors::Anonymous));

    dom.mutate(|cx| {
        let el = element.get(cx.gc);
        // Late `no-cors` response must be ignored by the element's `anonymous` request.
        cx.image_fetched_for(&fetches[0].key, Some(image(1)), false);
        assert_eq!(shows(cx, el), None);
        assert_eq!(
            cx.image_request(el).map(|(s, _)| s),
            Some(ImageRequestState::Unavailable)
        );
        // Matching `anonymous` response settles it as origin-clean.
        cx.image_fetched_for(&fetches[1].key, Some(image(2)), true);
        assert_eq!(shows(cx, el), Some(2));
        assert!(matches!(
            cx.image_for_canvas(el),
            dom::ImageForCanvas::Image {
                origin_clean: true,
                ..
            }
        ));
    });
}

#[test]
fn clear_loaded_images_for_origin_evicts_matching_loaded_and_keeps_inflight_active_and_other_origins()
 {
    let mut dom = crate::run::dom();
    let (doc_root, active_img, inflight_img) = dom.mutate(|cx| {
        let document = window_document(cx);
        let a_loaded = img(cx, document, "loaded.png");
        let a_loading = img(cx, document, "inflight.png");
        let other = img(cx, document, "https://other.test/keep.png");
        run_updates(cx);
        cx.image_fetched("https://example.test/loaded.png", Some(image(10)), true);
        cx.image_fetched("https://other.test/keep.png", Some(image(20)), false);
        assert_eq!(shows(cx, a_loaded), Some(10));
        assert_eq!(shows(cx, other), Some(20));
        assert_eq!(shows(cx, a_loading), None);
        (cx.root(document), cx.root(a_loaded), cx.root(a_loading))
    });
    assert_eq!(
        fetched_urls(&dom),
        [
            "https://example.test/loaded.png",
            "https://example.test/inflight.png",
            "https://other.test/keep.png",
        ]
    );

    let origin_a = url::Url::parse("https://example.test/").unwrap().origin();
    dom.mutate(|cx| {
        // Opaque origin is a no-op and must not evict tuple origins.
        cx.clear_loaded_images_for_origin(&url::Origin::new_opaque());
        cx.clear_loaded_images_for_origin(&origin_a);

        // Active `<img>` keeps showing its already-held decoded image.
        assert_eq!(shows(cx, active_img.get(cx.gc)), Some(10));

        // New `<img>` for the cleared origin misses the memory cache and re-fetches.
        let doc = doc_root.get(cx.gc);
        let refetch = img(cx, doc, "loaded.png");
        // New `<img>` for another origin still hits the memory cache without fetching.
        let other_hit = img(cx, doc, "https://other.test/keep.png");
        run_updates(cx);
        assert_eq!(shows(cx, refetch), None);
        assert_eq!(shows(cx, other_hit), Some(20));

        // In-flight `Loading` entry for the cleared origin still settles when its response arrives.
        cx.image_fetched("https://example.test/inflight.png", Some(image(30)), true);
        assert_eq!(shows(cx, inflight_img.get(cx.gc)), Some(30));
    });
    assert_eq!(fetched_urls(&dom), ["https://example.test/loaded.png"]);
}

/// A `<video>`'s `poster` comes as an `<img>`'s `src` does, and the page waits for it,
/// but no event tells of it.
#[test]
fn a_poster_is_loaded_and_nothing_tells() {
    let mut dom = crate::run::dom();
    let (document, video) = dom.mutate(|cx| {
        let document = window_document(cx);
        let video = cx.create_element(document, QualName::html("video"));
        cx.set_attribute(video, "poster", "a.png");
        assert!(cx.image_update_queued(video));
        run_updates(cx);
        assert!(cx.load_event_delayed(document));
        assert!(matches!(cx.video_poster(video), Some(ImageState::Loading)));
        (cx.root(document), cx.root(video))
    });
    assert_eq!(fetched_urls(&dom), ["https://example.test/a.png"]);
    // It comes, then another that doesn't.
    for (image, is_there) in [(Some(image(7)), true), (None, false)] {
        dom.mutate(|cx| {
            let (document, video) = (document.get(cx.gc), video.get(cx.gc));
            let url = if is_there { "a.png" } else { "b.png" };
            cx.set_attribute(video, "poster", url);
            run_updates(cx);
            cx.image_fetched(&format!("https://example.test/{url}"), image, true);
            assert_eq!(shows(cx, video), is_there.then_some(7));
            assert_eq!(cx.video_poster(video).is_some(), is_there);
            let queued = tasks(cx, document);
            assert_eq!(queued.len(), 1);
            assert!(cx.load_event_delayed(document));
            let told = event(cx, video, queued[0].1).expect("its request's");
            assert!(told.load == is_there && !told.fire);
            assert!(!cx.load_event_delayed(document));
        });
        dom.take_image_fetches();
    }
}

/// Without any it asks for none; one that is taken away, empty or no URL is gone at once,
/// whatever file the element plays.
#[test]
fn a_poster_goes() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = window_document(cx);
        let video = cx.create_element(document, QualName::html("video"));
        cx.set_attribute(video, "src", "a.mp4");
        cx.set_attribute(video, "poster", "");
        assert!(!cx.image_update_queued(video));
        let audio = cx.create_element(document, QualName::html("audio"));
        cx.set_attribute(audio, "src", "a.mp3");
        cx.set_attribute(audio, "poster", "a.png");
        assert!(!cx.image_update_queued(audio));
        // How many tasks of it there are after.
        let put = |url: &str| {
            cx.set_attribute(video, "poster", url);
            run_updates(cx);
            cx.image_fetched("https://example.test/a.png", Some(image(7)), true);
            let window = cx.window_context(cx.window_of(document).unwrap());
            crate::run::take_element_tasks(cx, &[window])
                .iter()
                .filter(|(_, kind, _)| matches!(kind, ElementTaskKind::Image(_)))
                .count()
        };
        assert_eq!(put("a.png"), 1);
        assert_eq!(shows(cx, video), Some(7));
        cx.remove_attribute(video, "poster");
        assert_eq!(shows(cx, video), None);
        for bad in ["", "http://["] {
            put("a.png");
            assert_eq!(shows(cx, video), Some(7), "{bad}");
            assert_eq!(put(bad), 0, "{bad}");
            assert!(cx.video_poster(video).is_none(), "{bad}");
        }
    });
}

/// What says which image an `<img>` has, and when, is nothing to a poster: but in which
/// document it is, and `crossorigin`.
#[test]
fn a_poster_is_no_img() {
    let mut dom = crate::run::dom();
    let video = dom.mutate(|cx| {
        let document = window_document(cx);
        let picture = cx.create_element(document, QualName::html("picture"));
        let source = cx.create_element(document, QualName::html("source"));
        let video = cx.create_element(document, QualName::html("video"));
        for (name, value) in [
            ("srcset", "large.png 2x"),
            ("loading", "lazy"),
            ("referrerpolicy", "no-referrer"),
            ("crossorigin", ""),
            ("poster", "a.png"),
        ] {
            cx.set_attribute(video, name, value);
        }
        cx.set_attribute(source, "srcset", "other.png");
        cx.append_child(picture, source).unwrap();
        cx.append_child(picture, video).unwrap();
        assert!(!cx.image_uses_srcset_or_picture(video));
        run_updates(cx);
        assert!(cx.load_event_delayed(document));
        cx.root(video)
    });
    let fetches = dom.take_image_fetches();
    assert_eq!(fetches.len(), 1);
    assert_eq!(fetches[0].key.url, "https://example.test/a.png");
    assert_eq!(fetches[0].key.cors, Some(dom::ScriptCors::Anonymous));
    assert_eq!(
        fetches[0].referrer_policy,
        dom::ReferrerPolicy::default().effective()
    );
    dom.mutate(|cx| {
        let video = video.get(cx.gc);
        let other = window_document(cx);
        cx.set_document_url(other, "https://other.test/");
        cx.adopt_node(video, other);
        run_updates(cx);
        // One that has none isn't asked for by moving.
        let without = cx.create_element(cx.create_document(true), QualName::html("video"));
        cx.adopt_node(without, other);
        assert!(!cx.image_update_queued(without));
    });
    assert_eq!(fetched_urls(&dom), ["https://other.test/a.png"]);
}
