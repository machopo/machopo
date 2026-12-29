//! What decodes the renderers' videos on Windows' GPUs (Chromium's
//! `media::D3DVideoDecoder`, which has either API for all).

use std::sync::{Arc, OnceLock};

use media_platform::D3d11Device;
use protocol::video_decoder::{VideoCodec, VideoDecoderConfig};
use viz_platform::windows::d3d12_device;

use crate::d3d12_video_decoder::D3d12VideoDecoders;
use crate::decoded_pictures::DecodingDevice;
use crate::video_decoders::{CantDecode, PictureDecoder, PictureDecoderFactory};
use crate::{gpu_driver_bug_list, media_foundation_video_decoder};

/// Makes the decoders that the GPU's driver has: of VP9 on the device that Viz draws with,
/// and of H.264, which the system takes apart, on one beside it.
#[derive(Default)]
pub struct D3dVideoDecoders {
    vp9: D3d12VideoDecoders,
    /// Once it is [opened](PictureDecoderFactory::open), if it is there.
    h264: OnceLock<Arc<D3d11Device>>,
}

/// What draws none of the decoders' pictures is an error.
fn draws_nv12(device: &DecodingDevice) -> Result<(), &'static str> {
    let features = device.device().features();
    let draws = features.contains(wgpu::Features::TEXTURE_FORMAT_NV12);
    draws.then_some(()).ok_or("the GPU samples no NV12")
}

/// The device that H.264 is decoded on beside `device`, or why there is none.
fn open_beside(device: &DecodingDevice) -> Result<D3d11Device, CantDecode> {
    let gpu = device.adapter_info();
    if gpu_driver_bug_list::most_decoders(&gpu, VideoCodec::H264) == 0 {
        return Err("its driver is known to go wrong".into());
    }
    draws_nv12(device)?;
    Ok(D3d11Device::open(&d3d12_device(device.device())?)?)
}

impl PictureDecoderFactory for D3dVideoDecoders {
    fn most(&self, gpu: &wgpu::AdapterInfo, codec: VideoCodec) -> usize {
        let most = gpu_driver_bug_list::most_decoders(gpu, codec);
        match codec {
            VideoCodec::H264 if self.h264.get().is_none() => 0,
            VideoCodec::H264 => most.min(media_foundation_video_decoder::MOST_AT_ONCE),
            VideoCodec::Vp9 => most,
        }
    }

    fn has_driver_to_open(&self) -> bool {
        true
    }

    fn open(&self, device: &DecodingDevice) {
        let _span = trace_event::trace_event!("D3dVideoDecoders::open");
        match open_beside(device) {
            Ok(opened) => {
                if self.h264.set(Arc::new(opened)).is_err() {
                    tracing::warn!("viz: the device that decodes H.264 is made already");
                }
            }
            Err(why) => tracing::info!(%why, "viz: the GPU decodes no H.264"),
        }
    }

    fn d3d11_device(&self) -> Option<Arc<D3d11Device>> {
        self.h264.get().cloned()
    }

    fn is_lost(&self) -> bool {
        self.h264.get().is_some_and(|device| device.is_lost())
    }

    fn create(
        &self,
        device: DecodingDevice,
        config: &VideoDecoderConfig,
    ) -> Result<Box<dyn PictureDecoder>, CantDecode> {
        draws_nv12(&device)?;
        match config.codec {
            VideoCodec::H264 => {
                let system = self.h264.get().ok_or("the GPU decodes no H.264")?;
                media_foundation_video_decoder::create(system, device, &config.extra_data)
            }
            VideoCodec::Vp9 => self.vp9.create(device),
        }
    }
}

#[cfg(test)]
mod tests {
    use gfx::Size;

    use super::*;
    use crate::video_decoders::MOST_DECODERS;
    use crate::wgpu_renderer::drawing_tests::gpu;
    use crate::{GpuSharedImages, WgpuRenderer};

    /// A driver that goes wrong with one codec alone is known to: Broadwell's, here. Of
    /// H.264 there is nothing before there is its device, and fewer than of others after.
    /// Nothing is decoded here.
    #[test]
    fn a_driver_is_asked_for_what_it_is_good_at() {
        let gpu_info = |vendor, device| {
            let mut gpu = wgpu::AdapterInfo::new(wgpu::DeviceType::Other, wgpu::Backend::Dx12);
            (gpu.vendor, gpu.device) = (vendor, device);
            gpu
        };
        let (broadwell, ivy_bridge) = (gpu_info(0x8086, 0x1616), gpu_info(0x8086, 0x0166));
        let decoders = D3dVideoDecoders::default();
        assert_eq!(decoders.most(&broadwell, VideoCodec::Vp9), 0);
        assert_eq!(decoders.most(&broadwell, VideoCodec::H264), 0);
        assert_eq!(
            decoders.most(&gpu_info(1, 1), VideoCodec::Vp9),
            MOST_DECODERS
        );

        let _gpu = gpu();
        let images = GpuSharedImages::new();
        let _renderer = WgpuRenderer::offscreen(Size::new(8, 8), Arc::clone(&images)).unwrap();
        let device = images.decoding_device().unwrap();
        decoders.open(&device);
        assert!(!decoders.is_lost());
        // Where a GPU draws that decodes; the CPU's own device doesn't.
        let is_there = decoders.h264.get().is_some();
        assert_eq!(decoders.d3d11_device().is_some(), is_there);
        assert!(!is_there || device.adapter_info().device_type != wgpu::DeviceType::Cpu);
        let most = |gpu| decoders.most(gpu, VideoCodec::H264);
        assert_eq!(most(&broadwell), if is_there { 8 } else { 0 });
        assert_eq!(most(&ivy_bridge), 0);
        assert_eq!(decoders.most(&broadwell, VideoCodec::Vp9), 0);
    }
}
