//! Decodes the renderers' videos through VA-API (Chromium's
//! `media::VaapiVideoDecoder`): each picture is in memory of the GPU's that Viz draws
//! as it is.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gfx::{Rect, Size};
use media_ffmpeg::{
    Dmabuf, Nv12Memory, SurfaceId, UnfinishedVideoFrame, VaDisplay, VaapiVideoDecoder, VideoLimits,
};
use protocol::video_decoder::{DecodedPictureInfo, VideoCodec, VideoDecoderConfig, is_for_gpu};
use protocol::viz::{MAX_TEXTURE_SIZE, MAX_VIDEO_PIXELS, chroma_size};
use viz_platform::linux::{DmabufPlane, ImportedPlane, PlaneMemory, open_render_node};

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

impl VaapiVideoDecoders {
    /// Opens the driver of `gpu`.
    fn open_of(&self, gpu: &wgpu::AdapterInfo) {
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

    fn open(&self, device: &DecodingDevice) {
        self.open_of(&device.adapter_info());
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
        Ok(Box::new(Decoder {
            decoder,
            device,
            surfaces: OfSurfaces::default(),
        }))
    }
}

struct Decoder {
    decoder: VaapiVideoDecoder,
    device: DecodingDevice,
    surfaces: OfSurfaces<Planes>,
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
        Ok(Some(Box::new(Unfinished {
            planes: self.surfaces.of(frame.surface()),
            frame,
            device: self.device.clone(),
        })))
    }
}

/// What there is one of for each surface that a decoder decodes to, made as the first
/// picture in it is waited for. Chromium has as much of each frame of its decoders'
/// (`MailboxVideoFrameConverter::shared_images_`).
struct OfSurfaces<T> {
    /// The pool that they are of. What is of another before it is let go of, with its
    /// memory: its surfaces aren't decoded to again, and their numbers are others' now.
    pool: Option<u64>,
    /// Shared with the pictures that aren't waited for yet, on the same thread: those
    /// may outlive the decoder, and the pool.
    made: HashMap<u32, Rc<OnceCell<T>>>,
}

impl<T> Default for OfSurfaces<T> {
    fn default() -> Self {
        Self {
            pool: None,
            made: HashMap::new(),
        }
    }
}

impl<T> OfSurfaces<T> {
    fn of(&mut self, SurfaceId { pool, surface }: SurfaceId) -> Rc<OnceCell<T>> {
        if self.pool.replace(pool) != Some(pool) {
            self.made.clear();
        }
        Rc::clone(self.made.entry(surface).or_default())
    }
}

/// `OnceCell::get_or_try_init`, which isn't stable yet.
fn get_or_try_init<T>(
    cell: &OnceCell<T>,
    make: impl FnOnce() -> Result<T, CantDecode>,
) -> Result<&T, CantDecode> {
    if let Some(made) = cell.get() {
        return Ok(made);
    }
    let made = make()?;
    Ok(cell.get_or_init(|| made))
}

/// The planes of a surface.
struct Planes {
    y: ImportedPlane,
    uv: ImportedPlane,
}

impl Planes {
    fn import(device: &wgpu::Device, memory: Nv12Memory) -> Result<Self, CantDecode> {
        let plane = |format, size, plane: Dmabuf| {
            let memory = PlaneMemory {
                dmabuf: plane.fd,
                modifier: plane.modifier,
                plane: DmabufPlane {
                    offset: plane.offset,
                    stride: plane.stride,
                },
            };
            ImportedPlane::new(device, format, size, memory)
        };
        let size = Size::new(memory.width, memory.height);
        Ok(Self {
            y: plane(wgpu::TextureFormat::R8Unorm, size, memory.y)?,
            uv: plane(wgpu::TextureFormat::Rg8Unorm, chroma_size(size), memory.uv)?,
        })
    }
}

struct Unfinished {
    frame: UnfinishedVideoFrame,
    planes: Rc<OnceCell<Planes>>,
    device: DecodingDevice,
}

impl UnfinishedPicture for Unfinished {
    fn wait(self: Box<Self>) -> Result<Decoded, CantDecode> {
        let Self {
            frame,
            planes,
            device,
        } = *self;
        let (frame, memory) = frame.wait()?;
        let planes = get_or_try_init(&planes, || Planes::import(device.device(), memory))?;
        let (y, uv) = (planes.y.texture()?, planes.uv.texture()?);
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

    /// What is made of a surface is there for each picture in it, till the decoder goes on
    /// in another pool: what has the same number there is another surface.
    #[test]
    fn what_is_of_a_surface_is_made_once() {
        let mut surfaces = OfSurfaces::default();
        let id = |pool, surface| SurfaceId { pool, surface };
        let first = surfaces.of(id(0, 7));
        // Two pictures may be waited for in turn before either is.
        assert!(Rc::ptr_eq(&first, &surfaces.of(id(0, 7))));
        assert!(get_or_try_init(&first, || Err("not yet".into())).is_err());
        assert_eq!(get_or_try_init(&first, || Ok("made")).unwrap(), &"made");
        assert_eq!(get_or_try_init(&first, || panic!()).unwrap(), &"made");
        assert_eq!(surfaces.of(id(0, 8)).get(), None);
        assert_eq!(surfaces.of(id(0, 7)).get(), Some(&"made"));

        let there = Rc::downgrade(&first);
        assert_eq!(surfaces.of(id(1, 8)).get(), None);
        assert_eq!(first.get(), Some(&"made"), "a picture still has it");
        drop(first);
        assert_eq!(there.strong_count(), 0, "the last of its pool");
        assert_eq!(surfaces.of(id(1, 7)).get(), None);
    }

    /// One that isn't on the PCI bus, such as a CPU that draws, or that wgpu doesn't
    /// know the place of: no other's driver is taken for its.
    #[test]
    fn a_gpu_that_is_nowhere_has_no_decoders() {
        let mut gpu = wgpu::AdapterInfo::new(wgpu::DeviceType::Cpu, wgpu::Backend::Vulkan);
        for nowhere in ["", "ffff:ff:1f.7"] {
            gpu.device_pci_bus_id = nowhere.to_owned();
            assert!(open_display(&gpu).is_err());
            let decoders = VaapiVideoDecoders::default();
            decoders.open_of(&gpu);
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
