//! What an MP4 file is made of: boxes, some of which have others in them
//! (ISO/IEC 14496-12; Chromium's `media::mp4::BoxReader`).

use crate::bytes::Bytes;
use crate::fields::Fields;
use crate::{Error, ReadError};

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
    pub(crate) const LEN: usize = 16;

    /// Of the box that starts at `position`, with `data`.
    pub(crate) fn parse(data: &[u8], position: u64) -> Option<Self> {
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
        bytes.part(self.body, self.end)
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
