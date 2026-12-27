//! H.264 that the system's FFmpeg has the GPU decode, through VA-API: it reads the stream,
//! and the driver decodes each picture into a surface of its own (Chromium's
//! `H264Decoder` reads it, and its `H264VaapiVideoDecoderDelegate` asks the driver).

use std::ffi::{c_int, c_void};
use std::ptr::NonNull;
use std::sync::Arc;

use super::decoder::{Context, Frame};
use super::library::{self, ContextStart, Functions, Library, library};
use crate::error::Error;
use crate::ffi::{self, VADisplay, VASurfaceID};
use crate::hardware::ON_THE_GPU;
use crate::libva::{VaDisplay, VideoCodec};
use crate::vaapi::{Nv12Memory, memory_of};
use crate::video::positive;

/// Decodes pictures of one size, each into one of a few surfaces, which stay the same for
/// as long as this is there.
pub struct VaapiH264Decoder {
    context: Context,
    /// After the context, which has the display till it is gone.
    display: Arc<VaDisplay>,
}

impl VaapiH264Decoder {
    /// Whether the system's FFmpeg and `display`'s driver both have one. OpenH264, which
    /// is all that some systems have, asks no driver.
    pub fn is_there(display: &VaDisplay) -> bool {
        display.decodes(VideoCodec::H264) && library().is_some_and(Library::has_own_h264)
    }

    /// Its pictures are left in memory of the GPU that `display` is of. At the most
    /// `max_pixels` are decoded of one, and `held` are kept by whoever has them: some
    /// versions have no memory for more.
    pub fn new(display: &Arc<VaDisplay>, max_pixels: u32, held: usize) -> Result<Self, Error> {
        if !Self::is_there(display) {
            return Err(Error::Unsupported);
        }
        let library = library().ok_or(Error::Unsupported)?;
        // SAFETY: a display that has its driver. What has the device is the context here, and
        // the frames that it gives, each of which goes before its own share in the display.
        let device = unsafe { Device::new(library, display.as_ptr()) }?;
        let context = Context::new(library.functions, library::OWN_H264, &[], |options| {
            // It has one thread if it isn't told: the GPU has no use for more.
            options.set(c"max_pixels", max_pixels.into())?;
            options.set(c"extra_hw_frames", held.try_into().unwrap_or(i64::MAX))?;
            // What is broken isn't for the driver to see, and what the driver can't do is
            // to be heard of.
            options.set_flag(c"err_detect", c"+explode")?;
            options.decode_on(device, get_format, &library.places);
            Ok(())
        })?;
        Ok(Self {
            context,
            display: Arc::clone(display),
        })
    }

    /// Gives the decoder a packet: one picture, each of its units after a start code
    /// (Annex B), and before the first the sets that it is decoded by. `number` comes back
    /// with the picture.
    ///
    /// Pictures of another size take another decoder: it is an error here, before the
    /// driver has heard of it.
    pub fn send(&mut self, packet: &[u8], number: i64) -> Result<(), Error> {
        self.context.send(packet, number)
    }

    /// The next picture in the order they are shown, which the GPU may still be at:
    /// another packet may be sent meanwhile, for it to go on with. `None` when it takes one
    /// to give a picture. After a `send`, until it gives `None`.
    pub fn receive(&mut self) -> Result<Option<VaapiH264Frame>, Error> {
        let frame = self.context.receive()?;
        frame
            .map(|frame| VaapiH264Frame::new(frame, Arc::clone(&self.display)))
            .transpose()
    }

    /// Says there are no more packets: `receive` gives the pictures the decoder still
    /// holds.
    pub fn finish(&mut self) {
        self.context.finish();
    }
}

/// An `AVHWDeviceContext` of the system's FFmpeg's: what that has of a device.
pub(super) struct Device {
    functions: &'static Functions,
    context: NonNull<ffi::AVBufferRef>,
}

impl Device {
    /// # Safety
    ///
    /// `display` has a driver, and is there as long as anything that has this device: a
    /// decoder that is given it, and that one's frames.
    unsafe fn new(library: &Library, display: VADisplay) -> Result<Self, Error> {
        let functions = library.functions;
        // SAFETY: it takes a number; null is checked.
        let context = unsafe {
            (functions.av_hwdevice_ctx_alloc)(ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI)
        };
        let this = Self {
            functions,
            context: NonNull::new(context).ok_or(Error::OutOfMemory)?,
        };
        // SAFETY: just allocated: a reference to a buffer that holds an `AVHWDeviceContext`,
        // which nothing else has yet. Its `hwctx` is where `places` says, and is what
        // FFmpeg has for VA-API, which starts with the display.
        let made = unsafe {
            let fields = this.context.as_ref().data;
            let hwctx = fields.byte_add(library.places.hwctx).cast::<*mut c_void>();
            hwctx.read().cast::<VADisplay>().write(display);
            (functions.av_hwdevice_ctx_init)(this.context.as_ptr())
        };
        if made < 0 {
            return Err(Error::of(made));
        }
        Ok(this)
    }

    /// The reference, for whoever takes it to let go of.
    pub(super) fn into_raw(self) -> *mut ffi::AVBufferRef {
        std::mem::ManuallyDrop::new(self).context.as_ptr()
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let mut context = self.context.as_ptr();
        // SAFETY: a reference of ours, not used after this.
        unsafe { (self.functions.av_buffer_unref)(&mut context) };
    }
}

/// Has the driver decode, or no one: FFmpeg would do it by itself if it were let.
///
/// It asks again when the pictures become of another size, or if the driver didn't take
/// what it was asked for. The driver is asked once: so all pictures of a decoder's are in
/// the same surfaces, and the answer is no after that.
unsafe extern "C" fn get_format(context: *mut ffi::AVCodecContext, offered: *const c_int) -> c_int {
    // SAFETY: FFmpeg calls it on the thread that has it decode, with the decoder's context,
    // which it leaves alone meanwhile. Every version's starts with these fields.
    let was_asked = unsafe {
        let start = &mut *context.cast::<ContextStart>();
        let asked = NonNull::dangling().as_ptr();
        !std::mem::replace(&mut start.opaque, asked).is_null()
    };
    let mut offered = offered;
    loop {
        // SAFETY: a list that ends with none, not read past it.
        match unsafe { offered.read() } {
            ON_THE_GPU if !was_asked => return ON_THE_GPU,
            ffi::AVPixelFormat::AV_PIX_FMT_NONE => return ffi::AVPixelFormat::AV_PIX_FMT_NONE,
            // SAFETY: it wasn't the last.
            _ => offered = unsafe { offered.add(1) },
        }
    }
}

/// A picture that the GPU was given to decode, and may still be at. The decoder writes no
/// other into its memory as long as this is there, which may be on any thread, and longer
/// than the decoder. It may be dropped at any time: the driver has the memory of a surface
/// till the GPU is done.
pub struct VaapiH264Frame {
    frame: Frame,
    surface: VASurfaceID,
    /// After the frame, which has the display till it is gone.
    display: Arc<VaDisplay>,
}

impl VaapiH264Frame {
    fn new(frame: Frame, display: Arc<VaDisplay>) -> Result<Self, Error> {
        let fields = frame.fields();
        if fields.format != ON_THE_GPU {
            return Err(Error::Unsupported);
        }
        if positive(fields.width).is_none() || positive(fields.height).is_none() {
            return Err(Error::InvalidData);
        }
        // A frame of that format has the surface's number for the address of its fourth
        // plane.
        let [_, _, _, surface, ..] = fields.data;
        let surface = VASurfaceID::try_from(surface.addr()).map_err(|_| Error::InvalidData)?;
        Ok(Self {
            frame,
            surface,
            display,
        })
    }

    /// In pixels, without what the stream says to crop on the right and at the bottom.
    pub fn width(&self) -> u32 {
        positive(self.frame.fields().width).unwrap_or_default()
    }

    pub fn height(&self) -> u32 {
        positive(self.frame.fields().height).unwrap_or_default()
    }

    /// Its packet's.
    pub fn number(&self) -> i64 {
        self.frame.fields().pts
    }

    /// Which of its decoder's surfaces it is in: as long as that is there, what says the
    /// same is the same memory of the GPU's, laid out the same.
    pub fn surface(&self) -> u32 {
        self.surface
    }

    /// The memory that it is in, once the GPU has decoded it, which this thread waits for.
    /// To be read only as long as this is there.
    pub fn wait(&self) -> Result<Nv12Memory, Error> {
        // SAFETY: a surface of this display's, which the frame holds.
        unsafe { memory_of(&self.display, self.surface) }
    }
}

#[cfg(test)]
mod tests {
    use std::ptr;

    use super::*;
    use crate::libva::tests::displays;
    use crate::system::h264::tests::{first_frame, first_packet};
    use crate::system::library::FrameStart;
    use ffi::AVPixelFormat::{AV_PIX_FMT_NONE, AV_PIX_FMT_VDPAU, AV_PIX_FMT_YUV420P};

    fn decoder(display: &Arc<VaDisplay>) -> Result<VaapiH264Decoder, Error> {
        VaapiH264Decoder::new(display, 1 << 22, 8)
    }

    /// The display is let go of with the last that has it, whether anything could be done
    /// with it or not.
    #[test]
    fn a_display_is_let_go_of() {
        for display in displays() {
            let made = decoder(&display);
            assert_eq!(made.is_ok(), VaapiH264Decoder::is_there(&display));
            let has_it = usize::from(made.is_ok());
            assert_eq!(Arc::strong_count(&display), 1 + has_it);
            assert_eq!(made.err(), (has_it == 0).then_some(Error::Unsupported));
            assert_eq!(Arc::strong_count(&display), 1);
        }
    }

    /// What isn't the driver's to decode is no one's: here it hears of nothing.
    #[test]
    fn a_broken_packet_is_an_error() {
        for display in displays() {
            let Ok(mut decoder) = decoder(&display) else {
                continue;
            };
            assert_eq!(decoder.send(&[], 0), Err(Error::InvalidData));
            // A picture that no sets were given for.
            let slice = [0, 0, 0, 1, 0x65, 0x88, 0x84, 0];
            assert_eq!(decoder.send(&slice, 0), Err(Error::InvalidData));
            decoder.finish();
            assert!(decoder.receive().unwrap().is_none());
        }
    }

    /// What is broken is an error even if a picture could be made of the rest.
    #[test]
    fn a_picture_after_something_broken_is_an_error() {
        // A message that says it is longer than it is.
        let mut packet = vec![0, 0, 0, 1, 6, 5, 64, 1, 2, 0x80];
        packet.extend(first_packet());
        for display in displays() {
            let Ok(mut decoder) = decoder(&display) else {
                continue;
            };
            assert_eq!(decoder.send(&packet, 0), Err(Error::InvalidData));
            assert!(decoder.receive().unwrap().is_none());
        }
    }

    /// Pictures of more pixels than the limit are refused before the driver hears of them.
    #[test]
    fn what_is_too_large_is_refused() {
        let (packet, pixels) = (first_packet(), 96 * 64);
        for display in displays() {
            let Ok(mut decoder) = VaapiH264Decoder::new(&display, pixels - 1, 8) else {
                continue;
            };
            assert_eq!(decoder.send(&packet, 0), Err(Error::InvalidData));
            assert!(decoder.receive().unwrap().is_none());
        }
    }

    /// The driver is asked once, and FFmpeg never does it by itself.
    #[test]
    fn only_the_gpu_decodes_and_what_is_as_the_first() {
        let functions = library().expect("the system's FFmpeg").functions;
        let picked = |lists: &[&[c_int]]| {
            // SAFETY: a context of our own, never opened, and freed once; each list ends
            // with none.
            unsafe {
                let mut context = (functions.avcodec_alloc_context3)(ptr::null());
                let pick = |list: &&[c_int]| {
                    let list = [list, &[AV_PIX_FMT_NONE][..]].concat();
                    get_format(context, list.as_ptr())
                };
                let picked: Vec<_> = lists.iter().map(pick).collect();
                (functions.avcodec_free_context)(&mut context);
                picked
            }
        };
        let all = &[AV_PIX_FMT_VDPAU, ON_THE_GPU, AV_PIX_FMT_YUV420P][..];
        let by_the_cpu = &[AV_PIX_FMT_VDPAU, AV_PIX_FMT_YUV420P][..];
        assert_eq!(picked(&[all, all]), [ON_THE_GPU, AV_PIX_FMT_NONE]);
        assert_eq!(picked(&[by_the_cpu, all]), [AV_PIX_FMT_NONE; 2]);
        assert_eq!(picked(&[&[]]), [AV_PIX_FMT_NONE]);
    }

    /// Only a picture that the GPU decodes has a surface, whose number isn't an address.
    #[test]
    fn a_picture_has_a_surface() {
        for display in displays() {
            let frame = |set: fn(&mut FrameStart)| {
                let mut frame = first_frame();
                let fields = frame.fields_mut();
                fields.format = ON_THE_GPU;
                fields.data[3] = ptr::without_provenance_mut(7);
                set(fields);
                VaapiH264Frame::new(frame, Arc::clone(&display))
            };
            let picture = frame(|_| {}).unwrap();
            assert_eq!((picture.width(), picture.height()), (92, 58));
            assert_eq!((picture.surface(), picture.number()), (7, 3));
            assert_eq!(Arc::strong_count(&display), 2);
            drop(picture);
            for (set, why) in [
                (
                    (|frame| frame.format = AV_PIX_FMT_YUV420P) as fn(&mut FrameStart),
                    Error::Unsupported,
                ),
                (|frame| frame.width = 0, Error::InvalidData),
                (|frame| frame.height = -58, Error::InvalidData),
                (
                    |frame| frame.data[3] = ptr::without_provenance_mut(1 << 32),
                    Error::InvalidData,
                ),
            ] {
                assert_eq!(frame(set).err(), Some(why));
            }
            assert_eq!(Arc::strong_count(&display), 1);
        }
    }
}
