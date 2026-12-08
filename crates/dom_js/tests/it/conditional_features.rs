//! What a realm has by its cross-origin isolated capability, added as the
//! realm is made (V8's `--enable-sharedarraybuffer-per-context`, the
//! realm's conditional features installed): the `SharedArrayBuffer`
//! constructor with the capability alone, as Chrome has it.

use std::time::Instant;

use dom_api::EngineSettings;
use dom_api::ScriptEngine;

use crate::frames::{created, engine, log, run};

/// The page's window committed with the capability or not, its `log` and
/// body made.
pub(crate) fn page(isolated: bool) -> crate::TestEngine {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    engine
        .create_sandboxed_window(
            top,
            "https://example.test/a/",
            Instant::now(),
            dom_api::SandboxFlags::NONE,
            isolated,
            true,
            true,
            None,
        )
        .expect("a window");
    run(
        &mut engine,
        "var log = [];
         document.appendChild(document.createElement('html')).appendChild(document.createElement('body'));",
    );
    engine
}

/// A window committed with the capability has the constructor, not
/// enumerable (V8 adds it as it would by default); one without has none,
/// though a shared `WebAssembly.Memory`'s buffer is still one, as in
/// Chrome.
#[test]
fn a_window_has_shared_array_buffer_with_the_capability_alone() {
    for (isolated, expected) in [
        (true, "true / function / false / [object SharedArrayBuffer]"),
        (
            false,
            "false / undefined / false / [object SharedArrayBuffer]",
        ),
    ] {
        let mut engine = page(isolated);
        run(
            &mut engine,
            "log.push(self.crossOriginIsolated, typeof SharedArrayBuffer,
                      Object.keys(self).includes('SharedArrayBuffer'),
                      Object.prototype.toString.call(
                          new WebAssembly.Memory({initial: 1, maximum: 1, shared: true}).buffer));",
        );
        assert_eq!(log(&mut engine), expected, "{isolated}");
    }
}

/// An iframe's initial `about:blank` has its parent's capability, and what
/// it lets it have.
#[test]
fn an_initial_about_blank_has_its_parents() {
    for (isolated, expected) in [(true, "true / function"), (false, "false / undefined")] {
        let mut engine = page(isolated);
        run(
            &mut engine,
            "var w = document.body.appendChild(document.createElement('iframe')).contentWindow;
             log.push(w.crossOriginIsolated, typeof w.SharedArrayBuffer);",
        );
        assert_eq!(log(&mut engine), expected, "{isolated}");
    }
}

/// A document of its origin that takes an initial `about:blank`'s window
/// (its realm kept: what script set on it is there) with the capability,
/// where the `about:blank` had its creator's none, gets the constructor
/// then (a popup of a frame of the top-level document's origin under a
/// cross-origin one, which a document of the isolated top-level origin
/// takes).
#[test]
fn a_document_taking_an_initial_window_gains_with_its_capability() {
    let mut engine = engine();
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var w = f.contentWindow;
         w.kept = 1;
         log.push(w.crossOriginIsolated, typeof w.SharedArrayBuffer);",
    );
    let made = created(&mut engine, &[]);
    let [(child, _)] = made[..] else {
        panic!("{made:?}");
    };
    engine
        .create_sandboxed_window(
            child,
            "https://example.test/a/child.html",
            Instant::now(),
            dom_api::SandboxFlags::NONE,
            true,
            true,
            true,
            None,
        )
        .expect("its frame");
    run(
        &mut engine,
        "log.push(w.kept, w.crossOriginIsolated, typeof w.SharedArrayBuffer);",
    );
    assert_eq!(log(&mut engine), "false / undefined / 1 / true / function");
}

fn page_with_secure(url: &str, secure: bool) -> crate::TestEngine {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    engine
        .create_sandboxed_window(
            top,
            url,
            Instant::now(),
            dom_api::SandboxFlags::NONE,
            false,
            secure,
            true,
            None,
        )
        .expect("a window");
    run(
        &mut engine,
        "var log = [];
         document.appendChild(document.createElement('html')).appendChild(document.createElement('body'));",
    );
    engine
}

/// One V8 isolate hosting both a secure and an insecure realm simultaneously:
/// `[SecureContext]` interfaces and members are exposed strictly by each
/// context's flag (not by URL alone), installed lazily even when `navigator`
/// and `crypto` are touched before `window.Navigator` / `window.Crypto`, have
/// spec-matching WebIDL property descriptors, never leak to the insecure realm,
/// and stay gone once `delete`d even across boilerplate cache evictions.
#[test]
fn secure_context_isolation_lazy_install_descriptors_and_delete() {
    let mut engine = page_with_secure("https://example.test/a/", true);
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));",
    );
    let made = created(&mut engine, &[]);
    let [(child, _)] = made[..] else {
        panic!("{made:?}");
    };
    // Commit a cross-origin document first so the iframe leaves its inherited
    // initial `about:blank` window, then commit the same HTTPS origin with
    // `is_secure_context = false` in a fresh `v8::Context` of the same isolate
    // (as an `https://a -> http://b -> https://a` ancestor chain does).
    engine
        .create_sandboxed_window(
            child,
            "https://other.test/tmp",
            Instant::now(),
            dom_api::SandboxFlags::NONE,
            false,
            false,
            true,
            None,
        )
        .expect("cross-origin intermediate");
    engine
        .create_sandboxed_window(
            child,
            "https://example.test/b/",
            Instant::now(),
            dom_api::SandboxFlags::NONE,
            false,
            false,
            true,
            None,
        )
        .expect("insecure child");
    // Insecure child first (creates Crypto/Navigator boilerplates while insecure).
    run(
        &mut engine,
        "var iw = f.contentWindow;
         log.push(
             iw.isSecureContext,
             'WakeLock' in iw,
             'WakeLockSentinel' in iw,
             'GeolocationPosition' in iw,
             'GeolocationCoordinates' in iw,
             'wakeLock' in iw.navigator,
             'wakeLock' in iw.Navigator.prototype,
             'randomUUID' in iw.crypto,
             'randomUUID' in iw.Crypto.prototype,
             'geolocation' in iw.navigator,
             typeof iw.GeolocationPositionError
         );",
    );
    assert_eq!(
        log(&mut engine),
        "false / false / false / false / false / false / false / false / false / true / function"
    );
    // Secure parent touches `navigator.wakeLock` and `crypto.randomUUID()`
    // BEFORE reading `window.Navigator` or `window.Crypto`.
    run(
        &mut engine,
        "log = [];
         var uuid = crypto.randomUUID();
         var wl = navigator.wakeLock;
         var cp = Object.getPrototypeOf(crypto);
         var np = Object.getPrototypeOf(navigator);
         var rd = Object.getOwnPropertyDescriptor(cp, 'randomUUID');
         var wd = Object.getOwnPropertyDescriptor(np, 'wakeLock');
         var badRandom = false;
         try { rd.value.call({}); } catch (e) { badRandom = e.name === 'TypeError'; }
         var badWake = false;
         try { wd.get.call({}); } catch (e) { badWake = e.name === 'TypeError'; }
         // Delete BEFORE reading `window.Crypto` / `window.Navigator` for the
         // first time so the lazy `interface_object` callback runs afterward
         // and must observe the per-prototype private marker instead of
         // resurrecting the deleted properties.
         delete cp.randomUUID;
         delete np.wakeLock;
         log.push(
             self.isSecureContext,
             uuid.length,
             wl instanceof WakeLock,
             Object.keys(self).includes('WakeLock'),
             'WakeLockSentinel' in self,
             'GeolocationPosition' in self,
             'GeolocationCoordinates' in self,
             rd.writable && rd.enumerable && rd.configurable,
             rd.value.name,
             rd.value.length,
             badRandom,
             wd.set === undefined && wd.enumerable && wd.configurable,
             wd.get.name,
             wd.get.length,
             badWake,
             navigator instanceof Navigator,
             iw.navigator instanceof Navigator,
             'randomUUID' in Crypto.prototype,
             'randomUUID' in crypto,
             'wakeLock' in Navigator.prototype,
             'wakeLock' in navigator
         );",
    );
    assert_eq!(
        log(&mut engine),
        "true / 36 / true / false / true / true / true / true / randomUUID / 0 / true / true / get wakeLock / 0 / true / true / false / false / false / false / false"
    );
    // Insecure sibling in the same isolate remains clean.
    run(
        &mut engine,
        "log = [];
         log.push('wakeLock' in iw.navigator, 'randomUUID' in iw.crypto, 'WakeLock' in iw);",
    );
    assert_eq!(log(&mut engine), "false / false / false");
}

/// An initial `about:blank` inherits its parent's `isSecureContext` flag, and
/// when a same-origin navigation reuses that window while flipping
/// `is_secure_context` from `false` to `true`, already-held `navigator` and
/// `crypto` wrappers gain `[SecureContext]` members and missing `[SecureContext]`
/// globals are added without clobbering user-defined properties.
#[test]
fn initial_about_blank_inherits_and_reused_window_upgrades_secure_context() {
    for (secure, expected) in [(true, "true / function"), (false, "false / undefined")] {
        let mut engine = page_with_secure("https://example.test/a/", secure);
        run(
            &mut engine,
            "var w = document.body.appendChild(document.createElement('iframe')).contentWindow;
             log.push(w.isSecureContext, typeof w.WakeLock);",
        );
        assert_eq!(log(&mut engine), expected, "{secure}");
    }

    let mut engine = page_with_secure("https://example.test/a/", false);
    run(
        &mut engine,
        "var f = document.body.appendChild(document.createElement('iframe'));
         var w = f.contentWindow;
         w.kept = 7;
         var nav = w.navigator;
         var cry = w.crypto;
         w.GeolocationPosition = 'custom';
         log.push(w.isSecureContext, 'wakeLock' in nav, 'randomUUID' in cry, 'WakeLock' in w);",
    );
    let made = created(&mut engine, &[]);
    let [(child, _)] = made[..] else {
        panic!("{made:?}");
    };
    engine
        .create_sandboxed_window(
            child,
            "https://example.test/a/child.html",
            Instant::now(),
            dom_api::SandboxFlags::NONE,
            false,
            true,
            true,
            None,
        )
        .expect("reused window");
    run(
        &mut engine,
        "log.push(
             w.kept,
             w.isSecureContext,
             'wakeLock' in nav,
             nav.wakeLock instanceof w.WakeLock,
             cry.randomUUID().length,
             typeof w.WakeLockSentinel,
             typeof w.GeolocationCoordinates,
             w.GeolocationPosition
         );",
    );
    assert_eq!(
        log(&mut engine),
        "false / false / false / false / 7 / true / true / true / 36 / function / function / custom"
    );
}

/// `navigator.geolocation` stays exposed in non-secure contexts, but
/// `getCurrentPosition` and `watchPosition` asynchronously fail with
/// `PERMISSION_DENIED` and Blink's secure-origin message, ignoring `timeout: 0`
/// and page visibility while still honoring `clearWatch`.
#[test]
fn geolocation_in_insecure_context_fails_immediately_with_permission_denied() {
    let mut engine = page_with_secure("http://example.test/", false);
    run(
        &mut engine,
        "var g = navigator.geolocation;
         var fail = tag => e => log.push(tag + ':' + e.code + ':' + e.message);
         g.getCurrentPosition(() => log.push('ok'), fail('t0'), { timeout: 0 });
         var w1 = g.watchPosition(() => {}, fail('w1'));
         var w2 = g.watchPosition(() => {}, fail('w2'));
         g.clearWatch(w2);
         log.push('ids:' + w1 + ',' + w2);",
    );
    engine.set_page_visible(false);
    run(
        &mut engine,
        "g.getCurrentPosition(() => {}, fail('hidden'), { timeout: 0 });",
    );
    while engine.run_due_tasks() {}
    // Showing the page before an insecure hidden request's task runs must not
    // queue a permission task that later hijacks a follow-up request with
    // `"User denied Geolocation"`.
    engine.set_page_visible(false);
    run(
        &mut engine,
        "addEventListener('message', e => {
             if (e.data === 'after-show') g.getCurrentPosition(() => {}, fail('after'));
         });
         g.getCurrentPosition(() => {}, e => {
             fail('h2')(e);
             postMessage('after-show', '*');
         });",
    );
    engine.set_page_visible(true);
    while engine.run_due_tasks() {}
    let msg = "Only secure origins are allowed (see: https://goo.gl/Y0ZkNV).";
    assert_eq!(
        log(&mut engine),
        format!("ids:1,2 / t0:1:{msg} / w1:1:{msg} / hidden:1:{msg} / h2:1:{msg} / after:1:{msg}")
    );
}
