//! The DOM on machopo's own GC (elise): the node tree, its names, attributes and text, and
//! the DOM's algorithms that the parser uses too (inserting, removing,
//! setting an attribute); the API that engines reach, with its arguments'
//! checks, is `dom_api`'s (Blink's `core/dom`, its bindings apart).
//!
//! A DOM (`Dom`) is a heap, one thread's; an operation of it (`Dom::mutate`)
//! is a binding's call, at whose start the heap may collect. Nodes are one
//! type (`Node`), its kind a field, as Blink's tree links are its `Node`'s:
//! walking the tree reads no type. Names are interned (`names`, the thread's
//! table), a node holding numbers; attribute values are interned too (the
//! thread's table, as Blink's `AtomicString`s), and they and text
//! are the DOM's strings (`DomString`, the thread's), outside the heap,
//! each in a `LocalExternal` that the heap's thread frees. Script holds
//! events and plain event targets too (`event`), each of a type of its own.
//!
//! No `unsafe`: the DOM is built on elise's safe API alone.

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

use std::cell::{Cell, OnceCell, RefCell};
use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;
use std::time::Instant;

use ::base::memory::{self, Part};
use elise::{
    Erased, External, Gc, GcObject, Heap, HeapOptions, HeapStats, HeapVector, JsEdge, JsEdgeSink,
    LocalExternal, Member, Mutation, Persistent, Platform, Site, WrapperMarker,
};

mod abort;
mod agent_cluster;
pub use agent_cluster::AgentCluster;
mod animation_objects;
mod animations;
mod attr;
mod base;
pub use attr::{DomParser, NamedNodeMap, XmlSerializer};
mod blob;
mod bloom;
mod broadcast_channel;
mod canvas;
mod clipboard;
mod collection;
mod console;
mod csp;
pub use console::{ConsoleLevel, ConsoleNote, ConsoleSource};
pub use csp::{
    AddedContentSecurityPolicies, CspContext, PendingCspReport, PreparedRequestUrl, RefusalReason,
    ScriptPlace, SecurityPolicyViolationEventData, SecurityPolicyViolationEventValues, SentRequest,
};
mod crypto;
mod cssom;
mod custom_element;
mod details;
mod directionality;
mod dom_undo;
mod editing;
pub mod encoding;
mod event;
mod eventsource;
mod execution_context;
mod fetch;
mod file_reader;
mod flat;
mod font_loading;
mod form;
mod form_data;
mod form_state;
mod frame;
mod frame_tree;
mod gauge;
mod geolocation;
mod has_arguments;
mod headers;
mod history;
mod idle;
mod ids;
mod image;
mod import_map;
pub use import_map::{ImportMap, ResolvedSpecifier, ScopeMap, SpecifierMap};
mod indexed_db;
mod initiator;
mod input;
mod intersection;
mod language;
mod link_sheet;
mod lists;
mod loaded_sheets;
mod media;
mod media_controls;
mod media_query;
mod media_source;
mod message;
mod message_pipe;
mod mutation;
pub mod names;
mod navigator;
mod notification;
mod numbers;
mod page;
mod performance;
mod permissions;
mod permissions_policy;
mod probe;
mod range;
mod reactions;
mod remote_window;
mod reporting;
mod resize;
mod screen;
mod script;
mod select;
mod selection;
mod shadow;
mod sink;
mod slot;
mod step_range;
mod storage;
mod storage_manager;
mod string;
mod style;
mod style_sheet;
mod svg;
mod svg_use;
mod task_tokens;
mod tasks;
mod text_control;
mod text_track;
pub mod time_clamper;
mod top_layer;
pub use top_layer::{
    CloseWatcherEntryInfo, CloseWatcherTarget, DialogClosedBy, FullscreenEventKind,
    FullscreenScrollRestore, PopoverState, PopoverTargetAction, ToggleEventData, ToggleState,
};
mod traversal;
mod tree;
mod ua_shadow;
mod ui_event;
mod url;
mod user_action;
mod validity;
mod wake_lock;
mod webgl;
mod websocket;
mod window;
mod worker;
mod worker_global;
mod xhr;
mod xpath;

pub use ::canvas::bitmap::ImageBitmapData;
pub use abort::{AbortAction, AbortAlgorithm, AbortController, AbortSignalData, DependentRef};
pub use animation_objects::{
    AnimationClass, AnimationObjectData, AnimationObjectRef, AnimationPlaybackEventData,
    DocumentTimeline, FreeEffect, KeyframeEffectObject, KeyframeEffectRef,
};
pub use animations::{
    AnimationEventData, AnimationEventFields, AnimationPlace, ElementAnimationsData,
    PendingAnimationEvent,
};
pub use blob::{
    Blob, BlobBacking, BlobComposePart, BlobData, BlobRead, BodyData, BodyPart, FileInfo,
    MAX_REMOTE_BLOB_BYTE_LENGTH, MAX_REMOTE_BLOB_ITEMS, MAX_REMOTE_INLINE_UPLOAD_BYTES, RemoteBlob,
    RemoteBlobId, RemoteBlobPart, RemoteBlobTransport,
};
pub use bloom::{attribute_bloom, class_bloom};
pub use broadcast_channel::{
    BroadcastChannelCloseHook, BroadcastChannelCommand, BroadcastChannelData,
    BroadcastChannelDelivery, BroadcastChannelRef, BroadcastChannelState, BroadcastMessageData,
};
pub use canvas::{
    CanvasBlobCallback, CanvasContext2dRef, CanvasEncode, CanvasGradient, CanvasGradientData,
    CanvasHost, CanvasPattern, CanvasPlaceholder, CanvasRenderingContext2d, CanvasStyleObject,
    ImageBitmap, ImageBitmapJob, ImageBitmapRenderingContext, ImageData, MAX_CACHED_FONTS,
    OffscreenCanvasData, OffscreenCanvasMode, OffscreenCanvasRenderingContext2d, Path2d,
    PlaceholderFlush, PlaceholderFrame, PlaceholderSink, PresentedBy, TextMetrics,
    TransferredOffscreenCanvas,
};
pub use clipboard::{ClipboardEventData, DataTransfer, DataTransferMode};
pub use collection::HtmlCollection;
pub use collection::KeptCollection;
pub use collection::collection_steps_for_testing;
pub use crypto::{Crypto, CryptoKey, CryptoOutcome, SubtleCrypto};
pub use cssom::{
    CssRule, CssRuleList, MediaList, MediaOwner, RuleKind, RuleParent, Rules, StyleSheetList,
};
pub use custom_element::{
    Candidate, CandidateList, ConstructionTop, CustomElementDefinition, CustomElementRegistry,
    CustomElementState, DefinitionEdges, DefinitionInit, WhenDefined, has_hyphen,
    is_valid_custom_element_name,
};
pub use dom_undo::{
    DomComposition, DomCompositionView, DomSelectionPoint, DomSelectionSnapshot,
    DomUndoApplyOutcome, DomUndoHistory, DomUndoOp, DomUndoRecorder, DomUndoStep,
    MAX_DOM_UNDO_BYTES, MAX_DOM_UNDO_ENTRIES,
};
pub use editing::ContentEditable;
pub use encoding::{
    Encoding, TextDecoder, TextDecoderState, TextEncoder, encode_html, new_text_decoder,
    output_encoding, parse_url_with_encoding,
};
pub use event::{
    CustomEventData, ErrorEventData, ErrorInfo, Event, EventFlags, EventState, EventTargetImpl,
    Listener, ListenerFlags, ObjectRef, ObjectRoot, PromiseRejectionEventData, ShadowEntry,
    ShadowPath, TargetRef, TargetRoot,
};
pub use eventsource::{
    DEFAULT_EVENT_SOURCE_RECONNECTION_TIME_MS, EventSourceCommand, EventSourceData,
    EventSourceParseError, EventSourceParsed, EventSourceParser, EventSourceReadyState,
    EventSourceState, EventSourceTaskEvent, MAX_EVENT_SOURCE_BUFFER_BYTES,
    MAX_EVENT_SOURCE_LAST_EVENT_ID_BYTES,
};
pub use execution_context::ExecutionContext;
pub use fetch::{
    FetchHostRequest, FetchRecord, FetchRequest, FetchState, MAX_KEEPALIVE_BYTES, Referrer,
    ReferrerPolicy, Request, RequestCache, RequestCredentials, RequestData, RequestMode,
    RequestPriority, RequestRedirect, Response, ResponseData, ResponseType, SentFetch, SentImage,
    SentScript, UnwantedLoads,
};
pub use file_reader::{
    FileReaderData, FileReaderResult, FileReaderState, ProgressEventData, ReadAs, ReadStep,
};
pub use flat::{FlatBoundary, FlatChildren};
pub use font_loading::{
    CssConnectedFaceInput, FontFace, FontFaceAddOutcome, FontFaceDescriptorsInput,
    FontFaceErrorKind, FontFaceLoadStatus, FontFaceSetData, FontFaceSetDoneBatch,
    FontFaceSetLoadEventData, FontFaceSetLoadStatus, FontFaceSetTransition, FontFaceSourceInput,
    FontFaceSourceKind,
};
pub use form::{FormAssociation, FormItem, PastNames, RadioList, disabled_walks, form_walks};
pub use form::{FormPostData, PlannedFormNavigation, PlannedFormTarget};
pub use form_data::{FormData, FormDataEntry, FormDataEventData, FormDataValue, SubmitEventData};
pub use frame::FocusedFrameState;
pub use frame::{
    BlobUrlRequest, DocumentLoader, ElementChange, FrameNavigation, FrameOwnerChange,
    NavigationInitiator, NavigationRequest, RemoteNavigationRequest, RemoteWindowAsk,
    RemoteWindowRequest, SubresourceCacheMode,
};
pub use frame_tree::Frame;
pub use gauge::{GaugeRegion, Meter};
pub use geolocation::{GeoRequest, Geolocation, GeolocationPositionError, GeolocationStep};
pub use headers::{Headers, HeadersGuard};
pub use history::{
    HISTORY_STATE_RATE_LIMIT, HISTORY_STATE_RATE_WINDOW, HashChangeEventData, History,
    HistoryRateLimitDecision, HistoryRateLimiter, MAX_SESSION_HISTORY_ENTRIES, PopStateEventData,
    SessionHistory,
};
pub use idle::{IdleCallback, IdleDeadline};
pub use ids::{WindowNamed, id_table_changes_for_testing, id_walks};
pub use image::{
    BackgroundAsker, Image, ImageCacheKey, ImageDecode, ImageEvent, ImageFetch, ImageForCanvas,
    ImageLoader, ImageOriginKey, ImageRequestState, ImageState, ImageTaskAction, RefusedByPolicy,
    SvgForCanvas, SvgImageRef, SvgImageWatch,
};
pub use indexed_db::{
    DomStringList, IdbContextData, IdbCursor, IdbCursorDir, IdbCursorState, IdbFactory, IdbIndex,
    IdbIndexMeta, IdbIndexState, IdbKeyRange, IdbKeyRangeData, IdbObjectStore, IdbObjectStoreState,
    IdbPendingBackfill, IdbReadyState, IdbRequestResultKind, IdbStoreMeta, IdbTargetData,
    IdbTargetKind, IdbTargetState, IdbTxDurability, IdbTxLifecycle, IdbTxMode, IdbUpgradeSnapshot,
    IdbVersionChangeEventData,
};
pub use initiator::{LoadInitiator, StackAsker};
pub use input::{
    ClickState, InputKind, InputType, SpinState, ValueMode, input_type_changes_for_testing,
};
pub use intersection::{
    IntersectionEntryValues, IntersectionObservationState, IntersectionObserver,
    IntersectionObserverEntry, IntersectionObserverOptions, IntersectionObserverPurpose,
    IntersectionObserverRoot,
};
pub use link_sheet::{SentImport, SentSheet, SheetOwner, SheetRequest};
pub use lists::{
    CaretPosition, CssStyleDeclaration, DeclarationOwner, DomImplementation, DomMatrix, DomPoint,
    DomQuad, DomRect, DomRectList, DomStringMap, DomTokenList, NodeList, StyleTarget,
};
pub use media::{
    DueMediaTask, MediaDecoders, MediaDecodersNow, MediaError, MediaFailure, MediaLoad,
    MediaNetworkState, MediaPlayer, MediaPlayerEvent, MediaPreload, MediaReadyState, MediaSupport,
    PlayError, PlaybackQuality, SettledPlays, TimeRanges, VideoPicture, VideoPlaybackQuality,
};
pub use media_controls::{MediaControl, MediaMenuItem};
pub use media_source::{
    AppendMode, EndOfStreamError, MediaPlayerSource, MediaPlayerSourceBuffer,
    MediaSourceReadyState, ParseStatus,
};
pub use message::{
    ForwardedMessage, MessageChannel, MessageEventData, MessageEventInit, MessagePort,
    PostedMessage, SerializedMessage, StoredSerializedValue, TakenMessage,
};
pub use message_pipe::{PortEnd, PortWaker};
pub use mutation::{MutationKind, MutationObserver, MutationRecord, ObserveOptions};
pub use navigator::{
    MimeType, MimeTypeArray, Navigator, NavigatorUAData, Plugin, PluginArray, Scheduling,
    UserActivation,
};
pub use notification::{NotificationData, NotificationPermissionRequest, NotificationValues};
pub use numbers::{number_to_string, parse_float, parse_non_negative};
pub use page::Page;
pub use performance::{
    EndedLoad, FrameLoad, NavigationMilestone, NavigationTiming, NavigationType, PerformanceData,
    PerformanceEntry, PerformanceEntryType, PerformanceObserver, PerformanceObserverEntryList,
    PerformanceObserverMode, PerformanceServerTiming, PerformanceTiming, PerformanceTimingKind,
    ResourceDelivery, ResourceInitiator, ResourceTiming,
};
pub use permissions::{PermissionStatusData, Permissions};
pub use permissions_policy::PermissionsPolicy;
pub use range::{BoundaryPoint, Range};
pub use reactions::{Callback, CallbackArgs, CeReactionsScope, Reaction, ReactionRef};
pub use remote_window::{DomWindow, RemoteWindow, RemoteWindowParent};
pub use reporting::{
    CspDedupKey, MAX_BUFFERED_REPORTS_PER_TYPE, MAX_CSP_DEDUP_KEYS, Report, ReportBody,
    ReportBodyKind, ReportingContext, ReportingObserver,
};
pub use resize::{
    BoxSize, NativeResizeObserver, ResizeObservationState, ResizeObserver, ResizeObserverBox,
    ResizeObserverEntry, ResizeObserverEntryValues, ResizeObserverSize,
};
pub use screen::{BarProp, BarPropKind, Screen};
pub use script::{
    LoadedScript, ModuleType, PendingScript, ReadyScript, ScriptCors, ScriptFetch, ScriptRequest,
    ScriptResult,
};
pub use select::{ListBox, ListBoxState, Output, PopupRequest};
pub use selection::Selection;
pub use shadow::{
    HostLook, ShadowHostError, ShadowRootData, ShadowRootInit, ShadowRootMode, SlotAssignmentMode,
    retargets_for_testing,
};
pub use sink::{ContextTeardown, DomRuntimeConfig, DomSink, RecordingDomSink};
pub use slot::SlotData;
pub use step_range::{RangeKey, StepError};
pub use storage::{
    Storage, StorageChange, StorageEventData, StorageEventInfo, StorageEventValues, StorageKind,
    StorageMutation, StorageSetResult,
};
pub use storage_manager::StorageManager;
pub use style_sheet::{CssStyleSheet, SheetContents, SheetMedia, StyleSheetRef};
pub use svg::{SvgAnimatedString, SvgMatrix, SvgPoint, SvgRect};
pub use svg_use::MAX_COPIES;
pub use task_tokens::TaskTokens;
pub use tasks::{TaskQueue, TaskWaker};
pub use text_control::{
    CompositionState, SelectionDirection, SelectionMode, TextArea, TextSelection, UndoEditKind,
};
pub use text_track::{DueTextTrackTask, TextTrackCueList, TextTrackKind, TextTrackMode};
pub use traversal::{NodeIterator, Traversal, TraversalRoot, TreeWalker};
pub use tree::DOCUMENT_POSITION_FOLLOWING;
pub use ui_event::{
    CompositionEventData, FocusEventData, InputEventData, InputEventInfo, KeyboardEventData,
    KeyboardEventInfo, MouseEventData, MouseEventInfo, PointerEventData, PointerEventInfo,
    PointerEventLists, TextEventData, UiEventData, WheelEventData, WheelEventInfo, modifiers,
};
pub use url::{Url, UrlSearchParams};
pub use user_action::{
    MOUSE_POINTER_ID, PointerCaptureError, PointerCaptureState, PointerCaptureStep,
};
pub use validity::{CompiledPattern, PatternOutcome, PendingPattern, ValidityFlags, ValidityState};
pub use wake_lock::{WakeLock, WakeLockSentinelData};
pub use webgl::{
    WebGlActiveInfo, WebGlBinding, WebGlExtension, WebGlObject, WebGlObjectKind,
    WebGlRenderingContext, WebGlShaderPrecisionFormat, WebGlUniformLocation, WebGlUnitBinding,
};
pub use websocket::{
    CloseEventData, CloseEventFields, WebSocketBinaryType, WebSocketCommand, WebSocketData,
    WebSocketEvent, WebSocketIds, WebSocketReadyState, WebSocketSendPayload, WebSocketState,
};
pub use window::{
    AnimationFrame, DueNativeTimer, ElementTask, ElementTaskKind, Location, MAX_WRITE_DEPTH,
    NativeAction, NativeTimer, Timer, TimerState, Window,
};
pub use worker::WorkerObjectData;
pub use worker_global::{GlobalRef, GlobalRoot, WorkerGlobalScope, WorkerKind};
pub use xhr::{XhrData, XhrReadyState, XhrResponseType, XhrState, XhrUploadData};
pub use xpath::{
    BoundXPath, XPathEvaluator, XPathExpression, XPathLocalName, XPathName, XPathNamespace,
    XPathResult, XPathValue,
};

pub use elise::LocalToken;
pub use gfx::{NodeId, NodeIdHashMap, NodeIdHashSet};
pub use has_arguments::{HasArguments, HasAround, HasAttribute, HasCompound, HasPlace, HasValue};
pub use l10n::AcceptLanguages;
pub use names::{NameId, QualifiedName};
pub use probe::{DomChange, ForcedPseudoClasses};
pub use string::{DomString, find_value, intern_value};
pub use style::{
    AttributeChanges, ClassList, ClassName, ElementData, ElementStyle, LayoutTreeFlags, StyleFlags,
    StyleNames, StyleNamesData,
};

/// A node of any kind (`NodeKind`), and its links in the tree.
/// The kind's data hangs off it, so that a node with none (an element
/// without attributes) has no drop glue to sweep.
#[derive(GcObject)]
pub struct Node {
    parent: Member<Node>,
    first_child: Member<Node>,
    /// Its previous sibling; the first child's is the last child, the
    /// children a ring that way (Blink's `previous_`, so that a node has
    /// no `last_child`): `Cx::previous_sibling` gives none for it, as the
    /// last child has no next sibling.
    previous_sibling: Member<Node>,
    next_sibling: Member<Node>,
    /// Its tree scope's root (Blink's `tree_scope_`): its node document,
    /// or in a shadow tree its shadow root (`shadow::IN_SHADOW_TREE` in
    /// `scope`), whose owner is the document; none for a document.
    owner: Member<Node>,
    /// Where it is among shadow trees (`shadow`'s bits: in one, a shadow
    /// root, a host), an element's custom element state
    /// (`custom_element`'s three), whether it has a `childNodes`
    /// (`lists::HAS_CHILD_LIST`), whether it is a textarea
    /// (`text_control::TEXTAREA_CHILDREN`): the byte is full. In the
    /// padding after `name`: the flag word is full.
    scope: Cell<u8>,
    /// The bits past the flag word, in the padding too (a node is 55 bytes
    /// of fields in its 56): the layout tree's flag
    /// `LayoutTreeFlags::CONTROL_STATE_CHANGED` (`style::CONTROL_STATE`),
    /// an element's directionality (`directionality`'s two), whether it has
    /// ever had a `style` attribute (`style::HAS_STYLE_ATTRIBUTE`), whether
    /// `ElementStyle::presentation` is valid (`style::PRESENTATION_VALID`),
    /// whether it currently has active or moved-on animations
    /// (`style::HAS_ANIMATIONS`), whether any of its pseudo-elements has
    /// active animations (`style::HAS_PSEUDO_ANIMATIONS`), and whether any
    /// direct child used explicit `inherit`
    /// (`style::CHILD_HAS_EXPLICIT_INHERITANCE`): the byte is full.
    more: Cell<u8>,
    /// Per-node style recalc scratch bits, in the padding too (keeps
    /// `size_of::<Node>() == 56`, one byte of it left): currently
    /// `style::LOCAL_RECALC` (`StyleFlags::LOCAL_STYLE_RECALC`, Blink's
    /// `kLocalStyleChange`).
    recalc: Cell<u8>,
    /// The bits of its subtree's attribute names and classes (`bloom`,
    /// Blink's `attribute_or_class_bloom_`): room the ring of previous
    /// siblings left.
    bloom: Cell<u32>,
    /// Its kind (`NodeKind`'s, the low bits), what a kind keeps in a bit
    /// or two, and what changed for style and layout (Blink's
    /// `Node::node_flags_`): with its name one number, a node stays 56
    /// bytes, a 64-byte slot with its header.
    flags: Cell<u32>,
    /// An element's name; a processing instruction's target and a doctype's
    /// name as a local name; `QualifiedName::NONE` otherwise. One number,
    /// not three (Blink's `QualifiedName`): `QualifiedName::raw`.
    name: Cell<u32>,
    /// An element's attributes, made at the first.
    attributes: Member<Erased>,
    /// The kind's data, made when it has some (Blink's node subclasses'
    /// fields, and `NodeRareData`): a text's, a comment's or a processing
    /// instruction's `CharacterData`, a doctype's `DoctypeData`, an
    /// element's `ElementData` (a template's, a styled one's, one with
    /// listeners), a fragment's `NodeRareData`, a document's
    /// `DocumentData`.
    data: Member<Erased>,
    /// Its id in the heap's id table (`elise::Id::get`) once something off the
    /// heap asked for one (`Cx::node_id`: layout, paint); 0 until then
    /// (Blink's `DOMNodeIds`, which gives ids only to the nodes that need
    /// one).
    id: Cell<u32>,
    /// Its JS engine's wrapper (Blink's `ScriptWrappable::main_world_wrapper_`):
    /// the engine's own reference, which the DOM never reads
    /// (`Cx::wrapper_edge`). In a heap the engine drives, it makes the node
    /// old (`elise::JsEdge`).
    wrapper: JsEdge,
}

const _: () = assert!(std::mem::size_of::<Node>() == 56);

impl Node {
    #[inline]
    fn qualified_name(&self) -> QualifiedName {
        QualifiedName::from_raw(self.name.get())
    }
}

thread_local! {
    /// How many attribute lists, on this thread, were made. Counted in
    /// debug builds only.
    static ATTRIBUTE_LISTS: Cell<u64> = const { Cell::new(0) };
}

/// How many attribute lists, on this thread, were made: what tells an
/// element's attributes came into one list made for them, not into lists
/// outgrown one after another. `None` in release builds. For tests.
pub fn attribute_lists_for_testing() -> Option<u64> {
    cfg!(debug_assertions).then(|| ATTRIBUTE_LISTS.get())
}

impl Attribute {
    fn new(name: QualifiedName, value: DomString) -> Self {
        Self {
            name: Cell::new(name.raw()),
            value: RefCell::new(value),
        }
    }

    #[inline]
    fn qualified_name(&self) -> QualifiedName {
        QualifiedName::from_raw(self.name.get())
    }

    /// Another with its name and its value now (a reference counted).
    fn copy(&self) -> Self {
        Self::new(self.qualified_name(), self.value.borrow().clone())
    }
}

/// An attribute: its name and value (an interned string), in a slot of its
/// element's `AttributeList`.
pub struct Attribute {
    /// `QualifiedName::raw`, as a node's.
    name: Cell<u32>,
    value: RefCell<DomString>,
}

/// An element's attributes (Gecko's `AttrArray`, Blink's
/// `UniqueElementData` with its vector's inline capacity): one object, the
/// attributes side by side in its slots, the first `len` filled, in the
/// order they were added. A slot filled is never emptied nor filled again,
/// and the slots never move: a value changes in its slot, an attribute
/// more fills the next slot (or, with none left, the element gets a new
/// list with more), and one fewer is a new list without it. So a value
/// borrowed (`StrRef`) is where it was for the whole of an operation,
/// whatever becomes of the element's attributes meanwhile: the list it is
/// in lives that long.
///
/// A list of up to eight slots has them in the object (`AttributeList1`,
/// `2`, `4`, `8`: an object of the heap has one size, so one type for each
/// number of slots): one allocation, beside the element's, its bytes the
/// heap's, so that the JS engine is told of them. A longer one
/// (`LongAttributeList`) has its slots outside the heap; an element reads
/// which kind its list is by the list's type (`AttributeSlots::of`).
#[derive(Clone, Copy)]
struct AttributeSlots<'gc> {
    len: &'gc Cell<usize>,
    slots: &'gc [OnceCell<Attribute>],
}

/// A list of more slots than a list has in itself: the slots outside the
/// heap (which counts none of their bytes).
#[derive(GcObject)]
pub struct LongAttributeList {
    len: Cell<usize>,
    slots: LocalExternal<Box<[OnceCell<Attribute>]>>,
}

/// The lists with their slots in the object: for each, its type, the
/// capacities asked for that it serves, and how many slots it has.
macro_rules! attribute_lists {
    ($($name:ident $init:ident $from:literal..=$slots:literal),*) => {
        $(
            #[derive(GcObject)]
            pub struct $name {
                len: Cell<usize>,
                slots: LocalExternal<[OnceCell<Attribute>; $slots]>,
            }
        )*

        impl<'gc> AttributeSlots<'gc> {
            /// `list`'s length and slots, whichever kind it is: the short
            /// ones first, as most elements have an attribute or two.
            #[inline]
            fn of(list: Gc<'gc, Erased>) -> Self {
                $(
                    if let Some(list) = list.downcast::<$name>() {
                        let list = list.into_ref();
                        return Self {
                            len: &list.len,
                            slots: list.slots.get(),
                        };
                    }
                )*
                let list = list
                    .downcast::<LongAttributeList>()
                    .expect("an element's attributes are an attribute list")
                    .into_ref();
                Self {
                    len: &list.len,
                    slots: list.slots.get(),
                }
            }
        }

        /// A list beside `element` with its slots in itself, the least
        /// that has `capacity` of them, the first filled with
        /// `attributes` (no more than `capacity`): none for a capacity no
        /// such list has.
        fn short_attribute_list<'gc>(
            gc: &Mutation<'gc>,
            element: NodeRef<'gc>,
            capacity: usize,
            attributes: &mut dyn Iterator<Item = Attribute>,
        ) -> Option<Gc<'gc, Erased>> {
            match capacity {
                $(
                    $from..=$slots => {
                        let mut len = 0usize;
                        let slots: [OnceCell<Attribute>; $slots] =
                            std::array::from_fn(|_| match attributes.next() {
                                Some(attribute) => {
                                    // No more than the slots.
                                    len = len.saturating_add(1);
                                    OnceCell::from(attribute)
                                }
                                None => OnceCell::new(),
                            });
                        debug_assert!(
                            attributes.next().is_none(),
                            "a list has room for its attributes"
                        );
                        let list = gc.alloc_beside(
                            element,
                            &sites::ATTRIBUTE,
                            $init {
                                len: Cell::new(len),
                                slots: LocalExternal::new(slots),
                            },
                        );
                        Some(list.erase())
                    }
                )*
                _ => None,
            }
        }
    };
}

attribute_lists!(
    AttributeList1 AttributeList1Init 1..=1,
    AttributeList2 AttributeList2Init 2..=2,
    AttributeList4 AttributeList4Init 3..=4,
    AttributeList8 AttributeList8Init 5..=8
);

/// A text's, a comment's or a processing instruction's data, and its
/// listeners.
#[derive(GcObject)]
pub struct CharacterData {
    data: LocalExternal<RefCell<DomString>>,
    /// Its listeners and observers', made at the first.
    pub(crate) rare: Member<NodeRareData>,
}

/// A doctype's public and system ids (its name is the node's `local`), and
/// its listeners.
#[derive(GcObject)]
pub struct DoctypeData {
    public_id: LocalExternal<DomString>,
    system_id: LocalExternal<DomString>,
    pub(crate) rare: Member<NodeRareData>,
}

/// A node's rarely used data (Blink's `NodeRareData`): its listeners and
/// the mutation observers registered on it. Made when it has one: a
/// fragment's is its data, another kind's is in its data (so that a
/// text's data stays as small).
#[derive(GcObject)]
pub struct NodeRareData {
    pub(crate) listeners: Member<HeapVector<Listener>>,
    pub(crate) observers: Member<HeapVector<mutation::Registration>>,
    /// A slottable's: its slot as its shadow root's assignment last worked
    /// it out, and the slot `assign()` gave it (`slot`).
    pub(crate) assigned_slot: Member<Node>,
    pub(crate) manual_slot: Member<Node>,
    /// Its `childNodes` and `children`, once script asked for them.
    pub(crate) child_nodes: Member<NodeList>,
    pub(crate) children: Member<HtmlCollection>,
    /// The other collections it is the root of that are the same each time
    /// (a table's `rows`, a document's `images`...), one of each kind.
    pub(crate) collections: Member<HeapVector<HtmlCollection>>,
    /// The collections by qualified name it is the root of that script
    /// still holds (`getElementsByTagName`'s, `getElementsByTagNameNS`'s),
    /// found again for the same name (`collection::NamedCollections`).
    pub(crate) named_collections: Member<collection::NamedCollections>,
    /// An element's CSS animations and transitions, once it has had one
    /// (`animations`).
    pub(crate) animations: Member<animations::ElementAnimationsData>,
    /// An element's nonce, and whether its start tag had an attribute
    /// twice, once it has either (`csp`).
    pub(crate) csp: Member<csp::ElementCspData>,
}

/// A template's contents' data (Blink's `TemplateContentDocumentFragment`):
/// its template, which DOM's "host-including" walks go on to, and its rare
/// data (another fragment's is its data).
#[derive(GcObject)]
pub struct TemplateContentData {
    host: Member<Node>,
    pub(crate) rare: Member<NodeRareData>,
}

/// A document's origin (Blink's `SecurityOrigin`): decided once, as the
/// document is made (`Cx::commit_document_origin`), and the same object for
/// every document that has another's (an `about:` child frame's, one script
/// makes with no window), so that two documents of one object are of the
/// same origin with nothing compared, and `document.domain` set through
/// one is set for them all.
#[derive(GcObject)]
pub struct SecurityOrigin {
    /// The document it was decided for: the one whose URL gave it, or the
    /// one sandboxed into it.
    pub(crate) document: Member<Node>,
    /// A tuple, or an opaque one (sandboxed, or a URL with no tuple
    /// origin); none for a document with no URL.
    pub(crate) origin: LocalExternal<Option<::url::Origin>>,
    /// A new opaque one its document was sandboxed into, whatever its URL
    /// (HTML's sandboxed origin browsing context flag).
    pub(crate) sandboxed: bool,
    /// The relaxed domain set via `document.domain` (none until it is).
    pub(crate) domain: LocalExternal<RefCell<Option<String>>>,
}

/// A document's URL as it was set, and as it parsed then (Blink's `KURL`:
/// its parts are read with no parse at each ask). Written in one place
/// (`Cx::set_document_url`), so the two never differ.
pub(crate) struct DocumentUrl {
    /// Empty for none.
    text: DomString,
    /// None for no URL or one that doesn't parse.
    parsed: Option<::url::Url>,
}

/// Per-document `CSS.registerProperty()` registration table.
pub(crate) type RegisteredPropertiesMap =
    rustc_hash::FxHashMap<Arc<str>, Arc<css::PropertyRegistration>>;

/// A document's: its inert document for its templates' contents (HTML's
/// "appropriate template contents owner document"), made at the first,
/// its listeners, its window, its URL and its readiness.
#[derive(GcObject)]
pub struct DocumentData {
    template_document: Member<Node>,
    pub(crate) rare: Member<NodeRareData>,
    window: Member<Window>,
    /// For a document with no window of its own (`createHTMLDocument`'s,
    /// `new Document()`'s, a template's contents' document): the window
    /// whose script made it, its relevant global (Blink's: it shares that
    /// window's `ExecutionContext`).
    relevant_window: Member<Window>,
    url: LocalExternal<RefCell<DocumentUrl>>,
    /// Its content type as its host gave it; empty: the defaults
    /// (`document_content_type`).
    content_type: LocalExternal<RefCell<DomString>>,
    /// Its character encoding as its host decoded it (defaults to UTF-8).
    encoding: LocalExternal<Cell<&'static encoding_rs::Encoding>>,
    /// Its referrer (`Document.referrer`), empty when omitted.
    referrer: LocalExternal<RefCell<Box<str>>>,
    /// Its policy container's referrer policy (`Default` when unspecified).
    referrer_policy: LocalExternal<Cell<ReferrerPolicy>>,
    /// Its evaluated Permissions Policy (W3C Permissions Policy §7, Blink's
    /// `ExecutionContext::permissions_policy_`). `None` until set on commit or
    /// initial child document creation.
    permissions_policy: LocalExternal<RefCell<Option<site::PermissionsPolicy>>>,
    /// Its Content Security Policies (CSP3's "CSP list" of its policy
    /// container; Blink's `ExecutionContext::GetContentSecurityPolicy`):
    /// what it committed with, then its `<meta>`s'. The list never changes,
    /// a new one replaces it: the documents that inherit it (an
    /// `about:blank`, a `javascript:` URL's) and the workers it starts,
    /// on their own threads, share it, and may outlive this one.
    content_security_policies: LocalExternal<RefCell<Arc<[site::csp::Policy]>>>,
    /// Whether this document prohibits mixed security contexts (Mixed Content
    /// Level 2 §3.1, OR'd across ancestors; initiated only by cryptographic
    /// schemes `https:` / `wss:`, excluding `http://localhost`, loopback, and
    /// top-level `file:`).
    prohibits_mixed_security_contexts: Cell<bool>,
    /// Effective `block-all-mixed-content` / `upgrade-insecure-requests` policy
    /// (inherited across child frames including cross-origin OOPIFs and updated
    /// monotonically by `<meta>` CSP pragmas).
    insecure_requests_policy: LocalExternal<Cell<site::mixed_content::InsecureRequestPolicy>>,
    /// Monotonic counter bumped whenever this document's URL, origin, CSP,
    /// mixed-content flag, or insecure-requests policy changes, so the
    /// renderer's web-font store refreshes its copy only on actual changes.
    web_font_context_version: Cell<u64>,
    /// How many times its nodes changed since an XPath iterator was first
    /// made (`xpath`).
    version: Cell<u64>,
    /// Its `[SameObject]` `document.permissionsPolicy` JS reflector, lazily
    /// allocated on first access.
    pub(crate) permissions_policy_object: Member<crate::PermissionsPolicy>,
    /// HTML's "currently executing script": the classic script element its
    /// host runs now (`set_current_script`).
    current_script: Member<Node>,
    /// `DocumentReadyState` as a number.
    ready_state: Cell<u8>,
    /// The frame that shows it (`frame_tree`): where its page and its
    /// `<iframe>` are read from.
    pub(crate) frame: Member<frame_tree::Frame>,
    /// Its tree's elements by id (`ids`).
    ids: External<ids::IdTableCell>,
    /// The elements at the bottom of its `:hover` and `:active` chains
    /// (`user_action`).
    hover: Member<Node>,
    active: Member<Node>,
    /// Its focused element (`user_action`), none: its viewport.
    focused: Member<Node>,
    /// HTML §6.6.3 sequential focus navigation starting point (Blink's
    /// `Document::sequential_focus_navigation_starting_point_`).
    sequential_focus_starting_point: Member<Node>,
    /// Its `implementation`, once script asked for it.
    pub(crate) implementation: Member<DomImplementation>,
    /// What style reads of its elements (`style::StyleNames`), none until
    /// it is first styled.
    pub(crate) style_names: Member<StyleNamesData>,
    /// Lowest common ancestor of all connected nodes with dirty style flags
    /// or moved-on animations in this document (Blink's `StyleRecalcRoot`),
    /// or `document` itself as the conservative fallback; `None` when clean.
    pub(crate) style_recalc_root: Member<Node>,
    /// Its adopted sheets (`adoptedStyleSheets`), once it has had some.
    pub(crate) adopted: Member<HeapVector<style_sheet::CssStyleSheet>>,
    /// Its shadow roots whose sheets may have changed (`style`), and the
    /// constructed sheets it made whose contents or `disabled` changed
    /// (`style_sheet`), since its style took them: its own (Blink's
    /// `StyleEngine::dirty_tree_scopes_`), as each frame's document is
    /// styled by itself, and a document no frame styles has them die
    /// with it.
    pub(crate) sheet_changed_roots: Member<HeapVector<Node>>,
    pub(crate) changed_sheets: Member<HeapVector<style_sheet::CssStyleSheet>>,
    /// Its `forms`, once script asked for them.
    pub(crate) forms: Member<HtmlCollection>,
    /// How many of its `<img>`s' requests and external scripts delay its
    /// load event (HTML's "delay the load event"; `image`, `script`).
    pub(crate) load_delay: Cell<u32>,
    /// The requests its host fetches for it that its load event waits
    /// for, by number (Blink's `ResourceFetcher`'s blocking loaders: a
    /// `<link>`'s sheet's; `window`'s `add_load_request`).
    pub(crate) load_requests: External<Cell<Vec<u64>>>,
    /// Its `DOMContentLoaded` fired, its window's `load` task queued, and
    /// its host ended its load (`window`'s `load_progress`).
    pub(crate) content_loaded: Cell<bool>,
    pub(crate) load_queued: Cell<bool>,
    pub(crate) load_ended: Cell<bool>,
    /// A child frame's document: its frame has a navigation on its way, as
    /// its host told (`window`'s `set_frame_navigating`), which delays its
    /// parent's load event as it loads (Blink's provisional navigation).
    pub(crate) frame_navigating: Cell<bool>,
    /// `Cx::set_frame_load`'s.
    pub(crate) frame_loads: External<RefCell<window::FrameLoads>>,
    /// The latest `load` its iframe puts off (`window`'s `next_owner_load`).
    pub(crate) owner_load: Cell<u64>,
    /// HTML's unload counter: its `pagehide` and `unload` being fired
    /// (`window`'s `unloading`), while which it makes no child frame and
    /// navigates nowhere.
    pub(crate) unload_counter: Cell<u32>,
    /// The one of the two being dispatched now (`page`'s
    /// `page_dismissal_event`).
    pub(crate) dismissal_event: Cell<Option<NameId>>,
    /// HTML's throw-on-dynamic-markup-insertion counter: above 0 while
    /// its parser constructs a custom element, or runs what upgrades one
    /// it was written (`window`'s `throws_on_dynamic_markup_insertion`).
    pub(crate) throw_on_dynamic_markup_insertion: Cell<u32>,
    /// How deep its `document.write()` calls are nested, one writing a
    /// script that writes, and whether they went too deep (Blink's
    /// `write_recursion_depth_` and `write_recursion_is_too_deep_`;
    /// `window`'s `enter_document_write`).
    pub(crate) write_depth: Cell<u32>,
    pub(crate) write_too_deep: Cell<bool>,
    /// HTML's ignore-destructive-writes counter: above 0 while one of its
    /// external or module scripts runs, whose `document.write()` with no
    /// insertion point does nothing rather than open the document
    /// (`window`'s `ignores_destructive_writes`).
    pub(crate) ignore_destructive_writes: Cell<u32>,
    /// HTML's "active parser was aborted": its parser stopped short, and
    /// `document.open()` and `write()` do nothing in it from then on
    /// (`window`'s `active_parser_aborted`).
    pub(crate) active_parser_aborted: Cell<bool>,
    /// HTML's "iframe load in progress" (its iframe's `load` is being
    /// fired) and "mute iframe load" (`document.open()` was called
    /// meanwhile: its iframe fires no `load` for it again); `window`'s
    /// `start_iframe_load`.
    pub(crate) iframe_load_in_progress: Cell<bool>,
    pub(crate) mute_iframe_load: Cell<bool>,
    /// The `javascript:` URLs navigated to in it, to run in its task
    /// (`window`'s `queue_javascript_url`), and whether that is queued
    /// (Blink's `pending_javascript_urls_`, `javascript_url_task_handle_`).
    pub(crate) javascript_urls: External<Cell<Vec<String>>>,
    pub(crate) javascript_url_task: Cell<bool>,
    /// Its `<img>`s that select again when its environment changes
    /// (`image`'s `responsive_images`), weakly.
    pub(crate) responsive_images: Member<HeapVector<image::ResponsiveImage>>,
    /// The intersection observer its lazy `<img>`s wait for (Blink's
    /// `LazyLoadImageObserver`), and the resize observer its lazy ones with
    /// `sizes="auto"` select again by (`Document::
    /// GetLazyLoadedAutoSizedImgObserver`): made the first time one is.
    pub(crate) lazy_load_observer: Member<IntersectionObserver>,
    /// The one its videos are seen by that play by `autoplay` as long as they are
    /// (`media`), made with the first.
    pub(crate) autoplay_observer: Member<IntersectionObserver>,
    pub(crate) auto_sizes_observer: Member<ResizeObserver>,
    /// The one its media elements' controls know their room by (Blink's
    /// `MediaControlsImpl`s have one each), made with the first.
    pub(crate) media_controls_observer: Member<ResizeObserver>,
    /// The fonts its canvases were given, parsed (`canvas`'s
    /// `CanvasFontCache`); taken and put back, none until the first.
    pub(crate) canvas_fonts: External<Cell<Option<Box<canvas::CanvasFontCache>>>>,
    /// Its origin, as it was decided when the document was made (`frame`'s
    /// `commit_document_origin`); none for a document nothing decided one
    /// for, whose origin is its URL's at each ask.
    pub(crate) origin: Member<SecurityOrigin>,
    /// Discarded: its browsing context went (`frame`).
    pub(crate) discarded: Cell<bool>,
    /// Its sandbox flags, as its host committed them (`frame`'s
    /// `set_sandbox`): bits the DOM keeps for its users, and reads only for
    /// whether media may play by itself (`media`). (The one that makes its
    /// origin a new opaque one is told as its origin is decided.)
    pub(crate) sandbox_flags: Cell<u32>,
    /// Whether this document's agent cluster is origin-keyed
    /// (`window.originAgentCluster`; Blink's
    /// `GetAgentClusterKey().IsOriginKeyed()`). Defaults to `true` (matching
    /// Chrome's secure-context and opaque-origin default); Browser-committed
    /// documents set it from `CommitNavigation.origin_agent_cluster`.
    pub(crate) origin_agent_cluster: Cell<bool>,
    /// Scripting is disabled for it, sandboxed so (the sandboxed scripts
    /// flag): its lazy images aren't (`frame`, `image`).
    pub(crate) scripts_sandboxed: Cell<bool>,
    /// A top-level document's: the document (when local) or remote `<iframe>`
    /// owner (when remote) of its frame tree's focused frame (`frame`; none
    /// means `top` itself when `focused_frame_kind` is local, or elsewhere).
    pub(crate) focused_frame: Member<Node>,
    /// Discriminant for [`FocusedFrameState`] on a local root's top document
    /// (`FOCUSED_FRAME_LOCAL`, `FOCUSED_FRAME_REMOTE`, or
    /// `FOCUSED_FRAME_ELSEWHERE`).
    pub(crate) focused_frame_kind: Cell<u8>,
    /// Its live ranges, those whose start is in it, and its node
    /// iterators, those whose root is, weakly (`range`, `traversal`).
    pub(crate) live_ranges: Member<HeapVector<range::LiveRangeRef>>,
    pub(crate) node_iterators: Member<HeapVector<traversal::NodeIteratorRef>>,
    /// Its `Selection`, once asked for (`selection`).
    pub(crate) selection: Member<selection::Selection>,
    /// Its list of scripts that will execute in order as soon as possible
    /// (their elements; `script`), once it has had one.
    pub(crate) in_order_scripts: Member<HeapVector<Node>>,
    /// The elements whose sheets, or whose sheets' `@import`s', load, kept
    /// till their responses come, one for each request (`link_sheet`), once
    /// it has had one.
    pub(crate) pending_sheet_owners: Member<HeapVector<Node>>,
    /// Its elements and processing instructions that may have a sheet to
    /// ask for since its host last looked, in the order they came or
    /// changed (`link_sheet`'s `sheet_may_load`), once it has had one.
    pub(crate) sheets_to_load: Member<HeapVector<Node>>,
    /// Those of `sheets_to_load` whose sheets block its rendering, once it
    /// has had one.
    pub(crate) render_blocking_owners: Member<HeapVector<Node>>,
    /// Its `<style>`s whose `load` is to fire, in one task (`cssom`'s
    /// `take_loaded_styles`), once it has had one.
    pub(crate) loaded_styles: Member<HeapVector<Node>>,
    /// Sheets owned by top-level `<?xml-stylesheet?>` processing instructions
    /// (`cssom`), lazily allocated only when an XML document loads one.
    pub(crate) pi_sheets: Member<HeapVector<CssStyleSheet>>,
    /// The URLs of its subresources that failed to load or were of no use,
    /// till its host takes them (`window`'s `note_load_failed`).
    pub(crate) failed_loads: External<Cell<Vec<String>>>,
    /// Its `styleSheets`, once script asked for it, and its `<style>`s'
    /// contents by their text (`cssom`; taken and put back, none until
    /// the first).
    pub(crate) style_sheets: Member<cssom::StyleSheetList>,
    /// Its `MediaQueryList`s, weakly, in the order made; those with a
    /// listener, kept; the environment they were last evaluated in
    /// (`media_query`).
    pub(crate) media_query_lists: Member<HeapVector<media_query::MediaQueryListRef>>,
    pub(crate) kept_media_query_lists: Member<HeapVector<EventTargetImpl>>,
    pub(crate) media_environment: External<Cell<Option<css::media::MediaEnvironment>>>,
    pub(crate) sheet_texts: External<Cell<Option<Box<cssom::SheetTextCache>>>>,
    /// The sheets it loaded (`loaded_sheets`), and what its sheets became as
    /// what they import came (`cssom`'s `set_imported_sheet`); taken and put back,
    /// none until the first.
    pub(crate) loaded_sheets: External<Cell<Option<Box<loaded_sheets::LoadedSheets>>>>,
    pub(crate) imported_sheets: External<Cell<Option<Box<css::ImportedSheets>>>>,
    /// Its timeline's time (milliseconds, as of its last frame), the
    /// elements with animations (kept: one that left it has them canceled
    /// at the next frame), and the events its animations queued for the
    /// rendering update (`animations`).
    pub(crate) animation_time: Cell<Option<f64>>,
    pub(crate) animated: Member<HeapVector<Node>>,
    pub(crate) animation_events: External<RefCell<Vec<animations::PendingAnimationEvent>>>,
    /// Its animations' and effects' objects, weakly, and those kept while
    /// their animations can be reached; its `timeline`, once asked for; the
    /// animations off any element (no target, or style's that left theirs)
    /// script's objects still hold (`animation_objects`, `animations`).
    pub(crate) animation_objects: Member<HeapVector<animation_objects::AnimationObjectRef>>,
    pub(crate) kept_animation_objects: Member<HeapVector<EventTargetImpl>>,
    pub(crate) effect_objects: Member<HeapVector<animation_objects::KeyframeEffectRef>>,
    pub(crate) kept_effect_objects: Member<HeapVector<animation_objects::KeyframeEffectObject>>,
    pub(crate) timeline: Member<animation_objects::DocumentTimeline>,
    /// Lazily allocated `FontFaceSet` exposed via `document.fonts` (`font_loading`).
    pub(crate) font_face_set: Member<EventTargetImpl>,
    pub(crate) detached_animations: External<RefCell<Vec<animation::Animation>>>,
    /// Its target element (`:target`; `history`), which a fragment sets.
    pub(crate) target_element: Member<Node>,
    /// Its `load` event fired (`history`'s `is_completely_loaded`).
    pub(crate) completely_loaded: Cell<bool>,
    /// It is HTML's initial `about:blank`: a child frame's first document,
    /// made with it (`history`'s `is_initial_about_blank`).
    pub(crate) initial_about_blank: Cell<bool>,
    /// The loader its subresources go through, and the navigation that
    /// brought it, as its host gave them (`frame`'s `document_loader`).
    pub(crate) loader: Cell<Option<u64>>,
    pub(crate) loader_navigation: Cell<Option<u64>>,
    /// Its host loaded it by a reload past the HTTP cache (`frame`'s
    /// `subresource_cache_mode`).
    pub(crate) reloaded_past_cache: Cell<bool>,
    /// Its base URL as last worked out (`base`).
    pub(crate) base_url: LocalExternal<base::BaseUrlCell>,
    /// An `about:blank` document's about base URL (HTML's), its creator's
    /// base URL as it was made; a srcdoc document's, its container's as its
    /// iframe let it go (`base`).
    pub(crate) about_base_url: LocalExternal<RefCell<Option<::url::Url>>>,
    /// The `href` of its first `<base>` with one that `base-uri` refused as
    /// it came, which its base URL falls back from (`csp`).
    pub(crate) refused_base_href: LocalExternal<RefCell<Option<Box<str>>>>,
    /// Its content language: its response's `Content-Language`, or its
    /// `<meta http-equiv="content-language">`'s, the last set (`language`).
    pub(crate) content_language: LocalExternal<RefCell<Option<Box<str>>>>,
    /// A top-level document's autofocus candidates (HTML's), by id (weak:
    /// one collected meanwhile was out of its document, and couldn't take
    /// the focus anyway), and its autofocus processed flag (`frame`).
    pub(crate) autofocus_candidates: External<Cell<Vec<NodeId>>>,
    pub(crate) autofocus_processed: Cell<bool>,
    /// Lazy per-local-root mouse pointer capture state (`user_action`), stored
    /// on the root document of a local frame tree.
    pub(crate) pointer_capture: Member<user_action::PointerCaptureState>,
    /// Incremented whenever `window.stop()` stops this document's navigable so
    /// queued `<form>` planned navigations targeting it are dropped cleanly.
    pub(crate) stop_generation: Cell<u64>,
    /// Elements currently in this document's top layer, in rendering order
    /// (first is lowest, last is highest; Blink's `Document::top_layer_elements_`).
    pub(crate) top_layer: Member<HeapVector<Node>>,
    /// Monotonic version bumped whenever `top_layer` changes so layout and
    /// DevTools can detect top-layer updates in O(1).
    pub(crate) top_layer_version: Cell<u64>,
    /// The topmost active modal `<dialog>` in `top_layer` (Blink's
    /// `Document::ActiveModalDialog`), cached for O(1) inertness checks.
    pub(crate) modal_dialog: Member<Node>,
    /// Open `"auto"` popovers in this document, in stack order (HTML §6.12.2
    /// `auto popover list`; Blink's `Document::popover_stack_`).
    pub(crate) auto_popover_list: Member<HeapVector<Node>>,
    /// Nesting depth of active popover hide `beforetoggle` dispatches in this
    /// document (used to reject re-entrant `showPopover()` calls per HTML
    /// §6.12.2).
    pub(crate) popover_hide_depth: Cell<u32>,
    /// Custom properties registered via `CSS.registerProperty()` on this
    /// document (Blink's `PropertyRegistry::registered_properties_`), lazily
    /// allocated on first registration.
    pub(crate) registered_properties: LocalExternal<RefCell<Option<RegisteredPropertiesMap>>>,
    /// Monotonic version incremented on every successful
    /// `CSS.registerProperty()` call on this document.
    pub(crate) registered_properties_version: Cell<u64>,
    /// Internal close-request stack (HTML §6.6.7 close watcher manager) shared
    /// by `<dialog>` (`Escape` / `closedBy`) and `auto` popovers.
    pub(crate) close_watchers: LocalExternal<RefCell<top_layer::CloseWatcherStack>>,
    /// The viewport before the first fullscreen element entered in this
    /// document, scrolled back to on final exit.
    pub(crate) fullscreen_scroll_restore:
        LocalExternal<Cell<Option<top_layer::FullscreenScrollRestore>>>,
    /// Pending `(event_kind, element_id)` entries drained by WHATWG Fullscreen
    /// "run the fullscreen steps" (Blink's `Fullscreen::event_queue_`).
    pub(crate) pending_fullscreen_events:
        LocalExternal<RefCell<Vec<top_layer::PendingFullscreenEvent>>>,
    /// Fullscreen enter/exit promise IDs waiting to resolve after
    /// `fullscreenchange` is dispatched in `run_fullscreen_steps`.
    pub(crate) pending_fullscreen_promises: LocalExternal<RefCell<Vec<u64>>>,
    /// Lazily allocated bounded DOM undo/redo history for `contenteditable`
    /// edits in this document (`dom_undo`; Blink's `Editor::undo_stack_`).
    pub(crate) dom_undo: Member<dom_undo::DomUndoHistory>,
    /// Lazily allocated active IME composition state for `contenteditable` in
    /// this document (`dom_undo`; Blink's `InputMethodController`).
    pub(crate) dom_composition: Member<dom_undo::DomComposition>,
}

/// A document's readiness (HTML's "current document readiness",
/// `document.readyState`): a document the parser makes is loading until
/// it is parsed, then interactive, then complete once loaded; any other is
/// complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentReadyState {
    Loading,
    Interactive,
    Complete,
}

/// How far a frame's document's loading is (HTML's "the end"; Blink's
/// `Document`'s `parsing_state_` and `load_event_progress_`), as the DOM
/// worked it out (`Cx::load_progress`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadProgress {
    /// Its parser is at work.
    Loading,
    /// Parsed and interactive: its deferred scripts run, then
    /// `DOMContentLoaded`.
    Deferring,
    /// Its `DOMContentLoaded` fired: its `load` waits for what delays it
    /// (`dom_api::check_completed`).
    Parsed,
    /// Its window's `load` task queued (`Cx::queue_window_load`), or run
    /// with its host yet to end its load.
    LoadQueued,
    /// Its host ended its load (`Cx::set_load_ended`): its iframe's `load`
    /// fired, or its parser aborted; or it is complete as it is made (a
    /// child frame's initial `about:blank`, which no parser loads).
    Loaded,
}

/// What a node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Document,
    DocumentType,
    DocumentFragment,
    Element,
    Text,
    Comment,
    ProcessingInstruction,
    /// An attribute as a node (`attr`): in no tree.
    Attr,
}

impl NodeKind {
    fn from_raw(raw: u32) -> Self {
        match raw & KIND_MASK {
            0 => Self::Document,
            1 => Self::DocumentType,
            2 => Self::DocumentFragment,
            3 => Self::Element,
            4 => Self::Text,
            5 => Self::Comment,
            6 => Self::ProcessingInstruction,
            _ => Self::Attr,
        }
    }

    fn raw(self) -> u32 {
        match self {
            Self::Document => 0,
            Self::DocumentType => 1,
            Self::DocumentFragment => 2,
            Self::Element => 3,
            Self::Text => 4,
            Self::Comment => 5,
            Self::ProcessingInstruction => 6,
            Self::Attr => 7,
        }
    }

    /// Whether it is DOM's `CharacterData`: it has data.
    pub fn is_character_data(self) -> bool {
        matches!(
            self,
            Self::Text | Self::Comment | Self::ProcessingInstruction
        )
    }
}

/// `Node::flags`: the kind in the low bits; then a document's and an
/// element's few bits.
const KIND_MASK: u32 = 0b111;
/// A document's: it is an HTML document.
const HTML_DOCUMENT: u32 = 1 << 3;
/// A document's quirks mode (`QuirksMode`'s, 2 bits).
const QUIRKS_SHIFT: u32 = 4;
const QUIRKS_MASK: u32 = 0b11 << QUIRKS_SHIFT;
/// A document's: it is a document's inert one for its templates' contents.
const TEMPLATE_DOCUMENT: u32 = 1 << 6;
/// A text's: it is a `CDATASection` (Blink's, a `Text` of its own type:
/// DOM's CDATA section is a text node but for its type and name).
const CDATA_SECTION: u32 = 1 << 3;
/// A document's: its interface is `XMLDocument` (`createDocument`'s; DOM's
/// "XML document" with that interface, not `new Document()`'s).
const XML_DOCUMENT_INTERFACE: u32 = 1 << 7;
/// A script's (HTML's script element's state): the parser inserted it, it
/// already started (an option's selectedness and dirtiness take the bits
/// of `ALREADY_STARTED` and `INTEGRATION_POINT`: `select`). A listed element's `PARSER_INSERTED` is HTML's parser
/// inserted flag of a form-associated element: the parser gave it its
/// form owner, which its insertion keeps (`form`).
const PARSER_INSERTED: u32 = 1 << 7;
const ALREADY_STARTED: u32 = 1 << 8;
/// A MathML `annotation-xml` element the parser treats as an HTML
/// integration point (its `encoding`).
const INTEGRATION_POINT: u32 = 1 << 9;
/// An HTML script element's: HTML's "non-blocking" (true for one the
/// parser didn't make, until its `async` is set or added), in the bit a
/// MathML element's `INTEGRATION_POINT` takes.
const NON_BLOCKING: u32 = INTEGRATION_POINT;
/// Any node's: it has had a listener (its kind's data holds them), so a
/// dispatch looks at it; none read nothing more of a node.
const HAS_LISTENERS: u32 = 1 << 10;

/// A document's quirks mode (DOM's "mode").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuirksMode {
    NoQuirks,
    LimitedQuirks,
    Quirks,
}

/// A script element's flags (HTML's "parser document", "already
/// started" and "non-blocking"; a `<link>`'s `parser_inserted`: its
/// document's parser made it, its sheet blocks the parser's scripts). The
/// default is none set: a new script element script makes is
/// non-blocking (`Cx::create_element`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScriptFlags {
    pub parser_inserted: bool,
    pub already_started: bool,
    pub non_blocking: bool,
}

/// A doctype's name and ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Doctype {
    pub name: DomString,
    pub public_id: DomString,
    pub system_id: DomString,
}

/// A name as an operation gives it: its namespace (none for the null
/// namespace), prefix (none for no prefix) and local name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QualName<'a> {
    pub namespace: Option<&'a str>,
    pub prefix: Option<&'a str>,
    pub local: &'a str,
}

impl<'a> QualName<'a> {
    /// A name in no namespace, with no prefix.
    pub fn local(local: &'a str) -> Self {
        Self {
            namespace: None,
            prefix: None,
            local,
        }
    }

    /// An HTML element's name, with no prefix.
    pub fn html(local: &'a str) -> Self {
        Self {
            namespace: Some("http://www.w3.org/1999/xhtml"),
            prefix: None,
            local,
        }
    }
}

/// A name in no namespace, with no prefix: a doctype's, a processing
/// instruction's target.
fn local_name(local: NameId) -> QualifiedName {
    QualifiedName::new(NameIds {
        namespace: names::NONE,
        prefix: names::NONE,
        local,
    })
}

/// A name's numbers in its thread's names (`names::get`): a
/// `QualifiedName`'s, apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NameIds {
    pub namespace: NameId,
    pub prefix: NameId,
    pub local: NameId,
}

/// An attribute's name and value (`Cx::attribute_at`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributeData {
    pub name: NameIds,
    pub value: DomString,
}

/// A fragment a parser just made, which nothing else has seen: what its
/// children's move into a tree takes (`Cx::replace_all_new`,
/// `Cx::replace_with_new`, `Cx::pre_insert_new`), or what becomes an
/// ordinary fragment (`Cx::finish_new_fragment`). One built with
/// `Cx::append_new` has had none of an insertion's steps run for its nodes
/// (Blink's `ParserAppendChildInDocumentFragment`): they run as its
/// children reach their parent, whose insertion walks their subtrees
/// anyway, or as it is finished. Only those take it, so no node of it is
/// read before then.
#[derive(Clone, Copy)]
pub struct NewFragment<'gc> {
    node: NodeRef<'gc>,
    /// Built with `append_new`: no step of an insertion has run.
    unregistered: bool,
}

impl<'gc> NewFragment<'gc> {
    /// `fragment`, new, its nodes put in it with `Cx::insert`.
    pub fn inserted(fragment: NodeRef<'gc>) -> Self {
        Self {
            node: fragment,
            unregistered: false,
        }
    }

    /// `fragment`, new, its nodes put in it with `Cx::append_new` only.
    pub fn appended(fragment: NodeRef<'gc>) -> Self {
        Self {
            node: fragment,
            unregistered: true,
        }
    }

    /// The fragment, to look at its tree (not to insert: the `Cx` methods
    /// that take `self` do).
    pub fn node(self) -> NodeRef<'gc> {
        self.node
    }
}

/// `Node::scope`'s bits under which a change of the node's children has
/// more to do (`Cx::children_changed`): one read on every insertion and
/// removal.
const CHILDREN_HOOKS: u8 =
    slot::SLOT_SCOPES | lists::HAS_CHILD_LIST | text_control::TEXTAREA_CHILDREN;

/// A DOM operation's failure: WebIDL's `DOMException` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DomError {
    HierarchyRequest,
    NotFound,
    /// An `Attr` of another element's (`setAttributeNode`).
    InUseAttribute,
}

impl DomError {
    /// Its `DOMException` name.
    pub fn name(self) -> &'static str {
        match self {
            Self::HierarchyRequest => "HierarchyRequestError",
            Self::NotFound => "NotFoundError",
            Self::InUseAttribute => "InUseAttributeError",
        }
    }
}

impl fmt::Display for DomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl std::error::Error for DomError {}

/// A node in an operation: a raw pointer, as long as the operation.
pub type NodeRef<'gc> = Gc<'gc, Node>;

/// A string of the DOM's where it is (an attribute's value, a text's
/// data), for an operation: one pointer, read with no clone (an engine
/// that finds its own string for it cached counts no reference, nor moves
/// the string's three words about).
#[derive(Clone, Copy)]
pub struct StrRef<'gc>(&'gc RefCell<DomString>);

impl<'gc> StrRef<'gc> {
    /// The string, borrowed (a setter replaces it only in another
    /// operation's step, never while this is read).
    pub fn borrow(&self) -> std::cell::Ref<'gc, DomString> {
        self.0.borrow()
    }

    /// The string, kept: a reference counted.
    pub fn to_owned(&self) -> DomString {
        self.0.borrow().clone()
    }
}

/// A node kept past an operation: a root of the heap.
pub type NodeRoot = Persistent<Node>;

/// A DOM: its heap. Its names and attribute values are its thread's
/// (`names`): its nodes' name numbers mean names on that thread alone.
pub struct Dom {
    /// What its operations count and note of its changes: dropped before
    /// the heap (its mutation observers' state roots the pending ones).
    changes: Changes,
    heap: Heap,
    /// Not `Send`, whatever the heap is: it stays on the thread whose names
    /// its nodes hold.
    thread: PhantomData<*const ()>,
    /// When it was made: what its events' times count from.
    origin: Instant,
}

/// A DOM's changes as its operations see them, behind one pointer (each
/// change reads both): the count of its trees' changes
/// (`Cx::tree_version`), and its mutation observers' state.
#[derive(Default)]
struct Changes {
    version: Cell<u64>,
    /// Whether an XPath iterator was ever made: from then on each
    /// document's changes are counted (`xpath`).
    xpath_iterated: Cell<bool>,
    /// The counts of the changes that clear collections' index caches
    /// (`collection`).
    collections: collection::CollectionVersions,
    /// The Unix time (milliseconds) at the DOM's `origin`: what a window's
    /// `performance.timeOrigin` counts from.
    unix_origin: Cell<f64>,
    mutations: mutation::MutationState,
    /// The line the parser sets attributes or inserts nodes at (0 when it
    /// isn't): where an event handler's content attribute's source is
    /// (Blink's parser's `TextPosition`), and that the loads its elements
    /// ask for are the parser's, not script's (`initiator`).
    parser_line: Cell<u32>,
    /// Whether a clone's attributes are being appended: their change steps
    /// don't ask its document's policies of `style` and event handler
    /// attributes (Blink's `kByCloning`), the clone taking the original's
    /// lot (`csp`).
    cloning: Cell<bool>,
    /// How many `wheel` and `mousewheel` listeners there are (those of
    /// targets collected since too: they are counted as they are removed,
    /// a target that dies has them still), and a count of their changes
    /// (Blink's `EventHandlerRegistry`, which tells its frame host): what
    /// the compositor's wheel event handler region is made from.
    wheel_listeners: Cell<u32>,
    wheel_listeners_version: Cell<u64>,
    /// Whether a document was ever discarded (`frame`): until then every
    /// target's relevant global is fully active, which a dispatch looks
    /// up before each listener only once one was.
    discarded_documents: Cell<bool>,
    /// The shadow roots whose slot assignment is out of date (`slot`).
    stale_slot_roots: Cell<Option<Persistent<HeapVector<Node>>>>,
    /// The constructed sheets made so far (their numbers; `style_sheet`).
    sheets_made: Cell<u64>,
    /// The `whenDefined` promises made so far (their numbers).
    promises_made: Cell<u64>,
    /// The custom element reactions stack and the backup element queue
    /// (`reactions`).
    reactions: reactions::ReactionStack,
    /// The microtasks the engine has yet to queue (`Microtasks`' bits),
    /// read after each call.
    microtasks: Cell<u16>,
    /// `origin_document` ids whose `document.domain` was mutated since the
    /// engine last updated V8 security tokens (`Microtasks::DOMAINS`).
    domain_changes: RefCell<Vec<NodeId>>,
    /// The open pages (`page`).
    pages: page::Pages,
    /// The frames in a tree (`frame_tree`).
    frame_tree: frame_tree::Frames,
    /// Whether a form was seen, and the elements `form` attributes name
    /// forms by (`form`).
    forms: form::FormState,
    /// The external scripts' fetches (`script`).
    scripts: script::ScriptFetches,
    /// The list of available images and the fetches it waits for
    /// (`image`).
    images: std::cell::RefCell<image::ImageCache>,
    /// The `<img>`s whose image data's microtask is queued (`image`).
    image_updates: Cell<Option<Persistent<HeapVector<Node>>>>,
    /// The media elements whose microtask is due, and the loads they ask
    /// for (`media`).
    media: media::MediaChanges,
    /// Intersection observers made, targets observed or unobserved
    /// (`intersection`'s `intersection_version`).
    intersection_version: Cell<u64>,
    /// Targets observed by resize observers (`resize`'s `resize_version`).
    resize_version: Cell<u64>,
    /// The canvases that drew since the renderer last drew them, and how
    /// many times any did (`canvas`).
    canvas_draws: std::cell::RefCell<Vec<NodeId>>,
    canvas_draws_version: Cell<u64>,
    /// The `toBlob` calls made so far (their numbers) and those waiting for
    /// their files (`canvas`).
    canvas_blobs_made: Cell<u64>,
    canvas_blobs: Cell<Option<Persistent<HeapVector<canvas::CanvasBlobCallback>>>>,
    /// Pending `createImageBitmap()` calls awaiting background decode/resize.
    image_bitmaps_made: Cell<u64>,
    image_bitmaps: Cell<Option<Persistent<HeapVector<canvas::ImageBitmapPending>>>>,
    /// Pending `SubtleCrypto` jobs awaiting off-thread execution (`crypto`).
    crypto_jobs_made: Cell<u64>,
    crypto_pending: std::cell::RefCell<rustc_hash::FxHashMap<u64, crypto::PendingCrypto>>,
    /// Active `WebSocket` targets keyed by per-renderer `socket_id`, mirroring
    /// each `ExecutionContext::websockets` strong list for O(1) event queueing.
    websocket_ids: websocket::WebSocketIdSource,
    /// Monotonic counter and target `NodeId` of the most recent script-driven
    /// text-control selection API call (`select()`, `setSelectionRange()`,
    /// `setRangeText()`), so `mousedown` preserves selections set by `focus`
    /// listeners on unfocused text controls.
    script_text_selection: Cell<(u64, Option<NodeId>)>,
    websockets_active: std::cell::RefCell<rustc_hash::FxHashMap<u64, Persistent<EventTargetImpl>>>,
    /// Active `EventSource` targets keyed by per-`Dom` `connection_id`,
    /// mirroring each `ExecutionContext::event_sources` strong list for O(1)
    /// inbound response/chunk delivery.
    event_source_ids: eventsource::EventSourceIdSource,
    event_sources_by_connection:
        std::cell::RefCell<rustc_hash::FxHashMap<u64, Persistent<EventTargetImpl>>>,
    /// Live `BroadcastChannel` targets keyed weakly (`WeakMember`) so
    /// listener-less instances remain GC-collectible per HTML §9.5 while still
    /// reachable by per-renderer `channel_id`.
    broadcast_channel_ids: broadcast_channel::BroadcastChannelIdSource,
    broadcast_channels_live:
        std::cell::RefCell<Option<Persistent<HeapVector<broadcast_channel::BroadcastChannelRef>>>>,
    broadcast_channel_close_hook: Option<broadcast_channel::BroadcastChannelCloseHook>,
    /// Placeholder-linked `OffscreenCanvas` objects modified during the current
    /// task that need to commit their latest frame to their `<canvas>`.
    dirty_placeholders: Cell<Option<Persistent<HeapVector<EventTargetImpl>>>>,
    /// The WebGL contexts that the current task has called.
    used_webgl: Cell<Option<Persistent<HeapVector<WebGlRenderingContext>>>>,
    /// All of them that there are.
    webgl_contexts: Cell<Option<Persistent<HeapVector<webgl::WebGlContextRef>>>>,
    /// The 2D contexts that there are of `OffscreenCanvas`es.
    offscreen_contexts: Cell<Option<Persistent<HeapVector<canvas::OffscreenContextRef>>>>,
    /// Cross-thread inbox of `<canvas>` placeholder node ids whose linked
    /// `OffscreenCanvas` committed a newer frame (`Arc` shared with each
    /// placeholder's [`PlaceholderSink`], which may move to a dedicated worker).
    placeholder_inbox: std::sync::Arc<canvas::PlaceholderInbox>,
    /// The `<use>`s and what each copied (`svg_use`).
    svg_uses: svg_use::UseState,
    /// What happened to the `<iframe>`s (`frame`).
    frames: frame::FrameState,
    /// The animations' count and the subtrees removed since they were
    /// styled (`animations`).
    animations: animations::AnimationState,
    /// Who asked for loads, for DevTools (`initiator`).
    stacks: initiator::RequestStacks,
    /// The trees' changes, for DevTools (`probe`).
    dom_changes: probe::DomChanges,
    /// The pseudo-classes DevTools forces (`probe`).
    forced: probe::ForcedStates,
    /// The messages for the page's console, until the host takes them
    /// (`console`).
    console: console::ConsoleNotes,
    /// The policies `<meta>`s gave documents, until the host takes them
    /// (`csp`).
    csp: csp::CspChanges,
    /// The next task's number (`tasks`).
    task_sequence: Cell<u64>,
    /// What wakes this DOM's thread for its ports' messages from other
    /// threads (`Dom::set_port_waker`).
    port_waker: Option<message_pipe::PortWaker>,
    /// What tells the host's scheduler of each task the DOM numbers
    /// (`Dom::set_task_waker`).
    task_waker: Option<tasks::TaskWaker>,
    /// The `fetch()`es' requests the host sent, by request, until their
    /// responses come or they are cancelled (`Dom::note_fetch_sent`): the
    /// DOM's own record, which the host reads its responses by. A
    /// `RefCell`, as the other changes here: the DOM's API is `&self`, and
    /// no borrow of it outlives the call that takes it.
    sent_fetches: std::cell::RefCell<std::collections::HashMap<u64, fetch::SentFetch>>,
    /// The images' requests the host sent, by request, until their
    /// responses come (`Dom::note_image_sent`): as `sent_fetches`.
    sent_images: std::cell::RefCell<std::collections::HashMap<u64, fetch::SentImage>>,
    /// The queued scripts' requests the host sent, by request, until their
    /// responses come (`Dom::note_script_sent`): as `sent_fetches`.
    sent_scripts: std::cell::RefCell<std::collections::HashMap<u64, fetch::SentScript>>,
    /// The sheets of `<link>`s and `@import`s that wait for each request the
    /// host sent for them, until its response comes (`Cx::sheet_sent`), one
    /// at least: as `sent_fetches`.
    sent_sheets: std::cell::RefCell<std::collections::HashMap<u64, Vec<link_sheet::SentSheet>>>,
    /// The owners of the sheets whose response is being handled, whose
    /// `load` or `error` is its handler's to fire
    /// (`Cx::set_answered_sheets`).
    answered_sheets: std::cell::RefCell<std::collections::HashSet<NodeId>>,
    /// The images an element's request stopped waiting for, or that a
    /// document that shut down used, since the last
    /// `Cx::take_unwanted_loads`, which looks at them: no one may want
    /// them any more.
    image_waits_ended: std::cell::RefCell<Vec<image::ImageCacheKey>>,
    /// The browser's user agent and whether automation controls it, its
    /// host's (`Dom::set_agent`, `navigator`).
    user_agent: std::cell::RefCell<String>,
    webdriver: Cell<bool>,
    /// The languages pages are told the user reads, its host's too
    /// (`Dom::set_accept_languages`, `navigator`).
    accept_languages: Cell<AcceptLanguages>,
    /// The browser's own words in pages, in one of those languages, once a
    /// page has any (`Cx::ua_text`). Formatting one is `&mut`, where the DOM
    /// is only read: borrowed in that call alone.
    ua_strings: std::cell::RefCell<Option<l10n::UiStrings>>,
    /// The `localStorage` areas' items and their changes for the host
    /// (`storage`).
    storage: storage::StorageAreas,
    /// Host sink for immediate off-thread jobs and transport commands (`sink`).
    /// Placed at the tail of `Changes` to keep cold host wiring away from hot
    /// mutation counters (`version`, `collections`, `microtasks`).
    sink: Option<Box<dyn sink::DomSink>>,
}

/// The microtasks an operation asked the engine to queue
/// (`Dom::take_microtasks`): HTML's mutation observer microtask, the
/// backup element queue's, and the `<img>`s' image data's
/// (`Cx::take_image_updates`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Microtasks(u16);

impl Microtasks {
    pub(crate) const MUTATIONS: u16 = 1 << 0;
    pub(crate) const REACTIONS: u16 = 1 << 1;
    pub(crate) const IMAGES: u16 = 1 << 2;
    /// Not a microtask: an `<iframe>` came, went, or changed its `src` or
    /// `srcdoc`, or a script element is to be prepared, and the engine has
    /// steps to run before the call returns (`Cx::take_element_changes`).
    pub(crate) const ELEMENTS: u16 = 1 << 3;
    /// Not a microtask either: an animation's playback settled or replaced
    /// its promises (`Cx::take_objects_with_animation_notices`), which the
    /// engine settles before the call returns.
    pub(crate) const ANIMATIONS: u16 = 1 << 4;
    /// Not a microtask either: script asked for loads whose stacks the
    /// host wants (`Cx::asked_for_load`), which the engine captures before
    /// the call returns (`Dom::note_request_stacks`).
    pub(crate) const STACKS: u16 = 1 << 5;
    /// Not a microtask either: `fetch()`es and their aborts asked for, which
    /// the engine hands its host before the call returns (Blink's
    /// `FetchManager` starts its loader in the call;
    /// `Cx::take_fetch_requests`).
    pub(crate) const FETCHES: u16 = 1 << 6;
    /// Not a microtask either: a window gained a `storage` listener and needs
    /// its storage areas opened before the call returns (Blink's
    /// `DOMWindowStorageController::DidAddEventListener`;
    /// `Cx::take_storage_listened`).
    pub(crate) const STORAGE_LISTENERS: u16 = 1 << 7;
    /// Not a microtask either: `document.domain` was mutated, so the engine
    /// updates affected realms' V8 security tokens before the call returns
    /// (`Dom::take_domain_changes`).
    pub(crate) const DOMAINS: u16 = 1 << 8;
    /// Not a microtask either: one or more connected `<input pattern>`
    /// controls (or their document's stylesheets) changed and need pattern
    /// evaluation before returning to script (`Cx::take_pending_pattern_controls`).
    pub(crate) const PATTERNS: u16 = 1 << 9;
    /// Not a microtask either: a script or module fetch was queued and needs
    /// to be dispatched through each local root's `LoadSink` before returning
    /// to script (`Cx::queue_script`, `Cx::queue_parser_script`,
    /// `Cx::queue_module_fetch`).
    pub(crate) const SCRIPTS: u16 = 1 << 10;
    /// HTML's steps of the media elements for once "a stable state" is
    /// reached (`Cx::take_media_updates`).
    pub(crate) const MEDIA: u16 = 1 << 11;
    /// Not a microtask: `play()`s' promises settled at once, before the call
    /// returns (`Cx::take_settled_plays`).
    pub(crate) const PLAYS: u16 = 1 << 12;

    #[inline]
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn mutations(self) -> bool {
        self.0 & Self::MUTATIONS != 0
    }

    pub fn reactions(self) -> bool {
        self.0 & Self::REACTIONS != 0
    }

    pub fn images(self) -> bool {
        self.0 & Self::IMAGES != 0
    }

    pub fn elements(self) -> bool {
        self.0 & Self::ELEMENTS != 0
    }

    pub fn animations(self) -> bool {
        self.0 & Self::ANIMATIONS != 0
    }

    pub fn stacks(self) -> bool {
        self.0 & Self::STACKS != 0
    }

    pub fn fetches(self) -> bool {
        self.0 & Self::FETCHES != 0
    }

    pub fn storage_listeners(self) -> bool {
        self.0 & Self::STORAGE_LISTENERS != 0
    }

    pub fn domains(self) -> bool {
        self.0 & Self::DOMAINS != 0
    }

    pub fn patterns(self) -> bool {
        self.0 & Self::PATTERNS != 0
    }

    pub fn scripts(self) -> bool {
        self.0 & Self::SCRIPTS != 0
    }

    pub fn media(self) -> bool {
        self.0 & Self::MEDIA != 0
    }

    pub fn plays(self) -> bool {
        self.0 & Self::PLAYS != 0
    }

    /// Combines two `Microtasks` bitsets.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl Dom {
    /// A DOM whose GC works on elise's pool of workers.
    pub fn new() -> Self {
        Self::with_options(HeapOptions::default())
    }

    pub fn with_options(options: HeapOptions) -> Self {
        Self::from_heap(Heap::new(options))
    }

    /// A DOM whose GC works on `platform`.
    pub fn with_platform(options: HeapOptions, platform: Arc<dyn Platform>) -> Self {
        let _part = memory::part(Part::Dom);
        Self::from_heap(Heap::with_platform(options, platform))
    }

    fn from_heap(heap: Heap) -> Self {
        let changes = Changes::default();
        changes.unix_origin.set(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0.0, |since| since.as_secs_f64() * 1000.0),
        );
        Self {
            changes,
            heap,
            thread: PhantomData,
            origin: Instant::now(),
        }
    }

    /// What wakes this DOM's thread when one of its message ports may have
    /// a message from another thread, or stopped waiting for one: the
    /// host's, which has the thread run `Cx::port_messages_arrived`. For
    /// the ports made from now on, and those that come in messages. A DOM
    /// whose ports stay on its thread needs none.
    pub fn set_port_waker(&mut self, waker: message_pipe::PortWaker) {
        self.changes.port_waker = Some(waker);
    }

    /// What wakes this DOM's thread when a dedicated worker commits a frame to
    /// one of this DOM's placeholder `<canvas>` elements
    /// (`Cx::apply_placeholder_frames`).
    pub fn set_placeholder_waker(&mut self, waker: message_pipe::PortWaker) {
        self.changes.placeholder_inbox.set_waker(waker);
    }

    /// What tells the host's scheduler of each task the DOM numbers, as it
    /// numbers it: its number, and when it is due (none: now), as Blink
    /// posts each to its frame's task runner (a timer's as a delayed
    /// task). The host runs each in its turn among its own
    /// (`Cx::task_numbered`). One with none runs no task (tests that need
    /// none: `TaskTokens` is the least scheduler, for those that do).
    pub fn set_task_waker(&mut self, waker: tasks::TaskWaker) {
        self.changes.task_waker = Some(waker);
    }

    /// Runs an operation: a binding's call. The heap may collect first.
    pub fn mutate<R>(&mut self, f: impl for<'gc> FnOnce(&Cx<'_, 'gc>) -> R) -> R {
        ::base::census::count(::base::census::Kind::Mutate);
        let (origin, changes) = (self.origin, &self.changes);
        self.heap.mutate(|gc| {
            f(&Cx {
                gc,
                origin,
                changes,
            })
        })
    }

    /// The microtasks operations asked for since the last time, taken
    /// (the engine queues them now): the mutation observer microtask once
    /// an operation queued the first record since the last delivery; the
    /// backup element queue's once an element went in it with its
    /// processing not queued. One read: most calls find none, and write
    /// nothing.
    #[inline]
    pub fn take_microtasks(&self) -> Microtasks {
        let cell = &self.changes.microtasks;
        let bits = cell.get();
        if bits != 0 {
            cell.set(0);
        }
        Microtasks(bits)
    }

    /// Whether the mutation observer microtask is to be queued: taken
    /// (the backup element queue's left for `take_microtasks`).
    pub fn take_mutation_microtask(&self) -> bool {
        self.take_one(Microtasks::MUTATIONS)
    }

    /// Whether the backup element queue's microtask is to be queued:
    /// taken.
    pub fn take_reactions_microtask(&self) -> bool {
        self.take_one(Microtasks::REACTIONS)
    }

    /// Documents whose `document.domain` changed since the last time, taken
    /// (by `origin_document` ID) so the engine can update every realm
    /// sharing that origin document to an unshared security token.
    pub fn take_domain_changes(&self) -> Vec<NodeId> {
        self.changes.domain_changes.borrow_mut().drain(..).collect()
    }

    fn take_one(&self, bit: u16) -> bool {
        let cell = &self.changes.microtasks;
        let bits = cell.get();
        cell.set(bits & !bit);
        bits & bit != 0
    }

    /// One operation that allocates nothing (a binding's getter): no
    /// safepoint first, so no GC's work (`elise::Heap::read`). Shared: such
    /// operations may overlap, not one of `mutate` or a GC.
    pub fn read<R>(&self, f: impl for<'gc> FnOnce(&Cx<'_, 'gc>) -> R) -> R {
        ::base::census::count(::base::census::Kind::Read);
        let (origin, changes) = (self.origin, &self.changes);
        self.heap.read(|gc| {
            f(&Cx {
                gc,
                origin,
                changes,
            })
        })
    }

    /// Its heap, lent to an engine whose GC objects live in it beside the
    /// nodes (wasmtime's, through a `GcHeap` that borrows it): their
    /// allocations and writes through bits (`elise::raw`), the frames that
    /// hold them (`enter_frames`), the roots its stores hold between calls
    /// (`set_roots_source`), and the GCs given its stacks' roots
    /// (`safepoint_with_roots`). Blink's wasm GC objects are V8's, beside
    /// cppgc's heap of the DOM's; here the DOM's heap holds both. Lent, not
    /// to be replaced: its nodes are the DOM's.
    pub fn heap_mut(&mut self) -> &mut Heap {
        &mut self.heap
    }

    /// A full GC, at this safepoint.
    ///
    /// # Panics
    ///
    /// In a heap a JS engine drives (`HeapOptions::driven`): its full GCs
    /// are the engine's.
    pub fn collect(&mut self) {
        self.heap.collect();
    }

    pub fn stats(&self) -> HeapStats {
        self.heap.stats()
    }

    /// Whether its heap is due to run a GC (`elise::Heap::should_collect`):
    /// a scavenge, a full GC, a marking's start or end.
    pub fn should_collect(&self) -> bool {
        self.heap.should_collect()
    }

    /// One operation over every object of its heap, for a heap snapshot
    /// (`elise::Heap::walk`: the last GC's sweep finished first, no GC's
    /// work started).
    pub fn walk<R>(&mut self, f: impl for<'gc> FnOnce(&Cx<'_, 'gc>, &elise::Walk<'gc>) -> R) -> R {
        let (origin, changes) = (self.origin, &self.changes);
        self.heap.walk(|gc, walk| {
            f(
                &Cx {
                    gc,
                    origin,
                    changes,
                },
                walk,
            )
        })
    }

    /// The bytes its objects use: what a JS engine that drives the heap is
    /// told as it grows (`elise::Heap::used_bytes`).
    pub fn used_bytes(&self) -> usize {
        self.heap.used_bytes()
    }

    /// `used_bytes` with the rest of the allocation buffers it counts as it
    /// takes them, read at once (`elise::Heap::counted_bytes`): for how far it
    /// has moved since it was told.
    pub fn counted_bytes(&self) -> usize {
        self.heap.counted_bytes()
    }

    /// The JS engine's start of the heap's marking, between operations
    /// (`elise::Heap::start_marking`).
    pub fn start_marking(&mut self, js: Arc<dyn JsEdgeSink>) -> WrapperMarker {
        self.heap.start_marking(js)
    }

    /// A step of the marking the engine drives (`elise::Heap::advance_marking`):
    /// whether nothing is left.
    pub fn advance_marking(&mut self, atomic: bool, budget: std::time::Duration) -> bool {
        self.heap.advance_marking(atomic, budget)
    }

    /// The engine's end of the marking, in its pause
    /// (`elise::Heap::finish_marking`): the bytes the heap uses after it, its
    /// live ones, for the engine's next limit.
    pub fn finish_marking(&mut self) -> usize {
        self.heap.finish_marking()
    }

    /// How many attribute values the thread's table of interned ones holds
    /// (some may be held by no attribute until it next drops them).
    pub fn interned_values(&self) -> usize {
        string::interned_values()
    }
}

impl Default for Dom {
    fn default() -> Self {
        Self::new()
    }
}

/// An operation of the DOM: what makes, reads and changes nodes.
pub struct Cx<'a, 'gc> {
    /// The heap's operation: for roots and ids.
    pub gc: &'a Mutation<'gc>,
    origin: Instant,
    changes: &'a Changes,
}

/// Where the DOM allocates (V8's `AllocationSite`): the heap pretenures a
/// site whose objects mostly survive their first scavenge (a tree built and
/// kept), not one whose die young (nodes made and dropped).
/// `data`'s length in UTF-16 code units.
fn utf16_len(data: &str) -> usize {
    // At most its length in bytes: no overflow.
    data.chars()
        .fold(0usize, |len, c| len.saturating_add(c.len_utf16()))
}

/// A length or an offset in UTF-16 code units as the DOM's `unsigned
/// long`: saturated (data past 4 GiB units is past what a range counts).
fn utf16_u32(units: usize) -> u32 {
    u32::try_from(units).unwrap_or(u32::MAX)
}

mod sites {
    use elise::Site;

    pub(crate) static DOCUMENT: Site = Site::new();
    pub(crate) static ELEMENT: Site = Site::new();
    pub(crate) static TEXT: Site = Site::new();
    pub(crate) static TEXT_DATA: Site = Site::new();
    pub(crate) static ATTRIBUTE: Site = Site::new();
    /// What the parser makes besides elements and texts, and their data.
    pub(crate) static OTHER: Site = Site::new();
}

impl<'gc> Cx<'_, 'gc> {
    /// Returns the monotonic counter and target `NodeId` of the most recent
    /// script-driven text-control selection API call in this DOM.
    pub fn script_text_selection_snapshot(&self) -> (u64, Option<NodeId>) {
        self.changes.script_text_selection.get()
    }

    /// Records a script-driven text-control selection API call on `element`.
    pub fn note_script_text_selection(&self, element: NodeRef<'gc>) {
        let (epoch, _) = self.changes.script_text_selection.get();
        self.changes
            .script_text_selection
            .set((epoch.wrapping_add(1), Some(self.node_id(element))));
    }

    /// The microtask `bit` (`Microtasks`') for the engine to queue.
    #[inline]
    pub(crate) fn microtask_to_queue(&self, bit: u16) {
        let cell = &self.changes.microtasks;
        cell.set(cell.get() | bit);
    }

    fn node(&self, kind: NodeKind, owner: Option<NodeRef<'gc>>, site: &Site) -> NodeRef<'gc> {
        self.gc.alloc_in(
            site,
            NodeInit {
                parent: None,
                first_child: None,
                previous_sibling: None,
                next_sibling: None,
                owner,
                // Never styled.
                flags: Cell::new(kind.raw() | style::NEW),
                scope: Cell::new(0),
                bloom: Cell::new(0),
                more: Cell::new(0),
                recalc: Cell::new(0),
                name: Cell::new(QualifiedName::NONE.raw()),
                attributes: None,
                data: None,
                id: Cell::new(0),
                wrapper: (),
            },
        )
    }

    fn flag(&self, node: NodeRef<'gc>, flag: u32) -> bool {
        node.flags.get() & flag != 0
    }

    fn set_flag(&self, node: NodeRef<'gc>, flag: u32, on: bool) {
        let flags = node.flags.get();
        node.flags
            .set(if on { flags | flag } else { flags & !flag });
    }

    /// A new document: an HTML document or an XML one (`html`), which
    /// decides how `nodeName` cases an HTML element's name; no quirks.
    pub fn create_document(&self, html: bool) -> NodeRef<'gc> {
        let document = self.node(NodeKind::Document, None, &sites::DOCUMENT);
        self.set_flag(document, HTML_DOCUMENT, html);
        self.set_flag(document, style::CONNECTED, true);
        document
    }

    /// `document`'s inert document for its templates' contents (HTML's
    /// "appropriate template contents owner document"): made at the first,
    /// as HTML as `document`; itself for such a document.
    pub fn template_document(&self, document: NodeRef<'gc>) -> NodeRef<'gc> {
        let document = self.document_of(document);
        if self.flag(document, TEMPLATE_DOCUMENT) {
            return document;
        }
        if let Some(data) = self.document_data(document)
            && let Some(inert) = data.template_document.get(self.gc)
        {
            return inert;
        }
        let inert = self.create_document(self.is_html_document(document));
        self.set_flag(inert, TEMPLATE_DOCUMENT, true);
        self.set_document_relevant_window(inert, self.document_relevant_window(document));
        let data = match self.document_data(document) {
            Some(data) => data,
            None => {
                let data =
                    self.gc
                        .alloc_beside(document, &sites::OTHER, window::new_document_data());
                document.data.set(self.gc, Some(data.erase()));
                data
            }
        };
        data.template_document.set(self.gc, Some(inert));
        inert
    }

    fn document_data(&self, document: NodeRef<'gc>) -> Option<Gc<'gc, DocumentData>> {
        document.data.get(self.gc)?.downcast()
    }

    /// A document's elements by id (`ids`).
    pub(crate) fn document_ids(&self, document: NodeRef<'gc>) -> Option<&'gc ids::IdTableCell> {
        Some(&*self.document_data(document)?.into_ref().ids)
    }

    /// A document's quirks mode.
    pub fn quirks_mode(&self, document: NodeRef<'gc>) -> QuirksMode {
        match (document.flags.get() & QUIRKS_MASK) >> QUIRKS_SHIFT {
            0 => QuirksMode::NoQuirks,
            1 => QuirksMode::LimitedQuirks,
            _ => QuirksMode::Quirks,
        }
    }

    pub fn set_quirks_mode(&self, document: NodeRef<'gc>, mode: QuirksMode) {
        let bits = match mode {
            QuirksMode::NoQuirks => 0,
            QuirksMode::LimitedQuirks => 1,
            QuirksMode::Quirks => 2,
        };
        document
            .flags
            .set((document.flags.get() & !QUIRKS_MASK) | (bits << QUIRKS_SHIFT));
        // What a class matches changes with it: the caches of what matched.
        self.tree_changed();
        self.collections_classes_changed();
    }

    /// `node` if it is a document, else its node document.
    pub fn document_of(&self, node: NodeRef<'gc>) -> NodeRef<'gc> {
        match node.owner.get(self.gc) {
            // In a shadow tree: the shadow root's document.
            Some(root) if node.scope.get() & shadow::IN_SHADOW_TREE != 0 => {
                root.owner.get(self.gc).expect("a shadow root's document")
            }
            Some(document) => document,
            None => node,
        }
    }

    /// A new element named `name` in `document`'s node document (DOM's
    /// "create an element", its name already checked). An HTML `<template>`
    /// gets its contents, a fragment of `document`'s template document.
    /// An HTML element whose name is a valid custom element name is
    /// undefined (HTML's "create an element" with no definition: one with
    /// a definition is the caller's to construct or upgrade).
    ///
    /// Small and inlined, the rest out of line: inlined into a caller
    /// naming the HTML namespace, its name's hash is the compiler's
    /// (`names::intern` of a constant), 100 instructions a `createElement`
    /// not run.
    #[inline]
    pub fn create_element(&self, document: NodeRef<'gc>, name: QualName<'_>) -> NodeRef<'gc> {
        let ids = self.intern_name(name);
        let element = self.create_element_named(document, ids);
        if ids.namespace == names::HTML_NAMESPACE && custom_element::has_hyphen(name.local) {
            self.undefined_if_custom_name(element, name.local);
        }
        element
    }

    #[cold]
    #[inline(never)]
    fn undefined_if_custom_name(&self, element: NodeRef<'gc>, local: &str) {
        if custom_element::is_valid_custom_element_name(local) {
            self.set_custom_element_state(element, CustomElementState::Undefined);
        }
    }

    /// `create_element` as the HTML parser makes an element (HTML's
    /// "create an element for a token"): a script element is the parser's
    /// to flag (`set_script_flags`), not one that may run as it is
    /// inserted.
    pub fn create_element_by_parser(
        &self,
        document: NodeRef<'gc>,
        name: QualName<'_>,
    ) -> NodeRef<'gc> {
        let ids = self.intern_name(name);
        let element = self.make_element(document, ids);
        if ids.namespace == names::HTML_NAMESPACE && custom_element::has_hyphen(name.local) {
            self.undefined_if_custom_name(element, name.local);
        }
        element
    }

    /// An HTML element named `local` with its attributes, as the parser's
    /// fast path makes one (Blink's `HTMLFastPathParser`, then
    /// `Element::ParserSetAttributes`): no name interned from its string,
    /// none of the attributes looked for first (the caller gives each name
    /// once), their list made its size, and an input made of its type
    /// (Blink's `HTMLInputElement::InitializeTypeInParsing`), not a text
    /// input changed to it. Each attribute is still appended as DOM's
    /// "append an attribute" appends it, its change steps run.
    ///
    /// Not for a name that may be a custom element's or a script's: those
    /// are `create_element_by_parser`'s.
    pub fn create_html_element_with_attributes(
        &self,
        document: NodeRef<'gc>,
        local: NameId,
        attributes: &[(NameId, &str)],
    ) -> NodeRef<'gc> {
        debug_assert!(
            local != names::local::SCRIPT && !custom_element::has_hyphen(&names::get(local)),
            "a name the fast path knows"
        );
        let element = self.make_element(
            document,
            NameIds {
                namespace: names::HTML_NAMESPACE,
                prefix: names::NONE,
                local,
            },
        );
        if attributes.is_empty() {
            return element;
        }
        if local == names::local::INPUT
            && let Some(&(_, kind)) = attributes
                .iter()
                .find(|&&(name, _)| name == names::local::TYPE)
        {
            self.input_made_of_type(element, kind);
        }
        // Room for all of them, filled one by one: each one's steps see
        // the attributes before it, as when they are set one by one.
        let list = self.new_attribute_list(element, attributes.len(), std::iter::empty());
        element.attributes.set(self.gc, Some(list));
        for &(local, value) in attributes {
            let name = QualifiedName::new(NameIds {
                namespace: names::NONE,
                prefix: names::NONE,
                local,
            });
            self.push_attribute(element, name, string::intern_value(value));
            self.attribute_added(element, name);
            self.attribute_changed(element, name, None, Some(value));
        }
        element
    }

    /// `create_element` of a name of this DOM's. A script element (HTML or
    /// SVG) is non-blocking, and may run as it is inserted.
    #[inline]
    pub fn create_element_named(&self, document: NodeRef<'gc>, name: NameIds) -> NodeRef<'gc> {
        let element = self.make_element(document, name);
        if (name.namespace == names::HTML_NAMESPACE || name.namespace == names::SVG_NAMESPACE)
            && name.local == names::local::SCRIPT
        {
            self.script_made(element);
        }
        element
    }

    #[inline]
    fn make_element(&self, document: NodeRef<'gc>, name: NameIds) -> NodeRef<'gc> {
        let document = self.document_of(document);
        let element = self.node(NodeKind::Element, Some(document), &sites::ELEMENT);
        element.name.set(QualifiedName::new(name).raw());
        // Most elements are their node alone: one look at the name tells.
        if name.namespace == names::HTML_NAMESPACE {
            if names::made_with_more(name.local) {
                self.html_element_made(document, element, name.local);
            }
        } else if name.namespace == names::SVG_NAMESPACE && name.local == names::local::USE {
            self.svg_use_made();
        }
        element
    }

    /// What is made with an HTML element of a name `names::made_with_more`
    /// tells of: a template's contents, a form control's state, the counts
    /// of iframes and bases.
    #[cold]
    #[inline(never)]
    fn html_element_made(&self, document: NodeRef<'gc>, element: NodeRef<'gc>, local: NameId) {
        if local == names::TEMPLATE {
            let content = self.create_document_fragment(self.template_document(document));
            let data = self.gc.alloc_beside(
                content,
                &sites::OTHER,
                TemplateContentDataInit {
                    host: Some(element),
                    rare: None,
                },
            );
            content.data.set(self.gc, Some(data.erase()));
            self.element_data(element)
                .template_content
                .set(self.gc, Some(content));
        }
        // From the first form (fieldset) on, subtrees inserted and removed
        // are looked at for form owners (disabled controls): a page without
        // one, nearly all of Speedometer's, looks at nothing more. An input
        // has its type from the start, a textarea its state.
        //
        // `CONTROL_ATTRIBUTE` as an element's name's: a `<picture>` (and a
        // `<form>`, a `<label>`, whose names are attributes' too: looked
        // at, nothing done).
        let kind = names::form_kind(local)
            & (form::FORM
                | form::FIELDSET
                | form::INPUT
                | form::TEXTAREA
                | form::DISABLABLE
                | form::LISTED
                | form::CONTROL_ATTRIBUTE);
        if kind != 0 {
            self.form_element_made(element, kind);
        }
        if local == names::local::IFRAME {
            self.iframe_made();
        }
        if local == names::local::BDI {
            self.bdi_made(element);
        }
        // They have a UA shadow tree, as controls have.
        if matches!(
            local,
            names::local::DETAILS
                | names::local::PROGRESS
                | names::local::METER
                | names::local::IMG
        ) {
            self.see(form::CONTROLS_SEEN);
        }
        if local == names::local::BASE {
            self.base_made();
        }
    }

    /// `template`'s contents made `contents` (HTML's, as the parser
    /// attaches a declarative shadow root: its template's contents are the
    /// shadow root, the template never inserted).
    pub fn set_template_content(&self, template: NodeRef<'gc>, contents: NodeRef<'gc>) {
        self.element_data(template)
            .template_content
            .set(self.gc, Some(contents));
    }

    /// The template whose contents `fragment` is; none for another node
    /// (a declarative shadow root, its template's contents as the parser
    /// builds it, is a shadow root: its host is its own).
    pub fn template_content_host(&self, fragment: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        fragment
            .data
            .get(self.gc)?
            .downcast::<TemplateContentData>()?
            .host
            .get(self.gc)
    }

    /// A template's contents; none for another node.
    pub fn template_content(&self, element: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        element
            .data
            .get(self.gc)?
            .downcast::<ElementData>()?
            .template_content
            .get(self.gc)
    }

    fn character_data(
        &self,
        kind: NodeKind,
        document: NodeRef<'gc>,
        data: &str,
        site: &Site,
    ) -> NodeRef<'gc> {
        let node = self.node(kind, Some(self.document_of(document)), site);
        let data = self.gc.alloc_beside(
            node,
            &sites::TEXT_DATA,
            CharacterDataInit {
                data: LocalExternal::new(RefCell::new(DomString::new(data))),
                rare: None,
            },
        );
        node.data.set(self.gc, Some(data.erase()));
        node
    }

    /// A new text of `data` in `document`'s node document.
    pub fn create_text(&self, document: NodeRef<'gc>, data: &str) -> NodeRef<'gc> {
        self.character_data(NodeKind::Text, document, data, &sites::TEXT)
    }

    /// A new CDATA section of `data` in `document`'s node document
    /// (`createCDATASection`).
    pub fn create_cdata_section(&self, document: NodeRef<'gc>, data: &str) -> NodeRef<'gc> {
        let node = self.create_text(document, data);
        node.flags.set(node.flags.get() | CDATA_SECTION);
        node
    }

    /// Whether `node` is a CDATA section (a text of that type).
    pub fn is_cdata_section(&self, node: NodeRef<'gc>) -> bool {
        self.kind(node) == NodeKind::Text && self.flag(node, CDATA_SECTION)
    }

    /// Whether `node` is one of DOM's "exclusive Text nodes": a text that
    /// isn't a CDATA section (`normalize()`'s).
    pub fn is_exclusive_text(&self, node: NodeRef<'gc>) -> bool {
        self.kind(node) == NodeKind::Text && !self.flag(node, CDATA_SECTION)
    }

    /// Whether `document`'s interface is `XMLDocument`.
    pub fn is_xml_document_interface(&self, document: NodeRef<'gc>) -> bool {
        self.kind(document) == NodeKind::Document && self.flag(document, XML_DOCUMENT_INTERFACE)
    }

    /// `document`'s interface `XMLDocument` (`createDocument`'s).
    pub fn set_xml_document_interface(&self, document: NodeRef<'gc>) {
        document
            .flags
            .set(document.flags.get() | XML_DOCUMENT_INTERFACE);
    }

    /// A new comment of `data` in `document`'s node document.
    pub fn create_comment(&self, document: NodeRef<'gc>, data: &str) -> NodeRef<'gc> {
        self.character_data(NodeKind::Comment, document, data, &sites::OTHER)
    }

    /// A new processing instruction in `document`'s node document (its
    /// target already checked).
    pub fn create_processing_instruction(
        &self,
        document: NodeRef<'gc>,
        target: &str,
        data: &str,
    ) -> NodeRef<'gc> {
        let node = self.character_data(
            NodeKind::ProcessingInstruction,
            document,
            data,
            &sites::OTHER,
        );
        node.name.set(local_name(names::intern(target)).raw());
        node
    }

    /// A new doctype in `document`'s node document.
    pub fn create_doctype(
        &self,
        document: NodeRef<'gc>,
        name: &str,
        public_id: &str,
        system_id: &str,
    ) -> NodeRef<'gc> {
        let node = self.node(
            NodeKind::DocumentType,
            Some(self.document_of(document)),
            &sites::OTHER,
        );
        node.name.set(local_name(names::intern(name)).raw());
        let data = self.gc.alloc_beside(
            node,
            &sites::OTHER,
            DoctypeDataInit {
                public_id: LocalExternal::new(DomString::new(public_id)),
                system_id: LocalExternal::new(DomString::new(system_id)),
                rare: None,
            },
        );
        node.data.set(self.gc, Some(data.erase()));
        node
    }

    /// A new document fragment in `document`'s node document.
    pub fn create_document_fragment(&self, document: NodeRef<'gc>) -> NodeRef<'gc> {
        self.node(
            NodeKind::DocumentFragment,
            Some(self.document_of(document)),
            &sites::OTHER,
        )
    }

    /// A doctype's name and ids; none for another node.
    pub fn doctype(&self, node: NodeRef<'gc>) -> Option<Doctype> {
        let data = node.data.get(self.gc)?.downcast::<DoctypeData>()?;
        let data = data.into_ref();
        Some(Doctype {
            name: names::string(node.qualified_name().local()),
            public_id: data.public_id.get().clone(),
            system_id: data.system_id.get().clone(),
        })
    }

    /// A processing instruction's target; none for another node.
    pub fn target(&self, node: NodeRef<'gc>) -> Option<DomString> {
        (self.kind(node) == NodeKind::ProcessingInstruction)
            .then(|| names::string(node.qualified_name().local()))
    }

    /// A script element's flags (none set for another element; a
    /// `<link>`'s or prolog `<?xml-stylesheet?>`'s `parser_inserted`).
    pub fn script_flags(&self, element: NodeRef<'gc>) -> ScriptFlags {
        let script = self.is_script_element(element);
        ScriptFlags {
            parser_inserted: self.flag(element, PARSER_INSERTED),
            already_started: script && self.flag(element, ALREADY_STARTED),
            non_blocking: script && self.flag(element, NON_BLOCKING),
        }
    }

    /// `element`'s script flags set: a script element left neither
    /// parser-inserted nor already started may run as it is inserted
    /// (`script`).
    pub fn set_script_flags(&self, element: NodeRef<'gc>, flags: ScriptFlags) {
        self.set_flag(element, PARSER_INSERTED, flags.parser_inserted);
        if !self.is_script_element(element) {
            return;
        }
        self.set_flag(element, ALREADY_STARTED, flags.already_started);
        self.set_flag(element, NON_BLOCKING, flags.non_blocking);
        if !flags.parser_inserted && !flags.already_started {
            self.see(form::SCRIPTS_SEEN);
        }
    }

    /// Whether the parser made `element` a MathML `annotation-xml` HTML
    /// integration point.
    pub fn is_integration_point(&self, element: NodeRef<'gc>) -> bool {
        self.flag(element, INTEGRATION_POINT)
    }

    pub fn set_integration_point(&self, element: NodeRef<'gc>) {
        self.set_flag(element, INTEGRATION_POINT, true);
    }

    /// `name`'s numbers. An empty namespace or prefix is none: the empty
    /// string is `names::NONE`.
    fn intern_name(&self, name: QualName<'_>) -> NameIds {
        NameIds {
            namespace: names::intern(name.namespace.unwrap_or("")),
            prefix: names::intern(name.prefix.unwrap_or("")),
            local: names::intern(name.local),
        }
    }

    pub fn kind(&self, node: NodeRef<'gc>) -> NodeKind {
        NodeKind::from_raw(node.flags.get())
    }

    /// `node`'s reference to its JS engine's wrapper, which only the engine
    /// reads and writes (`Node::wrapper`).
    pub fn wrapper_edge(&self, node: NodeRef<'gc>) -> &'gc JsEdge {
        &node.into_ref().wrapper
    }

    /// In a DOM no JS engine drives (a wasm document's), the same 8 bytes
    /// are its engine's word (`elise::JsEdge::embedder_word`): 0 until set.
    ///
    /// # Panics
    ///
    /// In a DOM a JS engine drives.
    pub fn engine_word(&self, node: NodeRef<'gc>) -> u64 {
        node.into_ref().wrapper.embedder_word(self.gc)
    }

    /// # Panics
    ///
    /// In a DOM a JS engine drives.
    pub fn set_engine_word(&self, node: NodeRef<'gc>, word: u64) {
        node.into_ref().wrapper.set_embedder_word(self.gc, word);
    }

    /// `nodeType`.
    pub fn node_type(&self, node: NodeRef<'gc>) -> u16 {
        match self.kind(node) {
            NodeKind::Element => 1,
            NodeKind::Attr => 2,
            NodeKind::Text if self.flag(node, CDATA_SECTION) => 4,
            NodeKind::Text => 3,
            NodeKind::ProcessingInstruction => 7,
            NodeKind::Comment => 8,
            NodeKind::Document => 9,
            NodeKind::DocumentType => 10,
            NodeKind::DocumentFragment => 11,
        }
    }

    /// Whether `document` is an HTML document (`create_document`).
    pub fn is_html_document(&self, document: NodeRef<'gc>) -> bool {
        self.flag(document, HTML_DOCUMENT)
    }

    /// Sets whether `document` is an HTML document (used before parsing a
    /// committed XML navigation response into a freshly created document).
    pub fn set_html_document(&self, document: NodeRef<'gc>, html: bool) {
        if self.kind(document) == NodeKind::Document {
            self.set_flag(document, HTML_DOCUMENT, html);
        }
    }

    /// An element's name; none for other kinds.
    pub fn element_name(&self, node: NodeRef<'gc>) -> Option<NameIds> {
        (self.kind(node) == NodeKind::Element).then(|| node.qualified_name().ids())
    }

    /// An element's name as one number (style compares it); none for
    /// other kinds.
    pub fn qualified_name(&self, node: NodeRef<'gc>) -> Option<QualifiedName> {
        (self.kind(node) == NodeKind::Element).then(|| node.qualified_name())
    }

    /// `nodeName`: an HTML element's qualified name uppercased in an HTML
    /// document, another element's as it is.
    pub fn node_name(&self, node: NodeRef<'gc>) -> DomString {
        names::string(self.node_name_id(node))
    }

    /// `nodeName`'s number in the thread's names: made once for each element
    /// name (Blink's `QualifiedName::LocalNameUpper`), not a string each
    /// call.
    pub fn node_name_id(&self, node: NodeRef<'gc>) -> NameId {
        match self.kind(node) {
            NodeKind::Document => names::DOCUMENT_NAME,
            NodeKind::Text if self.flag(node, CDATA_SECTION) => names::intern("#cdata-section"),
            NodeKind::Text => names::TEXT_NAME,
            NodeKind::Comment => names::COMMENT_NAME,
            NodeKind::DocumentFragment => names::FRAGMENT_NAME,
            // Their name or target.
            NodeKind::DocumentType | NodeKind::ProcessingInstruction => {
                node.qualified_name().local()
            }
            // Its qualified name, as it is.
            NodeKind::Attr => {
                let name = self.attr_name(node);
                if name.prefix == names::NONE {
                    return name.local;
                }
                names::node_name(name.prefix, name.local, false)
            }
            NodeKind::Element => {
                let name = self.element_name(node).expect("an element's name");
                let uppercase = name.namespace == names::HTML_NAMESPACE
                    && self.is_html_document(self.document_of(node));
                if name.prefix == names::NONE && !uppercase {
                    return name.local;
                }
                names::node_name(name.prefix, name.local, uppercase)
            }
        }
    }

    /// `ownerDocument`: none for a document.
    pub fn owner_document(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        node.owner.get(self.gc).map(|_| self.document_of(node))
    }

    pub fn parent(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        node.parent.get(self.gc)
    }

    pub fn first_child(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        node.first_child.get(self.gc)
    }

    /// The first child's previous sibling, round the ring.
    pub fn last_child(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        node.first_child.get(self.gc)?.previous_sibling.get(self.gc)
    }

    /// None for a first child, whose ring's previous is the last child,
    /// with no next sibling.
    pub fn previous_sibling(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        node.previous_sibling
            .get(self.gc)
            .filter(|previous| !previous.next_sibling.is_null())
    }

    pub fn next_sibling(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        node.next_sibling.get(self.gc)
    }

    /// Whether one of `node`'s children is of `kind`.
    fn has_child_of(&self, node: NodeRef<'gc>, kind: NodeKind) -> bool {
        self.children_of(node, kind) > 0
    }

    /// How many of `node`'s children are of `kind`.
    fn children_of(&self, node: NodeRef<'gc>, kind: NodeKind) -> usize {
        let mut count = 0usize;
        let mut child = self.first_child(node);
        while let Some(at) = child {
            if self.kind(at) == kind {
                // At most the children there are, which memory bounds.
                count = count.saturating_add(1);
            }
            child = self.next_sibling(at);
        }
        count
    }

    /// Whether a sibling of `kind` comes after `child` (`following`) or
    /// before it.
    fn sibling_of(&self, child: NodeRef<'gc>, kind: NodeKind, following: bool) -> bool {
        let step = |at| {
            if following {
                self.next_sibling(at)
            } else {
                self.previous_sibling(at)
            }
        };
        let mut at = step(child);
        while let Some(node) = at {
            if self.kind(node) == kind {
                return true;
            }
            at = step(node);
        }
        false
    }

    /// DOM's "ensure pre-insertion validity" of `node` in `parent` before
    /// `child` (`insertNode` checks it before it splits a text).
    pub fn ensure_pre_insertion_validity(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        child: Option<NodeRef<'gc>>,
    ) -> Result<(), DomError> {
        let parent_kind = self.kind(parent);
        if !matches!(
            parent_kind,
            NodeKind::Document | NodeKind::DocumentFragment | NodeKind::Element
        ) {
            return Err(DomError::HierarchyRequest);
        }
        if self.is_host_including_inclusive_ancestor(node, parent) {
            return Err(DomError::HierarchyRequest);
        }
        if let Some(child) = child
            && !self.parent(child).is_some_and(|of| Gc::ptr_eq(of, parent))
        {
            return Err(DomError::NotFound);
        }
        let kind = self.kind(node);
        match kind {
            // A document or an `Attr` is no child.
            NodeKind::Document | NodeKind::Attr => return Err(DomError::HierarchyRequest),
            NodeKind::Text if parent_kind == NodeKind::Document => {
                return Err(DomError::HierarchyRequest);
            }
            NodeKind::DocumentType if parent_kind != NodeKind::Document => {
                return Err(DomError::HierarchyRequest);
            }
            _ => {}
        }
        if parent_kind != NodeKind::Document {
            return Ok(());
        }
        // An element after a doctype, at most one of each.
        let doctype_after = |child: Option<NodeRef<'gc>>| {
            child.is_some_and(|child| {
                self.kind(child) == NodeKind::DocumentType
                    || self.sibling_of(child, NodeKind::DocumentType, true)
            })
        };
        let element_rule = || {
            if self.has_child_of(parent, NodeKind::Element) || doctype_after(child) {
                Err(DomError::HierarchyRequest)
            } else {
                Ok(())
            }
        };
        match kind {
            NodeKind::DocumentFragment => {
                let elements = self.children_of(node, NodeKind::Element);
                if elements > 1 || self.has_child_of(node, NodeKind::Text) {
                    return Err(DomError::HierarchyRequest);
                }
                if elements == 1 {
                    element_rule()?;
                }
            }
            NodeKind::Element => element_rule()?,
            NodeKind::DocumentType => {
                let element_before = match child {
                    Some(child) => self.sibling_of(child, NodeKind::Element, false),
                    None => self.has_child_of(parent, NodeKind::Element),
                };
                if self.has_child_of(parent, NodeKind::DocumentType) || element_before {
                    return Err(DomError::HierarchyRequest);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// DOM's "pre-insert" (`insertBefore`, and `appendChild` with no
    /// `child`): `node` inserted in `parent` before `child`, once
    /// "ensure pre-insertion validity" holds.
    pub fn pre_insert(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        child: Option<NodeRef<'gc>>,
    ) -> Result<NodeRef<'gc>, DomError> {
        self.ensure_pre_insertion_validity(parent, node, child)?;
        // The reference child is the node itself: insert before its next.
        let child = match child {
            Some(child) if Gc::ptr_eq(child, node) => self.next_sibling(node),
            child => child,
        };
        self.insert(parent, node, child);
        Ok(node)
    }

    /// `pre_insert` of a fragment a parser just made
    /// (`insertAdjacentHTML`'s).
    pub fn pre_insert_new(
        &self,
        parent: NodeRef<'gc>,
        new: NewFragment<'gc>,
        child: Option<NodeRef<'gc>>,
    ) -> Result<(), DomError> {
        self.ensure_pre_insertion_validity(parent, new.node, child)?;
        self.insert_moving(parent, new.node, child, true, new.unregistered);
        Ok(())
    }

    /// `appendChild`: `pre_insert` last.
    pub fn append_child(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
    ) -> Result<NodeRef<'gc>, DomError> {
        self.pre_insert(parent, node, None)
    }

    /// DOM's "replace"'s checks of `child` (of `parent`) replaced by
    /// `node`: "ensure pre-insertion validity"'s, `child` not counted.
    fn ensure_replace_validity(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        child: NodeRef<'gc>,
    ) -> Result<(), DomError> {
        let parent_kind = self.kind(parent);
        if !matches!(
            parent_kind,
            NodeKind::Document | NodeKind::DocumentFragment | NodeKind::Element
        ) || self.is_host_including_inclusive_ancestor(node, parent)
        {
            return Err(DomError::HierarchyRequest);
        }
        if !self.parent(child).is_some_and(|of| Gc::ptr_eq(of, parent)) {
            return Err(DomError::NotFound);
        }
        let kind = self.kind(node);
        match kind {
            // A document or an `Attr` is no child.
            NodeKind::Document | NodeKind::Attr => return Err(DomError::HierarchyRequest),
            NodeKind::Text if parent_kind == NodeKind::Document => {
                return Err(DomError::HierarchyRequest);
            }
            NodeKind::DocumentType if parent_kind != NodeKind::Document => {
                return Err(DomError::HierarchyRequest);
            }
            _ => {}
        }
        if parent_kind != NodeKind::Document {
            return Ok(());
        }
        // Another of `kind` than `child`.
        let other =
            |kind: NodeKind| self.children_of(parent, kind) > usize::from(self.kind(child) == kind);
        let element_fits =
            !other(NodeKind::Element) && !self.sibling_of(child, NodeKind::DocumentType, true);
        let fits = match kind {
            NodeKind::DocumentFragment => {
                if self.has_child_of(node, NodeKind::Text) {
                    return Err(DomError::HierarchyRequest);
                }
                match self.children_of(node, NodeKind::Element) {
                    0 => true,
                    1 => element_fits,
                    _ => false,
                }
            }
            NodeKind::Element => element_fits,
            NodeKind::DocumentType => {
                !other(NodeKind::DocumentType) && !self.sibling_of(child, NodeKind::Element, false)
            }
            _ => true,
        };
        if fits {
            Ok(())
        } else {
            Err(DomError::HierarchyRequest)
        }
    }

    /// DOM's "replace" (`replaceChild`): `child` of `parent` replaced by
    /// `node` (a fragment's children), once the checks hold: one record
    /// of what came and went, `node` leaving its old parent its own.
    pub fn replace_child(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        child: NodeRef<'gc>,
    ) -> Result<NodeRef<'gc>, DomError> {
        self.ensure_replace_validity(parent, node, child)?;
        // Where it goes: around `child`, `node` itself skipped.
        let skip = |at: Option<NodeRef<'gc>>, next: bool| match at {
            Some(at) if Gc::ptr_eq(at, node) => {
                if next {
                    self.next_sibling(at)
                } else {
                    self.previous_sibling(at)
                }
            }
            at => at,
        };
        let reference = skip(self.next_sibling(child), true);
        let previous = skip(self.previous_sibling(child), false);
        let observed = self.observed();
        let nodes = if observed {
            self.as_nodes(node)
        } else {
            Vec::new()
        };
        // Out of its old parent first (its own record), as "adopt" takes it.
        self.remove(node);
        let removed = self.parent(child).is_some();
        if removed {
            self.remove_noting(child, false);
        }
        self.insert_noting(parent, node, reference, false);
        if observed {
            let removed: &[NodeRef<'gc>] = if removed { &[child] } else { &[] };
            self.queue_tree_record(parent, &nodes, removed, previous, reference);
        }
        Ok(child)
    }

    /// `replaceChildren`: `parent`'s children replaced by `node` (DOM's
    /// "replace all"), once "ensure pre-insertion validity" holds.
    pub fn replace_children(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
    ) -> Result<(), DomError> {
        self.ensure_pre_insertion_validity(parent, node, None)?;
        self.replace_all(parent, Some(node));
        Ok(())
    }

    /// DOM's "insert", with no checks (the parser's): `node` taken from
    /// its parent, adopted into `parent`'s node document, and put in
    /// `parent`'s children before `child` (one of them), or last; a
    /// fragment's children instead, in order, the fragment left empty.
    pub fn insert(&self, parent: NodeRef<'gc>, node: NodeRef<'gc>, child: Option<NodeRef<'gc>>) {
        self.insert_noting(parent, node, child, true);
    }

    /// `node`, new (no parent, no shadow tree's, `parent`'s document's),
    /// put last in the children of `parent`, which is in a tree a parser
    /// is making and nothing else has seen: the pointers and the subtree
    /// bloom only (Blink's `ContainerNode::
    /// ParserAppendChildInDocumentFragment`). An insertion's steps wait
    /// for the tree's root to be inserted (`insert`, a `NewFragment`'s
    /// move), which walks the subtree; but what each element caches of
    /// its parent's (its directionality) is worked out here, as later
    /// changes above stop at an element whose own doesn't change.
    pub fn append_new(&self, parent: NodeRef<'gc>, node: NodeRef<'gc>) {
        debug_assert!(
            node.parent.is_null()
                && node.scope.get() & shadow::IN_SHADOW_TREE == 0
                && Gc::ptr_eq(self.document_of(node), self.document_of(parent)),
            "a new node of the parent's document"
        );
        debug_assert!(
            !self.is_connected(parent) && parent.scope.get() & CHILDREN_HOOKS == 0,
            "a parent in a tree being made, with no steps for its children"
        );
        let last = self.last_child(parent);
        node.parent.set(self.gc, Some(parent));
        match last {
            Some(last) => {
                node.previous_sibling.set(self.gc, Some(last));
                last.next_sibling.set(self.gc, Some(node));
            }
            None => parent.first_child.set(self.gc, Some(node)),
        }
        // The ring: the first child's previous is the last, `node` now.
        let first = parent.first_child.get(self.gc).expect("`node` at least");
        first.previous_sibling.set(self.gc, Some(node));
        let bloom = node.bloom.get();
        if bloom != 0 {
            self.add_to_bloom(parent, bloom);
        }
        self.directionality_inserted(parent, node);
    }

    /// `new` as an ordinary fragment (one handed to script:
    /// `createContextualFragment`'s): the steps of the insertion of each
    /// of its children run, if they haven't (Blink's `ContainerNode::
    /// ParserFinishedBuildingDocumentFragment`).
    pub fn finish_new_fragment(&self, new: NewFragment<'gc>) -> NodeRef<'gc> {
        if new.unregistered {
            let mut previous = None;
            let mut at = self.first_child(new.node);
            while let Some(child) = at {
                at = self.next_sibling(child);
                self.inserted(new.node, child, previous, at);
                previous = Some(child);
            }
        }
        new.node
    }

    /// `insert`, its record at `parent` queued if `note` (else the
    /// caller's: DOM's "suppress observers flag").
    fn insert_noting(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        child: Option<NodeRef<'gc>>,
        note: bool,
    ) {
        self.insert_moving(parent, node, child, note, false);
    }

    /// `insert_noting`; `node` a fragment whose children have had none of
    /// an insertion's steps run, if `unregistered` (a `NewFragment`'s):
    /// they are taken out of it with no removal's steps (Blink's
    /// `ContainerNode::ParserTakeAllChildrenFrom`'s part in
    /// `ReplaceChildrenWithFragment`: nothing knows them to forget them).
    fn insert_moving(
        &self,
        parent: NodeRef<'gc>,
        node: NodeRef<'gc>,
        child: Option<NodeRef<'gc>>,
        note: bool,
        unregistered: bool,
    ) {
        let observed = self.observed();
        if self.kind(node) == NodeKind::DocumentFragment {
            let (nodes, previous) = if observed {
                (self.children(node), self.previous_of(parent, child))
            } else {
                (Vec::new(), None)
            };
            let scope = self.shadow_scope(parent);
            // Unregistered children leave the fragment all at once: it is
            // empty from here, and each is unlinked as its turn comes.
            let mut taken = None;
            if unregistered {
                taken = node.first_child.get(self.gc);
                node.first_child.set(self.gc, None);
            }
            loop {
                let first = if unregistered {
                    let Some(first) = taken else { break };
                    taken = self.unlink_taken(first);
                    first
                } else {
                    let Some(first) = self.first_child(node) else {
                        break;
                    };
                    self.remove_noting(first, false);
                    first
                };
                self.adopt(first, self.document_of(parent));
                self.set_shadow_scope(first, scope);
                if let Some(child) = child
                    && self.has_seen_live()
                {
                    self.live_ranges_inserting(parent, child);
                }
                self.link(parent, first, child);
                if parent.scope.get() & CHILDREN_HOOKS != 0 {
                    self.children_changed(parent, first, true);
                }
            }
            if observed {
                self.queue_tree_record(node, &[], &nodes, None, None);
                if note {
                    self.queue_tree_record(parent, &nodes, &[], previous, child);
                }
            }
            return;
        }
        self.remove(node);
        self.adopt(node, self.document_of(parent));
        self.set_shadow_scope(node, self.shadow_scope(parent));
        let previous = if observed {
            self.previous_of(parent, child)
        } else {
            None
        };
        if let Some(child) = child
            && self.has_seen_live()
        {
            self.live_ranges_inserting(parent, child);
        }
        self.link(parent, node, child);
        if parent.scope.get() & CHILDREN_HOOKS != 0 {
            self.children_changed(parent, node, true);
        }
        if observed && note {
            self.queue_tree_record(parent, &[node], &[], previous, child);
        }
    }

    /// `node`, one of the children taken from a fragment whose children
    /// had no step of an insertion run (`insert_moving`), with no parent
    /// and no siblings now: the pointers only, as `append_new` wrote
    /// them. The child that was after it.
    fn unlink_taken(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let next = node.next_sibling.get(self.gc);
        node.parent.set(self.gc, None);
        node.previous_sibling.set(self.gc, None);
        node.next_sibling.set(self.gc, None);
        next
    }

    /// What will be before a node put in `parent`'s children before
    /// `child` (last for none).
    fn previous_of(
        &self,
        parent: NodeRef<'gc>,
        child: Option<NodeRef<'gc>>,
    ) -> Option<NodeRef<'gc>> {
        match child {
            Some(child) => self.previous_sibling(child),
            None => self.last_child(parent),
        }
    }

    /// `node`'s children, in order.
    pub(crate) fn children(&self, node: NodeRef<'gc>) -> Vec<NodeRef<'gc>> {
        let mut children = Vec::new();
        let mut at = self.first_child(node);
        while let Some(child) = at {
            children.push(child);
            at = self.next_sibling(child);
        }
        children
    }

    /// DOM's "pre-remove" (`removeChild`): `child` removed from `parent`,
    /// whose child it must be.
    pub fn pre_remove(
        &self,
        parent: NodeRef<'gc>,
        child: NodeRef<'gc>,
    ) -> Result<NodeRef<'gc>, DomError> {
        if !self.parent(child).is_some_and(|of| Gc::ptr_eq(of, parent)) {
            return Err(DomError::NotFound);
        }
        self.remove(child);
        Ok(child)
    }

    /// DOM's "remove", with no checks: `node` taken out of its parent's
    /// children, if it has a parent.
    pub fn remove(&self, node: NodeRef<'gc>) {
        self.remove_noting(node, true);
    }

    /// `remove`, its record queued if `note` (DOM's "suppress observers
    /// flag" unset); the transient registrations made either way.
    fn remove_noting(&self, node: NodeRef<'gc>, note: bool) {
        let Some(parent) = self.parent(node) else {
            return;
        };
        let previous = self.previous_sibling(node);
        let next = self.next_sibling(node);
        if self.observed() {
            self.add_transient_registrations(parent, node);
            if note {
                self.queue_tree_record(parent, &[], &[node], previous, next);
            }
        }
        if self.has_seen_live() {
            self.live_removing(parent, node);
        }
        // Its link round the ring: the last child if it is the first, its
        // previous sibling (the new last) if it is the last.
        let ring = node.previous_sibling.get(self.gc);
        match previous {
            Some(previous) => previous.next_sibling.set(self.gc, next),
            None => parent.first_child.set(self.gc, next),
        }
        if let Some(next) = next {
            next.previous_sibling.set(self.gc, previous);
        }
        // The ring: a new first or last child, its first's previous the last.
        if (previous.is_none() || next.is_none())
            && let Some(first) = parent.first_child.get(self.gc)
        {
            first.previous_sibling.set(self.gc, ring);
        }
        let user_action_parent =
            (node.flags.get() & (style::HOVERED | style::ACTIVE | style::FOCUS_CHAIN) != 0)
                .then(|| self.flat_tree_parent(node))
                .flatten();
        node.parent.set(self.gc, None);
        node.previous_sibling.set(self.gc, None);
        node.next_sibling.set(self.gc, None);
        self.removed(parent, node, previous, next, user_action_parent);
        // Out of a shadow tree: into its document's.
        self.set_shadow_scope(node, None);
        if parent.scope.get() & CHILDREN_HOOKS != 0 {
            self.children_changed(parent, node, false);
        }
    }

    /// `parent`'s children changed (`node` came, `inserted`, or went), and
    /// `parent` has `CHILDREN_HOOKS`: its `childNodes`' cache cleared, the
    /// slot steps (`slot`), a textarea's value (`text_control`).
    #[cold]
    fn children_changed(&self, parent: NodeRef<'gc>, node: NodeRef<'gc>, inserted: bool) {
        if parent.scope.get() & lists::HAS_CHILD_LIST != 0 {
            self.child_list_changed(parent);
        }
        if parent.scope.get() & slot::SLOT_SCOPES != 0 {
            if inserted {
                self.slots_inserted(parent, node);
            } else {
                self.slots_removed(parent, node);
            }
        }
        if parent.scope.get() & text_control::TEXTAREA_CHILDREN != 0 {
            self.textarea_children_changed(parent);
        }
    }

    /// DOM's "host-including inclusive ancestor": up the tree, and from a
    /// fragment with a host (a shadow root, a template's contents) on to
    /// it.
    fn is_host_including_inclusive_ancestor(
        &self,
        ancestor: NodeRef<'gc>,
        node: NodeRef<'gc>,
    ) -> bool {
        let mut at = node;
        loop {
            if Gc::ptr_eq(at, ancestor) {
                return true;
            }
            match self.parent(at) {
                Some(parent) => at = parent,
                // On through the host only at a fragment: out of the way
                // of the walk (a read of its kind at the root).
                None if self.kind(at) == NodeKind::DocumentFragment => {
                    match self.fragment_host(at) {
                        Some(host) => at = host,
                        None => return false,
                    }
                }
                None => return false,
            }
        }
    }

    /// `root`'s shadow or template host, if it is a fragment with one.
    #[cold]
    #[inline(never)]
    fn fragment_host(&self, root: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.shadow_host(root)
            .or_else(|| self.template_content_host(root))
    }

    /// `adoptNode`'s: `node` taken out of its parent, and DOM's "adopt"
    /// into `document` (the caller checks it isn't a document or a shadow
    /// root).
    pub fn adopt_node(&self, node: NodeRef<'gc>, document: NodeRef<'gc>) {
        self.remove(node);
        self.adopt(node, document);
    }

    /// DOM's "adopt": `node` and its descendants moved to `document`, if
    /// they are of another; a template's contents to its template document
    /// (HTML's template adopting steps).
    fn adopt(&self, node: NodeRef<'gc>, document: NodeRef<'gc>) {
        let old = self.document_of(node);
        if Gc::ptr_eq(old, document) {
            return;
        }
        self.adopt_tree(node, old, document);
        // A collection rooted in the tree matches by its document's kind
        // and mode: its list is of the old one's.
        self.collections_children_changed();
        if self.has_seen_live() {
            self.live_adopted(old, document);
        }
    }

    /// `adopt`'s walk of `root`'s tree: the shadow trees of its hosts and
    /// template contents too, iteratively so deeply nested trees cannot
    /// overflow the call stack. Shadow-tree nodes keep their shadow root as
    /// their owner (their document is the shadow root's); each custom element
    /// gets its `adoptedCallback`.
    fn adopt_tree(&self, root: NodeRef<'gc>, old: NodeRef<'gc>, document: NodeRef<'gc>) {
        enum Finish<'gc> {
            Root,
            Template {
                old: NodeRef<'gc>,
                document: NodeRef<'gc>,
            },
            Shadow {
                shadow: NodeRef<'gc>,
                old: NodeRef<'gc>,
                document: NodeRef<'gc>,
            },
        }
        struct Frame<'gc> {
            root: NodeRef<'gc>,
            at: NodeRef<'gc>,
            old: NodeRef<'gc>,
            document: NodeRef<'gc>,
            after_template: bool,
            after_shadow: bool,
            finish: Finish<'gc>,
        }

        let mut frame = Frame {
            root,
            at: root,
            old,
            document,
            after_template: false,
            after_shadow: false,
            finish: Finish::Root,
        };
        let mut stack: Vec<Frame<'gc>> = Vec::new();
        loop {
            if !frame.after_template && !frame.after_shadow {
                let at = frame.at;
                if at.scope.get() & shadow::IN_SHADOW_TREE == 0 {
                    at.owner.set(self.gc, Some(frame.document));
                }
                if self.is_custom_element(at) {
                    self.enqueue_callback_reaction(
                        at,
                        CallbackArgs::Adopted(frame.old, frame.document),
                    );
                }
                self.adopt_attr_nodes(at, frame.document);
                self.image_adopted(at);
                self.media_adopted(at);
                self.link_adopted(at);
                if let Some(content) = self.template_content(at) {
                    let tpl_old = self.document_of(content);
                    let tpl_doc = self.template_document(frame.document);
                    if !Gc::ptr_eq(tpl_old, tpl_doc) {
                        frame.after_template = true;
                        stack.push(frame);
                        frame = Frame {
                            root: content,
                            at: content,
                            old: tpl_old,
                            document: tpl_doc,
                            after_template: false,
                            after_shadow: false,
                            finish: Finish::Template {
                                old: tpl_old,
                                document: tpl_doc,
                            },
                        };
                        continue;
                    }
                }
            }
            if !frame.after_shadow
                && let Some(shadow) = self.shadow_root(frame.at)
            {
                let (old, document) = (frame.old, frame.document);
                frame.after_shadow = true;
                stack.push(frame);
                frame = Frame {
                    root: shadow,
                    at: shadow,
                    old,
                    document,
                    after_template: false,
                    after_shadow: false,
                    finish: Finish::Shadow {
                        shadow,
                        old,
                        document,
                    },
                };
                continue;
            }
            if let Some(next) = self.next_in_subtree(frame.at, frame.root) {
                frame.at = next;
                frame.after_template = false;
                frame.after_shadow = false;
                continue;
            }
            match frame.finish {
                Finish::Root => return,
                Finish::Template { old, document } => {
                    self.collections_children_changed();
                    if self.has_seen_live() {
                        self.live_adopted(old, document);
                    }
                }
                Finish::Shadow {
                    shadow,
                    old,
                    document,
                } => {
                    // In its new document by now.
                    self.shadow_root_adopted(shadow, old, document);
                }
            }
            frame = stack.pop().expect("sub-frame has parent frame");
        }
    }

    /// The node after `current` in tree order within `root`'s inclusive subtree.
    #[inline]
    fn next_in_subtree(&self, current: NodeRef<'gc>, root: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        // Down, else across, else up and across, never past `root`.
        self.first_child(current).or_else(|| {
            let mut up = Some(current);
            while let Some(from) = up.filter(|from| !Gc::ptr_eq(*from, root)) {
                if let Some(next) = self.next_sibling(from) {
                    return Some(next);
                }
                up = self.parent(from);
            }
            None
        })
    }

    /// `f` of `root` and its descendants, in tree order.
    fn for_each_inclusive_descendant(&self, root: NodeRef<'gc>, mut f: impl FnMut(NodeRef<'gc>)) {
        let mut at = Some(root);
        while let Some(current) = at {
            f(current);
            at = self.next_in_subtree(current, root);
        }
    }

    /// Puts `node`, with no parent, in `parent`'s children before `child`
    /// (one of them), or last. The caller runs `children_changed` (a
    /// clone's copies, new, have none of its bits).
    fn link(&self, parent: NodeRef<'gc>, node: NodeRef<'gc>, child: Option<NodeRef<'gc>>) {
        debug_assert!(
            node.parent.is_null() && node.previous_sibling.is_null() && node.next_sibling.is_null(),
            "a node is out of its tree before it is put in another"
        );
        // `child`'s link round the ring is the last child if it is the
        // first: no read of the first child for that.
        let (previous, last) = match child {
            Some(child) => {
                let ring = child.previous_sibling.get(self.gc);
                (
                    ring.filter(|previous| !previous.next_sibling.is_null()),
                    ring,
                )
            }
            None => {
                let last = self.last_child(parent);
                (last, last)
            }
        };
        node.parent.set(self.gc, Some(parent));
        node.previous_sibling.set(self.gc, previous);
        node.next_sibling.set(self.gc, child);
        match previous {
            Some(previous) => previous.next_sibling.set(self.gc, Some(node)),
            None => parent.first_child.set(self.gc, Some(node)),
        }
        if let Some(child) = child {
            child.previous_sibling.set(self.gc, Some(node));
        }
        // Its subtree's attribute names and classes are its new ancestors'.
        let bloom = node.bloom.get();
        if bloom != 0 {
            self.add_to_bloom(parent, bloom);
        }
        // The ring: a new first or last child, its first's previous the last.
        if previous.is_none() || child.is_none() {
            let first = parent.first_child.get(self.gc).expect("`node` at least");
            let last = if child.is_none() { Some(node) } else { last };
            first.previous_sibling.set(self.gc, last);
        }
        self.inserted(parent, node, previous, child);
    }

    /// `element`'s attributes where they are, in order, as they are stored
    /// (a `style` attribute CSSOM changed not written yet:
    /// `synchronize_attributes`).
    #[inline]
    fn stored_attributes(
        &self,
        element: NodeRef<'gc>,
    ) -> impl Iterator<Item = &'gc Attribute> + use<'gc> {
        let slots: &'gc [OnceCell<Attribute>] = match element.attributes.get(self.gc) {
            Some(list) => AttributeSlots::of(list).slots,
            None => &[],
        };
        // The filled slots are the first ones.
        slots.iter().map_while(OnceCell::get)
    }

    /// `element`'s attribute at `index` of `stored_attributes`, where it is.
    #[inline]
    fn stored_attribute(&self, element: NodeRef<'gc>, index: usize) -> Option<&'gc Attribute> {
        let list = element.attributes.get(self.gc)?;
        // A slot past the last attribute is empty.
        AttributeSlots::of(list).slots.get(index)?.get()
    }

    /// A list of `attributes` for `element`, with `capacity` slots at the
    /// least (no fewer than there are attributes): in itself if a list has
    /// that many, outside the heap if not.
    fn new_attribute_list(
        &self,
        element: NodeRef<'gc>,
        capacity: usize,
        attributes: impl Iterator<Item = Attribute>,
    ) -> Gc<'gc, Erased> {
        if cfg!(debug_assertions) {
            // A count for tests: wrapping would only miscount.
            ATTRIBUTE_LISTS.set(ATTRIBUTE_LISTS.get().wrapping_add(1));
        }
        let mut attributes = attributes;
        if let Some(list) = short_attribute_list(self.gc, element, capacity, &mut attributes) {
            return list;
        }
        let mut slots: Vec<OnceCell<Attribute>> = Vec::with_capacity(capacity);
        slots.extend(attributes.map(OnceCell::from));
        let len = slots.len();
        slots.resize_with(capacity.max(len), OnceCell::new);
        self.gc
            .alloc_beside(
                element,
                &sites::ATTRIBUTE,
                LongAttributeListInit {
                    len: Cell::new(len),
                    slots: LocalExternal::new(slots.into_boxed_slice()),
                },
            )
            .erase()
    }

    /// An attribute `name` of `value` last of `element`'s, with no notice:
    /// in its list's next slot, or with none left in a new list of twice
    /// the slots (two at the least), its attributes copied.
    fn push_attribute(&self, element: NodeRef<'gc>, name: QualifiedName, value: DomString) {
        let attribute = Attribute::new(name, value);
        let Some(list) = element.attributes.get(self.gc) else {
            let list = self.new_attribute_list(element, 2, std::iter::once(attribute));
            element.attributes.set(self.gc, Some(list));
            return;
        };
        let list = AttributeSlots::of(list);
        let (len, slots) = (list.len.get(), list.slots);
        if let Some(slot) = slots.get(len) {
            let filled = slot.set(attribute);
            debug_assert!(filled.is_ok(), "a slot past the list's length is free");
            list.len.set(len.saturating_add(1));
            return;
        }
        let copies = self.stored_attributes(element).map(Attribute::copy);
        let longer = self.new_attribute_list(
            element,
            slots.len().saturating_mul(2).max(2),
            copies.chain(std::iter::once(attribute)),
        );
        element.attributes.set(self.gc, Some(longer));
    }

    /// `element.attributes.length`: none for another kind.
    pub fn attribute_count(&self, element: NodeRef<'gc>) -> usize {
        self.synchronize_attributes(element);
        element
            .attributes
            .get(self.gc)
            .map_or(0, |attributes| AttributeSlots::of(attributes).len.get())
    }

    /// The attribute at `index` in `element`'s list, in the order they were
    /// added.
    pub fn attribute_at(&self, element: NodeRef<'gc>, index: usize) -> Option<AttributeData> {
        self.synchronize_attributes(element);
        let attribute = self.stored_attribute(element, index)?;
        Some(AttributeData {
            name: attribute.qualified_name().ids(),
            value: attribute.value.borrow().clone(),
        })
    }

    /// The name of the attribute at `index` (`attribute_at`'s), as one
    /// number: what style compares, with no string.
    pub fn attribute_name_at(&self, element: NodeRef<'gc>, index: usize) -> Option<QualifiedName> {
        self.synchronize_attributes(element);
        let attribute = self.stored_attribute(element, index)?;
        Some(attribute.qualified_name())
    }

    /// The value of the attribute at `index`, where it is (no clone).
    pub fn attribute_value_at(&self, element: NodeRef<'gc>, index: usize) -> Option<StrRef<'gc>> {
        self.synchronize_attributes(element);
        let attribute = self.stored_attribute(element, index)?;
        Some(StrRef(&attribute.value))
    }

    /// Visits the local name of every attribute on `element` without forcing
    /// `style` attribute serialization when CSSOM modified inline style
    /// (also visits `names::local::STYLE` whenever `STYLE_ATTRIBUTE_DIRTY` is
    /// set). For matching/bloom summaries that only inspect attribute names.
    #[inline]
    pub fn for_each_attribute_local(&self, element: NodeRef<'gc>, mut f: impl FnMut(NameId)) {
        for attribute in self.stored_attributes(element) {
            f(attribute.qualified_name().local());
        }
        if element.flags.get() & style::STYLE_ATTRIBUTE_DIRTY != 0 {
            f(names::local::STYLE);
        }
    }

    /// Iterates `element`'s attributes in a single pass yielding `(QualifiedName, StrRef)`
    /// without synchronizing a dirty `style` attribute unless `sync_style` is `true`
    /// (for style flattening when no stylesheet matches `[style]`).
    pub fn for_each_attribute_raw(
        &self,
        element: NodeRef<'gc>,
        sync_style: bool,
        mut f: impl FnMut(QualifiedName, StrRef<'gc>),
    ) {
        if sync_style {
            self.synchronize_attributes(element);
        }
        for attribute in self.stored_attributes(element) {
            f(attribute.qualified_name(), StrRef(&attribute.value));
        }
    }

    /// Whether `element` currently has any stored attributes or a dirty deferred
    /// `style` attribute, without serializing a dirty `style` attribute.
    #[inline]
    pub fn has_any_attribute_fast(&self, element: NodeRef<'gc>) -> bool {
        element.flags.get() & style::STYLE_ATTRIBUTE_DIRTY != 0
            || element
                .attributes
                .get(self.gc)
                .is_some_and(|attributes| AttributeSlots::of(attributes).len.get() != 0)
    }

    /// `element`'s attributes as they are: its `style` attribute written
    /// from its declarations if CSSOM changed them (one bit looked at).
    #[inline]
    fn synchronize_attributes(&self, element: NodeRef<'gc>) {
        if element.flags.get() & style::STYLE_ATTRIBUTE_DIRTY != 0 {
            self.synchronize_style_attribute(element);
        }
    }

    /// `element`'s attribute `name` set to `value` (added if it has none),
    /// with no notice and no synchronizing: a lazily written attribute's
    /// (`style`).
    pub(crate) fn write_attribute_quietly(
        &self,
        element: NodeRef<'gc>,
        name: QualifiedName,
        value: &str,
    ) {
        let value = string::intern_value(value);
        match self
            .stored_attributes(element)
            .find(|attribute| attribute.qualified_name() == name)
        {
            Some(attribute) => {
                attribute.value.replace(value);
            }
            None => self.push_attribute(element, name, value),
        }
    }

    /// The index of the first of `element`'s attributes `matches` takes,
    /// and the attribute where it is.
    fn find_attribute(
        &self,
        element: NodeRef<'gc>,
        mut matches: impl FnMut(&Attribute) -> bool,
    ) -> Option<(usize, &'gc Attribute)> {
        self.synchronize_attributes(element);
        self.stored_attributes(element)
            .enumerate()
            .find(|(_, attribute)| matches(attribute))
    }

    /// The attribute in `namespace` (none for the null namespace) named
    /// `local`.
    fn attribute_ns(
        &self,
        element: NodeRef<'gc>,
        namespace: Option<&str>,
        local: &str,
    ) -> Option<(usize, &'gc Attribute)> {
        // An empty namespace is none, `names::NONE`, as in `intern_name`.
        let (namespace, local) = (names::find(namespace.unwrap_or(""))?, names::find(local)?);
        self.find_attribute(element, |attribute| {
            attribute.qualified_name().is(namespace, local)
        })
    }

    /// The first attribute whose qualified name is `qualified` (DOM's "get
    /// an attribute by name", the name already lowercased if need be).
    fn attribute_by_name(
        &self,
        element: NodeRef<'gc>,
        qualified: &str,
    ) -> Option<(usize, &'gc Attribute)> {
        // Every attribute's name is interned: one the table doesn't have is
        // no attribute's, and the rest compare as numbers. Split at a colon
        // only for an attribute with a prefix (rare).
        let whole = names::find(qualified);
        self.find_attribute(element, |attribute| {
            let name = attribute.qualified_name().ids();
            match name.prefix {
                names::NONE => Some(name.local) == whole,
                prefix => qualified.split_once(':').is_some_and(|(p, l)| {
                    names::find(p) == Some(prefix) && names::find(l) == Some(name.local)
                }),
            }
        })
    }

    /// `attribute_by_name` of the name numbered `local`, one with no colon
    /// (and lowercased already, if need be): the first attribute with no
    /// prefix and that local name. No text is read.
    #[inline]
    fn attribute_by_number(
        &self,
        element: NodeRef<'gc>,
        local: NameId,
    ) -> Option<(usize, &'gc Attribute)> {
        self.find_attribute(element, |attribute| {
            let name = attribute.qualified_name().ids();
            name.prefix == names::NONE && name.local == local
        })
    }

    /// `attribute_value` of the name numbered `local`, one with no colon.
    #[inline]
    pub fn attribute_value_numbered(
        &self,
        element: NodeRef<'gc>,
        local: NameId,
    ) -> Option<StrRef<'gc>> {
        self.attribute_by_number(element, local)
            .map(|(_, attribute)| StrRef(&attribute.value))
    }

    /// `set_attribute` of the name numbered `local`, one with no colon.
    ///
    /// # Panics
    ///
    /// If `element` isn't an element.
    pub fn set_attribute_numbered(&self, element: NodeRef<'gc>, local: NameId, value: &str) {
        if let Some((_, attribute)) = self.attribute_by_number(element, local) {
            self.change_attribute(element, attribute, value);
            return;
        }
        let name = NameIds {
            namespace: names::NONE,
            prefix: names::NONE,
            local,
        };
        self.append_attribute(element, name, value);
    }

    /// `remove_attribute` of the name numbered `local`, one with no colon.
    pub fn remove_attribute_numbered(
        &self,
        element: NodeRef<'gc>,
        local: NameId,
    ) -> Option<DomString> {
        let (index, _) = self.attribute_by_number(element, local)?;
        Some(self.remove_attribute_at(element, index))
    }

    /// `getAttributeNS`: the value of the attribute in `namespace` (none or
    /// empty for the null namespace) named `local`.
    pub fn get_attribute_ns(
        &self,
        element: NodeRef<'gc>,
        namespace: Option<&str>,
        local: &str,
    ) -> Option<DomString> {
        self.attribute_value_ns(element, namespace, local)
            .map(|value| value.to_owned())
    }

    /// `get_attribute_ns`'s value where it is.
    pub fn attribute_value_ns(
        &self,
        element: NodeRef<'gc>,
        namespace: Option<&str>,
        local: &str,
    ) -> Option<StrRef<'gc>> {
        self.attribute_ns(element, namespace, local)
            .map(|(_, attribute)| StrRef(&attribute.value))
    }

    /// `attribute_value_ns` of an attribute in no namespace whose local
    /// name is the table's own `local` (`names::ID`, `names::CLASS`): no
    /// look in the table.
    pub fn attribute_value_by_id(
        &self,
        element: NodeRef<'gc>,
        local: NameId,
    ) -> Option<StrRef<'gc>> {
        if local == names::ID && element.flags.get() & style::HAS_ID == 0 {
            debug_assert!(
                self.find_attribute(element, |attribute| {
                    attribute.qualified_name().is(names::NONE, local)
                })
                .is_none(),
                "element with an `id` attribute must have HAS_ID set"
            );
            return None;
        }
        self.find_attribute(element, |attribute| {
            attribute.qualified_name().is(names::NONE, local)
        })
        .map(|(_, attribute)| StrRef(&attribute.value))
    }

    /// `getAttribute`: the value of the first attribute whose qualified name
    /// is `qualified` (lowercased first by the caller in an HTML document).
    pub fn get_attribute(&self, element: NodeRef<'gc>, qualified: &str) -> Option<DomString> {
        self.attribute_value(element, qualified)
            .map(|value| value.to_owned())
    }

    /// `get_attribute`'s value where it is.
    pub fn attribute_value(&self, element: NodeRef<'gc>, qualified: &str) -> Option<StrRef<'gc>> {
        self.attribute_by_name(element, qualified)
            .map(|(_, attribute)| StrRef(&attribute.value))
    }

    /// DOM's "set an attribute value": the attribute in `name`'s namespace
    /// with its local name gets `value`, its prefix unchanged; if there is
    /// none, one is appended with `name`.
    ///
    /// # Panics
    ///
    /// If `element` isn't an element.
    pub fn set_attribute_ns(&self, element: NodeRef<'gc>, name: QualName<'_>, value: &str) {
        if let Some((_, attribute)) = self.attribute_ns(element, name.namespace, name.local) {
            self.change_attribute(element, attribute, value);
            return;
        }
        let name = self.intern_name(name);
        self.append_attribute(element, name, value);
    }

    /// `setAttribute`: the first attribute whose qualified name is
    /// `qualified` (lowercased first by the caller in an HTML document) gets
    /// `value`; if there is none, one with that local name and no namespace
    /// or prefix is appended.
    ///
    /// # Panics
    ///
    /// If `element` isn't an element.
    pub fn set_attribute(&self, element: NodeRef<'gc>, qualified: &str, value: &str) {
        if let Some((_, attribute)) = self.attribute_by_name(element, qualified) {
            self.change_attribute(element, attribute, value);
            return;
        }
        let name = self.intern_name(QualName::local(qualified));
        self.append_attribute(element, name, value);
    }

    fn change_attribute(&self, element: NodeRef<'gc>, attribute: &'gc Attribute, value: &str) {
        let old = attribute.value.replace(string::intern_value(value));
        self.attribute_changed(
            element,
            attribute.qualified_name(),
            Some(&old.to_str()),
            Some(value),
        );
    }

    /// DOM's "append an attribute": one named `name` of `value`, last of
    /// `element`'s.
    fn append_attribute(&self, element: NodeRef<'gc>, name: NameIds, value: &str) {
        self.append_attribute_value(
            element,
            QualifiedName::new(name),
            string::intern_value(value),
        );
    }

    /// `append_attribute` of a value that is a string of the DOM's already.
    fn append_attribute_value(&self, element: NodeRef<'gc>, name: QualifiedName, value: DomString) {
        assert_eq!(
            self.kind(element),
            NodeKind::Element,
            "only an element has attributes"
        );
        self.push_attribute(element, name, value.clone());
        self.attribute_added(element, name);
        self.attribute_changed(element, name, None, Some(&value.to_str()));
    }

    /// `removeAttributeNS`: the attribute in `namespace` named `local`
    /// removed; its value, if there was one.
    pub fn remove_attribute_ns(
        &self,
        element: NodeRef<'gc>,
        namespace: Option<&str>,
        local: &str,
    ) -> Option<DomString> {
        let (index, _) = self.attribute_ns(element, namespace, local)?;
        Some(self.remove_attribute_at(element, index))
    }

    /// `removeAttribute`: the first attribute whose qualified name is
    /// `qualified` removed; its value, if there was one.
    pub fn remove_attribute(&self, element: NodeRef<'gc>, qualified: &str) -> Option<DomString> {
        let (index, _) = self.attribute_by_name(element, qualified)?;
        Some(self.remove_attribute_at(element, index))
    }

    fn remove_attribute_at(&self, element: NodeRef<'gc>, index: usize) -> DomString {
        let list = element.attributes.get(self.gc).expect("its attributes");
        let removed = self
            .stored_attribute(element, index)
            .expect("one of its attributes");
        let name = removed.qualified_name();
        let value = removed.value.borrow().clone();
        // A new list without it, with as many slots (one put back fills
        // one): the list it is in stays as it is, for what borrowed a
        // value of it.
        let rest = self
            .stored_attributes(element)
            .enumerate()
            .filter(|&(at, _)| at != index)
            .map(|(_, attribute)| attribute.copy());
        let list = AttributeSlots::of(list);
        let shorter =
            (list.len.get() > 1).then(|| self.new_attribute_list(element, list.slots.len(), rest));
        element.attributes.set(self.gc, shorter);
        self.detach_attr_node(element, name, &value);
        self.attribute_changed(element, name, Some(&value.to_str()), None);
        value
    }

    /// A character data node's data (a text's, a comment's, a processing
    /// instruction's); none for another kind.
    pub fn data(&self, node: NodeRef<'gc>) -> Option<DomString> {
        self.text_data(node).map(|data| data.to_owned())
    }

    /// `data` where it is.
    pub fn text_data(&self, node: NodeRef<'gc>) -> Option<StrRef<'gc>> {
        let data = node.data.get(self.gc)?.downcast::<CharacterData>()?;
        Some(StrRef(data.into_ref().data.get()))
    }

    fn character_data_of(&self, node: NodeRef<'gc>) -> Gc<'gc, CharacterData> {
        node.data
            .get(self.gc)
            .and_then(|data| data.downcast::<CharacterData>())
            .expect("a character data node's data")
    }

    /// A character data node's data replaced by `data`.
    ///
    /// # Panics
    ///
    /// If `node` isn't a character data node.
    pub fn set_data(&self, node: NodeRef<'gc>, data: &str) {
        if self.observed() {
            let old = self
                .character_data_of(node)
                .data
                .get()
                .borrow()
                .to_str()
                .into_owned();
            self.queue_character_data_record(node, &old);
        }
        if self.has_seen_live() {
            // DOM's "replace data" of all of it.
            let old = self.character_data_of(node).data.get().borrow().utf16_len();
            self.live_ranges_data_replaced(node, 0, utf16_u32(old), utf16_u32(utf16_len(data)));
        }
        let was_empty = self.character_data_of(node).data.get().borrow().is_empty();
        *self.character_data_of(node).data.get().borrow_mut() = DomString::new(data);
        self.data_changed(node, was_empty != data.is_empty());
    }

    /// DOM's "replace data": `count` UTF-16 code units of a character data
    /// node's data from `offset` (fewer at its end) replaced by `data`, its
    /// record queued (`DomString::utf16_splice`: half a surrogate pair
    /// left at an edge becomes U+FFFD).
    ///
    /// # Panics
    ///
    /// If `node` isn't a character data node.
    pub fn replace_data(&self, node: NodeRef<'gc>, offset: usize, count: usize, data: &str) {
        let old = self.character_data_of(node).data.get().borrow().clone();
        if self.observed() {
            self.queue_character_data_record(node, &old.to_str());
        }
        if self.has_seen_live() {
            // A `count` past the end needs no clamping here: no point is
            // past the length.
            self.live_ranges_data_replaced(
                node,
                utf16_u32(offset),
                utf16_u32(count),
                utf16_u32(utf16_len(data)),
            );
        }
        let was_empty = old.is_empty();
        let new = old.utf16_splice(offset, count, data);
        let is_empty = new.is_empty();
        *self.character_data_of(node).data.get().borrow_mut() = DomString::from(new);
        self.data_changed(node, was_empty != is_empty);
    }

    /// `more` appended to a character data node's data (the parser's text
    /// that continues a text node).
    ///
    /// # Panics
    ///
    /// If `node` isn't a character data node.
    pub fn append_data(&self, node: NodeRef<'gc>, more: &str) {
        let data = self.character_data_of(node);
        let mut data = data.data.get().borrow_mut();
        let was_empty = data.is_empty();
        let joined = format!("{}{more}", data.to_str());
        let is_empty = joined.is_empty();
        *data = DomString::from(joined);
        drop(data);
        self.data_changed(node, was_empty != is_empty);
    }

    /// `textContent`'s getter: a character data node's data; an element's
    /// or a fragment's descendant texts' joined; none for a document or a
    /// doctype.
    pub fn text_content(&self, node: NodeRef<'gc>) -> Option<DomString> {
        match self.kind(node) {
            NodeKind::Document | NodeKind::DocumentType => None,
            NodeKind::Text | NodeKind::Comment | NodeKind::ProcessingInstruction => self.data(node),
            NodeKind::Attr => Some(self.attr_value_string(node)),
            NodeKind::Element | NodeKind::DocumentFragment => {
                let mut joined = String::new();
                self.for_each_inclusive_descendant(node, |at| {
                    if self.kind(at) == NodeKind::Text
                        && let Some(data) = self.text_data(at)
                    {
                        joined.push_str(&data.borrow().to_str());
                    }
                });
                Some(DomString::from(joined))
            }
        }
    }

    /// `textContent`'s setter: a character data node's data; an element's
    /// or a fragment's children replaced by a text of `value` (none if it
    /// is empty); nothing for a document or a doctype.
    pub fn set_text_content(&self, node: NodeRef<'gc>, value: &str) {
        match self.kind(node) {
            NodeKind::Document | NodeKind::DocumentType => {}
            NodeKind::Text | NodeKind::Comment | NodeKind::ProcessingInstruction => {
                self.set_data(node, value);
            }
            NodeKind::Attr => self.set_attr_value(node, value),
            NodeKind::Element | NodeKind::DocumentFragment => {
                if self.observed() {
                    // DOM's "replace all": one record.
                    let text = (!value.is_empty()).then(|| self.create_text(node, value));
                    self.replace_all(node, text);
                    return;
                }
                // A select's options' steps wait for the end, as `replace_all`'s.
                let options = self.options_replacing(node);
                while let Some(child) = self.first_child(node) {
                    self.remove(child);
                }
                if options {
                    self.options_replaced(node);
                }
                if !value.is_empty() {
                    // New, and of `node`'s document: linked, not inserted.
                    let text = self.create_text(node, value);
                    self.link(node, text, None);
                    if node.scope.get() & CHILDREN_HOOKS != 0 {
                        self.children_changed(node, text, true);
                    }
                }
            }
        }
    }

    /// DOM's "replace all": `parent`'s children removed, then `node` (a
    /// fragment's children) inserted, if there is one.
    pub fn replace_all(&self, parent: NodeRef<'gc>, node: Option<NodeRef<'gc>>) {
        self.replace_all_moving(parent, node, false);
    }

    /// `replace_all` with a fragment a parser just made (`innerHTML`'s).
    pub fn replace_all_new(&self, parent: NodeRef<'gc>, new: NewFragment<'gc>) {
        self.replace_all_moving(parent, Some(new.node), new.unregistered);
    }

    fn replace_all_moving(
        &self,
        parent: NodeRef<'gc>,
        node: Option<NodeRef<'gc>>,
        unregistered: bool,
    ) {
        let observed = self.observed();
        let (removed, added) = if observed {
            (
                self.children(parent),
                node.map_or_else(Vec::new, |node| self.as_nodes(node)),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        let options = self.options_replacing(parent);
        while let Some(child) = self.first_child(parent) {
            self.remove_noting(child, false);
        }
        if let Some(node) = node {
            self.insert_moving(parent, node, None, false, unregistered);
        }
        if options {
            self.options_replaced(parent);
        }
        if observed {
            self.queue_tree_record(parent, &added, &removed, None, None);
        }
    }

    /// The nodes inserting `node` inserts: a fragment's children, or it.
    fn as_nodes(&self, node: NodeRef<'gc>) -> Vec<NodeRef<'gc>> {
        if self.kind(node) == NodeKind::DocumentFragment {
            self.children(node)
        } else {
            vec![node]
        }
    }

    /// `child` (one of its parent's children) replaced by `new`'s
    /// children where it was, with no checks: DOM's "replace" of a node
    /// the caller made (`outerHTML`'s fragment), which can be any parent's
    /// child.
    pub fn replace_with_new(&self, child: NodeRef<'gc>, new: NewFragment<'gc>) {
        let node = new.node;
        let parent = self.parent(child).expect("a child replaced has a parent");
        let next = self.next_sibling(child);
        let previous = self.previous_sibling(child);
        let observed = self.observed();
        let added = if observed {
            self.as_nodes(node)
        } else {
            Vec::new()
        };
        self.remove_noting(child, false);
        self.insert_moving(parent, node, next, false, new.unregistered);
        if observed {
            self.queue_tree_record(parent, &added, &[child], previous, next);
        }
    }

    /// A root of `node`, kept past the operation.
    pub fn root(&self, node: NodeRef<'gc>) -> NodeRoot {
        Persistent::new(self.gc, node)
    }

    /// Shallow clone of a single node into `document`, without children,
    /// template contents, or clonable shadow roots.
    fn clone_shallow(&self, node: NodeRef<'gc>, document: NodeRef<'gc>) -> NodeRef<'gc> {
        match self.kind(node) {
            NodeKind::Document => {
                let copy = self.create_document(self.is_html_document(node));
                self.set_document_relevant_window(copy, self.document_relevant_window(node));
                self.set_quirks_mode(copy, self.quirks_mode(node));
                // Its type, content type and encoding (DOM's "clone").
                if self.is_xml_document_interface(node) {
                    self.set_xml_document_interface(copy);
                }
                self.set_document_content_type(copy, &self.document_content_type(node).to_str());
                self.set_document_encoding(copy, self.document_encoding(node));
                copy
            }
            NodeKind::DocumentType => {
                let doctype = self.doctype(node).expect("a doctype's");
                self.create_doctype(
                    document,
                    &doctype.name.to_str(),
                    &doctype.public_id.to_str(),
                    &doctype.system_id.to_str(),
                )
            }
            NodeKind::DocumentFragment => self.create_document_fragment(document),
            NodeKind::Attr => self.clone_attr(node, document),
            NodeKind::Element => {
                let copy = self.create_element_named(
                    document,
                    self.element_name(node).expect("an element's name"),
                );
                // A custom element's name: undefined, and an upgrade
                // reaction if it is defined (HTML's "create an element"
                // with no synchronous custom elements flag).
                if self.custom_element_state(node) != CustomElementState::Uncustomized {
                    self.set_custom_element_state(copy, CustomElementState::Undefined);
                    if let Some(definition) = self.custom_element_definition_for(copy) {
                        self.enqueue_upgrade_reaction(copy, definition);
                    }
                }
                let count = self.attribute_count(node);
                if count != 0 {
                    // Room for them all: appended one by one, each with
                    // its steps, into a list that isn't outgrown.
                    let list = self.new_attribute_list(copy, count, std::iter::empty());
                    copy.attributes.set(self.gc, Some(list));
                }
                // Nothing the steps do clones: no clone nests in another's.
                self.changes.cloning.set(true);
                for index in 0..count {
                    let attribute = self
                        .attribute_at(node, index)
                        .expect("an attribute below the count");
                    self.append_attribute_value(
                        copy,
                        QualifiedName::new(attribute.name),
                        attribute.value,
                    );
                }
                self.changes.cloning.set(false);
                self.input_cloned(node, copy);
                self.textarea_cloned(node, copy);
                self.script_cloned(node, copy);
                self.csp_cloned(node, copy);
                self.option_cloned(node, copy);
                copy
            }
            NodeKind::Text => {
                let copy = self.create_text(document, &self.data(node).expect("a text's").to_str());
                if self.flag(node, CDATA_SECTION) {
                    copy.flags.set(copy.flags.get() | CDATA_SECTION);
                }
                copy
            }
            NodeKind::Comment => {
                self.create_comment(document, &self.data(node).expect("a comment's").to_str())
            }
            NodeKind::ProcessingInstruction => self.create_processing_instruction(
                document,
                &self.target(node).expect("a target").to_str(),
                &self.data(node).expect("data").to_str(),
            ),
        }
    }

    /// DOM's "clone a node": a copy of `node` in `document` (its node
    /// document if none), with its attributes or data; its descendants too
    /// if `deep`, and a template's contents (HTML's cloning steps).
    ///
    /// Walks iteratively by pointer-chasing `(orig, copy)` so deep trees
    /// (10,000+ levels) use O(1) call stack and allocate a heap stack only
    /// across `<template>` contents or clonable shadow roots.
    pub fn clone_node(
        &self,
        node: NodeRef<'gc>,
        document: Option<NodeRef<'gc>>,
        deep: bool,
    ) -> NodeRef<'gc> {
        #[derive(Clone, Copy)]
        enum Phase {
            Enter,
            AfterTemplate,
            AfterChildren,
            AfterShadow,
        }
        enum Finish<'gc> {
            Done,
            TemplateSibling { to: NodeRef<'gc> },
            ShadowSibling { shadow_copy: NodeRef<'gc> },
        }
        struct Task<'gc> {
            root_orig: NodeRef<'gc>,
            cur_orig: NodeRef<'gc>,
            cur_copy: NodeRef<'gc>,
            doc: NodeRef<'gc>,
            deep: bool,
            phase: Phase,
            finish: Finish<'gc>,
        }

        let document = document.unwrap_or_else(|| self.document_of(node));
        let root_copy = self.clone_shallow(node, document);
        if !deep && self.shadow_root(node).is_none() {
            return root_copy;
        }
        let mut task = Task {
            root_orig: node,
            cur_orig: node,
            cur_copy: root_copy,
            doc: self.document_of(root_copy),
            deep,
            phase: Phase::Enter,
            finish: Finish::Done,
        };
        let mut stack: Vec<Task<'gc>> = Vec::new();
        loop {
            match task.phase {
                Phase::Enter => {
                    if task.deep
                        && self.kind(task.cur_orig) == NodeKind::Element
                        && let (Some(from), Some(to)) = (
                            self.template_content(task.cur_orig),
                            self.template_content(task.cur_copy),
                        )
                        && let Some(first) = self.first_child(from)
                    {
                        let to_doc = self.document_of(to);
                        let first_copy = self.clone_shallow(first, to_doc);
                        self.link(to, first_copy, None);
                        task.phase = Phase::AfterTemplate;
                        stack.push(task);
                        task = Task {
                            root_orig: first,
                            cur_orig: first,
                            cur_copy: first_copy,
                            doc: to_doc,
                            deep: true,
                            phase: Phase::Enter,
                            finish: Finish::TemplateSibling { to },
                        };
                        continue;
                    }
                    task.phase = Phase::AfterTemplate;
                }
                Phase::AfterTemplate => {
                    if task.deep
                        && let Some(first) = self.first_child(task.cur_orig)
                    {
                        let first_copy = self.clone_shallow(first, task.doc);
                        self.link(task.cur_copy, first_copy, None);
                        task.cur_orig = first;
                        task.cur_copy = first_copy;
                        task.phase = Phase::Enter;
                        continue;
                    }
                    task.phase = Phase::AfterChildren;
                }
                Phase::AfterChildren => {
                    // DOM's: a clonable shadow root comes with its host, deep or not.
                    if let Some(shadow) = self.shadow_root(task.cur_orig)
                        && let Some(init) =
                            self.shadow_root_init(shadow).filter(|init| init.clonable)
                    {
                        let shadow_copy = self.attach_shadow(task.cur_copy, init);
                        if let Some(first) = self.first_child(shadow) {
                            let shadow_doc = self.document_of(shadow_copy);
                            let first_copy = self.clone_shallow(first, shadow_doc);
                            task.phase = Phase::AfterShadow;
                            stack.push(task);
                            task = Task {
                                root_orig: first,
                                cur_orig: first,
                                cur_copy: first_copy,
                                doc: shadow_doc,
                                deep: true,
                                phase: Phase::Enter,
                                finish: Finish::ShadowSibling { shadow_copy },
                            };
                            continue;
                        }
                    }
                    task.phase = Phase::AfterShadow;
                }
                Phase::AfterShadow => {
                    if Gc::ptr_eq(task.cur_orig, task.root_orig) {
                        match task.finish {
                            Finish::Done => return root_copy,
                            Finish::TemplateSibling { to } => {
                                if let Some(next) = self.next_sibling(task.cur_orig) {
                                    let next_copy = self.clone_shallow(next, task.doc);
                                    self.link(to, next_copy, None);
                                    task.root_orig = next;
                                    task.cur_orig = next;
                                    task.cur_copy = next_copy;
                                    task.phase = Phase::Enter;
                                    continue;
                                }
                            }
                            Finish::ShadowSibling { shadow_copy } => {
                                // Insert only after the child's own descendants are
                                // linked so shadow scope propagation sees the whole subtree.
                                self.insert(shadow_copy, task.cur_copy, None);
                                if let Some(next) = self.next_sibling(task.cur_orig) {
                                    let next_copy = self.clone_shallow(next, task.doc);
                                    task.root_orig = next;
                                    task.cur_orig = next;
                                    task.cur_copy = next_copy;
                                    task.phase = Phase::Enter;
                                    continue;
                                }
                            }
                        }
                        task = stack.pop().expect("sub-task has parent task");
                    } else if let Some(next) = self.next_sibling(task.cur_orig) {
                        let parent_copy =
                            self.parent(task.cur_copy).expect("cloned child has parent");
                        let next_copy = self.clone_shallow(next, task.doc);
                        self.link(parent_copy, next_copy, None);
                        task.cur_orig = next;
                        task.cur_copy = next_copy;
                        task.phase = Phase::Enter;
                    } else {
                        task.cur_orig = self.parent(task.cur_orig).expect("descendant has parent");
                        task.cur_copy = self
                            .parent(task.cur_copy)
                            .expect("cloned descendant has parent");
                        task.phase = Phase::AfterChildren;
                    }
                }
            }
        }
    }
}
