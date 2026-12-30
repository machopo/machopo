//! What a renderer may send that breaks one of the browser's checks, and
//! what may look as if it did but doesn't: a table, a row a case, each
//! sent by a renderer the test speaks for (`fake_renderer`) from where a
//! renderer would be (its document committed, or not yet), and what it
//! comes to. A check added is a row added.
//!
//! What breaks a check ends the renderer, for the check's reason: a
//! renderer sends it only if it was taken over, and the browser can't
//! tell what else it would do. What doesn't (a message of something that
//! has just gone, which a renderer sends without knowing) is answered as
//! a renderer is, and the renderer stays.
//!
//! One test runs every row and says which came to something else, not
//! only the first. That the renderer's process is ended, and its tab
//! shows it gone, is `renderer_process`'s.

use browser::{BadMessageReason, StoragePartition};
use protocol::network::{RequestDestination, RequestMode, ResourceRequest};
use protocol::permissions_policy::{WireContainerPolicy, WirePolicyDeclaration};
use protocol::renderer::{
    MAX_MESSAGE_INLINE_BYTES, MAX_MESSAGE_OBJECTS, RendererHostMsg, RendererMsg, StorageKind,
    TransferableMessage,
};
use protocol::sandbox::SandboxFlags;
use protocol::{BoundedString, BoundedVec, LocalFrameToken};
use site::PermissionsPolicyFeature;

use crate::fake_renderer::{Committed, FakeRenderer};
use crate::navigation::{TIMEOUT, in_memory, server};

/// Where the renderer is when it sends a row's message.
#[derive(Debug, Clone, Copy)]
enum At {
    /// Its tab has just opened: its main frame has a document the
    /// browser had nothing committed for.
    Start,
    /// Its main frame has committed a page of the test's server, so the
    /// renderer has the page's loader.
    Committed,
}

/// What a row's message comes to.
#[derive(Clone, Copy)]
enum Comes {
    /// The browser refuses it, for this reason, and ends the renderer.
    Refused(BadMessageReason),
    /// The browser answers what this matches, and the renderer stays.
    Answered(fn(&RendererMsg) -> bool),
}

/// What a row's message is made from.
struct Context<'a> {
    page: Option<&'a Committed>,
    partition: &'a StoragePartition,
}

impl Context<'_> {
    /// The page committed, for a row from [`At::Committed`].
    fn page(&self) -> &Committed {
        self.page.expect("a row from a committed page")
    }

    /// The blob URL of the page's origin that another renderer registered
    /// before the page loaded.
    fn taken_blob_url(&self) -> String {
        let origin = url::Url::parse(&self.page().url)
            .expect("a page's URL")
            .origin();
        format!("blob:{}/taken", origin.ascii_serialization())
    }
}

#[derive(Clone, Copy)]
struct Case {
    name: &'static str,
    from: At,
    sends: fn(&Context) -> RendererHostMsg,
    comes: Comes,
    /// What else holds once it has come to that: `Err` says what doesn't.
    then: fn(&Context) -> Result<(), String>,
}

fn nothing_else(_: &Context) -> Result<(), String> {
    Ok(())
}

fn a_blob_url(cx: &Context, url: String) -> RendererHostMsg {
    RendererHostMsg::RegisterBlobUrl {
        worker: None,
        loader: cx.page().loader,
        url: protocol::BoundedUrl::try_new(url).unwrap(),
        mime_type: "text/html".into(),
        data: protocol::blob::BlobUrlData::Getter(ipc::getter::Getter::new(
            bytes::Bytes::from_static(b"<script>steal()</script>"),
        )),
    }
}

/// What a navigation to `url` would load, of the blob URLs registered.
fn blob_body(cx: &Context, url: &str) -> Option<Vec<u8>> {
    let navigation = ResourceRequest::try_new(url, RequestDestination::Document).unwrap();
    cx.partition
        .network()
        .read_blob_url(&navigation, None)
        .ok()
        .map(|response| response.body.to_vec())
}

fn a_child_frame_with_policy(cx: &Context, decl: WirePolicyDeclaration) -> RendererHostMsg {
    let mut container_policy = WireContainerPolicy::empty();
    container_policy
        .declarations
        .try_push(decl)
        .expect("one declaration fits within MAX_POLICY_DECLARATIONS");
    RendererHostMsg::DidCreateChildFrame {
        parent: cx.page().frame,
        frame: LocalFrameToken([0xCA; 16]),
        name: protocol::BoundedFrameName::new(),
        created_by_script: false,
        sandbox: SandboxFlags::NONE,
        container_policy,
    }
}

const ANOTHER_SITES_BLOB_URL: &str = "blob:https://elsewhere.test/x";

const CASES: &[Case] = &[
    Case {
        name: "cookies through a loader the browser never gave",
        from: At::Start,
        sends: |_| RendererHostMsg::SetCookie {
            loader: 999,
            url: protocol::BoundedUrl::try_new("https://example.test/").unwrap(),
            line: "a=b".into(),
        },
        comes: Comes::Refused(BadMessageReason::UnknownLoader),
        then: nothing_else,
    },
    Case {
        // As of a frame that has gone: its renderer's main thread waits
        // for the answer.
        name: "a storage area of a frame the browser's tree hasn't",
        from: At::Start,
        sends: |_| RendererHostMsg::OpenStorageArea {
            frame: LocalFrameToken([7; 16]),
            kind: StorageKind::Local,
            request_id: 1,
        },
        comes: Comes::Answered(|msg| {
            matches!(
                msg,
                RendererMsg::StorageAreaOpened {
                    request_id: 1,
                    area: None
                }
            )
        }),
        then: nothing_else,
    },
    Case {
        // Which would go by no CORS, and be no one's to block.
        name: "a request through the page's loader with no initiator",
        from: At::Committed,
        sends: |cx| {
            let mut request =
                ResourceRequest::try_new(&cx.page().url, RequestDestination::Empty).unwrap();
            request.mode = RequestMode::Cors;
            RendererHostMsg::FetchResource {
                request_id: 1,
                worker: None,
                loader: cx.page().loader,
                request,
            }
        },
        comes: Comes::Refused(BadMessageReason::NoInitiator),
        then: nothing_else,
    },
    Case {
        // Which a document of that site would take for its own.
        name: "a blob URL of another site through the page's loader",
        from: At::Committed,
        sends: |cx| a_blob_url(cx, ANOTHER_SITES_BLOB_URL.into()),
        comes: Comes::Refused(BadMessageReason::BlobUrlOriginMismatch),
        then: |cx| match blob_body(cx, ANOTHER_SITES_BLOB_URL) {
            None => Ok(()),
            Some(_) => Err("the blob URL is registered".into()),
        },
    },
    Case {
        name: "a blob URL of the page's origin another renderer has",
        from: At::Committed,
        sends: |cx| a_blob_url(cx, cx.taken_blob_url()),
        comes: Comes::Refused(BadMessageReason::BlobUrlTaken),
        then: |cx| match blob_body(cx, &cx.taken_blob_url()).as_deref() {
            Some(b"theirs") => Ok(()),
            body => Err(format!("the blob URL is no longer theirs: {body:?}")),
        },
    },
    Case {
        name: "a child frame created with an unknown permissions-policy feature",
        from: At::Committed,
        sends: |cx| {
            a_child_frame_with_policy(
                cx,
                WirePolicyDeclaration {
                    feature: 250,
                    matches_all: false,
                    matches_opaque_src: false,
                    matches_self: false,
                    allowed_origins: BoundedVec::new(),
                },
            )
        },
        comes: Comes::Refused(BadMessageReason::InvalidFramePolicy),
        then: nothing_else,
    },
    Case {
        name: "a child frame created with a subdomain wildcard in its container policy",
        from: At::Committed,
        sends: |cx| {
            let mut allowed_origins = BoundedVec::new();
            allowed_origins
                .try_push(
                    BoundedString::try_new("https://*.example.test".to_owned())
                        .expect("origin pattern fits"),
                )
                .expect("one origin fits");
            a_child_frame_with_policy(
                cx,
                WirePolicyDeclaration {
                    feature: PermissionsPolicyFeature::Geolocation as u8,
                    matches_all: false,
                    matches_opaque_src: false,
                    matches_self: false,
                    allowed_origins,
                },
            )
        },
        comes: Comes::Refused(BadMessageReason::InvalidFramePolicy),
        then: nothing_else,
    },
    Case {
        name: "a fullscreen request naming an unknown local frame token",
        from: At::Committed,
        sends: |_| RendererHostMsg::RequestFullscreen {
            request_id: 1,
            frame: LocalFrameToken([0xFE; 16]),
        },
        comes: Comes::Refused(BadMessageReason::InvalidFullscreenRequest),
        then: nothing_else,
    },
    Case {
        name: "a fullscreen exit naming an unknown local frame token",
        from: At::Committed,
        sends: |_| RendererHostMsg::ExitFullscreen {
            request_id: 2,
            frame: LocalFrameToken([0xFD; 16]),
            exits_document: true,
        },
        comes: Comes::Refused(BadMessageReason::InvalidFullscreenRequest),
        then: nothing_else,
    },
    Case {
        name: "a local fullscreen exit notification naming an unknown local frame token",
        from: At::Committed,
        sends: |_| RendererHostMsg::DidExitFullscreenLocal {
            frame: LocalFrameToken([0xFC; 16]),
            generation: 1,
        },
        comes: Comes::Refused(BadMessageReason::InvalidFullscreenRequest),
        then: nothing_else,
    },
    Case {
        name: "the user's acting in an unknown local frame token",
        from: At::Committed,
        sends: |_| RendererHostMsg::UpdateUserActivationState {
            frame: LocalFrameToken([0xFB; 16]),
            update: protocol::renderer::UserActivationUpdate::Notify,
        },
        comes: Comes::Refused(BadMessageReason::UserActivationOfUnknownFrame),
        then: nothing_else,
    },
    Case {
        // 4,097 ASCII bytes fit BoundedTitle's 12,288-byte wire limit but exceed
        // MAX_TITLE_UTF16_UNITS (4,096) UTF-16 code units.
        name: "a document title exceeding MAX_TITLE_UTF16_UNITS ASCII code units",
        from: At::Committed,
        sends: |_| {
            RendererHostMsg::UpdateTitle(
                protocol::BoundedTitle::try_new("a".repeat(protocol::MAX_TITLE_UTF16_UNITS + 1))
                    .expect("4097 ASCII bytes fit BoundedTitle wire limit"),
            )
        },
        comes: Comes::Refused(BadMessageReason::InvalidTitle),
        then: nothing_else,
    },
    Case {
        // 2,049 non-BMP emoji = 4,098 UTF-16 code units (8,196 UTF-8 bytes fits wire limit).
        name: "a document title exceeding MAX_TITLE_UTF16_UNITS via surrogate pairs",
        from: At::Committed,
        sends: |_| {
            RendererHostMsg::UpdateTitle(
                protocol::BoundedTitle::try_new(
                    "😀".repeat(protocol::MAX_TITLE_UTF16_UNITS / 2 + 1),
                )
                .expect("8196 UTF-8 bytes fit BoundedTitle wire limit"),
            )
        },
        comes: Comes::Refused(BadMessageReason::InvalidTitle),
        then: nothing_else,
    },
    Case {
        name: "a DidChangeSrcDoc payload carrying invalid UTF-8 bytes",
        from: At::Committed,
        sends: |cx| RendererHostMsg::DidChangeSrcDoc {
            frame: protocol::FrameToken::Local(cx.page().frame),
            srcdoc: protocol::BoundedSrcdoc::try_copy_from_slice(&[0xFF, 0xFE])
                .expect("two bytes fit BoundedSrcdoc"),
        },
        comes: Comes::Refused(BadMessageReason::InvalidSrcdoc),
        then: nothing_else,
    },
    Case {
        name: "a fetch request carrying a cross-origin referrer URL",
        from: At::Committed,
        sends: |cx| {
            let origin = url::Url::parse(&cx.page().url)
                .expect("page URL")
                .origin()
                .ascii_serialization();
            let mut request =
                ResourceRequest::try_new(&cx.page().url, RequestDestination::Empty).unwrap();
            request.mode = RequestMode::Cors;
            request.initiator = Some(origin);
            request.referrer = Some(protocol::Unverified::new(
                protocol::network::BoundedReferrerUrl::try_new(
                    "https://elsewhere.test/spoof".to_owned(),
                )
                .expect("spoofed referrer fits wire bound"),
            ));
            RendererHostMsg::FetchResource {
                request_id: 1,
                worker: None,
                loader: cx.page().loader,
                request,
            }
        },
        comes: Comes::Refused(BadMessageReason::InvalidReferrer),
        then: nothing_else,
    },
    Case {
        name: "a ClosePort naming an unknown port id",
        from: At::Committed,
        sends: |_| RendererHostMsg::ClosePort {
            port: protocol::PortId([0xFA; 16]),
        },
        comes: Comes::Refused(BadMessageReason::InvalidPortMessage),
        then: nothing_else,
    },
    Case {
        name: "a forged future AckPortEpoch",
        from: At::Committed,
        sends: |_| RendererHostMsg::AckPortEpoch(999),
        comes: Comes::Refused(BadMessageReason::InvalidPortMessage),
        then: nothing_else,
    },
    Case {
        name: "a DidOpenDocumentInputStream naming another origin",
        from: At::Committed,
        sends: |cx| RendererHostMsg::DidOpenDocumentInputStream {
            frame: cx.page().frame,
            url: Some(protocol::BoundedUrl::try_new("https://elsewhere.test/").unwrap()),
        },
        comes: Comes::Refused(BadMessageReason::DocumentOpenedAtAnotherOrigin),
        then: nothing_else,
    },
    Case {
        name: "a same-document navigation to another origin",
        from: At::Committed,
        sends: |cx| RendererHostMsg::DidCommitSameDocumentNavigation {
            frame: cx.page().frame,
            url: protocol::BoundedUrl::try_new("https://elsewhere.test/").unwrap(),
            replace: false,
            state: None,
            blobs: protocol::BoundedHistoryBlobs::new(),
            resolved_blobs_token: None,
            navigation_id: None,
        },
        comes: Comes::Refused(BadMessageReason::SameDocumentToAnotherUrl),
        then: nothing_else,
    },
    Case {
        name: "a fetch request carrying a mismatched initiator origin",
        from: At::Committed,
        sends: |cx| {
            let mut request =
                ResourceRequest::try_new(&cx.page().url, RequestDestination::Empty).unwrap();
            request.mode = RequestMode::Cors;
            request.initiator = Some("https://elsewhere.test".to_owned());
            RendererHostMsg::FetchResource {
                request_id: 1,
                worker: None,
                loader: cx.page().loader,
                request,
            }
        },
        comes: Comes::Refused(BadMessageReason::InitiatorMismatch),
        then: nothing_else,
    },
    Case {
        name: "cookies set for a URL of another origin than the loader",
        from: At::Committed,
        sends: |cx| RendererHostMsg::SetCookie {
            loader: cx.page().loader,
            url: protocol::BoundedUrl::try_new("https://elsewhere.test/").unwrap(),
            line: "a=b".into(),
        },
        comes: Comes::Refused(BadMessageReason::CookieUrlMismatch),
        then: nothing_else,
    },
    Case {
        name: "a blob drop naming an unknown host blob id",
        from: At::Committed,
        sends: |_| {
            RendererHostMsg::Blob(protocol::blob::BlobHostRequest::Drop {
                id: protocol::blob::WireBlobId::Host(999_999),
            })
        },
        comes: Comes::Refused(BadMessageReason::InvalidBlobRequest),
        then: nothing_else,
    },
    Case {
        name: "an EventSource fetch with an invalid newline Last-Event-ID",
        from: At::Committed,
        sends: |cx| {
            let origin = url::Url::parse(&cx.page().url)
                .expect("page URL")
                .origin()
                .ascii_serialization();
            let mut request =
                ResourceRequest::try_new(&cx.page().url, RequestDestination::Empty).unwrap();
            request.mode = RequestMode::Cors;
            request.initiator = Some(origin);
            request.stream_response = true;
            request.event_source = Some(protocol::network::EventSourceRequest {
                last_event_id: Some("bad\nid".to_owned()),
            });
            RendererHostMsg::FetchResource {
                request_id: 1,
                worker: None,
                loader: cx.page().loader,
                request,
            }
        },
        comes: Comes::Refused(BadMessageReason::InvalidEventSourceRequest),
        then: nothing_else,
    },
    Case {
        name: "a BroadcastChannel register with invalid channel_id 0",
        from: At::Committed,
        sends: |cx| {
            RendererHostMsg::BroadcastChannel(
                protocol::broadcast_channel::BroadcastChannelHostRequest::Register {
                    channel_id: 0,
                    loader: cx.page().loader,
                    worker: None,
                    opaque_scope: None,
                    name: protocol::broadcast_channel::ChannelName::try_new("ch").unwrap(),
                },
            )
        },
        comes: Comes::Refused(BadMessageReason::InvalidBroadcastChannelRequest),
        then: nothing_else,
    },
    Case {
        name: "a BroadcastChannel message holding more of itself than a message may",
        from: At::Committed,
        sends: |_| {
            RendererHostMsg::BroadcastChannel(
                protocol::broadcast_channel::BroadcastChannelHostRequest::PostMessage {
                    channel_id: 1,
                    local_token: None,
                    message: protocol::renderer::CloneableMessage {
                        data: protocol::RelayBuffer::copy_from_slice(&vec![
                            0;
                            MAX_MESSAGE_INLINE_BYTES
                                + 1
                        ]),
                        ..Default::default()
                    },
                },
            )
        },
        comes: Comes::Refused(BadMessageReason::InvalidBroadcastChannelRequest),
        then: nothing_else,
    },
    Case {
        name: "a font fallback request with a non-alphabetic ISO-15924 script tag",
        from: At::Committed,
        sends: |_| RendererHostMsg::GetFontFallback {
            script: *b"1234",
            language: None,
            request_id: 1,
        },
        comes: Comes::Refused(BadMessageReason::FontRequest),
        then: nothing_else,
    },
    Case {
        name: "a DevToolsSessionState exceeding DevToolsSessionState::MAX_BYTES",
        from: At::Committed,
        sends: |_| RendererHostMsg::DevToolsSessionState {
            session: "s1".to_owned(),
            state: protocol::renderer::DevToolsSessionState::try_encode(
                &protocol::renderer::DevToolsSessionStatePayload {
                    agents: vec![(
                        "Overlay".to_owned(),
                        "x".repeat(protocol::renderer::DevToolsSessionState::MAX_BYTES + 1),
                    )],
                    engine: None,
                },
            )
            .expect("within wire budget"),
        },
        comes: Comes::Refused(BadMessageReason::DevToolsSessionStateTooLarge),
        then: nothing_else,
    },
    Case {
        name: "a BeginNavigation carrying PostData to a non-HTTP(S) URL",
        from: At::Committed,
        sends: |cx| RendererHostMsg::BeginNavigation {
            frame: protocol::FrameToken::Local(cx.page().frame),
            initiator: cx.page().frame,
            id: 1,
            kind: protocol::renderer::BeginNavigationKind::To {
                url: protocol::BoundedUrl::try_new("data:text/html,hi").unwrap(),
                replace: false,
                post_data: Some(protocol::network::PostData::inline(
                    "text/plain".to_owned(),
                    protocol::BigBuffer::copy_from_slice(b"body"),
                )),
                form_submission: false,
            },
            devtools_initiator: None,
            history_in_new_child_frame: false,
            load_flags: protocol::network::LoadFlags::default(),
            has_user_activation: false,
            referrer_policy: protocol::network::ReferrerPolicy::Default,
        },
        comes: Comes::Refused(BadMessageReason::InvalidPostData),
        then: nothing_else,
    },
    Case {
        name: "a RouteMessageEvent carrying a spoofed cross-origin source_origin",
        from: At::Committed,
        sends: |cx| RendererHostMsg::RouteMessageEvent {
            source: Some(cx.page().frame),
            source_origin: protocol::Unverified::new(
                protocol::BoundedUrl::try_new("https://elsewhere.test").unwrap(),
            ),
            target: protocol::RemoteFrameToken([0xCC; 16]),
            target_origin: None,
            message: protocol::renderer::TransferableMessage::default(),
        },
        comes: Comes::Refused(BadMessageReason::PostMessageInvalidSourceOrigin),
        then: nothing_else,
    },
    Case {
        name: "a RouteMessageEvent holding more of itself than a message may",
        from: At::Committed,
        sends: |cx| RendererHostMsg::RouteMessageEvent {
            source: Some(cx.page().frame),
            source_origin: protocol::Unverified::new(page_origin(cx)),
            target: protocol::RemoteFrameToken([0xCC; 16]),
            target_origin: None,
            message: TransferableMessage {
                message: protocol::renderer::CloneableMessage {
                    data: protocol::RelayBuffer::copy_from_slice(&vec![
                        0;
                        MAX_MESSAGE_INLINE_BYTES + 1
                    ]),
                    ..Default::default()
                },
                ..Default::default()
            },
        },
        comes: Comes::Refused(BadMessageReason::InvalidPortMessage),
        then: nothing_else,
    },
    Case {
        name: "a PostPortMessage carrying more objects than a message may",
        from: At::Committed,
        sends: |_| RendererHostMsg::PostPortMessage {
            from: protocol::PortId([0xFB; 16]),
            message: TransferableMessage {
                offscreen_canvases: vec![
                    protocol::renderer::TransferredOffscreenCanvas::default();
                    MAX_MESSAGE_OBJECTS + 1
                ],
                ..Default::default()
            },
        },
        comes: Comes::Refused(BadMessageReason::InvalidPortMessage),
        then: nothing_else,
    },
];

/// The origin of the page `cx` committed, as its renderer says it.
fn page_origin(cx: &Context) -> protocol::BoundedUrl {
    let url = url::Url::parse(&cx.page().url).expect("the page's URL parses");
    protocol::BoundedUrl::try_new(url.origin().ascii_serialization())
        .expect("an origin fits a URL's bound")
}

#[test]
fn what_a_renderer_sends_comes_to_what_its_row_says() {
    let server = server(&[("/", net::test_server::Route::ok("text/html", "page"))]);
    let page = server.url("/");
    let wrong: Vec<String> = CASES
        .iter()
        .filter_map(|case| {
            run(case, &page)
                .err()
                .map(|why| format!("{}: {why}", case.name))
        })
        .collect();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// Sends `case`'s message from where it says, in a tab and storage of its
/// own, and checks what it comes to.
fn run(case: &Case, page: &str) -> Result<(), String> {
    let partition = in_memory();
    let origin = url::Url::parse(page).expect("a page's URL").origin();
    partition
        .network()
        .register_blob_url(
            u64::MAX,
            None,
            net::BlobPartition::StorageKey(site::StorageKey::first_party(&origin)),
            &format!("blob:{}/taken", origin.ascii_serialization()),
            "text/plain".into(),
            b"theirs"[..].into(),
            net::policy_container::PolicyContainer::default(),
        )
        .map_err(|e| format!("another renderer's blob URL: {e:?}"))?;
    let mut renderer = FakeRenderer::new(partition.clone());
    let committed = match case.from {
        At::Start => None,
        At::Committed => Some(
            renderer
                .commit(page, TIMEOUT)
                .ok_or("the browser had no page committed")?,
        ),
    };
    if !renderer.refused.is_empty() {
        return Err(format!(
            "refused before it was sent: {:?}",
            renderer.refused
        ));
    }
    let msg = (case.sends)(&Context {
        page: committed.as_ref(),
        partition: &partition,
    });
    let from = renderer.heard.len();
    renderer.send(msg);
    match case.comes {
        Comes::Refused(reason) => {
            renderer.wait_for(TIMEOUT, |renderer| !renderer.refused.is_empty());
            if renderer.refused != [reason] {
                return Err(format!(
                    "refused for {:?}, not {reason:?}",
                    renderer.refused
                ));
            }
            if !renderer.web_contents.is_crashed() {
                return Err("refused, and its renderer not ended".into());
            }
        }
        Comes::Answered(answer) => {
            let answered = renderer.wait_for(TIMEOUT, |renderer| {
                !renderer.refused.is_empty() || renderer.heard[from..].iter().any(answer)
            });
            if !renderer.refused.is_empty() {
                return Err(format!("refused for {:?}", renderer.refused));
            }
            if !answered {
                return Err(format!("not answered: {:?}", &renderer.heard[from..]));
            }
            if renderer.web_contents.is_crashed() {
                return Err("answered, and its renderer ended".into());
            }
        }
    }
    (case.then)(&Context {
        page: committed.as_ref(),
        partition: &partition,
    })?;
    renderer.shutdown();
    Ok(())
}

#[test]
fn a_row_that_comes_to_something_else_is_wrong() {
    // The table's test fails when it should: for another reason, for an
    // answer where there is a refusal, for what else doesn't hold.
    let server = server(&[("/", net::test_server::Route::ok("text/html", "page"))]);
    let page = server.url("/");
    let [cookies, storage_area, ..] = CASES else {
        unreachable!("the table's first rows")
    };
    let another_reason = Case {
        comes: Comes::Refused(BadMessageReason::NoInitiator),
        ..*cookies
    };
    assert_eq!(
        run(&another_reason, &page),
        Err("refused for [UnknownLoader], not NoInitiator".into())
    );
    let answered = Case {
        comes: Comes::Answered(|_| true),
        ..*cookies
    };
    assert_eq!(
        run(&answered, &page),
        Err("refused for [UnknownLoader]".into())
    );
    let not_then = Case {
        then: |_| Err("what else".into()),
        ..*storage_area
    };
    assert_eq!(run(&not_then, &page), Err("what else".into()));
}
