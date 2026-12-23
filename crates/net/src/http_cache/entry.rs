//! A stored response (Chromium's `HttpResponseInfo`): its head as the
//! transport gave it, when it was asked for and came, and its `Vary`; and
//! an entry as a load gets it, with its body.

use std::ops::Range;

use super::body::StoredBody;
use super::headers::first_value;
use super::range::ByteRange;
use super::vary::VaryData;
use crate::cookies::Time;

/// An entry's number: the load's that wrote it, and on disk its row's
/// (Chromium's `ResId`). The cache hands them out, higher ones later, and
/// none twice while machopo runs, not even for a database started over: an
/// entry's is never another's.
pub(crate) type EntryId = i64;

/// A response's head, as it is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StoredResponse {
    pub(crate) status: u16,
    pub(crate) status_text: String,
    /// `http/1.1`, `h2`...
    pub(crate) protocol: &'static str,
    /// Names lowercase, in order; no `Set-Cookie` (the cache never sets a
    /// cookie again, Chromium's `PERSIST_SANS_COOKIES`).
    pub(crate) headers: Vec<(String, String)>,
    /// When the request it answers was sent, and when its head came: what
    /// its age counts from.
    pub(crate) request_time: Time,
    pub(crate) response_time: Time,
    pub(crate) vary: Option<VaryData>,
}

impl StoredResponse {
    /// What it takes of the cache's size without its body, in bytes: its
    /// headers and its `Vary`'s values (Chromium counts an entry's key and
    /// its data streams).
    pub(crate) fn size(&self) -> u64 {
        let len = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
        let headers = self.headers.iter().fold(0u64, |sum, (name, value)| {
            sum.saturating_add(len(name.len()))
                .saturating_add(len(value.len()))
        });
        let vary = match &self.vary {
            Some(VaryData::Values(values)) => len(values.len()),
            Some(VaryData::Digest(digest)) => len(digest.len()),
            Some(VaryData::Star) | None => 0,
        };
        headers
            .saturating_add(len(self.status_text.len()))
            .saturating_add(vary)
    }

    /// Whether its body is in a coding: its bytes aren't the resource's,
    /// which a `Range` counts.
    pub(crate) fn is_coded(&self) -> bool {
        first_value(&self.headers, "content-encoding").is_some()
    }

    /// Which bytes of its body, `length` in all, answer a request for
    /// `range`; none if all of it does: there is no range, or this isn't
    /// the resource, or it hasn't those (`DoSetupEntryForRead` answers one
    /// it can't satisfy with the whole response).
    pub(crate) fn part(&self, range: Option<ByteRange>, length: u64) -> Option<Range<u64>> {
        if self.status != 200 || self.is_coded() {
            return None;
        }
        range?.of(length)
    }
}

/// An entry, as a load that looks for one gets it.
pub(crate) struct Entry {
    pub(crate) id: EntryId,
    pub(crate) response: StoredResponse,
    /// How long all of its body is.
    pub(crate) length: u64,
    /// What `body` is of it, if not all.
    pub(crate) part: Option<Range<u64>>,
    /// The body as the wire had it.
    pub(crate) body: StoredBody,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response() -> StoredResponse {
        StoredResponse {
            status: 200,
            status_text: "OK".to_owned(),
            protocol: "h2",
            headers: vec![("etag".to_owned(), "\"v1\"".to_owned())],
            request_time: Time::UNIX_EPOCH,
            response_time: Time::UNIX_EPOCH,
            vary: Some(VaryData::Values("en\n".to_owned())),
        }
    }

    #[test]
    fn its_size_counts_headers_vary_and_status_text() {
        let response = response();
        // 4 + 4, 2, 3.
        assert_eq!(response.size(), 13);
        let star = StoredResponse {
            vary: Some(VaryData::Star),
            ..response.clone()
        };
        assert_eq!(star.size(), 10);
        // One on disk: its values' digest.
        let digest = StoredResponse {
            vary: response.vary.clone().map(VaryData::digested),
            ..response
        };
        assert_eq!(digest.size(), 10 + 32);
    }

    #[test]
    fn a_range_is_answered_with_a_part_of_an_uncoded_200() {
        let range = Some(ByteRange::From(2, Some(4)));
        let whole = response();
        assert_eq!(whole.part(range, 10), Some(2..5));
        assert_eq!(whole.part(None, 10), None);
        assert_eq!(whole.part(range, 2), None);
        let not_found = StoredResponse {
            status: 404,
            ..response()
        };
        assert_eq!(not_found.part(range, 10), None);
        let coded = StoredResponse {
            headers: vec![("content-encoding".to_owned(), "gzip".to_owned())],
            ..response()
        };
        assert_eq!(coded.part(range, 10), None);
    }
}
