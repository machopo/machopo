//! One stream of a renderer's: what the browser has of it, and where it is
//! (Chromium's `audio::OutputStream`, with its `SyncReader`).

use std::sync::Arc;
use std::time::Duration;

use base::budget::{Budget, Charge};
use ipc::TimeTicks;
use media_base::{Resampler, SincKernel, to_stereo};
use protocol::audio::{AudioClientEvent, AudioFormat, AudioStreamId, SAMPLE_BYTES, StopReason};

use crate::StereoFrame;
use crate::mixer::BadAudioRequest;

/// How long sound that breaks off, or begins in the middle of something,
/// takes to go or to come: a jump would be heard as a click.
pub(crate) const FADE: Duration = Duration::from_millis(5);

/// How many pieces the browser may have of a stream, with those it asked
/// for: one that plays, and the next.
const PIECES: u32 = 2;

/// How far off the time a frame comes out may be from what the renderer was
/// told, before it is told again.
const DRIFT: Duration = Duration::from_millis(5);

/// The loudest a sample may be, 1 being full volume. A decoder goes a little
/// past 1, which a volume below full brings back; what is far past it is no
/// sound, and would take the sums it is in to infinity.
const LOUDEST: f32 = 16.0;

/// A sample as it came: a number, and no louder than any sound is, so that
/// whatever is made of it is a number too.
fn sample(bytes: [u8; SAMPLE_BYTES]) -> f32 {
    let sample = f32::from_le_bytes(bytes);
    if sample.is_finite() {
        sample.clamp(-LOUDEST, LOUDEST)
    } else {
        0.0
    }
}

/// How long `frames` take at `rate`.
pub(crate) fn duration_of(frames: u64, rate: u32) -> Duration {
    let nanos = u128::from(frames)
        .saturating_mul(1_000_000_000)
        .checked_div(u128::from(rate))
        .unwrap_or(0);
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

/// How many frames there are in `duration` at `rate`.
pub(crate) fn frames_in(duration: Duration, rate: u32) -> usize {
    let frames = duration.as_nanos().saturating_mul(u128::from(rate)) / 1_000_000_000;
    usize::try_from(frames).unwrap_or(usize::MAX)
}

/// `duration` after `at`; no clock gets to where that is too far.
pub(crate) fn after(at: TimeTicks, duration: Duration) -> TimeTicks {
    at.checked_add(duration).unwrap_or(at)
}

/// A volume that takes [`FADE`] from silent to full.
#[derive(Debug)]
pub(crate) struct Ramp {
    pub(crate) volume: f32,
    step: f32,
}

impl Ramp {
    /// At full volume, for sound at `rate`.
    pub(crate) fn new(rate: u32) -> Self {
        #[expect(
            clippy::cast_precision_loss,
            reason = "few enough for an `f32` to count"
        )]
        let step = 1.0 / frames_in(FADE, rate).max(1) as f32;
        Self { volume: 1.0, step }
    }

    pub(crate) fn toward(&mut self, target: f32) -> f32 {
        self.volume += (target - self.volume).clamp(-self.step, self.step);
        self.volume
    }
}

/// Whether a stream is among those that play.
#[derive(Debug)]
pub(crate) enum Place {
    /// It has nothing to play: it is paused, or over.
    None,
    /// It is to play, and those before it by `turn` go first.
    Waiting {
        turn: u64,
        /// The renderer knows.
        told: bool,
    },
    /// Of all there are, and of its renderer's: free again with this.
    Taken { _charges: [Charge; 2] },
}

impl Place {
    pub(crate) fn is_taken(&self) -> bool {
        matches!(self, Self::Taken { .. })
    }
}

#[derive(Debug)]
pub(crate) struct OutputStream {
    id: AudioStreamId,
    format: AudioFormat,
    output_rate: u32,
    resampler: Resampler,
    /// The pieces asked for that haven't come, and the number of the next to
    /// ask for.
    asked: u32,
    next_piece: u32,
    /// Since the last flush: how many frames came, and whether that is all.
    came: u64,
    last: bool,
    flushes: u32,
    /// The renderer has it play.
    playing: bool,
    pub(crate) place: Place,
    /// How many of its renderer's streams play.
    playing_of_client: Arc<Budget>,
    /// All of it was played, and the renderer knows.
    over: bool,
    /// The volume the renderer set, and the way there.
    level: f32,
    volume: Ramp,
    /// Full while it plays; it gets to silent as the sound it has runs out.
    /// A new stream begins as it is, with no fade: a short sound may have
    /// all it has in its first milliseconds.
    fade: Ramp,
    /// While its sound comes out: a frame of it, and when it comes out, as
    /// the renderer was told.
    told: Option<(u64, TimeTicks)>,
    /// It was paused since the last mix: the frame its sound stops before,
    /// and how many frames of output that is into the next one.
    stops: Option<(u64, u64)>,
}

impl OutputStream {
    pub(crate) fn new(
        id: AudioStreamId,
        format: AudioFormat,
        output_rate: u32,
        kernel: Option<Arc<SincKernel>>,
        playing_of_client: Arc<Budget>,
    ) -> Self {
        Self {
            id,
            format,
            output_rate,
            resampler: Resampler::new(format.sample_rate, output_rate, kernel),
            asked: 0,
            next_piece: 0,
            came: 0,
            last: false,
            flushes: 0,
            playing: false,
            place: Place::None,
            playing_of_client,
            over: false,
            level: 1.0,
            volume: Ramp::new(output_rate),
            fade: Ramp::new(output_rate),
            told: None,
            stops: None,
        }
    }

    pub(crate) fn sample_rate(&self) -> u32 {
        self.format.sample_rate
    }

    pub(crate) fn kernel(&self) -> Option<&Arc<SincKernel>> {
        self.resampler.kernel()
    }

    /// Its sound goes on on another device; `kernel` is the one for its rate
    /// and the device's.
    pub(crate) fn set_output(&mut self, output_rate: u32, kernel: Option<Arc<SincKernel>>) {
        self.output_rate = output_rate;
        self.resampler.set_output(output_rate, kernel);
        if self.last {
            self.resampler.finish();
        }
        self.volume = Ramp::new(output_rate);
        self.volume.volume = self.level;
        let fade = if self.told.is_some() {
            // It broke off with the device before.
            0.0
        } else {
            self.fade.volume
        };
        self.fade = Ramp::new(output_rate);
        self.fade.volume = fade;
    }

    pub(crate) fn play(&mut self, turn: u64) {
        self.playing = true;
        self.want_place(turn);
    }

    fn want_place(&mut self, turn: u64) {
        if self.playing && !self.over && matches!(self.place, Place::None) {
            self.place = Place::Waiting { turn, told: false };
        }
    }

    /// Takes one of the places there are for `playing` streams, if there is
    /// one, and one for its renderer's.
    pub(crate) fn take_place(&mut self, playing: &Arc<Budget>) -> bool {
        let of_all = playing.try_charge(1);
        let Some(charges) = of_all
            .and_then(|of_all| Ok([of_all, self.playing_of_client.try_charge(1)?]))
            .ok()
        else {
            return false;
        };
        self.place = Place::Taken { _charges: charges };
        true
    }

    /// What of its sound goes on, fading, is added to `tail`.
    pub(crate) fn pause(&mut self, tail: &mut Tail) {
        self.playing = false;
        self.place = Place::None;
        if let Some(frames) = self.break_off(tail) {
            self.stops = Some((self.frame(), frames));
        }
    }

    pub(crate) fn flush(&mut self, turn: u64, tail: &mut Tail) {
        self.break_off(tail);
        self.resampler.clear();
        // What comes next may be the middle of something.
        self.fade.volume = 0.0;
        self.stops = None;
        self.came = 0;
        self.last = false;
        self.over = false;
        self.flushes = self.flushes.wrapping_add(1);
        self.want_place(turn);
    }

    pub(crate) fn set_volume(&mut self, level: f32) {
        self.level = level;
        if self.told.is_none() {
            self.volume.volume = level;
        }
    }

    pub(crate) fn data(
        &mut self,
        piece: u32,
        samples: &[u8],
        last: bool,
    ) -> Result<(), BadAudioRequest> {
        let left = self
            .asked
            .checked_sub(1)
            .ok_or(BadAudioRequest::DataNotAskedFor)?;
        if self.last || piece != self.next_piece.wrapping_sub(self.asked) {
            return Err(BadAudioRequest::DataNotAskedFor);
        }
        let frame_bytes = usize::from(self.format.channels).saturating_mul(SAMPLE_BYTES);
        let whole = samples.len().is_multiple_of(frame_bytes);
        let frames = samples.len().checked_div(frame_bytes).unwrap_or(0);
        let asked = self.format.piece_frames() as usize;
        if !whole || frames > asked || (frames < asked && !last) {
            return Err(BadAudioRequest::DataLength);
        }
        self.asked = left;
        let (samples, _) = samples.as_chunks();
        self.resampler
            .push(to_stereo(samples, self.format.channels, sample));
        self.came = self.came.saturating_add(frames as u64);
        if last {
            self.last = true;
            self.resampler.finish();
        }
        Ok(())
    }

    /// Asks for what it is about to need.
    pub(crate) fn ask(&mut self, tell: &mut impl FnMut(AudioClientEvent)) {
        if !self.place.is_taken() || self.last {
            return;
        }
        let frames = self.format.piece_frames();
        let has = self.resampler.passable().div_ceil(frames.max(1) as usize);
        while has.saturating_add(self.asked as usize) < PIECES as usize {
            tell(AudioClientEvent::Ask {
                stream: self.id,
                piece: self.next_piece,
                frames,
            });
            self.next_piece = self.next_piece.wrapping_add(1);
            self.asked = self.asked.saturating_add(1);
        }
    }

    /// The frame that comes next: how many were played since the flush.
    fn frame(&self) -> u64 {
        self.came.saturating_sub(self.resampler.ahead() as u64)
    }

    /// Adds its sound to `mixed`, whose first frame comes out at `at`.
    pub(crate) fn mix(
        &mut self,
        mixed: &mut [StereoFrame],
        at: TimeTicks,
        tell: &mut impl FnMut(AudioClientEvent),
    ) {
        if let Some((frame, frames)) = self.stops.take() {
            self.tell_stopped(frame, at, frames, StopReason::Paused, tell);
        }
        if !self.place.is_taken() {
            return;
        }
        if self.told.is_none() {
            // Not from less than a piece, which would soon be out: the one
            // after it was asked for with it, and has the time this one
            // takes to come.
            let enough = self.resampler.ahead() >= self.format.piece_frames() as usize;
            if !enough && !self.last {
                return;
            }
        }
        let available = self.resampler.available();
        if available > 0 {
            self.tell_playing(at, tell);
        }
        let fade = frames_in(FADE, self.output_rate);
        let mut played = 0u64;
        for (left, mixed) in (0..=available).rev().zip(mixed) {
            let Some(frame) = self.resampler.next_frame() else {
                self.stop(at, played, tell);
                return;
            };
            // So that it is silent by the time there is no more, which what
            // comes until then puts off.
            let runs_out = !self.last && left <= fade;
            let volume =
                self.fade.toward(if runs_out { 0.0 } else { 1.0 }) * self.volume.toward(self.level);
            mixed[0] += frame[0] * volume;
            mixed[1] += frame[1] * volume;
            played = played.saturating_add(1);
        }
    }

    /// There is no more of it, `played` frames of output after `at`.
    fn stop(&mut self, at: TimeTicks, played: u64, tell: &mut impl FnMut(AudioClientEvent)) {
        let was_playing = self.told.take().is_some();
        self.fade.volume = 0.0;
        self.volume.volume = self.level;
        let (frame, reason) = if self.last {
            self.over = true;
            self.place = Place::None;
            (self.came, StopReason::Ended)
        } else {
            (self.frame(), StopReason::Starved)
        };
        if was_playing || self.over {
            self.tell_stopped(frame, at, played, reason, tell);
        }
    }

    /// Ends its sound here: a little more of it goes on in `tail`, fading.
    /// How many frames that is, if its sound was coming out.
    pub(crate) fn break_off(&mut self, tail: &mut Tail) -> Option<u64> {
        self.told.take()?;
        let mut frames = 0;
        for mixed in tail.first(frames_in(FADE, self.output_rate)) {
            let Some(frame) = self.resampler.next_frame() else {
                break;
            };
            let volume = self.fade.toward(0.0) * self.volume.toward(self.level);
            mixed[0] += frame[0] * volume;
            mixed[1] += frame[1] * volume;
            frames = u64::saturating_add(frames, 1);
        }
        self.fade.volume = 0.0;
        self.volume.volume = self.level;
        Some(frames)
    }

    /// Its next frame comes out at `at`: the renderer is told, unless it
    /// knows.
    fn tell_playing(&mut self, at: TimeTicks, tell: &mut impl FnMut(AudioClientEvent)) {
        let frame = self.frame();
        if let Some((told_frame, told_at)) = self.told {
            let passed = duration_of(frame.saturating_sub(told_frame), self.format.sample_rate);
            let expected = after(told_at, passed);
            let off = at
                .saturating_since(expected)
                .max(expected.saturating_since(at));
            if off <= DRIFT {
                return;
            }
        }
        self.told = Some((frame, at));
        tell(AudioClientEvent::Playing {
            stream: self.id,
            flushes: self.flushes,
            frame,
            at,
        });
    }

    fn tell_stopped(
        &self,
        frame: u64,
        at: TimeTicks,
        played: u64,
        reason: StopReason,
        tell: &mut impl FnMut(AudioClientEvent),
    ) {
        tell(AudioClientEvent::Stopped {
            stream: self.id,
            flushes: self.flushes,
            frame,
            at: after(at, duration_of(played, self.output_rate)),
            reason,
        });
    }
}

/// The last of sounds that broke off, fading: added to what is mixed next.
#[derive(Debug, Default)]
pub(crate) struct Tail(Vec<StereoFrame>);

impl Tail {
    /// The first `frames` of it, silent where nothing was added yet.
    fn first(&mut self, frames: usize) -> impl Iterator<Item = &mut StereoFrame> {
        if self.0.len() < frames {
            self.0.resize(frames, [0.0; 2]);
        }
        self.0.iter_mut().take(frames)
    }

    pub(crate) fn mix(&mut self, mixed: &mut [StereoFrame]) {
        let frames = self.0.len().min(mixed.len());
        for (mixed, frame) in mixed.iter_mut().zip(self.0.drain(..frames)) {
            mixed[0] += frame[0];
            mixed[1] += frame[1];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_no_sound_is_made_one() {
        for (came, is) in [
            (f32::NAN, 0.0),
            (f32::INFINITY, 0.0),
            (f32::NEG_INFINITY, 0.0),
            (1.5, 1.5),
            (f32::MAX, LOUDEST),
            (f32::MIN, -LOUDEST),
        ] {
            assert_eq!(sample(came.to_le_bytes()), is);
        }
    }
}
