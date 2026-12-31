//! The table's interfaces (`declare!`): the DOM standard's tree and
//! events, as Blink keeps them in `core/dom`. `ParentNode`'s members are in `Document`,
//! `DocumentFragment` and `Element`, which include it.

use dom::DomString;
use dom::names::event as event_type;
use dom::names::local;

use crate::document_loader::{OpenUnused, WrittenStrings};
use crate::focus::FocusCaller;
use crate::frame::WindowOpenUrl;
use crate::history::{HistoryState, SerializedState};
use crate::message::{PortMessage, WindowMessage};
use crate::notification::{
    Direction, EpochTimeStamp, NotificationDataValue, NullableBool, NullableBoolean,
    PromiseOfNotificationPermission, VibratePattern,
};
use crate::permissions::{PromiseOfPermissionStatus, QueriedPermission};
use crate::storage_manager::PromiseOfStorageEstimate;
use crate::typed::{
    AbortReason, AbortSignalObject, AbortSignals, AllCollectionObject, AllowSharedBufferSource,
    AllowSharedUint8Array, AlwaysNull, AnimationEventObject, AnimationObject, AnimationOptions,
    AnimationPlaybackEventObject, Any, AnyArg, AnyCanvas, AnyOrNull, AnyOrUndefined,
    AnyWebGlExtension, ArrayView, AttributeQualifiedName, BlobCallback, BlobOrMediaSource,
    BlobParts, BodyMember, BodyPromiseArrayBuffer, BodyPromiseBlob, BodyPromiseFormData,
    BodyPromiseJson, BodyPromiseString, BodyPromiseUint8Array, BroadcastChannelObject,
    BroadcastMessage, BufferDataOrSize, BufferSource, ByteString, CanvasImageSource,
    CanvasStyleValue, ClipboardEventObject, ClipboardObject, CloneValue, Cloned, CloseEventObject,
    CoepReportBodyObject, CompositionEventObject, ConfidenceObject, ContainerConditions,
    CryptoAlgorithmName, CryptoCipherAlgorithm, CryptoDeriveAlgorithm, CryptoDerivedKeyAlgorithm,
    CryptoGenerateAlgorithm, CryptoImportAlgorithm, CryptoKeyAlgorithm, CryptoKeyDataArg,
    CryptoKeyUsages, CryptoKeyUsagesArg, CryptoSignAlgorithm, CryptoWrapAlgorithm,
    CspViolationReportBodyObject, CustomElementConstructor, CustomEventObject, DataTransferObject,
    DictOrBool, DictionaryOut, DomMatrixInitArg, Doubles, EffectOptions, ElementLocalName,
    EmptyStringDefault, EncodeIntoWritten, EnforcedI32, EnforcedU32, EnforcedU64, EntryDetail,
    ErrorEventObject, EventHandler, EventOrUndefined, EventSourceObject, FetchPromise,
    FetchRequestInit, FetchResponseInit, FileObject, FileReaderObject, FilledView, FiniteDouble,
    Float32ArrayArg, Float32List, Float32ListPart, Float64ArrayArg, FocusEventObject,
    FontFaceListArg, FontFaceSetLoadEventObject, FontFaceSetObject, FontFaceSourceArg,
    FormControlsCollectionObject, FormDataEntryValue, FormDataEntryValues, FormDataEventObject,
    FormDataObject, FrameRequestCallback, FrozenArray, FrozenStrings, GetHtmlOptionsArg,
    HTMLCollectionOrElement, HashChangeEventObject, HeaderPairs, HeadersMember, Hidden,
    IdbCursorKey, IdbCursorPrimaryKey, IdbCursorSource, IdbCursorUpdateInput, IdbCursorValue,
    IdbCursorWithValueObject, IdbDatabaseObject, IdbDatabasesPromise, IdbDomError,
    IdbEnforceRangeU32, IdbEnforceRangeU64, IdbKeyArg, IdbKeyPathMember, IdbKeyPathRet,
    IdbKeyRangeBound, IdbOpenDbRequestObject, IdbOptKeyArg, IdbOptQueryArg, IdbOptUtf16,
    IdbPutInput, IdbQueryArg, IdbReqEnforceRangeU32, IdbReqKeyPathArg, IdbRequestObject,
    IdbRequestResult, IdbRequestSource, IdbStoreNames, IdbTransactionObject, IdbUtf16,
    IdbVersionChangeEventObject, IdleRequestCallback, ImageBitmapSource, InputEventObject,
    Int32List, Int32ListPart, IntersectionObserverCallback, IntersectionObserverEntryInitArg,
    IntersectionObserverInitArg, IsNull, JsonData, JsonObject, KeyboardEventObject, Keyframes,
    LegacyNullToEmptyString, LongDefaultMinusOne, LongDefaultOne, LongLong, MeasureStart,
    MediaQueryListEventObject, MediaQueryListObject, MediaSourceObject, MessageEventObject,
    MessageEventSource, MessagePortObject, MessagePorts, MouseEventObject, MutationCallback, Names,
    NamespaceObject, NavigationTimingObject, NetworkInformationObject, NewElement, NewFloat32Array,
    NewFloat64Array, NewFrozenArray, NewHtmlElement, NewImageData, NewNodeLikeThis, NewObject,
    NewUint8Array, NoObject, NoPositionObject, NodesOrStrings, NotificationObject,
    NotificationPermissionCallback, Nullable, NullableBody, NullableElementOrLong,
    NullableImageBitmap, NullableNumber, NullableU32, NullableXhrBody, NumberIfNumber, Numbers,
    ObservableArray, OffscreenCanvasObject, OffscreenContextOptions, OffscreenRenderingContext,
    OffscreenRenderingContextId, OptionOrOptGroup, OptionalClampedI64, OptionalClampedU16,
    OptionalInterface, OptionalNullableU32, OptionalPath2dOrString, OptionalString,
    OptionalTimingArg, OptionalUnrestrictedDouble, OptionsCollectionObject, PendingCryptoPromise,
    PendingOrResolvedUndefined, PendingPromise, PendingPromiseOfBool, PendingPromiseOfString,
    PendingPromiseOfUndefined, PerformanceEntryObject, PerformanceMarkObject,
    PerformanceMeasureObject, PerformanceNavigationObject, PerformanceObject,
    PerformanceObserverCallback, PerformanceTimingObject, PermissionStatusObject, PixelDestination,
    PixelSource, PointerEventListArg, PointerEventObject, PointerEventSequence,
    PopStateEventObject, PopoverSourceObject, PositionCallback, PositionErrorCallback,
    PresentString, ProgressEventObject, Promise, PromiseEdge, PromiseOfAnimation, PromiseOfAny,
    PromiseOfFontFace, PromiseOfFontFaceSet, PromiseOfFontFaces, PromiseOfUndefined,
    PromiseRejectionEventObject, QuadJson, RadioNodeListObject, RadioNodeListOrElement, ReadInto,
    ReaderError, ReaderResult, Records, RelatedTarget, RenderingContext, ReportingObserverCallback,
    RequestInfo, ResizeObserverCallback, ResourceTimingObject, Rest, RoundRectRadii,
    ScreenOrientationObject, SecurityPolicyViolationEventObject, Sequence, Serialized,
    ShadowRootListArg, SharedWorkerObject, SharedWorkerOptionsArg, ShowPopoverOptionsArg,
    SignalMember, SignalObject, Slottables, SourceBufferListObject, SourceBufferObject,
    StaticRangeInitArg, StaticRangeListArg, StorageAreaObject, StorageEventObject, StringOrNumber,
    StringPairs, StringSequence, Strings, SubmitEventObject, SubmitterObject, TargetObject,
    TestReportBodyObject, TexImageSource, TextEventObject, TextTrackListObject, TextTrackObject,
    TimelineArg, TimerHandler, ToggleEventObject, TogglePopoverOptionsArg, ToggleSourceObject,
    TrackEventObject, TrackObject, TransitionEventObject, U16Default302, UaBrands,
    UaDataValuesPromise, UaLowEntropyJson, UiEventObject, Uint8ClampedArray, Uint32List,
    Uint32ListPart, UnrestrictedDouble, UnrestrictedFloat, UnusedObject, VideoFrameRequestCallback,
    ViewObject, ViewPart, VisualViewportObject, WakeLockSentinelObject, WebGlBufferObject,
    WebGlContextEventObject, WebGlFramebufferObject, WebGlParameter, WebGlProgramObject,
    WebGlQueryObject, WebGlRenderbufferObject, WebGlSamplerObject, WebGlShaderObject,
    WebGlSyncObject, WebGlTextureObject, WebGlTransformFeedbackObject, WebGlVertexArrayObject,
    WebGlVertexArrayObjectOes, WebIdlFloat, WebSocketObject, WebSocketProtocolsArg,
    WebSocketSendData, WhatToShow, WheelEventObject, WindowProxy, WorkerObject,
    XhrEventTargetObject, XhrObject, XhrResponse, XhrUploadObject,
};
use crate::window::NavigationUrl;
use crate::{
    abort, activation, animation, animation_frame, animations, attr, blob, broadcast_channel,
    canvas, caret_position, character_data, child_node, clipboard, collection, computed_style,
    cookie, crypto, csp, css_namespace, css_style, css_style_sheet, cssom, custom_elements,
    dataset, dialog, document, document_loader, document_type, dom_implementation, effect, element,
    event, event_target, eventsource, fetch, file_reader, focus, font_loading, form_data, forms,
    frame, frame_ops, fullscreen, geolocation, geometry, geometry_interfaces, handlers, headers,
    history, html, hyperlink, idle, image, indexed_db, inner_text, intersection_observer, location,
    markup, media_element, media_query_list, media_source, menu_list, message, mutation_observer,
    navigator, navigator_clipboard, node, notification, parent_node, performance, permissions,
    permissions_policy, popover, query, range, reflect, reporting, request, resize_observer,
    response, screen, script, scroll, select, selection, shadow_root, simple_dialogs, slot,
    storage, storage_access, storage_manager, svg, svg_geometry, table, text_control,
    text_encoding, text_track, timer, token_list, traversal, ui_event, url, validity, wake_lock,
    webgl, websocket, window, window_or_worker_global_scope, worker, xhr, xpath,
};

crate::declare! {
    #[exposed(Window, Worker)]
    interface EventTarget [type = TargetObject] {
        #[front]
        constructor() = event_target::construct_event_target;
        #[front]
        method addEventListener(
            r#type: DomString,
            callback: Option<EventListener>,
            options?: DictOrBool<AddEventListenerOptions>,
        ) = event_target::add_event_listener;
        #[front]
        method removeEventListener(
            r#type: DomString,
            callback: Option<EventListener>,
            options?: DictOrBool<EventListenerOptions>,
        ) = event_target::remove_event_listener;
        #[calls_script]
        method dispatchEvent(event: Event) -> bool = event_target::dispatch_event;
    }

    callback EventListener;

    dictionary EventListenerOptions {
        capture: bool = false,
    }

    // `EventListenerOptions`' members first, as WebIDL reads an inherited
    // dictionary's (`capture` sorts first anyway).
    // `passive` has no default: DOM's "default passive value" then.
    // `signal` an `AbortSignal` (the front end's handle, checked as it
    // is added).
    dictionary AddEventListenerOptions {
        capture: bool = false,
        once: bool = false,
        passive: Option<bool> = None,
        signal: Option<SignalObject<T::Node>> = None,
    }

    #[exposed(Window, Worker)]
    interface Event [type = dom::Event] {
        attribute r#type: DomString, get = event::event_type;
        attribute target: Option<EventTarget>, get = event::target;
        attribute srcElement: Option<EventTarget>, get = event::target;
        attribute currentTarget: Option<EventTarget>, get = event::current_target;
        method composedPath() -> Sequence<EventTarget> = event::composed_path;
        const NONE: u32 = 0;
        const CAPTURING_PHASE: u32 = 1;
        const AT_TARGET: u32 = 2;
        const BUBBLING_PHASE: u32 = 3;
        #[front]
        constructor(r#type: DomString, eventInitDict?: EventInit) = event::construct_event;
        attribute eventPhase: u16, get = event::event_phase;
        method stopPropagation() = event::stop_propagation;
        attribute cancelBubble: bool, get = event::cancel_bubble, set = event::set_cancel_bubble;
        method stopImmediatePropagation() = event::stop_immediate_propagation;
        attribute bubbles: bool, get = event::bubbles;
        attribute cancelable: bool, get = event::cancelable;
        attribute returnValue: bool, get = event::return_value, set = event::set_return_value;
        method preventDefault() = event::prevent_default;
        attribute defaultPrevented: bool, get = event::default_prevented;
        attribute composed: bool, get = event::composed;
        #[unforgeable]
        attribute isTrusted: bool, get = event::is_trusted;
        attribute timeStamp: f64, get = event::time_stamp;
        method initEvent(r#type: DomString, bubbles?: bool, cancelable?: bool) = event::init_event;
    }

    dictionary EventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
    }

    // DOM's: an event with a value of script's.
    #[exposed(Window, Worker)]
    interface CustomEvent : Event [type = CustomEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: CustomEventInit) = event::construct_custom_event;
        attribute detail: AnyOrNull, get = event::detail;
        // Legacy: for `createEvent`'s events.
        #[front]
        method initCustomEvent(r#type: DomString, bubbles?: bool, cancelable?: bool, detail?: Any) =
            event::init_custom_event;
    }

    dictionary CustomEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        detail: Option<AnyArg<T::Any>> = None,
    }

    // HTML's messages (`message.rs`).
    interface PopStateEvent : Event [type = PopStateEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: PopStateEventInit) = history::construct_pop_state_event;
        attribute state: AnyOrNull, get = history::pop_state_state;
        attribute hasUAVisualTransition: bool, get = history::has_ua_visual_transition;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary PopStateEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        state: Option<AnyArg<T::Any>> = None,
        hasUAVisualTransition: bool = false,
    }

    interface HashChangeEvent : Event [type = HashChangeEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: HashChangeEventInit) = history::construct_hash_change_event;
        attribute oldURL: DomString, get = history::hash_change_old_url;
        attribute newURL: DomString, get = history::hash_change_new_url;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary HashChangeEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        oldURL: String = String::new(),
        newURL: String = String::new(),
    }

    #[exposed(Window, Worker)]
    interface MessageEvent : Event [type = MessageEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: MessageEventInit) = message::construct_message_event;
        attribute data: AnyOrNull, get = message::data;
        attribute origin: DomString, get = message::origin;
        attribute lastEventId: DomString, get = message::last_event_id;
        attribute source: Option<MessageEventSource>, get = message::source;
        attribute ports: FrozenArray<MessagePort>, get = message::ports;
        // Legacy. Its `source` a window (Blink's `MessageEventSource`, a
        // port too).
        #[front]
        method initMessageEvent(
            r#type: DomString,
            bubbles?: bool,
            cancelable?: bool,
            data?: Any,
            origin?: EmptyStringDefault,
            lastEventId?: EmptyStringDefault,
            source?: Option<Window>,
            ports?: MessagePorts,
        ) = message::init_message_event;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary MessageEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        data: Option<AnyArg<T::Any>> = None,
        origin: String = String::new(),
        lastEventId: String = String::new(),
    }

    // `postMessage`'s options: its `transfer` the front end's to read with
    // the message.
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary WindowPostMessageOptions {
        targetOrigin: String = "/".to_owned(),
    }

    #[exposed(Window, Worker)]
    interface MessageChannel [type = dom::MessageChannel] {
        #[front]
        constructor() = message::construct_message_channel;
        attribute port1: MessagePort, get = message::port1;
        attribute port2: MessagePort, get = message::port2;
    }

    #[exposed(Window, Worker)]
    interface MessagePort : EventTarget [type = MessagePortObject] {
        method postMessage(message: PortMessage) = message::port_post_message;
        method start() = message::start;
        method close() = message::close;
        #[front]
        attribute onmessage: EventHandler, get = handlers::port_handler::<{ event_type::MESSAGE }>, set = handlers::set_port_message_handler::<_, { event_type::MESSAGE }>;
        #[front]
        attribute onmessageerror: EventHandler, get = handlers::port_handler::<{ event_type::MESSAGEERROR }>, set = handlers::set_port_handler::<_, { event_type::MESSAGEERROR }>;
    }

    // HTML's dedicated workers (`worker.rs`): a worker's object in the
    // realm that made it.
    #[exposed(Window, Worker)]
    interface Worker : EventTarget [type = WorkerObject] {
        #[front]
        constructor(scriptURL: DomString, options?: WorkerOptions) = worker::construct;
        #[front]
        method terminate() = worker::terminate;
        #[front]
        method postMessage(message: PortMessage) = worker::post_message;
        #[front]
        attribute onmessage: EventHandler, get = handlers::port_handler::<{ event_type::MESSAGE }>, set = handlers::set_port_handler::<_, { event_type::MESSAGE }>;
        #[front]
        attribute onmessageerror: EventHandler, get = handlers::port_handler::<{ event_type::MESSAGEERROR }>, set = handlers::set_port_handler::<_, { event_type::MESSAGEERROR }>;
        #[front]
        attribute onerror: EventHandler, get = handlers::port_handler::<{ event_type::ERROR }>, set = handlers::set_port_handler::<_, { event_type::ERROR }>;
    }

    // HTML's shared workers (`worker.rs`): a client handle in a `Window` realm
    // communicating with the browser-owned `SharedWorker` via `port`.
    #[exposed(Window)]
    interface SharedWorker : EventTarget [type = SharedWorkerObject] {
        #[front]
        constructor(scriptURL: DomString, options?: SharedWorkerOptionsArg) = worker::construct_shared;
        attribute port: MessagePort, get = worker::shared_port;
        #[front]
        attribute onerror: EventHandler, get = handlers::port_handler::<{ event_type::ERROR }>, set = handlers::set_port_handler::<_, { event_type::ERROR }>;
    }

    dictionary WorkerOptions {
        credentials: String = String::from("same-origin"),
        name: String = String::new(),
        r#type: String = String::from("classic"),
    }

    // HTML's: a worker's global (`dom::WorkerGlobalScope`); not `[Global]`
    // itself, its members are its prototype's, which the global's inherits
    // (`DedicatedWorkerGlobalScope`'s are the global's own). Of
    // `WindowOrWorkerGlobalScope` the members a window has too (its timers,
    // `structuredClone`, `btoa`, `atob`, `crypto`), its execution context's.
    #[exposed(Worker)]
    interface WorkerGlobalScope : EventTarget [type = dom::WorkerGlobalScope] {
        attribute self: WorkerGlobalScope, get = worker::global_self;
        #[front]
        attribute onerror: EventHandler, get = handlers::worker_global_handler::<{ event_type::ERROR }>, set = handlers::set_worker_global_handler::<_, { event_type::ERROR }>;
        attribute crypto: Crypto, get = crypto::worker_crypto;
        attribute indexedDB: IDBFactory, get = indexed_db::worker_indexed_db;
        attribute location: WorkerLocation, get = worker::location;
        attribute navigator: WorkerNavigator, get = worker::navigator;
        #[replaceable]
        attribute performance: Performance, get = performance::worker_performance;
        #[front]
        method setTimeout(handler: TimerHandler, timeout?: i32, arguments?: Rest) -> i32 =
            timer::worker_set_timeout;
        #[front]
        method setInterval(handler: TimerHandler, timeout?: i32, arguments?: Rest) -> i32 =
            timer::worker_set_interval;
        method clearTimeout(id?: i32) = timer::worker_clear_timer;
        method clearInterval(id?: i32) = timer::worker_clear_timer;
        method structuredClone(value: CloneValue) -> Cloned = crypto::worker_structured_clone;
        method btoa(data: DomString) -> DomString = window_or_worker_global_scope::worker_btoa;
        method atob(data: DomString) -> DomString = window_or_worker_global_scope::worker_atob;
        #[replaceable]
        attribute origin: DomString, get = window_or_worker_global_scope::worker_origin;
        attribute isSecureContext: bool, get = window_or_worker_global_scope::worker_is_secure_context;
        attribute crossOriginIsolated: bool, get = window_or_worker_global_scope::worker_cross_origin_isolated;
        #[front]
        method fetch(input: RequestInfo, init?: FetchRequestInit) -> FetchPromise = fetch::worker_fetch;
        #[front]
        method createImageBitmap(
            image: ImageBitmapSource,
            options?: ImageBitmapOptions,
        ) -> PendingPromise<ImageBitmap> = canvas::worker_create_image_bitmap;
        #[front]
        method createImageBitmap(
            image: ImageBitmapSource,
            sx: i32,
            sy: i32,
            sw: i32,
            sh: i32,
            options?: ImageBitmapOptions,
        ) -> PendingPromise<ImageBitmap> = canvas::worker_create_image_bitmap_cropped;
        #[calls_script]
        method importScripts(urls?: Strings) = worker::import_scripts;
    }

    #[global]
    #[exposed(DedicatedWorker)]
    interface DedicatedWorkerGlobalScope : WorkerGlobalScope [type = dom::WorkerGlobalScope] {
        #[replaceable]
        attribute name: DomString, get = worker::name;
        #[front]
        method postMessage(message: PortMessage) = worker::global_post_message;
        #[front]
        method close() = worker::close;
        #[front]
        method requestAnimationFrame(callback: FrameRequestCallback) -> u32 =
            animation_frame::worker_request_animation_frame;
        method cancelAnimationFrame(handle: u32) =
            animation_frame::worker_cancel_animation_frame;
        #[front]
        attribute onmessage: EventHandler, get = handlers::worker_global_handler::<{ event_type::MESSAGE }>, set = handlers::set_worker_global_handler::<_, { event_type::MESSAGE }>;
        #[front]
        attribute onmessageerror: EventHandler, get = handlers::worker_global_handler::<{ event_type::MESSAGEERROR }>, set = handlers::set_worker_global_handler::<_, { event_type::MESSAGEERROR }>;
    }

    #[global]
    #[exposed(SharedWorker)]
    interface SharedWorkerGlobalScope : WorkerGlobalScope [type = dom::WorkerGlobalScope] {
        #[replaceable]
        attribute name: DomString, get = worker::name;
        #[front]
        method close() = worker::close;
        #[front]
        attribute onconnect: EventHandler, get = handlers::worker_global_handler::<{ event_type::CONNECT }>, set = handlers::set_worker_global_handler::<_, { event_type::CONNECT }>;
    }

    // HTML's `WorkerLocation`: a worker's global's URL and its parts, read
    // only (`dom::Location`, of a worker's global).
    #[exposed(Worker)]
    interface WorkerLocation [type = dom::Location] {
        attribute href: DomString, get = location::href;
        attribute origin: DomString, get = location::origin;
        attribute protocol: DomString, get = location::protocol;
        attribute host: DomString, get = location::host;
        attribute hostname: DomString, get = location::hostname;
        attribute port: DomString, get = location::port;
        attribute pathname: DomString, get = location::pathname;
        attribute search: DomString, get = location::search;
        attribute hash: DomString, get = location::hash;
        method toString() -> DomString = location::href;
    }

    // HTML's `WorkerNavigator` (`dom::Navigator`, of a worker's global):
    // what a window's has of `NavigatorID`, `NavigatorLanguage`,
    // `NavigatorOnLine` and `NavigatorConcurrentHardware` that a worker has
    // too, and Network Information's `connection`.
    #[exposed(Worker)]
    interface WorkerNavigator [type = dom::Navigator] {
        attribute appCodeName: DomString, get = navigator::app_code_name;
        attribute appName: DomString, get = navigator::app_name;
        attribute appVersion: DomString, get = navigator::app_version;
        attribute platform: DomString, get = navigator::platform;
        attribute product: DomString, get = navigator::product;
        attribute userAgent: DomString, get = navigator::user_agent;
        attribute language: DomString, get = navigator::language;
        attribute languages: Strings, get = navigator::languages;
        attribute onLine: bool, get = navigator::on_line;
        attribute hardwareConcurrency: u32, get = navigator::hardware_concurrency;
        attribute connection: NetworkInformation, get = navigator::connection;
        attribute permissions: Permissions, get = permissions::navigator_permissions;
        #[secure_context]
        attribute storage: StorageManager, get = storage_manager::navigator_storage;
        #[secure_context]
        attribute userAgentData: NavigatorUAData, get = navigator::navigator_user_agent_data;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary PropertyDefinition {
        inherits: Option<bool> = None,
        initialValue: Option<PresentString> = None,
        name: Option<PresentString> = None,
        syntax: String = String::from("*"),
    }

    // CSSOM's: JS's only (a wasm guest has no namespaces).
    #[namespace]
    interface CSS [type = NamespaceObject] {
        #[static_method]
        method supports(property: DomString, value: DomString) -> bool = css_namespace::supports_declaration;
        #[static_method]
        method supports(conditionText: DomString) -> bool = css_namespace::supports_condition;
        #[static_method]
        method escape(ident: DomString) -> DomString = css_namespace::escape;
        #[static_method]
        #[window]
        method registerProperty(definition: PropertyDefinition) = css_namespace::register_property;
    }

    // CSSOM View's: what `matchMedia()` makes, an event target of its own
    // kind.
    interface MediaQueryList : EventTarget [type = MediaQueryListObject] {
        attribute media: DomString, get = media_query_list::media;
        attribute matches: bool, get = media_query_list::matches;
        #[front]
        method addListener(callback: Option<EventListener>) = media_query_list::add_listener;
        #[front]
        method removeListener(callback: Option<EventListener>) = media_query_list::remove_listener;
        #[front]
        attribute onchange: EventHandler, get = handlers::port_handler::<{ event_type::CHANGE }>, set = handlers::set_port_handler::<_, { event_type::CHANGE }>;
    }

    // What a `MediaQueryList` fires when its result changes.
    interface MediaQueryListEvent : Event [type = MediaQueryListEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: MediaQueryListEventInit) = media_query_list::construct_event;
        attribute media: DomString, get = media_query_list::event_media;
        attribute matches: bool, get = media_query_list::event_matches;
    }

    // What a CSS transition fires at its element as it runs, starts, ends
    // and is canceled (css-transitions 1).
    interface TransitionEvent : Event [type = TransitionEventObject] {
        #[front]
        constructor(r#type: DomString, transitionEventInitDict?: TransitionEventInit) = animations::construct_transition_event;
        attribute propertyName: DomString, get = animations::event_name;
        attribute elapsedTime: f64, get = animations::elapsed_time;
        attribute pseudoElement: DomString, get = animations::pseudo_element;
    }

    // What a CSS animation fires at its element as it starts, repeats, ends
    // and is canceled (css-animations 1).
    interface AnimationEvent : Event [type = AnimationEventObject] {
        #[front]
        constructor(r#type: DomString, animationEventInitDict?: AnimationEventInit) = animations::construct_animation_event;
        attribute animationName: DomString, get = animations::event_name;
        attribute elapsedTime: f64, get = animations::elapsed_time;
        attribute pseudoElement: DomString, get = animations::pseudo_element;
    }

    // Web Animations' (web-animations 1): the timelines (a document's only:
    // no constructor), the effects (their members come with
    // `KeyframeEffect`'s constructor), the animations.
    interface AnimationTimeline [type = dom::DocumentTimeline] {
        attribute currentTime: Option<f64>, get = animation::timeline_current_time;
    }

    interface DocumentTimeline : AnimationTimeline [type = dom::DocumentTimeline] {}

    interface AnimationEffect [type = dom::KeyframeEffectObject] {
        method getTiming() -> DictionaryOut = effect::get_timing;
        method getComputedTiming() -> DictionaryOut = effect::get_computed_timing;
        method updateTiming(timing?: OptionalTimingArg) = effect::update_timing;
    }

    // Its keyframes are script objects (JS's only); no copy constructor.
    interface KeyframeEffect : AnimationEffect [type = dom::KeyframeEffectObject] {
        #[window]
        constructor(target: Option<Element>, keyframes: Keyframes, options?: EffectOptions) = effect::construct;
        attribute target: Option<Element>, get = effect::target, set = effect::set_target;
        attribute pseudoElement: Option<DomString>, get = effect::pseudo_element, set = effect::set_pseudo_element;
        attribute composite: DomString, get = effect::composite, set = effect::set_composite;
        method getKeyframes() -> Records = effect::get_keyframes;
        method setKeyframes(keyframes: Keyframes) = effect::set_keyframes;
    }

    interface Animation : EventTarget [type = AnimationObject] {
        #[window]
        constructor(effect?: Option<KeyframeEffect>, timeline?: TimelineArg) = animation::construct;
        attribute id: DomString, get = animation::id, set = animation::set_id;
        attribute effect: Option<KeyframeEffect>, get = animation::effect, set = animation::set_effect;
        attribute timeline: Option<DocumentTimeline>, get = animation::timeline, set = animation::set_timeline;
        attribute startTime: Option<f64>, get = animation::start_time, set = animation::set_start_time;
        attribute currentTime: Option<f64>, get = animation::current_time, set = animation::set_current_time;
        attribute playbackRate: f64, get = animation::playback_rate, set = animation::set_playback_rate;
        attribute playState: DomString, get = animation::play_state;
        attribute replaceState: DomString, get = animation::replace_state;
        attribute pending: bool, get = animation::pending;
        // The same promise until the animation replaces it.
        attribute ready: PromiseOfAnimation, get = animation::ready;
        attribute finished: PromiseOfAnimation, get = animation::finished;
        #[front]
        attribute onfinish: EventHandler, get = handlers::port_handler::<{ event_type::FINISH }>, set = handlers::set_port_handler::<_, { event_type::FINISH }>;
        #[front]
        attribute oncancel: EventHandler, get = handlers::port_handler::<{ event_type::CANCEL }>, set = handlers::set_port_handler::<_, { event_type::CANCEL }>;
        #[front]
        attribute onremove: EventHandler, get = handlers::port_handler::<{ event_type::REMOVE }>, set = handlers::set_port_handler::<_, { event_type::REMOVE }>;
        method cancel() = animation::cancel;
        method finish() = animation::finish;
        method play() = animation::play;
        method pause() = animation::pause;
        method updatePlaybackRate(playbackRate: f64) = animation::update_playback_rate;
        method reverse() = animation::reverse;
        method persist() = animation::persist;
        #[ce_reactions]
        method commitStyles() = animation::commit_styles;
    }

    interface CSSAnimation : Animation [type = AnimationObject] {
        attribute animationName: DomString, get = animation::animation_name;
    }

    interface CSSTransition : Animation [type = AnimationObject] {
        attribute transitionProperty: DomString, get = animation::transition_property;
    }

    // An animation's `finish` and `cancel`.
    interface AnimationPlaybackEvent : Event [type = AnimationPlaybackEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: AnimationPlaybackEventInit) = animation::construct_playback_event;
        attribute currentTime: Option<f64>, get = animation::event_current_time;
        attribute timelineTime: Option<f64>, get = animation::event_timeline_time;
    }

    dictionary GetAnimationsOptions {
        subtree: bool = false,
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary AnimationPlaybackEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        currentTime: Option<f64> = None,
        timelineTime: Option<f64> = None,
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary TransitionEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        elapsedTime: f64 = 0.0,
        propertyName: String = String::new(),
        pseudoElement: String = String::new(),
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary AnimationEventInit {
        animationName: String = String::new(),
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        elapsedTime: f64 = 0.0,
        pseudoElement: String = String::new(),
    }

    // CSSOM View's: the enumerations' members as strings, checked.
    dictionary ScrollToOptions {
        behavior: String = String::from("auto"),
        left: Option<f64> = None,
        top: Option<f64> = None,
    }

    dictionary ScrollIntoViewOptions {
        behavior: String = String::from("auto"),
        block: String = String::from("start"),
        container: String = String::from("all"),
        inline: String = String::from("nearest"),
    }

    dictionary MediaQueryListEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        matches: bool = false,
        media: String = String::new(),
    }

    // UI Events'.
    interface UIEvent : Event [type = UiEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: UIEventInit) = ui_event::construct_ui_event;
        attribute view: Option<Window>, get = ui_event::view;
        attribute detail: i32, get = ui_event::detail;
        // WebIDL `unsigned long`, legacy.
        attribute which: u32, get = ui_event::which;
        // Legacy: for `createEvent`'s events.
        method initUIEvent(r#type: DomString, bubbles?: bool, cancelable?: bool, view?: Option<Window>, detail?: i32) =
            ui_event::init_ui_event;
    }

    // WebIDL's names, which the table reads its members by, in its order:
    // the inherited dictionaries' first. `view` is the front end's handle
    // (`ViewObject`), as `relatedTarget` (`RelatedTarget`) below.
    dictionary UIEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        detail: i32 = 0,
        view: Option<ViewObject<T::Node>> = None,
        which: u32 = 0,
    }

    // With CSSOM View's coordinates, Pointer Lock's `movementX` and the
    // legacy `layerX` and `fromElement`.
    interface MouseEvent : UIEvent [type = MouseEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: MouseEventInit) = ui_event::construct_mouse_event;
        attribute screenX: f64, get = ui_event::screen_x;
        attribute screenY: f64, get = ui_event::screen_y;
        attribute clientX: f64, get = ui_event::client_x;
        attribute clientY: f64, get = ui_event::client_y;
        attribute ctrlKey: bool, get = ui_event::ctrl_key;
        attribute shiftKey: bool, get = ui_event::shift_key;
        attribute altKey: bool, get = ui_event::alt_key;
        attribute metaKey: bool, get = ui_event::meta_key;
        // WebIDL `short`.
        attribute button: i32, get = ui_event::button;
        // WebIDL `unsigned short`.
        attribute buttons: u16, get = ui_event::buttons;
        attribute relatedTarget: Option<EventTarget>, get = ui_event::related_target;
        method getModifierState(keyArg: DomString) -> bool = ui_event::get_modifier_state;
        attribute pageX: f64, get = ui_event::page_x;
        attribute pageY: f64, get = ui_event::page_y;
        attribute x: f64, get = ui_event::client_x;
        attribute y: f64, get = ui_event::client_y;
        attribute offsetX: f64, get = ui_event::offset_x;
        attribute offsetY: f64, get = ui_event::offset_y;
        // Legacy, no spec: WebIDL `long`s, as Chrome's.
        attribute layerX: i32, get = ui_event::layer_x;
        attribute layerY: i32, get = ui_event::layer_y;
        // Legacy, no spec: Chrome's `Node?`s.
        attribute fromElement: Option<Node>, get = ui_event::from_element;
        attribute toElement: Option<Node>, get = ui_event::to_element;
        attribute movementX: f64, get = ui_event::movement_x;
        attribute movementY: f64, get = ui_event::movement_y;
        // Legacy: for `createEvent`'s events. WebIDL `long`s, and a
        // `short` button.
        method initMouseEvent(
            r#type: DomString,
            bubbles?: bool,
            cancelable?: bool,
            view?: Option<Window>,
            detail?: i32,
            screenX?: i32,
            screenY?: i32,
            clientX?: i32,
            clientY?: i32,
            ctrlKey?: bool,
            altKey?: bool,
            shiftKey?: bool,
            metaKey?: bool,
            button?: i32,
            relatedTarget?: Option<EventTarget>,
        ) = ui_event::init_mouse_event;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary MouseEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        detail: i32 = 0,
        view: Option<ViewObject<T::Node>> = None,
        which: u32 = 0,
        altKey: bool = false,
        ctrlKey: bool = false,
        metaKey: bool = false,
        modifierAltGraph: bool = false,
        modifierCapsLock: bool = false,
        modifierFn: bool = false,
        modifierFnLock: bool = false,
        modifierHyper: bool = false,
        modifierNumLock: bool = false,
        modifierScrollLock: bool = false,
        modifierSuper: bool = false,
        modifierSymbol: bool = false,
        modifierSymbolLock: bool = false,
        shiftKey: bool = false,
        button: i16 = 0,
        buttons: u16 = 0,
        clientX: f64 = 0.0,
        clientY: f64 = 0.0,
        movementX: f64 = 0.0,
        movementY: f64 = 0.0,
        relatedTarget: Option<RelatedTarget<T::Node>> = None,
        screenX: f64 = 0.0,
        screenY: f64 = 0.0,
    }

    // With Chrome's `wheelDelta`s (`mousewheel`'s, its legacy type).
    interface WheelEvent : MouseEvent [type = WheelEventObject] {
        const DOM_DELTA_PIXEL: u32 = 0;
        const DOM_DELTA_LINE: u32 = 1;
        const DOM_DELTA_PAGE: u32 = 2;
        #[front]
        constructor(r#type: DomString, eventInitDict?: WheelEventInit) = ui_event::construct_wheel_event;
        attribute deltaX: f64, get = ui_event::delta_x;
        attribute deltaY: f64, get = ui_event::delta_y;
        attribute deltaZ: f64, get = ui_event::delta_z;
        // WebIDL `unsigned long`.
        attribute deltaMode: u32, get = ui_event::delta_mode;
        // WebIDL `long`s.
        attribute wheelDelta: i32, get = ui_event::wheel_delta;
        attribute wheelDeltaX: i32, get = ui_event::wheel_delta_x;
        attribute wheelDeltaY: i32, get = ui_event::wheel_delta_y;
    }

    // `MouseEventInit`'s members, then its own.
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary WheelEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        detail: i32 = 0,
        view: Option<ViewObject<T::Node>> = None,
        which: u32 = 0,
        altKey: bool = false,
        ctrlKey: bool = false,
        metaKey: bool = false,
        modifierAltGraph: bool = false,
        modifierCapsLock: bool = false,
        modifierFn: bool = false,
        modifierFnLock: bool = false,
        modifierHyper: bool = false,
        modifierNumLock: bool = false,
        modifierScrollLock: bool = false,
        modifierSuper: bool = false,
        modifierSymbol: bool = false,
        modifierSymbolLock: bool = false,
        shiftKey: bool = false,
        button: i16 = 0,
        buttons: u16 = 0,
        clientX: f64 = 0.0,
        clientY: f64 = 0.0,
        movementX: f64 = 0.0,
        movementY: f64 = 0.0,
        relatedTarget: Option<RelatedTarget<T::Node>> = None,
        screenX: f64 = 0.0,
        screenY: f64 = 0.0,
        deltaMode: u32 = 0,
        deltaX: f64 = 0.0,
        deltaY: f64 = 0.0,
        deltaZ: f64 = 0.0,
    }

    // Pointer Events Level 3 (`blink::PointerEvent`).
    interface PointerEvent : MouseEvent [type = PointerEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: PointerEventInit) = ui_event::construct_pointer_event;
        attribute pointerId: i32, get = ui_event::pointer_id;
        attribute width: f64, get = ui_event::pointer_width;
        attribute height: f64, get = ui_event::pointer_height;
        attribute pressure: f64, get = ui_event::pointer_pressure;
        attribute tangentialPressure: f64, get = ui_event::pointer_tangential_pressure;
        attribute tiltX: i32, get = ui_event::pointer_tilt_x;
        attribute tiltY: i32, get = ui_event::pointer_tilt_y;
        attribute twist: i32, get = ui_event::pointer_twist;
        attribute altitudeAngle: f64, get = ui_event::pointer_altitude_angle;
        attribute azimuthAngle: f64, get = ui_event::pointer_azimuth_angle;
        attribute pointerType: DomString, get = ui_event::pointer_type;
        attribute isPrimary: bool, get = ui_event::pointer_is_primary;
        attribute persistentDeviceId: i32, get = ui_event::pointer_persistent_device_id;
        #[secure_context]
        method getCoalescedEvents() -> PointerEventSequence = ui_event::pointer_coalesced_events;
        method getPredictedEvents() -> PointerEventSequence = ui_event::pointer_predicted_events;
    }

    // `MouseEventInit`'s members, then `PointerEventInit`'s in lexicographical order.
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary PointerEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        detail: i32 = 0,
        view: Option<ViewObject<T::Node>> = None,
        which: u32 = 0,
        altKey: bool = false,
        ctrlKey: bool = false,
        metaKey: bool = false,
        modifierAltGraph: bool = false,
        modifierCapsLock: bool = false,
        modifierFn: bool = false,
        modifierFnLock: bool = false,
        modifierHyper: bool = false,
        modifierNumLock: bool = false,
        modifierScrollLock: bool = false,
        modifierSuper: bool = false,
        modifierSymbol: bool = false,
        modifierSymbolLock: bool = false,
        shiftKey: bool = false,
        button: i16 = 0,
        buttons: u16 = 0,
        clientX: f64 = 0.0,
        clientY: f64 = 0.0,
        movementX: f64 = 0.0,
        movementY: f64 = 0.0,
        relatedTarget: Option<RelatedTarget<T::Node>> = None,
        screenX: f64 = 0.0,
        screenY: f64 = 0.0,
        altitudeAngle: Option<FiniteDouble> = None,
        azimuthAngle: Option<FiniteDouble> = None,
        coalescedEvents: Option<PointerEventListArg<T::Node>> = None,
        height: f64 = 1.0,
        isPrimary: bool = false,
        persistentDeviceId: i32 = 0,
        pointerId: i32 = 0,
        pointerType: String = String::new(),
        predictedEvents: Option<PointerEventListArg<T::Node>> = None,
        pressure: WebIdlFloat = WebIdlFloat(0.0),
        tangentialPressure: WebIdlFloat = WebIdlFloat(0.0),
        tiltX: Option<i32> = None,
        tiltY: Option<i32> = None,
        twist: i32 = 0,
        width: f64 = 1.0,
    }

    // The focus events'.
    interface FocusEvent : UIEvent [type = FocusEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: FocusEventInit) = focus::construct_focus_event;
        attribute relatedTarget: Option<EventTarget>, get = focus::focus_related_target;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary FocusEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        detail: i32 = 0,
        view: Option<ViewObject<T::Node>> = None,
        which: u32 = 0,
        relatedTarget: Option<RelatedTarget<T::Node>> = None,
    }

    // `focus()`'s; `focusVisible` with no default (the window's then).
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary FocusOptions {
        focusVisible: Option<bool> = None,
        preventScroll: bool = false,
    }

    // With the legacy `charCode` and `keyCode`.
    interface KeyboardEvent : UIEvent [type = KeyboardEventObject] {
        const DOM_KEY_LOCATION_STANDARD: u32 = 0;
        const DOM_KEY_LOCATION_LEFT: u32 = 1;
        const DOM_KEY_LOCATION_RIGHT: u32 = 2;
        const DOM_KEY_LOCATION_NUMPAD: u32 = 3;
        #[front]
        constructor(r#type: DomString, eventInitDict?: KeyboardEventInit) = ui_event::construct_keyboard_event;
        attribute key: DomString, get = ui_event::key;
        attribute code: DomString, get = ui_event::code;
        // WebIDL `unsigned long`.
        attribute location: u32, get = ui_event::location;
        attribute ctrlKey: bool, get = ui_event::ctrl_key;
        attribute shiftKey: bool, get = ui_event::shift_key;
        attribute altKey: bool, get = ui_event::alt_key;
        attribute metaKey: bool, get = ui_event::meta_key;
        attribute repeat: bool, get = ui_event::repeat;
        attribute isComposing: bool, get = ui_event::is_composing;
        method getModifierState(keyArg: DomString) -> bool = ui_event::get_modifier_state;
        // Legacy: for `createEvent`'s events.
        method initKeyboardEvent(
            r#type: DomString,
            bubbles?: bool,
            cancelable?: bool,
            view?: Option<Window>,
            keyArg?: EmptyStringDefault,
            // WebIDL `unsigned long`.
            locationArg?: u32,
            ctrlKey?: bool,
            altKey?: bool,
            shiftKey?: bool,
            metaKey?: bool,
        ) = ui_event::init_keyboard_event;
        attribute charCode: u32, get = ui_event::char_code;
        attribute keyCode: u32, get = ui_event::key_code;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary KeyboardEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        detail: i32 = 0,
        view: Option<ViewObject<T::Node>> = None,
        which: u32 = 0,
        altKey: bool = false,
        ctrlKey: bool = false,
        metaKey: bool = false,
        modifierAltGraph: bool = false,
        modifierCapsLock: bool = false,
        modifierFn: bool = false,
        modifierFnLock: bool = false,
        modifierHyper: bool = false,
        modifierNumLock: bool = false,
        modifierScrollLock: bool = false,
        modifierSuper: bool = false,
        modifierSymbol: bool = false,
        modifierSymbolLock: bool = false,
        shiftKey: bool = false,
        charCode: u32 = 0,
        code: String = String::new(),
        isComposing: bool = false,
        key: String = String::new(),
        keyCode: u32 = 0,
        location: u32 = 0,
        repeat: bool = false,
    }

    // Input Events Level 2 (`beforeinput`, `input`).
    interface InputEvent : UIEvent [type = InputEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: InputEventInit) = ui_event::construct_input_event;
        attribute data: Option<DomString>, get = ui_event::input_data;
        attribute isComposing: bool, get = ui_event::input_is_composing;
        attribute inputType: DomString, get = ui_event::input_type;
        attribute dataTransfer: Option<DataTransfer>, get = ui_event::input_data_transfer;
        method getTargetRanges() -> Sequence<StaticRange> = ui_event::input_target_ranges;
    }

    // The legacy `textInput`'s (Blink's `TextEvent`): no constructor,
    // `createEvent('TextEvent')`'s.
    interface TextEvent : UIEvent [type = TextEventObject] {
        attribute data: DomString, get = ui_event::text_data;
        method initTextEvent(
            r#type: DomString,
            bubbles?: bool,
            cancelable?: bool,
            view?: Option<Window>,
            data?: Option<DomString>
        ) = ui_event::init_text_event;
    }

    // UI Events' `CompositionEvent` (Blink's `CompositionEvent`): IME
    // compositionstart / compositionupdate / compositionend.
    interface CompositionEvent : UIEvent [type = CompositionEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: CompositionEventInit) = ui_event::construct_composition_event;
        attribute data: DomString, get = ui_event::composition_data;
        method initCompositionEvent(
            r#type: DomString,
            bubbles?: bool,
            cancelable?: bool,
            view?: Option<Window>,
            data?: EmptyStringDefault
        ) = ui_event::init_composition_event;
    }

    dictionary CompositionEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        detail: i32 = 0,
        view: Option<ViewObject<T::Node>> = None,
        which: u32 = 0,
        data: String = String::new(),
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary InputEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        detail: i32 = 0,
        view: Option<ViewObject<T::Node>> = None,
        which: u32 = 0,
        data: Option<String> = None,
        dataTransfer: Option<DataTransferObject<T::Node>> = None,
        inputType: String = String::new(),
        isComposing: bool = false,
        targetRanges: Option<StaticRangeListArg<T::Node>> = None,
    }

    // No constructor yet: its dictionary has an `any` member.
    #[exposed(Window, Worker)]
    interface ErrorEvent : Event [type = ErrorEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: ErrorEventInit) = event::construct_error_event;
        attribute message: DomString, get = event::message;
        attribute filename: DomString, get = event::filename;
        // WebIDL `unsigned long`.
        attribute lineno: u32, get = event::lineno;
        attribute colno: u32, get = event::colno;
        // Null when not given (Blink's `ErrorEvent::error`): a worker's
        // error at its `Worker`, an event constructed without one.
        attribute error: AnyOrNull, get = event::error;
    }

    dictionary ErrorEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        colno: u32 = 0,
        error: Option<AnyArg<T::Any>> = None,
        filename: String = String::new(),
        lineno: u32 = 0,
        message: String = String::new(),
    }

    // No constructor yet: its dictionary has `any` members.
    #[exposed(Window, Worker)]
    interface PromiseRejectionEvent : Event [type = PromiseRejectionEventObject] {
        attribute promise: PromiseEdge, get = event::promise;
        attribute reason: Any, get = event::reason;
    }

    #[global]
    interface Window : EventTarget [type = dom::Window] {
        #[unforgeable]
        #[cross_origin]
        attribute window: Window, get = window::window;
        #[replaceable]
        #[cross_origin]
        attribute self: Window, get = window::window;
        #[replaceable]
        #[cross_origin]
        attribute frames: Window, get = window::window;
        // Its child browsing contexts' windows, in tree order.
        #[replaceable]
        #[cross_origin]
        attribute length: u32, get = frame::length;
        #[indexed(getter)]
        method indexedGetter(index: u32) -> Option<WindowProxy> = frame::child_window;
        #[unforgeable]
        #[cross_origin]
        attribute top: Option<WindowProxy>, get = frame::top;
        #[replaceable]
        #[cross_origin]
        attribute opener: Option<WindowProxy>, get = frame::opener;
        attribute name: DomString, get = frame::name, set = frame::set_name;
        #[calls_script]
        method open(url?: WindowOpenUrl, target?: OptionalString, features?: EmptyStringDefault) -> Option<WindowProxy> = frame::open;
        #[calls_script]
        #[cross_origin]
        method focus(caller?: FocusCaller) = focus::window_focus;
        // HTML's: does nothing.
        #[cross_origin]
        method blur() = frame::blur;
        #[replaceable]
        #[cross_origin]
        attribute parent: Option<WindowProxy>, get = frame::parent;
        attribute frameElement: Option<Element>, get = frame::frame_element;
        // HTML's legacy current event.
        #[replaceable]
        attribute event: EventOrUndefined, get = window::event;
        #[unforgeable]
        attribute document: Document, get = window::document;

        // HTML's `GlobalEventHandlers`.
        #[front]
        attribute onabort: EventHandler, get = handlers::window_handler::<{ event_type::ABORT }>, set = handlers::set_window_handler::<_, { event_type::ABORT }>;
        #[front]
        attribute onanimationcancel: EventHandler, get = handlers::window_handler::<{ event_type::ANIMATIONCANCEL }>, set = handlers::set_window_handler::<_, { event_type::ANIMATIONCANCEL }>;
        #[front]
        attribute onanimationend: EventHandler, get = handlers::window_handler::<{ event_type::ANIMATIONEND }>, set = handlers::set_window_handler::<_, { event_type::ANIMATIONEND }>;
        #[front]
        attribute onanimationiteration: EventHandler, get = handlers::window_handler::<{ event_type::ANIMATIONITERATION }>, set = handlers::set_window_handler::<_, { event_type::ANIMATIONITERATION }>;
        #[front]
        attribute onanimationstart: EventHandler, get = handlers::window_handler::<{ event_type::ANIMATIONSTART }>, set = handlers::set_window_handler::<_, { event_type::ANIMATIONSTART }>;
        #[front]
        attribute onauxclick: EventHandler, get = handlers::window_handler::<{ event_type::AUXCLICK }>, set = handlers::set_window_handler::<_, { event_type::AUXCLICK }>;
        #[front]
        attribute onbeforeinput: EventHandler, get = handlers::window_handler::<{ event_type::BEFOREINPUT }>, set = handlers::set_window_handler::<_, { event_type::BEFOREINPUT }>;
        #[front]
        attribute onbeforematch: EventHandler, get = handlers::window_handler::<{ event_type::BEFOREMATCH }>, set = handlers::set_window_handler::<_, { event_type::BEFOREMATCH }>;
        #[front]
        attribute onbeforetoggle: EventHandler, get = handlers::window_handler::<{ event_type::BEFORETOGGLE }>, set = handlers::set_window_handler::<_, { event_type::BEFORETOGGLE }>;
        #[front]
        attribute onblur: EventHandler, get = handlers::window_handler::<{ event_type::BLUR }>, set = handlers::set_window_handler::<_, { event_type::BLUR }>;
        #[front]
        attribute oncancel: EventHandler, get = handlers::window_handler::<{ event_type::CANCEL }>, set = handlers::set_window_handler::<_, { event_type::CANCEL }>;
        #[front]
        attribute oncanplay: EventHandler, get = handlers::window_handler::<{ event_type::CANPLAY }>, set = handlers::set_window_handler::<_, { event_type::CANPLAY }>;
        #[front]
        attribute oncanplaythrough: EventHandler, get = handlers::window_handler::<{ event_type::CANPLAYTHROUGH }>, set = handlers::set_window_handler::<_, { event_type::CANPLAYTHROUGH }>;
        #[front]
        attribute onchange: EventHandler, get = handlers::window_handler::<{ event_type::CHANGE }>, set = handlers::set_window_handler::<_, { event_type::CHANGE }>;
        #[front]
        attribute onclick: EventHandler, get = handlers::window_handler::<{ event_type::CLICK }>, set = handlers::set_window_handler::<_, { event_type::CLICK }>;
        #[front]
        attribute onclose: EventHandler, get = handlers::window_handler::<{ event_type::CLOSE }>, set = handlers::set_window_handler::<_, { event_type::CLOSE }>;
        #[front]
        attribute oncommand: EventHandler, get = handlers::window_handler::<{ event_type::COMMAND }>, set = handlers::set_window_handler::<_, { event_type::COMMAND }>;
        #[front]
        attribute oncontentvisibilityautostatechange: EventHandler, get = handlers::window_handler::<{ event_type::CONTENTVISIBILITYAUTOSTATECHANGE }>, set = handlers::set_window_handler::<_, { event_type::CONTENTVISIBILITYAUTOSTATECHANGE }>;
        #[front]
        attribute oncontextlost: EventHandler, get = handlers::window_handler::<{ event_type::CONTEXTLOST }>, set = handlers::set_window_handler::<_, { event_type::CONTEXTLOST }>;
        #[front]
        attribute oncontextmenu: EventHandler, get = handlers::window_handler::<{ event_type::CONTEXTMENU }>, set = handlers::set_window_handler::<_, { event_type::CONTEXTMENU }>;
        #[front]
        attribute oncontextrestored: EventHandler, get = handlers::window_handler::<{ event_type::CONTEXTRESTORED }>, set = handlers::set_window_handler::<_, { event_type::CONTEXTRESTORED }>;
        #[front]
        attribute oncopy: EventHandler, get = handlers::window_handler::<{ event_type::COPY }>, set = handlers::set_window_handler::<_, { event_type::COPY }>;
        #[front]
        attribute oncuechange: EventHandler, get = handlers::window_handler::<{ event_type::CUECHANGE }>, set = handlers::set_window_handler::<_, { event_type::CUECHANGE }>;
        #[front]
        attribute oncut: EventHandler, get = handlers::window_handler::<{ event_type::CUT }>, set = handlers::set_window_handler::<_, { event_type::CUT }>;
        #[front]
        attribute ondblclick: EventHandler, get = handlers::window_handler::<{ event_type::DBLCLICK }>, set = handlers::set_window_handler::<_, { event_type::DBLCLICK }>;
        #[front]
        attribute ondrag: EventHandler, get = handlers::window_handler::<{ event_type::DRAG }>, set = handlers::set_window_handler::<_, { event_type::DRAG }>;
        #[front]
        attribute ondragend: EventHandler, get = handlers::window_handler::<{ event_type::DRAGEND }>, set = handlers::set_window_handler::<_, { event_type::DRAGEND }>;
        #[front]
        attribute ondragenter: EventHandler, get = handlers::window_handler::<{ event_type::DRAGENTER }>, set = handlers::set_window_handler::<_, { event_type::DRAGENTER }>;
        #[front]
        attribute ondragleave: EventHandler, get = handlers::window_handler::<{ event_type::DRAGLEAVE }>, set = handlers::set_window_handler::<_, { event_type::DRAGLEAVE }>;
        #[front]
        attribute ondragover: EventHandler, get = handlers::window_handler::<{ event_type::DRAGOVER }>, set = handlers::set_window_handler::<_, { event_type::DRAGOVER }>;
        #[front]
        attribute ondragstart: EventHandler, get = handlers::window_handler::<{ event_type::DRAGSTART }>, set = handlers::set_window_handler::<_, { event_type::DRAGSTART }>;
        #[front]
        attribute ondrop: EventHandler, get = handlers::window_handler::<{ event_type::DROP }>, set = handlers::set_window_handler::<_, { event_type::DROP }>;
        #[front]
        attribute ondurationchange: EventHandler, get = handlers::window_handler::<{ event_type::DURATIONCHANGE }>, set = handlers::set_window_handler::<_, { event_type::DURATIONCHANGE }>;
        #[front]
        attribute onemptied: EventHandler, get = handlers::window_handler::<{ event_type::EMPTIED }>, set = handlers::set_window_handler::<_, { event_type::EMPTIED }>;
        #[front]
        attribute onended: EventHandler, get = handlers::window_handler::<{ event_type::ENDED }>, set = handlers::set_window_handler::<_, { event_type::ENDED }>;
        #[front]
        attribute onerror: EventHandler, get = handlers::window_handler::<{ event_type::ERROR }>, set = handlers::set_window_handler::<_, { event_type::ERROR }>;
        #[front]
        attribute onfocus: EventHandler, get = handlers::window_handler::<{ event_type::FOCUS }>, set = handlers::set_window_handler::<_, { event_type::FOCUS }>;
        #[front]
        attribute onformdata: EventHandler, get = handlers::window_handler::<{ event_type::FORMDATA }>, set = handlers::set_window_handler::<_, { event_type::FORMDATA }>;
        #[front]
        attribute ongotpointercapture: EventHandler, get = handlers::window_handler::<{ event_type::GOTPOINTERCAPTURE }>, set = handlers::set_window_handler::<_, { event_type::GOTPOINTERCAPTURE }>;
        #[front]
        attribute oninput: EventHandler, get = handlers::window_handler::<{ event_type::INPUT }>, set = handlers::set_window_handler::<_, { event_type::INPUT }>;
        #[front]
        attribute oninvalid: EventHandler, get = handlers::window_handler::<{ event_type::INVALID }>, set = handlers::set_window_handler::<_, { event_type::INVALID }>;
        #[front]
        attribute onkeydown: EventHandler, get = handlers::window_handler::<{ event_type::KEYDOWN }>, set = handlers::set_window_handler::<_, { event_type::KEYDOWN }>;
        #[front]
        attribute onkeypress: EventHandler, get = handlers::window_handler::<{ event_type::KEYPRESS }>, set = handlers::set_window_handler::<_, { event_type::KEYPRESS }>;
        #[front]
        attribute onkeyup: EventHandler, get = handlers::window_handler::<{ event_type::KEYUP }>, set = handlers::set_window_handler::<_, { event_type::KEYUP }>;
        #[front]
        attribute onload: EventHandler, get = handlers::window_handler::<{ event_type::LOAD }>, set = handlers::set_window_handler::<_, { event_type::LOAD }>;
        #[front]
        attribute onloadeddata: EventHandler, get = handlers::window_handler::<{ event_type::LOADEDDATA }>, set = handlers::set_window_handler::<_, { event_type::LOADEDDATA }>;
        #[front]
        attribute onloadedmetadata: EventHandler, get = handlers::window_handler::<{ event_type::LOADEDMETADATA }>, set = handlers::set_window_handler::<_, { event_type::LOADEDMETADATA }>;
        #[front]
        attribute onloadstart: EventHandler, get = handlers::window_handler::<{ event_type::LOADSTART }>, set = handlers::set_window_handler::<_, { event_type::LOADSTART }>;
        #[front]
        attribute onlostpointercapture: EventHandler, get = handlers::window_handler::<{ event_type::LOSTPOINTERCAPTURE }>, set = handlers::set_window_handler::<_, { event_type::LOSTPOINTERCAPTURE }>;
        #[front]
        attribute onmousedown: EventHandler, get = handlers::window_handler::<{ event_type::MOUSEDOWN }>, set = handlers::set_window_handler::<_, { event_type::MOUSEDOWN }>;
        #[front]
        attribute onmouseenter: EventHandler, get = handlers::window_handler::<{ event_type::MOUSEENTER }>, set = handlers::set_window_handler::<_, { event_type::MOUSEENTER }>;
        #[front]
        attribute onmouseleave: EventHandler, get = handlers::window_handler::<{ event_type::MOUSELEAVE }>, set = handlers::set_window_handler::<_, { event_type::MOUSELEAVE }>;
        #[front]
        attribute onmousemove: EventHandler, get = handlers::window_handler::<{ event_type::MOUSEMOVE }>, set = handlers::set_window_handler::<_, { event_type::MOUSEMOVE }>;
        #[front]
        attribute onmouseout: EventHandler, get = handlers::window_handler::<{ event_type::MOUSEOUT }>, set = handlers::set_window_handler::<_, { event_type::MOUSEOUT }>;
        #[front]
        attribute onmouseover: EventHandler, get = handlers::window_handler::<{ event_type::MOUSEOVER }>, set = handlers::set_window_handler::<_, { event_type::MOUSEOVER }>;
        #[front]
        attribute onmouseup: EventHandler, get = handlers::window_handler::<{ event_type::MOUSEUP }>, set = handlers::set_window_handler::<_, { event_type::MOUSEUP }>;
        #[front]
        attribute onmousewheel: EventHandler, get = handlers::window_handler::<{ event_type::MOUSEWHEEL }>, set = handlers::set_window_handler::<_, { event_type::MOUSEWHEEL }>;
        #[front]
        attribute onpaste: EventHandler, get = handlers::window_handler::<{ event_type::PASTE }>, set = handlers::set_window_handler::<_, { event_type::PASTE }>;
        #[front]
        attribute onpause: EventHandler, get = handlers::window_handler::<{ event_type::PAUSE }>, set = handlers::set_window_handler::<_, { event_type::PAUSE }>;
        #[front]
        attribute onplay: EventHandler, get = handlers::window_handler::<{ event_type::PLAY }>, set = handlers::set_window_handler::<_, { event_type::PLAY }>;
        #[front]
        attribute onplaying: EventHandler, get = handlers::window_handler::<{ event_type::PLAYING }>, set = handlers::set_window_handler::<_, { event_type::PLAYING }>;
        #[front]
        attribute onpointercancel: EventHandler, get = handlers::window_handler::<{ event_type::POINTERCANCEL }>, set = handlers::set_window_handler::<_, { event_type::POINTERCANCEL }>;
        #[front]
        attribute onpointerdown: EventHandler, get = handlers::window_handler::<{ event_type::POINTERDOWN }>, set = handlers::set_window_handler::<_, { event_type::POINTERDOWN }>;
        #[front]
        attribute onpointerenter: EventHandler, get = handlers::window_handler::<{ event_type::POINTERENTER }>, set = handlers::set_window_handler::<_, { event_type::POINTERENTER }>;
        #[front]
        attribute onpointerleave: EventHandler, get = handlers::window_handler::<{ event_type::POINTERLEAVE }>, set = handlers::set_window_handler::<_, { event_type::POINTERLEAVE }>;
        #[front]
        attribute onpointermove: EventHandler, get = handlers::window_handler::<{ event_type::POINTERMOVE }>, set = handlers::set_window_handler::<_, { event_type::POINTERMOVE }>;
        #[front]
        attribute onpointerout: EventHandler, get = handlers::window_handler::<{ event_type::POINTEROUT }>, set = handlers::set_window_handler::<_, { event_type::POINTEROUT }>;
        #[front]
        attribute onpointerover: EventHandler, get = handlers::window_handler::<{ event_type::POINTEROVER }>, set = handlers::set_window_handler::<_, { event_type::POINTEROVER }>;
        #[front]
        attribute onpointerup: EventHandler, get = handlers::window_handler::<{ event_type::POINTERUP }>, set = handlers::set_window_handler::<_, { event_type::POINTERUP }>;
        #[front]
        attribute onprogress: EventHandler, get = handlers::window_handler::<{ event_type::PROGRESS }>, set = handlers::set_window_handler::<_, { event_type::PROGRESS }>;
        #[front]
        attribute onratechange: EventHandler, get = handlers::window_handler::<{ event_type::RATECHANGE }>, set = handlers::set_window_handler::<_, { event_type::RATECHANGE }>;
        #[front]
        attribute onreset: EventHandler, get = handlers::window_handler::<{ event_type::RESET }>, set = handlers::set_window_handler::<_, { event_type::RESET }>;
        #[front]
        attribute onresize: EventHandler, get = handlers::window_handler::<{ event_type::RESIZE }>, set = handlers::set_window_handler::<_, { event_type::RESIZE }>;
        #[front]
        attribute onscroll: EventHandler, get = handlers::window_handler::<{ event_type::SCROLL }>, set = handlers::set_window_handler::<_, { event_type::SCROLL }>;
        #[front]
        attribute onscrollend: EventHandler, get = handlers::window_handler::<{ event_type::SCROLLEND }>, set = handlers::set_window_handler::<_, { event_type::SCROLLEND }>;
        #[front]
        attribute onsecuritypolicyviolation: EventHandler, get = handlers::window_handler::<{ event_type::SECURITYPOLICYVIOLATION }>, set = handlers::set_window_handler::<_, { event_type::SECURITYPOLICYVIOLATION }>;
        #[front]
        attribute onseeked: EventHandler, get = handlers::window_handler::<{ event_type::SEEKED }>, set = handlers::set_window_handler::<_, { event_type::SEEKED }>;
        #[front]
        attribute onseeking: EventHandler, get = handlers::window_handler::<{ event_type::SEEKING }>, set = handlers::set_window_handler::<_, { event_type::SEEKING }>;
        #[front]
        attribute onselect: EventHandler, get = handlers::window_handler::<{ event_type::SELECT }>, set = handlers::set_window_handler::<_, { event_type::SELECT }>;
        #[front]
        attribute onselectionchange: EventHandler, get = handlers::window_handler::<{ event_type::SELECTIONCHANGE }>, set = handlers::set_window_handler::<_, { event_type::SELECTIONCHANGE }>;
        #[front]
        attribute onselectstart: EventHandler, get = handlers::window_handler::<{ event_type::SELECTSTART }>, set = handlers::set_window_handler::<_, { event_type::SELECTSTART }>;
        #[front]
        attribute onslotchange: EventHandler, get = handlers::window_handler::<{ event_type::SLOTCHANGE }>, set = handlers::set_window_handler::<_, { event_type::SLOTCHANGE }>;
        #[front]
        attribute onstalled: EventHandler, get = handlers::window_handler::<{ event_type::STALLED }>, set = handlers::set_window_handler::<_, { event_type::STALLED }>;
        #[front]
        attribute onsubmit: EventHandler, get = handlers::window_handler::<{ event_type::SUBMIT }>, set = handlers::set_window_handler::<_, { event_type::SUBMIT }>;
        #[front]
        attribute onsuspend: EventHandler, get = handlers::window_handler::<{ event_type::SUSPEND }>, set = handlers::set_window_handler::<_, { event_type::SUSPEND }>;
        #[front]
        attribute ontimeupdate: EventHandler, get = handlers::window_handler::<{ event_type::TIMEUPDATE }>, set = handlers::set_window_handler::<_, { event_type::TIMEUPDATE }>;
        #[front]
        attribute ontoggle: EventHandler, get = handlers::window_handler::<{ event_type::TOGGLE }>, set = handlers::set_window_handler::<_, { event_type::TOGGLE }>;
        #[front]
        attribute ontransitioncancel: EventHandler, get = handlers::window_handler::<{ event_type::TRANSITIONCANCEL }>, set = handlers::set_window_handler::<_, { event_type::TRANSITIONCANCEL }>;
        #[front]
        attribute ontransitionend: EventHandler, get = handlers::window_handler::<{ event_type::TRANSITIONEND }>, set = handlers::set_window_handler::<_, { event_type::TRANSITIONEND }>;
        #[front]
        attribute ontransitionrun: EventHandler, get = handlers::window_handler::<{ event_type::TRANSITIONRUN }>, set = handlers::set_window_handler::<_, { event_type::TRANSITIONRUN }>;
        #[front]
        attribute ontransitionstart: EventHandler, get = handlers::window_handler::<{ event_type::TRANSITIONSTART }>, set = handlers::set_window_handler::<_, { event_type::TRANSITIONSTART }>;
        #[front]
        attribute onvolumechange: EventHandler, get = handlers::window_handler::<{ event_type::VOLUMECHANGE }>, set = handlers::set_window_handler::<_, { event_type::VOLUMECHANGE }>;
        #[front]
        attribute onwaiting: EventHandler, get = handlers::window_handler::<{ event_type::WAITING }>, set = handlers::set_window_handler::<_, { event_type::WAITING }>;
        #[front]
        attribute onwebkitanimationend: EventHandler, get = handlers::window_handler::<{ event_type::WEBKIT_ANIMATION_END }>, set = handlers::set_window_handler::<_, { event_type::WEBKIT_ANIMATION_END }>;
        #[front]
        attribute onwebkitanimationiteration: EventHandler, get = handlers::window_handler::<{ event_type::WEBKIT_ANIMATION_ITERATION }>, set = handlers::set_window_handler::<_, { event_type::WEBKIT_ANIMATION_ITERATION }>;
        #[front]
        attribute onwebkitanimationstart: EventHandler, get = handlers::window_handler::<{ event_type::WEBKIT_ANIMATION_START }>, set = handlers::set_window_handler::<_, { event_type::WEBKIT_ANIMATION_START }>;
        #[front]
        attribute onwebkittransitionend: EventHandler, get = handlers::window_handler::<{ event_type::WEBKIT_TRANSITION_END }>, set = handlers::set_window_handler::<_, { event_type::WEBKIT_TRANSITION_END }>;
        #[front]
        attribute onwheel: EventHandler, get = handlers::window_handler::<{ event_type::WHEEL }>, set = handlers::set_window_handler::<_, { event_type::WHEEL }>;

        // HTML's `WindowEventHandlers`.
        #[front]
        attribute onafterprint: EventHandler, get = handlers::window_handler::<{ event_type::AFTERPRINT }>, set = handlers::set_window_handler::<_, { event_type::AFTERPRINT }>;
        #[front]
        attribute onbeforeprint: EventHandler, get = handlers::window_handler::<{ event_type::BEFOREPRINT }>, set = handlers::set_window_handler::<_, { event_type::BEFOREPRINT }>;
        #[front]
        attribute onbeforeunload: EventHandler, get = handlers::window_handler::<{ event_type::BEFOREUNLOAD }>, set = handlers::set_window_handler::<_, { event_type::BEFOREUNLOAD }>;
        #[front]
        attribute onhashchange: EventHandler, get = handlers::window_handler::<{ event_type::HASHCHANGE }>, set = handlers::set_window_handler::<_, { event_type::HASHCHANGE }>;
        #[front]
        attribute onlanguagechange: EventHandler, get = handlers::window_handler::<{ event_type::LANGUAGECHANGE }>, set = handlers::set_window_handler::<_, { event_type::LANGUAGECHANGE }>;
        #[front]
        attribute onmessage: EventHandler, get = handlers::window_handler::<{ event_type::MESSAGE }>, set = handlers::set_window_handler::<_, { event_type::MESSAGE }>;
        #[front]
        attribute onmessageerror: EventHandler, get = handlers::window_handler::<{ event_type::MESSAGEERROR }>, set = handlers::set_window_handler::<_, { event_type::MESSAGEERROR }>;
        #[front]
        attribute onoffline: EventHandler, get = handlers::window_handler::<{ event_type::OFFLINE }>, set = handlers::set_window_handler::<_, { event_type::OFFLINE }>;
        #[front]
        attribute ononline: EventHandler, get = handlers::window_handler::<{ event_type::ONLINE }>, set = handlers::set_window_handler::<_, { event_type::ONLINE }>;
        #[front]
        attribute onpagehide: EventHandler, get = handlers::window_handler::<{ event_type::PAGEHIDE }>, set = handlers::set_window_handler::<_, { event_type::PAGEHIDE }>;
        #[front]
        attribute onpagereveal: EventHandler, get = handlers::window_handler::<{ event_type::PAGEREVEAL }>, set = handlers::set_window_handler::<_, { event_type::PAGEREVEAL }>;
        #[front]
        attribute onpageshow: EventHandler, get = handlers::window_handler::<{ event_type::PAGESHOW }>, set = handlers::set_window_handler::<_, { event_type::PAGESHOW }>;
        #[front]
        attribute onpageswap: EventHandler, get = handlers::window_handler::<{ event_type::PAGESWAP }>, set = handlers::set_window_handler::<_, { event_type::PAGESWAP }>;
        #[front]
        attribute onpopstate: EventHandler, get = handlers::window_handler::<{ event_type::POPSTATE }>, set = handlers::set_window_handler::<_, { event_type::POPSTATE }>;
        #[front]
        attribute onrejectionhandled: EventHandler, get = handlers::window_handler::<{ event_type::REJECTIONHANDLED }>, set = handlers::set_window_handler::<_, { event_type::REJECTIONHANDLED }>;
        #[front]
        attribute onstorage: EventHandler, get = handlers::window_handler::<{ event_type::STORAGE }>, set = handlers::set_window_handler::<_, { event_type::STORAGE }>;
        #[front]
        attribute onunhandledrejection: EventHandler, get = handlers::window_handler::<{ event_type::UNHANDLEDREJECTION }>, set = handlers::set_window_handler::<_, { event_type::UNHANDLEDREJECTION }>;
        #[front]
        attribute onunload: EventHandler, get = handlers::window_handler::<{ event_type::UNLOAD }>, set = handlers::set_window_handler::<_, { event_type::UNLOAD }>;
        // `[PutForwards=href]`.
        #[unforgeable]
        #[front]
        #[cross_origin(getter, setter)]
        attribute location: Location, get = window::location, set: NavigationUrl = window::set_location;
        attribute history: History, get = history::window_history;
        attribute navigator: Navigator, get = navigator::window_navigator;
        #[replaceable]
        attribute clientInformation: Navigator, get = navigator::window_navigator;
        attribute status: DomString, get = window::status, set = window::set_status;
        #[replaceable]
        attribute locationbar: BarProp, get = screen::locationbar;
        #[replaceable]
        attribute menubar: BarProp, get = screen::menubar;
        #[replaceable]
        attribute personalbar: BarProp, get = screen::personalbar;
        #[replaceable]
        attribute scrollbars: BarProp, get = screen::scrollbars;
        #[replaceable]
        attribute statusbar: BarProp, get = screen::statusbar;
        #[replaceable]
        attribute toolbar: BarProp, get = screen::toolbar;
        #[calls_script]
        method stop() = frame_ops::window_stop;
        // HTML's simple dialogs: the host asks the browser and waits.
        #[calls_script]
        method alert() = simple_dialogs::alert_empty;
        #[calls_script]
        method alert(message: DomString) = simple_dialogs::alert;
        #[calls_script]
        method confirm(message?: EmptyStringDefault) -> bool = simple_dialogs::confirm;
        #[calls_script]
        method prompt(message?: EmptyStringDefault, default?: EmptyStringDefault) -> Option<DomString> = simple_dialogs::prompt;
        // Opened by the host, waiting for the browser, the first time.
        #[calls_script]
        attribute localStorage: Option<Storage>, get = storage::local_storage;
        #[calls_script]
        attribute sessionStorage: Option<Storage>, get = storage::session_storage;
        attribute customElements: CustomElementRegistry, get = custom_elements::registry;
        attribute crypto: Crypto, get = crypto::window_crypto;
        attribute indexedDB: IDBFactory, get = indexed_db::window_indexed_db;
        #[front]
        method setTimeout(handler: TimerHandler, timeout?: i32, arguments?: Rest) -> i32 =
            timer::set_timeout;
        #[front]
        method setInterval(handler: TimerHandler, timeout?: i32, arguments?: Rest) -> i32 =
            timer::set_interval;
        method clearTimeout(id?: i32) = timer::clear_timer;
        method clearInterval(id?: i32) = timer::clear_timer;

        // HTML's animation frames (`AnimationFrameProvider`, WebIDL `unsigned long`
        // handles starting at 1).
        #[front]
        method requestAnimationFrame(callback: FrameRequestCallback) -> u32 =
            animation_frame::request_animation_frame;
        method cancelAnimationFrame(handle: u32) = animation_frame::cancel_animation_frame;

        // requestIdleCallback's.
        #[front]
        method requestIdleCallback(callback: IdleRequestCallback, options?: IdleRequestOptions) -> u32 =
            idle::request_idle_callback;
        method cancelIdleCallback(handle: u32) = idle::cancel_idle_callback;

        // Fetch's.
        #[front]
        method fetch(input: RequestInfo, init?: FetchRequestInit) -> FetchPromise = fetch::fetch;
        #[front]
        method createImageBitmap(
            image: ImageBitmapSource,
            options?: ImageBitmapOptions,
        ) -> PendingPromise<ImageBitmap> = canvas::create_image_bitmap;
        #[front]
        method createImageBitmap(
            image: ImageBitmapSource,
            sx: i32,
            sy: i32,
            sw: i32,
            sh: i32,
            options?: ImageBitmapOptions,
        ) -> PendingPromise<ImageBitmap> = canvas::create_image_bitmap_cropped;
        // HTML's window post message steps (`message.rs`).
        #[window]
        #[cross_origin]
        method postMessage(message: WindowMessage) = message::window_post_message;
        // HTML's: the value serialized with its options' transfer list (the
        // argument after it, which `CloneValue` reads), then deserialized
        // in this realm.
        method structuredClone(value: CloneValue) -> Cloned = crypto::structured_clone;
        // HTML's base64 utility methods.
        method btoa(data: DomString) -> DomString = window_or_worker_global_scope::btoa;
        method atob(data: DomString) -> DomString = window_or_worker_global_scope::atob;
        // `WindowOrWorkerGlobalScope`'s: its realm's origin, serialized, and
        // whether it has the cross-origin isolated capability.
        #[replaceable]
        attribute origin: DomString, get = window_or_worker_global_scope::origin;
        attribute isSecureContext: bool, get = window_or_worker_global_scope::is_secure_context;
        attribute crossOriginIsolated: bool, get = window_or_worker_global_scope::cross_origin_isolated;
        attribute originAgentCluster: bool, get = window_or_worker_global_scope::origin_agent_cluster;
        // HTML's `Window.prototype.close` / `closed` (cross-origin accessible).
        #[cross_origin]
        method close(caller?: FocusCaller) = frame::close;
        #[cross_origin]
        attribute closed: bool, get = frame::closed;
        #[replaceable]
        attribute performance: Performance, get = performance::window_performance;

        // CSSOM View's: the viewport. WebIDL `long`.
        #[replaceable]
        attribute innerWidth: i32, get = geometry::inner_width;
        #[replaceable]
        attribute innerHeight: i32, get = geometry::inner_height;
        #[replaceable]
        attribute scrollX: f64, get = geometry::scroll_x;
        #[replaceable]
        attribute pageXOffset: f64, get = geometry::scroll_x;
        #[replaceable]
        attribute scrollY: f64, get = geometry::scroll_y;
        #[replaceable]
        attribute pageYOffset: f64, get = geometry::scroll_y;
        #[replaceable]
        attribute screen: Screen, get = screen::window_screen;
        #[replaceable]
        attribute visualViewport: Option<VisualViewport>, get = screen::window_visual_viewport;
        #[replaceable]
        attribute screenX: i32, get = geometry::screen_x;
        #[replaceable]
        attribute screenLeft: i32, get = geometry::screen_x;
        #[replaceable]
        attribute screenY: i32, get = geometry::screen_y;
        #[replaceable]
        attribute screenTop: i32, get = geometry::screen_y;
        // The browser window's.
        #[replaceable]
        attribute outerWidth: i32, get = geometry::outer_width;
        #[replaceable]
        attribute outerHeight: i32, get = geometry::outer_height;
        #[replaceable]
        attribute devicePixelRatio: f64, get = geometry::device_pixel_ratio;
        // CSSOM View's: a new list each call.
        method matchMedia(query: DomString) -> MediaQueryList = media_query_list::match_media;
        // CSSOM's: a new declaration each call, live.
        method getComputedStyle(elt: Element, pseudoElt?: Option<DomString>) -> CSSStyleProperties =
            computed_style::get_computed_style;
        method scroll(options?: ScrollToOptions) -> PromiseOfUndefined = scroll::window_scroll_to;
        method scroll(x: UnrestrictedDouble, y: UnrestrictedDouble) -> PromiseOfUndefined = scroll::window_scroll_to_xy;
        method scrollTo(options?: ScrollToOptions) -> PromiseOfUndefined = scroll::window_scroll_to;
        method scrollTo(x: UnrestrictedDouble, y: UnrestrictedDouble) -> PromiseOfUndefined = scroll::window_scroll_to_xy;
        method scrollBy(options?: ScrollToOptions) -> PromiseOfUndefined = scroll::window_scroll_by;
        method scrollBy(x: UnrestrictedDouble, y: UnrestrictedDouble) -> PromiseOfUndefined = scroll::window_scroll_by_xy;
        // The Selection API's.
        method getSelection() -> Option<Selection> = selection::window_get_selection;
    }

    interface Screen [type = dom::Screen] {
        attribute availWidth: i32, get = screen::avail_width;
        attribute availHeight: i32, get = screen::avail_height;
        attribute availLeft: i32, get = screen::avail_left;
        attribute availTop: i32, get = screen::avail_top;
        attribute width: i32, get = screen::width;
        attribute height: i32, get = screen::height;
        attribute colorDepth: u32, get = screen::color_depth;
        attribute pixelDepth: u32, get = screen::pixel_depth;
        attribute orientation: ScreenOrientation, get = screen::orientation;
    }

    interface ScreenOrientation : EventTarget [type = ScreenOrientationObject] {
        method lock(orientation: DomString) -> PromiseOfUndefined = screen::orientation_lock;
        method unlock() = screen::orientation_unlock;
        attribute r#type: DomString, get = screen::orientation_type;
        attribute angle: u16, get = screen::orientation_angle;
        #[front]
        attribute onchange: EventHandler, get = handlers::port_handler::<{ event_type::CHANGE }>, set = handlers::set_port_handler::<_, { event_type::CHANGE }>;
    }

    interface BarProp [type = dom::BarProp] {
        attribute visible: bool, get = screen::bar_prop_visible;
    }

    interface VisualViewport : EventTarget [type = VisualViewportObject] {
        attribute offsetLeft: f64, get = screen::visual_viewport_offset_left;
        attribute offsetTop: f64, get = screen::visual_viewport_offset_top;
        attribute pageLeft: f64, get = screen::visual_viewport_page_left;
        attribute pageTop: f64, get = screen::visual_viewport_page_top;
        attribute width: f64, get = screen::visual_viewport_width;
        attribute height: f64, get = screen::visual_viewport_height;
        attribute scale: f64, get = screen::visual_viewport_scale;
        #[front]
        attribute onresize: EventHandler, get = handlers::port_handler::<{ event_type::RESIZE }>, set = handlers::set_port_handler::<_, { event_type::RESIZE }>;
        #[front]
        attribute onscroll: EventHandler, get = handlers::port_handler::<{ event_type::SCROLL }>, set = handlers::set_port_handler::<_, { event_type::SCROLL }>;
        #[front]
        attribute onscrollend: EventHandler, get = handlers::port_handler::<{ event_type::SCROLLEND }>, set = handlers::set_port_handler::<_, { event_type::SCROLLEND }>;
    }

    interface Location [type = dom::Location] {
        #[unforgeable]
        #[front]
        #[cross_origin(setter)]
        attribute href: DomString, get = location::href, set: NavigationUrl = location::set_href;
        #[unforgeable]
        attribute origin: DomString, get = location::origin;
        #[unforgeable]
        attribute protocol: DomString, get = location::protocol, set = location::set_protocol;
        #[unforgeable]
        attribute host: DomString, get = location::host, set = location::set_host;
        #[unforgeable]
        attribute hostname: DomString, get = location::hostname, set = location::set_hostname;
        #[unforgeable]
        attribute port: DomString, get = location::port, set = location::set_port;
        #[unforgeable]
        attribute pathname: DomString, get = location::pathname, set = location::set_pathname;
        #[unforgeable]
        attribute search: DomString, get = location::search, set = location::set_search;
        #[unforgeable]
        attribute hash: DomString, get = location::hash, set = location::set_hash;
        #[unforgeable]
        #[front]
        method assign(url: NavigationUrl) = location::set_href;
        #[unforgeable]
        #[front]
        #[cross_origin]
        method replace(url: NavigationUrl) = location::replace;
        #[unforgeable]
        method reload() = location::reload;
        #[unforgeable]
        method toString() -> DomString = location::href;
    }

    interface Navigator [type = dom::Navigator] {
        // NavigatorID
        attribute appCodeName: DomString, get = navigator::app_code_name;
        attribute appName: DomString, get = navigator::app_name;
        attribute appVersion: DomString, get = navigator::app_version;
        attribute platform: DomString, get = navigator::platform;
        attribute product: DomString, get = navigator::product;
        attribute productSub: DomString, get = navigator::product_sub;
        attribute userAgent: DomString, get = navigator::user_agent;
        attribute vendor: DomString, get = navigator::vendor;
        attribute vendorSub: DomString, get = navigator::vendor_sub;
        // NavigatorLanguage
        attribute language: DomString, get = navigator::language;
        attribute languages: Strings, get = navigator::languages;
        // NavigatorOnLine
        attribute onLine: bool, get = navigator::on_line;
        // NavigatorCookies
        #[calls_script]
        attribute cookieEnabled: bool, get = cookie::cookie_enabled;
        // NavigatorConcurrentHardware
        attribute hardwareConcurrency: u32, get = navigator::hardware_concurrency;
        // Pointer Events Level 3
        attribute maxTouchPoints: i32, get = navigator::max_touch_points;
        // NavigatorAutomationInformation (WebDriver's)
        attribute webdriver: bool, get = navigator::webdriver;
        // NavigatorPlugins (HTML §8.9.1.5): `[SameObject]` on `plugins` and
        // `mimeTypes`.
        attribute plugins: PluginArray, get = navigator::plugins;
        attribute mimeTypes: MimeTypeArray, get = navigator::mime_types;
        attribute pdfViewerEnabled: bool, get = navigator::pdf_viewer_enabled;
        method javaEnabled() -> bool = navigator::java_enabled;
        // W3C Beacon API (`Navigator.sendBeacon`).
        #[front]
        method sendBeacon(url: DomString, data?: NullableBody) -> bool = fetch::send_beacon;
        // HTML's `NavigatorUserActivation`; `[SameObject]`.
        attribute userActivation: UserActivation, get = navigator::user_activation;
        // The other specs' partials Chrome has on the desktop, each
        // `[SameObject]`: Network Information's, Geolocation's,
        // Permissions', Screen Wake Lock's, and `scheduling`
        // (`isInputPending`'s).
        attribute connection: NetworkInformation, get = navigator::connection;
        attribute geolocation: Geolocation, get = geolocation::navigator_geolocation;
        attribute permissions: Permissions, get = permissions::navigator_permissions;
        #[secure_context]
        attribute clipboard: Clipboard, get = navigator_clipboard::navigator_clipboard;
        #[secure_context]
        attribute storage: StorageManager, get = storage_manager::navigator_storage;
        #[secure_context]
        attribute wakeLock: WakeLock, get = wake_lock::navigator_wake_lock;
        #[secure_context]
        attribute userAgentData: NavigatorUAData, get = navigator::navigator_user_agent_data;
        attribute scheduling: Scheduling, get = navigator::scheduling;
    }

    // User-Agent Client Hints (`NavigatorUAData`), exposed on Window and
    // Dedicated/SharedWorker (`[SecureContext]` sits on `userAgentData`).
    #[exposed(Window, Worker)]
    interface NavigatorUAData [type = dom::NavigatorUAData] {
        attribute brands: UaBrands, get = navigator::ua_data_brands;
        attribute mobile: bool, get = navigator::ua_data_mobile;
        attribute platform: DomString, get = navigator::ua_data_platform;
        method getHighEntropyValues(hints: StringSequence) -> UaDataValuesPromise =
            navigator::ua_data_get_high_entropy_values;
        method toJSON() -> UaLowEntropyJson = navigator::ua_data_to_json;
    }

    // HTML §8.9.1.5 `PluginArray` (`[LegacyUnenumerableNamedProperties]`).
    interface PluginArray [type = dom::PluginArray] {
        method refresh() = navigator::plugin_array_refresh;
        // WebIDL `unsigned long`.
        attribute length: u32, get = navigator::plugin_array_length;
        #[indexed]
        method item(index: u32) -> Option<Plugin> = navigator::plugin_array_item;
        method namedItem(name: DomString) -> Option<Plugin> = navigator::plugin_array_named_item;
        #[named(getter)]
        method namedGetter(name: DomString) -> Option<Plugin> = navigator::plugin_array_named_item;
    }

    // HTML §8.9.1.5 `MimeTypeArray` (`[LegacyUnenumerableNamedProperties]`).
    interface MimeTypeArray [type = dom::MimeTypeArray] {
        // WebIDL `unsigned long`.
        attribute length: u32, get = navigator::mime_type_array_length;
        #[indexed]
        method item(index: u32) -> Option<MimeType> = navigator::mime_type_array_item;
        method namedItem(name: DomString) -> Option<MimeType> =
            navigator::mime_type_array_named_item;
        #[named(getter)]
        method namedGetter(name: DomString) -> Option<MimeType> =
            navigator::mime_type_array_named_item;
    }

    // HTML §8.9.1.5 `Plugin` (`[LegacyUnenumerableNamedProperties]`).
    interface Plugin [type = dom::Plugin] {
        attribute name: DomString, get = navigator::plugin_name;
        attribute description: DomString, get = navigator::plugin_description;
        attribute filename: DomString, get = navigator::plugin_filename;
        // WebIDL `unsigned long`.
        attribute length: u32, get = navigator::plugin_length;
        #[indexed]
        method item(index: u32) -> Option<MimeType> = navigator::plugin_item;
        method namedItem(name: DomString) -> Option<MimeType> = navigator::plugin_named_item;
        #[named(getter)]
        method namedGetter(name: DomString) -> Option<MimeType> = navigator::plugin_named_item;
    }

    // HTML §8.9.1.5 `MimeType`.
    interface MimeType [type = dom::MimeType] {
        attribute r#type: DomString, get = navigator::mime_type_type;
        attribute description: DomString, get = navigator::mime_type_description;
        attribute suffixes: DomString, get = navigator::mime_type_suffixes;
        attribute enabledPlugin: Plugin, get = navigator::mime_type_enabled_plugin;
    }

    // DOM's: a controller makes its signal and aborts it.
    #[exposed(Window, Worker)]
    interface AbortController [type = dom::AbortController] {
        #[front]
        constructor() = abort::construct;
        attribute signal: AbortSignal, get = abort::signal;
        #[front]
        #[then_script]
        method abort(reason?: AbortReason) = abort::abort;
    }

    // Its static members first, as in Blink's `abort_signal.idl`.
    #[exposed(Window, Worker)]
    interface AbortSignal : EventTarget [type = AbortSignalObject] {
        #[static_method]
        #[front]
        method abort(reason?: AbortReason) -> AbortSignal = abort::abort_signal;
        #[static_method]
        #[front]
        method timeout(milliseconds: EnforcedU64) -> AbortSignal = abort::timeout;
        #[static_method]
        #[front]
        method any(signals: AbortSignals) -> AbortSignal = abort::any;
        attribute aborted: bool, get = abort::aborted;
        attribute reason: AnyOrUndefined, get = abort::reason;
        method throwIfAborted() = abort::throw_if_aborted;
        #[front]
        attribute onabort: EventHandler, get = handlers::port_handler::<{ event_type::ABORT }>, set = handlers::set_port_handler::<_, { event_type::ABORT }>;
    }

    // Fetch's: a header list and its guard, its pairs sorted and combined.
    #[exposed(Window, Worker)]
    interface Headers [type = dom::Headers] {
        constructor(init?: HeaderPairs) = headers::construct;
        method append(name: ByteString, value: ByteString) = headers::append;
        method delete(name: ByteString) = headers::delete;
        method get(name: ByteString) -> Option<DomString> = headers::get;
        method getSetCookie() -> Strings = headers::get_set_cookie;
        method has(name: ByteString) -> bool = headers::has;
        method set(name: ByteString, value: ByteString) = headers::set;
        #[pairs]
        method iterableEntry(index: u32) -> Strings = headers::pair;
    }

    // Fetch's: each enum member a string, checked as `Request`'s
    // constructor reads it; `window` must be null.
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary RequestInit {
        method: Option<String> = None,
        headers: Option<HeadersMember> = None,
        body: Option<BodyMember<T::Node>> = None,
        referrer: Option<String> = None,
        referrerPolicy: Option<String> = None,
        mode: Option<String> = None,
        credentials: Option<String> = None,
        cache: Option<String> = None,
        redirect: Option<String> = None,
        integrity: Option<String> = None,
        keepalive: Option<bool> = None,
        signal: Option<SignalMember<T::Node>> = None,
        duplex: Option<String> = None,
        priority: Option<String> = None,
        window: Option<IsNull> = None,
    }

    // `statusText` a `ByteString`, checked as a reason phrase.
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary ResponseInit {
        status: u16 = 200,
        statusText: String = String::new(),
        headers: Option<HeadersMember> = None,
    }

    // Fetch's; the body mixin's members after its own, as in Blink's
    // `request.idl`.
    #[exposed(Window, Worker)]
    interface Request [type = dom::Request] {
        #[front]
        constructor(input: RequestInfo, init?: FetchRequestInit) = request::construct;
        attribute method: DomString, get = request::method;
        attribute url: DomString, get = request::url;
        attribute headers: Headers, get = request::headers;
        attribute destination: DomString, get = request::destination;
        attribute referrer: DomString, get = request::referrer;
        attribute referrerPolicy: DomString, get = request::referrer_policy;
        attribute mode: DomString, get = request::mode;
        attribute credentials: DomString, get = request::credentials;
        attribute cache: DomString, get = request::cache;
        attribute redirect: DomString, get = request::redirect;
        attribute integrity: DomString, get = request::integrity;
        attribute keepalive: bool, get = request::keepalive;
        attribute isReloadNavigation: bool, get = request::not_navigation;
        attribute isHistoryNavigation: bool, get = request::not_navigation;
        attribute signal: AbortSignal, get = request::signal;
        attribute duplex: DomString, get = request::duplex;
        #[calls_script]
        method clone() -> Request = request::clone;
        #[calls_script]
        attribute bodyUsed: bool, get = request::body_used;
        #[calls_script]
        method arrayBuffer() -> BodyPromiseArrayBuffer = request::array_buffer;
        #[calls_script]
        method blob() -> BodyPromiseBlob = request::blob;
        #[calls_script]
        method bytes() -> BodyPromiseUint8Array = request::bytes;
        #[calls_script]
        method formData() -> BodyPromiseFormData = request::form_data;
        #[calls_script]
        method json() -> BodyPromiseJson = request::json;
        #[calls_script]
        method text() -> BodyPromiseString = request::text;
    }

    #[exposed(Window, Worker)]
    interface Response [type = dom::Response] {
        #[front]
        constructor(body?: NullableBody, init?: FetchResponseInit) = response::construct;
        #[static_method]
        #[front]
        method error() -> Response = response::error;
        #[static_method]
        #[front]
        method redirect(url: DomString, status?: U16Default302) -> Response = response::redirect;
        #[static_method]
        #[front]
        method json(data: JsonData, init?: ResponseInit) -> Response = response::json_static;
        attribute r#type: DomString, get = response::response_type;
        attribute url: DomString, get = response::url;
        attribute redirected: bool, get = response::redirected;
        attribute status: u16, get = response::status;
        attribute ok: bool, get = response::ok;
        attribute statusText: DomString, get = response::status_text;
        attribute headers: Headers, get = response::headers;
        #[calls_script]
        method clone() -> Response = response::clone;
        #[calls_script]
        attribute bodyUsed: bool, get = response::body_used;
        #[calls_script]
        method arrayBuffer() -> BodyPromiseArrayBuffer = response::array_buffer;
        #[calls_script]
        method blob() -> BodyPromiseBlob = response::blob;
        #[calls_script]
        method bytes() -> BodyPromiseUint8Array = response::bytes;
        #[calls_script]
        method formData() -> BodyPromiseFormData = response::form_data;
        #[calls_script]
        method json() -> BodyPromiseJson = response::json;
        #[calls_script]
        method text() -> BodyPromiseString = response::text;
    }

    // requestIdleCallback's: 0 is no timeout.
    dictionary IdleRequestOptions {
        timeout: u32 = 0,
    }

    // What an idle callback gets.
    interface IdleDeadline [type = dom::IdleDeadline] {
        method timeRemaining() -> f64 = idle::time_remaining;
        attribute didTimeout: bool, get = idle::did_timeout;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary IsInputPendingOptions {
        includeContinuous: bool = false,
    }

    // A navigator's `scheduling`, which tells whether input waits that its
    // window may know of.
    interface Scheduling [type = dom::Scheduling] {
        #[calls_script]
        method isInputPending(isInputPendingOptions?: IsInputPendingOptions) -> bool = navigator::is_input_pending;
    }

    // A window's `localStorage`: its area's items, the keys also named
    // properties (not overriding the members).
    interface Storage [type = dom::Storage] {
        attribute length: u32, get = storage::length;
        method key(index: u32) -> Option<DomString> = storage::key;
        method getItem(key: DomString) -> Option<DomString> = storage::get_item;
        #[front]
        method setItem(key: DomString, value: DomString) = storage::set_item;
        #[front]
        method removeItem(key: DomString) = storage::remove_item;
        #[front]
        method clear() = storage::clear;
        #[named(getter)]
        method getter(key: DomString) -> Option<DomString> = storage::get_item;
        #[front]
        #[named(setter)]
        method setter(key: DomString, value: DomString) = storage::set_item;
        #[front]
        #[named(deleter)]
        method deleter(key: DomString) = storage::remove_item;
        #[named(names)]
        method names() -> Strings = storage::names;
    }

    // A `storage` event: what changed in an area, and where.
    interface StorageEvent : Event [type = StorageEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: StorageEventInit) = storage::construct_storage_event;
        attribute key: Option<DomString>, get = storage::event_key;
        attribute oldValue: Option<DomString>, get = storage::event_old_value;
        attribute newValue: Option<DomString>, get = storage::event_new_value;
        attribute url: DomString, get = storage::event_url;
        attribute storageArea: Option<Storage>, get = storage::event_storage_area;
        method initStorageEvent(
            r#type: DomString,
            bubbles?: bool,
            cancelable?: bool,
            key?: Option<DomString>,
            oldValue?: Option<DomString>,
            newValue?: Option<DomString>,
            url?: EmptyStringDefault,
            storageArea?: Option<Storage>,
        ) = storage::init_storage_event;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary StorageEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        key: Option<String> = None,
        oldValue: Option<String> = None,
        newValue: Option<String> = None,
        url: String = String::new(),
        storageArea: Option<StorageAreaObject<T::Node>> = None,
    }

    // CSP's event of a violation: what a policy refused, and which policy.
    #[exposed(Window, Worker)]
    interface SecurityPolicyViolationEvent : Event [type = SecurityPolicyViolationEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: SecurityPolicyViolationEventInit) =
            csp::construct_violation_event;
        attribute documentURI: DomString, get = csp::document_uri;
        attribute referrer: DomString, get = csp::referrer;
        attribute blockedURI: DomString, get = csp::blocked_uri;
        attribute effectiveDirective: DomString, get = csp::effective_directive;
        attribute violatedDirective: DomString, get = csp::violated_directive;
        attribute originalPolicy: DomString, get = csp::original_policy;
        attribute sourceFile: DomString, get = csp::source_file;
        attribute sample: DomString, get = csp::sample;
        attribute disposition: DomString, get = csp::disposition;
        attribute statusCode: u16, get = csp::status_code;
        attribute lineNumber: u32, get = csp::line_number;
        attribute columnNumber: u32, get = csp::column_number;
    }

    // `disposition`: `SecurityPolicyViolationEventDisposition`'s value,
    // checked by the constructor.
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary SecurityPolicyViolationEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        documentURI: String = String::new(),
        referrer: String = String::new(),
        blockedURI: String = String::new(),
        violatedDirective: String = String::new(),
        effectiveDirective: String = String::new(),
        originalPolicy: String = String::new(),
        sourceFile: String = String::new(),
        sample: String = String::new(),
        disposition: String = String::from("enforce"),
        statusCode: u16 = 0,
        lineNumber: u32 = 0,
        columnNumber: u32 = 0,
    }

    // Network Information's `connection`, with the members Chrome has on
    // the desktop (not `type`, `downlinkMax` and `ontypechange`, which it
    // has on Android and ChromeOS only), `onchange` first as in Blink's
    // `network_information.idl`.
    #[exposed(Window, Worker)]
    interface NetworkInformation : EventTarget [type = NetworkInformationObject] {
        #[front]
        attribute onchange: EventHandler, get = handlers::port_handler::<{ event_type::CHANGE }>, set = handlers::set_port_handler::<_, { event_type::CHANGE }>;
        // WebIDL's `EffectiveConnectionType`, as a string.
        attribute effectiveType: DomString, get = navigator::effective_type;
        // WebIDL's `Millisecond`, an `unsigned long long`: always 0.
        attribute rtt: u32, get = navigator::rtt;
        // WebIDL's `Megabit`, an `unrestricted double`.
        attribute downlink: f64, get = navigator::downlink;
        attribute saveData: bool, get = navigator::save_data;
    }

    // Geolocation's: `timeout` and `maximumAge` are `[Clamp] unsigned
    // long`s, clamped by `geolocation`.
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary PositionOptions {
        enableHighAccuracy: bool = false,
        timeout: Option<f64> = None,
        maximumAge: Option<f64> = None,
    }

    // A navigator's `geolocation`, which answers every request as Chrome
    // does when the user denies the permission; its operations in
    // Chrome's order (by name).
    interface Geolocation [type = dom::Geolocation] {
        method clearWatch(watchId: i32) = geolocation::clear_watch;
        #[front]
        method getCurrentPosition(successCallback: PositionCallback, errorCallback?: PositionErrorCallback, options?: PositionOptions) =
            geolocation::get_current_position;
        #[front]
        method watchPosition(successCallback: PositionCallback, errorCallback?: PositionErrorCallback, options?: PositionOptions) -> i32 =
            geolocation::watch_position;
    }

    // None is ever made (machopo has no position), but the interfaces are
    // there, as Chrome's.
    #[secure_context]
    interface GeolocationPosition [type = NoPositionObject] {
        attribute coords: GeolocationCoordinates, get = geolocation::no_coords;
        // WebIDL's `EpochTimeStamp`, an `unsigned long long`.
        attribute timestamp: f64, get = geolocation::no_position;
        method toJSON() -> AnyOrNull = geolocation::no_json;
    }

    #[secure_context]
    interface GeolocationCoordinates [type = NoPositionObject] {
        attribute latitude: f64, get = geolocation::no_position;
        attribute longitude: f64, get = geolocation::no_position;
        attribute altitude: Option<f64>, get = geolocation::no_optional;
        attribute accuracy: f64, get = geolocation::no_position;
        attribute altitudeAccuracy: Option<f64>, get = geolocation::no_optional;
        attribute heading: Option<f64>, get = geolocation::no_optional;
        attribute speed: Option<f64>, get = geolocation::no_optional;
        method toJSON() -> AnyOrNull = geolocation::no_json;
    }

    // The attributes before the constants, in Chrome's order.
    interface GeolocationPositionError [type = dom::GeolocationPositionError] {
        attribute code: u16, get = geolocation::error_code;
        attribute message: DomString, get = geolocation::error_message;
        const PERMISSION_DENIED: u32 = 1;
        const POSITION_UNAVAILABLE: u32 = 2;
        const TIMEOUT: u32 = 3;
    }

    // A navigator's `wakeLock`, which grants every request of a visible
    // page; `screen` locks only.
    #[secure_context]
    interface WakeLock [type = dom::WakeLock] {
        method request(r#type?: OptionalString) -> PendingPromise<WakeLockSentinel> = wake_lock::request;
    }

    // Its members in Chrome's order.
    #[secure_context]
    interface WakeLockSentinel : EventTarget [type = WakeLockSentinelObject] {
        #[front]
        attribute onrelease: EventHandler, get = handlers::port_handler::<{ event_type::RELEASE }>, set = handlers::set_port_handler::<_, { event_type::RELEASE }>;
        attribute released: bool, get = wake_lock::released;
        // WebIDL's `WakeLockType`, as a string.
        attribute r#type: DomString, get = wake_lock::sentinel_type;
        #[calls_script]
        method release() -> PromiseOfUndefined = wake_lock::release;
    }

    // A navigator's `permissions`, a window's or a worker's.
    #[exposed(Window, Worker)]
    interface Permissions [type = dom::Permissions] {
        #[calls_script]
        method query(permissionDesc: QueriedPermission) -> PromiseOfPermissionStatus = permissions::query;
    }

    // A navigator's `clipboard`, its plain text. Its members in Chrome's
    // order.
    #[secure_context]
    interface Clipboard : EventTarget [type = ClipboardObject] {
        #[calls_script]
        method readText() -> PendingPromiseOfString = navigator_clipboard::read_text;
        #[calls_script]
        method writeText(data: DomString) -> PendingPromiseOfUndefined = navigator_clipboard::write_text;
    }

    // Its members in Chrome's order.
    #[exposed(Window, Worker)]
    interface PermissionStatus : EventTarget [type = PermissionStatusObject] {
        attribute name: DomString, get = permissions::status_name;
        // WebIDL's `PermissionState`, as a string.
        attribute state: DomString, get = permissions::status_state;
        #[front]
        attribute onchange: EventHandler, get = handlers::port_handler::<{ event_type::CHANGE }>, set = handlers::set_port_handler::<_, { event_type::CHANGE }>;
    }

    // A navigator's `storage`, a window's or a worker's. Its members in
    // Chrome's order.
    #[secure_context]
    #[exposed(Window, Worker)]
    interface StorageManager [type = dom::StorageManager] {
        #[front]
        method estimate() -> PromiseOfStorageEstimate = storage_manager::estimate;
        method persisted() -> PendingPromiseOfBool = storage_manager::persisted;
        #[exposed(Window)]
        method persist() -> PendingPromiseOfBool = storage_manager::persist;
    }

    // Notifications', none of which is shown. Its members in Chrome's order.
    #[exposed(Window, Worker)]
    interface Notification : EventTarget [type = NotificationObject] {
        #[front]
        constructor(title: DomString, options?: NotificationOptions) = notification::construct;
        // WebIDL's `NotificationPermission`, as a string.
        #[static_method]
        attribute permission: DomString, get = notification::permission;
        #[static_method]
        attribute maxActions: u32, get = notification::max_actions;
        #[static_method]
        #[front]
        #[exposed(Window)]
        method requestPermission(deprecatedCallback?: NotificationPermissionCallback) -> PromiseOfNotificationPermission =
            notification::request_permission;
        #[front]
        attribute onclick: EventHandler, get = handlers::port_handler::<{ event_type::CLICK }>, set = handlers::set_port_handler::<_, { event_type::CLICK }>;
        #[front]
        attribute onshow: EventHandler, get = handlers::port_handler::<{ event_type::SHOW }>, set = handlers::set_port_handler::<_, { event_type::SHOW }>;
        #[front]
        attribute onerror: EventHandler, get = handlers::port_handler::<{ event_type::ERROR }>, set = handlers::set_port_handler::<_, { event_type::ERROR }>;
        #[front]
        attribute onclose: EventHandler, get = handlers::port_handler::<{ event_type::CLOSE }>, set = handlers::set_port_handler::<_, { event_type::CLOSE }>;
        attribute title: DomString, get = notification::title;
        // WebIDL's `NotificationDirection`, as a string.
        attribute dir: DomString, get = notification::dir;
        attribute lang: DomString, get = notification::lang;
        attribute body: DomString, get = notification::body;
        attribute tag: DomString, get = notification::tag;
        attribute icon: DomString, get = notification::icon;
        attribute badge: DomString, get = notification::badge;
        attribute vibrate: Numbers, get = notification::vibrate;
        attribute timestamp: f64, get = notification::timestamp;
        attribute renotify: bool, get = notification::renotify;
        attribute silent: NullableBoolean, get = notification::silent;
        attribute requireInteraction: bool, get = notification::require_interaction;
        // `any`: structured-serialized, each read the same object.
        attribute data: NotificationDataValue, get = notification::data;
        // WebIDL's `FrozenArray<NotificationAction>`, always empty.
        attribute actions: FrozenStrings, get = notification::actions;
        method close() = notification::close;
        attribute image: DomString, get = notification::image;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary NotificationOptions {
        actions: Option<Vec<String>> = None,
        badge: Option<PresentString> = None,
        body: String = String::new(),
        data: Option<Serialized> = None,
        dir: Direction = Direction::AUTO,
        icon: Option<PresentString> = None,
        image: Option<PresentString> = None,
        lang: String = String::new(),
        renotify: bool = false,
        requireInteraction: bool = false,
        silent: NullableBool = NullableBool(None),
        tag: String = String::new(),
        timestamp: Option<EpochTimeStamp> = None,
        vibrate: Option<VibratePattern> = None,
    }

    // What `query()`'s argument is converted to: its name (WebIDL's
    // required member, which `QueriedPermission` asks for), then, of the
    // names that have more, their own descriptor, which inherits the name.
    dictionary PermissionDescriptor {
        name: Option<PresentString> = None,
    }

    // Those of its own alone: a dictionary's members are read in one order
    // here, and an inherited one goes first (`permissions::read_descriptor`).
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary PushPermissionDescriptor {
        userVisibleOnly: bool = false,
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary FullscreenPermissionDescriptor {
        allowWithoutGesture: bool = false,
    }

    dictionary MidiPermissionDescriptor {
        sysex: bool = false,
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary CameraDevicePermissionDescriptor {
        panTiltZoom: bool = false,
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary ClipboardPermissionDescriptor {
        allowWithoutGesture: bool = false,
        allowWithoutSanitization: bool = false,
    }

    // HR-Time's, a window's or a worker's: an event target of its own, on
    // its document's timeline or its worker's; Performance Timeline's and
    // User Timing's partials, and Resource Timing's.
    #[exposed(Window, Worker)]
    interface Performance : EventTarget [type = PerformanceObject] {
        method now() -> f64 = performance::now;
        attribute timeOrigin: f64, get = performance::time_origin;
        method getEntries() -> Sequence<PerformanceEntry> = performance::get_entries;
        method getEntriesByType(r#type: DomString) -> Sequence<PerformanceEntry> = performance::get_entries_by_type;
        method getEntriesByName(name: DomString, r#type?: OptionalString) -> Sequence<PerformanceEntry> = performance::get_entries_by_name;
        method mark(markName: DomString, markOptions?: PerformanceMarkOptions) -> PerformanceMark = performance::mark;
        method clearMarks(markName?: OptionalString) = performance::clear_marks;
        method measure(measureName: DomString, startOrMeasureOptions?: MeasureStart, endMark?: OptionalString) -> PerformanceMeasure = performance::measure;
        method clearMeasures(measureName?: OptionalString) = performance::clear_measures;
        method clearResourceTimings() = performance::clear_resource_timings;
        method setResourceTimingBufferSize(maxSize: u32) = performance::set_resource_timing_buffer_size;
        #[front]
        attribute onresourcetimingbufferfull: EventHandler, get = handlers::port_handler::<{ event_type::RESOURCETIMINGBUFFERFULL }>, set = handlers::set_port_handler::<_, { event_type::RESOURCETIMINGBUFFERFULL }>;
        // Navigation Timing's, the same each time: a document's, so a
        // window's alone.
        #[exposed(Window)]
        attribute timing: PerformanceTiming, get = performance::timing;
        #[exposed(Window)]
        attribute navigation: PerformanceNavigation, get = performance::navigation;
        method toJSON() -> JsonObject = performance::to_json;
    }

    // One `dom` type for every kind, as `Event` is.
    #[exposed(Window, Worker)]
    interface PerformanceEntry [type = PerformanceEntryObject] {
        attribute name: DomString, get = performance::name;
        attribute entryType: DomString, get = performance::entry_type;
        attribute startTime: f64, get = performance::start_time;
        attribute duration: f64, get = performance::duration;
        attribute navigationId: u32, get = performance::navigation_id;
        // Of every kind of entry: each has the members of its own.
        method toJSON() -> JsonObject = performance::entry_to_json;
    }

    #[exposed(Window, Worker)]
    interface PerformanceMark : PerformanceEntry [type = PerformanceMarkObject] {
        #[front]
        constructor(markName: DomString, markOptions?: PerformanceMarkOptions) = performance::construct_mark;
        // `any`: structured-serialized, each read the same object.
        attribute detail: EntryDetail, get = performance::detail;
    }

    #[exposed(Window, Worker)]
    interface PerformanceMeasure : PerformanceEntry [type = PerformanceMeasureObject] {
        attribute detail: EntryDetail, get = performance::detail;
    }

    // A missing `detail` is `null`.
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary PerformanceMarkOptions {
        detail: Option<Serialized> = None,
        startTime: Option<f64> = None,
    }

    dictionary PerformanceMeasureOptions {
        detail: Option<Serialized> = None,
        start: Option<StringOrNumber> = None,
        duration: Option<f64> = None,
        end: Option<StringOrNumber> = None,
    }

    // JS's only (a guest reads the timeline). The methods in Chrome's
    // order.
    #[exposed(Window, Worker)]
    interface PerformanceObserver [type = dom::PerformanceObserver] {
        #[front]
        constructor(callback: PerformanceObserverCallback) = performance::construct_observer;
        method disconnect() = performance::disconnect;
        method observe(options?: PerformanceObserverInit) = performance::observe;
        method takeRecords() -> Sequence<PerformanceEntry> = performance::take_records;
        #[static_method]
        attribute supportedEntryTypes: FrozenStrings, get = performance::supported_entry_types;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary PerformanceObserverInit {
        entryTypes: Option<Vec<String>> = None,
        r#type: Option<String> = None,
        buffered: Option<bool> = None,
    }

    // What an observer delivers, in `startTime` order.
    #[exposed(Window, Worker)]
    interface PerformanceObserverEntryList [type = dom::PerformanceObserverEntryList] {
        method getEntries() -> Sequence<PerformanceEntry> = performance::list_entries;
        method getEntriesByName(name: DomString, r#type?: OptionalString) -> Sequence<PerformanceEntry> = performance::list_entries_by_name;
        method getEntriesByType(r#type: DomString) -> Sequence<PerformanceEntry> = performance::list_entries_by_type;
    }

    // A resource entry's times, and a navigation entry's. The members in
    // Chrome 152's order; the service worker's are 0 or empty.
    #[exposed(Window, Worker)]
    interface PerformanceResourceTiming : PerformanceEntry [type = ResourceTimingObject] {
        attribute initiatorType: DomString, get = performance::initiator_type;
        attribute nextHopProtocol: DomString, get = performance::next_hop_protocol;
        attribute deliveryType: DomString, get = performance::delivery_type;
        attribute workerStart: f64, get = performance::zero;
        attribute redirectStart: f64, get = performance::redirect_start;
        attribute redirectEnd: f64, get = performance::redirect_end;
        attribute fetchStart: f64, get = performance::fetch_start;
        attribute domainLookupStart: f64, get = performance::domain_lookup_start;
        attribute domainLookupEnd: f64, get = performance::domain_lookup_end;
        attribute connectStart: f64, get = performance::connect_start;
        attribute connectEnd: f64, get = performance::connect_end;
        attribute secureConnectionStart: f64, get = performance::secure_connection_start;
        attribute requestStart: f64, get = performance::request_start;
        attribute responseStart: f64, get = performance::response_start;
        attribute responseEnd: f64, get = performance::response_end;
        attribute transferSize: f64, get = performance::transfer_size;
        attribute encodedBodySize: f64, get = performance::encoded_body_size;
        attribute decodedBodySize: f64, get = performance::decoded_body_size;
        attribute serverTiming: NewFrozenArray<PerformanceServerTiming>, get = performance::server_timing;
        attribute renderBlockingStatus: DomString, get = performance::render_blocking_status;
        attribute responseStatus: u32, get = performance::response_status;
        attribute contentType: DomString, get = performance::content_type;
        attribute contentEncoding: DomString, get = performance::content_encoding;
        attribute finalResponseHeadersStart: f64, get = performance::final_response_headers_start;
        attribute firstInterimResponseStart: f64, get = performance::zero;
        attribute workerRouterEvaluationStart: f64, get = performance::zero;
        attribute workerCacheLookupStart: f64, get = performance::zero;
        attribute workerMatchedSourceType: DomString, get = performance::empty;
        attribute workerFinalSourceType: DomString, get = performance::empty;
        attribute workerMatchedRouterSource: DomString, get = performance::empty;
        attribute workerFinalRouterSource: DomString, get = performance::empty;
        method toJSON() -> JsonObject = performance::entry_to_json;
    }

    // A document's navigation entry, its times filled in as they happen.
    interface PerformanceNavigationTiming : PerformanceResourceTiming [type = NavigationTimingObject] {
        attribute unloadEventStart: f64, get = performance::unload_event_start;
        attribute unloadEventEnd: f64, get = performance::unload_event_end;
        attribute domInteractive: f64, get = performance::dom_interactive;
        attribute domContentLoadedEventStart: f64, get = performance::dom_content_loaded_event_start;
        attribute domContentLoadedEventEnd: f64, get = performance::dom_content_loaded_event_end;
        attribute domComplete: f64, get = performance::dom_complete;
        attribute loadEventStart: f64, get = performance::load_event_start;
        attribute loadEventEnd: f64, get = performance::load_event_end;
        attribute r#type: DomString, get = performance::navigation_type;
        attribute redirectCount: u32, get = performance::redirect_count;
        attribute confidence: PerformanceTimingConfidence, get = performance::confidence;
        attribute criticalCHRestart: f64, get = performance::zero;
        attribute activationStart: f64, get = performance::zero;
        // `NotRestoredReasons?`: machopo has no back-forward cache.
        attribute notRestoredReasons: AlwaysNull, get = performance::not_restored_reasons;
        method toJSON() -> JsonObject = performance::entry_to_json;
    }

    // One of a response's `Server-Timing`.
    #[exposed(Window, Worker)]
    interface PerformanceServerTiming [type = dom::PerformanceServerTiming] {
        attribute name: DomString, get = performance::metric_name;
        attribute duration: f64, get = performance::metric_duration;
        attribute description: DomString, get = performance::metric_description;
        method toJSON() -> JsonObject = performance::metric_to_json;
    }

    // None is ever made: machopo has no back-forward cache
    // (`notRestoredReasons` is null). The interface is there, as Chrome's.
    interface NotRestoredReasons [type = NoObject] {}

    // Chromium's randomized response.
    interface PerformanceTimingConfidence [type = ConfidenceObject] {
        attribute randomizedTriggerRate: f64, get = performance::randomized_trigger_rate;
        attribute value: DomString, get = performance::confidence_value;
        method toJSON() -> JsonObject = performance::confidence_to_json;
    }

    // `performance.timing`: whole milliseconds since the Unix epoch.
    interface PerformanceTiming [type = PerformanceTimingObject] {
        attribute navigationStart: f64, get = performance::legacy::<0>;
        attribute unloadEventStart: f64, get = performance::legacy::<1>;
        attribute unloadEventEnd: f64, get = performance::legacy::<2>;
        attribute redirectStart: f64, get = performance::legacy::<3>;
        attribute redirectEnd: f64, get = performance::legacy::<4>;
        attribute fetchStart: f64, get = performance::legacy::<5>;
        attribute domainLookupStart: f64, get = performance::legacy::<6>;
        attribute domainLookupEnd: f64, get = performance::legacy::<7>;
        attribute connectStart: f64, get = performance::legacy::<8>;
        attribute connectEnd: f64, get = performance::legacy::<9>;
        attribute secureConnectionStart: f64, get = performance::legacy::<10>;
        attribute requestStart: f64, get = performance::legacy::<11>;
        attribute responseStart: f64, get = performance::legacy::<12>;
        attribute responseEnd: f64, get = performance::legacy::<13>;
        attribute domLoading: f64, get = performance::legacy::<14>;
        attribute domInteractive: f64, get = performance::legacy::<15>;
        attribute domContentLoadedEventStart: f64, get = performance::legacy::<16>;
        attribute domContentLoadedEventEnd: f64, get = performance::legacy::<17>;
        attribute domComplete: f64, get = performance::legacy::<18>;
        attribute loadEventStart: f64, get = performance::legacy::<19>;
        attribute loadEventEnd: f64, get = performance::legacy::<20>;
        method toJSON() -> JsonObject = performance::timing_to_json;
    }

    // `performance.navigation`; the constants after the attributes, as
    // Chrome 152 has them.
    interface PerformanceNavigation [type = PerformanceNavigationObject] {
        attribute r#type: u32, get = performance::legacy_type;
        attribute redirectCount: u32, get = performance::legacy_redirect_count;
        const TYPE_NAVIGATE: u32 = 0;
        const TYPE_RELOAD: u32 = 1;
        const TYPE_BACK_FORWARD: u32 = 2;
        const TYPE_RESERVED: u32 = 255;
        method toJSON() -> JsonObject = performance::navigation_to_json;
    }

    // URL Standard's API. `toString()` is the stringifier.
    #[exposed(Window, Worker)]
    interface URL [type = dom::Url] {
        constructor(url: DomString, base?: OptionalString) = url::construct;
        #[static_method]
        method parse(url: DomString, base?: OptionalString) -> Option<URL> = url::parse_static;
        #[static_method]
        method canParse(url: DomString, base?: OptionalString) -> bool = url::can_parse;
        // File API's: the host keeps the blob URLs.
        #[static_method]
        #[front]
        method createObjectURL(obj: BlobOrMediaSource) -> DomString = url::create_object_url;
        #[static_method]
        #[front]
        method revokeObjectURL(url: DomString) = url::revoke_object_url;
        attribute href: DomString, get = url::href, set = url::set_href;
        method toString() -> DomString = url::href;
        attribute origin: DomString, get = url::origin;
        attribute protocol: DomString, get = url::protocol, set = url::set_protocol;
        attribute username: DomString, get = url::username, set = url::set_username;
        attribute password: DomString, get = url::password, set = url::set_password;
        attribute host: DomString, get = url::host, set = url::set_host;
        attribute hostname: DomString, get = url::hostname, set = url::set_hostname;
        attribute port: DomString, get = url::port, set = url::set_port;
        attribute pathname: DomString, get = url::pathname, set = url::set_pathname;
        attribute search: DomString, get = url::search, set = url::set_search;
        attribute searchParams: URLSearchParams, get = url::search_params;
        attribute hash: DomString, get = url::hash, set = url::set_hash;
        method toJSON() -> DomString = url::href;
    }

    // WebIDL's `iterable<USVString, USVString>`: its pairs (`#[pairs]`).
    #[exposed(Window, Worker)]
    interface URLSearchParams [type = dom::UrlSearchParams] {
        constructor(init?: StringPairs) = url::construct_search_params;
        attribute size: u32, get = url::size;
        method append(name: DomString, value: DomString) = url::append;
        method delete(name: DomString, value?: OptionalString) = url::delete;
        method get(name: DomString) -> Option<DomString> = url::get_value;
        method getAll(name: DomString) -> Strings = url::get_all;
        method has(name: DomString, value?: OptionalString) -> bool = url::has;
        method set(name: DomString, value: DomString) = url::set_value;
        method sort() = url::sort;
        method toString() -> DomString = url::to_string;
        #[pairs]
        method iterableEntry(index: u32) -> Strings = url::pair;
    }

    // W3C Web Cryptography API (Blink's `modules/crypto`).
    #[exposed(Window, Worker)]
    #[secure_context]
    interface CryptoKey [type = dom::CryptoKey] {
        attribute r#type: DomString, get = crypto::key_type;
        attribute extractable: bool, get = crypto::key_extractable;
        attribute algorithm: CryptoKeyAlgorithm, get = crypto::key_algorithm;
        attribute usages: CryptoKeyUsages, get = crypto::key_usages;
    }

    #[exposed(Window, Worker)]
    #[secure_context]
    interface SubtleCrypto [type = dom::SubtleCrypto] {
        method encrypt(algorithm: CryptoCipherAlgorithm, key: CryptoKey, data: BufferSource) -> PendingCryptoPromise = crypto::encrypt;
        method decrypt(algorithm: CryptoCipherAlgorithm, key: CryptoKey, data: BufferSource) -> PendingCryptoPromise = crypto::decrypt;
        method sign(algorithm: CryptoSignAlgorithm, key: CryptoKey, data: BufferSource) -> PendingCryptoPromise = crypto::sign;
        method verify(algorithm: CryptoSignAlgorithm, key: CryptoKey, signature: BufferSource, data: BufferSource) -> PendingCryptoPromise = crypto::verify;
        method digest(algorithm: CryptoAlgorithmName, data: BufferSource) -> PendingCryptoPromise = crypto::digest;
        method generateKey(algorithm: CryptoGenerateAlgorithm, extractable: bool, keyUsages: CryptoKeyUsagesArg) -> PendingCryptoPromise = crypto::generate_key;
        method deriveKey(algorithm: CryptoDeriveAlgorithm, baseKey: CryptoKey, derivedKeyType: CryptoDerivedKeyAlgorithm, extractable: bool, keyUsages: CryptoKeyUsagesArg) -> PendingCryptoPromise = crypto::derive_key;
        method deriveBits(algorithm: CryptoDeriveAlgorithm, baseKey: CryptoKey, length?: OptionalNullableU32) -> PendingCryptoPromise = crypto::derive_bits;
        method importKey(format: DomString, keyData: CryptoKeyDataArg, algorithm: CryptoImportAlgorithm, extractable: bool, keyUsages: CryptoKeyUsagesArg) -> PendingCryptoPromise = crypto::import_key;
        method exportKey(format: DomString, key: CryptoKey) -> PendingCryptoPromise = crypto::export_key;
        method wrapKey(format: DomString, key: CryptoKey, wrappingKey: CryptoKey, wrapAlgorithm: CryptoWrapAlgorithm) -> PendingCryptoPromise = crypto::wrap_key;
        method unwrapKey(format: DomString, wrappedKey: BufferSource, unwrappingKey: CryptoKey, unwrapAlgorithm: CryptoWrapAlgorithm, unwrappedKeyAlgorithm: CryptoImportAlgorithm, extractable: bool, keyUsages: CryptoKeyUsagesArg) -> PendingCryptoPromise = crypto::unwrap_key;
    }

    #[exposed(Window, Worker)]
    interface Crypto [type = dom::Crypto] {
        #[secure_context]
        attribute subtle: SubtleCrypto, get = crypto::subtle;
        method getRandomValues(array: ArrayView) -> FilledView = crypto::get_random_values;
        #[secure_context]
        method randomUUID() -> DomString = crypto::random_uuid;
    }

    // The window's user activation, read live.
    interface UserActivation [type = dom::UserActivation] {
        attribute hasBeenActive: bool, get = navigator::has_been_active;
        attribute isActive: bool, get = navigator::is_active;
    }

    // `scrollRestoration` is an enumeration (`auto`, `manual`): another
    // value set is ignored.
    interface History [type = dom::History] {
        attribute length: u32, get = history::length;
        attribute scrollRestoration: DomString, get = history::scroll_restoration, set = history::set_scroll_restoration;
        attribute state: HistoryState, get = history::state;
        method go(delta?: i32) = history::go;
        method back() = history::back;
        method forward() = history::forward;
        method pushState(data: SerializedState, unused: DomString, url?: Option<DomString>) = history::push_state;
        method replaceState(data: SerializedState, unused: DomString, url?: Option<DomString>) = history::replace_state;
    }

    interface Node : EventTarget [] {
        const ELEMENT_NODE: u32 = 1;
        const ATTRIBUTE_NODE: u32 = 2;
        const TEXT_NODE: u32 = 3;
        const CDATA_SECTION_NODE: u32 = 4;
        // Historical.
        const ENTITY_REFERENCE_NODE: u32 = 5;
        // Historical.
        const ENTITY_NODE: u32 = 6;
        const PROCESSING_INSTRUCTION_NODE: u32 = 7;
        const COMMENT_NODE: u32 = 8;
        const DOCUMENT_NODE: u32 = 9;
        const DOCUMENT_TYPE_NODE: u32 = 10;
        const DOCUMENT_FRAGMENT_NODE: u32 = 11;
        // Historical.
        const NOTATION_NODE: u32 = 12;
        // WebIDL `unsigned short`.
        attribute nodeType: u32, get = node::node_type;
        attribute nodeName: DomString, get = node::node_name;

        attribute isConnected: bool, get = node::is_connected;
        method getRootNode(options?: GetRootNodeOptions) -> Node = shadow_root::get_root_node;
        attribute parentNode: Option<Node>, get = node::parent_node;
        attribute baseURI: DomString, get = node::base_uri;

        attribute ownerDocument: Option<Document>, get = node::owner_document;
        attribute parentElement: Option<Element>, get = node::parent_element;
        method hasChildNodes() -> bool = node::has_child_nodes;
        attribute firstChild: Option<Node>, get = node::first_child;
        attribute lastChild: Option<Node>, get = node::last_child;
        attribute previousSibling: Option<Node>, get = node::previous_sibling;
        attribute nextSibling: Option<Node>, get = node::next_sibling;

        attribute childNodes: NodeList, get = node::child_nodes;
        #[ce_reactions]
        attribute nodeValue: Option<DomString>, get = node::node_value, set = node::set_node_value;
        #[ce_reactions]
        attribute textContent: Option<DomString>, get = node::text_content, set = node::set_text_content;
        #[ce_reactions]
        method appendChild(node: Node) -> Node = node::append_child;

        #[ce_reactions]
        method insertBefore(node: Node, child: Option<Node>) -> Node = node::insert_before;
        #[ce_reactions]
        method replaceChild(node: Node, child: Node) -> Node = node::replace_child;
        #[ce_reactions]
        method removeChild(child: Node) -> Node = node::remove_child;
        #[ce_reactions]
        method cloneNode(deep?: bool) -> NewNodeLikeThis = document::clone_node;

        method isEqualNode(otherNode: Option<Node>) -> bool = node::is_equal_node;
        method isSameNode(otherNode: Option<Node>) -> bool = node::is_same_node;

        const DOCUMENT_POSITION_DISCONNECTED: u32 = 0x01;
        const DOCUMENT_POSITION_PRECEDING: u32 = 0x02;
        const DOCUMENT_POSITION_FOLLOWING: u32 = 0x04;
        const DOCUMENT_POSITION_CONTAINS: u32 = 0x08;
        const DOCUMENT_POSITION_CONTAINED_BY: u32 = 0x10;
        const DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC: u32 = 0x20;
        method compareDocumentPosition(other: Node) -> u16 = node::compare_document_position;
        method contains(other: Option<Node>) -> bool = node::contains;
        #[ce_reactions]
        method normalize() = node::normalize;

        method lookupPrefix(namespace: Option<DomString>) -> Option<DomString> = node::lookup_prefix;
        method lookupNamespaceURI(prefix: Option<DomString>) -> Option<DomString> = node::lookup_namespace_uri;
        method isDefaultNamespace(namespace: Option<DomString>) -> bool = node::is_default_namespace;
    }

    dictionary GetRootNodeOptions {
        composed: bool = false,
    }

    interface Document : Node [Document] {
        // An XML document (DOM's `new Document()`).
        #[window]
        constructor() = document::construct_document;
        #[static_method]
        #[window]
        method parseHTMLUnsafe(html: DomString) -> NewObject<Document> = markup::parse_html_unsafe;
        attribute implementation: DOMImplementation, get = document::implementation;
        attribute permissionsPolicy: PermissionsPolicy, get = permissions_policy::document_permissions_policy;
        attribute URL: DomString, get = document::url;
        attribute documentURI: DomString, get = document::url;
        attribute referrer: DomString, get = document::referrer;
        attribute domain: DomString, get = document::domain, set = document::set_domain;
        attribute compatMode: DomString, get = document::compat_mode;
        attribute defaultView: Option<Window>, get = document::default_view;
        // Its window's, `[PutForwards=href]`; none without one.
        #[unforgeable]
        #[front]
        attribute location: Option<Location>, get = window::document_location, set: NavigationUrl = window::set_document_location;
        attribute characterSet: DomString, get = document::character_set;
        // HTML's: the browser's, through the host, which waits for a read.
        #[calls_script]
        #[front]
        attribute cookie: DomString, get = cookie::document_cookie, set = cookie::set_document_cookie;
        // HTML's dynamic markup insertion: `open()` empties the document
        // and gives it a parser that reads what script writes, till
        // `close()`; `write()` goes into its parser's input, the scripts
        // written run in the call.
        #[ce_reactions]
        #[calls_script]
        method open(unused1?: OpenUnused, unused2?: OptionalString) -> Document = document_loader::open;
        // With three arguments it is `window.open()` (HTML keeps it for
        // the pages that call `open()` in an event handler attribute,
        // where the document's shadows the window's).
        #[calls_script]
        method open(url: WindowOpenUrl, name: DomString, features: DomString) -> Option<WindowProxy> = document_loader::open_window;
        #[ce_reactions]
        #[calls_script]
        method close() = document_loader::close;
        #[ce_reactions]
        #[calls_script]
        method write(text?: WrittenStrings) = document_loader::write;
        #[ce_reactions]
        #[calls_script]
        method writeln(text?: WrittenStrings) = document_loader::writeln;
        attribute charset: DomString, get = document::character_set;
        attribute inputEncoding: DomString, get = document::character_set;
        attribute contentType: DomString, get = document::content_type;
        attribute doctype: Option<DocumentType>, get = document::doctype;
        attribute head: Option<HTMLElement>, get = document::head;
        attribute documentElement: Option<Element>, get = document::document_element;
        // SVG 2 `Document.rootElement`.
        attribute rootElement: Option<SVGSVGElement>, get = document::root_element;
        // HTML's.
        #[ce_reactions]
        attribute body: Option<HTMLElement>, get = document::body, set = document::set_body;
        // HTML's.
        attribute forms: HTMLCollection, get = forms::document_forms;
        attribute links: HTMLCollection, get = document::links;
        attribute anchors: HTMLCollection, get = document::anchors;
        // Obsolete: every element, an `HTMLAllCollection` (undetectable).
        attribute all: HTMLAllCollection, get = collection::document_all;
        attribute images: HTMLCollection, get = document::images;
        attribute embeds: HTMLCollection, get = document::embeds;
        attribute plugins: HTMLCollection, get = document::embeds;
        attribute scripts: HTMLCollection, get = document::scripts;
        attribute currentScript: Option<Element>, get = document::current_script;
        attribute readyState: DomString, get = document::ready_state;
        #[ce_reactions]
        attribute dir: DomString, get = document::dir, set = document::set_dir;
        attribute hidden: bool, get = document::hidden;
        // WebIDL's `DocumentVisibilityState`, as a string.
        attribute visibilityState: DomString, get = document::visibility_state;
        #[front]
        attribute onvisibilitychange: EventHandler, get = handlers::document_handler::<{ event_type::VISIBILITYCHANGE }>, set = handlers::set_document_handler::<_, { event_type::VISIBILITYCHANGE }>;

        // HTML's `GlobalEventHandlers`.
        #[front]
        attribute onabort: EventHandler, get = handlers::document_handler::<{ event_type::ABORT }>, set = handlers::set_document_handler::<_, { event_type::ABORT }>;
        #[front]
        attribute onanimationcancel: EventHandler, get = handlers::document_handler::<{ event_type::ANIMATIONCANCEL }>, set = handlers::set_document_handler::<_, { event_type::ANIMATIONCANCEL }>;
        #[front]
        attribute onanimationend: EventHandler, get = handlers::document_handler::<{ event_type::ANIMATIONEND }>, set = handlers::set_document_handler::<_, { event_type::ANIMATIONEND }>;
        #[front]
        attribute onanimationiteration: EventHandler, get = handlers::document_handler::<{ event_type::ANIMATIONITERATION }>, set = handlers::set_document_handler::<_, { event_type::ANIMATIONITERATION }>;
        #[front]
        attribute onanimationstart: EventHandler, get = handlers::document_handler::<{ event_type::ANIMATIONSTART }>, set = handlers::set_document_handler::<_, { event_type::ANIMATIONSTART }>;
        #[front]
        attribute onauxclick: EventHandler, get = handlers::document_handler::<{ event_type::AUXCLICK }>, set = handlers::set_document_handler::<_, { event_type::AUXCLICK }>;
        #[front]
        attribute onbeforeinput: EventHandler, get = handlers::document_handler::<{ event_type::BEFOREINPUT }>, set = handlers::set_document_handler::<_, { event_type::BEFOREINPUT }>;
        #[front]
        attribute onbeforematch: EventHandler, get = handlers::document_handler::<{ event_type::BEFOREMATCH }>, set = handlers::set_document_handler::<_, { event_type::BEFOREMATCH }>;
        #[front]
        attribute onbeforetoggle: EventHandler, get = handlers::document_handler::<{ event_type::BEFORETOGGLE }>, set = handlers::set_document_handler::<_, { event_type::BEFORETOGGLE }>;
        #[front]
        attribute onblur: EventHandler, get = handlers::document_handler::<{ event_type::BLUR }>, set = handlers::set_document_handler::<_, { event_type::BLUR }>;
        #[front]
        attribute oncancel: EventHandler, get = handlers::document_handler::<{ event_type::CANCEL }>, set = handlers::set_document_handler::<_, { event_type::CANCEL }>;
        #[front]
        attribute oncanplay: EventHandler, get = handlers::document_handler::<{ event_type::CANPLAY }>, set = handlers::set_document_handler::<_, { event_type::CANPLAY }>;
        #[front]
        attribute oncanplaythrough: EventHandler, get = handlers::document_handler::<{ event_type::CANPLAYTHROUGH }>, set = handlers::set_document_handler::<_, { event_type::CANPLAYTHROUGH }>;
        #[front]
        attribute onchange: EventHandler, get = handlers::document_handler::<{ event_type::CHANGE }>, set = handlers::set_document_handler::<_, { event_type::CHANGE }>;
        #[front]
        attribute onclick: EventHandler, get = handlers::document_handler::<{ event_type::CLICK }>, set = handlers::set_document_handler::<_, { event_type::CLICK }>;
        #[front]
        attribute onclose: EventHandler, get = handlers::document_handler::<{ event_type::CLOSE }>, set = handlers::set_document_handler::<_, { event_type::CLOSE }>;
        #[front]
        attribute oncommand: EventHandler, get = handlers::document_handler::<{ event_type::COMMAND }>, set = handlers::set_document_handler::<_, { event_type::COMMAND }>;
        #[front]
        attribute oncontentvisibilityautostatechange: EventHandler, get = handlers::document_handler::<{ event_type::CONTENTVISIBILITYAUTOSTATECHANGE }>, set = handlers::set_document_handler::<_, { event_type::CONTENTVISIBILITYAUTOSTATECHANGE }>;
        #[front]
        attribute oncontextlost: EventHandler, get = handlers::document_handler::<{ event_type::CONTEXTLOST }>, set = handlers::set_document_handler::<_, { event_type::CONTEXTLOST }>;
        #[front]
        attribute oncontextmenu: EventHandler, get = handlers::document_handler::<{ event_type::CONTEXTMENU }>, set = handlers::set_document_handler::<_, { event_type::CONTEXTMENU }>;
        #[front]
        attribute oncontextrestored: EventHandler, get = handlers::document_handler::<{ event_type::CONTEXTRESTORED }>, set = handlers::set_document_handler::<_, { event_type::CONTEXTRESTORED }>;
        #[front]
        attribute oncopy: EventHandler, get = handlers::document_handler::<{ event_type::COPY }>, set = handlers::set_document_handler::<_, { event_type::COPY }>;
        #[front]
        attribute oncuechange: EventHandler, get = handlers::document_handler::<{ event_type::CUECHANGE }>, set = handlers::set_document_handler::<_, { event_type::CUECHANGE }>;
        #[front]
        attribute oncut: EventHandler, get = handlers::document_handler::<{ event_type::CUT }>, set = handlers::set_document_handler::<_, { event_type::CUT }>;
        #[front]
        attribute ondblclick: EventHandler, get = handlers::document_handler::<{ event_type::DBLCLICK }>, set = handlers::set_document_handler::<_, { event_type::DBLCLICK }>;
        #[front]
        attribute ondrag: EventHandler, get = handlers::document_handler::<{ event_type::DRAG }>, set = handlers::set_document_handler::<_, { event_type::DRAG }>;
        #[front]
        attribute ondragend: EventHandler, get = handlers::document_handler::<{ event_type::DRAGEND }>, set = handlers::set_document_handler::<_, { event_type::DRAGEND }>;
        #[front]
        attribute ondragenter: EventHandler, get = handlers::document_handler::<{ event_type::DRAGENTER }>, set = handlers::set_document_handler::<_, { event_type::DRAGENTER }>;
        #[front]
        attribute ondragleave: EventHandler, get = handlers::document_handler::<{ event_type::DRAGLEAVE }>, set = handlers::set_document_handler::<_, { event_type::DRAGLEAVE }>;
        #[front]
        attribute ondragover: EventHandler, get = handlers::document_handler::<{ event_type::DRAGOVER }>, set = handlers::set_document_handler::<_, { event_type::DRAGOVER }>;
        #[front]
        attribute ondragstart: EventHandler, get = handlers::document_handler::<{ event_type::DRAGSTART }>, set = handlers::set_document_handler::<_, { event_type::DRAGSTART }>;
        #[front]
        attribute ondrop: EventHandler, get = handlers::document_handler::<{ event_type::DROP }>, set = handlers::set_document_handler::<_, { event_type::DROP }>;
        #[front]
        attribute ondurationchange: EventHandler, get = handlers::document_handler::<{ event_type::DURATIONCHANGE }>, set = handlers::set_document_handler::<_, { event_type::DURATIONCHANGE }>;
        #[front]
        attribute onemptied: EventHandler, get = handlers::document_handler::<{ event_type::EMPTIED }>, set = handlers::set_document_handler::<_, { event_type::EMPTIED }>;
        #[front]
        attribute onended: EventHandler, get = handlers::document_handler::<{ event_type::ENDED }>, set = handlers::set_document_handler::<_, { event_type::ENDED }>;
        #[front]
        attribute onerror: EventHandler, get = handlers::document_handler::<{ event_type::ERROR }>, set = handlers::set_document_handler::<_, { event_type::ERROR }>;
        #[front]
        attribute onfocus: EventHandler, get = handlers::document_handler::<{ event_type::FOCUS }>, set = handlers::set_document_handler::<_, { event_type::FOCUS }>;
        #[front]
        attribute onformdata: EventHandler, get = handlers::document_handler::<{ event_type::FORMDATA }>, set = handlers::set_document_handler::<_, { event_type::FORMDATA }>;
        #[front]
        attribute ongotpointercapture: EventHandler, get = handlers::document_handler::<{ event_type::GOTPOINTERCAPTURE }>, set = handlers::set_document_handler::<_, { event_type::GOTPOINTERCAPTURE }>;
        #[front]
        attribute oninput: EventHandler, get = handlers::document_handler::<{ event_type::INPUT }>, set = handlers::set_document_handler::<_, { event_type::INPUT }>;
        #[front]
        attribute oninvalid: EventHandler, get = handlers::document_handler::<{ event_type::INVALID }>, set = handlers::set_document_handler::<_, { event_type::INVALID }>;
        #[front]
        attribute onkeydown: EventHandler, get = handlers::document_handler::<{ event_type::KEYDOWN }>, set = handlers::set_document_handler::<_, { event_type::KEYDOWN }>;
        #[front]
        attribute onkeypress: EventHandler, get = handlers::document_handler::<{ event_type::KEYPRESS }>, set = handlers::set_document_handler::<_, { event_type::KEYPRESS }>;
        #[front]
        attribute onkeyup: EventHandler, get = handlers::document_handler::<{ event_type::KEYUP }>, set = handlers::set_document_handler::<_, { event_type::KEYUP }>;
        #[front]
        attribute onload: EventHandler, get = handlers::document_handler::<{ event_type::LOAD }>, set = handlers::set_document_handler::<_, { event_type::LOAD }>;
        #[front]
        attribute onloadeddata: EventHandler, get = handlers::document_handler::<{ event_type::LOADEDDATA }>, set = handlers::set_document_handler::<_, { event_type::LOADEDDATA }>;
        #[front]
        attribute onloadedmetadata: EventHandler, get = handlers::document_handler::<{ event_type::LOADEDMETADATA }>, set = handlers::set_document_handler::<_, { event_type::LOADEDMETADATA }>;
        #[front]
        attribute onloadstart: EventHandler, get = handlers::document_handler::<{ event_type::LOADSTART }>, set = handlers::set_document_handler::<_, { event_type::LOADSTART }>;
        #[front]
        attribute onlostpointercapture: EventHandler, get = handlers::document_handler::<{ event_type::LOSTPOINTERCAPTURE }>, set = handlers::set_document_handler::<_, { event_type::LOSTPOINTERCAPTURE }>;
        #[front]
        attribute onmousedown: EventHandler, get = handlers::document_handler::<{ event_type::MOUSEDOWN }>, set = handlers::set_document_handler::<_, { event_type::MOUSEDOWN }>;
        #[front]
        attribute onmouseenter: EventHandler, get = handlers::document_handler::<{ event_type::MOUSEENTER }>, set = handlers::set_document_handler::<_, { event_type::MOUSEENTER }>;
        #[front]
        attribute onmouseleave: EventHandler, get = handlers::document_handler::<{ event_type::MOUSELEAVE }>, set = handlers::set_document_handler::<_, { event_type::MOUSELEAVE }>;
        #[front]
        attribute onmousemove: EventHandler, get = handlers::document_handler::<{ event_type::MOUSEMOVE }>, set = handlers::set_document_handler::<_, { event_type::MOUSEMOVE }>;
        #[front]
        attribute onmouseout: EventHandler, get = handlers::document_handler::<{ event_type::MOUSEOUT }>, set = handlers::set_document_handler::<_, { event_type::MOUSEOUT }>;
        #[front]
        attribute onmouseover: EventHandler, get = handlers::document_handler::<{ event_type::MOUSEOVER }>, set = handlers::set_document_handler::<_, { event_type::MOUSEOVER }>;
        #[front]
        attribute onmouseup: EventHandler, get = handlers::document_handler::<{ event_type::MOUSEUP }>, set = handlers::set_document_handler::<_, { event_type::MOUSEUP }>;
        #[front]
        attribute onmousewheel: EventHandler, get = handlers::document_handler::<{ event_type::MOUSEWHEEL }>, set = handlers::set_document_handler::<_, { event_type::MOUSEWHEEL }>;
        #[front]
        attribute onpaste: EventHandler, get = handlers::document_handler::<{ event_type::PASTE }>, set = handlers::set_document_handler::<_, { event_type::PASTE }>;
        #[front]
        attribute onpause: EventHandler, get = handlers::document_handler::<{ event_type::PAUSE }>, set = handlers::set_document_handler::<_, { event_type::PAUSE }>;
        #[front]
        attribute onplay: EventHandler, get = handlers::document_handler::<{ event_type::PLAY }>, set = handlers::set_document_handler::<_, { event_type::PLAY }>;
        #[front]
        attribute onplaying: EventHandler, get = handlers::document_handler::<{ event_type::PLAYING }>, set = handlers::set_document_handler::<_, { event_type::PLAYING }>;
        #[front]
        attribute onpointercancel: EventHandler, get = handlers::document_handler::<{ event_type::POINTERCANCEL }>, set = handlers::set_document_handler::<_, { event_type::POINTERCANCEL }>;
        #[front]
        attribute onpointerdown: EventHandler, get = handlers::document_handler::<{ event_type::POINTERDOWN }>, set = handlers::set_document_handler::<_, { event_type::POINTERDOWN }>;
        #[front]
        attribute onpointerenter: EventHandler, get = handlers::document_handler::<{ event_type::POINTERENTER }>, set = handlers::set_document_handler::<_, { event_type::POINTERENTER }>;
        #[front]
        attribute onpointerleave: EventHandler, get = handlers::document_handler::<{ event_type::POINTERLEAVE }>, set = handlers::set_document_handler::<_, { event_type::POINTERLEAVE }>;
        #[front]
        attribute onpointermove: EventHandler, get = handlers::document_handler::<{ event_type::POINTERMOVE }>, set = handlers::set_document_handler::<_, { event_type::POINTERMOVE }>;
        #[front]
        attribute onpointerout: EventHandler, get = handlers::document_handler::<{ event_type::POINTEROUT }>, set = handlers::set_document_handler::<_, { event_type::POINTEROUT }>;
        #[front]
        attribute onpointerover: EventHandler, get = handlers::document_handler::<{ event_type::POINTEROVER }>, set = handlers::set_document_handler::<_, { event_type::POINTEROVER }>;
        #[front]
        attribute onpointerup: EventHandler, get = handlers::document_handler::<{ event_type::POINTERUP }>, set = handlers::set_document_handler::<_, { event_type::POINTERUP }>;
        #[front]
        attribute onprogress: EventHandler, get = handlers::document_handler::<{ event_type::PROGRESS }>, set = handlers::set_document_handler::<_, { event_type::PROGRESS }>;
        #[front]
        attribute onratechange: EventHandler, get = handlers::document_handler::<{ event_type::RATECHANGE }>, set = handlers::set_document_handler::<_, { event_type::RATECHANGE }>;
        #[front]
        attribute onreset: EventHandler, get = handlers::document_handler::<{ event_type::RESET }>, set = handlers::set_document_handler::<_, { event_type::RESET }>;
        #[front]
        attribute onresize: EventHandler, get = handlers::document_handler::<{ event_type::RESIZE }>, set = handlers::set_document_handler::<_, { event_type::RESIZE }>;
        #[front]
        attribute onscroll: EventHandler, get = handlers::document_handler::<{ event_type::SCROLL }>, set = handlers::set_document_handler::<_, { event_type::SCROLL }>;
        #[front]
        attribute onscrollend: EventHandler, get = handlers::document_handler::<{ event_type::SCROLLEND }>, set = handlers::set_document_handler::<_, { event_type::SCROLLEND }>;
        #[front]
        attribute onsecuritypolicyviolation: EventHandler, get = handlers::document_handler::<{ event_type::SECURITYPOLICYVIOLATION }>, set = handlers::set_document_handler::<_, { event_type::SECURITYPOLICYVIOLATION }>;
        #[front]
        attribute onseeked: EventHandler, get = handlers::document_handler::<{ event_type::SEEKED }>, set = handlers::set_document_handler::<_, { event_type::SEEKED }>;
        #[front]
        attribute onseeking: EventHandler, get = handlers::document_handler::<{ event_type::SEEKING }>, set = handlers::set_document_handler::<_, { event_type::SEEKING }>;
        #[front]
        attribute onselect: EventHandler, get = handlers::document_handler::<{ event_type::SELECT }>, set = handlers::set_document_handler::<_, { event_type::SELECT }>;
        #[front]
        attribute onselectionchange: EventHandler, get = handlers::document_handler::<{ event_type::SELECTIONCHANGE }>, set = handlers::set_document_handler::<_, { event_type::SELECTIONCHANGE }>;
        #[front]
        attribute onselectstart: EventHandler, get = handlers::document_handler::<{ event_type::SELECTSTART }>, set = handlers::set_document_handler::<_, { event_type::SELECTSTART }>;
        #[front]
        attribute onslotchange: EventHandler, get = handlers::document_handler::<{ event_type::SLOTCHANGE }>, set = handlers::set_document_handler::<_, { event_type::SLOTCHANGE }>;
        #[front]
        attribute onstalled: EventHandler, get = handlers::document_handler::<{ event_type::STALLED }>, set = handlers::set_document_handler::<_, { event_type::STALLED }>;
        #[front]
        attribute onsubmit: EventHandler, get = handlers::document_handler::<{ event_type::SUBMIT }>, set = handlers::set_document_handler::<_, { event_type::SUBMIT }>;
        #[front]
        attribute onsuspend: EventHandler, get = handlers::document_handler::<{ event_type::SUSPEND }>, set = handlers::set_document_handler::<_, { event_type::SUSPEND }>;
        #[front]
        attribute ontimeupdate: EventHandler, get = handlers::document_handler::<{ event_type::TIMEUPDATE }>, set = handlers::set_document_handler::<_, { event_type::TIMEUPDATE }>;
        #[front]
        attribute ontoggle: EventHandler, get = handlers::document_handler::<{ event_type::TOGGLE }>, set = handlers::set_document_handler::<_, { event_type::TOGGLE }>;
        #[front]
        attribute ontransitioncancel: EventHandler, get = handlers::document_handler::<{ event_type::TRANSITIONCANCEL }>, set = handlers::set_document_handler::<_, { event_type::TRANSITIONCANCEL }>;
        #[front]
        attribute ontransitionend: EventHandler, get = handlers::document_handler::<{ event_type::TRANSITIONEND }>, set = handlers::set_document_handler::<_, { event_type::TRANSITIONEND }>;
        #[front]
        attribute ontransitionrun: EventHandler, get = handlers::document_handler::<{ event_type::TRANSITIONRUN }>, set = handlers::set_document_handler::<_, { event_type::TRANSITIONRUN }>;
        #[front]
        attribute ontransitionstart: EventHandler, get = handlers::document_handler::<{ event_type::TRANSITIONSTART }>, set = handlers::set_document_handler::<_, { event_type::TRANSITIONSTART }>;
        #[front]
        attribute onvolumechange: EventHandler, get = handlers::document_handler::<{ event_type::VOLUMECHANGE }>, set = handlers::set_document_handler::<_, { event_type::VOLUMECHANGE }>;
        #[front]
        attribute onwaiting: EventHandler, get = handlers::document_handler::<{ event_type::WAITING }>, set = handlers::set_document_handler::<_, { event_type::WAITING }>;
        #[front]
        attribute onwebkitanimationend: EventHandler, get = handlers::document_handler::<{ event_type::WEBKIT_ANIMATION_END }>, set = handlers::set_document_handler::<_, { event_type::WEBKIT_ANIMATION_END }>;
        #[front]
        attribute onwebkitanimationiteration: EventHandler, get = handlers::document_handler::<{ event_type::WEBKIT_ANIMATION_ITERATION }>, set = handlers::set_document_handler::<_, { event_type::WEBKIT_ANIMATION_ITERATION }>;
        #[front]
        attribute onwebkitanimationstart: EventHandler, get = handlers::document_handler::<{ event_type::WEBKIT_ANIMATION_START }>, set = handlers::set_document_handler::<_, { event_type::WEBKIT_ANIMATION_START }>;
        #[front]
        attribute onwebkittransitionend: EventHandler, get = handlers::document_handler::<{ event_type::WEBKIT_TRANSITION_END }>, set = handlers::set_document_handler::<_, { event_type::WEBKIT_TRANSITION_END }>;
        #[front]
        attribute onwheel: EventHandler, get = handlers::document_handler::<{ event_type::WHEEL }>, set = handlers::set_document_handler::<_, { event_type::WHEEL }>;

        attribute children: HTMLCollection, get = parent_node::children;
        attribute firstElementChild: Option<Element>, get = parent_node::first_element_child;
        attribute lastElementChild: Option<Element>, get = parent_node::last_element_child;
        // WebIDL `unsigned long`.
        attribute childElementCount: u32, get = parent_node::child_element_count;
        method getElementById(elementId: DomString) -> Option<Element> = query::get_element_by_id;
        method createEvent(interface: DomString) -> Event = document::create_event;
        // `whatToShow`'s default is `NodeFilter.SHOW_ALL`.
        #[front]
        method createNodeIterator(root: Node, whatToShow?: WhatToShow, filter?: Option<NodeFilter>) -> NodeIterator =
            traversal::create_node_iterator;
        #[front]
        method createTreeWalker(root: Node, whatToShow?: WhatToShow, filter?: Option<NodeFilter>) -> TreeWalker =
            traversal::create_tree_walker;
        // `XPathEvaluatorBase`'s.
        #[calls_script]
        #[first(xpath::create_expression_first)]
        method createExpression(expression: DomString, resolver?: Option<XPathNSResolver>) -> XPathExpression =
            xpath::create_expression;
        method createNSResolver(nodeResolver: Node) -> Node = xpath::create_ns_resolver;
        #[calls_script]
        #[first(xpath::evaluate_first)]
        method evaluate(
            expression: DomString,
            contextNode: Node,
            resolver?: Option<XPathNSResolver>,
            r#type?: u16,
            inResult?: UnusedObject,
        ) -> XPathResult = xpath::evaluate_with;
        method createRange() -> Range = range::create_range;
        // The Selection API's.
        method getSelection() -> Option<Selection> = selection::get_selection;

        method getElementsByTagName(qualifiedName: DomString) -> HTMLCollection =
            collection::get_elements_by_tag_name;
        method getElementsByTagNameNS(namespace: Option<DomString>, localName: DomString) -> HTMLCollection =
            element::get_elements_by_tag_name_ns;
        method getElementsByClassName(classNames: DomString) -> HTMLCollection =
            collection::get_elements_by_class_name;
        method getElementsByName(elementName: DomString) -> NodeList = document::get_elements_by_name;
        #[calls_script]
        #[first(query::query_selector_first)]
        method querySelector(selectors: DomString) -> Option<Element> = query::query_selector;
        #[calls_script]
        #[first(query::query_selector_all_first)]
        method querySelectorAll(selectors: DomString) -> NodeList = query::query_selector_all;
        #[ce_reactions]
        #[unscopable]
        method append(nodes?: NodesOrStrings) = parent_node::append;
        #[ce_reactions]
        #[unscopable]
        method prepend(nodes?: NodesOrStrings) = parent_node::prepend;
        #[ce_reactions]
        #[unscopable]
        method replaceChildren(nodes?: NodesOrStrings) = parent_node::replace_children;

        // Most an HTML document makes are HTML elements of no interface of
        // their own: their wrapper made ahead.
        method createElement(localName: ElementLocalName) -> NewHtmlElement = document::create_element;
        method createElementNS(namespace: Option<DomString>, qualifiedName: DomString) -> NewElement<Element> =
            document::create_element_ns;
        method createAttribute(localName: DomString) -> NewObject<Attr> = attr::create_attribute;
        method createAttributeNS(namespace: Option<DomString>, qualifiedName: DomString) -> NewObject<Attr> =
            attr::create_attribute_ns;
        method createTextNode(data: DomString) -> NewObject<Text> = document::create_text_node;
        method createComment(data: DomString) -> NewObject<Comment> = document::create_comment;
        method createCDATASection(data: DomString) -> NewObject<CDATASection> = document::create_cdata_section;
        method createProcessingInstruction(target: DomString, data: DomString) -> NewObject<ProcessingInstruction> =
            document::create_processing_instruction;
        method createDocumentFragment() -> NewObject<DocumentFragment> = document::create_document_fragment;
        #[ce_reactions]
        method importNode(node: Node, deep?: bool) -> Node = document::import_node;
        #[ce_reactions]
        method adoptNode(node: Node) -> Node = document::adopt_node;
        attribute scrollingElement: Option<Element>, get = geometry::scrolling_element;

        // CSSOM View's.
        method elementFromPoint(x: f64, y: f64) -> Option<Element> = geometry::element_from_point;
        method elementsFromPoint(x: f64, y: f64) -> Sequence<Element> = geometry::elements_from_point;
        #[front]
        method caretPositionFromPoint(x: f64, y: f64, options?: CaretPositionFromPointOptions) -> Option<CaretPosition> =
            caret_position::caret_position_from_point;
        // Not in the specification, though every engine has it.
        method caretRangeFromPoint(x?: i32, y?: i32) -> Option<Range> = caret_position::caret_range_from_point;

        #[ce_reactions]
        attribute title: DomString, get = document::title, set = document::set_title;
        // HTML's focus.
        attribute activeElement: Option<Element>, get = focus::active_element;
        method hasFocus() -> bool = focus::has_focus;
        // DocumentOrShadowRoot's (CSSOM's).
        attribute styleSheets: StyleSheetList, get = css_style_sheet::style_sheets;
        attribute adoptedStyleSheets: ObservableArray<CSSStyleSheet>, get = css_style_sheet::adopted;
        #[observable(set, adoptedStyleSheets)]
        method setAdoptedStyleSheet(index: u32, sheet: CSSStyleSheet) = css_style_sheet::set_adopted;
        #[observable(delete, adoptedStyleSheets)]
        method deleteAdoptedStyleSheet() = css_style_sheet::delete_adopted;
        // Web Animations'.
        attribute timeline: DocumentTimeline, get = animation::document_timeline;
        method getAnimations() -> Sequence<Animation> = animation::tree_get_animations;
        // CSS Font Loading 3.
        attribute fonts: FontFaceSet, get = font_loading::document_fonts;

        // Prerendering Revamped: machopo never prerenders, so nothing fires
        // `prerenderingchange`.
        attribute prerendering: bool, get = document::prerendering;
        #[front]
        attribute onprerenderingchange: EventHandler, get = handlers::document_handler::<{ event_type::PRERENDERINGCHANGE }>, set = handlers::set_document_handler::<_, { event_type::PRERENDERINGCHANGE }>;

        // Fullscreen API (WHATWG Fullscreen).
        #[lenient_setter]
        attribute fullscreenEnabled: bool, get = fullscreen::fullscreen_enabled;
        #[lenient_setter]
        #[unscopable]
        attribute fullscreen: bool, get = fullscreen::document_fullscreen;
        #[lenient_setter]
        attribute fullscreenElement: Option<Element>, get = fullscreen::document_fullscreen_element;
        #[calls_script]
        method exitFullscreen() -> PendingPromiseOfUndefined = fullscreen::exit_fullscreen;
        #[front]
        attribute onfullscreenchange: EventHandler, get = handlers::document_handler::<{ event_type::FULLSCREENCHANGE }>, set = handlers::set_document_handler::<_, { event_type::FULLSCREENCHANGE }>;
        #[front]
        attribute onfullscreenerror: EventHandler, get = handlers::document_handler::<{ event_type::FULLSCREENERROR }>, set = handlers::set_document_handler::<_, { event_type::FULLSCREENERROR }>;

        // Storage Access API (W3C Storage Access API).
        #[calls_script]
        method hasStorageAccess() -> PendingPromiseOfBool = storage_access::has_storage_access;
        #[calls_script]
        method requestStorageAccess() -> PendingOrResolvedUndefined = storage_access::request_storage_access;
    }

    interface DocumentType : Node [DocumentType] {
        attribute name: DomString, get = document_type::name;
        attribute publicId: DomString, get = document_type::public_id;
        attribute systemId: DomString, get = document_type::system_id;
        // `ChildNode`'s.
        #[ce_reactions]
        #[unscopable]
        method before(nodes?: NodesOrStrings) = child_node::before;
        #[ce_reactions]
        #[unscopable]
        method after(nodes?: NodesOrStrings) = child_node::after;
        #[ce_reactions]
        #[unscopable]
        method replaceWith(nodes?: NodesOrStrings) = child_node::replace_with;
        #[ce_reactions]
        #[unscopable]
        method remove() = child_node::remove;
    }

    interface DocumentFragment : Node [DocumentFragment] {
        #[window]
        constructor() = document::construct_document_fragment;

        attribute children: HTMLCollection, get = parent_node::children;
        attribute firstElementChild: Option<Element>, get = parent_node::first_element_child;
        attribute lastElementChild: Option<Element>, get = parent_node::last_element_child;
        attribute childElementCount: u32, get = parent_node::child_element_count;
        #[calls_script]
        #[first(query::query_selector_first)]
        method querySelector(selectors: DomString) -> Option<Element> = query::query_selector;
        #[calls_script]
        #[first(query::query_selector_all_first)]
        method querySelectorAll(selectors: DomString) -> NodeList = query::query_selector_all;
        #[ce_reactions]
        #[unscopable]
        method append(nodes?: NodesOrStrings) = parent_node::append;
        #[ce_reactions]
        #[unscopable]
        method prepend(nodes?: NodesOrStrings) = parent_node::prepend;
        #[ce_reactions]
        #[unscopable]
        method replaceChildren(nodes?: NodesOrStrings) = parent_node::replace_children;
        method getElementById(elementId: DomString) -> Option<Element> = query::get_element_by_id;
    }

    // A document fragment of no kind of its own: the most derived
    // interface of the fragments that are shadow roots (`typed`'s
    // `node_interface_of`), as Blink's `ShadowRoot` is a `DocumentFragment`.
    // No `activeElement` or `getHTML()` yet.
    interface ShadowRoot : DocumentFragment [] {
        // DocumentOrShadowRoot's.
        attribute activeElement: Option<Element>, get = focus::shadow_active_element;
        #[lenient_setter]
        attribute fullscreenElement: Option<Element>, get = fullscreen::shadow_fullscreen_element;
        method elementFromPoint(x: f64, y: f64) -> Option<Element> = geometry::shadow_element_from_point;
        method elementsFromPoint(x: f64, y: f64) -> Sequence<Element> = geometry::elements_from_point;
        // DocumentOrShadowRoot's (CSSOM's).
        attribute styleSheets: StyleSheetList, get = css_style_sheet::style_sheets;
        attribute adoptedStyleSheets: ObservableArray<CSSStyleSheet>, get = css_style_sheet::adopted;
        #[observable(set, adoptedStyleSheets)]
        method setAdoptedStyleSheet(index: u32, sheet: CSSStyleSheet) = css_style_sheet::set_adopted;
        #[observable(delete, adoptedStyleSheets)]
        method deleteAdoptedStyleSheet() = css_style_sheet::delete_adopted;
        // `mode` and `slotAssignment`: WebIDL enums, as strings.
        attribute mode: DomString, get = shadow_root::mode;
        attribute delegatesFocus: bool, get = shadow_root::delegates_focus;
        attribute slotAssignment: DomString, get = shadow_root::slot_assignment;
        attribute clonable: bool, get = shadow_root::clonable;
        attribute serializable: bool, get = shadow_root::serializable;
        attribute host: Element, get = shadow_root::host;
        #[ce_reactions]
        attribute innerHTML: LegacyNullToEmptyString, get = markup::inner_html, set = markup::set_shadow_inner_html;
        method getHTML(options?: GetHtmlOptionsArg) -> DomString = markup::get_html;
        #[ce_reactions]
        method setHTMLUnsafe(html: DomString) = markup::set_shadow_html_unsafe;
        method getAnimations() -> Sequence<Animation> = animation::tree_get_animations;
    }

    // `mode` is required: empty here when missing, which `attachShadow`
    // throws for. WebIDL enums as strings.
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary ShadowRootInit {
        clonable: bool = false,
        delegatesFocus: bool = false,
        mode: String = String::new(),
        serializable: bool = false,
        slotAssignment: String = String::from("named"),
    }

    interface Element : Node [Element] {
        attribute namespaceURI: Option<DomString>, get = element::namespace_uri;
        attribute prefix: Option<DomString>, get = element::prefix;
        attribute localName: DomString, get = element::local_name;
        attribute tagName: DomString, get = element::tag_name;

        #[ce_reactions]
        attribute id: DomString, get = element::id, set = element::set_id;
        #[ce_reactions]
        attribute className: DomString, get = element::class_name, set = element::set_class_name;
        // `Slottable`'s, and its `slot`.
        #[ce_reactions]
        #[unscopable]
        attribute slot: DomString, get = slot::slot, set = slot::set_slot;

        attribute children: HTMLCollection, get = parent_node::children;
        attribute firstElementChild: Option<Element>, get = parent_node::first_element_child;
        attribute lastElementChild: Option<Element>, get = parent_node::last_element_child;
        attribute childElementCount: u32, get = parent_node::child_element_count;
        // `NonDocumentTypeChildNode`'s.
        attribute previousElementSibling: Option<Element>, get = child_node::previous_element_sibling;
        attribute nextElementSibling: Option<Element>, get = child_node::next_element_sibling;

        method getAttribute(qualifiedName: AttributeQualifiedName) -> Option<DomString> = element::get_attribute;
        #[ce_reactions]
        method setAttribute(qualifiedName: AttributeQualifiedName, value: DomString) = element::set_attribute;
        #[ce_reactions]
        method removeAttribute(qualifiedName: AttributeQualifiedName) = element::remove_attribute;
        method hasAttribute(qualifiedName: AttributeQualifiedName) -> bool = element::has_attribute;
        method hasAttributes() -> bool = element::has_attributes;
        method getAttributeNames() -> Names = element::get_attribute_names;
        attribute attributes: NamedNodeMap, get = attr::attributes;
        method getAttributeNode(qualifiedName: DomString) -> Option<Attr> = attr::get_attribute_node;
        method getAttributeNodeNS(namespace: Option<DomString>, localName: DomString) -> Option<Attr> =
            attr::get_attribute_node_ns;
        #[ce_reactions]
        method setAttributeNode(attr: Attr) -> Option<Attr> = attr::set_attribute_node;
        #[ce_reactions]
        method setAttributeNodeNS(attr: Attr) -> Option<Attr> = attr::set_attribute_node;
        #[ce_reactions]
        method removeAttributeNode(attr: Attr) -> Attr = attr::remove_attribute_node;
        method getAttributeNS(namespace: Option<DomString>, localName: DomString) -> Option<DomString> =
            element::get_attribute_ns;
        #[ce_reactions]
        method setAttributeNS(namespace: Option<DomString>, qualifiedName: DomString, value: DomString) =
            element::set_attribute_ns;
        #[ce_reactions]
        method removeAttributeNS(namespace: Option<DomString>, localName: DomString) =
            element::remove_attribute_ns;
        #[ce_reactions]
        method toggleAttribute(qualifiedName: AttributeQualifiedName, force?: Option<bool>) -> bool = element::toggle_attribute;
        method hasAttributeNS(namespace: Option<DomString>, localName: DomString) -> bool =
            element::has_attribute_ns;
        #[calls_script]
        #[first(query::matches_first)]
        method matches(selectors: DomString) -> bool = query::matches;
        #[calls_script]
        #[first(query::matches_first)]
        method webkitMatchesSelector(selectors: DomString) -> bool = query::matches;
        #[calls_script]
        #[first(query::closest_first)]
        method closest(selectors: DomString) -> Option<Element> = query::closest;
        method getElementsByTagName(qualifiedName: DomString) -> HTMLCollection =
            collection::get_elements_by_tag_name;
        method getElementsByTagNameNS(namespace: Option<DomString>, localName: DomString) -> HTMLCollection =
            element::get_elements_by_tag_name_ns;
        method getElementsByClassName(classNames: DomString) -> HTMLCollection =
            collection::get_elements_by_class_name;
        #[calls_script]
        #[first(query::query_selector_first)]
        method querySelector(selectors: DomString) -> Option<Element> = query::query_selector;
        #[calls_script]
        #[first(query::query_selector_all_first)]
        method querySelectorAll(selectors: DomString) -> NodeList = query::query_selector_all;
        #[ce_reactions]
        #[unscopable]
        method append(nodes?: NodesOrStrings) = parent_node::append;
        #[ce_reactions]
        #[unscopable]
        method prepend(nodes?: NodesOrStrings) = parent_node::prepend;
        #[ce_reactions]
        #[unscopable]
        method replaceChildren(nodes?: NodesOrStrings) = parent_node::replace_children;
        // `[PutForwards=value]`.
        #[ce_reactions]
        attribute classList: DOMTokenList, get = token_list::class_list,
            set: DomString = token_list::set_class_list;
        #[ce_reactions]
        attribute innerHTML: LegacyNullToEmptyString, get = markup::inner_html, set = markup::set_inner_html;
        #[ce_reactions]
        attribute outerHTML: LegacyNullToEmptyString, get = markup::outer_html, set = markup::set_outer_html;
        #[ce_reactions]
        method insertAdjacentHTML(position: DomString, string: DomString) = markup::insert_adjacent_html;
        #[ce_reactions]
        method insertAdjacentElement(r#where: DomString, element: Element) -> Option<Element> =
            element::insert_adjacent_element;
        method insertAdjacentText(r#where: DomString, data: DomString) = element::insert_adjacent_text;
        method getHTML(options?: GetHtmlOptionsArg) -> DomString = markup::get_html;
        #[ce_reactions]
        method setHTMLUnsafe(html: DomString) = markup::set_html_unsafe;
        method attachShadow(init: ShadowRootInit) -> ShadowRoot = shadow_root::attach_shadow;
        attribute shadowRoot: Option<ShadowRoot>, get = shadow_root::shadow_root;
        attribute assignedSlot: Option<HTMLSlotElement>, get = slot::assigned_slot;
        // `ChildNode`'s.
        #[ce_reactions]
        #[unscopable]
        method before(nodes?: NodesOrStrings) = child_node::before;
        #[ce_reactions]
        #[unscopable]
        method after(nodes?: NodesOrStrings) = child_node::after;
        #[ce_reactions]
        #[unscopable]
        method replaceWith(nodes?: NodesOrStrings) = child_node::replace_with;
        #[ce_reactions]
        #[unscopable]
        method remove() = child_node::remove;

        // CSSOM View's: its boxes as laid out, and scrolling them (every
        // scroll instant).
        method getClientRects() -> DOMRectList = geometry::get_client_rects;
        method getBoundingClientRect() -> DOMRect = geometry::get_bounding_client_rect;
        method checkVisibility(options?: CheckVisibilityOptions) -> bool = geometry::check_visibility;
        attribute scrollTop: UnrestrictedDouble, get = geometry::scroll_top, set = scroll::set_scroll_top;
        attribute scrollLeft: UnrestrictedDouble, get = geometry::scroll_left, set = scroll::set_scroll_left;
        method scroll(options?: ScrollToOptions) -> PromiseOfUndefined = scroll::element_scroll_to;
        method scroll(x: UnrestrictedDouble, y: UnrestrictedDouble) -> PromiseOfUndefined = scroll::element_scroll_to_xy;
        method scrollTo(options?: ScrollToOptions) -> PromiseOfUndefined = scroll::element_scroll_to;
        method scrollTo(x: UnrestrictedDouble, y: UnrestrictedDouble) -> PromiseOfUndefined = scroll::element_scroll_to_xy;
        method scrollBy(options?: ScrollToOptions) -> PromiseOfUndefined = scroll::element_scroll_by;
        method scrollBy(x: UnrestrictedDouble, y: UnrestrictedDouble) -> PromiseOfUndefined = scroll::element_scroll_by_xy;
        method scrollIntoView(arg?: DictOrBool<ScrollIntoViewOptions>) -> PromiseOfUndefined = scroll::scroll_into_view;
        // WebIDL `long`.
        attribute scrollWidth: i32, get = geometry::scroll_width;
        attribute scrollHeight: i32, get = geometry::scroll_height;
        attribute clientTop: i32, get = geometry::client_top;
        attribute clientLeft: i32, get = geometry::client_left;
        attribute clientWidth: i32, get = geometry::client_width;
        attribute clientHeight: i32, get = geometry::client_height;
        // Web Animations' `Animatable`.
        method animate(keyframes: Keyframes, options?: AnimationOptions) -> Animation = animation::animate;
        method getAnimations(options?: GetAnimationsOptions) -> Sequence<Animation> = animation::element_get_animations;
        // Pointer Events Level 3.
        method setPointerCapture(pointerId: i32) = element::set_pointer_capture;
        method releasePointerCapture(pointerId: i32) = element::release_pointer_capture;
        method hasPointerCapture(pointerId: i32) -> bool = element::has_pointer_capture;
        // `ARIAMixin`'s strings, each as its attribute is written; those that
        // are elements (`ariaLabelledByElements`) wait for `ElementInternals`.
        #[ce_reactions]
        attribute role: Option<DomString>, get = reflect::nullable_string::<{ local::ROLE }>, set = reflect::set_nullable_string::<{ local::ROLE }>;
        #[ce_reactions]
        attribute ariaAtomic: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_ATOMIC }>, set = reflect::set_nullable_string::<{ local::ARIA_ATOMIC }>;
        #[ce_reactions]
        attribute ariaAutoComplete: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_AUTOCOMPLETE }>, set = reflect::set_nullable_string::<{ local::ARIA_AUTOCOMPLETE }>;
        #[ce_reactions]
        attribute ariaBrailleLabel: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_BRAILLELABEL }>, set = reflect::set_nullable_string::<{ local::ARIA_BRAILLELABEL }>;
        #[ce_reactions]
        attribute ariaBrailleRoleDescription: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_BRAILLEROLEDESCRIPTION }>, set = reflect::set_nullable_string::<{ local::ARIA_BRAILLEROLEDESCRIPTION }>;
        #[ce_reactions]
        attribute ariaBusy: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_BUSY }>, set = reflect::set_nullable_string::<{ local::ARIA_BUSY }>;
        #[ce_reactions]
        attribute ariaChecked: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_CHECKED }>, set = reflect::set_nullable_string::<{ local::ARIA_CHECKED }>;
        #[ce_reactions]
        attribute ariaColCount: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_COLCOUNT }>, set = reflect::set_nullable_string::<{ local::ARIA_COLCOUNT }>;
        #[ce_reactions]
        attribute ariaColIndex: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_COLINDEX }>, set = reflect::set_nullable_string::<{ local::ARIA_COLINDEX }>;
        #[ce_reactions]
        attribute ariaColIndexText: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_COLINDEXTEXT }>, set = reflect::set_nullable_string::<{ local::ARIA_COLINDEXTEXT }>;
        #[ce_reactions]
        attribute ariaColSpan: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_COLSPAN }>, set = reflect::set_nullable_string::<{ local::ARIA_COLSPAN }>;
        #[ce_reactions]
        attribute ariaCurrent: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_CURRENT }>, set = reflect::set_nullable_string::<{ local::ARIA_CURRENT }>;
        #[ce_reactions]
        attribute ariaDescription: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_DESCRIPTION }>, set = reflect::set_nullable_string::<{ local::ARIA_DESCRIPTION }>;
        #[ce_reactions]
        attribute ariaDisabled: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_DISABLED }>, set = reflect::set_nullable_string::<{ local::ARIA_DISABLED }>;
        #[ce_reactions]
        attribute ariaExpanded: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_EXPANDED }>, set = reflect::set_nullable_string::<{ local::ARIA_EXPANDED }>;
        #[ce_reactions]
        attribute ariaHasPopup: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_HASPOPUP }>, set = reflect::set_nullable_string::<{ local::ARIA_HASPOPUP }>;
        #[ce_reactions]
        attribute ariaHidden: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_HIDDEN }>, set = reflect::set_nullable_string::<{ local::ARIA_HIDDEN }>;
        #[ce_reactions]
        attribute ariaInvalid: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_INVALID }>, set = reflect::set_nullable_string::<{ local::ARIA_INVALID }>;
        #[ce_reactions]
        attribute ariaKeyShortcuts: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_KEYSHORTCUTS }>, set = reflect::set_nullable_string::<{ local::ARIA_KEYSHORTCUTS }>;
        #[ce_reactions]
        attribute ariaLabel: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_LABEL }>, set = reflect::set_nullable_string::<{ local::ARIA_LABEL }>;
        #[ce_reactions]
        attribute ariaLevel: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_LEVEL }>, set = reflect::set_nullable_string::<{ local::ARIA_LEVEL }>;
        #[ce_reactions]
        attribute ariaLive: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_LIVE }>, set = reflect::set_nullable_string::<{ local::ARIA_LIVE }>;
        #[ce_reactions]
        attribute ariaModal: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_MODAL }>, set = reflect::set_nullable_string::<{ local::ARIA_MODAL }>;
        #[ce_reactions]
        attribute ariaMultiLine: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_MULTILINE }>, set = reflect::set_nullable_string::<{ local::ARIA_MULTILINE }>;
        #[ce_reactions]
        attribute ariaMultiSelectable: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_MULTISELECTABLE }>, set = reflect::set_nullable_string::<{ local::ARIA_MULTISELECTABLE }>;
        #[ce_reactions]
        attribute ariaOrientation: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_ORIENTATION }>, set = reflect::set_nullable_string::<{ local::ARIA_ORIENTATION }>;
        #[ce_reactions]
        attribute ariaPlaceholder: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_PLACEHOLDER }>, set = reflect::set_nullable_string::<{ local::ARIA_PLACEHOLDER }>;
        #[ce_reactions]
        attribute ariaPosInSet: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_POSINSET }>, set = reflect::set_nullable_string::<{ local::ARIA_POSINSET }>;
        #[ce_reactions]
        attribute ariaPressed: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_PRESSED }>, set = reflect::set_nullable_string::<{ local::ARIA_PRESSED }>;
        #[ce_reactions]
        attribute ariaReadOnly: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_READONLY }>, set = reflect::set_nullable_string::<{ local::ARIA_READONLY }>;
        #[ce_reactions]
        attribute ariaRelevant: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_RELEVANT }>, set = reflect::set_nullable_string::<{ local::ARIA_RELEVANT }>;
        #[ce_reactions]
        attribute ariaRequired: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_REQUIRED }>, set = reflect::set_nullable_string::<{ local::ARIA_REQUIRED }>;
        #[ce_reactions]
        attribute ariaRoleDescription: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_ROLEDESCRIPTION }>, set = reflect::set_nullable_string::<{ local::ARIA_ROLEDESCRIPTION }>;
        #[ce_reactions]
        attribute ariaRowCount: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_ROWCOUNT }>, set = reflect::set_nullable_string::<{ local::ARIA_ROWCOUNT }>;
        #[ce_reactions]
        attribute ariaRowIndex: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_ROWINDEX }>, set = reflect::set_nullable_string::<{ local::ARIA_ROWINDEX }>;
        #[ce_reactions]
        attribute ariaRowIndexText: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_ROWINDEXTEXT }>, set = reflect::set_nullable_string::<{ local::ARIA_ROWINDEXTEXT }>;
        #[ce_reactions]
        attribute ariaRowSpan: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_ROWSPAN }>, set = reflect::set_nullable_string::<{ local::ARIA_ROWSPAN }>;
        #[ce_reactions]
        attribute ariaSelected: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_SELECTED }>, set = reflect::set_nullable_string::<{ local::ARIA_SELECTED }>;
        #[ce_reactions]
        attribute ariaSetSize: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_SETSIZE }>, set = reflect::set_nullable_string::<{ local::ARIA_SETSIZE }>;
        #[ce_reactions]
        attribute ariaSort: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_SORT }>, set = reflect::set_nullable_string::<{ local::ARIA_SORT }>;
        #[ce_reactions]
        attribute ariaValueMax: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_VALUEMAX }>, set = reflect::set_nullable_string::<{ local::ARIA_VALUEMAX }>;
        #[ce_reactions]
        attribute ariaValueMin: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_VALUEMIN }>, set = reflect::set_nullable_string::<{ local::ARIA_VALUEMIN }>;
        #[ce_reactions]
        attribute ariaValueNow: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_VALUENOW }>, set = reflect::set_nullable_string::<{ local::ARIA_VALUENOW }>;
        #[ce_reactions]
        attribute ariaValueText: Option<DomString>, get = reflect::nullable_string::<{ local::ARIA_VALUETEXT }>, set = reflect::set_nullable_string::<{ local::ARIA_VALUETEXT }>;
        // Fullscreen API (WHATWG Fullscreen).
        #[calls_script]
        method requestFullscreen(options?: FullscreenOptions) -> PendingPromiseOfUndefined =
            fullscreen::request_fullscreen;
        #[front]
        attribute onfullscreenchange: EventHandler, get = handlers::document_handler::<{ event_type::FULLSCREENCHANGE }>, set = handlers::set_document_handler::<_, { event_type::FULLSCREENCHANGE }>;
        #[front]
        attribute onfullscreenerror: EventHandler, get = handlers::document_handler::<{ event_type::FULLSCREENERROR }>, set = handlers::set_document_handler::<_, { event_type::FULLSCREENERROR }>;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary CheckVisibilityOptions {
        checkOpacity: bool = false,
        checkVisibilityCSS: bool = false,
        contentVisibilityAuto: bool = false,
        opacityProperty: bool = false,
        visibilityProperty: bool = false,
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary FullscreenOptions {
        navigationUI: String = String::from("auto"),
    }

    dictionary ShowPopoverOptions {
        source: Option<PopoverSourceObject<T::Node>> = None,
    }

    dictionary TogglePopoverOptions {
        force: Option<bool> = None,
        source: Option<PopoverSourceObject<T::Node>> = None,
    }

    // HTML's elements: an HTML element's interface by its local name.
    interface HTMLElement : Element [element html] {
        // `ElementCSSInlineStyle`'s; `[PutForwards=cssText]`.
        attribute style: CSSStyleProperties, get = css_style::style, set: DomString = css_style::set_style;

        // CSSOM View's. WebIDL `long`.
        attribute offsetParent: Option<Element>, get = geometry::offset_parent;
        attribute offsetTop: i32, get = geometry::offset_top;
        attribute offsetLeft: i32, get = geometry::offset_left;
        attribute offsetWidth: i32, get = geometry::offset_width;
        attribute offsetHeight: i32, get = geometry::offset_height;

        // HTML § 3.2.6.1's `innerText` and `outerText`.
        #[ce_reactions]
        attribute innerText: LegacyNullToEmptyString, get = inner_text::inner_text, set = inner_text::set_inner_text;
        #[ce_reactions]
        attribute outerText: LegacyNullToEmptyString, get = inner_text::outer_text, set = inner_text::set_outer_text;

        // HTML's `GlobalEventHandlers`: a `<body>`'s or `<frameset>`'s window-reflecting ones are its window's.
        #[front]
        attribute onabort: EventHandler, get = handlers::element_handler::<{ event_type::ABORT }>, set = handlers::set_element_handler::<_, { event_type::ABORT }>;
        #[front]
        attribute onanimationcancel: EventHandler, get = handlers::element_handler::<{ event_type::ANIMATIONCANCEL }>, set = handlers::set_element_handler::<_, { event_type::ANIMATIONCANCEL }>;
        #[front]
        attribute onanimationend: EventHandler, get = handlers::element_handler::<{ event_type::ANIMATIONEND }>, set = handlers::set_element_handler::<_, { event_type::ANIMATIONEND }>;
        #[front]
        attribute onanimationiteration: EventHandler, get = handlers::element_handler::<{ event_type::ANIMATIONITERATION }>, set = handlers::set_element_handler::<_, { event_type::ANIMATIONITERATION }>;
        #[front]
        attribute onanimationstart: EventHandler, get = handlers::element_handler::<{ event_type::ANIMATIONSTART }>, set = handlers::set_element_handler::<_, { event_type::ANIMATIONSTART }>;
        #[front]
        attribute onauxclick: EventHandler, get = handlers::element_handler::<{ event_type::AUXCLICK }>, set = handlers::set_element_handler::<_, { event_type::AUXCLICK }>;
        #[front]
        attribute onbeforeinput: EventHandler, get = handlers::element_handler::<{ event_type::BEFOREINPUT }>, set = handlers::set_element_handler::<_, { event_type::BEFOREINPUT }>;
        #[front]
        attribute onbeforematch: EventHandler, get = handlers::element_handler::<{ event_type::BEFOREMATCH }>, set = handlers::set_element_handler::<_, { event_type::BEFOREMATCH }>;
        #[front]
        attribute onbeforetoggle: EventHandler, get = handlers::element_handler::<{ event_type::BEFORETOGGLE }>, set = handlers::set_element_handler::<_, { event_type::BEFORETOGGLE }>;
        #[front]
        attribute onblur: EventHandler, get = handlers::element_handler::<{ event_type::BLUR }>, set = handlers::set_element_handler::<_, { event_type::BLUR }>;
        #[front]
        attribute oncancel: EventHandler, get = handlers::element_handler::<{ event_type::CANCEL }>, set = handlers::set_element_handler::<_, { event_type::CANCEL }>;
        #[front]
        attribute oncanplay: EventHandler, get = handlers::element_handler::<{ event_type::CANPLAY }>, set = handlers::set_element_handler::<_, { event_type::CANPLAY }>;
        #[front]
        attribute oncanplaythrough: EventHandler, get = handlers::element_handler::<{ event_type::CANPLAYTHROUGH }>, set = handlers::set_element_handler::<_, { event_type::CANPLAYTHROUGH }>;
        #[front]
        attribute onchange: EventHandler, get = handlers::element_handler::<{ event_type::CHANGE }>, set = handlers::set_element_handler::<_, { event_type::CHANGE }>;
        #[front]
        attribute onclick: EventHandler, get = handlers::element_handler::<{ event_type::CLICK }>, set = handlers::set_element_handler::<_, { event_type::CLICK }>;
        #[front]
        attribute onclose: EventHandler, get = handlers::element_handler::<{ event_type::CLOSE }>, set = handlers::set_element_handler::<_, { event_type::CLOSE }>;
        #[front]
        attribute oncommand: EventHandler, get = handlers::element_handler::<{ event_type::COMMAND }>, set = handlers::set_element_handler::<_, { event_type::COMMAND }>;
        #[front]
        attribute oncontentvisibilityautostatechange: EventHandler, get = handlers::element_handler::<{ event_type::CONTENTVISIBILITYAUTOSTATECHANGE }>, set = handlers::set_element_handler::<_, { event_type::CONTENTVISIBILITYAUTOSTATECHANGE }>;
        #[front]
        attribute oncontextlost: EventHandler, get = handlers::element_handler::<{ event_type::CONTEXTLOST }>, set = handlers::set_element_handler::<_, { event_type::CONTEXTLOST }>;
        #[front]
        attribute oncontextmenu: EventHandler, get = handlers::element_handler::<{ event_type::CONTEXTMENU }>, set = handlers::set_element_handler::<_, { event_type::CONTEXTMENU }>;
        #[front]
        attribute oncontextrestored: EventHandler, get = handlers::element_handler::<{ event_type::CONTEXTRESTORED }>, set = handlers::set_element_handler::<_, { event_type::CONTEXTRESTORED }>;
        #[front]
        attribute oncopy: EventHandler, get = handlers::element_handler::<{ event_type::COPY }>, set = handlers::set_element_handler::<_, { event_type::COPY }>;
        #[front]
        attribute oncuechange: EventHandler, get = handlers::element_handler::<{ event_type::CUECHANGE }>, set = handlers::set_element_handler::<_, { event_type::CUECHANGE }>;
        #[front]
        attribute oncut: EventHandler, get = handlers::element_handler::<{ event_type::CUT }>, set = handlers::set_element_handler::<_, { event_type::CUT }>;
        #[front]
        attribute ondblclick: EventHandler, get = handlers::element_handler::<{ event_type::DBLCLICK }>, set = handlers::set_element_handler::<_, { event_type::DBLCLICK }>;
        #[front]
        attribute ondrag: EventHandler, get = handlers::element_handler::<{ event_type::DRAG }>, set = handlers::set_element_handler::<_, { event_type::DRAG }>;
        #[front]
        attribute ondragend: EventHandler, get = handlers::element_handler::<{ event_type::DRAGEND }>, set = handlers::set_element_handler::<_, { event_type::DRAGEND }>;
        #[front]
        attribute ondragenter: EventHandler, get = handlers::element_handler::<{ event_type::DRAGENTER }>, set = handlers::set_element_handler::<_, { event_type::DRAGENTER }>;
        #[front]
        attribute ondragleave: EventHandler, get = handlers::element_handler::<{ event_type::DRAGLEAVE }>, set = handlers::set_element_handler::<_, { event_type::DRAGLEAVE }>;
        #[front]
        attribute ondragover: EventHandler, get = handlers::element_handler::<{ event_type::DRAGOVER }>, set = handlers::set_element_handler::<_, { event_type::DRAGOVER }>;
        #[front]
        attribute ondragstart: EventHandler, get = handlers::element_handler::<{ event_type::DRAGSTART }>, set = handlers::set_element_handler::<_, { event_type::DRAGSTART }>;
        #[front]
        attribute ondrop: EventHandler, get = handlers::element_handler::<{ event_type::DROP }>, set = handlers::set_element_handler::<_, { event_type::DROP }>;
        #[front]
        attribute ondurationchange: EventHandler, get = handlers::element_handler::<{ event_type::DURATIONCHANGE }>, set = handlers::set_element_handler::<_, { event_type::DURATIONCHANGE }>;
        #[front]
        attribute onemptied: EventHandler, get = handlers::element_handler::<{ event_type::EMPTIED }>, set = handlers::set_element_handler::<_, { event_type::EMPTIED }>;
        #[front]
        attribute onended: EventHandler, get = handlers::element_handler::<{ event_type::ENDED }>, set = handlers::set_element_handler::<_, { event_type::ENDED }>;
        #[front]
        attribute onerror: EventHandler, get = handlers::element_handler::<{ event_type::ERROR }>, set = handlers::set_element_handler::<_, { event_type::ERROR }>;
        #[front]
        attribute onfocus: EventHandler, get = handlers::element_handler::<{ event_type::FOCUS }>, set = handlers::set_element_handler::<_, { event_type::FOCUS }>;
        #[front]
        attribute onformdata: EventHandler, get = handlers::element_handler::<{ event_type::FORMDATA }>, set = handlers::set_element_handler::<_, { event_type::FORMDATA }>;
        #[front]
        attribute ongotpointercapture: EventHandler, get = handlers::element_handler::<{ event_type::GOTPOINTERCAPTURE }>, set = handlers::set_element_handler::<_, { event_type::GOTPOINTERCAPTURE }>;
        #[front]
        attribute oninput: EventHandler, get = handlers::element_handler::<{ event_type::INPUT }>, set = handlers::set_element_handler::<_, { event_type::INPUT }>;
        #[front]
        attribute oninvalid: EventHandler, get = handlers::element_handler::<{ event_type::INVALID }>, set = handlers::set_element_handler::<_, { event_type::INVALID }>;
        #[front]
        attribute onkeydown: EventHandler, get = handlers::element_handler::<{ event_type::KEYDOWN }>, set = handlers::set_element_handler::<_, { event_type::KEYDOWN }>;
        #[front]
        attribute onkeypress: EventHandler, get = handlers::element_handler::<{ event_type::KEYPRESS }>, set = handlers::set_element_handler::<_, { event_type::KEYPRESS }>;
        #[front]
        attribute onkeyup: EventHandler, get = handlers::element_handler::<{ event_type::KEYUP }>, set = handlers::set_element_handler::<_, { event_type::KEYUP }>;
        #[front]
        attribute onload: EventHandler, get = handlers::element_handler::<{ event_type::LOAD }>, set = handlers::set_element_handler::<_, { event_type::LOAD }>;
        #[front]
        attribute onloadeddata: EventHandler, get = handlers::element_handler::<{ event_type::LOADEDDATA }>, set = handlers::set_element_handler::<_, { event_type::LOADEDDATA }>;
        #[front]
        attribute onloadedmetadata: EventHandler, get = handlers::element_handler::<{ event_type::LOADEDMETADATA }>, set = handlers::set_element_handler::<_, { event_type::LOADEDMETADATA }>;
        #[front]
        attribute onloadstart: EventHandler, get = handlers::element_handler::<{ event_type::LOADSTART }>, set = handlers::set_element_handler::<_, { event_type::LOADSTART }>;
        #[front]
        attribute onlostpointercapture: EventHandler, get = handlers::element_handler::<{ event_type::LOSTPOINTERCAPTURE }>, set = handlers::set_element_handler::<_, { event_type::LOSTPOINTERCAPTURE }>;
        #[front]
        attribute onmousedown: EventHandler, get = handlers::element_handler::<{ event_type::MOUSEDOWN }>, set = handlers::set_element_handler::<_, { event_type::MOUSEDOWN }>;
        #[front]
        attribute onmouseenter: EventHandler, get = handlers::element_handler::<{ event_type::MOUSEENTER }>, set = handlers::set_element_handler::<_, { event_type::MOUSEENTER }>;
        #[front]
        attribute onmouseleave: EventHandler, get = handlers::element_handler::<{ event_type::MOUSELEAVE }>, set = handlers::set_element_handler::<_, { event_type::MOUSELEAVE }>;
        #[front]
        attribute onmousemove: EventHandler, get = handlers::element_handler::<{ event_type::MOUSEMOVE }>, set = handlers::set_element_handler::<_, { event_type::MOUSEMOVE }>;
        #[front]
        attribute onmouseout: EventHandler, get = handlers::element_handler::<{ event_type::MOUSEOUT }>, set = handlers::set_element_handler::<_, { event_type::MOUSEOUT }>;
        #[front]
        attribute onmouseover: EventHandler, get = handlers::element_handler::<{ event_type::MOUSEOVER }>, set = handlers::set_element_handler::<_, { event_type::MOUSEOVER }>;
        #[front]
        attribute onmouseup: EventHandler, get = handlers::element_handler::<{ event_type::MOUSEUP }>, set = handlers::set_element_handler::<_, { event_type::MOUSEUP }>;
        #[front]
        attribute onmousewheel: EventHandler, get = handlers::element_handler::<{ event_type::MOUSEWHEEL }>, set = handlers::set_element_handler::<_, { event_type::MOUSEWHEEL }>;
        #[front]
        attribute onpaste: EventHandler, get = handlers::element_handler::<{ event_type::PASTE }>, set = handlers::set_element_handler::<_, { event_type::PASTE }>;
        #[front]
        attribute onpause: EventHandler, get = handlers::element_handler::<{ event_type::PAUSE }>, set = handlers::set_element_handler::<_, { event_type::PAUSE }>;
        #[front]
        attribute onplay: EventHandler, get = handlers::element_handler::<{ event_type::PLAY }>, set = handlers::set_element_handler::<_, { event_type::PLAY }>;
        #[front]
        attribute onplaying: EventHandler, get = handlers::element_handler::<{ event_type::PLAYING }>, set = handlers::set_element_handler::<_, { event_type::PLAYING }>;
        #[front]
        attribute onpointercancel: EventHandler, get = handlers::element_handler::<{ event_type::POINTERCANCEL }>, set = handlers::set_element_handler::<_, { event_type::POINTERCANCEL }>;
        #[front]
        attribute onpointerdown: EventHandler, get = handlers::element_handler::<{ event_type::POINTERDOWN }>, set = handlers::set_element_handler::<_, { event_type::POINTERDOWN }>;
        #[front]
        attribute onpointerenter: EventHandler, get = handlers::element_handler::<{ event_type::POINTERENTER }>, set = handlers::set_element_handler::<_, { event_type::POINTERENTER }>;
        #[front]
        attribute onpointerleave: EventHandler, get = handlers::element_handler::<{ event_type::POINTERLEAVE }>, set = handlers::set_element_handler::<_, { event_type::POINTERLEAVE }>;
        #[front]
        attribute onpointermove: EventHandler, get = handlers::element_handler::<{ event_type::POINTERMOVE }>, set = handlers::set_element_handler::<_, { event_type::POINTERMOVE }>;
        #[front]
        attribute onpointerout: EventHandler, get = handlers::element_handler::<{ event_type::POINTEROUT }>, set = handlers::set_element_handler::<_, { event_type::POINTEROUT }>;
        #[front]
        attribute onpointerover: EventHandler, get = handlers::element_handler::<{ event_type::POINTEROVER }>, set = handlers::set_element_handler::<_, { event_type::POINTEROVER }>;
        #[front]
        attribute onpointerup: EventHandler, get = handlers::element_handler::<{ event_type::POINTERUP }>, set = handlers::set_element_handler::<_, { event_type::POINTERUP }>;
        #[front]
        attribute onprogress: EventHandler, get = handlers::element_handler::<{ event_type::PROGRESS }>, set = handlers::set_element_handler::<_, { event_type::PROGRESS }>;
        #[front]
        attribute onratechange: EventHandler, get = handlers::element_handler::<{ event_type::RATECHANGE }>, set = handlers::set_element_handler::<_, { event_type::RATECHANGE }>;
        #[front]
        attribute onreset: EventHandler, get = handlers::element_handler::<{ event_type::RESET }>, set = handlers::set_element_handler::<_, { event_type::RESET }>;
        #[front]
        attribute onresize: EventHandler, get = handlers::element_handler::<{ event_type::RESIZE }>, set = handlers::set_element_handler::<_, { event_type::RESIZE }>;
        #[front]
        attribute onscroll: EventHandler, get = handlers::element_handler::<{ event_type::SCROLL }>, set = handlers::set_element_handler::<_, { event_type::SCROLL }>;
        #[front]
        attribute onscrollend: EventHandler, get = handlers::element_handler::<{ event_type::SCROLLEND }>, set = handlers::set_element_handler::<_, { event_type::SCROLLEND }>;
        #[front]
        attribute onsecuritypolicyviolation: EventHandler, get = handlers::element_handler::<{ event_type::SECURITYPOLICYVIOLATION }>, set = handlers::set_element_handler::<_, { event_type::SECURITYPOLICYVIOLATION }>;
        #[front]
        attribute onseeked: EventHandler, get = handlers::element_handler::<{ event_type::SEEKED }>, set = handlers::set_element_handler::<_, { event_type::SEEKED }>;
        #[front]
        attribute onseeking: EventHandler, get = handlers::element_handler::<{ event_type::SEEKING }>, set = handlers::set_element_handler::<_, { event_type::SEEKING }>;
        #[front]
        attribute onselect: EventHandler, get = handlers::element_handler::<{ event_type::SELECT }>, set = handlers::set_element_handler::<_, { event_type::SELECT }>;
        #[front]
        attribute onselectionchange: EventHandler, get = handlers::element_handler::<{ event_type::SELECTIONCHANGE }>, set = handlers::set_element_handler::<_, { event_type::SELECTIONCHANGE }>;
        #[front]
        attribute onselectstart: EventHandler, get = handlers::element_handler::<{ event_type::SELECTSTART }>, set = handlers::set_element_handler::<_, { event_type::SELECTSTART }>;
        #[front]
        attribute onslotchange: EventHandler, get = handlers::element_handler::<{ event_type::SLOTCHANGE }>, set = handlers::set_element_handler::<_, { event_type::SLOTCHANGE }>;
        #[front]
        attribute onstalled: EventHandler, get = handlers::element_handler::<{ event_type::STALLED }>, set = handlers::set_element_handler::<_, { event_type::STALLED }>;
        #[front]
        attribute onsubmit: EventHandler, get = handlers::element_handler::<{ event_type::SUBMIT }>, set = handlers::set_element_handler::<_, { event_type::SUBMIT }>;
        #[front]
        attribute onsuspend: EventHandler, get = handlers::element_handler::<{ event_type::SUSPEND }>, set = handlers::set_element_handler::<_, { event_type::SUSPEND }>;
        #[front]
        attribute ontimeupdate: EventHandler, get = handlers::element_handler::<{ event_type::TIMEUPDATE }>, set = handlers::set_element_handler::<_, { event_type::TIMEUPDATE }>;
        #[front]
        attribute ontoggle: EventHandler, get = handlers::element_handler::<{ event_type::TOGGLE }>, set = handlers::set_element_handler::<_, { event_type::TOGGLE }>;
        #[front]
        attribute ontransitioncancel: EventHandler, get = handlers::element_handler::<{ event_type::TRANSITIONCANCEL }>, set = handlers::set_element_handler::<_, { event_type::TRANSITIONCANCEL }>;
        #[front]
        attribute ontransitionend: EventHandler, get = handlers::element_handler::<{ event_type::TRANSITIONEND }>, set = handlers::set_element_handler::<_, { event_type::TRANSITIONEND }>;
        #[front]
        attribute ontransitionrun: EventHandler, get = handlers::element_handler::<{ event_type::TRANSITIONRUN }>, set = handlers::set_element_handler::<_, { event_type::TRANSITIONRUN }>;
        #[front]
        attribute ontransitionstart: EventHandler, get = handlers::element_handler::<{ event_type::TRANSITIONSTART }>, set = handlers::set_element_handler::<_, { event_type::TRANSITIONSTART }>;
        #[front]
        attribute onvolumechange: EventHandler, get = handlers::element_handler::<{ event_type::VOLUMECHANGE }>, set = handlers::set_element_handler::<_, { event_type::VOLUMECHANGE }>;
        #[front]
        attribute onwaiting: EventHandler, get = handlers::element_handler::<{ event_type::WAITING }>, set = handlers::set_element_handler::<_, { event_type::WAITING }>;
        #[front]
        attribute onwebkitanimationend: EventHandler, get = handlers::element_handler::<{ event_type::WEBKIT_ANIMATION_END }>, set = handlers::set_element_handler::<_, { event_type::WEBKIT_ANIMATION_END }>;
        #[front]
        attribute onwebkitanimationiteration: EventHandler, get = handlers::element_handler::<{ event_type::WEBKIT_ANIMATION_ITERATION }>, set = handlers::set_element_handler::<_, { event_type::WEBKIT_ANIMATION_ITERATION }>;
        #[front]
        attribute onwebkitanimationstart: EventHandler, get = handlers::element_handler::<{ event_type::WEBKIT_ANIMATION_START }>, set = handlers::set_element_handler::<_, { event_type::WEBKIT_ANIMATION_START }>;
        #[front]
        attribute onwebkittransitionend: EventHandler, get = handlers::element_handler::<{ event_type::WEBKIT_TRANSITION_END }>, set = handlers::set_element_handler::<_, { event_type::WEBKIT_TRANSITION_END }>;
        #[front]
        attribute onwheel: EventHandler, get = handlers::element_handler::<{ event_type::WHEEL }>, set = handlers::set_element_handler::<_, { event_type::WHEEL }>;
        #[ce_reactions]
        attribute title: DomString, get = reflect::string::<{ local::TITLE }>, set = reflect::set_string::<{ local::TITLE }>;
        #[ce_reactions]
        attribute lang: DomString, get = reflect::string::<{ local::LANG }>, set = reflect::set_string::<{ local::LANG }>;
        #[ce_reactions]
        attribute translate: bool, get = html::translate, set = html::set_translate;
        #[ce_reactions]
        attribute dir: DomString, get = html::dir, set = reflect::set_string::<{ local::DIR }>;
        #[ce_reactions]
        attribute hidden: Hidden, get = html::hidden, set = html::set_hidden;
        #[ce_reactions]
        attribute inert: bool, get = reflect::boolean::<{ local::INERT }>, set = reflect::set_boolean::<{ local::INERT }>;
        #[ce_reactions]
        attribute popover: Option<DomString>, get = popover::popover, set = popover::set_popover;
        #[calls_script]
        method showPopover(options?: ShowPopoverOptionsArg) = popover::show_popover;
        #[calls_script]
        method hidePopover() = popover::hide_popover;
        #[calls_script]
        method togglePopover(options?: TogglePopoverOptionsArg) -> bool = popover::toggle_popover;
        // HTML's user interaction.
        #[calls_script]
        method click() = activation::click;
        #[ce_reactions]
        attribute accessKey: DomString, get = reflect::string::<{ local::ACCESSKEY }>, set = reflect::set_string::<{ local::ACCESSKEY }>;
        #[ce_reactions]
        attribute draggable: bool, get = html::draggable, set = html::set_draggable;
        #[ce_reactions]
        attribute spellcheck: bool, get = html::spellcheck, set = html::set_spellcheck;
        #[ce_reactions]
        attribute autocapitalize: DomString, get = html::autocapitalize, set = html::set_autocapitalize;
        // `ElementContentEditable`'s.
        #[ce_reactions]
        attribute contentEditable: DomString, get = html::content_editable, set = html::set_content_editable;
        #[ce_reactions]
        attribute enterKeyHint: DomString, get = html::enter_key_hint, set = html::set_enter_key_hint;
        attribute isContentEditable: bool, get = html::is_content_editable;
        #[ce_reactions]
        attribute inputMode: DomString, get = html::input_mode, set = reflect::set_string::<{ local::INPUTMODE }>;

        #[ce_reactions]
        attribute autofocus: bool, get = reflect::boolean::<{ local::AUTOFOCUS }>, set = reflect::set_boolean::<{ local::AUTOFOCUS }>;

        // `[HTMLConstructor]`: a custom element's `super()`.
        #[front]
        #[window]
        constructor() = custom_elements::html_constructor;

        // `HTMLOrSVGElement`'s focus, which dispatches the focus events.
        #[ce_reactions]
        attribute tabIndex: i32, get = focus::tab_index, set = focus::set_tab_index;
        #[calls_script]
        method focus(options?: FocusOptions) = focus::focus;
        #[calls_script]
        method blur() = focus::blur;
        // `HTMLOrSVGElement`'s.
        attribute dataset: DOMStringMap, get = dataset::dataset;
        attribute nonce: DomString, get = csp::nonce, set = csp::set_nonce;
    }

    dictionary AssignedNodesOptions {
        flatten: bool = false,
    }

    interface HTMLSlotElement : HTMLElement [element html slot] {
        #[ce_reactions]
        attribute name: DomString, get = html::name, set = html::set_name;
        method assignedNodes(options?: AssignedNodesOptions) -> Sequence<Node> = slot::assigned_nodes;
        method assignedElements(options?: AssignedNodesOptions) -> Sequence<Element> = slot::assigned_elements;
        method assign(nodes?: Slottables) = slot::assign;
    }

    interface HTMLTemplateElement : HTMLElement [element html template] {
        attribute content: DocumentFragment, get = html::template_content;
        #[ce_reactions]
        attribute shadowRootMode: DomString, get = html::shadow_root_mode, set = html::set_shadow_root_mode;
        #[ce_reactions]
        attribute shadowRootDelegatesFocus: bool, get = html::shadow_root_delegates_focus,
            set = html::set_shadow_root_delegates_focus;
        #[ce_reactions]
        attribute shadowRootClonable: bool, get = html::shadow_root_clonable, set = html::set_shadow_root_clonable;
        #[ce_reactions]
        attribute shadowRootSerializable: bool, get = html::shadow_root_serializable,
            set = html::set_shadow_root_serializable;
    }

    interface HTMLMetaElement : HTMLElement [element html meta] {
        #[ce_reactions]
        attribute name: DomString, get = html::name, set = html::set_name;
        #[ce_reactions]
        attribute httpEquiv: DomString, get = reflect::string::<{ local::HTTP_EQUIV }>, set = reflect::set_string::<{ local::HTTP_EQUIV }>;
        #[ce_reactions]
        attribute content: DomString, get = html::content, set = html::set_content;
    }

    // `LinkStyle`'s `sheet` (CSSOM's); no `blocking`.
    interface HTMLStyleElement : HTMLElement [element html style] {
        attribute disabled: bool, get = css_style_sheet::style_disabled, set = css_style_sheet::set_style_disabled;
        attribute sheet: Option<CSSStyleSheet>, get = css_style_sheet::sheet;
        #[ce_reactions]
        attribute media: DomString, get = reflect::string::<{ local::MEDIA }>, set = reflect::set_string::<{ local::MEDIA }>;
        // Obsolete.
        #[ce_reactions]
        attribute type: DomString, get = reflect::string::<{ local::TYPE }>, set = reflect::set_string::<{ local::TYPE }>;
    }

    interface HTMLHtmlElement : HTMLElement [element html html] {
        #[ce_reactions]
        attribute version: DomString, get = reflect::string::<{ local::VERSION }>, set = reflect::set_string::<{ local::VERSION }>;
    }

    interface HTMLHeadElement : HTMLElement [element html head] {
    }

    interface HTMLTitleElement : HTMLElement [element html title] {
        #[ce_reactions]
        attribute text: DomString, get = hyperlink::text, set = hyperlink::set_text;
    }

    interface HTMLBodyElement : HTMLElement [element html body] {
        #[ce_reactions]
        attribute text: DomString, get = reflect::string::<{ local::TEXT }>, set: LegacyNullToEmptyString = reflect::set_string::<{ local::TEXT }>;
        #[ce_reactions]
        attribute link: DomString, get = reflect::string::<{ local::LINK }>, set: LegacyNullToEmptyString = reflect::set_string::<{ local::LINK }>;
        #[ce_reactions]
        attribute vLink: DomString, get = reflect::string::<{ local::VLINK }>, set: LegacyNullToEmptyString = reflect::set_string::<{ local::VLINK }>;
        #[ce_reactions]
        attribute aLink: DomString, get = reflect::string::<{ local::ALINK }>, set: LegacyNullToEmptyString = reflect::set_string::<{ local::ALINK }>;
        #[ce_reactions]
        attribute bgColor: DomString, get = reflect::string::<{ local::BGCOLOR }>, set: LegacyNullToEmptyString = reflect::set_string::<{ local::BGCOLOR }>;
        #[ce_reactions]
        attribute background: DomString, get = reflect::string::<{ local::BACKGROUND }>, set = reflect::set_string::<{ local::BACKGROUND }>;
        // HTML's `WindowEventHandlers`: its window's.
        #[front]
        attribute onafterprint: EventHandler, get = handlers::element_handler::<{ event_type::AFTERPRINT }>, set = handlers::set_element_handler::<_, { event_type::AFTERPRINT }>;
        #[front]
        attribute onbeforeprint: EventHandler, get = handlers::element_handler::<{ event_type::BEFOREPRINT }>, set = handlers::set_element_handler::<_, { event_type::BEFOREPRINT }>;
        #[front]
        attribute onbeforeunload: EventHandler, get = handlers::element_handler::<{ event_type::BEFOREUNLOAD }>, set = handlers::set_element_handler::<_, { event_type::BEFOREUNLOAD }>;
        #[front]
        attribute onhashchange: EventHandler, get = handlers::element_handler::<{ event_type::HASHCHANGE }>, set = handlers::set_element_handler::<_, { event_type::HASHCHANGE }>;
        #[front]
        attribute onlanguagechange: EventHandler, get = handlers::element_handler::<{ event_type::LANGUAGECHANGE }>, set = handlers::set_element_handler::<_, { event_type::LANGUAGECHANGE }>;
        #[front]
        attribute onmessage: EventHandler, get = handlers::element_handler::<{ event_type::MESSAGE }>, set = handlers::set_element_handler::<_, { event_type::MESSAGE }>;
        #[front]
        attribute onmessageerror: EventHandler, get = handlers::element_handler::<{ event_type::MESSAGEERROR }>, set = handlers::set_element_handler::<_, { event_type::MESSAGEERROR }>;
        #[front]
        attribute onoffline: EventHandler, get = handlers::element_handler::<{ event_type::OFFLINE }>, set = handlers::set_element_handler::<_, { event_type::OFFLINE }>;
        #[front]
        attribute ononline: EventHandler, get = handlers::element_handler::<{ event_type::ONLINE }>, set = handlers::set_element_handler::<_, { event_type::ONLINE }>;
        #[front]
        attribute onpagehide: EventHandler, get = handlers::element_handler::<{ event_type::PAGEHIDE }>, set = handlers::set_element_handler::<_, { event_type::PAGEHIDE }>;
        #[front]
        attribute onpagereveal: EventHandler, get = handlers::element_handler::<{ event_type::PAGEREVEAL }>, set = handlers::set_element_handler::<_, { event_type::PAGEREVEAL }>;
        #[front]
        attribute onpageshow: EventHandler, get = handlers::element_handler::<{ event_type::PAGESHOW }>, set = handlers::set_element_handler::<_, { event_type::PAGESHOW }>;
        #[front]
        attribute onpageswap: EventHandler, get = handlers::element_handler::<{ event_type::PAGESWAP }>, set = handlers::set_element_handler::<_, { event_type::PAGESWAP }>;
        #[front]
        attribute onpopstate: EventHandler, get = handlers::element_handler::<{ event_type::POPSTATE }>, set = handlers::set_element_handler::<_, { event_type::POPSTATE }>;
        #[front]
        attribute onrejectionhandled: EventHandler, get = handlers::element_handler::<{ event_type::REJECTIONHANDLED }>, set = handlers::set_element_handler::<_, { event_type::REJECTIONHANDLED }>;
        #[front]
        attribute onstorage: EventHandler, get = handlers::element_handler::<{ event_type::STORAGE }>, set = handlers::set_element_handler::<_, { event_type::STORAGE }>;
        #[front]
        attribute onunhandledrejection: EventHandler, get = handlers::element_handler::<{ event_type::UNHANDLEDREJECTION }>, set = handlers::set_element_handler::<_, { event_type::UNHANDLEDREJECTION }>;
        #[front]
        attribute onunload: EventHandler, get = handlers::element_handler::<{ event_type::UNLOAD }>, set = handlers::set_element_handler::<_, { event_type::UNLOAD }>;
    }

    interface HTMLHeadingElement : HTMLElement [element html h1 h2 h3 h4 h5 h6] {
        #[ce_reactions]
        attribute align: DomString, get = reflect::string::<{ local::ALIGN }>, set = reflect::set_string::<{ local::ALIGN }>;
    }

    interface HTMLParagraphElement : HTMLElement [element html p] {
        #[ce_reactions]
        attribute align: DomString, get = reflect::string::<{ local::ALIGN }>, set = reflect::set_string::<{ local::ALIGN }>;
    }

    interface HTMLHRElement : HTMLElement [element html hr] {
        #[ce_reactions]
        attribute align: DomString, get = reflect::string::<{ local::ALIGN }>, set = reflect::set_string::<{ local::ALIGN }>;
        #[ce_reactions]
        attribute color: DomString, get = reflect::string::<{ local::COLOR }>, set = reflect::set_string::<{ local::COLOR }>;
        #[ce_reactions]
        attribute noShade: bool, get = reflect::boolean::<{ local::NOSHADE }>, set = reflect::set_boolean::<{ local::NOSHADE }>;
        #[ce_reactions]
        attribute size: DomString, get = reflect::string::<{ local::SIZE }>, set = reflect::set_string::<{ local::SIZE }>;
        #[ce_reactions]
        attribute width: DomString, get = reflect::string::<{ local::WIDTH }>, set = reflect::set_string::<{ local::WIDTH }>;
    }

    interface HTMLPreElement : HTMLElement [element html pre listing xmp] {
        #[ce_reactions]
        attribute width: i32, get = reflect::long::<{ local::WIDTH }, 0>, set = reflect::set_long::<{ local::WIDTH }>;
    }

    interface HTMLQuoteElement : HTMLElement [element html blockquote q] {
        #[ce_reactions]
        attribute cite: DomString, get = reflect::url::<{ local::CITE }>, set = reflect::set_string::<{ local::CITE }>;
    }

    interface HTMLOListElement : HTMLElement [element html ol] {
        #[ce_reactions]
        attribute reversed: bool, get = reflect::boolean::<{ local::REVERSED }>, set = reflect::set_boolean::<{ local::REVERSED }>;
        #[ce_reactions]
        attribute start: i32, get = reflect::long::<{ local::START }, 1>, set = reflect::set_long::<{ local::START }>;
        #[ce_reactions]
        attribute type: DomString, get = reflect::string::<{ local::TYPE }>, set = reflect::set_string::<{ local::TYPE }>;
        #[ce_reactions]
        attribute compact: bool, get = reflect::boolean::<{ local::COMPACT }>, set = reflect::set_boolean::<{ local::COMPACT }>;
    }

    interface HTMLUListElement : HTMLElement [element html ul] {
        #[ce_reactions]
        attribute compact: bool, get = reflect::boolean::<{ local::COMPACT }>, set = reflect::set_boolean::<{ local::COMPACT }>;
        #[ce_reactions]
        attribute type: DomString, get = reflect::string::<{ local::TYPE }>, set = reflect::set_string::<{ local::TYPE }>;
    }

    interface HTMLMenuElement : HTMLElement [element html menu] {
        #[ce_reactions]
        attribute compact: bool, get = reflect::boolean::<{ local::COMPACT }>, set = reflect::set_boolean::<{ local::COMPACT }>;
    }

    interface HTMLLIElement : HTMLElement [element html li] {
        #[ce_reactions]
        attribute value: i32, get = reflect::long::<{ local::VALUE }, 0>, set = reflect::set_long::<{ local::VALUE }>;
        #[ce_reactions]
        attribute type: DomString, get = reflect::string::<{ local::TYPE }>, set = reflect::set_string::<{ local::TYPE }>;
    }

    interface HTMLDListElement : HTMLElement [element html dl] {
        #[ce_reactions]
        attribute compact: bool, get = reflect::boolean::<{ local::COMPACT }>, set = reflect::set_boolean::<{ local::COMPACT }>;
    }

    interface HTMLDivElement : HTMLElement [element html div] {
        #[ce_reactions]
        attribute align: DomString, get = reflect::string::<{ local::ALIGN }>, set = reflect::set_string::<{ local::ALIGN }>;
    }

    interface HTMLDataElement : HTMLElement [element html data] {
        #[ce_reactions]
        attribute value: DomString, get = reflect::string::<{ local::VALUE }>, set = reflect::set_string::<{ local::VALUE }>;
    }

    interface HTMLTimeElement : HTMLElement [element html time] {
        #[ce_reactions]
        attribute dateTime: DomString, get = reflect::string::<{ local::DATETIME }>, set = reflect::set_string::<{ local::DATETIME }>;
    }

    interface HTMLSpanElement : HTMLElement [element html span] {
    }

    interface HTMLBRElement : HTMLElement [element html br] {
        #[ce_reactions]
        attribute clear: DomString, get = reflect::string::<{ local::CLEAR }>, set = reflect::set_string::<{ local::CLEAR }>;
    }

    interface HTMLModElement : HTMLElement [element html ins del] {
        #[ce_reactions]
        attribute cite: DomString, get = reflect::url::<{ local::CITE }>, set = reflect::set_string::<{ local::CITE }>;
        #[ce_reactions]
        attribute dateTime: DomString, get = reflect::string::<{ local::DATETIME }>, set = reflect::set_string::<{ local::DATETIME }>;
    }

    interface HTMLDirectoryElement : HTMLElement [element html dir] {
        #[ce_reactions]
        attribute compact: bool, get = reflect::boolean::<{ local::COMPACT }>, set = reflect::set_boolean::<{ local::COMPACT }>;
    }

    interface HTMLFontElement : HTMLElement [element html font] {
        #[ce_reactions]
        attribute color: DomString, get = reflect::string::<{ local::COLOR }>, set: LegacyNullToEmptyString = reflect::set_string::<{ local::COLOR }>;
        #[ce_reactions]
        attribute face: DomString, get = reflect::string::<{ local::FACE }>, set = reflect::set_string::<{ local::FACE }>;
        #[ce_reactions]
        attribute size: DomString, get = reflect::string::<{ local::SIZE }>, set = reflect::set_string::<{ local::SIZE }>;
    }

    interface HTMLParamElement : HTMLElement [element html param] {
        #[ce_reactions]
        attribute name: DomString, get = reflect::string::<{ local::NAME }>, set = reflect::set_string::<{ local::NAME }>;
        #[ce_reactions]
        attribute value: DomString, get = reflect::string::<{ local::VALUE }>, set = reflect::set_string::<{ local::VALUE }>;
        #[ce_reactions]
        attribute type: DomString, get = reflect::string::<{ local::TYPE }>, set = reflect::set_string::<{ local::TYPE }>;
        #[ce_reactions]
        attribute valueType: DomString, get = reflect::string::<{ local::VALUETYPE }>, set = reflect::set_string::<{ local::VALUETYPE }>;
    }

    interface HTMLMapElement : HTMLElement [element html map] {
        #[ce_reactions]
        attribute name: DomString, get = reflect::string::<{ local::NAME }>, set = reflect::set_string::<{ local::NAME }>;
        attribute areas: HTMLCollection, get = table::map_areas;
    }

    interface HTMLTableElement : HTMLElement [element html table] {
        #[ce_reactions]
        attribute caption: Option<HTMLTableCaptionElement>, get = table::caption, set = table::set_caption;
        method createCaption() -> HTMLTableCaptionElement = table::create_caption;
        #[ce_reactions]
        method deleteCaption() = table::delete_caption;
        #[ce_reactions]
        attribute tHead: Option<HTMLTableSectionElement>, get = table::t_head, set = table::set_t_head;
        method createTHead() -> HTMLTableSectionElement = table::create_t_head;
        #[ce_reactions]
        method deleteTHead() = table::delete_t_head;
        #[ce_reactions]
        attribute tFoot: Option<HTMLTableSectionElement>, get = table::t_foot, set = table::set_t_foot;
        method createTFoot() -> HTMLTableSectionElement = table::create_t_foot;
        #[ce_reactions]
        method deleteTFoot() = table::delete_t_foot;
        attribute tBodies: HTMLCollection, get = table::t_bodies;
        method createTBody() -> HTMLTableSectionElement = table::create_t_body;
        attribute rows: HTMLCollection, get = table::table_rows;
        method insertRow(index?: LongDefaultMinusOne) -> HTMLTableRowElement = table::insert_row;
        #[ce_reactions]
        method deleteRow(index: i32) = table::delete_row;
        // Obsolete.
        #[ce_reactions]
        attribute align: DomString, get = reflect::string::<{ local::ALIGN }>, set = reflect::set_string::<{ local::ALIGN }>;
        #[ce_reactions]
        attribute border: DomString, get = reflect::string::<{ local::BORDER }>, set = reflect::set_string::<{ local::BORDER }>;
        #[ce_reactions]
        attribute frame: DomString, get = reflect::string::<{ local::FRAME }>, set = reflect::set_string::<{ local::FRAME }>;
        #[ce_reactions]
        attribute rules: DomString, get = reflect::string::<{ local::RULES }>, set = reflect::set_string::<{ local::RULES }>;
        #[ce_reactions]
        attribute summary: DomString, get = reflect::string::<{ local::SUMMARY }>, set = reflect::set_string::<{ local::SUMMARY }>;
        #[ce_reactions]
        attribute width: DomString, get = reflect::string::<{ local::WIDTH }>, set = reflect::set_string::<{ local::WIDTH }>;
        #[ce_reactions]
        attribute bgColor: DomString, get = reflect::string::<{ local::BGCOLOR }>, set: LegacyNullToEmptyString = reflect::set_string::<{ local::BGCOLOR }>;
        #[ce_reactions]
        attribute cellPadding: DomString, get = reflect::string::<{ local::CELLPADDING }>, set: LegacyNullToEmptyString = reflect::set_string::<{ local::CELLPADDING }>;
        #[ce_reactions]
        attribute cellSpacing: DomString, get = reflect::string::<{ local::CELLSPACING }>, set: LegacyNullToEmptyString = reflect::set_string::<{ local::CELLSPACING }>;
    }

    interface HTMLTableCaptionElement : HTMLElement [element html caption] {
        #[ce_reactions]
        attribute align: DomString, get = reflect::string::<{ local::ALIGN }>, set = reflect::set_string::<{ local::ALIGN }>;
    }

    interface HTMLTableColElement : HTMLElement [element html col colgroup] {
        #[ce_reactions]
        attribute span: u32, get = reflect::clamped::<{ local::SPAN }, 1, 1, 1000>, set = reflect::set_unsigned::<{ local::SPAN }, 1>;
        // Obsolete.
        #[ce_reactions]
        attribute align: DomString, get = reflect::string::<{ local::ALIGN }>, set = reflect::set_string::<{ local::ALIGN }>;
        #[ce_reactions]
        attribute ch: DomString, get = reflect::string::<{ local::CHAR }>, set = reflect::set_string::<{ local::CHAR }>;
        #[ce_reactions]
        attribute chOff: DomString, get = reflect::string::<{ local::CHAROFF }>, set = reflect::set_string::<{ local::CHAROFF }>;
        #[ce_reactions]
        attribute vAlign: DomString, get = reflect::string::<{ local::VALIGN }>, set = reflect::set_string::<{ local::VALIGN }>;
        #[ce_reactions]
        attribute width: DomString, get = reflect::string::<{ local::WIDTH }>, set = reflect::set_string::<{ local::WIDTH }>;
    }

    interface HTMLTableSectionElement : HTMLElement [element html thead tbody tfoot] {
        attribute rows: HTMLCollection, get = table::section_rows;
        method insertRow(index?: LongDefaultMinusOne) -> HTMLTableRowElement = table::section_insert_row;
        #[ce_reactions]
        method deleteRow(index: i32) = table::section_delete_row;
        // Obsolete.
        #[ce_reactions]
        attribute align: DomString, get = reflect::string::<{ local::ALIGN }>, set = reflect::set_string::<{ local::ALIGN }>;
        #[ce_reactions]
        attribute ch: DomString, get = reflect::string::<{ local::CHAR }>, set = reflect::set_string::<{ local::CHAR }>;
        #[ce_reactions]
        attribute chOff: DomString, get = reflect::string::<{ local::CHAROFF }>, set = reflect::set_string::<{ local::CHAROFF }>;
        #[ce_reactions]
        attribute vAlign: DomString, get = reflect::string::<{ local::VALIGN }>, set = reflect::set_string::<{ local::VALIGN }>;
    }

    interface HTMLTableRowElement : HTMLElement [element html tr] {
        attribute rowIndex: i32, get = table::row_index;
        attribute sectionRowIndex: i32, get = table::section_row_index;
        attribute cells: HTMLCollection, get = table::cells;
        method insertCell(index?: LongDefaultMinusOne) -> HTMLTableCellElement = table::insert_cell;
        #[ce_reactions]
        method deleteCell(index: i32) = table::delete_cell;
        // Obsolete.
        #[ce_reactions]
        attribute align: DomString, get = reflect::string::<{ local::ALIGN }>, set = reflect::set_string::<{ local::ALIGN }>;
        #[ce_reactions]
        attribute ch: DomString, get = reflect::string::<{ local::CHAR }>, set = reflect::set_string::<{ local::CHAR }>;
        #[ce_reactions]
        attribute chOff: DomString, get = reflect::string::<{ local::CHAROFF }>, set = reflect::set_string::<{ local::CHAROFF }>;
        #[ce_reactions]
        attribute vAlign: DomString, get = reflect::string::<{ local::VALIGN }>, set = reflect::set_string::<{ local::VALIGN }>;
        #[ce_reactions]
        attribute bgColor: DomString, get = reflect::string::<{ local::BGCOLOR }>, set: LegacyNullToEmptyString = reflect::set_string::<{ local::BGCOLOR }>;
    }

    interface HTMLTableCellElement : HTMLElement [element html td th] {
        #[ce_reactions]
        attribute colSpan: u32, get = reflect::clamped::<{ local::COLSPAN }, 1, 1, 1000>, set = reflect::set_unsigned::<{ local::COLSPAN }, 1>;
        #[ce_reactions]
        attribute rowSpan: u32, get = reflect::clamped::<{ local::ROWSPAN }, 1, 0, 65534>, set = reflect::set_unsigned::<{ local::ROWSPAN }, 1>;
        #[ce_reactions]
        attribute headers: DomString, get = reflect::string::<{ local::HEADERS }>, set = reflect::set_string::<{ local::HEADERS }>;
        attribute cellIndex: i32, get = table::cell_index;
        #[ce_reactions]
        attribute scope: DomString, get = table::scope, set = reflect::set_string::<{ local::SCOPE }>;
        #[ce_reactions]
        attribute abbr: DomString, get = reflect::string::<{ local::ABBR }>, set = reflect::set_string::<{ local::ABBR }>;
        // Obsolete.
        #[ce_reactions]
        attribute align: DomString, get = reflect::string::<{ local::ALIGN }>, set = reflect::set_string::<{ local::ALIGN }>;
        #[ce_reactions]
        attribute axis: DomString, get = reflect::string::<{ local::AXIS }>, set = reflect::set_string::<{ local::AXIS }>;
        #[ce_reactions]
        attribute height: DomString, get = reflect::string::<{ local::HEIGHT }>, set = reflect::set_string::<{ local::HEIGHT }>;
        #[ce_reactions]
        attribute width: DomString, get = reflect::string::<{ local::WIDTH }>, set = reflect::set_string::<{ local::WIDTH }>;
        #[ce_reactions]
        attribute ch: DomString, get = reflect::string::<{ local::CHAR }>, set = reflect::set_string::<{ local::CHAR }>;
        #[ce_reactions]
        attribute chOff: DomString, get = reflect::string::<{ local::CHAROFF }>, set = reflect::set_string::<{ local::CHAROFF }>;
        #[ce_reactions]
        attribute noWrap: bool, get = reflect::boolean::<{ local::NOWRAP }>, set = reflect::set_boolean::<{ local::NOWRAP }>;
        #[ce_reactions]
        attribute vAlign: DomString, get = reflect::string::<{ local::VALIGN }>, set = reflect::set_string::<{ local::VALIGN }>;
        #[ce_reactions]
        attribute bgColor: DomString, get = reflect::string::<{ local::BGCOLOR }>, set: LegacyNullToEmptyString = reflect::set_string::<{ local::BGCOLOR }>;
    }

    // With `HTMLHyperlinkElementUtils` (not `hrefTranslate` and
    // `interestForElement`, Chrome's experiments).
    interface HTMLAnchorElement : HTMLElement [element html a] {
        #[ce_reactions]
        attribute target: DomString, get = reflect::string::<{ local::TARGET }>, set = reflect::set_string::<{ local::TARGET }>;
        #[ce_reactions]
        attribute download: DomString, get = reflect::string::<{ local::DOWNLOAD }>, set = reflect::set_string::<{ local::DOWNLOAD }>;
        #[ce_reactions]
        attribute ping: DomString, get = reflect::string::<{ local::PING }>, set = reflect::set_string::<{ local::PING }>;
        #[ce_reactions]
        attribute rel: DomString, get = reflect::string::<{ local::REL }>, set = reflect::set_string::<{ local::REL }>;
        attribute relList: DOMTokenList, get = token_list::rel_list, set: DomString = token_list::set_rel_list;
        #[ce_reactions]
        attribute hreflang: DomString, get = reflect::string::<{ local::HREFLANG }>, set = reflect::set_string::<{ local::HREFLANG }>;
        #[ce_reactions]
        attribute type: DomString, get = reflect::string::<{ local::TYPE }>, set = reflect::set_string::<{ local::TYPE }>;
        #[ce_reactions]
        attribute text: DomString, get = hyperlink::text, set = hyperlink::set_text;
        #[ce_reactions]
        attribute referrerPolicy: DomString, get = image::referrer_policy,
            set = reflect::set_string::<{ local::REFERRERPOLICY }>;
        // Obsolete.
        #[ce_reactions]
        attribute coords: DomString, get = reflect::string::<{ local::COORDS }>, set = reflect::set_string::<{ local::COORDS }>;
        #[ce_reactions]
        attribute charset: DomString, get = reflect::string::<{ local::CHARSET }>, set = reflect::set_string::<{ local::CHARSET }>;
        #[ce_reactions]
        attribute name: DomString, get = reflect::string::<{ local::NAME }>, set = reflect::set_string::<{ local::NAME }>;
        #[ce_reactions]
        attribute rev: DomString, get = reflect::string::<{ local::REV }>, set = reflect::set_string::<{ local::REV }>;
        #[ce_reactions]
        attribute shape: DomString, get = reflect::string::<{ local::SHAPE }>, set = reflect::set_string::<{ local::SHAPE }>;
        // `HTMLHyperlinkElementUtils`.
        #[ce_reactions]
        attribute href: DomString, get = hyperlink::href, set = reflect::set_string::<{ local::HREF }>;
        method toString() -> DomString = hyperlink::href;
        attribute origin: DomString, get = hyperlink::origin;
        #[ce_reactions]
        attribute protocol: DomString, get = hyperlink::protocol, set = hyperlink::set_protocol;
        #[ce_reactions]
        attribute username: DomString, get = hyperlink::username, set = hyperlink::set_username;
        #[ce_reactions]
        attribute password: DomString, get = hyperlink::password, set = hyperlink::set_password;
        #[ce_reactions]
        attribute host: DomString, get = hyperlink::host, set = hyperlink::set_host;
        #[ce_reactions]
        attribute hostname: DomString, get = hyperlink::hostname, set = hyperlink::set_hostname;
        #[ce_reactions]
        attribute port: DomString, get = hyperlink::port, set = hyperlink::set_port;
        #[ce_reactions]
        attribute pathname: DomString, get = hyperlink::pathname, set = hyperlink::set_pathname;
        #[ce_reactions]
        attribute search: DomString, get = hyperlink::search, set = hyperlink::set_search;
        #[ce_reactions]
        attribute hash: DomString, get = hyperlink::hash, set = hyperlink::set_hash;
    }

    // With `HTMLHyperlinkElementUtils`: the members only, no image map.
    interface HTMLAreaElement : HTMLElement [element html area] {
        #[ce_reactions]
        attribute alt: DomString, get = reflect::string::<{ local::ALT }>, set = reflect::set_string::<{ local::ALT }>;
        #[ce_reactions]
        attribute coords: DomString, get = reflect::string::<{ local::COORDS }>, set = reflect::set_string::<{ local::COORDS }>;
        #[ce_reactions]
        attribute shape: DomString, get = reflect::string::<{ local::SHAPE }>, set = reflect::set_string::<{ local::SHAPE }>;
        #[ce_reactions]
        attribute target: DomString, get = reflect::string::<{ local::TARGET }>, set = reflect::set_string::<{ local::TARGET }>;
        #[ce_reactions]
        attribute download: DomString, get = reflect::string::<{ local::DOWNLOAD }>, set = reflect::set_string::<{ local::DOWNLOAD }>;
        #[ce_reactions]
        attribute ping: DomString, get = reflect::string::<{ local::PING }>, set = reflect::set_string::<{ local::PING }>;
        #[ce_reactions]
        attribute rel: DomString, get = reflect::string::<{ local::REL }>, set = reflect::set_string::<{ local::REL }>;
        attribute relList: DOMTokenList, get = token_list::rel_list, set: DomString = token_list::set_rel_list;
        #[ce_reactions]
        attribute referrerPolicy: DomString, get = image::referrer_policy,
            set = reflect::set_string::<{ local::REFERRERPOLICY }>;
        // Obsolete.
        #[ce_reactions]
        attribute noHref: bool, get = reflect::boolean::<{ local::NOHREF }>, set = reflect::set_boolean::<{ local::NOHREF }>;
        // `HTMLHyperlinkElementUtils`.
        #[ce_reactions]
        attribute href: DomString, get = hyperlink::href, set = reflect::set_string::<{ local::HREF }>;
        method toString() -> DomString = hyperlink::href;
        attribute origin: DomString, get = hyperlink::origin;
        #[ce_reactions]
        attribute protocol: DomString, get = hyperlink::protocol, set = hyperlink::set_protocol;
        #[ce_reactions]
        attribute username: DomString, get = hyperlink::username, set = hyperlink::set_username;
        #[ce_reactions]
        attribute password: DomString, get = hyperlink::password, set = hyperlink::set_password;
        #[ce_reactions]
        attribute host: DomString, get = hyperlink::host, set = hyperlink::set_host;
        #[ce_reactions]
        attribute hostname: DomString, get = hyperlink::hostname, set = hyperlink::set_hostname;
        #[ce_reactions]
        attribute port: DomString, get = hyperlink::port, set = hyperlink::set_port;
        #[ce_reactions]
        attribute pathname: DomString, get = hyperlink::pathname, set = hyperlink::set_pathname;
        #[ce_reactions]
        attribute search: DomString, get = hyperlink::search, set = hyperlink::set_search;
        #[ce_reactions]
        attribute hash: DomString, get = hyperlink::hash, set = hyperlink::set_hash;
    }

    interface HTMLBaseElement : HTMLElement [element html base] {
        #[ce_reactions]
        attribute href: DomString, get = hyperlink::base_href, set = reflect::set_string::<{ local::HREF }>;
        #[ce_reactions]
        attribute target: DomString, get = reflect::string::<{ local::TARGET }>, set = reflect::set_string::<{ local::TARGET }>;
    }

    // `LinkStyle`'s `sheet` (CSSOM's); no `sizes`, `imageSrcset`,
    // `imageSizes`, `blocking` or `fetchPriority`.
    interface HTMLLinkElement : HTMLElement [element html link] {
        #[ce_reactions]
        attribute href: DomString, get = reflect::url::<{ local::HREF }>, set = reflect::set_string::<{ local::HREF }>;
        #[ce_reactions]
        attribute crossOrigin: Option<DomString>, get = image::cross_origin, set = image::set_cross_origin;
        #[ce_reactions]
        attribute rel: DomString, get = reflect::string::<{ local::REL }>, set = reflect::set_string::<{ local::REL }>;
        #[ce_reactions]
        attribute as: DomString, get = html::link_as, set = reflect::set_string::<{ local::AS }>;
        attribute relList: DOMTokenList, get = token_list::rel_list, set: DomString = token_list::set_rel_list;
        #[ce_reactions]
        attribute integrity: DomString, get = reflect::string::<{ local::INTEGRITY }>,
            set = reflect::set_string::<{ local::INTEGRITY }>;
        #[ce_reactions]
        attribute hreflang: DomString, get = reflect::string::<{ local::HREFLANG }>,
            set = reflect::set_string::<{ local::HREFLANG }>;
        #[ce_reactions]
        attribute media: DomString, get = reflect::string::<{ local::MEDIA }>, set = reflect::set_string::<{ local::MEDIA }>;
        #[ce_reactions]
        attribute type: DomString, get = reflect::string::<{ local::TYPE }>, set = reflect::set_string::<{ local::TYPE }>;
        #[ce_reactions]
        attribute referrerPolicy: DomString, get = image::referrer_policy,
            set = reflect::set_string::<{ local::REFERRERPOLICY }>;
        #[ce_reactions]
        attribute disabled: bool, get = reflect::boolean::<{ local::DISABLED }>,
            set = html::set_link_disabled;
        attribute sheet: Option<CSSStyleSheet>, get = css_style_sheet::sheet;
        // Obsolete.
        #[ce_reactions]
        attribute charset: DomString, get = reflect::string::<{ local::CHARSET }>,
            set = reflect::set_string::<{ local::CHARSET }>;
        #[ce_reactions]
        attribute rev: DomString, get = reflect::string::<{ local::REV }>, set = reflect::set_string::<{ local::REV }>;
        #[ce_reactions]
        attribute target: DomString, get = reflect::string::<{ local::TARGET }>,
            set = reflect::set_string::<{ local::TARGET }>;
    }

    // HTML's scripting (`core/html/`, `core/script/`): no `fetchPriority`,
    // `blocking` or `attributionSrc`.
    interface HTMLScriptElement : HTMLElement [element html script] {
        #[static_method]
        method supports(r#type: DomString) -> bool = script::script_supports;
        #[ce_reactions]
        attribute type: DomString, get = reflect::string::<{ local::TYPE }>, set = reflect::set_string::<{ local::TYPE }>;
        #[ce_reactions]
        attribute src: DomString, get = reflect::url::<{ local::SRC }>, set = reflect::set_string::<{ local::SRC }>;
        #[ce_reactions]
        attribute noModule: bool, get = reflect::boolean::<{ local::NOMODULE }>,
            set = reflect::set_boolean::<{ local::NOMODULE }>;
        #[ce_reactions]
        attribute async: bool, get = script::script_async, set = script::set_script_async;
        #[ce_reactions]
        attribute defer: bool, get = reflect::boolean::<{ local::DEFER }>, set = reflect::set_boolean::<{ local::DEFER }>;
        #[ce_reactions]
        attribute crossOrigin: Option<DomString>, get = image::cross_origin, set = image::set_cross_origin;
        #[ce_reactions]
        attribute text: DomString, get = script::script_text, set = script::set_script_text;
        #[ce_reactions]
        attribute integrity: DomString, get = reflect::string::<{ local::INTEGRITY }>,
            set = reflect::set_string::<{ local::INTEGRITY }>;
        #[ce_reactions]
        attribute referrerPolicy: DomString, get = image::referrer_policy,
            set = reflect::set_string::<{ local::REFERRERPOLICY }>;
        // Obsolete.
        #[ce_reactions]
        attribute charset: DomString, get = reflect::string::<{ local::CHARSET }>,
            set = reflect::set_string::<{ local::CHARSET }>;
        #[ce_reactions]
        attribute event: DomString, get = reflect::string::<{ local::EVENT }>, set = reflect::set_string::<{ local::EVENT }>;
        #[ce_reactions]
        attribute htmlFor: DomString, get = reflect::string::<{ local::FOR }>, set = reflect::set_string::<{ local::FOR }>;
    }

    // HTML's forms (`core/html/forms/`): the form controls' interfaces and
    // their reflected attributes; the rest of their members as the form
    // segments make them.

    // An HTML element whose name HTML doesn't define, or a failed custom element.
    interface HTMLUnknownElement : HTMLElement [element html] {
    }

    // HTML's embedded content (`core/html/`): `<iframe>`, `<img>`.
    interface HTMLIFrameElement : HTMLElement [element html iframe] {
        #[ce_reactions]
        attribute src: DomString, get = reflect::url::<{ local::SRC }>, set = reflect::set_string::<{ local::SRC }>;
        #[ce_reactions]
        attribute srcdoc: DomString, get = reflect::string::<{ local::SRCDOC }>, set = reflect::set_string::<{ local::SRCDOC }>;
        #[ce_reactions]
        attribute name: DomString, get = reflect::string::<{ local::NAME }>, set = reflect::set_string::<{ local::NAME }>;
        #[ce_reactions]
        attribute sandbox: DOMTokenList, get = token_list::sandbox, set: DomString = token_list::set_sandbox;
        #[ce_reactions]
        attribute allow: DomString, get = reflect::string::<{ local::ALLOW }>, set = reflect::set_string::<{ local::ALLOW }>;
        #[ce_reactions]
        attribute allowFullscreen: bool, get = reflect::boolean::<{ local::ALLOWFULLSCREEN }>, set = reflect::set_boolean::<{ local::ALLOWFULLSCREEN }>;
        #[ce_reactions]
        attribute width: DomString, get = reflect::string::<{ local::WIDTH }>, set = reflect::set_string::<{ local::WIDTH }>;
        #[ce_reactions]
        attribute height: DomString, get = reflect::string::<{ local::HEIGHT }>, set = reflect::set_string::<{ local::HEIGHT }>;
        // Its navigation timing reads it (a redirect's `Timing-Allow-Origin`).
        #[ce_reactions]
        attribute referrerPolicy: DomString, get = image::referrer_policy, set = reflect::set_string::<{ local::REFERRERPOLICY }>;
        attribute contentDocument: Option<Document>, get = frame::content_document;
        attribute contentWindow: Option<WindowProxy>, get = frame::content_window;
        attribute permissionsPolicy: PermissionsPolicy, get = permissions_policy::iframe_permissions_policy;
        // HTML's obsolete members.
        #[ce_reactions]
        attribute align: DomString, get = reflect::string::<{ local::ALIGN }>, set = reflect::set_string::<{ local::ALIGN }>;
        #[ce_reactions]
        attribute scrolling: DomString, get = reflect::string::<{ local::SCROLLING }>, set = reflect::set_string::<{ local::SCROLLING }>;
        #[ce_reactions]
        attribute frameBorder: DomString, get = reflect::string::<{ local::FRAMEBORDER }>, set = reflect::set_string::<{ local::FRAMEBORDER }>;
        #[ce_reactions]
        attribute longDesc: DomString, get = reflect::url::<{ local::LONGDESC }>, set = reflect::set_string::<{ local::LONGDESC }>;
        #[ce_reactions]
        attribute marginHeight: DomString, get = reflect::string::<{ local::MARGINHEIGHT }>, set: LegacyNullToEmptyString = reflect::set_string::<{ local::MARGINHEIGHT }>;
        #[ce_reactions]
        attribute marginWidth: DomString, get = reflect::string::<{ local::MARGINWIDTH }>, set: LegacyNullToEmptyString = reflect::set_string::<{ local::MARGINWIDTH }>;
    }

    // W3C Permissions Policy §9.1 (Blink's `DOMFeaturePolicy`).
    interface PermissionsPolicy [type = dom::PermissionsPolicy] {
        method allowsFeature(feature: DomString, origin?: OptionalString) -> bool =
            permissions_policy::allows_feature;
        method features() -> Strings = permissions_policy::features;
        method allowedFeatures() -> Strings = permissions_policy::allowed_features;
        method getAllowlistForFeature(feature: DomString) -> Strings =
            permissions_policy::get_allowlist_for_feature;
    }

    interface HTMLImageElement : HTMLElement [element html img] {
        #[window]
        #[legacy_factory]
        method Image(width?: Option<u32>, height?: Option<u32>) -> HTMLImageElement = image::construct_image;
        #[ce_reactions]
        attribute alt: DomString, get = reflect::string::<{ local::ALT }>, set = reflect::set_string::<{ local::ALT }>;
        #[ce_reactions]
        attribute src: DomString, get = reflect::url::<{ local::SRC }>, set = reflect::set_string::<{ local::SRC }>;
        #[ce_reactions]
        attribute srcset: DomString, get = reflect::string::<{ local::SRCSET }>, set = reflect::set_string::<{ local::SRCSET }>;
        #[ce_reactions]
        attribute sizes: DomString, get = reflect::string::<{ local::SIZES }>, set = reflect::set_string::<{ local::SIZES }>;
        #[ce_reactions]
        attribute crossOrigin: Option<DomString>, get = image::cross_origin, set = image::set_cross_origin;
        #[ce_reactions]
        attribute useMap: DomString, get = reflect::string::<{ local::USEMAP }>, set = reflect::set_string::<{ local::USEMAP }>;
        #[ce_reactions]
        attribute isMap: bool, get = reflect::boolean::<{ local::ISMAP }>, set = reflect::set_boolean::<{ local::ISMAP }>;
        #[ce_reactions]
        attribute width: u32, get = image::width, set = reflect::set_unsigned::<{ local::WIDTH }, 0>;
        #[ce_reactions]
        attribute height: u32, get = image::height, set = reflect::set_unsigned::<{ local::HEIGHT }, 0>;
        attribute naturalWidth: u32, get = image::natural_width;
        attribute naturalHeight: u32, get = image::natural_height;
        attribute complete: bool, get = image::complete;
        attribute currentSrc: DomString, get = image::current_src;
        #[ce_reactions]
        attribute referrerPolicy: DomString, get = image::referrer_policy, set = reflect::set_string::<{ local::REFERRERPOLICY }>;
        #[ce_reactions]
        attribute decoding: DomString, get = image::decoding, set = reflect::set_string::<{ local::DECODING }>;
        #[ce_reactions]
        attribute loading: DomString, get = image::loading, set = reflect::set_string::<{ local::LOADING }>;
        #[ce_reactions]
        attribute fetchPriority: DomString, get = image::fetch_priority, set = reflect::set_string::<{ local::FETCHPRIORITY }>;
        method decode() -> PromiseOfAny = image::decode;
        // HTML's obsolete members.
        #[ce_reactions]
        attribute name: DomString, get = reflect::string::<{ local::NAME }>, set = reflect::set_string::<{ local::NAME }>;
        #[ce_reactions]
        attribute lowsrc: DomString, get = reflect::url::<{ local::LOWSRC }>, set = reflect::set_string::<{ local::LOWSRC }>;
        #[ce_reactions]
        attribute align: DomString, get = reflect::string::<{ local::ALIGN }>, set = reflect::set_string::<{ local::ALIGN }>;
        #[ce_reactions]
        attribute hspace: u32, get = reflect::unsigned::<{ local::HSPACE }, 0>, set = reflect::set_unsigned::<{ local::HSPACE }, 0>;
        #[ce_reactions]
        attribute vspace: u32, get = reflect::unsigned::<{ local::VSPACE }, 0>, set = reflect::set_unsigned::<{ local::VSPACE }, 0>;
        #[ce_reactions]
        attribute longDesc: DomString, get = reflect::url::<{ local::LONGDESC }>, set = reflect::set_string::<{ local::LONGDESC }>;
        #[ce_reactions]
        attribute border: DomString, get = reflect::string::<{ local::BORDER }>, set = reflect::set_string::<{ local::BORDER }>;
    }

    // Without the members of what isn't there yet: `controls`, `loop`,
    // `playbackRate`, `srcObject`, the tracks...
    interface HTMLMediaElement : HTMLElement [element html] {
        const NETWORK_EMPTY: u32 = 0;
        const NETWORK_IDLE: u32 = 1;
        const NETWORK_LOADING: u32 = 2;
        const NETWORK_NO_SOURCE: u32 = 3;
        const HAVE_NOTHING: u32 = 0;
        const HAVE_METADATA: u32 = 1;
        const HAVE_CURRENT_DATA: u32 = 2;
        const HAVE_FUTURE_DATA: u32 = 3;
        const HAVE_ENOUGH_DATA: u32 = 4;
        attribute error: Option<MediaError>, get = media_element::error;
        #[ce_reactions]
        attribute src: DomString, get = reflect::url::<{ local::SRC }>, set = reflect::set_string::<{ local::SRC }>;
        attribute currentSrc: DomString, get = media_element::current_src;
        #[ce_reactions]
        attribute crossOrigin: Option<DomString>, get = image::cross_origin, set = image::set_cross_origin;
        attribute networkState: u16, get = media_element::network_state;
        #[ce_reactions]
        attribute preload: DomString, get = media_element::preload, set = reflect::set_string::<{ local::PRELOAD }>;
        attribute buffered: TimeRanges, get = media_element::buffered;
        method load() = media_element::load;
        method canPlayType(r#type: DomString) -> DomString = media_element::can_play_type;
        attribute readyState: u16, get = media_element::ready_state;
        attribute seeking: bool, get = media_element::seeking;
        attribute currentTime: f64, get = media_element::current_time, set = media_element::set_current_time;
        method fastSeek(time: f64) = media_element::fast_seek;
        attribute duration: UnrestrictedDouble, get = media_element::duration;
        attribute paused: bool, get = media_element::paused;
        attribute defaultPlaybackRate: f64, get = media_element::default_playback_rate, set = media_element::set_default_playback_rate;
        attribute playbackRate: f64, get = media_element::playback_rate, set = media_element::set_playback_rate;
        attribute preservesPitch: bool, get = media_element::preserves_pitch, set = media_element::set_preserves_pitch;
        attribute played: TimeRanges, get = media_element::played;
        attribute seekable: TimeRanges, get = media_element::seekable;
        attribute ended: bool, get = media_element::ended;
        #[ce_reactions]
        attribute autoplay: bool, get = reflect::boolean::<{ local::AUTOPLAY }>, set = reflect::set_boolean::<{ local::AUTOPLAY }>;
        #[ce_reactions]
        attribute r#loop: bool, get = reflect::boolean::<{ local::LOOP }>, set = reflect::set_boolean::<{ local::LOOP }>;
        method play() -> PromiseOfAny = media_element::play;
        method pause() = media_element::pause;
        #[ce_reactions]
        attribute controls: bool, get = reflect::boolean::<{ local::CONTROLS }>, set = reflect::set_boolean::<{ local::CONTROLS }>;
        attribute controlsList: DOMTokenList, get = token_list::controls_list, set: DomString = token_list::set_controls_list;
        attribute volume: f64, get = media_element::volume, set = media_element::set_volume;
        attribute muted: bool, get = media_element::muted, set = media_element::set_muted;
        #[ce_reactions]
        attribute defaultMuted: bool, get = reflect::boolean::<{ local::MUTED }>, set = reflect::set_boolean::<{ local::MUTED }>;
        attribute textTracks: TextTrackList, get = text_track::text_tracks;
        method addTextTrack(kind: DomString, label?: OptionalString, language?: OptionalString) -> TextTrack = text_track::add_text_track;
    }

    interface HTMLAudioElement : HTMLMediaElement [element html audio] {
        #[window]
        #[legacy_factory]
        method Audio(src?: OptionalString) -> HTMLAudioElement = media_element::construct_audio;
    }

    interface HTMLVideoElement : HTMLMediaElement [element html video] {
        #[ce_reactions]
        attribute width: u32, get = reflect::unsigned::<{ local::WIDTH }, 0>, set = reflect::set_unsigned::<{ local::WIDTH }, 0>;
        #[ce_reactions]
        attribute height: u32, get = reflect::unsigned::<{ local::HEIGHT }, 0>, set = reflect::set_unsigned::<{ local::HEIGHT }, 0>;
        attribute videoWidth: u32, get = media_element::video_width;
        attribute videoHeight: u32, get = media_element::video_height;
        #[ce_reactions]
        attribute poster: DomString, get = reflect::url::<{ local::POSTER }>, set = reflect::set_string::<{ local::POSTER }>;
        #[ce_reactions]
        attribute playsInline: bool, get = reflect::boolean::<{ local::PLAYSINLINE }>, set = reflect::set_boolean::<{ local::PLAYSINLINE }>;
        #[front]
        method requestVideoFrameCallback(callback: VideoFrameRequestCallback) -> u32 =
            animation_frame::request_video_frame_callback;
        method cancelVideoFrameCallback(handle: u32) = animation_frame::cancel_video_frame_callback;
        method getVideoPlaybackQuality() -> VideoPlaybackQuality = media_element::playback_quality;
    }

    interface VideoPlaybackQuality [type = dom::VideoPlaybackQuality] {
        attribute creationTime: f64, get = media_element::quality_created;
        attribute droppedVideoFrames: u32, get = media_element::dropped_video_frames;
        attribute totalVideoFrames: u32, get = media_element::total_video_frames;
        attribute corruptedVideoFrames: u32, get = media_element::corrupted_video_frames;
    }

    interface MediaError [type = dom::MediaError] {
        const MEDIA_ERR_ABORTED: u32 = 1;
        const MEDIA_ERR_NETWORK: u32 = 2;
        const MEDIA_ERR_DECODE: u32 = 3;
        const MEDIA_ERR_SRC_NOT_SUPPORTED: u32 = 4;
        attribute code: u16, get = media_element::error_code;
        attribute message: DomString, get = media_element::error_message;
    }

    interface TimeRanges [type = dom::TimeRanges] {
        attribute length: u32, get = media_element::ranges_length;
        method start(index: u32) -> f64 = media_element::range_start;
        method end(index: u32) -> f64 = media_element::range_end;
    }

    interface MediaSource : EventTarget [type = MediaSourceObject] {
        #[front]
        constructor() = media_source::construct;
        attribute sourceBuffers: SourceBufferList, get = media_source::source_buffers;
        attribute activeSourceBuffers: SourceBufferList, get = media_source::active_source_buffers;
        attribute duration: UnrestrictedDouble, get = media_source::duration, set = media_source::set_duration;
        #[front]
        attribute onsourceopen: EventHandler, get = handlers::port_handler::<{ event_type::SOURCEOPEN }>, set = handlers::set_port_handler::<_, { event_type::SOURCEOPEN }>;
        #[front]
        attribute onsourceended: EventHandler, get = handlers::port_handler::<{ event_type::SOURCEENDED }>, set = handlers::set_port_handler::<_, { event_type::SOURCEENDED }>;
        #[front]
        attribute onsourceclose: EventHandler, get = handlers::port_handler::<{ event_type::SOURCECLOSE }>, set = handlers::set_port_handler::<_, { event_type::SOURCECLOSE }>;
        attribute readyState: DomString, get = media_source::ready_state;
        method addSourceBuffer(r#type: DomString) -> SourceBuffer = media_source::add_source_buffer;
        method clearLiveSeekableRange() = media_source::clear_live_seekable_range;
        method endOfStream(error?: OptionalString) = media_source::end_of_stream;
        method removeSourceBuffer(sourceBuffer: SourceBuffer) = media_source::remove_source_buffer;
        method setLiveSeekableRange(start: f64, end: f64) = media_source::set_live_seekable_range;
        #[static_method]
        method isTypeSupported(r#type: DomString) -> bool = media_source::is_type_supported;
    }

    interface SourceBuffer : EventTarget [type = SourceBufferObject] {
        attribute mode: DomString, get = media_source::mode, set = media_source::set_mode;
        attribute updating: bool, get = media_source::updating;
        attribute buffered: TimeRanges, get = media_source::buffered;
        attribute timestampOffset: f64, get = media_source::timestamp_offset, set = media_source::set_timestamp_offset;
        attribute appendWindowStart: f64, get = media_source::append_window_start, set = media_source::set_append_window_start;
        attribute appendWindowEnd: UnrestrictedDouble, get = media_source::append_window_end, set = media_source::set_append_window_end;
        #[front]
        attribute onupdatestart: EventHandler, get = handlers::port_handler::<{ event_type::UPDATESTART }>, set = handlers::set_port_handler::<_, { event_type::UPDATESTART }>;
        #[front]
        attribute onupdate: EventHandler, get = handlers::port_handler::<{ event_type::UPDATE }>, set = handlers::set_port_handler::<_, { event_type::UPDATE }>;
        #[front]
        attribute onupdateend: EventHandler, get = handlers::port_handler::<{ event_type::UPDATEEND }>, set = handlers::set_port_handler::<_, { event_type::UPDATEEND }>;
        #[front]
        attribute onerror: EventHandler, get = handlers::port_handler::<{ event_type::ERROR }>, set = handlers::set_port_handler::<_, { event_type::ERROR }>;
        #[front]
        attribute onabort: EventHandler, get = handlers::port_handler::<{ event_type::ABORT }>, set = handlers::set_port_handler::<_, { event_type::ABORT }>;
        method abort() = media_source::abort;
        method appendBuffer(data: BufferSource) = media_source::append_buffer;
        method changeType(r#type: DomString) = media_source::change_type;
        method remove(start: f64, end: UnrestrictedDouble) = media_source::remove;
    }

    interface SourceBufferList : EventTarget [type = SourceBufferListObject] {
        attribute length: u32, get = media_source::list_length;
        #[front]
        attribute onaddsourcebuffer: EventHandler, get = handlers::port_handler::<{ event_type::ADDSOURCEBUFFER }>, set = handlers::set_port_handler::<_, { event_type::ADDSOURCEBUFFER }>;
        #[front]
        attribute onremovesourcebuffer: EventHandler, get = handlers::port_handler::<{ event_type::REMOVESOURCEBUFFER }>, set = handlers::set_port_handler::<_, { event_type::REMOVESOURCEBUFFER }>;
        #[indexed(getter)]
        method indexedGetter(index: u32) -> Option<SourceBuffer> = media_source::list_item;
    }

    interface HTMLTrackElement : HTMLElement [element html track] {
        const NONE: u32 = 0;
        const LOADING: u32 = 1;
        const LOADED: u32 = 2;
        const ERROR: u32 = 3;
        #[ce_reactions]
        attribute kind: DomString, get = text_track::element_kind, set = reflect::set_string::<{ local::KIND }>;
        #[ce_reactions]
        attribute src: DomString, get = reflect::url::<{ local::SRC }>, set = reflect::set_string::<{ local::SRC }>;
        #[ce_reactions]
        attribute srclang: DomString, get = reflect::string::<{ local::SRCLANG }>, set = reflect::set_string::<{ local::SRCLANG }>;
        #[ce_reactions]
        attribute label: DomString, get = reflect::string::<{ local::LABEL }>, set = reflect::set_string::<{ local::LABEL }>;
        #[ce_reactions]
        attribute default: bool, get = reflect::boolean::<{ local::DEFAULT }>, set = reflect::set_boolean::<{ local::DEFAULT }>;
        attribute readyState: u16, get = text_track::ready_state;
        attribute track: TextTrack, get = text_track::element_track;
    }

    interface TextTrack : EventTarget [type = TextTrackObject] {
        attribute kind: DomString, get = text_track::kind;
        attribute label: DomString, get = text_track::label;
        attribute language: DomString, get = text_track::language;
        attribute id: DomString, get = text_track::id;
        attribute inBandMetadataTrackDispatchType: DomString, get = text_track::dispatch_type;
        attribute mode: DomString, get = text_track::mode, set = text_track::set_mode;
        attribute cues: Option<TextTrackCueList>, get = text_track::cues;
        attribute activeCues: Option<TextTrackCueList>, get = text_track::active_cues;
        #[front]
        attribute oncuechange: EventHandler, get = handlers::port_handler::<{ event_type::CUECHANGE }>, set = handlers::set_port_handler::<_, { event_type::CUECHANGE }>;
    }

    // Its cues would be `TextTrackCue`s, which are event targets: there is none.
    interface TextTrackCueList [type = dom::TextTrackCueList] {
        attribute length: u32, get = text_track::cues_length;
        method getCueById(id: DomString) -> Option<EventTarget> = text_track::cue_by_id;
        #[indexed(getter)]
        method indexedGetter(index: u32) -> Option<EventTarget> = text_track::cue_at;
    }

    interface TextTrackList : EventTarget [type = TextTrackListObject] {
        attribute length: u32, get = text_track::list_length;
        #[front]
        attribute onchange: EventHandler, get = handlers::port_handler::<{ event_type::CHANGE }>, set = handlers::set_port_handler::<_, { event_type::CHANGE }>;
        #[front]
        attribute onaddtrack: EventHandler, get = handlers::port_handler::<{ event_type::ADDTRACK }>, set = handlers::set_port_handler::<_, { event_type::ADDTRACK }>;
        #[front]
        attribute onremovetrack: EventHandler, get = handlers::port_handler::<{ event_type::REMOVETRACK }>, set = handlers::set_port_handler::<_, { event_type::REMOVETRACK }>;
        method getTrackById(id: DomString) -> Option<TextTrack> = text_track::track_by_id;
        #[indexed(getter)]
        method indexedGetter(index: u32) -> Option<TextTrack> = text_track::list_item;
    }

    dictionary TrackEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        track: Option<TrackObject<T::Node>> = None,
    }

    interface TrackEvent : Event [type = TrackEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: TrackEventInit) = text_track::construct_track_event;
        attribute track: Option<TextTrack>, get = text_track::event_track;
    }

    // `<picture>`: no members of its own.
    interface HTMLPictureElement : HTMLElement [element html picture] {
    }

    // `<source>` (a `<picture>`'s, which its `<img>` selects among, or a
    // media element's).
    interface HTMLSourceElement : HTMLElement [element html source] {
        #[ce_reactions]
        attribute src: DomString, get = reflect::url::<{ local::SRC }>, set = reflect::set_string::<{ local::SRC }>;
        #[ce_reactions]
        attribute r#type: DomString, get = reflect::string::<{ local::TYPE }>, set = reflect::set_string::<{ local::TYPE }>;
        #[ce_reactions]
        attribute srcset: DomString, get = reflect::string::<{ local::SRCSET }>, set = reflect::set_string::<{ local::SRCSET }>;
        #[ce_reactions]
        attribute sizes: DomString, get = reflect::string::<{ local::SIZES }>, set = reflect::set_string::<{ local::SIZES }>;
        #[ce_reactions]
        attribute media: DomString, get = reflect::string::<{ local::MEDIA }>, set = reflect::set_string::<{ local::MEDIA }>;
        #[ce_reactions]
        attribute width: u32, get = reflect::unsigned::<{ local::WIDTH }, 0>, set = reflect::set_unsigned::<{ local::WIDTH }, 0>;
        #[ce_reactions]
        attribute height: u32, get = reflect::unsigned::<{ local::HEIGHT }, 0>, set = reflect::set_unsigned::<{ local::HEIGHT }, 0>;
    }

    // `<canvas>`: 2D and bitmaprenderer contexts, `toDataURL`, `toBlob`, and
    // `transferControlToOffscreen`.
    interface HTMLCanvasElement : HTMLElement [element html canvas] {
        #[ce_reactions]
        attribute width: u32, get = canvas::canvas_width, set = canvas::set_canvas_width;
        #[ce_reactions]
        attribute height: u32, get = canvas::canvas_height, set = canvas::set_canvas_height;
        #[calls_script]
        #[first(canvas::get_context_first)]
        method getContext(
            contextId: DomString,
            options?: OffscreenContextOptions,
        ) -> Option<RenderingContext> = canvas::get_context;
        // WebIDL `USVString`: the URL is ASCII.
        method toDataURL(r#type?: OptionalString, quality?: NumberIfNumber) -> DomString =
            canvas::to_data_url;
        #[front]
        method toBlob(callback: BlobCallback, r#type?: OptionalString, quality?: NumberIfNumber) =
            canvas::to_blob;
        #[window]
        method transferControlToOffscreen() -> OffscreenCanvas =
            canvas::transfer_control_to_offscreen;
    }

    // `colorSpace` and `colorType`: their enumerations' values, checked
    // by `getContext`.
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary CanvasRenderingContext2DSettings {
        alpha: bool = true,
        colorSpace: String = String::from("srgb"),
        colorType: String = String::from("unorm8"),
        desynchronized: bool = false,
        willReadFrequently: bool = false,
    }

    // What `getContext` may be given for any of its contexts (as Blink's, whose members
    // are those of each context's dictionary): its enumerations' values are checked for
    // the context that has them.
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary CanvasContextCreationAttributes {
        alpha: bool = true,
        antialias: bool = true,
        colorSpace: String = String::from("srgb"),
        colorType: String = String::from("unorm8"),
        depth: bool = true,
        desynchronized: bool = false,
        failIfMajorPerformanceCaveat: bool = false,
        powerPreference: String = String::from("default"),
        premultipliedAlpha: bool = true,
        preserveDrawingBuffer: bool = false,
        stencil: bool = false,
        willReadFrequently: bool = false,
    }

    // `[LegacyOverrideBuiltIns]`; its named properties aren't listed (as
    // `[LegacyUnenumerableNamedProperties]` has them not enumerable, but
    // not in the own keys either yet).
    #[override_builtins]
    interface HTMLFormElement : HTMLElement [element html form] {
        #[ce_reactions]
        attribute acceptCharset: DomString, get = reflect::string::<{ local::ACCEPT_CHARSET }>, set = reflect::set_string::<{ local::ACCEPT_CHARSET }>;
        #[ce_reactions]
        attribute action: DomString, get = reflect::action_url::<{ local::ACTION }>, set = reflect::set_string::<{ local::ACTION }>;
        #[ce_reactions]
        attribute autocomplete: DomString, get = forms::form_autocomplete, set = reflect::set_string::<{ local::AUTOCOMPLETE }>;
        #[ce_reactions]
        attribute enctype: DomString, get = forms::enctype, set = reflect::set_string::<{ local::ENCTYPE }>;
        #[ce_reactions]
        attribute encoding: DomString, get = forms::enctype, set = reflect::set_string::<{ local::ENCTYPE }>;
        #[ce_reactions]
        attribute method: DomString, get = forms::method, set = reflect::set_string::<{ local::METHOD }>;
        #[ce_reactions]
        attribute name: DomString, get = reflect::string::<{ local::NAME }>, set = reflect::set_string::<{ local::NAME }>;
        #[ce_reactions]
        attribute noValidate: bool, get = reflect::boolean::<{ local::NOVALIDATE }>, set = reflect::set_boolean::<{ local::NOVALIDATE }>;
        #[ce_reactions]
        attribute target: DomString, get = reflect::string::<{ local::TARGET }>, set = reflect::set_string::<{ local::TARGET }>;
        #[ce_reactions]
        attribute rel: DomString, get = reflect::string::<{ local::REL }>, set = reflect::set_string::<{ local::REL }>;
        // `[PutForwards=value]`.
        #[ce_reactions]
        attribute relList: DOMTokenList, get = token_list::rel_list, set: DomString = token_list::set_rel_list;
        attribute elements: HTMLFormControlsCollection, get = forms::elements;
        // WebIDL `unsigned long`.
        attribute length: u32, get = forms::length;
        #[indexed(getter)]
        method indexedGetter(index: u32) -> Option<Element> = forms::item;
        #[named(getter)]
        method namedGetter(name: DomString) -> Option<RadioNodeListOrElement> = forms::named_item;
        #[calls_script]
        method submit() = forms::submit;
        #[calls_script]
        method requestSubmit(submitter?: Option<HTMLElement>) = forms::request_submit;
        #[ce_reactions]
        #[calls_script]
        method reset() = forms::reset;
        #[calls_script]
        method checkValidity() -> bool = validity::form_check_validity;
        #[calls_script]
        method reportValidity() -> bool = validity::form_report_validity;
    }

    interface HTMLInputElement : HTMLElement [element html input] {
        #[ce_reactions]
        attribute accept: DomString, get = reflect::string::<{ local::ACCEPT }>, set = reflect::set_string::<{ local::ACCEPT }>;
        #[ce_reactions]
        attribute alt: DomString, get = reflect::string::<{ local::ALT }>, set = reflect::set_string::<{ local::ALT }>;
        #[ce_reactions]
        attribute autocomplete: DomString, get = reflect::string::<{ local::AUTOCOMPLETE }>, set = reflect::set_string::<{ local::AUTOCOMPLETE }>;
        #[ce_reactions]
        attribute defaultChecked: bool, get = reflect::boolean::<{ local::CHECKED }>, set = reflect::set_boolean::<{ local::CHECKED }>;
        #[ce_reactions]
        attribute dirName: DomString, get = reflect::string::<{ local::DIRNAME }>, set = reflect::set_string::<{ local::DIRNAME }>;
        #[ce_reactions]
        attribute disabled: bool, get = reflect::boolean::<{ local::DISABLED }>, set = reflect::set_boolean::<{ local::DISABLED }>;
        attribute form: Option<HTMLFormElement>, get = forms::form;
        #[ce_reactions]
        attribute formAction: DomString, get = reflect::action_url::<{ local::FORMACTION }>, set = reflect::set_string::<{ local::FORMACTION }>;
        #[ce_reactions]
        attribute formEnctype: DomString, get = forms::form_enctype, set = reflect::set_string::<{ local::FORMENCTYPE }>;
        #[ce_reactions]
        attribute formMethod: DomString, get = forms::form_method, set = reflect::set_string::<{ local::FORMMETHOD }>;
        #[ce_reactions]
        attribute formNoValidate: bool, get = reflect::boolean::<{ local::FORMNOVALIDATE }>, set = reflect::set_boolean::<{ local::FORMNOVALIDATE }>;
        #[ce_reactions]
        attribute formTarget: DomString, get = reflect::string::<{ local::FORMTARGET }>, set = reflect::set_string::<{ local::FORMTARGET }>;
        #[ce_reactions]
        attribute height: u32, get = reflect::unsigned::<{ local::HEIGHT }, 0>, set = reflect::set_unsigned::<{ local::HEIGHT }, 0>;
        #[ce_reactions]
        attribute max: DomString, get = reflect::string::<{ local::MAX }>, set = reflect::set_string::<{ local::MAX }>;
        #[ce_reactions]
        attribute maxLength: i32, get = reflect::non_negative::<{ local::MAXLENGTH }, { -1 }>,
            set = reflect::set_non_negative::<{ local::MAXLENGTH }>;
        #[ce_reactions]
        attribute min: DomString, get = reflect::string::<{ local::MIN }>, set = reflect::set_string::<{ local::MIN }>;
        #[ce_reactions]
        attribute minLength: i32, get = reflect::non_negative::<{ local::MINLENGTH }, { -1 }>,
            set = reflect::set_non_negative::<{ local::MINLENGTH }>;
        #[ce_reactions]
        attribute multiple: bool, get = reflect::boolean::<{ local::MULTIPLE }>, set = reflect::set_boolean::<{ local::MULTIPLE }>;
        #[ce_reactions]
        attribute name: DomString, get = reflect::string::<{ local::NAME }>, set = reflect::set_string::<{ local::NAME }>;
        #[ce_reactions]
        attribute pattern: DomString, get = reflect::string::<{ local::PATTERN }>, set = reflect::set_string::<{ local::PATTERN }>;
        #[ce_reactions]
        attribute placeholder: DomString, get = reflect::string::<{ local::PLACEHOLDER }>, set = reflect::set_string::<{ local::PLACEHOLDER }>;
        #[ce_reactions]
        attribute readOnly: bool, get = reflect::boolean::<{ local::READONLY }>, set = reflect::set_boolean::<{ local::READONLY }>;
        #[ce_reactions]
        attribute required: bool, get = reflect::boolean::<{ local::REQUIRED }>, set = reflect::set_boolean::<{ local::REQUIRED }>;
        #[ce_reactions]
        attribute size: u32, get = reflect::positive::<{ local::SIZE }, 20>,
            set = reflect::set_positive::<{ local::SIZE }, 20, false>;
        #[ce_reactions]
        attribute src: DomString, get = reflect::url::<{ local::SRC }>, set = reflect::set_string::<{ local::SRC }>;
        #[ce_reactions]
        attribute step: DomString, get = reflect::string::<{ local::STEP }>, set = reflect::set_string::<{ local::STEP }>;
        #[ce_reactions]
        attribute r#type: DomString, get = forms::input_type, set = reflect::set_string::<{ local::TYPE }>;
        #[ce_reactions]
        attribute defaultValue: DomString, get = reflect::string::<{ local::VALUE }>, set = reflect::set_string::<{ local::VALUE }>;
        #[ce_reactions]
        attribute width: u32, get = reflect::unsigned::<{ local::WIDTH }, 0>, set = reflect::set_unsigned::<{ local::WIDTH }, 0>;
        attribute labels: Option<NodeList>, get = forms::input_labels;
        attribute checked: bool, get = forms::checked, set = forms::set_checked;
        attribute selectionStart: NullableU32, get = text_control::selection_start, set = text_control::set_selection_start;
        attribute selectionEnd: NullableU32, get = text_control::selection_end, set = text_control::set_selection_end;
        attribute selectionDirection: Option<DomString>,
            get = text_control::selection_direction, set = text_control::set_selection_direction;
        #[calls_script]
        method select() = text_control::select;
        method setSelectionRange(start: u32, end: u32, direction?: Option<DomString>) = text_control::set_selection_range_method;
        method setRangeText(replacement: DomString, start?: Option<u32>, end?: Option<u32>, selectionMode?: Option<DomString>) =
            text_control::set_range_text;
        attribute indeterminate: bool, get = forms::indeterminate, set = forms::set_indeterminate;
        #[ce_reactions]
        attribute value: LegacyNullToEmptyString, get = forms::input_value, set = forms::set_input_value;
        attribute valueAsNumber: UnrestrictedDouble, get = forms::value_as_number, set = forms::set_value_as_number;
        method stepUp(n?: LongDefaultOne) = forms::step_up;
        method stepDown(n?: LongDefaultOne) = forms::step_down;
        attribute willValidate: bool, get = validity::will_validate;
        attribute validity: ValidityState, get = validity::validity;
        #[calls_script]
        attribute validationMessage: DomString, get = validity::input_validation_message;
        #[calls_script]
        method checkValidity() -> bool = validity::check_validity;
        #[calls_script]
        method reportValidity() -> bool = validity::report_validity;
        method setCustomValidity(error: DomString) = validity::set_custom_validity;
        #[ce_reactions]
        attribute popoverTargetElement: Option<Element>, get = popover::popover_target_element, set = popover::set_popover_target_element;
        #[ce_reactions]
        attribute popoverTargetAction: DomString, get = popover::popover_target_action, set = reflect::set_string::<{ local::POPOVERTARGETACTION }>;
    }

    interface HTMLButtonElement : HTMLElement [element html button] {
        #[ce_reactions]
        attribute disabled: bool, get = reflect::boolean::<{ local::DISABLED }>, set = reflect::set_boolean::<{ local::DISABLED }>;
        attribute form: Option<HTMLFormElement>, get = forms::form;
        #[ce_reactions]
        attribute formAction: DomString, get = reflect::action_url::<{ local::FORMACTION }>, set = reflect::set_string::<{ local::FORMACTION }>;
        #[ce_reactions]
        attribute formEnctype: DomString, get = forms::form_enctype, set = reflect::set_string::<{ local::FORMENCTYPE }>;
        #[ce_reactions]
        attribute formMethod: DomString, get = forms::form_method, set = reflect::set_string::<{ local::FORMMETHOD }>;
        #[ce_reactions]
        attribute formNoValidate: bool, get = reflect::boolean::<{ local::FORMNOVALIDATE }>, set = reflect::set_boolean::<{ local::FORMNOVALIDATE }>;
        #[ce_reactions]
        attribute formTarget: DomString, get = reflect::string::<{ local::FORMTARGET }>, set = reflect::set_string::<{ local::FORMTARGET }>;
        #[ce_reactions]
        attribute name: DomString, get = reflect::string::<{ local::NAME }>, set = reflect::set_string::<{ local::NAME }>;
        #[ce_reactions]
        attribute r#type: DomString, get = forms::button_type, set = reflect::set_string::<{ local::TYPE }>;
        #[ce_reactions]
        attribute value: DomString, get = reflect::string::<{ local::VALUE }>, set = reflect::set_string::<{ local::VALUE }>;
        attribute labels: NodeList, get = forms::labels;
        attribute willValidate: bool, get = validity::will_validate;
        attribute validity: ValidityState, get = validity::validity;
        attribute validationMessage: DomString, get = validity::validation_message;
        #[calls_script]
        method checkValidity() -> bool = validity::check_validity;
        #[calls_script]
        method reportValidity() -> bool = validity::report_validity;
        method setCustomValidity(error: DomString) = validity::set_custom_validity;
        #[ce_reactions]
        attribute popoverTargetElement: Option<Element>, get = popover::popover_target_element, set = popover::set_popover_target_element;
        #[ce_reactions]
        attribute popoverTargetAction: DomString, get = popover::popover_target_action, set = reflect::set_string::<{ local::POPOVERTARGETACTION }>;
    }

    interface HTMLSelectElement : HTMLElement [element html select] {
        #[ce_reactions]
        attribute autocomplete: DomString, get = reflect::string::<{ local::AUTOCOMPLETE }>, set = reflect::set_string::<{ local::AUTOCOMPLETE }>;
        #[ce_reactions]
        attribute disabled: bool, get = reflect::boolean::<{ local::DISABLED }>, set = reflect::set_boolean::<{ local::DISABLED }>;
        attribute form: Option<HTMLFormElement>, get = forms::form;
        #[ce_reactions]
        attribute multiple: bool, get = reflect::boolean::<{ local::MULTIPLE }>, set = reflect::set_boolean::<{ local::MULTIPLE }>;
        #[ce_reactions]
        attribute name: DomString, get = reflect::string::<{ local::NAME }>, set = reflect::set_string::<{ local::NAME }>;
        #[ce_reactions]
        attribute required: bool, get = reflect::boolean::<{ local::REQUIRED }>, set = reflect::set_boolean::<{ local::REQUIRED }>;
        #[ce_reactions]
        attribute size: u32, get = reflect::unsigned::<{ local::SIZE }, 0>, set = reflect::set_unsigned::<{ local::SIZE }, 0>;
        attribute r#type: DomString, get = select::select_type;
        attribute options: HTMLOptionsCollection, get = select::options;
        // WebIDL `unsigned long`.
        #[ce_reactions]
        attribute length: u32, get = select::length, set = select::set_length;
        #[indexed]
        method item(index: u32) -> Option<HTMLOptionElement> = select::item;
        method namedItem(name: DomString) -> Option<HTMLOptionElement> = select::named_item;
        #[ce_reactions]
        method add(element: OptionOrOptGroup, before?: NullableElementOrLong) = select::add;
        // `remove()` and `remove(index)`.
        #[ce_reactions]
        method remove(index?: Option<i32>) = select::remove;
        #[ce_reactions]
        #[indexed(setter)]
        method indexedSetter(index: u32, option: Option<HTMLOptionElement>) = select::set_item;
        attribute selectedOptions: HTMLCollection, get = select::selected_options;
        attribute selectedIndex: i32, get = select::selected_index, set = select::set_selected_index;
        attribute value: DomString, get = select::value, set = select::set_value;
        attribute labels: NodeList, get = forms::labels;
        #[calls_script]
        method showPicker() = menu_list::show_picker;
        attribute willValidate: bool, get = validity::will_validate;
        attribute validity: ValidityState, get = validity::validity;
        attribute validationMessage: DomString, get = validity::validation_message;
        #[calls_script]
        method checkValidity() -> bool = validity::check_validity;
        #[calls_script]
        method reportValidity() -> bool = validity::report_validity;
        method setCustomValidity(error: DomString) = validity::set_custom_validity;
    }

    interface HTMLOptionElement : HTMLElement [element html option] {
        #[window]
        #[legacy_factory]
        method Option(
            text?: EmptyStringDefault,
            value?: OptionalString,
            defaultSelected?: bool,
            selected?: bool,
        ) -> HTMLOptionElement = select::construct_option;
        #[ce_reactions]
        attribute disabled: bool, get = reflect::boolean::<{ local::DISABLED }>, set = reflect::set_boolean::<{ local::DISABLED }>;
        attribute form: Option<HTMLFormElement>, get = select::option_form;
        #[ce_reactions]
        attribute label: DomString, get = select::label, set = reflect::set_string::<{ local::LABEL }>;
        #[ce_reactions]
        attribute defaultSelected: bool, get = reflect::boolean::<{ local::SELECTED }>, set = reflect::set_boolean::<{ local::SELECTED }>;
        attribute selected: bool, get = select::selected, set = select::set_selected;
        #[ce_reactions]
        attribute value: DomString, get = select::option_value, set = reflect::set_string::<{ local::VALUE }>;
        #[ce_reactions]
        attribute text: DomString, get = select::text, set = select::set_text;
        attribute index: i32, get = select::index;
    }

    interface HTMLOptGroupElement : HTMLElement [element html optgroup] {
        #[ce_reactions]
        attribute disabled: bool, get = reflect::boolean::<{ local::DISABLED }>, set = reflect::set_boolean::<{ local::DISABLED }>;
        #[ce_reactions]
        attribute label: DomString, get = reflect::string::<{ local::LABEL }>, set = reflect::set_string::<{ local::LABEL }>;
    }

    interface HTMLTextAreaElement : HTMLElement [element html textarea] {
        #[ce_reactions]
        attribute autocomplete: DomString, get = reflect::string::<{ local::AUTOCOMPLETE }>, set = reflect::set_string::<{ local::AUTOCOMPLETE }>;
        #[ce_reactions]
        attribute cols: u32, get = reflect::positive::<{ local::COLS }, 20>,
            set = reflect::set_positive::<{ local::COLS }, 20, true>;
        #[ce_reactions]
        attribute dirName: DomString, get = reflect::string::<{ local::DIRNAME }>, set = reflect::set_string::<{ local::DIRNAME }>;
        #[ce_reactions]
        attribute disabled: bool, get = reflect::boolean::<{ local::DISABLED }>, set = reflect::set_boolean::<{ local::DISABLED }>;
        attribute form: Option<HTMLFormElement>, get = forms::form;
        #[ce_reactions]
        attribute maxLength: i32, get = reflect::non_negative::<{ local::MAXLENGTH }, { -1 }>,
            set = reflect::set_non_negative::<{ local::MAXLENGTH }>;
        #[ce_reactions]
        attribute minLength: i32, get = reflect::non_negative::<{ local::MINLENGTH }, { -1 }>,
            set = reflect::set_non_negative::<{ local::MINLENGTH }>;
        #[ce_reactions]
        attribute name: DomString, get = reflect::string::<{ local::NAME }>, set = reflect::set_string::<{ local::NAME }>;
        #[ce_reactions]
        attribute placeholder: DomString, get = reflect::string::<{ local::PLACEHOLDER }>, set = reflect::set_string::<{ local::PLACEHOLDER }>;
        #[ce_reactions]
        attribute readOnly: bool, get = reflect::boolean::<{ local::READONLY }>, set = reflect::set_boolean::<{ local::READONLY }>;
        #[ce_reactions]
        attribute required: bool, get = reflect::boolean::<{ local::REQUIRED }>, set = reflect::set_boolean::<{ local::REQUIRED }>;
        #[ce_reactions]
        attribute rows: u32, get = reflect::positive::<{ local::ROWS }, 2>,
            set = reflect::set_positive::<{ local::ROWS }, 2, true>;
        #[ce_reactions]
        attribute wrap: DomString, get = reflect::string::<{ local::WRAP }>, set = reflect::set_string::<{ local::WRAP }>;
        attribute r#type: DomString, get = text_control::textarea_type;
        #[ce_reactions]
        attribute defaultValue: DomString, get = text_control::textarea_default_value, set = text_control::set_textarea_default_value;
        attribute labels: NodeList, get = forms::labels;
        attribute value: LegacyNullToEmptyString, get = text_control::textarea_value, set = text_control::set_textarea_value;
        attribute textLength: u32, get = text_control::text_length;
        attribute selectionStart: NullableU32, get = text_control::selection_start, set = text_control::set_selection_start;
        attribute selectionEnd: NullableU32, get = text_control::selection_end, set = text_control::set_selection_end;
        attribute selectionDirection: Option<DomString>,
            get = text_control::selection_direction, set = text_control::set_selection_direction;
        #[calls_script]
        method select() = text_control::select;
        method setSelectionRange(start: u32, end: u32, direction?: Option<DomString>) = text_control::set_selection_range_method;
        method setRangeText(replacement: DomString, start?: Option<u32>, end?: Option<u32>, selectionMode?: Option<DomString>) =
            text_control::set_range_text;
        attribute willValidate: bool, get = validity::will_validate;
        attribute validity: ValidityState, get = validity::validity;
        attribute validationMessage: DomString, get = validity::validation_message;
        #[calls_script]
        method checkValidity() -> bool = validity::check_validity;
        #[calls_script]
        method reportValidity() -> bool = validity::report_validity;
        method setCustomValidity(error: DomString) = validity::set_custom_validity;
    }

    interface HTMLLabelElement : HTMLElement [element html label] {
        attribute form: Option<HTMLFormElement>, get = forms::label_form;
        #[ce_reactions]
        attribute htmlFor: DomString, get = reflect::string::<{ local::FOR }>, set = reflect::set_string::<{ local::FOR }>;
        attribute control: Option<HTMLElement>, get = forms::control;
    }

    interface HTMLFieldSetElement : HTMLElement [element html fieldset] {
        #[ce_reactions]
        attribute disabled: bool, get = reflect::boolean::<{ local::DISABLED }>, set = reflect::set_boolean::<{ local::DISABLED }>;
        attribute form: Option<HTMLFormElement>, get = forms::form;
        #[ce_reactions]
        attribute name: DomString, get = reflect::string::<{ local::NAME }>, set = reflect::set_string::<{ local::NAME }>;
        attribute r#type: DomString, get = forms::fieldset_type;
        attribute elements: HTMLCollection, get = forms::fieldset_elements;
        attribute willValidate: bool, get = validity::will_validate;
        attribute validity: ValidityState, get = validity::validity;
        attribute validationMessage: DomString, get = validity::validation_message;
        #[calls_script]
        method checkValidity() -> bool = validity::check_validity;
        #[calls_script]
        method reportValidity() -> bool = validity::report_validity;
        method setCustomValidity(error: DomString) = validity::set_custom_validity;
    }

    interface HTMLLegendElement : HTMLElement [element html legend] {
        #[ce_reactions]
        attribute align: DomString, get = reflect::string::<{ local::ALIGN }>, set = reflect::set_string::<{ local::ALIGN }>;
        attribute form: Option<HTMLFormElement>, get = forms::legend_form;
    }

    interface HTMLOutputElement : HTMLElement [element html output] {
        // `[PutForwards=value]`.
        #[ce_reactions]
        attribute htmlFor: DOMTokenList, get = token_list::html_for, set: DomString = token_list::set_html_for;
        attribute form: Option<HTMLFormElement>, get = forms::form;
        #[ce_reactions]
        attribute name: DomString, get = reflect::string::<{ local::NAME }>, set = reflect::set_string::<{ local::NAME }>;
        attribute r#type: DomString, get = select::output_type;
        #[ce_reactions]
        attribute defaultValue: DomString, get = select::output_default_value, set = select::set_output_default_value;
        #[ce_reactions]
        attribute value: DomString, get = select::output_value, set = select::set_output_value;
        attribute labels: NodeList, get = forms::labels;
        attribute willValidate: bool, get = validity::will_validate;
        attribute validity: ValidityState, get = validity::validity;
        attribute validationMessage: DomString, get = validity::validation_message;
        #[calls_script]
        method checkValidity() -> bool = validity::check_validity;
        #[calls_script]
        method reportValidity() -> bool = validity::report_validity;
        method setCustomValidity(error: DomString) = validity::set_custom_validity;
    }

    // A form element's live constraint validation flags (`[SameObject]`).
    interface ValidityState [type = dom::ValidityState] {
        attribute valueMissing: bool, get = validity::value_missing;
        attribute typeMismatch: bool, get = validity::type_mismatch;
        #[calls_script]
        attribute patternMismatch: bool, get = validity::pattern_mismatch;
        attribute tooLong: bool, get = validity::too_long;
        attribute tooShort: bool, get = validity::too_short;
        attribute rangeUnderflow: bool, get = validity::range_underflow;
        attribute rangeOverflow: bool, get = validity::range_overflow;
        attribute stepMismatch: bool, get = validity::step_mismatch;
        attribute badInput: bool, get = validity::bad_input;
        attribute customError: bool, get = validity::custom_error;
        #[calls_script]
        attribute valid: bool, get = validity::valid;
    }

    interface HTMLDataListElement : HTMLElement [element html datalist] {
        attribute options: HTMLCollection, get = select::datalist_options;
    }

    interface HTMLProgressElement : HTMLElement [element html progress] {
        #[ce_reactions]
        attribute value: f64, get = select::progress_value, set = select::set_progress_value;
        #[ce_reactions]
        attribute max: f64, get = select::progress_max, set = select::set_progress_max;
        attribute position: f64, get = select::progress_position;
        attribute labels: NodeList, get = forms::labels;
    }

    interface HTMLMeterElement : HTMLElement [element html meter] {
        #[ce_reactions]
        attribute value: f64, get = select::meter_value, set = select::set_meter_value;
        #[ce_reactions]
        attribute min: f64, get = select::meter_min, set = select::set_meter_min;
        #[ce_reactions]
        attribute max: f64, get = select::meter_max, set = select::set_meter_max;
        #[ce_reactions]
        attribute low: f64, get = select::meter_low, set = select::set_meter_low;
        #[ce_reactions]
        attribute high: f64, get = select::meter_high, set = select::set_meter_high;
        #[ce_reactions]
        attribute optimum: f64, get = select::meter_optimum, set = select::set_meter_optimum;
        attribute labels: NodeList, get = forms::labels;
    }

    interface HTMLDetailsElement : HTMLElement [element html details] {
        #[ce_reactions]
        attribute name: DomString, get = reflect::string::<{ local::NAME }>,
            set = reflect::set_string::<{ local::NAME }>;
        #[ce_reactions]
        attribute open: bool, get = reflect::boolean::<{ local::OPEN }>,
            set = reflect::set_boolean::<{ local::OPEN }>;
    }

    interface HTMLDialogElement : HTMLElement [element html dialog] {
        #[ce_reactions]
        attribute open: bool, get = reflect::boolean::<{ local::OPEN }>,
            set = reflect::set_boolean::<{ local::OPEN }>;
        attribute returnValue: DomString, get = dialog::return_value,
            set = dialog::set_return_value;
        #[ce_reactions]
        attribute closedBy: DomString, get = dialog::closed_by,
            set = reflect::set_string::<{ local::CLOSEDBY }>;
        #[ce_reactions]
        #[calls_script]
        method show() = dialog::show;
        #[ce_reactions]
        #[calls_script]
        method showModal() = dialog::show_modal;
        #[ce_reactions]
        #[calls_script]
        method close(returnValue?: OptionalString) = dialog::close;
        #[ce_reactions]
        #[calls_script]
        method requestClose(returnValue?: OptionalString) = dialog::request_close;
    }
    // A document's `implementation`.
    interface CustomElementRegistry [type = dom::CustomElementRegistry] {
        #[ce_reactions]
        #[calls_script]
        method define(name: DomString, constructor: CustomElementConstructor, options?: ElementDefinitionOptions) =
            custom_elements::define;
        method get(name: DomString) -> AnyOrUndefined = custom_elements::get;
        #[front]
        method getName(constructor: CustomElementConstructor) -> Option<DomString> = custom_elements::get_name;
        method whenDefined(name: DomString) -> PromiseOfAny = custom_elements::when_defined;
        #[ce_reactions]
        #[calls_script]
        method upgrade(root: Node) = custom_elements::upgrade_tree;
    }

    dictionary ElementDefinitionOptions {
        extends: Option<String> = None,
    }

    // A constructed sheet, a `<style>`'s or `<link>`'s, or one an `@import`
    // imported.
    interface StyleSheet [type = dom::CssStyleSheet] {
        attribute type: DomString, get = css_style_sheet::type_;
        attribute href: Option<DomString>, get = css_style_sheet::href;
        attribute ownerNode: Option<Node>, get = css_style_sheet::owner_node;
        attribute parentStyleSheet: Option<CSSStyleSheet>, get = css_style_sheet::parent_style_sheet;
        attribute title: Option<DomString>, get = css_style_sheet::title;
        attribute media: MediaList, get = css_style_sheet::media, set: DomString = css_style_sheet::set_media;
        attribute disabled: bool, get = css_style_sheet::disabled, set = css_style_sheet::set_disabled;
    }

    // With the legacy `rules`, `addRule` and `removeRule`.
    interface CSSStyleSheet : StyleSheet [type = dom::CssStyleSheet] {
        #[window]
        constructor(options?: CSSStyleSheetInit) = css_style_sheet::construct;
        attribute ownerRule: Option<CSSRule>, get = css_style_sheet::owner_rule;
        attribute cssRules: CSSRuleList, get = css_style_sheet::css_rules;
        method insertRule(rule: DomString, index?: u32) -> u32 = css_style_sheet::insert_rule;
        method deleteRule(index: u32) = css_style_sheet::delete_rule;
        method replace(text: DomString) -> Promise<CSSStyleSheet> = css_style_sheet::replace;
        method replaceSync(text: DomString) = css_style_sheet::replace_sync;
        // The same list as `cssRules`.
        attribute rules: CSSRuleList, get = css_style_sheet::css_rules;
        // `selector` and `style` "undefined" if not given, as WebIDL's
        // defaults are.
        method addRule(selector?: Option<DomString>, style?: Option<DomString>, index?: Option<u32>) -> i32 =
            css_style_sheet::add_rule;
        method removeRule(index?: Option<u32>) = css_style_sheet::remove_rule;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary CSSStyleSheetInit {
        baseURL: Option<String> = None,
        media: String = String::new(),
        disabled: bool = false,
    }

    // A document's or a shadow root's sheets, live.
    interface StyleSheetList [type = dom::StyleSheetList] {
        attribute length: u32, get = css_style_sheet::style_sheet_list_length;
        #[indexed]
        method item(index: u32) -> Option<CSSStyleSheet> = css_style_sheet::style_sheet_list_item;
    }

    // A sheet's or a media rule's media, live.
    interface MediaList [type = dom::MediaList] {
        attribute mediaText: LegacyNullToEmptyString, get = cssom::media_text, set = cssom::set_media_text;
        method toString() -> DomString = cssom::media_text;
        attribute length: u32, get = cssom::media_length;
        #[indexed]
        method item(index: u32) -> Option<DomString> = cssom::media_item;
        method appendMedium(medium: DomString) = cssom::append_medium;
        method deleteMedium(medium: DomString) = cssom::delete_medium;
    }

    // A sheet's or a group rule's `cssRules`, live.
    interface CSSRuleList [type = dom::CssRuleList] {
        attribute length: u32, get = cssom::rule_list_length;
        #[indexed]
        method item(index: u32) -> Option<CSSRule> = cssom::rule_list_item;
    }

    // Each rule machopo parses has its kind of these, below.
    interface CSSRule [type = dom::CssRule] {
        attribute cssText: DomString, get = cssom::css_text, set = cssom::set_css_text;
        attribute parentRule: Option<CSSRule>, get = cssom::parent_rule;
        attribute parentStyleSheet: Option<CSSStyleSheet>, get = cssom::parent_style_sheet;
        attribute type: u32, get = cssom::rule_type;
        const STYLE_RULE: u32 = 1;
        const CHARSET_RULE: u32 = 2;
        const IMPORT_RULE: u32 = 3;
        const MEDIA_RULE: u32 = 4;
        const FONT_FACE_RULE: u32 = 5;
        const PAGE_RULE: u32 = 6;
        const MARGIN_RULE: u32 = 9;
        const NAMESPACE_RULE: u32 = 10;
        // CSS Animations'.
        const KEYFRAMES_RULE: u32 = 7;
        const KEYFRAME_RULE: u32 = 8;
        // CSS Conditional's.
        const SUPPORTS_RULE: u32 = 12;
    }

    interface CSSGroupingRule : CSSRule [type = dom::CssRule] {
        attribute cssRules: CSSRuleList, get = cssom::css_rules;
        method insertRule(rule: DomString, index?: u32) -> u32 = cssom::insert_rule;
        method deleteRule(index: u32) = cssom::delete_rule;
    }

    interface CSSStyleRule : CSSGroupingRule [type = dom::CssRule] {
        attribute selectorText: DomString, get = cssom::selector_text, set = cssom::set_selector_text;
        attribute style: CSSStyleProperties, get = cssom::style, set: DomString = cssom::set_style;
    }

    interface CSSNestedDeclarations : CSSRule [type = dom::CssRule] {
        attribute style: CSSStyleProperties, get = cssom::style, set: DomString = cssom::set_style;
    }

    interface CSSImportRule : CSSRule [type = dom::CssRule] {
        attribute href: DomString, get = cssom::import_href;
        attribute media: MediaList, get = cssom::rule_media, set: DomString = cssom::set_rule_media;
        attribute styleSheet: Option<CSSStyleSheet>, get = cssom::import_style_sheet;
        attribute layerName: Option<DomString>, get = cssom::import_layer_name;
        attribute supportsText: Option<DomString>, get = cssom::import_supports_text;
    }

    interface CSSConditionRule : CSSGroupingRule [type = dom::CssRule] {
        attribute conditionText: DomString, get = cssom::condition_text;
    }

    interface CSSMediaRule : CSSConditionRule [type = dom::CssRule] {
        attribute media: MediaList, get = cssom::rule_media, set: DomString = cssom::set_rule_media;
    }

    interface CSSSupportsRule : CSSConditionRule [type = dom::CssRule] {}

    interface CSSContainerRule : CSSConditionRule [type = dom::CssRule] {
        attribute containerName: DomString, get = cssom::container_name;
        attribute containerQuery: DomString, get = cssom::container_query;
        attribute conditions: ContainerConditions, get = cssom::container_conditions;
    }

    interface CSSScopeRule : CSSGroupingRule [type = dom::CssRule] {
        attribute start: Option<DomString>, get = cssom::scope_start;
        attribute end: Option<DomString>, get = cssom::scope_end;
    }

    interface CSSLayerBlockRule : CSSGroupingRule [type = dom::CssRule] {
        attribute name: DomString, get = cssom::layer_block_name;
    }

    interface CSSLayerStatementRule : CSSRule [type = dom::CssRule] {
        attribute nameList: FrozenStrings, get = cssom::layer_statement_name_list;
    }

    interface CSSKeyframesRule : CSSRule [type = dom::CssRule] {
        attribute name: DomString, get = cssom::keyframes_name, set = cssom::set_keyframes_name;
        attribute cssRules: CSSRuleList, get = cssom::css_rules;
        attribute length: u32, get = cssom::keyframes_length;
        #[indexed(getter)]
        method indexedGetter(index: u32) -> Option<CSSKeyframeRule> = cssom::keyframes_item;
        method appendRule(rule: DomString) = cssom::append_rule;
        method deleteRule(select: DomString) = cssom::keyframes_delete_rule;
        method findRule(select: DomString) -> Option<CSSKeyframeRule> = cssom::find_rule;
    }

    interface CSSKeyframeRule : CSSRule [type = dom::CssRule] {
        attribute keyText: DomString, get = cssom::key_text, set = cssom::set_key_text;
        attribute style: CSSStyleProperties, get = cssom::style, set: DomString = cssom::set_style;
    }

    interface CSSFontFaceRule : CSSRule [type = dom::CssRule] {
        attribute style: CSSFontFaceDescriptors, get = cssom::style, set: DomString = cssom::set_style;
    }

    interface CSSPropertyRule : CSSRule [type = dom::CssRule] {
        attribute name: DomString, get = cssom::property_name;
        attribute syntax: DomString, get = cssom::property_syntax;
        attribute inherits: bool, get = cssom::property_inherits;
        attribute initialValue: Option<DomString>, get = cssom::property_initial_value;
    }

    interface DOMImplementation [type = dom::DomImplementation] {
        method createDocumentType(qualifiedName: DomString, publicId: DomString, systemId: DomString) -> DocumentType =
            dom_implementation::create_document_type;
        method createDocument(namespace: Option<DomString>, qualifiedName: LegacyNullToEmptyString, doctype?: Option<DocumentType>) -> Document =
            dom_implementation::create_document;
        // `title` optional: none given is no `<title>` (null is too, here).
        method createHTMLDocument(title?: OptionalString) -> Document = dom_implementation::create_html_document;
        method hasFeature() -> bool = dom_implementation::has_feature;
    }

    // A live collection: its elements found at each ask. Its named
    // properties aren't listed (`[LegacyUnenumerableNamedProperties]`
    // has them not enumerable, but not in the own keys either yet).
    interface HTMLCollection [type = dom::HtmlCollection] {
        // WebIDL `unsigned long`.
        attribute length: u32, get = collection::length;
        #[indexed]
        method item(index: u32) -> Option<Element> = collection::item;
        method namedItem(name: DomString) -> Option<Element> = collection::named_item;
        #[named(getter)]
        method namedGetter(name: DomString) -> Option<Element> = collection::named_item;
    }

    // A form's `elements`: its listed elements but image buttons, in tree
    // order, as it keeps them. Its named properties aren't listed.
    // `document.all`: every element of the document. Not an
    // `HTMLCollection`: an undetectable object in JS (`typeof` is
    // `"undefined"`), and callable as its `item`. A name several elements
    // have is an `HTMLCollection` of them.
    #[is_html_dda]
    interface HTMLAllCollection [type = AllCollectionObject] {
        // WebIDL `unsigned long`.
        attribute length: u32, get = collection::length;
        #[indexed(getter)]
        method indexedGetter(index: u32) -> Option<Element> = collection::item;
        // `item` first, as Chrome has them.
        method item(nameOrIndex?: OptionalString) -> Option<HTMLCollectionOrElement> = collection::all_item;
        method namedItem(name: DomString) -> Option<HTMLCollectionOrElement> = collection::all_named_item;
        #[named(getter)]
        method namedGetter(name: DomString) -> Option<HTMLCollectionOrElement> = collection::all_named_item;
    }

    interface HTMLFormControlsCollection : HTMLCollection [type = FormControlsCollectionObject] {
        method namedItem(name: DomString) -> Option<RadioNodeListOrElement> = forms::controls_named_item;
        #[named(getter)]
        method namedGetter(name: DomString) -> Option<RadioNodeListOrElement> = forms::controls_named_item;
    }

    // A select's `options`. Its named properties aren't listed.
    interface HTMLOptionsCollection : HTMLCollection [type = OptionsCollectionObject] {
        // WebIDL `unsigned long`.
        #[ce_reactions]
        attribute length: u32, get = collection::length, set = select::options_set_length;
        #[named(getter)]
        method namedGetter(name: DomString) -> Option<Element> = collection::named_item;
        #[ce_reactions]
        #[indexed(setter)]
        method indexedSetter(index: u32, option: Option<HTMLOptionElement>) = select::options_set_item;
        #[ce_reactions]
        method add(element: OptionOrOptGroup, before?: NullableElementOrLong) = select::options_add;
        #[ce_reactions]
        method remove(index: i32) = select::options_remove;
        attribute selectedIndex: i32, get = select::options_selected_index, set = select::options_set_selected_index;
    }

    // A static list (`querySelectorAll`'s).
    #[iterable]
    interface NodeList [type = dom::NodeList] {
        // WebIDL `unsigned long`.
        attribute length: u32, get = query::node_list_length;
        #[indexed]
        method item(index: u32) -> Option<Node> = query::node_list_item;
    }

    // A form's `elements` of a name, live (`elements.namedItem`, `form[name]`
    // with several). Its `value` comes with the checkedness of radio
    // buttons.
    interface RadioNodeList : NodeList [type = RadioNodeListObject] {
        attribute value: DomString, get = forms::radio_value, set = forms::set_radio_value;
    }

    // An element's `class` as a set of tokens (`classList`).
    #[iterable]
    interface DOMTokenList [type = dom::DomTokenList] {
        attribute length: u32, get = token_list::length;
        #[indexed]
        method item(index: u32) -> Option<DomString> = token_list::item;
        method contains(token: DomString) -> bool = token_list::contains;
        #[ce_reactions]
        method add(tokens?: Strings) = token_list::add;
        #[ce_reactions]
        method remove(tokens?: Strings) = token_list::remove;
        #[ce_reactions]
        method toggle(token: DomString, force?: Option<bool>) -> bool = token_list::toggle;
        #[ce_reactions]
        method replace(token: DomString, newToken: DomString) -> bool = token_list::replace;
        method supports(token: DomString) -> bool = token_list::supports;
        #[ce_reactions]
        attribute value: DomString, get = token_list::value, set = token_list::set_value;
        method toString() -> DomString = token_list::value;
    }

    // An element's `data-*` attributes, as named properties.
    #[override_builtins]
    interface DOMStringMap [type = dom::DomStringMap] {
        #[named(getter)]
        method getter(name: DomString) -> Option<DomString> = dataset::get;
        #[ce_reactions]
        #[named(setter)]
        method setter(name: DomString, value: DomString) = dataset::set;
        #[ce_reactions]
        #[named(deleter)]
        method deleter(name: DomString) = dataset::delete;
        #[named(names)]
        method names() -> Strings = dataset::names;
    }

    // An element's `style` attribute's declarations; the camel-cased and
    // dashed property names are named properties (Blink's).
    interface CSSStyleDeclaration [type = dom::CssStyleDeclaration] {
        #[ce_reactions]
        attribute cssText: DomString, get = css_style::css_text, set = css_style::set_css_text;
        attribute length: u32, get = css_style::length;
        attribute parentRule: Option<CSSRule>, get = css_style::parent_rule;
        #[indexed]
        method item(index: u32) -> DomString = css_style::item;
        method getPropertyValue(property: DomString) -> DomString = css_style::get_property_value;
        method getPropertyPriority(property: DomString) -> DomString = css_style::get_property_priority;
        #[ce_reactions]
        method setProperty(property: DomString, value: LegacyNullToEmptyString, priority?: Option<DomString>) =
            css_style::set_property;
        #[ce_reactions]
        method removeProperty(property: DomString) -> DomString = css_style::remove_property;
    }

    // What `element.style`, `getComputedStyle()` and a style rule's `style`
    // are (CSSOM's): `cssFloat`, and each property's
    // camel-cased and dashed attributes as named properties, as in Blink
    // (not on the prototype).
    interface CSSStyleProperties : CSSStyleDeclaration [type = dom::CssStyleDeclaration] {
        #[ce_reactions]
        attribute cssFloat: LegacyNullToEmptyString, get = css_style::css_float, set = css_style::set_css_float;
        #[named(getter)]
        method getter(name: DomString) -> Option<DomString> = css_style::named_property;
        #[ce_reactions]
        #[named(setter)]
        method setter(name: DomString, value: LegacyNullToEmptyString) -> bool = css_style::set_named_property;
        #[named(names)]
        method names() -> Strings = css_style::supported_property_names;
    }

    // Declaration block of a `CSSFontFaceRule` (CSS Fonts 4/5): camelCase
    // descriptors are declared as explicit attributes and dashed names are
    // exposed through the named property hooks.
    interface CSSFontFaceDescriptors : CSSStyleDeclaration [type = dom::CssStyleDeclaration] {
        attribute src: LegacyNullToEmptyString, get = css_style::font_face_src, set = css_style::set_font_face_src;
        attribute fontFamily: LegacyNullToEmptyString, get = css_style::font_face_family, set = css_style::set_font_face_family;
        attribute fontStyle: LegacyNullToEmptyString, get = css_style::font_face_style, set = css_style::set_font_face_style;
        attribute fontWeight: LegacyNullToEmptyString, get = css_style::font_face_weight, set = css_style::set_font_face_weight;
        attribute fontStretch: LegacyNullToEmptyString, get = css_style::font_face_stretch, set = css_style::set_font_face_stretch;
        attribute fontWidth: LegacyNullToEmptyString, get = css_style::font_face_width, set = css_style::set_font_face_width;
        attribute unicodeRange: LegacyNullToEmptyString, get = css_style::font_face_unicode_range, set = css_style::set_font_face_unicode_range;
        attribute fontDisplay: LegacyNullToEmptyString, get = css_style::font_face_display, set = css_style::set_font_face_display;
        #[named(getter)]
        method getter(name: DomString) -> Option<DomString> = css_style::font_face_named_property;
        #[named(setter)]
        method setter(name: DomString, value: LegacyNullToEmptyString) -> bool = css_style::set_font_face_named_property;
        #[named(names)]
        method names() -> Strings = css_style::font_face_dashed_names;
    }

    interface MutationObserver [type = dom::MutationObserver] {
        #[front]
        constructor(callback: MutationCallback) = mutation_observer::construct;
        method observe(target: Node, options?: MutationObserverInit) = mutation_observer::observe;
        method disconnect() = mutation_observer::disconnect;
        method takeRecords() -> Sequence<MutationRecord> = mutation_observer::take_records;
    }

    // WebIDL's names, which the table reads its members by; no default
    // where whether it is there matters.
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary MutationObserverInit {
        attributeFilter: Option<Vec<String>> = None,
        attributeOldValue: Option<bool> = None,
        attributes: Option<bool> = None,
        characterData: Option<bool> = None,
        characterDataOldValue: Option<bool> = None,
        childList: bool = false,
        subtree: bool = false,
    }

    interface MutationRecord [type = dom::MutationRecord] {
        attribute r#type: DomString, get = mutation_observer::record_type;
        attribute target: Node, get = mutation_observer::target;
        attribute addedNodes: NodeList, get = mutation_observer::added_nodes;
        attribute removedNodes: NodeList, get = mutation_observer::removed_nodes;
        attribute previousSibling: Option<Node>, get = mutation_observer::previous_sibling;
        attribute nextSibling: Option<Node>, get = mutation_observer::next_sibling;
        attribute attributeName: Option<DomString>, get = mutation_observer::attribute_name;
        attribute attributeNamespace: Option<DomString>, get = mutation_observer::attribute_namespace;
        attribute oldValue: Option<DomString>, get = mutation_observer::old_value;
    }

    // Intersection Observer's, v2 included (`trackVisibility`, `delay`,
    // `isVisible`: Chromium's). No `IntersectionObserverEntry` constructor
    // yet.
    interface IntersectionObserver [type = dom::IntersectionObserver] {
        #[front]
        #[window]
        constructor(callback: IntersectionObserverCallback, options?: IntersectionObserverInitArg) = intersection_observer::construct;
        attribute root: Option<Node>, get = intersection_observer::root;
        attribute rootMargin: DomString, get = intersection_observer::root_margin;
        attribute scrollMargin: DomString, get = intersection_observer::scroll_margin;
        attribute thresholds: Numbers, get = intersection_observer::thresholds;
        attribute delay: f64, get = intersection_observer::delay;
        attribute trackVisibility: bool, get = intersection_observer::track_visibility;
        method disconnect() = intersection_observer::disconnect;
        method observe(target: Element) = intersection_observer::observe;
        method takeRecords() -> Sequence<IntersectionObserverEntry> = intersection_observer::take_records;
        method unobserve(target: Element) = intersection_observer::unobserve;
    }

    interface IntersectionObserverEntry [type = dom::IntersectionObserverEntry] {
        constructor(init: IntersectionObserverEntryInitArg) = intersection_observer::construct_entry;
        attribute time: f64, get = intersection_observer::time;
        attribute rootBounds: Option<DOMRectReadOnly>, get = intersection_observer::root_bounds;
        attribute boundingClientRect: DOMRectReadOnly, get = intersection_observer::bounding_client_rect;
        attribute intersectionRect: DOMRectReadOnly, get = intersection_observer::intersection_rect;
        attribute isIntersecting: bool, get = intersection_observer::is_intersecting;
        attribute isVisible: bool, get = intersection_observer::is_visible;
        attribute intersectionRatio: f64, get = intersection_observer::intersection_ratio;
        attribute target: Element, get = intersection_observer::target;
    }

    // Resize Observer's (Blink's `core/resize_observer`).
    interface ResizeObserver [type = dom::ResizeObserver] {
        #[front]
        #[window]
        constructor(callback: ResizeObserverCallback) = resize_observer::construct;
        method observe(target: Element, options?: ResizeObserverOptions) = resize_observer::observe;
        method unobserve(target: Element) = resize_observer::unobserve;
        method disconnect() = resize_observer::disconnect;
    }

    // `box`: `ResizeObserverBoxOptions`' value, checked by `observe`.
    dictionary ResizeObserverOptions {
        r#box: String = String::from("content-box"),
    }

    // Its lists are the same objects every time (the entry keeps them).
    interface ResizeObserverEntry [type = dom::ResizeObserverEntry] {
        attribute target: Element, get = resize_observer::target;
        attribute contentRect: DOMRectReadOnly, get = resize_observer::content_rect;
        attribute borderBoxSize: FrozenArray<ResizeObserverSize>, get = resize_observer::border_box_size;
        attribute contentBoxSize: FrozenArray<ResizeObserverSize>, get = resize_observer::content_box_size;
        attribute devicePixelContentBoxSize: FrozenArray<ResizeObserverSize>,
            get = resize_observer::device_pixel_content_box_size;
    }

    interface ResizeObserverSize [type = dom::ResizeObserverSize] {
        attribute inlineSize: UnrestrictedDouble, get = resize_observer::inline_size;
        attribute blockSize: UnrestrictedDouble, get = resize_observer::block_size;
    }

    // HTML's 2D context: its state, transforms, compositing, colors and
    // gradients (no patterns yet), shadows, line styles, rects, paths and
    // pixels (no `Path2D`, text or images yet). Its numbers are
    // `unrestricted double`s: a member ignores what isn't finite.
    interface CanvasRenderingContext2D [type = dom::CanvasRenderingContext2d] {
        attribute canvas: HTMLCanvasElement, get = canvas::canvas;
        method getContextAttributes() -> CanvasRenderingContext2DSettings = canvas::get_context_attributes;
        method save() = canvas::save;
        method restore() = canvas::restore;
        method reset() = canvas::reset;
        method isContextLost() -> bool = canvas::is_context_lost;
        method scale(x: UnrestrictedDouble, y: UnrestrictedDouble) = canvas::scale;
        method rotate(angle: UnrestrictedDouble) = canvas::rotate;
        method translate(x: UnrestrictedDouble, y: UnrestrictedDouble) = canvas::translate;
        method transform(
            a: UnrestrictedDouble,
            b: UnrestrictedDouble,
            c: UnrestrictedDouble,
            d: UnrestrictedDouble,
            e: UnrestrictedDouble,
            f: UnrestrictedDouble,
        ) = canvas::transform;
        method getTransform() -> DOMMatrix = canvas::get_transform;
        method setTransform(
            a: UnrestrictedDouble,
            b: UnrestrictedDouble,
            c: UnrestrictedDouble,
            d: UnrestrictedDouble,
            e: UnrestrictedDouble,
            f: UnrestrictedDouble,
        ) = canvas::set_transform;
        method setTransform(transform?: DOMMatrix2DInit) = canvas::set_transform_matrix;
        method resetTransform() = canvas::reset_transform;
        attribute globalAlpha: UnrestrictedDouble, get = canvas::global_alpha, set = canvas::set_global_alpha;
        attribute globalCompositeOperation: DomString,
            get = canvas::global_composite_operation, set = canvas::set_global_composite_operation;
        attribute strokeStyle: CanvasStyleValue, get = canvas::stroke_style, set = canvas::set_stroke_style;
        attribute fillStyle: CanvasStyleValue, get = canvas::fill_style, set = canvas::set_fill_style;
        method createLinearGradient(
            x0: f64,
            y0: f64,
            x1: f64,
            y1: f64,
        ) -> CanvasGradient = canvas::create_linear_gradient;
        method createRadialGradient(
            x0: f64,
            y0: f64,
            r0: f64,
            x1: f64,
            y1: f64,
            r1: f64,
        ) -> CanvasGradient = canvas::create_radial_gradient;
        method createConicGradient(startAngle: f64, x: f64, y: f64) -> CanvasGradient =
            canvas::create_conic_gradient;
        method createPattern(image: CanvasImageSource, repetition: LegacyNullToEmptyString) -> Option<CanvasPattern> =
            canvas::create_pattern;
        attribute imageSmoothingEnabled: bool,
            get = canvas::image_smoothing_enabled, set = canvas::set_image_smoothing_enabled;
        attribute imageSmoothingQuality: DomString,
            get = canvas::image_smoothing_quality, set = canvas::set_image_smoothing_quality;
        attribute shadowOffsetX: UnrestrictedDouble, get = canvas::shadow_offset_x, set = canvas::set_shadow_offset_x;
        attribute shadowOffsetY: UnrestrictedDouble, get = canvas::shadow_offset_y, set = canvas::set_shadow_offset_y;
        attribute shadowBlur: UnrestrictedDouble, get = canvas::shadow_blur, set = canvas::set_shadow_blur;
        attribute shadowColor: DomString, get = canvas::shadow_color, set = canvas::set_shadow_color;
        method drawImage(image: CanvasImageSource, dx: UnrestrictedDouble, dy: UnrestrictedDouble) = canvas::draw_image_at;
        method drawImage(
            image: CanvasImageSource,
            dx: UnrestrictedDouble,
            dy: UnrestrictedDouble,
            dw: UnrestrictedDouble,
            dh: UnrestrictedDouble,
        ) = canvas::draw_image_scaled;
        method drawImage(
            image: CanvasImageSource,
            sx: UnrestrictedDouble,
            sy: UnrestrictedDouble,
            sw: UnrestrictedDouble,
            sh: UnrestrictedDouble,
            dx: UnrestrictedDouble,
            dy: UnrestrictedDouble,
            dw: UnrestrictedDouble,
            dh: UnrestrictedDouble,
        ) = canvas::draw_image_part;
        method clearRect(x: UnrestrictedDouble, y: UnrestrictedDouble, w: UnrestrictedDouble, h: UnrestrictedDouble) = canvas::clear_rect;
        method fillRect(x: UnrestrictedDouble, y: UnrestrictedDouble, w: UnrestrictedDouble, h: UnrestrictedDouble) = canvas::fill_rect;
        method strokeRect(x: UnrestrictedDouble, y: UnrestrictedDouble, w: UnrestrictedDouble, h: UnrestrictedDouble) = canvas::stroke_rect;
        method createImageData(sw: EnforcedI32, sh: EnforcedI32, settings?: ImageDataSettings) -> NewImageData =
            canvas::create_image_data;
        method createImageData(imagedata: ImageData) -> NewImageData = canvas::create_image_data_of;
        method getImageData(
            sx: EnforcedI32,
            sy: EnforcedI32,
            sw: EnforcedI32,
            sh: EnforcedI32,
            settings?: ImageDataSettings,
        ) -> NewImageData = canvas::get_image_data;
        #[front]
        method putImageData(imagedata: ImageData, dx: EnforcedI32, dy: EnforcedI32) = canvas::put_image_data;
        #[front]
        method putImageData(
            imagedata: ImageData,
            dx: EnforcedI32,
            dy: EnforcedI32,
            dirtyX: EnforcedI32,
            dirtyY: EnforcedI32,
            dirtyWidth: EnforcedI32,
            dirtyHeight: EnforcedI32,
        ) = canvas::put_image_data_part;
        method beginPath() = canvas::begin_path;
        method fill(fillRule?: OptionalString) = canvas::fill;
        method fill(path: Path2D, fillRule?: OptionalString) = canvas::fill_path;
        method stroke() = canvas::stroke;
        method stroke(path: Path2D) = canvas::stroke_path;
        method clip(fillRule?: OptionalString) = canvas::clip;
        method clip(path: Path2D, fillRule?: OptionalString) = canvas::clip_path;
        method isPointInPath(x: UnrestrictedDouble, y: UnrestrictedDouble, fillRule?: OptionalString) -> bool =
            canvas::is_point_in_path;
        method isPointInPath(
            path: Path2D,
            x: UnrestrictedDouble,
            y: UnrestrictedDouble,
            fillRule?: OptionalString,
        ) -> bool = canvas::is_point_in_path_of;
        method isPointInStroke(x: UnrestrictedDouble, y: UnrestrictedDouble) -> bool =
            canvas::is_point_in_stroke;
        method isPointInStroke(path: Path2D, x: UnrestrictedDouble, y: UnrestrictedDouble) -> bool =
            canvas::is_point_in_stroke_of;
        method measureText(text: DomString) -> TextMetrics = canvas::measure_text;
        method fillText(text: DomString, x: UnrestrictedDouble, y: UnrestrictedDouble, maxWidth?: OptionalUnrestrictedDouble) =
            canvas::fill_text;
        method strokeText(text: DomString, x: UnrestrictedDouble, y: UnrestrictedDouble, maxWidth?: OptionalUnrestrictedDouble) =
            canvas::stroke_text;
        // CanvasTextDrawingStyles: the keywords' attributes `DOMString`s,
        // an invalid value ignored (WebIDL's enumerations).
        attribute font: DomString, get = canvas::font, set = canvas::set_font;
        attribute textAlign: DomString, get = canvas::text_align, set = canvas::set_text_align;
        attribute textBaseline: DomString, get = canvas::text_baseline, set = canvas::set_text_baseline;
        attribute direction: DomString, get = canvas::direction, set = canvas::set_direction;
        attribute letterSpacing: DomString, get = canvas::letter_spacing, set = canvas::set_letter_spacing;
        attribute fontKerning: DomString, get = canvas::font_kerning, set = canvas::set_font_kerning;
        attribute fontStretch: DomString, get = canvas::font_stretch, set = canvas::set_font_stretch;
        attribute fontVariantCaps: DomString, get = canvas::font_variant_caps, set = canvas::set_font_variant_caps;
        attribute textRendering: DomString, get = canvas::text_rendering, set = canvas::set_text_rendering;
        attribute wordSpacing: DomString, get = canvas::word_spacing, set = canvas::set_word_spacing;
        attribute lineWidth: UnrestrictedDouble, get = canvas::line_width, set = canvas::set_line_width;
        attribute lineCap: DomString, get = canvas::line_cap, set = canvas::set_line_cap;
        attribute lineJoin: DomString, get = canvas::line_join, set = canvas::set_line_join;
        attribute miterLimit: UnrestrictedDouble, get = canvas::miter_limit, set = canvas::set_miter_limit;
        method setLineDash(segments: Doubles) = canvas::set_line_dash;
        method getLineDash() -> Doubles = canvas::get_line_dash;
        attribute lineDashOffset: UnrestrictedDouble,
            get = canvas::line_dash_offset, set = canvas::set_line_dash_offset;
        method closePath() = canvas::close_path;
        method moveTo(x: UnrestrictedDouble, y: UnrestrictedDouble) = canvas::move_to;
        method lineTo(x: UnrestrictedDouble, y: UnrestrictedDouble) = canvas::line_to;
        method quadraticCurveTo(
            cpx: UnrestrictedDouble,
            cpy: UnrestrictedDouble,
            x: UnrestrictedDouble,
            y: UnrestrictedDouble,
        ) = canvas::quadratic_curve_to;
        method bezierCurveTo(
            cp1x: UnrestrictedDouble,
            cp1y: UnrestrictedDouble,
            cp2x: UnrestrictedDouble,
            cp2y: UnrestrictedDouble,
            x: UnrestrictedDouble,
            y: UnrestrictedDouble,
        ) = canvas::bezier_curve_to;
        method arcTo(
            x1: UnrestrictedDouble,
            y1: UnrestrictedDouble,
            x2: UnrestrictedDouble,
            y2: UnrestrictedDouble,
            radius: UnrestrictedDouble,
        ) = canvas::arc_to;
        method rect(x: UnrestrictedDouble, y: UnrestrictedDouble, w: UnrestrictedDouble, h: UnrestrictedDouble) = canvas::rect;
        method roundRect(
            x: UnrestrictedDouble,
            y: UnrestrictedDouble,
            w: UnrestrictedDouble,
            h: UnrestrictedDouble,
            radii?: RoundRectRadii,
        ) = canvas::round_rect;
        method arc(
            x: UnrestrictedDouble,
            y: UnrestrictedDouble,
            radius: UnrestrictedDouble,
            startAngle: UnrestrictedDouble,
            endAngle: UnrestrictedDouble,
            counterclockwise?: bool,
        ) = canvas::arc;
        method ellipse(
            x: UnrestrictedDouble,
            y: UnrestrictedDouble,
            radiusX: UnrestrictedDouble,
            radiusY: UnrestrictedDouble,
            rotation: UnrestrictedDouble,
            startAngle: UnrestrictedDouble,
            endAngle: UnrestrictedDouble,
            counterclockwise?: bool,
        ) = canvas::ellipse;
    }

    // HTML's `OffscreenCanvas` (Window and Worker, JS-only): 2D and
    // `bitmaprenderer` contexts, `transferToImageBitmap`, and `convertToBlob`.
    #[exposed(Window, Worker)]
    interface OffscreenCanvas : EventTarget [type = OffscreenCanvasObject] {
        #[front]
        constructor(width: EnforcedU64, height: EnforcedU64) = canvas::construct_offscreen;
        attribute width: EnforcedU64, get = canvas::offscreen_width, set = canvas::set_offscreen_width;
        attribute height: EnforcedU64, get = canvas::offscreen_height, set = canvas::set_offscreen_height;
        #[calls_script]
        #[first(canvas::offscreen_get_context_first)]
        method getContext(
            contextId: OffscreenRenderingContextId,
            options?: OffscreenContextOptions,
        ) -> Option<OffscreenRenderingContext> = canvas::offscreen_get_context;
        method transferToImageBitmap() -> ImageBitmap = canvas::offscreen_transfer_to_image_bitmap;
        #[front]
        method convertToBlob(options?: ImageEncodeOptions) -> PendingPromise<Blob> =
            canvas::convert_to_blob;
        #[front]
        attribute oncontextlost: EventHandler, get = handlers::port_handler::<{ event_type::CONTEXTLOST }>, set = handlers::set_port_handler::<_, { event_type::CONTEXTLOST }>;
        #[front]
        attribute oncontextrestored: EventHandler, get = handlers::port_handler::<{ event_type::CONTEXTRESTORED }>, set = handlers::set_port_handler::<_, { event_type::CONTEXTRESTORED }>;
    }

    dictionary ImageEncodeOptions {
        r#type: String = String::from("image/png"),
        quality: Option<f64> = None,
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary ImageBitmapOptions {
        colorSpaceConversion: String = String::from("default"),
        imageOrientation: String = String::from("from-image"),
        premultiplyAlpha: String = String::from("default"),
        resizeHeight: Option<EnforcedU32> = None,
        resizeQuality: String = String::from("low"),
        resizeWidth: Option<EnforcedU32> = None,
    }

    // HTML's `OffscreenCanvasRenderingContext2D`: distinct interface sharing
    // 2D drawing algorithms with `CanvasRenderingContext2D` (Blink's
    // `BaseRenderingContext2D`).
    #[exposed(Window, Worker)]
    interface OffscreenCanvasRenderingContext2D [type = dom::OffscreenCanvasRenderingContext2d] {
        attribute canvas: OffscreenCanvas, get = canvas::offscreen_canvas;
        method getContextAttributes() -> CanvasRenderingContext2DSettings = canvas::get_context_attributes;
        method save() = canvas::save;
        method restore() = canvas::restore;
        method reset() = canvas::reset;
        method isContextLost() -> bool = canvas::is_context_lost;
        method scale(x: UnrestrictedDouble, y: UnrestrictedDouble) = canvas::scale;
        method rotate(angle: UnrestrictedDouble) = canvas::rotate;
        method translate(x: UnrestrictedDouble, y: UnrestrictedDouble) = canvas::translate;
        method transform(
            a: UnrestrictedDouble,
            b: UnrestrictedDouble,
            c: UnrestrictedDouble,
            d: UnrestrictedDouble,
            e: UnrestrictedDouble,
            f: UnrestrictedDouble,
        ) = canvas::transform;
        method getTransform() -> DOMMatrix = canvas::get_transform;
        method setTransform(
            a: UnrestrictedDouble,
            b: UnrestrictedDouble,
            c: UnrestrictedDouble,
            d: UnrestrictedDouble,
            e: UnrestrictedDouble,
            f: UnrestrictedDouble,
        ) = canvas::set_transform;
        method setTransform(transform?: DOMMatrix2DInit) = canvas::set_transform_matrix;
        method resetTransform() = canvas::reset_transform;
        attribute globalAlpha: UnrestrictedDouble, get = canvas::global_alpha, set = canvas::set_global_alpha;
        attribute globalCompositeOperation: DomString,
            get = canvas::global_composite_operation, set = canvas::set_global_composite_operation;
        attribute strokeStyle: CanvasStyleValue, get = canvas::stroke_style, set = canvas::set_stroke_style;
        attribute fillStyle: CanvasStyleValue, get = canvas::fill_style, set = canvas::set_fill_style;
        method createLinearGradient(
            x0: f64,
            y0: f64,
            x1: f64,
            y1: f64,
        ) -> CanvasGradient = canvas::create_linear_gradient;
        method createRadialGradient(
            x0: f64,
            y0: f64,
            r0: f64,
            x1: f64,
            y1: f64,
            r1: f64,
        ) -> CanvasGradient = canvas::create_radial_gradient;
        method createConicGradient(startAngle: f64, x: f64, y: f64) -> CanvasGradient =
            canvas::create_conic_gradient;
        method createPattern(image: CanvasImageSource, repetition: LegacyNullToEmptyString) -> Option<CanvasPattern> =
            canvas::create_pattern;
        attribute imageSmoothingEnabled: bool,
            get = canvas::image_smoothing_enabled, set = canvas::set_image_smoothing_enabled;
        attribute imageSmoothingQuality: DomString,
            get = canvas::image_smoothing_quality, set = canvas::set_image_smoothing_quality;
        attribute shadowOffsetX: UnrestrictedDouble, get = canvas::shadow_offset_x, set = canvas::set_shadow_offset_x;
        attribute shadowOffsetY: UnrestrictedDouble, get = canvas::shadow_offset_y, set = canvas::set_shadow_offset_y;
        attribute shadowBlur: UnrestrictedDouble, get = canvas::shadow_blur, set = canvas::set_shadow_blur;
        attribute shadowColor: DomString, get = canvas::shadow_color, set = canvas::set_shadow_color;
        method drawImage(image: CanvasImageSource, dx: UnrestrictedDouble, dy: UnrestrictedDouble) = canvas::draw_image_at;
        method drawImage(
            image: CanvasImageSource,
            dx: UnrestrictedDouble,
            dy: UnrestrictedDouble,
            dw: UnrestrictedDouble,
            dh: UnrestrictedDouble,
        ) = canvas::draw_image_scaled;
        method drawImage(
            image: CanvasImageSource,
            sx: UnrestrictedDouble,
            sy: UnrestrictedDouble,
            sw: UnrestrictedDouble,
            sh: UnrestrictedDouble,
            dx: UnrestrictedDouble,
            dy: UnrestrictedDouble,
            dw: UnrestrictedDouble,
            dh: UnrestrictedDouble,
        ) = canvas::draw_image_part;
        method clearRect(x: UnrestrictedDouble, y: UnrestrictedDouble, w: UnrestrictedDouble, h: UnrestrictedDouble) = canvas::clear_rect;
        method fillRect(x: UnrestrictedDouble, y: UnrestrictedDouble, w: UnrestrictedDouble, h: UnrestrictedDouble) = canvas::fill_rect;
        method strokeRect(x: UnrestrictedDouble, y: UnrestrictedDouble, w: UnrestrictedDouble, h: UnrestrictedDouble) = canvas::stroke_rect;
        method createImageData(sw: EnforcedI32, sh: EnforcedI32, settings?: ImageDataSettings) -> NewImageData =
            canvas::create_image_data;
        method createImageData(imagedata: ImageData) -> NewImageData = canvas::create_image_data_of;
        method getImageData(
            sx: EnforcedI32,
            sy: EnforcedI32,
            sw: EnforcedI32,
            sh: EnforcedI32,
            settings?: ImageDataSettings,
        ) -> NewImageData = canvas::get_image_data;
        #[front]
        method putImageData(imagedata: ImageData, dx: EnforcedI32, dy: EnforcedI32) = canvas::put_image_data;
        #[front]
        method putImageData(
            imagedata: ImageData,
            dx: EnforcedI32,
            dy: EnforcedI32,
            dirtyX: EnforcedI32,
            dirtyY: EnforcedI32,
            dirtyWidth: EnforcedI32,
            dirtyHeight: EnforcedI32,
        ) = canvas::put_image_data_part;
        method beginPath() = canvas::begin_path;
        method fill(fillRule?: OptionalString) = canvas::fill;
        method fill(path: Path2D, fillRule?: OptionalString) = canvas::fill_path;
        method stroke() = canvas::stroke;
        method stroke(path: Path2D) = canvas::stroke_path;
        method clip(fillRule?: OptionalString) = canvas::clip;
        method clip(path: Path2D, fillRule?: OptionalString) = canvas::clip_path;
        method isPointInPath(x: UnrestrictedDouble, y: UnrestrictedDouble, fillRule?: OptionalString) -> bool =
            canvas::is_point_in_path;
        method isPointInPath(
            path: Path2D,
            x: UnrestrictedDouble,
            y: UnrestrictedDouble,
            fillRule?: OptionalString,
        ) -> bool = canvas::is_point_in_path_of;
        method isPointInStroke(x: UnrestrictedDouble, y: UnrestrictedDouble) -> bool =
            canvas::is_point_in_stroke;
        method isPointInStroke(path: Path2D, x: UnrestrictedDouble, y: UnrestrictedDouble) -> bool =
            canvas::is_point_in_stroke_of;
        method measureText(text: DomString) -> TextMetrics = canvas::measure_text;
        method fillText(text: DomString, x: UnrestrictedDouble, y: UnrestrictedDouble, maxWidth?: OptionalUnrestrictedDouble) =
            canvas::fill_text;
        method strokeText(text: DomString, x: UnrestrictedDouble, y: UnrestrictedDouble, maxWidth?: OptionalUnrestrictedDouble) =
            canvas::stroke_text;
        attribute font: DomString, get = canvas::font, set = canvas::set_font;
        attribute textAlign: DomString, get = canvas::text_align, set = canvas::set_text_align;
        attribute textBaseline: DomString, get = canvas::text_baseline, set = canvas::set_text_baseline;
        attribute direction: DomString, get = canvas::direction, set = canvas::set_direction;
        attribute letterSpacing: DomString, get = canvas::letter_spacing, set = canvas::set_letter_spacing;
        attribute fontKerning: DomString, get = canvas::font_kerning, set = canvas::set_font_kerning;
        attribute fontStretch: DomString, get = canvas::font_stretch, set = canvas::set_font_stretch;
        attribute fontVariantCaps: DomString, get = canvas::font_variant_caps, set = canvas::set_font_variant_caps;
        attribute textRendering: DomString, get = canvas::text_rendering, set = canvas::set_text_rendering;
        attribute wordSpacing: DomString, get = canvas::word_spacing, set = canvas::set_word_spacing;
        attribute lineWidth: UnrestrictedDouble, get = canvas::line_width, set = canvas::set_line_width;
        attribute lineCap: DomString, get = canvas::line_cap, set = canvas::set_line_cap;
        attribute lineJoin: DomString, get = canvas::line_join, set = canvas::set_line_join;
        attribute miterLimit: UnrestrictedDouble, get = canvas::miter_limit, set = canvas::set_miter_limit;
        method setLineDash(segments: Doubles) = canvas::set_line_dash;
        method getLineDash() -> Doubles = canvas::get_line_dash;
        attribute lineDashOffset: UnrestrictedDouble,
            get = canvas::line_dash_offset, set = canvas::set_line_dash_offset;
        method closePath() = canvas::close_path;
        method moveTo(x: UnrestrictedDouble, y: UnrestrictedDouble) = canvas::move_to;
        method lineTo(x: UnrestrictedDouble, y: UnrestrictedDouble) = canvas::line_to;
        method quadraticCurveTo(
            cpx: UnrestrictedDouble,
            cpy: UnrestrictedDouble,
            x: UnrestrictedDouble,
            y: UnrestrictedDouble,
        ) = canvas::quadratic_curve_to;
        method bezierCurveTo(
            cp1x: UnrestrictedDouble,
            cp1y: UnrestrictedDouble,
            cp2x: UnrestrictedDouble,
            cp2y: UnrestrictedDouble,
            x: UnrestrictedDouble,
            y: UnrestrictedDouble,
        ) = canvas::bezier_curve_to;
        method arcTo(
            x1: UnrestrictedDouble,
            y1: UnrestrictedDouble,
            x2: UnrestrictedDouble,
            y2: UnrestrictedDouble,
            radius: UnrestrictedDouble,
        ) = canvas::arc_to;
        method rect(x: UnrestrictedDouble, y: UnrestrictedDouble, w: UnrestrictedDouble, h: UnrestrictedDouble) = canvas::rect;
        method roundRect(
            x: UnrestrictedDouble,
            y: UnrestrictedDouble,
            w: UnrestrictedDouble,
            h: UnrestrictedDouble,
            radii?: RoundRectRadii,
        ) = canvas::round_rect;
        method arc(
            x: UnrestrictedDouble,
            y: UnrestrictedDouble,
            radius: UnrestrictedDouble,
            startAngle: UnrestrictedDouble,
            endAngle: UnrestrictedDouble,
            counterclockwise?: bool,
        ) = canvas::arc;
        method ellipse(
            x: UnrestrictedDouble,
            y: UnrestrictedDouble,
            radiusX: UnrestrictedDouble,
            radiusY: UnrestrictedDouble,
            rotation: UnrestrictedDouble,
            startAngle: UnrestrictedDouble,
            endAngle: UnrestrictedDouble,
            counterclockwise?: bool,
        ) = canvas::ellipse;
    }

    // HTML's `ImageBitmap` (Window and Worker, JS-only): immutable decoded
    // RGBA8 pixels ready for `drawImage`, `createPattern`, `createImageBitmap`,
    // and `ImageBitmapRenderingContext.transferFromImageBitmap`.
    #[exposed(Window, Worker)]
    interface ImageBitmap [type = dom::ImageBitmap] {
        attribute width: u32, get = canvas::image_bitmap_width;
        attribute height: u32, get = canvas::image_bitmap_height;
        method close() = canvas::image_bitmap_close;
    }

    // HTML's `ImageBitmapRenderingContext` (Window and Worker, JS-only):
    // lightweight canvas context displaying transferred `ImageBitmap` frames.
    #[exposed(Window, Worker)]
    interface ImageBitmapRenderingContext [type = dom::ImageBitmapRenderingContext] {
        attribute canvas: AnyCanvas, get = canvas::bitmap_renderer_canvas;
        method transferFromImageBitmap(bitmap: NullableImageBitmap) =
            canvas::bitmap_renderer_transfer_from_image_bitmap;
    }

    // WebGL's: what a page draws with OpenGL ES. Both of its versions have these.
    mixin WebGLRenderingContextBase {
        const DEPTH_BUFFER_BIT: u32 = 0x00000100;
        const STENCIL_BUFFER_BIT: u32 = 0x00000400;
        const COLOR_BUFFER_BIT: u32 = 0x00004000;
        const POINTS: u32 = 0x0000;
        const LINES: u32 = 0x0001;
        const LINE_LOOP: u32 = 0x0002;
        const LINE_STRIP: u32 = 0x0003;
        const TRIANGLES: u32 = 0x0004;
        const TRIANGLE_STRIP: u32 = 0x0005;
        const TRIANGLE_FAN: u32 = 0x0006;
        const ZERO: u32 = 0;
        const ONE: u32 = 1;
        const SRC_COLOR: u32 = 0x0300;
        const ONE_MINUS_SRC_COLOR: u32 = 0x0301;
        const SRC_ALPHA: u32 = 0x0302;
        const ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
        const DST_ALPHA: u32 = 0x0304;
        const ONE_MINUS_DST_ALPHA: u32 = 0x0305;
        const DST_COLOR: u32 = 0x0306;
        const ONE_MINUS_DST_COLOR: u32 = 0x0307;
        const SRC_ALPHA_SATURATE: u32 = 0x0308;
        const FUNC_ADD: u32 = 0x8006;
        const BLEND_EQUATION: u32 = 0x8009;
        const BLEND_EQUATION_RGB: u32 = 0x8009;
        const BLEND_EQUATION_ALPHA: u32 = 0x883D;
        const FUNC_SUBTRACT: u32 = 0x800A;
        const FUNC_REVERSE_SUBTRACT: u32 = 0x800B;
        const BLEND_DST_RGB: u32 = 0x80C8;
        const BLEND_SRC_RGB: u32 = 0x80C9;
        const BLEND_DST_ALPHA: u32 = 0x80CA;
        const BLEND_SRC_ALPHA: u32 = 0x80CB;
        const CONSTANT_COLOR: u32 = 0x8001;
        const ONE_MINUS_CONSTANT_COLOR: u32 = 0x8002;
        const CONSTANT_ALPHA: u32 = 0x8003;
        const ONE_MINUS_CONSTANT_ALPHA: u32 = 0x8004;
        const BLEND_COLOR: u32 = 0x8005;
        const ARRAY_BUFFER: u32 = 0x8892;
        const ELEMENT_ARRAY_BUFFER: u32 = 0x8893;
        const ARRAY_BUFFER_BINDING: u32 = 0x8894;
        const ELEMENT_ARRAY_BUFFER_BINDING: u32 = 0x8895;
        const STREAM_DRAW: u32 = 0x88E0;
        const STATIC_DRAW: u32 = 0x88E4;
        const DYNAMIC_DRAW: u32 = 0x88E8;
        const BUFFER_SIZE: u32 = 0x8764;
        const BUFFER_USAGE: u32 = 0x8765;
        const CURRENT_VERTEX_ATTRIB: u32 = 0x8626;
        const FRONT: u32 = 0x0404;
        const BACK: u32 = 0x0405;
        const FRONT_AND_BACK: u32 = 0x0408;
        const CULL_FACE: u32 = 0x0B44;
        const BLEND: u32 = 0x0BE2;
        const DITHER: u32 = 0x0BD0;
        const STENCIL_TEST: u32 = 0x0B90;
        const DEPTH_TEST: u32 = 0x0B71;
        const SCISSOR_TEST: u32 = 0x0C11;
        const POLYGON_OFFSET_FILL: u32 = 0x8037;
        const SAMPLE_ALPHA_TO_COVERAGE: u32 = 0x809E;
        const SAMPLE_COVERAGE: u32 = 0x80A0;
        const NO_ERROR: u32 = 0;
        const INVALID_ENUM: u32 = 0x0500;
        const INVALID_VALUE: u32 = 0x0501;
        const INVALID_OPERATION: u32 = 0x0502;
        const OUT_OF_MEMORY: u32 = 0x0505;
        const CW: u32 = 0x0900;
        const CCW: u32 = 0x0901;
        const LINE_WIDTH: u32 = 0x0B21;
        const ALIASED_POINT_SIZE_RANGE: u32 = 0x846D;
        const ALIASED_LINE_WIDTH_RANGE: u32 = 0x846E;
        const CULL_FACE_MODE: u32 = 0x0B45;
        const FRONT_FACE: u32 = 0x0B46;
        const DEPTH_RANGE: u32 = 0x0B70;
        const DEPTH_WRITEMASK: u32 = 0x0B72;
        const DEPTH_CLEAR_VALUE: u32 = 0x0B73;
        const DEPTH_FUNC: u32 = 0x0B74;
        const STENCIL_CLEAR_VALUE: u32 = 0x0B91;
        const STENCIL_FUNC: u32 = 0x0B92;
        const STENCIL_FAIL: u32 = 0x0B94;
        const STENCIL_PASS_DEPTH_FAIL: u32 = 0x0B95;
        const STENCIL_PASS_DEPTH_PASS: u32 = 0x0B96;
        const STENCIL_REF: u32 = 0x0B97;
        const STENCIL_VALUE_MASK: u32 = 0x0B93;
        const STENCIL_WRITEMASK: u32 = 0x0B98;
        const STENCIL_BACK_FUNC: u32 = 0x8800;
        const STENCIL_BACK_FAIL: u32 = 0x8801;
        const STENCIL_BACK_PASS_DEPTH_FAIL: u32 = 0x8802;
        const STENCIL_BACK_PASS_DEPTH_PASS: u32 = 0x8803;
        const STENCIL_BACK_REF: u32 = 0x8CA3;
        const STENCIL_BACK_VALUE_MASK: u32 = 0x8CA4;
        const STENCIL_BACK_WRITEMASK: u32 = 0x8CA5;
        const VIEWPORT: u32 = 0x0BA2;
        const SCISSOR_BOX: u32 = 0x0C10;
        const COLOR_CLEAR_VALUE: u32 = 0x0C22;
        const COLOR_WRITEMASK: u32 = 0x0C23;
        const UNPACK_ALIGNMENT: u32 = 0x0CF5;
        const PACK_ALIGNMENT: u32 = 0x0D05;
        const MAX_TEXTURE_SIZE: u32 = 0x0D33;
        const MAX_VIEWPORT_DIMS: u32 = 0x0D3A;
        const SUBPIXEL_BITS: u32 = 0x0D50;
        const RED_BITS: u32 = 0x0D52;
        const GREEN_BITS: u32 = 0x0D53;
        const BLUE_BITS: u32 = 0x0D54;
        const ALPHA_BITS: u32 = 0x0D55;
        const DEPTH_BITS: u32 = 0x0D56;
        const STENCIL_BITS: u32 = 0x0D57;
        const POLYGON_OFFSET_UNITS: u32 = 0x2A00;
        const POLYGON_OFFSET_FACTOR: u32 = 0x8038;
        const TEXTURE_BINDING_2D: u32 = 0x8069;
        const SAMPLE_BUFFERS: u32 = 0x80A8;
        const SAMPLES: u32 = 0x80A9;
        const SAMPLE_COVERAGE_VALUE: u32 = 0x80AA;
        const SAMPLE_COVERAGE_INVERT: u32 = 0x80AB;
        const COMPRESSED_TEXTURE_FORMATS: u32 = 0x86A3;
        const DONT_CARE: u32 = 0x1100;
        const FASTEST: u32 = 0x1101;
        const NICEST: u32 = 0x1102;
        const GENERATE_MIPMAP_HINT: u32 = 0x8192;
        const BYTE: u32 = 0x1400;
        const UNSIGNED_BYTE: u32 = 0x1401;
        const SHORT: u32 = 0x1402;
        const UNSIGNED_SHORT: u32 = 0x1403;
        const INT: u32 = 0x1404;
        const UNSIGNED_INT: u32 = 0x1405;
        const FLOAT: u32 = 0x1406;
        const DEPTH_COMPONENT: u32 = 0x1902;
        const ALPHA: u32 = 0x1906;
        const RGB: u32 = 0x1907;
        const RGBA: u32 = 0x1908;
        const LUMINANCE: u32 = 0x1909;
        const LUMINANCE_ALPHA: u32 = 0x190A;
        const UNSIGNED_SHORT_4_4_4_4: u32 = 0x8033;
        const UNSIGNED_SHORT_5_5_5_1: u32 = 0x8034;
        const UNSIGNED_SHORT_5_6_5: u32 = 0x8363;
        const FRAGMENT_SHADER: u32 = 0x8B30;
        const VERTEX_SHADER: u32 = 0x8B31;
        const MAX_VERTEX_ATTRIBS: u32 = 0x8869;
        const MAX_VERTEX_UNIFORM_VECTORS: u32 = 0x8DFB;
        const MAX_VARYING_VECTORS: u32 = 0x8DFC;
        const MAX_COMBINED_TEXTURE_IMAGE_UNITS: u32 = 0x8B4D;
        const MAX_VERTEX_TEXTURE_IMAGE_UNITS: u32 = 0x8B4C;
        const MAX_TEXTURE_IMAGE_UNITS: u32 = 0x8872;
        const MAX_FRAGMENT_UNIFORM_VECTORS: u32 = 0x8DFD;
        const SHADER_TYPE: u32 = 0x8B4F;
        const DELETE_STATUS: u32 = 0x8B80;
        const LINK_STATUS: u32 = 0x8B82;
        const VALIDATE_STATUS: u32 = 0x8B83;
        const ATTACHED_SHADERS: u32 = 0x8B85;
        const ACTIVE_UNIFORMS: u32 = 0x8B86;
        const ACTIVE_ATTRIBUTES: u32 = 0x8B89;
        const SHADING_LANGUAGE_VERSION: u32 = 0x8B8C;
        const CURRENT_PROGRAM: u32 = 0x8B8D;
        const NEVER: u32 = 0x0200;
        const LESS: u32 = 0x0201;
        const EQUAL: u32 = 0x0202;
        const LEQUAL: u32 = 0x0203;
        const GREATER: u32 = 0x0204;
        const NOTEQUAL: u32 = 0x0205;
        const GEQUAL: u32 = 0x0206;
        const ALWAYS: u32 = 0x0207;
        const KEEP: u32 = 0x1E00;
        const REPLACE: u32 = 0x1E01;
        const INCR: u32 = 0x1E02;
        const DECR: u32 = 0x1E03;
        const INVERT: u32 = 0x150A;
        const INCR_WRAP: u32 = 0x8507;
        const DECR_WRAP: u32 = 0x8508;
        const VENDOR: u32 = 0x1F00;
        const RENDERER: u32 = 0x1F01;
        const VERSION: u32 = 0x1F02;
        const NEAREST: u32 = 0x2600;
        const LINEAR: u32 = 0x2601;
        const NEAREST_MIPMAP_NEAREST: u32 = 0x2700;
        const LINEAR_MIPMAP_NEAREST: u32 = 0x2701;
        const NEAREST_MIPMAP_LINEAR: u32 = 0x2702;
        const LINEAR_MIPMAP_LINEAR: u32 = 0x2703;
        const TEXTURE_MAG_FILTER: u32 = 0x2800;
        const TEXTURE_MIN_FILTER: u32 = 0x2801;
        const TEXTURE_WRAP_S: u32 = 0x2802;
        const TEXTURE_WRAP_T: u32 = 0x2803;
        const TEXTURE_2D: u32 = 0x0DE1;
        const TEXTURE: u32 = 0x1702;
        const TEXTURE_CUBE_MAP: u32 = 0x8513;
        const TEXTURE_BINDING_CUBE_MAP: u32 = 0x8514;
        const TEXTURE_CUBE_MAP_POSITIVE_X: u32 = 0x8515;
        const TEXTURE_CUBE_MAP_NEGATIVE_X: u32 = 0x8516;
        const TEXTURE_CUBE_MAP_POSITIVE_Y: u32 = 0x8517;
        const TEXTURE_CUBE_MAP_NEGATIVE_Y: u32 = 0x8518;
        const TEXTURE_CUBE_MAP_POSITIVE_Z: u32 = 0x8519;
        const TEXTURE_CUBE_MAP_NEGATIVE_Z: u32 = 0x851A;
        const MAX_CUBE_MAP_TEXTURE_SIZE: u32 = 0x851C;
        const TEXTURE0: u32 = 0x84C0;
        const TEXTURE1: u32 = 0x84C1;
        const TEXTURE2: u32 = 0x84C2;
        const TEXTURE3: u32 = 0x84C3;
        const TEXTURE4: u32 = 0x84C4;
        const TEXTURE5: u32 = 0x84C5;
        const TEXTURE6: u32 = 0x84C6;
        const TEXTURE7: u32 = 0x84C7;
        const TEXTURE8: u32 = 0x84C8;
        const TEXTURE9: u32 = 0x84C9;
        const TEXTURE10: u32 = 0x84CA;
        const TEXTURE11: u32 = 0x84CB;
        const TEXTURE12: u32 = 0x84CC;
        const TEXTURE13: u32 = 0x84CD;
        const TEXTURE14: u32 = 0x84CE;
        const TEXTURE15: u32 = 0x84CF;
        const TEXTURE16: u32 = 0x84D0;
        const TEXTURE17: u32 = 0x84D1;
        const TEXTURE18: u32 = 0x84D2;
        const TEXTURE19: u32 = 0x84D3;
        const TEXTURE20: u32 = 0x84D4;
        const TEXTURE21: u32 = 0x84D5;
        const TEXTURE22: u32 = 0x84D6;
        const TEXTURE23: u32 = 0x84D7;
        const TEXTURE24: u32 = 0x84D8;
        const TEXTURE25: u32 = 0x84D9;
        const TEXTURE26: u32 = 0x84DA;
        const TEXTURE27: u32 = 0x84DB;
        const TEXTURE28: u32 = 0x84DC;
        const TEXTURE29: u32 = 0x84DD;
        const TEXTURE30: u32 = 0x84DE;
        const TEXTURE31: u32 = 0x84DF;
        const ACTIVE_TEXTURE: u32 = 0x84E0;
        const REPEAT: u32 = 0x2901;
        const CLAMP_TO_EDGE: u32 = 0x812F;
        const MIRRORED_REPEAT: u32 = 0x8370;
        const FLOAT_VEC2: u32 = 0x8B50;
        const FLOAT_VEC3: u32 = 0x8B51;
        const FLOAT_VEC4: u32 = 0x8B52;
        const INT_VEC2: u32 = 0x8B53;
        const INT_VEC3: u32 = 0x8B54;
        const INT_VEC4: u32 = 0x8B55;
        const BOOL: u32 = 0x8B56;
        const BOOL_VEC2: u32 = 0x8B57;
        const BOOL_VEC3: u32 = 0x8B58;
        const BOOL_VEC4: u32 = 0x8B59;
        const FLOAT_MAT2: u32 = 0x8B5A;
        const FLOAT_MAT3: u32 = 0x8B5B;
        const FLOAT_MAT4: u32 = 0x8B5C;
        const SAMPLER_2D: u32 = 0x8B5E;
        const SAMPLER_CUBE: u32 = 0x8B60;
        const VERTEX_ATTRIB_ARRAY_ENABLED: u32 = 0x8622;
        const VERTEX_ATTRIB_ARRAY_SIZE: u32 = 0x8623;
        const VERTEX_ATTRIB_ARRAY_STRIDE: u32 = 0x8624;
        const VERTEX_ATTRIB_ARRAY_TYPE: u32 = 0x8625;
        const VERTEX_ATTRIB_ARRAY_NORMALIZED: u32 = 0x886A;
        const VERTEX_ATTRIB_ARRAY_POINTER: u32 = 0x8645;
        const VERTEX_ATTRIB_ARRAY_BUFFER_BINDING: u32 = 0x889F;
        const IMPLEMENTATION_COLOR_READ_TYPE: u32 = 0x8B9A;
        const IMPLEMENTATION_COLOR_READ_FORMAT: u32 = 0x8B9B;
        const COMPILE_STATUS: u32 = 0x8B81;
        const LOW_FLOAT: u32 = 0x8DF0;
        const MEDIUM_FLOAT: u32 = 0x8DF1;
        const HIGH_FLOAT: u32 = 0x8DF2;
        const LOW_INT: u32 = 0x8DF3;
        const MEDIUM_INT: u32 = 0x8DF4;
        const HIGH_INT: u32 = 0x8DF5;
        const FRAMEBUFFER: u32 = 0x8D40;
        const RENDERBUFFER: u32 = 0x8D41;
        const RGBA4: u32 = 0x8056;
        const RGB5_A1: u32 = 0x8057;
        const RGBA8: u32 = 0x8058;
        const RGB565: u32 = 0x8D62;
        const DEPTH_COMPONENT16: u32 = 0x81A5;
        const STENCIL_INDEX8: u32 = 0x8D48;
        const DEPTH_STENCIL: u32 = 0x84F9;
        const RENDERBUFFER_WIDTH: u32 = 0x8D42;
        const RENDERBUFFER_HEIGHT: u32 = 0x8D43;
        const RENDERBUFFER_INTERNAL_FORMAT: u32 = 0x8D44;
        const RENDERBUFFER_RED_SIZE: u32 = 0x8D50;
        const RENDERBUFFER_GREEN_SIZE: u32 = 0x8D51;
        const RENDERBUFFER_BLUE_SIZE: u32 = 0x8D52;
        const RENDERBUFFER_ALPHA_SIZE: u32 = 0x8D53;
        const RENDERBUFFER_DEPTH_SIZE: u32 = 0x8D54;
        const RENDERBUFFER_STENCIL_SIZE: u32 = 0x8D55;
        const FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE: u32 = 0x8CD0;
        const FRAMEBUFFER_ATTACHMENT_OBJECT_NAME: u32 = 0x8CD1;
        const FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL: u32 = 0x8CD2;
        const FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE: u32 = 0x8CD3;
        const COLOR_ATTACHMENT0: u32 = 0x8CE0;
        const DEPTH_ATTACHMENT: u32 = 0x8D00;
        const STENCIL_ATTACHMENT: u32 = 0x8D20;
        const DEPTH_STENCIL_ATTACHMENT: u32 = 0x821A;
        const NONE: u32 = 0;
        const FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
        const FRAMEBUFFER_INCOMPLETE_ATTACHMENT: u32 = 0x8CD6;
        const FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT: u32 = 0x8CD7;
        const FRAMEBUFFER_INCOMPLETE_DIMENSIONS: u32 = 0x8CD9;
        const FRAMEBUFFER_UNSUPPORTED: u32 = 0x8CDD;
        const FRAMEBUFFER_BINDING: u32 = 0x8CA6;
        const RENDERBUFFER_BINDING: u32 = 0x8CA7;
        const MAX_RENDERBUFFER_SIZE: u32 = 0x84E8;
        const INVALID_FRAMEBUFFER_OPERATION: u32 = 0x0506;
        const UNPACK_FLIP_Y_WEBGL: u32 = 0x9240;
        const UNPACK_PREMULTIPLY_ALPHA_WEBGL: u32 = 0x9241;
        const CONTEXT_LOST_WEBGL: u32 = 0x9242;
        const UNPACK_COLORSPACE_CONVERSION_WEBGL: u32 = 0x9243;
        const BROWSER_DEFAULT_WEBGL: u32 = 0x9244;

        attribute canvas: AnyCanvas, get = webgl::canvas;
        attribute drawingBufferWidth: i32, get = webgl::drawing_buffer_width;
        attribute drawingBufferHeight: i32, get = webgl::drawing_buffer_height;
        attribute drawingBufferColorSpace: DomString,
            get = webgl::drawing_buffer_color_space, set = webgl::set_drawing_buffer_color_space;
        attribute unpackColorSpace: DomString,
            get = webgl::unpack_color_space, set = webgl::set_unpack_color_space;
        method getContextAttributes() -> Nullable<WebGLContextAttributes> = webgl::get_context_attributes;
        method isContextLost() -> bool = webgl::is_context_lost;
        method getSupportedExtensions() -> Nullable<Strings> =
            webgl::extension::supported;
        method getExtension(name: DomString) -> Option<AnyWebGlExtension> = webgl::extension::get;
        method activeTexture(texture: u32) = webgl::active_texture;
        method attachShader(program: WebGLProgram, shader: WebGLShader) = webgl::attach_shader;
        method bindAttribLocation(program: WebGLProgram, index: u32, name: DomString) =
            webgl::bind_attrib_location;
        method bindBuffer(target: u32, buffer: Option<WebGLBuffer>) = webgl::bind_buffer;
        method bindFramebuffer(target: u32, framebuffer: Option<WebGLFramebuffer>) = webgl::framebuffer::bind_framebuffer;
        method bindRenderbuffer(target: u32, renderbuffer: Option<WebGLRenderbuffer>) =
            webgl::framebuffer::bind_renderbuffer;
        method bindTexture(target: u32, texture: Option<WebGLTexture>) = webgl::texture::bind_texture;
        method blendColor(
            red: UnrestrictedFloat,
            green: UnrestrictedFloat,
            blue: UnrestrictedFloat,
            alpha: UnrestrictedFloat,
        ) = webgl::blend_color;
        method blendEquation(mode: u32) = webgl::blend_equation;
        method blendEquationSeparate(modeRGB: u32, modeAlpha: u32) = webgl::blend_equation_separate;
        method blendFunc(sfactor: u32, dfactor: u32) = webgl::blend_func;
        method blendFuncSeparate(srcRGB: u32, dstRGB: u32, srcAlpha: u32, dstAlpha: u32) =
            webgl::blend_func_separate;
        method bufferData(target: u32, data: BufferDataOrSize, usage: u32) = webgl::buffer_data;
        method bufferSubData(target: u32, offset: LongLong, data: AllowSharedBufferSource) = webgl::buffer_sub_data;
        method checkFramebufferStatus(target: u32) -> u32 = webgl::framebuffer::check_framebuffer_status;
        method clear(mask: u32) = webgl::clear;
        method clearColor(
            red: UnrestrictedFloat,
            green: UnrestrictedFloat,
            blue: UnrestrictedFloat,
            alpha: UnrestrictedFloat,
        ) = webgl::clear_color;
        method clearDepth(depth: UnrestrictedFloat) = webgl::clear_depth;
        method clearStencil(s: i32) = webgl::clear_stencil;
        method colorMask(red: bool, green: bool, blue: bool, alpha: bool) = webgl::color_mask;
        method compileShader(shader: WebGLShader) = webgl::compile_shader;
        #[front]
        method compressedTexImage2D(
            target: u32,
            level: i32,
            internalformat: u32,
            width: i32,
            height: i32,
            border: i32,
            data: ViewPart,
        ) = webgl::texture::compressed_tex_image_2d::in_array;
        #[front]
        method compressedTexSubImage2D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            width: i32,
            height: i32,
            format: u32,
            data: ViewPart,
        ) = webgl::texture::compressed_tex_sub_image_2d::in_array;
        method copyTexImage2D(
            target: u32,
            level: i32,
            internalformat: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            border: i32,
        ) = webgl::texture::copy_tex_image_2d;
        method copyTexSubImage2D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
        ) = webgl::texture::copy_tex_sub_image_2d;
        // Null once the context is lost, which their types in WebGL's specification
        // don't say.
        method createBuffer() -> WebGLBuffer = webgl::create_buffer;
        method createFramebuffer() -> WebGLFramebuffer = webgl::framebuffer::create_framebuffer;
        method createProgram() -> WebGLProgram = webgl::create_program;
        method createRenderbuffer() -> WebGLRenderbuffer = webgl::framebuffer::create_renderbuffer;
        method createShader(r#type: u32) -> Option<WebGLShader> = webgl::create_shader;
        method createTexture() -> WebGLTexture = webgl::texture::create_texture;
        method cullFace(mode: u32) = webgl::cull_face;
        method deleteBuffer(buffer: Option<WebGLBuffer>) = webgl::delete_buffer;
        method deleteFramebuffer(framebuffer: Option<WebGLFramebuffer>) = webgl::framebuffer::delete_framebuffer;
        method deleteProgram(program: Option<WebGLProgram>) = webgl::delete_program;
        method deleteRenderbuffer(renderbuffer: Option<WebGLRenderbuffer>) = webgl::framebuffer::delete_renderbuffer;
        method deleteShader(shader: Option<WebGLShader>) = webgl::delete_shader;
        method deleteTexture(texture: Option<WebGLTexture>) = webgl::texture::delete_texture;
        method depthFunc(func: u32) = webgl::depth_func;
        method depthMask(flag: bool) = webgl::depth_mask;
        method depthRange(zNear: UnrestrictedFloat, zFar: UnrestrictedFloat) = webgl::depth_range;
        method detachShader(program: WebGLProgram, shader: WebGLShader) = webgl::detach_shader;
        method disable(cap: u32) = webgl::disable;
        method disableVertexAttribArray(index: u32) = webgl::disable_vertex_attrib_array;
        method drawArrays(mode: u32, first: i32, count: i32) = webgl::draw_arrays;
        method drawElements(mode: u32, count: i32, r#type: u32, offset: LongLong) = webgl::draw_elements;
        method enable(cap: u32) = webgl::enable;
        method enableVertexAttribArray(index: u32) = webgl::enable_vertex_attrib_array;
        // Nobody waits for the GPU: what the page would see of it, it waits for by asking.
        method finish() = webgl::flush;
        method flush() = webgl::flush;
        method framebufferRenderbuffer(
            target: u32,
            attachment: u32,
            renderbuffertarget: u32,
            renderbuffer: Option<WebGLRenderbuffer>,
        ) = webgl::framebuffer::framebuffer_renderbuffer;
        method framebufferTexture2D(
            target: u32,
            attachment: u32,
            textarget: u32,
            texture: Option<WebGLTexture>,
            level: i32,
        ) = webgl::framebuffer::framebuffer_texture_2d;
        method frontFace(mode: u32) = webgl::front_face;
        method generateMipmap(target: u32) = webgl::generate_mipmap;
        method getActiveAttrib(program: WebGLProgram, index: u32) -> Option<WebGLActiveInfo> =
            webgl::get_active_attrib;
        method getActiveUniform(program: WebGLProgram, index: u32) -> Option<WebGLActiveInfo> =
            webgl::get_active_uniform;
        method getAttachedShaders(program: WebGLProgram) -> Nullable<Sequence<WebGLShader>> =
            webgl::get_attached_shaders;
        method getAttribLocation(program: WebGLProgram, name: DomString) -> i32 = webgl::get_attrib_location;
        method getBufferParameter(target: u32, pname: u32) -> WebGlParameter = webgl::get_buffer_parameter;
        method getError() -> u32 = webgl::get_error;
        method getFramebufferAttachmentParameter(
            target: u32,
            attachment: u32,
            pname: u32,
        ) -> WebGlParameter = webgl::framebuffer::get_framebuffer_attachment_parameter;
        method getParameter(pname: u32) -> WebGlParameter = webgl::get_parameter;
        method getProgramInfoLog(program: WebGLProgram) -> Option<DomString> = webgl::get_program_info_log;
        method getProgramParameter(program: WebGLProgram, pname: u32) -> WebGlParameter =
            webgl::get_program_parameter;
        method getRenderbufferParameter(target: u32, pname: u32) -> WebGlParameter =
            webgl::framebuffer::get_renderbuffer_parameter;
        method getShaderInfoLog(shader: WebGLShader) -> Option<DomString> = webgl::get_shader_info_log;
        method getShaderParameter(shader: WebGLShader, pname: u32) -> WebGlParameter = webgl::get_shader_parameter;
        method getShaderPrecisionFormat(
            shadertype: u32,
            precisiontype: u32,
        ) -> Option<WebGLShaderPrecisionFormat> = webgl::get_shader_precision_format;
        method getShaderSource(shader: WebGLShader) -> Option<DomString> = webgl::get_shader_source;
        method getTexParameter(target: u32, pname: u32) -> WebGlParameter = webgl::texture::get_tex_parameter;
        method getUniform(program: WebGLProgram, location: WebGLUniformLocation) -> WebGlParameter =
            webgl::get_uniform;
        method getUniformLocation(program: WebGLProgram, name: DomString) -> Option<WebGLUniformLocation> =
            webgl::get_uniform_location;
        method getVertexAttrib(index: u32, pname: u32) -> WebGlParameter = webgl::get_vertex_attrib;
        method getVertexAttribOffset(index: u32, pname: u32) -> i32 = webgl::get_vertex_attrib_offset;
        method hint(target: u32, mode: u32) = webgl::hint;
        method isBuffer(buffer: Option<WebGLBuffer>) -> bool = webgl::is_buffer;
        method isEnabled(cap: u32) -> bool = webgl::is_enabled;
        method isFramebuffer(framebuffer: Option<WebGLFramebuffer>) -> bool = webgl::framebuffer::is_framebuffer;
        method isProgram(program: Option<WebGLProgram>) -> bool = webgl::is_program;
        method isRenderbuffer(renderbuffer: Option<WebGLRenderbuffer>) -> bool = webgl::framebuffer::is_renderbuffer;
        method isShader(shader: Option<WebGLShader>) -> bool = webgl::is_shader;
        method isTexture(texture: Option<WebGLTexture>) -> bool = webgl::texture::is_texture;
        method lineWidth(width: UnrestrictedFloat) = webgl::line_width;
        method linkProgram(program: WebGLProgram) = webgl::link_program;
        method pixelStorei(pname: u32, param: i32) = webgl::texture::pixel_store_i;
        method polygonOffset(factor: UnrestrictedFloat, units: UnrestrictedFloat) = webgl::polygon_offset;
        method readPixels(
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            format: u32,
            r#type: u32,
            pixels: PixelDestination,
        ) -> ReadInto<6> = webgl::framebuffer::read_pixels;
        method renderbufferStorage(target: u32, internalformat: u32, width: i32, height: i32) =
            webgl::renderbuffer_storage;
        method sampleCoverage(value: UnrestrictedFloat, invert: bool) = webgl::sample_coverage;
        method scissor(x: i32, y: i32, width: i32, height: i32) = webgl::scissor;
        method shaderSource(shader: WebGLShader, source: DomString) = webgl::shader_source;
        method stencilFunc(func: u32, r#ref: i32, mask: u32) = webgl::stencil_func;
        method stencilFuncSeparate(face: u32, func: u32, r#ref: i32, mask: u32) =
            webgl::stencil_func_separate;
        method stencilMask(mask: u32) = webgl::stencil_mask;
        method stencilMaskSeparate(face: u32, mask: u32) = webgl::stencil_mask_separate;
        method stencilOp(fail: u32, zfail: u32, zpass: u32) = webgl::stencil_op;
        method stencilOpSeparate(face: u32, fail: u32, zfail: u32, zpass: u32) =
            webgl::stencil_op_separate;
        #[front]
        method texImage2D(
            target: u32,
            level: i32,
            internalformat: i32,
            width: i32,
            height: i32,
            border: i32,
            format: u32,
            r#type: u32,
            pixels: PixelSource,
        ) = webgl::texture::tex_image_2d::in_array;
        #[front]
        method texImage2D(
            target: u32,
            level: i32,
            internalformat: i32,
            format: u32,
            r#type: u32,
            source: TexImageSource,
        ) = webgl::texture::tex_image_2d_of;
        method texParameterf(target: u32, pname: u32, param: UnrestrictedFloat) = webgl::tex_parameter_f;
        method texParameteri(target: u32, pname: u32, param: i32) = webgl::tex_parameter_i;
        #[front]
        method texSubImage2D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            width: i32,
            height: i32,
            format: u32,
            r#type: u32,
            pixels: PixelSource,
        ) = webgl::texture::tex_sub_image_2d::in_array;
        #[front]
        method texSubImage2D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            format: u32,
            r#type: u32,
            source: TexImageSource,
        ) = webgl::texture::tex_sub_image_2d_of;
        method uniform1f(
            location: Option<WebGLUniformLocation>,
            x: UnrestrictedFloat,
        ) = webgl::uniform_1f;
        method uniform1i(
            location: Option<WebGLUniformLocation>,
            x: i32,
        ) = webgl::uniform_1i;
        method uniform2f(
            location: Option<WebGLUniformLocation>,
            x: UnrestrictedFloat,
            y: UnrestrictedFloat,
        ) = webgl::uniform_2f;
        method uniform2i(
            location: Option<WebGLUniformLocation>,
            x: i32,
            y: i32,
        ) = webgl::uniform_2i;
        method uniform3f(
            location: Option<WebGLUniformLocation>,
            x: UnrestrictedFloat,
            y: UnrestrictedFloat,
            z: UnrestrictedFloat,
        ) = webgl::uniform_3f;
        method uniform3i(
            location: Option<WebGLUniformLocation>,
            x: i32,
            y: i32,
            z: i32,
        ) = webgl::uniform_3i;
        method uniform4f(
            location: Option<WebGLUniformLocation>,
            x: UnrestrictedFloat,
            y: UnrestrictedFloat,
            z: UnrestrictedFloat,
            w: UnrestrictedFloat,
        ) = webgl::uniform_4f;
        method uniform4i(
            location: Option<WebGLUniformLocation>,
            x: i32,
            y: i32,
            z: i32,
            w: i32,
        ) = webgl::uniform_4i;
        method useProgram(program: Option<WebGLProgram>) = webgl::use_program;
        method validateProgram(program: WebGLProgram) = webgl::validate_program;
        method vertexAttrib1f(
            index: u32,
            x: UnrestrictedFloat,
        ) = webgl::vertex_attrib_1f;
        method vertexAttrib1fv(index: u32, values: Float32List) = webgl::vertex_attrib_1fv;
        method vertexAttrib2f(
            index: u32,
            x: UnrestrictedFloat,
            y: UnrestrictedFloat,
        ) = webgl::vertex_attrib_2f;
        method vertexAttrib2fv(index: u32, values: Float32List) = webgl::vertex_attrib_2fv;
        method vertexAttrib3f(
            index: u32,
            x: UnrestrictedFloat,
            y: UnrestrictedFloat,
            z: UnrestrictedFloat,
        ) = webgl::vertex_attrib_3f;
        method vertexAttrib3fv(index: u32, values: Float32List) = webgl::vertex_attrib_3fv;
        method vertexAttrib4f(
            index: u32,
            x: UnrestrictedFloat,
            y: UnrestrictedFloat,
            z: UnrestrictedFloat,
            w: UnrestrictedFloat,
        ) = webgl::vertex_attrib_4f;
        method vertexAttrib4fv(index: u32, values: Float32List) = webgl::vertex_attrib_4fv;
        method vertexAttribPointer(
            index: u32,
            size: i32,
            r#type: u32,
            normalized: bool,
            stride: i32,
            offset: LongLong,
        ) = webgl::vertex_attrib_pointer;
        method viewport(x: i32, y: i32, width: i32, height: i32) = webgl::viewport;
    }

    // WebGL 1's (Window and Worker): of the functions that WebGL 2 has with more arguments,
    // these.
    #[exposed(Window, Worker)]
    interface WebGLRenderingContext [type = dom::WebGlRenderingContext] {
        includes WebGLRenderingContextBase;
        method uniform1fv(location: Option<WebGLUniformLocation>, v: Float32List) = webgl::uniform_1fv;
        method uniform1iv(location: Option<WebGLUniformLocation>, v: Int32List) = webgl::uniform_1iv;
        method uniform2fv(location: Option<WebGLUniformLocation>, v: Float32List) = webgl::uniform_2fv;
        method uniform2iv(location: Option<WebGLUniformLocation>, v: Int32List) = webgl::uniform_2iv;
        method uniform3fv(location: Option<WebGLUniformLocation>, v: Float32List) = webgl::uniform_3fv;
        method uniform3iv(location: Option<WebGLUniformLocation>, v: Int32List) = webgl::uniform_3iv;
        method uniform4fv(location: Option<WebGLUniformLocation>, v: Float32List) = webgl::uniform_4fv;
        method uniform4iv(location: Option<WebGLUniformLocation>, v: Int32List) = webgl::uniform_4iv;
        method uniformMatrix2fv(
            location: Option<WebGLUniformLocation>,
            transpose: bool,
            value: Float32List,
        ) = webgl::uniform_matrix_2fv;
        method uniformMatrix3fv(
            location: Option<WebGLUniformLocation>,
            transpose: bool,
            value: Float32List,
        ) = webgl::uniform_matrix_3fv;
        method uniformMatrix4fv(
            location: Option<WebGLUniformLocation>,
            transpose: bool,
            value: Float32List,
        ) = webgl::uniform_matrix_4fv;
    }

    // WebGL 2's (Window and Worker). Every constant; the functions that there are so far.
    #[exposed(Window, Worker)]
    interface WebGL2RenderingContext [type = dom::WebGlRenderingContext] {
        includes WebGLRenderingContextBase;
        const READ_BUFFER: u32 = 0x0C02;
        const UNPACK_ROW_LENGTH: u32 = 0x0CF2;
        const UNPACK_SKIP_ROWS: u32 = 0x0CF3;
        const UNPACK_SKIP_PIXELS: u32 = 0x0CF4;
        const PACK_ROW_LENGTH: u32 = 0x0D02;
        const PACK_SKIP_ROWS: u32 = 0x0D03;
        const PACK_SKIP_PIXELS: u32 = 0x0D04;
        const COLOR: u32 = 0x1800;
        const DEPTH: u32 = 0x1801;
        const STENCIL: u32 = 0x1802;
        const RED: u32 = 0x1903;
        const RGB8: u32 = 0x8051;
        const RGB10_A2: u32 = 0x8059;
        const TEXTURE_BINDING_3D: u32 = 0x806A;
        const UNPACK_SKIP_IMAGES: u32 = 0x806D;
        const UNPACK_IMAGE_HEIGHT: u32 = 0x806E;
        const TEXTURE_3D: u32 = 0x806F;
        const TEXTURE_WRAP_R: u32 = 0x8072;
        const MAX_3D_TEXTURE_SIZE: u32 = 0x8073;
        const UNSIGNED_INT_2_10_10_10_REV: u32 = 0x8368;
        const MAX_ELEMENTS_VERTICES: u32 = 0x80E8;
        const MAX_ELEMENTS_INDICES: u32 = 0x80E9;
        const TEXTURE_MIN_LOD: u32 = 0x813A;
        const TEXTURE_MAX_LOD: u32 = 0x813B;
        const TEXTURE_BASE_LEVEL: u32 = 0x813C;
        const TEXTURE_MAX_LEVEL: u32 = 0x813D;
        const MIN: u32 = 0x8007;
        const MAX: u32 = 0x8008;
        const DEPTH_COMPONENT24: u32 = 0x81A6;
        const MAX_TEXTURE_LOD_BIAS: u32 = 0x84FD;
        const TEXTURE_COMPARE_MODE: u32 = 0x884C;
        const TEXTURE_COMPARE_FUNC: u32 = 0x884D;
        const CURRENT_QUERY: u32 = 0x8865;
        const QUERY_RESULT: u32 = 0x8866;
        const QUERY_RESULT_AVAILABLE: u32 = 0x8867;
        const STREAM_READ: u32 = 0x88E1;
        const STREAM_COPY: u32 = 0x88E2;
        const STATIC_READ: u32 = 0x88E5;
        const STATIC_COPY: u32 = 0x88E6;
        const DYNAMIC_READ: u32 = 0x88E9;
        const DYNAMIC_COPY: u32 = 0x88EA;
        const MAX_DRAW_BUFFERS: u32 = 0x8824;
        const DRAW_BUFFER0: u32 = 0x8825;
        const DRAW_BUFFER1: u32 = 0x8826;
        const DRAW_BUFFER2: u32 = 0x8827;
        const DRAW_BUFFER3: u32 = 0x8828;
        const DRAW_BUFFER4: u32 = 0x8829;
        const DRAW_BUFFER5: u32 = 0x882A;
        const DRAW_BUFFER6: u32 = 0x882B;
        const DRAW_BUFFER7: u32 = 0x882C;
        const DRAW_BUFFER8: u32 = 0x882D;
        const DRAW_BUFFER9: u32 = 0x882E;
        const DRAW_BUFFER10: u32 = 0x882F;
        const DRAW_BUFFER11: u32 = 0x8830;
        const DRAW_BUFFER12: u32 = 0x8831;
        const DRAW_BUFFER13: u32 = 0x8832;
        const DRAW_BUFFER14: u32 = 0x8833;
        const DRAW_BUFFER15: u32 = 0x8834;
        const MAX_FRAGMENT_UNIFORM_COMPONENTS: u32 = 0x8B49;
        const MAX_VERTEX_UNIFORM_COMPONENTS: u32 = 0x8B4A;
        const SAMPLER_3D: u32 = 0x8B5F;
        const SAMPLER_2D_SHADOW: u32 = 0x8B62;
        const FRAGMENT_SHADER_DERIVATIVE_HINT: u32 = 0x8B8B;
        const PIXEL_PACK_BUFFER: u32 = 0x88EB;
        const PIXEL_UNPACK_BUFFER: u32 = 0x88EC;
        const PIXEL_PACK_BUFFER_BINDING: u32 = 0x88ED;
        const PIXEL_UNPACK_BUFFER_BINDING: u32 = 0x88EF;
        const FLOAT_MAT2x3: u32 = 0x8B65;
        const FLOAT_MAT2x4: u32 = 0x8B66;
        const FLOAT_MAT3x2: u32 = 0x8B67;
        const FLOAT_MAT3x4: u32 = 0x8B68;
        const FLOAT_MAT4x2: u32 = 0x8B69;
        const FLOAT_MAT4x3: u32 = 0x8B6A;
        const SRGB: u32 = 0x8C40;
        const SRGB8: u32 = 0x8C41;
        const SRGB8_ALPHA8: u32 = 0x8C43;
        const COMPARE_REF_TO_TEXTURE: u32 = 0x884E;
        const RGBA32F: u32 = 0x8814;
        const RGB32F: u32 = 0x8815;
        const RGBA16F: u32 = 0x881A;
        const RGB16F: u32 = 0x881B;
        const VERTEX_ATTRIB_ARRAY_INTEGER: u32 = 0x88FD;
        const MAX_ARRAY_TEXTURE_LAYERS: u32 = 0x88FF;
        const MIN_PROGRAM_TEXEL_OFFSET: u32 = 0x8904;
        const MAX_PROGRAM_TEXEL_OFFSET: u32 = 0x8905;
        const MAX_VARYING_COMPONENTS: u32 = 0x8B4B;
        const TEXTURE_2D_ARRAY: u32 = 0x8C1A;
        const TEXTURE_BINDING_2D_ARRAY: u32 = 0x8C1D;
        const R11F_G11F_B10F: u32 = 0x8C3A;
        const UNSIGNED_INT_10F_11F_11F_REV: u32 = 0x8C3B;
        const RGB9_E5: u32 = 0x8C3D;
        const UNSIGNED_INT_5_9_9_9_REV: u32 = 0x8C3E;
        const TRANSFORM_FEEDBACK_BUFFER_MODE: u32 = 0x8C7F;
        const MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS: u32 = 0x8C80;
        const TRANSFORM_FEEDBACK_VARYINGS: u32 = 0x8C83;
        const TRANSFORM_FEEDBACK_BUFFER_START: u32 = 0x8C84;
        const TRANSFORM_FEEDBACK_BUFFER_SIZE: u32 = 0x8C85;
        const TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN: u32 = 0x8C88;
        const RASTERIZER_DISCARD: u32 = 0x8C89;
        const MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS: u32 = 0x8C8A;
        const MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS: u32 = 0x8C8B;
        const INTERLEAVED_ATTRIBS: u32 = 0x8C8C;
        const SEPARATE_ATTRIBS: u32 = 0x8C8D;
        const TRANSFORM_FEEDBACK_BUFFER: u32 = 0x8C8E;
        const TRANSFORM_FEEDBACK_BUFFER_BINDING: u32 = 0x8C8F;
        const RGBA32UI: u32 = 0x8D70;
        const RGB32UI: u32 = 0x8D71;
        const RGBA16UI: u32 = 0x8D76;
        const RGB16UI: u32 = 0x8D77;
        const RGBA8UI: u32 = 0x8D7C;
        const RGB8UI: u32 = 0x8D7D;
        const RGBA32I: u32 = 0x8D82;
        const RGB32I: u32 = 0x8D83;
        const RGBA16I: u32 = 0x8D88;
        const RGB16I: u32 = 0x8D89;
        const RGBA8I: u32 = 0x8D8E;
        const RGB8I: u32 = 0x8D8F;
        const RED_INTEGER: u32 = 0x8D94;
        const RGB_INTEGER: u32 = 0x8D98;
        const RGBA_INTEGER: u32 = 0x8D99;
        const SAMPLER_2D_ARRAY: u32 = 0x8DC1;
        const SAMPLER_2D_ARRAY_SHADOW: u32 = 0x8DC4;
        const SAMPLER_CUBE_SHADOW: u32 = 0x8DC5;
        const UNSIGNED_INT_VEC2: u32 = 0x8DC6;
        const UNSIGNED_INT_VEC3: u32 = 0x8DC7;
        const UNSIGNED_INT_VEC4: u32 = 0x8DC8;
        const INT_SAMPLER_2D: u32 = 0x8DCA;
        const INT_SAMPLER_3D: u32 = 0x8DCB;
        const INT_SAMPLER_CUBE: u32 = 0x8DCC;
        const INT_SAMPLER_2D_ARRAY: u32 = 0x8DCF;
        const UNSIGNED_INT_SAMPLER_2D: u32 = 0x8DD2;
        const UNSIGNED_INT_SAMPLER_3D: u32 = 0x8DD3;
        const UNSIGNED_INT_SAMPLER_CUBE: u32 = 0x8DD4;
        const UNSIGNED_INT_SAMPLER_2D_ARRAY: u32 = 0x8DD7;
        const DEPTH_COMPONENT32F: u32 = 0x8CAC;
        const DEPTH32F_STENCIL8: u32 = 0x8CAD;
        const FLOAT_32_UNSIGNED_INT_24_8_REV: u32 = 0x8DAD;
        const FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING: u32 = 0x8210;
        const FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE: u32 = 0x8211;
        const FRAMEBUFFER_ATTACHMENT_RED_SIZE: u32 = 0x8212;
        const FRAMEBUFFER_ATTACHMENT_GREEN_SIZE: u32 = 0x8213;
        const FRAMEBUFFER_ATTACHMENT_BLUE_SIZE: u32 = 0x8214;
        const FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE: u32 = 0x8215;
        const FRAMEBUFFER_ATTACHMENT_DEPTH_SIZE: u32 = 0x8216;
        const FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE: u32 = 0x8217;
        const FRAMEBUFFER_DEFAULT: u32 = 0x8218;
        const UNSIGNED_INT_24_8: u32 = 0x84FA;
        const DEPTH24_STENCIL8: u32 = 0x88F0;
        const UNSIGNED_NORMALIZED: u32 = 0x8C17;
        const DRAW_FRAMEBUFFER_BINDING: u32 = 0x8CA6;
        const READ_FRAMEBUFFER: u32 = 0x8CA8;
        const DRAW_FRAMEBUFFER: u32 = 0x8CA9;
        const READ_FRAMEBUFFER_BINDING: u32 = 0x8CAA;
        const RENDERBUFFER_SAMPLES: u32 = 0x8CAB;
        const FRAMEBUFFER_ATTACHMENT_TEXTURE_LAYER: u32 = 0x8CD4;
        const MAX_COLOR_ATTACHMENTS: u32 = 0x8CDF;
        const COLOR_ATTACHMENT1: u32 = 0x8CE1;
        const COLOR_ATTACHMENT2: u32 = 0x8CE2;
        const COLOR_ATTACHMENT3: u32 = 0x8CE3;
        const COLOR_ATTACHMENT4: u32 = 0x8CE4;
        const COLOR_ATTACHMENT5: u32 = 0x8CE5;
        const COLOR_ATTACHMENT6: u32 = 0x8CE6;
        const COLOR_ATTACHMENT7: u32 = 0x8CE7;
        const COLOR_ATTACHMENT8: u32 = 0x8CE8;
        const COLOR_ATTACHMENT9: u32 = 0x8CE9;
        const COLOR_ATTACHMENT10: u32 = 0x8CEA;
        const COLOR_ATTACHMENT11: u32 = 0x8CEB;
        const COLOR_ATTACHMENT12: u32 = 0x8CEC;
        const COLOR_ATTACHMENT13: u32 = 0x8CED;
        const COLOR_ATTACHMENT14: u32 = 0x8CEE;
        const COLOR_ATTACHMENT15: u32 = 0x8CEF;
        const FRAMEBUFFER_INCOMPLETE_MULTISAMPLE: u32 = 0x8D56;
        const MAX_SAMPLES: u32 = 0x8D57;
        const HALF_FLOAT: u32 = 0x140B;
        const RG: u32 = 0x8227;
        const RG_INTEGER: u32 = 0x8228;
        const R8: u32 = 0x8229;
        const RG8: u32 = 0x822B;
        const R16F: u32 = 0x822D;
        const R32F: u32 = 0x822E;
        const RG16F: u32 = 0x822F;
        const RG32F: u32 = 0x8230;
        const R8I: u32 = 0x8231;
        const R8UI: u32 = 0x8232;
        const R16I: u32 = 0x8233;
        const R16UI: u32 = 0x8234;
        const R32I: u32 = 0x8235;
        const R32UI: u32 = 0x8236;
        const RG8I: u32 = 0x8237;
        const RG8UI: u32 = 0x8238;
        const RG16I: u32 = 0x8239;
        const RG16UI: u32 = 0x823A;
        const RG32I: u32 = 0x823B;
        const RG32UI: u32 = 0x823C;
        const VERTEX_ARRAY_BINDING: u32 = 0x85B5;
        const R8_SNORM: u32 = 0x8F94;
        const RG8_SNORM: u32 = 0x8F95;
        const RGB8_SNORM: u32 = 0x8F96;
        const RGBA8_SNORM: u32 = 0x8F97;
        const SIGNED_NORMALIZED: u32 = 0x8F9C;
        const COPY_READ_BUFFER: u32 = 0x8F36;
        const COPY_WRITE_BUFFER: u32 = 0x8F37;
        const COPY_READ_BUFFER_BINDING: u32 = 0x8F36;
        const COPY_WRITE_BUFFER_BINDING: u32 = 0x8F37;
        const UNIFORM_BUFFER: u32 = 0x8A11;
        const UNIFORM_BUFFER_BINDING: u32 = 0x8A28;
        const UNIFORM_BUFFER_START: u32 = 0x8A29;
        const UNIFORM_BUFFER_SIZE: u32 = 0x8A2A;
        const MAX_VERTEX_UNIFORM_BLOCKS: u32 = 0x8A2B;
        const MAX_FRAGMENT_UNIFORM_BLOCKS: u32 = 0x8A2D;
        const MAX_COMBINED_UNIFORM_BLOCKS: u32 = 0x8A2E;
        const MAX_UNIFORM_BUFFER_BINDINGS: u32 = 0x8A2F;
        const MAX_UNIFORM_BLOCK_SIZE: u32 = 0x8A30;
        const MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS: u32 = 0x8A31;
        const MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS: u32 = 0x8A33;
        const UNIFORM_BUFFER_OFFSET_ALIGNMENT: u32 = 0x8A34;
        const ACTIVE_UNIFORM_BLOCKS: u32 = 0x8A36;
        const UNIFORM_TYPE: u32 = 0x8A37;
        const UNIFORM_SIZE: u32 = 0x8A38;
        const UNIFORM_BLOCK_INDEX: u32 = 0x8A3A;
        const UNIFORM_OFFSET: u32 = 0x8A3B;
        const UNIFORM_ARRAY_STRIDE: u32 = 0x8A3C;
        const UNIFORM_MATRIX_STRIDE: u32 = 0x8A3D;
        const UNIFORM_IS_ROW_MAJOR: u32 = 0x8A3E;
        const UNIFORM_BLOCK_BINDING: u32 = 0x8A3F;
        const UNIFORM_BLOCK_DATA_SIZE: u32 = 0x8A40;
        const UNIFORM_BLOCK_ACTIVE_UNIFORMS: u32 = 0x8A42;
        const UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES: u32 = 0x8A43;
        const UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER: u32 = 0x8A44;
        const UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER: u32 = 0x8A46;
        const INVALID_INDEX: u32 = 0xFFFFFFFF;
        const MAX_VERTEX_OUTPUT_COMPONENTS: u32 = 0x9122;
        const MAX_FRAGMENT_INPUT_COMPONENTS: u32 = 0x9125;
        const MAX_SERVER_WAIT_TIMEOUT: u32 = 0x9111;
        const OBJECT_TYPE: u32 = 0x9112;
        const SYNC_CONDITION: u32 = 0x9113;
        const SYNC_STATUS: u32 = 0x9114;
        const SYNC_FLAGS: u32 = 0x9115;
        const SYNC_FENCE: u32 = 0x9116;
        const SYNC_GPU_COMMANDS_COMPLETE: u32 = 0x9117;
        const UNSIGNALED: u32 = 0x9118;
        const SIGNALED: u32 = 0x9119;
        const ALREADY_SIGNALED: u32 = 0x911A;
        const TIMEOUT_EXPIRED: u32 = 0x911B;
        const CONDITION_SATISFIED: u32 = 0x911C;
        const WAIT_FAILED: u32 = 0x911D;
        const SYNC_FLUSH_COMMANDS_BIT: u32 = 0x00000001;
        const VERTEX_ATTRIB_ARRAY_DIVISOR: u32 = 0x88FE;
        const ANY_SAMPLES_PASSED: u32 = 0x8C2F;
        const ANY_SAMPLES_PASSED_CONSERVATIVE: u32 = 0x8D6A;
        const SAMPLER_BINDING: u32 = 0x8919;
        const RGB10_A2UI: u32 = 0x906F;
        const INT_2_10_10_10_REV: u32 = 0x8D9F;
        const TRANSFORM_FEEDBACK: u32 = 0x8E22;
        const TRANSFORM_FEEDBACK_PAUSED: u32 = 0x8E23;
        const TRANSFORM_FEEDBACK_ACTIVE: u32 = 0x8E24;
        const TRANSFORM_FEEDBACK_BINDING: u32 = 0x8E25;
        const TEXTURE_IMMUTABLE_FORMAT: u32 = 0x912F;
        const MAX_ELEMENT_INDEX: u32 = 0x8D6B;
        const TEXTURE_IMMUTABLE_LEVELS: u32 = 0x82DF;
        const TIMEOUT_IGNORED: i32 = -1;
        const MAX_CLIENT_WAIT_TIMEOUT_WEBGL: u32 = 0x9247;

        #[front]
        method bufferData(
            target: u32,
            srcData: ViewPart,
            usage: u32,
            srcOffset: LongLong,
            length?: u32,
        ) = webgl::webgl2::buffer_data;
        #[front]
        method bufferSubData(
            target: u32,
            dstByteOffset: LongLong,
            srcData: ViewPart,
            srcOffset: LongLong,
            length?: u32,
        ) = webgl::webgl2::buffer_sub_data;
        method copyBufferSubData(
            readTarget: u32,
            writeTarget: u32,
            readOffset: LongLong,
            writeOffset: LongLong,
            size: LongLong,
        ) = webgl::copy_buffer_sub_data;
        #[front]
        method getBufferSubData(
            target: u32,
            srcByteOffset: LongLong,
            dstData: ViewPart,
            dstOffset?: LongLong,
            length?: u32,
        ) -> ReadInto<2> = webgl::webgl2::get_buffer_sub_data;
        method blitFramebuffer(
            srcX0: i32,
            srcY0: i32,
            srcX1: i32,
            srcY1: i32,
            dstX0: i32,
            dstY0: i32,
            dstX1: i32,
            dstY1: i32,
            mask: u32,
            filter: u32,
        ) = webgl::framebuffer::blit_framebuffer;
        method framebufferTextureLayer(
            target: u32,
            attachment: u32,
            texture: Option<WebGLTexture>,
            level: i32,
            layer: i32,
        ) = webgl::framebuffer::framebuffer_texture_layer;
        method invalidateFramebuffer(target: u32, attachments: Uint32List) =
            webgl::framebuffer::invalidate_framebuffer;
        method invalidateSubFramebuffer(
            target: u32,
            attachments: Uint32List,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
        ) = webgl::framebuffer::invalidate_sub_framebuffer;
        method readBuffer(src: u32) = webgl::framebuffer::read_buffer;
        method getInternalformatParameter(
            target: u32,
            internalformat: u32,
            pname: u32,
        ) -> WebGlParameter = webgl::framebuffer::get_internalformat_parameter;
        method renderbufferStorageMultisample(
            target: u32,
            samples: i32,
            internalformat: u32,
            width: i32,
            height: i32,
        ) = webgl::renderbuffer_storage_multisample;
        method readPixels(
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            format: u32,
            r#type: u32,
            offset: LongLong,
        ) = webgl::framebuffer::read_pixels_to_buffer;
        #[front]
        method readPixels(
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            format: u32,
            r#type: u32,
            dstData: ViewPart,
            dstOffset: LongLong,
        ) -> ReadInto<6> = webgl::framebuffer::read_pixels_from;
        method texImage2D(
            target: u32,
            level: i32,
            internalformat: i32,
            width: i32,
            height: i32,
            border: i32,
            format: u32,
            r#type: u32,
            pboOffset: LongLong,
        ) = webgl::texture::tex_image_2d::in_buffer;
        #[front]
        method texImage2D(
            target: u32,
            level: i32,
            internalformat: i32,
            width: i32,
            height: i32,
            border: i32,
            format: u32,
            r#type: u32,
            source: TexImageSource,
        ) = webgl::texture::tex_image_2d::of_source;
        #[front]
        method texImage2D(
            target: u32,
            level: i32,
            internalformat: i32,
            width: i32,
            height: i32,
            border: i32,
            format: u32,
            r#type: u32,
            srcData: ViewPart,
            srcOffset: LongLong,
        ) = webgl::texture::tex_image_2d::in_array_from;
        method texSubImage2D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            width: i32,
            height: i32,
            format: u32,
            r#type: u32,
            pboOffset: LongLong,
        ) = webgl::texture::tex_sub_image_2d::in_buffer;
        #[front]
        method texSubImage2D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            width: i32,
            height: i32,
            format: u32,
            r#type: u32,
            source: TexImageSource,
        ) = webgl::texture::tex_sub_image_2d::of_source;
        #[front]
        method texSubImage2D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            width: i32,
            height: i32,
            format: u32,
            r#type: u32,
            srcData: ViewPart,
            srcOffset: LongLong,
        ) = webgl::texture::tex_sub_image_2d::in_array_from;
        method texImage3D(
            target: u32,
            level: i32,
            internalformat: i32,
            width: i32,
            height: i32,
            depth: i32,
            border: i32,
            format: u32,
            r#type: u32,
            pboOffset: LongLong,
        ) = webgl::texture::tex_image_3d::in_buffer;
        #[front]
        method texImage3D(
            target: u32,
            level: i32,
            internalformat: i32,
            width: i32,
            height: i32,
            depth: i32,
            border: i32,
            format: u32,
            r#type: u32,
            source: TexImageSource,
        ) = webgl::texture::tex_image_3d::of_source;
        #[front]
        method texImage3D(
            target: u32,
            level: i32,
            internalformat: i32,
            width: i32,
            height: i32,
            depth: i32,
            border: i32,
            format: u32,
            r#type: u32,
            srcData: PixelSource,
        ) = webgl::texture::tex_image_3d::in_array;
        #[front]
        method texImage3D(
            target: u32,
            level: i32,
            internalformat: i32,
            width: i32,
            height: i32,
            depth: i32,
            border: i32,
            format: u32,
            r#type: u32,
            srcData: ViewPart,
            srcOffset: LongLong,
        ) = webgl::texture::tex_image_3d::in_array_from;
        method texSubImage3D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            zoffset: i32,
            width: i32,
            height: i32,
            depth: i32,
            format: u32,
            r#type: u32,
            pboOffset: LongLong,
        ) = webgl::texture::tex_sub_image_3d::in_buffer;
        #[front]
        method texSubImage3D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            zoffset: i32,
            width: i32,
            height: i32,
            depth: i32,
            format: u32,
            r#type: u32,
            source: TexImageSource,
        ) = webgl::texture::tex_sub_image_3d::of_source;
        #[front]
        method texSubImage3D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            zoffset: i32,
            width: i32,
            height: i32,
            depth: i32,
            format: u32,
            r#type: u32,
            srcData: PixelSource,
        ) = webgl::texture::tex_sub_image_3d::in_array;
        #[front]
        method texSubImage3D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            zoffset: i32,
            width: i32,
            height: i32,
            depth: i32,
            format: u32,
            r#type: u32,
            srcData: ViewPart,
            srcOffset: LongLong,
        ) = webgl::texture::tex_sub_image_3d::in_array_from;
        method copyTexSubImage3D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            zoffset: i32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
        ) = webgl::texture::copy_tex_sub_image_3d;
        method compressedTexImage2D(
            target: u32,
            level: i32,
            internalformat: u32,
            width: i32,
            height: i32,
            border: i32,
            imageSize: i32,
            offset: LongLong,
        ) = webgl::texture::compressed_tex_image_2d::in_buffer;
        #[front]
        method compressedTexImage2D(
            target: u32,
            level: i32,
            internalformat: u32,
            width: i32,
            height: i32,
            border: i32,
            srcData: ViewPart,
            srcOffset: u32,
            srcLengthOverride?: u32,
        ) = webgl::texture::compressed_tex_image_2d::in_array_from;
        method compressedTexSubImage2D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            width: i32,
            height: i32,
            format: u32,
            imageSize: i32,
            offset: LongLong,
        ) = webgl::texture::compressed_tex_sub_image_2d::in_buffer;
        #[front]
        method compressedTexSubImage2D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            width: i32,
            height: i32,
            format: u32,
            srcData: ViewPart,
            srcOffset: u32,
            srcLengthOverride?: u32,
        ) = webgl::texture::compressed_tex_sub_image_2d::in_array_from;
        method compressedTexImage3D(
            target: u32,
            level: i32,
            internalformat: u32,
            width: i32,
            height: i32,
            depth: i32,
            border: i32,
            imageSize: i32,
            offset: LongLong,
        ) = webgl::texture::compressed_tex_image_3d::in_buffer;
        #[front]
        method compressedTexImage3D(
            target: u32,
            level: i32,
            internalformat: u32,
            width: i32,
            height: i32,
            depth: i32,
            border: i32,
            srcData: ViewPart,
        ) = webgl::texture::compressed_tex_image_3d::in_array;
        #[front]
        method compressedTexImage3D(
            target: u32,
            level: i32,
            internalformat: u32,
            width: i32,
            height: i32,
            depth: i32,
            border: i32,
            srcData: ViewPart,
            srcOffset: u32,
            srcLengthOverride?: u32,
        ) = webgl::texture::compressed_tex_image_3d::in_array_from;
        method compressedTexSubImage3D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            zoffset: i32,
            width: i32,
            height: i32,
            depth: i32,
            format: u32,
            imageSize: i32,
            offset: LongLong,
        ) = webgl::texture::compressed_tex_sub_image_3d::in_buffer;
        #[front]
        method compressedTexSubImage3D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            zoffset: i32,
            width: i32,
            height: i32,
            depth: i32,
            format: u32,
            srcData: ViewPart,
        ) = webgl::texture::compressed_tex_sub_image_3d::in_array;
        #[front]
        method compressedTexSubImage3D(
            target: u32,
            level: i32,
            xoffset: i32,
            yoffset: i32,
            zoffset: i32,
            width: i32,
            height: i32,
            depth: i32,
            format: u32,
            srcData: ViewPart,
            srcOffset: u32,
            srcLengthOverride?: u32,
        ) = webgl::texture::compressed_tex_sub_image_3d::in_array_from;
        method texStorage2D(
            target: u32,
            levels: i32,
            internalformat: u32,
            width: i32,
            height: i32,
        ) = webgl::tex_storage_2d;
        method texStorage3D(
            target: u32,
            levels: i32,
            internalformat: u32,
            width: i32,
            height: i32,
            depth: i32,
        ) = webgl::tex_storage_3d;
        method createQuery() -> WebGLQuery = webgl::awaited::create_query;
        method deleteQuery(query: Option<WebGLQuery>) = webgl::awaited::delete_query;
        method isQuery(query: Option<WebGLQuery>) -> bool = webgl::awaited::is_query;
        method beginQuery(target: u32, query: WebGLQuery) = webgl::awaited::begin_query;
        method endQuery(target: u32) = webgl::awaited::end_query;
        method getQuery(target: u32, pname: u32) -> WebGlParameter = webgl::awaited::get_query;
        method getQueryParameter(query: WebGLQuery, pname: u32) -> WebGlParameter =
            webgl::awaited::get_query_parameter;
        method createSampler() -> WebGLSampler = webgl::texture::create_sampler;
        method deleteSampler(sampler: Option<WebGLSampler>) = webgl::texture::delete_sampler;
        method isSampler(sampler: Option<WebGLSampler>) -> bool = webgl::texture::is_sampler;
        method bindSampler(unit: u32, sampler: Option<WebGLSampler>) = webgl::texture::bind_sampler;
        method samplerParameteri(sampler: WebGLSampler, pname: u32, param: i32) =
            webgl::texture::sampler_parameter_i;
        method samplerParameterf(sampler: WebGLSampler, pname: u32, param: UnrestrictedFloat) =
            webgl::texture::sampler_parameter_f;
        method getSamplerParameter(sampler: WebGLSampler, pname: u32) -> WebGlParameter =
            webgl::texture::get_sampler_parameter;
        method fenceSync(condition: u32, flags: u32) -> Option<WebGLSync> =
            webgl::awaited::fence_sync;
        method isSync(sync: Option<WebGLSync>) -> bool = webgl::awaited::is_sync;
        method deleteSync(sync: Option<WebGLSync>) = webgl::awaited::delete_sync;
        method clientWaitSync(sync: WebGLSync, flags: u32, timeout: LongLong) -> u32 =
            webgl::awaited::client_wait_sync;
        method waitSync(sync: WebGLSync, flags: u32, timeout: LongLong) =
            webgl::awaited::wait_sync;
        method getSyncParameter(sync: WebGLSync, pname: u32) -> WebGlParameter =
            webgl::awaited::get_sync_parameter;
        method createTransformFeedback() -> WebGLTransformFeedback =
            webgl::feedback::create_transform_feedback;
        method deleteTransformFeedback(feedback: Option<WebGLTransformFeedback>) =
            webgl::feedback::delete_transform_feedback;
        method isTransformFeedback(feedback: Option<WebGLTransformFeedback>) -> bool =
            webgl::feedback::is_transform_feedback;
        method bindTransformFeedback(target: u32, feedback: Option<WebGLTransformFeedback>) =
            webgl::feedback::bind_transform_feedback;
        method beginTransformFeedback(primitiveMode: u32) =
            webgl::feedback::begin_transform_feedback;
        method endTransformFeedback() = webgl::end_transform_feedback;
        method transformFeedbackVaryings(
            program: WebGLProgram,
            varyings: StringSequence,
            bufferMode: u32,
        ) = webgl::feedback::transform_feedback_varyings;
        method getTransformFeedbackVarying(
            program: WebGLProgram,
            index: u32,
        ) -> Option<WebGLActiveInfo> = webgl::feedback::get_transform_feedback_varying;
        method pauseTransformFeedback() = webgl::pause_transform_feedback;
        method resumeTransformFeedback() = webgl::feedback::resume_transform_feedback;
        method bindBufferBase(target: u32, index: u32, buffer: Option<WebGLBuffer>) =
            webgl::webgl2::bind_buffer_base;
        method bindBufferRange(
            target: u32,
            index: u32,
            buffer: Option<WebGLBuffer>,
            offset: LongLong,
            size: LongLong,
        ) = webgl::webgl2::bind_buffer_range;
        method getIndexedParameter(target: u32, index: u32) -> WebGlParameter =
            webgl::webgl2::get_indexed_parameter;
        method getUniformIndices(program: WebGLProgram, uniformNames: StringSequence) -> Nullable<Doubles> =
            webgl::webgl2::get_uniform_indices;
        method getActiveUniforms(
            program: WebGLProgram,
            uniformIndices: Uint32List,
            pname: u32,
        ) -> WebGlParameter = webgl::webgl2::get_active_uniforms;
        method getUniformBlockIndex(program: WebGLProgram, uniformBlockName: DomString) -> u32 =
            webgl::webgl2::get_uniform_block_index;
        method getActiveUniformBlockParameter(
            program: WebGLProgram,
            uniformBlockIndex: u32,
            pname: u32,
        ) -> WebGlParameter = webgl::webgl2::get_active_uniform_block_parameter;
        method getActiveUniformBlockName(
            program: WebGLProgram,
            uniformBlockIndex: u32,
        ) -> Option<DomString> = webgl::webgl2::get_active_uniform_block_name;
        method uniformBlockBinding(
            program: WebGLProgram,
            uniformBlockIndex: u32,
            uniformBlockBinding: u32,
        ) = webgl::webgl2::uniform_block_binding;
        method getFragDataLocation(program: WebGLProgram, name: DomString) -> i32 =
            webgl::webgl2::get_frag_data_location;
        method uniform1ui(location: Option<WebGLUniformLocation>, x: u32) = webgl::uniform_1ui;
        method uniform2ui(location: Option<WebGLUniformLocation>, x: u32, y: u32) =
            webgl::uniform_2ui;
        method uniform3ui(location: Option<WebGLUniformLocation>, x: u32, y: u32, z: u32) =
            webgl::uniform_3ui;
        method uniform4ui(location: Option<WebGLUniformLocation>, x: u32, y: u32, z: u32, w: u32) =
            webgl::uniform_4ui;
        #[front]
        method uniform1fv(
            location: Option<WebGLUniformLocation>,
            v: Float32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_1fv;
        #[front]
        method uniform2fv(
            location: Option<WebGLUniformLocation>,
            v: Float32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_2fv;
        #[front]
        method uniform3fv(
            location: Option<WebGLUniformLocation>,
            v: Float32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_3fv;
        #[front]
        method uniform4fv(
            location: Option<WebGLUniformLocation>,
            v: Float32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_4fv;
        #[front]
        method uniform1iv(
            location: Option<WebGLUniformLocation>,
            v: Int32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_1iv;
        #[front]
        method uniform2iv(
            location: Option<WebGLUniformLocation>,
            v: Int32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_2iv;
        #[front]
        method uniform3iv(
            location: Option<WebGLUniformLocation>,
            v: Int32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_3iv;
        #[front]
        method uniform4iv(
            location: Option<WebGLUniformLocation>,
            v: Int32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_4iv;
        #[front]
        method uniform1uiv(
            location: Option<WebGLUniformLocation>,
            v: Uint32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_1uiv;
        #[front]
        method uniform2uiv(
            location: Option<WebGLUniformLocation>,
            v: Uint32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_2uiv;
        #[front]
        method uniform3uiv(
            location: Option<WebGLUniformLocation>,
            v: Uint32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_3uiv;
        #[front]
        method uniform4uiv(
            location: Option<WebGLUniformLocation>,
            v: Uint32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_4uiv;
        #[front]
        method uniformMatrix2fv(
            location: Option<WebGLUniformLocation>,
            transpose: bool,
            value: Float32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_matrix_2fv;
        #[front]
        method uniformMatrix3fv(
            location: Option<WebGLUniformLocation>,
            transpose: bool,
            value: Float32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_matrix_3fv;
        #[front]
        method uniformMatrix4fv(
            location: Option<WebGLUniformLocation>,
            transpose: bool,
            value: Float32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_matrix_4fv;
        #[front]
        method uniformMatrix2x3fv(
            location: Option<WebGLUniformLocation>,
            transpose: bool,
            value: Float32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_matrix_2x3fv;
        #[front]
        method uniformMatrix3x2fv(
            location: Option<WebGLUniformLocation>,
            transpose: bool,
            value: Float32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_matrix_3x2fv;
        #[front]
        method uniformMatrix2x4fv(
            location: Option<WebGLUniformLocation>,
            transpose: bool,
            value: Float32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_matrix_2x4fv;
        #[front]
        method uniformMatrix4x2fv(
            location: Option<WebGLUniformLocation>,
            transpose: bool,
            value: Float32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_matrix_4x2fv;
        #[front]
        method uniformMatrix3x4fv(
            location: Option<WebGLUniformLocation>,
            transpose: bool,
            value: Float32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_matrix_3x4fv;
        #[front]
        method uniformMatrix4x3fv(
            location: Option<WebGLUniformLocation>,
            transpose: bool,
            value: Float32ListPart,
            srcOffset?: u32,
            srcLength?: u32,
        ) = webgl::webgl2::uniform_matrix_4x3fv;
        method vertexAttribI4i(index: u32, x: i32, y: i32, z: i32, w: i32) =
            webgl::vertex_attrib_i4i;
        method vertexAttribI4iv(index: u32, values: Int32List) = webgl::webgl2::vertex_attrib_i4iv;
        method vertexAttribI4ui(index: u32, x: u32, y: u32, z: u32, w: u32) =
            webgl::vertex_attrib_i4ui;
        method vertexAttribI4uiv(index: u32, values: Uint32List) =
            webgl::webgl2::vertex_attrib_i4uiv;
        method vertexAttribIPointer(
            index: u32,
            size: i32,
            r#type: u32,
            stride: i32,
            offset: LongLong,
        ) = webgl::webgl2::vertex_attrib_i_pointer;
        method vertexAttribDivisor(index: u32, divisor: u32) = webgl::vertex_attrib_divisor;
        method drawArraysInstanced(mode: u32, first: i32, count: i32, instanceCount: i32) =
            webgl::extension::draw_arrays_instanced;
        method drawElementsInstanced(
            mode: u32,
            count: i32,
            r#type: u32,
            offset: LongLong,
            instanceCount: i32,
        ) = webgl::extension::draw_elements_instanced;
        method drawRangeElements(
            mode: u32,
            start: u32,
            end: u32,
            count: i32,
            r#type: u32,
            offset: LongLong,
        ) = webgl::webgl2::draw_range_elements;
        method drawBuffers(buffers: Uint32List) = webgl::extension::draw_buffers;
        #[front]
        method clearBufferfv(
            buffer: u32,
            drawbuffer: i32,
            values: Float32ListPart,
            srcOffset?: u32,
        ) = webgl::framebuffer::clear_buffer_fv;
        #[front]
        method clearBufferiv(
            buffer: u32,
            drawbuffer: i32,
            values: Int32ListPart,
            srcOffset?: u32,
        ) = webgl::framebuffer::clear_buffer_iv;
        #[front]
        method clearBufferuiv(
            buffer: u32,
            drawbuffer: i32,
            values: Uint32ListPart,
            srcOffset?: u32,
        ) = webgl::framebuffer::clear_buffer_uiv;
        method clearBufferfi(buffer: u32, drawbuffer: i32, depth: UnrestrictedFloat, stencil: i32) =
            webgl::clear_buffer_fi;
        method createVertexArray() -> WebGLVertexArrayObject =
            webgl::extension::create_vertex_array;
        method deleteVertexArray(vertexArray: Option<WebGLVertexArrayObject>) =
            webgl::extension::delete_vertex_array;
        method isVertexArray(vertexArray: Option<WebGLVertexArrayObject>) -> bool =
            webgl::extension::is_vertex_array;
        method bindVertexArray(array: Option<WebGLVertexArrayObject>) =
            webgl::extension::bind_vertex_array;
    }

    // `powerPreference`: its enumeration's value.
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary WebGLContextAttributes {
        alpha: bool = true,
        antialias: bool = true,
        depth: bool = true,
        desynchronized: bool = false,
        failIfMajorPerformanceCaveat: bool = false,
        powerPreference: String = String::from("default"),
        premultipliedAlpha: bool = true,
        preserveDrawingBuffer: bool = false,
        stencil: bool = false,
    }

    #[exposed(Window, Worker)]
    interface WebGLContextEvent : Event [type = WebGlContextEventObject] {
        #[front]
        constructor(r#type: DomString, eventInit?: WebGLContextEventInit) = webgl::construct_context_event;
        attribute statusMessage: DomString, get = webgl::status_message;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary WebGLContextEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        statusMessage: String = String::new(),
    }

    // What a WebGL context makes: an interface each, of the one type.
    #[exposed(Window, Worker)]
    interface WebGLObject [type = dom::WebGlObject] {}

    #[exposed(Window, Worker)]
    interface WebGLBuffer : WebGLObject [type = WebGlBufferObject] {}

    #[exposed(Window, Worker)]
    interface WebGLFramebuffer : WebGLObject [type = WebGlFramebufferObject] {}

    #[exposed(Window, Worker)]
    interface WebGLProgram : WebGLObject [type = WebGlProgramObject] {}

    #[exposed(Window, Worker)]
    interface WebGLQuery : WebGLObject [type = WebGlQueryObject] {}

    #[exposed(Window, Worker)]
    interface WebGLRenderbuffer : WebGLObject [type = WebGlRenderbufferObject] {}

    #[exposed(Window, Worker)]
    interface WebGLSampler : WebGLObject [type = WebGlSamplerObject] {}

    #[exposed(Window, Worker)]
    interface WebGLShader : WebGLObject [type = WebGlShaderObject] {}

    #[exposed(Window, Worker)]
    interface WebGLSync : WebGLObject [type = WebGlSyncObject] {}

    #[exposed(Window, Worker)]
    interface WebGLTexture : WebGLObject [type = WebGlTextureObject] {}

    #[exposed(Window, Worker)]
    interface WebGLTransformFeedback : WebGLObject [type = WebGlTransformFeedbackObject] {}

    #[exposed(Window, Worker)]
    interface WebGLVertexArrayObject : WebGLObject [type = WebGlVertexArrayObject] {}

    #[exposed(Window, Worker)]
    interface WebGLActiveInfo [type = dom::WebGlActiveInfo] {
        attribute size: i32, get = webgl::active_info::size;
        attribute r#type: u32, get = webgl::active_info::kind;
        attribute name: DomString, get = webgl::active_info::name;
    }

    #[exposed(Window, Worker)]
    interface WebGLShaderPrecisionFormat [type = dom::WebGlShaderPrecisionFormat] {
        attribute rangeMin: i32, get = webgl::shader_precision::range_min;
        attribute rangeMax: i32, get = webgl::shader_precision::range_max;
        attribute precision: i32, get = webgl::shader_precision::precision;
    }

    #[exposed(Window, Worker)]
    interface WebGLUniformLocation [type = dom::WebGlUniformLocation] {}

    // What a page has by `getExtension`: an interface each, with the name of the extension,
    // of the one type.
    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface ANGLE_instanced_arrays [type = dom::WebGlExtension] {
        const VERTEX_ATTRIB_ARRAY_DIVISOR_ANGLE: u32 = 0x88FE;

        method drawArraysInstancedANGLE(mode: u32, first: i32, count: i32, primcount: i32) =
            webgl::extension::draw_arrays_instanced;
        method drawElementsInstancedANGLE(mode: u32, count: i32, r#type: u32, offset: LongLong, primcount: i32) =
            webgl::extension::draw_elements_instanced;
        method vertexAttribDivisorANGLE(index: u32, divisor: u32) = webgl::vertex_attrib_divisor;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface EXT_blend_minmax [type = dom::WebGlExtension] {
        const MIN_EXT: u32 = 0x8007;
        const MAX_EXT: u32 = 0x8008;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface EXT_clip_control [type = dom::WebGlExtension] {
        const LOWER_LEFT_EXT: u32 = 0x8CA1;
        const UPPER_LEFT_EXT: u32 = 0x8CA2;
        const NEGATIVE_ONE_TO_ONE_EXT: u32 = 0x935E;
        const ZERO_TO_ONE_EXT: u32 = 0x935F;
        const CLIP_ORIGIN_EXT: u32 = 0x935C;
        const CLIP_DEPTH_MODE_EXT: u32 = 0x935D;

        method clipControlEXT(origin: u32, depth: u32) = webgl::clip_control;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface EXT_color_buffer_float [type = dom::WebGlExtension] {}

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface EXT_color_buffer_half_float [type = dom::WebGlExtension] {
        const RGBA16F_EXT: u32 = 0x881A;
        const RGB16F_EXT: u32 = 0x881B;
        const FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE_EXT: u32 = 0x8211;
        const UNSIGNED_NORMALIZED_EXT: u32 = 0x8C17;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface EXT_conservative_depth [type = dom::WebGlExtension] {}

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface EXT_depth_clamp [type = dom::WebGlExtension] {
        const DEPTH_CLAMP_EXT: u32 = 0x864F;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface EXT_float_blend [type = dom::WebGlExtension] {}

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface EXT_frag_depth [type = dom::WebGlExtension] {}

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface EXT_polygon_offset_clamp [type = dom::WebGlExtension] {
        const POLYGON_OFFSET_CLAMP_EXT: u32 = 0x8E1B;

        method polygonOffsetClampEXT(factor: UnrestrictedFloat, units: UnrestrictedFloat, clamp: UnrestrictedFloat) =
            webgl::polygon_offset_clamp;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface EXT_render_snorm [type = dom::WebGlExtension] {}

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface EXT_shader_texture_lod [type = dom::WebGlExtension] {}

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface EXT_texture_compression_bptc [type = dom::WebGlExtension] {
        const COMPRESSED_RGBA_BPTC_UNORM_EXT: u32 = 0x8E8C;
        const COMPRESSED_SRGB_ALPHA_BPTC_UNORM_EXT: u32 = 0x8E8D;
        const COMPRESSED_RGB_BPTC_SIGNED_FLOAT_EXT: u32 = 0x8E8E;
        const COMPRESSED_RGB_BPTC_UNSIGNED_FLOAT_EXT: u32 = 0x8E8F;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface EXT_texture_compression_rgtc [type = dom::WebGlExtension] {
        const COMPRESSED_RED_RGTC1_EXT: u32 = 0x8DBB;
        const COMPRESSED_SIGNED_RED_RGTC1_EXT: u32 = 0x8DBC;
        const COMPRESSED_RED_GREEN_RGTC2_EXT: u32 = 0x8DBD;
        const COMPRESSED_SIGNED_RED_GREEN_RGTC2_EXT: u32 = 0x8DBE;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface EXT_texture_filter_anisotropic [type = dom::WebGlExtension] {
        const TEXTURE_MAX_ANISOTROPY_EXT: u32 = 0x84FE;
        const MAX_TEXTURE_MAX_ANISOTROPY_EXT: u32 = 0x84FF;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface EXT_texture_mirror_clamp_to_edge [type = dom::WebGlExtension] {
        const MIRROR_CLAMP_TO_EDGE_EXT: u32 = 0x8743;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface EXT_texture_norm16 [type = dom::WebGlExtension] {
        const R16_EXT: u32 = 0x822A;
        const RG16_EXT: u32 = 0x822C;
        const RGB16_EXT: u32 = 0x8054;
        const RGBA16_EXT: u32 = 0x805B;
        const R16_SNORM_EXT: u32 = 0x8F98;
        const RG16_SNORM_EXT: u32 = 0x8F99;
        const RGB16_SNORM_EXT: u32 = 0x8F9A;
        const RGBA16_SNORM_EXT: u32 = 0x8F9B;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface EXT_sRGB [type = dom::WebGlExtension] {
        const SRGB_EXT: u32 = 0x8C40;
        const SRGB_ALPHA_EXT: u32 = 0x8C42;
        const SRGB8_ALPHA8_EXT: u32 = 0x8C43;
        const FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING_EXT: u32 = 0x8210;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface KHR_parallel_shader_compile [type = dom::WebGlExtension] {
        const COMPLETION_STATUS_KHR: u32 = 0x91B1;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface NV_shader_noperspective_interpolation [type = dom::WebGlExtension] {}

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface OES_draw_buffers_indexed [type = dom::WebGlExtension] {
        method enableiOES(target: u32, index: u32) = webgl::enable_indexed;
        method disableiOES(target: u32, index: u32) = webgl::disable_indexed;
        method blendEquationiOES(buf: u32, mode: u32) = webgl::blend_equation_indexed;
        method blendEquationSeparateiOES(buf: u32, modeRGB: u32, modeAlpha: u32) =
            webgl::blend_equation_separate_indexed;
        method blendFunciOES(buf: u32, src: u32, dst: u32) = webgl::blend_func_indexed;
        method blendFuncSeparateiOES(buf: u32, srcRGB: u32, dstRGB: u32, srcAlpha: u32, dstAlpha: u32) =
            webgl::blend_func_separate_indexed;
        method colorMaskiOES(buf: u32, r: bool, g: bool, b: bool, a: bool) =
            webgl::extension::indexed_color_mask;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface OES_element_index_uint [type = dom::WebGlExtension] {}

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface OES_fbo_render_mipmap [type = dom::WebGlExtension] {}

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface OES_sample_variables [type = dom::WebGlExtension] {}

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface OES_shader_multisample_interpolation [type = dom::WebGlExtension] {
        const MIN_FRAGMENT_INTERPOLATION_OFFSET_OES: u32 = 0x8E5B;
        const MAX_FRAGMENT_INTERPOLATION_OFFSET_OES: u32 = 0x8E5C;
        const FRAGMENT_INTERPOLATION_OFFSET_BITS_OES: u32 = 0x8E5D;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface OES_standard_derivatives [type = dom::WebGlExtension] {
        const FRAGMENT_SHADER_DERIVATIVE_HINT_OES: u32 = 0x8B8B;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface OES_texture_float [type = dom::WebGlExtension] {}

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface OES_texture_float_linear [type = dom::WebGlExtension] {}

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface OES_texture_half_float [type = dom::WebGlExtension] {
        const HALF_FLOAT_OES: u32 = 0x8D61;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface OES_texture_half_float_linear [type = dom::WebGlExtension] {}

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface OES_vertex_array_object [type = dom::WebGlExtension] {
        const VERTEX_ARRAY_BINDING_OES: u32 = 0x85B5;

        // Null once the context is lost, as of the context's own members.
        method createVertexArrayOES() -> WebGLVertexArrayObjectOES = webgl::extension::create_vertex_array;
        method deleteVertexArrayOES(arrayObject?: Option<WebGLVertexArrayObjectOES>) =
            webgl::extension::delete_vertex_array;
        method isVertexArrayOES(arrayObject?: Option<WebGLVertexArrayObjectOES>) -> bool =
            webgl::extension::is_vertex_array;
        method bindVertexArrayOES(arrayObject?: Option<WebGLVertexArrayObjectOES>) =
            webgl::extension::bind_vertex_array;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WebGLVertexArrayObjectOES : WebGLObject [type = WebGlVertexArrayObjectOes] {}

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_blend_func_extended [type = dom::WebGlExtension] {
        const SRC1_COLOR_WEBGL: u32 = 0x88F9;
        const SRC1_ALPHA_WEBGL: u32 = 0x8589;
        const ONE_MINUS_SRC1_COLOR_WEBGL: u32 = 0x88FA;
        const ONE_MINUS_SRC1_ALPHA_WEBGL: u32 = 0x88FB;
        const MAX_DUAL_SOURCE_DRAW_BUFFERS_WEBGL: u32 = 0x88FC;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_clip_cull_distance [type = dom::WebGlExtension] {
        const MAX_CLIP_DISTANCES_WEBGL: u32 = 0x0D32;
        const MAX_CULL_DISTANCES_WEBGL: u32 = 0x82F9;
        const MAX_COMBINED_CLIP_AND_CULL_DISTANCES_WEBGL: u32 = 0x82FA;
        const CLIP_DISTANCE0_WEBGL: u32 = 0x3000;
        const CLIP_DISTANCE1_WEBGL: u32 = 0x3001;
        const CLIP_DISTANCE2_WEBGL: u32 = 0x3002;
        const CLIP_DISTANCE3_WEBGL: u32 = 0x3003;
        const CLIP_DISTANCE4_WEBGL: u32 = 0x3004;
        const CLIP_DISTANCE5_WEBGL: u32 = 0x3005;
        const CLIP_DISTANCE6_WEBGL: u32 = 0x3006;
        const CLIP_DISTANCE7_WEBGL: u32 = 0x3007;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_color_buffer_float [type = dom::WebGlExtension] {
        const RGBA32F_EXT: u32 = 0x8814;
        const FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE_EXT: u32 = 0x8211;
        const UNSIGNED_NORMALIZED_EXT: u32 = 0x8C17;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_compressed_texture_astc [type = dom::WebGlExtension] {
        const COMPRESSED_RGBA_ASTC_4x4_KHR: u32 = 0x93B0;
        const COMPRESSED_RGBA_ASTC_5x4_KHR: u32 = 0x93B1;
        const COMPRESSED_RGBA_ASTC_5x5_KHR: u32 = 0x93B2;
        const COMPRESSED_RGBA_ASTC_6x5_KHR: u32 = 0x93B3;
        const COMPRESSED_RGBA_ASTC_6x6_KHR: u32 = 0x93B4;
        const COMPRESSED_RGBA_ASTC_8x5_KHR: u32 = 0x93B5;
        const COMPRESSED_RGBA_ASTC_8x6_KHR: u32 = 0x93B6;
        const COMPRESSED_RGBA_ASTC_8x8_KHR: u32 = 0x93B7;
        const COMPRESSED_RGBA_ASTC_10x5_KHR: u32 = 0x93B8;
        const COMPRESSED_RGBA_ASTC_10x6_KHR: u32 = 0x93B9;
        const COMPRESSED_RGBA_ASTC_10x8_KHR: u32 = 0x93BA;
        const COMPRESSED_RGBA_ASTC_10x10_KHR: u32 = 0x93BB;
        const COMPRESSED_RGBA_ASTC_12x10_KHR: u32 = 0x93BC;
        const COMPRESSED_RGBA_ASTC_12x12_KHR: u32 = 0x93BD;
        const COMPRESSED_SRGB8_ALPHA8_ASTC_4x4_KHR: u32 = 0x93D0;
        const COMPRESSED_SRGB8_ALPHA8_ASTC_5x4_KHR: u32 = 0x93D1;
        const COMPRESSED_SRGB8_ALPHA8_ASTC_5x5_KHR: u32 = 0x93D2;
        const COMPRESSED_SRGB8_ALPHA8_ASTC_6x5_KHR: u32 = 0x93D3;
        const COMPRESSED_SRGB8_ALPHA8_ASTC_6x6_KHR: u32 = 0x93D4;
        const COMPRESSED_SRGB8_ALPHA8_ASTC_8x5_KHR: u32 = 0x93D5;
        const COMPRESSED_SRGB8_ALPHA8_ASTC_8x6_KHR: u32 = 0x93D6;
        const COMPRESSED_SRGB8_ALPHA8_ASTC_8x8_KHR: u32 = 0x93D7;
        const COMPRESSED_SRGB8_ALPHA8_ASTC_10x5_KHR: u32 = 0x93D8;
        const COMPRESSED_SRGB8_ALPHA8_ASTC_10x6_KHR: u32 = 0x93D9;
        const COMPRESSED_SRGB8_ALPHA8_ASTC_10x8_KHR: u32 = 0x93DA;
        const COMPRESSED_SRGB8_ALPHA8_ASTC_10x10_KHR: u32 = 0x93DB;
        const COMPRESSED_SRGB8_ALPHA8_ASTC_12x10_KHR: u32 = 0x93DC;
        const COMPRESSED_SRGB8_ALPHA8_ASTC_12x12_KHR: u32 = 0x93DD;

        method getSupportedProfiles() -> Strings = webgl::extension::astc_profiles;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_compressed_texture_etc [type = dom::WebGlExtension] {
        const COMPRESSED_R11_EAC: u32 = 0x9270;
        const COMPRESSED_SIGNED_R11_EAC: u32 = 0x9271;
        const COMPRESSED_RG11_EAC: u32 = 0x9272;
        const COMPRESSED_SIGNED_RG11_EAC: u32 = 0x9273;
        const COMPRESSED_RGB8_ETC2: u32 = 0x9274;
        const COMPRESSED_SRGB8_ETC2: u32 = 0x9275;
        const COMPRESSED_RGB8_PUNCHTHROUGH_ALPHA1_ETC2: u32 = 0x9276;
        const COMPRESSED_SRGB8_PUNCHTHROUGH_ALPHA1_ETC2: u32 = 0x9277;
        const COMPRESSED_RGBA8_ETC2_EAC: u32 = 0x9278;
        const COMPRESSED_SRGB8_ALPHA8_ETC2_EAC: u32 = 0x9279;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_compressed_texture_etc1 [type = dom::WebGlExtension] {
        const COMPRESSED_RGB_ETC1_WEBGL: u32 = 0x8D64;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_compressed_texture_pvrtc [type = dom::WebGlExtension] {
        const COMPRESSED_RGB_PVRTC_4BPPV1_IMG: u32 = 0x8C00;
        const COMPRESSED_RGB_PVRTC_2BPPV1_IMG: u32 = 0x8C01;
        const COMPRESSED_RGBA_PVRTC_4BPPV1_IMG: u32 = 0x8C02;
        const COMPRESSED_RGBA_PVRTC_2BPPV1_IMG: u32 = 0x8C03;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_compressed_texture_s3tc [type = dom::WebGlExtension] {
        const COMPRESSED_RGB_S3TC_DXT1_EXT: u32 = 0x83F0;
        const COMPRESSED_RGBA_S3TC_DXT1_EXT: u32 = 0x83F1;
        const COMPRESSED_RGBA_S3TC_DXT3_EXT: u32 = 0x83F2;
        const COMPRESSED_RGBA_S3TC_DXT5_EXT: u32 = 0x83F3;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_compressed_texture_s3tc_srgb [type = dom::WebGlExtension] {
        const COMPRESSED_SRGB_S3TC_DXT1_EXT: u32 = 0x8C4C;
        const COMPRESSED_SRGB_ALPHA_S3TC_DXT1_EXT: u32 = 0x8C4D;
        const COMPRESSED_SRGB_ALPHA_S3TC_DXT3_EXT: u32 = 0x8C4E;
        const COMPRESSED_SRGB_ALPHA_S3TC_DXT5_EXT: u32 = 0x8C4F;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_debug_renderer_info [type = dom::WebGlExtension] {
        const UNMASKED_VENDOR_WEBGL: u32 = 0x9245;
        const UNMASKED_RENDERER_WEBGL: u32 = 0x9246;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_debug_shaders [type = dom::WebGlExtension] {
        method getTranslatedShaderSource(shader: WebGLShader) -> Option<DomString> =
            webgl::extension::translated_shader_source;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_depth_texture [type = dom::WebGlExtension] {
        const UNSIGNED_INT_24_8_WEBGL: u32 = 0x84FA;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_draw_buffers [type = dom::WebGlExtension] {
        const COLOR_ATTACHMENT0_WEBGL: u32 = 0x8CE0;
        const COLOR_ATTACHMENT1_WEBGL: u32 = 0x8CE1;
        const COLOR_ATTACHMENT2_WEBGL: u32 = 0x8CE2;
        const COLOR_ATTACHMENT3_WEBGL: u32 = 0x8CE3;
        const COLOR_ATTACHMENT4_WEBGL: u32 = 0x8CE4;
        const COLOR_ATTACHMENT5_WEBGL: u32 = 0x8CE5;
        const COLOR_ATTACHMENT6_WEBGL: u32 = 0x8CE6;
        const COLOR_ATTACHMENT7_WEBGL: u32 = 0x8CE7;
        const COLOR_ATTACHMENT8_WEBGL: u32 = 0x8CE8;
        const COLOR_ATTACHMENT9_WEBGL: u32 = 0x8CE9;
        const COLOR_ATTACHMENT10_WEBGL: u32 = 0x8CEA;
        const COLOR_ATTACHMENT11_WEBGL: u32 = 0x8CEB;
        const COLOR_ATTACHMENT12_WEBGL: u32 = 0x8CEC;
        const COLOR_ATTACHMENT13_WEBGL: u32 = 0x8CED;
        const COLOR_ATTACHMENT14_WEBGL: u32 = 0x8CEE;
        const COLOR_ATTACHMENT15_WEBGL: u32 = 0x8CEF;
        const DRAW_BUFFER0_WEBGL: u32 = 0x8825;
        const DRAW_BUFFER1_WEBGL: u32 = 0x8826;
        const DRAW_BUFFER2_WEBGL: u32 = 0x8827;
        const DRAW_BUFFER3_WEBGL: u32 = 0x8828;
        const DRAW_BUFFER4_WEBGL: u32 = 0x8829;
        const DRAW_BUFFER5_WEBGL: u32 = 0x882A;
        const DRAW_BUFFER6_WEBGL: u32 = 0x882B;
        const DRAW_BUFFER7_WEBGL: u32 = 0x882C;
        const DRAW_BUFFER8_WEBGL: u32 = 0x882D;
        const DRAW_BUFFER9_WEBGL: u32 = 0x882E;
        const DRAW_BUFFER10_WEBGL: u32 = 0x882F;
        const DRAW_BUFFER11_WEBGL: u32 = 0x8830;
        const DRAW_BUFFER12_WEBGL: u32 = 0x8831;
        const DRAW_BUFFER13_WEBGL: u32 = 0x8832;
        const DRAW_BUFFER14_WEBGL: u32 = 0x8833;
        const DRAW_BUFFER15_WEBGL: u32 = 0x8834;
        const MAX_COLOR_ATTACHMENTS_WEBGL: u32 = 0x8CDF;
        const MAX_DRAW_BUFFERS_WEBGL: u32 = 0x8824;

        method drawBuffersWEBGL(buffers: Uint32List) = webgl::extension::draw_buffers;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_lose_context [type = dom::WebGlExtension] {
        method loseContext() = webgl::extension::lose_context;
        method restoreContext() = webgl::extension::restore_context;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_multi_draw [type = dom::WebGlExtension] {
        method multiDrawArraysWEBGL(
            mode: u32,
            firstsList: Int32List,
            firstsOffset: u32,
            countsList: Int32List,
            countsOffset: u32,
            drawcount: i32,
        ) = webgl::extension::multi_draw_arrays;
        method multiDrawElementsWEBGL(
            mode: u32,
            countsList: Int32List,
            countsOffset: u32,
            r#type: u32,
            offsetsList: Int32List,
            offsetsOffset: u32,
            drawcount: i32,
        ) = webgl::extension::multi_draw_elements;
        method multiDrawArraysInstancedWEBGL(
            mode: u32,
            firstsList: Int32List,
            firstsOffset: u32,
            countsList: Int32List,
            countsOffset: u32,
            instanceCountsList: Int32List,
            instanceCountsOffset: u32,
            drawcount: i32,
        ) = webgl::extension::multi_draw_arrays_instanced;
        method multiDrawElementsInstancedWEBGL(
            mode: u32,
            countsList: Int32List,
            countsOffset: u32,
            r#type: u32,
            offsetsList: Int32List,
            offsetsOffset: u32,
            instanceCountsList: Int32List,
            instanceCountsOffset: u32,
            drawcount: i32,
        ) = webgl::extension::multi_draw_elements_instanced;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_polygon_mode [type = dom::WebGlExtension] {
        const POLYGON_MODE_WEBGL: u32 = 0x0B40;
        const POLYGON_OFFSET_LINE_WEBGL: u32 = 0x2A02;
        const LINE_WEBGL: u32 = 0x1B01;
        const FILL_WEBGL: u32 = 0x1B02;

        method polygonModeWEBGL(face: u32, mode: u32) = webgl::polygon_mode;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_provoking_vertex [type = dom::WebGlExtension] {
        const FIRST_VERTEX_CONVENTION_WEBGL: u32 = 0x8E4D;
        const LAST_VERTEX_CONVENTION_WEBGL: u32 = 0x8E4E;
        const PROVOKING_VERTEX_WEBGL: u32 = 0x8E4F;

        method provokingVertexWEBGL(provokeMode: u32) = webgl::provoking_vertex;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_render_shared_exponent [type = dom::WebGlExtension] {}

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_shader_pixel_local_storage [type = dom::WebGlExtension] {
        const MAX_PIXEL_LOCAL_STORAGE_PLANES_WEBGL: u32 = 0x96E0;
        const MAX_COMBINED_DRAW_BUFFERS_AND_PIXEL_LOCAL_STORAGE_PLANES_WEBGL: u32 = 0x96E1;
        const PIXEL_LOCAL_STORAGE_ACTIVE_PLANES_WEBGL: u32 = 0x96E2;
        const LOAD_OP_ZERO_WEBGL: u32 = 0x96E3;
        const LOAD_OP_CLEAR_WEBGL: u32 = 0x96E4;
        const LOAD_OP_LOAD_WEBGL: u32 = 0x96E5;
        const STORE_OP_STORE_WEBGL: u32 = 0x96E6;
        const PIXEL_LOCAL_INTERNAL_FORMAT_WEBGL: u32 = 0x96E7;
        const PIXEL_LOCAL_TEXTURE_NAME_WEBGL: u32 = 0x96E8;
        const PIXEL_LOCAL_TEXTURE_LEVEL_WEBGL: u32 = 0x96E9;
        const PIXEL_LOCAL_TEXTURE_LAYER_WEBGL: u32 = 0x96EA;
        const PIXEL_LOCAL_USAGE_WEBGL: u32 = 0x96EB;
        const PIXEL_LOCAL_CLEAR_VALUE_FLOAT_WEBGL: u32 = 0x96EC;
        const PIXEL_LOCAL_CLEAR_VALUE_INT_WEBGL: u32 = 0x96ED;
        const PIXEL_LOCAL_CLEAR_VALUE_UNSIGNED_INT_WEBGL: u32 = 0x96EE;
        const PIXEL_LOCAL_USAGE_ALWAYS_NONCOHERENT_BIT_WEBGL: u32 = 0x1;

        method isCoherent() -> bool = webgl::local_storage::is_coherent;
        method framebufferTexturePixelLocalStorageWEBGL(
            plane: i32,
            texture: Option<WebGLTexture>,
            level: i32,
            layer: i32,
            usage: u32,
        ) = webgl::local_storage::set_plane_texture;
        #[front]
        method framebufferPixelLocalClearValuefvWEBGL(
            plane: i32,
            value: Float32ListPart,
            srcOffset?: u32,
        ) = webgl::local_storage::set_plane_clear_value_fv;
        #[front]
        method framebufferPixelLocalClearValueivWEBGL(
            plane: i32,
            value: Int32ListPart,
            srcOffset?: u32,
        ) = webgl::local_storage::set_plane_clear_value_iv;
        #[front]
        method framebufferPixelLocalClearValueuivWEBGL(
            plane: i32,
            value: Uint32ListPart,
            srcOffset?: u32,
        ) = webgl::local_storage::set_plane_clear_value_uiv;
        method beginPixelLocalStorageWEBGL(loadops: Uint32List) = webgl::local_storage::begin;
        method endPixelLocalStorageWEBGL(storeops: Uint32List) = webgl::local_storage::end;
        method pixelLocalStorageBarrierWEBGL() = webgl::local_storage::barrier;
        method getFramebufferPixelLocalStorageParameterWEBGL(plane: i32, pname: u32) -> WebGlParameter =
            webgl::local_storage::plane_parameter;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface WEBGL_stencil_texturing [type = dom::WebGlExtension] {
        const DEPTH_STENCIL_TEXTURE_MODE_WEBGL: u32 = 0x90EA;
        const STENCIL_INDEX_WEBGL: u32 = 0x1901;
    }

    // `colorStop`'s offset a (finite) `double`.
    #[exposed(Window, Worker)]
    interface CanvasGradient [type = dom::CanvasGradient] {
        method addColorStop(offset: f64, color: DomString) = canvas::add_color_stop;
    }

    // SVG's: what an SVG element of a name SVG gives no interface is; the
    // members that need no layout, and `HTMLOrSVGElement`'s (`HTMLElement`'s
    // functions).
    interface SVGElement : Element [element svg] {
        attribute className: SVGAnimatedString, get = svg::class_name;
        attribute ownerSVGElement: Option<SVGSVGElement>, get = svg::owner_svg_element;
        attribute viewportElement: Option<SVGElement>, get = svg::viewport_element;
        attribute style: CSSStyleProperties, get = css_style::style, set: DomString = css_style::set_style;
        #[ce_reactions]
        attribute tabIndex: i32, get = focus::tab_index, set = focus::set_tab_index;
        #[calls_script]
        method focus(options?: FocusOptions) = focus::focus;
        #[calls_script]
        method blur() = focus::blur;
        #[ce_reactions]
        attribute autofocus: bool, get = reflect::boolean::<{ local::AUTOFOCUS }>, set = reflect::set_boolean::<{ local::AUTOFOCUS }>;
        attribute nonce: DomString, get = csp::nonce, set = csp::set_nonce;

        // HTML's `GlobalEventHandlers`, as `HTMLElement`'s.
        #[front]
        attribute onabort: EventHandler, get = handlers::element_handler::<{ event_type::ABORT }>, set = handlers::set_element_handler::<_, { event_type::ABORT }>;
        #[front]
        attribute onanimationcancel: EventHandler, get = handlers::element_handler::<{ event_type::ANIMATIONCANCEL }>, set = handlers::set_element_handler::<_, { event_type::ANIMATIONCANCEL }>;
        #[front]
        attribute onanimationend: EventHandler, get = handlers::element_handler::<{ event_type::ANIMATIONEND }>, set = handlers::set_element_handler::<_, { event_type::ANIMATIONEND }>;
        #[front]
        attribute onanimationiteration: EventHandler, get = handlers::element_handler::<{ event_type::ANIMATIONITERATION }>, set = handlers::set_element_handler::<_, { event_type::ANIMATIONITERATION }>;
        #[front]
        attribute onanimationstart: EventHandler, get = handlers::element_handler::<{ event_type::ANIMATIONSTART }>, set = handlers::set_element_handler::<_, { event_type::ANIMATIONSTART }>;
        #[front]
        attribute onauxclick: EventHandler, get = handlers::element_handler::<{ event_type::AUXCLICK }>, set = handlers::set_element_handler::<_, { event_type::AUXCLICK }>;
        #[front]
        attribute onbeforeinput: EventHandler, get = handlers::element_handler::<{ event_type::BEFOREINPUT }>, set = handlers::set_element_handler::<_, { event_type::BEFOREINPUT }>;
        #[front]
        attribute onbeforematch: EventHandler, get = handlers::element_handler::<{ event_type::BEFOREMATCH }>, set = handlers::set_element_handler::<_, { event_type::BEFOREMATCH }>;
        #[front]
        attribute onbeforetoggle: EventHandler, get = handlers::element_handler::<{ event_type::BEFORETOGGLE }>, set = handlers::set_element_handler::<_, { event_type::BEFORETOGGLE }>;
        #[front]
        attribute onblur: EventHandler, get = handlers::element_handler::<{ event_type::BLUR }>, set = handlers::set_element_handler::<_, { event_type::BLUR }>;
        #[front]
        attribute oncancel: EventHandler, get = handlers::element_handler::<{ event_type::CANCEL }>, set = handlers::set_element_handler::<_, { event_type::CANCEL }>;
        #[front]
        attribute oncanplay: EventHandler, get = handlers::element_handler::<{ event_type::CANPLAY }>, set = handlers::set_element_handler::<_, { event_type::CANPLAY }>;
        #[front]
        attribute oncanplaythrough: EventHandler, get = handlers::element_handler::<{ event_type::CANPLAYTHROUGH }>, set = handlers::set_element_handler::<_, { event_type::CANPLAYTHROUGH }>;
        #[front]
        attribute onchange: EventHandler, get = handlers::element_handler::<{ event_type::CHANGE }>, set = handlers::set_element_handler::<_, { event_type::CHANGE }>;
        #[front]
        attribute onclick: EventHandler, get = handlers::element_handler::<{ event_type::CLICK }>, set = handlers::set_element_handler::<_, { event_type::CLICK }>;
        #[front]
        attribute onclose: EventHandler, get = handlers::element_handler::<{ event_type::CLOSE }>, set = handlers::set_element_handler::<_, { event_type::CLOSE }>;
        #[front]
        attribute oncommand: EventHandler, get = handlers::element_handler::<{ event_type::COMMAND }>, set = handlers::set_element_handler::<_, { event_type::COMMAND }>;
        #[front]
        attribute oncontentvisibilityautostatechange: EventHandler, get = handlers::element_handler::<{ event_type::CONTENTVISIBILITYAUTOSTATECHANGE }>, set = handlers::set_element_handler::<_, { event_type::CONTENTVISIBILITYAUTOSTATECHANGE }>;
        #[front]
        attribute oncontextlost: EventHandler, get = handlers::element_handler::<{ event_type::CONTEXTLOST }>, set = handlers::set_element_handler::<_, { event_type::CONTEXTLOST }>;
        #[front]
        attribute oncontextmenu: EventHandler, get = handlers::element_handler::<{ event_type::CONTEXTMENU }>, set = handlers::set_element_handler::<_, { event_type::CONTEXTMENU }>;
        #[front]
        attribute oncontextrestored: EventHandler, get = handlers::element_handler::<{ event_type::CONTEXTRESTORED }>, set = handlers::set_element_handler::<_, { event_type::CONTEXTRESTORED }>;
        #[front]
        attribute oncopy: EventHandler, get = handlers::element_handler::<{ event_type::COPY }>, set = handlers::set_element_handler::<_, { event_type::COPY }>;
        #[front]
        attribute oncuechange: EventHandler, get = handlers::element_handler::<{ event_type::CUECHANGE }>, set = handlers::set_element_handler::<_, { event_type::CUECHANGE }>;
        #[front]
        attribute oncut: EventHandler, get = handlers::element_handler::<{ event_type::CUT }>, set = handlers::set_element_handler::<_, { event_type::CUT }>;
        #[front]
        attribute ondblclick: EventHandler, get = handlers::element_handler::<{ event_type::DBLCLICK }>, set = handlers::set_element_handler::<_, { event_type::DBLCLICK }>;
        #[front]
        attribute ondrag: EventHandler, get = handlers::element_handler::<{ event_type::DRAG }>, set = handlers::set_element_handler::<_, { event_type::DRAG }>;
        #[front]
        attribute ondragend: EventHandler, get = handlers::element_handler::<{ event_type::DRAGEND }>, set = handlers::set_element_handler::<_, { event_type::DRAGEND }>;
        #[front]
        attribute ondragenter: EventHandler, get = handlers::element_handler::<{ event_type::DRAGENTER }>, set = handlers::set_element_handler::<_, { event_type::DRAGENTER }>;
        #[front]
        attribute ondragleave: EventHandler, get = handlers::element_handler::<{ event_type::DRAGLEAVE }>, set = handlers::set_element_handler::<_, { event_type::DRAGLEAVE }>;
        #[front]
        attribute ondragover: EventHandler, get = handlers::element_handler::<{ event_type::DRAGOVER }>, set = handlers::set_element_handler::<_, { event_type::DRAGOVER }>;
        #[front]
        attribute ondragstart: EventHandler, get = handlers::element_handler::<{ event_type::DRAGSTART }>, set = handlers::set_element_handler::<_, { event_type::DRAGSTART }>;
        #[front]
        attribute ondrop: EventHandler, get = handlers::element_handler::<{ event_type::DROP }>, set = handlers::set_element_handler::<_, { event_type::DROP }>;
        #[front]
        attribute ondurationchange: EventHandler, get = handlers::element_handler::<{ event_type::DURATIONCHANGE }>, set = handlers::set_element_handler::<_, { event_type::DURATIONCHANGE }>;
        #[front]
        attribute onemptied: EventHandler, get = handlers::element_handler::<{ event_type::EMPTIED }>, set = handlers::set_element_handler::<_, { event_type::EMPTIED }>;
        #[front]
        attribute onended: EventHandler, get = handlers::element_handler::<{ event_type::ENDED }>, set = handlers::set_element_handler::<_, { event_type::ENDED }>;
        #[front]
        attribute onerror: EventHandler, get = handlers::element_handler::<{ event_type::ERROR }>, set = handlers::set_element_handler::<_, { event_type::ERROR }>;
        #[front]
        attribute onfocus: EventHandler, get = handlers::element_handler::<{ event_type::FOCUS }>, set = handlers::set_element_handler::<_, { event_type::FOCUS }>;
        #[front]
        attribute onformdata: EventHandler, get = handlers::element_handler::<{ event_type::FORMDATA }>, set = handlers::set_element_handler::<_, { event_type::FORMDATA }>;
        #[front]
        attribute ongotpointercapture: EventHandler, get = handlers::element_handler::<{ event_type::GOTPOINTERCAPTURE }>, set = handlers::set_element_handler::<_, { event_type::GOTPOINTERCAPTURE }>;
        #[front]
        attribute oninput: EventHandler, get = handlers::element_handler::<{ event_type::INPUT }>, set = handlers::set_element_handler::<_, { event_type::INPUT }>;
        #[front]
        attribute oninvalid: EventHandler, get = handlers::element_handler::<{ event_type::INVALID }>, set = handlers::set_element_handler::<_, { event_type::INVALID }>;
        #[front]
        attribute onkeydown: EventHandler, get = handlers::element_handler::<{ event_type::KEYDOWN }>, set = handlers::set_element_handler::<_, { event_type::KEYDOWN }>;
        #[front]
        attribute onkeypress: EventHandler, get = handlers::element_handler::<{ event_type::KEYPRESS }>, set = handlers::set_element_handler::<_, { event_type::KEYPRESS }>;
        #[front]
        attribute onkeyup: EventHandler, get = handlers::element_handler::<{ event_type::KEYUP }>, set = handlers::set_element_handler::<_, { event_type::KEYUP }>;
        #[front]
        attribute onload: EventHandler, get = handlers::element_handler::<{ event_type::LOAD }>, set = handlers::set_element_handler::<_, { event_type::LOAD }>;
        #[front]
        attribute onloadeddata: EventHandler, get = handlers::element_handler::<{ event_type::LOADEDDATA }>, set = handlers::set_element_handler::<_, { event_type::LOADEDDATA }>;
        #[front]
        attribute onloadedmetadata: EventHandler, get = handlers::element_handler::<{ event_type::LOADEDMETADATA }>, set = handlers::set_element_handler::<_, { event_type::LOADEDMETADATA }>;
        #[front]
        attribute onloadstart: EventHandler, get = handlers::element_handler::<{ event_type::LOADSTART }>, set = handlers::set_element_handler::<_, { event_type::LOADSTART }>;
        #[front]
        attribute onlostpointercapture: EventHandler, get = handlers::element_handler::<{ event_type::LOSTPOINTERCAPTURE }>, set = handlers::set_element_handler::<_, { event_type::LOSTPOINTERCAPTURE }>;
        #[front]
        attribute onmousedown: EventHandler, get = handlers::element_handler::<{ event_type::MOUSEDOWN }>, set = handlers::set_element_handler::<_, { event_type::MOUSEDOWN }>;
        #[front]
        attribute onmouseenter: EventHandler, get = handlers::element_handler::<{ event_type::MOUSEENTER }>, set = handlers::set_element_handler::<_, { event_type::MOUSEENTER }>;
        #[front]
        attribute onmouseleave: EventHandler, get = handlers::element_handler::<{ event_type::MOUSELEAVE }>, set = handlers::set_element_handler::<_, { event_type::MOUSELEAVE }>;
        #[front]
        attribute onmousemove: EventHandler, get = handlers::element_handler::<{ event_type::MOUSEMOVE }>, set = handlers::set_element_handler::<_, { event_type::MOUSEMOVE }>;
        #[front]
        attribute onmouseout: EventHandler, get = handlers::element_handler::<{ event_type::MOUSEOUT }>, set = handlers::set_element_handler::<_, { event_type::MOUSEOUT }>;
        #[front]
        attribute onmouseover: EventHandler, get = handlers::element_handler::<{ event_type::MOUSEOVER }>, set = handlers::set_element_handler::<_, { event_type::MOUSEOVER }>;
        #[front]
        attribute onmouseup: EventHandler, get = handlers::element_handler::<{ event_type::MOUSEUP }>, set = handlers::set_element_handler::<_, { event_type::MOUSEUP }>;
        #[front]
        attribute onmousewheel: EventHandler, get = handlers::element_handler::<{ event_type::MOUSEWHEEL }>, set = handlers::set_element_handler::<_, { event_type::MOUSEWHEEL }>;
        #[front]
        attribute onpaste: EventHandler, get = handlers::element_handler::<{ event_type::PASTE }>, set = handlers::set_element_handler::<_, { event_type::PASTE }>;
        #[front]
        attribute onpause: EventHandler, get = handlers::element_handler::<{ event_type::PAUSE }>, set = handlers::set_element_handler::<_, { event_type::PAUSE }>;
        #[front]
        attribute onplay: EventHandler, get = handlers::element_handler::<{ event_type::PLAY }>, set = handlers::set_element_handler::<_, { event_type::PLAY }>;
        #[front]
        attribute onplaying: EventHandler, get = handlers::element_handler::<{ event_type::PLAYING }>, set = handlers::set_element_handler::<_, { event_type::PLAYING }>;
        #[front]
        attribute onpointercancel: EventHandler, get = handlers::element_handler::<{ event_type::POINTERCANCEL }>, set = handlers::set_element_handler::<_, { event_type::POINTERCANCEL }>;
        #[front]
        attribute onpointerdown: EventHandler, get = handlers::element_handler::<{ event_type::POINTERDOWN }>, set = handlers::set_element_handler::<_, { event_type::POINTERDOWN }>;
        #[front]
        attribute onpointerenter: EventHandler, get = handlers::element_handler::<{ event_type::POINTERENTER }>, set = handlers::set_element_handler::<_, { event_type::POINTERENTER }>;
        #[front]
        attribute onpointerleave: EventHandler, get = handlers::element_handler::<{ event_type::POINTERLEAVE }>, set = handlers::set_element_handler::<_, { event_type::POINTERLEAVE }>;
        #[front]
        attribute onpointermove: EventHandler, get = handlers::element_handler::<{ event_type::POINTERMOVE }>, set = handlers::set_element_handler::<_, { event_type::POINTERMOVE }>;
        #[front]
        attribute onpointerout: EventHandler, get = handlers::element_handler::<{ event_type::POINTEROUT }>, set = handlers::set_element_handler::<_, { event_type::POINTEROUT }>;
        #[front]
        attribute onpointerover: EventHandler, get = handlers::element_handler::<{ event_type::POINTEROVER }>, set = handlers::set_element_handler::<_, { event_type::POINTEROVER }>;
        #[front]
        attribute onpointerup: EventHandler, get = handlers::element_handler::<{ event_type::POINTERUP }>, set = handlers::set_element_handler::<_, { event_type::POINTERUP }>;
        #[front]
        attribute onprogress: EventHandler, get = handlers::element_handler::<{ event_type::PROGRESS }>, set = handlers::set_element_handler::<_, { event_type::PROGRESS }>;
        #[front]
        attribute onratechange: EventHandler, get = handlers::element_handler::<{ event_type::RATECHANGE }>, set = handlers::set_element_handler::<_, { event_type::RATECHANGE }>;
        #[front]
        attribute onreset: EventHandler, get = handlers::element_handler::<{ event_type::RESET }>, set = handlers::set_element_handler::<_, { event_type::RESET }>;
        #[front]
        attribute onresize: EventHandler, get = handlers::element_handler::<{ event_type::RESIZE }>, set = handlers::set_element_handler::<_, { event_type::RESIZE }>;
        #[front]
        attribute onscroll: EventHandler, get = handlers::element_handler::<{ event_type::SCROLL }>, set = handlers::set_element_handler::<_, { event_type::SCROLL }>;
        #[front]
        attribute onscrollend: EventHandler, get = handlers::element_handler::<{ event_type::SCROLLEND }>, set = handlers::set_element_handler::<_, { event_type::SCROLLEND }>;
        #[front]
        attribute onsecuritypolicyviolation: EventHandler, get = handlers::element_handler::<{ event_type::SECURITYPOLICYVIOLATION }>, set = handlers::set_element_handler::<_, { event_type::SECURITYPOLICYVIOLATION }>;
        #[front]
        attribute onseeked: EventHandler, get = handlers::element_handler::<{ event_type::SEEKED }>, set = handlers::set_element_handler::<_, { event_type::SEEKED }>;
        #[front]
        attribute onseeking: EventHandler, get = handlers::element_handler::<{ event_type::SEEKING }>, set = handlers::set_element_handler::<_, { event_type::SEEKING }>;
        #[front]
        attribute onselect: EventHandler, get = handlers::element_handler::<{ event_type::SELECT }>, set = handlers::set_element_handler::<_, { event_type::SELECT }>;
        #[front]
        attribute onselectionchange: EventHandler, get = handlers::element_handler::<{ event_type::SELECTIONCHANGE }>, set = handlers::set_element_handler::<_, { event_type::SELECTIONCHANGE }>;
        #[front]
        attribute onselectstart: EventHandler, get = handlers::element_handler::<{ event_type::SELECTSTART }>, set = handlers::set_element_handler::<_, { event_type::SELECTSTART }>;
        #[front]
        attribute onslotchange: EventHandler, get = handlers::element_handler::<{ event_type::SLOTCHANGE }>, set = handlers::set_element_handler::<_, { event_type::SLOTCHANGE }>;
        #[front]
        attribute onstalled: EventHandler, get = handlers::element_handler::<{ event_type::STALLED }>, set = handlers::set_element_handler::<_, { event_type::STALLED }>;
        #[front]
        attribute onsubmit: EventHandler, get = handlers::element_handler::<{ event_type::SUBMIT }>, set = handlers::set_element_handler::<_, { event_type::SUBMIT }>;
        #[front]
        attribute onsuspend: EventHandler, get = handlers::element_handler::<{ event_type::SUSPEND }>, set = handlers::set_element_handler::<_, { event_type::SUSPEND }>;
        #[front]
        attribute ontimeupdate: EventHandler, get = handlers::element_handler::<{ event_type::TIMEUPDATE }>, set = handlers::set_element_handler::<_, { event_type::TIMEUPDATE }>;
        #[front]
        attribute ontoggle: EventHandler, get = handlers::element_handler::<{ event_type::TOGGLE }>, set = handlers::set_element_handler::<_, { event_type::TOGGLE }>;
        #[front]
        attribute ontransitioncancel: EventHandler, get = handlers::element_handler::<{ event_type::TRANSITIONCANCEL }>, set = handlers::set_element_handler::<_, { event_type::TRANSITIONCANCEL }>;
        #[front]
        attribute ontransitionend: EventHandler, get = handlers::element_handler::<{ event_type::TRANSITIONEND }>, set = handlers::set_element_handler::<_, { event_type::TRANSITIONEND }>;
        #[front]
        attribute ontransitionrun: EventHandler, get = handlers::element_handler::<{ event_type::TRANSITIONRUN }>, set = handlers::set_element_handler::<_, { event_type::TRANSITIONRUN }>;
        #[front]
        attribute ontransitionstart: EventHandler, get = handlers::element_handler::<{ event_type::TRANSITIONSTART }>, set = handlers::set_element_handler::<_, { event_type::TRANSITIONSTART }>;
        #[front]
        attribute onvolumechange: EventHandler, get = handlers::element_handler::<{ event_type::VOLUMECHANGE }>, set = handlers::set_element_handler::<_, { event_type::VOLUMECHANGE }>;
        #[front]
        attribute onwaiting: EventHandler, get = handlers::element_handler::<{ event_type::WAITING }>, set = handlers::set_element_handler::<_, { event_type::WAITING }>;
        #[front]
        attribute onwebkitanimationend: EventHandler, get = handlers::element_handler::<{ event_type::WEBKIT_ANIMATION_END }>, set = handlers::set_element_handler::<_, { event_type::WEBKIT_ANIMATION_END }>;
        #[front]
        attribute onwebkitanimationiteration: EventHandler, get = handlers::element_handler::<{ event_type::WEBKIT_ANIMATION_ITERATION }>, set = handlers::set_element_handler::<_, { event_type::WEBKIT_ANIMATION_ITERATION }>;
        #[front]
        attribute onwebkitanimationstart: EventHandler, get = handlers::element_handler::<{ event_type::WEBKIT_ANIMATION_START }>, set = handlers::set_element_handler::<_, { event_type::WEBKIT_ANIMATION_START }>;
        #[front]
        attribute onwebkittransitionend: EventHandler, get = handlers::element_handler::<{ event_type::WEBKIT_TRANSITION_END }>, set = handlers::set_element_handler::<_, { event_type::WEBKIT_TRANSITION_END }>;
        #[front]
        attribute onwheel: EventHandler, get = handlers::element_handler::<{ event_type::WHEEL }>, set = handlers::set_element_handler::<_, { event_type::WHEEL }>;
        attribute dataset: DOMStringMap, get = dataset::dataset;
    }

    // An attribute as its value and, with no animations, the same
    // animated value.
    interface SVGAnimatedString [type = dom::SvgAnimatedString] {
        attribute baseVal: DomString, get = svg::base_val, set = svg::set_base_val;
        attribute animVal: DomString, get = svg::anim_val;
    }

    // Chrome's `SVGMatrix` (Blink's `svg_matrix.idl`), its own interface
    // where SVG 2 makes it `DOMMatrix`'s alias: doubles, the operations'
    // arguments floats, finite.
    interface SVGMatrix [type = dom::SvgMatrix] {
        attribute a: f64, get = svg_geometry::a, set = svg_geometry::set_a;
        attribute b: f64, get = svg_geometry::b, set = svg_geometry::set_b;
        attribute c: f64, get = svg_geometry::c, set = svg_geometry::set_c;
        attribute d: f64, get = svg_geometry::d, set = svg_geometry::set_d;
        attribute e: f64, get = svg_geometry::e, set = svg_geometry::set_e;
        attribute f: f64, get = svg_geometry::f, set = svg_geometry::set_f;
        method multiply(second_matrix: SVGMatrix) -> SVGMatrix = svg_geometry::multiply;
        method inverse() -> SVGMatrix = svg_geometry::inverse;
        method translate(x: f64, y: f64) -> SVGMatrix = svg_geometry::translate;
        method scale(scale_factor: f64) -> SVGMatrix = svg_geometry::scale;
        method scaleNonUniform(scale_factor_x: f64, scale_factor_y: f64) -> SVGMatrix =
            svg_geometry::scale_non_uniform;
        method rotate(angle: f64) -> SVGMatrix = svg_geometry::rotate;
        method rotateFromVector(x: f64, y: f64) -> SVGMatrix = svg_geometry::rotate_from_vector;
        method flipX() -> SVGMatrix = svg_geometry::flip_x;
        method flipY() -> SVGMatrix = svg_geometry::flip_y;
        method skewX(angle: f64) -> SVGMatrix = svg_geometry::skew_x;
        method skewY(angle: f64) -> SVGMatrix = svg_geometry::skew_y;
    }

    // Chrome's `SVGPoint` and `SVGRect`: floats, finite.
    interface SVGPoint [type = dom::SvgPoint] {
        attribute x: f64, get = svg_geometry::point_x, set = svg_geometry::set_point_x;
        attribute y: f64, get = svg_geometry::point_y, set = svg_geometry::set_point_y;
        method matrixTransform(matrix: SVGMatrix) -> SVGPoint = svg_geometry::matrix_transform;
    }
    interface SVGRect [type = dom::SvgRect] {
        attribute x: f64, get = svg_geometry::rect_x, set = svg_geometry::set_rect_x;
        attribute y: f64, get = svg_geometry::rect_y, set = svg_geometry::set_rect_y;
        attribute width: f64, get = svg_geometry::rect_width, set = svg_geometry::set_rect_width;
        attribute height: f64, get = svg_geometry::rect_height, set = svg_geometry::set_rect_height;
    }

    // Geometry's: unrestricted doubles, read in their names' order.
    dictionary DOMPointInit {
        w: Option<f64> = None,
        x: Option<f64> = None,
        y: Option<f64> = None,
        z: Option<f64> = None,
    }

    // The element interfaces; no `transform` (an `SVGAnimatedTransformList`).
    interface SVGGraphicsElement : SVGElement [] {
        method getBBox() -> SVGRect = svg_geometry::get_bbox;
        method getCTM() -> SVGMatrix = svg_geometry::get_ctm;
        method getScreenCTM() -> SVGMatrix = svg_geometry::get_screen_ctm;
    }
    // No `pathLength` (an `SVGAnimatedNumber`); the numbers floats.
    interface SVGGeometryElement : SVGGraphicsElement [] {
        method isPointInFill(point?: DOMPointInit) -> bool = svg_geometry::is_point_in_fill;
        method isPointInStroke(point?: DOMPointInit) -> bool = svg_geometry::is_point_in_stroke;
        method getTotalLength() -> f64 = svg_geometry::get_total_length;
        method getPointAtLength(distance: f64) -> SVGPoint = svg_geometry::get_point_at_length;
    }
    interface SVGSVGElement : SVGGraphicsElement [element svg svg] {
        method createSVGPoint() -> SVGPoint = svg_geometry::create_svg_point;
        method createSVGMatrix() -> SVGMatrix = svg_geometry::create_svg_matrix;
        method createSVGRect() -> SVGRect = svg_geometry::create_svg_rect;
    }
    interface SVGGElement : SVGGraphicsElement [element svg g] {}
    interface SVGDefsElement : SVGGraphicsElement [element svg defs] {}
    interface SVGDescElement : SVGElement [element svg desc] {}
    interface SVGMetadataElement : SVGElement [element svg metadata] {}
    interface SVGTitleElement : SVGElement [element svg title] {}
    interface SVGSymbolElement : SVGGraphicsElement [element svg symbol] {}
    interface SVGUseElement : SVGGraphicsElement [element svg r#use] {}
    interface SVGSwitchElement : SVGGraphicsElement [element svg switch] {}
    // `LinkStyle`'s `sheet` (CSSOM's), as HTML's `<style>`.
    interface SVGStyleElement : SVGElement [element svg style] {
        #[ce_reactions]
        attribute type: DomString, get = reflect::string::<{ local::TYPE }>, set = reflect::set_string::<{ local::TYPE }>;
        #[ce_reactions]
        attribute media: DomString, get = reflect::string::<{ local::MEDIA }>, set = reflect::set_string::<{ local::MEDIA }>;
        #[ce_reactions]
        attribute title: DomString, get = reflect::string::<{ local::TITLE }>, set = reflect::set_string::<{ local::TITLE }>;
        attribute disabled: bool, get = css_style_sheet::style_disabled, set = css_style_sheet::set_style_disabled;
        attribute sheet: Option<CSSStyleSheet>, get = css_style_sheet::sheet;
    }
    interface SVGPathElement : SVGGeometryElement [element svg path] {}
    interface SVGRectElement : SVGGeometryElement [element svg rect] {}
    interface SVGCircleElement : SVGGeometryElement [element svg circle] {}
    interface SVGEllipseElement : SVGGeometryElement [element svg ellipse] {}
    interface SVGLineElement : SVGGeometryElement [element svg line] {}
    interface SVGPolylineElement : SVGGeometryElement [element svg polyline] {}
    interface SVGPolygonElement : SVGGeometryElement [element svg polygon] {}
    // Character numbers are WebIDL `unsigned long`s (a negative one wraps,
    // out of range); the lengths and the angle floats.
    interface SVGTextContentElement : SVGGraphicsElement [] {
        method getNumberOfChars() -> i32 = svg_geometry::get_number_of_chars;
        method getComputedTextLength() -> f64 = svg_geometry::get_computed_text_length;
        method getSubStringLength(charnum: u32, nchars: u32) -> f64 =
            svg_geometry::get_sub_string_length;
        method getStartPositionOfChar(charnum: u32) -> SVGPoint =
            svg_geometry::get_start_position_of_char;
        method getEndPositionOfChar(charnum: u32) -> SVGPoint =
            svg_geometry::get_end_position_of_char;
        method getExtentOfChar(charnum: u32) -> SVGRect = svg_geometry::get_extent_of_char;
        method getRotationOfChar(charnum: u32) -> f64 = svg_geometry::get_rotation_of_char;
        method getCharNumAtPosition(point?: DOMPointInit) -> i32 =
            svg_geometry::get_char_num_at_position;
        method selectSubString(charnum: u32, nchars: u32) = svg_geometry::select_sub_string;
    }
    interface SVGTextPositioningElement : SVGTextContentElement [] {}
    interface SVGTextElement : SVGTextPositioningElement [element svg text] {}
    interface SVGTSpanElement : SVGTextPositioningElement [element svg tspan] {}
    interface SVGTextPathElement : SVGTextContentElement [element svg textPath] {}
    interface SVGImageElement : SVGGraphicsElement [element svg image] {}
    interface SVGForeignObjectElement : SVGGraphicsElement [element svg foreignObject] {}
    interface SVGMarkerElement : SVGElement [element svg marker] {}
    interface SVGGradientElement : SVGElement [] {}
    interface SVGLinearGradientElement : SVGGradientElement [element svg linearGradient] {}
    interface SVGRadialGradientElement : SVGGradientElement [element svg radialGradient] {}
    interface SVGStopElement : SVGElement [element svg stop] {}
    interface SVGPatternElement : SVGElement [element svg pattern] {}
    interface SVGScriptElement : SVGElement [element svg script] {
        #[ce_reactions]
        attribute type: DomString, get = reflect::string::<{ local::TYPE }>,
            set = reflect::set_string::<{ local::TYPE }>;
        #[ce_reactions]
        attribute crossOrigin: Option<DomString>, get = image::cross_origin,
            set = image::set_cross_origin;
        attribute href: SVGAnimatedString, get = svg::href;
    }
    interface SVGAElement : SVGGraphicsElement [element svg a] {}
    interface SVGViewElement : SVGElement [element svg view] {}
    interface SVGClipPathElement : SVGElement [element svg clipPath] {}
    interface SVGMaskElement : SVGElement [element svg mask] {}
    interface SVGFilterElement : SVGElement [element svg filter] {}
    interface SVGFEBlendElement : SVGElement [element svg feBlend] {}
    interface SVGFEColorMatrixElement : SVGElement [element svg feColorMatrix] {}
    interface SVGFEComponentTransferElement : SVGElement [element svg feComponentTransfer] {}
    interface SVGComponentTransferFunctionElement : SVGElement [] {}
    interface SVGFEFuncRElement : SVGComponentTransferFunctionElement [element svg feFuncR] {}
    interface SVGFEFuncGElement : SVGComponentTransferFunctionElement [element svg feFuncG] {}
    interface SVGFEFuncBElement : SVGComponentTransferFunctionElement [element svg feFuncB] {}
    interface SVGFEFuncAElement : SVGComponentTransferFunctionElement [element svg feFuncA] {}
    interface SVGFECompositeElement : SVGElement [element svg feComposite] {}
    interface SVGFEConvolveMatrixElement : SVGElement [element svg feConvolveMatrix] {}
    interface SVGFEDiffuseLightingElement : SVGElement [element svg feDiffuseLighting] {}
    interface SVGFEDistantLightElement : SVGElement [element svg feDistantLight] {}
    interface SVGFEPointLightElement : SVGElement [element svg fePointLight] {}
    interface SVGFESpotLightElement : SVGElement [element svg feSpotLight] {}
    interface SVGFEDisplacementMapElement : SVGElement [element svg feDisplacementMap] {}
    interface SVGFEDropShadowElement : SVGElement [element svg feDropShadow] {}
    interface SVGFEFloodElement : SVGElement [element svg feFlood] {}
    interface SVGFEGaussianBlurElement : SVGElement [element svg feGaussianBlur] {}
    interface SVGFEImageElement : SVGElement [element svg feImage] {}
    interface SVGFEMergeElement : SVGElement [element svg feMerge] {}
    interface SVGFEMergeNodeElement : SVGElement [element svg feMergeNode] {}
    interface SVGFEMorphologyElement : SVGElement [element svg feMorphology] {}
    interface SVGFEOffsetElement : SVGElement [element svg feOffset] {}
    interface SVGFESpecularLightingElement : SVGElement [element svg feSpecularLighting] {}
    interface SVGFETileElement : SVGElement [element svg feTile] {}
    interface SVGFETurbulenceElement : SVGElement [element svg feTurbulence] {}
    interface SVGAnimationElement : SVGElement [] {}
    interface SVGAnimateElement : SVGAnimationElement [element svg animate] {}
    interface SVGSetElement : SVGAnimationElement [element svg set] {}
    interface SVGAnimateMotionElement : SVGAnimationElement [element svg animateMotion] {}
    interface SVGMPathElement : SVGElement [element svg mpath] {}
    interface SVGAnimateTransformElement : SVGAnimationElement [element svg animateTransform] {}

    // `measureText`'s numbers as they were; no `emHeightAscent` and the
    // other experimental ones.
    #[exposed(Window, Worker)]
    interface TextMetrics [type = dom::TextMetrics] {
        attribute width: f64, get = canvas::text_metrics::width;
        attribute actualBoundingBoxLeft: f64, get = canvas::text_metrics::actual_bounding_box_left;
        attribute actualBoundingBoxRight: f64, get = canvas::text_metrics::actual_bounding_box_right;
        attribute fontBoundingBoxAscent: f64, get = canvas::text_metrics::font_bounding_box_ascent;
        attribute fontBoundingBoxDescent: f64, get = canvas::text_metrics::font_bounding_box_descent;
        attribute actualBoundingBoxAscent: f64, get = canvas::text_metrics::actual_bounding_box_ascent;
        attribute actualBoundingBoxDescent: f64, get = canvas::text_metrics::actual_bounding_box_descent;
        attribute hangingBaseline: f64, get = canvas::text_metrics::hanging_baseline;
        attribute alphabeticBaseline: f64, get = canvas::text_metrics::alphabetic_baseline;
        attribute ideographicBaseline: f64, get = canvas::text_metrics::ideographic_baseline;
    }

    // A path its `CanvasPath` members build (the context's, the same
    // functions); no `DOMMatrix` for `addPath`'s transform (a
    // `DOMMatrix2DInit`).
    #[exposed(Window, Worker)]
    interface Path2D [type = dom::Path2d] {
        constructor(path?: OptionalPath2dOrString) = canvas::construct_path_2d;
        method addPath(path: Path2D, transform?: DOMMatrix2DInit) = canvas::add_path;
        method closePath() = canvas::close_path;
        method moveTo(x: UnrestrictedDouble, y: UnrestrictedDouble) = canvas::move_to;
        method lineTo(x: UnrestrictedDouble, y: UnrestrictedDouble) = canvas::line_to;
        method quadraticCurveTo(
            cpx: UnrestrictedDouble,
            cpy: UnrestrictedDouble,
            x: UnrestrictedDouble,
            y: UnrestrictedDouble,
        ) = canvas::quadratic_curve_to;
        method bezierCurveTo(
            cp1x: UnrestrictedDouble,
            cp1y: UnrestrictedDouble,
            cp2x: UnrestrictedDouble,
            cp2y: UnrestrictedDouble,
            x: UnrestrictedDouble,
            y: UnrestrictedDouble,
        ) = canvas::bezier_curve_to;
        method arcTo(
            x1: UnrestrictedDouble,
            y1: UnrestrictedDouble,
            x2: UnrestrictedDouble,
            y2: UnrestrictedDouble,
            radius: UnrestrictedDouble,
        ) = canvas::arc_to;
        method rect(x: UnrestrictedDouble, y: UnrestrictedDouble, w: UnrestrictedDouble, h: UnrestrictedDouble) = canvas::rect;
        method roundRect(
            x: UnrestrictedDouble,
            y: UnrestrictedDouble,
            w: UnrestrictedDouble,
            h: UnrestrictedDouble,
            radii?: RoundRectRadii,
        ) = canvas::round_rect;
        method arc(
            x: UnrestrictedDouble,
            y: UnrestrictedDouble,
            radius: UnrestrictedDouble,
            startAngle: UnrestrictedDouble,
            endAngle: UnrestrictedDouble,
            counterclockwise?: bool,
        ) = canvas::arc;
        method ellipse(
            x: UnrestrictedDouble,
            y: UnrestrictedDouble,
            radiusX: UnrestrictedDouble,
            radiusY: UnrestrictedDouble,
            rotation: UnrestrictedDouble,
            startAngle: UnrestrictedDouble,
            endAngle: UnrestrictedDouble,
            counterclockwise?: bool,
        ) = canvas::ellipse;
    }

    // Its image as it was when made.
    #[exposed(Window, Worker)]
    interface CanvasPattern [type = dom::CanvasPattern] {
        method setTransform(transform?: DOMMatrix2DInit) = canvas::set_pattern_transform;
    }

    // File API's: bytes that never change. `size` a WebIDL `unsigned long
    // long`, given as a `double` (no blob is past 2^53 bytes); no `stream()`.
    #[exposed(Window, Worker)]
    interface Blob [type = dom::Blob] {
        constructor(blobParts?: BlobParts, options?: BlobPropertyBag) = blob::construct;
        attribute size: f64, get = blob::size;
        attribute r#type: DomString, get = blob::blob_type;
        method slice(
            start?: OptionalClampedI64,
            end?: OptionalClampedI64,
            contentType?: OptionalString,
        ) -> Blob = blob::slice;
        #[realm]
        method text() -> PromiseOfAny = blob::text;
        #[realm]
        method arrayBuffer() -> PromiseOfAny = blob::array_buffer;
        #[realm]
        method bytes() -> PromiseOfAny = blob::bytes;
    }

    #[exposed(Window, Worker)]
    interface File : Blob [type = FileObject] {
        #[front]
        constructor(fileBits: BlobParts, fileName: DomString, options?: FilePropertyBag) = file_reader::construct_file;
        attribute name: DomString, get = file_reader::name;
        attribute lastModified: f64, get = file_reader::last_modified;
        attribute webkitRelativePath: DomString, get = file_reader::webkit_relative_path;
    }

    // `BlobPropertyBag`'s and `lastModified` (a `long long`).
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary FilePropertyBag {
        r#type: String = String::new(),
        endings: String = String::from("transparent"),
        lastModified: Option<f64> = None,
    }

    // Its members in Chrome's order.
    #[exposed(Window, Worker)]
    interface FileReader : EventTarget [type = FileReaderObject] {
        #[front]
        constructor() = file_reader::construct;
        attribute readyState: u16, get = file_reader::ready_state;
        attribute result: ReaderResult, get = file_reader::result;
        attribute error: ReaderError, get = file_reader::error;
        #[front]
        attribute onloadstart: EventHandler, get = handlers::port_handler::<{ event_type::LOADSTART }>, set = handlers::set_port_handler::<_, { event_type::LOADSTART }>;
        #[front]
        attribute onprogress: EventHandler, get = handlers::port_handler::<{ event_type::PROGRESS }>, set = handlers::set_port_handler::<_, { event_type::PROGRESS }>;
        #[front]
        attribute onload: EventHandler, get = handlers::port_handler::<{ event_type::LOAD }>, set = handlers::set_port_handler::<_, { event_type::LOAD }>;
        #[front]
        attribute onabort: EventHandler, get = handlers::port_handler::<{ event_type::ABORT }>, set = handlers::set_port_handler::<_, { event_type::ABORT }>;
        #[front]
        attribute onerror: EventHandler, get = handlers::port_handler::<{ event_type::ERROR }>, set = handlers::set_port_handler::<_, { event_type::ERROR }>;
        #[front]
        attribute onloadend: EventHandler, get = handlers::port_handler::<{ event_type::LOADEND }>, set = handlers::set_port_handler::<_, { event_type::LOADEND }>;
        const EMPTY: u32 = 0;
        const LOADING: u32 = 1;
        const DONE: u32 = 2;
        #[calls_script]
        method abort() = file_reader::abort;
        method readAsArrayBuffer(blob: Blob) = file_reader::read_as_array_buffer;
        method readAsBinaryString(blob: Blob) = file_reader::read_as_binary_string;
        method readAsDataURL(blob: Blob) = file_reader::read_as_data_url;
        method readAsText(blob: Blob, encoding?: OptionalString) = file_reader::read_as_text;
    }

    #[exposed(Window, Worker)]
    interface ProgressEvent : Event [type = ProgressEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: ProgressEventInit) = file_reader::construct_progress_event;
        attribute lengthComputable: bool, get = file_reader::length_computable;
        attribute loaded: f64, get = file_reader::loaded;
        attribute total: f64, get = file_reader::total;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary ProgressEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        lengthComputable: bool = false,
        loaded: f64 = 0.0,
        total: f64 = 0.0,
    }

    #[exposed(Window, Worker)]
    interface XMLHttpRequestEventTarget : EventTarget [type = XhrEventTargetObject] {
        #[front]
        attribute onloadstart: EventHandler, get = handlers::port_handler::<{ event_type::LOADSTART }>, set = handlers::set_port_handler::<_, { event_type::LOADSTART }>;
        #[front]
        attribute onprogress: EventHandler, get = handlers::port_handler::<{ event_type::PROGRESS }>, set = handlers::set_port_handler::<_, { event_type::PROGRESS }>;
        #[front]
        attribute onabort: EventHandler, get = handlers::port_handler::<{ event_type::ABORT }>, set = handlers::set_port_handler::<_, { event_type::ABORT }>;
        #[front]
        attribute onerror: EventHandler, get = handlers::port_handler::<{ event_type::ERROR }>, set = handlers::set_port_handler::<_, { event_type::ERROR }>;
        #[front]
        attribute onload: EventHandler, get = handlers::port_handler::<{ event_type::LOAD }>, set = handlers::set_port_handler::<_, { event_type::LOAD }>;
        #[front]
        attribute ontimeout: EventHandler, get = handlers::port_handler::<{ event_type::TIMEOUT }>, set = handlers::set_port_handler::<_, { event_type::TIMEOUT }>;
        #[front]
        attribute onloadend: EventHandler, get = handlers::port_handler::<{ event_type::LOADEND }>, set = handlers::set_port_handler::<_, { event_type::LOADEND }>;
    }

    #[exposed(Window, Worker)]
    interface XMLHttpRequestUpload : XMLHttpRequestEventTarget [type = XhrUploadObject] {}

    #[exposed(Window, Worker)]
    interface XMLHttpRequest : XMLHttpRequestEventTarget [type = XhrObject] {
        #[front]
        constructor() = xhr::construct;
        #[front]
        attribute onreadystatechange: EventHandler, get = handlers::port_handler::<{ event_type::READYSTATECHANGE }>, set = handlers::set_port_handler::<_, { event_type::READYSTATECHANGE }>;
        const UNSENT: u32 = 0;
        const OPENED: u32 = 1;
        const HEADERS_RECEIVED: u32 = 2;
        const LOADING: u32 = 3;
        const DONE: u32 = 4;
        attribute readyState: u16, get = xhr::ready_state;
        #[then_script]
        method open(method: ByteString, url: DomString) = xhr::open_async;
        #[then_script]
        method open(
            method: ByteString,
            url: DomString,
            r#async: bool,
            username?: Option<DomString>,
            password?: Option<DomString>,
        ) = xhr::open;
        method setRequestHeader(name: ByteString, value: ByteString) = xhr::set_request_header;
        attribute timeout: u32, get = xhr::timeout, set = xhr::set_timeout;
        attribute withCredentials: bool, get = xhr::with_credentials, set = xhr::set_with_credentials;
        attribute upload: XMLHttpRequestUpload, get = xhr::upload;
        #[front]
        #[then_script]
        method send(body?: NullableXhrBody) = xhr::send;
        #[calls_script]
        method abort() = xhr::abort;
        attribute responseURL: DomString, get = xhr::response_url;
        attribute status: u16, get = xhr::status;
        attribute statusText: DomString, get = xhr::status_text;
        method getResponseHeader(name: ByteString) -> Option<DomString> = xhr::get_response_header;
        method getAllResponseHeaders() -> DomString = xhr::get_all_response_headers;
        method overrideMimeType(mime: DomString) = xhr::override_mime_type;
        attribute responseType: DomString, get = xhr::response_type, set = xhr::set_response_type;
        attribute response: XhrResponse, get = xhr::response;
        attribute responseText: DomString, get = xhr::response_text;
        #[exposed(Window)]
        attribute responseXML: Option<Document>, get = xhr::response_xml;
    }

    // `endings`: `EndingType`'s value, checked by the constructor.
    dictionary BlobPropertyBag {
        r#type: String = String::new(),
        endings: String = String::from("transparent"),
    }

    // Its pixels the engine's `Uint8ClampedArray`, the same each time; no
    // `pixelFormat`.
    #[exposed(Window, Worker)]
    interface ImageData [type = dom::ImageData] {
        constructor(sw: u32, sh: u32, settings?: ImageDataSettings) = canvas::construct_image_data;
        #[front]
        constructor(
            data: Uint8ClampedArray,
            sw: u32,
            sh?: Option<u32>,
            settings?: ImageDataSettings,
        ) = canvas::construct_image_data_of;
        attribute width: u32, get = canvas::image_data_width;
        attribute height: u32, get = canvas::image_data_height;
        attribute data: Uint8ClampedArray, get = canvas::image_data_data;
        attribute colorSpace: DomString, get = canvas::image_data_color_space;
    }

    // `colorSpace`: `PredefinedColorSpace`'s value, checked by its member.
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary ImageDataSettings {
        colorSpace: Option<String> = None,
    }

    // Geometry's, `setTransform`'s: each value with no default.
    dictionary DOMMatrix2DInit {
        a: Option<f64> = None,
        b: Option<f64> = None,
        c: Option<f64> = None,
        d: Option<f64> = None,
        e: Option<f64> = None,
        f: Option<f64> = None,
        m11: Option<f64> = None,
        m12: Option<f64> = None,
        m21: Option<f64> = None,
        m22: Option<f64> = None,
        m41: Option<f64> = None,
        m42: Option<f64> = None,
    }

    // `DOMMatrix2DInit`'s members, then `DOMMatrixInit`'s own in lexical order.
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary DOMMatrixInit {
        a: Option<f64> = None,
        b: Option<f64> = None,
        c: Option<f64> = None,
        d: Option<f64> = None,
        e: Option<f64> = None,
        f: Option<f64> = None,
        m11: Option<f64> = None,
        m12: Option<f64> = None,
        m21: Option<f64> = None,
        m22: Option<f64> = None,
        m41: Option<f64> = None,
        m42: Option<f64> = None,
        is2D: Option<bool> = None,
        m13: Option<f64> = None,
        m14: Option<f64> = None,
        m23: Option<f64> = None,
        m24: Option<f64> = None,
        m31: Option<f64> = None,
        m32: Option<f64> = None,
        m33: Option<f64> = None,
        m34: Option<f64> = None,
        m43: Option<f64> = None,
        m44: Option<f64> = None,
    }

    dictionary DOMQuadInit {
        p1: Option<DOMPointInit> = None,
        p2: Option<DOMPointInit> = None,
        p3: Option<DOMPointInit> = None,
        p4: Option<DOMPointInit> = None,
    }

    // Geometry Interfaces Level 1: `DOMPointReadOnly`, `DOMPoint`, `DOMQuad`,
    // `DOMMatrixReadOnly`, `DOMMatrix` (JS-only; `DOMMatrix` also carries
    // `[LegacyWindowAlias=WebKitCSSMatrix]` in `dom_js`).
    #[exposed(Window, Worker)]
    interface DOMPointReadOnly [type = dom::DomPoint] {
        constructor(
            x?: OptionalUnrestrictedDouble,
            y?: OptionalUnrestrictedDouble,
            z?: OptionalUnrestrictedDouble,
            w?: OptionalUnrestrictedDouble,
        ) = geometry_interfaces::construct_read_only_point;
        #[static_method]
        method fromPoint(other?: DOMPointInit) -> DOMPointReadOnly = geometry_interfaces::read_only_point_from_point;
        attribute x: UnrestrictedDouble, get = geometry_interfaces::point_x;
        attribute y: UnrestrictedDouble, get = geometry_interfaces::point_y;
        attribute z: UnrestrictedDouble, get = geometry_interfaces::point_z;
        attribute w: UnrestrictedDouble, get = geometry_interfaces::point_w;
        method matrixTransform(matrix?: DOMMatrixInit) -> DOMPoint = geometry_interfaces::point_matrix_transform;
        method toJSON() -> DictionaryOut = geometry_interfaces::point_to_json;
    }

    #[exposed(Window, Worker)]
    interface DOMPoint : DOMPointReadOnly [type = dom::DomPoint] {
        constructor(
            x?: OptionalUnrestrictedDouble,
            y?: OptionalUnrestrictedDouble,
            z?: OptionalUnrestrictedDouble,
            w?: OptionalUnrestrictedDouble,
        ) = geometry_interfaces::construct_point;
        #[static_method]
        method fromPoint(other?: DOMPointInit) -> DOMPoint = geometry_interfaces::point_from_point;
        attribute x: UnrestrictedDouble, get = geometry_interfaces::point_x, set = geometry_interfaces::set_point_x;
        attribute y: UnrestrictedDouble, get = geometry_interfaces::point_y, set = geometry_interfaces::set_point_y;
        attribute z: UnrestrictedDouble, get = geometry_interfaces::point_z, set = geometry_interfaces::set_point_z;
        attribute w: UnrestrictedDouble, get = geometry_interfaces::point_w, set = geometry_interfaces::set_point_w;
    }

    #[exposed(Window, Worker)]
    interface DOMQuad [type = dom::DomQuad] {
        constructor(
            p1?: DOMPointInit,
            p2?: DOMPointInit,
            p3?: DOMPointInit,
            p4?: DOMPointInit,
        ) = geometry_interfaces::construct_quad;
        #[static_method]
        method fromRect(other?: DOMRectInit) -> DOMQuad = geometry_interfaces::quad_from_rect;
        #[static_method]
        method fromQuad(other?: DOMQuadInit) -> DOMQuad = geometry_interfaces::quad_from_quad;
        attribute p1: DOMPoint, get = geometry_interfaces::quad_p1;
        attribute p2: DOMPoint, get = geometry_interfaces::quad_p2;
        attribute p3: DOMPoint, get = geometry_interfaces::quad_p3;
        attribute p4: DOMPoint, get = geometry_interfaces::quad_p4;
        method getBounds() -> DOMRect = geometry_interfaces::quad_get_bounds;
        method toJSON() -> QuadJson = geometry_interfaces::quad_to_json;
    }

    #[exposed(Window, Worker)]
    interface DOMMatrixReadOnly [type = dom::DomMatrix] {
        constructor(init?: DomMatrixInitArg) = geometry_interfaces::construct_read_only_matrix;
        #[static_method]
        method fromMatrix(other?: DOMMatrixInit) -> DOMMatrixReadOnly = geometry_interfaces::read_only_matrix_from_matrix;
        #[static_method]
        method fromFloat32Array(array32: Float32ArrayArg) -> DOMMatrixReadOnly = geometry_interfaces::read_only_matrix_from_float32_array;
        #[static_method]
        method fromFloat64Array(array64: Float64ArrayArg) -> DOMMatrixReadOnly = geometry_interfaces::read_only_matrix_from_float64_array;
        attribute a: UnrestrictedDouble, get = geometry_interfaces::matrix_m11;
        attribute b: UnrestrictedDouble, get = geometry_interfaces::matrix_m12;
        attribute c: UnrestrictedDouble, get = geometry_interfaces::matrix_m21;
        attribute d: UnrestrictedDouble, get = geometry_interfaces::matrix_m22;
        attribute e: UnrestrictedDouble, get = geometry_interfaces::matrix_m41;
        attribute f: UnrestrictedDouble, get = geometry_interfaces::matrix_m42;
        attribute m11: UnrestrictedDouble, get = geometry_interfaces::matrix_m11;
        attribute m12: UnrestrictedDouble, get = geometry_interfaces::matrix_m12;
        attribute m13: UnrestrictedDouble, get = geometry_interfaces::matrix_m13;
        attribute m14: UnrestrictedDouble, get = geometry_interfaces::matrix_m14;
        attribute m21: UnrestrictedDouble, get = geometry_interfaces::matrix_m21;
        attribute m22: UnrestrictedDouble, get = geometry_interfaces::matrix_m22;
        attribute m23: UnrestrictedDouble, get = geometry_interfaces::matrix_m23;
        attribute m24: UnrestrictedDouble, get = geometry_interfaces::matrix_m24;
        attribute m31: UnrestrictedDouble, get = geometry_interfaces::matrix_m31;
        attribute m32: UnrestrictedDouble, get = geometry_interfaces::matrix_m32;
        attribute m33: UnrestrictedDouble, get = geometry_interfaces::matrix_m33;
        attribute m34: UnrestrictedDouble, get = geometry_interfaces::matrix_m34;
        attribute m41: UnrestrictedDouble, get = geometry_interfaces::matrix_m41;
        attribute m42: UnrestrictedDouble, get = geometry_interfaces::matrix_m42;
        attribute m43: UnrestrictedDouble, get = geometry_interfaces::matrix_m43;
        attribute m44: UnrestrictedDouble, get = geometry_interfaces::matrix_m44;
        attribute is2D: bool, get = geometry_interfaces::matrix_is_2d;
        attribute isIdentity: bool, get = geometry_interfaces::matrix_is_identity;
        method translate(
            tx?: OptionalUnrestrictedDouble,
            ty?: OptionalUnrestrictedDouble,
            tz?: OptionalUnrestrictedDouble,
        ) -> DOMMatrix = geometry_interfaces::matrix_translate;
        method scale(
            scaleX?: OptionalUnrestrictedDouble,
            scaleY?: OptionalUnrestrictedDouble,
            scaleZ?: OptionalUnrestrictedDouble,
            originX?: OptionalUnrestrictedDouble,
            originY?: OptionalUnrestrictedDouble,
            originZ?: OptionalUnrestrictedDouble,
        ) -> DOMMatrix = geometry_interfaces::matrix_scale;
        method scaleNonUniform(
            scaleX?: OptionalUnrestrictedDouble,
            scaleY?: OptionalUnrestrictedDouble,
        ) -> DOMMatrix = geometry_interfaces::matrix_scale_non_uniform;
        method scale3d(
            scale?: OptionalUnrestrictedDouble,
            originX?: OptionalUnrestrictedDouble,
            originY?: OptionalUnrestrictedDouble,
            originZ?: OptionalUnrestrictedDouble,
        ) -> DOMMatrix = geometry_interfaces::matrix_scale_3d;
        method rotate(
            rotX?: OptionalUnrestrictedDouble,
            rotY?: OptionalUnrestrictedDouble,
            rotZ?: OptionalUnrestrictedDouble,
        ) -> DOMMatrix = geometry_interfaces::matrix_rotate;
        method rotateFromVector(
            x?: OptionalUnrestrictedDouble,
            y?: OptionalUnrestrictedDouble,
        ) -> DOMMatrix = geometry_interfaces::matrix_rotate_from_vector;
        method rotateAxisAngle(
            x?: OptionalUnrestrictedDouble,
            y?: OptionalUnrestrictedDouble,
            z?: OptionalUnrestrictedDouble,
            angle?: OptionalUnrestrictedDouble,
        ) -> DOMMatrix = geometry_interfaces::matrix_rotate_axis_angle;
        method skewX(sx?: OptionalUnrestrictedDouble) -> DOMMatrix = geometry_interfaces::matrix_skew_x;
        method skewY(sy?: OptionalUnrestrictedDouble) -> DOMMatrix = geometry_interfaces::matrix_skew_y;
        method multiply(other?: DOMMatrixInit) -> DOMMatrix = geometry_interfaces::matrix_multiply;
        method flipX() -> DOMMatrix = geometry_interfaces::matrix_flip_x;
        method flipY() -> DOMMatrix = geometry_interfaces::matrix_flip_y;
        method inverse() -> DOMMatrix = geometry_interfaces::matrix_inverse;
        method transformPoint(point?: DOMPointInit) -> DOMPoint = geometry_interfaces::matrix_transform_point;
        method toFloat32Array() -> NewFloat32Array = geometry_interfaces::matrix_to_float32_array;
        method toFloat64Array() -> NewFloat64Array = geometry_interfaces::matrix_to_float64_array;
        #[exposed(Window)]
        method toString() -> DomString = geometry_interfaces::matrix_to_string;
        method toJSON() -> DictionaryOut = geometry_interfaces::matrix_to_json;
    }

    #[exposed(Window, Worker)]
    interface DOMMatrix : DOMMatrixReadOnly [type = dom::DomMatrix] {
        constructor(init?: DomMatrixInitArg) = geometry_interfaces::construct_matrix;
        #[static_method]
        method fromMatrix(other?: DOMMatrixInit) -> DOMMatrix = geometry_interfaces::matrix_from_matrix;
        #[static_method]
        method fromFloat32Array(array32: Float32ArrayArg) -> DOMMatrix = geometry_interfaces::matrix_from_float32_array;
        #[static_method]
        method fromFloat64Array(array64: Float64ArrayArg) -> DOMMatrix = geometry_interfaces::matrix_from_float64_array;
        attribute a: UnrestrictedDouble, get = geometry_interfaces::matrix_m11, set = geometry_interfaces::set_matrix_m11;
        attribute b: UnrestrictedDouble, get = geometry_interfaces::matrix_m12, set = geometry_interfaces::set_matrix_m12;
        attribute c: UnrestrictedDouble, get = geometry_interfaces::matrix_m21, set = geometry_interfaces::set_matrix_m21;
        attribute d: UnrestrictedDouble, get = geometry_interfaces::matrix_m22, set = geometry_interfaces::set_matrix_m22;
        attribute e: UnrestrictedDouble, get = geometry_interfaces::matrix_m41, set = geometry_interfaces::set_matrix_m41;
        attribute f: UnrestrictedDouble, get = geometry_interfaces::matrix_m42, set = geometry_interfaces::set_matrix_m42;
        attribute m11: UnrestrictedDouble, get = geometry_interfaces::matrix_m11, set = geometry_interfaces::set_matrix_m11;
        attribute m12: UnrestrictedDouble, get = geometry_interfaces::matrix_m12, set = geometry_interfaces::set_matrix_m12;
        attribute m13: UnrestrictedDouble, get = geometry_interfaces::matrix_m13, set = geometry_interfaces::set_matrix_m13;
        attribute m14: UnrestrictedDouble, get = geometry_interfaces::matrix_m14, set = geometry_interfaces::set_matrix_m14;
        attribute m21: UnrestrictedDouble, get = geometry_interfaces::matrix_m21, set = geometry_interfaces::set_matrix_m21;
        attribute m22: UnrestrictedDouble, get = geometry_interfaces::matrix_m22, set = geometry_interfaces::set_matrix_m22;
        attribute m23: UnrestrictedDouble, get = geometry_interfaces::matrix_m23, set = geometry_interfaces::set_matrix_m23;
        attribute m24: UnrestrictedDouble, get = geometry_interfaces::matrix_m24, set = geometry_interfaces::set_matrix_m24;
        attribute m31: UnrestrictedDouble, get = geometry_interfaces::matrix_m31, set = geometry_interfaces::set_matrix_m31;
        attribute m32: UnrestrictedDouble, get = geometry_interfaces::matrix_m32, set = geometry_interfaces::set_matrix_m32;
        attribute m33: UnrestrictedDouble, get = geometry_interfaces::matrix_m33, set = geometry_interfaces::set_matrix_m33;
        attribute m34: UnrestrictedDouble, get = geometry_interfaces::matrix_m34, set = geometry_interfaces::set_matrix_m34;
        attribute m41: UnrestrictedDouble, get = geometry_interfaces::matrix_m41, set = geometry_interfaces::set_matrix_m41;
        attribute m42: UnrestrictedDouble, get = geometry_interfaces::matrix_m42, set = geometry_interfaces::set_matrix_m42;
        attribute m43: UnrestrictedDouble, get = geometry_interfaces::matrix_m43, set = geometry_interfaces::set_matrix_m43;
        attribute m44: UnrestrictedDouble, get = geometry_interfaces::matrix_m44, set = geometry_interfaces::set_matrix_m44;
        method multiplySelf(other?: DOMMatrixInit) -> DOMMatrix = geometry_interfaces::matrix_multiply_self;
        method preMultiplySelf(other?: DOMMatrixInit) -> DOMMatrix = geometry_interfaces::matrix_pre_multiply_self;
        method translateSelf(
            tx?: OptionalUnrestrictedDouble,
            ty?: OptionalUnrestrictedDouble,
            tz?: OptionalUnrestrictedDouble,
        ) -> DOMMatrix = geometry_interfaces::matrix_translate_self;
        method scaleSelf(
            scaleX?: OptionalUnrestrictedDouble,
            scaleY?: OptionalUnrestrictedDouble,
            scaleZ?: OptionalUnrestrictedDouble,
            originX?: OptionalUnrestrictedDouble,
            originY?: OptionalUnrestrictedDouble,
            originZ?: OptionalUnrestrictedDouble,
        ) -> DOMMatrix = geometry_interfaces::matrix_scale_self;
        method scale3dSelf(
            scale?: OptionalUnrestrictedDouble,
            originX?: OptionalUnrestrictedDouble,
            originY?: OptionalUnrestrictedDouble,
            originZ?: OptionalUnrestrictedDouble,
        ) -> DOMMatrix = geometry_interfaces::matrix_scale_3d_self;
        method rotateSelf(
            rotX?: OptionalUnrestrictedDouble,
            rotY?: OptionalUnrestrictedDouble,
            rotZ?: OptionalUnrestrictedDouble,
        ) -> DOMMatrix = geometry_interfaces::matrix_rotate_self;
        method rotateFromVectorSelf(
            x?: OptionalUnrestrictedDouble,
            y?: OptionalUnrestrictedDouble,
        ) -> DOMMatrix = geometry_interfaces::matrix_rotate_from_vector_self;
        method rotateAxisAngleSelf(
            x?: OptionalUnrestrictedDouble,
            y?: OptionalUnrestrictedDouble,
            z?: OptionalUnrestrictedDouble,
            angle?: OptionalUnrestrictedDouble,
        ) -> DOMMatrix = geometry_interfaces::matrix_rotate_axis_angle_self;
        method skewXSelf(sx?: OptionalUnrestrictedDouble) -> DOMMatrix = geometry_interfaces::matrix_skew_x_self;
        method skewYSelf(sy?: OptionalUnrestrictedDouble) -> DOMMatrix = geometry_interfaces::matrix_skew_y_self;
        method invertSelf() -> DOMMatrix = geometry_interfaces::matrix_invert_self;
        #[exposed(Window)]
        method setMatrixValue(transformList: DomString) -> DOMMatrix = geometry_interfaces::matrix_set_matrix_value;
    }

    // Geometry's rects: what the layout gives script. No constructors or
    // `toJSON()` yet.
    #[exposed(Window, Worker)]
    interface DOMRectReadOnly [type = dom::DomRect] {
        constructor(
            x?: OptionalUnrestrictedDouble,
            y?: OptionalUnrestrictedDouble,
            width?: OptionalUnrestrictedDouble,
            height?: OptionalUnrestrictedDouble,
        ) = geometry::construct_read_only_rect;
        #[static_method]
        method fromRect(other?: DOMRectInit) -> DOMRectReadOnly = geometry::read_only_rect_from_rect;
        attribute x: UnrestrictedDouble, get = geometry::x;
        attribute y: UnrestrictedDouble, get = geometry::y;
        attribute width: UnrestrictedDouble, get = geometry::width;
        attribute height: UnrestrictedDouble, get = geometry::height;
        attribute top: UnrestrictedDouble, get = geometry::top;
        attribute right: UnrestrictedDouble, get = geometry::right;
        attribute bottom: UnrestrictedDouble, get = geometry::bottom;
        attribute left: UnrestrictedDouble, get = geometry::left;
        method toJSON() -> DictionaryOut = geometry::to_json;
    }

    // Its own `x`, `y`, `width` and `height` are settable.
    #[exposed(Window, Worker)]
    interface DOMRect : DOMRectReadOnly [type = dom::DomRect] {
        constructor(
            x?: OptionalUnrestrictedDouble,
            y?: OptionalUnrestrictedDouble,
            width?: OptionalUnrestrictedDouble,
            height?: OptionalUnrestrictedDouble,
        ) = geometry::construct_rect;
        #[static_method]
        method fromRect(other?: DOMRectInit) -> DOMRect = geometry::rect_from_rect;
        attribute x: UnrestrictedDouble, get = geometry::x, set = geometry::set_x;
        attribute y: UnrestrictedDouble, get = geometry::y, set = geometry::set_y;
        attribute width: UnrestrictedDouble, get = geometry::width, set = geometry::set_width;
        attribute height: UnrestrictedDouble, get = geometry::height, set = geometry::set_height;
    }

    // Its members unrestricted doubles, 0 if missing.
    dictionary DOMRectInit {
        x: Option<f64> = None,
        y: Option<f64> = None,
        width: Option<f64> = None,
        height: Option<f64> = None,
    }

    // `getClientRects`'s: not `iterable<T>`, only `@@iterator`, as WebIDL
    // gives any interface with an indexed getter and a `length`.
    interface DOMRectList [type = dom::DomRectList] {
        attribute length: u32, get = geometry::rect_list_length;
        #[indexed]
        method item(index: u32) -> Option<DOMRect> = geometry::rect_list_item;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary CaretPositionFromPointOptions {
        shadowRoots: Option<ShadowRootListArg<T::Node>> = None,
    }

    interface CaretPosition [type = dom::CaretPosition] {
        attribute offsetNode: Option<Node>, get = caret_position::offset_node;
        attribute offset: u32, get = caret_position::offset;
        method getClientRect() -> Option<DOMRect> = caret_position::get_client_rect;
    }

    interface CharacterData : Node [] {
        attribute data: LegacyNullToEmptyString, get = character_data::data, set = character_data::set_data;
        // WebIDL `unsigned long`.
        attribute length: u32, get = character_data::length;
        // Offsets and counts WebIDL `unsigned long`, in UTF-16 code units.
        method substringData(offset: u32, count: u32) -> DomString = character_data::substring_data;
        method appendData(data: DomString) = character_data::append_data;
        method insertData(offset: u32, data: DomString) = character_data::insert_data;
        method deleteData(offset: u32, count: u32) = character_data::delete_data;
        method replaceData(offset: u32, count: u32, data: DomString) = character_data::replace_data;
        // `NonDocumentTypeChildNode`'s.
        attribute previousElementSibling: Option<Element>, get = child_node::previous_element_sibling;
        attribute nextElementSibling: Option<Element>, get = child_node::next_element_sibling;
        // `ChildNode`'s.
        #[ce_reactions]
        #[unscopable]
        method before(nodes?: NodesOrStrings) = child_node::before;
        #[ce_reactions]
        #[unscopable]
        method after(nodes?: NodesOrStrings) = child_node::after;
        #[ce_reactions]
        #[unscopable]
        method replaceWith(nodes?: NodesOrStrings) = child_node::replace_with;
        #[ce_reactions]
        #[unscopable]
        method remove() = child_node::remove;
    }

    interface Text : CharacterData [Text] {
        #[window]
        constructor(data?: OptionalString) = character_data::construct_text;
        method splitText(offset: u32) -> NewObject<Text> = character_data::split_text;
        attribute wholeText: DomString, get = character_data::whole_text;
        // `Slottable`'s.
        attribute assignedSlot: Option<HTMLSlotElement>, get = slot::assigned_slot;
    }

    interface Attr : Node [Attr] {
        attribute namespaceURI: Option<DomString>, get = attr::namespace_uri;
        attribute prefix: Option<DomString>, get = attr::prefix;
        attribute localName: DomString, get = attr::local_name;
        attribute name: DomString, get = attr::name;
        #[ce_reactions]
        attribute value: DomString, get = attr::value, set = attr::set_value;
        attribute ownerElement: Option<Element>, get = attr::owner_element;
        attribute specified: bool, get = attr::specified;
    }

    // `[LegacyUnenumerableNamedProperties]`: its names aren't own keys.
    interface NamedNodeMap [type = dom::NamedNodeMap] {
        // WebIDL `unsigned long`.
        attribute length: u32, get = attr::map_length;
        #[indexed]
        method item(index: u32) -> Option<Attr> = attr::map_item;
        method getNamedItem(qualifiedName: DomString) -> Option<Attr> = attr::get_named_item;
        #[named(getter)]
        method namedGetter(qualifiedName: DomString) -> Option<Attr> = attr::get_named_item;
        method getNamedItemNS(namespace: Option<DomString>, localName: DomString) -> Option<Attr> =
            attr::get_named_item_ns;
        #[ce_reactions]
        method setNamedItem(attr: Attr) -> Option<Attr> = attr::set_named_item;
        #[ce_reactions]
        method setNamedItemNS(attr: Attr) -> Option<Attr> = attr::set_named_item;
        #[ce_reactions]
        method removeNamedItem(qualifiedName: DomString) -> Attr = attr::remove_named_item;
        #[ce_reactions]
        method removeNamedItemNS(namespace: Option<DomString>, localName: DomString) -> Attr =
            attr::remove_named_item_ns;
    }

    interface DOMParser [type = dom::DomParser] {
        #[window]
        constructor() = attr::construct_dom_parser;
        // `DOMParserSupportedType`, as a string (`attr::parse_from_string`).
        method parseFromString(string: DomString, r#type: DomString) -> Document = attr::parse_from_string;
    }

    // A callback interface without constants.
    callback XPathNSResolver;

    interface XPathEvaluator [type = dom::XPathEvaluator] {
        constructor() = xpath::construct_xpath_evaluator;
        #[calls_script]
        #[first(xpath::create_expression_first)]
        method createExpression(expression: DomString, resolver?: Option<XPathNSResolver>) -> XPathExpression =
            xpath::create_expression;
        method createNSResolver(nodeResolver: Node) -> Node = xpath::create_ns_resolver;
        #[calls_script]
        #[first(xpath::evaluate_first)]
        method evaluate(
            expression: DomString,
            contextNode: Node,
            resolver?: Option<XPathNSResolver>,
            r#type?: u16,
            inResult?: UnusedObject,
        ) -> XPathResult = xpath::evaluate_with;
    }

    interface XPathExpression [type = dom::XPathExpression] {
        method evaluate(contextNode: Node, r#type?: u16, inResult?: UnusedObject) -> XPathResult =
            xpath::evaluate_expression;
    }

    interface XPathResult [type = dom::XPathResult] {
        const ANY_TYPE: u32 = 0;
        const NUMBER_TYPE: u32 = 1;
        const STRING_TYPE: u32 = 2;
        const BOOLEAN_TYPE: u32 = 3;
        const UNORDERED_NODE_ITERATOR_TYPE: u32 = 4;
        const ORDERED_NODE_ITERATOR_TYPE: u32 = 5;
        const UNORDERED_NODE_SNAPSHOT_TYPE: u32 = 6;
        const ORDERED_NODE_SNAPSHOT_TYPE: u32 = 7;
        const ANY_UNORDERED_NODE_TYPE: u32 = 8;
        const FIRST_ORDERED_NODE_TYPE: u32 = 9;
        attribute resultType: u32, get = xpath::result_type;
        attribute numberValue: f64, get = xpath::number_value;
        attribute stringValue: DomString, get = xpath::string_value;
        attribute booleanValue: bool, get = xpath::boolean_value;
        attribute singleNodeValue: Option<Node>, get = xpath::single_node_value;
        attribute invalidIteratorState: bool, get = xpath::invalid_iterator_state;
        attribute snapshotLength: u32, get = xpath::snapshot_length;
        method iterateNext() -> Option<Node> = xpath::iterate_next;
        method snapshotItem(index: u32) -> Option<Node> = xpath::snapshot_item;
    }

    interface XMLSerializer [type = dom::XmlSerializer] {
        constructor() = attr::construct_xml_serializer;
        method serializeToString(root: Node) -> DomString = attr::serialize_to_string;
    }

    interface CDATASection : Text [] {}

    interface AbstractRange [type = dom::Range] {
        attribute startContainer: Node, get = range::start_container;
        attribute startOffset: u32, get = range::start_offset;
        attribute endContainer: Node, get = range::end_container;
        attribute endOffset: u32, get = range::end_offset;
        attribute collapsed: bool, get = range::collapsed;
    }

    interface StaticRange : AbstractRange [type = dom::Range] {
        constructor(init: StaticRangeInitArg) = range::construct_static;
    }

    interface Range : AbstractRange [type = dom::Range] {
        #[window]
        constructor() = range::construct;
        const START_TO_START: u32 = 0;
        const START_TO_END: u32 = 1;
        const END_TO_END: u32 = 2;
        const END_TO_START: u32 = 3;
        attribute commonAncestorContainer: Node, get = range::common_ancestor_container;
        method setStart(node: Node, offset: u32) = range::set_start;
        method setEnd(node: Node, offset: u32) = range::set_end;
        method setStartBefore(node: Node) = range::set_start_before;
        method setStartAfter(node: Node) = range::set_start_after;
        method setEndBefore(node: Node) = range::set_end_before;
        method setEndAfter(node: Node) = range::set_end_after;
        method collapse(toStart?: Option<bool>) = range::collapse;
        method selectNode(node: Node) = range::select_node;
        method selectNodeContents(node: Node) = range::select_node_contents;
        method compareBoundaryPoints(how: u16, sourceRange: Range) -> i16 = range::compare_boundary_points;
        #[ce_reactions]
        method deleteContents() = range::delete_contents;
        #[ce_reactions]
        method extractContents() -> NewObject<DocumentFragment> = range::extract_contents;
        #[ce_reactions]
        method cloneContents() -> NewObject<DocumentFragment> = range::clone_contents;
        #[ce_reactions]
        method insertNode(node: Node) = range::insert_node;
        #[ce_reactions]
        method surroundContents(newParent: Node) = range::surround_contents;
        // HTML's (DOM Parsing's).
        #[ce_reactions]
        method createContextualFragment(string: DomString) -> NewObject<DocumentFragment> =
            range::create_contextual_fragment;

        method cloneRange() -> Range = range::clone_range;
        method detach() = range::detach;
        method isPointInRange(node: Node, offset: u32) -> bool = range::is_point_in_range;
        method comparePoint(node: Node, offset: u32) -> i16 = range::compare_point;
        method intersectsNode(node: Node) -> bool = range::intersects_node;
        // Its stringifier.
        method toString() -> DomString = range::to_string;
        // CSSOM View's.
        method getClientRects() -> DOMRectList = range::get_client_rects;
        method getBoundingClientRect() -> DOMRect = range::get_bounding_client_rect;
    }

    // A callback interface with constants: its legacy callback interface
    // object has them.
    callback NodeFilter {
        const FILTER_ACCEPT: u32 = 1;
        const FILTER_REJECT: u32 = 2;
        const FILTER_SKIP: u32 = 3;
        const SHOW_ALL: u32 = 0xFFFF_FFFF;
        const SHOW_ELEMENT: u32 = 0x1;
        const SHOW_ATTRIBUTE: u32 = 0x2;
        const SHOW_TEXT: u32 = 0x4;
        const SHOW_CDATA_SECTION: u32 = 0x8;
        const SHOW_ENTITY_REFERENCE: u32 = 0x10;
        const SHOW_ENTITY: u32 = 0x20;
        const SHOW_PROCESSING_INSTRUCTION: u32 = 0x40;
        const SHOW_COMMENT: u32 = 0x80;
        const SHOW_DOCUMENT: u32 = 0x100;
        const SHOW_DOCUMENT_TYPE: u32 = 0x200;
        const SHOW_DOCUMENT_FRAGMENT: u32 = 0x400;
        const SHOW_NOTATION: u32 = 0x800;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary GetComposedRangesOptions {
        shadowRoots: Option<ShadowRootListArg<T::Node>> = None,
    }

    interface Selection [type = dom::Selection] {
        attribute anchorNode: Option<Node>, get = selection::anchor_node;
        attribute anchorOffset: u32, get = selection::anchor_offset;
        attribute focusNode: Option<Node>, get = selection::focus_node;
        attribute focusOffset: u32, get = selection::focus_offset;
        attribute isCollapsed: bool, get = selection::is_collapsed;
        attribute rangeCount: u32, get = selection::range_count;
        attribute r#type: DomString, get = selection::selection_type;
        attribute direction: DomString, get = selection::direction;
        method getRangeAt(index: u32) -> Range = selection::get_range_at;
        #[front]
        method getComposedRanges(options?: GetComposedRangesOptions) -> Sequence<StaticRange> =
            selection::get_composed_ranges;
        // A method that puts the selection in an editing host gives it the
        // focus, out of its operation.
        #[then_script]
        method addRange(range: Range) = selection::add_range;
        method removeRange(range: Range) = selection::remove_range;
        method removeAllRanges() = selection::remove_all_ranges;
        method empty() = selection::remove_all_ranges;
        #[then_script]
        method collapse(node: Option<Node>, offset?: u32) = selection::collapse;
        #[then_script]
        method setPosition(node: Option<Node>, offset?: u32) = selection::collapse;
        #[then_script]
        method collapseToStart() = selection::collapse_to_start;
        #[then_script]
        method collapseToEnd() = selection::collapse_to_end;
        #[then_script]
        method extend(node: Node, offset?: u32) = selection::extend;
        #[then_script]
        method setBaseAndExtent(anchorNode: Node, anchorOffset: u32, focusNode: Node, focusOffset: u32) =
            selection::set_base_and_extent;
        #[then_script]
        method selectAllChildren(node: Node) = selection::select_all_children;
        #[ce_reactions]
        method deleteFromDocument() = selection::delete_from_document;
        method containsNode(node: Node, allowPartialContainment?: Option<bool>) -> bool = selection::contains_node;
        method modify(
            alter?: OptionalString,
            direction?: OptionalString,
            granularity?: OptionalString,
        ) = selection::modify;
        // Its stringifier.
        method toString() -> DomString = selection::to_string;
    }

    interface NodeIterator [type = dom::NodeIterator] {
        attribute root: Node, get = traversal::node_iterator_root;
        attribute referenceNode: Node, get = traversal::reference_node;
        attribute pointerBeforeReferenceNode: bool, get = traversal::pointer_before_reference_node;
        attribute whatToShow: u32, get = traversal::node_iterator_what_to_show;
        attribute filter: AnyOrNull, get = traversal::node_iterator_filter;
        #[calls_script]
        #[first(traversal::next_node_first)]
        method nextNode() -> Option<Node> = traversal::next_node;
        #[calls_script]
        #[first(traversal::previous_node_first)]
        method previousNode() -> Option<Node> = traversal::previous_node;
        method detach() = traversal::detach;
    }

    interface TreeWalker [type = dom::TreeWalker] {
        attribute root: Node, get = traversal::tree_walker_root;
        attribute whatToShow: u32, get = traversal::tree_walker_what_to_show;
        attribute filter: AnyOrNull, get = traversal::tree_walker_filter;
        attribute currentNode: Node, get = traversal::current_node, set = traversal::set_current_node;
        #[calls_script]
        #[first(traversal::parent_node_first)]
        method parentNode() -> Option<Node> = traversal::parent_node;
        #[calls_script]
        #[first(traversal::first_child_first)]
        method firstChild() -> Option<Node> = traversal::first_child;
        #[calls_script]
        #[first(traversal::last_child_first)]
        method lastChild() -> Option<Node> = traversal::last_child;
        #[calls_script]
        #[first(traversal::previous_sibling_first)]
        method previousSibling() -> Option<Node> = traversal::previous_sibling;
        #[calls_script]
        #[first(traversal::next_sibling_first)]
        method nextSibling() -> Option<Node> = traversal::next_sibling;
        #[calls_script]
        #[first(traversal::walker_previous_node_first)]
        method previousNode() -> Option<Node> = traversal::walker_previous_node;
        #[calls_script]
        #[first(traversal::walker_next_node_first)]
        method nextNode() -> Option<Node> = traversal::walker_next_node;
    }

    interface XMLDocument : Document [] {}

    interface Comment : CharacterData [Comment] {
        #[window]
        constructor(data?: OptionalString) = character_data::construct_comment;
    }

    interface ProcessingInstruction : CharacterData [ProcessingInstruction] {
        attribute target: DomString, get = document_type::name;
        // CSSOM `LinkStyle` mixin (for prolog `<?xml-stylesheet?>` PIs).
        attribute sheet: Option<CSSStyleSheet>, get = css_style_sheet::sheet;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary TextDecoderOptions {
        fatal: bool = false,
        ignoreBOM: bool = false,
    }

    dictionary TextDecodeOptions {
        stream: bool = false,
    }

    #[exposed(Window, Worker)]
    interface TextDecoder [type = dom::TextDecoder] {
        constructor(label?: OptionalString, options?: TextDecoderOptions) =
            text_encoding::construct_decoder;
        attribute encoding: DomString, get = text_encoding::decoder_encoding;
        attribute fatal: bool, get = text_encoding::decoder_fatal;
        attribute ignoreBOM: bool, get = text_encoding::decoder_ignore_bom;
        method decode(input?: Option<AllowSharedBufferSource>, options?: TextDecodeOptions) -> DomString =
            text_encoding::decode;
    }

    #[exposed(Window, Worker)]
    interface TextEncoder [type = dom::TextEncoder] {
        constructor() = text_encoding::construct_encoder;
        attribute encoding: DomString, get = text_encoding::encoder_encoding;
        method encode(input?: OptionalString) -> NewUint8Array = text_encoding::encode;
        method encodeInto(source: DomString, destination: AllowSharedUint8Array) -> EncodeIntoWritten =
            text_encoding::encode_into;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary FormDataEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        formData: Option<FormDataObject<T::Node>> = None,
    }

    interface FormDataEvent : Event [type = FormDataEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict: FormDataEventInit) =
            form_data::construct_event;
        attribute formData: FormData, get = form_data::event_form_data;
    }

    #[exposed(Window, Worker)]
    interface FormData [type = dom::FormData] {
        #[calls_script]
        constructor(
            form?: OptionalInterface<HTMLFormElement>,
            submitter?: Option<HTMLElement>,
        ) = form_data::construct;
        method append(name: DomString, value: DomString) = form_data::append_string;
        method append(name: DomString, blobValue: Blob, filename?: OptionalString) =
            form_data::append_blob;
        method delete(name: DomString) = form_data::delete;
        method get(name: DomString) -> FormDataEntryValue = form_data::get;
        method getAll(name: DomString) -> FormDataEntryValues = form_data::get_all;
        method has(name: DomString) -> bool = form_data::has;
        method set(name: DomString, value: DomString) = form_data::set_string;
        method set(name: DomString, blobValue: Blob, filename?: OptionalString) =
            form_data::set_blob;
        #[pairs]
        method iterableEntry(index: u32) -> FormDataEntryValues = form_data::pair;
    }

    dictionary SubmitEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        submitter: Option<SubmitterObject<T::Node>> = None,
    }

    interface SubmitEvent : Event [type = SubmitEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: SubmitEventInit) =
            forms::construct_submit_event;
        attribute submitter: Option<HTMLElement>, get = forms::submit_event_submitter;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary ToggleEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        oldState: String = String::new(),
        newState: String = String::new(),
        source: Option<ToggleSourceObject<T::Node>> = None,
    }

    interface ToggleEvent : Event [type = ToggleEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: ToggleEventInit) =
            dialog::construct_toggle_event;
        attribute oldState: DomString, get = dialog::toggle_event_old_state;
        attribute newState: DomString, get = dialog::toggle_event_new_state;
        attribute source: Option<Element>, get = dialog::toggle_event_source;
    }

    #[exposed(Window, Worker)]
    interface DOMStringList [type = dom::DomStringList] {
        attribute length: u32, get = indexed_db::string_list_length;
        #[indexed]
        method item(index: u32) -> IdbOptUtf16 = indexed_db::string_list_item;
        method contains(string: IdbUtf16) -> bool = indexed_db::string_list_contains;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary IDBVersionChangeEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        oldVersion: f64 = 0.0,
        newVersion: Option<NullableNumber> = None,
    }

    #[exposed(Window, Worker)]
    interface IDBVersionChangeEvent : Event [type = IdbVersionChangeEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: IDBVersionChangeEventInit) =
            indexed_db::construct_version_change_event;
        attribute oldVersion: f64, get = indexed_db::version_change_old_version;
        attribute newVersion: Option<f64>, get = indexed_db::version_change_new_version;
    }

    #[exposed(Window, Worker)]
    interface IDBKeyRange [type = dom::IdbKeyRange] {
        attribute lower: IdbKeyRangeBound, get = indexed_db::key_range_lower;
        attribute upper: IdbKeyRangeBound, get = indexed_db::key_range_upper;
        attribute lowerOpen: bool, get = indexed_db::key_range_lower_open;
        attribute upperOpen: bool, get = indexed_db::key_range_upper_open;
        #[static_method]
        method only(value: IdbKeyArg) -> IDBKeyRange = indexed_db::key_range_only;
        #[static_method]
        method lowerBound(lower: IdbKeyArg, open?: bool) -> IDBKeyRange =
            indexed_db::key_range_lower_bound;
        #[static_method]
        method upperBound(upper: IdbKeyArg, open?: bool) -> IDBKeyRange =
            indexed_db::key_range_upper_bound;
        #[static_method]
        method bound(
            lower: IdbKeyArg,
            upper: IdbKeyArg,
            lowerOpen?: bool,
            upperOpen?: bool
        ) -> IDBKeyRange = indexed_db::key_range_bound;
        method includes(key: IdbKeyArg) -> bool = indexed_db::key_range_includes;
    }

    #[exposed(Window, Worker)]
    interface IDBRequest : EventTarget [type = IdbRequestObject] {
        attribute result: IdbRequestResult, get = indexed_db::request_result;
        attribute error: IdbDomError, get = indexed_db::request_error;
        attribute source: IdbRequestSource, get = indexed_db::request_source;
        attribute transaction: Option<IDBTransaction>, get = indexed_db::request_transaction;
        attribute readyState: DomString, get = indexed_db::request_ready_state;
        #[front]
        attribute onsuccess: EventHandler,
            get = handlers::port_handler::<{ event_type::SUCCESS }>,
            set = handlers::set_port_handler::<_, { event_type::SUCCESS }>;
        #[front]
        attribute onerror: EventHandler,
            get = handlers::port_handler::<{ event_type::ERROR }>,
            set = handlers::set_port_handler::<_, { event_type::ERROR }>;
    }

    #[exposed(Window, Worker)]
    interface IDBOpenDBRequest : IDBRequest [type = IdbOpenDbRequestObject] {
        #[front]
        attribute onblocked: EventHandler,
            get = handlers::port_handler::<{ event_type::BLOCKED }>,
            set = handlers::set_port_handler::<_, { event_type::BLOCKED }>;
        #[front]
        attribute onupgradeneeded: EventHandler,
            get = handlers::port_handler::<{ event_type::UPGRADENEEDED }>,
            set = handlers::set_port_handler::<_, { event_type::UPGRADENEEDED }>;
    }

    #[exposed(Window, Worker)]
    interface IDBFactory [type = dom::IdbFactory] {
        #[front]
        method open(name: IdbUtf16, version?: IdbEnforceRangeU64) -> IDBOpenDBRequest =
            indexed_db::factory_open;
        #[front]
        method deleteDatabase(name: IdbUtf16) -> IDBOpenDBRequest =
            indexed_db::factory_delete_database;
        #[front]
        method databases() -> IdbDatabasesPromise = indexed_db::factory_databases;
        method cmp(first: IdbKeyArg, second: IdbKeyArg) -> i32 = indexed_db::factory_cmp;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary IDBObjectStoreParameters {
        keyPath: Option<IdbKeyPathMember> = None,
        autoIncrement: bool = false,
    }

    dictionary IDBTransactionOptions {
        durability: Option<String> = None,
    }

    #[exposed(Window, Worker)]
    interface IDBDatabase : EventTarget [type = IdbDatabaseObject] {
        attribute name: IdbUtf16, get = indexed_db::database_name;
        attribute version: f64, get = indexed_db::database_version;
        attribute objectStoreNames: DOMStringList, get = indexed_db::database_object_store_names;
        #[front]
        method transaction(
            storeNames: IdbStoreNames,
            mode?: OptionalString,
            options?: IDBTransactionOptions
        ) -> IDBTransaction = indexed_db::database_transaction;
        #[front]
        method close() = indexed_db::database_close;
        #[front]
        method createObjectStore(
            name: IdbUtf16,
            options?: IDBObjectStoreParameters
        ) -> IDBObjectStore = indexed_db::database_create_object_store;
        #[front]
        method deleteObjectStore(name: IdbUtf16) = indexed_db::database_delete_object_store;
        #[front]
        attribute onabort: EventHandler,
            get = handlers::port_handler::<{ event_type::ABORT }>,
            set = handlers::set_port_handler::<_, { event_type::ABORT }>;
        #[front]
        attribute onclose: EventHandler,
            get = handlers::port_handler::<{ event_type::CLOSE }>,
            set = handlers::set_port_handler::<_, { event_type::CLOSE }>;
        #[front]
        attribute onerror: EventHandler,
            get = handlers::port_handler::<{ event_type::ERROR }>,
            set = handlers::set_port_handler::<_, { event_type::ERROR }>;
        #[front]
        attribute onversionchange: EventHandler,
            get = handlers::port_handler::<{ event_type::VERSIONCHANGE }>,
            set = handlers::set_port_handler::<_, { event_type::VERSIONCHANGE }>;
    }

    #[exposed(Window, Worker)]
    interface IDBTransaction : EventTarget [type = IdbTransactionObject] {
        attribute objectStoreNames: DOMStringList,
            get = indexed_db::transaction_object_store_names;
        attribute mode: DomString, get = indexed_db::transaction_mode;
        attribute durability: DomString, get = indexed_db::transaction_durability;
        attribute db: IDBDatabase, get = indexed_db::transaction_db;
        attribute error: IdbDomError, get = indexed_db::transaction_error;
        method objectStore(name: IdbUtf16) -> IDBObjectStore = indexed_db::transaction_object_store;
        #[front]
        method commit() = indexed_db::transaction_commit;
        #[front]
        method abort() = indexed_db::transaction_abort;
        #[front]
        attribute onabort: EventHandler,
            get = handlers::port_handler::<{ event_type::ABORT }>,
            set = handlers::set_port_handler::<_, { event_type::ABORT }>;
        #[front]
        attribute oncomplete: EventHandler,
            get = handlers::port_handler::<{ event_type::COMPLETE }>,
            set = handlers::set_port_handler::<_, { event_type::COMPLETE }>;
        #[front]
        attribute onerror: EventHandler,
            get = handlers::port_handler::<{ event_type::ERROR }>,
            set = handlers::set_port_handler::<_, { event_type::ERROR }>;
    }

    #[exposed(Window, Worker)]
    interface IDBObjectStore [type = dom::IdbObjectStore] {
        #[front]
        attribute name: IdbUtf16,
            get = indexed_db::object_store_name,
            set = indexed_db::object_store_set_name;
        attribute keyPath: IdbKeyPathRet, get = indexed_db::object_store_key_path;
        attribute indexNames: DOMStringList, get = indexed_db::object_store_index_names;
        attribute transaction: IDBTransaction, get = indexed_db::object_store_transaction;
        attribute autoIncrement: bool, get = indexed_db::object_store_auto_increment;
        #[front]
        method put(value: IdbPutInput) -> IDBRequest = indexed_db::object_store_put;
        #[front]
        method add(value: IdbPutInput) -> IDBRequest = indexed_db::object_store_add;
        #[front]
        method delete(query: IdbQueryArg) -> IDBRequest = indexed_db::object_store_delete;
        #[front]
        method clear() -> IDBRequest = indexed_db::object_store_clear;
        #[front]
        method get(query: IdbQueryArg) -> IDBRequest = indexed_db::object_store_get;
        #[front]
        method getKey(query: IdbQueryArg) -> IDBRequest = indexed_db::object_store_get_key;
        #[front]
        method getAll(query?: IdbOptQueryArg, count?: IdbEnforceRangeU32) -> IDBRequest =
            indexed_db::object_store_get_all;
        #[front]
        method getAllKeys(query?: IdbOptQueryArg, count?: IdbEnforceRangeU32) -> IDBRequest =
            indexed_db::object_store_get_all_keys;
        #[front]
        method count(query?: IdbOptQueryArg) -> IDBRequest = indexed_db::object_store_count;
        #[front]
        method createIndex(
            name: IdbUtf16,
            keyPath: IdbReqKeyPathArg,
            options?: IDBIndexParameters
        ) -> IDBIndex = indexed_db::object_store_create_index;
        #[front]
        method deleteIndex(name: IdbUtf16) = indexed_db::object_store_delete_index;
        method index(name: IdbUtf16) -> IDBIndex = indexed_db::object_store_index;
        #[front]
        method openCursor(
            query?: IdbOptQueryArg,
            direction?: OptionalString
        ) -> IDBRequest = indexed_db::object_store_open_cursor;
        #[front]
        method openKeyCursor(
            query?: IdbOptQueryArg,
            direction?: OptionalString
        ) -> IDBRequest = indexed_db::object_store_open_key_cursor;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary IDBIndexParameters {
        unique: bool = false,
        multiEntry: bool = false,
    }

    #[exposed(Window, Worker)]
    interface IDBIndex [type = dom::IdbIndex] {
        #[front]
        attribute name: IdbUtf16,
            get = indexed_db::index_name,
            set = indexed_db::index_set_name;
        attribute objectStore: IDBObjectStore, get = indexed_db::index_object_store;
        attribute keyPath: IdbKeyPathRet, get = indexed_db::index_key_path;
        attribute multiEntry: bool, get = indexed_db::index_multi_entry;
        attribute unique: bool, get = indexed_db::index_unique;
        #[front]
        method get(query: IdbQueryArg) -> IDBRequest = indexed_db::index_get;
        #[front]
        method getKey(query: IdbQueryArg) -> IDBRequest = indexed_db::index_get_key;
        #[front]
        method getAll(query?: IdbOptQueryArg, count?: IdbEnforceRangeU32) -> IDBRequest =
            indexed_db::index_get_all;
        #[front]
        method getAllKeys(query?: IdbOptQueryArg, count?: IdbEnforceRangeU32) -> IDBRequest =
            indexed_db::index_get_all_keys;
        #[front]
        method count(query?: IdbOptQueryArg) -> IDBRequest = indexed_db::index_count;
        #[front]
        method openCursor(
            query?: IdbOptQueryArg,
            direction?: OptionalString
        ) -> IDBRequest = indexed_db::index_open_cursor;
        #[front]
        method openKeyCursor(
            query?: IdbOptQueryArg,
            direction?: OptionalString
        ) -> IDBRequest = indexed_db::index_open_key_cursor;
    }

    #[exposed(Window, Worker)]
    interface IDBCursor [type = dom::IdbCursor] {
        attribute source: IdbCursorSource, get = indexed_db::cursor_source;
        attribute direction: DomString, get = indexed_db::cursor_direction;
        attribute key: IdbCursorKey, get = indexed_db::cursor_key;
        attribute primaryKey: IdbCursorPrimaryKey, get = indexed_db::cursor_primary_key;
        attribute request: IDBRequest, get = indexed_db::cursor_request;
        #[front]
        method advance(count: IdbReqEnforceRangeU32) = indexed_db::cursor_advance;
        #[front]
        method r#continue(key?: IdbOptKeyArg) = indexed_db::cursor_continue;
        #[front]
        method continuePrimaryKey(key: IdbKeyArg, primaryKey: IdbKeyArg) =
            indexed_db::cursor_continue_primary_key;
        #[front]
        method update(value: IdbCursorUpdateInput) -> IDBRequest = indexed_db::cursor_update;
        #[front]
        method delete() -> IDBRequest = indexed_db::cursor_delete;
    }

    #[exposed(Window, Worker)]
    interface IDBCursorWithValue : IDBCursor [type = IdbCursorWithValueObject] {
        attribute value: IdbCursorValue, get = indexed_db::cursor_value;
    }

    // CSS Font Loading Level 3 (Window-only, JS-only).
    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary FontFaceDescriptors {
        display: String = String::from("auto"),
        stretch: String = String::from("normal"),
        style: String = String::from("normal"),
        unicodeRange: String = String::from("U+0-10FFFF"),
        weight: String = String::from("normal"),
    }

    interface FontFace [type = dom::FontFace] {
        #[window]
        constructor(
            family: DomString,
            source: FontFaceSourceArg,
            descriptors?: FontFaceDescriptors,
        ) = font_loading::construct_font_face;
        attribute family: DomString, get = font_loading::family, set = font_loading::set_family;
        attribute style: DomString, get = font_loading::style, set = font_loading::set_style;
        attribute weight: DomString, get = font_loading::weight, set = font_loading::set_weight;
        attribute stretch: DomString, get = font_loading::stretch, set = font_loading::set_stretch;
        attribute unicodeRange: DomString, get = font_loading::unicode_range, set = font_loading::set_unicode_range;
        attribute display: DomString, get = font_loading::display, set = font_loading::set_display;
        attribute status: DomString, get = font_loading::status;
        attribute loaded: PromiseOfFontFace, get = font_loading::loaded;
        method load() -> PromiseOfFontFace = font_loading::load;
    }

    interface FontFaceSet : EventTarget [type = FontFaceSetObject] {
        attribute size: u32, get = font_loading::set_size;
        method has(font: FontFace) -> bool = font_loading::set_has;
        method add(font: FontFace) -> FontFaceSet = font_loading::set_add;
        method delete(font: FontFace) -> bool = font_loading::set_delete;
        method clear() = font_loading::set_clear;
        #[front]
        attribute onloading: EventHandler, get = handlers::port_handler::<{ event_type::LOADING }>, set = handlers::set_port_handler::<_, { event_type::LOADING }>;
        #[front]
        attribute onloadingdone: EventHandler, get = handlers::port_handler::<{ event_type::LOADINGDONE }>, set = handlers::set_port_handler::<_, { event_type::LOADINGDONE }>;
        #[front]
        attribute onloadingerror: EventHandler, get = handlers::port_handler::<{ event_type::LOADINGERROR }>, set = handlers::set_port_handler::<_, { event_type::LOADINGERROR }>;
        method load(font: DomString, text?: OptionalString) -> PromiseOfFontFaces = font_loading::set_load;
        method check(font: DomString, text?: OptionalString) -> bool = font_loading::set_check;
        attribute ready: PromiseOfFontFaceSet, get = font_loading::set_ready;
        attribute status: DomString, get = font_loading::set_status;
        #[setlike]
        method setlikeEntry(index: u32) -> Option<FontFace> = font_loading::set_item;
    }

    dictionary FontFaceSetLoadEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        fontfaces: Option<FontFaceListArg<T::Node>> = None,
    }

    interface FontFaceSetLoadEvent : Event [type = FontFaceSetLoadEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: FontFaceSetLoadEventInit) =
            font_loading::construct_event;
        attribute fontfaces: FrozenArray<FontFace>, get = font_loading::event_fontfaces;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary CloseEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        code: u16 = 0,
        composed: bool = false,
        reason: String = String::new(),
        wasClean: bool = false,
    }

    #[exposed(Window, Worker)]
    interface CloseEvent : Event [type = CloseEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: CloseEventInit) =
            websocket::construct_close_event;
        attribute wasClean: bool, get = websocket::close_was_clean;
        attribute code: u16, get = websocket::close_code;
        attribute reason: DomString, get = websocket::close_reason;
    }

    #[exposed(Window, Worker)]
    interface WebSocket : EventTarget [type = WebSocketObject] {
        #[front]
        constructor(url: DomString, protocols?: WebSocketProtocolsArg) = websocket::construct;
        attribute url: DomString, get = websocket::url;
        const CONNECTING: u32 = 0;
        const OPEN: u32 = 1;
        const CLOSING: u32 = 2;
        const CLOSED: u32 = 3;
        attribute readyState: u16, get = websocket::ready_state;
        attribute bufferedAmount: f64, get = websocket::buffered_amount;
        #[front]
        attribute onopen: EventHandler, get = handlers::port_handler::<{ event_type::OPEN }>, set = handlers::set_port_handler::<_, { event_type::OPEN }>;
        #[front]
        attribute onerror: EventHandler, get = handlers::port_handler::<{ event_type::ERROR }>, set = handlers::set_port_handler::<_, { event_type::ERROR }>;
        #[front]
        attribute onclose: EventHandler, get = handlers::port_handler::<{ event_type::CLOSE }>, set = handlers::set_port_handler::<_, { event_type::CLOSE }>;
        attribute extensions: DomString, get = websocket::extensions;
        attribute protocol: DomString, get = websocket::protocol;
        method close(code?: OptionalClampedU16, reason?: EmptyStringDefault) = websocket::close;
        #[front]
        attribute onmessage: EventHandler, get = handlers::port_handler::<{ event_type::MESSAGE }>, set = handlers::set_port_handler::<_, { event_type::MESSAGE }>;
        attribute binaryType: DomString, get = websocket::binary_type, set = websocket::set_binary_type;
        #[front]
        method send(data: WebSocketSendData) = websocket::send;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary EventSourceInit {
        withCredentials: bool = false,
    }

    #[exposed(Window, Worker)]
    interface EventSource : EventTarget [type = EventSourceObject] {
        #[front]
        constructor(url: DomString, eventSourceInitDict?: EventSourceInit) =
            eventsource::construct;
        attribute url: DomString, get = eventsource::url;
        attribute withCredentials: bool, get = eventsource::with_credentials;
        const CONNECTING: u32 = 0;
        const OPEN: u32 = 1;
        const CLOSED: u32 = 2;
        attribute readyState: u16, get = eventsource::ready_state;
        #[front]
        attribute onopen: EventHandler, get = handlers::port_handler::<{ event_type::OPEN }>, set = handlers::set_port_handler::<_, { event_type::OPEN }>;
        #[front]
        attribute onmessage: EventHandler, get = handlers::port_handler::<{ event_type::MESSAGE }>, set = handlers::set_port_handler::<_, { event_type::MESSAGE }>;
        #[front]
        attribute onerror: EventHandler, get = handlers::port_handler::<{ event_type::ERROR }>, set = handlers::set_port_handler::<_, { event_type::ERROR }>;
        method close() = eventsource::close;
    }

    #[exposed(Window, Worker)]
    interface BroadcastChannel : EventTarget [type = BroadcastChannelObject] {
        #[front]
        constructor(name: DomString) = broadcast_channel::construct;
        attribute name: DomString, get = broadcast_channel::name;
        method postMessage(message: BroadcastMessage) = broadcast_channel::post_message;
        method close() = broadcast_channel::close;
        #[front]
        attribute onmessage: EventHandler, get = handlers::port_handler::<{ event_type::MESSAGE }>, set = handlers::set_port_handler::<_, { event_type::MESSAGE }>;
        #[front]
        attribute onmessageerror: EventHandler, get = handlers::port_handler::<{ event_type::MESSAGEERROR }>, set = handlers::set_port_handler::<_, { event_type::MESSAGEERROR }>;
    }

    interface DataTransfer [type = dom::DataTransfer] {
        constructor() = clipboard::construct_data_transfer;
        attribute dropEffect: DomString, get = clipboard::drop_effect, set = clipboard::set_drop_effect;
        attribute effectAllowed: DomString, get = clipboard::effect_allowed, set = clipboard::set_effect_allowed;
        attribute types: FrozenStrings, get = clipboard::types;
        method getData(format: DomString) -> DomString = clipboard::get_data;
        method setData(format: DomString, data: DomString) = clipboard::set_data;
        method clearData(format?: OptionalString) = clipboard::clear_data;
    }

    #[expect(non_snake_case, reason = "WebIDL's member names")]
    dictionary ClipboardEventInit {
        bubbles: bool = false,
        cancelable: bool = false,
        composed: bool = false,
        clipboardData: Option<DataTransferObject<T::Node>> = None,
    }

    interface ClipboardEvent : Event [type = ClipboardEventObject] {
        #[front]
        constructor(r#type: DomString, eventInitDict?: ClipboardEventInit) =
            clipboard::construct_event;
        attribute clipboardData: Option<DataTransfer>, get = clipboard::event_clipboard_data;
    }

    dictionary ReportingObserverOptions {
        types: Option<Vec<String>> = None,
        buffered: bool = false,
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface ReportBody [type = dom::ReportBody] {
        method toJSON() -> DictionaryOut = reporting::report_body_to_json;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface TestReportBody : ReportBody [type = TestReportBodyObject] {
        attribute message: DomString, get = reporting::test_report_body_message;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface CSPViolationReportBody : ReportBody [type = CspViolationReportBodyObject] {
        attribute documentURL: DomString, get = reporting::csp_document_url;
        attribute referrer: Option<DomString>, get = reporting::csp_referrer;
        attribute blockedURL: Option<DomString>, get = reporting::csp_blocked_url;
        attribute effectiveDirective: DomString, get = reporting::csp_effective_directive;
        attribute originalPolicy: DomString, get = reporting::csp_original_policy;
        attribute sourceFile: Option<DomString>, get = reporting::csp_source_file;
        attribute sample: Option<DomString>, get = reporting::csp_sample;
        attribute disposition: DomString, get = reporting::csp_disposition;
        attribute statusCode: u16, get = reporting::csp_status_code;
        attribute lineNumber: NullableU32, get = reporting::csp_line_number;
        attribute columnNumber: NullableU32, get = reporting::csp_column_number;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface COEPReportBody : ReportBody [type = CoepReportBodyObject] {
        attribute r#type: DomString, get = reporting::coep_type;
        attribute blockedURL: DomString, get = reporting::coep_blocked_url;
        attribute destination: Option<DomString>, get = reporting::coep_destination;
        attribute disposition: DomString, get = reporting::coep_disposition;
    }

    #[no_interface_object]
    #[exposed(Window, Worker)]
    interface Report [type = dom::Report] {
        attribute r#type: DomString, get = reporting::report_type;
        attribute url: DomString, get = reporting::report_url;
        attribute body: Option<ReportBody>, get = reporting::report_body;
        method toJSON() -> DictionaryOut = reporting::report_to_json;
    }

    #[exposed(Window, Worker)]
    interface ReportingObserver [type = dom::ReportingObserver] {
        #[front]
        constructor(
            callback: ReportingObserverCallback,
            options?: ReportingObserverOptions,
        ) = reporting::construct_observer;
        method observe() = reporting::observe;
        method disconnect() = reporting::disconnect;
        method takeRecords() -> Sequence<Report> = reporting::take_records;
    }
}
