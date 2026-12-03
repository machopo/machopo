//! Pages: an object of the heap per page, found by its number until it
//! closes; its focus, its visibility, its browsing context group and its
//! session history are its alone, which its documents' windows read; a
//! document of no page is hidden and has no focus.

use dom::{Dom, QualName, SessionHistory};

#[test]
fn pages_are_numbered_and_found_until_they_close() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        assert!(cx.pages().is_empty() && cx.page(1).is_none());
        let a = cx.create_page(None, false, false);
        let b = cx.create_page(None, true, true);
        assert_eq!((cx.page_id(a), cx.page_id(b)), (1, 2));
        assert!(elise::Gc::ptr_eq(cx.page(2).unwrap(), b));
        assert_eq!(
            cx.pages()
                .iter()
                .map(|&p| cx.page_id(p))
                .collect::<Vec<_>>(),
            [1, 2],
            "in the order they were made"
        );
        // What each was made with.
        assert!(!cx.page_is_focused(a) && !cx.page_is_hidden(a));
        assert!(cx.page_is_focused(b) && cx.page_is_hidden(b));
        cx.close_page(1);
        assert!(cx.page(1).is_none());
        assert!(elise::Gc::ptr_eq(cx.page(2).unwrap(), b));
        // A number is not given twice.
        assert_eq!(cx.page_id(cx.create_page(None, false, false)), 3);
    });
}

#[test]
fn a_page_opened_from_another_is_of_its_group() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let a = cx.create_page(None, false, false);
        let opened = cx.create_page(Some(a), false, false);
        let other = cx.create_page(None, false, false);
        assert_eq!(cx.page_group(a), cx.page_group(opened));
        assert_ne!(cx.page_group(a), cx.page_group(other));
        // 0 is no page's: what a document of no page is of.
        assert!(cx.page_group(a) != 0 && cx.page_group(other) != 0);
    });
}

#[test]
fn a_windows_page_state_is_its_documents_pages() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let page = cx.create_page(None, false, false);
        let make = |of: Option<_>| {
            let document = cx.create_document(true);
            if of.is_some() {
                cx.set_frame_document(cx.create_frame(of), document);
            }
            (document, cx.create_window(document))
        };
        let (first, first_window) = make(Some(page));
        let (_, second_window) = make(Some(page));
        let (alone, alone_window) = make(None);
        assert!(elise::Gc::ptr_eq(cx.document_page(first).unwrap(), page));
        assert!(cx.document_page(alone).is_none());

        // Visible and without focus as the page is; a window of no page
        // is hidden, without focus.
        assert!(!cx.page_hidden(first_window) && !cx.page_focused(first_window));
        assert!(cx.page_hidden(alone_window) && !cx.page_focused(alone_window));

        // One state for every window of the page.
        cx.set_page_is_hidden(page, true);
        cx.set_page_is_focused(page, true);
        for window in [first_window, second_window] {
            assert!(cx.page_hidden(window) && cx.page_focused(window));
        }
        assert!(!cx.page_focused(alone_window));
        cx.set_page_is_hidden(page, false);
        assert!(!cx.page_hidden(second_window) && cx.page_hidden(alone_window));

        // A document that leaves its page reads no page's.
        if let Some(frame) = cx.frame_of_document(first) {
            cx.detach_frame(frame);
        }
        assert!(cx.page_hidden(first_window) && !cx.page_focused(first_window));
        assert!(cx.page_focused(second_window));
    });
}

#[test]
fn the_pages_focus_moves_its_documents_focus_states() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let page = cx.create_page(None, false, false);
        let document = cx.create_document(true);
        cx.set_frame_document(cx.create_frame(Some(page)), document);
        let window = cx.create_window(document);
        let html = cx.create_element(document, QualName::html("html"));
        cx.append_child(document, html).unwrap();
        cx.set_focused_element(document, Some(html), true);
        assert!(!cx.is_focused(html), "the page has no focus");

        cx.set_page_focused(window, true);
        assert!(cx.page_is_focused(page) && cx.is_focused(html));
        cx.set_page_focused(window, false);
        assert!(!cx.page_is_focused(page) && !cx.is_focused(html));

        // The page told first (as a page with several frame trees is):
        // the states follow when the window hears, not before.
        cx.set_page_is_focused(page, true);
        assert!(!cx.is_focused(html));
        // Already the page's: `set_page_focused` has nothing to do.
        cx.set_page_focused(window, true);
        assert!(!cx.is_focused(html));
        cx.page_focus_changed(window, true);
        assert!(cx.is_focused(html));
    });
}

#[test]
fn a_pages_session_history_is_its_own() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let a = cx.create_page(None, false, false);
        let b = cx.create_page(None, false, false);
        let document = cx.create_document(true);
        // A new page's, and a document of no page's: one entry.
        let new = SessionHistory {
            index: 0,
            length: 1,
        };
        assert_eq!(cx.page_session_history(a), new);
        assert_eq!(cx.document_session_history(document), new);

        cx.set_frame_document(cx.create_frame(Some(a)), document);
        cx.set_page_session_history(
            a,
            SessionHistory {
                index: 3,
                length: 6,
            },
        );
        assert_eq!(
            cx.document_session_history(document),
            SessionHistory {
                index: 3,
                length: 6
            }
        );
        assert_eq!(cx.page_session_history(b), new, "another page's is its own");

        // A new entry after the current one: those forward of it gone.
        cx.push_page_session_history_entry(a);
        assert_eq!(
            cx.page_session_history(a),
            SessionHistory {
                index: 4,
                length: 5
            }
        );
        // At least the entries to the current one.
        cx.set_page_session_history(
            b,
            SessionHistory {
                index: 4,
                length: 2,
            },
        );
        assert_eq!(
            cx.page_session_history(b),
            SessionHistory {
                index: 4,
                length: 5
            }
        );
    });
}

#[test]
fn a_closed_page_lives_while_a_document_is_of_it() {
    let mut dom = Dom::new();
    let document = dom.mutate(|cx| {
        let page = cx.create_page(None, true, false);
        let document = cx.create_document(true);
        cx.set_frame_document(cx.create_frame(Some(page)), document);
        cx.close_page(cx.page_id(page));
        cx.root(document)
    });
    dom.collect();
    dom.read(|cx| {
        let page = cx.document_page(document.get(cx.gc)).expect("its page");
        assert!(cx.page_is_focused(page) && cx.page_id(page) == 1);
        assert!(cx.page(1).is_none());
    });
}
