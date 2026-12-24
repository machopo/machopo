//! The part of a resource a request's `Range` asks for (Chromium's
//! `HttpByteRange`).

use std::ops::Range;

use protocol::network::parse_single_range;

/// A `Range` header of one range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ByteRange {
    /// From this byte on, up to and with the second if there is one.
    From(u64, Option<u64>),
    /// This many bytes, the last ones.
    Last(u64),
}

impl ByteRange {
    /// What the header `value` asks for; none if it isn't one valid range
    /// of bytes (`PartialData::Init`), or has spaces within it, which
    /// servers don't all read the same.
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match parse_single_range(value.trim_matches([' ', '\t']))? {
            (Some(first), last) => Some(Self::From(first, last)),
            (None, Some(length)) if length > 0 => Some(Self::Last(length)),
            _ => None,
        }
    }

    /// Which bytes of a resource of `length` it is; none if it has none of
    /// them (`ComputeBounds`).
    pub(crate) fn of(self, length: u64) -> Option<Range<u64>> {
        let part = match self {
            Self::From(first, last) => {
                first..last.map_or(length, |last| last.saturating_add(1).min(length))
            }
            Self::Last(suffix) => length.saturating_sub(suffix)..length,
        };
        (!part.is_empty()).then_some(part)
    }
}

/// The `Content-Range` of the bytes `part` of a resource of `length`.
pub(crate) fn content_range(part: &Range<u64>, length: u64) -> String {
    let last = part.end.saturating_sub(1);
    format!("bytes {}-{last}/{length}", part.start)
}

/// Which bytes a `206`'s `Content-Range` says it has, and how long the
/// resource is (`GetContentRangeFor206`); none if it doesn't say both, or
/// they can't be, or are more than any file has.
pub(crate) fn parse_content_range(value: &str) -> Option<(Range<u64>, u64)> {
    let number = |digits: &str| -> Option<u64> {
        let digits = digits.trim_matches([' ', '\t']);
        // No sign, which `parse` would take.
        let all_digits = digits.bytes().all(|b| b.is_ascii_digit());
        all_digits.then(|| digits.parse().ok()).flatten()
    };
    let (unit, rest) = value.trim_matches([' ', '\t']).split_once([' ', '\t'])?;
    let (part, length) = rest.split_once('/')?;
    let (first, last) = part.split_once('-')?;
    let (first, last, length) = (number(first)?, number(last)?, number(length)?);
    let fits = first <= last && last < length && i64::try_from(length).is_ok();
    (unit.eq_ignore_ascii_case("bytes") && fits).then(|| (first..last.saturating_add(1), length))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_valid_range_is_read() {
        let parsed = [
            ("bytes=0-1", Some(ByteRange::From(0, Some(1)))),
            ("bytes=5-5", Some(ByteRange::From(5, Some(5)))),
            ("bytes=7-", Some(ByteRange::From(7, None))),
            ("bytes=-3", Some(ByteRange::Last(3))),
            (" Bytes=1-2\t", Some(ByteRange::From(1, Some(2)))),
            ("bytes=1 2-30", None),
            ("bytes=1 - 2", None),
            ("bytes=-0", None),
            ("bytes=2-1", None),
            ("bytes=-", None),
            ("bytes=0-1,3-4", None),
            ("items=0-1", None),
            ("", None),
        ];
        for (value, range) in parsed {
            assert_eq!(ByteRange::parse(value), range, "{value}");
        }
    }

    #[test]
    fn its_bytes_of_a_resource() {
        assert_eq!(ByteRange::From(0, Some(1)).of(10), Some(0..2));
        assert_eq!(ByteRange::From(8, Some(99)).of(10), Some(8..10));
        assert_eq!(ByteRange::From(9, None).of(10), Some(9..10));
        assert_eq!(ByteRange::From(0, Some(u64::MAX)).of(10), Some(0..10));
        assert_eq!(ByteRange::Last(3).of(10), Some(7..10));
        assert_eq!(ByteRange::Last(99).of(10), Some(0..10));
        assert_eq!(ByteRange::From(10, None).of(10), None);
        assert_eq!(ByteRange::From(11, Some(12)).of(10), None);
        assert_eq!(ByteRange::From(0, None).of(0), None);
        assert_eq!(ByteRange::Last(1).of(0), None);
    }

    #[test]
    fn a_content_range_and_what_it_says_of_the_whole() {
        assert_eq!(content_range(&(0..2), 10), "bytes 0-1/10");
        assert_eq!(content_range(&(9..10), 10), "bytes 9-9/10");
        assert_eq!(parse_content_range("bytes 0-1/10"), Some((0..2, 10)));
        assert_eq!(parse_content_range(" Bytes 9 - 9 / 10 "), Some((9..10, 10)));
        let longest = i64::MAX;
        assert_eq!(
            parse_content_range(&format!("bytes 5-6/{longest}")),
            Some((5..7, longest.unsigned_abs()))
        );
        for unknown in [
            "",
            "bytes",
            "bytes 0-1",
            "bytes 0-1/*",
            "bytes */10",
            "bytes 0-1/-1",
            "bytes +0-1/10",
            "bytes 0-1/",
            "bytes -1/10",
            "bytes=0-1/10",
            "items 0-1/10",
            "bytes 2-1/10",
            "bytes 0-10/10",
            "bytes 0-1/9223372036854775808",
            "bytes 0-1/99999999999999999999",
            "bytes 0-1, 3-4/10",
        ] {
            assert_eq!(parse_content_range(unknown), None, "{unknown}");
        }
    }
}
