//! The engine's browsing contexts (Blink's `LocalFrame`s, each with its
//! `LocalWindowProxy`'s context): a top-level one, and a child of a frame
//! for each `<iframe>` connected in its document (`dom_api`'s frame
//! steps, as each call ends: `state::report`). Each has its realm and its
//! active document, by `FrameId`, the number the host knows it by; the
//! host is told what to do for them (`ScriptEngine::take_frame_requests`). In
//! the isolate's state: a call that inserts an iframe makes its realm.

use dom::{Dom, NodeId, NodeRoot, Window};
use dom_api::{ChildNavigation, DevToolsFrameToken, FrameId, FrameRequest, LocalFrameToken};

use crate::state::Scope;
use crate::window::create_window_realm;

/// The top-level browsing context's number.
pub(crate) const TOP: FrameId = FrameId(0);

/// A browsing context: its realm, its active document, its parent and its
/// iframe (none for the top-level one).
pub(crate) struct Frame {
    pub(crate) id: FrameId,
    /// Its IPC token, drawn as it was made: none for the top-level frame,
    /// whose is the browser's (`Frames::main_token`).
    token: Option<LocalFrameToken>,
    pub(crate) context: v8::Global<v8::Context>,
    pub(crate) document: NodeRoot,
    document_id: NodeId,
    pub(crate) parent: Option<FrameId>,
    pub(crate) owner: Option<NodeRoot>,
    /// Its document is the initial `about:blank` it was made with.
    pub(crate) initial: bool,
    /// Its realm's modules, from its first module script (`modules`).
    pub(crate) modules: Option<Box<crate::modules::RealmModules>>,
    /// Its document's loading, the host's to start (`set_document_loader`):
    /// a new document's frame starts with none.
    pub(crate) loader: Option<Box<dom_api::DocumentLoader>>,
    /// Its navigation on its way, booked as it was asked for, till the
    /// host takes it (`ScriptEngine::take_navigation`, `take_commit_here`):
    /// the frame's, so a new document keeps it (the browser's commit of
    /// another one may come before it).
    pub(crate) navigation: Option<Pending>,
}

/// A frame's navigation on its way: one to another document its host sent
/// the browser, till the browser commits or drops it; or one to a
/// `javascript:` URL, whose empty document its host commits
/// (`FrameClient::commit_here`). One a frame: one asked for after takes
/// its place.
#[derive(Clone)]
pub(crate) enum Pending {
    Sent(dom_api::NavigationRequest),
    Here(url::Url),
}

/// `frame`'s navigation on its way taken, if `pick` picks it: a child
/// frame's no longer delays its parent's `load`.
pub(crate) fn take_pending(
    state: &mut crate::state::State,
    frame: FrameId,
    pick: impl FnOnce(&Pending) -> bool,
) -> Option<Pending> {
    let found = state.frames.get_mut(frame)?;
    let pending = found.navigation.take_if(|pending| pick(pending))?;
    if found.parent.is_some() {
        let document = found.document.clone();
        state
            .dom
            .mutate(|cx| cx.set_frame_navigating(document.get(cx.gc), false));
    }
    Some(pending)
}

#[derive(Default)]
pub(crate) struct Frames {
    frames: Vec<Frame>,
    /// The last number given (the top-level one's is 0).
    last: u64,
    /// The top-level frame's instance token, once the browser told it
    /// (`ScriptEngine::set_main_frame_tokens`).
    pub(crate) main_token: Option<LocalFrameToken>,
    /// The top-level frame's stable DevTools token.
    pub(crate) main_devtools_token: Option<DevToolsFrameToken>,
    /// The opaque origins made, numbered.
    opaque: u64,
    /// What the host is to do, in order.
    pub(crate) requests: Vec<FrameRequest>,
    /// What sends the loads script asks for as it asks, the host's
    /// (`ScriptEngine::set_load_sink`); none: they wait in `requests`.
    pub(crate) load_sink: Option<Box<dyn dom_api::LoadSink>>,
    /// What is told of the child frames as they are made and go, the
    /// host's (`ScriptEngine::set_frame_client`).
    pub(crate) client: Option<Box<dyn dom_api::FrameClient>>,
    /// A child frame made or gone since the host last asked
    /// (`ScriptEngine::take_frames_changed`): what it keeps of them is to
    /// follow.
    pub(crate) changed: bool,
}

impl Frames {
    /// The frames' numbers, in the order they were made (the top-level
    /// frame's first, as it is made first).
    pub(crate) fn ids(&self) -> Vec<FrameId> {
        let mut ids: Vec<FrameId> = self.frames.iter().map(|frame| frame.id).collect();
        ids.sort_unstable();
        ids
    }

    pub(crate) fn get(&self, id: FrameId) -> Option<&Frame> {
        self.frames.iter().find(|frame| frame.id == id)
    }

    pub(crate) fn get_mut(&mut self, id: FrameId) -> Option<&mut Frame> {
        self.frames.iter_mut().find(|frame| frame.id == id)
    }

    /// The top-level frame's document's title told to the host's frame
    /// client, if it changed (`dom_api::document_loader::tell_title`).
    pub(crate) fn tell_title(&mut self, dom: &Dom) {
        let Self { frames, client, .. } = self;
        if let Some(client) = client
            && let Some(loader) = frames
                .iter_mut()
                .find(|frame| frame.id == TOP)
                .and_then(|frame| frame.loader.as_deref_mut())
        {
            dom_api::document_loader::tell_title(dom, loader, client.as_mut());
        }
    }

    /// The IPC token of frame `id`, the browser's for the top-level one.
    pub(crate) fn token(&self, id: FrameId) -> Option<LocalFrameToken> {
        if id == TOP {
            return self.main_token;
        }
        self.get(id)?.token
    }

    /// The stable DevTools token of frame `id`.
    pub(crate) fn devtools_token(&self, id: FrameId) -> Option<DevToolsFrameToken> {
        if id == TOP {
            return self.main_devtools_token;
        }
        self.get(id)?.token.map(|token| DevToolsFrameToken(token.0))
    }

    /// Child frame `id` has its new document `document`: its client hears
    /// of it (`FrameClient::child_document_created`). Not for the
    /// top-level frame, whose host makes its document.
    pub(crate) fn tell_document_created(&mut self, id: FrameId, document: NodeId) {
        if let (Some(token), Some(client)) = (self.devtools_token(id), &mut self.client) {
            client.child_document_created(token, document);
        }
    }

    /// The child frame whose token is `token`.
    pub(crate) fn of_token(&self, token: LocalFrameToken) -> Option<&Frame> {
        self.frames.iter().find(|frame| frame.token == Some(token))
    }

    /// The frames, in the order they were made (the top-level one first):
    /// for what doesn't go in tree order, without walking the trees.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Frame> {
        self.frames.iter()
    }

    /// The frame whose active document is `document`.
    pub(crate) fn of_document(&self, document: NodeId) -> Option<&Frame> {
        self.frames
            .iter()
            .find(|frame| frame.document_id == document)
    }

    pub(crate) fn of_document_mut(&mut self, document: NodeId) -> Option<&mut Frame> {
        self.frames
            .iter_mut()
            .find(|frame| frame.document_id == document)
    }

    /// `frame`'s realm and document are these now (a new one's, or one it
    /// navigated to): its token the one it had (a frame's own as it
    /// navigates), and its navigation on its way, its modules the realm's,
    /// kept if the realm is (the initial `about:blank`'s window reused).
    pub(crate) fn set(&mut self, mut frame: Frame) {
        match self.frames.iter_mut().find(|old| old.id == frame.id) {
            Some(old) => {
                frame.token = old.token;
                frame.navigation = old.navigation.take();
                if old.context == frame.context {
                    frame.modules = old.modules.take();
                }
                *old = frame;
            }
            None => self.frames.push(frame),
        }
    }

    /// The child frames gone (the top-level frame has a new document): the
    /// host told of those of its document.
    pub(crate) fn clear_children(&mut self) {
        let removed: Vec<Frame> = std::mem::take(&mut self.frames)
            .into_iter()
            .filter_map(|frame| {
                if frame.id == TOP {
                    self.frames.push(frame);
                    None
                } else {
                    Some(frame)
                }
            })
            .collect();
        self.tell_removed(&removed, TOP);
    }

    /// The host told of `removed`, the frames that were in `parent`'s
    /// document: its client at once, once for each of its children (the
    /// frames inside it with it); its frames changed (`changed`).
    fn tell_removed(&mut self, removed: &[Frame], parent: FrameId) {
        if !removed.is_empty() {
            self.changed = true;
        }
        for child in removed.iter().filter(|frame| frame.parent == Some(parent)) {
            if let (Some(token), Some(client)) = (child.token, &mut self.client) {
                client.frame_detached(token);
            }
        }
    }

    fn next_id(&mut self) -> FrameId {
        // One for each iframe's browsing context: fewer than u64::MAX.
        self.last = self.last.saturating_add(1);
        FrameId(self.last)
    }

    /// `frame` and the frames in it, gone: taken out.
    fn remove(&mut self, frame: FrameId) -> Vec<Frame> {
        self.remove_below(frame, true)
    }

    /// The frames inside `frame`'s document, taken out (and those inside
    /// theirs): `frame` itself stays.
    fn remove_descendants(&mut self, frame: FrameId) -> Vec<Frame> {
        self.remove_below(frame, false)
    }

    /// `frame` (if `with_it`) and every frame below it, taken out.
    fn remove_below(&mut self, frame: FrameId, with_it: bool) -> Vec<Frame> {
        let mut gone = vec![frame];
        let mut at = 0;
        while let Some(&parent) = gone.get(at) {
            gone.extend(
                self.frames
                    .iter()
                    .filter(|frame| frame.parent == Some(parent))
                    .map(|frame| frame.id),
            );
            at = at.saturating_add(1);
        }
        if !with_it {
            gone.remove(0);
        }
        let (removed, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.frames)
            .into_iter()
            .partition(|frame| gone.contains(&frame.id));
        self.frames = kept;
        removed
    }
}

impl Frame {
    /// A frame with no token of its own yet: the top-level one, or one
    /// navigating (`Frames::set` keeps its token).
    pub(crate) fn new(
        id: FrameId,
        context: v8::Global<v8::Context>,
        document: NodeRoot,
        document_id: NodeId,
        parent: Option<FrameId>,
        owner: Option<NodeRoot>,
        initial: bool,
    ) -> Self {
        Self {
            id,
            token: None,
            context,
            document,
            document_id,
            parent,
            owner,
            initial,
            modules: None,
            loader: None,
            navigation: None,
        }
    }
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

/// HTML's "create a new child navigable" for `owner`: a realm whose global
/// is a window of a new HTML document at `about:blank`, its time origin
/// now, the child of the frame showing `owner`'s document; the host told.
/// None if no frame shows that document.
pub(crate) fn create_child(scope: &mut Scope<'_, '_, '_>, owner: &NodeRoot) -> Option<NodeRoot> {
    let parent = {
        let (state, _) = scope.state();
        let document = state
            .dom
            .read(|cx| cx.node_id(cx.document_of(owner.get(cx.gc))));
        state.frames.of_document(document)?.id
    };
    // Script on the stack made it, not the parser (Blink's
    // `is_created_by_script`), before any of its own realm's.
    let created_by_script = v8::StackTrace::current_stack_trace(scope.scope(), 1)
        .is_some_and(|stack| stack.get_frame_count() > 0);
    let context = create_window_realm(scope.scope(), "about:blank", None);
    // Sandboxed by its iframe's flags and its parent's document's, its
    // initial `about:blank` too (the browser adds the parent's to what it
    // is told: the iframe's alone).
    let (own_sandbox, sandbox) = {
        let (state, _) = scope.state();
        state.dom.read(|cx| {
            let owner = owner.get(cx.gc);
            let own = dom_api::iframe_sandbox(cx, owner);
            (
                own,
                own | dom_api::document_sandbox(cx, cx.document_of(owner)),
            )
        })
    };
    let opaque = sandbox.contains(dom_api::SandboxFlags::ORIGIN);
    // Its initial `about:blank`'s origin, its parent's; a new opaque one
    // sandboxed so.
    let token = if opaque {
        None
    } else {
        let (state, _) = scope.state();
        state.frames.get(parent).map(|frame| frame.context.clone())
    }
    .map(|parent| v8::Local::new(scope.scope(), parent).get_security_token(scope.scope()));
    match token {
        Some(token) => context.set_security_token(token),
        None if opaque => set_origin_token(scope, context, None),
        None => {}
    }
    let global = v8::Global::new(scope.scope(), context);
    let (document, document_id) = window_document(scope, context);
    let id = scope.state_mut().0.frames.next_id();
    let token = dom_api::new_frame_token();
    // The browser's frame tree and DevTools have it at once, before its
    // realm (Blink's `LocalFrame` constructor tells `frameAttached`
    // before the frame's context is made), with the stack of the script
    // that made it if DevTools wants it (taken now, as Blink's
    // `FrameAttachedToParent` takes its own).
    let stack = scope
        .state()
        .0
        .dom
        .frame_stacks_wanted()
        .then(|| crate::state::capture_stack(scope))
        .flatten();
    {
        let (state, _) = scope.state_mut();
        // Its name, its iframe's now (HTML gives the attribute to the
        // navigable as it is made alone).
        let name = state.dom.read(|cx| {
            cx.attribute_value_by_id(owner.get(cx.gc), dom::names::local::NAME)
                .map(|name| name.borrow().to_string())
                .unwrap_or_default()
        });
        if let (Some(parent_token), Some(parent_devtools), Some(client)) = (
            state.frames.token(parent),
            state.frames.devtools_token(parent),
            &mut state.frames.client,
        ) {
            client.child_frame_created(
                &dom_api::ChildFrameMade {
                    parent: parent_token,
                    parent_devtools,
                    frame: token,
                    name: &name,
                    created_by_script,
                    stack: stack.as_deref(),
                    sandbox: own_sandbox,
                },
                &state.dom,
            );
        }
    }
    // The inspector hears of it, of its parent's origin.
    let parent_document = {
        let (state, _) = scope.state();
        state
            .dom
            .read(|cx| cx.root(cx.document_of(owner.get(cx.gc))))
    };
    crate::devtools::realm_created(
        scope,
        context,
        id,
        Some(DevToolsFrameToken(token.0)),
        &parent_document,
    );
    let (state, _) = scope.state_mut();
    // The page's system focus, its parent's (as `create_window`'s window
    // gets the engine's): a window that stays when it navigates to its
    // origin gets the focus events too.
    state.dom.mutate(|cx| {
        let window = cx.window_of(document.get(cx.gc)).expect("a realm's window");
        let parent = cx.window_of(cx.document_of(owner.get(cx.gc)));
        let focused = parent.is_some_and(|parent| cx.page_focused(parent));
        cx.set_page_focused(window, focused);
        // Its page's visibility too.
        cx.set_page_hidden(window, parent.is_some_and(|parent| cx.page_hidden(parent)));
        cx.set_initial_about_blank(document.get(cx.gc));
        dom_api::set_document_sandbox(cx, document.get(cx.gc), sandbox);
    });
    state.frames.set(Frame {
        token: Some(token),
        ..Frame::new(
            id,
            global,
            document.clone(),
            document_id,
            Some(parent),
            Some(owner.clone()),
            true,
        )
    });
    state.frames.changed = true;
    // Its layout is there for what script reads of it next.
    if let Some(mut layout) = state.layout.take() {
        let (parent_document, owner_id) = state.dom.read(|cx| {
            let owner = owner.get(cx.gc);
            (cx.node_id(cx.document_of(owner)), cx.node_id(owner))
        });
        layout.child_frame_created(id, parent_document, owner_id, document.clone(), document_id);
        state.layout.set(Some(layout));
    }
    Some(document)
}

/// The frame `owner`'s content document is shown in is to navigate: the
/// host told, its client at once (`FrameClient::navigate_child`, with the
/// stack of the script that asked if the DOM wants requests' stacks); one
/// the client sent, or to a `javascript:` URL, booked on the frame, which
/// delays its parent's `load` from now (`frame_navigating`). One that goes
/// nowhere (`NavigationHere`): a `javascript:` URL's commit its host's
/// (`FrameClient::commit_here`); a fragment's URL, given back for the
/// caller to go to (`dom_api::navigate_child_to_fragment`).
/// `owner`'s iframe's `sandbox` flags are `sandbox` now: the host told
/// of its frame, if it has one.
pub(crate) fn frame_policy_changed(
    scope: &mut Scope<'_, '_, '_>,
    owner: &NodeRoot,
    sandbox: dom_api::SandboxFlags,
) {
    let (state, _) = scope.state_mut();
    let document = state.dom.read(|cx| {
        cx.content_document(owner.get(cx.gc))
            .map(|document| cx.node_id(document))
    });
    let Some(id) = document
        .and_then(|document| state.frames.of_document(document))
        .map(|frame| frame.id)
    else {
        return;
    };
    if let (Some(token), Some(client)) = (state.frames.token(id), &mut state.frames.client) {
        client.frame_policy_changed(token, sandbox);
    }
}

pub(crate) fn navigate_child(
    scope: &mut Scope<'_, '_, '_>,
    owner: &NodeRoot,
    navigation: ChildNavigation,
) -> Option<url::Url> {
    let stack = scope
        .state()
        .0
        .dom
        .request_stacks_wanted()
        .then(|| crate::state::capture_stack(scope))
        .flatten();
    let (state, _) = scope.state_mut();
    let (document, has_user_activation) = state.dom.read(|cx| {
        let owner = owner.get(cx.gc);
        let owner_document = cx.document_of(owner);
        (
            cx.content_document(owner)
                .map(|document| cx.node_id(document)),
            cx.window_of(owner_document)
                .is_some_and(|window| cx.has_transient_activation(window)),
        )
    });
    let frame = document.and_then(|document| state.frames.of_document(document))?;
    let (id, parent, initial, frame_document) = (
        frame.id,
        frame.parent,
        frame.initial,
        frame.document.clone(),
    );
    let here = state
        .dom
        .read(|cx| dom_api::child_navigation_here(cx, frame_document.get(cx.gc), &navigation));
    let token = state.frames.token(id);
    let asked = dom_api::ChildNavigationAsked {
        frame: token,
        parent: parent.and_then(|parent| state.frames.token(parent)),
        owner,
        document: &frame_document,
        initial,
        navigation: &navigation,
        here: here.is_some(),
        stack: stack.as_deref(),
        has_user_activation,
    };
    let begin_id = state
        .frames
        .client
        .as_mut()
        .and_then(|client| client.navigate_child(&asked, &state.dom));
    if let Some(begin_id) = begin_id {
        // Booked as it went, from its parent's document (what an
        // `about:blank` has its origin from), its iframe's policy.
        let parent_document = parent
            .and_then(|parent| state.frames.get(parent))
            .map(|parent| parent.document.clone());
        let url = match &navigation {
            dom_api::ChildNavigation::Src(src) => src.as_str(),
            dom_api::ChildNavigation::Srcdoc(_) => "about:srcdoc",
            dom_api::ChildNavigation::AboutBlank => "about:blank",
        };
        let request = parent_document.map(|parent_document| {
            state.dom.mutate(|cx| {
                cx.set_frame_navigating(frame_document.get(cx.gc), true);
                dom_api::NavigationRequest::new(
                    cx,
                    begin_id,
                    Some(owner.get(cx.gc)),
                    parent_document.get(cx.gc),
                    Some(url),
                )
            })
        });
        if let Some(found) = state.frames.get_mut(id) {
            found.navigation = request.map(Pending::Sent);
        }
        return None;
    }
    match here? {
        // The caller's to do (`dom_api::navigate_child_to_fragment`).
        dom_api::NavigationHere::Fragment(url) => Some(url),
        // Booked in place of what was, its parent's `load` waiting for it,
        // its host told to commit it.
        dom_api::NavigationHere::JavaScript(url) => {
            state
                .dom
                .mutate(|cx| cx.set_frame_navigating(frame_document.get(cx.gc), true));
            if let Some(found) = state.frames.get_mut(id) {
                found.navigation = Some(Pending::Here(url));
            }
            if let (Some(client), Some(token)) = (state.frames.client.as_mut(), token) {
                client.commit_here(token);
            }
            None
        }
    }
}

/// The frame showing `document` navigated, or is to (`FrameNavigation`),
/// as the frame showing `initiator` asked: the host told, its client at
/// once (`FrameClient::navigate`: what goes to the browser goes now), then
/// booked on the frame (`Frame::navigation`). One to another document
/// that a document no frame shows now asked for goes nowhere (HTML
/// navigates from a fully active document alone).
pub(crate) fn navigate(
    scope: &mut Scope<'_, '_, '_>,
    document: &NodeRoot,
    initiator: &NodeRoot,
    navigation: dom::FrameNavigation,
) {
    let (state, _) = scope.state_mut();
    let (id, by, has_user_activation) = state.dom.read(|cx| {
        let initiator = initiator.get(cx.gc);
        (
            cx.node_id(document.get(cx.gc)),
            cx.node_id(initiator),
            cx.window_of(initiator)
                .is_some_and(|window| cx.has_transient_activation(window)),
        )
    });
    let Some(frame) = state.frames.of_document(id).map(|frame| frame.id) else {
        return;
    };
    let initiator_document = initiator.clone();
    let initiator = match state.frames.of_document(by) {
        Some(initiator) => initiator.id,
        None if matches!(navigation, dom::FrameNavigation::To { .. }) => return,
        None => frame,
    };
    let asked = dom_api::NavigationAsked {
        frame: state.frames.token(frame),
        initiator: state.frames.token(initiator),
        top: frame == TOP,
        document,
        navigation: &navigation,
        has_user_activation,
    };
    let begin_id = state
        .frames
        .client
        .as_mut()
        .and_then(|client| client.navigate(&asked, &state.dom));
    // Booked on the frame as it went (one to another document, a reload),
    // from the document that asked; a child frame's delays its parent's
    // `load` from now.
    if let Some(begin_id) = begin_id {
        let url = match &navigation {
            dom::FrameNavigation::To { url, .. } => Some(url.as_str()),
            _ => None,
        };
        let child = frame != TOP;
        let request = state.dom.mutate(|cx| {
            let document = document.get(cx.gc);
            if child {
                cx.set_frame_navigating(document, true);
            }
            dom_api::NavigationRequest::new(
                cx,
                begin_id,
                cx.frame_owner(document).filter(|_| child),
                initiator_document.get(cx.gc),
                url,
            )
        });
        if let Some(found) = state.frames.get_mut(frame) {
            found.navigation = Some(Pending::Sent(request));
        }
    }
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
    let Some(frame) = state.frames.of_document(id).map(|frame| frame.id) else {
        return;
    };
    // Through no loader the browser takes none: the URL stands for nothing,
    // as one its document never had.
    let Some(loader) = loader.map(|loader| loader.loader) else {
        return;
    };
    match &state.frames.load_sink {
        Some(sink) => sink.register_blob_url(frame, loader, url, data),
        None => state.frames.requests.push(FrameRequest::RegisterBlobUrl {
            frame,
            loader,
            url: url.to_owned(),
            data: data.clone(),
        }),
    }
}

/// The `localStorage` or `sessionStorage` (`kind`) of the frame showing
/// `document`, which the host's storage host opens, waiting for the
/// browser; none without one, or for a document no frame shows.
pub(crate) fn open_storage_area(
    scope: &mut Scope<'_, '_, '_>,
    document: &NodeRoot,
    kind: dom::StorageKind,
) -> Option<dom_api::OpenedStorageArea> {
    let (state, _) = scope.state();
    let id = state.dom.read(|cx| cx.node_id(document.get(cx.gc)));
    let frame = state.frames.of_document(id)?.id;
    let token = state.frames.token(frame)?;
    state.storage_host.as_ref()?.open_storage_area(token, kind)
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
    let (state, _) = scope.state_mut();
    let (changes, cookies) = state
        .dom
        .mutate(|cx| (cx.take_storage_changes(), cx.take_cookie_writes()));
    if let Some(host) = &state.storage_host {
        for change in changes {
            host.storage_changed(change);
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

/// A blob URL revoked: the host told.
pub(crate) fn revoke_blob_url(scope: &mut Scope<'_, '_, '_>, url: &str) {
    let (state, _) = scope.state_mut();
    // A worker's: its host's.
    if let Some(host) = state.caches.worker_global_host.as_deref() {
        host.revoke_blob_url(url);
        return;
    }
    match &state.frames.load_sink {
        Some(sink) => sink.revoke_blob_url(url),
        None => state.frames.requests.push(FrameRequest::RevokeBlobUrl {
            url: url.to_owned(),
        }),
    }
}

/// The `fetch()`es and aborts the operation asked for, handed to the host
/// before the call returns: each `fetch()` sent by its load sink now, with
/// where it comes from (`FetchOrigin`), and recorded by the request it went
/// as (`Dom::note_fetch_sent`); each abort's request cancelled now. Without
/// a sink they go nowhere.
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
    if state.frames.load_sink.is_none() {
        return;
    }
    for fetch in fetches {
        match fetch {
            dom::FetchHostRequest::Start(request) => {
                let Some(document) = request.document else {
                    continue;
                };
                let Some(frame) = state.frames.of_document(document).map(|frame| frame.id) else {
                    continue;
                };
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
                    frame_token: state
                        .frames
                        .devtools_token(frame)
                        .map(|token| token.to_string()),
                    document_url,
                    cache_mode,
                    stack: state
                        .dom
                        .take_request_stack(dom::StackAsker::Fetch(request.id)),
                    ..dom_api::FetchOrigin::default()
                };
                // What the host's responses come by: the DOM's own record
                // (none went for one that went nowhere: the host gives its
                // network error back).
                let sent = state
                    .frames
                    .load_sink
                    .as_mut()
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
            // Aborted: its request cancelled now, if it went.
            dom::FetchHostRequest::Cancel(id) => {
                if let Some(request_id) = state.dom.request_of_fetch(id)
                    && let Some(sink) = state.frames.load_sink.as_mut()
                {
                    state.dom.take_sent_fetch(request_id);
                    sink.cancel_fetch(request_id);
                }
            }
        }
    }
}

/// The frame showing `document` went, with those in it: the host told.
/// The images the DOM queued to fetch sent now through the host's load sink
/// (`dom_api::send_image_fetches`), each from the frame showing the
/// document that asked (the top-level one's for a document none shows):
/// none without a sink, the queue left for whoever takes it.
pub(crate) fn send_image_fetches(state: &mut crate::state::State) {
    let Some(mut sink) = state.frames.load_sink.take() else {
        return;
    };
    let frames = &state.frames;
    dom_api::send_image_fetches(&mut state.dom, sink.as_mut(), &|document| {
        let frame = frames.of_document(document).map_or(TOP, |frame| frame.id);
        (
            frame,
            frames.devtools_token(frame).map(|token| token.to_string()),
            frames.get(frame).map(|frame| frame.document.clone()),
        )
    });
    state.frames.load_sink = Some(sink);
}

/// The scripts the DOM queued to fetch sent now through the host's load
/// sink (`dom_api::send_script_fetches`), each from the frame showing the
/// document that asked: none without a sink, the queue left for whoever
/// takes it.
pub(crate) fn send_script_fetches(state: &mut crate::state::State) {
    let Some(mut sink) = state.frames.load_sink.take() else {
        return;
    };
    let frames = &state.frames;
    dom_api::send_script_fetches(&mut state.dom, sink.as_mut(), &|document| {
        let frame = frames.of_document(document)?;
        Some((
            frame.id,
            frames
                .devtools_token(frame.id)
                .map(|token| token.to_string()),
            Some(frame.document.clone()),
        ))
    });
    state.frames.load_sink = Some(sink);
}

/// `frame`'s document reached `event` of HTML's "the end": the top-level
/// frame's title told first, then `event` to the host's frame client
/// (`FrameClient::document_lifecycle`), for a frame the browser named.
pub(crate) fn tell_lifecycle(
    state: &mut crate::state::State,
    frame: FrameId,
    event: dom_api::DocumentLifecycle,
) {
    state.frames.tell_title(&state.dom);
    let (Some(found), Some(token)) = (state.frames.get(frame), state.frames.devtools_token(frame))
    else {
        return;
    };
    let document = found.document.clone();
    let (id, loader) = state.dom.read(|cx| {
        let document = document.get(cx.gc);
        (cx.node_id(document), cx.document_loader(document))
    });
    if let Some(client) = state.frames.client.as_mut() {
        client.document_lifecycle(token, frame == TOP, id, loader, event);
    }
}

/// The sheets of the `<link>`s of the frames' documents not asked for
/// yet, asked for now through the host's load sink
/// (`dom_api::send_sheet_fetches`), each from its frame, their media
/// matched against the host's layout: none without a sink.
pub(crate) fn send_sheet_fetches(state: &mut crate::state::State) {
    let Some(mut sink) = state.frames.load_sink.take() else {
        return;
    };
    let documents: Vec<(FrameId, Option<String>, NodeRoot)> = state
        .frames
        .iter()
        .map(|frame| {
            (
                frame.id,
                state
                    .frames
                    .devtools_token(frame.id)
                    .map(|token| token.to_string()),
                frame.document.clone(),
            )
        })
        .collect();
    let mut layout = state.layout.take();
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
    state.layout.set(layout);
    state.frames.load_sink = Some(sink);
}

/// Child frame `document`'s, its iframe removed, unloads, then those in it
/// (`ScriptHost::unload_child`).
pub(crate) fn unload_child(scope: &mut Scope<'_, '_, '_>, document: &NodeRoot) {
    let frame = {
        let (state, _) = scope.state();
        let id = state.dom.read(|cx| cx.node_id(document.get(cx.gc)));
        state.frames.of_document(id).map(|frame| frame.id)
    };
    if let Some(frame) = frame {
        unload_frame(scope, frame);
    }
}

/// `frame`'s document's `pagehide` and `unload` in its realm (none for its
/// initial `about:blank`, or one already discarded), then its children's,
/// in the order they were made: what their handlers did may have taken
/// any of them away, each looked for as it comes. It is unloading till
/// theirs are done too (`Cx::unloading`; Blink's disablers last through
/// `DetachChildren`).
fn unload_frame(scope: &mut Scope<'_, '_, '_>, frame: FrameId) {
    let found = {
        let (state, _) = scope.state();
        state.frames.get(frame).map(|found| {
            let discarded = state
                .dom
                .read(|cx| cx.is_discarded(found.document.get(cx.gc)));
            (
                found.context.clone(),
                found.document.clone(),
                found.initial || discarded,
            )
        })
    };
    let Some((context, document, quiet)) = found else {
        return;
    };
    change_unload_counter(scope, &document, true);
    if !quiet {
        let context = v8::Local::new(scope.scope(), &context);
        let scope = &mut v8::ContextScope::new(scope.scope(), context);
        let mut scope = crate::state::scope(scope).expect("the engine's DOM");
        dom_api::unload_document(&mut crate::listeners::Host { scope: &mut scope }, &document);
    }
    let children: Vec<FrameId> = {
        let (state, _) = scope.state();
        state
            .frames
            .iter()
            .filter(|child| child.parent == Some(frame))
            .map(|child| child.id)
            .collect()
    };
    for child in children {
        unload_frame(scope, child);
    }
    change_unload_counter(scope, &document, false);
}

/// `document`'s unload counter one more (`unloading`), or one fewer.
pub(crate) fn change_unload_counter(
    scope: &mut Scope<'_, '_, '_>,
    document: &NodeRoot,
    unloading: bool,
) {
    let (state, _) = scope.state_mut();
    state
        .dom
        .mutate(|cx| cx.change_unload_counter(document.get(cx.gc), unloading));
}

pub(crate) fn discard_child(scope: &mut Scope<'_, '_, '_>, document: &NodeRoot) {
    let (state, _) = scope.state_mut();
    let id = state.dom.read(|cx| cx.node_id(document.get(cx.gc)));
    let Some(frame) = state
        .frames
        .of_document(id)
        .filter(|frame| frame.token.is_some())
        .map(|frame| frame.id)
    else {
        return;
    };
    let removed = state.frames.remove(frame);
    terminate_workers(state, removed.iter().map(|frame| &frame.document));
    if let Some(sink) = &state.frames.load_sink {
        for removed in &removed {
            sink.frame_gone(removed.id);
        }
    }
    let parent = removed
        .first()
        .and_then(|removed| removed.parent)
        .unwrap_or(TOP);
    state.frames.tell_removed(&removed, parent);
    // No longer shown: its layout's view of it gone as it is.
    if let Some(mut layout) = state.layout.take() {
        layout.child_frame_removed(frame);
        state.layout.set(Some(layout));
    }
    // Their realms have gone for the inspector too.
    for removed in &removed {
        crate::devtools::realm_destroyed(scope.scope(), &removed.context);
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

/// The frames inside child frame `frame`'s document, as it navigates to
/// another (Blink's `FrameLoader::DetachChildren`): gone as a removed
/// iframe's are, `frame` itself kept.
pub(crate) fn discard_descendants(scope: &mut Scope<'_, '_, '_>, frame: FrameId) {
    let (state, _) = scope.state_mut();
    let removed = state.frames.remove_descendants(frame);
    terminate_workers(state, removed.iter().map(|frame| &frame.document));
    if let Some(sink) = &state.frames.load_sink {
        for removed in &removed {
            sink.frame_gone(removed.id);
        }
    }
    state.frames.tell_removed(&removed, frame);
    for removed in &removed {
        crate::devtools::realm_destroyed(scope.scope(), &removed.context);
    }
}

/// A realm's V8 security token: its document's origin, so that realms of
/// the same origin reach each other's objects and the others get a
/// `TypeError` from V8's access check (as across processes later; Blink
/// sets the token from the document's security origin). A URL with an
/// opaque origin gets a new one; an `about:` document of a child frame
/// inherits its parent's (`parent`, that realm).
pub(crate) fn set_security_token(
    scope: &mut Scope<'_, '_, '_>,
    context: v8::Local<'_, v8::Context>,
    url: &str,
    parent: Option<&v8::Global<v8::Context>>,
) {
    let inherits = url.starts_with("about:");
    if inherits && let Some(parent) = parent {
        let parent = v8::Local::new(scope.scope(), parent);
        let token = parent.get_security_token(scope.scope());
        context.set_security_token(token);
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
            // One for each document with an opaque origin: fewer than
            // u64::MAX.
            state.frames.opaque = state.frames.opaque.saturating_add(1);
            format!("opaque {}", state.frames.opaque)
        }
    };
    let scope = scope.scope();
    // V8 compares tokens by identity: an internalized string is the same
    // object for the same text, in every context of the isolate.
    let token = v8::String::new_from_utf8(scope, text.as_bytes(), v8::NewStringType::Internalized)
        .expect("a string V8 can hold");
    context.set_security_token(token.into());
}

/// `script` run in the realm of the frame `document` is the active
/// document of (HTML's "run a classic script", as a script script inserted
/// runs: in its document's browsing context, which may not be the caller's
/// realm), what it throws reported at that frame's window; nothing if no
/// frame shows `document`.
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
            .of_document(id)
            .map(|frame| frame.context.clone())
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
    // Muted, it isn't "shared cross-origin": V8's messages of its errors
    // say so, and they are reported sanitized (`listeners::Thrown`).
    // Its base URL and fetch options, which an `import()` in it takes.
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
    // Chrome's trace's span of a classic script (Blink's
    // `ClassicScript::RunScript`).
    let span = trace_event::trace_event!("EvaluateScript");
    let ran =
        v8::Script::compile(scope, source, Some(&origin)).and_then(|script| script.run(scope));
    drop(span);
    if ran.is_none() {
        crate::listeners::report_caught(scope, crate::listeners::ReportAt::Global(global));
    }
}

/// The base URL a classic script's `import()` resolves against: muted,
/// `about:blank` (HTML's "create a classic script": nothing of another
/// origin's URL to resolve against); else its base URL.
pub(crate) fn import_base_url<'a>(script: &dom_api::ClassicScript<'a>) -> &'a str {
    if script.muted {
        "about:blank"
    } else {
        script.base_url.unwrap_or(script.url)
    }
}

/// A classic script's fetch options' credentials mode, as its host-defined
/// options carry it (`modules::import_dynamically` reads it back).
pub(crate) fn credentials_of(script: &dom_api::ClassicScript<'_>) -> &'static str {
    if script.use_credentials {
        "include"
    } else {
        "same-origin"
    }
}
