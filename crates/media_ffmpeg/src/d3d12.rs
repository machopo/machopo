//! Video that the GPU decodes, through Direct3D 12: the driver decodes each
//! picture into a texture of its own, on the device that it is given (Chromium's
//! `D3D12VideoDecoderWrapper`).

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Fence, ID3D12Resource};
use windows::core::Interface as _;

use crate::error::Error;
use crate::ffi;
use crate::frame::RawFrame;
use crate::hardware::{DeviceContext, HardwareDecoder, IsForGpu, ON_THE_GPU, VisibleRect};
use crate::video::{ColorSpace, VideoCodec, VideoLimits, pixel_aspect_of};

pub struct D3d12VideoDecoder(HardwareDecoder);

impl D3d12VideoDecoder {
    /// Its pictures are left on `device`, of which nothing is asked till the
    /// first packet. `limits` are of what is decoded, blocks that are cropped
    /// among it: the texture of each picture is as large.
    pub fn new(
        codec: VideoCodec,
        extradata: &[u8],
        device: &ID3D12Device,
        limits: VideoLimits,
        is_for_gpu: IsForGpu,
    ) -> Result<Self, Error> {
        let device = device_context(device)?;
        HardwareDecoder::new(codec, extradata, device, limits, is_for_gpu).map(Self)
    }

    /// Gives the decoder a packet: one picture, as the container has it.
    /// `timestamp` comes back with the picture, in whatever unit it is.
    ///
    /// With VP9 it fails with [`Error::SizeChanged`] once the pictures are of
    /// another size, before the driver has heard of it, and takes no more after
    /// that. Another decoder that is sent the same packet goes on, if that is
    /// made from no picture before it.
    pub fn send(&mut self, packet: &[u8], timestamp: i64) -> Result<(), Error> {
        self.0.send(packet, timestamp)
    }

    /// The next picture in the order they are shown, which the GPU may still be
    /// at: another packet may be sent meanwhile, for it to go on with. `None`
    /// when it takes one to give a picture. After a `send`, until it gives
    /// `None`.
    pub fn receive(&mut self) -> Result<Option<UnfinishedVideoFrame>, Error> {
        let frame = self.0.receive()?;
        frame.map(UnfinishedVideoFrame::new).transpose()
    }

    /// Says there are no more packets: `receive` gives the pictures the
    /// decoder still holds.
    pub fn finish(&mut self) {
        self.0.finish();
    }
}

/// What FFmpeg has of `device`.
fn device_context(device: &ID3D12Device) -> Result<DeviceContext, Error> {
    let set = |_: &mut ffi::AVHWDeviceContext, fields: *mut ffi::AVD3D12VADeviceContext| {
        // SAFETY: `hwctx` of one for Direct3D 12 is of this type, and there.
        let fields = unsafe { &mut *fields };
        // The reference is the context's from here, to let go of with itself, made
        // or not.
        fields.device = device.clone().into_raw().cast();
        // Where a driver has no textures apart for what others are made from, a
        // picture is one of those while it is drawn too.
        fields.resource_flags =
            ffi::D3D12_RESOURCE_FLAGS::D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS;
    };
    // SAFETY: as in `set`; it is to have a device by then, and has.
    unsafe { DeviceContext::new(ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D12VA, set) }
}

/// A picture that the GPU was given to decode, and may still be at. It may be
/// dropped as it is: the decoder has its texture written by no one else before
/// the GPU is done, and frees it no sooner.
pub struct UnfinishedVideoFrame {
    frame: D3d12VideoFrame,
    /// Comes to `value` once the picture is there.
    fence: ID3D12Fence,
    value: u64,
}

impl UnfinishedVideoFrame {
    fn new(frame: RawFrame) -> Result<Self, Error> {
        let fields = frame.fields();
        if fields.format != ON_THE_GPU {
            return Err(Error::Unsupported);
        }
        let visible = VisibleRect::of(fields).ok_or(Error::InvalidData)?;
        let [at, ..] = fields.data;
        // SAFETY: a frame of that format holds a reference to an
        // `AVD3D12VAFrame`, which its first plane is said to be at, and that to
        // the texture and to the fence, which both live as long.
        let picture = unsafe { at.cast::<ffi::AVD3D12VAFrame>().as_ref() };
        let picture = picture.ok_or(Error::InvalidData)?;
        // SAFETY: as above. Each takes a reference of its own.
        let (texture, fence) = unsafe {
            (
                ID3D12Resource::from_raw_borrowed(&picture.texture.cast()).cloned(),
                ID3D12Fence::from_raw_borrowed(&picture.sync_ctx.fence.cast()).cloned(),
            )
        };
        let (texture, fence) = texture.zip(fence).ok_or(Error::InvalidData)?;
        let value = picture.sync_ctx.fence_value;
        Ok(Self {
            frame: D3d12VideoFrame {
                texture,
                frame,
                visible,
            },
            fence,
            value,
        })
    }

    /// The picture, once the GPU has decoded it, which this thread waits for.
    pub fn wait(self) -> Result<D3d12VideoFrame, Error> {
        wait_for(&self.fence, self.value)?;
        Ok(self.frame)
    }
}

/// A picture that the GPU has decoded, in a texture of NV12. The decoder
/// writes no other into it as long as this is there, which may be kept for as
/// long as it takes, on any thread: one more that is kept is one texture more
/// that the decoder makes.
pub struct D3d12VideoFrame {
    texture: ID3D12Resource,
    frame: RawFrame,
    visible: VisibleRect,
}

impl D3d12VideoFrame {
    /// The texture that it is in, all of whose samples are there, in
    /// `D3D12_RESOURCE_STATE_COMMON`. To be read only as long as this is there.
    pub fn texture(&self) -> &ID3D12Resource {
        &self.texture
    }

    pub fn visible_rect(&self) -> VisibleRect {
        self.visible
    }

    /// How wide a pixel is, and how high, if the stream says so.
    pub fn pixel_aspect(&self) -> Option<(u32, u32)> {
        pixel_aspect_of(self.frame.fields())
    }

    /// Its packet's.
    pub fn timestamp(&self) -> i64 {
        self.frame.fields().pts
    }

    /// What the stream says its colors are.
    pub fn color_space(&self) -> ColorSpace {
        ColorSpace::of(self.frame.fields())
    }
}

/// Waits till the GPU has come to `value` of `fence`.
fn wait_for(fence: &ID3D12Fence, value: u64) -> Result<(), Error> {
    // SAFETY: with no event, it comes back once the fence is there. It is where
    // it can be no further as soon as the device is lost.
    let at = unsafe {
        fence
            .SetEventOnCompletion(value, HANDLE::default())
            .map(|()| fence.GetCompletedValue())
    };
    match at {
        Ok(at) if at != u64::MAX => Ok(()),
        _ => Err(Error::DeviceLost),
    }
}

#[cfg(test)]
mod tests {
    use std::ptr;
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_FENCE_FLAG_NONE, D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES,
        D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        D3D12_RESOURCE_STATE_COMMON, D3D12CreateDevice,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
    use windows::core::IUnknown;

    use super::*;
    use crate::frame::made;
    use ffi::AVPixelFormat::AV_PIX_FMT_NV12;

    /// What FFmpeg gives as a picture that the driver decodes: `texture`, once
    /// `fence` is at 5.
    fn frame(
        texture: Option<&ID3D12Resource>,
        fence: Option<&ID3D12Fence>,
        set: impl FnOnce(&mut ffi::AVFrame),
    ) -> Result<UnfinishedVideoFrame, Error> {
        let picture = ffi::AVD3D12VAFrame {
            texture: texture.map_or(ptr::null_mut(), |texture| texture.as_raw().cast()),
            subresource_index: 0,
            sync_ctx: ffi::AVD3D12VASyncContext {
                fence: fence.map_or(ptr::null_mut(), |fence| fence.as_raw().cast()),
                event: ptr::null_mut(),
                fence_value: 5,
            },
            flags: 0,
        };
        let frame = made(size_of_val(&picture), |frame, data| {
            // SAFETY: memory of FFmpeg's, aligned for anything, as long as that.
            unsafe { data.cast::<ffi::AVD3D12VAFrame>().write(picture) };
            frame.format = ON_THE_GPU;
            (frame.width, frame.height) = (1920, 1080);
            frame.data[0] = data;
            set(frame);
        });
        UnfinishedVideoFrame::new(frame)
    }

    /// The CPU's own device, which decodes no video, and the turn of the test that
    /// has it: a process has one, and one of these counts who holds it.
    fn warp() -> (MutexGuard<'static, ()>, ID3D12Device) {
        static WARP: Mutex<()> = Mutex::new(());
        let turn = WARP.lock().unwrap_or_else(PoisonError::into_inner);
        let mut device = None;
        // SAFETY: `device` is a place for the interface that is asked for.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory1().unwrap();
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().unwrap();
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).unwrap();
        }
        (turn, device.unwrap())
    }

    /// Whoever asked decodes by the CPU then, and the device is theirs alone.
    #[test]
    fn a_device_that_decodes_no_video_is_an_error() {
        let (_turn, device) = warp();
        let references = || {
            let device: IUnknown = device.cast().unwrap();
            let (vtable, raw) = (device.vtable(), device.as_raw());
            // SAFETY: the reference that is let go of is the one just taken.
            unsafe {
                (vtable.AddRef)(raw);
                (vtable.Release)(raw)
            }
        };
        let before = references();
        let limits = VideoLimits {
            max_side: 8192,
            max_pixels: 8192 * 4352,
        };
        let made = D3d12VideoDecoder::new(VideoCodec::H264, &[], &device, limits, |_, _| true);
        assert_eq!(made.err(), Some(Error::Unsupported));
        assert_eq!(references(), before);
    }

    /// A texture that no one has drawn into, and a fence, of [`warp`]'s.
    fn on_warp() -> (MutexGuard<'static, ()>, ID3D12Resource, ID3D12Fence) {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 64,
            Height: 64,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..Default::default()
        };
        let (turn, device) = warp();
        let mut texture = None;
        // SAFETY: `texture` is a place for the interface that is asked for, and
        // the descriptions are there for the call.
        unsafe {
            let state = D3D12_RESOURCE_STATE_COMMON;
            device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    state,
                    None,
                    &mut texture,
                )
                .unwrap();
            let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            (turn, texture.unwrap(), fence)
        }
    }

    /// It is known of before the GPU is done with it, comes once it is, and
    /// keeps the texture.
    #[test]
    fn a_picture_is_waited_for() {
        let (_turn, texture, fence) = on_warp();
        let signal = |value| {
            // SAFETY: it may be signaled at any time, on any thread.
            unsafe { fence.Signal(value) }.unwrap();
        };
        signal(4);
        let unfinished = || frame(Some(&texture), Some(&fence), |_| {}).unwrap();
        std::thread::scope(|scope| {
            let picture = unfinished();
            let decoded = scope.spawn(|| picture.wait());
            std::thread::sleep(std::time::Duration::from_millis(20));
            assert!(!decoded.is_finished(), "it isn't there yet");
            signal(5);
            let decoded = decoded.join().unwrap().unwrap();
            assert_eq!(decoded.texture(), &texture);
        });
        // As it is once the device is lost.
        signal(u64::MAX);
        let lost = unfinished().wait();
        assert_eq!(lost.err(), Some(Error::DeviceLost));
    }

    #[test]
    fn a_picture_is_where_the_stream_says() {
        let (_turn, texture, fence) = on_warp();
        // SAFETY: as above.
        unsafe { fence.Signal(5) }.unwrap();
        let visible = |set: fn(&mut ffi::AVFrame)| {
            let frame = frame(Some(&texture), Some(&fence), set)?.wait()?;
            Ok(frame.visible_rect())
        };
        let rect = VisibleRect {
            x: 2,
            y: 4,
            width: 1918,
            height: 1076,
        };
        let cropped = visible(|frame| (frame.crop_left, frame.crop_top) = (2, 4));
        assert_eq!(cropped, Ok(rect));
        let none = visible(|frame| frame.width = 0);
        assert_eq!(none, Err(Error::InvalidData));
    }

    #[test]
    fn what_is_no_picture_of_the_gpus_is_refused() {
        let (_turn, texture, fence) = on_warp();
        let error = |texture, fence, set: fn(&mut ffi::AVFrame)| frame(texture, fence, set).err();
        let (texture, fence) = (Some(&texture), Some(&fence));
        let by_the_cpu = error(texture, fence, |frame| frame.format = AV_PIX_FMT_NV12);
        assert_eq!(by_the_cpu, Some(Error::Unsupported));
        for refused in [
            error(None, fence, |_| {}),
            error(texture, None, |_| {}),
            error(texture, fence, |frame| frame.data[0] = ptr::null_mut()),
        ] {
            assert_eq!(refused, Some(Error::InvalidData));
        }
    }
}
