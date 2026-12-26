//! Decodes the renderers' videos through VA-API (Chromium's
//! `media::VaapiVideoDecoder`): each picture is in memory of the GPU's that Viz draws
//! as it is.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gfx::{Rect, Size};
use media_ffmpeg::{Dmabuf, UnfinishedVideoFrame, VaDisplay, VaapiVideoDecoder, VideoLimits};
use protocol::video_decoder::{DecodedPictureInfo, VideoCodec, VideoDecoderConfig, is_for_gpu};
use protocol::viz::{MAX_TEXTURE_SIZE, MAX_VIDEO_PIXELS, chroma_size};
use viz_platform::linux::{DmabufPlane, PlaneMemory, open_render_node, plane_texture};

use crate::decoded_pictures::{DecodedPlanes, DecodingDevice};
use crate::gpu_driver_bug_list::{has_no_good_vaapi_driver, vaapi_driver_goes_wrong};
use crate::video_decoders::{
    CantDecode, Decoded, MOST_DECODERS, PictureDecoder, PictureDecoderFactory, UnfinishedPicture,
    ffmpeg_codec, time_of, timestamp_of, why_not_sent,
};

/// Makes the decoders of H.264 and VP9 that the GPU's driver has.
#[derive(Debug, Default)]
pub struct VaapiVideoDecoders {
    /// The driver, once it is [opened](PictureDecoderFactory::open), if it is any
    /// good. It is on `CrGpuMain`, and what is made of it on the decoders' threads.
    driver: OnceLock<Driver>,
}

#[derive(Debug)]
struct Driver {
    display: Arc<VaDisplay>,
    /// The PCI address of its GPU.
    gpu: String,
}

/// The driver of `gpu`, or why nothing is decoded by it. It is of the GPU that Viz
/// draws on alone: another's pictures would be far from it, if it could read them at
/// all.
fn open_display(gpu: &wgpu::AdapterInfo) -> Result<Arc<VaDisplay>, CantDecode> {
    if has_no_good_vaapi_driver(gpu) {
        return Err("none of this GPU's drivers is known to decode well".into());
    }
    let render_node = open_render_node(&gpu.device_pci_bus_id)?;
    let display = VaDisplay::open(render_node)?;
    if vaapi_driver_goes_wrong(display.name()) {
        return Err(format!("{} is known to go wrong", display.name()).into());
    }
    Ok(display)
}

impl PictureDecoderFactory for VaapiVideoDecoders {
    fn most(&self, gpu: &wgpu::AdapterInfo, codec: VideoCodec) -> usize {
        let decodes = self.driver.get().is_some_and(|driver| {
            // Viz may have made its device again, on another.
            driver.gpu == gpu.device_pci_bus_id && driver.display.decodes(ffmpeg_codec(codec))
        });
        if decodes { MOST_DECODERS } else { 0 }
    }

    fn has_driver_to_open(&self) -> bool {
        true
    }

    fn open(&self, gpu: &wgpu::AdapterInfo) {
        let _span = trace_event::trace_event!("VaapiVideoDecoders::open");
        match open_display(gpu) {
            Ok(display) => {
                let codecs: Vec<_> = [VideoCodec::H264, VideoCodec::Vp9]
                    .into_iter()
                    .filter(|codec| display.decodes(ffmpeg_codec(*codec)))
                    .collect();
                let name = display.name();
                tracing::info!("viz: the GPU decodes {codecs:?}, by {name}");
                let gpu = gpu.device_pci_bus_id.clone();
                if self.driver.set(Driver { display, gpu }).is_err() {
                    tracing::warn!("viz: the driver that decodes is opened already");
                }
            }
            Err(why) => tracing::info!(%why, "viz: the GPU decodes no videos"),
        }
    }

    fn create(
        &self,
        device: DecodingDevice,
        config: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        let driver = self.driver.get().ok_or("the GPU decodes no videos")?;
        let limits = VideoLimits {
            max_side: MAX_TEXTURE_SIZE,
            max_pixels: MAX_VIDEO_PIXELS,
        };
        let decoder = VaapiVideoDecoder::new(
            ffmpeg_codec(config.codec),
            &config.extra_data,
            &driver.display,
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
        for nowhere in ["", "ffff:ff:1f.7"] {
            gpu.device_pci_bus_id = nowhere.to_owned();
            assert!(open_display(&gpu).is_err());
            let decoders = VaapiVideoDecoders::default();
            decoders.open(&gpu);
            assert_eq!(decoders.most(&gpu, VideoCodec::Vp9), 0, "{nowhere:?}");
        }
    }

    /// Its driver isn't looked for: of a GPU that isn't there, that is another error.
    #[test]
    fn a_gpu_with_no_good_driver_has_none_loaded() {
        let mut gpu = wgpu::AdapterInfo::new(wgpu::DeviceType::Other, wgpu::Backend::Vulkan);
        gpu.device_pci_bus_id = "ffff:ff:1f.7".to_owned();
        let why = |gpu: &wgpu::AdapterInfo| open_display(gpu).unwrap_err().to_string();
        let isnt_there = why(&gpu);
        gpu.vendor = 0x10de;
        assert_ne!(why(&gpu), isnt_there);
    }
}
