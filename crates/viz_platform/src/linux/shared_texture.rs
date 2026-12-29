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
const KIND: ImageKind = ImageKind {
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
    on: Arc<Device>,
}

/// The device they are on. Each has a part in it, as they go to other threads and may
/// be there after whoever made them.
struct Device {
    vulkan: VulkanDevice,
    queue: wgpu::Queue,
    /// Held by whoever submits.
    submit_lock: Arc<Mutex<()>>,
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
        let Err((drawn, err)) = (unsafe { import_sync_file(&self.on.vulkan, self.ready, drawn) })
        else {
            return true;
        };
        tracing::warn!(%err, "viz_platform: a picture's fence is waited for on the CPU");
        let timeout = rustix::event::Timespec::try_from(SUBMISSION_TIMEOUT).ok();
        let mut waits = [rustix::event::PollFd::new(
            &drawn,
            rustix::event::PollFlags::IN,
        )];
        // A GPU that takes longer has hung: what is shown then doesn't matter.
        if let Err(err) = rustix::event::poll(&mut waits, timeout.as_ref()) {
            tracing::warn!(%err, "viz_platform: waiting for a picture's fence");
        }
        false
    }

    /// Submits the change of who the image is of, after `ready` if it `waits`.
    fn hand_over(&mut self, transfer: Transfer, waits: bool) {
        let Device {
            vulkan,
            queue,
            submit_lock,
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
mod tests {
    use std::os::fd::{BorrowedFd, FromRawFd as _};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use wgpu::hal::api::Vulkan;

    use super::super::{
        VulkanDriver, gpu_memory, request_device_exporting_sync_files, vulkan_driver,
    };
    use super::*;

    const LINEAR: u64 = 0;
    const MESAS_ON_THE_CPU: i32 = vk::DriverId::MESA_LLVMPIPE.as_raw();

    fn instance() -> wgpu::Instance {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::VULKAN;
        wgpu::Instance::new(descriptor)
    }

    /// Textures on each GPU here whose driver can share them, the CPU's too: none on a
    /// machine without any.
    fn on_each(instance: &wgpu::Instance) -> Vec<(wgpu::Adapter, SharedTextures)> {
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

    /// Work for a queue that only computes, which goes on while the one that draws does
    /// something else: a GPU does what is on one queue in turn, whoever waits.
    struct SlowWork {
        raw: ash::Device,
        /// When it is done: a sync_file.
        done: OwnedFd,
    }

    impl SlowWork {
        /// None where the GPU has no such queue.
        fn new(adapter: &wgpu::Adapter) -> Option<Self> {
            const LEN: u64 = 64 << 20;
            // SAFETY: everything is made here, of a device that is here alone, and is
            // used as Vulkan has it. It is let go of with the process, but for the
            // device, which is kept.
            unsafe {
                let hal = adapter.as_hal::<Vulkan>().unwrap();
                let instance = hal.shared_instance().raw_instance();
                let physical = hal.raw_physical_device();
                let families = instance.get_physical_device_queue_family_properties(physical);
                let family = families.iter().position(|family| {
                    let has = |flags| family.queue_flags.contains(flags);
                    has(vk::QueueFlags::COMPUTE) && !has(vk::QueueFlags::GRAPHICS)
                })?;
                let queues = [vk::DeviceQueueCreateInfo::default()
                    .queue_family_index(family as u32)
                    .queue_priorities(&[1.0])];
                let extensions = [ash::khr::external_semaphore_fd::NAME.as_ptr()];
                let info = vk::DeviceCreateInfo::default()
                    .queue_create_infos(&queues)
                    .enabled_extension_names(&extensions);
                let raw = instance.create_device(physical, &info, None).unwrap();
                let info = vk::BufferCreateInfo::default()
                    .size(LEN)
                    .usage(vk::BufferUsageFlags::TRANSFER_DST);
                let buffer = raw.create_buffer(&info, None).unwrap();
                let needs = raw.get_buffer_memory_requirements(buffer);
                let info = vk::MemoryAllocateInfo::default()
                    .allocation_size(needs.size)
                    .memory_type_index(needs.memory_type_bits.trailing_zeros());
                let memory = raw.allocate_memory(&info, None).unwrap();
                raw.bind_buffer_memory(buffer, memory, 0).unwrap();
                let info = vk::CommandPoolCreateInfo::default().queue_family_index(family as u32);
                let pool = raw.create_command_pool(&info, None).unwrap();
                let info = vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .command_buffer_count(1);
                let commands = raw.allocate_command_buffers(&info).unwrap();
                raw.begin_command_buffer(commands[0], &Default::default())
                    .unwrap();
                for with in 0..200 {
                    raw.cmd_fill_buffer(commands[0], buffer, 0, LEN, with);
                }
                raw.end_command_buffer(commands[0]).unwrap();
                let sync_file = vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD;
                let mut export = vk::ExportSemaphoreCreateInfo::default().handle_types(sync_file);
                let info = vk::SemaphoreCreateInfo::default().push_next(&mut export);
                let semaphores = [raw.create_semaphore(&info, None).unwrap()];
                let submit = vk::SubmitInfo::default()
                    .command_buffers(&commands)
                    .signal_semaphores(&semaphores);
                let queue = raw.get_device_queue(family as u32, 0);
                raw.queue_submit(queue, &[submit], vk::Fence::null())
                    .unwrap();
                let exports = ash::khr::external_semaphore_fd::Device::new(instance, &raw);
                let info = vk::SemaphoreGetFdInfoKHR::default()
                    .semaphore(semaphores[0])
                    .handle_type(sync_file);
                let done = OwnedFd::from_raw_fd(exports.get_semaphore_fd(&info).unwrap());
                Some(Self { raw, done })
            }
        }
    }

    impl Drop for SlowWork {
        fn drop(&mut self) {
            // SAFETY: nothing else uses the device's queue.
            unsafe { self.raw.device_wait_idle() }.unwrap();
        }
    }

    fn is_done(fence: BorrowedFd<'_>) -> bool {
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

    /// In a process of its own: when another test lets go of the GPU's memory, all that
    /// this process has the GPU do next waits for what it does already, and so for the
    /// other's work, asked to or not.
    #[test]
    fn the_gpu_waits_for_what_the_other_draws() {
        const INSIDE: &str = "VIZ_PLATFORM_TEST_ALONE";
        if std::env::var_os(INSIDE).is_none() {
            let name = "linux::shared_texture::tests::the_gpu_waits_for_what_the_other_draws";
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "--nocapture", name])
                .env(INSIDE, "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let instance = instance();
        for (adapter, textures) in on_each(&instance) {
            let name = adapter.get_info().name;
            let slow = || SlowWork::new(&adapter);
            let fence = |slow: &SlowWork| Some(slow.done.try_clone().unwrap());
            let texture = textures.make(Size::new(64, 64), &[LINEAR]).unwrap();
            let Some(one) = slow() else {
                eprintln!("skipped {name}: no queue of its own for the other's work");
                continue;
            };
            let acquired = texture.acquire(fence(&one));
            let was_done = is_done(one.done.as_fd());
            eprintln!("{name}: done before it was waited for: {was_done}");
            finish(&acquired.0);
            assert!(is_done(one.done.as_fd()), "{name}: it was read too early");

            // What it is waited for with is used again, and gone, only once it isn't
            // waited for any more.
            let waited = |slow: &SlowWork, began: Instant| {
                is_done(slow.done.as_fd()) || began.elapsed() >= SUBMISSION_TIMEOUT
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
}
