//! What an MP4 file is made of: boxes, some of which have others in them
//! (ISO/IEC 14496-12; Chromium's `media::mp4::BoxReader`).

use crate::bytes::Bytes;
use crate::{Error, ReadError};

/// The most that is read of a box that has to be there as a whole: an index. A
/// film of a day has less.
const MOST: u64 = 64 * 1024 * 1024;

/// A box's start, wherever it is in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BoxHeader {
    pub(crate) kind: [u8; 4],
    /// Where what is in it starts.
    pub(crate) body: u64,
    /// Where it ends; none if that is where the file does.
    pub(crate) end: Option<u64>,
}

impl BoxHeader {
    /// The longest one.
    const LEN: usize = 16;

    /// Of the box that starts at `position`, with `data`.
    fn parse(data: &[u8], position: u64) -> Option<Self> {
        let mut fields = Fields(data);
        let short = fields.u32()?;
        let kind = fields.array()?;
        let (header, len) = match short {
            0 => (8, None),
            1 => (16, Some(fields.u64()?)),
            _ => (8, Some(u64::from(short))),
        };
        if len.is_some_and(|len| len < header) {
            return None;
        }
        Some(Self {
            kind,
            body: position.saturating_add(header),
            end: len.map(|len| position.saturating_add(len)),
        })
    }

    /// Of the one at `position` of a file; none if there is none.
    pub(crate) fn at(bytes: &mut Bytes, position: u64) -> Result<Option<Self>, ReadError> {
        Ok(Self::parse(bytes.at(position, Self::LEN)?, position))
    }

    /// All that is in it, as far as the file goes.
    pub(crate) fn read(&self, bytes: &mut Bytes) -> Result<Vec<u8>, Error> {
        let end = self.end.or(bytes.source().byte_len());
        let len = end
            .and_then(|end| end.checked_sub(self.body))
            .filter(|len| *len <= MOST)
            .ok_or(Error::Malformed)?;
        bytes.copy(self.body, len).map_err(Error::Read)
    }
}

/// The boxes in another one, as far as they are whole: what each is, and what is
/// in it.
pub(crate) fn boxes(data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    let mut rest = data;
    std::iter::from_fn(move || {
        let header = BoxHeader::parse(rest, 0)?;
        let len = rest.len() as u64;
        let (one, others) = split(rest, header.end.unwrap_or(len))?;
        rest = others;
        Some((header.kind, split(one, header.body)?.1))
    })
}

fn split(data: &[u8], at: u64) -> Option<(&[u8], &[u8])> {
    data.split_at_checked(usize::try_from(at).ok()?)
}

/// What is in the box that the first of `path` names, or in the one that is in
/// that one, and so on.
pub(crate) fn find<'a>(data: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter().try_fold(data, |data, name| {
        let (_, inner) = boxes(data).find(|(kind, _)| kind == *name)?;
        Some(inner)
    })
}

/// A box's fields, one after the other: the highest byte of each is first.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Fields<'a>(pub(crate) &'a [u8]);

impl<'a> Fields<'a> {
    /// Of a box that has a version and flags before all else.
    pub(crate) fn versioned(data: &'a [u8]) -> Option<(u8, u32, Self)> {
        let mut fields = Self(data);
        let version = fields.u8()?;
        let flags = fields.u24()?;
        Some((version, flags, fields))
    }

    pub(crate) fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    pub(crate) fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    pub(crate) fn u8(&mut self) -> Option<u8> {
        self.array().map(|[byte]| byte)
    }

    pub(crate) fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_be_bytes)
    }

    pub(crate) fn u24(&mut self) -> Option<u32> {
        self.array()
            .map(|[high, middle, low]| u32::from_be_bytes([0, high, middle, low]))
    }

    pub(crate) fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_be_bytes)
    }

    pub(crate) fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_be_bytes)
    }

    /// One of 64 bits where `wide`, and of 32 otherwise.
    pub(crate) fn number(&mut self, wide: bool) -> Option<u64> {
        if wide {
            self.u64()
        } else {
            self.u32().map(u64::from)
        }
    }

    /// One that is there only if `it_is`, and is `otherwise` if it isn't.
    pub(crate) fn u32_if(&mut self, it_is: bool, otherwise: u32) -> Option<u32> {
        if it_is { self.u32() } else { Some(otherwise) }
    }
}
