//! Decodes the renderers' videos through Direct3D 12 (Chromium's
//! `media::D3DVideoDecoder`): each picture is a texture that Viz draws as it
//! is, on the device that Viz draws with.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use gfx::{Rect, Size};
use media_ffmpeg::{D3d12VideoDecoder, UnfinishedVideoFrame, VideoLimits};
use protocol::video_decoder::{DecodedPictureInfo, VideoCodec, VideoDecoderConfig, is_for_gpu};
use protocol::viz::{MAX_TEXTURE_SIZE, MAX_VIDEO_PIXELS};
use viz_platform::windows::{d3d12_device, nv12_texture};

use crate::decoded_pictures::{DecodedPlanes, DecodingDevice};
use crate::gpu_driver_bug_list;
use crate::video_decoders::{
    CantDecode, Decoded, PictureDecoder, PictureDecoderFactory, UnfinishedPicture, time_of,
    timestamp_of,
};

/// Makes the decoders of H.264 that the GPU's driver has.
#[derive(Debug, Default)]
pub struct D3d12VideoDecoders {
    /// Held as one is made. A device makes the half of it that decodes when it
    /// is first asked for it, and tells whoever else asks meanwhile that it has
    /// none (`E_NOINTERFACE`): of two videos that begin together one would be
    /// the CPU's.
    making: Mutex<()>,
}

impl PictureDecoderFactory for D3d12VideoDecoders {
    fn most(&self, gpu: &wgpu::AdapterInfo, codec: VideoCodec) -> usize {
        gpu_driver_bug_list::most_decoders(gpu, codec)
    }

    fn create(
        &self,
        device: DecodingDevice,
        config: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        let codec = match config.codec {
            VideoCodec::H264 => media_ffmpeg::VideoCodec::H264,
            // A picture of VP9 may be made from ones of another size. FFmpeg has
            // the driver make it from what they aren't, and says nothing: the
            // driver is given none before that is kept from it.
            VideoCodec::Vp9 => return Err("the GPU isn't given VP9".into()),
        };
        // What would draw none of its pictures.
        if !device
            .device()
            .features()
            .contains(wgpu::Features::TEXTURE_FORMAT_NV12)
        {
            return Err("the GPU samples no NV12".into());
        }
        let limits = VideoLimits {
            max_side: MAX_TEXTURE_SIZE,
            max_pixels: MAX_VIDEO_PIXELS,
        };
        let raw_device = d3d12_device(device.device())?;
        let making = self.making.lock().unwrap_or_else(PoisonError::into_inner);
        let decoder = D3d12VideoDecoder::new(
            codec,
            &config.extra_data,
            &raw_device,
            limits,
            // Of another size than the file says, the stream may say later.
            |width, height| is_for_gpu(Size::new(width, height)),
        )?;
        drop(making);
        Ok(Box::new(Decoder { decoder, device }))
    }
}

struct Decoder {
    decoder: D3d12VideoDecoder,
    device: DecodingDevice,
}

impl PictureDecoder for Decoder {
    fn send(&mut self, packet: &[u8], time: Option<Duration>) -> Result<(), CantDecode> {
        Ok(self.decoder.send(packet, timestamp_of(time))?)
    }

    fn finish(&mut self) -> Result<(), CantDecode> {
        self.decoder.finish();
        Ok(())
    }

    fn receive(&mut self) -> Result<Option<Box<dyn UnfinishedPicture>>, CantDecode> {
        let Some(frame) = self.decoder.receive()? else {
            return Ok(None);
        };
        let device = self.device.clone();
        Ok(Some(Box::new(Unfinished { frame, device })))
    }
}

struct Unfinished {
    frame: UnfinishedVideoFrame,
    device: DecodingDevice,
}

impl UnfinishedPicture for Unfinished {
    fn wait(self: Box<Self>) -> Result<Decoded, CantDecode> {
        let Self { frame, device } = *self;
        let frame = frame.wait()?;
        let texture = nv12_texture(device.device(), frame.texture())?;
        let visible = frame.visible_rect();
        let colors = frame.color_space();
        let info = DecodedPictureInfo {
            size: Size::new(visible.width, visible.height),
            pixel_aspect: frame.pixel_aspect(),
            matrix: colors.matrix,
            is_full_range: colors.full_range,
        };
        let time = time_of(frame.timestamp());
        let picture = device
            .picture(
                DecodedPlanes::Together(&texture),
                Rect::new(
                    visible.x.try_into()?,
                    visible.y.try_into()?,
                    visible.width,
                    visible.height,
                ),
                frame,
            )
            .ok_or("a picture that Viz doesn't draw")?;
        Ok(Decoded {
            picture,
            time,
            info,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use protocol::BoundedBigBuffer;

    use super::*;
    use crate::video_decoders::MOST_DECODERS;
    use crate::wgpu_renderer::drawing_tests::gpu;
    use crate::{GpuSharedImages, WgpuRenderer};

    /// A driver that goes wrong with one codec alone is known to: Broadwell's, here.
    #[test]
    fn a_driver_is_asked_for_what_it_is_good_at() {
        let mut gpu = wgpu::AdapterInfo::new(wgpu::DeviceType::Other, wgpu::Backend::Dx12);
        (gpu.vendor, gpu.device) = (0x8086, 0x1616);
        let decoders = D3d12VideoDecoders::default();
        assert_eq!(decoders.most(&gpu, VideoCodec::Vp9), 0);
        assert_eq!(decoders.most(&gpu, VideoCodec::H264), MOST_DECODERS);
    }

    /// The GPU is given no VP9, whatever a renderer says.
    #[test]
    fn there_are_no_decoders_of_vp9() {
        let _gpu = gpu();
        let size = Size::new(640, 360);
        let images = GpuSharedImages::new();
        let _renderer = WgpuRenderer::offscreen(size, Arc::clone(&images)).unwrap();
        let config = VideoDecoderConfig {
            codec: VideoCodec::Vp9,
            extra_data: BoundedBigBuffer::default(),
            size,
        };
        let device = images.decoding_device().unwrap();
        let made = D3d12VideoDecoders::default().create(device, &config);
        let why = made.err().expect("none").to_string();
        assert_eq!(why, "the GPU isn't given VP9");
    }

    /// Videos that begin at the same moment are all decoded by the GPU, or none
    /// is, where it decodes none. Nothing is decoded here.
    #[test]
    fn decoders_are_made_at_once() {
        let _gpu = gpu();
        let size = Size::new(640, 360);
        let images = GpuSharedImages::new();
        let _renderer = WgpuRenderer::offscreen(size, Arc::clone(&images)).unwrap();
        let device = images.decoding_device().unwrap();
        let config = VideoDecoderConfig {
            codec: VideoCodec::H264,
            extra_data: BoundedBigBuffer::try_copy_from_slice(&[]).unwrap(),
            size,
        };
        let decoders = D3d12VideoDecoders::default();
        let all_there = Barrier::new(MOST_DECODERS);
        let made: Vec<bool> = std::thread::scope(|scope| {
            let make = || {
                let device = device.clone();
                all_there.wait();
                decoders.create(device, &config).is_ok()
            };
            let threads: Vec<_> = (0..MOST_DECODERS).map(|_| scope.spawn(make)).collect();
            let joined = threads.into_iter().map(|thread| thread.join().unwrap());
            joined.collect()
        });
        assert!(made.iter().all(|is_made| *is_made == made[0]), "{made:?}");
    }
}
