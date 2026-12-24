//! The system's H.264 decoder (Media Foundation's), with the GPU through Direct3D 11 or 12.
use crate::{Picture, Place};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D11::{D3D11_BIND_DECODER, D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC, ID3D11Texture2D};
use windows::Win32::Graphics::Direct3D12::{ID3D12CommandQueue, ID3D12Resource};
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_INVALID_CALL;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, IClassFactory};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::{GUID, HRESULT, IUnknown, Interface, PCWSTR, Result, s, w};

pub fn load(name: PCWSTR) -> Result<windows::Win32::Foundation::HMODULE> { unsafe { LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32) } }

pub fn start() -> Result<()> { unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) } }

/// The decoder, by COM (the registry says which DLL).
pub fn by_com() -> Result<IMFTransform> { unsafe {
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    CoCreateInstance(&CMSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)
} }

/// The decoder, asked of its DLL.
pub fn by_dll() -> Result<IMFTransform> { unsafe {
    let dll = load(w!("msmpeg2vdec.dll"))?;
    let get: unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut core::ffi::c_void) -> HRESULT =
        std::mem::transmute(GetProcAddress(dll, s!("DllGetClassObject")).ok_or(E_FAIL)?);
    let mut factory: Option<IClassFactory> = None;
    get(&CMSH264DecoderMFT, &IClassFactory::IID, (&raw mut factory).cast()).ok()?;
    factory.ok_or(E_FAIL)?.CreateInstance(None)
} }

pub struct Decoder { transform: IMFTransform, _manager: Option<IMFDXGIDeviceManager>, queue: Option<ID3D12CommandQueue>, size: (u32, u32), said: bool }

impl Decoder {
    /// `device` is an `ID3D11Device` or, with the `queue` that reads the pictures, an `ID3D12Device`; none: the CPU decodes.
    pub fn new(transform: IMFTransform, device: Option<&IUnknown>, queue: Option<ID3D12CommandQueue>, size: (u32, u32), extra: u32) -> std::result::Result<Self, String> { unsafe {
        let step = |what: &'static str| move |e: windows::core::Error| format!("{what}: {e}");
        let attributes = transform.GetAttributes().map_err(step("GetAttributes"))?;
        let aware = attributes.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0);
        let mut manager = None;
        if let Some(device) = device {
            let mut token = 0;
            MFCreateDXGIDeviceManager(&mut token, &mut manager).map_err(step("MFCreateDXGIDeviceManager"))?;
            let manager = manager.as_ref().unwrap();
            manager.ResetDevice(device, token).map_err(step("ResetDevice"))?;
            attributes.SetUINT32(&MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT, extra).map_err(step("MINIMUM_OUTPUT_SAMPLE_COUNT"))?;
            attributes.SetUINT32(&MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT_PROGRESSIVE, extra).map_err(step("MINIMUM_OUTPUT_SAMPLE_COUNT_PROGRESSIVE"))?;
            transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize).map_err(step("SET_D3D_MANAGER"))?;
            if let Ok(output) = transform.GetOutputStreamAttributes(0) {
                let _ = output.SetUINT32(&MF_SA_D3D11_SHARED_WITHOUT_MUTEX, 1);
                let _ = output.SetUINT32(&MF_SA_D3D11_BINDFLAGS, (D3D11_BIND_DECODER.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32);
            }
        }
        let input = MFCreateMediaType().map_err(step("MFCreateMediaType"))?;
        input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(step("major"))?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).map_err(step("subtype"))?;
        input.SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(size.0) << 32) | u64::from(size.1)).map_err(step("size"))?;
        input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_MixedInterlaceOrProgressive.0 as u32).map_err(step("interlace"))?;
        transform.SetInputType(0, &input, 0).map_err(step("SetInputType"))?;
        let mut this = Self { transform, _manager: manager, queue, size, said: false };
        this.set_output().map_err(step("SetOutputType"))?;
        this.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(step("BEGIN_STREAMING"))?;
        this.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(step("START_OF_STREAM"))?;
        println!("  MF: D3D11 aware {aware}, provides its samples {}", this.provides());
        Ok(this)
    } }

    fn provides(&self) -> bool {
        unsafe { self.transform.GetOutputStreamInfo(0) }.is_ok_and(|info| info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0)
    }

    fn set_output(&mut self) -> Result<()> { unsafe {
        for i in 0.. {
            let kind = self.transform.GetOutputAvailableType(0, i)?;
            if kind.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                self.transform.SetOutputType(0, &kind, 0)?;
                let size = kind.GetUINT64(&MF_MT_FRAME_SIZE)?;
                let mut area = MFVideoArea::default();
                if kind.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, std::slice::from_raw_parts_mut((&raw mut area).cast(), size_of::<MFVideoArea>()), None).is_ok() {
                    self.size = (area.Area.cx as u32, area.Area.cy as u32);
                } else { self.size = ((size >> 32) as u32, size as u32); }
                return Ok(());
            }
        }
        unreachable!()
    } }

    pub fn send(&mut self, data: Option<(&[u8], i64)>) -> std::result::Result<bool, String> { unsafe {
        let Some((data, pts)) = data else {
            self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0).map_err(|e| format!("DRAIN: {e}"))?;
            return Ok(true);
        };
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
            Ok(sample)
        };
        let sample = make().map_err(|e| format!("the packet's sample: {e}"))?;
        match self.transform.ProcessInput(0, &sample, 0) {
            Ok(()) => Ok(true),
            Err(e) if e.code() == MF_E_NOTACCEPTING => Ok(false),
            Err(e) => Err(format!("ProcessInput: {e}")),
        }
    } }

    pub fn receive(&mut self) -> std::result::Result<Option<Picture>, String> { unsafe {
        loop {
            let mut output = [MFT_OUTPUT_DATA_BUFFER::default()];
            if !self.provides() {
                let info = self.transform.GetOutputStreamInfo(0).unwrap();
                let sample = MFCreateSample().unwrap();
                sample.AddBuffer(&MFCreateMemoryBuffer(info.cbSize).unwrap()).unwrap();
                output[0].pSample = std::mem::ManuallyDrop::new(Some(sample));
            }
            let mut status = 0;
            let result = self.transform.ProcessOutput(0, &mut output, &mut status);
            let sample = std::mem::ManuallyDrop::take(&mut output[0].pSample);
            drop(std::mem::ManuallyDrop::take(&mut output[0].pEvents));
            match result {
                Ok(()) => return self.picture(sample.unwrap()).map(Some).map_err(|e| format!("the picture: {e}")),
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.set_output().map_err(|e| format!("a new SetOutputType: {e}"))?,
                Err(e) => return Err(format!("ProcessOutput: {e}")),
            }
        }
    } }

    fn picture(&mut self, sample: IMFSample) -> Result<Picture> { unsafe {
        let pts = sample.GetSampleTime()?;
        let buffer = sample.GetBufferByIndex(0)?;
        let place = match buffer.cast::<IMFDXGIBuffer>() {
            Ok(buffer) if self.queue.is_some() => {
                let mut resource: Option<ID3D12Resource> = None;
                buffer.GetResource(&ID3D12Resource::IID, (&raw mut resource).cast())?;
                // `IMFD3D12SynchronizationObjectCommands`, which the `windows` crate doesn't have: its methods after
                // IUnknown's are EnqueueResourceReady, EnqueueResourceReadyWait, SignalEventOnResourceReady, EnqueueResourceRelease.
                let mut commands: Option<IUnknown> = None;
                buffer.GetUnknown(&MF_D3D12_SYNCHRONIZATION_OBJECT, &GUID::from_u128(0x09d0f835_92ff_4e53_8efa_40faa551f233), (&raw mut commands).cast())?;
                let commands = commands.ok_or(E_FAIL)?;
                let table = *(commands.as_raw() as *const *const usize);
                let wait: unsafe extern "system" fn(*mut core::ffi::c_void, *mut core::ffi::c_void) -> HRESULT = std::mem::transmute(*table.add(4));
                wait(commands.as_raw(), self.queue.as_ref().unwrap().as_raw()).ok()?;
                Place::D3d12 { resource: resource.ok_or(DXGI_ERROR_INVALID_CALL)?, slice: buffer.GetSubresourceIndex()?, fence: None }
            }
            Ok(buffer) => {
                let mut texture: Option<ID3D11Texture2D> = None;
                buffer.GetResource(&ID3D11Texture2D::IID, (&raw mut texture).cast())?;
                Place::D3d11 { texture: texture.ok_or(DXGI_ERROR_INVALID_CALL)?, slice: buffer.GetSubresourceIndex()? }
            }
            Err(_) => Place::Cpu,
        };
        if !self.said {
            self.said = true;
            match &place {
                Place::D3d11 { texture, .. } => { let mut d = D3D11_TEXTURE2D_DESC::default(); texture.GetDesc(&mut d); println!("  MF: D3D11 textures {}x{}x{} format {} bind {:#x} misc {:#x}", d.Width, d.Height, d.ArraySize, d.Format.0, d.BindFlags, d.MiscFlags) }
                Place::D3d12 { resource, .. } => { let d = resource.GetDesc(); println!("  MF: D3D12 textures {}x{}x{} format {} flags {:#x}", d.Width, d.Height, d.DepthOrArraySize, d.Format.0, d.Flags.0) }
                Place::Cpu => println!("  MF: pictures in the CPU's memory"),
            }
        }
        Ok(Picture { pts, width: self.size.0, height: self.size.1, place, hold: Box::new(sample) })
    } }

    pub fn flush(&mut self) { unsafe { self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0) }.unwrap() }
}
