//! What a page gives piece by piece (Chromium's `media::ChunkDemuxer`): the page
//! puts it together, and a player reads it as if it were a file whose tracks go side
//! by side.
//!
//! All of it is behind one lock, which is held for no longer than it takes to put a
//! frame where it belongs.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base::numerics::saturated_cast;

use crate::Error;
use crate::audio::{AudioPacket, AudioTrack};
use crate::audio_clock::frames;
use crate::demuxer::{Demuxer, Packet, Sought, Tracks};
use crate::frame_processor::{AppendMode, FrameProcessor};
use crate::mime::{self, Pushed};
use crate::mp4_stream_parser::Mp4StreamParser;
use crate::packet_times::{MICROSECONDS, PacketTimes, last_while, scale};
use crate::source_buffer_stream::{Ahead, ReadFrame, SourceBufferStream};
use crate::stream_parser::{CodedFrame, InitSegment, Parsed, StreamParser, TrackKind};
use crate::track_reader::TrackReader;
use crate::video::{VideoConfig, VideoPacket};
use crate::webm_stream_parser::WebmStreamParser;

/// How many bytes are taken apart at once, which is less than a millisecond's work:
/// a page's thread does it.
const SLICE: usize = 1024 * 1024;

/// What there is to do for a frame, however small it is, takes as long as so many
/// bytes.
const PER_FRAME: usize = 4 * 1024;

/// How much before a moment its sound is decoded from, in microseconds: see
/// `Walk::seek`.
const PREROLL: i64 = 1_000_000;

/// All that a page gives of one thing to play: a `MediaSource`'s part that isn't the
/// page's. Whoever has one has the same as the others.
#[derive(Clone)]
// An `Arc`, as a player's `Media` thread may be reading as the page drops it.
pub struct ChunkDemuxer(Arc<Mutex<Chunks>>);

struct Chunks {
    /// In the order in which they were added.
    buffers: Vec<Buffer>,
    /// How many there ever were.
    added: u64,
    /// What each of them has was known at some time: it is known what is played, and
    /// there won't be others.
    is_known: bool,
    played: Played,
    /// In seconds; NaN if nobody knows.
    duration: f64,
    is_ended: bool,
}

/// What is there of one `SourceBuffer`.
struct Buffer {
    id: u64,
    /// What it has, or had by turns: each once. None if it isn't known yet.
    inits: Vec<InitSegment>,
    sound: Option<SourceBufferStream>,
    pictures: Option<SourceBufferStream>,
}

/// Which buffers have what is played. One may be gone since.
#[derive(Default)]
struct Played {
    sound: Option<u64>,
    pictures: Option<u64>,
}

/// What a page gives of one `SourceBuffer` (Chromium's `media::SourceBufferState`).
/// It is gone as this is dropped.
///
/// Times are seconds.
pub struct SourceBufferState {
    chunks: ChunkDemuxer,
    id: u64,
    pushed: Pushed,
    parser: Box<dyn StreamParser>,
    processor: FrameProcessor,
    /// As the page set it, whatever became of it in microseconds.
    timestamp_offset: f64,
}

/// Why there is no other [`SourceBufferState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddError {
    /// Nothing of that type can be played, or it doesn't say enough.
    NotSupported,
    /// It is known by now what there is to play.
    TooMany,
}

impl Played {
    fn of(&self, kind: TrackKind) -> Option<u64> {
        match kind {
            TrackKind::Sound => self.sound,
            TrackKind::Pictures => self.pictures,
        }
    }
}

impl Buffer {
    fn is_known(&self) -> bool {
        !self.inits.is_empty()
    }

    /// Whether it may go on with `init`: that has the same tracks as it had till now,
    /// whatever they are of.
    fn has_tracks_of(&self, init: &InitSegment) -> bool {
        let tracks = |init: &InitSegment| (init.audio.is_some(), init.video.is_some());
        let first = self.inits.first();
        first.is_none_or(|first| tracks(first) == tracks(init))
    }

    fn stream(&mut self, kind: TrackKind) -> Option<&mut SourceBufferStream> {
        match kind {
            TrackKind::Sound => self.sound.as_mut(),
            TrackKind::Pictures => self.pictures.as_mut(),
        }
    }

    fn streams(&self) -> impl Iterator<Item = &SourceBufferStream> {
        self.sound.iter().chain(&self.pictures)
    }

    fn streams_mut(&mut self) -> impl Iterator<Item = &mut SourceBufferStream> {
        self.sound.iter_mut().chain(&mut self.pictures)
    }

    /// Where there is something of each of its tracks.
    fn buffered(&mut self, is_ended: bool) -> Vec<(i64, i64)> {
        let ranges = self.streams_mut();
        let ranges = ranges.map(|stream| stream.buffered().to_vec());
        intersection(ranges.collect(), is_ended)
    }
}

/// What is in each of `all`. If there is nothing more to come, the last of each go on
/// for as long as any of them.
fn intersection(all: Vec<Vec<(i64, i64)>>, is_ended: bool) -> Vec<(i64, i64)> {
    let ends = all.iter().filter_map(|ranges| ranges.last());
    let end = ends.map(|(_, end)| *end).max().unwrap_or(0);
    let mut common: Option<Vec<(i64, i64)>> = None;
    for mut ranges in all {
        if let Some(last) = ranges.last_mut().filter(|_| is_ended) {
            last.1 = end;
        }
        common = Some(match common {
            None => ranges,
            Some(common) => in_both(&common, &ranges),
        });
    }
    common.unwrap_or_default()
}

fn in_both(ranges: &[(i64, i64)], others: &[(i64, i64)]) -> Vec<(i64, i64)> {
    let mut both = Vec::new();
    let (mut ranges, mut others) = (ranges.iter().peekable(), others.iter().peekable());
    while let (Some(one), Some(other)) = (ranges.peek(), others.peek()) {
        let range = (one.0.max(other.0), one.1.min(other.1));
        if range.0 < range.1 {
            both.push(range);
        }
        if one.1 < other.1 {
            ranges.next();
        } else {
            others.next();
        }
    }
    both
}

impl Chunks {
    fn buffer(&mut self, id: u64) -> Option<&mut Buffer> {
        self.buffers.iter_mut().find(|buffer| buffer.id == id)
    }

    /// What is played of that; none if there is none, or it is gone.
    fn played(&mut self, kind: TrackKind) -> Option<&mut SourceBufferStream> {
        let id = self.played.of(kind)?;
        self.buffer(id)?.stream(kind)
    }

    fn ahead(&mut self, kind: TrackKind) -> Ahead {
        let stream = self.played(kind);
        stream.map_or(Ahead::Over, |stream| stream.ahead())
    }

    fn streams(&self) -> impl Iterator<Item = &SourceBufferStream> {
        self.buffers.iter().flat_map(Buffer::streams)
    }

    fn set_ended(&mut self, is_ended: bool) {
        self.is_ended = is_ended;
        for buffer in &mut self.buffers {
            for stream in buffer.streams_mut() {
                stream.set_ended(is_ended);
            }
        }
    }

    fn are_all_known(&self) -> bool {
        self.buffers.iter().all(Buffer::is_known)
    }

    /// Until when there is something of any track.
    fn end(&mut self) -> i64 {
        let streams = self.buffers.iter_mut().flat_map(Buffer::streams_mut);
        let ends = streams.filter_map(|stream| Some(stream.buffered().last()?.1));
        ends.max().unwrap_or(0)
    }

    /// Buffer `id` turns out to have what `init` says.
    fn know(&mut self, id: u64, init: InitSegment) {
        if self.duration.is_nan() {
            let duration = init.duration;
            self.duration = duration.map_or(f64::INFINITY, |duration| duration.as_secs_f64());
        }
        let Some(buffer) = self.buffer(id) else {
            return;
        };
        if !buffer.is_known() {
            let sound = init.audio.as_ref();
            buffer.sound = sound.map(|_| SourceBufferStream::new(TrackKind::Sound));
            let pictures = init.video.as_ref();
            buffer.pictures = pictures.map(|_| SourceBufferStream::new(TrackKind::Pictures));
        }
        let is_that = |one: &InitSegment| (&one.audio, &one.video) == (&init.audio, &init.video);
        let known = buffer.inits.iter().position(is_that);
        let at = known.unwrap_or(buffer.inits.len());
        if known.is_none() {
            buffer.inits.push(init);
        }
        for stream in buffer.streams_mut() {
            stream.set_init(at);
        }
        self.is_known = self.are_all_known();
    }
}

impl Default for ChunkDemuxer {
    fn default() -> Self {
        Self::new()
    }
}

impl ChunkDemuxer {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(Chunks {
            buffers: Vec::new(),
            added: 0,
            is_known: false,
            played: Played::default(),
            duration: f64::NAN,
            is_ended: false,
        })))
    }

    fn lock(&self) -> MutexGuard<'_, Chunks> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Another buffer, for files of the type `essence` (lowercase) with `codecs` as its
    /// `codecs` parameter: see [`mime::can_be_pushed`].
    pub fn add(&self, essence: &str, codecs: &str) -> Result<SourceBufferState, AddError> {
        let pushed = mime::pushed(essence, codecs).ok_or(AddError::NotSupported)?;
        let mut chunks = self.lock();
        if chunks.is_known {
            return Err(AddError::TooMany);
        }
        chunks.added = chunks.added.saturating_add(1);
        let id = chunks.added;
        chunks.buffers.push(Buffer {
            id,
            inits: Vec::new(),
            sound: None,
            pictures: None,
        });
        Ok(SourceBufferState {
            chunks: self.clone(),
            id,
            parser: parser_of(&pushed),
            pushed,
            processor: FrameProcessor::new(),
            timestamp_offset: 0.0,
        })
    }

    /// How many seconds there are of it, as the page says or as has turned out: NaN if
    /// that isn't known, and infinitely many if it doesn't end.
    pub fn duration(&self) -> f64 {
        self.lock().duration
    }

    /// The page says that it has so many, or as many as there are by now if that is
    /// more. Not if there is something that starts later: that has to be
    /// [removed](SourceBufferState::remove) first. Whether it has.
    pub fn set_duration(&self, duration: f64) -> bool {
        let mut chunks = self.lock();
        let last = chunks.streams().filter_map(SourceBufferStream::last).max();
        if last.is_some_and(|last| seconds(last) > duration) {
            return false;
        }
        chunks.duration = duration.max(seconds(chunks.end()));
        true
    }

    /// There is nothing more to come, until it [goes on](Self::reopen): it has as many
    /// seconds as there are, though that be none (where Chromium leaves it as it was).
    pub fn end_of_stream(&self) {
        let mut chunks = self.lock();
        chunks.set_ended(true);
        chunks.duration = seconds(chunks.end());
    }

    pub fn reopen(&self) {
        self.lock().set_ended(false);
    }

    /// From when until when there is something of all of it, in order: of all that is
    /// known, as a buffer may be there for long before anything comes for it.
    pub fn buffered(&self) -> Vec<(f64, f64)> {
        let chunks = &mut *self.lock();
        let is_ended = chunks.is_ended;
        let buffers = chunks.buffers.iter_mut();
        let buffers = buffers.filter(|buffer| buffer.is_known());
        let ranges = buffers.map(|buffer| buffer.buffered(is_ended));
        in_seconds(intersection(ranges.collect(), is_ended))
    }

    /// Reads it for a player, which plays the first of each of `tracks`. There is one at
    /// a time.
    pub(crate) fn reader(&self, tracks: Tracks) -> TrackReader {
        let chunks = self.clone();
        TrackReader::New(Box::new(move || chunks.demuxer(tracks)))
    }

    /// The same, once it is known what there is: none before that, which is no use if
    /// the page says that this was all.
    pub(crate) fn demuxer(&self, tracks: Tracks) -> Result<Option<Box<dyn Demuxer>>, Error> {
        let mut chunks = self.lock();
        if !chunks.is_known {
            return if chunks.is_ended {
                Err(Error::NotSupported)
            } else {
                Ok(None)
            };
        }
        let (mut sound, mut pictures) = (None, None);
        for buffer in &chunks.buffers {
            let Some(init) = buffer.inits.first() else {
                continue;
            };
            let audio = init
                .audio
                .as_ref()
                .map(|config| (buffer.id, config.clone()));
            let video = init
                .video
                .as_ref()
                .map(|config| (buffer.id, config.clone()));
            sound = sound.or(audio);
            pictures = pictures.or(video.filter(|_| tracks == Tracks::SoundAndPictures));
        }
        let (sound, audio) = sound.unzip();
        let (pictures, video) = pictures.unzip();
        if audio.is_none() && video.is_none() {
            return Err(Error::NotSupported);
        }
        chunks.played = Played { sound, pictures };
        drop(chunks);
        let audio = audio.map(|config| AudioTrack {
            config,
            frames: None,
        });
        let own_rate = audio.as_ref().map(|audio| audio.config.sample_rate);
        let mut reader = ChunkReader {
            chunks: self.clone(),
            played_at: own_rate.map(played_at),
            audio,
            video,
            is_told: IsTold::default(),
            times: PacketTimes::new(own_rate.unwrap_or(MICROSECONDS)),
        };
        reader.seek(0)?;
        Ok(Some(Box::new(reader)))
    }

    /// Whether there is more than what was read of what is played, or may be.
    pub(crate) fn is_waiting(&self) -> bool {
        let chunks = &mut *self.lock();
        let kinds = [TrackKind::Sound, TrackKind::Pictures];
        !chunks.is_ended || kinds.map(|kind| chunks.ahead(kind)) != [Ahead::Over; 2]
    }
}

impl SourceBufferState {
    /// `data` follows what the page has given before.
    pub fn push(&mut self, data: Vec<u8>) {
        self.parser.push(data);
    }

    /// Takes apart the next bit of that, for the player to have; whether there may be
    /// more to take apart. After an error the page has to start over: see
    /// [`reset`](Self::reset).
    pub fn parse(&mut self) -> Result<bool, Error> {
        let mut left = SLICE;
        let mut frames = Frames::default();
        let read = loop {
            let bytes = match self.parser.next() {
                Ok(Some(Parsed::Frame(kind, frame))) => {
                    let bytes = frame.data.len();
                    frames.of(kind).push_back(frame);
                    bytes
                }
                Ok(Some(parsed)) => {
                    self.take_frames(&mut frames)?;
                    self.take(parsed)?;
                    0
                }
                Ok(None) => break Ok(false),
                Err(error) => break Err(error),
            };
            let Some(rest) = left.checked_sub(bytes.saturating_add(PER_FRAME)) else {
                break Ok(true);
            };
            left = rest;
        };
        self.take_frames(&mut frames)?;
        read
    }

    /// In the order in which they are decoded: a file may have all sound of a moment
    /// after its pictures, or before, and what comes first of either says where in a
    /// sequence all is.
    fn take_frames(&mut self, frames: &mut Frames) -> Result<(), Error> {
        while let Some((kind, frame)) = frames.pop() {
            self.take(Parsed::Frame(kind, frame))?;
        }
        Ok(())
    }

    pub(crate) fn take(&mut self, parsed: Parsed) -> Result<(), Error> {
        let chunks = &mut *self.chunks.lock();
        match parsed {
            Parsed::Init(init) => {
                let buffer = chunks.buffer(self.id);
                let goes_on = buffer.is_none_or(|buffer| buffer.has_tracks_of(&init));
                if !goes_on || !self.pushed.is_of(&init) {
                    return Err(Error::NotSupported);
                }
                self.processor.need_keys();
                chunks.know(self.id, init);
                Ok(())
            }
            Parsed::Frame(kind, frame) => {
                let buffer = chunks.buffer(self.id);
                let Some(stream) = buffer.and_then(|buffer| buffer.stream(kind)) else {
                    return Ok(());
                };
                let offset = self.processor.offset();
                self.processor.process(kind, frame, stream)?;
                if self.processor.offset() != offset {
                    self.timestamp_offset = seconds(self.processor.offset());
                }
                let end = seconds(self.processor.group_end());
                chunks.duration = chunks.duration.max(end);
                Ok(())
            }
            Parsed::SegmentEnd => Ok(()),
        }
    }

    /// What follows starts anew: what was given and isn't there yet never is.
    pub fn reset(&mut self) {
        self.parser.reset();
        self.processor.reset();
    }

    /// What follows is of another type, as it would be of [another buffer](ChunkDemuxer::add):
    /// it starts anew, with what says what it is of. That has to have the same tracks
    /// as before, but they may be of other codecs. Not if nothing of that type can be
    /// played: whether it can.
    pub fn change_type(&mut self, essence: &str, codecs: &str) -> bool {
        let Some(pushed) = mime::pushed(essence, codecs) else {
            return false;
        };
        self.reset();
        self.parser = parser_of(&pushed);
        self.pushed = pushed;
        true
    }

    /// It is known what it has: MSE's "initialization segment" has come.
    pub fn is_known(&self) -> bool {
        let chunks = &mut *self.chunks.lock();
        let buffer = chunks.buffer(self.id);
        buffer.is_some_and(|buffer| buffer.is_known())
    }

    /// It is in the middle of what MSE calls a "media segment".
    pub fn is_in_segment(&self) -> bool {
        self.parser.is_in_segment()
    }

    /// Takes out what is played from `from` on, but not from `to` on, and what can't be
    /// decoded without it.
    pub fn remove(&mut self, from: f64, to: f64) {
        let chunks = &mut *self.chunks.lock();
        if let Some(buffer) = chunks.buffer(self.id) {
            let (from, to) = (micros(from), micros(to));
            self.processor.remove(from, to, buffer.streams_mut());
        }
    }

    /// Sees to it that there is room for `bytes` more, while what is played at `now` is
    /// heard and seen: what was played goes, and what is played last. Whether there is:
    /// not if the page has to take out more itself.
    pub fn make_room(&mut self, bytes: usize, now: f64) -> bool {
        let now = micros(now);
        let chunks = &mut *self.chunks.lock();
        let kinds = [TrackKind::Sound, TrackKind::Pictures];
        let played = kinds.map(|kind| (kind, chunks.played.of(kind)));
        let Some(buffer) = chunks.buffer(self.id) else {
            return true;
        };
        let there: Vec<_> = buffer.streams().map(SourceBufferStream::bytes).collect();
        let all: u128 = there.iter().map(|there| *there as u128).sum();
        let mut is_room = true;
        for (there, stream) in there.into_iter().zip(buffer.streams_mut()) {
            // As much of it is taken to be of each track as of what there is. If there is
            // nothing, all that comes at once has room: a page may give a whole file.
            let part = (bytes as u128).saturating_mul(there as u128);
            let Some(more) = part.checked_div(all) else {
                break;
            };
            let more = usize::try_from(more).unwrap_or(usize::MAX);
            let kind = stream.kind();
            if !played.contains(&(kind, Some(self.id))) {
                // Nobody reads it, but it may be played later.
                stream.seek(now, 0);
            }
            is_room &= stream.make_room(more, most_of(kind), now);
        }
        is_room
    }

    /// From when until when there is something of each of its tracks, in order.
    pub fn buffered(&self) -> Vec<(f64, f64)> {
        let chunks = &mut *self.chunks.lock();
        let is_ended = chunks.is_ended;
        let buffer = chunks.buffer(self.id);
        in_seconds(buffer.map_or_else(Vec::new, |buffer| buffer.buffered(is_ended)))
    }

    pub fn set_mode(&mut self, mode: AppendMode) {
        self.processor.set_mode(mode);
    }

    /// How much later what is given is played than it says: as the page has set it, or,
    /// of a [`Sequence`](AppendMode::Sequence), as it was when the last of it came.
    pub fn timestamp_offset(&self) -> f64 {
        self.timestamp_offset
    }

    pub fn set_timestamp_offset(&mut self, offset: f64) {
        self.timestamp_offset = offset;
        self.processor.set_offset(micros(offset));
    }

    /// What isn't played from `start` on, or from `end` on, isn't kept. `start` is at
    /// least 0, and before `end`.
    pub fn set_append_window(&mut self, start: f64, end: f64) {
        self.processor.set_window(micros(start)..micros(end));
    }
}

impl Drop for SourceBufferState {
    /// If it was the only one of which it wasn't known what it has, there is no more to
    /// wait for.
    fn drop(&mut self) {
        let mut chunks = self.chunks.lock();
        chunks.buffers.retain(|buffer| buffer.id != self.id);
        chunks.is_known |= !chunks.buffers.is_empty() && chunks.are_all_known();
    }
}

/// How many bytes there may be of a track (Chromium's
/// `GetDemuxerStreamAudioMemoryLimit` and `GetDemuxerStreamVideoMemoryLimit`): five
/// minutes of sound at 320 kbit/s, and of pictures at 4 Mbit/s. A page that wants to have
/// half a minute of what is to come has it of 4K at 40 Mbit/s.
fn most_of(kind: TrackKind) -> usize {
    match kind {
        TrackKind::Sound => 12 << 20,
        TrackKind::Pictures => 150 << 20,
    }
}

/// What takes apart what a page is to give (Chromium's `media::StreamParserFactory`).
fn parser_of(pushed: &Pushed) -> Box<dyn StreamParser> {
    if pushed.is_webm {
        Box::new(WebmStreamParser::new())
    } else {
        Box::new(Mp4StreamParser::new(pushed.has_sbr))
    }
}

/// What was parsed of each track and is still to be taken.
#[derive(Default)]
struct Frames {
    sound: VecDeque<CodedFrame>,
    pictures: VecDeque<CodedFrame>,
}

impl Frames {
    fn of(&mut self, kind: TrackKind) -> &mut VecDeque<CodedFrame> {
        match kind {
            TrackKind::Sound => &mut self.sound,
            TrackKind::Pictures => &mut self.pictures,
        }
    }

    /// The one that is decoded first; of two at once the sound, as in Chromium.
    fn pop(&mut self) -> Option<(TrackKind, CodedFrame)> {
        let next = |frames: &VecDeque<CodedFrame>| frames.front().map(|frame| frame.dts);
        let kind = match (next(&self.sound), next(&self.pictures)) {
            (Some(sound), Some(pictures)) if pictures < sound => TrackKind::Pictures,
            (Some(_), _) => TrackKind::Sound,
            (None, _) => TrackKind::Pictures,
        };
        Some((kind, self.of(kind).pop_front()?))
    }
}

/// `time` in whole microseconds, the rest of one cut off as it is from the times of a
/// file: a picture that is a third of a second in is there for a page that says a third,
/// and at 0 for one that takes a third away. What isn't a nanosecond from a whole one is
/// that one, as most decimals are none that an `f64` can be. It is the furthest there
/// are, if it is further.
fn micros(time: f64) -> i64 {
    let exact = time * f64::from(MICROSECONDS);
    let nearest = exact.round();
    let is_whole = (exact - nearest).abs() < 0.001;
    saturated_cast(if is_whole { nearest } else { exact.trunc() })
}

fn seconds(micros: i64) -> f64 {
    let size = frames(micros.unsigned_abs()) / f64::from(MICROSECONDS);
    size.copysign(if micros < 0 { -1.0 } else { 1.0 })
}

fn in_seconds(ranges: Vec<(i64, i64)>) -> Vec<(f64, f64)> {
    let ranges = ranges.into_iter();
    ranges
        .map(|(from, to)| (seconds(from), seconds(to)))
        .collect()
}

/// At which rate sound is played that is of `rate` at first, whatever comes later: a
/// page may begin with something small, which shouldn't have the rest sound like it. (So
/// does Chromium, where it leaves the rest to the system.)
fn played_at(rate: u32) -> u32 {
    if rate < 44_100 { 48_000 } else { rate }
}

/// Where a player reads it.
struct ChunkReader {
    chunks: ChunkDemuxer,
    /// What the packets are of that were read last: the first there are, if none was.
    audio: Option<AudioTrack>,
    video: Option<VideoConfig>,
    is_told: IsTold,
    played_at: Option<u32>,
    times: PacketTimes,
}

/// Of which it was said what the packets are of, since it was last sent elsewhere.
#[derive(Default)]
struct IsTold {
    sound: bool,
    pictures: bool,
}

impl ChunkReader {
    /// What the next packet of `kind` is of, if that is still to be said.
    fn change(&mut self, chunks: &mut Chunks, kind: TrackKind) -> Option<Packet> {
        let id = chunks.played.of(kind)?;
        let buffer = chunks.buffer(id)?;
        let at = buffer.stream(kind)?.next_init()?;
        let init = buffer.inits.get(at)?;
        match kind {
            TrackKind::Sound => {
                let (config, track) = (init.audio.as_ref()?, self.audio.as_mut()?);
                let is_told = std::mem::replace(&mut self.is_told.sound, true);
                if is_told && track.config == *config {
                    return None;
                }
                self.times.set_rate(config.sample_rate);
                track.config = config.clone();
                Some(Packet::AudioConfig(config.clone()))
            }
            TrackKind::Pictures => {
                let (config, video) = (init.video.as_ref()?, self.video.as_mut()?);
                let is_told = std::mem::replace(&mut self.is_told.pictures, true);
                if is_told && video == config {
                    return None;
                }
                *video = config.clone();
                Some(Packet::VideoConfig(config.clone()))
            }
        }
    }

    fn sound(&mut self, read: ReadFrame) -> AudioPacket {
        let ReadFrame { frame, is_seen } = read;
        let audio = self.audio.as_ref();
        let rate = audio.map_or(MICROSECONDS, |audio| audio.config.sample_rate);
        let count = |time: i64| scale(u64::try_from(time).unwrap_or(0), rate, MICROSECONDS);
        let skipped = frame.skip_start.saturating_add(frame.skip_end);
        let (before, after) = (count(frame.skip_start), count(frame.skip_end));
        let all = count(frame.duration.saturating_add(skipped));
        let len = all.saturating_sub(before).saturating_sub(after);
        if is_seen {
            // It goes back.
            self.times.reset();
        }
        let short = |frames| u32::try_from(frames).unwrap_or(u32::MAX);
        AudioPacket {
            data: frame.data,
            start: self.times.start(count(frame.pts), Some(len)),
            skip_start: short(before),
            skip_end: short(after),
        }
    }

    fn picture(&self, read: ReadFrame) -> VideoPacket {
        let ReadFrame { frame, is_seen } = read;
        let time = |micros| Duration::from_micros(u64::try_from(micros).unwrap_or(0));
        let video = self.video.as_ref();
        let is_shown = !is_seen && video.is_some_and(|video| video.is_shown(&frame.data));
        VideoPacket {
            time: is_shown.then(|| time(frame.pts)),
            duration: time(frame.duration),
            is_key: frame.is_key,
            data: frame.data,
        }
    }
}

impl Demuxer for ChunkReader {
    fn audio(&self) -> Option<&AudioTrack> {
        self.audio.as_ref()
    }

    fn played_at(&self) -> Option<u32> {
        self.played_at
    }

    fn video(&self) -> Option<&VideoConfig> {
        self.video.as_ref()
    }

    fn audio_to(&self) -> Option<u64> {
        match self.chunks.lock().ahead(TrackKind::Sound) {
            Ahead::From(time) | Ahead::NotYet(time) => {
                let time = u64::try_from(time).unwrap_or(0);
                Some(scale(time, self.rate(), MICROSECONDS))
            }
            Ahead::Over => None,
        }
    }

    fn video_to(&self) -> Option<Duration> {
        match self.chunks.lock().ahead(TrackKind::Pictures) {
            Ahead::From(time) | Ahead::NotYet(time) => {
                Some(Duration::from_micros(u64::try_from(time).unwrap_or(0)))
            }
            Ahead::Over => None,
        }
    }

    /// What is played first is next. While something is missing of one track, there is
    /// no more of the other than goes with what there was.
    fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
        let chunks = self.chunks.clone();
        let mut chunks = chunks.lock();
        let sound = chunks.ahead(TrackKind::Sound);
        let kind = match (sound, chunks.ahead(TrackKind::Pictures)) {
            (Ahead::From(sound), Ahead::From(pictures)) if sound <= pictures => TrackKind::Sound,
            (Ahead::From(sound), Ahead::NotYet(end)) if sound < end => TrackKind::Sound,
            (Ahead::From(_), Ahead::Over) => TrackKind::Sound,
            (Ahead::From(_) | Ahead::Over, Ahead::From(_)) => TrackKind::Pictures,
            (Ahead::NotYet(end), Ahead::From(pictures)) if pictures < end => TrackKind::Pictures,
            _ => return Ok(None),
        };
        if let Some(change) = self.change(&mut chunks, kind) {
            return Ok(Some(change));
        }
        let read = chunks.played(kind).and_then(SourceBufferStream::read);
        drop(chunks);
        Ok(read.map(|read| match kind {
            TrackKind::Sound => Packet::Audio(self.sound(read)),
            TrackKind::Pictures => Packet::Video(self.picture(read)),
        }))
    }

    fn is_waiting(&self) -> bool {
        self.chunks.is_waiting()
    }

    fn seek(&mut self, to: u64) -> Result<Sought, Error> {
        self.times.reset();
        // What was said since may be lost on the way, as what was read is.
        self.is_told = IsTold::default();
        let time = last_while(to, MICROSECONDS, self.rate());
        let time = i64::try_from(time).unwrap_or(i64::MAX);
        let mut chunks = self.chunks.lock();
        for (kind, preroll) in [(TrackKind::Sound, PREROLL), (TrackKind::Pictures, 0)] {
            if let Some(stream) = chunks.played(kind) {
                stream.seek(time, preroll);
            }
        }
        Ok(Sought::Exactly)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use gfx::{Size, VideoRotation};

    use super::*;
    use crate::audio::{AudioCodec, AudioConfig};
    use crate::data_source::{DataSource, Jumps, ReadError};
    use crate::track_reader::Read as Got;
    use crate::video::VideoCodec;

    /// One for frames of what those say, whatever that is.
    pub(crate) fn buffer_of(
        chunks: &ChunkDemuxer,
        audio: Option<AudioConfig>,
        video: Option<VideoConfig>,
    ) -> SourceBufferState {
        let mut buffer = buffer_for(chunks, audio.as_ref(), video.as_ref());
        buffer.take(init(audio, video)).unwrap();
        buffer
    }

    /// The same, before anything of it has come.
    fn buffer_for(
        chunks: &ChunkDemuxer,
        audio: Option<&AudioConfig>,
        video: Option<&VideoConfig>,
    ) -> SourceBufferState {
        let mut buffer = chunks.add("audio/mp4", "opus").unwrap();
        buffer.pushed = Pushed::with(audio, video);
        buffer
    }

    fn init(audio: Option<AudioConfig>, video: Option<VideoConfig>) -> Parsed {
        Parsed::Init(InitSegment {
            audio,
            video,
            duration: None,
        })
    }

    /// So that its sound is played as it is, but for its one channel.
    const RATE: u32 = 48_000;
    /// How many frames a millisecond has.
    const MS: u64 = 48;

    fn audio() -> Option<AudioConfig> {
        Some(AudioConfig {
            codec: AudioCodec::PcmU8,
            sample_rate: RATE,
            channels: 1,
            extra_data: Box::default(),
        })
    }

    fn video() -> Option<VideoConfig> {
        Some(VideoConfig {
            codec: VideoCodec::Vp9,
            size: Size::new(16, 16),
            pixel_aspect: None,
            rotation: VideoRotation::None,
            color_space: None,
            is_pushed: true,
            extra_data: Box::default(),
        })
    }

    fn flac() -> Option<AudioConfig> {
        let codec = AudioCodec::Flac;
        audio().map(|config| AudioConfig { codec, ..config })
    }

    fn h264() -> Option<VideoConfig> {
        let codec = VideoCodec::H264;
        video().map(|config| VideoConfig { codec, ..config })
    }

    /// A buffer with sound, and one with pictures.
    fn two(chunks: &ChunkDemuxer) -> [SourceBufferState; 2] {
        // They are told apart by what they have, not by which is first.
        let mut both = [
            buffer_for(chunks, None, video().as_ref()),
            buffer_for(chunks, audio().as_ref(), None),
        ];
        both[0].take(init(None, video())).unwrap();
        both[1].take(init(audio(), None)).unwrap();
        let [pictures, sound] = both;
        [sound, pictures]
    }

    const SOUND: TrackKind = TrackKind::Sound;
    const PICTURES: TrackKind = TrackKind::Pictures;

    /// What a page gives next: frames of 10 ms that are played at `times`, in
    /// milliseconds. Those that are less than 0, and the first one, are keys. They are
    /// decoded one after another, 10 ms each.
    fn give(buffer: &mut SourceBufferState, kind: TrackKind, times: &[i64]) {
        for (at, time) in (0..).zip(times) {
            let frame = CodedFrame {
                // One that is shown, by its first bits.
                data: vec![0x86].into(),
                pts: time.abs() * 1_000,
                dts: (times[0].abs() + at * 10) * 1_000,
                duration: 10_000,
                skip_start: 0,
                skip_end: 0,
                is_key: at == 0 || *time < 0 || kind == SOUND,
                is_len_guessed: false,
            };
            buffer.take(Parsed::Frame(kind, frame)).unwrap();
        }
    }

    /// A frame of a track, and when it is played, in milliseconds; none if it isn't.
    type Read = (TrackKind, Option<u64>);

    /// The next one that isn't only said to be of something.
    fn packet(demuxer: &mut dyn Demuxer) -> Option<Packet> {
        let mut packets = std::iter::from_fn(|| demuxer.next_packet().unwrap());
        packets.find(|one| matches!(one, Packet::Audio(_) | Packet::Video(_)))
    }

    /// All there is by now.
    fn rest(demuxer: &mut dyn Demuxer) -> Vec<Read> {
        let packets = std::iter::from_fn(|| packet(demuxer));
        packets
            .map(|packet| match packet {
                Packet::Audio(packet) => (SOUND, Some(packet.start / MS)),
                Packet::Video(packet) => {
                    let time = packet.time.map(|time| time.as_millis() as u64);
                    (PICTURES, time)
                }
                Packet::AudioConfig(_) | Packet::VideoConfig(_) => unreachable!(),
            })
            .collect()
    }

    fn of(kind: TrackKind, times: impl IntoIterator<Item = u64>) -> Vec<Read> {
        times.into_iter().map(|time| (kind, Some(time))).collect()
    }

    fn open(chunks: &ChunkDemuxer) -> Box<dyn Demuxer> {
        chunks.demuxer(Tracks::SoundAndPictures).unwrap().unwrap()
    }

    #[test]
    fn it_is_known_what_there_is_once_each_buffer_says_so() {
        let chunks = ChunkDemuxer::default();
        assert!(chunks.demuxer(Tracks::Sound).unwrap().is_none());
        assert!(chunks.duration().is_nan());
        let mut pictures = buffer_for(&chunks, None, video().as_ref());
        let mut sound = buffer_for(&chunks, audio().as_ref(), None);
        pictures.take(init(None, video())).unwrap();
        assert!(chunks.demuxer(Tracks::Sound).unwrap().is_none());
        assert_eq!(chunks.duration(), f64::INFINITY);
        // There may be more until then.
        drop(chunks.add("audio/mp4", "opus").unwrap());
        sound.take(init(audio(), None)).unwrap();
        assert_eq!(
            chunks.add("audio/mp4", "opus").err(),
            Some(AddError::TooMany)
        );
        let both = open(&chunks);
        assert_eq!(both.audio().map(|track| track.config.clone()), audio());
        assert_eq!(both.video(), video().as_ref());
        assert_eq!(both.rate(), RATE);
        let alone = chunks.demuxer(Tracks::Sound).unwrap().unwrap();
        assert!(alone.audio().is_some() && alone.video().is_none());

        // One that is gone isn't waited for.
        let chunks = ChunkDemuxer::new();
        let _silent = chunks.add("audio/mp4", "opus").unwrap();
        let mut pictures = buffer_of(&chunks, None, video());
        assert!(chunks.demuxer(Tracks::Sound).unwrap().is_none());
        drop(_silent);
        pictures.take(init(None, video())).unwrap();
        assert!(open(&chunks).audio().is_none());
        assert!(matches!(
            chunks.demuxer(Tracks::Sound),
            Err(Error::NotSupported)
        ));
    }

    #[test]
    fn the_first_of_each_is_played() {
        let chunks = ChunkDemuxer::new();
        let mut buffers = [0, 1].map(|_| buffer_for(&chunks, audio().as_ref(), None));
        for buffer in &mut buffers {
            buffer.take(init(audio(), None)).unwrap();
        }
        give(&mut buffers[0], SOUND, &[0, 10]);
        give(&mut buffers[1], SOUND, &[500]);
        assert_eq!(rest(&mut *open(&chunks)), of(SOUND, [0, 10]));
        // And what is there is there of both.
        assert_eq!(chunks.buffered(), []);
        give(&mut buffers[1], SOUND, &[10, 20]);
        assert_eq!(chunks.buffered(), [(0.01, 0.02)]);
    }

    #[test]
    fn it_is_only_what_the_page_says_it_is() {
        assert_eq!(
            ChunkDemuxer::new().add("audio/mp4", "").err(),
            Some(AddError::NotSupported)
        );
        for (says, is) in [
            ((audio(), None), (audio(), video())),
            ((audio(), video()), (audio(), None)),
            ((None, video()), (audio(), None)),
            ((audio(), video()), (None, video())),
            ((flac(), None), (audio(), None)),
            ((audio(), h264()), (audio(), video())),
        ] {
            let chunks = ChunkDemuxer::new();
            let mut buffer = buffer_for(&chunks, says.0.as_ref(), says.1.as_ref());
            let taken = buffer.take(init(is.0, is.1));
            assert_eq!(taken, Err(Error::NotSupported));
            assert!(chunks.duration().is_nan());
            assert!(chunks.demuxer(Tracks::Sound).unwrap().is_none());
            buffer.take(init(says.0, says.1)).unwrap();
            assert!(chunks.demuxer(Tracks::SoundAndPictures).unwrap().is_some());
        }
    }

    /// But that may change, if it says so: not which tracks it has, though.
    #[test]
    fn it_may_be_of_another_type() {
        let opus = || {
            let codec = AudioCodec::Opus;
            audio().map(|config| AudioConfig { codec, ..config })
        };
        let chunks = ChunkDemuxer::new();
        let mut buffer = chunks.add("video/mp4", "flac, avc1.42001e").unwrap();
        buffer.take(init(flac(), h264())).unwrap();
        give(&mut buffer, PICTURES, &[0, 10]);
        give(&mut buffer, SOUND, &[0, 10]);
        assert!(!buffer.change_type("video/mp4", ""));
        assert!(!buffer.change_type("video/mp4", "vp8"));
        // It is what it was.
        let wrong = Err(Error::NotSupported);
        assert_eq!(buffer.take(init(opus(), video())), wrong);
        buffer.take(init(flac(), h264())).unwrap();

        assert!(buffer.change_type("video/mp4", "vp09.00.10.08, opus"));
        assert_eq!(buffer.take(init(flac(), h264())), wrong);
        assert_eq!(buffer.take(init(opus(), None)), wrong);
        buffer.take(init(opus(), video())).unwrap();
        // Of less, it is known by now that it isn't.
        for (codecs, audio, video) in [("vp09.00.10.08", None, video()), ("opus", opus(), None)] {
            assert!(buffer.change_type("video/mp4", codecs));
            assert_eq!(buffer.take(init(audio, video)), wrong, "{codecs}");
        }
        give(&mut buffer, PICTURES, &[20]);
        give(&mut buffer, SOUND, &[20]);
        let mut demuxer = open(&chunks);
        let packets = std::iter::from_fn(|| demuxer.next_packet().unwrap());
        let (mut sound, mut pictures) = (Vec::new(), Vec::new());
        for packet in packets {
            match packet {
                Packet::AudioConfig(config) => sound.push(Some(config)),
                Packet::VideoConfig(config) => pictures.push(Some(config)),
                Packet::Audio(_) => sound.push(None),
                Packet::Video(_) => pictures.push(None),
            }
        }
        assert_eq!(sound, [flac(), None, None, opus(), None]);
        assert_eq!(pictures, [h264(), None, None, video(), None]);
    }

    /// What is of the other type doesn't go on after what came last, however near it is:
    /// nothing of what is between them was to be replaced.
    #[test]
    fn what_is_of_another_type_starts_anew() {
        let chunks = ChunkDemuxer::new();
        let mut buffer = chunks.add("audio/mp4", "flac").unwrap();
        buffer.take(init(flac(), None)).unwrap();
        give(&mut buffer, SOUND, &[0, 10, 20, 30, 40]);
        give(&mut buffer, SOUND, &[0, 10]);
        assert!(buffer.change_type("audio/mp4", "flac"));
        buffer.take(init(flac(), None)).unwrap();
        give(&mut buffer, SOUND, &[30]);
        assert_eq!(rest(&mut *open(&chunks)), of(SOUND, [0, 10, 20, 30, 40]));
    }

    #[test]
    fn it_may_say_again_what_it_is() {
        let chunks = ChunkDemuxer::new();
        let mut buffer = buffer_of(&chunks, audio(), video());
        give(&mut buffer, PICTURES, &[0, 10, 20]);
        buffer.take(init(audio(), video())).unwrap();
        // From the next key on.
        give(&mut buffer, PICTURES, &[-30, 40]);
        assert_eq!(chunks.lock().end(), 50_000);
        // The next ones need one that a decoder can start with, whatever it was.
        buffer.take(init(audio(), video())).unwrap();
        let more = CodedFrame {
            data: Box::default(),
            pts: 50_000,
            dts: 50_000,
            duration: 10_000,
            skip_start: 0,
            skip_end: 0,
            is_key: false,
            is_len_guessed: false,
        };
        buffer.take(Parsed::Frame(PICTURES, more)).unwrap();
        assert_eq!(chunks.lock().end(), 50_000);
    }

    /// Pictures so wide, and sound of so many frames a second.
    fn init_of(width: u32, rate: u32) -> Parsed {
        let sound = audio().map(|audio| AudioConfig {
            sample_rate: rate,
            ..audio
        });
        let pictures = video().map(|video| VideoConfig {
            size: Size::new(width, 16),
            ..video
        });
        init(sound, pictures)
    }

    /// What there is by now: each frame's time, or how wide the pictures are that follow,
    /// or of which rate the sound is.
    fn all(demuxer: &mut dyn Demuxer) -> Vec<(TrackKind, Result<u64, u32>)> {
        let packets = std::iter::from_fn(|| demuxer.next_packet().unwrap());
        packets
            .map(|packet| match packet {
                Packet::Audio(packet) => (SOUND, Ok(packet.start)),
                Packet::Video(packet) => (
                    PICTURES,
                    Ok(packet.time.map_or(0, |time| time.as_millis() as u64)),
                ),
                Packet::AudioConfig(config) => (SOUND, Err(config.sample_rate)),
                Packet::VideoConfig(config) => (PICTURES, Err(config.size.width)),
            })
            .collect()
    }

    #[test]
    fn what_changes_is_told_before_it_comes() {
        let chunks = ChunkDemuxer::new();
        let mut buffer = buffer_of(&chunks, audio(), video());
        give(&mut buffer, PICTURES, &[0, 10]);
        give(&mut buffer, SOUND, &[0, 10]);
        // The sound is of another rate; the pictures are as they were.
        buffer.take(init_of(16, 8_000)).unwrap();
        give(&mut buffer, PICTURES, &[20, 30]);
        give(&mut buffer, SOUND, &[20, 30]);
        // Nor is that anything new, if it was so before.
        buffer.take(init_of(32, 8_000)).unwrap();
        buffer.take(init(audio(), video())).unwrap();
        buffer.take(init_of(32, 8_000)).unwrap();
        give(&mut buffer, PICTURES, &[40]);
        give(&mut buffer, SOUND, &[40]);
        assert_eq!(chunks.lock().buffers[0].inits.len(), 3);
        let mut demuxer = open(&chunks);
        let sound = |time| (SOUND, Ok(time));
        let picture = |time| (PICTURES, Ok(time));
        let expected = [
            // It may have been told so before, and lost it.
            (SOUND, Err(RATE)),
            sound(0),
            (PICTURES, Err(16)),
            picture(0),
            sound(480),
            picture(10),
            (SOUND, Err(8_000)),
            // By its own rate.
            sound(160),
            picture(20),
            sound(240),
            picture(30),
            sound(320),
            (PICTURES, Err(32)),
            picture(40),
        ];
        assert_eq!(all(&mut *demuxer), expected);
        // By the rate it is played at.
        assert_eq!((demuxer.rate(), demuxer.audio_to()), (RATE, Some(50 * MS)));

        // What was told may be lost, if it is sent elsewhere.
        demuxer.seek(40 * MS).unwrap();
        let found = all(&mut *demuxer);
        assert_eq!(found[..2], [(SOUND, Err(RATE)), sound(0)]);
        let expected = [(PICTURES, Err(32)), picture(40)];
        assert_eq!(found[found.len() - 2..], expected);
        demuxer.seek(140 * MS).unwrap();
        assert_eq!(all(&mut *demuxer), []);
        give(&mut buffer, PICTURES, &[140]);
        give(&mut buffer, SOUND, &[140]);
        let expected = [
            (SOUND, Err(8_000)),
            sound(1_120),
            (PICTURES, Err(32)),
            picture(140),
        ];
        assert_eq!(all(&mut *demuxer), expected);
    }

    /// It has two channels at the rate of what came first, though more came before anyone
    /// played it.
    #[test]
    fn it_is_played_at_the_rate_of_the_first() {
        for (first, then, played_at) in [(44_100, 96_000, 44_100), (22_050, 44_100, 48_000)] {
            let chunks = ChunkDemuxer::new();
            let mut buffer = buffer_for(&chunks, audio().as_ref(), video().as_ref());
            buffer.take(init_of(16, first)).unwrap();
            buffer.take(init_of(16, then)).unwrap();
            assert_eq!(open(&chunks).rate(), played_at);
        }
    }

    /// It may be a bit late, as what is of another file is.
    #[test]
    fn sound_that_changes_goes_on_after_what_was() {
        let chunks = ChunkDemuxer::new();
        let mut buffer = buffer_of(&chunks, audio(), None);
        give(&mut buffer, SOUND, &[0, 10]);
        buffer
            .take(init(
                audio().map(|audio| AudioConfig {
                    sample_rate: 8_000,
                    ..audio
                }),
                None,
            ))
            .unwrap();
        give(&mut buffer, SOUND, &[21, 31]);
        let mut demuxer = open(&chunks);
        let sound = |time| (SOUND, Ok(time));
        let is = |rate| (SOUND, Err(rate));
        let expected = [
            is(RATE),
            sound(0),
            sound(480),
            is(8_000),
            sound(160),
            sound(240),
        ];
        assert_eq!(all(&mut *demuxer), expected);
        // What was read is given again for the decoder, and what takes its place is where it
        // is, however near that is to what is before it.
        give(&mut buffer, SOUND, &[11, 21, 31]);
        let expected = [
            is(RATE),
            sound(0),
            sound(480),
            is(8_000),
            sound(88),
            sound(168),
            sound(248),
        ];
        assert_eq!(all(&mut *demuxer), expected);
    }

    /// The last of it isn't thought to be followed by silence, as long as more may come.
    #[test]
    fn sound_that_waits_for_more_is_whole() {
        let chunks = ChunkDemuxer::new();
        let low = AudioConfig {
            sample_rate: 8_000,
            ..audio().unwrap()
        };
        let mut buffer = buffer_of(&chunks, Some(low), None);
        let mut give = |times: std::ops::Range<i64>| {
            for at in times {
                let frame = CodedFrame {
                    // Halfway up.
                    data: vec![0xc0; 80].into(),
                    pts: at * 10_000,
                    dts: at * 10_000,
                    duration: 10_000,
                    skip_start: 0,
                    skip_end: 0,
                    is_key: true,
                    is_len_guessed: false,
                };
                buffer.take(Parsed::Frame(SOUND, frame)).unwrap();
            }
        };
        give(0..5);
        let mut reader = chunks.reader(Tracks::Sound);
        let (mut all, mut waited) = (Vec::new(), 0);
        loop {
            match reader.read(all.len() as u64 / 2, true).unwrap() {
                Got::Track(..) => {}
                Got::Samples(samples) => all.extend(samples),
                Got::NotYet => {
                    waited += 1;
                    give(waited * 5..waited * 5 + 5);
                    if waited == 3 {
                        chunks.end_of_stream();
                    }
                }
                Got::End(_) => break,
                _ => panic!("there is only sound"),
            }
        }
        assert_eq!((waited, all.len()), (3, 9_600 * 2));
        let middle = &all[400..all.len() - 400];
        assert!(middle.iter().all(|one| (one - 0.5_f32).abs() < 0.001));
    }

    /// Better pictures than those that are there already, which a page may have over them.
    #[test]
    fn what_takes_the_place_of_others_is_of_its_own() {
        let chunks = ChunkDemuxer::new();
        let mut buffer = buffer_of(&chunks, None, video());
        give(&mut buffer, PICTURES, &[0, 10, -20, 30, -40, 50]);
        let mut demuxer = open(&chunks);
        let wide = video().map(|video| VideoConfig {
            size: Size::new(32, 16),
            ..video
        });
        buffer.take(init(None, wide)).unwrap();
        give(&mut buffer, PICTURES, &[20, 30]);
        let expected = [
            (PICTURES, Err(16)),
            (PICTURES, Ok(0)),
            (PICTURES, Ok(10)),
            (PICTURES, Err(32)),
            (PICTURES, Ok(20)),
            (PICTURES, Ok(30)),
            (PICTURES, Err(16)),
            (PICTURES, Ok(40)),
            (PICTURES, Ok(50)),
        ];
        assert_eq!(all(&mut *demuxer), expected);
    }

    #[test]
    fn what_is_played_first_comes_first() {
        let chunks = ChunkDemuxer::new();
        let [mut sound, mut pictures] = two(&chunks);
        give(&mut sound, SOUND, &[0, 10, 20, 30, 40]);
        // What is decoded after them isn't shown before 0, 10, 20, 30 and 40.
        give(&mut pictures, PICTURES, &[10, 40, 20, 30, 50]);
        let mut demuxer = open(&chunks);
        let read = rest(&mut *demuxer);
        let expected = [
            (SOUND, 0),
            (PICTURES, 10),
            (SOUND, 10),
            (PICTURES, 40),
            (SOUND, 20),
            (PICTURES, 20),
            (SOUND, 30),
            (PICTURES, 30),
            (SOUND, 40),
            (PICTURES, 50),
        ];
        assert_eq!(read, expected.map(|(kind, time)| (kind, Some(time))));
        // It isn't said that it is over.
        assert_eq!(demuxer.audio_to(), Some(50 * MS));
        assert_eq!(demuxer.video_to(), Some(Duration::from_millis(60)));
        assert!(demuxer.is_waiting());
        chunks.end_of_stream();
        assert_eq!((demuxer.audio_to(), demuxer.video_to()), (None, None));
        assert!(!demuxer.is_waiting());
        chunks.reopen();
        assert!(demuxer.is_waiting());
    }

    /// So many megabytes a frame, each 10 ms.
    fn give_large(buffer: &mut SourceBufferState, kind: TrackKind, sizes: &[usize]) {
        for (at, size) in (0..).zip(sizes) {
            let frame = CodedFrame {
                data: vec![0; size << 20].into(),
                pts: at * 10_000,
                dts: at * 10_000,
                duration: 10_000,
                skip_start: 0,
                skip_end: 0,
                is_key: true,
                is_len_guessed: false,
            };
            buffer.take(Parsed::Frame(kind, frame)).unwrap();
        }
    }

    #[test]
    fn there_is_only_so_much_of_each() {
        const MIB: usize = 1 << 20;
        let chunks = ChunkDemuxer::new();
        let [mut sound, mut pictures] = two(&chunks);
        // However much comes first has room.
        assert!(sound.make_room(usize::MAX, 0.0));
        give_large(&mut sound, SOUND, &[1; 11]);
        give_large(&mut pictures, PICTURES, &[15; 9]);
        for (buffer, len) in [(&mut sound, 1), (&mut pictures, 15)] {
            // Less than a frame is left for what goes with them.
            assert!(buffer.make_room(len * MIB - 9_000, 0.05));
            assert_eq!(buffer.buffered().first().unwrap().0, 0.0);
            assert!(buffer.make_room(len * MIB, 0.05));
            assert_eq!(buffer.buffered().first().unwrap().0, 0.01);
            assert!(!buffer.make_room(1_000 * MIB, 0.05));
            assert_eq!(buffer.buffered().first().unwrap().0, 0.01);
        }
        // Gone is what isn't there any more.
        chunks.lock().buffers.clear();
        assert!(sound.make_room(usize::MAX, 0.0));
    }

    /// What is read isn't taken away, wherever that is, and of what isn't it doesn't
    /// matter that it never was.
    #[test]
    fn there_is_room_while_it_is_played() {
        const MIB: usize = 1 << 20;
        let chunks = ChunkDemuxer::new();
        let mut both = buffer_of(&chunks, audio(), video());
        give_large(&mut both, SOUND, &[1; 11]);
        give_large(&mut both, PICTURES, &[13; 11]);
        let mut demuxer = chunks.demuxer(Tracks::Sound).unwrap().unwrap();
        for at in 0..3 {
            let read = packet(&mut *demuxer);
            assert!(matches!(read, Some(Packet::Audio(packet)) if packet.start == at * 10 * MS));
        }
        assert!(both.make_room(30 * MIB, 0.08));
        let mut starts = Vec::new();
        for stream in chunks.lock().buffers[0].streams_mut() {
            starts.push((stream.kind(), stream.buffered()[0].0 / 10_000));
        }
        assert_eq!(starts, [(SOUND, 2), (PICTURES, 2)]);
        assert_eq!(rest(&mut *demuxer), of(SOUND, (30..110).step_by(10)));

        // Another one has sound, too, that nobody hears.
        let chunks = ChunkDemuxer::new();
        let [mut heard, mut other] = [0, 1].map(|_| buffer_for(&chunks, audio().as_ref(), None));
        for buffer in [&mut heard, &mut other] {
            buffer.take(init(audio(), None)).unwrap();
            give_large(buffer, SOUND, &[1; 11]);
        }
        let _demuxer = chunks.demuxer(Tracks::Sound).unwrap().unwrap();
        assert!(!heard.make_room(3 * MIB, 0.08));
        assert!(other.make_room(3 * MIB, 0.08));
    }

    /// As much of what comes as there is by now.
    #[test]
    fn what_comes_may_be_of_both() {
        const MIB: usize = 1 << 20;
        let chunks = ChunkDemuxer::new();
        let mut both = buffer_of(&chunks, audio(), video());
        give_large(&mut both, SOUND, &[1; 5]);
        give_large(&mut both, PICTURES, &[10; 10]);
        let starts = |chunks: &ChunkDemuxer| {
            let mut chunks = chunks.lock();
            let streams = chunks.buffers[0].streams_mut();
            let starts = streams.map(|stream| stream.buffered()[0].0 / 10_000);
            starts.collect::<Vec<_>>()
        };
        assert!(both.make_room(52 * MIB, 0.04));
        assert_eq!(starts(&chunks), [0, 0]);
        // 5 and 100, of which another one goes.
        assert!(both.make_room(62 * MIB, 0.04));
        assert_eq!(starts(&chunks), [0, 1]);
        // Of the sound, too: 5 and 90, of which 14 and 257 come, which is too much.
        assert!(!both.make_room(271 * MIB, 0.04));
        assert_eq!(starts(&chunks), [0, 1]);
        assert!(!both.make_room(160 * MIB, 0.04));
        assert_eq!(starts(&chunks), [2, 1]);

        // It is too much of the sound alone.
        let chunks = ChunkDemuxer::new();
        let mut both = buffer_of(&chunks, audio(), video());
        give_large(&mut both, SOUND, &[1; 5]);
        give_large(&mut both, PICTURES, &[1; 5]);
        assert!(!both.make_room(30 * MIB, 0.04));
    }

    /// Or a page that gives a minute of one would have it all decoded.
    #[test]
    fn neither_goes_on_without_the_other() {
        for (one, other) in [(SOUND, PICTURES), (PICTURES, SOUND)] {
            let chunks = ChunkDemuxer::new();
            let mut both = buffer_of(&chunks, audio(), video());
            give(&mut both, one, &[0, 10, 20, 30, 40, 50]);
            let mut demuxer = open(&chunks);
            // What is played where it is, whether the other is there or not.
            let mut read = rest(&mut *demuxer);
            assert_eq!(read, of(one, [0]));
            give(&mut both, other, &[0, 10, 20]);
            read.extend(rest(&mut *demuxer));
            read.sort_by_key(|(kind, time)| (*kind != one, *time));
            let expected = [of(one, [0, 10, 20]), of(other, [0, 10, 20])].concat();
            assert_eq!(read, expected);
            // There is more of it, though it isn't read.
            let ahead = [demuxer.audio_to(), demuxer.video_to().map(frames_of)];
            assert_eq!(ahead, [Some(30 * MS); 2]);
            assert!(demuxer.is_waiting());

            // It is sent where the other isn't.
            demuxer.seek(40 * MS).unwrap();
            assert_eq!(rest(&mut *demuxer), of(one, [0, 10, 20, 30, 40]));
            demuxer.seek(0).unwrap();
            rest(&mut *demuxer);
            chunks.end_of_stream();
            assert!(demuxer.is_waiting());
            assert_eq!(rest(&mut *demuxer), of(one, [30, 40, 50]));
            assert!(!demuxer.is_waiting());
        }
    }

    fn frames_of(time: Duration) -> u64 {
        time.as_millis() as u64 * MS
    }

    #[test]
    fn one_that_is_gone_is_over() {
        let chunks = ChunkDemuxer::new();
        let [mut sound, mut pictures] = two(&chunks);
        give(&mut sound, SOUND, &[0, 10]);
        give(&mut pictures, PICTURES, &[0, 10, 20, 30]);
        let mut demuxer = open(&chunks);
        assert_eq!(rest(&mut *demuxer).len(), 4);
        assert_eq!(chunks.buffered(), [(0.0, 0.02)]);
        drop(sound);
        assert_eq!(rest(&mut *demuxer), of(PICTURES, [20, 30]));
        assert_eq!(demuxer.audio_to(), None);
        assert!(demuxer.is_waiting());
        assert_eq!(chunks.buffered(), [(0.0, 0.04)]);
        // And if nothing is left of it.
        drop(pictures);
        assert_eq!(rest(&mut *demuxer), []);
        assert_eq!(demuxer.seek(0), Ok(Sought::Exactly));
        assert!(demuxer.is_waiting());
        assert_eq!(chunks.buffered(), []);
        chunks.end_of_stream();
        assert!(!demuxer.is_waiting());
        // Nor may others come.
        assert_eq!(
            chunks.add("audio/mp4", "opus").err(),
            Some(AddError::TooMany)
        );
    }

    /// What was read is given again, for the decoder, as other frames take its place.
    #[test]
    fn what_was_there_before_is_not_shown_again() {
        let chunks = ChunkDemuxer::new();
        let mut buffer = buffer_of(&chunks, None, video());
        give(&mut buffer, PICTURES, &[0, 10, 20, 30]);
        let mut demuxer = open(&chunks);
        assert_eq!(rest(&mut *demuxer), of(PICTURES, [0, 10, 20, 30]));
        give(&mut buffer, PICTURES, &[10, 20, 30, 40, 50]);
        let unseen = [(PICTURES, None); 3];
        let expected = [&unseen[..], &of(PICTURES, [40, 50])].concat();
        assert_eq!(rest(&mut *demuxer), expected);
        // Nor what the picture itself says isn't.
        let frame = CodedFrame {
            data: vec![0x84].into(),
            pts: 60_000,
            dts: 60_000,
            duration: 10_000,
            skip_start: 0,
            skip_end: 0,
            is_key: false,
            is_len_guessed: false,
        };
        buffer.take(Parsed::Frame(PICTURES, frame)).unwrap();
        let hidden = packet(&mut *demuxer);
        let hidden = hidden.map(|packet| match packet {
            Packet::Video(packet) => (packet.time, packet.duration, packet.is_key),
            _ => panic!(),
        });
        assert_eq!(hidden, Some((None, Duration::from_millis(10), false)));
    }

    /// A file says to the microsecond when it is, which isn't a whole frame.
    #[test]
    fn sound_goes_on_where_it_ended() {
        let chunks = ChunkDemuxer::new();
        let mut buffer = buffer_of(&chunks, audio(), None);
        let sound = |pts, duration, skip_start, skip_end| {
            let frame = CodedFrame {
                data: Box::default(),
                pts,
                dts: pts,
                duration,
                skip_start,
                skip_end,
                is_key: true,
                is_len_guessed: false,
            };
            Parsed::Frame(SOUND, frame)
        };
        // 600 frames, and a bit late; and 240 of 600, after 120 more, that are played.
        buffer.take(sound(0, 12_500, 0, 0)).unwrap();
        buffer.take(sound(12_600, 12_500, 0, 0)).unwrap();
        buffer.take(sound(25_000, 5_000, 2_500, 5_000)).unwrap();
        // Half a second later.
        buffer.take(sound(530_000, 12_500, 0, 0)).unwrap();
        let mut demuxer = open(&chunks);
        let mut read = Vec::new();
        for to in [0, 530 * MS] {
            demuxer.seek(to).unwrap();
            while let Some(packet) = packet(&mut *demuxer) {
                let Packet::Audio(packet) = packet else {
                    panic!()
                };
                read.push((packet.start, packet.skip_start, packet.skip_end));
            }
        }
        let expected = [(0, 0, 0), (600, 0, 0), (1_200, 120, 240), (25_440, 0, 0)];
        assert_eq!(read, expected);

        // What comes again is where it is, not after what was read.
        demuxer.seek(0).unwrap();
        assert_eq!(rest(&mut *demuxer).len(), 3);
        buffer.remove(0.0, 1.0);
        for pts in [0, 10_000, 20_000, 30_000] {
            buffer.take(sound(pts, 10_000, 0, 0)).unwrap();
        }
        // The decoder needs some of what is before that.
        assert_eq!(rest(&mut *demuxer), of(SOUND, [0, 10, 20, 30]));

        // What is longer may have more missing, and goes on nevertheless.
        buffer.take(sound(500_000, 100_000, 0, 0)).unwrap();
        buffer.take(sound(670_000, 100_000, 0, 0)).unwrap();
        demuxer.seek(500 * MS).unwrap();
        assert_eq!(rest(&mut *demuxer), of(SOUND, [500, 670]));
    }

    #[test]
    fn it_is_sent_to_the_frame_that_is_played_then() {
        let chunks = ChunkDemuxer::new();
        let [mut sound, mut pictures] = two(&chunks);
        let times: Vec<_> = (0..300).map(|at| at * 10).collect();
        give(&mut sound, SOUND, &times);
        let keys: Vec<_> = times
            .iter()
            .map(|time| if time % 500 == 0 { -time } else { *time })
            .collect();
        give(&mut pictures, PICTURES, &keys);
        let mut demuxer = open(&chunks);
        // The last frame before a picture is still of the one before that.
        for (to, sound, picture) in [
            (0, 0, 0),
            (1_500 * MS, 500, 1_500),
            (1_500 * MS - 1, 490, 1_000),
            (500 * MS, 0, 500),
        ] {
            assert_eq!(demuxer.seek(to), Ok(Sought::Exactly));
            let read = rest(&mut *demuxer);
            let first = |kind| read.iter().find(|(of, _)| *of == kind).unwrap().1;
            assert_eq!(
                (first(SOUND), first(PICTURES)),
                (Some(sound), Some(picture))
            );
            assert_eq!(read.last().unwrap().1, Some(2_990));
        }
    }

    #[test]
    fn how_long_it_is() {
        let chunks = ChunkDemuxer::new();
        assert!(chunks.set_duration(0.0));
        // The page has said so, whatever the file says.
        let mut buffer = buffer_for(&chunks, audio().as_ref(), None);
        let said = |seconds| {
            Parsed::Init(InitSegment {
                audio: audio(),
                video: None,
                duration: Some(Duration::from_secs(seconds)),
            })
        };
        buffer.take(said(7)).unwrap();
        assert_eq!(chunks.duration(), 0.0);
        // It has as much as there is.
        give(&mut buffer, SOUND, &[0, 10, 20]);
        assert_eq!(chunks.duration(), 0.03);
        give(&mut buffer, SOUND, &[10]);
        assert_eq!(chunks.duration(), 0.03);

        assert!(chunks.set_duration(5.0));
        assert_eq!(chunks.duration(), 5.0);
        // Nothing may start later, but it isn't cut either.
        assert!(!chunks.set_duration(0.019));
        assert_eq!(chunks.duration(), 5.0);
        assert!(chunks.set_duration(0.02));
        assert_eq!(chunks.duration(), 0.03);
        assert!(chunks.set_duration(f64::INFINITY));
        assert_eq!(chunks.duration(), f64::INFINITY);
        chunks.end_of_stream();
        assert_eq!(chunks.duration(), 0.03);
        // Nor is there more than nothing.
        assert!(chunks.set_duration(9.0));
        buffer.remove(0.0, f64::INFINITY);
        assert_eq!(chunks.buffered(), []);
        chunks.end_of_stream();
        assert_eq!(chunks.duration(), 0.0);

        let chunks = ChunkDemuxer::new();
        let mut buffer = buffer_for(&chunks, audio().as_ref(), None);
        buffer.take(said(7)).unwrap();
        assert_eq!(chunks.duration(), 7.0);
        buffer.take(said(8)).unwrap();
        assert_eq!(chunks.duration(), 7.0);
    }

    /// One that never said what it has isn't waited for once it is gone.
    #[test]
    fn what_there_is_once_the_others_are_gone() {
        let chunks = ChunkDemuxer::new();
        let mut buffers = [(); 3].map(|()| Some(buffer_for(&chunks, audio().as_ref(), None)));
        let is_known = || chunks.lock().is_known;
        buffers[1] = None;
        assert!(!is_known());
        let known = buffers[0].as_mut().unwrap();
        known.take(init(audio(), None)).unwrap();
        assert!(!is_known());
        buffers[2] = None;
        assert!(is_known());
        // It stays so, though nothing is left.
        buffers[0] = None;
        assert!(is_known());

        let chunks = ChunkDemuxer::new();
        drop(buffer_for(&chunks, audio().as_ref(), None));
        assert!(!chunks.lock().is_known);
    }

    /// A page that says that this was all before there was anything.
    #[test]
    fn it_ends_before_it_is_known_what_there_is() {
        let chunks = ChunkDemuxer::new();
        let _buffer = buffer_for(&chunks, audio().as_ref(), None);
        let demuxer = || {
            chunks
                .demuxer(Tracks::SoundAndPictures)
                .map(|open| open.is_some())
        };
        assert_eq!(demuxer(), Ok(false));
        chunks.end_of_stream();
        assert_eq!(demuxer(), Err(Error::NotSupported));
        chunks.reopen();
        assert_eq!(demuxer(), Ok(false));
    }

    /// A buffer counts from when it is known what it has.
    #[test]
    fn what_there_is_of_those_that_are_known() {
        let chunks = ChunkDemuxer::new();
        let mut sound = buffer_for(&chunks, audio().as_ref(), None);
        let mut pictures = buffer_for(&chunks, None, video().as_ref());
        assert!(!sound.is_known());
        assert_eq!(chunks.buffered(), []);
        sound.take(init(audio(), None)).unwrap();
        assert!(sound.is_known() && !pictures.is_known());
        assert_eq!(chunks.buffered(), []);
        give(&mut sound, SOUND, &[0, 10, 20]);
        assert_eq!(chunks.buffered(), [(0.0, 0.03)]);
        pictures.take(init(None, video())).unwrap();
        assert_eq!(chunks.buffered(), []);
        give(&mut pictures, PICTURES, &[0, 10]);
        assert_eq!(chunks.buffered(), [(0.0, 0.02)]);
        // One that is gone doesn't.
        drop(pictures);
        assert_eq!(chunks.buffered(), [(0.0, 0.03)]);
    }

    #[test]
    fn what_there_is_of_all() {
        let chunks = ChunkDemuxer::new();
        let [mut sound, mut pictures] = two(&chunks);
        assert_eq!(chunks.buffered(), []);
        give(&mut sound, SOUND, &[0, 10, 20]);
        assert_eq!(sound.buffered(), [(0.0, 0.03)]);
        assert_eq!(chunks.buffered(), []);
        give(&mut pictures, PICTURES, &[10, 20, 30]);
        assert_eq!(pictures.buffered(), [(0.01, 0.04)]);
        assert_eq!(chunks.buffered(), [(0.01, 0.03)]);
        give(&mut sound, SOUND, &[100, 110, 120, 130]);
        give(&mut pictures, PICTURES, &[90, 100]);
        give(&mut pictures, PICTURES, &[130, 140, 150]);
        let ranges = [(0.01, 0.03), (0.1, 0.11), (0.13, 0.14)];
        assert_eq!(chunks.buffered(), ranges);

        // There may be nothing between one and the next.
        let ranges = [vec![(0, 10), (20, 30)], vec![(10, 20)]];
        assert_eq!(intersection(ranges.into(), false), []);

        // The one that is shorter goes on for as long as the other.
        chunks.end_of_stream();
        let ranges = [(0.01, 0.03), (0.1, 0.11), (0.13, 0.16)];
        assert_eq!(chunks.buffered(), ranges);
        assert_eq!(sound.buffered(), [(0.0, 0.03), (0.1, 0.14)]);
        chunks.reopen();
        assert_eq!(chunks.buffered()[2], (0.13, 0.14));

        // So do the tracks of one.
        let chunks = ChunkDemuxer::new();
        let mut buffer = buffer_of(&chunks, audio(), video());
        give(&mut buffer, SOUND, &[0, 10]);
        assert_eq!((buffer.buffered(), chunks.buffered()), (vec![], vec![]));
        give(&mut buffer, PICTURES, &[0, 10, 20]);
        assert_eq!(buffer.buffered(), [(0.0, 0.02)]);
        chunks.end_of_stream();
        assert_eq!(buffer.buffered(), [(0.0, 0.03)]);
        assert_eq!(chunks.buffered(), [(0.0, 0.03)]);
    }

    /// As the page has set it, though it is kept in microseconds.
    #[test]
    fn the_page_reads_what_it_wrote() {
        let chunks = ChunkDemuxer::new();
        let mut buffer = buffer_of(&chunks, audio(), None);
        assert_eq!(buffer.timestamp_offset(), 0.0);
        for offset in [1.0 / 3.0, -0.0, 1e-9, 1e300] {
            buffer.set_timestamp_offset(offset);
            assert_eq!(buffer.timestamp_offset().to_bits(), offset.to_bits());
        }
        buffer.set_timestamp_offset(1.0 / 3.0);
        give(&mut buffer, SOUND, &[0]);
        assert_eq!(
            buffer.timestamp_offset().to_bits(),
            (1.0f64 / 3.0).to_bits()
        );
        assert_eq!(buffer.buffered(), [(0.333_333, 0.343_333)]);
        // Unless it goes after what was there: then it says how much later that is.
        buffer.set_mode(AppendMode::Sequence);
        give(&mut buffer, SOUND, &[500]);
        assert_eq!(buffer.timestamp_offset(), -0.156_667);
        assert_eq!(buffer.buffered(), [(0.333_333, 0.353_333)]);
        buffer.set_mode(AppendMode::Segments);
        buffer.set_timestamp_offset(-0.01);
        give(&mut buffer, SOUND, &[10]);
        assert_eq!(buffer.buffered()[0], (0.0, 0.01));
        // A bit less than so many microseconds, as numbers are.
        buffer.set_timestamp_offset(1.001);
        give(&mut buffer, SOUND, &[0]);
        assert_eq!(buffer.buffered()[2], (1.001, 1.011));
    }

    /// Its clock's times are seldom whole microseconds, nor are the page's seconds.
    #[test]
    fn a_picture_is_just_where_the_page_says() {
        use crate::mp4_stream_parser::tests::{changed, place};

        let bytes = file("pictures-fragments.mp4");
        let first = &bytes[..place(&bytes, &[b"mdat"]).end];
        for ticks in [0, 1, 500, 525, 4_096, 12_288, 1 << 40] {
            let start = frames(ticks) / 12_288.0;
            let tfdt = [&b"moof"[..], b"traf", b"tfdt"].map(|name| name.try_into().unwrap());
            let bytes = changed(first, &tfdt, 12, &ticks.to_be_bytes());
            let found = |offset, window| {
                let chunks = ChunkDemuxer::new();
                let codecs = "avc1.64000c, mp4a.40.2";
                let mut buffer = chunks.add("video/mp4", codecs).unwrap();
                buffer.set_timestamp_offset(offset);
                buffer.set_append_window(window, f64::INFINITY);
                buffer.push(bytes.clone());
                assert_eq!(buffer.parse(), Ok(false));
                let mut chunks = chunks.lock();
                let pictures = chunks.buffers[0].pictures.as_mut().unwrap();
                pictures.buffered().first().map(|range| range.0)
            };
            assert_eq!(found(-start, 0.0), Some(0), "{ticks}");
            let is_from = ticks * 1_000_000 / 12_288;
            assert_eq!(found(0.0, start), i64::try_from(is_from).ok(), "{ticks}");
        }
    }

    #[test]
    fn only_what_the_page_wants_is_kept() {
        let chunks = ChunkDemuxer::new();
        let mut buffer = buffer_of(&chunks, audio(), None);
        buffer.set_append_window(0.02, 0.04);
        give(&mut buffer, SOUND, &[0, 10, 20, 30, 40, 50]);
        assert_eq!(buffer.buffered(), [(0.02, 0.04)]);
        buffer.set_append_window(0.0, f64::INFINITY);
        give(&mut buffer, SOUND, &[0, 10, 20, 30, 40, 50]);
        assert_eq!(buffer.buffered(), [(0.0, 0.06)]);
        buffer.remove(0.02, 0.04);
        assert_eq!(buffer.buffered(), [(0.0, 0.02), (0.04, 0.06)]);
        buffer.remove(0.04, f64::INFINITY);
        assert_eq!(buffer.buffered(), [(0.0, 0.02)]);
    }

    struct Whole(Vec<u8>);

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

    fn file(name: &str) -> Vec<u8> {
        std::fs::read(format!("tests/data/{name}")).unwrap()
    }

    /// What each has for its decoder, and when that is played.
    fn packets(demuxer: &mut dyn Demuxer) -> [Vec<Packet>; 2] {
        let all = std::iter::from_fn(|| packet(demuxer));
        let (mut sounds, pictures): (Vec<_>, _) =
            all.partition(|packet| matches!(packet, Packet::Audio(_)));
        for packet in &mut sounds {
            if let Packet::Audio(packet) = packet {
                // Of one of which nothing is played it doesn't matter where that
                // would be.
                packet.skip_start += std::mem::take(&mut packet.skip_end);
            }
        }
        [sounds, pictures]
    }

    #[test]
    fn it_is_played_as_the_file_is() {
        const BOTH: (&str, &str) = ("video/mp4", "avc1.64000c, mp4a.40.2");
        for (name, (essence, codecs)) in [
            ("pictures-fragments.mp4", BOTH),
            ("chirp-fragments.m4a", ("audio/mp4", "mp4a.40.2")),
        ] {
            let bytes = file(name);
            let source = Arc::new(Whole(bytes.clone()));
            let mut whole = crate::open(source, Tracks::SoundAndPictures).unwrap();
            let chunks = ChunkDemuxer::new();
            let mut buffer = chunks.add(essence, codecs).unwrap();
            let mut was_in_segment = false;
            for piece in bytes.chunks(777) {
                buffer.push(piece.to_vec());
                assert_eq!(buffer.parse(), Ok(false));
                was_in_segment |= buffer.is_in_segment();
            }
            assert!(was_in_segment && !buffer.is_in_segment());
            chunks.end_of_stream();
            let mut demuxer = open(&chunks);
            assert_eq!((whole.rate(), demuxer.rate()), (22_050, 48_000));
            let expected = packets(&mut *whole);
            assert!(!expected[0].is_empty());
            assert!(packets(&mut *demuxer) == expected, "{name}");
            for to in [30_000, 0, 22_050, 22_049] {
                whole.seek(to).unwrap();
                demuxer.seek(scale(to, 48_000, 22_050)).unwrap();
                let (found, expected) = (packets(&mut *demuxer), packets(&mut *whole));
                assert!(found[1] == expected[1], "{name}, {to}");
                // One may give a bit more of it before.
                let is_same = expected[0].ends_with(&found[0]) || found[0].ends_with(&expected[0]);
                assert!(is_same, "{name}, {to}");
                let Packet::Audio(first) = &found[0][0] else {
                    panic!()
                };
                assert!(first.start <= to.saturating_sub(22_050), "{name}, {to}");
            }
        }
    }

    /// Only its type says so of some.
    #[test]
    fn its_sound_may_have_an_upper_half() {
        for (codec, rate) in [("mp4a.40.2", 48_000), ("mp4a.40.5", 44_100)] {
            let chunks = ChunkDemuxer::new();
            let mut buffer = chunks.add("audio/mp4", codec).unwrap();
            buffer.push(file("chirp-fragments.m4a"));
            assert_eq!(buffer.parse(), Ok(false));
            assert_eq!(open(&chunks).rate(), rate);
            // The one that it is changed to does, too.
            let chunks = ChunkDemuxer::new();
            let mut buffer = chunks.add("audio/mp4", "opus").unwrap();
            assert!(buffer.change_type("audio/mp4", codec));
            buffer.push(file("chirp-fragments.m4a"));
            assert_eq!(buffer.parse(), Ok(false));
            assert_eq!(open(&chunks).rate(), rate);
        }
    }

    /// A player may have so much that it reads no more for now: of a file that is taken to
    /// be all.
    #[test]
    fn what_is_enough_for_now_is_not_the_end() {
        let chunks = ChunkDemuxer::new();
        let mut buffer = buffer_of(&chunks, audio(), None);
        let mut reader = chunks.reader(Tracks::Sound);
        assert!(matches!(reader.read(0, true), Ok(Got::Track(..))));
        assert!(matches!(reader.read(0, true), Ok(Got::NotYet)));
        reader.cut();
        give(&mut buffer, SOUND, &[0]);
        chunks.end_of_stream();
        assert!(matches!(reader.read(0, true), Ok(Got::Samples(_))));
    }

    /// The page's thread has other things to do.
    #[test]
    fn only_so_much_is_taken_apart_at_once() {
        let bytes = file("chirp-fragments.m4a");
        // How many bytes each takes for, and until when all are played then.
        let mut parser = Mp4StreamParser::new(false);
        parser.push(bytes.repeat(5));
        let mut taken = Vec::new();
        let mut end = 0;
        while let Some(parsed) = parser.next().unwrap() {
            let bytes = match parsed {
                Parsed::Frame(_, frame) => {
                    end = frame.pts + frame.duration;
                    frame.data.len()
                }
                _ => 0,
            };
            taken.push((bytes + 4 * 1_024, end));
        }

        let chunks = ChunkDemuxer::new();
        let mut buffer = chunks.add("audio/mp4", "mp4a.40.2").unwrap();
        buffer.push(bytes.repeat(5));
        let mut taken = taken.into_iter();
        let mut counts = Vec::new();
        loop {
            let goes_on = buffer.parse().unwrap();
            // The one that makes it a megabyte is the last.
            let (mut sum, mut end, mut count) = (0, 0, 0);
            while sum <= 1024 * 1024
                && let Some(next) = taken.next()
            {
                (sum, end, count) = (sum + next.0, next.1, count + 1);
            }
            counts.push(count);
            assert_eq!(buffer.processor.group_end(), end);
            if !goes_on {
                break;
            }
        }
        assert!(taken.next().is_none());
        assert!(counts.len() == 3 && counts[0] < 250, "{counts:?}");
        assert_eq!(buffer.parse(), Ok(false));
    }

    /// Of a file with all the pictures of a moment before its sound, or after it.
    #[test]
    fn frames_are_taken_in_the_order_in_which_they_are_decoded() {
        let frame = |dts| CodedFrame {
            data: Vec::new().into(),
            pts: dts,
            dts,
            duration: 10,
            skip_start: 0,
            skip_end: 0,
            is_key: true,
            is_len_guessed: false,
        };
        let mut frames = Frames::default();
        for (kind, dts) in [
            (PICTURES, 0),
            (PICTURES, 10),
            (PICTURES, 25),
            (SOUND, 0),
            (SOUND, 10),
            (SOUND, 20),
            (SOUND, 25),
            // However it is in its own track.
            (SOUND, 5),
            (PICTURES, 40),
        ] {
            frames.of(kind).push_back(frame(dts));
        }
        let taken = std::iter::from_fn(|| frames.pop());
        let taken: Vec<_> = taken.map(|(kind, frame)| (kind, frame.dts)).collect();
        assert_eq!(
            taken,
            [
                (SOUND, 0),
                (PICTURES, 0),
                (SOUND, 10),
                (PICTURES, 10),
                (SOUND, 20),
                (SOUND, 25),
                (SOUND, 5),
                (PICTURES, 25),
                (PICTURES, 40),
            ]
        );

        // Its pictures are first in the file, and are played later than its sound.
        let bytes = file("pictures-fragments.mp4");
        let mut parser = Mp4StreamParser::new(false);
        parser.push(bytes.clone());
        let mut firsts = Vec::new();
        while let Some(parsed) = parser.next().unwrap() {
            if let Parsed::Frame(kind, frame) = parsed
                && firsts.iter().all(|(other, _)| *other != kind)
            {
                firsts.push((kind, frame.pts));
            }
        }
        let chunks = ChunkDemuxer::new();
        let mut buffer = chunks.add("video/mp4", "avc1.64000c, mp4a.40.2").unwrap();
        buffer.set_mode(AppendMode::Sequence);
        buffer.push(bytes);
        assert_eq!(buffer.parse(), Ok(false));
        let first = firsts.iter().map(|(_, pts)| *pts).min();
        assert_eq!(
            first.map(|pts| -seconds(pts)),
            Some(buffer.timestamp_offset()),
            "{firsts:?}"
        );
    }

    #[test]
    fn what_came_before_what_is_broken_is_there() {
        // The data of a fragment ends sooner than it says, so that something in it is
        // taken for a box; and what has pictures, which it isn't for, comes next.
        let whole = file("chirp-fragments.m4a");
        let mut short = whole.clone();
        let data = short.windows(4).position(|kind| kind == b"mdat").unwrap();
        let len = &mut short[data - 4..data];
        let half = u32::from_be_bytes((&*len).try_into().unwrap()) / 2;
        len.copy_from_slice(&half.to_be_bytes());
        let other = [whole, file("pictures-fragments.mp4")].concat();
        for (bytes, error) in [(short, Error::Malformed), (other, Error::NotSupported)] {
            let chunks = ChunkDemuxer::new();
            let mut buffer = chunks.add("audio/mp4", "mp4a.40.2").unwrap();
            buffer.push(bytes);
            assert_eq!(buffer.parse(), Err(error));
            assert_eq!(buffer.buffered().len(), 1);
        }
    }

    #[test]
    fn it_starts_over_after_an_error() {
        let bytes = file("chirp-fragments.m4a");
        let chunks = ChunkDemuxer::new();
        let mut buffer = chunks.add("audio/mp4", "mp4a.40.2").unwrap();
        let moof = bytes.windows(4).position(|name| name == b"moof").unwrap() - 4;
        buffer.push(bytes[..moof + 100].to_vec());
        assert_eq!(buffer.parse(), Ok(false));
        assert!(!buffer.is_in_segment());
        buffer.push(vec![0; 10_000]);
        assert!(buffer.parse().is_err());
        assert!(buffer.parse().is_err());
        buffer.reset();
        assert_eq!(buffer.parse(), Ok(false));
        // It is known what it has.
        buffer.push(bytes[moof..].to_vec());
        assert_eq!(buffer.parse(), Ok(false));
        assert_eq!(buffer.buffered().len(), 1);
    }
}
