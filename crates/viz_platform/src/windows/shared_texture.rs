//! Textures that ANGLE draws to and this device samples, one after the other: WebGL's
//! pictures (Chromium's `gpu::D3DImageBacking`). ANGLE draws by Direct3D 11, whose device
//! makes them, and wgpu by Direct3D 12, whose device opens them.
//!
//! A texture is a [`SharedTexture`] while it is the other's, and an [`AcquiredTexture`]
//! while it is this device's. Each is had by whoever may use it then, so that neither
//! draws to it while the other reads.
//!
//! A [`LentTexture`] is the other way round: this device draws to it, and ANGLE samples it.

use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};

use gfx::Size;
use wgpu::hal::api::Dx12;
use windows::Win32::Foundation::{GENERIC_ALL, HANDLE};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_FENCE_FLAG_SHARED,
    D3D11_RESOURCE_MISC_SHARED, D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, ID3D11Device, ID3D11Device5, ID3D11Fence, ID3D11Texture2D,
};
use windows::Win32::Graphics::Direct3D12::{
    ID3D12CommandQueue, ID3D12Device, ID3D12Fence, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    DXGI_SHARED_RESOURCE_READ, DXGI_SHARED_RESOURCE_WRITE, IDXGIResource1,
};
use windows::core::{Interface, PCWSTR};

use super::nv12::d3d12_device;

/// Makes them, all for one device to sample.
pub struct SharedTextures {
    device: wgpu::Device,
    queue: wgpu::Queue,
    others: ID3D11Device,
}

impl SharedTextures {
    /// Of `others`, the device that is to draw to them, for `device`, whose `queue` samples
    /// them. The two are on the same GPU, or none can be made.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, others: &ID3D11Device) -> Self {
        Self {
            device: device.clone(),
            queue: queue.clone(),
            others: others.clone(),
        }
    }

    /// One of `size`, which is the other's first. What is in it may be what another
    /// program left there: the other clears it before all else.
    pub fn make(&self, size: Size) -> Result<SharedTexture, String> {
        let (usage, used) = (
            wgpu::TextureUsages::TEXTURE_BINDING,
            // It is in `D3D12_RESOURCE_STATE_COMMON` whenever the other is done with it, which
            // a queue that samples it takes it from, and leaves it in, with no barrier:
            // `RESOURCE` is that.
            wgpu::TextureUses::RESOURCE,
        );
        self.make_for(size, usage, used).map(SharedTexture)
    }

    /// One of `size` for this device to draw to and the other to sample. As with
    /// [`make`](Self::make), the other clears it.
    pub fn make_lent(&self, size: Size) -> Result<LentTexture, String> {
        // wgpu's name for `D3D12_RESOURCE_STATE_COMMON` with a barrier from it.
        let (usage, used) = (wgpu::TextureUsages::RENDER_ATTACHMENT, LENT);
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
        let here = d3d12_device(&self.device)?;
        let failed = |what| move |error: windows::core::Error| format!("{what}: {error}");
        let (memory, opened) =
            texture(&self.others, &here, size).map_err(failed("a shared texture"))?;
        let fences = Fences::new(&self.others, &here).map_err(failed("a shared fence"))?;
        Ok(Shared {
            device: self.device.clone(),
            queue: self.queue.clone(),
            texture: self.used(opened, size, usage, initially),
            memory,
            fences,
            next: 1,
        })
    }

    /// `opened`, which is of this device and `size`, as [`texture`] made it, as wgpu's.
    fn used(
        &self,
        opened: ID3D12Resource,
        size: Size,
        usage: wgpu::TextureUsages,
        initially: wgpu::TextureUses,
    ) -> wgpu::Texture {
        let descriptor = wgpu::TextureDescriptor {
            label: Some("viz shared texture"),
            size: wgpu::Extent3d {
                width: size.width,
                height: size.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage,
            view_formats: &[],
        };
        // SAFETY: `descriptor` says what it was made as. wgpu has a reference to it as long
        // as anything submitted uses it.
        let texture = unsafe {
            wgpu::hal::dx12::Device::texture_from_raw(
                opened,
                descriptor.format,
                descriptor.dimension,
                descriptor.size,
                descriptor.mip_level_count,
                descriptor.sample_count,
            )
        };
        // SAFETY: it is of this device. `initially` stands for how the other leaves it.
        unsafe {
            self.device
                .create_texture_from_hal::<Dx12>(texture, &descriptor, initially)
        }
    }
}

/// A texture that is the other's to draw to.
pub struct SharedTexture(Shared);

/// A texture that is this device's to sample.
pub struct AcquiredTexture(Shared);

/// A texture that is the other's to sample, but for what [`draw`](Self::draw) does.
pub struct LentTexture(Shared);

/// What wgpu has one as while the other samples it: in `D3D12_RESOURCE_STATE_COMMON`.
const LENT: wgpu::TextureUses = wgpu::TextureUses::PRESENT;

struct Shared {
    device: wgpu::Device,
    queue: wgpu::Queue,
    texture: wgpu::Texture,
    /// The same, as the other has it.
    memory: ID3D11Texture2D,
    fences: Fences,
    /// What the fence is set to when either is done with it the next time. Each texture has
    /// a fence of its own: what is drawn to two of them may be done in any order.
    next: u64,
}

impl SharedTexture {
    /// What the other draws to.
    pub fn memory(&self) -> &ID3D11Texture2D {
        &self.0.memory
    }

    /// The fence, and what the other is to have the GPU set it to once what it draws from
    /// now on is drawn.
    pub fn to_signal(&self) -> (&ID3D11Fence, u64) {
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
    pub fn memory(&self) -> &ID3D11Texture2D {
        &self.0.memory
    }

    /// The fence, and what the other is to have the GPU set it to once all is done that it
    /// was asked to do with the texture till now.
    pub fn to_signal(&self) -> (&ID3D11Fence, u64) {
        self.0.to_signal()
    }

    /// To be drawn to only by what [`draw`](Self::draw) is given.
    pub fn target(&self) -> &wgpu::Texture {
        &self.0.texture
    }

    /// Submits `commands`, which draw to all of it. The GPU waits for the other to be done
    /// with it first, if `is_signalled`, as [`to_signal`](Self::to_signal) says; without,
    /// that is done already. The other is to have the GPU wait for the fence to be what is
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
        let label = Some("lent texture's handing over");
        let described = wgpu::CommandEncoderDescriptor { label };
        let mut hand_over = shared.device.create_command_encoder(&described);
        hand_over.transition_resources(
            std::iter::empty(),
            std::iter::once(wgpu::TextureTransition {
                texture: &shared.texture,
                selector: None,
                state: LENT,
            }),
        );
        shared.queue.submit([commands, hand_over.finish()]);
        shared.signal()
    }
}

impl Shared {
    fn to_signal(&self) -> (&ID3D11Fence, u64) {
        (&self.fences.others, self.next)
    }

    /// 2^64 times are never drawn: at 1000 each second they are half a billion years.
    fn take_next(&mut self) -> u64 {
        let next = self.next;
        self.next = next.saturating_add(1);
        next
    }

    /// Has the queue wait for the fence: it does nothing of what is submitted from now on
    /// before.
    fn wait(&mut self) {
        let value = self.take_next();
        // SAFETY: a queue may be told to wait on any thread. The fence, which is of its
        // device, is there till it has (`Shared::drop`).
        let waits = self.tell(value, |queue, fence| unsafe { queue.Wait(fence, value) });
        if let Err(error) = waits {
            tracing::debug!(%error, "viz_platform: a picture was not acquired");
        }
    }

    /// Has the queue set the fence once it did all that was submitted till now, to what is
    /// given.
    fn signal(&mut self) -> Result<u64, String> {
        let value = self.take_next();
        // SAFETY: as in `wait`.
        self.tell(value, |queue, fence| unsafe { queue.Signal(fence, value) })?;
        Ok(value)
    }

    /// Tells the queue of the fence, which it has something to do with till that is `value`.
    /// An error if the device is lost.
    fn tell(
        &mut self,
        value: u64,
        what: impl FnOnce(&ID3D12CommandQueue, &ID3D12Fence) -> windows::core::Result<()>,
    ) -> Result<(), String> {
        // SAFETY: nothing is destroyed through it.
        let queue = unsafe { self.queue.as_hal::<Dx12>() };
        let queue = queue.ok_or("the device is lost")?;
        self.fences.told = value;
        what(queue.as_raw(), &self.fences.here).map_err(|error| error.to_string())
    }
}

/// One fence, as each of the devices has it.
struct Fences {
    others: ID3D11Fence,
    here: ID3D12Fence,
    /// What the queue was last told to wait for, or to set it to.
    told: u64,
}

impl Fences {
    fn new(others: &ID3D11Device, here: &ID3D12Device) -> windows::core::Result<Self> {
        let mut fence: Option<ID3D11Fence> = None;
        // SAFETY: `fence` is a place for the one that it makes. A device may be asked on
        // any thread.
        unsafe {
            others.cast::<ID3D11Device5>()?.CreateFence(
                0,
                D3D11_FENCE_FLAG_SHARED,
                &raw mut fence,
            )?;
        }
        let others = fence.ok_or_else(windows::core::Error::empty)?;
        // SAFETY: the fence is one to be shared, by nobody else's name, with this process
        // only. The handle is ours.
        let handle = unsafe {
            let handle = others.CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR::null())?;
            OwnedHandle::from_raw_handle(handle.0)
        };
        Ok(Self {
            others,
            here: open(here, &handle)?,
            told: 0,
        })
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: any thread may ask what it is at, which is past all if the device is lost.
        if unsafe { self.fences.here.GetCompletedValue() } < self.fences.told {
            // The queue may still have to do with it, and isn't said to hold on to it. What is
            // submitted now is done after that, though it is nothing. (Never to let go of
            // the fence would keep its device, too: Direct3D 12 has one for a GPU, and
            // gives no other for one that is lost as long as anyone has it.)
            let fence = self.fences.here.clone();
            self.queue.submit([]);
            self.queue.on_submitted_work_done(move || drop(fence));
        }
    }
}

/// Memory for a picture of `size`, as `others` draws to it and as `here` samples it: 8 bits
/// each of red, green, blue and alpha, as WebGL draws them.
fn texture(
    others: &ID3D11Device,
    here: &ID3D12Device,
    size: Size,
) -> windows::core::Result<(ID3D11Texture2D, ID3D12Resource)> {
    let binds = D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0;
    let shared = D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0;
    let desc = D3D11_TEXTURE2D_DESC {
        Width: size.width,
        Height: size.height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: binds.cast_unsigned(),
        CPUAccessFlags: 0,
        MiscFlags: shared.cast_unsigned(),
    };
    let mut texture = None;
    // SAFETY: `desc` is there for the call, and `texture` is a place for the one that it
    // makes, of nothing that is given. A device may be asked on any thread.
    unsafe { others.CreateTexture2D(&raw const desc, None, Some(&raw mut texture)) }?;
    let texture = texture.ok_or_else(windows::core::Error::empty)?;
    let access = DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0;
    // SAFETY: as in `Fences::new`.
    let handle = unsafe {
        let resource: IDXGIResource1 = texture.cast()?;
        let handle = resource.CreateSharedHandle(None, access, PCWSTR::null())?;
        OwnedHandle::from_raw_handle(handle.0)
    };
    Ok((texture, open(here, &handle)?))
}

/// What another device shares as `handle`, as `device`'s.
fn open<T: Interface>(device: &ID3D12Device, handle: &OwnedHandle) -> windows::core::Result<T> {
    let mut opened = None;
    // SAFETY: the handle is there for the call, and what is opened needs it no more after.
    // `opened` is a place for the interface that it is asked for.
    unsafe { device.OpenSharedHandle(HANDLE(handle.as_raw_handle()), &raw mut opened) }?;
    opened.ok_or_else(windows::core::Error::empty)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext4;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
    use windows::core::IUnknown;

    use super::*;
    use crate::test_planes::{draw_plane, read};
    use crate::windows::nv12::tests::{complaints, devices, one_at_a_time};
    use crate::windows::open_d3d11_device;

    /// Longer than anything here takes on a machine as busy as it gets.
    const TIMEOUT: Duration = Duration::from_secs(30);

    struct Gpu {
        ours: (wgpu::Device, wgpu::Queue),
        others: ID3D11Device,
    }

    impl Gpu {
        fn textures(&self) -> SharedTextures {
            SharedTextures::new(&self.ours.0, &self.ours.1, &self.others)
        }

        /// Something for the GPU to do that has nothing to do with any picture.
        fn work(&self) -> wgpu::CommandBuffer {
            let (device, _) = &self.ours;
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 4096,
                usage: wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.clear_buffer(&buffer, 0, None);
            encoder.finish()
        }

        /// Whether all that was submitted is done within `time`.
        fn is_done_within(&self, time: Duration) -> bool {
            let wait = wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(time),
            };
            self.ours.0.poll(wait).is_ok()
        }

        /// As the other draws to `texture`: has the GPU write `pixels` there, and then
        /// say so.
        fn draw(&self, texture: &SharedTexture, pixels: &[[u8; 4]], size: Size) {
            let (fence, value) = texture.to_signal();
            assert_eq!(pixels.len(), (size.width * size.height) as usize);
            // SAFETY: the pixels are as many as the texture has. This is the thread that
            // uses the immediate context.
            unsafe {
                let context = self.others.GetImmediateContext().unwrap();
                context.UpdateSubresource(
                    texture.memory(),
                    0,
                    None,
                    pixels.as_ptr().cast(),
                    size.width * 4,
                    0,
                );
                let context: ID3D11DeviceContext4 = context.cast().unwrap();
                context.Signal(fence, value).unwrap();
                context.Flush();
            }
        }
    }

    /// On WARP, which every machine has, and on its GPU if it has any.
    fn gpus() -> Vec<Gpu> {
        let ours = devices(wgpu::Features::empty()).into_iter();
        ours.map(|ours| Gpu {
            others: open_d3d11_device(&ours.0).unwrap(),
            ours,
        })
        .collect()
    }

    /// What `fence` is at.
    fn at(texture: &SharedTexture) -> u64 {
        // SAFETY: any thread may ask.
        unsafe { texture.to_signal().0.GetCompletedValue() }
    }

    /// Has the fence be at `value`, as if the other had drawn.
    fn set(fence: &ID3D12Fence, value: u64) {
        // SAFETY: any thread may set it, to more than it was at.
        unsafe { fence.Signal(value) }.unwrap();
    }

    /// Each time others, and as large as was asked for; and Direct3D 12 has nothing
    /// against how.
    #[test]
    fn what_the_other_drew_is_what_is_sampled() {
        let _alone = one_at_a_time();
        for gpu in gpus() {
            for size in [Size::new(61, 37), Size::new(1, 1), Size::new(64, 512)] {
                let mut texture = gpu.textures().make(size).unwrap();
                for salt in 0..4_u8 {
                    let row = |y| (0..size.width).map(move |x| [x as u8, y as u8, salt, 255]);
                    let pixels: Vec<[u8; 4]> = (0..size.height).flat_map(row).collect();
                    gpu.draw(&texture, &pixels, size);
                    let acquired = texture.acquire(true);
                    let sampled = acquired.texture();
                    let is_as_large =
                        (sampled.width(), sampled.height()) == (size.width, size.height);
                    assert!(is_as_large, "{sampled:?}");
                    let (all, format) = (wgpu::TextureAspect::All, sampled.format());
                    let drawn = draw_plane(&gpu.ours, sampled, all, format, size);
                    let seen = read(&gpu.ours.0, &drawn, size.width as usize * 4);
                    assert!(seen == pixels.concat(), "{size:?}, {salt}");
                    texture = acquired.release();
                }
            }
            assert_eq!(complaints(&gpu.ours.0), [""; 0]);
        }
    }

    #[test]
    fn a_texture_that_no_device_makes() {
        let _alone = one_at_a_time();
        let gpus = gpus();
        for gpu in &gpus {
            let most = gpu.ours.0.limits().max_texture_dimension_2d;
            for size in [(0, 8), (8, 0), (most + 1, 8), (8, u32::MAX)] {
                let size = Size::new(size.0, size.1);
                let error = gpu.textures().make(size).err().unwrap();
                assert!(error.starts_with("no texture is"), "{error}");
                assert_eq!(gpu.textures().make_lent(size).err(), Some(error));
            }
        }
        // For one GPU to sample what another drew, where there are two.
        if let [one, other, ..] = &gpus[..] {
            for (ours, others) in [(one, other), (other, one)] {
                let textures = SharedTextures::new(&ours.ours.0, &ours.ours.1, &others.others);
                let error = textures.make(Size::new(8, 8)).err().unwrap();
                assert!(error.starts_with("a shared texture: "), "{error}");
            }
        }
    }

    /// It is seen from what the CPU has the fence be.
    #[test]
    fn the_gpu_waits_for_what_the_other_draws() {
        let _alone = one_at_a_time();
        for gpu in gpus() {
            let (_, queue) = &gpu.ours;
            let is_held = || !gpu.is_done_within(Duration::from_millis(100));
            let mut texture = gpu.textures().make(Size::new(8, 8)).unwrap();
            let fence = texture.0.fences.here.clone();
            let mut last = 0;
            for _ in 0..2 {
                let (_, value) = texture.to_signal();
                // The time before isn't this one.
                assert!(at(&texture) < value && value > last);
                last = value;
                // Also what was begun before.
                let work = gpu.work();
                let acquired = texture.acquire(true);
                queue.submit([work]);
                assert!(is_held());
                queue.submit([gpu.work()]);
                assert!(is_held());
                set(&fence, value);
                assert!(gpu.is_done_within(TIMEOUT));
                texture = acquired.release();
            }
            // It is waited for only where it is to be set: else that is the next time's.
            let (_, next) = texture.to_signal();
            let texture = texture.acquire(false).release();
            queue.submit([gpu.work()]);
            assert!(gpu.is_done_within(TIMEOUT));
            let (_, value) = texture.to_signal();
            assert!(at(&texture) < value);
            assert_eq!(value, next);
        }
    }

    /// The other way round: what this device draws waits for the other to have read, and is
    /// what the other waits for.
    #[test]
    fn the_gpu_waits_for_what_the_other_reads() {
        let _alone = one_at_a_time();
        for gpu in gpus() {
            let mut texture = gpu.textures().make_lent(Size::new(8, 8)).unwrap();
            let fence = texture.0.fences.here.clone();
            // SAFETY: any thread may ask.
            let at = || unsafe { fence.GetCompletedValue() };
            let format = wgpu::TextureFormat::Rgba8Unorm;
            assert_eq!(texture.target().format(), format);
            let drawing = |texture: &LentTexture| {
                let view = texture.target().create_view(&Default::default());
                let mut encoder = gpu.ours.0.create_command_encoder(&Default::default());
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
            let mut last = texture.draw(false, drawing(&texture)).unwrap();
            assert!(gpu.is_done_within(TIMEOUT));
            for _ in 0..2 {
                let (_, read) = texture.to_signal();
                assert!(read > last);
                let drawn = texture.draw(true, drawing(&texture)).unwrap();
                assert!(!gpu.is_done_within(Duration::from_millis(100)));
                assert_eq!(at(), last);
                set(&fence, read);
                assert!(gpu.is_done_within(TIMEOUT));
                assert!(drawn > read);
                // It is set after what was submitted, which is all that is waited for.
                let asked = std::time::Instant::now();
                while at() < drawn {
                    assert!(asked.elapsed() < TIMEOUT, "it is at {}", at());
                    std::thread::yield_now();
                }
                last = drawn;
            }
        }
    }

    /// What is drawn to one says nothing of another.
    #[test]
    fn each_texture_has_a_fence_of_its_own() {
        let _alone = one_at_a_time();
        for gpu in gpus() {
            let [one, other] = [(); 2].map(|()| gpu.textures().make(Size::new(8, 8)).unwrap());
            let (_, value) = one.to_signal();
            set(&one.0.fences.here, value);
            assert_eq!(at(&one), value);
            let (_, value) = other.to_signal();
            assert!(at(&other) < value);
        }
    }

    /// A fence stays that the queue still waits for, till it doesn't, and no other.
    #[test]
    fn a_picture_may_go_before_it_is_drawn() {
        let _alone = one_at_a_time();
        let references = |fence: &ID3D12Fence| {
            let object: IUnknown = fence.cast().unwrap();
            // SAFETY: the one that is taken is let go of.
            unsafe {
                (object.vtable().AddRef)(object.as_raw());
                // But for `object` and `fence`.
                (object.vtable().Release)(object.as_raw()) - 2
            }
        };
        for gpu in gpus() {
            let make = || gpu.textures().make(Size::new(8, 8)).unwrap();
            let texture = make();
            let (fence, value) = (texture.0.fences.here.clone(), texture.to_signal().1);
            drop(texture.acquire(true));
            assert_eq!(references(&fence), 1);
            gpu.ours.1.submit([gpu.work()]);
            assert!(!gpu.is_done_within(Duration::from_millis(100)));
            assert_eq!(references(&fence), 1);
            set(&fence, value);
            assert!(gpu.is_done_within(TIMEOUT));
            assert_eq!(references(&fence), 0);

            // Nor with nothing submitted after.
            let texture = make();
            let (fence, value) = (texture.0.fences.here.clone(), texture.to_signal().1);
            drop(texture.acquire(true));
            assert!(!gpu.is_done_within(Duration::from_millis(100)));
            assert_eq!(references(&fence), 1);
            set(&fence, value);
            assert!(gpu.is_done_within(TIMEOUT));
            assert_eq!(references(&fence), 0);

            let texture = make();
            let (fence, value) = (texture.0.fences.here.clone(), texture.to_signal().1);
            assert_eq!(references(&fence), 1);
            set(&fence, value);
            drop(texture.acquire(true));
            assert_eq!(references(&fence), 0);
        }
    }

    /// The handles that the two devices are told by are closed.
    #[test]
    fn a_texture_leaves_no_handle() {
        const TEXTURES: u32 = 200;
        let _alone = one_at_a_time();
        let handles = || {
            let mut count = 0;
            // SAFETY: it writes how many this process has, to `count`.
            unsafe { GetProcessHandleCount(GetCurrentProcess(), &raw mut count) }.unwrap();
            count
        };
        for gpu in gpus() {
            let textures = gpu.textures();
            let before = handles();
            for _ in 0..TEXTURES {
                textures.make(Size::new(8, 8)).unwrap();
            }
            // Direct3D 11 lets go of a texture some time after it is told to do what it was
            // asked for. Other tests have some handles meanwhile.
            let made = Instant::now();
            while handles() >= before + TEXTURES / 2 {
                assert!(made.elapsed() < TIMEOUT, "{before}, then {}", handles());
                // SAFETY: this is the thread that uses the immediate context.
                unsafe { gpu.others.GetImmediateContext().unwrap().Flush() };
                std::thread::yield_now();
            }
        }
    }

    /// Back and forth, on other threads, and gone in either's hands: nothing is left.
    #[test]
    fn a_texture_goes_from_one_to_the_other() {
        let _alone = one_at_a_time();
        for gpu in gpus() {
            let there = || {
                // SAFETY: the one that is taken is let go of.
                unsafe {
                    let device: IUnknown = gpu.others.cast().unwrap();
                    (device.vtable().AddRef)(device.as_raw());
                    (device.vtable().Release)(device.as_raw())
                }
            };
            let textures = gpu.textures();
            let none = there();
            let [one, other] = [(); 2].map(|()| textures.make(Size::new(64, 64)).unwrap());
            let two = there();
            assert!(two > none);
            let (one, other) = std::thread::spawn(move || {
                let mut one = one;
                for _ in 0..8 {
                    one = one.acquire(false).release();
                }
                (one, other.acquire(false))
            })
            .join()
            .unwrap();
            assert_eq!(there(), two);
            drop(one);
            assert!((none + 1..two).contains(&there()));
            drop(other);
            assert_eq!(there(), none);
        }
    }
}
