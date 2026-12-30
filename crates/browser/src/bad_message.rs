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
    /// A `DidCreateChildFrame` or `DidChangeFramePolicy` container permissions
    /// policy carrying an unknown feature discriminant, duplicate feature
    /// declaration, subdomain wildcard origin, malformed origin, or
    /// non-canonical `matches_all` declaration.
    InvalidFramePolicy,
    /// A new tab asked for by a frame sandboxed without `allow-popups`
    /// (Chromium's `RFH_CREATE_NEW_WINDOW_FROM_SANDBOXED_FRAME`: its
    /// renderer is to refuse it first).
    NewTabOfSandboxedFrame,
    /// A dialog (`RunModalDialog`) of a frame the tab doesn't have, or
    /// routed through the wrong local root.
    DialogOfUnknownFrame,
    /// A dialog of a frame sandboxed without `allow-modals` (Chromium's
    /// `RFH_MODAL_DIALOG_FROM_SANDBOXED_FRAME`: its renderer is to refuse
    /// it first).
    DialogOfSandboxedFrame,
    /// A scroll restoration mode or scroll offset (`UpdateState`) of a frame
    /// the tab doesn't have (Chromium's comes from the frame's own host).
    StateOfUnknownFrame,
    /// A focus notification (`DidFocusFrame` or `FocusRemoteFrame`) naming a
    /// frame token this renderer does not own.
    FocusUnknownFrame,
    /// A `DidUpdateReferrerPolicy` notification naming a frame token this
    /// renderer does not own (or routed through the wrong local root).
    ReferrerPolicyOfUnknownFrame,
    /// A `DidAddContentSecurityPolicies` notification naming a frame token
    /// this renderer does not own (or routed through the wrong local root).
    ContentSecurityPolicyOfUnknownFrame,
    /// A `<meta>`'s policy text (`DidAddContentSecurityPolicies`) that is
    /// more than one policy's: the renderer's parser splits them at the
    /// commas.
    InvalidContentSecurityPolicy,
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
    /// An IndexedDB `SubmitOp` carrying a `BoundedIdbOp` whose inner wire bytes
    /// failed to decode as an `IdbWireOp`.
    InvalidIndexedDbRequest,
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
    /// A `fetch()` (`RequestDestination::Empty`) request whose renderer-supplied
    /// referrer URL names an origin different from its loader's origin lock
    /// (length is bounded at the wire layer by
    /// `protocol::network::BoundedReferrerUrl`).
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
    /// to Viz. Or one that Viz, which checks it, finds embeds a surface the
    /// browser didn't let its sink embed.
    FrameSink(protocol::viz::InvalidFrameSinkMsg),
    /// A message to Viz naming a `FrameSinkId` that the browser did not grant
    /// to this renderer: Viz, which checks it, tells.
    UnknownFrameSink,
    /// More shared images than Viz takes from one renderer process, or of
    /// more bytes (Chromium's GPU process stops the client's channel at a
    /// shared image it can't make): Viz, which counts them, tells.
    SharedImagesPastLimit,
    /// What it wrote to its channel to the GPU process isn't a message of
    /// that channel's (as [`Self::Channel`] is of its channel to the
    /// browser): the GPU process, which reads it, tells.
    FrameSinkChannel,
    /// It didn't read what Viz told it, past what its channel to the GPU
    /// process keeps for it: the GPU process, which ends the channel,
    /// tells.
    NotReadingViz,
    /// It sent one of its videos' decoders in the GPU process more than that
    /// has room for, or a packet after the last, or it made two of one number, or
    /// asked for a picture's samples before it had those of the last: the GPU
    /// process, which has them, tells.
    VideoDecoder,
    /// It sent one of its WebGL contexts in the GPU process more than there is room
    /// for, or what is no command, or it asked two things at once; or it made more
    /// contexts than it may have, or two of one number, or named one that there never
    /// was: the GPU process, which has them, tells.
    WebGl,
    /// It sent the GPU process tiles to draw whose commands are none that a recorder
    /// writes: the GPU process, which checks them, tells.
    GpuRaster,
    /// The channel for its sound asked for twice.
    SecondAudioChannel,
    /// What it asked of its sound makes no sense, or it sent sound that it
    /// wasn't asked for.
    AudioRequest(audio::BadAudioRequest),
    /// It didn't read what the browser told it of its sound, past what the
    /// channel for that keeps for it.
    NotReadingAudio,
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
    /// A clipboard request carrying a forged zero `ClipboardToken(0)` (never
    /// minted by the browser), a `WriteClipboard` or `WriteClipboardText`
    /// payload containing invalid UTF-8 bytes, or a `WriteClipboardText` or
    /// `ReadClipboardText` naming a `LocalFrameToken` that is unknown,
    /// speculative, or routed through the wrong local root.
    InvalidClipboardRequest,
    /// A fullscreen IPC (`RequestFullscreen`, `ExitFullscreen`, or
    /// `DidExitFullscreenLocal`) naming a `LocalFrameToken` that is unknown,
    /// speculative, or routed through the wrong local root.
    InvalidFullscreenRequest,
    /// An `UpdateUserActivationState` naming a `LocalFrameToken` that is
    /// unknown, speculative, or routed through the wrong local root.
    UserActivationOfUnknownFrame,
    /// A Storage Access IPC (`HasStorageAccess` or `RequestStorageAccess`)
    /// naming a `LocalFrameToken` that is unknown, speculative, or routed
    /// through the wrong local root.
    InvalidStorageAccessRequest,
    /// A `QueryPermission` naming a `LocalFrameToken` that is unknown,
    /// speculative, or routed through the wrong local root.
    InvalidPermissionQuery,
    /// An `UpdateTitle` message whose UTF-16 code-unit length exceeds
    /// `protocol::MAX_TITLE_UTF16_UNITS` (Chromium's `kMaxTitleChars`).
    InvalidTitle,
    /// A `DidChangeSrcDoc` message whose `BoundedSrcdoc` payload is not valid
    /// UTF-8.
    InvalidSrcdoc,
    /// What the channel to a renderer process itself refused: bytes that
    /// are no message, a message that is none of its kind, a handle or a
    /// pipe a renderer may not send (Mojo's `ReportBadMessage` from its own
    /// validation). The channel is over by then. More queued for it than
    /// may wait is no bad message of its: the renderer isn't responding.
    Channel,
}

/// How a [`BadMessageReason`] is prevented on the sending side so a
/// well-behaved renderer never triggers termination under normal page activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadMessageGuard {
    /// Checked on the sender (or prevented by bounded construction) and
    /// covered by a test showing a conforming page never hits this path.
    SenderChecked {
        /// Where the sender enforces the invariant before transmitting.
        check: &'static str,
        /// Regression test proving a conforming page never triggers this reason.
        test: &'static str,
    },
    /// Unreachable from any well-behaved renderer: only a compromised renderer
    /// forging wire IDs, populating browser-only fields, or breaking codec
    /// framing can produce it.
    CompromisedOnly {
        /// Why no conforming renderer can send a message triggering this reason.
        note: &'static str,
    },
    /// Existing bad-message reason whose sender-side check, interleaving
    /// tolerance, or conforming-page regression test is still pending. New
    /// variants must not use this state; unit tests and sanity checks enforce
    /// that this set only shrinks.
    LegacyPending {
        /// What remains to be checked or tested.
        note: &'static str,
    },
}

impl BadMessageReason {
    /// Why Viz refused what a renderer process sent it.
    pub(crate) const fn from_viz(bad: protocol::viz::FrameSinkBadMessage) -> Self {
        use protocol::viz::FrameSinkBadMessage;
        match bad {
            FrameSinkBadMessage::UnknownFrameSink => Self::UnknownFrameSink,
            FrameSinkBadMessage::Invalid(invalid) => Self::FrameSink(invalid),
            FrameSinkBadMessage::SharedImagesPastLimit => Self::SharedImagesPastLimit,
            FrameSinkBadMessage::Channel => Self::FrameSinkChannel,
            FrameSinkBadMessage::NotReading => Self::NotReadingViz,
            FrameSinkBadMessage::VideoDecoder => Self::VideoDecoder,
            FrameSinkBadMessage::WebGl => Self::WebGl,
            FrameSinkBadMessage::GpuRaster => Self::GpuRaster,
        }
    }

    /// Compile-time exhaustive registry recording how each bad-message reason
    /// is guarded on the sending side. Adding a new [`BadMessageReason`]
    /// variant without classifying it here fails to compile.
    pub const fn sender_guard(self) -> BadMessageGuard {
        match self {
            Self::FrameParentUnknown => BadMessageGuard::SenderChecked {
                check: "renderer only sends DidCreateChildFrame from live local frames; FrameLifecycle retires child tokens created under retired or speculative parents until AckFrameLifecycleEpoch",
                test: "crates/browser/src/frame_tree.rs; crates/browser/src/web_contents.rs; crates/protocol/tla/Frames.tla",
            },
            Self::FrameTokenInUse => BadMessageGuard::CompromisedOnly {
                note: "renderer mints fresh 128-bit CSPRNG LocalFrameToken per child frame",
            },
            Self::DetachUnknownFrame => BadMessageGuard::SenderChecked {
                check: "renderer only detaches live child tokens; resolve_owner_child_token resolves Current, same-parent Speculative, and retired Local/Remote tokens until AckFrameLifecycleEpoch",
                test: "crates/browser/src/frame_tree.rs; crates/browser/src/web_contents.rs; crates/protocol/tla/Frames.tla",
            },
            Self::DetachMainFrame => BadMessageGuard::CompromisedOnly {
                note: "renderer never sends DidDetachFrame for a main frame token",
            },
            Self::NavigationOfUnknownFrame => BadMessageGuard::SenderChecked {
                check: "renderer only navigates live local/remote tokens; BeginNavigation resolves Current, same-parent Speculative, and retired Local/Remote tokens until AckFrameLifecycleEpoch",
                test: "crates/browser/src/frame_tree.rs; crates/browser/src/web_contents.rs; crates/protocol/tla/Frames.tla",
            },
            Self::NavigationByUnknownFrame => BadMessageGuard::SenderChecked {
                check: "renderer only initiates navigations from live local frames; BeginNavigation, GoToEntryAtOffset, OpenUrl, and CreateNewWindow absorb Retired and Speculative frames until AckFrameLifecycleEpoch",
                test: "crates/browser/src/frame_tree.rs; crates/browser/src/web_contents.rs",
            },
            Self::CommitOfUnknownFrame => BadMessageGuard::SenderChecked {
                check: "renderer only commits frames it owns; DidCommitNavigation accepts Current/Speculative and absorbs Retired tokens retired across swaps and subtree detaches until AckFrameLifecycleEpoch",
                test: "crates/browser/src/frame_tree.rs; crates/browser/src/web_contents.rs; crates/protocol/tla/Frames.tla",
            },
            Self::SameDocumentOfUnknownFrame => BadMessageGuard::SenderChecked {
                check: "renderer only commits same-document navigations on live local frames; DidCommitSameDocumentNavigation absorbs Retired and Speculative tokens until AckFrameLifecycleEpoch",
                test: "crates/browser/src/web_contents.rs; crates/browser/src/frame_tree.rs",
            },
            Self::DocumentOpenedInUnknownFrame => BadMessageGuard::SenderChecked {
                check: "renderer only reports DidOpenDocumentInputStream for live local frames; browser absorbs Retired and Speculative tokens until AckFrameLifecycleEpoch",
                test: "crates/browser/src/web_contents.rs; crates/browser/src/frame_tree.rs",
            },
            Self::DocumentOpenedAtAnotherOrigin => BadMessageGuard::SenderChecked {
                check: "dom_api::dynamic_markup checks same-origin entry document before opening and downgrades oversized HTTP(S) opener URLs to origin + / in DidOpenDocumentInputStream",
                test: "crates/browser/tests/it/bad_messages.rs; crates/browser/src/frame_tree.rs",
            },
            Self::SameDocumentToAnotherUrl => BadMessageGuard::SenderChecked {
                check: "dom_api::history verifies HTML can_have_url_rewritten before same-document navigation and DidOpenDocumentInputStream keeps browser node.url on the same tuple origin even past MAX_URL_BYTES",
                test: "crates/browser/tests/it/bad_messages.rs; crates/browser/src/frame_tree.rs",
            },
            Self::SrcdocOfUnknownFrame => BadMessageGuard::SenderChecked {
                check: "renderer only sends DidChangeSrcDoc for live iframe child tokens; resolve_owner_child_token resolves Current, same-parent Speculative, and retired Local/Remote tokens until AckFrameLifecycleEpoch",
                test: "crates/browser/src/frame_tree.rs; crates/browser/src/web_contents.rs; crates/protocol/tla/Frames.tla",
            },
            Self::FramePolicyOfUnknownFrame => BadMessageGuard::SenderChecked {
                check: "renderer only sends DidChangeFramePolicy for live iframe child tokens; resolve_owner_child_token resolves Current, same-parent Speculative, and retired Local/Remote tokens until AckFrameLifecycleEpoch",
                test: "crates/browser/src/frame_tree.rs; crates/browser/src/web_contents.rs; crates/protocol/tla/Frames.tla",
            },
            Self::InvalidFramePolicy => BadMessageGuard::SenderChecked {
                check: "renderer builds WireContainerPolicy via WireContainerPolicy::from_site on site::permissions_policy::parse_allow_attribute output",
                test: "crates/browser/tests/it/bad_messages.rs; crates/browser/tests/it/navigation.rs",
            },
            Self::NewTabOfSandboxedFrame => BadMessageGuard::SenderChecked {
                check: "dom_api::frame::may_open_window enforces SandboxFlags::POPUPS before CreateNewWindow and hyperlink NewTab never requests new_window",
                test: "crates/browser/tests/it/bad_messages.rs; crates/browser/tests/it/navigation.rs",
            },
            Self::DialogOfUnknownFrame => BadMessageGuard::SenderChecked {
                check: "dom_api::simple_dialogs::open names the frame showing the window's document, and RendererFrameClient::run_modal_dialog sends it on that frame's local root; Retired and Speculative frames are answered as canceled",
                test: "crates/browser/tests/it/javascript_dialogs.rs",
            },
            Self::DialogOfSandboxedFrame => BadMessageGuard::SenderChecked {
                check: "dom_api::simple_dialogs::may_open enforces SandboxFlags::MODALS before RunModalDialog",
                test: "crates/browser/tests/it/authorization.rs; crates/dom_js/tests/it/simple_dialogs.rs",
            },
            Self::StateOfUnknownFrame => BadMessageGuard::SenderChecked {
                check: "renderer only sends DidChangeName/UpdateState for live local frames; DidChangeName accepts Current/Speculative and absorbs Retired, and UpdateState absorbs Retired/Speculative until AckFrameLifecycleEpoch",
                test: "crates/browser/src/web_contents.rs; crates/browser/src/frame_tree.rs",
            },
            Self::FocusUnknownFrame => BadMessageGuard::SenderChecked {
                check: "renderer only sends DidFocusFrame/FocusRemoteFrame/AdvanceFocusIntoRemote for live frames; browser absorbs Retired and Speculative local/remote tokens until AckFrameLifecycleEpoch",
                test: "crates/browser/src/web_contents.rs; crates/browser/src/frame_tree.rs",
            },
            Self::ReferrerPolicyOfUnknownFrame => BadMessageGuard::SenderChecked {
                check: "renderer only sends DidUpdateReferrerPolicy for live local frames; browser absorbs Retired and Speculative tokens until AckFrameLifecycleEpoch",
                test: "crates/browser/src/web_contents.rs; crates/browser/src/frame_tree.rs",
            },
            Self::ContentSecurityPolicyOfUnknownFrame => BadMessageGuard::SenderChecked {
                check: "renderer only sends DidAddContentSecurityPolicies for a document a live local frame shows; browser absorbs Retired and Speculative tokens until AckFrameLifecycleEpoch",
                test: "crates/browser/tests/it/content_security_policy.rs",
            },
            Self::InvalidContentSecurityPolicy => BadMessageGuard::SenderChecked {
                check: "dom's csp_pragma_connected parses a <meta>'s content with site::csp::parse, which splits it at commas, and sends each policy's own text",
                test: "crates/browser/tests/it/content_security_policy.rs; crates/dom_js/tests/it/csp.rs",
            },
            Self::CommitOfNoNavigation => BadMessageGuard::SenderChecked {
                check: "renderer only sends DidCommitNavigation for browser-issued CommitNavigation IDs or javascript: RENDERER_COMMIT on committed child frames (skipping uncommitted SwapRemoteToLocal locals), while retired hosts absorb stale commits",
                test: "crates/browser/src/frame_tree.rs; crates/renderer/src/render_thread/documents.rs",
            },
            Self::CommitOfAnotherUrl => BadMessageGuard::SenderChecked {
                check: "renderer echoes browser-supplied CommitNavigation BoundedUrl verbatim in DidCommitNavigation",
                test: "crates/browser/src/frame_tree.rs; crates/browser/tests/it/navigation.rs",
            },
            Self::DocumentRequest => BadMessageGuard::CompromisedOnly {
                note: "subresource/worker loader never constructs Document/Iframe destination or Navigate mode",
            },
            Self::UnknownLoader => BadMessageGuard::SenderChecked {
                check: "renderer checks non-zero document loader on every subresource, worker, cookie, blob URL, EventSource, WebSocket, BroadcastChannel, storage estimate, and DevTools refetch path (failing locally when absent); browser Loaders::params never removes document loaders while the process lives",
                test: "crates/browser/tests/it/bad_messages.rs; crates/renderer/src/worker_thread.rs; crates/renderer/src/render_thread/documents.rs; crates/renderer/src/storage_estimate.rs",
            },
            Self::WorkerLoaderMismatch => BadMessageGuard::CompromisedOnly {
                note: "each worker thread holds only its own browser-assigned loader id",
            },
            Self::IndexedDbLoaderMismatch => BadMessageGuard::CompromisedOnly {
                note: "each document IndexedDB scope binds one immutable loader id at creation",
            },
            Self::InvalidIndexedDbRequest => BadMessageGuard::CompromisedOnly {
                note: "renderer always encodes IdbHostRequest::SubmitOp.op with BoundedIdbOp::try_encode(&IdbWireOp); only a compromised renderer can send malformed bytes inside BoundedWire",
            },
            Self::InvalidBlobRequest => BadMessageGuard::SenderChecked {
                check: "dom::BlobData::compose and renderer::blob enforce MAX_BLOB_ITEMS and MAX_INLINE_BLOB_UPLOAD_BYTES, convert failed register_composite sends to Broken, and browser short-circuits broken leases",
                test: "crates/browser/tests/it/bad_messages.rs; crates/dom/src/blob.rs; crates/renderer/src/blob.rs; crates/browser/src/storage_partition.rs",
            },
            Self::InvalidWebSocketRequest => BadMessageGuard::SenderChecked {
                check: "renderer WebSocketManager enforces BoundedUrl, 256 KiB chunks, 64 MiB messages, 2 MiB flow windows, and RFC 6455 close rules; WebSocketHost retains retired socket IDs per thread in RetiredSet until AckEpoch or WorkerDone",
                test: "crates/browser/src/websocket.rs; crates/browser/src/render_process_host.rs; crates/renderer/src/websocket.rs",
            },
            Self::InvalidEventSourceRequest => BadMessageGuard::SenderChecked {
                check: "dom::EventSourceParser and renderer::eventsource enforce strict GET CORS invariants and filter Last-Event-ID against MAX_LAST_EVENT_ID_BYTES/NUL/CR/LF",
                test: "crates/browser/tests/it/bad_messages.rs; crates/renderer/src/eventsource.rs",
            },
            Self::InvalidBroadcastChannelRequest => BadMessageGuard::SenderChecked {
                check: "dom_api::broadcast_channel and renderer::broadcast_channel enforce non-zero IDs, 64 KiB channel name, 64 MiB payload/bitmap caps, and valid remote blob handles",
                test: "crates/browser/tests/it/bad_messages.rs; crates/browser/src/broadcast_channel.rs",
            },
            Self::WorkerTokenInUse => BadMessageGuard::CompromisedOnly {
                note: "renderer mints fresh 128-bit CSPRNG DedicatedWorkerToken per worker",
            },
            Self::NoInitiator => BadMessageGuard::CompromisedOnly {
                note: "renderer always sets ResourceRequest.initiator on every subresource/worker load",
            },
            Self::InitiatorMismatch => BadMessageGuard::SenderChecked {
                check: "dom_api::engine::load_origin and renderer @font-face only borrow fallback loaders when the document origin is opaque or matches the fallback document origin",
                test: "crates/browser/tests/it/bad_messages.rs; crates/dom_api/src/engine.rs",
            },
            Self::TrustedParamsFromRenderer => BadMessageGuard::CompromisedOnly {
                note: "renderer never populates browser-only ResourceRequest.trusted_params",
            },
            Self::ReferrerHeaderFromRenderer => BadMessageGuard::CompromisedOnly {
                note: "Fetch forbidden-request-header filter strips Referer before ResourceRequest creation",
            },
            Self::InvalidReferrer => BadMessageGuard::SenderChecked {
                check: "renderer sanitizes every ResourceRequest.referrer via loader::sanitize_referrer_for_request (BoundedReferrerUrl 4096-byte cap + origin-lock check for non-cross-origin destinations)",
                test: "crates/browser/tests/it/bad_messages.rs; crates/browser/tests/it/referrer.rs",
            },
            Self::CookiesOfOpaqueOrigin => BadMessageGuard::SenderChecked {
                check: "dom_api::cookie requires a fully active tuple-origin HTTP(S) document before issuing GetCookies, SetCookie, or CookiesEnabled",
                test: "crates/browser/tests/it/bad_messages.rs; crates/browser/src/render_process_host.rs",
            },
            Self::CookieUrlMismatch => BadMessageGuard::SenderChecked {
                check: "dom_api::cookie derives the URL from the document's own origin_document and RendererCookieHost strips fragments before BoundedUrl validation",
                test: "crates/browser/tests/it/bad_messages.rs; crates/browser/src/render_process_host.rs",
            },
            Self::BlobUrlOriginMismatch => BadMessageGuard::SenderChecked {
                check: "dom_api::url mints blob:{origin}/{uuid} strictly from the realm's context_origin (allowing opaque origins on any loader)",
                test: "crates/browser/tests/it/bad_messages.rs; crates/browser/src/render_process_host.rs",
            },
            Self::BlobUrlTaken => BadMessageGuard::CompromisedOnly {
                note: "renderer generates a random UUIDv4 per created blob URL",
            },
            Self::FontRequest => BadMessageGuard::SenderChecked {
                check: "renderer::font_data validates ASCII-alphabetic ISO-15924 scripts, skips empty file requests, chunks requests to FONT_FILES_PER_CALL, and bounds unique names to FONT_UNIQUE_NAME_MAX_BYTES",
                test: "crates/browser/tests/it/bad_messages.rs; crates/renderer/src/font_data.rs",
            },
            Self::FrameSink(_) => BadMessageGuard::SenderChecked {
                check: "compositor culls off-screen groups and flattens overflow passes to stay within MAX_RENDER_PASSES; a frame's resources are its tiles with pixels, no more than TILE_IMAGES_PER_PROCESS, which is no more than MAX_RESOURCES (asserted at compile time); Viz's SinkGrants retain revoked embed grants, numbered by the browser, until CompositorFrameMetadata.embed_epoch acknowledges revocation",
                test: "crates/compositor/src/layer_tree_host_impl.rs; crates/viz/src/sink_auth.rs; crates/protocol/tla/Retirement.tla",
            },
            Self::SharedImagesPastLimit => BadMessageGuard::SenderChecked {
                check: "the process's compositor gives its local roots' tiles images and bytes up to TILE_IMAGES_PER_PROCESS and its tile memory, half of Viz's limits; the visible tiles of one take the room of another's prepainted ones till it lets them go, and the active tree's tiles go before the pending tree's are rastered",
                test: "crates/compositor/src/layer_tree_host_impl.rs; crates/compositor/src/proxy_main.rs",
            },
            Self::FrameSinkChannel => BadMessageGuard::SenderChecked {
                check: "the renderer writes its channel to the GPU process only through VizChannel (protocol::frame_sink_channel), which sends ToSink and the retired ack, each to its destination, serialized by the channel's codec",
                test: "crates/protocol/src/frame_sink_channel.rs; crates/viz/src/viz_main.rs",
            },
            Self::NotReadingViz => BadMessageGuard::SenderChecked {
                check: "the renderer's IO thread reads its channel to the GPU process as it does its channel to the browser, whatever its other threads do, and posts each message on; what waits may take 256 MiB, more than a million BeginFrames",
                test: "crates/viz/src/viz_main.rs",
            },
            Self::VideoDecoder => BadMessageGuard::SenderChecked {
                check: "renderer::video_decoder makes each decoder under a number of its own, counts the packets on their way to it, and their bytes, till it is told that they are taken, takes none from the player after the last till a reset, and reads no picture while the GPU process has yet to answer for another",
                test: "crates/renderer/src/video_decoder/tests.rs; crates/viz/src/video_decoders/tests.rs",
            },
            Self::WebGl => BadMessageGuard::SenderChecked {
                check: "renderer::webgl makes each context under a number of its own, no more than MAX_CONTEXTS, and closes each once; it counts what is on the way to it till it is told that it is taken, waits for each answer, and sends only commands that protocol::webgl::push wrote",
                test: "crates/renderer/src/webgl.rs; crates/viz/src/webgl/contexts.rs",
            },
            Self::GpuRaster => BadMessageGuard::SenderChecked {
                check: "raster::TileRecorder writes the commands, within the limits of protocol::gpu_raster, and ends a batch long before it is past them; what a broken one wrote isn't sent, and the next batch begins anew; it numbers each image once, counts its bytes as Viz does and lets go of others before it is past the limit that it was told",
                test: "crates/raster/src/playback_tests/gpu.rs; crates/raster/src/gpu_images/tests.rs; crates/viz/src/gpu_raster/tests.rs; crates/viz/src/raster_images/tests.rs",
            },
            Self::SecondAudioChannel => BadMessageGuard::SenderChecked {
                check: "renderer::audio_output::AudioOutput has the way to ask by only until it asked",
                test: "crates/renderer/src/audio_output.rs; crates/browser/tests/it/audio_output.rs",
            },
            Self::AudioRequest(_) => BadMessageGuard::SenderChecked {
                check: "renderer::audio_output::AudioStream opens each stream once under a number of its own, no more than MAX_OPEN_STREAMS, of a format AudioFormat::check takes, clamps the volume, and answers each Ask once, in order, with as many frames as it says",
                test: "crates/renderer/src/audio_output.rs; crates/browser/tests/it/audio_output.rs; crates/audio/src/output_device/tests.rs",
            },
            Self::NotReadingAudio => BadMessageGuard::SenderChecked {
                check: "the renderer reads the channel on a thread that does nothing else but answer; the browser has no more than two pieces of a stream unanswered, and protocol::audio's config keeps 16384 events for it, 128 for each stream it may have open",
                test: "crates/browser/tests/it/audio_output.rs; crates/audio/src/output_device/tests.rs",
            },
            Self::UnknownFrameSink => BadMessageGuard::SenderChecked {
                check: "the browser tells Viz SinkGrant::Own of each FrameSinkId before CreateLocalRoot/NewWindowCreated, on the way the renderer's messages to Viz take after it, and SinkGrant::Retire on local-root release (Viz silently drops in-flight messages for it) until AckFrameLifecycleEpoch after CompositorTask::Shutdown reclaims it",
                test: "crates/renderer/src/render_thread.rs; crates/compositor/src/proxy_main.rs; crates/viz/src/sink_auth.rs; crates/browser/tests/it/renderer_process.rs",
            },
            Self::UnknownLocalRoot => BadMessageGuard::SenderChecked {
                check: "DestroyLocalRoot holds AckFrameLifecycleEpoch behind a compositor FIFO barrier after CompositorTask::Shutdown so compositor InputEventAck/VisualStateReady/IdleFrameReady always precede retired_roots reclamation",
                test: "crates/renderer/src/render_thread.rs; crates/compositor/src/proxy_main.rs; crates/browser/src/site_instance.rs",
            },
            Self::ProcessLockMismatch => BadMessageGuard::SenderChecked {
                check: "renderer only requests storage for its own live local frames and WebContents::open_storage_area absorbs Speculative and Retired local tokens while rejecting cross-renderer live tokens",
                test: "crates/browser/src/web_contents.rs; crates/browser/tests/it/site_per_process.rs",
            },
            Self::PostMessageInvalidSourceOrigin => BadMessageGuard::SenderChecked {
                check: "dom_api::message serializes source_origin strictly from the calling realm's origin via ascii_serialization() or \"null\"",
                test: "crates/browser/tests/it/bad_messages.rs; crates/browser/tests/it/site_per_process.rs",
            },
            Self::InvalidPortMessage => BadMessageGuard::SenderChecked {
                check: "PortBridge::export enforces PORT_QUEUE_LIMIT early stop, PortBridge acknowledges PortClosed epochs after a main-thread and active-worker barrier, and PortRouter retires closed/overflowed ports and accepts valid nested release-done transfers until UI-ordered AckPortEpoch",
                test: "crates/browser/src/port_router.rs; crates/renderer/src/port_bridge.rs; crates/browser/src/web_contents.rs; crates/protocol/tla/Ports.tla",
            },
            Self::RemoteMainFrameRequestOfSubframe => BadMessageGuard::CompromisedOnly {
                note: "renderer only sends RouteCloseEvent/FocusPage for remote main-frame proxies",
            },
            Self::DevToolsSessionStateTooLarge => BadMessageGuard::SenderChecked {
                check: "renderer SessionStates::tell checks state.bytes() <= DevToolsSessionState::MAX_BYTES before sending and keeps the last valid snapshot when exceeded",
                test: "crates/browser/tests/it/bad_messages.rs; crates/renderer/src/render_thread/devtools.rs",
            },
            Self::InvalidPostData => BadMessageGuard::SenderChecked {
                check: "dom_api::forms and renderer::blob::to_post_data enforce MAX_BLOB_ITEMS (4096) and MAX_FORM_POST_BODY_BYTES (64 MiB) before sending form POST navigations",
                test: "crates/browser/tests/it/bad_messages.rs; crates/renderer/src/blob.rs",
            },
            Self::InvalidClipboardRequest => BadMessageGuard::SenderChecked {
                check: "renderer only echoes browser-minted non-zero ClipboardToken and constructs payloads via ClipboardPayload::from_utf8_capped or try_from_utf8; dom_api::Frames looks up the committed local frame token and its owning local root before calling FrameClient::write_clipboard_text and read_clipboard_text",
                test: "crates/shell/tests/it/clipboard.rs; crates/browser/tests/it/clipboard.rs",
            },
            Self::InvalidFullscreenRequest => BadMessageGuard::SenderChecked {
                check: "dom_api::Frames looks up the committed local frame token and its owning local root before calling FrameClient fullscreen methods",
                test: "crates/browser/tests/it/fullscreen.rs",
            },
            Self::UserActivationOfUnknownFrame => BadMessageGuard::SenderChecked {
                check: "dom_api::Frames looks up the committed local frame token and its owning local root before calling FrameClient::did_notify_user_activation, and a consumption names the local root itself",
                test: "crates/browser/src/web_contents.rs; crates/dom_api/tests/it/frame_ops.rs",
            },
            Self::InvalidStorageAccessRequest => BadMessageGuard::SenderChecked {
                check: "dom_api::Frames looks up the committed local frame token and its owning local root before calling FrameClient storage access methods",
                test: "crates/browser/tests/it/storage_access.rs",
            },
            Self::InvalidPermissionQuery => BadMessageGuard::SenderChecked {
                check: "dom_api::Frames looks up the committed local frame token and its owning local root before calling FrameClient::query_permission",
                test: "crates/browser/tests/it/permissions.rs",
            },
            Self::InvalidTitle => BadMessageGuard::SenderChecked {
                check: "dom_api::document_loader::tell_title and RendererFrameClient::title_changed truncate titles to protocol::MAX_TITLE_UTF16_UNITS before sending UpdateTitle",
                test: "crates/browser/tests/it/bad_messages.rs; crates/browser/tests/it/navigation.rs",
            },
            Self::InvalidSrcdoc => BadMessageGuard::SenderChecked {
                check: "RendererFrameClient::navigate_child constructs BoundedSrcdoc from valid UTF-8 &str bytes (or empty BoundedSrcdoc::new())",
                test: "crates/browser/tests/it/bad_messages.rs; crates/browser/tests/it/navigation.rs",
            },
            Self::Channel => BadMessageGuard::SenderChecked {
                check: "ipc::ControlChannel refuses messages over MAX_MESSAGE_BYTES on the sender, and protocol/dom_js/renderer enforce MAX_WEBDRIVER_VALUE_DEPTH (32) on the sole recursive wire type WebDriverValue to stay below ipc::codec::MAX_DEPTH (128)",
                test: "crates/protocol/src/webdriver.rs; crates/dom_js/src/webdriver.rs; crates/ipc/src/codec.rs",
            },
        }
    }

    /// Stable identifier for test and diagnostics output.
    pub const fn name(self) -> &'static str {
        match self {
            Self::FrameParentUnknown => "FrameParentUnknown",
            Self::FrameTokenInUse => "FrameTokenInUse",
            Self::DetachUnknownFrame => "DetachUnknownFrame",
            Self::DetachMainFrame => "DetachMainFrame",
            Self::NavigationOfUnknownFrame => "NavigationOfUnknownFrame",
            Self::NavigationByUnknownFrame => "NavigationByUnknownFrame",
            Self::CommitOfUnknownFrame => "CommitOfUnknownFrame",
            Self::SameDocumentOfUnknownFrame => "SameDocumentOfUnknownFrame",
            Self::DocumentOpenedInUnknownFrame => "DocumentOpenedInUnknownFrame",
            Self::DocumentOpenedAtAnotherOrigin => "DocumentOpenedAtAnotherOrigin",
            Self::SameDocumentToAnotherUrl => "SameDocumentToAnotherUrl",
            Self::SrcdocOfUnknownFrame => "SrcdocOfUnknownFrame",
            Self::FramePolicyOfUnknownFrame => "FramePolicyOfUnknownFrame",
            Self::InvalidFramePolicy => "InvalidFramePolicy",
            Self::NewTabOfSandboxedFrame => "NewTabOfSandboxedFrame",
            Self::DialogOfUnknownFrame => "DialogOfUnknownFrame",
            Self::DialogOfSandboxedFrame => "DialogOfSandboxedFrame",
            Self::StateOfUnknownFrame => "StateOfUnknownFrame",
            Self::FocusUnknownFrame => "FocusUnknownFrame",
            Self::ReferrerPolicyOfUnknownFrame => "ReferrerPolicyOfUnknownFrame",
            Self::ContentSecurityPolicyOfUnknownFrame => "ContentSecurityPolicyOfUnknownFrame",
            Self::InvalidContentSecurityPolicy => "InvalidContentSecurityPolicy",
            Self::CommitOfNoNavigation => "CommitOfNoNavigation",
            Self::CommitOfAnotherUrl => "CommitOfAnotherUrl",
            Self::DocumentRequest => "DocumentRequest",
            Self::UnknownLoader => "UnknownLoader",
            Self::WorkerLoaderMismatch => "WorkerLoaderMismatch",
            Self::IndexedDbLoaderMismatch => "IndexedDbLoaderMismatch",
            Self::InvalidIndexedDbRequest => "InvalidIndexedDbRequest",
            Self::InvalidBlobRequest => "InvalidBlobRequest",
            Self::InvalidWebSocketRequest => "InvalidWebSocketRequest",
            Self::InvalidEventSourceRequest => "InvalidEventSourceRequest",
            Self::InvalidBroadcastChannelRequest => "InvalidBroadcastChannelRequest",
            Self::WorkerTokenInUse => "WorkerTokenInUse",
            Self::NoInitiator => "NoInitiator",
            Self::InitiatorMismatch => "InitiatorMismatch",
            Self::TrustedParamsFromRenderer => "TrustedParamsFromRenderer",
            Self::ReferrerHeaderFromRenderer => "ReferrerHeaderFromRenderer",
            Self::InvalidReferrer => "InvalidReferrer",
            Self::CookiesOfOpaqueOrigin => "CookiesOfOpaqueOrigin",
            Self::CookieUrlMismatch => "CookieUrlMismatch",
            Self::BlobUrlOriginMismatch => "BlobUrlOriginMismatch",
            Self::BlobUrlTaken => "BlobUrlTaken",
            Self::FontRequest => "FontRequest",
            Self::FrameSink(_) => "FrameSink",
            Self::UnknownFrameSink => "UnknownFrameSink",
            Self::SharedImagesPastLimit => "SharedImagesPastLimit",
            Self::FrameSinkChannel => "FrameSinkChannel",
            Self::NotReadingViz => "NotReadingViz",
            Self::VideoDecoder => "VideoDecoder",
            Self::WebGl => "WebGl",
            Self::GpuRaster => "GpuRaster",
            Self::SecondAudioChannel => "SecondAudioChannel",
            Self::AudioRequest(_) => "AudioRequest",
            Self::NotReadingAudio => "NotReadingAudio",
            Self::UnknownLocalRoot => "UnknownLocalRoot",
            Self::ProcessLockMismatch => "ProcessLockMismatch",
            Self::PostMessageInvalidSourceOrigin => "PostMessageInvalidSourceOrigin",
            Self::InvalidPortMessage => "InvalidPortMessage",
            Self::RemoteMainFrameRequestOfSubframe => "RemoteMainFrameRequestOfSubframe",
            Self::DevToolsSessionStateTooLarge => "DevToolsSessionStateTooLarge",
            Self::InvalidPostData => "InvalidPostData",
            Self::InvalidClipboardRequest => "InvalidClipboardRequest",
            Self::InvalidFullscreenRequest => "InvalidFullscreenRequest",
            Self::UserActivationOfUnknownFrame => "UserActivationOfUnknownFrame",
            Self::InvalidStorageAccessRequest => "InvalidStorageAccessRequest",
            Self::InvalidPermissionQuery => "InvalidPermissionQuery",
            Self::InvalidTitle => "InvalidTitle",
            Self::InvalidSrcdoc => "InvalidSrcdoc",
            Self::Channel => "Channel",
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{BadMessageGuard, BadMessageReason};

    const ALL_REASONS: &[BadMessageReason] = &[
        BadMessageReason::FrameParentUnknown,
        BadMessageReason::FrameTokenInUse,
        BadMessageReason::DetachUnknownFrame,
        BadMessageReason::DetachMainFrame,
        BadMessageReason::NavigationOfUnknownFrame,
        BadMessageReason::NavigationByUnknownFrame,
        BadMessageReason::CommitOfUnknownFrame,
        BadMessageReason::SameDocumentOfUnknownFrame,
        BadMessageReason::DocumentOpenedInUnknownFrame,
        BadMessageReason::DocumentOpenedAtAnotherOrigin,
        BadMessageReason::SameDocumentToAnotherUrl,
        BadMessageReason::SrcdocOfUnknownFrame,
        BadMessageReason::FramePolicyOfUnknownFrame,
        BadMessageReason::InvalidFramePolicy,
        BadMessageReason::NewTabOfSandboxedFrame,
        BadMessageReason::DialogOfUnknownFrame,
        BadMessageReason::DialogOfSandboxedFrame,
        BadMessageReason::StateOfUnknownFrame,
        BadMessageReason::FocusUnknownFrame,
        BadMessageReason::ReferrerPolicyOfUnknownFrame,
        BadMessageReason::ContentSecurityPolicyOfUnknownFrame,
        BadMessageReason::InvalidContentSecurityPolicy,
        BadMessageReason::CommitOfNoNavigation,
        BadMessageReason::CommitOfAnotherUrl,
        BadMessageReason::DocumentRequest,
        BadMessageReason::UnknownLoader,
        BadMessageReason::WorkerLoaderMismatch,
        BadMessageReason::IndexedDbLoaderMismatch,
        BadMessageReason::InvalidIndexedDbRequest,
        BadMessageReason::InvalidBlobRequest,
        BadMessageReason::InvalidWebSocketRequest,
        BadMessageReason::InvalidEventSourceRequest,
        BadMessageReason::InvalidBroadcastChannelRequest,
        BadMessageReason::WorkerTokenInUse,
        BadMessageReason::NoInitiator,
        BadMessageReason::InitiatorMismatch,
        BadMessageReason::TrustedParamsFromRenderer,
        BadMessageReason::ReferrerHeaderFromRenderer,
        BadMessageReason::InvalidReferrer,
        BadMessageReason::CookiesOfOpaqueOrigin,
        BadMessageReason::CookieUrlMismatch,
        BadMessageReason::BlobUrlOriginMismatch,
        BadMessageReason::BlobUrlTaken,
        BadMessageReason::FontRequest,
        BadMessageReason::FrameSink(protocol::viz::InvalidFrameSinkMsg::NoRenderPass),
        BadMessageReason::UnknownFrameSink,
        BadMessageReason::SharedImagesPastLimit,
        BadMessageReason::FrameSinkChannel,
        BadMessageReason::NotReadingViz,
        BadMessageReason::VideoDecoder,
        BadMessageReason::WebGl,
        BadMessageReason::GpuRaster,
        BadMessageReason::SecondAudioChannel,
        BadMessageReason::AudioRequest(audio::BadAudioRequest::NoStream),
        BadMessageReason::NotReadingAudio,
        BadMessageReason::UnknownLocalRoot,
        BadMessageReason::ProcessLockMismatch,
        BadMessageReason::PostMessageInvalidSourceOrigin,
        BadMessageReason::InvalidPortMessage,
        BadMessageReason::RemoteMainFrameRequestOfSubframe,
        BadMessageReason::DevToolsSessionStateTooLarge,
        BadMessageReason::InvalidPostData,
        BadMessageReason::InvalidClipboardRequest,
        BadMessageReason::InvalidFullscreenRequest,
        BadMessageReason::UserActivationOfUnknownFrame,
        BadMessageReason::InvalidStorageAccessRequest,
        BadMessageReason::InvalidPermissionQuery,
        BadMessageReason::InvalidTitle,
        BadMessageReason::InvalidSrcdoc,
        BadMessageReason::Channel,
    ];

    /// Shrink-only set of legacy reasons awaiting sender-side guards or
    /// interleaving tolerance. Every `BadMessageReason` is now audited and
    /// classified as `SenderChecked` or `CompromisedOnly`.
    const LEGACY_PENDING_ALLOWED: &[&str] = &[];

    #[test]
    fn sender_guard_entries_are_populated_and_legacy_set_is_locked() {
        let mut seen_names = BTreeSet::new();
        let mut actual_legacy = BTreeSet::new();

        for &reason in ALL_REASONS {
            let name = reason.name();
            assert!(
                seen_names.insert(name),
                "duplicate entry `{name}` in ALL_REASONS"
            );
            match reason.sender_guard() {
                BadMessageGuard::SenderChecked { check, test } => {
                    assert!(
                        !check.trim().is_empty(),
                        "{name}: SenderChecked.check must be non-empty"
                    );
                    assert!(
                        !test.trim().is_empty(),
                        "{name}: SenderChecked.test must be non-empty"
                    );
                }
                BadMessageGuard::CompromisedOnly { note } => {
                    assert!(
                        !note.trim().is_empty(),
                        "{name}: CompromisedOnly.note must be non-empty"
                    );
                }
                BadMessageGuard::LegacyPending { note } => {
                    assert!(
                        !note.trim().is_empty(),
                        "{name}: LegacyPending.note must be non-empty"
                    );
                    actual_legacy.insert(name);
                }
            }
        }

        let expected_legacy: BTreeSet<&str> = LEGACY_PENDING_ALLOWED.iter().copied().collect();
        assert_eq!(
            actual_legacy, expected_legacy,
            "LegacyPending set changed: never add new variants to LegacyPending, and remove migrated entries from LEGACY_PENDING_ALLOWED"
        );
    }
}
