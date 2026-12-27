//! The system's libva, by which the driver of a GPU is asked to decode (VA-API),
//! loaded as machopo runs: a program that is linked with it doesn't start where
//! there is none.
//!
//! FFmpeg calls libva's functions by their names, and is linked with those here,
//! which call the system's. (Chromium has the like made from `va.sigs`, Firefox in
//! `mozva.c`.)

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::fmt;
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::ptr::{self, NonNull};
use std::sync::{Arc, OnceLock};

use crate::ffi::{
    self, VABufferID, VABufferType, VAConfigAttrib, VAConfigID, VAContextID, VADisplay,
    VAEntrypoint, VAImage, VAImageFormat, VAImageID, VAMessageCallback, VAProfile, VAStatus,
    VASurfaceAttrib, VASurfaceID,
};

pub(crate) const SUCCESS: VAStatus = ffi::VA_STATUS_SUCCESS.cast_signed();
const UNIMPLEMENTED: VAStatus = ffi::VA_STATUS_ERROR_UNIMPLEMENTED.cast_signed();

/// `$name` in `$library`, called as libva's header says (it isn't compiled if that
/// says otherwise), or else gives `$missing`.
macro_rules! libva {
    (from [$($opened:ident = $file:literal),*]; $($library:ident: $name:ident($($argument:ident: $type:ty),*) -> $returns:ty, or $missing:expr;)*) => {
        /// The functions of the system's libva that it has.
        #[expect(non_snake_case, reason = "libva's names")]
        struct Libva {
            $($name: Option<unsafe extern "C" fn($($type),*) -> $returns>,)*
        }

        impl Libva {
            fn load() -> Self {
                $(let $opened = open_library($file);)*
                Self {
                    $($name: {
                        const NAME: &CStr = match CStr::from_bytes_with_nul(
                            concat!(stringify!($name), "\0").as_bytes(),
                        ) {
                            Ok(name) => name,
                            Err(_) => panic!("a name with a zero in it"),
                        };
                        const _: unsafe extern "C" fn($($type),*) -> $returns = ffi::$name;
                        // SAFETY: null is none. What libva has by this name is a
                        // function of the type that its header says, as checked above,
                        // in every version of `.so.2`.
                        unsafe {
                            std::mem::transmute::<
                                *mut c_void,
                                Option<unsafe extern "C" fn($($type),*) -> $returns>,
                            >(symbol($library, NAME))
                        }
                    },)*
                }
            }
        }

        $(
            #[unsafe(no_mangle)]
            unsafe extern "C" fn $name($($argument: $type),*) -> $returns {
                match Libva::get().$name {
                    // SAFETY: the caller calls it as if it were libva's, which it is.
                    Some(function) => unsafe { function($($argument),*) },
                    None => $missing,
                }
            }
        )*
    };
}

libva! {
    from [va = c"libva.so.2", drm = c"libva-drm.so.2"];
    drm: vaGetDisplayDRM(fd: c_int) -> VADisplay, or ptr::null_mut();
    va: vaSetDriverName(display: VADisplay, name: *mut c_char) -> VAStatus, or UNIMPLEMENTED;
    va: vaSetErrorCallback(display: VADisplay, callback: VAMessageCallback, context: *mut c_void) -> VAMessageCallback, or None;
    va: vaSetInfoCallback(display: VADisplay, callback: VAMessageCallback, context: *mut c_void) -> VAMessageCallback, or None;
    va: vaInitialize(display: VADisplay, major: *mut c_int, minor: *mut c_int) -> VAStatus, or UNIMPLEMENTED;
    va: vaTerminate(display: VADisplay) -> VAStatus, or UNIMPLEMENTED;
    va: vaErrorStr(status: VAStatus) -> *const c_char, or c"".as_ptr();
    va: vaQueryVendorString(display: VADisplay) -> *const c_char, or ptr::null();
    va: vaMaxNumProfiles(display: VADisplay) -> c_int, or 0;
    va: vaMaxNumEntrypoints(display: VADisplay) -> c_int, or 0;
    va: vaMaxNumImageFormats(display: VADisplay) -> c_int, or 0;
    va: vaQueryConfigProfiles(display: VADisplay, profiles: *mut VAProfile::Type, count: *mut c_int) -> VAStatus, or UNIMPLEMENTED;
    va: vaQueryConfigEntrypoints(display: VADisplay, profile: VAProfile::Type, entrypoints: *mut VAEntrypoint::Type, count: *mut c_int) -> VAStatus, or UNIMPLEMENTED;
    va: vaQueryImageFormats(display: VADisplay, formats: *mut VAImageFormat, count: *mut c_int) -> VAStatus, or UNIMPLEMENTED;
    va: vaQuerySurfaceAttributes(display: VADisplay, config: VAConfigID, attributes: *mut VASurfaceAttrib, count: *mut c_uint) -> VAStatus, or UNIMPLEMENTED;
    va: vaCreateConfig(display: VADisplay, profile: VAProfile::Type, entrypoint: VAEntrypoint::Type, attributes: *mut VAConfigAttrib, count: c_int, config: *mut VAConfigID) -> VAStatus, or UNIMPLEMENTED;
    va: vaDestroyConfig(display: VADisplay, config: VAConfigID) -> VAStatus, or UNIMPLEMENTED;
    va: vaCreateContext(display: VADisplay, config: VAConfigID, width: c_int, height: c_int, flag: c_int, targets: *mut VASurfaceID, count: c_int, context: *mut VAContextID) -> VAStatus, or UNIMPLEMENTED;
    va: vaDestroyContext(display: VADisplay, context: VAContextID) -> VAStatus, or UNIMPLEMENTED;
    va: vaCreateSurfaces(display: VADisplay, format: c_uint, width: c_uint, height: c_uint, surfaces: *mut VASurfaceID, count: c_uint, attributes: *mut VASurfaceAttrib, attribute_count: c_uint) -> VAStatus, or UNIMPLEMENTED;
    va: vaDestroySurfaces(display: VADisplay, surfaces: *mut VASurfaceID, count: c_int) -> VAStatus, or UNIMPLEMENTED;
    va: vaSyncSurface(display: VADisplay, surface: VASurfaceID) -> VAStatus, or UNIMPLEMENTED;
    va: vaExportSurfaceHandle(display: VADisplay, surface: VASurfaceID, kind: u32, flags: u32, descriptor: *mut c_void) -> VAStatus, or UNIMPLEMENTED;
    va: vaBeginPicture(display: VADisplay, context: VAContextID, target: VASurfaceID) -> VAStatus, or UNIMPLEMENTED;
    va: vaRenderPicture(display: VADisplay, context: VAContextID, buffers: *mut VABufferID, count: c_int) -> VAStatus, or UNIMPLEMENTED;
    va: vaEndPicture(display: VADisplay, context: VAContextID) -> VAStatus, or UNIMPLEMENTED;
    va: vaCreateBuffer(display: VADisplay, context: VAContextID, kind: VABufferType::Type, size: c_uint, count: c_uint, data: *mut c_void, buffer: *mut VABufferID) -> VAStatus, or UNIMPLEMENTED;
    va: vaDestroyBuffer(display: VADisplay, buffer: VABufferID) -> VAStatus, or UNIMPLEMENTED;
    va: vaMapBuffer(display: VADisplay, buffer: VABufferID, data: *mut *mut c_void) -> VAStatus, or UNIMPLEMENTED;
    va: vaUnmapBuffer(display: VADisplay, buffer: VABufferID) -> VAStatus, or UNIMPLEMENTED;
    va: vaCreateImage(display: VADisplay, format: *mut VAImageFormat, width: c_int, height: c_int, image: *mut VAImage) -> VAStatus, or UNIMPLEMENTED;
    va: vaDestroyImage(display: VADisplay, image: VAImageID) -> VAStatus, or UNIMPLEMENTED;
    va: vaDeriveImage(display: VADisplay, surface: VASurfaceID, image: *mut VAImage) -> VAStatus, or UNIMPLEMENTED;
    va: vaGetImage(display: VADisplay, surface: VASurfaceID, x: c_int, y: c_int, width: c_uint, height: c_uint, image: VAImageID) -> VAStatus, or UNIMPLEMENTED;
    va: vaPutImage(display: VADisplay, surface: VASurfaceID, image: VAImageID, from_x: c_int, from_y: c_int, from_width: c_uint, from_height: c_uint, x: c_int, y: c_int, width: c_uint, height: c_uint) -> VAStatus, or UNIMPLEMENTED;
}

/// What FFmpeg calls in place of `vaMapBuffer` if it was built with a libva of 2.21
/// or later, as a release of ours isn't: to read or write a surface from memory,
/// which nothing here asks it for.
#[unsafe(no_mangle)]
unsafe extern "C" fn vaMapBuffer2(
    _: VADisplay,
    _: VABufferID,
    _: *mut *mut c_void,
    _: u32,
) -> VAStatus {
    UNIMPLEMENTED
}

/// The system's library `name`, which stays there: null if there is none.
fn open_library(name: &CStr) -> *mut c_void {
    // SAFETY: `name` is a string. What the library runs as it is loaded is the
    // system's, as with those that the program is linked with.
    unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) }
}

/// Where `name` is in `library`: null if it isn't, or the library isn't there.
fn symbol(library: *mut c_void, name: &CStr) -> *mut c_void {
    // Null would be any library of the process's, and the functions here.
    if library.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: a library that is open, and a string.
    unsafe { libc::dlsym(library, name.as_ptr()) }
}

impl Libva {
    /// The system's, loaded as it is first asked for.
    fn get() -> &'static Self {
        static LIBVA: OnceLock<Libva> = OnceLock::new();
        LIBVA.get_or_init(Self::load)
    }
}

/// Why the GPU's driver decodes nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CantOpen {
    /// There is no libva, or it doesn't know the GPU's kind of file.
    NoLibrary,
    /// It has no driver for the GPU, or the driver failed: libva's status.
    NoDriver(i32),
    /// It isn't known that several threads may call the driver at once. Its name.
    NotForThreads(String),
}

impl fmt::Display for CantOpen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoLibrary => f.write_str("there is no libva"),
            Self::NoDriver(status) => write!(f, "libva has no driver for the GPU ({status})"),
            Self::NotForThreads(name) => {
                write!(
                    f,
                    "a driver that isn't known to take calls on any thread: {name}"
                )
            }
        }
    }
}

impl std::error::Error for CantOpen {}

/// What a driver may have been built to have the GPU decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    Vp9,
}

/// The driver by which a GPU decodes, for as many decoders as there are (Chromium's
/// `VADisplayStateSingleton`).
#[derive(Debug)]
pub struct VaDisplay {
    display: NonNull<c_void>,
    name: String,
    codecs: Vec<VideoCodec>,
    /// Closed after the driver, which has only its number, is let go of.
    _render_node: OwnedFd,
}

// SAFETY: libva has nothing of a display that is a thread's, and calls the driver on
// the thread that it is called on. `open` gives none whose driver isn't known to take
// calls from several at once.
unsafe impl Send for VaDisplay {}
// SAFETY: as above.
unsafe impl Sync for VaDisplay {}

impl VaDisplay {
    /// The driver of the GPU whose `/dev/dri/renderD*` is `render_node`. It is loaded
    /// from the system's files, and reads some: nothing is opened later. Shared, as
    /// every decoder and each picture that one has left has the display till it is
    /// gone, on whatever thread that is.
    pub fn open(render_node: OwnedFd) -> Result<Arc<Self>, CantOpen> {
        // SAFETY: a file that is open, for as long as the display is there.
        let display = unsafe { vaGetDisplayDRM(render_node.as_raw_fd()) };
        // Let go of from here as it is dropped, whether it has a driver or not.
        let mut this = Self {
            display: NonNull::new(display).ok_or(CantOpen::NoLibrary)?,
            name: String::new(),
            codecs: Vec::new(),
            _render_node: render_node,
        };
        let (mut major, mut minor) = (0, 0);
        // SAFETY: a display of libva's that nothing else has yet; none is told what it
        // has to say, which it would print. The version goes where it is written to.
        let status = unsafe {
            vaSetErrorCallback(display, None, ptr::null_mut());
            vaSetInfoCallback(display, None, ptr::null_mut());
            vaInitialize(display, &mut major, &mut minor)
        };
        if status != SUCCESS {
            return Err(CantOpen::NoDriver(status));
        }
        // SAFETY: a string of the driver's, which is there as long as that, or null.
        let name = unsafe {
            let name = vaQueryVendorString(display);
            (!name.is_null()).then(|| CStr::from_ptr(name).to_string_lossy().into_owned())
        };
        this.name = name.unwrap_or_default();
        if !takes_calls_on_any_thread(&this.name) {
            return Err(CantOpen::NotForThreads(std::mem::take(&mut this.name)));
        }
        this.codecs = [VideoCodec::H264, VideoCodec::Vp9]
            .into_iter()
            .filter(|codec| this.has_decoder_of(*codec))
            .collect();
        Ok(Arc::new(this))
    }

    /// What the driver says that it is, and of which version.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the GPU decodes `codec`, and the driver was built to have it do so:
    /// some systems leave H.264 out, for its patents.
    pub fn decodes(&self, codec: VideoCodec) -> bool {
        self.codecs.contains(&codec)
    }

    pub(crate) fn as_ptr(&self) -> VADisplay {
        self.display.as_ptr()
    }

    fn has_decoder_of(&self, codec: VideoCodec) -> bool {
        // Whatever decodes H.264 in hardware has its High profile.
        let profile = match codec {
            VideoCodec::H264 => VAProfile::VAProfileH264High,
            VideoCodec::Vp9 => VAProfile::VAProfileVP9Profile0,
        };
        // SAFETY: a display that has its driver.
        let most = unsafe { vaMaxNumProfiles(self.as_ptr()) };
        let profiles = list(most, |profiles, count| {
            // SAFETY: there is room for as many as the driver says it has at most.
            unsafe { vaQueryConfigProfiles(self.as_ptr(), profiles, count) }
        });
        if !profiles.contains(&profile) {
            return false;
        }
        // It may only encode it.
        // SAFETY: as above.
        let most = unsafe { vaMaxNumEntrypoints(self.as_ptr()) };
        let entrypoints = list(most, |entrypoints, count| {
            // SAFETY: as above.
            unsafe { vaQueryConfigEntrypoints(self.as_ptr(), profile, entrypoints, count) }
        });
        entrypoints.contains(&VAEntrypoint::VAEntrypointVLD)
    }
}

impl Drop for VaDisplay {
    fn drop(&mut self) {
        // SAFETY: a display of ours that nothing else has any more, not used after
        // this. What has no driver is let go of too.
        unsafe { vaTerminate(self.as_ptr()) };
    }
}

/// Whether several threads may call the driver at once that says it is `name`:
/// Mesa's and Intel's newer one lock what they share. Chromium found the same, and
/// has a lock of its own around the calls to any other (`IsThreadSafeDriver`).
fn takes_calls_on_any_thread(name: &str) -> bool {
    ["Mesa Gallium driver", "Intel iHD driver"]
        .iter()
        .any(|known| name.starts_with(known))
}

/// What `fill` writes, of which there are `most` at the most, and says the number of:
/// none if it fails.
fn list<T: Copy + Default>(
    most: c_int,
    fill: impl FnOnce(*mut T, *mut c_int) -> VAStatus,
) -> Vec<T> {
    let mut all = vec![T::default(); usize::try_from(most).unwrap_or(0)];
    let mut count = 0;
    if fill(all.as_mut_ptr(), &mut count) != SUCCESS {
        return Vec::new();
    }
    all.truncate(usize::try_from(count).unwrap_or(0));
    all
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs::{File, OpenOptions};

    use super::*;

    /// The driver of each GPU here, which there are none of on many machines. None is
    /// asked to decode anything.
    pub(crate) fn displays() -> Vec<Arc<VaDisplay>> {
        let node = |number| {
            let path = format!("/dev/dri/renderD{number}");
            OpenOptions::new().read(true).write(true).open(path).ok()
        };
        (128..136)
            .filter_map(node)
            .filter_map(|node| VaDisplay::open(node.into()).ok())
            .collect()
    }

    /// Whatever libva and its drivers call of libva's is to be its own: what the
    /// program has by the same names is for FFmpeg alone.
    #[test]
    fn only_ffmpeg_calls_the_functions_here() {
        let ours = Libva::get();
        // SAFETY: a string, and any library that the process shows to all.
        let seen = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"vaInitialize".as_ptr()) };
        let here = vaInitialize as unsafe extern "C" fn(_, _, _) -> _;
        assert_ne!(seen.addr(), here as usize);
        if let Some(libvas) = ours.vaInitialize {
            assert_ne!(libvas as usize, here as usize);
        }
    }

    /// A system need not have libva, and an older one has fewer functions.
    #[test]
    fn what_isnt_there_is_none() {
        assert!(open_library(c"libmachopo-has-no-such.so.2").is_null());
        assert!(symbol(ptr::null_mut(), c"malloc").is_null());
        let library = open_library(c"libc.so.6");
        assert!(!symbol(library, c"malloc").is_null());
        assert!(symbol(library, c"vaInitialize").is_null());
    }

    #[test]
    fn a_file_that_is_no_gpu_has_no_driver() {
        let file = File::open("/dev/null").unwrap();
        let why = VaDisplay::open(file.into()).unwrap_err();
        // As libva sees it, if there is one.
        assert!(
            matches!(why, CantOpen::NoLibrary | CantOpen::NoDriver(_)),
            "{why}"
        );
    }

    #[test]
    fn some_drivers_are_known_to_take_calls_on_any_thread() {
        for name in [
            "Mesa Gallium driver 26.3.2 for AMD Radeon 890M Graphics",
            "Intel iHD driver for Intel(R) Gen Graphics - 25.4.0 ()",
        ] {
            assert!(takes_calls_on_any_thread(name), "{name}");
        }
        for name in [
            "Intel i965 driver for Intel(R) Skylake - 2.4.1",
            "VA-API NVDEC driver [direct backend]",
            "Some Mesa Gallium driver",
            "",
        ] {
            assert!(!takes_calls_on_any_thread(name), "{name}");
        }
    }

    /// The driver says how many there are at most, and then how many there are.
    #[test]
    fn a_list_is_as_long_as_the_driver_says() {
        let of_two = |status| {
            move |to: *mut u32, count: *mut c_int| {
                // SAFETY: there is room for the four that are said to be the most.
                unsafe {
                    to.write(5);
                    to.add(1).write(6);
                    count.write(2);
                }
                status
            }
        };
        assert_eq!(list(4, of_two(SUCCESS)), [5, 6]);
        assert_eq!(list(4, of_two(UNIMPLEMENTED)), [0; 0]);
        let says = |number| {
            move |_: *mut u32, count: *mut c_int| {
                // SAFETY: where the number goes.
                unsafe { count.write(number) };
                SUCCESS
            }
        };
        assert_eq!(list(3, says(9)), [0; 3]);
        assert_eq!(list(3, says(-1)), [0; 0]);
        assert_eq!(list(-1, says(0)), [0; 0]);
    }

    /// A driver that there is says who it is, and what it decodes.
    #[test]
    fn a_driver_that_is_opened_has_a_name() {
        for display in displays() {
            assert!(takes_calls_on_any_thread(display.name()));
            let decodes = [VideoCodec::H264, VideoCodec::Vp9].map(|codec| display.decodes(codec));
            println!("{}: H.264, VP9: {decodes:?}", display.name());
        }
    }
}
