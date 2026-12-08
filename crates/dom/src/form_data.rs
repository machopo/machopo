//! WHATWG XMLHttpRequest's `FormData` (https://xhr.spec.whatwg.org/#interface-formdata)
//! and HTML's `FormDataEvent` data (Blink's `core/html/forms/form_data.h` and
//! `form_data_event.h`).
//!
//! Each `FormDataEntry` is an immutable `GcObject` so `File` entries
//! (`Member<Blob>`) stay GC-traced and keep their exact JS wrapper identity
//! across `get()`, `getAll()`, iteration, and cloning into a new `FormData`.

use elise::{Gc, GcObject, HeapVector, JsEdge, LocalExternal, Member};

use crate::{Blob, Cx, DomString, Event, Node, NodeRef, sites};

/// One entry in a `FormData`'s entry list: `file` is `Some` for a `File`
/// entry (a `dom::Blob` with `FileInfo`), otherwise `text` holds the string
/// value. Immutable once allocated so cloned `FormData` lists may share entries.
#[derive(GcObject)]
pub struct FormDataEntry {
    name: LocalExternal<DomString>,
    text: LocalExternal<Option<DomString>>,
    file: Member<Blob>,
}

/// WHATWG XHR's `FormData`: an ordered list of name/value entries where each
/// value is either a `USVString` or a `File`.
#[derive(GcObject)]
pub struct FormData {
    entries: Member<HeapVector<FormDataEntry>>,
    wrapper: JsEdge,
}

/// HTML's `FormDataEvent` payload stored in `Event::data`.
#[derive(GcObject)]
pub struct FormDataEventData {
    form_data: Member<FormData>,
}

/// HTML's `SubmitEvent` payload stored in `Event::data`.
#[derive(GcObject)]
pub struct SubmitEventData {
    submitter: Member<Node>,
}

/// An entry value read from or written to a [`FormData`].
#[derive(Clone)]
pub enum FormDataValue<'gc> {
    String(DomString),
    File(Gc<'gc, Blob>),
}

impl<'gc> Cx<'_, 'gc> {
    fn alloc_form_data_entry(
        &self,
        name: &str,
        value: FormDataValue<'gc>,
    ) -> Gc<'gc, FormDataEntry> {
        let (text, file) = match value {
            FormDataValue::String(s) => (Some(s), None),
            FormDataValue::File(f) => (None, Some(f)),
        };
        self.gc.alloc_in(
            &sites::OTHER,
            FormDataEntryInit {
                name: LocalExternal::new(DomString::new(name)),
                text: LocalExternal::new(text),
                file,
            },
        )
    }

    fn entry_value(&self, entry: Gc<'gc, FormDataEntry>) -> FormDataValue<'gc> {
        if let Some(file) = entry.file.get(self.gc) {
            FormDataValue::File(file)
        } else {
            let text = entry
                .into_ref()
                .text
                .get()
                .clone()
                .unwrap_or_else(|| DomString::new(""));
            FormDataValue::String(text)
        }
    }

    fn ensure_form_data_entries(
        &self,
        form_data: Gc<'gc, FormData>,
    ) -> Gc<'gc, HeapVector<FormDataEntry>> {
        if let Some(list) = form_data.entries.get(self.gc) {
            return list;
        }
        let list = HeapVector::new(self.gc, 0);
        form_data.entries.set(self.gc, Some(list));
        list
    }

    /// Allocates an empty `FormData`.
    pub fn create_form_data(&self) -> Gc<'gc, FormData> {
        self.gc.alloc_in(
            &sites::OTHER,
            FormDataInit {
                entries: None,
                wrapper: (),
            },
        )
    }

    /// Appends clones of all entries from `source` to `dest` (sharing immutable
    /// `FormDataEntry` nodes so `File` wrapper identity is preserved).
    pub fn copy_form_data_entries(&self, source: Gc<'gc, FormData>, dest: Gc<'gc, FormData>) {
        let Some(src) = source.entries.get(self.gc) else {
            return;
        };
        let len = src.len();
        if len == 0 {
            return;
        }
        let dst = self.ensure_form_data_entries(dest);
        for i in 0..len {
            if let Some(entry) = src.get(self.gc, i) {
                dst.push(self.gc, entry);
            }
        }
    }

    /// Appends `(name, value)` to the end of `form_data`'s entry list.
    pub fn form_data_append(
        &self,
        form_data: Gc<'gc, FormData>,
        name: &str,
        value: FormDataValue<'gc>,
    ) {
        let entry = self.alloc_form_data_entry(name, value);
        let list = self.ensure_form_data_entries(form_data);
        list.push(self.gc, entry);
    }

    /// Removes every entry whose name equals `name`.
    pub fn form_data_delete(&self, form_data: Gc<'gc, FormData>, name: &str) {
        let Some(list) = form_data.entries.get(self.gc) else {
            return;
        };
        let len = list.len();
        let mut kept = Vec::with_capacity(len);
        let mut removed = false;
        for i in 0..len {
            if let Some(entry) = list.get(self.gc, i) {
                if *entry.into_ref().name.get() == name {
                    removed = true;
                } else {
                    kept.push(entry);
                }
            }
        }
        if !removed {
            return;
        }
        list.clear(self.gc);
        for entry in kept {
            list.push(self.gc, entry);
        }
    }

    /// Replaces the first entry named `name` with `(name, value)` and removes
    /// any subsequent entries named `name`; appends if no entry is named `name`.
    pub fn form_data_set(
        &self,
        form_data: Gc<'gc, FormData>,
        name: &str,
        value: FormDataValue<'gc>,
    ) {
        let replacement = self.alloc_form_data_entry(name, value);
        let list = self.ensure_form_data_entries(form_data);
        let len = list.len();
        let mut next = Vec::with_capacity(len.saturating_add(1));
        let mut replaced = false;
        for i in 0..len {
            if let Some(entry) = list.get(self.gc, i) {
                if *entry.into_ref().name.get() == name {
                    if !replaced {
                        next.push(replacement);
                        replaced = true;
                    }
                } else {
                    next.push(entry);
                }
            }
        }
        if !replaced {
            list.push(self.gc, replacement);
            return;
        }
        list.clear(self.gc);
        for entry in next {
            list.push(self.gc, entry);
        }
    }

    /// Returns the value of the first entry named `name`, or `None`.
    pub fn form_data_get(
        &self,
        form_data: Gc<'gc, FormData>,
        name: &str,
    ) -> Option<FormDataValue<'gc>> {
        let list = form_data.entries.get(self.gc)?;
        for i in 0..list.len() {
            if let Some(entry) = list.get(self.gc, i)
                && *entry.into_ref().name.get() == name
            {
                return Some(self.entry_value(entry));
            }
        }
        None
    }

    /// Returns the values of all entries named `name`, in order.
    pub fn form_data_get_all(
        &self,
        form_data: Gc<'gc, FormData>,
        name: &str,
    ) -> Vec<FormDataValue<'gc>> {
        let Some(list) = form_data.entries.get(self.gc) else {
            return Vec::new();
        };
        let mut values = Vec::new();
        for i in 0..list.len() {
            if let Some(entry) = list.get(self.gc, i)
                && *entry.into_ref().name.get() == name
            {
                values.push(self.entry_value(entry));
            }
        }
        values
    }

    /// Returns whether any entry is named `name`.
    pub fn form_data_has(&self, form_data: Gc<'gc, FormData>, name: &str) -> bool {
        let Some(list) = form_data.entries.get(self.gc) else {
            return false;
        };
        for i in 0..list.len() {
            if let Some(entry) = list.get(self.gc, i)
                && *entry.into_ref().name.get() == name
            {
                return true;
            }
        }
        false
    }

    /// Returns the `(name, value)` pair at `index`, or `None` if past the end.
    pub fn form_data_entry_at(
        &self,
        form_data: Gc<'gc, FormData>,
        index: usize,
    ) -> Option<(DomString, FormDataValue<'gc>)> {
        let list = form_data.entries.get(self.gc)?;
        let entry = list.get(self.gc, index)?;
        Some((entry.into_ref().name.get().clone(), self.entry_value(entry)))
    }

    /// Returns a snapshot vector of all `(name, value)` entries in order.
    pub fn form_data_entries(
        &self,
        form_data: Gc<'gc, FormData>,
    ) -> Vec<(DomString, FormDataValue<'gc>)> {
        let Some(list) = form_data.entries.get(self.gc) else {
            return Vec::new();
        };
        let len = list.len();
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            if let Some(entry) = list.get(self.gc, i) {
                out.push((entry.into_ref().name.get().clone(), self.entry_value(entry)));
            }
        }
        out
    }

    pub(crate) fn form_data_wrapper_edge(&self, form_data: Gc<'gc, FormData>) -> &'gc JsEdge {
        &form_data.into_ref().wrapper
    }

    /// Attaches `FormDataEvent` payload (`formData`) to `event`.
    pub fn set_form_data_event_data(&self, event: Gc<'gc, Event>, form_data: Gc<'gc, FormData>) {
        let data = self.gc.alloc_in(
            &sites::OTHER,
            FormDataEventDataInit {
                form_data: Some(form_data),
            },
        );
        event.data.set(self.gc, Some(data.erase()));
    }

    /// Returns `event`'s `FormData` if it is a `FormDataEvent`.
    pub fn form_data_event_data(&self, event: Gc<'gc, Event>) -> Option<Gc<'gc, FormData>> {
        let data = event.data.get(self.gc)?.downcast::<FormDataEventData>()?;
        data.form_data.get(self.gc)
    }

    /// Attaches `SubmitEvent` payload (`submitter`) to `event`.
    pub fn set_submit_event_data(&self, event: Gc<'gc, Event>, submitter: Option<NodeRef<'gc>>) {
        let data = self
            .gc
            .alloc_in(&sites::OTHER, SubmitEventDataInit { submitter });
        event.data.set(self.gc, Some(data.erase()));
    }

    /// Returns `Some(submitter)` if `event` is a `SubmitEvent`, or `None` for
    /// any other event.
    pub fn submit_event_data(&self, event: Gc<'gc, Event>) -> Option<Option<NodeRef<'gc>>> {
        let data = event.data.get(self.gc)?.downcast::<SubmitEventData>()?;
        Some(data.submitter.get(self.gc))
    }
}
