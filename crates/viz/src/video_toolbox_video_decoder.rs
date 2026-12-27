//! Decodes the renderers' videos through VideoToolbox (Chromium's
//! `media::VideoToolboxVideoDecoder`): each picture is memory of the system's that
//! Viz draws as it is. What a page wrote is taken apart in a process of the
//! system's; here only what is needed to ask for that is read of it
//! ([`H264Stream`], [`crate::vp9_stream`]).

use std::borrow::Cow;
use std::rc::Rc;
use std::time::Duration;

use gfx::{Rect, Size};
use media_base::h264::Sps;
use media_base::vp9::KeyFrame;
use media_base::{H264Step, H264Stream};
use protocol::video_decoder::{DecodedBy, DecodedPictureInfo, VideoCodec, VideoDecoderConfig};
use viz_platform::macos::{self, DecoderKind, DecompressionSession, UnfinishedImage, VideoFormat};

use crate::decoded_pictures::{DecodedPlanes, DecodingDevice};
use crate::h264_stream::Rules;
use crate::video_decoders::{
    CantDecode, Decoded, PictureDecoder, PictureDecoderFactory, UnfinishedPicture,
};
use crate::video_toolbox_output_queue::{Late, OutputQueue};
use crate::vp9_stream::Vp9Stream;

/// A picture that isn't there after so long never will be: the process that
/// decodes has gone. The client waits as long for one.
const NEVER: Duration = Duration::from_secs(10);

/// Makes the decoders that the system has: those in hardware, or those that the CPU
/// runs, which are of H.264. Both are asked for in the same way, and leave the same.
#[derive(Debug)]
pub struct VideoToolboxDecoders;

impl PictureDecoderFactory for VideoToolboxDecoders {
    fn create(
        &self,
        device: DecodingDevice,
        config: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        let by = config.by;
        let stream = match config.codec {
            VideoCodec::H264 => Stream::H264(H264Stream::new(&config.extra_data, Rules(by))?),
            VideoCodec::Vp9 if by == DecodedBy::Software => {
                return Err("a codec that the system has no software for".into());
            }
            VideoCodec::Vp9 => Stream::Vp9(Vp9Stream::default()),
        };
        let (kind, late) = match by {
            DecodedBy::Hardware => (DecoderKind::Hardware, Late::Fails),
            DecodedBy::Software => (DecoderKind::Software, Late::IsLeftOut),
        };
        Ok(Box::new(Decoder {
            stream,
            kind,
            session: None,
            pictures: OutputQueue::new(late),
            device,
        }))
    }
}

/// What is known of a stream, up to the packet that is next.
enum Stream {
    H264(H264Stream<Rules>),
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

/// What there is to do for a packet.
struct Next<'a> {
    look: Look,
    /// How many pictures may come before one that is shown before them all.
    reorder_depth: usize,
    /// What the session is to have for it.
    packet: Cow<'a, [u8]>,
}

struct Decoder {
    stream: Stream,
    kind: DecoderKind,
    /// None before the first packet. The pictures that it is still at have it too: as
    /// the stream goes on in another size, another takes its place before they are there.
    /// The system doesn't say what becomes of them if theirs is gone (macOS 26 waits for
    /// them).
    session: Option<Rc<DecompressionSession>>,
    pictures: OutputQueue<Unfinished>,
    device: DecodingDevice,
}

impl Decoder {
    /// What `packet` takes, with a session that decodes it. None if it isn't to be
    /// decoded.
    fn next<'a>(
        &mut self,
        packet: &'a [u8],
        time: Option<Duration>,
    ) -> Result<Option<Next<'a>>, CantDecode> {
        match &mut self.stream {
            Stream::H264(stream) => {
                let H264Step::Decode {
                    sps,
                    record,
                    packet,
                } = stream.next(packet, time)?
                else {
                    return Ok(None);
                };
                if let Some(record) = record {
                    let format = VideoFormat {
                        codec: macos::VideoCodec::H264 { avcc: &record },
                        coded_size: sps.coded_size,
                        is_full_range: sps.is_full_range,
                    };
                    let session = DecompressionSession::new(&format, self.kind)?;
                    self.session = Some(Rc::new(session));
                }
                Ok(Some(Next {
                    look: sps.into(),
                    reorder_depth: sps.reorder_depth,
                    packet,
                }))
            }
            Stream::Vp9(stream) => {
                let (key, takes_another) = stream.next(packet)?;
                if takes_another {
                    let format = VideoFormat {
                        codec: macos::VideoCodec::Vp9,
                        coded_size: key.size,
                        is_full_range: key.is_full_range,
                    };
                    let session = DecompressionSession::new(&format, self.kind)?;
                    self.session = Some(Rc::new(session));
                }
                Ok(Some(Next {
                    look: key.into(),
                    // They are decoded as they are shown.
                    reorder_depth: 0,
                    packet: Cow::Borrowed(packet),
                }))
            }
        }
    }
}

impl PictureDecoder for Decoder {
    fn send(&mut self, packet: &[u8], time: Option<Duration>) -> Result<(), CantDecode> {
        let Some(next) = self.next(packet, time)? else {
            return Ok(());
        };
        let session = self.session.as_ref().ok_or("nothing to decode by")?;
        let image = session.decode(&next.packet)?;
        // One that isn't shown is only there for others to be made from it.
        if let Some(time) = time {
            let picture = Unfinished {
                image,
                _session: Rc::clone(session),
                time,
                look: next.look,
                device: self.device.clone(),
            };
            self.pictures.push(time, picture, next.reorder_depth);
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
    use crate::test_decoder::{
        PictureTextures, SoftwareDecoders, Track, grays, hidden, lower, moving,
    };
    use crate::wgpu_renderer::drawing_tests::gpu;
    use crate::{GpuSharedImages, WgpuRenderer};

    fn config(by: DecodedBy, track: &Track) -> VideoDecoderConfig {
        VideoDecoderConfig {
            by,
            codec: track.codec,
            extra_data: BoundedBigBuffer::try_copy_from_slice(track.extra_data).unwrap(),
            size: track.size,
        }
    }

    /// Which packet is another than the track's, and what makes it so.
    type Change<'a> = (usize, &'a dyn Fn(&mut Vec<u8>));

    /// Decodes `track` `by` that, the packet at `changed` as `change` makes it: how many
    /// pictures there are till something fails, if it does.
    fn decode(
        device: &DecodingDevice,
        by: DecodedBy,
        track: &Track,
        (changed, change): Change<'_>,
    ) -> (usize, Result<(), CantDecode>) {
        let mut decoder = VideoToolboxDecoders
            .create(device.clone(), &config(by, track))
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
        breaks_each_packet(DecodedBy::Hardware);
    }

    #[test]
    fn what_is_no_h264_is_an_error_without_the_hardware() {
        breaks_each_packet(DecodedBy::Software);
    }

    fn breaks_each_packet(by: DecodedBy) {
        let _gpu = gpu();
        let track = moving();
        let images = GpuSharedImages::new();
        let _renderer = WgpuRenderer::offscreen(track.size, Arc::clone(&images)).unwrap();
        let device = images.decoding_device().unwrap();
        // All but the length and the kind of the first unit.
        let break_it = |packet: &mut Vec<u8>| packet[5..].fill(0xa5);
        for broken in 0..track.packets.len() {
            let change = (broken, &break_it as _);
            let (_, decoded) = decode(&device, by, &track, change);
            assert!(decoded.is_err(), "{broken}");
        }
    }

    /// A file may say that a picture is shown before one that was already: that one is
    /// missing then, as no other decoder is there to do better.
    #[test]
    fn a_picture_that_comes_too_late_is_left_out() {
        let _gpu = gpu();
        // Of which none is shown before one that came earlier, as it says.
        let track = grays();
        let images = GpuSharedImages::new();
        let _renderer = WgpuRenderer::offscreen(track.size, Arc::clone(&images)).unwrap();
        let device = images.decoding_device().unwrap();
        let config = config(DecodedBy::Software, &track);
        let mut decoder = VideoToolboxDecoders.create(device, &config).unwrap();
        let mut shown = Vec::new();
        for (packet, time) in track.packets.iter().zip([0, 2, 1, 3]) {
            decoder
                .send(packet, Some(Duration::from_millis(time)))
                .unwrap();
            while let Some(picture) = decoder.receive().unwrap() {
                shown.push(picture.wait().unwrap().time.unwrap().as_millis());
            }
        }
        decoder.finish().unwrap();
        while let Some(picture) = decoder.receive().unwrap() {
            shown.push(picture.wait().unwrap().time.unwrap().as_millis());
        }
        assert_eq!(shown, [0, 2, 3]);
    }

    /// Whatever a packet has, each is answered, and in time: a picture, or an error.
    #[test]
    fn a_packet_may_have_anything() {
        let _gpu = gpu();
        let track = moving();
        let images = GpuSharedImages::new();
        let _renderer = WgpuRenderer::offscreen(track.size, Arc::clone(&images)).unwrap();
        let device = images.decoding_device().unwrap();
        // The same each time (Knuth's `MMIX`).
        let mut last = 1_u64;
        let mut random = move |below: usize| {
            last = last
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (last >> 33) as usize % below
        };
        let mut fine = 0;
        for round in 0..100 {
            let at = random(track.packets.len());
            let len = track.packets[at].len();
            let changes: Vec<_> = (0..1 + random(8))
                .map(|_| (random(len), random(256) as u8))
                .collect();
            let cut = (round % 4 == 0).then(|| 1 + random(len));
            let change = |packet: &mut Vec<u8>| {
                for (at, byte) in &changes {
                    packet[*at] = *byte;
                }
                packet.truncate(cut.unwrap_or(len));
            };
            let (pictures, decoded) = decode(&device, DecodedBy::Software, &track, (at, &change));
            assert!(pictures <= track.packets.len());
            fine += usize::from(decoded.is_ok());
        }
        // Else nothing was tried: some do no harm, and most do.
        assert!((1..99).contains(&fine), "{fine}");
    }

    /// There is one of H.264 alone.
    #[test]
    fn the_system_has_no_software_for_vp9() {
        let _gpu = gpu();
        let track = hidden();
        let images = GpuSharedImages::new();
        let _renderer = WgpuRenderer::offscreen(track.size, Arc::clone(&images)).unwrap();
        let device = images.decoding_device().unwrap();
        let by = DecodedBy::Software;
        let made = VideoToolboxDecoders.create(device, &config(by, &track));
        assert!(made.is_err());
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
                let by = DecodedBy::Hardware;
                let (pictures, decoded) = decode(&device, by, &track, (at, &break_it));
                assert_eq!(pictures, at);
                assert!(decoded.is_err(), "{at}");
            }
        }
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
            .create(device.clone(), &config(DecodedBy::Software, &track))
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
        let (pictures, decoded) = decode(&device, DecodedBy::Hardware, &track, (2, &lower));
        assert_eq!(pictures, 2);
        assert!(decoded.is_err());
    }
}
