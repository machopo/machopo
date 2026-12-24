//! PROTOTYPE (not merged), see ../README.md: does the GPU's video decoder work in the sandbox machopo's GPU process is in, by which API, and can
//! Viz's wgpu device draw its pictures without copying them?
mod caps;
mod clip;
mod ff;
mod gpu;
mod mf;
mod share;
mod stats;

use clip::{Clip, Codec, Hash};
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle};
use std::time::{Duration, Instant};
use sunaba::windows::{Command, InitialToken, Policy, probe};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Direct3D12::{ID3D12Fence, ID3D12Resource};
use windows::core::{IUnknown, Interface, w};

pub enum Place {
    Cpu,
    D3d11 { texture: ID3D11Texture2D, slice: u32 },
    D3d12 { resource: ID3D12Resource, slice: u32, fence: Option<(ID3D12Fence, u64)> },
}

pub struct Picture { pub pts: i64, pub width: u32, pub height: u32, pub place: Place, pub hold: Box<dyn std::any::Any> }

struct Options(Vec<String>);
impl Options {
    fn has(&self, name: &str) -> bool { self.0.iter().any(|a| a == name) }
    fn get(&self, name: &str) -> Option<&str> { self.0.iter().find_map(|a| a.strip_prefix(name)?.strip_prefix('=')) }
    fn number(&self, name: &str, or: usize) -> usize { self.get(name).map_or(or, |v| v.parse().unwrap()) }
}

fn main() {
    let mut arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments[0] == "inside" {
        let token = InitialToken::take().unwrap().unwrap();
        let file = unsafe { File::from_raw_handle(std::ptr::with_exposed_provenance_mut(arguments[1].parse().unwrap())) };
        arguments.drain(..2);
        let clip = Clip::read(file);
        std::thread::spawn(move || {
            let here = token.give_to_this_thread().unwrap();
            run(Options(arguments), clip, move || here.lower().unwrap());
        }).join().unwrap();
        return;
    }
    println!("{}", arguments.iter().map(|a| a.rsplit(['/', '\\']).next().unwrap()).collect::<Vec<_>>().join(" "));
    let file = File::open(&arguments[1]).unwrap();
    if !arguments.iter().any(|a| a == "--sandbox") {
        run(Options(arguments), Clip::read(file), || ());
        return;
    }
    let mut policy = Policy::new(format!("machopo.hwprobe.{}", std::process::id()));
    policy.allow_win32k().hand_over_initial_token();
    probe::set_inheritable(file.as_handle(), true).unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.arg("inside").arg(probe::value(file.as_raw_handle()).to_string());
    for argument in &arguments { command.arg(argument); }
    command.inherit(file.as_handle());
    let status = command.spawn(Some(&policy)).unwrap().wait().unwrap();
    if !status.success() { println!("  {status}"); }
}

enum Decoder { Ff(ff::Decoder), Mf(mf::Decoder) }
impl Decoder {
    fn send(&mut self, data: Option<(&[u8], i64)>) -> Result<bool, String> { match self { Self::Ff(d) => d.send(data), Self::Mf(d) => d.send(data) } }
    fn receive(&mut self) -> Result<Option<Picture>, String> { match self { Self::Ff(d) => d.receive(), Self::Mf(d) => d.receive() } }
}

/// What a decoder needs besides its clip, and what of it is there already.
struct Maker<'a> { options: &'a Options, gpu: &'a gpu::Gpu, eleven: Option<windows::Win32::Graphics::Direct3D11::ID3D11Device> }

impl Maker<'_> {
    fn eleven(&mut self) -> Result<windows::Win32::Graphics::Direct3D11::ID3D11Device, String> {
        if self.eleven.is_none() {
            let t = Instant::now();
            self.eleven = Some(share::device(&self.gpu.raw_adapter()).map_err(|e| format!("a D3D11 device: {e}"))?);
            println!("  a D3D11 device in {:.1} ms", ms(t));
        }
        Ok(self.eleven.clone().unwrap())
    }

    fn make(&mut self, clip: &Clip) -> Result<Decoder, String> {
        let extra = self.options.number("--extra", 6);
        let api = self.options.0[0].as_str();
        Ok(match api {
            "cpu" => Decoder::Ff(ff::Decoder::new(clip.codec, ff::How::Cpu { threads: self.options.number("--threads", 0) as i32 }, 0)?),
            "ff12" => Decoder::Ff(ff::Decoder::new(clip.codec, ff::How::D3d12 { device: self.gpu.raw_device(), simultaneous: self.options.has("--simultaneous") }, extra as i32)?),
            "ff11" => Decoder::Ff(ff::Decoder::new(clip.codec, ff::How::D3d11 { device: self.eleven()?, shared: self.options.get("--take") == Some("as-is") }, extra as i32)?),
            _ => {
                assert_eq!(clip.codec, Codec::H264);
                mf::start().map_err(|e| format!("MFStartup: {e}"))?;
                let device: Option<IUnknown> = match api {
                    "mf11" => Some(self.eleven()?.cast().unwrap()),
                    "mf12" => Some(self.gpu.raw_device().cast().unwrap()),
                    _ => None,
                };
                let transform = if self.options.has("--com") { mf::by_com() } else { mf::by_dll() }.map_err(|e| format!("the MFT: {e}"))?;
                Decoder::Mf(mf::Decoder::new(transform, device.as_ref(), (api == "mf12").then(|| self.gpu.raw_queue()), (clip.width, clip.height), extra as u32)?)
            }
        })
    }
}

fn ms(since: Instant) -> f64 { since.elapsed().as_secs_f64() * 1000.0 }

fn run(options: Options, clip: Clip, lower: impl FnOnce()) {
    ff::quiet(!options.has("--log"));
    let t = Instant::now();
    let gpu = gpu::Gpu::new(options.has("--validate"), options.has("--warp"));
    println!("  Viz's device in {:.0} ms ({})", ms(t), gpu.adapter.get_info().name);
    if options.0[0] == "caps" { caps::say(&gpu); lower(); std::process::exit(0); }
    let mut maker = Maker { options: &options, gpu: &gpu, eleven: None };
    let (had, t) = (stats::modules(), Instant::now());
    match options.get("--warm") {
        Some("load") => {
            for dll in [w!("mfplat.dll"), w!("msmpeg2vdec.dll"), w!("d3d11.dll")] { mf::load(dll).unwrap(); }
            println!("  warmed: DLLs loaded in {:.1} ms", ms(t));
        }
        Some("decoder") => {
            let first = Clip { codec: clip.codec, width: clip.width, height: clip.height, packets: Vec::new() };
            let mut decoder = maker.make(&first).unwrap();
            for packet in &clip.packets[..8] { assert!(decoder.send(Some((&packet.data, packet.pts))).unwrap()); while decoder.receive().unwrap().is_some() {} }
            drop(decoder);
            if options.has("--drop-device") { maker.eleven = None; }
            println!("  warmed: a decoder made, used and let go in {:.1} ms", ms(t));
        }
        _ => {}
    }
    let now = stats::modules();
    println!("  loaded for it: {}", list(&had, &now));
    lower();
    let together = options.number("--decoders", 0);
    if together > 0 { many(together, &options, &clip, &gpu, &mut maker); std::process::exit(0); }
    for _ in 0..options.number("--again", 1) {
        if let Err(error) = decode(&options, &clip, &gpu, &mut maker) { println!("  FAILED: {error}"); }
    }
    let after = stats::modules();
    println!("  loaded since: {}", list(&now, &after));
    if options.has("--validate") { let said = gpu.complaints(); println!("  the debug layer: {} kinds of complaints", said.len()); for (what, n) in said { println!("    {n}x {what}"); } }
    // What the drivers do at an exit isn't of interest.
    std::process::exit(0);
}

fn list(before: &std::collections::BTreeSet<String>, after: &std::collections::BTreeSet<String>) -> String {
    let new: Vec<_> = after.difference(before).cloned().collect();
    if new.is_empty() { "nothing".into() } else { new.join(" ") }
}

fn decode(options: &Options, clip: &Clip, gpu: &gpu::Gpu, maker: &mut Maker) -> Result<(), String> {
    let (cpu, private, memory, start) = (stats::cpu(), stats::private(), gpu.memory(), Instant::now());
    let mut decoder = maker.make(clip)?;
    let made = ms(start);
    let mut eleven = match maker.eleven.clone() {
        Some(device) => Some(share::Eleven::new(device, gpu.raw_device()).map_err(|e| format!("sharing with D3D11: {e}"))?),
        None => None,
    };
    let (check, draw, copy) = (options.has("--check"), options.has("--draw"), options.get("--take") == Some("copy"));
    let (hold, pace) = (options.number("--hold", 4), options.has("--pace"));
    let target = draw.then(|| gpu.target(clip.width, clip.height));
    let mut imported: HashMap<usize, wgpu::Texture> = HashMap::new();
    let mut held = VecDeque::new();
    let (mut count, mut all, mut first, mut places, mut ordered, mut last) = (0, Hash::new(), None, "", true, i64::MIN);
    let each = options.has("--each");
    let finish = options.has("--finish");
    let (mut not_done, mut waited) = (0, Duration::ZERO);
    let mut take = |picture: Picture| -> Result<(), String> {
        count += 1;
        if finish && let Place::D3d12 { fence: Some((fence, value)), .. } = &picture.place && unsafe { fence.GetCompletedValue() } < *value {
            let t = Instant::now();
            unsafe { fence.SetEventOnCompletion(*value, Default::default()) }.unwrap();
            not_done += 1;
            waited += t.elapsed();
        }
        first.get_or_insert_with(|| ms(start));
        ordered &= picture.pts > last;
        last = picture.pts;
        if pace {
            let due = Duration::from_nanos(picture.pts as u64 * 100);
            std::thread::sleep(due.saturating_sub(start.elapsed()));
        }
        let (resource, slice, fence) = match &picture.place {
            Place::Cpu => {
                places = "the CPU's memory";
                if check { let hash = if let Some(sample) = picture.hold.downcast_ref::<windows::Win32::Media::MediaFoundation::IMFSample>() { hash_sample(sample, &picture) } else { ff::Decoder::hash_cpu(&picture) }; if each { println!("    {count} {} {hash:016x}", picture.pts); } all.add(&hash.to_le_bytes()); }
                return Ok(());
            }
            Place::D3d12 { resource, slice, fence } => { places = "D3D12 textures"; (resource.clone(), *slice, fence.clone()) }
            Place::D3d11 { texture, slice } => {
                places = "D3D11 textures";
                if !check && !draw { return Ok(()) }
                let eleven = eleven.as_mut().unwrap();
                let (resource, fence, value) = if copy { eleven.copied(texture, *slice) } else { eleven.as_is(texture) }.map_err(|e| format!("to D3D12: {e}"))?;
                (resource, if copy { 0 } else { *slice }, Some((fence, value)))
            }
        };
        if check || draw {
            let texture = imported.entry(resource.as_raw() as usize).or_insert_with(|| gpu.import(resource));
            if let Some((fence, value)) = &fence && !finish { gpu.wait(fence, *value); }
            if check { let hash = gpu.draw_and_hash(texture, slice, picture.width, picture.height); if each { println!("    {count} {} {hash:016x}", picture.pts); } all.add(&hash.to_le_bytes()); }
            if let Some(target) = &target { gpu.draw(texture, slice, target); }
        }
        held.push_back(picture);
        if held.len() > hold { held.pop_front(); }
        Ok(())
    };
    let limit = options.number("--limit", usize::MAX).min(clip.packets.len());
    if options.has("--flush") && let Decoder::Ff(decoder) = &mut decoder {
        for packet in &clip.packets[..100] { while !decoder.send(Some((&packet.data, packet.pts)))? { decoder.receive()?; } while decoder.receive()?.is_some() {} }
        decoder.flush();
    }
    for packet in &clip.packets[..limit] {
        loop {
            let taken = decoder.send(Some((&packet.data, packet.pts)))?;
            while let Some(picture) = decoder.receive()? { take(picture)?; }
            if taken { break }
        }
    }
    decoder.send(None)?;
    while let Some(picture) = decoder.receive()? { take(picture)?; }
    let (spent, took) = (stats::cpu() - cpu, ms(start));
    println!("  {count} pictures in {places}{}, {} textures; hash {:016x}; made in {made:.1} ms, first picture at {:.1} ms, all {took:.0} ms; CPU {spent:.0} ms = {:.3} ms a picture; private +{:.0} MiB, GPU's memory +{:.0} MiB",
        if ordered { "" } else { " (OUT OF ORDER)" }, imported.len(), all.0, first.unwrap_or(f64::NAN), spent / f64::from(count), stats::private() - private, gpu.memory() - memory);
    if finish { println!("  {not_done} weren't done yet: waited {:.1} ms for them in all", waited.as_secs_f64() * 1000.0); }
    Ok(())
}

/// `n` decoders at once, all alive to the end, each a thread that decodes the clip: whether they all work, and what they take.
fn many(n: usize, options: &Options, clip: &Clip, gpu: &gpu::Gpu, maker: &mut Maker) {
    let (cpu, private, memory, start) = (stats::cpu(), stats::private(), gpu.memory(), Instant::now());
    let mut decoders: Vec<_> = (0..n).map(|_| maker.make(clip)).collect();
    println!("  {n} made in {:.1} ms", ms(start));
    struct Sent<T>(T);
    unsafe impl<T> Send for Sent<T> {}
    let limit = options.number("--limit", usize::MAX).min(clip.packets.len());
    let done: Vec<Result<usize, String>> = std::thread::scope(|scope| {
        let threads: Vec<_> = decoders.iter_mut().map(|decoder| { let decoder = Sent(decoder); scope.spawn(move || {
            let decoder = decoder; let decoder = decoder.0.as_mut().map_err(|e| e.clone())?;
            let (mut count, mut held) = (0, VecDeque::new());
            let mut take = |p: Picture| { count += 1; held.push_back(p); if held.len() > 4 { held.pop_front(); } };
            for packet in &clip.packets[..limit] { while !decoder.send(Some((&packet.data, packet.pts)))? { while let Some(p) = decoder.receive()? { take(p) } } while let Some(p) = decoder.receive()? { take(p) } }
            decoder.send(None)?;
            while let Some(p) = decoder.receive()? { take(p) }
            Ok(count)
        }) }).collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let pictures: usize = done.iter().flatten().sum();
    println!("  {} of them worked: {pictures} pictures in {:.0} ms, {:.0} a second; CPU {:.0} ms; private +{:.0} MiB, GPU's memory +{:.0} MiB", done.iter().flatten().count(), ms(start), pictures as f64 / start.elapsed().as_secs_f64(), stats::cpu() - cpu, stats::private() - private, gpu.memory() - memory);
    for error in done.iter().filter_map(|d| d.as_ref().err()).collect::<std::collections::BTreeSet<_>>() { println!("    {error}"); }
}

/// The hash of a picture Media Foundation decoded on the CPU, NV12 in one buffer.
fn hash_sample(sample: &windows::Win32::Media::MediaFoundation::IMFSample, picture: &Picture) -> u64 { unsafe {
    let buffer = sample.ConvertToContiguousBuffer().unwrap();
    let (mut at, mut length) = (std::ptr::null_mut(), 0);
    buffer.Lock(&mut at, None, Some(&mut length)).unwrap();
    let bytes = std::slice::from_raw_parts(at, length as usize);
    let stride = picture.width.next_multiple_of(16) as usize;
    let rows = length as usize * 2 / 3 / stride;
    let hash = clip::hash_nv12(picture.width as usize, picture.height as usize, bytes, stride, &bytes[stride * rows..], stride);
    buffer.Unlock().unwrap();
    hash
} }
