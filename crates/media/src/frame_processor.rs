//! What becomes of a frame that a page gave: when it is played, whether it is at
//! all, and what it takes the place of (MSE's "coded frame processing";
//! Chromium's `media::FrameProcessor`).

use std::ops::Range;

use crate::Error;
use crate::source_buffer_stream::SourceBufferStream;
use crate::stream_parser::{CodedFrame, TrackKind};

/// How far from the start of a frame of sound the end of the one before it may be,
/// in microseconds, for them to go together: a file may round its times to so
/// much.
const MOST_OFF: i64 = 1_000;

/// Who says when what is appended is played: `SourceBuffer.mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppendMode {
    /// Its own times do.
    Segments,
    /// It goes after what was appended before it.
    Sequence,
}

/// Of what one `SourceBuffer` is given. All times are microseconds.
#[derive(Debug)]
pub(crate) struct FrameProcessor {
    mode: AppendMode,
    /// How much later all is played than it says: `timestampOffset`.
    offset: i64,
    /// What isn't played in it isn't kept: `appendWindowStart` and
    /// `appendWindowEnd`.
    window: Range<i64>,
    /// Until when what goes together is played, and when what comes next is: only a
    /// sequence goes by that.
    group_end: i64,
    group_start: Option<i64>,
    sound: TrackState,
    pictures: TrackState,
    /// Sound that isn't in the window, but is needed for what follows it to be as it
    /// is.
    preroll: Option<CodedFrame>,
}

/// How far a track has come in what goes together.
#[derive(Debug, Default)]
struct TrackState {
    /// When the last frame is decoded, and how long it is played.
    last: Option<(i64, i64)>,
    /// Until when they are played.
    end: Option<i64>,
    /// It goes on with one that a decoder can start with, and none before that.
    has_started: bool,
}

impl TrackState {
    /// Whether nothing is missing before a frame that is decoded at `dts`.
    fn goes_on_at(&self, dts: i64) -> bool {
        self.last.is_none_or(|(last, duration)| {
            (0..=duration.saturating_mul(2)).contains(&dts.saturating_sub(last))
        })
    }
}

impl FrameProcessor {
    pub(crate) fn new() -> Self {
        Self {
            mode: AppendMode::Segments,
            offset: 0,
            window: 0..i64::MAX,
            group_end: 0,
            group_start: None,
            sound: TrackState::default(),
            pictures: TrackState::default(),
            preroll: None,
        }
    }

    pub(crate) fn set_mode(&mut self, mode: AppendMode) {
        self.mode = mode;
        self.group_start = Some(self.group_end);
    }

    pub(crate) fn offset(&self) -> i64 {
        self.offset
    }

    pub(crate) fn set_offset(&mut self, offset: i64) {
        self.offset = offset;
        self.preroll = None;
        self.group_start = Some(offset);
    }

    /// `window` starts at 0 or later.
    pub(crate) fn set_window(&mut self, window: Range<i64>) {
        self.window = window;
    }

    /// Until when what was appended last is played.
    pub(crate) fn group_end(&self) -> i64 {
        self.group_end
    }

    /// What follows has nothing to do with what was appended before (MSE's "reset
    /// parser state").
    pub(crate) fn reset(&mut self) {
        self.start_over();
        self.group_start = Some(self.group_end);
    }

    /// What the frames are of was said anew: a decoder needs all from a key on.
    pub(crate) fn need_keys(&mut self) {
        self.preroll = None;
        for track in [&mut self.sound, &mut self.pictures] {
            track.has_started = false;
        }
    }

    fn start_over(&mut self) {
        (self.sound, self.pictures) = Default::default();
    }

    /// Nothing goes on after the last frame, which is played at `pts`.
    fn end_group(&mut self, pts: i64) {
        self.start_over();
        match self.mode {
            AppendMode::Segments => self.group_end = pts,
            AppendMode::Sequence => self.group_start = Some(self.group_end),
        }
    }

    /// Puts the next frame of a track in `stream`, which has those. It is an error
    /// if its time is out of all bounds.
    pub(crate) fn process(
        &mut self,
        kind: TrackKind,
        mut frame: CodedFrame,
        stream: &mut SourceBufferStream,
    ) -> Result<(), Error> {
        let said = (frame.pts, frame.dts);
        self.place(&mut frame, said)?;
        if !self.track(kind).goes_on_at(frame.dts) {
            self.end_group(frame.pts);
            self.place(&mut frame, said)?;
        }
        let duration = frame.duration;
        let mut end = frame.pts.checked_add(duration).ok_or(Error::Malformed)?;
        let mut preroll = None;
        if kind == TrackKind::Sound {
            if frame.pts < self.window.start && end <= self.window.start {
                self.preroll = Some(frame);
                self.sound.has_started = false;
                return Ok(());
            }
            let goes_with = |before: &CodedFrame| {
                let end = before.pts.saturating_add(before.duration);
                end.abs_diff(frame.pts) < MOST_OFF.unsigned_abs()
            };
            preroll = self.preroll.take().filter(goes_with);
            if frame.pts < self.window.end {
                cut(&mut frame, &self.window);
                end = frame.pts.saturating_add(frame.duration);
            }
        }
        let is_in = frame.pts >= self.window.start && end <= self.window.end;
        let track = self.track(kind);
        track.has_started = is_in && (track.has_started || frame.is_key);
        if !track.has_started {
            return Ok(());
        }
        let mut before = track.end;
        track.last = Some((frame.dts, duration));
        track.end = before.max(Some(end));
        self.group_end = self.group_end.max(end);
        if let Some(mut preroll) = preroll {
            preroll.pts = frame.pts;
            preroll.skip_end = preroll.skip_end.saturating_add(preroll.duration);
            preroll.duration = 0;
            stream.append(preroll, before);
            before = Some(frame.pts);
        }
        stream.append(frame, before);
        Ok(())
    }

    /// Has `frame`, which says of itself when it is played and decoded, be so when
    /// the page wants it.
    fn place(&mut self, frame: &mut CodedFrame, said: (i64, i64)) -> Result<(), Error> {
        let (pts, dts) = said;
        if self.mode == AppendMode::Sequence
            && let Some(start) = self.group_start.take()
        {
            self.offset = start.checked_sub(pts).ok_or(Error::Malformed)?;
            self.group_end = start;
            self.need_keys();
        }
        let later = |time: i64| time.checked_add(self.offset).ok_or(Error::Malformed);
        (frame.pts, frame.dts) = (later(pts)?, later(dts)?);
        Ok(())
    }

    fn track(&mut self, kind: TrackKind) -> &mut TrackState {
        match kind {
            TrackKind::Sound => &mut self.sound,
            TrackKind::Pictures => &mut self.pictures,
        }
    }

    /// Takes out of all the tracks what is played from `from` on, but not from `to`
    /// on, and what can't be decoded without it (MSE's "coded frame removal").
    pub(crate) fn remove<'a>(
        &mut self,
        from: i64,
        to: i64,
        streams: impl IntoIterator<Item = &'a mut SourceBufferStream>,
    ) {
        for stream in streams {
            if let Some(last) = stream.remove(from, to) {
                self.end_group(last);
            }
        }
    }
}

/// Of `frame`, which is sound, only what is in `window` is played: some of it is.
fn cut(frame: &mut CodedFrame, window: &Range<i64>) {
    let before = window.start.saturating_sub(frame.pts).max(0);
    let end = frame.pts.saturating_add(frame.duration);
    let after = end.saturating_sub(window.end).max(0);
    frame.pts = frame.pts.saturating_add(before);
    frame.skip_start = frame.skip_start.saturating_add(before);
    frame.skip_end = frame.skip_end.saturating_add(after);
    frame.duration = frame.duration.saturating_sub(before).saturating_sub(after);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Of a few frames that are `duration` long each: `"0K 30/10 10/20"` has a key at
    /// 0, one that is played at 30 but decoded at 10, and one that is the other
    /// way round. All are milliseconds.
    fn frames(kind: TrackKind, duration: i64, all: &str) -> Vec<CodedFrame> {
        let ms = |text: &str| (text.parse::<f64>().unwrap() * 1_000.0) as i64;
        all.split_whitespace()
            .map(|frame| {
                let time = frame.trim_end_matches('K');
                let (pts, dts) = time.split_once('/').unwrap_or((time, time));
                CodedFrame {
                    data: Box::default(),
                    pts: ms(pts),
                    dts: ms(dts),
                    duration: duration * 1_000,
                    skip_start: 0,
                    skip_end: 0,
                    is_key: frame.ends_with('K') || kind == TrackKind::Sound,
                    is_len_guessed: false,
                }
            })
            .collect()
    }

    struct Buffer {
        processor: FrameProcessor,
        sound: SourceBufferStream,
        pictures: SourceBufferStream,
    }

    use TrackKind::{Pictures, Sound};

    impl Buffer {
        fn new() -> Self {
            Self {
                processor: FrameProcessor::new(),
                sound: SourceBufferStream::new(Sound),
                pictures: SourceBufferStream::new(Pictures),
            }
        }

        fn stream(&mut self, kind: TrackKind) -> &mut SourceBufferStream {
            match kind {
                Sound => &mut self.sound,
                Pictures => &mut self.pictures,
            }
        }

        /// Frames of 10 ms each.
        fn append(&mut self, kind: TrackKind, all: &str) {
            self.append_of(kind, 10, all);
        }

        fn append_of(&mut self, kind: TrackKind, duration: i64, all: &str) {
            for frame in frames(kind, duration, all) {
                let stream = match kind {
                    Sound => &mut self.sound,
                    Pictures => &mut self.pictures,
                };
                self.processor.process(kind, frame, stream).unwrap();
            }
        }

        fn remove(&mut self, from: i64, to: i64) {
            let streams = [&mut self.sound, &mut self.pictures];
            self.processor.remove(from * 1_000, to * 1_000, streams);
        }

        /// What is there of a track, each range of it on its own.
        fn all(&mut self, kind: TrackKind) -> String {
            let stream = self.stream(kind);
            let ranges = stream.buffered().to_vec().into_iter().map(|(from, to)| {
                stream.seek(from, 0);
                let mut all = format!("[{}-{})", ms(from), ms(to));
                while let Some(read) = stream.read() {
                    assert!(!read.is_seen);
                    let frame = read.frame;
                    all += &format!(" {}", ms(frame.pts));
                    if frame.is_key && kind == Pictures {
                        all += "K";
                    }
                    if (frame.skip_start, frame.skip_end) != (0, 0) {
                        all += &format!("(-{},-{})", ms(frame.skip_start), ms(frame.skip_end));
                    }
                }
                all
            });
            ranges.collect::<Vec<_>>().join(" ")
        }
    }

    fn ms(time: i64) -> f64 {
        time as f64 / 1_000.0
    }

    #[test]
    fn all_is_played_as_much_later_as_the_page_says() {
        let mut buffer = Buffer::new();
        buffer.processor.set_offset(100_000);
        buffer.append(Pictures, "0K 30/10 10/20 20/30 40K");
        assert_eq!(buffer.all(Pictures), "[100-150) 100K 130 110 120 140K");
        assert_eq!(buffer.processor.group_end(), 150_000);
        buffer.processor.set_offset(-20_000);
        buffer.append(Pictures, "0K 10 20K 30");
        assert_eq!(
            buffer.all(Pictures),
            "[0-20) 0K 10 [100-150) 100K 130 110 120 140K"
        );
        assert_eq!(buffer.processor.group_end(), 20_000);

        // The last one isn't always the one that is played last.
        buffer.append(Pictures, "60/40 50/50");
        assert_eq!(buffer.processor.group_end(), 50_000);

        for (offset, pts) in [(i64::MAX, 1), (i64::MIN, -1), (0, i64::MAX)] {
            buffer.processor.set_offset(offset);
            let mut frame = frames(Pictures, 10, "0K").remove(0);
            frame.pts = pts;
            let stream = &mut buffer.pictures;
            let result = buffer.processor.process(Pictures, frame, stream);
            assert_eq!(result, Err(Error::Malformed));
        }
    }

    /// Two frames may be missing, or all are late by so much, but no more.
    #[test]
    fn a_gap_ends_what_goes_together() {
        let mut buffer = Buffer::new();
        buffer.append(Pictures, "0K 10 30 51 61 90K 100");
        assert_eq!(buffer.all(Pictures), "[0-40) 0K 10 30 [90-110) 90K 100");
        // However far apart they are otherwise.
        buffer.remove(0, 1_000);
        buffer.append(Pictures, "0K 20 40");
        buffer.append(Pictures, "80K 100");
        assert_eq!(buffer.all(Pictures), "[0-110) 0K 20 40 80K 100");
        buffer.remove(0, 1_000);
        buffer.append(Pictures, "0K 10 30 51 61 90K 100");
        // Back is another place, too, for both.
        buffer.append(Sound, "0 10 20");
        buffer.append(Pictures, "95 120K 130");
        buffer.append(Sound, "30 5");
        assert_eq!(buffer.processor.group_end(), 15_000);
        assert_eq!(buffer.all(Sound), "[0-40) 0(-0,-5) 5 20 30");
        buffer.append(Pictures, "140");
        assert_eq!(
            buffer.all(Pictures),
            "[0-40) 0K 10 30 [90-140) 90K 100 120K 130"
        );
    }

    /// The same content again, or other content for the same time.
    #[test]
    fn the_new_takes_the_place_of_the_old() {
        let mut buffer = Buffer::new();
        buffer.append(Pictures, "0K 10 20 30 40K 50 60 70 80K 90");
        // To the end of what needs what is gone.
        buffer.append(Pictures, "20K 30 40");
        assert_eq!(
            buffer.all(Pictures),
            "[0-50) 0K 10 20K 30 40 [80-100) 80K 90"
        );
        buffer.append(Pictures, "50 60K 70");
        assert_eq!(
            buffer.all(Pictures),
            "[0-100) 0K 10 20K 30 40 50 60K 70 80K 90"
        );
        for _ in 0..3 {
            buffer.append(Pictures, "0K 10 20 30 40K 50 60 70 80K 90");
        }
        assert_eq!(
            buffer.all(Pictures),
            "[0-100) 0K 10 20 30 40K 50 60 70 80K 90"
        );
        // Alone, as often as one likes.
        for _ in 0..3 {
            buffer.append(Pictures, "0K");
        }
        assert_eq!(
            buffer.all(Pictures),
            "[0-10) 0K [40-100) 40K 50 60 70 80K 90"
        );
    }

    /// What is between them went when the first of those was decoded that are
    /// played after it.
    #[test]
    fn frames_may_be_decoded_in_another_order() {
        let mut buffer = Buffer::new();
        let all = "0K 30/10 10/20 20/30 40K 70/50 50/60 60/70";
        for _ in 0..3 {
            buffer.append(Pictures, all);
            assert_eq!(buffer.all(Pictures), "[0-80) 0K 30 10 20 40K 70 50 60");
        }
        // Some come after a key, but are played before it.
        let all = "[0-120) 0K 30 10 20 40K 70 50 60 110K";
        buffer.append(Pictures, "110/80K");
        assert_eq!(buffer.all(Pictures), all);
        buffer.append(Pictures, "80/90 90/100 100/110");
        assert_eq!(buffer.all(Pictures), format!("{all} 80 90 100"));
        buffer.remove(80, 90);
        let all = "[0-80) 0K 30 10 20 40K 70 50 60 [110-120) 110K";
        assert_eq!(buffer.all(Pictures), all);
        // They are made of what was there, if of anything.
        let mut buffer = Buffer::new();
        buffer.append(Pictures, "0K 10 20 30 40");
        buffer.append(Pictures, "30/0K 20/10");
        assert_eq!(buffer.all(Pictures), "[0-40) 0K 10 20 30K 20");
    }

    #[test]
    fn a_file_may_round_its_times() {
        let mut buffer = Buffer::new();
        for _ in 0..2 {
            buffer.append(Pictures, "0.001K 10 19.999 30 40K 49.998 60.001K");
            let all = "[0.001-70.001) 0.001K 10 19.999 30 40K 49.998 60.001K";
            assert_eq!(buffer.all(Pictures), all);
            buffer.append(Sound, "0.9 10 20.5 30 41");
            assert_eq!(buffer.all(Sound), "[0.9-51) 0.9 10 20.5 30 41");
        }
    }

    /// `VP9` has pictures that are only for others to be made from.
    #[test]
    fn a_frame_may_take_no_time() {
        for kind in [Pictures, Sound] {
            let mut buffer = Buffer::new();
            let key = if kind == Pictures { "K" } else { "" };
            for _ in 0..3 {
                buffer.append_of(kind, 0, "0K");
                buffer.append(kind, "0K 10K");
                assert_eq!(buffer.all(kind), format!("[0-20) 0{key} 0{key} 10{key}"));
            }
            buffer.append_of(kind, 0, "0K 0K 0K");
            assert_eq!(buffer.all(kind), format!("[0-20) 0{key} 10{key}"));
        }
        let mut buffer = Buffer::new();
        buffer.append(Pictures, "0K 10");
        buffer.append_of(Pictures, 0, "20 20");
        buffer.append(Pictures, "20K");
        assert_eq!(buffer.all(Pictures), "[0-30) 0K 10 20K");
    }

    #[test]
    fn sound_is_cut_short_by_what_starts_in_it() {
        let mut buffer = Buffer::new();
        buffer.append(Sound, "0 10 20 30");
        buffer.append(Sound, "14 24");
        assert_eq!(buffer.all(Sound), "[0-34) 0 10(-0,-6) 14 24");
        // So little may be the file's clock.
        buffer.append(Sound, "0 10 20 30");
        buffer.append(Sound, "19.001");
        assert_eq!(buffer.all(Sound), "[0-40) 0 10 19.001 30");
        buffer.append(Sound, "19");
        assert_eq!(buffer.all(Sound), "[0-40) 0 10(-0,-1) 19 30");
        // Twice.
        buffer.append(Sound, "12");
        assert_eq!(buffer.all(Sound), "[0-40) 0 10(-0,-8) 12 30");
        // Not by what goes on after it, however long it says that it is.
        let mut buffer = Buffer::new();
        buffer.append_of(Sound, 20, "0 10 20");
        assert_eq!(buffer.all(Sound), "[0-40) 0 10 20");
        // Pictures can't be, and needn't.
        buffer.append(Pictures, "0K 10K");
        buffer.append(Pictures, "15K 5K");
        assert_eq!(buffer.all(Pictures), "[0-25) 0K 5K 15K");
    }

    #[test]
    fn what_is_not_in_the_window_is_not_kept() {
        let mut buffer = Buffer::new();
        buffer.processor.set_window(15_000..65_000);
        buffer.append(Pictures, "0K 10 20 30K 40 50 60 70 80K");
        assert_eq!(buffer.all(Pictures), "[30-60) 30K 40 50");
        // All of it is in it, just.
        buffer.processor.set_window(20_000..50_000);
        buffer.append(Pictures, "20K 30 40 50");
        assert_eq!(buffer.all(Pictures), "[20-50) 20K 30 40");
        // What is may need what isn't.
        buffer.processor.set_window(0..45_000);
        buffer.append(Pictures, "0K 40/10 10/20 20/30 30K");
        assert_eq!(buffer.all(Pictures), "[0-40) 0K 20K 30K");
        // Nothing is before 0.
        let mut buffer = Buffer::new();
        buffer.append(Pictures, "-10K 0 10 20K");
        assert_eq!(buffer.all(Pictures), "[20-30) 20K");
        assert_eq!(buffer.processor.group_end(), 30_000);
    }

    /// And what is before it is there for the decoder.
    #[test]
    fn sound_is_cut_to_the_window() {
        let mut buffer = Buffer::new();
        buffer.processor.set_window(25_000..65_000);
        buffer.append(Sound, "0 10 20 30 40 50 60 70 80");
        let all = "[25-65) 25(-0,-10) 25(-5,-0) 30 40 50 60(-0,-5)";
        assert_eq!(buffer.all(Sound), all);
        buffer.append(Sound, "0 10 20 30 40 50 60 70 80");
        assert_eq!(buffer.all(Sound), all);
        // Both of it.
        buffer.processor.set_window(32_000..37_000);
        buffer.append(Sound, "30");
        let all = "[25-65) 25(-0,-10) 25(-5,-0) 30(-0,-8) 32(-2,-3) 40 50 60(-0,-5)";
        assert_eq!(buffer.all(Sound), all);
        // One that ends where it starts, or starts where it ends, isn't in it.
        let mut buffer = Buffer::new();
        buffer.processor.set_window(20_000..40_000);
        buffer.append(Sound, "0 10 20 30 40 50");
        assert_eq!(buffer.all(Sound), "[20-40) 20(-0,-10) 20 30");
    }

    /// It is as long as it was, and nothing is missing after it.
    #[test]
    fn what_is_cut_is_still_whole() {
        let mut buffer = Buffer::new();
        buffer.processor.set_window(28_000..100_000);
        buffer.append(Pictures, "30K");
        buffer.append(Sound, "10 20 30");
        buffer.append(Pictures, "40");
        assert_eq!(buffer.all(Pictures), "[30-50) 30K 40");
        assert_eq!(buffer.all(Sound), "[28-40) 28(-0,-10) 28(-8,-0) 30");
        buffer.sound.seek(0, 0);
        while let Some(read) = buffer.sound.read() {
            let frame = read.frame;
            let whole = frame.skip_start + frame.duration + frame.skip_end;
            assert_eq!(whole, 10_000);
        }
        // The file may have some cut, too.
        buffer.processor.set_window(12_000..19_000);
        let mut frame = frames(Sound, 5, "8").remove(0);
        (frame.skip_start, frame.skip_end) = (400, 500);
        for pts in [8_000, 11_000, 15_000] {
            let frame = CodedFrame {
                pts,
                ..frame.clone()
            };
            let sound = &mut buffer.sound;
            buffer.processor.process(Sound, frame, sound).unwrap();
        }
        let all = "[12-20) 12(-1.4,-0.5) 15(-0.4,-1.5)";
        assert_eq!(
            buffer.all(Sound),
            all.replace("20)", "40)") + " 28(-0,-10) 28(-8,-0) 30"
        );
    }

    #[test]
    fn what_is_before_the_window_goes_only_with_what_follows_it() {
        let window = |all: &[&str]| {
            let mut buffer = Buffer::new();
            buffer.processor.set_window(20_000..100_000);
            for all in all {
                buffer.append(Sound, all);
            }
            buffer
        };
        assert_eq!(
            window(&["10", "20.9"]).all(Sound),
            "[20.9-30.9) 20.9(-0,-10) 20.9"
        );
        assert_eq!(window(&["10", "21"]).all(Sound), "[21-31) 21");
        assert_eq!(window(&["8", "19"]).all(Sound), "[20-29) 20(-1,-0)");
        assert_eq!(window(&["10", "30", "20"]).all(Sound), "[20-40) 20 30");
        let mut buffer = window(&["10"]);
        buffer.processor.need_keys();
        buffer.append(Sound, "20");
        assert_eq!(buffer.all(Sound), "[20-30) 20");
        let mut buffer = window(&["10"]);
        buffer.processor.set_offset(10_000);
        buffer.append(Sound, "10");
        assert_eq!(buffer.all(Sound), "[20-30) 20");
        // The window may start later while all goes on.
        let mut buffer = window(&["20 30 40"]);
        buffer.processor.set_window(80_000..100_000);
        buffer.append(Sound, "50 60 70 80 90");
        assert_eq!(
            buffer.all(Sound),
            "[20-50) 20 30 40 [80-100) 80(-0,-10) 80 90"
        );
    }

    #[test]
    fn what_is_removed_takes_with_it_what_needs_it() {
        let whole = "0K 10 20 30 40K 50 60 70 80K 90";
        let removed = |from, to| {
            let mut buffer = Buffer::new();
            buffer.append(Pictures, whole);
            buffer.append(Sound, "0 10 20 30 40 50 60 70 80 90");
            buffer.remove(from, to);
            buffer
        };
        let left = "[0-20) 0K 10 [40-100) 40K 50 60 70 80K 90";
        assert_eq!(removed(20, 30).all(Pictures), left);
        assert_eq!(
            removed(20, 30).all(Sound),
            "[0-100) 0 10 30 40 50 60 70 80 90"
        );
        assert_eq!(removed(11, 40).all(Pictures), left);
        assert_eq!(removed(0, 41).all(Pictures), "[80-100) 80K 90");
        assert_eq!(
            removed(30, 31).all(Sound),
            "[0-100) 0 10 20 40 50 60 70 80 90"
        );
        assert_eq!(
            removed(30, 60).all(Sound),
            "[0-30) 0 10 20 [60-100) 60 70 80 90"
        );
        assert_eq!(removed(0, 1_000).all(Pictures), "");
        // What is before the next key in time goes, even if it could be decoded.
        let mut buffer = Buffer::new();
        buffer.append(Pictures, "0K 30/10 10/20 20/30 40K");
        buffer.remove(10, 20);
        assert_eq!(buffer.all(Pictures), "[0-10) 0K [40-50) 40K");
    }

    /// If what was appended last is gone, nothing goes on after it.
    #[test]
    fn what_follows_what_was_removed_needs_a_key() {
        let after = |from, to| {
            let mut buffer = Buffer::new();
            buffer.append(Pictures, "0K 10 20 30 40K 50 60 70 80K 90");
            buffer.remove(from, to);
            let end = buffer.processor.group_end();
            buffer.append(Pictures, "100 130K 140");
            (end, buffer.all(Pictures))
        };
        let all = "[0-90) 0K 10 20 30 40K 50 60 70 80K [130-150) 130K 140";
        assert_eq!(after(90, 95), (90_000, all.into()));
        let all = "[80-110) 80K 90 100 [130-150) 130K 140";
        assert_eq!(after(0, 80), (100_000, all.into()));
        // The other track goes on after nothing, too.
        let mut buffer = Buffer::new();
        buffer.append(Pictures, "0K 10 20");
        buffer.append(Sound, "0 10 20 30");
        buffer.remove(30, 40);
        buffer.append(Pictures, "30 40 50K 60");
        assert_eq!(buffer.all(Pictures), "[0-30) 0K 10 20 [50-70) 50K 60");
    }

    #[test]
    fn another_start_needs_a_key() {
        for start in [FrameProcessor::reset, FrameProcessor::need_keys] {
            let mut buffer = Buffer::new();
            buffer.append(Pictures, "0K 10");
            start(&mut buffer.processor);
            buffer.append(Pictures, "20 30 40K 50");
            assert_eq!(buffer.all(Pictures), "[0-20) 0K 10 [40-60) 40K 50");
        }
    }

    #[test]
    fn in_a_sequence_one_goes_after_the_other() {
        let mut buffer = Buffer::new();
        buffer.processor.set_mode(AppendMode::Sequence);
        buffer.append(Pictures, "500K 510 520");
        assert_eq!(buffer.processor.offset(), -500_000);
        assert_eq!(buffer.processor.group_end(), 30_000);
        // Whatever it says: a gap, or another place.
        buffer.append(Pictures, "900K 910 0K 10");
        assert_eq!(buffer.all(Pictures), "[0-70) 0K 10 20 30K 40 50K 60");
        assert_eq!(buffer.processor.offset(), 50_000);
        buffer.processor.reset();
        buffer.append(Pictures, "500 500K 510");
        assert_eq!(buffer.all(Pictures), "[0-90) 0K 10 20 30K 40 50K 60 70K 80");
        // The page may say where.
        buffer.processor.set_offset(200_000);
        buffer.append(Pictures, "40K 50");
        let all = "[0-90) 0K 10 20 30K 40 50K 60 70K 80";
        assert_eq!(buffer.all(Pictures), format!("{all} [200-220) 200K 210"));
        assert_eq!(buffer.processor.offset(), 160_000);
        // It goes on after what was there.
        buffer.remove(210, 1_000);
        buffer.append(Pictures, "60K");
        assert_eq!(buffer.all(Pictures), format!("{all} [200-230) 200K 220K"));
        // From now on they say it themselves, but later as before.
        buffer.processor.set_mode(AppendMode::Segments);
        buffer.append(Pictures, "70 100K");
        assert_eq!(buffer.processor.offset(), 160_000);
        assert_eq!(buffer.processor.group_end(), 270_000);
        buffer.processor.set_mode(AppendMode::Sequence);
        buffer.append(Pictures, "0K");
        assert_eq!(buffer.processor.group_end(), 280_000);
    }

    #[test]
    fn a_sequence_goes_on_with_a_key() {
        let mut buffer = Buffer::new();
        buffer.processor.set_mode(AppendMode::Sequence);
        buffer.append(Pictures, "0K 10");
        buffer.processor.set_offset(20_000);
        buffer.append(Pictures, "0 10K");
        assert_eq!(buffer.all(Pictures), "[0-40) 0K 10 30K");
        buffer.processor.set_offset(0);
        let mut frame = frames(Pictures, 10, "0K").remove(0);
        frame.pts = i64::MIN;
        let result = buffer
            .processor
            .process(Pictures, frame, &mut buffer.pictures);
        assert_eq!(result, Err(Error::Malformed));
    }

    #[test]
    fn a_sequence_has_its_tracks_go_together() {
        let mut buffer = Buffer::new();
        buffer.processor.set_mode(AppendMode::Sequence);
        buffer.append(Sound, "100 110");
        buffer.append(Pictures, "100K 110");
        buffer.append(Sound, "120");
        buffer.append(Pictures, "120");
        assert_eq!(buffer.all(Sound), "[0-30) 0 10 20");
        assert_eq!(buffer.all(Pictures), "[0-30) 0K 10 20");
        buffer.append(Sound, "0");
        buffer.append(Pictures, "0 10K");
        assert_eq!(buffer.all(Sound), "[0-40) 0 10 20 30");
        assert_eq!(buffer.all(Pictures), "[0-50) 0K 10 20 40K");
    }
}
