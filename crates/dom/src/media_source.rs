//! Media Source Extensions (https://w3c.github.io/media-source/): what a page gives a media
//! element to play piece by piece, instead of a file (Blink's `modules/mediasource`).
//!
//! A `MediaSource` has a URL ([`Cx::register_media_source_url`]), by which an element of its
//! document finds it, and which stands for nothing elsewhere. While an element plays it, it
//! has what the element's player reads ([`MediaPlayerSource`], Blink's `WebMediaSource`), and
//! each of its `SourceBuffer`s a part of that. It lets go of both as the element lets go of
//! its player; the element's part of this is in `media`.
//!
//! What a page appends is taken apart in tasks of the buffer's
//! ([`ElementTaskKind::SourceBufferStep`](crate::ElementTaskKind)), a bit in each, so that
//! others get their turn.
//!
//! These are the algorithms: whoever calls them has checked what the standard has thrown.

use std::cell::Cell;

use elise::{External, Gc, GcObject, HeapVector, LocalExternal, Member};

use crate::media::MediaFailure;
use crate::{
    Cx, EventTargetImpl, ExecutionContext, NameId, Node, NodeRef, TimeRanges, names, sites,
};

/// A `MediaSource`'s `readyState`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MediaSourceReadyState {
    #[default]
    Closed,
    Open,
    Ended,
}

/// A `SourceBuffer`'s `mode`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AppendMode {
    /// What is appended is played when it says.
    #[default]
    Segments,
    /// It is played after what was appended before.
    Sequence,
}

/// Why a page can't give any more (`endOfStream()`'s argument).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndOfStreamError {
    Network,
    Decode,
}

/// What became of a bit of what was appended (Chromium's `StreamParser::ParseStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseStatus {
    /// There may be more to take apart.
    HasMore,
    Done,
    /// It is broken, or not what the page said that it is.
    Failed,
}

/// What an element's player reads that a page gives, its host's. It is over as this is
/// dropped.
///
/// Times are seconds.
pub trait MediaPlayerSource {
    /// Another part of it, for files of the type `essence` (lowercase) with `codecs` as its
    /// `codecs` parameter, which it can play. None if there can't be any more.
    fn add_buffer(&self, essence: &str, codecs: &str) -> Option<Box<dyn MediaPlayerSourceBuffer>>;
    /// NaN if it isn't known, infinity if it doesn't end.
    fn duration(&self) -> f64;
    /// It has so many seconds, or as many as there are if that is more. Whether it has: not
    /// if there is something that starts later.
    fn set_duration(&self, duration: f64) -> bool;
    /// Where it can be sent though nothing is there, of one that doesn't end: from when to
    /// when. None is as it is to begin with.
    fn set_live_seekable_range(&self, range: Option<(f64, f64)>);
    /// There is all of it, till it is reopened: it has as many seconds as there are.
    fn end_of_stream(&self);
    fn reopen(&self);
}

/// What a page gives of one `SourceBuffer`, its host's (Blink's `WebSourceBuffer`). It is
/// gone as this is dropped.
///
/// Times are seconds.
pub trait MediaPlayerSourceBuffer {
    /// `data` follows what was pushed before.
    fn push(&mut self, data: Vec<u8>);
    /// Takes the next bit of that apart, for the player to have.
    fn parse(&mut self) -> ParseStatus;
    /// What was pushed and isn't there yet never is.
    fn reset(&mut self);
    /// The same; and what is pushed from now on is of the type `essence` with `codecs`, as
    /// for [`add_buffer`](MediaPlayerSource::add_buffer).
    fn change_type(&mut self, essence: &str, codecs: &str);
    /// It is known what it has (MSE's "first initialization segment received flag").
    fn is_known(&self) -> bool;
    /// It is in the middle of a "media segment".
    fn is_in_segment(&self) -> bool;
    fn remove(&mut self, from: f64, to: f64);
    /// Takes out what there has to be room for `bytes` more, but nothing that is needed to
    /// play on from `now` (MSE's "coded frame eviction"). Whether there is room.
    fn make_room(&mut self, bytes: usize, now: f64) -> bool;
    /// Which parts are there, in order.
    fn buffered(&self) -> Vec<(f64, f64)>;
    fn set_mode(&mut self, mode: AppendMode);
    /// As it was set, or as it is for what was parsed last of a
    /// [`Sequence`](AppendMode::Sequence).
    fn timestamp_offset(&self) -> f64;
    fn set_timestamp_offset(&mut self, offset: f64);
    fn set_append_window(&mut self, start: f64, end: f64);
}

#[derive(Default)]
struct SourceState {
    ready_state: MediaSourceReadyState,
    /// While it isn't closed.
    host: Option<Box<dyn MediaPlayerSource>>,
    /// Its "live seekable range", which it keeps whatever plays it.
    live_seekable: Option<(f64, f64)>,
}

/// `MediaSource`.
#[derive(GcObject)]
pub struct MediaSourceData {
    /// Whose task queue its events go to, and its buffers'.
    context: Member<ExecutionContext>,
    /// The one that plays it, or is about to.
    element: Member<Node>,
    source_buffers: Member<EventTargetImpl>,
    active_source_buffers: Member<EventTargetImpl>,
    /// Taken and put back.
    state: LocalExternal<Cell<SourceState>>,
}

/// `SourceBufferList`.
#[derive(GcObject)]
pub struct SourceBufferListData {
    buffers: Member<HeapVector<EventTargetImpl>>,
}

/// What goes on in a buffer: its `updating` is true meanwhile.
#[derive(Clone, Copy, Default, PartialEq)]
enum Update {
    #[default]
    None,
    Append,
    /// From when to when.
    Remove(f64, f64),
}

struct BufferState {
    /// Till it is removed.
    host: Option<Box<dyn MediaPlayerSourceBuffer>>,
    update: Update,
    /// Which step of an update is to come: the task of an earlier one does nothing.
    step: u64,
    mode: AppendMode,
    timestamp_offset: f64,
    append_window: (f64, f64),
}

impl Default for BufferState {
    fn default() -> Self {
        Self {
            host: None,
            update: Update::None,
            step: 0,
            mode: AppendMode::Segments,
            timestamp_offset: 0.0,
            append_window: (0.0, f64::INFINITY),
        }
    }
}

/// `SourceBuffer`.
#[derive(GcObject)]
pub struct SourceBufferData {
    /// The `MediaSource` it is of, till it is removed.
    source: Member<EventTargetImpl>,
    /// `buffered` as it was when it was last asked for.
    buffered: Member<TimeRanges>,
    /// Taken and put back.
    state: LocalExternal<Cell<BufferState>>,
}

/// What a URL stands for in its context.
#[derive(GcObject)]
pub struct MediaSourceUrl {
    url: External<String>,
    source: Member<EventTargetImpl>,
}

type Target<'gc> = Gc<'gc, EventTargetImpl>;

impl<'gc> Cx<'_, 'gc> {
    /// A new `MediaSource` of `context`'s.
    pub fn create_media_source(&self, context: Gc<'gc, ExecutionContext>) -> Target<'gc> {
        let target = self.create_event_target();
        let data = self.gc.alloc_in(
            &sites::OTHER,
            MediaSourceDataInit {
                context: Some(context),
                element: None,
                source_buffers: Some(self.create_source_buffer_list()),
                active_source_buffers: Some(self.create_source_buffer_list()),
                state: LocalExternal::new(Cell::default()),
            },
        );
        target.media_source.set(self.gc, Some(data));
        target
    }

    fn create_source_buffer_list(&self) -> Target<'gc> {
        let target = self.create_event_target();
        let data = self.gc.alloc_in(
            &sites::OTHER,
            SourceBufferListDataInit {
                buffers: Some(HeapVector::new(self.gc, 1)),
            },
        );
        target.source_buffer_list.set(self.gc, Some(data));
        target
    }

    pub fn is_media_source(&self, target: Target<'gc>) -> bool {
        target.media_source.get(self.gc).is_some()
    }

    pub fn is_source_buffer(&self, target: Target<'gc>) -> bool {
        target.source_buffer.get(self.gc).is_some()
    }

    pub fn is_source_buffer_list(&self, target: Target<'gc>) -> bool {
        target.source_buffer_list.get(self.gc).is_some()
    }

    fn source_data(&self, source: Target<'gc>) -> Gc<'gc, MediaSourceData> {
        source.media_source.get(self.gc).expect("a MediaSource")
    }

    fn buffer_data(&self, buffer: Target<'gc>) -> Gc<'gc, SourceBufferData> {
        buffer.source_buffer.get(self.gc).expect("a SourceBuffer")
    }

    fn list_of(&self, list: Target<'gc>) -> Gc<'gc, HeapVector<EventTargetImpl>> {
        let data = list.source_buffer_list.get(self.gc);
        let buffers = data.expect("a SourceBufferList").buffers.get(self.gc);
        buffers.expect("made with it")
    }

    /// Nothing `with` does may come back for the same source's.
    fn with_source<R>(&self, source: Target<'gc>, with: impl FnOnce(&mut SourceState) -> R) -> R {
        let cell = self.source_data(source).into_ref().state.get();
        let mut state = cell.take();
        let result = with(&mut state);
        cell.set(state);
        result
    }

    /// Nothing `with` does may come back for the same buffer's.
    fn with_buffer<R>(&self, buffer: Target<'gc>, with: impl FnOnce(&mut BufferState) -> R) -> R {
        let cell = self.buffer_data(buffer).into_ref().state.get();
        let mut state = cell.take();
        let result = with(&mut state);
        cell.set(state);
        result
    }

    /// `event` is to fire at `target`, which is `source` or something of its.
    fn fire_of_source(&self, source: Target<'gc>, target: Target<'gc>, event: NameId) {
        if let Some(context) = self.source_data(source).context.get(self.gc) {
            self.queue_target_event(context, target, event);
        }
    }

    // --- Its URLs ---------------------------------------------------------------------

    /// `url` stands for `source` in `context` from now on (`URL.createObjectURL()`).
    pub fn register_media_source_url(
        &self,
        context: Gc<'gc, ExecutionContext>,
        source: Target<'gc>,
        url: String,
    ) {
        let entry = self.gc.alloc_in(
            &sites::OTHER,
            MediaSourceUrlInit {
                url: External::new(url),
                source: Some(source),
            },
        );
        let urls = match context.media_source_urls.get(self.gc) {
            Some(urls) => urls,
            None => {
                let urls = HeapVector::new(self.gc, 1);
                context.media_source_urls.set(self.gc, Some(urls));
                urls
            }
        };
        urls.push(self.gc, entry);
    }

    /// `url` stands for no `MediaSource` any more. Whether it did.
    pub fn revoke_media_source_url(&self, context: Gc<'gc, ExecutionContext>, url: &str) -> bool {
        let Some((urls, index)) = self.find_media_source_url(context, url) else {
            return false;
        };
        urls.remove(self.gc, index);
        true
    }

    /// The one `url` stands for in `context`, whatever its fragment is.
    pub(crate) fn media_source_of_url(
        &self,
        context: Gc<'gc, ExecutionContext>,
        url: &str,
    ) -> Option<Target<'gc>> {
        let url = url.split('#').next().unwrap_or_default();
        let (urls, index) = self.find_media_source_url(context, url)?;
        urls.get(self.gc, index)?.source.get(self.gc)
    }

    fn find_media_source_url(
        &self,
        context: Gc<'gc, ExecutionContext>,
        url: &str,
    ) -> Option<(Gc<'gc, HeapVector<MediaSourceUrl>>, usize)> {
        let urls = context.media_source_urls.get(self.gc)?;
        let is_it = |index: &usize| {
            let entry = urls.get(self.gc, *index);
            entry.is_some_and(|entry| *entry.url.get() == url)
        };
        let index = (0..urls.len()).find(is_it)?;
        Some((urls, index))
    }

    // --- The element that plays it ------------------------------------------------------

    /// `element` is about to play `source` (MSE's "attaching to a media element"). Whether
    /// it may: not if another does, or it itself still.
    pub(crate) fn attach_media_source(&self, source: Target<'gc>, element: NodeRef<'gc>) -> bool {
        let data = self.source_data(source);
        if data.element.get(self.gc).is_some() {
            return false;
        }
        data.element.set(self.gc, Some(element));
        true
    }

    /// Its element has a player, which reads what `host` has.
    pub(crate) fn open_media_source(&self, source: Target<'gc>, host: Box<dyn MediaPlayerSource>) {
        self.with_source(source, |state| {
            host.set_live_seekable_range(state.live_seekable);
            state.ready_state = MediaSourceReadyState::Open;
            state.host = Some(host);
        });
        self.fire_of_source(source, source, names::event::SOURCEOPEN);
    }

    /// Its element has nothing to do with it any more (MSE's "detaching from a media
    /// element"). Nobody hears of it if its document is gone, whose tasks never come.
    pub(crate) fn close_media_source(&self, source: Target<'gc>) {
        let data = self.source_data(source);
        data.element.set(self.gc, None);
        let before = self.with_source(source, |state| {
            let closed = SourceState {
                live_seekable: state.live_seekable,
                ..SourceState::default()
            };
            std::mem::replace(state, closed)
        });
        if before.ready_state == MediaSourceReadyState::Closed {
            return;
        }
        // Its buffers' tasks have nothing to do from here on.
        if let Some(active) = data.active_source_buffers.get(self.gc) {
            self.list_of(active).clear(self.gc);
            self.fire_of_source(source, active, names::event::REMOVESOURCEBUFFER);
        }
        if let Some(buffers) = data.source_buffers.get(self.gc) {
            for buffer in self.source_buffers_in(buffers) {
                self.detach_source_buffer(source, buffer);
            }
            self.list_of(buffers).clear(self.gc);
            self.fire_of_source(source, buffers, names::event::REMOVESOURCEBUFFER);
        }
        self.fire_of_source(source, source, names::event::SOURCECLOSE);
    }

    // --- `MediaSource` --------------------------------------------------------------------

    pub fn media_source_ready_state(&self, source: Target<'gc>) -> MediaSourceReadyState {
        self.with_source(source, |state| state.ready_state)
    }

    pub fn media_source_buffers(&self, source: Target<'gc>) -> Target<'gc> {
        let buffers = self.source_data(source).source_buffers.get(self.gc);
        buffers.expect("made with it")
    }

    pub fn active_source_buffers(&self, source: Target<'gc>) -> Target<'gc> {
        let active = self.source_data(source).active_source_buffers.get(self.gc);
        active.expect("made with it")
    }

    /// `duration`: NaN while it is closed.
    pub fn media_source_duration(&self, source: Target<'gc>) -> f64 {
        self.with_source(source, |state| {
            state.host.as_ref().map_or(f64::NAN, |host| host.duration())
        })
    }

    /// `duration` set, of one that is open (MSE's "duration change"). Whether it is so: not
    /// if there is something that starts later.
    pub fn set_media_source_duration(&self, source: Target<'gc>, duration: f64) -> bool {
        let is_set = self.with_source(source, |state| {
            let host = state.host.as_ref();
            host.is_none_or(|host| host.duration() == duration || host.set_duration(duration))
        });
        if is_set {
            self.tell_source_duration(source, false);
        }
        is_set
    }

    /// `setLiveSeekableRange()` of one that is open; or, with none, `clearLiveSeekableRange()`.
    pub fn set_live_seekable_range(&self, source: Target<'gc>, range: Option<(f64, f64)>) {
        self.with_source(source, |state| {
            state.live_seekable = range;
            if let Some(host) = &state.host {
                host.set_live_seekable_range(range);
            }
        });
    }

    /// Its element hears how long it is, if that isn't so already; if it `turned_out` to be
    /// so, only after it has heard what there is to play.
    fn tell_source_duration(&self, source: Target<'gc>, turned_out: bool) {
        let duration = self.media_source_duration(source);
        if let Some(element) = self.source_data(source).element.get(self.gc) {
            self.media_source_duration_changed(element, duration, turned_out);
        }
    }

    /// Whether one of its buffers is `updating`.
    pub fn media_source_is_updating(&self, source: Target<'gc>) -> bool {
        let buffers = self.source_buffers_in(self.media_source_buffers(source));
        buffers
            .into_iter()
            .any(|buffer| self.source_buffer_is_updating(buffer))
    }

    /// `addSourceBuffer()` of one that is open, for files that can be played, of the type
    /// `essence` with `codecs`. None if there can't be any more.
    pub fn add_source_buffer(
        &self,
        source: Target<'gc>,
        essence: &str,
        codecs: &str,
    ) -> Option<Target<'gc>> {
        let host = self.with_source(source, |state| {
            state.host.as_ref()?.add_buffer(essence, codecs)
        })?;
        let buffer = self.create_event_target();
        let state = BufferState {
            host: Some(host),
            ..BufferState::default()
        };
        let data = self.gc.alloc_in(
            &sites::OTHER,
            SourceBufferDataInit {
                source: Some(source),
                buffered: None,
                state: LocalExternal::new(Cell::new(state)),
            },
        );
        buffer.source_buffer.set(self.gc, Some(data));
        let buffers = self.media_source_buffers(source);
        self.list_of(buffers).push(self.gc, buffer);
        self.fire_of_source(source, buffers, names::event::ADDSOURCEBUFFER);
        Some(buffer)
    }

    /// `removeSourceBuffer()`. Whether it had it.
    pub fn remove_source_buffer(&self, source: Target<'gc>, buffer: Target<'gc>) -> bool {
        let buffers = self.media_source_buffers(source);
        if self.index_in(buffers, buffer).is_none() {
            return false;
        }
        self.detach_source_buffer(source, buffer);
        for list in [self.active_source_buffers(source), buffers] {
            if let Some(index) = self.index_in(list, buffer) {
                self.list_of(list).remove(self.gc, index);
                self.fire_of_source(source, list, names::event::REMOVESOURCEBUFFER);
            }
        }
        true
    }

    /// `endOfStream()` of one that is open (MSE's "end of stream").
    pub fn end_media_source(&self, source: Target<'gc>, error: Option<EndOfStreamError>) {
        self.mark_source_ended(source);
        let Some(error) = error else {
            self.with_source(source, |state| {
                if let Some(host) = &state.host {
                    host.end_of_stream();
                }
            });
            self.tell_source_duration(source, false);
            return;
        };
        // In Chromium's words.
        let (network, message) = match error {
            EndOfStreamError::Network => (true, "CHUNK_DEMUXER_ERROR_EOS_STATUS_NETWORK_ERROR"),
            EndOfStreamError::Decode => (false, "CHUNK_DEMUXER_ERROR_EOS_STATUS_DECODE_ERROR"),
        };
        self.fail_media_source(source, network, message);
    }

    fn mark_source_ended(&self, source: Target<'gc>) {
        self.with_source(source, |state| {
            state.ready_state = MediaSourceReadyState::Ended;
        });
        self.fire_of_source(source, source, names::event::SOURCEENDED);
    }

    fn fail_media_source(&self, source: Target<'gc>, network: bool, message: &str) {
        if let Some(element) = self.source_data(source).element.get(self.gc) {
            let failure = MediaFailure {
                network,
                message: message.to_owned(),
                opaque: false,
            };
            self.media_source_failed(element, failure);
        }
    }

    /// There is more after its end.
    fn reopen_if_ended(&self, source: Target<'gc>) {
        let reopens = self.with_source(source, |state| {
            let is_ended = state.ready_state == MediaSourceReadyState::Ended;
            if is_ended {
                state.ready_state = MediaSourceReadyState::Open;
                if let Some(host) = &state.host {
                    host.reopen();
                }
            }
            is_ended
        });
        if reopens {
            self.fire_of_source(source, source, names::event::SOURCEOPEN);
        }
    }

    // --- `SourceBufferList` ---------------------------------------------------------------

    pub fn source_buffers_len(&self, list: Target<'gc>) -> usize {
        self.list_of(list).len()
    }

    pub fn source_buffer_at(&self, list: Target<'gc>, index: usize) -> Option<Target<'gc>> {
        self.list_of(list).get(self.gc, index)
    }

    fn source_buffers_in(&self, list: Target<'gc>) -> Vec<Target<'gc>> {
        let buffers = self.list_of(list);
        (0..buffers.len())
            .filter_map(|index| buffers.get(self.gc, index))
            .collect()
    }

    fn index_in(&self, list: Target<'gc>, buffer: Target<'gc>) -> Option<usize> {
        let mut buffers = self.source_buffers_in(list).into_iter();
        buffers.position(|other| Gc::ptr_eq(other, buffer))
    }

    // --- `SourceBuffer` ---------------------------------------------------------------------

    /// The `MediaSource` it is of; none if it was removed.
    pub fn source_of_buffer(&self, buffer: Target<'gc>) -> Option<Target<'gc>> {
        self.buffer_data(buffer).source.get(self.gc)
    }

    /// `updating`.
    pub fn source_buffer_is_updating(&self, buffer: Target<'gc>) -> bool {
        self.with_buffer(buffer, |state| state.update != Update::None)
    }

    /// `remove()` goes on.
    pub fn source_buffer_is_removing(&self, buffer: Target<'gc>) -> bool {
        self.with_buffer(buffer, |state| matches!(state.update, Update::Remove(..)))
    }

    /// `buffered`: the same as before, if it is of the same.
    pub fn source_buffer_buffered(&self, buffer: Target<'gc>) -> Gc<'gc, TimeRanges> {
        let ranges = self.with_buffer(buffer, |state| {
            let host = state.host.as_ref();
            host.map_or_else(Vec::new, |host| host.buffered())
        });
        let data = self.buffer_data(buffer);
        if let Some(before) = data.buffered.get(self.gc)
            && *self.time_ranges(before) == *ranges
        {
            return before;
        }
        let now = self.new_time_ranges(ranges);
        data.buffered.set(self.gc, Some(now));
        now
    }

    pub fn source_buffer_mode(&self, buffer: Target<'gc>) -> AppendMode {
        self.with_buffer(buffer, |state| state.mode)
    }

    /// `mode` set. Whether it is: not in the middle of a "media segment".
    pub fn set_source_buffer_mode(&self, buffer: Target<'gc>, mode: AppendMode) -> bool {
        self.set_between_segments(buffer, |state| {
            state.mode = mode;
            if let Some(host) = &mut state.host {
                host.set_mode(mode);
            }
        })
    }

    pub fn source_buffer_timestamp_offset(&self, buffer: Target<'gc>) -> f64 {
        self.with_buffer(buffer, |state| state.timestamp_offset)
    }

    /// `timestampOffset` set, as `mode` is.
    pub fn set_source_buffer_timestamp_offset(&self, buffer: Target<'gc>, offset: f64) -> bool {
        self.set_between_segments(buffer, |state| {
            state.timestamp_offset = offset;
            if let Some(host) = &mut state.host {
                host.set_timestamp_offset(offset);
            }
        })
    }

    /// Even if it isn't set, its source may have opened again.
    fn set_between_segments(
        &self,
        buffer: Target<'gc>,
        set: impl FnOnce(&mut BufferState),
    ) -> bool {
        if let Some(source) = self.source_of_buffer(buffer) {
            self.reopen_if_ended(source);
        }
        self.with_buffer(buffer, |state| {
            let host = state.host.as_ref();
            let may_be = host.is_some_and(|host| !host.is_in_segment());
            if may_be {
                set(state);
            }
            may_be
        })
    }

    /// `appendWindowStart` and `appendWindowEnd`.
    pub fn source_buffer_append_window(&self, buffer: Target<'gc>) -> (f64, f64) {
        self.with_buffer(buffer, |state| state.append_window)
    }

    pub fn set_source_buffer_append_window(&self, buffer: Target<'gc>, start: f64, end: f64) {
        self.with_buffer(buffer, |state| {
            state.append_window = (start, end);
            if let Some(host) = &mut state.host {
                host.set_append_window(start, end);
            }
        });
    }

    /// What there is to do before `bytes` can be appended to one that isn't updating (the
    /// end of MSE's "prepare append"). Whether there is room for them.
    pub fn prepare_append(&self, buffer: Target<'gc>, bytes: usize) -> bool {
        let Some(source) = self.source_of_buffer(buffer) else {
            return true;
        };
        self.reopen_if_ended(source);
        let element = self.source_data(source).element.get(self.gc);
        let now = element.map_or(0.0, |element| self.media_current_time(element));
        self.with_buffer(buffer, |state| {
            let host = state.host.as_mut();
            host.is_none_or(|host| host.make_room(bytes, now))
        })
    }

    /// Whether its element can't play any more, so that nothing can be appended.
    pub fn source_buffer_element_failed(&self, buffer: Target<'gc>) -> bool {
        let source = self.source_of_buffer(buffer);
        let element = source.and_then(|source| self.source_data(source).element.get(self.gc));
        element.is_some_and(|element| self.media_error(element).is_some())
    }

    /// `appendBuffer()` of one that isn't updating.
    pub fn append_to_source_buffer(&self, buffer: Target<'gc>, data: Vec<u8>) {
        self.start_update(buffer, |state| {
            if let Some(host) = &mut state.host {
                host.push(data);
            }
            Update::Append
        });
    }

    /// `remove()` of one that isn't updating.
    pub fn remove_from_source_buffer(&self, buffer: Target<'gc>, from: f64, to: f64) {
        self.start_update(buffer, |_| Update::Remove(from, to));
    }

    fn start_update(&self, buffer: Target<'gc>, update: impl FnOnce(&mut BufferState) -> Update) {
        let Some(source) = self.source_of_buffer(buffer) else {
            return;
        };
        self.reopen_if_ended(source);
        self.with_buffer(buffer, |state| state.update = update(state));
        self.fire_of_source(source, buffer, names::event::UPDATESTART);
        self.queue_source_buffer_step(source, buffer);
    }

    /// The task of the step before has nothing to do, if it is still to come.
    fn queue_source_buffer_step(&self, source: Target<'gc>, buffer: Target<'gc>) {
        let step = self.with_buffer(buffer, |state| {
            state.step = state.step.checked_add(1).expect("fewer than 2^64 steps");
            state.step
        });
        if let Some(context) = self.source_data(source).context.get(self.gc) {
            self.push_target_task(context, buffer, crate::window::SOURCE_BUFFER, step);
        }
    }

    /// `buffer`'s task of step `step`: a bit of what was appended is taken apart, or what
    /// was to be removed is.
    pub fn run_source_buffer_step(&self, buffer: Target<'gc>, step: u64) {
        let Some(source) = self.source_of_buffer(buffer) else {
            return;
        };
        let status = self.with_buffer(buffer, |state| {
            let host = state.host.as_mut()?;
            if state.step != step {
                return None;
            }
            let status = match state.update {
                Update::None => return None,
                Update::Append => host.parse(),
                Update::Remove(from, to) => {
                    host.remove(from, to);
                    ParseStatus::Done
                }
            };
            state.timestamp_offset = host.timestamp_offset();
            if status == ParseStatus::Failed {
                host.reset();
            }
            let is_append = state.update == Update::Append;
            if status != ParseStatus::HasMore {
                state.update = Update::None;
            }
            Some((status, is_append, host.is_known()))
        });
        let Some((status, is_append, is_known)) = status else {
            return;
        };
        if is_known {
            self.activate_source_buffer(source, buffer);
        }
        if is_append {
            self.tell_source_duration(source, true);
            if let Some(element) = self.source_data(source).element.get(self.gc) {
                self.media_source_came(element);
            }
        }
        let event = match status {
            ParseStatus::HasMore => return self.queue_source_buffer_step(source, buffer),
            ParseStatus::Done => names::event::UPDATE,
            ParseStatus::Failed => names::event::ERROR,
        };
        self.fire_of_source(source, buffer, event);
        self.fire_of_source(source, buffer, names::event::UPDATEEND);
        if status == ParseStatus::Failed {
            self.mark_source_ended(source);
            self.fail_media_source(source, false, "CHUNK_DEMUXER_ERROR_APPEND_FAILED");
        }
    }

    /// `buffer` is among those that are played, in the order in which they were added.
    fn activate_source_buffer(&self, source: Target<'gc>, buffer: Target<'gc>) {
        let active = self.active_source_buffers(source);
        if self.index_in(active, buffer).is_some() {
            return;
        }
        let is_active = |other: &Target<'gc>| {
            Gc::ptr_eq(*other, buffer) || self.index_in(active, *other).is_some()
        };
        let buffers = self.source_buffers_in(self.media_source_buffers(source));
        let now: Vec<_> = buffers.into_iter().filter(is_active).collect();
        let list = self.list_of(active);
        list.clear(self.gc);
        for buffer in now {
            list.push(self.gc, buffer);
        }
        self.fire_of_source(source, active, names::event::ADDSOURCEBUFFER);
    }

    /// `abort()` of one that isn't `remove()`ing.
    pub fn abort_source_buffer(&self, buffer: Target<'gc>) {
        if let Some(source) = self.source_of_buffer(buffer) {
            self.cancel_source_buffer_update(source, buffer);
        }
        self.with_buffer(buffer, |state| {
            if let Some(host) = &mut state.host {
                host.reset();
            }
        });
        self.set_source_buffer_append_window(buffer, 0.0, f64::INFINITY);
    }

    /// `changeType()` of one that isn't updating, for files that can be played, of the type
    /// `essence` with `codecs`.
    pub fn change_source_buffer_type(&self, buffer: Target<'gc>, essence: &str, codecs: &str) {
        if let Some(source) = self.source_of_buffer(buffer) {
            self.reopen_if_ended(source);
        }
        // `mode` stays: of none of them the frames come without their times.
        self.with_buffer(buffer, |state| {
            if let Some(host) = &mut state.host {
                host.change_type(essence, codecs);
            }
        });
    }

    /// What goes on in it doesn't any more: script hears that nothing more is appended,
    /// but not that nothing is removed.
    fn cancel_source_buffer_update(&self, source: Target<'gc>, buffer: Target<'gc>) {
        let update = self.with_buffer(buffer, |state| std::mem::take(&mut state.update));
        if update == Update::Append {
            self.fire_of_source(source, buffer, names::event::ABORT);
            self.fire_of_source(source, buffer, names::event::UPDATEEND);
        }
    }

    /// `buffer` isn't `source`'s any more, and what it had is gone.
    fn detach_source_buffer(&self, source: Target<'gc>, buffer: Target<'gc>) {
        self.cancel_source_buffer_update(source, buffer);
        self.buffer_data(buffer).source.set(self.gc, None);
        self.with_buffer(buffer, |state| state.host = None);
    }
}
