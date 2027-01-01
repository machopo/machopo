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

use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex};

use ash::vk;
use gfx::{Color, Size};

use super::vulkan::{
    DmabufPlane, Here, ImageKind, LINEAR, Transfer, VulkanDevice, export, export_sync_file,
    import_sync_file, record_barrier, stage_signal, stage_wait, unstage_signal, unstage_wait,
    vulkan_device,
};
use crate::presenter::{DeviceNeeds, FrameTarget, PlatformPresenter, PresentError, sanitize_scale};

/// The most buffers a window drawn in a GPU process has (Chromium's
/// `BufferQueue` has as many): one the compositor shows, one waiting to
/// be, one being drawn.
pub const MAX_BUFFERS: usize = 3;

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
                // SAFETY: `create_buffer` made both, and the buffer goes.
                unsafe {
                    vulkan.destroy_semaphores(
                        &[buffer.signal, buffer.wait],
                        buffer.last_submission.as_ref(),
                    );
                }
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
        let kind = image_kind(self.readback);
        let exported = export(vulkan, size, &kind, &self.modifiers).map_err(|err| {
            tracing::error!(%err, ?size, "viz_platform: can't make a dmabuf to draw into");
            PresentError::SkipFrame
        })?;
        let browsers = exported.dmabuf.try_clone().map_err(|err| {
            tracing::error!(%err, "viz_platform: can't share a dmabuf");
            PresentError::SkipFrame
        })?;
        let semaphores = create_semaphores(vulkan).map_err(|err| {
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
                Err((_, err)) => {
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
        unsafe {
            record_barrier(
                &mut encoder,
                vulkan,
                buffer.image,
                Here::Drawn,
                Transfer::Acquire,
            )
        };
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
        let vulkan = vulkan_device(device)?;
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

    fn buffers(&self) -> u32 {
        // No more than `MAX_BUFFERS`.
        u32::try_from(self.buffers.len()).unwrap_or(u32::MAX)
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
        unsafe {
            record_barrier(
                &mut release,
                vulkan,
                buffer.image,
                Here::Drawn,
                Transfer::Release,
            )
        };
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

/// What a window's buffers are: B8G8R8A8 to draw to, and to copy from if `readback`.
fn image_kind(readback: bool) -> ImageKind {
    let mut kind = ImageKind {
        label: "viz dmabuf",
        format: vk::Format::B8G8R8A8_UNORM,
        usage: vk::ImageUsageFlags::COLOR_ATTACHMENT,
        wgpu_format: wgpu::TextureFormat::Bgra8Unorm,
        wgpu_usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        hal_usage: wgpu::TextureUses::COLOR_TARGET,
        initially: wgpu::TextureUses::UNINITIALIZED,
    };
    if readback {
        kind.usage |= vk::ImageUsageFlags::TRANSFER_SRC;
        kind.wgpu_usage |= wgpu::TextureUsages::COPY_SRC;
        kind.hal_usage |= wgpu::TextureUses::COPY_SRC;
    }
    kind
}

/// A buffer's two binary semaphores: one whose payload exports as a
/// sync_file, and one to import a sync_file into.
fn create_semaphores(vulkan: &VulkanDevice) -> Result<(vk::Semaphore, vk::Semaphore), String> {
    let signal = vulkan.create_semaphore(true)?;
    match vulkan.create_semaphore(false) {
        Ok(wait) => Ok((signal, wait)),
        Err(err) => {
            // SAFETY: just made, and used by nothing.
            unsafe { vulkan.destroy_semaphores(&[signal], None) };
            Err(err)
        }
    }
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
