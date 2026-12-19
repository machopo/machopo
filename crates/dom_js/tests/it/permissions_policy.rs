//! End-to-end JS exposure of `PermissionsPolicy`, `HTMLIFrameElement.allow`,
//! dynamic `iframe.permissionsPolicy`, frame-policy IPC emission throttling,
//! GC survival, and feature gates (`geolocation`, `screen-wake-lock`, `sync-xhr`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use dom_api::{FrameClient, LoadSink, ScriptEngine, SyncXhrOutcome, XhrResponseHead};
use protocol::permissions_policy::WireContainerPolicy;
use site::permissions_policy::{PermissionsPolicy, PermissionsPolicyFeature, parse_header_value};

use crate::history::Page;

fn run_tasks(page: &mut Page) {
    while page.engine.run_due_tasks() {}
}

#[test]
fn permissions_policy_interface_same_object_historical_and_gc() {
    let mut page = Page::new("https://a.test/");
    let res = page.eval(
        r#"
        const iframe = document.createElement('iframe');
        iframe.allow = "geolocation 'self'; sync-xhr 'none'";
        const docPol = document.permissionsPolicy;
        const framePol = iframe.permissionsPolicy;
        const ctorErr = (() => {
            try { new PermissionsPolicy(); return 'ok'; } catch (e) { return e.name; }
        })();
        globalThis._docPol = docPol;
        globalThis._framePol = framePol;
        globalThis._iframe = iframe;
        [
            typeof PermissionsPolicy,
            ctorErr,
            docPol instanceof PermissionsPolicy,
            framePol instanceof PermissionsPolicy,
            docPol === document.permissionsPolicy,
            framePol === iframe.permissionsPolicy,
            'featurePolicy' in document,
            'featurePolicy' in HTMLIFrameElement.prototype,
            iframe.allow,
            iframe.getAttribute('allow'),
            docPol.features().join(','),
            docPol.allowedFeatures().join(','),
            docPol.allowsFeature('geolocation'),
            docPol.allowsFeature('geolocation', 'https://a.test'),
            docPol.allowsFeature('geolocation', 'https://b.test'),
            docPol.allowsFeature('sync-xhr', 'https://b.test'),
            docPol.allowsFeature('sync-xhr', 'data:text/html,hi'),
            docPol.allowsFeature('sync-xhr', 'not-a-url'),
            docPol.allowsFeature('unknown-feature'),
            docPol.getAllowlistForFeature('sync-xhr').join(','),
            docPol.getAllowlistForFeature('geolocation').join(','),
            docPol.getAllowlistForFeature('unknown-feature').join(','),
        ].join('|');
        "#,
    );
    let all_features = PermissionsPolicyFeature::ALL
        .iter()
        .map(|f| f.name())
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(
        res,
        [
            "function",
            "TypeError",
            "true",
            "true",
            "true",
            "true",
            "false",
            "false",
            "geolocation 'self'; sync-xhr 'none'",
            "geolocation 'self'; sync-xhr 'none'",
            &all_features,
            &all_features,
            "true",
            "true",
            "false",
            "true",
            "true",
            "false",
            "false",
            "*",
            "https://a.test",
            "",
        ]
        .join("|")
    );
    // Survives V8 GC and preserves `[SameObject]` wrapper identity.
    page.eval("gc(); gc(); 0");
    assert_eq!(
        page.eval("[globalThis._docPol === document.permissionsPolicy, globalThis._framePol === globalThis._iframe.permissionsPolicy].join(',')"),
        "true,true"
    );
}

#[test]
fn iframe_permissions_policy_updates_dynamically_with_allow_src_srcdoc_and_sandbox() {
    let mut page = Page::new("https://a.test/");
    // Give parent document an explicit header with a subdomain wildcard.
    let origin_a = url::Url::parse("https://a.test/").unwrap().origin();
    let header = parse_header_value(
        r#"geolocation=(self "https://*.example.com"), screen-wake-lock=self"#,
        &origin_a,
    );
    let policy = PermissionsPolicy::create_from_parent(None, &[], header, origin_a);
    let doc_id = page.engine.documents_in_tree_order()[0];
    page.engine.dom_mut().mutate(|cx| {
        let doc = cx.node_by_id(doc_id).expect("top document");
        cx.set_document_permissions_policy(doc, policy);
    });

    let res = page.eval(
        r#"
        const f = document.createElement('iframe');
        document.body.appendChild(f);
        const fp = f.permissionsPolicy;
        const out = [];
        // Document header reflection includes sorted wildcard + self.
        out.push(document.permissionsPolicy.getAllowlistForFeature('geolocation').join(','));
        out.push(document.permissionsPolicy.allowsFeature('geolocation', 'https://sub.example.com'));
        out.push(document.permissionsPolicy.allowsFeature('geolocation', 'https://example.com'));

        // Cross-origin without allow: geolocation & wake-lock denied, sync-xhr allowed.
        f.src = 'https://sub.example.com/p';
        out.push([fp.allowsFeature('geolocation'), fp.allowsFeature('screen-wake-lock'), fp.allowsFeature('sync-xhr')].join(','));

        // Cross-origin with allow="geolocation; screen-wake-lock *; sync-xhr 'none'":
        // geolocation enabled (parent header allows *.example.com), wake-lock STILL denied (parent header = self), sync-xhr denied.
        f.allow = "geolocation; screen-wake-lock *; sync-xhr 'none'";
        out.push([fp.allowsFeature('geolocation'), fp.allowsFeature('screen-wake-lock'), fp.allowsFeature('sync-xhr')].join(','));

        // Explicit origin query on iframe.permissionsPolicy:
        out.push([fp.allowsFeature('geolocation', 'https://sub.example.com'), fp.allowsFeature('geolocation', 'https://other.example.com')].join(','));

        // srcdoc overrides cross-origin src -> same-origin as parent -> wake-lock allowed again!
        f.srcdoc = '<p>hi</p>';
        f.allow = '';
        out.push([fp.allowsFeature('geolocation'), fp.allowsFeature('screen-wake-lock')].join(','));

        // sandbox="allow-scripts" forces opaque origin -> parent self header blocks wake-lock even with allow.
        f.sandbox = 'allow-scripts';
        f.allow = 'screen-wake-lock; geolocation';
        out.push([fp.allowsFeature('geolocation'), fp.allowsFeature('screen-wake-lock')].join(','));

        // Initial about:blank child document inherits container policy on insertion.
        const blank = document.createElement('iframe');
        blank.allow = "sync-xhr 'none'";
        document.body.appendChild(blank);
        out.push(blank.contentDocument.permissionsPolicy.allowsFeature('sync-xhr'));
        out.join('|');
        "#,
    );
    assert_eq!(
        res,
        [
            "https://*.example.com,https://a.test",
            "true",
            "false",
            "false,false,true",
            "true,false,false",
            "true,false",
            "true,true",
            "false,false",
            "false",
        ]
        .join("|")
    );
}

#[derive(Clone, Default)]
struct PolicyTraceClient {
    events: Rc<RefCell<Vec<String>>>,
}

impl FrameClient for PolicyTraceClient {
    fn child_frame_created(&mut self, made: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {
        self.events.borrow_mut().push(format!(
            "create:decls={}",
            made.container_policy.declarations.len()
        ));
    }

    fn frame_policy_changed(
        &mut self,
        _: dom_api::FrameToken,
        sandbox: dom_api::SandboxFlags,
        container_policy: WireContainerPolicy,
    ) {
        self.events.borrow_mut().push(format!(
            "policy:sandbox={}:decls={}",
            sandbox.bits(),
            container_policy.declarations.len()
        ));
    }

    fn child_document_created(&mut self, _: dom_api::DevToolsFrameToken, _: dom::NodeId) {}
    fn frame_detached(&mut self, _: dom_api::FrameToken) {}

    fn navigate(&mut self, _: &dom_api::NavigationAsked<'_>, _: &dom::Dom) -> Option<u64> {
        None
    }

    fn navigate_child(
        &mut self,
        asked: &dom_api::ChildNavigationAsked<'_>,
        _: &dom::Dom,
    ) -> Option<u64> {
        if let dom_api::ChildNavigation::Src(url) = asked.navigation {
            self.events.borrow_mut().push(format!("nav:{url}"));
        }
        None
    }
}

#[test]
fn iframe_policy_ipc_throttled_when_unchanged_and_ordered_before_navigation() {
    let mut page = Page::new("https://a.test/");
    let client = PolicyTraceClient::default();
    let events = client.events.clone();
    page.engine.set_frame_client(Box::new(client));

    // 1. Iframe without `allow`: changing `src` emits ZERO `DidChangeFramePolicy`.
    page.eval(
        r#"
        const f1 = document.createElement('iframe');
        document.body.appendChild(f1);
        f1.src = 'https://b.test/one';
        f1.src = 'https://c.test/two';
        0
        "#,
    );
    assert_eq!(
        *events.borrow(),
        vec![
            "create:decls=0",
            "nav:https://b.test/one",
            "nav:https://c.test/two",
        ]
    );
    events.borrow_mut().clear();

    // 2. Iframe with `allow="geolocation"`: changing `src` to a new origin emits
    //    `DidChangeFramePolicy` BEFORE `BeginNavigation`, whereas a same-origin
    //    path change emits ZERO redundant `DidChangeFramePolicy`.
    page.eval(
        r#"
        const f2 = document.createElement('iframe');
        f2.allow = 'geolocation';
        document.body.appendChild(f2);
        f2.src = 'https://b.test/first';
        f2.src = 'https://b.test/second';
        f2.allow = 'GEOLOCATION';
        0
        "#,
    );
    assert_eq!(
        *events.borrow(),
        vec![
            "create:decls=1",
            "policy:sandbox=0:decls=1",
            "nav:https://b.test/first",
            "nav:https://b.test/second",
        ]
    );
}

#[derive(Clone, Default)]
struct CountingSyncXhrSink {
    sync_calls: Rc<Cell<u32>>,
}

impl LoadSink for CountingSyncXhrSink {
    fn start_fetch(
        &mut self,
        _: dom_api::FrameId,
        _: &dom::FetchRequest,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        None
    }

    fn cancel_fetch(&mut self, _: u64) {}

    fn register_blob_url(&self, _: dom_api::FrameId, _: u64, _: &str, _: &dom::BlobData) {}

    fn revoke_blob_url(&self, _: u64, _: &str) {}

    fn frame_gone(&self, _: dom_api::FrameId) {}

    fn fetch_sync(
        &mut self,
        _: dom_api::FrameId,
        request: &dom::FetchRequest,
        _: &dom_api::FetchOrigin,
    ) -> dom_api::SyncXhrAnswer {
        self.sync_calls.set(self.sync_calls.get() + 1);
        SyncXhrOutcome::Response {
            head: XhrResponseHead {
                tainting: protocol::network::ResponseTainting::Basic,
                url: request.url.clone(),
                status: 200,
                status_text: "OK".to_owned(),
                headers: Vec::new(),
            },
            body: b"ok".to_vec(),
        }
        .into()
    }
}

#[test]
fn geolocation_wake_lock_and_sync_xhr_enforce_permissions_policy() {
    let mut page = Page::new("https://a.test/");
    let sink = CountingSyncXhrSink::default();
    let sync_calls = sink.sync_calls.clone();
    page.engine.set_load_sink(Box::new(sink));
    let origin_a = url::Url::parse("https://a.test/").unwrap().origin();
    let header = parse_header_value(
        "geolocation=(), screen-wake-lock=(), sync-xhr=()",
        &origin_a,
    );
    let policy = PermissionsPolicy::create_from_parent(None, &[], header, origin_a);
    let doc_id = page.engine.documents_in_tree_order()[0];
    page.engine.dom_mut().mutate(|cx| {
        let doc = cx.node_by_id(doc_id).expect("top document");
        cx.set_document_permissions_policy(doc, policy);
    });

    // 1. Geolocation fails immediately with PERMISSION_DENIED and policy message,
    //    even while page is hidden and even with timeout: 0; clearWatch still cancels.
    page.engine.set_page_visible(false);
    page.eval(
        r#"
        globalThis.geoLog = [];
        const g = navigator.geolocation;
        g.getCurrentPosition(
            () => geoLog.push('ok'),
            (e) => geoLog.push(`one:${e.code}:${e.message}`),
            { timeout: 0 },
        );
        const w1 = g.watchPosition(
            () => geoLog.push('w1-ok'),
            (e) => geoLog.push(`w1:${e.code}:${e.message}`),
        );
        const w2 = g.watchPosition(
            () => geoLog.push('w2-ok'),
            (e) => geoLog.push(`w2:${e.code}:${e.message}`),
        );
        g.clearWatch(w2);
        0
        "#,
    );
    run_tasks(&mut page);
    assert_eq!(
        page.eval("geoLog.join('|')"),
        "one:1:Geolocation has been disabled in this document by permissions policy.|w1:1:Geolocation has been disabled in this document by permissions policy."
    );

    // 2. WakeLock rejects with NotAllowedError even when visible.
    page.engine.set_page_visible(true);
    page.eval(
        r#"
        globalThis.wlResult = 'pending';
        navigator.wakeLock.request('screen').then(
            () => { globalThis.wlResult = 'granted'; },
            (e) => { globalThis.wlResult = `${e.name}:${e.message}`; },
        );
        0
        "#,
    );
    run_tasks(&mut page);
    assert_eq!(
        page.eval("wlResult"),
        "NotAllowedError:Access to Screen Wake Lock features is disallowed by permissions policy"
    );

    // 3. Sync XHR: open(..., false) succeeds, send() throws NetworkError before
    //    touching the network sink; async XHR is unaffected by `sync-xhr=()`.
    assert_eq!(
        page.eval(
            r#"
            const x = new XMLHttpRequest();
            let opened = false;
            let sendErr = 'none';
            x.open('GET', 'https://a.test/data', false);
            opened = true;
            try { x.send(); } catch (e) { sendErr = `${e instanceof DOMException}:${e.name}`; }
            const ax = new XMLHttpRequest();
            ax.open('GET', 'https://a.test/data', true);
            `${opened}|${sendErr}|${ax.readyState}`
            "#
        ),
        "true|true:NetworkError|1"
    );
    assert_eq!(
        sync_calls.get(),
        0,
        "blocked sync XHR must not reach LoadSink::fetch_sync"
    );

    // Re-enabling `sync-xhr` lets `document.permissionsPolicy` reflect it AND
    // allows synchronous XHR to reach `LoadSink::fetch_sync`.
    let allow_sync = PermissionsPolicy::from_parts(
        url::Url::parse("https://a.test/").unwrap().origin(),
        PermissionsPolicyFeature::SyncXhr.bit(),
        Vec::new(),
    );
    page.engine.dom_mut().mutate(|cx| {
        let doc = cx.node_by_id(doc_id).expect("top document");
        cx.set_document_permissions_policy(doc, allow_sync);
    });
    assert_eq!(
        page.eval(
            r#"
            const ok = new XMLHttpRequest();
            ok.open('GET', 'https://a.test/data', false);
            ok.send();
            `${document.permissionsPolicy.allowedFeatures().join(',')}|${ok.status}:${ok.responseText}`
            "#
        ),
        "sync-xhr|200:ok"
    );
    assert_eq!(sync_calls.get(), 1);
}
