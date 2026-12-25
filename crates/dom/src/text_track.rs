//! Text tracks (https://html.spec.whatwg.org/#timed-text-tracks; Blink's `core/html/track`):
//! what subtitles, captions, chapters and the like of a media element are in.
//!
//! There are the tracks, their modes and their events, but nothing that is in one: no file
//! of them can be read, and script has no way to make a cue. A `<track>` whose file is
//! wanted says that it failed, as HTML has it for a format that isn't supported, and asks
//! nobody for the file.
//!
//! A track of a `<track>` is what the element's attributes say at the time, and the list of a
//! media element's starts with its `<track>` children as they are: neither is kept twice.

use std::cell::Cell;

use elise::{Gc, GcObject, HeapVector, JsEdge, LocalExternal, Member};

use crate::{Cx, DomString, Event, EventTargetImpl, NameId, Node, NodeRef, names, sites};

/// A track's `kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextTrackKind {
    Subtitles,
    Captions,
    Descriptions,
    Chapters,
    Metadata,
}

impl TextTrackKind {
    const ALL: [Self; 5] = [
        Self::Subtitles,
        Self::Captions,
        Self::Descriptions,
        Self::Chapters,
        Self::Metadata,
    ];

    pub fn keyword(self) -> &'static str {
        match self {
            Self::Subtitles => "subtitles",
            Self::Captions => "captions",
            Self::Descriptions => "descriptions",
            Self::Chapters => "chapters",
            Self::Metadata => "metadata",
        }
    }

    /// The one script names, just as it is written.
    pub fn from_keyword(keyword: &str) -> Option<Self> {
        let mut all = Self::ALL.into_iter();
        all.find(|kind| kind.keyword() == keyword)
    }

    /// Of these no more than one is shown at a time by itself.
    fn is_shown_with(self, other: Self) -> bool {
        let one_of = |kind| match kind {
            Self::Subtitles | Self::Captions => Self::Subtitles,
            other => other,
        };
        one_of(self) == one_of(other)
    }
}

/// A track's `mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TextTrackMode {
    Disabled,
    Hidden,
    Showing,
}

impl TextTrackMode {
    fn from_bits(bits: u8) -> Self {
        match bits {
            0 => Self::Disabled,
            1 => Self::Hidden,
            _ => Self::Showing,
        }
    }
}

/// What script said of a track that it added.
struct Added {
    kind: TextTrackKind,
    label: DomString,
    language: DomString,
}

/// `TextTrack`.
#[derive(GcObject)]
pub struct TextTrackData {
    /// Its `<track>`; the media element of one that script added.
    element: Member<Node>,
    /// None of a `<track>`'s.
    added: LocalExternal<Option<Added>>,
    /// A `TextTrackMode`.
    mode: Cell<u8>,
    /// Its mode was set since it is in its list: it isn't chosen by itself any more.
    is_configured: Cell<bool>,
    /// Its `<track>` said that it failed.
    has_failed: Cell<bool>,
    /// The `src` of its `<track>` is another one than when it failed.
    is_stale: Cell<bool>,
    /// It is to say that it failed, once its document has a window.
    is_failing: Cell<bool>,
    cues: Member<TextTrackCueList>,
    active_cues: Member<TextTrackCueList>,
}

/// `TextTrackList`.
#[derive(GcObject)]
pub struct TextTrackListData {
    /// The media element it is of.
    element: Member<Node>,
    /// What script added, in order.
    added: Member<HeapVector<EventTargetImpl>>,
    /// Its `change` is to come, once its document has a window: another one that changes
    /// meanwhile is told by it, too.
    is_change_due: Cell<bool>,
}

/// `TextTrackCueList`: there is nothing in it.
#[derive(GcObject)]
pub struct TextTrackCueList {
    wrapper: JsEdge,
}

/// What a `TrackEvent` is of.
#[derive(GcObject)]
pub struct TrackEventData {
    track: Member<EventTargetImpl>,
}

/// What a task of a text track's turned out to be ([`Cx::take_text_track_task`]).
pub enum DueTextTrackTask<'gc> {
    /// The event fires at the list, a `TrackEvent` of the track's if there is one.
    AtList(Gc<'gc, EventTargetImpl>, Option<Gc<'gc, EventTargetImpl>>),
    /// The event fires at the `<track>`.
    AtElement(NodeRef<'gc>),
}

type Target<'gc> = Gc<'gc, EventTargetImpl>;

impl<'gc> Cx<'_, 'gc> {
    pub fn is_text_track(&self, target: Target<'gc>) -> bool {
        target.text_track.get(self.gc).is_some()
    }

    pub fn is_text_track_list(&self, target: Target<'gc>) -> bool {
        target.text_track_list.get(self.gc).is_some()
    }

    fn track_data(&self, track: Target<'gc>) -> Gc<'gc, TextTrackData> {
        track.text_track.get(self.gc).expect("a TextTrack")
    }

    fn track_list_data(&self, list: Target<'gc>) -> Gc<'gc, TextTrackListData> {
        list.text_track_list.get(self.gc).expect("a TextTrackList")
    }

    fn new_text_track(
        &self,
        element: NodeRef<'gc>,
        added: Option<Added>,
        mode: TextTrackMode,
    ) -> Target<'gc> {
        let track = self.create_event_target();
        let data = self.gc.alloc_in(
            &sites::OTHER,
            TextTrackDataInit {
                element: Some(element),
                added: LocalExternal::new(added),
                mode: Cell::new(mode as u8),
                is_configured: Cell::new(false),
                has_failed: Cell::new(false),
                is_stale: Cell::new(false),
                is_failing: Cell::new(false),
                cues: None,
                active_cues: None,
            },
        );
        track.text_track.set(self.gc, Some(data));
        track
    }

    // --- A media element's ------------------------------------------------------------

    /// `textTracks` of `media`: always the same.
    pub fn text_tracks(&self, media: NodeRef<'gc>) -> Target<'gc> {
        let of_media = self.media_data_or_new(media);
        if let Some(list) = of_media.text_tracks.get(self.gc) {
            return list;
        }
        let list = self.create_event_target();
        let data = self.gc.alloc_in(
            &sites::OTHER,
            TextTrackListDataInit {
                element: Some(media),
                added: None,
                is_change_due: Cell::new(false),
            },
        );
        list.text_track_list.set(self.gc, Some(data));
        of_media.text_tracks.set(self.gc, Some(list));
        list
    }

    /// `addTextTrack()`.
    pub fn add_text_track(
        &self,
        media: NodeRef<'gc>,
        kind: TextTrackKind,
        label: DomString,
        language: DomString,
    ) -> Target<'gc> {
        let added = Added {
            kind,
            label,
            language,
        };
        let track = self.new_text_track(media, Some(added), TextTrackMode::Hidden);
        let data = self.track_list_data(self.text_tracks(media));
        let list = data.added.get(self.gc).unwrap_or_else(|| {
            let list = HeapVector::new(self.gc, 1);
            data.added.set(self.gc, Some(list));
            list
        });
        list.push(self.gc, track);
        self.queue_track_task(media, Some(track), names::event::ADDTRACK);
        track
    }

    /// What is in `list`: the `<track>`s' in tree order, then script's.
    pub fn tracks_in(&self, list: Target<'gc>) -> Vec<Target<'gc>> {
        let data = self.track_list_data(list);
        let mut tracks = Vec::new();
        let mut child = data
            .element
            .get(self.gc)
            .and_then(|media| self.first_child(media));
        while let Some(at) = child {
            if self.is_track_element(at) {
                tracks.push(self.track_of_element(at));
            }
            child = self.next_sibling(at);
        }
        if let Some(added) = data.added.get(self.gc) {
            tracks.extend((0..added.len()).filter_map(|index| added.get(self.gc, index)));
        }
        tracks
    }

    // --- `<track>` ----------------------------------------------------------------------

    pub(crate) fn is_track_element(&self, node: NodeRef<'gc>) -> bool {
        self.is_html_named(node, names::local::TRACK)
    }

    /// `track` of `element`, a `<track>`: always the same.
    pub fn track_of_element(&self, element: NodeRef<'gc>) -> Target<'gc> {
        let data = self.element_data(element);
        if let Some(track) = data.text_track.get(self.gc) {
            return track;
        }
        let track = self.new_text_track(element, None, TextTrackMode::Disabled);
        data.text_track.set(self.gc, Some(track));
        track
    }

    /// Whether `element`, a `<track>`, said that it failed: no other file is ever being
    /// loaded, or was.
    pub fn track_has_failed(&self, element: NodeRef<'gc>) -> bool {
        let track = self.track_of_element(element);
        self.track_data(track).has_failed.get()
    }

    /// `kind` of `element`, a `<track>`.
    pub fn track_element_kind(&self, element: NodeRef<'gc>) -> TextTrackKind {
        let Some(value) = self.attribute_value_by_id(element, names::local::KIND) else {
            return TextTrackKind::Subtitles;
        };
        let keyword = value.borrow().to_str().to_ascii_lowercase();
        TextTrackKind::from_keyword(&keyword).unwrap_or(TextTrackKind::Metadata)
    }

    /// `element`, a `<track>`, came into `media`'s children (`inserted`), or left them.
    pub(crate) fn track_element_moved(
        &self,
        media: NodeRef<'gc>,
        element: NodeRef<'gc>,
        inserted: bool,
    ) {
        let track = self.track_of_element(element);
        if inserted {
            self.queue_track_task(media, Some(track), names::event::ADDTRACK);
            self.queue_track_task(media, None, names::NONE);
            self.load_track(track);
        } else {
            self.track_data(track).is_configured.set(false);
            self.queue_track_task(media, Some(track), names::event::REMOVETRACK);
        }
    }

    /// `src` of `element`, if it is a `<track>`, is `new` now.
    pub(crate) fn track_source_changed(
        &self,
        element: NodeRef<'gc>,
        old: Option<&str>,
        new: Option<&str>,
    ) {
        if self.is_track_element(element) && old != new {
            let track = self.track_of_element(element);
            self.track_data(track).is_stale.set(true);
            self.load_track(track);
        }
    }

    /// `element`, a `<track>`, has another document: the old one may have had no window, or
    /// lost it, and what was to come of it with that. If not, the first to come counts.
    pub(crate) fn track_adopted(&self, element: NodeRef<'gc>) {
        let track = self.track_of_element(element);
        if self.track_data(track).is_failing.get() {
            self.queue_track_task(element, None, names::event::ERROR);
        }
    }

    /// The same of `media`, a media element.
    pub(crate) fn track_list_adopted(&self, media: NodeRef<'gc>) {
        if self.has_track_element(media) {
            self.queue_track_task(media, None, names::NONE);
        }
        let of_media = self.media_data(media);
        let list = of_media.and_then(|data| data.text_tracks.get(self.gc));
        if list.is_some_and(|list| self.track_list_data(list).is_change_due.get()) {
            self.queue_track_task(media, None, names::event::CHANGE);
        }
    }

    fn has_track_element(&self, media: NodeRef<'gc>) -> bool {
        let mut child = self.first_child(media);
        while let Some(at) = child {
            if self.is_track_element(at) {
                return true;
            }
            child = self.next_sibling(at);
        }
        false
    }

    /// HTML's "start the track processing model" for `track`: its file is wanted if it is
    /// a media element's `<track>`'s and isn't disabled, once for each `src`.
    fn load_track(&self, track: Target<'gc>) {
        let data = self.track_data(track);
        let is_known = data.has_failed.get() && !data.is_stale.get();
        if data.into_ref().added.get().is_some()
            || self.text_track_mode(track) == TextTrackMode::Disabled
            || data.is_failing.get()
            || is_known
        {
            return;
        }
        if self.media_of_track(track).is_some()
            && let Some(element) = data.element.get(self.gc)
        {
            data.is_failing.set(true);
            self.queue_track_task(element, None, names::event::ERROR);
        }
    }

    // --- `TextTrack` ----------------------------------------------------------------------

    /// The media element in whose list `track` is.
    fn media_of_track(&self, track: Target<'gc>) -> Option<NodeRef<'gc>> {
        let data = self.track_data(track);
        let element = data.element.get(self.gc)?;
        if data.into_ref().added.get().is_some() {
            return Some(element);
        }
        self.parent(element).filter(|parent| self.is_media(*parent))
    }

    /// The `<track>` that `track` is of.
    fn element_of_track(&self, track: Target<'gc>) -> Option<NodeRef<'gc>> {
        let data = self.track_data(track);
        let element = data.element.get(self.gc);
        element.filter(|_| data.into_ref().added.get().is_none())
    }

    pub fn text_track_kind(&self, track: Target<'gc>) -> TextTrackKind {
        match (
            self.track_data(track).into_ref().added.get(),
            self.element_of_track(track),
        ) {
            (Some(added), _) => added.kind,
            (None, Some(element)) => self.track_element_kind(element),
            (None, None) => TextTrackKind::Subtitles,
        }
    }

    /// `label`; empty if there is none.
    pub fn text_track_label(&self, track: Target<'gc>) -> DomString {
        match self.track_data(track).into_ref().added.get() {
            Some(added) => added.label.clone(),
            None => self.of_track_element(track, names::local::LABEL),
        }
    }

    /// `language`; empty if there is none.
    pub fn text_track_language(&self, track: Target<'gc>) -> DomString {
        match self.track_data(track).into_ref().added.get() {
            Some(added) => added.language.clone(),
            None => self.of_track_element(track, names::local::SRCLANG),
        }
    }

    /// `id`: the `<track>`'s; empty if there is none.
    pub fn text_track_id(&self, track: Target<'gc>) -> DomString {
        self.of_track_element(track, names::ID)
    }

    fn of_track_element(&self, track: Target<'gc>, attribute: NameId) -> DomString {
        self.element_of_track(track)
            .and_then(|element| self.attribute_value_by_id(element, attribute))
            .map_or_else(|| DomString::new(""), |value| value.to_owned())
    }

    pub fn text_track_mode(&self, track: Target<'gc>) -> TextTrackMode {
        TextTrackMode::from_bits(self.track_data(track).mode.get())
    }

    /// `mode` set, by script or as it is chosen by itself.
    pub fn set_text_track_mode(&self, track: Target<'gc>, mode: TextTrackMode) {
        let data = self.track_data(track);
        if data.mode.replace(mode as u8) == mode as u8 {
            return;
        }
        data.is_configured.set(true);
        if let Some(media) = self.media_of_track(track) {
            let list = self.track_list_data(self.text_tracks(media));
            if !list.is_change_due.replace(true) {
                self.queue_track_task(media, None, names::event::CHANGE);
            }
        }
        self.load_track(track);
    }

    /// `cues`, or `activeCues` (`active`): none while it is disabled, else always the same.
    pub fn text_track_cues(
        &self,
        track: Target<'gc>,
        active: bool,
    ) -> Option<Gc<'gc, TextTrackCueList>> {
        let data = self.track_data(track).into_ref();
        if self.text_track_mode(track) == TextTrackMode::Disabled {
            return None;
        }
        let cues = if active {
            &data.active_cues
        } else {
            &data.cues
        };
        Some(cues.get(self.gc).unwrap_or_else(|| {
            let list = self
                .gc
                .alloc_in(&sites::OTHER, TextTrackCueListInit { wrapper: () });
            cues.set(self.gc, Some(list));
            list
        }))
    }

    pub(crate) fn cue_list_wrapper_edge(&self, cues: Gc<'gc, TextTrackCueList>) -> &'gc JsEdge {
        &cues.into_ref().wrapper
    }

    // --- Chosen by itself -----------------------------------------------------------------

    /// HTML's "honor user preferences for automatic text track selection": there are none,
    /// so what the page says is the default. Each `<track>` is chosen no more than once, as
    /// in Blink and WebKit, so that one that comes later still may be (HTML has it for each
    /// media element, whatever comes later). Chapters are shown as in all three engines,
    /// where HTML has them hidden.
    ///
    /// The parser may be in the middle of `media`: the first default in tree order is the
    /// one that is shown, so it is the same one however many of them are there yet. (HTML
    /// waits for the parser, as a preference may be for any of them, and Blink then chooses
    /// at the end tag; this is always a task, as in Gecko.)
    fn choose_tracks(&self, media: NodeRef<'gc>) {
        // The list isn't made for that: most have no track.
        if !self.has_track_element(media) {
            return;
        }
        let tracks = self.tracks_in(self.text_tracks(media));
        for track in &tracks {
            let is_default = self.element_of_track(*track).is_some_and(|element| {
                let default = self.attribute_value_by_id(element, names::local::DEFAULT);
                default.is_some()
            });
            if !is_default || self.track_data(*track).is_configured.get() {
                continue;
            }
            let kind = self.text_track_kind(*track);
            if kind == TextTrackKind::Metadata {
                self.set_text_track_mode(*track, TextTrackMode::Hidden);
            } else if !tracks.iter().any(|other| {
                self.text_track_mode(*other) == TextTrackMode::Showing
                    && self.text_track_kind(*other).is_shown_with(kind)
            }) {
                self.set_text_track_mode(*track, TextTrackMode::Showing);
            }
        }
    }

    // --- Tasks --------------------------------------------------------------------------

    /// `event` is to fire at the list of `element`, or at it if it is a `<track>`; what is
    /// used is to be chosen if it is none. Nothing comes of it where no window is.
    fn queue_track_task(&self, element: NodeRef<'gc>, track: Option<Target<'gc>>, event: NameId) {
        if let Some(window) = self.window_of(self.document_of(element)) {
            self.push_text_track_task(window, element, track, event);
        }
    }

    /// What the task with `event` of `element`'s is, now that it runs. None if there is
    /// nothing more to do.
    pub fn take_text_track_task(
        &self,
        element: NodeRef<'gc>,
        track: Option<Target<'gc>>,
        event: NameId,
    ) -> Option<DueTextTrackTask<'gc>> {
        if event == names::NONE {
            self.choose_tracks(element);
            return None;
        }
        if event == names::event::ERROR {
            let data = self.track_data(self.track_of_element(element));
            if !data.is_failing.replace(false) {
                return None;
            }
            data.is_stale.set(false);
            data.has_failed.set(true);
            return Some(DueTextTrackTask::AtElement(element));
        }
        let list = self.text_tracks(element);
        if event == names::event::CHANGE && !self.track_list_data(list).is_change_due.replace(false)
        {
            return None;
        }
        Some(DueTextTrackTask::AtList(list, track))
    }

    // --- `TrackEvent` ----------------------------------------------------------------------

    pub fn set_track_event_data(&self, event: Gc<'gc, Event>, track: Option<Target<'gc>>) {
        let data = self
            .gc
            .alloc_in(&sites::OTHER, TrackEventDataInit { track });
        event.data.set(self.gc, Some(data.erase()));
    }

    /// `track` of `event`, if it is a `TrackEvent`.
    pub fn track_event_data(&self, event: Gc<'gc, Event>) -> Option<Option<Target<'gc>>> {
        let data = event.data.get(self.gc)?.downcast::<TrackEventData>()?;
        Some(data.track.get(self.gc))
    }
}
