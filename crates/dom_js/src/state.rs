//! The isolate's DOM (Blink's `V8PerIsolateData`, with the thread's
//! `ThreadState`): its heap, which V8's major GCs mark (the state is the
//! isolate's embedder heap, registered as it is made, as Chrome attaches a
//! thread's cppgc heap to its isolate), and what its bindings keep: the
//! strings' cache, the interfaces' templates and the wrappers'
//! boilerplates. In the isolate's state (`bindings::set_isolate_state_with_embedder_heap`),
//! dropped with the isolate (`V8PerIsolateData`'s drop), borrowed only
//! through the isolate (`Scope`): its holder can't call V8 meanwhile but
//! for what allocates nothing (`bindings::NoGc`), so V8's GC, which reaches
//! the DOM through the state, never runs in an operation of it.

use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

use base::memory::{self, Part};
use dom::Dom;

use crate::named::NamedCalls;
use crate::strings::StringCache;
use crate::templates::GlobalKind;

/// How far the DOM's used bytes move before V8 is told (cppgc tells it as
/// its allocation buffers fill).
const REPORT_BYTES: usize = 64 << 10;

/// A wrapper boilerplate, and the context it was made in.
type Boilerplate = (v8::Global<v8::Context>, bindings::Boilerplate);

/// A scope of an isolate whose state is the DOM's.
pub(crate) type Scope<'a, 's, 'i> = bindings::StateScope<'a, 's, 'i, State>;

pub(crate) struct State {
    /// The heap's counted bytes (`Dom::counted_bytes`) when V8 was last
    /// told its used ones (a major GC's end tells it the live ones itself:
    /// the next report, past `REPORT_BYTES` from these, tells it the size
    /// since).
    reported: usize,
    /// What takes this engine's ports out of the process and brings them
    /// in (the host's; a bridge that closes them till it gives one): shared
    /// with whichever thread passes a port's messages on, so counted.
    pub(crate) port_bridge: std::sync::Arc<dyn dom_api::PortBridge>,
    /// What a member's operation reads (a borrow of it alone, beside the
    /// DOM's: `info_front::InfoOp`).
    pub(crate) caches: Caches,
    /// The kind of global the isolate's realms have, one for them all (a
    /// window's engine's or a worker's): which members its templates have
    /// (`Member::exposed`).
    pub(crate) kind: GlobalKind,
    /// Each interface's template, by its index in `INTERFACES`, and
    /// `DOMException`'s after them: made at the first use.
    pub(crate) templates: Vec<Option<v8::Global<v8::FunctionTemplate>>>,
    /// Per-interface `[SecureContext]` members withheld from the shared
    /// per-isolate `FunctionTemplate` and installed lazily per secure
    /// `v8::Context`.
    pub(crate) secure_members: Vec<Option<crate::templates::SecureMembers>>,
    /// Whether `INTERFACES[i]` or any ancestor has at least one `[SecureContext]`
    /// member in `secure_members` (avoids walking the parent chain on boilerplate
    /// misses for the common case).
    pub(crate) has_secure_in_chain: Vec<bool>,
    /// Per-isolate private marker attached to interface functions and prototypes
    /// once their `[SecureContext]` members have been installed in a context, so
    /// repeat accesses are O(1) and `delete`d properties are never resurrected.
    pub(crate) secure_marker: Option<v8::Global<v8::Private>>,
    /// Per-isolate private marker attached to a `#[global]` object's prototype
    /// once own `[SecureContext]` members have been installed on the global
    /// (stored on the per-realm prototype rather than the recycled `WindowProxy`).
    pub(crate) secure_global_marker: Option<v8::Global<v8::Private>>,
    /// Each interface's wrapper boilerplate, wrapping nothing, and its
    /// context: a new wrapper in that context is a copy of it (Blink's
    /// `V8PerContextData`'s wrapper boilerplates); in another, it is made
    /// anew there. Strong: a realm that goes has its own taken out
    /// (`templates::forget_realm`).
    pub(crate) boilerplates: Vec<Option<Boilerplate>>,
    /// Each interface's named properties' special operations, by its index
    /// in `INTERFACES`: found as its template is made.
    pub(crate) named: Vec<NamedCalls>,
    /// The cross-origin objects' functions' templates, by their numbers in
    /// `cross_origin::FUNCTIONS`: made at the first use.
    pub(crate) cross_origin: Vec<Option<v8::Global<v8::FunctionTemplate>>>,
    /// The mutation observers' microtask's function's template, made at
    /// the first delivery.
    pub(crate) deliver: Option<v8::Global<v8::FunctionTemplate>>,
    /// The backup element queue's microtask's function's template, made
    /// at the first.
    pub(crate) process_reactions: Option<v8::Global<v8::FunctionTemplate>>,
    /// The `<img>`s' image data's microtask's function (`UpdateImages`),
    /// made at the first.
    pub(crate) update_images: Option<v8::Global<v8::FunctionTemplate>>,
    /// The media elements' microtask's (`UpdateMedia`), as `update_images`.
    pub(crate) update_media: Option<v8::Global<v8::FunctionTemplate>>,
    /// The observable array attributes' operations' templates, as their
    /// interfaces' templates are made: what an attribute's accessors are
    /// given the number of (`observable_array`).
    pub(crate) observable: Vec<crate::observable_array::ObservableTemplates>,
    /// The functions of the members returning a promise, each called by
    /// the one installed in its place (`templates::rejecting`), by its
    /// number there.
    pub(crate) rejecting: Vec<v8::Global<v8::FunctionTemplate>>,
    /// The names' V8 strings made (`Caches::names`), for the tests.
    pub(crate) names_made: u64,
    /// The members' string arguments converted by `ToString`
    /// (`strings::arg_string`: none that was a string already), for the
    /// tests.
    pub(crate) string_conversions: u64,
    /// Exceptions listeners and timers threw that no `error` listener
    /// canceled (logged), for the tests.
    pub(crate) uncaught_exceptions: u64,
    /// What `testRunner.reportHarnessResults` was last given, until the
    /// host takes it (`EngineLocalRoot::take_harness_results` /
    /// `ScriptEngine::take_harness_results`), keyed by the reporting local
    /// root (`None` for a worker).
    pub(crate) harness_results: Vec<(Option<dom_api::FrameId>, String)>,
    /// Whether this engine runs with `web_tests` enabled (for installing
    /// `testRunner` on script-opened windows too).
    pub(crate) web_tests: bool,
    /// The WebDriver scripts that have settled since the host last asked
    /// (`ScriptEngine::take_webdriver_results`): their ids and results.
    pub(crate) webdriver_results: Vec<(
        u64,
        Result<dom_api::WebDriverValue, dom_api::WebDriverScriptError>,
    )>,
    /// The resolvers of the DOM's pending promises (`whenDefined`'s,
    /// `decode()`'s), by the number the DOM keeps for each
    /// (`Cx::add_when_defined`, `Cx::image_decode`): V8's handles,
    /// which the DOM's heap can't hold but as an object's (a resolver
    /// isn't one V8 lets be cast back to). A window that goes takes its
    /// registry's pending `whenDefined` out (`FrameHost::forget_promises`).
    pub(crate) when_defined: rustc_hash::FxHashMap<u64, v8::Global<v8::PromiseResolver>>,
    /// Resolvers for in-flight `FontFaceSet.prototype.load()` aggregate
    /// promises, keyed by `next_font_load_promise` because `v8::PromiseResolver`
    /// cannot be downcast back from a `v8::Value`.
    pub(crate) font_load_promises: rustc_hash::FxHashMap<u64, v8::Global<v8::PromiseResolver>>,
    pub(crate) next_font_load_promise: base::SequenceNumber<u64>,
    /// Every local root's layout, the host's (`EngineLocalRoot::set_layout`):
    /// lent on demand by target document (`dom_api::ApiCx::with_layouts`).
    /// In a box of its own: in the state, beside the fields each call
    /// writes, every operation that is handed its address ran slower
    /// (`setAttribute` 256 → 332 cycles, the same instructions), though
    /// none touched it.
    pub(crate) layouts: Box<dom_api::Layouts>,
    /// The pages, local roots, and browsing contexts: their realms,
    /// documents, and per-local-root hosts/sinks (`frames`).
    /// Before the DOM: their roots go first.
    pub(crate) frames: crate::frames::Frames,
    /// The inspector's context group the next local root's realms get.
    pub(crate) context_groups: base::SequenceNumber<i32>,
    /// The opaque origins made, numbered.
    pub(crate) opaque_origins: u64,
    /// A worker's isolate's realm, for its modules (`modules`); none in a
    /// page's. Before the DOM, as `frames`.
    pub(crate) worker_realm: Option<crate::modules::WorkerRealm>,
    /// Isolated, lazily created context used to compile and execute HTML
    /// `<input pattern>` regular expressions without exposing or depending on
    /// author-mutable `RegExp` intrinsics (Blink's
    /// `V8PerIsolateData::EnsureScriptRegexpContext`). Dropped before `dom`.
    pub(crate) script_regexp_context: Option<v8::Global<v8::Context>>,
    /// The DOM: each operation borrows it from the isolate (`Front::read`,
    /// `Front::mutate`); V8's major GCs between them (`EmbedderHeapState`).
    /// Last, as fields drop in order: the roots above (the frames', in
    /// `layouts` and `frames`) go before their heap.
    pub(crate) dom: Dom,
}

/// The state's caches a member's operation reads.
pub(crate) struct Caches {
    pub(crate) strings: StringCache,
    /// The names table's V8 strings, by number, made the first time one is
    /// returned: held strongly, as the names are (the table never shrinks).
    pub(crate) names: Vec<Option<v8::Global<v8::String>>>,
    /// Plain element names by their V8 string's identity
    /// (`front::NAME_SLOTS`): a slot by the internalized string's hash
    /// holds the name's number plus one (0: none), whose string in
    /// `names` is the one a literal of the name is. Filled as names are
    /// told by their text; a slot two names share holds the later.
    pub(crate) name_slots: Box<[Cell<u32>; crate::front::NAME_SLOTS]>,
    /// Plain attribute names by their V8 string's identity, as
    /// `name_slots`: a table of their own, so that neither kind takes the
    /// other's slots and neither checks which kind a slot's name is.
    pub(crate) attribute_slots: Box<[Cell<u32>; crate::front::NAME_SLOTS]>,
    /// Wrappers made, for the tests: counted in an operation too, where the
    /// caches are shared.
    pub(crate) wrappers_made: Cell<u64>,
    /// Wrappers made ahead of a new node (`Front::prepare_new_node`) that
    /// weren't its interface's, for the tests.
    pub(crate) wrappers_wasted: Cell<u64>,
    /// Wrappers made ahead of a new node that became its wrapper in the
    /// operation that made it (no root, no operation after), for the
    /// tests.
    pub(crate) wrappers_ahead: Cell<u64>,
    /// Results that were text carried out of the operation as it was
    /// (`OpFront::ret_fresh_string`: no string of the DOM's made of it),
    /// for the tests.
    pub(crate) fresh_strings: Cell<u64>,
    /// Cold host services packed behind a single heap indirection at the tail
    /// of `Caches` so hot binding tables (`strings`, `names`, `name_slots`,
    /// `attribute_slots`) stay compact and cache-line stable.
    pub(crate) hosts: Box<HostServices>,
}

/// Cold host services owned by the isolate, accessed on host boundary calls
/// (Web Workers, Web Storage, Cookies, IndexedDB, remote blobs, and Web
/// Streams) rather than hot DOM attribute/node lookups.
#[derive(Default)]
pub(crate) struct HostServices {
    pub(crate) worker_host: Option<Box<dyn dom_api::WorkerHost>>,
    pub(crate) worker_global_host: Option<Box<dyn dom_api::WorkerGlobalHost>>,
    pub(crate) storage_host: Option<Box<dyn dom_api::StorageHost>>,
    pub(crate) cookie_host: Option<Box<dyn dom_api::CookieHost>>,
    pub(crate) indexed_db: crate::indexed_db::IdbState,
    pub(crate) storage_estimate_sink: Option<dom_api::StorageEstimateSink>,
    pub(crate) blob_reads: RemoteBlobState,
    pub(crate) stream_sink: Option<std::rc::Rc<dyn dom_api::StreamSink>>,
    pub(crate) streams: crate::streams::StreamsCache,
}

impl HostServices {
    pub(crate) fn start_blob_read(
        &mut self,
        handle: dom::RemoteBlob,
        offset: u64,
        len: u64,
        pending: dom_api::PendingRemoteBlobRead,
    ) -> Option<u64> {
        let report_progress = matches!(
            pending.consumer,
            dom_api::RemoteBlobConsumer::FileReader { .. }
        );
        let id = self.blob_reads.next_id();
        let sink = self.stream_sink.as_deref()?;
        self.blob_reads.pending.insert(id, pending);
        sink.start_blob_read(id, handle, offset, len, report_progress);
        Some(id)
    }

    pub(crate) fn cancel_blob_read(
        &mut self,
        read_id: u64,
    ) -> Option<dom_api::PendingRemoteBlobRead> {
        let removed = self.blob_reads.pending.remove(&read_id);
        if let Some(sink) = self.stream_sink.as_deref() {
            sink.cancel_blob_read(read_id);
        }
        removed
    }
}

impl Drop for HostServices {
    fn drop(&mut self) {
        if let Some(sink) = self.stream_sink.as_deref() {
            for read_id in self.blob_reads.pending.keys().copied() {
                sink.cancel_blob_read(read_id);
            }
        }
        self.blob_reads.pending.clear();
        self.streams.cancel_all_remote(self.stream_sink.as_deref());
    }
}

/// Per-thread in-flight remote blob consumer roots and `web_tests`-only pending
/// `testRunner.createTestRemoteBlob` promises.
#[derive(Default)]
pub(crate) struct RemoteBlobState {
    next_id: u64,
    pub(crate) pending: rustc_hash::FxHashMap<u64, dom_api::PendingRemoteBlobRead>,
    pub(crate) pending_test_blobs:
        rustc_hash::FxHashMap<u64, (v8::Global<v8::Context>, v8::Global<v8::PromiseResolver>)>,
}

impl RemoteBlobState {
    pub(crate) fn next_id(&mut self) -> u64 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }
}

impl bindings::EmbedderHeapState for State {
    fn start(&mut self, sink: Arc<dyn elise::JsEdgeSink>) -> Option<elise::WrapperMarker> {
        Some(self.dom.start_marking(sink))
    }

    fn advance(&mut self, budget: Duration, atomic: bool) -> bool {
        self.dom.advance_marking(atomic, budget)
    }

    fn end(&mut self) -> usize {
        self.dom.finish_marking()
    }

    fn memory(&mut self) -> base::memory_dump::Amount {
        let stats = self.dom.stats();
        base::memory_dump::Amount::new(stats.used_bytes as u64, stats.committed_bytes as u64)
    }

    /// The DOM in a heap snapshot, after V8's GC: every object of its heap,
    /// a node detached when it is out of every document's tree (Blink's
    /// `V8EmbedderGraphBuilder`).
    fn snapshot(&mut self, graph: &mut bindings::HeapGraph<'_, '_, '_, '_>) {
        self.dom.walk(|cx, walk| {
            graph.add_heap(walk, |object| match cx.is_detached(object.get()) {
                Some(true) => bindings::Detachedness::Detached,
                Some(false) => bindings::Detachedness::Attached,
                None => bindings::Detachedness::Unknown,
            });
        });
    }
}

/// The DOM's heap's options. No nursery: what has a wrapper is old from its
/// allocation (V8's reference to it never moves), the data hung on it with
/// it, and the few short-lived objects left were no cheaper scavenged than
/// left to the old generation's GCs (Blink's heap has no young generation
/// either). `MACHOPO_GC_OPTIONS` (`given`, comma-separated) changes them for
/// the GC's test runs: `stress` (a GC's work at every safepoint), `verify`
/// (the heap checked after each GC), `nursery=BYTES`; an option it doesn't
/// know is warned of and left out, as V8 does an unknown flag.
pub(crate) fn heap_options(given: Option<&str>) -> elise::HeapOptions {
    let mut options = elise::HeapOptions {
        driven: true,
        nursery_bytes: 0,
        ..elise::HeapOptions::default()
    };
    for option in given
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|option| !option.is_empty())
    {
        match option.split_once('=') {
            None if option == "stress" => options.stress = true,
            None if option == "verify" => options.verify = true,
            Some(("nursery", bytes)) if let Ok(bytes) = bytes.parse() => {
                options.nursery_bytes = bytes;
            }
            _ => tracing::warn!(
                option,
                "MACHOPO_GC_OPTIONS: an option the DOM's heap doesn't know"
            ),
        }
    }
    options
}

/// Makes the isolate's DOM and registers it with V8, unless it has it, for
/// realms whose global is of `kind`.
///
/// # Panics
///
/// If the isolate has another embedder state, or realms of another kind of
/// global.
pub(crate) fn install(isolate: &mut v8::Isolate, kind: GlobalKind) {
    let _part = memory::part(Part::Script);
    if let Some(state) = bindings::isolate_state_mut::<State>(isolate) {
        assert_eq!(state.kind, kind, "an isolate's realms' globals of one kind");
        return;
    }
    // And `DOMException`'s and `QuotaExceededError`'s.
    let slots = dom_api::INTERFACES.len().saturating_add(2);
    bindings::set_isolate_state_with_embedder_heap(
        isolate,
        State {
            dom: Dom::with_platform(
                heap_options(std::env::var("MACHOPO_GC_OPTIONS").ok().as_deref()),
                bindings::gc_platform(),
            ),
            reported: 0,
            port_bridge: std::sync::Arc::new(dom_api::NoPortBridge),
            kind,
            caches: Caches {
                strings: StringCache::new(),
                names: Vec::new(),
                name_slots: Box::new([const { Cell::new(0) }; crate::front::NAME_SLOTS]),
                attribute_slots: Box::new([const { Cell::new(0) }; crate::front::NAME_SLOTS]),
                wrappers_made: Cell::new(0),
                wrappers_wasted: Cell::new(0),
                wrappers_ahead: Cell::new(0),
                fresh_strings: Cell::new(0),
                hosts: Box::new(HostServices::default()),
            },
            templates: (0..slots).map(|_| None).collect(),
            secure_members: (0..slots).map(|_| None).collect(),
            has_secure_in_chain: vec![false; slots],
            secure_marker: None,
            secure_global_marker: None,
            boilerplates: (0..slots).map(|_| None).collect(),
            named: vec![NamedCalls::default(); slots],
            cross_origin: (0..crate::cross_origin::FUNCTION_COUNT)
                .map(|_| None)
                .collect(),
            deliver: None,
            process_reactions: None,
            update_images: None,
            update_media: None,
            observable: Vec::new(),
            rejecting: Vec::new(),
            names_made: 0,
            string_conversions: 0,
            uncaught_exceptions: 0,
            harness_results: Vec::new(),
            web_tests: false,
            webdriver_results: Vec::new(),
            when_defined: rustc_hash::FxHashMap::default(),
            font_load_promises: rustc_hash::FxHashMap::default(),
            next_font_load_promise: base::SequenceNumber::starting_at(1),
            layouts: Box::new(dom_api::Layouts::new()),
            frames: crate::frames::Frames::new(),
            context_groups: base::SequenceNumber::starting_at(1),
            opaque_origins: 0,
            worker_realm: None,
            script_regexp_context: None,
        },
    );
    // A delete, a define or a prototype set across origins: a
    // `SecurityError`, not V8's `TypeError`.
    bindings::set_state_refused_access::<State, crate::cross_origin::CrossOrigin>(isolate);
    isolate.set_host_import_module_dynamically_callback(crate::modules::import_dynamically);
    // `Error.isError` of a `DOMException`.
    bindings::set_native_error_check(isolate, crate::exception::is_dom_exception);
    // `SharedArrayBuffer` in a realm with the cross-origin isolated
    // capability alone.
    bindings::set_shared_array_buffer_check(
        isolate,
        crate::conditional_features::shared_array_buffer_allowed,
    );
    // Strings compiled as script, and WebAssembly, asked of the realm's
    // Content Security Policies.
    bindings::set_code_generation_checks(
        isolate,
        crate::conditional_features::string_compilation_allowed,
        crate::conditional_features::wasm_compilation_allowed,
    );
    // `WebAssembly.compileStreaming` and `instantiateStreaming`, which V8
    // gives the realms made after this.
    isolate.set_wasm_streaming_callback(crate::wasm_response::compile_streaming);
}

/// `scope`, if its isolate has the DOM (checked once).
pub(crate) fn scope<'a, 's, 'i>(scope: &'a mut v8::PinScope<'s, 'i>) -> Option<Scope<'a, 's, 'i>> {
    bindings::StateScope::new(scope)
}

/// After an operation that may allocate (or change the DOM): the mutation
/// observers' microtask queued if the operation queued the first record;
/// V8 told the DOM's used bytes once they moved enough, as V8 may start or
/// advance a GC now, the state no longer borrowed.
pub(crate) fn report(scope: &mut Scope<'_, '_, '_>) {
    let (microtasks, used) = {
        let (state, _) = scope.state_mut();
        (state.dom.take_microtasks(), moved(state))
    };
    report_these(scope, microtasks, used);
}

/// `report`, as a member's operation is about to run script of its own
/// (a custom element reaction it left, a script `document.write()`
/// wrote): what it left so far is done first, not as the member returns.
/// The mutation observers' microtask comes before any that script queues
/// (DOM queues it with the first record); the iframes' and script
/// elements' steps come before the reactions (HTML's post-connection
/// steps: Blink makes an iframe's frame, and runs a script, as it is
/// inserted); and a call that script makes finds none of the operation's
/// left to report as its own.
pub(crate) fn report_before_script(scope: &mut Scope<'_, '_, '_>) {
    report(scope);
}

/// The DOM's used bytes, if they moved enough since V8 was last told
/// (noted as told).
#[inline(always)]
pub(crate) fn moved(state: &mut State) -> Option<usize> {
    // How far it moved, by what the heap counts (at once, its buffers
    // whole); what it uses, exactly, only when V8 is told.
    let counted = state.dom.counted_bytes();
    let moved = counted.abs_diff(state.reported) >= REPORT_BYTES;
    if moved {
        state.reported = counted;
    }
    moved.then(|| state.dom.used_bytes())
}

/// `report`'s second half, the state no longer borrowed: `microtasks`
/// queued, V8 told the DOM uses `used` bytes.
pub(crate) fn report_these(
    scope: &mut Scope<'_, '_, '_>,
    microtasks: dom::Microtasks,
    used: Option<usize>,
) {
    if !microtasks.is_empty() {
        queue_microtasks(scope, microtasks);
    }
    if let Some(used) = used {
        bindings::report_embedder_used_size(scope.scope(), used);
    }
}

/// HTML's "queue a mutation observer microtask": a microtask that delivers
/// the records (`dom_api::deliver_mutations`), queued after the
/// operation that queued the first since the last delivery (V8 allocates:
/// not in one). Out of line: most calls queue none.
#[cold]
#[inline(never)]
pub(crate) fn queue_mutation_delivery(scope: &mut Scope<'_, '_, '_>) {
    let cached = {
        let (state, mut no_gc) = scope.state();
        state.deliver.as_ref().map(|template| no_gc.local(template))
    };
    let template = match cached {
        Some(template) => template,
        None => {
            let template =
                bindings::state_function_template::<State, Deliver>(scope.scope(), |builder| {
                    builder
                });
            let global = v8::Global::new(scope.scope(), template);
            scope.state_mut().0.deliver = Some(global);
            template
        }
    };
    let scope = scope.scope();
    if let Some(function) = template.get_function(scope) {
        scope.enqueue_microtask(function);
    }
}

/// The iframes' and script elements' steps for what happened to them in
/// the operation, before the call returns (`dom_api::update_elements`),
/// or before the custom element reactions it left. Out of line: most calls
/// change none.
#[cold]
#[inline(never)]
pub(crate) fn update_elements(scope: &mut Scope<'_, '_, '_>) {
    dom_api::update_elements(&mut crate::listeners::Host { scope });
}

/// The microtasks the operations asked for, queued, and the iframes' and
/// scripts' steps they left run: out of line, most calls queue none.
#[cold]
#[inline(never)]
fn queue_microtasks(scope: &mut Scope<'_, '_, '_>, mut microtasks: dom::Microtasks) {
    if microtasks.mutations() {
        queue_mutation_delivery(scope);
    }
    if microtasks.reactions() {
        queue_backup_element_queue(scope);
    }
    if microtasks.images() {
        queue_image_updates(scope);
    }
    queue_media_steps(scope, microtasks);
    // Not a microtask: the iframes' and scripts' steps, before the call
    // returns. Preparing a `<script>` here queues its fetch (`SCRIPTS`) and
    // may record stack/CSP/microtask bits; fold them in before dispatch below.
    if microtasks.elements() {
        update_elements(scope);
        let extra = scope.state_mut().0.dom.take_microtasks();
        if extra.mutations() {
            queue_mutation_delivery(scope);
        }
        if extra.reactions() {
            queue_backup_element_queue(scope);
        }
        if extra.images() {
            queue_image_updates(scope);
        }
        queue_media_steps(scope, extra);
        microtasks = microtasks.union(extra);
    }
    // Neither: the promises the operation's animations settled, before the
    // call returns.
    if microtasks.animations() {
        dom_api::settle_animation_notices(&mut crate::listeners::Host { scope });
    }
    // Evaluate connected `<input pattern>` elements whose stylesheets may read
    // `:valid` / `:invalid` before returning to script, folding in any `STACKS`
    // bit raised by invalid-pattern console errors right below.
    if microtasks.patterns() {
        crate::listeners::flush_pending_validity_patterns(scope, true);
        let extra = scope.state_mut().0.dom.take_microtasks();
        microtasks = microtasks.union(extra);
    }
    // Nor the stack of the script that asked for loads in the operation,
    // for DevTools, and where the script is for the console's messages and
    // the violations it left (V8 allocates: not in one). One by an element
    // the scripts' steps above prepared comes after the operation's bits
    // were taken: the DOM is asked afresh.
    let violations = scope.state().0.dom.csp_violations_unplaced();
    if microtasks.stacks() || violations {
        place_at_script(scope);
        if microtasks.stacks() && scope.state().0.dom.request_stacks_awaited() {
            let stack = capture_stack(scope);
            scope.state().0.dom.note_request_stacks(stack);
        }
    }
    // Nor the `fetch()`es: sent before the call returns, after the blob
    // URLs the operation registered (`update_elements`).
    if microtasks.fetches() {
        crate::frames::send_fetches(scope);
    }
    // Nor the scripts it prepared: requested as they were (Blink's
    // `ScriptLoader::PrepareScript`), their stacks noted above.
    if microtasks.scripts() {
        crate::frames::send_all_script_fetches(scope.state_mut().0);
    }
    // Nor windows that just gained a `storage` listener: open their storage
    // areas before the call returns so they observe subsequent changes.
    if microtasks.storage_listeners() {
        dom_api::open_for_listeners(&mut crate::listeners::Host { scope });
    }
    // Nor `document.domain` changes: realms sharing the origin document lose
    // their shared V8 security token before the setter returns so the next
    // cross-frame access evaluates `same_origin_domain`.
    if microtasks.domains() {
        crate::frames::update_domain_tokens(scope);
    }
}

/// The console's messages and the violations waiting to be placed at the
/// script running, placed there (or where they said, with none running).
pub(crate) fn place_at_script(scope: &mut Scope<'_, '_, '_>) {
    let notes = scope.state().0.dom.console_notes_unplaced();
    let violations = scope.state().0.dom.csp_violations_unplaced();
    if !notes && !violations {
        return;
    }
    let place = script_place(scope);
    let (state, _) = scope.state_mut();
    if notes {
        // DevTools' lines are 0-based.
        state.dom.place_console_notes(
            place
                .as_ref()
                .map(|place| (place.url.clone(), place.line.saturating_sub(1))),
        );
    }
    if violations {
        state
            .dom
            .mutate(|cx| cx.place_csp_violations(place.as_ref()));
    }
}

/// The URL, line and column of the script running, its innermost frame's
/// (Blink's `CaptureSourceLocation`): none outside script.
pub(crate) fn script_place(scope: &mut Scope<'_, '_, '_>) -> Option<dom::ScriptPlace> {
    let scope = scope.scope();
    let stack = v8::StackTrace::current_stack_trace(scope, 1)?;
    // V8 reads past an empty stack's frames: one is asked for only if
    // there is (a user's click runs no script).
    if stack.get_frame_count() == 0 {
        return None;
    }
    let frame = stack.get_frame(scope, 0)?;
    let url = frame.get_script_name(scope)?.to_rust_string_lossy(scope);
    // V8's are 1-based; 0 is no position.
    let line = u32::try_from(frame.get_line_number()).unwrap_or(0);
    let column = u32::try_from(frame.get_column()).unwrap_or(0);
    Some(dom::ScriptPlace { url, line, column })
}

/// The stack of the script running, with every async parent, as DevTools'
/// `Runtime.StackTrace` (JSON): what a request's or a frame's initiator
/// shows. None outside script, or without the inspector.
pub(crate) fn capture_stack(scope: &mut Scope<'_, '_, '_>) -> Option<std::rc::Rc<str>> {
    bindings::devtools::capture_stack(scope.scope(), i32::MAX).map(std::rc::Rc::from)
}

/// HTML's microtask of "update the image data" (`Cx::take_image_updates`),
/// queued after the operation that queued the first since the last.
#[cold]
#[inline(never)]
fn queue_image_updates(scope: &mut Scope<'_, '_, '_>) {
    let cached = {
        let (state, mut no_gc) = scope.state();
        state
            .update_images
            .as_ref()
            .map(|template| no_gc.local(template))
    };
    let template = match cached {
        Some(template) => template,
        None => {
            let template = bindings::state_function_template::<State, UpdateImages>(
                scope.scope(),
                |builder| builder,
            );
            let global = v8::Global::new(scope.scope(), template);
            scope.state_mut().0.update_images = Some(global);
            template
        }
    };
    let scope = scope.scope();
    if let Some(function) = template.get_function(scope) {
        scope.enqueue_microtask(function);
    }
}

/// The `<img>`s' image data's microtask, out of any operation.
struct UpdateImages;

impl bindings::StateCallback<State> for UpdateImages {
    fn call<'s>(
        mut scope: Scope<'_, 's, '_>,
        _: v8::FunctionCallbackArguments<'s>,
        _: v8::ReturnValue<'s>,
    ) {
        dom_api::run_image_updates(&mut crate::listeners::Host { scope: &mut scope });
        report(&mut scope);
    }
}

/// The media elements' microtask queued (`Cx::take_media_updates`), if the
/// operation asked for it; before that the promises it settled, whose
/// reactions come first.
fn queue_media_steps(scope: &mut Scope<'_, '_, '_>, microtasks: dom::Microtasks) {
    if microtasks.plays() {
        dom_api::settle_plays(&mut crate::listeners::Host { scope });
    }
    if microtasks.media() {
        queue_media_updates(scope);
    }
}

#[cold]
#[inline(never)]
fn queue_media_updates(scope: &mut Scope<'_, '_, '_>) {
    let cached = {
        let (state, mut no_gc) = scope.state();
        state
            .update_media
            .as_ref()
            .map(|template| no_gc.local(template))
    };
    let template = match cached {
        Some(template) => template,
        None => {
            let template =
                bindings::state_function_template::<State, UpdateMedia>(scope.scope(), |builder| {
                    builder
                });
            let global = v8::Global::new(scope.scope(), template);
            scope.state_mut().0.update_media = Some(global);
            template
        }
    };
    let scope = scope.scope();
    if let Some(function) = template.get_function(scope) {
        scope.enqueue_microtask(function);
    }
}

/// The media elements' microtask, out of any operation.
struct UpdateMedia;

impl bindings::StateCallback<State> for UpdateMedia {
    fn call<'s>(
        mut scope: Scope<'_, 's, '_>,
        _: v8::FunctionCallbackArguments<'s>,
        _: v8::ReturnValue<'s>,
    ) {
        dom_api::run_media_updates(&mut crate::listeners::Host { scope: &mut scope });
        report(&mut scope);
    }
}

/// HTML's microtask processing the backup element queue (the elements
/// whose reactions were enqueued out of any `[CEReactions]` member: the
/// parser's, an event's), queued after the operation that put the first
/// in it. Out of line: most calls queue none.
#[cold]
#[inline(never)]
fn queue_backup_element_queue(scope: &mut Scope<'_, '_, '_>) {
    let cached = {
        let (state, mut no_gc) = scope.state();
        state
            .process_reactions
            .as_ref()
            .map(|template| no_gc.local(template))
    };
    let template = match cached {
        Some(template) => template,
        None => {
            let template = bindings::state_function_template::<State, ProcessReactions>(
                scope.scope(),
                |builder| builder,
            );
            let global = v8::Global::new(scope.scope(), template);
            scope.state_mut().0.process_reactions = Some(global);
            template
        }
    };
    let scope = scope.scope();
    if let Some(function) = template.get_function(scope) {
        scope.enqueue_microtask(function);
    }
}

/// The backup element queue's microtask: its reactions invoked, out of
/// any operation.
struct ProcessReactions;

impl bindings::StateCallback<State> for ProcessReactions {
    fn call<'s>(
        mut scope: Scope<'_, 's, '_>,
        _: v8::FunctionCallbackArguments<'s>,
        _: v8::ReturnValue<'s>,
    ) {
        dom_api::process_backup_element_queue(&mut crate::listeners::Host { scope: &mut scope });
        report(&mut scope);
    }
}

/// The mutation observers' microtask: the records delivered, out of any
/// operation.
struct Deliver;

impl bindings::StateCallback<State> for Deliver {
    fn call<'s>(
        mut scope: Scope<'_, 's, '_>,
        _: v8::FunctionCallbackArguments<'s>,
        _: v8::ReturnValue<'s>,
    ) {
        dom_api::deliver_mutations(&mut crate::listeners::Host { scope: &mut scope });
        // What the callbacks changed may queue another delivery.
        report(&mut scope);
    }
}

#[cfg(test)]
mod tests {
    use super::heap_options;

    #[test]
    fn the_heaps_options_are_the_renderers_unless_given() {
        let options = heap_options(None);
        assert!(options.driven && !options.stress && !options.verify);
        assert_eq!(options.nursery_bytes, 0);
        let options = heap_options(Some(" stress, verify,nursery=1048576,"));
        assert!(options.driven && options.stress && options.verify);
        assert_eq!(options.nursery_bytes, 1 << 20);
        // Unknown and malformed ones are left out.
        let options = heap_options(Some("fast,nursery=many,stress"));
        assert!(options.stress && !options.verify);
        assert_eq!(options.nursery_bytes, 0);
    }
}
