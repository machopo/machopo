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
use base::memory::{self, Part};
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
    /// Whether script may read the stylesheet of its `@font-face`: if not,
    /// the page isn't told of the fetch.
    pub(crate) origin_clean: bool,
    pub(crate) upgrade_if_insecure: bool,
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
        origin_clean: bool,
    },
}

enum FaceRuntimeState {
    Unloaded,
    WaitingRemote {
        key: FontCacheKey,
        started_at: Instant,
        limit: LoadLimitState,
    },
    WaitingBinary {
        decode_id: u64,
    },
    Loaded {
        blob: Blob<u8>,
        index: u32,
        remote_key: Option<FontCacheKey>,
        /// True when the remote download finished after the document's
        /// `font-display` window entered `failure`: JS observes `"loaded"`,
        /// while layout keeps skipping this face so text does not swap late.
        display_failed: bool,
    },
    Failed {
        error: dom::FontFaceErrorKind,
    },
}

impl FaceRuntimeState {
    fn api_status(&self) -> (dom::FontFaceLoadStatus, Option<dom::FontFaceErrorKind>) {
        match self {
            Self::Unloaded => (dom::FontFaceLoadStatus::Unloaded, None),
            Self::WaitingRemote { .. } | Self::WaitingBinary { .. } => {
                (dom::FontFaceLoadStatus::Loading, None)
            }
            Self::Loaded { .. } => (dom::FontFaceLoadStatus::Loaded, None),
            Self::Failed { error } => (dom::FontFaceLoadStatus::Error, Some(*error)),
        }
    }
}

struct DocumentFace {
    id: u64,
    rule: Option<Arc<FontFaceRule>>,
    signature: FaceSignature,
    candidates: Vec<FontCandidate>,
    next_candidate: usize,
    /// True once script called `FontFace.load()` or `FontFaceSet.load()` so
    /// remaining fallback `src` candidates are still tried past `font-display`'s
    /// failure period.
    explicit_load: bool,
    state: FaceRuntimeState,
}

fn build_candidates(sources: &[FontFaceSource]) -> (Vec<FontCandidate>, Vec<CandidateSignature>) {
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
                    origin_clean: url.origin_clean(),
                });
                candidate_sigs.push(CandidateSignature::Remote(computed));
            }
        }
    }
    (candidates, candidate_sigs)
}

fn build_signature(
    family: Arc<str>,
    candidate_sigs: Vec<CandidateSignature>,
    rule: &FontFaceRule,
) -> FaceSignature {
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
    FaceSignature {
        family,
        candidates: candidate_sigs,
        stretch: rule.stretch.and_then(|s| s.normalized_range()),
        style: rule.style.and_then(convert_style),
        weight: rule.weight.and_then(|w| w.normalized_range()),
        unicode_ranges,
        display: rule.display.unwrap_or_default(),
    }
}

impl DocumentFace {
    fn from_rule(id: u64, rule: &Arc<FontFaceRule>) -> Option<Self> {
        let family = rule.family.clone()?;
        let sources = rule.src.as_deref()?;
        let (candidates, candidate_sigs) = build_candidates(sources);
        let signature = build_signature(family, candidate_sigs, rule);
        Some(Self {
            id,
            rule: Some(Arc::clone(rule)),
            signature,
            candidates,
            next_candidate: 0,
            explicit_load: false,
            state: FaceRuntimeState::Unloaded,
        })
    }

    fn from_script_rule(id: u64, rule: &FontFaceRule, binary_decode_id: Option<u64>) -> Self {
        let family = rule.family.clone().unwrap_or_else(|| Arc::from(""));
        let (candidates, candidate_sigs, state) = match binary_decode_id {
            Some(decode_id) => (
                Vec::new(),
                Vec::new(),
                FaceRuntimeState::WaitingBinary { decode_id },
            ),
            None => {
                let (candidates, candidate_sigs) = rule
                    .src
                    .as_deref()
                    .map(build_candidates)
                    .unwrap_or_default();
                (candidates, candidate_sigs, FaceRuntimeState::Unloaded)
            }
        };
        let signature = build_signature(family, candidate_sigs, rule);
        Self {
            id,
            rule: None,
            signature,
            candidates,
            next_candidate: 0,
            explicit_load: false,
            state,
        }
    }

    fn apply_descriptor_rule(&mut self, rule: &Arc<FontFaceRule>, is_css_connected: bool) {
        if is_css_connected {
            self.rule = Some(Arc::clone(rule));
        }
        let family = rule
            .family
            .clone()
            .unwrap_or_else(|| Arc::clone(&self.signature.family));
        let candidate_sigs = std::mem::take(&mut self.signature.candidates);
        self.signature = build_signature(family, candidate_sigs, rule);
    }

    fn display(&self) -> FontDisplay {
        self.signature.display
    }

    fn is_blocking_load(&self) -> bool {
        match self.state {
            FaceRuntimeState::WaitingRemote { limit, .. } => {
                display_period_for(self.display(), limit) != AuthorFontDisplayPeriod::Failure
            }
            FaceRuntimeState::WaitingBinary { .. } => true,
            FaceRuntimeState::Unloaded
            | FaceRuntimeState::Loaded { .. }
            | FaceRuntimeState::Failed { .. } => false,
        }
    }

    fn remote_key(&self) -> Option<&FontCacheKey> {
        match &self.state {
            FaceRuntimeState::WaitingRemote { key, .. } => Some(key),
            FaceRuntimeState::Loaded { remote_key, .. } => remote_key.as_ref(),
            FaceRuntimeState::Unloaded
            | FaceRuntimeState::WaitingBinary { .. }
            | FaceRuntimeState::Failed { .. } => None,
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
            FaceRuntimeState::WaitingBinary { .. } => (
                AuthorFontState::Loading,
                display_period_for(self.display(), LoadLimitState::UnderLimit),
            ),
            FaceRuntimeState::Loaded {
                blob,
                index,
                display_failed,
                ..
            } => (
                AuthorFontState::Loaded {
                    blob: blob.clone(),
                    index: *index,
                },
                if *display_failed {
                    AuthorFontDisplayPeriod::Failure
                } else {
                    AuthorFontDisplayPeriod::Swap
                },
            ),
            FaceRuntimeState::Failed { .. } => {
                (AuthorFontState::Failed, AuthorFontDisplayPeriod::Failure)
            }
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

#[derive(Default)]
struct DocumentFontsState {
    rules: Vec<Arc<FontFaceRule>>,
    faces: Vec<DocumentFace>,
    /// Script-constructed `FontFace` instances owned by this document, keyed
    /// by monotonic renderer `face_id` (present whether attached or orphaned).
    script_faces: HashMap<u64, DocumentFace>,
    /// Attached script-constructed faces appended after `faces` in insertion
    /// order; each entry stores `(owner_document, face_id)` to support adding
    /// a script face across same-renderer documents.
    script_order: Vec<(NodeId, u64)>,
    snapshot: Option<Arc<DocumentFontSet>>,
}

impl DocumentFontsState {
    fn is_empty(&self) -> bool {
        self.rules.is_empty()
            && self.faces.is_empty()
            && self.script_faces.is_empty()
            && self.script_order.is_empty()
    }

    fn referenced_keys(&self) -> HashSet<FontCacheKey> {
        self.faces
            .iter()
            .chain(self.script_faces.values())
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

/// A font a document's face asked for without a request of its own to tell the
/// document's `performance` of it: found in the cache that its origin's
/// documents share, or refused by its policy.
pub(crate) struct EndedFont {
    document: NodeId,
    url: String,
    start: Instant,
    end: Instant,
    /// What a page may know of the response that brought it.
    response: Option<Box<dom::ResourceTiming>>,
}

impl EndedFont {
    pub(crate) fn ended(self) -> dom::EndedLoad {
        dom::EndedLoad::unknown(
            self.document,
            self.url,
            dom::ResourceInitiator::Css,
            self.start,
            self.end,
        )
        .found_as(self.response.as_deref())
    }
}

struct CacheEntry {
    state: CacheEntryState,
    waiters: Vec<(NodeId, u64)>,
    refs: NodeIdHashSet,
    /// The document whose face asked for it first: whose policies its
    /// request's redirects are asked of.
    requester: NodeId,
    /// The documents that found it on its way, and when, till its response
    /// comes: told of it then.
    joined: Vec<(NodeId, Instant)>,
    /// What a page may know of that response, once it came.
    response: Option<Box<dom::ResourceTiming>>,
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
    by_binary_decode: HashMap<u64, (NodeId, u64)>,
    queued_fetches: Vec<QueuedFontFetch>,
    queued_binary_decodes: Vec<(u64, Vec<u8>)>,
    queued_timers: Vec<QueuedFontTimer>,
    orphan_cancels: Vec<OrphanFontFetch>,
    font_api_active: NodeIdHashSet,
    pending_rules_synced: NodeIdHashSet,
    pending_status_changes: Vec<dom_api::FontFaceStatusChange>,
    pending_recheck_load: bool,
    /// Each document's Content Security Policies, of those that have
    /// some, as its view last styled it (`set_content_security_policies`):
    /// what a face's `src` is asked of, where no `Cx` is at hand.
    policies: NodeIdHashMap<Arc<[site::csp::Policy]>>,
    /// Violations of them found since the renderer last took them
    /// (`take_csp_violations`), to tell each document.
    csp_violations: Vec<(NodeId, Vec<site::csp::Violation>)>,
    /// What the documents' `performance` is to be told of
    /// (`take_ended_fonts`).
    ended_fonts: Vec<EndedFont>,
    /// Documents that prohibit mixed security contexts, mapped to their URL
    /// for Mixed Content console errors when `@font-face` / `FontFace` tries
    /// an insecure remote source.
    prohibits_mixed: NodeIdHashMap<String>,
    /// Each document's effective `InsecureRequestPolicy` (`upgrade-insecure-requests`
    /// / `block-all-mixed-content`), applied to remote font sources before CSP
    /// and Mixed Content checks.
    insecure_requests_policy: NodeIdHashMap<site::mixed_content::InsecureRequestPolicy>,
    /// Mixed Content security console notes queued during font candidate
    /// selection, drained by `start_font_fetches`.
    mixed_content_notes: Vec<dom::ConsoleNote>,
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
            by_binary_decode: HashMap::new(),
            queued_fetches: Vec::new(),
            queued_binary_decodes: Vec::new(),
            queued_timers: Vec::new(),
            orphan_cancels: Vec::new(),
            font_api_active: NodeIdHashSet::default(),
            pending_rules_synced: NodeIdHashSet::default(),
            pending_status_changes: Vec::new(),
            pending_recheck_load: false,
            policies: NodeIdHashMap::default(),
            csp_violations: Vec::new(),
            ended_fonts: Vec::new(),
            prohibits_mixed: NodeIdHashMap::default(),
            insecure_requests_policy: NodeIdHashMap::default(),
            mixed_content_notes: Vec::new(),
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

    /// Evicts completed (`Loaded` or `Failed`) cached font resources whose URL
    /// belongs to `origin` (for `Clear-Site-Data: "cache"` / `"*"`), leaving
    /// in-flight fetches/decodes and active `DocumentFontSet` snapshots intact.
    pub(crate) fn clear_loaded_cache_for_origin(&mut self, origin: &url::Origin) {
        if !origin.is_tuple() {
            return;
        }
        self.entries.retain(|key, entry| {
            let completed = matches!(
                entry.state,
                CacheEntryState::Loaded(_) | CacheEntryState::Failed
            );
            let same_origin = url::Url::parse(&key.url).is_ok_and(|url| url.origin() == *origin);
            !(completed && same_origin)
        });
    }

    pub(crate) fn snapshot(&self, document: NodeId) -> Option<Arc<DocumentFontSet>> {
        self.documents.get(&document)?.snapshot.clone()
    }

    pub(crate) fn has_pending_load(&self, document: NodeId) -> bool {
        let Some(doc) = self.documents.get(&document) else {
            return false;
        };
        doc.faces.iter().any(DocumentFace::is_blocking_load)
            || doc.script_order.iter().any(|&(owner, id)| {
                self.documents
                    .get(&owner)
                    .and_then(|owner_doc| owner_doc.script_faces.get(&id))
                    .is_some_and(DocumentFace::is_blocking_load)
            })
    }

    pub(crate) fn owns_request(&self, request_id: u64) -> bool {
        self.by_request.contains_key(&request_id)
    }

    pub(crate) fn document_ids(&self) -> Vec<NodeId> {
        self.documents.keys().copied().collect()
    }

    pub(crate) fn has_queued_work(&self) -> bool {
        !self.queued_fetches.is_empty()
            || !self.queued_binary_decodes.is_empty()
            || !self.queued_timers.is_empty()
            || !self.orphan_cancels.is_empty()
            || !self.pending_rules_synced.is_empty()
            || !self.pending_status_changes.is_empty()
            || !self.csp_violations.is_empty()
            || !self.mixed_content_notes.is_empty()
            || self.pending_recheck_load
    }

    /// `document`'s Content Security Policies, as of now: its faces'
    /// remote sources are asked of them as each is tried.
    pub(crate) fn set_content_security_policies(
        &mut self,
        document: NodeId,
        policies: Arc<[site::csp::Policy]>,
    ) {
        if policies.is_empty() {
            self.policies.remove(&document);
        } else {
            self.policies.insert(document, policies);
        }
    }

    /// The violations of documents' policies found since the last call,
    /// by document, in the order found.
    pub(crate) fn take_csp_violations(&mut self) -> Vec<(NodeId, Vec<site::csp::Violation>)> {
        std::mem::take(&mut self.csp_violations)
    }

    /// Updates whether `document` prohibits mixed security contexts (and its
    /// URL for console reporting) before evaluating font sources.
    pub(crate) fn set_mixed_content_context(
        &mut self,
        document: NodeId,
        prohibits: bool,
        document_url: String,
    ) {
        if prohibits {
            self.prohibits_mixed.insert(document, document_url);
        } else {
            self.prohibits_mixed.remove(&document);
        }
    }

    /// Updates `document`'s effective `InsecureRequestPolicy` before evaluating
    /// font sources.
    pub(crate) fn set_insecure_requests_policy(
        &mut self,
        document: NodeId,
        policy: site::mixed_content::InsecureRequestPolicy,
    ) {
        if policy == site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE {
            self.insecure_requests_policy.remove(&document);
        } else {
            self.insecure_requests_policy.insert(document, policy);
        }
    }

    /// Drains Mixed Content console errors queued during font candidate
    /// selection.
    pub(crate) fn take_mixed_content_notes(&mut self) -> Vec<dom::ConsoleNote> {
        std::mem::take(&mut self.mixed_content_notes)
    }

    /// The document whose policies request `request_id`'s redirects are
    /// asked of, and the URL it asked for, while it is in flight.
    pub(crate) fn requester_of(&self, request_id: u64) -> Option<(NodeId, &str)> {
        let key = self.by_request.get(&request_id)?;
        let entry = self.entries.get(key)?;
        Some((entry.requester, key.url.as_str()))
    }

    pub(crate) fn take_binary_decodes(&mut self) -> Vec<(u64, Vec<u8>)> {
        std::mem::take(&mut self.queued_binary_decodes)
    }

    pub(crate) fn take_pending_recheck_load(&mut self) -> bool {
        std::mem::take(&mut self.pending_recheck_load)
    }

    pub(crate) fn take_api_updates(&mut self) -> dom_api::FontLoadingUpdates {
        let synced_docs: Vec<NodeId> = self.pending_rules_synced.drain().collect();
        let rules_synced = synced_docs
            .into_iter()
            .filter(|doc| self.font_api_active.contains(doc))
            .map(|doc| (doc, self.css_connected_inputs(doc)))
            .collect();
        let status_changes = std::mem::take(&mut self.pending_status_changes);
        dom_api::FontLoadingUpdates {
            rules_synced,
            status_changes,
        }
    }

    pub(crate) fn has_css_rules_update(&self, document: NodeId) -> bool {
        self.pending_rules_synced.contains(&document)
    }

    pub(crate) fn sync_css_connected(
        &mut self,
        document: NodeId,
    ) -> Vec<dom::CssConnectedFaceInput> {
        self.font_api_active.insert(document);
        self.pending_rules_synced.remove(&document);
        self.css_connected_inputs(document)
    }

    pub(crate) fn register_script_face(
        &mut self,
        document: NodeId,
        rule: FontFaceRule,
        binary: Option<Vec<u8>>,
    ) -> u64 {
        self.font_api_active.insert(document);
        let id = self.next_face_id.get_next();
        let binary_decode_id = binary.map(|bytes| {
            let decode_id = self.next_decode_id.get_next();
            self.by_binary_decode.insert(decode_id, (document, id));
            self.queued_binary_decodes.push((decode_id, bytes));
            decode_id
        });
        let face = DocumentFace::from_script_rule(id, &rule, binary_decode_id);
        self.documents
            .entry(document)
            .or_default()
            .script_faces
            .insert(id, face);
        id
    }

    pub(crate) fn attach_script_face(
        &mut self,
        document: NodeId,
        owner_document: NodeId,
        runtime_id: u64,
    ) -> bool {
        self.font_api_active.insert(document);
        if !self
            .documents
            .get(&owner_document)
            .is_some_and(|doc| doc.script_faces.contains_key(&runtime_id))
        {
            return false;
        }
        let doc = self.documents.entry(document).or_default();
        let entry = (owner_document, runtime_id);
        if doc.script_order.contains(&entry) {
            return false;
        }
        doc.script_order.push(entry);
        self.rebuild_snapshot(document);
        true
    }

    pub(crate) fn detach_script_face(&mut self, document: NodeId, runtime_id: u64) -> bool {
        let removed = self.documents.get_mut(&document).and_then(|doc| {
            let pos = doc
                .script_order
                .iter()
                .position(|&(_, id)| id == runtime_id)?;
            Some(doc.script_order.remove(pos))
        });
        let Some((owner, id)) = removed else {
            return false;
        };
        if self
            .documents
            .get(&owner)
            .and_then(|doc| doc.script_faces.get(&id))
            .is_some_and(DocumentFace::is_blocking_load)
        {
            self.pending_recheck_load = true;
        }
        if self
            .documents
            .get(&document)
            .is_some_and(DocumentFontsState::is_empty)
        {
            self.documents.remove(&document);
        } else {
            self.rebuild_snapshot(document);
        }
        true
    }

    pub(crate) fn clear_script_faces(&mut self, document: NodeId) -> bool {
        let removed = self
            .documents
            .get_mut(&document)
            .map(|doc| std::mem::take(&mut doc.script_order))
            .unwrap_or_default();
        if removed.is_empty() {
            return false;
        }
        if removed.iter().any(|&(owner, id)| {
            self.documents
                .get(&owner)
                .and_then(|doc| doc.script_faces.get(&id))
                .is_some_and(DocumentFace::is_blocking_load)
        }) {
            self.pending_recheck_load = true;
        }
        if self
            .documents
            .get(&document)
            .is_some_and(DocumentFontsState::is_empty)
        {
            self.documents.remove(&document);
        } else {
            self.rebuild_snapshot(document);
        }
        true
    }

    pub(crate) fn update_face_descriptors(
        &mut self,
        document: NodeId,
        runtime_id: u64,
        rule: Arc<FontFaceRule>,
    ) -> Vec<NodeId> {
        let timer_info = {
            let Some(doc) = self.documents.get_mut(&document) else {
                return Vec::new();
            };
            let (face, old_css_rule) =
                if let Some(face) = doc.faces.iter_mut().find(|face| face.id == runtime_id) {
                    let old_rule = face.rule.clone();
                    face.apply_descriptor_rule(&rule, true);
                    (face, old_rule)
                } else if let Some(face) = doc.script_faces.get_mut(&runtime_id) {
                    face.apply_descriptor_rule(&rule, false);
                    (face, None)
                } else {
                    return Vec::new();
                };
            let new_display = face.display();
            let waiting = match face.state {
                FaceRuntimeState::WaitingRemote {
                    started_at, limit, ..
                } => Some((started_at, limit, new_display)),
                _ => None,
            };
            if let Some(old_rule) = old_css_rule
                && let Some(slot) = doc
                    .rules
                    .iter_mut()
                    .find(|entry| Arc::ptr_eq(entry, &old_rule))
            {
                *slot = rule;
            }
            waiting
        };
        let attached = self.attached_documents_for(document, runtime_id);
        if let Some((started_at, limit, new_display)) = timer_info {
            if let Some((next_limit, offset)) =
                next_limit_transition(new_display, limit, self.short_limit, self.long_limit)
                && let Some(at) = started_at.checked_add(offset)
            {
                self.queued_timers.push(QueuedFontTimer {
                    document,
                    face_id: runtime_id,
                    limit: next_limit,
                    at,
                });
            }
            if display_period_for(new_display, limit) == AuthorFontDisplayPeriod::Failure
                && !attached.is_empty()
            {
                self.pending_recheck_load = true;
            }
        }
        for &doc_id in &attached {
            self.rebuild_snapshot(doc_id);
        }
        attached
    }

    pub(crate) fn load_face(
        &mut self,
        document: NodeId,
        runtime_id: u64,
        origin: &FontOriginKey,
        now: Instant,
        mut lookup_local: impl FnMut(&str) -> Option<(Blob<u8>, u32)>,
    ) -> (
        dom::FontFaceLoadStatus,
        Option<dom::FontFaceErrorKind>,
        Vec<NodeId>,
    ) {
        let is_unloaded = {
            let Some(face) = self.face_mut(document, runtime_id) else {
                return (dom::FontFaceLoadStatus::Unloaded, None, Vec::new());
            };
            face.explicit_load = true;
            if !matches!(face.state, FaceRuntimeState::Unloaded) {
                let (status, rejection) = face.state.api_status();
                return (status, rejection, Vec::new());
            }
            true
        };
        let _ = is_unloaded;
        let (changed, _) =
            self.advance_face(document, runtime_id, origin, now, &mut lookup_local, false);
        let (status, rejection) = self
            .face(document, runtime_id)
            .map_or((dom::FontFaceLoadStatus::Unloaded, None), |face| {
                face.state.api_status()
            });
        let affected = if changed {
            let docs = self.attached_documents_for(document, runtime_id);
            for &doc_id in &docs {
                self.rebuild_snapshot(doc_id);
            }
            docs
        } else {
            Vec::new()
        };
        (status, rejection, affected)
    }

    pub(crate) fn match_attached_faces(
        &self,
        document: NodeId,
        families: &[&str],
        attrs: text::Attributes,
        text: &str,
    ) -> Vec<u64> {
        let Some(snapshot) = self.snapshot(document) else {
            return Vec::new();
        };
        snapshot.match_font_faces(families, attrs, text)
    }

    pub(crate) fn take_loading_status_changes(
        &mut self,
        document: NodeId,
    ) -> Vec<dom_api::FontFaceStatusChange> {
        let mut taken = Vec::new();
        self.pending_status_changes.retain(|change| {
            if change.document == document && change.status == dom::FontFaceLoadStatus::Loading {
                taken.push(*change);
                false
            } else {
                true
            }
        });
        taken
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
    /// cascade order), matching prior faces by `Arc::ptr_eq` first and falling
    /// back to structural descriptors so identity and runtime state survive
    /// unrelated stylesheet mutations. Returns `true` when the snapshot changed.
    pub(crate) fn sync_rules(&mut self, document: NodeId, rules: Vec<Arc<FontFaceRule>>) -> bool {
        let _part = memory::part(Part::Fonts);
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
            let had_css = self
                .documents
                .get(&document)
                .is_some_and(|doc| !doc.rules.is_empty() || !doc.faces.is_empty());
            if !had_css {
                return false;
            }
            let keep_keys = if let Some(doc) = self.documents.get_mut(&document) {
                doc.rules.clear();
                doc.faces.clear();
                (!doc.is_empty()).then(|| doc.referenced_keys())
            } else {
                None
            };
            if let Some(keep) = keep_keys {
                self.rebuild_snapshot(document);
                self.prune_document_refs(document, Some(&keep));
            } else {
                self.documents.remove(&document);
                self.prune_document_refs(document, None);
            }
            if self.font_api_active.contains(&document) {
                self.pending_rules_synced.insert(document);
            }
            return true;
        }
        let existing = self.documents.remove(&document).unwrap_or_default();
        let mut previous_faces: Vec<Option<DocumentFace>> =
            existing.faces.into_iter().map(Some).collect();
        let mut parsed: Vec<Option<(Arc<FontFaceRule>, DocumentFace)>> = rules
            .iter()
            .map(|rule| DocumentFace::from_rule(0, rule).map(|face| (Arc::clone(rule), face)))
            .collect();
        let mut matched: Vec<Option<DocumentFace>> = (0..rules.len()).map(|_| None).collect();
        for (idx, entry) in parsed.iter().enumerate() {
            let Some((rule, _)) = entry else {
                continue;
            };
            if let Some(slot) = previous_faces.iter_mut().find(|slot| {
                slot.as_ref()
                    .and_then(|old| old.rule.as_ref())
                    .is_some_and(|old_rule| Arc::ptr_eq(old_rule, rule))
            }) {
                matched[idx] = slot.take();
            }
        }
        for (idx, entry) in parsed.iter_mut().enumerate() {
            if matched[idx].is_some() {
                continue;
            }
            let Some((rule, mut fresh)) = entry.take() else {
                continue;
            };
            if let Some(slot) = previous_faces.iter_mut().find(|slot| {
                slot.as_ref()
                    .is_some_and(|old| old.signature == fresh.signature)
            }) && let Some(mut reused) = slot.take()
            {
                reused.rule = Some(rule);
                matched[idx] = Some(reused);
            } else {
                fresh.id = self.next_face_id.get_next();
                matched[idx] = Some(fresh);
            }
        }
        let faces = matched.into_iter().flatten().collect();
        let state = DocumentFontsState {
            rules,
            faces,
            script_faces: existing.script_faces,
            script_order: existing.script_order,
            snapshot: None,
        };
        let keep_keys = state.referenced_keys();
        self.documents.insert(document, state);
        self.rebuild_snapshot(document);
        self.prune_document_refs(document, Some(&keep_keys));
        if self.font_api_active.contains(&document) {
            self.pending_rules_synced.insert(document);
        }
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
        let mut dirty_docs = NodeIdHashSet::default();
        for &face_id in face_ids {
            let Some(owner_doc) = self.owner_of_attached_face(document, face_id) else {
                continue;
            };
            let is_unloaded = self
                .face(owner_doc, face_id)
                .is_some_and(|face| matches!(face.state, FaceRuntimeState::Unloaded));
            if !is_unloaded {
                continue;
            }
            let (changed, sync_resolved) =
                self.advance_face(owner_doc, face_id, origin, now, &mut lookup_local, true);
            if changed {
                for doc_id in self.attached_documents_for(owner_doc, face_id) {
                    dirty_docs.insert(doc_id);
                }
            }
            outcome.snapshot_changed |= changed;
            outcome.sync_resolved |= sync_resolved;
        }
        for doc_id in dirty_docs {
            self.rebuild_snapshot(doc_id);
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

    /// The fonts the documents' `performance` is to be told of, taken: those
    /// that no request of theirs brought.
    pub(crate) fn take_ended_fonts(&mut self) -> Vec<EndedFont> {
        std::mem::take(&mut self.ended_fonts)
    }

    /// `document`'s face, of a stylesheet that it may be told of, asked for
    /// the font at `url` at `start`, over at `end` with `response`.
    fn font_ended(
        &mut self,
        document: NodeId,
        url: &str,
        (start, end): (Instant, Instant),
        response: Option<Box<dom::ResourceTiming>>,
    ) {
        if dom::EndedLoad::tells_of(url) {
            self.ended_fonts.push(EndedFont {
                document,
                url: url.to_owned(),
                start,
                end,
                response,
            });
        }
    }

    /// The response of request `request_id` came, or its load failed: what a
    /// page may know of it, `response`, which the documents that waited for it
    /// too are told.
    pub(crate) fn response_came(
        &mut self,
        request_id: u64,
        response: Option<Box<dom::ResourceTiming>>,
        now: Instant,
    ) {
        let Some(key) = self.by_request.get(&request_id).cloned() else {
            return;
        };
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        entry.response.clone_from(&response);
        for (document, start) in std::mem::take(&mut entry.joined) {
            self.font_ended(document, &key.url, (start, now), response.clone());
        }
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
        if let Some((owner_doc, face_id)) = self.by_binary_decode.remove(&decode_id) {
            return self.finish_binary_decode(owner_doc, face_id, decode_id, bytes);
        }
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
            let display_failed = {
                let Some(face) = self.face_mut(doc_id, face_id) else {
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
                let display_failed =
                    display_period_for(face.display(), *limit) == AuthorFontDisplayPeriod::Failure;
                // Keep the decoded binary cached and expose `"loaded"` to the
                // Font Loading API even when the swap window already elapsed;
                // `display_failed` stops layout from swapping text late.
                face.state = FaceRuntimeState::Loaded {
                    blob: blob.clone(),
                    index: 0,
                    remote_key: Some(key.clone()),
                    display_failed,
                };
                display_failed
            };
            self.record_status_change(doc_id, face_id, dom::FontFaceLoadStatus::Loaded, None, true);
            if !display_failed {
                let attached = self.attached_documents_for(doc_id, face_id);
                if !attached.is_empty() {
                    dirty_docs.extend(attached);
                    update.recheck_load = true;
                }
            }
        }
        for doc_id in dirty_docs {
            self.rebuild_snapshot(doc_id);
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

    fn finish_binary_decode(
        &mut self,
        owner_doc: NodeId,
        face_id: u64,
        decode_id: u64,
        bytes: Option<Vec<u8>>,
    ) -> WebFontUpdate {
        let mut update = WebFontUpdate::default();
        let (status, rejection) = {
            let Some(face) = self.face_mut(owner_doc, face_id) else {
                return update;
            };
            if !matches!(face.state, FaceRuntimeState::WaitingBinary { decode_id: id } if id == decode_id)
            {
                return update;
            }
            match bytes {
                Some(decoded_bytes) => {
                    face.state = FaceRuntimeState::Loaded {
                        blob: Blob::new(Arc::new(decoded_bytes)),
                        index: 0,
                        remote_key: None,
                        display_failed: false,
                    };
                    (dom::FontFaceLoadStatus::Loaded, None)
                }
                None => {
                    let error = dom::FontFaceErrorKind::SyntaxError;
                    face.state = FaceRuntimeState::Failed { error };
                    (dom::FontFaceLoadStatus::Error, Some(error))
                }
            }
        };
        self.record_status_change(owner_doc, face_id, status, rejection, true);
        let attached = self.attached_documents_for(owner_doc, face_id);
        if !attached.is_empty() {
            for doc_id in attached {
                self.rebuild_snapshot(doc_id);
                update.affected_documents.push(doc_id);
            }
            update.recheck_load = true;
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
        let short_limit = self.short_limit;
        let long_limit = self.long_limit;
        let (old_period, new_period, next_timer) = {
            let Some(face) = self.face_mut(document, face_id) else {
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
            let next_timer = next_limit_transition(display, *limit, short_limit, long_limit)
                .and_then(|(next_limit, offset)| {
                    started_at.checked_add(offset).map(|at| QueuedFontTimer {
                        document,
                        face_id,
                        limit: next_limit,
                        at,
                    })
                });
            (old_period, new_period, next_timer)
        };
        if let Some(timer) = next_timer {
            self.queued_timers.push(timer);
        }
        if old_period != new_period {
            let attached = self.attached_documents_for(document, face_id);
            if !attached.is_empty() {
                for doc_id in attached {
                    self.rebuild_snapshot(doc_id);
                    update.affected_documents.push(doc_id);
                }
                if new_period == AuthorFontDisplayPeriod::Failure {
                    update.recheck_load = true;
                }
            }
        }
        update
    }

    /// Drops `document`'s state and releases all of its cache references,
    /// recording any orphaned in-flight browser fetches for cancellation.
    /// Returns `true` if the document previously had tracked `@font-face` state.
    pub(crate) fn release_document(&mut self, document: NodeId) -> bool {
        let removed = self.documents.remove(&document).is_some();
        self.policies.remove(&document);
        self.csp_violations.retain(|(owner, _)| *owner != document);
        self.prohibits_mixed.remove(&document);
        self.insecure_requests_policy.remove(&document);
        self.mixed_content_notes
            .retain(|note| note.document != Some(document));
        self.font_api_active.remove(&document);
        self.pending_rules_synced.remove(&document);
        self.pending_status_changes
            .retain(|change| change.document != document);
        self.by_binary_decode
            .retain(|_, &mut (owner, _)| owner != document);
        self.queued_binary_decodes
            .retain(|(decode_id, _)| self.by_binary_decode.contains_key(decode_id));
        let mut cross_dirty = Vec::new();
        for (&other_id, doc) in &mut self.documents {
            let before = doc.script_order.len();
            doc.script_order.retain(|&(owner, _)| owner != document);
            if doc.script_order.len() != before {
                cross_dirty.push(other_id);
            }
        }
        for other_id in cross_dirty {
            self.rebuild_snapshot(other_id);
        }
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
            let waiting_info = self
                .face(doc_id, face_id)
                .and_then(|face| match &face.state {
                    FaceRuntimeState::WaitingRemote { key: k, limit, .. } if k == key => Some((
                        display_period_for(face.display(), *limit),
                        face.explicit_load,
                    )),
                    _ => None,
                });
            let Some((period, explicit_load)) = waiting_info else {
                continue;
            };
            if period == AuthorFontDisplayPeriod::Failure && !explicit_load {
                // Swap window already elapsed for a passive layout-triggered
                // face: stop advancing backup URLs, yet settle the JS status
                // with `NetworkError` so `face.loaded` never stays pending.
                let error = dom::FontFaceErrorKind::NetworkError;
                if let Some(face) = self.face_mut(doc_id, face_id) {
                    face.state = FaceRuntimeState::Failed { error };
                }
                self.record_status_change(
                    doc_id,
                    face_id,
                    dom::FontFaceLoadStatus::Error,
                    Some(error),
                    true,
                );
                continue;
            }
            let (changed, sync_resolved) =
                self.advance_face(doc_id, face_id, &key.origin, now, &mut lookup_local, true);
            if changed && period != AuthorFontDisplayPeriod::Failure {
                let attached = self.attached_documents_for(doc_id, face_id);
                if !attached.is_empty() {
                    dirty_docs.extend(attached);
                    if sync_resolved {
                        update.recheck_load = true;
                    }
                }
            }
        }
        for doc_id in dirty_docs {
            self.rebuild_snapshot(doc_id);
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
        notify_owner: bool,
    ) -> (bool, bool) {
        let Some((display, prev_started)) = self.face(document, face_id).map(|face| {
            let started = match face.state {
                FaceRuntimeState::WaitingRemote {
                    started_at, limit, ..
                } => Some((started_at, limit)),
                _ => None,
            };
            (face.display(), started)
        }) else {
            return (false, false);
        };
        let display_failed = prev_started.is_some_and(|(_, limit)| {
            display_period_for(display, limit) == AuthorFontDisplayPeriod::Failure
        });
        loop {
            let next = {
                let Some(face) = self.face_mut(document, face_id) else {
                    return (false, false);
                };
                let candidate = face.candidates.get(face.next_candidate).cloned();
                if candidate.is_some() {
                    face.next_candidate = face.next_candidate.saturating_add(1);
                }
                candidate
            };
            let Some(candidate) = next else {
                let error = dom::FontFaceErrorKind::NetworkError;
                if let Some(face) = self.face_mut(document, face_id) {
                    face.state = FaceRuntimeState::Failed { error };
                }
                self.record_status_change(
                    document,
                    face_id,
                    dom::FontFaceLoadStatus::Error,
                    Some(error),
                    notify_owner,
                );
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
                                display_failed,
                            };
                        }
                        self.record_status_change(
                            document,
                            face_id,
                            dom::FontFaceLoadStatus::Loaded,
                            None,
                            notify_owner,
                        );
                        return (true, true);
                    }
                }
                FontCandidate::Remote {
                    url,
                    referrer,
                    referrer_policy,
                    origin_clean,
                } => {
                    // W3C Upgrade Insecure Requests §4.1 before CSP (`font-src`)
                    // and Mixed Content Level 2 §4.3. Keep the pre-upgrade URL
                    // so `Content-Security-Policy-Report-Only` checks it (UIR §3.4).
                    let insecure_policy = self
                        .insecure_requests_policy
                        .get(&document)
                        .copied()
                        .unwrap_or(
                        site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
                    );
                    let upgrade_if_insecure = insecure_policy.upgrades_insecure_requests();
                    let mut pre_upgrade_url: Option<url::Url> = None;
                    let url = if let Ok(parsed) = url::Url::parse(&url)
                        && site::mixed_content::should_upgrade_insecure_request(
                            insecure_policy,
                            &parsed,
                        )
                        && let Some(upgraded) = site::mixed_content::upgrade_insecure_url(&parsed)
                    {
                        pre_upgrade_url = Some(parsed);
                        upgraded.to_string()
                    } else {
                        url
                    };
                    // Its document's Content Security Policy (`font-src`),
                    // before the cache an origin's documents share is
                    // looked at: a font another document was allowed isn't
                    // one this one is. One refused fails as a source that
                    // can't be had: the next is tried. A URL that doesn't
                    // parse is let through: its load fails by itself.
                    if let Some(policies) = self.policies.get(&document)
                        && let Ok(parsed) = url::Url::parse(&url)
                    {
                        let violations = site::csp::violations_of_request_with_pre_upgrade(
                            policies,
                            site::csp::RequestDestination::Font,
                            &site::csp::FetchMetadata::default(),
                            &parsed,
                            &parsed,
                            pre_upgrade_url.as_ref(),
                            false,
                        );
                        if !violations.is_empty() {
                            let blocked = violations.iter().any(site::csp::Violation::blocks);
                            self.csp_violations.push((document, violations));
                            if blocked {
                                if origin_clean {
                                    self.font_ended(document, &url, (now, now), None);
                                }
                                continue;
                            }
                        }
                    }
                    // Mixed Content Level 2 §4.3 after CSP (`font-src`) and
                    // before consulting the shared font cache.
                    if let Some(page_url) = self.prohibits_mixed.get(&document)
                        && let Ok(parsed) = url::Url::parse(&url)
                        && site::mixed_content::is_blocked_mixed_content(true, &parsed)
                    {
                        let text = site::mixed_content::blocked_message(
                            page_url,
                            site::mixed_content::ResourceKind::Font,
                            &parsed,
                        );
                        self.mixed_content_notes.push(dom::ConsoleNote {
                            document: Some(document),
                            source: dom::ConsoleSource::Security,
                            level: dom::ConsoleLevel::Error,
                            text,
                            url: page_url.clone(),
                            line: None,
                        });
                        if origin_clean {
                            self.font_ended(document, &url, (now, now), None);
                        }
                        continue;
                    }
                    let key = FontCacheKey {
                        url,
                        origin: origin.clone(),
                    };
                    if let Some(entry) = self.entries.get_mut(&key) {
                        // Told of once: as Chrome's documents each have what
                        // they loaded.
                        let told = entry.refs.insert(document) && origin_clean;
                        if told
                            && matches!(
                                entry.state,
                                CacheEntryState::Queued | CacheEntryState::Fetching { .. }
                            )
                        {
                            entry.joined.push((document, now));
                        }
                        let here = told
                            && matches!(
                                entry.state,
                                CacheEntryState::Decoding { .. } | CacheEntryState::Loaded(_)
                            );
                        let response = entry.response.clone().filter(|_| here);
                        match &entry.state {
                            CacheEntryState::Loaded(blob) => {
                                let blob = blob.clone();
                                if here {
                                    self.font_ended(document, &key.url, (now, now), response);
                                }
                                if let Some(face) = self.face_mut(document, face_id) {
                                    face.state = FaceRuntimeState::Loaded {
                                        blob,
                                        index: 0,
                                        remote_key: Some(key),
                                        display_failed,
                                    };
                                }
                                self.record_status_change(
                                    document,
                                    face_id,
                                    dom::FontFaceLoadStatus::Loaded,
                                    None,
                                    notify_owner,
                                );
                                return (true, true);
                            }
                            CacheEntryState::Failed => continue,
                            CacheEntryState::Queued
                            | CacheEntryState::Fetching { .. }
                            | CacheEntryState::Decoding { .. } => {
                                if !entry.waiters.contains(&(document, face_id)) {
                                    entry.waiters.push((document, face_id));
                                }
                                if here {
                                    self.font_ended(document, &key.url, (now, now), response);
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
                                requester: document,
                                joined: Vec::new(),
                                response: None,
                            },
                        );
                        self.queued_fetches.push(QueuedFontFetch {
                            document,
                            key: key.clone(),
                            referrer,
                            referrer_policy,
                            origin_clean,
                            upgrade_if_insecure,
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
                    if prev_started.is_none() {
                        self.record_status_change(
                            document,
                            face_id,
                            dom::FontFaceLoadStatus::Loading,
                            None,
                            notify_owner,
                        );
                    }
                    return (true, false);
                }
            }
        }
    }

    fn css_connected_inputs(&self, document: NodeId) -> Vec<dom::CssConnectedFaceInput> {
        let Some(doc) = self.documents.get(&document) else {
            return Vec::new();
        };
        doc.faces
            .iter()
            .filter_map(|face| {
                let (status, rejection) = face.state.api_status();
                Some(dom::CssConnectedFaceInput {
                    runtime_id: face.id,
                    rule: Arc::clone(face.rule.as_ref()?),
                    status,
                    rejection,
                })
            })
            .collect()
    }

    fn record_status_change(
        &mut self,
        owner_doc: NodeId,
        runtime_id: u64,
        status: dom::FontFaceLoadStatus,
        rejection: Option<dom::FontFaceErrorKind>,
        notify_owner: bool,
    ) {
        if notify_owner && self.font_api_active.contains(&owner_doc) {
            self.pending_status_changes
                .push(dom_api::FontFaceStatusChange {
                    document: owner_doc,
                    runtime_id,
                    status,
                    rejection,
                });
        }
        for doc_id in self.attached_documents_for(owner_doc, runtime_id) {
            if doc_id != owner_doc && self.font_api_active.contains(&doc_id) {
                self.pending_status_changes
                    .push(dom_api::FontFaceStatusChange {
                        document: doc_id,
                        runtime_id,
                        status,
                        rejection,
                    });
            }
        }
    }

    fn owner_of_attached_face(&self, document: NodeId, face_id: u64) -> Option<NodeId> {
        let doc = self.documents.get(&document)?;
        if doc.faces.iter().any(|face| face.id == face_id) {
            return Some(document);
        }
        doc.script_order
            .iter()
            .find_map(|&(owner, id)| (id == face_id).then_some(owner))
    }

    fn attached_documents_for(&self, owner_doc: NodeId, face_id: u64) -> Vec<NodeId> {
        if self
            .documents
            .get(&owner_doc)
            .is_some_and(|doc| doc.faces.iter().any(|face| face.id == face_id))
        {
            return vec![owner_doc];
        }
        let target = (owner_doc, face_id);
        self.documents
            .iter()
            .filter_map(|(&doc_id, doc)| doc.script_order.contains(&target).then_some(doc_id))
            .collect()
    }

    fn rebuild_snapshot(&mut self, document: NodeId) {
        let Some(doc) = self.documents.get(&document) else {
            return;
        };
        let mut author_faces: Vec<AuthorFontFace> =
            doc.faces.iter().map(DocumentFace::to_author_face).collect();
        for &(owner, id) in &doc.script_order {
            if let Some(face) = self
                .documents
                .get(&owner)
                .and_then(|owner_doc| owner_doc.script_faces.get(&id))
            {
                author_faces.push(face.to_author_face());
            }
        }
        let snapshot = if author_faces.is_empty() {
            None
        } else {
            let mut raw = self.next_snapshot_id.get_next();
            if raw == 0 {
                raw = self.next_snapshot_id.get_next();
            }
            let id = NonZeroU64::new(raw).expect("SequenceNumber yields non-zero after skipping 0");
            DocumentFontSet::new(id, author_faces)
        };
        if let Some(doc) = self.documents.get_mut(&document) {
            doc.snapshot = snapshot;
        }
    }

    fn face(&self, document: NodeId, face_id: u64) -> Option<&DocumentFace> {
        let doc = self.documents.get(&document)?;
        doc.faces
            .iter()
            .find(|face| face.id == face_id)
            .or_else(|| doc.script_faces.get(&face_id))
    }

    fn face_mut(&mut self, document: NodeId, face_id: u64) -> Option<&mut DocumentFace> {
        let doc = self.documents.get_mut(&document)?;
        if let Some(face) = doc.faces.iter_mut().find(|face| face.id == face_id) {
            return Some(face);
        }
        doc.script_faces.get_mut(&face_id)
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

    /// A face's remote source its document's `font-src` refuses is never
    /// fetched, nor taken from the cache another document of its origin
    /// filled: the next source is tried, and the violation is kept for the
    /// renderer to tell. A report-only policy's is told and refuses
    /// nothing. The first document to ask is whose policies a fetch's
    /// redirects are asked of.
    #[test]
    fn font_src_refuses_a_source_before_the_shared_cache() {
        let mut store = WebFontStore::default();
        let root = LocalFrameToken([3; 16]);
        let origin = FontOriginKey::Tuple("https://a.example".into());
        let now = Instant::now();
        let own = site::csp::SelfSource::new("https", "a.example", Some(443));
        let policy = |text: &str, disposition| -> Arc<[site::csp::Policy]> {
            Arc::from([site::csp::Policy::parse(
                text,
                disposition,
                site::csp::Delivery::Header,
                &own,
            )])
        };
        let rules = parse_rules(
            r#"@font-face { font-family: Brand; src: url("https://cdn.example/f.ttf"), url("own.ttf"); }"#,
        );

        // A document with no policy loads the CDN's font into the cache.
        let free = doc(20);
        store.sync_rules(free, rules.clone());
        store.set_content_security_policies(free, Arc::from([]));
        let ids = face_ids(&store, free);
        store.activate_faces(free, &ids, &origin, now, |_| None);
        let queued = store.take_queued_fetches_matching(|_| true);
        assert_eq!(queued.len(), 1);
        assert!(store.mark_fetch_sent(&queued[0].key, root, 600));
        assert_eq!(
            store.requester_of(600),
            Some((free, "https://cdn.example/f.ttf"))
        );
        let decode = store.begin_decode(600).unwrap();
        store.on_decoded(decode, Some(AHEM.to_vec()), now, |_| None);
        assert!(store.take_csp_violations().is_empty());

        // One of the same origin whose policy refuses the CDN doesn't get
        // it from the cache: its own is fetched.
        let strict = doc(21);
        store.sync_rules(strict, rules.clone());
        store.set_content_security_policies(
            strict,
            policy("font-src 'self'", site::csp::Disposition::Enforce),
        );
        let ids = face_ids(&store, strict);
        let outcome = store.activate_faces(strict, &ids, &origin, now, |_| None);
        assert!(!outcome.sync_resolved);
        let queued = store.take_queued_fetches_matching(|_| true);
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].key.url, "https://a.example/own.ttf");
        assert!(store.has_queued_work());
        let told = store.take_csp_violations();
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].0, strict);
        assert_eq!(told[0].1.len(), 1);
        assert_eq!(
            told[0].1[0].effective_directive,
            site::csp::Directive::FontSrc
        );
        assert_eq!(
            told[0].1[0].blocked.url().map(url::Url::as_str),
            Some("https://cdn.example/f.ttf")
        );

        // Report-only: told, and the cache's font taken.
        let reported = doc(22);
        store.sync_rules(reported, rules.clone());
        store.set_content_security_policies(
            reported,
            policy("font-src 'none'", site::csp::Disposition::Report),
        );
        let ids = face_ids(&store, reported);
        let outcome = store.activate_faces(reported, &ids, &origin, now, |_| None);
        assert!(outcome.sync_resolved);
        let told = store.take_csp_violations();
        assert_eq!(told.len(), 1);
        assert!(!told[0].1[0].blocks());

        // Every source refused: the face fails; policies set empty again
        // refuse nothing.
        let none = doc(23);
        store.sync_rules(none, rules);
        store.set_content_security_policies(
            none,
            policy("default-src 'none'", site::csp::Disposition::Enforce),
        );
        let ids = face_ids(&store, none);
        let outcome = store.activate_faces(none, &ids, &origin, now, |_| None);
        assert!(outcome.sync_resolved);
        assert!(!store.has_pending_load(none));
        assert!(store.take_queued_fetches_matching(|_| true).is_empty());
        // The rest it queued taken, the violations alone are work: the
        // renderer comes for them.
        let _ = store.take_api_updates();
        let _ = store.take_queued_timers();
        let _ = store.take_pending_recheck_load();
        let _ = store.take_binary_decodes();
        assert!(store.has_queued_work());
        // One violation for each source.
        assert_eq!(store.take_csp_violations().len(), 2);
        assert!(!store.has_queued_work());
        store.set_content_security_policies(none, Arc::from([]));
        assert!(!store.policies.contains_key(&none));
        // Released, its policies go.
        store.release_document(strict);
        assert!(!store.policies.contains_key(&strict));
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
<div style="font-family: WebBlock, sans-serif; font-size: 20px; text-decoration: underline">Higher</div>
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
                text_cx.with_document_fonts(doc_fonts, |text_cx| {
                    style_engine.recalc_style(cx, &mut token, doc, Some(text_cx));
                    let mut tree = layout::BoxTree::build(cx, &token, doc, text_cx, 1.0);
                    tree.layout(viewport, text_cx)
                })
            });
            let pre = paint::pre_paint(&fragment, &Default::default(), 1.0);
            let artifact = paint::paint(
                &fragment,
                &pre,
                layout::document_size(&fragment),
                &(),
                &mut Default::default(),
            );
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
        assert_eq!(
            block_dec, 1,
            "the line has no gaps at glyphs that aren't drawn"
        );

        let (swap_dom, swap_svg, swap_dec) = run_paint(AuthorFontDisplayPeriod::Swap);
        assert!(swap_dom > 0, "DOM DrawGlyphs must render during swap");
        assert!(swap_svg > 0, "SVG DrawGlyphs must render during swap");
        assert!(swap_dec > 1, "the line has gaps at the glyphs drawn");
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

    #[test]
    fn script_binary_face_bypasses_url_cache_and_reports_syntax_error() {
        let mut store = WebFontStore::default();
        let d = doc(60);
        let now = Instant::now();
        let mut rule = FontFaceRule::default();
        rule.parse_and_set_descriptor("font-family", "BinFace", || None);

        let ok_id = store.register_script_face(d, rule.clone(), Some(AHEM.to_vec()));
        let bad_id = store.register_script_face(d, rule, Some(vec![1, 2, 3]));
        assert!(store.has_queued_work());
        assert_eq!(store.cache_entry_count_for_testing(), 0);
        assert!(
            !store.has_pending_load(d),
            "orphaned binary faces must not block document load"
        );

        let jobs = store.take_binary_decodes();
        assert_eq!(jobs.len(), 2);

        // Orphan valid decode leaves snapshots/load untouched and queues Loaded status.
        let u_ok = store.on_decoded(jobs[0].0, Some(AHEM.to_vec()), now, |_| None);
        assert!(u_ok.is_empty());
        assert_eq!(store.cache_entry_count_for_testing(), 0);

        // Attaching the second face while decoding makes it block load until rejected.
        assert!(store.attach_script_face(d, d, bad_id));
        assert!(store.has_pending_load(d));
        let u_bad = store.on_decoded(jobs[1].0, None, now, |_| None);
        assert_eq!(u_bad.affected_documents, vec![d]);
        assert!(u_bad.recheck_load);
        assert!(!store.has_pending_load(d));

        let updates = store.take_api_updates();
        assert_eq!(
            updates.status_changes,
            vec![
                dom_api::FontFaceStatusChange {
                    document: d,
                    runtime_id: ok_id,
                    status: dom::FontFaceLoadStatus::Loaded,
                    rejection: None,
                },
                dom_api::FontFaceStatusChange {
                    document: d,
                    runtime_id: bad_id,
                    status: dom::FontFaceLoadStatus::Error,
                    rejection: Some(dom::FontFaceErrorKind::SyntaxError),
                },
            ]
        );
    }

    #[test]
    fn display_failure_period_reports_api_status_without_late_swap() {
        let mut store = WebFontStore::default();
        let short = Duration::from_millis(10);
        let long = Duration::from_millis(40);
        store.set_display_limits_for_testing(short, long);
        let root = LocalFrameToken([6; 16]);
        let origin = FontOriginKey::Tuple("https://a.example".into());
        let t0 = Instant::now();

        // 1. Late decode after `optional` enters Failure reports Loaded without swapping.
        let d1 = doc(70);
        let rules1 = parse_rules(
            r#"@font-face { font-family: OptLate; src: url("late.ttf"); font-display: optional; }"#,
        );
        store.sync_rules(d1, rules1);
        let synced1 = store.sync_css_connected(d1);
        let id1 = synced1[0].runtime_id;
        store.activate_faces(d1, &[id1], &origin, t0, |_| None);
        let _ = store.take_api_updates();
        let q1 = store.take_queued_fetches_matching(|_| true);
        assert!(store.mark_fetch_sent(&q1[0].key, root, 700));
        let dec1 = store.begin_decode(700).unwrap();
        let timeout1 = store.on_display_timeout(d1, id1, LoadLimitState::ShortExceeded);
        assert!(timeout1.recheck_load);
        let late = store.on_decoded(dec1, Some(AHEM.to_vec()), t0 + short, |_| None);
        assert!(late.affected_documents.is_empty());
        assert_eq!(
            store.take_api_updates().status_changes,
            vec![dom_api::FontFaceStatusChange {
                document: d1,
                runtime_id: id1,
                status: dom::FontFaceLoadStatus::Loaded,
                rejection: None,
            }]
        );
        // Rebuilding the snapshot preserves `Failure` display_period so layout skips it,
        // while `match_attached_faces` still matches the descriptor.
        store.rebuild_snapshot(d1);
        let snap1 = store.snapshot(d1).unwrap();
        assert_eq!(
            snap1.match_font_faces(&["OptLate"], text::Attributes::default(), "a"),
            vec![id1]
        );
        let author = store.face(d1, id1).unwrap().to_author_face();
        assert!(matches!(author.state, AuthorFontState::Loaded { .. }));
        assert_eq!(author.display_period, AuthorFontDisplayPeriod::Failure);

        // 2. Passive fetch failure after Failure stops fallback yet reports NetworkError.
        let d2 = doc(71);
        let rules2 = parse_rules(
            r#"@font-face { font-family: OptFail; src: url("p1.ttf"), url("p2.ttf"); font-display: optional; }"#,
        );
        store.sync_rules(d2, rules2);
        let id2 = store.sync_css_connected(d2)[0].runtime_id;
        store.activate_faces(d2, &[id2], &origin, t0, |_| None);
        let _ = store.take_api_updates();
        let q2 = store.take_queued_fetches_matching(|_| true);
        assert!(store.mark_fetch_sent(&q2[0].key, root, 701));
        store.on_display_timeout(d2, id2, LoadLimitState::ShortExceeded);
        let fail2 = store.on_request_failed(701, t0 + short, |_| None);
        assert!(fail2.is_empty());
        assert!(store.take_queued_fetches_matching(|_| true).is_empty());
        assert_eq!(
            store.take_api_updates().status_changes,
            vec![dom_api::FontFaceStatusChange {
                document: d2,
                runtime_id: id2,
                status: dom::FontFaceLoadStatus::Error,
                rejection: Some(dom::FontFaceErrorKind::NetworkError),
            }]
        );

        // 3. Explicit `load_face` continues advancing fallback sources past Failure period.
        let d3 = doc(72);
        let rules3 = parse_rules(
            r#"@font-face { font-family: OptExplicit; src: url("e1.ttf"), url("e2.ttf"); font-display: optional; }"#,
        );
        store.sync_rules(d3, rules3);
        let id3 = store.sync_css_connected(d3)[0].runtime_id;
        let (st, _, _) = store.load_face(d3, id3, &origin, t0, |_| None);
        assert_eq!(st, dom::FontFaceLoadStatus::Loading);
        let q3 = store.take_queued_fetches_matching(|_| true);
        assert!(store.mark_fetch_sent(&q3[0].key, root, 702));
        store.on_display_timeout(d3, id3, LoadLimitState::ShortExceeded);
        let _ = store.on_request_failed(702, t0 + short, |_| None);
        let q3_next = store.take_queued_fetches_matching(|_| true);
        assert_eq!(q3_next.len(), 1);
        assert_eq!(q3_next[0].key.url, "https://a.example/e2.ttf");
    }

    #[test]
    fn sync_rules_ptr_eq_descriptor_update_and_cross_doc_script_faces() {
        let mut store = WebFontStore::default();
        let d1 = doc(80);
        let d2 = doc(81);
        let now = Instant::now();
        let rules = parse_rules(r#"@font-face { font-family: EditMe; src: url("edit.ttf"); }"#);
        assert!(store.sync_rules(d1, rules));
        let synced = store.sync_css_connected(d1);
        let css_id = synced[0].runtime_id;

        let mut edited = (*synced[0].rule).clone();
        edited.parse_and_set_descriptor("font-weight", "700", || None);
        let edited = Arc::new(edited);
        assert_eq!(
            store.update_face_descriptors(d1, css_id, Arc::clone(&edited)),
            vec![d1]
        );
        // Updating descriptors in place updates `doc.rules`, keeping pointer fast path intact.
        assert!(!store.sync_rules(d1, vec![Arc::clone(&edited)]));

        // Inserting a sibling rule reuses `css_id` via `Arc::ptr_eq`.
        let extra = parse_rules(r#"@font-face { font-family: Extra; src: url("extra.ttf"); }"#);
        assert!(store.sync_rules(d1, vec![Arc::clone(&edited), Arc::clone(&extra[0])]));
        assert!(store.has_css_rules_update(d1));
        let after = store.sync_css_connected(d1);
        assert_eq!(after.len(), 2);
        assert_eq!(after[0].runtime_id, css_id);

        // Attach a script binary face owned by `d1` onto `d2`.
        let mut script_rule = FontFaceRule::default();
        script_rule.parse_and_set_descriptor("font-family", "CrossBin", || None);
        let script_id = store.register_script_face(d1, script_rule, Some(AHEM.to_vec()));
        let jobs = store.take_binary_decodes();
        assert!(store.attach_script_face(d2, d1, script_id));
        assert!(!store.has_pending_load(d1));
        assert!(store.has_pending_load(d2));

        // Clearing CSS rules on `d1` preserves its owned `script_faces` and emits sync update.
        assert!(store.sync_rules(d1, Vec::new()));
        assert!(store.has_css_rules_update(d1));
        assert!(store.sync_css_connected(d1).is_empty());

        // Settling notifies both owning `d1` and attaching `d2`.
        let upd = store.on_decoded(jobs[0].0, Some(AHEM.to_vec()), now, |_| None);
        assert_eq!(upd.affected_documents, vec![d2]);
        let changes = store.take_api_updates().status_changes;
        assert_eq!(changes.len(), 2);
        assert!(
            changes
                .iter()
                .any(|c| c.document == d1 && c.runtime_id == script_id)
        );
        assert!(
            changes
                .iter()
                .any(|c| c.document == d2 && c.runtime_id == script_id)
        );

        // Detaching or clearing a blocking face flags `pending_recheck_load`.
        let mut rule2 = FontFaceRule::default();
        rule2.parse_and_set_descriptor("font-family", "Blocking", || None);
        let blocking_id = store.register_script_face(d1, rule2, Some(AHEM.to_vec()));
        assert!(store.attach_script_face(d2, d1, blocking_id));
        assert!(store.detach_script_face(d2, blocking_id));
        assert!(store.take_pending_recheck_load());

        assert!(store.attach_script_face(d2, d1, blocking_id));
        assert!(store.clear_script_faces(d2));
        assert!(store.take_pending_recheck_load());

        // Releasing `d1` drops its queued binary decode and clears cross-document attachment.
        assert!(store.release_document(d1));
        assert!(store.take_binary_decodes().is_empty());
        assert!(store.snapshot(d2).is_none());
    }

    #[test]
    fn take_loading_status_changes_drains_only_loading_for_target_document() {
        let mut store = WebFontStore::default();
        let d1 = doc(90);
        let d2 = doc(91);
        store.font_api_active.insert(d1);
        store.font_api_active.insert(d2);
        store.record_status_change(d1, 1, dom::FontFaceLoadStatus::Loading, None, true);
        store.record_status_change(d1, 2, dom::FontFaceLoadStatus::Loaded, None, true);
        store.record_status_change(d2, 3, dom::FontFaceLoadStatus::Loading, None, true);

        let drained = store.take_loading_status_changes(d1);
        assert_eq!(
            drained,
            vec![dom_api::FontFaceStatusChange {
                document: d1,
                runtime_id: 1,
                status: dom::FontFaceLoadStatus::Loading,
                rejection: None,
            }]
        );
        let remaining = store.take_api_updates().status_changes;
        assert_eq!(remaining.len(), 2);
        assert_eq!(remaining[0].runtime_id, 2);
        assert_eq!(remaining[1].runtime_id, 3);
    }

    #[test]
    fn clear_loaded_cache_for_origin_evicts_completed_and_keeps_inflight_other_and_snapshot() {
        let mut store = WebFontStore::default();
        let root = LocalFrameToken([9; 16]);
        let origin_a = FontOriginKey::Tuple("https://a.example".into());
        let origin_b = FontOriginKey::Tuple("https://b.example".into());
        let url_origin_a = url::Url::parse("https://a.example/").unwrap().origin();
        let now = Instant::now();

        // 1. Loaded font on origin A.
        let d_loaded = doc(100);
        store.sync_rules(
            d_loaded,
            parse_rules(r#"@font-face { font-family: LoadedA; src: url("loaded.ttf"); }"#),
        );
        let id_loaded = store.sync_css_connected(d_loaded)[0].runtime_id;
        store.activate_faces(d_loaded, &[id_loaded], &origin_a, now, |_| None);
        let q = store.take_queued_fetches_matching(|_| true);
        assert!(store.mark_fetch_sent(&q[0].key, root, 900));
        let dec = store.begin_decode(900).unwrap();
        let _ = store.on_decoded(dec, Some(AHEM.to_vec()), now, |_| None);
        assert!(store.snapshot(d_loaded).is_some());

        // 2. Failed font on origin A.
        let d_failed = doc(101);
        store.sync_rules(
            d_failed,
            parse_rules(r#"@font-face { font-family: FailedA; src: url("failed.ttf"); }"#),
        );
        let id_failed = store.sync_css_connected(d_failed)[0].runtime_id;
        store.activate_faces(d_failed, &[id_failed], &origin_a, now, |_| None);
        let q = store.take_queued_fetches_matching(|_| true);
        assert!(store.mark_fetch_sent(&q[0].key, root, 901));
        let _ = store.on_request_failed(901, now, |_| None);

        // 3. In-flight Fetching font on origin A.
        let d_fetching = doc(102);
        store.sync_rules(
            d_fetching,
            parse_rules(r#"@font-face { font-family: FetchingA; src: url("fetching.ttf"); }"#),
        );
        let id_fetching = store.sync_css_connected(d_fetching)[0].runtime_id;
        store.activate_faces(d_fetching, &[id_fetching], &origin_a, now, |_| None);
        let q = store.take_queued_fetches_matching(|_| true);
        assert!(store.mark_fetch_sent(&q[0].key, root, 902));

        // 4. Loaded font on origin B.
        let d_other = doc(103);
        let rules_b = parse_rules(
            r#"@font-face { font-family: LoadedB; src: url("https://b.example/other.ttf"); }"#,
        );
        store.sync_rules(d_other, rules_b);
        let id_other = store.sync_css_connected(d_other)[0].runtime_id;
        store.activate_faces(d_other, &[id_other], &origin_b, now, |_| None);
        let q = store.take_queued_fetches_matching(|_| true);
        assert!(store.mark_fetch_sent(&q[0].key, root, 903));
        let dec_b = store.begin_decode(903).unwrap();
        let _ = store.on_decoded(dec_b, Some(AHEM.to_vec()), now, |_| None);
        assert_eq!(store.cache_entry_count_for_testing(), 4);

        // Opaque origin is a no-op.
        store.clear_loaded_cache_for_origin(&url::Origin::new_opaque());
        assert_eq!(store.cache_entry_count_for_testing(), 4);

        // Clearing origin A evicts LoadedA and FailedA, keeps FetchingA and LoadedB.
        store.clear_loaded_cache_for_origin(&url_origin_a);
        assert_eq!(store.cache_entry_count_for_testing(), 2);
        // Active document's snapshot remains usable.
        assert!(store.snapshot(d_loaded).is_some());

        // A new document requesting `loaded.ttf` on origin A must fetch again.
        let d_refetch = doc(104);
        store.sync_rules(
            d_refetch,
            parse_rules(r#"@font-face { font-family: RefetchA; src: url("loaded.ttf"); }"#),
        );
        let id_refetch = store.sync_css_connected(d_refetch)[0].runtime_id;
        store.activate_faces(d_refetch, &[id_refetch], &origin_a, now, |_| None);
        let refetches = store.take_queued_fetches_matching(|_| true);
        assert_eq!(refetches.len(), 1);
        assert_eq!(refetches[0].key.url, "https://a.example/loaded.ttf");

        // A new document requesting `other.ttf` on origin B still hits cache.
        let d_other2 = doc(105);
        store.sync_rules(
            d_other2,
            parse_rules(
                r#"@font-face { font-family: HitB; src: url("https://b.example/other.ttf"); }"#,
            ),
        );
        let id_other2 = store.sync_css_connected(d_other2)[0].runtime_id;
        store.activate_faces(d_other2, &[id_other2], &origin_b, now, |_| None);
        assert!(store.take_queued_fetches_matching(|_| true).is_empty());
    }

    #[test]
    fn mixed_content_skips_insecure_font_candidate_and_queues_security_note() {
        let mut store = WebFontStore::default();
        let now = Instant::now();
        let origin = FontOriginKey::Tuple("https://a.example".to_owned());
        let rules = parse_rules(
            r#"@font-face { font-family: Mixed; src: url("http://insecure.example/a.ttf"), url("https://a.example/b.ttf"); }"#,
        );
        let document = doc(30);
        store.sync_rules(document, rules);
        store.set_mixed_content_context(document, true, "https://a.example/index.html".to_owned());
        let ids = face_ids(&store, document);
        store.activate_faces(document, &ids, &origin, now, |_| None);

        let queued = store.take_queued_fetches_matching(|_| true);
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].key.url, "https://a.example/b.ttf");
        let notes = store.take_mixed_content_notes();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].document, Some(document));
        assert_eq!(notes[0].source, dom::ConsoleSource::Security);
        assert_eq!(notes[0].level, dom::ConsoleLevel::Error);
        assert!(notes[0].text.contains("http://insecure.example/a.ttf"));
        assert!(notes[0].text.contains("font"));
    }

    #[test]
    fn upgrade_insecure_requests_upgrades_font_before_csp_and_reports_pre_upgrade() {
        let mut store = WebFontStore::default();
        let now = Instant::now();
        let origin = FontOriginKey::Tuple("https://a.example".to_owned());
        let own = site::csp::SelfSource::new("https", "a.example", Some(443));
        let policies: Arc<[site::csp::Policy]> = vec![
            site::csp::Policy::parse(
                "upgrade-insecure-requests; font-src https: http://localhost",
                site::csp::Disposition::Enforce,
                site::csp::Delivery::Header,
                &own,
            ),
            site::csp::Policy::parse(
                "font-src https:",
                site::csp::Disposition::Report,
                site::csp::Delivery::Header,
                &own,
            ),
        ]
        .into();
        let document = doc(31);
        store.set_content_security_policies(document, policies);
        store.set_mixed_content_context(document, true, "https://a.example/index.html".to_owned());
        store.set_insecure_requests_policy(
            document,
            site::mixed_content::InsecureRequestPolicy::UPGRADE_INSECURE_REQUESTS,
        );
        let rules = parse_rules(
            r#"@font-face { font-family: Upgraded; src: url("http://cdn.example/a.ttf"); }
               @font-face { font-family: Local; src: url("http://localhost/local.ttf"); }"#,
        );
        store.sync_rules(document, rules);
        let ids = face_ids(&store, document);
        store.activate_faces(document, &ids, &origin, now, |_| None);

        let queued = store.take_queued_fetches_matching(|_| true);
        assert_eq!(queued.len(), 2);
        assert_eq!(queued[0].key.url, "https://cdn.example/a.ttf");
        assert!(queued[0].upgrade_if_insecure);
        assert_eq!(queued[1].key.url, "http://localhost/local.ttf");
        assert!(queued[1].upgrade_if_insecure);
        assert!(
            store.take_mixed_content_notes().is_empty(),
            "upgraded font and localhost font must not emit Mixed Content errors"
        );
        let violations = store.take_csp_violations();
        assert_eq!(violations.len(), 2);
        let blocked_urls: Vec<String> = violations
            .into_iter()
            .flat_map(|(_, vs)| vs)
            .map(|v| {
                assert_eq!(v.disposition, site::csp::Disposition::Report);
                match v.blocked {
                    site::csp::Blocked::Url(u) => u.to_string(),
                    other => panic!("expected URL blocked, got {other:?}"),
                }
            })
            .collect();
        assert_eq!(
            blocked_urls,
            [
                "http://cdn.example/a.ttf".to_owned(),
                "http://localhost/local.ttf".to_owned(),
            ]
        );
    }
}
