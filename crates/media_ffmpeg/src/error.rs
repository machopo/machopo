//! What a decoder says when it gives no frame.

use std::ffi::c_int;
use std::fmt;

use crate::ffi;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The stream is one this crate doesn't decode: over the limits, not
    /// 8 bits of 4:2:0, or with something FFmpeg hasn't got.
    Unsupported,
    /// The packet, or the extradata, is broken. The packets after it may
    /// still decode.
    InvalidData,
    /// Frames are waiting: `receive` until it gives none, then send again.
    /// The packet wasn't taken.
    FramesWaiting,
    /// `finish` was called. After a `flush`, packets are taken again.
    Finished,
    OutOfMemory,
    /// The GPU's device is gone, which its driver failed on.
    DeviceLost,
    /// The GPU's driver failed for no reason that is the stream's: its own number
    /// for that.
    DriverFailed(c_int),
    /// The pictures are of another size from the packet on, which this decoder
    /// can't go on with. Another may, from that packet.
    SizeChanged,
}

impl Error {
    /// What `code`, a negative one a call gave, means.
    pub(crate) fn of(code: c_int) -> Self {
        match code {
            ffi::GREMPREG_ERROR_AGAIN => Self::FramesWaiting,
            ffi::GREMPREG_ERROR_END => Self::Finished,
            ffi::GREMPREG_ERROR_NO_MEMORY => Self::OutOfMemory,
            // What a picture over `max_pixels` is.
            ffi::GREMPREG_ERROR_INVALID | ffi::GREMPREG_ERROR_NOT_IMPLEMENTED => Self::Unsupported,
            _ => Self::InvalidData,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let what = match self {
            Self::Unsupported => "the stream isn't one we decode",
            Self::InvalidData => "the data is broken",
            Self::FramesWaiting => "frames are waiting to be received",
            Self::Finished => "the decoder was told the stream ended",
            Self::OutOfMemory => "out of memory",
            Self::DeviceLost => "the GPU device was lost",
            Self::SizeChanged => "the pictures are of another size from here on",
            Self::DriverFailed(status) => return write!(f, "the GPU's driver failed ({status})"),
        };
        f.write_str(what)
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_code_is_an_error() {
        let codes = [
            (ffi::GREMPREG_ERROR_AGAIN, Error::FramesWaiting),
            (ffi::GREMPREG_ERROR_END, Error::Finished),
            (ffi::GREMPREG_ERROR_NO_MEMORY, Error::OutOfMemory),
            (ffi::GREMPREG_ERROR_INVALID, Error::Unsupported),
            (ffi::GREMPREG_ERROR_NOT_IMPLEMENTED, Error::Unsupported),
            (ffi::GREMPREG_ERROR_INVALID_DATA, Error::InvalidData),
            (c_int::MIN, Error::InvalidData),
        ];
        for (code, error) in codes {
            assert_eq!(Error::of(code), error, "{code}");
        }
    }
}
