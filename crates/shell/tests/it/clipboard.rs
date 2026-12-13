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

use base::AtomicSequenceNumber;
use browser::{
    ContentsEvent, NetworkContextParams, RenderProcessHosts, RendererFlags, WebContents,
};
use crossbeam_channel::{Receiver, unbounded};
use gfx::Size;
use protocol::TabId;
use protocol::input::{ClipboardToken, InputEvent, KeyboardEvent, Modifiers};
use protocol::renderer::{ClipboardPayload, MAX_CLIPBOARD_INLINE_BYTES, RendererHostMsg};
use protocol::viz::{BeginFrameObserver, CompositorFrameSinkMsg, FrameSinkId, VizMsg};
use protocol::webdriver::{WebDriverCommand, WebDriverValue};
use shell::browser_view::BrowserView;
use ui::Clipboard;
use viz::BeginFrameSource;

const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
struct TrackedState {
    text: Option<String>,
    reads: usize,
    writes: usize,
}

#[derive(Clone, Default)]
struct TrackedClipboard(Rc<RefCell<TrackedState>>);

impl TrackedClipboard {
    fn set(&self, text: impl Into<String>) {
        self.0.borrow_mut().text = Some(text.into());
    }

    fn get(&self) -> Option<String> {
        self.0.borrow().text.clone()
    }

    fn reads(&self) -> usize {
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

    fn write(&mut self, text: &str) {
        let mut s = self.0.borrow_mut();
        s.writes += 1;
        s.text = Some(text.to_owned());
    }
}

struct ClipboardHarness {
    view: BrowserView,
    host: Receiver<(Option<TabId>, ContentsEvent)>,
    viz: Receiver<VizMsg>,
    begin_frames: BeginFrameSource,
    clients: HashMap<FrameSinkId, BeginFrameObserver>,
    clipboard: TrackedClipboard,
    next_wd_id: u64,
    frame_time: f64,
    mac: bool,
}

impl ClipboardHarness {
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
                wait_for_all_pipeline_stages_before_draw: true,
                automation: true,
                user_agent: browser::user_agent(),
                system_colors: gfx::SystemColors::DEFAULT,
                num_raster_threads: Some(1),
                num_style_threads: None,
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
            contents.begin_frame_observer(),
        ));
        let clipboard = TrackedClipboard::default();
        let mut view = BrowserView::new(
            contents,
            hosts,
            viz_tx,
            None,
            true,
            Box::new(clipboard.clone()),
        );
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
        }
    }

    fn pump_once(&mut self) -> Vec<(TabId, RendererHostMsg)> {
        while let Ok(msg) = self.viz.try_recv() {
            match msg {
                VizMsg::RegisterFrameSinkId(sink, observer) => {
                    let obs = observer.clone();
                    self.clients.insert(sink, observer);
                    self.begin_frames
                        .add_client(sink, Box::new(move |args| obs.on_begin_frame(args)));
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
                        client.on_pixels_returned(mailbox);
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
        static NEXT_DIR: AtomicSequenceNumber<u64> = AtomicSequenceNumber::<u64>::new();
        let dir = std::env::temp_dir().join(format!(
            "machopo-clipboard-{}-{}",
            std::process::id(),
            NEXT_DIR.get_next()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("index.html");
        std::fs::write(&file, html).unwrap();
        let url = url::Url::from_file_path(&file).unwrap().to_string();

        let nav_id = self
            .view
            .update_contents(TabId(0), |contents, hosts| {
                contents.navigate(hosts, &url);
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

    fn shortcut_mods(&self) -> Modifiers {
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

    fn key_event(down: bool, key: &str, text: &str, modifiers: Modifiers) -> InputEvent {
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

    fn send_inputs_and_wait(&mut self, events: Vec<InputEvent>) {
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
