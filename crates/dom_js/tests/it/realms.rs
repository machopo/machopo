//! A realm goes with its page: once its frame shows another document, or is
//! gone, nothing of the engine's holds it, whatever its page used.

use std::time::Instant;

use dom_api::PlatformTaskPriority::{Low, Normal};
use dom_api::ScriptEngine;

use crate::frames::{engine, run};

/// Full GCs as tasks of their own, with no stack to scan (a stale word
/// there may keep a realm a GC longer) and the task that made a `WeakRef`,
/// which holds what it is of till then, over.
fn collect(engine: &mut crate::TestEngine) {
    for _ in 0..2 {
        // What a `deref()` gave is held till here.
        engine.perform_microtask_checkpoint();
        run(engine, "gc({ type: 'major', execution: 'async' });");
        while engine.run_platform_tasks(Normal) || engine.run_platform_tasks(Low) {}
    }
}

fn value(engine: &mut crate::TestEngine, expression: &str) -> String {
    run(
        engine,
        &format!("testRunner.reportHarnessResults(String({expression}));"),
    );
    engine.take_harness_results().expect("reported")
}

/// `frame(name, tag)`: an iframe whose page made an element of `tag`, of
/// an interface that no other realm has a wrapper of; `refs[name]`, an
/// object of its realm's; `make[name]`, a function of it that makes
/// another such element, and says whether it is of the realm's interface.
const FRAME: &str = "
    var refs = {}, make = {};
    function frame(name, tag) {
        const iframe = document.body.appendChild(document.createElement('iframe'));
        const window = iframe.contentWindow;
        window.mark = {};
        refs[name] = new WeakRef(window.mark);
        make[name] = window.eval(`(made => () => {
            const before = made;
            made = document.createElement('${tag}');
            return [made !== before, made.constructor === before.constructor,
                    made instanceof made.constructor, made.localName].join();
        })(document.createElement('${tag}'))`);
        return iframe;
    }
    var left = () => Object.keys(refs).filter(name => refs[name].deref()).join();";

/// An iframe's realm goes as the iframe is removed, and as it navigates;
/// another's stays.
#[test]
fn a_realm_goes_with_its_frame_or_its_document() {
    let mut engine = engine();
    run(&mut engine, FRAME);
    run(
        &mut engine,
        "frame('removed', 'dialog'); frame('navigated', 'meter'); frame('shown', 'progress');
         make = {};",
    );
    collect(&mut engine);
    assert_eq!(value(&mut engine, "left()"), "removed,navigated,shown");

    let navigated = crate::child_frames(&mut engine)[1];
    run(&mut engine, "document.body.firstChild.remove();");
    collect(&mut engine);
    assert_eq!(value(&mut engine, "left()"), "navigated,shown");

    drop(
        engine
            .create_window(navigated, "https://other.test/", Instant::now())
            .expect("its frame"),
    );
    collect(&mut engine);
    assert_eq!(value(&mut engine, "left()"), "shown");
}

/// A function of a realm that went still makes elements, of that realm's
/// interfaces; the realm goes once nothing holds the function.
#[test]
fn a_realm_gone_makes_wrappers_and_still_goes() {
    let mut engine = engine();
    run(&mut engine, FRAME);
    run(
        &mut engine,
        "frame('removed', 'dialog'); frame('navigated', 'meter');",
    );
    let navigated = crate::child_frames(&mut engine)[1];
    run(&mut engine, "document.body.firstChild.remove();");
    drop(
        engine
            .create_window(navigated, "https://other.test/", Instant::now())
            .expect("its frame"),
    );
    collect(&mut engine);
    assert_eq!(value(&mut engine, "left()"), "removed,navigated", "held");
    for (name, tag) in [("removed", "dialog"), ("navigated", "meter")] {
        for _ in 0..2 {
            assert_eq!(
                value(&mut engine, &format!("make.{name}()")),
                format!("true,true,true,{tag}")
            );
        }
    }
    run(&mut engine, "make = {};");
    collect(&mut engine);
    assert_eq!(value(&mut engine, "left()"), "");
}

/// A tab's page goes as the next is shown, though that one uses less of
/// the interfaces: its nodes with it.
#[test]
fn a_page_goes_as_the_next_is_shown() {
    let mut engine = engine();
    let top = engine.top_frame();
    let mut visit = |source: &str| {
        drop(
            engine
                .create_window(top, "https://example.test/b/", Instant::now())
                .expect("a window"),
        );
        run(&mut engine, source);
        collect(&mut engine);
        engine.dom_mut().used_bytes()
    };
    let blank = visit("");
    let shown = visit(
        "const root = document.appendChild(document.createElement('html'));
         for (let i = 0; i < 1000; i++) root.appendChild(document.createElement('dialog'));",
    );
    let after = visit("");
    let (page, kept) = (shown - blank, after.saturating_sub(blank));
    assert!(page > 50_000, "{page} bytes");
    assert!(kept < page / 10, "{kept} of the page's {page} bytes kept");
}
