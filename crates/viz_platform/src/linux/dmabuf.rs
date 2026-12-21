//! A Wayland window drawn in a GPU process (Chromium's
//! `GbmSurfacelessWayland` and `WaylandBufferManagerGpu`): Viz draws each
//! frame into a dmabuf it allocates with Vulkan on wgpu's own device and
//! shares with the browser, which shows it on the window's content
//! subsurface ([`super::DmabufHost`], Chromium's
//! `WaylandBufferManagerHost`).
//!
//! A buffer goes to the compositor (Vulkan's foreign queue family) as it is
//! presented, and comes back when the browser says the compositor let go
//! of it (`wl_buffer.release`); [`MAX_BUFFERS`] at most, made as they are
//! needed. The GPU and the compositor wait for each other through the
//! fences on the dmabuf, as `linux/dma-buf.h` lays out for an API such as
//! Vulkan: a frame's end goes onto the dmabuf as a sync_file, which the
//! compositor waits for before it reads; before the GPU draws into a
//! buffer again, it waits for what is on it then (the compositor's reads).
//! No thread of this process waits for either.

use std::os::fd::{AsFd, AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ash::vk;
use gfx::{Color, Size};

use crate::presenter::{DeviceNeeds, FrameTarget, PlatformPresenter, PresentError, sanitize_scale};

/// The most buffers a window drawn in a GPU process has (Chromium's
/// `BufferQueue` has as many): one the compositor shows, one waiting to
/// be, one being drawn.
pub const MAX_BUFFERS: usize = 3;

/// `DRM_FORMAT_MOD_LINEAR`.
const LINEAR: u64 = 0;

/// `DRM_FORMAT_MOD_INVALID`: the driver's own layout, which can't be
/// shared with another process's.
const INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// The row pitch a linear buffer is given: what the GPUs that read another
/// device's buffers take (6b's prototype: amdgpu refused llvmpipe's rows
/// 64 bytes apart, and took them 256 apart).
const LINEAR_PITCH_ALIGNMENT: u64 = 256;

/// How long the GPU's work on a buffer may take to finish before its
/// semaphores are let go of: a GPU that hasn't finished by then has hung,
/// and its device is lost.
const SUBMISSION_TIMEOUT: Duration = Duration::from_secs(1);

/// One plane of a shared buffer: where it is in the buffer's memory and
/// how many bytes apart its rows are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DmabufPlane {
    pub offset: u32,
    pub stride: u32,
}

/// What the presenter tells the browser of its buffers, in order.
#[derive(Debug)]
pub enum BufferEvent {
    /// A new buffer: `size` pixels of XRGB8888 in `dmabuf`'s memory (the
    /// browser's descriptor of it), laid out as `modifier` says.
    Created {
        id: u32,
        dmabuf: OwnedFd,
        size: Size,
        modifier: u64,
        planes: Vec<DmabufPlane>,
    },
    /// Show this one: what is drawn in it is there, or the compositor
    /// waits for it.
    Present(u32),
    /// It is gone: nothing is drawn into it again.
    Destroyed(u32),
}

/// What the browser said came back, and whether a frame wasn't drawn for
/// want of a buffer since. One lock, so that a buffer that comes back as
/// the presenter finds none free is either found or has Viz draw again.
#[derive(Debug, Default)]
struct Released {
    ids: Vec<u32>,
    starved: bool,
}

/// Where the GPU process's IO thread hands the presenter the buffers the
/// browser gives back ([`buffer_releases`]).
#[derive(Debug, Clone)]
pub struct BufferReleaser(Arc<Mutex<Released>>);

impl BufferReleaser {
    /// Buffer `id` is back. Whether a frame wasn't drawn for want of one
    /// since the last that came: then Viz is to draw again.
    pub fn released(&self, id: u32) -> bool {
        let mut released = self.0.lock().unwrap_or_else(|e| e.into_inner());
        released.ids.push(id);
        std::mem::take(&mut released.starved)
    }
}

/// The presenter's side of [`buffer_releases`].
#[derive(Debug)]
pub struct BufferReleases(Arc<Mutex<Released>>);

/// The two sides of the way the buffers the browser gives back go to the
/// presenter. Shared (`Arc` and a lock) because the GPU process's IO
/// thread hears them and `CrGpuMain` takes them, once a frame at most.
pub fn buffer_releases() -> (BufferReleaser, BufferReleases) {
    let shared = Arc::new(Mutex::new(Released::default()));
    (BufferReleaser(Arc::clone(&shared)), BufferReleases(shared))
}

/// What the window's compositor takes buffers as: the GPU it composites
/// on (its PCI address, as wgpu's adapters have theirs), and the layouts
/// of XRGB8888 it takes from that GPU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositorFormats {
    pub pci_bus_id: Option<String>,
    pub modifiers: Vec<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BufferState {
    /// Ours, to draw into.
    Free,
    /// The frame being drawn now.
    Drawing,
    /// With the browser and the compositor, until it comes back.
    Shown,
}

/// One buffer and what the GPU waits and signals by for it.
struct Buffer {
    id: u32,
    /// Owns the image and its memory.
    texture: wgpu::Texture,
    image: vk::Image,
    dmabuf: OwnedFd,
    size: Size,
    state: BufferState,
    /// It has been the compositor's: drawing into it again starts by
    /// taking it back, after the compositor's reads.
    foreign: bool,
    /// Signalled by the submission that hands it to the compositor, and
    /// exported as the sync_file the compositor waits for.
    signal: vk::Semaphore,
    /// Waited for by the submission that takes it back: what was on the
    /// dmabuf then, imported for that once.
    wait: vk::Semaphore,
    /// The last submission either semaphore was in: neither is used again
    /// or destroyed before it is done.
    last_submission: Option<wgpu::SubmissionIndex>,
}

/// What of wgpu's Vulkan device the buffers need, beyond wgpu.
struct VulkanDevice {
    /// Keeps the handles below alive.
    device: wgpu::Device,
    raw: ash::Device,
    instance: ash::Instance,
    physical: vk::PhysicalDevice,
    queue_family: u32,
    semaphore_fd: ash::khr::external_semaphore_fd::Device,
    memory_fd: ash::khr::external_memory_fd::Device,
    modifier_properties: ash::ext::image_drm_format_modifier::Device,
}

impl VulkanDevice {
    /// The semaphores of `buffer`, once its last submission is done.
    fn destroy_semaphores(&self, buffer: &Buffer) {
        self.wait_for(buffer.last_submission.as_ref());
        // SAFETY: both were made on `raw`, which `device` keeps alive, and
        // the submissions they were in are done (or the device is lost,
        // and runs nothing more).
        unsafe {
            self.raw.destroy_semaphore(buffer.signal, None);
            self.raw.destroy_semaphore(buffer.wait, None);
        }
    }

    /// Waits until `submission` is done, if there is one: at once, but
    /// where the GPU hasn't caught up.
    fn wait_for(&self, submission: Option<&wgpu::SubmissionIndex>) {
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

/// [`PlatformPresenter`] for a Wayland window drawn in a GPU process: each
/// frame into one of the dmabufs it shares with the browser, by `send`.
pub struct DmabufPresenter {
    vulkan: Option<VulkanDevice>,
    buffers: Vec<Buffer>,
    next_id: u32,
    requested_size: Size,
    scale: f32,
    readback: bool,
    compositor: CompositorFormats,
    /// The layouts a buffer may have on the device now: the compositor's,
    /// or only LINEAR on another GPU.
    modifiers: Vec<u64>,
    send: Box<dyn Fn(BufferEvent) + Send>,
    releases: BufferReleases,
    /// Frames not drawn for want of a buffer, since one was.
    skipped: u64,
    /// A frame's end didn't go onto its dmabuf (said, once): from then on
    /// each is waited for before it is shown.
    unsynced: bool,
}

impl DmabufPresenter {
    /// A window of `size` pixels at `scale`, copies of whose frames are
    /// wanted if `readback`; whose compositor takes buffers as
    /// `compositor` says.
    pub fn new(
        size: Size,
        scale: f32,
        readback: bool,
        compositor: CompositorFormats,
        send: Box<dyn Fn(BufferEvent) + Send>,
        releases: BufferReleases,
    ) -> Self {
        Self {
            vulkan: None,
            buffers: Vec::new(),
            next_id: 1,
            requested_size: Size::new(size.width.max(1), size.height.max(1)),
            scale: sanitize_scale(scale),
            readback,
            compositor,
            modifiers: Vec::new(),
            send,
            releases,
            skipped: 0,
            unsynced: false,
        }
    }

    /// Destroys every buffer with `keep` false, telling the browser.
    fn destroy_buffers(&mut self, keep: impl Fn(&Buffer) -> bool) {
        let (kept, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.buffers)
            .into_iter()
            .partition(|buffer| keep(buffer));
        self.buffers = kept;
        for buffer in gone {
            if let Some(vulkan) = &self.vulkan {
                vulkan.destroy_semaphores(&buffer);
            }
            (self.send)(BufferEvent::Destroyed(buffer.id));
        }
    }

    /// Takes what the browser gave back, and finds a buffer of the size
    /// asked for to draw into: a free one, or a new one. None, and Viz is
    /// to draw again when one comes back.
    fn free_buffer(&mut self) -> Result<usize, PresentError> {
        let mut released = self.releases.0.lock().unwrap_or_else(|e| e.into_inner());
        for id in std::mem::take(&mut released.ids) {
            // One it doesn't have was destroyed as the browser gave it back.
            if let Some(buffer) = self.buffers.iter_mut().find(|b| b.id == id)
                && buffer.state == BufferState::Shown
            {
                buffer.state = BufferState::Free;
            }
        }
        let size = self.requested_size;
        if let Some(index) = self
            .buffers
            .iter()
            .position(|b| b.state == BufferState::Free && b.size == size)
        {
            return Ok(index);
        }
        // Those of another size go as soon as they are back.
        let old = self
            .buffers
            .iter()
            .any(|b| b.state == BufferState::Free && b.size != size);
        if self.buffers.len() < MAX_BUFFERS || old {
            drop(released);
            self.destroy_buffers(|b| b.state != BufferState::Free || b.size == size);
            return self.create_buffer();
        }
        released.starved = true;
        drop(released);
        if self.skipped == 0 {
            tracing::debug!("viz_platform: no dmabuf free to draw into; skipping frames");
        }
        self.skipped = self.skipped.saturating_add(1);
        Err(PresentError::SkipFrame)
    }

    fn create_buffer(&mut self) -> Result<usize, PresentError> {
        let vulkan = self.vulkan.as_ref().ok_or(PresentError::SkipFrame)?;
        let size = self.requested_size;
        // SAFETY: `vulkan`'s handles are wgpu's device's, alive as long as
        // it is; what `export` makes is handed to wgpu, or destroyed.
        let exported =
            unsafe { export(vulkan, size, &self.modifiers, self.readback) }.map_err(|err| {
                tracing::error!(%err, ?size, "viz_platform: can't make a dmabuf to draw into");
                PresentError::SkipFrame
            })?;
        let browsers = exported.dmabuf.try_clone().map_err(|err| {
            tracing::error!(%err, "viz_platform: can't share a dmabuf");
            PresentError::SkipFrame
        })?;
        // SAFETY: as for `export`.
        let semaphores = unsafe { create_semaphores(vulkan) }.map_err(|err| {
            tracing::error!(%err, "viz_platform: no semaphores for a dmabuf");
            PresentError::SkipFrame
        })?;
        let id = self.next_id;
        // Numbers are unique among this process's buffers, and there are
        // a few at a time: one wraps after 4 billion.
        self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        tracing::debug!(
            id,
            ?size,
            modifier = format_args!("{:#x}", exported.modifier),
            planes = ?exported.planes,
            "viz_platform: made a dmabuf to draw into"
        );
        (self.send)(BufferEvent::Created {
            id,
            dmabuf: browsers,
            size,
            modifier: exported.modifier,
            planes: exported.planes,
        });
        self.buffers.push(Buffer {
            id,
            texture: exported.texture,
            image: exported.image,
            dmabuf: exported.dmabuf,
            size,
            state: BufferState::Free,
            foreign: false,
            signal: semaphores.0,
            wait: semaphores.1,
            last_submission: None,
        });
        Ok(self.buffers.len().saturating_sub(1))
    }

    /// Takes `buffer` back from the compositor: the GPU waits for what is
    /// on its dmabuf (the compositor's reads) before anything drawn into
    /// it after.
    fn take_back(
        vulkan: &VulkanDevice,
        buffer: &mut Buffer,
        queue: &wgpu::Queue,
        submit_lock: &Mutex<()>,
    ) {
        // Its semaphores were in that one: it is done before they are
        // used again.
        vulkan.wait_for(buffer.last_submission.as_ref());
        let imported = match export_fences(&buffer.dmabuf) {
            // SAFETY: `wait` is the buffer's, made on `raw`, and no
            // submission it was in is pending (just above).
            Ok(fences) => match unsafe { import_sync_file(vulkan, buffer.wait, fences) } {
                Ok(()) => true,
                Err(err) => {
                    tracing::warn!(%err, "viz_platform: a dmabuf's fences as a semaphore");
                    false
                }
            },
            Err(err) => {
                tracing::warn!(%err, "viz_platform: DMA_BUF_IOCTL_EXPORT_SYNC_FILE");
                false
            }
        };
        let mut encoder = vulkan
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("dmabuf acquire"),
            });
        // SAFETY: recorded into the command buffer wgpu opened for this
        // encoder; the image is the buffer's, alive with its texture.
        unsafe { record_barrier(&mut encoder, vulkan, buffer.image, Transfer::Acquire) };
        let submission = {
            let _submitting = submit_lock.lock().unwrap_or_else(|e| e.into_inner());
            // SAFETY: the next submission of wgpu's queue is the one just
            // below, as every submission holds `submit_lock`.
            let staged = imported && unsafe { stage_wait(queue, buffer.wait) };
            let submission = queue.submit([encoder.finish()]);
            // SAFETY: as above.
            if staged && unsafe { unstage_wait(queue, buffer.wait) } {
                tracing::warn!("viz_platform: the dmabuf acquire wasn't submitted");
            }
            submission
        };
        buffer.last_submission = Some(submission);
        buffer.foreign = false;
    }
}

impl PlatformPresenter for DmabufPresenter {
    fn compatible_surface(&self) -> Option<&wgpu::Surface<'static>> {
        None
    }

    fn device_needs(&self) -> DeviceNeeds {
        DeviceNeeds {
            pci_bus_id: self.compositor.pci_bus_id.clone(),
            exports_sync_files: true,
        }
    }

    fn configure_for_device(
        &mut self,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _submit_lock: &Mutex<()>,
    ) -> Result<(), String> {
        // The old device's buffers go with it, the browser told.
        self.destroy_buffers(|_| false);
        self.vulkan = None;
        // SAFETY: only handles are read; `device` keeps them alive, and is
        // kept with them.
        let vulkan = unsafe { vulkan_device(device) }?;
        // On another GPU than the compositor's, a buffer has to be in a
        // layout every GPU reads (Chromium's comment: "Only linear buffers
        // are portable between devices").
        let info = adapter.get_info();
        let on_compositors =
            self.compositor.pci_bus_id.as_deref() == Some(info.device_pci_bus_id.as_str());
        self.modifiers = if on_compositors {
            self.compositor.modifiers.clone()
        } else {
            self.compositor
                .modifiers
                .iter()
                .copied()
                .filter(|m| *m == LINEAR)
                .collect()
        };
        if self.modifiers.is_empty() {
            return Err(format!(
                "the window's compositor takes no buffer {} can draw",
                info.name
            ));
        }
        tracing::info!(
            adapter = info.name,
            on_compositors,
            modifiers = self.modifiers.len(),
            "viz_platform: drawing a Wayland window into dmabufs"
        );
        self.vulkan = Some(vulkan);
        Ok(())
    }

    fn resize(&mut self, size: Size, scale: f32) {
        if scale.is_finite() && scale > 0.0 {
            self.scale = scale;
        }
        if size.is_empty() {
            return;
        }
        self.requested_size = size;
        // Free ones of another size go now, the others as they come back.
        self.destroy_buffers(|b| b.state != BufferState::Free || b.size == size);
    }

    fn set_background_color(&mut self, _color: Color) {
        // The backdrop is the browser's, on the window's own surface.
    }

    fn size(&self) -> Size {
        self.requested_size
    }

    fn scale(&self) -> f32 {
        self.scale
    }

    fn format(&self) -> wgpu::TextureFormat {
        wgpu::TextureFormat::Bgra8Unorm
    }

    fn supports_readback(&self) -> bool {
        self.readback
    }

    fn acquire_target(
        &mut self,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        submit_lock: &Mutex<()>,
    ) -> Result<FrameTarget, PresentError> {
        let index = self.free_buffer()?;
        if self.skipped > 0 {
            tracing::debug!(
                skipped = self.skipped,
                "viz_platform: a dmabuf is free again"
            );
            self.skipped = 0;
        }
        let (Some(vulkan), Some(buffer)) = (&self.vulkan, self.buffers.get_mut(index)) else {
            return Err(PresentError::SkipFrame);
        };
        if buffer.foreign {
            Self::take_back(vulkan, buffer, queue, submit_lock);
        }
        buffer.state = BufferState::Drawing;
        Ok(FrameTarget::Texture(buffer.texture.clone()))
    }

    fn present(&mut self, queue: &wgpu::Queue, target: FrameTarget, submit_lock: &Mutex<()>) {
        let FrameTarget::Texture(_) = target else {
            return;
        };
        let (Some(vulkan), Some(buffer)) = (
            &self.vulkan,
            self.buffers
                .iter_mut()
                .find(|b| b.state == BufferState::Drawing),
        ) else {
            return;
        };
        // wgpu's last use of it may have been a copy: back to a color
        // attachment first, the layout the barrier hands over.
        let mut transition =
            vulkan
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("dmabuf to color target"),
                });
        transition.transition_resources(
            std::iter::empty(),
            [wgpu::TextureTransition {
                texture: &buffer.texture,
                selector: None,
                state: wgpu::TextureUses::COLOR_TARGET,
            }]
            .into_iter(),
        );
        // In an encoder of its own: one that records into wgpu's command
        // buffer directly takes no wgpu command.
        let mut release = vulkan
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("dmabuf release"),
            });
        // SAFETY: as in `take_back`.
        unsafe { record_barrier(&mut release, vulkan, buffer.image, Transfer::Release) };
        // Once a frame's end didn't go onto its dmabuf, none does: the
        // semaphore may still hold a signal no one took.
        let syncs = !self.unsynced;
        let (submission, signalled) = {
            let _submitting = submit_lock.lock().unwrap_or_else(|e| e.into_inner());
            if syncs {
                // SAFETY: the next submission is the one below; the
                // semaphore is unsignalled (its every signal before was
                // exported, and the submission it was in is done:
                // `take_back`, or there was none).
                unsafe { stage_signal(queue, buffer.signal) };
            }
            let submission = queue.submit([transition.finish(), release.finish()]);
            // SAFETY: as above.
            let signalled = syncs && !unsafe { unstage_signal(queue, buffer.signal) };
            (submission, signalled)
        };
        let synced = if signalled {
            // SAFETY: the semaphore was signalled by the submission just
            // made, which is submitted.
            unsafe { export_sync_file(vulkan, buffer.signal) }
                .and_then(|sync_file| import_into_dmabuf(&buffer.dmabuf, &sync_file))
        } else if syncs {
            Err("the frame wasn't submitted".to_owned())
        } else {
            Ok(())
        };
        if let Err(err) = &synced {
            tracing::error!(
                %err,
                "viz_platform: a frame's end didn't go onto its dmabuf; waiting for each \
                 frame to finish before it is shown"
            );
            self.unsynced = true;
        }
        if self.unsynced {
            // The compositor would read it half drawn.
            vulkan.wait_for(Some(&submission));
        }
        buffer.last_submission = Some(submission);
        buffer.state = BufferState::Shown;
        buffer.foreign = true;
        let id = buffer.id;
        (self.send)(BufferEvent::Present(id));
    }
}

impl Drop for DmabufPresenter {
    fn drop(&mut self) {
        self.destroy_buffers(|_| false);
    }
}

/// What of `device`'s Vulkan the buffers need. The caller keeps `device`
/// alive as long as what is returned.
unsafe fn vulkan_device(device: &wgpu::Device) -> Result<VulkanDevice, String> {
    // SAFETY: the caller's.
    let hal = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }
        .ok_or("a GPU process draws a Wayland window only with Vulkan")?;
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
    Ok(VulkanDevice {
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

struct Exported {
    texture: wgpu::Texture,
    image: vk::Image,
    dmabuf: OwnedFd,
    modifier: u64,
    planes: Vec<DmabufPlane>,
}

/// Of `compositor`'s layouts, those a B8G8R8A8 colour attachment of
/// `size` (with `usage`) can have on this device and be exported in, with
/// their planes.
unsafe fn usable_modifiers(
    vulkan: &VulkanDevice,
    size: Size,
    usage: vk::ImageUsageFlags,
    compositor: &[u64],
) -> Vec<(u64, u32)> {
    let instance = &vulkan.instance;
    let format = vk::Format::B8G8R8A8_UNORM;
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
        .filter(|m| compositor.contains(&m.drm_format_modifier))
        .filter(|m| {
            m.drm_format_modifier_tiling_features
                .contains(vk::FormatFeatureFlags::COLOR_ATTACHMENT)
        })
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

/// A B8G8R8A8 image of `size` in one of `compositor`'s layouts, in memory
/// of its own exported as a dmabuf, and wgpu's texture of it.
unsafe fn export(
    vulkan: &VulkanDevice,
    size: Size,
    compositor: &[u64],
    readback: bool,
) -> Result<Exported, String> {
    let mut usage = vk::ImageUsageFlags::COLOR_ATTACHMENT;
    let mut wgpu_usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
    let mut hal_usage = wgpu::TextureUses::COLOR_TARGET;
    if readback {
        usage |= vk::ImageUsageFlags::TRANSFER_SRC;
        wgpu_usage |= wgpu::TextureUsages::COPY_SRC;
        hal_usage |= wgpu::TextureUses::COPY_SRC;
    }
    // SAFETY: the caller's.
    let candidates = unsafe { usable_modifiers(vulkan, size, usage, compositor) };
    let modifiers: Vec<u64> = candidates.iter().map(|m| m.0).collect();
    if modifiers.is_empty() {
        return Err(format!(
            "no layout of B8G8R8A8 that this GPU draws {size:?} into, and the compositor takes"
        ));
    }
    // LINEAR alone, rows a pitch apart that the other GPU takes; the
    // driver's own pitch where it won't have that.
    let image = match modifiers.as_slice() {
        // SAFETY: the caller's.
        [LINEAR] => unsafe { create_linear_image(vulkan, size, usage) }
            // SAFETY: the caller's.
            .or_else(|_| unsafe { create_image(vulkan, size, usage, &modifiers) }),
        // SAFETY: the caller's.
        _ => unsafe { create_image(vulkan, size, usage, &modifiers) },
    }?;
    // SAFETY: the caller's; `image` is destroyed on the way out of a
    // failure, or handed to wgpu with its memory.
    unsafe { bind_and_export(vulkan, image, size, &candidates, wgpu_usage, hal_usage) }
}

fn image_info<'a>(
    size: Size,
    usage: vk::ImageUsageFlags,
    external: &'a mut vk::ExternalMemoryImageCreateInfo<'_>,
) -> vk::ImageCreateInfo<'a> {
    vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(vk::Format::B8G8R8A8_UNORM)
        .extent(vk::Extent3D {
            width: size.width,
            height: size.height,
            depth: 1,
        })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
        .usage(usage)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .initial_layout(vk::ImageLayout::UNDEFINED)
        .push_next(external)
}

/// An image the driver lays out in one of `modifiers`.
unsafe fn create_image(
    vulkan: &VulkanDevice,
    size: Size,
    usage: vk::ImageUsageFlags,
    modifiers: &[u64],
) -> Result<vk::Image, String> {
    let mut external = vk::ExternalMemoryImageCreateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let mut list =
        vk::ImageDrmFormatModifierListCreateInfoEXT::default().drm_format_modifiers(modifiers);
    let info = image_info(size, usage, &mut external).push_next(&mut list);
    // SAFETY: the caller's.
    unsafe { vulkan.raw.create_image(&info, None) }.map_err(|e| format!("vkCreateImage: {e}"))
}

/// A linear image whose rows are [`LINEAR_PITCH_ALIGNMENT`] apart.
unsafe fn create_linear_image(
    vulkan: &VulkanDevice,
    size: Size,
    usage: vk::ImageUsageFlags,
) -> Result<vk::Image, String> {
    let pitch = linear_pitch(size.width);
    let layout = [vk::SubresourceLayout {
        offset: 0,
        size: pitch.saturating_mul(u64::from(size.height)),
        row_pitch: pitch,
        array_pitch: 0,
        depth_pitch: 0,
    }];
    let mut external = vk::ExternalMemoryImageCreateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let mut explicit = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
        .drm_format_modifier(LINEAR)
        .plane_layouts(&layout);
    let info = image_info(size, usage, &mut external).push_next(&mut explicit);
    // SAFETY: the caller's.
    unsafe { vulkan.raw.create_image(&info, None) }.map_err(|e| format!("vkCreateImage: {e}"))
}

/// The bytes between a linear buffer's rows, `width` pixels of 4 bytes:
/// [`LINEAR_PITCH_ALIGNMENT`]'s multiple.
fn linear_pitch(width: u32) -> u64 {
    u64::from(width)
        .saturating_mul(4)
        .next_multiple_of(LINEAR_PITCH_ALIGNMENT)
}

/// Gives `image` memory of its own, exports it, and hands both to wgpu.
unsafe fn bind_and_export(
    vulkan: &VulkanDevice,
    image: vk::Image,
    size: Size,
    candidates: &[(u64, u32)],
    wgpu_usage: wgpu::TextureUsages,
    hal_usage: wgpu::TextureUses,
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
        let alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(type_index)
            .push_next(&mut dedicated)
            .push_next(&mut export);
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
                label: Some("viz dmabuf"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Bgra8Unorm,
                usage: hal_usage,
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
                    label: Some("viz dmabuf"),
                    size: extent,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Bgra8Unorm,
                    usage: wgpu_usage,
                    view_formats: &[],
                },
                wgpu::TextureUses::UNINITIALIZED,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transfer {
    /// To the compositor, after the frame.
    Release,
    /// Back from it, before the next.
    Acquire,
}

/// Records the queue family ownership transfer of `image` into `encoder`'s
/// own command buffer. The acquire's source stage is every command's: the
/// semaphore its submission waits for blocks them all.
unsafe fn record_barrier(
    encoder: &mut wgpu::CommandEncoder,
    vulkan: &VulkanDevice,
    image: vk::Image,
    transfer: Transfer,
) {
    let range = vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    };
    let (barrier, src_stage, dst_stage) = match transfer {
        Transfer::Release => (
            vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .dst_access_mask(vk::AccessFlags::empty())
                .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(vulkan.queue_family)
                .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT),
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
            vk::PipelineStageFlags::BOTTOM_OF_PIPE,
        ),
        Transfer::Acquire => (
            vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::empty())
                .dst_access_mask(
                    vk::AccessFlags::COLOR_ATTACHMENT_READ
                        | vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                        | vk::AccessFlags::TRANSFER_READ
                        | vk::AccessFlags::TRANSFER_WRITE,
                )
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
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

/// A buffer's two binary semaphores: one whose payload exports as a
/// sync_file, and one to import a sync_file into.
unsafe fn create_semaphores(
    vulkan: &VulkanDevice,
) -> Result<(vk::Semaphore, vk::Semaphore), String> {
    let mut export = vk::ExportSemaphoreCreateInfo::default()
        .handle_types(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
    // SAFETY: the caller's; the first is destroyed if the second can't be
    // made.
    unsafe {
        let signal = vulkan
            .raw
            .create_semaphore(
                &vk::SemaphoreCreateInfo::default().push_next(&mut export),
                None,
            )
            .map_err(|e| format!("vkCreateSemaphore: {e}"))?;
        match vulkan
            .raw
            .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
        {
            Ok(wait) => Ok((signal, wait)),
            Err(e) => {
                vulkan.raw.destroy_semaphore(signal, None);
                Err(format!("vkCreateSemaphore: {e}"))
            }
        }
    }
}

/// Has wgpu's next submission signal `semaphore`. The caller holds the
/// lock every submission does, and makes the next.
unsafe fn stage_signal(queue: &wgpu::Queue, semaphore: vk::Semaphore) {
    // SAFETY: the caller's.
    if let Some(hal) = unsafe { queue.as_hal::<wgpu::hal::api::Vulkan>() } {
        hal.add_signal_semaphore(semaphore, None);
    }
}

/// Takes `semaphore` back from wgpu's next submission: whether it was
/// still there (the submission didn't reach the GPU).
unsafe fn unstage_signal(queue: &wgpu::Queue, semaphore: vk::Semaphore) -> bool {
    // SAFETY: the caller's.
    unsafe { queue.as_hal::<wgpu::hal::api::Vulkan>() }
        .is_some_and(|hal| hal.remove_signal_semaphore(semaphore))
}

/// Has wgpu's next submission wait for `semaphore`, every command of it:
/// whether it will. The caller holds the lock every submission does, and
/// makes the next.
unsafe fn stage_wait(queue: &wgpu::Queue, semaphore: vk::Semaphore) -> bool {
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
unsafe fn unstage_wait(queue: &wgpu::Queue, semaphore: vk::Semaphore) -> bool {
    // SAFETY: the caller's.
    unsafe { queue.as_hal::<wgpu::hal::api::Vulkan>() }
        .is_some_and(|hal| hal.remove_wait_semaphore(semaphore))
}

/// The sync_file of `semaphore`'s pending signal, which goes with it: the
/// semaphore is unsignalled again, as if waited for.
unsafe fn export_sync_file(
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

/// Has the next wait for `semaphore` wait for `sync_file` instead, once.
unsafe fn import_sync_file(
    vulkan: &VulkanDevice,
    semaphore: vk::Semaphore,
    sync_file: OwnedFd,
) -> Result<(), String> {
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
        drop(unsafe { OwnedFd::from_raw_fd(raw_fd) });
        format!("vkImportSemaphoreFdKHR: {e}")
    })
}

/// `struct dma_buf_export_sync_file` and `struct dma_buf_import_sync_file`
/// (`linux/dma-buf.h`), which are alike.
#[repr(C)]
struct DmaBufSyncFile {
    flags: u32,
    fd: i32,
}

/// `DMA_BUF_SYNC_WRITE`: exported, every fence a writer waits for (the
/// readers' too); imported, a writer's fence, which readers wait for.
const DMA_BUF_SYNC_WRITE: u32 = 2;

/// `DMA_BUF_IOCTL_EXPORT_SYNC_FILE`, `_IOWR('b', 2, ...)`.
type ExportSyncFile<'a> = rustix::ioctl::Updater<
    'a,
    { rustix::ioctl::opcode::read_write::<DmaBufSyncFile>(b'b', 2) },
    DmaBufSyncFile,
>;

/// `DMA_BUF_IOCTL_IMPORT_SYNC_FILE`, `_IOW('b', 3, ...)`.
type ImportSyncFile = rustix::ioctl::Setter<
    { rustix::ioctl::opcode::write::<DmaBufSyncFile>(b'b', 3) },
    DmaBufSyncFile,
>;

/// A sync_file of the fences on `dmabuf` a writer waits for (Linux 6.0
/// on).
fn export_fences(dmabuf: &OwnedFd) -> Result<OwnedFd, std::io::Error> {
    let mut arg = DmaBufSyncFile {
        flags: DMA_BUF_SYNC_WRITE,
        fd: -1,
    };
    // SAFETY: the opcode is the one for this struct, which the kernel
    // reads and writes, and which outlives the call.
    unsafe { rustix::ioctl::ioctl(dmabuf, ExportSyncFile::new(&mut arg)) }?;
    if arg.fd < 0 {
        return Err(std::io::Error::other("no sync_file"));
    }
    // SAFETY: the kernel made the descriptor, ours to close.
    Ok(unsafe { OwnedFd::from_raw_fd(arg.fd) })
}

/// Has `dmabuf`'s next readers wait for `sync_file` (Linux 6.0 on).
fn import_into_dmabuf(dmabuf: &OwnedFd, sync_file: &OwnedFd) -> Result<(), String> {
    let arg = DmaBufSyncFile {
        flags: DMA_BUF_SYNC_WRITE,
        fd: sync_file.as_fd().as_raw_fd(),
    };
    // SAFETY: the opcode is the one for this struct, which the kernel only
    // reads; the descriptor in it is open for the call.
    unsafe { rustix::ioctl::ioctl(dmabuf, ImportSyncFile::new(arg)) }
        .map_err(|e| format!("DMA_BUF_IOCTL_IMPORT_SYNC_FILE: {e}"))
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

    #[test]
    fn a_buffer_that_comes_back_as_none_is_free_has_viz_draw_again() {
        let (releaser, releases) = buffer_releases();
        // Nothing waited for one: no redraw.
        assert!(!releaser.released(1));
        releases.0.lock().unwrap().starved = true;
        assert!(releaser.released(2));
        // Once.
        assert!(!releaser.released(3));
        assert_eq!(releases.0.lock().unwrap().ids, [1, 2, 3]);
    }
}
