//! Where the system's FFmpeg is, and what is called and read of it.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::mem::offset_of;
use std::ptr;
use std::sync::OnceLock;

use super::decoder::Context;
use crate::error::Error;
use crate::ffi;

/// The versions of `libavcodec` that this knows, the newest first, each with the
/// `libavutil` that it comes with: FFmpeg 9 and 8 to 6. One of another number may have
/// anything anywhere.
const VERSIONS: [(&CStr, &CStr, Places); 4] = [
    (c"libavcodec.so.63", c"libavutil.so.61", SINCE_61),
    (c"libavcodec.so.62", c"libavutil.so.60", SINCE_61),
    (c"libavcodec.so.61", c"libavutil.so.59", SINCE_61),
    (c"libavcodec.so.60", c"libavutil.so.58", IN_60),
];

/// Where the fields are, in bytes, that aren't in the same place in all versions, and
/// that nothing but the struct has: for the GPU to decode.
#[derive(Clone, Copy)]
pub(super) struct Places {
    /// Of an `AVCodecContext`.
    pub get_format: usize,
    pub hw_device_ctx: usize,
    /// Of an `AVHWDeviceContext`.
    pub hwctx: usize,
}

const SINCE_61: Places = Places {
    get_format: 192,
    hw_device_ctx: 560,
    hwctx: 16,
};

const IN_60: Places = Places {
    get_format: 152,
    hw_device_ctx: 864,
    hwctx: 24,
};

/// FFmpeg's own decoder of AAC. Others that it may be built with give samples of another
/// kind.
const AAC: &CStr = c"aac";

/// The decoders of H.264 that do it on the CPU, the best first: FFmpeg's own, and
/// Cisco's OpenH264, which is all that some systems have. By their names, as the others
/// ask for a device.
const H264: [&CStr; 2] = [OWN_H264, OPENH264];
pub(super) const OWN_H264: &CStr = c"h264";
const OPENH264: &CStr = c"libopenh264";

/// What an `AVCodecContext` starts with.
#[repr(C)]
pub(super) struct ContextStart {
    _others: [u64; 6],
    /// Nothing of FFmpeg's.
    pub opaque: *mut c_void,
}

/// What an `AVPacket` starts with.
#[repr(C)]
pub(crate) struct PacketStart {
    _buf: *mut c_void,
    pub pts: i64,
    _dts: i64,
    pub data: *mut u8,
    pub size: c_int,
}

/// What an `AVFrame` starts with.
#[repr(C)]
pub(crate) struct FrameStart {
    pub data: [*mut u8; 8],
    pub linesize: [c_int; 8],
    _extended_data: *mut *mut u8,
    pub width: c_int,
    pub height: c_int,
    pub nb_samples: c_int,
    pub format: c_int,
    /// Not the same in all versions.
    _others: [u32; 4],
    pub pts: i64,
}

/// What an `AVCodecParameters` starts with.
#[repr(C)]
pub(crate) struct ParametersStart {
    _codec_type: c_int,
    _codec_id: c_uint,
    _codec_tag: u32,
    pub extradata: *mut u8,
    pub extradata_size: c_int,
}

// Each is where our own FFmpeg has it, whose version is one of these.
const _: () = {
    assert!(offset_of!(ContextStart, opaque) == offset_of!(ffi::AVCodecContext, opaque));
    assert!(SINCE_61.get_format == offset_of!(ffi::AVCodecContext, get_format));
    assert!(SINCE_61.hw_device_ctx == offset_of!(ffi::AVCodecContext, hw_device_ctx));
    assert!(SINCE_61.hwctx == offset_of!(ffi::AVHWDeviceContext, hwctx));
    assert!(offset_of!(PacketStart, pts) == offset_of!(ffi::AVPacket, pts));
    assert!(offset_of!(PacketStart, data) == offset_of!(ffi::AVPacket, data));
    assert!(offset_of!(PacketStart, size) == offset_of!(ffi::AVPacket, size));
    assert!(offset_of!(FrameStart, data) == offset_of!(ffi::AVFrame, data));
    assert!(offset_of!(FrameStart, linesize) == offset_of!(ffi::AVFrame, linesize));
    assert!(offset_of!(FrameStart, width) == offset_of!(ffi::AVFrame, width));
    assert!(offset_of!(FrameStart, height) == offset_of!(ffi::AVFrame, height));
    assert!(offset_of!(FrameStart, nb_samples) == offset_of!(ffi::AVFrame, nb_samples));
    assert!(offset_of!(FrameStart, format) == offset_of!(ffi::AVFrame, format));
    assert!(offset_of!(FrameStart, pts) == offset_of!(ffi::AVFrame, pts));
};

macro_rules! functions {
    ($($library:ident: $name:ident($($type:ty),*) $(-> $returns:ty)?;)*) => {
        /// The functions that are called.
        pub(crate) struct Functions {
            $(pub $name: unsafe extern "C" fn($($type),*) $(-> $returns)?,)*
        }

        impl Functions {
            /// Those of the two libraries, which stay open; none if one isn't there.
            fn of(codec: Opened, util: Opened) -> Option<Self> {
                let libraries = Libraries { codec, util };
                Some(Self {
                    $($name: {
                        const NAME: &CStr = match CStr::from_bytes_with_nul(
                            concat!(stringify!($name), "\0").as_bytes(),
                        ) {
                            Ok(name) => name,
                            Err(_) => panic!("a name with a zero in it"),
                        };
                        let found = libraries.$library.symbol(NAME)?;
                        // SAFETY: what one of `VERSIONS` has by this name is a function
                        // of this type (S1).
                        unsafe {
                            std::mem::transmute::<
                                ptr::NonNull<c_void>,
                                unsafe extern "C" fn($($type),*) $(-> $returns)?,
                            >(found)
                        }
                    },)*
                })
            }
        }
    };
}

functions! {
    codec: avcodec_find_decoder_by_name(*const c_char) -> *const ffi::AVCodec;
    codec: avcodec_alloc_context3(*const ffi::AVCodec) -> *mut ffi::AVCodecContext;
    codec: avcodec_free_context(*mut *mut ffi::AVCodecContext);
    codec: avcodec_parameters_alloc() -> *mut ParametersStart;
    codec: avcodec_parameters_free(*mut *mut ParametersStart);
    codec: avcodec_parameters_to_context(*mut ffi::AVCodecContext, *const ParametersStart) -> c_int;
    codec: avcodec_open2(*mut ffi::AVCodecContext, *const ffi::AVCodec, *mut *mut ffi::AVDictionary) -> c_int;
    codec: avcodec_send_packet(*mut ffi::AVCodecContext, *const PacketStart) -> c_int;
    codec: avcodec_receive_frame(*mut ffi::AVCodecContext, *mut FrameStart) -> c_int;
    codec: avcodec_flush_buffers(*mut ffi::AVCodecContext);
    codec: av_packet_alloc() -> *mut PacketStart;
    codec: av_new_packet(*mut PacketStart, c_int) -> c_int;
    codec: av_packet_free(*mut *mut PacketStart);
    util: av_buffer_unref(*mut *mut ffi::AVBufferRef);
    util: av_frame_alloc() -> *mut FrameStart;
    util: av_frame_free(*mut *mut FrameStart);
    util: av_frame_get_plane_buffer(*const FrameStart, c_int) -> *mut ffi::AVBufferRef;
    util: av_hwdevice_ctx_alloc(ffi::AVHWDeviceType::Type) -> *mut ffi::AVBufferRef;
    util: av_hwdevice_ctx_init(*mut ffi::AVBufferRef) -> c_int;
    util: av_mallocz(usize) -> *mut c_void;
    util: av_opt_set(*mut c_void, *const c_char, *const c_char, c_int) -> c_int;
    util: av_opt_set_int(*mut c_void, *const c_char, i64, c_int) -> c_int;
    util: av_opt_get_int(*mut c_void, *const c_char, c_int, *mut i64) -> c_int;
    util: av_log_set_level(c_int);
}

impl Functions {
    fn load() -> Option<(Self, Places)> {
        VERSIONS.iter().find_map(|(codec, util, places)| {
            let codec = Opened::open(codec)?;
            Some((Self::of(codec, Opened::open(util)?)?, *places))
        })
    }
}

struct Libraries {
    codec: Opened,
    util: Opened,
}

/// A library of the system's. It is never closed: what is found in it stays valid.
#[derive(Clone, Copy)]
struct Opened(ptr::NonNull<c_void>);

impl Opened {
    fn open(name: &CStr) -> Option<Self> {
        // SAFETY: `name` is a string. What the library runs as it is loaded is the
        // system's, as with those that the program is linked with. Its names are for
        // itself: they aren't mixed up with those of our own FFmpeg.
        let opened = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        ptr::NonNull::new(opened).map(Self)
    }

    fn symbol(self, name: &CStr) -> Option<ptr::NonNull<c_void>> {
        // SAFETY: a library that is open, and a string.
        ptr::NonNull::new(unsafe { libc::dlsym(self.0.as_ptr(), name.as_ptr()) })
    }
}

/// The system's FFmpeg, and what it decodes.
pub(crate) struct Library {
    pub(super) functions: &'static Functions,
    pub(super) places: Places,
    /// The best of [`H264`] that works.
    h264: Option<&'static CStr>,
    has_aac: bool,
}

static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();

/// Finds the system's FFmpeg. It reads files, so it is for before the process gives up
/// what it could do that with; what is decoded after that needs nothing else. Whoever is
/// in no sandbox needn't call it.
pub fn load() {
    library();
}

/// The system's FFmpeg, if it has one of a version that this knows.
pub(crate) fn library() -> Option<&'static Library> {
    LIBRARY.get_or_init(Library::open).as_ref()
}

/// A decoder of AAC, of what a container has for that.
pub(crate) fn aac_decoder(extradata: &[u8]) -> Result<Context, Error> {
    let functions = library().ok_or(Error::Unsupported)?.functions;
    // It has no use for threads.
    Context::new(functions, AAC, extradata, |options| {
        options.set(c"threads", 1)
    })
}

impl Library {
    fn open() -> Option<Self> {
        static FUNCTIONS: OnceLock<Option<(Functions, Places)>> = OnceLock::new();
        let (functions, places) = FUNCTIONS.get_or_init(Functions::load).as_ref()?;
        // What it says of a broken stream isn't for the page's console, nor for ours.
        // SAFETY: it sets a number of the library's, atomically.
        unsafe { (functions.av_log_set_level)(ffi::AV_LOG_QUIET) };
        // One that is there may still not work: where there is no OpenH264, Fedora has
        // something empty in its place.
        let works = |name: &&CStr| Context::new(functions, name, &[], |_| Ok(())).is_ok();
        Some(Self {
            functions,
            places: *places,
            h264: H264.into_iter().find(works),
            has_aac: works(&AAC),
        })
    }

    /// The name of its decoder of H.264.
    pub(super) fn h264(&self) -> Option<&'static CStr> {
        self.h264
    }

    pub(crate) fn has_h264(&self) -> bool {
        self.h264.is_some()
    }

    /// Whether that is FFmpeg's own, which decodes all that there is.
    pub(super) fn has_own_h264(&self) -> bool {
        self.h264.is_some_and(|name| name == OWN_H264)
    }

    pub(crate) fn has_aac(&self) -> bool {
        self.has_aac
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_best_that_works_decodes() {
        let library = library().expect("the system's FFmpeg");
        let opens = |name| Context::new(library.functions, name, &[], |_| Ok(())).is_ok();
        assert_eq!(
            library.h264(),
            Some(if opens(c"h264") { c"h264" } else { OPENH264 })
        );
        assert_eq!(library.has_own_h264(), opens(c"h264"));
        assert!(library.has_aac() && opens(AAC) && !opens(c"no such decoder"));
    }

    /// Each version has one of FFmpeg's own where a decoder is told what is asked for a
    /// format, till it is told another.
    #[test]
    fn the_fields_are_where_that_version_has_them() {
        let library = library().expect("the system's FFmpeg");
        let functions = library.functions;
        // SAFETY: names, a context of our own that is larger than where this is read, and a
        // device of our own that is never opened; each is freed once.
        unsafe {
            let own = VERSIONS
                .iter()
                .find_map(|(codec, ..)| Opened::open(codec)?.symbol(c"avcodec_default_get_format"));
            let mut context = (functions.avcodec_alloc_context3)(ptr::null());
            let field = |at| context.byte_add(at).cast::<*mut c_void>().read();
            assert_eq!(field(library.places.get_format), own.unwrap().as_ptr());
            assert!(field(library.places.hw_device_ctx).is_null());
            assert!((*context.cast::<ContextStart>()).opaque.is_null());
            (functions.avcodec_free_context)(&mut context);

            let kind = ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI;
            let mut device = (functions.av_hwdevice_ctx_alloc)(kind);
            assert!(!device.is_null(), "it knows nothing of VA-API");
            let fields = (*device).data;
            // Its kind is right before it, in every version.
            let before = fields.byte_add(library.places.hwctx).byte_sub(8);
            assert_eq!(before.cast::<ffi::AVHWDeviceType::Type>().read(), kind);
            (functions.av_buffer_unref)(&mut device);
        }
    }

    /// The linker gives a library what the program has by a name, if that shows it. The
    /// system's FFmpeg would call ours then, of another version.
    #[test]
    fn our_own_is_not_seen_by_the_systems() {
        for name in [c"avcodec_open2", c"av_frame_alloc", c"av_malloc"] {
            // SAFETY: a string, asked for in all that is there for everyone.
            let seen = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
            assert!(seen.is_null(), "{name:?}");
        }
    }
}
