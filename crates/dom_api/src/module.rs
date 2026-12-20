//! A realm's module system, the engine-free half (Blink's `Modulator`,
//! `ModuleMap` and `ModuleTreeLinker`, which a `ScriptState` has): fetches
//! each module graph a module script needs, once per URL, resolving
//! specifiers as HTML says; the engine compiles, links and runs (reached
//! through a [`ModuleHost`]), its host fetches.
//!
//! One per realm (HTML's module map is per realm), the engine's to keep.
//! Everything here is numbers and URLs: the modules themselves are the
//! engine's.

use std::collections::{HashMap, HashSet, VecDeque};

use base::SequenceNumber;

pub use dom::ModuleType;
use dom::ScriptCors as CredentialsMode;
use site::csp::FetchMetadata;
use url::Url;

/// HTML §8.1.6.5 module map key: `(request URL, module type)`.
type ModuleKey = (Url, ModuleType);

/// A module of a realm, by the engine's number for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModuleScriptId(u32);

impl ModuleScriptId {
    /// For engines: the module's number.
    pub fn new(index: u32) -> Self {
        Self(index)
    }

    /// For engines: the number back.
    pub fn index(self) -> u32 {
        self.0
    }
}

/// What compiling a module gave ([`ModuleHost::compile`]): its number, and
/// what its `import`s and `export … from`s request, in source order, each
/// once (ECMAScript's [[RequestedModules]]); `None` if it doesn't parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledModule {
    pub id: ModuleScriptId,
    pub requests: Option<Vec<ModuleRequest>>,
}

/// One of a module's requests (ECMAScript's ModuleRequest Record): what to
/// import, as written, with its import attributes (keys and values, in
/// source order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleRequest {
    pub specifier: String,
    pub attributes: Vec<(String, String)>,
}

/// The parse error HTML gives a module whose request it can't take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleParseError {
    /// A `SyntaxError`: an import attribute the host doesn't support.
    Syntax(String),
    /// A `TypeError`: a specifier that doesn't resolve, a module type machopo
    /// hasn't.
    Type(String),
}

/// What the module system needs done outside it: fetching, and the
/// engine's part (in the document's realm).
pub trait ModuleHost {
    /// Starts fetching the module at `url`, by CORS with `credentials`;
    /// the request's id, whose response comes back through
    /// [`Modulator::fetched`]. `delays_load`: whether it is of a script's
    /// graph, not an `import()`'s: a document's `load` waits for it (as in
    /// Blink), a module worker's is fetched for its owner (HTML's outside
    /// settings, as its root is). `importer`: the module whose `import` it
    /// is, `None` for a graph's root. `metadata`: what its document's
    /// Content Security Policy asks of besides its URL, the graph's root's
    /// (with parsed SRI hashes from the element's `integrity` attribute or the
    /// import map's `integrity` section). `integrity`: raw SRI metadata for
    /// the fetch (the element's `integrity` attribute when present — even if
    /// empty — otherwise the import map's entry for `url`, if any).
    #[expect(
        clippy::too_many_arguments,
        reason = "HTML's fetch-a-single-module-script options"
    )]
    fn fetch(
        &mut self,
        url: &Url,
        module_type: ModuleType,
        delays_load: bool,
        credentials: CredentialsMode,
        importer: Option<&Url>,
        referrer_policy: dom::ReferrerPolicy,
        metadata: &FetchMetadata,
        integrity: &str,
    ) -> u64;
    /// Compiles a module (its URL, base URL, first line, and `module_type`),
    /// whose fetch options are `credentials`, `referrer_policy` and `metadata`
    /// (what an `import()` in it fetches with).
    #[expect(
        clippy::too_many_arguments,
        reason = "a module and HTML's fetch options for it: each is the module's"
    )]
    fn compile(
        &mut self,
        source: &str,
        url: &Url,
        base_url: &Url,
        line: u32,
        module_type: ModuleType,
        credentials: CredentialsMode,
        referrer_policy: dom::ReferrerPolicy,
        metadata: &FetchMetadata,
    ) -> CompiledModule;
    /// `ScriptEngine::set_module_parse_error`.
    fn set_parse_error(&mut self, module: ModuleScriptId, error: ModuleParseError);
    /// `ScriptEngine::set_module_requests`.
    fn set_requests(&mut self, module: ModuleScriptId, resolved: Vec<ModuleScriptId>);
    /// `ScriptEngine::link_module`.
    fn link(&mut self, root: ModuleScriptId, parse_error: Option<ModuleScriptId>);
    /// Whether this realm allows CSS module scripts (HTML §8.1.6.5 "module type
    /// allowed": true for `Window` realms, false for Workers).
    fn allow_css_modules(&self) -> bool {
        true
    }
    /// HTML's "resolve a module specifier" in this realm (including the
    /// `Window`'s import map and `resolved_module_set` updates). Defaults to
    /// URL-like resolution without import maps (used by Workers and unit tests).
    fn resolve_specifier(&mut self, base_url: &Url, specifier: &str) -> Result<Url, String> {
        resolve_module_specifier(base_url, specifier).ok_or_else(|| {
            format!(
                "Failed to resolve module specifier \"{specifier}\". Relative references must start with either \"/\", \"./\", or \"../\"."
            )
        })
    }
    /// HTML's "resolve a module integrity metadata" for `url` from the
    /// `Window`'s import map (none for Workers or realms without an entry).
    fn resolve_integrity(&mut self, url: &Url) -> Option<String> {
        let _ = url;
        None
    }
}

/// A module's response, fetched and checked (an ok status, a JavaScript
/// MIME type), decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedModule {
    /// The response's URL (after redirects): the module's base URL.
    pub url: Url,
    pub source: String,
    /// Parsed `Referrer-Policy` response header, if present and valid (HTML's
    /// "fetch a single module script": overrides the descendant fetch options'
    /// referrer policy when set).
    pub referrer_policy: Option<dom::ReferrerPolicy>,
}

/// Who a graph is fetched for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphFor {
    /// A module script, by its pending script's number (`Cx::
    /// queue_module_script`).
    Script(u64),
    /// An `import()`, by its number in the realm.
    Import(u64),
    /// A `<link rel=modulepreload>`, by its number in the frame: HTML's
    /// "fetch a single module script", the module alone, as Blink's
    /// `ModulePreloadIfNeeded` (`Modulator::FetchSingle`); its descendants
    /// are fetched when a graph needs them.
    Preload(u64),
    /// A module worker's script graph (`Modulator::fetch_worker_tree`):
    /// its realm's one.
    Worker,
}

/// A graph whose fetch has finished, for who asked for it: its root,
/// linked (or with an error to rethrow), or `None` if a module of it
/// failed to fetch (the script's `error` event, the import's `TypeError`).
/// A preload's is its module alone, neither linked nor checked for
/// errors: one with a parse error has still been fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finished {
    pub target: GraphFor,
    pub root: Option<ModuleScriptId>,
    /// The graph's first parse error, if any: what a script's graph has
    /// as its error to rethrow, and an `import()` rejects with.
    pub parse_error: Option<ModuleScriptId>,
}

/// A module script (HTML's, without the record the engine keeps).
#[derive(Debug)]
struct ModuleScript {
    /// Where it is: its imports' importer.
    url: Url,
    /// Descendant script fetch options' referrer policy (its response's
    /// `Referrer-Policy` header if valid, else inherited from the fetch options
    /// that fetched it; `Default` inherits the fetch client's policy container).
    referrer_policy: dom::ReferrerPolicy,
    /// The `(URL, ModuleType)` each request resolved to, in the order of the
    /// engine's requests; `None` if it has a parse error (whose descendants
    /// aren't fetched).
    children: Option<Vec<ModuleKey>>,
    /// The engine knows what its requests resolved to.
    requests_set: bool,
}

/// An entry of the module map (Blink's `ModuleMap::Entry`). One that
/// failed to fetch is removed (HTML's "fetch a single module script", as
/// Blink's `ModuleMapDoNotCacheFailedFetch`): those waiting for it fail,
/// a later request fetches it again.
#[derive(Debug)]
enum Entry {
    /// The linkers waiting for it.
    Fetching(Vec<u64>),
    Fetched(ModuleScriptId),
}

/// One graph being fetched (Blink's `ModuleTreeLinker`), for one script
/// or `import()`.
#[derive(Debug)]
struct Linker {
    target: GraphFor,
    /// The credentials mode of its fetches (HTML's fetch options, which
    /// the descendants take from the root's).
    credentials: CredentialsMode,
    /// What its fetches carry for the Content Security Policy (HTML's
    /// fetch options' nonce and parser metadata, the root's too).
    metadata: FetchMetadata,
    /// `None` until the root is fetched.
    root: Option<ModuleScriptId>,
    /// The `(URL, ModuleType)` pairs it has asked for (HTML's visited set), so
    /// a cycle, or a module two others import with the same type, is fetched
    /// once while the same URL with a different type is fetched separately.
    visited: HashSet<ModuleKey>,
    /// Modules it asked for that haven't arrived.
    incomplete: usize,
}

/// A module request in flight: its `(URL, ModuleType)` key, and the fetch
/// options the module gets (the first linker's).
#[derive(Debug)]
struct PendingFetch {
    key: ModuleKey,
    credentials: CredentialsMode,
    referrer_policy: dom::ReferrerPolicy,
    metadata: FetchMetadata,
}

/// The module system of a document or worker realm.
#[derive(Debug, Default)]
pub struct Modulator {
    /// HTML §8.1.6.5 module map, keyed by `(request URL, ModuleType)`.
    map: HashMap<ModuleKey, Entry>,
    modules: HashMap<ModuleScriptId, ModuleScript>,
    linkers: HashMap<u64, Linker>,
    linker_ids: SequenceNumber<u64>,
    /// The `(URL, ModuleType)` each module request in flight is for, and its
    /// fetch options (the first linker's: the module's).
    fetches: HashMap<u64, PendingFetch>,
    /// Modules a linker waits for that have arrived (none: failed), to
    /// hand it in order (not from inside another linker's step).
    arrived: VecDeque<(u64, Option<ModuleScriptId>)>,
}

impl Modulator {
    /// HTML "fetch a module script graph" for an external module script,
    /// or an `import()`'s: `target` is told (in what this or a later call
    /// returns) once the graph under `url` has been fetched. A preload is
    /// told once the module at `url` has. Its modules are fetched by CORS
    /// with `credentials`.
    pub fn fetch_tree(
        &mut self,
        host: &mut dyn ModuleHost,
        url: Url,
        target: GraphFor,
        credentials: CredentialsMode,
    ) -> Vec<Finished> {
        self.fetch_tree_with_referrer(
            host,
            url,
            ModuleType::JavaScript,
            target,
            credentials,
            None,
            dom::ReferrerPolicy::Default,
            FetchMetadata::default(),
            None,
        )
    }

    /// [`Self::fetch_tree`] carrying an explicit `module_type`, referencing
    /// script `importer` URL (for dynamic `import()`), fetch options'
    /// `referrer_policy` (from `<script referrerpolicy>`,
    /// `<link rel=modulepreload referrerpolicy>`, or the referencing script's
    /// fetch options), `metadata` (the element's, or the referencing script's),
    /// and `integrity` (`Some(val)` when the root element explicitly carries an
    /// `integrity` attribute, including `Some("")` which suppresses import map
    /// fallback; `None` when absent or for dynamic `import()`, falling back to
    /// `ModuleHost::resolve_integrity`).
    #[expect(clippy::too_many_arguments, reason = "HTML's own: each is the graph's")]
    pub fn fetch_tree_with_referrer(
        &mut self,
        host: &mut dyn ModuleHost,
        url: Url,
        module_type: ModuleType,
        target: GraphFor,
        credentials: CredentialsMode,
        importer: Option<&Url>,
        referrer_policy: dom::ReferrerPolicy,
        metadata: FetchMetadata,
        integrity: Option<&str>,
    ) -> Vec<Finished> {
        let linker = self.new_linker(target, credentials, metadata);
        let key = (url.clone(), module_type);
        let entry = self.linkers.get_mut(&linker).expect("just made");
        entry.visited.insert(key);
        entry.incomplete = 1;
        self.fetch_single(
            host,
            url,
            module_type,
            linker,
            importer,
            referrer_policy,
            integrity,
        );
        self.run(host)
    }

    /// HTML "fetch a module worker script graph", its root fetched already
    /// (the browser loads a worker's main script, as Chromium's
    /// `WorkerScriptFetcher`): `root` goes in the map as the JavaScript module
    /// at `url` (its request's URL; the response's is its base URL), and its
    /// descendants are fetched by CORS with `credentials` (with no nonce,
    /// not the parser's: HTML's "fetch a module worker script graph").
    pub fn fetch_worker_tree(
        &mut self,
        host: &mut dyn ModuleHost,
        url: Url,
        root: FetchedModule,
        credentials: CredentialsMode,
    ) -> Vec<Finished> {
        let root_policy = root.referrer_policy.unwrap_or_default();
        let module = self.create(
            host,
            &root.source,
            &root.url,
            &root.url,
            1,
            ModuleType::JavaScript,
            credentials,
            root_policy,
            &FetchMetadata::default(),
        );
        let key = (url, ModuleType::JavaScript);
        self.map.insert(key.clone(), Entry::Fetched(module));
        let linker = self.new_linker(GraphFor::Worker, credentials, FetchMetadata::default());
        let entry = self.linkers.get_mut(&linker).expect("just made");
        entry.visited.insert(key);
        entry.root = Some(module);
        self.fetch_descendants(host, linker, module);
        let done = self.check_done(host, linker);
        let mut finished: Vec<Finished> = done.into_iter().collect();
        finished.extend(self.run(host));
        finished
    }

    /// HTML "fetch an inline module script graph": `source`, in the
    /// document at `url` (from its line `line`), whose base URL is
    /// `base_url`; its descendants are fetched by CORS with `credentials`.
    #[expect(clippy::too_many_arguments, reason = "HTML's own: each is the graph's")]
    pub fn fetch_inline_tree(
        &mut self,
        host: &mut dyn ModuleHost,
        source: &str,
        url: &Url,
        base_url: &Url,
        line: u32,
        script: u64,
        credentials: CredentialsMode,
    ) -> Vec<Finished> {
        self.fetch_inline_tree_with_referrer(
            host,
            source,
            url,
            base_url,
            line,
            script,
            credentials,
            dom::ReferrerPolicy::Default,
            FetchMetadata::default(),
        )
    }

    /// [`Self::fetch_inline_tree`] with the `<script type=module>` element's
    /// `referrer_policy` attribute state (`Default` inherits the document's
    /// policy container) and `metadata`.
    #[expect(clippy::too_many_arguments, reason = "HTML's own: each is the graph's")]
    pub fn fetch_inline_tree_with_referrer(
        &mut self,
        host: &mut dyn ModuleHost,
        source: &str,
        url: &Url,
        base_url: &Url,
        line: u32,
        script: u64,
        credentials: CredentialsMode,
        referrer_policy: dom::ReferrerPolicy,
        metadata: FetchMetadata,
    ) -> Vec<Finished> {
        let module = self.create(
            host,
            source,
            url,
            base_url,
            line,
            ModuleType::JavaScript,
            credentials,
            referrer_policy,
            &metadata,
        );
        let linker = self.new_linker(GraphFor::Script(script), credentials, metadata);
        self.linkers.get_mut(&linker).expect("just made").root = Some(module);
        self.fetch_descendants(host, linker, module);
        let done = self.check_done(host, linker);
        let mut finished: Vec<Finished> = done.into_iter().collect();
        finished.extend(self.run(host));
        finished
    }

    /// The module `request_id` asked for has arrived (`None` if it failed
    /// to fetch: it leaves the map): it goes in the map, and every graph
    /// waiting for it moves on. Returns false if it isn't one of its
    /// fetches.
    pub fn fetched(
        &mut self,
        host: &mut dyn ModuleHost,
        request_id: u64,
        response: Option<FetchedModule>,
    ) -> Option<Vec<Finished>> {
        let PendingFetch {
            key,
            credentials,
            referrer_policy: options_policy,
            metadata,
        } = self.fetches.remove(&request_id)?;
        let module_type = key.1;
        let module = response.map(|module| {
            let policy = module.referrer_policy.unwrap_or(options_policy);
            self.create(
                host,
                &module.source,
                &module.url,
                &module.url,
                1,
                module_type,
                credentials,
                policy,
                &metadata,
            )
        });
        let entry = match module {
            Some(module) => std::mem::replace(
                self.map.get_mut(&key).expect("fetching"),
                Entry::Fetched(module),
            ),
            None => self.map.remove(&key).expect("fetching"),
        };
        let Entry::Fetching(waiting) = entry else {
            panic!("fetched twice: {} ({:?})", key.0, key.1);
        };
        self.arrived
            .extend(waiting.into_iter().map(|linker| (linker, module)));
        Some(self.run(host))
    }

    /// Whether `request_id` is one of its fetches on its way.
    pub fn is_fetching(&self, request_id: u64) -> bool {
        self.fetches.contains_key(&request_id)
    }

    fn new_linker(
        &mut self,
        target: GraphFor,
        credentials: CredentialsMode,
        metadata: FetchMetadata,
    ) -> u64 {
        let id = self.linker_ids.get_next();
        self.linkers.insert(
            id,
            Linker {
                target,
                credentials,
                metadata,
                root: None,
                visited: HashSet::new(),
                incomplete: 0,
            },
        );
        id
    }

    /// HTML "fetch a single module script", for `linker`: from the map if
    /// it is there (or on its way), else fetched. `integrity` is applied to
    /// this fetch alone (and its CSP `FetchMetadata`), not stored on
    /// `PendingFetch` for descendant `import()` options.
    #[expect(
        clippy::too_many_arguments,
        reason = "HTML's fetch-a-single-module-script arguments"
    )]
    fn fetch_single(
        &mut self,
        host: &mut dyn ModuleHost,
        url: Url,
        module_type: ModuleType,
        linker: u64,
        importer: Option<&Url>,
        referrer_policy: dom::ReferrerPolicy,
        integrity: Option<&str>,
    ) {
        let key = (url.clone(), module_type);
        match self.map.get_mut(&key) {
            Some(Entry::Fetching(waiting)) => waiting.push(linker),
            Some(Entry::Fetched(module)) => self.arrived.push_back((linker, Some(*module))),
            None => {
                let entry = &self.linkers[&linker];
                let delays_load = matches!(entry.target, GraphFor::Script(_) | GraphFor::Worker);
                let credentials = entry.credentials;
                let base_metadata = entry.metadata.clone();
                let mapped_integrity;
                let effective_integrity = match integrity {
                    Some(value) => value,
                    None => {
                        mapped_integrity = host.resolve_integrity(&url);
                        mapped_integrity.as_deref().unwrap_or("")
                    }
                };
                let fetch_metadata = if effective_integrity.is_empty() {
                    base_metadata.clone()
                } else {
                    FetchMetadata {
                        nonce: base_metadata.nonce.clone(),
                        parser_inserted: base_metadata.parser_inserted,
                        integrity: site::sri::parse_metadata(effective_integrity),
                    }
                };
                let request_id = host.fetch(
                    &url,
                    module_type,
                    delays_load,
                    credentials,
                    importer,
                    referrer_policy,
                    &fetch_metadata,
                    effective_integrity,
                );
                self.fetches.insert(
                    request_id,
                    PendingFetch {
                        key: key.clone(),
                        credentials,
                        referrer_policy,
                        metadata: base_metadata,
                    },
                );
                self.map.insert(key, Entry::Fetching(vec![linker]));
            }
        }
    }

    /// HTML "create a JavaScript / JSON / CSS module script": compiled, with
    /// each request resolved, or a parse error.
    #[expect(
        clippy::too_many_arguments,
        reason = "HTML's own: each is the module's"
    )]
    fn create(
        &mut self,
        host: &mut dyn ModuleHost,
        source: &str,
        url: &Url,
        base_url: &Url,
        line: u32,
        module_type: ModuleType,
        credentials: CredentialsMode,
        referrer_policy: dom::ReferrerPolicy,
        metadata: &FetchMetadata,
    ) -> ModuleScriptId {
        let allow_css = host.allow_css_modules();
        let compiled = host.compile(
            source,
            url,
            base_url,
            line,
            module_type,
            credentials,
            referrer_policy,
            metadata,
        );
        let children = compiled.requests.and_then(|requests| {
            let resolved = requests
                .iter()
                .map(|request| {
                    resolve_request_with(
                        base_url,
                        &request.specifier,
                        &request.attributes,
                        allow_css,
                        |base, spec| host.resolve_specifier(base, spec),
                    )
                })
                .collect::<Result<Vec<_>, _>>();
            match resolved {
                Ok(children) => Some(children),
                Err(error) => {
                    host.set_parse_error(compiled.id, error);
                    None
                }
            }
        });
        self.modules.insert(
            compiled.id,
            ModuleScript {
                url: url.clone(),
                referrer_policy,
                children,
                requests_set: false,
            },
        );
        compiled.id
    }

    /// Hands the modules that have arrived to the linkers waiting for
    /// them, until none is left; the graphs that finished.
    fn run(&mut self, host: &mut dyn ModuleHost) -> Vec<Finished> {
        let mut finished = Vec::new();
        while let Some((linker, module)) = self.arrived.pop_front() {
            let Some(entry) = self.linkers.get_mut(&linker) else {
                // It failed already.
                continue;
            };
            #[expect(
                clippy::arithmetic_side_effects,
                reason = "a module that arrives is one the linker asked for and counted"
            )]
            {
                entry.incomplete -= 1;
            }
            let Some(module) = module else {
                // HTML: the graph's result is null.
                let target = self.linkers.remove(&linker).expect("found").target;
                finished.push(Finished {
                    target,
                    root: None,
                    parse_error: None,
                });
                continue;
            };
            if let target @ GraphFor::Preload(_) = entry.target {
                // Its event doesn't wait for the descendants (HTML's
                // "modulepreload").
                self.linkers.remove(&linker);
                finished.push(Finished {
                    target,
                    root: Some(module),
                    parse_error: None,
                });
                continue;
            }
            entry.root.get_or_insert(module);
            self.fetch_descendants(host, linker, module);
            if let Some(done) = self.check_done(host, linker) {
                finished.push(done);
            }
        }
        finished
    }

    /// HTML "fetch the descendants of a module script", for `linker`: the
    /// ones it hasn't asked for yet.
    fn fetch_descendants(
        &mut self,
        host: &mut dyn ModuleHost,
        linker: u64,
        module: ModuleScriptId,
    ) {
        let Some(children) = self.modules[&module].children.clone() else {
            return;
        };
        let importer = self.modules[&module].url.clone();
        let policy = self.modules[&module].referrer_policy;
        for (child_url, child_type) in children {
            let entry = self.linkers.get_mut(&linker).expect("a linker");
            if entry.visited.insert((child_url.clone(), child_type)) {
                #[expect(
                    clippy::arithmetic_side_effects,
                    reason = "one per module of the graph, each in memory: fewer than usize::MAX"
                )]
                {
                    entry.incomplete += 1;
                }
                self.fetch_single(
                    host,
                    child_url,
                    child_type,
                    linker,
                    Some(&importer),
                    policy,
                    None,
                );
            }
        }
    }

    /// Once nothing `linker` asked for is on its way (and none failed):
    /// HTML's "find the first parse error", then, for a script, the link
    /// (Blink's `ModuleTreeLinker::Instantiate`); an `import()` links the
    /// graph itself when the engine finishes it ("ContinueDynamicImport"),
    /// so each import that fails to link gets an exception of its own.
    fn check_done(&mut self, host: &mut dyn ModuleHost, linker: u64) -> Option<Finished> {
        if self.linkers.get(&linker)?.incomplete > 0 {
            return None;
        }
        let Linker { target, root, .. } = self.linkers.remove(&linker).expect("found");
        let root = root.expect("a graph that has arrived has its root");
        let graph = self.graph(root);
        let parse_error = graph
            .iter()
            .copied()
            .find(|module| self.modules[module].children.is_none());
        if parse_error.is_none() {
            for &module in &graph {
                self.set_requests(host, module);
            }
        }
        if let GraphFor::Script(_) | GraphFor::Worker = target {
            host.link(root, parse_error);
        }
        Some(Finished {
            target,
            root: Some(root),
            parse_error,
        })
    }

    /// The modules of the graph under `root`, in HTML's "find the first
    /// parse error" order: depth first, each request in order, each module
    /// once; a module with a parse error has no descendants.
    fn graph(&self, root: ModuleScriptId) -> Vec<ModuleScriptId> {
        let mut order = Vec::new();
        let mut seen = HashSet::new();
        let mut stack = vec![root];
        while let Some(module) = stack.pop() {
            // Marked when visited, not when pushed: the order of a
            // recursive walk.
            if !seen.insert(module) {
                continue;
            }
            order.push(module);
            let children = self.modules[&module].children.iter().flatten();
            // Pushed in reverse, so the first request comes out first.
            for child in children.rev() {
                let Some(Entry::Fetched(child)) = self.map.get(child) else {
                    unreachable!("a graph that has arrived has every module");
                };
                stack.push(*child);
            }
        }
        order
    }

    /// Tells the engine what `module`'s requests resolved to, once.
    fn set_requests(&mut self, host: &mut dyn ModuleHost, module: ModuleScriptId) {
        let script = &self.modules[&module];
        if script.requests_set {
            return;
        }
        let children = script.children.as_ref().expect("no parse error");
        let resolved = children
            .iter()
            .map(|child| match self.map.get(child) {
                Some(Entry::Fetched(child)) => *child,
                _ => unreachable!("a graph that has arrived has every module"),
            })
            .collect();
        host.set_requests(module, resolved);
        self.modules.get_mut(&module).expect("found").requests_set = true;
    }
}

/// The `(URL, ModuleType)` a module's request is for, or the parse error it
/// gives: HTML §8.1.6.5 "create a JavaScript module script"'s checks of each
/// request, resolving the specifier with `resolve` (which consults the
/// `Window`'s import map when one is present). `allow_css` is true for `Window`
/// realms and false for Workers (HTML "module type allowed").
pub fn resolve_request_with(
    base_url: &Url,
    specifier: &str,
    attributes: &[(String, String)],
    allow_css: bool,
    resolve: impl FnOnce(&Url, &str) -> Result<Url, String>,
) -> Result<(Url, ModuleType), ModuleParseError> {
    if let Some((key, _)) = attributes.iter().find(|(key, _)| key != "type") {
        return Err(ModuleParseError::Syntax(format!(
            "Import attribute \"{key}\" is not supported"
        )));
    }
    let url = resolve(base_url, specifier).map_err(ModuleParseError::Type)?;
    let module_type = match attributes.first().map(|(_, value)| value.as_str()) {
        None => ModuleType::JavaScript,
        Some("json") => ModuleType::Json,
        Some("css") if allow_css => ModuleType::Css,
        Some("css") => {
            return Err(ModuleParseError::Type(
                "CSS modules are not supported in workers".to_owned(),
            ));
        }
        Some(other) => {
            return Err(ModuleParseError::Type(format!(
                "Module type \"{other}\" is not supported"
            )));
        }
    };
    Ok((url, module_type))
}

/// [`resolve_request_with`] without import maps (URL-like resolution only).
pub fn resolve_request(
    base_url: &Url,
    specifier: &str,
    attributes: &[(String, String)],
    allow_css: bool,
) -> Result<(Url, ModuleType), ModuleParseError> {
    resolve_request_with(base_url, specifier, attributes, allow_css, |base, spec| {
        resolve_module_specifier(base, spec).ok_or_else(|| {
            format!(
                "Failed to resolve module specifier \"{spec}\". Relative references must start with either \"/\", \"./\", or \"../\"."
            )
        })
    })
}

/// [`resolve_request_with`] for an `import()`: an attribute other than `type`
/// is a `TypeError` there (ECMAScript's `EvaluateImportCall`), not the
/// `SyntaxError` of a static import's.
pub fn resolve_dynamic_request_with(
    base_url: &Url,
    specifier: &str,
    attributes: &[(String, String)],
    allow_css: bool,
    resolve: impl FnOnce(&Url, &str) -> Result<Url, String>,
) -> Result<(Url, ModuleType), ModuleParseError> {
    resolve_request_with(base_url, specifier, attributes, allow_css, resolve).map_err(|error| {
        match error {
            ModuleParseError::Syntax(message) => ModuleParseError::Type(message),
            error => error,
        }
    })
}

/// [`resolve_dynamic_request_with`] without import maps (URL-like resolution
/// only, e.g. in Workers).
pub fn resolve_dynamic_request(
    base_url: &Url,
    specifier: &str,
    attributes: &[(String, String)],
    allow_css: bool,
) -> Result<(Url, ModuleType), ModuleParseError> {
    resolve_request(base_url, specifier, attributes, allow_css).map_err(|error| match error {
        ModuleParseError::Syntax(message) => ModuleParseError::Type(message),
        error => error,
    })
}

/// HTML "resolve a URL-like module specifier": a relative one starts with
/// `/`, `./` or `../`; anything else must be an absolute URL (a bare
/// specifier, `lodash`, needs an import map).
pub fn resolve_module_specifier(base_url: &Url, specifier: &str) -> Option<Url> {
    crate::import_map::resolve_url_like(base_url, specifier)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAME: CredentialsMode = CredentialsMode::Anonymous;

    /// A host whose "engine" reads a module's requests off its source: one
    /// specifier per line, `!` for a syntax error; and records the rest.
    #[derive(Default)]
    struct Host {
        fetched: Vec<Url>,
        fetched_types: Vec<ModuleType>,
        /// Each fetch's importer.
        importers: Vec<Option<Url>>,
        /// Whether each fetch delays the document's `load`.
        delays_load: Vec<bool>,
        /// Each fetch's credentials mode.
        credentials: Vec<CredentialsMode>,
        /// Each fetch's referrer policy.
        referrer_policies: Vec<dom::ReferrerPolicy>,
        /// What each fetch carries for the Content Security Policy.
        metadata: Vec<FetchMetadata>,
        /// What each fetch carries for Subresource Integrity.
        integrities: Vec<String>,
        compiled: Vec<(Url, Url, u32)>,
        compiled_types: Vec<ModuleType>,
        /// Each compiled module's fetch options.
        compiled_credentials: Vec<CredentialsMode>,
        /// Each compiled module's effective fetch-options referrer policy.
        compiled_referrer_policies: Vec<dom::ReferrerPolicy>,
        /// What each compiled module's `import()` carries.
        compiled_metadata: Vec<FetchMetadata>,
        parse_errors: Vec<(u32, ModuleParseError)>,
        requests: Vec<(u32, Vec<u32>)>,
        links: Vec<(u32, Option<u32>)>,
        next_module: u32,
        specifiers: HashMap<String, Result<Url, String>>,
        import_map_integrity: HashMap<Url, String>,
        disallow_css: bool,
    }

    impl ModuleHost for Host {
        fn fetch(
            &mut self,
            url: &Url,
            module_type: ModuleType,
            delays_load: bool,
            credentials: CredentialsMode,
            importer: Option<&Url>,
            referrer_policy: dom::ReferrerPolicy,
            metadata: &FetchMetadata,
            integrity: &str,
        ) -> u64 {
            self.metadata.push(metadata.clone());
            self.integrities.push(integrity.to_owned());
            self.importers.push(importer.cloned());
            self.fetched.push(url.clone());
            self.fetched_types.push(module_type);
            self.delays_load.push(delays_load);
            self.credentials.push(credentials);
            self.referrer_policies.push(referrer_policy);
            100 + self.fetched.len() as u64
        }

        fn compile(
            &mut self,
            source: &str,
            url: &Url,
            base_url: &Url,
            line: u32,
            module_type: ModuleType,
            credentials: CredentialsMode,
            referrer_policy: dom::ReferrerPolicy,
            metadata: &FetchMetadata,
        ) -> CompiledModule {
            self.compiled_metadata.push(metadata.clone());
            self.compiled.push((url.clone(), base_url.clone(), line));
            self.compiled_types.push(module_type);
            self.compiled_credentials.push(credentials);
            self.compiled_referrer_policies.push(referrer_policy);
            let id = ModuleScriptId::new(self.next_module);
            self.next_module += 1;
            let requests = (!source.contains('!')).then(|| {
                if module_type != ModuleType::JavaScript {
                    return Vec::new();
                }
                source
                    .lines()
                    .filter(|line| !line.trim().is_empty())
                    .map(|line| {
                        let mut parts = line.split_whitespace();
                        let specifier = parts.next().unwrap().to_owned();
                        let attributes = parts
                            .map(|kv| {
                                let (k, v) = kv.split_once('=').unwrap();
                                (k.to_owned(), v.to_owned())
                            })
                            .collect();
                        ModuleRequest {
                            specifier,
                            attributes,
                        }
                    })
                    .collect()
            });
            CompiledModule { id, requests }
        }

        fn allow_css_modules(&self) -> bool {
            !self.disallow_css
        }

        fn set_parse_error(&mut self, module: ModuleScriptId, error: ModuleParseError) {
            self.parse_errors.push((module.index(), error));
        }

        fn set_requests(&mut self, module: ModuleScriptId, resolved: Vec<ModuleScriptId>) {
            self.requests
                .push((module.index(), resolved.iter().map(|m| m.index()).collect()));
        }

        fn link(&mut self, root: ModuleScriptId, parse_error: Option<ModuleScriptId>) {
            self.links
                .push((root.index(), parse_error.map(ModuleScriptId::index)));
        }

        fn resolve_specifier(&mut self, base_url: &Url, specifier: &str) -> Result<Url, String> {
            if let Some(mapped) = self.specifiers.get(specifier) {
                return mapped.clone();
            }
            resolve_module_specifier(base_url, specifier).ok_or_else(|| {
                format!(
                    "Failed to resolve module specifier \"{specifier}\". Relative references must start with either \"/\", \"./\", or \"../\"."
                )
            })
        }

        fn resolve_integrity(&mut self, url: &Url) -> Option<String> {
            self.import_map_integrity.get(url).cloned()
        }
    }

    fn url(path: &str) -> Url {
        Url::parse("https://a.test/dir/")
            .unwrap()
            .join(path)
            .unwrap()
    }

    /// Answers the fetch of `path` with `source` (`None`: it failed).
    fn answer(
        modulator: &mut Modulator,
        host: &mut Host,
        path: &str,
        source: Option<&str>,
    ) -> Vec<Finished> {
        let index = host
            .fetched
            .iter()
            .position(|u| *u == url(path))
            .unwrap_or_else(|| panic!("{path} wasn't fetched"));
        let response = source.map(|source| FetchedModule {
            url: url(path),
            source: source.into(),
            referrer_policy: None,
        });
        modulator
            .fetched(host, 101 + index as u64, response)
            .expect("one of its fetches")
    }

    fn done(script: u64, root: u32) -> Finished {
        Finished {
            target: GraphFor::Script(script),
            root: Some(ModuleScriptId::new(root)),
            parse_error: None,
        }
    }

    #[test]
    fn a_graph_finishes_once_every_module_has_arrived() {
        let mut modulator = Modulator::default();
        let mut host = Host::default();
        assert_eq!(
            modulator.fetch_tree(&mut host, url("main.mjs"), GraphFor::Script(1), SAME),
            []
        );
        assert_eq!(host.fetched, [url("main.mjs")]);
        assert_eq!(
            answer(
                &mut modulator,
                &mut host,
                "main.mjs",
                Some("./a.mjs\n../b.mjs\n./a.mjs")
            ),
            []
        );
        assert_eq!(host.fetched, [url("main.mjs"), url("a.mjs"), url("/b.mjs")]);
        // The root has no importer; the others, the module importing them.
        assert_eq!(
            host.importers,
            [None, Some(url("main.mjs")), Some(url("main.mjs"))]
        );
        assert_eq!(answer(&mut modulator, &mut host, "/b.mjs", Some("")), []);
        assert_eq!(
            answer(&mut modulator, &mut host, "a.mjs", Some("/b.mjs")),
            [done(1, 0)]
        );
        // main is 0, b is 1, a is 2; every module's requests, then the link.
        assert_eq!(
            host.requests,
            [(0, vec![2, 1, 2]), (2, vec![1]), (1, vec![])]
        );
        assert_eq!(host.links, [(0, None)]);
        assert!(host.parse_errors.is_empty());
    }

    #[test]
    fn modules_are_fetched_once_and_shared() {
        let mut modulator = Modulator::default();
        let mut host = Host::default();
        modulator.fetch_tree(&mut host, url("a.mjs"), GraphFor::Script(1), SAME);
        // A second graph of the same root while it is on its way.
        assert_eq!(
            modulator.fetch_tree(&mut host, url("a.mjs"), GraphFor::Script(2), SAME),
            []
        );
        assert_eq!(host.fetched.len(), 1);
        assert_eq!(
            answer(&mut modulator, &mut host, "a.mjs", Some("./shared.mjs")),
            []
        );
        let finished = answer(&mut modulator, &mut host, "shared.mjs", Some(""));
        assert_eq!(finished, [done(1, 0), done(2, 0)]);
        // A third, once everything is in the map: done at once, fetching
        // nothing; requests are set once.
        assert_eq!(
            modulator.fetch_tree(&mut host, url("a.mjs"), GraphFor::Script(3), SAME),
            [done(3, 0)]
        );
        assert_eq!(host.fetched, [url("a.mjs"), url("shared.mjs")]);
        assert_eq!(host.requests, [(0, vec![1]), (1, vec![])]);
        assert_eq!(host.links, [(0, None), (0, None), (0, None)]);
    }

    #[test]
    fn a_cycle_is_fetched_once() {
        let mut modulator = Modulator::default();
        let mut host = Host::default();
        modulator.fetch_tree(&mut host, url("a.mjs"), GraphFor::Script(1), SAME);
        answer(&mut modulator, &mut host, "a.mjs", Some("./b.mjs"));
        let finished = answer(&mut modulator, &mut host, "b.mjs", Some("./a.mjs"));
        assert_eq!(finished, [done(1, 0)]);
        assert_eq!(host.fetched, [url("a.mjs"), url("b.mjs")]);
        assert_eq!(host.requests, [(0, vec![1]), (1, vec![0])]);
    }

    /// A module that fails to fetch fails the graph (no link), at once,
    /// even with others still on their way, and every graph waiting for it
    /// (fetched once); the map forgets the failure: a later graph fetches
    /// it again.
    #[test]
    fn a_failed_fetch_fails_the_graph() {
        let mut modulator = Modulator::default();
        let mut host = Host::default();
        modulator.fetch_tree(&mut host, url("main.mjs"), GraphFor::Script(1), SAME);
        answer(
            &mut modulator,
            &mut host,
            "main.mjs",
            Some("./gone.mjs\n./slow.mjs"),
        );
        assert_eq!(
            modulator.fetch_tree(&mut host, url("gone.mjs"), GraphFor::Script(2), SAME),
            []
        );
        let failed = |script| Finished {
            target: GraphFor::Script(script),
            root: None,
            parse_error: None,
        };
        assert_eq!(
            answer(&mut modulator, &mut host, "gone.mjs", None),
            [failed(1), failed(2)]
        );
        assert_eq!(answer(&mut modulator, &mut host, "slow.mjs", Some("")), []);
        assert!(host.links.is_empty());
        assert_eq!(host.fetched.len(), 3);
        // Another graph with the failed module fetches it again.
        assert_eq!(
            modulator.fetch_tree(&mut host, url("gone.mjs"), GraphFor::Script(3), SAME),
            []
        );
        assert_eq!(host.fetched.len(), 4);
        let again = modulator
            .fetched(
                &mut host,
                104,
                Some(FetchedModule {
                    url: url("gone.mjs"),
                    source: String::new(),
                    referrer_policy: None,
                }),
            )
            .expect("one of its fetches");
        assert_eq!(again, [done(3, 2)]);
    }

    /// A module's fetch options are its fetch's: the graph's that asked for
    /// it first.
    #[test]
    fn a_module_has_its_fetchs_credentials() {
        let mut modulator = Modulator::default();
        let mut host = Host::default();
        let include = CredentialsMode::UseCredentials;
        modulator.fetch_tree(&mut host, url("a.mjs"), GraphFor::Script(1), include);
        modulator.fetch_tree(&mut host, url("a.mjs"), GraphFor::Script(2), SAME);
        answer(&mut modulator, &mut host, "a.mjs", Some("./b.mjs"));
        answer(&mut modulator, &mut host, "b.mjs", Some(""));
        assert_eq!(host.compiled_credentials, [include, include]);
    }

    /// The first parse error, depth first in request order, is the
    /// graph's; a module with one has no descendants fetched; nothing's
    /// requests are set.
    #[test]
    fn the_first_parse_error_is_the_graphs() {
        let mut modulator = Modulator::default();
        let mut host = Host::default();
        modulator.fetch_tree(&mut host, url("main.mjs"), GraphFor::Script(1), SAME);
        answer(
            &mut modulator,
            &mut host,
            "main.mjs",
            Some("./a.mjs\n./b.mjs"),
        );
        answer(&mut modulator, &mut host, "a.mjs", Some("./c.mjs"));
        answer(&mut modulator, &mut host, "b.mjs", Some("! ./never.mjs"));
        // main 0, a 1, b 2, c 3: c comes before b, depth first.
        let finished = answer(&mut modulator, &mut host, "c.mjs", Some("lodash"));
        assert_eq!(
            finished,
            [Finished {
                parse_error: Some(ModuleScriptId::new(3)),
                ..done(1, 0)
            }]
        );
        assert_eq!(host.links, [(0, Some(3))]);
        assert!(!host.fetched.contains(&url("never.mjs")));
        assert!(host.requests.is_empty());
        assert!(matches!(
            &host.parse_errors[..],
            [(3, ModuleParseError::Type(_))]
        ));
    }

    /// Depth first: a module a later sibling imports too comes in the
    /// subtree that reaches it first, whichever arrived first.
    #[test]
    fn the_first_parse_error_is_depth_first() {
        let mut modulator = Modulator::default();
        let mut host = Host::default();
        modulator.fetch_tree(&mut host, url("main.mjs"), GraphFor::Script(1), SAME);
        answer(
            &mut modulator,
            &mut host,
            "main.mjs",
            Some(
                "./a.mjs
./c.mjs",
            ),
        );
        answer(
            &mut modulator,
            &mut host,
            "a.mjs",
            Some(
                "./c.mjs
./d.mjs",
            ),
        );
        // main 0, a 1, d 2, c 3; the walk goes main, a, c, d.
        answer(&mut modulator, &mut host, "d.mjs", Some("!"));
        let finished = answer(&mut modulator, &mut host, "c.mjs", Some("!"));
        assert_eq!(
            finished,
            [Finished {
                parse_error: Some(ModuleScriptId::new(3)),
                ..done(1, 0)
            }]
        );
        assert_eq!(host.links, [(0, Some(3))]);
    }

    #[test]
    fn requests_are_checked_and_resolved_as_html_says() {
        let base = url("m.mjs");
        let resolve = |specifier: &str, attributes: &[(&str, &str)], allow_css: bool| {
            let attributes: Vec<(String, String)> = attributes
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            resolve_request(&base, specifier, &attributes, allow_css)
        };
        assert_eq!(
            resolve("./x.mjs", &[], true),
            Ok((url("x.mjs"), ModuleType::JavaScript))
        );
        assert_eq!(
            resolve("../x.mjs", &[], true),
            Ok((url("/x.mjs"), ModuleType::JavaScript))
        );
        assert_eq!(
            resolve("/x.mjs", &[], true),
            Ok((url("/x.mjs"), ModuleType::JavaScript))
        );
        assert_eq!(
            resolve("https://b.test/x.mjs", &[], true),
            Ok((
                Url::parse("https://b.test/x.mjs").unwrap(),
                ModuleType::JavaScript
            ))
        );
        for bare in ["x.mjs", "lodash", ".x.mjs", ""] {
            assert!(
                matches!(resolve(bare, &[], true), Err(ModuleParseError::Type(_))),
                "{bare:?}"
            );
        }
        assert_eq!(
            resolve("./x.json", &[("type", "json")], true),
            Ok((url("x.json"), ModuleType::Json))
        );
        assert_eq!(
            resolve("./x.json", &[("type", "json")], false),
            Ok((url("x.json"), ModuleType::Json))
        );
        assert_eq!(
            resolve("./x.css", &[("type", "css")], true),
            Ok((url("x.css"), ModuleType::Css))
        );
        // Workers forbid CSS modules before fetching.
        assert!(matches!(
            resolve("./x.css", &[("type", "css")], false),
            Err(ModuleParseError::Type(_))
        ));
        for unsupported in ["", "javascript", "js", "text", "unknown"] {
            assert!(
                matches!(
                    resolve("./x", &[("type", unsupported)], true),
                    Err(ModuleParseError::Type(_))
                ),
                "{unsupported:?}"
            );
        }
        // An unknown key is checked first, even for a bare specifier.
        assert!(matches!(
            resolve("lodash", &[("type", "json"), ("x", "y")], true),
            Err(ModuleParseError::Syntax(_))
        ));
        // An `import()`'s is a `TypeError`.
        let attributes = [("x".to_owned(), "y".to_owned())];
        assert!(matches!(
            resolve_dynamic_request(&base, "./x.mjs", &attributes, true),
            Err(ModuleParseError::Type(_))
        ));
        assert_eq!(
            resolve_dynamic_request(&base, "./x.mjs", &[], true),
            Ok((url("x.mjs"), ModuleType::JavaScript))
        );
        let css_attrs = [("type".to_owned(), "css".to_owned())];
        assert_eq!(
            resolve_dynamic_request(&base, "./x.css", &css_attrs, true),
            Ok((url("x.css"), ModuleType::Css))
        );
        assert!(matches!(
            resolve_dynamic_request(&base, "./x.css", &css_attrs, false),
            Err(ModuleParseError::Type(_))
        ));
    }

    /// An inline module script: compiled with the document's URL and line
    /// and its base URL; done at once without imports.
    #[test]
    fn an_inline_tree() {
        let mut modulator = Modulator::default();
        let mut host = Host::default();
        let document = url("page.html");
        let base = Url::parse("https://b.test/base/").unwrap();
        assert_eq!(
            modulator.fetch_inline_tree(&mut host, "", &document, &base, 7, 1, SAME),
            [done(1, 0)]
        );
        assert_eq!(host.compiled, [(document.clone(), base.clone(), 7)]);
        // Its imports resolve against its base URL.
        assert_eq!(
            modulator.fetch_inline_tree(&mut host, "./x.mjs", &document, &base, 9, 2, SAME),
            []
        );
        assert_eq!(
            host.fetched,
            [Url::parse("https://b.test/base/x.mjs").unwrap()]
        );
        let response = FetchedModule {
            url: Url::parse("https://b.test/base/x.mjs").unwrap(),
            source: String::new(),
            referrer_policy: None,
        };
        assert_eq!(
            modulator.fetched(&mut host, 101, Some(response)),
            Some(vec![done(2, 1)])
        );
        assert_eq!(modulator.fetched(&mut host, 101, None), None, "not twice");
    }

    /// A module worker's graph: its root, fetched already, compiled with
    /// its response's URL as its base and in the map under the URL asked
    /// for (an `import()` of it fetches nothing); its descendants fetched
    /// with its credentials mode; linked once they are there.
    #[test]
    fn a_worker_tree_from_its_root() {
        let include = CredentialsMode::UseCredentials;
        let mut modulator = Modulator::default();
        let mut host = Host::default();
        let root = FetchedModule {
            url: url("new/w.mjs"),
            source: "./dep.mjs".into(),
            referrer_policy: None,
        };
        assert_eq!(
            modulator.fetch_worker_tree(&mut host, url("w.mjs"), root, include),
            []
        );
        assert_eq!(host.compiled[0].1, url("new/w.mjs"));
        assert_eq!(host.fetched, [url("new/dep.mjs")]);
        assert_eq!(host.credentials, [include]);
        assert_eq!(
            answer(&mut modulator, &mut host, "new/dep.mjs", Some("")),
            [Finished {
                target: GraphFor::Worker,
                root: Some(ModuleScriptId::new(0)),
                parse_error: None,
            }]
        );
        assert_eq!(host.links, [(0, None)]);
        modulator.fetch_tree(&mut host, url("w.mjs"), GraphFor::Import(1), SAME);
        assert_eq!(host.fetched.len(), 1, "in the map");
        // One with no imports is done at once.
        let mut modulator = Modulator::default();
        let root = FetchedModule {
            url: url("v.mjs"),
            source: String::new(),
            referrer_policy: None,
        };
        assert_eq!(
            modulator
                .fetch_worker_tree(&mut host, url("v.mjs"), root, SAME)
                .len(),
            1
        );
    }

    /// A graph's modules are all fetched with its root's credentials mode
    /// (HTML's fetch options, which descendants take from it), an inline
    /// root's too.
    #[test]
    fn descendants_take_the_roots_credentials() {
        let include = CredentialsMode::UseCredentials;
        let mut modulator = Modulator::default();
        let mut host = Host::default();
        modulator.fetch_tree(&mut host, url("main.mjs"), GraphFor::Script(1), include);
        answer(&mut modulator, &mut host, "main.mjs", Some("./a.mjs"));
        let document = url("page.html");
        modulator.fetch_inline_tree(&mut host, "./b.mjs", &document, &document, 1, 2, include);
        modulator.fetch_tree(&mut host, url("c.mjs"), GraphFor::Script(3), SAME);
        assert_eq!(
            host.fetched,
            [url("main.mjs"), url("a.mjs"), url("b.mjs"), url("c.mjs")]
        );
        assert_eq!(host.credentials, [include, include, include, SAME]);
    }

    /// A redirected module's base URL is where it ended up; the map keeps
    /// it under the URL asked for.
    #[test]
    fn a_redirected_module_resolves_against_its_response_url() {
        let mut modulator = Modulator::default();
        let mut host = Host::default();
        modulator.fetch_tree(&mut host, url("old/m.mjs"), GraphFor::Script(1), SAME);
        let response = FetchedModule {
            url: url("new/m.mjs"),
            source: "./dep.mjs".into(),
            referrer_policy: None,
        };
        modulator.fetched(&mut host, 101, Some(response));
        assert_eq!(host.fetched, [url("old/m.mjs"), url("new/dep.mjs")]);
        assert_eq!(host.compiled[0].1, url("new/m.mjs"));
        modulator.fetch_tree(&mut host, url("old/m.mjs"), GraphFor::Script(2), SAME);
        assert_eq!(host.fetched.len(), 2, "the map has it by the URL asked for");
    }

    /// An `import()`'s graph: done for the import, sharing the map with
    /// scripts' graphs; its fetches don't delay the document's `load`, a
    /// script's do.
    #[test]
    fn an_import_shares_the_map_and_delays_no_load() {
        let mut modulator = Modulator::default();
        let mut host = Host::default();
        modulator.fetch_tree(&mut host, url("main.mjs"), GraphFor::Script(1), SAME);
        assert_eq!(
            modulator.fetch_tree(&mut host, url("lazy.mjs"), GraphFor::Import(7), SAME),
            []
        );
        assert_eq!(host.delays_load, [true, false]);
        answer(&mut modulator, &mut host, "main.mjs", Some(""));
        assert_eq!(
            answer(&mut modulator, &mut host, "lazy.mjs", Some("./main.mjs")),
            [Finished {
                target: GraphFor::Import(7),
                root: Some(ModuleScriptId::new(1)),
                parse_error: None,
            }]
        );
        assert_eq!(host.fetched.len(), 2, "main.mjs from the map");
        // Only the script's graph is linked here: the engine links the
        // import's as it finishes the import. Its requests are set all the
        // same.
        assert_eq!(host.links, [(0, None)]);
        assert_eq!(host.requests, [(0, vec![]), (1, vec![0])]);
        assert_eq!(
            modulator.fetch_tree(&mut host, url("gone.mjs"), GraphFor::Import(8), SAME),
            []
        );
        assert_eq!(
            answer(&mut modulator, &mut host, "gone.mjs", None),
            [Finished {
                target: GraphFor::Import(8),
                root: None,
                parse_error: None,
            }]
        );
    }

    /// A preload: done once its module alone has arrived (its imports
    /// aren't fetched, nor is it linked or its requests set), even with a
    /// parse error; failed if the fetch did; at once from the map, even
    /// while another fetch of it is on its way. Its fetch doesn't delay
    /// `load`. A script's graph then takes the module from the map and
    /// fetches what it imports.
    #[test]
    fn a_preload_fetches_the_module_alone() {
        let preloaded = |preload, root: Option<u32>| Finished {
            target: GraphFor::Preload(preload),
            root: root.map(ModuleScriptId::new),
            parse_error: None,
        };
        let mut modulator = Modulator::default();
        let mut host = Host::default();
        assert_eq!(
            modulator.fetch_tree(&mut host, url("main.mjs"), GraphFor::Preload(1), SAME),
            []
        );
        assert_eq!(host.delays_load, [false]);
        assert_eq!(
            answer(&mut modulator, &mut host, "main.mjs", Some("./a.mjs")),
            [preloaded(1, Some(0))]
        );
        assert_eq!(host.fetched, [url("main.mjs")], "not its import");
        assert_eq!(host.links, []);
        assert_eq!(host.requests, []);

        // From the map, at once.
        assert_eq!(
            modulator.fetch_tree(&mut host, url("main.mjs"), GraphFor::Preload(2), SAME),
            [preloaded(2, Some(0))]
        );
        // A syntax error is fetched all the same; a failed fetch isn't.
        modulator.fetch_tree(&mut host, url("bad.mjs"), GraphFor::Preload(3), SAME);
        assert_eq!(
            answer(&mut modulator, &mut host, "bad.mjs", Some("!")),
            [preloaded(3, Some(1))]
        );
        modulator.fetch_tree(&mut host, url("gone.mjs"), GraphFor::Preload(4), SAME);
        assert_eq!(
            answer(&mut modulator, &mut host, "gone.mjs", None),
            [preloaded(4, None)]
        );

        // Waiting on an import's fetch of the same URL, done with it.
        modulator.fetch_tree(&mut host, url("lazy.mjs"), GraphFor::Import(5), SAME);
        assert_eq!(
            modulator.fetch_tree(&mut host, url("lazy.mjs"), GraphFor::Preload(6), SAME),
            []
        );
        assert_eq!(
            answer(&mut modulator, &mut host, "lazy.mjs", Some("")),
            [
                Finished {
                    target: GraphFor::Import(5),
                    root: Some(ModuleScriptId::new(2)),
                    parse_error: None,
                },
                preloaded(6, Some(2)),
            ]
        );

        // The script's graph: main.mjs from the map, a.mjs fetched now.
        let fetches = host.fetched.len();
        assert_eq!(
            modulator.fetch_tree(&mut host, url("main.mjs"), GraphFor::Script(7), SAME),
            []
        );
        assert_eq!(host.fetched[fetches..], [url("a.mjs")]);
        assert_eq!(
            answer(&mut modulator, &mut host, "a.mjs", Some("")),
            [done(7, 0)]
        );
        assert_eq!(host.links, [(0, None)]);
    }

    #[test]
    fn referrer_policy_inherits_overrides_and_forwards_importer() {
        use dom::ReferrerPolicy;

        let mut modulator = Modulator::default();
        let mut host = Host::default();

        // External root with explicit element policy `origin`.
        modulator.fetch_tree_with_referrer(
            &mut host,
            url("root.mjs"),
            ModuleType::JavaScript,
            GraphFor::Script(1),
            SAME,
            None,
            ReferrerPolicy::Origin,
            FetchMetadata::default(),
            None,
        );
        assert_eq!(host.importers, [None]);
        assert_eq!(host.referrer_policies, [ReferrerPolicy::Origin]);

        // Root has no `Referrer-Policy` header: inherits `origin` for compile
        // and descendant fetch (`a.mjs`).
        modulator.fetched(
            &mut host,
            101,
            Some(FetchedModule {
                url: url("root.mjs"),
                source: "./a.mjs".to_owned(),
                referrer_policy: None,
            }),
        );
        assert_eq!(host.compiled_referrer_policies, [ReferrerPolicy::Origin]);
        assert_eq!(host.fetched[1], url("a.mjs"));
        assert_eq!(host.importers[1], Some(url("root.mjs")));
        assert_eq!(host.referrer_policies[1], ReferrerPolicy::Origin);

        // `a.mjs` overrides policy with `no-referrer`; descendant `b.mjs` gets it.
        modulator.fetched(
            &mut host,
            102,
            Some(FetchedModule {
                url: url("a.mjs"),
                source: "./b.mjs".to_owned(),
                referrer_policy: Some(ReferrerPolicy::NoReferrer),
            }),
        );
        assert_eq!(
            host.compiled_referrer_policies[1],
            ReferrerPolicy::NoReferrer
        );
        assert_eq!(host.fetched[2], url("b.mjs"));
        assert_eq!(host.importers[2], Some(url("a.mjs")));
        assert_eq!(host.referrer_policies[2], ReferrerPolicy::NoReferrer);
        modulator.fetched(
            &mut host,
            103,
            Some(FetchedModule {
                url: url("b.mjs"),
                source: String::new(),
                referrer_policy: None,
            }),
        );

        // Inline module carries its element policy to descendants.
        modulator.fetch_inline_tree_with_referrer(
            &mut host,
            "./c.mjs",
            &url("page.html"),
            &url("page.html"),
            1,
            2,
            SAME,
            ReferrerPolicy::SameOrigin,
            FetchMetadata::default(),
        );
        assert_eq!(host.fetched[3], url("c.mjs"));
        assert_eq!(host.importers[3], Some(url("page.html")));
        assert_eq!(host.referrer_policies[3], ReferrerPolicy::SameOrigin);

        // Dynamic `import()` forwards both explicit importer URL and policy.
        modulator.fetch_tree_with_referrer(
            &mut host,
            url("dyn.mjs"),
            ModuleType::JavaScript,
            GraphFor::Import(3),
            SAME,
            Some(&url("caller.mjs")),
            ReferrerPolicy::UnsafeUrl,
            FetchMetadata::default(),
            None,
        );
        assert_eq!(host.fetched[4], url("dyn.mjs"));
        assert_eq!(host.importers[4], Some(url("caller.mjs")));
        assert_eq!(host.referrer_policies[4], ReferrerPolicy::UnsafeUrl);

        // Worker root without header uses `Default` (host resolves `outside`
        // fallback); worker root with header overrides directly.
        modulator.fetch_worker_tree(
            &mut host,
            url("w-default.mjs"),
            FetchedModule {
                url: url("w-default.mjs"),
                source: "./w-dep1.mjs".to_owned(),
                referrer_policy: None,
            },
            SAME,
        );
        assert_eq!(host.referrer_policies[5], ReferrerPolicy::Default);
        modulator.fetch_worker_tree(
            &mut host,
            url("w-strict.mjs"),
            FetchedModule {
                url: url("w-strict.mjs"),
                source: "./w-dep2.mjs".to_owned(),
                referrer_policy: Some(ReferrerPolicy::NoReferrer),
            },
            SAME,
        );
        assert_eq!(host.referrer_policies[6], ReferrerPolicy::NoReferrer);
    }

    /// A graph's modules are fetched carrying its root's nonce and parser
    /// metadata, and compiled with them for their `import()`s; a module
    /// from the map keeps the first graph's. A worker's carry neither.
    #[test]
    fn descendants_carry_the_roots_nonce_and_parser_metadata() {
        let mut modulator = Modulator::default();
        let mut host = Host::default();
        let parsers = FetchMetadata {
            nonce: "abc".to_owned(),
            parser_inserted: true,
            integrity: Vec::new(),
        };
        let root_sri = "sha256-L7/UQ9VWpyG7C9RDEC4ctS5hI3Zcw+ta+haPGlByG9c=";
        modulator.fetch_tree_with_referrer(
            &mut host,
            url("root.mjs"),
            ModuleType::JavaScript,
            GraphFor::Script(1),
            SAME,
            None,
            dom::ReferrerPolicy::Default,
            parsers.clone(),
            Some(root_sri),
        );
        answer(&mut modulator, &mut host, "root.mjs", Some("./a.mjs"));
        answer(&mut modulator, &mut host, "a.mjs", Some(""));
        let root_expected = FetchMetadata {
            integrity: site::sri::parse_metadata(root_sri),
            ..parsers.clone()
        };
        assert_eq!(host.metadata, [root_expected, parsers.clone()]);
        assert_eq!(host.integrities, [root_sri, ""]);
        assert_eq!(host.compiled_metadata, [parsers.clone(), parsers.clone()]);

        // An inline root's descendants too.
        let inserted = FetchMetadata {
            nonce: "def".to_owned(),
            parser_inserted: false,
            integrity: Vec::new(),
        };
        modulator.fetch_inline_tree_with_referrer(
            &mut host,
            "./b.mjs\n./a.mjs",
            &url("page.html"),
            &url("page.html"),
            1,
            2,
            SAME,
            dom::ReferrerPolicy::Default,
            inserted.clone(),
        );
        assert_eq!(host.metadata[2..], *std::slice::from_ref(&inserted));
        assert_eq!(
            host.compiled_metadata[2..],
            *std::slice::from_ref(&inserted)
        );
        answer(&mut modulator, &mut host, "b.mjs", Some(""));
        assert_eq!(host.compiled_metadata[3..], [inserted]);

        // A worker's graph: neither.
        modulator.fetch_worker_tree(
            &mut host,
            url("w.mjs"),
            FetchedModule {
                url: url("w.mjs"),
                source: "./w-dep.mjs".to_owned(),
                referrer_policy: None,
            },
            SAME,
        );
        assert_eq!(host.metadata[3..], [FetchMetadata::default()]);
        assert_eq!(host.compiled_metadata[4..], [FetchMetadata::default()]);
    }

    /// `ModuleHost::resolve_specifier` and `ModuleHost::resolve_integrity`:
    /// bare specifiers resolve through the host, explicit root integrity
    /// overrides the import map, and empty integrity falls back to the import
    /// map for roots, static descendants, dynamic `import()`, and preloads
    /// (feeding both `integrity` and `FetchMetadata::integrity`).
    #[test]
    fn host_specifier_and_integrity_resolution_integrate_with_modulator() {
        let mut modulator = Modulator::default();
        let mut host = Host::default();
        let root_explicit = "sha256-L7/UQ9VWpyG7C9RDEC4ctS5hI3Zcw+ta+haPGlByG9c=";
        let root_map = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        let dep_map = "sha256-BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=";
        let dyn_map = "sha256-CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC=";
        let preload_map = "sha256-DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDD=";

        host.specifiers.insert("pkg".to_owned(), Ok(url("dep.mjs")));
        host.specifiers
            .insert("blocked".to_owned(), Err("blocked by map".to_owned()));
        host.import_map_integrity
            .insert(url("root.mjs"), root_map.to_owned());
        host.import_map_integrity
            .insert(url("root-fallback.mjs"), root_map.to_owned());
        host.import_map_integrity
            .insert(url("root-empty-attr.mjs"), root_map.to_owned());
        host.import_map_integrity
            .insert(url("dep.mjs"), dep_map.to_owned());
        host.import_map_integrity
            .insert(url("dyn.mjs"), dyn_map.to_owned());
        host.import_map_integrity
            .insert(url("preload.mjs"), preload_map.to_owned());

        // Explicit element integrity beats the import map entry.
        modulator.fetch_tree_with_referrer(
            &mut host,
            url("root.mjs"),
            ModuleType::JavaScript,
            GraphFor::Script(1),
            SAME,
            None,
            dom::ReferrerPolicy::Default,
            FetchMetadata::default(),
            Some(root_explicit),
        );
        assert_eq!(host.integrities[0], root_explicit);
        assert_eq!(
            host.metadata[0].integrity,
            site::sri::parse_metadata(root_explicit)
        );

        // Descendant bare specifier resolves through `resolve_specifier` and
        // picks up the import map's integrity for both SRI and CSP metadata.
        answer(&mut modulator, &mut host, "root.mjs", Some("pkg"));
        assert_eq!(host.fetched[1], url("dep.mjs"));
        assert_eq!(host.integrities[1], dep_map);
        assert_eq!(
            host.metadata[1].integrity,
            site::sri::parse_metadata(dep_map)
        );
        assert_eq!(
            answer(&mut modulator, &mut host, "dep.mjs", Some("")),
            [done(1, 0)]
        );

        // Root with absent element integrity (`None`) falls back to import map
        // integrity; a blocked bare specifier produces a TypeError parse error.
        modulator.fetch_tree_with_referrer(
            &mut host,
            url("root-fallback.mjs"),
            ModuleType::JavaScript,
            GraphFor::Script(2),
            SAME,
            None,
            dom::ReferrerPolicy::Default,
            FetchMetadata::default(),
            None,
        );
        assert_eq!(host.integrities[2], root_map);
        assert_eq!(
            host.metadata[2].integrity,
            site::sri::parse_metadata(root_map)
        );
        let blocked = answer(
            &mut modulator,
            &mut host,
            "root-fallback.mjs",
            Some("blocked"),
        );
        assert_eq!(
            blocked,
            [Finished {
                parse_error: Some(ModuleScriptId::new(2)),
                ..done(2, 2)
            }]
        );
        assert_eq!(
            host.parse_errors,
            [(2, ModuleParseError::Type("blocked by map".to_owned()))]
        );

        // Root with explicit empty `integrity=""` (`Some("")`) suppresses the
        // import map's integrity fallback (HTML §4.12.1.1).
        modulator.fetch_tree_with_referrer(
            &mut host,
            url("root-empty-attr.mjs"),
            ModuleType::JavaScript,
            GraphFor::Script(5),
            SAME,
            None,
            dom::ReferrerPolicy::Default,
            FetchMetadata::default(),
            Some(""),
        );
        assert_eq!(host.integrities[3], "");
        assert!(host.metadata[3].integrity.is_empty());

        // Dynamic `import()` and `<link rel="modulepreload">` without an
        // `integrity` attribute both fall back to the import map's integrity.
        modulator.fetch_tree_with_referrer(
            &mut host,
            url("dyn.mjs"),
            ModuleType::JavaScript,
            GraphFor::Import(3),
            SAME,
            Some(&url("root.mjs")),
            dom::ReferrerPolicy::Default,
            FetchMetadata::default(),
            None,
        );
        assert_eq!(host.integrities[4], dyn_map);
        assert_eq!(
            host.metadata[4].integrity,
            site::sri::parse_metadata(dyn_map)
        );

        modulator.fetch_tree_with_referrer(
            &mut host,
            url("preload.mjs"),
            ModuleType::JavaScript,
            GraphFor::Preload(4),
            SAME,
            None,
            dom::ReferrerPolicy::Default,
            FetchMetadata::default(),
            None,
        );
        assert_eq!(host.integrities[5], preload_map);
        assert_eq!(
            host.metadata[5].integrity,
            site::sri::parse_metadata(preload_map)
        );
    }

    #[test]
    fn module_map_is_keyed_by_url_and_module_type_and_workers_forbid_css() {
        let mut modulator = Modulator::default();
        let mut host = Host::default();

        // Same URL imported as JavaScript and as JSON produces two separate
        // fetches and two distinct module ids.
        modulator.fetch_inline_tree(
            &mut host,
            "./same\n./same type=json\n./style.css type=css",
            &url("page.html"),
            &url("page.html"),
            1,
            1,
            SAME,
        );
        assert_eq!(host.fetched, [url("same"), url("same"), url("style.css")]);
        assert_eq!(
            host.fetched_types,
            [ModuleType::JavaScript, ModuleType::Json, ModuleType::Css]
        );
        // Answer the three fetches in order: 101 (JS), 102 (JSON), 103 (CSS).
        let ok = |path: &str| {
            Some(FetchedModule {
                url: url(path),
                source: String::new(),
                referrer_policy: None,
            })
        };
        assert_eq!(modulator.fetched(&mut host, 101, ok("same")), Some(vec![]));
        assert_eq!(modulator.fetched(&mut host, 102, ok("same")), Some(vec![]));
        assert_eq!(
            modulator.fetched(&mut host, 103, ok("style.css")),
            Some(vec![done(1, 0)])
        );
        assert_eq!(
            host.compiled_types,
            [
                ModuleType::JavaScript,
                ModuleType::JavaScript,
                ModuleType::Json,
                ModuleType::Css
            ]
        );
        // Root's requests resolved to distinct module ids 1, 2, 3.
        assert_eq!(host.requests[0], (0, vec![1, 2, 3]));

        // Worker realm (`disallow_css = true`) rejects static CSS import as a
        // TypeError parse error without issuing any fetch.
        let mut worker_mod = Modulator::default();
        let mut worker_host = Host {
            disallow_css: true,
            ..Host::default()
        };
        let finished = worker_mod.fetch_worker_tree(
            &mut worker_host,
            url("w.mjs"),
            FetchedModule {
                url: url("w.mjs"),
                source: "./sheet.css type=css".to_owned(),
                referrer_policy: None,
            },
            SAME,
        );
        assert!(
            worker_host.fetched.is_empty(),
            "worker must not fetch CSS module"
        );
        assert_eq!(
            finished,
            [Finished {
                target: GraphFor::Worker,
                root: Some(ModuleScriptId::new(0)),
                parse_error: Some(ModuleScriptId::new(0)),
            }]
        );
        assert!(matches!(
            worker_host.parse_errors.as_slice(),
            [(0, ModuleParseError::Type(_))]
        ));
    }
}
