//! Textures that ANGLE draws to and this device samples, one after the other: WebGL's
//! pictures (Chromium's `gpu::IOSurfaceImageBacking`). They are in memory that the system
//! can also show by itself.
//!
//! A texture is a [`SharedTexture`] while it is the other's, and an [`AcquiredTexture`]
//! while it is this device's. Each is had by whoever may use it then, so that neither
//! draws to it while the other reads.
//!
//! A [`LentTexture`] is the other way round: this device draws to it, and ANGLE samples it.

use gfx::Size;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_io_surface::{
    IOSurfaceRef, kIOSurfaceBytesPerElement, kIOSurfaceHeight, kIOSurfacePixelFormat,
    kIOSurfaceWidth,
};
use objc2_metal::{
    MTLClearColor, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder as _,
    MTLCommandQueue as _, MTLDevice as _, MTLEvent, MTLLoadAction, MTLPixelFormat,
    MTLRenderPassDescriptor, MTLResource as _, MTLSharedEvent, MTLStoreAction, MTLTexture,
    MTLTextureUsage,
};
use wgpu::hal::api::Metal;

use super::io_surface::{SurfaceTexture, said_again};

/// `kCVPixelFormatType_32BGRA`: what the system shows on every GPU, and WebGL's 8 bits
/// each of red, green, blue and alpha in another order, which nobody has to know of.
const BGRA: u32 = u32::from_be_bytes(*b"BGRA");

/// The bytes of a pixel of it.
const PIXEL: u32 = 4;

/// The number of the GPU that `device` is on, for the other to be on the same: its
/// `MTLDevice.registryID`. None if it isn't one of Metal's.
pub fn registry_id(device: &wgpu::Device) -> Option<u64> {
    // SAFETY: nothing is destroyed through it.
    let hal = unsafe { device.as_hal::<Metal>() }?;
    Some(hal.raw_device().registryID())
}

/// How much memory `adapter`'s GPU can use well, in bytes, as the system has it. None if it
/// isn't one of Metal's.
pub fn gpu_memory(adapter: &wgpu::Adapter) -> Option<u64> {
    // SAFETY: nothing is destroyed through it.
    let hal = unsafe { adapter.as_hal::<Metal>() }?;
    Some(hal.raw_device().recommendedMaxWorkingSetSize())
}

/// How many bytes `adapter`'s driver has for this process now, whichever of its devices they
/// are for, as the system has it: an `MTLDevice` is the process's, and another made for the same
/// GPU is the same one. What it says twice, of a decoder's pictures, is taken as it is. None if
/// it isn't one of Metal's.
pub fn gpu_memory_in_use(adapter: &wgpu::Adapter) -> Option<u64> {
    // SAFETY: nothing is destroyed through it.
    let hal = unsafe { adapter.as_hal::<Metal>() }?;
    let said = u64::try_from(hal.raw_device().currentAllocatedSize()).ok()?;
    Some(said.saturating_sub(said_again()))
}

/// Makes them, all on one device.
pub struct SharedTextures {
    device: wgpu::Device,
    queue: wgpu::Queue,
}

impl SharedTextures {
    /// Of `device`, whose `queue` samples them.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        Self {
            device: device.clone(),
            queue: queue.clone(),
        }
    }

    /// One of `size`, which is transparent. It is the other's first.
    pub fn make(&self, size: Size) -> Result<SharedTexture, String> {
        let (usage, used) = (
            wgpu::TextureUsages::TEXTURE_BINDING,
            wgpu::TextureUses::RESOURCE,
        );
        self.make_for(size, usage, used).map(SharedTexture)
    }

    /// One of `size` for this device to draw to and the other to sample. It is transparent.
    pub fn make_lent(&self, size: Size) -> Result<LentTexture, String> {
        let (usage, used) = (
            wgpu::TextureUsages::RENDER_ATTACHMENT,
            wgpu::TextureUses::COLOR_TARGET,
        );
        self.make_for(size, usage, used).map(LentTexture)
    }

    fn make_for(
        &self,
        size: Size,
        usage: wgpu::TextureUsages,
        initially: wgpu::TextureUses,
    ) -> Result<Shared, String> {
        // Before there is memory for it, which may be a lot.
        let sides = 1..=self.device.limits().max_texture_dimension_2d;
        if !sides.contains(&size.width) || !sides.contains(&size.height) {
            return Err(format!("no texture is {size:?}"));
        }
        autoreleasepool(|_| {
            let surface = surface(size)?;
            self.of(&surface, usage, initially)
        })
    }

    /// The memory of `surface`, one of [`surface`]'s, whatever is in it.
    fn of(
        &self,
        surface: &IOSurfaceRef,
        usage: wgpu::TextureUsages,
        initially: wgpu::TextureUses,
    ) -> Result<Shared, String> {
        let size = (surface.width(), surface.height());
        // SAFETY: `surface` made it of one plane, whose pixels are of 4 bytes.
        let texture = unsafe {
            SurfaceTexture::new(
                &self.device,
                surface,
                0,
                size,
                MTLPixelFormat::BGRA8Unorm,
                MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget,
            )
        }?;
        clear(&texture.raw)?;
        let event = texture.raw.device().newSharedEvent().ok_or("no event")?;
        // SAFETY: it was made for this device, of that format, and is clear.
        let used = unsafe {
            let format = wgpu::TextureFormat::Bgra8Unorm;
            let used_as = (usage, initially);
            texture.to_use(&self.device, format, "viz shared texture", used_as, None)
        };
        Ok(Shared {
            queue: self.queue.clone(),
            texture: used,
            metal: OfMetal {
                texture: texture.raw,
                event,
            },
            next: 1,
        })
    }
}

/// A texture that is the other's to draw to.
pub struct SharedTexture(Shared);

/// A texture that is this device's to sample.
pub struct AcquiredTexture(Shared);

/// A texture that is the other's to sample, but for what [`draw`](Self::draw) does.
pub struct LentTexture(Shared);

struct Shared {
    queue: wgpu::Queue,
    texture: wgpu::Texture,
    metal: OfMetal,
    /// What the event is set to when either is done with it the next time. Each texture has
    /// an event of its own: what is drawn to two of them may be done in any order.
    next: u64,
}

struct OfMetal {
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
    event: Retained<ProtocolObject<dyn MTLSharedEvent>>,
}

// SAFETY: Metal's objects are used by any thread, but for the encoders, and these two are
// for just that: an event is what threads and processes tell each other by, and what is
// in the texture is only the GPU's to write and to read, in turns that the event keeps.
// Nothing sets anything of them otherwise. wgpu has its own go to other threads as well.
unsafe impl Send for OfMetal {}
// SAFETY: as above.
unsafe impl Sync for OfMetal {}

impl SharedTexture {
    /// What the other draws to.
    pub fn memory(&self) -> &ProtocolObject<dyn MTLTexture> {
        &self.0.metal.texture
    }

    /// The event, and what the other is to have the GPU set it to once what it draws from
    /// now on is drawn.
    pub fn to_signal(&self) -> (&ProtocolObject<dyn MTLSharedEvent>, u64) {
        self.0.to_signal()
    }

    /// Has it be this device's, in what is submitted from now on. The GPU waits for the
    /// other to have drawn first, if `is_signalled`, as [`to_signal`](Self::to_signal)
    /// says; without, that is done already.
    pub fn acquire(self, is_signalled: bool) -> AcquiredTexture {
        let mut shared = self.0;
        if is_signalled {
            shared.wait();
        }
        AcquiredTexture(shared)
    }
}

impl AcquiredTexture {
    /// To be sampled only by what is submitted before it is released.
    pub fn texture(&self) -> &wgpu::Texture {
        &self.0.texture
    }

    /// Has it be the other's again, once the GPU has done all that was submitted till
    /// now: before that, the other isn't to be given it.
    pub fn release(self) -> SharedTexture {
        SharedTexture(self.0)
    }
}

impl LentTexture {
    /// What the other samples.
    pub fn memory(&self) -> &ProtocolObject<dyn MTLTexture> {
        &self.0.metal.texture
    }

    /// The event, and what the other is to have the GPU set it to once all is done that it
    /// was asked to do with the texture till now.
    pub fn to_signal(&self) -> (&ProtocolObject<dyn MTLSharedEvent>, u64) {
        self.0.to_signal()
    }

    /// To be drawn to only by what [`draw`](Self::draw) is given.
    pub fn target(&self) -> &wgpu::Texture {
        &self.0.texture
    }

    /// Submits `commands`, which draw to all of it. The GPU waits for the other to be done
    /// with it first, if `is_signalled`, as [`to_signal`](Self::to_signal) says; without,
    /// that is done already. The other is to have the GPU wait for the event to be what is
    /// given.
    pub fn draw(
        &mut self,
        is_signalled: bool,
        commands: wgpu::CommandBuffer,
    ) -> Result<u64, String> {
        let Self(shared) = self;
        if is_signalled {
            shared.wait();
        }
        shared.queue.submit([commands]);
        shared.signal().ok_or_else(|| "the device is lost".into())
    }
}

impl Shared {
    fn to_signal(&self) -> (&ProtocolObject<dyn MTLSharedEvent>, u64) {
        (&self.metal.event, self.next)
    }

    /// 2^64 times are never drawn: at 1000 each second they are half a billion years.
    fn take_next(&mut self) -> u64 {
        let next = self.next;
        self.next = next.saturating_add(1);
        next
    }

    /// Has the queue wait for the event: Metal does nothing that comes after such a wait
    /// on a queue before the event is set, of whatever is submitted. If it never is, as
    /// when the GPU was reset, the system goes on after five seconds.
    fn wait(&mut self) {
        let value = self.take_next();
        let waits = self.submit(|commands, event| commands.encodeWaitForEvent_value(event, value));
        if !waits {
            tracing::debug!("viz_platform: a picture was not acquired");
        }
    }

    /// Has the queue set the event once it did all that was submitted till now, to what is
    /// given.
    fn signal(&mut self) -> Option<u64> {
        let value = self.take_next();
        let signals = self.submit(|commands, event| commands.encodeSignalEvent_value(event, value));
        signals.then_some(value)
    }

    /// Submits what `encode` has the queue do with the event: whether it is, which it isn't
    /// if the device is lost, as wgpu has it.
    fn submit(
        &self,
        encode: impl FnOnce(&ProtocolObject<dyn MTLCommandBuffer>, &ProtocolObject<dyn MTLEvent>),
    ) -> bool {
        autoreleasepool(|_| {
            // SAFETY: nothing is destroyed through it.
            let queue = unsafe { self.queue.as_hal::<Metal>() };
            let commands = queue.and_then(|queue| queue.as_raw().commandBuffer());
            let Some(commands) = commands else {
                return false;
            };
            encode(&commands, ProtocolObject::from_ref(&*self.metal.event));
            commands.commit();
            true
        })
    }
}

/// Memory for a picture of `size`. What is in it is mostly zeros, but where a GPU has
/// memory of its own it may be what another program left there.
fn surface(size: Size) -> Result<CFRetained<IOSurfaceRef>, String> {
    let numbers =
        [size.width, size.height, PIXEL, BGRA].map(|number| CFNumber::new_i64(i64::from(number)));
    // SAFETY: constants of the framework's.
    let names = unsafe {
        [
            kIOSurfaceWidth,
            kIOSurfaceHeight,
            kIOSurfaceBytesPerElement,
            kIOSurfacePixelFormat,
        ]
    };
    let numbers = numbers.each_ref().map(|number| -> &CFType { number });
    let properties = CFDictionary::<CFString, CFType>::from_slices(&names, &numbers);
    // SAFETY: each of the names is a string, and wants a number.
    let surface = unsafe { IOSurfaceRef::new(properties.as_opaque()) };
    surface.ok_or_else(|| format!("no memory for a picture of {size:?}"))
}

/// Has all of `texture` be transparent, and waits till it is: on a queue of its own, as
/// the one that draws the window may have a lot to do.
fn clear(texture: &ProtocolObject<dyn MTLTexture>) -> Result<(), String> {
    let queue = texture.device().newCommandQueue().ok_or("no queue")?;
    let commands = queue.commandBuffer().ok_or("no command buffer")?;
    let pass = MTLRenderPassDescriptor::renderPassDescriptor();
    // SAFETY: a pass may draw to one texture at least.
    let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
    color.setTexture(Some(texture));
    color.setLoadAction(MTLLoadAction::Clear);
    color.setClearColor(MTLClearColor {
        red: 0.0,
        green: 0.0,
        blue: 0.0,
        alpha: 0.0,
    });
    color.setStoreAction(MTLStoreAction::Store);
    let encoder = commands.renderCommandEncoderWithDescriptor(&pass);
    encoder.ok_or("no encoder")?.endEncoding();
    commands.commit();
    commands.waitUntilCompleted();
    if commands.status() != MTLCommandBufferStatus::Completed {
        return Err(format!("a picture isn't cleared: {:?}", commands.error()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use objc2::Message as _;
    use objc2_io_surface::IOSurfaceLockOptions;

    use super::*;

    struct Gpu {
        instance: wgpu::Instance,
        device: wgpu::Device,
        queue: wgpu::Queue,
    }

    impl Gpu {
        fn new() -> Self {
            let instance = wgpu::Instance::default();
            let adapter = instance.request_adapter(&wgpu::RequestAdapterOptions::default());
            let adapter = pollster::block_on(adapter).unwrap();
            let device = adapter.request_device(&wgpu::DeviceDescriptor::default());
            let (device, queue) = pollster::block_on(device).unwrap();
            Self {
                instance,
                device,
                queue,
            }
        }

        fn textures(&self) -> SharedTextures {
            SharedTextures::new(&self.device, &self.queue)
        }

        /// Something for the GPU to do that has nothing to do with any picture.
        fn work(&self) -> wgpu::CommandBuffer {
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 4096,
                usage: wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let mut encoder = self.device.create_command_encoder(&Default::default());
            encoder.clear_buffer(&buffer, 0, None);
            encoder.finish()
        }

        /// Whether all that was submitted is done within `time`.
        fn is_done_within(&self, time: Duration) -> bool {
            let wait = wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(time),
            };
            self.device.poll(wait).is_ok()
        }
    }

    /// Longer than anything here takes on a machine as busy as it gets.
    const TIMEOUT: Duration = Duration::from_secs(30);

    /// Has `what` look at the bytes of `surface`.
    fn with_bytes(surface: &IOSurfaceRef, what: impl FnOnce(&mut [u8])) {
        let mut seed = 0;
        // SAFETY: let go of below, once nobody looks at the bytes any more, which are
        // there and nobody else's meanwhile.
        unsafe {
            assert_eq!(
                surface.lock(IOSurfaceLockOptions::empty(), &raw mut seed),
                0
            );
            let bytes = surface.base_address().cast::<u8>().as_ptr();
            let length = surface.bytes_per_row() * surface.height();
            what(std::slice::from_raw_parts_mut(bytes, length));
            surface.unlock(IOSurfaceLockOptions::empty(), &raw mut seed);
        }
    }

    #[test]
    fn a_texture_is_transparent_whatever_its_memory_had() {
        let gpu = Gpu::new();
        let surface = surface(Size::new(61, 37)).unwrap();
        with_bytes(&surface, |bytes| bytes.fill(0x5a));
        let (usage, used) = (
            wgpu::TextureUsages::TEXTURE_BINDING,
            wgpu::TextureUses::RESOURCE,
        );
        let texture = gpu.textures().of(&surface, usage, used).unwrap();
        with_bytes(&surface, |bytes| {
            for row in bytes.chunks(surface.bytes_per_row()) {
                assert!(row[..61 * 4].iter().all(|byte| *byte == 0));
            }
        });
        let texture = &texture.metal.texture;
        assert_eq!((texture.width(), texture.height()), (61, 37));
        assert_eq!(
            registry_id(&gpu.device),
            Some(texture.device().registryID())
        );
    }

    /// What is made on a device is in use, once, and is asked of the adapter, which is the same
    /// device to Metal. Other tests make things at the same time, smaller ones.
    #[test]
    fn what_is_made_is_in_use_till_it_is_dropped() {
        let gpu = Gpu::new();
        let adapter = gpu
            .instance
            .request_adapter(&wgpu::RequestAdapterOptions::default());
        let adapter = pollster::block_on(adapter).unwrap();
        let in_use = || gpu_memory_in_use(&adapter).unwrap();
        let before = in_use();
        let make = || {
            gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 128 << 20,
                usage: wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let made = make();
        let with_it = in_use();
        assert!(with_it >= before + (64 << 20), "{before} to {with_it}");
        drop(made);
        assert!(gpu.is_done_within(TIMEOUT));
        let without = in_use();
        assert!(without <= with_it - (64 << 20), "{with_it} to {without}");

        // A decoder's picture is there once, in two textures: 90 MiB, which Metal says are
        // 180.
        let size = Size::new(4096, 2560);
        // So that there is enough for less to be told from it after them.
        let _kept = make();
        let kind = objc2_core_video::kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
        let images: Vec<_> = (0..6)
            .map(|_| crate::macos::test_decoder::of_kind(kind, size).unwrap())
            .collect();
        let before = in_use();
        let textures: Vec<_> = images
            .iter()
            .map(|image| image.textures(&gpu.device).unwrap())
            .collect();
        let with_them = in_use();
        let all = before + (90 << 20);
        let about = all - (30 << 20)..all + (30 << 20);
        assert!(about.contains(&with_them), "{before} to {with_them}");
        drop(textures);
        assert!(gpu.is_done_within(TIMEOUT));
        let without = in_use();
        let about = before.saturating_sub(30 << 20)..before + (30 << 20);
        assert!(
            about.contains(&without),
            "{before}, {with_them} to {without}"
        );
    }

    #[test]
    fn a_texture_is_as_large_as_was_asked_for() {
        let gpu = Gpu::new();
        let textures = gpu.textures();
        for size in [Size::new(1, 1), Size::new(65, 3), Size::new(1920, 1080)] {
            let texture = textures.make(size).unwrap().acquire(false);
            let texture = texture.texture();
            assert_eq!(
                (texture.width(), texture.height()),
                (size.width, size.height)
            );
            assert_eq!(texture.format(), wgpu::TextureFormat::Bgra8Unorm);
        }
        let most = gpu.device.limits().max_texture_dimension_2d;
        for size in [(0, 8), (8, 0), (most + 1, 8), (8, u32::MAX)] {
            let size = Size::new(size.0, size.1);
            let error = textures.make(size).err().unwrap();
            assert!(error.starts_with("no texture is"), "{error}");
            assert_eq!(textures.make_lent(size).err(), Some(error));
        }
    }

    /// It is seen from what the CPU has the event be.
    #[test]
    fn the_gpu_waits_for_what_the_other_draws() {
        let gpu = Gpu::new();
        let is_held = || !gpu.is_done_within(Duration::from_millis(100));
        let mut texture = gpu.textures().make(Size::new(8, 8)).unwrap();
        let mut last = 0;
        for _ in 0..2 {
            let (event, value) = texture.to_signal();
            let event = event.retain();
            // The time before isn't this one.
            assert!(event.signaledValue() < value && value > last);
            last = value;
            // Also what was begun before.
            let work = gpu.work();
            let acquired = texture.acquire(true);
            gpu.queue.submit([work]);
            assert!(is_held());
            gpu.queue.submit([gpu.work()]);
            assert!(is_held());
            event.setSignaledValue(value);
            assert!(gpu.is_done_within(TIMEOUT));
            texture = acquired.release();
        }
        // It is waited for only where it is to be set: else that is the next time's.
        let (_, next) = texture.to_signal();
        let texture = texture.acquire(false).release();
        gpu.queue.submit([gpu.work()]);
        assert!(gpu.is_done_within(TIMEOUT));
        let (event, value) = texture.to_signal();
        assert!(event.signaledValue() < value);
        assert_eq!(value, next);
    }

    /// The other way round: what this device draws waits for the other to have read, and is
    /// what the other waits for.
    #[test]
    fn the_gpu_waits_for_what_the_other_reads() {
        let gpu = Gpu::new();
        let mut texture = gpu.textures().make_lent(Size::new(8, 8)).unwrap();
        let format = wgpu::TextureFormat::Bgra8Unorm;
        assert_eq!(texture.target().format(), format);
        let drawing = |texture: &LentTexture| {
            let view = texture.target().create_view(&Default::default());
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations::default(),
                })],
                ..Default::default()
            });
            encoder.finish()
        };
        let event = texture.to_signal().0.retain();
        let drawn = texture.draw(false, drawing(&texture)).unwrap();
        assert!(gpu.is_done_within(TIMEOUT));
        assert!(event.waitUntilSignaledValue_timeoutMS(drawn, 30_000));
        let mut last = drawn;
        for _ in 0..2 {
            let (_, read) = texture.to_signal();
            assert!(read > last);
            let drawn = texture.draw(true, drawing(&texture)).unwrap();
            assert!(!gpu.is_done_within(Duration::from_millis(100)));
            assert_eq!(event.signaledValue(), last);
            event.setSignaledValue(read);
            assert!(gpu.is_done_within(TIMEOUT));
            assert!(drawn > read);
            assert!(event.waitUntilSignaledValue_timeoutMS(drawn, 30_000));
            assert_eq!(event.signaledValue(), drawn);
            last = drawn;
        }
    }

    /// What is drawn to one says nothing of another.
    #[test]
    fn each_texture_has_an_event_of_its_own() {
        let gpu = Gpu::new();
        let [one, other] = [(); 2].map(|()| gpu.textures().make(Size::new(8, 8)).unwrap());
        let (event, value) = one.to_signal();
        event.setSignaledValue(value);
        let (event, value) = other.to_signal();
        assert!(event.signaledValue() < value);
    }

    /// Back and forth, on other threads, and gone in either's hands: nothing is left.
    #[test]
    fn a_texture_goes_from_one_to_the_other() {
        let gpu = Gpu::new();
        let there = || {
            let report = gpu.instance.generate_report().unwrap();
            report.hub_report().textures.num_kept_from_user
        };
        let textures = gpu.textures();
        let [one, other] = [(); 2].map(|()| textures.make(Size::new(64, 64)).unwrap());
        assert_eq!(there(), 2);
        let (one, other) = std::thread::spawn(move || {
            let mut one = one;
            for _ in 0..8 {
                one = one.acquire(false).release();
            }
            (one, other.acquire(false))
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
