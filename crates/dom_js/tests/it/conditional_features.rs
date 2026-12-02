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
        )
        .expect("its frame");
    run(
        &mut engine,
        "log.push(w.kept, w.crossOriginIsolated, typeof w.SharedArrayBuffer);",
    );
    assert_eq!(log(&mut engine), "false / undefined / 1 / true / function");
}
