//! What happens to an engine's frames, the same for each engine (Blink's
//! `LocalFrame`, `RemoteFrame`, `FrameLoader` and `HTMLFrameOwnerElement`,
//! less what is V8's): the DOM's frame tree and the engine's records of it
//! changed together, the frames' host told. What needs nothing of the
//! engine is `Frames`'s; what does is asked of the `ScriptHost`.

use dom::{Dom, NodeRoot};
use elise::Persistent;

use crate::{
    ChildNavigation, FrameEngine, FrameId, FrameReplicationState, FrameToken, Frames, LocalFrame,
    LocalFrameToken, Pending, RemoteFrame, RemoteFrameInit, RemoteFrameToken, ScriptHost,
    frame_tree,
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
    host.with_frames(|frames, dom| {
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
            let here = dom.read(|cx| {
                crate::child_navigation_here(cx, frame_document.get(cx.gc), &navigation)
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
            };
            let begin_id = frames
                .local_root_data_mut(local_root)
                .and_then(|data| data.client.as_mut())
                .and_then(|client| client.navigate_child(&asked, dom));
            if let Some(begin_id) = begin_id {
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
                        crate::NavigationRequest::new(
                            cx,
                            begin_id,
                            Some(owner.get(cx.gc)),
                            parent_document.get(cx.gc),
                            Some(url),
                        )
                    })
                });
                if let Some(found) = frames.get_mut(id) {
                    found.navigation = request.map(Pending::Sent);
                }
                return None;
            }
            return match here? {
                crate::NavigationHere::Fragment(url) => Some(url),
                crate::NavigationHere::JavaScript(url) => {
                    dom.mutate(|cx| cx.set_frame_navigating(frame_document.get(cx.gc), true));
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
        };
        if let Some(client) = frames
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
        {
            let _ = client.navigate_child(&asked, dom);
        }
        None
    })
}

/// Child frame `document`'s, its iframe removed, unloads, then those in it
/// (Blink's `LocalFrame::DetachImpl` unloads, then detaches its
/// children): each in its realm, in the order they were made; an initial
/// `about:blank` fires nothing.
pub fn unload_child<H: ScriptHost>(host: &mut H, document: &NodeRoot) {
    let frame = host.with_frames(|frames, dom| {
        let id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
        frames.of_document(dom, id).map(|frame| frame.id)
    });
    if let Some(frame) = frame {
        unload_frame(host, frame);
    }
}

/// `frame`'s document unloads, then those of the frames in it: no frame
/// is made in it and none navigates meanwhile (`Cx::unloading`).
fn unload_frame<H: ScriptHost>(host: &mut H, frame: FrameId) {
    let found = host.with_frames(|frames, dom| {
        frames.get(frame).map(|found| {
            let discarded = dom.read(|cx| cx.is_discarded(found.document.get(cx.gc)));
            (found.document.clone(), found.initial || discarded)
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

/// The frames of `gone` (what the DOM took out of its tree, `detach_frame`'s
/// list) below local root `local_root`, out of the engine's records too:
/// their workers terminated, the openers that were their windows cleared,
/// their loads' host told, and their realms gone. `local_root`'s client
/// hears of those of `direct` (`Frames::take_gone`). The records, for
/// what the caller hands on of them.
pub fn frames_gone<H: ScriptHost>(
    host: &mut H,
    local_root: FrameId,
    direct: &[(FrameId, FrameToken)],
    gone: &[FrameId],
) -> Vec<LocalFrame<H::Engine>> {
    let removed = host.with_frames(|frames, _| frames.take_gone(local_root, direct, gone));
    let documents: Vec<NodeRoot> = removed.iter().map(|frame| frame.document.clone()).collect();
    host.terminate_workers(&documents);
    host.with_frames(|frames, dom| {
        frames.clear_openers_to(dom, &documents);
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
/// their records out, their workers terminated, their documents discarded
/// and the root's frame out of the DOM's tree, the openers that were
/// their windows cleared, their loads' host told, and what the engine
/// kept for the root gone. No `unload` fires: the browser asked for that
/// before, if it was to. The frames' records, for what the caller hands
/// on of them; none if `root` is no local root.
pub fn destroy_local_root<H: ScriptHost>(
    host: &mut H,
    root: FrameId,
) -> Option<Vec<LocalFrame<H::Engine>>> {
    let (data, removed) = host.with_frames(|frames, dom| frames.remove_local_root(dom, root))?;
    let documents: Vec<NodeRoot> = removed.iter().map(|frame| frame.document.clone()).collect();
    host.terminate_workers(&documents);
    host.with_frames(|frames, dom| {
        dom.mutate(|cx| {
            // Every frame below goes with it, its document discarded;
            // the root's leaves its remote parent's children.
            if let Some(frame) = cx.frame(root.0) {
                cx.detach_frame(frame);
            }
        });
        frames.clear_openers_to(dom, &documents);
    });
    if let Some(sink) = &data.load_sink {
        for frame in &removed {
            sink.frame_gone(frame.id);
        }
    }
    host.local_root_gone(root, &data, &removed);
    Some(removed)
}

/// `destroy_local_root` for a main frame whose document goes to another
/// process while windows here still reach it (Blink's `Frame::Swap` of a
/// local main frame for a `RemoteFrame`, as `Unload` asks with a proxy's
/// token): the proxy `init` describes is its page's main frame from now,
/// its window the one script held (the global proxy of the realm that
/// went, handed on after its frame is detached, as Blink's
/// `Frame::SwapImpl`), and the windows whose `opener` it was have that one
/// as theirs. Whether it was swapped: a root with no document isn't.
pub fn swap_local_root_to_remote<H: ScriptHost>(
    host: &mut H,
    root: FrameId,
    init: RemoteFrameInit,
) -> bool {
    let Some(before) = host.with_frames(|frames, _| frames.document(root)) else {
        return false;
    };
    host.window_leaving(root);
    let made = host.with_frames(|frames, dom| {
        let (window, id) = dom.mutate(|cx| {
            let window = cx.create_remote_window(
                init.token.0,
                init.replication.name.clone(),
                dom::RemoteWindowParent::Top(cx.page(init.page.0)),
            );
            cx.set_remote_window_origin(window, replicated_origin(&init.replication));
            let id = frame_tree::of_remote_window(cx, window);
            if let Some(id) = id {
                frame_tree::set_tokens(cx, id, init.token.0, init.devtools_token);
                frame_tree::set_replicated_sandbox(cx, id, init.replication.sandbox);
            }
            (Persistent::new(cx.gc, window), id)
        });
        // What opened through it keeps it as its opener: before the
        // local root's windows' are cleared with it.
        frames.retarget_openers(
            dom,
            &WindowRoot::Local(before),
            &WindowRoot::Remote(window.clone()),
        );
        Some((window, id?))
    });
    let Some((window, id)) = made else {
        return false;
    };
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
pub fn discard_child<H: ScriptHost>(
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
    // No longer shown: its local root's layout drops its view of it.
    host.child_view_removed(local_root, frame);
}

/// The frames inside child frame `frame`'s document, as it navigates to
/// another (Blink's `FrameLoader::DetachChildren`): gone as a removed
/// iframe's are, `frame` itself kept.
pub fn discard_descendants<H: ScriptHost>(host: &mut H, frame: FrameId) {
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

/// A replicated origin as its serialization: `null` for an opaque one, or
/// one that isn't an origin's parts.
pub fn replicated_origin(replication: &FrameReplicationState) -> String {
    match &replication.origin {
        crate::ReplicatedOrigin::Opaque => "null".to_owned(),
        crate::ReplicatedOrigin::Tuple { scheme, host, port } => {
            match url::Url::parse(&format!("{scheme}://{host}:{port}")).map(|url| url.origin()) {
                Ok(origin @ url::Origin::Tuple(..)) => origin.ascii_serialization(),
                _ => "null".to_owned(),
            }
        }
    }
}

/// A proxy for a frame of another process the browser tells of
/// (`CreateRemoteFrame`; Blink's `RemoteFrame` made by
/// `WebRemoteFrameImpl::CreateForPortalOrFencedFrame` and its kin): its
/// window, a child of its parent's if that is a proxy too (after the
/// sibling the browser names, first if none), and its global proxy. One it
/// told of before only takes what it says now.
pub fn create_remote_frame<H: ScriptHost>(host: &mut H, init: RemoteFrameInit) {
    let made = host.with_frames(|frames, dom| {
        if let Some(window) = frames.update_remote_frame(dom, &init) {
            let name = init.replication.name.clone();
            let origin = replicated_origin(&init.replication);
            dom.mutate(|cx| {
                cx.set_remote_window_name(window.get(cx.gc), name);
                cx.set_remote_window_origin(window.get(cx.gc), origin);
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
            let window =
                cx.create_remote_window(init.token.0, init.replication.name.clone(), parent);
            cx.set_remote_window_origin(window, replicated_origin(&init.replication));
            let id = frame_tree::of_remote_window(cx, window);
            if let Some(id) = id {
                frame_tree::set_tokens(cx, id, init.token.0, init.devtools_token);
                frame_tree::set_replicated_sandbox(cx, id, init.replication.sandbox);
                if init.is_main_frame {
                    frame_tree::set_main_frame(cx, id);
                }
            }
            (Persistent::new(cx.gc, window), id)
        });
        Some((window, id?))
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
pub fn swap_local_to_remote<H: ScriptHost>(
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
    // The browser swapped it: nothing of it is told back. Its record is
    // kept for its realm, whose global proxy the remote window takes.
    let removed = frames_gone(host, local_root, &[], &gone);
    let replaced = removed.into_iter().find(|removed| removed.id == frame_id);
    let (window, id) = host.with_frames(|_, dom| {
        dom.mutate(|cx| {
            let owner_ref = owner.get(cx.gc);
            let window = cx.create_remote_window(
                remote_token.0,
                replication.name.clone(),
                dom::RemoteWindowParent::Owner(owner_ref),
            );
            cx.set_remote_window_origin(window, replicated_origin(&replication));
            let id = frame_tree::of_remote_window(cx, window);
            if let Some(id) = id {
                // DevTools knows it by what it knew the frame it replaces by.
                frame_tree::set_tokens(cx, id, remote_token.0, devtools_token);
                frame_tree::set_replicated_sandbox(cx, id, replication.sandbox);
            }
            (Persistent::new(cx.gc, window), id)
        })
    });
    let id = id?;
    host.child_view_removed(local_root, frame_id);
    host.make_remote_window_proxy(&window, replaced.as_ref().map(|replaced| &replaced.engine));
    host.with_frames(|frames, _| {
        // Its local root is changed already, by the frame that went.
        frames.push_remote(RemoteFrame {
            id,
            surface_id: None,
            crashed: false,
        });
    });
    Some(frame_id)
}

/// Whose a new realm is, to the engine's own checks between realms
/// (`ScriptHost::set_realm_origin`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RealmOrigin {
    /// A new opaque origin's.
    Opaque,
    /// No other realm's by the engine's own check: its origin's document
    /// has set `document.domain`, so each access is checked by origin.
    Unshared,
    /// The origin `frame`'s realm is of.
    SameAs(FrameId),
}

impl RealmOrigin {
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
/// that document, or the engine makes no realm.
pub fn create_child<H: ScriptHost>(host: &mut H, owner: &NodeRoot) -> Option<NodeRoot> {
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
    // Its initial `about:blank`'s realm has its creator's capability.
    let cross_origin_isolated = host.with_frames(|_, dom| {
        dom.read(|cx| crate::document_cross_origin_isolated(cx, cx.document_of(owner.get(cx.gc))))
    });
    let (realm, document) = host.create_window_realm(cross_origin_isolated, None)?;
    // Sandboxed by its iframe's flags and its parent's document's, its
    // initial `about:blank` too (the browser adds the parent's to what it
    // is told: the iframe's alone).
    let (own_sandbox, sandbox, parent_has_domain) = host.with_frames(|_, dom| {
        dom.read(|cx| {
            let owner = owner.get(cx.gc);
            let parent = cx.document_of(owner);
            let own = crate::iframe_sandbox(cx, owner);
            (
                own,
                own | crate::document_sandbox(cx, parent),
                cx.has_document_domain(parent),
            )
        })
    });
    let opaque = sandbox.contains(crate::SandboxFlags::ORIGIN);
    // Its initial `about:blank`'s origin, its parent's; a new opaque one
    // sandboxed so.
    host.set_realm_origin(
        &realm,
        RealmOrigin::inherited(opaque, parent_has_domain, parent),
    );
    // Its frame, the last child of its iframe's document's: its number is
    // what its records here go by.
    let id = host.with_frames(|_, dom| {
        dom.mutate(|cx| FrameId(cx.frame_id(cx.create_child_frame(owner.get(cx.gc)))))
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
            let window = cx.window_of(doc).expect("a realm's window");
            let parent_doc = cx.document_of(owner);
            cx.set_initial_about_blank(doc);
            // One sandboxed into an origin of its own has no other's,
            // whatever its source.
            cx.set_origin_source(doc, parent_doc);
            crate::set_document_sandbox(cx, doc, sandbox);
            cx.set_document_origin_agent_cluster(doc, cx.document_origin_agent_cluster(parent_doc));
            // Its browsing context's name: its iframe's `name` attribute
            // as made.
            cx.set_window_name(window, iframe_name(cx, owner));
        });
        dom.read(|cx| frame_tree::set_tokens(cx, id, token.0, devtools_token));
        frames.set(LocalFrame::new(id, realm, document.clone(), true));
        if let Some(data) = frames.local_root_data_mut(local_root) {
            data.changed = true;
        }
    });
    host.child_view_created(local_root, id, owner, &document);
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
        frame_client,
        load_sink,
        storage_host,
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
            data.client = Some(frame_client);
            data.load_sink = Some(load_sink);
            data.storage_host = Some(storage_host);
        }
    });
    // Its initial `about:blank`'s realm has its opener's capability.
    let cross_origin_isolated = host.with_frames(|_, dom| {
        dom.read(|cx| crate::document_cross_origin_isolated(cx, opener.get(cx.gc)))
    });
    let (realm, document) = host
        .create_window_realm(cross_origin_isolated, None)
        .expect("an engine that opens windows makes a local root's realm");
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
    host.set_realm_origin(
        &realm,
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
            cx.set_origin_source(doc, opener_doc);
            crate::set_document_sandbox(cx, doc, sandbox);
            cx.set_document_origin_agent_cluster(doc, cx.document_origin_agent_cluster(opener_doc));
            cx.set_window_opener(window, cx.window_of(opener_doc).map(Into::into));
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
pub fn swap_remote_to_local<H: ScriptHost>(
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
    // Its initial `about:blank`'s realm has its parent's capability.
    let cross_origin_isolated = host.with_frames(|_, dom| {
        dom.read(|cx| crate::document_cross_origin_isolated(cx, cx.document_of(owner.get(cx.gc))))
    });
    let (realm, document) = host.create_window_realm(cross_origin_isolated, Some(&window))?;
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
    host.set_realm_origin(
        &realm,
        RealmOrigin::inherited(opaque, parent_has_domain, parent),
    );
    let id = host.with_frames(|_, dom| {
        dom.mutate(|cx| FrameId(cx.frame_id(cx.create_child_frame(owner.get(cx.gc)))))
    });
    host.realm_made(&realm, local_root, false, devtools_token, &parent_document);
    host.with_frames(|frames, dom| {
        dom.mutate(|cx| {
            let doc = document.get(cx.gc);
            let window = cx.window_of(doc).expect("a realm's window");
            let parent_doc = cx.document_of(owner.get(cx.gc));
            cx.set_initial_about_blank(doc);
            // One sandboxed into an origin of its own has no other's,
            // whatever its source.
            cx.set_origin_source(doc, parent_doc);
            crate::set_document_sandbox(cx, doc, sandbox);
            cx.set_document_origin_agent_cluster(doc, cx.document_origin_agent_cluster(parent_doc));
            cx.set_window_name(window, replicated_name);
            crate::fill_initial_about_blank(cx, doc);
            if let Some(shown) = cx.frame(id.0) {
                cx.set_frame_document(shown, doc);
            }
        });
        dom.read(|cx| frame_tree::set_tokens(cx, id, new_local.0, devtools_token));
        frames.set(LocalFrame::new(id, realm, document.clone(), true));
        if let Some(data) = frames.local_root_data_mut(local_root) {
            data.changed = true;
        }
    });
    host.child_view_created(local_root, id, &owner, &document);
    Some(id)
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
    /// `owner`'s iframe's `sandbox` flags are `sandbox` now: the host told
    /// of its local or remote frame, if it has one.
    pub fn frame_policy_changed(
        &mut self,
        dom: &Dom,
        owner: &NodeRoot,
        sandbox: crate::SandboxFlags,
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
                client.frame_policy_changed(FrameToken::Local(token), sandbox);
            }
            return;
        }
        if let Some((remote_token, local_root)) = self.remote_child_of_owner(dom, owner_id)
            && let Some(client) = self
                .local_root_data_mut(local_root)
                .and_then(|data| data.client.as_mut())
        {
            client.frame_policy_changed(FrameToken::Remote(remote_token), sandbox);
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
        let (id, by, has_user_activation) = dom.read(|cx| {
            let initiator = initiator.get(cx.gc);
            (
                cx.node_id(document.get(cx.gc)),
                cx.node_id(initiator),
                cx.window_of(initiator)
                    .is_some_and(|window| cx.has_transient_activation(window)),
            )
        });
        let Some((frame, local_root)) = self
            .of_document(dom, id)
            .and_then(|f| Some((f.id, self.local_root_of(dom, f.id)?)))
        else {
            return;
        };
        let is_top = self.is_main_frame(dom, frame);
        let initiator_document = initiator.clone();
        let initiator = match self.of_document(dom, by) {
            Some(initiator) => initiator.id,
            None if matches!(navigation, dom::FrameNavigation::To { .. }) => return,
            None => frame,
        };
        let asked = crate::NavigationAsked {
            frame: self.token(dom, frame),
            initiator: self.token(dom, initiator),
            top: is_top,
            document,
            navigation: &navigation,
            has_user_activation,
        };
        let begin_id = self
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
            .and_then(|client| client.navigate(&asked, dom));
        if let Some(begin_id) = begin_id {
            let url = match &navigation {
                dom::FrameNavigation::To { url, .. } => Some(url.as_str()),
                _ => None,
            };
            let child = !is_top;
            let request = dom.mutate(|cx| {
                let document = document.get(cx.gc);
                if child {
                    cx.set_frame_navigating(document, true);
                }
                crate::NavigationRequest::new(
                    cx,
                    begin_id,
                    cx.frame_owner(document).filter(|_| child),
                    initiator_document.get(cx.gc),
                    url,
                )
            });
            if let Some(found) = self.get_mut(frame) {
                found.navigation = Some(Pending::Sent(request));
            }
        }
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
    /// document its window has the name the browser replicated, the
    /// opener it told of (a popup's document came to this process) and
    /// that script opened it, and what `replaced` (`take_replaced`) opened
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
                .map(|data| data.replication.name.clone());
            let opener = self
                .local_root_data_mut(root)
                .and_then(|data| data.opener.take())
                .and_then(|opener| self.window_of_token(dom, opener));
            let opened_by_script = self
                .local_root_data(root)
                .is_some_and(|data| data.opened_by_script);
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
                if opened_by_script {
                    cx.set_window_opened_by_script(window, true);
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

    /// Every window whose `opener` is `before` has `after` as it instead (a
    /// browsing context's window changed: its document went to another
    /// process, or came from one): the top-level windows here, and the
    /// proxies'.
    pub fn retarget_openers(&self, dom: &mut Dom, before: &WindowRoot, after: &WindowRoot) {
        let tops: Vec<NodeRoot> = self
            .iter()
            .filter(|existing| self.is_main_frame(dom, existing.id))
            .map(|existing| existing.document.clone())
            .collect();
        let remotes = self.remote_windows(dom);
        dom.mutate(|cx| {
            let (Some(before), Some(after)) = (before.get(cx), after.get(cx)) else {
                return;
            };
            for top in &tops {
                if let Some(top) = cx.window_of(top.get(cx.gc))
                    && cx
                        .window_opener(top)
                        .is_some_and(|opener| opener.ptr_eq(before))
                {
                    cx.set_window_opener(top, Some(after));
                }
            }
            for remote in &remotes {
                let remote = remote.get(cx.gc);
                if cx
                    .remote_window_opener(remote)
                    .is_some_and(|opener| opener.ptr_eq(before))
                {
                    cx.set_remote_window_opener(remote, Some(after));
                }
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

    /// Clears `opener` on surviving top-level windows whose `opener` pointed at
    /// any of the removed `documents`' windows, and clears `opener` on the removed
    /// windows themselves, so discarded windows and documents are not kept alive
    /// by `Member<Window>` GC edges.
    pub fn clear_openers_to<'a>(
        &self,
        dom: &mut Dom,
        documents: impl IntoIterator<Item = &'a NodeRoot>,
    ) {
        let surviving_tops: Vec<NodeRoot> = self
            .iter()
            .filter(|existing| self.is_main_frame(dom, existing.id))
            .map(|existing| existing.document.clone())
            .collect();
        let remotes = self.remote_windows(dom);
        dom.mutate(|cx| {
            let removed_windows: Vec<_> = documents
                .into_iter()
                .filter_map(|doc| cx.window_of(doc.get(cx.gc)))
                .collect();
            if removed_windows.is_empty() {
                return;
            }
            for &gone in &removed_windows {
                cx.set_window_opener(gone, None);
            }
            for top in &surviving_tops {
                if let Some(top) = cx.window_of(top.get(cx.gc))
                    && cx.window_opener(top).is_some_and(|opener| {
                        removed_windows
                            .iter()
                            .any(|&gone| opener.ptr_eq(gone.into()))
                    })
                {
                    cx.set_window_opener(top, None);
                }
            }
            for remote in &remotes {
                let remote = remote.get(cx.gc);
                if cx.remote_window_opener(remote).is_some_and(|opener| {
                    removed_windows
                        .iter()
                        .any(|&gone| opener.ptr_eq(gone.into()))
                }) {
                    cx.set_remote_window_opener(remote, None);
                }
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
            client.did_notify_user_activation();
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
}
