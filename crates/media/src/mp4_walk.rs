//! The tracks of an MP4 file, each gone through by itself: what is next of it,
//! and where in the file that is.

use std::time::Duration;

use crate::bytes::Bytes;
use crate::fields::Fields;
use crate::mp4_box::{BoxHeader, boxes};
use crate::mp4_samples::{Cursor, Defaults, Fragment, Sample};
use crate::mp4_track::{Edit, Track};
use crate::packet_times::{MICROSECONDS, scale, time_of};
use crate::places::{Place, Places};
use crate::{Error, Jumps, ReadError};

/// A track ends where a sample is longer: no picture is that can be decoded, and
/// all of one is kept at once.
const MOST_SAMPLE: u32 = 16 * 1024 * 1024;

/// How much of the end of a file is looked at for an index that is there.
const LAST_INDEX: usize = 16 * 1024;

/// How many seconds of a track its length is guessed by, at least, if any part of
/// the file may be asked for: the first picture alone is far larger than the
/// others are. As much is needed before it plays.
const GUESSED_BY: u64 = 2;

/// The file, as its tracks are read of it.
pub(crate) struct Mp4File {
    bytes: Bytes,
    /// Where its fragments start, if it may have some.
    start: Option<u64>,
    /// The last index of one that was read: each track looks for its samples in
    /// it.
    moof: Option<Moof>,
    parts: Vec<Parts>,
    said: Option<Said>,
}

/// The index of a fragment.
struct Moof {
    place: u64,
    data: Vec<u8>,
    /// Where it goes on after the samples; none if it doesn't.
    next: Option<u64>,
}

/// Where the fragments of a track start: of those that were come by, and of
/// others as the file says, which may be off a little. The first one always.
struct Parts {
    track: u32,
    timescale: u32,
    places: Places,
}

/// The part of the file that the file itself says the length of, by a clock of
/// its own.
struct Said {
    from: Place,
    to: Place,
    timescale: u32,
}

impl Mp4File {
    pub(crate) fn new(bytes: Bytes, start: Option<u64>) -> Self {
        Self {
            bytes,
            start,
            moof: None,
            parts: Vec::new(),
            said: None,
        }
    }

    pub(crate) fn can_jump(&self) -> bool {
        self.bytes.source().can_jump() != Jumps::No
    }

    /// What `sample` has; none if not all of it is there, or if it is too long.
    pub(crate) fn data(&mut self, sample: &Sample) -> Result<Option<Box<[u8]>>, ReadError> {
        if sample.size > MOST_SAMPLE {
            return Ok(None);
        }
        let size = usize::try_from(sample.size).unwrap_or(usize::MAX);
        let data = self.bytes.at(sample.byte, size)?;
        Ok((data.len() == size).then(|| data.into()))
    }

    /// See [`Places::before`].
    fn before(&self, track: u32, tick: u64, back: usize) -> Option<Place> {
        let parts = self.parts.iter().find(|parts| parts.track == track)?;
        Some(parts.places.before(tick, back))
    }

    fn know(&mut self, track: u32, place: Place) {
        if let Some(parts) = self.parts.iter_mut().find(|parts| parts.track == track) {
            parts.places.know(place);
        }
    }

    /// Where fragments start of which track, as the index says that is the last
    /// thing in some files: `mfra`. The file is `len` long.
    fn last_index(&mut self, len: u64) -> Result<Vec<(u32, Vec<Place>)>, ReadError> {
        // It ends with how long it is. Most are short enough to come with that.
        let last = len.saturating_sub(LAST_INDEX as u64);
        let last = self.bytes.at(last, LAST_INDEX)?.last_chunk();
        let index_len = last.map_or(0, |last| u32::from_be_bytes(*last));
        let start = len.saturating_sub(u64::from(index_len));
        let header = BoxHeader::at(&mut self.bytes, start)?;
        let Some(header) = header.filter(|header| &header.kind == b"mfra") else {
            return Ok(Vec::new());
        };
        match header.read(&mut self.bytes) {
            Ok(index) => Ok(boxes(&index)
                .filter(|(kind, _)| kind == b"tfra")
                .filter_map(|(_, tfra)| places_of(tfra))
                .collect()),
            Err(Error::Read(error)) => Err(error),
            Err(_) => Ok(Vec::new()),
        }
    }

    /// Goes past the box at `position`, and the samples that it is the index of.
    /// Where the next one is; none at the end.
    fn pass(&mut self, position: u64) -> Result<Option<u64>, ReadError> {
        if let Some(moof) = self.moof.as_ref().filter(|moof| moof.place == position) {
            return Ok(moof.next);
        }
        let Some(header) = BoxHeader::at(&mut self.bytes, position)? else {
            return Ok(None);
        };
        let Some(end) = header.end else {
            return Ok(None);
        };
        if !matches!(&header.kind, b"moof" | b"sidx") {
            return Ok(Some(end));
        }
        let data = match header.read(&mut self.bytes) {
            Ok(data) => data,
            Err(Error::Read(error)) => return Err(error),
            Err(_) => return Ok(None),
        };
        if &header.kind == b"sidx" {
            self.places_said(&data, end);
            return Ok(Some(end));
        }
        // Looked at now, as whatever is read next is after it.
        let samples = BoxHeader::at(&mut self.bytes, end)?;
        let samples = samples.filter(|samples| &samples.kind == b"mdat");
        let next = samples.map_or(Some(end), |samples| samples.end);
        for parts in &mut self.parts {
            if let Some(tick) = Fragment::start(&data, parts.track) {
                let byte = position;
                parts.places.know(Place { tick, byte });
            }
        }
        self.moof = Some(Moof {
            place: position,
            data,
            next,
        });
        Ok(next)
    }

    /// Takes the places that `sidx` has, which ends at `end`: how long the parts
    /// are that come after it. Each may be one with such a box of its own.
    fn places_said(&mut self, sidx: &[u8], end: u64) -> Option<()> {
        let (version, _, mut fields) = Fields::versioned(sidx)?;
        // For which track.
        fields.u32()?;
        let timescale = fields.u32()?;
        let wide = version != 0;
        let mut tick = fields.number(wide)?;
        let mut byte = end.saturating_add(fields.number(wide)?);
        let count = fields.u32()? & 0xffff;
        let from = Place { tick, byte };
        let mut places = Vec::new();
        for _ in 0..count {
            places.push(Place { tick, byte });
            byte = byte.saturating_add(u64::from(fields.u32()? & 0x7fff_ffff));
            tick = tick.saturating_add(u64::from(fields.u32()?));
            // Whether a decoder can start there: that shows as it is read.
            fields.u32()?;
        }
        self.said.get_or_insert(Said {
            from,
            to: Place { tick, byte },
            timescale,
        });
        for parts in &mut self.parts {
            for place in &places {
                parts.places.know(Place {
                    tick: scale(place.tick, parts.timescale, timescale),
                    byte: place.byte,
                });
            }
        }
        Some(())
    }
}

/// Where fragments of a track start that something in them can be decoded from,
/// as one part of [`Mp4File::last_index`] has it.
fn places_of(tfra: &[u8]) -> Option<(u32, Vec<Place>)> {
    let (version, _, mut fields) = Fields::versioned(tfra)?;
    let (track, lens, count) = (fields.u32()?, fields.u32()?, fields.u32()?);
    let places = (0..count).map_while(|_| {
        let place = Place {
            tick: fields.number(version == 1)?,
            byte: fields.number(version == 1)?,
        };
        // Which of its samples that is, in three numbers of 1 to 4 bytes.
        for len in [lens >> 4, lens >> 2, lens] {
            fields.u8()?;
            fields.take((len & 3) as usize)?;
        }
        Some(place)
    });
    Some((track, places.collect()))
}

/// What a track has next: when, in microseconds since the file's start, and
/// where in the file.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ahead {
    pub(crate) time: u64,
    pub(crate) byte: u64,
}

/// What came of going on by a step.
pub(crate) enum Step {
    /// The next sample, and what it has.
    Sample(Sample, Box<[u8]>),
    /// Nothing, yet.
    Nothing,
    /// The edit has no more: the next one is to be gone to.
    EditEnds,
}

/// A track, gone through as its edits say it is played.
pub(crate) struct Walk {
    pub(crate) track: Track,
    /// Which of its edits it is in.
    edit: usize,
    cursor: Cursor,
    fragments: Option<Fragments>,
}

struct Fragments {
    track: u32,
    defaults: Defaults,
    first: Place,
    /// What is read next; none at the end.
    next: Option<Place>,
    /// The one it is in, and which of its samples is next.
    fragment: Fragment,
    at: usize,
    /// How much later than it is decoded any sample is shown at least, of those
    /// that were read.
    least_offset: i32,
}

impl Walk {
    pub(crate) fn new(track: Track, file: &mut Mp4File) -> Self {
        let fragments = track.fragments.zip(file.start).map(|(defaults, byte)| {
            let first = Place {
                tick: track.table.len(),
                byte,
            };
            file.parts.push(Parts {
                track: track.id,
                timescale: track.timescale,
                places: Places::new(first),
            });
            Fragments {
                track: track.id,
                defaults,
                first,
                next: Some(first),
                fragment: Fragment::default(),
                at: 0,
                least_offset: 0,
            }
        });
        Self {
            track,
            edit: 0,
            cursor: Cursor::default(),
            fragments,
        }
    }

    /// The edit that it is in; none at the end.
    pub(crate) fn edit(&self) -> Option<&Edit> {
        self.track.edits.get(self.edit)
    }

    pub(crate) fn next_edit(&self) -> usize {
        self.edit.saturating_add(1)
    }

    /// Which edit is played at `tick` of what is played of the track, and how far
    /// into it that is.
    pub(crate) fn edit_at(&self, tick: u64) -> (usize, u64) {
        let edits = &self.track.edits;
        let after = edits.partition_point(|edit| edit.at <= tick);
        let edit = after.saturating_sub(1);
        let at = edits.get(edit).map_or(0, |edit| edit.at);
        (edit, tick.saturating_sub(at))
    }

    /// The next sample, if it is known without reading on.
    pub(crate) fn sample(&self) -> Option<Sample> {
        let of_table = self.track.table.next(&mut self.cursor.clone());
        of_table.or_else(|| {
            let fragments = self.fragments.as_ref()?;
            fragments.fragment.samples.get(fragments.at).copied()
        })
    }

    /// The same, and it is gone past.
    pub(crate) fn next(&mut self) -> Option<Sample> {
        let of_table = self.track.table.next(&mut self.cursor);
        of_table.or_else(|| {
            let fragments = self.fragments.as_mut()?;
            let sample = *fragments.fragment.samples.get(fragments.at)?;
            fragments.at = fragments.at.saturating_add(1);
            Some(sample)
        })
    }

    fn next_box(&self) -> Option<Place> {
        self.fragments.as_ref()?.next
    }

    /// Where what is next is, or what has to be read for it first.
    pub(crate) fn place(&self) -> Option<Place> {
        let sample = self.sample().map(|sample| Place {
            tick: sample.shown(),
            byte: sample.from,
        });
        sample.or(self.next_box())
    }

    /// Goes past what comes before the next sample; false if there is no more.
    pub(crate) fn read(&mut self, file: &mut Mp4File) -> Result<bool, ReadError> {
        let more = self.next_box().is_some();
        if let Some(fragments) = &mut self.fragments {
            fragments.read(file)?;
        }
        Ok(more)
    }

    /// What is next of it; none at the end.
    pub(crate) fn ahead(&self) -> Option<Ahead> {
        let (edit, next) = self.next_place()?;
        let since = next.tick.saturating_sub(edit.media.start);
        let tick = edit.at.saturating_add(since);
        Some(Ahead {
            time: scale(tick, MICROSECONDS, self.track.timescale),
            byte: next.byte,
        })
    }

    /// From when on, since the file's start, any that follows is shown; none at
    /// the end.
    pub(crate) fn shown_from(&self) -> Option<Duration> {
        let (edit, next) = self.next_place()?;
        // One that is decoded later may be shown before it.
        let least = i64::from(self.least_offset());
        let first = next.tick.saturating_add_signed(least);
        let since = first.min(edit.media.end).saturating_sub(edit.media.start);
        let tick = edit.at.saturating_add(since);
        Some(time_of(tick, self.track.timescale))
    }

    /// When what is next is decoded, and where that is, or what is read first to
    /// know; and which edit that is in.
    fn next_place(&self) -> Option<(&Edit, Place)> {
        let edit = self.edit()?;
        let sample = self.sample().map(|sample| Place {
            tick: sample.start,
            byte: sample.byte,
        });
        // Nothing is read to go to the next edit.
        let end = Place {
            tick: edit.media.end,
            byte: 0,
        };
        let is_last = self.next_edit() >= self.track.edits.len();
        let end = (!is_last).then_some(end);
        Some((edit, sample.or(self.next_box()).or(end)?))
    }

    /// How much later than it is decoded any sample is shown at least, of those
    /// that are known.
    fn least_offset(&self) -> i32 {
        let least = self.track.least_offset;
        let fragments = self.fragments.as_ref();
        fragments.map_or(least, |fragments| fragments.least_offset.min(least))
    }

    /// Does what is next.
    pub(crate) fn step(&mut self, file: &mut Mp4File) -> Result<Step, ReadError> {
        let Some(sample) = self.next() else {
            let more = self.read(file)?;
            return Ok(if more { Step::Nothing } else { Step::EditEnds });
        };
        let end = self.edit().map_or(0, |edit| edit.media.end);
        // Those after it may be shown before it.
        let least = i64::from(self.least_offset());
        if sample.start.saturating_add_signed(least) >= end {
            return Ok(Step::EditEnds);
        }
        let Some(data) = file.data(&sample)? else {
            // Whatever is left of the file may be of others.
            self.edit = usize::MAX;
            return Ok(Step::Nothing);
        };
        Ok(Step::Sample(sample, data))
    }

    /// What is next is a second before `since` ticks into edit `edit`. That is
    /// more than any codec of sound needs: the bytes of a frame of MP3 may be in
    /// those before it, AAC has what its upper half is made of only now and then.
    pub(crate) fn seek(
        &mut self,
        edit: usize,
        since: u64,
        file: &mut Mp4File,
    ) -> Result<(), ReadError> {
        self.edit = edit;
        let Some(edit) = self.edit() else {
            return Ok(());
        };
        let tick = edit.media.start.saturating_add(since);
        let tick = tick.saturating_sub(u64::from(self.track.timescale));
        self.cursor = self.track.table.find(tick);
        match &mut self.fragments {
            Some(fragments) => fragments.seek(tick, file),
            None => Ok(()),
        }
    }

    /// What is next is the last picture before that is made from no other; the
    /// first one of all if there is none.
    pub(crate) fn seek_key(
        &mut self,
        edit: usize,
        since: u64,
        file: &mut Mp4File,
    ) -> Result<(), ReadError> {
        self.edit = edit;
        let Some(edit) = self.edit() else {
            return Ok(());
        };
        // The last one is there until its end, and after it.
        let last = edit.media.end.saturating_sub(1);
        let tick = edit.media.start.saturating_add(since).min(last);
        if let Some(fragments) = &mut self.fragments {
            if fragments.seek_key(tick, file)? {
                self.cursor = self.track.table.find(u64::MAX);
                return Ok(());
            }
            fragments.restart(Some(fragments.first));
        }
        self.cursor = self.track.table.find_key(tick).unwrap_or_default();
        Ok(())
    }

    /// When the last fragment ends: a file that was written as it was recorded
    /// doesn't say it. Some have an index by which to find that one; of others it
    /// is a guess, as if all were like the first. For before anything is read.
    pub(crate) fn guess_end(&mut self, file: &mut Mp4File) -> Result<Option<u64>, ReadError> {
        let len = file.bytes.source().byte_len();
        let Some((len, fragments)) = len.zip(self.fragments.as_mut()) else {
            return Ok(None);
        };
        while fragments.next.is_some() && !fragments.read(file)? {}
        let (from, to) = if let Some(said) = &file.said {
            let by_track = |place: Place| Place {
                tick: scale(place.tick, self.track.timescale, said.timescale),
                byte: place.byte,
            };
            (by_track(said.from), by_track(said.to))
        } else {
            let Some(first) = fragments.fragment.samples.first() else {
                return Ok(Some(self.track.end));
            };
            let is_all = self.track.table.len() == 0;
            let from = Place {
                tick: if is_all { first.shown() } else { 0 },
                byte: fragments.first.byte,
            };
            let mut enough = 0;
            if file.can_jump() {
                let end = fragments.find_end(file, len)?;
                if end.is_some() {
                    return Ok(end);
                }
                enough = u64::from(self.track.timescale).saturating_mul(GUESSED_BY);
            }
            let to = Place {
                tick: fragments.read_to(from.tick.saturating_add(enough), file)?,
                byte: fragments.next.map_or(len, |next| next.byte),
            };
            (from, to)
        };
        let ticks = to.tick.saturating_sub(from.tick);
        let bytes = to.byte.saturating_sub(from.byte);
        let all = len.saturating_sub(from.byte);
        // Another index may be last, which has nothing of it.
        if all.saturating_sub(bytes) <= all / 16 {
            return Ok(Some(to.tick));
        }
        let ticks = u128::from(ticks)
            .saturating_mul(u128::from(all))
            .checked_div(u128::from(bytes))
            .and_then(|ticks| u64::try_from(ticks).ok());
        Ok(ticks.map(|ticks| from.tick.saturating_add(ticks)))
    }
}

impl Fragments {
    /// What is read next is what is at `place`.
    fn restart(&mut self, place: Option<Place>) {
        self.next = place;
        (self.fragment, self.at) = (Fragment::default(), 0);
    }

    /// Goes past the next box, if there is one. True if that is the index of
    /// samples of the track, which come next then.
    fn read(&mut self, file: &mut Mp4File) -> Result<bool, ReadError> {
        let Some(Place { mut tick, byte }) = self.next else {
            return Ok(false);
        };
        let next = file.pass(byte)?;
        let moof = file.moof.as_ref().filter(|moof| moof.place == byte);
        let fragment =
            moof.map(|moof| Fragment::read(&moof.data, byte, self.track, self.defaults, tick));
        let mut has_some = false;
        if let Some(fragment) = fragment {
            tick = fragment.end;
            if let Some(first) = fragment.samples.first() {
                let tick = first.start;
                file.know(self.track, Place { tick, byte });
                self.least_offset = self.least_offset.min(fragment.least_offset());
                (self.fragment, self.at) = (fragment, 0);
                has_some = true;
            }
        }
        self.next = next.map(|byte| Place { tick, byte });
        Ok(has_some)
    }

    /// Reads on until what was read is shown to `tick`, or to the end. When the
    /// last of it ends.
    fn read_to(&mut self, tick: u64, file: &mut Mp4File) -> Result<u64, ReadError> {
        let mut end = self.fragment.shown_end();
        while end < tick && self.next.is_some() {
            if self.read(file)? {
                end = end.max(self.fragment.shown_end());
            }
        }
        Ok(end)
    }

    /// When the last one ends, if there is an index of them at the end of the
    /// file, which is `len` long.
    fn find_end(&mut self, file: &mut Mp4File, len: u64) -> Result<Option<u64>, ReadError> {
        let index = file.last_index(len)?;
        let places = index.iter().find(|(track, _)| *track == self.track);
        let Some(last) = places.and_then(|(_, places)| places.last()) else {
            return Ok(None);
        };
        file.pass(last.byte)?;
        let moof = file.moof.as_ref().filter(|moof| moof.place == last.byte);
        if moof.is_none_or(|moof| Fragment::start(&moof.data, self.track).is_none()) {
            // It is of another file, which this one was made from. Or only those
            // before one say when it starts: what the index has is when the
            // first picture is shown, which may be later.
            return Ok(None);
        }
        self.restart(Some(*last));
        for (track, places) in index {
            if let Some(parts) = file.parts.iter_mut().find(|parts| parts.track == track) {
                parts.places.know_all(places.into_iter());
            }
        }
        self.read_to(u64::MAX, file).map(Some)
    }

    /// What is next is the sample that plays at `tick`; if there is none, about
    /// the last.
    fn seek(&mut self, tick: u64, file: &mut Mp4File) -> Result<(), ReadError> {
        for back in 0..2 {
            self.restart(file.before(self.track, tick, back));
            // One that starts right then is read in its turn.
            while self.next.is_some_and(|next| next.tick < tick) {
                self.read(file)?;
            }
            let first = self.fragment.samples.first();
            if first.is_none_or(|first| first.start <= tick) {
                break;
            }
            // What the file says is where the picture starts: the sound that
            // goes with it may be in the part before that.
        }
        let samples = &self.fragment.samples;
        let after = samples.partition_point(|sample| sample.start <= tick);
        self.at = after.saturating_sub(1);
        Ok(())
    }

    /// What is next is the last picture that is shown at `tick` or before and is
    /// made from no other. False if there is none; it is anywhere then.
    fn seek_key(&mut self, tick: u64, file: &mut Mp4File) -> Result<bool, ReadError> {
        let mut back = 0_usize;
        while let Some(from) = file.before(self.track, tick, back) {
            self.restart(Some(from));
            let mut found = None;
            while let Some(next) = self.next.filter(|next| next.tick <= tick) {
                if self.read(file)? && self.fragment.key(tick).is_some() {
                    found = Some(next);
                }
            }
            if let Some(found) = found {
                self.restart(Some(found));
                self.read(file)?;
                self.at = self.fragment.key(tick).unwrap_or(0);
                return Ok(true);
            }
            if from == self.first {
                break;
            }
            // Twice as far: there may be a fragment for each picture.
            back = back.saturating_mul(2).saturating_add(1);
        }
        Ok(false)
    }
}
