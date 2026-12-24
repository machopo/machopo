//! FFmpeg on the CPU, or with the GPU's decoder through Direct3D 11 or 12: one device's context for all decoders, as it has the
//! lock that keeps one's picture from getting between another's calls.
#![allow(non_camel_case_types, non_upper_case_globals, non_snake_case, dead_code, clippy::all, unsafe_op_in_unsafe_fn)]
use crate::clip::{Codec, hash_nv12};
use core::ffi::{c_int, c_void};
use windows::Win32::Graphics::Direct3D11::{D3D11_BIND_DECODER, D3D11_BIND_SHADER_RESOURCE, ID3D11Device, ID3D11Texture2D};
use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Fence, ID3D12Resource};
use windows::core::Interface;
mod sys { #![allow(warnings)] include!(env!("GREMPREG_BINDINGS")); }
use sys::*;

#[repr(C)] struct HwDevice { class: *const c_void, kind: c_int, hwctx: *mut c_void, free: *mut c_void, opaque: *mut c_void }
#[repr(C)] struct D3d12Device { device: *mut c_void, video: *mut c_void, lock: Lock, unlock: Lock, lock_ctx: *mut c_void, resource_flags: i32, heap_flags: i32 }
#[repr(C)] struct D3d11Device { device: *mut c_void, context: *mut c_void, video: *mut c_void, video_context: *mut c_void, lock: Lock, unlock: Lock, lock_ctx: *mut c_void, bind: u32, misc: u32 }
#[repr(C)] struct D3d12Frame { texture: *mut c_void, slice: c_int, fence: *mut c_void, event: *mut c_void, value: u64, flags: c_int }
#[repr(C)] struct HwFrames { class: *const c_void, device_ref: *mut c_void, device_ctx: *mut c_void, hwctx: *mut c_void, free: *mut c_void, opaque: *mut c_void, pool: *mut c_void, initial_pool_size: c_int, format: c_int, sw_format: c_int, width: c_int, height: c_int }
type Lock = Option<unsafe extern "C" fn(*mut c_void)>;

pub enum Place { Cpu, D3d11 { texture: ID3D11Texture2D, slice: u32 }, D3d12 { resource: ID3D12Resource, fence: ID3D12Fence, value: u64 } }
pub struct Picture { pub pts: i64, pub width: u32, pub height: u32, pub place: Place, frame: Frame }
struct Frame(*mut AVFrame);
unsafe impl Send for Frame {}
impl Drop for Frame { fn drop(&mut self) { unsafe { av_frame_free(&mut self.0) } } }

pub struct Device { at: *mut AVBufferRef, format: AVPixelFormat::Type }
unsafe impl Send for Device {}
unsafe impl Sync for Device {}
impl Device {
    fn new(kind: AVHWDeviceType::Type, format: AVPixelFormat::Type, set: impl FnOnce(*mut c_void)) -> Self { unsafe {
        let at = av_hwdevice_ctx_alloc(kind);
        assert!(!at.is_null());
        set((*((*at).data as *mut HwDevice)).hwctx);
        let r = av_hwdevice_ctx_init(at);
        assert!(r >= 0, "av_hwdevice_ctx_init: {r}");
        Self { at, format }
    } }
    pub fn eleven(device: &ID3D11Device) -> Self {
        Self::new(AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA, AVPixelFormat::AV_PIX_FMT_D3D11, |at| unsafe {
            let at = at as *mut D3d11Device;
            (*at).device = device.clone().into_raw();
            (*at).bind = (D3D11_BIND_DECODER.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
        })
    }
    pub fn twelve(device: &ID3D12Device) -> Self {
        Self::new(AVHWDeviceType::AV_HWDEVICE_TYPE_D3D12VA, AVPixelFormat::AV_PIX_FMT_D3D12, |at| unsafe { (*(at as *mut D3d12Device)).device = device.clone().into_raw() })
    }
    /// Direct3D 11's context has nothing of a decoder's while `run` does.
    pub fn locked<T>(&self, run: impl FnOnce() -> T) -> T { unsafe {
        let at = &*((*((*self.at).data as *mut HwDevice)).hwctx as *mut D3d11Device);
        at.lock.unwrap()(at.lock_ctx);
        let result = run();
        at.unlock.unwrap()(at.lock_ctx);
        result
    } }
}

/// What `get_format` needs: how many textures, where not as many as FFmpeg makes by itself.
struct Wanted { device: *mut AVBufferRef, format: AVPixelFormat::Type, by_level: bool, made: Vec<i32> }

/// The most pictures a stream of this level and size refers to (H.264's table A-1).
fn most(level: i32, width: i32, height: i32) -> i32 {
    let mbs = match level { ..=10 => 396, 11 => 900, 12 | 13 | 20 => 2376, 21 => 4752, 22 | 30 => 8100, 31 => 18000, 32 => 20480, 40 | 41 => 32768, 42 => 34816, 50 => 110_400, 51 | 52 => 184_320, _ => 696_320 };
    (mbs / ((width + 15) / 16 * ((height + 15) / 16)).max(1)).min(16)
}

unsafe extern "C" fn get_format(context: *mut AVCodecContext, formats: *const AVPixelFormat::Type) -> AVPixelFormat::Type {
    let wanted = &mut *((*context).opaque as *mut Wanted);
    let mut at = formats;
    while *at != wanted.format { if *at == AVPixelFormat::AV_PIX_FMT_NONE { return *at } at = at.add(1); }
    if wanted.by_level {
        let mut frames = std::ptr::null_mut();
        if avcodec_get_hw_frames_parameters(context, wanted.device, wanted.format, &mut frames) < 0 { return AVPixelFormat::AV_PIX_FMT_NONE }
        let f = &mut *((*frames).data as *mut HwFrames);
        f.initial_pool_size = most((*context).level, f.width, f.height) + 2;
        wanted.made.push(f.initial_pool_size);
        if av_hwframe_ctx_init(frames) < 0 { av_buffer_unref(&mut frames); return AVPixelFormat::AV_PIX_FMT_NONE }
        (*context).hw_frames_ctx = frames;
    }
    wanted.format
}

pub struct Decoder { context: *mut AVCodecContext, packet: *mut AVPacket, wanted: Box<Wanted> }
unsafe impl Send for Decoder {}
impl Decoder {
    pub fn new(codec: Codec, device: Option<&Device>, by_level: bool) -> Result<Self, String> { unsafe {
        let decoder = avcodec_find_decoder(match codec { Codec::H264 => AVCodecID::AV_CODEC_ID_H264, Codec::Vp9 => AVCodecID::AV_CODEC_ID_VP9 });
        let context = avcodec_alloc_context3(decoder);
        let mut wanted = Box::new(Wanted { device: device.map_or(std::ptr::null_mut(), |d| d.at), format: device.map_or(0, |d| d.format), by_level, made: Vec::new() });
        if let Some(device) = device {
            (*context).hw_device_ctx = av_buffer_ref(device.at);
            (*context).get_format = Some(get_format);
            (*context).opaque = (&raw mut *wanted).cast();
            if !by_level { (*context).extra_hw_frames = 6; }
        } else { (*context).thread_count = 0; }
        let r = avcodec_open2(context, decoder, std::ptr::null_mut());
        if r < 0 { return Err(format!("avcodec_open2: {r}")) }
        Ok(Self { context, packet: av_packet_alloc(), wanted })
    } }
    pub fn pools(&self) -> &[i32] { &self.wanted.made }

    /// `false` where it takes no more until pictures are taken.
    pub fn send(&mut self, data: Option<(&[u8], i64)>) -> Result<bool, String> { unsafe {
        let r = match data {
            Some((data, pts)) => {
                assert_eq!(av_new_packet(self.packet, data.len() as c_int), 0);
                std::ptr::copy_nonoverlapping(data.as_ptr(), (*self.packet).data, data.len());
                (*self.packet).pts = pts;
                let r = avcodec_send_packet(self.context, self.packet);
                av_packet_unref(self.packet);
                r
            }
            None => avcodec_send_packet(self.context, std::ptr::null()),
        };
        if r == GREMPREG_ERROR_AGAIN { Ok(false) } else if r < 0 { Err(format!("avcodec_send_packet: {r}")) } else { Ok(true) }
    } }

    pub fn receive(&mut self) -> Result<Option<Picture>, String> { unsafe {
        let frame = Frame(av_frame_alloc());
        let r = avcodec_receive_frame(self.context, frame.0);
        if r == GREMPREG_ERROR_AGAIN || r == GREMPREG_ERROR_END { return Ok(None) }
        if r < 0 { return Err(format!("avcodec_receive_frame: {r}")) }
        let f = &*frame.0;
        let place = if f.format == AVPixelFormat::AV_PIX_FMT_D3D12 {
            let at = &*(f.data[0] as *const D3d12Frame);
            Place::D3d12 { resource: ID3D12Resource::from_raw_borrowed(&at.texture).unwrap().clone(), fence: ID3D12Fence::from_raw_borrowed(&at.fence).unwrap().clone(), value: at.value }
        } else if f.format == AVPixelFormat::AV_PIX_FMT_D3D11 {
            let texture = f.data[0] as *mut c_void;
            Place::D3d11 { texture: ID3D11Texture2D::from_raw_borrowed(&texture).unwrap().clone(), slice: f.data[1] as usize as u32 }
        } else { Place::Cpu };
        Ok(Some(Picture { pts: f.pts, width: f.width as u32, height: f.height as u32, place, frame }))
    } }
}
impl Drop for Decoder { fn drop(&mut self) { unsafe { avcodec_free_context(&mut self.context); av_packet_free(&mut self.packet); } } }

impl Picture {
    /// The hash of a picture the CPU decoded, as one the GPU did has.
    pub fn hash(&self) -> u64 { unsafe {
        let f = &*self.frame.0;
        let (w, h) = (f.width as usize, f.height as usize);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let plane = |i: usize, h: usize| std::slice::from_raw_parts(f.data[i], f.linesize[i] as usize * h);
        let (u, v) = (plane(1, ch), plane(2, ch));
        let mut uv = vec![0; cw * 2 * ch];
        for row in 0..ch {
            let (u, v) = (&u[row * f.linesize[1] as usize..][..cw], &v[row * f.linesize[2] as usize..][..cw]);
            for (to, (u, v)) in uv[row * cw * 2..][..cw * 2].chunks_exact_mut(2).zip(u.iter().zip(v)) { to[0] = *u; to[1] = *v; }
        }
        hash_nv12(w, h, plane(0, h), f.linesize[0] as usize, &uv, cw * 2)
    } }
}

pub fn quiet(quiet: bool) { unsafe { av_log_set_level(if quiet { AV_LOG_QUIET as c_int } else { 24 }) } }
