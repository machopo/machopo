//! The bindings the release holds, made with its libraries from the same
//! headers.

#[allow(warnings, clippy::all, reason = "bindgen's")]
mod bindings {
    include!(env!("GREMPREG_BINDINGS"));
}

pub use bindings::*;

/// `AV_CODEC_FLAG_UNALIGNED`, a part of FFmpeg's ABI that the release's
/// bindings leave out: a picture is cropped where the stream says, not at the
/// nearest place whose address is aligned.
pub const AV_CODEC_FLAG_UNALIGNED: std::ffi::c_int = 1;

#[cfg(test)]
mod tests {
    use std::ffi::CStr;

    use super::*;

    #[test]
    fn the_library_is_the_one_the_bindings_are_of() {
        // SAFETY: it takes nothing and gives a number.
        assert_eq!(unsafe { avcodec_version() }, GREMPREG_LIBAVCODEC_VERSION);
    }

    /// What we may link statically and ship depends on it.
    #[test]
    fn nothing_of_the_gpl_is_in_it() {
        // SAFETY: both give a constant string.
        let (license, options) = unsafe {
            (
                CStr::from_ptr(avcodec_license()),
                CStr::from_ptr(avcodec_configuration()),
            )
        };
        assert_eq!(license, c"LGPL version 2.1 or later");
        let options = options.to_str().unwrap();
        for not in ["--enable-gpl", "--enable-nonfree", "--enable-version3"] {
            assert!(!options.contains(not), "{options}");
        }
    }
}
