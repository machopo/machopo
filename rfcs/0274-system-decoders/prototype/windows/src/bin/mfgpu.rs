//! A prototype: Media Foundation's H.264 with the GPU, in the sandbox of machopo's GPU process: `--api=12` through Viz's Direct3D 12
//! device, as Ladybird, or `--api=11` through a Direct3D 11 one beside it, as Firefox. `--api=12` HAS HUNG THE GPU'S VIDEO ENGINE for
//! the whole computer, until a restart: read `../../README.md` before running either.
//! What the ones that hung it first lacked is always done here: low latency, no packet given while as many pictures as `--decoding`
//! are still being decoded, and before a new size or a flush everything taken out and waited for (`settle`).
#[path = "../clip.rs"]
mod clip;
#[path = "../eleven.rs"]
mod eleven;
#[path = "../many.rs"]
mod many;
#[allow(dead_code)]
#[path = "../mf.rs"]
mod mf;
#[allow(dead_code)]
#[path = "../stats.rs"]
mod stats;

use clip::{Clip, Packet};
use eleven::{Copied, Eleven};
use media_base::h264::Sps;
use mf::Shape;
use std::collections::VecDeque;
use std::fs::File;
use std::io::Write as _;
use std::mem::ManuallyDrop;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle};
use std::time::{Duration, Instant};
use sunaba::windows::{Command, InitialToken, Policy, probe};
use windows::Win32::Foundation::{E_FAIL, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IDXGIAdapter1, IDXGIFactory6};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Interface, Result, w};

struct Options(Vec<String>);
impl Options {
    fn has(&self, name: &str) -> bool { self.0.iter().any(|a| a == name) }
    fn get(&self, name: &str) -> Option<&str> { self.0.iter().find_map(|a| a.strip_prefix(name)?.strip_prefix('=')) }
    fn number(&self, name: &str, or: usize) -> usize { self.get(name).map_or(or, |v| v.parse().unwrap()) }
}

type Told<T> = std::result::Result<T, String>;
fn step(what: &'static str) -> impl Fn(windows::core::Error) -> String { move |e| format!("{what}: {:#x} {}", e.code().0, e.message()) }
fn ms(since: Instant) -> f64 { since.elapsed().as_secs_f64() * 1000.0 }

/// What is being done, for when it never ends.
static DOING: std::sync::Mutex<&str> = std::sync::Mutex::new("starting");
static CHANGES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
fn doing(what: &'static str) { *DOING.lock().unwrap() = what; }

/// How long anything is waited for: after 2 seconds the system gives an engine up.
const PATIENCE: u32 = 4000;

/// `<clip.pk> --api=11|12 [options]`, in the sandbox unless `--no-sandbox`.
fn main() {
    let mut arguments: Vec<String> = std::env::args().skip(1).collect();
    // Neither is what you get by leaving it out: one of them has hung this computer's GPU.
    assert!(arguments.iter().any(|a| a == "--api=11" || a == "--api=12"), "--api=11 or --api=12?");
    let handed = |value: &str| match value { "none" => None, value => Some(unsafe { File::from_raw_handle(std::ptr::with_exposed_provenance_mut(value.parse().unwrap())) }) };
    if arguments[0] == "inside" {
        let (clip, out) = (handed(&arguments[1]).unwrap(), handed(&arguments[2]));
        arguments.drain(..3);
        let (clip, token) = (Clip::read(clip), InitialToken::take().unwrap().unwrap());
        std::thread::spawn(move || {
            let here = token.give_to_this_thread().unwrap();
            run(&Options(arguments), &clip, out, move || here.lower().unwrap());
        }).join().unwrap();
        return;
    }
    let out = arguments.iter().find_map(|a| a.strip_prefix("--out=")).map(|path| File::create(path).unwrap());
    let file = File::open(&arguments[0]).unwrap();
    if arguments.iter().any(|a| a == "--no-sandbox") { return run(&Options(arguments), &Clip::read(file), out, || ()); }
    let mut policy = Policy::new(format!("machopo.mfgpu.{}", std::process::id()));
    policy.allow_win32k().hand_over_initial_token();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.env_clear();
    for name in ["SystemRoot", "SystemDrive", "RUST_BACKTRACE"] { if let Some(value) = std::env::var_os(name) { command.env(name, value); } }
    command.arg("inside");
    for file in [Some(&file), out.as_ref()] {
        let Some(file) = file else { command.arg("none"); continue };
        probe::set_inheritable(file.as_handle(), true).unwrap();
        command.arg(probe::value(file.as_raw_handle()).to_string()).inherit(file.as_handle());
    }
    for argument in &arguments { command.arg(argument); }
    let status = command.spawn(Some(&policy)).unwrap().wait().unwrap();
    if !status.success() { println!("  ENDED: {status}"); std::process::exit(1); }
}

/// Viz's device in what matters here, and what reads a picture back to compare it; and with `--api=11` the decoder's own.
struct Gpu { eleven: Option<Eleven>, device: ID3D12Device, queue: ID3D12CommandQueue, allocator: ID3D12CommandAllocator, list: ID3D12GraphicsCommandList, fence: ID3D12Fence, value: u64, event: HANDLE, back: Option<(ID3D12Resource, u64)> }

impl Gpu {
    fn new(has_11: bool) -> Result<Self> { unsafe {
        let factory: IDXGIFactory6 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
        let adapter: IDXGIAdapter1 = factory.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)?;
        let name = adapter.GetDesc1()?.Description;
        println!("  on {}", String::from_utf16_lossy(&name[..name.iter().position(|c| *c == 0).unwrap_or(name.len())]));
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device)?;
        let t = Instant::now();
        let on_11 = if has_11 { Some(eleven::device(&adapter)?) } else { None };
        if has_11 { print!("  Direct3D 11's {:.0} ms", ms(t)); }
        Self::on(device.ok_or(E_FAIL)?, on_11)
    } }

    /// Another queue of `device`, for a thread of its own.
    fn on(device: ID3D12Device, on_11: Option<ID3D11Device>) -> Result<Self> { unsafe {
        let eleven = on_11.map(|on_11| Eleven::on(on_11, device.clone())).transpose()?;
        let queue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COPY, ..Default::default() })?;
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)?;
        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None)?;
        list.Close()?;
        Ok(Self { eleven, fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?, event: CreateEventW(None, false, false, None)?, device, queue, allocator, list, value: 0, back: None })
    } }

    fn is_well(&self) -> Told<()> { unsafe {
        if let Some(eleven) = &self.eleven { eleven.device.GetDeviceRemovedReason().map_err(step("DIRECT3D 11'S DEVICE IS GONE"))?; }
        self.device.GetDeviceRemovedReason().map_err(step("THE DEVICE IS GONE"))
    } }

    /// Both planes, each row after the other.
    fn read(&mut self, texture: &ID3D12Resource, slice: u32) -> Result<(Vec<u8>, u32, u32)> { unsafe {
        let desc = texture.GetDesc();
        let slices = u32::from(desc.DepthOrArraySize) * u32::from(desc.MipLevels);
        let mut places = [D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); 2];
        let mut size = 0;
        for (plane, place) in places.iter_mut().enumerate() {
            let mut total = 0;
            self.device.GetCopyableFootprints(&desc, slice + plane as u32 * slices, 1, size, Some(place), None, None, Some(&mut total));
            size = (size + total).next_multiple_of(512);
        }
        if self.back.as_ref().is_none_or(|(_, had)| *had < size) {
            let mut back: Option<ID3D12Resource> = None;
            let buffer = D3D12_RESOURCE_DESC { Dimension: D3D12_RESOURCE_DIMENSION_BUFFER, Width: size, Height: 1, DepthOrArraySize: 1, MipLevels: 1, SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ..Default::default() };
            self.device.CreateCommittedResource(&D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() }, D3D12_HEAP_FLAG_NONE, &buffer, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut back)?;
            self.back = Some((back.ok_or(E_FAIL)?, size));
        }
        let back = self.back.as_ref().unwrap().0.clone();
        self.allocator.Reset()?;
        self.list.Reset(&self.allocator, None)?;
        for (plane, place) in places.iter().enumerate() {
            let mut from = D3D12_TEXTURE_COPY_LOCATION { pResource: ManuallyDrop::new(Some(texture.clone())), Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: slice + plane as u32 * slices } };
            let mut to = D3D12_TEXTURE_COPY_LOCATION { pResource: ManuallyDrop::new(Some(back.clone())), Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: *place } };
            self.list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            ManuallyDrop::drop(&mut from.pResource);
            ManuallyDrop::drop(&mut to.pResource);
        }
        self.list.Close()?;
        self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
        self.value += 1;
        self.queue.Signal(&self.fence, self.value)?;
        self.fence.SetEventOnCompletion(self.value, self.event)?;
        if WaitForSingleObject(self.event, PATIENCE) != WAIT_OBJECT_0 { println!("  STALLED: reading a picture back"); return Err(E_FAIL.into()); }
        let mut at = std::ptr::null_mut();
        back.Map(0, None, Some(&mut at))?;
        let (width, height) = (desc.Width as usize, desc.Height as usize);
        let mut data = Vec::with_capacity(width * height * 3 / 2);
        for (plane, place) in places.iter().enumerate() {
            for row in 0..height >> plane { data.extend_from_slice(std::slice::from_raw_parts(at.cast::<u8>().add(place.Offset as usize + row * place.Footprint.RowPitch as usize), width)); }
        }
        back.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
        Ok((data, width as u32, height as u32))
    } }
}

/// What came out: the decoder's texture, and with Direct3D 11 our copy of it.
struct Picture { sample: Option<IMFSample>, copied: Option<Copied>, pts: i64, is_corrupt: bool }

impl Picture {
    fn new(sample: IMFSample, gpu: &Gpu) -> Result<Self> { unsafe {
        let copied = match &gpu.eleven {
            Some(eleven) => {
                doing("copying a picture");
                let buffer: IMFDXGIBuffer = sample.GetBufferByIndex(0)?.cast()?;
                let mut texture = std::ptr::null_mut();
                buffer.GetResource(&ID3D11Texture2D::IID, &mut texture)?;
                Some(eleven.copy(&ID3D11Texture2D::from_raw(texture), buffer.GetSubresourceIndex()?)?)
            }
            None => None,
        };
        let is_corrupt = sample.GetUINT32(&MFSampleExtension_FrameCorruption).unwrap_or(0) != 0;
        Ok(Self { pts: sample.GetSampleTime().unwrap_or(-1), sample: Some(sample), copied, is_corrupt })
    } }
}

struct Taken { picture: Picture, shape: Shape, given: Instant, after: usize }

struct Decoder { transform: IMFTransform, _manager: IMFDXGIDeviceManager, shape: Shape, ready: HANDLE, discontinuous: bool, is_12: bool }

impl Decoder {
    fn new(gpu: &Gpu, size: (u32, u32), extra: u32) -> Told<Self> { unsafe {
        doing("making the transform");
        let transform = mf::make(0, false).map_err(step("the decoder"))?;
        doing("MFCreateDXGIDeviceManager");
        let (mut token, mut manager) = (0, None);
        MFCreateDXGIDeviceManager(&mut token, &mut manager).map_err(step("MFCreateDXGIDeviceManager"))?;
        let manager: IMFDXGIDeviceManager = manager.ok_or("no manager")?;
        doing("ResetDevice");
        let device: windows::core::IUnknown = match &gpu.eleven { Some(eleven) => eleven.device.cast(), None => gpu.device.cast() }.map_err(step("the device"))?;
        manager.ResetDevice(&device, token).map_err(step("ResetDevice"))?;
        let set = || -> Result<()> {
            let attributes = transform.GetAttributes()?;
            if extra > 0 {
                attributes.SetUINT32(&MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT, extra)?;
                attributes.SetUINT32(&MF_SA_MINIMUM_OUTPUT_SAMPLE_COUNT_PROGRESSIVE, extra)?;
            }
            attributes.SetUINT32(&MF_LOW_LATENCY, 1)?;
            doing("SET_D3D_MANAGER");
            transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(size.0) << 32) | u64::from(size.1))?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_MixedInterlaceOrProgressive.0 as u32)?;
            doing("SetInputType");
            transform.SetInputType(0, &input, 0)
        };
        set().map_err(step("setting it up"))?;
        let ready = CreateEventW(None, false, false, None).map_err(step("an event"))?;
        let mut this = Self { transform, _manager: manager, shape: Shape::default(), ready, discontinuous: false, is_12: gpu.eleven.is_none() };
        doing("SetOutputType");
        this.set_output().map_err(step("SetOutputType"))?;
        doing("BEGIN_STREAMING");
        this.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(step("BEGIN_STREAMING"))?;
        this.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(step("START_OF_STREAM"))?;
        Ok(this)
    } }

    fn set_output(&mut self) -> Result<()> { unsafe {
        for i in 0.. {
            let kind = self.transform.GetOutputAvailableType(0, i)?;
            if kind.GetGUID(&MF_MT_SUBTYPE)? != MFVideoFormat_NV12 { continue; }
            if self.is_12 { kind.SetUINT32(&MF_MT_D3D_RESOURCE_VERSION, MF_D3D12_RESOURCE.0 as u32)?; }
            self.transform.SetOutputType(0, &kind, 0)?;
            let size = kind.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let mut area = MFVideoArea::default();
            let has_area = kind.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, std::slice::from_raw_parts_mut((&raw mut area).cast(), size_of::<MFVideoArea>()), None).is_ok();
            self.shape = Shape { width: (size >> 32) as u32, height: size as u32, ..Default::default() };
            if has_area { self.shape = Shape { width: area.Area.cx as u32, height: area.Area.cy as u32, x: area.OffsetX.value as u32, y: area.OffsetY.value as u32, ..self.shape }; }
            return Ok(());
        }
        unreachable!()
    } }

    fn send(&mut self, data: &[u8], pts: i64) -> Told<bool> { unsafe {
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
            if self.discontinuous { sample.SetUINT32(&MFSampleExtension_Discontinuity, 1)?; }
            Ok(sample)
        };
        doing("ProcessInput");
        match self.transform.ProcessInput(0, &make().map_err(step("the packet's sample"))?, 0) {
            Ok(()) => { self.discontinuous = false; Ok(true) }
            Err(e) if e.code() == MF_E_NOTACCEPTING => Ok(false),
            Err(e) => Err(step("ProcessInput")(e)),
        }
    } }

    fn receive(&mut self, gpu: &Gpu) -> Told<Option<(Picture, Shape)>> { unsafe {
        for _ in 0..16 {
            let info = self.transform.GetOutputStreamInfo(0).map_err(step("GetOutputStreamInfo"))?;
            if info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 == 0 { return Err("it doesn't decode into textures".into()); }
            let mut output = [MFT_OUTPUT_DATA_BUFFER::default()];
            let mut status = 0;
            doing("ProcessOutput");
            let result = self.transform.ProcessOutput(0, &mut output, &mut status);
            let sample = ManuallyDrop::take(&mut output[0].pSample);
            drop(ManuallyDrop::take(&mut output[0].pEvents));
            match result {
                Ok(()) => return Ok(Some((Picture::new(sample.ok_or("no sample")?, gpu).map_err(step("the picture"))?, self.shape))),
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.set_output().map_err(step("a new SetOutputType"))?,
                Err(e) => return Err(step("ProcessOutput")(e)),
            }
        }
        Err("it keeps changing its type".into())
    } }

    /// Waits until the picture is decoded, and copied if it is: its texture, and which of an array.
    fn wait(&self, gpu: &Gpu, picture: &mut Picture) -> Told<(ID3D12Resource, u32)> { unsafe {
        if let (Some(eleven), Some(copied)) = (&gpu.eleven, &picture.copied) {
            doing("waiting for a picture");
            if !eleven.wait(copied).map_err(step("SetEventOnCompletion"))? { return Err("STALLED: a picture is never decoded".into()); }
            // The decoder's texture is its own again.
            picture.sample = None;
            return Ok((copied.on_12(), 0));
        }
        let sample = picture.sample.as_ref().unwrap();
        let get = || -> Result<(IMFD3D12SynchronizationObjectCommands, ID3D12Resource, u32)> {
            let buffer: IMFDXGIBuffer = sample.GetBufferByIndex(0)?.cast()?;
            let (mut commands, mut resource) = (std::ptr::null_mut(), std::ptr::null_mut());
            buffer.GetUnknown(&MF_D3D12_SYNCHRONIZATION_OBJECT, &IMFD3D12SynchronizationObjectCommands::IID, &mut commands)?;
            let commands = IMFD3D12SynchronizationObjectCommands::from_raw(commands);
            buffer.GetResource(&ID3D12Resource::IID, &mut resource)?;
            Ok((commands, ID3D12Resource::from_raw(resource), buffer.GetSubresourceIndex()?))
        };
        let (commands, resource, slice) = get().map_err(step("the picture's texture"))?;
        doing("waiting for a picture");
        commands.SignalEventOnResourceReady(self.ready).map_err(step("SignalEventOnResourceReady"))?;
        if WaitForSingleObject(self.ready, PATIENCE) != WAIT_OBJECT_0 { return Err("STALLED: a picture is never decoded".into()); }
        Ok((resource, slice))
    } }
}

/// The packet's SPS, which changes with the size.
fn sps(data: &[u8]) -> Option<&[u8]> {
    let starts: Vec<usize> = data.windows(3).enumerate().filter(|(_, w)| *w == [0, 0, 1]).map(|(i, _)| i + 3).collect();
    let i = starts.iter().position(|at| data.get(*at).is_some_and(|byte| byte & 0x1f == 7))?;
    Some(&data[starts[i]..starts.get(i + 1).map_or(data.len(), |next| next - 3)])
}

/// As Ladybird before a new size and before a flush: waits for what is being decoded, takes out all that is left inside,
/// waits for that too, and only then flushes. The driver may throw the old textures away after it.
fn settle(decoder: &mut Decoder, gpu: &mut Gpu, pending: &mut VecDeque<Taken>, after: usize, finish: &mut dyn FnMut(&Decoder, &mut Gpu, Taken) -> Told<()>) -> Told<()> {
    let given = Instant::now();
    while let Some(one) = pending.pop_front() { finish(decoder, gpu, one)?; }
    unsafe { decoder.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0) }.map_err(step("END_OF_STREAM"))?;
    unsafe { decoder.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) }.map_err(step("DRAIN"))?;
    while let Some((picture, shape)) = decoder.receive(gpu)? { finish(decoder, gpu, Taken { picture, shape, given, after })?; }
    unsafe { decoder.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0) }.map_err(step("FLUSH"))?;
    decoder.discontinuous = true;
    gpu.is_well()
}

fn run(options: &Options, clip: &Clip, out: Option<File>, lower: impl FnOnce()) {
    let modules = stats::modules();
    let patience = Duration::from_secs(options.number("--patience", 12) as u64);
    std::thread::spawn(move || {
        std::thread::sleep(patience);
        println!("  STUCK at: {}, after {} changes of size", DOING.lock().unwrap(), CHANGES.load(std::sync::atomic::Ordering::Relaxed));
        std::process::exit(4);
    });
    let t = Instant::now();
    let mut gpu = Gpu::new(options.get("--api") == Some("11")).unwrap();
    print!("  all devices {:.0} ms", ms(t));
    let t = Instant::now();
    for dll in [w!("mfplat.dll"), mf::dll(0), w!("oleaut32.dll")] { mf::load(dll).unwrap(); }
    // Without it a decoder in the sandbox comes to wait for ever.
    if !options.has("--no-start") { mf::start(false).unwrap(); }
    print!(", the DLLs {:.1} ms", ms(t));
    if options.has("--share") {
        lower();
        let shared = share(&mut gpu);
        println!("\n  {}", shared.as_ref().map_or_else(|e| format!("FAILED: {e}"), String::clone));
        std::process::exit(i32::from(shared.is_err()));
    }
    // Copied, a picture is the decoder's again at once.
    let extra = options.number("--extra", if gpu.eleven.is_some() { 0 } else { 6 }) as u32;
    let mut made = None;
    if options.get("--warm") != Some("load") {
        // Made before the sandbox is entered; `decoder` lets it go, `kept` decodes by it.
        let t = Instant::now();
        let decoder = Decoder::new(&gpu, (clip.a, clip.b), extra);
        print!(", a decoder {:.1} ms{}", ms(t), decoder.as_ref().err().map_or(String::new(), |e| format!(" ({e})")));
        if options.get("--warm") == Some("kept") { made = decoder.ok(); }
    }
    let list = |modules: &std::collections::BTreeSet<String>| stats::modules().difference(modules).cloned().collect::<Vec<_>>().join(" ");
    let before = list(&modules);
    println!("; loaded {before}");
    doing("lowering");
    lower();
    let decoded = if options.has("--many") { drop(made); many::run(options, clip, &gpu, out) } else { decode(options, clip, &mut gpu, made, extra, out) };
    let failed = match decoded { Ok(()) => false, Err(e) => { println!("  FAILED after {} changes of size: {e}", CHANGES.load(std::sync::atomic::Ordering::Relaxed)); true } };
    let after = list(&modules);
    if after != before { println!("  loaded in all: {after}"); }
    if let Err(e) = gpu.is_well() { println!("  {e}"); }
    std::process::exit(i32::from(failed));
}

fn decode(options: &Options, clip: &Clip, gpu: &mut Gpu, made: Option<Decoder>, extra: u32, mut out: Option<File>) -> Told<()> {
    let (cpu, private, start) = (stats::cpu(), stats::private(), Instant::now());
    let mut decoder = match made { Some(decoder) => decoder, None => Decoder::new(gpu, (clip.a, clip.b), extra)? };
    let making = ms(start);
    // Ladybird: fewer than 2 are being decoded as another is given.
    let decoding = options.number("--decoding", 1).clamp(1, 2);
    let (hold, leave) = (options.number("--hold", 0), options.has("--leave"));
    let every = options.get("--pace").map(|fps| Duration::from_secs_f64(1.0 / fps.parse::<f64>().unwrap()));
    let limit = options.number("--packets", clip.packets.len()).min(clip.packets.len());
    let mut packets: Vec<&Packet> = clip.packets[..limit].iter().collect();
    let flush = options.number("--flush", usize::MAX);
    if flush < limit { let mut again = packets[..flush].to_vec(); again.extend(&packets); packets = again; }

    let (mut pending, mut held) = (VecDeque::<Taken>::new(), VecDeque::<Picture>::new());
    let (mut n, mut taken, mut first, mut slowest, mut waits, mut most_held, mut order, mut last, mut shapes) = (0usize, 0usize, None, 0f64, Vec::new(), 0usize, true, i64::MIN, Vec::new());
    let mut times = Vec::new();
    let mut finish = |decoder: &Decoder, gpu: &mut Gpu, mut one: Taken| -> Told<()> {
        let (texture, slice) = decoder.wait(gpu, &mut one.picture)?;
        waits.push(ms(one.given));
        first.get_or_insert_with(|| ms(start));
        n += 1;
        gpu.is_well()?;
        let pts = one.picture.pts;
        if options.has("--times") { times.push(format!("{}@{}", pts / 10000, one.after)); }
        order &= pts > last;
        last = pts;
        let desc = unsafe { texture.GetDesc() };
        let shape = (one.shape, desc.Width, desc.Height, desc.DepthOrArraySize, desc.Flags.0);
        if shapes.last() != Some(&shape) { shapes.push(shape); }
        if !leave {
            let (data, stride, coded_height) = gpu.read(&texture, slice).map_err(step("reading it back"))?;
            let picture = mf::Output { pts, duration: 0, discontinuous: false, data, shape: Shape { stride, coded_height, ..one.shape } };
            if let Some(out) = &mut out { out.write_all(&picture.planes()).unwrap(); }
        }
        held.push_back(one.picture);
        while held.len() > hold { held.pop_front(); }
        Ok(())
    };
    let (mut size, mut changes, mut settling, mut since) = (None, 0usize, 0f64, 0usize);
    let began = Instant::now();
    for (i, packet) in packets.iter().enumerate() {
        let new = sps(&packet.data);
        let another = new.is_some() && size.is_some() && new != size;
        if i == flush || another {
            let t = Instant::now();
            settle(&mut decoder, gpu, &mut pending, i, &mut finish).map_err(|e| format!("before packet {i}, change {changes}: {e}"))?;
            settling = settling.max(ms(t));
            changes += usize::from(another);
            (since, taken) = (i, 0);
            CHANGES.store(changes, std::sync::atomic::Ordering::Relaxed);
            // As Firefox, which has another decoder for another size.
            if another && gpu.eleven.is_some() && !options.has("--keep") {
                let size = new.and_then(Sps::read).map_or((clip.a, clip.b), |sps| (sps.coded_size.width, sps.coded_size.height));
                decoder = Decoder::new(gpu, size, extra)?;
            }
        }
        size = new.or(size);
        if let Some(every) = every { std::thread::sleep((every * i as u32).saturating_sub(began.elapsed())); }
        while pending.len() >= decoding { let one = pending.pop_front().unwrap(); finish(&decoder, gpu, one)?; }
        let given = Instant::now();
        loop {
            let accepted = decoder.send(&packet.data, packet.pts)?;
            let mut gave = false;
            while let Some((picture, shape)) = decoder.receive(gpu)? {
                (gave, taken) = (true, taken + 1);
                pending.push_back(Taken { picture, shape, given, after: i });
                while pending.len() > decoding { let one = pending.pop_front().unwrap(); finish(&decoder, gpu, one)?; }
            }
            most_held = most_held.max((i + 1 - since).saturating_sub(taken));
            if accepted { break; }
            if !gave { return Err(format!("packet {i}: neither takes nor gives")); }
        }
        slowest = slowest.max(ms(given));
    }
    settle(&mut decoder, gpu, &mut pending, packets.len(), &mut finish)?;
    let wall = ms(began);
    let _ = finish;
    waits.sort_by(f64::total_cmp);
    println!("  made in {making:.1} ms; {} in, {n} out, the first after {:.0} ms, at most {most_held} inside, in order {order}; a call at most {slowest:.0} ms", packets.len(), first.unwrap_or(0.0));
    if n > 0 { println!("  decoded {:.1} ms after its packet, half of them; at most {:.1} ms; {wall:.0} ms in all, {:.0} a second", waits[n / 2], waits[n - 1], n as f64 * 1000.0 / wall); }
    if changes > 0 { println!("  {changes} changes of size; settling before one took at most {settling:.1} ms"); }
    println!("  {:.0} ms of CPU, private {private:.0} -> {:.0} MiB", stats::cpu() - cpu, stats::private());
    for (shape, width, height, slices, flags) in &shapes { println!("  {}x{} at {},{} in textures of {width}x{height}x{slices}, flags {flags:#x}", shape.width, shape.height, shape.x, shape.y); }
    if let Some(eleven) = &gpu.eleven { println!("  copied into {} textures", eleven.made.get()); }
    doing("letting the decoder go");
    if !times.is_empty() { println!("  the time in ms, and after which packet: {}", times.join(" ")); }
    unsafe { decoder.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0) }.map_err(step("END_STREAMING"))?;
    drop(decoder);
    Ok(())
}

/// The way from Direct3D 11 to 12 by itself, without a decoder: nothing here is for the GPU's video engine.
fn share(gpu: &mut Gpu) -> Told<String> {
    let mut random = clip::Random(0x9E37_79B9_7F4A_7C15);
    let (mut waits, sizes) = (Vec::new(), [(320, 180), (1920, 1088), (854, 480), (3840, 2160)]);
    for i in 0..80 {
        // Four of each, so that textures are used again and thrown away.
        let size: (u32, u32) = sizes[i / 4 % sizes.len()];
        let nv12: Vec<u8> = (0..(size.0 * size.1 * 3 / 2).div_ceil(8)).flat_map(|_| random.next().to_le_bytes()).take((size.0 * size.1 * 3 / 2) as usize).collect();
        let eleven = gpu.eleven.as_ref().ok_or("only with --api=11")?;
        let from = eleven.uploaded(size, &nv12).map_err(step("a texture to copy from"))?;
        let t = Instant::now();
        let copied = eleven.copy(&from, 0).map_err(step("copying"))?;
        if !eleven.wait(&copied).map_err(step("SetEventOnCompletion"))? { return Err("STALLED: a copy is never done".into()); }
        waits.push(ms(t));
        let (got, width, height) = gpu.read(&copied.on_12(), 0).map_err(step("reading it back"))?;
        if (width, height) != size || got != nv12 { return Err(format!("copy {i}, {size:?}: OTHER PIXELS")); }
        gpu.is_well()?;
    }
    waits.sort_by(f64::total_cmp);
    Ok(format!("80 copies are the same on Direct3D 12, in {} textures; one took {:.2} ms, at most {:.2}", gpu.eleven.as_ref().unwrap().made.get(), waits[40], waits[79]))
}
