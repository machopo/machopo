//! Where a track's samples are in an MP4 file, by its index (Chromium has
//! FFmpeg's `mov.c`). A sample is what a decoder is sent at once.
//!
//! The index is as long as the file's sound. So it is kept as the file has it,
//! 5 bytes or so for a sample, and looked up in: no number in it is taken for
//! how much there is of something.

use crate::fields::Fields;
use crate::mp4_box::{boxes, find};

/// The most samples of a fragment that are all alike: they take no room in the
/// file by which to tell that there can't be so many.
const MOST_ALIKE: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sample {
    /// Where in the file it is.
    pub(crate) byte: u64,
    pub(crate) size: u32,
    /// How long it plays, and from when on, in ticks of the track's clock.
    pub(crate) ticks: u32,
    pub(crate) start: u64,
}

/// Lines of `N` numbers each.
#[derive(Debug, Default)]
struct Table<const N: usize>(Box<[u8]>);

impl<const N: usize> Table<N> {
    /// What the box has that is `path` in `stbl`; nothing if there is none.
    fn read(stbl: &[u8], name: &[u8; 4]) -> Self {
        let lines = find(stbl, &[name]).and_then(|table| {
            let (_, _, mut fields) = Fields::versioned(table)?;
            let count = usize::try_from(fields.u32()?).ok()?;
            let len = count.saturating_mul(const { N * 4 });
            Some(fields.0.get(..len).unwrap_or(fields.0))
        });
        Self(lines.unwrap_or_default().into())
    }

    fn get(&self, line: usize) -> Option<[u32; N]> {
        let start = line.checked_mul(const { N * 4 })?;
        let mut fields = Fields(self.0.get(start..)?);
        let mut line = [0; N];
        for number in &mut line {
            *number = fields.u32()?;
        }
        Some(line)
    }
}

/// How long the samples are, in bytes.
#[derive(Debug)]
enum Sizes {
    Same {
        size: u32,
        count: u32,
    },
    /// Each of so many bits.
    Each {
        bits: usize,
        sizes: Box<[u8]>,
    },
}

impl Sizes {
    fn read(stbl: &[u8]) -> Option<Self> {
        let (each, bits) = if let Some(sizes) = find(stbl, &[b"stsz"]) {
            let (_, _, mut fields) = Fields::versioned(sizes)?;
            let (size, count) = (fields.u32()?, fields.u32()?);
            if size != 0 {
                return Some(Self::Same { size, count });
            }
            (fields.0, 32)
        } else {
            let (_, _, mut fields) = Fields::versioned(find(stbl, &[b"stz2"])?)?;
            let bits = fields.u32()? & 0xff;
            fields.u32()?;
            (fields.0, usize::try_from(bits).ok()?)
        };
        matches!(bits, 4 | 8 | 16 | 32).then(|| Self::Each {
            bits,
            sizes: each.into(),
        })
    }

    fn get(&self, sample: u32) -> Option<u32> {
        let (bits, sizes) = match self {
            Self::Same { size, count } => return (sample < *count).then_some(*size),
            Self::Each { bits, sizes } => (*bits, sizes),
        };
        let bit = usize::try_from(sample).ok()?.checked_mul(bits)?;
        let mut fields = Fields(sizes.get(bit / 8..)?);
        match bits {
            4 => {
                let two = fields.u8()?;
                let one = if bit % 8 == 0 { two >> 4 } else { two & 0xf };
                Some(u32::from(one))
            }
            8 => fields.u8().map(u32::from),
            16 => fields.u16().map(u32::from),
            _ => fields.u32(),
        }
    }

    /// Of the `count` ones before `sample`, all together.
    fn before(&self, sample: u32, count: u32) -> u64 {
        if let Self::Same { size, .. } = self {
            return u64::from(*size).saturating_mul(u64::from(count));
        }
        (sample.saturating_sub(count)..sample)
            .map_while(|sample| self.get(sample))
            .fold(0, |all, size| all.saturating_add(u64::from(size)))
    }
}

/// The index of a file that has one for all of it: `stbl`.
#[derive(Debug)]
pub(crate) struct SampleTable {
    /// `stts`: how many samples there are that play for how long each.
    times: Table<2>,
    /// `stsc`: from which chunk on, counted from 1, each has how many samples,
    /// and which of the track's descriptions they are of. A chunk is samples
    /// that follow each other in the file.
    chunks: Table<3>,
    sizes: Sizes,
    /// Where the chunks are: `stco`, or `co64`.
    places: Table<1>,
    wide_places: Table<2>,
}

/// Where in a [`SampleTable`] one is.
#[derive(Debug, Clone, Default)]
pub(crate) struct Cursor {
    sample: u32,
    start: u64,
    /// The line of `times`, and how many of its samples were before.
    time: usize,
    of_time: u32,
    /// The line of `chunks`, the chunk, counted from 0, how many of its samples
    /// were before, and how many bytes.
    line: usize,
    chunk: u32,
    of_chunk: u32,
    bytes: u64,
}

impl SampleTable {
    pub(crate) fn read(stbl: &[u8]) -> Option<Self> {
        Some(Self {
            times: Table::read(stbl, b"stts"),
            chunks: Table::read(stbl, b"stsc"),
            sizes: Sizes::read(stbl)?,
            places: Table::read(stbl, b"stco"),
            wide_places: Table::read(stbl, b"co64"),
        })
    }

    /// Which of the track's descriptions goes for its samples, counted from 1;
    /// none if it has no sample. Where another one does, it ends.
    pub(crate) fn description(&self) -> Option<u32> {
        self.chunks.get(0).map(|[.., description]| description)
    }

    /// When the last sample ends.
    pub(crate) fn len(&self) -> u64 {
        (0..)
            .map_while(|line| self.times.get(line))
            .fold(0, |all, [count, ticks]| {
                all.saturating_add(u64::from(count).saturating_mul(u64::from(ticks)))
            })
    }

    fn place(&self, chunk: u32) -> Option<u64> {
        let chunk = usize::try_from(chunk).ok()?;
        if let Some([place]) = self.places.get(chunk) {
            return Some(u64::from(place));
        }
        let [high, low] = self.wide_places.get(chunk)?;
        Some(u64::from(high) << 32 | u64::from(low))
    }

    /// The chunk after the last one that is as `line` says; none if the rest
    /// are.
    fn line_end(&self, line: usize) -> Option<u32> {
        let [first, ..] = self.chunks.get(line.checked_add(1)?)?;
        Some(first.saturating_sub(1))
    }

    /// The sample at `cursor`, which then is at the next one; none at the end.
    pub(crate) fn next(&self, cursor: &mut Cursor) -> Option<Sample> {
        let ticks = loop {
            let [count, ticks] = self.times.get(cursor.time)?;
            if cursor.of_time < count {
                break ticks;
            }
            cursor.time = cursor.time.checked_add(1)?;
            cursor.of_time = 0;
        };
        let size = self.sizes.get(cursor.sample)?;
        let place = loop {
            let place = self.place(cursor.chunk)?;
            let [_, count, description] = self.chunks.get(cursor.line)?;
            let end = self.line_end(cursor.line);
            if end.is_some_and(|end| cursor.chunk >= end) {
                cursor.line = cursor.line.checked_add(1)?;
            } else if cursor.of_chunk >= count {
                cursor.chunk = cursor.chunk.checked_add(1)?;
                (cursor.of_chunk, cursor.bytes) = (0, 0);
            } else if Some(description) == self.description() {
                break place;
            } else {
                return None;
            }
        };
        let sample = Sample {
            byte: place.saturating_add(cursor.bytes),
            size,
            ticks,
            start: cursor.start,
        };
        cursor.sample = cursor.sample.checked_add(1)?;
        cursor.start = cursor.start.saturating_add(u64::from(ticks));
        cursor.of_time = cursor.of_time.saturating_add(1);
        cursor.of_chunk = cursor.of_chunk.saturating_add(1);
        cursor.bytes = cursor.bytes.saturating_add(u64::from(size));
        Some(sample)
    }

    /// Where the sample is that plays at `tick`, or the end.
    pub(crate) fn find(&self, tick: u64) -> Cursor {
        let mut cursor = Cursor::default();
        while let Some([count, ticks]) = self.times.get(cursor.time) {
            let all = u64::from(count).saturating_mul(u64::from(ticks));
            let end = cursor.start.saturating_add(all);
            let left = tick.saturating_sub(cursor.start);
            if tick < end {
                let before = left.checked_div(u64::from(ticks));
                let before = before.and_then(|before| u32::try_from(before).ok());
                cursor.of_time = before.unwrap_or(0);
                cursor.sample = cursor.sample.saturating_add(cursor.of_time);
                let before = u64::from(cursor.of_time).saturating_mul(u64::from(ticks));
                cursor.start = cursor.start.saturating_add(before);
                break;
            }
            cursor.sample = cursor.sample.saturating_add(count);
            cursor.start = end;
            cursor.time = cursor.time.saturating_add(1);
        }

        let mut left = cursor.sample;
        while let Some([_, count, _]) = self.chunks.get(cursor.line) {
            let end = self.line_end(cursor.line).unwrap_or(u32::MAX);
            let chunks = left.checked_div(count).unwrap_or(u32::MAX);
            let have = end.saturating_sub(cursor.chunk);
            if chunks < have {
                cursor.chunk = cursor.chunk.saturating_add(chunks);
                cursor.of_chunk = left.checked_rem(count).unwrap_or(0);
                cursor.bytes = self.sizes.before(cursor.sample, cursor.of_chunk);
                break;
            }
            left = left.saturating_sub(have.saturating_mul(count));
            cursor.chunk = cursor.chunk.max(end);
            cursor.line = cursor.line.saturating_add(1);
        }
        cursor
    }
}

/// What goes for the samples of all fragments that don't say otherwise: `trex`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Defaults {
    pub(crate) description: u32,
    ticks: u32,
    size: u32,
}

impl Defaults {
    /// Those for the samples of `track`; none if the file has no fragments of
    /// it.
    pub(crate) fn read(mvex: &[u8], track: u32) -> Option<Self> {
        boxes(mvex)
            .filter(|(kind, _)| kind == b"trex")
            .find_map(|(_, trex)| {
                let (_, _, mut fields) = Fields::versioned(trex)?;
                (fields.u32()? == track).then_some(())?;
                Some(Self {
                    description: fields.u32()?,
                    ticks: fields.u32()?,
                    size: fields.u32()?,
                })
            })
    }
}

/// The samples of a track in a fragment.
#[derive(Debug, Default)]
pub(crate) struct Fragment {
    pub(crate) samples: Vec<Sample>,
    /// When the last one ends.
    pub(crate) end: u64,
}

impl Fragment {
    /// Of `track`, by the index `moof`, which starts at `place` in the file. If
    /// that doesn't say when the first one starts, it is at `time`. It ends
    /// where something is wrong.
    pub(crate) fn read(moof: &[u8], place: u64, track: u32, defaults: Defaults, time: u64) -> Self {
        let mut fragment = Self {
            samples: Vec::new(),
            end: time,
        };
        for (kind, traf) in boxes(moof) {
            if &kind == b"traf" && fragment.add(traf, place, track, defaults).is_none() {
                break;
            }
        }
        fragment
    }

    /// None if something is wrong.
    fn add(&mut self, traf: &[u8], place: u64, track: u32, defaults: Defaults) -> Option<()> {
        let (_, flags, mut fields) = Fields::versioned(find(traf, &[b"tfhd"])?)?;
        if fields.u32()? != track {
            return Some(());
        }
        let base = if flags & 0x1 != 0 {
            fields.u64()?
        } else {
            place
        };
        let mut number = |flag, default| fields.u32_if(flags & flag != 0, default);
        if number(0x2, defaults.description)? != defaults.description {
            return None;
        }
        let ticks = number(0x8, defaults.ticks)?;
        let size = number(0x10, defaults.size)?;
        if let Some(tfdt) = find(traf, &[b"tfdt"]) {
            let (version, _, mut fields) = Fields::versioned(tfdt)?;
            self.end = fields.number(version == 1)?;
        }

        // Where it isn't said, one part follows the other.
        let mut byte = base;
        for (_, trun) in boxes(traf).filter(|(kind, _)| kind == b"trun") {
            let (_, flags, mut fields) = Fields::versioned(trun)?;
            let count = fields.u32()?;
            let mut number = |flag, default| fields.u32_if(flags & flag != 0, default);
            if flags & 0x1 != 0 {
                byte = base.saturating_add_signed(i64::from(number(0x1, 0)?.cast_signed()));
            }
            number(0x4, 0)?;
            let alike = flags & 0xf00 == 0;
            for _ in 0..count {
                if alike && self.samples.len() >= MOST_ALIKE {
                    return None;
                }
                let ticks = number(0x100, ticks)?;
                let size = number(0x200, size)?;
                number(0x400, 0)?;
                number(0x800, 0)?;
                self.samples.push(Sample {
                    byte,
                    size,
                    ticks,
                    start: self.end,
                });
                byte = byte.saturating_add(u64::from(size));
                self.end = self.end.saturating_add(u64::from(ticks));
            }
        }
        Some(())
    }
}
