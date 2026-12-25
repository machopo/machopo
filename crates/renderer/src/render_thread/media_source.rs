//! The players of what a page gives piece by piece (Blink's `WebMediaSourceImpl` and
//! `WebSourceBufferImpl`): a [`ChunkDemuxer`] has it, a [`media::Player`] reads that, and
//! the element's `MediaSource` gives it more ([`dom::MediaPlayerSource`]).
//!
//! It is taken apart where it is given, on the main thread; the player is told each time
//! that something has changed ([`Player::loaded`]), and reads it on a thread of its own.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use compositor::SharedImages;
use dom::{MediaPlayerEvent, ParseStatus};
use media::{AppendMode, ChunkDemuxer, Player, PlayerEvent, SourceBufferState};

use super::media_player::{MediaEvent, Playback};

/// The player of what a page gives.
pub(super) struct PagePlayer {
    pub(super) playback: Playback,
    chunks: ChunkDemuxer,
    /// Where its page says that it can be sent, if it doesn't end.
    live_seekable: Cell<Option<(f64, f64)>>,
}

impl PagePlayer {
    pub(super) fn new(playback: Playback) -> Self {
        Self {
            playback,
            chunks: ChunkDemuxer::new(),
            live_seekable: Cell::new(None),
        }
    }

    /// It plays from now on what there is, or will be. Its pictures are made by `images`.
    pub(super) fn begin(&self, images: Option<Arc<SharedImages>>) {
        self.playback.start(images, |sinks, video, client| {
            let chunks = self.chunks.clone();
            Player::of_chunks(chunks, sinks, video, &self.playback.threads, client)
        });
    }

    /// What its page gives it by.
    pub(super) fn source(this: &Rc<Self>) -> Box<dyn dom::MediaPlayerSource> {
        Box::new(PageSource(Rc::clone(this)))
    }

    /// Something has changed of what it plays.
    fn changed(&self) {
        if let Some(player) = &*self.playback.started.borrow() {
            player.loaded();
        }
    }

    /// `event`, as the element is to be told of it.
    pub(super) fn events(&self, event: MediaEvent) -> Option<MediaPlayerEvent> {
        match event {
            // How long it is only the page says, which the element hears by itself later.
            MediaEvent::Player(
                seeks,
                PlayerEvent::Metadata {
                    video, has_sound, ..
                },
            ) => {
                let metadata = PlayerEvent::Metadata {
                    duration: Some(self.chunks.duration()),
                    video,
                    has_sound,
                };
                self.playback.told(seeks, metadata)
            }
            MediaEvent::Player(seeks, event) => self.playback.told(seeks, event),
            MediaEvent::Stream(stream) => {
                self.playback.shown_by(stream);
                None
            }
            // Whoever has the pictures' memory sees to it.
            MediaEvent::Begins => None,
            // There is no file.
            MediaEvent::Loading(_)
            | MediaEvent::Wanted
            | MediaEvent::Rested(_)
            | MediaEvent::NoFile => None,
        }
    }

    /// All of it, though not all is there; of what has no end, up to where something is, or
    /// whatever of that and of what its page says is first and last. (Blink's
    /// `MediaSource::Seekable`.)
    pub(super) fn seekable(&self) -> Option<(f64, f64)> {
        let duration = self.chunks.duration();
        if duration.is_nan() {
            return None;
        }
        if duration.is_finite() {
            return Some((0.0, duration));
        }
        let buffered = self.chunks.buffered();
        let there = buffered.first().zip(buffered.last());
        let there = there.map(|((from, _), (_, to))| (*from, *to));
        match (self.live_seekable.get(), there) {
            (Some((start, end)), Some((from, to))) => Some((start.min(from), end.max(to))),
            (Some(range), None) => Some(range),
            (None, there) => there.map(|(_, to)| (0.0, to)),
        }
    }

    pub(super) fn buffered(&self) -> Vec<(f64, f64)> {
        self.chunks.buffered()
    }
}

/// What a `MediaSource` has of its element's player.
struct PageSource(Rc<PagePlayer>);

impl dom::MediaPlayerSource for PageSource {
    fn add_buffer(
        &self,
        essence: &str,
        codecs: &str,
    ) -> Option<Box<dyn dom::MediaPlayerSourceBuffer>> {
        // That it isn't of a type that can be played was asked before.
        let state = self.0.chunks.add(essence, codecs).ok()?;
        Some(Box::new(PageBuffer {
            state,
            player: ToldOfChange(Rc::clone(&self.0)),
        }))
    }

    fn duration(&self) -> f64 {
        self.0.chunks.duration()
    }

    fn set_duration(&self, duration: f64) -> bool {
        self.0.chunks.set_duration(duration)
    }

    fn set_live_seekable_range(&self, range: Option<(f64, f64)>) {
        self.0.live_seekable.set(range);
    }

    fn end_of_stream(&self) {
        self.0.chunks.end_of_stream();
        self.0.changed();
    }

    fn reopen(&self) {
        self.0.chunks.reopen();
        self.0.changed();
    }
}

/// What a `SourceBuffer` has of it.
struct PageBuffer {
    state: SourceBufferState,
    // Dropped after `state`: there is less to wait for without it.
    player: ToldOfChange,
}

/// Is told as this is dropped.
struct ToldOfChange(Rc<PagePlayer>);

impl Drop for ToldOfChange {
    fn drop(&mut self) {
        self.0.changed();
    }
}

impl dom::MediaPlayerSourceBuffer for PageBuffer {
    fn push(&mut self, data: Vec<u8>) {
        self.state.push(data);
    }

    fn parse(&mut self) -> ParseStatus {
        let parsed = self.state.parse();
        self.player.0.changed();
        match parsed {
            Ok(true) => ParseStatus::HasMore,
            Ok(false) => ParseStatus::Done,
            Err(_) => ParseStatus::Failed,
        }
    }

    fn reset(&mut self) {
        self.state.reset();
    }

    fn change_type(&mut self, essence: &str, codecs: &str) {
        let can_be = self.state.change_type(essence, codecs);
        debug_assert!(can_be, "whether it can be played was asked before");
    }

    fn is_known(&self) -> bool {
        self.state.is_known()
    }

    fn is_in_segment(&self) -> bool {
        self.state.is_in_segment()
    }

    fn remove(&mut self, from: f64, to: f64) {
        self.state.remove(from, to);
    }

    fn make_room(&mut self, bytes: usize, now: f64) -> bool {
        self.state.make_room(bytes, now)
    }

    fn buffered(&self) -> Vec<(f64, f64)> {
        self.state.buffered()
    }

    fn set_mode(&mut self, mode: dom::AppendMode) {
        self.state.set_mode(match mode {
            dom::AppendMode::Segments => AppendMode::Segments,
            dom::AppendMode::Sequence => AppendMode::Sequence,
        });
    }

    fn timestamp_offset(&self) -> f64 {
        self.state.timestamp_offset()
    }

    fn set_timestamp_offset(&mut self, offset: f64) {
        self.state.set_timestamp_offset(offset);
    }

    fn set_append_window(&mut self, start: f64, end: f64) {
        self.state.set_append_window(start, end);
    }
}

#[cfg(test)]
mod tests {
    use dom::{MediaFailure, MediaReadyState};
    use gfx::Size;

    use super::*;
    use crate::render_thread::media_player::tests::Main;
    use crate::video_output::tests::Images;

    const TYPE: (&str, &str) = ("video/mp4", "avc1.64000c, mp4a.40.2");

    /// Two seconds of sound and pictures, in pieces.
    fn file() -> Vec<u8> {
        std::fs::read("../media/tests/data/pictures-fragments.mp4").unwrap()
    }

    /// It begins, as the main thread gets to it.
    fn begin(main: &Main, page: &PagePlayer) {
        assert_eq!(main.next().0, MediaEvent::Begins);
        assert!(page.playback.started.borrow().is_none());
        page.begin(main.images.clone());
    }

    fn give(buffer: &mut dyn dom::MediaPlayerSourceBuffer, data: &[u8]) {
        buffer.push(data.to_vec());
        while buffer.parse() == ParseStatus::HasMore {}
    }

    fn ready(ready: MediaReadyState) -> MediaPlayerEvent {
        MediaPlayerEvent::Ready(ready)
    }

    /// The last of `ranges`' ends; there is one from the start on.
    fn end_of(ranges: &[(f64, f64)]) -> f64 {
        let [(from, to)] = ranges[..] else {
            panic!("{ranges:?}");
        };
        assert!(from < 0.1, "{ranges:?}");
        to
    }

    /// Whether some is given before it begins, or all of it after.
    #[test]
    fn what_a_page_gives_is_played() {
        for is_before in [true, false] {
            let viz = Images::new();
            let mut main = Main::new();
            main.images = Some(Arc::clone(&viz.images));
            let (handle, page) = main.page_player(1, true);
            let source = handle.source().expect("its page gives it");
            assert!(source.duration().is_nan());
            assert_eq!((handle.seekable(), handle.buffered()), (None, vec![]));
            let mut buffer = source.add_buffer(TYPE.0, TYPE.1).unwrap();
            assert!(!buffer.is_known() && !buffer.is_in_segment());
            let file = file();
            let (first, second) = file.split_at(file.len() / 2);
            if is_before {
                give(&mut *buffer, first);
                assert!(buffer.is_known() && buffer.is_in_segment());
                begin(&main, &page);
            } else {
                begin(&main, &page);
                give(&mut *buffer, first);
            }
            assert_eq!(source.duration(), f64::INFINITY, "the file doesn't say");
            assert!(source.set_duration(9.0));
            handle.play();
            let told = main.until(&ready(MediaReadyState::EnoughData));
            let metadata = MediaPlayerEvent::Metadata {
                duration: 9.0,
                video: Some(Size::new(178, 146)),
                has_sound: true,
            };
            assert_eq!(told.first(), Some(&metadata));
            // It is on the page.
            let shown = main.players.videos(page.playback.local_root);
            assert_eq!(shown.len(), 1);
            assert_eq!(handle.seekable(), Some((0.0, 9.0)));
            let there = end_of(&handle.buffered());
            assert!(there > 0.5 && there < 1.9, "{there}");
            assert_eq!(handle.buffered(), buffer.buffered());
            assert!(buffer.make_room(1, 0.0) && !buffer.make_room(usize::MAX, 0.0));
            let picture = handle.picture().expect("the first");
            assert!(picture.origin_clean);
            assert!(!handle.take_progress(), "the element knows");

            // It waits till there is more, and then till it is known that this is all.
            main.until(&ready(MediaReadyState::CurrentData));
            give(&mut *buffer, second);
            assert!(end_of(&handle.buffered()) > 1.9);
            main.until(&ready(MediaReadyState::EnoughData));
            main.until(&ready(MediaReadyState::CurrentData));
            source.end_of_stream();
            main.until(&MediaPlayerEvent::Ended);
            let duration = source.duration();
            assert!((2.0..2.1).contains(&duration), "{duration}");
            assert_eq!(handle.quality().total, 48);

            // It isn't over any more, and what is after that can be played again.
            source.reopen();
            main.until(&ready(MediaReadyState::CurrentData));
            let [(_, end)] = buffer.buffered()[..] else {
                panic!("{:?}", buffer.buffered());
            };
            buffer.set_timestamp_offset(end);
            assert_eq!(buffer.timestamp_offset(), end);
            give(&mut *buffer, &file);
            main.until(&ready(MediaReadyState::EnoughData));
            assert!(source.duration() > 4.0);
        }
    }

    #[test]
    fn where_it_can_be_sent() {
        let main = Main::new();
        let (handle, _page) = main.page_player(1, false);
        let source = handle.source().unwrap();
        let mut buffer = source.add_buffer(TYPE.0, TYPE.1).unwrap();
        source.set_live_seekable_range(Some((3.0, 4.0)));
        assert_eq!(handle.seekable(), None, "it isn't known how long it is");
        assert!(source.set_duration(f64::INFINITY));
        assert_eq!(handle.seekable(), Some((3.0, 4.0)));
        source.set_live_seekable_range(None);
        assert_eq!(handle.seekable(), None, "there is nothing");
        buffer.set_timestamp_offset(5.0);
        give(&mut *buffer, &file());
        let [(from, end)] = handle.buffered()[..] else {
            panic!("{:?}", handle.buffered());
        };
        assert!(from >= 5.0 && end > 6.9, "{from} {end}");
        assert_eq!(handle.seekable(), Some((0.0, end)));
        for (range, all) in [
            ((1.0, 2.0), (1.0, end)),
            ((6.0, 6.5), (from, end)),
            ((6.0, 9.0), (from, 9.0)),
            ((0.0, 9.0), (0.0, 9.0)),
        ] {
            source.set_live_seekable_range(Some(range));
            assert_eq!(handle.seekable(), Some(all), "{range:?}");
        }
        buffer.remove(5.5, 6.0);
        assert!(handle.buffered().len() > 1);
        source.set_live_seekable_range(Some((6.0, 6.5)));
        assert_eq!(handle.seekable(), Some((from, end)));
        assert!(!source.set_duration(1.0), "there is more");
        assert!(source.set_duration(9.0));
        assert_eq!(handle.seekable(), Some((0.0, 9.0)));
        buffer.remove(0.0, 9.0);
        assert_eq!(handle.buffered(), []);
        assert_eq!(handle.seekable(), Some((0.0, 9.0)));
        assert!(source.set_duration(1.0));
    }

    /// Two that are told apart, and how each places what it is given.
    #[test]
    fn the_buffers_of_one() {
        let main = Main::new();
        let (handle, page) = main.page_player(1, true);
        let source = handle.source().unwrap();
        let sound = source.add_buffer("audio/mp4", "mp4a.40.2").unwrap();
        let mut both = source.add_buffer(TYPE.0, TYPE.1).unwrap();
        begin(&main, &page);
        let file = file();
        give(&mut *both, &file);
        // It isn't known what the other has.
        assert_eq!(
            page.playback
                .told(0, PlayerEvent::Error(media::Error::Malformed)),
            {
                let message = "DEMUXER_ERROR_COULD_NOT_OPEN".to_owned();
                Some(MediaPlayerEvent::Failed(MediaFailure {
                    network: false,
                    message,
                    opaque: false,
                }))
            }
        );
        // Nobody waits for one that is gone, though the player has long since looked for
        // more: it has if it is given a while, and it is no matter if it hasn't.
        std::thread::sleep(std::time::Duration::from_millis(20));
        drop(sound);
        let told = main.until(&ready(MediaReadyState::EnoughData));
        assert!(matches!(told[0], MediaPlayerEvent::Metadata { .. }));

        // No more of it once it is known what there is.
        assert!(source.add_buffer("audio/mp4", "mp4a.40.2").is_none());

        // The limits hold for what comes after.
        both.remove(0.0, f64::INFINITY);
        both.set_append_window(0.0, 1.0);
        give(&mut *both, &file);
        assert!(end_of(&both.buffered()) <= 1.0);
        both.set_append_window(0.0, f64::INFINITY);
        both.remove(0.0, f64::INFINITY);
        both.set_mode(dom::AppendMode::Sequence);
        both.set_timestamp_offset(3.0);
        give(&mut *both, &file);
        let [(from, _)] = both.buffered()[..] else {
            panic!("{:?}", both.buffered());
        };
        assert!((2.9..3.1).contains(&from), "{from}");
        both.remove(0.0, f64::INFINITY);
        both.set_mode(dom::AppendMode::Segments);
        both.set_timestamp_offset(0.0);
        for _ in 0..2 {
            // In the place of what was there, not after it.
            give(&mut *both, &file);
            let end = end_of(&both.buffered());
            assert!((1.9..2.1).contains(&end), "{end}");
        }
        both.change_type("audio/mp4", "mp4a.40.2");
        both.push(file.clone());
        assert_eq!(both.parse(), ParseStatus::Failed, "it has pictures");
        both.change_type(TYPE.0, TYPE.1);
        both.push(file);
        assert_ne!(both.parse(), ParseStatus::Failed);
    }

    #[test]
    fn what_is_broken_or_nothing() {
        let main = Main::new();
        let (handle, page) = main.page_player(1, true);
        begin(&main, &page);
        let source = handle.source().unwrap();
        let mut buffer = source.add_buffer(TYPE.0, TYPE.1).unwrap();
        buffer.push(b"\0\0\0\x01what".to_vec());
        assert_eq!(buffer.parse(), ParseStatus::Failed);
        buffer.reset();
        assert_eq!(buffer.parse(), ParseStatus::Done);
        // That was all, and there is nothing to play.
        source.end_of_stream();
        let failed = MediaPlayerEvent::Failed(MediaFailure {
            network: false,
            message: "DEMUXER_ERROR_COULD_NOT_OPEN".to_owned(),
            opaque: false,
        });
        assert_eq!(main.until(&failed), [failed]);
    }

    /// What a page has of a player whose element has let go of it is of no use, but does no
    /// harm.
    #[test]
    fn a_player_that_is_gone() {
        let main = Main::new();
        let (handle, page) = main.page_player(1, true);
        begin(&main, &page);
        let source = handle.source().unwrap();
        let mut buffer = source.add_buffer(TYPE.0, TYPE.1).unwrap();
        drop(handle);
        assert!(main.players.player(1).is_none());
        assert!(page.playback.started.borrow().is_none());
        give(&mut *buffer, &file());
        source.end_of_stream();
        source.reopen();
        drop(buffer);
        drop(source);
        assert_eq!(Rc::strong_count(&page), 1);
    }

    /// It has no file, whatever is said of one.
    #[test]
    fn what_is_told_of_files() {
        let main = Main::new();
        let (handle, page) = main.page_player(1, true);
        handle.set_preload(dom::MediaPreload::Auto);
        for event in [
            MediaEvent::Loading(false),
            MediaEvent::Wanted,
            MediaEvent::Rested(0),
            MediaEvent::NoFile,
        ] {
            assert_eq!(page.events(event), None, "{event:?}");
        }
        assert!(main.players.of(1).is_none());
    }
}
