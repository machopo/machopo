//! Per-renderer `@font-face` resource deduplication cache, per-document face
//! lifecycle state, and `font-display` timeout tracking (Blink's
//! `CSSFontSelector`, `RemoteFontFaceSource`, and font entries in
//! `MemoryCache`).
//!
//! Shared across main-thread frames via `Rc<RefCell<WebFontStore>>` (single
//! thread only; never borrowed while layout or shaping executes — only at
//! rule-sync, pending-activation, response, timer, and unload boundaries).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::num::NonZeroU64;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base::SequenceNumber;
use css::{FontDisplay, FontFaceRule, FontFaceSource, FontFaceStyle};
use dom::{NodeId, NodeIdHashMap, NodeIdHashSet};
use protocol::LocalFrameToken;
use site::ReferrerPolicy;
use text::{
    AuthorFontDisplayPeriod, AuthorFontFace, AuthorFontState, AuthorFontStyle, AuthorUnicodeRange,
    Blob, DocumentFontSet,
};

/// Chromium's short font-display timeout (`RemoteFontFaceSource`, 100 ms).
pub(crate) const FONT_DISPLAY_SHORT_LIMIT: Duration = Duration::from_millis(100);
/// Chromium's long font-display timeout (`RemoteFontFaceSource`, 3000 ms).
pub(crate) const FONT_DISPLAY_LONG_LIMIT: Duration = Duration::from_millis(3000);

/// Timeout bucket elapsed since a remote `@font-face` began loading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum LoadLimitState {
    UnderLimit,
    ShortExceeded,
    LongExceeded,
}

/// Maps `(font-display, limit)` to the rendering period used during loading,
/// matching Chromium's desktop default (`auto` behaves like `block`).
pub(crate) fn display_period_for(
    display: FontDisplay,
    limit: LoadLimitState,
) -> AuthorFontDisplayPeriod {
    match display {
        FontDisplay::Auto | FontDisplay::Block => match limit {
            LoadLimitState::UnderLimit | LoadLimitState::ShortExceeded => {
                AuthorFontDisplayPeriod::Block
            }
            LoadLimitState::LongExceeded => AuthorFontDisplayPeriod::Swap,
        },
        FontDisplay::Swap => AuthorFontDisplayPeriod::Swap,
        FontDisplay::Fallback => match limit {
            LoadLimitState::UnderLimit => AuthorFontDisplayPeriod::Block,
            LoadLimitState::ShortExceeded => AuthorFontDisplayPeriod::Swap,
            LoadLimitState::LongExceeded => AuthorFontDisplayPeriod::Failure,
        },
        FontDisplay::Optional => match limit {
            LoadLimitState::UnderLimit => AuthorFontDisplayPeriod::Block,
            LoadLimitState::ShortExceeded | LoadLimitState::LongExceeded => {
                AuthorFontDisplayPeriod::Failure
            }
        },
    }
}

/// Returns the next `(target_limit, offset_from_load_start)` deadline that
/// changes rendering behavior for `display`, or `None` when no further timer
/// is required.
pub(crate) fn next_limit_transition(
    display: FontDisplay,
    limit: LoadLimitState,
    short_limit: Duration,
    long_limit: Duration,
) -> Option<(LoadLimitState, Duration)> {
    match display {
        FontDisplay::Auto | FontDisplay::Block => match limit {
            LoadLimitState::UnderLimit | LoadLimitState::ShortExceeded => {
                Some((LoadLimitState::LongExceeded, long_limit))
            }
            LoadLimitState::LongExceeded => None,
        },
        FontDisplay::Swap => None,
        FontDisplay::Fallback => match limit {
            LoadLimitState::UnderLimit => Some((LoadLimitState::ShortExceeded, short_limit)),
            LoadLimitState::ShortExceeded => Some((LoadLimitState::LongExceeded, long_limit)),
            LoadLimitState::LongExceeded => None,
        },
        FontDisplay::Optional => match limit {
            LoadLimitState::UnderLimit => Some((LoadLimitState::ShortExceeded, short_limit)),
            LoadLimitState::ShortExceeded | LoadLimitState::LongExceeded => None,
        },
    }
}

/// Origin partition of [`FontCacheKey`], mirroring `dom::ImageOriginKey`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum FontOriginKey {
    Tuple(String),
    Opaque(NodeId),
}

/// Derives the per-renderer font cache origin key for `document`.
pub(crate) fn origin_key_for<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    document: dom::NodeRef<'gc>,
) -> FontOriginKey {
    match cx.document_origin(document) {
        Some(origin) if origin.is_tuple() => FontOriginKey::Tuple(origin.ascii_serialization()),
        _ => FontOriginKey::Opaque(cx.node_id(document)),
    }
}

/// Per-renderer deduplication key for fetched web font binaries.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct FontCacheKey {
    pub(crate) url: String,
    pub(crate) origin: FontOriginKey,
}

/// A remote font fetch waiting to be dispatched to the browser process.
#[derive(Debug, Clone)]
pub(crate) struct QueuedFontFetch {
    pub(crate) document: NodeId,
    pub(crate) key: FontCacheKey,
    pub(crate) referrer: Option<String>,
    pub(crate) referrer_policy: ReferrerPolicy,
}

/// A delayed `font-display` transition waiting to be posted to the scheduler.
#[derive(Debug, Clone, Copy)]
pub(crate) struct QueuedFontTimer {
    pub(crate) document: NodeId,
    pub(crate) face_id: u64,
    pub(crate) limit: LoadLimitState,
    pub(crate) at: Instant,
}

/// An orphaned remote fetch to cancel because no document references it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OrphanFontFetch {
    pub(crate) local_root: LocalFrameToken,
    pub(crate) request_id: u64,
}

/// Result of activating newly matched `Unloaded` faces during layout or canvas
/// text shaping.
#[derive(Debug, Default)]
pub(crate) struct ActivationOutcome {
    /// True when at least one face settled synchronously (via `local()`, a
    /// cached decoded `Blob`, or exhausting invalid/unsupported candidates),
    /// warranting an immediate re-layout.
    pub(crate) sync_resolved: bool,
    /// True when the document's `DocumentFontSet` snapshot changed.
    pub(crate) snapshot_changed: bool,
}

/// Side effects of a fetch failure, background decode, or `font-display` timer.
#[derive(Debug, Default)]
pub(crate) struct WebFontUpdate {
    /// Documents whose `DocumentFontSet` snapshot changed and must rebuild text
    /// layout and repaint.
    pub(crate) affected_documents: Vec<NodeId>,
    /// Whether `finish_loads()` should be re-evaluated (a face loaded, failed,
    /// or exited into the `Failure` display period).
    pub(crate) recheck_load: bool,
}

impl WebFontUpdate {
    pub(crate) fn merge(&mut self, other: Self) {
        for doc_id in other.affected_documents {
            if !self.affected_documents.contains(&doc_id) {
                self.affected_documents.push(doc_id);
            }
        }
        self.recheck_load |= other.recheck_load;
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.affected_documents.is_empty() && !self.recheck_load
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CandidateSignature {
    Local(Arc<str>),
    Remote(Arc<str>),
}

/// Structural descriptor key preserving runtime face state when unrelated
/// stylesheets change and `StyleEngine::document_font_faces()` emits fresh rule
/// slices.
#[derive(Debug, Clone, PartialEq)]
struct FaceSignature {
    family: Arc<str>,
    candidates: Vec<CandidateSignature>,
    stretch: Option<(f32, f32)>,
    style: Option<AuthorFontStyle>,
    weight: Option<(f32, f32)>,
    unicode_ranges: Vec<AuthorUnicodeRange>,
    display: FontDisplay,
}

#[derive(Debug, Clone)]
enum FontCandidate {
    Local(Arc<str>),
    Remote {
        url: String,
        referrer: Option<String>,
        referrer_policy: ReferrerPolicy,
    },
}

enum FaceRuntimeState {
    Unloaded,
    WaitingRemote {
        key: FontCacheKey,
        started_at: Instant,
        limit: LoadLimitState,
    },
    Loaded {
        blob: Blob<u8>,
        index: u32,
        remote_key: Option<FontCacheKey>,
    },
    Failed,
}

struct DocumentFace {
    id: u64,
    signature: FaceSignature,
    candidates: Vec<FontCandidate>,
    next_candidate: usize,
    state: FaceRuntimeState,
}

impl DocumentFace {
    fn from_rule(id: u64, rule: &FontFaceRule) -> Option<Self> {
        let family = rule.family.clone()?;
        let sources = rule.src.as_deref()?;
        let mut candidates = Vec::new();
        let mut candidate_sigs = Vec::new();
        for source in sources {
            if !source.is_supported() {
                continue;
            }
            match source {
                FontFaceSource::Local(name) => {
                    candidates.push(FontCandidate::Local(Arc::clone(name)));
                    candidate_sigs.push(CandidateSignature::Local(Arc::clone(name)));
                }
                FontFaceSource::Url { url, .. } => {
                    let computed = url.computed();
                    candidates.push(FontCandidate::Remote {
                        url: computed.as_ref().to_owned(),
                        referrer: url.referrer().map(|r| r.as_ref().to_owned()),
                        referrer_policy: url.referrer_policy(),
                    });
                    candidate_sigs.push(CandidateSignature::Remote(computed));
                }
            }
        }
        let style = rule.style.and_then(convert_style);
        let unicode_ranges = if rule.unicode_range.is_some() {
            rule.normalized_unicode_ranges()
                .into_iter()
                .map(|r| AuthorUnicodeRange {
                    start: r.start,
                    end: r.end,
                })
                .collect()
        } else {
            Vec::new()
        };
        let signature = FaceSignature {
            family,
            candidates: candidate_sigs,
            stretch: rule.stretch.and_then(|s| s.normalized_range()),
            style,
            weight: rule.weight.and_then(|w| w.normalized_range()),
            unicode_ranges,
            display: rule.display.unwrap_or_default(),
        };
        Some(Self {
            id,
            signature,
            candidates,
            next_candidate: 0,
            state: FaceRuntimeState::Unloaded,
        })
    }

    fn display(&self) -> FontDisplay {
        self.signature.display
    }

    fn is_blocking_load(&self) -> bool {
        matches!(
            self.state,
            FaceRuntimeState::WaitingRemote { limit, .. }
                if display_period_for(self.display(), limit) != AuthorFontDisplayPeriod::Failure
        )
    }

    fn remote_key(&self) -> Option<&FontCacheKey> {
        match &self.state {
            FaceRuntimeState::WaitingRemote { key, .. } => Some(key),
            FaceRuntimeState::Loaded { remote_key, .. } => remote_key.as_ref(),
            FaceRuntimeState::Unloaded | FaceRuntimeState::Failed => None,
        }
    }

    fn to_author_face(&self) -> AuthorFontFace {
        let (state, display_period) = match &self.state {
            FaceRuntimeState::Unloaded => (
                AuthorFontState::Unloaded,
                display_period_for(self.display(), LoadLimitState::UnderLimit),
            ),
            FaceRuntimeState::WaitingRemote { limit, .. } => (
                AuthorFontState::Loading,
                display_period_for(self.display(), *limit),
            ),
            FaceRuntimeState::Loaded { blob, index, .. } => (
                AuthorFontState::Loaded {
                    blob: blob.clone(),
                    index: *index,
                },
                AuthorFontDisplayPeriod::Swap,
            ),
            FaceRuntimeState::Failed => (AuthorFontState::Failed, AuthorFontDisplayPeriod::Failure),
        };
        AuthorFontFace {
            id: self.id,
            family: self.signature.family.as_ref().to_owned(),
            stretch: self.signature.stretch,
            style: self.signature.style,
            weight: self.signature.weight,
            unicode_ranges: self.signature.unicode_ranges.clone(),
            state,
            display_period,
        }
    }
}

fn convert_style(style: FontFaceStyle) -> Option<AuthorFontStyle> {
    match style {
        FontFaceStyle::Auto => None,
        FontFaceStyle::Normal => Some(AuthorFontStyle::Normal),
        FontFaceStyle::Italic => Some(AuthorFontStyle::Italic),
        FontFaceStyle::Oblique => Some(AuthorFontStyle::Oblique(14.0, 14.0)),
        FontFaceStyle::ObliqueAngle(angle) => Some(AuthorFontStyle::Oblique(angle, angle)),
        FontFaceStyle::ObliqueRange(a, b) => Some(AuthorFontStyle::Oblique(a.min(b), a.max(b))),
    }
}

struct DocumentFontsState {
    rules: Vec<Arc<FontFaceRule>>,
    faces: Vec<DocumentFace>,
    snapshot: Option<Arc<DocumentFontSet>>,
}

impl DocumentFontsState {
    fn rebuild_snapshot(&mut self, next_snapshot_id: &mut SequenceNumber<u64>) {
        if self.faces.is_empty() {
            self.snapshot = None;
            return;
        }
        let mut raw = next_snapshot_id.get_next();
        if raw == 0 {
            raw = next_snapshot_id.get_next();
        }
        let id = NonZeroU64::new(raw).expect("SequenceNumber yields non-zero after skipping 0");
        let author_faces = self
            .faces
            .iter()
            .map(DocumentFace::to_author_face)
            .collect();
        self.snapshot = DocumentFontSet::new(id, author_faces);
    }

    fn referenced_keys(&self) -> HashSet<FontCacheKey> {
        self.faces
            .iter()
            .filter_map(|face| face.remote_key().cloned())
            .collect()
    }
}

enum CacheEntryState {
    Queued,
    Fetching {
        local_root: LocalFrameToken,
        request_id: u64,
    },
    Decoding {
        decode_id: u64,
    },
    Loaded(Blob<u8>),
    Failed,
}

struct CacheEntry {
    state: CacheEntryState,
    waiters: Vec<(NodeId, u64)>,
    refs: NodeIdHashSet,
}

/// Main-thread shared handle to [`WebFontStore`].
#[derive(Clone, Default)]
pub(crate) struct WebFonts {
    // Main-thread only; matches `XhrStreams`'s `Rc<RefCell<...>>` and is only
    // borrowed across short state transitions outside shaping/layout loops.
    inner: Rc<RefCell<WebFontStore>>,
}

impl WebFonts {
    pub(crate) fn borrow(&self) -> std::cell::Ref<'_, WebFontStore> {
        self.inner.borrow()
    }

    pub(crate) fn borrow_mut(&self) -> std::cell::RefMut<'_, WebFontStore> {
        self.inner.borrow_mut()
    }
}

pub(crate) struct WebFontStore {
    documents: NodeIdHashMap<DocumentFontsState>,
    entries: HashMap<FontCacheKey, CacheEntry>,
    by_request: HashMap<u64, FontCacheKey>,
    by_decode: HashMap<u64, FontCacheKey>,
    queued_fetches: Vec<QueuedFontFetch>,
    queued_timers: Vec<QueuedFontTimer>,
    orphan_cancels: Vec<OrphanFontFetch>,
    next_face_id: SequenceNumber<u64>,
    next_decode_id: SequenceNumber<u64>,
    next_snapshot_id: SequenceNumber<u64>,
    short_limit: Duration,
    long_limit: Duration,
}

impl Default for WebFontStore {
    fn default() -> Self {
        Self {
            documents: NodeIdHashMap::default(),
            entries: HashMap::new(),
            by_request: HashMap::new(),
            by_decode: HashMap::new(),
            queued_fetches: Vec::new(),
            queued_timers: Vec::new(),
            orphan_cancels: Vec::new(),
            next_face_id: SequenceNumber::starting_at(1),
            next_decode_id: SequenceNumber::starting_at(1),
            next_snapshot_id: SequenceNumber::starting_at(1),
            short_limit: FONT_DISPLAY_SHORT_LIMIT,
            long_limit: FONT_DISPLAY_LONG_LIMIT,
        }
    }
}

impl WebFontStore {
    #[cfg(test)]
    pub(crate) fn set_display_limits_for_testing(&mut self, short: Duration, long: Duration) {
        self.short_limit = short;
        self.long_limit = long;
    }

    #[cfg(test)]
    pub(crate) fn cache_entry_count_for_testing(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn snapshot(&self, document: NodeId) -> Option<Arc<DocumentFontSet>> {
        self.documents.get(&document)?.snapshot.clone()
    }

    pub(crate) fn has_pending_load(&self, document: NodeId) -> bool {
        self.documents
            .get(&document)
            .is_some_and(|doc| doc.faces.iter().any(DocumentFace::is_blocking_load))
    }

    pub(crate) fn owns_request(&self, request_id: u64) -> bool {
        self.by_request.contains_key(&request_id)
    }

    pub(crate) fn document_ids(&self) -> Vec<NodeId> {
        self.documents.keys().copied().collect()
    }

    pub(crate) fn has_queued_work(&self) -> bool {
        !self.queued_fetches.is_empty()
            || !self.queued_timers.is_empty()
            || !self.orphan_cancels.is_empty()
    }

    pub(crate) fn take_queued_fetches_matching(
        &mut self,
        mut pred: impl FnMut(NodeId) -> bool,
    ) -> Vec<QueuedFontFetch> {
        let mut taken = Vec::new();
        let mut kept = Vec::new();
        for queued in self.queued_fetches.drain(..) {
            if pred(queued.document) {
                taken.push(queued);
            } else {
                kept.push(queued);
            }
        }
        self.queued_fetches = kept;
        taken
    }

    pub(crate) fn take_queued_timers(&mut self) -> Vec<QueuedFontTimer> {
        std::mem::take(&mut self.queued_timers)
    }

    pub(crate) fn take_orphan_cancels_for(&mut self, local_root: LocalFrameToken) -> Vec<u64> {
        let mut taken = Vec::new();
        self.orphan_cancels.retain(|orphan| {
            if orphan.local_root == local_root {
                taken.push(orphan.request_id);
                false
            } else {
                true
            }
        });
        taken
    }

    /// Synchronizes `document`'s active valid `@font-face` rules (in ascending
    /// cascade order), preserving runtime state for structurally identical
    /// rules. Returns `true` when the document's snapshot changed.
    pub(crate) fn sync_rules(&mut self, document: NodeId, rules: Vec<Arc<FontFaceRule>>) -> bool {
        if let Some(existing) = self.documents.get(&document)
            && existing.rules.len() == rules.len()
            && existing
                .rules
                .iter()
                .zip(&rules)
                .all(|(a, b)| Arc::ptr_eq(a, b))
        {
            return false;
        }
        if rules.is_empty() {
            return self.release_document(document);
        }
        let mut previous_faces: Vec<Option<DocumentFace>> = self
            .documents
            .remove(&document)
            .map(|doc| doc.faces.into_iter().map(Some).collect())
            .unwrap_or_default();
        let mut faces = Vec::with_capacity(rules.len());
        for rule in &rules {
            let id = self.next_face_id.get_next();
            let Some(fresh) = DocumentFace::from_rule(id, rule) else {
                continue;
            };
            if let Some(slot) = previous_faces.iter_mut().find(|slot| {
                slot.as_ref()
                    .is_some_and(|old| old.signature == fresh.signature)
            }) && let Some(reused) = slot.take()
            {
                faces.push(reused);
            } else {
                faces.push(fresh);
            }
        }
        let mut state = DocumentFontsState {
            rules,
            faces,
            snapshot: None,
        };
        let keep_keys = state.referenced_keys();
        state.rebuild_snapshot(&mut self.next_snapshot_id);
        self.documents.insert(document, state);
        self.prune_document_refs(document, Some(&keep_keys));
        true
    }

    /// Starts resolving each `Unloaded` face listed in `face_ids` for
    /// `document`, synchronously evaluating `local()` candidates and cached
    /// `FontResourceCache` blobs and queueing remote fetches otherwise.
    pub(crate) fn activate_faces(
        &mut self,
        document: NodeId,
        face_ids: &[u64],
        origin: &FontOriginKey,
        now: Instant,
        mut lookup_local: impl FnMut(&str) -> Option<(Blob<u8>, u32)>,
    ) -> ActivationOutcome {
        let mut outcome = ActivationOutcome::default();
        if face_ids.is_empty() || !self.documents.contains_key(&document) {
            return outcome;
        }
        for &face_id in face_ids {
            let is_unloaded = self
                .documents
                .get(&document)
                .and_then(|doc| doc.faces.iter().find(|face| face.id == face_id))
                .is_some_and(|face| matches!(face.state, FaceRuntimeState::Unloaded));
            if !is_unloaded {
                continue;
            }
            let (changed, sync_resolved) =
                self.advance_face(document, face_id, origin, now, &mut lookup_local);
            outcome.snapshot_changed |= changed;
            outcome.sync_resolved |= sync_resolved;
        }
        if outcome.snapshot_changed
            && let Some(doc) = self.documents.get_mut(&document)
        {
            doc.rebuild_snapshot(&mut self.next_snapshot_id);
        }
        outcome
    }

    /// Records the browser `request_id` assigned to a previously queued fetch.
    /// Returns `false` if the entry was cancelled before dispatch.
    pub(crate) fn mark_fetch_sent(
        &mut self,
        key: &FontCacheKey,
        local_root: LocalFrameToken,
        request_id: u64,
    ) -> bool {
        let Some(entry) = self.entries.get_mut(key) else {
            return false;
        };
        if !matches!(entry.state, CacheEntryState::Queued) {
            return false;
        }
        entry.state = CacheEntryState::Fetching {
            local_root,
            request_id,
        };
        self.by_request.insert(request_id, key.clone());
        true
    }

    /// Marks `request_id` as ready for off-thread decoding and returns its
    /// decode job identifier, or `None` if all waiters already went away.
    pub(crate) fn begin_decode(&mut self, request_id: u64) -> Option<u64> {
        let key = self.by_request.remove(&request_id)?;
        let entry = self.entries.get_mut(&key)?;
        if !matches!(
            entry.state,
            CacheEntryState::Fetching { request_id: id, .. } if id == request_id
        ) {
            return None;
        }
        if entry.refs.is_empty() && entry.waiters.is_empty() {
            self.entries.remove(&key);
            return None;
        }
        let decode_id = self.next_decode_id.get_next();
        entry.state = CacheEntryState::Decoding { decode_id };
        self.by_decode.insert(decode_id, key);
        Some(decode_id)
    }

    /// Marks a queued fetch that could not be sent (e.g. revoked `blob:` URL
    /// or missing initiator origin) as failed and advances all waiting faces.
    pub(crate) fn fail_queued_fetch(
        &mut self,
        key: &FontCacheKey,
        now: Instant,
        lookup_local: impl FnMut(&str) -> Option<(Blob<u8>, u32)>,
    ) -> WebFontUpdate {
        self.fail_cache_entry(key, now, lookup_local)
    }

    /// Marks an in-flight browser fetch as failed and advances waiting faces
    /// to their next `src` candidate.
    pub(crate) fn on_request_failed(
        &mut self,
        request_id: u64,
        now: Instant,
        lookup_local: impl FnMut(&str) -> Option<(Blob<u8>, u32)>,
    ) -> WebFontUpdate {
        let Some(key) = self.by_request.remove(&request_id) else {
            return WebFontUpdate::default();
        };
        self.fail_cache_entry(&key, now, lookup_local)
    }

    /// Applies the background decoder result for `decode_id`.
    pub(crate) fn on_decoded(
        &mut self,
        decode_id: u64,
        bytes: Option<Vec<u8>>,
        now: Instant,
        lookup_local: impl FnMut(&str) -> Option<(Blob<u8>, u32)>,
    ) -> WebFontUpdate {
        let Some(key) = self.by_decode.remove(&decode_id) else {
            return WebFontUpdate::default();
        };
        let Some(decoded_bytes) = bytes else {
            return self.fail_cache_entry(&key, now, lookup_local);
        };
        let blob = Blob::new(Arc::new(decoded_bytes));
        let waiters = {
            let Some(entry) = self.entries.get_mut(&key) else {
                return WebFontUpdate::default();
            };
            if !matches!(entry.state, CacheEntryState::Decoding { decode_id: id } if id == decode_id)
            {
                return WebFontUpdate::default();
            }
            entry.state = CacheEntryState::Loaded(blob.clone());
            std::mem::take(&mut entry.waiters)
        };
        let mut update = WebFontUpdate::default();
        let mut dirty_docs = NodeIdHashSet::default();
        for (doc_id, face_id) in waiters {
            let Some(doc) = self.documents.get_mut(&doc_id) else {
                continue;
            };
            let Some(face) = doc.faces.iter_mut().find(|face| face.id == face_id) else {
                continue;
            };
            let FaceRuntimeState::WaitingRemote {
                key: waiting_key,
                limit,
                ..
            } = &face.state
            else {
                continue;
            };
            if waiting_key != &key {
                continue;
            }
            if display_period_for(face.display(), *limit) == AuthorFontDisplayPeriod::Failure {
                // Swap window already elapsed: keep the decoded binary cached
                // for future documents without swapping text in this document.
                face.state = FaceRuntimeState::Failed;
            } else {
                face.state = FaceRuntimeState::Loaded {
                    blob: blob.clone(),
                    index: 0,
                    remote_key: Some(key.clone()),
                };
                dirty_docs.insert(doc_id);
                update.recheck_load = true;
            }
        }
        for doc_id in dirty_docs {
            if let Some(doc) = self.documents.get_mut(&doc_id) {
                doc.rebuild_snapshot(&mut self.next_snapshot_id);
            }
            update.affected_documents.push(doc_id);
        }
        if self
            .entries
            .get(&key)
            .is_some_and(|entry| entry.refs.is_empty() && entry.waiters.is_empty())
        {
            self.entries.remove(&key);
        }
        update
    }

    /// Advances a face's `font-display` timeout phase when its delayed timer
    /// fires. Ignores stale timers for faces that already loaded, failed, or
    /// advanced past `target_limit`.
    pub(crate) fn on_display_timeout(
        &mut self,
        document: NodeId,
        face_id: u64,
        target_limit: LoadLimitState,
    ) -> WebFontUpdate {
        let mut update = WebFontUpdate::default();
        let Some(doc) = self.documents.get_mut(&document) else {
            return update;
        };
        let Some(face) = doc.faces.iter_mut().find(|face| face.id == face_id) else {
            return update;
        };
        let display = face.display();
        let FaceRuntimeState::WaitingRemote {
            started_at, limit, ..
        } = &mut face.state
        else {
            return update;
        };
        if target_limit <= *limit {
            return update;
        }
        let old_period = display_period_for(display, *limit);
        *limit = target_limit;
        let new_period = display_period_for(display, *limit);
        if let Some((next_limit, offset)) =
            next_limit_transition(display, *limit, self.short_limit, self.long_limit)
            && let Some(at) = started_at.checked_add(offset)
        {
            self.queued_timers.push(QueuedFontTimer {
                document,
                face_id,
                limit: next_limit,
                at,
            });
        }
        if old_period != new_period {
            doc.rebuild_snapshot(&mut self.next_snapshot_id);
            update.affected_documents.push(document);
            if new_period == AuthorFontDisplayPeriod::Failure {
                update.recheck_load = true;
            }
        }
        update
    }

    /// Drops `document`'s state and releases all of its cache references,
    /// recording any orphaned in-flight browser fetches for cancellation.
    /// Returns `true` if the document previously had tracked `@font-face` state.
    pub(crate) fn release_document(&mut self, document: NodeId) -> bool {
        let removed = self.documents.remove(&document).is_some();
        self.prune_document_refs(document, None);
        removed
    }

    fn fail_cache_entry(
        &mut self,
        key: &FontCacheKey,
        now: Instant,
        mut lookup_local: impl FnMut(&str) -> Option<(Blob<u8>, u32)>,
    ) -> WebFontUpdate {
        let waiters = {
            let Some(entry) = self.entries.get_mut(key) else {
                return WebFontUpdate::default();
            };
            entry.state = CacheEntryState::Failed;
            std::mem::take(&mut entry.waiters)
        };
        let mut update = WebFontUpdate::default();
        let mut dirty_docs = NodeIdHashSet::default();
        for (doc_id, face_id) in waiters {
            let waiting_limit = self
                .documents
                .get(&doc_id)
                .and_then(|doc| doc.faces.iter().find(|face| face.id == face_id))
                .and_then(|face| match &face.state {
                    FaceRuntimeState::WaitingRemote { key: k, limit, .. } if k == key => {
                        Some(display_period_for(face.display(), *limit))
                    }
                    _ => None,
                });
            let Some(period) = waiting_limit else {
                continue;
            };
            if period == AuthorFontDisplayPeriod::Failure {
                // Swap window already elapsed: stop advancing fallback sources
                // so a timed-out face neither fetches unused URLs nor swaps.
                if let Some(face) = self.face_mut(doc_id, face_id) {
                    face.state = FaceRuntimeState::Failed;
                }
                continue;
            }
            let (changed, sync_resolved) =
                self.advance_face(doc_id, face_id, &key.origin, now, &mut lookup_local);
            if changed {
                dirty_docs.insert(doc_id);
            }
            if sync_resolved {
                update.recheck_load = true;
            }
        }
        for doc_id in dirty_docs {
            if let Some(doc) = self.documents.get_mut(&doc_id) {
                doc.rebuild_snapshot(&mut self.next_snapshot_id);
            }
            update.affected_documents.push(doc_id);
        }
        if self
            .entries
            .get(key)
            .is_some_and(|entry| entry.refs.is_empty() && entry.waiters.is_empty())
        {
            self.entries.remove(key);
        }
        update
    }

    fn advance_face(
        &mut self,
        document: NodeId,
        face_id: u64,
        origin: &FontOriginKey,
        now: Instant,
        lookup_local: &mut impl FnMut(&str) -> Option<(Blob<u8>, u32)>,
    ) -> (bool, bool) {
        let Some((display, prev_started)) = self
            .documents
            .get(&document)
            .and_then(|doc| doc.faces.iter().find(|face| face.id == face_id))
            .map(|face| {
                let started = match face.state {
                    FaceRuntimeState::WaitingRemote {
                        started_at, limit, ..
                    } => Some((started_at, limit)),
                    _ => None,
                };
                (face.display(), started)
            })
        else {
            return (false, false);
        };
        loop {
            let next = {
                let Some(doc) = self.documents.get_mut(&document) else {
                    return (false, false);
                };
                let Some(face) = doc.faces.iter_mut().find(|face| face.id == face_id) else {
                    return (false, false);
                };
                let candidate = face.candidates.get(face.next_candidate).cloned();
                if candidate.is_some() {
                    face.next_candidate = face.next_candidate.saturating_add(1);
                }
                candidate
            };
            let Some(candidate) = next else {
                if let Some(face) = self.face_mut(document, face_id) {
                    face.state = FaceRuntimeState::Failed;
                }
                return (true, true);
            };
            match candidate {
                FontCandidate::Local(name) => {
                    if let Some((blob, index)) = lookup_local(&name) {
                        if let Some(face) = self.face_mut(document, face_id) {
                            face.state = FaceRuntimeState::Loaded {
                                blob,
                                index,
                                remote_key: None,
                            };
                        }
                        return (true, true);
                    }
                }
                FontCandidate::Remote {
                    url,
                    referrer,
                    referrer_policy,
                } => {
                    if url::Url::parse(&url).is_err() {
                        continue;
                    }
                    let key = FontCacheKey {
                        url,
                        origin: origin.clone(),
                    };
                    if let Some(entry) = self.entries.get_mut(&key) {
                        entry.refs.insert(document);
                        match &entry.state {
                            CacheEntryState::Loaded(blob) => {
                                let blob = blob.clone();
                                if let Some(face) = self.face_mut(document, face_id) {
                                    face.state = FaceRuntimeState::Loaded {
                                        blob,
                                        index: 0,
                                        remote_key: Some(key),
                                    };
                                }
                                return (true, true);
                            }
                            CacheEntryState::Failed => continue,
                            CacheEntryState::Queued
                            | CacheEntryState::Fetching { .. }
                            | CacheEntryState::Decoding { .. } => {
                                if !entry.waiters.contains(&(document, face_id)) {
                                    entry.waiters.push((document, face_id));
                                }
                            }
                        }
                    } else {
                        let mut refs = NodeIdHashSet::default();
                        refs.insert(document);
                        self.entries.insert(
                            key.clone(),
                            CacheEntry {
                                state: CacheEntryState::Queued,
                                waiters: vec![(document, face_id)],
                                refs,
                            },
                        );
                        self.queued_fetches.push(QueuedFontFetch {
                            document,
                            key: key.clone(),
                            referrer,
                            referrer_policy,
                        });
                    }
                    let (started_at, limit) = match prev_started {
                        Some(existing) => existing,
                        None => {
                            if let Some((next_limit, offset)) = next_limit_transition(
                                display,
                                LoadLimitState::UnderLimit,
                                self.short_limit,
                                self.long_limit,
                            ) && let Some(at) = now.checked_add(offset)
                            {
                                self.queued_timers.push(QueuedFontTimer {
                                    document,
                                    face_id,
                                    limit: next_limit,
                                    at,
                                });
                            }
                            (now, LoadLimitState::UnderLimit)
                        }
                    };
                    if let Some(face) = self.face_mut(document, face_id) {
                        face.state = FaceRuntimeState::WaitingRemote {
                            key,
                            started_at,
                            limit,
                        };
                    }
                    return (true, false);
                }
            }
        }
    }

    fn face_mut(&mut self, document: NodeId, face_id: u64) -> Option<&mut DocumentFace> {
        self.documents
            .get_mut(&document)?
            .faces
            .iter_mut()
            .find(|face| face.id == face_id)
    }

    fn prune_document_refs(&mut self, document: NodeId, keep: Option<&HashSet<FontCacheKey>>) {
        let mut removed_keys = Vec::new();
        for (key, entry) in &mut self.entries {
            if keep.is_some_and(|keys| keys.contains(key)) {
                continue;
            }
            entry.refs.remove(&document);
            entry.waiters.retain(|&(doc_id, _)| doc_id != document);
            if entry.refs.is_empty() && entry.waiters.is_empty() {
                match entry.state {
                    CacheEntryState::Fetching {
                        local_root,
                        request_id,
                    } => {
                        self.by_request.remove(&request_id);
                        self.orphan_cancels.push(OrphanFontFetch {
                            local_root,
                            request_id,
                        });
                    }
                    CacheEntryState::Decoding { decode_id } => {
                        self.by_decode.remove(&decode_id);
                    }
                    CacheEntryState::Queued
                    | CacheEntryState::Loaded(_)
                    | CacheEntryState::Failed => {}
                }
                removed_keys.push(key.clone());
            }
        }
        if !removed_keys.is_empty() {
            let removed_set: HashSet<FontCacheKey> = removed_keys.into_iter().collect();
            for key in &removed_set {
                self.entries.remove(key);
            }
            self.queued_fetches
                .retain(|queued| !removed_set.contains(&queued.key));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use compositor_paint::PaintOp;
    use css::{CssRule, StyleSheetContents, UrlContext};

    static AHEM: &[u8] = include_bytes!("../../../resources/test_fonts/Ahem.ttf");

    fn parse_rules(source: &str) -> Vec<Arc<FontFaceRule>> {
        let base = url::Url::parse("https://a.example/page.html").unwrap();
        let sheet = StyleSheetContents::parse(
            source,
            Some(UrlContext::new(base, "https://a.example/page.html")),
        );
        sheet
            .rules()
            .iter()
            .filter_map(|rule| match rule {
                CssRule::FontFace(face) => Some(Arc::clone(face)),
                _ => None,
            })
            .collect()
    }

    fn doc(raw: u32) -> NodeId {
        NodeId::from_raw(raw)
    }

    fn face_ids(store: &WebFontStore, document: NodeId) -> Vec<u64> {
        store.documents[&document]
            .faces
            .iter()
            .map(|f| f.id)
            .collect()
    }

    #[test]
    fn display_period_and_next_transition_matrix() {
        use AuthorFontDisplayPeriod::{Block, Failure, Swap};
        use FontDisplay::{Auto, Block as DBlock, Fallback, Optional, Swap as DSwap};
        use LoadLimitState::{LongExceeded, ShortExceeded, UnderLimit};

        let short = FONT_DISPLAY_SHORT_LIMIT;
        let long = FONT_DISPLAY_LONG_LIMIT;
        for display in [Auto, DBlock] {
            assert_eq!(display_period_for(display, UnderLimit), Block);
            assert_eq!(display_period_for(display, ShortExceeded), Block);
            assert_eq!(display_period_for(display, LongExceeded), Swap);
            assert_eq!(
                next_limit_transition(display, UnderLimit, short, long),
                Some((LongExceeded, long))
            );
            assert_eq!(
                next_limit_transition(display, ShortExceeded, short, long),
                Some((LongExceeded, long))
            );
            assert_eq!(
                next_limit_transition(display, LongExceeded, short, long),
                None
            );
        }
        assert_eq!(display_period_for(DSwap, UnderLimit), Swap);
        assert_eq!(display_period_for(DSwap, ShortExceeded), Swap);
        assert_eq!(display_period_for(DSwap, LongExceeded), Swap);
        assert_eq!(next_limit_transition(DSwap, UnderLimit, short, long), None);

        assert_eq!(display_period_for(Fallback, UnderLimit), Block);
        assert_eq!(display_period_for(Fallback, ShortExceeded), Swap);
        assert_eq!(display_period_for(Fallback, LongExceeded), Failure);
        assert_eq!(
            next_limit_transition(Fallback, UnderLimit, short, long),
            Some((ShortExceeded, short))
        );
        assert_eq!(
            next_limit_transition(Fallback, ShortExceeded, short, long),
            Some((LongExceeded, long))
        );
        assert_eq!(
            next_limit_transition(Fallback, LongExceeded, short, long),
            None
        );

        assert_eq!(display_period_for(Optional, UnderLimit), Block);
        assert_eq!(display_period_for(Optional, ShortExceeded), Failure);
        assert_eq!(display_period_for(Optional, LongExceeded), Failure);
        assert_eq!(
            next_limit_transition(Optional, UnderLimit, short, long),
            Some((ShortExceeded, short))
        );
        assert_eq!(
            next_limit_transition(Optional, ShortExceeded, short, long),
            None
        );
    }

    #[test]
    fn cache_deduplicates_same_tuple_origin_and_isolates_cross_and_opaque() {
        let mut store = WebFontStore::default();
        let rules = parse_rules(
            r#"@font-face { font-family: Brand; src: url("https://cdn.example/f.ttf"); }"#,
        );
        let root = LocalFrameToken([1; 16]);
        let now = Instant::now();

        let d1 = doc(1);
        let d2 = doc(2);
        let d3 = doc(3);
        let d4 = doc(4);
        let d5 = doc(5);
        for d in [d1, d2, d3, d4, d5] {
            assert!(store.sync_rules(d, rules.clone()));
        }
        let origin_a = FontOriginKey::Tuple("https://a.example".into());
        let origin_b = FontOriginKey::Tuple("https://b.example".into());
        let id1 = face_ids(&store, d1);
        let id2 = face_ids(&store, d2);
        let id3 = face_ids(&store, d3);
        let id4 = face_ids(&store, d4);
        let id5 = face_ids(&store, d5);
        store.activate_faces(d1, &id1, &origin_a, now, |_| None);
        store.activate_faces(d2, &id2, &origin_a, now, |_| None);
        store.activate_faces(d3, &id3, &origin_b, now, |_| None);
        store.activate_faces(d4, &id4, &FontOriginKey::Opaque(d4), now, |_| None);
        store.activate_faces(d5, &id5, &FontOriginKey::Opaque(d5), now, |_| None);

        let queued = store.take_queued_fetches_matching(|_| true);
        assert_eq!(queued.len(), 4);
        assert_eq!(store.cache_entry_count_for_testing(), 4);

        let shared_key = queued[0].key.clone();
        assert!(store.mark_fetch_sent(&shared_key, root, 10));
        let decode_id = store.begin_decode(10).unwrap();
        let update = store.on_decoded(decode_id, Some(AHEM.to_vec()), now, |_| None);
        assert!(update.recheck_load);
        assert!(update.affected_documents.contains(&d1));
        assert!(update.affected_documents.contains(&d2));
        assert_eq!(update.affected_documents.len(), 2);
        assert!(!store.has_pending_load(d1));
        assert!(!store.has_pending_load(d2));
        assert!(store.has_pending_load(d3));
    }

    #[test]
    fn candidate_progression_local_hit_and_exhaustion() {
        let mut store = WebFontStore::default();
        let root = LocalFrameToken([2; 16]);
        let origin = FontOriginKey::Tuple("https://a.example".into());
        let now = Instant::now();

        let local_doc = doc(10);
        let local_rules = parse_rules(
            r#"@font-face { font-family: LocalHit; src: url("skip.eot") format("embedded-opentype"), local("Ahem"), url("never.ttf"); }"#,
        );
        store.sync_rules(local_doc, local_rules);
        let local_ids = face_ids(&store, local_doc);
        let outcome = store.activate_faces(local_doc, &local_ids, &origin, now, |name| {
            (name == "Ahem").then(|| (Blob::new(Arc::new(AHEM)), 0))
        });
        assert!(outcome.sync_resolved);
        assert!(!store.has_pending_load(local_doc));
        assert!(store.take_queued_fetches_matching(|_| true).is_empty());

        let d = doc(11);
        let rules = parse_rules(
            r#"@font-face { font-family: Chain; src: url("skip.svg") format("svg"), local("Missing"), url("bad-http.ttf"), url("bad-decode.ttf"), url("good.ttf"); }"#,
        );
        store.sync_rules(d, rules);
        let ids = face_ids(&store, d);
        let outcome = store.activate_faces(d, &ids, &origin, now, |_| None);
        assert!(!outcome.sync_resolved);
        assert!(outcome.snapshot_changed);
        assert!(store.has_pending_load(d));
        assert_eq!(store.take_queued_timers().len(), 1);

        let first = store.take_queued_fetches_matching(|_| true);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].key.url, "https://a.example/bad-http.ttf");
        assert!(store.mark_fetch_sent(&first[0].key, root, 100));
        let fail_http = store.on_request_failed(100, now + Duration::from_millis(50), |_| None);
        assert!(!fail_http.recheck_load);
        // Falling back to the next candidate preserves the original load start timer.
        assert!(store.take_queued_timers().is_empty());

        let second = store.take_queued_fetches_matching(|_| true);
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].key.url, "https://a.example/bad-decode.ttf");
        assert!(store.mark_fetch_sent(&second[0].key, root, 101));
        let dec1 = store.begin_decode(101).unwrap();
        let fail_dec = store.on_decoded(dec1, None, now + Duration::from_millis(80), |_| None);
        assert!(!fail_dec.recheck_load);

        let third = store.take_queued_fetches_matching(|_| true);
        assert_eq!(third.len(), 1);
        assert_eq!(third[0].key.url, "https://a.example/good.ttf");
        assert!(store.mark_fetch_sent(&third[0].key, root, 102));
        let dec2 = store.begin_decode(102).unwrap();
        let ok = store.on_decoded(
            dec2,
            Some(AHEM.to_vec()),
            now + Duration::from_millis(90),
            |_| None,
        );
        assert!(ok.recheck_load);
        assert_eq!(ok.affected_documents, vec![d]);
        assert!(!store.has_pending_load(d));

        // Exhausting all remote candidates transitions to Failed and unblocks load.
        let exhausted = doc(12);
        let ex_rules = parse_rules(r#"@font-face { font-family: Gone; src: url("404.ttf"); }"#);
        store.sync_rules(exhausted, ex_rules);
        let ex_ids = face_ids(&store, exhausted);
        store.activate_faces(exhausted, &ex_ids, &origin, now, |_| None);
        let req = store.take_queued_fetches_matching(|_| true);
        assert!(store.mark_fetch_sent(&req[0].key, root, 103));
        let end = store.on_request_failed(103, now, |_| None);
        assert!(end.recheck_load);
        assert_eq!(end.affected_documents, vec![exhausted]);
        assert!(!store.has_pending_load(exhausted));
    }

    #[test]
    fn display_timeout_releases_load_and_keeps_late_decode_cached() {
        let mut store = WebFontStore::default();
        let short = Duration::from_millis(20);
        let long = Duration::from_millis(80);
        store.set_display_limits_for_testing(short, long);
        let root = LocalFrameToken([3; 16]);
        let origin = FontOriginKey::Tuple("https://a.example".into());
        let t0 = Instant::now();
        let d1 = doc(20);
        let rules = parse_rules(
            r#"@font-face { font-family: Slow; src: url("slow.ttf"); font-display: fallback; }"#,
        );
        store.sync_rules(d1, rules.clone());
        let id1 = face_ids(&store, d1)[0];
        store.activate_faces(d1, &[id1], &origin, t0, |_| None);

        let timers = store.take_queued_timers();
        assert_eq!(timers.len(), 1);
        assert_eq!(timers[0].limit, LoadLimitState::ShortExceeded);
        assert_eq!(timers[0].at, t0 + short);

        let queued = store.take_queued_fetches_matching(|_| true);
        assert!(store.mark_fetch_sent(&queued[0].key, root, 200));
        let decode_id = store.begin_decode(200).unwrap();

        let u_short = store.on_display_timeout(d1, id1, LoadLimitState::ShortExceeded);
        assert_eq!(u_short.affected_documents, vec![d1]);
        assert!(!u_short.recheck_load);
        assert!(store.has_pending_load(d1));

        // Duplicate/stale timeout must be ignored.
        assert!(
            store
                .on_display_timeout(d1, id1, LoadLimitState::ShortExceeded)
                .is_empty()
        );
        let next_timers = store.take_queued_timers();
        assert_eq!(next_timers.len(), 1);
        assert_eq!(next_timers[0].limit, LoadLimitState::LongExceeded);
        assert_eq!(next_timers[0].at, t0 + long);

        let u_long = store.on_display_timeout(d1, id1, LoadLimitState::LongExceeded);
        assert_eq!(u_long.affected_documents, vec![d1]);
        assert!(u_long.recheck_load);
        assert!(!store.has_pending_load(d1));

        // Late decode must not swap `d1`, yet keeps the blob cached for `d2`.
        let late = store.on_decoded(decode_id, Some(AHEM.to_vec()), t0 + long, |_| None);
        assert!(late.affected_documents.is_empty());

        let d2 = doc(21);
        store.sync_rules(d2, rules);
        let id2 = face_ids(&store, d2);
        let hit = store.activate_faces(d2, &id2, &origin, t0 + long, |_| None);
        assert!(hit.sync_resolved);
        assert!(!store.has_pending_load(d2));
        assert!(store.take_queued_fetches_matching(|_| true).is_empty());
    }

    #[test]
    fn failure_period_stops_advancing_to_backup_candidate_on_error() {
        let mut store = WebFontStore::default();
        let root = LocalFrameToken([4; 16]);
        let origin = FontOriginKey::Tuple("https://a.example".into());
        let t0 = Instant::now();
        let d = doc(30);
        let rules = parse_rules(
            r#"@font-face { font-family: Opt; src: url("first.ttf"), url("second.ttf"); font-display: optional; }"#,
        );
        store.sync_rules(d, rules);
        let id = face_ids(&store, d)[0];
        store.activate_faces(d, &[id], &origin, t0, |_| None);
        let queued = store.take_queued_fetches_matching(|_| true);
        assert!(store.mark_fetch_sent(&queued[0].key, root, 300));
        let timed_out = store.on_display_timeout(d, id, LoadLimitState::ShortExceeded);
        assert!(timed_out.recheck_load);
        assert!(!store.has_pending_load(d));

        let failed = store.on_request_failed(300, t0 + FONT_DISPLAY_SHORT_LIMIT, |_| None);
        assert!(failed.is_empty());
        assert!(store.take_queued_fetches_matching(|_| true).is_empty());
    }

    #[test]
    fn sync_rules_preserves_state_and_release_document_cancels_orphan_fetch() {
        let mut store = WebFontStore::default();
        let root = LocalFrameToken([5; 16]);
        let origin = FontOriginKey::Tuple("https://a.example".into());
        let now = Instant::now();
        let d = doc(40);
        let css = r#"@font-face { font-family: Keep; src: url("keep.ttf"); }"#;
        let rules = parse_rules(css);
        assert!(store.sync_rules(d, rules.clone()));
        assert!(!store.sync_rules(d, rules));

        let id = face_ids(&store, d);
        store.activate_faces(d, &id, &origin, now, |_| None);
        let queued = store.take_queued_fetches_matching(|_| true);
        assert!(store.mark_fetch_sent(&queued[0].key, root, 400));
        assert!(store.owns_request(400));

        // Fresh Arc with identical descriptors retains the active face ID and fetch.
        let cloned_rules = parse_rules(css);
        assert!(store.sync_rules(d, cloned_rules));
        assert_eq!(face_ids(&store, d), id);
        assert!(store.take_queued_fetches_matching(|_| true).is_empty());
        assert!(store.take_orphan_cancels_for(root).is_empty());

        assert!(store.release_document(d));
        assert_eq!(store.take_orphan_cancels_for(root), vec![400]);
        assert!(!store.owns_request(400));
        assert_eq!(store.cache_entry_count_for_testing(), 0);
    }

    #[test]
    fn paint_skips_draw_glyphs_during_block_period_for_dom_and_svg() {
        let html = r#"<!DOCTYPE html>
<div style="font-family: WebBlock, sans-serif; font-size: 20px; text-decoration: underline">Hello</div>
<svg width="200" height="50"><text y="24" font-family="WebBlock, sans-serif" font-size="20">Hello</text></svg>"#;
        let run_paint = |period: AuthorFontDisplayPeriod| {
            let mut dom = dom::Dom::new();
            let document = html::parser::parse_document(&mut dom, html, true)
                .root()
                .clone();
            let mut style_engine = style::StyleEngine::new();
            let mut token = dom::LocalToken::new();
            let mut text_cx = layout::TextContext::new(true);
            let viewport = gfx::SizeF::new(400.0, 200.0);
            style_engine.set_viewport(viewport, 1.0);
            let doc_fonts = DocumentFontSet::new(
                NonZeroU64::MIN,
                vec![AuthorFontFace {
                    id: 1,
                    family: "WebBlock".into(),
                    stretch: None,
                    style: None,
                    weight: None,
                    unicode_ranges: Vec::new(),
                    state: AuthorFontState::Loading,
                    display_period: period,
                }],
            );
            let fragment = dom.mutate(|cx| {
                let doc = document.get(cx.gc);
                style_engine.recalc_style(cx, &mut token, doc);
                text_cx.with_document_fonts(doc_fonts, |text_cx| {
                    let mut tree = layout::BoxTree::build(cx, &token, doc, text_cx);
                    tree.layout(viewport, text_cx)
                })
            });
            let pre = paint::pre_paint(&fragment, &Default::default(), 1.0);
            let artifact = paint::paint(&fragment, &pre, layout::document_size(&fragment), &());
            let mut dom_glyphs = 0usize;
            let mut svg_glyphs = 0usize;
            let mut decorations = 0usize;
            for item in &artifact.items {
                if matches!(item.op, PaintOp::DrawGlyphs { .. }) {
                    match item.kind {
                        paint::DisplayItemKind::Text => dom_glyphs += 1,
                        paint::DisplayItemKind::SvgText => svg_glyphs += 1,
                        _ => {}
                    }
                } else if item.kind == paint::DisplayItemKind::TextDecoration {
                    decorations += 1;
                }
            }
            (dom_glyphs, svg_glyphs, decorations)
        };

        let (block_dom, block_svg, block_dec) = run_paint(AuthorFontDisplayPeriod::Block);
        assert_eq!(block_dom, 0, "DOM DrawGlyphs must be skipped during FOIT");
        assert_eq!(block_svg, 0, "SVG DrawGlyphs must be skipped during FOIT");
        assert!(
            block_dec > 0,
            "DOM text-decoration must remain visible during FOIT"
        );

        let (swap_dom, swap_svg, swap_dec) = run_paint(AuthorFontDisplayPeriod::Swap);
        assert!(swap_dom > 0, "DOM DrawGlyphs must render during swap");
        assert!(swap_svg > 0, "SVG DrawGlyphs must render during swap");
        assert!(swap_dec > 0, "DOM text-decoration must render during swap");
    }

    #[test]
    fn frame_view_replace_and_remove_child_releases_descendant_web_fonts() {
        let mut dom = dom::Dom::new();
        let make_doc = |dom: &mut dom::Dom| {
            let root = html::parser::parse_document(dom, "<!DOCTYPE html>", true)
                .root()
                .clone();
            let id = dom.read(|cx| cx.node_id(root.get(cx.gc)));
            (root, id)
        };
        let (parent_root, parent_id) = make_doc(&mut dom);
        let (child_root, child_id) = make_doc(&mut dom);
        let (grand_root, grand_id) = make_doc(&mut dom);
        let (replacement_root, replacement_id) = make_doc(&mut dom);

        let web_fonts = WebFonts::default();
        let frame_token = LocalFrameToken([9; 16]);
        let origin = FontOriginKey::Tuple("https://a.example".into());
        let now = Instant::now();
        let mut parent = crate::frame_view::FrameView::new(
            parent_root,
            parent_id,
            crate::frame_view::next_document_id(),
            gfx::SystemColors::default(),
        );
        parent.set_web_fonts(web_fonts.clone());
        let child_frame = dom_api::FrameId(2);
        let grand_frame = dom_api::FrameId(3);
        let mut child = crate::frame_view::FrameView::new(
            child_root,
            child_id,
            crate::frame_view::next_document_id(),
            gfx::SystemColors::default(),
        )
        .into_child(child_frame, doc(100));
        let grand = crate::frame_view::FrameView::new(
            grand_root,
            grand_id,
            crate::frame_view::next_document_id(),
            gfx::SystemColors::default(),
        )
        .into_child(grand_frame, doc(101));
        child.show_new_child(child_id, grand);
        parent.show_new_child(parent_id, child);

        {
            let mut store = web_fonts.borrow_mut();
            let r_child = parse_rules(
                r#"@font-face { font-family: C; src: url("https://a.example/c.ttf"); }"#,
            );
            let r_grand = parse_rules(
                r#"@font-face { font-family: G; src: url("https://a.example/g.ttf"); }"#,
            );
            store.sync_rules(child_id, r_child);
            store.sync_rules(grand_id, r_grand);
            let cid = face_ids(&store, child_id);
            let gid = face_ids(&store, grand_id);
            store.activate_faces(child_id, &cid, &origin, now, |_| None);
            store.activate_faces(grand_id, &gid, &origin, now, |_| None);
            for (idx, queued) in store
                .take_queued_fetches_matching(|_| true)
                .into_iter()
                .enumerate()
            {
                assert!(store.mark_fetch_sent(&queued.key, frame_token, 500 + idx as u64));
            }
            assert_eq!(store.cache_entry_count_for_testing(), 2);
        }

        // Replacing `child` releases both `child` and nested `grand`.
        let replacement = crate::frame_view::FrameView::new(
            replacement_root,
            replacement_id,
            crate::frame_view::next_document_id(),
            gfx::SystemColors::default(),
        )
        .into_child(child_frame, doc(100));
        parent.show_child(None, replacement);
        {
            let mut store = web_fonts.borrow_mut();
            let mut cancels = store.take_orphan_cancels_for(frame_token);
            cancels.sort_unstable();
            assert_eq!(cancels, vec![500, 501]);
            assert_eq!(store.cache_entry_count_for_testing(), 0);

            let r_rep = parse_rules(
                r#"@font-face { font-family: R; src: url("https://a.example/r.ttf"); }"#,
            );
            store.sync_rules(replacement_id, r_rep);
            let rid = face_ids(&store, replacement_id);
            store.activate_faces(replacement_id, &rid, &origin, now, |_| None);
            let queued = store.take_queued_fetches_matching(|_| true);
            assert!(store.mark_fetch_sent(&queued[0].key, frame_token, 502));
        }

        // Removing `child_frame` releases `replacement` and queues its cancel.
        assert!(parent.remove_child(child_frame));
        let mut store = web_fonts.borrow_mut();
        assert_eq!(store.take_orphan_cancels_for(frame_token), vec![502]);
        assert_eq!(store.cache_entry_count_for_testing(), 0);
    }
}
