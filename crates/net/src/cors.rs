//! CORS for a request with an initiator (every renderer's request, by its
//! `mode`: `fetch()`'s, a subresource's; a `no-cors` one's response is
//! opaque): Chromium's
//! `CorsURLLoader`, in the network service, as a renderer isn't trusted
//! to keep another origin's data from script. Fetch's parts of "main
//! fetch" (the response tainting, by the request's mode), "HTTP fetch"
//! (the CORS check, and the preflight: Chromium's `PreflightController`,
//! backed by [`crate::cors_preflight_cache::CorsPreflightCache`]),
//! "HTTP-redirect fetch" (credentials in a location, the tainted origin)
//! and the CORS-filtered and opaque responses.

use std::collections::HashSet;
use std::time::Duration;

use protocol::network::{
    CredentialsMode, NetError, RedirectMode, ReferrerPolicy, RequestDestination, RequestMode,
    ResourceRequest, ResponseTainting, cors_unsafe_request_header_names, is_cors_safelisted_method,
};
use url::Url;

use crate::http::RawResponse;
use crate::url_loader::Response;

/// Validated CORS preflight allowances extracted from a `2xx` `OPTIONS`
/// response for storage in [`crate::cors_preflight_cache::CorsPreflightCache`].
pub(crate) struct ParsedPreflight {
    pub(crate) methods: HashSet<String>,
    pub(crate) allow_all_methods: bool,
    pub(crate) headers: HashSet<String>,
    pub(crate) allow_all_headers: bool,
    pub(crate) max_age: Option<Duration>,
}

/// A request's CORS state across its redirects.
pub(crate) struct Cors<'r> {
    request: &'r ResourceRequest,
    /// The initiator's origin, serialized.
    origin: &'r str,
    /// Fetch's tainted origin flag: a redirect went from another origin to
    /// a third; the request's origin is `null` from then on.
    tainted: bool,
    pub(crate) tainting: ResponseTainting,
    /// Fetch's timing allow failed flag, the other way around: whether every
    /// response so far let the initiator know what it took.
    timing_allow_passed: bool,
}

/// A network error of CORS's (Chromium's `net::ERR_FAILED` with a CORS
/// error status).
fn blocked(what: impl std::fmt::Display) -> NetError {
    NetError::cors_blocked(format!("CORS: {what}"))
}

/// Whether `url` is of the origin serialized as `origin` (never, for an
/// opaque one).
fn same_origin(url: &Url, origin: &str) -> bool {
    url.origin().is_tuple() && url.origin().ascii_serialization() == origin
}

fn includes_credentials(url: &Url) -> bool {
    !url.username().is_empty() || url.password().is_some()
}

/// A response header's value (names lowercase), its values joined.
fn header(raw: &RawResponse, name: &str) -> Option<String> {
    let values: Vec<&str> = raw
        .headers
        .iter()
        .filter(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

/// Fetch's "extract header list values" of `name` for a preflight: its
/// values split on commas, each trimmed and a token (`None` if one isn't);
/// none if it's absent.
fn header_list_values(raw: &RawResponse, name: &str) -> Option<Vec<String>> {
    let Some(value) = header(raw, name) else {
        return Some(Vec::new());
    };
    value
        .split(',')
        .map(|item| item.trim_matches(|c| matches!(c, ' ' | '\t')))
        .filter(|item| !item.is_empty())
        .map(|item| is_token(item).then(|| item.to_owned()))
        .collect()
}

/// HTTP's `token`.
fn is_token(text: &str) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

impl<'r> Cors<'r> {
    /// The CORS state of `request`; `None` for one without an initiator:
    /// the browser's own (a navigation), which CORS doesn't apply to. Every
    /// renderer's has one (the browser refuses one without as a bad
    /// message), and goes by its `mode`.
    pub(crate) fn new(request: &'r ResourceRequest) -> Option<Self> {
        Some(Self {
            request,
            origin: request.initiator.as_deref()?,
            tainted: false,
            tainting: ResponseTainting::Basic,
            timing_allow_passed: true,
        })
    }

    /// The request's origin as `Origin` says it: `null` once tainted.
    pub(crate) fn request_origin(&self) -> &str {
        if self.tainted { "null" } else { self.origin }
    }

    /// Fetch's "main fetch", for the request going to `url` (first, or
    /// after a redirect): the response tainting, by the mode, or a network
    /// error.
    pub(crate) fn start(&mut self, url: &Url) -> Result<(), NetError> {
        let request = self.request;
        // The cases in Fetch's order: a `data:` URL is basic whatever the
        // mode.
        if (same_origin(url, self.origin)
            && !self.tainted
            && self.tainting == ResponseTainting::Basic)
            || url.scheme() == "data"
        {
            self.tainting = ResponseTainting::Basic;
            return Ok(());
        }
        match request.mode {
            RequestMode::SameOrigin => {
                return Err(blocked(format!(
                    "{url} isn't of {}, and the mode is same-origin",
                    self.request_origin()
                )));
            }
            RequestMode::NoCors => {
                if request.redirect != RedirectMode::Follow
                    && request.destination != RequestDestination::Report
                {
                    return Err(blocked("a no-cors request must follow its redirects"));
                }
                self.tainting = ResponseTainting::Opaque;
            }
            RequestMode::Cors => {
                if !matches!(url.scheme(), "http" | "https") {
                    return Err(blocked(format!("{url}: CORS is only for HTTP(S)")));
                }
                self.tainting = ResponseTainting::Cors;
            }
            RequestMode::Navigate => {
                return Err(blocked(format!(
                    "{url}: a subresource request may not use navigate mode"
                )));
            }
        }
        Ok(())
    }

    /// Fetch's "append a request `Origin` header", to `headers`: a CORS
    /// request's, or one other than a `GET` or `HEAD` (masked to `null` for
    /// non-CORS mode requests under restrictive referrer policies).
    pub(crate) fn add_origin(
        &self,
        method: &str,
        target: &Url,
        policy: ReferrerPolicy,
        headers: &mut Vec<(String, String)>,
    ) {
        if self.tainting == ResponseTainting::Cors {
            headers.push(("Origin".to_owned(), self.request_origin().to_owned()));
            return;
        }
        if matches!(method, "GET" | "HEAD") {
            return;
        }
        if self.request.mode == RequestMode::Cors {
            headers.push(("Origin".to_owned(), self.request_origin().to_owned()));
            return;
        }
        append_non_cors_origin(self.origin, self.tainted, method, target, policy, headers);
    }

    /// The headers of the preflight a CORS request of `method` with
    /// `headers` needs before it goes (Fetch's "CORS-preflight fetch"): its
    /// method isn't safelisted, or it has unsafe headers; `None` if it
    /// needs none. An `OPTIONS` asking for them (with `Origin`, which
    /// `add_origin` gives a CORS request, and `Accept: */*`), without
    /// script's headers or a body.
    pub(crate) fn preflight(
        &self,
        method: &str,
        headers: &[(String, String)],
    ) -> Option<Vec<(String, String)>> {
        if self.tainting != ResponseTainting::Cors {
            return None;
        }
        let unsafe_names = cors_unsafe_request_header_names(headers);
        if !self.request.use_cors_preflight
            && is_cors_safelisted_method(method)
            && unsafe_names.is_empty()
        {
            return None;
        }
        let mut preflight = vec![
            ("Accept".to_owned(), "*/*".to_owned()),
            (
                "Access-Control-Request-Method".to_owned(),
                method.to_owned(),
            ),
        ];
        if !unsafe_names.is_empty() {
            preflight.push((
                "Access-Control-Request-Headers".to_owned(),
                unsafe_names.join(","),
            ));
        }
        // Preflight is always for `ResponseTainting::Cors`, so `Origin` is
        // never masked by referrer policy (Fetch "append a request `Origin` header").
        preflight.push(("Origin".to_owned(), self.request_origin().to_owned()));
        Some(preflight)
    }

    /// Whether the preflight's response `raw` lets the request of `method`
    /// with `headers` go (Fetch's "CORS-preflight fetch"): it passes the
    /// CORS check with an ok status (a redirect doesn't), and allows the
    /// method (unless safelisted) and every unsafe header, by
    /// `Access-Control-Allow-Methods` and `-Headers` (`*`, without
    /// credentials, for any; `Authorization` only by name).
    pub(crate) fn check_preflight(
        &self,
        url: &Url,
        raw: &RawResponse,
        method: &str,
        headers: &[(String, String)],
    ) -> Result<ParsedPreflight, NetError> {
        self.check(url, raw)?;
        if !(200..=299).contains(&raw.status) {
            return Err(blocked(format!("{url}: preflight status {}", raw.status)));
        }
        let methods = header_list_values(raw, "access-control-allow-methods").ok_or_else(|| {
            blocked(format!(
                "{url}: Access-Control-Allow-Methods isn't a list of methods"
            ))
        })?;
        let names = header_list_values(raw, "access-control-allow-headers").ok_or_else(|| {
            blocked(format!(
                "{url}: Access-Control-Allow-Headers isn't a list of names"
            ))
        })?;
        let include = self.request.credentials == CredentialsMode::Include;
        let allow_all_methods = !include && methods.iter().any(|allowed| allowed == "*");
        if !methods.iter().any(|allowed| allowed == method)
            && !is_cors_safelisted_method(method)
            && !allow_all_methods
        {
            return Err(blocked(format!("{url} doesn't allow {method}")));
        }
        let named = |name: &str| {
            names
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(name))
        };
        let allow_all_headers = !include && named("*");
        if headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            && !named("authorization")
        {
            return Err(blocked(format!("{url} doesn't allow Authorization")));
        }
        for name in cors_unsafe_request_header_names(headers) {
            if !named(&name) && (!allow_all_headers || name == "authorization") {
                return Err(blocked(format!("{url} doesn't allow the header {name}")));
            }
        }
        let max_age_raw = header(raw, "access-control-max-age");
        let max_age = crate::cors_preflight_cache::parse_max_age(max_age_raw.as_deref());
        Ok(ParsedPreflight {
            methods: methods.into_iter().collect(),
            allow_all_methods,
            headers: names
                .into_iter()
                .map(|name| name.to_ascii_lowercase())
                .collect(),
            allow_all_headers,
            max_age,
        })
    }

    /// Fetch's "CORS check" of a CORS request's response (a redirect's
    /// too): the other origin allows this one (`Access-Control-Allow-Origin`
    /// and, with credentials, `Access-Control-Allow-Credentials`).
    pub(crate) fn check(&self, url: &Url, raw: &RawResponse) -> Result<(), NetError> {
        if self.tainting != ResponseTainting::Cors {
            return Ok(());
        }
        let include = self.request.credentials == CredentialsMode::Include;
        let allowed = match header(raw, "access-control-allow-origin") {
            None => false,
            Some(origin) if origin == "*" && !include => true,
            Some(origin) if origin != self.request_origin() => false,
            Some(_) if !include => true,
            Some(_) => header(raw, "access-control-allow-credentials").as_deref() == Some("true"),
        };
        if !allowed {
            return Err(blocked(format!(
                "{url} doesn't allow {}",
                self.request_origin()
            )));
        }
        Ok(())
    }

    /// Fetch's "TAO check" of a hop's response (a redirect's too): the
    /// initiator may know its times and sizes if it is of the initiator's
    /// origin, or says so (`Timing-Allow-Origin`). One that may not hides
    /// the whole load's, whatever the others say.
    pub(crate) fn check_timing_allow(&mut self, raw: &RawResponse) {
        let allowed = self.tainting == ResponseTainting::Basic
            || site::timing_allow_origin::allows(&raw.headers, Some(self.request_origin()));
        self.timing_allow_passed &= allowed;
    }

    /// Fetch's "HTTP-redirect fetch" for a redirect from `from` to `to`: a
    /// location with credentials is a network error for a CORS request
    /// (and a `cors` one to another origin); going from another origin to
    /// a third taints the request's origin.
    pub(crate) fn redirect(&mut self, from: &Url, to: &Url) -> Result<(), NetError> {
        if includes_credentials(to)
            && ((self.request.mode == RequestMode::Cors && !same_origin(to, self.origin))
                || self.tainting == ResponseTainting::Cors)
        {
            return Err(blocked(format!("{to}: credentials in a redirect")));
        }
        if from.origin() != to.origin() && !same_origin(from, self.origin) {
            self.tainted = true;
        }
        Ok(())
    }

    /// Sets the response's tainting, and whether its times may be told,
    /// without discarding its body yet.
    ///
    /// Fetch's filtering of what script sees (a CORS-filtered response's
    /// headers, an opaque one's status and headers) lives in the renderer so
    /// DevTools sees the raw response. For HTTP(S) loads, opaque response
    /// blocking (`orb::check`) inspects the body first and returns a network
    /// error when blocked; [`discard_opaque_fetch_body`](Self::discard_opaque_fetch_body)
    /// then drops an allowed opaque `fetch()` body so no cross-origin bytes
    /// ever enter the renderer.
    pub(crate) fn apply_tainting(&self, mut response: Response) -> Response {
        response.head.tainting = self.tainting;
        response.head.timing_allow_passed = self.timing_allow_passed;
        response
    }

    /// Drops the body of an allowed opaque `fetch()` (`RequestDestination::Empty`)
    /// or `RequestDestination::Report` response so cross-origin bytes never
    /// leave the network service.
    pub(crate) fn discard_opaque_fetch_body(&self, response: &mut Response) {
        if self.tainting == ResponseTainting::Opaque
            && matches!(
                self.request.destination,
                RequestDestination::Empty | RequestDestination::Report
            )
        {
            response.body.discard();
        }
    }
}

/// Fetch's "append a request `Origin` header" for non-CORS request modes
/// (`no-cors`, `same-origin`, `navigate`): skips `GET`/`HEAD`, masks tainted
/// origins to `"null"`, and applies `policy` downgrade / cross-origin masking
/// (Chromium's `URLRequestHttpJob::SetOriginHeader`).
pub(crate) fn append_non_cors_origin(
    origin: &str,
    tainted: bool,
    method: &str,
    target: &Url,
    policy: ReferrerPolicy,
    headers: &mut Vec<(String, String)>,
) {
    if matches!(method, "GET" | "HEAD") {
        return;
    }
    let mut value = if tainted { "null" } else { origin };
    match policy.effective() {
        ReferrerPolicy::NoReferrer => value = "null",
        ReferrerPolicy::NoReferrerWhenDowngrade
        | ReferrerPolicy::StrictOrigin
        | ReferrerPolicy::StrictOriginWhenCrossOrigin
        | ReferrerPolicy::Default => {
            if value.starts_with("https://") && target.scheme() != "https" {
                value = "null";
            }
        }
        ReferrerPolicy::SameOrigin => {
            if !same_origin(target, value) {
                value = "null";
            }
        }
        ReferrerPolicy::Origin
        | ReferrerPolicy::OriginWhenCrossOrigin
        | ReferrerPolicy::UnsafeUrl => {}
    }
    headers.push(("Origin".to_owned(), value.to_owned()));
}
