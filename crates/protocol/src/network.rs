//! Network service messages (`services/network/public/mojom`): what a load
//! asks for and what comes back. The browser uses them for navigations,
//! and the renderer's subresource requests carry them over IPC.

use std::fmt;
use std::net::SocketAddr;

use crate::{BigBuffer, BoundedBigBuffer, BoundedVec, MaxWireLen};
use ipc::TimeTicks;
use ipc::getter::Getter;
use serde::{Deserialize, Serialize};

/// What a request is for (`network::mojom::RequestDestination`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum RequestDestination {
    Document,
    /// An iframe's document, which the renderer loads itself.
    Iframe,
    Style,
    Image,
    Font,
    /// An `<audio>` element's file.
    Audio,
    /// A `<video>` element's.
    Video,
    Script,
    /// A JSON module script (`with { type: "json" }`, Fetch's `json`).
    Json,
    /// A dedicated worker's script (Fetch's `worker`).
    Worker,
    /// A shared worker's script (Fetch's `sharedworker`).
    SharedWorker,
    /// A Reporting API or CSP violation report upload (Fetch's `report`).
    Report,
    /// `fetch()`'s (Fetch's empty destination).
    Empty,
}

impl RequestDestination {
    /// Whether Fetch / CSS / HTML permits a cross-origin referrer URL (such as
    /// a cross-origin stylesheet or ES module URL) for this destination.
    ///
    /// Every other destination (`Empty`, `Video`, `Worker`, etc.) must
    /// match the requesting loader's origin lock (or omit the referrer in
    /// opaque contexts).
    #[must_use]
    pub const fn allows_cross_origin_referrer(self) -> bool {
        matches!(
            self,
            Self::Style | Self::Image | Self::Font | Self::Script | Self::Json
        )
    }

    /// Fetch request destination string for COEP `corp` reports (unlike
    /// `Sec-Fetch-Dest`, Fetch's empty destination serializes as `""`).
    #[must_use]
    pub const fn as_report_str(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Iframe => "iframe",
            Self::Style => "style",
            Self::Image => "image",
            Self::Font => "font",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::Script => "script",
            Self::Json => "json",
            Self::Worker => "worker",
            Self::SharedWorker => "sharedworker",
            Self::Report => "report",
            Self::Empty => "",
        }
    }
}

/// What a redirect does to a request (`network::mojom::RedirectMode`,
/// Fetch's request redirect mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum RedirectMode {
    /// Followed, up to 20.
    Follow,
    /// A network error.
    Error,
    /// Not followed: the redirect response is the response, which the
    /// renderer makes an opaque-redirect one.
    Manual,
}

/// A request's mode (`network::mojom::RequestMode`, Fetch's request mode):
/// what it may do across origins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum RequestMode {
    /// Only to its initiator's origin (or a `data:` URL).
    SameOrigin,
    /// Anywhere, but another origin's response is opaque.
    NoCors,
    /// Anywhere the other origin allows (CORS).
    Cors,
    /// A document or iframe navigation: only the browser makes one
    /// (`kNavigate`); a renderer sending one is a bad message.
    Navigate,
}

/// A request's credentials mode (`network::mojom::CredentialsMode`): whether
/// cookies go with it and are taken from its responses (Fetch's "include
/// credentials"), and what CORS asks of the other origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum CredentialsMode {
    Omit,
    SameOrigin,
    Include,
}

/// What a response is to its request's initiator
/// (`network::mojom::FetchResponseType`, Fetch's response tainting), which
/// the network service decides; the renderer filters what script sees of
/// the response for it (an opaque `fetch()`'s body the network service
/// keeps back itself).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum ResponseTainting {
    /// Its own origin's, a `data:` URL's, or the browser's own request's:
    /// as it came.
    Basic,
    /// Another origin's, that origin allowing it: only the headers it
    /// exposes.
    Cors,
    /// Another origin's, without CORS: script sees nothing of it (a
    /// `fetch()`'s has no status, headers or body); a subresource's keeps
    /// its body for the renderer to use.
    Opaque,
}

/// Maximum UTF-8 byte length accepted for an `EventSource` `Last-Event-ID`
/// header (enforced identically in both the renderer and browser
/// `check_request`).
pub const MAX_LAST_EVENT_ID_BYTES: usize = 64 * 1024;

/// Extra metadata attached to a `ResourceRequest` originated by WHATWG HTML's
/// `EventSource` (`CorsPreflightPolicy::kPreventPreflight` in Chromium): the
/// browser validates that the request is a strict `GET` CORS stream carrying
/// only `Accept: text/event-stream`, and the network service appends
/// `last_event_id` (raw UTF-8 bytes) after CORS preflight evaluation and waives
/// the default body idle read timeout.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct EventSourceRequest {
    /// Reconnection `Last-Event-ID` value (UTF-8; `None` or empty omits the
    /// header). Must not contain `\r`, `\n`, or `\0` and must not exceed
    /// [`MAX_LAST_EVENT_ID_BYTES`].
    #[wire_len(legacy_unbounded)]
    pub last_event_id: Option<String>,
}

impl EventSourceRequest {
    /// Whether `id` is a valid `Last-Event-ID` wire value (no CR, LF, or NUL
    /// and within [`MAX_LAST_EVENT_ID_BYTES`]).
    #[must_use]
    pub fn is_valid_last_event_id(id: &str) -> bool {
        id.len() <= MAX_LAST_EVENT_ID_BYTES
            && !id.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0'))
    }
}

/// `network::ResourceRequest`, trimmed to what we use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct ResourceRequest {
    pub url: crate::BoundedUrl,
    /// Normalized (`GET`, `POST`...), a token, not a forbidden method.
    #[wire_len(legacy_unbounded)]
    pub method: String,
    pub destination: RequestDestination,
    /// The headers script gave (`fetch()`'s), in order, none of them
    /// forbidden; the transport adds its own (`Accept` unless given,
    /// `User-Agent`).
    #[wire_len(legacy_unbounded)]
    pub headers: Vec<(String, String)>,
    /// Its initiator's origin (`request_initiator`), serialized (`null` for
    /// an opaque one); `None` for one the browser makes itself (a navigation),
    /// which goes by no CORS. A renderer's has one, or is a bad message, and
    /// goes by its `mode` and `credentials`.
    #[wire_len(legacy_unbounded)]
    pub initiator: Option<String>,
    /// Candidate referrer URL sent by a renderer before browser authorization
    /// and policy stripping (`None` represents Fetch's `"no-referrer"`).
    /// Bounded to [`MAX_REFERRER_URL`] (4096 bytes) on the wire; the network
    /// service never reads this unverified claim directly—the browser validates
    /// and copies it into [`TrustedParams::referrer`].
    pub referrer: Option<crate::Unverified<BoundedReferrerUrl>>,
    /// Request-level referrer policy (W3C Referrer Policy, Chromium's
    /// `ResourceRequest::referrer_policy`). [`ReferrerPolicy::Default`] falls
    /// back to [`TrustedParams::referrer_policy`].
    pub referrer_policy: ReferrerPolicy,
    pub mode: RequestMode,
    pub credentials: CredentialsMode,
    /// Its body as a renderer sends it; `None` for a null body. The
    /// browser makes it the load's `net::UploadBody`, which is what `net`
    /// sends: `net` doesn't read this.
    pub body: Option<RequestBody>,
    pub redirect: RedirectMode,
    /// How it uses the HTTP cache (Chromium's `load_flags`, its cache
    /// bits): a renderer's say what `fetch()`'s `cache` and its document's
    /// load ask for (they only touch its own entries); a navigation's are
    /// the browser's, by the kind of navigation.
    pub load_flags: LoadFlags,
    /// Fetch's keepalive flag (`fetch()`'s `keepalive`): the browser goes
    /// on with the request though the renderer that asked goes first (a
    /// page's last word as it unloads; Chromium's `KeepAliveURLLoader`).
    pub keepalive: bool,
    /// Fetch's `use-CORS-preflight` flag: forces a CORS preflight (`OPTIONS`)
    /// on cross-origin CORS requests even when the method and headers are
    /// CORS-safelisted (set by `XMLHttpRequest` when `upload` has listeners).
    pub use_cors_preflight: bool,
    /// Deliver the response progressively via `RendererMsg::ResourceResponseHead`
    /// (with an `ipc::data_pipe::Consumer`) and `RendererMsg::ResourceComplete`
    /// instead of a single whole-body `RendererMsg::ResourceResponse`.
    pub stream_response: bool,
    /// Upgrade insecure `http:` redirect targets to `https:` in `net`
    /// (Chromium's `network::ResourceRequest::upgrade_if_insecure`): set when
    /// the request is governed by `upgrade-insecure-requests` or Mixed Content
    /// Level 2 autoupgrading.
    pub upgrade_if_insecure: bool,
    /// Set for WHATWG HTML `EventSource` requests; validated strictly by the
    /// browser before allowing CORS-preflight-exempt `Last-Event-ID` delivery
    /// and long-lived idle streaming.
    #[wire_len(legacy_unbounded)]
    pub event_source: Option<EventSourceRequest>,
    /// What only the browser gives a request (Chromium's
    /// `ResourceRequest::TrustedParams`): none from a renderer, whose
    /// requests the browser gives their document's loader's (one a
    /// renderer sends with them is a bad message).
    #[wire_len(legacy_unbounded)]
    pub trusted: Option<TrustedParams>,
}

/// Where a request comes from as the browser knows it, for its cookies
/// (Chromium's `IsolationInfo` in its `TrustedParams`, or its
/// `URLLoaderFactoryParams`'): the site it is first party to, none for a
/// third party's (`SiteForCookies`, null), and the top-level frame's site,
/// none for an opaque one; each serialized (`https://example.com`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct TrustedParams {
    #[wire_len(legacy_unbounded)]
    pub site_for_cookies: Option<String>,
    #[wire_len(legacy_unbounded)]
    pub top_frame_site: Option<String>,
    /// The site of the frame a subresource's request is for (the frame
    /// site of Chromium's `NetworkIsolationKey`), what its HTTP cache entry
    /// is kept under with `top_frame_site`; none for an opaque one, and for
    /// a navigation, whose frame site is its URL's at each hop, as the
    /// network service works out.
    #[wire_len(legacy_unbounded)]
    pub frame_site: Option<String>,
    /// The origin of the document that started it, serialized (`null` for
    /// an opaque one): a subresource's, its loader's (the
    /// `request_initiator` its lock checked); a navigation's, the frame's
    /// that asked for it; none for one the browser starts itself (the
    /// address typed), which is same-site with anything. Not the request's
    /// `initiator`, which also makes it go by CORS.
    #[wire_len(legacy_unbounded)]
    pub initiator: Option<String>,
    /// A navigation of the main frame (`is_main_frame_navigation`): its
    /// site for cookies and top-level site are its URL's at each hop, and a
    /// cross-site one still gets `Lax` cookies.
    pub is_main_frame_navigation: bool,
    /// A navigation triggered by user activation (`TrustedUrlRequestParams::
    /// has_user_activation`): browser-initiated navigations, or a page's
    /// initiated with transient user activation. Sent as `Sec-Fetch-User: ?1`
    /// for `RequestMode::Navigate` to potentially trustworthy URLs.
    pub has_user_activation: bool,
    /// The embedder policy of the document or worker whose loader a
    /// subresource's request goes through (Chromium's
    /// `ClientSecurityState::cross_origin_embedder_policy`), which its
    /// `no-cors` responses' `Cross-Origin-Resource-Policy` is checked by and
    /// its credentials go by; `unsafe-none` for a navigation, which the
    /// browser checks by its parent's.
    pub embedder_policy: CrossOriginEmbedderPolicy,
    /// The referrer policy of the environment whose policy container governs
    /// the request (Chromium's `PolicyContainerPolicies::referrer_policy`),
    /// used by the network service when [`ResourceRequest::referrer_policy`]
    /// is [`ReferrerPolicy::Default`].
    pub referrer_policy: ReferrerPolicy,
    /// Browser-verified candidate referrer URL (stripped of credentials and
    /// fragment, bounded to [`MAX_REFERRER_URL`]). Populated only by the
    /// browser—either computed directly for navigations/shared workers or
    /// validated from [`ResourceRequest::referrer`]—and read exclusively by
    /// `net`.
    pub referrer: Option<BoundedReferrerUrl>,
    /// Whether the initiating document or worker currently holds an active
    /// per-document Storage Access grant (`Document::hasStorageAccess` /
    /// `CookieSettingOverrides::kStorageAccessGrantEligible`). Populated only
    /// by the browser; unlocks unpartitioned `SameSite=None; Secure` cookies
    /// on same-site hops while the underlying `(embedded_site, top_frame_site)`
    /// grant remains valid.
    pub has_storage_access: bool,
}

/// Maximum byte length of a candidate referrer URL carried over IPC, matching
/// W3C Referrer Policy §8.3 step 6 (Chromium's `kMaxReferrerLength`).
pub const MAX_REFERRER_URL: usize = 4096;

/// Candidate referrer URL bounded to [`MAX_REFERRER_URL`] UTF-8 bytes on the wire.
pub type BoundedReferrerUrl = crate::BoundedString<MAX_REFERRER_URL>;

/// Sanitizes a candidate referrer URL into a [`BoundedReferrerUrl`] fitting
/// within [`MAX_REFERRER_URL`] bytes (W3C Referrer Policy §8.3 step 6 & §8.4).
pub fn sanitize_referrer_url(raw: &str) -> Option<BoundedReferrerUrl> {
    let sanitized = site::sanitize_referrer_url(raw, MAX_REFERRER_URL)?;
    BoundedReferrerUrl::try_new(sanitized).ok()
}

/// Maximum byte length of an HTML form `POST` body accepted over IPC.
pub const MAX_FORM_POST_BODY_BYTES: usize = 64 << 20;

/// Maximum byte length of an HTML form `POST` `Content-Type` header accepted
/// over IPC.
pub const MAX_FORM_POST_CONTENT_TYPE_BYTES: usize = 256;

/// One segment of a structured request or HTML form `POST` body crossed over
/// IPC (analogous to Chromium's `network::DataElement`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum RequestBodyPart {
    /// Inline byte slice uploaded with the request message.
    Data(#[wire_len(legacy_unbounded)] BigBuffer),
    /// Slice of a browser-managed blob granted to the sending renderer.
    Blob {
        id: crate::blob::WireBlobId,
        offset: u64,
        len: u64,
    },
    /// Placeholder produced when a locally broken blob was serialized into the
    /// body; fails the load cleanly as a network error instead of a bad message.
    Broken,
}

/// The most of an upload's bytes its request carries (64 KiB): past that,
/// the renderer keeps them, and the browser pulls them each attempt, so
/// that it holds no more of a request in flight than this.
pub const MAX_INLINE_UPLOAD_BYTES: usize = 64 << 10;

/// One part of a body a renderer is about to send ([`RequestBody::of`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Upload {
    Data(BigBuffer),
    /// A slice of a browser-managed blob granted to the renderer.
    Blob {
        id: crate::blob::WireBlobId,
        offset: u64,
        len: u64,
    },
    /// A blob that broke in the renderer: the load fails as a network
    /// error, not as a bad message.
    Broken,
}

/// A request's body as a renderer sends it (Chromium's
/// `network::ResourceRequestBody`): its parts, in order. Of its bytes,
/// the message carries at most [`MAX_INLINE_UPLOAD_BYTES`] in all, in one
/// run its parts take from in turn, so that its bound as a type is that
/// and not that times its parts; the rest are getters the browser pulls.
/// A body whose parts don't take all of the run, or more, doesn't decode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
#[serde(try_from = "WireRequestBody")]
pub struct RequestBody {
    /// The bytes of its `Inline` parts, one after another.
    inline: BoundedBigBuffer<MAX_INLINE_UPLOAD_BYTES>,
    parts: BoundedVec<UploadPart, { crate::blob::MAX_BLOB_ITEMS }>,
}

/// A part of a [`RequestBody`] as it crosses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum UploadPart {
    /// The next this many bytes of the body's run in the message.
    Inline(u32),
    /// Bytes the renderer keeps, which the browser pulls.
    Getter(Getter),
    /// A slice of a browser-managed blob granted to the renderer.
    Blob {
        id: crate::blob::WireBlobId,
        offset: u64,
        len: u64,
    },
    /// A blob that broke in the renderer.
    Broken,
}

/// A [`RequestBody`] as it decodes, before its parts are checked against
/// its run of bytes: the same fields, so the same bound.
#[derive(Deserialize)]
struct WireRequestBody {
    inline: BoundedBigBuffer<MAX_INLINE_UPLOAD_BYTES>,
    parts: BoundedVec<UploadPart, { crate::blob::MAX_BLOB_ITEMS }>,
}

/// A body whose parts don't take exactly its run of bytes.
#[derive(Debug)]
pub struct InlineMismatch;

impl fmt::Display for InlineMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the parts of a request body don't take its bytes")
    }
}

impl TryFrom<WireRequestBody> for RequestBody {
    type Error = InlineMismatch;

    fn try_from(wire: WireRequestBody) -> Result<Self, InlineMismatch> {
        let mut taken: usize = 0;
        for part in wire.parts.as_slice() {
            if let UploadPart::Inline(len) = part {
                // No more than the run, which is 64 KiB: a sum past it is
                // the mismatch it is.
                let len = usize::try_from(*len).map_err(|_| InlineMismatch)?;
                taken = taken.checked_add(len).ok_or(InlineMismatch)?;
            }
        }
        if taken != wire.inline.len() {
            return Err(InlineMismatch);
        }
        Ok(Self {
            inline: wire.inline,
            parts: wire.parts,
        })
    }
}

/// A part of a [`RequestBody`], its bytes in the message a slice of their
/// own ([`RequestBody::parts`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodyPart<'a> {
    Data(BigBuffer),
    Getter(&'a Getter),
    Blob {
        id: crate::blob::WireBlobId,
        offset: u64,
        len: u64,
    },
    Broken,
}

impl RequestBody {
    /// A body of `parts`, in order. A part of bytes goes in the message
    /// while the message carries no more than [`MAX_INLINE_UPLOAD_BYTES`]
    /// of them in all; past that, it is a getter, which keeps them here,
    /// not copied. Empty ones are left out. `None` past
    /// [`crate::blob::MAX_BLOB_ITEMS`] parts.
    pub fn of(parts: impl IntoIterator<Item = Upload>) -> Option<Self> {
        let mut run: Vec<BigBuffer> = Vec::new();
        let mut run_len: usize = 0;
        let mut wire = Vec::new();
        for part in parts {
            wire.push(match part {
                Upload::Data(bytes) if bytes.is_empty() => continue,
                Upload::Data(bytes) => {
                    match run_len
                        .checked_add(bytes.len())
                        .filter(|&len| len <= MAX_INLINE_UPLOAD_BYTES)
                        .zip(u32::try_from(bytes.len()).ok())
                    {
                        Some((len, part_len)) => {
                            run_len = len;
                            run.push(bytes);
                            UploadPart::Inline(part_len)
                        }
                        None => UploadPart::Getter(Getter::new(bytes.into_bytes())),
                    }
                }
                Upload::Blob { id, offset, len } => UploadPart::Blob { id, offset, len },
                Upload::Broken => UploadPart::Broken,
            });
        }
        // One run of one part is that part's bytes, not copied.
        let inline = joined(run);
        Some(Self {
            inline: BoundedBigBuffer::try_new(inline).ok()?,
            parts: BoundedVec::try_new(wire).ok()?,
        })
    }

    /// Its parts, in order.
    pub fn parts(&self) -> impl Iterator<Item = BodyPart<'_>> {
        let run = self.inline.as_bytes();
        let mut at: usize = 0;
        self.parts.as_slice().iter().map(move |part| match part {
            UploadPart::Inline(len) => {
                // Decoding and `of` both make the parts take exactly the
                // run; were it not so, the load fails rather than this.
                let end = usize::try_from(*len)
                    .ok()
                    .and_then(|len| at.checked_add(len))
                    .filter(|&end| end <= run.len());
                match end {
                    Some(end) => {
                        let bytes = run.slice(at..end);
                        at = end;
                        BodyPart::Data(bytes.into())
                    }
                    None => BodyPart::Broken,
                }
            }
            UploadPart::Getter(getter) => BodyPart::Getter(getter),
            UploadPart::Blob { id, offset, len } => BodyPart::Blob {
                id: *id,
                offset: *offset,
                len: *len,
            },
            UploadPart::Broken => BodyPart::Broken,
        })
    }

    /// All its bytes, when they are bytes this end has (DevTools'
    /// `postData`): not when a part is a blob, or the peer's to pull.
    pub fn bytes(&self) -> Option<BigBuffer> {
        let mut pieces = Vec::new();
        for part in self.parts() {
            pieces.push(match part {
                BodyPart::Data(bytes) => bytes,
                BodyPart::Getter(getter) => getter.own_bytes()?.clone().into(),
                BodyPart::Blob { .. } | BodyPart::Broken => return None,
            });
        }
        Some(joined(pieces))
    }
}

/// `pieces` one after another: the one piece there is not copied.
fn joined(pieces: Vec<BigBuffer>) -> BigBuffer {
    match <[BigBuffer; 1]>::try_from(pieces) {
        Ok([one]) => one,
        Err(pieces) => {
            let mut joined = Vec::new();
            for piece in &pieces {
                joined.extend_from_slice(piece);
            }
            joined.into()
        }
    }
}

/// Sums the inline byte lengths across `parts`, returning `None` if the sum
/// overflows `usize` or exceeds `limit`.
pub fn request_body_inline_bytes_total(parts: &[RequestBodyPart], limit: usize) -> Option<usize> {
    let mut total: usize = 0;
    for part in parts {
        if let RequestBodyPart::Data(bytes) = part {
            total = total.checked_add(bytes.len())?;
            if total > limit {
                return None;
            }
        }
    }
    Some(total)
}

/// Serialized HTML `<form method="post">` entity body carried across IPC
/// (`BeginNavigationKind::To`, `RendererHostMsg::CreateNewWindow`) and stored
/// on `FrameNavigationEntry` for reload / back-forward replay (Chromium's
/// `network::ResourceRequestBody` + `content_type` equivalent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct PostData {
    #[wire_len(legacy_unbounded)]
    pub content_type: String,
    #[wire_len(legacy_unbounded)]
    pub body: BigBuffer,
    /// Non-empty when a `multipart/form-data` submission includes one or more
    /// browser-managed or broken blobs (mutually exclusive with a non-empty
    /// [`Self::body`]). Entries with non-empty `parts` are streamed once and
    /// not retained for session-history replay.
    #[wire_len(legacy_unbounded)]
    pub parts: Vec<RequestBodyPart>,
    /// Browser-internal token assigned on the IO thread when resolving
    /// [`Self::parts`] in FIFO order with `Drop`. Untrusted renderer messages
    /// must always leave this `None`.
    #[doc(hidden)]
    pub resolved_token: Option<u64>,
}

impl PostData {
    /// Creates an inline-only `PostData` payload with no remote blob segments.
    pub fn inline(content_type: String, body: BigBuffer) -> Self {
        Self {
            content_type,
            body,
            parts: Vec::new(),
            resolved_token: None,
        }
    }

    /// Returns `true` when this submission carries structured blob parts.
    pub fn has_blob_parts(&self) -> bool {
        !self.parts.is_empty()
    }

    /// Validates `content_type` and `body` size from an untrusted renderer:
    /// rejects oversized bodies/headers, control characters, and any MIME type
    /// outside the three HTML form submission encodings.
    pub fn check(&self) -> bool {
        self.check_with_limit(MAX_FORM_POST_BODY_BYTES)
    }

    fn check_with_limit(&self, max_body_bytes: usize) -> bool {
        if self.body.len() > max_body_bytes
            || self.content_type.len() > MAX_FORM_POST_CONTENT_TYPE_BYTES
            || !self
                .content_type
                .bytes()
                .all(|b| b.is_ascii() && (0x20..0x7f).contains(&b))
        {
            return false;
        }
        let is_multipart = self
            .content_type
            .strip_prefix("multipart/form-data; boundary=")
            .is_some_and(|boundary| {
                !boundary.is_empty()
                    && boundary.len() <= 70
                    && boundary
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
        if !self.parts.is_empty() {
            return is_multipart
                && self.body.is_empty()
                && self.parts.len() <= crate::blob::MAX_BLOB_ITEMS
                && request_body_inline_bytes_total(&self.parts, max_body_bytes).is_some();
        }
        is_multipart
            || self.content_type == "application/x-www-form-urlencoded"
            || self.content_type == "text/plain"
    }

    /// Whether an optional `post_data` payload is valid for a navigation to
    /// `url` (`POST` bodies are permitted only on `http:` / `https:` URLs).
    pub fn check_for_url(url: &str, post_data: Option<&Self>) -> bool {
        post_data.is_none_or(|data| data.check() && is_http_or_https_url(url))
    }
}

fn is_http_or_https_url(url: &str) -> bool {
    url.get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
        || url
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
}

pub use site::ReferrerPolicy;

/// A document's or worker's `Cross-Origin-Embedder-Policy` (Chromium's
/// `network::mojom::CrossOriginEmbedderPolicyValue`): whether what it
/// embeds of other origins has to say it may be (`require-corp`), or comes
/// without credentials if it doesn't (`credentialless`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, MaxWireLen)]
pub enum CrossOriginEmbedderPolicy {
    /// None asked for.
    #[default]
    UnsafeNone,
    /// A `no-cors` response of another origin has to have a
    /// `Cross-Origin-Resource-Policy` that allows it (none is as
    /// `same-origin`).
    RequireCorp,
    /// A `no-cors` request to another origin goes without credentials,
    /// and its response then needs no `Cross-Origin-Resource-Policy`.
    Credentialless,
}

impl CrossOriginEmbedderPolicy {
    /// Whether a document of it can be cross-origin isolated (HTML's
    /// "compatible with cross-origin isolation"; Chromium's
    /// `CompatibleWithCrossOriginIsolated`).
    pub fn compatible_with_cross_origin_isolation(self) -> bool {
        self != Self::UnsafeNone
    }
}

impl ResourceRequest {
    /// A `GET` of `url` for `destination`, with no headers of script's, no
    /// initiator and no body, following redirects.
    pub fn new(url: crate::BoundedUrl, destination: RequestDestination) -> Self {
        Self {
            url,
            method: "GET".to_owned(),
            destination,
            headers: Vec::new(),
            initiator: None,
            referrer: None,
            referrer_policy: ReferrerPolicy::Default,
            mode: RequestMode::NoCors,
            credentials: CredentialsMode::Include,
            body: None,
            redirect: RedirectMode::Follow,
            load_flags: LoadFlags::default(),
            keepalive: false,
            use_cors_preflight: false,
            stream_response: false,
            upgrade_if_insecure: false,
            event_source: None,
            trusted: None,
        }
    }

    /// Fallible constructor accepting an unchecked URL string, rejecting URLs
    /// past [`crate::MAX_URL_BYTES`].
    pub fn try_new(
        url: impl Into<String>,
        destination: RequestDestination,
    ) -> Result<Self, crate::TooLong> {
        Ok(Self::new(crate::BoundedUrl::try_new(url)?, destination))
    }

    /// Validates untrusted renderer fields when [`Self::event_source`] is set,
    /// preventing a compromised renderer from abusing the CORS-preflight
    /// exemption for arbitrary methods, headers, or bodies.
    #[must_use]
    pub fn is_valid_event_source_request(&self) -> bool {
        let Some(es) = &self.event_source else {
            return true;
        };
        let valid_headers = self.headers.len() == 1
            && self.headers.first().is_some_and(|(name, value)| {
                name.eq_ignore_ascii_case("accept")
                    && value.eq_ignore_ascii_case("text/event-stream")
            });
        self.method == "GET"
            && self.body.is_none()
            && self.stream_response
            && self.mode == RequestMode::Cors
            && self.destination == RequestDestination::Empty
            && self.redirect == RedirectMode::Follow
            && !self.keepalive
            && !self.use_cors_preflight
            && valid_headers
            && es
                .last_event_id
                .as_deref()
                .is_none_or(EventSourceRequest::is_valid_last_event_id)
    }
}

/// How a request uses the HTTP cache: Chromium's cache load flags
/// (`net/base/load_flags_list.h`), each its own; none is the normal use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct LoadFlags {
    /// Validated with the server even if fresh (`LOAD_VALIDATE_CACHE`: a
    /// reload; sends `Cache-Control: max-age=0`).
    pub validate_cache: bool,
    /// Not read from the cache, but stored (`LOAD_BYPASS_CACHE`: a reload
    /// that bypasses it; sends `Pragma: no-cache`, `Cache-Control:
    /// no-cache`).
    pub bypass_cache: bool,
    /// A stored response is used even if stale (`LOAD_SKIP_CACHE_VALIDATION`:
    /// back and forward).
    pub skip_cache_validation: bool,
    /// From the cache or not at all (`LOAD_ONLY_FROM_CACHE`):
    /// `ERR_CACHE_MISS` when it has nothing to use.
    pub only_from_cache: bool,
    /// Neither read from the cache nor stored (`LOAD_DISABLE_CACHE`).
    pub disable_cache: bool,
}

impl LoadFlags {
    /// The flags either has (`a | b`).
    pub fn union(self, other: Self) -> Self {
        Self {
            validate_cache: self.validate_cache || other.validate_cache,
            bypass_cache: self.bypass_cache || other.bypass_cache,
            skip_cache_validation: self.skip_cache_validation || other.skip_cache_validation,
            only_from_cache: self.only_from_cache || other.only_from_cache,
            disable_cache: self.disable_cache || other.disable_cache,
        }
    }
}

/// Fetch's "forbidden method": `CONNECT`, `TRACE`, `TRACK`, without regard
/// to ASCII case.
pub fn is_forbidden_method(method: &str) -> bool {
    ["CONNECT", "TRACE", "TRACK"]
        .iter()
        .any(|forbidden| forbidden.eq_ignore_ascii_case(method))
}

/// Fetch's "forbidden request-header" (`name`, `value`): one script may not
/// set on a request (Chromium's `cors::IsForbiddenRequestHeader`, which the
/// renderer and the network service both check): the browser's own
/// (`Host`, `Cookie`, `Origin`...), anything `Proxy-` or `Sec-`, and a
/// method override naming a forbidden method. Names without regard to
/// ASCII case.
pub fn is_forbidden_request_header(name: &str, value: &str) -> bool {
    const NAMES: &[&str] = &[
        "accept-charset",
        "accept-encoding",
        "access-control-request-headers",
        "access-control-request-method",
        "connection",
        "content-length",
        "cookie",
        "cookie2",
        "date",
        "dnt",
        "expect",
        "host",
        "keep-alive",
        "origin",
        "referer",
        "set-cookie",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
        "via",
    ];
    let lower = name.to_ascii_lowercase();
    if NAMES.contains(&lower.as_str()) || lower.starts_with("proxy-") || lower.starts_with("sec-") {
        return true;
    }
    let is_http_whitespace = |c: char| matches!(c, '\t' | '\n' | '\r' | ' ');
    matches!(
        lower.as_str(),
        "x-http-method" | "x-http-method-override" | "x-method-override"
    ) && value
        .split(',')
        .any(|method| is_forbidden_method(method.trim_matches(is_http_whitespace)))
}

/// Fetch's "CORS-unsafe request-header byte": a control character but a
/// tab, or one of `"():<>?@[\\]{}` and DEL.
fn is_cors_unsafe_request_header_byte(c: char) -> bool {
    (c < '\u{20}' && c != '\t') || "\"():<>?@[\\]{}\u{7f}".contains(c)
}

/// Fetch's "parse a single range header value", without whitespace: the
/// start and end of `bytes=start-end`, either one possibly empty but not
/// both, and the start no greater than the end.
pub fn parse_single_range(value: &str) -> Option<(Option<u64>, Option<u64>)> {
    let (unit, range) = value.split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (start, end) = range.split_once('-')?;
    let number = |digits: &str| -> Option<Option<u64>> {
        if digits.is_empty() {
            return Some(None);
        }
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok().map(Some)
    };
    let (start, end) = (number(start)?, number(end)?);
    match (start, end) {
        (None, None) => None,
        (Some(start), Some(end)) if start > end => None,
        range => Some(range),
    }
}

/// Fetch's "CORS-safelisted request-header" (`name`, `value`): one a
/// cross-origin request may carry without a preflight (Chromium's
/// `cors::IsCorsSafelistedHeader`). Each character of `value` is a byte.
pub fn is_cors_safelisted_request_header(name: &str, value: &str) -> bool {
    if value.chars().count() > 128 {
        return false;
    }
    match name.to_ascii_lowercase().as_str() {
        "accept" => !value.contains(is_cors_unsafe_request_header_byte),
        "accept-language" | "content-language" => value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " *,-.;=".contains(c)),
        "content-type" => {
            !value.contains(is_cors_unsafe_request_header_byte)
                && value.parse::<data_url::mime::Mime>().is_ok_and(|mime| {
                    matches!(
                        format!("{}/{}", mime.type_, mime.subtype).as_str(),
                        "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
                    )
                })
        }
        // Not a suffix range (`bytes=-500`).
        "range" => parse_single_range(value).is_some_and(|(start, _)| start.is_some()),
        _ => false,
    }
}

/// Fetch's "CORS-unsafe request-header names" of `headers`: those a
/// preflight has to ask the other origin for, lowercase, sorted, once
/// each. Every name counts once the safelisted values add up to more than
/// 1024 bytes.
pub fn cors_unsafe_request_header_names(headers: &[(String, String)]) -> Vec<String> {
    let mut unsafe_names = Vec::new();
    let mut potentially_unsafe = Vec::new();
    let mut safelisted_size: usize = 0;
    for (name, value) in headers {
        if is_cors_safelisted_request_header(name, value) {
            potentially_unsafe.push(name.to_ascii_lowercase());
            // Only compared with 1024: saturating doesn't change that.
            safelisted_size = safelisted_size.saturating_add(value.chars().count());
        } else {
            unsafe_names.push(name.to_ascii_lowercase());
        }
    }
    if safelisted_size > 1024 {
        unsafe_names.extend(potentially_unsafe);
    }
    unsafe_names.sort_unstable();
    unsafe_names.dedup();
    unsafe_names
}

/// Fetch's "no-CORS-safelisted request-header" (`name`, `value`): one
/// script may set on a `no-cors` request's headers.
pub fn is_no_cors_safelisted_request_header(name: &str, value: &str) -> bool {
    is_no_cors_safelisted_request_header_name(name)
        && is_cors_safelisted_request_header(name, value)
}

/// Fetch's "no-CORS-safelisted request-header name": `Accept`,
/// `Accept-Language`, `Content-Language`, `Content-Type`.
pub fn is_no_cors_safelisted_request_header_name(name: &str) -> bool {
    [
        "accept",
        "accept-language",
        "content-language",
        "content-type",
    ]
    .iter()
    .any(|safelisted| name.eq_ignore_ascii_case(safelisted))
}

/// Fetch's "privileged no-CORS request-header name": `Range`, which only
/// the browser may set on a `no-cors` request.
pub fn is_privileged_no_cors_request_header_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("range")
}

/// Fetch's "CORS-safelisted response-header name": what a CORS-filtered
/// response keeps, besides the names the server exposes.
pub fn is_cors_safelisted_response_header_name(name: &str) -> bool {
    [
        "cache-control",
        "content-language",
        "content-length",
        "content-type",
        "expires",
        "last-modified",
        "pragma",
    ]
    .iter()
    .any(|safelisted| name.eq_ignore_ascii_case(safelisted))
}

/// Fetch's "CORS-filtered response"'s headers: the safelisted ones and
/// those `Access-Control-Expose-Headers` names (all, for `*`, unless the
/// request's credentials mode is `include`).
pub fn cors_filtered_headers(
    headers: Vec<(String, String)>,
    credentials: CredentialsMode,
) -> Vec<(String, String)> {
    let exposed: Vec<String> = headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("access-control-expose-headers"))
        .flat_map(|(_, value)| value.split(','))
        .map(|name| name.trim().to_ascii_lowercase())
        .filter(|name| !name.is_empty())
        .collect();
    let all = exposed.iter().any(|name| name == "*") && credentials != CredentialsMode::Include;
    headers
        .into_iter()
        .filter(|(name, _)| {
            is_cors_safelisted_response_header_name(name)
                || all
                || exposed
                    .iter()
                    .any(|exposed| exposed.eq_ignore_ascii_case(name))
        })
        .collect()
}

/// Fetch's "CORS-safelisted method": `GET`, `HEAD` or `POST`.
pub fn is_cors_safelisted_method(method: &str) -> bool {
    matches!(method, "GET" | "HEAD" | "POST")
}

/// A response without its body (`network::mojom::URLResponseHead`): what
/// a load tells of first, the body following through a data pipe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct ResponseHead {
    /// The final URL, after redirects.
    #[wire_len(legacy_unbounded)]
    pub url: String,
    /// The HTTP status; 200 for `file:`.
    pub status: u16,
    /// The status line's reason phrase (Fetch's status message): the HTTP/1.x
    /// wire reason phrase (isomorphic-decoded) when preserved by the transport,
    /// else the status's canonical reason; `""` for HTTP/2+ and `file:`.
    #[wire_len(legacy_unbounded)]
    pub status_text: String,
    /// Whether it followed a redirect to get here (its URL list has more
    /// than one entry).
    pub redirected: bool,
    /// What it is to the initiator; its headers (and, for an opaque
    /// `fetch()`'s, everything) filtered for it.
    pub tainting: ResponseTainting,
    /// The `Content-Type` essence, lowercase (`text/html`); from the file
    /// extension for `file:`, sniffed when the server sent none.
    #[wire_len(legacy_unbounded)]
    pub mime_type: String,
    /// The `charset` parameter of `Content-Type`, as sent.
    #[wire_len(legacy_unbounded)]
    pub charset: Option<String>,
    /// Every response header in order, names lowercase; each byte of a
    /// value a character (Fetch's isomorphic decode).
    #[wire_len(legacy_unbounded)]
    pub headers: Vec<(String, String)>,
    /// When the parts of the request it answers happened (the last one,
    /// after redirects); none for a response the renderer made up itself.
    /// Told before the body came, its `response_end` is when the head
    /// came: the end is the load's [`CompletionStatus`]'s.
    pub timing: Option<LoadTiming>,
    /// The server's address, for HTTP (`URLResponseHead::remote_endpoint`).
    pub remote_address: Option<SocketAddr>,
    /// How it came, as DevTools names it (`connection_info`): `http/1.1`,
    /// `h2`, or the scheme (`file`, `data`, `blob`); empty for a response
    /// the renderer made up itself.
    #[wire_len(legacy_unbounded)]
    pub protocol: String,
    /// The bytes its head took on the wire (`URLResponseHead`'s
    /// `encoded_data_length`), as HTTP/1 writes it (HTTP/2's compressed
    /// headers aren't counted as such); 0 when it didn't come over the
    /// network.
    pub encoded_headers_length: u64,
    /// Whether the HTTP cache answered it, and how.
    pub cache_state: CacheState,
    /// Until when who has it may use it again without asking its server, in
    /// microseconds since the Unix epoch: long past for one to ask about
    /// each time; none for one not to be kept (`Cache-Control: no-store`)
    /// or that a server never gave. Told rather than left to who has it,
    /// as Chromium's renderer finds it out of the headers again: one place
    /// knows the rules, and `headers` may have been filtered (a CORS
    /// response's has no `Age` or `Vary`).
    pub fresh_until: Option<i64>,
    /// Whether every server on its way let the initiator's origin know its
    /// times and sizes (Fetch's "TAO check"; `URLResponseHead::
    /// timing_allow_passed`): who gives them to a page hides them unless it
    /// is so. False for a request of no initiator, which nobody asked them
    /// about.
    pub timing_allow_passed: bool,
    /// The `Referer` URL determined for the final hop (after policy stripping
    /// and redirect overrides), `None` when omitted. Single source of truth
    /// for `Document.referrer` on committed navigations.
    #[wire_len(legacy_unbounded)]
    pub effective_referrer: Option<String>,
    /// Target URL of the last leading permanent redirect (`301` or `308`)
    /// before any temporary redirect (`302`/`303`/`307`), used by
    /// `EventSource` to update its reconnection target URL per HTML §9.2.2.
    #[wire_len(legacy_unbounded)]
    pub permanent_redirect_url: Option<String>,
    /// Set by `net` when a third-party iframe navigation carrying a valid
    /// Storage Access grant (`Sec-Fetch-Storage-Access: inactive` or `active`)
    /// received `Activate-Storage-Access: load`, instructing the browser to
    /// initialize the committed document with `has_storage_access = true`.
    pub activate_storage_access_load: bool,
}

/// Whether the HTTP cache answered a request from a stored response, and
/// how (`URLResponseHead::was_fetched_via_cache` and `is_validated`; Fetch's
/// "cache state"). With how long the stored body is, in its codings, which
/// [`CompletionStatus`] doesn't tell: it took nothing on the wire.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum CacheState {
    #[default]
    NotCached,
    /// No server was asked.
    Local { body_length: u64 },
    /// Its server said it still holds (a `304`).
    Validated { body_length: u64 },
}

impl CacheState {
    /// Whether the cache answered: DevTools' `fromDiskCache`.
    pub fn is_cached(self) -> bool {
        self != Self::NotCached
    }
}

/// A response with the whole of its body, for those who take it in one
/// piece (subresources, `fetch()`): its head, and what
/// [`CompletionStatus`] would tell of the body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct ResourceResponse {
    #[wire_len(legacy_unbounded)]
    pub head: ResponseHead,
    /// The bytes its body took on the wire, before `Content-Encoding` was
    /// undone (`encoded_body_length`); 0 when it didn't come over the
    /// network.
    pub encoded_body_length: u64,
    /// Shared, not copied, with whoever else keeps it (DevTools' record of
    /// the response).
    #[wire_len(legacy_unbounded)]
    pub body: BigBuffer,
}

/// How a load ended (`network::URLLoaderCompletionStatus`): told last,
/// after the body's data pipe was closed, or instead of a response that
/// never came.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct CompletionStatus {
    /// Why it stopped short: before a response (none came), or with the
    /// body only partly through.
    #[wire_len(legacy_unbounded)]
    pub error: Option<NetError>,
    /// The bytes the body took on the wire, before `Content-Encoding` was
    /// undone (`encoded_body_length`); 0 when it didn't come over the
    /// network.
    pub encoded_body_length: u64,
    /// The bytes the body was, `Content-Encoding` undone
    /// (`decoded_body_length`): for whoever hasn't read it, or isn't given it
    /// (an opaque `fetch()`'s).
    pub decoded_body_length: u64,
    /// When the load ended (`completion_time`): the whole body had come,
    /// or it failed.
    pub completion_time: TimeTicks,
}

/// A redirect a load reached and waits at until told to follow it
/// (`net::RedirectInfo`, with the redirect's `URLResponseHead`): the
/// response that redirects, without its body, and the request it leads to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct RedirectInfo {
    /// Where the next request goes.
    #[wire_len(legacy_unbounded)]
    pub new_url: String,
    /// The next request's method: a `POST` may become a `GET`.
    #[wire_len(legacy_unbounded)]
    pub new_method: String,
    /// The redirect itself, as the server sent it (not filtered for the
    /// initiator); its body isn't read.
    #[wire_len(legacy_unbounded)]
    pub response: ResponseHead,
    /// Whether `net::url_loader` upgraded an insecure `http:` redirect target
    /// to `https:` due to `upgrade-insecure-requests` (Chromium's
    /// `net::RedirectInfo::insecure_scheme_was_upgraded`), used by
    /// `Content-Security-Policy-Report-Only` checks per W3C UIR §3.4.
    pub insecure_scheme_was_upgraded: bool,
}

/// When the parts of one request happened (`net::LoadTimingInfo`), on the
/// clock every process reads alike (`TimeTicks`), so the renderer and the
/// browser's DevTools session line them up with their own events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct LoadTiming {
    /// When the request started (DevTools' `requestTime`).
    pub request_start: TimeTicks,
    /// Resolving the server's name, if this request did: not for a
    /// connection it reused, or an IP address.
    pub dns: Option<TimeSpan>,
    /// Opening the connection, TLS included, if this request did (after
    /// resolving, if it resolved).
    pub connect: Option<TimeSpan>,
    /// When TLS started on that connection, if it has any; it ended with
    /// `connect`. None too if nobody could tell.
    pub ssl_start: Option<TimeTicks>,
    /// When the request could go out: once its connection was there, or its
    /// turn among its server's requests came, on one that was.
    pub send_start: TimeTicks,
    /// When the response's head had come.
    pub receive_headers_end: TimeTicks,
    /// When the whole body had come.
    pub response_end: TimeTicks,
}

/// A stretch of time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct TimeSpan {
    pub start: TimeTicks,
    pub end: TimeTicks,
}

/// A load that produced no response. The codes are Chromium's
/// (`net/base/net_error_list.h`), so error pages read the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum NetErrorCode {
    Failed,
    /// The load was stopped: a committed document's, as another commits
    /// in its frame or the frame goes.
    Aborted,
    FileNotFound,
    AccessDenied,
    InvalidUrl,
    UnknownUrlScheme,
    UnsafeRedirect,
    TooManyRedirects,
    InvalidRedirect,
    NameNotResolved,
    ConnectionRefused,
    ConnectionReset,
    ConnectionFailed,
    TimedOut,
    SslProtocolError,
    CertAuthorityInvalid,
    CertDateInvalid,
    CertCommonNameInvalid,
    CertInvalid,
    /// The body's `Content-Encoding` didn't decode.
    ContentDecodingFailed,
    /// A load that may only use the HTTP cache had nothing there to use.
    CacheMiss,
    /// The response said it isn't for whoever asked
    /// (`Cross-Origin-Resource-Policy`).
    BlockedByResponse,
    /// A renderer's opaque response that is plainly HTML, XML or JSON,
    /// which it may not have (opaque response blocking).
    BlockedByOrb,
    /// Blocked locally by a client security policy such as a blocked local
    /// control-server port or embedded credentials (Chromium's
    /// `ERR_BLOCKED_BY_CLIENT`).
    BlockedByClient,
    /// Blocked by Mixed Content Level 2 (Chromium's `ERR_BLOCKED_BY_CLIENT`
    /// with DevTools `blockedReason: "mixed-content"`).
    BlockedByMixedContent,
    /// Blocked because the target URL uses a Fetch §2.9 restricted bad port
    /// (Chromium's `ERR_UNSAFE_PORT`).
    UnsafePort,
    /// The browser has no room for what the load needs it to keep: a body
    /// it takes whole that one message can't carry, or that is past what
    /// it keeps for the renderer (Chromium's, for a process past its
    /// loads).
    InsufficientResources,
    /// A Content Security Policy of whoever asked refused the request
    /// (Chromium's `ERR_BLOCKED_BY_CSP`): where it led, if not what it
    /// asked for itself.
    BlockedByCsp,
}

impl NetErrorCode {
    /// The name Chromium shows, e.g. `ERR_CONNECTION_REFUSED`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Failed => "ERR_FAILED",
            Self::Aborted => "ERR_ABORTED",
            Self::FileNotFound => "ERR_FILE_NOT_FOUND",
            Self::AccessDenied => "ERR_ACCESS_DENIED",
            Self::InvalidUrl => "ERR_INVALID_URL",
            Self::UnknownUrlScheme => "ERR_UNKNOWN_URL_SCHEME",
            Self::UnsafeRedirect => "ERR_UNSAFE_REDIRECT",
            Self::TooManyRedirects => "ERR_TOO_MANY_REDIRECTS",
            Self::InvalidRedirect => "ERR_INVALID_REDIRECT",
            Self::NameNotResolved => "ERR_NAME_NOT_RESOLVED",
            Self::ConnectionRefused => "ERR_CONNECTION_REFUSED",
            Self::ConnectionReset => "ERR_CONNECTION_RESET",
            Self::ConnectionFailed => "ERR_CONNECTION_FAILED",
            Self::TimedOut => "ERR_TIMED_OUT",
            Self::SslProtocolError => "ERR_SSL_PROTOCOL_ERROR",
            Self::CertAuthorityInvalid => "ERR_CERT_AUTHORITY_INVALID",
            Self::CertDateInvalid => "ERR_CERT_DATE_INVALID",
            Self::BlockedByResponse => "ERR_BLOCKED_BY_RESPONSE",
            Self::BlockedByOrb => "ERR_BLOCKED_BY_ORB",
            Self::BlockedByClient | Self::BlockedByMixedContent => "ERR_BLOCKED_BY_CLIENT",
            Self::UnsafePort => "ERR_UNSAFE_PORT",
            Self::CertCommonNameInvalid => "ERR_CERT_COMMON_NAME_INVALID",
            Self::CertInvalid => "ERR_CERT_INVALID",
            Self::ContentDecodingFailed => "ERR_CONTENT_DECODING_FAILED",
            Self::CacheMiss => "ERR_CACHE_MISS",
            Self::InsufficientResources => "ERR_INSUFFICIENT_RESOURCES",
            Self::BlockedByCsp => "ERR_BLOCKED_BY_CSP",
        }
    }
}

/// Why a response was blocked, with `ERR_BLOCKED_BY_RESPONSE` (Chromium's
/// `network::mojom::BlockedByResponseReason`, the ones machopo has: none
/// of Document-Isolation-Policy's).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum BlockedByResponseReason {
    /// A sandboxed popup's navigation to a document with a
    /// `Cross-Origin-Opener-Policy` (Chromium's
    /// `kCoopSandboxedIFrameCannotNavigateToCoopPage`).
    CoopSandboxedIframeCannotNavigateToCoopPage,
    /// A child frame's document without an embedder policy compatible with
    /// cross-origin isolation in a parent with one (Chromium's
    /// `kCoepFrameResourceNeedsCoepHeader`); a dedicated worker's too.
    CoepFrameResourceNeedsCoepHeader,
    /// `Cross-Origin-Resource-Policy: same-origin`.
    CorpNotSameOrigin,
    /// No `Cross-Origin-Resource-Policy`, taken for `same-origin` by the
    /// embedder policy (Chromium's
    /// `kCorpNotSameOriginAfterDefaultedToSameOriginByCoep`).
    CorpNotSameOriginAfterDefaultedToSameOriginByCoep,
    /// `Cross-Origin-Resource-Policy: same-site`.
    CorpNotSameSite,
}

impl BlockedByResponseReason {
    /// What Blink puts after the error's name in its description
    /// (`ERR_BLOCKED_BY_RESPONSE.NotSameOrigin`).
    fn suffix(self) -> &'static str {
        match self {
            Self::CoopSandboxedIframeCannotNavigateToCoopPage => {
                "SandboxedIFrameCannotNavigateToOriginIsolatedPage"
            }
            Self::CoepFrameResourceNeedsCoepHeader => "ResponseNeedsCrossOriginEmbedderPolicy",
            Self::CorpNotSameOrigin => "NotSameOrigin",
            Self::CorpNotSameOriginAfterDefaultedToSameOriginByCoep => {
                "NotSameOriginAfterDefaultedToSameOriginByCoep"
            }
            Self::CorpNotSameSite => "NotSameSite",
        }
    }

    /// DevTools' `Network.BlockedReason`.
    fn devtools_name(self) -> &'static str {
        match self {
            Self::CoopSandboxedIframeCannotNavigateToCoopPage => {
                "coop-sandboxed-iframe-cannot-navigate-to-coop-page"
            }
            Self::CoepFrameResourceNeedsCoepHeader => "coep-frame-resource-needs-coep-header",
            Self::CorpNotSameOrigin => "corp-not-same-origin",
            Self::CorpNotSameOriginAfterDefaultedToSameOriginByCoep => {
                "corp-not-same-origin-after-defaulted-to-same-origin-by-coep"
            }
            Self::CorpNotSameSite => "corp-not-same-site",
        }
    }
}

/// A failed load: the code, plus a detail for logs and error pages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct NetError {
    pub code: NetErrorCode,
    #[wire_len(legacy_unbounded)]
    pub detail: String,
    /// Why, for `BlockedByResponse` (Chromium's
    /// `URLLoaderCompletionStatus::blocked_by_response_reason`): none for
    /// what the browser blocked of a navigation (`X-Frame-Options`, CSP).
    pub blocked_by_response: Option<BlockedByResponseReason>,
    /// Whether this failure came from CORS validation (Chromium's
    /// `URLLoaderCompletionStatus::cors_error_status`): keeps `code == Failed`
    /// (`ERR_FAILED`) while letting `EventSource` distinguish CORS rejections
    /// (fatal) from transient transport errors.
    pub is_cors_error: bool,
}

impl NetError {
    pub fn new(code: NetErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
            blocked_by_response: None,
            is_cors_error: false,
        }
    }

    /// `ERR_FAILED` caused by CORS validation.
    pub fn cors_blocked(detail: impl Into<String>) -> Self {
        Self {
            is_cors_error: true,
            ..Self::new(NetErrorCode::Failed, detail)
        }
    }

    /// `ERR_BLOCKED_BY_RESPONSE`, for `reason`.
    pub fn blocked_by_response(reason: BlockedByResponseReason, detail: impl Into<String>) -> Self {
        Self {
            blocked_by_response: Some(reason),
            ..Self::new(NetErrorCode::BlockedByResponse, detail)
        }
    }

    /// As DevTools and the console name it (Blink's
    /// `ResourceError::LocalizedDescription`): `net::` and the code's
    /// name, and the reason it was blocked, if there is one
    /// (`net::ERR_BLOCKED_BY_RESPONSE.NotSameOrigin`).
    pub fn error_text(&self) -> String {
        match self.blocked_by_response {
            Some(reason) => format!("net::{}.{}", self.code.name(), reason.suffix()),
            None => format!("net::{}", self.code.name()),
        }
    }

    /// DevTools' `Network.loadingFailed`'s `blockedReason`: a blocked
    /// response's reason, `other` for one without (as Chrome tells a
    /// frame `X-Frame-Options` refused), `csp` for what a Content Security
    /// Policy refused; none for any other error (ORB's included, as in
    /// Chrome).
    pub fn devtools_blocked_reason(&self) -> Option<&'static str> {
        match self.code {
            NetErrorCode::BlockedByResponse => Some(
                self.blocked_by_response
                    .map_or("other", BlockedByResponseReason::devtools_name),
            ),
            NetErrorCode::BlockedByCsp => Some("csp"),
            NetErrorCode::BlockedByMixedContent => Some("mixed-content"),
            _ => None,
        }
    }
}

pub type LoadResult = Result<ResourceResponse, NetError>;

#[cfg(test)]
mod request_body_tests {
    use super::*;
    use crate::blob::WireBlobId;

    fn bytes(len: usize, salt: u8) -> BigBuffer {
        (0..len)
            .map(|i| (i % 251) as u8 ^ salt)
            .collect::<Vec<_>>()
            .into()
    }

    fn blob() -> Upload {
        Upload::Blob {
            id: WireBlobId::Host(7),
            offset: 3,
            len: 5,
        }
    }

    #[test]
    fn bytes_go_in_the_message_up_to_64_kib_in_all_and_past_that_stay_as_getters() {
        let small = bytes(40 << 10, 1);
        let large = bytes(30 << 10, 2);
        let last = bytes(24 << 10, 3);
        let body = RequestBody::of([
            Upload::Data(small.clone()),
            Upload::Data(BigBuffer::new()),
            blob(),
            // Past 64 KiB with the first: a getter.
            Upload::Data(large.clone()),
            // 64 KiB with the first, just: in the message.
            Upload::Data(last.clone()),
            Upload::Broken,
        ])
        .unwrap();
        let parts: Vec<BodyPart<'_>> = body.parts().collect();
        let [
            BodyPart::Data(first),
            BodyPart::Blob { id, offset, len },
            BodyPart::Getter(getter),
            BodyPart::Data(third),
            BodyPart::Broken,
        ] = parts.as_slice()
        else {
            panic!("{parts:?}");
        };
        assert_eq!((first, third), (&small, &last));
        assert_eq!((*id, *offset, *len), (WireBlobId::Host(7), 3, 5));
        assert_eq!(getter.own_bytes(), Some(large.as_bytes()));
        assert_eq!(body.inline.len(), MAX_INLINE_UPLOAD_BYTES);

        // One part is its bytes, not copied.
        let whole = bytes(MAX_INLINE_UPLOAD_BYTES, 4);
        let body = RequestBody::of([Upload::Data(whole.clone())]).unwrap();
        assert_eq!(body.inline.as_bytes().as_ptr(), whole.as_ptr());
        // A byte more is a getter, nothing in the message.
        let over = bytes(MAX_INLINE_UPLOAD_BYTES + 1, 5);
        let body = RequestBody::of([Upload::Data(over.clone())]).unwrap();
        assert!(body.inline.is_empty());
        assert!(
            matches!(body.parts().next(), Some(BodyPart::Getter(getter)) if getter.own_bytes() == Some(over.as_bytes()))
        );
    }

    #[test]
    fn a_body_has_at_most_as_many_parts_as_a_blob() {
        let parts = |n| (0..n).map(|_| blob());
        assert!(RequestBody::of(parts(crate::blob::MAX_BLOB_ITEMS)).is_some());
        assert!(RequestBody::of(parts(crate::blob::MAX_BLOB_ITEMS + 1)).is_none());
        assert_eq!(RequestBody::of([]).unwrap().parts().count(), 0);
    }

    #[test]
    fn a_bodys_bytes_are_there_when_this_end_has_them_all() {
        let (a, b) = (bytes(10, 1), bytes(70 << 10, 2));
        let body = RequestBody::of([Upload::Data(a.clone()), Upload::Data(b.clone())]).unwrap();
        assert_eq!(body.bytes(), Some([&a[..], &b[..]].concat().into()));
        let one = RequestBody::of([Upload::Data(b.clone())]).unwrap();
        assert_eq!(one.bytes().map(|bytes| bytes.as_ptr()), Some(b.as_ptr()));
        assert_eq!(RequestBody::of([]).unwrap().bytes(), Some(BigBuffer::new()));
        for other in [blob(), Upload::Broken] {
            let body = RequestBody::of([Upload::Data(a.clone()), other]).unwrap();
            assert_eq!(body.bytes(), None);
        }
    }

    fn decode(body: &WireRequestBodyForTest) -> Result<RequestBody, ipc::core::frame::BadMessage> {
        let mut wire = Vec::new();
        ipc::codec::encode(body, &mut ipc::codec::NoRegions, &mut wire).unwrap();
        ipc::codec::decode(&wire, &mut ipc::codec::NoRegions)
    }

    /// What a renderer could write in place of a body.
    #[derive(Serialize)]
    struct WireRequestBodyForTest {
        inline: BigBuffer,
        parts: Vec<UploadPart>,
    }

    /// A body that couldn't be decoded nor made, its parts taking more than
    /// its bytes: the part past them is broken, not cut short, and reading
    /// it doesn't panic.
    #[test]
    fn a_part_past_a_bodys_bytes_is_broken() {
        let body = RequestBody {
            inline: BoundedBigBuffer::try_new(BigBuffer::from_static(b"abc")).unwrap(),
            parts: BoundedVec::try_new(vec![UploadPart::Inline(2), UploadPart::Inline(2)]).unwrap(),
        };
        assert_eq!(
            body.parts().collect::<Vec<_>>(),
            [
                BodyPart::Data(BigBuffer::from_static(b"ab")),
                BodyPart::Broken
            ]
        );
        assert_eq!(body.bytes(), None);
    }

    #[test]
    fn a_body_whose_parts_dont_take_its_bytes_exactly_doesnt_decode() {
        let body = |inline: &'static [u8], lens: &[u32]| WireRequestBodyForTest {
            inline: BigBuffer::from_static(inline),
            parts: lens.iter().map(|&len| UploadPart::Inline(len)).collect(),
        };
        let decoded = decode(&body(b"abcde", &[2, 3])).unwrap();
        let parts: Vec<_> = decoded.parts().collect();
        assert_eq!(
            parts,
            [
                BodyPart::Data(BigBuffer::from_static(b"ab")),
                BodyPart::Data(BigBuffer::from_static(b"cde"))
            ]
        );
        assert!(decode(&body(b"", &[])).is_ok());
        for (inline, lens) in [
            (&b"abcde"[..], &[2, 2][..]),
            (b"abcde", &[2, 4]),
            (b"abcde", &[]),
            (b"", &[1]),
            (b"a", &[u32::MAX, 2]),
        ] {
            let inline: &'static [u8] = Box::leak(inline.to_vec().into_boxed_slice());
            assert!(decode(&body(inline, lens)).is_err(), "{inline:?} {lens:?}");
        }
        // More than 64 KiB in the message doesn't decode either.
        let over = WireRequestBodyForTest {
            inline: BigBuffer::from(vec![0; MAX_INLINE_UPLOAD_BYTES + 1]),
            parts: vec![UploadPart::Inline((MAX_INLINE_UPLOAD_BYTES + 1) as u32)],
        };
        assert!(decode(&over).is_err());
    }

    #[test]
    fn a_body_is_bounded_by_its_bytes_in_the_message_and_its_parts() {
        const { assert!(RequestBody::IS_FULLY_BOUNDED) };
        // 64 KiB and 4,096 parts of at most a blob's slice each: some
        // hundreds of KiB, where a part of bytes each was 4,096 runs.
        let part = <UploadPart as MaxWireLen>::MAX_WIRE_LEN;
        assert!(part <= 32, "{part}");
        assert!(
            RequestBody::MAX_WIRE_LEN
                <= MAX_INLINE_UPLOAD_BYTES + 16 + part * crate::blob::MAX_BLOB_ITEMS
        );
    }
}

#[cfg(test)]
mod net_error_tests {
    use super::*;

    /// What DevTools is told of a load a policy refused: Chromium's name
    /// and `csp`; ORB's refusal has a name and no reason, a response
    /// blocked its own.
    #[test]
    fn a_load_a_policy_refused_is_named_and_given_its_reason() {
        let refused = NetError::new(NetErrorCode::BlockedByCsp, "");
        assert_eq!(NetErrorCode::BlockedByCsp.name(), "ERR_BLOCKED_BY_CSP");
        assert_eq!(
            NetErrorCode::BlockedByMixedContent.name(),
            "ERR_BLOCKED_BY_CLIENT"
        );
        assert_eq!(
            NetError::new(NetErrorCode::BlockedByMixedContent, "").error_text(),
            "net::ERR_BLOCKED_BY_CLIENT"
        );
        assert_eq!(
            NetError::new(NetErrorCode::BlockedByMixedContent, "").devtools_blocked_reason(),
            Some("mixed-content")
        );
        let default_req =
            ResourceRequest::try_new("https://example.test/resource", RequestDestination::Empty)
                .unwrap();
        assert!(!default_req.upgrade_if_insecure);
        assert_eq!(NetErrorCode::UnsafePort.name(), "ERR_UNSAFE_PORT");
        assert_eq!(
            NetError::new(NetErrorCode::UnsafePort, "").devtools_blocked_reason(),
            None
        );
        assert_eq!(refused.devtools_blocked_reason(), Some("csp"));
        assert_eq!(
            NetError::new(NetErrorCode::BlockedByOrb, "").devtools_blocked_reason(),
            None
        );
        assert_eq!(
            NetError::new(NetErrorCode::BlockedByResponse, "").devtools_blocked_reason(),
            Some("other")
        );
    }
}

#[cfg(test)]
mod post_data_tests {
    use super::*;

    fn post(ct: &str, body: &[u8]) -> PostData {
        PostData::inline(ct.to_owned(), BigBuffer::copy_from_slice(body))
    }

    #[test]
    fn validates_allowed_form_content_types_and_limits() {
        assert!(post("application/x-www-form-urlencoded", b"a=1").check());
        assert!(post("text/plain", b"a=1\r\n").check());
        assert!(
            post(
                "multipart/form-data; boundary=----WebKitFormBoundaryAbCdEf0123456789",
                b""
            )
            .check()
        );
        // Disallowed MIME types, header injection, and bad boundaries.
        assert!(!post("application/json", b"{}").check());
        assert!(!post("text/plain\r\nX-Injected: 1", b"").check());
        assert!(!post("text/plain; charset=utf-8", b"").check());
        assert!(!post("multipart/form-data; boundary=", b"").check());
        assert!(!post("multipart/form-data; boundary=a;x=1", b"").check());
        assert!(
            !post(
                &format!("multipart/form-data; boundary={}", "a".repeat(71)),
                b""
            )
            .check()
        );
        assert!(!post("text/plain", b"12345").check_with_limit(4));
        assert!(post("text/plain", b"1234").check_with_limit(4));
        // URL scheme restriction.
        let valid = post("text/plain", b"x");
        assert!(PostData::check_for_url(
            "https://example.test/p",
            Some(&valid)
        ));
        assert!(PostData::check_for_url(
            "HTTP://example.test/p",
            Some(&valid)
        ));
        assert!(!PostData::check_for_url(
            "javascript:alert(1)",
            Some(&valid)
        ));
        assert!(!PostData::check_for_url("data:text/html,hi", Some(&valid)));
        assert!(!PostData::check_for_url("file:///etc/passwd", Some(&valid)));
        assert!(PostData::check_for_url("data:text/html,hi", None));
    }

    #[test]
    fn validates_event_source_request_constraints() {
        let valid = || {
            let mut req =
                ResourceRequest::try_new("https://example.test/events", RequestDestination::Empty)
                    .unwrap();
            req.mode = RequestMode::Cors;
            req.stream_response = true;
            req.headers = vec![("Accept".to_owned(), "text/event-stream".to_owned())];
            req.event_source = Some(EventSourceRequest {
                last_event_id: Some("evt-42-…".to_owned()),
            });
            req
        };
        assert!(valid().is_valid_event_source_request());

        let mut bad_method = valid();
        bad_method.method = "POST".to_owned();
        assert!(!bad_method.is_valid_event_source_request());

        let mut with_body = valid();
        with_body.body = RequestBody::of([Upload::Data(BigBuffer::from_static(b"x"))]);
        assert!(!with_body.is_valid_event_source_request());

        let mut extra_header = valid();
        extra_header
            .headers
            .push(("X-Custom".to_owned(), "1".to_owned()));
        assert!(!extra_header.is_valid_event_source_request());

        let mut bad_accept = valid();
        bad_accept.headers = vec![("Accept".to_owned(), "*/*".to_owned())];
        assert!(!bad_accept.is_valid_event_source_request());

        let mut bad_mode = valid();
        bad_mode.mode = RequestMode::NoCors;
        assert!(!bad_mode.is_valid_event_source_request());

        let mut bad_dest = valid();
        bad_dest.destination = RequestDestination::Script;
        assert!(!bad_dest.is_valid_event_source_request());

        let mut not_stream = valid();
        not_stream.stream_response = false;
        assert!(!not_stream.is_valid_event_source_request());

        let mut keepalive = valid();
        keepalive.keepalive = true;
        assert!(!keepalive.is_valid_event_source_request());

        for bad_id in ["a\rb", "a\nb", "a\0b"] {
            let mut req = valid();
            req.event_source = Some(EventSourceRequest {
                last_event_id: Some(bad_id.to_owned()),
            });
            assert!(!req.is_valid_event_source_request(), "id={bad_id:?}");
        }

        let mut max_id = valid();
        max_id.event_source = Some(EventSourceRequest {
            last_event_id: Some("a".repeat(MAX_LAST_EVENT_ID_BYTES)),
        });
        assert!(max_id.is_valid_event_source_request());

        let mut over_id = valid();
        over_id.event_source = Some(EventSourceRequest {
            last_event_id: Some("a".repeat(MAX_LAST_EVENT_ID_BYTES + 1)),
        });
        assert!(!over_id.is_valid_event_source_request());
    }

    #[test]
    fn bounded_referrer_url_enforces_4096_byte_wire_limit_and_sanitizes() {
        assert_eq!(MAX_REFERRER_URL, 4096);
        let prefix = "https://a.example/";
        let exact = format!("{prefix}{}", "p".repeat(MAX_REFERRER_URL - prefix.len()));
        assert_eq!(exact.len(), MAX_REFERRER_URL);
        assert_eq!(
            sanitize_referrer_url(&exact).as_deref(),
            Some(exact.as_str())
        );

        let over = format!("{exact}x");
        assert_eq!(over.len(), MAX_REFERRER_URL + 1);
        assert!(BoundedReferrerUrl::try_new(over.clone()).is_err());
        assert_eq!(
            sanitize_referrer_url(&over).as_deref(),
            Some("https://a.example/")
        );

        // Wire deserialization rejects a forged string exceeding `MAX_REFERRER_URL`.
        let forged = "a".repeat(MAX_REFERRER_URL + 1);
        let mut wire = Vec::new();
        ipc::codec::encode(&forged, &mut ipc::codec::NoRegions, &mut wire).expect("encode");
        let decoded: Result<BoundedReferrerUrl, _> =
            ipc::codec::decode(&wire, &mut ipc::codec::NoRegions);
        assert!(
            decoded.is_err(),
            "BoundedReferrerUrl must reject 4097-byte wire string"
        );
    }

    #[test]
    fn request_destination_cross_origin_referrer_allowlist() {
        for allowed in [
            RequestDestination::Style,
            RequestDestination::Image,
            RequestDestination::Font,
            RequestDestination::Script,
            RequestDestination::Json,
        ] {
            assert!(
                allowed.allows_cross_origin_referrer(),
                "{allowed:?} should allow cross-origin referrer (CSS / module imports)"
            );
        }
        assert_eq!(RequestDestination::Json.as_report_str(), "json");
        assert_eq!(RequestDestination::Audio.as_report_str(), "audio");
        assert_eq!(RequestDestination::Video.as_report_str(), "video");
        for locked in [
            RequestDestination::Empty,
            RequestDestination::Audio,
            RequestDestination::Video,
            RequestDestination::Document,
            RequestDestination::Iframe,
            RequestDestination::Worker,
            RequestDestination::SharedWorker,
        ] {
            assert!(
                !locked.allows_cross_origin_referrer(),
                "{locked:?} must enforce renderer origin lock on referrer"
            );
        }
    }
}
