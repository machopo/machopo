//! Media Foundation's two decoders on the CPU, driven alike: a packet in, what it decodes to out.
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use windows::Win32::Foundation::{E_FAIL, HMODULE};
use windows::Win32::Media::MediaFoundation::{CODECAPI_AVDecNumWorkerThreads, CODECAPI_AVDecVideoAcceleration_H264, CODECAPI_AVLowLatencyMode};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, IClassFactory};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::{GUID, HRESULT, Interface, PCWSTR, Result, s, w};

const AAC: GUID = GUID::from_u128(0x32d186a7_218f_4c75_8876_dd77273a8999);

pub fn load(dll: PCWSTR) -> Result<HMODULE> { unsafe { LoadLibraryExW(dll, None, LOAD_LIBRARY_SEARCH_SYSTEM32) } }

pub fn start(socket: bool) -> Result<()> { unsafe { MFStartup(MF_VERSION, if socket { MFSTARTUP_FULL } else { MFSTARTUP_NOSOCKET }) } }

fn which(codec: u32) -> (PCWSTR, GUID) { if codec == 0 { (w!("msmpeg2vdec.dll"), CMSH264DecoderMFT) } else { (w!("MSAudDecMFT.dll"), AAC) } }

pub fn dll(codec: u32) -> PCWSTR { which(codec).0 }

/// The decoder: by COM (the registry says which DLL), or asked of its DLL.
pub fn make(codec: u32, by_com: bool) -> Result<IMFTransform> { unsafe {
    let (dll, class) = which(codec);
    if by_com {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        return CoCreateInstance(&class, None, CLSCTX_INPROC_SERVER);
    }
    let get: unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT =
        std::mem::transmute(GetProcAddress(load(dll)?, s!("DllGetClassObject")).ok_or(E_FAIL)?);
    let mut factory: Option<IClassFactory> = None;
    get(&class, &IClassFactory::IID, (&raw mut factory).cast()).ok()?;
    factory.ok_or(E_FAIL)?.CreateInstance(None)
} }

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Shape { pub width: u32, pub height: u32, pub stride: u32, pub coded_height: u32, pub x: u32, pub y: u32, pub rate: u32, pub channels: u32, pub mask: u32 }

/// A picture (NV12, as the decoder laid it out) or a sound (f32).
pub struct Output { pub pts: i64, pub shape: Shape, pub data: Vec<u8>, pub discontinuous: bool, pub duration: i64 }

pub struct Config<'a> { pub codec: u32, pub a: u32, pub b: u32, pub extra: &'a [u8], pub low_latency: bool, pub threads: u32, pub by_com: bool, pub fill: Option<u8>, pub leave: bool }

pub struct Decoder { transform: IMFTransform, codec: u32, shape: Shape, sample: Option<(IMFSample, IMFMediaBuffer)>, size: u32, pub first: bool, fill: Option<u8>, leave: bool }

type Told<T> = std::result::Result<T, String>;
fn step(what: &'static str) -> impl Fn(windows::core::Error) -> String { move |e| format!("{what}: {:#x} {}", e.code().0, e.message()) }

impl Decoder {
    pub fn new(config: &Config) -> Told<Self> { unsafe {
        let transform = make(config.codec, config.by_com).map_err(step("the decoder"))?;
        let input = MFCreateMediaType().map_err(step("MFCreateMediaType"))?;
        let set = || -> Result<()> {
            if config.codec == 0 {
                let attributes = transform.GetAttributes()?;
                // Never the GPU: it is given no device either.
                attributes.SetUINT32(&CODECAPI_AVDecVideoAcceleration_H264, 0)?;
                if config.low_latency { attributes.SetUINT32(&CODECAPI_AVLowLatencyMode, 1)?; }
                if config.threads > 0 { attributes.SetUINT32(&CODECAPI_AVDecNumWorkerThreads, config.threads)?; }
                input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
                input.SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(config.a) << 32) | u64::from(config.b))?;
                input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_MixedInterlaceOrProgressive.0 as u32)?;
            } else {
                // What follows the WAVEFORMATEX of a HEAACWAVEINFO: raw packets, no profile said; then the AudioSpecificConfig.
                let mut user = vec![0, 0, 0xFE, 0, 0, 0, 0, 0, 0, 0, 0, 0];
                user.extend_from_slice(config.extra);
                input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
                input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, config.a)?;
                input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, config.b)?;
                input.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                input.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
                input.SetBlob(&MF_MT_USER_DATA, &user)?;
            }
            Ok(())
        };
        set().map_err(step("the input's type"))?;
        transform.SetInputType(0, &input, 0).map_err(step("SetInputType"))?;
        let mut this = Self { transform, codec: config.codec, shape: Shape::default(), sample: None, size: 0, first: true, fill: config.fill, leave: config.leave };
        this.set_output().map_err(step("SetOutputType"))?;
        this.message(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING)?;
        this.message(MFT_MESSAGE_NOTIFY_START_OF_STREAM)?;
        Ok(this)
    } }

    fn message(&self, message: MFT_MESSAGE_TYPE) -> Told<()> { unsafe { self.transform.ProcessMessage(message, 0) }.map_err(step("ProcessMessage")) }

    /// The first type that is what is wanted, of those it offers for as many channels as it has.
    fn set_output(&mut self) -> Result<()> { unsafe {
        let wanted = if self.codec == 0 { MFVideoFormat_NV12 } else { MFAudioFormat_Float };
        for i in 0.. {
            let kind = self.transform.GetOutputAvailableType(0, i)?;
            if kind.GetGUID(&MF_MT_SUBTYPE)? != wanted { continue; }
            self.transform.SetOutputType(0, &kind, 0)?;
            let mut shape = Shape::default();
            if self.codec == 0 {
                let size = kind.GetUINT64(&MF_MT_FRAME_SIZE)?;
                (shape.width, shape.height) = ((size >> 32) as u32, size as u32);
                shape.coded_height = shape.height;
                shape.stride = kind.GetUINT32(&MF_MT_DEFAULT_STRIDE).unwrap_or(shape.width);
                let mut area = MFVideoArea::default();
                if kind.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, std::slice::from_raw_parts_mut((&raw mut area).cast(), size_of::<MFVideoArea>()), None).is_ok() {
                    (shape.width, shape.height) = (area.Area.cx as u32, area.Area.cy as u32);
                    (shape.x, shape.y) = (area.OffsetX.value as u32, area.OffsetY.value as u32);
                }
            } else {
                shape.rate = kind.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
                shape.channels = kind.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?;
                shape.mask = kind.GetUINT32(&MF_MT_AUDIO_CHANNEL_MASK).unwrap_or(0);
            }
            self.shape = shape;
            self.sample = None;
            self.size = self.transform.GetOutputStreamInfo(0)?.cbSize;
            return Ok(());
        }
        unreachable!()
    } }

    /// Whether it took it. If not, it has something to give first.
    pub fn send(&mut self, data: &[u8], pts: i64) -> Told<bool> { unsafe {
        let make = || -> Result<IMFSample> {
            let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
            let mut at = std::ptr::null_mut();
            buffer.Lock(&mut at, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), at, data.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(data.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(pts)?;
            if self.first { sample.SetUINT32(&MFSampleExtension_Discontinuity, 1)?; }
            Ok(sample)
        };
        let sample = make().map_err(step("the packet's sample"))?;
        match self.transform.ProcessInput(0, &sample, 0) {
            Ok(()) => { self.first = false; Ok(true) }
            Err(e) if e.code() == MF_E_NOTACCEPTING => Ok(false),
            Err(e) => Err(step("ProcessInput")(e)),
        }
    } }

    pub fn finish(&mut self) -> Told<()> { self.message(MFT_MESSAGE_NOTIFY_END_OF_STREAM)?; self.message(MFT_MESSAGE_COMMAND_DRAIN) }

    /// It gives all it has, and goes on.
    pub fn drain(&mut self) -> Told<()> { self.message(MFT_MESSAGE_COMMAND_DRAIN) }

    /// What comes next is from elsewhere.
    pub fn flush(&mut self) -> Told<()> { self.first = true; self.message(MFT_MESSAGE_COMMAND_FLUSH) }

    pub fn receive(&mut self) -> Told<Option<Output>> { unsafe {
        for _ in 0..16 {
            if self.sample.is_none() {
                let make = || -> Result<_> { let buffer = MFCreateMemoryBuffer(self.size)?; let sample = MFCreateSample()?; sample.AddBuffer(&buffer)?; Ok((sample, buffer)) };
                self.sample = Some(make().map_err(step("the output's sample"))?);
            }
            let (sample, buffer) = self.sample.clone().unwrap();
            if let Some(value) = self.fill {
                // So that what the decoder doesn't write is seen.
                let (mut at, mut most) = (std::ptr::null_mut(), 0);
                buffer.Lock(&mut at, Some(&mut most), None).map_err(step("Lock"))?;
                std::ptr::write_bytes(at, value, most as usize);
                buffer.Unlock().map_err(step("Unlock"))?;
            }
            buffer.SetCurrentLength(0).map_err(step("SetCurrentLength"))?;
            sample.DeleteAllItems().map_err(step("DeleteAllItems"))?;
            let mut output = [MFT_OUTPUT_DATA_BUFFER { pSample: ManuallyDrop::new(Some(sample.clone())), ..Default::default() }];
            let mut status = 0;
            let result = self.transform.ProcessOutput(0, &mut output, &mut status);
            drop(ManuallyDrop::take(&mut output[0].pSample));
            drop(ManuallyDrop::take(&mut output[0].pEvents));
            match result {
                Ok(()) => {
                    let copy = || -> Result<Output> {
                        let (mut at, mut length) = (std::ptr::null_mut(), 0);
                        buffer.Lock(&mut at, None, Some(&mut length))?;
                        let data = if length == 0 || self.leave { Vec::new() } else { std::slice::from_raw_parts(at, length as usize).to_vec() };
                        buffer.Unlock()?;
                        Ok(Output { pts: sample.GetSampleTime().unwrap_or(-1), duration: sample.GetSampleDuration().unwrap_or(-1), shape: self.shape, data, discontinuous: sample.GetUINT32(&MFSampleExtension_Discontinuity).unwrap_or(0) != 0 })
                    };
                    return copy().map(Some).map_err(step("the output"));
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.set_output().map_err(step("a new SetOutputType"))?,
                Err(e) => return Err(step("ProcessOutput")(e)),
            }
        }
        Err("it keeps changing its type".to_owned())
    } }
}

impl Output {
    /// The planes of what is shown of the picture, Y then U then V, row by row, as `ffmpeg` writes yuv420p.
    pub fn planes(&self) -> Vec<u8> {
        let s = self.shape;
        let (stride, width, height) = (s.stride as usize, s.width as usize, s.height as usize);
        let mut out = Vec::with_capacity(width * height * 3 / 2);
        for y in 0..height { let at = (y + s.y as usize) * stride + s.x as usize; out.extend_from_slice(&self.data[at..at + width]); }
        let chroma = stride * s.coded_height as usize;
        for plane in 0..2 {
            for y in 0..height.div_ceil(2) {
                let at = chroma + (y + s.y as usize / 2) * stride + s.x as usize / 2 * 2;
                out.extend((0..width.div_ceil(2)).map(|x| self.data[at + x * 2 + plane]));
            }
        }
        out
    }
}
