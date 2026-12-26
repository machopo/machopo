//! What is to be known of each packet of H.264 for a decoder that takes them apart
//! by itself, but has to be told what the pictures are, and goes wrong from some
//! packets on: which it isn't to have, and which it can't go on with as it is.

use std::time::Duration;

use media_base::h264::{ParameterSets, Sps, length_bytes};
use protocol::video_decoder::{DecodedBy, VideoCodec};

use gfx::Size;

use crate::video_decoders::CantDecode;

/// A stream, up to the packet that is next.
pub(crate) struct H264Stream {
    by: DecodedBy,
    /// How many bytes each unit's length has.
    length_bytes: usize,
    /// What the last sets of parameters say. None if there were none yet.
    sps: Option<Sps>,
    /// What a decoder is to be made of before the next packet.
    record: Option<Vec<u8>>,
    start: Start,
}

/// Where decoding started.
#[derive(Clone, Copy)]
enum Start {
    /// With the packet that is next.
    Next,
    /// With a key that is shown then, and nothing after it is known to be needed.
    At(Duration),
    /// All that aren't shown before that time are needed.
    Past(Duration),
}

/// What is to become of a packet.
#[derive(Debug, PartialEq)]
pub(crate) enum Step {
    /// Nothing: its picture is made from others that were never decoded.
    Skip,
    Decode {
        /// What its picture is.
        sps: Sps,
        /// It takes another decoder, made of this record.
        record: Option<Vec<u8>>,
    },
}

/// What all of `sets` say, if that is to be decoded `by` it. None if there are none.
fn read(sets: &ParameterSets<'_>, by: DecodedBy) -> Result<Option<Sps>, CantDecode> {
    let mut said = None;
    for set in &sets.sps {
        let sps = Sps::read(set).ok_or("a set of parameters that can't be read")?;
        if said.is_some_and(|said| said != sps) {
            return Err("sets of parameters that differ".into());
        }
        said = Some(sps);
    }
    let Some(sps) = said else {
        return Ok(None);
    };
    if !sps.is_8_bit_420 {
        return Err("samples that aren't 4:2:0 of 8 bits".into());
    }
    // What the hardware makes of them wasn't tried.
    if sps.has_fields && by == DecodedBy::Hardware {
        return Err("pictures that may be of two fields".into());
    }
    let visible_size = Size::new(sps.visible_rect.width, sps.visible_rect.height);
    let is_for_it = |size| by.is_for(VideoCodec::H264, size);
    if !is_for_it(sps.coded_size) || !is_for_it(visible_size) {
        return Err("its pictures are too small, or too large".into());
    }
    Ok(Some(sps))
}

impl H264Stream {
    /// One whose file has `record`, MP4's `avcC`, and that is decoded `by` it.
    pub(crate) fn new(record: &[u8], by: DecodedBy) -> Result<Self, CantDecode> {
        let sets = ParameterSets::of_record(record).ok_or("a record that can't be read")?;
        let length_bytes = length_bytes(record);
        Ok(Self {
            by,
            length_bytes,
            sps: read(&sets, by)?,
            // As it was read, and nothing else that it may have.
            record: sets.to_record(length_bytes),
            start: Start::Next,
        })
    }

    /// What is to become of `packet`, the next one, whose picture is shown at `time`,
    /// if it is.
    pub(crate) fn next(
        &mut self,
        packet: &[u8],
        time: Option<Duration>,
    ) -> Result<Step, CantDecode> {
        if self.is_before_start(time) {
            return Ok(Step::Skip);
        }
        let sets = ParameterSets::of_packet(packet, self.length_bytes);
        if let Some(sps) = read(&sets, self.by)? {
            // What a decoder is made for. It takes the rest from the packet by itself.
            let made_for = |sps: Sps| (sps.coded_size, sps.is_full_range);
            if self.sps.map(made_for) != Some(made_for(sps)) {
                self.record = sets.to_record(self.length_bytes);
                if self.record.is_none() {
                    return Err("a set of parameters without the other".into());
                }
            }
            self.sps = Some(sps);
        }
        Ok(Step::Decode {
            sps: self.sps.ok_or("no set of parameters")?,
            record: self.record.take(),
        })
    }

    /// Whether the next packet, whose picture is shown at `time`, is one that came
    /// after the key that decoding started at, and is shown before it: it is made
    /// from others of before that key, as each may be if it isn't an IDR.
    fn is_before_start(&mut self, time: Option<Duration>) -> bool {
        match (self.start, time) {
            (Start::Next, None) => {
                // Nothing tells which those are.
                self.start = Start::Past(Duration::ZERO);
                false
            }
            (Start::Next, Some(time)) => {
                self.start = Start::At(time);
                false
            }
            // They come at once, and those that aren't shown at all are of them too: it
            // may be there that the file is cut.
            (Start::At(_), None) => true,
            (Start::At(key) | Start::Past(key), Some(time)) if time < key => true,
            (Start::At(key), Some(_)) => {
                self.start = Start::Past(key);
                false
            }
            (Start::Past(_), _) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use protocol::video_decoder::DecodedBy::{Hardware, Software};

    use super::*;
    use crate::test_decoder::{Track, full_range, grays, moving};

    /// When the `at`th is shown.
    fn at(at: u64) -> Option<Duration> {
        Some(Duration::from_millis(at))
    }

    fn stream(track: &Track) -> H264Stream {
        H264Stream::new(track.extra_data, Hardware).unwrap()
    }

    /// What of packets that are shown at `times` is decoded, by their places.
    fn decoded(times: &[Option<Duration>]) -> Vec<usize> {
        let track = moving();
        let mut stream = stream(&track);
        let mut is_decoded = |time| stream.next(track.packets[1], time).unwrap() != Step::Skip;
        let all = times.iter().enumerate();
        all.filter_map(|(at, time)| is_decoded(*time).then_some(at))
            .collect()
    }

    #[test]
    fn what_is_made_from_others_of_before_the_start_is_left_out() {
        // As it is from the start of a file: all is decoded.
        let start = [
            at(0),
            at(4),
            at(2),
            at(1),
            at(3),
            at(8),
            at(6),
            at(5),
            at(7),
        ];
        assert_eq!(decoded(&start), [0, 1, 2, 3, 4, 5, 6, 7, 8]);
        // From a key midway, two are shown before it; or were to be, and aren't.
        assert_eq!(decoded(&[at(9), at(7), at(8), at(12), at(10)]), [0, 3, 4]);
        assert_eq!(decoded(&[at(9), None, at(8), at(12), at(10)]), [0, 3, 4]);
        assert_eq!(decoded(&[at(9), None, None, at(12), at(10)]), [0, 3, 4]);
        // One that isn't shown is needed after that, and all that is shown is.
        assert_eq!(
            decoded(&[at(9), at(12), None, at(10), at(8), at(9)]),
            [0, 1, 2, 3, 5]
        );
        // Several keys at one time go back past none.
        assert_eq!(decoded(&[at(9), at(9), None]), [0, 1, 2]);
        // From a key that isn't shown itself, nothing says which are.
        assert_eq!(decoded(&[None, None, at(3), at(1), None]), [0, 1, 2, 3, 4]);
    }

    /// The first is made of the file's record, and only what changes the pictures' size or
    /// range makes another.
    #[test]
    fn a_decoder_is_made_when_it_has_to_be() {
        let tracks = [moving(), grays(), full_range(), moving()];
        let joined = Track::joined(&tracks);
        let mut stream = stream(&joined);
        let mut place = 0;
        for (track, is_made) in tracks.iter().zip([true, false, true, true]) {
            for first in 0..track.packets.len() {
                let packet = joined.packets[place];
                let time = at(place as u64);
                place += 1;
                let Step::Decode { sps, record } = stream.next(packet, time).unwrap() else {
                    panic!("{first} is skipped");
                };
                assert_eq!(record.is_some(), first == 0 && is_made, "{place}");
                if let Some(record) = record {
                    let theirs = ParameterSets::of_record(track.extra_data);
                    assert_eq!(ParameterSets::of_record(&record), theirs);
                }
                let theirs = Sps::read(ParameterSets::of_record(track.extra_data).unwrap().sps[0]);
                assert_eq!(Some(sps), theirs);
                let size = Size::new(sps.visible_rect.width, sps.visible_rect.height);
                assert_eq!(size, track.size);
            }
        }
    }

    /// A record may have no sets, of which each key then has its own.
    #[test]
    fn the_first_packet_may_be_what_says_it() {
        let track = moving();
        let mut empty = track.extra_data[..5].to_vec();
        empty.extend([0xe0, 0]);
        let joined = Track::joined(&[moving()]);
        let mut stream = H264Stream::new(&empty, Hardware).unwrap();
        let Step::Decode { record, .. } = stream.next(joined.packets[0], at(0)).unwrap() else {
            panic!("skipped");
        };
        let sets = ParameterSets::of_record(track.extra_data);
        assert_eq!(ParameterSets::of_record(&record.unwrap()), sets);
        // Without any there is nothing to go by.
        let mut stream = H264Stream::new(&empty, Hardware).unwrap();
        assert!(stream.next(track.packets[0], at(0)).is_err());
    }

    #[test]
    fn what_no_gpu_is_to_decode_is_an_error() {
        let error_of = |record: &[u8], by| {
            let made = H264Stream::new(record, by).err();
            made.map(|error| error.to_string())
        };
        let error = |record: &[u8]| error_of(record, Hardware);
        macro_rules! record {
            ($name:literal) => {{
                let file = include_bytes!(concat!(
                    "../../media_ffmpeg/tests/samples/",
                    $name,
                    ".packets"
                ));
                Track::read(Size::default(), file).unwrap().extra_data
            }};
        }
        assert_eq!(error(record!("h264_large")), None);
        let expected = Some("samples that aren't 4:2:0 of 8 bits".to_owned());
        assert_eq!(error(record!("h264_10bit")), expected);
        assert_eq!(error_of(record!("h264_10bit"), Software), expected);
        let expected = Some("pictures that may be of two fields".to_owned());
        assert_eq!(error(record!("h264_interlaced")), expected);
        assert_eq!(error_of(record!("h264_interlaced"), Software), None);
        let expected = Some("its pictures are too small, or too large".to_owned());
        assert_eq!(error(record!("h264_cropped")), expected);
        assert_eq!(error_of(record!("h264_cropped"), Software), None);
        let expected = Some("a record that can't be read".to_owned());
        assert_eq!(error(&[]), expected);

        let (moving, grays) = (moving(), grays());
        let of = |track: &Track| ParameterSets::of_record(track.extra_data).unwrap();
        // Which one the pictures are of isn't read.
        let sets = ParameterSets {
            sps: vec![of(&moving).sps[0], of(&grays).sps[0]],
            pps: of(&moving).pps,
        };
        let expected = Some("sets of parameters that differ".to_owned());
        assert_eq!(error(&sets.to_record(4).unwrap()), expected);
        let sets = ParameterSets {
            sps: vec![of(&moving).sps[0]; 2],
            ..sets
        };
        assert_eq!(error(&sets.to_record(4).unwrap()), None);
        let sets = ParameterSets {
            sps: vec![&[0x67, 77, 0, 40]],
            ..sets
        };
        let expected = Some("a set of parameters that can't be read".to_owned());
        assert_eq!(error(&sets.to_record(4).unwrap()), expected);
    }

    /// A number, as sets have most of theirs: as many bits after the first 1 as there
    /// are 0s before it.
    fn number(number: u32) -> String {
        let more = (number + 1).ilog2() as usize;
        format!("{:0width$b}", number + 1, width = 2 * more + 1)
    }

    /// The record of a stream whose pictures are of `coded` pixels, without the
    /// `cropped` ones at the right and the bottom.
    fn record(coded: (u32, u32), cropped: (u32, u32), is_full_range: bool) -> Vec<u8> {
        let blocks = [coded.0, coded.1]
            .map(|side| number(side / 16 - 1))
            .concat();
        let crop = [0, cropped.0 / 2, 0, cropped.1 / 2].map(number).concat();
        // They are shown as they are decoded; and no more is said of them than the
        // range.
        let start = [0, 0, 2, 1].map(number).concat() + "0";
        let range = if is_full_range { "1" } else { "0" };
        let bits = format!("{start}{blocks}111{crop}1001101{range}00000001");
        // The profile, what it is limited to, and the largest level.
        let mut sps = vec![0x67, 66, 0, 62];
        for byte in bits.as_bytes().chunks(8) {
            let bit = |(at, bit): (usize, &u8)| (bit - b'0') << (7 - at);
            sps.push(byte.iter().enumerate().map(bit).sum());
        }
        let sets = ParameterSets {
            sps: vec![&sps],
            pps: vec![&[0x68]],
        };
        sets.to_record(4).unwrap()
    }

    /// What is seen of them and what is decoded alike: what is cropped takes as much
    /// of the GPU's memory.
    #[test]
    fn both_sizes_are_to_be_for_a_gpu() {
        // Where this program has a decoder of its own for those.
        let small = !cfg!(target_os = "macos");
        for (coded, cropped, is) in [
            ((640, 368), (0, 8), true),
            ((640, 368), (0, 10), !small),
            ((640, 352), (0, 0), !small),
            ((640, 80), (0, 18), false),
            ((640, 48), (0, 0), false),
            ((8192, 368), (0, 0), true),
            ((8208, 368), (0, 0), false),
            ((8208, 368), (16, 0), false),
            ((640, 8208), (0, 16), false),
        ] {
            let made = H264Stream::new(&record(coded, cropped, false), Hardware);
            assert_eq!(made.is_ok(), is, "{coded:?} without {cropped:?}");
            let made = H264Stream::new(&record(coded, cropped, false), Software);
            let is_drawn = coded.0 <= 8192 && coded.1 <= 8192;
            assert_eq!(made.is_ok(), is_drawn, "{coded:?} without {cropped:?}");
        }
    }

    /// Each by itself.
    #[test]
    fn another_size_or_another_range_takes_another_decoder() {
        let first = record((640, 368), (0, 8), false);
        for (then, is_made) in [
            (record((640, 368), (0, 8), false), false),
            (record((640, 368), (4, 6), false), false),
            (record((640, 368), (0, 8), true), true),
            (record((656, 368), (0, 8), false), true),
            (record((640, 384), (0, 24), false), true),
        ] {
            let mut stream = H264Stream::new(&first, Hardware).unwrap();
            stream.next(&[], at(0)).unwrap();
            let sets = ParameterSets::of_record(&then).unwrap();
            let mut packet = Vec::new();
            for unit in [sets.sps[0], sets.pps[0]] {
                packet.extend((unit.len() as u32).to_be_bytes());
                packet.extend(unit);
            }
            let Step::Decode { sps, record } = stream.next(&packet, at(1)).unwrap() else {
                panic!("skipped");
            };
            assert_eq!(Some(sps), Sps::read(sets.sps[0]));
            assert_eq!(record, is_made.then_some(then));
        }
    }

    /// Midway too.
    #[test]
    fn a_packet_may_say_what_no_gpu_is_to_decode() {
        let moving = moving();
        let mut stream = stream(&moving);
        stream.next(moving.packets[0], at(0)).unwrap();
        let after_its_length = |unit: &[u8]| [&(unit.len() as u32).to_be_bytes(), unit].concat();
        assert!(stream.next(&after_its_length(&[0x67, 77]), at(1)).is_err());
        // Of another size, and without what it takes to make a decoder.
        let full_range = full_range();
        let sets = ParameterSets::of_record(full_range.extra_data).unwrap();
        let packet = after_its_length(sets.sps[0]);
        assert!(stream.next(&packet, at(1)).is_err());
    }

    /// As the record may.
    #[test]
    fn a_packet_may_say_what_only_the_systems_software_is_to_decode() {
        let first = record((640, 368), (0, 8), false);
        let small = record((32, 32), (0, 0), false);
        let sets = ParameterSets::of_record(&small).unwrap();
        let mut packet = Vec::new();
        for unit in [sets.sps[0], sets.pps[0]] {
            packet.extend((unit.len() as u32).to_be_bytes());
            packet.extend(unit);
        }
        for (by, is_taken) in [(Hardware, false), (Software, true)] {
            let mut stream = H264Stream::new(&first, by).unwrap();
            stream.next(&[], at(0)).unwrap();
            assert_eq!(stream.next(&packet, at(1)).is_ok(), is_taken, "{by:?}");
        }
    }
}
