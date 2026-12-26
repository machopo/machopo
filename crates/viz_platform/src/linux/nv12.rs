//! A video decoder's pictures on Linux: the memory that the GPU decoded them into,
//! as textures of wgpu's on the same GPU (Chromium's `OzoneImageBacking` of a
//! decoder's `NativePixmapDmaBuf`), for Viz to draw with no copy.

use std::fs::{File, OpenOptions};
use std::os::fd::OwnedFd;

use ash::vk;
use gfx::Size;
use wgpu::hal::api::Vulkan;

use super::DmabufPlane;

/// The GPU at `pci_bus_id` (wgpu's `AdapterInfo::device_pci_bus_id`), for what asks
/// its driver to decode: of the two files that Linux has for one, the one that has
/// nothing to do with its screens.
pub fn open_render_node(pci_bus_id: &str) -> Result<OwnedFd, String> {
    if pci_bus_id.is_empty() {
        return Err("the GPU doesn't say where it is".to_owned());
    }
    let folder = format!("/sys/bus/pci/devices/{pci_bus_id}/drm");
    let names = std::fs::read_dir(&folder).map_err(|err| format!("{folder}: {err}"))?;
    let node = names
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .find(|name| name.starts_with("renderD"))
        .ok_or_else(|| format!("no render node in {folder}"))?;
    let path = format!("/dev/dri/{node}");
    let node: Result<File, _> = OpenOptions::new().read(true).write(true).open(&path);
    node.map(OwnedFd::from)
        .map_err(|err| format!("{path}: {err}"))
}

/// Where in the GPU's memory the samples of a plane of a picture are.
#[derive(Debug)]
pub struct PlaneMemory {
    pub dmabuf: OwnedFd,
    /// How its driver laid them out (`DRM_FORMAT_MOD_*`), in one plane of memory.
    pub modifier: u64,
    pub plane: DmabufPlane,
}

/// A plane that a decoder writes one picture after the other to, as an image of
/// Vulkan's: the same memory, which is there as long as this is, or any texture of it,
/// or anything submitted that samples one.
///
/// It is for as long as the decoder writes there, and not made again for each picture:
/// to let go of one may take as long as many pictures take to decode. The kernel has a
/// GPU forget memory only once that is done with all that this process gave it before,
/// what is decoded ahead among it, and nothing that it is given later starts till then.
pub struct ImportedPlane {
    device: wgpu::Device,
    /// Has the image, and is never drawn itself.
    image: wgpu::Texture,
}

impl ImportedPlane {
    /// The `size` samples in `memory`, of `format`, for `device` to sample.
    pub fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        size: Size,
        memory: PlaneMemory,
    ) -> Result<Self, String> {
        if !device
            .features()
            .contains(wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF)
        {
            return Err("a device that takes no dmabufs".to_owned());
        }
        let PlaneMemory {
            dmabuf,
            modifier,
            plane,
        } = memory;
        // SAFETY: nothing is destroyed through it; `device` is there for the whole call.
        let hal = unsafe { device.as_hal::<Vulkan>() }.ok_or("not a Vulkan device")?;
        can_sample(&hal, format, size, modifier)?;
        let size = wgpu::Extent3d {
            width: size.width,
            height: size.height,
            depth_or_array_layers: 1,
        };
        // SAFETY: the device has the feature, and its driver takes such an image, both as
        // checked above. That the memory is a dmabuf with the samples there, its driver
        // says, which laid them out; if not, this fails, or the GPU reads something else,
        // of this process's, and writes nothing.
        let image = unsafe {
            hal.texture_from_dmabuf_fd(
                dmabuf,
                &hal_descriptor(format, size),
                modifier,
                plane.stride.into(),
                plane.offset.into(),
            )
        }
        .map_err(|err| format!("a dmabuf that the driver doesn't take: {err}"))?;
        drop(hal);
        // SAFETY: it is of this device, made as `hal_descriptor` says, which `descriptor`
        // says too, and nothing was done with it.
        let image = unsafe {
            device.create_texture_from_hal::<Vulkan>(
                image,
                &descriptor(format, size),
                wgpu::TextureUses::UNINITIALIZED,
            )
        };
        Ok(Self {
            device: device.clone(),
            image,
        })
    }

    /// What was last written there, to sample: another texture each time that something
    /// was, as those of before may have some of it in the GPU's caches.
    ///
    /// Nothing keeps an order between who writes there and what draws it. So it is to be
    /// written before what draws it is submitted, and written over only once that is
    /// done.
    pub fn texture(&self) -> Result<wgpu::Texture, String> {
        const GONE: &str = "an image that isn't Vulkan's";
        let (format, size) = (self.image.format(), self.image.size());
        // SAFETY: the image isn't destroyed through it, but by its texture.
        let image = unsafe { self.image.as_hal::<Vulkan>() }.ok_or(GONE)?;
        // SAFETY: as above.
        let raw = unsafe { image.raw_handle() };
        // It has a lock of the device's, which making a texture may ask for too.
        drop(image);
        let owner = self.image.clone();
        // SAFETY: nothing is destroyed through it; the device is there for the whole call.
        let hal = unsafe { self.device.as_hal::<Vulkan>() }.ok_or(GONE)?;
        // SAFETY: `new` made the image on this device, as `hal_descriptor` says. It is
        // there, and so is its memory, till `owner` is dropped, which is once wgpu is done
        // with the texture: all that was submitted with it is done too.
        let texture = unsafe {
            hal.texture_from_raw(
                raw,
                &hal_descriptor(format, size),
                Some(Box::new(move || drop(owner))),
                wgpu::hal::vulkan::TextureMemory::External,
            )
        };
        drop(hal);
        // SAFETY: it is of this device, as `descriptor` says, and nothing was done with it
        // by this name. As the GPU is to forget what its caches have of an image that is
        // new to it, the first use here has the samples as they are in the memory. They
        // stay there: a driver writes to an image that was `UNINITIALIZED` only where it
        // keeps how it compressed one, which `can_sample` found that this one has no place
        // for. What samples the textures of before is done by then, as the caller says.
        Ok(unsafe {
            self.device.create_texture_from_hal::<Vulkan>(
                texture,
                &descriptor(format, size),
                wgpu::TextureUses::UNINITIALIZED,
            )
        })
    }
}

/// What wgpu is told of an image of `size` that is only sampled.
fn descriptor(
    format: wgpu::TextureFormat,
    size: wgpu::Extent3d,
) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: Some("a plane of a decoder's picture"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    }
}

/// The same for what makes the image.
fn hal_descriptor(
    format: wgpu::TextureFormat,
    size: wgpu::Extent3d,
) -> wgpu::hal::TextureDescriptor<'static> {
    let descriptor = descriptor(format, size);
    wgpu::hal::TextureDescriptor {
        label: descriptor.label,
        size: descriptor.size,
        mip_level_count: descriptor.mip_level_count,
        sample_count: descriptor.sample_count,
        dimension: descriptor.dimension,
        format: descriptor.format,
        usage: wgpu::TextureUses::RESOURCE,
        memory_flags: wgpu::hal::MemoryFlags::empty(),
        view_formats: Vec::new(),
    }
}

/// Whether shaders sample an image of `size` and `format` that is laid out as
/// `modifier` says, in one plane, in memory from elsewhere: what a driver doesn't
/// know is not to be asked of it (`VUID-VkImageCreateInfo-pNext-02262` and on).
fn can_sample(
    hal: &wgpu::hal::vulkan::Device,
    format: wgpu::TextureFormat,
    size: Size,
    modifier: u64,
) -> Result<(), String> {
    let format = match format {
        wgpu::TextureFormat::R8Unorm => vk::Format::R8_UNORM,
        wgpu::TextureFormat::Rg8Unorm => vk::Format::R8G8_UNORM,
        other => return Err(format!("no plane of NV12 is of {other:?}")),
    };
    let instance = hal.shared_instance().raw_instance();
    let physical = hal.raw_physical_device();
    if planes_of_memory(instance, physical, format, modifier) != Some(1) {
        return Err(format!("no texture is laid out as {modifier:#x}"));
    }
    let mut layout = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
        .drm_format_modifier(modifier)
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default()
        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let info = vk::PhysicalDeviceImageFormatInfo2::default()
        .format(format)
        .ty(vk::ImageType::TYPE_2D)
        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
        .usage(vk::ImageUsageFlags::SAMPLED)
        .push_next(&mut layout)
        .push_next(&mut external);
    let mut external = vk::ExternalImageFormatProperties::default();
    let mut properties = vk::ImageFormatProperties2::default().push_next(&mut external);
    // SAFETY: `physical` is of `instance`, which are both there as long as `hal`.
    let supported = unsafe {
        instance.get_physical_device_image_format_properties2(physical, &info, &mut properties)
    };
    let most = properties.image_format_properties.max_extent;
    let is_taken = external
        .external_memory_properties
        .external_memory_features
        .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE);
    if supported.is_ok() && is_taken && size.width <= most.width && size.height <= most.height {
        Ok(())
    } else {
        Err(format!(
            "no texture of {size:?} is laid out as {modifier:#x}"
        ))
    }
}

/// In how many planes of memory an image of `format` is that is laid out as
/// `modifier` says: none if the driver doesn't sample such.
fn planes_of_memory(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    format: vk::Format,
    modifier: u64,
) -> Option<u32> {
    let sampled =
        vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR;
    let known = layouts(instance, physical, format)
        .into_iter()
        .find(|known| {
            known.drm_format_modifier == modifier
                && known.drm_format_modifier_tiling_features.contains(sampled)
        });
    known.map(|known| known.drm_format_modifier_plane_count)
}

/// How the driver may lay out an image of `format` in memory that others know of.
fn layouts(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    format: vk::Format,
) -> Vec<vk::DrmFormatModifierPropertiesEXT> {
    let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
    let mut properties = vk::FormatProperties2::default().push_next(&mut list);
    // SAFETY: `physical` is of `instance`, which the caller has.
    unsafe {
        instance.get_physical_device_format_properties2(physical, format, &mut properties);
    }
    let count = usize::try_from(list.drm_format_modifier_count).unwrap_or(0);
    let mut all = vec![vk::DrmFormatModifierPropertiesEXT::default(); count];
    let mut list =
        vk::DrmFormatModifierPropertiesListEXT::default().drm_format_modifier_properties(&mut all);
    let mut properties = vk::FormatProperties2::default().push_next(&mut list);
    // SAFETY: as above; there is room for as many as it said.
    unsafe {
        instance.get_physical_device_format_properties2(physical, format, &mut properties);
    }
    all
}

#[cfg(test)]
mod tests {
    use std::os::fd::{AsRawFd as _, FromRawFd as _};

    use super::*;
    use crate::test_planes::{draw_plane, read, samples};

    /// `DRM_FORMAT_MOD_LINEAR`.
    const LINEAR: u64 = 0;

    fn instance() -> wgpu::Instance {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::VULKAN;
        wgpu::Instance::new(descriptor)
    }

    fn devices(features: wgpu::Features) -> Vec<(wgpu::Device, wgpu::Queue)> {
        devices_of(&instance(), features)
    }

    /// A device with each GPU here whose driver takes dmabufs, the CPU's too: none
    /// on a machine without any.
    fn devices_of(
        instance: &wgpu::Instance,
        features: wgpu::Features,
    ) -> Vec<(wgpu::Device, wgpu::Queue)> {
        let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
        let takes_dmabufs = |adapter: &wgpu::Adapter| {
            let features = adapter.features();
            features.contains(wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF)
        };
        let devices = adapters.into_iter().filter(takes_dmabufs).map(|adapter| {
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                required_features: features,
                ..Default::default()
            }))
            .unwrap()
        });
        devices.collect()
    }

    /// Memory of the GPU's that is written as if by a decoder's driver: not through
    /// any texture.
    struct Written {
        device: wgpu::Device,
        buffer: vk::Buffer,
        memory: vk::DeviceMemory,
        at: *mut u8,
        dmabuf: OwnedFd,
    }

    const LEN: usize = 1 << 16;
    const STRIDE: usize = 256;
    /// Where U and V are, after Y.
    const UV_AT: usize = 1 << 14;

    impl Written {
        fn new(device: &wgpu::Device) -> Self {
            let len = LEN as u64;
            // SAFETY: what is made here is of `device`, which this has, and is
            // destroyed as it is dropped; the memory is as long as the buffer needs,
            // and stays mapped till it is freed.
            unsafe {
                let hal = device.as_hal::<Vulkan>().unwrap();
                let instance = hal.shared_instance().raw_instance();
                let raw = hal.raw_device();
                let handle = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
                let mut external =
                    vk::ExternalMemoryBufferCreateInfo::default().handle_types(handle);
                let info = vk::BufferCreateInfo::default()
                    .size(len)
                    .usage(vk::BufferUsageFlags::TRANSFER_SRC)
                    .push_next(&mut external);
                let buffer = raw.create_buffer(&info, None).unwrap();
                let needs = raw.get_buffer_memory_requirements(buffer);
                let types =
                    instance.get_physical_device_memory_properties(hal.raw_physical_device());
                let written =
                    vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
                let kind =
                    types
                        .memory_types_as_slice()
                        .iter()
                        .enumerate()
                        .position(|(at, kind)| {
                            needs.memory_type_bits >> at & 1 == 1
                                && kind.property_flags.contains(written)
                        });
                let mut export = vk::ExportMemoryAllocateInfo::default().handle_types(handle);
                let info = vk::MemoryAllocateInfo::default()
                    .allocation_size(needs.size)
                    .memory_type_index(kind.unwrap() as u32)
                    .push_next(&mut export);
                let memory = raw.allocate_memory(&info, None).unwrap();
                raw.bind_buffer_memory(buffer, memory, 0).unwrap();
                let at = raw
                    .map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
                    .unwrap();
                let info = vk::MemoryGetFdInfoKHR::default()
                    .memory(memory)
                    .handle_type(handle);
                let exports = ash::khr::external_memory_fd::Device::new(instance, raw);
                let dmabuf = OwnedFd::from_raw_fd(exports.get_memory_fd(&info).unwrap());
                Self {
                    device: device.clone(),
                    buffer,
                    memory,
                    at: at.cast(),
                    dmabuf,
                }
            }
        }

        /// Rows of `row` bytes, [`STRIDE`] apart, from `offset` on.
        fn write(&mut self, offset: usize, samples: &[u8], row: usize) {
            for (at, samples) in samples.chunks(row).enumerate() {
                let start = offset + at * STRIDE;
                assert!(start + samples.len() <= LEN);
                // SAFETY: within what is mapped, as was just checked, which nothing
                // here has a reference to, and no GPU reads meanwhile.
                unsafe {
                    let to = self.at.add(start);
                    to.copy_from_nonoverlapping(samples.as_ptr(), samples.len());
                }
            }
        }

        fn plane(&self, offset: usize) -> PlaneMemory {
            PlaneMemory {
                dmabuf: self.dmabuf.try_clone().unwrap(),
                modifier: LINEAR,
                plane: DmabufPlane {
                    offset: offset as u32,
                    stride: STRIDE as u32,
                },
            }
        }
    }

    impl Drop for Written {
        fn drop(&mut self) {
            // SAFETY: both are of this device, and nothing submitted uses them:
            // textures of the same memory have it by themselves.
            unsafe {
                let hal = self.device.as_hal::<Vulkan>().unwrap();
                hal.raw_device().destroy_buffer(self.buffer, None);
                hal.raw_device().free_memory(self.memory, None);
            }
        }
    }

    const DMABUFS: wgpu::Features = wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF;
    const Y: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;
    const UV: wgpu::TextureFormat = wgpu::TextureFormat::Rg8Unorm;

    /// Both planes are sampled where they were written, each time that others are
    /// written over them, whatever has the textures of before that; and are there after
    /// what wrote them is gone, and what they were imported as.
    #[test]
    fn a_decoders_planes_are_sampled_where_it_wrote_them() {
        for gpu in devices(DMABUFS) {
            let mut written = Written::new(&gpu.0);
            let (size, halved) = (Size::new(34, 18), Size::new(17, 9));
            let y_plane = ImportedPlane::new(&gpu.0, Y, size, written.plane(0)).unwrap();
            let uv_plane = ImportedPlane::new(&gpu.0, UV, halved, written.plane(UV_AT)).unwrap();
            let mut kept = Vec::new();
            let mut last = Default::default();
            for salt in 0..3 {
                let (y, uv) = samples(size, salt);
                written.write(0, &y, 34);
                written.write(UV_AT, &uv, 34);
                let y_texture = y_plane.texture().unwrap();
                let uv_texture = uv_plane.texture().unwrap();
                let plane = |texture, format, size| {
                    draw_plane(&gpu, texture, wgpu::TextureAspect::All, format, size)
                };
                let drawn_y = plane(&y_texture, Y, size);
                let drawn_uv = plane(&uv_texture, UV, halved);
                assert!(read(&gpu.0, &drawn_y, 34) == y, "Y, {salt}");
                assert!(read(&gpu.0, &drawn_uv, 34) == uv, "U and V, {salt}");
                kept.push(y_texture);
                last = y;
            }
            drop((written, y_plane, uv_plane));
            let drawn = draw_plane(&gpu, &kept[2], wgpu::TextureAspect::All, Y, size);
            assert!(read(&gpu.0, &drawn, 34) == last, "after it is gone");
        }
    }

    /// The image goes with the last that has a part in it, which may be what the GPU was
    /// given: not before, nor never.
    #[test]
    fn a_plane_is_let_go_of_with_its_last_texture() {
        let instance = instance();
        let there = || instance.generate_report().unwrap().hub_report().textures;
        let there = || there().num_kept_from_user;
        for gpu in devices_of(&instance, DMABUFS) {
            let mut written = Written::new(&gpu.0);
            let size = Size::new(34, 18);
            let (y, _) = samples(size, 0);
            written.write(0, &y, 34);
            let plane = ImportedPlane::new(&gpu.0, Y, size, written.plane(0)).unwrap();
            let textures = [plane.texture().unwrap(), plane.texture().unwrap()];
            assert_eq!(there(), 3);
            drop(plane);
            let [first, last] = textures;
            assert_eq!(there(), 3, "two textures, and the image that both are");
            drop(first);
            assert_eq!(there(), 2);
            let drawn = draw_plane(&gpu, &last, wgpu::TextureAspect::All, Y, size);
            drop(last);
            assert!(read(&gpu.0, &drawn, 34) == y);
            assert_eq!(there(), 0);
        }
    }

    /// What the driver doesn't say that it takes isn't given to it.
    #[test]
    fn what_no_texture_is_like_is_refused() {
        for (device, _) in devices(DMABUFS) {
            let written = Written::new(&device);
            let size = Size::new(16, 16);
            let refused = |format, size, memory| {
                let plane = ImportedPlane::new(&device, format, size, memory);
                plane.err().unwrap()
            };
            let other = wgpu::TextureFormat::Rgba8Unorm;
            let why = refused(other, size, written.plane(0));
            assert!(why.starts_with("no plane of NV12"), "{why}");
            let unknown = PlaneMemory {
                modifier: 0x00ff_ffff_ffff_ffff,
                ..written.plane(0)
            };
            let why = refused(Y, size, unknown);
            assert!(why.starts_with("no texture is laid out as"), "{why}");
            for size in [Size::new(1 << 20, 16), Size::new(16, 1 << 20)] {
                let why = refused(Y, size, written.plane(0));
                assert!(why.starts_with("no texture of"), "{why}");
            }
            // One that has a plane of how the driver compressed it, which nothing here
            // says the place of.
            // SAFETY: nothing is destroyed through it.
            let hal = unsafe { device.as_hal::<Vulkan>() }.unwrap();
            let instance = hal.shared_instance().raw_instance();
            for layout in layouts(instance, hal.raw_physical_device(), vk::Format::R8_UNORM) {
                let memory = PlaneMemory {
                    modifier: layout.drm_format_modifier,
                    ..written.plane(0)
                };
                if layout.drm_format_modifier_plane_count != 1 {
                    let why = refused(Y, size, memory);
                    assert!(why.starts_with("no texture is laid out as"), "{why}");
                }
            }
            drop(hal);
            // A file that is no memory of a GPU's.
            let file = PlaneMemory {
                dmabuf: File::open("/dev/null").unwrap().into(),
                ..written.plane(0)
            };
            let why = refused(Y, size, file);
            assert!(why.starts_with("a dmabuf that the driver"), "{why}");
        }
        for (device, _) in devices(wgpu::Features::empty()) {
            let dmabuf = File::open("/dev/null").unwrap().into();
            let plane = DmabufPlane {
                offset: 0,
                stride: 256,
            };
            let memory = PlaneMemory {
                dmabuf,
                modifier: LINEAR,
                plane,
            };
            let plane = ImportedPlane::new(&device, Y, Size::new(16, 16), memory);
            assert_eq!(plane.err().unwrap(), "a device that takes no dmabufs");
        }
    }

    /// A GPU has another file for its screens, that not every program may open.
    #[test]
    fn a_gpu_is_opened_by_its_render_node() {
        let adapters = pollster::block_on(instance().enumerate_adapters(wgpu::Backends::VULKAN));
        for adapter in adapters {
            let info = adapter.get_info();
            if info.device_type == wgpu::DeviceType::Cpu {
                let why = open_render_node(&info.device_pci_bus_id).unwrap_err();
                assert_eq!(why, "the GPU doesn't say where it is");
                continue;
            }
            let node = open_render_node(&info.device_pci_bus_id).unwrap();
            let path = std::fs::read_link(format!("/proc/self/fd/{}", node.as_raw_fd())).unwrap();
            assert!(path.to_string_lossy().starts_with("/dev/dri/renderD"));
        }
        let why = open_render_node("ffff:ff:1f.7").unwrap_err();
        assert!(
            why.starts_with("/sys/bus/pci/devices/ffff:ff:1f.7/drm: "),
            "{why}"
        );
    }
}
