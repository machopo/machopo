//! What an MP4 file says of its sound (Chromium has FFmpeg's `mov.c`).

use std::ops::Range;

use crate::audio::AudioCodec;
use crate::fields::Fields;
use crate::mp4_box::{boxes, find};
use crate::mp4_samples::{Defaults, SampleTable};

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

/// A file's sound, as its `moov` has it. Its times are ticks of its own clock.
#[derive(Debug)]
pub(crate) struct Track {
    pub(crate) id: u32,
    /// How many ticks a second has: not 0.
    pub(crate) timescale: u32,
    pub(crate) description: Description,
    /// At least one. The last one of a file in fragments may go on to the end of
    /// time.
    pub(crate) edits: Vec<Edit>,
    pub(crate) table: SampleTable,
    /// It goes on in fragments.
    pub(crate) fragments: Option<Defaults>,
    /// How long what is played of it is, if that is said of one that does.
    pub(crate) len: Option<u64>,
}

impl Track {
    /// The first sound that can be played; none if there is none.
    pub(crate) fn read(moov: &[u8]) -> Option<Self> {
        let (version, _, mut mvhd) = Fields::versioned(find(moov, &[b"mvhd"])?)?;
        mvhd.take(if version == 1 { 16 } else { 8 })?;
        let movie = mvhd.u32()?;
        boxes(moov)
            .filter(|(kind, _)| kind == b"trak")
            .find_map(|(_, trak)| Self::of(trak, moov, movie))
    }

    /// The one that `trak` is, if it is sound; `movie` is how many ticks a second
    /// has where something isn't said by the track's own clock.
    fn of(trak: &[u8], moov: &[u8], movie: u32) -> Option<Self> {
        let mdia = find(trak, &[b"mdia"])?;
        let (_, _, mut hdlr) = Fields::versioned(find(mdia, &[b"hdlr"])?)?;
        hdlr.take(4)?;
        if hdlr.take(4)? != b"soun" {
            return None;
        }
        let (version, _, mut tkhd) = Fields::versioned(find(trak, &[b"tkhd"])?)?;
        tkhd.take(if version == 1 { 16 } else { 8 })?;
        let id = tkhd.u32()?;
        let (version, _, mut mdhd) = Fields::versioned(find(mdia, &[b"mdhd"])?)?;
        mdhd.take(if version == 1 { 16 } else { 8 })?;
        let timescale = mdhd.u32().filter(|timescale| *timescale != 0)?;

        let stbl = find(mdia, &[b"minf", b"stbl"])?;
        let table = SampleTable::read(stbl)?;
        let fragments = find(moov, &[b"mvex"]).and_then(|mvex| Defaults::read(mvex, id));
        let description = table
            .description()
            .or(fragments.map(|defaults| defaults.description))?;
        let description = Description::read(find(stbl, &[b"stsd"])?, description)?;

        let clocks = Clocks { movie, timescale };
        let len = find(moov, &[b"mvex", b"mehd"]).and_then(|mehd| {
            let (version, _, mut fields) = Fields::versioned(mehd)?;
            let len = fields.number(version == 1).filter(|len| *len != 0)?;
            Some(clocks.ticks(len))
        });
        let end = if fragments.is_some() {
            u64::MAX
        } else {
            table.len()
        };
        let mut edits = edits(trak, clocks, end).unwrap_or_default();
        let all = |start| Edit {
            at: 0,
            media: start..end,
        };
        if edits.is_empty() || edits == [all(0)] {
            let start = u64::from(description.delay);
            edits = vec![itunes(moov, end).unwrap_or_else(|| all(start))];
        }
        Some(Self {
            id,
            timescale,
            description,
            edits,
            table,
            fragments,
            len,
        })
    }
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

impl Description {
    /// The one of `stsd` that is number `number`, counted from 1, if it can be
    /// played.
    fn read(stsd: &[u8], number: u32) -> Option<Self> {
        let (_, _, mut entries) = Fields::versioned(stsd)?;
        entries.u32()?;
        let number = usize::try_from(number.checked_sub(1)?).ok()?;
        let (kind, entry) = boxes(entries.0).nth(number)?;
        // What is the same for all sound: how many channels it has, and its
        // rate, which what follows says better.
        let inner = entry.get(28..)?;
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
