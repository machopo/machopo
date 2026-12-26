//! What the tests of a decoder's pictures need of the GPU, those of the crates above
//! too.

use ash::vk;
use wgpu::hal::api::Vulkan;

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
