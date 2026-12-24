//! What a WebM file says of its sound (Chromium has FFmpeg's `matroskadec.c`).

use crate::audio::{AudioCodec, AudioConfig};
use crate::ebml::{elements, find, unsigned};
use crate::packet_times::scale;
use crate::vorbis::Vorbis;

/// How many parts of a second its times are in.
pub(crate) const NANOSECONDS: u32 = 1_000_000_000;

const TRACK_ENTRY: u32 = 0xae;
const TRACK_NUMBER: u32 = 0xd7;
const TRACK_TYPE: u32 = 0x83;
const CODEC_ID: u32 = 0x86;
const CODEC_PRIVATE: u32 = 0x63a2;
const CODEC_DELAY: u32 = 0x56aa;
const CONTENT_ENCODINGS: u32 = 0x6d80;

/// The types of those that are pictures, and sound.
const VIDEO: u64 = 1;
const AUDIO: u64 = 2;

/// A file's sound, as its `Tracks` has it.
#[derive(Debug)]
pub(crate) struct Track {
    /// Its blocks have it.
    pub(crate) number: u64,
    pub(crate) config: AudioConfig,
    /// How many frames at the start are only what the encoder needed, if that is
    /// said.
    pub(crate) delay: Option<u64>,
    /// None if it is Opus.
    pub(crate) vorbis: Option<Vorbis>,
}

/// Whether there is something to be seen.
pub(crate) fn has_pictures(tracks: &[u8]) -> bool {
    elements(tracks)
        .filter(|(id, _)| *id == TRACK_ENTRY)
        .filter_map(|(_, entry)| unsigned(find(entry, TRACK_TYPE)?))
        .any(|kind| kind == VIDEO)
}

impl Track {
    /// The first sound that can be played; none if there is none.
    pub(crate) fn read(tracks: &[u8]) -> Option<Self> {
        elements(tracks)
            .filter(|(id, _)| *id == TRACK_ENTRY)
            .find_map(|(_, entry)| Self::of(entry))
    }

    fn of(entry: &[u8]) -> Option<Self> {
        let is_sound = unsigned(find(entry, TRACK_TYPE)?) == Some(AUDIO);
        // Encrypted, or packed.
        if !is_sound || find(entry, CONTENT_ENCODINGS).is_some() {
            return None;
        }
        let number = unsigned(find(entry, TRACK_NUMBER)?)?;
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
        Some(track)
    }
}
