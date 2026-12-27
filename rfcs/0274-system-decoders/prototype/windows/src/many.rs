//! Several decoders at once, each on a thread of its own and all on one device, as the GPU process has them; and packets that are
//! damaged, which come to them only by what the real decoder would see first (`media_base`'s `H264Stream`). Every picture whose
//! packets since the last key were whole is compared with what the CPU decodes it to.
use super::*;
use crate::clip::{Random, damage};
use media_base::h264::{ParameterSets, Sps, UnitKind, to_annex_b, units};
use media_base::{H264Rules, H264Step, H264Stream};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Something hung or the device is gone: nobody goes on.
static STOP: AtomicBool = AtomicBool::new(false);

/// As `viz`'s, but for the least size: no smaller one than this was ever well.
struct Rules;
impl H264Rules for Rules {
    fn check(&self, sps: &Sps) -> std::result::Result<(), &'static str> {
        let (coded, seen) = (sps.coded_size, sps.visible_rect);
        let is_for_it = |w: u32, h: u32| w >= 144 && h >= 144 && w <= 8192 && h <= 8192 && w * h <= 4096 * 2304;
        if !sps.samples.is_8_bit_420() { return Err("not 8 bits of 4:2:0"); }
        if sps.has_fields { return Err("fields"); }
        if !is_for_it(coded.width, coded.height) || !is_for_it(seen.width, seen.height) { return Err("its size"); }
        Ok(())
    }
    fn is_uncropped(&self, _: &Sps) -> bool { false }
}

/// Devices may be used on any thread: Direct3D 11's is protected (`eleven::device`).
struct Shared(ID3D12Device, Option<ID3D11Device>);
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

struct One { pts: i64, key: bool, data: Vec<u8> }

/// As MP4 has it: each unit after its length in 4 bytes.
fn with_lengths(annex_b: &[u8]) -> Vec<u8> {
    let starts: Vec<usize> = annex_b.windows(3).enumerate().filter(|(_, w)| *w == [0, 0, 1]).map(|(i, _)| i + 3).collect();
    let mut out = Vec::new();
    for (i, at) in starts.iter().enumerate() {
        let mut unit = &annex_b[*at..starts.get(i + 1).map_or(annex_b.len(), |next| next - 3)];
        while i + 1 < starts.len() && unit.last() == Some(&0) { unit = &unit[..unit.len() - 1]; }
        out.extend((unit.len() as u32).to_be_bytes());
        out.extend(unit);
    }
    out
}

fn hash(bytes: &[u8]) -> u64 {
    let (whole, rest) = bytes.as_chunks::<8>();
    let mix = |hash: u64, value: u64| (hash ^ value).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29);
    rest.iter().fold(whole.iter().fold(bytes.len() as u64, |h, b| mix(h, u64::from_le_bytes(*b))), |h, b| mix(h, u64::from(*b)))
}

/// What the CPU makes of each picture: its hash, and with `--look` its planes.
type Expected = HashMap<i64, (u64, Vec<u8>)>;

fn expected(clip: &Clip, keeps: bool) -> Told<Expected> {
    let of = |picture: &mf::Output| { let planes = picture.planes(); (hash(&planes), if keeps { planes } else { Vec::new() }) };
    let mut decoder = mf::Decoder::new(&mf::Config { codec: 0, a: clip.a, b: clip.b, extra: &[], low_latency: true, threads: 8, by_com: false, fill: None, leave: false })?;
    let mut all = HashMap::new();
    for packet in &clip.packets {
        loop {
            let took = decoder.send(&packet.data, packet.pts)?;
            while let Some(picture) = decoder.receive()? { all.insert(picture.pts, of(&picture)); }
            if took { break; }
        }
    }
    decoder.finish()?;
    while let Some(picture) = decoder.receive()? { all.insert(picture.pts, of(&picture)); }
    Ok(all)
}

/// `packet` with one or two of its units of that `kind` damaged, whose lengths stay true but for `any`.
fn damaged(packet: &[u8], kind: &str, random: &mut Random) -> Vec<u8> {
    let kinds = ["slice", "head", "cut", "piece", "sets", "any"];
    let kind = if kind == "all" { kinds[random.below(kinds.len())] } else { kind };
    if kind == "any" { return damage(packet, random); }
    let mut out = Vec::new();
    for unit in units(packet, 4) {
        let (mut unit, is) = (unit.to_vec(), UnitKind::of(unit));
        let is_set = is == UnitKind::Sps || is == UnitKind::Pps;
        if (kind == "sets") == is_set && (is_set || is == UnitKind::Slice) && unit.len() > 2 {
            let len = unit.len();
            let mut flip = |from: usize, to: usize, most: usize| for _ in 0..1 + random.below(most) { let at = from + random.below(to.saturating_sub(from)); if at < len { unit[at] ^= 1 << random.below(8); } };
            match kind {
                "slice" => flip(len.min(41) - 1, len, 4),
                "head" => flip(1, len.min(24), 3),
                "sets" => flip(1, len, 2),
                "cut" => unit.truncate(2 + random.below(len - 2)),
                _ => { let at = 1 + random.below(len - 1); let to = (at + 1 + random.below(64)).min(len); for byte in &mut unit[at..to] { *byte = random.next() as u8; } }
            }
        }
        out.extend((unit.len() as u32).to_be_bytes());
        out.extend(unit);
    }
    out
}

#[derive(Default)]
struct Report { given: usize, damaged: usize, out: usize, same: usize, other: Vec<i64>, said_corrupt: usize, made: usize, lost: usize, settled: usize, settling: f64, slowest: f64, waits: Vec<f64>, slow: Vec<(i64, f64)>, looks: Vec<String>, pairs: Vec<u8>, errors: BTreeMap<String, usize>, sizes: BTreeMap<(u32, u32), usize> }

/// What a picture is to be, if it is known.
type Known = HashMap<i64, Option<u64>>;

/// Where the luma of a picture is another than it should be.
fn look(pts: i64, got: &[u8], should: &[u8], shape: Shape, waited: f64) -> String {
    let (width, height) = (shape.width as usize, shape.height as usize);
    if got.len() != should.len() { return format!("{} ms: {} bytes and not {}", pts / 10000, got.len(), should.len()); }
    let (mut count, mut most, mut rows, mut columns) = (0, 0, (usize::MAX, 0), (usize::MAX, 0));
    for y in 0..height { for x in 0..width {
        let by = got[y * width + x].abs_diff(should[y * width + x]);
        if by > 0 { (count, most, rows, columns) = (count + 1, most.max(by), (rows.0.min(y), rows.1.max(y)), (columns.0.min(x), columns.1.max(x))); }
    } }
    format!("{} ms, decoded in {waited:.1} ms: {count} of {} pixels differ, by at most {most}, in the rows {rows:?} and the columns {columns:?}", pts / 10000, width * height)
}

struct Worker<'a> { options: &'a Options, is_spared: bool, cpu: Option<mf::Decoder>, gpu: Gpu, decoder: Option<Decoder>, pending: VecDeque<Taken>, held: VecDeque<Picture>, planes: Option<&'a Expected>, last_sps: Option<Vec<u8>>, known: Known, report: Report }

impl<'a> Worker<'a> {
    /// Hung, or gone: that is the end. Anything else is only this stream's.
    fn fatal(&self, error: &str) -> bool { error.contains("STALLED") || error.contains("GONE") || self.gpu.is_well().is_err() }

    fn finish(decoder: &Decoder, gpu: &mut Gpu, mut one: Taken, known: &Known, planes: Option<&Expected>, report: &mut Report, held: &mut VecDeque<Picture>, options: &Options) -> Told<()> {
        let (texture, slice) = decoder.wait(gpu, &mut one.picture)?;
        let waited = ms(one.given);
        report.waits.push(waited);
        report.out += 1;
        gpu.is_well()?;
        let pts = one.picture.pts;
        if waited > 8.0 { report.slow.push((pts / 10000, waited)); }
        report.said_corrupt += usize::from(one.picture.is_corrupt);
        *report.sizes.entry((one.shape.width, one.shape.height)).or_default() += 1;
        if !options.has("--leave") {
            let (data, stride, coded_height) = gpu.read(&texture, slice).map_err(step("reading it back"))?;
            let picture = mf::Output { pts, duration: 0, discontinuous: false, data, shape: Shape { stride, coded_height, ..one.shape } };
            if let Some(Some(expected)) = known.get(&pts) {
                let got = picture.planes();
                if hash(&got) == *expected { report.same += 1; } else {
                    report.other.push(pts / 10000);
                    if let Some((_, should)) = planes.and_then(|planes| planes.get(&pts)) && report.looks.len() < 12 {
                        report.looks.push(look(pts, &got, should, one.shape, waited));
                        report.pairs.extend(got);
                        report.pairs.extend(should);
                    }
                }
            }
        }
        held.push_back(one.picture);
        while held.len() > options.number("--hold", 0) { held.pop_front(); }
        Ok(())
    }

    fn take_out(&mut self, most: usize) -> Told<()> {
        let Self { options, gpu, decoder, pending, held, known, planes, report, .. } = self;
        let Some(decoder) = decoder else { return Ok(()) };
        while pending.len() > most { let one = pending.pop_front().unwrap(); Self::finish(decoder, gpu, one, known, *planes, report, held, options)?; }
        Ok(())
    }

    /// With `--cpu`, the CPU's decoder is given all that the GPU's would be: what it makes of the same damage is no fault of the GPU's.
    fn cpu_gives(&mut self) -> Told<bool> {
        let mut gave = false;
        while let Some(picture) = self.cpu.as_mut().unwrap().receive()? {
            gave = true;
            self.report.out += 1;
            let Some(Some(expected)) = self.known.get(&picture.pts) else { continue };
            let got = picture.planes();
            if hash(&got) == *expected { self.report.same += 1; continue; }
            self.report.other.push(picture.pts / 10000);
            if let Some((_, should)) = self.planes.and_then(|planes| planes.get(&picture.pts)) { self.report.looks.push(look(picture.pts, &got, should, picture.shape, 0.0)); }
        }
        Ok(gave)
    }

    /// Everything out, waited for, and forgotten.
    fn settle(&mut self) -> Told<()> {
        let t = Instant::now();
        if self.cpu.is_some() {
            self.cpu.as_mut().unwrap().finish()?;
            self.cpu_gives()?;
            return self.cpu.as_mut().unwrap().flush();
        }
        let Self { options, gpu, decoder, pending, held, known, planes, report, .. } = self;
        let Some(decoder) = decoder else { return Ok(()) };
        let done = settle(decoder, gpu, pending, 0, &mut |decoder, gpu, one| Self::finish(decoder, gpu, one, known, *planes, report, held, options));
        report.settled += 1;
        report.settling = report.settling.max(ms(t));
        done
    }

    /// The decoder goes, as the real one does after an error: when nothing is being decoded any more.
    fn lose(&mut self, error: String) -> Told<()> {
        if self.fatal(&error) { return Err(error); }
        *self.report.errors.entry(error).or_default() += 1;
        self.report.lost += usize::from(self.decoder.is_some());
        if let Err(error) = self.settle() {
            if self.fatal(&error) { return Err(error); }
            *self.report.errors.entry(format!("as it was let go: {error}")).or_default() += 1;
            // What is left has to be waited for all the same.
            if let Some(decoder) = &self.decoder { for mut one in self.pending.drain(..) { decoder.wait(&self.gpu, &mut one.picture)?; } }
        }
        self.pending.clear();
        self.held.clear();
        self.last_sps = None;
        (self.decoder, self.cpu) = (None, None);
        Ok(())
    }

    fn give(&mut self, data: &[u8], pts: i64) -> Told<()> {
        if self.cpu.is_some() {
            loop {
                let took = self.cpu.as_mut().unwrap().send(data, pts)?;
                let gave = self.cpu_gives()?;
                if took { return Ok(()); }
                if !gave { return Err("neither takes nor gives".into()); }
            }
        }
        let decoding = self.options.number("--decoding", 1).clamp(1, 2);
        self.take_out(decoding - 1)?;
        let given = Instant::now();
        loop {
            let decoder = self.decoder.as_mut().unwrap();
            let took = decoder.send(data, pts)?;
            let mut gave = false;
            while let Some((picture, shape)) = self.decoder.as_mut().unwrap().receive(&self.gpu)? {
                gave = true;
                self.pending.push_back(Taken { picture, shape, given, after: 0 });
                self.take_out(decoding)?;
            }
            if took { break; }
            if !gave { return Err("neither takes nor gives".into()); }
        }
        self.report.slowest = self.report.slowest.max(ms(given));
        Ok(())
    }

    /// The clip from its `from`th packet on and round, `rounds` times over.
    fn play(&mut self, packets: &[One], expected: &'a Expected, from: usize, rounds: usize, seed: u64) -> Told<()> {
        self.planes = self.options.has("--look").then_some(expected);
        let (kind, every) = (self.options.get("--damage").unwrap_or(""), self.options.number("--every", 5));
        let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        for _ in 0..40 { random.next(); }
        let pace = self.options.get("--pace").map(|fps| Duration::from_secs_f64(1.0 / fps.parse::<f64>().unwrap()));
        let record = {
            let sets = ParameterSets::of_packet(&packets[from].data, 4);
            sets.to_record(4).ok_or("the first packet has no sets")?
        };
        let new_stream = || H264Stream::new(&record, Rules).map_err(|e| format!("the record: {e}"));
        let mut stream = new_stream()?;
        let (mut needs_key, mut is_whole, began) = (false, true, Instant::now());
        for i in 0..rounds * packets.len() {
            if STOP.load(Relaxed) { return Ok(()); }
            let packet = &packets[(from + i) % packets.len()];
            if i > 0 && (from + i) % packets.len() == 0 {
                // From the start again, as after a seek.
                if let Err(e) = self.settle() { self.lose(e)?; }
                self.last_sps = None;
                stream.restart();
            }
            if packet.key { (needs_key, is_whole) = (false, true); }
            if needs_key { continue; }
            if let Some(pace) = pace { std::thread::sleep((pace * i as u32).saturating_sub(began.elapsed())); }
            self.report.given += 1;
            let mut data = packet.data.clone();
            if !kind.is_empty() && !self.is_spared && random.below(every) == 0 {
                self.report.damaged += 1;
                is_whole = false;
                if kind == "drop" || kind == "all" && random.below(7) == 0 { continue; }
                data = damaged(&data, kind, &mut random);
            }
            let time = Duration::from_nanos(packet.pts as u64 * 100);
            let (size, record, data) = match stream.next(&data, Some(time)) {
                Ok(H264Step::Skip) => continue,
                Ok(H264Step::Decode { sps, record, packet }) => ((sps.visible_rect.width, sps.visible_rect.height), record, to_annex_b(&packet, 4)),
                Err(e) => {
                    self.lose(format!("said of it before: {e}"))?;
                    (needs_key, stream) = (true, new_stream()?);
                    continue;
                }
            };
            // Whatever is new in the sets, however little: the decoder may let its textures go.
            let new = sps(&data).map(<[u8]>::to_vec);
            let is_other = new.is_some() && self.last_sps.is_some() && new != self.last_sps;
            if (self.decoder.is_some() || self.cpu.is_some()) && (is_other || record.is_some() && self.last_sps.is_some()) && let Err(e) = self.settle() {
                self.lose(e)?;
            }
            // As Firefox, which has another decoder for another size.
            if is_other && self.gpu.eleven.is_some() && !self.options.has("--keep") { (self.decoder, self.cpu) = (None, None); }
            self.last_sps = new.or(self.last_sps.take());
            let mut all = record.as_deref().and_then(ParameterSets::of_record).map_or_else(Vec::new, |sets| sets.to_annex_b());
            all.extend(data);
            self.known.insert(packet.pts, is_whole.then(|| expected.get(&packet.pts).map(|(hash, _)| *hash)).flatten());
            let done = (|| {
                if self.options.has("--cpu") {
                    if self.cpu.is_none() { self.cpu = Some(mf::Decoder::new(&mf::Config { codec: 0, a: size.0, b: size.1, extra: &[], low_latency: true, threads: 1, by_com: false, fill: None, leave: false })?); }
                } else if self.decoder.is_none() {
                    self.report.made += 1;
                    self.decoder = Some(Decoder::new(&self.gpu, size, self.options.number("--extra", if self.gpu.eleven.is_some() { 0 } else { 6 }) as u32)?);
                }
                self.give(&all, packet.pts)
            })();
            if let Err(e) = done {
                self.lose(e)?;
                (needs_key, stream) = (true, new_stream()?);
            }
        }
        if let Err(e) = self.settle() { self.lose(e)?; }
        self.held.clear();
        (self.decoder, self.cpu) = (None, None);
        Ok(())
    }
}

fn worker<'a>(options: &'a Options, device: &Shared) -> Told<Worker<'a>> {
    Ok(Worker { options, is_spared: false, cpu: None, gpu: Gpu::on(device.0.clone(), device.1.clone()).map_err(step("a queue"))?, decoder: None, pending: VecDeque::new(), held: VecDeque::new(), planes: None, last_sps: None, known: HashMap::new(), report: Report::default() })
}

fn say(name: &str, report: &mut Report, wall: f64) {
    report.waits.sort_by(f64::total_cmp);
    let of = |part: f64| report.waits.get((report.waits.len() as f64 * part) as usize).copied().unwrap_or(0.0);
    println!("  {name}: {} given, {} of them damaged; {} pictures ({:.0} a second), {} the CPU's, {} OTHERS {:?}, {} said to be corrupt; {} decoders, {} lost; settled {} times, at most {:.0} ms; a call at most {:.0} ms; decoded in {:.1} ms, 99% in {:.1}, all in {:.1}",
        report.given, report.damaged, report.out, report.out as f64 * 1000.0 / wall, report.same, report.other.len(), &report.other[..report.other.len().min(8)], report.said_corrupt, report.made, report.lost, report.settled, report.settling, report.slowest, of(0.5), of(0.99), report.waits.last().unwrap_or(&0.0));
    if report.sizes.len() > 1 { println!("      sizes: {:?}", report.sizes); }
    if !report.slow.is_empty() && report.slow.len() <= 40 { println!("      slow, in ms: {:.0?}", report.slow); }
    for look in &report.looks { println!("      {look}"); }
    for (error, count) in &report.errors { println!("      {count} x {error}"); }
}

pub fn run(options: &Options, clip: &Clip, gpu: &Gpu, mut out: Option<File>) -> Told<()> {
    let t = Instant::now();
    let limit = options.number("--packets", clip.packets.len()).min(clip.packets.len());
    let clip = Clip { codec: 0, a: clip.a, b: clip.b, extra: Vec::new(), packets: clip.packets[..limit].iter().map(|p| Packet { pts: p.pts, key: p.key, data: p.data.clone() }).collect() };
    let expected = &expected(&clip, options.has("--look"))?;
    let packets = &clip.packets.iter().map(|p| One { pts: p.pts, key: p.key, data: with_lengths(&p.data) }).collect::<Vec<_>>();
    let keys: Vec<usize> = packets.iter().enumerate().filter(|(_, p)| p.key).map(|(i, _)| i).collect();
    println!("  the CPU decoded {} of {} packets in {:.0} ms; {} keys", expected.len(), packets.len(), ms(t), keys.len());
    let (many, rounds, seed) = (options.number("--decoders", 1), options.number("--rounds", 1), options.number("--seed", 1) as u64);
    let device = &Shared(gpu.device.clone(), gpu.eleven.as_ref().map(|eleven| eleven.device.clone()));
    let (began, private) = (Instant::now(), stats::private());
    let mut reports = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..many).map(|i| {
            let from = keys[i * options.number("--apart", 1) % keys.len()];
            scope.spawn(move || {
                let mut worker = worker(options, device)?;
                worker.is_spared = i < options.number("--whole", 0);
                let done = worker.play(packets, expected, from, rounds, seed * 1000 + i as u64);
                if let Err(e) = &done { STOP.store(true, Relaxed); println!("  DECODER {i} FAILED: {e}"); }
                done.map(|()| std::mem::take(&mut worker.report))
            })
        }).collect();
        threads.into_iter().map(|thread| thread.join().unwrap()).collect::<Vec<_>>()
    });
    let wall = ms(began);
    let mut others = 0;
    for (i, report) in reports.iter_mut().enumerate() {
        let report = report.as_mut().map_err(|e| e.clone())?;
        others += report.other.len();
        if many <= 8 || i < 2 || !report.other.is_empty() || !report.errors.is_empty() { say(&format!("decoder {i}"), report, wall); }
    }
    let pictures: usize = reports.iter().flatten().map(|r| r.out).sum();
    let same: usize = reports.iter().flatten().map(|r| r.same).sum();
    println!("  ALL: {pictures} pictures in {wall:.0} ms ({:.0} a second), {same} compared and the same, {others} OTHERS; private {private:.0} -> {:.0} MiB", pictures as f64 * 1000.0 / wall, stats::private());
    gpu.is_well()?;
    // Whatever was before, a new one decodes as ever: `--rest=` ms later, and `--again=` more of them after it. Those pictures that
    // aren't as the CPU has them go to `--out=`, each before the one that it should be.
    if options.get("--damage").is_some() {
        std::thread::sleep(Duration::from_millis(options.number("--rest", 0) as u64));
        let whole = Options(["--look", "--cpu"].into_iter().filter(|name| options.has(name)).map(str::to_owned).collect());
        let mut wrong = 0;
        for i in 0..=options.number("--again", 0) {
            let mut last = worker(&whole, device)?.play_whole(packets, expected)?;
            say(&format!("afterwards, a whole one ({i})"), &mut last, 1000.0);
            if let Some(out) = &mut out { out.write_all(&last.pairs).map_err(|e| e.to_string())?; }
            wrong += expected.len() - last.same;
        }
        if wrong > 0 { return Err("not all is well afterwards".into()); }
    }
    if others > 0 { return Err("OTHER PIXELS".into()); }
    Ok(())
}

impl<'a> Worker<'a> {
    fn play_whole(mut self, packets: &[One], expected: &'a Expected) -> Told<Report> {
        self.play(packets, expected, 0, 1, 1)?;
        Ok(self.report)
    }
}
