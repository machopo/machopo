//! What of wgpu's Vulkan device it takes to share an image's memory as a dmabuf, and
//! to have the GPU wait for another device and tell it when it is done, with
//! sync_files: for a window's buffers ([`super::DmabufPresenter`]), and the textures
//! that WebGL draws to ([`super::SharedTexture`]).

use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};
use std::time::Duration;

use ash::vk;
use gfx::Size;

/// `DRM_FORMAT_MOD_LINEAR`.
pub(super) const LINEAR: u64 = 0;

/// `DRM_FORMAT_MOD_INVALID`: the driver's own layout, which can't be
/// shared with another process's.
const INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// The row pitch a linear buffer is given: what the GPUs that read another
/// device's buffers take (6b's prototype: amdgpu refused llvmpipe's rows
/// 64 bytes apart, and took them 256 apart).
const LINEAR_PITCH_ALIGNMENT: u64 = 256;

/// How long the GPU's work on an image may take to finish before its
/// semaphores are let go of: a GPU that hasn't finished by then has hung,
/// and its device is lost.
pub(super) const SUBMISSION_TIMEOUT: Duration = Duration::from_secs(1);

/// One plane of a shared buffer: where it is in the buffer's memory and
/// how many bytes apart its rows are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DmabufPlane {
    pub offset: u32,
    pub stride: u32,
}

/// What of wgpu's Vulkan device the images need, beyond wgpu.
pub(super) struct VulkanDevice {
    /// Keeps the handles below alive.
    pub(super) device: wgpu::Device,
    pub(super) raw: ash::Device,
    instance: ash::Instance,
    physical: vk::PhysicalDevice,
    queue_family: u32,
    /// The driver is Mesa's on the CPU, which draws past an image's last row
    /// ([`room_for`]).
    is_mesas_on_the_cpu: bool,
    semaphore_fd: ash::khr::external_semaphore_fd::Device,
    memory_fd: ash::khr::external_memory_fd::Device,
    modifier_properties: ash::ext::image_drm_format_modifier::Device,
}

impl VulkanDevice {
    /// A binary semaphore, not signalled, whose payload exports as a sync_file if
    /// `exports`; any takes one.
    pub(super) fn create_semaphore(&self, exports: bool) -> Result<vk::Semaphore, String> {
        let mut export = vk::ExportSemaphoreCreateInfo::default()
            .handle_types(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        let mut info = vk::SemaphoreCreateInfo::default();
        if exports {
            info = info.push_next(&mut export);
        }
        // SAFETY: `raw` is the device's, which `device` keeps alive, and whose
        // semaphores go to sync_files (`vulkan_device`).
        unsafe { self.raw.create_semaphore(&info, None) }
            .map_err(|e| format!("vkCreateSemaphore: {e}"))
    }

    /// Destroys `semaphores`, which `create_semaphore` made and nothing uses after
    /// this, once `last_submission`, the last that any was in, is done.
    ///
    /// # Safety
    ///
    /// All of that.
    pub(super) unsafe fn destroy_semaphores(
        &self,
        semaphores: &[vk::Semaphore],
        last_submission: Option<&wgpu::SubmissionIndex>,
    ) {
        self.wait_for(last_submission);
        for semaphore in semaphores {
            // SAFETY: it was made on `raw`, which `device` keeps alive, and the
            // submissions that it was in are done (or the device is lost, and runs
            // nothing more).
            unsafe { self.raw.destroy_semaphore(*semaphore, None) };
        }
    }

    /// Waits until `submission` is done, if there is one: at once, but
    /// where the GPU hasn't caught up.
    pub(super) fn wait_for(&self, submission: Option<&wgpu::SubmissionIndex>) {
        let Some(submission) = submission else {
            return;
        };
        if let Err(err) = self.device.poll(wgpu::PollType::Wait {
            submission_index: Some(submission.clone()),
            timeout: Some(SUBMISSION_TIMEOUT),
        }) {
            tracing::warn!(%err, "viz_platform: waiting for a dmabuf's last submission");
        }
    }
}

/// What of `device`'s Vulkan the images need.
pub(super) fn vulkan_device(device: &wgpu::Device) -> Result<VulkanDevice, String> {
    // SAFETY: only handles are read; what is returned keeps `device`, and so them,
    // alive.
    let hal = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }
        .ok_or("an image's memory is shared only with Vulkan")?;
    let enabled = hal.enabled_device_extensions();
    for needed in [
        ash::khr::external_semaphore_fd::NAME,
        ash::khr::external_memory_fd::NAME,
        ash::ext::external_memory_dma_buf::NAME,
        ash::ext::image_drm_format_modifier::NAME,
        ash::ext::queue_family_foreign::NAME,
    ] {
        if !enabled.contains(&needed) {
            return Err(format!(
                "the GPU's Vulkan device has no {}",
                needed.to_string_lossy()
            ));
        }
    }
    let raw = hal.raw_device().clone();
    let instance = hal.shared_instance().raw_instance().clone();
    let physical = hal.raw_physical_device();
    // The semaphores' payloads go to and from sync_files.
    let info = vk::PhysicalDeviceExternalSemaphoreInfo::default()
        .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
    let mut properties = vk::ExternalSemaphoreProperties::default();
    // SAFETY: `physical` is the device's, of `instance`.
    unsafe {
        instance.get_physical_device_external_semaphore_properties(
            physical,
            &info,
            &mut properties,
        );
    }
    let both = vk::ExternalSemaphoreFeatureFlags::EXPORTABLE
        | vk::ExternalSemaphoreFeatureFlags::IMPORTABLE;
    if !properties.external_semaphore_features.contains(both) {
        return Err("the GPU's semaphores don't go to and from sync_files".to_owned());
    }
    let mut driver = vk::PhysicalDeviceDriverProperties::default();
    let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut driver);
    // SAFETY: as above. A driver leaves alone what it doesn't know of the list.
    unsafe { instance.get_physical_device_properties2(physical, &mut properties) };
    Ok(VulkanDevice {
        is_mesas_on_the_cpu: driver.driver_id == vk::DriverId::MESA_LLVMPIPE,
        device: device.clone(),
        semaphore_fd: ash::khr::external_semaphore_fd::Device::new(&instance, &raw),
        memory_fd: ash::khr::external_memory_fd::Device::new(&instance, &raw),
        modifier_properties: ash::ext::image_drm_format_modifier::Device::new(&instance, &raw),
        queue_family: hal.queue_family_index(),
        physical,
        raw,
        instance,
    })
}

/// A device on `adapter` (Vulkan's) that exports a submission's end as a
/// sync_file and hands images to the compositor: what wgpu-hal would open,
/// and `VK_KHR_external_semaphore_fd` and `VK_EXT_queue_family_foreign`
/// too, which it doesn't. An error where the adapter isn't Vulkan or has
/// no such extensions.
pub fn request_device_exporting_sync_files(
    adapter: &wgpu::Adapter,
    desc: &wgpu::DeviceDescriptor<'_>,
) -> Result<(wgpu::Device, wgpu::Queue), String> {
    let more = [
        ash::khr::external_semaphore_fd::NAME,
        ash::ext::queue_family_foreign::NAME,
    ];
    // SAFETY: the device is opened on the adapter's own physical device,
    // with what wgpu-hal opens and two extensions more, which the device
    // offers (checked first); wgpu takes it whole, as its own.
    unsafe {
        let hal = adapter
            .as_hal::<wgpu::hal::api::Vulkan>()
            .ok_or("the adapter isn't Vulkan's")?;
        let offered = hal
            .shared_instance()
            .raw_instance()
            .enumerate_device_extension_properties(hal.raw_physical_device())
            .map_err(|e| format!("vkEnumerateDeviceExtensionProperties: {e}"))?;
        for name in more {
            if !offered
                .iter()
                .any(|e| e.extension_name_as_c_str() == Ok(name))
            {
                return Err(format!(
                    "the GPU's Vulkan driver has no {}",
                    name.to_string_lossy()
                ));
            }
        }
        let open = hal.open_with_callback(
            desc.required_features,
            &desc.required_limits,
            &desc.memory_hints,
            Some(Box::new(
                move |args: wgpu::hal::vulkan::CreateDeviceCallbackArgs| {
                    for name in more {
                        if !args.extensions.contains(&name) {
                            args.extensions.push(name);
                        }
                    }
                },
            )),
        );
        drop(hal);
        let open = open.map_err(|e| format!("opening the Vulkan device: {e}"))?;
        adapter
            .create_device_from_hal(open, desc)
            .map_err(|e| format!("create_device_from_hal: {e}"))
    }
}

/// What an adapter's Vulkan driver says of itself (`VkPhysicalDeviceProperties`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VulkanDriver {
    /// The version of Vulkan it has, major and minor.
    pub version: (u32, u32),
    /// Which driver it is (`VkDriverId`); 0 if it doesn't say.
    pub id: i32,
    /// Which GPU it is of: the same for every driver's device, and process, that can
    /// share memory with this one's.
    pub device_uuid: [u8; vk::UUID_SIZE],
}

/// `adapter`'s driver; none if it isn't Vulkan's, or older than 1.1, where it can't be
/// asked.
pub fn vulkan_driver(adapter: &wgpu::Adapter) -> Option<VulkanDriver> {
    // SAFETY: only what the adapter is is asked, which it is alive for.
    let hal = unsafe { adapter.as_hal::<wgpu::hal::api::Vulkan>() }?;
    let instance = hal.shared_instance();
    let version = hal.physical_device_capabilities().properties().api_version;
    if instance.instance_api_version().min(version) < vk::API_VERSION_1_1 {
        return None;
    }
    let mut driver = vk::PhysicalDeviceDriverProperties::default();
    let mut ids = vk::PhysicalDeviceIDProperties::default();
    let mut properties = vk::PhysicalDeviceProperties2::default()
        .push_next(&mut driver)
        .push_next(&mut ids);
    // SAFETY: the device is of the instance, and both have Vulkan 1.1, which the function
    // is of. A driver leaves alone what it doesn't know of the list.
    unsafe {
        instance
            .raw_instance()
            .get_physical_device_properties2(hal.raw_physical_device(), &mut properties);
    }
    Some(VulkanDriver {
        version: (
            vk::api_version_major(version),
            vk::api_version_minor(version),
        ),
        id: driver.driver_id.as_raw(),
        device_uuid: ids.device_uuid,
    })
}

/// How much memory `adapter`'s GPU can use well, in bytes: its own, or what the driver takes
/// for that where it has the computer's. None if it isn't Vulkan's.
pub fn gpu_memory(adapter: &wgpu::Adapter) -> Option<u64> {
    // SAFETY: only what the adapter is is asked, which it is alive for.
    let hal = unsafe { adapter.as_hal::<wgpu::hal::api::Vulkan>() }?;
    let instance = hal.shared_instance().raw_instance();
    // SAFETY: the device is of the instance.
    let memory =
        unsafe { instance.get_physical_device_memory_properties(hal.raw_physical_device()) };
    let heaps = memory.memory_heaps_as_slice().iter();
    let its = heaps.filter(|heap| heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL));
    Some(its.map(|heap| heap.size).fold(0, u64::saturating_add))
}

/// How many bytes `adapter`'s driver has for this process now, its own and the computer's, as it
/// estimates it. None if it can't say (`VK_EXT_memory_budget`), or isn't Vulkan's, or draws on
/// the CPU: Mesa's says what the whole computer uses, or (from 26.3 on) all that the process has
/// from `malloc`.
pub fn gpu_memory_in_use(adapter: &wgpu::Adapter) -> Option<u64> {
    // SAFETY: only what the adapter is is asked, which it is alive for.
    let hal = unsafe { adapter.as_hal::<wgpu::hal::api::Vulkan>() }?;
    let instance = hal.shared_instance();
    let capabilities = hal.physical_device_capabilities();
    let properties = capabilities.properties();
    if instance.instance_api_version().min(properties.api_version) < vk::API_VERSION_1_1
        || !capabilities.supports_extension(ash::ext::memory_budget::NAME)
        || properties.device_type == vk::PhysicalDeviceType::CPU
    {
        return None;
    }
    let mut budget = vk::PhysicalDeviceMemoryBudgetPropertiesEXT::default();
    let mut memory = vk::PhysicalDeviceMemoryProperties2::default().push_next(&mut budget);
    // SAFETY: the device is of the instance, and both have Vulkan 1.1, which the function is
    // of; the device has the extension that what it also writes is of.
    unsafe {
        instance
            .raw_instance()
            .get_physical_device_memory_properties2(hal.raw_physical_device(), &mut memory);
    }
    // 0 past the heaps there are.
    Some(budget.heap_usage.into_iter().fold(0, u64::saturating_add))
}

/// What a shared image is for, here and elsewhere.
pub(super) struct ImageKind {
    pub(super) label: &'static str,
    pub(super) format: vk::Format,
    pub(super) usage: vk::ImageUsageFlags,
    /// The same format, and what of it is done here, as wgpu has them.
    pub(super) wgpu_format: wgpu::TextureFormat,
    pub(super) wgpu_usage: wgpu::TextureUsages,
    pub(super) hal_usage: wgpu::TextureUses,
    /// What wgpu finds it as when it is first used.
    pub(super) initially: wgpu::TextureUses,
}

pub(super) struct Exported {
    pub(super) texture: wgpu::Texture,
    pub(super) image: vk::Image,
    pub(super) dmabuf: OwnedFd,
    pub(super) modifier: u64,
    pub(super) planes: Vec<DmabufPlane>,
}

/// Of the layouts `taken` by whoever it is shared with, those an image of
/// `kind`, `size` large, can have on this device and be exported in, with their
/// planes.
unsafe fn usable_modifiers(
    vulkan: &VulkanDevice,
    size: Size,
    kind: &ImageKind,
    taken: &[u64],
) -> Vec<(u64, u32)> {
    let instance = &vulkan.instance;
    let (format, usage) = (kind.format, kind.usage);
    let mut needed = vk::FormatFeatureFlags::COLOR_ATTACHMENT;
    if usage.contains(vk::ImageUsageFlags::SAMPLED) {
        needed |= vk::FormatFeatureFlags::SAMPLED_IMAGE
            | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR;
    }
    let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
    let mut properties = vk::FormatProperties2::default().push_next(&mut list);
    // SAFETY: the caller's.
    unsafe {
        instance.get_physical_device_format_properties2(vulkan.physical, format, &mut properties);
    }
    let count = usize::try_from(list.drm_format_modifier_count).unwrap_or(0);
    let mut modifiers = vec![vk::DrmFormatModifierPropertiesEXT::default(); count];
    let mut list = vk::DrmFormatModifierPropertiesListEXT::default()
        .drm_format_modifier_properties(&mut modifiers);
    let mut properties = vk::FormatProperties2::default().push_next(&mut list);
    // SAFETY: the caller's.
    unsafe {
        instance.get_physical_device_format_properties2(vulkan.physical, format, &mut properties);
    }
    modifiers
        .iter()
        .filter(|m| m.drm_format_modifier != INVALID)
        .filter(|m| taken.contains(&m.drm_format_modifier))
        .filter(|m| m.drm_format_modifier_tiling_features.contains(needed))
        .filter(|m| {
            // Not every layout takes every size (RADV's compressed ones
            // stop at 2560 pixels): ask for this one.
            let mut modifier_info = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
                .drm_format_modifier(m.drm_format_modifier)
                .sharing_mode(vk::SharingMode::EXCLUSIVE);
            let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default()
                .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let info = vk::PhysicalDeviceImageFormatInfo2::default()
                .format(format)
                .ty(vk::ImageType::TYPE_2D)
                .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                .usage(usage)
                .push_next(&mut modifier_info)
                .push_next(&mut external);
            let mut external_properties = vk::ExternalImageFormatProperties::default();
            let mut out = vk::ImageFormatProperties2::default().push_next(&mut external_properties);
            // SAFETY: the caller's.
            let supported = unsafe {
                instance.get_physical_device_image_format_properties2(
                    vulkan.physical,
                    &info,
                    &mut out,
                )
            };
            let max = out.image_format_properties.max_extent;
            supported.is_ok()
                && max.width >= size.width
                && max.height >= size.height
                && external_properties
                    .external_memory_properties
                    .external_memory_features
                    .contains(vk::ExternalMemoryFeatureFlags::EXPORTABLE)
        })
        .map(|m| (m.drm_format_modifier, m.drm_format_modifier_plane_count))
        .collect()
}

/// An image of `kind`, `size` large, in one of the layouts `taken` by whoever it is
/// shared with, in memory of its own exported as a dmabuf, and wgpu's texture of it.
///
/// `kind` says the same in Vulkan's words and in wgpu's, of a format of 4 bytes a
/// pixel in one plane.
pub(super) fn export(
    vulkan: &VulkanDevice,
    size: Size,
    kind: &ImageKind,
    taken: &[u64],
) -> Result<Exported, String> {
    // SAFETY: `vulkan`'s handles are wgpu's device's, alive as long as it is.
    let candidates = unsafe { usable_modifiers(vulkan, size, kind, taken) };
    let modifiers: Vec<u64> = candidates.iter().map(|m| m.0).collect();
    if modifiers.is_empty() {
        return Err(format!(
            "no layout of {:?} that this GPU draws {size:?} into, and who it is for takes",
            kind.wgpu_format
        ));
    }
    // LINEAR alone, rows a pitch apart that the other GPU takes; the
    // driver's own pitch where it won't have that.
    let image = match modifiers.as_slice() {
        // SAFETY: as above.
        [LINEAR] => unsafe { create_linear_image(vulkan, size, kind) }
            // SAFETY: as above.
            .or_else(|_| unsafe { create_image(vulkan, size, kind, &modifiers) }),
        // SAFETY: as above.
        _ => unsafe { create_image(vulkan, size, kind, &modifiers) },
    }?;
    // SAFETY: as above; `image` is destroyed on the way out of a
    // failure, or handed to wgpu with its memory.
    unsafe { bind_and_export(vulkan, image, size, kind, &candidates) }
}

fn image_info<'a>(
    size: Size,
    kind: &ImageKind,
    external: &'a mut vk::ExternalMemoryImageCreateInfo<'_>,
) -> vk::ImageCreateInfo<'a> {
    vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(kind.format)
        .extent(vk::Extent3D {
            width: size.width,
            height: size.height,
            depth: 1,
        })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
        .usage(kind.usage)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .initial_layout(vk::ImageLayout::UNDEFINED)
        .push_next(external)
}

/// An image the driver lays out in one of `modifiers`.
unsafe fn create_image(
    vulkan: &VulkanDevice,
    size: Size,
    kind: &ImageKind,
    modifiers: &[u64],
) -> Result<vk::Image, String> {
    let mut external = vk::ExternalMemoryImageCreateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let mut list =
        vk::ImageDrmFormatModifierListCreateInfoEXT::default().drm_format_modifiers(modifiers);
    let info = image_info(size, kind, &mut external).push_next(&mut list);
    // SAFETY: the caller's.
    unsafe { vulkan.raw.create_image(&info, None) }.map_err(|e| format!("vkCreateImage: {e}"))
}

/// A linear image whose rows are [`LINEAR_PITCH_ALIGNMENT`] apart.
unsafe fn create_linear_image(
    vulkan: &VulkanDevice,
    size: Size,
    kind: &ImageKind,
) -> Result<vk::Image, String> {
    let layout = [linear_layout(size.width)];
    let mut external = vk::ExternalMemoryImageCreateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let mut explicit = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
        .drm_format_modifier(LINEAR)
        .plane_layouts(&layout);
    let info = image_info(size, kind, &mut external).push_next(&mut explicit);
    // SAFETY: the caller's.
    unsafe { vulkan.raw.create_image(&info, None) }.map_err(|e| format!("vkCreateImage: {e}"))
}

/// How a driver is asked to lay out a linear buffer of rows of `width` pixels: `size` is
/// not to be said, but 0, as the driver has it from the image's
/// (VUID-VkImageDrmFormatModifierExplicitCreateInfoEXT-size-02267).
fn linear_layout(width: u32) -> vk::SubresourceLayout {
    vk::SubresourceLayout {
        offset: 0,
        size: 0,
        row_pitch: linear_pitch(width),
        array_pitch: 0,
        depth_pitch: 0,
    }
}

/// The bytes between a linear buffer's rows, `width` pixels of 4 bytes:
/// [`LINEAR_PITCH_ALIGNMENT`]'s multiple.
fn linear_pitch(width: u32) -> u64 {
    u64::from(width)
        .saturating_mul(4)
        .next_multiple_of(LINEAR_PITCH_ALIGNMENT)
}

/// The bytes of memory for an image as wide as `width`, which its driver says takes
/// `needed`, if they are to be more than that.
///
/// Mesa's driver on the CPU draws 4 rows at a time, whether the image has them or not. It
/// has room for them in its other images, but not in those laid out in a modifier's way:
/// it writes past the memory of one whose height isn't a multiple of 4
/// (`llvmpipe_resource_from_handle` doesn't align the height of an image that it has no
/// memory for yet).
fn room_for(needed: u64, width: u32, is_mesas_on_the_cpu: bool) -> Option<u64> {
    // Its rows are no further apart than `linear_pitch`, asked for or not.
    is_mesas_on_the_cpu.then(|| needed.saturating_add(linear_pitch(width).saturating_mul(3)))
}

/// Gives `image` memory of its own, exports it, and hands both to wgpu.
unsafe fn bind_and_export(
    vulkan: &VulkanDevice,
    image: vk::Image,
    size: Size,
    kind: &ImageKind,
    candidates: &[(u64, u32)],
) -> Result<Exported, String> {
    let raw = &vulkan.raw;
    // SAFETY: the caller's; every handle made here is destroyed on the way
    // out of a failure, or handed to wgpu.
    unsafe {
        let requirements = raw.get_image_memory_requirements(image);
        let memory_types = vulkan
            .instance
            .get_physical_device_memory_properties(vulkan.physical);
        let types = memory_types
            .memory_types
            .get(..usize::try_from(memory_types.memory_type_count).unwrap_or(0))
            .unwrap_or(&[]);
        let allowed = |i: usize| {
            u32::try_from(i)
                .ok()
                .and_then(|i| 1u32.checked_shl(i))
                .is_some_and(|bit| requirements.memory_type_bits & bit != 0)
        };
        let Some(type_index) = types
            .iter()
            .enumerate()
            .position(|(i, t)| {
                allowed(i)
                    && t.property_flags
                        .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
            })
            .or_else(|| (0..types.len()).find(|&i| allowed(i)))
            .and_then(|i| u32::try_from(i).ok())
        else {
            raw.destroy_image(image, None);
            return Err("no memory type for the image".to_owned());
        };
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let mut export = vk::ExportMemoryAllocateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let mut alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(type_index)
            .push_next(&mut export);
        // An image's dedicated memory is just as large as the image
        // (VUID-VkMemoryDedicatedAllocateInfo-image-02964).
        alloc = match room_for(requirements.size, size.width, vulkan.is_mesas_on_the_cpu) {
            Some(room) => alloc.allocation_size(room),
            None => alloc.push_next(&mut dedicated),
        };
        let memory = match raw.allocate_memory(&alloc, None) {
            Ok(memory) => memory,
            Err(e) => {
                raw.destroy_image(image, None);
                return Err(format!("vkAllocateMemory: {e}"));
            }
        };
        let fail = |what: String| {
            raw.destroy_image(image, None);
            raw.free_memory(memory, None);
            what
        };
        raw.bind_image_memory(image, memory, 0)
            .map_err(|e| fail(format!("vkBindImageMemory: {e}")))?;
        let mut properties = vk::ImageDrmFormatModifierPropertiesEXT::default();
        vulkan
            .modifier_properties
            .get_image_drm_format_modifier_properties(image, &mut properties)
            .map_err(|e| fail(format!("vkGetImageDrmFormatModifierPropertiesEXT: {e}")))?;
        let modifier = properties.drm_format_modifier;
        let plane_count = candidates
            .iter()
            .find(|m| m.0 == modifier)
            .map_or(1, |m| m.1);
        let aspects = [
            vk::ImageAspectFlags::MEMORY_PLANE_0_EXT,
            vk::ImageAspectFlags::MEMORY_PLANE_1_EXT,
            vk::ImageAspectFlags::MEMORY_PLANE_2_EXT,
            vk::ImageAspectFlags::MEMORY_PLANE_3_EXT,
        ];
        let mut planes = Vec::new();
        for aspect in aspects
            .iter()
            .take(usize::try_from(plane_count).unwrap_or(1))
        {
            let layout = raw.get_image_subresource_layout(
                image,
                vk::ImageSubresource {
                    aspect_mask: *aspect,
                    mip_level: 0,
                    array_layer: 0,
                },
            );
            let (Ok(offset), Ok(stride)) = (
                u32::try_from(layout.offset),
                u32::try_from(layout.row_pitch),
            ) else {
                return Err(fail("a plane past 4 GiB".to_owned()));
            };
            planes.push(DmabufPlane { offset, stride });
        }
        let fd = vulkan
            .memory_fd
            .get_memory_fd(
                &vk::MemoryGetFdInfoKHR::default()
                    .memory(memory)
                    .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT),
            )
            .map_err(|e| fail(format!("vkGetMemoryFdKHR: {e}")))?;
        // A new descriptor, ours: the memory stays the device's.
        let dmabuf = OwnedFd::from_raw_fd(fd);
        let extent = wgpu::Extent3d {
            width: size.width,
            height: size.height,
            depth_or_array_layers: 1,
        };
        let hal = vulkan
            .device
            .as_hal::<wgpu::hal::api::Vulkan>()
            .ok_or_else(|| fail("not a Vulkan device".to_owned()))?;
        let hal_texture = hal.texture_from_raw(
            image,
            &wgpu::hal::TextureDescriptor {
                label: Some(kind.label),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: kind.wgpu_format,
                usage: kind.hal_usage,
                memory_flags: wgpu::hal::MemoryFlags::empty(),
                view_formats: vec![],
            },
            None,
            wgpu::hal::vulkan::TextureMemory::Dedicated(memory),
        );
        drop(hal);
        let texture = vulkan
            .device
            .create_texture_from_hal::<wgpu::hal::api::Vulkan>(
                hal_texture,
                &wgpu::TextureDescriptor {
                    label: Some(kind.label),
                    size: extent,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: kind.wgpu_format,
                    usage: kind.wgpu_usage,
                    view_formats: &[],
                },
                kind.initially,
            );
        Ok(Exported {
            texture,
            image,
            dmabuf,
            modifier,
            planes,
        })
    }
}

/// What is done with a shared image on this device: what wgpu has it as while it is
/// this device's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Here {
    Drawn,
    Sampled,
}

impl Here {
    fn layout(self) -> vk::ImageLayout {
        match self {
            Self::Drawn => vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            Self::Sampled => vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Transfer {
    /// To whoever it is shared with, after what was done here.
    Release,
    /// Back from them, before what is done next.
    Acquire,
}

/// Records the queue family ownership transfer of `image` into `encoder`'s
/// own command buffer. The acquire's source stage is every command's: the
/// semaphore its submission waits for blocks them all.
pub(super) unsafe fn record_barrier(
    encoder: &mut wgpu::CommandEncoder,
    vulkan: &VulkanDevice,
    image: vk::Image,
    here: Here,
    transfer: Transfer,
) {
    let range = vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    };
    // Nothing is to be written out of a cache after it was only read.
    let (written, used, last_stage) = match here {
        Here::Drawn => (
            vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            vk::AccessFlags::COLOR_ATTACHMENT_READ
                | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                | vk::AccessFlags::TRANSFER_READ
                | vk::AccessFlags::TRANSFER_WRITE,
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
        ),
        Here::Sampled => (
            vk::AccessFlags::empty(),
            vk::AccessFlags::SHADER_READ,
            vk::PipelineStageFlags::ALL_COMMANDS,
        ),
    };
    let (barrier, src_stage, dst_stage) = match transfer {
        Transfer::Release => (
            vk::ImageMemoryBarrier::default()
                .src_access_mask(written)
                .dst_access_mask(vk::AccessFlags::empty())
                .old_layout(here.layout())
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(vulkan.queue_family)
                .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT),
            last_stage,
            vk::PipelineStageFlags::BOTTOM_OF_PIPE,
        ),
        Transfer::Acquire => (
            vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::empty())
                .dst_access_mask(used)
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(here.layout())
                .src_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
                .dst_queue_family_index(vulkan.queue_family),
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::PipelineStageFlags::ALL_COMMANDS,
        ),
    };
    let barrier = barrier.image(image).subresource_range(range);
    let raw = &vulkan.raw;
    // SAFETY: the caller's.
    unsafe {
        encoder.as_hal_mut::<wgpu::hal::api::Vulkan, _, _>(|hal| {
            if let Some(hal) = hal {
                raw.cmd_pipeline_barrier(
                    hal.raw_handle(),
                    src_stage,
                    dst_stage,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[barrier],
                );
            }
        });
    }
}

/// Has wgpu's next submission signal `semaphore`. The caller holds the
/// lock every submission does, and makes the next.
pub(super) unsafe fn stage_signal(queue: &wgpu::Queue, semaphore: vk::Semaphore) {
    // SAFETY: the caller's.
    if let Some(hal) = unsafe { queue.as_hal::<wgpu::hal::api::Vulkan>() } {
        hal.add_signal_semaphore(semaphore, None);
    }
}

/// Takes `semaphore` back from wgpu's next submission: whether it was
/// still there (the submission didn't reach the GPU).
pub(super) unsafe fn unstage_signal(queue: &wgpu::Queue, semaphore: vk::Semaphore) -> bool {
    // SAFETY: the caller's.
    unsafe { queue.as_hal::<wgpu::hal::api::Vulkan>() }
        .is_some_and(|hal| hal.remove_signal_semaphore(semaphore))
}

/// Has wgpu's next submission wait for `semaphore`, every command of it:
/// whether it will. The caller holds the lock every submission does, and
/// makes the next.
pub(super) unsafe fn stage_wait(queue: &wgpu::Queue, semaphore: vk::Semaphore) -> bool {
    // SAFETY: the caller's.
    match unsafe { queue.as_hal::<wgpu::hal::api::Vulkan>() } {
        Some(hal) => {
            hal.add_wait_semaphore(semaphore, None, vk::PipelineStageFlags::ALL_COMMANDS);
            true
        }
        None => false,
    }
}

/// As [`unstage_signal`], for a wait.
pub(super) unsafe fn unstage_wait(queue: &wgpu::Queue, semaphore: vk::Semaphore) -> bool {
    // SAFETY: the caller's.
    unsafe { queue.as_hal::<wgpu::hal::api::Vulkan>() }
        .is_some_and(|hal| hal.remove_wait_semaphore(semaphore))
}

/// The sync_file of `semaphore`'s pending signal, which goes with it: the
/// semaphore is unsignalled again, as if waited for.
pub(super) unsafe fn export_sync_file(
    vulkan: &VulkanDevice,
    semaphore: vk::Semaphore,
) -> Result<OwnedFd, String> {
    // SAFETY: the caller's.
    let fd = unsafe {
        vulkan.semaphore_fd.get_semaphore_fd(
            &vk::SemaphoreGetFdInfoKHR::default()
                .semaphore(semaphore)
                .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD),
        )
    }
    .map_err(|e| format!("vkGetSemaphoreFdKHR: {e}"))?;
    // -1 is a signal already done: nothing to wait for.
    if fd < 0 {
        return Err("the frame's end was no fence".to_owned());
    }
    // SAFETY: a new descriptor, the caller's to close.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Has the next wait for `semaphore` wait for `sync_file` instead, once. The file is
/// given back if the driver doesn't take it.
pub(super) unsafe fn import_sync_file(
    vulkan: &VulkanDevice,
    semaphore: vk::Semaphore,
    sync_file: OwnedFd,
) -> Result<(), (OwnedFd, String)> {
    let raw_fd = sync_file.into_raw_fd();
    // SAFETY: the caller's; the driver takes the descriptor only when the
    // import succeeds.
    let imported = unsafe {
        vulkan.semaphore_fd.import_semaphore_fd(
            &vk::ImportSemaphoreFdInfoKHR::default()
                .semaphore(semaphore)
                .flags(vk::SemaphoreImportFlags::TEMPORARY)
                .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD)
                .fd(raw_fd),
        )
    };
    imported.map_err(|e| {
        // SAFETY: not taken: still ours, to close.
        let sync_file = unsafe { OwnedFd::from_raw_fd(raw_fd) };
        (sync_file, format!("vkImportSemaphoreFdKHR: {e}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_linear_buffers_rows_are_256_bytes_apart() {
        assert_eq!(linear_pitch(1365), 5632);
        assert_eq!(linear_pitch(640), 2560);
        assert_eq!(linear_pitch(1), 256);
        assert_eq!(linear_pitch(64), 256);
        assert_eq!(linear_pitch(65), 512);
    }

    /// Mesa's drivers take another `size` than 0 too, so only this says that it isn't.
    #[test]
    fn a_linear_layout_says_how_far_apart_its_rows_are_and_no_size() {
        let layout = linear_layout(65);
        assert_eq!((layout.row_pitch, layout.size, layout.offset), (512, 0, 0));
        assert_eq!((layout.array_pitch, layout.depth_pitch), (0, 0));
    }
}
