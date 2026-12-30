//! HTML §8.9.1.5 `NavigatorPlugins` (`navigator.plugins`, `navigator.mimeTypes`,
//! `navigator.pdfViewerEnabled`, `navigator.javaEnabled()`), plus `PluginArray`,
//! `MimeTypeArray`, `Plugin`, and `MimeType`: hard-coded PDF viewer entries,
//! `[SameObject]` wrapper identity across GC, `[LegacyUnenumerableNamedProperties]`,
//! `@@iterator`, non-constructibility, cross-realm `iframe.contentWindow` identity,
//! and absence from `WorkerNavigator` / worker globals.

use std::time::Instant;

use dom_api::{ClassicScript, EngineSettings, WorkerEngine, WorkerGlobalHost};
use dom_js::V8WorkerEngine;

use crate::history::Page;

struct DummyWorkerHost;

impl WorkerGlobalHost for DummyWorkerHost {
    fn post_to_owner(&self, _: dom::SerializedMessage) {}
    fn close(&self) {}
    fn report_error(&self, _: dom_api::WorkerError) {}
    fn fetch_script(&self, _: &url::Url) -> dom_api::FetchedScript {
        dom_api::FetchedScript::default()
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
        1
    }
}

fn worker_eval(kind: dom::WorkerKind, url: &str, expr: &str) -> String {
    let mut engine = V8WorkerEngine::new(EngineSettings { web_tests: true }, kind);
    let parsed = url::Url::parse(url).unwrap();
    engine.create_global(
        dom_api::WorkerGlobalParams {
            url: parsed.clone(),
            origin: parsed.origin(),
            name: String::new(),
            time_origin: Instant::now(),
            user_agent: site::user_agent::user_agent(),
            accept_languages: Default::default(),
            webdriver: false,
            module: false,
            cross_origin_isolated: false,
            is_secure_context: dom_api::is_url_potentially_trustworthy(parsed.as_str()),
            prohibits_mixed_security_contexts:
                site::mixed_content::prohibits_mixed_security_contexts_for_url(&parsed),
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            agent_cluster: dom::AgentCluster::origin_keyed(0, parsed.origin()),
            referrer_policy: dom::ReferrerPolicy::Default,
            content_security_policies: std::sync::Arc::default(),
        },
        Box::new(DummyWorkerHost),
    );
    let script = format!(
        "try {{ testRunner.reportHarnessResults(String({expr})); }} \
         catch (e) {{ testRunner.reportHarnessResults('!' + e.name); }}"
    );
    engine.run_classic_script(&ClassicScript {
        source: &script,
        url,
        base_url: None,
        line: 1,
        muted: false,
        use_credentials: false,
        referrer_policy: dom::ReferrerPolicy::Default,
        nonce: "",
        parser_inserted: false,
    });
    engine.take_harness_results().expect("worker result")
}

#[test]
fn navigator_plugins_and_mime_types_values_and_identity() {
    let mut page = Page::new("https://example.test/");
    let summary = page.eval(
        r#"
        const expectedPlugins = [
            "PDF Viewer",
            "Chrome PDF Viewer",
            "Chromium PDF Viewer",
            "Microsoft Edge PDF Viewer",
            "WebKit built-in PDF",
        ];
        const expectedMimes = ["application/pdf", "text/pdf"];

        const p = navigator.plugins;
        const m = navigator.mimeTypes;

        // Basic NavigatorPlugins properties & methods.
        const basics = [
            navigator.pdfViewerEnabled,
            typeof navigator.javaEnabled,
            navigator.javaEnabled(),
            p instanceof PluginArray,
            m instanceof MimeTypeArray,
            p === navigator.plugins,
            m === navigator.mimeTypes,
            Object.prototype.toString.call(p),
            Object.prototype.toString.call(m),
            p.refresh() === undefined,
            p.refresh(true) === undefined,
            p.length,
            m.length,
        ];

        // Non-constructibility.
        const ctors = [PluginArray, MimeTypeArray, Plugin, MimeType].map(C => {
            try { new C(); return "ok"; } catch (e) { return e.name; }
        });

        // PluginArray indexed, named, out-of-range, iterator, unenumerable named properties.
        const pluginChecks = expectedPlugins.every((name, i) => {
            const byIndex = p[i];
            const byItem = p.item(i);
            const byName = p[name];
            const byNamedItem = p.namedItem(name);
            return byIndex instanceof Plugin
                && byIndex === byItem
                && byIndex === byName
                && byIndex === byNamedItem
                && byIndex.name === name
                && byIndex.description === "Portable Document Format"
                && byIndex.filename === "internal-pdf-viewer"
                && byIndex.length === 2
                && Object.prototype.toString.call(byIndex) === "[object Plugin]"
                && expectedMimes.every((mime, j) =>
                    byIndex[j] === m[j]
                    && byIndex.item(j) === m.item(j)
                    && byIndex[mime] === m[j]
                    && byIndex.namedItem(mime) === m[j]
                )
                && byIndex.item(2) === null
                && byIndex.item(0xffffffff) === null
                && byIndex.namedItem("text/plain") === null
                && byIndex[2] === undefined
                && byIndex["text/plain"] === undefined;
        });

        // MimeTypeArray indexed, named, out-of-range, enabledPlugin identity.
        const mimeChecks = expectedMimes.every((mime, i) => {
            const byIndex = m[i];
            const byItem = m.item(i);
            const byName = m[mime];
            const byNamedItem = m.namedItem(mime);
            return byIndex instanceof MimeType
                && byIndex === byItem
                && byIndex === byName
                && byIndex === byNamedItem
                && byIndex.type === mime
                && byIndex.description === "Portable Document Format"
                && byIndex.suffixes === "pdf"
                && byIndex.enabledPlugin === p[0]
                && Object.prototype.toString.call(byIndex) === "[object MimeType]";
        });

        const outOfRange = [
            p.item(5) === null,
            p.item(0xffffffff) === null,
            p[5] === undefined,
            p.namedItem("Unknown") === null,
            p["Unknown"] === undefined,
            m.item(2) === null,
            m.item(0xffffffff) === null,
            m[2] === undefined,
            m.namedItem("text/plain") === null,
            m["text/plain"] === undefined,
        ].every(Boolean);

        // Iterators (WebIDL indexed getter + length installs @@iterator = Array.prototype.values,
        // without adding entries/keys/values/forEach).
        const iterChecks = [
            [...p].map(x => x.name).join(",") === expectedPlugins.join(","),
            [...m].map(x => x.type).join(",") === expectedMimes.join(","),
            [...p[0]].map(x => x.type).join(",") === expectedMimes.join(","),
            p[Symbol.iterator] === Array.prototype.values,
            m[Symbol.iterator] === Array.prototype.values,
            p[0][Symbol.iterator] === Array.prototype.values,
            !("forEach" in p) && !("entries" in p) && !("keys" in p) && !("values" in p),
            !("forEach" in m) && !("entries" in m) && !("keys" in m) && !("values" in m),
            !("forEach" in p[0]) && !("entries" in p[0]) && !("keys" in p[0]) && !("values" in p[0]),
        ].every(Boolean);

        // `[LegacyUnenumerableNamedProperties]`: `in` and `getOwnPropertyDescriptor`
        // see named properties as non-enumerable, while `Object.keys` only returns indices.
        const pluginDesc = Object.getOwnPropertyDescriptor(p, "PDF Viewer");
        const mimeDesc = Object.getOwnPropertyDescriptor(m, "application/pdf");
        const innerMimeDesc = Object.getOwnPropertyDescriptor(p[0], "text/pdf");
        const legacyUnenum = [
            "PDF Viewer" in p,
            "application/pdf" in m,
            "text/pdf" in p[0],
            pluginDesc !== undefined && pluginDesc.value === p[0] && pluginDesc.enumerable === false && pluginDesc.writable === false && pluginDesc.configurable === true,
            mimeDesc !== undefined && mimeDesc.value === m[0] && mimeDesc.enumerable === false && mimeDesc.writable === false && mimeDesc.configurable === true,
            innerMimeDesc !== undefined && innerMimeDesc.value === m[1] && innerMimeDesc.enumerable === false && innerMimeDesc.writable === false && innerMimeDesc.configurable === true,
            JSON.stringify(Object.keys(p)) === '["0","1","2","3","4"]',
            JSON.stringify(Object.keys(m)) === '["0","1"]',
            JSON.stringify(Object.keys(p[0])) === '["0","1"]',
        ].every(Boolean);

        [...basics, ...ctors, pluginChecks, mimeChecks, outOfRange, iterChecks, legacyUnenum].join("|");
        "#,
    );
    assert_eq!(
        summary,
        [
            "true",
            "function",
            "false",
            "true",
            "true",
            "true",
            "true",
            "[object PluginArray]",
            "[object MimeTypeArray]",
            "true",
            "true",
            "5",
            "2",
            "TypeError",
            "TypeError",
            "TypeError",
            "TypeError",
            "true",
            "true",
            "true",
            "true",
            "true",
        ]
        .join("|")
    );
}

#[test]
fn navigator_plugins_gc_survival_and_cross_realm() {
    let mut page = Page::new("http://example.test/");
    // Available in insecure contexts too (not `[SecureContext]`).
    page.eval(
        r#"
        navigator.plugins._tag = "pa";
        navigator.mimeTypes._tag = "ma";
        navigator.plugins[0]._tag = "p0";
        navigator.mimeTypes[1]._tag = "m1";
        gc();
        gc();
        0
        "#,
    );
    assert_eq!(
        page.eval(
            "[navigator.plugins._tag, navigator.mimeTypes._tag, navigator.plugins[0]._tag, \
              navigator.mimeTypes[1]._tag, navigator.plugins[4][1] === navigator.mimeTypes[1], \
              navigator.mimeTypes[1].enabledPlugin === navigator.plugins[0]].join(',')"
        ),
        "pa,ma,p0,m1,true,true"
    );

    // Cross-realm `iframe.contentWindow`: each window owns its own instances
    // wrapped in its own realm's prototypes.
    let cross_realm = page.eval(
        r#"
        const f = document.body.appendChild(document.createElement("iframe"));
        const iw = f.contentWindow;
        [
            iw.navigator.plugins instanceof iw.PluginArray,
            iw.navigator.plugins instanceof PluginArray,
            iw.navigator.plugins !== navigator.plugins,
            iw.navigator.mimeTypes instanceof iw.MimeTypeArray,
            iw.navigator.mimeTypes !== navigator.mimeTypes,
            iw.navigator.plugins[0] instanceof iw.Plugin,
            iw.navigator.mimeTypes[0] instanceof iw.MimeType,
            iw.navigator.mimeTypes[0].enabledPlugin === iw.navigator.plugins[0],
            iw.navigator.plugins[2][1] === iw.navigator.mimeTypes[1],
        ].join(",")
        "#,
    );
    assert_eq!(cross_realm, "true,false,true,true,true,true,true,true,true");
}

#[test]
fn navigator_plugins_not_exposed_in_workers() {
    for kind in [dom::WorkerKind::Dedicated, dom::WorkerKind::Shared] {
        let res = worker_eval(
            kind,
            "https://example.test/worker.js",
            "['PluginArray' in self, 'MimeTypeArray' in self, 'Plugin' in self, 'MimeType' in self, \
              'plugins' in navigator, 'mimeTypes' in navigator, 'pdfViewerEnabled' in navigator, \
              'javaEnabled' in navigator, 'plugins' in WorkerNavigator.prototype, \
              'mimeTypes' in WorkerNavigator.prototype, 'pdfViewerEnabled' in WorkerNavigator.prototype, \
              'javaEnabled' in WorkerNavigator.prototype].every(v => v === false)",
        );
        assert_eq!(res, "true", "worker kind {kind:?}");
    }
}
