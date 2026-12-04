//! The engine's pages, local roots, and browsing contexts (Blink's
//! `blink::Page`, `WebFrameWidgetImpl` / local root `LocalFrame`, and child
//! `LocalFrame`s, each with its `LocalWindowProxy`'s context): each local root
//! owns a subtree of frames (itself plus a child frame for each connected
//! `<iframe>`), its own `EventHandler`, `LoadSink`, `FrameClient`,
//! `StorageHost`, `InputMonitor`, and V8 inspector `context_group`.

use dom::{Dom, NodeId, NodeRoot, Window};
use dom_api::{DevToolsFrameToken, FrameId, FrameRequest, PageId};
use elise::Persistent;

use crate::state::Scope;
use crate::window::create_window_realm;
use dom_api::frame_tree;

/// The V8 engine's own in the frames' records.
pub(crate) struct V8Frames;

impl dom_api::FrameEngine for V8Frames {
    type Frame = Realm;
    type Root = RootRealms;
    const OPENS_WINDOWS: bool = true;
}

/// A frame's realm (Blink's `LocalWindowProxy`).
pub(crate) struct Realm {
    pub(crate) context: v8::Global<v8::Context>,
    /// Its modules, from its first module script (`modules`).
    pub(crate) modules: Option<Box<crate::modules::RealmModules>>,
}

/// What a local root's realms share.
pub(crate) struct RootRealms {
    /// The inspector's context group of its frames' realms.
    pub(crate) context_group: i32,
}

pub(crate) type Frames = dom_api::Frames<V8Frames>;
pub(crate) type Frame = dom_api::LocalFrame<V8Frames>;
pub(crate) use dom_api::Pending;

/// A frame's record with its realm `context`, and no modules yet.
pub(crate) fn new_frame(
    id: FrameId,
    context: v8::Global<v8::Context>,
    document: NodeRoot,
    initial: bool,
) -> Frame {
    Frame::new(
        id,
        Realm {
            context,
            modules: None,
        },
        document,
        initial,
    )
}

/// `frame`'s realm and document are `frame`'s now (`Frames::set`): its
/// modules stay if the realm did (the initial `about:blank`'s window
/// reused).
pub(crate) fn set_frame(frames: &mut Frames, frame: Frame) {
    let id = frame.id;
    if let Some(old) = frames.set(frame)
        && let Some(new) = frames.get_mut(id)
        && old.context == new.engine.context
    {
        new.engine.modules = old.modules;
    }
}

/// The local root whose realms are of the inspector's context group
/// `group`.
pub(crate) fn root_of_context_group(frames: &Frames, group: i32) -> Option<FrameId> {
    frames
        .local_root_datas()
        .find(|data| data.engine.context_group == group)
        .map(|data| data.id)
}

/// The inspector's context group of `frame`'s realm: its local root's.
pub(crate) fn context_group_of(frames: &Frames, dom: &Dom, frame: FrameId) -> Option<i32> {
    let root = frames.local_root_of(dom, frame)?;
    frames
        .local_root_data(root)
        .map(|data| data.engine.context_group)
}

/// `frame`'s navigation on its way taken, if `pick` picks it: a child
/// frame's no longer delays its parent's `load`.
pub(crate) fn take_pending(
    state: &mut crate::state::State,
    frame: FrameId,
    pick: impl FnOnce(&Pending) -> bool,
) -> Option<Pending> {
    let child = state
        .dom
        .read(|cx| frame_tree::local_parent(cx, frame).is_some());
    let found = state.frames.get_mut(frame)?;
    let pending = found.navigation.take_if(|pending| pick(pending))?;
    if child {
        let document = found.document.clone();
        state
            .dom
            .mutate(|cx| cx.set_frame_navigating(document.get(cx.gc), false));
    }
    Some(pending)
}

/// The document of `context`'s window, with its id.
pub(crate) fn window_document(
    scope: &mut Scope<'_, '_, '_>,
    context: v8::Local<'_, v8::Context>,
) -> (NodeRoot, NodeId) {
    let global = context.global(scope.scope());
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| {
        let window = no_gc
            .unwrap::<Window>(cx.gc, global)
            .expect("a realm's window");
        let document = cx.window_document(window);
        (cx.root(document), cx.node_id(document))
    })
}

/// The local root owning the currently entered V8 context, if any.
fn current_local_root(scope: &mut Scope<'_, '_, '_>) -> Option<FrameId> {
    let global = {
        let s = scope.scope();
        s.get_current_context().global(s)
    };
    let (state, mut no_gc) = scope.state();
    let doc = state.dom.read(|cx| {
        no_gc
            .unwrap::<Window>(cx.gc, global)
            .map(|window| cx.node_id(cx.window_document(window)))
    })?;
    state
        .frames
        .of_document(&state.dom, doc)
        .and_then(|frame| state.frames.local_root_of(&state.dom, frame.id))
}

/// Whether script is running now (`ScriptHost::script_on_stack`): a frame
/// of script on V8's stack.
pub(crate) fn script_on_stack(scope: &mut Scope<'_, '_, '_>) -> bool {
    v8::StackTrace::current_stack_trace(scope.scope(), 1)
        .is_some_and(|stack| stack.get_frame_count() > 0)
}

/// A new local root's own (`ScriptHost::new_root_realms`): the next of the
/// inspector's context groups.
pub(crate) fn new_root_realms(scope: &mut Scope<'_, '_, '_>) -> RootRealms {
    let (state, _) = scope.state_mut();
    RootRealms {
        context_group: state.context_groups.get_next(),
    }
}

/// A new realm of a window of a new document at `about:blank`
/// (`ScriptHost::create_window_realm`), and that document. Its global
/// proxy is `proxy_of`'s wrapper, which stays on a remote window whose
/// frame went: the window the page holds stays the same object as its
/// document comes back to this process.
pub(crate) fn create_realm(
    scope: &mut Scope<'_, '_, '_>,
    cross_origin_isolated: bool,
    proxy_of: Option<&Persistent<dom::RemoteWindow>>,
) -> (Realm, NodeRoot) {
    let proxy = proxy_of.and_then(|window| {
        let (state, mut no_gc) = scope.state_mut();
        state
            .dom
            .read(|cx| no_gc.wrapper(cx.object_wrapper_edge(window.get(cx.gc).into())))
    });
    let context = create_window_realm(scope.scope(), "about:blank", proxy, cross_origin_isolated);
    let global = v8::Global::new(scope.scope(), context);
    let (document, _) = window_document(scope, context);
    (
        Realm {
            context: global,
            modules: None,
        },
        document,
    )
}

/// `realm`'s V8 security token (`ScriptHost::set_realm_origin`): a new
/// opaque origin's, V8's default (so that cross-realm checks go through
/// `same_origin_domain`), or that of another frame's realm.
pub(crate) fn set_realm_origin(
    scope: &mut Scope<'_, '_, '_>,
    realm: &Realm,
    origin: dom_api::RealmOrigin,
) {
    let context = v8::Local::new(scope.scope(), &realm.context);
    match origin {
        dom_api::RealmOrigin::Opaque => set_origin_token(scope, context, None),
        dom_api::RealmOrigin::Unshared => context.use_default_security_token(),
        dom_api::RealmOrigin::SameAs(frame) => {
            let other = {
                let (state, _) = scope.state();
                state
                    .frames
                    .get(frame)
                    .map(|frame| frame.engine.context.clone())
            };
            if let Some(other) = other {
                let token = v8::Local::new(scope.scope(), other).get_security_token(scope.scope());
                context.set_security_token(token);
            }
        }
    }
}

/// The inspector hears of `realm` (`ScriptHost::realm_made`), in
/// `local_root`'s context group; a local root's, in web tests, has the
/// test runner.
pub(crate) fn realm_made(
    scope: &mut Scope<'_, '_, '_>,
    realm: &Realm,
    local_root: FrameId,
    is_local_root: bool,
    devtools_token: DevToolsFrameToken,
    origin_of: &NodeRoot,
) {
    let Some(context_group) = scope
        .state()
        .0
        .frames
        .local_root_data(local_root)
        .map(|data| data.engine.context_group)
    else {
        return;
    };
    let context = v8::Local::new(scope.scope(), &realm.context);
    if !is_local_root {
        crate::devtools::realm_created(
            scope,
            context,
            context_group,
            false,
            Some(devtools_token),
            origin_of,
        );
        return;
    }
    let context_scope = &mut v8::ContextScope::new(scope.scope(), context);
    let mut inner = crate::state::scope(context_scope).expect("the engine's DOM");
    crate::devtools::realm_created(
        &mut inner,
        context,
        context_group,
        true,
        Some(devtools_token),
        origin_of,
    );
    if inner.state().0.web_tests {
        let global_obj = context.global(inner.scope());
        crate::engine::install_test_runner(inner.scope(), global_obj);
    }
}

/// `local_root`'s layout has a view of child frame `frame`, of `owner`'s
/// iframe, showing `document` (`ScriptHost::child_view_created`).
pub(crate) fn child_view_created(
    state: &mut crate::state::State,
    local_root: FrameId,
    frame: FrameId,
    owner: &NodeRoot,
    document: &NodeRoot,
) {
    if let Some(mut layout) = state.layouts.lend_root(local_root) {
        let (parent_document, owner_id, document_id) = state.dom.read(|cx| {
            let owner = owner.get(cx.gc);
            (
                cx.node_id(cx.document_of(owner)),
                cx.node_id(owner),
                cx.node_id(document.get(cx.gc)),
            )
        });
        layout.child_frame_created(
            frame,
            parent_document,
            owner_id,
            document.clone(),
            document_id,
        );
        state.layouts.restore_root(local_root, Some(layout));
    }
}

/// Top-level documents of the pages related to `document`'s (those of its
/// browsing context group; Blink's `Page::RelatedPages`), its own page's
/// not among them, in the order the pages were made.
pub(crate) fn related_top_documents(
    scope: &mut Scope<'_, '_, '_>,
    document: &NodeRoot,
) -> Vec<NodeRoot> {
    let (state, _) = scope.state();
    let related: Vec<PageId> = state.dom.read(|cx| {
        let Some(page) = cx.document_page(document.get(cx.gc)) else {
            return Vec::new();
        };
        // A closed page has no related pages.
        if cx.page(cx.page_id(page)).is_none() {
            return Vec::new();
        }
        cx.pages()
            .into_iter()
            .filter(|&other| {
                cx.page_group(other) == cx.page_group(page) && cx.page_id(other) != cx.page_id(page)
            })
            .map(|other| PageId(cx.page_id(other)))
            .collect()
    });
    state.frames.main_documents_of(&state.dom, &related)
}

/// The windows of the main frames that are proxies here
/// (`ScriptHost::related_remote_windows`): each renderer serves one
/// browsing instance, so every page it knows is related to any document's.
/// A document's own page's is among them, which a name finds in its tree
/// first.
pub(crate) fn related_remote_windows(
    scope: &mut Scope<'_, '_, '_>,
    _document: &NodeRoot,
) -> Vec<Persistent<dom::RemoteWindow>> {
    let (state, _) = scope.state();
    state.dom.read(|cx| {
        state
            .frames
            .remote_frames()
            .filter(|rf| frame_tree::is_main_frame(cx, rf.id))
            .filter_map(|rf| frame_tree::remote_window(cx, rf.id))
            .map(|window| Persistent::new(cx.gc, window))
            .collect()
    })
}

/// A blob URL of the realm of the frame showing `document`: the host told.
pub(crate) fn register_blob_url(
    scope: &mut Scope<'_, '_, '_>,
    document: Option<&NodeRoot>,
    url: &str,
    data: &dom::BlobData,
) {
    let (state, _) = scope.state_mut();
    // A worker's global's: its host's.
    let Some(document) = document else {
        if let Some(host) = state.caches.worker_global_host.as_deref() {
            host.register_blob_url(url, data);
        }
        return;
    };
    let (id, loader) = state.dom.read(|cx| {
        let document = document.get(cx.gc);
        (cx.node_id(document), cx.document_loader(document))
    });
    let Some((frame, local_root)) = state
        .frames
        .of_document(&state.dom, id)
        .and_then(|frame| Some((frame.id, state.frames.local_root_of(&state.dom, frame.id)?)))
    else {
        return;
    };
    // Through no loader the browser takes none: the URL stands for nothing,
    // as one its document never had.
    let Some(loader) = loader.map(|loader| loader.loader) else {
        return;
    };
    let Some(root_data) = state.frames.local_root_data_mut(local_root) else {
        return;
    };
    match &root_data.load_sink {
        Some(sink) => sink.register_blob_url(frame, loader, url, data),
        None => root_data.requests.push(FrameRequest::RegisterBlobUrl {
            frame,
            loader,
            url: url.to_owned(),
            data: data.clone(),
        }),
    }
}

/// The `localStorage` or `sessionStorage` (`kind`) of the frame showing
/// `document`, which its local root's storage host opens, waiting for the
/// browser; none without one, or for a document no frame shows.
pub(crate) fn open_storage_area(
    scope: &mut Scope<'_, '_, '_>,
    document: &NodeRoot,
    kind: dom::StorageKind,
) -> Option<dom_api::OpenedStorageArea> {
    let (state, _) = scope.state();
    let id = state.dom.read(|cx| cx.node_id(document.get(cx.gc)));
    let frame = state.frames.of_document(&state.dom, id)?;
    let token = state.frames.token(&state.dom, frame.id)?;
    let host = state
        .frames
        .local_root_data(state.frames.local_root_of(&state.dom, frame.id)?)?
        .storage_host
        .as_ref()?;
    host.open_storage_area(token, kind)
}

/// `call` on the cookies of `document` at its cookie URL `url`, by the
/// host's cookie host, which waits for the browser; none without one.
pub(crate) fn cookie_call(
    scope: &mut Scope<'_, '_, '_>,
    document: &NodeRoot,
    url: &str,
    call: dom_api::CookieCall,
) -> dom_api::CookieReply {
    let (state, _) = scope.state();
    let loader = state.dom.read(|cx| cx.document_loader(document.get(cx.gc)));
    match (&state.cookie_host, loader) {
        (Some(host), Some(loader)) => call.on(host.as_ref(), loader.loader, url),
        _ => dom_api::CookieReply::None,
    }
}

/// What the operation changed in Web Storage, and the cookies script set:
/// the hosts told, in order; then the windows given `storage` listeners
/// get their areas.
pub(crate) fn send_storage_changes(scope: &mut Scope<'_, '_, '_>) {
    let calling_root = current_local_root(scope);
    let (state, _) = scope.state_mut();
    let (changes, cookies) = state
        .dom
        .mutate(|cx| (cx.take_storage_changes(), cx.take_cookie_writes()));
    if !changes.is_empty() {
        let host = calling_root
            .and_then(|root| state.frames.local_root_data(root))
            .and_then(|data| data.storage_host.as_deref())
            .or_else(|| {
                state
                    .frames
                    .local_root_datas()
                    .find_map(|data| data.storage_host.as_deref())
            });
        if let Some(host) = host {
            for change in changes {
                host.storage_changed(change);
            }
        }
    }
    if let Some(host) = &state.cookie_host {
        for write in cookies {
            // Through its document's loader: none, no cookies.
            let loader = state.dom.read(|cx| {
                cx.node_by_id(write.document)
                    .and_then(|document| cx.document_loader(document))
            });
            if let Some(loader) = loader {
                host.set_cookie(loader.loader, &write.url, &write.line);
            }
        }
    }
    dom_api::open_for_listeners(&mut crate::listeners::Host { scope });
}

/// A blob URL revoked: the host told through the calling local root's sink
/// (or first available local root).
pub(crate) fn revoke_blob_url(scope: &mut Scope<'_, '_, '_>, url: &str) {
    let calling_root = current_local_root(scope);
    let (state, _) = scope.state_mut();
    // A worker's: its host's.
    if let Some(host) = state.caches.worker_global_host.as_deref() {
        host.revoke_blob_url(url);
        return;
    }
    let target = calling_root.or_else(|| state.frames.first_local_root());
    let Some(root_data) = target.and_then(|root| state.frames.local_root_data_mut(root)) else {
        return;
    };
    match &root_data.load_sink {
        Some(sink) => sink.revoke_blob_url(url),
        None => root_data.requests.push(FrameRequest::RevokeBlobUrl {
            url: url.to_owned(),
        }),
    }
}

/// The `fetch()`es and aborts the operation asked for, handed to each owning
/// local root's load sink before the call returns.
pub(crate) fn send_fetches(scope: &mut Scope<'_, '_, '_>) {
    let (state, _) = scope.state_mut();
    // A worker's: sent by its host now.
    if let Some(host) = state.caches.worker_global_host.as_deref() {
        for fetch in state.dom.mutate(|cx| cx.take_fetch_requests()) {
            match fetch {
                dom::FetchHostRequest::Start(request) => host.start_fetch(&request),
                dom::FetchHostRequest::Cancel(id) => host.cancel_fetch(id),
            }
        }
        return;
    }
    let fetches = state.dom.mutate(|cx| cx.take_fetch_requests());
    for fetch in fetches {
        match fetch {
            dom::FetchHostRequest::Start(request) => {
                let Some(document) = request.document else {
                    continue;
                };
                let Some((frame, local_root, devtools_token)) = state
                    .frames
                    .of_document(&state.dom, document)
                    .and_then(|f| {
                        Some((
                            f.id,
                            state.frames.local_root_of(&state.dom, f.id)?,
                            state.frames.devtools_token(&state.dom, f.id)?,
                        ))
                    })
                else {
                    continue;
                };
                if state
                    .frames
                    .local_root_data(local_root)
                    .is_none_or(|data| data.load_sink.is_none())
                {
                    continue;
                }
                let (loader, document_url, cache_mode) = state.dom.read(|cx| {
                    let document = cx.node_by_id(document);
                    (
                        document.and_then(|document| cx.document_loader(document)),
                        document
                            .and_then(|document| cx.document_url(document))
                            .map(|url| url.to_str().to_string()),
                        document
                            .map(|document| cx.subresource_cache_mode(document))
                            .unwrap_or_default(),
                    )
                });
                let origin = dom_api::FetchOrigin {
                    loader,
                    frame_token: Some(devtools_token.to_string()),
                    document_url,
                    cache_mode,
                    stack: state
                        .dom
                        .take_request_stack(dom::StackAsker::Fetch(request.id)),
                    ..dom_api::FetchOrigin::default()
                };
                let sent = state
                    .frames
                    .local_root_data_mut(local_root)
                    .and_then(|data| data.load_sink.as_mut())
                    .and_then(|sink| sink.start_fetch(frame, &request, &origin));
                if let Some(request_id) = sent {
                    state.dom.note_fetch_sent(
                        request_id,
                        dom::SentFetch {
                            fetch: request.id,
                            document,
                            url: request.url,
                        },
                    );
                }
            }
            dom::FetchHostRequest::Cancel(id) => {
                if let Some(request_id) = state.dom.request_of_fetch(id) {
                    let sent = state.dom.take_sent_fetch(request_id);
                    let root = sent
                        .and_then(|sent| state.frames.of_document(&state.dom, sent.document))
                        .and_then(|frame| state.frames.local_root_of(&state.dom, frame.id));
                    if let Some(sink) = root
                        .and_then(|root| state.frames.local_root_data_mut(root))
                        .and_then(|data| data.load_sink.as_mut())
                    {
                        sink.cancel_fetch(request_id);
                    } else if let Some(sink) = state
                        .frames
                        .local_root_datas_mut()
                        .find_map(|data| data.load_sink.as_mut())
                    {
                        sink.cancel_fetch(request_id);
                    }
                }
            }
        }
    }
}

/// The images queued to fetch for local root `root`'s subtree (or detached
/// documents shown in no local root), sent through `root`'s load sink; fetches
/// belonging to other local roots remain queued in the DOM.
pub(crate) fn send_image_fetches(state: &mut crate::state::State, root: FrameId) {
    let Some(mut sink) = state
        .frames
        .local_root_data_mut(root)
        .and_then(|data| data.load_sink.take())
    else {
        return;
    };
    let frames = &state.frames;
    // Which frame shows each document, read before the DOM is lent to
    // the sending (which asks of each fetch's document).
    let shown = frames.shown_documents(&state.dom, root);
    let root_token = frames.devtools_token(&state.dom, root);
    let frame_of = |document| shown.iter().find(|(shown, ..)| *shown == document);
    dom_api::send_image_fetches_for(
        &mut state.dom,
        sink.as_mut(),
        |document| frame_of(document).is_none_or(|&(_, _, in_root, _)| in_root),
        &|document| {
            let (frame, token) = frame_of(document)
                .map_or((root, root_token), |&(_, frame, _, token)| (frame, token));
            (
                frame,
                token.map(|token| token.to_string()),
                frames.get(frame).map(|frame| frame.document.clone()),
            )
        },
    );
    if let Some(data) = state.frames.local_root_data_mut(root) {
        data.load_sink = Some(sink);
    }
}

/// Sends queued image fetches for every local root through its own load sink.
pub(crate) fn send_all_image_fetches(state: &mut crate::state::State) {
    for root in state.frames.local_root_ids() {
        send_image_fetches(state, root);
    }
}

/// The scripts queued to fetch for local root `root`'s subtree, sent through
/// `root`'s load sink; fetches belonging to other local roots remain queued.
pub(crate) fn send_script_fetches(state: &mut crate::state::State, root: FrameId) {
    let Some(mut sink) = state
        .frames
        .local_root_data_mut(root)
        .and_then(|data| data.load_sink.take())
    else {
        return;
    };
    let frames = &state.frames;
    let shown = frames.shown_documents(&state.dom, root);
    let frame_of = |document| {
        shown
            .iter()
            .find(|&&(shown, _, in_root, _)| shown == document && in_root)
            .and_then(|&(_, frame, _, token)| Some((frames.get(frame)?, token)))
    };
    dom_api::send_script_fetches_for(
        &mut state.dom,
        sink.as_mut(),
        |document| frame_of(document).is_some(),
        &|document| {
            let (frame, token) = frame_of(document)?;
            Some((
                frame.id,
                token.map(|token| token.to_string()),
                Some(frame.document.clone()),
            ))
        },
    );
    if let Some(data) = state.frames.local_root_data_mut(root) {
        data.load_sink = Some(sink);
    }
}

/// Sends queued script fetches for every local root through its own load sink.
pub(crate) fn send_all_script_fetches(state: &mut crate::state::State) {
    for root in state.frames.local_root_ids() {
        send_script_fetches(state, root);
    }
}

/// `frame`'s document reached `event` of HTML's "the end": its local root's
/// title told first, then `event` to that local root's frame client.
pub(crate) fn tell_lifecycle(
    state: &mut crate::state::State,
    frame: FrameId,
    event: dom_api::DocumentLifecycle,
) {
    let Some((local_root, token, document)) = state.frames.get(frame).and_then(|f| {
        Some((
            state.frames.local_root_of(&state.dom, f.id)?,
            state.frames.devtools_token(&state.dom, f.id)?,
            f.document.clone(),
        ))
    }) else {
        return;
    };
    let is_top = state.frames.is_main_frame(&state.dom, frame);
    state.frames.tell_title(local_root, &state.dom);
    let (id, loader) = state.dom.read(|cx| {
        let document = document.get(cx.gc);
        (cx.node_id(document), cx.document_loader(document))
    });
    if let Some(client) = state
        .frames
        .local_root_data_mut(local_root)
        .and_then(|data| data.client.as_mut())
    {
        client.document_lifecycle(token, is_top, id, loader, event);
    }
}

/// The sheets of the `<link>`s of local root `root`'s frames not asked for
/// yet, asked for now through `root`'s load sink, matched against `root`'s
/// layout.
pub(crate) fn send_sheet_fetches(state: &mut crate::state::State, root: FrameId) {
    let Some(mut sink) = state
        .frames
        .local_root_data_mut(root)
        .and_then(|data| data.load_sink.take())
    else {
        return;
    };
    let documents: Vec<(FrameId, Option<String>, NodeRoot)> = state
        .frames
        .iter_in(&state.dom, root)
        .map(|frame| {
            (
                frame.id,
                state
                    .frames
                    .devtools_token(&state.dom, frame.id)
                    .map(|token| token.to_string()),
                frame.document.clone(),
            )
        })
        .collect();
    let mut layout = state.layouts.lend_root(root);
    for (frame, token, document) in documents {
        dom_api::send_sheet_fetches(
            &mut state.dom,
            layout.as_deref_mut(),
            sink.as_mut(),
            frame,
            token,
            &document,
        );
    }
    state.layouts.restore_root(root, layout);
    if let Some(data) = state.frames.local_root_data_mut(root) {
        data.load_sink = Some(sink);
    }
}

/// The dedicated workers of `documents`' windows, terminated: their
/// documents gone (HTML terminates a discarded document's workers, Blink's
/// `DedicatedWorker::ContextDestroyed`); their `Worker`s get nothing more.
pub(crate) fn terminate_workers<'a>(
    state: &mut crate::state::State,
    documents: impl IntoIterator<Item = &'a NodeRoot>,
) {
    let crate::state::State { caches, dom, .. } = state;
    let host = caches.worker_host.as_deref();
    dom.mutate(|cx| {
        for document in documents {
            let Some(window) = cx.window_of(document.get(cx.gc)) else {
                continue;
            };
            for worker in cx.context_workers(cx.window_context(window)) {
                if let Some(host) = host {
                    host.terminate_worker(cx.worker_id(worker));
                }
                cx.terminate_worker_object(worker);
            }
        }
    });
}

/// Resets detached frames' realms to V8's default (unique) security token once
/// they leave `state.frames`, so a later `document.domain` change on a shared
/// origin document never leaves a stale matching token on a detached realm.
pub(crate) fn reset_detached_tokens(scope: &mut v8::PinScope<'_, '_>, removed: &[Frame]) {
    for frame in removed {
        v8::Local::new(scope, &frame.engine.context).use_default_security_token();
    }
}

/// Updates the V8 security token of every active realm whose origin document
/// had `document.domain` set (Blink's `LocalWindowProxy::UpdateSecurityOrigin`):
/// resets each to V8's default (unique) token so subsequent cross-realm checks
/// go through `CrossOrigin::may_access` and `dom_api::same_origin_domain`.
pub(crate) fn update_domain_tokens(scope: &mut Scope<'_, '_, '_>) {
    let contexts: Vec<v8::Global<v8::Context>> = {
        let (state, _) = scope.state();
        let changed = state.dom.take_domain_changes();
        if changed.is_empty() {
            return;
        }
        state.dom.read(|cx| {
            state
                .frames
                .iter()
                .filter(|frame| {
                    let origin_id = cx.node_id(cx.origin_document(frame.document.get(cx.gc)));
                    changed.contains(&origin_id)
                })
                .map(|frame| frame.engine.context.clone())
                .collect()
        })
    };
    let v8_scope = scope.scope();
    for context in contexts {
        v8::Local::new(v8_scope, &context).use_default_security_token();
    }
}

/// A realm's V8 security token: its document's origin, so that realms of
/// the same origin reach each other's objects and the others get a
/// `TypeError` from V8's access check.
pub(crate) fn set_security_token(
    scope: &mut Scope<'_, '_, '_>,
    context: v8::Local<'_, v8::Context>,
    url: &str,
    parent: Option<&v8::Global<v8::Context>>,
    parent_has_domain: bool,
) {
    let inherits = url.starts_with("about:");
    if inherits && let Some(parent) = parent {
        if parent_has_domain {
            context.use_default_security_token();
        } else {
            let parent = v8::Local::new(scope.scope(), parent);
            let token = parent.get_security_token(scope.scope());
            context.set_security_token(token);
        }
        return;
    }
    set_origin_token(
        scope,
        context,
        url::Url::parse(url).ok().map(|url| url.origin()),
    );
}

/// `context`'s security token: `origin`'s (a new one for an opaque
/// origin, as for none).
pub(crate) fn set_origin_token(
    scope: &mut Scope<'_, '_, '_>,
    context: v8::Local<'_, v8::Context>,
    origin: Option<url::Origin>,
) {
    let text = match origin {
        Some(origin) if origin.is_tuple() => origin.ascii_serialization(),
        // An opaque origin's text has a space, which no tuple origin's has.
        _ => {
            let (state, _) = scope.state_mut();
            state.opaque_origins = state.opaque_origins.saturating_add(1);
            format!("opaque {}", state.opaque_origins)
        }
    };
    let scope = scope.scope();
    let token = v8::String::new_from_utf8(scope, text.as_bytes(), v8::NewStringType::Internalized)
        .expect("a string V8 can hold");
    context.set_security_token(token.into());
}

/// `script` run in the realm of the frame `document` is the active
/// document of (HTML's "run a classic script").
pub(crate) fn run_classic_script(
    scope: &mut Scope<'_, '_, '_>,
    document: &NodeRoot,
    script: &dom_api::ClassicScript<'_>,
) {
    if crate::listeners::stopped(scope.scope()) {
        return;
    }
    let realm = {
        let (state, _) = scope.state();
        let id = state.dom.read(|cx| cx.node_id(document.get(cx.gc)));
        state
            .frames
            .of_document(&state.dom, id)
            .map(|frame| frame.engine.context.clone())
    };
    let Some(realm) = realm else {
        return;
    };
    let scope = scope.scope();
    let context = v8::Local::new(scope, &realm);
    let scope = &mut v8::ContextScope::new(scope, context);
    let global = context.global(scope);
    v8::tc_scope!(let scope, scope);
    let (Some(source), Some(name)) = (
        v8::String::new(scope, script.source),
        v8::String::new(scope, script.url),
    ) else {
        return;
    };
    let line_offset = i32::try_from(script.line.saturating_sub(1)).unwrap_or(i32::MAX);
    let options =
        bindings::script_options(scope, import_base_url(script), Some(credentials_of(script)));
    let origin = v8::ScriptOrigin::new(
        scope,
        name.into(),
        line_offset,
        0,
        !script.muted,
        0,
        None,
        false,
        false,
        false,
        options,
    );
    let span = trace_event::trace_event!("EvaluateScript");
    let ran =
        v8::Script::compile(scope, source, Some(&origin)).and_then(|script| script.run(scope));
    drop(span);
    if ran.is_none() {
        crate::listeners::report_caught(scope, crate::listeners::ReportAt::Global(global));
    }
}

/// The base URL a classic script's `import()` resolves against.
pub(crate) fn import_base_url<'a>(script: &dom_api::ClassicScript<'a>) -> &'a str {
    if script.muted {
        "about:blank"
    } else {
        script.base_url.unwrap_or(script.url)
    }
}

/// A classic script's fetch options' credentials mode.
pub(crate) fn credentials_of(script: &dom_api::ClassicScript<'_>) -> &'static str {
    if script.use_credentials {
        "include"
    } else {
        "same-origin"
    }
}

/// The document `frame` shows unloads in its realm (HTML's "unload a
/// document"; `ScriptHost::unload_frame_document`).
pub(crate) fn unload_frame_document(
    scope: &mut Scope<'_, '_, '_>,
    frame: FrameId,
    document: &NodeRoot,
) {
    let Some(context) = scope
        .state()
        .0
        .frames
        .get(frame)
        .map(|frame| frame.engine.context.clone())
    else {
        return;
    };
    let context = v8::Local::new(scope.scope(), &context);
    let scope = &mut v8::ContextScope::new(scope.scope(), context);
    let mut scope = crate::state::scope(scope).expect("the engine's DOM");
    dom_api::unload_document(&mut crate::listeners::Host { scope: &mut scope }, document);
}

/// The realms of `removed`, frames gone from the engine's records: no
/// realm's of the same origin by its token, and gone for the inspector
/// (`ScriptHost::realms_gone`).
pub(crate) fn realms_gone(scope: &mut Scope<'_, '_, '_>, removed: &[Frame]) {
    reset_detached_tokens(scope.scope(), removed);
    for removed in removed {
        crate::devtools::realm_destroyed(scope.scope(), &removed.engine.context);
    }
}

/// Local root `root` is gone (`ScriptHost::local_root_gone`): what a test
/// of its reported and never was asked for is dropped, and its inspector
/// context group, `context_group`, is told every realm in it went (the
/// other local roots' groups stay as they are).
pub(crate) fn local_root_gone(scope: &mut Scope<'_, '_, '_>, root: FrameId, context_group: i32) {
    scope
        .state_mut()
        .0
        .harness_results
        .retain(|(of, _)| *of != Some(root));
    crate::devtools::realms_cleared(scope.scope(), context_group);
}

/// `frame`'s document is to leave its realm for another process, the
/// realm kept (`ScriptHost::window_leaving`): what the realm's script
/// finds by name stays its own window's, as when its frame navigates on
/// within the process (a function of the document that left still finds
/// that document's elements).
pub(crate) fn window_leaving(scope: &mut Scope<'_, '_, '_>, frame: FrameId) {
    let Some(context) = scope
        .state()
        .0
        .frames
        .get(frame)
        .map(|frame| frame.engine.context.clone())
    else {
        return;
    };
    let leaving = v8::Local::new(scope.scope(), &context);
    crate::window_properties::detached(scope, leaving);
}

/// `window`'s global proxy (`ScriptHost::make_remote_window_proxy`): that
/// of `replaced`, the realm of the frame it took the place of, which
/// stays its browsing context's as the document goes to another process
/// (HTML's `WindowProxy`; Blink's `LocalFrame::Swap` hands the global
/// proxies on to the `RemoteFrame`); a new one with none.
pub(crate) fn make_remote_window_proxy(
    scope: &mut Scope<'_, '_, '_>,
    window: &Persistent<dom::RemoteWindow>,
    replaced: Option<&Realm>,
) {
    let proxy =
        replaced.map(|realm| v8::Local::new(scope.scope(), &realm.context).global(scope.scope()));
    crate::window::create_remote_window_proxy(scope.scope(), window, proxy);
}

#[cfg(test)]
mod tests {
    use dom::QualName;

    use super::*;

    /// The inspector's context group is a local root's: its child frames
    /// have it, another local root's frames another.
    #[test]
    fn a_frames_context_group_is_its_local_roots() {
        let mut dom = Dom::new();
        let (first, child, second) = dom.mutate(|cx| {
            let page = cx.create_page(None, false, false);
            let first = cx.create_frame(Some(page));
            let document = cx.create_document(true);
            cx.create_window(document);
            cx.set_frame_document(first, document);
            let iframe = cx.create_element(document, QualName::html("iframe"));
            cx.append_child(document, iframe).unwrap();
            let child = cx.create_child_frame(iframe);
            let second = cx.create_frame(Some(page));
            (
                FrameId(cx.frame_id(first)),
                FrameId(cx.frame_id(child)),
                FrameId(cx.frame_id(second)),
            )
        });
        let mut frames = Frames::new();
        frames.create_local_root(first, RootRealms { context_group: 4 });
        frames.create_local_root(second, RootRealms { context_group: 7 });

        assert_eq!(root_of_context_group(&frames, 4), Some(first));
        assert_eq!(root_of_context_group(&frames, 7), Some(second));
        assert_eq!(root_of_context_group(&frames, 5), None);
        assert_eq!(context_group_of(&frames, &dom, first), Some(4));
        assert_eq!(context_group_of(&frames, &dom, child), Some(4));
        assert_eq!(context_group_of(&frames, &dom, second), Some(7));
    }
}
