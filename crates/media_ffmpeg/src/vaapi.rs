//! VP9 that the GPU decodes, through VA-API: the driver decodes each picture into
//! a surface of its own, whose memory it then gives out (Chromium's `VaapiWrapper`,
//! `VaapiVideoDecoder`). H.264 is the system's FFmpeg's to read (`system/vaapi.rs`), and
//! its pictures are the same kind of memory.

use std::os::fd::{AsFd as _, AsRawFd as _, BorrowedFd, FromRawFd as _, OwnedFd};
use std::sync::Arc;

use crate::error::Error;
use crate::ffi::{self, VADRMPRIMESurfaceDescriptor, VAStatus, VASurfaceID};
use crate::frame::RawFrame;
use crate::hardware::{DeviceContext, HardwareDecoder, IsForGpu, ON_THE_GPU, VisibleRect};
use crate::libva::{self, VaDisplay};
use crate::video::{ColorSpace, VideoCodec, VideoLimits, pixel_aspect_of};

pub struct VaapiVideoDecoder {
    decoder: HardwareDecoder,
    display: Arc<VaDisplay>,
}

impl VaapiVideoDecoder {
    /// Its pictures are left in memory of the GPU that `display` is of. `limits` are
    /// of what is decoded, blocks that are cropped among it: the memory of each
    /// picture is as large.
    pub fn new(
        extradata: &[u8],
        display: &Arc<VaDisplay>,
        limits: VideoLimits,
        is_for_gpu: IsForGpu,
    ) -> Result<Self, Error> {
        if !display.decodes(VideoCodec::Vp9) {
            return Err(Error::Unsupported);
        }
        let device = device_context(display)?;
        let decoder = HardwareDecoder::new(VideoCodec::Vp9, extradata, device, limits, is_for_gpu)?;
        Ok(Self {
            decoder,
            display: Arc::clone(display),
        })
    }

    /// Gives the decoder a packet: one picture, as the container has it.
    /// `timestamp` comes back with the picture, in whatever unit it is.
    ///
    /// It fails with [`Error::SizeChanged`] once the pictures are of
    /// another size, before the driver has heard of it, and takes no more after
    /// that. Another decoder that is sent the same packet goes on, if that is
    /// made from no picture before it.
    pub fn send(&mut self, packet: &[u8], timestamp: i64) -> Result<(), Error> {
        self.decoder.send(packet, timestamp)
    }

    /// The next picture in the order they are shown, which the GPU may still be
    /// at: another packet may be sent meanwhile, for it to go on with. `None`
    /// when it takes one to give a picture. After a `send`, until it gives
    /// `None`.
    pub fn receive(&mut self) -> Result<Option<UnfinishedVideoFrame>, Error> {
        let frame = self.decoder.receive()?;
        frame
            .map(|frame| UnfinishedVideoFrame::new(frame, Arc::clone(&self.display)))
            .transpose()
    }

    /// Says there are no more packets: `receive` gives the pictures the
    /// decoder still holds.
    pub fn finish(&mut self) {
        self.decoder.finish();
    }
}

/// What FFmpeg has of `display`, which is there till FFmpeg has nothing more of it:
/// each picture has a part in that, and is let go of by the driver.
fn device_context(display: &Arc<VaDisplay>) -> Result<DeviceContext, Error> {
    let set = |context: &mut ffi::AVHWDeviceContext, fields: *mut ffi::AVVAAPIDeviceContext| {
        // SAFETY: `hwctx` of one for VA-API is of this type, and there.
        unsafe { (*fields).display = display.as_ptr() };
        context.user_opaque = Arc::into_raw(Arc::clone(display)).cast_mut().cast();
        context.free = Some(let_go);
    };
    // SAFETY: as in `set`; it is to have a display with a driver by then, and has.
    unsafe { DeviceContext::new(ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI, set) }
}

/// Called by FFmpeg as it frees `context`, once, after its last use of the display.
unsafe extern "C" fn let_go(context: *mut ffi::AVHWDeviceContext) {
    // SAFETY: `device_context` put it there, with the context's own share in it.
    drop(unsafe { Arc::from_raw((*context).user_opaque.cast::<VaDisplay>()) });
}

/// A picture that the GPU was given to decode, and may still be at. It may be
/// dropped as it is: the driver has the memory of a surface till the GPU is done.
pub struct UnfinishedVideoFrame {
    frame: VaapiVideoFrame,
    surface: VASurfaceID,
    display: Arc<VaDisplay>,
}

impl UnfinishedVideoFrame {
    fn new(frame: RawFrame, display: Arc<VaDisplay>) -> Result<Self, Error> {
        let fields = frame.fields();
        if fields.format != ON_THE_GPU {
            return Err(Error::Unsupported);
        }
        let visible = VisibleRect::of(fields).ok_or(Error::InvalidData)?;
        // A frame of that format has the surface's number for the address of its
        // fourth plane.
        let [_, _, _, surface, ..] = fields.data;
        let surface = VASurfaceID::try_from(surface.addr()).map_err(|_| Error::InvalidData)?;
        Ok(Self {
            frame: VaapiVideoFrame { frame, visible },
            surface,
            display,
        })
    }

    /// Which of its decoder's surfaces it is in: as long as that is there, what says the
    /// same is the same memory of the GPU's, laid out the same. A decoder has a few, and
    /// decodes to one again once the picture in it is dropped.
    pub fn surface(&self) -> u32 {
        self.surface
    }

    /// The picture, once the GPU has decoded it, which this thread waits for, and
    /// the memory that it is in.
    pub fn wait(self) -> Result<(VaapiVideoFrame, Nv12Memory), Error> {
        // SAFETY: a surface of this display's, which the frame holds.
        let memory = unsafe { memory_of(&self.display, self.surface) }?;
        Ok((self.frame, memory))
    }
}

/// What `surface` is in, once the GPU has decoded to it what it was given to, which this
/// thread waits for.
///
/// # Safety
///
/// The surface is one of `display`'s, and there till this returns.
pub(crate) unsafe fn memory_of(
    display: &VaDisplay,
    surface: VASurfaceID,
) -> Result<Nv12Memory, Error> {
    // SAFETY: the caller's.
    check(unsafe { ffi::vaSyncSurface(display.as_ptr(), surface) })?;
    // SAFETY: it is numbers, all of which may be 0.
    let mut memory: VADRMPRIMESurfaceDescriptor = unsafe { std::mem::zeroed() };
    // SAFETY: the caller's; `memory` is what a surface's is described in for this kind, and
    // is written during the call.
    check(unsafe {
        ffi::vaExportSurfaceHandle(
            display.as_ptr(),
            surface,
            ffi::VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2,
            ffi::VA_EXPORT_SURFACE_READ_ONLY | ffi::VA_EXPORT_SURFACE_SEPARATE_LAYERS,
            (&raw mut memory).cast(),
        )
    })?;
    // SAFETY: just exported.
    let memory = unsafe { Nv12Memory::of(&memory) }?;
    // Mesa's before 26.3 forget what the GPU is still at as FFmpeg closes the driver's
    // decoder, which it does where the pictures become of another size: `vaSyncSurface`
    // then says that all is done. The kernel knows better.
    for plane in [&memory.y, &memory.uv] {
        wait_for_writers(plane.fd.as_fd())?;
    }
    Ok(memory)
}

/// Waits till nothing that the GPU was given before this writes to `dmabuf` any more:
/// at once, if nothing does. The kernel ends what a GPU doesn't.
fn wait_for_writers(dmabuf: BorrowedFd<'_>) -> Result<(), Error> {
    let mut poll = libc::pollfd {
        fd: dmabuf.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        // SAFETY: one of them, there for the call.
        if unsafe { libc::poll(&mut poll, 1, -1) } != -1 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(Error::DriverFailed(error.raw_os_error().unwrap_or(0)));
        }
    }
}

/// What the driver said of a picture, if it isn't that all went well.
fn check(status: VAStatus) -> Result<(), Error> {
    const BROKEN: VAStatus = ffi::VA_STATUS_ERROR_DECODING_ERROR.cast_signed();
    match status {
        libva::SUCCESS => Ok(()),
        BROKEN => Err(Error::InvalidData),
        status => Err(Error::DriverFailed(status)),
    }
}

/// A picture that the GPU has decoded. The decoder writes no other into its memory
/// as long as this is there, which may be kept for as long as it takes, on any
/// thread: one more that is kept is one surface more that the decoder makes.
pub struct VaapiVideoFrame {
    frame: RawFrame,
    visible: VisibleRect,
}

impl VaapiVideoFrame {
    pub fn visible_rect(&self) -> VisibleRect {
        self.visible
    }

    /// How wide a pixel is, and how high, if the stream says so.
    pub fn pixel_aspect(&self) -> Option<(u32, u32)> {
        pixel_aspect_of(self.frame.fields())
    }

    /// Its packet's.
    pub fn timestamp(&self) -> i64 {
        self.frame.fields().pts
    }

    /// What the stream says its colors are.
    pub fn color_space(&self) -> ColorSpace {
        ColorSpace::of(self.frame.fields())
    }
}

/// The GPU's memory that a picture is in, 8 bits of 4:2:0: to be read only as long as
/// its [`VaapiVideoFrame`] is there, but there as long as this is.
#[derive(Debug)]
pub struct Nv12Memory {
    /// How many samples of Y there are.
    pub width: u32,
    pub height: u32,
    pub y: Dmabuf,
    /// U and V side by side, half as many each way (rounded up).
    pub uv: Dmabuf,
}

/// The samples of a plane, as Linux has processes and drivers share the memory of a
/// GPU (dma-buf).
#[derive(Debug)]
pub struct Dmabuf {
    pub fd: OwnedFd,
    /// How the driver laid them out (`DRM_FORMAT_MOD_*`).
    pub modifier: u64,
    /// Where they begin, in bytes.
    pub offset: u32,
    /// How many bytes apart the rows are.
    pub stride: u32,
}

/// What `linux/drm_fourcc.h` makes a format's number of.
const fn fourcc(name: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*name)
}

impl Nv12Memory {
    /// What a driver says that it exported, if that is NV12 with each plane laid out
    /// by itself, and nothing more: some of Intel's have one more to each, which says
    /// how the driver compressed it, that no driver of Vulkan reads.
    ///
    /// # Safety
    ///
    /// The descriptors that `exported` names are open, and no one else's to close.
    unsafe fn of(exported: &VADRMPRIMESurfaceDescriptor) -> Result<Self, Error> {
        let count = usize::try_from(exported.num_objects).unwrap_or(usize::MAX);
        // Each is closed from here, whatever comes of it.
        let objects: Vec<(OwnedFd, u64)> = exported
            .objects
            .iter()
            .take(count)
            .filter(|object| object.fd >= 0)
            .map(|object| {
                // SAFETY: the caller's.
                let fd = unsafe { OwnedFd::from_raw_fd(object.fd) };
                (fd, object.drm_format_modifier)
            })
            .collect();
        let plane = |layer: usize, formats: &[u32]| {
            let layer = exported.layers.get(layer)?;
            let ([object, ..], [offset, ..], [stride, ..]) =
                (layer.object_index, layer.offset, layer.pitch);
            let (fd, modifier) = objects.get(usize::try_from(object).ok()?)?;
            let is_one = layer.num_planes == 1 && formats.contains(&layer.drm_format);
            is_one.then_some((fd, *modifier, offset, stride))
        };
        let is_nv12 = exported.fourcc == ffi::VA_FOURCC_NV12
            && exported.num_layers == 2
            && objects.len() == count;
        // Which of the two bytes is said first isn't the same in all drivers.
        let uv = plane(1, &[fourcc(b"GR88"), fourcc(b"RG88")]);
        let planes = plane(0, &[fourcc(b"R8  ")]).zip(uv);
        let (y, uv) = planes.filter(|_| is_nv12).ok_or(Error::Unsupported)?;
        let dmabuf = |(fd, modifier, offset, stride): (&OwnedFd, u64, u32, u32)| {
            let fd = fd.as_fd().try_clone_to_owned();
            fd.map_err(|_| Error::OutOfMemory).map(|fd| Dmabuf {
                fd,
                modifier,
                offset,
                stride,
            })
        };
        Ok(Self {
            width: exported.width,
            height: exported.height,
            y: dmabuf(y)?,
            uv: dmabuf(uv)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::{PipeReader, Read as _, Write as _};
    use std::os::fd::IntoRawFd as _;
    use std::ptr;

    use super::*;
    use crate::frame::made;
    use crate::libva::tests::displays;
    use ffi::AVPixelFormat::AV_PIX_FMT_NV12;

    const LIMITS: VideoLimits = VideoLimits {
        max_side: 8192,
        max_pixels: 8192 * 4352,
    };

    /// The display is let go of with the last that has a part in it, whether FFmpeg
    /// could do something with it or not.
    #[test]
    fn a_display_is_let_go_of() {
        for display in displays() {
            let made = VaapiVideoDecoder::new(&[], &display, LIMITS, |_, _| true);
            assert_eq!(made.is_ok(), display.decodes(VideoCodec::Vp9));
            // The decoder has two, its own and FFmpeg's.
            let has = 2 * usize::from(made.is_ok());
            assert_eq!(Arc::strong_count(&display), 1 + has);
            assert_eq!(made.err(), (has == 0).then_some(Error::Unsupported));
            assert_eq!(Arc::strong_count(&display), 1);
            let context = device_context(&display).unwrap();
            assert_eq!(Arc::strong_count(&display), 2);
            drop(context);
            assert_eq!(Arc::strong_count(&display), 1);
        }
    }

    /// What a driver says of NV12: two layers of one plane each, both in one piece of
    /// memory, of which `edit` changes something. And what is left of that piece: its
    /// other end reads nothing more once the last descriptor of it is closed.
    fn exported(
        edit: impl FnOnce(&mut VADRMPRIMESurfaceDescriptor),
    ) -> (Result<Nv12Memory, Error>, PipeReader) {
        let (end, memory) = std::io::pipe().unwrap();
        // SAFETY: it is numbers, all of which may be 0.
        let mut said: VADRMPRIMESurfaceDescriptor = unsafe { std::mem::zeroed() };
        said.fourcc = ffi::VA_FOURCC_NV12;
        (said.width, said.height) = (1920, 1088);
        said.num_objects = 1;
        said.objects[0].fd = OwnedFd::from(memory).into_raw_fd();
        said.objects[0].drm_format_modifier = 77;
        for other in &mut said.objects[1..] {
            other.fd = -1;
        }
        said.num_layers = 2;
        for (layer, format) in said.layers.iter_mut().zip([b"R8  ", b"GR88"]) {
            layer.drm_format = fourcc(format);
            layer.num_planes = 1;
        }
        said.layers[0].pitch[0] = 2048;
        said.layers[1].pitch[0] = 2304;
        said.layers[1].offset[0] = 2048 * 1088;
        edit(&mut said);
        // SAFETY: the one that is open is the pipe's, which nothing else has.
        (unsafe { Nv12Memory::of(&said) }, end)
    }

    /// Reads to the end, which it has once no descriptor is left open: it would wait for
    /// good for one that is.
    #[track_caller]
    fn assert_all_closed(mut end: PipeReader) {
        assert_eq!(end.read(&mut [0; 1]).unwrap(), 0);
    }

    /// Each plane has its own descriptor of the memory, and none is left open.
    #[test]
    fn a_picture_is_where_the_driver_says() {
        for uv in [b"GR88", b"RG88"] {
            let (memory, end) = exported(|said| {
                said.layers[1].drm_format = fourcc(uv);
                // What a driver doesn't fill in is as it was: it names one of ours.
                said.objects[1].fd = 0;
            });
            let memory = memory.unwrap();
            assert_eq!((memory.width, memory.height), (1920, 1088));
            let of = |plane: &Dmabuf| (plane.modifier, plane.offset, plane.stride);
            assert_eq!(of(&memory.y), (77, 0, 2048));
            assert_eq!(of(&memory.uv), (77, 2048 * 1088, 2304));
            drop(memory);
            assert_all_closed(end);
        }
    }

    /// The planes may be in a piece of memory each.
    #[test]
    fn a_plane_is_in_the_piece_that_the_driver_says() {
        let (second_end, second) = std::io::pipe().unwrap();
        let (memory, end) = exported(|said| {
            said.num_objects = 2;
            said.objects[1].fd = OwnedFd::from(second).into_raw_fd();
            said.objects[1].drm_format_modifier = 88;
            said.layers[1].object_index[0] = 1;
        });
        let Nv12Memory { y, uv, .. } = memory.unwrap();
        assert_eq!((y.modifier, uv.modifier), (77, 88));
        drop(y);
        assert_all_closed(end);
        drop(uv);
        assert_all_closed(second_end);
    }

    /// What isn't that is refused, and its memory let go of.
    #[test]
    fn what_isnt_two_planes_of_nv12_is_refused() {
        type Edit = fn(&mut VADRMPRIMESurfaceDescriptor);
        let edits: [(&str, Edit); 10] = [
            ("P010", |said| said.fourcc = fourcc(b"P010")),
            ("one layer", |said| said.num_layers = 1),
            ("three", |said| said.num_layers = 3),
            ("Y of more bits", |said| {
                said.layers[0].drm_format = fourcc(b"R16 ");
            }),
            ("U alone", |said| {
                said.layers[1].drm_format = fourcc(b"R8  ");
            }),
            ("Y compressed", |said| said.layers[0].num_planes = 2),
            ("U and V compressed", |said| said.layers[1].num_planes = 2),
            ("no such piece", |said| said.layers[1].object_index[0] = 1),
            ("more pieces than fit", |said| said.num_objects = 9),
            ("a piece that isn't open", |said| said.num_objects = 2),
        ];
        for (what, edit) in edits {
            let (memory, end) = exported(edit);
            assert_eq!(memory.err(), Some(Error::Unsupported), "{what}");
            assert_all_closed(end);
        }
    }

    /// Only a picture that the GPU decodes has a surface, whose number isn't an address.
    #[test]
    fn a_picture_has_a_surface() {
        for display in displays() {
            let unfinished = |set: fn(&mut ffi::AVFrame)| {
                let frame = made(1, |frame, _| {
                    frame.format = ON_THE_GPU;
                    (frame.width, frame.height) = (1920, 1080);
                    frame.data[3] = ptr::without_provenance_mut(7);
                    set(frame);
                });
                UnfinishedVideoFrame::new(frame, Arc::clone(&display))
            };
            assert_eq!(unfinished(|_| {}).unwrap().surface(), 7);
            for (set, why) in [
                (
                    (|frame| frame.format = AV_PIX_FMT_NV12) as fn(&mut ffi::AVFrame),
                    Error::Unsupported,
                ),
                (|frame| frame.crop_left = 1920, Error::InvalidData),
                (
                    |frame| frame.data[3] = ptr::without_provenance_mut(1 << 32),
                    Error::InvalidData,
                ),
            ] {
                assert_eq!(unfinished(set).err(), Some(why));
            }
            assert_eq!(Arc::strong_count(&display), 1);
        }
    }

    /// As the end of a pipe is ready to read, a dmabuf is once what writes to it is done.
    #[test]
    fn writers_are_waited_for() {
        let (ready, mut writer) = std::io::pipe().unwrap();
        std::thread::scope(|scope| {
            let waited = scope.spawn(|| wait_for_writers(ready.as_fd()));
            std::thread::sleep(std::time::Duration::from_millis(20));
            assert!(!waited.is_finished(), "it isn't done yet");
            writer.write_all(&[1]).unwrap();
            assert_eq!(waited.join().unwrap(), Ok(()));
        });
    }

    #[test]
    fn what_the_driver_says_of_a_picture() {
        assert_eq!(check(libva::SUCCESS), Ok(()));
        let broken = ffi::VA_STATUS_ERROR_DECODING_ERROR.cast_signed();
        assert_eq!(check(broken), Err(Error::InvalidData));
        assert_eq!(check(1), Err(Error::DriverFailed(1)));
        assert_eq!(check(-1), Err(Error::DriverFailed(-1)));
    }
}
