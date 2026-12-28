//! Web Storage's areas in the DOM: one copy of an area for every window
//! of it; what changes here queued for the host; the browser's news of
//! changes taken in, but not over a change made here and not told back
//! yet; `storage` events at the windows of the area but the source's.

use dom::{ElementTaskKind, StorageKind, StorageMutation, StorageSetResult};

/// The quota the host gives each area.
const QUOTA: usize = 10 * 1024 * 1024;

fn set(key: &str, value: &str) -> StorageMutation {
    StorageMutation::Set {
        key: key.to_owned(),
        value: value.to_owned(),
    }
}

/// A queued `storage` event's key, new value and kind.
type Event = (Option<String>, Option<String>, StorageKind);

/// The `storage` events queued at each of `windows`.
fn events<'gc>(cx: &dom::Cx<'_, 'gc>, windows: &[elise::Gc<'gc, dom::Window>]) -> Vec<Vec<Event>> {
    let contexts: Vec<_> = windows
        .iter()
        .map(|&window| cx.window_context(window))
        .collect();
    let mut events = vec![Vec::new(); windows.len()];
    for (index, taken) in crate::run::take_due_in(cx, &contexts) {
        if let crate::run::Taken::Element(_, ElementTaskKind::Storage(info), _) = taken {
            events[index].push((info.key, info.new_value, info.kind));
        }
    }
    events
}

/// Two windows of an area share its items: what one sets the other reads;
/// each change is queued for the host once, by its `Storage`, with its
/// document's URL; one that changes nothing isn't.
#[test]
fn windows_of_an_area_share_its_items() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let windows: Vec<_> = (0..2)
            .map(|_| {
                let document = cx.create_document(true);
                cx.set_document_url(document, "https://a.example/page");
                cx.create_window(document)
            })
            .collect();
        let first = cx.set_window_storage(
            windows[0],
            StorageKind::Local,
            1,
            Some(vec![("a".to_owned(), "1".to_owned())]),
            QUOTA,
        );
        let second = cx.set_window_storage(windows[1], StorageKind::Local, 1, None, QUOTA);
        assert_eq!(cx.storage_get(second, "a").as_deref(), Some("1"));
        let StorageSetResult::Changed(change) = cx.storage_set(first, "b", "2") else {
            panic!("expected StorageSetResult::Changed");
        };
        assert_eq!(cx.storage_set(first, "b", "2"), StorageSetResult::Unchanged);
        assert_eq!(cx.storage_remove(first, "missing"), None);
        assert_eq!(cx.storage_keys(second), ["a", "b"]);
        assert_eq!(change.area, 1);
        assert_eq!(change.mutation, set("b", "2"));
        assert_eq!(change.url, "https://a.example/page");
        // A `localStorage` change fires nothing until the browser tells
        // it back.
        assert_eq!(events(cx, &windows), [vec![], vec![]]);
        cx.storage_area_changed(
            1,
            set("b", "2"),
            None,
            true,
            "https://a.example/page".to_owned(),
            Some(change.source),
            1,
        );
        assert_eq!(
            events(cx, &windows),
            [
                vec![],
                vec![(
                    Some("b".to_owned()),
                    Some("2".to_owned()),
                    StorageKind::Local
                )]
            ]
        );
    });
}

/// An item may grow only within the area's quota, 2 bytes a UTF-16 code
/// unit of its key and value: past it nothing changes and nothing is
/// queued; one that doesn't grow always may.
#[test]
fn an_item_grows_within_the_areas_quota() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let window = cx.create_window(cx.create_document(true));
        // 20 bytes: "ab" and "😀😀😀😀" (four characters, eight code units).
        let storage = cx.set_window_storage(window, StorageKind::Local, 7, Some(Vec::new()), 20);
        assert!(matches!(
            cx.storage_set(storage, "ab", "😀😀😀😀"),
            StorageSetResult::Changed(_)
        ));
        assert_eq!(
            cx.storage_set(storage, "c", ""),
            StorageSetResult::QuotaExceeded
        );
        assert_eq!(
            cx.storage_set(storage, "ab", "😀😀😀😀x"),
            StorageSetResult::QuotaExceeded
        );
        assert_eq!(cx.storage_get(storage, "ab").as_deref(), Some("😀😀😀😀"));
        // Smaller, or the same size, always.
        assert!(matches!(
            cx.storage_set(storage, "ab", "😀"),
            StorageSetResult::Changed(_)
        ));
        assert!(matches!(
            cx.storage_set(storage, "c", "d"),
            StorageSetResult::Changed(_)
        ));
        assert!(matches!(
            cx.storage_set(storage, "ab", "x"),
            StorageSetResult::Changed(_)
        ));
        // A removed item's bytes are free again.
        assert!(cx.storage_remove(storage, "ab").is_some());
        assert!(matches!(
            cx.storage_set(storage, "e", "1234567"),
            StorageSetResult::Changed(_)
        ));
        assert_eq!(
            cx.storage_set(storage, "f", ""),
            StorageSetResult::QuotaExceeded
        );
        assert!(cx.storage_clear(storage).is_some());
        assert_eq!(cx.storage_clear(storage), None);
        assert!(matches!(
            cx.storage_set(storage, "g", "123456789"),
            StorageSetResult::Changed(_)
        ));
        // Items past the quota as the browser gave them (its allowance),
        // 30 bytes of 20: one may still shrink, none grow.
        let over = cx.set_window_storage(
            cx.create_window(cx.create_document(true)),
            StorageKind::Local,
            9,
            Some(vec![("k".to_owned(), "01234567890123".to_owned())]),
            20,
        );
        assert_eq!(
            cx.storage_set(over, "k", "012345678901234"),
            StorageSetResult::QuotaExceeded
        );
        // 26 bytes, past the quota still, but smaller.
        assert!(matches!(
            cx.storage_set(over, "k", "012345678901"),
            StorageSetResult::Changed(_)
        ));
    });
}

/// A change the browser refused: the first made here not told back goes,
/// and its key is the browser's value again, unless a later change made
/// here is of it.
#[test]
fn a_refused_change_takes_the_browsers_value() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let window = cx.create_window(cx.create_document(true));
        let storage = cx.set_window_storage(
            window,
            StorageKind::Local,
            8,
            Some(vec![("k".to_owned(), "old".to_owned())]),
            QUOTA,
        );
        assert!(matches!(
            cx.storage_set(storage, "k", "big"),
            StorageSetResult::Changed(_)
        ));
        assert!(matches!(
            cx.storage_set(storage, "j", "1"),
            StorageSetResult::Changed(_)
        ));
        assert!(matches!(
            cx.storage_set(storage, "j", "2"),
            StorageSetResult::Changed(_)
        ));
        cx.storage_change_failed(8, "k", Some("old".to_owned()), 1);
        assert_eq!(cx.storage_get(storage, "k").as_deref(), Some("old"));
        // The next refused is `j`'s first: its second is still to come.
        cx.storage_change_failed(8, "j", None, 1);
        assert_eq!(cx.storage_get(storage, "j").as_deref(), Some("2"));
        cx.storage_change_failed(8, "j", None, 1);
        assert_eq!(cx.storage_get(storage, "j"), None);
        // Another key's news is taken: nothing of it is pending.
        cx.storage_area_changed(8, set("k", "theirs"), None, true, String::new(), None, 1);
        assert_eq!(cx.storage_get(storage, "k").as_deref(), Some("theirs"));
    });
}

/// Another renderer's change of a key changed here, and not told back
/// yet, isn't taken: the browser made it before this one's, which wins.
/// One of another key is; a clear of theirs leaves the keys changed here.
/// Each fires `storage` at every window of the area; one that changed
/// nothing fires none.
#[test]
fn a_change_made_here_wins_over_one_the_browser_made_before() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = cx.create_document(true);
        let window = cx.create_window(document);
        let storage = cx.set_window_storage(window, StorageKind::Local, 3, Some(Vec::new()), QUOTA);
        let StorageSetResult::Changed(change) = cx.storage_set(storage, "mine", "here") else {
            panic!("expected StorageSetResult::Changed");
        };
        let theirs = |mutation, changed| {
            cx.storage_area_changed(3, mutation, None, changed, String::new(), None, 1);
        };
        theirs(set("mine", "theirs"), true);
        theirs(set("other", "theirs"), true);
        theirs(set("quiet", "x"), false);
        assert_eq!(cx.storage_get(storage, "mine").as_deref(), Some("here"));
        assert_eq!(cx.storage_get(storage, "other").as_deref(), Some("theirs"));
        theirs(StorageMutation::Clear, true);
        assert_eq!(cx.storage_keys(storage), ["mine"]);
        // Told back: theirs is taken from now on.
        let source = change.source;
        cx.storage_area_changed(
            3,
            set("mine", "here"),
            None,
            true,
            String::new(),
            Some(source),
            1,
        );
        theirs(set("mine", "later"), true);
        assert_eq!(cx.storage_get(storage, "mine").as_deref(), Some("later"));
        let kinds: Vec<_> = events(cx, &[window])[0]
            .iter()
            .map(|(key, _, _)| key.clone())
            .collect();
        assert_eq!(
            kinds,
            [
                Some("mine".to_owned()),
                Some("other".to_owned()),
                None,
                Some("mine".to_owned())
            ]
        );
    });
}

/// A `sessionStorage` change fires `storage` at once at the other windows
/// of the area, none of `localStorage`'s area of the same number.
#[test]
fn a_session_storage_change_fires_at_once() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let windows: Vec<_> = (0..3)
            .map(|_| cx.create_window(cx.create_document(true)))
            .collect();
        let first =
            cx.set_window_storage(windows[0], StorageKind::Session, 5, Some(Vec::new()), QUOTA);
        cx.set_window_storage(windows[1], StorageKind::Session, 5, None, QUOTA);
        cx.set_window_storage(windows[2], StorageKind::Session, 6, Some(Vec::new()), QUOTA);
        assert!(matches!(
            cx.storage_set(first, "s", "1"),
            StorageSetResult::Changed(_)
        ));
        assert_eq!(
            events(cx, &windows),
            [
                vec![],
                vec![(
                    Some("s".to_owned()),
                    Some("1".to_owned()),
                    StorageKind::Session
                )],
                vec![]
            ]
        );
        // The browser's news is of `localStorage` areas alone.
        cx.storage_area_changed(5, set("x", "y"), None, true, String::new(), None, 1);
        assert_eq!(cx.storage_get(first, "x"), None);
        assert_eq!(events(cx, &windows), [vec![], vec![], vec![]]);
    });
}

/// A `storage` listener on a window (an event handler too), not on
/// another target, asks for its areas to be opened.
#[test]
fn a_storage_listener_asks_for_its_windows_areas() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = cx.create_document(true);
        let window = cx.create_window(document);
        cx.add_listener(
            dom::TargetRef::Node(document),
            dom::names::event::STORAGE,
            dom::ListenerFlags::default(),
        );
        cx.add_listener(
            dom::TargetRef::Window(window),
            dom::names::event::LOAD,
            dom::ListenerFlags::default(),
        );
        assert!(cx.take_storage_listened().is_empty());
        cx.add_listener(
            dom::TargetRef::Window(window),
            dom::names::event::STORAGE,
            dom::ListenerFlags::default(),
        );
        let listened = cx.take_storage_listened();
        assert_eq!(listened.len(), 1);
        assert!(elise::Gc::ptr_eq(listened[0].get(cx.gc), window));
    });
}

/// A clear made here, not told back yet, holds back every change of
/// another renderer's the browser made before it.
#[test]
fn a_clear_made_here_holds_back_anothers_changes() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let window = cx.create_window(cx.create_document(true));
        let storage = cx.set_window_storage(
            window,
            StorageKind::Local,
            4,
            Some(vec![("a".to_owned(), "1".to_owned())]),
            QUOTA,
        );
        assert!(cx.storage_clear(storage).is_some());
        cx.storage_area_changed(4, set("b", "theirs"), None, true, String::new(), None, 1);
        assert_eq!(cx.storage_length(storage), 0);
    });
}

/// A browser-initiated silent clear (`Clear`, `changed = false`, `source = None`,
/// as sent by `Clear-Site-Data: "storage"`) clears both `localStorage` and
/// `sessionStorage` without queuing any `storage` event, while non-silent or
/// non-clear browser notifications still ignore `sessionStorage`.
#[test]
fn browser_silent_clear_clears_session_and_local_without_storage_event() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let windows: Vec<_> = (0..2)
            .map(|_| cx.create_window(cx.create_document(true)))
            .collect();
        let sess0 = cx.set_window_storage(
            windows[0],
            StorageKind::Session,
            7,
            Some(vec![("s".to_owned(), "1".to_owned())]),
            QUOTA,
        );
        let sess1 = cx.set_window_storage(windows[1], StorageKind::Session, 7, None, QUOTA);
        let local0 = cx.set_window_storage(
            windows[0],
            StorageKind::Local,
            8,
            Some(vec![("l".to_owned(), "2".to_owned())]),
            QUOTA,
        );

        // Non-silent or sourced clears still do not apply to `sessionStorage`.
        cx.storage_area_changed(
            7,
            StorageMutation::Clear,
            None,
            true,
            String::new(),
            None,
            1,
        );
        cx.storage_area_changed(
            7,
            StorageMutation::Clear,
            None,
            false,
            String::new(),
            Some(1),
            1,
        );
        assert_eq!(cx.storage_get(sess0, "s").as_deref(), Some("1"));
        assert_eq!(events(cx, &windows), [vec![], vec![]]);

        // Browser silent clear empties both areas with zero `storage` events.
        cx.storage_area_changed(
            7,
            StorageMutation::Clear,
            None,
            false,
            String::new(),
            None,
            1,
        );
        cx.storage_area_changed(
            8,
            StorageMutation::Clear,
            None,
            false,
            String::new(),
            None,
            1,
        );
        assert_eq!(cx.storage_length(sess0), 0);
        assert_eq!(cx.storage_length(sess1), 0);
        assert_eq!(cx.storage_length(local0), 0);
        assert_eq!(events(cx, &windows), [vec![], vec![]]);
    });
}

/// Coalesced acknowledgements (`acked_pending > 1`) settle interleaved per-key
/// pending counts accurately without drifting or letting stale remote writes
/// overwrite newer local keys.
#[test]
fn coalesced_interleaved_writes_ack_pending_counts_without_drift() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let window = cx.create_window(cx.create_document(true));
        let storage =
            cx.set_window_storage(window, StorageKind::Local, 11, Some(Vec::new()), QUOTA);
        let StorageSetResult::Changed(first_change) = cx.storage_set(storage, "a", "1") else {
            panic!("expected StorageSetResult::Changed");
        };
        assert!(matches!(
            cx.storage_set(storage, "b", "10"),
            StorageSetResult::Changed(_)
        ));
        assert!(matches!(
            cx.storage_set(storage, "a", "2"),
            StorageSetResult::Changed(_)
        ));
        assert!(matches!(
            cx.storage_set(storage, "a", "3"),
            StorageSetResult::Changed(_)
        ));
        let source = first_change.source;

        // Browser coalesces all 3 writes to `a` into one ack with `acked_pending = 3`,
        // while `b` is still pending.
        cx.storage_area_changed(
            11,
            set("a", "3"),
            None,
            true,
            String::new(),
            Some(source),
            3,
        );
        // Remote updates to `a` are now accepted, while `b` is still shielded.
        cx.storage_area_changed(11, set("a", "remote-a"), None, true, String::new(), None, 1);
        cx.storage_area_changed(11, set("b", "remote-b"), None, true, String::new(), None, 1);
        assert_eq!(cx.storage_get(storage, "a").as_deref(), Some("remote-a"));
        assert_eq!(cx.storage_get(storage, "b").as_deref(), Some("10"));

        // Settling `b` allows subsequent remote updates to `b`.
        cx.storage_area_changed(
            11,
            set("b", "10"),
            None,
            true,
            String::new(),
            Some(source),
            1,
        );
        cx.storage_area_changed(
            11,
            set("b", "remote-b2"),
            None,
            true,
            String::new(),
            None,
            1,
        );
        assert_eq!(cx.storage_get(storage, "b").as_deref(), Some("remote-b2"));

        // Coalesced failure settles all coalesced writes to a key in one message.
        assert!(matches!(
            cx.storage_set(storage, "c", "1"),
            StorageSetResult::Changed(_)
        ));
        assert!(matches!(
            cx.storage_set(storage, "c", "2"),
            StorageSetResult::Changed(_)
        ));
        cx.storage_change_failed(11, "c", Some("server".to_owned()), 2);
        assert_eq!(cx.storage_get(storage, "c").as_deref(), Some("server"));
    });
}

/// Storage mutations return their `StorageChange` directly without raising
/// `Microtasks::STORAGE_LISTENERS`; only adding a `storage` listener raises
/// that bit, and queueing script or module fetches raises `Microtasks::SCRIPTS`.
#[test]
fn storage_listeners_and_scripts_microtask_bits_are_precise() {
    let mut dom = crate::run::dom();
    dom.mutate(|cx| {
        let document = cx.create_document(true);
        let window = cx.create_window(document);
        let storage =
            cx.set_window_storage(window, StorageKind::Local, 12, Some(Vec::new()), QUOTA);
        let _ = cx.storage_set(storage, "k", "v");
        let _ = cx.storage_remove(storage, "k");
        let _ = cx.storage_clear(storage);
    });
    let bits = dom.take_microtasks();
    assert!(!bits.storage_listeners());
    assert!(!bits.scripts());

    dom.mutate(|cx| {
        let document = cx.create_document(true);
        let window = cx.create_window(document);
        cx.add_listener(
            dom::TargetRef::Window(window),
            dom::names::event::STORAGE,
            dom::ListenerFlags::default(),
        );
    });
    let bits = dom.take_microtasks();
    assert!(bits.storage_listeners());
    assert!(!bits.scripts());

    // Each of the three script-fetch queueing entry points raises `SCRIPTS`.
    for mode in 0..3 {
        dom.mutate(|cx| {
            let document = cx.create_document(true);
            let script = cx.create_element(document, dom::QualName::html("script"));
            cx.append_child(document, script).unwrap();
            let req = dom::ScriptRequest {
                url: "https://a.example/s.js".to_owned(),
                cors: None,
                charset: None,
                referrer_policy: dom::ReferrerPolicy::Default,
                metadata: site::csp::FetchMetadata::default(),
                integrity: String::new(),
                module: None,
            };
            match mode {
                0 => cx.queue_script(script, req, false),
                1 => {
                    let _ = cx.queue_parser_script(script, req, false, false);
                }
                _ => {
                    let _ = cx.queue_module_fetch(
                        document,
                        req,
                        dom::ModuleType::JavaScript,
                        dom::LoadInitiator::Other,
                        None,
                    );
                }
            }
        });
        assert!(
            dom.take_microtasks().scripts(),
            "mode {mode} must raise Microtasks::SCRIPTS"
        );
    }
}
