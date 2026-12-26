//! Decodes the AAC of a file with Symphonia, writes it as f32, and says how long
//! that took: `aac-compare <in> <out.f32>`.
use std::{env, fs, fs::File, time::Instant};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::formats::{TrackType, probe::Hint};
use symphonia::core::io::MediaSourceStream;

fn main() {
    let args: Vec<String> = env::args().collect();
    let stream =
        MediaSourceStream::new(Box::new(File::open(&args[1]).unwrap()), Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(&Hint::new(), stream, Default::default(), Default::default())
        .unwrap();
    let track = format.default_track(TrackType::Audio).unwrap();
    let id = track.id;
    let mut decoder = match symphonia::default::get_codecs().make_audio_decoder(
        track.codec_params.as_ref().unwrap().audio().unwrap(),
        &AudioDecoderOptions::default(),
    ) {
        Ok(decoder) => decoder,
        Err(e) => {
            println!("no decoder: {e}");
            return;
        }
    };
    let mut packets = Vec::new();
    while let Ok(Some(packet)) = format.next_packet() {
        if packet.track_id == id {
            packets.push(packet)
        }
    }
    let (mut all, mut one, mut errors, mut rate, mut channels) =
        (Vec::<f32>::new(), Vec::new(), 0, 0, 0);
    let start = Instant::now();
    for packet in &packets {
        match decoder.decode(packet) {
            Ok(b) => {
                rate = b.spec().rate();
                channels = b.spec().channels().count();
                one.resize(b.samples_interleaved(), 0.0f32);
                b.copy_to_slice_interleaved(&mut one);
                all.extend_from_slice(&one);
            }
            Err(e) => {
                if errors == 0 {
                    println!("first error: {e}")
                }
                errors += 1
            }
        }
    }
    let took = start.elapsed().as_secs_f64();
    let seconds = all.len() as f64 / f64::from(rate.max(1)) / channels.max(1) as f64;
    println!(
        "{} packets, {errors} errors, {rate} Hz, {channels} channels, {seconds:.1} s in {:.1} ms: {:.0} times as fast",
        packets.len(),
        took * 1e3,
        seconds / took
    );
    fs::write(
        &args[2],
        all.iter()
            .flat_map(|s| s.to_le_bytes())
            .collect::<Vec<u8>>(),
    )
    .unwrap();
}
