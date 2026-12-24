//! A stored response (Chromium's `HttpResponseInfo`): its head as the
//! transport gave it, when it was asked for and came, and its `Vary`; and
//! an entry as a load gets it, with its body.
//!
//! An entry may have only parts of its body: those a load that stopped had
//! got to, and those a `Range` asked for. Its head is that of the whole
//! response all the same, a `200`'s, and it knows how long that is. Chromium
//! keeps the two kinds apart (`truncated`, sparse), and one can't go on
//! from the other.

use std::ops::Range;

use super::body::{StoredBody, Using};
use super::headers::{has_value, is_coded, strong_validator};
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

    /// What says exactly which version of the resource it is: a header and
    /// its value.
    pub(crate) fn strong_validator(&self) -> Option<(&'static str, &str)> {
        strong_validator(self.protocol, &self.headers)
    }

    /// Whether what there is of its body is worth keeping without the rest,
    /// which a `Range` can ask for and which would then be of the same bytes
    /// (`CanResume`, `ShouldTruncate`).
    pub(crate) fn is_resumable(&self) -> bool {
        self.status == 200
            && !self.is_coded()
            && self.strong_validator().is_some()
            && !has_value(&self.headers, "accept-ranges", "none")
            && !has_value(&self.headers, "vary", "range")
    }

    /// Whether its body is in a coding: its bytes aren't the resource's,
    /// which a `Range` counts.
    pub(crate) fn is_coded(&self) -> bool {
        is_coded(&self.headers)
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
    /// Which one it is; what there is of it is known as long as this is.
    pub(crate) using: Using,
    pub(crate) response: StoredResponse,
    /// How long all of its body is.
    pub(crate) length: u64,
    /// Whether all of that is there.
    pub(crate) is_whole: bool,
    /// The part of it that was asked for, if not all.
    pub(crate) part: Option<Range<u64>>,
    /// What there is of what was asked for, as the wire had it, from its
    /// start on: all, or enough to be worth it, or nothing.
    pub(crate) body: StoredBody,
}

impl Entry {
    /// Which bytes of its body were asked for.
    pub(crate) fn wanted(&self) -> Range<u64> {
        self.part.clone().unwrap_or(0..self.length)
    }

    /// Whether [`Self::body`] is all that was asked for.
    pub(crate) fn has_all(&self) -> bool {
        let wanted = self.wanted();
        self.body.length() == wanted.end.saturating_sub(wanted.start)
    }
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
    fn a_part_is_worth_keeping_if_the_rest_can_be_had() {
        let with = |name: &str, value: &str| {
            let mut response = response();
            response.headers.push((name.to_owned(), value.to_owned()));
            response
        };
        assert!(response().is_resumable());
        assert!(with("accept-ranges", "bytes").is_resumable());
        assert!(with("vary", "Accept-Encoding").is_resumable());
        for response in [
            with("content-encoding", "gzip"),
            with("accept-ranges", "none"),
            with("vary", "Accept, Range"),
            StoredResponse {
                status: 404,
                ..response()
            },
            StoredResponse {
                headers: Vec::new(),
                ..response()
            },
            StoredResponse {
                protocol: "http/1.0",
                ..response()
            },
        ] {
            assert!(!response.is_resumable(), "{response:?}");
        }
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
