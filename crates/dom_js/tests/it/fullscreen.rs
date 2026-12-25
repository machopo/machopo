//! Fullscreen API end-to-end JS WebIDL tests (WHATWG Fullscreen):
//! IDL descriptors (`[LegacyLenientSetter]`, `[Unscopable]`, no legacy prefixed
//! aliases), `FullscreenOptions` validation, user activation consumption,
//! element namespace/dialog/popover preconditions, `Permissions-Policy` &
//! `<iframe allowfullscreen>`, popover hiding, nested stack & reordering,
//! same-element no-op, concurrent `exitFullscreen()`, disconnect/move/adopt,
//! Shadow DOM retargeting, composed event shape, and viewport scroll restore.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use dom::NodeId;
use dom_api::{FrameClient, FrameLayout, ScriptEngine};
use gfx::{ElementBox, PointF, RectF, SizeF, Viewport};
use protocol::permissions_policy::WireContainerPolicy;
use site::permissions_policy::{PermissionsPolicy, parse_header_value};

use crate::history::Page;

fn run_tasks(page: &mut Page) {
    while page.engine.run_due_tasks() {}
}

fn activate(page: &mut Page) {
    let doc_id = page.engine.documents_in_tree_order()[0];
    page.engine.dom_mut().mutate(|cx| {
        let doc = cx.node_by_id(doc_id).expect("top document");
        let win = cx.window_of(doc).expect("top window");
        cx.notify_activation(win);
    });
}

fn activate_document(page: &mut Page, doc_id: NodeId) {
    page.engine.dom_mut().mutate(|cx| {
        let doc = cx.node_by_id(doc_id).expect("document");
        let win = cx.window_of(doc).expect("window");
        cx.notify_activation(win);
    });
}

#[test]
fn idl_descriptors_lenient_setters_unscopables_and_no_legacy_aliases() {
    let mut page = Page::new("https://a.test/");
    let res = page.eval(
        r#"
        'use strict';
        const dEnabled = Object.getOwnPropertyDescriptor(Document.prototype, 'fullscreenEnabled');
        const dFull = Object.getOwnPropertyDescriptor(Document.prototype, 'fullscreen');
        const dEl = Object.getOwnPropertyDescriptor(Document.prototype, 'fullscreenElement');
        const sEl = Object.getOwnPropertyDescriptor(ShadowRoot.prototype, 'fullscreenElement');

        // `[LegacyLenientSetter]`: setter exists, length 1, name `set <prop>`,
        // throws TypeError on wrong receiver, no-op in strict mode on valid receiver.
        const wrongThisThrows = [dEnabled, dFull, dEl, sEl].every(d => {
            try { d.set.call({}); return false; } catch (e) { return e instanceof TypeError; }
        });
        document.fullscreenEnabled = false;
        document.fullscreen = true;
        document.fullscreenElement = document.body;
        const host = document.createElement('div');
        const sr = host.attachShadow({ mode: 'open' });
        sr.fullscreenElement = document.body;

        // `@@unscopables` on Document.prototype & Element.prototype.
        const docUnscopDesc = Object.getOwnPropertyDescriptor(Document.prototype, Symbol.unscopables);
        const docUnscop = docUnscopDesc.value;
        const docUnscopKeys = Object.keys(docUnscop).sort().join(',');
        const elUnscop = Element.prototype[Symbol.unscopables];

        // Event handler IDL attributes exist on Document & Element, NOT Window,
        // and are NOT reflected as HTML content attributes.
        const div = document.createElement('div');
        div.setAttribute('onfullscreenchange', 'window.__bad = 1');
        const noContentAttr = div.onfullscreenchange === null;

        // No historical prefixed aliases or `window.fullScreen`.
        const prefixes = ['webkit', 'moz', 'ms'];
        const names = [
            'onwebkitfullscreenchange', 'onwebkitfullscreenerror',
            'webkitFullscreenElement', 'webkitFullscreenEnabled',
            'webkitIsFullScreen', 'webkitRequestFullscreen',
            'webkitExitFullscreen',
        ];
        let anyPrefixed = 'fullScreen' in window;
        for (const n of names) {
            for (const p of prefixes) {
                const alias = n.replace('webkit', p);
                if (alias in document || alias in div) anyPrefixed = true;
            }
        }

        [
            typeof dEnabled.get, typeof dEnabled.set, dEnabled.set.length, dEnabled.set.name,
            typeof dFull.get, typeof dFull.set, dFull.set.length, dFull.set.name,
            typeof dEl.get, typeof dEl.set, dEl.set.length, dEl.set.name,
            typeof sEl.get, typeof sEl.set, sEl.set.length, sEl.set.name,
            wrongThisThrows,
            document.fullscreenEnabled,
            document.fullscreen,
            document.fullscreenElement === null,
            sr.fullscreenElement === null,
            Object.getPrototypeOf(docUnscop) === null,
            docUnscopDesc.writable, docUnscopDesc.enumerable, docUnscopDesc.configurable,
            docUnscop.fullscreen,
            docUnscopKeys,
            elUnscop.before && elUnscop.after && elUnscop.remove && elUnscop.slot,
            'onfullscreenchange' in Document.prototype,
            'onfullscreenerror' in Document.prototype,
            'onfullscreenchange' in Element.prototype,
            'onfullscreenerror' in Element.prototype,
            'onfullscreenchange' in window,
            'onfullscreenerror' in window,
            noContentAttr,
            anyPrefixed,
        ].join('|');
        "#,
    );
    assert_eq!(
        res,
        [
            "function",
            "function",
            "1",
            "set fullscreenEnabled",
            "function",
            "function",
            "1",
            "set fullscreen",
            "function",
            "function",
            "1",
            "set fullscreenElement",
            "function",
            "function",
            "1",
            "set fullscreenElement",
            "true",
            "true",
            "false",
            "true",
            "true",
            "true",
            "false",
            "false",
            "true",
            "true",
            "append,fullscreen,prepend,replaceChildren",
            "true",
            "true",
            "true",
            "true",
            "true",
            "false",
            "false",
            "true",
            "false",
        ]
        .join("|")
    );
}

#[test]
fn request_and_exit_async_activation_consumption_and_event_shape() {
    let mut page = Page::new("https://a.test/");
    page.eval(
        r#"
        globalThis.log = [];
        const target = document.createElement('div');
        target.id = 'target';
        document.body.appendChild(target);
        globalThis.target = target;
        document.onfullscreenchange = (e) => {
            log.push(`change:${e.target.id || '#doc'}:${e.bubbles}:${e.composed}:${e.isTrusted}:${document.fullscreenElement === target}:${document.fullscreen}`);
        };
        document.onfullscreenerror = (e) => {
            log.push(`error:${e.target.id || '#doc'}:${e.bubbles}:${e.composed}`);
        };
        0;
        "#,
    );

    // Without user activation: rejects with TypeError, promise.catch runs
    // before `onfullscreenerror`, and error event bubbles+composed.
    page.eval(
        r#"
        globalThis.p0 = target.requestFullscreen();
        globalThis.p0.catch((e) => log.push(`catch0:${e.name}`));
        0;
        "#,
    );
    run_tasks(&mut page);
    assert_eq!(
        page.eval("log.join('|')"),
        "catch0:TypeError|error:target:true:true"
    );

    // With user activation: activation consumed synchronously, fullscreenElement
    // still null synchronously, second immediate call rejects without activation.
    activate(&mut page);
    let sync_state = page.eval(
        r#"
        log.length = 0;
        const beforeActive = navigator.userActivation.isActive;
        const p1 = target.requestFullscreen({ navigationUI: 'hide' });
        const afterActive = navigator.userActivation.isActive;
        const syncEl = document.fullscreenElement;
        const p2 = target.requestFullscreen();
        p1.then(() => log.push(`ok1:${document.fullscreenElement === target}`));
        p2.catch((e) => log.push(`catch2:${e.name}`));
        [beforeActive, afterActive, p1 instanceof Promise, syncEl === null].join('|');
        "#,
    );
    assert_eq!(sync_state, "true|false|true|true");
    run_tasks(&mut page);
    assert_eq!(
        page.eval("log.join('|')"),
        "catch2:TypeError|error:target:true:true|change:target:true:true:true:true:true|ok1:true"
    );
    assert_eq!(
        page.eval("[target.matches(':fullscreen'), target.matches(':modal')].join(',')"),
        "true,true"
    );

    // Exit fullscreen asynchronously; calling twice concurrently resolves BOTH
    // promises and fires only ONE `fullscreenchange` (and zero `fullscreenerror`).
    let exit_sync = page.eval(
        r#"
        log.length = 0;
        const e1 = document.exitFullscreen();
        const stillEl = document.fullscreenElement === target;
        const e2 = document.exitFullscreen();
        e1.then(() => log.push('exit1:ok'));
        e2.then(() => log.push('exit2:ok'));
        [e1 instanceof Promise, stillEl].join('|');
        "#,
    );
    assert_eq!(exit_sync, "true|true");
    run_tasks(&mut page);
    assert_eq!(
        page.eval("log.join('|')"),
        "change:target:true:true:true:false:false|exit1:ok|exit2:ok"
    );
    assert_eq!(
        page.eval("[target.matches(':fullscreen'), target.matches(':modal'), document.fullscreen].join(',')"),
        "false,false,false"
    );

    // Calling exitFullscreen() when not fullscreen rejects with TypeError (no fullscreenerror).
    page.eval(
        r#"
        log.length = 0;
        document.exitFullscreen().catch((e) => log.push(`exitErr:${e.name}`));
        0;
        "#,
    );
    run_tasks(&mut page);
    assert_eq!(page.eval("log.join('|')"), "exitErr:TypeError");
}

#[test]
fn options_validation_and_element_eligibility_preconditions() {
    let mut page = Page::new("https://a.test/");
    page.eval(
        r#"
        globalThis.errors = 0;
        document.addEventListener('fullscreenerror', () => { errors++; });
        0;
        "#,
    );

    // Invalid `navigationUI` and non-dictionary arguments reject with TypeError
    // and fire NO `fullscreenerror` and do NOT consume user activation.
    activate(&mut page);
    page.eval(
        r#"
        globalThis.res = [];
        Promise.all([
            document.body.requestFullscreen({ navigationUI: 'invalid' }).catch(e => res.push('enum:' + e.name)),
            document.body.requestFullscreen('foo').catch(e => res.push('str:' + e.name)),
            document.body.requestFullscreen(123).catch(e => res.push('num:' + e.name)),
        ]);
        globalThis.stillActive = navigator.userActivation.isActive;
        0;
        "#,
    );
    run_tasks(&mut page);
    assert_eq!(
        page.eval("[stillActive, errors, res.join(',')].join('|')"),
        "true|0|enum:TypeError,str:TypeError,num:TypeError"
    );

    // Valid navigationUI values (`auto`, `show`, `hide`).
    for nav in ["auto", "show", "hide"] {
        activate(&mut page);
        page.eval(&format!(
            "document.body.requestFullscreen({{ navigationUI: '{nav}' }}); 0"
        ));
        run_tasks(&mut page);
        assert_eq!(
            page.eval("document.fullscreenElement === document.body"),
            "true"
        );
        page.eval("document.exitFullscreen(); 0");
        run_tasks(&mut page);
    }

    // Disallowed elements (`<dialog>`, `<svg><rect>`, `<math><mi>`, unknown NS,
    // disconnected `<div>`) reject with TypeError, fire `fullscreenerror`, and
    // do NOT consume user activation.
    page.eval(
        r#"
        const dlg = document.createElement('dialog');
        const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
        const rect = document.createElementNS('http://www.w3.org/2000/svg', 'rect');
        svg.appendChild(rect);
        const math = document.createElementNS('http://www.w3.org/1998/Math/MathML', 'math');
        const mi = document.createElementNS('http://www.w3.org/1998/Math/MathML', 'mi');
        math.appendChild(mi);
        const customNs = document.createElementNS('https://example.invalid/ns', 'div');
        const detached = document.createElement('div');
        document.body.append(dlg, svg, math, customNs);
        globalThis.els = { dlg, svg, rect, math, mi, customNs, detached };
        0;
        "#,
    );

    for bad in ["dlg", "rect", "mi", "customNs", "detached"] {
        activate(&mut page);
        page.eval(&format!(
            r#"
            errors = 0;
            globalThis.badErr = '';
            els.{bad}.requestFullscreen().catch(e => {{ badErr = e.name; }});
            globalThis.actAfter = navigator.userActivation.isActive;
            0;
            "#
        ));
        run_tasks(&mut page);
        assert_eq!(
            page.eval("[badErr, errors, actAfter, document.fullscreenElement === null].join('|')"),
            "TypeError|1|true|true",
            "expected {bad} to fail precondition without consuming activation"
        );
    }

    // Allowed non-HTML roots: `<svg>` and `<math>`.
    for good in ["svg", "math"] {
        activate(&mut page);
        page.eval(&format!("els.{good}.requestFullscreen(); 0"));
        run_tasks(&mut page);
        assert_eq!(
            page.eval(&format!("document.fullscreenElement === els.{good}")),
            "true",
            "expected {good} to enter fullscreen"
        );
        page.eval("document.exitFullscreen(); 0");
        run_tasks(&mut page);
    }

    // Inactive document (`new Document()`): `fullscreenEnabled` is false,
    // `requestFullscreen()` & `exitFullscreen()` reject with TypeError and fire
    // NO `fullscreenerror`.
    page.eval(
        r#"
        const inactive = new Document();
        const root = inactive.createElementNS('http://www.w3.org/1999/xhtml', 'div');
        inactive.appendChild(root);
        globalThis.inactiveErrs = 0;
        inactive.onfullscreenerror = () => { inactiveErrs++; };
        globalThis.inactiveOut = [];
        root.requestFullscreen().catch(e => inactiveOut.push('req:' + e.name));
        inactive.exitFullscreen().catch(e => inactiveOut.push('exit:' + e.name));
        globalThis.inactiveEnabled = inactive.fullscreenEnabled;
        0;
        "#,
    );
    run_tasks(&mut page);
    assert_eq!(
        page.eval("[inactiveEnabled, inactiveErrs, inactiveOut.join(',')].join('|')"),
        "false|0|req:TypeError,exit:TypeError"
    );
}

#[test]
fn nested_stack_reordering_same_element_noop_and_popover_interaction() {
    let mut page = Page::new("https://a.test/");
    page.eval(
        r#"
        const outer = document.createElement('div');
        const inner = document.createElement('div');
        const autoPop = document.createElement('div');
        autoPop.setAttribute('popover', 'auto');
        const manualPop = document.createElement('div');
        manualPop.setAttribute('popover', 'manual');
        outer.appendChild(inner);
        document.body.append(outer, autoPop, manualPop);
        globalThis.outer = outer;
        globalThis.inner = inner;
        globalThis.autoPop = autoPop;
        globalThis.manualPop = manualPop;
        globalThis.changes = 0;
        document.addEventListener('fullscreenchange', () => { changes++; });
        0;
        "#,
    );

    // Open both popovers; requesting fullscreen on a showing popover rejects
    // synchronously without consuming user activation.
    page.eval("autoPop.showPopover(); manualPop.showPopover(); 0");
    activate(&mut page);
    page.eval(
        r#"
        globalThis.popReqErr = '';
        autoPop.requestFullscreen().catch(e => { popReqErr = e.name; });
        globalThis.popActAfter = navigator.userActivation.isActive;
        0;
        "#,
    );
    run_tasks(&mut page);
    assert_eq!(
        page.eval("[popReqErr, popActAfter].join('|')"),
        "TypeError|true"
    );

    // Showing a popover synchronously *after* `requestFullscreen()` (before
    // async completion) also fails the async re-check.
    page.eval("autoPop.hidePopover(); 0");
    activate(&mut page);
    page.eval(
        r#"
        globalThis.asyncPopErr = '';
        autoPop.requestFullscreen().catch(e => { asyncPopErr = e.name; });
        autoPop.showPopover();
        0;
        "#,
    );
    run_tasks(&mut page);
    assert_eq!(
        page.eval("[asyncPopErr, document.fullscreenElement === null, autoPop.matches(':popover-open')].join('|')"),
        "TypeError|true|true"
    );

    // Entering fullscreen on `outer` hides `autoPop` but keeps `manualPop` open.
    activate(&mut page);
    page.eval("outer.requestFullscreen(); 0");
    run_tasks(&mut page);
    assert_eq!(
        page.eval("[document.fullscreenElement === outer, autoPop.matches(':popover-open'), manualPop.matches(':popover-open'), changes].join('|')"),
        "true|false|true|1"
    );

    // Calling `showPopover()` / `togglePopover()` on a fullscreen element throws InvalidStateError.
    assert_eq!(
        page.eval(
            r#"
            outer.setAttribute('popover', 'manual');
            const e1 = (() => { try { outer.showPopover(); return 'ok'; } catch (e) { return e.name; } })();
            const e2 = (() => { try { outer.togglePopover(); return 'ok'; } catch (e) { return e.name; } })();
            e1 + '|' + e2;
            "#
        ),
        "InvalidStateError|InvalidStateError"
    );

    // Same-element re-request resolves silently with NO `fullscreenchange`.
    activate(&mut page);
    page.eval(
        "globalThis.sameOk = false; outer.requestFullscreen().then(() => { sameOk = true; }); 0",
    );
    run_tasks(&mut page);
    assert_eq!(page.eval("[sameOk, changes].join('|')"), "true|1");

    // Nested enter `inner`: both match `:fullscreen`, `inner` is topmost.
    activate(&mut page);
    page.eval("inner.requestFullscreen(); 0");
    run_tasks(&mut page);
    assert_eq!(
        page.eval("[document.fullscreenElement === inner, outer.matches(':fullscreen'), inner.matches(':fullscreen'), changes].join('|')"),
        "true|true|true|2"
    );

    // Reordering: re-requesting `outer` moves `outer` above `inner`.
    activate(&mut page);
    page.eval("outer.requestFullscreen(); 0");
    run_tasks(&mut page);
    assert_eq!(
        page.eval("[document.fullscreenElement === outer, changes].join('|')"),
        "true|3"
    );

    // Exit once pops `outer` -> `inner` becomes topmost; exit twice -> `null`.
    page.eval("document.exitFullscreen(); 0");
    run_tasks(&mut page);
    assert_eq!(
        page.eval("[document.fullscreenElement === inner, outer.matches(':fullscreen'), inner.matches(':fullscreen'), changes].join('|')"),
        "true|false|true|4"
    );
    page.eval("document.exitFullscreen(); 0");
    run_tasks(&mut page);
    assert_eq!(
        page.eval(
            "[document.fullscreenElement === null, inner.matches(':fullscreen'), changes].join('|')"
        ),
        "true|false|5"
    );

    // A hidden popover CAN enter fullscreen.
    activate(&mut page);
    page.eval("autoPop.requestFullscreen(); 0");
    run_tasks(&mut page);
    assert_eq!(page.eval("document.fullscreenElement === autoPop"), "true");
}

#[test]
fn remove_move_adopt_and_shadow_dom_retargeting() {
    let mut page = Page::new("https://a.test/");
    page.eval(
        r#"
        const target = document.createElement('div');
        const moveTo = document.createElement('div');
        document.body.append(target, moveTo);
        globalThis.target = target;
        globalThis.moveTo = moveTo;
        globalThis.events = [];
        document.addEventListener('fullscreenchange', e => events.push(`chg:${e.target === document ? 'doc' : e.target.id || 'el'}:${e.bubbles}:${e.composed}`));
        document.addEventListener('fullscreenerror', e => events.push(`err:${e.target === document ? 'doc' : e.target.id || 'el'}`));
        0;
        "#,
    );

    // 1. `requestFullscreen()` + synchronous `remove()` -> rejects + fullscreenerror on document.
    activate(&mut page);
    page.eval(
        r#"
        globalThis.remErr = '';
        target.requestFullscreen().catch(e => { remErr = e.name; });
        target.remove();
        0;
        "#,
    );
    run_tasks(&mut page);
    assert_eq!(
        page.eval("[remErr, document.fullscreenElement === null, events.join('|')].join('::')"),
        "TypeError::true::err:doc"
    );

    // 2. `requestFullscreen()` + synchronous move within same document -> succeeds!
    page.eval("events.length = 0; target.id = 'moved'; document.body.appendChild(target); 0");
    activate(&mut page);
    page.eval("target.requestFullscreen(); moveTo.appendChild(target); 0");
    run_tasks(&mut page);
    assert_eq!(
        page.eval("[document.fullscreenElement === target, target.parentNode === moveTo, events.join('|')].join('::')"),
        "true::true::chg:moved:true:true"
    );

    // 3. Removing an already-fullscreen element clears fullscreenElement and
    // fires `fullscreenchange` with target falling back to `document`.
    page.eval("events.length = 0; target.remove(); 0");
    assert_eq!(page.eval("document.fullscreenElement === null"), "true");
    run_tasks(&mut page);
    assert_eq!(page.eval("events.join('|')"), "chg:doc:true:true");

    // 4. `requestFullscreen()` + synchronous adopt into another document -> rejects
    // + `fullscreenerror` on original document (not iframe).
    page.eval(
        r#"
        events.length = 0;
        const iframe = document.createElement('iframe');
        iframe.allowFullscreen = true;
        document.body.appendChild(iframe);
        const iframeDoc = iframe.contentDocument;
        globalThis.iframeErrs = 0;
        iframeDoc.onfullscreenerror = () => { iframeErrs++; };
        document.body.appendChild(target);
        globalThis.adoptErr = '';
        0;
        "#,
    );
    activate(&mut page);
    page.eval(
        r#"
        target.requestFullscreen().catch(e => { adoptErr = e.name; });
        document.querySelector('iframe').contentDocument.body.appendChild(target);
        0;
        "#,
    );
    run_tasks(&mut page);
    assert_eq!(
        page.eval("[adoptErr, iframeErrs, document.fullscreenElement === null, events.join('|')].join('::')"),
        "TypeError::0::true::err:doc"
    );

    // 5. Shadow DOM retargeting across nested shadow roots, sibling shadow root,
    // and disconnected shadow host.
    page.eval(
        r#"
        const host = document.createElement('div');
        host.id = 'host';
        const sr1 = host.attachShadow({ mode: 'open' });
        const outer = document.createElement('div');
        outer.id = 'outer';
        sr1.appendChild(outer);
        const sr2 = outer.attachShadow({ mode: 'open' });
        const inner = document.createElement('div');
        inner.id = 'inner';
        sr2.appendChild(inner);

        const otherHost = document.createElement('div');
        const otherSr = otherHost.attachShadow({ mode: 'open' });
        const detachedHost = document.createElement('div');
        const detachedSr = detachedHost.attachShadow({ mode: 'open' });
        document.body.append(host, otherHost);
        globalThis.shadow = { host, sr1, outer, sr2, inner, otherSr, detachedSr };
        events.length = 0;
        0;
        "#,
    );
    activate(&mut page);
    page.eval("shadow.outer.requestFullscreen(); 0");
    run_tasks(&mut page);
    assert_eq!(
        page.eval(
            r#"[
                document.fullscreenElement === shadow.host,
                shadow.sr1.fullscreenElement === shadow.outer,
                shadow.sr2.fullscreenElement === null,
                shadow.otherSr.fullscreenElement === null,
                shadow.detachedSr.fullscreenElement === null,
                events.join('|'),
            ].join('::')"#
        ),
        "true::true::true::true::true::chg:host:true:true"
    );

    activate(&mut page);
    page.eval("shadow.inner.requestFullscreen(); 0");
    run_tasks(&mut page);
    assert_eq!(
        page.eval(
            r#"[
                document.fullscreenElement === shadow.host,
                shadow.sr1.fullscreenElement === shadow.outer,
                shadow.sr2.fullscreenElement === shadow.inner,
                shadow.otherSr.fullscreenElement === null,
            ].join('::')"#
        ),
        "true::true::true::true"
    );

    page.eval("document.exitFullscreen(); 0");
    run_tasks(&mut page);
    assert_eq!(
        page.eval(
            r#"[
                document.fullscreenElement === shadow.host,
                shadow.sr1.fullscreenElement === shadow.outer,
                shadow.sr2.fullscreenElement === null,
            ].join('::')"#
        ),
        "true::true::true"
    );
}

#[test]
fn permissions_policy_and_iframe_allowfullscreen_reflection_and_precedence() {
    let mut page = Page::new("https://a.test/");
    // Reflect `allowFullscreen` boolean attribute on `HTMLIFrameElement`, and
    // verify `allow="fullscreen 'none'"` overrides `allowfullscreen` in
    // `iframe.permissionsPolicy` (W3C Permissions Policy §7.3).
    let res = page.eval(
        r#"
        const f = document.createElement('iframe');
        document.body.appendChild(f);
        f.src = 'https://b.test/frame.html';
        const initial = [f.allowFullscreen, f.hasAttribute('allowfullscreen'), f.permissionsPolicy.allowsFeature('fullscreen', 'https://b.test')].join(',');

        f.allowFullscreen = true;
        const withAttr = [f.allowFullscreen, f.getAttribute('allowfullscreen'), f.permissionsPolicy.allowsFeature('fullscreen', 'https://b.test')].join(',');

        // Explicit `allow` declaring `fullscreen` takes precedence over `allowfullscreen`.
        f.allow = "fullscreen 'none'";
        const allowWins = [f.allowFullscreen, f.permissionsPolicy.allowsFeature('fullscreen', 'https://b.test')].join(',');

        f.allow = "geolocation 'self'";
        const unrelatedAllow = f.permissionsPolicy.allowsFeature('fullscreen', 'https://b.test');

        f.allowFullscreen = false;
        const removed = [f.allowFullscreen, f.hasAttribute('allowfullscreen'), f.permissionsPolicy.allowsFeature('fullscreen', 'https://b.test')].join(',');

        [initial, withAttr, allowWins, unrelatedAllow, removed].join('|');
        "#,
    );
    assert_eq!(
        res,
        "false,false,false|true,,true|true,false|true|false,false,false"
    );

    // Document with `Permissions-Policy: fullscreen=()` reports
    // `fullscreenEnabled === false` and rejects `requestFullscreen()`.
    let origin_a = url::Url::parse("https://a.test/").unwrap().origin();
    let header = parse_header_value("fullscreen=()", &origin_a);
    let policy = PermissionsPolicy::create_from_parent(None, &[], header, origin_a);
    let doc_id = page.engine.documents_in_tree_order()[0];
    page.engine.dom_mut().mutate(|cx| {
        let doc = cx.node_by_id(doc_id).expect("top document");
        cx.set_document_permissions_policy(doc, policy);
    });
    activate_document(&mut page, doc_id);
    page.eval(
        r#"
        globalThis.polErr = '';
        globalThis.polEvents = 0;
        document.onfullscreenerror = () => { polEvents++; };
        document.body.requestFullscreen().catch(e => { polErr = e.name; });
        0;
        "#,
    );
    run_tasks(&mut page);
    assert_eq!(
        page.eval("[document.fullscreenEnabled, polErr, polEvents, document.fullscreenElement === null].join('|')"),
        "false|TypeError|1|true"
    );
}

#[derive(Default)]
struct FullscreenPolicyClient {
    events: Rc<RefCell<Vec<String>>>,
}

impl FrameClient for FullscreenPolicyClient {
    fn child_frame_created(&mut self, made: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {
        self.events.borrow_mut().push(format!(
            "create:decls={}",
            made.container_policy.declarations.len()
        ));
    }

    fn frame_policy_changed(
        &mut self,
        _: dom_api::FrameToken,
        _: dom_api::SandboxFlags,
        container_policy: WireContainerPolicy,
    ) {
        self.events.borrow_mut().push(format!(
            "policy:decls={}",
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
        _: &dom_api::ChildNavigationAsked<'_>,
        _: &dom::Dom,
    ) -> Option<u64> {
        None
    }
}

#[test]
fn allowfullscreen_emits_frame_policy_change_without_duplicating_explicit_allow() {
    let mut page = Page::new("https://a.test/");
    let client = FullscreenPolicyClient::default();
    let events = client.events.clone();
    page.engine.set_frame_client(Box::new(client));

    // Toggling `allowfullscreen` on a connected iframe emits DidChangeFramePolicy.
    page.eval(
        r#"
        const f = document.createElement('iframe');
        document.body.appendChild(f);
        f.allowFullscreen = true;
        f.allowFullscreen = false;
        0;
        "#,
    );
    assert_eq!(
        *events.borrow(),
        vec!["create:decls=0", "policy:decls=1", "policy:decls=0"]
    );
    events.borrow_mut().clear();

    // When `allow="fullscreen 'none'"` already declares `fullscreen`, toggling
    // `allowfullscreen` must NOT push a duplicate declaration or emit a policy IPC.
    page.eval(
        r#"
        const f2 = document.createElement('iframe');
        f2.allow = "fullscreen 'none'";
        document.body.appendChild(f2);
        f2.allowFullscreen = true;
        f2.allowFullscreen = false;
        0;
        "#,
    );
    assert_eq!(*events.borrow(), vec!["create:decls=1"]);
}

struct ScrollCaptureLayout {
    document: NodeId,
    viewport_size: Rc<Cell<SizeF>>,
    viewport_scroll: Rc<RefCell<PointF>>,
    scroll_calls: Rc<RefCell<Vec<(NodeId, NodeId, PointF)>>>,
}

impl FrameLayout for ScrollCaptureLayout {
    fn shows(&mut self, document: NodeId) -> bool {
        document == self.document
    }

    fn update_style_and_layout(&mut self, _: &dom::Cx<'_, '_>) {}

    fn element_box(&self, _: NodeId) -> Option<ElementBox> {
        None
    }

    fn client_rects(&self, _: NodeId) -> Vec<RectF> {
        Vec::new()
    }

    fn viewport(&self) -> Viewport {
        Viewport {
            size: self.viewport_size.get(),
            device_scale_factor: 1.0,
            scroll: *self.viewport_scroll.borrow(),
            content_size: SizeF::new(800.0, 2400.0),
        }
    }

    fn window_screen_rect(&self) -> Option<RectF> {
        None
    }

    fn computed_style<'gc>(
        &self,
        _: &dom::Cx<'_, 'gc>,
        _: dom::NodeRef<'gc>,
    ) -> Option<std::sync::Arc<computed_style::ComputedStyle>> {
        None
    }

    fn element_at(&mut self, _: PointF) -> Option<NodeId> {
        None
    }

    fn elements_at(&mut self, _: PointF) -> Vec<NodeId> {
        Vec::new()
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn scroll_to(&mut self, document: NodeId, scroller: NodeId, offset: PointF) {
        self.scroll_calls
            .borrow_mut()
            .push((document, scroller, offset));
        *self.viewport_scroll.borrow_mut() = offset;
    }
}

#[test]
fn viewport_scroll_saved_on_first_enter_and_restored_on_final_exit() {
    let mut page = Page::new("https://a.test/");
    let doc_id = page.engine.documents_in_tree_order()[0];
    let viewport_scroll = Rc::new(RefCell::new(PointF::new(15.0, 420.0)));
    let scroll_calls = Rc::new(RefCell::new(Vec::new()));
    page.engine.set_layout(Box::new(ScrollCaptureLayout {
        document: doc_id,
        viewport_size: Rc::new(Cell::new(SizeF::new(800.0, 600.0))),
        viewport_scroll: viewport_scroll.clone(),
        scroll_calls: scroll_calls.clone(),
    }));

    page.eval(
        r#"
        const a = document.createElement('div');
        const b = document.createElement('div');
        document.body.append(a, b);
        globalThis.a = a;
        globalThis.b = b;
        0;
        "#,
    );

    // First enter saves (15, 420).
    activate(&mut page);
    page.eval("a.requestFullscreen(); 0");
    run_tasks(&mut page);
    assert!(scroll_calls.borrow().is_empty());

    // Simulate viewport scrolling to (0, 0) while fullscreen, then nested enter `b`.
    *viewport_scroll.borrow_mut() = PointF::new(0.0, 0.0);
    activate(&mut page);
    page.eval("b.requestFullscreen(); 0");
    run_tasks(&mut page);

    // Exiting `b` (still has `a` fullscreen) must NOT restore scroll yet.
    page.eval("document.exitFullscreen(); 0");
    run_tasks(&mut page);
    assert!(scroll_calls.borrow().is_empty());

    // Exiting `a` (final exit) restores saved (15, 420)!
    page.eval("document.exitFullscreen(); 0");
    run_tasks(&mut page);
    let calls = scroll_calls.borrow();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0], (doc_id, doc_id, PointF::new(15.0, 420.0)));
    drop(calls);

    // Disconnecting the sole fullscreen element also restores saved scroll.
    scroll_calls.borrow_mut().clear();
    *viewport_scroll.borrow_mut() = PointF::new(5.0, 310.0);
    activate(&mut page);
    page.eval("a.requestFullscreen(); 0");
    run_tasks(&mut page);
    *viewport_scroll.borrow_mut() = PointF::new(0.0, 0.0);
    page.eval("a.remove(); 0");
    run_tasks(&mut page);
    let calls = scroll_calls.borrow();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0], (doc_id, doc_id, PointF::new(5.0, 310.0)));
}

/// The window comes back to its size after the element has left fullscreen:
/// till then the page is laid out for the screen, where the offset it had is
/// another place, even one that can be scrolled to.
#[test]
fn a_viewport_is_scrolled_back_once_it_has_its_size_again() {
    let mut page = Page::new("https://a.test/");
    let doc_id = page.engine.documents_in_tree_order()[0];
    let top = page.engine.top_frame();
    let normal = SizeF::new(800.0, 600.0);
    let viewport_size = Rc::new(Cell::new(normal));
    let viewport_scroll = Rc::new(RefCell::new(PointF::new(0.0, 420.0)));
    let scroll_calls = Rc::new(RefCell::new(Vec::new()));
    page.engine.set_layout(Box::new(ScrollCaptureLayout {
        document: doc_id,
        viewport_size: viewport_size.clone(),
        viewport_scroll: viewport_scroll.clone(),
        scroll_calls: scroll_calls.clone(),
    }));
    let resize = |page: &mut Page, size: SizeF| {
        viewport_size.set(size);
        page.engine.react_to_environment_changes(top);
    };
    page.eval("globalThis.a = document.body.appendChild(document.createElement('div')); 0");

    activate(&mut page);
    page.eval("a.requestFullscreen(); 0");
    run_tasks(&mut page);
    resize(&mut page, SizeF::new(1400.0, 900.0));
    // Scroll anchoring's, as the lines got longer.
    *viewport_scroll.borrow_mut() = PointF::new(0.0, 300.0);

    page.eval("document.exitFullscreen(); 0");
    run_tasks(&mut page);
    // The browser's own controls come back before the window does, and a
    // window can come back in steps.
    for (width, height) in [(1400.0, 850.0), (800.0, 850.0), (1400.0, 600.0)] {
        resize(&mut page, SizeF::new(width, height));
        assert_eq!(*scroll_calls.borrow(), [], "{width}x{height}");
    }

    resize(&mut page, normal);
    let back = (doc_id, doc_id, PointF::new(0.0, 420.0));
    assert_eq!(*scroll_calls.borrow(), [back]);

    // Once: the user may have scrolled since.
    resize(&mut page, SizeF::new(700.0, 600.0));
    resize(&mut page, normal);
    assert_eq!(*scroll_calls.borrow(), [back]);
}

#[test]
fn removing_topmost_vs_non_topmost_fullscreen_element_and_direct_iframe_flag() {
    let mut page = Page::new("https://a.test/");
    page.eval(
        r#"
        globalThis.events = [];
        const a = document.createElement('div');
        a.id = 'a';
        const b = document.createElement('div');
        b.id = 'b';
        document.body.append(a, b);
        globalThis.a = a;
        globalThis.b = b;
        document.addEventListener('fullscreenchange', (e) => {
            events.push(e.target === document ? 'doc' : e.target.id);
        });
        0;
        "#,
    );

    // Stack `a` (bottom) then `b` (top).
    activate(&mut page);
    page.eval("a.requestFullscreen(); 0");
    run_tasks(&mut page);
    activate(&mut page);
    page.eval("b.requestFullscreen(); 0");
    run_tasks(&mut page);
    assert_eq!(page.eval("events.join(',')"), "a,b");

    // Removing non-topmost `a` silently unfullscreens `a`, leaves `b` fullscreen,
    // and fires NO `fullscreenchange`.
    page.eval("events.length = 0; a.remove(); 0");
    run_tasks(&mut page);
    assert_eq!(
        page.eval(
            "[document.fullscreenElement === b, a.matches(':fullscreen'), events.length].join('|')"
        ),
        "true|false|0"
    );

    // Re-append `a` and stack `b` -> `a` (so `a` is now topmost while `b` remains).
    // Removing topmost `a` while `b` remains triggers full exit and fires ONE
    // `fullscreenchange` targeting `document`.
    page.eval("document.body.appendChild(a); 0");
    activate(&mut page);
    page.eval("a.requestFullscreen(); 0");
    run_tasks(&mut page);
    page.eval("events.length = 0; a.remove(); 0");
    run_tasks(&mut page);
    assert_eq!(
        page.eval("[document.fullscreenElement === null, b.matches(':fullscreen'), events.join(',')].join('|')"),
        "true|false|doc"
    );

    // Direct-fullscreen `<iframe>` flag: when an `<iframe>` was directly
    // fullscreened AND later also marked as an ancestor of a child fullscreen
    // element, clearing the ancestor role keeps the `<iframe>` fullscreen; an
    // ancestor-only `<iframe>` returns `false` so normal exit runs.
    let doc_id = page.engine.documents_in_tree_order()[0];
    page.eval(
        "globalThis.fr = document.createElement('iframe'); \
         globalThis.fr2 = document.createElement('iframe'); \
         document.body.append(fr, fr2); 0",
    );
    page.engine.dom_mut().mutate(|cx| {
        let doc = cx.node_by_id(doc_id).unwrap();
        let body = cx.last_child(cx.last_child(doc).unwrap()).unwrap();
        let fr2 = cx.last_child(body).unwrap();
        let fr = cx.previous_sibling(fr2).unwrap();
        cx.enter_fullscreen_element_with_role(doc, fr, false);
        cx.mark_fullscreen_role(fr, true);
        assert!(
            cx.clear_ancestor_fullscreen_if_direct(fr),
            "directly-fullscreened iframe must remain fullscreen when child exits"
        );
        assert_eq!(
            cx.fullscreen_element(doc).map(|n| cx.node_id(n)),
            Some(cx.node_id(fr))
        );
        // Second call: no longer marked as ancestor, returns false so normal exit runs.
        assert!(!cx.clear_ancestor_fullscreen_if_direct(fr));
        // Ancestor-only iframe (never directly fullscreened) must return false.
        cx.enter_fullscreen_element_with_role(doc, fr2, true);
        assert!(!cx.clear_ancestor_fullscreen_if_direct(fr2));
    });
}
