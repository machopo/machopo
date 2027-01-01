//! A dedicated worker's engine (`dom_api::WorkerEngine`, Blink's
//! `WorkerOrWorkletScriptController`): an isolate of its own, on the
//! worker's thread (Blink's `WorkerBackingThread` makes one for each), with
//! its own DOM; its one realm's global a worker's global, made from
//! `DedicatedWorkerGlobalScope`'s template, the interfaces a dedicated
//! worker has on it. The templates, the members and their host are the
//! window's engine's (`state`, `templates`, `listeners`): only the realm and
//! what runs its tasks are the worker's.

use bindings::V8PerIsolateData;
use dom::PlaceholderFlush;
use dom_api::{ClassicScript, ConsoleMessage, EngineSettings, ScriptRunOutcome, WorkerEngine};
use elise::Persistent;

use crate::front::wrap_new_object;
use crate::listeners::{ReportAt, report_caught};
use crate::state::{self, State};
use crate::templates::{self, GlobalKind};

pub struct V8WorkerEngine {
    settings: EngineSettings,
    kind: dom::WorkerKind,
    /// A context of no global, to make the realm in (as a window's engine's).
    bootstrap: v8::Global<v8::Context>,
    /// Its realm and its global, once made (`create_global`).
    context: Option<v8::Global<v8::Context>>,
    global: Option<Persistent<dom::WorkerGlobalScope>>,
    /// The isolate, and in its state the DOM's heap: last, as fields drop
    /// in order (the roots and `Global`s above go first).
    data: V8PerIsolateData,
}

fn global_kind(kind: dom::WorkerKind) -> GlobalKind {
    match kind {
        dom::WorkerKind::Dedicated => GlobalKind::DedicatedWorker,
        dom::WorkerKind::Shared => GlobalKind::SharedWorker,
    }
}

impl V8WorkerEngine {
    pub fn new(settings: EngineSettings, kind: dom::WorkerKind) -> Self {
        let mut data = V8PerIsolateData::new();
        state::install(data.isolate(), global_kind(kind));
        let bootstrap = {
            let isolate = data.isolate();
            v8::scope!(let scope, isolate);
            let context = v8::Context::new(scope, Default::default());
            v8::Global::new(scope, context)
        };
        Self {
            settings,
            kind,
            bootstrap,
            context: None,
            global: None,
            data,
        }
    }

    pub fn boxed(settings: EngineSettings, kind: dom::WorkerKind) -> Box<dyn WorkerEngine> {
        Box::new(Self::new(settings, kind))
    }

    fn state(&mut self) -> &mut State {
        bindings::isolate_state_mut::<State>(self.data.isolate()).expect("the engine's DOM")
    }

    /// `f` in its realm; none before it is made.
    fn in_realm<R>(&mut self, f: impl FnOnce(&mut v8::PinScope<'_, '_>) -> R) -> Option<R> {
        let context = self.context.clone()?;
        let isolate = self.data.isolate();
        v8::scope!(let scope, isolate);
        let context = v8::Local::new(scope, &context);
        let scope = &mut v8::ContextScope::new(scope, context);
        Some(f(scope))
    }

    /// The `Worker` of its realm for the worker it made numbered `id`, if
    /// it is still there.
    fn worker_object(&mut self, id: u64) -> Option<Persistent<dom::EventTargetImpl>> {
        let global = self.global.clone()?;
        self.state().dom.read(|cx| {
            let worker = cx.context_worker(cx.worker_global_context(global.get(cx.gc)), id)?;
            Some(Persistent::new(cx.gc, worker))
        })
    }

    /// Its module worker's graph, if it was fetched since the last ask:
    /// run if it can be (HTML's "run a worker": a module script with no
    /// error to rethrow, its evaluation's rejection reported at the
    /// global; a microtask checkpoint after). Whether it ran.
    fn module_graph_done(&mut self) -> Option<bool> {
        let done = self.state().worker_realm.as_mut()?.graph.take()?;
        let (Some(root), None) = (done.root, done.parse_error) else {
            return Some(false);
        };
        self.in_realm(|scope| {
            if let Some(mut scope) = state::scope(scope) {
                let _entry = bindings::trace::enter_script();
                crate::modules::run_module_script(
                    &mut scope,
                    &crate::modules::Realm::Worker,
                    root.index(),
                );
                state::report(&mut scope);
            }
        });
        self.perform_microtask_checkpoint();
        Some(true)
    }

    /// A microtask checkpoint (HTML's "clean up after running script"),
    /// the mutation observers' delivery queued first.
    fn perform_microtask_checkpoint(&mut self) {
        self.in_realm(|scope| {
            if let Some(mut scope) = state::scope(scope) {
                state::report(&mut scope);
            }
            {
                let _span = trace_event::trace_event!("RunMicrotasks");
                let _entry = bindings::trace::enter_script();
                scope.perform_microtask_checkpoint();
            }
            if let Some(mut scope) = state::scope(scope) {
                crate::indexed_db::deactivate_all(scope.state_mut().0);
            }
        });
    }
}

/// What the worker of `worker` (a `Worker` of the realm `scope` is in)
/// threw: an `error` event at it, reported at the realm's global if not
/// canceled (`dom_api::worker_error`). A page's and a worker's engine's
/// alike.
pub(crate) fn worker_error_in(
    scope: &mut v8::PinScope<'_, '_>,
    worker: &Persistent<dom::EventTargetImpl>,
    error: &dom_api::WorkerError,
) {
    if let Some(mut scope) = state::scope(scope) {
        dom_api::worker_error(
            &mut crate::listeners::Host { scope: &mut scope },
            worker,
            error,
        );
        state::report(&mut scope);
    }
}

/// `violations` of the policies of the realm of `worker` (a `Worker`),
/// found at a redirect of its worker's script: told as of its realm's
/// document or worker's global. A page's and a worker's engine's alike.
pub(crate) fn report_worker_csp_violations<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    worker: &Persistent<dom::EventTargetImpl>,
    violations: Vec<site::csp::Violation>,
) {
    let target = dom::TargetRef::EventTarget(worker.get(cx.gc));
    if let Some(at) = cx
        .target_context(target)
        .and_then(|context| cx.csp_context(context))
    {
        cx.report_csp_violations(at, violations);
    }
}

/// `loads` of the script of the worker of `worker` (a `Worker`), or of its
/// graph's static imports, told to the `performance` of the realm of `worker`.
/// A page's and a worker's engine's alike.
pub(crate) fn add_worker_loads<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    worker: &Persistent<dom::EventTargetImpl>,
    loads: Vec<dom::EndedLoad>,
) {
    let target = dom::TargetRef::EventTarget(worker.get(cx.gc));
    if let Some(context) = cx.target_context(target) {
        for load in loads {
            dom_api::add_ended_load_in(cx, context, load);
        }
    }
}

/// `loads` of the worker of `state`, told to its global's `performance`.
pub(crate) fn add_ended_loads(state: &mut state::State, loads: Vec<dom::EndedLoad>) {
    let Some(realm) = &state.worker_realm else {
        return;
    };
    let global = realm.global.clone();
    state.dom.mutate(|cx| {
        let context = cx.worker_global_context(global.get(cx.gc));
        for load in loads {
            dom_api::add_ended_load_in(cx, context, load);
        }
    });
}

/// The script of the worker of `worker` (a `Worker` of the realm `scope`
/// is in) couldn't be had: a plain `error` event at it, which gets nothing
/// more of it.
pub(crate) fn worker_script_failed_in(
    scope: &mut v8::PinScope<'_, '_>,
    worker: &Persistent<dom::EventTargetImpl>,
) {
    if let Some(mut scope) = state::scope(scope) {
        let target = dom::TargetRoot::EventTarget(worker.clone());
        dom_api::fire_event(
            &mut crate::listeners::Host { scope: &mut scope },
            &target,
            dom::names::event::ERROR,
            false,
            false,
        );
        let (state, _) = scope.state_mut();
        state
            .dom
            .mutate(|cx| cx.terminate_worker_object(worker.get(cx.gc)));
        state::report(&mut scope);
    }
}

/// A new realm of the isolate whose global is a new worker's global of
/// `url`, `origin` and `name` (HTML's "set up a worker environment settings
/// object"): its context made from `DedicatedWorkerGlobalScope`'s template
/// (its members and `WorkerGlobalScope`'s the global's own, WebIDL's
/// `[Global]`), the interfaces a dedicated worker has on it, and
/// `queueMicrotask`; `testRunner` too with web tests.
fn create_worker_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: dom::WorkerKind,
    params: dom_api::WorkerGlobalParams,
    web_tests: bool,
) -> (
    v8::Local<'s, v8::Context>,
    Persistent<dom::WorkerGlobalScope>,
) {
    let gkind = global_kind(kind);
    state::install(scope, gkind);
    let interface_name = match kind {
        dom::WorkerKind::Dedicated => "DedicatedWorkerGlobalScope",
        dom::WorkerKind::Shared => "SharedWorkerGlobalScope",
    };
    let index = dom_api::INTERFACES
        .iter()
        .position(|interface| interface.name == interface_name)
        .expect("the table's worker global interface");
    let template = {
        let mut scope = state::scope(scope).expect("installed");
        templates::template(&mut scope, index)
    };
    let global_template = template.instance_template(scope);
    let context = v8::Context::new(
        scope,
        v8::ContextOptions {
            global_template: Some(global_template),
            ..Default::default()
        },
    );
    let scope = &mut v8::ContextScope::new(scope, context);
    let proxy = context.global(scope);
    let global = {
        let mut scope = state::scope(scope).expect("installed");
        let (state, mut no_gc) = scope.state_mut();
        state.dom.mutate(|cx| {
            let global = cx.create_worker_global_with_kind(
                kind,
                params.url,
                params.origin,
                dom::DomString::new(&params.name),
            );
            let exec_context = cx.worker_global_context(global);
            cx.set_context_time_origin(exec_context, params.time_origin);
            cx.set_context_cross_origin_isolated(exec_context, params.cross_origin_isolated);
            cx.set_context_is_secure_context(exec_context, params.is_secure_context);
            cx.set_context_agent_cluster(exec_context, params.agent_cluster);
            if params.module {
                cx.set_worker_global_module(global);
            }
            cx.set_worker_global_referrer_policy(global, params.referrer_policy);
            cx.set_worker_global_content_security_policies(
                global,
                params.content_security_policies,
            );
            cx.set_worker_global_prohibits_mixed_security_contexts(
                global,
                params.prohibits_mixed_security_contexts,
            );
            cx.set_worker_global_insecure_requests_policy(global, params.insecure_requests_policy);
            wrap_new_object(&mut no_gc, cx, proxy, dom::ObjectRef::WorkerGlobal(global));
            Persistent::new(cx.gc, global)
        })
    };
    templates::install(scope, proxy, gkind, params.is_secure_context);
    crate::window::install_queue_microtask(scope, proxy);
    crate::window::install_report_error(scope, proxy);
    if web_tests {
        crate::engine::install_test_runner(scope, proxy);
    }
    state::report(&mut state::scope(scope).expect("installed"));
    crate::conditional_features::install(scope, context);
    (context, global)
}

/// `importScripts()`'s script at `url` (`ScriptHost::import_script`):
/// fetched by the worker's host, run in the current realm, what it throws
/// thrown on as the member returns (V8 holds it till then); muted, it
/// fails (the member's `NetworkError`), what it threw dropped.
pub(crate) fn import_script(
    scope: &mut state::Scope<'_, '_, '_>,
    url: &url::Url,
) -> Result<(), dom_api::ImportError> {
    use dom_api::ImportError;
    let fetched = {
        let (state, _) = scope.state_mut();
        let fetched = state
            .caches
            .hosts
            .worker_global_host
            .as_deref()
            .map(|host| host.fetch_script(url))
            .unwrap_or_default();
        crate::frames::add_ended_loads(state);
        fetched
    };
    // What the worker's policies found at its redirects, told before it
    // runs or fails, as the check before it is.
    if !fetched.csp_violations.is_empty() {
        let (state, _) = scope.state_mut();
        if let Some(realm) = &state.worker_realm {
            let global = realm.global.clone();
            state.dom.mutate(|cx| {
                cx.report_csp_violations(
                    dom::CspContext::worker(global.get(cx.gc)),
                    fetched.csp_violations,
                );
            });
        }
    }
    let Some(script) = fetched.script else {
        return Err(ImportError::Failed);
    };
    crate::listeners::run_script(scope, |scope| {
        let scope = scope.scope();
        v8::tc_scope!(let tc, scope);
        let (Some(source), Some(name)) = (
            v8::String::new(tc, &script.source),
            v8::String::new(tc, &script.url),
        ) else {
            return Err(ImportError::Failed);
        };
        // Its base URL, which an `import()` in it takes: muted, `about:blank`
        // (HTML's "create a classic script").
        let base_url = if script.muted {
            "about:blank"
        } else {
            script.url.as_str()
        };
        let options = bindings::script_options(tc, base_url, Some("same-origin"));
        let origin = v8::ScriptOrigin::new(
            tc,
            name.into(),
            0,
            0,
            !script.muted,
            0,
            None,
            false,
            false,
            false,
            options,
        );
        let span = trace_event::trace_event!("EvaluateScript");
        let ran = v8::Script::compile(tc, source, Some(&origin)).and_then(|script| script.run(tc));
        drop(span);
        if ran.is_some() {
            return Ok(());
        }
        // Stopped: V8 throws the stop on as the `TryCatch` ends.
        if tc.has_terminated() {
            bindings::stop_again(tc);
            return Err(ImportError::Thrown);
        }
        if script.muted {
            return Err(ImportError::Failed);
        }
        // Thrown on as the `TryCatch` ends, for the member's caller.
        tc.rethrow();
        Err(ImportError::Thrown)
    })
}

impl WorkerEngine for V8WorkerEngine {
    fn bind_hosts(&mut self, hosts: dom_api::WorkerHostBundle) {
        let dom_api::WorkerHostBundle {
            common,
            canvas_layout,
        } = hosts;
        if let Some(waker) = common.platform_task_waker {
            self.data
                .set_platform_task_waker(crate::platform_tasks::waker(waker));
        }
        if let Some(sink) = common.console_sink {
            self.data.set_console_sink(Box::new(move |message| {
                sink(ConsoleMessage {
                    text: message.text,
                    url: message.url,
                    line: message.line,
                    uncaught: message.uncaught,
                });
            }));
        }
        let state = self.state();
        if let Some(waker) = common.task_waker {
            state.dom.set_task_waker(waker);
        }
        if let Some(waker) = common.port_waker {
            state.dom.set_port_waker(waker);
        }
        if let Some(sink) = common.dom_sink {
            state.dom.set_sink(sink);
        }
        if let Some(config) = common.dom_runtime {
            state.dom.configure_runtime(config);
        }
        if let Some(host) = common.worker_host {
            state.caches.hosts.worker_host = Some(host);
        }
        if let Some(sink) = common.indexed_db_sink {
            state.caches.hosts.indexed_db.sink = Some(sink);
        }
        if let Some(ids) = common.indexed_db_ids {
            state.caches.hosts.indexed_db.ids = Some(ids);
        }
        if let Some(sink) = common.storage_estimate_sink {
            state.caches.hosts.storage_estimate_sink = Some(sink);
        }
        if let Some(sink) = common.stream_sink {
            state.caches.hosts.stream_sink = Some(std::rc::Rc::from(sink));
        }
        if let Some(layout) = canvas_layout {
            // Workers have no local root frames; slot 0 serves `lend_frame_layout(None, ...)`.
            state.layouts.set(dom_api::FrameId(0), layout);
        }
    }

    fn teardown(&mut self) {
        let global = self.global.clone();
        let state = self.state();
        let mut dropped_stream_ports = Vec::new();
        if let Some(global) = global {
            state.dom.mutate(|cx| {
                let context = cx.worker_global_context(global.get(cx.gc));
                let teardown = cx.teardown_execution_context(context);
                dropped_stream_ports = teardown.stream_port_callbacks;
            });
        }
        let pending_reads: Vec<u64> = state
            .caches
            .hosts
            .blob_reads
            .pending
            .keys()
            .copied()
            .collect();
        for read_id in pending_reads {
            if let Some(entry) = state.caches.hosts.cancel_blob_read(read_id)
                && let dom_api::RemoteBlobConsumer::Promise { promise, .. } = entry.consumer
            {
                state.when_defined.remove(&promise);
            }
        }
        let hosts = &mut *state.caches.hosts;
        for callback_id in dropped_stream_ports {
            hosts.streams.drop_stream_port(callback_id);
        }
        hosts.indexed_db.scopes.clear();
        hosts
            .streams
            .cancel_all_remote(hosts.stream_sink.as_deref());
    }

    fn create_global(
        &mut self,
        params: dom_api::WorkerGlobalParams,
        host: Box<dyn dom_api::WorkerGlobalHost>,
    ) {
        self.state().caches.hosts.worker_global_host = Some(host);
        self.state()
            .dom
            .set_agent(&params.user_agent, params.webdriver);
        self.state()
            .dom
            .set_accept_languages(params.accept_languages);
        let web_tests = self.settings.web_tests;
        let kind = self.kind;
        let (context, global) = {
            let isolate = self.data.isolate();
            v8::scope!(let scope, isolate);
            let bootstrap = v8::Local::new(scope, &self.bootstrap);
            let scope = &mut v8::ContextScope::new(scope, bootstrap);
            let (context, global) = create_worker_realm(scope, kind, params, web_tests);
            (v8::Global::new(scope, context), global)
        };
        self.context = Some(context.clone());
        self.global = Some(global.clone());
        self.state().worker_realm = Some(crate::modules::WorkerRealm::new(context, global));
    }

    fn run_classic_script(&mut self, script: &ClassicScript<'_>) -> ScriptRunOutcome {
        let outcome = self.in_realm(|scope| {
            let global = scope.get_current_context().global(scope);
            // Script entered until what it threw is reported, as a frame's
            // classic script is.
            let _entry = bindings::trace::enter_script();
            v8::tc_scope!(let scope, scope);
            let (Some(source), Some(name)) = (
                v8::String::new(scope, script.source),
                v8::String::new(scope, script.url),
            ) else {
                return ScriptRunOutcome::ParseError;
            };
            let line_offset = i32::try_from(script.line.saturating_sub(1)).unwrap_or(i32::MAX);
            let options = bindings::script_options_with_fetch(
                scope,
                crate::frames::import_base_url(script),
                &crate::frames::fetch_options_of(script),
            );
            let origin = v8::ScriptOrigin::new(
                scope,
                name.into(),
                line_offset,
                0,
                !script.muted,
                0,
                None,
                false,
                false,
                false,
                options,
            );
            let span = trace_event::trace_event!("EvaluateScript");
            // Not parsed: its error is dropped, not reported (HTML's "run a
            // worker", as Blink's `WorkerGlobalScope::EvaluateClassicScript`
            // tells its client(s) it failed).
            let Some(compiled) = v8::Script::compile(scope, source, Some(&origin)) else {
                return ScriptRunOutcome::ParseError;
            };
            let ran = compiled.run(scope);
            drop(span);
            if ran.is_none() {
                report_caught(scope, ReportAt::Global(global));
            }
            ScriptRunOutcome::Ran
        });
        self.perform_microtask_checkpoint();
        outcome.unwrap_or(ScriptRunOutcome::ParseError)
    }

    fn post_message(&mut self, message: dom::SerializedMessage) {
        let Some(global) = self.global.clone() else {
            return;
        };
        self.state()
            .dom
            .mutate(|cx| cx.post_worker_global_message(global.get(cx.gc), message));
    }

    fn dispatch_connect(&mut self, port: dom::PortEnd) {
        let Some(global) = self.global.clone() else {
            return;
        };
        self.in_realm(|scope| {
            let empty: v8::Local<'_, v8::Value> = v8::String::empty(scope).into();
            let Some(mut scope) = state::scope(scope) else {
                return;
            };
            let mut host = crate::listeners::Host { scope: &mut scope };
            dom_api::dispatch_connect(&mut host, &global, port, empty);
            state::report(&mut scope);
        });
        self.perform_microtask_checkpoint();
    }

    fn fetch_response(&mut self, id: u64, response: Result<dom_api::FetchedResponse, ()>) {
        let Some(global) = self.global.clone() else {
            let sink = self.state().caches.hosts.stream_sink.clone();
            crate::streams::cancel_unbound_fetch_response(sink, &response);
            return;
        };
        let global = dom::GlobalRoot::WorkerGlobal(global);
        let mut response = Some(response);
        self.in_realm(|scope| {
            let Some(mut scope) = state::scope(scope) else {
                return;
            };
            let Some(response) = response.take() else {
                return;
            };
            let mut host = crate::listeners::Host { scope: &mut scope };
            dom_api::did_receive_response(&mut host, &global, id, response);
            state::report(&mut scope);
        });
        if let Some(response) = response {
            let sink = self.state().caches.hosts.stream_sink.clone();
            crate::streams::cancel_unbound_fetch_response(sink, &response);
        }
        self.perform_microtask_checkpoint();
    }

    fn fetch_keepalive_finished(&mut self, id: u64) {
        let Some(global) = self.global.clone() else {
            return;
        };
        self.state().dom.mutate(|cx| {
            let context = cx.worker_global_context(global.get(cx.gc));
            cx.release_keepalive_bytes(context, id);
        });
    }

    fn xhr_response_head(&mut self, id: u64, head: dom_api::XhrResponseHead) {
        let Some(global) = self.global.clone() else {
            return;
        };
        let global = dom::GlobalRoot::WorkerGlobal(global);
        let mut head = Some(head);
        self.in_realm(|scope| {
            let Some(mut scope) = state::scope(scope) else {
                return;
            };
            let Some(head) = head.take() else {
                return;
            };
            let mut host = crate::listeners::Host { scope: &mut scope };
            dom_api::xhr_did_receive_head(&mut host, &global, id, head);
            state::report(&mut scope);
        });
        self.perform_microtask_checkpoint();
    }

    fn xhr_response_chunk(&mut self, id: u64, bytes: &[u8]) {
        let Some(global) = self.global.clone() else {
            return;
        };
        let global = dom::GlobalRoot::WorkerGlobal(global);
        self.in_realm(|scope| {
            let Some(mut scope) = state::scope(scope) else {
                return;
            };
            let mut host = crate::listeners::Host { scope: &mut scope };
            dom_api::xhr_did_receive_chunk(&mut host, &global, id, bytes);
            state::report(&mut scope);
        });
        self.perform_microtask_checkpoint();
    }

    fn xhr_response_complete(&mut self, id: u64, ok: bool) {
        let Some(global) = self.global.clone() else {
            return;
        };
        let global = dom::GlobalRoot::WorkerGlobal(global);
        self.in_realm(|scope| {
            let Some(mut scope) = state::scope(scope) else {
                return;
            };
            let mut host = crate::listeners::Host { scope: &mut scope };
            dom_api::xhr_did_complete(&mut host, &global, id, ok);
            state::report(&mut scope);
        });
        self.perform_microtask_checkpoint();
    }

    fn fetch_stream_event(&mut self, stream_id: u64, event: dom_api::StreamReadEvent) {
        let Some(pending) = self
            .state()
            .caches
            .hosts
            .streams
            .take_in_flight_fetch(stream_id)
        else {
            return;
        };
        let context = pending.context().clone();
        let isolate = self.data.isolate();
        {
            v8::scope!(let scope, isolate);
            let context = v8::Local::new(scope, &context);
            let scope = &mut v8::ContextScope::new(scope, context);
            crate::streams::finish_fetch_stream_pull(scope, pending, event);
        }
        self.perform_microtask_checkpoint();
    }

    fn blob_read_event(&mut self, read_id: u64, event: dom_api::BlobReadEvent) {
        if matches!(
            event,
            dom_api::BlobReadEvent::Chunk(_)
                | dom_api::BlobReadEvent::Eof
                | dom_api::BlobReadEvent::Error
        ) && let Some(pending) = self
            .state()
            .caches
            .hosts
            .streams
            .take_in_flight_remote(read_id)
        {
            let context = pending.context().clone();
            let isolate = self.data.isolate();
            {
                v8::scope!(let scope, isolate);
                let context = v8::Local::new(scope, &context);
                let scope = &mut v8::ContextScope::new(scope, context);
                crate::streams::finish_remote_blob_pull(scope, pending, event);
            }
            self.perform_microtask_checkpoint();
            return;
        }
        match event {
            dom_api::BlobReadEvent::Progress { loaded, total } => {
                let reader_info = {
                    let state = self.state();
                    match state.caches.hosts.blob_reads.pending.get(&read_id) {
                        Some(entry) => match &entry.consumer {
                            dom_api::RemoteBlobConsumer::FileReader { reader, read, .. } => {
                                (reader.clone(), *read)
                            }
                            _ => return,
                        },
                        None => return,
                    }
                };
                let consumer = dom_api::RemoteBlobConsumer::FileReader {
                    reader: reader_info.0,
                    read: reader_info.1,
                    total,
                };
                self.in_realm(|scope| {
                    if let Some(mut scope) = state::scope(scope) {
                        let mut host = crate::listeners::Host { scope: &mut scope };
                        dom_api::handle_blob_read_progress(&mut host, &consumer, loaded, total);
                        state::report(&mut scope);
                    }
                });
                self.perform_microtask_checkpoint();
            }
            dom_api::BlobReadEvent::Complete(bytes) => {
                let Some(entry) = self
                    .state()
                    .caches
                    .hosts
                    .blob_reads
                    .pending
                    .remove(&read_id)
                else {
                    return;
                };
                self.in_realm(|scope| {
                    if let Some(mut scope) = state::scope(scope) {
                        let mut host = crate::listeners::Host { scope: &mut scope };
                        dom_api::handle_blob_read_finish(&mut host, entry.consumer, Some(bytes));
                        state::report(&mut scope);
                    }
                });
                self.perform_microtask_checkpoint();
            }
            dom_api::BlobReadEvent::Chunk(_) | dom_api::BlobReadEvent::Eof => {
                // Late or already-cancelled streaming events are ignored.
            }
            dom_api::BlobReadEvent::Error => {
                let Some(entry) = self
                    .state()
                    .caches
                    .hosts
                    .blob_reads
                    .pending
                    .remove(&read_id)
                else {
                    return;
                };
                self.in_realm(|scope| {
                    if let Some(mut scope) = state::scope(scope) {
                        let mut host = crate::listeners::Host { scope: &mut scope };
                        dom_api::handle_blob_read_finish(&mut host, entry.consumer, None);
                        state::report(&mut scope);
                    }
                });
                self.perform_microtask_checkpoint();
            }
        }
    }

    fn test_blob_acquired(&mut self, request_id: u64, blob: Option<dom::BlobData>) {
        let Some((_, resolver)) = self
            .state()
            .caches
            .hosts
            .blob_reads
            .pending_test_blobs
            .remove(&request_id)
        else {
            return;
        };
        self.in_realm(|scope| {
            crate::engine::settle_test_blob_promise(scope, resolver, blob);
        });
        self.perform_microtask_checkpoint();
    }

    fn indexed_db_request_failure(
        &mut self,
        id: u64,
    ) -> Option<protocol::indexed_db::IdbClientEvent> {
        let global = self.global.clone()?;
        self.state().dom.read(|cx| {
            let context = cx.worker_global_context(global.get(cx.gc));
            dom_api::indexed_db_request_failure(cx, context, id)
        })
    }

    fn indexed_db_event(&mut self, event: dom_api::AdoptedIdbEvent) {
        let Some(global) = self.global.clone() else {
            return;
        };
        self.in_realm(|scope| {
            let Some(mut scope) = state::scope(scope) else {
                return;
            };
            let exec_context = scope.state().0.dom.read(|cx| {
                let exec = cx.worker_global_context(global.get(cx.gc));
                Persistent::new(cx.gc, exec)
            });
            let mut host = crate::listeners::Host { scope: &mut scope };
            dom_api::handle_indexed_db_event(&mut host, &exec_context, event);
            state::report(&mut scope);
        });
        self.perform_microtask_checkpoint();
    }

    fn awaits_storage_estimate(&mut self, id: u64) -> bool {
        let Some(global) = self.global.clone() else {
            return false;
        };
        self.state().dom.read(|cx| {
            let context = cx.worker_global_context(global.get(cx.gc));
            cx.awaits_storage_estimate(context, id)
        })
    }

    fn storage_estimate(&mut self, id: u64, estimate: Option<protocol::StorageEstimate>) {
        let Some(global) = self.global.clone() else {
            return;
        };
        self.in_realm(|scope| {
            let Some(mut scope) = state::scope(scope) else {
                return;
            };
            let exec_context = scope.state().0.dom.read(|cx| {
                let exec = cx.worker_global_context(global.get(cx.gc));
                Persistent::new(cx.gc, exec)
            });
            let mut host = crate::listeners::Host { scope: &mut scope };
            dom_api::handle_storage_estimate(&mut host, &exec_context, id, estimate);
        });
        self.perform_microtask_checkpoint();
    }

    fn run_platform_tasks(&mut self, priority: dom_api::PlatformTaskPriority) -> bool {
        // V8's own tasks may run script (a finalization registry's cleanup).
        let _entry = bindings::trace::enter_script();
        let ran = self
            .data
            .pump_platform_tasks(crate::platform_tasks::to_v8(priority));
        if ran {
            self.perform_microtask_checkpoint();
        }
        ran
    }

    fn crypto_ready(&mut self, id: u64, outcome: dom::CryptoOutcome) {
        self.state().dom.mutate(|cx| cx.crypto_ready(id, outcome));
    }

    fn queue_websocket_event(&mut self, socket_id: u64, event: dom::WebSocketEvent) -> bool {
        self.state()
            .dom
            .mutate(|cx| cx.queue_websocket_event(socket_id, event))
    }

    fn event_source_response_head(
        &mut self,
        connection_id: u64,
        head: protocol::network::ResponseHead,
    ) -> bool {
        self.state()
            .dom
            .mutate(|cx| dom_api::event_source_response_head(cx, connection_id, head))
    }

    fn event_source_chunk(&mut self, connection_id: u64, bytes: &[u8]) -> bool {
        self.state()
            .dom
            .mutate(|cx| dom_api::event_source_chunk(cx, connection_id, bytes))
    }

    fn event_source_complete(
        &mut self,
        connection_id: u64,
        error: Option<protocol::network::NetError>,
    ) {
        self.state()
            .dom
            .mutate(|cx| dom_api::event_source_complete(cx, connection_id, error));
    }

    fn queue_broadcast_channel_delivery(
        &mut self,
        channel_id: u64,
        origin: String,
        payload: std::sync::Arc<dom::BroadcastMessageData>,
    ) -> bool {
        self.state()
            .dom
            .mutate(|cx| cx.queue_broadcast_channel_delivery(channel_id, origin, payload))
    }

    fn run_dom_task(&mut self, number: u64) -> bool {
        let Some(global) = self.global.clone() else {
            return false;
        };
        // The one task the token stands for, wherever it is in its queue,
        // taken by its number: the scheduler said it is due.
        let found = self.state().dom.read(|cx| {
            let context = cx.worker_global_context(global.get(cx.gc));
            let queue = cx.task_numbered(context, number)?;
            Some((queue, cx.now_in(Some(context))))
        });
        let Some((queue, now)) = found else {
            return false;
        };
        self.in_realm(|scope| {
            let context = scope.get_current_context();
            crate::window::run_task(scope, context, queue, now, number)
        })
        .unwrap_or(false)
    }

    fn has_dom_task_due_for(&mut self, ms: f64) -> bool {
        let Some(global) = self.global.clone() else {
            return false;
        };
        self.state().dom.read(|cx| {
            let by = cx.dom_now() - ms;
            cx.has_task_due_by(cx.worker_global_context(global.get(cx.gc)), by)
        })
    }

    fn port_messages_arrived(&mut self) {
        let Some(global) = self.global.clone() else {
            return;
        };
        let dropped = self
            .state()
            .dom
            .read(|cx| cx.port_messages_arrived(cx.worker_global_context(global.get(cx.gc))));
        for callback_id in dropped {
            self.state()
                .caches
                .hosts
                .streams
                .drop_stream_port(callback_id);
        }
    }

    fn terminator(&mut self) -> Box<dyn Fn() + Send> {
        let handle = self.data.isolate().thread_safe_handle();
        Box::new(move || {
            handle.terminate_execution();
        })
    }

    fn take_harness_results(&mut self) -> Option<String> {
        let results = &mut self.state().harness_results;
        (!results.is_empty()).then(|| results.remove(0).1)
    }

    fn worker_message(&mut self, id: u64, message: dom::SerializedMessage) {
        let Some(worker) = self.worker_object(id) else {
            return;
        };
        self.state()
            .dom
            .mutate(|cx| cx.post_worker_object_message(worker.get(cx.gc), message));
    }

    fn worker_error(&mut self, id: u64, error: &dom_api::WorkerError) {
        let Some(worker) = self.worker_object(id) else {
            return;
        };
        self.in_realm(|scope| worker_error_in(scope, &worker, error));
    }

    fn worker_script_failed(&mut self, id: u64) {
        let Some(worker) = self.worker_object(id) else {
            return;
        };
        self.in_realm(|scope| worker_script_failed_in(scope, &worker));
    }

    fn worker_csp_violations(&mut self, id: u64, violations: Vec<site::csp::Violation>) {
        let Some(worker) = self.worker_object(id) else {
            return;
        };
        self.state()
            .dom
            .mutate(|cx| crate::worker::report_worker_csp_violations(cx, &worker, violations));
    }

    fn worker_loads_ended(&mut self, id: u64, loads: Vec<dom::EndedLoad>) {
        let Some(worker) = self.worker_object(id) else {
            return;
        };
        self.state()
            .dom
            .mutate(|cx| add_worker_loads(cx, &worker, loads));
    }

    fn loads_ended(&mut self, loads: Vec<dom::EndedLoad>) {
        add_ended_loads(self.state(), loads);
    }

    fn csp_allows_redirect(
        &mut self,
        destination: site::csp::RequestDestination,
        asked: &str,
        url: &str,
    ) -> bool {
        self.csp_allows_redirect_with_pre_upgrade(destination, asked, url, None)
    }

    fn csp_allows_redirect_with_pre_upgrade(
        &mut self,
        destination: site::csp::RequestDestination,
        asked: &str,
        url: &str,
        pre_upgrade_url: Option<&str>,
    ) -> bool {
        let Some(global) = self.global.clone() else {
            return true;
        };
        self.state().dom.mutate(|cx| {
            cx.csp_allows_redirect_with_pre_upgrade(
                dom::CspContext::worker(global.get(cx.gc)),
                destination,
                &site::csp::FetchMetadata::default(),
                asked,
                url,
                pre_upgrade_url,
            )
        })
    }

    fn mixed_content_allows_redirect(
        &mut self,
        kind: site::mixed_content::ResourceKind,
        asked: &str,
        url: &str,
    ) -> bool {
        let Some(global) = self.global.clone() else {
            return true;
        };
        self.state().dom.mutate(|cx| {
            cx.mixed_content_allows_redirect(
                dom::CspContext::worker(global.get(cx.gc)),
                kind,
                asked,
                url,
            )
        })
    }

    fn event_source_csp_violations(
        &mut self,
        connection_id: u64,
        violations: Vec<site::csp::Violation>,
    ) {
        self.state()
            .dom
            .mutate(|cx| cx.report_event_source_csp_violations(connection_id, violations));
    }

    fn take_console_notes(&mut self) -> Vec<dom::ConsoleNote> {
        self.state().dom.take_console_notes()
    }

    fn drain_pending_csp_reports(&mut self) {
        let _ = self.state().dom.take_pending_csp_reports();
    }

    fn worker_closed(&mut self, id: u64) {
        if let Some(worker) = self.worker_object(id) {
            self.state()
                .dom
                .mutate(|cx| cx.close_worker_object(worker.get(cx.gc)));
        }
    }

    fn run_module_graph(
        &mut self,
        url: &url::Url,
        root: dom_api::module::FetchedModule,
        credentials: dom::ScriptCors,
    ) -> Option<bool> {
        self.in_realm(|scope| {
            let Some(mut scope) = state::scope(scope) else {
                return;
            };
            crate::modules::with_modules(
                &mut scope,
                &crate::modules::Realm::Worker,
                false,
                dom::LoadInitiator::Other,
                |map, _, host| map.fetch_worker_tree(host, url.clone(), root, credentials),
            );
            state::report(&mut scope);
        })?;
        self.module_graph_done()
    }

    fn module_fetched(
        &mut self,
        id: u64,
        response: Option<dom_api::module::FetchedModule>,
    ) -> Option<bool> {
        let found = self
            .in_realm(|scope| {
                let mut scope = state::scope(scope)?;
                let found = crate::modules::module_fetched(&mut scope, id, response);
                state::report(&mut scope);
                Some(found)
            })
            .flatten()
            .unwrap_or(false);
        // A task's end: an `import()` it settled reacts now.
        if found {
            self.perform_microtask_checkpoint();
        }
        self.module_graph_done()
    }

    fn canvas_encoded(&mut self, id: u64, file: Option<Vec<u8>>) {
        self.state().dom.mutate(|cx| cx.canvas_encoded(id, file));
    }

    fn image_bitmap_ready(&mut self, id: u64, bitmap: Option<dom::ImageBitmapData>) {
        self.state()
            .dom
            .mutate(|cx| cx.image_bitmap_ready(id, bitmap));
    }

    fn has_dirty_placeholders(&mut self) -> bool {
        self.state()
            .dom
            .read(|cx| cx.has_dirty_offscreen_placeholders())
    }

    fn flush_dirty_placeholders(&mut self) {
        let state = self.state();
        let layouts = &state.layouts;
        state.dom.mutate(|cx| {
            let cx = dom_api::ApiCx::with_layouts(cx, layouts);
            dom_api::flush_dirty_placeholders(&cx, PlaceholderFlush::Frame);
        });
    }

    fn end_webgl_task(&mut self) {
        self.state().dom.read(|cx| cx.end_webgl_task());
    }

    fn webgl_news(&mut self) {
        self.state().dom.mutate(|cx| cx.webgl_news());
    }

    fn canvases_lost(&mut self) {
        let state = self.state();
        if let Some(layout) = state.layouts.get_mut(dom_api::FrameId(0)) {
            let lost = layout.lost_canvases();
            state.dom.mutate(|cx| cx.lose_offscreen_contexts(&lost));
        }
    }

    fn release_canvases(&mut self) {
        if let Some(layout) = self.state().layouts.get_mut(dom_api::FrameId(0)) {
            layout.release_canvases();
        }
    }

    fn is_webgl_behind(&mut self) -> bool {
        self.state().dom.mutate(|cx| cx.is_webgl_behind())
    }

    fn has_animation_frames(&mut self) -> bool {
        let Some(global) = self.global.clone() else {
            return false;
        };
        self.state()
            .dom
            .read(|cx| cx.has_animation_frames(cx.worker_global_context(global.get(cx.gc))))
    }

    fn run_animation_frames(&mut self, frame_time: std::time::Instant) {
        let Some(global) = self.global.clone() else {
            return;
        };
        self.in_realm(|scope| {
            let Some(mut scope) = state::scope(scope) else {
                return;
            };
            let now = {
                let (state, _) = scope.state();
                state
                    .dom
                    .read(|cx| cx.time_at(cx.worker_global_context(global.get(cx.gc)), frame_time))
            };
            let root = dom::GlobalRoot::WorkerGlobal(global);
            dom_api::run_animation_frame_callbacks(
                &mut crate::listeners::Host { scope: &mut scope },
                &root,
                now,
            );
            state::report(&mut scope);
        });
    }

    fn deliver_report(&mut self, report: &protocol::reporting::WireDeliveredReport) {
        let Some(global) = self.global.clone() else {
            return;
        };
        self.state().dom.mutate(|cx| {
            let context = cx.worker_global_context(global.get(cx.gc));
            dom_api::reporting::deliver_report_to_context(cx, context, report);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NullGlobalHost;
    impl dom_api::WorkerGlobalHost for NullGlobalHost {
        fn post_to_owner(&self, _: dom::SerializedMessage) {}
        fn close(&self) {}
        fn report_error(&self, _: dom_api::WorkerError) {}
        fn fetch_script(&self, _: &url::Url) -> dom_api::FetchedScript {
            dom_api::FetchedScript {
                script: None,
                csp_violations: Vec::new(),
            }
        }
        fn start_fetch(&self, _: &dom::FetchRequest) {}
        fn cancel_fetch(&self, _: u64) {}
        fn register_blob_url(&self, _: &str, _: &dom::BlobData) {}
        fn revoke_blob_url(&self, _: &str) {}
        fn start_module_fetch(
            &self,
            _: &url::Url,
            _: dom::ModuleType,
            _: dom::ScriptCors,
            _: bool,
            _: Option<&url::Url>,
            _: dom::ReferrerPolicy,
        ) -> u64 {
            0
        }
    }

    #[test]
    fn drain_pending_csp_reports_empties_worker_report_queue() {
        use site::csp::{Delivery, Disposition, Policy, SelfSource};

        let url = url::Url::parse("https://example.test/w.js").unwrap();
        let own = SelfSource::new("https", "example.test", Some(443));
        let policies: std::sync::Arc<[Policy]> = [Policy::parse(
            "script-src 'self'; report-uri https://example.test/csp-report",
            Disposition::Enforce,
            Delivery::Header,
            &own,
        )]
        .into();
        let make_engine = || {
            let mut engine = V8WorkerEngine::new(
                EngineSettings { web_tests: false },
                dom::WorkerKind::Dedicated,
            );
            engine.create_global(
                dom_api::WorkerGlobalParams {
                    url: url.clone(),
                    origin: url.origin(),
                    name: String::new(),
                    time_origin: std::time::Instant::now(),
                    user_agent: "Machopo/1".to_owned(),
                    accept_languages: Default::default(),
                    webdriver: false,
                    module: false,
                    cross_origin_isolated: false,
                    is_secure_context: true,
                    prohibits_mixed_security_contexts: true,
                    insecure_requests_policy:
                        site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
                    agent_cluster: dom::AgentCluster::origin_keyed(0, url.origin()),
                    referrer_policy: dom::ReferrerPolicy::Default,
                    content_security_policies: std::sync::Arc::clone(&policies),
                },
                Box::new(NullGlobalHost),
            );
            engine
        };
        let script = ClassicScript {
            source: "try { eval('1'); } catch (_) {}",
            url: url.as_str(),
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        };

        // First engine proves the violation genuinely queues a pending CSP report
        // (distinct engines avoid per-ExecutionContext network report deduplication).
        let mut baseline = make_engine();
        assert_eq!(baseline.run_classic_script(&script), ScriptRunOutcome::Ran);
        assert_eq!(baseline.state().dom.take_pending_csp_reports().len(), 1);

        // Second engine runs the same violation, drains via WorkerEngine, and must be empty.
        let mut drained = make_engine();
        assert_eq!(drained.run_classic_script(&script), ScriptRunOutcome::Ran);
        drained.drain_pending_csp_reports();
        assert!(
            drained.state().dom.take_pending_csp_reports().is_empty(),
            "drain_pending_csp_reports must empty the pending CSP report queue"
        );
    }
}
