//! Decodes the renderers' videos through VideoToolbox (Chromium's
//! `media::VideoToolboxVideoDecoder`): each picture is memory of the system's that
//! Viz draws as it is. What a page wrote is taken apart in a process of the
//! system's; here only what is needed to ask for that is read of it
//! ([`crate::h264_stream`], [`crate::vp9_stream`]).

use std::rc::Rc;
use std::time::Duration;

use gfx::{Rect, Size};
use media_base::h264::Sps;
use media_base::vp9::KeyFrame;
use protocol::video_decoder::{DecodedPictureInfo, VideoCodec, VideoDecoderConfig};
use viz_platform::macos::{self, DecompressionSession, UnfinishedImage, VideoFormat};

use crate::decoded_pictures::{DecodedPlanes, DecodingDevice};
use crate::h264_stream::{H264Stream, Step};
use crate::video_decoders::{
    CantDecode, Decoded, PictureDecoder, PictureDecoderFactory, UnfinishedPicture,
};
use crate::video_toolbox_output_queue::OutputQueue;
use crate::vp9_stream::Vp9Stream;

/// A picture that isn't there after so long never will be: the process that
/// decodes has gone. The client waits as long for one.
const NEVER: Duration = Duration::from_secs(10);

/// Makes the decoders that the system has in hardware.
#[derive(Debug, Default)]
pub struct VideoToolboxDecoders;

impl PictureDecoderFactory for VideoToolboxDecoders {
    fn create(
        &self,
        device: DecodingDevice,
        config: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        let stream = match config.codec {
            VideoCodec::H264 => Stream::H264(H264Stream::new(&config.extra_data)?),
            VideoCodec::Vp9 => Stream::Vp9(Vp9Stream::default()),
        };
        Ok(Box::new(Decoder {
            stream,
            session: None,
            pictures: OutputQueue::default(),
            device,
        }))
    }
}

/// What is known of a stream, up to the packet that is next.
enum Stream {
    H264(H264Stream),
    Vp9(Vp9Stream),
}

/// What a packet's picture is.
#[derive(Clone, Copy)]
struct Look {
    /// Where it is in what is decoded.
    visible_rect: Rect,
    info: DecodedPictureInfo,
}

impl From<Sps> for Look {
    fn from(sps: Sps) -> Self {
        Self {
            visible_rect: sps.visible_rect,
            info: DecodedPictureInfo {
                size: Size::new(sps.visible_rect.width, sps.visible_rect.height),
                pixel_aspect: sps.pixel_aspect,
                matrix: sps.matrix,
                is_full_range: sps.is_full_range,
            },
        }
    }
}

impl From<KeyFrame> for Look {
    fn from(key: KeyFrame) -> Self {
        Self {
            visible_rect: Rect::new(0, 0, key.size.width, key.size.height),
            info: DecodedPictureInfo {
                size: key.size,
                pixel_aspect: None,
                matrix: key.matrix,
                is_full_range: key.is_full_range,
            },
        }
    }
}

struct Decoder {
    stream: Stream,
    /// None before the first packet. The pictures that it is still at have it too: as
    /// the stream goes on in another size, another takes its place before they are there.
    /// The system doesn't say what becomes of them if theirs is gone (macOS 26 waits for
    /// them).
    session: Option<Rc<DecompressionSession>>,
    pictures: OutputQueue<Unfinished>,
    device: DecodingDevice,
}

impl Decoder {
    /// What the picture of `packet` is, and how many may come before one that is shown
    /// before them all; with a session that decodes it. None if it isn't to be decoded.
    fn next(
        &mut self,
        packet: &[u8],
        time: Option<Duration>,
    ) -> Result<Option<(Look, usize)>, CantDecode> {
        match &mut self.stream {
            Stream::H264(stream) => {
                let Step::Decode { sps, record } = stream.next(packet, time)? else {
                    return Ok(None);
                };
                if let Some(record) = record {
                    self.session = Some(Rc::new(DecompressionSession::new(&VideoFormat {
                        codec: macos::VideoCodec::H264 { avcc: &record },
                        coded_size: sps.coded_size,
                        is_full_range: sps.is_full_range,
                    })?));
                }
                Ok(Some((sps.into(), sps.reorder_depth)))
            }
            Stream::Vp9(stream) => {
                let (key, takes_another) = stream.next(packet)?;
                if takes_another {
                    self.session = Some(Rc::new(DecompressionSession::new(&VideoFormat {
                        codec: macos::VideoCodec::Vp9,
                        coded_size: key.size,
                        is_full_range: key.is_full_range,
                    })?));
                }
                // They are decoded as they are shown.
                Ok(Some((key.into(), 0)))
            }
        }
    }
}

impl PictureDecoder for Decoder {
    fn send(&mut self, packet: &[u8], time: Option<Duration>) -> Result<(), CantDecode> {
        let Some((look, reorder_depth)) = self.next(packet, time)? else {
            return Ok(());
        };
        let session = self.session.as_ref().ok_or("nothing to decode by")?;
        let image = session.decode(packet)?;
        // One that isn't shown is only there for others to be made from it.
        if let Some(time) = time {
            let picture = Unfinished {
                image,
                _session: Rc::clone(session),
                time,
                look,
                device: self.device.clone(),
            };
            self.pictures.push(time, picture, reorder_depth);
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<(), CantDecode> {
        self.pictures.finish();
        Ok(())
    }

    fn receive(&mut self) -> Result<Option<Box<dyn UnfinishedPicture>>, CantDecode> {
        let picture = self.pictures.pop()?;
        Ok(picture.map(|picture| Box::new(picture) as _))
    }
}

struct Unfinished {
    image: UnfinishedImage,
    /// What decodes it, till that is done.
    _session: Rc<DecompressionSession>,
    time: Duration,
    look: Look,
    device: DecodingDevice,
}

impl UnfinishedPicture for Unfinished {
    fn wait(self: Box<Self>) -> Result<Decoded, CantDecode> {
        let Self {
            image,
            time,
            look,
            device,
            _session,
        } = *self;
        let image = image.wait(NEVER)?;
        let [y, uv] = image.textures(device.device())?;
        let planes = DecodedPlanes::Apart { y: &y, uv: &uv };
        let picture = device
            .picture(planes, look.visible_rect, image)
            .ok_or("a picture that Viz doesn't draw")?;
        Ok(Decoded {
            picture,
            time: Some(time),
            info: look.info,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use protocol::BoundedBigBuffer;

    use super::*;
    use crate::test_decoder::{PictureTextures, SoftwareDecoders, Track, hidden, moving};
    use crate::wgpu_renderer::drawing_tests::gpu;
    use crate::{GpuSharedImages, WgpuRenderer};

    fn config(track: &Track) -> VideoDecoderConfig {
        VideoDecoderConfig {
            codec: track.codec,
            extra_data: BoundedBigBuffer::try_copy_from_slice(track.extra_data).unwrap(),
            size: track.size,
        }
    }

    /// Which packet is another than the track's, and what makes it so.
    type Change<'a> = (usize, &'a dyn Fn(&mut Vec<u8>));

    /// Decodes `track`, the packet at `changed` as `change` makes it: how many pictures
    /// there are till something fails, if it does.
    fn decode(
        device: &DecodingDevice,
        track: &Track,
        (changed, change): Change<'_>,
    ) -> (usize, Result<(), CantDecode>) {
        let mut decoder = VideoToolboxDecoders
            .create(device.clone(), &config(track))
            .unwrap();
        let started = Instant::now();
        let mut pictures = 0;
        let mut decode = || -> Result<(), CantDecode> {
            for (at, packet) in track.packets.iter().enumerate() {
                let mut packet = packet.to_vec();
                if at == changed {
                    change(&mut packet);
                }
                decoder.send(&packet, Some(Duration::from_millis(at as u64)))?;
                while let Some(picture) = decoder.receive()? {
                    picture.wait()?;
                    pictures += 1;
                }
            }
            decoder.finish()?;
            while let Some(picture) = decoder.receive()? {
                picture.wait()?;
                pictures += 1;
            }
            Ok(())
        };
        let decoded = decode();
        assert!(started.elapsed() < NEVER, "{changed}");
        (pictures, decoded)
    }

    /// Its client is told at once, and goes on by itself.
    #[test]
    #[ignore = "the GPU decodes: by hand"]
    fn what_is_no_h264_is_an_error() {
        let _gpu = gpu();
        let track = moving();
        let images = GpuSharedImages::new();
        let _renderer = WgpuRenderer::offscreen(track.size, Arc::clone(&images)).unwrap();
        let device = images.decoding_device().unwrap();
        // All but the length and the kind of the first unit.
        let break_it = |packet: &mut Vec<u8>| packet[5..].fill(0xa5);
        for broken in 0..track.packets.len() {
            let change = (broken, &break_it as _);
            let (_, decoded) = decode(&device, &track, change);
            assert!(decoded.is_err(), "{broken}");
        }
    }

    /// All but the packets that only show what an earlier one had, which have nothing to
    /// break.
    #[test]
    #[ignore = "the GPU decodes: by hand"]
    fn what_is_no_vp9_is_an_error() {
        let _gpu = gpu();
        let track = hidden();
        let images = GpuSharedImages::new();
        let _renderer = WgpuRenderer::offscreen(track.size, Arc::clone(&images)).unwrap();
        let device = images.decoding_device().unwrap();
        // All but what is read here.
        let break_it = |packet: &mut Vec<u8>| packet[10..].fill(0xa5);
        for (at, packet) in track.packets.iter().enumerate() {
            if packet.len() > 1 {
                let (pictures, decoded) = decode(&device, &track, (at, &break_it));
                assert_eq!(pictures, at);
                assert!(decoded.is_err(), "{at}");
            }
        }
    }

    /// The third packet of [`hidden`], as if its picture were 8 lower than those that it
    /// is made from, which are reduced for it.
    fn lower(packet: &mut Vec<u8>) {
        // How long its header is, which ends in 7 bits that say nothing; and where it says
        // that it is as large as the first that it is made from (`found_ref`).
        const HEADER: usize = 11;
        const IS_AS_LARGE: usize = 30;
        let bits: Vec<_> = packet[..HEADER]
            .iter()
            .flat_map(|byte| (0..8).rev().map(move |at| byte >> at & 1))
            .collect();
        assert_eq!(bits[IS_AS_LARGE], 1);
        // Not as any of the three, but so.
        let is_as_none = [0; 3];
        let number = |number: u32| (0..16).rev().map(move |at| (number >> at & 1) as u8);
        let mut lower = bits[..IS_AS_LARGE].to_vec();
        lower.extend(is_as_none);
        lower.extend(number(640 - 1).chain(number(352 - 1)));
        lower.extend(&bits[IS_AS_LARGE + 1..]);
        let (bytes, _) = lower.as_chunks::<8>();
        let bytes = bytes
            .iter()
            .map(|bits| bits.iter().fold(0, |byte, bit| byte << 1 | bit));
        packet.splice(..HEADER, bytes);
    }

    /// The system can't do that, and doesn't show something else instead.
    #[test]
    #[ignore = "the GPU decodes: by hand"]
    fn another_size_without_a_key_is_an_error() {
        let _gpu = gpu();
        let track = hidden();
        let images = GpuSharedImages::new();
        let _renderer = WgpuRenderer::offscreen(track.size, Arc::clone(&images)).unwrap();
        let device = images.decoding_device().unwrap();
        // The CPU can.
        let mut decoder = SoftwareDecoders::new(PictureTextures::Apart)
            .create(device.clone(), &config(&track))
            .unwrap();
        for (at, packet) in track.packets[..3].iter().enumerate() {
            let mut packet = packet.to_vec();
            if at == 2 {
                lower(&mut packet);
            }
            decoder.send(&packet, None).unwrap();
            let picture = decoder.receive().unwrap().unwrap().wait().unwrap();
            let height = if at == 2 { 352 } else { 360 };
            assert_eq!(picture.info.size, Size::new(640, height));
        }
        let (pictures, decoded) = decode(&device, &track, (2, &lower));
        assert_eq!(pictures, 2);
        assert!(decoded.is_err());
    }
}
