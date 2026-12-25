//! Video that the GPU decodes, through Direct3D 12: FFmpeg reads the stream,
//! as it does for [`VideoDecoder`](crate::VideoDecoder), and has the driver
//! decode each picture into a texture of its own, on the device that it is
//! given (Chromium's `D3D12VideoDecoderWrapper`, with FFmpeg for what its
//! `H264Decoder` does).

use std::ffi::{c_int, c_void};
use std::ptr::NonNull;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Fence, ID3D12Resource};
use windows::core::Interface as _;

use crate::context::Context;
use crate::error::Error;
use crate::ffi;
use crate::frame::RawFrame;
use crate::video::{ColorSpace, VideoCodec, VideoLimits, pixel_aspect_of, positive};

/// Whether the GPU is to decode pictures so wide and so high, in pixels. Asked
/// as the stream says how large they are, each time it does, before the driver
/// has heard of it.
pub type IsForGpu = fn(width: u32, height: u32) -> bool;

/// What `opaque` of the context is, for [`get_format`]: none, which is null, once
/// the size of the pictures changed and FFmpeg isn't to decode any more.
type Asked = Option<IsForGpu>;

pub struct D3d12VideoDecoder {
    context: Context,
    limits: VideoLimits,
    is_for_gpu: IsForGpu,
}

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
        let device = DeviceContext::of(device)?;
        let context = Context::new(codec.id(), extradata, |context| {
            context.hw_device_ctx = device.into_raw();
            context.get_format = Some(get_format);
            context.opaque = is_for_gpu as *mut c_void;
            // The GPU has no use for threads of FFmpeg's.
            context.thread_count = 1;
            // What is broken isn't for the driver to see, and what the driver
            // can't do is to be heard of.
            context.err_recognition |= ffi::AV_EF_EXPLODE.cast_signed();
            context.max_pixels = limits.max_pixels.into();
        })?;
        Ok(Self {
            context,
            limits,
            is_for_gpu,
        })
    }

    /// Gives the decoder a packet: one picture, as the container has it.
    /// `timestamp` comes back with the picture, in whatever unit it is.
    ///
    /// With VP9 it fails with [`Error::SizeChanged`] once the pictures are of
    /// another size, before the driver has heard of it, and takes no more after
    /// that. Another decoder that is sent the same packet goes on, if that is
    /// made from no picture before it.
    pub fn send(&mut self, packet: &[u8], timestamp: i64) -> Result<(), Error> {
        self.check_size()?;
        self.context
            .send(packet, timestamp)
            .map_err(|error| self.refused(error))
    }

    /// The next picture in the order they are shown, which the GPU may still be
    /// at: another packet may be sent meanwhile, for it to go on with. `None`
    /// when it takes one to give a picture. After a `send`, until it gives
    /// `None`.
    pub fn receive(&mut self) -> Result<Option<UnfinishedVideoFrame>, Error> {
        self.check_size()?;
        let frame = self
            .context
            .receive()
            .map_err(|error| self.refused(error))?;
        frame.map(UnfinishedVideoFrame::new).transpose()
    }

    /// Says there are no more packets: `receive` gives the pictures the
    /// decoder still holds.
    pub fn finish(&mut self) {
        // It would go on with what is left of the last packet.
        if self.check_size().is_ok() {
            self.context.finish();
        }
    }

    /// That FFmpeg may be asked for something. Once the size changed it has
    /// let go of the driver's decoder, and still takes the pictures for the
    /// driver's.
    fn check_size(&self) -> Result<(), Error> {
        if self.context.opaque().is_null() {
            return Err(Error::SizeChanged);
        }
        Ok(())
    }

    /// `error`, or that the pictures aren't for the GPU: FFmpeg only says that
    /// it got none.
    fn refused(&self, error: Error) -> Error {
        if let Err(changed) = self.check_size() {
            return changed;
        }
        let (width, height) = self.context.picture_size();
        let size = positive(width).zip(positive(height));
        let is_for_gpu = size.is_none_or(|(width, height)| (self.is_for_gpu)(width, height));
        if !is_for_gpu || self.limits.are_passed_by(&self.context) {
            Error::Unsupported
        } else {
            error
        }
    }
}

/// An `AVHWDeviceContext`: what FFmpeg has of a device.
struct DeviceContext(NonNull<ffi::AVBufferRef>);

impl DeviceContext {
    fn of(device: &ID3D12Device) -> Result<Self, Error> {
        // SAFETY: it takes a number; null is checked.
        let context =
            unsafe { ffi::av_hwdevice_ctx_alloc(ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D12VA) };
        let this = NonNull::new(context).map(Self).ok_or(Error::OutOfMemory)?;
        // SAFETY: just allocated: a reference to a buffer that holds an
        // `AVHWDeviceContext`, whose `hwctx` is of the type for Direct3D 12.
        // Nothing else has it yet.
        let made = unsafe {
            let fields = this.0.as_ref().data.cast::<ffi::AVHWDeviceContext>();
            let fields = (*fields).hwctx.cast::<ffi::AVD3D12VADeviceContext>();
            // The reference is the context's from here, to let go of with
            // itself, made or not.
            (*fields).device = device.clone().into_raw().cast();
            // Where a driver has no textures apart for what others are made
            // from, a picture is one of those while it is drawn too.
            (*fields).resource_flags =
                ffi::D3D12_RESOURCE_FLAGS::D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS;
            ffi::av_hwdevice_ctx_init(this.0.as_ptr())
        };
        if made < 0 {
            return Err(Error::of(made));
        }
        Ok(this)
    }

    /// The reference, for whoever takes it to let go of.
    fn into_raw(self) -> *mut ffi::AVBufferRef {
        std::mem::ManuallyDrop::new(self).0.as_ptr()
    }
}

impl Drop for DeviceContext {
    fn drop(&mut self) {
        let mut context = self.0.as_ptr();
        // SAFETY: a reference of ours, not used after this.
        unsafe { ffi::av_buffer_unref(&mut context) };
    }
}

/// Has the driver decode, or no one: FFmpeg would do it by itself if it were
/// let.
///
/// It asks again when the size changes. A picture of VP9 may then be made from
/// ones of the size before: FFmpeg makes another decoder of the driver's, which
/// doesn't know those, and has it make the picture from the texture that it is
/// writing to, without a word (`ff_d3d12va_get_surface_index`). So the driver is
/// given no VP9 of a second size. H.264 changes its size only where nothing before
/// is needed.
unsafe extern "C" fn get_format(
    context: *mut ffi::AVCodecContext,
    offered: *const ffi::AVPixelFormat::Type,
) -> ffi::AVPixelFormat::Type {
    use ffi::AVPixelFormat::{
        AV_PIX_FMT_D3D12, AV_PIX_FMT_NONE, AV_PIX_FMT_YUV420P, AV_PIX_FMT_YUVJ420P,
    };
    // SAFETY: FFmpeg calls it on the thread that has it decode, with the
    // decoder's context, which it leaves alone meanwhile. `opaque` is what
    // `D3d12VideoDecoder::new` had put there before FFmpeg had the context, or the
    // null that is written here, which is none.
    let (width, height, by_the_cpu, asked) = unsafe {
        let context = &mut *context;
        // What it answered before stays there.
        let is_again = context.pix_fmt == AV_PIX_FMT_D3D12;
        if is_again && context.codec_id == VideoCodec::Vp9.id() {
            context.opaque = std::ptr::null_mut();
        }
        let asked = std::mem::transmute::<*mut c_void, Asked>(context.opaque);
        (context.width, context.height, context.sw_pix_fmt, asked)
    };
    let Some(is_for_gpu) = asked else {
        return AV_PIX_FMT_NONE;
    };
    let mut offered = offered;
    let is_offered = loop {
        // SAFETY: a list that ends with none, not read past it.
        match unsafe { *offered } {
            AV_PIX_FMT_NONE => break false,
            AV_PIX_FMT_D3D12 => break true,
            // SAFETY: it wasn't the last.
            _ => offered = unsafe { offered.add(1) },
        }
    };
    // The driver would leave pictures of more bits in textures of another format.
    let is_nv12 = matches!(by_the_cpu, AV_PIX_FMT_YUV420P | AV_PIX_FMT_YUVJ420P);
    let size = positive(width).zip(positive(height));
    if is_offered && is_nv12 && size.is_some_and(|(width, height)| is_for_gpu(width, height)) {
        AV_PIX_FMT_D3D12
    } else {
        AV_PIX_FMT_NONE
    }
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
        if fields.format != ffi::AVPixelFormat::AV_PIX_FMT_D3D12 {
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

/// Where in its texture a picture is, in pixels: the texture is as large as
/// what was decoded, whole blocks, of which the stream says what to crop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisibleRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl VisibleRect {
    fn of(fields: &ffi::AVFrame) -> Option<Self> {
        // FFmpeg has cropped it on the right and at the bottom.
        let within = |size: c_int, cropped: usize| {
            let (size, cropped) = (positive(size)?, u32::try_from(cropped).ok()?);
            Some((cropped, size.checked_sub(cropped).filter(|left| *left > 0)?))
        };
        let (x, width) = within(fields.width, fields.crop_left)?;
        let (y, height) = within(fields.height, fields.crop_top)?;
        Some(Self {
            x,
            y,
            width,
            height,
        })
    }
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
    use ffi::AVPixelFormat::{
        AV_PIX_FMT_D3D12, AV_PIX_FMT_NONE, AV_PIX_FMT_NV12, AV_PIX_FMT_YUV420P,
        AV_PIX_FMT_YUV420P10LE, AV_PIX_FMT_YUV444P, AV_PIX_FMT_YUVJ420P,
    };

    fn is_wide(width: u32, height: u32) -> bool {
        width > height
    }

    /// What FFmpeg is told to decode to, of `offered`, pictures of `size`: the
    /// last is what it has them in if it decodes them itself.
    fn picked(offered: &[ffi::AVPixelFormat::Type], size: (c_int, c_int)) -> c_int {
        picked_in_turn(VideoCodec::H264, offered, &[size])[0]
    }

    /// The same of `codec`, as the size of its pictures becomes each of `sizes`.
    fn picked_in_turn(
        codec: VideoCodec,
        offered: &[ffi::AVPixelFormat::Type],
        sizes: &[(c_int, c_int)],
    ) -> Vec<c_int> {
        let by_the_cpu = offered.last().copied().unwrap_or(AV_PIX_FMT_NONE);
        let offered = [offered, &[AV_PIX_FMT_NONE]].concat();
        // SAFETY: a context of our own, never opened, freed once.
        unsafe {
            let mut context = ffi::avcodec_alloc_context3(ptr::null());
            (*context).codec_id = codec.id();
            (*context).sw_pix_fmt = by_the_cpu;
            (*context).opaque = is_wide as IsForGpu as *mut c_void;
            let pick = |size: &(c_int, c_int)| {
                ((*context).width, (*context).height) = *size;
                let picked = get_format(context, offered.as_ptr());
                // As FFmpeg does, if it is told one.
                if picked != AV_PIX_FMT_NONE {
                    (*context).pix_fmt = picked;
                }
                picked
            };
            let picked = sizes.iter().map(pick).collect();
            ffi::avcodec_free_context(&mut context);
            picked
        }
    }

    /// Nothing decodes but the GPU, and only what is for it.
    #[test]
    fn only_the_gpu_decodes() {
        let offered = [AV_PIX_FMT_D3D12, AV_PIX_FMT_YUV420P];
        assert_eq!(picked(&offered, (640, 360)), AV_PIX_FMT_D3D12);
        let after_another = [AV_PIX_FMT_NV12, AV_PIX_FMT_D3D12, AV_PIX_FMT_YUVJ420P];
        assert_eq!(picked(&after_another, (640, 360)), AV_PIX_FMT_D3D12);
        assert_eq!(picked(&offered, (360, 640)), AV_PIX_FMT_NONE);
        // What the driver couldn't be set up for.
        assert_eq!(picked(&[AV_PIX_FMT_YUV420P], (640, 360)), AV_PIX_FMT_NONE);
        assert_eq!(picked(&[], (640, 360)), AV_PIX_FMT_NONE);
        // More bits, and more colors.
        for other in [AV_PIX_FMT_YUV420P10LE, AV_PIX_FMT_YUV444P] {
            let offered = [AV_PIX_FMT_D3D12, other];
            assert_eq!(picked(&offered, (640, 360)), AV_PIX_FMT_NONE);
        }
        for size in [(0, 0), (640, 0), (640, -1), (c_int::MIN, 1)] {
            assert_eq!(picked(&offered, size), AV_PIX_FMT_NONE, "{size:?}");
        }
    }

    /// The driver hears of one size of VP9, which may be odd, and of nothing after
    /// another, not even of the first again. Of H.264 it hears of any.
    #[test]
    fn the_driver_is_given_one_size_of_vp9() {
        let offered = [AV_PIX_FMT_D3D12, AV_PIX_FMT_YUV420P];
        let sizes = [(853, 481), (640, 360), (853, 481)];
        let of_vp9 = [AV_PIX_FMT_D3D12, AV_PIX_FMT_NONE, AV_PIX_FMT_NONE];
        assert_eq!(picked_in_turn(VideoCodec::Vp9, &offered, &sizes), of_vp9);
        let of_h264 = [AV_PIX_FMT_D3D12; 3];
        assert_eq!(picked_in_turn(VideoCodec::H264, &offered, &sizes), of_h264);
        // One that wasn't for the GPU doesn't count: the driver had none of it.
        let sizes = [(360, 640), (640, 360)];
        let of_vp9 = [AV_PIX_FMT_NONE, AV_PIX_FMT_D3D12];
        assert_eq!(picked_in_turn(VideoCodec::Vp9, &offered, &sizes), of_vp9);
    }

    /// The packets of a file that `tests/samples` has.
    fn packets(mut file: &'static [u8]) -> Vec<&'static [u8]> {
        let mut take = |len: usize| file.split_off(..len).unwrap();
        let mut number = || u32::from_le_bytes(take(4).try_into().unwrap()) as usize;
        let [_codec, _rate, _channels] = [number(), number(), number()];
        let (extradata, count) = (number(), number());
        take(extradata);
        let packet = |_| {
            let len = u32::from_le_bytes(take(4).try_into().unwrap());
            take(len as usize)
        };
        (0..count).map(packet).collect()
    }

    /// Has FFmpeg decode by itself where the driver would, and takes that for the
    /// driver when it asks again.
    unsafe extern "C" fn as_if_by_the_driver(
        context: *mut ffi::AVCodecContext,
        offered: *const ffi::AVPixelFormat::Type,
    ) -> ffi::AVPixelFormat::Type {
        // SAFETY: what FFmpeg gives `get_format`.
        unsafe {
            if (*context).pix_fmt == AV_PIX_FMT_NONE {
                return (*context).sw_pix_fmt;
            }
            (*context).pix_fmt = AV_PIX_FMT_D3D12;
            get_format(context, offered)
        }
    }

    /// It says so at the packet that has the other size, which another decoder
    /// goes on from if it needs none before it, and is of no use after that.
    #[test]
    fn a_decoder_of_vp9_ends_at_another_size() {
        let limits = VideoLimits {
            max_side: 8192,
            max_pixels: 8192 * 4352,
        };
        let decoder = || D3d12VideoDecoder {
            context: Context::new(VideoCodec::Vp9.id(), &[], |context| {
                context.get_format = Some(as_if_by_the_driver);
                context.opaque = is_wide as IsForGpu as *mut c_void;
                context.thread_count = 1;
            })
            .unwrap(),
            limits,
            is_for_gpu: is_wide,
        };
        // That it is of the CPU's is all that is wrong with one.
        let gives_one = |decoder: &mut D3d12VideoDecoder| {
            assert_eq!(decoder.receive().err(), Some(Error::Unsupported));
            assert!(decoder.receive().unwrap().is_none());
        };
        let small = packets(include_bytes!("../tests/samples/vp9_444.packets"));
        let large = packets(include_bytes!("../tests/samples/vp9.packets"));

        // Has the first of the pictures kept shown again, which says no size.
        let again: &[u8] = &[0b1010_1000];

        let mut first = decoder();
        first.is_for_gpu = |_, _| true;
        for packet in small.iter().chain([&again]) {
            assert_eq!(first.send(packet, 0), Ok(()));
            gives_one(&mut first);
        }
        for packet in [large[0], again, large[1], small[0]] {
            assert_eq!(first.send(packet, 0), Err(Error::SizeChanged));
            assert_eq!(first.receive().err(), Some(Error::SizeChanged));
        }
        first.finish();
        assert_eq!(first.receive().err(), Some(Error::SizeChanged));
        // FFmpeg wasn't told that.
        assert_ne!(first.context.send(large[0], 0), Err(Error::Finished));

        let mut second = decoder();
        for packet in &large[..2] {
            assert_eq!(second.send(packet, 0), Ok(()));
            gives_one(&mut second);
        }
        // From where it needs those before it there is no going on.
        assert_eq!(decoder().send(large[1], 0), Err(Error::InvalidData));
    }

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
            frame.format = AV_PIX_FMT_D3D12;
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
        let made = D3d12VideoDecoder::new(VideoCodec::H264, &[], &device, limits, is_wide);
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

    /// FFmpeg crops a texture on the right and at the bottom, and says how much
    /// is left to crop.
    #[test]
    fn a_picture_is_where_the_stream_says() {
        let (_turn, texture, fence) = on_warp();
        // SAFETY: as above.
        unsafe { fence.Signal(5) }.unwrap();
        let visible = |set: fn(&mut ffi::AVFrame)| {
            let frame = frame(Some(&texture), Some(&fence), set)?.wait()?;
            Ok(frame.visible_rect())
        };
        let rect = |x, y, width, height| VisibleRect {
            x,
            y,
            width,
            height,
        };
        assert_eq!(visible(|_| {}), Ok(rect(0, 0, 1920, 1080)));
        let cropped = visible(|frame| (frame.crop_left, frame.crop_top) = (2, 4));
        assert_eq!(cropped, Ok(rect(2, 4, 1918, 1076)));
        let one_pixel = visible(|frame| (frame.crop_left, frame.crop_top) = (1919, 1079));
        assert_eq!(one_pixel, Ok(rect(1919, 1079, 1, 1)));
        for none in [
            visible(|frame| frame.crop_left = 1920),
            visible(|frame| frame.crop_top = 1081),
            visible(|frame| frame.crop_left = usize::MAX),
            visible(|frame| frame.width = 0),
            visible(|frame| frame.height = -1080),
        ] {
            assert_eq!(none, Err(Error::InvalidData));
        }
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
