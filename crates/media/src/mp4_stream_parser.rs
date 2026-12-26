//! MP4 that a page gives piece by piece, in fragments (MSE's "ISO BMFF Byte Stream
//! Format"; Chromium's `media::mp4::MP4StreamParser`).
//!
//! What is in it comes out the same however it was cut into pieces.

use protocol::audio::MAX_CHANNELS;

use crate::audio::{AudioCodec, AudioConfig};
use crate::fields::Fields;
use crate::mp4_box::BoxHeader;
use crate::mp4_samples::{Defaults, Fragment, Sample};
use crate::mp4_track::{Description, InFragments, Movie, Track};
use crate::packet_times::MICROSECONDS;
use crate::stream_parser::{ByteQueue, CodedFrame, InitSegment, Parsed, StreamParser, TrackKind};
use crate::video::{VideoCodec, VideoConfig};
use crate::{Error, aac, h264};

/// The boxes that aren't in another one. That something else comes is how one
/// knows that this is no MP4.
const OF_ITS_OWN: [&[u8; 4]; 17] = [
    b"ftyp", b"pdin", b"bloc", b"moov", b"moof", b"mfra", b"mdat", b"free", b"skip", b"meta",
    b"meco", b"styp", b"sidx", b"ssix", b"prft", b"uuid", b"emsg",
];

pub(crate) struct Mp4StreamParser {
    /// What the page says of AAC: it has an upper half, whether that is said in the
    /// file or not.
    has_sbr: bool,
    pushed: ByteQueue,
    /// Where the next box starts that isn't in another one.
    next_box: u64,
    tracks: Fragmented,
    /// What is left of a fragment, in the order in which it comes.
    samples: std::vec::IntoIter<(TrackKind, Sample)>,
    in_segment: bool,
}

/// What the fragments are of: nothing until that is known.
#[derive(Default)]
struct Fragmented {
    sound: Option<FragmentedTrack>,
    pictures: Option<FragmentedTrack>,
}

/// One whose samples come in fragments.
struct FragmentedTrack {
    id: u32,
    defaults: Defaults,
    timescale: u32,
    /// How much later than its samples say they are played, in ticks.
    offset: i64,
    /// What there is for the decoder, of a codec whose pictures say better than the
    /// file whether they are made from others.
    record: Option<Box<[u8]>>,
}

impl Mp4StreamParser {
    pub(crate) fn new(has_sbr: bool) -> Self {
        Self {
            has_sbr,
            pushed: ByteQueue::default(),
            next_box: 0,
            tracks: Fragmented::default(),
            samples: Vec::new().into_iter(),
            in_segment: false,
        }
    }

    /// The box at `next_box`, and where it ends; none until enough of it has come.
    fn header(&self) -> Result<Option<(BoxHeader, u64)>, Error> {
        let data = self.pushed.rest(self.next_box);
        let mut fields = Fields(data);
        let (Some(len), Some(kind)) = (fields.u32(), fields.array()) else {
            return Ok(None);
        };
        if !OF_ITS_OWN.contains(&&kind) {
            return Err(Error::Malformed);
        }
        let header = BoxHeader::parse(data, self.next_box);
        if header.is_none() && len == 1 && data.len() < BoxHeader::LEN {
            return Ok(None);
        }
        // One that goes on to the end of the file has none here.
        let header = header.and_then(|header| Some((header, header.end?)));
        header.map(Some).ok_or(Error::Malformed)
    }

    /// Goes over the boxes until `next_box` is at `place` or after it; not if they
    /// haven't come that far.
    fn walk_to(&mut self, place: u64) -> Result<bool, Error> {
        while self.next_box < place {
            let Some((_, end)) = self.header()? else {
                return Ok(false);
            };
            self.next_box = end;
        }
        Ok(true)
    }
}

impl StreamParser for Mp4StreamParser {
    fn push(&mut self, data: Vec<u8>) {
        self.pushed.push(data);
    }

    fn reset(&mut self) {
        self.pushed = ByteQueue::default();
        self.next_box = 0;
        self.samples = Vec::new().into_iter();
        self.in_segment = false;
    }

    fn is_in_segment(&self) -> bool {
        self.in_segment
    }

    fn next(&mut self) -> Result<Option<Parsed>, Error> {
        loop {
            if let Some((kind, sample)) = self.samples.as_slice().first().copied() {
                let end = sample.byte.saturating_add(sample.size.into());
                if !self.walk_to(end)? {
                    self.pushed.skip_to(sample.byte.min(self.next_box));
                    return Ok(None);
                }
                if !self.pushed.has_kept(sample.byte) {
                    return Err(Error::Malformed);
                }
                self.pushed.skip_to(sample.byte);
                let Some(data) = self.pushed.part(sample.byte, end) else {
                    return Ok(None);
                };
                let data = data.into();
                self.samples.next();
                if let Some(frame) = self.tracks.frame(kind, sample, data) {
                    return Ok(Some(Parsed::Frame(kind, frame)));
                }
                continue;
            }
            self.pushed.skip_to(self.next_box);
            if self.in_segment {
                // It ends where the box does that the last of it is in.
                if self.pushed.end() < self.next_box {
                    return Ok(None);
                }
                self.in_segment = false;
                return Ok(Some(Parsed::SegmentEnd));
            }
            let Some((header, end)) = self.header()? else {
                return Ok(None);
            };
            if matches!(&header.kind, b"moov" | b"moof") {
                // It is of use only as a whole.
                let Some(inner) = self.pushed.part(header.body, end) else {
                    return Ok(None);
                };
                if &header.kind == b"moov" {
                    let movie = Movie::read(inner).ok_or(Error::Malformed)?;
                    let (init, tracks) = Fragmented::of(&movie, self.has_sbr)?;
                    (self.tracks, self.next_box) = (tracks, end);
                    return Ok(Some(Parsed::Init(init)));
                }
                self.samples = self.tracks.samples(inner, self.next_box)?.into_iter();
                self.in_segment = true;
            }
            self.next_box = end;
            self.pushed.skip_to(end);
        }
    }
}

impl Fragmented {
    /// The tracks of `movie`. All that it has of sound or pictures has to be such as
    /// can be played, and to go on in fragments.
    fn of(movie: &Movie, has_sbr: bool) -> Result<(InitSegment, Self), Error> {
        let tracks = movie.in_fragments().ok_or(Error::NotSupported)?;
        let InFragments { sound, pictures } = tracks;
        let audio = sound.as_ref().map(|(_, description)| {
            let config = audio_config(description, has_sbr);
            config.ok_or(Error::NotSupported)
        });
        let init = InitSegment {
            audio: audio.transpose()?,
            video: pictures.as_ref().map(|(_, config)| VideoConfig {
                is_pushed: true,
                ..config.clone()
            }),
            duration: movie.duration(),
        };
        if init.audio.is_none() && init.video.is_none() {
            return Err(Error::NotSupported);
        }
        let of_pictures = |(track, config): (Track, _)| FragmentedTrack::of(&track, Some(config));
        let tracks = Self {
            sound: sound.and_then(|(track, _)| FragmentedTrack::of(&track, None)),
            pictures: pictures.and_then(of_pictures),
        };
        Ok((init, tracks))
    }

    /// The samples that `moof`, which starts at `place`, is the index of.
    fn samples(&self, moof: &[u8], place: u64) -> Result<Vec<(TrackKind, Sample)>, Error> {
        if self.sound.is_none() && self.pictures.is_none() {
            // Nobody knows what it is of.
            return Err(Error::Malformed);
        }
        let mut samples = Vec::new();
        for (kind, track) in [
            (TrackKind::Sound, &self.sound),
            (TrackKind::Pictures, &self.pictures),
        ] {
            if let Some(track) = track {
                let fragment = Fragment::pushed(moof, place, track.id, track.defaults);
                let of_track = fragment.ok_or(Error::Malformed)?.samples.into_iter();
                let of_track = of_track.filter(|sample| sample.size != 0);
                samples.extend(of_track.map(|sample| (kind, sample)));
            }
        }
        samples.sort_by_key(|(_, sample)| sample.byte);
        Ok(samples)
    }

    fn frame(&self, kind: TrackKind, sample: Sample, data: Box<[u8]>) -> Option<CodedFrame> {
        let track = match kind {
            TrackKind::Sound => &self.sound,
            TrackKind::Pictures => &self.pictures,
        };
        let track = track.as_ref()?;
        let is_key = match (kind, &track.record) {
            (TrackKind::Sound, _) => true,
            // Some files say of all of them that they are.
            (_, Some(record)) => h264::is_key(record, &data).unwrap_or(sample.is_key),
            (_, None) => sample.is_key,
        };
        let dts = i128::from(sample.start);
        let start = dts
            .saturating_add(sample.offset.into())
            .saturating_add(track.offset.into());
        let pts = track.time(start);
        // The next one starts just there, however a tick is rounded.
        let end = track.time(start.saturating_add(sample.ticks.into()));
        Some(CodedFrame {
            data,
            pts,
            dts: track.time(dts),
            duration: end.saturating_sub(pts),
            skip_start: 0,
            skip_end: 0,
            is_key,
            is_len_guessed: false,
        })
    }
}

impl FragmentedTrack {
    /// `config` is of its pictures.
    fn of(track: &Track, config: Option<VideoConfig>) -> Option<Self> {
        let record = config.filter(|config| config.codec == VideoCodec::H264);
        Some(Self {
            id: track.id,
            defaults: track.fragments?,
            timescale: track.timescale,
            offset: track.offset(),
            record: record.map(|config| config.extra_data),
        })
    }

    /// The whole microseconds that there are between 0 and `ticks`, before it as after it:
    /// what a page says is cut like that, too, and is to go with this.
    fn time(&self, ticks: i128) -> i64 {
        let micros = ticks.saturating_mul(MICROSECONDS.into());
        let micros = micros.checked_div(self.timescale.into());
        i64::try_from(micros.unwrap_or(0)).unwrap_or(if ticks < 0 { i64::MIN } else { i64::MAX })
    }
}

/// What a decoder has to know of the sound, before there is any; none if it can't
/// be known.
fn audio_config(description: &Description, has_sbr: bool) -> Option<AudioConfig> {
    let (sample_rate, channels) = match description.codec {
        AudioCodec::Aac => aac::form(&description.extra_data, has_sbr),
        // Its frames would say it better, but there is none yet.
        AudioCodec::Mp3 => Some(description.said),
        _ => description.form,
    }?;
    let is_one = sample_rate != 0 && (1..=MAX_CHANNELS).contains(&channels);
    is_one.then(|| AudioConfig {
        codec: description.codec,
        sample_rate,
        channels,
        extra_data: description.extra_data.clone(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::ops::Range;
    use std::path::Path;
    use std::sync::Arc;

    use super::*;
    use crate::{DataSource, Jumps, Packet, ReadError, Tracks};

    /// Pictures and sound of two seconds, and sound of five, in fragments of one.
    const BOTH: &str = "pictures-fragments.mp4";
    const SOUND: &str = "chirp-fragments.m4a";

    pub(crate) fn file(name: &str) -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
        std::fs::read(path.join(name)).unwrap()
    }

    pub(crate) struct Whole(pub(crate) Vec<u8>);

    impl DataSource for Whole {
        fn read(&self, position: u64, buffer: &mut [u8]) -> Result<usize, ReadError> {
            let rest = self.0.get(position as usize..).unwrap_or_default();
            let len = rest.len().min(buffer.len());
            buffer[..len].copy_from_slice(&rest[..len]);
            Ok(len)
        }

        fn available(&self, position: u64) -> u64 {
            (self.0.len() as u64).saturating_sub(position)
        }

        fn byte_len(&self) -> Option<u64> {
            Some(self.0.len() as u64)
        }

        fn can_jump(&self) -> Jumps {
            Jumps::Yes
        }

        fn interrupt(&self, _: bool) {}

        fn abort(&self) {}
    }

    /// What `parser` makes of `data`, pushed so many bytes at a time: each with how
    /// many were there by then, and what is wrong if anything is.
    pub(crate) fn push(
        parser: &mut dyn StreamParser,
        data: &[u8],
        piece: usize,
    ) -> (Vec<(Parsed, usize)>, Option<Error>) {
        let (mut all, mut pushed) = (Vec::new(), 0);
        for piece in data.chunks(piece) {
            pushed += piece.len();
            parser.push(piece.to_vec());
            loop {
                match parser.next() {
                    Ok(Some(one)) => all.push((one, pushed)),
                    Ok(None) => break,
                    Err(error) => return (all, Some(error)),
                }
            }
        }
        (all, None)
    }

    /// As many bytes as end in the middle of anything, and all at once.
    pub(crate) const PIECES: [usize; 6] = [1, 2, 7, 100, 1_000, usize::MAX];

    /// The same, without how many there were, which it doesn't matter for.
    fn parsed(data: &[u8]) -> (Vec<Parsed>, Option<Error>) {
        let mut found = PIECES.map(|piece| {
            let (all, error) = push(&mut Mp4StreamParser::new(false), data, piece);
            let all: Vec<_> = all.into_iter().map(|(one, _)| one).collect();
            (all, error)
        });
        assert!(found.iter().all(|one| *one == found[0]));
        std::mem::take(&mut found[0])
    }

    /// The same, of what nothing is wrong with.
    fn all_of(data: &[u8]) -> Vec<Parsed> {
        let (all, error) = parsed(data);
        assert_eq!(error, None);
        all
    }

    /// Where the box is that `path` leads to, which is the first of its kind.
    pub(crate) fn place(file: &[u8], path: &[&[u8; 4]]) -> Range<usize> {
        let (mut start, mut end) = (0, file.len());
        for (depth, name) in path.iter().enumerate() {
            start += if depth > 0 { 8 } else { 0 };
            while file[start + 4..start + 8] != **name {
                start += len_at(file, start);
                assert!(start < end, "{path:?}");
            }
            end = start + len_at(file, start);
        }
        start..end
    }

    fn len_at(file: &[u8], at: usize) -> usize {
        u32::from_be_bytes(file[at..at + 4].try_into().unwrap()) as usize
    }

    /// `file` with other bytes `at` bytes after the start of that box.
    pub(crate) fn changed(file: &[u8], path: &[&[u8; 4]], at: usize, to: &[u8]) -> Vec<u8> {
        let mut file = file.to_vec();
        let start = place(&file, path).start + at;
        file[start..start + to.len()].copy_from_slice(to);
        file
    }

    /// It has something else instead of the box, that nobody knows.
    fn without(file: &[u8], path: &[&[u8; 4]]) -> Vec<u8> {
        changed(file, path, 4, b"free")
    }

    /// `file` with `more` as the last that is in that box.
    fn added(file: &[u8], path: &[&[u8; 4]], more: &[u8]) -> Vec<u8> {
        let end = place(file, path).end;
        let mut added = file.to_vec();
        for depth in 1..=path.len() {
            let len = place(file, &path[..depth]).len() + more.len();
            added = changed(&added, &path[..depth], 0, &(len as u32).to_be_bytes());
        }
        added.splice(end..end, more.iter().copied());
        added
    }

    /// `file`, whose first fragment says where in a file it is; that is right.
    fn in_a_file(file: &[u8]) -> Vec<u8> {
        let tfhd = [b"moof", b"traf", b"tfhd"];
        let start = place(file, &[b"moof"]).start as u64 + 8;
        let was = &file[place(file, &tfhd)][16..];
        let said = [&[0, 2, 0, 0x39, 0, 0, 0, 1], &start.to_be_bytes(), was].concat();
        changed(&added(file, &tfhd, &[0; 8]), &tfhd, 8, &said)
    }

    fn of_kind(name: &[u8; 4], inner: &[u8]) -> Vec<u8> {
        let len = inner.len() as u32 + 8;
        [&len.to_be_bytes()[..], name, inner].concat()
    }

    /// Where the description of a track's samples starts, after its `stsd`.
    const ENTRY: usize = 16;
    const STSD: [&[u8; 4]; 6] = [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd"];

    /// However it is cut.
    #[test]
    fn it_is_what_the_file_is() {
        // How many frames later than 0 the sound is decoded that is played then, and
        // how much there is of it.
        for (name, early, len) in [(BOTH, 1, 45 * 1_024), (SOUND, 0, 111_274)] {
            let file = file(name);
            let source = Arc::new(Whole(file.clone()));
            let mut demuxer = crate::open(source, Tracks::SoundAndPictures).unwrap();
            let mut parsed = all_of(&file).into_iter();
            let Some(Parsed::Init(init)) = parsed.next() else {
                panic!("{name}");
            };
            let audio = &demuxer.audio().unwrap().config;
            assert_eq!(init.audio.as_ref(), Some(audio), "{name}");
            let video = demuxer.video().map(|video| VideoConfig {
                is_pushed: true,
                ..video.clone()
            });
            assert_eq!(init.video, video, "{name}");
            assert_eq!(init.duration, None, "{name}");

            let (mut sounds, mut pictures, mut segments) = (0, 0, 0);
            for one in parsed {
                let (kind, frame) = match one {
                    Parsed::Init(_) => panic!("{name}"),
                    Parsed::SegmentEnd => {
                        segments += 1;
                        continue;
                    }
                    Parsed::Frame(kind, frame) => (kind, frame),
                };
                let time = |at: i64, clock: i64| at * 1_000_000 / clock;
                match demuxer.next_packet().unwrap().unwrap() {
                    Packet::Audio(packet) => {
                        assert_eq!(kind, TrackKind::Sound);
                        let at = |number: i64| time((number * 1_024).min(len), 22_050);
                        let expected = CodedFrame {
                            data: packet.data,
                            pts: at(sounds - early),
                            dts: at(sounds),
                            duration: at(sounds - early + 1) - at(sounds - early),
                            skip_start: 0,
                            skip_end: 0,
                            is_key: true,
                            is_len_guessed: false,
                        };
                        assert!(frame == expected, "{name}, sound {sounds}");
                        sounds += 1;
                    }
                    Packet::Video(packet) => {
                        assert_eq!(kind, TrackKind::Pictures);
                        let expected = CodedFrame {
                            data: packet.data,
                            pts: packet.time.unwrap().as_micros() as i64,
                            dts: time(pictures, 24),
                            duration: packet.duration.as_micros() as i64,
                            skip_start: 0,
                            skip_end: 0,
                            is_key: packet.is_key,
                            is_len_guessed: false,
                        };
                        assert!(frame == expected, "{name}, picture {pictures}");
                        pictures += 1;
                    }
                    Packet::AudioConfig(_) | Packet::VideoConfig(_) => panic!("a file has none"),
                }
            }
            assert!(demuxer.next_packet().unwrap().is_none(), "{name}");
            let moofs = file.windows(4).filter(|part| part == b"moof").count();
            assert_eq!(segments, moofs, "{name}");
        }
    }

    #[test]
    fn each_comes_as_soon_as_it_is_there() {
        // What is after the last frame in its box belongs to it, too.
        let file = added(&file(BOTH), &[b"mdat"], &[0; 9]);
        let (all, _) = push(&mut Mp4StreamParser::new(false), &file, 1);
        let (moof, mdat) = (place(&file, &[b"moof"]), place(&file, &[b"mdat"]));
        let mut ends = Vec::new();
        for (one, end) in all {
            match one {
                Parsed::Init(_) => assert_eq!(end, moof.start),
                Parsed::Frame(_, frame) => {
                    assert!(file[..end].ends_with(&frame.data), "{end}");
                }
                Parsed::SegmentEnd => ends.push(end),
            }
        }
        assert_eq!(ends[0], mdat.end);

        let mut parser = Mp4StreamParser::new(false);
        let mut from = 0;
        for (to, is) in [
            (moof.end - 1, false),
            (moof.end, true),
            (mdat.end - 1, true),
            (mdat.end, false),
        ] {
            push(&mut parser, &file[from..to], usize::MAX);
            assert_eq!(parser.is_in_segment(), is, "{to}");
            from = to;
        }
    }

    #[test]
    fn what_nobody_needs_is_not_kept() {
        let (both, sound) = (file(BOTH), file(SOUND));
        let start = place(&sound, &[b"moof"]).start;
        let free = of_kind(b"free", &[0; 10_000]);
        let trun = [b"moof", b"traf", b"trun"];
        let to = len_at(&sound, place(&sound, &trun).start + 16) + free.len();
        let between = changed(&sound, &trun, 16, &(to as u32).to_be_bytes());
        let mdat = place(&sound, &[b"mdat"]).start;
        let between = [&between[..mdat], &free, &between[mdat..]].concat();
        for (what, file) in [
            ("all of it", sound.clone()),
            (
                "another box",
                [&sound[..start], &free, &sound[start..]].concat(),
            ),
            ("a box between an index and its samples", between),
            ("after its samples", added(&sound, &[b"mdat"], &free)),
            (
                "another track's samples, which are first",
                changed(&both, &[b"moof", b"traf", b"tfhd"], 12, &[0, 0, 0, 9]),
            ),
        ] {
            let first = place(&file, &[b"moov"]).end;
            let mut parser = Mp4StreamParser::new(false);
            push(&mut parser, &file[..first], usize::MAX);
            let end = place(&file, &[b"mdat"]).end;
            for pushed in (first..end).step_by(10) {
                push(&mut parser, &file[pushed..pushed + 10], usize::MAX);
                // As long as the longest there is: a sample, or an index of them.
                let kept = pushed as u64 + 10 - 480;
                assert!(!parser.pushed.has_kept(kept), "{what}, {pushed}");
            }
        }
    }

    /// Whatever is wrong is so however it is cut, and takes nothing down.
    #[test]
    fn what_is_broken_is_the_same_too() {
        let mut random = 1_u32;
        let mut random = |below: usize| {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (random >> 8) as usize % below
        };
        let mut errors = 0;
        for name in [BOTH, SOUND] {
            let whole = file(name);
            let places: Vec<_> = [&b"moov"[..], b"moof", b"mdat"]
                .iter()
                .flat_map(|name| {
                    let at = move |(at, part): (usize, &[u8])| (part == *name).then(|| at - 4);
                    whole.windows(4).enumerate().filter_map(at)
                })
                .collect();
            for _ in 0..500 {
                let mut file = whole.clone();
                for _ in 0..=random(3) {
                    let at = places[random(places.len())] + random(300);
                    file[at] = [0, 1, 0xff, random(256) as u8][random(4)];
                }
                let [one, other] = [97, usize::MAX].map(|piece| {
                    let (all, error) = push(&mut Mp4StreamParser::new(false), &file, piece);
                    let all: Vec<_> = all.into_iter().map(|(one, _)| one).collect();
                    (all, error)
                });
                assert!(one == other);
                errors += u32::from(one.1.is_some());
            }
        }
        assert!((100..900).contains(&errors), "{errors}");
    }

    /// Nobody does so, but it would come out otherwise by how it is cut.
    #[test]
    fn a_sample_may_go_on_in_the_next_box() {
        let mut file = file(SOUND);
        let expected = all_of(&file).len();
        let mdat = place(&file, &[b"mdat"]);
        let cut = mdat.start + 100;
        file[cut + 4..cut + 8].copy_from_slice(b"mdat");
        for (at, end) in [(mdat.start, cut), (cut, mdat.end)] {
            let len = (end - at) as u32;
            file[at..at + 4].copy_from_slice(&len.to_be_bytes());
        }
        assert_eq!(all_of(&file).len(), expected);
    }

    #[test]
    fn what_is_not_as_it_should_be_is_told() {
        use Error::{Malformed, NotSupported};

        let (both, sound) = (file(BOTH), file(SOUND));
        let after = |more: &[u8]| [&both, more].concat();
        let moov = place(&both, &[b"moov"]);
        let no_moov = [&both[..moov.start], &both[moov.end..]].concat();
        let traf = |name: &'static [u8; 4]| [b"moof", b"traf", name];
        let hdlr = [b"moov", b"trak", b"mdia", b"hdlr"];
        // What is wrong, and how many come before that.
        let all = all_of(&both).len();
        for (what, file, count, expected) in [
            (
                "no box of a file",
                after(&of_kind(b"trak", &[])),
                all,
                Malformed,
            ),
            ("its first bytes", after(&[0xff; 8]), all, Malformed),
            ("too short", after(b"\0\0\0\x07free"), all, Malformed),
            ("without an end", after(b"\0\0\0\0mdat"), all, Malformed),
            (
                "too short, with a long length",
                after(b"\0\0\0\x01free\0\0\0\0\0\0\0\x0f"),
                all,
                Malformed,
            ),
            ("nobody knows of what", no_moov, 0, Malformed),
            (
                "no movie",
                without(&both, &[b"moov", b"mvhd"]),
                0,
                Malformed,
            ),
            (
                "not in fragments",
                without(&both, &[b"moov", b"mvex"]),
                0,
                NotSupported,
            ),
            (
                "one that isn't",
                without(&both, &[b"moov", b"mvex", b"trex"]),
                0,
                NotSupported,
            ),
            (
                "sound that isn't",
                without(&sound, &[b"moov", b"mvex", b"trex"]),
                0,
                NotSupported,
            ),
            (
                "other pictures",
                changed(&both, &STSD, ENTRY + 4, b"mp4v"),
                0,
                NotSupported,
            ),
            (
                "other sound",
                changed(&sound, &STSD, ENTRY + 4, b"ac-3"),
                0,
                NotSupported,
            ),
            (
                "nothing to play",
                changed(&sound, &hdlr, 16, b"text"),
                0,
                NotSupported,
            ),
            (
                "it doesn't say when",
                without(&both, &traf(b"tfdt")),
                1,
                Malformed,
            ),
            (
                "it doesn't say of what",
                without(&both, &traf(b"tfhd")),
                1,
                Malformed,
            ),
            ("it says where in a file", in_a_file(&sound), 1, Malformed),
            (
                "more samples than it has",
                changed(&both, &traf(b"trun"), 15, &[0x19]),
                1,
                Malformed,
            ),
            // Which is over by then.
            (
                "samples in its index",
                changed(&both, &traf(b"trun"), 16, &455_u32.to_be_bytes()),
                1,
                Malformed,
            ),
        ] {
            let (all, error) = parsed(&file);
            assert_eq!((all.len(), error), (count, Some(expected)), "{what}");
        }
    }

    #[test]
    fn what_else_there_is_does_not_matter() {
        let both = file(BOTH);
        let expected = all_of(&both);
        let start = place(&both, &[b"moof"]).start;
        let long = b"\0\0\0\x01uuid\0\0\0\0\0\0\0\x14four";
        for name in OF_ITS_OWN {
            if ![b"moov", b"moof"].contains(&name) {
                let other = [&of_kind(name, &[7; 30])[..], long].concat();
                let file = [&both[..start], &other, &both[start..]].concat();
                assert!(all_of(&file) == expected, "{name:?}");
            }
        }
        // Another track's samples, of which nobody was told.
        let file = changed(&both, &[b"moof", b"traf", b"tfhd"], 12, &[0, 0, 0, 9]);
        let is_there = |(at, one): &(usize, Parsed)| {
            *at > 24 || !matches!(one, Parsed::Frame(TrackKind::Pictures, _))
        };
        let expected: Vec<_> = expected.into_iter().enumerate().filter(is_there).collect();
        assert_eq!(expected.len(), 1 + 24 + 45 + 2);
        assert!(all_of(&file).iter().eq(expected.iter().map(|(_, one)| one)));
    }

    /// It is known of the sound that all of it can be started with, and what has no
    /// bytes is nothing.
    #[test]
    fn what_is_said_of_the_samples_of_sound() {
        let sound = file(SOUND);
        let mut expected = all_of(&sound);
        let flags = [
            &[b"moof", b"traf", b"tfhd"][..],
            &[b"moof", b"traf", b"trun"],
        ];
        let file = changed(&sound, flags[0], 24, &[1, 1, 0, 0]);
        assert!(all_of(&file) == expected);
        let last = place(&sound, flags[1]).len() - 4;
        let file = changed(&sound, flags[1], last, &[0; 4]);
        expected.remove(22);
        assert!(all_of(&file) == expected);
    }

    /// The first edit may be that there is nothing for some time.
    #[test]
    fn pictures_may_be_shown_later() {
        let both = file(BOTH);
        let elst = [b"moov", b"trak", b"edts", b"elst"];
        let clock = place(&both, &[b"moov", b"mvhd"]).start + 20;
        let half = (len_at(&both, clock) / 2) as u32;
        let edits = [2, half, u32::MAX, 1 << 16, 0, 1_024, 1 << 16];
        let edits: Vec<_> = edits.into_iter().flat_map(u32::to_be_bytes).collect();
        let later = changed(&added(&both, &elst, &[0; 12]), &elst, 12, &edits);
        for (was, one) in all_of(&both).into_iter().zip(all_of(&later)) {
            let is_same = match (was, &one) {
                (Parsed::Frame(TrackKind::Pictures, was), Parsed::Frame(_, one)) => {
                    let pts = was.pts + 500_000;
                    *one == CodedFrame { pts, ..was }
                }
                (was, one) => was == *one,
            };
            assert!(is_same);
        }
    }

    #[test]
    fn the_first_sound_is_played() {
        let sound = file(SOUND);
        let expected = all_of(&sound);
        let trak = sound[place(&sound, &[b"moov", b"trak"])].to_vec();
        let trex = sound[place(&sound, &[b"moov", b"mvex", b"trex"])].to_vec();
        let trak = changed(&trak, &[b"trak", b"tkhd"], 23, &[2]);
        let trex = changed(&trex, &[b"trex"], 15, &[2]);
        let with = |trak: &[u8]| {
            let file = added(&sound, &[b"moov"], trak);
            parsed(&added(&file, &[b"moov", b"mvex"], &trex))
        };
        assert!(with(&trak) == (expected.clone(), None));
        // All of it has to be such as can be played, but not what isn't sound.
        let other = changed(&trak, &STSD[1..], ENTRY + 4, b"ac-3");
        assert!(with(&other) == (Vec::new(), Some(Error::NotSupported)));
        let text = changed(&other, &[b"trak", b"mdia", b"hdlr"], 16, b"text");
        assert!(with(&text) == (expected.clone(), None));

        // Some don't have what there is nothing to say of, or say it wrongly.
        let stbl = &STSD[..5];
        let no_sizes = without(&sound, &[stbl, &[b"stsz"]].concat());
        assert!(all_of(&no_sizes) == expected);
        let wrong = changed(&sound, &[b"moov", b"mvex", b"trex"], 19, &[2]);
        assert!(all_of(&wrong) == expected);
    }

    #[test]
    fn only_its_type_may_say_all_of_the_sound() {
        let file = file(SOUND);
        for (has_sbr, expected) in [(false, (22_050, 1)), (true, (44_100, 2))] {
            let (all, _) = push(&mut Mp4StreamParser::new(has_sbr), &file, usize::MAX);
            let (Parsed::Init(init), _) = &all[0] else {
                panic!("{has_sbr}");
            };
            let config = init.audio.as_ref().unwrap();
            assert_eq!((config.sample_rate, config.channels), expected);
        }
    }

    #[test]
    fn mp3_is_as_its_track_says() {
        let mp3 = changed(&file(SOUND), &STSD, ENTRY + 4, b".mp3");
        for (at, to, expected) in [
            (0, &[][..], Some((22_050, 1))),
            (8 + 16, &[0, 2], Some((22_050, 2))),
            (8 + 24, &[0xbb, 0x80], Some((48_000, 1))),
            (8 + 24, &[0, 0], None),
            (8 + 16, &[1, 0], None),
        ] {
            let (all, error) = parsed(&changed(&mp3, &STSD, ENTRY + at, to));
            let found = all.first().map(|one| match one {
                Parsed::Init(init) => init.audio.clone().unwrap(),
                other => panic!("{other:?}"),
            });
            let expected = expected.map(|(sample_rate, channels)| AudioConfig {
                codec: AudioCodec::Mp3,
                sample_rate,
                channels,
                extra_data: Box::default(),
            });
            assert_eq!(found, expected);
            assert_eq!(error.is_none(), expected.is_some());
        }
    }

    #[test]
    fn how_long_it_is_may_be_said() {
        let sound = file(SOUND);
        // By a clock of 22,050 a second.
        let len = |movie: u32, fragments: &[&[u8]]| {
            let file = changed(&sound, &[b"moov", b"mvhd"], 24, &movie.to_be_bytes());
            let mehd = of_kind(b"mehd", &fragments.concat());
            let file = if fragments.is_empty() {
                file
            } else {
                added(&file, &[b"moov", b"mvex"], &mehd)
            };
            match all_of(&file).swap_remove(0) {
                Parsed::Init(init) => init.duration.map(|len| len.as_micros()),
                other => panic!("{other:?}"),
            }
        };
        let second = 22_050_u32.to_be_bytes();
        assert_eq!(len(0, &[]), None);
        assert_eq!(len(33_075, &[]), Some(1_500_000));
        assert_eq!(len(u32::MAX, &[]), None);
        assert_eq!(len(u32::MAX - 1, &[]), Some(194_783_097_233));
        assert_eq!(len(33_075, &[&[0; 4], &second]), Some(1_000_000));
        assert_eq!(len(33_075, &[&[0; 8]]), Some(1_500_000));
        assert_eq!(
            len(0, &[&[1, 0, 0, 0, 0, 0, 0, 0], &second]),
            Some(1_000_000)
        );
        let file = changed(&sound, &[b"moov", b"mvhd"], 20, &[0, 0, 0, 0, 0, 0, 0, 9]);
        let Parsed::Init(init) = &all_of(&file)[0] else {
            panic!();
        };
        assert_eq!(init.duration, None);
    }

    /// Some files say of all of them that they are made from no other, or of too
    /// few.
    #[test]
    fn whether_a_picture_is_a_key_shows_in_it() {
        let file = file(BOTH);
        let (all, _) = push(&mut Mp4StreamParser::new(false), &file, 1);
        let is_key = |file: &[u8], number: usize| match &all_of(file)[1 + number] {
            Parsed::Frame(TrackKind::Pictures, frame) => frame.is_key,
            other => panic!("{other:?}"),
        };
        for (number, was) in [(0, true), (1, false)] {
            assert_eq!(is_key(&file, number), was);
            let (Parsed::Frame(_, frame), end) = &all[1 + number] else {
                panic!("{number}");
            };
            // Its slices are the last that is in it, each after its length.
            let (mut at, mut slices) = (0, Vec::new());
            while at < frame.data.len() {
                if matches!(frame.data[at + 4] & 0x1f, 1 | 5) {
                    slices.push(end - frame.data.len() + at + 4);
                }
                at += 4 + len_at(&frame.data, at);
            }
            // What is no slice says nothing of it.
            for (unit, is) in [(0x65, true), (0x61, false), (0x6c, was)] {
                let mut file = file.clone();
                for at in &slices {
                    file[*at] = unit;
                }
                assert_eq!(is_key(&file, number), is, "{number}, {unit}");
            }
        }
    }

    #[test]
    fn times_are_cut() {
        let mut parser = Mp4StreamParser::new(false);
        let file = file(BOTH);
        push(&mut parser, &file, usize::MAX);
        let mut track = parser.tracks.pictures.unwrap();
        track.timescale = 3;
        let times = [-4, -3, -1, 0, 1, 2, 3].map(|ticks| track.time(ticks));
        let expected = [
            -1_333_333, -1_000_000, -333_333, 0, 333_333, 666_666, 1_000_000,
        ];
        assert_eq!(times, expected);
        assert_eq!(track.time(i128::MAX), i64::MAX);
        assert_eq!(track.time(i128::MIN), i64::MIN);
        assert_eq!(track.time(u64::MAX.into()), i64::MAX);
    }

    #[test]
    fn a_page_may_go_on_with_something_else() {
        let (both, sound) = (file(BOTH), file(SOUND));
        let (all, of_sound) = (all_of(&both), all_of(&sound));
        let one_after_the_other = all_of(&[&both[..], &sound].concat());
        assert!(one_after_the_other == [&all[..], &of_sound].concat());

        // Before it has given all of a fragment, wherever that breaks off.
        let first = place(&both, &[b"moof"]);
        let mdat = place(&both, &[b"mdat"]);
        for broken in [
            first.start + 3,
            first.start + 20,
            first.end,
            mdat.start + 500,
            mdat.end - 1,
        ] {
            let mut parser = Mp4StreamParser::new(false);
            push(&mut parser, &both[..broken], 1_000);
            parser.reset();
            assert!(!parser.is_in_segment());
            let (found, error) = push(&mut parser, &both[mdat.end..], 1_000);
            assert_eq!(error, None);
            let found = found.into_iter().map(|(one, _)| one);
            assert!(
                found.eq(all.iter().skip(1 + 24 + 21 + 1).cloned()),
                "{broken}"
            );
        }
    }
}
