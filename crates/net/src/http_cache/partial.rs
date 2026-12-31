//! A body some of which is stored (Chromium's `PartialData`): what is there
//! is read from the cache, and what isn't is asked for as the reading gets
//! to it, a request for each gap, and kept as it comes. Who reads it can't
//! tell the two apart.
//!
//! The parts have to be of one version. So a gap is asked for with
//! `If-Range`, and what comes is checked; if the resource changed after
//! some of it was given, the body fails, as nothing of the new one can
//! follow.

use std::ops::Range;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use protocol::network::{LoadFlags, NetError, NetErrorCode};
use url::Url;

use super::body::{ReadFailure, StoredBody, Use, Using};
use super::entry::{Entry, StoredResponse};
use super::headers::{first_value, is_coded};
use super::pieces::Step;
use super::range::parse_content_range;
use super::recorder::Writer;
use super::transaction::{Hop, network};
use super::{Slot, length_of};
use crate::http::{Accept, HttpTransport, RawResponse, Wire};

/// The load's request, which is sent again for each gap.
#[derive(Clone)]
pub(crate) struct Asking {
    pub(crate) transport: HttpTransport,
    pub(crate) url: Url,
    pub(crate) accept: Accept,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) flags: LoadFlags,
    pub(crate) read_timeout: Option<Duration>,
}

impl Asking {
    /// Asks for the bytes `part` of the version `validator` is of.
    async fn ask(self, part: Range<u64>, validator: String) -> Result<RawResponse, NetError> {
        let headers = asking_for(&self.headers, &part, &validator);
        let hop = Hop {
            credentials: false,
            method: "GET",
            url: &self.url,
            accept: self.accept,
            headers: &headers,
            body: None,
            bypass_cache: false,
        };
        network(
            &self.transport,
            &hop,
            &headers,
            self.flags,
            self.read_timeout,
        )
        .await
    }
}

/// A request's `headers`, asking for the bytes `part` instead, if the
/// resource is still the version `validator` is of; else for all of it.
pub(crate) fn asking_for(
    headers: &[(String, String)],
    part: &Range<u64>,
    validator: &str,
) -> Vec<(String, String)> {
    let last = part.end.saturating_sub(1);
    headers
        .iter()
        .filter(|(name, _)| !name.eq_ignore_ascii_case("range"))
        .cloned()
        .chain([
            ("range".to_owned(), format!("bytes={}-{last}", part.start)),
            ("if-range".to_owned(), validator.to_owned()),
        ])
        .collect()
}

/// Which bytes of `stored`'s body, `length` in all, `response` has, which
/// answers a request for those `asked`, if it was still the same version
/// (`PartialData::ResponseHeadersOK`): from the first on, but maybe not all.
/// None if it has none of them.
///
/// A `206` has to say the version too, but some servers' don't; the
/// `If-Range` they were asked with is believed then, as Chromium does.
pub(crate) fn part_of(
    response: &RawResponse,
    stored: &StoredResponse,
    length: u64,
    asked: &Range<u64>,
) -> Option<Range<u64>> {
    if response.status != 206 || is_coded(&response.headers) || !is_still(stored, &response.headers)
    {
        return None;
    }
    let (part, whole) = parse_content_range(first_value(&response.headers, "content-range")?)?;
    let size = part.end.saturating_sub(part.start);
    let is_that = whole == length
        && part.start == asked.start
        && response
            .body
            .wire_length()
            .is_none_or(|length| length == size);
    is_that.then(|| part.start..part.end.min(asked.end))
}

/// Whether `headers`, of an answer to a request with `stored`'s validator,
/// don't say another.
pub(crate) fn is_still(stored: &StoredResponse, headers: &[(String, String)]) -> bool {
    stored
        .strong_validator()
        .is_some_and(|(name, value)| first_value(headers, name).is_none_or(|now| now == value))
}

pub(crate) struct PartialBody {
    asking: Asking,
    /// The entry it is of: what there is of it is known until this goes.
    using: Using,
    /// Its head, which says which version it is, and how long all of its
    /// body is.
    stored: StoredResponse,
    length: u64,
    /// What isn't given yet.
    left: Range<u64>,
    /// Whether what comes is kept.
    keeps: bool,
    /// How many bytes came over the network.
    received: u64,
    source: Source,
    /// The loads after this one wait for it, if it is short.
    slot: Option<Slot>,
}

/// Where the next bytes come from.
enum Source {
    /// To be seen.
    Between,
    Stored(StoredBody),
    /// These bytes were asked for.
    Asked(Range<u64>, Coming),
    Wire(Box<WirePart>),
}

/// Kept until it is over: the reading may be given up on and taken up again
/// meanwhile.
type Coming = Pin<Box<dyn Future<Output = Result<RawResponse, NetError>> + Send>>;

/// A part of the body as it comes.
struct WirePart {
    wire: Wire,
    /// Which byte of the body comes next.
    at: u64,
    /// Where it ends, more than `at`.
    until: u64,
    writer: Option<Writer>,
}

impl PartialBody {
    /// What `entry` was asked for, starting with what there is of it;
    /// `keeps`: whether the rest is kept as it comes.
    pub(crate) fn new(asking: Asking, entry: Entry, keeps: bool, slot: Option<Slot>) -> Self {
        Self {
            left: entry.wanted(),
            asking,
            using: entry.using,
            stored: entry.response,
            length: entry.length,
            keeps,
            received: 0,
            source: if entry.body.length() == 0 {
                Source::Between
            } else {
                Source::Stored(entry.body)
            },
            slot,
        }
    }

    /// The same, its first bytes, `part`, those that come on `wire`.
    pub(crate) fn starting_with(mut self, wire: Wire, part: Range<u64>) -> Self {
        self.source = Source::Wire(self.wire_part(wire, part));
        self
    }

    fn wire_part(&self, wire: Wire, part: Range<u64>) -> Box<WirePart> {
        let writer = || Writer::new(self.using.also(Use::Write), part.start, Some(part.end));
        Box::new(WirePart {
            wire,
            at: part.start,
            until: part.end,
            writer: self.keeps.then(writer),
        })
    }

    /// How many bytes are still to be given.
    pub(crate) fn length(&self) -> u64 {
        self.left.end.saturating_sub(self.left.start)
    }

    /// How many bytes came over the network so far.
    pub(crate) fn received(&self) -> u64 {
        self.received
    }

    /// Ready while another load waits for all of it to be here; never if
    /// none does.
    pub(crate) fn poll_awaited(&self, cx: &mut Context<'_>) -> Poll<()> {
        match &self.slot {
            Some(slot) => slot.poll_awaited(cx),
            None => Poll::Pending,
        }
    }

    /// The next piece, never an empty one; none once it is over.
    pub(crate) async fn next(&mut self) -> Result<Option<Bytes>, NetError> {
        loop {
            match &mut self.source {
                Source::Between => {
                    if self.left.is_empty() {
                        return Ok(None);
                    }
                    self.source = self.next_source();
                }
                Source::Stored(body) => match body.next().await {
                    Ok(Some(piece)) => {
                        self.left.start = self.left.start.saturating_add(length_of(&piece));
                        return Ok(Some(piece));
                    }
                    // What went from the cache meanwhile is asked for: the
                    // cache no longer says it has it.
                    Ok(None) | Err(ReadFailure) => self.source = Source::Between,
                },
                Source::Asked(asked, coming) => {
                    let response = coming.await;
                    let asked = asked.clone();
                    self.source = Source::Between;
                    self.source = Source::Wire(self.answered(response?, &asked)?);
                }
                Source::Wire(part) => {
                    let Some(mut piece) = part.wire.next(&self.asking.url).await? else {
                        return Err(self.failure("a part of the body ended early"));
                    };
                    self.received = self.received.saturating_add(length_of(&piece));
                    // More than it said is none of it.
                    let room = part.until.saturating_sub(part.at);
                    piece.truncate(usize::try_from(room).unwrap_or(usize::MAX));
                    if let Some(writer) = &mut part.writer {
                        writer.push(&piece);
                    }
                    // Of all of the body, what was given already isn't again.
                    let given = self.left.start.saturating_sub(part.at);
                    part.at = part.at.saturating_add(length_of(&piece));
                    if part.at >= part.until {
                        if let Some(writer) = &mut part.writer {
                            writer.flush();
                        }
                        self.source = Source::Between;
                    }
                    let given = usize::try_from(given).unwrap_or(usize::MAX);
                    let piece = piece.slice(given.min(piece.len())..);
                    if !piece.is_empty() {
                        self.left.start = self.left.start.saturating_add(length_of(&piece));
                        return Ok(Some(piece));
                    }
                }
            }
        }
    }

    fn next_source(&self) -> Source {
        let cache = self.using.cache();
        match cache.step(&self.using, &self.left) {
            Step::Stored(run) => Source::Stored(cache.body(&self.using, run, Bytes::new())),
            Step::Missing(missing) => {
                let validator = self.stored.strong_validator();
                let validator = validator.map_or_else(String::new, |(_, value)| value.to_owned());
                let coming = self.asking.clone().ask(missing.clone(), validator);
                Source::Asked(missing, Box::pin(coming))
            }
        }
    }

    /// What the server answered the request for the bytes `asked` with.
    fn answered(
        &self,
        response: RawResponse,
        asked: &Range<u64>,
    ) -> Result<Box<WirePart>, NetError> {
        let part = match response.status {
            206 => part_of(&response, &self.stored, self.length, asked),
            // One that has no ranges, but has the version still.
            200 if is_all_of(&response, &self.stored, self.length) => Some(0..self.left.end),
            200 | 416 => None,
            status => {
                return Err(self.failure(&format!("{status} for a part of the body")));
            }
        };
        let wire = part.and_then(|part| Some((response.body.into_wire()?, part)));
        let Some((wire, part)) = wire else {
            self.using.cache().drop_entry(&self.using);
            return Err(self.failure("the resource changed while its body was read"));
        };
        Ok(self.wire_part(wire, part))
    }

    fn failure(&self, what: &str) -> NetError {
        NetError::new(NetErrorCode::Failed, format!("{}: {what}", self.asking.url))
    }
}

/// Whether `response`, a `200`, is `stored`'s version, its body `length`
/// bytes: said to be.
pub(crate) fn is_all_of(response: &RawResponse, stored: &StoredResponse, length: u64) -> bool {
    let validator = super::headers::strong_validator(response.protocol, &response.headers);
    validator.is_some()
        && validator == stored.strong_validator()
        && !is_coded(&response.headers)
        && response.body.wire_length() == Some(length)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cookies::Time;
    use crate::http::HttpBody;
    use crate::url_loader::local_timing;

    fn lines(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn response(status: u16, headers: &[(&str, &str)], length: usize) -> RawResponse {
        let url = Url::parse("http://a.test/").expect("a URL");
        RawResponse {
            status,
            status_text: String::new(),
            headers: lines(headers),
            body: HttpBody::stored(url, StoredBody::from([Bytes::from(vec![0; length])]), None),
            timing: local_timing(ipc::TimeTicks::now()),
            remote_address: None,
            protocol: "h2",
            encoded_headers_length: 0,
            cache_state: protocol::network::CacheState::NotCached,
            fresh_until: None,
        }
    }

    fn stored(headers: &[(&str, &str)]) -> StoredResponse {
        StoredResponse {
            status: 200,
            status_text: "OK".to_owned(),
            protocol: "h2",
            headers: lines(headers),
            request_time: Time::UNIX_EPOCH,
            response_time: Time::UNIX_EPOCH,
            vary: None,
        }
    }

    const V1: (&str, &str) = ("etag", "\"v1\"");
    const V2: (&str, &str) = ("etag", "\"v2\"");

    #[test]
    fn a_gap_is_asked_for_in_place_of_what_was() {
        let asked = lines(&[("accept", "a/b"), ("Range", "bytes=0-"), ("x", "y")]);
        assert_eq!(
            asking_for(&asked, &(5..9), "\"v1\""),
            lines(&[
                ("accept", "a/b"),
                ("x", "y"),
                ("range", "bytes=5-8"),
                ("if-range", "\"v1\""),
            ])
        );
    }

    #[test]
    fn a_part_is_of_the_stored_ones_version_and_starts_where_it_was_asked() {
        let of = |status, headers: &[(&str, &str)], length| {
            let response = response(status, headers, length);
            part_of(&response, &stored(&[V1]), 20, &(5..10))
        };
        let range = |value| ("content-range", value);
        assert_eq!(of(206, &[V1, range("bytes 5-9/20")], 5), Some(5..10));
        // Fewer than were asked for, or more: those that were.
        assert_eq!(of(206, &[V1, range("bytes 5-7/20")], 3), Some(5..8));
        assert_eq!(of(206, &[V1, range("bytes 5-19/20")], 15), Some(5..10));
        // It doesn't say the version, as it should: it was asked for by it.
        assert_eq!(of(206, &[range("bytes 5-9/20")], 5), Some(5..10));
        for (status, headers, length) in [
            (200, &[V1, range("bytes 5-9/20")][..], 5),
            (206, &[V2, range("bytes 5-9/20")], 5),
            (206, &[V1, range("bytes 5-9/21")], 5),
            (206, &[V1, range("bytes 4-9/20")], 6),
            (206, &[V1, range("bytes 5-9/20")], 4),
            (206, &[V1, range("bytes 5-9/*")], 5),
            (206, &[V1], 5),
            (
                206,
                &[V1, range("bytes 5-9/20"), ("content-encoding", "br")],
                5,
            ),
        ] {
            assert_eq!(of(status, headers, length), None, "{headers:?} {length}");
        }
    }

    #[test]
    fn all_of_it_is_of_the_stored_ones_version_only_if_it_says_so() {
        let is = |headers: &[(&str, &str)], length, kept: &[(&str, &str)]| {
            is_all_of(&response(200, headers, length), &stored(kept), 20)
        };
        assert!(is(&[V1], 20, &[V1]));
        assert!(!is(&[V2], 20, &[V1]));
        assert!(!is(&[V1], 19, &[V1]));
        assert!(!is(&[V1, ("content-encoding", "br")], 20, &[V1]));
        // Two that say nothing aren't the same for that.
        assert!(!is(&[], 20, &[V1]));
        assert!(!is(&[], 20, &[]));
    }
}
