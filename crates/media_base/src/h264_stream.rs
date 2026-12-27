//! What is to be known of each packet of H.264 for a decoder that takes them apart
//! by itself, but has to be told what the pictures are, and goes wrong from some
//! packets on: which it isn't to have, and which it can't go on with as it is.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::time::Duration;

use gfx::Size;

use crate::h264::{
    ParameterSets, Sps, UnitKind, length_bytes, numbers_of_pps, pps_of_slice, units,
};

/// How many bytes the sets of parameters may have that a stream has at a time: as many as
/// a file may have of them for a decoder in another process.
pub const MOST_BYTES_OF_SETS: usize = 64 << 10;

/// What a decoder takes, and how it is to have it.
pub trait H264Rules {
    /// Whether it decodes what `sps` says, or else why not.
    fn check(&self, sps: &Sps) -> Result<(), &'static str>;

    /// Whether it is to have a stream of `sps` as if nothing were cropped of its pictures:
    /// it would go wrong with what is said of that.
    fn is_uncropped(&self, sps: &Sps) -> bool;

    /// Whether it goes on by itself as the pictures' sequence parameter set is another than
    /// it was made for, if they are as large: it may have to hold back more of them.
    fn takes_other_sets(&self) -> bool {
        true
    }

    /// Whether it is to have the pictures too that are made from others of before the key
    /// that decoding started at: it gives none of them, and goes on past what is missing.
    fn takes_those_before_start(&self) -> bool {
        false
    }
}

/// Why a stream isn't for its decoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H264Error {
    /// It is broken.
    Malformed(&'static str),
    /// By the decoder's [`H264Rules`].
    NotSupported(&'static str),
}

impl std::fmt::Display for H264Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::Malformed(why) | Self::NotSupported(why)) = self;
        f.write_str(why)
    }
}

impl std::error::Error for H264Error {}

/// A stream, up to the packet that is next.
pub struct H264Stream<R> {
    rules: R,
    /// How many bytes each unit's length has.
    length_bytes: usize,
    sets: Sets,
    /// What the pictures are by now. None if nothing said so yet.
    sps: Option<Sps>,
    /// What the last decoder was made for. None before the first packet.
    made_for: Option<MadeFor>,
    start: Start,
}

/// What a decoder is made for. It takes the rest from the packets by itself.
#[derive(PartialEq, Eq)]
struct MadeFor {
    /// Of its sequence parameter set.
    number: u32,
    coded_size: Size,
    is_full_range: bool,
    /// The set itself, if it [takes no other](H264Rules::takes_other_sets).
    set: Option<Vec<u8>>,
}

const NO_SETS: H264Error = H264Error::Malformed("no set of parameters");

/// The sets of parameters that a stream has had, each by its number, which is once more
/// that of another as one takes its place (Chromium's `H264Parser` keeps them so).
#[derive(Default)]
struct Sets {
    sps: BTreeMap<u32, (Sps, Vec<u8>)>,
    /// Each with the number of the sequence parameter set that it goes with.
    pps: BTreeMap<u32, (u32, Vec<u8>)>,
}

impl Sets {
    /// Those in `sets` are there from now on.
    fn add(&mut self, sets: &ParameterSets<'_>) -> Result<(), H264Error> {
        for set in &sets.sps {
            let sps = Sps::read(set).ok_or(H264Error::Malformed(
                "a set of parameters that can't be read",
            ))?;
            self.sps.insert(sps.number, (sps, set.to_vec()));
        }
        for set in &sets.pps {
            if let Some((number, its_sps)) = numbers_of_pps(set) {
                self.pps.insert(number, (its_sps, set.to_vec()));
            }
        }
        let sps = self.sps.values().map(|(_, set)| set.len());
        let pps = self.pps.values().map(|(_, set)| set.len());
        if sps.chain(pps).fold(0, usize::saturating_add) > MOST_BYTES_OF_SETS {
            return Err(H264Error::NotSupported("too large sets of parameters"));
        }
        Ok(())
    }

    /// What the `number`th says, if that is to be decoded by the `rules`.
    fn get(&self, number: u32, rules: &impl H264Rules) -> Result<Sps, H264Error> {
        let (sps, _) = self.sps.get(&number).ok_or(NO_SETS)?;
        rules.check(sps).map_err(H264Error::NotSupported)?;
        Ok(*sps)
    }

    /// The record of what goes with the `number`th; as if nothing were cropped, if it
    /// `is_uncropped`.
    fn record(&self, number: u32, length_bytes: usize, is_uncropped: bool) -> Option<Vec<u8>> {
        let (_, sps) = self.sps.get(&number)?;
        let uncropped = if is_uncropped {
            Some(Sps::uncropped(sps)?)
        } else {
            None
        };
        let its = |(its_sps, set)| (its_sps == &number).then_some(set);
        let pps = self.pps.values().map(|(its_sps, set)| (its_sps, &**set));
        let sets = ParameterSets {
            sps: vec![uncropped.as_ref().unwrap_or(sps)],
            pps: pps.filter_map(its).collect(),
        };
        sets.to_record(length_bytes)
    }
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
pub enum H264Step<'a> {
    /// Nothing: its picture is made from others that were never decoded.
    Skip,
    Decode {
        /// What its picture is.
        sps: Sps,
        /// It takes another decoder, made of this record.
        record: Option<Vec<u8>>,
        /// What the decoder is to have for it.
        packet: Cow<'a, [u8]>,
    },
}

/// `packet` with its sequence parameter sets as if nothing were cropped. None if there is
/// no room for one of them in its length.
fn uncropped(packet: &[u8], length_bytes: usize) -> Option<Vec<u8>> {
    let mut uncropped = Vec::with_capacity(packet.len());
    let mut rest = packet;
    for unit in units(packet, length_bytes) {
        let set = match UnitKind::of(unit) {
            UnitKind::Sps => Sps::uncropped(unit),
            _ => None,
        };
        let set = set.as_deref().unwrap_or(unit);
        let length = set.len().to_be_bytes();
        let (more, length) = length.split_at_checked(length.len().checked_sub(length_bytes)?)?;
        if more.iter().any(|byte| *byte != 0) {
            return None;
        }
        uncropped.extend(length);
        uncropped.extend(set);
        rest.split_off(..length_bytes.checked_add(unit.len())?)?;
    }
    // One that is cut short is for the decoder to see to.
    uncropped.extend(rest);
    Some(uncropped)
}

impl<R: H264Rules> H264Stream<R> {
    /// One whose file has `record`, MP4's `avcC`, and that is decoded by the `rules`.
    pub fn new(record: &[u8], rules: R) -> Result<Self, H264Error> {
        let of_file = ParameterSets::of_record(record)
            .ok_or(H264Error::Malformed("a record that can't be read"))?;
        let mut sets = Sets::default();
        sets.add(&of_file)?;
        // Which one its pictures are of, they say themselves: one that is to be decoded is
        // enough. If there is none, the packets may have it.
        let mut said = sets.sps.keys().map(|number| sets.get(*number, &rules));
        let sps = match said.next() {
            Some(Err(error)) if !said.any(|sps| sps.is_ok()) => return Err(error),
            first => first.and_then(Result::ok),
        };
        drop(said);
        Ok(Self {
            rules,
            length_bytes: length_bytes(record),
            sets,
            sps,
            made_for: None,
            start: Start::Next,
        })
    }

    /// What is to become of `packet`, the next one, whose picture is shown at `time`,
    /// if it is.
    ///
    /// After an error it is of no use.
    pub fn next<'a>(
        &mut self,
        packet: &'a [u8],
        time: Option<Duration>,
    ) -> Result<H264Step<'a>, H264Error> {
        if !self.rules.takes_those_before_start() && self.is_before_start(time) {
            return Ok(H264Step::Skip);
        }
        let sets = ParameterSets::of_packet(packet, self.length_bytes);
        self.sets.add(&sets)?;
        // If it doesn't say so it is as the last one was.
        let said = self.number_of(packet).or(self.sps.map(|sps| sps.number));
        let number = said.ok_or(NO_SETS)?;
        let sps = match self.sps {
            Some(sps) if sps.number == number && sets.sps.is_empty() => sps,
            _ => self.sets.get(number, &self.rules)?,
        };
        self.sps = Some(sps);

        let is_uncropped = self.rules.is_uncropped(&sps);
        let set = self.sets.sps.get(&number).map(|(_, set)| set);
        let made_for = Some(MadeFor {
            number,
            coded_size: sps.coded_size,
            is_full_range: sps.is_full_range,
            set: set.filter(|_| !self.rules.takes_other_sets()).cloned(),
        });
        let record = if self.made_for == made_for {
            None
        } else {
            let record = self.sets.record(number, self.length_bytes, is_uncropped);
            let error = H264Error::Malformed("a set of parameters without the other");
            Some(record.ok_or(error)?)
        };
        self.made_for = made_for;
        let packet = if is_uncropped && !sets.sps.is_empty() {
            let packet = uncropped(packet, self.length_bytes);
            let error = H264Error::Malformed("a set of parameters that is too long");
            Cow::Owned(packet.ok_or(error)?)
        } else {
            Cow::Borrowed(packet)
        };
        Ok(H264Step::Decode {
            sps,
            record,
            packet,
        })
    }

    /// The next packet is from elsewhere, and a key: another decoder is made for it, or the
    /// one that there is told all anew.
    pub fn restart(&mut self) {
        self.made_for = None;
        self.start = Start::Next;
    }

    /// The number of the sequence parameter set that the picture of `packet` is of. None
    /// if it doesn't say.
    fn number_of(&self, packet: &[u8]) -> Option<u32> {
        let mut units = units(packet, self.length_bytes);
        let slice = units.find(|unit| UnitKind::of(unit) == UnitKind::Slice)?;
        let (number, _) = self.sets.pps.get(&pps_of_slice(slice)?)?;
        Some(*number)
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
    use super::*;
    use Rules::{All, Hardware, OneSet, Software};

    /// As the decoders have them that this is for.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Rules {
        /// None that are small.
        Hardware,
        /// None that are cropped to less than a block.
        Software,
        /// None that goes on with another set of parameters.
        OneSet,
        /// All that there is.
        All,
    }

    impl H264Rules for Rules {
        fn check(&self, sps: &Sps) -> Result<(), &'static str> {
            let Size { width, height } = sps.coded_size;
            if *self == Hardware && width.min(height) < 256 {
                return Err("too small");
            }
            Ok(())
        }

        fn is_uncropped(&self, sps: &Sps) -> bool {
            sps.visible_rect.width.min(sps.visible_rect.height) < 16
        }

        fn takes_other_sets(&self) -> bool {
            *self != OneSet
        }

        fn takes_those_before_start(&self) -> bool {
            *self == All
        }
    }

    /// A sample of `media_ffmpeg`'s, whose `README.md` has its form.
    struct Track {
        extra_data: Vec<u8>,
        packets: Vec<Vec<u8>>,
    }

    impl Track {
        fn read(mut file: &[u8]) -> Self {
            let mut take = |len: usize| file.split_off(..len).unwrap().to_vec();
            let mut number = || u32::from_le_bytes(take(4).try_into().unwrap()) as usize;
            let [_, _, _, len, count] = std::array::from_fn(|_| number());
            let extra_data = take(len);
            let mut packet = |_| {
                let len = u32::from_le_bytes(take(4).try_into().unwrap());
                take(len as usize)
            };
            Self {
                extra_data,
                packets: (0..count).map(&mut packet).collect(),
            }
        }

        /// One after the other, each with its sets before its first packet.
        fn joined(tracks: &[Self]) -> Self {
            let mut packets = Vec::new();
            for track in tracks {
                let sets = ParameterSets::of_record(&track.extra_data).unwrap();
                let sets: Vec<_> = sets.sps.iter().chain(&sets.pps).collect();
                let sets = sets.iter().map(|set| set.to_vec()).collect::<Vec<_>>();
                let mut first = packet(&sets);
                first.extend(&track.packets[0]);
                packets.push(first);
                packets.extend(track.packets[1..].iter().cloned());
            }
            Self {
                extra_data: tracks[0].extra_data.clone(),
                packets,
            }
        }
    }

    macro_rules! track {
        ($name:literal) => {
            Track::read(include_bytes!(concat!(
                "../../media_ffmpeg/tests/samples/",
                $name,
                ".packets"
            )))
        };
    }

    fn moving() -> Track {
        track!("h264_large")
    }

    /// When the `at`th is shown.
    fn at(at: u64) -> Option<Duration> {
        Some(Duration::from_millis(at))
    }

    fn stream(track: &Track) -> H264Stream<Rules> {
        H264Stream::new(&track.extra_data, Hardware).unwrap()
    }

    /// What `step` has decoded: what it is, what another decoder is made of, and what it
    /// is given.
    fn taken(step: H264Step<'_>) -> (Sps, Option<Vec<u8>>, Cow<'_, [u8]>) {
        match step {
            H264Step::Skip => panic!("skipped"),
            H264Step::Decode {
                sps,
                record,
                packet,
            } => (sps, record, packet),
        }
    }

    /// What of packets that are shown at `times` is decoded, by their places.
    fn decoded(times: &[Option<Duration>]) -> Vec<usize> {
        let track = moving();
        let mut stream = stream(&track);
        let mut is_decoded = |time| stream.next(&track.packets[1], time).unwrap() != H264Step::Skip;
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

    /// A decoder that knows by itself what it doesn't have is given all.
    #[test]
    fn what_is_of_before_the_start_may_be_decoded() {
        let track = moving();
        let mut stream = H264Stream::new(&track.extra_data, All).unwrap();
        for time in [at(9), at(7), None, at(12), at(8)] {
            let step = stream.next(&track.packets[1], time).unwrap();
            assert_ne!(step, H264Step::Skip, "{time:?}");
        }
    }

    /// The first is made of the file's record, and only what changes the pictures' size or
    /// range makes another.
    #[test]
    fn a_decoder_is_made_when_it_has_to_be() {
        let tracks = [
            moving(),
            track!("h264_grays"),
            track!("h264_full_range"),
            moving(),
        ];
        let joined = Track::joined(&tracks);
        let mut stream = stream(&joined);
        let mut place = 0;
        for (track, is_made) in tracks.iter().zip([true, false, true, true]) {
            for first in 0..track.packets.len() {
                let packet = &joined.packets[place][..];
                let time = at(place as u64);
                place += 1;
                let (sps, record, given) = taken(stream.next(packet, time).unwrap());
                assert_eq!(given, packet, "{first}");
                assert_eq!(record.is_some(), first == 0 && is_made, "{place}");
                if let Some(record) = record {
                    let theirs = ParameterSets::of_record(&track.extra_data);
                    assert_eq!(ParameterSets::of_record(&record), theirs);
                }
                let theirs = Sps::read(ParameterSets::of_record(&track.extra_data).unwrap().sps[0]);
                assert_eq!(Some(sps), theirs);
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
        let (_, record, _) = taken(stream.next(&joined.packets[0], at(0)).unwrap());
        let sets = ParameterSets::of_record(&track.extra_data);
        assert_eq!(ParameterSets::of_record(&record.unwrap()), sets);
        // Without any there is nothing to go by.
        let mut stream = H264Stream::new(&empty, Hardware).unwrap();
        assert!(stream.next(&track.packets[0], at(0)).is_err());
    }

    #[test]
    fn it_is_said_what_is_wrong() {
        let error = |record: &[u8], by| H264Stream::new(record, by).err();
        let small = track!("h264_cropped").extra_data;
        assert_eq!(error(&small, Software), None);
        let expected = Some(H264Error::NotSupported("too small"));
        assert_eq!(error(&small, Hardware), expected);
        let expected = Some(H264Error::Malformed("a record that can't be read"));
        assert_eq!(error(&[], Software), expected);
        let cut_short = record_of(&[vec![0x67, 77, 0, 40]], &[pps(0, 0)]);
        let expected = H264Error::Malformed("a set of parameters that can't be read");
        assert_eq!(
            expected.to_string(),
            "a set of parameters that can't be read"
        );
        assert_eq!(error(&cut_short, Software), Some(expected));
    }

    /// A number, as sets have most of theirs: as many bits after the first 1 as there
    /// are 0s before it.
    fn number(number: u32) -> String {
        let more = (number + 1).ilog2() as usize;
        format!("{:0width$b}", number + 1, width = 2 * more + 1)
    }

    fn unit(head: &[u8], bits: &str) -> Vec<u8> {
        let mut unit = head.to_vec();
        for byte in bits.as_bytes().chunks(8) {
            let bit = |(at, bit): (usize, &u8)| (bit - b'0') << (7 - at);
            unit.push(byte.iter().enumerate().map(bit).sum());
        }
        unit
    }

    /// The `at`th set of a stream whose pictures are of `coded` pixels, without the
    /// `cropped` ones at the right and the bottom.
    fn sps(at: u32, coded: (u32, u32), cropped: (u32, u32), is_full_range: bool) -> Vec<u8> {
        let blocks = [coded.0, coded.1]
            .map(|side| number(side / 16 - 1))
            .concat();
        let crop = [0, cropped.0 / 2, 0, cropped.1 / 2].map(number).concat();
        // They are shown as they are decoded; and no more is said of them than the
        // range.
        let start = [at, 0, 2, 1].map(number).concat() + "0";
        let range = if is_full_range { "1" } else { "0" };
        let bits = format!("{start}{blocks}111{crop}1001101{range}00000001");
        // The profile, what it is limited to, and the largest level.
        unit(&[0x67, 66, 0, 62], &bits)
    }

    /// The `at`th that goes with the `sps`th of the others.
    fn pps(at: u32, sps: u32) -> Vec<u8> {
        unit(&[0x68], &(number(at) + &number(sps) + "1"))
    }

    /// The start of a picture that is decoded by the `pps`th.
    fn slice(pps: u32) -> Vec<u8> {
        unit(&[0x65], &([0, 7, pps].map(number).concat() + "1"))
    }

    fn packet(units: &[Vec<u8>]) -> Vec<u8> {
        let after_its_length =
            |unit: &Vec<u8>| [&(unit.len() as u32).to_be_bytes(), &**unit].concat();
        units.iter().flat_map(after_its_length).collect()
    }

    fn record_of(sps: &[Vec<u8>], pps: &[Vec<u8>]) -> Vec<u8> {
        let sets = ParameterSets {
            sps: sps.iter().map(|set| &**set).collect(),
            pps: pps.iter().map(|set| &**set).collect(),
        };
        sets.to_record(4).unwrap()
    }

    /// The record of a stream with one of each.
    fn record(coded: (u32, u32), cropped: (u32, u32), is_full_range: bool) -> Vec<u8> {
        record_of(&[sps(0, coded, cropped, is_full_range)], &[pps(0, 0)])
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
            let packet = packet(&[sets.sps[0].to_vec(), sets.pps[0].to_vec()]);
            let (sps, record, given) = taken(stream.next(&packet, at(1)).unwrap());
            assert_eq!(Some(sps), Sps::read(sets.sps[0]));
            assert_eq!(record, is_made.then_some(then));
            assert_eq!(given, packet);
        }
    }

    /// One that says how many pictures it holds back, among other things, and nothing of
    /// how large they are.
    #[test]
    fn some_decoders_take_no_other_set_however_little_is_new() {
        let sets = |cropped| {
            let record = record((640, 368), cropped, false);
            let sets = ParameterSets::of_record(&record).unwrap();
            let packet = packet(&[sets.sps[0].to_vec(), sets.pps[0].to_vec()]);
            (record, packet)
        };
        let (first, again) = sets((0, 8));
        let (then, other) = sets((4, 6));
        let mut stream = H264Stream::new(&first, OneSet).unwrap();
        for (time, (packet, expected)) in [
            (&[][..], Some(&first)),
            // It is said again, as each key may.
            (&again, None),
            (&other, Some(&then)),
            (&[], None),
            (&again, Some(&first)),
        ]
        .into_iter()
        .enumerate()
        {
            let (_, record, _) = taken(stream.next(packet, at(time as u64)).unwrap());
            assert_eq!(record.as_ref(), expected, "{time}");
        }
    }

    /// A stream may have several sets at once: a picture says which one it is of.
    #[test]
    fn a_picture_is_of_the_set_that_it_names() {
        let large = |at| sps(at, (640, 368), (0, 8), false);
        let larger = |at| sps(at, (656, 368), (0, 8), false);
        // What the hardware isn't to decode does no harm if nothing is of it.
        let small = sps(0, (32, 32), (0, 0), false);
        let all = [small.clone(), larger(2), large(1)];
        let its = [pps(0, 1), pps(1, 2), pps(3, 1), pps(4, 0)];
        let mut stream = H264Stream::new(&record_of(&all, &its), Hardware).unwrap();
        let of_large = || Some(record_of(&[large(1)], &[pps(0, 1), pps(3, 1)]));
        let of_larger = || Some(record_of(&[larger(2)], &[pps(1, 2)]));
        for (time, (named, set, record)) in [
            (3, large(1), of_large()),
            (0, large(1), None),
            (1, larger(2), of_larger()),
            // None that there is: it is for the decoder to see to.
            (9, larger(2), None),
            (0, large(1), of_large()),
        ]
        .into_iter()
        .enumerate()
        {
            let packet = packet(&[slice(named), slice(4)]);
            let (said, made, given) = taken(stream.next(&packet, at(time as u64)).unwrap());
            assert_eq!(Some(said), Sps::read(&set), "{time}");
            assert_eq!(made, record, "{time}");
            assert_eq!(given, packet, "{time}");
        }
        // One takes the place of what had its number, and goes with what there was.
        let of_other = [sps(1, (640, 384), (0, 24), false), slice(3)];
        let other = packet(&of_other);
        let (said, made, _) = taken(stream.next(&other, at(5)).unwrap());
        assert_eq!(Some(said), Sps::read(&of_other[0]));
        let its = [pps(0, 1), pps(3, 1)];
        assert_eq!(made, Some(record_of(&of_other[..1], &its)));
        let moved = packet(&[pps(3, 2), slice(3)]);
        let (said, made, _) = taken(stream.next(&moved, at(6)).unwrap());
        assert_eq!(Some(said), Sps::read(&larger(2)));
        let its = [pps(1, 2), pps(3, 2)];
        assert_eq!(made, Some(record_of(&[larger(2)], &its)));
        // The decoder has none but that one, though another says the same.
        let alike = packet(&[larger(3), pps(5, 3), slice(5)]);
        let (_, made, _) = taken(stream.next(&alike, at(7)).unwrap());
        assert_eq!(made, Some(record_of(&[larger(3)], &[pps(5, 3)])));
        assert!(stream.next(&packet(&[slice(4)]), at(8)).is_err());
        // Nothing says which it is by now, and the first can't be.
        let mut stream = H264Stream::new(&record_of(&all, &[pps(0, 1)]), Hardware).unwrap();
        assert!(stream.next(&packet(&[slice(1)]), at(0)).is_err());
        // If none can there is nothing to wait for.
        let none = [small.clone(), sps(1, (48, 48), (0, 0), false)];
        assert!(H264Stream::new(&record_of(&none, &[pps(0, 1)]), Hardware).is_err());
    }

    /// Only what has them so: the system crops the others by itself.
    #[test]
    fn what_is_cropped_to_less_than_a_block_isnt_for_the_system_to_crop() {
        let of = |cropped| sps(0, (32, 32), cropped, false);
        let whole = Sps::uncropped(&of((18, 0))).unwrap();
        assert_eq!(Sps::read(&whole).unwrap().visible_rect.width, 32);
        for (cropped, is) in [
            ((0, 0), false),
            ((16, 16), false),
            ((18, 0), true),
            ((0, 18), true),
            ((30, 30), true),
        ] {
            let set = of(cropped);
            let given = if is { &whole } else { &set };
            let file = record_of(std::slice::from_ref(&set), &[pps(0, 0)]);
            let mut stream = H264Stream::new(&file, Software).unwrap();
            // It says so again, and so does what is cut short.
            let of_set = |set: &Vec<u8>| {
                let mut packet = packet(&[vec![6, 1], set.clone(), slice(0)]);
                packet.extend([0, 0, 0, 9, 0x41]);
                packet
            };
            let packet = of_set(&set);
            let (said, made, given_packet) = taken(stream.next(&packet, at(0)).unwrap());
            assert_eq!(Some(said), Sps::read(&set), "{cropped:?}");
            let its = record_of(std::slice::from_ref(given), &[pps(0, 0)]);
            assert_eq!(made, Some(its), "{cropped:?}");
            assert_eq!(given_packet, of_set(given), "{cropped:?}");
            // Midway, for which the decoder that there is will do.
            let mut stream = H264Stream::new(&record((32, 32), (0, 0), false), Software).unwrap();
            stream.next(&[], at(0)).unwrap();
            let packet = of_set(&set);
            let (_, made, given_packet) = taken(stream.next(&packet, at(1)).unwrap());
            assert_eq!(made, None);
            assert_eq!(given_packet, of_set(given), "{cropped:?}");
        }
    }

    /// Lengths of fewer bytes have room for shorter units.
    #[test]
    fn a_set_keeps_its_place_whatever_its_length_is_written_in() {
        let set = sps(0, (32, 32), (18, 0), false);
        let whole = Sps::uncropped(&set).unwrap();
        for length_bytes in 1..=4 {
            let of = |unit: &[u8]| {
                let length = (unit.len() as u32).to_be_bytes();
                [&length[4 - length_bytes..], unit].concat()
            };
            let packet = [of(&set), of(&slice(0))].concat();
            let expected = [of(&whole), of(&slice(0))].concat();
            assert_eq!(uncropped(&packet, length_bytes), Some(expected));
        }
        // What is after it moves by two bits, and has to be escaped then.
        let longer = [&set[..], &[0x40, 0, 0].repeat(70)].concat();
        let length = Sps::uncropped(&longer).unwrap().len();
        assert!(longer.len() < 256 && length > 255, "{length}");
        let of = |length: &[u8]| [length, &longer].concat();
        let length = longer.len() as u8;
        assert_eq!(uncropped(&of(&[length]), 1), None);
        assert!(uncropped(&of(&[0, length]), 2).is_some());
    }

    /// Whoever writes a page could have a process keep any number of them.
    #[test]
    fn there_is_an_end_to_the_sets_that_are_kept() {
        let first = record((640, 368), (0, 8), false);
        let mut stream = H264Stream::new(&first, Hardware).unwrap();
        let long = |at| [&pps(at, 0)[..], &[0x55; 1 << 14]].concat();
        // The same one, as often as it likes.
        for time in 0..8 {
            let packet = packet(&[long(1), slice(0)]);
            stream.next(&packet, at(time)).unwrap();
        }
        for number in 2..4 {
            stream
                .next(&packet(&[long(number), slice(0)]), at(9))
                .unwrap();
        }
        assert!(stream.next(&packet(&[long(4), slice(0)]), at(9)).is_err());
    }

    /// Midway too.
    #[test]
    fn a_packet_may_say_what_is_not_to_be_decoded() {
        let moving = moving();
        let mut stream = stream(&moving);
        stream.next(&moving.packets[0], at(0)).unwrap();
        let small = [sps(0, (32, 32), (0, 0), false), slice(0)];
        let small = packet(&small);
        let refused = stream.next(&small, at(1));
        assert_eq!(refused, Err(H264Error::NotSupported("too small")));
    }

    /// The decoder is told all anew, of what the stream had last; and what comes after its
    /// next key is made from others of before that.
    #[test]
    fn it_can_start_anywhere_else() {
        let first = record((640, 368), (0, 8), false);
        let mut stream = H264Stream::new(&first, Hardware).unwrap();
        let (_, made, _) = taken(stream.next(&packet(&[slice(0)]), at(0)).unwrap());
        assert!(made.is_some());
        let then = [sps(0, (656, 368), (0, 8), false), pps(0, 0)];
        stream.next(&packet(&then), at(5)).unwrap();
        let (_, made, _) = taken(stream.next(&packet(&[slice(0)]), at(1)).unwrap());
        assert_eq!(made, None);
        stream.restart();
        let (said, made, _) = taken(stream.next(&packet(&[slice(0)]), at(9)).unwrap());
        assert_eq!(Some(said), Sps::read(&then[0]));
        assert_eq!(made, Some(record_of(&then[..1], &then[1..])));
        assert_eq!(stream.next(&packet(&[slice(0)]), at(8)), Ok(H264Step::Skip));
    }
}
