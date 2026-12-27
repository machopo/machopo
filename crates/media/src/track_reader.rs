//! What a file has to be played: its sound, from its first frame on, whatever is
//! wrong in the middle of it (Chromium's `media::DecoderStream` and
//! `AudioDiscardHelper`), and the packets of its pictures.

use std::collections::VecDeque;
use std::time::Duration;

use protocol::audio::AudioFormat;

use crate::Error;
use crate::audio::{AudioBuffer, AudioConfig, AudioDecoder, AudioPacket};
use crate::audio_converter::AudioConverter;
use crate::demuxer::{Demuxer, Packet, Sought};
use crate::packet_times::{most_off, scale, ticks_by, ticks_until};
use crate::video::{VideoConfig, VideoPacket};

/// The most silence that is made up at once, in frames: what is missing may be
/// long.
const SILENCE: u64 = 4_096;

/// How many bytes of a track are kept that nobody wants yet, as the other one is
/// that far behind it in the file. The file is taken to end there, as it is by
/// Chromium.
pub(crate) const MOST_KEPT: usize = 150 * 1024 * 1024;

/// Takes a file apart, once it is known what it is: none before that.
pub(crate) type Opener = Box<dyn FnMut() -> Result<Option<Box<dyn Demuxer>>, Error> + Send>;

/// Reads a file as far as it is asked to. All that waits for the file is here.
pub(crate) enum TrackReader {
    /// Nothing has been read.
    New(Opener),
    Open(Box<Open>),
}

pub(crate) struct Open {
    demuxer: Box<dyn Demuxer>,
    /// None if none is played.
    sound: Option<Sound>,
    /// Sound that was come by on the way to a picture, before anybody wanted it,
    /// and how many bytes it has.
    packets: VecDeque<Kept>,
    kept: usize,
    /// Comes after silence that is still to be made up.
    next: Option<AudioBuffer>,
    /// Where the last sound that was decoded ends, of what was read since it was
    /// last elsewhere; and whether that is where it is in the track, and not
    /// about there.
    end: Option<u64>,
    exact: bool,
    /// When the last of the pictures ends, of those that were read since then: of
    /// a file whose pictures aren't played, as it says.
    pictures_end: Duration,
    /// Nothing more of the file is read.
    is_over: bool,
}

/// What waits for its decoder.
enum Kept {
    Packet(AudioPacket),
    /// What the packets that follow are of.
    Config(AudioConfig),
}

/// How the sound is played.
struct Sound {
    format: AudioFormat,
    /// What the decoder decodes.
    config: AudioConfig,
    decoder: Box<dyn AudioDecoder>,
    /// Makes that of it, if what comes may change: a file has it as it is.
    converter: Option<AudioConverter>,
}

pub(crate) enum Read {
    /// What is in the file: the first of all; and what its pictures are, if they
    /// are played.
    Track(Track, Option<VideoConfig>),
    /// It goes on from elsewhere, and so many frames the track has as far as is
    /// known by now.
    Sought(Sought, Option<u64>),
    /// The samples that follow.
    Samples(Vec<f32>),
    /// So many frames follow that there is no sound for; none, if only sound was
    /// there and nobody wanted it.
    Silence(u64),
    /// The next packet of its pictures.
    Picture(VideoPacket),
    /// What those that follow are of, which may be what they were.
    Pictures(VideoConfig),
    /// There is no more yet, nor anything left of the sound, though nobody wanted
    /// it: see [`Demuxer::is_waiting`].
    NotYet,
    /// There is no more. The track has so many frames, if that has shown.
    End(Option<u64>),
}

/// What a player has to know of a file.
#[derive(Clone, Copy)]
pub(crate) struct Track {
    /// None if no sound is played.
    pub(crate) format: Option<AudioFormat>,
    /// How many frames a second has: moments, if there is no sound
    /// ([`Demuxer::rate`]).
    pub(crate) rate: u32,
    /// How many it has, or its pictures if those are longer: see
    /// [`AudioTrack::frames`](crate::AudioTrack::frames).
    pub(crate) frames: Option<u64>,
}

impl TrackReader {
    /// What there is from frame `from` on, which is where the last sound that was
    /// read ended; or a picture that is before that in the file, or before the
    /// next packet if nobody `wants_sound`. After an error there is nothing more.
    pub(crate) fn read(&mut self, from: u64, wants_sound: bool) -> Result<Read, Error> {
        match self {
            Self::New(open) => {
                let Some(demuxer) = open()? else {
                    return Ok(Read::NotYet);
                };
                let open = Open::of(demuxer)?;
                let read = Read::Track(open.track(), open.demuxer.video().cloned());
                *self = Self::Open(Box::new(open));
                Ok(read)
            }
            Self::Open(open) => open.read(from, wants_sound),
        }
    }

    /// See [`Demuxer::place`].
    pub(crate) fn place(&self) -> Option<(u64, u64)> {
        match self {
            Self::New(..) => None,
            Self::Open(open) => open.demuxer.place(),
        }
    }

    /// See [`Demuxer::video_to`].
    pub(crate) fn video_to(&self) -> Option<Duration> {
        match self {
            Self::New(..) => None,
            Self::Open(open) => open.video_to(),
        }
    }

    /// The file is taken to end where it is by now, until it is sent elsewhere.
    pub(crate) fn cut(&mut self) {
        if let Self::Open(open) = self {
            open.cut();
        }
    }

    /// The next read is from frame `to` on, wherever the last one ended. What
    /// that failed with is over, if it was only interrupted.
    pub(crate) fn seek(&mut self, to: u64) -> Result<Read, Error> {
        let Self::Open(open) = self else {
            return Err(Error::NotSupported);
        };
        let sought = open.demuxer.seek(to)?;
        if let Some(sound) = &mut open.sound {
            sound.reset();
        }
        open.packets.clear();
        (open.kept, open.next, open.end) = (0, None, None);
        open.exact = sought == Sought::Exactly;
        if open.demuxer.video().is_some() {
            open.pictures_end = Duration::ZERO;
        }
        open.is_over = false;
        Ok(Read::Sought(sought, open.frames()))
    }
}

impl Sound {
    fn of(demuxer: &dyn Demuxer) -> Result<Self, Error> {
        let config = &demuxer.audio().ok_or(Error::NotSupported)?.config;
        let own = format_of(config)?;
        let rate = demuxer.played_at();
        Ok(Self {
            format: rate.map_or(own, |sample_rate| AudioFormat {
                sample_rate,
                channels: 2,
            }),
            config: config.clone(),
            decoder: crate::audio_decoder(config)?,
            converter: rate.map(|rate| AudioConverter::new(own, rate)),
        })
    }

    /// What it is sent from now on is of `config`. All that its decoder had to give was
    /// received, after nothing was to follow.
    fn change(&mut self, config: AudioConfig) -> Result<(), Error> {
        let own = format_of(&config)?;
        self.decoder = crate::audio_decoder(&config)?;
        self.config = config;
        if let Some(converter) = &mut self.converter {
            converter.set_input(own);
        }
        Ok(())
    }

    /// See [`AudioDecoder::receive`].
    fn receive(&mut self) -> Result<Option<AudioBuffer>, Error> {
        let Some(converter) = &mut self.converter else {
            return self.decoder.receive();
        };
        loop {
            if let Some(buffer) = converter.receive() {
                return Ok(Some(buffer));
            }
            let Some(buffer) = self.decoder.receive()? else {
                return Ok(None);
            };
            converter.send(&buffer);
        }
    }

    /// See [`AudioDecoder::held`]: so many frames as they are played.
    fn held(&self) -> u64 {
        let held = self.decoder.held().into();
        scale(held, self.format.sample_rate, self.config.sample_rate)
    }

    /// Nothing follows what it was sent: whether there is more to receive.
    fn finish(&mut self) -> Result<bool, Error> {
        if self.decoder.finish()? {
            return Ok(true);
        }
        let converter = self.converter.as_mut();
        Ok(converter.is_some_and(AudioConverter::finish))
    }

    fn reset(&mut self) {
        self.decoder.reset();
        if let Some(converter) = &mut self.converter {
            converter.reset();
        }
    }
}

/// What sound of `config` is decoded to, if that can be played.
fn format_of(config: &AudioConfig) -> Result<AudioFormat, Error> {
    let format = AudioFormat {
        sample_rate: config.sample_rate,
        channels: config.channels,
    };
    format.check().then_some(format).ok_or(Error::NotSupported)
}

impl Open {
    /// What `demuxer` takes apart, before anything of it is read.
    fn of(demuxer: Box<dyn Demuxer>) -> Result<Self, Error> {
        let sound = match Sound::of(&*demuxer) {
            Ok(sound) => Some(sound),
            // They are played without it.
            Err(_) if demuxer.video().is_some() => None,
            Err(error) => return Err(error),
        };
        Ok(Self::new(demuxer, sound))
    }

    fn new(demuxer: Box<dyn Demuxer>, sound: Option<Sound>) -> Self {
        let pictures_end = match demuxer.video() {
            Some(_) => Duration::ZERO,
            None => demuxer.video_len().unwrap_or_default(),
        };
        Self {
            demuxer,
            sound,
            packets: VecDeque::new(),
            kept: 0,
            next: None,
            end: Some(0),
            exact: true,
            pictures_end,
            is_over: false,
        }
    }

    fn track(&self) -> Track {
        Track {
            format: self.sound.as_ref().map(|sound| sound.format),
            rate: self.demuxer.rate(),
            frames: self.frames(),
        }
    }

    /// How many frames there are, as far as the file says or it can be guessed.
    fn frames(&self) -> Option<u64> {
        let audio = self.sound.as_ref().and_then(|_| self.demuxer.audio());
        let pictures = self.demuxer.video_len().map(|len| self.frames_until(len));
        audio.and_then(|track| track.frames).max(pictures)
    }

    /// The first frame that isn't before `time`.
    fn frames_until(&self, time: Duration) -> u64 {
        ticks_until(time, self.demuxer.rate())
    }

    fn cut(&mut self) {
        (self.is_over, self.exact) = (true, false);
    }

    fn read(&mut self, from: u64, wants_sound: bool) -> Result<Read, Error> {
        // There may be more since. And what a page gave is in memory anyway: it isn't cut.
        self.is_over = self.is_over && !self.demuxer.is_waiting();
        loop {
            if wants_sound && let Some(read) = self.read_sound(from)? {
                return Ok(read);
            }
            let packet = if self.is_over {
                None
            } else {
                self.demuxer.next_packet()?
            };
            match packet {
                Some(Packet::Audio(packet)) if self.sound.is_some() => {
                    self.kept = self.kept.saturating_add(packet.data.len());
                    self.packets.push_back(Kept::Packet(packet));
                    if self.kept > MOST_KEPT {
                        self.cut();
                    }
                }
                Some(Packet::AudioConfig(config)) if self.sound.is_some() => {
                    self.packets.push_back(Kept::Config(config));
                }
                Some(Packet::Audio(_) | Packet::AudioConfig(_)) => {}
                Some(Packet::VideoConfig(config)) => return Ok(Read::Pictures(config)),
                Some(Packet::Video(packet)) => {
                    if let Some(time) = packet.time {
                        // One of no length is seen, too.
                        let shown = packet.duration.max(Duration::from_micros(1));
                        self.pictures_end = self.pictures_end.max(time.saturating_add(shown));
                    }
                    return Ok(Read::Picture(packet));
                }
                None if self.demuxer.is_waiting() => {
                    // Nobody comes back for what is kept until there is more.
                    return Ok(self.read_sound(from)?.unwrap_or(Read::NotYet));
                }
                None if !self.is_over => {
                    self.is_over = true;
                    // Its last sound may have waited for that.
                    continue;
                }
                None => {}
            }
            if !wants_sound {
                return Ok(Read::Silence(0));
            }
            if self.is_over && self.packets.is_empty() {
                let left = self.frames_until(self.pictures_end).saturating_sub(from);
                return Ok(if left == 0 {
                    Read::End(self.shown())
                } else {
                    self.silence(left)
                });
            }
        }
    }

    /// What there is of the sound without reading on in the file.
    fn read_sound(&mut self, from: u64) -> Result<Option<Read>, Error> {
        let channels = self.channels();
        let Some(sound) = &mut self.sound else {
            return Ok(self.is_silent(from));
        };
        loop {
            let buffer = match self.next.take() {
                Some(buffer) => buffer,
                None => match sound.receive()? {
                    Some(buffer) => {
                        let frames = buffer.samples.len().checked_div(channels);
                        let last = buffer.start.saturating_add(frames.unwrap_or(0) as u64);
                        self.end = Some(self.end.map_or(last, |end| end.max(last)));
                        buffer
                    }
                    None => match self.packets.pop_front() {
                        Some(Kept::Packet(packet)) => {
                            self.kept = self.kept.saturating_sub(packet.data.len());
                            sound.decoder.send(&packet)?;
                            continue;
                        }
                        Some(Kept::Config(config)) if config == sound.config => continue,
                        Some(Kept::Config(config)) => {
                            if sound.decoder.finish()? {
                                self.packets.push_front(Kept::Config(config));
                            } else {
                                sound.change(config)?;
                            }
                            continue;
                        }
                        None => {
                            let to = from.saturating_add(sound.held());
                            let is_last = match self.demuxer.audio_to() {
                                _ if self.is_over => true,
                                Some(next) => !follows(next, to, self.demuxer.rate()),
                                // Of a file that has only sound it isn't known.
                                None => self.demuxer.video().is_some(),
                            };
                            if is_last && sound.finish()? {
                                continue;
                            }
                            return Ok(self.is_silent(from));
                        }
                    },
                },
            };
            let missing = buffer.start.saturating_sub(from);
            if missing > 0 {
                self.next = Some(buffer);
                return Ok(Some(self.silence(missing)));
            }
            // What is there twice counts once.
            let twice = samples(from.saturating_sub(buffer.start), channels);
            let mut found = buffer.samples;
            if twice < found.len() {
                found.drain(..twice);
                return Ok(Some(Read::Samples(found)));
            }
        }
    }

    /// The silence that is known to follow, though there may be sound after it.
    fn is_silent(&self, from: u64) -> Option<Read> {
        let rate = self.demuxer.rate();
        let sound = self.sound.as_ref().filter(|_| !self.is_over);
        let held = sound.map_or(0, Sound::held);
        let to = match sound.and_then(|_| self.demuxer.audio_to()) {
            // The decoder may have some of it left, too.
            Some(next) if follows(next, from.saturating_add(held), rate) => return None,
            Some(next) => next,
            // It is over: as far as there are pictures.
            None => ticks_by(self.video_to()?, rate),
        };
        let left = to.saturating_sub(from);
        (left > 0).then(|| self.silence(left))
    }

    /// `frames` of silence, or as much of it as is made at once.
    fn silence(&self, frames: u64) -> Read {
        // It takes no room if it has no channels.
        let most = self.sound.as_ref().map_or(u64::MAX, |_| SILENCE);
        Read::Silence(frames.min(most))
    }

    fn channels(&self) -> usize {
        let sound = self.sound.as_ref();
        sound.map_or(0, |sound| sound.format.channels.into())
    }

    fn video_to(&self) -> Option<Duration> {
        self.demuxer.video_to().filter(|_| !self.is_over)
    }

    /// How many frames there are, all having been read, if that shows.
    fn shown(&self) -> Option<u64> {
        // It may be sent to where there is no more sound.
        let sound = self.sound.as_ref().map_or(Some(0), |_| self.end);
        let end = sound?.max(self.frames_until(self.pictures_end));
        // The file knows better how long its pictures are, if that is as good as
        // the same: here, one ends after a whole number of microseconds.
        let near = u64::from(self.demuxer.rate() / 1_000);
        let is_near = |said: u64| said.abs_diff(end) <= near;
        let has_pictures = self.pictures_end > Duration::ZERO;
        let is_as_said = has_pictures && self.frames().is_some_and(is_near);
        (self.exact && !is_as_said).then_some(end)
    }
}

/// Whether sound that a file has from `next` on may follow what ends at frame `to`: some
/// files aren't that exact.
fn follows(next: u64, to: u64, rate: u32) -> bool {
    next.saturating_sub(to) <= most_off(rate)
}

/// How many samples `frames` have.
fn samples(frames: u64, channels: usize) -> usize {
    usize::try_from(frames)
        .unwrap_or(usize::MAX)
        .saturating_mul(channels)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use gfx::{Size, VideoRotation};

    use super::*;
    use crate::audio::{AudioCodec, AudioConfig, AudioTrack};
    use crate::video::VideoCodec;

    /// Buffers of one channel, whose samples are their frames' numbers: where
    /// each starts, and how many it has. A seek leaves out none; to an odd frame
    /// it is about there.
    struct Buffers(std::vec::IntoIter<(u64, usize)>, AudioTrack);

    impl Demuxer for Buffers {
        fn audio(&self) -> Option<&AudioTrack> {
            Some(&self.1)
        }

        fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
            Ok(self.0.next().map(|(start, frames)| {
                Packet::Audio(AudioPacket {
                    data: vec![0; frames].into(),
                    start,
                    skip_start: 0,
                    skip_end: 0,
                })
            }))
        }

        fn seek(&mut self, to: u64) -> Result<Sought, Error> {
            Ok(if to.is_multiple_of(2) {
                Sought::Exactly
            } else {
                Sought::About
            })
        }
    }

    struct Numbers(Option<AudioBuffer>);

    impl AudioDecoder for Numbers {
        fn send(&mut self, packet: &AudioPacket) -> Result<(), Error> {
            let samples = (packet.start..).take(packet.data.len());
            self.0 = Some(AudioBuffer {
                start: packet.start,
                samples: samples.map(|frame| frame as f32).collect(),
            });
            Ok(())
        }

        fn receive(&mut self) -> Result<Option<AudioBuffer>, Error> {
            Ok(self.0.take())
        }

        fn reset(&mut self) {}
    }

    /// The same, but the sound of a packet comes with the next one, or once there is
    /// none: how often it was told so.
    #[derive(Default)]
    struct Late {
        ready: Option<AudioBuffer>,
        late: Option<AudioPacket>,
        finished: Arc<AtomicU32>,
    }

    impl Late {
        fn next(&mut self, packet: Option<AudioPacket>) {
            assert_eq!(self.ready, None);
            if let Some(packet) = std::mem::replace(&mut self.late, packet) {
                let mut numbers = Numbers(None);
                numbers.send(&packet).unwrap();
                self.ready = numbers.0;
            }
        }
    }

    impl AudioDecoder for Late {
        fn send(&mut self, packet: &AudioPacket) -> Result<(), Error> {
            self.next(Some(packet.clone()));
            Ok(())
        }

        fn receive(&mut self) -> Result<Option<AudioBuffer>, Error> {
            Ok(self.ready.take())
        }

        fn held(&self) -> u32 {
            self.late
                .as_ref()
                .map_or(0, |packet| packet.data.len() as u32)
        }

        #[expect(clippy::disallowed_methods, reason = "it is told a few times")]
        fn finish(&mut self) -> Result<bool, Error> {
            if self.late.is_some() {
                self.finished.fetch_add(1, Ordering::Relaxed);
            }
            self.next(None);
            Ok(self.ready.is_some())
        }

        fn reset(&mut self) {
            (self.ready, self.late) = (None, None);
        }
    }

    /// How the tests' sound is coded: so many frames a second, of one channel.
    const RATE: u32 = 8_000;

    fn sound() -> AudioTrack {
        AudioTrack {
            config: AudioConfig {
                codec: AudioCodec::PcmF32,
                sample_rate: RATE,
                channels: 1,
                extra_data: Box::default(),
            },
            frames: None,
        }
    }

    fn numbers() -> Sound {
        Sound {
            format: AudioFormat {
                sample_rate: RATE,
                channels: 1,
            },
            config: sound().config,
            decoder: Box::new(Numbers(None)),
            converter: None,
        }
    }

    /// By a [`Late`] one, and how often it was told that nothing follows.
    fn late() -> (Sound, Arc<AtomicU32>) {
        let decoder = Late::default();
        let finished = Arc::clone(&decoder.finished);
        let decoder = Box::new(decoder);
        (
            Sound {
                decoder,
                ..numbers()
            },
            finished,
        )
    }

    fn reader_of(demuxer: impl Demuxer + 'static, sound: Option<Sound>) -> TrackReader {
        let open = Open::new(Box::new(demuxer), sound);
        TrackReader::Open(Box::new(open))
    }

    fn reader(buffers: Vec<(u64, usize)>) -> TrackReader {
        reader_of(Buffers(buffers.into_iter(), sound()), Some(numbers()))
    }

    /// What there is from `from` on, silence too.
    fn next(reader: &mut TrackReader, from: u64) -> Result<Vec<f32>, Option<u64>> {
        match reader.read(from, true).unwrap() {
            Read::Samples(samples) => Ok(samples),
            Read::Silence(frames) => Ok(vec![0.0; frames as usize]),
            Read::End(end) => Err(end),
            Read::Track(..)
            | Read::Sought(..)
            | Read::Picture(_)
            | Read::Pictures(_)
            | Read::NotYet => panic!("not read"),
        }
    }

    fn read(buffers: Vec<(u64, usize)>) -> Vec<Vec<f32>> {
        let mut reader = reader(buffers);
        let (mut from, mut all) = (0, Vec::new());
        while let Ok(samples) = next(&mut reader, from) {
            from += samples.len() as u64;
            all.push(samples);
        }
        all
    }

    /// A decoder starts anew where it is told that nothing follows, which is heard: so it
    /// isn't told so where it isn't known.
    #[test]
    fn sound_may_come_a_packet_late() {
        let (sound, finished) = late();
        let buffers = vec![(0, 4), (4, 3), (10_000, 2), (10_002, 2)];
        let demuxer = Buffers(buffers.into_iter(), self::sound());
        let mut reader = reader_of(demuxer, Some(sound));
        let (mut from, mut all) = (0, Vec::new());
        while let Ok(samples) = next(&mut reader, from) {
            from += samples.len() as u64;
            all.push(samples.len());
        }
        assert_eq!(all, [4, 3, 4_096, 4_096, 1_801, 2, 2]);
        assert_eq!(finished.load(Ordering::Relaxed), 1);
        assert_eq!(next(&mut reader, from), Err(Some(10_004)));

        // Nor is what it still had heard after it was sent elsewhere.
        let (sound, _) = late();
        let demuxer = Buffers(vec![(0, 4), (4, 4), (100, 2)].into_iter(), self::sound());
        let mut reader = reader_of(demuxer, Some(sound));
        assert_eq!(next(&mut reader, 0).map(|samples| samples.len()), Ok(4));
        reader.seek(100).unwrap();
        assert_eq!(next(&mut reader, 100), Ok(vec![100.0, 101.0]));
    }

    #[test]
    fn what_is_held_is_as_long_as_it_is_played() {
        let (mut sound, _) = late();
        sound.format.sample_rate = 6 * RATE;
        assert_eq!(sound.held(), 0);
        let packet = AudioPacket {
            data: vec![0; 10].into(),
            start: 0,
            skip_start: 0,
            skip_end: 0,
        };
        sound.decoder.send(&packet).unwrap();
        assert_eq!(sound.held(), 60);
    }

    #[test]
    fn what_is_missing_is_silence_so_much_at_a_time() {
        let all = read(vec![(0, 2), (10_002, 2)]);
        let silence = |frames| vec![0.0; frames];
        let expected = [
            vec![0.0, 1.0],
            silence(4_096),
            silence(4_096),
            silence(1_808),
            vec![10_002.0, 10_003.0],
        ];
        assert_eq!(all, expected);
    }

    #[test]
    fn what_is_there_twice_counts_once() {
        let all = read(vec![(0, 4), (2, 4), (3, 3), (1, 2), (5, 3)]);
        let expected = [vec![0.0, 1.0, 2.0, 3.0], vec![4.0, 5.0], vec![6.0, 7.0]];
        assert_eq!(all, expected);
    }

    #[test]
    fn sent_elsewhere_it_has_nothing_from_before() {
        let mut reader = reader(vec![(9_000, 2), (4, 2)]);
        // Its first sound comes after silence that isn't at its end yet.
        assert_eq!(next(&mut reader, 0), Ok(vec![0.0; 4_096]));
        assert!(matches!(
            reader.seek(4),
            Ok(Read::Sought(Sought::Exactly, _))
        ));
        assert_eq!(next(&mut reader, 4), Ok(vec![4.0, 5.0]));
        assert_eq!(next(&mut reader, 6), Err(Some(6)));
    }

    /// What a file says of its sound may be a bit too much.
    #[test]
    fn sound_ends_where_it_does_whatever_the_file_says() {
        let mut said = sound();
        said.frames = Some(14);
        let buffers = Buffers(vec![(0, 12)].into_iter(), said);
        let mut reader = reader_of(buffers, Some(numbers()));
        assert_eq!(next(&mut reader, 0).map(|samples| samples.len()), Ok(12));
        assert_eq!(next(&mut reader, 12), Err(Some(12)));
    }

    #[test]
    fn where_the_end_is_shows_only_if_it_is_known_where_it_is() {
        let end = |seeks: &[u64]| {
            let mut reader = reader(vec![(10, 2)]);
            for to in seeks {
                reader.seek(*to).unwrap();
            }
            let mut from = seeks.last().copied().unwrap_or(10);
            loop {
                match next(&mut reader, from) {
                    Ok(samples) => from += samples.len() as u64,
                    Err(end) => return end,
                }
            }
        };
        assert_eq!(end(&[]), Some(12));
        assert_eq!(end(&[8]), Some(12));
        assert_eq!(end(&[9]), None);
        assert_eq!(end(&[9, 8]), Some(12));
        // Though that is after it.
        assert_eq!(end(&[50]), Some(12));
    }

    /// Of a file that has pictures, as many frames as one of them is seen for.
    const SHOWN: u64 = 320;

    /// When picture `number` is seen.
    fn at(number: u64) -> Duration {
        Duration::from_millis(40) * number as u32
    }

    /// Packets as a file has them: the sound that is of a picture, and pictures.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Of {
        Sound(u64),
        Picture(u64),
    }
    use Of::{Picture, Sound as Heard};

    struct Both {
        packets: VecDeque<Of>,
        sound: Option<AudioTrack>,
        pictures: VideoConfig,
        /// How long each of them is seen.
        shown: Duration,
        len: Option<Duration>,
        played_at: Option<u32>,
    }

    impl Demuxer for Both {
        fn audio(&self) -> Option<&AudioTrack> {
            self.sound.as_ref()
        }

        fn video(&self) -> Option<&VideoConfig> {
            Some(&self.pictures)
        }

        fn video_len(&self) -> Option<Duration> {
            self.len
        }

        fn played_at(&self) -> Option<u32> {
            self.played_at
        }

        fn audio_to(&self) -> Option<u64> {
            let mut packets = self.packets.iter();
            packets.find_map(|one| match one {
                Heard(number) => Some(number * SHOWN),
                Picture(_) => None,
            })
        }

        fn video_to(&self) -> Option<Duration> {
            let packets = self.packets.iter().filter_map(|one| match one {
                Heard(_) => None,
                Picture(number) => Some(at(*number)),
            });
            packets.min()
        }

        fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
            Ok(self.packets.pop_front().map(|one| match one {
                Heard(number) => Packet::Audio(AudioPacket {
                    data: vec![0; SHOWN as usize].into(),
                    start: number * SHOWN,
                    skip_start: 0,
                    skip_end: 0,
                }),
                Picture(number) => Packet::Video(VideoPacket {
                    data: Box::default(),
                    time: Some(at(number)),
                    duration: self.shown,
                    is_key: true,
                }),
            }))
        }

        fn seek(&mut self, _: u64) -> Result<Sought, Error> {
            Ok(Sought::Exactly)
        }
    }

    fn both(packets: impl IntoIterator<Item = Of>) -> Both {
        Both {
            packets: packets.into_iter().collect(),
            sound: Some(sound()),
            pictures: VideoConfig {
                codec: VideoCodec::H264,
                size: Size::new(320, 240),
                pixel_aspect: None,
                rotation: VideoRotation::None,
                color_space: None,
                is_pushed: false,
                extra_data: Box::default(),
            },
            shown: at(1),
            len: None,
            played_at: None,
        }
    }

    /// What was read, and how much.
    #[derive(Debug, PartialEq)]
    enum Got {
        /// From which frame on, by their numbers.
        Samples(u64, u64),
        Silence(u64),
        Picture(u64),
        NotYet,
        End(Option<u64>),
    }

    fn got(reader: &mut TrackReader, from: u64, wants_sound: bool) -> Got {
        match reader.read(from, wants_sound).unwrap() {
            Read::Samples(samples) => {
                let numbers = (from..).map(|frame| frame as f32);
                assert!(samples.iter().copied().eq(numbers.take(samples.len())));
                Got::Samples(from, samples.len() as u64)
            }
            Read::Silence(frames) => Got::Silence(frames),
            Read::Picture(packet) => {
                let time = packet.time.unwrap();
                Got::Picture((time.as_millis() / 40) as u64)
            }
            Read::NotYet => Got::NotYet,
            Read::End(end) => Got::End(end),
            Read::Track(..) | Read::Sought(..) | Read::Pictures(_) => panic!("not read"),
        }
    }

    /// All there is from frame `from` on, up to the end, if all sound is wanted.
    fn all_from(reader: &mut TrackReader, mut from: u64) -> Vec<Got> {
        let mut all = Vec::new();
        loop {
            let one = got(reader, from, true);
            if let Got::Samples(_, frames) | Got::Silence(frames) = one {
                assert!(frames > 0);
                from += frames;
            }
            let is_end = matches!(one, Got::End(_));
            all.push(one);
            if is_end {
                return all;
            }
        }
    }

    fn all(demuxer: Both) -> Vec<Got> {
        let sound = demuxer.sound.is_some().then(numbers);
        all_from(&mut reader_of(demuxer, sound), 0)
    }

    #[test]
    fn pictures_come_between_the_sound_as_the_file_has_them() {
        let packets = [
            Heard(0),
            Picture(0),
            Picture(2),
            Heard(1),
            Picture(1),
            Heard(2),
        ];
        let expected = [
            Got::Samples(0, SHOWN),
            Got::Picture(0),
            Got::Picture(2),
            Got::Samples(SHOWN, SHOWN),
            Got::Picture(1),
            Got::Samples(2 * SHOWN, SHOWN),
            Got::End(Some(3 * SHOWN)),
        ];
        assert_eq!(all(both(packets)), expected);
    }

    /// Without it, the file is read on until the next packet of anything.
    #[test]
    fn sound_that_nobody_wants_is_kept() {
        let packets = [
            Heard(0),
            Heard(1),
            Picture(0),
            Heard(2),
            Picture(1),
            Heard(3),
        ];
        let mut reader = reader_of(both(packets), Some(numbers()));
        assert_eq!(got(&mut reader, 0, false), Got::Silence(0));
        assert_eq!(reader.video_to(), Some(at(0)));
        assert_eq!(got(&mut reader, 0, false), Got::Silence(0));
        assert_eq!(got(&mut reader, 0, false), Got::Picture(0));
        assert_eq!(reader.video_to(), Some(at(1)));
        // What is there doesn't take reading on.
        assert_eq!(got(&mut reader, 0, true), Got::Samples(0, SHOWN));
        assert_eq!(got(&mut reader, SHOWN, true), Got::Samples(SHOWN, SHOWN));
        assert_eq!(reader.video_to(), Some(at(1)));
        assert_eq!(got(&mut reader, 2 * SHOWN, false), Got::Silence(0));
        assert_eq!(got(&mut reader, 2 * SHOWN, false), Got::Picture(1));
        assert_eq!(reader.video_to(), None);
        for _ in 0..3 {
            // The end isn't told before all of it was wanted.
            assert_eq!(got(&mut reader, 2 * SHOWN, false), Got::Silence(0));
        }
        let rest = [
            Got::Samples(2 * SHOWN, SHOWN),
            Got::Samples(3 * SHOWN, SHOWN),
            Got::End(Some(4 * SHOWN)),
        ];
        assert_eq!(all_from(&mut reader, 2 * SHOWN), rest);
    }

    #[test]
    fn sent_elsewhere_the_sound_that_was_kept_is_not_heard() {
        let packets = [Heard(9), Picture(9), Heard(0), Picture(0)];
        let mut reader = reader_of(both(packets), Some(numbers()));
        assert_eq!(got(&mut reader, 0, false), Got::Silence(0));
        assert_eq!(got(&mut reader, 0, false), Got::Picture(9));
        reader.seek(0).unwrap();
        assert_eq!(got(&mut reader, 0, true), Got::Samples(0, SHOWN));
    }

    #[test]
    fn cut_short_it_ends_with_the_pictures_since_it_was_sent_there() {
        let packets = [Picture(9), Picture(0), Picture(1)];
        let mut reader = reader_of(both(packets), Some(numbers()));
        assert_eq!(got(&mut reader, 0, false), Got::Picture(9));
        reader.seek(0).unwrap();
        assert_eq!(got(&mut reader, 0, false), Got::Picture(0));
        reader.cut();
        let expected = [Got::Silence(SHOWN), Got::End(None)];
        assert_eq!(all_from(&mut reader, 0), expected);
    }

    /// Nobody waits for more of the file to know that there is no sound yet.
    #[test]
    fn it_is_silent_as_far_as_that_is_known() {
        // The sound starts a second after the pictures: up to a twentieth of one
        // before that, there may be some.
        let packets = (0..25).map(Picture).chain([Heard(25)]);
        let mut reader = reader_of(both(packets), Some(numbers()));
        assert_eq!(got(&mut reader, 0, true), Got::Silence(4_096));
        assert_eq!(got(&mut reader, 4_096, true), Got::Silence(3_904));
        assert_eq!(reader.video_to(), Some(at(0)));
        assert_eq!(got(&mut reader, 7_599, true), Got::Silence(401));
        let mut left = all_from(&mut reader, 7_600);
        assert_eq!(
            left.drain(..25).collect::<Vec<_>>(),
            (0..25).map(Got::Picture).collect::<Vec<_>>()
        );
        let expected = [
            Got::Silence(400),
            Got::Samples(8_000, SHOWN),
            Got::End(Some(8_000 + SHOWN)),
        ];
        assert_eq!(left, expected);
        // After the last of it, up to the pictures that are read.
        let packets = [
            Heard(0),
            Picture(0),
            Picture(1),
            Picture(4),
            Picture(3),
            Picture(5),
        ];
        let expected = [
            Got::Samples(0, SHOWN),
            Got::Picture(0),
            Got::Picture(1),
            Got::Silence(2 * SHOWN),
            Got::Picture(4),
            Got::Picture(3),
            Got::Silence(2 * SHOWN),
            Got::Picture(5),
            Got::Silence(SHOWN),
            Got::End(Some(6 * SHOWN)),
        ];
        assert_eq!(all(both(packets)), expected);
    }

    /// What the decoder still has is no silence. It is told to give that if it is known
    /// that nothing follows it, and not only thought so.
    #[test]
    fn late_sound_comes_before_the_silence_after_it() {
        let read = |packets: &[Of]| {
            let (sound, finished) = late();
            let mut reader = reader_of(both(packets.iter().copied()), Some(sound));
            let all = all_from(&mut reader, 0);
            (all, finished.load(Ordering::Relaxed))
        };
        // What is missing is less than a twentieth of a second.
        let packets = [Heard(0), Picture(0), Heard(2), Picture(1)];
        let expected = vec![
            Got::Picture(0),
            Got::Samples(0, SHOWN),
            Got::Silence(SHOWN),
            Got::Samples(2 * SHOWN, SHOWN),
            Got::Picture(1),
            Got::End(Some(3 * SHOWN)),
        ];
        assert_eq!(read(&packets), (expected, 1));
        // Here it is more, and nobody has to read on to know it.
        let packets = [Heard(0), Picture(0), Heard(3), Picture(1)];
        let expected = vec![
            Got::Samples(0, SHOWN),
            Got::Silence(2 * SHOWN),
            Got::Picture(0),
            Got::Samples(3 * SHOWN, SHOWN),
            Got::Picture(1),
            Got::End(Some(4 * SHOWN)),
        ];
        assert_eq!(read(&packets), (expected, 2));
    }

    /// Its time goes on all the same, in one piece: that takes no room.
    #[test]
    fn a_file_may_have_only_pictures() {
        let mut demuxer = both((0..3).map(|number| Picture(number * 100)));
        demuxer.sound = None;
        let long = |number| at(number).as_micros() as u64;
        let expected = [
            Got::Picture(0),
            Got::Silence(long(100)),
            Got::Picture(100),
            Got::Silence(long(100)),
            Got::Picture(200),
            Got::Silence(long(1)),
            Got::End(Some(long(201))),
        ];
        assert_eq!(all(demuxer), expected);

        // Of sound that isn't played nothing is kept.
        let mut reader = reader_of(both([Heard(0), Heard(1), Picture(0)]), None);
        assert_eq!(got(&mut reader, 0, true), Got::Picture(0));
        let TrackReader::Open(open) = &reader else {
            panic!("it is open");
        };
        assert!(open.packets.is_empty() && open.kept == 0);
    }

    /// What is known by the end is told only if the file didn't say as much.
    #[test]
    fn how_long_it_is_shows_with_the_longer_one() {
        let end = |packets: &[Of], len: Option<Duration>| {
            let mut demuxer = both(packets.iter().copied());
            demuxer.len = len;
            let end = all(demuxer).pop();
            let Some(Got::End(end)) = end else {
                panic!("{end:?}");
            };
            end
        };
        let sound_is_longer = [Heard(0), Picture(0), Heard(1)];
        let pictures_are = [Heard(0), Picture(0), Picture(1), Picture(2)];
        assert_eq!(end(&sound_is_longer, None), Some(2 * SHOWN));
        assert_eq!(end(&pictures_are, None), Some(3 * SHOWN));
        // A thousandth of a second is as good as nothing: 8 frames.
        for (off, expected) in [(0, None), (8, None), (9, Some(3 * SHOWN))] {
            for len in [3 * SHOWN + off, 3 * SHOWN - off] {
                let len = Duration::from_micros(len * 125);
                assert_eq!(end(&pictures_are, Some(len)), expected, "{off}");
            }
        }
        // What the sound says of itself is no guess.
        assert_eq!(end(&[Heard(0)], None), Some(SHOWN));
        // One of no length is seen, too.
        let mut demuxer = both([Heard(0), Picture(1)]);
        demuxer.shown = Duration::ZERO;
        let end = all(demuxer).pop();
        assert_eq!(end, Some(Got::End(Some(SHOWN + 1))));
    }

    /// What a page gives, one piece after the other: each is there once it was found
    /// that there was nothing left of the one before.
    struct Pieces {
        left: VecDeque<Both>,
        is_waiting: bool,
    }

    impl Demuxer for Pieces {
        fn audio(&self) -> Option<&AudioTrack> {
            self.left[0].audio()
        }

        fn video(&self) -> Option<&VideoConfig> {
            self.left[0].video()
        }

        /// What a page has yet to give goes on where the sound ends.
        fn audio_to(&self) -> Option<u64> {
            self.left.iter().find_map(Both::audio_to)
        }

        fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
            let packet = self.left[0].next_packet()?;
            self.is_waiting = packet.is_none() && self.left.len() > 1;
            if self.is_waiting {
                self.left.pop_front();
            }
            Ok(packet)
        }

        fn is_waiting(&self) -> bool {
            self.is_waiting
        }

        fn seek(&mut self, _: u64) -> Result<Sought, Error> {
            Ok(Sought::Exactly)
        }
    }

    fn pieces<const N: usize>(pieces: [&[Of]; N]) -> TrackReader {
        pieces_by(numbers(), pieces)
    }

    fn pieces_by<const N: usize>(sound: Sound, pieces: [&[Of]; N]) -> TrackReader {
        let pieces = Pieces {
            left: pieces.map(|piece| both(piece.iter().copied())).into(),
            is_waiting: false,
        };
        reader_of(pieces, Some(sound))
    }

    #[test]
    fn what_is_not_there_yet_is_not_the_end() {
        let mut reader = pieces([
            &[Heard(0), Picture(0)],
            &[],
            &[Picture(1), Heard(1)],
            &[Heard(2)],
        ]);
        let mut from = 0;
        let mut all = Vec::new();
        while !matches!(all.last(), Some(Got::End(_))) {
            let one = got(&mut reader, from, true);
            if let Got::Samples(_, frames) = one {
                from += frames;
            }
            all.push(one);
        }
        let expected = [
            Got::Samples(0, SHOWN),
            Got::Picture(0),
            Got::NotYet,
            Got::NotYet,
            Got::Picture(1),
            Got::Samples(SHOWN, SHOWN),
            Got::NotYet,
            Got::Samples(2 * SHOWN, SHOWN),
            Got::End(Some(3 * SHOWN)),
        ];
        assert_eq!(all, expected);
    }

    /// What follows is only not known yet: the decoder isn't told that nothing does.
    #[test]
    fn late_sound_waits_for_what_is_not_there_yet() {
        let (sound, finished) = late();
        let of: [&[Of]; 3] = [&[Heard(0), Heard(1), Picture(0)], &[], &[Heard(2)]];
        let mut reader = pieces_by(sound, of);
        assert_eq!(got(&mut reader, 0, true), Got::Samples(0, SHOWN));
        assert_eq!(got(&mut reader, SHOWN, true), Got::Picture(0));
        for _ in 0..2 {
            assert_eq!(got(&mut reader, SHOWN, true), Got::NotYet);
        }
        assert_eq!(finished.load(Ordering::Relaxed), 0);
        let expected = [
            Got::Samples(SHOWN, SHOWN),
            Got::Samples(2 * SHOWN, SHOWN),
            Got::End(Some(3 * SHOWN)),
        ];
        assert_eq!(all_from(&mut reader, SHOWN), expected);
        assert_eq!(finished.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn before_it_waits_all_the_sound_there_is_was_wanted() {
        let mut reader = pieces([&[Heard(0), Heard(1), Picture(0)], &[], &[], &[Heard(2)]]);
        assert_eq!(got(&mut reader, 0, false), Got::Silence(0));
        assert_eq!(got(&mut reader, 0, false), Got::Silence(0));
        assert_eq!(got(&mut reader, 0, false), Got::Picture(0));
        assert_eq!(got(&mut reader, 0, false), Got::Samples(0, SHOWN));
        assert_eq!(got(&mut reader, SHOWN, false), Got::Samples(SHOWN, SHOWN));
        assert_eq!(got(&mut reader, 2 * SHOWN, false), Got::NotYet);
        assert_eq!(got(&mut reader, 2 * SHOWN, false), Got::Silence(0));
        let samples = Got::Samples(2 * SHOWN, SHOWN);
        assert_eq!(got(&mut reader, 2 * SHOWN, true), samples);
    }

    #[test]
    fn what_it_is_may_not_be_known_yet() {
        let mut asked = 0;
        let mut reader = TrackReader::New(Box::new(move || {
            asked += 1;
            let mut pictures = both([Picture(0)]);
            pictures.sound = None;
            Ok((asked > 2).then(|| Box::new(pictures) as Box<dyn Demuxer>))
        }));
        assert_eq!(got(&mut reader, 0, true), Got::NotYet);
        assert_eq!(got(&mut reader, 0, true), Got::NotYet);
        assert!(matches!(reader.read(0, true), Ok(Read::Track(_, Some(_)))));
        assert_eq!(got(&mut reader, 0, true), Got::Picture(0));
    }

    #[test]
    fn a_file_may_be_taken_to_end_before_it_does() {
        let packets = (0..100).flat_map(|number| [Heard(number), Picture(number)]);
        let mut reader = reader_of(both(packets), Some(numbers()));
        for number in 0..5 {
            assert_eq!(got(&mut reader, 0, false), Got::Silence(0));
            assert_eq!(got(&mut reader, 0, false), Got::Picture(number));
        }
        assert!(reader.video_to().is_some());
        reader.cut();
        assert_eq!(reader.video_to(), None);
        let samples = |number| Got::Samples(number * SHOWN, SHOWN);
        let mut expected: Vec<_> = (0..5).map(samples).collect();
        // Nothing says that this is how long it is.
        expected.push(Got::End(None));
        assert_eq!(all_from(&mut reader, 0), expected);
        // Elsewhere it has more.
        reader.seek(5 * SHOWN).unwrap();
        assert_eq!(got(&mut reader, 5 * SHOWN, true), samples(5));
        assert_eq!(got(&mut reader, 6 * SHOWN, true), Got::Picture(5));
    }

    /// Of sound that is that far before the pictures in the file.
    #[test]
    fn so_much_sound_is_kept_at_most() {
        struct Large(Both);

        impl Demuxer for Large {
            fn audio(&self) -> Option<&AudioTrack> {
                self.0.audio()
            }

            fn video(&self) -> Option<&VideoConfig> {
                self.0.video()
            }

            fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
                let mut packet = self.0.next_packet()?;
                if let Some(Packet::Audio(packet)) = &mut packet {
                    packet.data = vec![0; MOST_KEPT / 4].into();
                }
                Ok(packet)
            }

            fn seek(&mut self, to: u64) -> Result<Sought, Error> {
                self.0.seek(to)
            }
        }

        let demuxer = Large(both((0..9).map(Heard).chain([Picture(0)])));
        let mut reader = reader_of(demuxer, Some(numbers()));
        for number in 0..9 {
            assert_eq!(got(&mut reader, 0, false), Got::Silence(0), "{number}");
        }
        let TrackReader::Open(open) = &reader else {
            panic!("it is open");
        };
        assert!(open.is_over);
        assert_eq!((open.packets.len(), open.kept), (5, MOST_KEPT / 4 * 5));
        // There is room again as it is played.
        let mut from = 0;
        for left in (0..5).rev() {
            let Read::Samples(samples) = reader.read(from, true).unwrap() else {
                panic!("no sound");
            };
            from += samples.len() as u64;
            let TrackReader::Open(open) = &reader else {
                panic!("it is open");
            };
            assert_eq!(
                (open.packets.len(), open.kept),
                (left, MOST_KEPT / 4 * left)
            );
        }
    }

    /// Sound whose samples are all as loud, of so many frames a second and channels, that
    /// starts at a tenth of a second: a packet of a tenth, and one of nothing after it.
    /// That of two channels is coded otherwise.
    fn loud(rate: u32, channels: u8, tenth: u64) -> [Packet; 3] {
        let (codec, sample) = match channels {
            2 => (AudioCodec::PcmS16, 0x4000_i16.to_le_bytes().to_vec()),
            _ => (AudioCodec::PcmF32, 0.5_f32.to_le_bytes().to_vec()),
        };
        let config = AudioConfig {
            codec,
            sample_rate: rate,
            channels,
            extra_data: Box::default(),
        };
        let tenths = |count: u64| count * u64::from(rate) / 10;
        let packet = |start, frames: u64| {
            let samples = frames as usize * usize::from(channels);
            Packet::Audio(AudioPacket {
                data: sample.repeat(samples).into(),
                start,
                skip_start: 0,
                skip_end: 0,
            })
        };
        [
            Packet::AudioConfig(config),
            packet(tenths(tenth), tenths(1)),
            packet(tenths(tenth + 1), 0),
        ]
    }

    /// What a page gives.
    struct Page {
        track: AudioTrack,
        played_at: Option<u32>,
        packets: VecDeque<Packet>,
        all: VecDeque<Packet>,
    }

    impl Page {
        fn of(packets: impl IntoIterator<Item = Packet>) -> Self {
            let packets: VecDeque<_> = packets.into_iter().collect();
            let Some(Packet::AudioConfig(config)) = packets.front() else {
                panic!("of what?")
            };
            let config = config.clone();
            let track = AudioTrack {
                config,
                frames: None,
            };
            let all = packets.clone();
            Self {
                track,
                played_at: Some(48_000),
                packets,
                all,
            }
        }
    }

    /// A page that has given those.
    fn page(of: impl IntoIterator<Item = [Packet; 3]>) -> Box<Open> {
        Box::new(Open::of(Box::new(Page::of(of.into_iter().flatten()))).unwrap())
    }

    impl Demuxer for Page {
        fn audio(&self) -> Option<&AudioTrack> {
            Some(&self.track)
        }

        fn played_at(&self) -> Option<u32> {
            self.played_at
        }

        fn next_packet(&mut self) -> Result<Option<Packet>, Error> {
            Ok(self.packets.pop_front())
        }

        fn seek(&mut self, to: u64) -> Result<Sought, Error> {
            // The next tenth.
            self.packets = self.all.clone();
            while let Some(packet) = self.packets.front() {
                if let Packet::AudioConfig(config) = packet
                    && let Some(Packet::Audio(next)) = self.packets.get(1)
                    && next.start * 48_000 >= to * u64::from(config.sample_rate)
                {
                    break;
                }
                self.packets.pop_front();
            }
            Ok(Sought::Exactly)
        }
    }

    /// What there is from the start to its end.
    fn all_sound(reader: &mut TrackReader) -> Vec<f32> {
        let mut all = Vec::new();
        loop {
            let from = all.len() as u64 / 2;
            match next(reader, from) {
                Ok(samples) => all.extend(samples),
                Err(end) => {
                    assert_eq!(end, Some(from));
                    return all;
                }
            }
        }
    }

    /// However it is coded, and whatever its decoder had still to give.
    #[test]
    fn sound_that_changes_goes_on_where_the_other_ended() {
        let of = [
            loud(44_100, 1, 0),
            loud(22_050, 6, 1),
            loud(48_000, 2, 2),
            loud(48_000, 1, 3),
            loud(44_100, 1, 4),
        ];
        let mut reader = TrackReader::Open(page(of.clone()));
        let TrackReader::Open(open) = &reader else {
            panic!("not open")
        };
        let format = open.track().format.unwrap();
        assert_eq!((format.sample_rate, format.channels), (48_000, 2));
        let all = all_sound(&mut reader);
        assert_eq!(all.len(), 9_600 * 5);
        // As six channels it is louder: each side has its own, the middle ones and one
        // from behind.
        let six = 0.5 * (1.0 + 3.0 * std::f32::consts::FRAC_1_SQRT_2);
        for (tenth, loud) in [0.5, six, 0.5, 0.5, 0.5].into_iter().enumerate() {
            let middle = &all[tenth * 9_600 + 400..][..8_800];
            assert!(middle.iter().all(|one| (one - loud).abs() < 0.001));
        }
        // What was as it is played is that to the last frame.
        assert!(all[9_600 * 2..9_600 * 4].iter().all(|one| *one == 0.5));

        // It is the same if all of it was read before anyone wanted it.
        let count = of.as_flattened().len();
        let mut reader = TrackReader::Open(page(of));
        for _ in 0..count {
            let read = reader.read(0, false).unwrap();
            assert!(matches!(read, Read::Silence(0)));
        }
        assert!(all_sound(&mut reader) == all);

        // Sent elsewhere, it has nothing of what it was at.
        let of = [loud(22_050, 1, 0), loud(44_100, 2, 1), loud(48_000, 1, 2)];
        let mut reader = TrackReader::Open(page(of));
        assert!(next(&mut reader, 0).unwrap().len() < 9_600);
        reader.seek(9_600).unwrap();
        assert_eq!(next(&mut reader, 9_600), Ok(vec![0.5; 9_600]));
        assert_eq!(next(&mut reader, 14_400), Err(Some(14_400)));
        reader.seek(0).unwrap();
        let first = next(&mut reader, 0).unwrap();
        reader.seek(0).unwrap();
        assert_eq!(next(&mut reader, 0), Ok(first));
    }

    /// A page may say again what it is, which changes nothing.
    #[test]
    fn late_sound_comes_before_what_it_changes_to() {
        let packet = |start, data: Vec<u8>| {
            Packet::Audio(AudioPacket {
                data: data.into(),
                start,
                skip_start: 0,
                skip_end: 0,
            })
        };
        let same = sound().config;
        let other = AudioConfig {
            codec: AudioCodec::PcmS16,
            ..same.clone()
        };
        let packets = [
            Packet::AudioConfig(same.clone()),
            packet(0, vec![0; 4]),
            Packet::AudioConfig(same),
            packet(4, vec![0; 3]),
            Packet::AudioConfig(other),
            packet(7, 0x4000_i16.to_le_bytes().repeat(2)),
        ];
        let (sound, finished) = late();
        let page = Page {
            played_at: None,
            ..Page::of(packets)
        };
        let mut reader = reader_of(page, Some(sound));
        assert_eq!(next(&mut reader, 0), Ok(vec![0.0, 1.0, 2.0, 3.0]));
        assert_eq!(next(&mut reader, 4), Ok(vec![4.0, 5.0, 6.0]));
        assert_eq!(finished.load(Ordering::Relaxed), 1);
        assert_eq!(next(&mut reader, 7), Ok(vec![0.5; 2]));
        assert_eq!(next(&mut reader, 9), Err(Some(9)));
    }

    /// Nothing of a config that no decoder takes is played, nor is it left out.
    #[test]
    fn sound_may_change_to_what_cannot_be_played() {
        let of = [loud(48_000, 1, 0), loud(48_000, 9, 1)];
        let mut reader = TrackReader::Open(page(of));
        assert_eq!(next(&mut reader, 0), Ok(vec![0.5; 9_600]));
        assert_eq!(reader.read(4_800, true).err(), Some(Error::NotSupported));
    }

    /// Of sound at another rate, a bit waits for what follows: nothing does, though there
    /// are pictures.
    #[test]
    fn the_last_of_the_sound_is_heard_before_the_silence() {
        let mut demuxer = both([Heard(0), Picture(0), Picture(1), Picture(2)]);
        demuxer.played_at = Some(48_000);
        let own = format_of(&sound().config).unwrap();
        let mut sound = numbers();
        sound.format = AudioFormat {
            sample_rate: 48_000,
            channels: 2,
        };
        sound.converter = Some(AudioConverter::new(own, 48_000));
        let mut reader = reader_of(demuxer, Some(sound));
        let (mut from, mut silence, mut pictures) = (0, 0, 0);
        loop {
            match reader.read(from, true).unwrap() {
                Read::Samples(samples) => {
                    assert_eq!(silence, 0);
                    from += samples.len() as u64 / 2;
                }
                Read::Silence(frames) => {
                    silence += frames;
                    from += frames;
                }
                Read::Picture(_) => pictures += 1,
                Read::End(end) => {
                    assert_eq!(end, Some(48 * 120));
                    break;
                }
                _ => panic!("not read"),
            }
        }
        assert_eq!((from, silence, pictures), (48 * 120, 48 * 80, 3));
    }
}
