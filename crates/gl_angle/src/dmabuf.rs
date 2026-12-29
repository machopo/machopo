//! Drawing to memory that another driver laid out, and saying when that is done
//! (`gl::NativePixmapEGLBinding`, `gl::GLFenceAndroidNativeFenceSync`).

use std::fs::File;
use std::io::{Seek as _, SeekFrom};
use std::os::fd::{AsRawFd as _, BorrowedFd, FromRawFd as _, IntoRawFd as _, OwnedFd};
use std::ptr::{null, null_mut};

use crate::current::Current;
use crate::display::Display;
use crate::error::Error;
use crate::ffi;

/// `DRM_FORMAT_ABGR8888`, which is OpenGL's RGBA with 8 bits each: `AB24`.
const RGBA8: i32 = 0x3432_4241;

/// The bytes of a pixel of it.
const PIXEL: u64 = 4;

/// The names of where each plane is: its memory, where it begins, how far apart its
/// rows are, and the two halves of the modifier.
const PLANES: [[u32; 5]; 4] = [
    [
        ffi::EGL_DMA_BUF_PLANE0_FD_EXT,
        ffi::EGL_DMA_BUF_PLANE0_OFFSET_EXT,
        ffi::EGL_DMA_BUF_PLANE0_PITCH_EXT,
        ffi::EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT,
        ffi::EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT,
    ],
    [
        ffi::EGL_DMA_BUF_PLANE1_FD_EXT,
        ffi::EGL_DMA_BUF_PLANE1_OFFSET_EXT,
        ffi::EGL_DMA_BUF_PLANE1_PITCH_EXT,
        ffi::EGL_DMA_BUF_PLANE1_MODIFIER_LO_EXT,
        ffi::EGL_DMA_BUF_PLANE1_MODIFIER_HI_EXT,
    ],
    [
        ffi::EGL_DMA_BUF_PLANE2_FD_EXT,
        ffi::EGL_DMA_BUF_PLANE2_OFFSET_EXT,
        ffi::EGL_DMA_BUF_PLANE2_PITCH_EXT,
        ffi::EGL_DMA_BUF_PLANE2_MODIFIER_LO_EXT,
        ffi::EGL_DMA_BUF_PLANE2_MODIFIER_HI_EXT,
    ],
    [
        ffi::EGL_DMA_BUF_PLANE3_FD_EXT,
        ffi::EGL_DMA_BUF_PLANE3_OFFSET_EXT,
        ffi::EGL_DMA_BUF_PLANE3_PITCH_EXT,
        ffi::EGL_DMA_BUF_PLANE3_MODIFIER_LO_EXT,
        ffi::EGL_DMA_BUF_PLANE3_MODIFIER_HI_EXT,
    ],
];

/// A picture of 8 bits each of red, green, blue and alpha, in memory of the GPU's.
///
/// All of it is to be as the driver that laid the picture out said: that much of the
/// memory which it needs isn't known here, and the GPU draws where it is told to.
#[derive(Clone, Copy, Debug)]
pub struct Dmabuf<'a> {
    pub memory: BorrowedFd<'a>,
    pub width: u32,
    pub height: u32,
    /// How the pixels are laid out (`DRM_FORMAT_MOD_*`), one of
    /// [`Display::dmabuf_modifiers`].
    pub modifier: u64,
    /// Where the parts of it are: the pixels, then what the GPU keeps of how it
    /// compressed them.
    pub planes: &'a [DmabufPlane],
}

/// In bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmabufPlane {
    pub offset: u32,
    /// From one row to the next.
    pub stride: u32,
}

impl Dmabuf<'_> {
    /// What EGL is told of it.
    fn attributes(&self) -> Result<Vec<ffi::EGLAttrib>, Error> {
        if !is_told_apart(self.modifier) || !self.is_within_its_memory() {
            return Err(Error::Dmabuf);
        }
        let number = |number: u32| i32::try_from(number).map_err(|_| Error::Dmabuf);
        let mut attributes = vec![
            name(ffi::EGL_WIDTH),
            attribute(number(self.width)?),
            name(ffi::EGL_HEIGHT),
            attribute(number(self.height)?),
            name(ffi::EGL_LINUX_DRM_FOURCC_EXT),
            attribute(RGBA8),
        ];
        let [low, high] = halves(self.modifier);
        for (plane, names) in self.planes.iter().zip(PLANES) {
            let values = [
                self.memory.as_raw_fd(),
                number(plane.offset)?,
                number(plane.stride)?,
                low,
                high,
            ];
            for (of, value) in names.into_iter().zip(values) {
                attributes.extend([name(of), attribute(value)]);
            }
        }
        attributes.push(name(ffi::EGL_NONE));
        Ok(attributes)
    }

    /// Whether there is as much memory as is known to be needed: every row of the
    /// pixels, and the beginning of what else there is.
    fn is_within_its_memory(&self) -> bool {
        let Ok(memory) = self.memory.try_clone_to_owned() else {
            return false;
        };
        let Ok(size) = File::from(memory).seek(SeekFrom::End(0)) else {
            return false;
        };
        let Some((pixels, others)) = self.planes.split_first() else {
            return false;
        };
        let (width, height) = (u64::from(self.width), u64::from(self.height));
        let stride = u64::from(pixels.stride);
        let end = stride
            .checked_mul(height)
            .and_then(|length| length.checked_add(pixels.offset.into()));
        width > 0
            && height > 0
            && others.len() < PLANES.len()
            && width.checked_mul(PIXEL).is_some_and(|row| row <= stride)
            && end.is_some_and(|end| end <= size)
            && others.iter().all(|plane| u64::from(plane.offset) < size)
    }
}

/// Whether ANGLE puts the two halves of the modifier together as they were: it takes
/// each for a signed number, and the lower one's sign goes over all of the upper
/// (`GetModifier` in `DmaBufImageSiblingVkLinux.cpp`). Some that AMD's Vega has are
/// such.
fn is_told_apart(modifier: u64) -> bool {
    let [low, _] = halves(modifier);
    low >= 0
}

/// The lower and the upper half.
fn halves(modifier: u64) -> [i32; 2] {
    let [a, b, c, d, e, f, g, h] = modifier.to_le_bytes();
    [[a, b, c, d], [e, f, g, h]].map(i32::from_le_bytes)
}

#[expect(
    clippy::cast_possible_wrap,
    reason = "EGL's own constants, all below 0x10000"
)]
fn name(number: u32) -> ffi::EGLAttrib {
    number as ffi::EGLAttrib
}

/// Never longer than an EGLAttrib, which is as long as an address.
fn attribute(number: i32) -> ffi::EGLAttrib {
    number as ffi::EGLAttrib
}

impl Display {
    /// The ways to lay out a [`Dmabuf`]'s pixels that ANGLE's driver knows: none if it
    /// draws to no such memory. Some may be only for looking at, which
    /// [`create_texture_in`](Current::create_texture_in) or `check_framebuffer_status`
    /// says.
    pub fn dmabuf_modifiers(&self) -> Vec<u64> {
        let mut modifiers = Vec::new();
        // SAFETY: with room for none, ANGLE writes only how many there are.
        let count = unsafe { self.query_modifiers(0, null_mut()) };
        modifiers.resize(usize::try_from(count).unwrap_or(0), 0);
        // SAFETY: there is room for `count`, and ANGLE writes no more.
        let known = unsafe { self.query_modifiers(count, modifiers.as_mut_ptr()) };
        modifiers.truncate(usize::try_from(known).unwrap_or(0));
        modifiers.retain(|modifier| is_told_apart(*modifier));
        modifiers
    }

    /// Writes the first of them to `modifiers`, and says how many there are.
    ///
    /// # Safety
    ///
    /// `modifiers` has room for `room`, or `room` is 0.
    unsafe fn query_modifiers(&self, room: i32, modifiers: *mut u64) -> i32 {
        let mut count = 0;
        // SAFETY: the display is open. ANGLE writes `count`, and at most `room`
        // modifiers, for which there is room; it needn't say which are only for
        // looking at.
        let known = unsafe {
            ffi::eglQueryDmaBufModifiersEXT(
                self.display,
                RGBA8,
                room,
                modifiers.cast(),
                null_mut(),
                &raw mut count,
            )
        };
        if known == ffi::EGL_FALSE { 0 } else { count }
    }
}

impl Current<'_> {
    /// A new texture, whose pixels are in `dmabuf`. They are transparent, whatever was
    /// there: another program's, maybe. It holds on to the memory. The texture that is
    /// bound stays so.
    pub fn create_texture_in(&mut self, dmabuf: &Dmabuf<'_>) -> Result<u32, Error> {
        let attributes = dmabuf.attributes()?;
        self.request_extension(c"GL_EXT_clear_texture");
        // Without it WebGL 1 has no format of so many bits, and what is of one can't be
        // cleared. A page's own textures are still of none.
        self.request_extension(c"GL_EXT_texture_storage");
        // SAFETY: a dmabuf has no buffer, and all of it is in the list, which ends with
        // `EGL_NONE`. The file is open that long, and ANGLE has one of its own from then
        // on.
        let texture = unsafe {
            self.create_texture_of_image(ffi::EGL_LINUX_DMA_BUF_EXT, null_mut(), &attributes)
        }?;
        // SAFETY: the context is current, and the texture was made just now. With no
        // address there are no pixels to read: it is cleared to 0.
        unsafe {
            ffi::glClearTexImageEXT(texture, 0, ffi::GL_RGBA, ffi::GL_UNSIGNED_BYTE, null());
        }
        Ok(texture)
    }

    /// Has the GPU begin with what was asked for, as [`flush`](Self::flush), and gives
    /// what says when it is done: a sync_file. Without one, it is done already: this
    /// waited for it, where the driver gives none (Mesa's on the CPU).
    pub fn flush_with_fence(&mut self) -> Option<OwnedFd> {
        // SAFETY: the context is current, and so its display is the thread's, and open.
        // The sync is made with no attributes, of what was asked of the context so far.
        let (display, sync) = unsafe {
            let display = ffi::eglGetCurrentDisplay();
            let kind = ffi::EGL_SYNC_NATIVE_FENCE_ANDROID;
            (display, ffi::eglCreateSyncKHR(display, kind, null()))
        };
        if sync.is_null() {
            self.finish();
            return None;
        }
        self.flush();
        // SAFETY: the display is open, and the sync was made just now and not used
        // after this. The file, where there is one, is given to the caller.
        let fence = unsafe {
            let file = ffi::eglDupNativeFenceFDANDROID(display, sync);
            ffi::eglDestroySyncKHR(display, sync);
            (file >= 0).then(|| OwnedFd::from_raw_fd(file))
        };
        if fence.is_none() {
            self.finish();
        }
        fence
    }

    /// What is asked for from now on the GPU does only once `fence` says so, a sync_file of
    /// what another driver on it does. It is given back if the driver takes none (Mesa's on
    /// the CPU): it is for the caller to wait for.
    pub fn wait_for(&mut self, fence: OwnedFd) -> Result<(), OwnedFd> {
        let attributes = [
            ffi::EGL_SYNC_NATIVE_FENCE_FD_ANDROID.cast_signed(),
            fence.as_raw_fd(),
            ffi::EGL_NONE.cast_signed(),
        ];
        // SAFETY: the context is current, and so its display is the thread's, and open. The
        // list ends with `EGL_NONE`, and ANGLE reads it only during the call. The file in it
        // is open, and ANGLE's from then on if there is a sync.
        let (display, sync) = unsafe {
            let display = ffi::eglGetCurrentDisplay();
            let kind = ffi::EGL_SYNC_NATIVE_FENCE_ANDROID;
            let sync = ffi::eglCreateSyncKHR(display, kind, attributes.as_ptr());
            (display, sync)
        };
        if sync.is_null() {
            return Err(fence);
        }
        // Not to be closed twice.
        let _angles = fence.into_raw_fd();
        // SAFETY: the display is open, and the sync was made just now and not used after
        // this. What is to wait for it still does. Nothing is only if the context is lost,
        // and then nothing is done either.
        unsafe {
            ffi::eglWaitSyncKHR(display, sync, 0);
            ffi::eglDestroySyncKHR(display, sync);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsFd as _;

    use super::*;

    /// A file of `size` bytes, which is no dmabuf.
    fn file(size: u64) -> File {
        let path = std::env::temp_dir().join(format!(
            "gl_angle-dmabuf-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let file = File::create(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        file.set_len(size).unwrap();
        file
    }

    const PIXELS: DmabufPlane = DmabufPlane {
        offset: 64,
        stride: 32,
    };

    #[test]
    fn what_is_told_of_a_picture() {
        let file = file(4096);
        let [offset, stride] = [320, 16];
        let dmabuf = Dmabuf {
            memory: file.as_fd(),
            width: 8,
            height: 5,
            modifier: 0x0200_0000_1234_5678,
            planes: &[PIXELS, DmabufPlane { offset, stride }],
        };
        let memory = file.as_raw_fd() as isize;
        let (low, high) = (0x1234_5678, 0x0200_0000);
        assert_eq!(
            dmabuf.attributes().unwrap(),
            [
                0x3057,
                8,
                0x3056,
                5,
                0x3271,
                0x3432_4241, // its size, and AB24
                0x3272,
                memory,
                0x3273,
                64,
                0x3274,
                32,
                0x3443,
                low,
                0x3444,
                high, //
                0x3275,
                memory,
                0x3276,
                320,
                0x3277,
                16,
                0x3445,
                low,
                0x3446,
                high, //
                0x3038,
            ]
        );
    }

    #[test]
    fn a_picture_that_is_not_all_there() {
        // Up to the end of the last row, and not a byte more.
        let (whole, short) = (file(64 + 32 * 5), file(64 + 32 * 5 - 1));
        let good = Dmabuf {
            memory: whole.as_fd(),
            width: 8,
            height: 5,
            modifier: 0,
            planes: &[PIXELS],
        };
        let is_refused = |dmabuf: Dmabuf<'_>| dmabuf.attributes() == Err(Error::Dmabuf);
        assert!(!is_refused(good));
        let memory = short.as_fd();
        assert!(is_refused(Dmabuf { memory, ..good }));
        for (width, height) in [(0, 5), (8, 0), (9, 5), (8, 6), (u32::MAX, 5), (8, u32::MAX)] {
            let other = Dmabuf {
                width,
                height,
                ..good
            };
            assert!(is_refused(other), "{width} by {height}");
        }
        let at = |offset, stride| DmabufPlane { offset, stride };
        let of = |planes: &[DmabufPlane]| is_refused(Dmabuf { planes, ..good });
        assert!(of(&[]));
        assert!(of(&[at(65, 32)]));
        assert!(of(&[at(u32::MAX, u32::MAX)]));
        assert!(!of(&[PIXELS, at(223, 1)]));
        assert!(of(&[PIXELS, at(224, 1)]));
        assert!(of(&[PIXELS, at(0, u32::MAX)]), "more than 2 GiB");
        assert!(!of(&[PIXELS; 4]));
        assert!(of(&[PIXELS; 5]));
    }

    #[test]
    fn a_modifier_that_angle_would_take_for_another() {
        assert_eq!(halves(0x0200_0000_1234_5678), [0x1234_5678, 0x0200_0000]);
        assert_eq!(halves(0xff00_0001_7fff_ffff), [i32::MAX, -0x00ff_ffff]);
        assert!(is_told_apart(0));
        assert!(is_told_apart(0xff00_0000_7fff_ffff));
        assert!(!is_told_apart(0x0200_0000_8000_0000));
        let file = file(4096);
        let dmabuf = Dmabuf {
            memory: file.as_fd(),
            width: 8,
            height: 5,
            modifier: 0x0200_0000_8000_0000,
            planes: &[PIXELS],
        };
        assert_eq!(dmabuf.attributes(), Err(Error::Dmabuf));
    }
}
