//! A decoder of FFmpeg's: an `AVCodecContext` of our own.

use std::ffi::c_int;
use std::ptr::{self, NonNull};

use crate::error::Error;
use crate::ffi;
use crate::frame::RawFrame;

pub(crate) struct Context(NonNull<ffi::AVCodecContext>);

// SAFETY: a context may be used from any thread, by one at a time, which
// `&mut self` sees to; what it does on threads of its own FFmpeg keeps in
// step.
unsafe impl Send for Context {}

/// FFmpeg's decoder of `codec`; none if it was built without one.
fn find(codec: ffi::AVCodecID::Type) -> Option<NonNull<ffi::AVCodec>> {
    // SAFETY: it takes a number, and gives a constant or null.
    let codec = unsafe { ffi::avcodec_find_decoder(codec) };
    NonNull::new(codec.cast_mut())
}

impl Context {
    /// A decoder of `codec`, which `set_up` may set the fields of before it
    /// is opened.
    pub fn new(
        codec: ffi::AVCodecID::Type,
        extradata: &[u8],
        set_up: impl FnOnce(&mut ffi::AVCodecContext),
    ) -> Result<Self, Error> {
        // What it says of a broken stream isn't for the page's console, nor
        // for ours.
        // SAFETY: it sets a number of the process's, atomically.
        unsafe { ffi::av_log_set_level(ffi::AV_LOG_QUIET) };

        let codec = find(codec).ok_or(Error::Unsupported)?.as_ptr().cast_const();
        // SAFETY: `codec` is a decoder; null is checked.
        let context = unsafe { ffi::avcodec_alloc_context3(codec) };
        let context = NonNull::new(context).ok_or(Error::OutOfMemory)?;
        // From here `drop` frees it, opened or not.
        let mut this = Self(context);
        // SAFETY: just allocated, and nothing else has it until it is opened.
        let fields = unsafe { this.0.as_mut() };
        // Every sample, those a sound starts with to be left out too: whoever
        // reads the container knows how many (Opus's header says), and leaves
        // out some of its own after a seek.
        fields.flags2 |= ffi::AV_CODEC_FLAG2_SKIP_MANUAL.cast_signed();
        set_up(fields);
        this.set_extradata(extradata)?;
        // SAFETY: allocated for this codec, not opened yet, with no options.
        let opened = unsafe { ffi::avcodec_open2(context.as_ptr(), codec, ptr::null_mut()) };
        if opened < 0 {
            return Err(Error::of(opened));
        }
        Ok(this)
    }

    /// Copies `extradata` in, with the zeros after it that FFmpeg reads into.
    fn set_extradata(&mut self, extradata: &[u8]) -> Result<(), Error> {
        if extradata.is_empty() {
            return Ok(());
        }
        let len = c_int::try_from(extradata.len()).map_err(|_| Error::InvalidData)?;
        let padded = extradata
            .len()
            .checked_add(ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize)
            .ok_or(Error::InvalidData)?;
        // SAFETY: null is checked; `padded` bytes hold the `len` copied. The
        // context isn't open yet, has no extradata, and frees this with
        // itself.
        unsafe {
            let copy = ffi::av_mallocz(padded).cast::<u8>();
            if copy.is_null() {
                return Err(Error::OutOfMemory);
            }
            ptr::copy_nonoverlapping(extradata.as_ptr(), copy, extradata.len());
            self.0.as_mut().extradata = copy;
            self.0.as_mut().extradata_size = len;
        }
        Ok(())
    }

    /// Gives the decoder a packet.
    pub fn send(&mut self, data: &[u8], timestamp: i64) -> Result<(), Error> {
        // To FFmpeg, one with no data is the end of the stream.
        if data.is_empty() {
            return Err(Error::InvalidData);
        }
        let packet = Packet::of(data, timestamp)?;
        // SAFETY: an open decoder, and a packet with its data padded. FFmpeg
        // takes its own reference to the data.
        let sent = unsafe { ffi::avcodec_send_packet(self.0.as_ptr(), packet.0.as_ptr()) };
        if sent < 0 {
            Err(Error::of(sent))
        } else {
            Ok(())
        }
    }

    /// Tells the decoder there are no more packets: it gives what it holds.
    pub fn finish(&mut self) {
        // SAFETY: an open decoder; null is the end of the stream. All it can
        // say is that it was told before.
        unsafe { ffi::avcodec_send_packet(self.0.as_ptr(), ptr::null()) };
    }

    /// The next frame, `None` when it takes another packet to give one.
    pub fn receive(&mut self) -> Result<Option<RawFrame>, Error> {
        let frame = RawFrame::new()?;
        // SAFETY: an open decoder, and a frame that is ours and empty.
        match unsafe { ffi::avcodec_receive_frame(self.0.as_ptr(), frame.as_ptr()) } {
            ffi::GREMPREG_ERROR_AGAIN | ffi::GREMPREG_ERROR_END => Ok(None),
            failed if failed < 0 => Err(Error::of(failed)),
            _ => Ok(Some(frame)),
        }
    }

    /// The last size of a picture the stream said, whether or not one of it
    /// was decoded; 0 before it says one.
    #[cfg(any(windows, target_os = "linux"))]
    pub fn picture_size(&self) -> (c_int, c_int) {
        // SAFETY: the struct is written during calls only, on this thread.
        let context = unsafe { self.0.as_ref() };
        (context.width, context.height)
    }

    /// What is in the field that is for its user, which FFmpeg only keeps.
    #[cfg(any(windows, target_os = "linux"))]
    pub fn opaque(&self) -> *mut std::ffi::c_void {
        // SAFETY: as for `picture_size`.
        unsafe { self.0.as_ref() }.opaque
    }

    /// Forgets the packets sent, and a `finish`.
    pub fn flush(&mut self) {
        // SAFETY: an open decoder. Frames given out keep their data.
        unsafe { ffi::avcodec_flush_buffers(self.0.as_ptr()) };
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        let mut context = self.0.as_ptr();
        // SAFETY: allocated by `new`, and not used after this. It ends the
        // decoder's threads, and frees the extradata.
        unsafe { ffi::avcodec_free_context(&mut context) };
    }
}

/// An `AVPacket` of our own.
struct Packet(NonNull<ffi::AVPacket>);

impl Packet {
    /// One with a copy of `data`: FFmpeg reads some bytes past a packet's
    /// end, and keeps it for its threads.
    fn of(data: &[u8], timestamp: i64) -> Result<Self, Error> {
        let len = c_int::try_from(data.len()).map_err(|_| Error::InvalidData)?;
        // SAFETY: it takes nothing; null is checked.
        let packet = unsafe { ffi::av_packet_alloc() };
        let mut this = NonNull::new(packet).map(Self).ok_or(Error::OutOfMemory)?;
        // SAFETY: the packet is ours and empty; `av_new_packet` allocates
        // `len` bytes, and zeros after them, or fails.
        unsafe {
            let made = ffi::av_new_packet(this.0.as_ptr(), len);
            if made < 0 {
                return Err(Error::of(made));
            }
            let packet = this.0.as_mut();
            ptr::copy_nonoverlapping(data.as_ptr(), packet.data, data.len());
            packet.pts = timestamp;
        }
        Ok(this)
    }
}

impl Drop for Packet {
    fn drop(&mut self) {
        let mut packet = self.0.as_ptr();
        // SAFETY: allocated by `of`, and not used after this.
        unsafe { ffi::av_packet_free(&mut packet) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is patented isn't in the program: only the system decodes that.
    #[test]
    fn it_has_no_decoder_of_h264_or_aac() {
        use ffi::AVCodecID::{
            AV_CODEC_ID_AAC, AV_CODEC_ID_AAC_LATM, AV_CODEC_ID_H264, AV_CODEC_ID_OPUS,
            AV_CODEC_ID_VP9,
        };
        for codec in [AV_CODEC_ID_VP9, AV_CODEC_ID_OPUS] {
            assert!(find(codec).is_some(), "{codec}");
        }
        for codec in [AV_CODEC_ID_H264, AV_CODEC_ID_AAC, AV_CODEC_ID_AAC_LATM] {
            assert!(find(codec).is_none(), "{codec}");
        }
    }
}
