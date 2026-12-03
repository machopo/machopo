//! What happens to an engine's frames, the same for each engine (Blink's
//! `LocalFrame`, `RemoteFrame`, `FrameLoader` and `HTMLFrameOwnerElement`,
//! less what is V8's): the DOM's frame tree and the engine's records of it
//! changed together, the frames' host told. What needs nothing of the
//! engine is `Frames`'s; what does is asked of the `ScriptHost`.

use dom::{Dom, NodeRoot};
use elise::Persistent;

use crate::{
    ChildNavigation, FrameEngine, FrameId, FrameToken, Frames, Pending, RemoteFrameToken,
    ScriptHost,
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

    /// Remote frame `frame`, of an `<iframe>` in `parent`'s document, went with
    /// its iframe (the DOM took it out of its tree): its proxy's record goes,
    /// and the browser hears through `parent`'s local root's client
    /// (`FrameClient::frame_detached(FrameToken::Remote(..))`).
    pub fn discard_remote_child(
        &mut self,
        dom: &Dom,
        parent: FrameId,
        frame: FrameId,
        token: Option<FrameToken>,
    ) {
        if self.remove_remote_id(frame).is_none() {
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
