//! A realm whose global is a window of the DOM (Blink's
//! `LocalWindowProxy::CreateContext`): its context made from `Window`'s
//! template, its global proxy wrapping a new `Window` of a new document,
//! the table's interface objects on it; and its timers run by the host's
//! clock.

use std::cell::Cell;
use std::rc::Rc;

use dom::Window;
use dom_api::ApiCx;
use elise::Persistent;

use crate::front::wrap_new_object;
use crate::listeners::Host;
use crate::state::{self, Scope};
use crate::templates;

/// The `NodeId` of a window realm's current `Document`, kept in a V8 context
/// slot so `CrossOrigin::may_access` can evaluate `same_origin_domain` even
/// after the realm's global proxy has been detached to a later document
/// (Blink's `LocalDOMWindow::GetSecurityOrigin` via creation context).
///
/// Uses `Rc` only because `rusty_v8::Context::set_slot` stores `Rc<T>`, and
/// is only read on the cross-origin slow path.
pub(crate) struct RealmDocument(Cell<dom::NodeId>);

pub(crate) fn realm_document(context: v8::Local<'_, v8::Context>) -> Option<dom::NodeId> {
    context.get_slot::<RealmDocument>().map(|slot| slot.0.get())
}

pub(crate) fn set_realm_document(context: v8::Local<'_, v8::Context>, id: dom::NodeId) {
    if let Some(slot) = context.get_slot::<RealmDocument>() {
        slot.0.set(id);
    } else {
        context.set_slot(Rc::new(RealmDocument(Cell::new(id))));
    }
}

/// A new realm of the isolate whose global is a new window, of a new HTML
/// document at `url`; its global proxy `proxy` if given (a window proxy
/// going on from a realm whose global it was, detached: HTML's
/// `WindowProxy`, Blink's `LocalWindowProxy`); with the cross-origin
/// isolated capability or not, and what that lets it have
/// (`conditional_features`). `scope` is in any context of the isolate (the
/// interfaces' templates are the isolate's, made in it at the first); the
/// new context is entered only here, the caller enters it to run script.
pub fn create_window_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    url: &str,
    proxy: Option<v8::Local<'s, v8::Object>>,
    cross_origin_isolated: bool,
    is_secure_context: bool,
) -> v8::Local<'s, v8::Context> {
    state::install(scope, templates::GlobalKind::Window);
    let index = dom_api::INTERFACES
        .iter()
        .position(|interface| interface.name == "Window")
        .expect("the table's Window");
    let template = {
        let mut scope = state::scope(scope).expect("installed");
        templates::template(&mut scope, index)
    };
    let global = template.instance_template(scope);
    let context = v8::Context::new(
        scope,
        v8::ContextOptions {
            global_template: Some(global),
            global_object: proxy.map(Into::into),
            ..Default::default()
        },
    );
    let scope = &mut v8::ContextScope::new(scope, context);
    let proxy = context.global(scope);
    let doc_id = {
        let mut scope = state::scope(scope).expect("installed");
        let (state, mut no_gc) = scope.state_mut();
        state.dom.mutate(|cx| {
            let document = cx.create_document(true);
            cx.set_document_url(document, url);
            let window = cx.create_window(document);
            let exec_context = cx.window_context(window);
            cx.set_context_cross_origin_isolated(exec_context, cross_origin_isolated);
            cx.set_context_is_secure_context(exec_context, is_secure_context);
            wrap_new_object(&mut no_gc, cx, proxy, window.into());
            cx.node_id(document)
        })
    };
    set_realm_document(context, doc_id);
    templates::install(
        scope,
        proxy,
        templates::GlobalKind::Window,
        is_secure_context,
    );
    update_cached_accessors(&mut state::scope(scope).expect("installed"), proxy);
    crate::window_properties::install_in_realm(&mut state::scope(scope).expect("installed"), proxy);
    install_queue_microtask(scope, proxy);
    install_report_error(scope, proxy);
    state::report(&mut state::scope(scope).expect("installed"));
    crate::conditional_features::install(scope, context);
    context
}

/// The global proxy of `window`, a window in another process (Blink's
/// `RemoteWindowProxy`): V8's remote context of the `Window` interface's
/// global template, which has no realm behind it, so every access goes to
/// the cross-origin interceptors (`cross_origin`). `proxy` is the global
/// proxy its browsing context had while its document was in this process,
/// if it did: V8 detaches it from that realm and it stays the same object
/// (HTML's `WindowProxy` is its browsing context's, wherever the document
/// is). It wraps `window`.
///
/// # Panics
///
/// If V8 makes no remote context: the template is the one every window's
/// realm is made of, whose access check handlers are set.
pub(crate) fn create_remote_window_proxy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: &Persistent<dom::RemoteWindow>,
    proxy: Option<v8::Local<'s, v8::Object>>,
) -> v8::Local<'s, v8::Object> {
    state::install(scope, templates::GlobalKind::Window);
    let index = dom_api::INTERFACES
        .iter()
        .position(|interface| interface.name == "Window")
        .expect("the table's Window");
    let template = {
        let mut scope = state::scope(scope).expect("installed");
        templates::template(&mut scope, index)
    };
    let global = template.instance_template(scope);
    let proxy = v8::Context::new_remote(scope, global, proxy.map(Into::into))
        .expect("a remote context of the window's template");
    let mut scope = state::scope(scope).expect("installed");
    let (state, mut no_gc) = scope.state_mut();
    state
        .dom
        .mutate(|cx| wrap_new_object(&mut no_gc, cx, proxy, window.get(cx.gc).into()));
    proxy
}

/// The accessors whose values V8 reads from a private property of the
/// global once it has one (Blink's `[CachedAccessor]`,
/// `V8PrivateProperty::CachedAccessor`): V8's inline caches can't keep an
/// API getter on the global object (its properties are a dictionary), so
/// without the property each read of a global `document` calls into the
/// getter through V8's runtime; with it, V8 loads it as data and its
/// optimizing compilers fold it in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CachedAccessor {
    /// `window`: the window proxy (Blink's `kWindowProxy`).
    WindowProxy,
    /// `document`: the window's document (Blink's `kWindowDocument`).
    WindowDocument,
}

impl CachedAccessor {
    /// The cached accessor that the getter of `interface`'s `member` is.
    pub(crate) const fn of(interface: &str, member: &str) -> Option<Self> {
        // As bytes: a constant function can't compare strings.
        match (interface.as_bytes(), member.as_bytes()) {
            (b"Window", b"window") => Some(Self::WindowProxy),
            (b"Window", b"document") => Some(Self::WindowDocument),
            _ => None,
        }
    }

    /// Its private property's key, the isolate's.
    pub(crate) fn key<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Private> {
        let name = templates::string(
            scope,
            match self {
                Self::WindowProxy => "machopo:cached-window-proxy",
                Self::WindowDocument => "machopo:cached-window-document",
            },
        );
        v8::Private::for_api(scope, Some(name))
    }
}

/// The values of `proxy`'s realm's cached accessors set as they are now:
/// the window proxy, and the window's document's wrapper (made if it has
/// none). As the realm is made, and again when its window gets another
/// document (Blink's `LocalWindowProxy::UpdateDocumentProperty`): V8 reads
/// the property instead of calling the getter, so a stale one would be the
/// old document.
pub(crate) fn update_cached_accessors(
    scope: &mut Scope<'_, '_, '_>,
    proxy: v8::Local<'_, v8::Object>,
) {
    let (document, interface) = {
        let (state, mut no_gc) = scope.state();
        state.dom.read(|cx| {
            let window = no_gc
                .unwrap::<Window>(cx.gc, proxy)
                .expect("a realm's window");
            let document = cx.window_document(window);
            (
                cx.root_object(document.into()),
                crate::front::interface_of(cx, document),
            )
        })
    };
    let wrapper = crate::front::wrapper_of(scope, &document, interface);
    let scope = scope.scope();
    for (cached, value) in [
        (CachedAccessor::WindowProxy, proxy),
        (CachedAccessor::WindowDocument, wrapper),
    ] {
        let key = cached.key(scope);
        proxy
            .set_private(scope, key, value.into())
            .expect("a private property of a global, set");
    }
}

/// The DOM's global that `context`'s global is (a window, a worker's
/// global), if it is one of the DOM's.
pub(crate) fn global_of(
    scope: &mut Scope<'_, '_, '_>,
    context: v8::Local<'_, v8::Context>,
) -> Option<dom::GlobalRoot> {
    let global = context.global(scope.scope());
    global_root(scope, global)
}

/// The DOM's global that `global`, a realm's global object, is.
pub(crate) fn global_root(
    scope: &mut Scope<'_, '_, '_>,
    global: v8::Local<'_, v8::Object>,
) -> Option<dom::GlobalRoot> {
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| {
        if let Some(window) = no_gc.unwrap::<Window>(cx.gc, global) {
            return Some(dom::GlobalRoot::Window(Persistent::new(cx.gc, window)));
        }
        no_gc
            .unwrap::<dom::WorkerGlobalScope>(cx.gc, global)
            .map(|global| dom::GlobalRoot::WorkerGlobal(Persistent::new(cx.gc, global)))
    })
}

/// The window that is `context`'s global, if it is one of the DOM's.
fn window_of(
    scope: &mut Scope<'_, '_, '_>,
    context: v8::Local<'_, v8::Context>,
) -> Option<Persistent<Window>> {
    let global = context.global(scope.scope());
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| {
        no_gc
            .unwrap::<Window>(cx.gc, global)
            .map(|window| Persistent::new(cx.gc, window))
    })
}

/// Runs the DOM's task numbered `number` of the window or worker that is
/// `context`'s global (`run_task`, its queue found: `Cx::task_numbered`)
/// at `now` (milliseconds since its time origin; its clock's now if none),
/// for a host that runs its tokens itself (tests, on a clock of their own:
/// `dom::TaskTokens`); `scope` is in `context`, with no script running.
/// Whether it ran: not if it is no more, or another global's.
pub fn run_dom_task(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
    number: u64,
    now: Option<f64>,
) -> bool {
    let found = {
        let Some(mut scope) = state::scope(scope) else {
            return false;
        };
        let Some(global) = global_of(&mut scope, context) else {
            return false;
        };
        let (state, _) = scope.state();
        state.dom.read(|cx| {
            let context = cx.global_context(global.get(cx.gc));
            let now = now.unwrap_or_else(|| cx.now_in(Some(context)));
            Some((cx.task_numbered(context, number)?, now))
        })
    };
    let Some((queue, now)) = found else {
        return false;
    };
    run_task(scope, context, queue, now, number)
}

/// The instant `ms` milliseconds since the time origin of the window or
/// worker that is `context`'s global is (`dom::Cx::instant_in`), for a
/// host that runs its tokens itself on a clock of its own (tests'
/// `dom::TaskTokens::take_due_by`); none for another global.
pub fn instant_in(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
    ms: f64,
) -> Option<std::time::Instant> {
    let mut scope = state::scope(scope)?;
    let global = global_of(&mut scope, context)?;
    let (state, _) = scope.state();
    state
        .dom
        .read(|cx| cx.instant_in(cx.global_context(global.get(cx.gc)), ms))
}

/// Runs the task numbered `number` of the queue `queue` names, of the
/// window or worker that is `context`'s global (`dom_api::run_task`), due
/// by `now` (milliseconds since its time origin), with its microtask
/// checkpoint; `scope` is in `context`, with no script running. Whether
/// it ran.
pub(crate) fn run_task(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
    queue: dom::TaskQueue,
    now: f64,
    number: u64,
) -> bool {
    let Some(mut scope) = state::scope(scope) else {
        return false;
    };
    let Some(global) = global_of(&mut scope, context) else {
        return false;
    };
    let ran = dom_api::run_task(&mut Host { scope: &mut scope }, &global, queue, now, number);
    state::report(&mut scope);
    ran
}

/// Whether the resize observers of the window that is `context`'s global
/// observe anything (`dom_api::has_resize_observations`).
pub fn has_resize_observations(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
) -> bool {
    let Some(mut scope) = state::scope(scope) else {
        return false;
    };
    let Some(window) = window_of(&mut scope, context) else {
        return false;
    };
    let (state, _) = scope.state();
    state
        .dom
        .read(|cx| dom_api::has_resize_observations(&ApiCx::new(cx), window.get(cx.gc)))
}

/// A round of the rendering update's resize observer loop of the window
/// that is `context`'s global (`dom_api::gather_and_broadcast`).
pub fn gather_and_broadcast_resizes(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
    depth: usize,
) -> dom_api::ResizeObserverRound {
    let Some(mut scope) = state::scope(scope) else {
        return dom_api::ResizeObserverRound::default();
    };
    let Some(window) = window_of(&mut scope, context) else {
        return dom_api::ResizeObserverRound::default();
    };
    let round = dom_api::gather_and_broadcast(&mut Host { scope: &mut scope }, &window, depth);
    state::report(&mut scope);
    round
}

/// The resize observer loop's error at the window that is `context`'s
/// global (`dom_api::report_loop_error`), logged unless canceled.
pub fn report_resize_loop_error(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
) {
    let Some(mut scope) = state::scope(scope) else {
        return;
    };
    let Some(window) = window_of(&mut scope, context) else {
        return;
    };
    let reported = dom_api::report_loop_error(&mut Host { scope: &mut scope }, &window);
    if reported == dom_api::Reported::NotCanceled {
        bindings::devtools::report_uncaught(
            scope.scope(),
            bindings::devtools::ConsoleMessage {
                text: "ResizeObserver loop completed with undelivered notifications.".to_owned(),
                url: String::new(),
                line: 0,
                uncaught: true,
            },
        );
    }
    state::report(&mut scope);
}

/// "Run the video frame request callbacks" of the videos of the window that is
/// `context`'s global, at `frame_time`.
pub fn run_video_frames(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
    frame_time: std::time::Instant,
) {
    let Some(mut scope) = state::scope(scope) else {
        return;
    };
    let Some(window) = window_of(&mut scope, context) else {
        return;
    };
    let global = dom::GlobalRoot::Window(window);
    dom_api::run_video_frame_callbacks(&mut Host { scope: &mut scope }, &global, frame_time);
    state::report(&mut scope);
}

/// HTML's "run the animation frame callbacks" of the window that is
/// `context`'s global, at `frame_time`.
pub fn run_animation_frames(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
    frame_time: std::time::Instant,
) {
    let Some(mut scope) = state::scope(scope) else {
        return;
    };
    let Some(window) = window_of(&mut scope, context) else {
        return;
    };
    let now = {
        let (state, _) = scope.state();
        state
            .dom
            .read(|cx| cx.time_at(cx.window_context(window.get(cx.gc)), frame_time))
    };
    let global = dom::GlobalRoot::Window(window);
    dom_api::run_animation_frame_callbacks(&mut Host { scope: &mut scope }, &global, now);
    state::report(&mut scope);
}

/// The response to the window's fetch numbered `id`, at the window that is
/// `context`'s global (`dom_api::did_receive_response`).
pub fn fetch_response(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
    id: u64,
    response: Result<dom_api::FetchedResponse, ()>,
) {
    let Some(mut scope) = state::scope(scope) else {
        return;
    };
    let Some(window) = window_of(&mut scope, context) else {
        let sink = scope.state().0.caches.hosts.stream_sink.clone();
        crate::streams::cancel_unbound_fetch_response(sink, &response);
        return;
    };
    let global = dom::GlobalRoot::Window(window);
    dom_api::did_receive_response(&mut Host { scope: &mut scope }, &global, id, response);
    state::report(&mut scope);
}

/// Response headers arrived for the window's active streaming `XMLHttpRequest`
/// numbered `id`.
pub fn xhr_response_head(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
    id: u64,
    head: dom_api::XhrResponseHead,
) {
    let Some(mut scope) = state::scope(scope) else {
        return;
    };
    let Some(window) = window_of(&mut scope, context) else {
        return;
    };
    let global = dom::GlobalRoot::Window(window);
    dom_api::xhr_did_receive_head(&mut Host { scope: &mut scope }, &global, id, head);
    state::report(&mut scope);
}

/// A decoded body chunk arrived for the window's active streaming
/// `XMLHttpRequest` numbered `id`.
pub fn xhr_response_chunk(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
    id: u64,
    bytes: &[u8],
) {
    let Some(mut scope) = state::scope(scope) else {
        return;
    };
    let Some(window) = window_of(&mut scope, context) else {
        return;
    };
    let global = dom::GlobalRoot::Window(window);
    dom_api::xhr_did_receive_chunk(&mut Host { scope: &mut scope }, &global, id, bytes);
    state::report(&mut scope);
}

/// Completion or failure for the window's active streaming `XMLHttpRequest`
/// numbered `id`.
pub fn xhr_response_complete(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
    id: u64,
    ok: bool,
) {
    let Some(mut scope) = state::scope(scope) else {
        return;
    };
    let Some(window) = window_of(&mut scope, context) else {
        return;
    };
    let global = dom::GlobalRoot::Window(window);
    dom_api::xhr_did_complete(&mut Host { scope: &mut scope }, &global, id, ok);
    state::report(&mut scope);
}

/// One idle callback of the window that is `context`'s global
/// (`dom_api::run_idle_callback`), of the idle period ending at
/// `deadline`; `scope` is in `context`, with no script running. Whether
/// one ran.
pub fn run_idle_callback(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
    deadline: std::time::Instant,
) -> bool {
    let Some(mut scope) = state::scope(scope) else {
        return false;
    };
    let Some(window) = window_of(&mut scope, context) else {
        return false;
    };
    let deadline = {
        let (state, _) = scope.state();
        state
            .dom
            .read(|cx| cx.time_at(cx.window_context(window.get(cx.gc)), deadline))
    };
    let ran = dom_api::run_idle_callback(&mut Host { scope: &mut scope }, &window, deadline);
    state::report(&mut scope);
    ran
}

/// The page took or lost the system's focus (it knows already), at the
/// window that is `context`'s global (`dom_api::page_focus_changed`).
pub fn set_page_focused(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
    focused: bool,
) {
    let Some(mut scope) = state::scope(scope) else {
        return;
    };
    let Some(window) = window_of(&mut scope, context) else {
        return;
    };
    dom_api::page_focus_changed(&mut Host { scope: &mut scope }, &window, focused);
    state::report(&mut scope);
}

/// When the next timer of the window that is `context`'s global is due
/// (milliseconds since its time origin), for the host's clock; none with
/// no timer, or for a context whose global isn't a window of the DOM.
pub fn next_timer(
    scope: &mut v8::PinScope<'_, '_>,
    context: v8::Local<'_, v8::Context>,
) -> Option<f64> {
    let mut scope = state::scope(scope)?;
    let global = global_of(&mut scope, context)?;
    dom_api::next_due(&scope.state().0.dom, &global)
}

/// `queueMicrotask` on `global` (HTML's `WindowOrWorkerGlobalScope`): the
/// callback in the engine's own microtask queue, wrapped so that what it
/// throws is reported at its realm's window (HTML's "report the
/// exception"), as a listener's. Not the declaration table's: it touches
/// no DOM state, only the engine's queue. A writable, configurable,
/// enumerable data property, as a `[Global]` interface's operations are.
pub(crate) fn install_queue_microtask(
    scope: &mut v8::PinScope<'_, '_>,
    global: v8::Local<'_, v8::Object>,
) {
    let template = v8::FunctionTemplate::builder(queue_microtask)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    // Its `this` a window the caller may reach, as a member's.
    template.set_accept_any_receiver(false);
    let function = template.get_function(scope).expect("a function");
    let name = crate::templates::string(scope, "queueMicrotask");
    function.set_name(name);
    global.set(scope, name.into(), function.into());
}

/// `reportError(e)` on `global` (HTML's `WindowOrWorkerGlobalScope`): invokes
/// HTML's "report an exception" synchronously against `this`'s global object.
/// Installed beside `queueMicrotask` as a writable, configurable, enumerable
/// property so `Window` and `WorkerGlobalScope` share the same entry point.
pub(crate) fn install_report_error(
    scope: &mut v8::PinScope<'_, '_>,
    global: v8::Local<'_, v8::Object>,
) {
    let template = v8::FunctionTemplate::builder(report_error)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    template.set_accept_any_receiver(false);
    let function = template.get_function(scope).expect("a function");
    let name = crate::templates::string(scope, "reportError");
    function.set_name(name);
    global.set(scope, name.into(), function.into());
}

fn report_error(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<'_>,
) {
    let receiver = args.this();
    let global_kind = {
        let Some(mut dom_scope) = state::scope(scope) else {
            return;
        };
        global_root(&mut dom_scope, receiver)
    };
    let interface = match global_kind {
        Some(dom::GlobalRoot::Window(_)) => "Window",
        Some(dom::GlobalRoot::WorkerGlobal(_)) => "WorkerGlobalScope",
        None => {
            crate::throw_type_error(scope, "Illegal invocation");
            return;
        }
    };
    if args.length() < 1 {
        let message = format!(
            "Failed to execute 'reportError' on '{interface}': 1 argument required, but only 0 present."
        );
        crate::throw_type_error(scope, &message);
        return;
    }
    crate::listeners::report_explicit_error(scope, receiver, args.get(0));
}

fn queue_microtask(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<'_>,
) {
    let Ok(callback) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
        crate::throw_type_error(
            scope,
            "Failed to execute 'queueMicrotask' on 'Window': parameter 1 is not of type 'Function'.",
        );
        return;
    };
    let Some(job) = v8::Function::builder(run_microtask)
        .data(callback.into())
        .build(scope)
    else {
        return;
    };
    scope.enqueue_microtask(job);
}

/// A `queueMicrotask` callback run, `this` undefined; what it throws
/// reported, not rethrown into the checkpoint.
fn run_microtask(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<'_>,
) {
    let Ok(callback) = v8::Local::<v8::Function>::try_from(args.data()) else {
        return;
    };
    let undefined = v8::undefined(scope).into();
    v8::tc_scope!(let scope, scope);
    if callback.call(scope, undefined, &[]).is_none() {
        crate::listeners::report_caught(
            scope,
            crate::listeners::ReportAt::RealmOf(callback.into()),
        );
    }
}
