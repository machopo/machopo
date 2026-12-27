//! Decodes the renderers' videos through VA-API (Chromium's
//! `media::VaapiVideoDecoder`): each picture is in memory of the GPU's that Viz draws
//! as it is. VP9 is taken apart by our own FFmpeg, and H.264 by the one that is installed.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gfx::{Rect, Size};
use media_ffmpeg::{
    Dmabuf, Nv12Memory, UnfinishedVideoFrame, VaDisplay, VaapiH264Decoder, VaapiH264Frame,
    VaapiVideoDecoder, VideoLimits,
};
use protocol::video_decoder::{
    DecodedPictureInfo, MAX_PICTURES_HELD, VideoCodec, VideoDecoderConfig, is_for_gpu,
};
use protocol::viz::{MAX_TEXTURE_SIZE, MAX_VIDEO_PIXELS, chroma_size};
use viz_platform::linux::{DmabufPlane, ImportedPlane, PlaneMemory, open_render_node};

use crate::decoded_pictures::{DecodedPicture, DecodedPlanes, DecodingDevice};
use crate::gpu_driver_bug_list::{has_no_good_vaapi_driver, vaapi_driver_goes_wrong};
use crate::h264_pictures::{self, Numbered, NumbersPictures};
use crate::video_decoders::{
    CantDecode, Decoded, MOST_DECODERS, MOST_UNFINISHED, PictureDecoder, PictureDecoderFactory,
    UnfinishedPicture, time_of, timestamp_of, why_not_sent,
};

/// How many pictures are kept of a decoder at the most: by its client, and those that the
/// GPU may be at, one more of which is there before the first is waited for.
const MOST_KEPT: usize = MAX_PICTURES_HELD + MOST_UNFINISHED + 1;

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

impl Driver {
    /// Whether it has a decoder of `codec`, and there is what takes that apart for it.
    fn decodes(&self, codec: VideoCodec) -> bool {
        match codec {
            VideoCodec::H264 => VaapiH264Decoder::is_there(&self.display),
            VideoCodec::Vp9 => self.display.decodes(media_ffmpeg::VideoCodec::Vp9),
        }
    }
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
                let gpu = gpu.device_pci_bus_id.clone();
                let driver = Driver { display, gpu };
                // It finds the installed FFmpeg too, if the driver has H.264: that opens
                // files, as the driver did.
                let codecs: Vec<_> = [VideoCodec::H264, VideoCodec::Vp9]
                    .into_iter()
                    .filter(|codec| driver.decodes(*codec))
                    .collect();
                let name = driver.display.name();
                tracing::info!("viz: the GPU decodes {codecs:?}, by {name}");
                if self.driver.set(driver).is_err() {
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
            driver.gpu == gpu.device_pci_bus_id && driver.decodes(codec)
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
        if config.codec == VideoCodec::H264 {
            // What it is made for is only known with the first packet.
            if !driver.decodes(config.codec) {
                return Err("no decoder of H.264 is installed".into());
            }
            let display = Arc::clone(&driver.display);
            let make = move |_| {
                let decoder = VaapiH264Decoder::new(&display, MAX_VIDEO_PIXELS, MOST_KEPT)?;
                Ok(H264Decoder {
                    decoder,
                    surfaces: OfSurfaces::default(),
                })
            };
            return h264_pictures::decoder(&config.extra_data, device, make);
        }
        let limits = VideoLimits {
            max_side: MAX_TEXTURE_SIZE,
            max_pixels: MAX_VIDEO_PIXELS,
        };
        let decoder = VaapiVideoDecoder::new(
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

/// Of VP9: one ends where the pictures are of another size.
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

/// One of H.264, whose pictures are of one size.
struct H264Decoder {
    decoder: VaapiH264Decoder,
    surfaces: OfSurfaces<Planes>,
}

struct H264Picture {
    frame: VaapiH264Frame,
    planes: Rc<OnceCell<Planes>>,
}

impl NumbersPictures for H264Decoder {
    type Picture = H264Picture;

    fn send(&mut self, packet: &[u8], number: i64) -> Result<(), CantDecode> {
        Ok(self.decoder.send(packet, number)?)
    }

    fn receive(&mut self) -> Result<Option<H264Picture>, CantDecode> {
        let frame = self.decoder.receive()?;
        Ok(frame.map(|frame| H264Picture {
            planes: self.surfaces.of(frame.surface()),
            frame,
        }))
    }

    fn finish(&mut self) -> Result<(), CantDecode> {
        self.decoder.finish();
        Ok(())
    }
}

impl Numbered for H264Picture {
    fn number(&self) -> i64 {
        self.frame.number()
    }

    fn size(&self) -> Size {
        Size::new(self.frame.width(), self.frame.height())
    }

    fn wait(self, device: &DecodingDevice, visible: Rect) -> Result<DecodedPicture, CantDecode> {
        let memory = self.frame.wait()?;
        picture(device, &self.planes, memory, visible, self.frame)
    }
}

/// What there is one of for each surface that a decoder decodes to, by the surface's
/// number, made as the first picture in it is waited for. Chromium has as much of each
/// frame of its decoders' (`MailboxVideoFrameConverter::shared_images_`).
///
/// Shared with the pictures that aren't waited for yet, on the same thread: those may
/// outlive the decoder.
struct OfSurfaces<T>(HashMap<u32, Rc<OnceCell<T>>>);

impl<T> Default for OfSurfaces<T> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<T> OfSurfaces<T> {
    fn of(&mut self, surface: u32) -> Rc<OnceCell<T>> {
        Rc::clone(self.0.entry(surface).or_default())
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

/// What is `visible` of a picture in `memory`, whose surface has the `planes`, for as long
/// as it has its `frame`.
fn picture(
    device: &DecodingDevice,
    planes: &OnceCell<Planes>,
    memory: Nv12Memory,
    visible: Rect,
    frame: impl Send + Sync + 'static,
) -> Result<DecodedPicture, CantDecode> {
    let planes = get_or_try_init(planes, || Planes::import(device.device(), memory))?;
    let (y, uv) = (planes.y.texture()?, planes.uv.texture()?);
    let planes = DecodedPlanes::Apart { y: &y, uv: &uv };
    let picture = device.picture(planes, visible, frame);
    picture.ok_or_else(|| "a picture that Viz doesn't draw".into())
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
        let visible = frame.visible_rect();
        let colors = frame.color_space();
        let info = DecodedPictureInfo {
            size: Size::new(visible.width, visible.height),
            pixel_aspect: frame.pixel_aspect(),
            matrix: colors.matrix,
            is_full_range: colors.full_range,
        };
        let time = time_of(frame.timestamp());
        let rect = Rect::new(
            visible.x.try_into()?,
            visible.y.try_into()?,
            visible.width,
            visible.height,
        );
        let picture = picture(&device, &planes, memory, rect, frame)?;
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

    /// What is made of a surface is there for each picture in it, and as long as the last.
    #[test]
    fn what_is_of_a_surface_is_made_once() {
        let mut surfaces = OfSurfaces::default();
        let first = surfaces.of(7);
        // Two pictures may be waited for in turn before either is.
        assert!(Rc::ptr_eq(&first, &surfaces.of(7)));
        assert!(get_or_try_init(&first, || Err("not yet".into())).is_err());
        assert_eq!(get_or_try_init(&first, || Ok("made")).unwrap(), &"made");
        assert_eq!(get_or_try_init(&first, || panic!()).unwrap(), &"made");
        assert_eq!(surfaces.of(8).get(), None);
        assert_eq!(surfaces.of(7).get(), Some(&"made"));

        let there = Rc::downgrade(&first);
        drop(surfaces);
        assert_eq!(first.get(), Some(&"made"), "a picture still has it");
        drop(first);
        assert_eq!(there.strong_count(), 0);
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
