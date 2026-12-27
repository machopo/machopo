//! `avprobe <clip.pk>... [options]`: the system's libavcodec, loaded before the renderer's sandbox and used in it.
#![allow(dead_code)]
mod av;
mod clip;
include!(concat!(env!("OUT_DIR"), "/policy.rs"));
use std::io::Write as _;
use std::time::Instant;

fn stat() -> (u64, u64, u64, usize, usize) {
    let text = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
    let of = |name: &str| text.lines().find_map(|l| l.strip_prefix(name)?.trim().strip_suffix(" kB")?.trim().parse().ok()).unwrap_or(0);
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
    let mut libs: Vec<_> = maps.lines().filter_map(|l| l.split_whitespace().nth(5)).filter(|p| p.contains(".so")).collect();
    libs.sort(); libs.dedup();
    (of("Rss:"), of("Pss:"), of("Private_Dirty:"), libs.len(), std::fs::read_dir("/proc/self/task").map_or(0, |d| d.count()))
}

fn say(what: &str, since: Instant) {
    let (rss, pss, dirty, libs, threads) = stat();
    println!("{what}: {:.2} ms; rss {rss} pss {pss} private dirty {dirty} kB; {libs} libraries, {threads} threads, {} descriptors", since.elapsed().as_secs_f64() * 1e3, std::fs::read_dir("/proc/self/fd").map_or(0, |d| d.count() - 1));
}

fn cpu() -> f64 {
    let mut t: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut t) };
    t.tv_sec as f64 * 1e3 + t.tv_nsec as f64 / 1e6
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let option = |name: &str| args.iter().find_map(|a| a.strip_prefix(&format!("--{name}="))).map(str::to_owned);
    let number = |name: &str, or: u64| option(name).map_or(or, |n| n.parse().unwrap());
    let clips: Vec<_> = args.iter().filter(|a| !a.starts_with("--")).map(|a| (a.clone(), clip::Clip::read(std::fs::File::open(a).unwrap()))).collect();
    let mut out = option("out").map(|o| std::io::BufWriter::new(std::fs::File::create(o).unwrap()));
    let versions: Vec<u32> = option("versions").map_or(vec![63, 62, 61, 60], |v| v.split(',').map(|n| n.parse().unwrap()).collect());
    let name = option("decoder");
    say("start", Instant::now());
    let warm = option("warm").unwrap_or("load".into());
    let mut av = None;
    if warm != "none" {
        let t = Instant::now();
        match av::Av::load(&versions) { Ok(found) => av = Some(found), Err(why) => { println!("not loaded: {why}"); std::process::exit(3) } }
        say("loaded", t);
    }
    if warm == "open" {
        let t = Instant::now();
        for id in [27, 86018] { let made = av::Decoder::new(av.as_ref().unwrap(), id, None, 1); println!("  {id}: {:?}", made.err()); }
        say("opened and closed", t);
    }
    if !args.iter().any(|a| a == "--no-sandbox") {
        let t = Instant::now();
        sunaba::linux::enter(&linux::policy(false)).unwrap();
        println!("in the sandbox: {:.2} ms", t.elapsed().as_secs_f64() * 1e3);
    }
    if av.is_none() {
        match av::Av::load(&versions) { Ok(found) => av = Some(found), Err(why) => { println!("not loaded in the sandbox: {why}"); return } }
    }
    let av = av.unwrap();
    unsafe { (av.av_log_set_level)(-8) };
    println!("libavcodec {}, pts at {}", av.major, av.pts_at);
    let threads = number("threads", 1) as u32;
    for (path, clip) in &clips {
        let path = path.rsplit('/').next().unwrap();
        let id = if clip.codec == 0 { 27 } else { 86018 };
        let (t, c) = (Instant::now(), cpu());
        let mut decoder = match av::Decoder::new(&av, id, name.as_deref(), threads) { Ok(d) => d, Err(why) => { println!("{path}: no decoder ({why})"); continue } };
        let opened = t.elapsed().as_secs_f64() * 1e3;
        let (mut pictures, mut errors, mut held, mut most, mut times, mut size) = (0u32, 0u32, 0i64, 0i64, Vec::new(), (0, 0, 0));
        let mut take = |decoder: &mut av::Decoder, held: &mut i64| {
            while let Ok((frame, pts)) = decoder.receive() {
                (pictures, *held) = (pictures + 1, *held - 1);
                times.push(pts);
                size = (frame.width, frame.height, frame.format);
                if let Some(out) = &mut out { for plane in 0..3 {
                    let (w, h) = if plane == 0 { (frame.width, frame.height) } else { ((frame.width + 1) / 2, (frame.height + 1) / 2) };
                    for y in 0..h as isize { out.write_all(unsafe { std::slice::from_raw_parts(frame.data[plane].offset(y * frame.linesize[plane] as isize), w as usize) }).unwrap(); }
                } }
            }
        };
        for packet in clip.packets.iter().take(number("packets", u64::MAX) as usize) {
            if decoder.send(&packet.data, packet.pts) < 0 { errors += 1 } else { held += 1 }
            take(&mut decoder, &mut held);
            most = most.max(held);
        }
        decoder.finish();
        take(&mut decoder, &mut held);
        let sorted = times.windows(2).all(|w| w[0] < w[1]);
        println!("{path}: {} packets in, {pictures} pictures {size:?}, {errors} errors, {most} held, in order {sorted}; opened in {opened:.2} ms, {:.0} ms, {:.0} ms of CPU", clip.packets.len(), t.elapsed().as_secs_f64() * 1e3, cpu() - c);
        // Broken packets: an answer to each, and what comes after them as it was.
        let rounds = number("fuzz", 0);
        if rounds > 0 {
            let (mut random, mut wrong, t) = (clip::Random(number("seed", 1) | 1), 0, Instant::now());
            let mut slowest = 0f64;
            // It was told of the end: without this it takes nothing.
            decoder.flush();
            for _ in 0..rounds {
                let packet = &clip.packets[random.below(clip.packets.len())];
                let one = Instant::now();
                if decoder.send(&clip::damage(&packet.data, &mut random), 0) < 0 { wrong += 1 }
                while decoder.receive().is_ok() {}
                slowest = slowest.max(one.elapsed().as_secs_f64() * 1e3);
            }
            decoder.flush();
            let mut again = 0;
            for packet in &clip.packets { decoder.send(&packet.data, packet.pts); while decoder.receive().is_ok() { again += 1 } }
            decoder.finish();
            while decoder.receive().is_ok() { again += 1 }
            println!("  {rounds} broken: {wrong} said wrong, slowest {slowest:.1} ms, {again} pictures after, {:.1} s", t.elapsed().as_secs_f64());
        }
    }
    if let Some(out) = &mut out { out.flush().unwrap() }
}
