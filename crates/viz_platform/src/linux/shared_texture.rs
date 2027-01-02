//! Textures that another driver on the same GPU draws to and this device samples, one
//! after the other: WebGL's pictures, which ANGLE draws with a device of its own
//! (Chromium's `OzoneImageBacking`, of a `NativePixmapDmaBuf`).
//!
//! A texture is a [`SharedTexture`] while it is the other driver's, and an
//! [`AcquiredTexture`] while it is this device's. Each is had by whoever may use it
//! then, so that neither draws to it while the other reads.

use std::os::fd::{AsFd as _, BorrowedFd, OwnedFd};
use std::sync::{Arc, Mutex};

use ash::vk;
use gfx::Size;

use super::vulkan::{
    DmabufPlane, Here, ImageKind, SUBMISSION_TIMEOUT, Transfer, VulkanDevice, export,
    import_sync_file, record_barrier, stage_wait, unstage_wait, vulkan_device,
};

/// What they are: R8G8B8A8, which is what WebGL draws. Both devices make an image of the
/// memory for the same uses, as how it is laid out may depend on them; these are
/// ANGLE's (`DmaBufImageSiblingVkLinux`).
pub(super) const KIND: ImageKind = ImageKind {
    label: "viz shared texture",
    format: vk::Format::R8G8B8A8_UNORM,
    usage: vk::ImageUsageFlags::from_raw(
        vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw()
            | vk::ImageUsageFlags::SAMPLED.as_raw()
            | vk::ImageUsageFlags::TRANSFER_SRC.as_raw()
            | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
    ),
    wgpu_format: wgpu::TextureFormat::Rgba8Unorm,
    wgpu_usage: wgpu::TextureUsages::TEXTURE_BINDING,
    hal_usage: wgpu::TextureUses::RESOURCE,
    initially: wgpu::TextureUses::RESOURCE,
};

/// Makes them, all on one device.
pub struct SharedTextures {
    pub(super) on: Arc<Device>,
}

/// The device they are on. Each has a part in it, as they go to other threads and may
/// be there after whoever made them.
pub(super) struct Device {
    pub(super) vulkan: VulkanDevice,
    pub(super) queue: wgpu::Queue,
    /// Held by whoever submits.
    pub(super) submit_lock: Arc<Mutex<()>>,
    /// Whether it draws on the CPU, as Mesa's lavapipe: that ends the pass it is drawing when a
    /// sync_file is exported, on the thread that asks and with no lock of its own. What others
    /// submit then may be left out or drawn twice, so none do till it is exported.
    pub(super) is_cpu: bool,
}

impl SharedTextures {
    /// An error if `device` can't share an image's memory
    /// ([`request_device_exporting_sync_files`](super::request_device_exporting_sync_files)
    /// makes one that can). Every submission to `queue` is made with `submit_lock` held.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        submit_lock: &Arc<Mutex<()>>,
    ) -> Result<Self, String> {
        let on = Device {
            vulkan: vulkan_device(device)?,
            queue: queue.clone(),
            submit_lock: submit_lock.clone(),
            is_cpu: device.adapter_info().device_type == wgpu::DeviceType::Cpu,
        };
        Ok(Self { on: Arc::new(on) })
    }

    /// One of `size`, laid out in one of the ways that the other driver `takes`
    /// (`DRM_FORMAT_MOD_*`). It is the other's first. What is in it is anything, maybe
    /// what another program left there: the other is to draw over all of it before it is
    /// acquired.
    pub fn make(&self, size: Size, takes: &[u64]) -> Result<SharedTexture, String> {
        if size.width == 0 || size.height == 0 {
            return Err(format!("no texture is {size:?}"));
        }
        let vulkan = &self.on.vulkan;
        let ready = vulkan.create_semaphore(false)?;
        let exported = export(vulkan, size, &KIND, takes).inspect_err(|_| {
            // SAFETY: just made, and used by nothing.
            unsafe { vulkan.destroy_semaphores(&[ready], None) };
        })?;
        Ok(SharedTexture(Shared {
            on: self.on.clone(),
            texture: exported.texture,
            image: exported.image,
            dmabuf: exported.dmabuf,
            size,
            modifier: exported.modifier,
            planes: exported.planes,
            ready,
            last_submission: None,
        }))
    }
}

/// A texture that is the other driver's to draw to.
pub struct SharedTexture(Shared);

/// A texture that is this device's to sample.
pub struct AcquiredTexture(Shared);

struct Shared {
    on: Arc<Device>,
    /// It has the image, and the image's memory.
    texture: wgpu::Texture,
    image: vk::Image,
    dmabuf: OwnedFd,
    size: Size,
    modifier: u64,
    planes: Vec<DmabufPlane>,
    /// What the GPU waits for before this device's reads: each time, what the other
    /// driver gave.
    ready: vk::Semaphore,
    /// The last that the image or `ready` was in without wgpu knowing.
    last_submission: Option<wgpu::SubmissionIndex>,
}

/// Where a texture's pixels are, as the driver that made it laid them out.
#[derive(Debug, Clone, Copy)]
pub struct SharedMemory<'a> {
    pub dmabuf: BorrowedFd<'a>,
    pub size: Size,
    pub modifier: u64,
    pub planes: &'a [DmabufPlane],
}

impl SharedTexture {
    pub fn memory(&self) -> SharedMemory<'_> {
        SharedMemory {
            dmabuf: self.0.dmabuf.as_fd(),
            size: self.0.size,
            modifier: self.0.modifier,
            planes: &self.0.planes,
        }
    }

    /// Has it be this device's, what is submitted from now on. The GPU waits for `drawn`
    /// first, a sync_file of the other driver's work on it; without one that is done
    /// already.
    pub fn acquire(self, drawn: Option<OwnedFd>) -> AcquiredTexture {
        let mut shared = self.0;
        // `ready` was in that one: it is waited for once each time.
        shared.on.vulkan.wait_for(shared.last_submission.as_ref());
        let is_ready_set = drawn.is_some_and(|drawn| shared.set_ready(drawn));
        shared.hand_over(Transfer::Acquire, is_ready_set);
        AcquiredTexture(shared)
    }
}

impl AcquiredTexture {
    /// To be sampled only by what is submitted before it is released.
    pub fn texture(&self) -> &wgpu::Texture {
        &self.0.texture
    }

    /// Has it be the other driver's again, once the GPU has done all that was submitted
    /// till now: before that, the other isn't to be given it.
    pub fn release(self) -> SharedTexture {
        let mut shared = self.0;
        shared.hand_over(Transfer::Release, false);
        SharedTexture(shared)
    }
}

impl Shared {
    /// Has `ready` be signalled as `drawn` is: whether it will be. If the driver doesn't
    /// take it, `drawn` is waited for here.
    fn set_ready(&self, drawn: OwnedFd) -> bool {
        // SAFETY: `ready` is of this device, and the last submission it was in is done
        // (`acquire`).
        unsafe { has_wait(&self.on.vulkan, self.ready, drawn) }
    }

    /// Submits the change of who the image is of, after `ready` if it `waits`.
    fn hand_over(&mut self, transfer: Transfer, waits: bool) {
        let Device {
            vulkan,
            queue,
            submit_lock,
            is_cpu: _,
        } = &*self.on;
        let mut encoder = vulkan
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("shared texture's handing over"),
            });
        // SAFETY: recorded into the command buffer that wgpu opened for this encoder.
        // The image is there till this is dropped, which waits for the submission. It is
        // in the layout that `Here::Sampled` says while it is this device's, as wgpu
        // samples it only (`KIND`), and in the other's the rest of the time.
        unsafe {
            record_barrier(&mut encoder, vulkan, self.image, Here::Sampled, transfer);
        }
        let commands = encoder.finish();
        let _submitting = submit_lock.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the next submission is the one just below, as each holds the lock.
        // `ready` has a signal to wait for (`set_ready`), which nothing else waits for.
        let is_staged = waits && unsafe { stage_wait(queue, self.ready) };
        let submission = queue.submit([commands]);
        // SAFETY: as above.
        if is_staged && unsafe { unstage_wait(queue, self.ready) } {
            // The device is lost.
            tracing::debug!("viz_platform: a picture was not acquired");
        }
        self.last_submission = Some(submission);
    }
}

/// Has the next wait for `semaphore` be one for `fence`, a sync_file: whether it is. If the
/// driver doesn't take it, `fence` is waited for here.
///
/// # Safety
///
/// `semaphore` is one of `vulkan`'s, and in no submission that isn't done.
pub(super) unsafe fn has_wait(
    vulkan: &VulkanDevice,
    semaphore: vk::Semaphore,
    fence: OwnedFd,
) -> bool {
    // SAFETY: the caller's.
    let Err((fence, err)) = (unsafe { import_sync_file(vulkan, semaphore, fence) }) else {
        return true;
    };
    tracing::warn!(%err, "viz_platform: another driver's fence is waited for on the CPU");
    wait_for_sync_file(&fence);
    false
}

/// Waits till the GPU did what `fence` is of, a sync_file: for a driver that takes none.
pub fn wait_for_sync_file(fence: &OwnedFd) {
    let timeout = rustix::event::Timespec::try_from(SUBMISSION_TIMEOUT).ok();
    let mut waits = [rustix::event::PollFd::new(
        fence,
        rustix::event::PollFlags::IN,
    )];
    // A GPU that takes longer has hung: what is shown then doesn't matter.
    if let Err(err) = rustix::event::poll(&mut waits, timeout.as_ref()) {
        tracing::warn!(%err, "viz_platform: waiting for another driver's fence");
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: `ready` was made by `create_semaphore`, and goes. This waits for the
        // last submission, which has the image in it too: the texture goes after.
        unsafe {
            self.on
                .vulkan
                .destroy_semaphores(&[self.ready], self.last_submission.as_ref());
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::os::fd::BorrowedFd;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use super::super::test_decoder::SlowWork;
    use super::super::{
        VulkanDriver, gpu_memory, gpu_memory_in_use, request_device_exporting_sync_files,
        vulkan_driver,
    };
    use super::*;

    pub const LINEAR: u64 = 0;
    const MESAS_ON_THE_CPU: i32 = vk::DriverId::MESA_LLVMPIPE.as_raw();

    pub fn instance() -> wgpu::Instance {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::VULKAN;
        wgpu::Instance::new(descriptor)
    }

    /// Textures on each GPU here whose driver can share them, the CPU's too: none on a
    /// machine without any.
    pub fn on_each(instance: &wgpu::Instance) -> Vec<(wgpu::Adapter, SharedTextures)> {
        let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
        let mut all = Vec::new();
        for adapter in adapters {
            let made = request_device_exporting_sync_files(&adapter, &Default::default())
                .and_then(|(device, queue)| SharedTextures::new(&device, &queue, &Arc::default()));
            match made {
                Ok(textures) => all.push((adapter, textures)),
                Err(err) => eprintln!("skipped {}: {err}", adapter.get_info().name),
            }
        }
        all
    }

    #[test]
    fn a_texture_is_where_the_driver_says() {
        for (adapter, textures) in on_each(&instance()) {
            let name = adapter.get_info().name;
            // Mesa's driver on the CPU draws 4 rows at a time, past the last: there is
            // room for them, which 320 by 150 has only if it is made.
            let on_the_cpu = vulkan_driver(&adapter).unwrap().id == MESAS_ON_THE_CPU;
            for size in [
                Size::new(1, 1),
                Size::new(65, 3),
                Size::new(320, 150),
                Size::new(1920, 1080),
            ] {
                let texture = textures.make(size, &[LINEAR]).unwrap();
                let memory = texture.memory();
                assert_eq!((memory.size, memory.modifier), (size, LINEAR));
                let [plane] = memory.planes else {
                    panic!("{name}: {memory:?}");
                };
                assert!(plane.stride >= size.width * 4, "{name}: {memory:?}");
                assert_eq!(plane.stride % 256, 0, "{name}: {memory:?}");
                let there = rustix::fs::seek(memory.dmabuf, rustix::fs::SeekFrom::End(0)).unwrap();
                let rows = if on_the_cpu {
                    size.height.next_multiple_of(4)
                } else {
                    size.height
                };
                let end = u64::from(plane.offset) + u64::from(plane.stride * rows);
                assert!(there >= end, "{name}: {there} bytes for {memory:?}");
                let acquired = texture.acquire(None);
                let texture = acquired.texture();
                assert_eq!(
                    (texture.width(), texture.height()),
                    (size.width, size.height)
                );
                assert_eq!(texture.format(), wgpu::TextureFormat::Rgba8Unorm);
            }
            let made = |size, takes: &[u64]| textures.make(size, takes).is_ok();
            assert!(!made(Size::new(0, 8), &[LINEAR]));
            assert!(!made(Size::new(8, 0), &[LINEAR]));
            assert!(!made(Size::new(1 << 20, 8), &[LINEAR]));
            assert!(!made(Size::new(8, 8), &[]));
            // Nobody's layout.
            assert!(!made(Size::new(8, 8), &[0x00ff_ffff_7fff_fffe]));
        }
    }

    /// Back and forth, on other threads, and gone in either's hands: nothing is left.
    #[test]
    fn a_texture_goes_from_one_to_the_other() {
        let instance = instance();
        let there = || {
            let report = instance.generate_report().unwrap();
            report.hub_report().textures.num_kept_from_user
        };
        for (_, textures) in on_each(&instance) {
            let size = Size::new(64, 64);
            let [one, other] = [(); 2].map(|()| textures.make(size, &[LINEAR]).unwrap());
            assert_eq!(there(), 2);
            let (one, other) = std::thread::spawn(move || {
                let mut one = one;
                for _ in 0..8 {
                    one = one.acquire(None).release();
                }
                (one, other.acquire(None))
            })
            .join()
            .unwrap();
            drop(textures);
            drop(one);
            assert_eq!(there(), 1);
            drop(other);
            assert_eq!(there(), 0);
        }
    }

    pub fn is_done(fence: BorrowedFd<'_>) -> bool {
        let mut waits = [rustix::event::PollFd::new(
            &fence,
            rustix::event::PollFlags::IN,
        )];
        rustix::event::poll(&mut waits, Some(&Default::default())).unwrap() == 1
    }

    /// Waits for the last submission that it was in.
    fn finish(texture: &Shared) {
        let wait = wgpu::PollType::Wait {
            submission_index: texture.last_submission.clone(),
            timeout: Some(Duration::from_secs(30)),
        };
        texture.on.vulkan.device.poll(wait).unwrap();
    }

    /// Whether this is a process for the test `name` alone; if not, it passes in one.
    pub fn is_alone(name: &str) -> bool {
        const INSIDE: &str = "VIZ_PLATFORM_TEST_ALONE";
        let is_alone = std::env::var_os(INSIDE).is_some();
        if !is_alone {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "--nocapture", name])
                .env(INSIDE, "1")
                .status()
                .unwrap();
            assert!(status.success());
        }
        is_alone
    }

    /// In a process of its own: when another test lets go of the GPU's memory, all that
    /// this process has the GPU do next waits for what it does already, and so for the
    /// other's work, asked to or not.
    #[test]
    fn the_gpu_waits_for_what_the_other_draws() {
        let name = "linux::shared_texture::tests::the_gpu_waits_for_what_the_other_draws";
        if !is_alone(name) {
            return;
        }
        let instance = instance();
        for (adapter, textures) in on_each(&instance) {
            let name = adapter.get_info().name;
            let slow = || SlowWork::new(&adapter).unwrap();
            let fence = |slow: &SlowWork| Some(slow.fence().unwrap());
            let texture = textures.make(Size::new(64, 64), &[LINEAR]).unwrap();
            let Some(one) = slow() else {
                eprintln!("skipped {name}: no queue of its own for the other's work");
                continue;
            };
            let acquired = texture.acquire(fence(&one));
            let was_done = one.is_done();
            eprintln!("{name}: done before it was waited for: {was_done}");
            finish(&acquired.0);
            assert!(one.is_done(), "{name}: it was read too early");

            // What it is waited for with is used again, and gone, only once it isn't
            // waited for any more.
            let waited = |slow: &SlowWork, began: Instant| {
                slow.is_done() || began.elapsed() >= SUBMISSION_TIMEOUT
            };
            let (began, other) = (Instant::now(), slow().unwrap());
            let texture = acquired.release().acquire(fence(&other)).release();
            let acquired = texture.acquire(None);
            assert!(waited(&other, began), "{name}: used again too early");
            let (began, last) = (Instant::now(), slow().unwrap());
            drop(acquired.release().acquire(fence(&last)));
            assert!(waited(&last, began), "{name}: gone too early");
        }
    }

    /// RADV takes only sync_files, and what else says when it is ready is waited for
    /// here. lavapipe takes it, and waits for it as for one.
    #[test]
    fn a_fence_that_the_driver_does_not_take_is_waited_for() {
        for (adapter, textures) in on_each(&instance()) {
            let name = adapter.get_info().name;
            let mut texture = textures.make(Size::new(64, 64), &[LINEAR]).unwrap().0;
            let (reader, writer) = std::io::pipe().unwrap();
            let is_drawn = AtomicBool::new(false);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    std::thread::sleep(Duration::from_millis(50));
                    is_drawn.store(true, Ordering::Release);
                    drop(writer);
                });
                let began = Instant::now();
                if texture.set_ready(reader.into()) {
                    texture.hand_over(Transfer::Acquire, true);
                    finish(&texture);
                }
                let gave_up = began.elapsed() >= SUBMISSION_TIMEOUT;
                assert!(is_drawn.load(Ordering::Acquire) || gave_up, "{name}");
            });
        }
    }

    #[test]
    fn a_driver_says_which_it_is() {
        let instance = instance();
        let drivers = |instance: &wgpu::Instance| -> Vec<VulkanDriver> {
            pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
                .iter()
                .filter_map(vulkan_driver)
                .collect()
        };
        let all = drivers(&instance);
        for driver in &all {
            assert_eq!(driver.version.0, 1, "{driver:?}");
            assert!(driver.version.1 >= 1, "{driver:?}");
            assert_ne!(driver.id, 0, "{driver:?}");
            assert_ne!(driver.device_uuid, [0; 16], "{driver:?}");
            let same = all.iter().filter(|other| other == &driver).count();
            assert_eq!(same, 1, "{all:?}");
        }
        // As any other in the process has it.
        assert_eq!(drivers(&super::tests::instance()), all);
        for adapter in pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN)) {
            let is_on_the_cpu = adapter.get_info().driver == "llvmpipe";
            let driver = vulkan_driver(&adapter).unwrap();
            assert_eq!(driver.id == MESAS_ON_THE_CPU, is_on_the_cpu);
        }
    }

    /// No GPU that has Vulkan 1.3 has less than 256 MiB, and none a TiB.
    #[test]
    fn a_gpu_has_so_much_memory() {
        for adapter in pollster::block_on(instance().enumerate_adapters(wgpu::Backends::VULKAN)) {
            let memory = gpu_memory(&adapter).unwrap();
            let name = adapter.get_info().name;
            assert!(((1 << 28)..(1 << 40)).contains(&memory), "{name}: {memory}");
        }
    }

    /// What is made on a device is in it, where the driver can say: one on the CPU can't.
    /// Other tests make things at the same time, smaller ones.
    #[test]
    fn what_is_made_is_in_use() {
        for adapter in pollster::block_on(instance().enumerate_adapters(wgpu::Backends::VULKAN)) {
            let wgpu::AdapterInfo {
                name, device_type, ..
            } = adapter.get_info();
            let Some(before) = gpu_memory_in_use(&adapter) else {
                continue;
            };
            assert_ne!(device_type, wgpu::DeviceType::Cpu, "{name}: {before}");
            let descriptor = wgpu::DeviceDescriptor::default();
            let (device, _queue) = pollster::block_on(adapter.request_device(&descriptor)).unwrap();
            let _made = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 128 << 20,
                usage: wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let after = gpu_memory_in_use(&adapter).unwrap();
            assert!(after >= before + (64 << 20), "{name}: {before} to {after}");
        }
    }
}
