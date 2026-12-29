//! Textures that this device draws to and another driver on the same GPU samples, in turns: a
//! video's pictures, for the textures of WebGL's that show them, which ANGLE has on a device
//! of its own (Chromium's `OzoneImageBacking`, as its `PaintCanvasVideoRenderer` draws a
//! video to it). The other way round from [`SharedTexture`](super::SharedTexture).

use std::collections::VecDeque;
use std::os::fd::{AsFd as _, OwnedFd};
use std::sync::Arc;
use std::time::Duration;

use ash::vk;
use gfx::Size;

use super::shared_texture::{Device, SharedMemory, SharedTextures, has_wait};
use super::vulkan::{
    Exported, Here, ImageKind, Transfer, export, export_sync_file, record_barrier, stage_signal,
    stage_wait, unstage_signal, unstage_wait,
};

/// What they are: as [`SharedTexture`](super::SharedTexture)s, but drawn to here.
const KIND: ImageKind = ImageKind {
    label: "viz lent texture",
    wgpu_usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
    hal_usage: wgpu::TextureUses::COLOR_TARGET,
    initially: wgpu::TextureUses::COLOR_TARGET,
    ..super::shared_texture::KIND
};

/// How many times one is drawn to before the GPU did the first of them. This waits if it is
/// further behind: nobody who shows a video ever is.
const MOST_TURNS: usize = 8;

impl SharedTextures {
    /// One of `size` for this device to draw to and the other to sample, laid out in one of
    /// the ways that the other `takes`. As with [`make`](Self::make), what is in it is
    /// anything: the other samples it only once it is drawn to.
    pub fn make_lent(&self, size: Size, takes: &[u64]) -> Result<LentTexture, String> {
        if size.width == 0 || size.height == 0 {
            return Err(format!("no texture is {size:?}"));
        }
        Ok(LentTexture {
            exported: export(&self.on.vulkan, size, &KIND, takes)?,
            size,
            on: self.on.clone(),
            turns: VecDeque::new(),
        })
    }
}

/// A texture that is the other driver's to sample, but for what [`draw`](Self::draw) does.
pub struct LentTexture {
    exported: Exported,
    size: Size,
    on: Arc<Device>,
    /// The last times that it was drawn to, the first of them first.
    turns: VecDeque<Turn>,
}

/// What the submission that draws to it once waits for and what it signals, till it is done.
struct Turn {
    read: vk::Semaphore,
    drawn: vk::Semaphore,
    submission: Option<wgpu::SubmissionIndex>,
}

impl LentTexture {
    pub fn memory(&self) -> SharedMemory<'_> {
        SharedMemory {
            dmabuf: self.exported.dmabuf.as_fd(),
            size: self.size,
            modifier: self.exported.modifier,
            planes: &self.exported.planes,
        }
    }

    /// To be drawn to only by what [`draw`](Self::draw) is given.
    pub fn target(&self) -> &wgpu::Texture {
        &self.exported.texture
    }

    /// Submits `commands`, which draw to all of it. The GPU waits for `read` first, a
    /// sync_file of what the other had it do with it; without one that is done already. The
    /// other is to have the GPU wait for what is given, or, without one, it is drawn.
    pub fn draw(
        &mut self,
        read: Option<OwnedFd>,
        commands: wgpu::CommandBuffer,
    ) -> Result<Option<OwnedFd>, String> {
        let mut turn = self.turn()?;
        let vulkan = &self.on.vulkan;
        // SAFETY: the semaphore is of this device, and the submission it was in is done
        // (`turn`).
        let waits = read.is_some_and(|read| unsafe { has_wait(vulkan, turn.read, read) });
        let hand_over = |transfer| {
            let label = Some("lent texture's handing over");
            let described = wgpu::CommandEncoderDescriptor { label };
            let mut encoder = vulkan.device.create_command_encoder(&described);
            // SAFETY: recorded into the command buffer that wgpu opened for this encoder.
            // The image is there till this is dropped, which waits for the submission. wgpu
            // only ever draws to it (`KIND`), and so has it in the layout that `Here::Drawn`
            // says between the two; the rest of the time it is in the other's.
            unsafe {
                record_barrier(
                    &mut encoder,
                    vulkan,
                    self.exported.image,
                    Here::Drawn,
                    transfer,
                );
            }
            encoder.finish()
        };
        let commands = [
            hand_over(Transfer::Acquire),
            commands,
            hand_over(Transfer::Release),
        ];
        let queue = &self.on.queue;
        let submitting = self.on.submit_lock.lock();
        let submitting = submitting.unwrap_or_else(|e| e.into_inner());
        // SAFETY: the next submission is the one just below, as each holds the lock. The one
        // has a signal to wait for (`has_wait`), which nothing else waits for, and the other
        // none, as the last was exported (or it is another one's).
        let waits = waits && unsafe { stage_wait(queue, turn.read) };
        // SAFETY: as above.
        unsafe { stage_signal(queue, turn.drawn) };
        turn.submission = Some(queue.submit(commands));
        // SAFETY: as above.
        let is_lost = unsafe { unstage_signal(queue, turn.drawn) };
        // SAFETY: as above.
        if waits && unsafe { unstage_wait(queue, turn.read) } || is_lost {
            drop(submitting);
            self.turns.push_back(turn);
            return Err("the device is lost".to_owned());
        }
        drop(submitting);
        // SAFETY: the submission that was just made signals it.
        let drawn = unsafe { export_sync_file(vulkan, turn.drawn) };
        match drawn {
            Ok(drawn) => {
                self.turns.push_back(turn);
                Ok(Some(drawn))
            }
            Err(err) => {
                tracing::debug!(%err, "viz_platform: a texture is waited for on the CPU");
                vulkan.wait_for(turn.submission.as_ref());
                // Nobody took its signal: it can't be used again.
                self.forget(turn);
                Ok(None)
            }
        }
    }

    /// One whose semaphores no submission has any more.
    fn turn(&mut self) -> Result<Turn, String> {
        let vulkan = &self.on.vulkan;
        let is_full = self.turns.len() >= MOST_TURNS;
        let oldest = self.turns.front().and_then(|turn| turn.submission.clone());
        let is_done = oldest.is_some_and(|submission| {
            if is_full {
                vulkan.wait_for(Some(&submission));
                return true;
            }
            let polled = vulkan.device.poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(Duration::ZERO),
            });
            polled.is_ok()
        });
        if let Some(turn) = is_done.then(|| self.turns.pop_front()).flatten() {
            return Ok(turn);
        }
        let read = vulkan.create_semaphore(false)?;
        let drawn = vulkan.create_semaphore(true).inspect_err(|_| {
            // SAFETY: just made, and used by nothing.
            unsafe { vulkan.destroy_semaphores(&[read], None) };
        })?;
        Ok(Turn {
            read,
            drawn,
            submission: None,
        })
    }

    fn forget(&self, turn: Turn) {
        // SAFETY: `create_semaphore` made both, and they go. This waits for the only
        // submission that they are in.
        unsafe {
            let semaphores = [turn.read, turn.drawn];
            let vulkan = &self.on.vulkan;
            vulkan.destroy_semaphores(&semaphores, turn.submission.as_ref());
        }
    }
}

impl Drop for LentTexture {
    fn drop(&mut self) {
        // The image is in the last submission too, and goes after this.
        for turn in std::mem::take(&mut self.turns) {
            self.forget(turn);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::super::shared_texture::tests::{LINEAR, instance, is_alone, is_done, on_each};
    use super::super::test_decoder::SlowWork;
    use super::super::vulkan::SUBMISSION_TIMEOUT;
    use super::*;

    impl LentTexture {
        /// Has all of it be of one color.
        fn fill(&mut self, read: Option<OwnedFd>) -> Option<OwnedFd> {
            let view = self.target().create_view(&Default::default());
            let device = &self.on.vulkan.device;
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::GREEN),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            self.draw(read, encoder.finish()).unwrap()
        }
    }

    #[test]
    fn a_texture_is_where_the_driver_says() {
        for (adapter, textures) in on_each(&instance()) {
            let name = adapter.get_info().name;
            for size in [Size::new(1, 1), Size::new(65, 3), Size::new(1920, 1080)] {
                let texture = textures.make_lent(size, &[LINEAR]).unwrap();
                let memory = texture.memory();
                assert_eq!((memory.size, memory.modifier), (size, LINEAR));
                let [plane] = memory.planes else {
                    panic!("{name}: {memory:?}");
                };
                let there = rustix::fs::seek(memory.dmabuf, rustix::fs::SeekFrom::End(0)).unwrap();
                let end = u64::from(plane.offset) + u64::from(plane.stride * size.height);
                assert!(there >= end, "{name}: {there} bytes for {memory:?}");
                let target = texture.target();
                assert_eq!((target.width(), target.height()), (size.width, size.height));
                assert_eq!(target.format(), wgpu::TextureFormat::Rgba8Unorm);
            }
            let made = |size, takes: &[u64]| textures.make_lent(size, takes).is_ok();
            assert!(!made(Size::new(0, 8), &[LINEAR]));
            assert!(!made(Size::new(8, 0), &[LINEAR]));
            assert!(!made(Size::new(1 << 20, 8), &[LINEAR]));
            assert!(!made(Size::new(8, 8), &[]));
        }
    }

    /// Whatever it was drawn to with is used again, and nothing is left of it.
    #[test]
    fn a_texture_is_drawn_to_again_and_again() {
        let instance = instance();
        for (_, textures) in on_each(&instance) {
            let mut texture = textures.make_lent(Size::new(64, 64), &[LINEAR]).unwrap();
            let mut read = None;
            for _ in 0..100 {
                // What the other does with it is done when that is which it waits for.
                read = texture.fill(read);
                assert!(texture.turns.len() <= MOST_TURNS);
            }
            let vulkan = &textures.on.vulkan;
            vulkan.wait_for(texture.turns.back().unwrap().submission.as_ref());
            assert!(read.is_none_or(|read| is_done(read.as_fd())));
            let there = texture.turns.len();
            texture.fill(None);
            assert_eq!(texture.turns.len(), there, "one is used again");
            drop(texture);
            let report = instance.generate_report().unwrap();
            assert_eq!(report.hub_report().textures.num_kept_from_user, 0);
        }
    }

    /// Alone, as `shared_texture`'s.
    #[test]
    fn the_gpu_waits_for_what_the_other_reads() {
        if !is_alone("linux::lent_texture::tests::the_gpu_waits_for_what_the_other_reads") {
            return;
        }
        let instance = instance();
        for (adapter, textures) in on_each(&instance) {
            let name = adapter.get_info().name;
            let slow = || SlowWork::new(&adapter).unwrap();
            let fence = |slow: &SlowWork| Some(slow.fence().unwrap());
            let mut texture = textures.make_lent(Size::new(64, 64), &[LINEAR]).unwrap();
            let Some(one) = slow() else {
                eprintln!("skipped {name}: no queue of its own for the other's work");
                continue;
            };
            let drawn = texture.fill(fence(&one)).unwrap();
            let was_drawn = is_done(drawn.as_fd());
            assert!(!was_drawn || one.is_done(), "{name}");
            // What the first is waited for with isn't used again yet.
            texture.fill(None);
            let have_their_own = texture.turns.len() == 2;
            assert!(
                have_their_own || one.is_done(),
                "{name}: used again too early"
            );
            let submission = texture.turns.back().unwrap().submission.clone();
            textures.on.vulkan.wait_for(submission.as_ref());
            assert!(one.is_done(), "{name}: drawn to too early");
            assert!(is_done(drawn.as_fd()), "{name}: it is drawn");

            // It goes only once it isn't waited for any more.
            let (began, last) = (Instant::now(), slow().unwrap());
            texture.fill(fence(&last));
            drop(texture);
            let gave_up = began.elapsed() >= SUBMISSION_TIMEOUT;
            assert!(last.is_done() || gave_up, "{name}: gone too early");
        }
    }
}
