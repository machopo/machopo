//! What the tests of a decoder's pictures need of the GPU, those of the crates above
//! too.

use std::os::fd::{FromRawFd as _, OwnedFd};

use ash::vk;
use wgpu::hal::api::Vulkan;

use super::shared_texture::has_wait;
use super::vulkan::{stage_wait, vulkan_device};

/// How long the GPU may take, let go on, for what it was held at.
const TIMEOUT_NS: u64 = 30_000_000_000;

/// Holds a queue of wgpu's: what is submitted to it next isn't done till this is
/// dropped. Only one more should be: wgpu has each wait for the one before, and Mesa
/// takes that only once the one before has gone to the GPU, so another would wait here.
pub struct HeldQueue {
    device: ash::Device,
    /// A timeline: the queue goes on at 1, and is past it at 2.
    semaphore: vk::Semaphore,
    /// It has the device, which is there as long.
    queue: wgpu::Queue,
}

impl HeldQueue {
    pub fn new(queue: &wgpu::Queue) -> Result<Self, String> {
        // SAFETY: nothing is destroyed through it.
        let hal = unsafe { queue.as_hal::<Vulkan>() }.ok_or("not a queue of Vulkan's")?;
        let device = hal.raw_device().clone();
        let mut timeline = vk::SemaphoreTypeCreateInfo::default()
            .semaphore_type(vk::SemaphoreType::TIMELINE)
            .initial_value(0);
        let info = vk::SemaphoreCreateInfo::default().push_next(&mut timeline);
        // SAFETY: of the queue's device, which has them, as every one of Vulkan 1.2
        // does and wgpu asks for what there is. Destroyed once the queue is past it
        // (`drop`).
        let semaphore = unsafe { device.create_semaphore(&info, None) }
            .map_err(|err| format!("vkCreateSemaphore: {err}"))?;
        hal.add_wait_semaphore(semaphore, Some(1), vk::PipelineStageFlags::ALL_COMMANDS);
        hal.add_signal_semaphore(semaphore, Some(2));
        drop(hal);
        Ok(Self {
            device,
            semaphore,
            queue: queue.clone(),
        })
    }
}

impl Drop for HeldQueue {
    fn drop(&mut self) {
        // SAFETY: nothing is destroyed through it.
        let is_in_none = unsafe { self.queue.as_hal::<Vulkan>() }.is_some_and(|hal| {
            hal.remove_signal_semaphore(self.semaphore) && hal.remove_wait_semaphore(self.semaphore)
        });
        let semaphores = [self.semaphore];
        let go_on = vk::SemaphoreSignalInfo::default()
            .semaphore(self.semaphore)
            .value(1);
        let past = vk::SemaphoreWaitInfo::default()
            .semaphores(&semaphores)
            .values(&[2]);
        // SAFETY: the semaphore is this one's, and nothing else signals 1. It is
        // destroyed only if what was submitted with it, which was one or none, is done.
        unsafe {
            let is_done = if is_in_none {
                Ok(())
            } else {
                let went_on = self.device.signal_semaphore(&go_on);
                went_on.and_then(|()| self.device.wait_semaphores(&past, TIMEOUT_NS))
            };
            match is_done {
                Ok(()) => self.device.destroy_semaphore(self.semaphore, None),
                Err(err) => tracing::warn!(%err, "viz_platform: letting a queue go on"),
            }
        }
    }
}

/// Work for a queue that only computes, which goes on while the one that draws does
/// something else: a GPU does what is on one queue in turn, whoever waits. Unlike for a
/// [`HeldQueue`], another driver can be told at once to wait for what waits for it.
pub struct SlowWork {
    raw: ash::Device,
    /// When it is done: a sync_file.
    done: OwnedFd,
}

impl SlowWork {
    /// None where the GPU has no such queue. It takes a part of a second.
    pub fn new(adapter: &wgpu::Adapter) -> Result<Option<Self>, String> {
        const LEN: u64 = 64 << 20;
        let made = || {
            // SAFETY: everything is made here, of a device that is here alone, and is
            // used as Vulkan has it. It is let go of with the process, but for the
            // device, which is kept.
            unsafe {
                let Some(hal) = adapter.as_hal::<Vulkan>() else {
                    return Ok(None);
                };
                let instance = hal.shared_instance().raw_instance();
                let physical = hal.raw_physical_device();
                let families = instance.get_physical_device_queue_family_properties(physical);
                let its = (0..).zip(&families).find(|(_, family)| {
                    let has = |flags| family.queue_flags.contains(flags);
                    has(vk::QueueFlags::COMPUTE) && !has(vk::QueueFlags::GRAPHICS)
                });
                let Some((family, _)) = its else {
                    return Ok(None);
                };
                let queues = [vk::DeviceQueueCreateInfo::default()
                    .queue_family_index(family)
                    .queue_priorities(&[1.0])];
                let extensions = [ash::khr::external_semaphore_fd::NAME.as_ptr()];
                let info = vk::DeviceCreateInfo::default()
                    .queue_create_infos(&queues)
                    .enabled_extension_names(&extensions);
                let raw = instance.create_device(physical, &info, None)?;
                let info = vk::BufferCreateInfo::default()
                    .size(LEN)
                    .usage(vk::BufferUsageFlags::TRANSFER_DST);
                let buffer = raw.create_buffer(&info, None)?;
                let needs = raw.get_buffer_memory_requirements(buffer);
                let info = vk::MemoryAllocateInfo::default()
                    .allocation_size(needs.size)
                    .memory_type_index(needs.memory_type_bits.trailing_zeros());
                let memory = raw.allocate_memory(&info, None)?;
                raw.bind_buffer_memory(buffer, memory, 0)?;
                let info = vk::CommandPoolCreateInfo::default().queue_family_index(family);
                let pool = raw.create_command_pool(&info, None)?;
                let info = vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .command_buffer_count(1);
                let all = raw.allocate_command_buffers(&info)?;
                for commands in &all {
                    raw.begin_command_buffer(*commands, &Default::default())?;
                    for with in 0..200 {
                        raw.cmd_fill_buffer(*commands, buffer, 0, LEN, with);
                    }
                    raw.end_command_buffer(*commands)?;
                }
                let sync_file = vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD;
                let mut export = vk::ExportSemaphoreCreateInfo::default().handle_types(sync_file);
                let info = vk::SemaphoreCreateInfo::default().push_next(&mut export);
                let semaphore = raw.create_semaphore(&info, None)?;
                let semaphores = [semaphore];
                let submit = vk::SubmitInfo::default()
                    .command_buffers(&all)
                    .signal_semaphores(&semaphores);
                let queue = raw.get_device_queue(family, 0);
                raw.queue_submit(queue, &[submit], vk::Fence::null())?;
                let exports = ash::khr::external_semaphore_fd::Device::new(instance, &raw);
                let info = vk::SemaphoreGetFdInfoKHR::default()
                    .semaphore(semaphore)
                    .handle_type(sync_file);
                let done = OwnedFd::from_raw_fd(exports.get_semaphore_fd(&info)?);
                Ok(Some(Self { raw, done }))
            }
        };
        made().map_err(|err: vk::Result| format!("work for the GPU: {err}"))
    }

    pub fn is_done(&self) -> bool {
        let mut waits = [rustix::event::PollFd::new(
            &self.done,
            rustix::event::PollFlags::IN,
        )];
        rustix::event::poll(&mut waits, Some(&Default::default())) == Ok(1)
    }

    /// For another to wait for it.
    pub fn fence(&self) -> Result<OwnedFd, String> {
        self.done.try_clone().map_err(|err| err.to_string())
    }

    /// What is submitted to `queue`, of `device`'s, from now on waits for it. By this thread:
    /// nobody else submits anything to it meanwhile.
    pub fn holds(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Result<(), String> {
        let vulkan = vulkan_device(device)?;
        // Never destroyed: a few tests have one each.
        let semaphore = vulkan.create_semaphore(false)?;
        // SAFETY: it was made just now, on the device, and is in no submission.
        if !unsafe { has_wait(&vulkan, semaphore, self.fence()?) } {
            return Err("the driver takes no sync_file".to_owned());
        }
        // SAFETY: it has something to wait for, which nothing else waits for with it, and
        // it isn't destroyed.
        if unsafe { stage_wait(queue, semaphore) } {
            Ok(())
        } else {
            Err("not a queue of Vulkan's".to_owned())
        }
    }
}

impl Drop for SlowWork {
    fn drop(&mut self) {
        // SAFETY: nothing else uses the device's queue.
        if let Err(err) = unsafe { self.raw.device_wait_idle() } {
            tracing::warn!(%err, "viz_platform: waiting for slow work");
        }
    }
}
