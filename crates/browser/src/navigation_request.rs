//! A frame's navigation on its way (Chromium's `NavigationRequest`): its
//! load, and how its document commits once it is in. Its frame's node holds
//! it (`FrameTreeNode::navigation_request_`), so it goes with the frame.

use std::sync::Arc;

use bytes::Bytes;
use ipc::data_pipe::Consumer;
use net::LoadHandle;
use protocol::network::{CompletionStatus, NetError, NetErrorCode, ResponseHead};
use protocol::{FrameToken, LocalFrameToken};

use crate::cross_origin_opener_policy::CrossOriginOpenerPolicyStatus;
use crate::origin_bound::RedirectChain;
use protocol::renderer::{FrameLoadTiming, RendererMsg};
use protocol::request::Responder;
use renderer::RendererSender;

use crate::frame_tree::FrameTreeNodeId;
use crate::render_process_host::{CommitParams, LoadCompleter, RendererId};

/// The document of a frame that is told what a navigation's check of its
/// policies found (Chromium's `RenderFrameHostCSPContext`: the parent's
/// for `frame-src`, the initiator's for `form-action`), through the local
/// root it is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CspReporter {
    pub(crate) renderer: RendererId,
    pub(crate) local_root: LocalFrameToken,
    pub(crate) frame: LocalFrameToken,
    /// A frame of the navigating tab's: its node, and which document it
    /// showed as the navigation started (`FrameTree::document_sequence`),
    /// the one told, and only while it still shows it. None for one of
    /// another tab's, told whatever it shows by then (Chromium finds the
    /// initiator's document by its `DocumentToken`, and tells none once it
    /// has gone).
    pub(crate) document: Option<(FrameTreeNodeId, u64)>,
}

/// What a navigation is asked of as it starts and at each redirect
/// (Chromium's `NavigationRequest::CheckCSPDirectives`): `check`, of the
/// policies of the document `reporter` tells, as they were as it started.
#[derive(Debug, Clone)]
pub(crate) struct NavigationCsp {
    pub(crate) check: site::csp::NavigationCheck,
    pub(crate) policies: Arc<[site::csp::Policy]>,
    /// The origin of the document told: what it may know of where a
    /// redirect led (`violations_of_navigation`'s `receiver`).
    pub(crate) receiver: url::Origin,
    /// None if none could be found to tell: the check is still asked,
    /// what it finds told to no one (Chromium's `RenderFrameHostCSPContext`
    /// of a frame that has gone).
    pub(crate) reporter: Option<CspReporter>,
}

/// Top-level or new-window form submission from a context that prohibits
/// mixed security contexts, kept across redirects so any insecure endpoint
/// emits a security console warning on the initiator.
#[derive(Debug, Clone)]
pub(crate) struct MixedFormCheck {
    pub(crate) initiator_url: String,
    pub(crate) reporter: Option<CspReporter>,
}

/// Which renderer asked for a navigation (`BeginNavigation`), the token
/// (`Local` or `Remote`) that renderer used for the target frame, its own
/// number for it (`begin_id`, the renderer's one count's), and what answers
/// it: the commit, which carries the number, or `NavigationDropped`; let go
/// of unanswered (the navigation gone some other way), it tells the
/// requesting local root its request failed.
#[derive(Debug)]
pub(crate) struct BeginSource {
    pub(crate) renderer: RendererId,
    pub(crate) frame: FrameToken,
    pub(crate) id: u64,
    answer: Responder<RendererSender>,
}

impl BeginSource {
    pub(crate) fn new(
        renderer: RendererId,
        frame: FrameToken,
        answer: Responder<RendererSender>,
    ) -> Self {
        Self {
            renderer,
            frame,
            id: answer.id(),
            answer,
        }
    }

    /// The renderer's navigation won't commit: it is told.
    pub(crate) fn dropped(self) {
        let frame = self.frame;
        self.answer
            .respond(|id| RendererMsg::NavigationDropped { frame, id });
    }

    /// It commits (the commit, in the renderer that asked, carries its
    /// number; in another, that renderer's frame goes with the swap).
    pub(crate) fn commits(self) {
        self.answer.forget();
    }
}

/// A navigation loading: what the browser's navigation `id` is, the
/// renderer's number for it if the renderer asked for it (`begin`),
/// and its load.
pub(crate) struct NavigationRequest {
    pub(crate) id: u64,
    pub(crate) begin: Option<BeginSource>,
    pub(crate) url: String,
    /// The URL of the navigation's current hop (updated when an accepted
    /// redirect is followed, such as an HSTS `307 Internal Redirect`), so a
    /// navigation that fails without a response commits its error page at the
    /// final attempted URL while [`url`](Self::url) stays the initial URL for
    /// CORP and CSP `asked` checks.
    pub(crate) current_url: String,
    /// The redirects it followed, kept browser-side until commit summarizes
    /// them for the final committed origin.
    pub(crate) redirects: RedirectChain,
    /// What it commits with: in the renderer the tab has as it commits.
    pub(crate) commit_params: CommitParams,
    /// A page asked for it (Chromium's `IsRendererInitiated`): it goes if
    /// the renderer does, which may have been ended for what it sent.
    pub(crate) renderer_initiated: bool,
    /// The user acted on the page that asked for it (Chromium's
    /// `HasUserGesture`): it doesn't wait for a dialog (`WebContents::
    /// dialog_defers_commit`).
    pub(crate) user_gesture: bool,
    /// Renderer hosting the initiating frame (when renderer-initiated in this
    /// tab), used to keep inline `data:` / opaque `blob:` navigations in their
    /// initiator's process.
    pub(crate) initiator_renderer: Option<RendererId>,
    /// The document that asked for it, which is told what comes of another
    /// program's URL it is redirected to: none for the browser's own.
    pub(crate) reporter: Option<CspReporter>,
    pub(crate) load: Loading,
    /// The document its frame's `<iframe>` is in asked for it (`src`
    /// changed, or its script set the frame's `location`), which is told how
    /// it went ([`ParentTiming`]).
    pub(crate) parent_asked: bool,
    /// Its response, once its head has come, and the start of its body
    /// read so far: it commits with the head and the body's first bytes.
    pub(crate) response: Option<NavigationResponse>,
    /// How its load ended, if it has before it committed.
    pub(crate) end: Option<CompletionStatus>,
    /// The renderer asked for it, and the task that asked may still ask
    /// for another in its place: it doesn't commit till the renderer says
    /// that task is over (Chromium's `RendererCancellationThrottle`,
    /// `NavigationCancellationWindowEnded`).
    pub(crate) cancellation_window: bool,
    /// What it commits with as its cancellation window ends, and script
    /// has its dialog's answer, if it was ready before.
    pub(crate) held: Option<HeldCommit>,
    /// A top-level navigation's opener policy so far, from the document it
    /// replaces through each of its responses (Chromium's `coop_status_`):
    /// none for a child frame's, or a page of the browser's own, which has
    /// no response to have one.
    pub(crate) opener_policy: Option<CrossOriginOpenerPolicyStatus>,
    /// A navigation to a blob URL: the policy container of the document
    /// that made it, as the navigation started (its opener policy its
    /// top-level document's).
    pub(crate) blob_policy_container: net::policy_container::PolicyContainer,
    /// The policy container of the document that asked for it, as it
    /// started (Chromium's initiator's `PolicyContainerHost`): what a
    /// document of a local scheme it commits inherits; none for the
    /// browser's own.
    pub(crate) initiator_policy_container: Option<net::policy_container::PolicyContainer>,
    /// Effective referrer policy governing the navigation request across its
    /// hops (updated when a redirect response carries a valid `Referrer-Policy`
    /// header), stored in the session history item on commit for reloads and
    /// back/forward traversals.
    pub(crate) request_referrer_policy: protocol::network::ReferrerPolicy,
    /// Whether the current hop of this navigation uses HTTP `POST` (cleared if
    /// a `301`/`302`/`303` redirect converts the request to `GET`).
    pub(crate) is_post: bool,
    /// Serialized `POST` body for session-history replay if the navigation
    /// commits as `POST` (cleared when a redirect downgrades to `GET`).
    pub(crate) post_data: Option<protocol::network::PostData>,
    /// Serialized initiator origin kept alongside `post_data` so reloads and
    /// back/forward traversals preserve the request `Origin` header.
    pub(crate) post_initiator: Option<String>,
    /// Origin eligible for same-origin child-frame self-navigation Storage
    /// Access inheritance; cleared permanently if any redirect changes origin.
    pub(crate) storage_access_inherit_origin: Option<url::Origin>,
    /// Embedded HTTP(S) credentials (`user:pass@`) on the navigation's current
    /// hop URL (updated on every redirect), tracked browser-side because
    /// `ResponseHead.url` strips credentials before committing.
    pub(crate) current_url_credentials: Option<crate::render_process_host::EmbeddedCredentials>,
    /// What each of its redirects is asked of, as it was as it started (a
    /// child frame's `frame-src`, a form's `form-action`).
    pub(crate) csp: Vec<NavigationCsp>,
    /// Present for a top-level/new-window form submission initiated from a
    /// context that prohibits mixed security contexts, so redirects to
    /// insecure targets emit a security console warning on the initiator.
    pub(crate) mixed_form: Option<MixedFormCheck>,
}

/// A navigation's commit, ready but held till its cancellation window
/// ends, or script goes on after a dialog: what it commits with then.
pub(crate) enum HeldCommit {
    /// Its response and the start of its body (`NavigationRequest::
    /// response`).
    Response,
    /// Its load failed without a response, as `end` says: its error page.
    Failed,
    /// A document of the browser's own (`about:blank`, `about:srcdoc`).
    Page(
        Box<crate::render_process_host::CommittedDocument>,
        crate::frame_tree::CommittedOrigin,
    ),
    /// `about:memory`, which is made once the processes have said what they
    /// have, and held till then whatever else holds it: then it is a
    /// [`Page`](Self::Page).
    Memory(
        Box<crate::render_process_host::CommittedDocument>,
        crate::frame_tree::CommittedOrigin,
    ),
}

/// A navigation's response before it commits: the head, the body's pipe,
/// and what has been read of it (Chromium reads the start this way only to
/// sniff, in `MimeSniffingThrottle`).
pub(crate) struct NavigationResponse {
    pub(crate) head: ResponseHead,
    pub(crate) body: Consumer,
    /// The body's first bytes, in the pieces they came in.
    pub(crate) start: Vec<Bytes>,
    pub(crate) start_length: usize,
    /// The pipe is over: `start` is the whole body.
    pub(crate) done: bool,
}

/// The load of a document committed before it ended: kept until it does,
/// when the renderer hears how (Chromium hands the renderer the loader
/// itself, `URLLoaderClientEndpoints`), or until another document commits
/// in the frame, or the frame goes, which stops it: the renderer hears it
/// was aborted then, as it would of a load it cancelled.
pub(crate) struct DocumentLoad {
    navigation_id: u64,
    /// What the document its frame's `<iframe>` is in hears once it has ended.
    parent_timing: Option<ParentTiming>,
    /// Held for what it does as it goes: the load stops.
    _load: Loading,
    completer: Option<LoadCompleter>,
}

impl DocumentLoad {
    pub(crate) fn new(
        navigation_id: u64,
        load: Loading,
        completer: LoadCompleter,
        parent_timing: Option<ParentTiming>,
    ) -> Self {
        Self {
            navigation_id,
            parent_timing,
            _load: load,
            completer: Some(completer),
        }
    }

    pub(crate) fn navigation_id(&self) -> u64 {
        self.navigation_id
    }

    /// What the document its frame's `<iframe>` is in is to hear of it, which
    /// ended, taken.
    pub(crate) fn take_parent_timing(&mut self) -> Option<ParentTiming> {
        self.parent_timing.take()
    }

    /// It ended as `status`: the renderer hears.
    pub(crate) fn complete(mut self, status: CompletionStatus) {
        if let Some(completer) = self.completer.take() {
            completer.complete(status);
        }
    }
}

impl Drop for DocumentLoad {
    fn drop(&mut self) {
        // Stopped before it ended (its load cancelled as `load` goes).
        if let Some(completer) = self.completer.take() {
            completer.complete(CompletionStatus {
                error: Some(NetError::new(
                    NetErrorCode::Aborted,
                    "the document's load stopped",
                )),
                encoded_body_length: 0,
                decoded_body_length: 0,
                completion_time: ipc::TimeTicks::now(),
            });
        }
    }
}

/// How a navigation that the document its frame's `<iframe>` is in asked for
/// went, as that document may know it, till its load has ended (Blink's
/// `DocumentLoader::resource_timing_info_for_parent_`).
#[derive(Debug)]
pub(crate) struct ParentTiming {
    /// The asking renderer's number for the navigation.
    begin_id: u64,
    timing: Box<FrameLoadTiming>,
}

impl ParentTiming {
    pub(crate) fn new(begin_id: u64, timing: FrameLoadTiming) -> Self {
        Self {
            begin_id,
            timing: Box::new(timing),
        }
    }

    /// The message that tells `frame`, the parent, now that the load has ended
    /// as `status`; none if it stopped short (as in Chrome, which tells of no
    /// body that did).
    pub(crate) fn ended(
        mut self,
        frame: LocalFrameToken,
        status: &CompletionStatus,
    ) -> Option<RendererMsg> {
        if status.error.is_some() {
            return None;
        }
        self.timing.timing.response_end = status.completion_time;
        self.timing.encoded_body_length = status.encoded_body_length;
        self.timing.decoded_body_length = status.decoded_body_length;
        Some(RendererMsg::AddResourceTimingFromChild {
            frame,
            id: self.begin_id,
            timing: self.timing,
        })
    }
}

/// A navigation's load: none for a `blob:` URL's, answered at once. It
/// stops as the navigation goes (replaced, its frame gone): left at a
/// redirect, it would wait for good (Chromium's `NavigationURLLoader` goes
/// with its `NavigationRequest`).
#[derive(Default)]
pub(crate) struct Loading(Option<LoadHandle>);

impl Loading {
    pub(crate) fn set(&mut self, load: LoadHandle) {
        if let Some(before) = self.0.replace(load) {
            before.cancel();
        }
    }

    /// Lets it go on past the redirect it waits at.
    pub(crate) fn follow_redirect(&self) {
        if let Some(load) = &self.0 {
            load.follow_redirect();
        }
    }
}

impl Drop for Loading {
    fn drop(&mut self) {
        // One over already isn't called back again: nothing happens.
        if let Some(load) = self.0.take() {
            load.cancel();
        }
    }
}
