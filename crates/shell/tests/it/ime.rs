//! End-to-end cross-process IME and macOS shortcut routing tests
//! (`BrowserView`, `WebContents`, `InputRouter`, and renderer):
//! `UpdateTextInputState`, `BrowserView::ime_area()` window coordinates,
//! `<input type="password">` IME disablement, `ime_preedit`/`ime_commit`
//! `CompositionEvent` delivery, and macOS `Cmd+ArrowLeft` moving the caret
//! inside `<input>` without triggering browser Back navigation.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use base::AtomicSequenceNumber;
use browser::{
    ContentsEvent, NetworkContextParams, RenderProcessHosts, RendererFlags, WebContents,
};
use crossbeam_channel::{Receiver, unbounded};
use gfx::Size;
use protocol::TabId;
use protocol::renderer::RendererHostMsg;
use protocol::viz::{BeginFrameObserver, CompositorFrameSinkMsg, FrameSinkId, VizMsg};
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
    clients: HashMap<FrameSinkId, BeginFrameObserver>,
    next_wd_id: u64,
    frame_time: f64,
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
            contents.frame_sink_process(),
            contents.begin_frame_observer(),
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
        }
    }

    fn pump_once(&mut self) -> Vec<(TabId, RendererHostMsg)> {
        while let Ok(msg) = self.viz.try_recv() {
            match msg {
                VizMsg::RegisterFrameSinkId(sink, _, observer) => {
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

    fn write_html_file(html: &str) -> String {
        static NEXT_DIR: AtomicSequenceNumber<u64> = AtomicSequenceNumber::<u64>::new();
        let dir = std::env::temp_dir().join(format!(
            "machopo-ime-{}-{}",
            std::process::id(),
            NEXT_DIR.get_next()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("index.html");
        std::fs::write(&file, html).unwrap();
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
    let url = ImeHarness::write_html_file(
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
    let page1 = ImeHarness::write_html_file("<!doctype html><body><p id=p>page-one</p></body>");
    let page2 =
        ImeHarness::write_html_file("<!doctype html><body><input id=i value='hello world'></body>");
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
    let url = ImeHarness::write_html_file(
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
