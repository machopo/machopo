//! HTML Drag-and-Drop's minimal plain-text `DataTransfer` and Clipboard API's
//! `ClipboardEvent` data (Blink's `core/clipboard/data_transfer.h` and
//! `core/events/clipboard_event.h`).

use std::cell::RefCell;

use elise::{Gc, GcObject, JsEdge, LocalExternal, Member};

use crate::{Cx, Event, sites};

/// Access policy for a [`DataTransfer`] drag/clipboard data store (HTML's drag
/// data store mode + Blink's `DataTransferAccessPolicy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataTransferMode {
    /// Script-constructed `new DataTransfer()`: readable and writable.
    ReadWrite,
    /// `paste` event: `getData` and `types` allowed; `setData`/`clearData` are
    /// no-ops.
    ReadOnly,
    /// `copy`/`cut` event: `setData`/`clearData` allowed; `getData` returns
    /// `""` and `types` is empty.
    WriteOnly,
    /// After event dispatch finishes: reads return empty and writes are no-ops.
    Protected,
}

#[derive(Debug)]
struct DataTransferState {
    mode: DataTransferMode,
    drop_effect: String,
    effect_allowed: String,
    entries: Vec<(String, String)>,
    modified: bool,
}

/// HTML's `DataTransfer` (plain-text subset used by `ClipboardEvent`).
#[derive(GcObject)]
pub struct DataTransfer {
    state: LocalExternal<RefCell<DataTransferState>>,
    wrapper: JsEdge,
}

/// Clipboard API's `ClipboardEvent` payload stored in `Event::data`.
#[derive(GcObject)]
pub struct ClipboardEventData {
    clipboard_data: Member<DataTransfer>,
}

/// Normalizes a `DataTransfer` format string per HTML §6.11.3:
/// ASCII lowercase, `"text"` -> `"text/plain"`, `"url"` -> `"text/uri-list"`.
fn normalize_format(format: &str) -> (String, bool) {
    let lower = format.to_ascii_lowercase();
    if lower == "text" {
        ("text/plain".to_owned(), false)
    } else if lower == "url" {
        ("text/uri-list".to_owned(), true)
    } else {
        (lower, false)
    }
}

fn is_valid_drop_effect(value: &str) -> bool {
    matches!(value, "none" | "copy" | "link" | "move")
}

fn is_valid_effect_allowed(value: &str) -> bool {
    matches!(
        value,
        "none"
            | "copy"
            | "copyLink"
            | "copyMove"
            | "link"
            | "linkMove"
            | "move"
            | "all"
            | "uninitialized"
    )
}

impl<'gc> Cx<'_, 'gc> {
    /// Allocates a new `DataTransfer` with `mode` and initial `effect_allowed`.
    pub fn create_data_transfer(
        &self,
        mode: DataTransferMode,
        effect_allowed: &str,
    ) -> Gc<'gc, DataTransfer> {
        let initial_allowed = if is_valid_effect_allowed(effect_allowed) {
            effect_allowed.to_owned()
        } else {
            "uninitialized".to_owned()
        };
        self.gc.alloc_in(
            &sites::OTHER,
            DataTransferInit {
                state: LocalExternal::new(RefCell::new(DataTransferState {
                    mode,
                    drop_effect: "none".to_owned(),
                    effect_allowed: initial_allowed,
                    entries: Vec::new(),
                    modified: false,
                })),
                wrapper: (),
            },
        )
    }

    /// Updates `dt`'s access mode (e.g. transitioning to
    /// [`DataTransferMode::Protected`] once a clipboard event finishes).
    pub fn data_transfer_set_mode(&self, dt: Gc<'gc, DataTransfer>, mode: DataTransferMode) {
        dt.into_ref().state.get().borrow_mut().mode = mode;
    }

    /// Current access mode of `dt`.
    pub fn data_transfer_mode(&self, dt: Gc<'gc, DataTransfer>) -> DataTransferMode {
        dt.into_ref().state.get().borrow().mode
    }

    /// Seeds a UA-supplied format entry on `dt` (such as `"text/plain"` for a
    /// `paste` event) regardless of `mode` and without marking `modified`.
    pub fn data_transfer_seed(&self, dt: Gc<'gc, DataTransfer>, format: &str, data: &str) {
        let (normalized, _) = normalize_format(format);
        let mut state = dt.into_ref().state.get().borrow_mut();
        if let Some((_, existing)) = state.entries.iter_mut().find(|(key, _)| *key == normalized) {
            *existing = data.to_owned();
        } else {
            state.entries.push((normalized, data.to_owned()));
        }
    }

    /// Whether script mutated `dt` via `setData` or `clearData`.
    pub fn data_transfer_was_modified(&self, dt: Gc<'gc, DataTransfer>) -> bool {
        dt.into_ref().state.get().borrow().modified
    }

    /// Internal UA readout of `"text/plain"` regardless of access mode (used
    /// after `copy`/`cut` dispatch when script called `preventDefault()` and
    /// `setData`).
    pub fn data_transfer_plain_text_internal(&self, dt: Gc<'gc, DataTransfer>) -> String {
        dt.into_ref()
            .state
            .get()
            .borrow()
            .entries
            .iter()
            .find(|(key, _)| key == "text/plain")
            .map(|(_, value)| value.clone())
            .unwrap_or_default()
    }

    /// `DataTransfer.prototype.getData(format)`.
    pub fn data_transfer_get_data(&self, dt: Gc<'gc, DataTransfer>, format: &str) -> String {
        let state = dt.into_ref().state.get().borrow();
        if !matches!(
            state.mode,
            DataTransferMode::ReadWrite | DataTransferMode::ReadOnly
        ) {
            return String::new();
        }
        let (normalized, url_alias) = normalize_format(format);
        let Some((_, value)) = state.entries.iter().find(|(key, _)| *key == normalized) else {
            return String::new();
        };
        if url_alias {
            // HTML §6.11.3: for the "url" alias, return the first non-comment
            // line of the `text/uri-list` payload.
            value
                .split("\r\n")
                .flat_map(|line| line.split('\n'))
                .find(|line| !line.starts_with('#') && !line.is_empty())
                .unwrap_or("")
                .to_owned()
        } else {
            value.clone()
        }
    }

    /// `DataTransfer.prototype.setData(format, data)`.
    pub fn data_transfer_set_data(&self, dt: Gc<'gc, DataTransfer>, format: &str, data: &str) {
        let mut state = dt.into_ref().state.get().borrow_mut();
        if !matches!(
            state.mode,
            DataTransferMode::ReadWrite | DataTransferMode::WriteOnly
        ) {
            return;
        }
        let (normalized, _) = normalize_format(format);
        if let Some((_, existing)) = state.entries.iter_mut().find(|(key, _)| *key == normalized) {
            *existing = data.to_owned();
        } else {
            state.entries.push((normalized, data.to_owned()));
        }
        state.modified = true;
    }

    /// `DataTransfer.prototype.clearData(format?)`.
    pub fn data_transfer_clear_data(&self, dt: Gc<'gc, DataTransfer>, format: Option<&str>) {
        let mut state = dt.into_ref().state.get().borrow_mut();
        if !matches!(
            state.mode,
            DataTransferMode::ReadWrite | DataTransferMode::WriteOnly
        ) {
            return;
        }
        match format {
            Some(fmt) => {
                let (normalized, _) = normalize_format(fmt);
                state.entries.retain(|(key, _)| *key != normalized);
            }
            None => state.entries.clear(),
        }
        state.modified = true;
    }

    /// `DataTransfer.prototype.types`.
    pub fn data_transfer_types(&self, dt: Gc<'gc, DataTransfer>) -> Vec<String> {
        let state = dt.into_ref().state.get().borrow();
        if !matches!(
            state.mode,
            DataTransferMode::ReadWrite | DataTransferMode::ReadOnly
        ) {
            return Vec::new();
        }
        state.entries.iter().map(|(key, _)| key.clone()).collect()
    }

    /// `DataTransfer.prototype.dropEffect` getter.
    pub fn data_transfer_drop_effect(&self, dt: Gc<'gc, DataTransfer>) -> String {
        dt.into_ref().state.get().borrow().drop_effect.clone()
    }

    /// `DataTransfer.prototype.dropEffect` setter.
    pub fn data_transfer_set_drop_effect(&self, dt: Gc<'gc, DataTransfer>, value: &str) {
        if is_valid_drop_effect(value) {
            dt.into_ref().state.get().borrow_mut().drop_effect = value.to_owned();
        }
    }

    /// `DataTransfer.prototype.effectAllowed` getter.
    pub fn data_transfer_effect_allowed(&self, dt: Gc<'gc, DataTransfer>) -> String {
        dt.into_ref().state.get().borrow().effect_allowed.clone()
    }

    /// `DataTransfer.prototype.effectAllowed` setter.
    pub fn data_transfer_set_effect_allowed(&self, dt: Gc<'gc, DataTransfer>, value: &str) {
        let mut state = dt.into_ref().state.get().borrow_mut();
        if matches!(
            state.mode,
            DataTransferMode::ReadWrite | DataTransferMode::WriteOnly
        ) && is_valid_effect_allowed(value)
        {
            state.effect_allowed = value.to_owned();
        }
    }

    /// Wrapper edge for `DataTransfer`.
    pub(crate) fn data_transfer_wrapper_edge(&self, dt: Gc<'gc, DataTransfer>) -> &'gc JsEdge {
        &dt.into_ref().wrapper
    }

    /// Attaches `ClipboardEvent` payload (`clipboardData`) to `event`.
    pub fn set_clipboard_event_data(
        &self,
        event: Gc<'gc, Event>,
        clipboard_data: Option<Gc<'gc, DataTransfer>>,
    ) {
        let data = self
            .gc
            .alloc_in(&sites::OTHER, ClipboardEventDataInit { clipboard_data });
        event.data.set(self.gc, Some(data.erase()));
    }

    /// Whether `event` is a `ClipboardEvent`.
    pub fn is_clipboard_event(&self, event: Gc<'gc, Event>) -> bool {
        event
            .data
            .get(self.gc)
            .and_then(|data| data.downcast::<ClipboardEventData>())
            .is_some()
    }

    /// Returns `event`'s `DataTransfer` if `event` is a `ClipboardEvent` and
    /// carries a non-null `clipboardData`.
    pub fn clipboard_event_data(&self, event: Gc<'gc, Event>) -> Option<Gc<'gc, DataTransfer>> {
        let data = event.data.get(self.gc)?.downcast::<ClipboardEventData>()?;
        data.clipboard_data.get(self.gc)
    }
}
