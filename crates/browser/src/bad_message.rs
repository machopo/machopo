//! What a renderer sent that the browser can't take (Chromium's
//! `content/browser/bad_message.h`): the browser ends that renderer
//! (`WebContents::received_bad_message`), as Chromium's
//! `bad_message::ReceivedBadMessage` kills its process. While the renderer
//! is a thread of the browser's process, a bad message is machopo's own
//! bug; ending the renderer shows it at once, and nothing goes on wrong.

/// Why a renderer's message was bad (Chromium's `BadMessageReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadMessageReason {
    /// A child frame made in a frame the tab doesn't have.
    FrameParentUnknown,
    /// A child frame made with the token of a frame the tab has.
    FrameTokenInUse,
    /// A frame the tab doesn't have gone.
    DetachUnknownFrame,
    /// The main frame gone, as a child frame goes (Chromium's
    /// `RFH_DETACH_MAIN_FRAME`).
    DetachMainFrame,
    /// A navigation of a frame the tab doesn't have.
    NavigationOfUnknownFrame,
    /// A navigation a frame the tab doesn't have asked for.
    NavigationByUnknownFrame,
    /// A commit in a frame the tab doesn't have.
    CommitOfUnknownFrame,
    /// A navigation within the document of a frame the tab doesn't have.
    SameDocumentOfUnknownFrame,
    /// A document opened by script (`document.open()`) in a frame the tab
    /// doesn't have.
    DocumentOpenedInUnknownFrame,
    /// A document opened by script that takes a URL of another origin
    /// than its own.
    DocumentOpenedAtAnotherOrigin,
    /// A navigation within a document to a URL it can't have without
    /// loading another (HTML's "can have its URL rewritten"; Chromium's
    /// `cross_origin_same_document`).
    SameDocumentToAnotherUrl,
    /// A `srcdoc` of a frame the tab doesn't have as a child frame
    /// (Chromium's `RFH_OWNER_PROPERTY`).
    SrcdocOfUnknownFrame,
    /// Sandbox flags of a frame the tab doesn't have as a child frame
    /// (Chromium's `RFH_SANDBOX_FLAGS`: only a frame's parent sets them).
    FramePolicyOfUnknownFrame,
    /// A new tab asked for by a frame sandboxed without `allow-popups`
    /// (Chromium's `RFH_CREATE_NEW_WINDOW_FROM_SANDBOXED_FRAME`: its
    /// renderer is to refuse it first).
    NewTabOfSandboxedFrame,
    /// A scroll restoration mode (`UpdateState`) of a frame the tab
    /// doesn't have (Chromium's comes from the frame's own host).
    StateOfUnknownFrame,
    /// A focus notification (`DidFocusFrame` or `FocusRemoteFrame`) naming a
    /// frame token this renderer does not own.
    FocusUnknownFrame,
    /// A `DidUpdateReferrerPolicy` notification naming a frame token this
    /// renderer does not own (or routed through the wrong local root).
    ReferrerPolicyOfUnknownFrame,
    /// A commit of a navigation the browser didn't send the frame to commit
    /// (or has heard of), or the renderer's own of something but a child
    /// frame's `javascript:` URL (Chromium's
    /// `RFH_NO_MATCHING_NAVIGATION_REQUEST_ON_COMMIT`).
    CommitOfNoNavigation,
    /// A commit at another URL than the browser sent (Chromium's
    /// `RFH_ERROR_PAGE_URL_MISMATCH`, and its process lock's check).
    CommitOfAnotherUrl,
    /// A request for a document (`RequestDestination::Document` or
    /// `Iframe`), or with `RequestMode::Navigate`, as a subresource or worker:
    /// the browser loads every frame's documents (network service's "frame
    /// destination requires kNavigate mode" and untrusted factory's rejection
    /// of `kNavigate`).
    DocumentRequest,
    /// A request through a loader the browser didn't give the renderer
    /// (Chromium's factory's pipe is the browser's to make).
    UnknownLoader,
    /// A worker's request through another loader than the worker's.
    WorkerLoaderMismatch,
    /// An IndexedDB document scope reused with a different loader than the one
    /// it was initially authorized against.
    IndexedDbLoaderMismatch,
    /// A Blob registry request carrying an invalid, unauthorized, duplicate,
    /// out-of-range, or oversized inline payload.
    InvalidBlobRequest,
    /// A WebSocket request carrying a malformed URL/subprotocol list, unknown
    /// or duplicate socket ID, invalid close parameters, mid-message opcode
    /// switch, invalid UTF-8 text bytes, or flow-control window violation.
    InvalidWebSocketRequest,
    /// An `EventSource` request violating the strict `GET` CORS stream
    /// invariants or carrying an invalid/oversized `Last-Event-ID`.
    InvalidEventSourceRequest,
    /// A `BroadcastChannel` request carrying an invalid or duplicate channel
    /// ID, oversized channel name/payload, invalid opaque scope or local token,
    /// unauthorized blob handle, or invalid cloned `ImageBitmap` dimensions.
    InvalidBroadcastChannelRequest,
    /// A dedicated worker created with a token already live in the renderer.
    WorkerTokenInUse,
    /// A request with no initiator (Chromium's `kNoInitiator`, which its
    /// network service takes for none of a renderer's factories'): only
    /// the browser's own have none, and go by no CORS and no opaque
    /// response blocking, as a renderer's would without one.
    NoInitiator,
    /// A request whose initiator is another origin than its loader's
    /// (Chromium's `INCORRECT_LOCK`, `request_initiator_origin_lock`'s
    /// check).
    InitiatorMismatch,
    /// A request with the params only the browser gives one (Chromium's
    /// `TRUSTED_PARAMS_FROM_UNTRUSTED_FACTORY`).
    TrustedParamsFromRenderer,
    /// A request whose renderer-supplied header list contains a forbidden
    /// `Referer` header.
    ReferrerHeaderFromRenderer,
    /// A request whose renderer-supplied referrer URL exceeds
    /// `protocol::network::MAX_REFERRER_URL` or (for `fetch()`,
    /// `RequestDestination::Empty`) names an origin different from its loader's
    /// origin lock.
    InvalidReferrer,
    /// Script's cookies through the loader of a document of an opaque
    /// origin, which has none (`RestrictedCookieManager`'s "Access is
    /// denied in this context").
    CookiesOfOpaqueOrigin,
    /// Script's cookies of a URL of another origin than the loader's
    /// (`RestrictedCookieManager`'s "Incorrect url origin").
    CookieUrlMismatch,
    /// A blob URL registered that is none, or of another origin than its
    /// loader's (`BlobURLStore`'s "URL with invalid origin passed to
    /// BlobURLStore::Register"): its document would take the origin it
    /// names, a renderer's own content another site's.
    BlobUrlOriginMismatch,
    /// A blob URL registered that another renderer registered: it would
    /// stand for this one's blob in that one's pages (machopo's renderer
    /// picks its URL's UUID, so the browser refuses one in use).
    BlobUrlTaken,
    /// A question of the system's fonts the browser has no answer to: of
    /// a family or a file it gave no number, of more files than go with a
    /// message, of a script that is no ISO 15924 tag, or from a renderer
    /// it doesn't serve the system's fonts.
    FontRequest,
    /// A message to Viz that can't be right whatever Viz holds (Chromium's
    /// mojo traits' checks as they read a `CompositorFrame`, and
    /// `SharedImageStub`'s of a shared image's pixels): it doesn't go on
    /// to Viz.
    FrameSink(protocol::viz::InvalidFrameSinkMsg),
    /// A message to Viz naming a `FrameSinkId` that the browser did not grant
    /// to this renderer.
    UnknownFrameSink,
    /// A message from a renderer bound to a local root not hosted by that
    /// renderer (or unbound for a local-root-level message).
    UnknownLocalRoot,
    /// What the renderer was to be given (a document's commit, a loader, a
    /// storage area) is of a top-level site its lock doesn't let it have
    /// (Chromium's `CanAccessDataForOrigin` and `CanCommitOriginAndUrl`
    /// failing, which kill the process): the browser's own mistake, or
    /// what a renderer's messages made it work out. Nothing is given.
    ProcessLockMismatch,
    /// A `postMessage` routed with a source origin the renderer's lock
    /// doesn't let it speak for, or one that is no origin's serialization
    /// (Chromium's `RFPH_POST_MESSAGE_INVALID_SOURCE_ORIGIN`).
    PostMessageInvalidSourceOrigin,
    /// What the port router refuses: an id it has already, a message
    /// through or about a port that isn't with the renderer, a port
    /// shipped that isn't its to ship.
    InvalidPortMessage,
    /// A window's close or focus routed through the proxy of a frame that
    /// isn't a main frame: the renderer only asks of one (Chromium's
    /// `RFPH_WINDOW_CLOSE_ON_NON_OUTERMOST_FRAME`).
    RemoteMainFrameRequestOfSubframe,
    /// A DevTools session's state over `DevToolsSessionState::MAX_BYTES`:
    /// more than the renderer's agents and V8 ever write.
    DevToolsSessionStateTooLarge,
    /// A `BeginNavigation` or `CreateNewWindow` carrying `PostData` that fails
    /// `PostData::check_for_url` (oversized body, disallowed/malformed
    /// `Content-Type`, or non-HTTP(S) target URL).
    InvalidPostData,
    /// What the channel to a renderer process itself refused: bytes that
    /// are no message, a message that is none of its kind, a handle or a
    /// pipe a renderer may not send, more queued than may wait (Mojo's
    /// `ReportBadMessage` from its own validation). The channel is over
    /// by then.
    Channel,
}
