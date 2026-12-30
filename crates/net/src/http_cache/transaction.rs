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
//!   ranges. Another range (or of another method, or with the caller's own
//!   validation) goes past the cache.
//! - Parts of a response are kept too, if the rest of the same version can
//!   be had: what a load that stopped had got to, and the `206`s. One not
//!   all there answers what it has all of as a whole one does. Of what it
//!   has the start of, the server is asked first whether it is still the
//!   version, as nothing of another can follow once some of it is given;
//!   what is missing is asked for as the reading gets to it. Of what it has
//!   only something later of, what comes before that is asked for at once.
//!   In both the request that goes out isn't the one that was made, so if
//!   the resource has changed, that one is sent again as it was. Of what it
//!   has nothing of, that goes out at once, and what comes is added to the
//!   entry if it is of its version.
//! - All of a short resource asked for by a range (a media element's
//!   `bytes=0-`) is as good as asked for without one, and a `206` that is
//!   all of it as a `200`: it is kept whatever its validators, as there is
//!   no rest to be had, and waited for. Several elements that play a sound
//!   at once load it once (Chromium's share what they have loaded).
//! - A `HEAD` only uses a `GET`'s entry: a fresh one answers it without its
//!   body; one validated with a `304` is updated, one answered with a
//!   `200` dropped (that answer has no body to keep). It never makes one.
//! - A stored response is used as it is while fresh, else validated with
//!   its `ETag` and `Last-Modified` (a `304` updates it and it answers),
//!   else fetched again. `stale-while-revalidate` isn't used: a stale one
//!   is validated first (Chromium uses it only for loads that ask).
//! - While a load goes to the network for a key, a later one for the same
//!   key waits until it is over, then looks again: what it stored, if it
//!   could store it. Of a large body, or of a part that was asked for, it
//!   waits for the head alone, and each gets its own. One that waited too
//!   long goes past the cache.

use std::ops::Range;
use std::time::Duration;

use protocol::network::{CacheState, LoadFlags, NetError, NetErrorCode, ResourceRequest};
use url::Url;

use super::body::StoredBody;
use super::entry::{Entry, StoredResponse};
use super::headers::{self, Validation};
use super::key::cache_key;
use super::partial::{Asking, PartialBody, asking_for, is_all_of, is_still, part_of};
use super::pieces::Step;
use super::range::{ByteRange, content_range, parse_content_range};
use super::request_headers::{ExternalValidation, HeaderFlag, header_flag};
use super::vary::{VaryData, request_header};
use super::{HttpCache, LARGE_BODY, Recorder, Slot};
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
    let miss = || Err(miss(hop.url));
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
    let transaction = Transaction {
        cache,
        transport,
        hop,
        asked,
        flags,
        body_read_timeout,
        key,
        head,
        range,
        seen,
    };
    transaction.run(slot, external).await
}

/// `url` isn't in the cache, and may come from nowhere else.
fn miss(url: &Url) -> NetError {
    NetError::new(
        NetErrorCode::CacheMiss,
        format!("{url}: not in the HTTP cache"),
    )
}

/// A `GET` or a `HEAD` that uses the cache.
struct Transaction<'a> {
    cache: &'a HttpCache,
    transport: &'a HttpTransport,
    hop: Hop<'a>,
    /// The request's own flags, which send headers.
    asked: LoadFlags,
    /// Those and what its headers add: how it uses the cache.
    flags: LoadFlags,
    body_read_timeout: Option<Duration>,
    key: String,
    /// Whether it is a `HEAD`.
    head: bool,
    range: Option<ByteRange>,
    /// Its headers as the cache sees them.
    seen: Vec<(String, String)>,
}

/// What came from the network, and when it was asked for and came.
struct Received {
    response: RawResponse,
    request_time: Time,
    response_time: Time,
}

impl Transaction<'_> {
    async fn run(
        self,
        slot: Slot,
        external: Option<ExternalValidation>,
    ) -> Result<RawResponse, NetError> {
        let stored = self.cache.get(&self.key, self.range).await;
        if let Some(external) = external {
            return self.validate_for(external, slot, stored).await;
        }
        let mut stored = match stored {
            Some(stored) if self.is_usable(&stored) => stored,
            // Nothing, or from the cache only and not from it (nonsense, in
            // Chromium's words): a miss either way.
            _ if self.flags.only_from_cache => return Err(miss(self.hop.url)),
            stored => return self.fetch(slot, stored.as_ref()).await,
        };
        let has_all = self.head || stored.has_all();
        let kept = &stored.response;
        let vary_differs = self.vary_differs(kept);
        let validation = if vary_differs || !has_all {
            Validation::Synchronous
        } else if self.flags.skip_cache_validation {
            Validation::None
        } else if self.flags.validate_cache {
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
            return Ok(self.answer(stored));
        }
        // From the cache only, but it has to be validated first.
        if self.flags.only_from_cache {
            return Err(miss(self.hop.url));
        }
        if !has_all && stored.body.length() == 0 {
            let wanted = stored.wanted();
            return match self.cache.step(&stored.using, &wanted) {
                Step::Missing(missing) if missing != wanted && self.adds_to(&stored) => {
                    self.fetch_first(slot, stored, missing).await
                }
                _ => self.fetch(slot, Some(&stored)).await,
            };
        }
        let validators =
            headers::validation_headers(kept.status, kept.protocol, &kept.headers, vary_differs);
        let mut sent = self.hop.headers.to_vec();
        if let Some(validators) = &validators {
            sent.extend(validators.iter().cloned());
        }
        let received = self.send(&sent).await?;
        if validators.is_none() || received.response.status != 304 {
            return Ok(self.keep(slot, received, Some(&stored), validators.is_some()));
        }
        let goes_on = self.update(&mut stored, &received);
        // Asked of the server, whichever answers: its answer's times are the
        // load's.
        let timing = received.response.timing;
        let validated = |answer: RawResponse| RawResponse {
            timing,
            cache_state: CacheState::Validated {
                body_length: answer.body.wire_length().unwrap_or(0),
            },
            ..answer
        };
        if has_all {
            return Ok(validated(self.answer(stored)));
        }
        if goes_on {
            return Ok(validated(self.answer_partly(slot, stored, None)));
        }
        // It hasn't changed, but the rest of it can no longer be had.
        drop((stored, received));
        self.fetch(slot, None).await
    }

    /// One with its caller's own validation, which is never answered from
    /// the cache.
    async fn validate_for(
        &self,
        external: ExternalValidation,
        slot: Slot,
        stored: Option<Entry>,
    ) -> Result<RawResponse, NetError> {
        let stored = stored.filter(|stored| {
            stored.response.status == 200 && external.matches(&stored.response.headers)
        });
        let received = self.send(self.hop.headers).await?;
        let Some(mut stored) = stored else {
            return Ok(received.response);
        };
        if received.response.status == 304 {
            self.update(&mut stored, &received);
            return Ok(received.response);
        }
        Ok(self.keep(slot, received, Some(&stored), true))
    }

    /// Sends the request as it was made: `stored`, if there is one, has
    /// nothing to answer it with, but may get what comes.
    async fn fetch(&self, slot: Slot, stored: Option<&Entry>) -> Result<RawResponse, NetError> {
        let received = self.send(self.hop.headers).await?;
        // A `HEAD` makes no entry.
        if self.head {
            return Ok(received.response);
        }
        Ok(self.keep(slot, received, stored, false))
    }

    /// Asks for the bytes `missing` of `stored`, the first of what was asked
    /// for: it has some of those after them.
    async fn fetch_first(
        &self,
        slot: Slot,
        mut stored: Entry,
        missing: Range<u64>,
    ) -> Result<RawResponse, NetError> {
        let Some((_, validator)) = stored.response.strong_validator() else {
            return self.fetch(slot, Some(&stored)).await;
        };
        let sent = asking_for(self.hop.headers, &missing, validator);
        let received = self.send(&sent).await?;
        let response = &received.response;
        if let Some(part) = part_of(response, &stored.response, stored.length, &missing) {
            self.update(&mut stored, &received);
            return Ok(self.answer_partly(slot, stored, Some((received.response, part))));
        }
        let is_answer = match response.status {
            206 | 304 | 416 => false,
            // All of it, of another version if it isn't `stored`'s: who asked
            // for a part would have got that.
            200 => self.range.is_none() || is_all_of(response, &stored.response, stored.length),
            _ => true,
        };
        if is_answer {
            return Ok(self.keep(slot, received, Some(&stored), false));
        }
        // The resource changed. Nothing is given yet: the request again, as
        // it was made.
        self.cache.drop_entry(&stored.using);
        drop((stored, received));
        self.fetch(slot, None).await
    }

    async fn send(&self, headers: &[(String, String)]) -> Result<Received, NetError> {
        let request_time = Time::now();
        let response = network(
            self.transport,
            &self.hop,
            headers,
            self.asked,
            self.body_read_timeout,
        )
        .await?;
        Ok(Received {
            response,
            request_time,
            response_time: Time::now(),
        })
    }

    /// Whether `stored` may answer, once validated if it has to be.
    fn is_usable(&self, stored: &Entry) -> bool {
        // A range that what is known of the resource hasn't may be one it
        // has by now: only a whole one answers that.
        let has_range = self.range.is_none()
            || !stored.response.is_coded() && (stored.is_whole || stored.part.is_some());
        !self.flags.bypass_cache && has_range
    }

    /// Whether `stored` is of a request with other values of its `Vary`.
    fn vary_differs(&self, stored: &StoredResponse) -> bool {
        let vary = stored.vary.as_ref();
        vary.is_some_and(|vary| !vary.matches(&self.seen, &stored.headers))
    }

    /// Whether what comes may be added to `stored`, if it is of its version.
    /// Of a request with another `Vary` only if an `ETag` says so: a date
    /// says nothing about which variant.
    fn adds_to(&self, stored: &Entry) -> bool {
        let validator = stored.response.strong_validator();
        !self.flags.bypass_cache
            && !stored.is_whole
            && self.cache.is_keys(&stored.using)
            && (!self.vary_differs(&stored.response)
                || validator.is_some_and(|(name, _)| name == "etag"))
    }

    /// Whether the body `length` bytes long that comes with `new` may be
    /// added to `stored`.
    fn is_more_of(&self, stored: &Entry, new: &StoredResponse, length: Option<u64>) -> bool {
        self.adds_to(stored)
            && new.is_resumable()
            && new.strong_validator() == stored.response.strong_validator()
            && length == Some(stored.length)
    }

    /// `received` kept under the key as its body comes (or, a `HEAD`'s, in
    /// place of nothing: the entry goes); in place of `stored`, or added to
    /// it, if it is more of the same. `validated`: whether it was asked for
    /// with `stored`'s validators. One that may not be stored drops what was
    /// kept, and `slot` goes at once, letting the loads waiting for it go to
    /// the network themselves.
    fn keep(
        &self,
        slot: Slot,
        mut received: Received,
        stored: Option<&Entry>,
        validated: bool,
    ) -> RawResponse {
        let is_ranged = self.range.is_some();
        // Of a `206` that is as good as a `200`.
        let mut all = None;
        match received.response.status {
            206 if is_ranged => {
                all = self.head_of_all(&received);
                if all.is_none() {
                    return self.keep_part(slot, received, stored);
                }
            }
            // About the range alone. But the validators come first: a server
            // whose resource is still `stored` says `304`.
            416 if is_ranged => {
                if validated {
                    self.cache.remove(&self.key);
                }
                return received.response;
            }
            304 if is_ranged => return received.response,
            _ => {}
        }
        // Nor a part of the resource nobody asked for.
        if self.head
            || received.response.status == 206 && all.is_none()
            || !headers::is_storable(&received.response.headers)
        {
            self.cache.remove(&self.key);
            return received.response;
        }
        let head =
            all.unwrap_or_else(|| self.head_of(&received, received.response.headers.clone()));
        let length = received.response.body.wire_length();
        let is_for_part = self.is_for_part(length);
        let more_of = stored.filter(|stored| self.is_more_of(stored, &head, length));
        let recorder = match more_of {
            Some(stored) => {
                self.cache.update(&stored.using, head);
                Recorder::more_of(slot, stored, 0..stored.length, is_for_part)
            }
            None => Recorder::new(slot, &head, length, is_for_part),
        };
        received.response.body.record(recorder);
        received.response
    }

    /// The head that `received`, a `206`, is kept with as a `200` is, if it
    /// is all of the resource. Not if that is long and can be gone on with:
    /// what there is of it is of use before all of it is there.
    fn head_of_all(&self, received: &Received) -> Option<StoredResponse> {
        let response = &received.response;
        let (part, length) =
            parse_content_range(headers::first_value(&response.headers, "content-range")?)?;
        // Its body says how long it is, or one cut short would pass for all.
        let is_all =
            response.body.wire_length() == Some(length) && self.is_asked(response, &part, length);
        let head = self.head_of(received, whole_headers(&response.headers, length));
        (is_all && !(length > LARGE_BODY && head.is_resumable())).then_some(head)
    }

    /// Whether only a part was asked for of a resource `length` bytes long,
    /// if that is known: a range may be all of it.
    fn is_for_part(&self, length: Option<u64>) -> bool {
        self.range.is_some_and(|range| match length {
            Some(length) => range.of(length) != Some(0..length),
            None => range != ByteRange::From(0, None),
        })
    }

    /// The part of the resource that `received` is, which was asked for,
    /// kept: added to `stored`, or in its place if that is no longer the
    /// resource. If the rest can't be had, it isn't.
    fn keep_part(&self, slot: Slot, mut received: Received, stored: Option<&Entry>) -> RawResponse {
        let response = &received.response;
        if !headers::is_storable(&response.headers) {
            self.cache.remove(&self.key);
            return received.response;
        }
        let part = headers::first_value(&response.headers, "content-range")
            .and_then(parse_content_range)
            .filter(|(part, length)| self.is_asked(response, part, *length));
        // Not if it was evicted meanwhile: this may be the start of another.
        let is_same =
            |stored: &&Entry| is_part_of(response, stored) && self.cache.is_keys(&stored.using);
        if let Some(stored) = stored.filter(is_same) {
            if let Some((part, length)) = part
                && let head = self.head_of(&received, whole_headers(&response.headers, length))
                && self.is_more_of(stored, &head, Some(length))
            {
                let headers = headers::update(&stored.response.headers, &response.headers);
                let head = StoredResponse {
                    status_text: stored.response.status_text.clone(),
                    ..self.head_of(&received, headers)
                };
                self.cache.update(&stored.using, head);
                let recorder = Recorder::more_of(slot, stored, part, true);
                received.response.body.record(recorder);
            }
            return received.response;
        }
        if let Some((part, length)) = part
            && let head = self.head_of(&received, whole_headers(&response.headers, length))
            && head.is_resumable()
        {
            let recorder = Recorder::part(slot, &head, part, length);
            received.response.body.record(recorder);
        } else if stored.is_some() {
            self.cache.remove(&self.key);
        }
        received.response
    }

    /// Whether `part`, which `response` is of a resource of `length` bytes,
    /// is what was asked for of it, or the start of that; and its body as
    /// long, if that is known.
    fn is_asked(&self, response: &RawResponse, part: &Range<u64>, length: u64) -> bool {
        let size = part.end.saturating_sub(part.start);
        let asked = self.range.and_then(|range| range.of(length));
        asked.is_some_and(|asked| part.start == asked.start && part.end <= asked.end)
            && response
                .body
                .wire_length()
                .is_none_or(|length| length == size)
    }

    /// The head of the whole response that `received` is, or is of,
    /// `headers` its headers, as it is kept.
    fn head_of(&self, received: &Received, headers: Vec<(String, String)>) -> StoredResponse {
        let response = &received.response;
        let (status, status_text) = match response.status {
            // Over HTTP/2 there is none.
            206 if response.status_text.is_empty() => (200, String::new()),
            206 => (200, "OK".to_owned()),
            status => (status, response.status_text.clone()),
        };
        let headers = without_cookies(&headers);
        StoredResponse {
            status,
            status_text,
            protocol: response.protocol,
            vary: VaryData::new(&self.seen, &headers),
            headers,
            request_time: received.request_time,
            response_time: received.response_time,
        }
    }

    /// [`update`] of `stored`.
    fn update(&self, stored: &mut Entry, received: &Received) -> bool {
        update(self.cache, &self.key, stored, received, &self.seen)
    }

    /// What `entry` answers with: it has all that was asked for.
    fn answer(&self, entry: Entry) -> RawResponse {
        let head = answer_head(&entry);
        let body = if self.head {
            HttpBody::stored(self.hop.url.clone(), StoredBody::from([]), None)
        } else if entry.body.is_here()
            || self.flags.only_from_cache
            || !entry.response.is_resumable()
        {
            let coding = headers_value(&head.headers, "content-encoding");
            HttpBody::stored(self.hop.url.clone(), entry.body, coding.as_deref())
        } else {
            // What goes from the cache before it is read is asked for.
            let body = PartialBody::new(self.asking(), entry, false, None);
            HttpBody::partial(self.hop.url.clone(), body)
        };
        from_cache(head, body)
    }

    /// What `entry` answers with, which has only some of what was asked for:
    /// the start; or, with `first`, a part of it that came, what follows it.
    fn answer_partly(
        &self,
        slot: Slot,
        entry: Entry,
        first: Option<(RawResponse, Range<u64>)>,
    ) -> RawResponse {
        let head = answer_head(&entry);
        let is_ranged = self.range.is_some();
        // The loads after this one wait for it as for a new one.
        let waits = entry.length <= LARGE_BODY && !self.is_for_part(Some(entry.length));
        let slot = waits.then_some(slot);
        // As a new one, too, a body too long isn't kept unless a part of it
        // was asked for: it is a download, not played.
        let size = entry.response.size().saturating_add(entry.length);
        let keeps = is_ranged || size <= self.cache.max_entry_size();
        let body = PartialBody::new(self.asking(), entry, keeps, slot);
        let url = self.hop.url.clone();
        let Some((response, part)) = first else {
            return from_cache(head, HttpBody::partial(url, body));
        };
        let cookies = response.headers.iter().filter(|(name, _)| is_cookie(name));
        let mut answer = RawResponse {
            timing: response.timing,
            remote_address: response.remote_address,
            encoded_headers_length: response.encoded_headers_length,
            cache_state: CacheState::NotCached,
            fresh_until: None,
            ..from_cache(
                head,
                HttpBody::stored(url.clone(), StoredBody::from([]), None),
            )
        };
        answer.headers.extend(cookies.cloned());
        answer.body = HttpBody::partial(
            url,
            match response.body.into_wire() {
                Some(wire) => body.starting_with(wire, part),
                None => body,
            },
        );
        answer
    }

    fn asking(&self) -> Asking {
        Asking {
            transport: self.transport.clone(),
            url: self.hop.url.clone(),
            accept: self.hop.accept,
            headers: self.hop.headers.to_vec(),
            flags: self.asked,
            read_timeout: self.body_read_timeout,
        }
    }
}

/// `hop` over the network, with `headers`, and the headers its request's
/// own `flags` send (`HttpNetworkTransaction::BuildRequestHeaders`, under
/// the cache, which doesn't see them): `Pragma: no-cache` and
/// `Cache-Control: no-cache` when it bypasses the cache, `Cache-Control:
/// max-age=0` when it validates; each unless the request has its own
/// (Fetch's HTTP-network-or-cache fetch appends them only then).
pub(crate) async fn network(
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
    let part =
        headers::first_value(&response.headers, "content-range").and_then(parse_content_range);
    stored.response.status == 200
        && same_version
        && part.is_none_or(|(_, length)| length == stored.length)
}

/// `stored`, `key`'s entry, which `received`, a `304` to its validation, or
/// a part of it, updates (`DoUpdateCachedResponse`): its headers merged, its
/// times the validation's, its `Vary` again; kept, unless it now says
/// `no-store`, or it isn't all there and the rest of the same version can't
/// be had. Whether it can.
fn update(
    cache: &HttpCache,
    key: &str,
    stored: &mut Entry,
    received: &Received,
    seen: &[(String, String)],
) -> bool {
    let new = &received.response.headers;
    let was_still = is_still(&stored.response, new);
    let kept = &mut stored.response;
    kept.headers = without_cookies(&headers::update(&kept.headers, new));
    kept.request_time = received.request_time;
    kept.response_time = received.response_time;
    kept.vary = VaryData::new(seen, &kept.headers);
    let goes_on = was_still && kept.is_resumable();
    if !headers::is_storable(&kept.headers) {
        cache.remove(key);
    } else if goes_on || stored.is_whole {
        cache.update(&stored.using, kept.clone());
    } else {
        cache.drop_entry(&stored.using);
    }
    goes_on
}

/// `headers` without the cookies they set: the cache never sets one again
/// (`PERSIST_SANS_COOKIES`).
fn without_cookies(headers: &[(String, String)]) -> Vec<(String, String)> {
    headers
        .iter()
        .filter(|(name, _)| !is_cookie(name))
        .cloned()
        .collect()
}

fn is_cookie(name: &str) -> bool {
    name.eq_ignore_ascii_case("set-cookie") || name.eq_ignore_ascii_case("set-cookie2")
}

/// The headers of the whole response, its body `length` bytes, that a `206`
/// with `headers` is a part of.
fn whole_headers(headers: &[(String, String)], length: u64) -> Vec<(String, String)> {
    let mut headers = headers.to_vec();
    headers.retain(|(name, _)| {
        !name.eq_ignore_ascii_case("content-length") && !name.eq_ignore_ascii_case("content-range")
    });
    headers.push(("content-length".to_owned(), length.to_string()));
    headers
}

/// The head `entry` answers with: a `206`'s if it was asked for a part.
fn answer_head(entry: &Entry) -> StoredResponse {
    let mut head = entry.response.clone();
    if let Some(part) = &entry.part {
        // `HttpResponseHeaders::UpdateWithNewRange`.
        head.status = 206;
        head.status_text = "Partial Content".to_owned();
        let size = part.end.saturating_sub(part.start);
        head.headers = whole_headers(&head.headers, size);
        head.headers.push((
            "content-range".to_owned(),
            content_range(part, entry.length),
        ));
    }
    head
}

/// The response with `head` and `body`, from the cache, no server asked.
fn from_cache(head: StoredResponse, body: HttpBody) -> RawResponse {
    let body_length = body.wire_length().unwrap_or(0);
    RawResponse {
        fresh_until: headers::fresh_until(
            head.status,
            &head.headers,
            head.request_time,
            head.response_time,
        ),
        status: head.status,
        status_text: head.status_text,
        body,
        headers: head.headers,
        timing: local_timing(ipc::TimeTicks::now()),
        remote_address: None,
        protocol: head.protocol,
        encoded_headers_length: 0,
        cache_state: CacheState::Local { body_length },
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

    /// A `304` with `headers`, asked for at the 100th second.
    fn not_modified(headers: &[(&str, &str)]) -> Received {
        let url = Url::parse("http://a.test/").expect("a URL");
        let response = RawResponse {
            status: 304,
            status_text: String::new(),
            headers: lines(headers),
            body: HttpBody::stored(url, StoredBody::from([]), None),
            timing: local_timing(ipc::TimeTicks::now()),
            remote_address: None,
            protocol: "http/1.1",
            encoded_headers_length: 0,
            cache_state: CacheState::NotCached,
            fresh_until: None,
        };
        Received {
            response,
            request_time: Time::UNIX_EPOCH.saturating_add_seconds(100),
            response_time: Time::UNIX_EPOCH.saturating_add_seconds(101),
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
        let mut recorder = Recorder::new(cache.begin(key).ok().unwrap(), &stored(), None, false);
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
        let seen = lines(&[("x-mode", "new")]);
        let mut updated = keep_stored(&cache, "k");
        let received = not_modified(&[("cache-control", "max-age=60"), ("set-cookie", "a=1")]);
        update(&cache, "k", &mut updated, &received, &seen);
        let head = updated.response.clone();
        assert_eq!(
            head.headers,
            lines(&[("vary", "x-mode"), ("cache-control", "max-age=60")])
        );
        assert_eq!(head.request_time, received.request_time);
        assert_eq!(head.response_time, received.response_time);
        assert_eq!(head.vary, Some(VaryData::Values("new\n".to_owned())));
        assert_eq!(body(updated), BODY);
        let kept = get(&cache, "k").expect("it stays");
        assert_eq!(kept.response, head);
        assert_eq!(body(kept), BODY);
    }

    #[test]
    fn a_304_that_says_no_store_drops_it() {
        let cache = HttpCache::default();
        let mut updated = keep_stored(&cache, "k");
        let received = not_modified(&[("cache-control", "no-store")]);
        update(&cache, "k", &mut updated, &received, &[]);
        // It still answers this time.
        assert_eq!(body(updated), BODY);
        assert!(get(&cache, "k").is_none());
    }

    #[test]
    fn a_304_that_leaves_the_rest_out_of_reach_drops_a_part_not_a_whole() {
        for (says, goes_on) in [
            (&[][..], true),
            (&[("etag", "\"v1\"")], true),
            // Another version than the one asked about.
            (&[("etag", "\"v2\"")], false),
            (&[("etag", "W/\"v1\"")], false),
            (&[("accept-ranges", "none")], false),
            (&[("vary", "Range")], false),
        ] {
            for length in [4, 9] {
                let cache = HttpCache::default();
                let strong = StoredResponse {
                    headers: lines(&[("etag", "\"v1\"")]),
                    vary: None,
                    ..stored()
                };
                let slot = cache.begin("k").ok().unwrap();
                let mut recorder = Recorder::part(slot, &strong, 0..4, length);
                recorder.push(&bytes::Bytes::from_static(BODY));
                recorder.finish();
                let mut entry = get(&cache, "k").unwrap();
                let received = not_modified(says);
                let went_on = update(&cache, "k", &mut entry, &received, &[]);
                assert_eq!(went_on, goes_on, "{says:?}");
                drop(entry);
                let stays = get(&cache, "k").is_some();
                assert_eq!(stays, goes_on || length == 4, "{says:?} {length}");
            }
        }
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
