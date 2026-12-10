//! CSS Font Loading Level 3 GC objects and JS-visible state (`FontFace`,
//! `FontFaceSetData`, and `FontFaceSetLoadEventData`; Blink's
//! `core/css/font_face.h`, `font_face_set_document.h`, and
//! `font_face_set_load_event.h`).
//!
//! Decoded font bytes and resource caching stay outside the GC heap in the
//! renderer's `WebFontStore` so `dom` remains independent of `text`.

use std::cell::{Cell, RefCell};

use css::{FontFaceRule, UrlContext};
use elise::{Gc, GcObject, HeapVector, JsEdge, LocalExternal, Member};

use crate::{Cx, Event, EventTargetImpl, Node, NodeRef, Window, sites};

/// How a [`FontFace`] obtains its font data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontFaceSourceKind {
    CssString,
    Binary,
    CssConnected,
}

impl FontFaceSourceKind {
    fn to_u8(self) -> u8 {
        match self {
            Self::CssString => 0,
            Self::Binary => 1,
            Self::CssConnected => 2,
        }
    }

    fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Binary,
            2 => Self::CssConnected,
            _ => Self::CssString,
        }
    }
}

/// CSS Font Loading 3 `FontFaceLoadStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontFaceLoadStatus {
    Unloaded,
    Loading,
    Loaded,
    Error,
}

impl FontFaceLoadStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unloaded => "unloaded",
            Self::Loading => "loading",
            Self::Loaded => "loaded",
            Self::Error => "error",
        }
    }

    fn to_u8(self) -> u8 {
        match self {
            Self::Unloaded => 0,
            Self::Loading => 1,
            Self::Loaded => 2,
            Self::Error => 3,
        }
    }

    fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Loading,
            2 => Self::Loaded,
            3 => Self::Error,
            _ => Self::Unloaded,
        }
    }
}

/// `DOMException` name with which a failed [`FontFace`]'s `loaded` promise rejects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontFaceErrorKind {
    SyntaxError,
    NetworkError,
}

fn encode_error_kind(kind: Option<FontFaceErrorKind>) -> u8 {
    match kind {
        None => 0,
        Some(FontFaceErrorKind::SyntaxError) => 1,
        Some(FontFaceErrorKind::NetworkError) => 2,
    }
}

fn decode_error_kind(raw: u8) -> Option<FontFaceErrorKind> {
    match raw {
        1 => Some(FontFaceErrorKind::SyntaxError),
        2 => Some(FontFaceErrorKind::NetworkError),
        _ => None,
    }
}

/// CSS Font Loading 3 `FontFaceSetLoadStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontFaceSetLoadStatus {
    Loading,
    Loaded,
}

impl FontFaceSetLoadStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Loaded => "loaded",
        }
    }

    fn to_u8(self) -> u8 {
        match self {
            Self::Loading => 0,
            Self::Loaded => 1,
        }
    }

    fn from_u8(raw: u8) -> Self {
        match raw {
            0 => Self::Loading,
            _ => Self::Loaded,
        }
    }
}

/// Transition observed when recomputing a [`FontFaceSetData`]'s loading status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontFaceSetTransition {
    Unchanged,
    BecameLoading,
    BecameLoaded,
}

/// Outcome of calling `FontFaceSet.prototype.add(font)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontFaceAddOutcome {
    Added(FontFaceSetTransition),
    AlreadyPresent,
    CrossDocumentCssConnected,
}

/// Descriptor strings passed to `new FontFace(family, source, descriptors)`.
#[derive(Debug, Clone, Copy)]
pub struct FontFaceDescriptorsInput<'a> {
    pub style: &'a str,
    pub weight: &'a str,
    pub stretch: &'a str,
    pub unicode_range: &'a str,
    pub display: &'a str,
}

/// Source passed to `new FontFace(family, source, descriptors)`.
#[derive(Debug, Clone)]
pub enum FontFaceSourceInput<'a> {
    CssString(&'a str),
    Binary(Vec<u8>),
}

/// CSS Font Loading 3 `FontFace` (Blink's `blink::FontFace`).
#[derive(GcObject)]
pub struct FontFace {
    document: Member<Node>,
    rule: LocalExternal<RefCell<FontFaceRule>>,
    source_kind: Cell<u8>,
    pending_binary: LocalExternal<RefCell<Option<Vec<u8>>>>,
    css_connected: Cell<bool>,
    /// True when constructor grammar parsing failed, so unset descriptors
    /// serialize to the empty string per CSS Font Loading 3 § 2.2 step 5.
    descriptors_empty_on_error: Cell<bool>,
    status: Cell<u8>,
    rejection: Cell<u8>,
    loaded_promise: JsEdge,
    wrapper: JsEdge,
}

/// Backing payload attached to `EventTargetImpl::font_face_set` for
/// `document.fonts` (Blink's `blink::FontFaceSetDocument`).
#[derive(GcObject)]
pub struct FontFaceSetData {
    document: Member<Node>,
    css_connected: Member<HeapVector<FontFace>>,
    script_added: Member<HeapVector<FontFace>>,
    status: Cell<u8>,
    /// Incremented on every `Loaded -> Loading` transition so the JS layer
    /// discards a previously resolved `ready` promise and exposes a fresh one.
    ready_generation: Cell<u64>,
    ready_promise_generation: Cell<u64>,
    ready_promise: JsEdge,
}

/// Payload stored in `Event::data` for `FontFaceSetLoadEvent` (Blink's
/// `blink::FontFaceSetLoadEvent`).
#[derive(GcObject)]
pub struct FontFaceSetLoadEventData {
    fontfaces: Member<HeapVector<FontFace>>,
}

fn contains_face<'gc>(
    cx: &Cx<'_, 'gc>,
    list: Option<Gc<'gc, HeapVector<FontFace>>>,
    target: Gc<'gc, FontFace>,
) -> bool {
    let Some(list) = list else {
        return false;
    };
    for i in 0..list.len() {
        if let Some(item) = list.get(cx.gc, i)
            && Gc::ptr_eq(item, target)
        {
            return true;
        }
    }
    false
}

fn has_loading_face<'gc>(cx: &Cx<'_, 'gc>, list: Option<Gc<'gc, HeapVector<FontFace>>>) -> bool {
    let Some(list) = list else {
        return false;
    };
    for i in 0..list.len() {
        if let Some(item) = list.get(cx.gc, i)
            && FontFaceLoadStatus::from_u8(item.status.get()) == FontFaceLoadStatus::Loading
        {
            return true;
        }
    }
    false
}

struct NewFontFace<'gc> {
    document: NodeRef<'gc>,
    rule: FontFaceRule,
    source_kind: FontFaceSourceKind,
    pending_binary: Option<Vec<u8>>,
    css_connected: bool,
    descriptors_empty_on_error: bool,
    status: FontFaceLoadStatus,
    rejection: Option<FontFaceErrorKind>,
}

impl<'gc> Cx<'_, 'gc> {
    fn alloc_font_face(&self, init: NewFontFace<'gc>) -> Gc<'gc, FontFace> {
        self.gc.alloc_in(
            &sites::OTHER,
            FontFaceInit {
                document: Some(init.document),
                rule: LocalExternal::new(RefCell::new(init.rule)),
                source_kind: Cell::new(init.source_kind.to_u8()),
                pending_binary: LocalExternal::new(RefCell::new(init.pending_binary)),
                css_connected: Cell::new(init.css_connected),
                descriptors_empty_on_error: Cell::new(init.descriptors_empty_on_error),
                status: Cell::new(init.status.to_u8()),
                rejection: Cell::new(encode_error_kind(init.rejection)),
                loaded_promise: (),
                wrapper: (),
            },
        )
    }

    /// Constructs a script-created `FontFace` (CSS Font Loading 3 § 2.2).
    ///
    /// Invalid `family`, string `src`, or descriptor grammar does not report an
    /// exception; the returned `FontFace` starts in `"error"` with empty
    /// descriptors and a pending `SyntaxError` rejection for `loaded`. Valid
    /// binary sources capture their byte snapshot and start in `"loading"`.
    pub fn create_font_face(
        &self,
        document: NodeRef<'gc>,
        family: &str,
        source: FontFaceSourceInput<'_>,
        descriptors: FontFaceDescriptorsInput<'_>,
        base: impl FnOnce() -> Option<UrlContext>,
    ) -> Gc<'gc, FontFace> {
        let mut rule = FontFaceRule::default();
        let (source_kind, pending_binary, src_ok) = match source {
            FontFaceSourceInput::CssString(src) => (
                FontFaceSourceKind::CssString,
                None,
                rule.parse_and_set_descriptor("src", src, base).is_some(),
            ),
            FontFaceSourceInput::Binary(bytes) => (FontFaceSourceKind::Binary, Some(bytes), true),
        };
        let valid = src_ok
            && rule
                .parse_and_set_descriptor("font-family", family, || None)
                .is_some()
            && rule
                .parse_and_set_descriptor("font-style", descriptors.style, || None)
                .is_some()
            && rule
                .parse_and_set_descriptor("font-weight", descriptors.weight, || None)
                .is_some()
            && rule
                .parse_and_set_descriptor("font-stretch", descriptors.stretch, || None)
                .is_some()
            && rule
                .parse_and_set_descriptor("unicode-range", descriptors.unicode_range, || None)
                .is_some()
            && rule
                .parse_and_set_descriptor("font-display", descriptors.display, || None)
                .is_some();
        if !valid {
            return self.alloc_font_face(NewFontFace {
                document,
                rule: FontFaceRule::default(),
                source_kind,
                pending_binary: None,
                css_connected: false,
                descriptors_empty_on_error: true,
                status: FontFaceLoadStatus::Error,
                rejection: Some(FontFaceErrorKind::SyntaxError),
            });
        }
        let initial_status = match source_kind {
            FontFaceSourceKind::Binary => FontFaceLoadStatus::Loading,
            FontFaceSourceKind::CssString | FontFaceSourceKind::CssConnected => {
                FontFaceLoadStatus::Unloaded
            }
        };
        self.alloc_font_face(NewFontFace {
            document,
            rule,
            source_kind,
            pending_binary,
            css_connected: false,
            descriptors_empty_on_error: false,
            status: initial_status,
            rejection: None,
        })
    }

    /// Constructs a CSS-connected `FontFace` mirroring an active `@font-face`
    /// rule of `document`.
    pub fn create_css_connected_font_face(
        &self,
        document: NodeRef<'gc>,
        rule: FontFaceRule,
        status: FontFaceLoadStatus,
        rejection: Option<FontFaceErrorKind>,
    ) -> Gc<'gc, FontFace> {
        self.alloc_font_face(NewFontFace {
            document,
            rule,
            source_kind: FontFaceSourceKind::CssConnected,
            pending_binary: None,
            css_connected: true,
            descriptors_empty_on_error: false,
            status,
            rejection,
        })
    }

    /// Returns the serialized value of `name` on `face` (applying CSS Font
    /// Loading 3 initial values unless construction grammar parsing failed).
    pub fn font_face_descriptor(&self, face: Gc<'gc, FontFace>, name: &str) -> String {
        let rule = face.into_ref().rule.borrow();
        if name == "font-family" {
            return rule.family.as_deref().unwrap_or("").to_owned();
        }
        let value = rule.descriptor_value(name);
        if !value.is_empty() || face.descriptors_empty_on_error.get() {
            return value;
        }
        match name {
            "font-style" | "font-weight" | "font-stretch" => "normal".to_owned(),
            "unicode-range" => "U+0-10FFFF".to_owned(),
            "font-display" => "auto".to_owned(),
            _ => String::new(),
        }
    }

    /// Strictly parses and updates descriptor `name` on `face`. Returns
    /// `Some(changed)` when syntactically valid, or `None` when invalid.
    pub fn set_font_face_descriptor(
        &self,
        face: Gc<'gc, FontFace>,
        name: &str,
        value: &str,
    ) -> Option<bool> {
        face.into_ref()
            .rule
            .borrow_mut()
            .parse_and_set_descriptor(name, value, || None)
    }

    pub fn font_face_document(&self, face: Gc<'gc, FontFace>) -> NodeRef<'gc> {
        face.document.get(self.gc).expect("a FontFace's document")
    }

    pub fn font_face_source_kind(&self, face: Gc<'gc, FontFace>) -> FontFaceSourceKind {
        FontFaceSourceKind::from_u8(face.source_kind.get())
    }

    pub fn font_face_is_css_connected(&self, face: Gc<'gc, FontFace>) -> bool {
        face.css_connected.get()
    }

    pub fn font_face_status(&self, face: Gc<'gc, FontFace>) -> FontFaceLoadStatus {
        FontFaceLoadStatus::from_u8(face.status.get())
    }

    pub fn font_face_rejection(&self, face: Gc<'gc, FontFace>) -> Option<FontFaceErrorKind> {
        decode_error_kind(face.rejection.get())
    }

    pub fn font_face_rule(&self, face: Gc<'gc, FontFace>) -> FontFaceRule {
        face.into_ref().rule.borrow().clone()
    }

    /// Takes the copied binary payload captured during `new FontFace(family, buffer)`.
    pub fn take_font_face_pending_binary(&self, face: Gc<'gc, FontFace>) -> Option<Vec<u8>> {
        face.into_ref().pending_binary.borrow_mut().take()
    }

    /// Transitions an `Unloaded` `FontFace` to `Loading` for `face.load()` and
    /// refreshes its owning document's `FontFaceSet` if connected there.
    /// Returns `(started, affected_set, transition)`.
    pub fn begin_font_face_load(
        &self,
        face: Gc<'gc, FontFace>,
    ) -> (
        bool,
        Option<Gc<'gc, EventTargetImpl>>,
        FontFaceSetTransition,
    ) {
        if FontFaceLoadStatus::from_u8(face.status.get()) != FontFaceLoadStatus::Unloaded {
            return (false, None, FontFaceSetTransition::Unchanged);
        }
        face.status.set(FontFaceLoadStatus::Loading.to_u8());
        let document = self.font_face_document(face);
        let Some(set) = self.existing_document_font_face_set(document) else {
            return (true, None, FontFaceSetTransition::Unchanged);
        };
        if !self.font_face_set_has(set, face) {
            return (true, None, FontFaceSetTransition::Unchanged);
        }
        let transition = self.sync_font_face_set_loading_state(set);
        (true, Some(set), transition)
    }

    /// Updates `face`'s load status (and optional rejection error kind).
    pub fn set_font_face_status(
        &self,
        face: Gc<'gc, FontFace>,
        status: FontFaceLoadStatus,
        rejection: Option<FontFaceErrorKind>,
    ) {
        face.status.set(status.to_u8());
        face.rejection.set(encode_error_kind(rejection));
    }

    pub fn font_face_loaded_promise_edge(&self, face: Gc<'gc, FontFace>) -> &'gc JsEdge {
        &face.into_ref().loaded_promise
    }

    pub(crate) fn font_face_wrapper_edge(&self, face: Gc<'gc, FontFace>) -> &'gc JsEdge {
        &face.into_ref().wrapper
    }

    /// Returns `document`'s `FontFaceSet` without allocating it.
    pub fn existing_document_font_face_set(
        &self,
        document: NodeRef<'gc>,
    ) -> Option<Gc<'gc, EventTargetImpl>> {
        self.document_data(document)?.font_face_set.get(self.gc)
    }

    /// Returns `document`'s lazily allocated `FontFaceSet` (`document.fonts`).
    pub fn document_font_face_set(&self, document: NodeRef<'gc>) -> Gc<'gc, EventTargetImpl> {
        let doc_data = self.ensure_document_data(document).into_ref();
        if let Some(existing) = doc_data.font_face_set.get(self.gc) {
            return existing;
        }
        let target = self.create_event_target();
        let data = self.gc.alloc_in(
            &sites::OTHER,
            FontFaceSetDataInit {
                document: Some(document),
                css_connected: None,
                script_added: None,
                status: Cell::new(FontFaceSetLoadStatus::Loaded.to_u8()),
                ready_generation: Cell::new(0),
                ready_promise_generation: Cell::new(0),
                ready_promise: (),
            },
        );
        target.font_face_set.set(self.gc, Some(data));
        doc_data.font_face_set.set(self.gc, Some(target));
        target
    }

    pub fn is_font_face_set(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        target.font_face_set.get(self.gc).is_some()
    }

    pub(crate) fn font_face_set_window(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, Window>> {
        let document = target.font_face_set.get(self.gc)?.document.get(self.gc)?;
        self.window_of(document)
    }

    fn font_face_set_data(&self, target: Gc<'gc, EventTargetImpl>) -> Gc<'gc, FontFaceSetData> {
        target
            .font_face_set
            .get(self.gc)
            .expect("a FontFaceSet's data")
    }

    fn ensure_script_added(&self, data: Gc<'gc, FontFaceSetData>) -> Gc<'gc, HeapVector<FontFace>> {
        if let Some(list) = data.script_added.get(self.gc) {
            return list;
        }
        let list = HeapVector::new(self.gc, 4);
        data.script_added.set(self.gc, Some(list));
        list
    }

    /// Replaces the ordered CSS-connected entries of `set` and updates its
    /// loading state. Faces removed from the CSS-connected list are marked
    /// disconnected while keeping their `status` and descriptors intact.
    pub fn set_css_connected_font_faces(
        &self,
        set: Gc<'gc, EventTargetImpl>,
        faces: &[Gc<'gc, FontFace>],
    ) -> FontFaceSetTransition {
        let data = self.font_face_set_data(set);
        if let Some(previous) = data.css_connected.get(self.gc) {
            for i in 0..previous.len() {
                if let Some(old) = previous.get(self.gc, i)
                    && !faces.iter().any(|&next| Gc::ptr_eq(old, next))
                {
                    old.css_connected.set(false);
                }
            }
        }
        if faces.is_empty() {
            if let Some(list) = data.css_connected.get(self.gc) {
                list.clear(self.gc);
            }
        } else {
            let list = match data.css_connected.get(self.gc) {
                Some(list) => {
                    list.clear(self.gc);
                    list
                }
                None => {
                    let list = HeapVector::new(self.gc, faces.len());
                    data.css_connected.set(self.gc, Some(list));
                    list
                }
            };
            for &face in faces {
                face.css_connected.set(true);
                list.push(self.gc, face);
            }
        }
        self.sync_font_face_set_loading_state(set)
    }

    /// Total number of CSS-connected plus script-added faces in `set`.
    pub fn font_face_set_size(&self, set: Gc<'gc, EventTargetImpl>) -> u32 {
        let data = self.font_face_set_data(set);
        let css_len = data
            .css_connected
            .get(self.gc)
            .as_deref()
            .map_or(0, HeapVector::len);
        let script_len = data
            .script_added
            .get(self.gc)
            .as_deref()
            .map_or(0, HeapVector::len);
        u32::try_from(css_len.saturating_add(script_len)).unwrap_or(u32::MAX)
    }

    /// Whether `face` is currently present in `set` (either CSS-connected or
    /// script-added).
    pub fn font_face_set_has(
        &self,
        set: Gc<'gc, EventTargetImpl>,
        face: Gc<'gc, FontFace>,
    ) -> bool {
        let data = self.font_face_set_data(set);
        contains_face(self, data.css_connected.get(self.gc), face)
            || contains_face(self, data.script_added.get(self.gc), face)
    }

    /// Returns the face at `index` in iteration order (CSS-connected in rule
    /// order followed by script-added in insertion order), or `None` past end.
    pub fn font_face_set_item(
        &self,
        set: Gc<'gc, EventTargetImpl>,
        index: u32,
    ) -> Option<Gc<'gc, FontFace>> {
        let idx = usize::try_from(index).ok()?;
        let data = self.font_face_set_data(set);
        let css = data.css_connected.get(self.gc);
        let css_len = css.as_deref().map_or(0, HeapVector::len);
        if idx < css_len {
            return css?.get(self.gc, idx);
        }
        let script_idx = idx.checked_sub(css_len)?;
        data.script_added.get(self.gc)?.get(self.gc, script_idx)
    }

    /// Implements `FontFaceSet.prototype.add(font)` (CSS Font Loading 3 § 4.2).
    pub fn font_face_set_add(
        &self,
        set: Gc<'gc, EventTargetImpl>,
        face: Gc<'gc, FontFace>,
    ) -> FontFaceAddOutcome {
        let data = self.font_face_set_data(set);
        if self.font_face_set_has(set, face) {
            return FontFaceAddOutcome::AlreadyPresent;
        }
        if face.css_connected.get() {
            return FontFaceAddOutcome::CrossDocumentCssConnected;
        }
        self.ensure_script_added(data).push(self.gc, face);
        FontFaceAddOutcome::Added(self.sync_font_face_set_loading_state(set))
    }

    /// Implements `FontFaceSet.prototype.delete(font)` (CSS Font Loading 3
    /// § 4.2). CSS-connected entries cannot be removed and yield `false`.
    pub fn font_face_set_delete(
        &self,
        set: Gc<'gc, EventTargetImpl>,
        face: Gc<'gc, FontFace>,
    ) -> (bool, FontFaceSetTransition) {
        if face.css_connected.get() {
            return (false, FontFaceSetTransition::Unchanged);
        }
        let data = self.font_face_set_data(set);
        let Some(list) = data.script_added.get(self.gc) else {
            return (false, FontFaceSetTransition::Unchanged);
        };
        let len = list.len();
        let mut kept = Vec::with_capacity(len);
        let mut removed = false;
        for i in 0..len {
            if let Some(item) = list.get(self.gc, i) {
                if Gc::ptr_eq(item, face) {
                    removed = true;
                } else {
                    kept.push(item);
                }
            }
        }
        if !removed {
            return (false, FontFaceSetTransition::Unchanged);
        }
        list.clear(self.gc);
        for item in kept {
            list.push(self.gc, item);
        }
        (true, self.sync_font_face_set_loading_state(set))
    }

    /// Implements `FontFaceSet.prototype.clear()` (CSS Font Loading 3 § 4.2),
    /// removing only script-added entries and leaving CSS-connected ones intact.
    pub fn font_face_set_clear(&self, set: Gc<'gc, EventTargetImpl>) -> FontFaceSetTransition {
        let data = self.font_face_set_data(set);
        if let Some(list) = data.script_added.get(self.gc) {
            list.clear(self.gc);
        }
        self.sync_font_face_set_loading_state(set)
    }

    /// Recomputes `set`'s `status` from whether any member face is currently
    /// `Loading`, incrementing `ready_generation` on `Loaded -> Loading`.
    pub fn sync_font_face_set_loading_state(
        &self,
        set: Gc<'gc, EventTargetImpl>,
    ) -> FontFaceSetTransition {
        let data = self.font_face_set_data(set);
        let any_loading = has_loading_face(self, data.css_connected.get(self.gc))
            || has_loading_face(self, data.script_added.get(self.gc));
        match (
            FontFaceSetLoadStatus::from_u8(data.status.get()),
            any_loading,
        ) {
            (FontFaceSetLoadStatus::Loaded, true) => {
                data.status.set(FontFaceSetLoadStatus::Loading.to_u8());
                data.ready_generation
                    .set(data.ready_generation.get().saturating_add(1));
                FontFaceSetTransition::BecameLoading
            }
            (FontFaceSetLoadStatus::Loading, false) => {
                data.status.set(FontFaceSetLoadStatus::Loaded.to_u8());
                FontFaceSetTransition::BecameLoaded
            }
            _ => FontFaceSetTransition::Unchanged,
        }
    }

    pub fn font_face_set_status(&self, set: Gc<'gc, EventTargetImpl>) -> FontFaceSetLoadStatus {
        FontFaceSetLoadStatus::from_u8(self.font_face_set_data(set).status.get())
    }

    pub fn font_face_set_ready_generation(&self, set: Gc<'gc, EventTargetImpl>) -> u64 {
        self.font_face_set_data(set).ready_generation.get()
    }

    pub fn font_face_set_ready_promise_generation(&self, set: Gc<'gc, EventTargetImpl>) -> u64 {
        self.font_face_set_data(set).ready_promise_generation.get()
    }

    pub fn set_font_face_set_ready_promise_generation(
        &self,
        set: Gc<'gc, EventTargetImpl>,
        generation: u64,
    ) {
        self.font_face_set_data(set)
            .ready_promise_generation
            .set(generation);
    }

    pub fn font_face_set_ready_promise_edge(&self, set: Gc<'gc, EventTargetImpl>) -> &'gc JsEdge {
        &self.font_face_set_data(set).into_ref().ready_promise
    }

    /// Attaches `FontFaceSetLoadEvent` payload (`fontfaces`) to `event`.
    pub fn set_font_face_set_load_event_data(
        &self,
        event: Gc<'gc, Event>,
        faces: &[Gc<'gc, FontFace>],
    ) {
        let list = if faces.is_empty() {
            None
        } else {
            let vec = HeapVector::new(self.gc, faces.len());
            for &face in faces {
                vec.push(self.gc, face);
            }
            Some(vec)
        };
        let data = self.gc.alloc_in(
            &sites::OTHER,
            FontFaceSetLoadEventDataInit { fontfaces: list },
        );
        event.data.set(self.gc, Some(data.erase()));
    }

    /// Returns `event`'s `fontfaces` slice as a `Vec` if it is a
    /// `FontFaceSetLoadEvent`.
    pub fn font_face_set_load_event_faces(
        &self,
        event: Gc<'gc, Event>,
    ) -> Option<Vec<Gc<'gc, FontFace>>> {
        let data = event
            .data
            .get(self.gc)?
            .downcast::<FontFaceSetLoadEventData>()?;
        let Some(list) = data.fontfaces.get(self.gc) else {
            return Some(Vec::new());
        };
        let mut out = Vec::with_capacity(list.len());
        for i in 0..list.len() {
            if let Some(face) = list.get(self.gc, i) {
                out.push(face);
            }
        }
        Some(out)
    }
}
