//! Where a track's samples are in an MP4 file, by its index (Chromium has
//! FFmpeg's `mov.c`). A sample is what a decoder is sent at once.
//!
//! The index is as long as what the track has. So it is kept as the file has it,
//! 5 bytes or so for a sample, and looked up in: no number in it is taken for
//! how much there is of something.

use crate::fields::Fields;
use crate::mp4_box::{boxes, find};

/// The most samples of a fragment that are all alike: they take no room in the
/// file by which to tell that there can't be so many.
const MOST_ALIKE: usize = 1 << 20;

/// How many keys before a moment may be shown after it: a picture is shown so
/// many others later than it is decoded, at most.
const MOST_KEYS_LATE: u32 = 17;

/// What of a sample's flags in a fragment says that it can't be decoded without
/// others: that it isn't one to start with, and that it depends on others.
const NEEDS_OTHERS: u32 = 0x101_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sample {
    /// Where in the file it is, and from where on that has to be read to know so.
    pub(crate) byte: u64,
    pub(crate) from: u64,
    pub(crate) size: u32,
    /// How long it plays, and from when on, in ticks of the track's clock: that
    /// is when it is decoded.
    pub(crate) ticks: u32,
    pub(crate) start: u64,
    /// How much later than that a picture is shown: what others are made from
    /// is decoded before them, though it may be shown after them.
    pub(crate) offset: i32,
    /// A picture that is made from no other.
    pub(crate) is_key: bool,
}

impl Sample {
    /// When it is shown.
    pub(crate) fn shown(&self) -> u64 {
        self.start.saturating_add_signed(i64::from(self.offset))
    }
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

    fn lines(&self) -> impl Iterator<Item = [u32; N]> {
        (0..).map_while(|line| self.get(line))
    }
}

impl Table<1> {
    /// The last number that is at most `most`, of those that get larger.
    fn last_until(&self, most: u32) -> Option<u32> {
        let (numbers, _) = self.0.as_chunks();
        let after = numbers.partition_point(|number| u32::from_be_bytes(*number) <= most);
        let [number] = self.get(after.checked_sub(1)?)?;
        Some(number)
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

impl Default for Sizes {
    fn default() -> Self {
        Self::Same { size: 0, count: 0 }
    }
}

/// The index of a file that has one for all of it: `stbl`.
#[derive(Debug, Default)]
pub(crate) struct SampleTable {
    /// `stts`: how many samples there are that play for how long each.
    times: Table<2>,
    /// `ctts`: how many there are that are shown how much later than they are
    /// decoded. Only pictures have it.
    offsets: Table<2>,
    /// `stss`: the pictures, counted from 1, that are made from no other. All
    /// are if there is no such list.
    keys: Option<Table<1>>,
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
    /// The line of `times`, and how many of its samples were before; and the same
    /// of `offsets`.
    time: usize,
    of_time: u32,
    offset: usize,
    of_offset: u32,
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
            offsets: Table::read(stbl, b"ctts"),
            keys: find(stbl, &[b"stss"]).map(|_| Table::read(stbl, b"stss")),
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
        self.times.lines().fold(0, |all, [count, ticks]| {
            all.saturating_add(u64::from(count).saturating_mul(u64::from(ticks)))
        })
    }

    /// When the last picture that is shown ends, and how much later than it is
    /// decoded any is shown at least.
    pub(crate) fn shown(&self) -> (u64, i32) {
        let mut offsets = self.offsets.lines();
        let (mut left, mut offset) = (0, 0);
        let (mut start, mut end, mut least) = (0_u64, 0, None);
        for [mut count, ticks] in self.times.lines() {
            while count > 0 {
                while left == 0 {
                    [left, offset] = offsets.next().unwrap_or([u32::MAX, 0]);
                }
                // So many are alike. The last one of them is shown last.
                let alike = count.min(left);
                (count, left) = (count.saturating_sub(alike), left.saturating_sub(alike));
                let ticks_of_all = u64::from(alike).saturating_mul(u64::from(ticks));
                start = start.saturating_add(ticks_of_all);
                let later = offset.cast_signed();
                end = start.saturating_add_signed(i64::from(later)).max(end);
                least = Some(least.map_or(later, |least: i32| least.min(later)));
            }
        }
        (end, least.unwrap_or(0))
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
        let offset = loop {
            let Some([count, offset]) = self.offsets.get(cursor.offset) else {
                break 0;
            };
            if cursor.of_offset < count {
                break offset.cast_signed();
            }
            cursor.offset = cursor.offset.checked_add(1)?;
            cursor.of_offset = 0;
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
        let byte = place.saturating_add(cursor.bytes);
        let sample = Sample {
            byte,
            from: byte,
            size,
            ticks,
            start: cursor.start,
            offset,
            is_key: self.key_until(cursor.sample) == Some(cursor.sample),
        };
        cursor.sample = cursor.sample.checked_add(1)?;
        cursor.start = cursor.start.saturating_add(u64::from(ticks));
        cursor.of_time = cursor.of_time.saturating_add(1);
        cursor.of_offset = cursor.of_offset.saturating_add(1);
        cursor.of_chunk = cursor.of_chunk.saturating_add(1);
        cursor.bytes = cursor.bytes.saturating_add(u64::from(size));
        Some(sample)
    }

    /// Where the sample is that plays at `tick`, or the end.
    pub(crate) fn find(&self, tick: u64) -> Cursor {
        self.at(self.playing(tick))
    }

    /// Where the last picture is that is made from no other and shown at `tick`
    /// or before; none if there is none.
    pub(crate) fn find_key(&self, tick: u64) -> Option<Cursor> {
        let last = self.playing(u64::MAX).checked_sub(1)?;
        let mut sample = self.playing(tick).min(last);
        for _ in 0..MOST_KEYS_LATE {
            sample = self.key_until(sample)?;
            let cursor = self.at(sample);
            if self.next(&mut cursor.clone())?.shown() <= tick {
                return Some(cursor);
            }
            sample = sample.checked_sub(1)?;
        }
        None
    }

    /// The last picture until `sample`, itself included, that is made from no
    /// other.
    fn key_until(&self, sample: u32) -> Option<u32> {
        match &self.keys {
            Some(keys) => keys.last_until(sample.saturating_add(1))?.checked_sub(1),
            None => Some(sample),
        }
    }

    /// Which sample plays at `tick`, counted from 0, or how many there are.
    fn playing(&self, tick: u64) -> u32 {
        let (mut sample, mut start) = (0_u32, 0_u64);
        for [count, ticks] in self.times.lines() {
            let all = u64::from(count).saturating_mul(u64::from(ticks));
            let end = start.saturating_add(all);
            if tick < end {
                let before = tick.saturating_sub(start).checked_div(u64::from(ticks));
                let before = before.and_then(|before| u32::try_from(before).ok());
                return sample.saturating_add(before.unwrap_or(0));
            }
            sample = sample.saturating_add(count);
            start = end;
        }
        sample
    }

    /// Where `sample` is, counted from 0, or the end.
    fn at(&self, sample: u32) -> Cursor {
        let mut cursor = Cursor::default();
        for [count, ticks] in self.times.lines() {
            let before = sample.saturating_sub(cursor.sample).min(count);
            let played = u64::from(before).saturating_mul(u64::from(ticks));
            cursor.sample = cursor.sample.saturating_add(before);
            cursor.start = cursor.start.saturating_add(played);
            if before < count {
                cursor.of_time = before;
                break;
            }
            cursor.time = cursor.time.saturating_add(1);
        }

        let mut left = cursor.sample;
        for [count, _] in self.offsets.lines() {
            if left < count {
                break;
            }
            left = left.saturating_sub(count);
            cursor.offset = cursor.offset.saturating_add(1);
        }
        cursor.of_offset = left;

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
    flags: u32,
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
                    flags: fields.u32()?,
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

    /// The same, of what a page gives; none if anything is wrong. That may be from
    /// anywhere. So it has to say when it starts, and where its samples are after
    /// itself.
    pub(crate) fn pushed(moof: &[u8], place: u64, track: u32, defaults: Defaults) -> Option<Self> {
        let mut fragment = Self::default();
        for (_, traf) in boxes(moof).filter(|(kind, _)| kind == b"traf") {
            let (_, flags, _) = Fields::versioned(find(traf, &[b"tfhd"])?)?;
            if flags & 0x1 != 0 {
                return None;
            }
            find(traf, &[b"tfdt"])?;
            fragment.add(traf, place, track, defaults)?;
        }
        Some(fragment)
    }

    /// When the samples of `track` start that `moof` is the index of, if there
    /// are any and it says when.
    pub(crate) fn start(moof: &[u8], track: u32) -> Option<u64> {
        boxes(moof)
            .filter(|(kind, _)| kind == b"traf")
            .find_map(|(_, traf)| {
                let (_, _, mut tfhd) = Fields::versioned(find(traf, &[b"tfhd"])?)?;
                find(traf, &[b"trun"]).filter(|_| tfhd.u32() == Some(track))?;
                Self::said_start(traf)
            })
    }

    /// When the first sample of `traf` starts, if it says so.
    fn said_start(traf: &[u8]) -> Option<u64> {
        let (version, _, mut fields) = Fields::versioned(find(traf, &[b"tfdt"])?)?;
        fields.number(version == 1)
    }

    /// How much later than it is decoded any is shown at least.
    pub(crate) fn least_offset(&self) -> i32 {
        let offsets = self.samples.iter().map(|sample| sample.offset);
        offsets.min().unwrap_or(0)
    }

    /// When the last one that is shown ends.
    pub(crate) fn shown_end(&self) -> u64 {
        let end = |sample: &Sample| sample.shown().saturating_add(u64::from(sample.ticks));
        self.samples.iter().map(end).max().unwrap_or(0)
    }

    /// Which is the last picture that is made from no other and shown at `tick`
    /// or before.
    pub(crate) fn key(&self, tick: u64) -> Option<usize> {
        let is_one = |sample: &Sample| sample.is_key && sample.shown() <= tick;
        self.samples.iter().rposition(is_one)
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
        let of_all = number(0x20, defaults.flags)?;
        if find(traf, &[b"tfdt"]).is_some() {
            self.end = Self::said_start(traf)?;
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
            // The first one may be another kind of picture than the rest.
            let mut of_next = number(0x4, of_all)?;
            let alike = flags & 0xf00 == 0;
            for _ in 0..count {
                if alike && self.samples.len() >= MOST_ALIKE {
                    return None;
                }
                let ticks = number(0x100, ticks)?;
                let size = number(0x200, size)?;
                let flags = number(0x400, of_next)?;
                let offset = number(0x800, 0)?.cast_signed();
                of_next = of_all;
                self.samples.push(Sample {
                    byte,
                    from: place,
                    size,
                    ticks,
                    start: self.end,
                    offset,
                    is_key: flags & NEEDS_OTHERS == 0,
                });
                byte = byte.saturating_add(u64::from(size));
                self.end = self.end.saturating_add(u64::from(ticks));
            }
        }
        Some(())
    }
}
