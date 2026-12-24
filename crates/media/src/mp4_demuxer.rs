//! MP4 files taken apart (Chromium has FFmpeg's `mov.c`).
//!
//! Such a file has an index. Either that is of all of the file, at its start or
//! at its end; or the file comes in fragments, and each has its own.

use std::collections::VecDeque;
use std::time::Duration;

use protocol::audio::MAX_CHANNELS;

use crate::audio::{AudioCodec, AudioConfig, AudioPacket, AudioTrack};
use crate::bytes::Bytes;
use crate::demuxer::{Demuxer, Packet, Sought, Tracks};
use crate::ffmpeg_audio_decoder::AacForm;
use crate::mp3_frame::FrameHeader;
use crate::mp4_box::BoxHeader;
use crate::mp4_samples::Sample;
use crate::mp4_track::{Description, Edit, Movie, Track};
use crate::mp4_walk::{Mp4File, Step, Walk};
use crate::packet_times::{MICROSECONDS, PacketTimes, last_while, scale, time_of};
use crate::video::{VideoConfig, VideoPacket};
use crate::{Error, ReadError, opus};

/// How far apart in time what two tracks have next may be, in microseconds, for
/// it to be read in the file's order, which is to go through the file once. If it
/// is further, what is played first is, wherever it is. (So does FFmpeg's
/// `mov_find_next_sample`.)
const MOST_APART: u64 = 1_000_000;

/// How many samples are looked at for what they are decoded to, if the first
/// ones are broken.
const LOOKED_AT: usize = 8;

/// How many bytes of pictures may come before the first sound. It isn't looked
/// for any further then.
const MOST_BEFORE_SOUND: usize = 150 * 1024 * 1024;

pub(crate) struct Mp4Demuxer {
    file: Mp4File,
    sound: Option<Sound>,
    pictures: Option<Pictures>,
    video_len: Option<Duration>,
    /// Pictures that came before the first sound, which was needed to know what
    /// the sound is: they are next.
    read: VecDeque<VideoPacket>,
}

enum Turn {
    Sound,
    Pictures,
}

impl Mp4Demuxer {
    /// Of the file that `bytes` has from `start` on.
    pub(crate) fn open(mut bytes: Bytes, start: u64, tracks: Tracks) -> Result<Self, Error> {
        let mut position = start;
        let moov = loop {
            let header = BoxHeader::at(&mut bytes, position)
                .map_err(Error::Read)?
                .ok_or(Error::NotSupported)?;
            if &header.kind == b"moov" {
                break header;
            }
            position = header.end.ok_or(Error::NotSupported)?;
        };
        let boxes = moov.read(&mut bytes)?;
        let movie = Movie::read(&boxes).ok_or(Error::NotSupported)?;

        // Both are known to the file before it is read for either.
        let mut file = Mp4File::new(bytes, moov.end);
        let sound = movie.sound();
        let sound = sound.map(|(track, description)| (Walk::new(track, &mut file), description));
        let (mut pictures, mut video_len) = (None, None);
        if let Some((track, config)) = movie.pictures() {
            let clock = track.timescale;
            let len = |track: &Track, end| {
                let ticks = track.played(end, |ticks| ticks)?;
                Some(time_of(ticks, clock))
            };
            video_len = len(&track, None);
            if tracks == Tracks::SoundAndPictures {
                let config = config.ok_or(Error::NotSupported)?;
                let mut walk = Walk::new(track, &mut file);
                if video_len.is_none() {
                    let end = walk.guess_end(&mut file).map_err(Error::Read)?;
                    video_len = len(&walk.track, end);
                }
                walk.seek_key(0, 0, &mut file).map_err(Error::Read)?;
                pictures = Some(Pictures {
                    walk,
                    config,
                    key: None,
                });
            }
        }
        let mut demuxer = Self {
            file,
            sound: None,
            pictures,
            video_len,
            read: VecDeque::new(),
        };
        if let Some((walk, description)) = sound {
            demuxer.sound = demuxer.open_sound(walk, description)?;
        }
        if demuxer.sound.is_none() && demuxer.pictures.is_none() {
            return Err(Error::NotSupported);
        }
        Ok(demuxer)
    }

    /// The sound that `walk` goes through; none if it isn't known what it is
    /// decoded to.
    fn open_sound(
        &mut self,
        mut walk: Walk,
        description: Description,
    ) -> Result<Option<Sound>, Error> {
        // One guess is enough for a file.
        let is_known = self.pictures.is_some() || walk.track.played(None, |ticks| ticks).is_some();
        let end = if is_known {
            None
        } else {
            walk.guess_end(&mut self.file).map_err(Error::Read)?
        };
        walk.seek(0, 0, &mut self.file).map_err(Error::Read)?;
        let form = match description.form {
            Some((sample_rate, channels)) => Some(Form {
                sample_rate,
                channels,
                packet: None,
            }),
            None => self
                .look_for_form(&mut walk, &description)
                .map_err(Error::Read)?,
        };
        let is_one =
            |form: &Form| form.sample_rate != 0 && (1..=MAX_CHANNELS).contains(&form.channels);
        let Some(form) = form.filter(is_one) else {
            return Ok(None);
        };
        let mut sound = Sound {
            walk,
            track: AudioTrack {
                config: AudioConfig {
                    codec: description.codec,
                    sample_rate: form.sample_rate,
                    channels: form.channels,
                    extra_data: description.extra_data,
                },
                frames: None,
            },
            times: PacketTimes::new(form.sample_rate),
            packet: form.packet,
        };
        let frames = |ticks| sound.frames(ticks);
        sound.track.frames = sound.walk.track.played(end, frames);
        Ok(Some(sound))
    }

    /// Reads on to the first sample of `sound` that says what it is decoded to.
    fn look_for_form(
        &mut self,
        sound: &mut Walk,
        description: &Description,
    ) -> Result<Option<Form>, ReadError> {
        let (mut looked_at, mut before) = (0, 0_usize);
        while looked_at < LOOKED_AT && before <= MOST_BEFORE_SOUND {
            match (self.turn(Some(sound)), &mut self.pictures) {
                (Some(Turn::Pictures), Some(pictures)) => {
                    if let Some(packet) = pictures.step(&mut self.file, Some(sound))? {
                        before = before.saturating_add(packet.data.len());
                        self.read.push_back(packet);
                    }
                }
                _ => {
                    let Some(sample) = sound.sample() else {
                        if sound.read(&mut self.file)? {
                            continue;
                        }
                        break;
                    };
                    let Some(data) = self.file.data(&sample)? else {
                        break;
                    };
                    let form = Form::of(description, &data);
                    if form.is_some() {
                        return Ok(form);
                    }
                    // No decoder makes anything of it either.
                    sound.next();
                    looked_at = looked_at.saturating_add(1);
                }
            }
        }
        Ok(None)
    }

    /// Which goes on, `sound` or the pictures; none if there is no more.
    fn turn(&self, sound: Option<&Walk>) -> Option<Turn> {
        let pictures = self.pictures.as_ref().map(|pictures| &pictures.walk);
        let sound = sound.and_then(Walk::ahead);
        let pictures = pictures.and_then(Walk::ahead);
        let is_sound = match (sound, pictures) {
            (Some(sound), Some(pictures)) => {
                let apart = sound.time.abs_diff(pictures.time);
                if apart > MOST_APART && self.file.can_jump() {
                    sound.time < pictures.time
                } else {
                    sound.byte < pictures.byte
                }
            }
            (None, None) => return None,
            (sound, _) => sound.is_some(),
        };
        Some(if is_sound {
            Turn::Sound
        } else {
            Turn::Pictures
        })
    }
}

impl Demuxer for Mp4Demuxer {
    fn audio(&self) -> Option<&AudioTrack> {
        self.sound.as_ref().map(|sound| &sound.track)
    }

    fn video(&self) -> Option<&VideoConfig> {
        self.pictures.as_ref().map(|pictures| &pictures.config)
    }

    fn video_len(&self) -> Option<Duration> {
        self.video_len
    }

    fn audio_to(&self) -> Option<u64> {
        let ahead = self.sound.as_ref()?.walk.ahead()?;
        Some(scale(ahead.time, self.rate(), MICROSECONDS))
    }

    fn video_to(&self) -> Option<Duration> {
        if !self.read.is_empty() {
            // They are from the start of the file.
            return Some(Duration::ZERO);
        }
        self.pictures.as_ref()?.walk.shown_from()
    }

    fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
        if let Some(packet) = self.read.pop_front() {
            return Ok(Some(Packet::Video(packet)));
        }
        loop {
            let turn = self.turn(self.sound.as_ref().map(|sound| &sound.walk));
            let packet = match (turn, &mut self.sound, &mut self.pictures) {
                (Some(Turn::Sound), Some(sound), _) => {
                    let packet = sound.step(&mut self.file).map_err(Error::Read)?;
                    packet.map(Packet::Audio)
                }
                (Some(Turn::Pictures), sound, Some(pictures)) => {
                    let sound = sound.as_ref().map(|sound| &sound.walk);
                    let packet = pictures.step(&mut self.file, sound);
                    packet.map_err(Error::Read)?.map(Packet::Video)
                }
                _ => return Ok(None),
            };
            if packet.is_some() {
                return Ok(packet);
            }
        }
    }

    fn seek(&mut self, to: u64) -> Result<Sought, Error> {
        let rate = self.rate();
        self.read.clear();
        if let Some(pictures) = &mut self.pictures {
            let tick = last_while(to, pictures.walk.track.timescale, rate);
            let (edit, since) = pictures.walk.edit_at(tick);
            let sought = pictures.walk.seek_key(edit, since, &mut self.file);
            sought.map_err(Error::Read)?;
        }
        if let Some(sound) = &mut self.sound {
            let tick = scale(to, sound.walk.track.timescale, rate);
            let (edit, since) = sound.walk.edit_at(tick);
            let sought = sound.go_to(edit, since, &mut self.file);
            sought.map_err(Error::Read)?;
        }
        Ok(Sought::Exactly)
    }

    fn place(&self) -> Option<(u64, u64)> {
        if let Some(pictures) = &self.pictures {
            let (time, byte) = pictures.key?;
            return Some((scale(time, self.rate(), MICROSECONDS), byte));
        }
        let sound = self.sound.as_ref()?;
        let place = sound.walk.place()?;
        let edit = sound.walk.edit()?;
        Some((sound.played_at(edit, sound.frames(place.tick)), place.byte))
    }
}

struct Sound {
    walk: Walk,
    track: AudioTrack,
    times: PacketTimes,
    /// How many frames each packet has, if they all have as many and may be of
    /// more than their time: what is after the sound is in the last one.
    packet: Option<u32>,
}

impl Sound {
    /// How many frames so many ticks are.
    fn frames(&self, ticks: u64) -> u64 {
        let clock = self.walk.track.timescale;
        scale(ticks, self.track.config.sample_rate, clock)
    }

    /// The track's frame that `frame` of the media is, if `edit` has it, or else
    /// where that starts.
    fn played_at(&self, edit: &Edit, frame: u64) -> u64 {
        let since = frame.saturating_sub(self.frames(edit.media.start));
        self.frames(edit.at).saturating_add(since)
    }

    /// How many frames `sample` is decoded to, which may be more than it plays
    /// for.
    fn len(&self, sample: Sample, data: &[u8]) -> Option<u64> {
        if self.track.config.codec == AudioCodec::Opus {
            return opus::frames(data).map(u64::from);
        }
        let end = sample.start.saturating_add(u64::from(sample.ticks));
        let said = self.frames(end).saturating_sub(self.frames(sample.start));
        Some(self.packet.map_or(said, u64::from))
    }

    /// See [`Walk::seek`].
    fn go_to(&mut self, edit: usize, since: u64, file: &mut Mp4File) -> Result<(), ReadError> {
        self.times.reset();
        self.walk.seek(edit, since, file)
    }

    /// Goes on by a step, of which there may come a packet.
    fn step(&mut self, file: &mut Mp4File) -> Result<Option<AudioPacket>, ReadError> {
        let (sample, data) = match self.walk.step(file)? {
            Step::Sample(sample, data) => (sample, data),
            Step::Nothing => return Ok(None),
            Step::EditEnds => {
                self.go_to(self.walk.next_edit(), 0, file)?;
                return Ok(None);
            }
        };
        if data.is_empty() {
            // It is known to be missing.
            self.times.reset();
            return Ok(None);
        }
        let len = self.len(sample, &data);
        let said = self.frames(sample.shown());
        let start = self.times.start(said, len);
        Ok(self.walk.edit().map(|edit| {
            let before = self.frames(edit.media.start).saturating_sub(start);
            let end = start.saturating_add(len.unwrap_or(0));
            let after = end.saturating_sub(self.frames(edit.media.end));
            let short = |frames| u32::try_from(frames).unwrap_or(u32::MAX);
            AudioPacket {
                data,
                start: self.played_at(edit, start),
                skip_start: short(before),
                skip_end: short(after),
            }
        }))
    }
}

struct Pictures {
    walk: Walk,
    config: VideoConfig,
    /// Of the last one that was read that is made from no other: from when on, in
    /// microseconds, all that is played is after which byte of the file.
    key: Option<(u64, u64)>,
}

impl Pictures {
    /// See [`Sound::step`]. `sound` is the sound that they go with.
    fn step(
        &mut self,
        file: &mut Mp4File,
        sound: Option<&Walk>,
    ) -> Result<Option<VideoPacket>, ReadError> {
        let (sample, data) = match self.walk.step(file)? {
            Step::Sample(sample, data) => (sample, data),
            Step::Nothing => return Ok(None),
            Step::EditEnds => {
                self.walk.seek_key(self.walk.next_edit(), 0, file)?;
                return Ok(None);
            }
        };
        let Some(edit) = self.walk.edit().filter(|_| !data.is_empty()) else {
            return Ok(None);
        };
        let start = sample.shown();
        let end = start.saturating_add(u64::from(sample.ticks));
        let time = |tick: u64| {
            let tick = tick.min(edit.media.end);
            let since = tick.saturating_sub(edit.media.start);
            time_of(edit.at.saturating_add(since), self.walk.track.timescale)
        };
        let (from, to) = (time(start), time(end));
        // One that is there already as the edit starts is seen, too.
        let is_shown = start < edit.media.end
            && end.max(start.saturating_add(1)) > edit.media.start
            && self.config.is_shown(&data);
        if sample.is_key {
            // Sound that goes with it may have come before it, or be before it in
            // the file and come later.
            let shown = u64::try_from(from.as_micros()).unwrap_or(u64::MAX);
            let sound = sound.and_then(|sound| Some((sound.ahead()?.time, sound.place()?.byte)));
            let (next, byte) = sound.unwrap_or((shown, sample.from));
            self.key = Some((shown.max(next), sample.from.min(byte)));
        }
        Ok(Some(VideoPacket {
            data,
            time: is_shown.then_some(from),
            duration: to.saturating_sub(from),
            is_key: sample.is_key,
        }))
    }
}

/// What the sound is decoded to.
struct Form {
    /// Not 0.
    sample_rate: u32,
    /// 1 to [`MAX_CHANNELS`].
    channels: u8,
    packet: Option<u32>,
}

impl Form {
    /// Of a sample that has `data`; none if that is broken.
    fn of(description: &Description, data: &[u8]) -> Option<Self> {
        if description.codec == AudioCodec::Aac {
            let form = AacForm::of(&description.extra_data, data)?;
            return Some(Self {
                sample_rate: form.sample_rate,
                channels: form.channels,
                packet: Some(form.frames),
            });
        }
        let header = FrameHeader::parse(data)?;
        Some(Self {
            sample_rate: header.sample_rate,
            channels: header.channels,
            packet: u32::try_from(header.frames()).ok(),
        })
    }
}
