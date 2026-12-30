//! A document's loading as its host drives it (HTML's "the end" of
//! parsing, https://html.spec.whatwg.org/#the-end): its readiness and the
//! events it fires, `readystatechange`, `DOMContentLoaded` and the
//! window's `load` (whose target is the document); its unloading as its
//! frame navigates on (`pagehide`, `unload`); and the window's
//! `unhandledrejection` (HTML's "notify about rejected promises").

use dom::names::event;
use dom::{
    Cx, DocumentReadyState, Event, EventFlags, LoadProgress, NavigationMilestone, NodeRef,
    NodeRoot, TargetRef, TargetRoot,
};
use elise::Persistent;
use std::time::Instant;

use crate::typed::ScriptHost;
use crate::{dispatch, fire_event};

/// What `check_completed` found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadCheck {
    /// Nothing delays its `load` any more: its window's `load` task is
    /// queued.
    Queued,
    /// It isn't parsed yet, or a request of its own or a child frame
    /// delays its `load`.
    Waits,
    /// Only images delay its `load`, those its style found now among them:
    /// its host fetches them (one that fails as it is asked for, a revoked
    /// blob URL's, delays it no more, and it may check again).
    WaitsForImages,
}

/// Whether `document` (a frame's) has loaded, HTML's "the end" once it is
/// parsed (Blink's `Document::CheckCompleted` and `ShouldComplete`): its
/// window's `load` task queued if nothing delays it. What does: a request
/// its host fetches for it (`Cx::add_load_request`, a `<link>`'s sheet's),
/// a child frame loading (a navigation on its way, `Cx::frame_navigating`,
/// or its document not loaded), its own requests that delay its load event
/// (an `<img>`'s, an external script's), and the images backgrounds wait
/// for. Its style is brought up to date through `layout` first, if parsed
/// and nothing else delays it: the backgrounds its style finds delay it
/// too (Blink finds them in the style recalc before `load`).
pub fn check_completed<'gc>(
    cx: &Cx<'_, 'gc>,
    layout: Option<&mut dyn crate::FrameLayout>,
    document: NodeRef<'gc>,
) -> LoadCheck {
    if cx.load_progress(document) != LoadProgress::Parsed
        || cx.has_load_requests(document)
        || children_loading(cx, document)
    {
        return LoadCheck::Waits;
    }
    let pending_fonts = if let Some(layout) = layout {
        layout.update_style_and_layout(cx);
        layout.has_pending_web_fonts(cx.node_id(document))
    } else {
        false
    };
    // Its images that delay it (not a lazy one's, as in Chrome), the
    // backgrounds' (Chrome's too), and triggered `@font-face` loads still
    // inside their active display period.
    if cx.background_images_loading() || cx.load_event_delayed(document) || pending_fonts {
        return LoadCheck::WaitsForImages;
    }
    // HTML's "the end": complete and the window's `load` are a task of the
    // DOM manipulation task source, after the element tasks queued before
    // it (a script's `error` for an empty `src`, an image's `load`); its
    // iframe still delays its parent's `load` meanwhile.
    cx.queue_window_load(document);
    LoadCheck::Queued
}

/// Whether a child frame of `document`'s delays its `load` (HTML: an
/// iframe delays its document's load event; Blink's
/// `AllDescendantsAreComplete`): its navigation on its way, or its
/// document not loaded; one of another process, while the browser says it
/// is loading (`remote_frame_loading`).
fn children_loading<'gc>(cx: &Cx<'_, 'gc>, document: NodeRef<'gc>) -> bool {
    cx.child_content_documents(document)
        .into_iter()
        .any(|child| cx.frame_navigating(child) || cx.load_progress(child) != LoadProgress::Loaded)
        || cx.remote_children_loading(document)
}

/// The browser says proxy `remote`'s frame is loading or no longer
/// (`RemoteFrame::DidStartLoading`, `DidStopLoading`): once it isn't, the
/// document its `<iframe>` is in may have loaded. Whether there is such
/// a proxy.
pub fn remote_frame_loading<H: ScriptHost>(
    host: &mut H,
    remote: crate::RemoteFrameToken,
    loading: bool,
) -> bool {
    let Some(window) = host.with_frames(|frames, dom| frames.remote_window(dom, remote)) else {
        return false;
    };
    let parent = host.mutate(|cx| {
        let window = window.get(cx.gc);
        cx.set_remote_window_loading(window, loading);
        if loading {
            return None;
        }
        let owner = cx.remote_window_owner(window)?;
        Some(cx.root(cx.document_of(owner)))
    });
    if let Some(parent) = parent {
        crate::frame::check_parent_completed(host, &parent);
    }
    true
}

/// Proxy `remote`'s frame fired its window's `load` in its own process:
/// its `<iframe>` fires `load` here (HTML's iframe load event steps, as
/// `end_load` for a child frame of this process;
/// `RemoteFrame::DispatchLoadEventForFrameOwner`), if it is its frame's
/// still. Whether there is such a proxy; the event is a task's, whose
/// end is the caller's.
pub fn dispatch_remote_frame_load<H: ScriptHost>(
    host: &mut H,
    remote: crate::RemoteFrameToken,
) -> bool {
    let Some(window) = host.with_frames(|frames, dom| frames.remote_window(dom, remote)) else {
        return false;
    };
    let owner = host.read(|cx| {
        let window = window.get(cx.gc);
        let owner = cx.remote_window_owner(window)?;
        cx.remote_window(owner)
            .is_some_and(|current| elise::Gc::ptr_eq(current, window))
            .then(|| cx.root(owner))
    });
    if let Some(owner) = owner {
        tell_of_frame_load(host, &owner);
        fire_event(host, &TargetRoot::Node(owner), event::LOAD, false, false);
    }
    true
}

/// Where a document's loading is (`document_ready`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentReadiness {
    /// Parsed, its parser-blocking scripts run: interactive (its deferred
    /// scripts run next).
    Interactive,
    /// Its deferred scripts run: `DOMContentLoaded`.
    ContentLoaded,
    /// Loaded (nothing more to wait for): complete, then the window's
    /// `load`.
    Loaded,
    /// Its parser aborted, after interactive (HTML's "abort a parser":
    /// its body stopped short, or its load was stopped): complete, with
    /// no `load`.
    Aborted,
}

/// HTML's "the end" at `readiness` for `document` (a window's): its
/// readiness updated (`readystatechange` at it); or `DOMContentLoaded` at
/// it (bubbling), then the scroll to its URL's fragment; or, complete,
/// `load` at its window with it as the target (HTML's legacy target
/// override). The host performs a microtask
/// checkpoint after each event, as each is a task's.
pub fn document_ready<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    readiness: DocumentReadiness,
) {
    let (target, window) = host.read(|cx| {
        let node = document.get(cx.gc);
        let window = cx
            .window_of(node)
            .map(|window| cx.root_target(TargetRef::Window(window)));
        // Navigation Timing's: the readiness's time, as it changes (Blink's
        // `DocumentTiming::MarkDomInteractive`, `MarkDomComplete`).
        let mark = |milestone| {
            if let Some(window) = cx.window_of(node) {
                cx.mark_navigation(window, milestone);
            }
        };
        match readiness {
            DocumentReadiness::Interactive => {
                cx.set_ready_state(node, DocumentReadyState::Interactive);
                mark(NavigationMilestone::DomInteractive);
            }
            DocumentReadiness::Loaded | DocumentReadiness::Aborted => {
                cx.set_ready_state(node, DocumentReadyState::Complete);
                mark(NavigationMilestone::DomComplete);
            }
            // Parsed from now on: its `load` may come (`check_completed`).
            DocumentReadiness::ContentLoaded => cx.set_content_loaded(node),
        }
        (cx.root_target(TargetRef::Node(node)), window)
    });
    // An event's start and end around its dispatch (Blink's
    // `DocumentLoadTiming`).
    let mark = |host: &mut H, milestone| {
        host.read(|cx| {
            if let Some(window) = cx.window_of(document.get(cx.gc)) {
                cx.mark_navigation(window, milestone);
            }
        });
    };
    match readiness {
        DocumentReadiness::Interactive | DocumentReadiness::Aborted => {
            fire_event(host, &target, event::READYSTATECHANGE, false, false);
        }
        DocumentReadiness::ContentLoaded => {
            mark(host, NavigationMilestone::DomContentLoadedEventStart);
            fire_event(host, &target, event::DOM_CONTENT_LOADED, true, false);
            mark(host, NavigationMilestone::DomContentLoadedEventEnd);
            crate::history::scroll_to_loaded_fragment(host, document);
        }
        DocumentReadiness::Loaded => {
            fire_event(host, &target, event::READYSTATECHANGE, false, false);
            if let Some(window) = window {
                mark(host, NavigationMilestone::LoadEventStart);
                fire_load(host, &window, &target);
                mark(host, NavigationMilestone::LoadEventEnd);
            }
            // HTML's completely loaded: its `load` is over. If a history
            // scroll restoration is still pending (e.g. awaiting content built
            // during `load` or a page shorter than the saved offset), perform
            // one final layout pass and clear the pending target.
            let needs_final_restore = host.mutate(|cx| {
                let doc = document.get(cx.gc);
                cx.set_completely_loaded(doc);
                let id = cx.node_id(doc);
                let mut pending = false;
                cx.lend_layout(doc, |layout| {
                    pending = layout.has_pending_history_scroll(id);
                });
                pending
            });
            if needs_final_restore {
                host.mutate(|cx| {
                    let doc = document.get(cx.gc);
                    let id = cx.node_id(doc);
                    cx.with_layout(doc, |layout| {
                        layout.finish_history_scroll_restoration(id);
                    });
                });
            }
            // Navigation Timing's "queue the navigation timing entry": its
            // observers have it once its `load` is over.
            crate::performance::load_ended(host, document);
        }
    }
}

/// `document`'s load ended, right after its window's `load` in the same
/// task: it delays its parent's `load` no more (`Cx::set_load_ended`); a
/// child frame's iframe fires `load` (HTML's "iframe load event steps";
/// Chrome's `LocalDOMWindow::DispatchLoadEvent` calls the owner's
/// `DispatchLoad` right after the window's), unless script took the
/// iframe away meanwhile; then its parent may have loaded. The event is
/// dispatched from here, the child's realm current: what of it is a realm's
/// is the parent's all the same (its wrappers, its listeners' calls, their
/// errors, `window.event`).
pub(crate) fn end_load<H: ScriptHost>(host: &mut H, document: &NodeRoot) {
    let owner = host.mutate(|cx| {
        let document = document.get(cx.gc);
        cx.set_load_ended(document);
        if cx.is_discarded(document) {
            return None;
        }
        cx.frame_owner(document).map(|owner| cx.root(owner))
    });
    let Some(owner) = owner else {
        return;
    };
    fire_iframe_load(host, &owner);
    let parent = host.read(|cx| cx.root(cx.document_of(owner.get(cx.gc))));
    crate::frame::check_parent_completed(host, &parent);
}

/// `owner`'s `load` is about to fire: if its document's `performance` hasn't
/// been told of what `owner` asked its frame to load, it is now, of when that
/// was and that it is over, which is all the `load` says anyway (Blink's
/// `HTMLFrameOwnerElement::ReportFallbackResourceTimingIfNeeded`): the browser
/// hasn't told how it went, so it failed, or was a server's that doesn't let
/// this document's origin know.
fn tell_of_frame_load<H: ScriptHost>(host: &mut H, owner: &NodeRoot) {
    host.mutate(|cx| {
        let owner = owner.get(cx.gc);
        let document = cx.document_of(owner);
        if let Some(load) = cx.take_frame_load(document, cx.node_id(owner)) {
            let ended = dom::EndedLoad::unknown(
                cx.node_id(document),
                load.name,
                dom::ResourceInitiator::Iframe,
                load.start,
                Instant::now(),
            );
            crate::add_ended_load(cx, ended);
        }
    });
}

/// HTML's "iframe load event steps" for `owner`, whose frame is of this
/// process: its `load`, unless its content document mutes it (opened
/// while an earlier `load` of its iframe was fired, `Cx::open_document`);
/// the document's "iframe load in progress" is set meanwhile.
pub(crate) fn fire_iframe_load<H: ScriptHost>(host: &mut H, owner: &NodeRoot) {
    let child = host.read(|cx| {
        cx.content_document(owner.get(cx.gc))
            .map(|child| cx.root(child))
    });
    if let Some(child) = &child
        && !host.mutate(|cx| cx.start_iframe_load(child.get(cx.gc)))
    {
        return;
    }
    tell_of_frame_load(host, owner);
    fire_event(
        host,
        &TargetRoot::Node(owner.clone()),
        event::LOAD,
        false,
        false,
    );
    if let Some(child) = child {
        host.mutate(|cx| cx.end_iframe_load(child.get(cx.gc)));
    }
}

/// HTML's "unload a document" of `document` (a window's), as its frame
/// navigates on: `pagehide` at its window (a plain event: machopo has no
/// `PageTransitionEvent`, whose `persisted` would be false), then
/// `unload`; when the `unload` started and ended (HTML's "unload timing
/// info"). The host performs a microtask checkpoint after each. Then the
/// images it used are let go (`release_document_images`).
pub fn unload_document<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
) -> Option<(Instant, Instant)> {
    let window = host.read(|cx| {
        cx.window_of(document.get(cx.gc))
            .map(|window| cx.root_target(TargetRef::Window(window)))
    })?;
    // HTML's unload counter: no child frame made, no navigation, as they
    // fire.
    host.mutate(|cx| cx.change_unload_counter(document.get(cx.gc), true));
    fire_dismissal_event(host, document, &window, event::PAGEHIDE);
    let start = Instant::now();
    fire_dismissal_event(host, document, &window, event::UNLOAD);
    let end = Instant::now();
    host.mutate(|cx| cx.change_unload_counter(document.get(cx.gc), false));
    // It shuts down: the images it used go, but those others use.
    host.mutate(|cx| cx.release_document_images(document.get(cx.gc)));
    let teardown = host.mutate(|cx| {
        cx.window_of(document.get(cx.gc))
            .map(|window| cx.teardown_execution_context(cx.window_context(window)))
    });
    if let Some(teardown) = teardown {
        if let Some(scope_id) = teardown.idb_scope_id {
            host.forget_idb_scope(scope_id);
            host.send_indexed_db(crate::OutboundIdbRequest::Ready(
                protocol::indexed_db::IdbHostRequest::ForgetScope { scope_id },
            ));
        }
        for callback_id in teardown.stream_port_callbacks {
            host.drop_stream_port(callback_id);
        }
    }
    Some((start, end))
}

/// Fires `event`, one that tells `document` it goes, at its `window`; no
/// frame of its page opens a dialog meanwhile (`simple_dialogs`).
fn fire_dismissal_event<H: ScriptHost>(
    host: &mut H,
    document: &NodeRoot,
    window: &TargetRoot,
    event: dom::NameId,
) {
    host.mutate(|cx| cx.set_dismissal_event(document.get(cx.gc), Some(event)));
    fire_event(host, window, event, false, false);
    host.mutate(|cx| cx.set_dismissal_event(document.get(cx.gc), None));
}

/// The window's `load`, its target the document (HTML's "fire an event
/// named load at window, with legacy target override flag set"): the
/// window alone is its path.
fn fire_load<H: ScriptHost>(host: &mut H, window: &TargetRoot, document: &TargetRoot) {
    let event = host.mutate(|cx| {
        let window = window.get(cx.gc);
        let event = cx.create_event(
            event::LOAD,
            EventFlags {
                trusted: true,
                ..EventFlags::default()
            },
            cx.target_context(window),
        );
        Persistent::new(cx.gc, event)
    });
    crate::event_target::dispatch_with_target(host, window, document, &event);
}

/// HTML's "notify about rejected promises" for one promise: an
/// `unhandledrejection` (a `PromiseRejectionEvent`, cancelable) at
/// `window`, its promise and reason the host's values; whether no listener
/// canceled it (then the host logs it).
pub fn report_unhandled_rejection<H: ScriptHost>(
    host: &mut H,
    window: &Persistent<dom::Window>,
    promise: H::Value,
    reason: H::Value,
) -> bool {
    let mut values = Some((promise, reason));
    let event: Persistent<Event> = host.mutate_storing(|cx, store| {
        let window = window.get(cx.gc);
        let event = cx.create_promise_rejection_event(
            event::UNHANDLEDREJECTION,
            Some(cx.window_context(window)),
        );
        let data = cx
            .promise_rejection_data(event)
            .expect("a rejection's data");
        let (promise, reason) = values.take().expect("stored once");
        store(cx.promise_edge(data), promise);
        store(cx.reason_edge(data), reason);
        Persistent::new(cx.gc, event)
    });
    let target = host.read(|cx| cx.root_target(TargetRef::Window(window.get(cx.gc))));
    dispatch(host, &target, &event)
}

#[cfg(test)]
mod tests {
    use dom::{BroadcastChannelCommand, Dom, EventSourceCommand, WebSocketCommand};
    use elise::Persistent;
    use protocol::indexed_db::IdbHostRequest;

    use super::unload_document;
    use crate::typed::ScriptHost;
    use crate::{ApiCx, FrameEngine, FrameId, Frames, OutboundIdbRequest, RealmOrigin, WindowRoot};

    struct NoFrames;

    impl FrameEngine for NoFrames {
        type Frame = ();
        type Root = ();
        const OPENS_WINDOWS: bool = false;
    }

    struct TestHost {
        dom: Dom,
        forgotten_scopes: Vec<u64>,
        sent_idb: Vec<IdbHostRequest>,
        dropped_stream_ports: Vec<u64>,
    }

    impl ScriptHost for TestHost {
        type Engine = NoFrames;
        type Value = ();
        type Callback = ();
        type Lifecycle = ();

        fn with_frames<R>(&mut self, _: impl FnOnce(&mut Frames<NoFrames>, &mut Dom) -> R) -> R {
            unreachable!()
        }

        fn script_stack(&mut self) -> Option<std::rc::Rc<str>> {
            None
        }

        fn new_root_realms(&mut self) -> Option<()> {
            None
        }

        fn create_window_realm(
            &mut self,
            _: bool,
            _: bool,
            _: Option<&WindowRoot>,
            _: RealmOrigin,
        ) -> ((), dom::NodeRoot) {
            unreachable!()
        }

        fn realm_made(
            &mut self,
            _: &(),
            _: FrameId,
            _: bool,
            _: crate::DevToolsFrameToken,
            _: &dom::NodeRoot,
        ) {
        }

        fn read<R>(&mut self, f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>) -> R) -> R {
            self.dom.read(|cx| f(&ApiCx::new(cx)))
        }

        fn mutate<R>(&mut self, f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>) -> R) -> R {
            self.dom.mutate(|cx| f(&ApiCx::new(cx)))
        }

        fn mutate_storing<R>(
            &mut self,
            f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>, &mut dyn FnMut(&elise::JsEdge, ())) -> R,
        ) -> R {
            self.dom.mutate(|cx| f(&ApiCx::new(cx), &mut |_, ()| {}))
        }

        fn call_listener(&mut self, _: &Persistent<dom::Event>, _: usize) {}

        fn call_timer(&mut self, _: &dom::GlobalRoot, _: &Persistent<dom::Timer>) {}

        fn call_mutation_callback(
            &mut self,
            _: &Persistent<dom::MutationObserver>,
            _: &[Persistent<dom::MutationRecord>],
        ) {
        }

        fn match_validity_pattern(
            &mut self,
            _: &dom::NodeRoot,
            _: &dom::PendingPattern,
        ) -> dom::PatternOutcome {
            unreachable!()
        }

        fn forget_idb_scope(&mut self, scope_id: u64) {
            self.forgotten_scopes.push(scope_id);
        }

        fn send_indexed_db(&mut self, request: OutboundIdbRequest) {
            if let OutboundIdbRequest::Ready(req) = request {
                self.sent_idb.push(req);
            }
        }

        fn drop_stream_port(&mut self, callback_id: u64) {
            self.dropped_stream_ports.push(callback_id);
        }
    }

    #[test]
    fn unload_document_tears_down_transports_idb_and_stream_ports() {
        let mut host = TestHost {
            dom: Dom::new(),
            forgotten_scopes: Vec::new(),
            sent_idb: Vec::new(),
            dropped_stream_ports: Vec::new(),
        };
        let sink = host.dom.install_recording_sink();
        let (doc_root, ws_id, es_id, bc_id) = host.dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let win = cx.create_window(doc);
            let ctx = cx.window_context(win);
            let (_, ws_id) = cx.create_websocket(
                ctx,
                "wss://example.test/ws".to_owned(),
                "https://example.test".to_owned(),
            );
            let (_, es_id) =
                cx.create_event_source(ctx, "https://example.test/sse".to_owned(), false);
            let (_, bc_id) = cx.create_broadcast_channel(ctx, "room".to_owned(), true);
            cx.set_idb_scope_id(ctx, 99);
            let _ = cx.create_stream_port_pair(Some(ctx), 55);
            (Persistent::new(cx.gc, doc), ws_id, es_id, bc_id.unwrap())
        });

        assert!(unload_document(&mut host, &doc_root).is_some());
        assert_eq!(host.forgotten_scopes, vec![99]);
        assert!(matches!(
            host.sent_idb.as_slice(),
            [IdbHostRequest::ForgetScope { scope_id: 99 }]
        ));
        assert_eq!(host.dropped_stream_ports, vec![55]);
        assert_eq!(
            sink.take_websocket_commands(),
            vec![WebSocketCommand::Abort { socket_id: ws_id }]
        );
        assert_eq!(
            sink.take_event_source_commands(),
            vec![EventSourceCommand::Cancel {
                connection_id: es_id,
            }]
        );
        assert!(matches!(
            sink.take_broadcast_channel_commands().as_slice(),
            [BroadcastChannelCommand::Unregister { channel_id }] if *channel_id == bc_id
        ));
    }
}
