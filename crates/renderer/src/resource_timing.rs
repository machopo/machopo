//! What a load took, as Resource Timing tells the page (Blink's
//! `CreateResourceTimingInfo` and the fallbacks of
//! `PerformanceResourceTiming`'s getters): a subresource's, and, of its
//! document's navigation timing, the network's part.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use dom::EndedLoad;
use ipc::TimeTicks;
use protocol::network::{
    CacheState, CompletionStatus, LoadResult, LoadTiming, RedirectMode, ResponseHead,
    ResponseTainting,
};
use protocol::renderer::FrameLoadTiming;

/// The loads that a thread's documents or its worker asked for, by request,
/// till they end, and those that are over, till their `performance` is told of
/// them ([`Self::take_ended`]).
///
/// Shared (`Rc<RefCell<...>>`) on its one thread by all that ends a load: what
/// takes the browser's answers, and what script calls (an abort, a body let go
/// of), where nobody but the engine has the DOM. No borrow outlives one
/// operation.
#[derive(Debug, Clone, Default)]
pub(crate) struct LoadTimings(Rc<RefCell<TimingTable>>);

#[derive(Debug, Default)]
struct TimingTable {
    asked: HashMap<u64, AskedResource>,
    ended: Vec<EndedLoad>,
}

impl LoadTimings {
    /// Request `request_id` is being sent for `asked`; nothing if the page
    /// isn't told of it.
    pub(crate) fn sent(&self, request_id: u64, asked: Option<AskedResource>) {
        if let Some(asked) = asked {
            self.0.borrow_mut().asked.insert(request_id, asked);
        }
    }

    /// Request `request_id` was redirected by `response`, and goes on.
    pub(crate) fn redirected(&self, request_id: u64, response: &ResponseHead) {
        if let Some(asked) = self.0.borrow_mut().asked.get_mut(&request_id) {
            asked.redirected(response);
        }
    }

    /// The browser followed the redirects of request `request_id` itself, if
    /// it was redirected, and `response` came.
    pub(crate) fn responded(&self, request_id: u64, response: &ResponseHead) {
        if let Some(asked) = self.0.borrow_mut().asked.get_mut(&request_id)
            && response.redirected
        {
            // The last had come when what it led to was asked for.
            asked.redirect_end = response.timing.map(|timing| timing.request_start);
        }
    }

    /// Request `request_id` ended as `end` says: the first of several times
    /// counts, by whoever knows most of how it did.
    pub(crate) fn ended(&self, request_id: u64, end: &LoadEnd<'_>) {
        let mut table = self.0.borrow_mut();
        if let Some(asked) = table.asked.remove(&request_id) {
            table.ended.push(asked.ended(end));
        }
    }

    /// The load of `asked`, which was never in the table, ended as `end` says.
    pub(crate) fn ended_unsent(&self, asked: Option<AskedResource>, end: &LoadEnd<'_>) {
        if let Some(asked) = asked {
            self.0.borrow_mut().ended.push(asked.ended(end));
        }
    }

    /// `asked` was refused by a policy, and never sent.
    pub(crate) fn refused(&self, asked: Option<AskedResource>) {
        if let Some(asked) = asked {
            self.0.borrow_mut().ended.push(asked.refused());
        }
    }

    /// Nobody is told of request `request_id` any more, if it hasn't ended.
    pub(crate) fn forget(&self, request_id: u64) {
        self.0.borrow_mut().asked.remove(&request_id);
    }

    /// The loads that ended since the last time, taken: for whoever has the
    /// DOM to add to their `performance` (`dom_api::add_ended_load`) before
    /// script hears that they did.
    pub(crate) fn take_ended(&self) -> Vec<EndedLoad> {
        std::mem::take(&mut self.0.borrow_mut().ended)
    }
}

/// A load a document or a worker asked for, as its `performance` will tell of
/// it (what Blink's `ResourceFetcher` keeps in `resource_timing_info_map_`).
#[derive(Debug, Clone)]
pub(crate) struct AskedResource {
    /// None for a worker's (`EndedLoad::document`).
    document: Option<dom::NodeId>,
    /// What was asked for, before any redirect, its `#fragment` too.
    name: String,
    start: TimeTicks,
    initiator: dom::ResourceInitiator,
    render_blocking: bool,
    /// Whether script gets a redirect as an opaque-redirect response.
    manual_redirect: bool,
    /// When the last redirect that it followed had come.
    redirect_end: Option<TimeTicks>,
}

impl AskedResource {
    /// The load of `url` that `document` asks for from `origin` now; none if
    /// the page isn't told of it.
    pub(crate) fn new(
        document: dom::NodeId,
        url: &str,
        origin: &dom_api::FetchOrigin,
    ) -> Option<Self> {
        let mut asked = Self::of(Some(document), url, origin.resource_initiator?)?;
        asked.render_blocking = origin.render_blocking;
        Some(asked)
    }

    /// The load of `url` that `initiator` asks for now, `document`'s, or, none,
    /// a worker's or its creator's for it; none if `performance` doesn't tell
    /// of it.
    pub(crate) fn of(
        document: Option<dom::NodeId>,
        url: &str,
        initiator: dom::ResourceInitiator,
    ) -> Option<Self> {
        EndedLoad::tells_of(url).then(|| Self {
            document,
            name: url.to_owned(),
            start: TimeTicks::now(),
            initiator,
            render_blocking: false,
            manual_redirect: false,
            redirect_end: None,
        })
    }

    /// It, doing with a redirect as `mode` says.
    pub(crate) fn with_redirect(mut self, mode: RedirectMode) -> Self {
        self.manual_redirect = mode == RedirectMode::Manual;
        self
    }

    /// Its document's or worker's policy refused it: it was over as it began.
    pub(crate) fn refused(self) -> EndedLoad {
        let end = LoadEnd {
            at: self.start,
            head: None,
            body: None,
        };
        self.ended(&end)
    }

    /// It was redirected, by `response`.
    pub(crate) fn redirected(&mut self, response: &ResponseHead) {
        let came = response.timing.map(|timing| timing.receive_headers_end);
        self.redirect_end = Some(came.unwrap_or_else(TimeTicks::now));
    }

    /// It ended as `end` says: what the page is told.
    pub(crate) fn ended(self, end: &LoadEnd<'_>) -> EndedLoad {
        // Of an opaque-redirect response nothing is known but that it came:
        // Chrome stops the load there.
        let redirect = |head: &ResponseHead| matches!(head.status, 301 | 302 | 303 | 307 | 308);
        let Some(head) = end
            .head
            .filter(|head| !(self.manual_redirect && redirect(head)))
        else {
            return self.told(end.at, dom::ResourceTiming::default(), None);
        };
        let times = head.timing.as_ref().filter(|_| head.timing_allow_passed);
        self.told(
            end.at,
            response_part(head, end.body),
            times.map(|times| (times, head.url.starts_with("https:"))),
        )
    }

    /// It was over at `end`: what the page is told, with `response`, what it
    /// may know of its response but for its times; and, if it may know them,
    /// when the parts of its last request happened, and whether that went over
    /// TLS.
    fn told(
        self,
        end: TimeTicks,
        response: dom::ResourceTiming,
        request: Option<(&LoadTiming, bool)>,
    ) -> EndedLoad {
        let now = Instant::now();
        let ago = TimeTicks::now().saturating_since(self.start);
        let start = now.checked_sub(ago).unwrap_or(now);
        // A connection may be older than who uses it.
        let at = |time: TimeTicks| {
            let (after, before) = (
                time.saturating_since(self.start),
                self.start.saturating_since(time),
            );
            (after.as_secs_f64() - before.as_secs_f64()) * 1000.0
        };
        let mut load = EndedLoad::unknown(self.document, self.name, self.initiator, start, start);
        let mut timing = dom::ResourceTiming {
            initiator: load.timing.initiator,
            render_blocking: self.render_blocking,
            fetch_start: load.timing.fetch_start,
            response_end: Some(at(end)),
            ..response
        };
        if let Some((times, is_secure)) = request {
            let fetch_start = match self.redirect_end {
                Some(redirect_end) => {
                    timing.redirect_start = Some(0.0);
                    timing.redirect_end = Some(at(redirect_end));
                    at(times.request_start)
                }
                None => 0.0,
            };
            let times = request_times(times, is_secure, fetch_start, at);
            timing.fetch_start = times.fetch_start;
            timing.domain_lookup_start = times.domain_lookup_start;
            timing.domain_lookup_end = times.domain_lookup_end;
            timing.connect_start = times.connect_start;
            timing.connect_end = times.connect_end;
            timing.secure_connection_start = times.secure_connection_start;
            timing.request_start = times.request_start;
            timing.response_start = times.response_start;
        }
        load.timing = timing;
        load
    }
}

/// The document that an `<iframe>` of `document`'s asked for, `load`, has come,
/// as the browser told: what `document` is told.
pub(crate) fn ended_frame_load(
    document: dom::NodeId,
    load: dom::FrameLoad,
    told: &FrameLoadTiming,
) -> EndedLoad {
    let now = TimeTicks::now();
    let asked = AskedResource {
        document: Some(document),
        name: load.name,
        start: now.checked_sub(load.start.elapsed()).unwrap_or(now),
        initiator: dom::ResourceInitiator::Iframe,
        render_blocking: false,
        manual_redirect: false,
        redirect_end: told.redirect_end,
    };
    let body = BodyLength {
        encoded: told.encoded_body_length,
        decoded: told.decoded_body_length,
    };
    let mut response = delivery_part(
        &told.protocol,
        told.cache_state,
        told.server_timing.as_deref(),
        Some(body),
    );
    if let Some(answer) = &told.response {
        set_answer(
            &mut response,
            answer.status,
            &answer.mime_type,
            Some(&answer.content_encoding),
        );
    }
    let times = (&told.timing, told.is_secure);
    asked.told(told.timing.response_end, response, Some(times))
}

/// Whether `performance` tells of `request`, which a policy refused for
/// `reason`. Chrome asks the Content Security Policy of a `fetch()` or a beacon
/// before it starts a load, which isn't told of then (`FetchManager`).
pub(crate) fn tells_of_refused(request: &dom::FetchRequest, reason: dom::RefusalReason) -> bool {
    request.is_xhr || reason != dom::RefusalReason::Csp
}

/// How a load ended.
pub(crate) struct LoadEnd<'a> {
    at: TimeTicks,
    /// Its response's head, if that came.
    head: Option<&'a ResponseHead>,
    /// How long the body was, or what came of one that broke off; none if
    /// nobody wanted it any more.
    body: Option<BodyLength>,
}

/// How long a body was.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BodyLength {
    /// On the wire (`CompletionStatus::encoded_body_length`).
    pub(crate) encoded: u64,
    /// With its codings undone (`CompletionStatus::decoded_body_length`).
    pub(crate) decoded: u64,
}

impl<'a> LoadEnd<'a> {
    /// Of one whose response came whole, or that failed now.
    pub(crate) fn of_result(result: &'a LoadResult) -> Self {
        match result {
            Ok(response) => {
                let end = response.head.timing.map(|timing| timing.response_end);
                Self {
                    at: end.unwrap_or_else(TimeTicks::now),
                    head: Some(&response.head),
                    body: Some(BodyLength {
                        encoded: response.encoded_body_length,
                        decoded: u64::try_from(response.body.len()).unwrap_or(u64::MAX),
                    }),
                }
            }
            Err(_) => Self::stopped(None),
        }
    }

    /// Of one that nobody wants any more, or that failed, now: with what had
    /// come of its response.
    pub(crate) fn stopped(head: Option<&'a ResponseHead>) -> Self {
        Self {
            at: TimeTicks::now(),
            head,
            body: None,
        }
    }

    /// Of one whose response's head was `head`, and whose body ended as
    /// `status` says.
    pub(crate) fn of_stream(head: &'a ResponseHead, status: &CompletionStatus) -> Self {
        Self {
            at: status.completion_time,
            head: Some(head),
            body: Some(BodyLength {
                encoded: status.encoded_body_length,
                decoded: status.decoded_body_length,
            }),
        }
    }
}

/// What a page may know of the response of a load that ended with `result`, its
/// times aside, once another document finds what it brought in a cache of the
/// renderer's (`EndedLoad::found_as`).
pub(crate) fn response_of(result: &LoadResult) -> Option<Box<dom::ResourceTiming>> {
    let end = LoadEnd::of_result(result);
    Some(Box::new(response_part(end.head?, end.body)))
}

/// What a page may know of a response with `head`, its times aside: how long
/// its `body` was and what was in it, unless it was cancelled (Chrome tells
/// neither then, but both of one whose connection broke). Its server says who
/// may know how it came and how long it was; what it is, whether who asked may
/// read it.
fn response_part(head: &ResponseHead, body: Option<BodyLength>) -> dom::ResourceTiming {
    let mut timing = dom::ResourceTiming::default();
    if head.timing_allow_passed {
        let server_timing = protocol::header_list::get(&head.headers, "server-timing");
        timing = delivery_part(
            &head.protocol,
            head.cache_state,
            server_timing.as_deref(),
            body,
        );
    }
    if body.is_some() && head.tainting != ResponseTainting::Opaque {
        let encoding = header(head, "content-encoding");
        set_answer(&mut timing, head.status, &head.mime_type, encoding);
    }
    timing
}

/// How a response came, and what its server measured, as its `Server-Timing`
/// says: what its server says who may know.
fn delivery_part(
    protocol: &str,
    cache_state: CacheState,
    server_timing: Option<&str>,
    body: Option<BodyLength>,
) -> dom::ResourceTiming {
    let mut timing = dom::ResourceTiming {
        next_hop_protocol: next_hop_protocol(protocol, cache_state),
        server_timing: server_timing.map_or_else(Vec::new, site::server_timing::parse),
        encoded_body_size: body.map_or(0, |body| body.encoded),
        ..dom::ResourceTiming::default()
    };
    set_delivery(&mut timing, cache_state);
    match body {
        Some(body) => timing.decoded_body_size = body.decoded,
        None => timing.encoded_body_size = 0,
    }
    timing
}

/// What a response was, in `timing`: for a page that may read it.
fn set_answer(
    timing: &mut dom::ResourceTiming,
    status: u16,
    mime_type: &str,
    encoding: Option<&str>,
) {
    timing.response_status = u32::from(status);
    timing.content_type = minimized_mime_type(mime_type).to_owned();
    timing.content_encoding = content_encoding(encoding);
}

fn header<'a>(head: &'a ResponseHead, name: &str) -> Option<&'a str> {
    let mut headers = head.headers.iter();
    let (_, value) = headers.find(|(its, _)| its == name)?;
    Some(value)
}

/// `contentType` of a response of the type `essence`: MIME Sniffing's
/// "minimize a supported MIME type" (Blink's `MinimizedMIMEType`), which
/// tells a page no more than what kind the browser took it for.
pub(crate) fn minimized_mime_type(essence: &str) -> &str {
    if site::mime::is_javascript_mime_type(essence) {
        "text/javascript"
    } else if site::mime::is_json_mime_type(essence) {
        "application/json"
    } else if essence == "image/svg+xml" {
        essence
    } else if site::mime::is_xml_mime_type(essence) {
        "application/xml"
    } else if is_supported_mime_type(essence) {
        essence
    } else {
        ""
    }
}

/// Whether the browser shows, plays or reads what is of the type `essence`
/// (Blink's `IsSupportedMimeType`): any text but what is another program's
/// data (its `kUnsupportedTextTypes`).
fn is_supported_mime_type(essence: &str) -> bool {
    const OTHERS_TEXT: &[&str] = &[
        "calendar",
        "comma-separated-values",
        "csv",
        "directory",
        "ldif",
        "ofx",
        "qif",
        "rtf",
        "tab-separated-values",
        "tsv",
        "vcalendar",
        "vcard",
        "vnd.sun.j2me.app-descriptor",
        "x-calendar",
        "x-csv",
        "x-ms-iqy",
        "x-ms-odc",
        "x-qif",
        "x-vcalendar",
        "x-vcard",
        "x-vcf",
    ];
    if let Some(text) = essence.strip_prefix("text/") {
        return !OTHERS_TEXT.contains(&text);
    }
    // A kind of file is one or isn't, whichever decoders this computer has.
    let decoders = media::Decoders {
        aac: true,
        h264: true,
    };
    site::image_mime::is_supported_raster_image_mime(essence)
        || media::mime::can_play_type(essence, "", decoders) != media::mime::CanPlay::No
}

/// `contentEncoding` of a response with `value` in its `Content-Encoding`,
/// as Chrome tells it: the coding, if it is one that browsers know.
pub(crate) fn content_encoding(value: Option<&str>) -> String {
    let value = value.unwrap_or_default().trim_ascii();
    if value.contains(',') {
        return "multiple".to_owned();
    }
    let coding = value.to_ascii_lowercase();
    match coding.as_str() {
        "" | "gzip" | "br" | "zstd" | "deflate" | "dcb" | "dcz" => coding,
        _ => "@unknown".to_owned(),
    }
}

/// The times of a load's last request, `load`, `at` putting a reading of the
/// clock every process shares on the timeline asked for. The fetch started at
/// `fetch_start`. What the request didn't do is at the end of what came before
/// it, as in Chrome: a name it didn't resolve and a connection it reused at the
/// fetch's start. TLS starts with the connection, if nobody could tell when it
/// did.
pub(crate) fn request_times(
    load: &LoadTiming,
    is_secure: bool,
    fetch_start: f64,
    at: impl Fn(TimeTicks) -> f64,
) -> dom::ResourceTiming {
    let (lookup_start, lookup_end) = load.dns.map_or((fetch_start, fetch_start), |dns| {
        (at(dns.start), at(dns.end))
    });
    let (connect_start, connect_end) = load.connect.map_or((lookup_end, lookup_end), |connect| {
        (at(connect.start), at(connect.end))
    });
    dom::ResourceTiming {
        fetch_start: Some(fetch_start),
        domain_lookup_start: Some(lookup_start),
        domain_lookup_end: Some(lookup_end),
        connect_start: Some(connect_start),
        connect_end: Some(connect_end),
        secure_connection_start: is_secure.then(|| load.ssl_start.map_or(connect_start, &at)),
        request_start: Some(at(load.send_start)),
        response_start: Some(at(load.receive_headers_end)),
        response_end: Some(at(load.response_end)),
        ..dom::ResourceTiming::default()
    }
}

/// How a response with `cache_state` came, in `timing`; one of the cache's,
/// with how long its body is as it is stored.
pub(crate) fn set_delivery(timing: &mut dom::ResourceTiming, cache_state: CacheState) {
    (timing.delivery, timing.encoded_body_size) = match cache_state {
        CacheState::NotCached => (dom::ResourceDelivery::Network, timing.encoded_body_size),
        CacheState::Local { body_length } => (dom::ResourceDelivery::Cache, body_length),
        CacheState::Validated { body_length } => {
            (dom::ResourceDelivery::ValidatedCache, body_length)
        }
    };
}

/// `nextHopProtocol` of a response that came by `protocol`
/// (`ResponseHead::protocol`): empty for one of the cache's, though its
/// server was asked, as in Chrome 159.
pub(crate) fn next_hop_protocol(protocol: &str, cache_state: CacheState) -> String {
    if cache_state.is_cached() {
        String::new()
    } else {
        protocol.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use protocol::BigBuffer;
    use protocol::network::{NetError, NetErrorCode, ResourceResponse, TimeSpan};

    use super::*;

    /// `ms` after `base`.
    fn tick(base: TimeTicks, ms: u64) -> TimeTicks {
        base.checked_add(Duration::from_millis(ms)).unwrap()
    }

    /// A response's head, of a request that started 10 ms after `base`.
    fn head(base: TimeTicks) -> ResponseHead {
        ResponseHead {
            url: "https://a.test/there".to_owned(),
            status: 200,
            status_text: String::new(),
            redirected: false,
            tainting: ResponseTainting::Basic,
            mime_type: "text/plain".to_owned(),
            charset: None,
            headers: vec![("content-encoding".to_owned(), "br".to_owned())],
            timing: Some(LoadTiming {
                request_start: tick(base, 10),
                dns: Some(TimeSpan {
                    start: tick(base, 11),
                    end: tick(base, 12),
                }),
                connect: Some(TimeSpan {
                    start: tick(base, 13),
                    end: tick(base, 16),
                }),
                ssl_start: Some(tick(base, 14)),
                send_start: tick(base, 17),
                receive_headers_end: tick(base, 18),
                response_end: tick(base, 19),
            }),
            remote_address: None,
            protocol: "h2".to_owned(),
            encoded_headers_length: 0,
            cache_state: CacheState::NotCached,
            fresh_until: None,
            timing_allow_passed: true,
            effective_referrer: None,
            permanent_redirect_url: None,
            activate_storage_access_load: false,
        }
    }

    /// A load that started at `base`, a while before now.
    fn asked(base: TimeTicks) -> AskedResource {
        let origin = dom_api::FetchOrigin {
            resource_initiator: Some(dom::ResourceInitiator::Css),
            render_blocking: true,
            ..dom_api::FetchOrigin::default()
        };
        let mut asked = AskedResource::new(document(), "https://a.test/x#f", &origin).unwrap();
        asked.start = base;
        asked
    }

    fn document() -> dom::NodeId {
        let mut dom = dom::Dom::new();
        dom.mutate(|cx| cx.node_id(cx.create_document(true)))
    }

    /// `load`'s times since it started, to the millisecond.
    fn times(load: &EndedLoad) -> Vec<Option<f64>> {
        let timing = &load.timing;
        [
            timing.redirect_start,
            timing.redirect_end,
            timing.fetch_start,
            timing.domain_lookup_start,
            timing.domain_lookup_end,
            timing.connect_start,
            timing.connect_end,
            timing.secure_connection_start,
            timing.request_start,
            timing.response_start,
            timing.response_end,
        ]
        .into_iter()
        .map(|time| time.map(f64::round))
        .collect()
    }

    fn bounded<const MAX_BYTES: usize>(text: &str) -> protocol::BoundedString<MAX_BYTES> {
        protocol::BoundedString::try_new(text).unwrap()
    }

    /// The document of an `<iframe>`, as the browser told: from when the
    /// `<iframe>` asked for it, with what the browser said and no more.
    #[test]
    fn what_an_iframe_loaded_is_as_the_browser_told() {
        let start = Instant::now();
        let base = TimeTicks::now();
        std::thread::sleep(Duration::from_millis(45));
        let mut timing = head(base).timing.unwrap();
        timing.response_end = tick(base, 40);
        let mut told = FrameLoadTiming {
            timing,
            redirect_end: None,
            is_secure: true,
            protocol: bounded("h2"),
            cache_state: CacheState::NotCached,
            server_timing: Some(bounded("a, b;dur=2")),
            encoded_body_length: 20,
            decoded_body_length: 30,
            response: Some(protocol::renderer::FrameLoadResponse {
                status: 404,
                mime_type: bounded("text/html"),
                content_encoding: bounded("br"),
            }),
        };
        let document = document();
        let ended = |told: &FrameLoadTiming| {
            let load = dom::FrameLoad {
                navigation: Some(1),
                name: "https://a.test/x#f".to_owned(),
                start,
            };
            ended_frame_load(document, load, told)
        };
        let load = ended(&told);
        assert_eq!(load.document, Some(document));
        assert_eq!(load.name, "https://a.test/x#f");
        assert!(load.start.elapsed() >= Duration::from_millis(45));
        let at = |ms: i32| Some(f64::from(ms));
        // Within a millisecond of when it was asked for, which is by another
        // clock.
        let near = |load: &EndedLoad, expected: [Option<f64>; 11]| {
            let times = times(load);
            assert!(
                times
                    .iter()
                    .zip(expected)
                    .all(|(time, expected)| match (time, expected) {
                        (Some(time), Some(expected)) => (time - expected).abs() <= 1.0,
                        (time, expected) => *time == expected,
                    }),
                "{times:?}, not {expected:?}"
            );
        };
        near(
            &load,
            [
                None,
                None,
                at(0),
                at(11),
                at(12),
                at(13),
                at(16),
                at(14),
                at(17),
                at(18),
                at(40),
            ],
        );
        let timing = &load.timing;
        assert_eq!(timing.initiator, dom::ResourceInitiator::Iframe);
        assert!(!timing.render_blocking);
        assert_eq!(
            (timing.encoded_body_size, timing.decoded_body_size),
            (20, 30)
        );
        let measured: Vec<_> = timing.server_timing.iter().map(|m| &*m.name).collect();
        assert_eq!(measured, ["a", "b"]);
        let answer = |load: &EndedLoad| {
            let timing = &load.timing;
            (
                timing.next_hop_protocol.clone(),
                timing.response_status,
                timing.content_type.clone(),
                timing.content_encoding.clone(),
            )
        };
        let own = |protocol: &str, status, mime_type: &str, encoding: &str| {
            (
                protocol.to_owned(),
                status,
                mime_type.to_owned(),
                encoding.to_owned(),
            )
        };
        assert_eq!(answer(&load), own("h2", 404, "text/html", "br"));

        // Another origin's, redirected, not over TLS, and out of the cache.
        told.redirect_end = Some(tick(base, 5));
        told.is_secure = false;
        told.cache_state = CacheState::Local { body_length: 30 };
        told.response = None;
        let load = ended(&told);
        near(
            &load,
            [
                at(0),
                at(5),
                at(10),
                at(11),
                at(12),
                at(13),
                at(16),
                None,
                at(17),
                at(18),
                at(40),
            ],
        );
        assert_eq!(load.timing.delivery, dom::ResourceDelivery::Cache);
        assert_eq!(answer(&load), own("", 0, "", ""));
    }

    /// The times of a load, from when it was asked for (not when the network
    /// had its request) but for one that was redirected, whose fetch starts
    /// with its last request.
    #[test]
    fn a_loads_times() {
        let base_here = Instant::now();
        let base = TimeTicks::now();
        std::thread::sleep(Duration::from_millis(45));
        let head = head(base);
        let status = CompletionStatus {
            error: None,
            encoded_body_length: 20,
            decoded_body_length: 30,
            completion_time: tick(base, 40),
        };
        let end = LoadEnd::of_stream(&head, &status);
        let load = asked(base).ended(&end);
        assert_eq!(load.name, "https://a.test/x#f");
        assert!(load.start.elapsed() >= Duration::from_millis(45));
        // Not to the microsecond: `base` is of another clock, each read a
        // while after the other.
        let slack = Duration::from_millis(5);
        assert!(load.start.elapsed() <= base_here.elapsed().saturating_add(slack));
        let at = |ms: i32| Some(f64::from(ms));
        assert_eq!(
            times(&load),
            [
                None,
                None,
                at(0),
                at(11),
                at(12),
                at(13),
                at(16),
                at(14),
                at(17),
                at(18),
                at(40)
            ]
        );
        let timing = &load.timing;
        assert_eq!(timing.initiator, dom::ResourceInitiator::Css);
        assert!(timing.render_blocking);
        assert_eq!(
            (timing.encoded_body_size, timing.decoded_body_size),
            (20, 30)
        );
        assert_eq!(timing.delivery, dom::ResourceDelivery::Network);
        assert_eq!(
            (
                timing.next_hop_protocol.as_str(),
                timing.response_status,
                timing.content_type.as_str(),
                timing.content_encoding.as_str()
            ),
            ("h2", 200, "text/plain", "br")
        );

        let mut redirected = asked(base);
        for ms in [2, 5] {
            let mut hop = head.clone();
            hop.timing.as_mut().unwrap().receive_headers_end = tick(base, ms);
            redirected.redirected(&hop);
        }
        let load = redirected.ended(&end);
        assert_eq!(times(&load)[..4], [at(0), at(5), at(10), at(11)]);

        // Its connection is older than it, if another load made that.
        let load = asked(tick(base, 15)).ended(&end);
        assert_eq!(times(&load)[5..7], [at(-2), at(1)]);

        // Its name was resolved, and by then there was a connection to use.
        let mut reused = head.clone();
        reused.timing.as_mut().unwrap().connect = None;
        let load = asked(base).ended(&LoadEnd::of_stream(&reused, &status));
        assert_eq!(times(&load)[4..7], [at(12); 3]);

        // Script doesn't see a redirect that it asked not to be followed.
        let (mut redirect, mut unchanged) = (head.clone(), head.clone());
        redirect.status = 302;
        unchanged.status = 304;
        for (mode, head, seen) in [
            (RedirectMode::Manual, &redirect, false),
            (RedirectMode::Manual, &unchanged, true),
            (RedirectMode::Manual, &head, true),
            (RedirectMode::Follow, &redirect, true),
        ] {
            let end = LoadEnd::of_stream(head, &status);
            let load = asked(base).with_redirect(mode).ended(&end);
            assert_eq!(load.timing.request_start.is_some(), seen, "{mode:?}");
            assert_eq!(load.timing.response_status != 0, seen, "{mode:?}");
            assert_eq!(times(&load)[10], at(40));
        }
    }

    /// What an end tells but for the times: a page that may not know the times
    /// may still read the response, or the other way around; a body that nobody
    /// wanted any more has no length, nor its response a kind.
    #[test]
    fn what_a_page_may_know() {
        let base = TimeTicks::now();
        let told = |end: &LoadEnd<'_>| {
            let timing = asked(base).ended(end).timing;
            // Whoever may not know the rest knows that it began.
            assert_eq!(timing.fetch_start, Some(0.0));
            (
                timing.request_start.is_some(),
                timing.next_hop_protocol,
                timing.delivery,
                (timing.encoded_body_size, timing.decoded_body_size),
                timing.response_status,
                timing.content_type,
            )
        };
        let parts = |head: &ResponseHead, error: Option<NetError>| {
            let status = CompletionStatus {
                error,
                encoded_body_length: 20,
                decoded_body_length: 30,
                completion_time: base,
            };
            told(&LoadEnd::of_stream(head, &status))
        };
        let hidden = (0, 0);
        let (unknown, network) = (
            dom::ResourceDelivery::Unknown,
            dom::ResourceDelivery::Network,
        );
        let mut head = head(base);
        head.timing_allow_passed = false;
        assert_eq!(
            parts(&head, None),
            (
                false,
                String::new(),
                unknown,
                hidden,
                200,
                "text/plain".into()
            )
        );
        head.tainting = ResponseTainting::Opaque;
        assert_eq!(
            parts(&head, None),
            (false, String::new(), unknown, hidden, 0, String::new())
        );
        head.timing_allow_passed = true;
        assert_eq!(
            parts(&head, None),
            (true, "h2".into(), network, (20, 30), 0, String::new())
        );
        head.tainting = ResponseTainting::Cors;
        assert_eq!(
            parts(&head, Some(NetError::new(NetErrorCode::Failed, ""))),
            (
                true,
                "h2".into(),
                network,
                (20, 30),
                200,
                "text/plain".into()
            )
        );
        assert_eq!(
            told(&LoadEnd::stopped(Some(&head))),
            (true, "h2".into(), network, hidden, 0, String::new())
        );
        // One of the cache's is as long as it is there.
        for (state, delivery) in [
            (
                CacheState::Local { body_length: 7 },
                dom::ResourceDelivery::Cache,
            ),
            (
                CacheState::Validated { body_length: 7 },
                dom::ResourceDelivery::ValidatedCache,
            ),
        ] {
            head.cache_state = state;
            assert_eq!(
                parts(&head, None),
                (
                    true,
                    String::new(),
                    delivery,
                    (7, 30),
                    200,
                    "text/plain".into()
                )
            );
            assert_eq!(told(&LoadEnd::stopped(Some(&head))).3, hidden);
        }
        head.mime_type = "text/ecmascript".to_owned();
        assert_eq!(parts(&head, None).5, "text/javascript");
        // What its server measured is told as its times are, of one nobody
        // wanted any more too.
        for value in ["db;dur=2", "app"] {
            let value = value.to_owned();
            head.headers.push(("server-timing".to_owned(), value));
        }
        for allowed in [true, false] {
            head.timing_allow_passed = allowed;
            let load = asked(base).ended(&LoadEnd::stopped(Some(&head)));
            let names: Vec<_> = load.timing.server_timing.iter().map(|m| &*m.name).collect();
            assert_eq!(names, if allowed { &["db", "app"][..] } else { &[] });
        }
        head.timing_allow_passed = true;
        // A whole response is over when it says.
        let result: LoadResult = Ok(ResourceResponse {
            head: head.clone(),
            encoded_body_length: 0,
            body: BigBuffer::from(vec![0; 9]),
        });
        assert_eq!(LoadEnd::of_result(&result).at, tick(base, 19));
        assert_eq!(response_of(&result).unwrap().decoded_body_size, 9);
        assert!(response_of(&Err(NetError::new(NetErrorCode::Failed, ""))).is_none());
        let refused = asked(base).refused();
        assert_eq!(refused.timing.response_end, Some(0.0));
    }

    /// Only of what is fetched over HTTP, and that whoever asked wants told.
    #[test]
    fn what_is_told_of() {
        let told = |url: &str, initiator| {
            let origin = dom_api::FetchOrigin {
                resource_initiator: initiator,
                ..dom_api::FetchOrigin::default()
            };
            AskedResource::new(document(), url, &origin).is_some()
        };
        let img = Some(dom::ResourceInitiator::Img);
        assert!(told("http://a.test/", img));
        assert!(told("HTTPS://a.test/", img));
        assert!(!told("https://a.test/", None));
        for url in [
            "data:,x",
            "blob:https://a.test/1",
            "file:///a",
            "about:blank",
            "http",
            "",
        ] {
            assert!(!told(url, img), "{url}");
        }
    }

    /// Of the kinds WPT's `mime-types-minimized.json` has, and some that it
    /// hasn't.
    #[test]
    fn a_content_types_kind() {
        for (essence, kind) in [
            ("application/x-javascript", "text/javascript"),
            ("text/livescript", "text/javascript"),
            ("application/ld+json", "application/json"),
            ("text/json", "application/json"),
            ("image/svg+xml", "image/svg+xml"),
            ("font/example+xml", "application/xml"),
            ("text/xml", "application/xml"),
            ("image/png", "image/png"),
            ("image/jpe", ""),
            ("application/png", ""),
            ("application/abcd", ""),
            ("text/html", "text/html"),
            ("text/css", "text/css"),
            ("text/anything", "text/anything"),
            ("text/csv", ""),
            ("text/vcard", ""),
            ("audio/wav", "audio/wav"),
            ("video/mp4", "video/mp4"),
            ("video/abcd", ""),
            ("font/ttf", ""),
            ("", ""),
        ] {
            assert_eq!(minimized_mime_type(essence), kind, "{essence}");
        }
    }

    #[test]
    fn a_content_encodings_name() {
        for (value, name) in [
            (None, ""),
            (Some(""), ""),
            (Some(" GZip "), "gzip"),
            (Some("br"), "br"),
            (Some("zstd"), "zstd"),
            (Some("deflate"), "deflate"),
            (Some("dcb"), "dcb"),
            (Some("dcz"), "dcz"),
            (Some("gzip, br"), "multiple"),
            (Some("identity"), "@unknown"),
            (Some("x-gzip"), "@unknown"),
        ] {
            assert_eq!(content_encoding(value), name, "{value:?}");
        }
    }
}
