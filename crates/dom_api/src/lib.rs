//! The DOM's engine-independent API on the DOM (`dom`), beside
//! `dom_api` until it replaces it: the spec's algorithms with their
//! arguments' checks (names' validity, an HTML document's lowercasing),
//! and the declaration table (`declare!`, `interfaces`) each engine binds
//! from, one typed path a member (`typed`). Blink's DOM interfaces' C++
//! (`Node::appendChild`), not the bindings generated for them.
//!
//! A call is one operation of the DOM: a member's function gets the
//! operation (`ApiCx`), `this` and its arguments as objects of it
//! (`NodeRef<'gc>`, or another interface's, `typed::ObjectType`), and
//! roots nothing. No member here calls script; those
//! that do will root what crosses and end the operation first, as script
//! can't run in one.

#![forbid(unsafe_code)]
#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "tests"
    )
)]

use std::borrow::Cow;
use std::ops::Deref;

use dom::{Cx, NodeKind, NodeRef, names};

// `declare!`'s expansion names the crate's paths as `::dom_api`, here
// as in an engine's crate.
extern crate self as dom_api;

pub mod declare;
pub mod encoding;
mod engine;
mod exception;
pub mod interfaces;
mod names_check;
pub mod typed;

mod activation;
mod animation;
mod animation_frame;
mod animations;
mod attr;
mod blob;
mod broadcast_channel;
mod canvas;
mod caret_position;
mod character_data;
mod child_node;
mod clipboard;
mod collection;
mod computed_style;
mod content_editable;
mod controls;
mod cookie;
mod css_namespace;
mod css_style;
mod css_style_sheet;
mod cssom;
mod custom_elements;
mod indexed_db;
mod navigator_clipboard;
mod popover;
/// The document parser's host, which `ScriptEngine` is.
pub use ::html::parser::ParserHost;
pub use ::url::Origin;
pub use custom_elements::{
    LifecycleCallback, created as check_created_custom_element,
    failed_element as failed_custom_element, invoke_left_ce_reactions,
    process_backup_element_queue, upgradable as check_custom_element_upgradable,
};
mod abort;
pub use abort::signal_abort;
mod body;
mod crypto;
mod csp;
mod dataset;
mod dialog;
mod document;
pub mod document_loader;
mod document_type;
mod dom_implementation;
mod editing;
mod effect;
mod element;
mod event;
mod event_target;
mod eventsource;
mod fetch;
mod file_reader;
mod focus;
mod font_loading;
mod form_data;
mod forms;
mod frame;
mod frame_ops;
pub mod frame_tree;
mod frames;
pub mod fullscreen;
mod geolocation;
mod geometry;
mod geometry_interfaces;
mod handlers;
mod headers;
mod history;
mod html;
mod hyperlink;
mod idle;
mod image;
pub mod import_map;
mod inner_text;
mod input;
mod intersection_observer;
mod layout;
mod lifecycle;
mod link_style;
mod list_box;
mod location;
mod markup;
mod media_controls;
mod media_element;
mod media_query_list;
mod media_source;
mod menu_list;
mod message;
pub mod module;
mod mutation_observer;
mod navigator;
mod node;
mod notification;
mod page_selection;
mod parent_node;
mod performance;
mod permissions;
mod permissions_policy;
mod query;
mod range;
mod reflect;
pub mod reporting;
mod request;
mod reveal;
mod screen;
mod simple_dialogs;
pub use image::element_referrer_policy;
mod resize_observer;
mod response;
mod script;
mod scroll;
mod select;
mod selection;
mod selection_modify;
mod shadow_root;
mod slider;
mod slot;
mod storage;
mod storage_access;
mod storage_manager;
pub mod subresource;
mod svg;
mod svg_geometry;
mod table;
mod text_control;
mod text_encoding;
mod text_track;
pub(crate) use dom::time_clamper;
mod timer;
mod token_list;
mod traversal;
mod ui_event;
mod url;
mod validity;
mod wake_lock;
mod webdriver;
mod webgl;
mod websocket;
mod window;
mod window_or_worker_global_scope;
mod worker;
mod xhr;
mod xpath;

/// What `EventHandler` says the pointer looks like: `cursor`'s keyword,
/// `auto` resolved.
pub use ::computed_style::CursorKeyword;
pub use animation::{notice_steps, settle_animation_notices, settle_started_animations};
pub use animation_frame::{run_animation_frame_callbacks, run_video_frame_callbacks};
pub use animations::{AnimationsUpdate, update_animations};
pub use blob::{
    BlobPullResult, BlobReadEvent, BlobReadKind, PendingRemoteBlobRead, RemoteBlobConsumer,
    StreamSink, handle_blob_read_finish, handle_blob_read_progress, settle_body_read_bytes,
};
pub use body::{WasmBody, WasmSource, wasm_source};
pub use canvas::flush_dirty_placeholders;
pub use computed_style::{computed_style_for_devtools, computed_values_for_devtools};
pub use cookie::{CookieCall, CookieHost, CookieReply};
pub use css_style_sheet::create_css_module_sheet;
pub use declare::{
    Interface, InterfaceDesc, Member, MemberKind, Named, Param, TypeDesc, resolve_overload,
};
pub use document::{document_title, page_visibility_changed};
pub use document_loader::DocumentLoader;
pub use dom_api_macros::declare;
pub use engine::{
    AdvanceFocusResult, ChildFrameMade, ChildNavigationAsked, ClassicScript, CommonThreadHosts,
    ConsoleMessage, ConsoleSink, DevToolsInterrupter, DevToolsObjects, DevToolsPage, DevToolsQueue,
    DevToolsQueued, DevToolsSend, DocumentLifecycle, EngineKeyResult, EngineLocalRoot,
    EngineSettings, FetchOrigin, FrameClient, LoadFrame, LoadSink, LocalRootHostBundle,
    MAX_OFFSCREEN_CANVAS_DIMENSION, MAX_RESIZABLE_ARRAY_BUFFER_BYTES,
    MAX_TRANSFERRED_IMAGE_BITMAP_BYTES, MAX_TRANSFERRED_IMAGE_BITMAP_SIDE, MainThreadHostBundle,
    MessageCodec, NavigationAsked, NewWindow, NewWindowAsked, NoPortBridge, OpenedPage, PageId,
    PlatformTaskPriority, PlatformTaskWaker, PortBridge, RemoteFrameAttachment, RemoteFrameInfo,
    RemoteFrameInit, RoutedMessage, ScriptEngine, ScriptRunOutcome, StorageEstimateSink,
    TransferableMessage, TransferredArrayBuffer, TransferredImageBitmap,
    TransferredOffscreenCanvas, WasmScript, WorkerEngine, WorkerGlobalParams, WorkerHostBundle,
    image_bitmaps_within_limit, offscreen_canvases_within_limit, resizable_buffers_within_limit,
};
pub use event::cancel as cancel_event;
pub use event_target::{dispatch, fire_event};
pub use eventsource::{
    on_chunk as event_source_chunk, on_complete as event_source_complete,
    on_response_head as event_source_response_head,
};
pub use exception::{ApiError, DomException, ExceptionName, LEGACY_CODES, legacy_code};
pub use fetch::{
    FetchedResponse, FetchedResponseBody, StreamPullResult, StreamReadEvent, did_receive_response,
};
pub use focus::{
    AdvanceOutcome, advance_focus_from_child, advance_focus_from_parent,
    flush_autofocus_candidates, focus_fixup, init_focused_frame_elsewhere,
    init_focused_frame_local, init_focused_frame_remote, page_focus_changed,
    set_focused_frame_elsewhere, set_focused_frame_local, set_focused_frame_remote,
    set_initial_focus, set_page_focused,
};
pub use font_loading::apply_font_loading_updates;
pub use frame::{
    ChildNavigation, DevToolsFrameToken, FrameId, FrameReplicationState, FrameToken,
    LocalFrameToken, NavigationHere, NavigationRequest, OpenedWindow, PortId, RemoteFrameToken,
    SurfaceId, WindowOpen, child_navigation_here, child_windows, commit_document,
    document_cross_origin_isolated, document_is_secure_context, document_sandbox,
    documents_in_tree_order, fill_initial_about_blank, frame_tree_walks_for_testing,
    iframe_sandbox, is_url_potentially_trustworthy, named_child_windows,
    navigate_child_to_fragment, new_frame_token, note_blocked_script, origin, remote_child_windows,
    remote_closed, remote_named_child_windows, remote_opener, remote_parent, remote_top,
    same_origin, same_origin_domain, scripting_disabled, set_document_cross_origin_isolated,
    set_document_is_secure_context, set_document_sandbox, update_elements,
};
pub use frame::{call_remote_window_ask, new_port_id};
pub use frame_ops::{
    RealmOrigin, WindowRoot, create_child, create_remote_frame, destroy_local_root, discard_child,
    discard_descendants, frames_gone, inherits_owners_origin, install_new_document, navigate_child,
    open_window, stop_frame_loading, swap_local_root_to_remote, swap_local_to_remote,
    swap_remote_to_local, unload_child,
};
pub use frames::{FrameEngine, Frames, LocalFrame, LocalRootData, Pending, RemoteFrame};
pub use fullscreen::{
    handle_browser_enter_fullscreen, handle_browser_exit_fullscreen,
    handle_browser_fullscreen_rejected, run_fullscreen_steps,
};
pub use gfx::PointF;
pub use history::{
    can_have_url_rewritten, fragment_target, indicated_element, restore_history,
    traverse_within_document, update_target_element,
};
pub use idle::run_idle_callback;
pub use image::{
    react_to_environment_changes, run_image_updates, send_image_fetches, send_image_fetches_for,
};
pub use indexed_db::{
    AdoptedIdbEvent, AdoptedIdbEventKind, IdbBackfillInput, IdbBackfillRecord, IdbCursorField,
    IdbEventAnswer, IdbKeyPathOwner, IdbPreparedCursorUpdate, IdbPreparedPut, IdbPutFailure,
    IdbSourceObject, IndexedDbIds, IndexedDbSink, OutboundIdbRequest,
    deactivate_context as deactivate_indexed_db_context,
    deactivate_pending_transactions as deactivate_indexed_db_transactions,
    handle_event as handle_indexed_db_event, request_failure as indexed_db_request_failure,
};
pub use input::{
    EventHandler, KeyInput, KeyResult, MouseAction, MouseButton, MouseInput, WheelInput,
    handle_bubbled_key_scroll,
};
pub use interfaces::{CALLBACK_INTERFACES, INTERFACES};
pub use intersection_observer::{
    ComputedIntersection, notify_intersection_observers, update_intersections,
};
pub use layout::{
    FontFaceStatusChange, FontLoadingHost, FontLoadingUpdates, FontMatchQuery, FrameLayout, Hit,
    LayoutCell, Layouts, PageCaretHit, PagePositionHit, VerticalStep, VisualLine, VisualLineEnd,
    VisualLineItem, VisualTextCluster,
};
pub use lifecycle::{
    DocumentReadiness, LoadCheck, check_completed, dispatch_remote_frame_load, document_ready,
    remote_frame_loading, report_unhandled_rejection, unload_document,
};
pub use link_style::send_sheet_fetches;
pub use location::call_remote_navigate;
pub use media_element::{run_media_updates, settle_plays};
pub use media_query_list::{matches_media, report_media_query_changes};
pub use menu_list::{
    PopupItem, PopupItemKind, PopupResult, can_keep_popup, popup_items, popup_menu_closed,
};
pub use message::call_remote_window_post_message;
pub use mutation_observer::deliver_mutations;
pub use navigator::{InputMonitor, PendingInput};
pub use navigator_clipboard::{
    handle_browser_clipboard_text, handle_browser_clipboard_text_written,
};
pub use performance::{
    RANDOMIZED_TRIGGER_RATE, add_ended_load, add_ended_load_in, add_resource_timing,
};
pub use permissions::{handle_browser_permission_changed, handle_browser_permission_status};
/// What a DevTools session has on, as an engine is given it with its attach
/// (`DevToolsQueued::Attach`).
/// A keyboard scrolling key shared with `protocol` and `compositor`.
pub use protocol::input::KeyScrollKey;
/// Where sequential focus traversal enters or resumes in a local root (`AdvanceFocus`).
pub use protocol::renderer::AdvanceFocusFrom;
pub use protocol::renderer::DevToolsSessionState;
/// Which frame owns tab focus relative to a local root (`SetFocusedFrame`).
pub use protocol::renderer::FocusedFrameTarget;
/// A document's and a frame's sandbox flags, as the browser has them
/// (`protocol`'s): what an engine reads of them.
pub use protocol::sandbox::SandboxFlags;
pub use protocol::{BoundedFrameName, bounded_frame_name};
pub use resize_observer::{
    ResizeObserverRound, gather_and_broadcast, has_resize_observations, report_loop_error,
};
pub use script::{
    ModuleSource, ModuleStart, Prepared, is_javascript_mime_type, prepare_script,
    prepare_wasm_script, run_script_task, script_fetch_metadata, send_script_fetches,
    send_script_fetches_for, uses_credentials,
};
pub use selection::clear_selection_in_tree;
pub use storage::{OpenedStorageArea, StorageHost, open_for_listeners};
pub use storage_access::handle_browser_storage_access_result;
pub use storage_manager::handle_storage_estimate;
pub use text_encoding::{DecodeChunkError, decode_text_chunk};
pub use time_clamper::{clamp_time, coarsen_since};
pub use timer::{Reported, next_due, report_exception, run_task, until_next_due};
pub use typed::RemoteWindowMessage;
pub use typed::{
    Any, AnyArg, AnyOrNull, ArgType, Callback, ConstructorInfo, Created, DictFront, DictMember,
    DictOrBool, Dictionary, DomStr, EmptyStringDefault, ErrorEventObject, FrameHost, Front,
    FrontHost, FrontTypes, HtmlConstructed, NewElement, NewObject, NodeObject, NullableStr,
    ObjectType, OpFront, OverloadHost, OverloadInterface, PromiseRejectionEventObject, Rest,
    RetType, ScriptHost, Sequence, StringPairsArg, StringTimer, Strings, TargetObject,
    TimerHandler, TransferArg, TypedMember, TypedOverload, TypedVisitor, UnrestrictedDouble,
    accepts_node, html_element_interface, interface_of, node_interface, node_interface_of,
    realm_document, visit_interface, visit_typed,
};
pub use validity::flush_pending_validity_patterns;
pub use webdriver::{
    ElementLocator, Probed, WebDriverActionError, WebDriverAnswer, WebDriverQuery,
    WebDriverQueryError, WebDriverScriptError, WebDriverValue, answer as webdriver_answer,
    clear as webdriver_clear, send_keys as webdriver_send_keys,
};
pub use window::{
    NamedProperty, named_property, named_property_collection, window_document_gets_for_testing,
};
pub use worker::{
    FetchedScript, ImportError, ImportedScript, SharedWorkerStart, WorkerError, WorkerGlobalHost,
    WorkerHost, WorkerStart, dispatch_connect, worker_error,
};
pub use xhr::{
    SyncXhrAnswer, SyncXhrOutcome, XhrResponseHead, xhr_did_complete, xhr_did_receive_chunk,
    xhr_did_receive_head,
};
pub use xpath::{XPathFound, xpath_find_all, xpath_nodes_walked_for_testing};

/// A member's call: the DOM's operation (`dom::Cx`, which it derefs
/// to), and what the engine gives the API: its frame's layout, if it has
/// one (`layout::FrameLayout`).
pub struct ApiCx<'a, 'gc> {
    dom: &'a Cx<'a, 'gc>,
    layout: Option<&'a dyn layout::LendLayout>,
}

impl<'a, 'gc> ApiCx<'a, 'gc> {
    /// An operation with no layout (a document of no frame's).
    pub fn new(dom: &'a Cx<'a, 'gc>) -> Self {
        Self { dom, layout: None }
    }

    /// An operation that reaches one frame's layout in `layout`.
    pub fn with_layout_cell(dom: &'a Cx<'a, 'gc>, layout: &'a LayoutCell) -> Self {
        Self {
            dom,
            layout: Some(layout),
        }
    }

    /// An operation that resolves each document's layout through the engine's
    /// multi-root `layouts` table on demand.
    pub fn with_layouts(dom: &'a Cx<'a, 'gc>, layouts: &'a Layouts) -> Self {
        Self {
            dom,
            layout: Some(layouts),
        }
    }

    /// `f` with the layout of `node`'s document's frame, its style and
    /// layout brought up to date along the ancestor chain to that frame first;
    /// none if it has no frame (another document, or no layout at all) or
    /// `node` isn't in its tree.
    pub(crate) fn with_layout<R>(
        &self,
        node: NodeRef<'gc>,
        f: impl FnOnce(&mut dyn FrameLayout) -> R,
    ) -> Option<R> {
        self.lend_layout(node, |layout| {
            layout.update_style_and_layout_for_selected(self.dom);
            f(layout)
        })
    }

    /// Like [`Self::with_layout`], but updates the entire frame tree (needed
    /// for hit testing through child iframes and cross-frame coordinate
    /// mapping).
    pub(crate) fn with_all_layout<R>(
        &self,
        node: NodeRef<'gc>,
        f: impl FnOnce(&mut dyn FrameLayout) -> R,
    ) -> Option<R> {
        self.lend_layout(node, |layout| {
            layout.update_style_and_layout(self.dom);
            f(layout)
        })
    }

    /// `f` with the layout of `node`'s document's frame, its style brought
    /// up to date first (upgrading to layout only when a size query container
    /// affecting `node` requires it); none as `with_layout`'s.
    pub(crate) fn with_style<R>(
        &self,
        node: NodeRef<'gc>,
        f: impl FnOnce(&mut dyn FrameLayout) -> R,
    ) -> Option<R> {
        self.lend_layout(node, |layout| {
            layout.update_style_for_element(self.dom, self.dom.node_id(node));
            f(layout)
        })
    }

    /// The size of `node`'s document's frame, for `innerWidth` and
    /// `innerHeight` (`FrameLayout::viewport_size`); none as `with_layout`'s.
    pub(crate) fn viewport_size(&self, node: NodeRef<'gc>) -> Option<gfx::SizeF> {
        self.lend_layout(node, |layout| layout.viewport_size(self.dom))
    }

    /// `f` with the layout of `node`'s document's frame as it is, nothing
    /// brought up to date: for what no layout changes (the window's size
    /// and scale).
    pub(crate) fn peek_layout<R>(
        &self,
        node: NodeRef<'gc>,
        f: impl FnOnce(&dyn FrameLayout) -> R,
    ) -> Option<R> {
        self.lend_layout(node, |layout| f(layout))
    }

    /// `f` with a frame's layout as it is, preferring the layout showing
    /// `preferred_document` (if given) and falling back to any available
    /// layout: for offscreen canvases, image encoding, or system colors.
    /// None without any frame.
    pub(crate) fn lend_frame_layout<R>(
        &self,
        preferred_document: Option<dom::NodeId>,
        f: impl FnOnce(&mut dyn FrameLayout) -> R,
    ) -> Option<R> {
        let mut f = Some(f);
        let mut result = None;
        self.layout?
            .lend_for(preferred_document, true, &mut |layout| {
                result = f.take().map(|f| f(layout));
            });
        result
    }

    /// `f` with the layout that shows `document` (even if a node isn't
    /// connected, e.g. canvas font resolution in its owning document).
    /// None if no frame shows `document`.
    pub(crate) fn lend_document_layout<R>(
        &self,
        document: dom::NodeId,
        f: impl FnOnce(&mut dyn FrameLayout) -> R,
    ) -> Option<R> {
        let mut f = Some(f);
        let mut result = None;
        self.layout?.lend_for(Some(document), false, &mut |layout| {
            result = f.take().map(|f| f(layout));
        });
        result
    }

    /// `f` with local root `root`'s layout, whatever it shows; none if
    /// the operation has no layout or the root none.
    pub(crate) fn lend_root_layout<R>(
        &self,
        root: FrameId,
        f: impl FnOnce(&mut dyn FrameLayout) -> R,
    ) -> Option<R> {
        let mut f = Some(f);
        let mut result = None;
        self.layout?.lend_root_for(root, &mut |layout| {
            result = f.take().map(|f| f(layout));
        });
        result
    }

    pub(crate) fn lend_layout<R>(
        &self,
        node: NodeRef<'gc>,
        f: impl FnOnce(&mut dyn FrameLayout) -> R,
    ) -> Option<R> {
        if !self.is_connected(node) {
            return None;
        }
        let document = self.node_id(self.document_of(node));
        self.lend_document_layout(document, f)
    }

    /// Requests a navigation of `document`'s frame, snapshotting its current
    /// history-eligible viewport scroll offset from layout before queuing.
    pub(crate) fn request_navigation(
        &self,
        document: NodeRef<'gc>,
        navigation: dom::FrameNavigation,
    ) {
        self.request_navigation_with_referrer(
            document,
            dom::NavigationInitiator::Document(document),
            navigation,
            dom::ReferrerPolicy::Default,
            false,
        );
    }

    /// Requests a navigation of `document`'s frame with explicit initiator,
    /// referrer policy, and `noreferrer` flag, snapshotting its current
    /// history-eligible viewport scroll offset from layout before queuing.
    pub(crate) fn request_navigation_with_referrer(
        &self,
        document: NodeRef<'gc>,
        initiator: dom::NavigationInitiator<'gc>,
        navigation: dom::FrameNavigation,
        referrer_policy: dom::ReferrerPolicy,
        noreferrer: bool,
    ) {
        let scroll_offset = self
            .lend_layout(document, |layout| {
                layout.history_scroll_offset(self.node_id(document))
            })
            .flatten();
        self.dom.request_navigation_with_scroll_offset(
            document,
            initiator,
            navigation,
            referrer_policy,
            noreferrer,
            scroll_offset,
        );
    }

    /// Whether `element` is an HTML element in an HTML document: whose
    /// names the API lowercases (DOM's "get an attribute by name" and the
    /// others).
    fn is_html_element_in_html_document(&self, element: NodeRef<'gc>) -> bool {
        self.element_name(element)
            .is_some_and(|name| name.namespace == names::HTML_NAMESPACE)
            && self.is_html_document(self.document_of(element))
    }
}

impl<'a, 'gc> Deref for ApiCx<'a, 'gc> {
    type Target = Cx<'a, 'gc>;

    fn deref(&self) -> &Cx<'a, 'gc> {
        self.dom
    }
}

/// `name` in ASCII lowercase: itself when it is already (no copy).
fn lowercase(name: &str) -> Cow<'_, str> {
    if name.bytes().any(|b| b.is_ascii_uppercase()) {
        name.to_ascii_lowercase().into()
    } else {
        name.into()
    }
}

/// Whether `node` is an element.
fn is_element<'gc>(cx: &Cx<'_, 'gc>, node: NodeRef<'gc>) -> bool {
    cx.kind(node) == NodeKind::Element
}
