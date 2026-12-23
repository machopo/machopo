//! MP3 files taken apart (Chromium has FFmpeg's `mp3dec.c`).
//!
//! Such a file is one frame after the other, and none says when it is played.
//! The time of one is known if all before it were gone through; where one of a
//! later time is can be guessed only. Once a guess was made, what follows it
//! keeps the times that it was given, so that going back leads to what was heard
//! then.

use std::ops::Range;

use crate::audio::{AudioCodec, AudioConfig, AudioTrack, Demuxer, Packet, Sought};
use crate::bytes::Bytes;
use crate::mp3_frame::{FrameHeader, HEADER, Info, Place};
use crate::{Error, Jumps, ReadError};

/// How far into the file its first frame is looked for (FFmpeg's).
const FIRST_WITHIN: u64 = 64 * 1024;

/// The MPEG frames a file's length is guessed by, if it doesn't say it.
const GUESSED_BY: usize = 16;

/// How much may be after the sound of a file so short that it is all looked at
/// for that: tags.
const TAGS: u64 = 16 * 1024;

/// More than a frame has, with the header of the next.
const MOST_FRAME: u64 = 2_048;

/// The most places that are kept of a part of a file: of 18 hours, if it is one
/// for each second. Of a longer one there is one for each two seconds then, and
/// so on.
const MOST_PLACES: usize = 1 << 16;

pub(crate) struct Mp3Demuxer {
    bytes: Bytes,
    /// Its first frame's, which the others are like.
    header: FrameHeader,
    audio: AudioTrack,
    /// The frames that are decoded are more than the track's: so many come
    /// before it, and after it these, if it is known which.
    delay: u64,
    padding: Range<u64>,
    /// What guesses are made by.
    guesses: Vec<Place>,
    /// What was gone through from the start on.
    known: Part,
    /// And from the last guess on.
    guessed: Option<Part>,
    /// Which of the two it is in, and what is next there.
    after_guess: bool,
    next: Place,
}

/// A part of the file that was gone through.
struct Part {
    /// Some of its places, from its start on, at least so many frames apart.
    places: Vec<Place>,
    apart: u64,
    end: Place,
}

impl Part {
    fn new(start: Place, sample_rate: u32) -> Self {
        Self {
            places: vec![start],
            apart: u64::from(sample_rate),
            end: start,
        }
    }

    fn reach(&mut self, place: Place) {
        if place.frame <= self.end.frame {
            return;
        }
        self.end = place;
        let last = self.places.last().map_or(0, |last| last.frame);
        if place.frame < last.saturating_add(self.apart) {
            return;
        }
        if self.places.len() >= MOST_PLACES {
            let mut even = false;
            self.places.retain(|_| {
                even = !even;
                even
            });
            self.apart = self.apart.saturating_mul(2);
        }
        self.places.push(place);
    }

    /// The last place that is known before `frame`, or there, if this part has
    /// it.
    fn before(&self, frame: u64) -> Option<Place> {
        if frame > self.end.frame {
            return None;
        }
        let after = self.places.partition_point(|place| place.frame <= frame);
        self.places.get(after.checked_sub(1)?).copied()
    }
}

impl Mp3Demuxer {
    /// Of the file that `bytes` has from `start` on.
    pub(crate) fn open(mut bytes: Bytes, start: u64) -> Result<Self, Error> {
        let (start, header) = find(&mut bytes, start..start.saturating_add(FIRST_WITHIN), None)
            .map_err(Error::Read)?
            .ok_or(Error::NotSupported)?;
        let len = bytes.source().byte_len();
        let first = bytes.at(start, header.len).map_err(Error::Read)?;
        let info = Info::parse(first, &header);
        let has_info = info.is_some();
        let mut info = info.unwrap_or_default();
        info.mpeg_frames = info.mpeg_frames.filter(|frames| *frames != 0);
        if let (Some(told), Some(len)) = (info.bytes, len) {
            let len = len.saturating_sub(start);
            // Several files in one, or a part of one: it doesn't go for all of
            // it.
            if u64::from(told).abs_diff(len) > len / 16 {
                (info.mpeg_frames, info.bytes) = (None, None);
                info.places.clear();
            }
        }

        let frame_len = if has_info { header.len as u64 } else { 0 };
        let first = Place {
            frame: 0,
            byte: start.saturating_add(frame_len),
        };
        let end = info
            .bytes
            .map(|bytes| start.saturating_add(u64::from(bytes)))
            .or(len);
        let told = info
            .mpeg_frames
            .map(|frames| u64::from(frames).saturating_mul(header.frames()));
        let delay = u64::from(info.delay);
        let padding = told.map_or(0..0, |all| all.saturating_sub(u64::from(info.padding))..all);
        let all = match (told, end) {
            (None, Some(end)) => {
                guess_frames(&mut bytes, &header, first.byte, end).map_err(Error::Read)?
            }
            (told, _) => told,
        };

        let mut guesses = info.places;
        for place in &mut guesses {
            place.byte = place.byte.saturating_add(start);
        }
        if let (Some(frame), Some(byte)) = (all, end) {
            guesses.retain(|place| place.frame < frame && place.byte < byte);
            guesses.push(Place { frame, byte });
        }
        let played = if told.is_some() {
            padding.start
        } else {
            all.unwrap_or(0)
        };
        Ok(Self {
            bytes,
            audio: AudioTrack {
                config: AudioConfig {
                    codec: AudioCodec::Mp3,
                    sample_rate: header.sample_rate,
                    channels: header.channels,
                    extra_data: Box::default(),
                },
                frames: all.map(|_| played.saturating_sub(delay)),
            },
            delay,
            padding,
            guesses,
            known: Part::new(first, header.sample_rate),
            guessed: None,
            after_guess: false,
            next: first,
            header,
        })
    }

    /// Where `frame` should be, if that can be told at all.
    fn guess(&self, frame: u64) -> Option<u64> {
        let after = self.guesses.partition_point(|place| place.frame <= frame);
        let Some(to) = self.guesses.get(after) else {
            return self.guesses.last().map(|end| end.byte);
        };
        // One that says nothing but how long it is has no place before it: what
        // was gone through says then how the rest is.
        let from = after
            .checked_sub(1)
            .and_then(|before| self.guesses.get(before))
            .copied()
            .unwrap_or(self.known.end);
        let part = u128::from(frame.saturating_sub(from.frame));
        let frames = u128::from(to.frame.saturating_sub(from.frame));
        let bytes = u128::from(to.byte.saturating_sub(from.byte));
        let bytes = part.saturating_mul(bytes).checked_div(frames).unwrap_or(0);
        Some(from.byte.saturating_add(u64::try_from(bytes).ok()?))
    }

    /// Goes on through what is known, up to `frame`, as far as the file is
    /// there; or as it comes, if all of it has to come before `frame` does.
    fn know(&mut self, frame: u64) -> Result<(), ReadError> {
        let mut place = self.known.end;
        // Whatever starts before this, there is all of it.
        let source = self.bytes.source();
        let mut there = if source.can_jump() == Jumps::No {
            u64::MAX
        } else {
            source.available(place.byte)
        };
        if source.byte_len() != Some(there) {
            there = there.saturating_sub(MOST_FRAME);
        }
        while place.frame < frame && place.byte < there {
            let Some((start, header)) = self.frame_from(place.byte, there)? else {
                break;
            };
            let sound = Info::parse(self.bytes.at(start, header.len)?, &header).is_none();
            place.byte = start.saturating_add(header.len as u64);
            if sound {
                place.frame = place.frame.saturating_add(header.frames());
                self.known.reach(place);
            }
        }
        Ok(())
    }

    /// The frame at `byte`, or if there is none, the first after it that starts
    /// before `end`.
    fn frame_from(&mut self, byte: u64, end: u64) -> Result<Option<(u64, FrameHeader)>, ReadError> {
        if let Some(header) = FrameHeader::parse(self.bytes.at(byte, HEADER)?) {
            return Ok(Some((byte, header)));
        }
        find(&mut self.bytes, byte..end, Some(&self.header))
    }
}

impl Demuxer for Mp3Demuxer {
    fn audio(&self) -> &AudioTrack {
        &self.audio
    }

    fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
        let (data, header) = loop {
            let found = self.frame_from(self.next.byte, u64::MAX);
            let Some((start, header)) = found.map_err(Error::Read)? else {
                return Ok(None);
            };
            let data = self.bytes.at(start, header.len).map_err(Error::Read)?;
            if data.len() < header.len {
                return Ok(None);
            }
            self.next.byte = start.saturating_add(header.len as u64);
            // Of several files in one, each has its own.
            if Info::parse(data, &header).is_none() {
                break (data.into(), header);
            }
        };
        let (first, frames) = (self.next.frame, header.frames());
        let end = first.saturating_add(frames);
        self.next.frame = end;
        match &mut self.guessed {
            Some(part) if self.after_guess => part.reach(self.next),
            _ => self.known.reach(self.next),
        }

        let skip_start = self.delay.saturating_sub(first).min(frames);
        let skip_end = if self.after_guess || end > self.padding.end {
            0
        } else {
            end.saturating_sub(self.padding.start).min(frames)
        };
        let short = |frames| u32::try_from(frames).unwrap_or(u32::MAX);
        Ok(Some(Packet {
            data,
            start: first.saturating_add(skip_start).saturating_sub(self.delay),
            skip_start: short(skip_start),
            skip_end: short(skip_end),
        }))
    }

    fn place(&self) -> Option<(u64, u64)> {
        let frame = self.next.frame.saturating_sub(self.delay);
        Some((frame, self.next.byte))
    }

    fn seek(&mut self, to: u64) -> Result<Sought, Error> {
        // A frame may have some of its bytes in those before it, and sounds
        // into the next. A second is more than that.
        let from = to
            .saturating_add(self.delay)
            .saturating_sub(u64::from(self.header.sample_rate));
        self.know(from).map_err(Error::Read)?;
        if let Some(place) = self.known.before(from) {
            (self.next, self.after_guess) = (place, false);
            return Ok(Sought::Exactly);
        }
        if let Some(place) = self.guessed.as_ref().and_then(|part| part.before(from)) {
            (self.next, self.after_guess) = (place, true);
            return Ok(Sought::About);
        }
        let Some(byte) = self.guess(from) else {
            // There is no other way than through all that is before it.
            (self.next, self.after_guess) = (self.known.end, false);
            return Ok(Sought::Exactly);
        };
        let found = find(&mut self.bytes, byte..u64::MAX, Some(&self.header));
        let byte = found.map_err(Error::Read)?.map_or(byte, |(byte, _)| byte);
        self.next = Place { frame: from, byte };
        self.guessed = Some(Part::new(self.next, self.header.sample_rate));
        self.after_guess = true;
        Ok(Sought::About)
    }
}

/// The first frame that starts at one of the bytes `within`, is like `like`, and
/// has another one like it after it, unless the file ends there: a few bytes
/// that look like a frame's start are anywhere.
fn find(
    bytes: &mut Bytes,
    within: Range<u64>,
    like: Option<&FrameHeader>,
) -> Result<Option<(u64, FrameHeader)>, ReadError> {
    for start in within {
        let head = bytes.at(start, HEADER)?;
        if head.len() < HEADER {
            break;
        }
        let Some(header) = FrameHeader::parse(head) else {
            continue;
        };
        if like.is_some_and(|like| !like.is_like(&header)) {
            continue;
        }
        let with_next = bytes.at(start, header.len.saturating_add(HEADER))?;
        let Some((_, next)) = with_next.split_at_checked(header.len) else {
            continue;
        };
        if next.len() < HEADER || FrameHeader::parse(next).is_some_and(|next| header.is_like(&next))
        {
            return Ok(Some((start, header)));
        }
    }
    Ok(None)
}

/// How many frames of sound there are from `start` to `end`, if all of it is
/// like the first of it: a file that doesn't say is seldom of a changing bit
/// rate.
fn guess_frames(
    bytes: &mut Bytes,
    like: &FrameHeader,
    start: u64,
    end: u64,
) -> Result<Option<u64>, ReadError> {
    let (mut frames, mut at) = (0_u64, start);
    for _ in 0..GUESSED_BY {
        let head = bytes.at(at, HEADER)?;
        let header =
            FrameHeader::parse(head).filter(|header| at.saturating_add(header.len as u64) <= end);
        let Some(header) = header else {
            if find(bytes, at..at.saturating_add(TAGS), Some(like))?.is_none() {
                return Ok(Some(frames));
            }
            break;
        };
        frames = frames.saturating_add(header.frames());
        at = at.saturating_add(header.len as u64);
    }
    let all = u128::from(end.saturating_sub(start)).saturating_mul(u128::from(frames));
    let frames = all.checked_div(u128::from(at.saturating_sub(start)));
    Ok(frames.and_then(|frames| u64::try_from(frames).ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_part_keeps_fewer_places() {
        // 60 hours, a frame at a time.
        let mut part = Part::new(Place { frame: 0, byte: 0 }, 44_100);
        let place = |at: u64| Place {
            frame: at * 1_152,
            byte: at * 417,
        };
        let count = 60 * 3_600 * 44_100 / 1_152;
        for at in 1..=count {
            part.reach(place(at));
            assert!(part.places.len() <= MOST_PLACES);
        }
        assert!(part.places.len() > MOST_PLACES / 4);
        assert_eq!(part.before(place(count).frame + 1), None);
        for at in (0..=count).step_by(999) {
            let frame = place(at).frame;
            let before = part.before(frame).unwrap();
            assert_eq!(before, place(before.frame / 1_152));
            // It is one for each four seconds by now.
            assert!(before.frame <= frame && frame - before.frame < 5 * 44_100);
        }
    }
}
