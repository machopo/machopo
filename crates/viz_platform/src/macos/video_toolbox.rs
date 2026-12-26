//! The system's video decoder (Chromium's
//! `media::VideoToolboxDecompressionSessionImpl`). It takes the packets
//! apart in a process of its own, `VTDecoderXPCService`, and the pictures
//! come back as memory that the GPU reads too
//! ([`DecodedImage`](super::DecodedImage)).

use std::ptr::NonNull;
use std::sync::Once;
use std::time::Duration;

use block2::RcBlock;
use crossbeam_channel::{Receiver, RecvTimeoutError, bounded};
use gfx::Size;
use objc2::rc::autoreleasepool;
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, Type,
};
use objc2_core_media::{
    CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMTime, CMVideoCodecType,
    CMVideoFormatDescriptionCreate, kCMBlockBufferAssureMemoryNowFlag,
    kCMFormatDescriptionExtension_FullRangeVideo,
    kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms, kCMVideoCodecType_H264,
    kCMVideoCodecType_VP9,
};
use objc2_core_video::{
    CVImageBuffer, kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use objc2_video_toolbox::{
    VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionSession,
    VTRegisterSupplementalVideoDecoderIfAvailable,
    kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder,
    kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder,
};

use super::DecodedImage;

/// What the system says of a call: 0 is that all went well.
type OSStatus = i32;

/// What went wrong, for the log.
fn check(status: OSStatus, call: &str) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("{call}: {status}"))
    }
}

/// What a call that `returned` a status `made`: an object with a reference that is
/// the caller's to let go of.
///
/// # Safety
/// `made` is null, or such an object.
unsafe fn made<T: Type>(
    returned: OSStatus,
    made: *mut T,
    call: &str,
) -> Result<CFRetained<T>, String> {
    check(returned, call)?;
    let made = NonNull::new(made).ok_or_else(|| format!("{call} made nothing"))?;
    // SAFETY: the caller's.
    Ok(unsafe { CFRetained::from_raw(made) })
}

/// How a stream is compressed.
#[derive(Debug, Clone, Copy)]
pub enum VideoCodec<'a> {
    H264 {
        /// MP4's `avcC`: the sets of parameters, and how long a length in the
        /// packets is.
        avcc: &'a [u8],
    },
    /// Of profile 0: 4:2:0 of 8 bits.
    Vp9,
}

/// What a decoder has to know of a stream before its first packet. One of another
/// size, or another range, takes another decoder.
#[derive(Debug, Clone, Copy)]
pub struct VideoFormat<'a> {
    pub codec: VideoCodec<'a>,
    /// Of all that is coded, what a picture's edges are cropped by too: told less,
    /// the system crops, and does so in the wrong place. VP9 has nothing to crop.
    pub coded_size: Size,
    /// Whether black is 0 and white 255: the samples come as they are only if the
    /// system is asked for what they are.
    pub is_full_range: bool,
}

/// MP4's `vpcC`, which the system wants of every VP9, and a WebM has none of. All
/// that it looks at is the range, by which it turns the samples into others if it
/// isn't the one that they are asked for in. The level and the colors are as good
/// as any.
fn vpcc(is_full_range: bool) -> [u8; 12] {
    // Its version and flags; the profile; level 5.1.
    let [version, profile, level] = [1, 0, 51];
    // 8 bits; 4:2:0, U and V where every other Y is; and the range.
    let samples = 8 << 4 | 1 << 1 | u8::from(is_full_range);
    // The primaries, transfer and matrix, by H.273's numbers: not said.
    let colors = 2;
    // And that nothing comes after.
    [
        version, 0, 0, 0, profile, level, samples, colors, colors, colors, 0, 0,
    ]
}

impl VideoFormat<'_> {
    fn description(&self) -> Result<CFRetained<CMFormatDescription>, String> {
        let vpcc = vpcc(self.is_full_range);
        let (codec, atom, record): (CMVideoCodecType, _, _) = match self.codec {
            VideoCodec::H264 { avcc } => (kCMVideoCodecType_H264, "avcC", avcc),
            VideoCodec::Vp9 => (kCMVideoCodecType_VP9, "vpcC", &vpcc[..]),
        };
        let atoms = CFDictionary::<CFString, CFType>::from_slices(
            &[&*CFString::from_static_str(atom)],
            &[CFData::from_bytes(record).as_ref()],
        );
        // SAFETY: constants of the framework's.
        let (atoms_key, range_key) = unsafe {
            (
                kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms,
                kCMFormatDescriptionExtension_FullRangeVideo,
            )
        };
        // The system's software doesn't look for the range in the sets of parameters:
        // it takes the samples for others, and turns them into those asked for.
        let is_full_range = CFBoolean::new(self.is_full_range);
        let extensions = CFDictionary::<CFString, CFType>::from_slices(
            &[atoms_key, range_key],
            &[atoms.as_ref(), is_full_range.as_ref()],
        );
        let side = |side: u32| i32::try_from(side).map_err(|_| "too large a picture");
        let (width, height) = (side(self.coded_size.width)?, side(self.coded_size.height)?);
        let mut description = std::ptr::null();
        // SAFETY: the dictionary is as the call wants it, strings for keys, and
        // what is written goes where there is a place for it.
        let returned = unsafe {
            CMVideoFormatDescriptionCreate(
                None,
                codec,
                width,
                height,
                Some(extensions.as_opaque()),
                NonNull::from(&mut description),
            )
        };
        // SAFETY: the call makes one, whose reference is ours (`Create`).
        unsafe {
            made(
                returned,
                description.cast_mut(),
                "CMVideoFormatDescriptionCreate",
            )
        }
    }
}

/// Has the system's decoder of VP9 there for this process, if the machine has one:
/// till a process asks for it, it is told that there is none.
fn register_vp9() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: at any time, on any thread, of any codec.
        unsafe { VTRegisterSupplementalVideoDecoderIfAvailable(kCMVideoCodecType_VP9) };
    });
}

/// Which of the system's decoders decodes a stream: left to itself, the system takes
/// either, and doesn't say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecoderKind {
    /// The GPU's, and no other.
    Hardware,
    /// The one that the CPU runs, and never the GPU's.
    Software,
}

/// Decodes one stream. What it is still at as it is dropped may never come.
pub struct DecompressionSession {
    session: CFRetained<VTDecompressionSession>,
    format: CFRetained<CMFormatDescription>,
}

impl DecompressionSession {
    /// One for a stream like `format`, if there is a decoder of that `kind` for it.
    /// The first of the process takes some 50 ms, the next ones 1.
    pub fn new(format: &VideoFormat<'_>, kind: DecoderKind) -> Result<Self, String> {
        autoreleasepool(|_| {
            if matches!(format.codec, VideoCodec::Vp9) {
                register_vp9();
            }
            let description = format.description()?;
            // SAFETY: constants of the frameworks'.
            let (requires_hardware, enables_hardware, pixel_format, io_surface, for_metal) = unsafe {
                (
                    kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder,
                    kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder,
                    kCVPixelBufferPixelFormatTypeKey,
                    kCVPixelBufferIOSurfacePropertiesKey,
                    kCVPixelBufferMetalCompatibilityKey,
                )
            };
            let yes = CFBoolean::new(true);
            let (key, value) = match kind {
                DecoderKind::Hardware => (requires_hardware, yes),
                DecoderKind::Software => (enables_hardware, CFBoolean::new(false)),
            };
            let decoder = CFDictionary::<CFString, CFType>::from_slices(&[key], &[value.as_ref()]);
            let samples = if format.is_full_range {
                kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
            } else {
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
            };
            let images = CFDictionary::<CFString, CFType>::from_slices(
                &[pixel_format, io_surface, for_metal],
                &[
                    CFNumber::new_i64(samples.into()).as_ref(),
                    CFDictionary::<CFString, CFType>::empty().as_ref(),
                    yes.as_ref(),
                ],
            );
            let mut session = std::ptr::null_mut();
            // SAFETY: both dictionaries have strings for keys, and the values that
            // those want. It is told of no callback, as each packet has its own.
            let returned = unsafe {
                VTDecompressionSession::create(
                    None,
                    &description,
                    Some(decoder.as_opaque()),
                    Some(images.as_opaque()),
                    std::ptr::null(),
                    NonNull::from(&mut session),
                )
            };
            // SAFETY: the call makes one, whose reference is ours (`Create`).
            let session = unsafe { made(returned, session, "VTDecompressionSessionCreate") }?;
            Ok(Self {
                session,
                format: description,
            })
        })
    }

    /// Has the next packet decoded, in the order of the stream. A session that
    /// goes wrong once does so till the next key at least.
    pub fn decode(&self, packet: &[u8]) -> Result<UnfinishedImage, String> {
        autoreleasepool(|_| {
            let sample = self.sample(packet)?;
            let (done, image) = bounded(1);
            let handler = RcBlock::new(
                move |status: OSStatus,
                      _: VTDecodeInfoFlags,
                      image: *mut CVImageBuffer,
                      _: CMTime,
                      _: CMTime| {
                    let decoded = check(status, "decoding").and_then(|()| {
                        let image = NonNull::new(image).ok_or("no picture came of a packet")?;
                        // SAFETY: the system's for as long as this runs, and ours
                        // once retained.
                        Ok(DecodedImage::new(unsafe { CFRetained::retain(image) }))
                    });
                    // Nobody may want it any more. There is room, as this runs once.
                    let _ = done.try_send(decoded);
                },
            );
            // SAFETY: the session was made with no callback, as this takes. The
            // block is kept by whoever calls it, on whatever thread: all that it has
            // is one end of a channel, which any thread may use.
            let returned = unsafe {
                self.session.decode_frame_with_output_handler(
                    &sample,
                    VTDecodeFrameFlags::Frame_EnableAsynchronousDecompression,
                    std::ptr::null_mut(),
                    RcBlock::as_ptr(&handler),
                )
            };
            check(returned, "VTDecompressionSessionDecodeFrame")?;
            Ok(UnfinishedImage(image))
        })
    }

    /// `packet`, copied to where the system reads it from.
    fn sample(&self, packet: &[u8]) -> Result<CFRetained<CMSampleBuffer>, String> {
        let mut data = std::ptr::null_mut();
        // SAFETY: it is told to allocate as many bytes as the packet has, at once,
        // and writes only where it is given a place for one.
        let returned = unsafe {
            CMBlockBuffer::create_with_memory_block(
                None,
                std::ptr::null_mut(),
                packet.len(),
                None,
                std::ptr::null(),
                0,
                packet.len(),
                kCMBlockBufferAssureMemoryNowFlag,
                NonNull::from(&mut data),
            )
        };
        // SAFETY: the call makes one, whose reference is ours (`Create`).
        let data = unsafe { made(returned, data, "CMBlockBufferCreateWithMemoryBlock") }?;
        // SAFETY: both have as many bytes.
        let returned = unsafe {
            CMBlockBuffer::replace_data_bytes(NonNull::from(packet).cast(), &data, 0, packet.len())
        };
        check(returned, "CMBlockBufferReplaceDataBytes")?;
        let mut sample = std::ptr::null_mut();
        // SAFETY: one sample, of the one size there is, and no times.
        let returned = unsafe {
            CMSampleBuffer::create_ready(
                None,
                Some(&data),
                Some(&self.format),
                1,
                0,
                std::ptr::null(),
                1,
                &packet.len(),
                NonNull::from(&mut sample),
            )
        };
        // SAFETY: as above.
        unsafe { made(returned, sample, "CMSampleBufferCreateReady") }
    }
}

impl Drop for DecompressionSession {
    fn drop(&mut self) {
        // The system has it too for as long as it isn't told.
        // SAFETY: at any time; nothing is asked of it after this.
        unsafe { self.session.invalidate() };
    }
}

/// A picture that the system may still be at.
pub struct UnfinishedImage(Receiver<Result<DecodedImage, String>>);

impl UnfinishedImage {
    /// The picture, once its samples are all there; or an error after `limit`: the
    /// process that decodes may be gone, or never come back from its driver.
    pub fn wait(self, limit: Duration) -> Result<DecodedImage, String> {
        match self.0.recv_timeout(limit) {
            Ok(decoded) => decoded,
            Err(RecvTimeoutError::Timeout) => Err("no answer to a packet".to_owned()),
            // The system let go of the block without a call.
            Err(RecvTimeoutError::Disconnected) => Err("a packet was dropped".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use objc2_video_toolbox::{
        VTSessionCopyProperty, kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder,
    };

    use super::*;
    use crate::macos::test_decoder::decoded_image;

    /// Tests decode by it wherever they run, and no driver is to have a part in that.
    #[test]
    fn the_systems_software_uses_no_hardware() {
        // Its codec, two numbers of a sound's, how long the extra data is, and how many
        // packets there are.
        let file = include_bytes!("../../../media_ffmpeg/tests/samples/h264_grays.packets");
        let len = u32::from_le_bytes(*file[12..].first_chunk().unwrap()) as usize;
        let format = VideoFormat {
            codec: VideoCodec::H264 {
                avcc: &file[20..20 + len],
            },
            coded_size: Size::new(640, 368),
            is_full_range: false,
        };
        let session = DecompressionSession::new(&format, DecoderKind::Software).unwrap();
        let mut value: *mut CFType = std::ptr::null_mut();
        // SAFETY: a session, and one of its properties, whose value goes where there is
        // a place for it.
        let returned = unsafe {
            VTSessionCopyProperty(
                session.session.as_ref(),
                kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder,
                None,
                (&raw mut value).cast(),
            )
        };
        // SAFETY: it is ours if there is one (`Copy`).
        let value = unsafe { made(returned, value, "VTSessionCopyProperty") };
        // One that has nothing to do with hardware may not know what is asked.
        let uses_hardware = value.is_ok_and(|value| {
            let value = value.downcast_ref::<CFBoolean>();
            value.is_none_or(CFBoolean::as_bool)
        });
        assert!(!uses_hardware);
    }

    #[test]
    fn a_picture_that_never_comes_is_an_error() {
        let limit = Duration::from_millis(1);
        let error = |image| {
            let waited = UnfinishedImage(image).wait(limit);
            waited.err()
        };
        let (done, image) = bounded(1);
        assert_eq!(error(image.clone()).unwrap(), "no answer to a packet");
        done.send(check(-12909, "decoding").map(|()| unreachable!()))
            .unwrap();
        assert_eq!(error(image.clone()).unwrap(), "decoding: -12909");
        let decoded = decoded_image(Size::new(2, 2), &[0; 4], &[0; 2]);
        done.send(decoded).unwrap();
        // There, whoever sent it still is or not.
        drop(done);
        assert_eq!(error(image.clone()), None);
        assert_eq!(error(image).unwrap(), "a packet was dropped");
    }

    /// Whether there is a decoder here or not.
    #[test]
    fn what_is_no_format_is_an_error() {
        let no_sets = VideoCodec::H264 {
            avcc: &[1, 77, 0, 40, 0xff, 0xe0, 0],
        };
        for (codec, coded_size) in [
            (VideoCodec::H264 { avcc: &[] }, Size::new(640, 368)),
            (no_sets, Size::new(640, 368)),
            (no_sets, Size::new(0, 0)),
            (no_sets, Size::new(u32::MAX, 368)),
            (VideoCodec::Vp9, Size::new(0, 0)),
            (VideoCodec::Vp9, Size::new(640, u32::MAX)),
        ] {
            let format = VideoFormat {
                codec,
                coded_size,
                is_full_range: false,
            };
            for kind in [DecoderKind::Hardware, DecoderKind::Software] {
                let what = format!("{codec:?}, {coded_size:?}, {kind:?}");
                let made = DecompressionSession::new(&format, kind);
                // The system's software has no look at the sets before a packet comes.
                let decoded = match made {
                    Ok(session) if kind == DecoderKind::Software => {
                        session.decode(&[0, 0, 0, 1, 0x65])
                    }
                    made => made.map(|_| panic!("{what}")),
                };
                let decoded = decoded.and_then(|image| image.wait(Duration::from_secs(30)));
                println!("{what}: {:?}", decoded.as_ref().err());
                assert!(decoded.is_err(), "{what}");
            }
        }
    }
}
