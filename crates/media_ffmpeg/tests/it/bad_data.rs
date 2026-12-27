//! Broken packets: an error or a frame, and nothing worse. A fixed set of
//! them; what looks for more is the fuzzers'.

use media_ffmpeg::{AudioCodec, AudioDecoder, VideoCodec, VideoDecoder};

use crate::clip::{Clip, LIMITS, Random, bytes, clip};

/// `clip` with bytes changed, packets cut short, left out or repeated.
pub(crate) fn broken(clip: &Clip, random: &mut Random) -> Clip {
    let mut packets = clip.packets.clone();
    let mut extradata = clip.extradata.clone();
    for _ in 0..=random.below(12) {
        let at = random.below(packets.len() as u32) as usize;
        match random.below(12) {
            0 => packets[at] = Vec::new(),
            1 => {
                let len = random.below(packets[at].len() as u32 + 1) as usize;
                packets[at].truncate(len);
            }
            2 => {
                let other = random.below(packets.len() as u32) as usize;
                packets.swap(at, other);
            }
            3 if !extradata.is_empty() => {
                let byte = random.below(extradata.len() as u32) as usize;
                extradata[byte] = random.below(256) as u8;
            }
            _ if !packets[at].is_empty() => {
                // Mostly in the headers, which are at the start.
                let end = if random.below(2) == 0 { 24 } else { u32::MAX };
                let byte = random.below(end.min(packets[at].len() as u32)) as usize;
                packets[at][byte] = random.below(256) as u8;
            }
            _ => {}
        }
    }
    Clip { extradata, packets }
}

fn video(codec: VideoCodec, clip: &Clip) {
    let mut random = Random::new(1);
    let (mut frames, mut errors) = (0, 0);
    for round in 0..150 {
        let clip = broken(clip, &mut random);
        let Ok(mut decoder) = VideoDecoder::new(codec, &clip.extradata, LIMITS, 1 + round % 4)
        else {
            errors += 1;
            continue;
        };
        let mut kept = Vec::new();
        for packet in clip.packets.iter().map(Some).chain([None]) {
            match packet {
                Some(packet) => errors += usize::from(decoder.send(packet, 0).is_err()),
                None => decoder.finish(),
            }
            while let Some(frame) = decoder.receive().transpose() {
                match frame {
                    Ok(frame) => kept.push((bytes(&frame), frame)),
                    Err(_) => errors += 1,
                }
            }
        }
        frames += kept.len();
        assert!(
            kept.iter().all(|(was, frame)| *was == bytes(frame)),
            "round {round}: one changed"
        );
    }
    assert!(
        frames > 1000 && errors > 100,
        "{frames} frames and {errors} errors"
    );
}

#[test]
fn h264() {
    video(VideoCodec::H264, &clip!("h264"));
}

#[test]
fn vp9() {
    video(VideoCodec::Vp9, &clip!("vp9"));
}

/// What FFmpeg has to say of all that isn't for the browser's own output.
#[test]
fn nothing_is_printed() {
    let mut test = std::process::Command::new(std::env::current_exe().unwrap());
    let output = test
        .args(["--exact", "bad_data::h264", "--nocapture"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}"
    );
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
}

fn sound(codec: AudioCodec, clip: &Clip) {
    let mut random = Random::new(2);
    let (mut samples, mut errors) = (0, 0);
    for _ in 0..400 {
        let clip = broken(clip, &mut random);
        let Ok(mut decoder) = AudioDecoder::new(codec, &clip.extradata) else {
            errors += 1;
            continue;
        };
        for packet in clip.packets.iter().map(Some).chain([None]) {
            match packet {
                Some(packet) => errors += usize::from(decoder.send(packet, 0).is_err()),
                None => decoder.finish(),
            }
            while let Some(frame) = decoder.receive().transpose() {
                let Ok(frame) = frame else {
                    errors += 1;
                    continue;
                };
                for channel in 0..frame.channels() {
                    // Every one is there to be read.
                    samples += frame
                        .samples(channel)
                        .unwrap()
                        .iter()
                        .filter(|s| s.is_finite())
                        .count();
                }
            }
        }
    }
    assert!(
        samples > 100_000 && errors > 100,
        "{samples} samples and {errors} errors"
    );
}

#[test]
fn aac() {
    sound(AudioCodec::Aac, &clip!("aac"));
}

#[test]
fn he_aac() {
    sound(AudioCodec::Aac, &clip!("he_aac_v2"));
}

#[test]
fn opus() {
    sound(AudioCodec::Opus, &clip!("opus"));
}
