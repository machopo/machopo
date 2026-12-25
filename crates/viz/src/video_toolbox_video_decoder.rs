//! Decodes the renderers' videos through VideoToolbox (Chromium's
//! `media::VideoToolboxVideoDecoder`): each picture is memory of the system's that
//! Viz draws as it is. What a page wrote is taken apart in a process of the
//! system's; here only what is needed to ask for that is read of it
//! ([`crate::h264_stream`]).

use std::rc::Rc;
use std::time::Duration;

use gfx::Size;
use media_base::h264::Sps;
use protocol::video_decoder::{DecodedPictureInfo, VideoCodec, VideoDecoderConfig};
use viz_platform::macos::{DecompressionSession, UnfinishedImage, VideoFormat};

use crate::decoded_pictures::{DecodedPlanes, DecodingDevice};
use crate::h264_stream::{H264Stream, Step};
use crate::video_decoders::{
    CantDecode, Decoded, PictureDecoder, PictureDecoderFactory, UnfinishedPicture,
};
use crate::video_toolbox_output_queue::OutputQueue;

/// A picture that isn't there after so long never will be: the process that
/// decodes has gone. The client waits as long for one.
const NEVER: Duration = Duration::from_secs(10);

/// Makes the decoders of H.264 that the system has in hardware.
#[derive(Debug, Default)]
pub struct VideoToolboxDecoders;

impl PictureDecoderFactory for VideoToolboxDecoders {
    fn create(
        &self,
        device: DecodingDevice,
        config: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        match config.codec {
            VideoCodec::H264 => {}
            VideoCodec::Vp9 => return Err("VideoToolbox isn't given VP9".into()),
        }
        Ok(Box::new(Decoder {
            stream: H264Stream::new(&config.extra_data)?,
            session: None,
            pictures: OutputQueue::default(),
            device,
        }))
    }
}

struct Decoder {
    stream: H264Stream,
    /// None before the first packet. The pictures that it is still at have it too: as
    /// the stream goes on in another size, another takes its place before they are there.
    /// The system doesn't say what becomes of them if theirs is gone (macOS 26 waits for
    /// them).
    session: Option<Rc<DecompressionSession>>,
    pictures: OutputQueue<Unfinished>,
    device: DecodingDevice,
}

impl PictureDecoder for Decoder {
    fn send(&mut self, packet: &[u8], time: Option<Duration>) -> Result<(), CantDecode> {
        let Step::Decode { sps, record } = self.stream.next(packet, time)? else {
            return Ok(());
        };
        if let Some(record) = record {
            self.session = Some(Rc::new(DecompressionSession::new(&VideoFormat {
                avcc: &record,
                coded_size: sps.coded_size,
                is_full_range: sps.is_full_range,
            })?));
        }
        let session = self.session.as_ref().ok_or("nothing to decode by")?;
        let image = session.decode(packet)?;
        // One that isn't shown is only there for others to be made from it.
        if let Some(time) = time {
            let picture = Unfinished {
                image,
                _session: Rc::clone(session),
                time,
                sps,
                device: self.device.clone(),
            };
            self.pictures.push(time, picture, sps.reorder_depth);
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
    sps: Sps,
    device: DecodingDevice,
}

impl UnfinishedPicture for Unfinished {
    fn wait(self: Box<Self>) -> Result<Decoded, CantDecode> {
        let Self {
            image,
            time,
            sps,
            device,
            _session,
        } = *self;
        let image = image.wait(NEVER)?;
        let [y, uv] = image.textures(device.device())?;
        let planes = DecodedPlanes::Apart { y: &y, uv: &uv };
        let picture = device
            .picture(planes, sps.visible_rect, image)
            .ok_or("a picture that Viz doesn't draw")?;
        Ok(Decoded {
            picture,
            time: Some(time),
            info: DecodedPictureInfo {
                size: Size::new(sps.visible_rect.width, sps.visible_rect.height),
                pixel_aspect: sps.pixel_aspect,
                matrix: sps.matrix,
                is_full_range: sps.is_full_range,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use protocol::BoundedBigBuffer;

    use super::*;
    use crate::test_decoder::{Track, moving};
    use crate::wgpu_renderer::drawing_tests::gpu;
    use crate::{GpuSharedImages, WgpuRenderer};

    fn config(track: &Track) -> VideoDecoderConfig {
        VideoDecoderConfig {
            codec: track.codec,
            extra_data: BoundedBigBuffer::try_copy_from_slice(track.extra_data).unwrap(),
            size: track.size,
        }
    }

    /// VideoToolbox is given no VP9, whatever a renderer says.
    #[test]
    fn there_are_no_decoders_of_vp9() {
        let _gpu = gpu();
        let config = VideoDecoderConfig {
            codec: VideoCodec::Vp9,
            ..config(&moving())
        };
        let images = GpuSharedImages::new();
        let _renderer = WgpuRenderer::offscreen(config.size, Arc::clone(&images)).unwrap();
        let device = images.decoding_device().unwrap();
        let made = VideoToolboxDecoders.create(device, &config);
        let why = made.err().expect("none").to_string();
        assert_eq!(why, "VideoToolbox isn't given VP9");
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
        for broken in 0..track.packets.len() {
            let mut decoder = VideoToolboxDecoders
                .create(device.clone(), &config(&track))
                .unwrap();
            let started = Instant::now();
            let mut decode = || -> Result<(), CantDecode> {
                for (at, packet) in track.packets.iter().enumerate() {
                    let mut packet = packet.to_vec();
                    if at == broken {
                        // All but the length and the kind of the first unit.
                        packet[5..].fill(0xa5);
                    }
                    decoder.send(&packet, Some(Duration::from_millis(at as u64)))?;
                    while let Some(picture) = decoder.receive()? {
                        picture.wait()?;
                    }
                }
                decoder.finish()?;
                while let Some(picture) = decoder.receive()? {
                    picture.wait()?;
                }
                Ok(())
            };
            assert!(decode().is_err(), "{broken}");
            assert!(started.elapsed() < NEVER, "{broken}");
        }
    }
}
