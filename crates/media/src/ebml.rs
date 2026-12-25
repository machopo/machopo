//! What a WebM file is made of: elements, some of which have others in them
//! (RFC 8794; Chromium's `media::WebMParser`).

use crate::bytes::Bytes;
use crate::fields::Fields;
use crate::{Error, ReadError};

/// A number that says itself how many bytes it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Number {
    pub(crate) value: u64,
    /// The highest one of as many bytes. As a length it says that it isn't
    /// known.
    pub(crate) most: u64,
}

impl Number {
    pub(crate) fn read(fields: &mut Fields) -> Option<Self> {
        let first = fields.u8()?;
        let more = first.leading_zeros();
        // One of more than eight bytes is none.
        let most = 0x7f_u8.checked_shr(more)?;
        let mut number = Self {
            value: u64::from(first & most),
            most: u64::from(most),
        };
        for _ in 0..more {
            number.value = number.value << 8 | u64::from(fields.u8()?);
            number.most = number.most << 8 | 0xff;
        }
        Some(number)
    }
}

/// An element's start, wherever it is in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Element {
    /// As it is written in the lists of them.
    pub(crate) id: u32,
    /// Where what is in it starts.
    pub(crate) body: u64,
    /// Where it ends; none if that shows only by what comes after it.
    pub(crate) end: Option<u64>,
}

impl Element {
    /// The longest one.
    pub(crate) const LEN: usize = 12;

    /// Of the element that starts at `position`, with `data`; none if that is none, or
    /// not enough of it.
    pub(crate) fn parse(data: &[u8], position: u64) -> Option<Self> {
        let mut fields = Fields(data);
        let id = match data.first()?.leading_zeros() {
            0 => u32::from(fields.u8()?),
            1 => u32::from(fields.u16()?),
            2 => fields.u24()?,
            3 => fields.u32()?,
            _ => return None,
        };
        let len = Number::read(&mut fields)?;
        let header = data.len().saturating_sub(fields.0.len()) as u64;
        let body = position.saturating_add(header);
        let end = (len.value != len.most).then(|| body.saturating_add(len.value));
        Some(Self { id, body, end })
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

/// The elements in another one, as far as they are whole: what each is, and what
/// is in it.
pub(crate) fn elements(data: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    let mut rest = data;
    std::iter::from_fn(move || {
        let element = Element::parse(rest, 0)?;
        let end = element.end.map(usize::try_from)?.ok()?;
        let (one, others) = rest.split_at_checked(end)?;
        rest = others;
        Some((element.id, one.get(usize::try_from(element.body).ok()?..)?))
    })
}

/// What is in the first one of `data` that is `id`.
pub(crate) fn find(data: &[u8], id: u32) -> Option<&[u8]> {
    elements(data)
        .find(|(found, _)| *found == id)
        .map(|(_, data)| data)
}

/// The number that is all of an element.
pub(crate) fn unsigned(data: &[u8]) -> Option<u64> {
    if data.len() > 8 {
        return None;
    }
    let value = data
        .iter()
        .fold(0, |value, byte| value << 8 | u64::from(*byte));
    Some(value)
}

/// The same, of one that may have a fraction.
pub(crate) fn float(data: &[u8]) -> Option<f64> {
    let mut fields = Fields(data);
    match data.len() {
        4 => fields.u32().map(f32::from_bits).map(f64::from),
        8 => fields.u64().map(f64::from_bits),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_as_long_as_it_says() {
        for (bytes, value, most) in [
            (&[0x81][..], 1, 0x7f),
            (&[0xff], 0x7f, 0x7f),
            (&[0x40, 0x02], 2, 0x3fff),
            (&[0x1f, 0xff, 0xff, 0xfe], 0x0fff_fffe, 0x0fff_ffff),
            (&[1, 0, 0, 0, 0, 0, 0, 9], 9, 0xff_ffff_ffff_ffff),
        ] {
            // What follows isn't of it.
            let more = [bytes, &[7]].concat();
            let mut fields = Fields(&more);
            assert_eq!(Number::read(&mut fields), Some(Number { value, most }));
            assert_eq!(fields.0, [7]);
            assert_eq!(Number::read(&mut Fields(&bytes[..bytes.len() - 1])), None);
        }
        assert_eq!(Number::read(&mut Fields(&[0; 10])), None);
    }

    #[test]
    fn an_element_has_others_in_it() {
        let data = [
            0xe7, 0x81, 5, // One of a byte.
            0x42, 0x86, 0x40, 0x02, 1, 2, // Whose length is longer than it needs.
            0x1f, 0x43, 0xb6, 0x75, 0x80, // Of nothing.
            0x2a, 0xd7, 0xb1, 0x83, 1, 2, 3, //
            0xa3, 0x85, 1, 2, // Cut.
        ];
        let expected: [(u32, &[u8]); 4] = [
            (0xe7, &[5]),
            (0x4286, &[1, 2]),
            (0x1f43_b675, &[]),
            (0x2a_d7b1, &[1, 2, 3]),
        ];
        assert!(elements(&data).eq(expected));
        assert_eq!(find(&data, 0x4286), Some(&[1, 2][..]));
        assert_eq!(find(&data, 0xa3), None);
        // How long it is isn't known; an identifier of more than four bytes.
        assert_eq!(
            elements(&[&[0xe7, 0xff][..], &[5; 200]].concat()).count(),
            0
        );
        assert_eq!(elements(&[0x08, 0, 0, 0, 1, 0x81, 5]).count(), 0);
    }

    #[test]
    fn what_a_number_is_in_an_element() {
        assert_eq!(unsigned(&[]), Some(0));
        assert_eq!(unsigned(&[1, 2]), Some(0x102));
        assert_eq!(unsigned(&[0xff; 8]), Some(u64::MAX));
        assert_eq!(unsigned(&[0; 9]), None);
        assert_eq!(float(&1.5_f32.to_be_bytes()), Some(1.5));
        assert_eq!(float(&0.1_f64.to_be_bytes()), Some(0.1));
        assert_eq!(float(&[0; 3]), None);
    }
}
