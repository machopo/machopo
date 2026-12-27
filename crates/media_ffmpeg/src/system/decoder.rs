//! A decoder of the system's FFmpeg, and the frames that it gives.

use std::ffi::{CStr, c_int};
use std::ptr::{self, NonNull};

use super::library::{FrameStart, Functions, PacketStart, ParametersStart, Places};
use super::vaapi::Device;
use crate::error::Error;
use crate::ffi;
use crate::frame::{Rows, rows_in};

/// An `AVCodecContext` of the system's. Little is known of what is where in one.
pub(crate) struct Context {
    functions: &'static Functions,
    context: NonNull<ffi::AVCodecContext>,
}

// SAFETY: a context may be used from any thread, by one at a time, which `&mut self`
// sees to; what it does on threads of its own FFmpeg keeps in step.
unsafe impl Send for Context {}

impl Context {
    /// The decoder that is called `name`, of what `extradata` says, which
    /// `set_up` may set the options of before it is opened.
    pub fn new(
        functions: &'static Functions,
        name: &CStr,
        extradata: &[u8],
        set_up: impl FnOnce(&mut Options<'_>) -> Result<(), Error>,
    ) -> Result<Self, Error> {
        // SAFETY: a string; what it gives is a constant, or null.
        let codec = unsafe { (functions.avcodec_find_decoder_by_name)(name.as_ptr()) };
        if codec.is_null() {
            return Err(Error::Unsupported);
        }
        // SAFETY: `codec` is a decoder; null is checked.
        let context = unsafe { (functions.avcodec_alloc_context3)(codec) };
        // From here `drop` frees it, opened or not.
        let mut this = Self {
            functions,
            context: NonNull::new(context).ok_or(Error::OutOfMemory)?,
        };
        this.set_extradata(extradata)?;
        let mut options = Options(&mut this);
        // Every sample: whoever reads the container knows how many a sound starts with
        // that are to be left out. FFmpeg would leave some out by who says it made it.
        options.set_flag(c"flags2", c"+skip_manual")?;
        // A picture is cropped where the stream says, not at the nearest place whose
        // address is aligned.
        options.set_flag(c"flags", c"+unaligned")?;
        set_up(&mut options)?;
        // SAFETY: allocated for this codec, not opened yet, with no further options.
        let opened =
            unsafe { (functions.avcodec_open2)(this.context.as_ptr(), codec, ptr::null_mut()) };
        if opened < 0 {
            return Err(Error::of(opened));
        }
        Ok(this)
    }

    /// Says what a container has for the decoder. Nothing else is said of the stream, and
    /// so nothing of the context but this changes.
    fn set_extradata(&mut self, extradata: &[u8]) -> Result<(), Error> {
        if extradata.is_empty() {
            return Ok(());
        }
        let len = c_int::try_from(extradata.len()).map_err(|_| Error::InvalidData)?;
        let padded = extradata
            .len()
            .checked_add(ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize)
            .ok_or(Error::InvalidData)?;
        let functions = self.functions;
        // SAFETY: both nulls are checked; `padded` bytes hold the `len` copied, with zeros
        // after them. The parameters free them with themselves, and the context, which
        // isn't open yet, has a copy of its own.
        unsafe {
            let mut parameters = (functions.avcodec_parameters_alloc)();
            if parameters.is_null() {
                return Err(Error::OutOfMemory);
            }
            let copy = (functions.av_mallocz)(padded).cast::<u8>();
            let set = if copy.is_null() {
                Err(Error::OutOfMemory)
            } else {
                ptr::copy_nonoverlapping(extradata.as_ptr(), copy, extradata.len());
                let fields: &mut ParametersStart = &mut *parameters;
                fields.extradata = copy;
                fields.extradata_size = len;
                let context = self.context.as_ptr();
                match (functions.avcodec_parameters_to_context)(context, parameters) {
                    failed if failed < 0 => Err(Error::of(failed)),
                    _ => Ok(()),
                }
            };
            (functions.avcodec_parameters_free)(&mut parameters);
            set
        }
    }

    /// Gives the decoder a packet.
    pub fn send(&mut self, data: &[u8], timestamp: i64) -> Result<(), Error> {
        // To FFmpeg, one with no data is the end of the stream.
        if data.is_empty() {
            return Err(Error::InvalidData);
        }
        let packet = Packet::of(self.functions, data, timestamp)?;
        // SAFETY: an open decoder, and a packet with its data padded. FFmpeg takes its own
        // reference to the data.
        let sent = unsafe {
            (self.functions.avcodec_send_packet)(self.context.as_ptr(), packet.packet.as_ptr())
        };
        if sent < 0 {
            Err(Error::of(sent))
        } else {
            Ok(())
        }
    }

    /// Tells the decoder there are no more packets: it gives what it holds.
    pub fn finish(&mut self) {
        // SAFETY: an open decoder; null is the end of the stream. All it can say is that
        // it was told before.
        unsafe { (self.functions.avcodec_send_packet)(self.context.as_ptr(), ptr::null()) };
    }

    /// The next frame, `None` when it takes another packet to give one.
    pub fn receive(&mut self) -> Result<Option<Frame>, Error> {
        let frame = Frame::new(self.functions)?;
        // SAFETY: an open decoder, and a frame that is ours and empty.
        let received = unsafe {
            (self.functions.avcodec_receive_frame)(self.context.as_ptr(), frame.frame.as_ptr())
        };
        match received {
            ffi::GREMPREG_ERROR_AGAIN | ffi::GREMPREG_ERROR_END => Ok(None),
            failed if failed < 0 => Err(Error::of(failed)),
            _ => Ok(Some(frame)),
        }
    }

    /// Forgets the packets sent, and a `finish`.
    pub fn flush(&mut self) {
        // SAFETY: an open decoder. Frames given out keep their data.
        unsafe { (self.functions.avcodec_flush_buffers)(self.context.as_ptr()) };
    }

    /// How many samples a second the last sound had that it gave.
    pub fn sample_rate(&self) -> Option<c_int> {
        let mut rate = 0;
        // SAFETY: an open decoder, which starts with what says its options; the number is
        // written during the call. The context is written during calls only, on this thread.
        let got = unsafe {
            (self.functions.av_opt_get_int)(
                self.context.as_ptr().cast(),
                c"ar".as_ptr(),
                0,
                &raw mut rate,
            )
        };
        (got >= 0).then(|| c_int::try_from(rate).ok())?
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        let mut context = self.context.as_ptr();
        // SAFETY: allocated by `new`, and not used after this. It ends the decoder's
        // threads, and frees the extradata.
        unsafe { (self.functions.avcodec_free_context)(&mut context) };
    }
}

/// What is said of a decoder that isn't open yet.
pub(crate) struct Options<'a>(&'a mut Context);

impl Options<'_> {
    pub fn set(&mut self, name: &CStr, value: i64) -> Result<(), Error> {
        // SAFETY: a context, which starts with what says its options, and a string.
        let set = unsafe {
            (self.0.functions.av_opt_set_int)(
                self.0.context.as_ptr().cast(),
                name.as_ptr(),
                value,
                0,
            )
        };
        if set < 0 { Err(Error::of(set)) } else { Ok(()) }
    }

    /// Adds to the flags `name` what `flag` says, a `+` before it.
    pub fn set_flag(&mut self, name: &CStr, flag: &CStr) -> Result<(), Error> {
        // SAFETY: as for `set`; both are strings.
        let set = unsafe {
            (self.0.functions.av_opt_set)(
                self.0.context.as_ptr().cast(),
                name.as_ptr(),
                flag.as_ptr(),
                0,
            )
        };
        if set < 0 { Err(Error::of(set)) } else { Ok(()) }
    }
}

/// What FFmpeg asks which of the formats that it gives the pictures are to be in: a list
/// that ends with none.
type GetFormat = unsafe extern "C" fn(*mut ffi::AVCodecContext, *const c_int) -> c_int;

impl Options<'_> {
    /// Has the pictures decoded by `device`, if `get_format` says so.
    pub(super) fn decode_on(&mut self, device: Device, get_format: GetFormat, places: &Places) {
        let context = self.0.context.as_ptr();
        // SAFETY: a context that isn't open, which has these fields where `places` says: a
        // reference, null till now, which it lets go of, and a function of this type.
        unsafe {
            let field = context.byte_add(places.hw_device_ctx);
            field
                .cast::<*mut ffi::AVBufferRef>()
                .write(device.into_raw());
            let field = context.byte_add(places.get_format);
            field.cast::<GetFormat>().write(get_format);
        }
    }
}

/// An `AVPacket` of our own.
struct Packet {
    functions: &'static Functions,
    packet: NonNull<PacketStart>,
}

impl Packet {
    /// One with a copy of `data`: FFmpeg reads some bytes past a packet's end, and keeps
    /// it for its threads.
    fn of(functions: &'static Functions, data: &[u8], timestamp: i64) -> Result<Self, Error> {
        let len = c_int::try_from(data.len()).map_err(|_| Error::InvalidData)?;
        // SAFETY: it takes nothing; null is checked.
        let packet = unsafe { (functions.av_packet_alloc)() };
        let mut this = Self {
            functions,
            packet: NonNull::new(packet).ok_or(Error::OutOfMemory)?,
        };
        // SAFETY: the packet is ours and empty; `av_new_packet` allocates `len` bytes, and
        // zeros after them, or fails.
        unsafe {
            let made = (functions.av_new_packet)(this.packet.as_ptr(), len);
            if made < 0 {
                return Err(Error::of(made));
            }
            let fields = this.packet.as_mut();
            ptr::copy_nonoverlapping(data.as_ptr(), fields.data, data.len());
            fields.pts = timestamp;
        }
        Ok(this)
    }
}

impl Drop for Packet {
    fn drop(&mut self) {
        let mut packet = self.packet.as_ptr();
        // SAFETY: allocated by `of`, and not used after this.
        unsafe { (self.functions.av_packet_free)(&mut packet) };
    }
}

/// An `AVFrame` of our own. It holds a reference to each buffer its data is in, so the
/// data stays when the decoder is gone.
pub(crate) struct Frame {
    functions: &'static Functions,
    frame: NonNull<FrameStart>,
}

// SAFETY: a frame belongs to no thread. What it shares with the decoder is its buffers,
// whose references FFmpeg counts atomically and whose bytes neither side writes once the
// frame is out.
unsafe impl Send for Frame {}
// SAFETY: `&Frame` only reads, and nothing writes (above).
unsafe impl Sync for Frame {}

impl Frame {
    /// One with no data yet.
    fn new(functions: &'static Functions) -> Result<Self, Error> {
        // SAFETY: it takes nothing; null is checked.
        let frame = unsafe { (functions.av_frame_alloc)() };
        let frame = NonNull::new(frame).ok_or(Error::OutOfMemory)?;
        Ok(Self { functions, frame })
    }

    pub fn fields(&self) -> &FrameStart {
        // SAFETY: allocated by `new`, which every version starts with these; the struct
        // itself (not the data it points to) is ours alone, and is written only by
        // `receive`, before the frame is given out.
        unsafe { self.frame.as_ref() }
    }

    /// For a test to have it say something else than its decoder did.
    #[cfg(test)]
    pub fn fields_mut(&mut self) -> &mut FrameStart {
        // SAFETY: as for `fields`; `&mut self` is all there is to it.
        unsafe { self.frame.as_mut() }
    }

    /// Where `rows` rows of `row` bytes of the plane `at` start, each `stride` bytes after
    /// the last: `None` unless every byte of them is in the buffer of this frame's that
    /// the plane starts in.
    pub fn rows(&self, at: usize, stride: c_int, row: usize, rows: usize) -> Option<Rows> {
        let data = *self.fields().data.get(at)?;
        rows_in(self.buffer(at), data, stride, row, rows)
    }

    /// Whether it has a plane `at`. Of sound that has one for each channel, that is how
    /// many there are.
    pub fn has_plane(&self, at: usize) -> bool {
        self.buffer(at).is_some()
    }

    /// The one of its buffers that the plane `at` starts in.
    fn buffer(&self, at: usize) -> Option<&ffi::AVBufferRef> {
        let plane = c_int::try_from(at).ok()?;
        // SAFETY: a frame that the decoder gave, which is only read. What this gives is
        // null or a reference that the frame holds.
        unsafe { (self.functions.av_frame_get_plane_buffer)(self.frame.as_ptr(), plane).as_ref() }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        let mut frame = self.frame.as_ptr();
        // SAFETY: allocated by `new`, and not used after this.
        unsafe { (self.functions.av_frame_free)(&mut frame) };
    }
}
