//! Several decoders at once, as machopo's GPU process would have them: in its sandbox, each on a thread of its own, FFmpeg with
//! the GPU's decoder; each picture copied on Direct3D 11 (`ff11`) or as it is on Viz's Direct3D 12 (`ff12`), waited for on the
//! CPU, and drawn by Viz's device. Pictures are compared with the CPU's.
//!
//! multi <ff11|ff12> <how many> <clip.pk[,clip.pk...]> [--seconds=5] [--pace] [--every=1] [--switch] [--by-level]
//!       [--processes=1] [--mixed: every second process with the other API] [--bad=<seed>] [--out] [--validate] [--log]
//!   --pace: at 60 pictures a second. --every: which are compared; 0, none; the rest aren't waited for without --pace.
//!   --switch: each decoder gets all the clips, one after another. --by-level: as few textures as the level needs.
#[path = "../../clip.rs"]
mod clip;
mod ff;
#[path = "../../gpu.rs"]
mod gpu;
mod share;
#[path = "../../stats.rs"]
mod stats;
use clip::Clip;
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle};
use std::time::{Duration, Instant};
use sunaba::windows::{Command, InitialToken, Policy, probe};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::core::Interface;

struct Options(Vec<String>);
impl Options {
    fn has(&self, name: &str) -> bool { self.0.iter().any(|a| a == name) }
    fn get(&self, name: &str) -> Option<&str> { self.0.iter().find_map(|a| a.strip_prefix(name)?.strip_prefix('=')) }
    fn number(&self, name: &str, or: usize) -> usize { self.get(name).map_or(or, |v| v.parse().unwrap()) }
}
fn ms(t: Duration) -> f64 { t.as_secs_f64() * 1000.0 }

fn main() {
    let mut a: Vec<String> = std::env::args().skip(1).collect();
    if a[0] == "inside" {
        let token = InitialToken::take().unwrap().unwrap();
        let clips = a[1].split(',').map(|h| Clip::read(unsafe { File::from_raw_handle(std::ptr::with_exposed_provenance_mut(h.parse().unwrap())) })).collect();
        a.drain(..2);
        std::thread::spawn(move || { let here = token.give_to_this_thread().unwrap(); run(&Options(a), clips, move || here.lower().unwrap()) }).join().unwrap();
        return;
    }
    let files: Vec<File> = a[2].split(',').map(|p| File::open(p).unwrap()).collect();
    let options = Options(a.clone());
    if options.has("--out") { run(&options, files.into_iter().map(Clip::read).collect(), || ()); return; }
    let mut children = Vec::new();
    for n in 0..options.number("--processes", 1) {
        let files: Vec<File> = a[2].split(',').map(|p| File::open(p).unwrap()).collect();
        let mut policy = Policy::new(format!("machopo.multi.{}.{n}", std::process::id()));
        policy.allow_win32k().hand_over_initial_token();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.arg("inside").arg(files.iter().map(|f| probe::value(f.as_raw_handle()).to_string()).collect::<Vec<_>>().join(","));
        for (i, a) in a.iter().enumerate() { command.arg(if i == 0 && n % 2 == 1 && options.has("--mixed") { if a == "ff11" { "ff12" } else { "ff11" } } else { a }); }
        command.arg(format!("--which={n}"));
        for f in &files { probe::set_inheritable(f.as_handle(), true).unwrap(); command.inherit(f.as_handle()); }
        children.push(command.spawn(Some(&policy)).unwrap());
        for f in &files { probe::set_inheritable(f.as_handle(), false).unwrap(); }
    }
    let mut bad = false;
    for (n, mut child) in children.into_iter().enumerate() { let status = child.wait().unwrap(); if !status.success() { println!("  process {n}: {status}"); bad = true; } }
    if bad { std::process::exit(2) }
}

struct Movie { clip: Clip, right: HashMap<i64, u64> }

fn on_the_cpu(clip: Clip) -> Movie {
    let mut right = HashMap::new();
    let mut decoder = ff::Decoder::new(clip.codec, None, false).unwrap();
    let mut take = |decoder: &mut ff::Decoder| while let Some(p) = decoder.receive().unwrap() { right.insert(p.pts, p.hash()); };
    for packet in &clip.packets { while !decoder.send(Some((&packet.data, packet.pts))).unwrap() { take(&mut decoder) } take(&mut decoder); }
    decoder.send(None).unwrap(); take(&mut decoder);
    assert_eq!(right.len(), clip.packets.len());
    Movie { clip, right }
}

#[derive(Default)]
struct Said { pictures: usize, compared: usize, wrong: usize, zero: usize, late: usize, errors: std::collections::BTreeMap<String, usize>, waits: Vec<f64>, longest_gap: f64, pools: Vec<i32>, first: f64, made: usize }

/// Of a turn's pictures: which clip's, and where in it.
const TURN: i64 = 1 << 40;

fn damaged(data: &[u8], random: &mut u64) -> Option<Vec<u8>> {
    let mut next = || { *random ^= *random << 13; *random ^= *random >> 7; *random ^= *random << 17; *random };
    let mut data = data.to_vec();
    match next() % 12 {
        0 => return None,
        1 => { let keep = 16 + next() as usize % data.len(); data.truncate(keep); }
        2..=5 => for _ in 0..1 + next() % 8 { let at = 48 + next() as usize % data.len(); if let Some(byte) = data.get_mut(at) { *byte ^= 1 << (next() % 8); } },
        6 => { let (at, n) = (48 + next() as usize % data.len(), next() as usize % 400); for byte in data.iter_mut().skip(at).take(n) { *byte = next() as u8; } }
        _ => {}
    }
    Some(data)
}

fn play(which: usize, movies: &[Movie], options: &Options, gpu: &gpu::Gpu, device: &ff::Device, eleven: Option<&ID3D11Device>) -> Result<Said, String> {
    let (seconds, every, pace) = (options.number("--seconds", 5) as f64, options.number("--every", 1), options.has("--pace"));
    let mut random = options.get("--bad").map(|s| s.parse::<u64>().unwrap().wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(which as u64 * 77 + 1));
    let damaging = random.is_some();
    let turn_of = |turn: usize| &movies[if options.has("--switch") { (which + turn) % movies.len() } else { which % movies.len() }];
    let mut decoder = ff::Decoder::new(turn_of(0).clip.codec, Some(device), options.has("--by-level"))?;
    let mut copies = eleven.map(|e| share::Copies::new(e.clone(), gpu.raw_device()).unwrap());
    let mut imported: HashMap<usize, wgpu::Texture> = HashMap::new();
    let mut targets: HashMap<(u32, u32), wgpu::TextureView> = HashMap::new();
    let mut held = VecDeque::new();
    let mut said = Said::default();
    let start = Instant::now();
    let mut last = start;
    let mut take = |p: ff::Picture, said: &mut Said| -> Result<(), String> {
        let n = said.pictures;
        said.pictures += 1;
        if n == 0 { said.first = ms(start.elapsed()) }
        let compared = every > 0 && n.is_multiple_of(every) && !damaging;
        let t = Instant::now();
        let (resource, fence, value) = match &p.place {
            ff::Place::Cpu => return Err("a picture on the CPU".into()),
            ff::Place::D3d12 { resource, fence, value } => (resource.clone(), fence.clone(), *value),
            ff::Place::D3d11 { texture, slice } => device.locked(|| copies.as_mut().unwrap().copied(texture, *slice)).map_err(|e| format!("copying: {e}"))?,
        };
        if pace || compared || damaging {
            if unsafe { fence.GetCompletedValue() } < value { unsafe { fence.SetEventOnCompletion(value, Default::default()) }.map_err(|e| format!("waiting: {e}"))?; }
            said.waits.push(ms(t.elapsed()));
            said.longest_gap = said.longest_gap.max(ms(last.elapsed()));
            last = Instant::now();
            if imported.len() > 64 { imported.clear() }
            let texture = imported.entry(resource.as_raw() as usize).or_insert_with(|| gpu.import(resource.clone()));
            if compared {
                let turn = turn_of((p.pts / TURN) as usize);
                let hash = gpu.draw_and_hash(texture, 0, p.width, p.height);
                said.compared += 1;
                if turn.right.get(&(p.pts % TURN)) != Some(&hash) {
                    said.wrong += 1;
                    let (w, h) = (p.width as usize, p.height as usize);
                    let zeros = vec![0; w.next_multiple_of(2) * h.next_multiple_of(2)];
                    if hash == clip::hash_nv12(w, h, &zeros, w, &zeros, w.next_multiple_of(2)) { said.zero += 1 }
                }
            } else {
                gpu.draw(texture, 0, targets.entry((p.width, p.height)).or_insert_with(|| gpu.target(p.width, p.height)));
            }
        }
        held.push_back(p);
        // A copied one is done with; one Viz draws as it is stays while it may be on the screen.
        if held.len() > if eleven.is_some() { 0 } else { options.number("--hold", 3) } { held.pop_front(); }
        if pace {
            // Three ahead, as a player keeps some decoded.
            let due = |n: usize| Duration::from_secs_f64(n as f64 / 60.0);
            if start.elapsed() > due(n + 4) { said.late += 1 }
            std::thread::sleep((due(n + 1)).saturating_sub(start.elapsed()));
        }
        Ok(())
    };
    let (mut turn, churn) = (0, options.number("--churn", 0));
    'all: loop {
        // Another decoder each turn, for a few packets: the one before let go with pictures still in it, or drained first.
        if churn > 0 && turn > 0 {
            if turn % 2 == 0 { let _ = decoder.send(None); while let Ok(Some(p)) = decoder.receive() { take(p, &mut said)?; } }
            decoder = ff::Decoder::new(turn_of(turn).clip.codec, Some(device), options.has("--by-level"))?;
            said.made += 1;
        }
        for packet in turn_of(turn).clip.packets.iter().take(if churn > 0 { churn } else { usize::MAX }) {
            if start.elapsed().as_secs_f64() > seconds { break 'all }
            let data = match &mut random { Some(random) => match damaged(&packet.data, random) { Some(d) => d, None => continue }, None => packet.data.clone() };
            loop {
                let taken = match decoder.send(Some((&data, turn as i64 * TURN + packet.pts))) {
                    Ok(taken) => taken,
                    Err(e) => { *said.errors.entry(e.clone()).or_default() += 1; if !damaging { return Ok(said) } true }
                };
                loop { match decoder.receive() {
                    Ok(Some(p)) => take(p, &mut said)?,
                    Ok(None) => break,
                    Err(e) => { *said.errors.entry(e).or_default() += 1; if !damaging { return Ok(said) } break }
                } }
                if taken { break }
            }
        }
        turn += 1;
    }
    let _ = decoder.send(None);
    while let Ok(Some(p)) = decoder.receive() { take(p, &mut said)?; }
    said.pools = decoder.pools().to_vec();
    Ok(said)
}

fn run(options: &Options, clips: Vec<Clip>, lower: impl FnOnce()) {
    ff::quiet(!options.has("--log"));
    let gpu = gpu::Gpu::new(options.has("--validate"), false);
    let eleven = (options.0[0] == "ff11").then(|| share::device(&gpu.raw_adapter()).unwrap());
    lower();
    let movies: Vec<Movie> = std::thread::scope(|s| clips.into_iter().map(|c| s.spawn(|| on_the_cpu(c))).collect::<Vec<_>>().into_iter().map(|t| t.join().unwrap()).collect());
    let device = match &eleven { Some(eleven) => ff::Device::eleven(eleven), None => ff::Device::twelve(&gpu.raw_device()) };
    let many: usize = options.0[1].parse().unwrap();
    let (cpu, private, memory, start) = (stats::cpu(), stats::private(), gpu.memory(), Instant::now());
    let peak = std::sync::Mutex::new((0.0_f64, 0.0_f64));
    let done = std::sync::atomic::AtomicBool::new(false);
    let all: Vec<Result<Said, String>> = std::thread::scope(|s| {
        s.spawn(|| while !done.load(std::sync::atomic::Ordering::Relaxed) { let mut p = peak.lock().unwrap(); p.0 = p.0.max(stats::private()); p.1 = p.1.max(gpu.memory()); drop(p); std::thread::sleep(Duration::from_millis(50)); });
        let threads: Vec<_> = (0..many).map(|n| { let (movies, gpu, device, eleven) = (&movies, &gpu, &device, eleven.as_ref()); let n = n + options.number("--which", 0); s.spawn(move || play(n, movies, options, gpu, device, eleven)) }).collect();
        let all = threads.into_iter().map(|t| t.join().unwrap_or_else(|_| Err("panicked".into()))).collect();
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        all
    });
    let (took, spent) = (start.elapsed().as_secs_f64(), stats::cpu() - cpu);
    let mut text = String::new();
    let mut fine = true;
    let (mut pictures, mut compared, mut wrong, mut zero, mut late, mut waits) = (0, 0, 0, 0, 0, Vec::new());
    for (n, said) in all.iter().enumerate() { match said {
        Ok(s) => { pictures += s.pictures; compared += s.compared; wrong += s.wrong; zero += s.zero; late += s.late; waits.extend(&s.waits); if !s.errors.is_empty() { text += &format!("\n    decoder {n}: {:?}", s.errors); fine &= options.get("--bad").is_some(); } if s.pictures == 0 { fine = false; } }
        Err(e) => { text += &format!("\n    decoder {n} FAILED: {e}"); fine = false; }
    } }
    fine &= wrong == 0;
    waits.sort_by(f64::total_cmp);
    let at = |q: f64| waits.get(((waits.len() as f64 * q) as usize).min(waits.len().saturating_sub(1))).copied().unwrap_or(f64::NAN);
    let gap = all.iter().flatten().map(|s| s.longest_gap).fold(0.0, f64::max);
    let first = all.iter().flatten().map(|s| s.first).fold(0.0, f64::max);
    let pools: std::collections::BTreeSet<_> = all.iter().flatten().flat_map(|s| s.pools.iter().copied()).collect();
    let gone_12 = unsafe { gpu.raw_device().GetDeviceRemovedReason() };
    let gone_11 = eleven.as_ref().map(|e| unsafe { e.GetDeviceRemovedReason() });
    if gone_12.is_err() || gone_11.as_ref().is_some_and(|g| g.is_err()) { fine = false; text += &format!("\n    A DEVICE IS GONE: 12 {gone_12:?}, 11 {gone_11:?}"); }
    let peak = *peak.lock().unwrap();
    let made: usize = all.iter().flatten().map(|s| s.made).sum();
    if made > 0 { text = format!("; {made} more decoders made") + &text }
    println!("  [{}] {}: {pictures} pictures, {:.0}/s; {wrong} wrong of {compared} compared ({zero} all zero); ready after {:.1} ms, 99% {:.1}, most {:.1}; late {late}; longest gap {gap:.0} ms; first {first:.0} ms; CPU {:.2} cores, {:.2} ms a picture; memory +{:.0} MiB, GPU's +{:.0} MiB{}{text}",
        options.number("--which", 0), if fine { "fine" } else { "NOT FINE" }, pictures as f64 / took, at(0.5), at(0.99), at(1.0), spent / took / 1000.0, spent / pictures.max(1) as f64, peak.0 - private, peak.1 - memory,
        if pools.is_empty() { String::new() } else { format!("; textures {pools:?}") });
    if options.has("--validate") { for (what, n) in gpu.complaints() { println!("    the debug layer {n}x: {what}"); } }
    // What the drivers do at an exit isn't of interest.
    std::process::exit(if fine { 0 } else { 1 });
}
