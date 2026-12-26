//! What a WebM file says of its sound and its pictures (Chromium has FFmpeg's
//! `matroskadec.c`).

use base::numerics::clamp_round;
use gfx::{Size, VideoRotation};
use protocol::audio::MAX_CHANNELS;
use protocol::viz::is_video_size;

use crate::audio::{AudioCodec, AudioConfig};
use crate::ebml::{elements, find, float, unsigned};
use crate::packet_times::scale;
use crate::video::{VideoCodec, VideoConfig, color_space};
use crate::vorbis::Vorbis;

/// How many parts of a second its times are in.
pub(crate) const NANOSECONDS: u32 = 1_000_000_000;

const TIMESTAMP_SCALE: u32 = 0x2a_d7b1;
const DURATION: u32 = 0x4489;
const TRACK_ENTRY: u32 = 0xae;
const TRACK_NUMBER: u32 = 0xd7;
const TRACK_TYPE: u32 = 0x83;
const CODEC_ID: u32 = 0x86;
const CODEC_PRIVATE: u32 = 0x63a2;
const CODEC_DELAY: u32 = 0x56aa;
const CONTENT_ENCODINGS: u32 = 0x6d80;
const DEFAULT_DURATION: u32 = 0x23_e383;
const VIDEO_SETTINGS: u32 = 0xe0;
const PIXEL_WIDTH: u32 = 0xb0;
const PIXEL_HEIGHT: u32 = 0xba;
const DISPLAY_WIDTH: u32 = 0x54b0;
const DISPLAY_HEIGHT: u32 = 0x54ba;
const DISPLAY_UNIT: u32 = 0x54b2;
const COLOUR: u32 = 0x55b0;
const MATRIX_COEFFICIENTS: u32 = 0x55b1;
const RANGE: u32 = 0x55b9;

/// The types of those that are pictures, and sound.
const VIDEO: u64 = 1;
const AUDIO: u64 = 2;

/// What a file says of all its tracks.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SegmentInfo {
    /// How many nanoseconds a tick of its clock is: not 0.
    pub(crate) tick: u64,
    /// When it ends, in nanoseconds, if that is said.
    pub(crate) duration: Option<u64>,
}

impl SegmentInfo {
    /// Of `info`, which is all of its `Info`.
    pub(crate) fn read(info: &[u8]) -> Self {
        let tick = find(info, TIMESTAMP_SCALE).and_then(unsigned);
        let tick = tick.filter(|tick| *tick > 0).unwrap_or(1_000_000);
        let duration = find(info, DURATION).and_then(float);
        let duration = duration.map(|duration| duration * tick as f64);
        Self {
            tick,
            duration: duration.filter(|duration| *duration > 0.0).map(clamp_round),
        }
    }
}

/// A file's sound, as its `Tracks` has it.
#[derive(Debug)]
pub(crate) struct SoundTrack {
    /// Its blocks have it.
    pub(crate) number: u64,
    pub(crate) config: AudioConfig,
    /// How many frames at the start are only what the encoder needed, if that is
    /// said.
    pub(crate) delay: Option<u64>,
    /// None if it is Opus.
    pub(crate) vorbis: Option<Vorbis>,
}

/// A file's pictures, as its `Tracks` has them.
#[derive(Debug)]
pub(crate) struct PictureTrack {
    pub(crate) number: u64,
    pub(crate) config: VideoConfig,
    /// How many nanoseconds each is shown for, if that is said.
    pub(crate) duration: Option<u64>,
}

/// What `tracks` says of each track that is of `kind`.
fn entries(tracks: &[u8], kind: u64) -> impl Iterator<Item = &[u8]> {
    elements(tracks)
        .filter(|(id, _)| *id == TRACK_ENTRY)
        .map(|(_, entry)| entry)
        .filter(move |entry| find(entry, TRACK_TYPE).and_then(unsigned) == Some(kind))
}

/// The number of the track that `entry` is of; none if that can't be read, as it is
/// encrypted, or packed.
fn number_of(entry: &[u8]) -> Option<u64> {
    if find(entry, CONTENT_ENCODINGS).is_some() {
        return None;
    }
    unsigned(find(entry, TRACK_NUMBER)?)
}

/// The numbers of all the tracks there are, whatever they are.
pub(crate) fn numbers(tracks: &[u8]) -> impl Iterator<Item = u64> {
    elements(tracks)
        .filter(|(id, _)| *id == TRACK_ENTRY)
        .filter_map(|(_, entry)| find(entry, TRACK_NUMBER).and_then(unsigned))
}

/// Whether there is something to be heard.
pub(crate) fn has_sound(tracks: &[u8]) -> bool {
    entries(tracks, AUDIO).next().is_some()
}

/// Whether there is something to be seen.
pub(crate) fn has_pictures(tracks: &[u8]) -> bool {
    entries(tracks, VIDEO).next().is_some()
}

impl PictureTrack {
    /// The first pictures that can be played, as far as the file says; none if there
    /// are none.
    pub(crate) fn read(tracks: &[u8]) -> Option<Self> {
        entries(tracks, VIDEO).find_map(Self::of)
    }

    fn of(entry: &[u8]) -> Option<Self> {
        let number = number_of(entry)?;
        if find(entry, CODEC_ID)? != b"V_VP9" {
            return None;
        }
        let video = find(entry, VIDEO_SETTINGS)?;
        let said = |id| find(video, id).and_then(unsigned)?.try_into().ok();
        let size = Size::new(said(PIXEL_WIDTH)?, said(PIXEL_HEIGHT)?);
        if !is_video_size(size) {
            return None;
        }
        // Whether those are pixels or centimeters, they are as wide as they are high.
        // From 4 on nobody knows what they are.
        let is_known = said(DISPLAY_UNIT).unwrap_or(0) < 4;
        let shown = Size::new(
            said(DISPLAY_WIDTH).unwrap_or(size.width),
            said(DISPLAY_HEIGHT).unwrap_or(size.height),
        );
        let aspect = || {
            let width = size.height.checked_mul(shown.width)?;
            let height = size.width.checked_mul(shown.height)?;
            (width != 0 && height != 0).then_some((width, height))
        };
        let colors = find(video, COLOUR).and_then(|colour| {
            let said = |id| find(colour, id).and_then(unsigned);
            let matrix = u16::try_from(said(MATRIX_COEFFICIENTS)?).ok()?;
            color_space(matrix, said(RANGE) == Some(2))
        });
        Some(Self {
            number,
            config: VideoConfig {
                codec: VideoCodec::Vp9,
                size,
                pixel_aspect: aspect().filter(|_| is_known && shown != size),
                rotation: VideoRotation::None,
                color_space: colors,
                is_pushed: false,
                // Its pictures say all that is needed.
                extra_data: Box::default(),
            },
            duration: find(entry, DEFAULT_DURATION)
                .and_then(unsigned)
                .filter(|duration| *duration > 0),
        })
    }
}

impl SoundTrack {
    /// The first sound that can be played; none if there is none.
    pub(crate) fn read(tracks: &[u8]) -> Option<Self> {
        entries(tracks, AUDIO).find_map(Self::of)
    }

    fn of(entry: &[u8]) -> Option<Self> {
        let number = number_of(entry)?;
        let private = find(entry, CODEC_PRIVATE)?;
        let config = |codec, sample_rate, channels| AudioConfig {
            codec,
            sample_rate,
            channels,
            extra_data: private.into(),
        };
        let mut track = match find(entry, CODEC_ID)? {
            b"A_OPUS" => {
                let head = private.strip_prefix(b"OpusHead")?;
                let [_, channels, low, high, ..] = *head else {
                    return None;
                };
                Self {
                    number,
                    config: config(AudioCodec::Opus, 48_000, channels),
                    delay: Some(u64::from(u16::from_le_bytes([low, high]))),
                    vorbis: None,
                }
            }
            b"A_VORBIS" => {
                let vorbis = Vorbis::read(private)?;
                Self {
                    number,
                    config: config(AudioCodec::Vorbis, vorbis.sample_rate, vorbis.channels),
                    delay: None,
                    vorbis: Some(vorbis),
                }
            }
            _ => return None,
        };
        if let Some(delay) = find(entry, CODEC_DELAY).and_then(unsigned) {
            track.delay = Some(scale(delay, track.config.sample_rate, NANOSECONDS));
        }
        let AudioConfig {
            sample_rate,
            channels,
            ..
        } = track.config;
        (sample_rate != 0 && (1..=MAX_CHANNELS).contains(&channels)).then_some(track)
    }
}
