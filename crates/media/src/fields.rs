//! Numbers out of a file.

/// What is in a part of a file, one after the other: the highest byte of each
/// number is first.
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
