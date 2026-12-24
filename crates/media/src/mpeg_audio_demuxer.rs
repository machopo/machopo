//! Files of MP3 and of AAC taken apart that have nothing around their frames
//! (Chromium has FFmpeg's `mp3dec.c` and `aacdec.c`).
//!
//! Such a file is one frame after the other, and none says when it is played.
//! The time of one is known if all before it were gone through; where one of a
//! later time is can be guessed only. Once a guess was made, what follows it
//! keeps the times that it was given, so that going back leads to what was heard
//! then.

use std::ops::Range;

use crate::adts::AdtsHeader;
use crate::audio::{AudioCodec, AudioConfig, AudioPacket, AudioTrack};
use crate::bytes::Bytes;
use crate::demuxer::{Demuxer, Packet, Sought};
use crate::ffmpeg_audio_decoder::AacForm;
use crate::mp3_frame::{FrameHeader, Info, Place};
use crate::{Error, Jumps, ReadError};

/// How far into the file its first frame is looked for (FFmpeg's).
const FIRST_WITHIN: u64 = 64 * 1024;

/// How much may be after the sound of a file so short that it is all looked at
/// for that: tags.
const TAGS: u64 = 16 * 1024;

/// How much of a frame says how long it is, at most.
const HEADER: usize = AdtsHeader::LEN;

/// The most places that are kept of a part of a file: of 18 hours, if it is one
/// for each second. Of a longer one there is one for each two seconds then, and
/// so on.
const MOST_PLACES: usize = 1 << 16;

/// How a frame starts.
#[derive(Clone, Copy)]
enum Frame {
    Mp3(FrameHeader),
    Aac(AdtsHeader),
}

impl Frame {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let mp3 = FrameHeader::parse(bytes).map(Self::Mp3);
        mp3.or_else(|| AdtsHeader::parse(bytes).map(Self::Aac))
    }

    /// Whether a file of frames like this one may have `other`.
    fn is_like(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Mp3(this), Self::Mp3(other)) => this.is_like(other),
            (Self::Aac(this), Self::Aac(other)) => this.config == other.config,
            _ => false,
        }
    }

    /// The one like it that `bytes` start with.
    fn next(&self, bytes: &[u8]) -> Option<Self> {
        Self::parse(bytes).filter(|next| self.is_like(next))
    }

    /// How long all of it is.
    fn len(&self) -> usize {
        match self {
            Self::Mp3(header) => header.len,
            Self::Aac(header) => header.len,
        }
    }

    /// How many of them a file's length is guessed by, if it doesn't say it.
    /// Those of AAC are seldom all as long.
    fn guessed_by(&self) -> usize {
        match self {
            Self::Mp3(_) => 16,
            Self::Aac(_) => 128,
        }
    }

    /// More than any like it has, with the header of the next.
    fn most(&self) -> u64 {
        match self {
            Self::Mp3(_) => 2_048,
            Self::Aac(_) => 8_208,
        }
    }

    /// How many frames of sound it is decoded to. One of AAC doesn't say it: it
    /// is `aac`.
    fn frames(&self, aac: u64) -> u64 {
        match self {
            Self::Mp3(header) => header.frames(),
            Self::Aac(_) => aac,
        }
    }

    /// What `frame`, all of it, says of the file, if it isn't sound.
    fn info(&self, frame: &[u8]) -> Option<Info> {
        match self {
            Self::Mp3(header) => Info::parse(frame, header),
            Self::Aac(_) => None,
        }
    }

    /// What `frame`, all of it, has for the decoder.
    fn data<'a>(&self, frame: &'a [u8]) -> &'a [u8] {
        match self {
            Self::Mp3(_) => frame,
            Self::Aac(header) => frame.get(header.header..).unwrap_or_default(),
        }
    }
}

pub(crate) struct MpegAudioDemuxer {
    bytes: Bytes,
    /// Its first frame's, which the others are like.
    header: Frame,
    /// How many frames of sound each has, if it is AAC.
    aac: u64,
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

impl MpegAudioDemuxer {
    /// Of the file that `bytes` has from `start` on.
    pub(crate) fn open(mut bytes: Bytes, start: u64) -> Result<Self, Error> {
        let (start, header) = find(&mut bytes, start..start.saturating_add(FIRST_WITHIN), None)
            .map_err(Error::Read)?
            .ok_or(Error::NotSupported)?;
        let len = bytes.source().byte_len();
        let first = bytes.at(start, header.len()).map_err(Error::Read)?;
        let (config, aac) = match header {
            Frame::Mp3(header) => {
                let config = AudioConfig {
                    codec: AudioCodec::Mp3,
                    sample_rate: header.sample_rate,
                    channels: header.channels,
                    extra_data: Box::default(),
                };
                (config, 0)
            }
            Frame::Aac(aac) => {
                let form =
                    AacForm::of(&aac.config, header.data(first)).ok_or(Error::NotSupported)?;
                let config = AudioConfig {
                    codec: AudioCodec::Aac,
                    sample_rate: form.sample_rate,
                    channels: form.channels,
                    extra_data: aac.config.into(),
                };
                (config, u64::from(form.frames))
            }
        };
        let info = header.info(first);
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

        let frame_len = if has_info { header.len() as u64 } else { 0 };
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
            .map(|frames| u64::from(frames).saturating_mul(header.frames(aac)));
        let delay = u64::from(info.delay);
        let padding = told.map_or(0..0, |all| all.saturating_sub(u64::from(info.padding))..all);
        let all = match (told, end) {
            (None, Some(end)) => {
                guess_frames(&mut bytes, &header, aac, first.byte..end).map_err(Error::Read)?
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
        let known = Part::new(first, config.sample_rate);
        Ok(Self {
            bytes,
            audio: AudioTrack {
                frames: all.map(|_| played.saturating_sub(delay)),
                config,
            },
            delay,
            padding,
            guesses,
            known,
            guessed: None,
            after_guess: false,
            next: first,
            header,
            aac,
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
            there = there.saturating_sub(self.header.most());
        }
        while place.frame < frame && place.byte < there {
            let Some((start, header)) = self.frame_from(place.byte, there)? else {
                break;
            };
            let sound = header.info(self.bytes.at(start, header.len())?).is_none();
            place.byte = start.saturating_add(header.len() as u64);
            if sound {
                place.frame = place.frame.saturating_add(header.frames(self.aac));
                self.known.reach(place);
            }
        }
        Ok(())
    }

    /// The frame at `byte`, or if there is none, the first after it that starts
    /// before `end`.
    fn frame_from(&mut self, byte: u64, end: u64) -> Result<Option<(u64, Frame)>, ReadError> {
        if let Some(header) = self.header.next(self.bytes.at(byte, HEADER)?) {
            return Ok(Some((byte, header)));
        }
        find(&mut self.bytes, byte..end, Some(&self.header))
    }
}

impl Demuxer for MpegAudioDemuxer {
    fn audio(&self) -> Option<&AudioTrack> {
        Some(&self.audio)
    }

    fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
        let (data, header) = loop {
            let found = self.frame_from(self.next.byte, u64::MAX);
            let Some((start, header)) = found.map_err(Error::Read)? else {
                return Ok(None);
            };
            let frame = self.bytes.at(start, header.len()).map_err(Error::Read)?;
            if frame.len() < header.len() {
                return Ok(None);
            }
            self.next.byte = start.saturating_add(header.len() as u64);
            // Of several files in one, each has its own.
            if header.info(frame).is_none() {
                break (header.data(frame).into(), header);
            }
        };
        let (first, frames) = (self.next.frame, header.frames(self.aac));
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
        Ok(Some(Packet::Audio(AudioPacket {
            data,
            start: first.saturating_add(skip_start).saturating_sub(self.delay),
            skip_start: short(skip_start),
            skip_end: short(skip_end),
        })))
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
            .saturating_sub(u64::from(self.audio.config.sample_rate));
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
        self.guessed = Some(Part::new(self.next, self.audio.config.sample_rate));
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
    like: Option<&Frame>,
) -> Result<Option<(u64, Frame)>, ReadError> {
    for start in within {
        let head = bytes.at(start, HEADER)?;
        if head.len() < HEADER {
            break;
        }
        let Some(header) = Frame::parse(head) else {
            continue;
        };
        if like.is_some_and(|like| !like.is_like(&header)) {
            continue;
        }
        let with_next = bytes.at(start, header.len().saturating_add(HEADER))?;
        let Some((_, next)) = with_next.split_at_checked(header.len()) else {
            continue;
        };
        if next.len() < HEADER || header.next(next).is_some() {
            return Ok(Some((start, header)));
        }
    }
    Ok(None)
}

/// How many frames of sound there are `within`, if all of it is like the first
/// of it: a file that doesn't say is seldom of a changing bit
/// rate.
fn guess_frames(
    bytes: &mut Bytes,
    like: &Frame,
    aac: u64,
    within: Range<u64>,
) -> Result<Option<u64>, ReadError> {
    let (mut frames, mut at) = (0_u64, within.start);
    for _ in 0..like.guessed_by() {
        let head = bytes.at(at, HEADER)?;
        let is_whole = |header: &Frame| at.saturating_add(header.len() as u64) <= within.end;
        let header = like.next(head).filter(is_whole);
        let Some(header) = header else {
            if find(bytes, at..at.saturating_add(TAGS), Some(like))?.is_none() {
                return Ok(Some(frames));
            }
            break;
        };
        frames = frames.saturating_add(header.frames(aac));
        at = at.saturating_add(header.len() as u64);
    }
    let all =
        u128::from(within.end.saturating_sub(within.start)).saturating_mul(u128::from(frames));
    let frames = all.checked_div(u128::from(at.saturating_sub(within.start)));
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
