//! A window's session history as script sees it (HTML's `History`,
//! Blink's `History`): the classic history API's state of its document's
//! entry (serialized by the engine; its deserialization the engine's,
//! made once and kept), its scroll restoration mode; where the page's
//! session history is, as its host says (the browser keeps it: Chromium's
//! `NavigationController`); the `popstate` and `hashchange` events' data;
//! the document's target element (`:target`), which a fragment sets.

use std::cell::Cell;
use std::time::{Duration, Instant};

use elise::{Gc, GcObject, JsEdge, LocalExternal, Member};

use crate::{AttributeChanges, Cx, DomString, Event, NodeRef, Window, sites};

/// Maximum number of session history entries retained per tab (Chromium's
/// `content::kMaxSessionHistoryEntries`), mirrored here so renderer-side
/// optimistic counts match `NavigationController`.
pub const MAX_SESSION_HISTORY_ENTRIES: u32 = 50;

/// Maximum `history.pushState`/`history.replaceState` calls allowed per
/// [`HISTORY_STATE_RATE_WINDOW`] per document (Chromium's
/// `NavigationRateLimiter`).
pub const HISTORY_STATE_RATE_LIMIT: u32 = 200;

/// Sliding/fixed window duration for [`HistoryRateLimiter`] (10 seconds).
pub const HISTORY_STATE_RATE_WINDOW: Duration = Duration::from_secs(10);

/// Outcome of consulting [`HistoryRateLimiter`] for a `pushState`/`replaceState`
/// call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryRateLimitDecision {
    /// Allowed to mutate URL/state/history and notify the browser.
    Allow,
    /// Exceeded the limit for the first time in the current window: silently
    /// ignore and emit one console warning.
    BlockAndWarn,
    /// Exceeded the limit and already warned in the current window: silently
    /// ignore without logging again.
    BlockSilent,
}

/// Per-document rate limiter for `history.pushState` and `history.replaceState`
/// (Chromium's `NavigationRateLimiter`).
#[derive(Debug, Clone, Copy, Default)]
pub struct HistoryRateLimiter {
    window_start: Option<Instant>,
    count: u32,
    warned: bool,
}

impl HistoryRateLimiter {
    pub const fn new() -> Self {
        Self {
            window_start: None,
            count: 0,
            warned: false,
        }
    }

    pub fn check_and_record(&mut self, now: Instant) -> HistoryRateLimitDecision {
        self.check_and_record_with(now, HISTORY_STATE_RATE_LIMIT, HISTORY_STATE_RATE_WINDOW)
    }

    pub fn check_and_record_with(
        &mut self,
        now: Instant,
        limit: u32,
        window: Duration,
    ) -> HistoryRateLimitDecision {
        let expired = self
            .window_start
            .is_none_or(|start| now.saturating_duration_since(start) >= window);
        if expired {
            self.window_start = Some(now);
            self.count = 0;
            self.warned = false;
        }
        if self.count >= limit {
            if !self.warned {
                self.warned = true;
                return HistoryRateLimitDecision::BlockAndWarn;
            }
            return HistoryRateLimitDecision::BlockSilent;
        }
        self.count = self.count.saturating_add(1);
        HistoryRateLimitDecision::Allow
    }
}

/// A window's `History`: its document's entry's state.
#[derive(GcObject)]
pub struct History {
    window: Member<Window>,
    /// The state serialized (HTML's classic history API state); none is
    /// `null`. Taken and put back.
    serialized: LocalExternal<Cell<Option<crate::StoredSerializedValue>>>,
    /// `serialized` deserialized (`history.state`), the engine's value,
    /// which only it reads and writes; `fresh` once it is the current
    /// state's (a new state makes it stale: the engine deserializes it at
    /// the next ask, the same object each time after, as Blink's).
    state: JsEdge,
    fresh: Cell<bool>,
    /// Its scroll restoration mode is `manual`.
    manual_scroll_restoration: Cell<bool>,
    /// Rate limiter for `pushState` and `replaceState`, scoped to this
    /// document's `Window`/`History` (persists across same-document updates,
    /// resets on cross-document navigation).
    rate_limiter: LocalExternal<Cell<HistoryRateLimiter>>,
    wrapper: JsEdge,
}

/// A `PopStateEvent`'s data: its `state`, the engine's value (the
/// history's state when the UA fires one).
#[derive(GcObject)]
pub struct PopStateEventData {
    state: JsEdge,
    has_ua_visual_transition: Cell<bool>,
}

/// A `HashChangeEvent`'s data: the URLs before and after.
#[derive(GcObject)]
pub struct HashChangeEventData {
    old_url: LocalExternal<DomString>,
    new_url: LocalExternal<DomString>,
}

/// The page's session history as its host gives it: the current entry's
/// index, and how many entries there are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionHistory {
    pub index: u32,
    pub length: u32,
}

impl SessionHistory {
    /// This place after `count` new entries, each after the current one
    /// (`pushState`, a fragment's navigation): the last of them current,
    /// none forward of it (Blink's `IncreaseHistoryListFromNavigation`).
    #[must_use]
    pub fn after_new_entries(self, count: u64) -> Self {
        if count == 0 {
            return self;
        }
        let max_len = MAX_SESSION_HISTORY_ENTRIES;
        let max_index = max_len.saturating_sub(1);
        let index = self
            .index
            .saturating_add(u32::try_from(count).unwrap_or(u32::MAX))
            .min(max_index);
        Self {
            index,
            length: index.saturating_add(1).min(max_len),
        }
    }
}

impl Default for SessionHistory {
    fn default() -> Self {
        Self {
            index: 0,
            length: 1,
        }
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// `window`'s `History`, made at the first ask (the same after).
    pub fn window_history(&self, window: Gc<'gc, Window>) -> Gc<'gc, History> {
        if let Some(history) = window.history.get(self.gc) {
            return history;
        }
        let history = self.gc.alloc_in(
            &sites::OTHER,
            HistoryInit {
                window: Some(window),
                serialized: LocalExternal::new(Cell::new(None)),
                state: (),
                fresh: Cell::new(false),
                manual_scroll_restoration: Cell::new(false),
                rate_limiter: LocalExternal::new(Cell::new(HistoryRateLimiter::new())),
                wrapper: (),
            },
        );
        window.history.set(self.gc, Some(history));
        history
    }

    pub fn history_window(&self, history: Gc<'gc, History>) -> Gc<'gc, Window> {
        history.window.get(self.gc).expect("a history's window")
    }

    /// `history`'s state serialized; none is `null`.
    pub fn history_serialized_state(
        &self,
        history: Gc<'gc, History>,
    ) -> Option<crate::StoredSerializedValue> {
        let cell = history.into_ref().serialized.get();
        let state = cell.take();
        cell.set(state.clone());
        state
    }

    /// `history`'s state is `serialized` now (`null` for none): its
    /// deserialization is stale.
    pub fn set_history_state(
        &self,
        history: Gc<'gc, History>,
        serialized: Option<crate::StoredSerializedValue>,
    ) {
        history.into_ref().serialized.get().set(serialized);
        history.fresh.set(false);
    }

    /// `window`'s history's state is `serialized` (none: `null`), if it has
    /// a `History` yet (one made later starts with `null`, as the new
    /// entry's state of a fragment's navigation is).
    pub fn set_window_history_state(
        &self,
        window: Gc<'gc, Window>,
        serialized: Option<crate::StoredSerializedValue>,
    ) {
        if serialized.is_some() || window.history.get(self.gc).is_some() {
            let history = self.window_history(window);
            self.set_history_state(history, serialized);
        }
    }

    /// The engine's reference to `history`'s deserialized state, and
    /// whether it holds the current state's.
    pub fn history_state_edge(&self, history: Gc<'gc, History>) -> (&'gc JsEdge, bool) {
        (&history.into_ref().state, history.fresh.get())
    }

    /// The engine deserialized `history`'s state into its edge.
    pub fn set_history_state_fresh(&self, history: Gc<'gc, History>) {
        history.fresh.set(true);
    }

    pub fn history_manual_scroll_restoration(&self, history: Gc<'gc, History>) -> bool {
        history.manual_scroll_restoration.get()
    }

    /// Whether `window`'s history has `"manual"` scroll restoration, without
    /// allocating a `History` object if none has been accessed yet.
    pub fn window_manual_scroll_restoration(&self, window: Gc<'gc, Window>) -> bool {
        window
            .history
            .get(self.gc)
            .is_some_and(|history| history.manual_scroll_restoration.get())
    }

    pub fn set_history_manual_scroll_restoration(&self, history: Gc<'gc, History>, manual: bool) {
        history.manual_scroll_restoration.set(manual);
    }

    /// Records a `pushState`/`replaceState` attempt on `history` at `now`,
    /// returning whether it is allowed or throttled.
    pub fn record_history_state_update_at(
        &self,
        history: Gc<'gc, History>,
        now: Instant,
    ) -> HistoryRateLimitDecision {
        let cell = history.into_ref().rate_limiter.get();
        let mut limiter = cell.get();
        let decision = limiter.check_and_record(now);
        cell.set(limiter);
        decision
    }

    /// Records a `pushState`/`replaceState` attempt on `history` using the
    /// current monotonic clock.
    pub fn record_history_state_update(
        &self,
        history: Gc<'gc, History>,
    ) -> HistoryRateLimitDecision {
        self.record_history_state_update_at(history, Instant::now())
    }

    pub(crate) fn history_wrapper_edge(&self, history: Gc<'gc, History>) -> &'gc JsEdge {
        &history.into_ref().wrapper
    }

    /// Makes `event` a `PopStateEvent` (its `state` the engine writes).
    pub fn set_pop_state_event_data(&self, event: Gc<'gc, Event>, has_ua_visual_transition: bool) {
        let data = self.gc.alloc_in(
            &sites::OTHER,
            PopStateEventDataInit {
                state: (),
                has_ua_visual_transition: Cell::new(has_ua_visual_transition),
            },
        );
        event.data.set(self.gc, Some(data.erase()));
    }

    /// `event`'s state edge and `hasUAVisualTransition`, if it is a
    /// `PopStateEvent`.
    pub fn pop_state_event_data(&self, event: Gc<'gc, Event>) -> Option<(&'gc JsEdge, bool)> {
        let data = event.data.get(self.gc)?.downcast::<PopStateEventData>()?;
        Some((&data.into_ref().state, data.has_ua_visual_transition.get()))
    }

    /// Makes `event` a `HashChangeEvent` from `old_url` to `new_url`.
    pub fn set_hash_change_event_data(
        &self,
        event: Gc<'gc, Event>,
        old_url: DomString,
        new_url: DomString,
    ) {
        let data = self.gc.alloc_in(
            &sites::OTHER,
            HashChangeEventDataInit {
                old_url: LocalExternal::new(old_url),
                new_url: LocalExternal::new(new_url),
            },
        );
        event.data.set(self.gc, Some(data.erase()));
    }

    /// `event`'s `oldURL` and `newURL`, if it is a `HashChangeEvent`.
    pub fn hash_change_event_data(
        &self,
        event: Gc<'gc, Event>,
    ) -> Option<(&'gc DomString, &'gc DomString)> {
        let data = event.data.get(self.gc)?.downcast::<HashChangeEventData>()?;
        let data = data.into_ref();
        Some((data.old_url.get(), data.new_url.get()))
    }

    /// HTML's queue of a `hashchange` from `old_url` to `new_url` at
    /// `window`, a task of its own (`ElementTaskKind::HashChange`, its
    /// element the window's document).
    pub fn queue_hash_change(
        &self,
        window: Gc<'gc, Window>,
        old_url: DomString,
        new_url: DomString,
    ) {
        let cell = window.into_ref().hash_changes.get();
        let mut queued = cell.take();
        queued.push((old_url, new_url));
        cell.set(queued);
        let document = self.window_document(window);
        self.push_element_task(
            window,
            document,
            crate::names::event::HASHCHANGE,
            crate::window::HASH_CHANGE,
            0,
        );
    }

    /// The first queued `hashchange`'s URLs (its task runs).
    pub(crate) fn take_hash_change(
        &self,
        window: Gc<'gc, Window>,
    ) -> Option<(DomString, DomString)> {
        let cell = window.into_ref().hash_changes.get();
        let mut queued = cell.take();
        let first = (!queued.is_empty()).then(|| queued.remove(0));
        cell.set(queued);
        first
    }

    /// Whether `document` is completely loaded (HTML's: its `load` event
    /// fired; one never loaded isn't).
    pub fn is_completely_loaded(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document)
            .is_some_and(|data| data.completely_loaded.get())
    }

    pub fn set_completely_loaded(&self, document: NodeRef<'gc>) {
        self.ensure_document_data(document)
            .completely_loaded
            .set(true);
    }

    /// Whether `document` is HTML's initial `about:blank` (a child frame's
    /// first document, made with it): its frame's navigations, and its
    /// own within it, take its entry's place.
    pub fn is_initial_about_blank(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document)
            .is_some_and(|data| data.initial_about_blank.get())
    }

    pub fn set_initial_about_blank(&self, document: NodeRef<'gc>) {
        self.ensure_document_data(document)
            .initial_about_blank
            .set(true);
    }

    /// `document`'s target element (HTML's; `:target`), if it has one.
    pub fn target_element(&self, document: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.document_data(document)?.target_element.get(self.gc)
    }

    /// Whether `element` is its document's target element.
    pub fn is_target(&self, element: NodeRef<'gc>) -> bool {
        self.target_element(self.document_of(element))
            .is_some_and(|target| Gc::ptr_eq(target, element))
    }

    /// `document`'s target element is `element` now (none: no fragment, or
    /// nothing it names): the one before and it match `:target` again.
    pub fn set_target_element(&self, document: NodeRef<'gc>, element: Option<NodeRef<'gc>>) {
        let data = self.ensure_document_data(document);
        let old = data.target_element.get(self.gc);
        let same = match (old, element) {
            (Some(old), Some(new)) => Gc::ptr_eq(old, new),
            (old, new) => old.is_none() && new.is_none(),
        };
        if same {
            return;
        }
        data.target_element.set(self.gc, element);
        for changed in [old, element].into_iter().flatten() {
            self.state_changed(changed, AttributeChanges::TARGET);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_history_after_new_entries_caps_at_max_entries() {
        assert_eq!(
            SessionHistory {
                index: 0,
                length: 1
            }
            .after_new_entries(0),
            SessionHistory {
                index: 0,
                length: 1
            }
        );
        assert_eq!(
            SessionHistory {
                index: 0,
                length: 1
            }
            .after_new_entries(49),
            SessionHistory {
                index: 49,
                length: 50
            }
        );
        assert_eq!(
            SessionHistory {
                index: 49,
                length: 50
            }
            .after_new_entries(1),
            SessionHistory {
                index: 49,
                length: 50
            }
        );
        // Pushing from middle truncates forward entries and caps at 50 on large jumps.
        assert_eq!(
            SessionHistory {
                index: 10,
                length: 50
            }
            .after_new_entries(1),
            SessionHistory {
                index: 11,
                length: 12
            }
        );
        assert_eq!(
            SessionHistory {
                index: 10,
                length: 50
            }
            .after_new_entries(100),
            SessionHistory {
                index: 49,
                length: 50
            }
        );
    }

    #[test]
    fn history_rate_limiter_enforces_200_per_10s_and_warns_once_per_window() {
        let mut limiter = HistoryRateLimiter::new();
        let t0 = Instant::now();
        for _ in 0..HISTORY_STATE_RATE_LIMIT {
            assert_eq!(
                limiter.check_and_record(t0),
                HistoryRateLimitDecision::Allow
            );
        }
        assert_eq!(
            limiter.check_and_record(t0),
            HistoryRateLimitDecision::BlockAndWarn
        );
        assert_eq!(
            limiter.check_and_record(t0 + Duration::from_millis(9_999)),
            HistoryRateLimitDecision::BlockSilent
        );
        // After 10 seconds the window resets, allowing 200 more calls and a fresh warning.
        let t1 = t0 + HISTORY_STATE_RATE_WINDOW;
        for _ in 0..HISTORY_STATE_RATE_LIMIT {
            assert_eq!(
                limiter.check_and_record(t1),
                HistoryRateLimitDecision::Allow
            );
        }
        assert_eq!(
            limiter.check_and_record(t1),
            HistoryRateLimitDecision::BlockAndWarn
        );
        assert_eq!(
            limiter.check_and_record(t1),
            HistoryRateLimitDecision::BlockSilent
        );
    }
}
