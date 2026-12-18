//! `DataTransfer`, `ClipboardEvent`, `oncopy`/`oncut`/`onpaste`, and text
//! control copy/cut/paste editing semantics in JS.

use std::time::Instant;

use dom_api::{
    ClassicScript, EngineKeyResult, EngineSettings, FrameLayout, KeyInput, ScriptEngine,
};
use gfx::{ElementBox, PointF, RectF, SizeF, Viewport};
use protocol::input::ClipboardToken;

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
            border_box: RectF::new(0.0, 0.0, 100.0, 20.0),
            start: PointF::new(0.0, 0.0),
            block: None,
        })
    }
    fn client_rects(&self, _: dom::NodeId) -> Vec<RectF> {
        vec![RectF::new(0.0, 0.0, 100.0, 20.0)]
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
            url: "https://example.test/clipboard.html",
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
            "https://example.test/clipboard.html",
            Instant::now(),
        )
        .expect("window");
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

fn clipboard_key(key: &str, token: u64) -> KeyInput {
    let modifiers = if cfg!(target_os = "macos") {
        dom::modifiers::META
    } else {
        dom::modifiers::CTRL
    };
    KeyInput {
        down: true,
        key: key.to_owned(),
        code: format!("Key{}", key.to_ascii_uppercase()),
        key_code: u32::from(key.to_ascii_uppercase().bytes().next().unwrap_or(0)),
        text: String::new(),
        location: 0,
        repeat: false,
        modifiers,
        clipboard_token: Some(ClipboardToken(token)),
        mac: cfg!(target_os = "macos"),
    }
}

#[test]
fn data_transfer_and_clipboard_event_webidl_surface() {
    let mut env = Env::window("https://example.test/");
    assert_eq!(
        env.eval(
            "const dt = new DataTransfer(); \
             dt.setData('text', 'hello'); \
             const g1 = dt.getData('TEXT/PLAIN'); \
             const g2 = dt.getData('text'); \
             const t1 = JSON.stringify(dt.types); \
             const frozen = Object.isFrozen(dt.types); \
             dt.setData('URL', '# comment\\r\\nhttps://a.test/1\\r\\nhttps://b.test/2'); \
             const u1 = dt.getData('url'); \
             dt.clearData('TEXT'); \
             const g3 = dt.getData('text/plain'); \
             const t2 = JSON.stringify(dt.types); \
             dt.clearData(); \
             const t3 = JSON.stringify(dt.types); \
             dt.dropEffect = 'copy'; \
             dt.dropEffect = 'bogus'; \
             dt.effectAllowed = 'copyMove'; \
             dt.effectAllowed = 'bogus'; \
             JSON.stringify([g1, g2, t1, frozen, u1, g3, t2, t3, dt.dropEffect, dt.effectAllowed])"
        ),
        r#"["hello","hello","[\"text/plain\"]",true,"https://a.test/1","","[\"text/uri-list\"]","[]","copy","copyMove"]"#
    );

    // `new ClipboardEvent(type, init?)` preserves `DataTransfer` across GC and
    // defaults `clipboardData` to `null`.
    assert_eq!(
        env.eval(
            "(() => { \
               const e1 = new ClipboardEvent('paste'); \
               const dt2 = new DataTransfer(); dt2.setData('text/plain', 'kept'); \
               const e2 = new ClipboardEvent('copy', { bubbles: true, cancelable: true, composed: true, clipboardData: dt2 }); \
               gc(); \
               return JSON.stringify([ \
                 e1 instanceof ClipboardEvent, \
                 e1 instanceof Event, \
                 e1.clipboardData === null, \
                 e2.bubbles, e2.cancelable, e2.composed, \
                 e2.clipboardData === dt2, \
                 e2.clipboardData.getData('text/plain') \
               ]); \
             })()"
        ),
        r#"[true,true,true,true,true,true,true,"kept"]"#
    );

    // Invalid `clipboardData` throws TypeError.
    assert_eq!(
        env.eval(
            "try { new ClipboardEvent('paste', { clipboardData: {} }); 'ok'; } \
             catch (e) { e.name; }"
        ),
        "TypeError"
    );
}

#[test]
fn oncopy_oncut_onpaste_handlers_and_content_attributes() {
    let mut engine = make_engine(
        "<input id=i value='hello world' onpaste='window.log.push(\"attr-paste:\" + event.clipboardData.getData(\"text\"))'>",
    );
    run(
        &mut engine,
        "window.log = []; \
         const i = document.getElementById('i'); \
         i.oncopy = e => window.log.push('idl-copy:' + e.type); \
         document.oncut = e => window.log.push('doc-cut:' + e.type); \
         i.focus(); i.setSelectionRange(0, 5);",
    );

    assert_eq!(
        engine.handle_key(&clipboard_key("c", 1)),
        EngineKeyResult::WriteClipboard {
            token: ClipboardToken(1),
            text: "hello".to_owned(),
        }
    );
    assert_eq!(
        engine.handle_key(&clipboard_key("x", 2)),
        EngineKeyResult::WriteClipboard {
            token: ClipboardToken(2),
            text: "hello".to_owned(),
        }
    );
    assert_eq!(
        engine.handle_key(&clipboard_key("v", 3)),
        EngineKeyResult::RequestClipboardPaste(ClipboardToken(3))
    );
    engine.handle_clipboard_paste(Some("hi"));

    assert_eq!(
        eval_str(
            &mut engine,
            "JSON.stringify([window.log, document.getElementById('i').value])"
        ),
        r#"[["idl-copy:copy","doc-cut:cut","attr-paste:hi"],"hi world"]"#
    );
}

#[test]
fn copy_cut_paste_modes_password_readonly_maxlength_and_newlines() {
    let mut engine = make_engine(
        "<input id=pw type=password value='secret'>\
         <input id=ro readonly value='locked'>\
         <input id=txt maxlength=6 value='ab'>\
         <textarea id=ta>one</textarea>",
    );
    run(
        &mut engine,
        "window.events = []; \
         const pw = document.getElementById('pw'); \
         pw.addEventListener('copy', () => window.events.push('pw-copy')); \
         pw.addEventListener('cut', () => window.events.push('pw-cut')); \
         pw.focus(); pw.select();",
    );

    // Password input forbids copy and cut outright (no event, no clipboard write).
    assert_eq!(
        engine.handle_key(&clipboard_key("c", 1)),
        EngineKeyResult::Done
    );
    assert_eq!(
        engine.handle_key(&clipboard_key("x", 2)),
        EngineKeyResult::Done
    );
    assert_eq!(
        eval_str(
            &mut engine,
            "JSON.stringify([window.events, document.getElementById('pw').value])"
        ),
        r#"[[],"secret"]"#
    );

    // Readonly input refuses cut and paste mutations, but allows copy.
    run(
        &mut engine,
        "const ro = document.getElementById('ro'); ro.focus(); ro.select();",
    );
    assert_eq!(
        engine.handle_key(&clipboard_key("c", 3)),
        EngineKeyResult::WriteClipboard {
            token: ClipboardToken(3),
            text: "locked".to_owned(),
        }
    );
    assert_eq!(
        engine.handle_key(&clipboard_key("x", 4)),
        EngineKeyResult::Done
    );
    engine.handle_clipboard_paste(Some("hack"));
    assert_eq!(
        eval_str(&mut engine, "document.getElementById('ro').value"),
        "locked"
    );

    // Single-line <input> strips \r and \n and caps to maxlength; DataTransfer is
    // ReadOnly during paste and Protected after dispatch (including microtasks).
    run(
        &mut engine,
        "window.pasteCheck = []; \
         const txt = document.getElementById('txt'); \
         txt.addEventListener('paste', e => { \
           window.savedDt = e.clipboardData; \
           const during = e.clipboardData.getData('text/plain'); \
           const typesDuring = JSON.stringify(e.clipboardData.types); \
           e.clipboardData.setData('text/plain', 'mutated'); \
           const afterWrite = e.clipboardData.getData('text/plain'); \
           window.pasteCheck.push(during, typesDuring, afterWrite); \
         }); \
         document.addEventListener('paste', e => { \
           window.pasteCheck.push('bubble:' + e.clipboardData.getData('text/plain')); \
         }); \
         txt.addEventListener('beforeinput', e => window.pasteCheck.push('bi:' + e.inputType + ':' + e.data)); \
         txt.addEventListener('input', e => window.pasteCheck.push('in:' + e.inputType + ':' + e.data)); \
         txt.focus(); txt.setSelectionRange(2, 2);",
    );
    engine.handle_clipboard_paste(Some("1\r\n2\n34567"));
    assert_eq!(
        eval_str(
            &mut engine,
            "JSON.stringify([document.getElementById('txt').value, window.pasteCheck, window.savedDt.getData('text/plain'), window.savedDt.types.length])"
        ),
        r#"["ab1234",["1\r\n2\n34567","[\"text/plain\"]","1\r\n2\n34567","bubble:1\r\n2\n34567","bi:insertFromPaste:1234","in:insertFromPaste:1234"],"",0]"#
    );

    // Custom copy via preventDefault() + setData() works while DataTransfer is WriteOnly.
    run(
        &mut engine,
        "window.copyCheck = []; \
         const ta = document.getElementById('ta'); \
         ta.addEventListener('copy', e => { \
           e.preventDefault(); \
           e.clipboardData.setData('text', 'override'); \
           window.copyCheck.push(e.clipboardData.getData('text/plain'), e.clipboardData.types.length); \
         }); \
         ta.focus(); ta.select();",
    );
    assert_eq!(
        engine.handle_key(&clipboard_key("c", 5)),
        EngineKeyResult::WriteClipboard {
            token: ClipboardToken(5),
            text: "override".to_owned(),
        }
    );
    assert_eq!(
        eval_str(&mut engine, "JSON.stringify(window.copyCheck)"),
        r#"["",0]"#
    );

    // Textarea normalizes \r\n and \r to \n on paste, and paste.preventDefault() blocks it.
    run(&mut engine, "ta.setSelectionRange(3, 3);");
    engine.handle_clipboard_paste(Some("\r\ntwo\rthree"));
    assert_eq!(
        eval_str(
            &mut engine,
            "JSON.stringify(document.getElementById('ta').value)"
        ),
        r#""one\ntwo\nthree""#
    );
    run(
        &mut engine,
        "ta.addEventListener('paste', e => e.preventDefault());",
    );
    engine.handle_clipboard_paste(Some("blocked"));
    assert_eq!(
        eval_str(
            &mut engine,
            "JSON.stringify(document.getElementById('ta').value)"
        ),
        r#""one\ntwo\nthree""#
    );
}
