//! `NavigatorUAData` (`navigator.userAgentData`) in secure and insecure
//! `Window`, `DedicatedWorker`, and `SharedWorker` contexts, including
//! `[SameObject]` GC survival, `FrozenArray` caching, `toJSON()`,
//! `getHighEntropyValues()` iterable conversion and Promise rejection, and
//! `ch-ua-high-entropy-values` Permissions Policy gating.

use std::time::Instant;

use dom_api::{ClassicScript, EngineSettings, ScriptEngine, WorkerEngine, WorkerGlobalHost};
use dom_js::V8WorkerEngine;
use site::permissions_policy::{PermissionsPolicy, PermissionsPolicyFeature, parse_header_value};
use site::user_agent::{CHROME_MAJOR, UserAgentMetadata};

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

fn worker_eval(kind: dom::WorkerKind, url: &str, setup: &str, expr: &str) -> String {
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
    if !setup.is_empty() {
        engine.run_classic_script(&ClassicScript {
            source: setup,
            url,
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        });
    }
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

/// V8 `16.0.…` is Chrome 160's.
#[test]
fn chrome_major_is_the_linked_v8s() {
    let version = bindings::v8_version();
    let mut parts = version.split('.').map(|part| part.parse::<u32>().ok());
    let (major, minor) = (parts.next().flatten(), parts.next().flatten());
    assert_eq!(
        major.zip(minor).map(|(major, minor)| major * 10 + minor),
        Some(CHROME_MAJOR),
        "V8 {version}"
    );
}

#[test]
fn user_agent_data_secure_and_insecure_window() {
    let meta = UserAgentMetadata::default_for_platform();
    let major = CHROME_MAJOR.to_string();

    let mut page = Page::new("https://a.test/");
    let sync = page.eval(
        r#"
        const ua = navigator.userAgentData;
        globalThis._ua = ua;
        const ctorErr = (() => {
            try { new NavigatorUAData(); return 'ok'; } catch (e) { return e.name; }
        })();
        const brands = ua.brands;
        const json = ua.toJSON();
        [
            typeof NavigatorUAData,
            ctorErr,
            ua instanceof NavigatorUAData,
            ua === navigator.userAgentData,
            Object.prototype.toString.call(ua),
            Array.isArray(brands),
            Object.isFrozen(brands),
            brands === ua.brands,
            brands.length,
            brands.every(b => typeof b.brand === 'string' && b.brand.length < 32 && typeof b.version === 'string'),
            brands.some(b => b.brand === 'Chromium' && b.version === String(brands.find(x => x.brand === 'Machopo').version)),
            brands.find(b => b.brand === 'Chromium').version,
            ua.mobile,
            ua.platform,
            json.brands !== brands,
            Object.isFrozen(json.brands),
            JSON.stringify(Object.keys(json).sort()),
            json.mobile,
            json.platform,
        ].join('|');
        "#,
    );
    assert_eq!(
        sync,
        [
            "function",
            "TypeError",
            "true",
            "true",
            "[object NavigatorUAData]",
            "true",
            "true",
            "true",
            "3",
            "true",
            "true",
            major.as_str(),
            "false",
            meta.platform.as_str(),
            "true",
            "false",
            r#"["brands","mobile","platform"]"#,
            "false",
            meta.platform.as_str(),
        ]
        .join("|")
    );

    // Survives V8 GC and preserves `[SameObject]` wrapper and cached `brands`.
    page.eval("globalThis._brands = navigator.userAgentData.brands; gc(); gc(); 0");
    assert_eq!(
        page.eval("[globalThis._ua === navigator.userAgentData, globalThis._brands === navigator.userAgentData.brands].join(',')"),
        "true,true"
    );

    // `getHighEntropyValues`: empty, full list + unknown hint, arbitrary iterable,
    // and rejected Promises (never synchronous throw) on invalid arguments.
    page.eval(
        r#"
        globalThis._out = {};
        navigator.userAgentData.getHighEntropyValues([]).then(v => {
            globalThis._out.empty = JSON.stringify(Object.keys(v).sort());
        });
        navigator.userAgentData.getHighEntropyValues([
            'architecture', 'bitness', 'formFactors', 'fullVersionList',
            'model', 'platformVersion', 'uaFullVersion', 'wow64', 'unknownHint'
        ]).then(v => {
            globalThis._out.full = v;
        });
        navigator.userAgentData.getHighEntropyValues(new Set(['architecture'])).then(v => {
            globalThis._out.setArch = v.architecture + '|' + ('bitness' in v);
        });
        const checkReject = (label, fn) => {
            try {
                const p = fn();
                p.then(
                    () => { globalThis._out[label] = 'resolved'; },
                    e => { globalThis._out[label] = 'rejected:' + e.name; }
                );
            } catch (e) {
                globalThis._out[label] = 'threw:' + e.name;
            }
        };
        checkReject('missing', () => navigator.userAgentData.getHighEntropyValues());
        checkReject('number', () => navigator.userAgentData.getHighEntropyValues(123));
        checkReject('plainObj', () => navigator.userAgentData.getHighEntropyValues({}));
        0
        "#,
    );
    let async_res = page.eval(
        r#"
        const f = globalThis._out.full;
        [
            globalThis._out.empty,
            'unknownHint' in f,
            f.architecture,
            f.bitness,
            JSON.stringify(f.formFactors),
            f.fullVersionList.length,
            f.fullVersionList.find(b => b.brand === 'Chromium').version,
            JSON.stringify(f.model),
            f.platformVersion,
            f.uaFullVersion,
            f.wow64,
            globalThis._out.setArch,
            globalThis._out.missing,
            globalThis._out.number,
            globalThis._out.plainObj,
        ].join('|');
        "#,
    );
    assert_eq!(
        async_res,
        [
            r#"["brands","mobile","platform"]"#,
            "false",
            meta.architecture.as_str(),
            meta.bitness.as_str(),
            r#"["Desktop"]"#,
            "3",
            meta.full_version.as_str(),
            r#""""#,
            meta.platform_version.as_str(),
            meta.full_version.as_str(),
            if meta.wow64 { "true" } else { "false" },
            &format!("{}|false", meta.architecture),
            "rejected:TypeError",
            "rejected:TypeError",
            "rejected:TypeError",
        ]
        .join("|")
    );

    // Insecure context: `NavigatorUAData` interface exists (per IDL), but
    // `[SecureContext]` hides `navigator.userAgentData`.
    let mut insecure = Page::new("http://a.test/");
    assert_eq!(
        insecure.eval(
            "['NavigatorUAData' in globalThis, 'userAgentData' in navigator, 'userAgentData' in Navigator.prototype].join(',')"
        ),
        "true,false,false"
    );
}

#[test]
fn user_agent_data_permissions_policy_gates_high_entropy_values() {
    let mut page = Page::new("https://a.test/");
    let origin = url::Url::parse("https://a.test/").unwrap().origin();
    let header = parse_header_value("ch-ua-high-entropy-values=()", &origin);
    let policy = PermissionsPolicy::create_from_parent(None, &[], header, origin);
    assert!(!policy.is_feature_enabled(PermissionsPolicyFeature::ChUaHighEntropyValues));
    let doc_id = page.engine.documents_in_tree_order()[0];
    page.engine.dom_mut().mutate(|cx| {
        let doc = cx.node_by_id(doc_id).expect("top document");
        cx.set_document_permissions_policy(doc, policy);
    });

    page.eval(
        r#"
        globalThis._gated = null;
        navigator.userAgentData.getHighEntropyValues([
            'architecture', 'bitness', 'formFactors', 'fullVersionList',
            'model', 'platformVersion', 'uaFullVersion', 'wow64'
        ]).then(v => {
            globalThis._gated = JSON.stringify(Object.keys(v).sort());
        });
        0
        "#,
    );
    assert_eq!(
        page.eval("[document.permissionsPolicy.allowsFeature('ch-ua-high-entropy-values'), globalThis._gated].join('|')"),
        r#"false|["brands","mobile","platform"]"#
    );
}

#[test]
fn worker_navigator_user_agent_data_dedicated_and_shared() {
    let meta = UserAgentMetadata::default_for_platform();
    for kind in [dom::WorkerKind::Dedicated, dom::WorkerKind::Shared] {
        let secure = worker_eval(
            kind,
            "https://example.test/w.js",
            "globalThis._vals = null; \
             navigator.userAgentData.getHighEntropyValues(['architecture', 'bitness', 'platformVersion', 'wow64']) \
               .then(v => { globalThis._vals = [v.architecture, v.bitness, v.platformVersion, v.wow64].join(','); });",
            "[navigator.userAgentData instanceof NavigatorUAData, \
              navigator.userAgentData === navigator.userAgentData, \
              Object.isFrozen(navigator.userAgentData.brands), \
              navigator.userAgentData.brands === navigator.userAgentData.brands, \
              navigator.userAgentData.mobile, \
              navigator.userAgentData.platform, \
              JSON.stringify(Object.keys(navigator.userAgentData.toJSON()).sort()), \
              globalThis._vals].join('|')",
        );
        assert_eq!(
            secure,
            format!(
                "true|true|true|true|false|{}|[\"brands\",\"mobile\",\"platform\"]|{},{},{},{}",
                meta.platform, meta.architecture, meta.bitness, meta.platform_version, meta.wow64
            ),
            "secure {kind:?}"
        );

        let insecure = worker_eval(
            kind,
            "http://example.test/w.js",
            "",
            "['NavigatorUAData' in self, 'userAgentData' in navigator, 'userAgentData' in WorkerNavigator.prototype].join(',')",
        );
        assert_eq!(insecure, "true,false,false", "insecure {kind:?}");
    }
}
