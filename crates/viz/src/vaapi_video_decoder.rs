//! Decodes the renderers' videos through VA-API (Chromium's
//! `media::VaapiVideoDecoder`): each picture is in memory of the GPU's that Viz draws
//! as it is.

use std::sync::Arc;
use std::time::Duration;

use gfx::{Rect, Size};
use media_ffmpeg::{Dmabuf, UnfinishedVideoFrame, VaDisplay, VaapiVideoDecoder, VideoLimits};
use protocol::video_decoder::{DecodedPictureInfo, VideoDecoderConfig, is_for_gpu};
use protocol::viz::{MAX_TEXTURE_SIZE, MAX_VIDEO_PIXELS, chroma_size};
use viz_platform::linux::{DmabufPlane, PlaneMemory, open_render_node, plane_texture};

use crate::decoded_pictures::{DecodedPlanes, DecodingDevice};
use crate::video_decoders::{
    CantDecode, Decoded, PictureDecoder, PictureDecoderFactory, UnfinishedPicture, ffmpeg_codec,
    time_of, timestamp_of, why_not_sent,
};

/// Makes the decoders of H.264 and VP9 that the GPU's driver has.
#[derive(Debug)]
pub struct VaapiVideoDecoders {
    display: Arc<VaDisplay>,
}

impl VaapiVideoDecoders {
    /// Those of `gpu`, which Viz draws on: another's pictures would be far from it, if
    /// it could read them at all. It loads the driver, from files that a sandbox has
    /// none of.
    pub fn open(gpu: &wgpu::AdapterInfo) -> Result<Self, CantDecode> {
        let render_node = open_render_node(&gpu.device_pci_bus_id)?;
        let display = VaDisplay::open(render_node)?;
        Ok(Self { display })
    }
}

impl PictureDecoderFactory for VaapiVideoDecoders {
    fn create(
        &self,
        device: DecodingDevice,
        config: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        let limits = VideoLimits {
            max_side: MAX_TEXTURE_SIZE,
            max_pixels: MAX_VIDEO_PIXELS,
        };
        let decoder = VaapiVideoDecoder::new(
            ffmpeg_codec(config.codec),
            &config.extra_data,
            &self.display,
            limits,
            // Of another size than the file says, the stream may say later.
            |width, height| is_for_gpu(Size::new(width, height)),
        )?;
        Ok(Box::new(Decoder { decoder, device }))
    }
}

struct Decoder {
    decoder: VaapiVideoDecoder,
    device: DecodingDevice,
}

impl PictureDecoder for Decoder {
    fn send(&mut self, packet: &[u8], time: Option<Duration>) -> Result<(), CantDecode> {
        let sent = self.decoder.send(packet, timestamp_of(time));
        sent.map_err(why_not_sent)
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
        let (frame, memory) = frame.wait()?;
        let texture = |format, size, plane: Dmabuf| {
            let memory = PlaneMemory {
                dmabuf: plane.fd,
                modifier: plane.modifier,
                plane: DmabufPlane {
                    offset: plane.offset,
                    stride: plane.stride,
                },
            };
            plane_texture(device.device(), format, size, memory)
        };
        let coded_size = Size::new(memory.width, memory.height);
        let y = texture(wgpu::TextureFormat::R8Unorm, coded_size, memory.y)?;
        let halved = chroma_size(coded_size);
        let uv = texture(wgpu::TextureFormat::Rg8Unorm, halved, memory.uv)?;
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
                DecodedPlanes::Apart { y: &y, uv: &uv },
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
    use super::*;

    /// One that isn't on the PCI bus, such as a CPU that draws, or that wgpu doesn't
    /// know the place of: no other's driver is taken for its.
    #[test]
    fn a_gpu_that_is_nowhere_has_no_decoders() {
        let mut gpu = wgpu::AdapterInfo::new(wgpu::DeviceType::Cpu, wgpu::Backend::Vulkan);
        assert!(VaapiVideoDecoders::open(&gpu).is_err());
        gpu.device_pci_bus_id = "ffff:ff:1f.7".to_owned();
        assert!(VaapiVideoDecoders::open(&gpu).is_err());
    }
}
