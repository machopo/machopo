//! What happens to an engine's frames, the same for each engine (Blink's
//! `LocalFrame`, `RemoteFrame`, `FrameLoader` and `HTMLFrameOwnerElement`,
//! less what is V8's): the DOM's frame tree and the engine's records of it
//! changed together, the frames' host told. What needs nothing of the
//! engine is `Frames`'s; what does is asked of the `ScriptHost`.

use std::time::Instant;

use dom::{Dom, NodeRoot};
use elise::Persistent;

use crate::{
    ChildNavigation, FrameEngine, FrameHost, FrameId, FrameReplicationState, FrameToken, Frames,
    LocalFrame, LocalFrameToken, Pending, RemoteFrame, RemoteFrameInit, RemoteFrameToken,
    ScriptHost, frame_tree,
};

/// `owner`'s iframe is to navigate (its `src` or `srcdoc` set, or it
/// went into a document): its frame's host told, through its local root's
/// client, of the frame here or the proxy of the one elsewhere; booked on
/// the frame if the host took it. A navigation to a fragment of the
/// document it shows is the caller's to make: its URL.
pub fn navigate_child<H: ScriptHost>(
    host: &mut H,
    owner: &NodeRoot,
    navigation: ChildNavigation,
) -> Option<url::Url> {
    let wanted = host.with_frames(|_, dom| dom.request_stacks_wanted());
    let stack = wanted.then(|| host.script_stack()).flatten();
    let child_scroll_offset = host.read(|cx| {
        let owner_node = owner.get(cx.gc);
        let child_doc = cx.content_document(owner_node)?;
        let child_id = cx.node_id(child_doc);
        cx.lend_layout(child_doc, |layout| layout.history_scroll_offset(child_id))
            .flatten()
    });
    let start = Instant::now();
    // The document of the frame here whose navigation its host took.
    let mut sent = None;
    let fragment = host.with_frames(|frames, dom| {
        let (owner_id, owner_doc_id, document, has_user_activation) = dom.read(|cx| {
            let owner = owner.get(cx.gc);
            let owner_document = cx.document_of(owner);
            (
                cx.node_id(owner),
                cx.node_id(owner_document),
                cx.content_document(owner)
                    .map(|document| cx.node_id(document)),
                cx.window_of(owner_document)
                    .is_some_and(|window| cx.has_transient_activation(window)),
            )
        });
        if let Some(frame) = document.and_then(|document| frames.of_document(dom, document)) {
            let (id, initial, frame_document) = (frame.id, frame.initial, frame.document.clone());
            let local_root = frames.local_root_of(dom, id)?;
            let parent = dom.read(|cx| crate::frame_tree::local_parent(cx, id));
            let (here, manual_scroll_restoration) = dom.read(|cx| {
                let doc = frame_document.get(cx.gc);
                (
                    crate::child_navigation_here(cx, doc, &navigation),
                    cx.window_of(doc)
                        .is_some_and(|w| cx.window_manual_scroll_restoration(w)),
                )
            });
            let token = frames.token(dom, id);
            let asked = crate::ChildNavigationAsked {
                frame: token.map(FrameToken::Local),
                parent: parent.and_then(|parent| frames.token(dom, parent)),
                owner,
                document: Some(&frame_document),
                initial,
                navigation: &navigation,
                here: here.is_some(),
                stack: stack.as_deref(),
                has_user_activation,
                manual_scroll_restoration,
                scroll_offset: if initial { None } else { child_scroll_offset },
            };
            let begin_id = frames
                .local_root_data_mut(local_root)
                .and_then(|data| data.client.as_mut())
                .and_then(|client| client.navigate_child(&asked, dom));
            if let Some(begin_id) = begin_id {
                set_frame_load(dom, owner, &navigation, Some(begin_id), start);
                let parent_document = parent
                    .and_then(|parent| frames.get(parent))
                    .map(|parent| parent.document.clone());
                let url = match &navigation {
                    crate::ChildNavigation::Src(src) => src.as_str(),
                    crate::ChildNavigation::Srcdoc(_) => "about:srcdoc",
                    crate::ChildNavigation::AboutBlank => "about:blank",
                };
                let request = parent_document.map(|parent_document| {
                    dom.mutate(|cx| {
                        cx.set_frame_navigating(frame_document.get(cx.gc), true);
                        let owner_node = owner.get(cx.gc);
                        let request_policy = crate::image::element_referrer_policy(cx, owner_node);
                        crate::NavigationRequest::new(
                            cx,
                            begin_id,
                            Some(owner_node),
                            parent_document.get(cx.gc),
                            Some(url),
                            request_policy,
                        )
                    })
                });
                if let Some(found) = frames.get_mut(id) {
                    found.navigation = request.map(Pending::Sent);
                }
                if crate::document_loader::loads_a_document(url) {
                    sent = Some(frame_document);
                }
                return None;
            }
            return match here? {
                crate::NavigationHere::Fragment(url) => Some(url),
                crate::NavigationHere::JavaScript(url) => {
                    // Its iframe's document's policies refuse it: it goes
                    // nowhere.
                    let allowed = dom.mutate(|cx| {
                        let owner_document = cx.document_of(owner.get(cx.gc));
                        crate::history::initiator_allows_javascript_url(
                            cx,
                            owner_document,
                            Some(frame_document.get(cx.gc)),
                            &url,
                        )
                    });
                    if !allowed {
                        return None;
                    }
                    dom.mutate(|cx| cx.set_frame_navigating(frame_document.get(cx.gc), true));
                    set_frame_load(dom, owner, &navigation, None, start);
                    if let Some(found) = frames.get_mut(id) {
                        found.navigation = Some(Pending::Here(url));
                    }
                    if let (Some(token), Some(client)) = (
                        token,
                        frames
                            .local_root_data_mut(local_root)
                            .and_then(|data| data.client.as_mut()),
                    ) {
                        client.commit_here(token);
                    }
                    None
                }
            };
        }

        // Remote `<iframe>` navigation: send `BeginNavigation` with
        // `FrameToken::Remote(remote_token)` and let the browser drive it.
        let (remote_token, local_root) = frames.remote_child_of_owner(dom, owner_id)?;
        let parent_token = frames
            .of_document(dom, owner_doc_id)
            .and_then(|parent| frames.token(dom, parent.id));
        let asked = crate::ChildNavigationAsked {
            frame: Some(FrameToken::Remote(remote_token)),
            parent: parent_token,
            owner,
            document: None,
            initial: false,
            navigation: &navigation,
            here: false,
            stack: stack.as_deref(),
            has_user_activation,
            manual_scroll_restoration: false,
            scroll_offset: None,
        };
        if let Some(client) = frames
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
            && let Some(begin_id) = client.navigate_child(&asked, dom)
        {
            set_frame_load(dom, owner, &navigation, Some(begin_id), start);
        }
        None
    });
    // The document it navigates from is aborted, as its frame's own
    // script's navigation aborts it (`history::update_navigations`).
    if let Some(document) = sent {
        crate::document_loader::abort_for_navigation(host, &document);
    }
    fragment
}

/// `owner`, an `<iframe>`, asked at `start` for its frame's `navigation`, its
/// host's `id`: its document's `performance` tells of it as it ends, and no
/// more of the one before, which it takes the place of.
fn set_frame_load(
    dom: &mut Dom,
    owner: &NodeRoot,
    navigation: &ChildNavigation,
    id: Option<u64>,
    start: Instant,
) {
    let load = match navigation {
        ChildNavigation::Src(url) if dom::EndedLoad::tells_of(url) => Some(dom::FrameLoad {
            navigation: id,
            name: url.clone(),
            start,
        }),
        ChildNavigation::Src(_) | ChildNavigation::Srcdoc(_) | ChildNavigation::AboutBlank => None,
    };
    dom.mutate(|cx| {
        let owner = owner.get(cx.gc);
        cx.set_frame_load(cx.document_of(owner), cx.node_id(owner), load);
    });
}

/// `window.stop()` (HTML's "stop document loading", Blink's
/// `LocalDOMWindow::stop`): clears pending renderer-side navigations and
/// queued `<form>` planned navigations across `this`'s local subtree, informs
/// the browser before firing any synchronous `readystatechange` events (so a
/// navigation started inside `readystatechange` is not canceled by this stop),
/// and aborts each snapshotted document's active load/parser.
pub(crate) fn window_stop<H: ScriptHost>(
    host: &mut H,
    this: Persistent<dom::Window>,
) -> Result<(), crate::ApiError> {
    let root_frame = host.with_frames(|frames, dom| {
        let doc_id = dom.read(|cx| cx.node_id(cx.window_document(this.get(cx.gc))));
        frames.of_document(dom, doc_id).map(|frame| frame.id)
    });
    if let Some(root_frame) = root_frame {
        stop_local_subtree(host, root_frame, true);
    }
    Ok(())
}

/// Stops loading the local frame subtree rooted at `token` in response to an
/// ancestor stopping in another process (`RendererMsg::StopFrameLoading`).
/// Does not echo `FrameClient::stop_loading` back to the browser.
pub fn stop_frame_loading<H: ScriptHost>(host: &mut H, token: LocalFrameToken) {
    let root_frame = host.with_frames(|_, dom| dom.read(|cx| frame_tree::of_token(cx, token)));
    if let Some(root_frame) = root_frame {
        stop_local_subtree(host, root_frame, false);
    }
}

fn stop_local_subtree<H: ScriptHost>(host: &mut H, root_frame: FrameId, notify_browser: bool) {
    let documents = host.with_frames(|frames, dom| {
        let subtree = dom.read(|cx| frame_tree::with_below(cx, root_frame));
        let mut documents = Vec::with_capacity(subtree.len());
        for frame_id in subtree {
            if let Some(frame) = frames.get_mut(frame_id) {
                frame.navigation = None;
                let doc = frame.document.clone();
                dom.mutate(|cx| {
                    let node = doc.get(cx.gc);
                    cx.set_frame_navigating(node, false);
                    cx.bump_document_stop_generation(node);
                });
                documents.push(doc);
            }
        }
        if notify_browser
            && let (Some(token), Some(local_root)) = (
                frames.token(dom, root_frame),
                frames.local_root_of(dom, root_frame),
            )
            && let Some(client) = frames
                .local_root_data_mut(local_root)
                .and_then(|data| data.client.as_mut())
        {
            client.stop_loading(token);
        }
        documents
    });
    for document in &documents {
        crate::document_loader::abort_for_navigation(host, document);
        crate::eventsource::stop_document_event_sources(host, document);
    }
}

/// Child frame `document`'s, its iframe removed, unloads, then those in it
/// (Blink's `LocalFrame::DetachImpl` unloads, then detaches its
/// children): each in its realm, in the order they were made; an initial
/// `about:blank` fires nothing.
pub fn unload_child<H: FrameHost>(host: &mut H, document: &NodeRoot) {
    let frame = host.with_frames(|frames, dom| {
        let id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
        frames.of_document(dom, id).map(|frame| frame.id)
    });
    if let Some(frame) = frame {
        unload_frame(host, frame);
    }
}

/// `frame`'s document unloads, then those of the frames in it: no frame
/// is made in it and none navigates meanwhile (`Cx::unloading`). One
/// unloading already (its frame removed by a listener of its own
/// `pagehide` or `unload`, as it navigates on) isn't told again (Blink's
/// `Document::DispatchUnloadEvents` returns past `kPageHideInProgress`).
fn unload_frame<H: FrameHost>(host: &mut H, frame: FrameId) {
    let found = host.with_frames(|frames, dom| {
        frames.get(frame).map(|found| {
            let quiet = dom.read(|cx| {
                let document = found.document.get(cx.gc);
                cx.is_discarded(document) || cx.unloading(document)
            });
            (found.document.clone(), found.initial || quiet)
        })
    });
    let Some((document, quiet)) = found else {
        return;
    };
    host.mutate(|cx| cx.change_unload_counter(document.get(cx.gc), true));
    if !quiet {
        host.unload_frame_document(frame, &document);
    }
    let children = host.with_frames(|_, dom| dom.read(|cx| frame_tree::local_children(cx, frame)));
    for child in children {
        unload_frame(host, child);
    }
    host.mutate(|cx| cx.change_unload_counter(document.get(cx.gc), false));
}

/// The windows of `documents` go: the promises their registries keep
/// pending (`whenDefined`'s) and those media elements do (`play()`'s) with
/// them, never settled, the engine forgetting what it kept to settle them by
/// (`FrameHost::forget_promises`).
fn forget_promises_of_windows<H: FrameHost>(host: &mut H, documents: &[NodeRoot]) {
    let promises: Vec<u64> = host.mutate(|cx| {
        documents
            .iter()
            .flat_map(|document| {
                let document = document.get(cx.gc);
                let mut promises = cx.take_waiting_plays(document);
                if let Some(window) = cx.window_of(document) {
                    promises.extend(cx.take_all_when_defined(window));
                }
                promises
            })
            .collect()
    });
    if !promises.is_empty() {
        host.forget_promises(&promises);
    }
}

fn settle_gone_promises<H: FrameHost>(
    host: &mut H,
    reject_fs: &[u64],
    resolve_fs: &[u64],
    sa_has: &[u64],
    sa_req: &[u64],
) {
    if !reject_fs.is_empty() {
        host.settle_promises(
            reject_fs,
            Some(crate::ApiError::type_error("Fullscreen request failed")),
        );
    }
    if !resolve_fs.is_empty() {
        host.settle_promises(resolve_fs, None);
    }
    if !sa_has.is_empty() {
        host.settle_promises(
            sa_has,
            Some(crate::ApiError::dom(crate::ExceptionName::InvalidState)),
        );
    }
    if !sa_req.is_empty() {
        host.settle_promises(
            sa_req,
            Some(crate::ApiError::dom(crate::ExceptionName::NotAllowed)),
        );
    }
}

/// The frames of `gone` (what the DOM took out of its tree, `detach_frame`'s
/// list) below local root `local_root`, out of the engine's records too:
/// their workers terminated, their windows' pending promises forgotten,
/// the openers that were their windows cleared, their loads' host told,
/// and their realms gone. `local_root`'s client hears of those of
/// `direct` (`Frames::take_gone`). The records, for what the caller hands
/// on of them.
pub fn frames_gone<H: FrameHost>(
    host: &mut H,
    local_root: FrameId,
    direct: &[(FrameId, FrameToken)],
    gone: &[FrameId],
) -> Vec<LocalFrame<H::Engine>> {
    let (reject_fs, mut resolve_fs) =
        host.with_frames(|frames, _| frames.take_pending_fullscreen_promises_for_frames(gone));
    let (sa_has, sa_req) =
        host.with_frames(|frames, _| frames.take_pending_storage_access_promises_for_frames(gone));
    let removed = host.with_frames(|frames, dom| {
        let removed = frames.take_gone(local_root, direct, gone);
        frames.forget_policies_of_frameless_owners(dom);
        removed
    });
    let documents: Vec<NodeRoot> = removed.iter().map(|frame| frame.document.clone()).collect();
    host.mutate(|cx| {
        for document in &documents {
            resolve_fs.extend(cx.take_pending_fullscreen_promises(document.get(cx.gc)));
        }
    });
    forget_promises_of_windows(host, &documents);
    settle_gone_promises(host, &reject_fs, &resolve_fs, &sa_has, &sa_req);
    host.terminate_workers(&documents);
    host.with_frames(|frames, _| {
        if let Some(sink) = frames
            .local_root_data(local_root)
            .and_then(|data| data.load_sink.as_ref())
        {
            for removed in &removed {
                sink.frame_gone(removed.id);
            }
        }
    });
    host.realms_gone(&removed);
    removed
}

/// Local root `root` goes, with every frame below it (Blink's
/// `LocalFrame::Detach` of a local root as its `WebFrameWidget` closes):
/// their records out, their workers terminated, their windows' pending
/// promises forgotten and fullscreen / storage-access promises settled,
/// their documents discarded and the root's frame out of the DOM's tree,
/// the openers that were their windows cleared, their loads' host told,
/// their realms torn down (IndexedDB scopes forgotten, stream ports and
/// pending remote blob reads cancelled), and what the engine kept for the
/// root gone. No `unload` fires: the browser asked for that before, if it
/// was to. The frames' records, for what the caller hands on of them
/// (preserving the old global proxy for `swap_local_root_to_remote` until
/// dropped); none if `root` is no local root.
pub fn destroy_local_root<H: FrameHost>(
    host: &mut H,
    root: FrameId,
) -> Option<Vec<LocalFrame<H::Engine>>> {
    let gone = host.with_frames(|frames, dom| {
        frames
            .has_local_root(root)
            .then(|| dom.read(|cx| frame_tree::with_below(cx, root)))
    })?;
    let (reject_fs, mut resolve_fs) =
        host.with_frames(|frames, _| frames.take_pending_fullscreen_promises_for_frames(&gone));
    let (sa_has, sa_req) =
        host.with_frames(|frames, _| frames.take_pending_storage_access_promises_for_frames(&gone));
    let (data, removed) = host.with_frames(|frames, dom| frames.remove_local_root(dom, root))?;
    let documents: Vec<NodeRoot> = removed.iter().map(|frame| frame.document.clone()).collect();
    host.mutate(|cx| {
        for document in &documents {
            resolve_fs.extend(cx.take_pending_fullscreen_promises(document.get(cx.gc)));
        }
    });
    host.terminate_workers(&documents);
    forget_promises_of_windows(host, &documents);
    settle_gone_promises(host, &reject_fs, &resolve_fs, &sa_has, &sa_req);
    host.with_frames(|frames, dom| {
        dom.mutate(|cx| {
            // Every frame below goes with it, its document discarded;
            // the root's leaves its remote parent's children.
            if let Some(frame) = cx.frame(root.0) {
                cx.detach_frame(frame);
            }
        });
        frames.forget_policies_of_frameless_owners(dom);
    });
    if let Some(sink) = &data.load_sink {
        for frame in &removed {
            sink.frame_gone(frame.id);
        }
    }
    if !removed.is_empty() {
        host.realms_gone(&removed);
    }
    host.local_root_gone(root, &data);
    Some(removed)
}

/// A new proxy at `parent` (Blink's `RemoteFrame`, with what the browser
/// replicated to it): its window, of the name `replication` tells, and its
/// frame, which the browser knows by `token` and DevTools by
/// `devtools_token`. Returns the window and its frame's number.
fn new_proxy<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    token: RemoteFrameToken,
    devtools_token: crate::DevToolsFrameToken,
    replication: &FrameReplicationState,
    parent: dom::RemoteWindowParent<'gc>,
) -> (Persistent<dom::RemoteWindow>, FrameId) {
    let window = cx.create_remote_window(token.0, replication.name.as_str().to_owned(), parent);
    cx.set_remote_window_user_activated(window, replication.user_activated);
    let id = frame_tree::of_remote_window(cx, window).expect("a new remote window's frame");
    frame_tree::set_tokens(cx, id, token.0, devtools_token);
    (Persistent::new(cx.gc, window), id)
}

/// `destroy_local_root` for a main frame whose document goes to another
/// process while windows here still reach it (Blink's `Frame::Swap` of a
/// local main frame for a `RemoteFrame`, as `Unload` asks with a proxy's
/// token): the proxy `init` describes is its page's main frame from now,
/// its window the one script held (the global proxy of the realm that
/// went, handed on after its frame is detached, as Blink's
/// `Frame::SwapImpl`), and the windows whose `opener` it was have that one
/// as theirs. Whether it was swapped: a root with no document isn't.
pub fn swap_local_root_to_remote<H: FrameHost>(
    host: &mut H,
    root: FrameId,
    init: RemoteFrameInit,
) -> bool {
    let Some(before) = host.with_frames(|frames, _| frames.document(root)) else {
        return false;
    };
    host.window_leaving(root);
    let (window, id) = host.with_frames(|frames, dom| {
        let (window, id) = dom.mutate(|cx| {
            new_proxy(
                cx,
                init.token,
                init.devtools_token,
                &init.replication,
                dom::RemoteWindowParent::Top(cx.page(init.page.0)),
            )
        });
        // What opened through it keeps it as its opener: before the
        // local root's windows' are cleared with it.
        frames.retarget_openers(
            dom,
            &WindowRoot::Local(before),
            &WindowRoot::Remote(window.clone()),
        );
        (window, id)
    });
    let removed = destroy_local_root(host, root).unwrap_or_default();
    // The page's main frame is the proxy now.
    host.with_frames(|_, dom| dom.mutate(|cx| frame_tree::set_main_frame(cx, id)));
    let replaced = removed.iter().find(|frame| frame.id == root);
    host.make_remote_window_proxy(&window, replaced.map(|frame| &frame.engine));
    host.with_frames(|frames, _| {
        frames.push_remote(RemoteFrame {
            id,
            surface_id: None,
            crashed: false,
        });
    });
    true
}

/// A child frame of `parent` went with its iframe, and those below it:
/// `gone`, the frames the DOM took out of its tree, its own first, which
/// the browser knows by `token`.
pub fn discard_child<H: FrameHost>(
    host: &mut H,
    parent: FrameId,
    token: Option<FrameToken>,
    gone: &[FrameId],
) {
    let Some(&frame) = gone.first() else {
        return;
    };
    let Some(local_root) = host.with_frames(|frames, dom| frames.local_root_of(dom, parent)) else {
        return;
    };
    let direct: Vec<_> = token.map(|token| (frame, token)).into_iter().collect();
    frames_gone(host, local_root, &direct, gone);
    child_view_removed(host, local_root, frame);
}

/// Child frame `frame`, of `owner`'s iframe, shows `document` under
/// `local_root`: its local root's layout has a view of it at once, for
/// what script reads of it next (Blink makes the `LocalFrameView` as the
/// frame is made, in core). Nothing for a host with no layout.
fn child_view_created<H: ScriptHost>(
    host: &mut H,
    local_root: FrameId,
    frame: FrameId,
    owner: &NodeRoot,
    document: &NodeRoot,
) {
    host.read(|cx| {
        let owner = owner.get(cx.gc);
        let parent = cx.node_id(cx.document_of(owner));
        let (owner, document_node) = (cx.node_id(owner), cx.node_id(document.get(cx.gc)));
        cx.lend_root_layout(local_root, |layout| {
            layout.child_frame_created(frame, parent, owner, document.clone(), document_node);
        });
    });
}

/// Child frame `frame` is no longer shown in `local_root`'s document: its
/// local root's layout drops its view of it.
fn child_view_removed<H: ScriptHost>(host: &mut H, local_root: FrameId, frame: FrameId) {
    host.read(|cx| {
        cx.lend_root_layout(local_root, |layout| layout.child_frame_removed(frame));
    });
}

/// The frames inside child frame `frame`'s document, as it navigates to
/// another (Blink's `FrameLoader::DetachChildren`): gone as a removed
/// iframe's are, `frame` itself kept.
pub fn discard_descendants<H: FrameHost>(host: &mut H, frame: FrameId) {
    let found = host.with_frames(|frames, dom| {
        let local_root = frames.local_root_of(dom, frame)?;
        Some(dom.mutate(|cx| {
            let mut gone = Vec::new();
            let children = cx.frame(frame.0).map(|frame| cx.frame_children(frame));
            let children = children.unwrap_or_default();
            let direct = frame_tree::children_tokens(cx, frame);
            for child in children {
                gone.extend(cx.detach_frame(child).into_iter().map(FrameId));
            }
            (local_root, direct, gone)
        }))
    });
    let Some((local_root, direct, gone)) = found else {
        return;
    };
    frames_gone(host, local_root, &direct, &gone);
}

/// A proxy for a frame of another process the browser tells of
/// (`CreateRemoteFrame`; Blink's `RemoteFrame` made by
/// `WebRemoteFrameImpl::CreateForPortalOrFencedFrame` and its kin): its
/// window, a child of its parent's if that is a proxy too (after the
/// sibling the browser names, first if none), and its global proxy. One it
/// told of before only takes what it says now.
pub fn create_remote_frame<H: FrameHost>(host: &mut H, init: RemoteFrameInit) {
    let made = host.with_frames(|frames, dom| {
        if let Some(window) = frames.update_remote_frame(dom, &init) {
            dom.mutate(|cx| {
                frame_tree::replicate(cx, window.get(cx.gc), &init.replication);
            });
            return None;
        }
        let parent = match init.parent {
            Some(FrameToken::Remote(parent)) => frames.remote_window(dom, parent),
            _ => None,
        };
        // The sibling before it: a proxy's window, or a local root's
        // document's.
        let previous_remote = match init.previous_sibling {
            Some(FrameToken::Remote(previous)) => frames.remote_window(dom, previous),
            _ => None,
        };
        let previous_local = match init.previous_sibling {
            Some(FrameToken::Local(previous)) => frames
                .of_token(dom, previous)
                .and_then(|id| frames.get(id))
                .map(|frame| frame.document.clone()),
            _ => None,
        };
        let (window, id) = dom.mutate(|cx| {
            let parent = match &parent {
                Some(parent) => {
                    let parent = parent.get(cx.gc);
                    let previous = match (&previous_remote, &previous_local) {
                        (Some(previous), _) => Some(previous.get(cx.gc).into()),
                        (None, Some(previous)) => cx.window_of(previous.get(cx.gc)).map(Into::into),
                        (None, None) => None,
                    };
                    dom::RemoteWindowParent::Remote { parent, previous }
                }
                None => dom::RemoteWindowParent::Top(cx.page(init.page.0)),
            };
            let made = new_proxy(
                cx,
                init.token,
                init.devtools_token,
                &init.replication,
                parent,
            );
            if init.is_main_frame {
                frame_tree::set_main_frame(cx, made.1);
            }
            made
        });
        Some((window, id))
    });
    let Some((window, id)) = made else {
        return;
    };
    host.make_remote_window_proxy(&window, None);
    host.with_frames(|frames, _| {
        frames.push_remote(RemoteFrame {
            id,
            surface_id: None,
            crashed: false,
        });
    });
}

/// Swaps an existing local child frame `local_token` in place into a
/// `RemoteFrame` proxy `remote_token` (Chromium's `LocalFrame::Swap` ->
/// `RemoteFrame`), preserving the owner `<iframe>` element, unloading and
/// discarding the old local subtree (without reporting `DidDetachFrame` back
/// to the browser), removing its child layout `FrameView`, and binding the
/// new proxy to the `<iframe>`, with the global proxy of the realm that
/// went.
pub fn swap_local_to_remote<H: FrameHost>(
    host: &mut H,
    local_token: LocalFrameToken,
    remote_token: RemoteFrameToken,
    replication: FrameReplicationState,
) -> Option<FrameId> {
    let frame_id = host.with_frames(|frames, dom| {
        let id = frames.of_token(dom, local_token)?;
        frames.get(id)?;
        dom.read(|cx| {
            frame_tree::local_parent(cx, id)?;
            frame_tree::owner(cx, id).map(|_| ())
        })?;
        Some(id)
    })?;
    unload_frame(host, frame_id);

    // Re-check after unload handlers ran (script may have removed the iframe).
    let (local_root, owner, devtools_token) = host.with_frames(|frames, dom| {
        frames.get(frame_id)?;
        let (local_root, owner) = dom.read(|cx| {
            frame_tree::local_parent(cx, frame_id)?;
            Some((
                frame_tree::local_root(cx, frame_id)?,
                cx.root(frame_tree::owner(cx, frame_id)?),
            ))
        })?;
        Some((local_root, owner, frames.devtools_token(dom, frame_id)?))
    })?;
    host.window_leaving(frame_id);
    // Its frame out of the tree, with those below it: their records here
    // go by the DOM's list.
    let gone: Vec<FrameId> = host.with_frames(|_, dom| {
        dom.mutate(|cx| {
            cx.frame(frame_id.0)
                .map(|frame| cx.detach_frame(frame))
                .unwrap_or_default()
                .into_iter()
                .map(FrameId)
                .collect()
        })
    });
    // The browser keeps the frame's policy as the remote frame takes its
    // place: what was sent for its iframe stays sent, though the iframe
    // has no frame meanwhile (`frames_gone` forgets those of such).
    let sent_policy = host.with_frames(|frames, dom| {
        let owner = dom.read(|cx| cx.node_id(owner.get(cx.gc)));
        Some((owner, frames.sent_frame_policy(owner)?.clone()))
    });
    // The browser swapped it: nothing of it is told back. Its record is
    // kept for its realm, whose global proxy the remote window takes.
    let removed = frames_gone(host, local_root, &[], &gone);
    let replaced = removed.into_iter().find(|removed| removed.id == frame_id);
    let (window, id) = host.with_frames(|_, dom| {
        dom.mutate(|cx| {
            // DevTools knows it by what it knew the frame it replaces by.
            new_proxy(
                cx,
                remote_token,
                devtools_token,
                &replication,
                dom::RemoteWindowParent::Owner(owner.get(cx.gc)),
            )
        })
    });
    child_view_removed(host, local_root, frame_id);
    host.make_remote_window_proxy(&window, replaced.as_ref().map(|replaced| &replaced.engine));
    host.with_frames(|frames, _| {
        // Its local root is changed already, by the frame that went.
        frames.push_remote(RemoteFrame {
            id,
            surface_id: None,
            crashed: false,
        });
        if let Some((owner, (sandbox, container_policy))) = sent_policy {
            frames.record_sent_frame_policy(owner, sandbox, container_policy);
        }
        if let Some(client) = frames
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
        {
            client.frame_token_swapped(
                crate::FrameToken::Local(local_token),
                crate::FrameToken::Remote(remote_token),
            );
        }
    });
    Some(frame_id)
}

/// Whose a new realm is, to the engine's own checks between realms
/// (`ScriptHost::create_window_realm`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RealmOrigin {
    /// A new opaque origin's.
    Opaque,
    /// This tuple origin's, as every realm of it is.
    Tuple(url::Origin),
    /// No other realm's by the engine's own check: its origin's document
    /// has set `document.domain`, so each access is checked by origin.
    Unshared,
    /// The origin `frame`'s realm is of.
    SameAs(FrameId),
}

/// Whether a child frame's document at `url` has its iframe's document's
/// origin when nothing else names one: an `about:` one (`about:blank`,
/// `about:srcdoc`), and a `javascript:` URL's (the document its host
/// commits for it, of its initiator's origin by HTML).
pub fn inherits_owners_origin(url: &str) -> bool {
    url.starts_with("about:") || url.starts_with("javascript:")
}

impl RealmOrigin {
    /// A new document's realm's, from what decides the document's origin
    /// (`commit_document`): a new opaque one's sandboxed so; `source`'s
    /// (the realm of the frame showing its origin's document, if one
    /// does); else `url`'s.
    fn of_new<E: FrameEngine>(
        frames: &Frames<E>,
        dom: &dom::Dom,
        url: &str,
        sandbox: crate::SandboxFlags,
        source: Option<&NodeRoot>,
    ) -> Self {
        if sandbox.contains(crate::SandboxFlags::ORIGIN) {
            return Self::Opaque;
        }
        let origin = match source {
            Some(source) => {
                let (has_domain, of, origin) = dom.read(|cx| {
                    let source = source.get(cx.gc);
                    (
                        cx.has_document_domain(source),
                        cx.node_id(cx.origin_document(source)),
                        cx.document_origin(source),
                    )
                });
                if has_domain {
                    return Self::Unshared;
                }
                if let Some(shown) = frames.of_document(dom, of) {
                    return Self::SameAs(shown.id);
                }
                origin
            }
            None => url::Url::parse(url).ok().map(|url| url.origin()),
        };
        match origin {
            Some(origin) if origin.is_tuple() => Self::Tuple(origin),
            _ => Self::Opaque,
        }
    }

    /// A new document's that takes its origin from `source`'s frame's:
    /// `opaque` if it is sandboxed into one of its own, and not shared
    /// if `source`'s has set `document.domain`.
    fn inherited(opaque: bool, source_has_domain: bool, source: FrameId) -> Self {
        if opaque {
            Self::Opaque
        } else if source_has_domain {
            Self::Unshared
        } else {
            Self::SameAs(source)
        }
    }
}

/// HTML's "create a new child navigable" for `owner`: a realm whose global
/// is a window of a new HTML document at `about:blank`, the child of the
/// frame showing `owner`'s document; the host told. None if no frame shows
/// that document.
pub fn create_child<H: FrameHost>(host: &mut H, owner: &NodeRoot) -> Option<NodeRoot> {
    let (parent, local_root) = host.with_frames(|frames, dom| {
        let document = dom.read(|cx| cx.node_id(cx.document_of(owner.get(cx.gc))));
        let parent = frames.of_document(dom, document)?.id;
        let local_root = frames.local_root_of(dom, parent)?;
        frames.local_root_data(local_root)?;
        Some((parent, local_root))
    })?;
    // Script on the stack made it, not the parser (Blink's
    // `is_created_by_script`), before any of its own realm's.
    let created_by_script = host.script_on_stack();
    // Its initial `about:blank`'s realm inherits its creator's capabilities.
    let (cross_origin_isolated, is_secure_context) = host.with_frames(|_, dom| {
        dom.read(|cx| {
            let doc = cx.document_of(owner.get(cx.gc));
            (
                crate::document_cross_origin_isolated(cx, doc),
                crate::document_is_secure_context(cx, doc),
            )
        })
    });
    // Sandboxed by its iframe's flags and its parent's document's, its
    // initial `about:blank` too (the browser adds the parent's to what it
    // is told: the iframe's alone).
    let (
        owner_id,
        own_sandbox,
        sandbox,
        parent_has_domain,
        parent_referrer_policy,
        parsed_container_policy,
        wire_container_policy,
        initial_coi_allowed,
    ) = host.with_frames(|_, dom| {
        dom.read(|cx| {
            let owner = owner.get(cx.gc);
            let parent = cx.document_of(owner);
            let own = crate::iframe_sandbox(cx, owner);
            let sandbox = own | crate::document_sandbox(cx, parent);
            let parsed_container = crate::permissions_policy::iframe_container_policy(cx, owner);
            let wire_container = if parsed_container.is_empty() {
                protocol::permissions_policy::WireContainerPolicy::empty()
            } else {
                protocol::permissions_policy::WireContainerPolicy::from_site(&parsed_container)
            };
            let parent_policy = cx.document_permissions_policy(parent);
            let initial_origin = if sandbox.contains(crate::SandboxFlags::ORIGIN) {
                url::Origin::new_opaque()
            } else {
                cx.document_origin(parent)
                    .unwrap_or_else(url::Origin::new_opaque)
            };
            let initial_policy = site::PermissionsPolicy::create_from_parent(
                Some(&parent_policy),
                &parsed_container,
                Vec::new(),
                initial_origin,
            );
            (
                cx.node_id(owner),
                own,
                sandbox,
                cx.has_document_domain(parent),
                cx.document_referrer_policy(parent),
                parsed_container,
                wire_container,
                initial_policy
                    .is_feature_enabled(site::PermissionsPolicyFeature::CrossOriginIsolated),
            )
        })
    });
    let opaque = sandbox.contains(crate::SandboxFlags::ORIGIN);
    // Its initial `about:blank`'s origin, its parent's; a new opaque one
    // sandboxed so.
    let (realm, document) = host.create_window_realm(
        cross_origin_isolated && initial_coi_allowed,
        is_secure_context,
        None,
        RealmOrigin::inherited(opaque, parent_has_domain, parent),
    );
    // Its frame, the last child of its iframe's document's: its number is
    // what its records here go by.
    let id = host.with_frames(|_, dom| {
        dom.mutate(|cx| {
            cx.set_document_referrer_policy(document.get(cx.gc), parent_referrer_policy);
            FrameId(cx.frame_id(cx.create_child_frame(owner.get(cx.gc))))
        })
    });
    let token = crate::new_frame_token();
    let devtools_token = crate::DevToolsFrameToken(token.0);
    // The browser's frame tree and DevTools have it at once, before its
    // realm (Blink's `LocalFrame` constructor tells `frameAttached`
    // before the frame's context is made), with the stack of the script
    // that made it if DevTools wants it (taken now, as Blink's
    // `FrameAttachedToParent` takes its own).
    let stack = host
        .with_frames(|_, dom| dom.frame_stacks_wanted())
        .then(|| host.script_stack())
        .flatten();
    let parent_document = host.with_frames(|frames, dom| {
        // Its name, its iframe's now (HTML gives the attribute to the
        // navigable as it is made alone).
        let (name, parent_document) = dom.read(|cx| {
            let owner = owner.get(cx.gc);
            (iframe_name(cx, owner), cx.root(cx.document_of(owner)))
        });
        let parent_token = frames.token(dom, parent);
        let parent_devtools = frames.devtools_token(dom, parent);
        frames.record_sent_frame_policy(owner_id, own_sandbox, wire_container_policy.clone());
        if let (Some(parent_token), Some(parent_devtools)) = (parent_token, parent_devtools)
            && let Some(client) = frames
                .local_root_data_mut(local_root)
                .and_then(|data| data.client.as_mut())
        {
            client.child_frame_created(
                &crate::ChildFrameMade {
                    parent: parent_token,
                    parent_devtools,
                    frame: token,
                    name: &name,
                    created_by_script,
                    stack: stack.as_deref(),
                    sandbox: own_sandbox,
                    container_policy: &wire_container_policy,
                },
                dom,
            );
        }
        parent_document
    });
    // The inspector hears of it, of its parent's origin, in its local
    // root's group.
    host.realm_made(&realm, local_root, false, devtools_token, &parent_document);
    host.with_frames(|frames, dom| {
        // Its page (whose focus and visibility are its window's) is its
        // parent's.
        dom.mutate(|cx| {
            let doc = document.get(cx.gc);
            let owner = owner.get(cx.gc);
            let parent_doc = cx.document_of(owner);
            cx.set_initial_about_blank(doc);
            // Its parent's origin; one sandboxed into an origin of its
            // own has no other's.
            crate::frame::commit_document(cx, doc, Some("about:blank"), sandbox, Some(parent_doc));
            cx.set_document_origin_agent_cluster(doc, cx.document_origin_agent_cluster(parent_doc));
            let parent_policy = cx.document_permissions_policy(parent_doc);
            let child_origin = cx
                .document_origin(doc)
                .unwrap_or_else(url::Origin::new_opaque);
            let child_policy = site::PermissionsPolicy::create_from_parent(
                Some(&parent_policy),
                &parsed_container_policy,
                Vec::new(),
                child_origin,
            );
            cx.set_document_permissions_policy(doc, child_policy);
            // Its parent's Content Security Policies, as the rest of its
            // policy container (HTML's "create a new child navigable").
            cx.set_document_content_security_policies(
                doc,
                cx.document_content_security_policies(parent_doc),
            );
            cx.set_document_prohibits_mixed_security_contexts(
                doc,
                cx.document_prohibits_mixed_security_contexts(parent_doc),
            );
            cx.set_document_insecure_requests_policy(
                doc,
                cx.document_insecure_requests_policy(parent_doc),
            );
            // Its browsing context's name: its iframe's `name` attribute
            // as made.
            if let Some(frame) = cx.frame(id.0) {
                cx.set_frame_name(frame, iframe_name(cx, owner));
            }
        });
        dom.read(|cx| frame_tree::set_tokens(cx, id, token.0, devtools_token));
        frames.set(LocalFrame::new(id, realm, document.clone(), true));
        if let Some(data) = frames.local_root_data_mut(local_root) {
            data.changed = true;
        }
    });
    child_view_created(host, local_root, id, owner, &document);
    Some(document)
}

/// `owner`'s (an iframe's) `name` attribute, empty with none.
fn iframe_name<'gc>(cx: &dom::Cx<'_, 'gc>, owner: elise::Gc<'gc, dom::Node>) -> String {
    cx.attribute_value_by_id(owner, dom::names::local::NAME)
        .map(|name| name.borrow().to_string())
        .unwrap_or_default()
}

/// HTML's window open steps' new top-level traversable, which script of
/// `opener` (a document) asked for (`window.open` with a target no window
/// has): its local root's host asks the browser
/// (`FrameClient::create_new_window`, Blink's `CreateNewWindow`), and a
/// window that opened in this renderer becomes a new page and local root
/// at once, its initial `about:blank` (which the caller fills) of
/// `opener`'s origin (opaque if `opener`'s propagated sandbox says so), its
/// opener `opener`'s window, and the loader its host registered for it its
/// document's. Blocked where no host is to ask, and for an engine that
/// opens none (`FrameEngine::OPENS_WINDOWS`), whose host isn't asked.
///
/// # Panics
///
/// If the host opened it here and the engine makes no local root's realm:
/// one that opens windows does.
pub fn open_window<H: ScriptHost>(
    host: &mut H,
    opener: &NodeRoot,
    asked: &crate::WindowOpen<'_>,
) -> crate::OpenedWindow {
    if !<H::Engine as crate::FrameEngine>::OPENS_WINDOWS {
        return crate::OpenedWindow::Blocked;
    }
    let made = host.with_frames(|frames, dom| {
        let opener_id = dom.read(|cx| cx.node_id(opener.get(cx.gc)));
        let frame = frames.of_document(dom, opener_id)?.id;
        let local_root = frames.local_root_of(dom, frame)?;
        let token = frames.token(dom, frame)?;
        let client = frames.local_root_data_mut(local_root)?.client.as_mut()?;
        let made = client.create_new_window(&crate::NewWindowAsked {
            opener: token,
            url: asked.url,
            name: asked.name,
            user_gesture: asked.user_gesture,
            noopener: asked.noopener,
            noreferrer: asked.noreferrer,
            referrer_policy: asked.referrer_policy,
            post_data: asked.post_data,
            form_submission: asked.form_submission,
        });
        Some((frame, made))
    });
    let (opener_frame, page) = match made {
        None | Some((_, crate::NewWindow::Blocked)) => return crate::OpenedWindow::Blocked,
        Some((_, crate::NewWindow::Ignored)) => return crate::OpenedWindow::Ignored,
        Some((frame, crate::NewWindow::Opened(page))) => (frame, page),
    };
    let crate::OpenedPage {
        local_token,
        devtools_token,
        hosts,
        initial_loader,
        focused,
        hidden,
    } = *page;
    let root = host.with_frames(|frames, dom| {
        // Of its opener's browsing context group (Blink's
        // `Page::RelatedPages`).
        let opener_page = frames.page_of(dom, opener_frame);
        let page_id = dom.mutate(|cx| {
            let related = opener_page.and_then(|page| cx.page(page.0));
            crate::PageId(cx.page_id(cx.create_page(related, focused, hidden)))
        });
        let root = dom.mutate(|cx| frame_tree::new_root_frame(cx, page_id));
        dom.read(|cx| frame_tree::set_tokens(cx, root, local_token.0, devtools_token));
        root
    });
    let root_realms = host
        .new_root_realms()
        .expect("an engine that opens windows makes a local root's realm");
    host.with_frames(|frames, _| {
        frames.create_local_root(root, root_realms);
        if let Some(data) = frames.local_root_data_mut(root) {
            data.client = hosts.frame_client;
            data.load_sink = hosts.load_sink;
            data.input_monitor = hosts.input_monitor;
        }
    });
    // Its initial `about:blank`'s realm inherits its opener's capabilities.
    let (cross_origin_isolated, is_secure_context) = host.with_frames(|_, dom| {
        dom.read(|cx| {
            let doc = opener.get(cx.gc);
            (
                crate::document_cross_origin_isolated(cx, doc),
                crate::document_is_secure_context(cx, doc),
            )
        })
    });
    // Sandboxed as its opener's document is, if that lets its windows be
    // (the browser works out the same).
    let (sandbox, opener_has_domain) = host.with_frames(|_, dom| {
        dom.read(|cx| {
            let opener = opener.get(cx.gc);
            let sandbox = crate::document_sandbox(cx, opener);
            let sandbox = if sandbox
                .contains(crate::SandboxFlags::PROPAGATES_TO_AUXILIARY_BROWSING_CONTEXTS)
            {
                sandbox
            } else {
                crate::SandboxFlags::NONE
            };
            (sandbox, cx.has_document_domain(opener))
        })
    });
    let opaque = sandbox.contains(crate::SandboxFlags::ORIGIN);
    // Its opener's document's origin; a new opaque one sandboxed so.
    let (realm, document) = host.create_window_realm(
        cross_origin_isolated,
        is_secure_context,
        None,
        RealmOrigin::inherited(opaque, opener_has_domain, opener_frame),
    );
    host.realm_made(&realm, root, true, devtools_token, &document);
    host.with_frames(|frames, dom| {
        dom.mutate(|cx| {
            let doc = document.get(cx.gc);
            if let Some(shown) = cx.frame(root.0) {
                cx.set_frame_document(shown, doc);
            }
            let window = cx.window_of(doc).expect("a realm's window");
            cx.set_initial_about_blank(doc);
            let opener_doc = opener.get(cx.gc);
            crate::frame::commit_document(cx, doc, Some("about:blank"), sandbox, Some(opener_doc));
            cx.set_document_origin_agent_cluster(doc, cx.document_origin_agent_cluster(opener_doc));
            let opener_window = cx.window_of(opener_doc).map(Into::into);
            cx.set_window_opener(window, opener_window);
            if crate::frame::document_sandbox(cx, opener_doc)
                .contains(crate::SandboxFlags::NAVIGATION)
            {
                cx.set_window_permitted_sandboxed_navigator(window, opener_window);
            }
            cx.set_window_name(window, asked.name.to_owned());
            cx.set_window_opened_by_script(window, true);
            if let Some(loader) = initial_loader {
                cx.set_document_loader(
                    doc,
                    dom::DocumentLoader {
                        loader,
                        navigation: None,
                    },
                );
            }
        });
        frames.set(LocalFrame::new(root, realm, document.clone(), true));
    });
    crate::OpenedWindow::Opened(document)
}

/// Swaps a `RemoteFrame` proxy `remote_token` attached to an `<iframe>` in
/// place back into a fresh local child frame with browser-assigned
/// `new_local` and `devtools_token` (without reporting `DidCreateChildFrame`
/// back to the browser), sandboxed by `sandbox` and its parent's
/// document's, its window the one the proxy was to script. A proxy whose
/// iframe is out of its document only goes.
pub fn swap_remote_to_local<H: FrameHost>(
    host: &mut H,
    remote_token: RemoteFrameToken,
    new_local: LocalFrameToken,
    devtools_token: crate::DevToolsFrameToken,
    sandbox: crate::SandboxFlags,
) -> Option<FrameId> {
    let (owner, local_root, parent, window, replicated_name) =
        host.with_frames(|frames, dom| {
            let existing = frames.remote(dom, remote_token)?;
            let owner =
                dom.read(|cx| frame_tree::owner(cx, existing).map(|owner| cx.root(owner)))?;
            // Held past its frame's going: its global proxy is the new
            // realm's.
            let window = frames.remote_window(dom, remote_token)?;
            let (connected, owner_document) = dom.read(|cx| {
                let owner = owner.get(cx.gc);
                (cx.is_connected(owner), cx.node_id(cx.document_of(owner)))
            });
            if !connected {
                let _ = frames.detach_remote(dom, remote_token);
                return None;
            }
            let parent = frames.of_document(dom, owner_document)?.id;
            let local_root = frames.local_root_of(dom, parent)?;
            frames.local_root_data(local_root)?;
            let replicated_name = dom.read(|cx| cx.remote_window_name(window.get(cx.gc)));
            frames.detach_remote(dom, remote_token)?;
            Some((owner, local_root, parent, window, replicated_name))
        })?;
    // Its initial `about:blank`'s realm inherits its parent's capabilities.
    let (cross_origin_isolated, is_secure_context) = host.with_frames(|_, dom| {
        dom.read(|cx| {
            let doc = cx.document_of(owner.get(cx.gc));
            (
                crate::document_cross_origin_isolated(cx, doc),
                crate::document_is_secure_context(cx, doc),
            )
        })
    });
    let (sandbox, parent_has_domain, parent_document) = host.with_frames(|_, dom| {
        dom.read(|cx| {
            let parent = cx.document_of(owner.get(cx.gc));
            (
                sandbox | crate::document_sandbox(cx, parent),
                cx.has_document_domain(parent),
                cx.root(parent),
            )
        })
    });
    let opaque = sandbox.contains(crate::SandboxFlags::ORIGIN);
    let (realm, document) = host.create_window_realm(
        cross_origin_isolated,
        is_secure_context,
        Some(&WindowRoot::Remote(window.clone())),
        RealmOrigin::inherited(opaque, parent_has_domain, parent),
    );
    let id = host.with_frames(|_, dom| {
        dom.mutate(|cx| FrameId(cx.frame_id(cx.create_child_frame(owner.get(cx.gc)))))
    });
    host.realm_made(&realm, local_root, false, devtools_token, &parent_document);
    host.with_frames(|frames, dom| {
        dom.mutate(|cx| {
            let doc = document.get(cx.gc);
            let parent_doc = cx.document_of(owner.get(cx.gc));
            cx.set_initial_about_blank(doc);
            // Its parent's origin; one sandboxed into an origin of its
            // own has no other's.
            crate::frame::commit_document(cx, doc, Some("about:blank"), sandbox, Some(parent_doc));
            cx.set_document_origin_agent_cluster(doc, cx.document_origin_agent_cluster(parent_doc));
            let parent_policy = cx.document_permissions_policy(parent_doc);
            let child_origin = cx
                .document_origin(doc)
                .unwrap_or_else(url::Origin::new_opaque);
            let child_policy = site::PermissionsPolicy::create_from_parent(
                Some(&parent_policy),
                &[],
                Vec::new(),
                child_origin,
            );
            cx.set_document_permissions_policy(doc, child_policy);
            cx.set_document_content_security_policies(
                doc,
                cx.document_content_security_policies(parent_doc),
            );
            cx.set_document_prohibits_mixed_security_contexts(
                doc,
                cx.document_prohibits_mixed_security_contexts(parent_doc),
            );
            cx.set_document_insecure_requests_policy(
                doc,
                cx.document_insecure_requests_policy(parent_doc),
            );
            crate::fill_initial_about_blank(cx, doc);
            if let Some(shown) = cx.frame(id.0) {
                cx.set_frame_document(shown, doc);
                cx.set_frame_name(shown, replicated_name);
            }
        });
        dom.read(|cx| frame_tree::set_tokens(cx, id, new_local.0, devtools_token));
        frames.set(LocalFrame::new(id, realm, document.clone(), true));
        if let Some(data) = frames.local_root_data_mut(local_root) {
            data.changed = true;
            if let Some(client) = data.client.as_mut() {
                client.frame_token_swapped(
                    crate::FrameToken::Remote(remote_token),
                    crate::FrameToken::Local(new_local),
                );
            }
        }
    });
    child_view_created(host, local_root, id, &owner, &document);
    Some(id)
}

/// `frame` shows a new document from now, at `url`, loading, for the
/// parser to fill: a new realm's, whose global is its window (HTML's
/// "create and initialize a `Document` object" and its making that
/// document active; Blink's `DocumentLoader::CommitNavigation`, as far as
/// `InitializeWindow` and `InstallNewDocument`). The window's time origin
/// is `time_origin`, and its realm has the cross-origin isolated
/// capability or not. The document `frame` showed before goes: the frames
/// in it with it, its workers terminated, its realm left
/// (`FrameHost::realm_left`), the new realm's global proxy the one it had.
/// A local root's first takes its frame's place in the tree
/// (`Frames::local_root_committed`); a child frame's is told to its local
/// root's client. None for a frame that went, or a proxy's.
///
/// The document is sandboxed by `sandbox`, and its origin decided here
/// (`commit_document`): `origin_source`'s if its host named one (HTML's:
/// an `about:blank` its initiator navigated it to), else for an `about:`
/// or `javascript:` document of a child frame its iframe's document's,
/// else its URL's; a new opaque one sandboxed so. Its realm is of that
/// origin to the engine's own checks.
///
/// An initial `about:blank`'s window kept for a document of its origin
/// is the engine's to do before this, if its windows can be.
#[expect(
    clippy::too_many_arguments,
    reason = "what the browser's commit says of a new document, flat as it comes"
)]
pub fn install_new_document<H: FrameHost>(
    host: &mut H,
    frame: FrameId,
    url: &str,
    time_origin: std::time::Instant,
    cross_origin_isolated: bool,
    is_secure_context: bool,
    sandbox: crate::SandboxFlags,
    origin_source: Option<&NodeRoot>,
) -> Option<NodeRoot> {
    let (is_root, local_root, devtools_token, before, source, origin) =
        host.with_frames(|frames, dom| {
            let is_root = frames.local_root_data(frame).is_some();
            // What it shows now, if it shows one: it navigates.
            let before = frames.get(frame).map(|shown| shown.document.clone());
            // A child frame that went, or a proxy's, has none.
            let local_root = if is_root {
                frame
            } else {
                frames.local_root_of(dom, frame)?
            };
            frames.local_root_data(local_root)?;
            let devtools_token = frames.devtools_token(dom, frame)?;
            // The document it has its origin from, if not its URL: the
            // one its host named, or a child frame's iframe's.
            let source = origin_source.cloned().or_else(|| {
                if is_root || !inherits_owners_origin(url) {
                    return None;
                }
                dom.read(|cx| {
                    frame_tree::owner(cx, frame).map(|owner| cx.root(cx.document_of(owner)))
                })
            });
            let origin = RealmOrigin::of_new(frames, dom, url, sandbox, source.as_ref());
            Some((is_root, local_root, devtools_token, before, source, origin))
        })?;
    // A child frame that navigates: the frames of its document before go
    // with it.
    if !is_root && before.is_some() {
        discard_descendants(host, frame);
    }
    if let Some(before) = &before {
        forget_promises_of_windows(host, std::slice::from_ref(before));
        host.realm_left(frame, is_root);
    }
    // A local root's first document, where its frame was a proxy
    // (`configure_local_root`'s `replaces`): the proxy goes, and its
    // window proxy is the new realm's, as a child frame's is when its
    // document comes back to its parent's process.
    let replaced = if is_root && before.is_none() {
        host.with_frames(|frames, dom| frames.take_replaced(dom, frame))
    } else {
        None
    };
    let proxy_of = before
        .clone()
        .map(WindowRoot::Local)
        .or_else(|| replaced.clone().map(WindowRoot::Remote));
    let (realm, document) = host.create_window_realm(
        cross_origin_isolated,
        is_secure_context,
        proxy_of.as_ref(),
        origin,
    );
    let (document_id, direct, detached) = host.with_frames(|_, dom| {
        // The frames in the document before go as the DOM's frame shows
        // the new one: by what the browser knows them by, read before.
        let direct = dom.read(|cx| frame_tree::children_tokens(cx, frame));
        dom.mutate(|cx| {
            let new = document.get(cx.gc);
            let source = source.as_ref().map(|source| source.get(cx.gc));
            crate::frame::commit_document(cx, new, Some(url), sandbox, source);
            if let Some(window) = cx.window_of(new) {
                cx.set_window_time_origin(window, time_origin);
            }
            // The parser's: loading until it is parsed.
            cx.set_ready_state(new, dom::DocumentReadyState::Loading);
            let detached: Vec<FrameId> = cx
                .frame(frame.0)
                .map(|shown| cx.set_frame_document(shown, new))
                .unwrap_or_default()
                .into_iter()
                .map(FrameId)
                .collect();
            (cx.node_id(new), direct, detached)
        })
    });
    if !is_root {
        host.with_frames(|frames, dom| frames.tell_document_created(dom, frame, document_id));
    }
    host.realm_made(&realm, local_root, is_root, devtools_token, &document);
    // The workers of the document before go with it; those of the frames
    // that were in it go with their frames.
    if let Some(before) = &before {
        host.terminate_workers(std::slice::from_ref(before));
    }
    if is_root {
        // As an iframe's taken out: their records, and the browser told.
        frames_gone(host, local_root, &direct, &detached);
    }
    host.with_frames(|frames, dom| {
        if is_root && let Some(data) = frames.local_root_data_mut(local_root) {
            data.event_handler = crate::EventHandler::default();
        }
        // A new record: no loader; the navigation on its way stays.
        frames.set(LocalFrame::new(frame, realm, document.clone(), false));
        // A local root's frame is where the browser said in the tree,
        // its window its browsing context's as the browser told of it.
        if is_root {
            frames.local_root_committed(
                dom,
                local_root,
                &document,
                before.is_none(),
                replaced.as_ref(),
            );
        }
    });
    Some(document)
}

/// A window of this engine, rooted: one of a frame here, or a proxy's.
pub enum WindowRoot {
    Local(NodeRoot),
    Remote(Persistent<dom::RemoteWindow>),
}

impl WindowRoot {
    pub fn get<'gc>(&self, cx: &dom::Cx<'_, 'gc>) -> Option<dom::DomWindow<'gc>> {
        match self {
            Self::Local(document) => cx.window_of(document.get(cx.gc)).map(Into::into),
            Self::Remote(window) => Some(window.get(cx.gc).into()),
        }
    }
}

impl<E: FrameEngine> Frames<E> {
    /// `owner`'s iframe's `sandbox` flags and container permissions policy are
    /// now `sandbox` and `container_policy`: the host told of its local or
    /// remote frame, if it has one.
    pub fn frame_policy_changed(
        &mut self,
        dom: &Dom,
        owner: &NodeRoot,
        sandbox: crate::SandboxFlags,
        container_policy: protocol::permissions_policy::WireContainerPolicy,
    ) {
        let (owner_id, document) = dom.read(|cx| {
            let owner = owner.get(cx.gc);
            (
                cx.node_id(owner),
                cx.content_document(owner)
                    .map(|document| cx.node_id(document)),
            )
        });
        if let Some((id, local_root)) = document
            .and_then(|document| self.of_document(dom, document))
            .and_then(|frame| Some((frame.id, self.local_root_of(dom, frame.id)?)))
        {
            let Some(token) = self.token(dom, id) else {
                return;
            };
            if let Some(client) = self
                .local_root_data_mut(local_root)
                .and_then(|data| data.client.as_mut())
            {
                client.frame_policy_changed(FrameToken::Local(token), sandbox, container_policy);
            }
            return;
        }
        if let Some((remote_token, local_root)) = self.remote_child_of_owner(dom, owner_id)
            && let Some(client) = self
                .local_root_data_mut(local_root)
                .and_then(|data| data.client.as_mut())
        {
            client.frame_policy_changed(
                FrameToken::Remote(remote_token),
                sandbox,
                container_policy,
            );
        }
    }

    /// Notifies the browser that `document`'s frame applied a `<meta
    /// name="referrer">` policy (Chromium's
    /// `PolicyContainerHost::SetReferrerPolicy`).
    pub fn referrer_policy_changed(
        &mut self,
        dom: &Dom,
        document: &NodeRoot,
        policy: protocol::network::ReferrerPolicy,
    ) {
        let id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
        let Some((token, local_root)) = self.of_document(dom, id).and_then(|frame| {
            Some((
                self.token(dom, frame.id)?,
                self.local_root_of(dom, frame.id)?,
            ))
        }) else {
            return;
        };
        if let Some(client) = self
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
        {
            client.did_update_referrer_policy(token, policy);
        }
    }

    /// Notifies the browser of the Content Security Policies `added`'s
    /// document's `<meta>` gave it (Chromium's
    /// `PolicyContainerHost::AddContentSecurityPolicies`). A document no
    /// frame shows has no policy container there.
    pub fn content_security_policies_added(
        &mut self,
        dom: &Dom,
        added: &dom::AddedContentSecurityPolicies,
    ) {
        let Some((token, local_root)) = self.of_document(dom, added.document).and_then(|frame| {
            Some((
                self.token(dom, frame.id)?,
                self.local_root_of(dom, frame.id)?,
            ))
        }) else {
            return;
        };
        if let Some(client) = self
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
        {
            client.did_add_content_security_policies(token, &added.texts, added.and_deny_all);
        }
    }

    /// The frame showing `document` navigated, or is to (`FrameNavigation`),
    /// as the frame showing `initiator` asked: the host told, its local root's
    /// client at once (`FrameClient::navigate`), then booked on the frame.
    pub fn navigate(
        &mut self,
        dom: &mut Dom,
        document: &NodeRoot,
        initiator: &NodeRoot,
        navigation: dom::FrameNavigation,
    ) {
        self.navigate_with_referrer(
            dom,
            document,
            initiator,
            navigation,
            dom::ReferrerPolicy::Default,
            false,
            None,
        );
    }

    /// [`Self::navigate`] carrying an explicit element-level referrer policy
    /// and `noreferrer` flag (for hyperlink activation). Whether its host
    /// took it, to another document: booked on the frame.
    #[expect(
        clippy::too_many_arguments,
        reason = "navigation request fields forwarded from DOM to FrameClient"
    )]
    pub fn navigate_with_referrer(
        &mut self,
        dom: &mut Dom,
        document: &NodeRoot,
        initiator: &NodeRoot,
        navigation: dom::FrameNavigation,
        referrer_policy: dom::ReferrerPolicy,
        noreferrer: bool,
        scroll_offset: Option<gfx::PointF>,
    ) -> bool {
        let (id, by, has_user_activation, manual_scroll_restoration) = dom.read(|cx| {
            let doc = document.get(cx.gc);
            let initiator = initiator.get(cx.gc);
            (
                cx.node_id(doc),
                cx.node_id(initiator),
                cx.window_of(initiator)
                    .is_some_and(|window| cx.has_transient_activation(window)),
                cx.window_of(doc)
                    .is_some_and(|window| cx.window_manual_scroll_restoration(window)),
            )
        });
        let Some((frame, local_root)) = self
            .of_document(dom, id)
            .and_then(|f| Some((f.id, self.local_root_of(dom, f.id)?)))
        else {
            return false;
        };
        let is_top = self.is_main_frame(dom, frame);
        let initiator_document = initiator.clone();
        let initiator = match self.of_document(dom, by) {
            Some(initiator) => initiator.id,
            None if matches!(
                navigation,
                dom::FrameNavigation::To { .. } | dom::FrameNavigation::Post { .. }
            ) =>
            {
                return false;
            }
            None => frame,
        };
        let effective_request_policy = if noreferrer {
            dom::ReferrerPolicy::NoReferrer
        } else {
            referrer_policy
        };
        let asked = crate::NavigationAsked {
            frame: self.token(dom, frame),
            initiator: self.token(dom, initiator),
            top: is_top,
            document,
            navigation: &navigation,
            has_user_activation,
            referrer_policy: effective_request_policy,
            noreferrer,
            manual_scroll_restoration,
            scroll_offset,
        };
        let begin_id = self
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
            .and_then(|client| client.navigate(&asked, dom));
        if let Some(begin_id) = begin_id {
            let url = match &navigation {
                dom::FrameNavigation::To { url, .. } | dom::FrameNavigation::Post { url, .. } => {
                    Some(url.as_str())
                }
                _ => None,
            };
            let child = !is_top;
            let request = dom.mutate(|cx| {
                let document = document.get(cx.gc);
                if child {
                    cx.set_frame_navigating(document, true);
                }
                let owner = cx.frame_owner(document).filter(|_| child);
                let owner_policy = owner
                    .map(|owner| crate::image::element_referrer_policy(cx, owner))
                    .unwrap_or_default();
                crate::NavigationRequest::new(
                    cx,
                    begin_id,
                    owner,
                    initiator_document.get(cx.gc),
                    url,
                    effective_request_policy.or_fallback(owner_policy),
                )
            });
            if let Some(found) = self.get_mut(frame) {
                found.navigation = Some(Pending::Sent(request));
            }
            return true;
        }
        false
    }

    /// A remote frame of an `<iframe>` in `parent`'s document went with
    /// its iframe, and the proxies below it (`gone`, what the DOM took out
    /// of its tree, the iframe's first): their records go, and the
    /// browser hears of the iframe's, `token`, through `parent`'s local
    /// root's client (`FrameClient::frame_detached(FrameToken::Remote(..))`).
    pub fn discard_remote_child(
        &mut self,
        dom: &Dom,
        parent: FrameId,
        gone: &[FrameId],
        token: Option<FrameToken>,
    ) {
        let mut any = false;
        for &frame in gone {
            any |= self.remove_remote_id(frame).is_some();
        }
        if !any {
            return;
        }
        if let Some(local_root) = self.local_root_of(dom, parent)
            && let Some(data) = self.local_root_data_mut(local_root)
        {
            data.changed = true;
            if let (Some(client), Some(token)) = (data.client.as_mut(), token) {
                client.frame_detached(token);
            }
        }
    }

    /// The window of the frame the browser names `token` here, if it has one.
    /// The window of the proxy local root `root` takes the place of, as
    /// its first document commits (`configure_local_root`'s `replaces`,
    /// which is forgotten): the proxy stays in the tree, and its record
    /// with it, till `local_root_committed` puts the root's frame there.
    pub fn take_replaced(
        &mut self,
        dom: &Dom,
        root: FrameId,
    ) -> Option<Persistent<dom::RemoteWindow>> {
        let replaced = self.local_root_data_mut(root)?.replaces.take()?;
        self.remote_window(dom, replaced)
    }

    /// Local root `root` shows `document` from now: where its frame is in
    /// the tree, and what of its browsing context the browser told of
    /// (Blink's `Frame::Swap` of a provisional frame for its `RemoteFrame`
    /// and `WebLocalFrameImpl::InitializeCoreFrame`). With its `first`
    /// document its window has the name the browser replicated and the
    /// opener it told of (a popup's document came to this process), and what `replaced` (`take_replaced`) opened
    /// has that window as its opener. Its frame takes `replaced`'s place,
    /// the proxies below that one gone with it; with none, it is the
    /// child of its remote parent, the last, if it has one and isn't yet.
    pub fn local_root_committed(
        &mut self,
        dom: &mut Dom,
        root: FrameId,
        document: &NodeRoot,
        first: bool,
        replaced: Option<&Persistent<dom::RemoteWindow>>,
    ) {
        if first {
            let name = self
                .local_root_data(root)
                .map(|data| data.replication.name.as_str().to_owned());
            let opener = self
                .local_root_data_mut(root)
                .and_then(|data| data.opener.take())
                .and_then(|opener| self.window_of_token(dom, opener));
            let permitted_sandboxed_navigator = self
                .local_root_data_mut(root)
                .and_then(|data| data.permitted_sandboxed_navigator.take())
                .and_then(|navigator| self.window_of_token(dom, navigator));
            dom.mutate(|cx| {
                let Some(window) = cx.window_of(document.get(cx.gc)) else {
                    return;
                };
                if let Some(name) = name {
                    cx.set_window_name(window, name);
                }
                if let Some(opener) = &opener {
                    cx.set_window_opener(window, opener.get(cx));
                }
                if let Some(navigator) = &permitted_sandboxed_navigator {
                    cx.set_window_permitted_sandboxed_navigator(window, navigator.get(cx));
                }
            });
            if let Some(replaced) = replaced {
                self.retarget_openers(
                    dom,
                    &WindowRoot::Remote(replaced.clone()),
                    &WindowRoot::Local(document.clone()),
                );
            }
        }
        let parent = self
            .local_root_data(root)
            .and_then(|data| data.remote_parent)
            .and_then(|parent| self.remote_window(dom, parent));
        let below = dom.mutate(|cx| {
            let Some(frame) = cx.frame(root.0) else {
                return Vec::new();
            };
            if let Some(replaced) = replaced {
                // The proxies of the frames in the document that was go
                // with it.
                return cx.replace_remote_frame(replaced.get(cx.gc), frame);
            }
            if let Some(parent) = &parent
                && cx.frame_parent(frame).is_none()
            {
                let parent = parent.get(cx.gc);
                let last = cx.remote_window_children(parent).last().copied();
                cx.set_frame_remote_parent(frame, parent, last);
            }
            Vec::new()
        });
        self.remotes_gone(&below);
    }

    pub fn window_of_token(&self, dom: &Dom, token: FrameToken) -> Option<WindowRoot> {
        match token {
            FrameToken::Local(local) => self
                .of_token(dom, local)
                .and_then(|id| self.get(id))
                .map(|frame| WindowRoot::Local(frame.document.clone())),
            FrameToken::Remote(remote) => self.remote_window(dom, remote).map(WindowRoot::Remote),
        }
    }

    /// What `before`'s browsing context opened has `after`'s as its
    /// opener instead: its document went to another process, or came
    /// from one, and its frame is another (`Cx::retarget_frame_openers`).
    pub fn retarget_openers(&self, dom: &mut Dom, before: &WindowRoot, after: &WindowRoot) {
        dom.mutate(|cx| {
            let frame = |window: &WindowRoot| cx.frame_of_window(window.get(cx)?);
            if let (Some(before), Some(after)) = (frame(before), frame(after)) {
                cx.retarget_frame_openers(before, after);
            }
        });
    }

    /// `Frame::SetOpener`, as the browser tells: `frame`'s opener is `opener`
    /// (`ScriptEngine::set_frame_opener`).
    pub fn set_frame_opener(
        &mut self,
        dom: &mut Dom,
        frame: FrameToken,
        opener: Option<FrameToken>,
    ) {
        // A local root with no document yet: its first one's window takes it.
        if let FrameToken::Local(local) = frame
            && let Some(id) = self.of_token(dom, local)
            && self.get(id).is_none_or(|frame| frame.initial)
            && let Some(data) = self.local_root_data_mut(id)
        {
            data.opener = opener;
        }
        let target = self.window_of_token(dom, frame);
        let opener = opener.and_then(|opener| self.window_of_token(dom, opener));
        dom.mutate(|cx| {
            let opener = opener.as_ref().and_then(|opener| opener.get(cx));
            match target.as_ref().and_then(|target| target.get(cx)) {
                Some(dom::DomWindow::Local(window)) => cx.set_window_opener(window, opener),
                Some(dom::DomWindow::Remote(window)) => cx.set_remote_window_opener(window, opener),
                None => {}
            }
        });
    }

    /// Sets `frame`'s one permitted sandboxed navigator, as replicated by the
    /// browser (`ScriptEngine::set_frame_permitted_sandboxed_navigator`).
    pub fn set_frame_permitted_sandboxed_navigator(
        &mut self,
        dom: &mut Dom,
        frame: FrameToken,
        navigator: Option<FrameToken>,
    ) {
        if let FrameToken::Local(local) = frame
            && let Some(id) = self.of_token(dom, local)
            && self.get(id).is_none_or(|frame| frame.initial)
            && let Some(data) = self.local_root_data_mut(id)
        {
            data.permitted_sandboxed_navigator = navigator;
        }
        let target = self.window_of_token(dom, frame);
        let navigator = navigator.and_then(|navigator| self.window_of_token(dom, navigator));
        dom.mutate(|cx| {
            let navigator = navigator.as_ref().and_then(|navigator| navigator.get(cx));
            match target.as_ref().and_then(|target| target.get(cx)) {
                Some(dom::DomWindow::Local(window)) => {
                    cx.set_window_permitted_sandboxed_navigator(window, navigator);
                }
                Some(dom::DomWindow::Remote(window)) => {
                    cx.set_remote_window_permitted_sandboxed_navigator(window, navigator);
                }
                None => {}
            }
        });
    }

    /// Deletes `remote_token` (browser-driven `DeleteRemoteFrame`), clearing any
    /// owner element's remote flag without sending `DidDetachFrame`.
    pub fn delete_remote_frame(&mut self, dom: &mut Dom, remote_token: RemoteFrameToken) -> bool {
        // The local root that embeds it, before it is out of the tree.
        let local_root = self
            .remote(dom, remote_token)
            .and_then(|remote| dom.read(|cx| crate::frame_tree::embedding_local_root(cx, remote)));
        if self.detach_remote(dom, remote_token).is_none() {
            return false;
        }
        if let Some(local_root) = local_root
            && let Some(data) = self.local_root_data_mut(local_root)
        {
            data.changed = true;
        }
        true
    }

    /// Reports that the local frame showing `document` took focus in its local
    /// root (`FrameClient::did_focus_frame`, Blink's
    /// `LocalFrameHost::DidFocusFrame`).
    pub fn did_focus_frame(&mut self, dom: &Dom, document: &NodeRoot) {
        let doc_id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
        let Some((local_root, token)) = self.of_document(dom, doc_id).and_then(|frame| {
            Some((
                self.local_root_of(dom, frame.id)?,
                self.token(dom, frame.id)?,
            ))
        }) else {
            return;
        };
        if let Some(client) = self
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
        {
            client.did_focus_frame(token);
        }
    }

    /// Reports that user input activated the frame showing `document`
    /// (`FrameClient::did_notify_user_activation`), to its local root's client.
    pub fn notify_user_activation(&mut self, dom: &Dom, document: &NodeRoot) {
        let doc_id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
        let Some((local_root, token)) = self.of_document(dom, doc_id).and_then(|frame| {
            Some((
                self.local_root_of(dom, frame.id)?,
                self.token(dom, frame.id)?,
            ))
        }) else {
            return;
        };
        if let Some(client) = self
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
        {
            client.did_notify_user_activation(token);
        }
    }

    /// Reports that the parent focused remote child `<iframe>` `owner`
    /// (`FrameClient::focus_remote_frame`).
    pub fn focus_remote_frame(&mut self, dom: &Dom, owner: &NodeRoot) {
        let owner_id = dom.read(|cx| cx.node_id(owner.get(cx.gc)));
        let Some((token, local_root)) = self.remote_child_of_owner(dom, owner_id) else {
            return;
        };
        if let Some(client) = self
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
        {
            client.focus_remote_frame(token);
        }
    }

    /// User interaction created or extended a selection in `document`:
    /// notifies the browser (`FrameClient::selection_focus_claimed`) to clear
    /// selections in other local roots of the same tab.
    pub fn selection_focus_claimed(&mut self, dom: &Dom, document: &NodeRoot) {
        let doc_id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
        let Some(local_root) = self
            .of_document(dom, doc_id)
            .and_then(|frame| self.local_root_of(dom, frame.id))
        else {
            return;
        };
        if let Some(client) = self
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
        {
            client.selection_focus_claimed();
        }
    }
}
