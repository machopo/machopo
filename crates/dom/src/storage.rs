//! A window's `localStorage` and `sessionStorage` (HTML's `Storage` of a
//! storage bottle map; Blink's `StorageArea` over its `CachedStorageArea`):
//! the window keeps each `Storage`, which is of an area by the host's
//! number; the DOM keeps each area's items once, for every document of its
//! key (the host's copy of the browser's area), so what one document
//! changes another of the key reads at once. Mutations return their
//! [`StorageChange`] directly so the API front end pushes it to the host
//! immediately. A `localStorage` area's changes come back from the browser,
//! this DOM's and other renderers', and fire `storage` at the windows of
//! the area but the one that made it (`Cx::storage_area_changed`); a
//! `sessionStorage` area's fire at once, the tab's documents all being here.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};

use elise::{Gc, GcObject, HeapVector, JsEdge, LocalExternal, Member, Persistent, WeakMember};

use crate::{Cx, Window, sites};

#[derive(GcObject)]
pub struct Storage {
    window: Member<Window>,
    /// Its area, the host's number for it.
    area: Cell<u64>,
    /// Its number in this DOM, from 1: which `Storage` made a change, its
    /// events not fired at its own window (`StorageAreaSource`'s id).
    source: Cell<u64>,
    wrapper: JsEdge,
}

/// A `Storage` held weakly, on the DOM's list of them: what a change's
/// `storage` events go through.
#[derive(GcObject)]
pub struct StorageRef {
    storage: WeakMember<Storage>,
}

/// Which `Storage` of a window: `localStorage` or `sessionStorage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StorageKind {
    Local,
    Session,
}

/// What was changed in an area.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageMutation {
    Set { key: String, value: String },
    Remove { key: String },
    Clear,
}

impl StorageMutation {
    /// The key it changed, none for a clear.
    fn key(&self) -> Option<&str> {
        match self {
            Self::Set { key, .. } | Self::Remove { key } => Some(key),
            Self::Clear => None,
        }
    }
}

/// A change made to an area, for the host to pass on: by the `Storage`
/// numbered `source`, of the document at `url`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageChange {
    pub area: u64,
    pub mutation: StorageMutation,
    pub source: u64,
    pub url: String,
}

/// A `storage` event to fire (HTML's "broadcast"): its key (none for a
/// clear), the values before and after, the URL of the document that
/// made the change, and which of the window's `Storage`s it is of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageEventInfo {
    pub key: Option<String>,
    pub old_value: Option<String>,
    pub new_value: Option<String>,
    pub url: String,
    pub kind: StorageKind,
}

/// A `StorageEvent`'s data: its key, values and URL, and its
/// `storageArea`.
#[derive(GcObject)]
pub struct StorageEventData {
    values: LocalExternal<StorageEventValues>,
    storage_area: Member<Storage>,
}

/// A `StorageEvent`'s `key`, `oldValue`, `newValue` (each none for null)
/// and `url`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StorageEventValues {
    pub key: Option<String>,
    pub old_value: Option<String>,
    pub new_value: Option<String>,
    pub url: String,
}

/// An area's items, ordered by key (Chromium's `StorageAreaMap`), and,
/// for a `localStorage` area, per-key counts of unacknowledged local changes
/// plus a count of unacknowledged local `Clear`s (Blink's
/// `CachedStorageArea::pending_mutations_by_key_`): another renderer's change
/// of such a key, which the browser made before this one's, is not taken.
#[derive(Default)]
struct Area {
    items: Items,
    kind: Option<StorageKind>,
    pending_keys: HashMap<String, usize>,
    pending_clears: usize,
    /// How many bytes its items may take (`Items::fits`), the host's.
    quota: usize,
}

impl Area {
    fn record_pending(&mut self, mutation: &StorageMutation) {
        match mutation.key() {
            Some(key) => {
                let count = self.pending_keys.entry(key.to_owned()).or_insert(0);
                *count = count.saturating_add(1);
            }
            None => {
                self.pending_clears = self.pending_clears.saturating_add(1);
            }
        }
    }

    fn ack_pending_key(&mut self, key: &str, count: u32) {
        let acked = usize::try_from(count).unwrap_or(usize::MAX);
        if let Some(pending) = self.pending_keys.get_mut(key) {
            *pending = pending.saturating_sub(acked);
            if *pending == 0 {
                self.pending_keys.remove(key);
            }
        }
    }

    fn ack_pending_mutation(&mut self, mutation: &StorageMutation, count: u32) {
        match mutation.key() {
            Some(key) => self.ack_pending_key(key, count),
            None => {
                let acked = usize::try_from(count).unwrap_or(usize::MAX);
                self.pending_clears = self.pending_clears.saturating_sub(acked);
            }
        }
    }

    fn clear_pending(&mut self) {
        self.pending_keys.clear();
        self.pending_clears = 0;
    }

    fn has_pending_for(&self, key: &str) -> bool {
        self.pending_clears > 0 || self.pending_keys.contains_key(key)
    }
}

/// An area's items, and the bytes they take as Chromium counts them for
/// its quota (`StorageAreaMap::quota_used_`).
#[derive(Default)]
struct Items {
    map: BTreeMap<String, String>,
    used: usize,
}

/// What `text` takes of an area's quota: 2 bytes a UTF-16 code unit
/// (Blink's `QuotaForString`; the browser counts the same).
fn quota_for(text: &str) -> usize {
    text.encode_utf16().count().saturating_mul(2)
}

fn item_size(key: &str, value: &str) -> usize {
    quota_for(key).saturating_add(quota_for(value))
}

impl Items {
    fn new(items: Vec<(String, String)>) -> Self {
        let mut new = Self::default();
        for (key, value) in items {
            new.insert(key, value);
        }
        new
    }

    /// Whether `key` may be set to `value` within `quota`: always if the
    /// item doesn't grow (Blink's `StorageAreaMap::SetItemInternal`).
    fn fits(&self, key: &str, value: &str, quota: usize) -> bool {
        let old = self.map.get(key).map_or(0, |old| item_size(key, old));
        let new = item_size(key, value);
        new <= old || self.used.saturating_sub(old).saturating_add(new) <= quota
    }

    fn insert(&mut self, key: String, value: String) -> Option<String> {
        let size = item_size(&key, &value);
        let old = self.map.insert(key.clone(), value);
        if let Some(old) = &old {
            self.used = self.used.saturating_sub(item_size(&key, old));
        }
        self.used = self.used.saturating_add(size);
        old
    }

    fn remove(&mut self, key: &str) -> Option<String> {
        let old = self.map.remove(key)?;
        self.used = self.used.saturating_sub(item_size(key, &old));
        Some(old)
    }

    fn clear(&mut self) {
        self.map.clear();
        self.used = 0;
    }

    /// Only the items whose keys `keep` says.
    fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        let gone: Vec<String> = self.map.keys().filter(|key| !keep(key)).cloned().collect();
        for key in gone {
            self.remove(&key);
        }
    }
}

/// Outcome of [`Cx::storage_set`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageSetResult {
    /// The item was inserted or changed; callers forward the change to the host.
    Changed(StorageChange),
    /// The key already held the same value; nothing changed.
    Unchanged,
    /// The item would exceed the area's quota (`QuotaExceededError`).
    QuotaExceeded,
}

/// The areas by number, the windows whose `storage` listeners want their
/// areas opened, the last `Storage`'s number, and every `Storage`, weakly.
#[derive(Default)]
pub(crate) struct StorageAreas {
    areas: RefCell<HashMap<u64, Area>>,
    listened: Cell<Vec<Persistent<Window>>>,
    sources: Cell<u64>,
    storages: Cell<Option<Persistent<HeapVector<StorageRef>>>>,
}

impl<'gc> Cx<'_, 'gc> {
    /// `window`'s `localStorage` or `sessionStorage`, once it has one.
    pub fn window_storage(
        &self,
        window: Gc<'gc, Window>,
        kind: StorageKind,
    ) -> Option<Gc<'gc, Storage>> {
        match kind {
            StorageKind::Local => window.local_storage.get(self.gc),
            StorageKind::Session => window.session_storage.get(self.gc),
        }
    }

    /// `window`'s `Storage` of `kind` from now on: of the host's area
    /// `area`, with `items` if the DOM didn't have them (none: another
    /// document's area, which the DOM has), whose items may take `quota`
    /// bytes (`storage_set`).
    pub fn set_window_storage(
        &self,
        window: Gc<'gc, Window>,
        kind: StorageKind,
        area: u64,
        items: Option<Vec<(String, String)>>,
        quota: usize,
    ) -> Gc<'gc, Storage> {
        {
            let mut areas = self.changes.storage.areas.borrow_mut();
            let entry = areas.entry(area).or_default();
            entry.kind = Some(kind);
            entry.quota = quota;
            if let Some(items) = items {
                entry.items = Items::new(items);
                entry.clear_pending();
            }
        }
        let sources = &self.changes.storage.sources;
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "two a window at most: a u64 lasts centuries"
        )]
        sources.set(sources.get() + 1);
        let storage = self.gc.alloc_in(
            &sites::OTHER,
            StorageInit {
                window: Some(window),
                area: Cell::new(area),
                source: Cell::new(sources.get()),
                wrapper: (),
            },
        );
        match kind {
            StorageKind::Local => window.local_storage.set(self.gc, Some(storage)),
            StorageKind::Session => window.session_storage.set(self.gc, Some(storage)),
        }
        let list = self.storages();
        crate::intersection::prune(self, list, |entry: Gc<'gc, StorageRef>| {
            entry.storage.get(self.gc).is_some()
        });
        let entry = self.gc.alloc_in(
            &sites::OTHER,
            StorageRefInit {
                storage: Some(storage),
            },
        );
        list.push(self.gc, entry);
        storage
    }

    /// The DOM's list of its `Storage`s.
    fn storages(&self) -> Gc<'gc, HeapVector<StorageRef>> {
        let cell = &self.changes.storage.storages;
        let root = cell
            .take()
            .unwrap_or_else(|| Persistent::new(self.gc, HeapVector::new(self.gc, 4)));
        let list = root.get(self.gc);
        cell.set(Some(root));
        list
    }

    pub fn storage_window(&self, storage: Gc<'gc, Storage>) -> Gc<'gc, Window> {
        storage.window.get(self.gc).expect("a storage's window")
    }

    fn with_area<R>(&self, area: u64, f: impl FnOnce(&mut Area) -> R) -> R {
        let mut areas = self.changes.storage.areas.borrow_mut();
        f(areas.entry(area).or_default())
    }

    /// How many items its area has.
    pub fn storage_length(&self, storage: Gc<'gc, Storage>) -> usize {
        self.with_area(storage.area.get(), |area| area.items.map.len())
    }

    /// The key of the item at `index`, in the order of the keys.
    pub fn storage_key(&self, storage: Gc<'gc, Storage>, index: usize) -> Option<String> {
        self.with_area(storage.area.get(), |area| {
            area.items.map.keys().nth(index).cloned()
        })
    }

    /// Every key, in order.
    pub fn storage_keys(&self, storage: Gc<'gc, Storage>) -> Vec<String> {
        self.with_area(storage.area.get(), |area| {
            area.items.map.keys().cloned().collect()
        })
    }

    pub fn storage_get(&self, storage: Gc<'gc, Storage>, key: &str) -> Option<String> {
        self.with_area(storage.area.get(), |area| area.items.map.get(key).cloned())
    }

    /// `key`'s value set to `value`: returns [`StorageSetResult::Unchanged`]
    /// if it already held that value, [`StorageSetResult::QuotaExceeded`] if
    /// the item would grow past the area's quota (HTML's `QuotaExceededError`),
    /// or [`StorageSetResult::Changed`] with the [`StorageChange`] to forward
    /// immediately to the host.
    #[must_use]
    pub fn storage_set(
        &self,
        storage: Gc<'gc, Storage>,
        key: &str,
        value: &str,
    ) -> StorageSetResult {
        let old = self.with_area(storage.area.get(), |area| {
            if area.items.map.get(key).is_some_and(|old| old == value) {
                return Ok(None);
            }
            if !area.items.fits(key, value, area.quota) {
                return Err(());
            }
            Ok(Some(area.items.insert(key.to_owned(), value.to_owned())))
        });
        let Ok(old) = old else {
            return StorageSetResult::QuotaExceeded;
        };
        match old {
            Some(old) => StorageSetResult::Changed(self.storage_changed_here(
                storage,
                StorageMutation::Set {
                    key: key.to_owned(),
                    value: value.to_owned(),
                },
                old,
            )),
            None => StorageSetResult::Unchanged,
        }
    }

    /// `key`'s item removed: returns `None` if there was none, or the
    /// [`StorageChange`] to forward immediately to the host.
    #[must_use]
    pub fn storage_remove(&self, storage: Gc<'gc, Storage>, key: &str) -> Option<StorageChange> {
        let old = self.with_area(storage.area.get(), |area| area.items.remove(key));
        old.is_some().then(|| {
            self.storage_changed_here(
                storage,
                StorageMutation::Remove {
                    key: key.to_owned(),
                },
                old,
            )
        })
    }

    /// Every item removed: returns `None` if there was none, or the
    /// [`StorageChange`] to forward immediately to the host.
    #[must_use]
    pub fn storage_clear(&self, storage: Gc<'gc, Storage>) -> Option<StorageChange> {
        let had = self.with_area(storage.area.get(), |area| {
            let had = !area.items.map.is_empty();
            area.items.clear();
            had
        });
        had.then(|| self.storage_changed_here(storage, StorageMutation::Clear, None))
    }

    /// Script changed `storage`'s area (`old` the value before): records
    /// pending ack state for `localStorage`, fires `storage` events immediately
    /// for `sessionStorage`, and returns the [`StorageChange`] for the host.
    fn storage_changed_here(
        &self,
        storage: Gc<'gc, Storage>,
        mutation: StorageMutation,
        old: Option<String>,
    ) -> StorageChange {
        let area = storage.area.get();
        let source = storage.source.get();
        let url = self
            .document_url(self.window_document(self.storage_window(storage)))
            .map(|url| url.to_str().to_string())
            .unwrap_or_default();
        let kind = self.with_area(area, |entry| {
            if entry.kind == Some(StorageKind::Local) {
                entry.record_pending(&mutation);
            }
            entry.kind
        });
        if kind == Some(StorageKind::Session) {
            let event = StorageEventInfo {
                key: mutation.key().map(str::to_owned),
                old_value: old,
                new_value: match &mutation {
                    StorageMutation::Set { value, .. } => Some(value.clone()),
                    _ => None,
                },
                url: url.clone(),
                kind: StorageKind::Session,
            };
            self.queue_storage_events(area, Some(source), &event);
        }
        StorageChange {
            area,
            mutation,
            source,
            url,
        }
    }

    /// The browser's news of a change to the `localStorage` area `area`
    /// (`StorageAreaObserver`): its value before, whether it changed
    /// anything, the URL of the document that made it, and `source` if a
    /// `Storage` of this DOM did (its change made here already: told
    /// back). Another's is taken into the DOM's copy unless a change made
    /// here and not told back yet comes after it for the key (Blink's
    /// `MaybeApplyNonLocalMutationForKey`). A `storage` event is queued at
    /// each window of the area but the source's.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors StorageAreaChanged IPC fields including coalesced ack count"
    )]
    pub fn storage_area_changed(
        &self,
        area: u64,
        mutation: StorageMutation,
        old_value: Option<String>,
        changed: bool,
        url: String,
        source: Option<u64>,
        acked_pending: u32,
    ) {
        let known = self.with_area(area, |entry| {
            let clear_session = entry.kind == Some(StorageKind::Session)
                && matches!(mutation, StorageMutation::Clear)
                && source.is_none()
                && !changed;
            if entry.kind != Some(StorageKind::Local) && !clear_session {
                return false;
            }
            if source.is_some() {
                entry.ack_pending_mutation(&mutation, acked_pending);
                return true;
            }
            match &mutation {
                StorageMutation::Set { key, value } => {
                    if !entry.has_pending_for(key) {
                        entry.items.insert(key.clone(), value.clone());
                    }
                }
                StorageMutation::Remove { key } => {
                    if !entry.has_pending_for(key) {
                        entry.items.remove(key);
                    }
                }
                StorageMutation::Clear => {
                    let kept: Vec<String> = entry
                        .items
                        .map
                        .keys()
                        .filter(|key| entry.has_pending_for(key))
                        .cloned()
                        .collect();
                    entry
                        .items
                        .retain(|key| kept.iter().any(|kept| kept == key));
                }
            }
            true
        });
        if !known || !changed {
            return;
        }
        let event = StorageEventInfo {
            key: mutation.key().map(str::to_owned),
            old_value,
            new_value: match &mutation {
                StorageMutation::Set { value, .. } => Some(value.clone()),
                _ => None,
            },
            url,
            kind: StorageKind::Local,
        };
        self.queue_storage_events(area, source, &event);
    }

    /// The browser refused a change made here to the area `area` (`acked_pending`
    /// counts how many coalesced mutations for `key` this failure settles): `key`
    /// is the browser's `value` again, unless a later change made here is still
    /// pending for it (Blink's `KeyChangeFailed`).
    pub fn storage_change_failed(
        &self,
        area: u64,
        key: &str,
        value: Option<String>,
        acked_pending: u32,
    ) {
        self.with_area(area, |entry| {
            // A `sessionStorage` area's changes are this DOM's alone: none
            // after it.
            if entry.kind == Some(StorageKind::Local) {
                entry.ack_pending_key(key, acked_pending);
            }
            if entry.has_pending_for(key) {
                return;
            }
            match value {
                Some(value) => {
                    entry.items.insert(key.to_owned(), value);
                }
                None => {
                    entry.items.remove(key);
                }
            }
        });
    }

    /// A `storage` event of `event` queued at each window whose `Storage`
    /// of its kind is of `area`, but `source`'s (HTML's "queue a global
    /// task on the DOM manipulation task source").
    fn queue_storage_events(&self, area: u64, source: Option<u64>, event: &StorageEventInfo) {
        let list = self.storages();
        let storages: Vec<Gc<'gc, Storage>> = (0..list.len())
            .filter_map(|index| list.get(self.gc, index))
            .filter_map(|entry| entry.storage.get(self.gc))
            .collect();
        for storage in storages {
            if storage.area.get() != area || Some(storage.source.get()) == source {
                continue;
            }
            let window = self.storage_window(storage);
            // One a window no longer has (its DOM's areas opened again).
            if self
                .window_storage(window, event.kind)
                .is_none_or(|own| !Gc::ptr_eq(own, storage))
            {
                continue;
            }
            let cell = window.into_ref().storage_events.get();
            let mut queued = cell.take();
            queued.push(event.clone());
            cell.set(queued);
            let document = self.window_document(window);
            self.push_element_task(
                window,
                document,
                crate::names::event::STORAGE,
                crate::window::STORAGE_EVENT,
                0,
            );
        }
    }

    /// Makes `event` a `StorageEvent` of `values` and `storage_area`
    /// (again, for `initStorageEvent`).
    pub fn set_storage_event_data(
        &self,
        event: Gc<'gc, crate::Event>,
        values: StorageEventValues,
        storage_area: Option<Gc<'gc, Storage>>,
    ) {
        let data = self.gc.alloc_in(
            &sites::OTHER,
            StorageEventDataInit {
                values: LocalExternal::new(values),
                storage_area,
            },
        );
        event.data.set(self.gc, Some(data.erase()));
    }

    /// `event`'s values and `storageArea`, if it is a `StorageEvent`.
    pub fn storage_event_data(
        &self,
        event: Gc<'gc, crate::Event>,
    ) -> Option<(&'gc StorageEventValues, Option<Gc<'gc, Storage>>)> {
        let data = event.data.get(self.gc)?.downcast::<StorageEventData>()?;
        let storage_area = data.storage_area.get(self.gc);
        Some((data.into_ref().values.get(), storage_area))
    }

    /// The first queued `storage` event of `window` (its task runs).
    pub(crate) fn take_storage_event(&self, window: Gc<'gc, Window>) -> Option<StorageEventInfo> {
        let cell = window.into_ref().storage_events.get();
        let mut queued = cell.take();
        let first = (!queued.is_empty()).then(|| queued.remove(0));
        cell.set(queued);
        first
    }

    /// A `storage` listener was added to `window` (an event handler too):
    /// its areas are to be opened, for it to hear of their changes
    /// (Blink's `DOMWindowStorageController::DidAddEventListener`), by the
    /// engine before the call returns (`take_storage_listened`).
    pub(crate) fn storage_listened(&self, window: Gc<'gc, Window>) {
        let state = &self.changes.storage.listened;
        let mut listened = state.take();
        listened.push(Persistent::new(self.gc, window));
        state.set(listened);
        self.changes
            .microtasks
            .set(self.changes.microtasks.get() | crate::Microtasks::STORAGE_LISTENERS);
    }

    /// The windows given `storage` listeners since the last time, taken.
    pub fn take_storage_listened(&self) -> Vec<Persistent<Window>> {
        self.changes.storage.listened.take()
    }

    pub(crate) fn storage_wrapper_edge(&self, storage: Gc<'gc, Storage>) -> &'gc JsEdge {
        &storage.into_ref().wrapper
    }
}
