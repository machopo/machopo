//! One hop of a load through the cache (Chromium's `HttpCache::
//! Transaction`): it answers from a stored response, validates one, or
//! sends the request on and keeps what comes back.
//!
//! - Only `GET` and `HEAD` are answered from it. A `POST`, `PUT`, `DELETE`
//!   or `PATCH` that succeeds (a 2xx or 3xx) drops the entry of its URL.
//! - Its request's load flags say how it uses the cache, with what its
//!   headers add (Chromium's effective load flags): past it, in and out
//!   (`disable_cache`; `If-Match` and the like, an empty `If-None-Match`);
//!   fetched again and stored (`bypass_cache`; `Cache-Control: no-cache`,
//!   `Pragma: no-cache`); validated even if fresh (`validate_cache`;
//!   `Cache-Control: max-age=0`); used even if stale (`skip_cache_
//!   validation`, unless its `Vary` differs); from the cache or not at all
//!   (`only_from_cache`: `ERR_CACHE_MISS` when it has nothing it may use
//!   as it is). The request's own flags also send their headers, under the
//!   cache.
//! - One with its own `If-None-Match` or `If-Modified-Since` is never
//!   answered from it (`UPDATE` mode): it goes out as it is; if the stored
//!   `200`'s validators are the ones it sends, a `304` updates the entry and
//!   a new response replaces it.
//! - A `GET` of one `Range` is answered with that part of a stored `200`,
//!   as a `206` (`PartialData`). Of one stored in a coding, whose bytes
//!   aren't the resource's, it isn't: it goes out as it is. A range the
//!   stored one can't satisfy gets all of it, as from a server without
//!   ranges. What the network answers with a part isn't kept; if it is of
//!   another version than what is stored, that goes. Another range (or of
//!   another method, or with the caller's own validation) goes past the
//!   cache.
//! - A `HEAD` only uses a `GET`'s entry: a fresh one answers it without its
//!   body; one validated with a `304` is updated, one answered with a
//!   `200` dropped (that answer has no body to keep). It never makes one.
//! - A stored response is used as it is while fresh, else validated with
//!   its `ETag` and `Last-Modified` (a `304` updates it and it answers),
//!   else fetched again. `stale-while-revalidate` isn't used: a stale one
//!   is validated first (Chromium uses it only for loads that ask).
//! - While a load goes to the network for a key, a later one for the same
//!   key waits until it is over, then looks again: what it stored, if it
//!   could store it. Of a large body, or of what answers a `Range`, it
//!   waits for the head alone, and each gets its own. One that waited too
//!   long goes past the cache.

use std::time::Duration;

use protocol::network::{LoadFlags, NetError, NetErrorCode, ResourceRequest};
use url::Url;

use super::body::StoredBody;
use super::entry::{Entry, StoredResponse};
use super::headers::{self, Validation};
use super::key::cache_key;
use super::range::{ByteRange, content_range, resource_length};
use super::request_headers::{ExternalValidation, HeaderFlag, header_flag};
use super::vary::{VaryData, request_header};
use super::{HttpCache, Recorder, Slot};
use crate::cookies::Time;
use crate::http::{
    Accept, DEFAULT_READ_TIMEOUT, HttpBody, HttpTransport, OutgoingBody, RawResponse, headers_value,
};
use crate::url_loader::local_timing;

/// What a hop sends: its request's method, URL, what it accepts, headers and
/// body.
pub(crate) struct Hop<'a> {
    /// Whether it sends credentials (Fetch's includeCredentials): its
    /// cache entries are apart from those of a hop that doesn't.
    pub(crate) credentials: bool,
    pub(crate) method: &'a str,
    pub(crate) url: &'a Url,
    pub(crate) accept: Accept,
    pub(crate) headers: &'a [(String, String)],
    pub(crate) body: Option<OutgoingBody<'a>>,
    /// Force skipping any cached response for this hop without modifying the
    /// outgoing `Cache-Control`/`Pragma` wire headers (used by
    /// `Activate-Storage-Access: retry`).
    pub(crate) bypass_cache: bool,
}

/// Sends `hop` of `request` through `cache` over `transport`: the response,
/// from the network or from a stored one.
pub(crate) async fn send(
    cache: &HttpCache,
    transport: &HttpTransport,
    request: &ResourceRequest,
    hop: Hop<'_>,
) -> Result<RawResponse, NetError> {
    let body_read_timeout = request
        .event_source
        .is_none()
        .then_some(DEFAULT_READ_TIMEOUT);
    let asked = request.load_flags;
    let mut flags = asked;
    if hop.bypass_cache {
        flags.bypass_cache = true;
    }
    match header_flag(hop.headers) {
        Some(HeaderFlag::Disable) => flags.disable_cache = true,
        Some(HeaderFlag::Bypass) => flags.bypass_cache = true,
        Some(HeaderFlag::Validate) => flags.validate_cache = true,
        None => {}
    }
    let external = ExternalValidation::of(hop.headers).unwrap_or_else(|_| {
        // An empty validator: past the cache.
        flags.disable_cache = true;
        None
    });
    let range = request_header(hop.headers, "range").and_then(|asked| {
        let range = (hop.method == "GET" && external.is_none())
            .then(|| ByteRange::parse(asked))
            .flatten();
        flags.disable_cache |= range.is_none();
        range
    });
    let miss = || {
        Err(NetError::new(
            NetErrorCode::CacheMiss,
            format!("{}: not in the HTTP cache", hop.url),
        ))
    };
    let key = (!flags.disable_cache)
        .then(|| cache_key(request, hop.url, hop.credentials))
        .flatten();
    let Some(key) = key else {
        return if flags.only_from_cache {
            miss()
        } else {
            network(transport, &hop, hop.headers, asked, body_read_timeout).await
        };
    };
    // Until the disk's index is in, nothing is known of what it has.
    cache.wait_for_load().await;
    let head = match hop.method {
        "GET" => false,
        "HEAD" => true,
        _ if flags.only_from_cache => return miss(),
        // A change to the resource: what was kept of it is gone, if it
        // worked (`NonErrorResponse`).
        "POST" | "PUT" | "DELETE" | "PATCH" => {
            let response = network(transport, &hop, hop.headers, asked, body_read_timeout).await?;
            if (200..400).contains(&response.status) {
                cache.remove(&key);
            }
            return Ok(response);
        }
        _ => return network(transport, &hop, hop.headers, asked, body_read_timeout).await,
    };
    // The caller's own validation is never answered from the cache.
    if external.is_some() && flags.only_from_cache {
        return miss();
    }
    // What the cache sees of the request: its headers, with those the
    // transport adds (which a `Vary` may name).
    let mut seen = hop.headers.to_vec();
    if !seen
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("accept"))
    {
        seen.push(("accept".to_owned(), hop.accept.types.to_owned()));
    }
    seen.push(("accept-encoding".to_owned(), hop.accept.codings.to_owned()));
    let Some(slot) = cache.begin_in_turn(&key).await else {
        // The cache is busy: past it.
        return if flags.only_from_cache {
            miss()
        } else {
            network(transport, &hop, hop.headers, asked, body_read_timeout).await
        };
    };
    let stored = cache.get(&key, range).await;
    if let Some(external) = external {
        let validating = stored
            .as_ref()
            .map(|stored| &stored.response)
            .is_some_and(|stored| stored.status == 200 && external.matches(&stored.headers));
        if !validating {
            return network(transport, &hop, hop.headers, asked, body_read_timeout).await;
        }
        let request_time = Time::now();
        let response = network(transport, &hop, hop.headers, asked, body_read_timeout).await?;
        let response_time = Time::now();
        if response.status == 304 {
            if let Some(stored) = stored {
                update(
                    cache,
                    &key,
                    stored,
                    &response,
                    &seen,
                    request_time,
                    response_time,
                );
            }
            return Ok(response);
        }
        return Ok(keep(
            slot,
            response,
            head,
            &seen,
            request_time,
            response_time,
        ));
    }
    let usable =
        |stored: &Entry| !flags.bypass_cache && !(range.is_some() && stored.response.is_coded());
    let stored = match stored {
        Some(stored) if usable(&stored) => stored,
        // Nothing, or from the cache only and not from it (nonsense, in
        // Chromium's words): a miss either way.
        _ if flags.only_from_cache => return miss(),
        // Nothing to use: a `HEAD` makes no entry.
        _ if head => return network(transport, &hop, hop.headers, asked, body_read_timeout).await,
        stored => {
            let request_time = Time::now();
            let response = network(transport, &hop, hop.headers, asked, body_read_timeout).await?;
            let response_time = Time::now();
            if range.is_some() {
                let stored = stored.as_ref();
                return Ok(keep_for_range(
                    slot,
                    response,
                    stored,
                    false,
                    &seen,
                    request_time,
                    response_time,
                ));
            }
            return Ok(keep(
                slot,
                response,
                false,
                &seen,
                request_time,
                response_time,
            ));
        }
    };
    let kept = &stored.response;
    let vary_mismatch = kept
        .vary
        .as_ref()
        .is_some_and(|vary| !vary.matches(&seen, &kept.headers));
    let validation = if vary_mismatch {
        Validation::Synchronous
    } else if flags.skip_cache_validation {
        Validation::None
    } else if flags.validate_cache {
        Validation::Synchronous
    } else {
        headers::requires_validation(
            kept.status,
            &kept.headers,
            kept.request_time,
            kept.response_time,
            Time::now(),
        )
    };
    if validation == Validation::None {
        return Ok(answer(stored, hop.url, head));
    }
    // From the cache only, but it has to be validated first.
    if flags.only_from_cache {
        return miss();
    }
    let validators =
        headers::validation_headers(kept.status, kept.protocol, &kept.headers, vary_mismatch);
    let mut sent = hop.headers.to_vec();
    if let Some(validators) = &validators {
        sent.extend(validators.iter().cloned());
    }
    let request_time = Time::now();
    let response = network(transport, &hop, &sent, asked, body_read_timeout).await?;
    let response_time = Time::now();
    if validators.is_some() && response.status == 304 {
        let updated = update(
            cache,
            &key,
            stored,
            &response,
            &seen,
            request_time,
            response_time,
        );
        return Ok(answer(updated, hop.url, head));
    }
    if range.is_some() {
        return Ok(keep_for_range(
            slot,
            response,
            Some(&stored),
            validators.is_some(),
            &seen,
            request_time,
            response_time,
        ));
    }
    Ok(keep(
        slot,
        response,
        head,
        &seen,
        request_time,
        response_time,
    ))
}

/// `hop` over the network, with `headers`, and the headers its request's
/// own `flags` send (`HttpNetworkTransaction::BuildRequestHeaders`, under
/// the cache, which doesn't see them): `Pragma: no-cache` and
/// `Cache-Control: no-cache` when it bypasses the cache, `Cache-Control:
/// max-age=0` when it validates; each unless the request has its own
/// (Fetch's HTTP-network-or-cache fetch appends them only then).
async fn network(
    transport: &HttpTransport,
    hop: &Hop<'_>,
    headers: &[(String, String)],
    flags: LoadFlags,
    body_read_timeout: Option<Duration>,
) -> Result<RawResponse, NetError> {
    let added: &[(&str, &str)] = if flags.bypass_cache {
        &[("pragma", "no-cache"), ("cache-control", "no-cache")]
    } else if flags.validate_cache {
        &[("cache-control", "max-age=0")]
    } else {
        &[]
    };
    if added.is_empty() {
        return transport
            .send(
                hop.method,
                hop.url,
                hop.accept,
                headers,
                hop.body,
                body_read_timeout,
            )
            .await;
    }
    let mut sent = headers.to_vec();
    sent.extend(
        added
            .iter()
            .filter(|(added, _)| {
                !headers
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case(added))
            })
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned())),
    );
    transport
        .send(
            hop.method,
            hop.url,
            hop.accept,
            &sent,
            hop.body,
            body_read_timeout,
        )
        .await
}

/// `response`, from the network, kept under `slot`'s key as its body comes
/// (or, a `HEAD`'s, in place of nothing: the entry goes). One that may not
/// be stored drops what was kept, and `slot` goes at once, letting the
/// loads waiting for it go to the network themselves.
fn keep(
    slot: Slot,
    mut response: RawResponse,
    head: bool,
    seen: &[(String, String)],
    request_time: Time,
    response_time: Time,
) -> RawResponse {
    // Nor a part of the resource nobody asked for.
    if head || response.status == 206 || !headers::is_storable(&response.headers) {
        slot.cache.remove(&slot.key);
        return response;
    }
    let stored = StoredResponse {
        status: response.status,
        status_text: response.status_text.clone(),
        protocol: response.protocol,
        headers: without_cookies(&response.headers),
        request_time,
        response_time,
        vary: VaryData::new(seen, &response.headers),
    };
    let length = response.body.wire_length();
    response.body.record(Recorder::new(slot, stored, length));
    response
}

/// What the network answered a request for a part of the resource with,
/// `stored` being what the cache has of it, which the request `validated`
/// or not. A part isn't kept, nor what is about the range alone: `stored`
/// stays, unless it is no longer the resource. Anything else is all there
/// is (a server without ranges, an error), kept as ever; but who asked for
/// a part may stop reading it (a player that has enough), so no other load
/// waits for its body.
fn keep_for_range(
    mut slot: Slot,
    response: RawResponse,
    stored: Option<&Entry>,
    validated: bool,
    seen: &[(String, String)],
    request_time: Time,
    response_time: Time,
) -> RawResponse {
    let changed = match response.status {
        206 => stored.is_some_and(|stored| !is_part_of(&response, stored)),
        // The validators come first: a server whose resource is still
        // `stored` says `304`.
        416 => validated,
        304 => false,
        _ => {
            slot.let_go();
            return keep(slot, response, false, seen, request_time, response_time);
        }
    };
    if changed {
        slot.cache.remove(&slot.key);
    }
    response
}

/// Whether `response`, a `206`, is a part of the resource as `stored` has
/// it, by their validators and what the `Content-Range` says of its length
/// (`ValidatePartialResponse` and `PartialData::ResponseHeadersOK`). One
/// stored in a coding isn't the same representation, so this says nothing
/// of it.
fn is_part_of(response: &RawResponse, stored: &Entry) -> bool {
    if stored.response.is_coded() {
        return true;
    }
    let both = |name| {
        (
            headers::first_value(&response.headers, name),
            headers::first_value(&stored.response.headers, name),
        )
    };
    let same_version = match both("etag") {
        (None, None) => {
            let (now, then) = both("last-modified");
            now == then
        }
        (now, then) => now == then,
    };
    let length = headers::first_value(&response.headers, "content-range").and_then(resource_length);
    stored.response.status == 200
        && same_version
        && length.is_none_or(|length| length == stored.length)
}

/// The entry updated by a `304` to its validation
/// (`DoUpdateCachedResponse`): its headers merged, its times the
/// validation's, its `Vary` again; kept, unless it now says `no-store`.
fn update(
    cache: &HttpCache,
    key: &str,
    mut stored: Entry,
    response: &RawResponse,
    seen: &[(String, String)],
    request_time: Time,
    response_time: Time,
) -> Entry {
    let kept = &mut stored.response;
    kept.headers = without_cookies(&headers::update(&kept.headers, &response.headers));
    kept.request_time = request_time;
    kept.response_time = response_time;
    kept.vary = VaryData::new(seen, &kept.headers);
    if headers::is_storable(&kept.headers) {
        cache.update(key, stored.id, kept.clone(), stored.length);
    } else {
        cache.remove(key);
    }
    stored
}

/// `headers` without the cookies they set: the cache never sets one again
/// (`PERSIST_SANS_COOKIES`).
fn without_cookies(headers: &[(String, String)]) -> Vec<(String, String)> {
    headers
        .iter()
        .filter(|(name, _)| {
            !name.eq_ignore_ascii_case("set-cookie") && !name.eq_ignore_ascii_case("set-cookie2")
        })
        .cloned()
        .collect()
}

/// The response `entry` answers with, to `url`: a `206` if it was asked for
/// a part; a `HEAD`'s without the body (over HTTP, only the server leaves a
/// `HEAD`'s out).
fn answer(entry: Entry, url: &Url, head: bool) -> RawResponse {
    let mut stored = entry.response;
    if let Some(part) = &entry.part {
        // `HttpResponseHeaders::UpdateWithNewRange`.
        stored.status = 206;
        stored.status_text = "Partial Content".to_owned();
        stored.headers.retain(|(name, _)| {
            !name.eq_ignore_ascii_case("content-length")
                && !name.eq_ignore_ascii_case("content-range")
        });
        stored.headers.extend([
            (
                "content-range".to_owned(),
                content_range(part, entry.length),
            ),
            ("content-length".to_owned(), entry.body.length().to_string()),
        ]);
    }
    let content_encoding = headers_value(&stored.headers, "content-encoding");
    let body = if head {
        StoredBody::from([])
    } else {
        entry.body
    };
    RawResponse {
        status: stored.status,
        status_text: stored.status_text,
        body: HttpBody::stored(url.clone(), body, content_encoding.as_deref()),
        headers: stored.headers,
        timing: local_timing(ipc::TimeTicks::now()),
        remote_address: None,
        protocol: stored.protocol,
        encoded_headers_length: 0,
        from_cache: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn not_modified(headers: &[(&str, &str)]) -> RawResponse {
        let url = Url::parse("http://a.test/").expect("a URL");
        RawResponse {
            status: 304,
            status_text: String::new(),
            headers: lines(headers),
            body: HttpBody::stored(url, StoredBody::from([]), None),
            timing: local_timing(ipc::TimeTicks::now()),
            remote_address: None,
            protocol: "http/1.1",
            encoded_headers_length: 0,
            from_cache: false,
        }
    }

    /// What `stored` and `keep_stored` have as their body.
    const BODY: &[u8] = b"body";

    fn stored() -> StoredResponse {
        StoredResponse {
            status: 200,
            status_text: "OK".to_owned(),
            protocol: "http/1.1",
            headers: lines(&[("cache-control", "no-cache"), ("vary", "x-mode")]),
            request_time: Time::UNIX_EPOCH,
            response_time: Time::UNIX_EPOCH,
            vary: Some(VaryData::Values("old\n".to_owned())),
        }
    }

    /// `key`'s entry, kept now with `stored`'s response.
    fn keep_stored(cache: &HttpCache, key: &str) -> Entry {
        let mut recorder = Recorder::new(cache.begin(key).ok().unwrap(), stored(), None);
        recorder.push(&bytes::Bytes::from_static(BODY));
        recorder.finish();
        get(cache, key).expect("it was kept")
    }

    fn get(cache: &HttpCache, key: &str) -> Option<Entry> {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(cache.get(key, None))
    }

    fn body(mut entry: Entry) -> bytes::Bytes {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(entry.body.next())
            .expect("it is read")
            .expect("one piece")
    }

    #[test]
    fn a_304_updates_the_headers_times_and_vary() {
        let cache = HttpCache::default();
        let (asked, came) = (
            Time::UNIX_EPOCH.saturating_add_seconds(100),
            Time::UNIX_EPOCH.saturating_add_seconds(101),
        );
        let seen = lines(&[("x-mode", "new")]);
        let updated = update(
            &cache,
            "k",
            keep_stored(&cache, "k"),
            &not_modified(&[("cache-control", "max-age=60"), ("set-cookie", "a=1")]),
            &seen,
            asked,
            came,
        );
        let head = updated.response.clone();
        assert_eq!(
            head.headers,
            lines(&[("vary", "x-mode"), ("cache-control", "max-age=60")])
        );
        assert_eq!((head.request_time, head.response_time), (asked, came));
        assert_eq!(head.vary, Some(VaryData::Values("new\n".to_owned())));
        assert_eq!(body(updated), BODY);
        let kept = get(&cache, "k").expect("it stays");
        assert_eq!(kept.response, head);
        assert_eq!(body(kept), BODY);
    }

    #[test]
    fn a_304_that_says_no_store_drops_it() {
        let cache = HttpCache::default();
        let updated = update(
            &cache,
            "k",
            keep_stored(&cache, "k"),
            &not_modified(&[("cache-control", "no-store")]),
            &[],
            Time::UNIX_EPOCH,
            Time::UNIX_EPOCH,
        );
        // It still answers this time.
        assert_eq!(body(updated), BODY);
        assert!(get(&cache, "k").is_none());
    }

    #[test]
    fn cookies_arent_kept() {
        let headers: Vec<(String, String)> = [
            ("set-cookie", "a=1"),
            ("etag", "\"v1\""),
            ("Set-Cookie2", "b=2"),
        ]
        .iter()
        .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
        .collect();
        assert_eq!(
            without_cookies(&headers),
            [("etag".to_owned(), "\"v1\"".to_owned())]
        );
    }
}
