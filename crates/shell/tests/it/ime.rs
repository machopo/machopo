//! End-to-end cross-process IME and macOS shortcut routing tests
//! (`BrowserView`, `WebContents`, `InputRouter`, and renderer):
//! `UpdateTextInputState`, `BrowserView::ime_area()` window coordinates,
//! `<input type="password">` IME disablement, `ime_preedit`/`ime_commit`
//! `CompositionEvent` delivery, and macOS `Cmd+ArrowLeft` moving the caret
//! inside `<input>` without triggering browser Back navigation.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::site_per_process::begin_frames_to;
use browser::{
    ContentsEvent, NetworkContextParams, RenderProcessHosts, RendererFlags, WebContents,
};
use crossbeam_channel::{Receiver, unbounded};
use gfx::Size;
use protocol::TabId;
use protocol::renderer::RendererHostMsg;
use protocol::viz::{CompositorFrameSinkMsg, FrameSinkClient, FrameSinkId, VizMsg};
use protocol::webdriver::{WebDriverCommand, WebDriverValue};
use shell::browser_view::BrowserView;
use shell::keyboard::KeyInput;
use shell::omnibox::Clipboard;
use shell::{tab_strip, toolbar};
use viz::BeginFrameSource;
use winit::keyboard::{Key, ModifiersState, NamedKey};

#[derive(Default)]
struct TestClipboard(Option<String>);

impl Clipboard for TestClipboard {
    fn read(&mut self) -> Option<String> {
        self.0.clone()
    }
    fn write(&mut self, text: &str) {
        self.0 = Some(text.to_owned());
    }
}

const TIMEOUT: Duration = Duration::from_secs(30);
const CHROME_TOP: f32 = tab_strip::HEIGHT + toolbar::HEIGHT;

struct ImeHarness {
    view: BrowserView,
    host: Receiver<(Option<TabId>, ContentsEvent)>,
    viz: Receiver<VizMsg>,
    begin_frames: BeginFrameSource,
    clients: HashMap<FrameSinkId, FrameSinkClient>,
    next_wd_id: u64,
    frame_time: f64,
    /// The pages written, last: they go after the renderer reading them.
    pages: Vec<base::ScopedTempDir>,
}

impl ImeHarness {
    fn new(mac: bool) -> Self {
        let (viz_tx, viz) = unbounded::<VizMsg>();
        let (host_tx, host) = unbounded();
        let mut hosts = RenderProcessHosts::new();
        let host_tx_cb = host_tx.clone();
        let contents = WebContents::new(
            TabId(0),
            &mut hosts,
            RendererFlags {
                test_fonts: true,
                web_tests: true,
                hide_scrollbars: true,
                wait_for_all_pipeline_stages_before_draw: true,
                automation: true,
                user_agent: browser::user_agent(),
                system_colors: gfx::SystemColors::DEFAULT,
                num_raster_threads: Some(1),
                num_style_threads: None,
                num_image_decode_threads: None,
                tile_memory_limit: None,
                caret_blink_interval: None,
                parser_budget: Default::default(),
                new_content_rendering_delay: browser::NEW_CONTENT_RENDERING_DELAY,
            },
            browser::RendererLauncher::InProcess(shell::SCRIPT_ENGINES),
            viz_tx.clone(),
            None,
            browser::StoragePartition::new(
                &browser::Profile::in_memory(),
                NetworkContextParams {
                    user_agent: browser::user_agent(),
                    ..Default::default()
                },
            )
            .expect("storage starts"),
            Box::new(move |tab, ev| {
                let _ = host_tx_cb.send((tab, ev));
            }),
        )
        .expect("renderer starts");
        let _ = viz_tx.send(VizMsg::RegisterFrameSinkId(
            contents.frame_sink_id(),
            contents.frame_sink_process(),
            contents.frame_sink_client(),
        ));
        let mut view = BrowserView::new(
            contents,
            hosts,
            viz_tx,
            true,
            Box::new(TestClipboard::default()),
        );
        view.set_mac(mac);
        view.resize(Size::new(600, 400), 1.0);
        Self {
            view,
            host,
            viz,
            begin_frames: BeginFrameSource::new(),
            clients: HashMap::new(),
            next_wd_id: 1,
            frame_time: 0.0,
            pages: Vec::new(),
        }
    }

    fn pump_once(&mut self) -> Vec<(TabId, RendererHostMsg)> {
        while let Ok(msg) = self.viz.try_recv() {
            match msg {
                VizMsg::RegisterFrameSinkId(sink, _, observer) => {
                    let obs = observer.clone();
                    self.clients.insert(sink, observer);
                    self.begin_frames.add_client(sink, begin_frames_to(obs));
                }
                VizMsg::InvalidateFrameSinkId(sink) => {
                    self.begin_frames.remove_client(sink);
                    self.clients.remove(&sink);
                }
                VizMsg::FrameSink(sink, ref sink_msg) => {
                    self.begin_frames.did_receive(sink, sink_msg);
                    if let CompositorFrameSinkMsg::CreateSharedImage { mailbox, .. } = *sink_msg
                        && let Some(client) = self.clients.get(&sink)
                    {
                        client.send(
                            protocol::viz::CompositorFrameSinkClientMsg::SharedImagePixelsReturned(
                                mailbox,
                            ),
                        );
                    }
                }
                _ => {}
            }
        }
        if self.begin_frames.wants_begin_frame() {
            self.begin_frames.issue(self.frame_time);
            self.frame_time += 1000.0 / 60.0;
        }
        let mut delivered = Vec::new();
        while let Ok((tab, event)) = self.host.try_recv() {
            delivered.extend(self.view.on_contents_event(tab, event));
        }
        delivered
    }

    fn write_html_file(&mut self, html: &str) -> String {
        let dir = base::ScopedTempDir::new("ime").unwrap();
        let file = dir.path().join("index.html");
        std::fs::write(&file, html).unwrap();
        self.pages.push(dir);
        url::Url::from_file_path(&file).unwrap().to_string()
    }

    fn navigate_and_wait(&mut self, url: &str) {
        let nav_id = self
            .view
            .update_contents(TabId(0), |contents, hosts| {
                contents.navigate(hosts, url);
                contents.latest_navigation_id()
            })
            .unwrap();
        let start = Instant::now();
        loop {
            for (_, msg) in self.pump_once() {
                if matches!(msg, RendererHostMsg::DidFinishLoad { navigation_id, .. } if navigation_id == nav_id)
                {
                    return;
                }
            }
            assert!(start.elapsed() < TIMEOUT, "load timed out for {url}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn eval_string(&mut self, script: &str) -> String {
        let id = self.next_wd_id;
        self.next_wd_id += 1;
        self.view
            .contents_mut(TabId(0))
            .unwrap()
            .webdriver(
                id,
                None,
                WebDriverCommand::ExecuteScript {
                    body: format!("return String({script});"),
                    args: Vec::new(),
                    is_async: false,
                },
            )
            .expect("webdriver command");
        let start = Instant::now();
        loop {
            self.pump_once();
            for (reply_id, result) in self
                .view
                .contents_mut(TabId(0))
                .unwrap()
                .take_webdriver_replies()
            {
                if reply_id == id {
                    return match result.expect("script ok") {
                        WebDriverValue::String(s) => s,
                        other => panic!("expected string, got {other:?}"),
                    };
                }
            }
            assert!(start.elapsed() < TIMEOUT, "eval timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_until(&mut self, label: &str, mut cond: impl FnMut(&mut Self) -> bool) {
        let start = Instant::now();
        loop {
            self.pump_once();
            if cond(self) {
                return;
            }
            assert!(start.elapsed() < TIMEOUT, "timed out waiting for {label}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn drain_input(&mut self) {
        self.wait_until("input_in_flight == 0", |h| {
            h.view.web_contents().input_in_flight() == 0
        });
    }
}

#[test]
fn ime_area_tracks_web_input_and_disables_for_password() {
    let mut h = ImeHarness::new(false);
    let url = h.write_html_file(
        "<!doctype html><body style='margin: 0'>\
         <input id=t style='margin: 12px'>\
         <input id=pw type=password>\
         <button id=b>ok</button>\
         <script>\
           window.log = [];\
           const t = document.getElementById('t');\
           for (const ev of ['compositionstart', 'compositionupdate', 'compositionend']) {\
             t.addEventListener(ev, e => window.log.push(ev + ':' + e.data));\
           }\
         </script></body>",
    );
    h.navigate_and_wait(&url);
    assert_eq!(h.view.ime_area(), None);

    // Focus text input -> `UpdateTextInputState` arrives and `ime_area()` returns
    // window CSS coordinates below the browser chrome.
    let _ = h.eval_string("(document.getElementById('t').focus(), 'ok')");
    h.wait_until("web text input ime_area", |h| h.view.ime_area().is_some());
    let area = h.view.ime_area().expect("ime area for text input");
    assert!(
        area.y >= CHROME_TOP,
        "web caret ime_area {area:?} must include toolbar offset >= {CHROME_TOP}"
    );
    assert!(h.view.web_contents().text_input_state().editable);
    assert!(h.view.web_contents().text_input_state().ime_enabled);

    // Forward OS IME preedit + commit through `BrowserView`.
    h.view.ime_preedit("ni", Some((2, 2)));
    h.view.ime_commit("你好");
    h.drain_input();
    assert_eq!(
        h.eval_string("JSON.stringify([document.getElementById('t').value, window.log])"),
        r#"["你好",["compositionstart:","compositionupdate:ni","compositionend:你好"]]"#
    );

    // Focus `<input type=password>`: editable stays true, IME disabled -> `ime_area() == None`.
    let _ = h.eval_string("(document.getElementById('pw').focus(), 'ok')");
    h.wait_until("password disables IME", |h| {
        let s = h.view.web_contents().text_input_state();
        s.editable && !s.ime_enabled
    });
    assert_eq!(h.view.ime_area(), None);

    // Focus non-editable `<button>`: editable false, IME disabled, `ime_area() == None`.
    let _ = h.eval_string("(document.getElementById('b').focus(), 'ok')");
    h.wait_until("button clears text input state", |h| {
        !h.view.web_contents().text_input_state().editable
    });
    assert_eq!(h.view.ime_area(), None);
}

#[test]
fn macos_cmd_arrow_left_in_text_control_moves_caret_without_navigating_back() {
    let mut h = ImeHarness::new(true);
    let page1 = h.write_html_file("<!doctype html><body><p id=p>page-one</p></body>");
    let page2 = h.write_html_file("<!doctype html><body><input id=i value='hello world'></body>");
    h.navigate_and_wait(&page1);
    h.navigate_and_wait(&page2);
    assert!(h.view.web_contents().controller().can_go_back());

    // Focus `<input id=i>` with caret at the end (11).
    let _ = h.eval_string(
        "(document.getElementById('i').focus(), document.getElementById('i').setSelectionRange(11, 11), 'ok')",
    );
    h.wait_until("editable text input state", |h| {
        h.view.web_contents().text_input_state().editable
    });

    // Press macOS Cmd+ArrowLeft while focused in `<input>`: must NOT navigate Back
    // and must move the caret to the start of the line (0).
    h.view.set_modifiers(ModifiersState::SUPER);
    let cmd_left = KeyInput::press(Key::Named(NamedKey::ArrowLeft), None);
    h.view.key(&cmd_left);
    h.view.key(&cmd_left.release());
    h.view.set_modifiers(ModifiersState::empty());
    h.drain_input();

    assert!(
        h.view.web_contents().controller().can_go_back(),
        "Cmd+ArrowLeft inside text input must not navigate Back"
    );
    assert_eq!(
        h.view.web_contents().last_committed_url(),
        Some(page2.as_str())
    );
    assert_eq!(
        h.eval_string(
            "JSON.stringify([document.getElementById('i').selectionStart, document.getElementById('i').selectionEnd])"
        ),
        "[0,0]"
    );

    // Blur the input -> `editable` becomes false -> Cmd+ArrowLeft now triggers Back!
    let _ = h.eval_string("(document.getElementById('i').blur(), 'ok')");
    h.wait_until("editable cleared after blur", |h| {
        !h.view.web_contents().text_input_state().editable
    });
    h.view.set_modifiers(ModifiersState::SUPER);
    let cmd_left = KeyInput::press(Key::Named(NamedKey::ArrowLeft), None);
    h.view.key(&cmd_left);
    h.view.key(&cmd_left.release());
    h.view.set_modifiers(ModifiersState::empty());

    h.wait_until("navigated back to page1", |h| {
        h.view.web_contents().last_committed_url() == Some(page1.as_str())
    });
}

#[test]
fn single_line_input_blur_resets_scroll_only_with_ellipsis() {
    let mut h = ImeHarness::new(false);
    let url = h.write_html_file(
        "<!doctype html><body>\
         <input id=clip style='width: 60px; font-size: 16px' value='abcdefghijklmnopqrstuvwxyz0123456789'>\
         <input id=ell style='width: 60px; font-size: 16px; text-overflow: ellipsis' value='abcdefghijklmnopqrstuvwxyz0123456789'>\
         </body>",
    );
    h.navigate_and_wait(&url);

    // Plain `text-overflow: clip` input preserves `scrollLeft` across blur (Chrome).
    assert_eq!(
        h.eval_string(
            "(() => { \
               const c = document.getElementById('clip'); \
               c.focus(); c.scrollLeft = 200; \
               const before = c.scrollLeft; \
               c.blur(); \
               const after = c.scrollLeft; \
               return (before > 20 && after === before) ? 'preserved' : before + ':' + after; \
             })()"
        ),
        "preserved"
    );

    // `text-overflow: ellipsis` input resets `scrollLeft` to 0 on blur.
    assert_eq!(
        h.eval_string(
            "(() => { \
               const e = document.getElementById('ell'); \
               e.focus(); e.scrollLeft = 200; \
               const before = e.scrollLeft; \
               e.blur(); \
               const after = e.scrollLeft; \
               return (before > 20 && after === 0) ? 'reset' : before + ':' + after; \
             })()"
        ),
        "reset"
    );
}

#[test]
fn contenteditable_ime_preedit_commit_blur_cancel_and_dom_undo_redo() {
    let mut h = ImeHarness::new(false);
    let url = h.write_html_file(
        r##"<!doctype html>
<body style="margin: 0; font: 16px/20px monospace">
<div id="ce" contenteditable="true" style="margin: 12px">hello world</div>
<button id="other">other</button>
<script>
window.log = [];
window.keyComposing = [];
const ce = document.getElementById('ce');
for (const ev of ['compositionstart', 'compositionupdate', 'compositionend']) {
  ce.addEventListener(ev, e => window.log.push(ev + ':' + e.data));
}
ce.addEventListener('beforeinput', e => {
  window.log.push('beforeinput:' + e.inputType + ':' + e.data + ':' + e.isComposing + ':' + e.cancelable);
});
ce.addEventListener('input', e => {
  window.log.push('input:' + e.inputType + ':' + e.data + ':' + e.isComposing);
});
ce.addEventListener('keydown', e => {
  window.keyComposing.push([e.key, e.isComposing]);
});
</script></body>"##,
    );
    h.navigate_and_wait(&url);
    assert_eq!(h.view.ime_area(), None);

    // Focus `contenteditable` and select "world" (6..11).
    let _ = h.eval_string(
        "(() => { const ce = document.getElementById('ce'); ce.focus(); const r = document.createRange(); r.setStart(ce.firstChild, 6); r.setEnd(ce.firstChild, 11); const s = getSelection(); s.removeAllRanges(); s.addRange(r); return 'ok'; })()",
    );
    h.wait_until("contenteditable ime_area", |h| h.view.ime_area().is_some());
    let area = h.view.ime_area().expect("ime area for contenteditable");
    assert!(
        area.y >= CHROME_TOP,
        "contenteditable caret ime_area {area:?} must include toolbar offset >= {CHROME_TOP}"
    );
    assert!(h.view.web_contents().text_input_state().editable);
    assert!(h.view.web_contents().text_input_state().ime_enabled);

    // 1. OS IME preedit -> update -> keydown sees isComposing=true -> commit.
    h.view.ime_preedit("ni", Some((2, 2)));
    h.drain_input();
    assert_eq!(
        h.eval_string("document.getElementById('ce').textContent"),
        "hello\u{00A0}ni"
    );

    // Keydown while composing reports `isComposing === true` and does not delete preedit.
    let bs = KeyInput::press(Key::Named(NamedKey::Backspace), None);
    h.view.key(&bs);
    h.view.key(&bs.release());
    h.drain_input();
    assert_eq!(
        h.eval_string("document.getElementById('ce').textContent"),
        "hello\u{00A0}ni"
    );
    assert_eq!(
        h.eval_string("JSON.stringify(window.keyComposing)"),
        r#"[["Backspace",true]]"#
    );

    h.view.ime_preedit("nihao", Some((0, 5)));
    h.view.ime_commit("你好");
    h.drain_input();
    assert_eq!(
        h.eval_string("document.getElementById('ce').textContent"),
        "hello 你好"
    );
    assert_eq!(
        h.eval_string("JSON.stringify(window.log)"),
        r#"["compositionstart:world","beforeinput:insertCompositionText:ni:true:false","compositionupdate:ni","input:insertCompositionText:ni:true","beforeinput:insertCompositionText:nihao:true:false","compositionupdate:nihao","input:insertCompositionText:nihao:true","beforeinput:insertCompositionText:你好:true:false","input:insertCompositionText:你好:false","compositionend:你好"]"#
    );

    // 2. Ctrl+Z undoes entire IME composition in one step, restoring "world" selection;
    //    Ctrl+Shift+Z redoes back to "hello 你好".
    let _ = h.eval_string("(window.log = [], 'ok')");
    h.view.set_modifiers(ModifiersState::CONTROL);
    let ctrl_z = KeyInput::press(Key::Character("z".into()), None);
    h.view.key(&ctrl_z);
    h.view.key(&ctrl_z.release());
    h.view.set_modifiers(ModifiersState::empty());
    h.drain_input();
    assert_eq!(
        h.eval_string("document.getElementById('ce').textContent"),
        "hello world"
    );
    assert_eq!(h.eval_string("getSelection().toString()"), "world");
    assert_eq!(
        h.eval_string("JSON.stringify(window.log)"),
        r#"["beforeinput:historyUndo:null:false:true","input:historyUndo:null:false"]"#
    );

    let _ = h.eval_string("(window.log = [], 'ok')");
    h.view
        .set_modifiers(ModifiersState::CONTROL | ModifiersState::SHIFT);
    let ctrl_shift_z = KeyInput::press(Key::Character("Z".into()), None);
    h.view.key(&ctrl_shift_z);
    h.view.key(&ctrl_shift_z.release());
    h.view.set_modifiers(ModifiersState::empty());
    h.drain_input();
    assert_eq!(
        h.eval_string("document.getElementById('ce').textContent"),
        "hello 你好"
    );
    assert_eq!(
        h.eval_string("JSON.stringify(window.log)"),
        r#"["beforeinput:historyRedo:null:false:true","input:historyRedo:null:false"]"#
    );

    // 3. Empty preedit cancels active composition cleanly.
    let _ = h.eval_string("(window.log = [], 'ok')");
    h.view.ime_preedit("temp", Some((4, 4)));
    h.view.ime_preedit("", None);
    h.drain_input();
    assert_eq!(
        h.eval_string("document.getElementById('ce').textContent"),
        "hello 你好"
    );
    assert!(
        h.eval_string("JSON.stringify(window.log)")
            .ends_with(r#""compositionend:"]"#)
    );

    // 4. Blur during preedit finalizes composition in place and fires `compositionend`.
    let _ = h.eval_string("(window.log = [], 'ok')");
    h.view.ime_preedit("中", Some((3, 3)));
    h.drain_input();
    assert_eq!(
        h.eval_string("document.getElementById('ce').textContent"),
        "hello 你好中"
    );
    let _ = h.eval_string("(document.getElementById('other').focus(), 'ok')");
    h.wait_until("blur clears editable", |h| {
        !h.view.web_contents().text_input_state().editable
    });
    assert_eq!(
        h.eval_string("document.getElementById('ce').textContent"),
        "hello 你好中"
    );
    assert!(
        h.eval_string("JSON.stringify(window.log)")
            .ends_with(r#""compositionend:中"]"#)
    );
}
