//! The pictures a video's decoder in Viz's process leaves on the GPU, on
//! the device Viz draws with (Chromium's `D3DImageBacking` of a decoder's
//! picture buffer). Viz draws the decoder's own textures, with no copy, and
//! lets the decoder have each again once the GPU has read it for the last
//! time.
//!
//! A decoder adds a picture before its client hears that there is one
//! ([`GpuSharedImages::add_decoded_picture`]); the client makes it a shared
//! image of its own, for its video to show
//! (`CompositorFrameSinkMsg::CreateDecodedImage`), and from then on it is as
//! one whose pixels came with it.

use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use base::memory_dump::{Counted, Kind};
use gfx::{Rect, Size};
use protocol::viz::{ChildProcessId, DecodedPictureId, YuvColorSpace, chroma_size, is_video_size};

use crate::display::SharedImageHandle;
use crate::gpu_context::GpuContext;
use crate::picture_reader::{HeldPicture, PictureToRead};
use crate::video::{PictureArea, PlaneConfig, VideoPicture};
use crate::video_decoders::Decoder;
use crate::wgpu_renderer::{GpuSharedImages, VideoImageBacking, VideoTextures};

/// The planes a GPU's decoder leaves a picture in: Y, and U and V side by
/// side in one half as wide and as high, a byte each (NV12).
#[derive(Clone, Copy, Debug)]
pub enum DecodedPlanes<'a> {
    /// Both in a texture of [`wgpu::TextureFormat::NV12`]: Direct3D's
    /// decoders write into one.
    Together(&'a wgpu::Texture),
    /// A texture each, of `R8Unorm` and of `Rg8Unorm`: where the graphics
    /// API, or wgpu for it, has none for both.
    Apart {
        y: &'a wgpu::Texture,
        uv: &'a wgpu::Texture,
    },
}

/// The size of `texture`, if it is of `format` and one plane's, or one
/// picture's, to sample.
fn size_as(texture: &wgpu::Texture, format: wgpu::TextureFormat) -> Option<Size> {
    let is_one = texture.format() == format
        && texture
            .usage()
            .contains(wgpu::TextureUsages::TEXTURE_BINDING)
        && texture.dimension() == wgpu::TextureDimension::D2
        && texture.depth_or_array_layers() == 1
        && texture.mip_level_count() == 1
        && texture.sample_count() == 1;
    is_one.then(|| Size::new(texture.width(), texture.height()))
}

/// How many samples a picture of `size` has in all its planes: a byte each.
fn samples(size: Size) -> u64 {
    let of = |size: Size| u64::from(size.width).saturating_mul(u64::from(size.height));
    of(size).saturating_add(of(chroma_size(size)).saturating_mul(2))
}

impl DecodedPlanes<'_> {
    /// How many samples of Y there are, if they are such planes.
    fn coded_size(self) -> Option<Size> {
        match self {
            Self::Together(texture) => size_as(texture, wgpu::TextureFormat::NV12),
            Self::Apart { y, uv } => {
                let coded_size = size_as(y, wgpu::TextureFormat::R8Unorm)?;
                let chroma = size_as(uv, wgpu::TextureFormat::Rg8Unorm)?;
                (chroma == chroma_size(coded_size)).then_some(coded_size)
            }
        }
    }

    /// What the plane of Y, and that of U and V, are sampled by.
    fn views(self) -> [wgpu::TextureView; 2] {
        let view = |texture: &wgpu::Texture, aspect, format| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                aspect,
                format: Some(format),
                ..Default::default()
            })
        };
        let (y, uv, of_y, of_uv) = match self {
            Self::Together(texture) => (
                texture,
                texture,
                wgpu::TextureAspect::Plane0,
                wgpu::TextureAspect::Plane1,
            ),
            Self::Apart { y, uv } => (y, uv, wgpu::TextureAspect::All, wgpu::TextureAspect::All),
        };
        [
            view(y, of_y, wgpu::TextureFormat::R8Unorm),
            view(uv, of_uv, wgpu::TextureFormat::Rg8Unorm),
        ]
    }
}

/// The device Viz draws with, for a decoder to leave its pictures on
/// (Chromium's decoders get theirs from the `SharedContextState`). It is
/// Viz's to let go as it ends: held only as long as something is made with
/// it.
#[derive(Clone)]
pub struct DecodingDevice(Arc<GpuContext>);

impl DecodingDevice {
    pub(crate) fn of(gpu: Arc<GpuContext>) -> Self {
        Self(gpu)
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.0.device
    }

    /// What is known of the GPU that it is of.
    #[cfg(any(windows, target_os = "linux", test))]
    pub(crate) fn adapter_info(&self) -> wgpu::AdapterInfo {
        self.0.adapter.get_info()
    }

    /// For what stands in for a decoder in tests to write its textures by. A
    /// decoder has a queue of its own: what is submitted to this one isn't
    /// kept from coming in between as Viz makes a window's surface anew.
    pub fn queue(&self) -> &wgpu::Queue {
        &self.0.queue
    }

    /// Whether the device is lost, though Viz may have yet to find that it is.
    pub(crate) fn is_lost(&self) -> bool {
        let Self(gpu) = self;
        #[cfg(windows)]
        if viz_platform::windows::is_device_removed(&gpu.device) {
            return true;
        }
        gpu.is_lost()
    }

    /// The picture at `visible_rect` of `planes`, textures of this device's
    /// whose samples are all there: nothing the GPU has yet to do writes
    /// them. Nothing may till `held` is dropped, which it is once the
    /// picture is gone and the GPU reads it no more: on whatever thread, one
    /// about to submit a frame among them, so that is to take no time.
    ///
    /// `None` if they aren't the planes of a picture Viz draws, or it isn't
    /// within them.
    pub fn picture(
        &self,
        planes: DecodedPlanes<'_>,
        visible_rect: Rect,
        held: impl Send + Sync + 'static,
    ) -> Option<DecodedPicture> {
        let Self(gpu) = self;
        if !is_video_size(Size::new(visible_rect.width, visible_rect.height)) {
            return None;
        }
        let coded_size = planes.coded_size()?;
        let area = PictureArea::within(coded_size, visible_rect)?;
        let (bind_group, error) = gpu.scoped("a decoded picture's planes", || {
            let [y, uv] = planes.views();
            gpu.video_bind_group([&y, &uv, &uv])
        });
        // As long as the decoder doesn't have them back: what it has beside is its
        // own matter.
        let counted = Counted::new(Kind::Video, samples(coded_size));
        error.is_none().then(|| DecodedPicture {
            gpu: Arc::downgrade(gpu),
            generation: gpu.generation,
            bind_group,
            area,
            held: Arc::new((held, counted)),
            held_till_image: None,
        })
    }
}

/// A picture on the GPU, in its decoder's textures.
pub struct DecodedPicture {
    /// The device it is on.
    gpu: Weak<GpuContext>,
    generation: u64,
    bind_group: wgpu::BindGroup,
    area: PictureArea,
    /// Whoever reads the picture has it too, till they are done.
    held: Arc<dyn Any + Send + Sync>,
    held_till_image: Option<Box<dyn Any + Send + Sync>>,
}

impl DecodedPicture {
    /// Holds `held` for as long as it does what it was made with, and drops it
    /// after that.
    pub(crate) fn and_held(self, held: impl Send + Sync + 'static) -> Self {
        Self {
            held: Arc::new((self.held, held)),
            ..self
        }
    }

    /// Holds `held` till an image is made of it, or none ever is.
    pub(crate) fn and_held_till_image(self, held: impl Send + Sync + 'static) -> Self {
        Self {
            held_till_image: Some(Box::new(held)),
            ..self
        }
    }

    /// What its textures are counted as, which goes with what it holds: of one
    /// made with nothing to hold.
    #[cfg(test)]
    pub(crate) fn counted(&self) -> Option<(Kind, u64)> {
        let ((), counted) = self.held.downcast_ref()?;
        let counted: &Counted = counted;
        Some((counted.kind(), counted.bytes()))
    }

    /// As a shared image, its samples standing for what `color_space` says; and
    /// what is to be dropped now that there is one.
    fn into_image(self, color_space: YuvColorSpace) -> (Arc<VideoImageBacking>, impl Sized) {
        let image = VideoImageBacking {
            generation: self.generation,
            picture: VideoPicture {
                config: PlaneConfig::Nv12,
                bind_group: self.bind_group,
                area: self.area,
                color_space,
            },
            textures: VideoTextures::Decoded {
                gpu: self.gpu,
                held: Some(self.held),
            },
        };
        (Arc::new(image), self.held_till_image)
    }
}

/// A picture that a decoder left, as its client has it.
enum Kept {
    Picture(DecodedPicture),
    /// The client made an image of it, which is there as long as that and Viz have
    /// it.
    Image(Weak<VideoImageBacking>),
}

impl Kept {
    fn is_gone(&self) -> bool {
        matches!(self, Self::Image(image) if image.strong_count() == 0)
    }

    fn to_read(&self) -> Option<PictureToRead> {
        match self {
            Self::Picture(picture) => Some(PictureToRead {
                gpu: picture.gpu.clone(),
                bind_group: picture.bind_group.clone(),
                area: picture.area,
                held: HeldPicture::ByItself(Arc::clone(&picture.held)),
            }),
            Self::Image(image) => {
                let image = image.upgrade()?;
                Some(PictureToRead {
                    gpu: image.gpu(),
                    bind_group: image.picture.bind_group.clone(),
                    area: image.picture.area,
                    // Not dropped here, where nothing is to be done as the decoder
                    // has it back.
                    held: HeldPicture::ByImage(image),
                })
            }
        }
    }
}

type Pictures = HashMap<(ChildProcessId, DecodedPictureId), Kept>;

/// The pictures decoders left that no client is done with, by whose the
/// decoder is, and the decoders.
#[derive(Default)]
pub(crate) struct DecodedPictures {
    pictures: Mutex<Pictures>,
    /// Those that may have something on the device, and some that are gone.
    decoders: Mutex<Vec<Weak<Decoder>>>,
}

impl DecodedPictures {
    // Whatever a decoder does as a picture is given back is not done while
    // this is held.
    fn pictures(&self) -> MutexGuard<'_, Pictures> {
        self.pictures.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn decoders(&self) -> MutexGuard<'_, Vec<Weak<Decoder>>> {
        self.decoders.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Has every decoder let go of the device, which is lost or no longer
    /// Viz's, and what they left there go with it: while something holds it,
    /// some systems make no other.
    pub(crate) fn lose_device(&self) {
        let decoders = std::mem::take(&mut *self.decoders());
        for decoder in decoders.iter().filter_map(Weak::upgrade) {
            decoder.lose_device();
        }
        let pictures = std::mem::take(&mut *self.pictures());
        drop(pictures);
    }
}

impl GpuSharedImages {
    /// The device clients' images are put on now: none while there is none
    /// (a lost one not made again yet).
    pub fn decoding_device(&self) -> Option<DecodingDevice> {
        self.gpu().map(DecodingDevice)
    }

    /// `picture`, which a decoder of `process`'s left as `id`, for the
    /// process to make a shared image of. Before it hears that there is one.
    /// The one that was there as `id`, if any, is returned: it goes back to its
    /// decoder as it is dropped.
    pub fn add_decoded_picture(
        &self,
        process: ChildProcessId,
        id: DecodedPictureId,
        picture: DecodedPicture,
    ) -> Option<DecodedPicture> {
        let mut pictures = self.decoded.pictures();
        // A client that doesn't say that it is done with those has them kept no
        // longer for that.
        pictures.retain(|_, kept| !kept.is_gone());
        match pictures.insert((process, id), Kept::Picture(picture)) {
            Some(Kept::Picture(before)) => Some(before),
            Some(Kept::Image(_)) | None => None,
        }
    }

    /// The picture that a decoder of `process`'s left as `id`, whether an image was
    /// made of it or not: `None` once the process is done with it.
    pub(crate) fn decoded_picture_to_read(
        &self,
        process: ChildProcessId,
        id: DecodedPictureId,
    ) -> Option<PictureToRead> {
        self.decoded.pictures().get(&(process, id))?.to_read()
    }

    /// `process` is done with the picture that a decoder of its left as `id`:
    /// it goes back to the decoder, unless an image was made of it, which then
    /// gives it back as it goes.
    pub(crate) fn release_decoded_picture(&self, process: ChildProcessId, id: DecodedPictureId) {
        let picture = self.decoded.pictures().remove(&(process, id));
        drop(picture);
    }

    /// As [`Self::release_decoded_picture`], for all of `process`'s: it is gone.
    pub(crate) fn release_decoded_pictures_of(&self, process: ChildProcessId) {
        let pictures: Vec<_> = self
            .decoded
            .pictures()
            .extract_if(|(of, _), _| *of == process)
            .collect();
        drop(pictures);
    }

    /// How many pictures are known of, those among them that are gone.
    #[cfg(test)]
    pub(crate) fn decoded_picture_count(&self) -> usize {
        self.decoded.pictures().len()
    }

    /// `decoder` may leave something on the device from now on.
    pub(crate) fn decodes(&self, decoder: &Arc<Decoder>) {
        let mut decoders = self.decoded.decoders();
        decoders.retain(|decoder| decoder.strong_count() > 0);
        decoders.push(Arc::downgrade(decoder));
    }

    /// The picture a decoder of `process`'s left as `id`, as a shared image
    /// whose samples stand for what `color_space` says: the first time only.
    pub(crate) fn take_decoded_picture(
        &self,
        process: ChildProcessId,
        id: DecodedPictureId,
        color_space: YuvColorSpace,
    ) -> Option<SharedImageHandle> {
        let (image, held_till_image) = {
            let mut pictures = self.decoded.pictures();
            let kept = pictures.get_mut(&(process, id))?;
            match std::mem::replace(kept, Kept::Image(Weak::new())) {
                Kept::Picture(picture) => {
                    let (image, held_till_image) = picture.into_image(color_space);
                    *kept = Kept::Image(Arc::downgrade(&image));
                    (image, held_till_image)
                }
                image @ Kept::Image(_) => {
                    *kept = image;
                    return None;
                }
            }
        };
        drop(held_till_image);
        Some(image)
    }
}
