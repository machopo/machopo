//! What an MP4 file says of its tracks (Chromium has FFmpeg's `mov.c`).

use std::ops::Range;
use std::time::Duration;

use gfx::{Size, VideoRotation};
use protocol::viz::is_video_size;

use crate::audio::AudioCodec;
use crate::fields::Fields;
use crate::mp4_box::{boxes, find};
use crate::mp4_samples::{Defaults, SampleTable};
use crate::packet_times::time_of;
use crate::video::{VideoCodec, VideoConfig, color_space};
use crate::{h264, vp9};

/// More than anybody cuts a track into. Each is looked for in all of the track.
const MOST_EDITS: u32 = 1_000;

/// How the sound is coded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Description {
    pub(crate) codec: AudioCodec,
    /// In the form that the codec's decoder has it.
    pub(crate) extra_data: Box<[u8]>,
    /// Its sample rate and its channels. None if only the sound itself says so:
    /// of AAC, what is said may be of its lower half alone.
    pub(crate) form: Option<(u32, u8)>,
    /// The same, as it is said in the same place of every codec, by who may not know
    /// better.
    pub(crate) said: (u32, u8),
    /// How many ticks at the start are only what the encoder needed, if nothing
    /// else says it.
    delay: u16,
}

/// A part of the track, played from its start on after the ones before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Edit {
    /// When.
    pub(crate) at: u64,
    pub(crate) media: Range<u64>,
}

/// One of a file's tracks, as its `moov` has it. Its times are ticks of its own
/// clock.
#[derive(Debug)]
pub(crate) struct Track {
    pub(crate) id: u32,
    /// How many ticks a second has: not 0.
    pub(crate) timescale: u32,
    /// At least one. The last one of a file in fragments may go on to the end of
    /// time.
    pub(crate) edits: Vec<Edit>,
    pub(crate) table: SampleTable,
    /// When the last of those ends, and how much later than it is decoded one is
    /// played at least.
    pub(crate) end: u64,
    pub(crate) least_offset: i32,
    /// It goes on in fragments.
    pub(crate) fragments: Option<Defaults>,
    /// How long what is played of it is, if that is said of one that does.
    pub(crate) len: Option<u64>,
}

/// What a file has, as its `moov` says.
pub(crate) struct Movie<'a> {
    moov: &'a [u8],
    /// How many ticks a second has where something isn't said by a track's own
    /// clock.
    timescale: u32,
    /// How long all of it is, if that is said: one that is made while it is played
    /// doesn't know it.
    len: Option<u64>,
}

/// See [`Movie::in_fragments`].
#[derive(Default)]
pub(crate) struct InFragments {
    pub(crate) sound: Option<(Track, Description)>,
    pub(crate) pictures: Option<(Track, VideoConfig)>,
}

impl<'a> Movie<'a> {
    pub(crate) fn read(moov: &'a [u8]) -> Option<Self> {
        let (version, _, mut mvhd) = Fields::versioned(find(moov, &[b"mvhd"])?)?;
        mvhd.take(if version == 1 { 16 } else { 8 })?;
        let timescale = mvhd.u32()?;
        let unknown = if version == 1 {
            u64::MAX
        } else {
            u32::MAX.into()
        };
        let len = mvhd.number(version == 1);
        Some(Self {
            moov,
            timescale,
            len: len.filter(|len| ![0, unknown].contains(len)),
        })
    }

    /// How long what comes in fragments is, if that is said.
    fn fragments_len(&self) -> Option<u64> {
        let mehd = find(self.moov, &[b"mvex", b"mehd"])?;
        let (version, _, mut fields) = Fields::versioned(mehd)?;
        fields.number(version == 1).filter(|len| *len != 0)
    }

    /// How long all of it is, if it says so.
    pub(crate) fn duration(&self) -> Option<Duration> {
        let len = self.fragments_len().or(self.len)?;
        (self.timescale != 0).then(|| time_of(len, self.timescale))
    }

    /// The first sound and the first pictures, where all is in fragments; none if any
    /// of either isn't, or can't be played.
    pub(crate) fn in_fragments(&self) -> Option<InFragments> {
        // Not a few say a number that there isn't.
        let entry = |track: &Track, trak| track.entry(trak).or_else(|| entries(trak)?.next());
        let mut both = InFragments::default();
        for (trak, track) in self.tracks(b"soun") {
            track.fragments?;
            let description = Description::read(entry(&track, trak)?)?;
            both.sound.get_or_insert((track, description));
        }
        for (trak, track) in self.tracks(b"vide") {
            track.fragments?;
            let config = pictures(trak, entry(&track, trak)?)?;
            both.pictures.get_or_insert((track, config));
        }
        Some(both)
    }

    /// The first sound that can be played.
    pub(crate) fn sound(&self) -> Option<(Track, Description)> {
        self.tracks(b"soun").find_map(|(trak, mut track)| {
            let description = Description::read(track.entry(trak)?)?;
            let mut all = track.all();
            if track.edits == [all.clone()] {
                // Some say in another way what of it is sound.
                let edit = itunes(self.moov, all.media.end);
                all.media.start = u64::from(description.delay);
                track.edits = vec![edit.unwrap_or(all)];
            }
            Some((track, description))
        })
    }

    /// The first pictures that can be played, and how they are coded; if none can
    /// be, the first of all.
    pub(crate) fn pictures(&self) -> Option<(Track, Option<VideoConfig>)> {
        let mut all = self.tracks(b"vide").filter_map(|(trak, mut track)| {
            let config = pictures(trak, track.entry(trak)?);
            let end = track.all().media.end;
            if let Some(edit) = track.edits.last_mut()
                && edit.media.end == end
            {
                // The last one is there, though it be for no time.
                edit.media.end = end.saturating_add(1);
            }
            Some((track, config))
        });
        let first = all.next()?;
        if first.1.is_some() {
            return Some(first);
        }
        all.find(|(_, config)| config.is_some()).or(Some(first))
    }

    /// The tracks that are of `kind`, and the boxes that say so.
    fn tracks(&self, kind: &[u8; 4]) -> impl Iterator<Item = (&'a [u8], Track)> {
        boxes(self.moov)
            .filter(|(name, _)| name == b"trak")
            .filter_map(move |(_, trak)| Some((trak, self.track(trak, kind)?)))
    }

    /// The one that `trak` is, if it is of `kind`.
    fn track(&self, trak: &[u8], kind: &[u8; 4]) -> Option<Track> {
        let (_, _, mut hdlr) = Fields::versioned(find(trak, &[b"mdia", b"hdlr"])?)?;
        hdlr.take(4)?;
        if hdlr.take(4)? != kind {
            return None;
        }
        let (version, _, mut tkhd) = Fields::versioned(find(trak, &[b"tkhd"])?)?;
        tkhd.take(if version == 1 { 16 } else { 8 })?;
        let id = tkhd.u32()?;
        let (version, _, mut mdhd) = Fields::versioned(find(trak, &[b"mdia", b"mdhd"])?)?;
        mdhd.take(if version == 1 { 16 } else { 8 })?;
        let timescale = mdhd.u32().filter(|timescale| *timescale != 0)?;

        let mvex = find(self.moov, &[b"mvex"]);
        let fragments = mvex.and_then(|mvex| Defaults::read(mvex, id));
        // One of which all is in those may have nothing that says where the rest is.
        let table = SampleTable::read(find(trak, &[b"mdia", b"minf", b"stbl"])?);
        let table = table.or_else(|| fragments.map(|_| SampleTable::default()))?;
        let clocks = Clocks {
            movie: self.timescale,
            timescale,
        };
        let len = self.fragments_len().map(|len| clocks.ticks(len));
        let (end, least_offset) = if kind == b"vide" {
            table.shown()
        } else {
            (table.len(), 0)
        };
        let mut track = Track {
            id,
            timescale,
            edits: Vec::new(),
            table,
            end,
            least_offset,
            fragments,
            len,
        };
        let all = track.all();
        track.edits = edits(trak, clocks, all.media.end).unwrap_or_default();
        if track.edits.is_empty() {
            track.edits.push(all);
        }
        Some(track)
    }
}

impl Track {
    /// What is played of it if nothing says so.
    fn all(&self) -> Edit {
        let end = if self.fragments.is_some() {
            u64::MAX
        } else {
            self.end
        };
        Edit {
            at: 0,
            media: 0..end,
        }
    }

    /// How long what is played of it is, if that is known, by a clock that is at
    /// `at` for each of its ticks. If nothing says where the last edit ends, that
    /// is at `end`.
    pub(crate) fn played(&self, end: Option<u64>, at: impl Fn(u64) -> u64) -> Option<u64> {
        let edit = self.edits.last()?;
        let end = match (edit.media.end, self.len) {
            (u64::MAX, Some(len)) => return Some(at(len)),
            (u64::MAX, None) => end?,
            (end, _) => end.min(self.all().media.end),
        };
        let len = at(end).saturating_sub(at(edit.media.start));
        Some(at(edit.at).saturating_add(len))
    }

    /// How its samples are described, by its boxes: as what kind, and what else
    /// there is. None if it has none.
    fn entry<'a>(&self, trak: &'a [u8]) -> Option<([u8; 4], &'a [u8])> {
        let others = self.fragments.map(|defaults| defaults.description);
        let number = self.table.description().or(others)?;
        let number = usize::try_from(number.checked_sub(1)?).ok()?;
        entries(trak)?.nth(number)
    }

    /// How much later than its samples say they are played, if all that its edits do
    /// is to say so: they are what its first one says of its start.
    pub(crate) fn offset(&self) -> i64 {
        let ticks = |ticks| i64::try_from(ticks).unwrap_or(i64::MAX);
        let edit = self.edits.first();
        edit.map_or(0, |edit| {
            ticks(edit.at).saturating_sub(ticks(edit.media.start))
        })
    }
}

/// All that `trak` has to say of how samples are described, one of which goes for
/// each.
fn entries(trak: &[u8]) -> Option<impl Iterator<Item = ([u8; 4], &[u8])>> {
    let stsd = find(trak, &[b"mdia", b"minf", b"stbl", b"stsd"])?;
    let (_, _, mut entries) = Fields::versioned(stsd)?;
    entries.u32()?;
    Some(boxes(entries.0))
}

#[derive(Clone, Copy)]
struct Clocks {
    movie: u32,
    timescale: u32,
}

impl Clocks {
    /// How many ticks of the track's clock a time by the movie's is, or part of
    /// one more.
    fn ticks(self, time: u64) -> u64 {
        let ticks = u128::from(time)
            .saturating_mul(u128::from(self.timescale))
            .checked_next_multiple_of(u128::from(self.movie))
            .and_then(|ticks| ticks.checked_div(u128::from(self.movie)));
        u64::try_from(ticks.unwrap_or(0)).unwrap_or(u64::MAX)
    }
}

/// What of the track is played, and when: `elst`. The media goes on to `end`.
fn edits(trak: &[u8], clocks: Clocks, end: u64) -> Option<Vec<Edit>> {
    let (version, _, mut fields) = Fields::versioned(find(trak, &[b"edts", b"elst"])?)?;
    let wide = version == 1;
    let count = fields.u32()?;
    let (mut edits, mut at) = (Vec::new(), 0_u64);
    for _ in 0..count.min(MOST_EDITS) {
        let len = fields.number(wide)?;
        let from = if wide {
            fields.u64()?.cast_signed()
        } else {
            i64::from(fields.u32()?.cast_signed())
        };
        // How fast it is played: nobody else asks either.
        fields.u32()?;
        let Ok(from) = u64::try_from(from) else {
            // Nothing is played for so long.
            at = at.saturating_add(clocks.ticks(len));
            continue;
        };
        // How long it is may be rounded by the movie's clock.
        let to = from.saturating_add(clocks.ticks(len));
        let to = if len == 0 || to.saturating_add(clocks.ticks(1)) >= end {
            end
        } else {
            to
        };
        if from < to {
            edits.push(Edit {
                at,
                media: from..to,
            });
            at = at.saturating_add(to.saturating_sub(from));
        }
    }
    Some(edits)
}

/// The same, as iTunes says it, in a text of numbers: 0, how much is before the
/// sound, how much after it, how long it is. None if that isn't of `end` ticks
/// in all: it counts others then.
fn itunes(moov: &[u8], end: u64) -> Option<Edit> {
    let meta = find(moov, &[b"udta", b"meta"])?;
    let (_, _, items) = Fields::versioned(meta)?;
    let text = boxes(find(items.0, &[b"ilst"])?)
        .filter(|(kind, _)| kind == b"----")
        .find_map(|(_, item)| {
            let (_, _, name) = Fields::versioned(find(item, &[b"name"])?)?;
            (name.0 == b"iTunSMPB").then_some(())?;
            // What type it is of, and for where.
            find(item, &[b"data"])?.get(8..)
        })?;
    let mut numbers = std::str::from_utf8(text)
        .ok()?
        .split_ascii_whitespace()
        .skip(1)
        .map(|number| u64::from_str_radix(number, 16).ok());
    let (before, after, len) = (numbers.next()??, numbers.next()??, numbers.next()??);
    let sound = before..end.min(before.saturating_add(len));
    let is_all = before.saturating_add(after).saturating_add(len) == end;
    (is_all && !sound.is_empty()).then_some(Edit {
        at: 0,
        media: sound,
    })
}

/// Pictures that are described so, of the track `trak`, if they can be played.
fn pictures(trak: &[u8], (kind, entry): ([u8; 4], &[u8])) -> Option<VideoConfig> {
    let mut fields = Fields(entry);
    // What is the same for all of them, of which only how large they are
    // matters.
    fields.take(24)?;
    let size = Size::new(u32::from(fields.u16()?), u32::from(fields.u16()?));
    let inner = entry.get(78..)?;
    let (codec, extra_data, is_supported, by_codec) = match &kind {
        // The other one may have some of that among its pictures.
        b"avc1" | b"avc3" => {
            let record = find(inner, &[b"avcC"])?;
            (VideoCodec::H264, record, h264::is_supported(record), None)
        }
        b"vp09" => {
            let (_, _, mut fields) = Fields::versioned(find(inner, &[b"vpcC"])?)?;
            let [profile, _, samples, _, _, matrix] = fields.array()?;
            let colors = color_space(matrix.into(), samples & 1 != 0);
            // The pictures say themselves all that is needed.
            (VideoCodec::Vp9, &[][..], vp9::is_supported(profile), colors)
        }
        _ => return None,
    };
    if !is_video_size(size) || !is_supported {
        return None;
    }

    let (version, _, mut tkhd) = Fields::versioned(find(trak, &[b"tkhd"])?)?;
    // When it was made, which it is and how long, and how it goes with others.
    tkhd.take(if version == 1 { 48 } else { 36 })?;
    let mut matrix = [0; 9];
    for number in &mut matrix {
        *number = tkhd.u32()?.cast_signed();
    }
    // Where a point to the right goes, and one below.
    let [right_x, right_y, _, below_x, below_y, ..] = matrix.map(i32::signum);
    let rotation = match [right_x, right_y, below_x, below_y] {
        [0, 1, -1, 0] => VideoRotation::Quarter,
        [-1, 0, 0, -1] => VideoRotation::Half,
        [0, -1, 1, 0] => VideoRotation::ThreeQuarters,
        _ => VideoRotation::None,
    };
    let shown = Size::new(tkhd.u32()? >> 16, tkhd.u32()? >> 16);

    let pasp = find(inner, &[b"pasp"]).and_then(|pasp| {
        let mut fields = Fields(pasp);
        Some((fields.u32()?, fields.u32()?))
    });
    let is_ratio = |(width, height): &(u32, u32)| *width != 0 && *height != 0;
    // One that is shown as large as it is may say in its pictures how to.
    let by_track = (shown != size).then(|| {
        let width = size.height.saturating_mul(shown.width);
        (width, size.width.saturating_mul(shown.height))
    });
    let colors = boxes(inner)
        .filter(|(kind, _)| kind == b"colr")
        .find_map(|(_, colr)| {
            let mut fields = Fields(colr);
            let says_range = match &fields.array()? {
                b"nclx" => true,
                b"nclc" => false,
                _ => return None,
            };
            // What its red, green and blue are, and how light grows.
            fields.take(4)?;
            let matrix = fields.u16()?;
            color_space(matrix, says_range && fields.u8()? & 0x80 != 0)
        });
    Some(VideoConfig {
        codec,
        size,
        pixel_aspect: pasp.filter(is_ratio).or(by_track.filter(is_ratio)),
        rotation,
        color_space: colors.or(by_codec),
        is_pushed: false,
        extra_data: extra_data.into(),
    })
}

impl Description {
    /// Of a sound that is described so, if it can be played.
    fn read((kind, entry): ([u8; 4], &[u8])) -> Option<Self> {
        // What is the same for all sound: how many channels it has, and its
        // rate, which what follows says better.
        let inner = entry.get(28..)?;
        let mut description = Self::of_codec(kind, inner)?;
        let mut fields = Fields(entry.get(16..)?);
        let channels = fields.u16()?;
        fields.take(6)?;
        let rate = fields.u32()? >> 16;
        description.said = (rate, u8::try_from(channels).unwrap_or(0));
        Some(description)
    }

    fn of_codec(kind: [u8; 4], inner: &[u8]) -> Option<Self> {
        match &kind {
            b"mp4a" => Self::mpeg(find(inner, &[b"esds"])?),
            b".mp3" => Some(Self::known_by_its_sound(AudioCodec::Mp3, &[])),
            b"Opus" => Self::opus(find(inner, &[b"dOps"])?),
            b"fLaC" => Self::flac(find(inner, &[b"dfLa"])?),
            _ => None,
        }
    }

    fn known_by_its_sound(codec: AudioCodec, extra_data: &[u8]) -> Self {
        Self {
            codec,
            extra_data: extra_data.into(),
            form: None,
            said: (0, 0),
            delay: 0,
        }
    }

    /// Of MPEG's codecs (ISO/IEC 14496-1's `ES_Descriptor`).
    fn mpeg(esds: &[u8]) -> Option<Self> {
        let (_, _, mut fields) = Fields::versioned(esds)?;
        let mut stream = descriptor(&mut fields, 3)?;
        stream.u16()?;
        let flags = stream.u8()?;
        if flags & 0x80 != 0 {
            stream.u16()?;
        }
        if flags & 0x40 != 0 {
            let len = stream.u8()?;
            stream.take(usize::from(len))?;
        }
        if flags & 0x20 != 0 {
            stream.u16()?;
        }
        let mut config = descriptor(&mut stream, 4)?;
        let kind = config.u8()?;
        // What a buffer needs.
        config.take(12)?;
        match kind {
            // MPEG-4's, and MPEG-2's AAC.
            0x40 | 0x66..=0x68 => {
                let specific = descriptor(&mut config, 5)?;
                Some(Self::known_by_its_sound(AudioCodec::Aac, specific.0))
            }
            0x69 | 0x6b => Some(Self::known_by_its_sound(AudioCodec::Mp3, &[])),
            _ => None,
        }
    }

    /// Its header as Ogg has it is made of `dOps`, which says the same.
    fn opus(d_ops: &[u8]) -> Option<Self> {
        let mut fields = Fields(d_ops);
        if fields.u8()? != 0 {
            return None;
        }
        let channels = fields.u8()?;
        let delay = fields.u16()?;
        let rate = fields.u32()?;
        let gain = fields.u16()?;
        let mut header = b"OpusHead\x01".to_vec();
        header.push(channels);
        header.extend(delay.to_le_bytes());
        header.extend(rate.to_le_bytes());
        header.extend(gain.to_le_bytes());
        // Which stream has which channel.
        header.extend(fields.0);
        Some(Self {
            codec: AudioCodec::Opus,
            extra_data: header.into(),
            form: Some((48_000, channels)),
            said: (0, 0),
            delay,
        })
    }

    /// `STREAMINFO` is what is first in `dfLa`.
    fn flac(df_la: &[u8]) -> Option<Self> {
        let (_, _, mut fields) = Fields::versioned(df_la)?;
        if fields.u32()? & 0x7fff_ffff != 34 {
            return None;
        }
        let info = fields.take(34)?;
        let numbers = Fields(info.get(10..)?).u32()?;
        let channels = u8::try_from(numbers >> 9 & 7).ok()?.saturating_add(1);
        Some(Self {
            codec: AudioCodec::Flac,
            extra_data: info.into(),
            form: Some((numbers >> 12, channels)),
            said: (0, 0),
            delay: 0,
        })
    }
}

/// What the descriptor has that `fields` start with, if it is of the kind `tag`.
fn descriptor<'a>(fields: &mut Fields<'a>, tag: u8) -> Option<Fields<'a>> {
    if fields.u8()? != tag {
        return None;
    }
    let mut len = 0;
    for _ in 0..4 {
        let byte = fields.u8()?;
        len = len << 7 | usize::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            break;
        }
    }
    fields.take(len).map(Fields)
}
