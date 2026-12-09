//! WHATWG XMLHttpRequest DOM backing (`XMLHttpRequest`,
//! `XMLHttpRequestUpload`; Blink's `core/xmlhttprequest/xml_http_request.cc`
//! and `xml_http_request_upload.cc`).
//!
//! Both objects are backed by [`EventTargetImpl`] with typed `GcObject` data
//! payloads (`XhrData`, `XhrUploadData`). Plain request/response state lives
//! in a boxed [`XhrState`] moved in and out during mutations (`with_xhr_state`),
//! matching `ImageLoader::requests`. Active async requests are kept alive on
//! [`ExecutionContext::xhrs`] until settled, matching Blink's
//! `XMLHttpRequest::HasPendingActivity`.

use std::cell::Cell;

use elise::{Gc, GcObject, HeapVector, JsEdge, LocalExternal, Member};

use crate::{Blob, Cx, EventTargetImpl, ExecutionContext, Node, NodeRef, sites};

/// `XMLHttpRequest.readyState` constants (WHATWG XHR §4.2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u16)]
pub enum XhrReadyState {
    #[default]
    Unsent = 0,
    Opened = 1,
    HeadersReceived = 2,
    Loading = 3,
    Done = 4,
}

/// `XMLHttpRequestResponseType` (WHATWG XHR §4.6.5).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum XhrResponseType {
    #[default]
    Empty,
    ArrayBuffer,
    Blob,
    Document,
    Json,
    Text,
}

impl XhrResponseType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "",
            Self::ArrayBuffer => "arraybuffer",
            Self::Blob => "blob",
            Self::Document => "document",
            Self::Json => "json",
            Self::Text => "text",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "" => Some(Self::Empty),
            "arraybuffer" => Some(Self::ArrayBuffer),
            "blob" => Some(Self::Blob),
            "document" => Some(Self::Document),
            "json" => Some(Self::Json),
            "text" => Some(Self::Text),
            _ => None,
        }
    }
}

/// Non-GC state of an `XMLHttpRequest`, owned exclusively by [`XhrData`].
pub struct XhrState {
    pub ready_state: XhrReadyState,
    pub send_flag: bool,
    pub synchronous: bool,
    pub request_method: String,
    pub request_url: String,
    pub author_headers: Vec<(String, String)>,
    pub timeout_ms: u32,
    pub timeout_token: u64,
    pub send_start_ms: f64,
    pub cross_origin_credentials: bool,
    pub override_mime_type: Option<String>,
    pub override_mime_essence: Option<String>,
    pub override_mime_charset: Option<String>,
    pub response_type: XhrResponseType,
    /// Monotonically incremented on every `open()`, `send()`, and `abort()`.
    pub generation: u64,
    /// Host fetch id currently in flight (`FetchRequest::id`), if any.
    pub active_fetch_id: Option<u64>,
    pub upload_listener: bool,
    pub upload_complete: bool,
    pub upload_total: u64,
    pub timed_out: bool,
    pub aborted: bool,
    /// Context clock timestamp of the last download `progress` event (50 ms throttle).
    pub last_progress_ms: Option<f64>,
    /// Byte count reported by the last download `progress` event.
    pub last_progress_loaded: Option<u64>,
    /// True after a network / CORS / abort / timeout error cleared the response.
    pub network_error: bool,
    pub response_url: String,
    pub status: u16,
    pub status_text: String,
    /// Filtered response headers as received from the network service.
    pub response_headers: Vec<(String, String)>,
    /// Decoded total expected byte length if computable (`Content-Length` on
    /// responses not decoded from a `Content-Encoding`).
    pub response_total_bytes: Option<u64>,
    /// True once `response_headers` arrived for the active fetch.
    pub headers_received: bool,
    /// True if `Content-Type` header was present in response.
    pub has_response_content_type: bool,
    pub response_mime_essence: String,
    pub response_mime_serialized: String,
    pub response_mime_charset: Option<String>,
    /// Raw decoded (transfer/content-encoding undone) response body bytes.
    pub received_bytes: Vec<u8>,
    /// Incremental text decoding cursor into `received_bytes`.
    pub decoded_offset: usize,
    pub decoded_text: String,
    pub bom_resolved: bool,
    pub text_decoder: Option<encoding_rs::Decoder>,
    /// Whether the cached response object (`ArrayBuffer`, `Blob`, `Document`,
    /// or `Json`) has already been materialized for the current response.
    pub response_object_computed: bool,
    /// True when the materialized response object is `null` (e.g. invalid JSON
    /// or malformed XML) so repeated reads skip re-parsing.
    pub response_object_is_null: bool,
}

impl Default for XhrState {
    fn default() -> Self {
        Self {
            ready_state: XhrReadyState::Unsent,
            send_flag: false,
            synchronous: false,
            request_method: String::new(),
            request_url: String::new(),
            author_headers: Vec::new(),
            timeout_ms: 0,
            timeout_token: 0,
            send_start_ms: 0.0,
            cross_origin_credentials: false,
            override_mime_type: None,
            override_mime_essence: None,
            override_mime_charset: None,
            response_type: XhrResponseType::Empty,
            generation: 0,
            active_fetch_id: None,
            upload_listener: false,
            upload_complete: false,
            upload_total: 0,
            timed_out: false,
            aborted: false,
            last_progress_ms: None,
            last_progress_loaded: None,
            network_error: true,
            response_url: String::new(),
            status: 0,
            status_text: String::new(),
            response_headers: Vec::new(),
            response_total_bytes: None,
            headers_received: false,
            has_response_content_type: false,
            response_mime_essence: String::new(),
            response_mime_serialized: String::new(),
            response_mime_charset: None,
            received_bytes: Vec::new(),
            decoded_offset: 0,
            decoded_text: String::new(),
            bom_resolved: false,
            text_decoder: None,
            response_object_computed: false,
            response_object_is_null: false,
        }
    }
}

impl XhrState {
    /// Resets response state to a network error (empty body, status 0, no headers).
    pub fn reset_response(&mut self) {
        self.network_error = true;
        self.response_url.clear();
        self.status = 0;
        self.status_text.clear();
        self.response_headers.clear();
        self.response_total_bytes = None;
        self.headers_received = false;
        self.has_response_content_type = false;
        self.response_mime_essence.clear();
        self.response_mime_serialized.clear();
        self.response_mime_charset = None;
        self.received_bytes.clear();
        self.decoded_offset = 0;
        self.decoded_text.clear();
        self.bom_resolved = false;
        self.text_decoder = None;
        self.response_object_computed = false;
        self.response_object_is_null = false;
        self.last_progress_ms = None;
        self.last_progress_loaded = None;
    }

    /// Invalidates cached text decoding state (e.g. if `overrideMimeType` is
    /// called in `HEADERS_RECEIVED` before `LOADING`).
    pub fn reset_text_cache(&mut self) {
        self.decoded_offset = 0;
        self.decoded_text.clear();
        self.bom_resolved = false;
        self.text_decoder = None;
    }
}

/// GC-traced payload for `XMLHttpRequest` (attached to [`EventTargetImpl::xhr`]).
#[derive(GcObject)]
pub struct XhrData {
    context: Member<ExecutionContext>,
    upload: Member<EventTargetImpl>,
    response_blob: Member<Blob>,
    response_document: Member<Node>,
    /// Cached V8 value for `responseType == "arraybuffer"` or `"json"`.
    response_js: JsEdge,
    state: LocalExternal<Cell<Option<Box<XhrState>>>>,
}

/// GC-traced payload for `XMLHttpRequestUpload` (attached to [`EventTargetImpl::xhr_upload`]).
#[derive(GcObject)]
pub struct XhrUploadData {
    context: Member<ExecutionContext>,
    xhr: Member<EventTargetImpl>,
}

impl<'gc> Cx<'_, 'gc> {
    /// Creates a new `XMLHttpRequest` bound to `context`.
    pub fn create_xhr(&self, context: Gc<'gc, ExecutionContext>) -> Gc<'gc, EventTargetImpl> {
        let target = self.create_event_target();
        let data = self.gc.alloc_in(
            &sites::OTHER,
            XhrDataInit {
                context: Some(context),
                upload: None,
                response_blob: None,
                response_document: None,
                response_js: (),
                state: LocalExternal::new(Cell::new(Some(Box::default()))),
            },
        );
        target.xhr.set(self.gc, Some(data));
        target
    }

    pub fn is_xhr(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        target.xhr.get(self.gc).is_some()
    }

    pub fn is_xhr_upload(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        target.xhr_upload.get(self.gc).is_some()
    }

    pub fn xhr_context(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, ExecutionContext>> {
        target
            .xhr
            .get(self.gc)
            .and_then(|data| data.context.get(self.gc))
            .or_else(|| {
                target
                    .xhr_upload
                    .get(self.gc)
                    .and_then(|data| data.context.get(self.gc))
            })
    }

    /// Returns `xhr`'s `XMLHttpRequestUpload` object, allocating it lazily once.
    pub fn xhr_upload(&self, xhr: Gc<'gc, EventTargetImpl>) -> Gc<'gc, EventTargetImpl> {
        let data = xhr.xhr.get(self.gc).expect("an XMLHttpRequest");
        if let Some(upload) = data.upload.get(self.gc) {
            return upload;
        }
        let upload = self.create_event_target();
        let upload_data = self.gc.alloc_in(
            &sites::OTHER,
            XhrUploadDataInit {
                context: data.context.get(self.gc),
                xhr: Some(xhr),
            },
        );
        upload.xhr_upload.set(self.gc, Some(upload_data));
        data.upload.set(self.gc, Some(upload));
        upload
    }

    /// Returns `xhr`'s `XMLHttpRequestUpload` object if already allocated.
    pub fn xhr_upload_if_created(
        &self,
        xhr: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, EventTargetImpl>> {
        xhr.xhr.get(self.gc)?.upload.get(self.gc)
    }

    /// Whether `xhr.upload` currently has at least one registered event listener.
    pub fn xhr_upload_has_listeners(&self, xhr: Gc<'gc, EventTargetImpl>) -> bool {
        self.xhr_upload_if_created(xhr)
            .is_some_and(|upload| self.event_target_has_any_listeners(upload))
    }

    /// Borrows `xhr`'s [`XhrState`] exclusively by moving it out and restoring it.
    pub fn with_xhr_state<R>(
        &self,
        xhr: Gc<'gc, EventTargetImpl>,
        f: impl FnOnce(&mut XhrState) -> R,
    ) -> R {
        let data = xhr.xhr.get(self.gc).expect("an XMLHttpRequest");
        let mut state = data
            .state
            .take()
            .expect("XMLHttpRequest state is not re-entrantly borrowed");
        let out = f(&mut state);
        data.state.set(Some(state));
        out
    }

    /// Clears GC-held cached response objects (`Blob`, `Document`) and marks
    /// `response_object_computed = false`. (The `JsEdge` slot is overwritten on
    /// next materialization and cleared via `clear_xhr_js_cache` when needed.)
    pub fn clear_xhr_response_cache(&self, xhr: Gc<'gc, EventTargetImpl>) {
        let data = xhr.xhr.get(self.gc).expect("an XMLHttpRequest");
        data.response_blob.set(self.gc, None);
        data.response_document.set(self.gc, None);
        self.with_xhr_state(xhr, |state| {
            state.response_object_computed = false;
            state.response_object_is_null = false;
        });
    }

    pub fn xhr_response_blob(&self, xhr: Gc<'gc, EventTargetImpl>) -> Option<Gc<'gc, Blob>> {
        xhr.xhr.get(self.gc)?.response_blob.get(self.gc)
    }

    pub fn set_xhr_response_blob(
        &self,
        xhr: Gc<'gc, EventTargetImpl>,
        blob: Option<Gc<'gc, Blob>>,
    ) {
        let data = xhr.xhr.get(self.gc).expect("an XMLHttpRequest");
        data.response_blob.set(self.gc, blob);
    }

    pub fn xhr_response_document(&self, xhr: Gc<'gc, EventTargetImpl>) -> Option<NodeRef<'gc>> {
        xhr.xhr.get(self.gc)?.response_document.get(self.gc)
    }

    pub fn set_xhr_response_document(
        &self,
        xhr: Gc<'gc, EventTargetImpl>,
        document: Option<NodeRef<'gc>>,
    ) {
        let data = xhr.xhr.get(self.gc).expect("an XMLHttpRequest");
        data.response_document.set(self.gc, document);
    }

    /// Returns the `JsEdge` slot holding a cached V8 `ArrayBuffer` or parsed
    /// JSON value, along with whether it has been computed and whether it is `null`.
    pub fn xhr_response_js_edge(&self, xhr: Gc<'gc, EventTargetImpl>) -> (&JsEdge, bool, bool) {
        let data = xhr.xhr.get(self.gc).expect("an XMLHttpRequest");
        let (computed, is_null) = self.with_xhr_state(xhr, |s| {
            (s.response_object_computed, s.response_object_is_null)
        });
        (&data.into_ref().response_js, computed, is_null)
    }

    /// Keeps `xhr` alive on its [`ExecutionContext`] while an async request is
    /// in flight (Blink's `XMLHttpRequest::HasPendingActivity`).
    pub fn xhr_register_active(&self, xhr: Gc<'gc, EventTargetImpl>) {
        let Some(context) = self.xhr_context(xhr) else {
            return;
        };
        let list = match context.xhrs.get(self.gc) {
            Some(list) => list,
            None => {
                let list = HeapVector::new(self.gc, 2);
                context.xhrs.set(self.gc, Some(list));
                list
            }
        };
        for i in 0..list.len() {
            if let Some(existing) = list.get(self.gc, i)
                && Gc::ptr_eq(existing, xhr)
            {
                return;
            }
        }
        list.push(self.gc, xhr);
    }

    /// Releases `xhr` from its [`ExecutionContext`]'s active set once settled.
    pub fn xhr_unregister_active(&self, xhr: Gc<'gc, EventTargetImpl>) {
        let Some(context) = self.xhr_context(xhr) else {
            return;
        };
        let Some(list) = context.xhrs.get(self.gc) else {
            return;
        };
        let mut i = 0;
        while let Some(existing) = list.get(self.gc, i) {
            if Gc::ptr_eq(existing, xhr) {
                list.remove(self.gc, i);
            } else {
                i = i.saturating_add(1);
            }
        }
    }

    /// Finds the active `XMLHttpRequest` in `context` whose `active_fetch_id`
    /// equals `fetch_id`.
    pub fn find_active_xhr(
        &self,
        context: Gc<'gc, ExecutionContext>,
        fetch_id: u64,
    ) -> Option<Gc<'gc, EventTargetImpl>> {
        let list = context.xhrs.get(self.gc)?;
        for i in 0..list.len() {
            let Some(xhr) = list.get(self.gc, i) else {
                continue;
            };
            if self.with_xhr_state(xhr, |s| s.active_fetch_id == Some(fetch_id)) {
                return Some(xhr);
            }
        }
        None
    }

    /// Number of active `XMLHttpRequest`s currently kept alive by `context`.
    pub fn active_xhrs_for_testing(&self, context: Gc<'gc, ExecutionContext>) -> usize {
        context.xhrs.get(self.gc).map_or(0, |list| list.len())
    }

    /// Whether `xhr`'s owning context is a worker global scope.
    pub fn xhr_in_worker(&self, xhr: Gc<'gc, EventTargetImpl>) -> bool {
        self.xhr_context(xhr)
            .is_some_and(|context| self.context_document(context).is_none())
    }

    /// The owning `Document` of a window-realm `XMLHttpRequest`, or `None` for
    /// a worker-realm request.
    pub fn xhr_owner_document(&self, xhr: Gc<'gc, EventTargetImpl>) -> Option<NodeRef<'gc>> {
        let context = self.xhr_context(xhr)?;
        self.context_document(context)
    }
}
