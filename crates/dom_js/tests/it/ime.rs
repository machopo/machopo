//! `CompositionEvent` WebIDL surface and text-control IME lifecycle
//! (`ImePreedit`, `ImeCommit`, `isComposing`, single-step undo, cancel, direct
//! commit, `maxlength`, `<input type="password">`, blur finalize, and script
//! `.value` reset).

use std::time::Instant;

use dom_api::{ClassicScript, EngineSettings, FrameLayout, KeyInput, ScriptEngine};
use gfx::{ElementBox, PointF, RectF, SizeF, Viewport};

use crate::TestEngine;
use crate::env::Env;

struct RenderedLayout;

impl FrameLayout for RenderedLayout {
    fn shows(&mut self, _: dom::NodeId) -> bool {
        true
    }
    fn update_style_and_layout(&mut self, _: &dom::Cx<'_, '_>) {}
    fn element_box(&self, _: dom::NodeId) -> Option<ElementBox> {
        Some(ElementBox {
            border_box: RectF::new(0.0, 0.0, 120.0, 24.0),
            start: PointF::new(0.0, 0.0),
            block: None,
        })
    }
    fn client_rects(&self, _: dom::NodeId) -> Vec<RectF> {
        vec![RectF::new(0.0, 0.0, 120.0, 24.0)]
    }
    fn viewport(&self) -> Viewport {
        Viewport {
            size: SizeF::new(800.0, 600.0),
            device_scale_factor: 1.0,
            scroll: PointF::new(0.0, 0.0),
            content_size: SizeF::new(800.0, 600.0),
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
    fn element_at(&mut self, _: PointF) -> Option<dom::NodeId> {
        None
    }
    fn elements_at(&mut self, _: PointF) -> Vec<dom::NodeId> {
        Vec::new()
    }
    fn scroll_to(&mut self, _: dom::NodeId, _: dom::NodeId, _: PointF) {}
    fn scroll_into_view<'gc>(
        &mut self,
        _: &dom::Cx<'_, 'gc>,
        _: dom::NodeRef<'gc>,
        _: gfx::ScrollIntoViewParams,
    ) {
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn run(engine: &mut TestEngine, source: &str) {
    let top = engine.top_frame();
    engine.run_classic_script(
        top,
        &ClassicScript {
            source,
            url: "https://example.test/ime.html",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        },
    );
    engine.perform_microtask_checkpoint();
}

fn eval_str(engine: &mut TestEngine, expr: &str) -> String {
    run(
        engine,
        &format!("testRunner.reportHarnessResults(String({expr}))"),
    );
    engine.take_harness_results().unwrap_or_default()
}

fn make_engine(html: &str) -> TestEngine {
    let mut engine = TestEngine::new(EngineSettings { web_tests: true });
    engine.set_layout(Box::new(RenderedLayout));
    engine
        .create_window(
            engine.top_frame(),
            "https://example.test/ime.html",
            Instant::now(),
        )
        .expect("window");
    engine.set_page_focused(true);
    let escaped = serde_json::to_string(html).unwrap();
    run(
        &mut engine,
        &format!(
            "const html = document.createElement('html'); document.appendChild(html); \
             const body = document.createElement('body'); html.appendChild(body); \
             body.innerHTML = {escaped};"
        ),
    );
    engine
}

fn key_input(down: bool, key: &str, modifiers: u16, mac: bool) -> KeyInput {
    KeyInput {
        down,
        key: key.to_owned(),
        code: format!("Key{}", key.to_ascii_uppercase()),
        key_code: 0,
        text: String::new(),
        location: 0,
        repeat: false,
        modifiers,
        clipboard_token: None,
        mac,
    }
}

#[test]
fn composition_event_webidl_and_create_event() {
    let mut env = Env::window("https://example.test/");
    assert_eq!(
        env.eval(
            "(() => { \
               const e1 = new CompositionEvent('compositionstart'); \
               const e2 = new CompositionEvent('compositionupdate', { \
                 bubbles: true, cancelable: true, composed: true, detail: 3, view: window, data: '你好' \
               }); \
               const e3 = document.createEvent('CompositionEvent'); \
               e3.initCompositionEvent('compositionend', true, false, window, '台灣'); \
               let during = ''; \
               const div = document.createElement('div'); \
               div.addEventListener('compositionend', e => { \
                 e.initCompositionEvent('changed', false, false, null, 'nope'); \
                 during = e.type + ':' + e.data; \
               }); \
               div.dispatchEvent(e3); \
               return JSON.stringify([ \
                 e1 instanceof CompositionEvent, e1 instanceof UIEvent, e1 instanceof Event, \
                 e1.type, e1.data, e1.bubbles, e1.cancelable, e1.view === null, e1.detail, \
                 e2.type, e2.data, e2.bubbles, e2.cancelable, e2.composed, e2.view === window, e2.detail, \
                 e3 instanceof CompositionEvent, e3.type, e3.data, e3.bubbles, e3.view === window, during \
               ]); \
             })()"
        ),
        r#"[true,true,true,"compositionstart","",false,false,true,0,"compositionupdate","你好",true,true,true,true,3,true,"compositionend","台灣",true,true,"compositionend:台灣"]"#
    );
}

#[test]
fn ime_preedit_commit_undo_and_is_composing() {
    let mut engine = make_engine("<input id=i value='a b'>");
    run(
        &mut engine,
        "window.log = []; \
         const i = document.getElementById('i'); \
         for (const t of ['compositionstart', 'compositionupdate', 'compositionend']) { \
           i.addEventListener(t, e => window.log.push([t, e instanceof CompositionEvent, e.bubbles, e.cancelable, e.composed, e.data])); \
         } \
         for (const t of ['beforeinput', 'input']) { \
           i.addEventListener(t, e => window.log.push([t, e.inputType, e.data, e.isComposing, e.cancelable])); \
         } \
         i.addEventListener('keydown', e => window.log.push(['keydown', e.key, e.isComposing])); \
         i.focus(); i.setSelectionRange(1, 2);",
    );

    let root = engine.top_frame();
    // First preedit replaces selection `" "` and starts composition.
    engine
        .local_root(root)
        .unwrap()
        .handle_ime_preedit("ni", Some((2, 2)));
    assert_eq!(
        eval_str(
            &mut engine,
            "JSON.stringify([document.getElementById('i').value, document.getElementById('i').selectionStart, document.getElementById('i').selectionEnd])"
        ),
        r#"["anib",3,3]"#
    );

    // Keys dispatched during composition report `KeyboardEvent.isComposing === true`.
    let _ = engine
        .local_root(root)
        .unwrap()
        .handle_key(&key_input(true, "Process", 0, false));

    // Second preedit updates in place with UTF-8 byte cursor `(2, 5)` -> caret at 1 + 5 = 6.
    engine
        .local_root(root)
        .unwrap()
        .handle_ime_preedit("nihao", Some((2, 5)));
    assert_eq!(
        eval_str(
            &mut engine,
            "JSON.stringify([document.getElementById('i').value, document.getElementById('i').selectionStart])"
        ),
        r#"["anihaob",6]"#
    );

    // Commit finalizes `"你好"`, clears composition, and records ONE undo step.
    engine.local_root(root).unwrap().handle_ime_commit("你好");
    assert_eq!(
        eval_str(
            &mut engine,
            "JSON.stringify([document.getElementById('i').value, document.getElementById('i').selectionStart])"
        ),
        r#"["a你好b",3]"#
    );

    // Keys after commit report `isComposing === false`.
    let _ = engine
        .local_root(root)
        .unwrap()
        .handle_key(&key_input(true, "Shift", 0, false));

    assert_eq!(
        eval_str(&mut engine, "JSON.stringify(window.log)"),
        concat!(
            r#"["#,
            r#"["compositionstart",true,true,true,true," "],"#,
            r#"["beforeinput","insertCompositionText","ni",true,false],"#,
            r#"["compositionupdate",true,true,false,true,"ni"],"#,
            r#"["input","insertCompositionText","ni",true,false],"#,
            r#"["keydown","Process",true],"#,
            r#"["beforeinput","insertCompositionText","nihao",true,false],"#,
            r#"["compositionupdate",true,true,false,true,"nihao"],"#,
            r#"["input","insertCompositionText","nihao",true,false],"#,
            r#"["beforeinput","insertCompositionText","你好",true,false],"#,
            r#"["input","insertCompositionText","你好",false,false],"#,
            r#"["compositionend",true,true,false,true,"你好"],"#,
            r#"["keydown","Shift",false]"#,
            r#"]"#
        )
    );

    // Single Undo step restores exact pre-composition value and selection `"a b"` (1..2).
    let _ = engine.local_root(root).unwrap().handle_key(&key_input(
        true,
        "z",
        dom::modifiers::CTRL,
        false,
    ));
    assert_eq!(
        eval_str(
            &mut engine,
            "JSON.stringify([document.getElementById('i').value, document.getElementById('i').selectionStart, document.getElementById('i').selectionEnd])"
        ),
        r#"["a b",1,2]"#
    );

    // Single Redo step restores committed `"a你好b"` (caret at 3).
    let _ = engine.local_root(root).unwrap().handle_key(&key_input(
        true,
        "z",
        dom::modifiers::CTRL | dom::modifiers::SHIFT,
        false,
    ));
    assert_eq!(
        eval_str(
            &mut engine,
            "JSON.stringify([document.getElementById('i').value, document.getElementById('i').selectionStart])"
        ),
        r#"["a你好b",3]"#
    );
}

#[test]
fn ime_cancel_direct_commit_blur_maxlength_password_and_script_value() {
    let mut engine = make_engine(
        "<input id=c value='hi'>\
         <input id=m maxlength=4 value='ab'>\
         <input id=pw type=password value='sec'>\
         <input id=b value='ok'>\
         <input id=s value='pre'>",
    );
    let root = engine.top_frame();

    // 1. Empty preedit cancels active composition and fires `compositionend("")`.
    run(
        &mut engine,
        "(() => { \
           window.log = []; \
           const c = document.getElementById('c'); \
           c.addEventListener('compositionend', e => window.log.push('end:' + e.data)); \
           c.focus(); c.setSelectionRange(2, 2); \
         })();",
    );
    engine
        .local_root(root)
        .unwrap()
        .handle_ime_preedit("tmp", None);
    assert_eq!(
        eval_str(&mut engine, "document.getElementById('c').value"),
        "hitmp"
    );
    engine
        .local_root(root)
        .unwrap()
        .handle_ime_preedit("", None);
    assert_eq!(
        eval_str(
            &mut engine,
            "JSON.stringify([document.getElementById('c').value, window.log])"
        ),
        r#"["hi",["end:"]]"#
    );

    // 2. Direct commit without preedit delegates to `insertText` (no composition events).
    run(
        &mut engine,
        "(() => { \
           window.direct = []; \
           const c = document.getElementById('c'); \
           c.addEventListener('compositionstart', () => window.direct.push('comp')); \
           c.addEventListener('input', e => window.direct.push(e.inputType + ':' + e.data + ':' + e.isComposing)); \
         })();",
    );
    engine.local_root(root).unwrap().handle_ime_commit("!");
    assert_eq!(
        eval_str(
            &mut engine,
            "JSON.stringify([document.getElementById('c').value, window.direct])"
        ),
        r#"["hi!",["insertText:!:false"]]"#
    );

    // 3. `maxlength` allows longer preedit during composition, then caps committed text.
    run(
        &mut engine,
        "(() => { const m = document.getElementById('m'); m.focus(); m.setSelectionRange(2, 2); })();",
    );
    engine
        .local_root(root)
        .unwrap()
        .handle_ime_preedit("zhongguo", None);
    assert_eq!(
        eval_str(&mut engine, "document.getElementById('m').value"),
        "abzhongguo"
    );
    engine
        .local_root(root)
        .unwrap()
        .handle_ime_commit("中華人民");
    assert_eq!(
        eval_str(&mut engine, "document.getElementById('m').value"),
        "ab中華"
    );

    // 4. `<input type=password>` ignores IME preedit and commit.
    run(
        &mut engine,
        "(() => { \
           window.pwEvents = 0; \
           const pw = document.getElementById('pw'); \
           pw.addEventListener('compositionstart', () => window.pwEvents++); \
           pw.focus(); pw.setSelectionRange(3, 3); \
         })();",
    );
    engine
        .local_root(root)
        .unwrap()
        .handle_ime_preedit("ab", None);
    engine.local_root(root).unwrap().handle_ime_commit("cd");
    assert_eq!(
        eval_str(
            &mut engine,
            "JSON.stringify([document.getElementById('pw').value, window.pwEvents])"
        ),
        r#"["sec",0]"#
    );

    // 5. Blur during active composition finalizes preedit in place and fires
    //    `compositionend` before `change` and `blur`.
    run(
        &mut engine,
        "(() => { \
           window.blurOrder = []; \
           const b = document.getElementById('b'); \
           b.addEventListener('compositionend', e => window.blurOrder.push('compositionend:' + e.data)); \
           b.addEventListener('change', () => window.blurOrder.push('change:' + b.value)); \
           b.addEventListener('blur', () => window.blurOrder.push('blur:' + b.value)); \
           b.focus(); b.setSelectionRange(2, 2); \
         })();",
    );
    engine
        .local_root(root)
        .unwrap()
        .handle_ime_preedit("組字", None);
    run(&mut engine, "document.getElementById('b').blur();");
    assert_eq!(
        eval_str(
            &mut engine,
            "JSON.stringify([document.getElementById('b').value, window.blurOrder])"
        ),
        r#"["ok組字",["compositionend:組字","change:ok組字","blur:ok組字"]]"#
    );

    // 6. Programmatic `.value = ...` clears active composition state so a later
    //    commit treats it as a fresh direct insert at the end rather than splicing stale offsets.
    run(
        &mut engine,
        "(() => { const s = document.getElementById('s'); s.focus(); s.setSelectionRange(3, 3); })();",
    );
    engine
        .local_root(root)
        .unwrap()
        .handle_ime_preedit("xyz", None);
    run(&mut engine, "document.getElementById('s').value = 'reset';");
    engine.local_root(root).unwrap().handle_ime_commit("!");
    assert_eq!(
        eval_str(&mut engine, "document.getElementById('s').value"),
        "reset!"
    );
}
