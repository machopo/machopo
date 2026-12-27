//! A prototype: Media Foundation's AAC and H.264, both on the CPU, in the sandboxes of machopo's processes. `README.md` says how to run it.
mod clip;
mod mf;
mod stats;

use clip::{Clip, Random, damage};
use std::fs::File;
use std::io::Write as _;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle};
use std::time::Instant;
use sunaba::windows::{Command, InitialToken, Policy, probe};

struct Options(Vec<String>);
impl Options {
    fn has(&self, name: &str) -> bool { self.0.iter().any(|a| a == name) }
    fn get(&self, name: &str) -> Option<&str> { self.0.iter().find_map(|a| a.strip_prefix(name)?.strip_prefix('=')) }
    fn number(&self, name: &str, or: usize) -> usize { self.get(name).map_or(or, |v| v.parse().unwrap()) }
}

fn ms(since: Instant) -> f64 { since.elapsed().as_secs_f64() * 1000.0 }

/// `<clip> [options]`. In a sandbox the process is started again, handed the clip and the file to write, open.
fn main() {
    let mut arguments: Vec<String> = std::env::args().skip(1).collect();
    let handed = |value: &str| match value { "none" => None, value => Some(unsafe { File::from_raw_handle(std::ptr::with_exposed_provenance_mut(value.parse().unwrap())) }) };
    if arguments[0] == "inside" {
        let as_gpu = arguments[1] == "gpu";
        let (clip, out) = (handed(&arguments[2]).unwrap(), handed(&arguments[3]));
        arguments.drain(..4);
        let clip = Clip::read(clip);
        if as_gpu {
            let token = InitialToken::take().unwrap().unwrap();
            std::thread::spawn(move || {
                let here = token.give_to_this_thread().unwrap();
                run(&Options(arguments), &clip, out, move || here.lower().unwrap());
            }).join().unwrap();
        } else {
            run(&Options(arguments), &clip, out, || sunaba::windows::lower().unwrap());
        }
        return;
    }
    let out = arguments.iter().find_map(|a| a.strip_prefix("--out=")).map(|path| File::create(path).unwrap());
    let file = File::open(&arguments[0]).unwrap();
    let Some(sandbox) = arguments.iter().find_map(|a| a.strip_prefix("--sandbox=")).map(str::to_owned) else {
        return run(&Options(arguments), &Clip::read(file), out, || ());
    };
    let mut policy = Policy::new(format!("machopo.mfprobe.{}", std::process::id()));
    if sandbox == "gpu" { policy.allow_win32k().hand_over_initial_token(); } else { policy.limit_memory(32 << 30); }
    let mut command = Command::new(std::env::current_exe().unwrap());
    // What a child of machopo's is given.
    command.env_clear();
    for name in ["SystemRoot", "SystemDrive", "RUST_BACKTRACE"] { if let Some(value) = std::env::var_os(name) { command.env(name, value); } }
    command.arg("inside").arg(&sandbox);
    for file in [Some(&file), out.as_ref()] {
        let Some(file) = file else { command.arg("none"); continue };
        probe::set_inheritable(file.as_handle(), true).unwrap();
        command.arg(probe::value(file.as_raw_handle()).to_string()).inherit(file.as_handle());
    }
    for argument in &arguments { command.arg(argument); }
    let mut child = command.spawn(Some(&policy)).unwrap();
    if arguments.iter().any(|a| a == "--handles") {
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let mut found: Vec<String> = sunaba::windows::handles(child.id()).unwrap().into_iter().map(|h| format!("{} {}", h.kind.map_or("?".into(), |k| k.to_string_lossy().into_owned()), h.name.map_or("?".into(), |n| n.to_string_lossy().into_owned()))).collect();
        found.sort();
        let mut last: Option<(String, usize)> = None;
        for one in found.into_iter().map(Some).chain([None]) {
            match (&mut last, one) {
                (Some((kept, n)), Some(one)) if *kept == one => *n += 1,
                (_, one) => { if let Some((kept, n)) = last.take() { println!("  handle {n}x {kept}"); } last = one.map(|one| (one, 1)); }
            }
        }
    }
    let status = child.wait().unwrap();
    if !status.success() { println!("  ENDED: {status}"); std::process::exit(1); }
}

fn list(before: &std::collections::BTreeSet<String>) -> String { stats::modules().difference(before).cloned().collect::<Vec<_>>().join(" ") }

fn config<'a>(options: &Options, clip: &'a Clip) -> mf::Config<'a> {
    mf::Config { codec: clip.codec, a: options.number("--rate", clip.a as usize) as u32, b: options.number("--channels", clip.b as usize) as u32, extra: &clip.extra, low_latency: !options.has("--no-low-latency"), threads: options.number("--threads", 0) as u32, by_com: options.has("--com"), fill: options.get("--fill").map(|value| value.parse().unwrap()), leave: options.has("--leave") }
}

fn run(options: &Options, clip: &Clip, mut out: Option<File>, lower: impl FnOnce()) {
    let quiet = options.has("--quiet");
    let (modules, private) = (stats::modules(), stats::private());
    let warm = options.get("--warm").unwrap_or("none");
    let t = Instant::now();
    let mut said = String::new();
    if warm != "none" {
        for dll in [windows::core::w!("mfplat.dll"), mf::dll(clip.codec), windows::core::w!("oleaut32.dll"), mf::dll(if options.has("--both") { 2 - clip.codec } else { clip.codec })] { if let Err(e) = mf::load(dll) { println!("  a DLL wasn't loaded: {e}"); } }
        said += &format!(" DLLs {:.1} ms", ms(t));
        if warm != "load" {
            if let Err(e) = mf::start(options.has("--socket")) { println!("  MFStartup: {e}"); }
            said += &format!(", MFStartup {:.1} ms", ms(t));
        }
        if warm == "decoder" || warm == "used" {
            match mf::Decoder::new(&config(options, clip)) {
                Ok(mut decoder) if warm == "used" => for packet in &clip.packets[..clip.packets.len().min(8)] { let _ = decoder.send(&packet.data, packet.pts); while let Ok(Some(_)) = decoder.receive() {} },
                Ok(_) => {}
                Err(e) => println!("  before: {e}"),
            }
            said += &format!(", {warm} {:.1} ms", ms(t));
        }
    }
    let before = (stats::private(), list(&modules));
    lower();
    if options.has("--handles") { std::thread::sleep(std::time::Duration::from_millis(3000)); }
    if !quiet { println!("  before the sandbox:{said}, {:.2} MiB; loaded {}", before.0 - private, before.1); }
    if (warm == "none" || warm == "load") && !options.has("--no-start") { if let Err(e) = mf::start(options.has("--socket")) { println!("  MFStartup, inside: {e}"); } }
    if let Some(n) = options.get("--fuzz") { return fuzz(options, clip, n.parse().unwrap()); }
    let decoders = options.number("--decoders", 1);
    let (cpu, ticks, wall) = (stats::cpu(), stats::ticks(), Instant::now());
    let results: Vec<_> = std::thread::scope(|scope| {
        let others: Vec<_> = (1..decoders).map(|_| scope.spawn(|| decode(options, clip, &mut None))).collect();
        std::iter::once(decode(options, clip, &mut out)).chain(others.into_iter().map(|o| o.join().unwrap())).collect()
    });
    let (wall, cpu, ticks) = (ms(wall), stats::cpu() - cpu, stats::ticks() - ticks);
    let after = list(&modules);
    if after != before.1 && !quiet { println!("  loaded in all: {after}"); }
    for (i, result) in results.iter().enumerate() { if i == 0 || result != &results[0] { match result { Ok(done) => println!("  {done}"), Err(e) => println!("  FAILED: {e}") } } }
    println!("  {decoders} decoders: {wall:.0} ms, {cpu:.0} ms of CPU (the system says {ticks:.0}), private {:.0} -> {:.0} MiB, {:.0} at most", before.0, stats::private(), stats::most());
    std::process::exit(0);
}

/// Decodes the clip, writing what comes of it.
fn decode(options: &Options, clip: &Clip, out: &mut Option<File>) -> Result<String, String> {
    let t = Instant::now();
    let mut decoder = mf::Decoder::new(&config(options, clip))?;
    let made = ms(t);
    let (mut n, mut bytes, mut first, mut held, mut shapes, mut sizes, mut errors, mut order, mut last, mut most) = (0usize, 0usize, None, 0usize, Vec::new(), Vec::new(), Vec::new(), true, i64::MIN, 0f64);
    let (mut sent, mut strange) = (0usize, 0usize);
    let mut times = Vec::new();
    let mut take = |output: mf::Output, sent: usize| {
        first.get_or_insert((sent, ms(t)));
        held = held.max(sent.saturating_sub(n + 1));
        n += 1;
        if shapes.last() != Some(&output.shape) { shapes.push(output.shape); }
        if sizes.last().is_none_or(|(size, _)| *size != output.data.len()) { sizes.push((output.data.len(), 1)); } else { sizes.last_mut().unwrap().1 += 1; }
        order &= output.pts > last;
        last = output.pts;
        times.push((output.pts, output.duration));
        if clip.codec == 2 { strange += output.data.chunks_exact(4).filter(|b| !f32::from_le_bytes((*b).try_into().unwrap()).is_finite()).count(); }
        if let Some(out) = out {
            let data = if clip.codec == 0 && !options.has("--all") { output.planes() } else { output.data };
            bytes += data.len();
            out.write_all(&data).unwrap();
        }
    };
    let limit = options.number("--packets", clip.packets.len()).min(clip.packets.len());
    let mut packets: Vec<&clip::Packet> = clip.packets[..limit].iter().collect();
    let flush = options.number("--flush", usize::MAX);
    if flush < limit { // the first ones again, after so many
        let mut again = packets[..flush].to_vec();
        again.extend(&packets);
        packets = again;
    }
    let every = options.get("--pace").map(|fps| 1.0 / fps.parse::<f64>().unwrap());
    let from = Instant::now();
    for (i, packet) in packets.iter().enumerate() {
        if i == flush { decoder.flush()?; }
        if let Some(every) = every { let due = every * i as f64; if let Some(left) = std::time::Duration::from_secs_f64(due).checked_sub(from.elapsed()) { std::thread::sleep(left); } }
        let t = Instant::now();
        let broken = options.number("--break", usize::MAX) == i;
        let data = if broken { vec![0xa5; packet.data.len()] } else { packet.data.clone() };
        for _ in 0..64 {
            let taken = decoder.send(&data, packet.pts);
            let mut stuck = true;
            loop {
                match decoder.receive() {
                    Ok(Some(output)) => { stuck = false; take(output, sent + 1) }
                    Ok(None) => break,
                    Err(e) => { errors.push(format!("packet {i}: {e}")); break }
                }
            }
            match taken { Ok(true) => break, Ok(false) if !stuck => {} Ok(false) => { errors.push(format!("packet {i}: neither takes nor gives")); break } Err(e) => { errors.push(format!("packet {i}: {e}")); break } }
        }
        sent += 1;
        if options.has("--drain-each") { decoder.drain()?; while let Some(output) = decoder.receive()? { take(output, sent); } }
        most = most.max(ms(t));
    }
    decoder.finish()?;
    while let Some(output) = decoder.receive()? { take(output, sent); }
    let shown = |sizes: &[(usize, usize)]| sizes.iter().take(12).map(|(size, n)| format!("{n}x{size}")).collect::<Vec<_>>().join(" ");
    if options.has("--times") { println!("  times {:?}", &times[..times.len().min(12)]); }
    if errors.len() > 4 { let n = errors.len(); errors.truncate(4); errors.push(format!("{n} in all")); }
    Ok(format!("made in {made:.1} ms; {sent} in, {n} out ({}), the first after {:?}, at most {held} held, in order {order}, a packet at most {most:.0} ms, not numbers {strange}, {bytes} bytes\n  {shapes:?}{}", shown(&sizes), first, if errors.is_empty() { String::new() } else { format!("\n  errors: {errors:?}") }))
}

/// Damaged packets, `n` runs of the clip, each from a new state; then the clip as it is, which is to decode as ever.
fn fuzz(options: &Options, clip: &Clip, n: usize) {
    let seed = options.number("--seed", 1) as u64;
    let (mut strange, mut loud, mut bytes) = (0usize, 0usize, 0usize);
    let (mut wrong, mut slowest, mut given, mut failed) = (std::collections::BTreeMap::<String, usize>::new(), 0f64, 0usize, 0usize);
    let whole = |decoder: &mut mf::Decoder| -> Result<u64, String> {
        let mut sum = 0xcbf2_9ce4_8422_2325u64;
        let mut add = |o: mf::Output| { let data = if clip.codec == 0 { o.planes() } else { o.data }; for b in data.chunks(8) { let mut eight = [0; 8]; eight[..b.len()].copy_from_slice(b); sum = (sum ^ u64::from_le_bytes(eight)).wrapping_mul(0x100_0000_01b3); } };
        for packet in &clip.packets { while !decoder.send(&packet.data, packet.pts)? { add(decoder.receive()?.ok_or("stuck")?); } while let Some(o) = decoder.receive()? { add(o) } }
        decoder.finish()?;
        while let Some(o) = decoder.receive()? { add(o) }
        Ok(sum)
    };
    let expected = whole(&mut mf::Decoder::new(&config(options, clip)).unwrap()).unwrap();
    let mut decoder = mf::Decoder::new(&config(options, clip)).unwrap();
    let (mut refused, mut stuck, mut all) = (0, 0usize, 0u64);
    for run in 0..n {
        let mut random = Random(0x9e37_79b9_7f4a_7c15 ^ (seed << 32) ^ (run as u64 + 1));
        let fresh = random.below(4) == 0 || options.has("--built-config");
        if fresh {
            let mut config = config(options, clip);
            // What is said of it made again from fields that are each of what there is, as machopo does.
            let extra = if options.has("--built-config") {
                let (index, channels) = (random.below(13) as u64, 1 + random.below(6) as u64);
                let rate = |index: u64| [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350][index as usize];
                (config.a, config.b) = (rate(index), channels as u32);
                match random.below(3) {
                    0 | 1 => ((2 << 11 | index << 7 | channels << 3) as u16).to_be_bytes().to_vec(),
                    _ => {
                        let upper = index.saturating_sub(3);
                        config.a = rate(upper);
                        ((5 << 27 | index << 23 | channels << 19 | upper << 15 | 2 << 10) as u32).to_be_bytes().to_vec()
                    }
                }
            } else { clip.extra.clone() };
            config.extra = &extra;
            match mf::Decoder::new(&config) { Ok(made) => decoder = made, Err(_) => refused += 1 }
        } else { decoder.flush().unwrap(); }
        for packet in &clip.packets {
            let data = if random.below(3) == 0 {
                // All of it, or only its first bytes, which say what the picture is.
                let head = if options.has("--head") || random.below(3) == 0 { packet.data.len().min(48) } else { packet.data.len() };
                let mut data = damage(&packet.data[..head], &mut random);
                data.extend_from_slice(&packet.data[head..]);
                data
            } else { packet.data.clone() };
            if random.below(20) == 0 { continue; }
            let t = Instant::now();
            for again in 0..64 {
                let before = failed;
                stuck += usize::from(again == 63);
                let taken = decoder.send(&data, packet.pts);
                loop { match decoder.receive() { Ok(Some(o)) => { given += 1; if options.has("--sum") { for b in o.data.chunks_exact(8) { all = (all ^ u64::from_le_bytes(b.try_into().unwrap())).wrapping_mul(0x100_0000_01b3); } } bytes = bytes.max(o.data.len()); if clip.codec == 2 { strange += o.data.chunks_exact(4).filter(|b| !f32::from_le_bytes((*b).try_into().unwrap()).is_finite()).count(); loud += o.data.chunks_exact(4).filter(|b| f32::from_le_bytes((*b).try_into().unwrap()).abs() > 4.0).count(); } } Ok(None) => break, Err(e) => { failed += 1; *wrong.entry(e).or_default() += 1; break } } }
                match taken { Ok(true) => break, Ok(false) if failed == before => {} Ok(false) => { stuck += 1; break } Err(e) => { failed += 1; *wrong.entry(e).or_default() += 1; break } }
            }
            slowest = slowest.max(ms(t));
        }
    }
    println!("  {n} runs: {given} given, at most {bytes} bytes, {strange} not numbers, {loud} over 4; {refused} not made, {failed} errors, {stuck} neither took nor gave, the slowest packet {slowest:.0} ms; {wrong:?}");
    if options.has("--sum") { println!("  all of it: {all:x}"); }
    if options.has("--built-config") { decoder = mf::Decoder::new(&config(options, clip)).unwrap(); }
    let same = decoder.flush().and_then(|()| whole(&mut decoder));
    println!("  the clip after it, with the same decoder: {}", match same { Ok(sum) => (sum == expected).to_string(), Err(e) => e });
    println!("  with a new one: {:?}", mf::Decoder::new(&config(options, clip)).and_then(|mut d| whole(&mut d)).map(|sum| sum == expected));
    println!("  private {:.0} MiB, {:.0} at most", stats::private(), stats::most());
    std::process::exit(0);
}
