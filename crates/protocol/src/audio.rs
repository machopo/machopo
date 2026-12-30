//! Sound a renderer has the browser play (Chromium's
//! `media/mojo/mojom/audio_output_stream.mojom`, with the shared memory and
//! the sync socket its samples go by), over a channel of its own, which it
//! asks for as it first plays any
//! ([`RequestAudioChannel`](crate::renderer::RendererHostMsg::RequestAudioChannel)):
//! on the one everything else goes by, it would wait behind that.
//!
//! The browser asks for sound as it is about to need it, a piece at a time
//! ([`AudioClientEvent::Ask`]), so what hasn't been played stays in the
//! renderer: a seek or another speed is what the next answer has, and the
//! speaker says when that is. The two ends name a moment of a stream by its
//! frame, counted from its last flush (or its opening), and by how many
//! flushes there have been: what the browser says of the sound from before a
//! flush may still be on its way when the renderer sends it.

use std::time::Duration;

use ipc::TimeTicks;
use ipc::core::channel::{MAX_QUEUED_BYTES, waiting_len};
use ipc::endpoint::Config;
use serde::{Deserialize, Serialize};

use crate::{BoundedBigBuffer, MaxWireLen};

/// The one destination at the browser's end: [`AudioHostRequest`].
pub const TO_BROWSER: u32 = 0;

/// The one destination at the renderer's end: [`AudioClientEvent`].
pub const TO_RENDERER: u32 = 0;

/// How much sound the browser asks for at once.
pub const PIECE: Duration = Duration::from_millis(40);

/// The sample rates a stream may have. The lowest is Chromium's; the
/// highest bounds how long a piece is.
pub const MIN_SAMPLE_RATE: u32 = 3_000;
pub const MAX_SAMPLE_RATE: u32 = 192_000;

/// The most channels a stream may have.
pub const MAX_CHANNELS: u8 = 8;

/// How many streams a renderer may have open, playing or not: the browser
/// keeps up to two pieces of each. A renderer that wants another closes one
/// it paused first, and opens it again, from where it was, if it is to go
/// on.
pub const MAX_OPEN_STREAMS: usize = 128;

/// The most of the browser's events that wait for a renderer to read them:
/// past it, the renderer isn't reading, and is ended. The browser asks for no
/// more than two pieces of a stream that aren't answered, and tells of it only
/// what comes of an answer or a request; so a renderer that is stopped for a
/// while has a few for each stream waiting, far from this many.
const MAX_WAITING_FOR_RENDERER: usize = 128 * MAX_OPEN_STREAMS;

/// What so many count for, were each as long as any.
const TO_RENDERER_QUEUE_LIMIT: usize =
    MAX_WAITING_FOR_RENDERER * waiting_len(AudioClientEvent::MAX_WIRE_LEN);

/// How the browser's end of the channel is made (`browser`), and the
/// renderer's. Samples go in the message: a piece is shorter than the smallest
/// region there is, but for a few formats, whose pieces come seldom enough to
/// be copied. So neither makes any; the browser, which is the end that may, is
/// asked for one with each of those longer pieces, and gives none.
pub const fn config(browser: bool) -> Config {
    Config {
        destinations: 1,
        may_attach: browser,
        peer_may_attach: !browser,
        child_attaches_platform_handles: false,
        peer_may_open_pipes: false,
        region_limit: 0,
        ring_limit: 0,
        ring_spare: 0,
        pulled_ring_limit: 0,
        pulled_ring_spare: 0,
        peer_region_limit: 0,
        large_regions: None,
        queue_limit: if browser {
            TO_RENDERER_QUEUE_LIMIT
        } else {
            MAX_QUEUED_BYTES
        },
    }
}

/// How long a sample is in a message: an `f32`, little-endian.
pub const SAMPLE_BYTES: usize = size_of::<f32>();

/// The longest piece: at the highest rate, of the most channels. (Worked
/// out as it is compiled, where one that overflows is an error.)
pub const MAX_PIECE_BYTES: usize = MAX_SAMPLE_RATE as usize * PIECE.as_millis() as usize / 1_000
    * MAX_CHANNELS as usize
    * SAMPLE_BYTES;

/// One of a renderer's streams: the renderer's number for it, which none
/// of its open streams has.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, MaxWireLen,
)]
pub struct AudioStreamId(pub u32);

/// What a stream's samples are. The channels are in the order WAVE and
/// FLAC have them: left, right, center, low frequencies, back left, back
/// right, side left, side right, as far as there are that many, but
///
/// - 1: center;
/// - 4: left, right, back left, back right;
/// - 5: left, right, center, back left, back right;
/// - 7: left, right, center, low frequencies, back center, side left, side
///   right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct AudioFormat {
    pub sample_rate: u32,
    pub channels: u8,
}

impl AudioFormat {
    /// Whether a stream may have it.
    pub fn check(self) -> bool {
        (MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&self.sample_rate)
            && (1..=MAX_CHANNELS).contains(&self.channels)
    }

    /// How many frames a piece of it has: [`PIECE`], less the part of a
    /// frame there may be over.
    pub fn piece_frames(self) -> u32 {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a piece is shorter than a second, so its frames are fewer than the rate"
        )]
        let frames =
            (u128::from(self.sample_rate).saturating_mul(PIECE.as_millis()) / 1_000) as u32;
        frames
    }
}

/// Renderer -> browser: what a renderer has its streams do. Of a stream
/// that isn't open, each but `Open` is a bad message: the renderer's own
/// messages come in order, so it knows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum AudioHostRequest {
    /// A new stream, paused, at full volume.
    /// @boundary size=fixed; reply=none; retain=audio-stream; auth=none
    Open {
        stream: AudioStreamId,
        format: AudioFormat,
    },
    /// Has it play what the browser has of it, asking for more. The browser
    /// may have no room for it ([`AudioClientEvent::NoRoom`]).
    Play { stream: AudioStreamId },
    /// Has it play no more for now; the browser keeps what it has of it.
    /// If its sound was coming out, it stops ([`StopReason::Paused`]).
    Pause { stream: AudioStreamId },
    /// Has the browser drop what it has of it that hasn't been played: what
    /// the renderer sends after this is from elsewhere (a seek), and fades
    /// in. What it was asked for it still is. No event says that the sound
    /// from before stops.
    Flush { stream: AudioStreamId },
    /// Between 0 and 1.
    /// @boundary size=fixed; reply=none; retain=none; auth=none
    SetVolume { stream: AudioStreamId, volume: f32 },
    /// The answer to the oldest [`AudioClientEvent::Ask`] of the stream not
    /// yet answered: exactly as many frames, unless `last`.
    /// @boundary size=bounded(240KiB); reply=none; retain=audio-stream; auth=asked
    Data {
        stream: AudioStreamId,
        /// The `Ask`'s.
        piece: u32,
        /// The channels' samples frame by frame, [`SAMPLE_BYTES`] each.
        samples: BoundedBigBuffer<MAX_PIECE_BYTES>,
        /// Nothing comes after it, but after a `Flush`: it may be short, or
        /// empty.
        last: bool,
    },
    /// The stream is gone, and its number free.
    Close { stream: AudioStreamId },
}

impl AudioHostRequest {
    /// The stream it is about.
    pub fn stream(&self) -> AudioStreamId {
        match *self {
            Self::Open { stream, .. }
            | Self::Play { stream }
            | Self::Pause { stream }
            | Self::Flush { stream }
            | Self::SetVolume { stream, .. }
            | Self::Data { stream, .. }
            | Self::Close { stream } => stream,
        }
    }

    /// What it says of itself makes sense. The browser takes one that
    /// doesn't as a bad message; whoever sends one sees to it.
    pub fn check(&self) -> bool {
        match self {
            Self::Open { format, .. } => format.check(),
            // Not a number is in no range.
            Self::SetVolume { volume, .. } => (0.0..=1.0).contains(volume),
            Self::Play { .. }
            | Self::Pause { .. }
            | Self::Flush { .. }
            | Self::Data { .. }
            | Self::Close { .. } => true,
        }
    }
}

/// Browser -> renderer: what becomes of its streams. One that names a
/// stream the renderer closed was on its way, and is nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum AudioClientEvent {
    /// Asks for the next `frames` frames, which have [`PIECE`] to come
    /// before the sound breaks. Pieces are numbered from 0, and answered in
    /// order; one the renderer has no sound for yet it answers when it has.
    /// @boundary size=fixed; reply=AudioHostRequest::Data; retain=none; auth=browser->renderer
    Ask {
        stream: AudioStreamId,
        piece: u32,
        frames: u32,
    },
    /// The stream's sound comes out, `frame` at `at` and the others after
    /// it at its rate, until `Stopped`: when it starts, and again whenever
    /// that has turned out to be another time.
    /// @boundary size=fixed; reply=none; retain=none; auth=browser->renderer
    Playing {
        stream: AudioStreamId,
        /// How many times the renderer had flushed it, when the browser said
        /// so (it wraps around); if there have been more by now, this is of
        /// the sound from before.
        flushes: u32,
        /// Counted from the last of those flushes.
        frame: u64,
        at: TimeTicks,
    },
    /// Its sound stops coming out: the frames before `frame` are the last,
    /// and `at` is when `frame` would have come (it may be some way off).
    /// @boundary size=fixed; reply=none; retain=none; auth=browser->renderer
    Stopped {
        stream: AudioStreamId,
        /// As in `Playing`.
        flushes: u32,
        frame: u64,
        at: TimeTicks,
        reason: StopReason,
    },
    /// Too many streams play for this one to: the browser asks for none of
    /// it, and time goes on for it by the renderer's own clock, until `Room`
    /// or a `Pause`.
    NoRoom { stream: AudioStreamId },
    /// There is room for it now. The browser plays what it has of it, so the
    /// renderer flushes it first, to go on from where it has got to.
    Room { stream: AudioStreamId },
}

/// Why a stream's sound stops coming out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum StopReason {
    /// The renderer had it.
    Paused,
    /// What was asked for didn't come in time; the sound goes on once it
    /// does.
    Starved,
    /// All of it has been played. It plays on after a flush.
    Ended,
}

#[cfg(test)]
mod tests {
    use super::*;

    const STREAM: AudioStreamId = AudioStreamId(1);

    #[test]
    fn a_format_and_a_volume_are_within_their_limits() {
        let open = |sample_rate, channels| {
            AudioHostRequest::Open {
                stream: STREAM,
                format: AudioFormat {
                    sample_rate,
                    channels,
                },
            }
            .check()
        };
        assert!(open(44_100, 2));
        assert!(open(MIN_SAMPLE_RATE, 1) && open(MAX_SAMPLE_RATE, MAX_CHANNELS));
        assert!(!open(MIN_SAMPLE_RATE - 1, 2) && !open(MAX_SAMPLE_RATE + 1, 2));
        assert!(!open(0, 2) && !open(u32::MAX, 2));
        assert!(!open(48_000, 0) && !open(48_000, MAX_CHANNELS + 1));

        let volume = |volume| {
            AudioHostRequest::SetVolume {
                stream: STREAM,
                volume,
            }
            .check()
        };
        assert!(volume(0.0) && volume(0.5) && volume(1.0));
        assert!(!volume(-0.1) && !volume(1.1));
        assert!(!volume(f32::NAN) && !volume(f32::INFINITY));
    }

    #[test]
    fn a_piece_is_whole_frames() {
        let frames = |sample_rate| {
            AudioFormat {
                sample_rate,
                channels: 2,
            }
            .piece_frames()
        };
        assert_eq!([frames(48_000), frames(44_100)], [1_920, 1_764]);
        // 120.04 of them.
        assert_eq!([frames(3_001), frames(MAX_SAMPLE_RATE)], [120, 7_680]);
    }

    #[test]
    fn the_longest_piece_fits_its_message() {
        // 192 kHz, 40 ms, 8 channels.
        assert_eq!(MAX_PIECE_BYTES, 7_680 * 8 * 4);
        let longest = AudioHostRequest::Data {
            stream: AudioStreamId(u32::MAX),
            piece: u32::MAX,
            samples: BoundedBigBuffer::try_new(vec![0u8; MAX_PIECE_BYTES]).unwrap(),
            last: true,
        };
        let mut bytes = Vec::new();
        ipc::codec::encode(&longest, &mut ipc::codec::NoRegions, &mut bytes).unwrap();
        assert!(bytes.len() <= AudioHostRequest::MAX_WIRE_LEN);
        assert!(
            BoundedBigBuffer::<MAX_PIECE_BYTES>::try_new(vec![0u8; MAX_PIECE_BYTES + 1]).is_err()
        );
    }
}
