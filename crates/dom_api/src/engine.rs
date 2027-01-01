//! The DOM's script engine as its host (the renderer) drives it: a
//! realm whose global is a window of a new document, the document's
//! classic scripts, its microtasks. Engine-agnostic, so the renderer names
//! no engine: whoever starts it gives one (V8's is `dom_js`'s). Blink's `ScriptController` and
//! `WindowProxy` are in the same binary as V8 and need no such trait.

use std::time::Instant;

use dom::{Dom, NodeId, NodeRoot, PlaceholderFlush};

use crate::{
    DocumentReadiness, FrameLayout, KeyInput, MouseInput, ParserHost, WebDriverActionError,
    WebDriverAnswer, WebDriverQuery, WebDriverQueryError, WebDriverScriptError, WebDriverValue,
    WheelInput,
};

/// Result of handling a key event at the engine / local-root boundary, with
/// any remote `<iframe>` target already resolved to its [`crate::RemoteFrameToken`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineKeyResult {
    Done,
    TakeFocus {
        reverse: bool,
    },
    AdvanceIntoRemote {
        remote: crate::RemoteFrameToken,
        reverse: bool,
    },
    UnconsumedScroll {
        key: crate::KeyScrollKey,
        shift: bool,
    },
    RequestClipboardPaste(protocol::input::ClipboardToken),
    WriteClipboard {
        token: protocol::input::ClipboardToken,
        text: String,
    },
}

/// Result of browser-driven sequential focus navigation (`RendererMsg::AdvanceFocus`)
/// on a local root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvanceFocusResult {
    Landed,
    RemoteFrame(crate::RemoteFrameToken),
    Exited,
}

/// A `console` message for the host to print: its text, and the script and
/// line it came from (empty and 0 when unknown).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleMessage {
    pub text: String,
    pub url: String,
    pub line: u32,
    /// An exception, or a promise's rejection, nothing handled (its text
    /// without `Uncaught `): not a `console` call.
    pub uncaught: bool,
}

/// Where an engine's `console` messages go (the host's console).
pub type ConsoleSink = Box<dyn Fn(ConsoleMessage)>;

/// How soon the host's thread is to run an engine's platform task (V8's
/// foreground tasks; Blink's scheduler has a task queue for each of V8's
/// priorities, of two queue priorities).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlatformTaskPriority {
    /// As the thread's other tasks, in its turn.
    Normal,
    /// Once the thread has no other task due: what the engine would rather
    /// do when there is time (a GC ahead of need).
    Low,
}

/// What wakes the host's thread for an engine's platform tasks of a
/// priority, from any thread: one ready now (`None`), or one delayed till
/// the instant given.
pub type PlatformTaskWaker =
    std::sync::Arc<dyn Fn(PlatformTaskPriority, Option<std::time::Instant>) + Send + Sync>;

/// The host's side of the loads script asks for, as it asks, before the
/// call returns (Blink's `FetchManager` starts its loader in `fetch()`; a
/// blob URL is the registry's at once): so that a `fetch()` and a blob
/// URL revoked after it in the same task go in that order, and a request
/// leaves while the script that made it goes on; and told to DevTools
/// as it is sent (Blink's `ResourceLoadObserverForFrame::WillSendRequest`).
/// The engine records what was sent (`Dom::note_fetch_sent`), which the
/// host gives the responses back by (`ScriptEngine::fetch_response`).
pub trait LoadSink {
    /// `request`, of `frame`'s realm's `fetch()`, sent, `origin` naming
    /// where it comes from: its request's number; none if it went nowhere
    /// (a revoked blob URL's), for which the host gives a network error
    /// back in a task of its own.
    fn start_fetch(
        &mut self,
        frame: crate::FrameId,
        request: &dom::FetchRequest,
        origin: &FetchOrigin,
    ) -> Option<u64>;

    /// The request numbered `request_id` cancelled (its fetch aborted, or
    /// its document gone): no response is wanted.
    fn cancel_fetch(&mut self, request_id: u64);

    /// `request`, of `frame`'s realm's `fetch()`, which its document's
    /// Content Security Policy refused: never sent from `origin`, the host
    /// gives a network error back in a task of its own, as for one that
    /// went nowhere. Nothing by default.
    fn refuse_fetch(
        &mut self,
        frame: crate::FrameId,
        request: &dom::FetchRequest,
        reason: dom::RefusalReason,
        origin: &FetchOrigin,
    ) {
        let _ = (frame, request, reason, origin);
    }

    /// Performs a synchronous `XMLHttpRequest` fetch on behalf of `frame`,
    /// blocking until the browser answers (or the local root is destroyed /
    /// renderer shuts down), with what the browser found of its document's
    /// Content Security Policy at the redirects it followed. Returns
    /// [`crate::SyncXhrOutcome::NetworkError`] by default.
    fn fetch_sync(
        &mut self,
        frame: crate::FrameId,
        request: &dom::FetchRequest,
        origin: &FetchOrigin,
    ) -> crate::SyncXhrAnswer {
        let _ = (frame, request, origin);
        crate::SyncXhrOutcome::NetworkError.into()
    }

    /// The image at `url`, which `document` (`frame`'s, or one no frame
    /// shows) asked for first, by CORS with `cors` (none: no-cors), its
    /// request sent from `request_origin` (HTML's "create a potential-CORS
    /// request": none for an opaque origin), `origin` naming where it comes
    /// from, as the DOM asks (`send_image_fetches`; Blink's `ImageLoader` in
    /// its microtask): its request's number; none if it went nowhere (a
    /// revoked blob URL's), which fails it at once. None by default.
    fn start_image_fetch(
        &mut self,
        frame: crate::FrameId,
        document: dom::NodeId,
        url: &str,
        cors: Option<dom::ScriptCors>,
        request_origin: Option<&str>,
        origin: &FetchOrigin,
    ) -> Option<u64> {
        let _ = (frame, document, url, cors, request_origin, origin);
        None
    }

    /// The player of `load`, a media element's of a document of `frame`'s:
    /// its request sent from `request_origin`, `origin` naming where it
    /// comes from, as the element asks (`Frames::send_media_loads`; Blink's
    /// `HTMLMediaElement::StartPlayerLoad`). What happens to it is told in
    /// tasks (`Cx::media_player_event`). None if there is none (a revoked
    /// blob URL's), which fails the load at once. None by default.
    fn create_media_player(
        &mut self,
        frame: crate::FrameId,
        load: &dom::MediaLoad,
        request_origin: Option<&str>,
        origin: &FetchOrigin,
    ) -> Option<Box<dyn dom::MediaPlayer>> {
        let _ = (frame, load, request_origin, origin);
        None
    }

    /// The script `request` (a classic script's that waits for no parser,
    /// or a module's), which `document` (`frame`'s) asked for, its request
    /// sent from `request_origin`, `origin` naming where it comes from, as
    /// the DOM asks (`send_script_fetches`; Blink's `ScriptLoader::
    /// PrepareScript` as it prepares it): its request's number; none if it
    /// went nowhere, which the host fails itself. None by default.
    fn start_script_fetch(
        &mut self,
        frame: crate::FrameId,
        document: dom::NodeId,
        request: &dom::ScriptRequest,
        request_origin: Option<&str>,
        origin: &FetchOrigin,
    ) -> Option<u64> {
        let _ = (frame, document, request, request_origin, origin);
        None
    }

    /// The request for `url`, a script's or a `<link>`'s sheet's of
    /// `document` (`frame`'s), which its document's Content Security
    /// Policy refused: never sent from `origin`, it fails as one the
    /// browser refused would, in a task of its own: its request's number,
    /// by which it fails. None by default.
    fn refuse_subresource(
        &mut self,
        frame: crate::FrameId,
        document: dom::NodeId,
        url: &str,
        reason: dom::RefusalReason,
        origin: &FetchOrigin,
    ) -> Option<u64> {
        let _ = (frame, document, url, reason, origin);
        None
    }

    /// The sheet at `url` of a `<link>` of `document` (`frame`'s), by CORS
    /// with `cors` (none: no CORS), its request sent from
    /// `request_origin`, `origin` naming where it comes from, as the DOM
    /// asks (`send_sheet_fetches`; Blink's `LinkStyle::Process` as it is
    /// inserted): its request's number; none if it went nowhere, which the
    /// DOM notes as failed. None by default.
    fn start_sheet_fetch(
        &mut self,
        frame: crate::FrameId,
        document: dom::NodeId,
        url: &str,
        cors: Option<dom::ScriptCors>,
        request_origin: Option<&str>,
        origin: &FetchOrigin,
    ) -> Option<u64> {
        let _ = (frame, document, url, cors, request_origin, origin);
        None
    }

    /// Whether DevTools has the cache disabled: a sheet its document loaded
    /// is asked for again then (Blink's `InspectorNetworkAgent::
    /// PrepareRequest`), but for one of the document's initial load. Not by
    /// default.
    fn cache_disabled(&self) -> bool {
        false
    }

    /// `url` made a blob URL for `data` in `frame`'s realm
    /// (`URL.createObjectURL`), whose document's loader is `loader`
    /// (`Cx::document_loader`): the browser takes the URL through it.
    fn register_blob_url(
        &self,
        frame: crate::FrameId,
        loader: u64,
        url: &str,
        data: &dom::BlobData,
    );

    /// `url` revoked (`URL.revokeObjectURL`) through the calling document's
    /// `loader`: no load after it gets it.
    fn revoke_blob_url(&self, loader: u64, url: &str);

    /// `frame` went (its iframe removed): the blob URLs its realm made are
    /// revoked now, for the loads script asks for after.
    fn frame_gone(&self, frame: crate::FrameId);
}

/// What of a document's loading its frame client hears as it comes
/// (`FrameClient::document_lifecycle`): `DOMContentLoaded` fired, or its
/// window's `load`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentLifecycle {
    DomContentLoaded,
    Load,
}

/// The host's side of the engine's frames, told as they are made and as
/// they go, and of their navigations as script asks, before the call
/// returns (Blink's `LocalFrameClient`, whose `CreateFrame`, `Detached`
/// and `BeginNavigation` content's `RenderFrameImpl` answers by telling
/// the browser at once): so that the browser's frame tree has a frame as
/// script goes on with it, and has it no more as its iframe goes, and the
/// browser starts a navigation as script asks for it.
/// Frames are named by their tokens, the browser's names for them.
pub trait FrameClient {
    /// Child frame `made.frame` made for an iframe (`ChildFrameMade`).
    /// Before its realm is (as Blink's `LocalFrame` constructor tells
    /// DevTools, before the frame's context comes); `dom` as it is then,
    /// for what DevTools has queued of it to go first.
    fn child_frame_created(&mut self, made: &ChildFrameMade<'_>, dom: &dom::Dom);

    /// Child frame `frame`'s iframe's `sandbox` flags and parsed `<iframe allow>`
    /// container policy are `sandbox` and `container_policy` now (Blink's
    /// `LocalFrameClient`'s frame policy changing, which content tells the
    /// browser as `DidChangeFramePolicy`): for its next navigation. Nothing by
    /// default.
    fn frame_policy_changed(
        &mut self,
        frame: crate::FrameToken,
        sandbox: protocol::sandbox::SandboxFlags,
        container_policy: protocol::permissions_policy::WireContainerPolicy,
    ) {
        let _ = (frame, sandbox, container_policy);
    }

    /// Local frame `frame`'s active document updated its referrer policy via
    /// `<meta name="referrer">` (Chromium's
    /// `PolicyContainerHost::SetReferrerPolicy`). Nothing by default.
    fn did_update_referrer_policy(
        &mut self,
        frame: crate::LocalFrameToken,
        policy: protocol::network::ReferrerPolicy,
    ) {
        let _ = (frame, policy);
    }

    /// Local frame `frame`'s active document's `<meta>` gave it the
    /// Content Security Policies of `texts` (each one policy's), or, with
    /// `and_deny_all`, more than it carries (Chromium's
    /// `PolicyContainerHost::AddContentSecurityPolicies`). Nothing by
    /// default.
    fn did_add_content_security_policies(
        &mut self,
        frame: crate::LocalFrameToken,
        texts: &[String],
        and_deny_all: bool,
    ) {
        let _ = (frame, texts, and_deny_all);
    }

    /// Child frame `frame` has its new document `document`, a navigation's
    /// (`ScriptEngine::create_window`): before its realm is told to the
    /// inspector and any of its script runs, as Chrome tells
    /// `Page.frameNavigated` as the navigation commits, before the
    /// frame's context comes.
    fn child_document_created(&mut self, frame: crate::DevToolsFrameToken, document: dom::NodeId);

    /// Child frame `frame` gone, and the frames in it with it: its iframe
    /// removed, or the document it was in replaced.
    fn frame_detached(&mut self, frame: crate::FrameToken);

    /// Child frame token `old` was replaced in place by `new` via
    /// `SwapLocalToRemote` or `SwapRemoteToLocal` while keeping the same owner
    /// `<iframe>`. Nothing by default.
    fn frame_token_swapped(&mut self, old: crate::FrameToken, new: crate::FrameToken) {
        let _ = (old, new);
    }

    /// Local frame `frame` took focus in this local root (`DidFocusFrame`,
    /// Blink's `LocalFrameHost::DidFocusFrame`). Nothing by default.
    fn did_focus_frame(&mut self, frame: crate::LocalFrameToken) {
        let _ = frame;
    }

    /// User interaction in this local root created or extended a selection
    /// (`RendererHostMsg::SelectionFocusClaimed`): tells the browser to clear
    /// any active selection in other local roots of the same tab.
    fn selection_focus_claimed(&mut self) {}

    /// User input activated `frame` of this local root (HTML's activation
    /// notification steps ran here): the frames around it in other
    /// processes are the browser's to tell (Blink's
    /// `LocalFrameHost::UpdateUserActivationState`). Nothing by default.
    fn did_notify_user_activation(&mut self, frame: crate::LocalFrameToken) {
        let _ = frame;
    }

    /// Requests browser authorization to enter fullscreen on behalf of local
    /// `frame` (`RendererHostMsg::RequestFullscreen`). Returns `true` when a
    /// browser coordinator handles the request asynchronously; returns `false`
    /// in standalone `dom_js` hosts so the local task fallback runs.
    fn request_fullscreen(&mut self, request_id: u64, frame: crate::LocalFrameToken) -> bool {
        let _ = (request_id, frame);
        false
    }

    /// Requests browser-coordinated exit from fullscreen for local `frame`
    /// (`RendererHostMsg::ExitFullscreen`). `exits_document` is `true` when
    /// popping the topmost fullscreen element leaves `frame`'s document with
    /// no remaining fullscreen elements. Returns `true` when handled by a
    /// browser coordinator.
    fn exit_fullscreen(
        &mut self,
        request_id: u64,
        frame: crate::LocalFrameToken,
        exits_document: bool,
    ) -> bool {
        let _ = (request_id, frame, exits_document);
        false
    }

    /// Notifies the browser that local `frame`'s active document became empty
    /// of fullscreen elements under browser `generation`
    /// (`RendererHostMsg::DidExitFullscreenLocal`).
    fn did_exit_fullscreen_local(&mut self, frame: crate::LocalFrameToken, generation: u64) {
        let _ = (frame, generation);
    }

    /// Whether `fullscreenchange` / `fullscreenerror` events are drained during
    /// `BeginMainFrame` (`run_fullscreen_steps`) instead of via
    /// `ElementTaskKind::FullscreenSteps`.
    fn defers_fullscreen_events_to_begin_main_frame(&self) -> bool {
        false
    }

    /// Queries the browser for whether local `frame`'s active document
    /// currently has Storage Access (`RendererHostMsg::HasStorageAccess`).
    /// Returns `true` when handled asynchronously by a browser coordinator.
    fn has_storage_access(&mut self, request_id: u64, frame: crate::LocalFrameToken) -> bool {
        let _ = (request_id, frame);
        false
    }

    /// Requests Storage Access from the browser on behalf of local `frame`
    /// (`RendererHostMsg::RequestStorageAccess`). Returns `true` when handled
    /// asynchronously by a browser coordinator.
    fn request_storage_access(
        &mut self,
        request_id: u64,
        frame: crate::LocalFrameToken,
        has_user_activation: bool,
    ) -> bool {
        let _ = (request_id, frame, has_user_activation);
        false
    }

    /// Asks the browser for the state of `frame`'s permission `name`
    /// (`RendererHostMsg::QueryPermission`). Returns `true` when a browser
    /// will answer.
    fn query_permission(
        &mut self,
        request_id: u64,
        frame: crate::LocalFrameToken,
        name: site::PermissionName,
    ) -> bool {
        let _ = (request_id, frame, name);
        false
    }

    /// Asks the browser to put `payload` on the clipboard for `frame`
    /// (`RendererHostMsg::WriteClipboardText`). Returns `true` when a browser
    /// will answer.
    fn write_clipboard_text(
        &mut self,
        request_id: u64,
        frame: crate::LocalFrameToken,
        has_user_activation: bool,
        payload: protocol::renderer::ClipboardPayload,
    ) -> bool {
        let _ = (request_id, frame, has_user_activation, payload);
        false
    }

    /// Asks the browser for the clipboard's text for `frame`, whose focused
    /// element's box in its local root's viewport is `focused`
    /// (`RendererHostMsg::ReadClipboardText`). Returns `true` when a browser
    /// will answer.
    fn read_clipboard_text(
        &mut self,
        request_id: u64,
        frame: crate::LocalFrameToken,
        has_user_activation: bool,
        focused: Option<gfx::RectF>,
    ) -> bool {
        let _ = (request_id, frame, has_user_activation, focused);
        false
    }

    /// Parent focused remote child `target` (`FocusRemoteFrame`). Nothing by
    /// default.
    fn focus_remote_frame(&mut self, target: crate::RemoteFrameToken) {
        let _ = target;
    }

    /// `frame`'s document (`document`, its loader `loader`: DevTools'
    /// names for it), the top-level frame's if `top`, reached `event` of
    /// HTML's "the end", as it does (Blink's `probe::DomContentLoadedEventFired`,
    /// `probe::LoadEventFired` and `probe::LifecycleEvent`, which
    /// `InspectorPageAgent` tells at once). Its title was told before.
    /// Nothing by default.
    fn document_lifecycle(
        &mut self,
        frame: crate::DevToolsFrameToken,
        top: bool,
        document: dom::NodeId,
        loader: Option<dom::DocumentLoader>,
        event: DocumentLifecycle,
    ) {
        let _ = (frame, top, document, loader, event);
    }

    /// The top-level frame's document's title is `title` now, another than
    /// the one told last (Blink's `LocalFrameClient::DispatchDidReceiveTitle`,
    /// which content's `RenderFrameImpl` sends the browser at once): before
    /// the parser's script that may set another runs, and after a task.
    /// Nothing by default.
    fn title_changed(&mut self, title: &str) {
        let _ = title;
    }

    /// Script's navigation of the frame of another process `target` (this
    /// renderer's proxy of it) to `url`, as frame `initiator` asked, as the
    /// operation that asked for it ends (Blink's
    /// `RemoteFrameHost::OpenURL`): the browser's to begin. Nothing by
    /// default.
    fn navigate_remote(
        &mut self,
        target: crate::RemoteFrameToken,
        initiator: crate::LocalFrameToken,
        url: &str,
        replace: bool,
        has_user_activation: bool,
        referrer_policy: protocol::network::ReferrerPolicy,
    ) {
        let _ = (
            target,
            initiator,
            url,
            replace,
            has_user_activation,
            referrer_policy,
        );
    }

    /// A form's navigation of remote frame `target`, `GET` or an HTTP(S)
    /// `POST` carrying `post` (`(content_type, body)`), as
    /// [`Self::navigate_remote`]'s otherwise: the browser asks it of
    /// `form-action`. Nothing by default.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors BeginNavigation fields for a remote form submission"
    )]
    fn navigate_remote_form(
        &mut self,
        target: crate::RemoteFrameToken,
        initiator: crate::LocalFrameToken,
        url: &str,
        replace: bool,
        has_user_activation: bool,
        referrer_policy: protocol::network::ReferrerPolicy,
        post: Option<(&str, &dom::BodyData)>,
    ) {
        let _ = (
            target,
            initiator,
            url,
            replace,
            has_user_activation,
            referrer_policy,
            post,
        );
    }

    /// Script of frame `initiator` closed the window of another process
    /// whose proxy is `target`, a main frame's it may close (Blink's
    /// `RemoteMainFrameHost::RouteCloseEvent`), or, as what opened it,
    /// focused it (`FocusPage`): the browser's to do. Nothing by default.
    fn route_close_event(&mut self, target: crate::RemoteFrameToken) {
        let _ = target;
    }
    fn focus_page(&mut self, target: crate::RemoteFrameToken) {
        let _ = target;
    }

    /// Script called `focus()` on the window of another process whose
    /// proxy is `target`: the browser's to make the focused frame of its
    /// tree, if that is this frame's (Blink's
    /// `RemoteFrameHost::DidFocusFrame`). Nothing by default.
    fn focus_remote_window(&mut self, target: crate::RemoteFrameToken) {
        let _ = target;
    }

    /// A message posted to a window of another process, as its task runs:
    /// the browser's to route (Blink's `RemoteFrameHost::RouteMessageEvent`).
    /// Dropped by default.
    fn route_message_event(&mut self, message: RoutedMessage) {
        let _ = message;
    }

    /// Script's navigation of a frame, `asked`, as the operation that
    /// asked for it ends (Blink's `LocalFrameClient::BeginNavigation`,
    /// called from the setter): what goes to the browser goes now, before
    /// script goes on (a navigation to another document, a reload, one
    /// within the document, a traversal, a new tab, the scroll restoration
    /// mode). The number the host gave a navigation to another document it
    /// sent (`BeginNavigation`'s), which the engine books on the frame
    /// (`ScriptEngine::navigation`); none for what it didn't send, or isn't
    /// one. `dom` as it is then.
    fn navigate(&mut self, asked: &NavigationAsked<'_>, dom: &dom::Dom) -> Option<u64>;

    /// An iframe's navigation of its child frame, `asked` (its `src` or
    /// `srcdoc`, HTML's "process the iframe attributes"), as the operation
    /// that asked for it ends: as `navigate`, what goes to the browser
    /// goes now (Blink's frame owner navigates its frame as its attribute
    /// changes or it is inserted), and the number of the navigation sent,
    /// if one was, booked on the frame as `navigate`'s
    /// (`FrameRequest::Navigate` without one).
    fn navigate_child(&mut self, asked: &ChildNavigationAsked<'_>, dom: &dom::Dom) -> Option<u64>;

    /// Script in frame `asked.opener` opens a new window (`window.open`
    /// with a target no window has; Blink's `ChromeClient::CreateWindow`,
    /// content's `RenderFrameImpl::CreateNewWindow`, which asks the browser
    /// and waits): what the host made of it, the clients of a page/local root
    /// the engine makes now if it opened in this renderer. Blocked by default.
    fn create_new_window(&mut self, asked: &NewWindowAsked<'_>) -> NewWindow {
        let _ = asked;
        NewWindow::Blocked
    }

    /// Script in `frame` opened `dialog` (`alert()`, `confirm()`,
    /// `prompt()`; Blink's `ChromeClient::OpenJavaScriptDialog`, which asks
    /// the browser and waits): how it was closed. The renderer runs nothing
    /// else meanwhile. Canceled by default, never shown.
    fn run_modal_dialog(
        &mut self,
        frame: crate::LocalFrameToken,
        dialog: protocol::renderer::JavaScriptDialog,
    ) -> protocol::renderer::JavaScriptDialogReply {
        let _ = (frame, dialog);
        protocol::renderer::JavaScriptDialogReply::Canceled
    }

    /// Child frame `frame` navigated to a `javascript:` URL
    /// (`NavigationHere::JavaScript`), booked on it: the host commits an
    /// empty document in it in a task of its own, as a response's would
    /// come, so the script that navigated it and the parser go on first,
    /// taking it then (`ScriptEngine::take_commit_here`: none if a
    /// navigation asked for since took its place). Nothing by default.
    fn commit_here(&mut self, frame: crate::LocalFrameToken) {
        let _ = frame;
    }

    /// Script called `window.stop()` on `frame`: asks the browser to stop
    /// non-traversal pending navigations and active document body streams in
    /// `frame`'s subtree (and forward `StopFrameLoading` to descendant OOP
    /// local roots). Nothing by default.
    fn stop_loading(&mut self, frame: crate::LocalFrameToken) {
        let _ = frame;
    }
}

/// A new window script asked for (`FrameClient::create_new_window`).
#[derive(Debug, Clone, Copy)]
pub struct NewWindowAsked<'a> {
    /// The frame whose script opened it.
    pub opener: crate::LocalFrameToken,
    /// What it is to navigate to (empty: it stays at its initial
    /// `about:blank`), its name.
    pub url: &'a str,
    pub name: &'a str,
    /// The opener's window has transient activation, which is consumed if
    /// it opens; without it the popup blocker blocks it.
    pub user_gesture: bool,
    /// It opens with no opener, in a browsing context group of its own
    /// (`noopener`, `noreferrer`).
    pub noopener: bool,
    /// It suppresses the navigation referrer (`noreferrer`).
    pub noreferrer: bool,
    /// Element-level referrer policy override (`<a referrerpolicy>` /
    /// `<area referrerpolicy>`), or `Default` to inherit the opener's policy.
    pub referrer_policy: protocol::network::ReferrerPolicy,
    /// Serialized `(content_type, body)` when an HTTP(S) `<form method="post">`
    /// opens a new window.
    pub post_data: Option<(&'a str, &'a dom::BodyData)>,
    /// A form submitted it (`GET` or `POST`): the browser asks the
    /// navigation of the opener's `form-action`.
    pub form_submission: bool,
}

/// What became of a new window script asked for.
pub enum NewWindow {
    /// None opened (the popup blocker, or no tab could be made).
    Blocked,
    /// It opened elsewhere, noopener: script gets no window.
    Ignored,
    /// It opened in this renderer: the engine makes its page and local root
    /// now, with the tokens and clients its host gives it, its initial
    /// `about:blank` of the opener's document's origin, focused or `hidden`
    /// as the page is.
    Opened(Box<OpenedPage>),
}

/// Asks the browser what a site stores and may: the site of the document of
/// the loader given, or on a worker's thread the worker's, whatever it is
/// given. The request's number, which the answer has
/// ([`ScriptEngine::storage_estimate`], [`WorkerEngine::storage_estimate`]);
/// `None` if it asked no one.
pub type StorageEstimateSink = Box<dyn Fn(Option<u64>) -> Option<u64>>;

/// Thread-level host services shared by both the renderer main thread and
/// worker threads ([`MainThreadHostBundle`] and [`WorkerHostBundle`]).
#[derive(Default)]
pub struct CommonThreadHosts {
    pub task_waker: Option<dom::TaskWaker>,
    pub port_waker: Option<dom::PortWaker>,
    pub platform_task_waker: Option<PlatformTaskWaker>,
    pub console_sink: Option<ConsoleSink>,
    pub dom_sink: Option<Box<dyn dom::DomSink>>,
    pub dom_runtime: Option<dom::DomRuntimeConfig>,
    pub worker_host: Option<Box<dyn crate::WorkerHost>>,
    pub indexed_db_sink: Option<Box<dyn crate::IndexedDbSink>>,
    pub indexed_db_ids: Option<crate::IndexedDbIds>,
    pub storage_estimate_sink: Option<StorageEstimateSink>,
    pub stream_sink: Option<Box<dyn crate::StreamSink>>,
}

/// Process / main-thread host services bound on a [`ScriptEngine`] via
/// [`ScriptEngine::bind_thread_hosts`].
#[derive(Default)]
pub struct MainThreadHostBundle {
    pub common: CommonThreadHosts,
    pub storage_host: Option<Box<dyn crate::StorageHost>>,
    pub cookie_host: Option<Box<dyn crate::CookieHost>>,
    pub port_bridge: Option<std::sync::Arc<dyn PortBridge>>,
    pub placeholder_waker: Option<dom::PortWaker>,
    pub user_agent: Option<String>,
    /// `Dom::set_accept_languages`.
    pub accept_languages: Option<dom::AcceptLanguages>,
    pub webdriver: Option<bool>,
}

/// Per-local-root host services bound on an [`EngineLocalRoot`] via
/// [`EngineLocalRoot::bind_hosts`] and [`OpenedPage::hosts`].
#[derive(Default)]
pub struct LocalRootHostBundle {
    pub frame_client: Option<Box<dyn FrameClient>>,
    pub load_sink: Option<Box<dyn LoadSink>>,
    pub input_monitor: Option<Box<dyn crate::InputMonitor>>,
}

/// Worker-thread host services bound on a [`WorkerEngine`] via
/// [`WorkerEngine::bind_hosts`].
#[derive(Default)]
pub struct WorkerHostBundle {
    pub common: CommonThreadHosts,
    pub canvas_layout: Option<Box<dyn FrameLayout>>,
}

/// The page and local root a new window opened in this renderer is
/// (`NewWindow::Opened`).
pub struct OpenedPage {
    pub local_token: crate::LocalFrameToken,
    pub devtools_token: crate::DevToolsFrameToken,
    pub hosts: LocalRootHostBundle,
    /// Dedicated Browser loader registered for the initial `about:blank`
    /// document (for `fetch()`, `document.cookie`, and `blob:` URLs before
    /// the first `CommitNavigation`).
    pub initial_loader: Option<u64>,
    pub focused: bool,
    pub hidden: bool,
}

/// A child frame made for an iframe, as the engine tells its host's
/// `FrameClient::child_frame_created`.
#[derive(Debug, Clone, Copy)]
pub struct ChildFrameMade<'a> {
    /// The frame, and the frame its iframe is in: their IPC tokens.
    pub parent: crate::LocalFrameToken,
    /// The parent's DevTools frame id (for `Page.frameAttached`).
    pub parent_devtools: crate::DevToolsFrameToken,
    pub frame: crate::LocalFrameToken,
    /// Its iframe's name then.
    pub name: &'a str,
    /// Script was running (Blink's `is_created_by_script`).
    pub created_by_script: bool,
    /// That script's stack, if the DOM wants frames' stacks
    /// (`Dom::frame_stacks_wanted`).
    pub stack: Option<&'a str>,
    /// Its iframe's `sandbox` flags then (its own, not its parent's).
    pub sandbox: protocol::sandbox::SandboxFlags,
    /// Its iframe's parsed `<iframe allow>` container policy then.
    pub container_policy: &'a protocol::permissions_policy::WireContainerPolicy,
}

/// An iframe's navigation of its frame, as the engine tells its host's
/// `FrameClient::navigate_child`.
#[derive(Debug, Clone, Copy)]
pub struct ChildNavigationAsked<'a> {
    /// The frame navigated (local or remote proxy), and its local parent.
    pub frame: Option<crate::FrameToken>,
    pub parent: Option<crate::LocalFrameToken>,
    /// The iframe.
    pub owner: &'a dom::NodeRoot,
    /// The document the frame shows now (`None` when the child is a remote
    /// frame proxy in another process), and whether it is the initial
    /// `about:blank` the frame was made with.
    pub document: Option<&'a dom::NodeRoot>,
    pub initial: bool,
    pub navigation: &'a crate::ChildNavigation,
    /// It goes nowhere the browser is told of (`NavigationHere`): the
    /// engine does it, the host sends the browser its `srcdoc` alone.
    pub here: bool,
    /// The stack of the script that asked, if the DOM wants requests'
    /// stacks (`Dom::request_stacks_wanted`) and script ran.
    pub stack: Option<&'a str>,
    /// Whether the parent document's window had transient user activation
    /// (HTML's `has transient activation`, read without consuming), for
    /// Fetch Metadata's `Sec-Fetch-User`.
    pub has_user_activation: bool,
    /// Current `history.scrollRestoration == "manual"` of the navigated local
    /// child frame (`false` for remote child frames).
    pub manual_scroll_restoration: bool,
    /// Persisted viewport scroll offset of the navigated local child frame
    /// right before leaving the current entry, if eligible.
    pub scroll_offset: Option<gfx::PointF>,
}

/// Maximum combined `max_byte_length` (1 GiB) across all resizable
/// `ArrayBuffer`s in a single cross-process [`TransferableMessage`]. Mirrored
/// and checked at compile time against
/// `protocol::renderer::MAX_RESIZABLE_ARRAY_BUFFER_BYTES`.
pub const MAX_RESIZABLE_ARRAY_BUFFER_BYTES: u64 = 1 << 30;

/// Maximum combined RGBA8 pixel byte count (64 MiB) across all serialized or
/// transferred `ImageBitmap`s in a single cross-process [`TransferableMessage`].
/// Checked at compile time against
/// `protocol::renderer::MAX_TRANSFERRED_IMAGE_BITMAP_BYTES`.
pub const MAX_TRANSFERRED_IMAGE_BITMAP_BYTES: u64 = 64 << 20;

/// Maximum `width` or `height` (65535 px) accepted for a cross-process
/// `ImageBitmap`. Checked at compile time against
/// `protocol::renderer::MAX_TRANSFERRED_IMAGE_BITMAP_SIDE`.
pub const MAX_TRANSFERRED_IMAGE_BITMAP_SIDE: u32 = 65535;

/// Maximum `width` or `height` (`2^53 - 1`) accepted for a cross-process
/// `OffscreenCanvas`. Checked at compile time against
/// `protocol::renderer::MAX_OFFSCREEN_CANVAS_DIMENSION`.
pub const MAX_OFFSCREEN_CANVAS_DIMENSION: u64 = (1u64 << 53) - 1;

/// One serialized or transferred `ImageBitmap` crossing processes (always
/// origin-clean).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransferredImageBitmap {
    pub width: u32,
    pub height: u32,
    pub premultiplied: bool,
    pub bytes: Vec<u8>,
}

/// One transferred unattached (no placeholder) `OffscreenCanvas` crossing
/// processes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TransferredOffscreenCanvas {
    pub width: u64,
    pub height: u64,
}

/// Validates that every `ImageBitmap` has non-zero dimensions within
/// [`MAX_TRANSFERRED_IMAGE_BITMAP_SIDE`], `bytes.len() == width * height * 4`,
/// and combined byte size within [`MAX_TRANSFERRED_IMAGE_BITMAP_BYTES`].
pub fn image_bitmaps_within_limit(bitmaps: &[TransferredImageBitmap]) -> bool {
    let mut total: u64 = 0;
    for bitmap in bitmaps {
        if bitmap.width == 0
            || bitmap.height == 0
            || bitmap.width > MAX_TRANSFERRED_IMAGE_BITMAP_SIDE
            || bitmap.height > MAX_TRANSFERRED_IMAGE_BITMAP_SIDE
        {
            return false;
        }
        let Some(expected) = u64::from(bitmap.width)
            .checked_mul(u64::from(bitmap.height))
            .and_then(|pixels| pixels.checked_mul(4))
        else {
            return false;
        };
        let Ok(len) = u64::try_from(bitmap.bytes.len()) else {
            return false;
        };
        if len != expected {
            return false;
        }
        let Some(sum) = total.checked_add(expected) else {
            return false;
        };
        if sum > MAX_TRANSFERRED_IMAGE_BITMAP_BYTES {
            return false;
        }
        total = sum;
    }
    true
}

/// Validates that every transferred `OffscreenCanvas` dimension is within
/// [`MAX_OFFSCREEN_CANVAS_DIMENSION`].
pub fn offscreen_canvases_within_limit(canvases: &[TransferredOffscreenCanvas]) -> bool {
    canvases.iter().all(|canvas| {
        canvas.width <= MAX_OFFSCREEN_CANVAS_DIMENSION
            && canvas.height <= MAX_OFFSCREEN_CANVAS_DIMENSION
    })
}

/// One transferred `ArrayBuffer` as it crosses to another process (Blink's
/// `SerializedArrayBufferContents`): its committed bytes, plus
/// `max_byte_length` when it is user-resizable (`ArrayBuffer.prototype.resizable`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransferredArrayBuffer {
    pub bytes: Vec<u8>,
    /// `Some(max)` when resizable (`max >= bytes.len()`), `None` when fixed-length.
    pub max_byte_length: Option<u64>,
}

impl TransferredArrayBuffer {
    /// A fixed-length transferred `ArrayBuffer`.
    pub fn fixed(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            max_byte_length: None,
        }
    }
}

/// Validates that every resizable entry has `max >= bytes.len()` and the
/// combined `max_byte_length` does not exceed
/// [`MAX_RESIZABLE_ARRAY_BUFFER_BYTES`].
pub fn resizable_buffers_within_limit(buffers: &[TransferredArrayBuffer]) -> bool {
    let mut total_max: u64 = 0;
    for buffer in buffers {
        let Some(max) = buffer.max_byte_length else {
            continue;
        };
        let Ok(len) = u64::try_from(buffer.bytes.len()) else {
            return false;
        };
        if max < len {
            return false;
        }
        let Some(sum) = total_max.checked_add(max) else {
            return false;
        };
        if sum > MAX_RESIZABLE_ARRAY_BUFFER_BYTES {
            return false;
        }
        total_max = sum;
    }
    true
}

/// A message as it crosses to another process (Blink's
/// `TransferableMessage`): its serialization, the contents of each
/// `ArrayBuffer` it transfers (in the order the serialization numbers
/// them), how many ports it ships (which no pipe follows there yet: the
/// other side makes as many, entangled with nothing), and whether it holds
/// what only its own agent cluster may deserialize (a `SharedArrayBuffer`:
/// `messageerror` anywhere else).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransferableMessage {
    pub data: Vec<u8>,
    pub array_buffers: Vec<TransferredArrayBuffer>,
    /// Serialized and transferred `ImageBitmap`s (transferred first, then cloned).
    pub image_bitmaps: Vec<TransferredImageBitmap>,
    /// Transferred unattached `OffscreenCanvas` dimensions, in transfer-list order.
    pub offscreen_canvases: Vec<TransferredOffscreenCanvas>,
    /// Serialized `Blob` / `File` entries referenced by host-object tag indices.
    pub blobs: Vec<dom::BlobData>,
    /// The ports it ships, by the ids their ends have outside this
    /// process (`PortBridge`).
    pub ports: Vec<crate::PortId>,
    /// Number of trailing entries in `ports` carrying internal hidden stream
    /// transfer channels omitted from `MessageEvent.ports`.
    pub internal_port_count: u32,
    pub locked_to_agent_cluster: bool,
}

/// What takes the ends of message pipes out of this process and brings
/// them in (the host's, which talks to the browser's port router): a port
/// shipped in a message to another process goes through `export`, one
/// that came in a message from one through `import`. Called on whichever
/// thread serializes or deserializes the message: a window's, a worker's,
/// or the bridge's own as it passes a port's messages on.
pub trait PortBridge: Send + Sync {
    /// `end` leaves this process: the id the message ships it by. The
    /// bridge keeps the pipe going: what is posted to that end goes to
    /// wherever the id ends up, and what comes from there to the end
    /// `end` is entangled with.
    fn export(&self, end: dom::PortEnd) -> crate::PortId;
    /// The end of the port `id`, which came in a message: one of a new
    /// pipe the bridge holds the other end of. A closed one for an id it
    /// wasn't told of.
    fn import(&self, id: crate::PortId) -> dom::PortEnd;
}

/// The bridge of a host with no other process: a port that leaves is
/// closed, and one that comes is too.
pub struct NoPortBridge;

impl PortBridge for NoPortBridge {
    fn export(&self, end: dom::PortEnd) -> crate::PortId {
        drop(end);
        crate::new_port_id()
    }

    fn import(&self, _: crate::PortId) -> dom::PortEnd {
        dom::PortEnd::closed()
    }
}

/// An engine's messages to and from their form outside the process, for
/// the bridge to pass a port's on (it holds no engine, and may be on any
/// thread): what the engine itself does for a window's.
pub trait MessageCodec: Send + Sync {
    fn encode(
        &self,
        message: dom::SerializedMessage,
        bridge: &dyn PortBridge,
    ) -> TransferableMessage;
    fn decode(
        &self,
        message: TransferableMessage,
        bridge: &dyn PortBridge,
    ) -> dom::SerializedMessage;
}

/// A `postMessage` to a window of another process, for the browser to
/// route (`FrameClient::route_message_event`): its poster's frame (none if
/// that has no browsing context any more) and origin as it posted, the
/// proxy it is for, the origin it is for (none: any), and the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutedMessage {
    pub source: Option<crate::LocalFrameToken>,
    pub source_origin: String,
    pub target: crate::RemoteFrameToken,
    pub target_origin: Option<String>,
    pub message: TransferableMessage,
}

/// Parameters for creating an out-of-process `RemoteFrame` proxy inside the
/// script engine (`ScriptEngine::create_remote_frame`).
#[derive(Debug, Clone)]
pub struct RemoteFrameInit {
    pub page: PageId,
    pub token: crate::RemoteFrameToken,
    pub devtools_token: crate::DevToolsFrameToken,
    pub parent: Option<crate::FrameToken>,
    /// The frame before it among its parent's children (none: the first),
    /// when its parent is a proxy too.
    pub previous_sibling: Option<crate::FrameToken>,
    pub is_main_frame: bool,
    pub replication: crate::FrameReplicationState,
}

/// Snapshot of a `RemoteFrame` proxy held by the script engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFrameInfo {
    pub token: crate::RemoteFrameToken,
    pub devtools_token: crate::DevToolsFrameToken,
    pub page: PageId,
    pub parent: Option<crate::FrameToken>,
    pub owner: Option<NodeId>,
    pub is_main_frame: bool,
    pub surface_id: Option<protocol::viz::SurfaceId>,
    pub crashed: bool,
}

/// Visual state of an attached `RemoteFrame` hosted inside a local root
/// (`ScriptEngine::remote_frames_of_local_root`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteFrameAttachment {
    pub token: crate::RemoteFrameToken,
    pub owner: NodeId,
    pub surface_id: Option<protocol::viz::SurfaceId>,
    pub crashed: bool,
}

/// A navigation script asked for, as the engine tells its host's
/// `FrameClient::navigate`.
#[derive(Debug, Clone, Copy)]
pub struct NavigationAsked<'a> {
    /// The frame navigated: its token, the top-level frame's the
    /// browser's (none before the browser told it).
    pub frame: Option<crate::LocalFrameToken>,
    /// The frame whose script asked.
    pub initiator: Option<crate::LocalFrameToken>,
    /// The frame navigated is the top-level one.
    pub top: bool,
    /// The document it shows now.
    pub document: &'a dom::NodeRoot,
    pub navigation: &'a dom::FrameNavigation,
    /// Whether the initiating document's window had transient user activation
    /// (HTML's `has transient activation`, read without consuming), for
    /// Fetch Metadata's `Sec-Fetch-User`.
    pub has_user_activation: bool,
    /// Request-level referrer policy override (`<a referrerpolicy>` /
    /// `<area referrerpolicy>` or `NoReferrer` for `rel="noreferrer"`).
    pub referrer_policy: protocol::network::ReferrerPolicy,
    /// Whether the navigation came from a `rel="noreferrer"` hyperlink.
    pub noreferrer: bool,
    /// Current `history.scrollRestoration == "manual"` of the navigated frame.
    pub manual_scroll_restoration: bool,
    /// Persisted viewport scroll offset of the navigated frame right before
    /// leaving the current entry, if eligible.
    pub scroll_offset: Option<gfx::PointF>,
}

/// Where a `fetch()` comes from, as the engine knows it as it is sent:
/// its document's loader (`Cx::document_loader`), which the request goes
/// through; and for DevTools to name it by, its frame's token (the
/// top-level frame's, the browser's), its document's URL and loader
/// (`DocumentLoader::devtools_id`), and the stack of the script that
/// asked, if one was kept (`Dom::take_request_stack`).
#[derive(Debug, Clone, Default)]
pub struct FetchOrigin {
    pub loader: Option<dom::DocumentLoader>,
    pub frame_token: Option<String>,
    pub document_url: Option<String>,
    pub stack: Option<std::rc::Rc<str>>,
    /// An element's load the document's parser asked for: the line it
    /// made the element at (`Cx::take_parser_load_line`).
    pub parser_line: Option<u32>,
    /// A background's: the URL of the stylesheet whose `url()` it is.
    pub stylesheet: Option<std::sync::Arc<str>>,
    /// A module's static `import`: the importing module's URL.
    pub importer: Option<String>,
    /// How the document's load has its subresources use the HTTP cache
    /// (`Cx::subresource_cache_mode`), for a request that doesn't say.
    pub cache_mode: dom::SubresourceCacheMode,
    /// Candidate HTTP(S) referrer URL for subresource loads (`<img>`, classic
    /// `<script>`, `<link rel=stylesheet>`), or `None` when omitted.
    pub referrer: Option<String>,
    /// Snapshotted request-level referrer policy for subresource loads.
    pub referrer_policy: protocol::network::ReferrerPolicy,
    /// Whether `ResourceRequest::upgrade_if_insecure` must be set so `net`
    /// upgrades subsequent insecure HTTP redirect hops.
    pub upgrade_if_insecure: bool,
    /// What the document's `performance` says asked for it; none for a
    /// load it doesn't tell of.
    pub resource_initiator: Option<dom::ResourceInitiator>,
    /// Whether nothing of the document is rendered until it has come.
    pub render_blocking: bool,
}

/// The frame a document's load goes from, as an engine finds it for the
/// DOM's queued loads (`send_image_fetches`, `send_script_fetches`): the
/// frame, its token (DevTools' name for it) and its document.
pub type LoadFrame = (crate::FrameId, Option<String>, Option<dom::NodeRoot>);

/// Where a load `document` asked for comes from, as its host sends it
/// (`send_image_fetches`, `send_script_fetches`): through the document's
/// loader (the frame's document's, `frame_document`, for one that has none:
/// an initial `about:blank` whose iframe went), named for DevTools by
/// `frame_token`, the document's URL and who asked (`initiator`: the
/// script's stack, the line the parser made the element at, a stylesheet,
/// an importing module); and the origin the request is from (HTML's
/// "create a potential-CORS request": `null` for an opaque one, none for
/// no document).
pub(crate) fn load_origin(
    dom: &dom::Dom,
    document: dom::NodeId,
    frame_token: Option<String>,
    frame_document: Option<&dom::NodeRoot>,
    initiator: &dom::LoadInitiator,
) -> (FetchOrigin, Option<String>) {
    let (loader, document_url, request_origin, parser_line, cache_mode, asker) = dom.read(|cx| {
        let node = cx.node_by_id(document);
        let asker = match initiator {
            dom::LoadInitiator::Element(element) => cx
                .node_by_id(*element)
                .map_or(dom::ResourceInitiator::Other, |at| cx.element_initiator(at)),
            dom::LoadInitiator::Stylesheet(_) => dom::ResourceInitiator::Css,
            // A script, which `send_script_fetches` says it is.
            dom::LoadInitiator::Script(_)
            | dom::LoadInitiator::Import(_)
            | dom::LoadInitiator::Other => dom::ResourceInitiator::Other,
        };
        let node_origin = node.and_then(|node| crate::origin(cx, node));
        let loader = node
            .and_then(|node| cx.document_loader(node))
            .filter(|entry| entry.loader != 0)
            .or_else(|| {
                let origin_doc = cx.origin_document(node?);
                cx.document_loader(origin_doc)
                    .filter(|entry| entry.loader != 0)
            })
            .or_else(|| {
                let fallback = frame_document?.get(cx.gc);
                let fallback_origin = crate::origin(cx, fallback);
                // Opaque initiators ("null") may borrow a tuple loader (the
                // browser downgrades them to an opaque context), whereas a
                // tuple-origin document must never borrow a different-origin
                // loader (same-site cross-origin detached documents share a
                // process with the root frame).
                let compatible = match (&node_origin, &fallback_origin) {
                    (None | Some(url::Origin::Opaque(_)), _) => true,
                    (Some(a), Some(b)) => a == b,
                    _ => false,
                };
                compatible
                    .then(|| cx.document_loader(fallback))
                    .flatten()
                    .filter(|entry| entry.loader != 0)
            });
        let parser_line = match initiator {
            dom::LoadInitiator::Element(element) => cx
                .node_by_id(*element)
                .and_then(|element| cx.take_parser_load_line(element)),
            _ => None,
        };
        (
            loader,
            node.and_then(|node| cx.document_url(node))
                .map(|url| url.to_str().to_string()),
            node.map(|_| match &node_origin {
                Some(origin @ url::Origin::Tuple(..)) => origin.ascii_serialization(),
                _ => "null".to_owned(),
            }),
            parser_line,
            node.map(|node| cx.subresource_cache_mode(node))
                .unwrap_or_default(),
            asker,
        )
    });
    let stack = match initiator {
        dom::LoadInitiator::Element(element) => {
            dom.take_request_stack(dom::StackAsker::Element(*element))
        }
        dom::LoadInitiator::Script(stack) => Some(stack.clone()),
        _ => None,
    };
    let origin = FetchOrigin {
        loader,
        frame_token,
        document_url,
        stack,
        parser_line,
        stylesheet: match initiator {
            dom::LoadInitiator::Stylesheet(url) => Some(url.clone()),
            _ => None,
        },
        importer: match initiator {
            dom::LoadInitiator::Import(url) => Some(url.clone()),
            _ => None,
        },
        cache_mode,
        referrer: None,
        referrer_policy: protocol::network::ReferrerPolicy::Default,
        upgrade_if_insecure: false,
        resource_initiator: Some(asker),
        render_blocking: false,
    };
    (origin, request_origin)
}

/// What an engine is made with, as its host's settings say.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EngineSettings {
    /// Web tests (content_shell's `--run-web-tests`): each window has a
    /// `testRunner`, which `reportHarnessResults` reports to the host
    /// (`ScriptEngine::take_harness_results`).
    pub web_tests: bool,
}

/// A wasm script to run (a component): its bytes and the URL it came from.
#[derive(Debug, Clone, Copy)]
pub struct WasmScript<'a> {
    pub bytes: &'a [u8],
    pub url: &'a str,
}

/// A classic script to run: its text, the URL it came from (an inline
/// one's is its document's), its base URL, the line its text starts on
/// (1-based), which error positions count from, whether its errors are
/// muted, and its fetch options.
#[derive(Debug, Clone, Copy)]
pub struct ClassicScript<'a> {
    pub source: &'a str,
    pub url: &'a str,
    /// What an `import()` in it resolves against: an inline one's is its
    /// document's base URL as it was prepared (HTML's "prepare the script
    /// element": a `<base>` counts, an `about:srcdoc` document's is its
    /// parent's); `None`, its URL (an external one's response's).
    pub base_url: Option<&'a str>,
    pub line: u32,
    /// Its errors are muted (HTML's "muted errors": another origin's,
    /// fetched `no-cors`): what it throws is reported as `Script error.`.
    pub muted: bool,
    /// Its fetch options' credentials mode is include (its `crossorigin`
    /// is `use-credentials`; else same-origin): what an `import()` in it
    /// fetches with.
    pub use_credentials: bool,
    /// Its fetch options' referrer policy (`<script referrerpolicy>`, or
    /// `Default` to inherit the document's / worker's policy): what an
    /// `import()` in it fetches with.
    pub referrer_policy: dom::ReferrerPolicy,
    /// Its fetch options' cryptographic nonce (empty for none) and parser
    /// metadata (`script_fetch_metadata`): what an `import()` in it carries
    /// for its document's Content Security Policy.
    pub nonce: &'a str,
    pub parser_inserted: bool,
}

/// One page (tab / browsing context group's top-level navigable chain)
/// inside a [`ScriptEngine`], corresponding to Blink's `blink::Page`.
/// Allocated by the engine's own sequence counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageId(pub u64);

/// Zero-allocation borrowed handle to one local root inside a [`ScriptEngine`]
/// (corresponding to Blink's `WebFrameWidgetImpl` + local root `LocalFrameView`).
/// Obtained through [`ScriptEngine::local_root`]; groups all local-root-scoped
/// layout, input, rendering update, sink/host, and DevTools operations.
pub struct EngineLocalRoot<'a> {
    engine: &'a mut dyn ScriptEngine,
    root: crate::FrameId,
}

impl<'a> EngineLocalRoot<'a> {
    /// This local root's frame identifier.
    pub fn frame_id(&self) -> crate::FrameId {
        self.root
    }

    /// Sets or replaces this local root's layout.
    pub fn set_layout(&mut self, layout: Box<dyn FrameLayout>) {
        self.engine.local_root_set_layout(self.root, layout);
    }

    /// Borrows the DOM and this local root's layout.
    pub fn dom_and_layout(&mut self) -> (&mut Dom, Option<&mut dyn FrameLayout>) {
        self.engine.local_root_dom_and_layout(self.root)
    }

    /// Consumes this handle, returning a borrow of the DOM and this local
    /// root's layout tied directly to the engine's lifetime `'a`.
    pub fn into_dom_and_layout(self) -> (&'a mut Dom, Option<&'a mut dyn FrameLayout>) {
        self.engine.local_root_dom_and_layout(self.root)
    }

    /// Takes this local root's layout back out.
    pub fn take_layout(&mut self) -> Option<Box<dyn FrameLayout>> {
        self.engine.local_root_take_layout(self.root)
    }

    /// Binds per-local-root host services (`FrameClient`, `LoadSink`,
    /// `InputMonitor`). Only `Some` fields replace existing bindings.
    pub fn bind_hosts(&mut self, hosts: LocalRootHostBundle) {
        self.engine.local_root_bind_hosts(self.root, hosts);
    }

    /// Mouse input on this local root's subtree.
    pub fn handle_mouse(&mut self, input: &MouseInput) -> crate::CursorKeyword {
        self.engine.local_root_handle_mouse(self.root, input)
    }

    /// Recomputes hover/boundary state under the last mouse position for this
    /// local root.
    pub fn recompute_under_mouse(&mut self) -> Option<crate::CursorKeyword> {
        self.engine.local_root_recompute_under_mouse(self.root)
    }

    /// Pointer left this local root's viewport: dispatches `mouseout`/
    /// `mouseleave` and clears `:hover` and cached pointer position.
    pub fn mouse_leave(&mut self) {
        self.engine.local_root_mouse_leave(self.root);
    }

    /// Wheel input on this local root's subtree.
    pub fn handle_wheel(&mut self, input: &WheelInput) -> bool {
        self.engine.local_root_handle_wheel(self.root, input)
    }

    /// Key input on this local root's subtree.
    pub fn handle_key(&mut self, input: &KeyInput) -> EngineKeyResult {
        self.engine.local_root_handle_key(self.root, input)
    }

    /// Plain-text clipboard delivery for a validated `Paste` shortcut
    /// (`RendererMsg::DeliverClipboardPaste`).
    pub fn handle_clipboard_paste(&mut self, text: Option<&str>) {
        self.engine
            .local_root_handle_clipboard_paste(self.root, text);
    }

    /// OS IME preedit update (`InputEvent::ImePreedit`).
    pub fn handle_ime_preedit(&mut self, text: &str, cursor: Option<(u32, u32)>) {
        self.engine
            .local_root_handle_ime_preedit(self.root, text, cursor);
    }

    /// OS IME commit (`InputEvent::ImeCommit`).
    pub fn handle_ime_commit(&mut self, text: &str) {
        self.engine.local_root_handle_ime_commit(self.root, text);
    }

    /// Unconsumed keyboard scroll bubbled from a cross-process child `<iframe>`.
    pub fn handle_bubbled_key_scroll(
        &mut self,
        source: crate::RemoteFrameToken,
        key: crate::KeyScrollKey,
        shift: bool,
    ) -> bool {
        self.engine
            .local_root_handle_bubbled_key_scroll(self.root, source, key, shift)
    }

    /// Browser-driven sequential focus traversal (`RendererMsg::AdvanceFocus`).
    pub fn advance_focus(
        &mut self,
        from: crate::AdvanceFocusFrom,
        reverse: bool,
    ) -> AdvanceFocusResult {
        self.engine
            .local_root_advance_focus(self.root, from, reverse)
    }

    /// Updates how the tab's authoritative focused frame relates to this local
    /// root (`RendererMsg::SetFocusedFrame`), firing blur/focus events as
    /// needed.
    pub fn set_focused_frame(&mut self, target: crate::FocusedFrameTarget) {
        self.engine.local_root_set_focused_frame(self.root, target);
    }

    /// Clears document selections across every frame in this local root
    /// (`RendererMsg::ClearSelection`).
    pub fn clear_selection(&mut self) {
        self.engine.local_root_clear_selection(self.root);
    }

    /// Whether an active selection drag in this local root currently needs
    /// periodic drag-autoscroll ticks (pointer outside a scrollable ancestor
    /// or viewport that can still scroll).
    pub fn needs_drag_autoscroll(&mut self) -> bool {
        self.engine.local_root_needs_drag_autoscroll(self.root)
    }

    /// Performs one 50 ms drag-selection autoscroll tick in this local root,
    /// returning `true` when any scroller moved.
    pub fn tick_drag_autoscroll(&mut self) -> bool {
        self.engine.local_root_tick_drag_autoscroll(self.root)
    }

    /// Silently initializes this local root's freshly committed top document
    /// to `target` without firing transition focus/blur events.
    pub fn init_focused_frame(&mut self, target: crate::FocusedFrameTarget) {
        self.engine.local_root_init_focused_frame(self.root, target);
    }

    /// Whether this local root's top document currently owns local focus
    /// (`FocusedFrameState::Local`).
    pub fn is_locally_focused(&mut self) -> bool {
        self.engine.local_root_is_locally_focused(self.root)
    }

    /// Popup menu closed for a `<select>` in this local root.
    pub fn popup_menu_closed(&mut self, select: NodeId, result: crate::PopupResult) {
        self.engine
            .local_root_popup_menu_closed(self.root, select, result);
    }

    /// Begins a rendering update for this local root's frame subtree.
    pub fn begin_rendering_update(&mut self) {
        self.engine.local_root_begin_rendering_update(self.root);
    }

    /// Ends this local root's rendering update.
    pub fn end_rendering_update(&mut self) {
        self.engine.local_root_end_rendering_update(self.root);
    }

    /// Frames in this local root's subtree, in shadow-including tree order.
    pub fn frames_in_tree_order(&mut self) -> Vec<crate::FrameId> {
        self.engine.local_root_frames_in_tree_order(self.root)
    }

    /// Frames in this local root's subtree, in creation order.
    pub fn frames(&mut self) -> Vec<crate::FrameId> {
        self.engine.local_root_frames(self.root)
    }

    /// Documents in this local root's subtree, in tree order.
    pub fn documents_in_tree_order(&mut self) -> Vec<NodeId> {
        self.engine.local_root_documents_in_tree_order(self.root)
    }

    /// Whether any frame in this local root has animation frame callbacks.
    pub fn has_animation_frames(&mut self) -> bool {
        self.engine.local_root_has_animation_frames(self.root)
    }

    /// Whether any frame in this local root has animations wanting frames.
    pub fn animations_want_frames(&mut self) -> bool {
        self.engine.local_root_animations_want_frames(self.root)
    }

    /// Runs animation frame callbacks for this local root's subtree.
    pub fn run_animation_frames(&mut self, frame_time: Instant) {
        self.engine
            .local_root_run_animation_frames(self.root, frame_time);
    }

    /// Flushes autofocus candidates for this local root's document.
    pub fn flush_autofocus_candidates(&mut self) {
        self.engine.local_root_flush_autofocus_candidates(self.root);
    }

    /// Runs HTML focus fixup across this local root's subtree.
    pub fn run_focus_fixup(&mut self) {
        self.engine.local_root_run_focus_fixup(self.root);
    }

    /// Reports this local root's title to its frame client if it changed.
    pub fn tell_title(&mut self) {
        self.engine.local_root_tell_title(self.root);
    }

    /// Whether child frames in this local root changed since last asked.
    pub fn take_frames_changed(&mut self) -> bool {
        self.engine.local_root_take_frames_changed(self.root)
    }

    /// Sends queued image fetches for this local root's subtree.
    pub fn send_image_fetches(&mut self) {
        self.engine.local_root_send_image_fetches(self.root);
    }

    /// Sends queued script fetches for this local root's subtree.
    pub fn send_script_fetches(&mut self) {
        self.engine.local_root_send_script_fetches(self.root);
    }

    /// Sends queued stylesheet fetches for this local root's subtree.
    pub fn send_sheet_fetches(&mut self) {
        self.engine.local_root_send_sheet_fetches(self.root);
    }

    /// Attaches a DevTools session to this local root's inspector context group.
    pub fn devtools_attach(&mut self, session: String, send: DevToolsSend, state: Option<&[u8]>) {
        self.engine
            .local_root_devtools_attach(self.root, session, send, state);
    }

    /// Borrows a [`DevToolsPage`] initially showing this local root.
    pub fn devtools_page(&mut self) -> Box<dyn DevToolsPage + '_> {
        self.engine.local_root_devtools_page(self.root)
    }

    /// Consumes this handle into a [`DevToolsPage`] tied to lifetime `'a`.
    pub fn into_devtools_page(self) -> Box<dyn DevToolsPage + 'a> {
        self.engine.local_root_devtools_page(self.root)
    }

    /// This local root's V8 inspector context group id, if the engine has one.
    pub fn context_group(&mut self) -> Option<i32> {
        self.engine.local_root_context_group(self.root)
    }

    /// This local root's active document, if one has been created.
    pub fn document(&mut self) -> Option<NodeRoot> {
        self.engine.local_root_document(self.root)
    }

    /// What `testRunner.reportHarnessResults` was given from this local root
    /// since last asked (web tests only).
    pub fn take_harness_results(&mut self) -> Option<String> {
        self.engine.local_root_take_harness_results(self.root)
    }
}

/// The DOM's script engine for a renderer process: manages pages ([`PageId`])
/// and local roots ([`EngineLocalRoot`], each a browsing-context subtree by
/// `FrameId`), each frame holding one active document and window at a time;
/// its documents' parsers' host too (the parser constructs custom elements
/// through it).
pub trait ScriptEngine: ParserHost {
    /// The DOM the engine's documents are in, as long as the engine is
    /// borrowed (none of its calls runs meanwhile): the parser builds a
    /// document in it.
    fn dom_mut(&mut self) -> &mut Dom;

    /// Creates a new page (`blink::Page`) inside this engine.
    fn create_page(&mut self) -> PageId;

    /// Closes `page`, releasing its page-level state (including session
    /// history). All local roots belonging to `page` should be destroyed
    /// first.
    fn close_page(&mut self, page: PageId);

    /// Creates a new local root frame belonging to `page`, identified by the
    /// browser's `local_token` (for IPC) and `devtools_token` (for DevTools),
    /// allocating a fresh inspector context group where supported.
    fn create_local_root(
        &mut self,
        page: PageId,
        local_token: crate::LocalFrameToken,
        devtools_token: crate::DevToolsFrameToken,
    ) -> crate::FrameId;

    /// Configures main-frame vs subframe local-root metadata (`is_main_frame`,
    /// remote parent proxy, and initial replicated state) on a freshly created
    /// local root. `replaces` is the frame's proxy in this engine, which the
    /// local root takes the place of as its first document commits (its
    /// place among its parent's children, and its window's global proxy).
    fn configure_local_root(
        &mut self,
        root: crate::FrameId,
        is_main_frame: bool,
        parent: Option<crate::RemoteFrameToken>,
        replication: crate::FrameReplicationState,
        replaces: Option<crate::RemoteFrameToken>,
    );

    /// Whether local root `root` represents the tab's top-level main frame
    /// (as opposed to an out-of-process subframe local root).
    fn is_main_frame_root(&mut self, root: crate::FrameId) -> bool;

    /// Creates a `RemoteFrame` proxy for an ancestor or sibling frame hosted
    /// in another renderer process (Blink's `WebRemoteFrame::Create*`).
    fn create_remote_frame(&mut self, init: RemoteFrameInit);

    /// Swaps an existing local child frame `frame` in place to a `RemoteFrame`
    /// proxy `remote`, preserving its owner `<iframe>` DOM element, unloading
    /// and discarding the old local subtree (without reporting `DidDetachFrame`
    /// back to the browser), and removing its child layout view. Returns the
    /// replaced local `FrameId` when found.
    fn swap_local_to_remote(
        &mut self,
        frame: crate::LocalFrameToken,
        remote: crate::RemoteFrameToken,
        replication: crate::FrameReplicationState,
    ) -> Option<crate::FrameId>;

    /// Swaps a `RemoteFrame` proxy `remote` attached to an `<iframe>` in place
    /// back into a fresh local child frame with browser-assigned `new_local`
    /// and `devtools_token` (without reporting `DidCreateChildFrame` back to
    /// the browser). Returns the new local `FrameId` when found.
    fn swap_remote_to_local(
        &mut self,
        remote: crate::RemoteFrameToken,
        new_local: crate::LocalFrameToken,
        devtools_token: crate::DevToolsFrameToken,
        sandbox: protocol::sandbox::SandboxFlags,
    ) -> Option<crate::FrameId>;

    /// Deletes the `RemoteFrame` proxy `remote` (clearing any owner element's
    /// remote flag without reporting `DidDetachFrame`). Returns whether `remote`
    /// existed.
    fn delete_remote_frame(&mut self, remote: crate::RemoteFrameToken) -> bool;

    /// Updates replicated state (`name`, `origin`, `sandbox`) on `remote` and
    /// clears its crashed marker. Returns whether `remote` existed.
    fn update_replication_state(
        &mut self,
        remote: crate::RemoteFrameToken,
        replication: crate::FrameReplicationState,
    ) -> bool;

    /// Marks `remote` as crashed (clearing its embedded surface) so the owner
    /// iframe knows its child process died. Returns whether `remote` existed.
    fn child_frame_crashed(&mut self, remote: crate::RemoteFrameToken) -> bool;

    /// A message from a window of another process (`source`, the proxy
    /// here of its frame; none if that is no more) of `source_origin`, for
    /// frame `target`'s window (Blink's `LocalFrame::PostMessageEvent`):
    /// a task of that window's posted message task source, unless the
    /// window isn't of `target_origin` (none: any) any more. Returns
    /// whether `target` is a frame here.
    fn post_message_event(
        &mut self,
        target: crate::LocalFrameToken,
        source: Option<crate::RemoteFrameToken>,
        source_origin: String,
        target_origin: Option<String>,
        message: TransferableMessage,
    ) -> bool;

    /// The browser says `remote`'s frame is loading, or no longer
    /// (`RemoteFrame::DidStartLoading`, `DidStopLoading`): while it is, the
    /// document its `<iframe>` is in doesn't fire `load`; once it isn't,
    /// that document may have loaded (its `load` queued here). Returns
    /// whether `remote` existed.
    fn set_remote_frame_loading(&mut self, remote: crate::RemoteFrameToken, loading: bool) -> bool;

    /// `remote`'s frame fired its window's `load` in its own process: its
    /// `<iframe>` fires `load` (`RemoteFrame::DispatchLoadEventForFrameOwner`).
    /// Returns whether `remote` existed.
    fn dispatch_remote_frame_load(&mut self, remote: crate::RemoteFrameToken) -> bool;

    /// Updates the Viz [`protocol::viz::SurfaceId`] embedded for `remote`.
    /// Setting `Some(_)` also clears any crashed marker on `remote`. Returns
    /// whether `remote` existed.
    fn set_remote_frame_surface(
        &mut self,
        remote: crate::RemoteFrameToken,
        surface_id: Option<protocol::viz::SurfaceId>,
    ) -> bool;

    /// Attached `RemoteFrame` proxies owned by `<iframe>` elements inside local
    /// root `root`.
    fn remote_frames_of_local_root(&mut self, root: crate::FrameId) -> Vec<RemoteFrameAttachment>;

    /// Returns a snapshot of `remote`, if present in the engine.
    fn remote_frame_info(&mut self, remote: crate::RemoteFrameToken) -> Option<RemoteFrameInfo>;

    /// Returns the `RemoteFrameToken` currently hosted by `<iframe>` `owner`,
    /// if any.
    fn remote_frame_of_owner(&mut self, owner: NodeId) -> Option<crate::RemoteFrameToken>;

    /// Destroys local root `root` and its entire child frame subtree:
    /// discards their documents, clears the local root's inspector context
    /// group, drops its hosts/sinks, and returns its layout (if installed)
    /// so the caller can drop it cleanly.
    fn destroy_local_root(&mut self, root: crate::FrameId) -> Option<Box<dyn FrameLayout>>;

    /// `destroy_local_root` for a main frame whose document goes to another
    /// process while windows here still reach it (Blink's `Frame::Swap` of
    /// a local main frame for a `RemoteFrame`, as `Unload` asks with a
    /// proxy's token): its browsing context's global proxy stays the same
    /// object, the window of the proxy `init` describes, and the windows
    /// whose `opener` it was have that one as theirs. None
    /// for a root with no document, which stays.
    fn swap_local_root_to_remote(
        &mut self,
        root: crate::FrameId,
        init: RemoteFrameInit,
    ) -> Option<Box<dyn FrameLayout>>;

    /// Binds process- and main-thread-level host services (`CommonThreadHosts`,
    /// `StorageHost`, `CookieHost`, `PortBridge`, user agent). Only `Some`
    /// fields replace existing bindings; engines that do not support a service
    /// drop it.
    fn bind_thread_hosts(&mut self, hosts: MainThreadHostBundle);

    /// Binds per-local-root host services (`FrameClient`, `LoadSink`,
    /// `InputMonitor`) onto local root `root`. Only `Some` fields replace
    /// existing bindings.
    fn local_root_bind_hosts(&mut self, root: crate::FrameId, hosts: LocalRootHostBundle);

    /// What converts the engine's messages for the bridge: none for an
    /// engine whose ports don't leave the process.
    fn message_codec(&self) -> Option<std::sync::Arc<dyn MessageCodec>> {
        None
    }

    /// Script opened local root `root`'s page, as the browser tells of a
    /// main frame whose document came to this process (Blink's
    /// `Page::SetOpenedByDOM`): its window is one script may close.
    fn set_opened_by_script(&mut self, root: crate::FrameId);

    /// Of the page whose main frame is proxy `remote`: whether script
    /// opened it, and its session history's length, as the browser tells
    /// (what a remote window's `close()` decides by).
    fn set_remote_page_state(
        &mut self,
        remote: crate::RemoteFrameToken,
        opened_by_script: bool,
        history_length: u32,
    );

    /// The frame that opened `frame`'s browsing context is `opener` now, as
    /// the browser tells (Blink's `Frame::SetOpener`; none: it has none, or
    /// was disowned), both named as this engine knows them: a local root
    /// (its window's `opener` once its first document commits, or at once
    /// if one has) or a proxy.
    fn set_frame_opener(&mut self, frame: crate::FrameToken, opener: Option<crate::FrameToken>);

    /// Sets `frame`'s one permitted sandboxed navigator (HTML's auxiliary
    /// top-level browsing context permission, unaffected by `opener = null`).
    fn set_frame_permitted_sandboxed_navigator(
        &mut self,
        frame: crate::FrameToken,
        navigator: Option<crate::FrameToken>,
    );

    /// Whether `root` is a currently live local root in this engine.
    fn has_local_root(&mut self, root: crate::FrameId) -> bool;

    /// The local root owning `frame` (`Some(frame)` when `frame` is itself a
    /// local root, or its local-root ancestor for a child iframe).
    fn local_root_of(&mut self, frame: crate::FrameId) -> Option<crate::FrameId>;

    /// The [`PageId`] owning `frame` (local root or child frame).
    fn page_of(&mut self, frame: crate::FrameId) -> Option<PageId>;

    /// Coerces `self` to `&mut dyn ScriptEngine` for [`Self::local_root`].
    fn as_engine_mut(&mut self) -> &mut dyn ScriptEngine;

    /// Returns a zero-allocation [`EngineLocalRoot`] handle for `root`, or
    /// `None` if `root` is not a live local root.
    fn local_root(&mut self, root: crate::FrameId) -> Option<EngineLocalRoot<'_>> {
        if self.has_local_root(root) {
            Some(EngineLocalRoot {
                engine: self.as_engine_mut(),
                root,
            })
        } else {
            None
        }
    }

    /// Sets or replaces local root `root`'s layout.
    fn local_root_set_layout(&mut self, root: crate::FrameId, layout: Box<dyn FrameLayout>);

    /// Borrows the DOM and local root `root`'s layout.
    fn local_root_dom_and_layout(
        &mut self,
        root: crate::FrameId,
    ) -> (&mut Dom, Option<&mut dyn FrameLayout>);

    /// Takes local root `root`'s layout back out.
    fn local_root_take_layout(&mut self, root: crate::FrameId) -> Option<Box<dyn FrameLayout>>;

    /// Frame `frame`'s instance token (local root or child frame), which the
    /// browser names it by; none for one the engine doesn't have.
    fn frame_token(&mut self, frame: crate::FrameId) -> Option<crate::LocalFrameToken>;

    /// Frame `frame`'s stable DevTools token (local root or child frame).
    fn frame_devtools_token(&mut self, frame: crate::FrameId) -> Option<crate::DevToolsFrameToken>;

    /// The frame (local root or child) whose instance token is `token`, if
    /// the engine has it.
    fn frame_of_token(&mut self, token: crate::LocalFrameToken) -> Option<crate::FrameId>;

    /// The frame that shows `document` now, if one does.
    fn frame_of_document(&mut self, document: dom::NodeId) -> Option<crate::FrameId>;

    /// Child frame `frame`'s parent and iframe; none for the top-level
    /// frame, or one the engine doesn't have.
    fn frame_parent(&mut self, frame: crate::FrameId) -> Option<(crate::FrameId, NodeRoot)>;

    /// The child frames of `frame`, in the order they were made.
    fn child_frames(&mut self, frame: crate::FrameId) -> Vec<crate::FrameId>;

    /// `frame`'s document's navigation timing is `timing` (the network's
    /// half, which the browser told at the commit; times since its window's
    /// time origin): what `performance`'s navigation entry and
    /// `performance.timing` read, the document's own times marked on it as
    /// its events fire. Nothing for a frame that went.
    fn set_navigation_timing(&mut self, frame: crate::FrameId, timing: dom::NavigationTiming);

    /// Pushes batched renderer `WebFontStore` rule-sync and status deltas into
    /// active `document.fonts` sets and settles any pending `FontFace.loaded`
    /// promises. No-op in engines that do not expose CSS Font Loading.
    fn apply_font_loading_updates(&mut self, updates: crate::FontLoadingUpdates);

    /// `frame`'s document's body has all come, after it committed: its
    /// navigation timing's `responseEnd` (since its window's time origin)
    /// and body sizes, which only the end tells (`Cx::
    /// navigation_body_ended`). Nothing for a frame that went.
    fn navigation_body_ended(
        &mut self,
        frame: crate::FrameId,
        response_end: f64,
        encoded_body_size: u64,
        decoded_body_size: u64,
    );

    /// `frame`'s new active document: a new realm whose global is a new
    /// window of a new HTML document at `url` (it replaces the one before;
    /// a child frame's is its iframe's content document), its time origin
    /// `time_origin` (the navigation's start): the document, loading, for
    /// the parser to fill. None for a frame that went. One no host says
    /// more of: not sandboxed, its origin its URL's (an `about:` or
    /// `javascript:` child frame's, its iframe's document's), a secure
    /// context by its URL.
    fn create_window(
        &mut self,
        frame: crate::FrameId,
        url: &str,
        time_origin: Instant,
    ) -> Option<NodeRoot> {
        self.create_sandboxed_window(
            frame,
            url,
            time_origin,
            protocol::sandbox::SandboxFlags::NONE,
            false,
            crate::is_url_potentially_trustworthy(url),
            true,
            None,
        )
    }

    /// `create_window`, the document as its host committed it, before it
    /// is parsed or any of its script runs: sandboxed by `flags`, its realm
    /// with the cross-origin isolated capability or not, and what that
    /// lets the realm have. Its origin is decided here, once
    /// (`commit_document`): a new opaque one with the origin flag (so it
    /// takes no initial `about:blank`'s window: HTML keeps that window for
    /// a document of its origin alone); else `origin_source`'s, the
    /// document its host says it has its origin from (HTML's: an
    /// `about:blank` its initiator navigated it to), whose agent cluster's
    /// keying it has too; else as `create_window` says. An engine whose
    /// realms have their own say (V8's security tokens, its windows, its
    /// conditional features) has them follow.
    #[expect(
        clippy::too_many_arguments,
        reason = "forwards flat browser commit flags into window realm creation"
    )]
    fn create_sandboxed_window(
        &mut self,
        frame: crate::FrameId,
        url: &str,
        time_origin: Instant,
        flags: protocol::sandbox::SandboxFlags,
        cross_origin_isolated: bool,
        is_secure_context: bool,
        origin_agent_cluster: bool,
        origin_source: Option<&NodeRoot>,
    ) -> Option<NodeRoot>;

    /// `frame`'s navigation to another document on its way, booked as the
    /// frame client sent it (`NavigationRequest`); none by default (an
    /// engine with no frames to navigate).
    fn navigation(&mut self, frame: crate::FrameId) -> Option<crate::NavigationRequest> {
        let _ = frame;
        None
    }

    /// `frame`'s navigation to a `javascript:` URL booked on it
    /// (`FrameClient::commit_here`), taken as its host commits its empty
    /// document: none if another navigation took its place. None by
    /// default.
    fn take_commit_here(&mut self, frame: crate::FrameId) -> Option<url::Url> {
        let _ = frame;
        None
    }

    /// `frame`'s navigation `begin_id` (none: whichever it has) taken, as
    /// the browser commits or drops it: none if it has another (one asked
    /// for since takes its place). None by default.
    fn take_navigation(
        &mut self,
        frame: crate::FrameId,
        begin_id: Option<u64>,
    ) -> Option<crate::NavigationRequest> {
        let _ = (frame, begin_id);
        None
    }

    /// The loading of `frame`'s document (`DocumentLoader`), the frame's:
    /// none for a frame gone, or a document the host loads no body of.
    fn document_loader(&mut self, frame: crate::FrameId) -> Option<&mut crate::DocumentLoader>;

    /// `frame`'s document's loading is `loader` from now on (its document
    /// just made, `create_window`): it goes with the frame, or its next
    /// document.
    fn set_document_loader(&mut self, frame: crate::FrameId, loader: crate::DocumentLoader);

    /// The response to the fetch numbered `id` came (`Err`: a network
    /// error), as a task of its own: its promise settled in its window's
    /// realm, a microtask checkpoint after. Whether the fetch was still in
    /// flight.
    fn fetch_response(&mut self, id: u64, response: Result<crate::FetchedResponse, ()>) -> bool;

    /// Releases any per-context 64 KiB keepalive payload quota reserved for
    /// fetch or beacon `id` once its network load finishes, fails, or cancels.
    fn fetch_keepalive_finished(&mut self, id: u64) {
        let _ = id;
    }

    /// Response headers arrived for an active streaming `XMLHttpRequest`
    /// numbered `id`, delivered in its owning window's realm with a microtask
    /// checkpoint. Returns whether an active XHR matched `id`.
    fn xhr_response_head(&mut self, id: u64, head: crate::XhrResponseHead) -> bool {
        let _ = (id, head);
        false
    }

    /// A decoded response body chunk arrived for an active streaming
    /// `XMLHttpRequest` numbered `id`.
    fn xhr_response_chunk(&mut self, id: u64, bytes: &[u8]) -> bool {
        let _ = (id, bytes);
        false
    }

    /// Completion (`ok = true`) or network/CORS failure (`ok = false`) for an
    /// active streaming `XMLHttpRequest` numbered `id`.
    fn xhr_response_complete(&mut self, id: u64, ok: bool) -> bool {
        let _ = (id, ok);
        false
    }

    /// HTML's "run a classic script" in `frame`'s window's realm: what it
    /// throws (a syntax error too) is reported at the window, not
    /// rethrown. No microtask checkpoint: the host performs it.
    fn run_classic_script(&mut self, frame: crate::FrameId, script: &ClassicScript<'_>);

    /// A module script the parser prepared (`Prepared::Module`): its graph
    /// fetched in the realm of the frame showing `document`
    /// (`ScriptHost::start_module_graph`).
    fn start_module_graph(&mut self, document: &dom::NodeRoot, start: crate::ModuleStart);

    /// HTML's "register an import map" for an inline `<script type="importmap">`
    /// prepared in `document` (`Prepared::ImportMap`): parses `source` against
    /// `base_url`, logs non-fatal warnings to the console, reports fatal
    /// `SyntaxError`/`TypeError` at the document's window, or merges the
    /// parsed import map into the window's existing import map. No-op by
    /// default (engines without JS modules, such as wasm documents).
    fn register_import_map(
        &mut self,
        document: &dom::NodeRoot,
        source: &str,
        base_url: Option<&url::Url>,
    ) {
        let _ = (document, source, base_url);
    }

    /// Runs a wasm script in `frame`'s document: instantiated, its `start`
    /// called with the document, done at its first wait. An engine that
    /// runs no wasm (a JS document's) runs none.
    fn run_wasm_script(&mut self, frame: crate::FrameId, script: &WasmScript<'_>) {
        let _ = (frame, script);
    }

    /// A module a realm's module map asked for (a `ScriptFetch` of a
    /// module), fetched (`None`: it failed): its graphs move on, those
    /// fetched told to their pending scripts. Whether it was one.
    fn module_fetched(&mut self, key: u64, response: Option<crate::module::FetchedModule>) -> bool;

    /// The parser's deferred module script `element`, its graph fetched
    /// (`Cx::pending_script_fetched`), its turn come: executed
    /// (`dom_api::run_script_task`), a microtask checkpoint after.
    fn run_ready_script(&mut self, element: &dom::NodeRoot);

    /// HTML's "perform a microtask checkpoint", then its "notify about
    /// rejected promises": an `unhandledrejection` at the window for each
    /// promise rejected with no handler since, logged if not canceled.
    fn perform_microtask_checkpoint(&mut self);

    /// HTML's "the end" of the loading of `frame`'s document at
    /// `readiness` (`dom_api::document_ready`), a microtask checkpoint
    /// after each event it fires.
    fn document_ready(&mut self, frame: crate::FrameId, readiness: DocumentReadiness);

    /// HTML's "unload a document and its descendants" of `frame`'s
    /// document as its frame navigates on (`dom_api::unload_document`,
    /// then the frames below it, as Blink orders them): when its own
    /// `unload` started and ended
    /// (its "unload timing info", the next document's navigation timing's
    /// if they are of one origin); none for an initial `about:blank`, or a
    /// frame the engine doesn't know.
    fn unload_document(&mut self, frame: crate::FrameId) -> Option<(Instant, Instant)>;

    /// HTML's "fire an event named `event_type`" at `target` (a node of a
    /// frame's document, in that frame's realm; neither bubbling nor
    /// cancelable), then a microtask checkpoint: a `<link>`'s `load` or
    /// `error`, an iframe's `load` (`dom::names::event`'s).
    fn fire_event(&mut self, target: &NodeRoot, event_type: dom::NameId);

    /// A `scroll` event at `target` (HTML's run the scroll steps: a
    /// document's, for its viewport, bubbles to its window; an element's
    /// doesn't), in its frame's realm, then a microtask checkpoint; none at
    /// one no longer in its document.
    fn fire_scroll_event(&mut self, target: dom::NodeId);

    /// A `scrollend` event at `target` (CSSOM View / HTML's run the scroll
    /// steps: a document's bubbles to its window and also fires on its
    /// materialized `window.visualViewport`; an element's doesn't bubble), in
    /// its frame's realm, then a microtask checkpoint; none at one no longer
    /// connected to its document.
    fn fire_scrollend_event(&mut self, target: dom::NodeId);

    /// Fires a non-bubbling, non-cancelable `resize` event at `frame`'s
    /// `Window` followed by its materialized `window.visualViewport` (HTML's
    /// "run the resize steps"), then performs a microtask checkpoint.
    fn fire_resize_event(&mut self, frame: crate::FrameId);

    /// Stops loading the local frame subtree identified by `frame` after an
    /// ancestor called `window.stop()` in another process (without notifying
    /// the browser again).
    fn stop_frame_loading(&mut self, frame: crate::LocalFrameToken);

    /// Applies `RendererMsg::EnterFullscreen` on `frame` inside `root`, then
    /// performs a microtask checkpoint.
    fn handle_enter_fullscreen(
        &mut self,
        root: crate::FrameId,
        generation: u64,
        frame: crate::LocalFrameToken,
        target: protocol::renderer::FullscreenEnterTarget,
    ) {
        let _ = (root, generation, frame, target);
    }

    /// Applies `RendererMsg::FullscreenRejected` on `frame` inside `root`, then
    /// performs a microtask checkpoint.
    fn handle_fullscreen_rejected(
        &mut self,
        root: crate::FrameId,
        request_id: u64,
        frame: crate::LocalFrameToken,
    ) {
        let _ = (root, request_id, frame);
    }

    /// Applies `RendererMsg::ExitFullscreen` on `frame` inside `root`, then
    /// performs a microtask checkpoint.
    fn handle_exit_fullscreen(
        &mut self,
        root: crate::FrameId,
        request_id: Option<u64>,
        generation: u64,
        frame: crate::LocalFrameToken,
        clear_all: bool,
    ) {
        let _ = (root, request_id, generation, frame, clear_all);
    }

    /// Runs WHATWG Fullscreen "run the fullscreen steps" for `frame`'s active
    /// document during `BeginMainFrame`, then performs a microtask checkpoint.
    fn run_fullscreen_steps(&mut self, frame: crate::FrameId) {
        let _ = frame;
    }

    /// Applies `RendererMsg::StorageAccessResult` on `frame` inside `root`,
    /// then performs a microtask checkpoint.
    fn handle_storage_access_result(
        &mut self,
        root: crate::FrameId,
        request_id: u64,
        frame: crate::LocalFrameToken,
        granted: bool,
        consume_activation: bool,
    ) {
        let _ = (root, request_id, frame, granted, consume_activation);
    }

    /// Applies `RendererMsg::PermissionStatus`, the answer to `frame`'s
    /// `query_permission` inside `root`, then performs a microtask
    /// checkpoint.
    fn handle_permission_status(
        &mut self,
        root: crate::FrameId,
        request_id: u64,
        frame: crate::LocalFrameToken,
        state: site::PermissionState,
    ) {
        let _ = (root, request_id, frame, state);
    }

    /// Applies `RendererMsg::ClipboardTextWritten`, the answer to `frame`'s
    /// `write_clipboard_text` inside `root`, then performs a microtask
    /// checkpoint.
    fn handle_clipboard_text_written(
        &mut self,
        root: crate::FrameId,
        request_id: u64,
        frame: crate::LocalFrameToken,
        written: bool,
    ) {
        let _ = (root, request_id, frame, written);
    }

    /// Applies `RendererMsg::ClipboardText`, the answer to `frame`'s
    /// `read_clipboard_text` inside `root`, then performs a microtask
    /// checkpoint.
    fn handle_clipboard_text(
        &mut self,
        root: crate::FrameId,
        request_id: u64,
        frame: crate::LocalFrameToken,
        result: protocol::renderer::ClipboardReadResult,
    ) {
        let _ = (root, request_id, frame, result);
    }

    /// Applies `RendererMsg::PermissionChanged`: `frame`'s permission `name`
    /// is `state` now.
    fn handle_permission_changed(
        &mut self,
        frame: crate::LocalFrameToken,
        name: site::PermissionName,
        state: site::PermissionState,
    ) {
        let _ = (frame, name, state);
    }

    /// Whether any frame inside local root `root` has queued `fullscreenchange`
    /// or `fullscreenerror` events awaiting the next `BeginMainFrame`.
    fn has_pending_fullscreen_events(&mut self, root: crate::FrameId) -> bool {
        let _ = root;
        false
    }

    /// Fires a non-bubbling, non-cancelable `change` event at `frame`'s
    /// `window.screen.orientation` when it has already been materialized and
    /// the derived orientation flipped between landscape and portrait, then
    /// performs a microtask checkpoint.
    fn fire_screen_orientation_change(&mut self, frame: crate::FrameId);

    /// The user's mouse `input` on local root `root`'s document
    /// (`EventHandler::handle_mouse`: hit tested in the frame's layout, a
    /// microtask checkpoint after each event), then a microtask
    /// checkpoint: the cursor for what the pointer is over (never `auto`).
    fn local_root_handle_mouse(
        &mut self,
        root: crate::FrameId,
        input: &MouseInput,
    ) -> crate::CursorKeyword;

    /// What the pointer is over in local root `root`, found again where it
    /// last was after a rendering update (`EventHandler::recompute_under_mouse`).
    fn local_root_recompute_under_mouse(
        &mut self,
        root: crate::FrameId,
    ) -> Option<crate::CursorKeyword>;

    /// The pointer left local root `root`'s viewport
    /// (`EventHandler::mouse_leave`): dispatches boundary leave events and
    /// clears hover and cached pointer state.
    fn local_root_mouse_leave(&mut self, root: crate::FrameId);

    /// The user's wheel `input` on local root `root`'s document
    /// (`EventHandler::handle_wheel`), then a microtask checkpoint: whether
    /// nothing canceled its `wheel` event (the host scrolls then).
    fn local_root_handle_wheel(&mut self, root: crate::FrameId, input: &WheelInput) -> bool;

    /// A key going down or up on local root `root`'s document
    /// (`EventHandler::handle_key`), then a microtask checkpoint: what it
    /// left the host to do.
    fn local_root_handle_key(&mut self, root: crate::FrameId, input: &KeyInput) -> EngineKeyResult;

    /// Plain-text clipboard delivery for a validated `Paste` shortcut on local
    /// root `root`. Defaults to a no-op.
    fn local_root_handle_clipboard_paste(&mut self, root: crate::FrameId, text: Option<&str>) {
        let _ = (root, text);
    }

    /// OS IME preedit update on local root `root`. Defaults to a no-op.
    fn local_root_handle_ime_preedit(
        &mut self,
        root: crate::FrameId,
        text: &str,
        cursor: Option<(u32, u32)>,
    ) {
        let _ = (root, text, cursor);
    }

    /// OS IME commit on local root `root`. Defaults to a no-op.
    fn local_root_handle_ime_commit(&mut self, root: crate::FrameId, text: &str) {
        let _ = (root, text);
    }

    /// Unconsumed keyboard scroll bubbled from the cross-process child
    /// `<iframe>` identified by `source` in local root `root`. Returns whether
    /// anything scrolled. Defaults to `false`.
    fn local_root_handle_bubbled_key_scroll(
        &mut self,
        root: crate::FrameId,
        source: crate::RemoteFrameToken,
        key: crate::KeyScrollKey,
        shift: bool,
    ) -> bool {
        let _ = (root, source, key, shift);
        false
    }

    /// Browser-driven sequential focus navigation into or resuming within
    /// local root `root` (`RendererMsg::AdvanceFocus`), then a microtask
    /// checkpoint.
    fn local_root_advance_focus(
        &mut self,
        root: crate::FrameId,
        from: crate::AdvanceFocusFrom,
        reverse: bool,
    ) -> AdvanceFocusResult;

    /// Updates how the tab's focused frame relates to local root `root`
    /// (`RendererMsg::SetFocusedFrame`), firing blur/focus events and a
    /// microtask checkpoint. Nothing by default.
    fn local_root_set_focused_frame(
        &mut self,
        root: crate::FrameId,
        target: crate::FocusedFrameTarget,
    ) {
        let _ = (root, target);
    }

    /// Clears document selections across local root `root`
    /// (`RendererMsg::ClearSelection`). Nothing by default.
    fn local_root_clear_selection(&mut self, root: crate::FrameId) {
        let _ = root;
    }

    /// Whether local root `root` currently has an active drag selection needing
    /// periodic autoscroll ticks. False by default.
    fn local_root_needs_drag_autoscroll(&mut self, root: crate::FrameId) -> bool {
        let _ = root;
        false
    }

    /// Executes one drag-autoscroll tick for local root `root`. False by default.
    fn local_root_tick_drag_autoscroll(&mut self, root: crate::FrameId) -> bool {
        let _ = root;
        false
    }

    /// Silently initializes local root `root`'s freshly committed top document
    /// to `target` without firing transition events. Nothing by default.
    fn local_root_init_focused_frame(
        &mut self,
        root: crate::FrameId,
        target: crate::FocusedFrameTarget,
    ) {
        let _ = (root, target);
    }

    /// Whether local root `root`'s top document is currently in
    /// `FocusedFrameState::Local`. Defaults to `true`.
    fn local_root_is_locally_focused(&mut self, root: crate::FrameId) -> bool {
        let _ = root;
        true
    }

    /// The popup the host showed for `select` (in local root `root`) closed
    /// with `result` (`popup_menu_closed`), then a microtask checkpoint.
    fn local_root_popup_menu_closed(
        &mut self,
        root: crate::FrameId,
        select: NodeId,
        result: crate::PopupResult,
    );

    /// Whether any frame in local root `root`'s subtree has an animation
    /// frame callback: the host asks for a frame.
    fn local_root_has_animation_frames(&mut self, root: crate::FrameId) -> bool;

    /// Whether any frame in local root `root`'s subtree has animations that
    /// run, or events of theirs to send (`dom::Cx::animations_want_frames`).
    fn local_root_animations_want_frames(&mut self, root: crate::FrameId) -> bool;

    /// The frames of local root `root`'s subtree, `root` first, each followed
    /// by its child frames in their iframes' (shadow-including) tree order.
    fn local_root_frames_in_tree_order(&mut self, root: crate::FrameId) -> Vec<crate::FrameId>;

    /// All frames across all local roots in this engine, in creation order
    /// (for isolate-level task / parser lookup without walking DOM trees).
    fn all_frames(&mut self) -> Vec<crate::FrameId>;

    /// The frames of local root `root`'s subtree, in the order they were made
    /// (`root` first), without walking the documents' trees.
    fn local_root_frames(&mut self, root: crate::FrameId) -> Vec<crate::FrameId>;

    /// `local_root_frames_in_tree_order`'s documents.
    fn local_root_documents_in_tree_order(&mut self, root: crate::FrameId) -> Vec<NodeId>;

    /// HTML's "update the rendering" begins for local root `root`'s subtree.
    fn local_root_begin_rendering_update(&mut self, root: crate::FrameId);

    /// Local root `root`'s rendering update is over.
    fn local_root_end_rendering_update(&mut self, root: crate::FrameId);

    /// HTML's "run the animation frame callbacks" of each frame's window in
    /// local root `root`'s subtree in tree order.
    fn local_root_run_animation_frames(&mut self, root: crate::FrameId, frame_time: Instant);

    /// `page` took or lost the system's focus (the browser's `SetFocus`):
    /// kept for each window to come on `page`; fires focus events on `page`'s
    /// local roots, then a microtask checkpoint.
    fn set_page_focused(&mut self, page: PageId, focused: bool);

    /// `page` was hidden or shown (the browser's `WasHidden`, `WasShown`):
    /// kept for each window to come on `page`; each document of `page`'s
    /// local roots fires `visibilitychange` if it changed, then a microtask
    /// checkpoint.
    fn set_page_visible(&mut self, page: PageId, visible: bool);

    /// What WebDriver asks of `frame`'s document
    /// (`dom_api::webdriver`'s `answer`), in an operation:
    /// `NotShown` for a frame that has gone.
    fn webdriver_query(
        &mut self,
        frame: crate::FrameId,
        query: &WebDriverQuery<'_>,
    ) -> Result<WebDriverAnswer, WebDriverQueryError>;

    /// WebDriver's Element Send Keys before its keys, of `frame`'s
    /// document's `element` (`dom_api::webdriver_send_keys`), then a
    /// microtask checkpoint: whether the driver types them.
    fn webdriver_send_keys(
        &mut self,
        frame: crate::FrameId,
        element: NodeId,
        text: &str,
    ) -> Result<bool, WebDriverActionError>;

    /// WebDriver's Element Clear of `frame`'s document's `element`
    /// (`dom_api::webdriver_clear`), then a microtask checkpoint.
    fn webdriver_clear(
        &mut self,
        frame: crate::FrameId,
        element: NodeId,
    ) -> Result<(), WebDriverActionError>;

    /// WebDriver's Execute (Async) Script `id` in `frame`'s realm: `body` a
    /// function body called with `args`; its result, once it settles,
    /// taken with `take_webdriver_results`.
    fn execute_webdriver_script(
        &mut self,
        frame: crate::FrameId,
        id: u64,
        body: &str,
        args: &[WebDriverValue],
        is_async: bool,
    ) -> Result<(), WebDriverScriptError>;

    /// The WebDriver scripts that settled since last asked.
    fn take_webdriver_results(
        &mut self,
    ) -> Vec<(u64, Result<WebDriverValue, WebDriverScriptError>)>;

    /// Get Element Property: `element`'s property `name` as script reads
    /// it, in `frame`'s realm.
    fn webdriver_element_property(
        &mut self,
        frame: crate::FrameId,
        element: NodeId,
        name: &str,
    ) -> Result<WebDriverValue, WebDriverScriptError>;

    /// HTML's "flush autofocus candidates" of local root `root`'s document at
    /// the start of the rendering update (`flush_autofocus_candidates`),
    /// then a microtask checkpoint.
    fn local_root_flush_autofocus_candidates(&mut self, root: crate::FrameId);

    /// HTML's focus fixup of each frame's document in local root `root`'s
    /// subtree in tree order at the rendering update (`focus_fixup`), then a
    /// microtask checkpoint.
    fn local_root_run_focus_fixup(&mut self, root: crate::FrameId);

    /// HTML's "react to environment changes" of `frame`'s document, whose
    /// viewport or device pixel ratio changed
    /// (`react_to_environment_changes`), then a microtask checkpoint.
    fn react_to_environment_changes(&mut self, frame: crate::FrameId);

    /// HTML's "evaluate media queries and report changes" of `frame`'s
    /// document (`report_media_query_changes`), then a microtask
    /// checkpoint.
    fn report_media_query_changes(&mut self, frame: crate::FrameId);

    /// HTML's "update animations and send events" of `frame`'s document,
    /// at `frame_time` (`update_animations`: its timeline's time is the
    /// frame's, as its animation frame callbacks get), then a microtask
    /// checkpoint.
    fn update_animations(
        &mut self,
        frame: crate::FrameId,
        frame_time: std::time::Instant,
    ) -> crate::AnimationsUpdate;

    /// `page`'s session history as the browser has it now: the current
    /// entry's index and how many there are (`history.length`).
    fn set_session_history(&mut self, page: PageId, history: dom::SessionHistory);

    /// The browser's traversal to another entry of `frame`'s document
    /// (`traverse_within_document`): its URL `url`, its history's state
    /// (serialized; none: `null`), scroll restoration mode, and persisted
    /// viewport scroll offset; `committed` called then, before `popstate`
    /// fires (for the host to tell the browser first), scroll restored after
    /// `popstate` and before `hashchange` in a task if the fragment changed.
    /// Whether the frame shows a document with a window.
    fn traverse_within_document(
        &mut self,
        frame: crate::FrameId,
        url: &str,
        state: Option<dom::StoredSerializedValue>,
        manual_scroll_restoration: bool,
        scroll_offset: Option<gfx::PointF>,
        committed: &mut dyn FnMut(),
    ) -> bool;

    /// `frame`'s new document's entry's history state and scroll
    /// restoration mode, as the browser gives them at its commit
    /// (`restore_history`).
    fn restore_history(
        &mut self,
        frame: crate::FrameId,
        state: Option<dom::StoredSerializedValue>,
        manual_scroll_restoration: bool,
    );

    /// The animations of `frame`'s document that the rendering about to be
    /// committed shows start, at its timeline's time
    /// (`dom::Cx::start_pending_animations`). Whether it wants another
    /// frame: some started, or run.
    fn start_pending_animations(&mut self, frame: crate::FrameId) -> bool;

    /// How long until a frame's window's next timer is due (none with no
    /// timer; now with an element task queued).
    fn until_next_timer(&mut self) -> Option<std::time::Duration>;

    /// Runs the DOM's task numbered `number`, the one a token of the
    /// host's scheduler stands for (`Dom::set_task_waker`), in its window's
    /// realm with its microtask checkpoint: if it is still there
    /// (`Cx::task_numbered`), wherever in its queue; its time come, as the
    /// scheduler took it. Whether it ran. Nothing by default: an engine
    /// whose DOM tells no scheduler.
    fn run_dom_task(&mut self, number: u64) -> bool {
        let _ = number;
        false
    }

    /// The messages that came to the windows' enabled ports from other
    /// threads, numbered as the DOM's tasks, each told to the host's
    /// scheduler: the task its port waker posts (`Cx::port_messages_arrived`).
    fn port_messages_arrived(&mut self) {}

    /// Flushes dirty placeholder-linked `OffscreenCanvas` objects owned by the
    /// main thread into their shared placeholder state (`after_task` and
    /// `begin_main_frame`, as `flush` says).
    fn flush_dirty_placeholders(&mut self, flush: PlaceholderFlush) {
        let _ = flush;
    }

    /// What script had its WebGL contexts do since they were sent something goes to the
    /// GPU process, before the frame shows it.
    fn send_webgl_commands(&mut self) {}

    /// So it does at the end of a task (Blink's `DidProcessTask`), and the GPU begins with
    /// what no frame showed.
    fn end_webgl_task(&mut self) {}

    /// Evaluates queued connected `<input pattern>` elements whose document
    /// stylesheets may observe `:valid` / `:invalid` (called before rendering
    /// and after tasks so parser-inserted inputs are up to date).
    fn flush_pending_validity_patterns(&mut self) {}

    /// How long until a guest of the engine's own waits no more (a wasm
    /// guest's wait, which isn't a task of the DOM's); none with none.
    fn until_due_guests(&mut self) -> Option<std::time::Duration> {
        None
    }

    /// Whether a task of the DOM's in the windows was due `ms` or more
    /// before now (the DOM's clock): with nothing in the host's scheduler
    /// for it, its token was lost and it never runs (debug builds check
    /// as the thread is to wait). None by default.
    fn has_dom_task_due_for(&mut self, ms: f64) -> bool {
        let _ = ms;
        false
    }

    /// The guests whose waits are over (`until_due_guests`), run. Whether
    /// one ran.
    fn run_due_guests(&mut self) -> bool {
        false
    }

    /// Whether a frame's window has an idle callback waiting
    /// (`requestIdleCallback`'s); and one it may run in the idle period
    /// running.
    fn has_idle_callbacks(&mut self) -> bool;
    fn has_runnable_idle_callback(&mut self) -> bool;

    /// HTML's "start an idle period" in every frame's window: the host's
    /// scheduler has nothing else to do (Blink's `IdleHelper`).
    fn start_idle_period(&mut self);

    /// One idle callback of the idle period running, ending at `deadline`:
    /// the first window's, in tree order, that may run one
    /// (`dom_api::run_idle_callback`), in its realm, a microtask
    /// checkpoint after it. Whether one ran.
    fn run_idle_callback(&mut self, deadline: std::time::Instant) -> bool;

    /// Delivers an asynchronous IndexedDB reply or notification addressed to
    /// the document scope identified by `scope_id`.
    fn indexed_db_event(&mut self, scope_id: u64, event: crate::AdoptedIdbEvent) {
        let _ = (scope_id, event);
    }

    /// The document scope whose IndexedDB request `id` it is, and what
    /// tells it the request failed ([`crate::indexed_db_request_failure`]);
    /// none if no document waits on `id`.
    fn indexed_db_request_failure(
        &mut self,
        id: u64,
    ) -> Option<(u64, protocol::indexed_db::IdbClientEvent)> {
        let _ = id;
        None
    }

    /// The browser's answer to an `estimate()`'s request `id`
    /// ([`StorageEstimateSink`]; none: it couldn't tell), if a document
    /// still waits for it.
    fn storage_estimate(&mut self, id: u64, estimate: Option<protocol::StorageEstimate>) {
        let _ = (id, estimate);
    }

    /// Whether a document waits for the answer to an `estimate()`'s request
    /// `id`.
    fn awaits_storage_estimate(&mut self, id: u64) -> bool {
        let _ = id;
        false
    }

    /// Delivers a progress or terminal streaming event for remote blob read
    /// `read_id`.
    fn blob_read_event(&mut self, read_id: u64, event: crate::BlobReadEvent) {
        let _ = (read_id, event);
    }

    /// Delivers a chunk or terminal event for pull-driven `fetch()` stream
    /// `stream_id`.
    fn fetch_stream_event(&mut self, stream_id: u64, event: crate::StreamReadEvent) {
        let _ = (stream_id, event);
    }

    /// Delivers the browser-exported blob for `testRunner.createTestRemoteBlob`
    /// request `request_id` (`None` when unknown).
    fn test_blob_acquired(&mut self, request_id: u64, blob: Option<dom::BlobData>) {
        let _ = (request_id, blob);
    }

    /// The browser's news of a change to the `localStorage` area `area`,
    /// which this engine's DOM opened (`dom`'s `storage_area_changed`):
    /// taken into the DOM's copy, `storage` events queued at its windows.
    /// An engine without `localStorage` drops it.
    #[expect(
        clippy::too_many_arguments,
        reason = "forwards StorageAreaChanged fields including coalesced ack count"
    )]
    fn storage_area_changed(
        &mut self,
        area: u64,
        mutation: dom::StorageMutation,
        old_value: Option<String>,
        changed: bool,
        url: String,
        source: Option<u64>,
        acked_pending: u32,
    ) {
        let _ = (
            area,
            mutation,
            old_value,
            changed,
            url,
            source,
            acked_pending,
        );
    }

    /// The browser refused a change this engine's DOM made to the
    /// `localStorage` area `area` (`dom`'s `storage_change_failed`): `key`
    /// is `value` again. An engine without `localStorage` drops it.
    fn storage_change_failed(
        &mut self,
        area: u64,
        key: &str,
        value: Option<String>,
        acked_pending: u32,
    ) {
        let _ = (area, key, value, acked_pending);
    }

    /// Evicts loaded entries in the DOM's list of available images for `origin`,
    /// and the sheets of it that documents keep (invoked on
    /// `Clear-Site-Data: "cache"` / `"*"`).
    fn clear_loaded_for_origin(&mut self, origin: &url::Origin) {
        let _ = origin;
    }

    /// Whether `frame`'s window's resize observers observe anything: the
    /// host's resize observer loop runs for its document only then.
    fn has_resize_observations(&mut self, frame: crate::FrameId) -> bool;

    /// A round of the host's resize observer loop for `frame`'s document,
    /// the frames laid out (`gather_and_broadcast` at `depth`), a
    /// microtask checkpoint after each callback.
    fn gather_and_broadcast_resizes(
        &mut self,
        frame: crate::FrameId,
        depth: usize,
    ) -> crate::ResizeObserverRound;

    /// The resize observer loop's error, at `frame`'s window
    /// (`report_loop_error`).
    fn report_resize_loop_error(&mut self, frame: crate::FrameId);

    /// Runs the engine's platform tasks of `priority` that are ready
    /// (incremental marking steps, GC finalization), from the outermost
    /// loop: whether any ran (the host performs a checkpoint after them).
    fn run_platform_tasks(&mut self, priority: PlatformTaskPriority) -> bool;

    /// What stops the script the engine runs, from any thread, until its
    /// stack has unwound (V8's `TerminateExecution`): a renderer's owner's
    /// in its own process, as machopo ends while a page's script runs on.
    fn terminator(&mut self) -> Box<dyn Fn() + Send>;

    /// The images the DOM queued to fetch in local root `root`'s subtree,
    /// sent now through its load sink (`send_image_fetches`). Nothing by
    /// default.
    fn local_root_send_image_fetches(&mut self, root: crate::FrameId) {
        let _ = root;
    }

    /// The scripts the DOM queued to fetch in local root `root`'s subtree,
    /// sent now through its load sink (`send_script_fetches`). Nothing by
    /// default.
    fn local_root_send_script_fetches(&mut self, root: crate::FrameId) {
        let _ = root;
    }

    /// The sheets of the `<link>`s of local root `root`'s subtree not asked
    /// for yet, asked for now through its load sink (`send_sheet_fetches`).
    /// Nothing by default.
    fn local_root_send_sheet_fetches(&mut self, root: crate::FrameId) {
        let _ = root;
    }

    /// Local root `root`'s document's title told to its frame client if it
    /// changed since it was last told (`document_loader::tell_title`).
    /// Nothing by default.
    fn local_root_tell_title(&mut self, root: crate::FrameId) {
        let _ = root;
    }

    /// `frame`'s document reached `event` of HTML's "the end": its title,
    /// then `event`, told to its local root's frame client
    /// (`FrameClient::document_lifecycle`), for a frame the browser named.
    /// Nothing by default.
    fn tell_lifecycle(&mut self, frame: crate::FrameId, event: DocumentLifecycle) {
        let _ = (frame, event);
    }

    /// Whether a child frame in local root `root`'s subtree was made or went
    /// since the last ask.
    fn local_root_take_frames_changed(&mut self, root: crate::FrameId) -> bool;

    /// What `testRunner.reportHarnessResults` was given since the last
    /// ask, if anything (web tests only).
    fn take_harness_results(&mut self) -> Option<String>;

    /// `take_harness_results`, of local root `root`: each tab's results stay
    /// isolated when multiple pages share one renderer.
    fn local_root_take_harness_results(&mut self, root: crate::FrameId) -> Option<String> {
        let _ = root;
        self.take_harness_results()
    }

    /// Local root `root`'s active document now, if one has been created.
    fn local_root_document(&mut self, root: crate::FrameId) -> Option<NodeRoot>;

    /// Sets `frame`'s active window's browsing context name (`window.name`)
    /// from the browser's `CommitNavigation.frame_name` (when committing the
    /// first document in a new renderer after a process swap).
    fn set_frame_name(&mut self, frame: crate::FrameId, name: &str);

    /// `message` from the worker numbered `id`: a task of its `Worker`'s
    /// realm, a `message` event at the `Worker` as it runs. Nothing if the
    /// `Worker` was terminated.
    fn worker_message(&mut self, id: u64, message: dom::SerializedMessage) {
        let _ = (id, message);
    }

    /// What the worker numbered `id` threw and its global didn't cancel: an
    /// `error` event at its `Worker`, reported at its realm's global if not
    /// canceled (`worker_error`).
    fn worker_error(&mut self, id: u64, error: &crate::WorkerError) {
        let _ = (id, error);
    }

    /// The worker numbered `id` closed itself (`close()`): its `Worker`
    /// gets nothing more of it (what it posted before still comes, in its
    /// tasks' turn), and isn't kept alive by it any more.
    fn worker_closed(&mut self, id: u64) {
        let _ = id;
    }

    /// The script of the worker numbered `id` couldn't be had (HTML's "run
    /// a worker": an `error` event at its `Worker`, which gets nothing more
    /// of it).
    fn worker_script_failed(&mut self, id: u64) {
        let _ = id;
    }

    /// `violations` of the Content Security Policy of the realm that made
    /// the worker numbered `id`, found at a redirect of its script (by the
    /// browser, which follows them): told as of its `Worker`'s realm's
    /// document. Nothing if the `Worker` is gone.
    fn worker_csp_violations(&mut self, id: u64, violations: Vec<site::csp::Violation>) {
        let _ = (id, violations);
    }

    /// Loads of the script of the worker numbered `id`, or of its graph's
    /// static imports, ended: for the `performance` of its `Worker`'s realm,
    /// before what the worker does after them is heard of. Nothing if the
    /// `Worker` is gone.
    fn worker_loads_ended(&mut self, id: u64, loads: Vec<dom::EndedLoad>) {
        let _ = (id, loads);
    }

    /// A `SharedWorker` connection numbered `id` failed (fetch, MIME, COEP,
    /// options mismatch, or top-level script parse error): dispatches a plain
    /// trusted `error` `Event` at the `SharedWorker` client object.
    fn shared_worker_error(&mut self, id: u64) {
        let _ = id;
    }

    /// `violations` of the Content Security Policy of the document whose
    /// `SharedWorker` client object numbered `id` made the worker, found at
    /// a redirect of its script (by the browser): told as of that
    /// document. Nothing if the object is gone.
    fn shared_worker_csp_violations(&mut self, id: u64, violations: Vec<site::csp::Violation>) {
        let _ = (id, violations);
    }

    /// Whether the host is waiting for its next task (`idle`) or in one,
    /// though not in script, for DevTools' `Profiler` to tell the two
    /// apart (`(idle)`, `(program)`), as Blink tells V8's inspector around
    /// each task. Not while script runs.
    fn set_idle(&mut self, idle: bool);

    /// A DevTools session of the browser's `session` for local root `root`'s
    /// context group, whose answers and events go to `send`, as JSON (V8's
    /// inspector answers `Runtime`, `Debugger`...); going on from `state`,
    /// what [`Self::devtools_state`] gave, if given.
    fn local_root_devtools_attach(
        &mut self,
        root: crate::FrameId,
        session: String,
        send: DevToolsSend,
        state: Option<&[u8]>,
    );

    /// What the browser's `session` has on in the engine's inspector, for
    /// another engine to go on from; none for an engine with no inspector,
    /// or a session it hasn't.
    fn devtools_state(&self, session: &str) -> Option<Vec<u8>> {
        let _ = session;
        None
    }

    /// The browser's `session` has gone (none of the engine's: nothing).
    fn devtools_detach(&mut self, session: &str);

    /// Hands `message`, a DevTools command of the browser's `session` as
    /// JSON, to the engine's inspector, as a task of its own: it may run
    /// page script (`Runtime.evaluate`), a microtask checkpoint after it.
    /// Whether the session is the engine's.
    fn dispatch_devtools_message(&mut self, session: &str, message: &str) -> bool;

    /// Gives the engine the host's DevTools queue, which its inspector
    /// takes from while script is on the stack: while script is paused (a
    /// breakpoint), and when a message is to interrupt script (Blink's
    /// `InspectorTaskRunner`). What the queue is to call, from any thread,
    /// when one is to interrupt it. Once, before any script runs.
    fn set_devtools_queue(&mut self, queue: Box<dyn DevToolsQueue>) -> DevToolsInterrupter;

    /// Whether DevTools wants the stacks of the script that asks for loads
    /// (`requests`: `Network.setAttachDebugStack`) and of the script whose
    /// iframe makes a frame (`frames`: `Page.frameAttached`'s): the engine
    /// captures them as script asks, for the host to take with the loads
    /// (`Dom::take_request_stack`, `LoadInitiator::Script`), as Blink's
    /// `InspectorNetworkAgent` captures `CaptureSourceLocation` (as
    /// `Runtime.StackTrace` JSON, with its async parents). An engine
    /// without an inspector captures none.
    fn set_stacks_wanted(&mut self, requests: bool, frames: bool);

    /// The page as the host's DevTools agents read it (`DevToolsPage`),
    /// initially showing local root `root`, while script doesn't run.
    fn local_root_devtools_page(&mut self, root: crate::FrameId) -> Box<dyn DevToolsPage + '_>;

    /// Local root `root`'s inspector context group id, if the engine has one.
    fn local_root_context_group(&mut self, _root: crate::FrameId) -> Option<i32> {
        None
    }
}

/// What a dedicated worker's global is made with (Blink's
/// `GlobalScopeCreationParams`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerGlobalParams {
    /// Its URL: its script's response's.
    pub url: url::Url,
    pub origin: url::Origin,
    pub name: String,
    /// Its time origin: when its page made it (`new Worker()`), as
    /// Blink's `WorkerThread` takes the time as it is made.
    pub time_origin: std::time::Instant,
    /// The browser's user agent string, and whether automation controls it
    /// (its `navigator`'s, as a window's are the host's: `Dom::set_agent`).
    pub user_agent: String,
    pub webdriver: bool,
    /// The languages the user reads: its `navigator`'s, as a window's.
    pub accept_languages: dom::AcceptLanguages,
    /// A module worker's (`type: "module"`): `importScripts()` throws.
    pub module: bool,
    /// Its realm has the cross-origin isolated capability: its owner's (a
    /// dedicated worker's agent cluster is its owner's), but for a worker
    /// of a `data:` URL (HTML's "run a worker").
    pub cross_origin_isolated: bool,
    /// Whether this worker's realm is a secure context (W3C Secure Contexts).
    pub is_secure_context: bool,
    /// Whether this worker's realm prohibits mixed security contexts.
    pub prohibits_mixed_security_contexts: bool,
    /// Effective `block-all-mixed-content` / `upgrade-insecure-requests` policy.
    pub insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
    /// Its agent cluster: its owner's, whatever its own origin.
    pub agent_cluster: dom::AgentCluster,
    /// This worker global scope's resolved policy container referrer policy
    /// (propagated as `owner_referrer_policy` to nested dedicated module
    /// workers).
    pub referrer_policy: dom::ReferrerPolicy,
    /// This worker global scope's Content Security Policies, of its policy
    /// container: its script's response's, or its owner's for a script of
    /// a local scheme.
    pub content_security_policies: std::sync::Arc<[site::csp::Policy]>,
}

/// Outcome of running a worker's classic main script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptRunOutcome {
    /// Compiled and evaluated (including when evaluation threw a runtime
    /// exception, which was already reported at the worker global scope).
    Ran,
    /// Failed to compile (e.g. top-level syntax error or static `import` in a
    /// classic script). Nothing ran or was reported at the global scope.
    ParseError,
}

/// A worker's engine, on the worker's thread (Blink's
/// `WorkerOrWorkletScriptController`, of the worker's global): its realm,
/// whose global is a dedicated or shared worker's global, and what runs its
/// script and its tasks. The worker's thread's loop drives it, as a frame's
/// drives a `ScriptEngine`, one task at a time.
pub trait WorkerEngine {
    /// Binds worker-thread host services (`CommonThreadHosts` and optional
    /// canvas helper layout). Only `Some` fields replace existing bindings.
    fn bind_hosts(&mut self, hosts: WorkerHostBundle);

    /// Tears down the worker's execution context atomically: aborts active
    /// `WebSocket`, `EventSource`, and `BroadcastChannel` transports, clears
    /// IndexedDB scope roots, drops transferred stream ports, and cancels
    /// pending remote blob and streaming fetch reads. Idempotent.
    fn teardown(&mut self);

    /// Its realm, made: its global a worker's global of `params`,
    /// what it sends to its host going to `host`.
    fn create_global(&mut self, params: WorkerGlobalParams, host: Box<dyn crate::WorkerGlobalHost>);

    /// Runs its classic script (its main script's), what it throws reported
    /// at its global (HTML's "run a classic script"); a microtask
    /// checkpoint after. Returns [`ScriptRunOutcome::ParseError`] if it didn't
    /// compile: nothing ran or was reported (HTML's "run a worker" then fires
    /// a plain `error` event at its client object(s)).
    fn run_classic_script(&mut self, script: &ClassicScript<'_>) -> ScriptRunOutcome;

    /// A message from its `Worker`: a task of its global's, a `message` at
    /// it as it runs.
    fn post_message(&mut self, message: dom::SerializedMessage);

    /// A new client connected to this `SharedWorker`: fires a trusted
    /// `connect` `MessageEvent` with a fresh unstarted `MessagePort` wrapping
    /// `port`, followed by a microtask checkpoint.
    fn dispatch_connect(&mut self, port: dom::PortEnd) {
        let _ = port;
    }

    /// The response to its `fetch()` numbered `id` (`Err` a network
    /// error), in a task of its own: its promise settled, a microtask
    /// checkpoint after. Nothing if it was aborted.
    fn fetch_response(&mut self, id: u64, response: Result<crate::FetchedResponse, ()>);

    /// Releases any per-context 64 KiB keepalive payload quota reserved for
    /// worker fetch `id` once its network load finishes, fails, or cancels.
    fn fetch_keepalive_finished(&mut self, id: u64) {
        let _ = id;
    }

    /// Response headers arrived for an active streaming `XMLHttpRequest`
    /// numbered `id` in this worker global.
    fn xhr_response_head(&mut self, id: u64, head: crate::XhrResponseHead) {
        let _ = (id, head);
    }

    /// A decoded response body chunk arrived for an active streaming
    /// `XMLHttpRequest` numbered `id` in this worker global.
    fn xhr_response_chunk(&mut self, id: u64, bytes: &[u8]) {
        let _ = (id, bytes);
    }

    /// Completion (`ok = true`) or failure (`ok = false`) for an active
    /// streaming `XMLHttpRequest` numbered `id` in this worker global.
    fn xhr_response_complete(&mut self, id: u64, ok: bool) {
        let _ = (id, ok);
    }

    /// Delivers an asynchronous IndexedDB reply or notification to this worker
    /// global scope.
    fn indexed_db_event(&mut self, event: crate::AdoptedIdbEvent) {
        let _ = event;
    }

    /// What tells the worker its IndexedDB request `id` failed
    /// ([`crate::indexed_db_request_failure`]); none if it doesn't wait on
    /// `id`.
    fn indexed_db_request_failure(
        &mut self,
        id: u64,
    ) -> Option<protocol::indexed_db::IdbClientEvent> {
        let _ = id;
        None
    }

    /// The browser's answer to an `estimate()`'s request `id`
    /// ([`StorageEstimateSink`]; none: it couldn't tell).
    fn storage_estimate(&mut self, id: u64, estimate: Option<protocol::StorageEstimate>) {
        let _ = (id, estimate);
    }

    /// Whether the worker waits for the answer to an `estimate()`'s request
    /// `id`.
    fn awaits_storage_estimate(&mut self, id: u64) -> bool {
        let _ = id;
        false
    }

    /// Delivers a progress or terminal streaming event for remote blob read
    /// `read_id` on this worker thread.
    fn blob_read_event(&mut self, read_id: u64, event: crate::BlobReadEvent) {
        let _ = (read_id, event);
    }

    /// Delivers a chunk or terminal event for pull-driven `fetch()` stream
    /// `stream_id` on this worker thread.
    fn fetch_stream_event(&mut self, stream_id: u64, event: crate::StreamReadEvent) {
        let _ = (stream_id, event);
    }

    /// Delivers the browser-exported blob for worker
    /// `testRunner.createTestRemoteBlob` request `request_id`.
    fn test_blob_acquired(&mut self, request_id: u64, blob: Option<dom::BlobData>) {
        let _ = (request_id, blob);
    }

    /// Runs its engine's platform tasks of `priority` that are due (V8's
    /// foreground tasks), from its outermost loop: whether any ran. None
    /// by default.
    fn run_platform_tasks(&mut self, priority: PlatformTaskPriority) -> bool {
        let _ = priority;
        false
    }

    /// Delivers the off-thread result of the worker's `SubtleCrypto` job `id`.
    fn crypto_ready(&mut self, id: u64, outcome: dom::CryptoOutcome);

    /// Delivers a browser-originated Reporting API report to this worker's
    /// `ReportingObserver`s.
    fn deliver_report(&mut self, report: &protocol::reporting::WireDeliveredReport) {
        let _ = report;
    }

    /// Enqueues an inbound `WebSocket` event onto the worker's execution context.
    fn queue_websocket_event(&mut self, socket_id: u64, event: dom::WebSocketEvent) -> bool;

    /// Delivers `EventSource` response headers onto the worker's DOM.
    fn event_source_response_head(
        &mut self,
        connection_id: u64,
        head: protocol::network::ResponseHead,
    ) -> bool;

    /// Delivers a streamed `EventSource` body chunk onto the worker's DOM.
    fn event_source_chunk(&mut self, connection_id: u64, bytes: &[u8]) -> bool;

    /// Delivers `EventSource` completion (EOF or error) onto the worker's DOM.
    fn event_source_complete(
        &mut self,
        connection_id: u64,
        error: Option<protocol::network::NetError>,
    );

    /// Enqueues an inbound `BroadcastChannel` delivery onto the worker's
    /// execution context.
    fn queue_broadcast_channel_delivery(
        &mut self,
        channel_id: u64,
        origin: String,
        payload: std::sync::Arc<dom::BroadcastMessageData>,
    ) -> bool;

    /// Runs the DOM task numbered `number` alone, wherever it is in its
    /// queue (a token of its thread's scheduler's), with its microtask
    /// checkpoint: whether it ran (none if it has gone: cancelled, or run).
    fn run_dom_task(&mut self, number: u64) -> bool;

    /// Numbers the messages its ports got from other threads, each a token
    /// to its thread's scheduler: the task its port waker posts
    /// (`dom::Cx::port_messages_arrived`).
    fn port_messages_arrived(&mut self);

    /// Whether a task of its DOM's was due `ms` or more before now (the
    /// DOM's clock, `dom::Cx::has_task_due_by`): with nothing in its
    /// thread's scheduler for it, its token was lost and it never runs
    /// (debug builds check as the thread is to wait).
    fn has_dom_task_due_for(&mut self, ms: f64) -> bool;

    /// What stops its script from another thread (V8's
    /// `TerminateExecution`): `Worker.terminate()`'s.
    fn terminator(&mut self) -> Box<dyn Fn() + Send>;

    /// What `testRunner.reportHarnessResults` was given since the last
    /// ask, if anything (web tests only).
    fn take_harness_results(&mut self) -> Option<String>;

    /// `message` from the worker it made numbered `id`
    /// (`ScriptEngine::worker_message`'s).
    fn worker_message(&mut self, id: u64, message: dom::SerializedMessage) {
        let _ = (id, message);
    }

    /// What the worker it made numbered `id` threw
    /// (`ScriptEngine::worker_error`'s).
    fn worker_error(&mut self, id: u64, error: &crate::WorkerError) {
        let _ = (id, error);
    }

    /// The worker it made numbered `id` closed itself
    /// (`ScriptEngine::worker_closed`'s).
    fn worker_closed(&mut self, id: u64) {
        let _ = id;
    }

    /// The script of the worker it made numbered `id` couldn't be had
    /// (`ScriptEngine::worker_script_failed`'s).
    fn worker_script_failed(&mut self, id: u64) {
        let _ = id;
    }

    /// What its policies found at a redirect of the script of the worker it
    /// made numbered `id` (`ScriptEngine::worker_csp_violations`'s).
    fn worker_csp_violations(&mut self, id: u64, violations: Vec<site::csp::Violation>) {
        let _ = (id, violations);
    }

    /// What loads of the worker it made numbered `id` ended
    /// (`ScriptEngine::worker_loads_ended`'s).
    fn worker_loads_ended(&mut self, id: u64, loads: Vec<dom::EndedLoad>) {
        let _ = (id, loads);
    }

    /// Loads of its global's ended: for its `performance`, before script hears
    /// that they did.
    fn loads_ended(&mut self, loads: Vec<dom::EndedLoad>) {
        let _ = loads;
    }

    /// Whether the policies of its global let its request for `asked`, a
    /// `destination`'s, follow a redirect to `url`, each that refuses it
    /// told as of its global (`dom::Cx::csp_allows_redirect`): its
    /// thread's loads' redirects, which its thread follows.
    fn csp_allows_redirect(
        &mut self,
        destination: site::csp::RequestDestination,
        asked: &str,
        url: &str,
    ) -> bool {
        let _ = (destination, asked, url);
        true
    }

    /// Like [`Self::csp_allows_redirect`], passing `pre_upgrade_url` when
    /// `net::url_loader` upgraded the redirect target for
    /// `upgrade-insecure-requests` (W3C UIR §3.4).
    fn csp_allows_redirect_with_pre_upgrade(
        &mut self,
        destination: site::csp::RequestDestination,
        asked: &str,
        url: &str,
        pre_upgrade_url: Option<&str>,
    ) -> bool {
        let _ = pre_upgrade_url;
        self.csp_allows_redirect(destination, asked, url)
    }

    /// Whether Mixed Content Level 2 lets the worker follow a redirect from
    /// `asked` to `url`, logging a security console error (and reporting
    /// `block-all-mixed-content` CSP violations with `asked`) when blocked.
    fn mixed_content_allows_redirect(
        &mut self,
        kind: site::mixed_content::ResourceKind,
        asked: &str,
        url: &str,
    ) -> bool {
        let _ = (kind, asked, url);
        true
    }

    /// `violations` of the policies of its global that the browser found
    /// at a redirect it followed of the `EventSource` on `connection_id`
    /// (`dom::Dom::report_event_source_csp_violations`).
    fn event_source_csp_violations(
        &mut self,
        connection_id: u64,
        violations: Vec<site::csp::Violation>,
    ) {
        let _ = (connection_id, violations);
    }

    /// The messages for its console its DOM has since the last ask, in
    /// order (`dom::Dom::take_console_notes`): what its thread prints.
    fn take_console_notes(&mut self) -> Vec<dom::ConsoleNote> {
        Vec::new()
    }

    /// Drains any pending CSP violation reports queued by the worker's DOM
    /// without sending network traffic, preventing unbounded accumulation on
    /// long-lived workers until worker CSP reporting delivery is implemented.
    fn drain_pending_csp_reports(&mut self) {}

    /// A module worker's script graph (HTML's "fetch a module worker
    /// script graph"): its root its main script, fetched (by the browser)
    /// as `url`, its descendants through its host
    /// (`WorkerGlobalHost::start_module_fetch`) with `credentials`. What
    /// became of it, if it is done now: `Some(true)` run (evaluated, a
    /// microtask checkpoint after), `Some(false)` a module failed to fetch
    /// or parse (HTML's "run a worker": an `error` at its `Worker`, and it
    /// runs no more); none: its modules are yet to come (`module_fetched`).
    fn run_module_graph(
        &mut self,
        url: &url::Url,
        root: crate::module::FetchedModule,
        credentials: dom::ScriptCors,
    ) -> Option<bool> {
        let _ = (url, root, credentials);
        Some(false)
    }

    /// A module its realm asked for (`WorkerGlobalHost::start_module_fetch`'s
    /// `id`), fetched (none: it failed): its graphs move on, an `import()`'s
    /// settled, in a task of its own. What became of its module worker's
    /// graph, as `run_module_graph`'s, if it is done now.
    fn module_fetched(
        &mut self,
        id: u64,
        response: Option<crate::module::FetchedModule>,
    ) -> Option<bool> {
        let _ = (id, response);
        None
    }

    /// Delivers the encoded bytes (`None` on failure) for the worker's
    /// `convertToBlob()` call numbered `id`.
    fn canvas_encoded(&mut self, id: u64, file: Option<Vec<u8>>) {
        let _ = (id, file);
    }

    /// Delivers the decoded/resized `ImageBitmapData` (`None` on failure) for
    /// the worker's `createImageBitmap()` job numbered `id`.
    fn image_bitmap_ready(&mut self, id: u64, bitmap: Option<dom::ImageBitmapData>) {
        let _ = (id, bitmap);
    }

    /// Whether any live placeholder-linked `OffscreenCanvas` owned by this
    /// worker has uncommitted changes waiting for the next `BeginFrame`.
    fn has_dirty_placeholders(&mut self) -> bool {
        false
    }

    /// Flushes dirty placeholder-linked `OffscreenCanvas` objects owned by the
    /// worker on `BeginFrame` (after animation frame callbacks) and before
    /// closing.
    fn flush_dirty_placeholders(&mut self) {}

    /// What script had its WebGL contexts do in a task goes to the GPU process: at its end,
    /// as `ScriptEngine::end_webgl_task`.
    fn end_webgl_task(&mut self) {}

    /// There is news of its WebGL contexts (`Cx::webgl_news`).
    fn webgl_news(&mut self) {}

    /// The GPU process lost canvases that it drew: those of them that are this worker's
    /// lose their contexts (`Cx::lose_offscreen_contexts`).
    fn canvases_lost(&mut self) {}

    /// Lets go of the bitmaps that no 2D context has any more, at a task's end
    /// (`FrameLayout::release_canvases`).
    fn release_canvases(&mut self) {}

    /// Whether it is to skip a frame, as the GPU is behind (`Cx::is_webgl_behind`).
    fn is_webgl_behind(&mut self) -> bool {
        false
    }

    /// Whether this worker's global has queued `requestAnimationFrame`
    /// callbacks awaiting a `BeginFrame`.
    fn has_animation_frames(&mut self) -> bool {
        false
    }

    /// Runs this worker's queued `requestAnimationFrame` callbacks at
    /// `frame_time` (Blink's `WorkerAnimationFrameProvider::BeginFrame`), each
    /// followed by a microtask checkpoint and uncaught exception reporting.
    fn run_animation_frames(&mut self, frame_time: Instant) {
        let _ = frame_time;
    }
}

/// Where a DevTools session's answers and events go, as JSON
/// ([`ScriptEngine::devtools_attach`]): an answer with what the session has
/// on in the engine's inspector as it answers (as
/// [`ScriptEngine::devtools_state`] says it), for the browser to have before
/// the answer, an event with nothing.
pub type DevToolsSend = Box<dyn Fn(String, Option<Vec<u8>>)>;

/// What has the engine's thread take the DevTools messages that are to
/// interrupt script, called from any thread
/// ([`ScriptEngine::set_devtools_queue`]).
pub type DevToolsInterrupter = Box<dyn Fn() + Send + Sync>;

/// What the browser asked of the page's DevTools sessions, in order, as
/// the host's DevTools queue holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DevToolsQueued {
    /// A session attached, going on from `state` if it had one in the
    /// tab's renderer before (`RendererMsg::DevToolsAttach`).
    Attach {
        session: String,
        state: Option<protocol::renderer::DevToolsSessionState>,
    },
    Detach(String),
    Message {
        session: String,
        message: String,
    },
    /// The host is to end.
    Quit,
    /// The host has a frame to draw (a main frame, a frame asked for),
    /// which runs no script: drawn while script is paused
    /// ([`DevToolsQueue::render`]). Never queued: `next` says it.
    Render,
}

/// The host's DevTools queue, as an engine's inspector takes from it while
/// script is on the stack ([`ScriptEngine::set_devtools_queue`]).
pub trait DevToolsQueue {
    /// The next, waiting for one.
    fn next(&self) -> DevToolsQueued;
    /// The messages that are to interrupt script, `(session, message)`,
    /// taken out in order: those before any other kind.
    fn take_interrupting(&self) -> Vec<(String, String)>;
    /// Puts `queued` back first, in order: what waits for the pause to
    /// end.
    fn put_back(&self, queued: Vec<DevToolsQueued>);
    /// Answers `message`, a command of `session`'s, if the host does
    /// itself (its agents'), even while script is paused: whether it did.
    /// The engine's inspector takes the others. `page` is what the engine
    /// lends meanwhile.
    fn answer_here(&self, session: &str, message: &str, page: &mut dyn DevToolsPage) -> bool;
    /// Script paused: the host tells its sessions what it did up to there
    /// (the DOM's changes), before the pause takes the first message.
    fn paused(&self, page: &mut dyn DevToolsPage);
    /// Script runs again after a pause ([`DevToolsQueue::paused`]).
    fn resumed(&self) {}
    /// Script paused waits for the next: what the last command changed
    /// (script the console ran) is told, and drawn at the next frame.
    fn waiting(&self, page: &mut dyn DevToolsPage);
    /// Script paused: the host draws the frame `next` said it has
    /// ([`DevToolsQueued::Render`]) with the page as it is.
    fn render(&self, page: &mut dyn DevToolsPage);
    /// The engine's inspector took a command of `session`'s while script
    /// was paused or running: `state` is what the session has on in it now
    /// ([`ScriptEngine::devtools_state`]), for the host to tell the browser
    /// if it changed.
    fn dispatched(&self, session: &str, state: Vec<u8>) {
        let _ = (session, state);
    }
}

/// The page as an engine lends it to its host's DevTools agents, as they
/// answer a command, script paused or not (Blink's agents answer from a
/// pause's nested loop with the whole page): its DOM, the top-level
/// frame's layout, and what its inspector knows of script's objects.
pub trait DevToolsPage {
    /// The local root currently shown by `dom_and_layout` (initially the
    /// paused local root during a breakpoint, or the root passed to
    /// `EngineLocalRoot::devtools_page`).
    fn root(&self) -> crate::FrameId;
    /// Switches which local root's layout `dom_and_layout` lends, restoring
    /// the previously lent layout first so another local root can be
    /// inspected or rendered while one local root is paused at a breakpoint.
    fn show_root(&mut self, root: crate::FrameId);
    /// The DOM, and the shown local root's layout unless an operation that
    /// called the paused script holds it.
    fn dom_and_layout(&mut self) -> (&mut Dom, Option<&mut dyn FrameLayout>);
    fn dom(&mut self) -> &mut Dom {
        self.dom_and_layout().0
    }
    fn objects(&mut self) -> &mut dyn DevToolsObjects;
}

/// What a host's DevTools agents ask of an engine's inspector about
/// script's objects, for the browser's session `session` (Blink's
/// `ResolveNode`, `NodeForRemoteObjectId`, `addInspectedObject` and
/// `EventListenersInfoForTarget`). An engine with no inspector has none of
/// them.
pub trait DevToolsObjects {
    /// `node`'s object in its frame's realm, as a `Runtime.RemoteObject`
    /// (JSON) in the object `group`: none if no frame shows its document.
    fn resolve_node(&mut self, session: &str, node: NodeId, group: &str) -> Option<String>;
    /// The node `object_id` is the object of; the error to answer with if
    /// it is none.
    fn node_of_object(&mut self, session: &str, object_id: &str) -> Result<NodeId, String>;
    /// `node` is what the console's `$0` is from now on.
    fn inspect_node(&mut self, session: &str, node: NodeId);
    /// The listeners on the target `object_id` is (and, a node, on those
    /// below it `depth` levels down; -1 all, through frames and shadow
    /// trees if `pierce`, text of white space alone left out unless
    /// `include_whitespace`), as `DOMDebugger.EventListener`s (JSON);
    /// the error to answer with if `object_id` is no object.
    fn event_listeners(
        &mut self,
        session: &str,
        object_id: &str,
        depth: i64,
        pierce: bool,
        include_whitespace: bool,
    ) -> Result<String, String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_origin_never_borrows_cross_origin_fallback_loader() {
        let mut dom = dom::Dom::new();
        let (root_doc, root_id, cross_origin_id, same_origin_id, opaque_id) = dom.mutate(|cx| {
            let root = cx.create_document(true);
            cx.set_document_url(root, "https://a.example/");
            cx.set_document_loader(
                root,
                dom::DocumentLoader {
                    loader: 11,
                    navigation: Some(1),
                },
            );

            let cross = cx.create_document(true);
            cx.set_document_url(cross, "https://sub.a.example/detached");

            let same = cx.create_document(true);
            cx.set_document_url(same, "https://a.example/detached");

            let opaque = cx.create_document(true);
            cx.set_document_url(opaque, "about:blank");

            (
                cx.root(root),
                cx.node_id(root),
                cx.node_id(cross),
                cx.node_id(same),
                cx.node_id(opaque),
            )
        });

        let initiator = dom::LoadInitiator::Other;
        // Root document uses its own loader.
        let (root_origin, root_req_origin) =
            load_origin(&dom, root_id, None, Some(&root_doc), &initiator);
        assert_eq!(root_origin.loader.map(|l| l.loader), Some(11));
        assert_eq!(root_req_origin.as_deref(), Some("https://a.example"));

        // Same-site cross-origin detached document must NOT borrow root's loader.
        let (cross_origin, cross_req_origin) =
            load_origin(&dom, cross_origin_id, None, Some(&root_doc), &initiator);
        assert_eq!(cross_origin.loader, None);
        assert_eq!(cross_req_origin.as_deref(), Some("https://sub.a.example"));

        // Same-origin detached document may borrow root's loader.
        let (same_origin, same_req_origin) =
            load_origin(&dom, same_origin_id, None, Some(&root_doc), &initiator);
        assert_eq!(same_origin.loader.map(|l| l.loader), Some(11));
        assert_eq!(same_req_origin.as_deref(), Some("https://a.example"));

        // Opaque detached document ("null") may borrow a tuple loader (browser downgrades it).
        let (opaque_origin, opaque_req_origin) =
            load_origin(&dom, opaque_id, None, Some(&root_doc), &initiator);
        assert_eq!(opaque_origin.loader.map(|l| l.loader), Some(11));
        assert_eq!(opaque_req_origin.as_deref(), Some("null"));
    }
}
