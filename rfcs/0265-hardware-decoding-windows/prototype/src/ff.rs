//! FFmpeg, on the CPU or with the GPU's decoder through Direct3D 12 or 11.
#![allow(non_camel_case_types, non_upper_case_globals, non_snake_case, dead_code, clippy::all, unsafe_op_in_unsafe_fn)]
use crate::clip::{Codec, hash_nv12};
use crate::{Picture, Place};
use core::ffi::{c_int, c_void};
use windows::Win32::Graphics::Direct3D11::{D3D11_BIND_DECODER, D3D11_BIND_SHADER_RESOURCE, D3D11_RESOURCE_MISC_SHARED, D3D11_RESOURCE_MISC_SHARED_NTHANDLE, ID3D11Device, ID3D11Texture2D};
use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS, ID3D12Device, ID3D12Fence, ID3D12Resource};
use windows::core::Interface;

mod sys { #![allow(warnings)] include!(env!("GREMPREG_BINDINGS")); }
use sys::*;

#[repr(C)] struct HwDevice { class: *const c_void, kind: c_int, hwctx: *mut c_void, free: *mut c_void, opaque: *mut c_void }
#[repr(C)] struct D3d12Device { device: *mut c_void, video: *mut c_void, lock: *mut c_void, unlock: *mut c_void, lock_ctx: *mut c_void, resource_flags: i32, heap_flags: i32 }
#[repr(C)] struct D3d11Device { device: *mut c_void, context: *mut c_void, video: *mut c_void, video_context: *mut c_void, lock: *mut c_void, unlock: *mut c_void, lock_ctx: *mut c_void, bind: u32, misc: u32 }
#[repr(C)] struct D3d12Frame { texture: *mut c_void, slice: c_int, fence: *mut c_void, event: *mut c_void, value: u64, flags: c_int }

pub enum How { Cpu { threads: i32 }, D3d12 { device: ID3D12Device, simultaneous: bool }, D3d11 { device: ID3D11Device, shared: bool } }

pub struct Decoder { context: *mut AVCodecContext, packet: *mut AVPacket, device: *mut AVBufferRef }

struct Frame(*mut AVFrame);
impl Drop for Frame { fn drop(&mut self) { unsafe { av_frame_free(&mut self.0) } } }

/// The GPU's format or nothing: FFmpeg isn't to fall back to the CPU by itself here.
unsafe extern "C" fn get_format(context: *mut AVCodecContext, formats: *const AVPixelFormat::Type) -> AVPixelFormat::Type {
    let want = (*context).opaque as isize as AVPixelFormat::Type;
    let mut at = formats;
    while *at != AVPixelFormat::AV_PIX_FMT_NONE { if *at == want { return want } at = at.add(1); }
    AVPixelFormat::AV_PIX_FMT_NONE
}

impl Decoder {
    pub fn new(codec: Codec, how: How, extra: i32) -> Result<Self, String> { unsafe {
        let id = match codec { Codec::H264 => AVCodecID::AV_CODEC_ID_H264, Codec::Vp9 => AVCodecID::AV_CODEC_ID_VP9 };
        let decoder = avcodec_find_decoder(id);
        let context = avcodec_alloc_context3(decoder);
        let mut device = std::ptr::null_mut();
        let mut on = |kind, format: AVPixelFormat::Type, set: &dyn Fn(*mut c_void)| -> Result<(), String> {
            device = av_hwdevice_ctx_alloc(kind);
            if device.is_null() { return Err("av_hwdevice_ctx_alloc".into()) }
            set((*((*device).data as *mut HwDevice)).hwctx);
            let r = av_hwdevice_ctx_init(device);
            if r < 0 { return Err(format!("av_hwdevice_ctx_init: {r}")) }
            (*context).hw_device_ctx = av_buffer_ref(device);
            (*context).get_format = Some(get_format);
            (*context).opaque = format as isize as *mut c_void;
            (*context).extra_hw_frames = extra;
            Ok(())
        };
        match how {
            How::Cpu { threads } => (*context).thread_count = threads,
            How::D3d12 { device: raw, simultaneous } => on(AVHWDeviceType::AV_HWDEVICE_TYPE_D3D12VA, AVPixelFormat::AV_PIX_FMT_D3D12, &|at| {
                let at = at as *mut D3d12Device;
                (*at).device = raw.clone().into_raw();
                if simultaneous { (*at).resource_flags = D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS.0 }
            })?,
            How::D3d11 { device: raw, shared } => on(AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA, AVPixelFormat::AV_PIX_FMT_D3D11, &|at| {
                let at = at as *mut D3d11Device;
                (*at).device = raw.clone().into_raw();
                (*at).bind = (D3D11_BIND_DECODER.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
                if shared { (*at).misc = (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32 }
            })?,
        }
        let r = avcodec_open2(context, decoder, std::ptr::null_mut());
        if r < 0 { return Err(format!("avcodec_open2: {r}")) }
        Ok(Self { context, packet: av_packet_alloc(), device })
    } }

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
            let resource = ID3D12Resource::from_raw_borrowed(&at.texture).unwrap().clone();
            let fence = ID3D12Fence::from_raw_borrowed(&at.fence).unwrap().clone();
            Place::D3d12 { resource, slice: at.slice as u32, fence: Some((fence, at.value)) }
        } else if f.format == AVPixelFormat::AV_PIX_FMT_D3D11 {
            let texture = f.data[0] as *mut c_void;
            Place::D3d11 { texture: ID3D11Texture2D::from_raw_borrowed(&texture).unwrap().clone(), slice: f.data[1] as usize as u32 }
        } else { Place::Cpu };
        Ok(Some(Picture { pts: f.pts, width: f.width as u32, height: f.height as u32, place, hold: Box::new(frame) }))
    } }

    pub fn flush(&mut self) { unsafe { avcodec_flush_buffers(self.context) } }

    /// The hash of a picture the CPU decoded, as one the GPU did has.
    pub fn hash_cpu(picture: &Picture) -> u64 { unsafe {
        let f = &*picture.hold.downcast_ref::<Frame>().unwrap().0;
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

impl Drop for Decoder { fn drop(&mut self) { unsafe {
    avcodec_free_context(&mut self.context);
    av_packet_free(&mut self.packet);
    av_buffer_unref(&mut self.device);
} } }

pub fn quiet(quiet: bool) { unsafe { av_log_set_level(if quiet { AV_LOG_QUIET as c_int } else { 32 }) } }
