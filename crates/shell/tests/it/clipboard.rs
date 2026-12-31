//! End-to-end cross-process clipboard tests (`BrowserView` + `WebContents` +
//! `InputRouter` + injected `MemoryClipboard`): copy/cut/paste round-trip,
//! `<input type="password">` protection, `keydown.preventDefault()` zero-leak,
//! 0 ms `Ctrl/Cmd+V` -> `KeyUp` -> `Enter` ordering, >64 KiB `BigBuffer`
//! clipboard payload, and `BadMessageReason::InvalidClipboardRequest` vs
//! tolerant stale-token handling.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::site_per_process::begin_frames_to;
use browser::{
    ContentsEvent, NetworkContextParams, RenderProcessHosts, RendererFlags, WebContents,
};
use crossbeam_channel::{Receiver, unbounded};
use gfx::Size;
use protocol::TabId;
use protocol::input::{ClipboardToken, InputEvent, KeyboardEvent, Modifiers};
use protocol::renderer::{ClipboardPayload, MAX_CLIPBOARD_INLINE_BYTES, RendererHostMsg};
use protocol::viz::{CompositorFrameSinkMsg, FrameSinkClient, FrameSinkId, VizMsg};
use protocol::webdriver::{WebDriverCommand, WebDriverValue};
use shell::browser_view::BrowserView;
use ui::Clipboard;
use viz::BeginFrameSource;

pub(crate) const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
struct TrackedState {
    text: Option<String>,
    reads: usize,
    writes: usize,
    /// How often it changed, for one that tells.
    changes: Option<u64>,
    denies_reading: bool,
    refuses_writes: bool,
}

impl TrackedState {
    fn put(&mut self, text: String) {
        self.text = Some(text);
        self.changes = self.changes.map(|changes| changes + 1);
    }
}

#[derive(Clone, Default)]
pub(crate) struct TrackedClipboard(Rc<RefCell<TrackedState>>);

impl TrackedClipboard {
    pub(crate) fn set(&self, text: impl Into<String>) {
        self.0.borrow_mut().put(text.into());
    }

    pub(crate) fn count_changes(&self) {
        self.0.borrow_mut().changes = Some(1);
    }

    pub(crate) fn deny_reading(&self) {
        self.0.borrow_mut().denies_reading = true;
    }

    pub(crate) fn refuse_writes(&self) {
        self.0.borrow_mut().refuses_writes = true;
    }

    pub(crate) fn get(&self) -> Option<String> {
        self.0.borrow().text.clone()
    }

    pub(crate) fn reads(&self) -> usize {
        self.0.borrow().reads
    }

    fn writes(&self) -> usize {
        self.0.borrow().writes
    }
}

impl Clipboard for TrackedClipboard {
    fn read(&mut self) -> Option<String> {
        let mut s = self.0.borrow_mut();
        s.reads += 1;
        s.text.clone()
    }

    fn write(&mut self, text: &str) -> bool {
        let mut s = self.0.borrow_mut();
        s.writes += 1;
        if s.refuses_writes {
            return false;
        }
        s.put(text.to_owned());
        true
    }

    fn change_count(&mut self) -> Option<u64> {
        self.0.borrow().changes
    }

    fn denies_reading(&mut self) -> bool {
        self.0.borrow().denies_reading
    }
}

pub(crate) struct ClipboardHarness {
    pub(crate) view: BrowserView,
    host: Receiver<(Option<TabId>, ContentsEvent)>,
    viz: Receiver<VizMsg>,
    begin_frames: BeginFrameSource,
    clients: HashMap<FrameSinkId, FrameSinkClient>,
    pub(crate) clipboard: TrackedClipboard,
    next_wd_id: u64,
    frame_time: f64,
    mac: bool,
    /// The pages loaded, last: they go after the renderer reading them.
    pages: Vec<base::ScopedTempDir>,
}

impl ClipboardHarness {
    pub(crate) fn new(mac: bool) -> Self {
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
                autoplay_without_gesture: false,
                wait_for_all_pipeline_stages_before_draw: true,
                automation: true,
                user_agent: browser::user_agent(),
                accept_languages: Default::default(),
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
        let clipboard = TrackedClipboard::default();
        let mut view = BrowserView::new(contents, hosts, viz_tx, true, Box::new(clipboard.clone()));
        view.set_mac(mac);
        view.resize(Size::new(600, 400), 1.0);
        Self {
            view,
            host,
            viz,
            begin_frames: BeginFrameSource::new(),
            clients: HashMap::new(),
            clipboard,
            next_wd_id: 1,
            frame_time: 0.0,
            mac,
            pages: Vec::new(),
        }
    }

    pub(crate) fn pump_once(&mut self) -> Vec<(TabId, RendererHostMsg)> {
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

    fn load_html(&mut self, html: &str) {
        let dir = base::ScopedTempDir::new("clipboard").unwrap();
        let file = dir.path().join("index.html");
        std::fs::write(&file, html).unwrap();
        let url = url::Url::from_file_path(&file).unwrap().to_string();
        self.pages.push(dir);
        self.load(&url);
    }

    pub(crate) fn load(&mut self, url: &str) {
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
            assert!(start.elapsed() < TIMEOUT, "load timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    pub(crate) fn eval_string(&mut self, script: &str) -> String {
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

    pub(crate) fn shortcut_mods(&self) -> Modifiers {
        if self.mac {
            Modifiers {
                meta: true,
                ..Modifiers::NONE
            }
        } else {
            Modifiers {
                ctrl: true,
                ..Modifiers::NONE
            }
        }
    }

    pub(crate) fn key_event(down: bool, key: &str, text: &str, modifiers: Modifiers) -> InputEvent {
        InputEvent::Key(KeyboardEvent {
            down,
            key: key.to_owned(),
            code: key.to_owned(),
            key_code: if key == "Enter" { 13 } else { 0 },
            text: if down { text.to_owned() } else { String::new() },
            location: 0,
            repeat: false,
            modifiers,
            clipboard_token: None,
            mac_shortcuts: cfg!(target_os = "macos"),
        })
    }

    pub(crate) fn send_inputs_and_wait(&mut self, events: Vec<InputEvent>) {
        let contents = self.view.contents_mut(TabId(0)).unwrap();
        for ev in events {
            contents.forward_input_event(ev);
        }
        let start = Instant::now();
        loop {
            self.pump_once();
            if self.view.web_contents().input_in_flight() == 0 {
                return;
            }
            assert!(start.elapsed() < TIMEOUT, "input_in_flight never drained");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

#[test]
fn copy_cut_paste_roundtrip_and_password_blocked() {
    let mut h = ClipboardHarness::new(false);
    h.load_html(
        "<!DOCTYPE html>\
         <input id=src value='hello world'>\
         <input id=dst type=email>\
         <input id=pw type=password value='topsecret'>",
    );
    let mods = h.shortcut_mods();

    // Copy "hello" from #src.
    h.eval_string("(() => { const s = document.getElementById('src'); s.focus(); s.setSelectionRange(0, 5); return 'ok'; })()");
    h.send_inputs_and_wait(vec![
        ClipboardHarness::key_event(true, "c", "", mods),
        ClipboardHarness::key_event(false, "c", "", mods),
    ]);
    assert_eq!(h.clipboard.get().as_deref(), Some("hello"));

    // Paste into <input type=email>.
    h.eval_string("(() => { document.getElementById('dst').focus(); return 'ok'; })()");
    h.send_inputs_and_wait(vec![
        ClipboardHarness::key_event(true, "v", "", mods),
        ClipboardHarness::key_event(false, "v", "", mods),
    ]);
    assert_eq!(
        h.eval_string("document.getElementById('dst').value"),
        "hello"
    );

    // Cut "world" from #src -> updates clipboard and deletes from #src.
    h.eval_string("(() => { const s = document.getElementById('src'); s.focus(); s.setSelectionRange(6, 11); return 'ok'; })()");
    h.send_inputs_and_wait(vec![
        ClipboardHarness::key_event(true, "x", "", mods),
        ClipboardHarness::key_event(false, "x", "", mods),
    ]);
    assert_eq!(h.clipboard.get().as_deref(), Some("world"));
    assert_eq!(
        h.eval_string("document.getElementById('src').value"),
        "hello "
    );

    // <input type=password> refuses copy & cut: clipboard stays "world", password intact.
    let writes_before = h.clipboard.writes();
    h.eval_string("(() => { const p = document.getElementById('pw'); p.focus(); p.select(); return 'ok'; })()");
    h.send_inputs_and_wait(vec![
        ClipboardHarness::key_event(true, "c", "", mods),
        ClipboardHarness::key_event(false, "c", "", mods),
        ClipboardHarness::key_event(true, "x", "", mods),
        ClipboardHarness::key_event(false, "x", "", mods),
    ]);
    assert_eq!(h.clipboard.writes(), writes_before);
    assert_eq!(h.clipboard.get().as_deref(), Some("world"));
    assert_eq!(
        h.eval_string("document.getElementById('pw').value"),
        "topsecret"
    );
}

#[test]
fn keydown_prevent_default_never_leaks_clipboard() {
    let mut h = ClipboardHarness::new(true);
    h.clipboard.set("secret-clip-content");
    h.load_html(
        "<!DOCTYPE html>\
         <input id=i>\
         <script>\
         window.log = [];\
         const i = document.getElementById('i');\
         i.addEventListener('keydown', e => { window.log.push('kd:' + e.key); if (e.key === 'v') e.preventDefault(); });\
         i.addEventListener('paste', () => window.log.push('paste'));\
         i.addEventListener('keyup', e => window.log.push('ku:' + e.key));\
         i.focus();\
         </script>",
    );
    let mods = h.shortcut_mods();
    h.send_inputs_and_wait(vec![
        ClipboardHarness::key_event(true, "v", "", mods),
        ClipboardHarness::key_event(false, "v", "", mods),
        ClipboardHarness::key_event(true, "a", "a", Modifiers::NONE),
        ClipboardHarness::key_event(false, "a", "", Modifiers::NONE),
    ]);
    assert_eq!(
        h.clipboard.reads(),
        0,
        "clipboard must never be read when keydown is canceled"
    );
    assert_eq!(
        h.eval_string("JSON.stringify([window.log, document.getElementById('i').value])"),
        r#"[["kd:v","ku:v","kd:a","ku:a"],"a"]"#
    );
}

#[test]
fn paste_followed_immediately_by_keyup_and_enter_preserves_order() {
    let mut h = ClipboardHarness::new(false);
    h.clipboard.set("user@example.com");
    h.load_html(
        "<!DOCTYPE html>\
         <form id=f><input id=i type=email></form>\
         <script>\
         window.log = [];\
         const i = document.getElementById('i');\
         const f = document.getElementById('f');\
         i.addEventListener('keydown', e => window.log.push('kd:' + e.key));\
         i.addEventListener('paste', e => window.log.push('paste:' + e.clipboardData.getData('text/plain')));\
         i.addEventListener('beforeinput', e => window.log.push('bi:' + e.inputType));\
         i.addEventListener('input', e => window.log.push('in:' + e.inputType));\
         i.addEventListener('keyup', e => window.log.push('ku:' + e.key));\
         f.addEventListener('submit', e => { e.preventDefault(); window.log.push('submit:' + i.value); });\
         i.focus();\
         </script>",
    );
    let mods = h.shortcut_mods();
    // 0 ms gap between Ctrl+V down, Ctrl+V up, and Enter down/up.
    h.send_inputs_and_wait(vec![
        ClipboardHarness::key_event(true, "v", "", mods),
        ClipboardHarness::key_event(false, "v", "", mods),
        ClipboardHarness::key_event(true, "Enter", "\r", Modifiers::NONE),
        ClipboardHarness::key_event(false, "Enter", "", Modifiers::NONE),
    ]);
    assert_eq!(
        h.eval_string("JSON.stringify(window.log)"),
        r#"["kd:v","paste:user@example.com","bi:insertFromPaste","in:insertFromPaste","ku:v","kd:Enter","submit:user@example.com","ku:Enter"]"#
    );
}

#[test]
fn large_clipboard_payload_over_64kib_crosses_ipc() {
    let mut h = ClipboardHarness::new(false);
    let large = "X".repeat(MAX_CLIPBOARD_INLINE_BYTES + 12_345);
    assert!(matches!(
        ClipboardPayload::from_utf8_capped(&large),
        ClipboardPayload::Large(_)
    ));
    h.clipboard.set(large.clone());
    h.load_html("<!DOCTYPE html><textarea id=ta></textarea><script>document.getElementById('ta').focus();</script>");
    let mods = h.shortcut_mods();
    h.send_inputs_and_wait(vec![
        ClipboardHarness::key_event(true, "v", "", mods),
        ClipboardHarness::key_event(false, "v", "", mods),
    ]);
    assert_eq!(
        h.eval_string("document.getElementById('ta').value.length"),
        large.len().to_string()
    );
    // Copy the >64 KiB text back out across IPC.
    h.clipboard.set("cleared");
    h.eval_string("(() => { const ta = document.getElementById('ta'); ta.focus(); ta.select(); return 'ok'; })()");
    h.send_inputs_and_wait(vec![
        ClipboardHarness::key_event(true, "c", "", mods),
        ClipboardHarness::key_event(false, "c", "", mods),
    ]);
    assert_eq!(h.clipboard.get().as_deref(), Some(large.as_str()));
}

#[test]
fn forged_zero_token_and_invalid_utf8_bad_message_while_stale_token_ignored() {
    // 1. Stale/unknown non-zero token is tolerantly ignored without killing the renderer.
    let mut h = ClipboardHarness::new(false);
    h.clipboard.set("unchanged");
    h.load_html("<!DOCTYPE html><input id=i value='alive'>");
    let renderer = h.view.web_contents().renderer_id();
    let root = h.view.web_contents().frame_tree().root_local_token();
    h.view.on_contents_event(
        None,
        ContentsEvent::Renderer {
            renderer,
            local_root: Some(root),
            msg: RendererHostMsg::RequestClipboardPaste {
                token: ClipboardToken(9999),
            },
        },
    );
    h.view.on_contents_event(
        None,
        ContentsEvent::Renderer {
            renderer,
            local_root: Some(root),
            msg: RendererHostMsg::WriteClipboard {
                token: ClipboardToken(9999),
                payload: ClipboardPayload::from_utf8_capped("hijack"),
            },
        },
    );
    assert!(!h.view.web_contents().is_crashed());
    assert_eq!(h.clipboard.reads(), 0);
    assert_eq!(h.clipboard.get().as_deref(), Some("unchanged"));

    // 2. Forged zero token triggers BadMessageReason::InvalidClipboardRequest.
    let mut h_zero = ClipboardHarness::new(false);
    h_zero.load_html("<!DOCTYPE html><p>ok</p>");
    let renderer = h_zero.view.web_contents().renderer_id();
    let root = h_zero.view.web_contents().frame_tree().root_local_token();
    h_zero.view.on_contents_event(
        None,
        ContentsEvent::Renderer {
            renderer,
            local_root: Some(root),
            msg: RendererHostMsg::RequestClipboardPaste {
                token: ClipboardToken(0),
            },
        },
    );
    assert!(h_zero.view.web_contents().is_crashed());

    // 3. Invalid UTF-8 bytes in WriteClipboard::Large triggers BadMessageReason::InvalidClipboardRequest.
    let mut h_utf8 = ClipboardHarness::new(false);
    h_utf8.load_html("<!DOCTYPE html><p>ok</p>");
    let renderer = h_utf8.view.web_contents().renderer_id();
    let root = h_utf8.view.web_contents().frame_tree().root_local_token();
    let bad_buf = protocol::BoundedBigBuffer::try_copy_from_slice(&[0xff, 0xfe, 0x80]).unwrap();
    h_utf8.view.on_contents_event(
        None,
        ContentsEvent::Renderer {
            renderer,
            local_root: Some(root),
            msg: RendererHostMsg::WriteClipboard {
                token: ClipboardToken(1),
                payload: ClipboardPayload::Large(bad_buf),
            },
        },
    );
    assert!(h_utf8.view.web_contents().is_crashed());
}

/// A drag out of a fieldset's contents scrolls them, from the legend above them
/// on: they are what scrolls, not the legend.
#[test]
fn a_drag_over_a_fieldsets_legend_scrolls_its_contents() {
    use protocol::input::MouseButton;

    let mut h = ClipboardHarness::new(false);
    h.load_html(
        "<!DOCTYPE html><style>html, body { margin: 0; font: 16px/20px monospace }\
         fieldset { margin: 0; border: 1px solid; padding: 0; width: 200px; height: 100px;\
                    overflow: auto }\
         legend { height: 40px }</style>\
         <fieldset id=box><legend>legend</legend>1<br>2<br>3<br>4<br>5<br>6<br>7<br>8<br>9<br>10\
         </fieldset><script>box.scrollTop = 1000; window.from = box.scrollTop</script>",
    );
    let from: f32 = h.eval_string("window.from").parse().expect("a number");
    assert!(from > 100.0, "{from}");
    let left = MouseButton::Left;
    h.send_inputs_and_wait(vec![
        InputEvent::MouseDown {
            x: 5.0,
            y: 70.0,
            button: left,
            buttons: left.buttons_bit(),
            modifiers: Modifiers::NONE,
            click_count: 1,
        },
        // Inside the fieldset, on its legend.
        InputEvent::MouseMove {
            x: 5.0,
            y: 25.0,
            buttons: left.buttons_bit(),
            modifiers: Modifiers::NONE,
        },
    ]);
    let started = Instant::now();
    let mut at = from;
    while at >= from && started.elapsed() < Duration::from_secs(10) {
        h.pump_once();
        at = h.eval_string("box.scrollTop").parse().expect("a number");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(at < from, "{at}");
}

#[test]
fn general_page_select_all_copy_cursor_and_drag_autoscroll() {
    use protocol::input::MouseButton;
    use protocol::renderer::CursorType;

    let mut h = ClipboardHarness::new(false);
    h.load_html(
        "<!DOCTYPE html><style>\
         html, body { margin: 0; font: 16px/20px monospace; }\
         #box { width: 200px; height: 60px; overflow: auto; border: 1px solid #000; }\
         #ta { width: 200px; height: 40px; font: 16px/20px monospace; }\
         </style>\
         <p id=p1>alpha <span style='user-select:none'>SECRET</span> beta</p>\
         <p style='display:none'>HIDDEN</p>\
         <div id=gap style='height:40px'></div>\
         <div id=ed contenteditable>host text</div>\
         <div id=box>line01<br>line02<br>line03<br>line04<br>line05<br>line06<br>line07<br>line08<br>line09<br>line10</div>\
         <textarea id=ta>t1\nt2\nt3\nt4\nt5\nt6\nt7\nt8\nt9\nt10</textarea>\
         <script>\
         window.selectStarts = 0;\
         document.addEventListener('selectstart', () => { window.selectStarts++; });\
         </script>",
    );
    let mods = h.shortcut_mods();

    // 1. Cmd/Ctrl+A on general page selects body and fires selectstart once.
    h.send_inputs_and_wait(vec![
        ClipboardHarness::key_event(true, "a", "", mods),
        ClipboardHarness::key_event(false, "a", "", mods),
    ]);
    assert_eq!(h.eval_string("window.selectStarts"), "1");
    let sel_text = h.eval_string("getSelection().toString()");
    assert!(sel_text.contains("alpha") && sel_text.contains("beta"));
    assert!(
        !sel_text.contains("SECRET"),
        "must exclude user-select:none"
    );
    assert!(!sel_text.contains("HIDDEN"), "must exclude display:none");

    // 2. Cmd/Ctrl+A again while already non-collapsed does NOT fire selectstart again.
    h.send_inputs_and_wait(vec![
        ClipboardHarness::key_event(true, "a", "", mods),
        ClipboardHarness::key_event(false, "a", "", mods),
    ]);
    assert_eq!(h.eval_string("window.selectStarts"), "1");

    // 3. Cmd/Ctrl+C copies layout-aware general-page Selection.toString().
    h.send_inputs_and_wait(vec![
        ClipboardHarness::key_event(true, "c", "", mods),
        ClipboardHarness::key_event(false, "c", "", mods),
    ]);
    let copied = h.clipboard.get().expect("general page copied");
    assert!(copied.contains("alpha") && copied.contains("beta"));
    assert!(!copied.contains("SECRET"));
    assert!(!copied.contains("HIDDEN"));

    // 4. Cmd/Ctrl+A inside contenteditable selects only that editing host.
    h.eval_string("(() => { getSelection().removeAllRanges(); document.getElementById('ed').focus(); return 'ok'; })()");
    h.send_inputs_and_wait(vec![
        ClipboardHarness::key_event(true, "a", "", mods),
        ClipboardHarness::key_event(false, "a", "", mods),
    ]);
    assert_eq!(h.eval_string("getSelection().toString()"), "host text");

    // 5. Dragging from text onto empty whitespace gap keeps the I-beam cursor until MouseUp.
    let p1_rect = h.eval_string("(() => { const r = p1.getBoundingClientRect(); return `${r.left},${r.top},${r.height}`; })()");
    let parts: Vec<f32> = p1_rect.split(',').map(|s| s.parse().unwrap()).collect();
    let gap_rect = h.eval_string("(() => { const r = gap.getBoundingClientRect(); return `${r.left + 10},${r.top + 20}`; })()");
    let gap_parts: Vec<f32> = gap_rect.split(',').map(|s| s.parse().unwrap()).collect();
    h.send_inputs_and_wait(vec![
        InputEvent::MouseDown {
            x: parts[0] + 4.0,
            y: parts[1] + parts[2] * 0.5,
            button: MouseButton::Left,
            buttons: MouseButton::Left.buttons_bit(),
            modifiers: Modifiers::NONE,
            click_count: 1,
        },
        InputEvent::MouseMove {
            x: gap_parts[0],
            y: gap_parts[1],
            buttons: MouseButton::Left.buttons_bit(),
            modifiers: Modifiers::NONE,
        },
    ]);
    assert_eq!(
        h.view.web_contents().cursor(),
        CursorType::IBeam,
        "drag selection over whitespace must keep I-beam cursor"
    );
    h.send_inputs_and_wait(vec![InputEvent::MouseUp {
        x: gap_parts[0],
        y: gap_parts[1],
        button: MouseButton::Left,
        buttons: 0,
        modifiers: Modifiers::NONE,
        click_count: 1,
    }]);
    assert_eq!(
        h.view.web_contents().cursor(),
        CursorType::Pointer,
        "releasing drag over whitespace must restore pointer cursor"
    );

    // 6. 50 ms drag autoscroll inside general-page `overflow: auto` container.
    let box_rect = h.eval_string("(() => { const r = box.getBoundingClientRect(); return `${r.left},${r.top},${r.bottom}`; })()");
    let bp: Vec<f32> = box_rect.split(',').map(|s| s.parse().unwrap()).collect();
    h.send_inputs_and_wait(vec![
        InputEvent::MouseDown {
            x: bp[0] + 10.0,
            y: bp[1] + 10.0,
            button: MouseButton::Left,
            buttons: MouseButton::Left.buttons_bit(),
            modifiers: Modifiers::NONE,
            click_count: 1,
        },
        InputEvent::MouseMove {
            x: bp[0] + 10.0,
            y: bp[2] + 40.0,
            buttons: MouseButton::Left.buttons_bit(),
            modifiers: Modifiers::NONE,
        },
    ]);
    let wait_start = Instant::now();
    let mut box_scrolled = 0.0f32;
    let mut box_sel = String::new();
    while wait_start.elapsed() < Duration::from_secs(2) {
        h.pump_once();
        box_scrolled = h.eval_string("box.scrollTop").parse().unwrap_or(0.0);
        box_sel = h.eval_string("getSelection().toString()");
        if box_scrolled > 20.0 && box_sel.contains("line05") {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        box_scrolled > 20.0 && box_sel.contains("line05"),
        "drag outside overflow container must keep autoscrolling and extending selection (scrollTop={box_scrolled}, sel={box_sel:?})"
    );
    h.send_inputs_and_wait(vec![InputEvent::MouseUp {
        x: bp[0] + 10.0,
        y: bp[2] + 40.0,
        button: MouseButton::Left,
        buttons: 0,
        modifiers: Modifiers::NONE,
        click_count: 1,
    }]);

    // 7. 50 ms drag autoscroll inside `<textarea>`.
    let ta_rect = h.eval_string("(() => { const r = ta.getBoundingClientRect(); return `${r.left},${r.top},${r.bottom}`; })()");
    let tp: Vec<f32> = ta_rect.split(',').map(|s| s.parse().unwrap()).collect();
    h.send_inputs_and_wait(vec![
        InputEvent::MouseDown {
            x: tp[0] + 10.0,
            y: tp[1] + 10.0,
            button: MouseButton::Left,
            buttons: MouseButton::Left.buttons_bit(),
            modifiers: Modifiers::NONE,
            click_count: 1,
        },
        InputEvent::MouseMove {
            x: tp[0] + 10.0,
            y: tp[2] + 40.0,
            buttons: MouseButton::Left.buttons_bit(),
            modifiers: Modifiers::NONE,
        },
    ]);
    let wait_start = Instant::now();
    let mut ta_scrolled = 0.0f32;
    let mut ta_end: usize = 0;
    while wait_start.elapsed() < Duration::from_secs(2) {
        h.pump_once();
        ta_scrolled = h.eval_string("ta.scrollTop").parse().unwrap_or(0.0);
        ta_end = h.eval_string("ta.selectionEnd").parse().unwrap_or(0);
        if ta_scrolled > 20.0 && ta_end >= 12 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        ta_scrolled > 20.0 && ta_end >= 12,
        "drag outside textarea must keep autoscrolling and extending selection (scrollTop={ta_scrolled}, selectionEnd={ta_end})"
    );
    h.send_inputs_and_wait(vec![InputEvent::MouseUp {
        x: tp[0] + 10.0,
        y: tp[2] + 40.0,
        button: MouseButton::Left,
        buttons: 0,
        modifiers: Modifiers::NONE,
        click_count: 1,
    }]);
}

#[test]
fn cross_shadow_mouse_drag_and_copy() {
    use protocol::input::MouseButton;

    let mut h = ClipboardHarness::new(false);
    let mods = h.shortcut_mods();
    h.load_html(
        r##"<!DOCTYPE html>
<style>html, body { margin: 0; font: 16px/20px monospace; } div { margin: 0; }</style>
<div id="row">AB<span id="openHost"></span>CD<span id="closedHost"></span>EF</div>
<script>
const oh = document.getElementById('openHost').attachShadow({ mode: 'open' });
oh.innerHTML = '<span>12</span>';
const ch = document.getElementById('closedHost').attachShadow({ mode: 'closed' });
ch.innerHTML = '<span>34</span>';
</script>"##,
    );
    let rect = h.eval_string("(() => { const r = row.getBoundingClientRect(); return `${r.left},${r.top},${r.right}`; })()");
    let p: Vec<f32> = rect.split(',').map(|s| s.parse().unwrap()).collect();
    h.clipboard.set("initial");
    h.send_inputs_and_wait(vec![
        InputEvent::MouseDown {
            x: p[0] + 1.0,
            y: p[1] + 10.0,
            button: MouseButton::Left,
            buttons: MouseButton::Left.buttons_bit(),
            modifiers: Modifiers::NONE,
            click_count: 1,
        },
        InputEvent::MouseMove {
            x: p[2] - 1.0,
            y: p[1] + 10.0,
            buttons: MouseButton::Left.buttons_bit(),
            modifiers: Modifiers::NONE,
        },
        InputEvent::MouseUp {
            x: p[2] - 1.0,
            y: p[1] + 10.0,
            button: MouseButton::Left,
            buttons: 0,
            modifiers: Modifiers::NONE,
            click_count: 1,
        },
        ClipboardHarness::key_event(true, "c", "", mods),
        ClipboardHarness::key_event(false, "c", "", mods),
    ]);
    assert_eq!(h.clipboard.get().as_deref(), Some("AB12CD34EF"));
}

#[test]
fn contenteditable_editing_beforeinput_cut_paste_and_atomic_protection() {
    let mut h = ClipboardHarness::new(false);
    let mods = h.shortcut_mods();
    let word_mods = Modifiers {
        ctrl: true,
        ..Modifiers::NONE
    };
    let shift = Modifiers {
        shift: true,
        ..Modifiers::NONE
    };

    h.load_html(
        r##"<!DOCTYPE html>
<style>html, body { margin: 0; font: 16px/20px monospace; }</style>
<div id="ed" contenteditable="true"></div>
<div id="rich" contenteditable="true"><p id="p1"><b>hello</b></p></div>
<div id="headingHost" contenteditable="true"><h1>Title</h1></div>
<div id="listHost" contenteditable="true"><ul><li>one</li><li><br></li><li>two</li></ul></div>
<div id="atomHost" contenteditable="true">ab<span id="atom" contenteditable="false">LOCKED</span>cd</div>
<div id="plainNormal" contenteditable="plaintext-only">ab</div>
<div id="plainPre" contenteditable="plaintext-only" style="white-space: pre-wrap">ab</div>
<div id="cutHost" contenteditable="true"><p>first</p><p>second</p></div>
<div id="linkHost" contenteditable="true"><a id="edLink" href="#navigated">link</a></div>
<script>
window.events = [];
window.cancelNextBeforeInput = false;
window.lastBeforeInput = null;
window.dtDuringPaste = null;
window.dtAfterPaste = null;
document.addEventListener('beforeinput', (e) => {
  const ranges = e.getTargetRanges();
  window.lastBeforeInput = e;
  window.events.push({
    kind: 'beforeinput',
    type: e.inputType,
    data: e.data,
    hasDt: e.dataTransfer !== null,
    dtText: e.dataTransfer ? e.dataTransfer.getData('text/plain') : null,
    rangesLen: ranges.length,
    r0: ranges[0] ? [ranges[0].startOffset, ranges[0].endOffset, ranges[0].collapsed] : null,
  });
  if (e.inputType === 'insertFromPaste' && e.dataTransfer) {
    window.dtDuringPaste = e.dataTransfer.getData('text/plain');
  }
  if (window.cancelNextBeforeInput) {
    window.cancelNextBeforeInput = false;
    e.preventDefault();
  }
});
document.addEventListener('input', (e) => {
  window.events.push({
    kind: 'input',
    type: e.inputType,
    data: e.data,
    hasDt: e.dataTransfer !== null,
    rangesLen: e.getTargetRanges().length,
  });
});
</script>"##,
    );

    let type_char = |ch: &str| {
        vec![
            ClipboardHarness::key_event(true, ch, ch, Modifiers::NONE),
            ClipboardHarness::key_event(false, ch, "", Modifiers::NONE),
        ]
    };
    let key = |k: &str, text: &str, m: Modifiers| {
        vec![
            ClipboardHarness::key_event(true, k, text, m),
            ClipboardHarness::key_event(false, k, "", m),
        ]
    };

    // 1. Typing + NBSP edge protection + automatic interior space restoration + cancelable beforeinput.
    h.eval_string("(() => { ed.focus(); getSelection().collapse(ed, 0); return 'ok'; })()");
    h.send_inputs_and_wait(type_char("a"));
    h.send_inputs_and_wait(type_char(" "));
    assert_eq!(
        h.eval_string("JSON.stringify(ed.textContent)"),
        "\"a\u{00A0}\""
    );
    // Trusted beforeinput getTargetRanges() returns [] after dispatch completes.
    assert_eq!(
        h.eval_string("String(window.lastBeforeInput.getTargetRanges().length)"),
        "0"
    );
    h.send_inputs_and_wait(type_char("b"));
    assert_eq!(
        h.eval_string("JSON.stringify(ed.textContent)"),
        "\"a b\"",
        "typing visible char after trailing NBSP must restore regular ASCII space"
    );
    // Double space preserves both spaces with NBSP + space.
    h.send_inputs_and_wait(type_char(" "));
    h.send_inputs_and_wait(type_char(" "));
    h.send_inputs_and_wait(type_char("c"));
    assert_eq!(
        h.eval_string("JSON.stringify(ed.textContent)"),
        "\"a b\u{00A0} c\""
    );
    // Canceling beforeinput blocks mutation and suppresses `input`.
    h.eval_string(
        "(() => { window.events = []; window.cancelNextBeforeInput = true; return 'ok'; })()",
    );
    h.send_inputs_and_wait(type_char("Z"));
    assert_eq!(
        h.eval_string("JSON.stringify(ed.textContent)"),
        "\"a b\u{00A0} c\""
    );
    assert_eq!(h.eval_string("String(window.events.length)"), "1");
    assert_eq!(
        h.eval_string("JSON.stringify([window.events[0].kind, window.events[0].type, window.events[0].rangesLen])"),
        "[\"beforeinput\",\"insertText\",1]"
    );

    // 2. Shift+Enter (`insertLineBreak`) inserts `<br>` + placeholder `<br>`, and typing removes placeholder.
    h.eval_string("(() => { window.events = []; return 'ok'; })()");
    h.send_inputs_and_wait(key("Enter", "\r", shift));
    assert_eq!(
        h.eval_string("ed.querySelectorAll('br').length.toString()"),
        "2"
    );
    assert_eq!(
        h.eval_string("JSON.stringify(window.events.map(e => [e.kind, e.type, e.rangesLen]))"),
        "[[\"beforeinput\",\"insertLineBreak\",1],[\"input\",\"insertLineBreak\",0]]"
    );
    h.send_inputs_and_wait(type_char("x"));
    assert_eq!(
        h.eval_string("ed.innerHTML"),
        "a b&nbsp; c<br>x",
        "typing after Shift+Enter must consume the trailing placeholder <br>"
    );

    // 3. Enter inside `<p id=p1><b>hel|lo</b></p>` splits inline & block without duplicating id,
    //    and Backspace at start of second `<p>` merges them back!
    h.eval_string("(() => { rich.focus(); getSelection().collapse(p1.firstChild.firstChild, 3); return 'ok'; })()");
    h.send_inputs_and_wait(key("Enter", "\r", Modifiers::NONE));
    assert_eq!(
        h.eval_string("rich.innerHTML"),
        "<p id=\"p1\"><b>hel</b></p><p><b>lo</b></p>"
    );
    h.send_inputs_and_wait(key("Backspace", "", Modifiers::NONE));
    assert_eq!(
        h.eval_string("rich.innerHTML"),
        "<p id=\"p1\"><b>hel</b><b>lo</b></p>"
    );
    // Word deletion (`Ctrl+Backspace`) reports non-collapsed targetRange and deletes word.
    h.eval_string("(() => { window.events = []; rich.innerHTML = '<p>hello world</p>'; getSelection().collapse(rich.firstChild.firstChild, 11); return 'ok'; })()");
    h.send_inputs_and_wait(key("Backspace", "", word_mods));
    assert_eq!(
        h.eval_string("JSON.stringify(rich.textContent)"),
        "\"hello\u{00A0}\""
    );
    assert_eq!(
        h.eval_string("JSON.stringify([window.events[0].type, window.events[0].r0])"),
        "[\"deleteWordBackward\",[6,11,false]]"
    );

    // 4. Enter at end of `<h1>` creates a `<div>`, and Enter in empty `<li>` exits the list.
    h.eval_string("(() => { headingHost.focus(); getSelection().collapse(headingHost.firstChild.firstChild, 5); return 'ok'; })()");
    h.send_inputs_and_wait(key("Enter", "\r", Modifiers::NONE));
    assert_eq!(
        h.eval_string("headingHost.innerHTML"),
        "<h1>Title</h1><div><br></div>"
    );
    h.eval_string("(() => { listHost.focus(); getSelection().collapse(listHost.querySelectorAll('li')[1], 0); return 'ok'; })()");
    h.send_inputs_and_wait(key("Enter", "\r", Modifiers::NONE));
    assert_eq!(
        h.eval_string("listHost.innerHTML"),
        "<ul><li>one</li></ul><div><br></div><ul><li>two</li></ul>"
    );

    // 5. `contenteditable="false"` atomic deletion (whole span removed, never mutated internally).
    h.eval_string("(() => { atomHost.focus(); getSelection().collapse(atomHost.lastChild, 0); return 'ok'; })()");
    h.send_inputs_and_wait(key("Backspace", "", Modifiers::NONE));
    assert_eq!(h.eval_string("atomHost.innerHTML"), "abcd");

    // 6. `plaintext-only` Enter: `<br>` in `white-space: normal`, `\n` in `white-space: pre-wrap`.
    h.eval_string("(() => { plainNormal.focus(); getSelection().collapse(plainNormal.firstChild, 1); return 'ok'; })()");
    h.send_inputs_and_wait(key("Enter", "\r", Modifiers::NONE));
    assert_eq!(h.eval_string("plainNormal.innerHTML"), "a<br>b");

    h.eval_string("(() => { plainPre.focus(); getSelection().collapse(plainPre.firstChild, 1); return 'ok'; })()");
    h.send_inputs_and_wait(key("Enter", "\r", Modifiers::NONE));
    assert_eq!(h.eval_string("plainPre.innerHTML"), "a\nb");

    // 7. Cut across paragraphs (`deleteByCut`) copies rendered text, deletes & merges paragraphs.
    h.clipboard.set("stale");
    h.eval_string("(() => { window.events = []; cutHost.focus(); const r = document.createRange(); r.setStart(cutHost.firstChild.firstChild, 2); r.setEnd(cutHost.lastChild.firstChild, 3); const s = getSelection(); s.removeAllRanges(); s.addRange(r); return 'ok'; })()");
    h.send_inputs_and_wait(key("x", "", mods));
    assert_eq!(h.clipboard.get().as_deref(), Some("rst\n\nsec"));
    assert_eq!(h.eval_string("cutHost.innerHTML"), "<p>fiond</p>");
    assert_eq!(
        h.eval_string("JSON.stringify(window.events.map(e => [e.kind, e.type, e.rangesLen]))"),
        "[[\"beforeinput\",\"deleteByCut\",1],[\"input\",\"deleteByCut\",0]]"
    );

    // 8. Paste multi-line into `contenteditable="true"` (`data === null`, ReadOnly -> Protected `dataTransfer`)
    //    vs `plaintext-only` (`data === text`, `dataTransfer === null`).
    h.clipboard.set("L1\r\nL2");
    h.eval_string("(() => { window.events = []; window.dtDuringPaste = null; cutHost.focus(); getSelection().collapse(cutHost.firstChild.firstChild, 2); return 'ok'; })()");
    h.send_inputs_and_wait(key("v", "", mods));
    assert_eq!(
        h.eval_string("cutHost.innerHTML"),
        "<p>fiL1</p><p>L2ond</p>"
    );
    assert_eq!(
        h.eval_string("JSON.stringify([window.events[0].data, window.events[0].hasDt, window.dtDuringPaste, window.lastBeforeInput.dataTransfer.getData('text/plain'), window.events[1].data])"),
        "[null,true,\"L1\\nL2\",\"\",null]"
    );

    h.eval_string("(() => { window.events = []; plainPre.focus(); getSelection().collapse(plainPre.firstChild, 0); return 'ok'; })()");
    h.send_inputs_and_wait(key("v", "", mods));
    assert_eq!(h.eval_string("plainPre.innerHTML"), "L1\nL2a\nb");
    assert_eq!(
        h.eval_string(
            "JSON.stringify([window.events[0].data, window.events[0].hasDt, window.events[1].data])"
        ),
        "[\"L1\\nL2\",false,\"L1\\nL2\"]"
    );

    // 9. Enter on a focused editable `<a href>` edits instead of navigating the link.
    h.eval_string(
        "(() => { getSelection().collapse(edLink.firstChild, 2); edLink.focus(); return 'ok'; })()",
    );
    assert_eq!(h.eval_string("document.activeElement.id"), "edLink");
    h.send_inputs_and_wait(key("Enter", "\r", Modifiers::NONE));
    assert_eq!(h.eval_string("location.hash"), "");
    assert_eq!(
        h.eval_string("linkHost.innerHTML"),
        "<a id=\"edLink\" href=\"#navigated\">li</a><div><a href=\"#navigated\">nk</a></div>"
    );
}
