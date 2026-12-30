//! A browser window without the window: the `BrowserView` with a real tab,
//! its frames and the tab's drawn by Viz on the GPU into a texture read
//! back from, driven by the calls `window` makes for winit's events. Pages
//! come from a local test server.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::site_per_process::{begin_frames_to, viz_tells_the_browser};
use base::AtomicSequenceNumber;
use browser::{
    ContentsEvent, ExternalProtocolHandler, NetworkContextParams, RenderProcessHosts, WebContents,
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use gfx::{Color, PointF, Rect, RectF, Size};
use net::test_server::{Route, TestServer};
use protocol::TabId;
use protocol::input::{MouseButton, ScrollDelta};
use protocol::renderer::{CursorType, RendererHostMsg};
use protocol::viz::VizHostMsg;
use protocol::viz::{
    BeginFrameArgs, CompositorFrameSinkClientMsg, CompositorFrameSinkMsg, CopyOutputRequestId,
    CopyOutputResult, DEFAULT_BEGIN_FRAME_INTERVAL_MS, FrameSinkId, VizMsg,
};
use shell::browser_view::{BROWSER_FRAME_SINK, BrowserView, TabFactory, UiFrameSinkEvent};
use shell::browser_view_layout::{tab_strip_height, toolbar_height};
use shell::chrome::{self, CustomLayout, UiLayout, UiState, WebViewSlot, WebViewSlotProps};
use shell::dialog::DialogId;
use shell::external_protocols::PretendApplications;
use shell::omnibox::Clipboard;
use shell::popup_bubble::PopupIndicator;
use shell::tab_strip::TabStrip;
use shell::theme::ColorMode;
use shell::{tab_strip, toolbar};
use viz::{BeginFrameSource, Display, GpuSharedImages, WgpuRenderer};
use winit::keyboard::{Key, ModifiersState, NamedKey};

const TIMEOUT: Duration = Duration::from_secs(30);
const TOOLBAR: [u8; 4] = [241, 243, 244, 255];
const TAB_STRIP: [u8; 4] = [222, 225, 230, 255];
const HOVERED_TAB: [u8; 4] = [232, 234, 237, 255];
/// Where the toolbar starts, under the tab strip, CSS px.
const TOOLBAR_Y: f32 = tab_strip::HEIGHT;
/// Where the page starts, CSS px.
const TOP: f32 = tab_strip::HEIGHT + toolbar::HEIGHT;
const GREEN: [u8; 4] = [0, 128, 0, 255];
const SIDEBAR: [u8; 4] = [241, 243, 244, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const RED: [u8; 4] = [255, 0, 0, 255];
/// The tab of a second web view.
const SECOND: TabId = TabId(1);

#[derive(Clone, Default)]
struct SharedClipboard(Rc<RefCell<Option<String>>>);

impl Clipboard for SharedClipboard {
    fn read(&mut self) -> Option<String> {
        self.0.borrow().clone()
    }
    fn write(&mut self, text: &str) -> bool {
        *self.0.borrow_mut() = Some(text.to_owned());
        true
    }
}

struct Window {
    view: BrowserView,
    host: Receiver<(Option<TabId>, ContentsEvent)>,
    host_tx: Sender<(Option<TabId>, ContentsEvent)>,
    viz: Receiver<VizMsg>,
    viz_tx: Sender<VizMsg>,
    /// The renderers' `BeginFrame`s, sent back to back as Viz messages are
    /// read (not from another thread: a frame must be readable as soon as
    /// the message that follows it on the host channel is). The tabs'
    /// sinks come and go as Viz messages, as `BrowserWindow`'s do.
    begin_frames: BeginFrameSource,
    /// The tabs the view closed, in order.
    closed: Rc<RefCell<Vec<TabId>>>,
    frame_time: f64,
    display: Display<WgpuRenderer>,
    /// Each client, for what Viz tells it besides its `BeginFrame`s.
    clients: HashMap<FrameSinkId, protocol::viz::FrameSinkClient>,
    /// The clients whose first frame has come, as Viz tells each once.
    /// How many shared images the browser's own compositor made.
    toolbar_images: usize,
    /// How many surfaces the browser's last frame had, and how long it waits
    /// for them.
    embedded: (usize, u32),
    /// Receives each `BeginFrame` Viz issues for `BROWSER_FRAME_SINK`.
    ui_begin_frames: Receiver<BeginFrameArgs>,
    /// Receives one signal each time Viz tells `BROWSER_FRAME_SINK` its
    /// shared images are gone.
    ui_context_lost: Receiver<()>,
    clipboard: SharedClipboard,
}

impl Window {
    /// `size` in physical px, at `scale`. The toolbar's tiles and the
    /// tabs' go onto the GPU device Viz draws with (shared images).
    fn open(size: Size, scale: f32) -> Self {
        let images = GpuSharedImages::new();
        let (viz_tx, viz) = unbounded::<VizMsg>();
        let (host_tx, host) = unbounded();
        let mut hosts = RenderProcessHosts::new();
        let web_contents = start_contents(&mut hosts, TabId(0), &viz_tx, &host_tx);
        let closed = Rc::default();
        let clipboard = SharedClipboard::default();
        let (ui_bf_tx, ui_begin_frames) = unbounded();
        let (ui_lost_tx, ui_context_lost) = unbounded();
        let mut view = BrowserView::new_with_ui_frame_sink(
            web_contents,
            hosts,
            viz_tx.clone(),
            true,
            Box::new(clipboard.clone()),
            Box::new(move |event| {
                let _ = match event {
                    UiFrameSinkEvent::BeginFrame(args) => ui_bf_tx.send(args).is_ok(),
                    UiFrameSinkEvent::ContextLost => ui_lost_tx.send(()).is_ok(),
                };
            }),
        );
        view.set_mac(true);
        view.set_tab_factory(Box::new(TestTabs {
            viz: viz_tx.clone(),
            host: host_tx.clone(),
            closed: Rc::clone(&closed),
        }));
        view.resize(size, scale);
        Self {
            view,
            host,
            host_tx,
            viz,
            viz_tx,
            begin_frames: BeginFrameSource::new(),
            closed,
            frame_time: 0.0,
            display: Display::new(
                WgpuRenderer::offscreen(size, images).expect("an adapter"),
                BROWSER_FRAME_SINK,
            ),
            clients: HashMap::new(),
            toolbar_images: 0,
            embedded: (0, 0),
            ui_begin_frames,
            ui_context_lost,
            clipboard,
        }
    }

    /// A window 400 x 300 CSS px at `scale`, laid out `SideBySide`: the
    /// tab showing `first`, and a second web view `second`, both loaded.
    fn side_by_side(scale: f32, overlap: bool, first: &str, second: &str) -> Self {
        let mut window = Self::open(window_size(scale), scale);
        window.view.set_layout(Some(side_by_side_layout(overlap)));
        window.load(first);
        let contents = start_contents(
            window.view.hosts_mut(),
            SECOND,
            &window.viz_tx,
            &window.host_tx,
        );
        window.view.add_web_view(contents);
        let latest = window
            .view
            .update_contents(SECOND, |contents, hosts| {
                contents.navigate(hosts, second);
                contents.latest_navigation_id()
            })
            .unwrap();
        window.until_from(|tab, msg| {
            tab == SECOND
                && matches!(msg, RendererHostMsg::DidFinishLoad { navigation_id, .. } if *navigation_id == latest)
        });
        window.until_drawn(SECOND);
        window
    }

    /// Where `side_by_side_layout` puts the web views in this window,
    /// physical px: the first under the toolbar, as wide as half the window
    /// less 9 (or more 50, with `overlap`), the second from 1 past the
    /// half and 31 lower, both to the window's bottom.
    fn web_views(&self, overlap: bool) -> (Rect, Rect) {
        let scale = self.view.scale();
        let size = window_size(scale);
        let chrome = tab_strip_height(scale) + toolbar_height(scale);
        let half = size.width / 2;
        let first_width = if overlap { half + 50 } else { half - 9 };
        let top = chrome + 31;
        (
            Rect::new(0, chrome as i32, first_width, size.height - chrome),
            Rect::new(
                half as i32 + 1,
                top as i32,
                size.width - half - 1,
                size.height - top,
            ),
        )
    }

    /// The text of `tab`'s `#out` now.
    fn out_of(&mut self, tab: TabId) -> String {
        static QUERIES: AtomicSequenceNumber<u64> = AtomicSequenceNumber::<u64>::new();
        let id = QUERIES.get_next();
        let probe = protocol::webdriver::WebDriverCommand::Probe {
            selector: "#out".into(),
        };
        self.view
            .contents_mut(tab)
            .unwrap()
            .webdriver(id, None, probe)
            .expect("sent");
        let mut text = None;
        while text.is_none() {
            // The renderer numbers it its way: the contents gives it back
            // by `id`.
            self.until_from(|from, msg| {
                from == tab && matches!(msg, RendererHostMsg::WebDriverReply { .. })
            });
            for (of, result) in self
                .view
                .contents_mut(tab)
                .unwrap()
                .take_webdriver_replies()
            {
                if of == id
                    && let Ok(protocol::webdriver::WebDriverValue::Object(properties)) = result
                {
                    text = properties
                        .into_iter()
                        .find_map(|(name, value)| match value {
                            protocol::webdriver::WebDriverValue::String(text) if name == "text" => {
                                Some(text)
                            }
                            _ => None,
                        });
                }
            }
        }
        text.expect("#out")
    }

    /// Until `tab`'s `#out` says `expected`.
    fn until_out(&mut self, tab: TabId, expected: &str) {
        let start = Instant::now();
        loop {
            let text = self.out_of(tab);
            if text == expected {
                return;
            }
            assert!(
                start.elapsed() < TIMEOUT,
                "{tab:?} says {text:?}, not {expected:?}"
            );
        }
    }

    /// Until `tab` asks for a cursor.
    fn until_cursor_from(&mut self, tab: TabId) {
        self.until_from(|from, msg| from == tab && matches!(msg, RendererHostMsg::SetCursor(_)));
    }

    /// Until the window's pixel at `(x, y)` is `color`, drawing the frames
    /// that come meanwhile.
    fn until_pixel(&mut self, x: u32, y: u32, color: [u8; 4]) {
        let start = Instant::now();
        while self.try_pixel(x, y) != Some(color) {
            assert!(start.elapsed() < TIMEOUT, "({x}, {y}) turns {color:?}");
            self.send_begin_frames();
            if let Ok(msg) = self.viz.recv_timeout(Duration::from_millis(5)) {
                self.viz_message(msg);
            }
            while let Ok((tab, event)) = self.host.try_recv() {
                self.view.on_contents_event(tab, event);
            }
        }
        // `self.try_pixel` draws any frame that arrived since the last iteration,
        // which may have queued `FirstFrame` on `self.host`.
        while let Ok((tab, event)) = self.host.try_recv() {
            self.view.on_contents_event(tab, event);
        }
    }

    /// Hands the renderer's messages to the view until `done` picks one,
    /// handling Viz's meanwhile (the renderer waits for `BeginFrame`s).
    fn until(&mut self, mut done: impl FnMut(&RendererHostMsg) -> bool) {
        self.until_from(|_, msg| done(msg));
    }

    /// [`until`](Self::until), knowing whose renderer each message is from.
    fn until_from(&mut self, mut done: impl FnMut(TabId, &RendererHostMsg) -> bool) {
        let start = Instant::now();
        loop {
            while let Ok(msg) = self.viz.try_recv() {
                self.viz_message(msg);
            }
            self.send_begin_frames();
            // Messages may keep coming: the wait as a whole is bounded.
            if let Ok((tab, event)) = self.host.recv_timeout(Duration::from_millis(5)) {
                for (tab, msg) in self.view.on_contents_event(tab, event) {
                    if done(tab, &msg) {
                        return;
                    }
                }
            }
            assert!(start.elapsed() < TIMEOUT, "the renderer answers");
        }
    }

    /// A Viz message: `BeginFrame` bookkeeping, then the frame if it is one
    /// (`submit`).
    fn viz_message(&mut self, msg: VizMsg) -> Option<FrameSinkId> {
        match &msg {
            VizMsg::FrameSink(sink, msg) => self.begin_frames.did_receive(*sink, msg),
            // A tab closed, or a renderer launched again after one has
            // gone: its old sink and surface go.
            VizMsg::InvalidateFrameSinkId(sink) => {
                self.begin_frames.remove_client(*sink);
                self.display.remove_frame_sink(*sink);
                self.clients.remove(sink);
            }
            VizMsg::RegisterFrameSinkId(sink, process, observer) => {
                let observer = observer.clone();
                self.clients.insert(*sink, observer.clone());
                self.display.add_frame_sink(*sink, *process);
                self.begin_frames
                    .add_client(*sink, begin_frames_to(observer));
            }
            VizMsg::RegisterFrameSinkHierarchy { parent, child } => {
                self.display.register_frame_sink_hierarchy(*parent, *child);
            }
            VizMsg::UnregisterFrameSinkHierarchy { parent, child } => {
                viz_tells_the_browser(
                    &self.host_tx,
                    self.display
                        .unregister_frame_sink_hierarchy(*parent, *child),
                );
            }
            _ => {}
        }
        let from = self.submit(msg);
        self.send_begin_frames();
        from
    }

    fn send_begin_frames(&mut self) {
        if self.begin_frames.wants_begin_frame() {
            self.begin_frames.issue(self.frame_time);
            self.frame_time += 1000.0 / 60.0;
        }
    }

    /// The `BeginFrame` the UI asked for, once Viz has heard all it was
    /// told; `None` if it asked for none.
    fn next_ui_begin_frame(&mut self) -> Option<BeginFrameArgs> {
        while let Ok(msg) = self.viz.try_recv() {
            self.viz_message(msg);
        }
        self.ui_begin_frames.try_recv().ok()
    }

    /// Until Viz hears `wanted` from a renderer, handling what comes before.
    fn until_viz(&mut self, mut wanted: impl FnMut(&VizMsg) -> bool) {
        let start = Instant::now();
        loop {
            // Messages may keep coming: the wait as a whole is bounded.
            assert!(start.elapsed() < TIMEOUT, "Viz hears it");
            self.send_begin_frames();
            let msg = self.viz.recv_timeout(TIMEOUT).expect("Viz hears it");
            let found = wanted(&msg);
            self.viz_message(msg);
            if found {
                return;
            }
            while let Ok((tab, event)) = self.host.try_recv() {
                self.view.on_contents_event(tab, event);
            }
        }
    }

    /// A key with Ctrl held.
    fn ctrl(&mut self, key: NamedKey, shift: bool) {
        let mut modifiers = ModifiersState::CONTROL;
        modifiers.set(ModifiersState::SHIFT, shift);
        self.view.set_modifiers(modifiers);
        press(&mut self.view, Key::Named(key), None);
        self.view.set_modifiers(ModifiersState::empty());
    }

    /// Until the latest navigation has loaded and drawn.
    fn until_loaded(&mut self) {
        let latest = self.view.web_contents().latest_navigation_id();
        self.until(|msg| {
            matches!(msg, RendererHostMsg::DidFinishLoad { navigation_id, .. } if *navigation_id == latest)
        });
        let tab = self.view.web_contents().tab();
        self.until_drawn(tab);
    }

    /// Until `tab` has drawn what it has changed so far, here too: the
    /// frame of a visual state (`DidFinishLoad` waits for none), which went
    /// to Viz before the renderer answers.
    fn until_drawn(&mut self, tab: TabId) {
        static STATES: AtomicSequenceNumber<u64> = AtomicSequenceNumber::<u64>::new();
        let id = STATES.get_next();
        self.view
            .contents_mut(tab)
            .unwrap()
            .request_visual_state(id);
        self.until_from(|from, msg| {
            from == tab
                && matches!(msg, RendererHostMsg::VisualStateReady { request_id, .. } if *request_id == id)
        });
        while let Ok(msg) = self.viz.try_recv() {
            self.viz_message(msg);
        }
    }

    fn load(&mut self, url: &str) {
        self.view.navigate(url);
        self.until_loaded();
    }

    /// Hands a frame to Viz; which sink it came from.
    fn submit(&mut self, msg: VizMsg) -> Option<FrameSinkId> {
        let msg = match msg {
            // A shared image: made, its pixels' buffer handed back.
            VizMsg::FrameSink(
                sink,
                CompositorFrameSinkMsg::CreateSharedImage {
                    mailbox,
                    size,
                    pixels,
                    ..
                },
            ) => {
                self.display
                    .create_shared_image(sink, mailbox, size, &pixels);
                self.display.flush_shared_images();
                drop(pixels);
                if sink == BROWSER_FRAME_SINK {
                    self.toolbar_images += 1;
                }
                if let Some(client) = self.clients.get(&sink) {
                    client.send(
                        protocol::viz::CompositorFrameSinkClientMsg::SharedImagePixelsReturned(
                            mailbox,
                        ),
                    );
                }
                return None;
            }
            VizMsg::FrameSink(sink, CompositorFrameSinkMsg::DestroySharedImage { mailbox }) => {
                self.display.destroy_shared_image(sink, mailbox);
                return None;
            }
            msg => msg,
        };
        let VizMsg::FrameSink(
            sink,
            CompositorFrameSinkMsg::SubmitCompositorFrame {
                local_surface_id,
                frame,
            },
        ) = msg
        else {
            return None;
        };
        if sink == BROWSER_FRAME_SINK {
            let passes = frame.render_pass_list.iter();
            let quads = passes.flat_map(|pass| &pass.quad_list);
            let surfaces = quads
                .filter(|quad| matches!(quad.material, protocol::viz::Material::Surface { .. }))
                .count();
            self.embedded = (surfaces, frame.metadata.deadline_in_frames);
        }
        let activated = self
            .display
            .submit_compositor_frame(sink, local_surface_id, frame);
        viz_tells_the_browser(&self.host_tx, activated);
        Some(sink)
    }

    /// Viz draws every frame sent so far, the browser's and the tab's.
    fn draw(&mut self) {
        while let Ok(msg) = self.viz.try_recv() {
            self.viz_message(msg);
        }
        if self.display.needs_draw() {
            self.display.draw_and_swap();
        }
    }

    /// Waits for the next frame from `sink`, drawing it; the sinks of every
    /// frame on the way, it included.
    fn until_frame_from(&mut self, sink: FrameSinkId) -> Vec<FrameSinkId> {
        let start = Instant::now();
        let mut senders = Vec::new();
        loop {
            // Other sinks' frames may keep coming: the wait as a whole is
            // bounded.
            assert!(start.elapsed() < TIMEOUT, "a frame from {sink:?} comes");
            self.send_begin_frames();
            let msg = self.viz.recv_timeout(TIMEOUT).expect("a frame comes");
            if let Some(from) = self.viz_message(msg) {
                senders.push(from);
                if from == sink {
                    self.draw();
                    return senders;
                }
            }
        }
    }

    fn pixel(&mut self, x: u32, y: u32) -> [u8; 4] {
        self.try_pixel(x, y).expect("a frame to draw")
    }

    fn try_pixel(&mut self, x: u32, y: u32) -> Option<[u8; 4]> {
        self.draw();
        let copy = self.try_read_back()?;
        let i = ((y * copy.size.width + x) * 4) as usize;
        Some(copy.pixels[i..i + 4].try_into().unwrap())
    }

    /// What Viz shows now, drawn again and read back.
    fn read_back(&mut self) -> CopyOutputResult {
        self.try_read_back().expect("a frame to draw")
    }

    fn try_read_back(&mut self) -> Option<CopyOutputResult> {
        self.display.request_copy_of_output(CopyOutputRequestId(1));
        if !self.display.draw_and_swap() {
            return None;
        }
        let (_, copy) = self.display.take_copy_results().pop().expect("answered");
        Some(copy.expect("read back"))
    }

    /// A primary-button click at `(x, y)`, CSS px of the window.
    fn click(&mut self, x: f32, y: f32) {
        self.view.pointer_moved(PointF::new(x, y));
        self.view.mouse_input(MouseButton::Left, true);
        self.view.mouse_input(MouseButton::Left, false);
    }

    fn key(&mut self, key: NamedKey) {
        press(&mut self.view, Key::Named(key), None);
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            let s = c.to_string();
            press(
                &mut self.view,
                Key::Character(s.as_str().into()),
                Some(s.clone()),
            );
        }
    }

    fn shortcut(&mut self, c: &str) {
        self.view.set_modifiers(ModifiersState::SUPER);
        press(&mut self.view, Key::Character(c.into()), Some(c.to_owned()));
        self.view.set_modifiers(ModifiersState::empty());
    }

    /// Cmd+Shift+, (`<`, as most layouts type it with Shift).
    fn toggle_sidebar(&mut self) {
        self.view
            .set_modifiers(ModifiersState::SUPER | ModifiersState::SHIFT);
        press(&mut self.view, Key::Character("<".into()), Some("<".into()));
        self.view.set_modifiers(ModifiersState::empty());
    }

    /// The URL the address bar shows.
    fn url(&self) -> Option<&str> {
        self.view.web_contents().visible_url()
    }

    fn field_text(&self) -> String {
        self.view.omnibox().text()
    }

    fn close(mut self) {
        self.view.shutdown();
    }
}

/// The window's tabs, as `BrowserWindow`'s are made: Viz hears of their
/// sinks.
struct TestTabs {
    viz: Sender<VizMsg>,
    host: Sender<(Option<TabId>, ContentsEvent)>,
    closed: Rc<RefCell<Vec<TabId>>>,
}

impl TabFactory for TestTabs {
    fn create(
        &mut self,
        hosts: &mut RenderProcessHosts,
        tab: TabId,
    ) -> Result<WebContents, String> {
        Ok(start_contents(hosts, tab, &self.viz, &self.host))
    }

    fn create_window(
        &mut self,
        hosts: &mut RenderProcessHosts,
        tab: TabId,
        opener: &WebContents,
        params: &browser::NewWindowParams,
    ) -> Result<(WebContents, u64), String> {
        let host = self.host.clone();
        let (contents, initial_loader) = WebContents::new_window_in(
            hosts,
            tab,
            opener,
            params,
            test_flags(),
            browser::RendererLauncher::InProcess(shell::SCRIPT_ENGINES),
            self.viz.clone(),
            Box::new(move |tab, msg| {
                let _ = host.send((tab, msg));
            }),
        )
        .ok_or_else(|| "opener renderer is gone".to_owned())?;
        Ok((contents, initial_loader))
    }

    fn destroy(&mut self, hosts: &mut RenderProcessHosts, mut contents: WebContents) {
        self.closed.borrow_mut().push(contents.tab());
        let sink = contents.frame_sink_id();
        contents.shutdown(hosts);
        let _ = self.viz.send(VizMsg::InvalidateFrameSinkId(sink));
    }
}

fn test_flags() -> browser::RendererFlags {
    browser::RendererFlags {
        test_fonts: true,
        web_tests: false,
        hide_scrollbars: false,
        autoplay_without_gesture: false,
        wait_for_all_pipeline_stages_before_draw: true,
        // To read what pages write (`Window::until_text`).
        automation: true,
        user_agent: browser::user_agent(),
        accept_languages: Default::default(),
        system_colors: gfx::SystemColors::DEFAULT,
        num_raster_threads: None,
        num_style_threads: None,
        num_image_decode_threads: None,
        tile_memory_limit: None,
        caret_blink_interval: None,
        parser_budget: Default::default(),
        new_content_rendering_delay: browser::NEW_CONTENT_RENDERING_DELAY,
    }
}

/// Starts `tab`'s renderer, its frames going to `viz` and its messages to
/// `host`, and tells Viz of its sink, to send it `BeginFrame`s.
fn start_contents(
    hosts: &mut RenderProcessHosts,
    tab: TabId,
    viz: &Sender<VizMsg>,
    host: &Sender<(Option<TabId>, ContentsEvent)>,
) -> WebContents {
    let host = host.clone();
    WebContents::new(
        tab,
        hosts,
        test_flags(),
        browser::RendererLauncher::InProcess(shell::SCRIPT_ENGINES),
        viz.clone(),
        browser::StoragePartition::new(
            &browser::Profile::in_memory(),
            NetworkContextParams {
                user_agent: browser::user_agent(),
                ..Default::default()
            },
        )
        .expect("the storage starts"),
        Box::new(move |tab, msg| {
            let _ = host.send((tab, msg));
        }),
    )
    .expect("renderer starts")
}

/// 400 x 300 CSS px at `scale`, physical px.
fn window_size(scale: f32) -> Size {
    Size::new(
        (400.0 * scale).round() as u32,
        (300.0 * scale).round() as u32,
    )
}

/// Two web views under the tab strip and the toolbar: the second 10px right
/// of the first,
/// and 31px lower, so that it starts on odd pixels, between two CSS px at
/// 1.5x and 2x. With `overlap`, it covers the first's right 50px instead.
/// Laid out in physical px, each a CSS px for the UI's description: the
/// web views are put back on the same whole pixels.
fn side_by_side_layout(overlap: bool) -> CustomLayout {
    use ui::taffy::prelude::length;
    use ui::taffy::{FlexDirection, Rect as Edges, Size as Dims, Style};
    Box::new(move |state: &UiState, theme, strings| {
        let scale = state.scale;
        let width = (state.width * scale).round() as u32;
        let half = width / 2;
        let first_width = if overlap { half + 50 } else { half - 9 };
        let css = |px: f32| px / scale;
        let slot = |tab: TabId, style| {
            ui::Element::new::<WebViewSlot>(WebViewSlotProps { tab, radius: 0.0 })
                .key(u64::from(tab.0))
                .style(style)
        };
        let fixed = |width: f32, left: f32, top: f32| Style {
            flex_grow: 0.0,
            flex_shrink: 0.0,
            margin: Edges {
                left: length(left),
                right: length(0.0),
                top: length(top),
                bottom: length(0.0),
            },
            size: Dims {
                width: length(width),
                height: ui::taffy::Dimension::auto(),
            },
            ..Style::default()
        };
        let mut views = state.shown.iter().copied();
        let first = views
            .next()
            .map(|tab| slot(tab, fixed(css(first_width as f32), 0.0, 0.0)));
        let second = views.next().map(|tab| {
            slot(
                tab,
                fixed(
                    css((width - half - 1) as f32),
                    css(half as f32 + 1.0 - first_width as f32),
                    css(31.0),
                ),
            )
        });
        chrome::horizontal(
            &UiState {
                shown: Vec::new(),
                ..state.clone()
            },
            theme,
            strings,
        )
        .child(
            ui::Element::container()
                .style(Style {
                    flex_direction: FlexDirection::Row,
                    flex_grow: 1.0,
                    flex_basis: length(0.0),
                    ..Style::default()
                })
                .children(first)
                .children(second),
        )
    })
}

/// Where in the window, CSS px, `(x, y)` of a web view at `bounds` is.
fn in_window(bounds: Rect, scale: f32, x: f32, y: f32) -> PointF {
    PointF::new(bounds.x as f32 / scale + x, bounds.y as f32 / scale + y)
}

/// The window's pixel `(x, y)` CSS px into a web view at `bounds`.
fn pixel_in(bounds: Rect, scale: f32, x: f32, y: f32) -> (u32, u32) {
    (
        (bounds.x as f32 + x * scale) as u32,
        (bounds.y as f32 + y * scale) as u32,
    )
}

/// A `BeginFrame` for `frame_time`, ms, on a display of 60 Hz.
fn ui_begin_frame(frame_time: f64) -> BeginFrameArgs {
    BeginFrameArgs {
        sequence: 1,
        frame_time,
        interval_ms: DEFAULT_BEGIN_FRAME_INTERVAL_MS,
        seen_at: ipc::TimeTicks::now(),
    }
}

fn server(routes: &[(&str, &str)]) -> TestServer {
    TestServer::start(
        routes
            .iter()
            .map(|(path, html)| (path.to_string(), Route::ok("text/html", *html)))
            .collect::<HashMap<_, _>>(),
    )
    .expect("test server starts")
}

const GREEN_PAGE: &str =
    "<!DOCTYPE html><title>green</title><style>html { background-color: green }</style>";

/// Links as 50px-high blocks, one under another.
fn links(hrefs: &[&str]) -> String {
    let links: String = hrefs
        .iter()
        .map(|href| format!("<a href='{href}'></a>"))
        .collect();
    format!(
        "<!DOCTYPE html><style>html, body {{ margin: 0 }} a {{ display: block; height: 50px }}</style>{links}"
    )
}

/// A key down and up, as a window reports one.
fn press(view: &mut BrowserView, key: Key, text: Option<String>) {
    let input = shell::keyboard::KeyInput::press(key, text);
    view.key(&input);
    view.key(&input.release());
}

#[test]
fn the_toolbar_is_over_the_page() {
    let server = server(&[("/", GREEN_PAGE)]);
    for scale in [1.0, 1.5, 2.0] {
        let size = Size::new((400.0 * scale) as u32, (300.0 * scale) as u32);
        let mut window = Window::open(size, scale);
        window.load(&server.url("/"));
        let px = |css: f32| (css * scale) as u32;
        // The tab strip's background, the toolbar's, then the page right
        // under them, to the window's bottom.
        assert_eq!(window.pixel(px(1.0), px(1.0)), TAB_STRIP, "at {scale}x");
        assert_eq!(
            window.pixel(px(1.0), px(TOOLBAR_Y + 1.0)),
            TOOLBAR,
            "at {scale}x"
        );
        let top = px(TOP);
        assert_eq!(window.pixel(px(1.0), top), GREEN, "at {scale}x");
        assert_eq!(window.pixel(px(1.0), size.height - 1), GREEN, "at {scale}x");
        assert_ne!(window.pixel(px(1.0), top - 1), GREEN, "at {scale}x");
        assert_eq!(window.view.title(), "green");
        window.close();
    }
}

/// At another device scale factor, the page is painted again even at the
/// same size in CSS px: its edges snap to the new device pixels.
#[test]
fn a_new_scale_factor_paints_the_page_on_its_device_pixels() {
    let server = server(&[(
        "/",
        "<!DOCTYPE html><style>html, body { margin: 0 }</style>
         <div style='margin-left: 10.25px; width: 20.5px; height: 20px; background-color: green'></div>",
    )]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    let y = |scale: f32| ((TOP + 10.0) * scale) as u32;
    // 10.25 to 30.75: 10 to 31 at 1x.
    assert_eq!(window.pixel(10, y(1.0)), GREEN);
    assert_ne!(window.pixel(9, y(1.0)), GREEN);
    // 20.5 to 61.5 device px at 2x: 21 to 62.
    let size = Size::new(800, 600);
    window.view.resize(size, 2.0);
    window.display.resize(size, 1.0);
    let tab = window.view.web_contents().frame_sink_id();
    window.until_frame_from(tab);
    assert_ne!(window.pixel(20, y(2.0)), GREEN, "snapped at 1x");
    assert_eq!(window.pixel(21, y(2.0)), GREEN);
    assert_eq!(window.pixel(61, y(2.0)), GREEN);
    assert_ne!(window.pixel(62, y(2.0)), GREEN);
    window.close();
}

/// A new device scale factor shows an `image-set()`'s image for it: the
/// one not loaded yet loads (after the first frame at that scale, it
/// paints anew as it comes), and the one loaded before shows at once when
/// the scale comes back.
#[test]
fn a_new_scale_factor_shows_an_image_sets_image_for_it() {
    let page = "<!DOCTYPE html><style>html, body { margin: 0 }
        div { width: 100px; height: 50px; background-repeat: no-repeat;
              background-image: image-set(url(/a.png) 1x, url(/b.png) 2x) }</style><div></div>";
    let server = TestServer::start(HashMap::from([
        ("/".to_owned(), Route::ok("text/html", page)),
        ("/a.png".to_owned(), Route::ok("image/png", WIDE_GREEN_PNG)),
        (
            "/b.png".to_owned(),
            Route::ok("image/png", TALL_GREEN_PNG).with_delay(Duration::from_millis(300)),
        ),
    ]))
    .expect("test server starts");
    let tab = |window: &Window| window.view.web_contents().frame_sink_id();
    // The image's device pixels shown, its corner's and those past it.
    let shows = |window: &mut Window, scale: f32, (width, height): (u32, u32)| {
        let top = (TOP * scale) as u32;
        window.pixel(width - 1, top + height - 1) == GREEN
            && window.pixel(width, top + height - 1) != GREEN
            && window.pixel(width - 1, top + height) != GREEN
    };
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    assert!(shows(&mut window, 1.0, (40, 30)), "a.png at 1x");
    let size = Size::new(800, 600);
    window.view.resize(size, 2.0);
    window.display.resize(size, 1.0);
    let sink = tab(&window);
    window.until_frame_from(sink);
    // b.png, 20×40 at 2x: 10×20 CSS px.
    let start = Instant::now();
    while !shows(&mut window, 2.0, (20, 40)) {
        assert!(start.elapsed() < TIMEOUT, "b.png shows at 2x");
        let sink = tab(&window);
        window.until_frame_from(sink);
    }
    let size = Size::new(400, 300);
    window.view.resize(size, 1.0);
    window.display.resize(size, 1.0);
    let sink = tab(&window);
    window.until_frame_from(sink);
    assert!(shows(&mut window, 1.0, (40, 30)), "a.png again at 1x");
    let images: Vec<String> = server
        .requests()
        .into_iter()
        .map(|request| request.target)
        .filter(|target| target.ends_with(".png"))
        .collect();
    assert_eq!(images, ["/a.png", "/b.png"], "each loaded once");
    window.close();
}

static WIDE_GREEN_PNG: &[u8] =
    include_bytes!("../../../../tests/reftests/images/resources/green-40x30.png");
static TALL_GREEN_PNG: &[u8] =
    include_bytes!("../../../../tests/reftests/images/resources/green-20x40.png");

#[test]
fn a_new_frame_from_the_tab_alone_is_drawn() {
    let server = server(&[(
        "/",
        "<!DOCTYPE html><style>html, body { margin: 0 }</style>
         <div style='height: 1000px; background-color: red'></div>
         <div style='height: 10px; background-color: green'></div>",
    )]);
    let mut window = Window::open(Size::new(200, 200), 1.0);
    window.load(&server.url("/"));
    assert_eq!(window.pixel(10, 199), [255, 0, 0, 255]);
    // Scrolling is a frame from the tab only; the browser sends none, and
    // Viz draws the tab's new one in the browser's.
    window.key(NamedKey::End);
    let tab = window.view.web_contents().frame_sink_id();
    assert_eq!(window.until_frame_from(tab), [tab]);
    // At the end: the green 10px at the window's bottom, so the page's
    // viewport is the window less the toolbar.
    assert_eq!(window.pixel(10, 199), GREEN);
    assert_eq!(window.pixel(10, 190), GREEN);
    assert_eq!(window.pixel(10, 185), [255, 0, 0, 255]);
    assert_eq!(window.pixel(10, TOOLBAR_Y as u32 + 1), TOOLBAR);
    window.close();
}

/// When the GPU is lost, Viz tells the toolbar's sink, whose embedder hears
/// it; the toolbar's tiles are rastered again and sent in a frame of their
/// own, drawn as before.
#[test]
fn the_toolbar_is_drawn_again_when_the_gpu_is_lost() {
    let server = server(&[("/", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    assert_eq!(window.pixel(1, TOOLBAR_Y as u32 + 1), TOOLBAR);
    let rastered = window.toolbar_images;
    assert!(rastered > 0);
    assert!(window.ui_context_lost.try_recv().is_err());
    window.clients[&BROWSER_FRAME_SINK].send(CompositorFrameSinkClientMsg::ContextLost);
    window
        .ui_context_lost
        .try_recv()
        .expect("the embedder hears it");
    window.view.did_lose_context();
    assert_eq!(
        window.until_frame_from(BROWSER_FRAME_SINK),
        [BROWSER_FRAME_SINK]
    );
    assert!(window.toolbar_images > rastered, "rastered again");
    assert_eq!(window.pixel(1, TOOLBAR_Y as u32 + 1), TOOLBAR);
    assert_eq!(window.pixel(1, 299), GREEN);
    window.close();
}

/// A GPU process started in place of one gone is told the window's own
/// sink again first, with the toolbar's client (what Viz tells it reaches
/// the window's embedder), then what the window embeds; and the toolbar's
/// tiles are rastered again for it and drawn as before.
#[test]
fn a_gpu_process_started_again_is_told_the_windows_sink_again() {
    let server = server(&[("/", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    window.draw();
    let rastered = window.toolbar_images;

    window.view.gpu_process_started_again();
    let told: Vec<VizMsg> = window.viz.try_iter().collect();
    // In the order the browser said them; the renderer's thread sends
    // its frames meanwhile.
    let registered: Vec<&VizMsg> = told
        .iter()
        .filter(|msg| {
            matches!(
                msg,
                VizMsg::RegisterFrameSinkId(..) | VizMsg::RegisterFrameSinkHierarchy { .. }
            )
        })
        .collect();
    match registered.first() {
        Some(VizMsg::RegisterFrameSinkId(sink, process, client)) => {
            assert_eq!(*sink, BROWSER_FRAME_SINK);
            assert_eq!(*process, protocol::viz::ChildProcessId::BROWSER);
            assert!(window.ui_context_lost.try_recv().is_err());
            client.send(CompositorFrameSinkClientMsg::ContextLost);
            window
                .ui_context_lost
                .try_recv()
                .expect("the toolbar's client");
        }
        msg => panic!("not the window's sink first: {msg:?}"),
    }
    assert!(
        matches!(
            registered.get(1),
            Some(VizMsg::RegisterFrameSinkHierarchy { parent, .. }) if *parent == BROWSER_FRAME_SINK
        ),
        "{registered:?}"
    );
    for msg in told {
        window.viz_message(msg);
    }
    window.draw();
    assert!(window.toolbar_images > rastered, "rastered again");
    assert_eq!(window.pixel(1, TOOLBAR_Y as u32 + 1), TOOLBAR);
    assert_eq!(window.pixel(1, 299), GREEN);
    window.close();
}

#[test]
fn clicks_in_the_page_are_below_the_toolbar() {
    let server = server(&[
        ("/", &links(&["/a", "/b"])),
        ("/a", GREEN_PAGE),
        ("/b", GREEN_PAGE),
    ]);
    for scale in [1.0, 1.5, 2.0] {
        let mut window = Window::open(window_size(scale), scale);
        window.load(&server.url("/"));
        // 70px down the window is 30px down the page: the first link.
        window.click(10.0, TOP + 30.0);
        window.until(|msg| matches!(msg, RendererHostMsg::DidCommitNavigation { .. }));
        assert_eq!(window.url(), Some(server.url("/a").as_str()), "at {scale}x");
        // The field shows where the tab went.
        assert_eq!(window.field_text(), server.url("/a"), "at {scale}x");
        window.close();
    }
}

/// A navigation through a redirect: the view hands its tab the redirect,
/// on the UI thread, and the tab goes on to where it leads.
#[test]
fn a_navigation_through_a_redirect_loads_where_it_leads() {
    let server = TestServer::start(HashMap::from([
        ("/old".to_owned(), Route::redirect(302, "/new")),
        ("/new".to_owned(), Route::ok("text/html", GREEN_PAGE)),
    ]))
    .expect("test server starts");
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/old"));
    assert_eq!(window.url(), Some(server.url("/new").as_str()));
    window.close();
}

#[test]
fn typing_in_the_address_field_navigates() {
    let server = server(&[("/", GREEN_PAGE), ("/next", "<title>next</title>")]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    // Cmd+L focuses and selects it all; typing replaces it. A host and
    // port with no scheme: `http://`, for an IP address.
    window.shortcut("l");
    // Where the field's text starts, its padding in from the field's edge.
    let area = window.view.ime_area().unwrap();
    let field = window.view.omnibox_rect();
    assert!(
        area.x >= field.x + 12.0 && area.y >= field.y && area.bottom() <= field.bottom(),
        "{area:?} in {field:?}"
    );
    let typed = server.url("/next");
    window.type_text(typed.trim_start_matches("http://"));
    window.key(NamedKey::Enter);
    window.until(|msg| matches!(msg, RendererHostMsg::DidCommitNavigation { .. }));
    assert_eq!(window.url(), Some(typed.as_str()));
    assert!(!window.view.omnibox().is_focused());
    assert_eq!(window.view.ime_area(), None);
    assert_eq!(window.field_text(), typed);
    window.close();
}

#[test]
fn the_field_gives_the_url_back() {
    let server = server(&[("/", GREEN_PAGE)]);
    let url = server.url("/");
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&url);
    let field = window.view.omnibox_rect();
    let in_field = (field.x + 20.0, field.y + field.height / 2.0);
    // A click focuses it with everything selected; copy that.
    window.click(in_field.0, in_field.1);
    window.shortcut("c");
    assert_eq!(window.clipboard.0.borrow().as_deref(), Some(url.as_str()));
    // Typed over, then Escape: the URL is back.
    window.type_text("nonsense");
    assert_eq!(window.field_text(), "nonsense");
    window.key(NamedKey::Escape);
    assert_eq!(window.field_text(), url);
    // Typed over, then a click in the page: the same, and the page's keys
    // go to the page again.
    window.type_text("more");
    window.click(10.0, 200.0);
    assert_eq!(window.field_text(), url);
    assert!(!window.view.omnibox().is_focused());
    // Paste and go.
    *window.clipboard.0.borrow_mut() = Some(format!("{url}#pasted"));
    window.click(in_field.0, in_field.1);
    window.shortcut("v");
    window.key(NamedKey::Enter);
    window.until(|msg| matches!(msg, RendererHostMsg::DidCommitNavigation { .. }));
    assert_eq!(window.url(), Some(format!("{url}#pasted").as_str()));
    window.close();
}

#[test]
fn the_back_and_forward_buttons() {
    let server = server(&[("/", &links(&["/two"])), ("/two", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    assert_eq!(window.view.history(), (false, false));
    // The renderer asks for the link; once the navigation it starts has
    // committed, wait for that page.
    window.click(10.0, TOP + 10.0);
    window.until(|msg| matches!(msg, RendererHostMsg::DidCommitNavigation { .. }));
    window.until_loaded();
    assert_eq!(window.view.history(), (true, false));
    // The back button: the first in the toolbar.
    let back = (6.0 + 14.0, TOOLBAR_Y + toolbar::HEIGHT / 2.0);
    let forward = (back.0 + 32.0, back.1);
    window.click(back.0, back.1);
    window.until_loaded();
    assert_eq!(window.url(), Some(server.url("/").as_str()));
    assert_eq!(window.view.history(), (false, true));
    window.click(forward.0, forward.1);
    window.until_loaded();
    assert_eq!(window.url(), Some(server.url("/two").as_str()));
    window.close();
}

/// A page's own navigation (a link clicked) leaves the address field,
/// and the tab's text of a page with no title, at the page shown till it
/// commits: a page could otherwise have them name another site while it
/// draws what it likes (Chromium's `GetVisibleEntry`). The address typed
/// shows as it loads.
#[test]
fn a_pages_navigation_shows_in_the_address_field_once_it_commits() {
    let page = Route::ok("text/html", "<!DOCTYPE html><title>a</title>");
    let server = TestServer::start(HashMap::from([
        ("/".to_owned(), Route::ok("text/html", links(&["/slow"]))),
        (
            "/slow".to_owned(),
            page.clone().with_delay(Duration::from_secs(30)),
        ),
        (
            "/typed".to_owned(),
            page.with_delay(Duration::from_secs(30)),
        ),
    ]))
    .expect("test server starts");
    let mut window = Window::open(Size::new(400, 300), 1.0);
    // A tab that has shown nothing: where it goes, in its text too.
    window.view.navigate(&server.url("/slow"));
    assert_eq!(window.view.title(), server.url("/slow"));
    window.load(&server.url("/"));
    window.click(10.0, TOP + 10.0);
    window.until(|msg| {
        matches!(
            msg,
            RendererHostMsg::NavigationCancellationWindowEnded { .. }
        )
    });
    let contents = window.view.web_contents();
    assert_eq!(
        contents.latest_navigation_url(),
        Some(server.url("/slow").as_str())
    );
    assert_eq!(window.url(), Some(server.url("/").as_str()));
    assert_eq!(window.field_text(), server.url("/"));
    assert_eq!(window.view.title(), server.url("/"));
    window.view.navigate(&server.url("/typed"));
    assert_eq!(window.url(), Some(server.url("/typed").as_str()));
    assert_eq!(window.field_text(), server.url("/typed"));
    // The page shown has no title: its URL, not where the navigation goes.
    assert_eq!(window.view.title(), server.url("/"));
    window.close();
}

#[test]
fn hovering_a_toolbar_button_rasters_only_the_button_again() {
    let server = server(&[("/", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    // Reload: the third button, 70 in, 6 down the toolbar.
    let reload = RectF::new(70.0, TOOLBAR_Y + 6.0, 28.0, 28.0);
    window
        .view
        .pointer_moved(PointF::new(reload.x + 14.0, reload.y + 14.0));
    let damage = window.view.chrome_invalidation_for_testing().unwrap();
    assert!(!damage.is_empty());
    assert!(damage.iter().all(|rect| *rect == reload), "{damage:?}");
    window.close();
}

/// The toolbar draws its tiles in buffers Viz gives back once it has
/// their pixels: drawn again and again, the same few.
#[test]
fn the_toolbar_draws_its_tiles_in_the_buffers_viz_gives_back() {
    let server = server(&[("/", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    // On the reload button and off it: the button drawn again each time.
    let reload = PointF::new(84.0, TOOLBAR_Y + 20.0);
    let off = PointF::new(200.0, TOOLBAR_Y + 20.0);
    let images = window.toolbar_images;
    let made = window.view.ui_buffers_made_for_testing();
    for _ in 0..4 {
        for point in [reload, off] {
            window.view.pointer_moved(point);
            window.until_frame_from(BROWSER_FRAME_SINK);
        }
    }
    let drawn = window.toolbar_images - images;
    let made = window.view.ui_buffers_made_for_testing() - made;
    assert!(drawn >= 8, "drawn each time: {drawn}");
    assert!(made <= 1, "{made} buffers made for {drawn} tiles");
    window.close();
}

#[test]
fn the_cursor_follows_what_is_under_it() {
    let server = server(&[("/", &links(&["/a"]))]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    let field = window.view.omnibox_rect();
    window
        .view
        .pointer_moved(PointF::new(field.x + 20.0, field.y + 10.0));
    assert_eq!(window.view.cursor(), CursorType::IBeam);
    window
        .view
        .pointer_moved(PointF::new(20.0, TOOLBAR_Y + 20.0));
    assert_eq!(window.view.cursor(), CursorType::Pointer);
    // Over the link the renderer asks for the hand.
    window.view.pointer_moved(PointF::new(10.0, TOP + 10.0));
    window.until(|msg| matches!(msg, RendererHostMsg::SetCursor(_)));
    assert_eq!(window.view.cursor(), CursorType::Hand);
    // Back over the toolbar it is the toolbar's.
    window
        .view
        .pointer_moved(PointF::new(20.0, TOOLBAR_Y + 20.0));
    assert_eq!(window.view.cursor(), CursorType::Pointer);
    window.close();
}

/// Where clicks are, page CSS px, in `#out`.
const CLICKS: &str = "<!DOCTYPE html><style>html, body { margin: 0; height: 100% }</style>
     <p id=out></p><script>onclick = e => document.getElementById('out').textContent +=
       Math.round(e.clientX) + ',' + Math.round(e.clientY) + ';'</script>";

/// Blue, its last column and row red: they show only if the renderer is
/// exactly as big as its web view.
const EDGES: &str = "<!DOCTYPE html><style>
     html { background-color: blue; height: 100%; box-sizing: border-box;
            border-right: 2px solid red; border-bottom: 2px solid red }
     body { margin: 0 }</style>";

#[test]
fn web_views_are_drawn_on_their_bounds_at_their_size() {
    let server = server(&[("/green", GREEN_PAGE), ("/edges", EDGES)]);
    for scale in [1.0, 1.5, 2.0] {
        let (first, second) = (server.url("/green"), server.url("/edges"));
        let mut window = Window::side_by_side(scale, false, &first, &second);
        // The toolbar follows the window's tab.
        assert_eq!(window.field_text(), first, "at {scale}x");
        let (a, b) = window.web_views(false);
        let right = |r: Rect| (r.x + r.width as i32) as u32;
        let bottom = |r: Rect| (r.y + r.height as i32) as u32;
        let (ax, ay, bx, by) = (a.x as u32, a.y as u32, b.x as u32, b.y as u32);
        // The first, to its last pixel; then the gap.
        assert_eq!(window.pixel(ax, ay), GREEN, "at {scale}x");
        assert_eq!(
            window.pixel(right(a) - 1, bottom(a) - 1),
            GREEN,
            "at {scale}x"
        );
        assert_ne!(window.pixel(right(a), by + 10), GREEN, "at {scale}x");
        // The second from its first pixel, which is no CSS px at 1.5x and
        // 2x; its renderer is its size: its borders on its last pixels.
        window.until_pixel(bx, by, BLUE);
        assert_ne!(window.pixel(bx - 1, by + 10), BLUE, "at {scale}x");
        assert_ne!(window.pixel(bx + 10, by - 1), BLUE, "at {scale}x");
        assert_eq!(window.pixel(right(b) - 1, by + 10), RED, "at {scale}x");
        assert_eq!(window.pixel(bx + 10, bottom(b) - 1), RED, "at {scale}x");
        let inside = (6.0 * scale) as u32;
        assert_eq!(
            window.pixel(right(b) - inside, bottom(b) - inside),
            BLUE,
            "at {scale}x"
        );
        window.close();
    }
}

#[test]
fn clicks_go_to_the_web_view_under_them_in_its_coordinates() {
    let server = server(&[("/", CLICKS)]);
    for scale in [1.0, 1.5, 2.0] {
        let url = server.url("/");
        let mut window = Window::side_by_side(scale, false, &url, &url);
        let (a, b) = window.web_views(false);
        // Aim at the CSS pixel center so f32 window-coordinate conversion at
        // 1.5x stays above the integer edge once trusted `click` floors.
        let at = in_window(b, scale, 30.5, 20.5);
        // Where automation finds a page's point in the window too.
        let to_window = window
            .view
            .web_view_to_window(SECOND, RectF::new(30.5, 20.5, 1.0, 1.0))
            .unwrap();
        assert!(
            (to_window.x - at.x).abs() < 0.01 && (to_window.y - at.y).abs() < 0.01,
            "{to_window:?} at {scale}x"
        );
        window.click(at.x, at.y);
        window.until_out(SECOND, "30,20;");
        // Between the two: neither (each page has its clicks in order).
        let gap = (a.x + a.width as i32 + b.x) as f32 / 2.0 / scale;
        window.click(gap, at.y);
        let at = in_window(a, scale, 40.5, 25.5);
        window.click(at.x, at.y);
        window.until_out(TabId(0), "40,25;");
        let at = in_window(b, scale, 50.5, 60.5);
        window.click(at.x, at.y);
        window.until_out(SECOND, "30,20;50,60;");
        window.close();
    }
}

#[test]
fn a_later_web_view_is_over_an_earlier_one() {
    let server = server(&[
        ("/green", GREEN_PAGE),
        ("/edges", EDGES),
        ("/clicks", CLICKS),
    ]);
    let mut window = Window::side_by_side(1.0, true, &server.url("/green"), &server.url("/edges"));
    let (a, b) = window.web_views(true);
    let (x, y) = pixel_in(b, 1.0, 20.0, 20.0);
    assert!(x < (a.x + a.width as i32) as u32, "over the first");
    window.until_pixel(x, y, BLUE);
    window.close();

    let url = server.url("/clicks");
    let mut window = Window::side_by_side(1.0, true, &url, &url);
    let at = in_window(b, 1.0, 20.0, 20.0);
    window.click(at.x, at.y);
    window.until_out(SECOND, "20,20;");
    let at = in_window(a, 1.0, 30.0, 30.0);
    window.click(at.x, at.y);
    window.until_out(TabId(0), "30,30;");
    window.close();
}

/// A link far right of the page, out of a narrow viewport but under the
/// pointer when it has gone right of the page.
const FAR_LINK: &str = "<!DOCTYPE html><style>html, body { margin: 0; height: 100% }
     a { display: block; margin-left: 300px; width: 2000px; height: 2000px }</style>
     <p id=out></p><script>onclick = e => document.getElementById('out').textContent +=
       Math.round(e.clientX) + ',' + Math.round(e.clientY) + ';'</script>
     <a href='#far'></a>";

/// All link.
const ALL_LINK: &str = "<!DOCTYPE html><style>html, body { margin: 0 }
     a { display: block; height: 2000px }</style><a href='#all'></a>";

#[test]
fn the_web_view_a_drag_starts_in_has_it() {
    let server = server(&[("/far", FAR_LINK), ("/all", ALL_LINK)]);
    let scale = 1.5;
    let mut window = Window::side_by_side(scale, false, &server.url("/far"), &server.url("/all"));
    let (a, b) = window.web_views(false);
    let over_b = in_window(a, scale, 250.0, 110.0);
    assert!(over_b.x * scale > b.x as f32 && over_b.y * scale > b.y as f32);
    // Each web view has its renderer's cursor.
    window.view.pointer_moved(over_b);
    window.until_cursor_from(SECOND);
    assert_eq!(window.view.cursor(), CursorType::Hand);
    window.view.pointer_moved(in_window(a, scale, 20.0, 110.0));
    assert_eq!(window.view.cursor(), CursorType::Pointer);
    // Down in the first, then over the second: the first has the pointer,
    // its cursor and its moves, in its coordinates.
    window.view.mouse_input(MouseButton::Left, true);
    window.view.pointer_moved(over_b);
    assert_eq!(window.view.cursor(), CursorType::Pointer);
    let far = in_window(a, scale, 350.0, 110.0);
    window.view.pointer_moved(far);
    window.until_cursor_from(TabId(0));
    assert_eq!(window.view.cursor(), CursorType::Hand);
    // And the up: a click around both.
    window.view.mouse_input(MouseButton::Left, false);
    window.until_out(TabId(0), "350,110;");
    // Then it's free: over the address field, the field's.
    let field = window.view.omnibox_rect();
    window
        .view
        .pointer_moved(PointF::new(field.x + 20.0, field.y + 10.0));
    assert_eq!(window.view.cursor(), CursorType::IBeam);
    window.close();
}

/// Logs the mouse's events into `#out`: each one's type, `buttons`,
/// `detail` and whether Shift is held.
const MOUSE_LOG: &str = "<!DOCTYPE html><style>html, body { margin: 0; height: 100% }</style>
     <p id=out></p><script>for (const type of ['mousedown', 'mousemove', 'mouseup', 'dblclick', 'wheel'])
       addEventListener(type, e => document.getElementById('out').textContent +=
         `${e.type}:${e.buttons}:${e.detail}:${e.shiftKey};`)</script>";

/// The page's mouse events (a wheel's too) have the buttons down, the keys
/// held and each button's click count (its release its press's), as the
/// window gives them.
#[test]
fn the_mouse_carries_its_buttons_keys_and_click_count() {
    let server = server(&[("/", MOUSE_LOG)]);
    let url = server.url("/");
    let mut window = Window::side_by_side(1.0, false, &url, &url);
    let (a, _) = window.web_views(false);
    let mut out = String::new();
    let mut expect = |window: &mut Window, events: &str| {
        out.push_str(events);
        window.until_out(TabId(0), &out);
    };
    window.view.pointer_moved(in_window(a, 1.0, 20.0, 50.0));
    expect(&mut window, "mousemove:0:0:false;");
    window
        .view
        .mouse_input_with_count(MouseButton::Right, true, 1);
    expect(&mut window, "mousedown:2:1:false;");
    window.view.set_modifiers(ModifiersState::SHIFT);
    window.view.pointer_moved(in_window(a, 1.0, 21.0, 50.0));
    expect(&mut window, "mousemove:2:0:true;");
    window.view.wheel(ScrollDelta::Pixels { x: 0.0, y: 10.0 });
    expect(&mut window, "wheel:2:0:true;");
    window
        .view
        .mouse_input_with_count(MouseButton::Left, true, 2);
    expect(&mut window, "mousedown:3:2:true;");
    window
        .view
        .mouse_input_with_count(MouseButton::Left, false, 0);
    expect(&mut window, "mouseup:2:2:true;dblclick:2:2:true;");
    window
        .view
        .mouse_input_with_count(MouseButton::Right, false, 0);
    expect(&mut window, "mouseup:0:1:true;");
    window.close();
}

/// A scroller at the top left, 100px square: red, green when scrolled.
const SCROLLER: &str = "<!DOCTYPE html><style>html, body { margin: 0 }
     #s { width: 100px; height: 100px; overflow: scroll }</style>
     <div id=s><div style='height: 100px; background-color: red'></div>
     <div style='height: 300px; background-color: green'></div></div>";

#[test]
fn the_wheel_goes_to_the_web_view_under_it() {
    let server = server(&[("/clicks", CLICKS), ("/scroller", SCROLLER)]);
    let scale = 1.5;
    let mut window = Window::side_by_side(
        scale,
        false,
        &server.url("/clicks"),
        &server.url("/scroller"),
    );
    let (a, b) = window.web_views(false);
    let (x, y) = pixel_in(b, scale, 5.0, 5.0);
    window.until_pixel(x, y, RED);
    // Even with the first holding the pointer, the wheel goes to the
    // second, at its scroller: where it is in the second.
    let down = in_window(a, scale, 20.0, 20.0);
    window.view.pointer_moved(down);
    window.view.mouse_input(MouseButton::Left, true);
    window.view.pointer_moved(in_window(b, scale, 10.0, 10.0));
    window.view.wheel(ScrollDelta::Pixels { x: 0.0, y: 100.0 });
    window.until_pixel(x, y, GREEN);
    window.view.mouse_input(MouseButton::Left, false);
    window.close();
}

/// Red at the top, a link; green under it.
const STRIPES: &str = "<!DOCTYPE html><style>html, body { margin: 0 }
     a { display: block; height: 100px; background-color: red }</style>
     <a href='#top'></a><div style='height: 3000px; background-color: green'></div>";

#[test]
fn keys_go_to_the_web_view_pressed_last() {
    let server = server(&[("/", STRIPES)]);
    let url = server.url("/");
    let mut window = Window::side_by_side(1.0, false, &url, &url);
    let (a, b) = window.web_views(false);
    let (ax, ay) = pixel_in(a, 1.0, 5.0, 5.0);
    let (bx, by) = pixel_in(b, 1.0, 5.0, 5.0);
    window.until_pixel(bx, by, RED);
    // At first, to the window's tab.
    window.key(NamedKey::End);
    window.until_pixel(ax, ay, GREEN);
    assert_eq!(window.pixel(bx, by), RED);
    // Any button gives a web view the keys.
    let in_b = in_window(b, 1.0, 50.0, 150.0);
    window.view.pointer_moved(in_b);
    window.view.mouse_input(MouseButton::Right, true);
    window.view.mouse_input(MouseButton::Right, false);
    window.key(NamedKey::End);
    window.until_pixel(bx, by, GREEN);
    // Gone while it has the keys and the pointer: both go back.
    window.view.mouse_input(MouseButton::Left, true);
    let mut gone = window.view.remove_web_view(SECOND).expect("shown");
    gone.shutdown(window.view.hosts_mut());
    assert!(
        window.view.remove_web_view(TabId(0)).is_none(),
        "the tab stays"
    );
    let drawn = window.pixel(bx, by);
    assert!(drawn != GREEN && drawn != RED, "not drawn: {drawn:?}");
    window.key(NamedKey::Home);
    window.until_pixel(ax, ay, RED);
    // The button still down, the moves go to what is under the pointer.
    window.view.pointer_moved(in_window(a, 1.0, 10.0, 10.0));
    window.until_cursor_from(TabId(0));
    assert_eq!(window.view.cursor(), CursorType::Hand);
    window.view.mouse_input(MouseButton::Left, false);
    window.close();
}

const BLUE_PAGE: &str =
    "<!DOCTYPE html><title>blue</title><style>html { background-color: blue }</style>";
const RED_PAGE: &str =
    "<!DOCTYPE html><title>red</title><style>html { background-color: red }</style>";

#[test]
fn tabs_open_switch_and_close_with_shortcuts() {
    let server = server(&[("/green", GREEN_PAGE), ("/blue", BLUE_PAGE)]);
    let (green, blue) = (server.url("/green"), server.url("/blue"));
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&green);
    // A new tab, last and shown, the address field taking the keys.
    window.shortcut("t");
    assert_eq!(window.view.tab_count(), 2);
    assert_eq!(window.view.active_tab_index(), 1);
    assert!(
        window.view.ime_area().is_some(),
        "the address field is focused"
    );
    window.type_text(blue.trim_start_matches("http://"));
    window.key(NamedKey::Enter);
    window.until_loaded();
    window.until_pixel(1, 299, BLUE);
    assert_eq!(window.view.title(), "blue");
    assert_eq!(window.field_text(), blue);
    // Ctrl+Tab: the first, as it was; the toolbar follows it.
    window.ctrl(NamedKey::Tab, false);
    assert_eq!(window.view.active_tab_index(), 0);
    window.until_pixel(1, 299, GREEN);
    assert_eq!(window.view.title(), "green");
    assert_eq!(window.field_text(), green);
    assert!(window.view.ime_area().is_none(), "the page has the keys");
    window.ctrl(NamedKey::Tab, true);
    assert_eq!(window.view.active_tab_index(), 1, "around the start");
    window.shortcut("1");
    assert_eq!(window.view.active_tab_index(), 0);
    window.shortcut("9");
    assert_eq!(window.view.active_tab_index(), 1);
    // Closing the shown tab shows the one left.
    window.shortcut("1");
    window.shortcut("w");
    assert_eq!(window.view.tab_count(), 1);
    assert_eq!(*window.closed.borrow(), [TabId(0)]);
    window.until_pixel(1, 299, BLUE);
    assert_eq!(window.view.title(), "blue");
    assert_eq!(window.field_text(), blue);
    // The last closes the window instead.
    assert!(!window.view.close_requested());
    window.shortcut("w");
    assert!(window.view.close_requested());
    assert_eq!(window.view.tab_count(), 1);
    window.close();
}

/// A navigation within the document that changes nothing else is drawn:
/// script going to the fragment it is at again, scrolled away from
/// (`location.assign`: no `hashchange`, its target the same; the `hash`
/// setter does nothing for the same fragment), scrolls back to it in the next
/// frame, the engine asking for it as it navigates.
#[test]
fn a_navigation_to_a_fragment_is_drawn() {
    let server = server(&[(
        "/",
        "<!DOCTYPE html><body style='margin: 0'>\
         <div style='height: 2000px; background: red'></div>\
         <div id=far style='height: 2000px; background: blue'></div>\
         <script>\
           const steps = [() => location.hash = '#far', () => scrollTo(0, 0),\
                          () => location.assign('#far')];\
           addEventListener('keydown', () => setTimeout(steps.shift(), 50));\
         </script>",
    )]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    // Each step in a timer a key starts, once the one before shows: the
    // key's own frame comes before it.
    window.until_pixel(1, 299, RED);
    for color in [BLUE, RED, BLUE] {
        window.key(NamedKey::Escape);
        window.until_pixel(1, 299, color);
    }
    window.close();
}

/// The browser's traversal within the document that changes nothing else
/// is drawn: back to an entry of the fragment it is at (its target the
/// same, no `hashchange`), scrolled away from, scrolls to it again in the
/// next frame, the engine asking for it as it traverses.
#[test]
fn a_traversal_within_the_document_is_drawn() {
    let server = server(&[(
        "/",
        "<!DOCTYPE html><body style='margin: 0'>\
         <div style='height: 2000px; background: red'></div>\
         <div id=far style='height: 2000px; background: blue'></div>\
         <script>\
           const steps = [() => location.hash = '#far',\
                          () => { history.pushState(null, '', '#far'); scrollTo(0, 0); },\
                          () => history.back()];\
           addEventListener('keydown', () => setTimeout(steps.shift(), 50));\
         </script>",
    )]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    // Each step in a timer a key starts, once the one before shows: the
    // key's own frame comes before it.
    window.until_pixel(1, 299, RED);
    for color in [BLUE, RED, BLUE] {
        window.key(NamedKey::Escape);
        window.until_pixel(1, 299, color);
    }
    window.close();
}

/// Asks for a frame after each one, changing it.
const ANIMATED: &str = "<!DOCTYPE html><style>.a { background-color: green }</style>
     <script>let n = 0;
       function frame() { document.documentElement.setAttribute('class', n++ % 2 ? 'a' : '');
                          requestAnimationFrame(frame); }
       requestAnimationFrame(frame);</script>";

#[test]
fn a_hidden_tab_asks_for_no_frames() {
    let server = server(&[("/", ANIMATED)]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    let first = window.view.web_contents().frame_sink_id();
    window.until_frame_from(first);
    window.until_frame_from(first);
    // Hidden, it stops asking for BeginFrames, though it still wants
    // animation frames.
    window.shortcut("t");
    assert!(window.view.ime_area().is_some());
    window.until_viz(|msg| {
        matches!(msg, VizMsg::FrameSink(sink, CompositorFrameSinkMsg::SetNeedsBeginFrame(false)) if *sink == first)
    });
    // Shown again, it asks, and its frames come. The address field gives
    // the keys back, showing the tab's URL.
    window.ctrl(NamedKey::Tab, false);
    assert!(window.view.ime_area().is_none());
    assert_eq!(window.field_text(), server.url("/"));
    window.until_viz(|msg| {
        matches!(msg, VizMsg::FrameSink(sink, CompositorFrameSinkMsg::SetNeedsBeginFrame(true)) if *sink == first)
    });
    window.until_frame_from(first);
    window.until_frame_from(first);
    window.close();
}

/// The browser's frame tree loses a child frame as its iframe is removed:
/// the renderer tells it (`DidDetachFrame`) by the token it made it with.
#[test]
fn the_browser_hears_of_a_removed_frame() {
    let server = server(&[(
        "/",
        "<!DOCTYPE html><iframe></iframe>\
         <script>onload = () => document.querySelector('iframe').remove()</script>",
    )]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.view.navigate(&server.url("/"));
    let start = Instant::now();
    let mut made = None;
    loop {
        while let Ok(msg) = window.viz.try_recv() {
            window.viz_message(msg);
        }
        window.send_begin_frames();
        if let Ok((tab, event)) = window.host.recv_timeout(Duration::from_millis(5)) {
            if let ContentsEvent::Renderer { msg, .. } = &event {
                match msg {
                    RendererHostMsg::DidCreateChildFrame { frame, .. } => made = Some(*frame),
                    RendererHostMsg::DidDetachFrame { frame } => {
                        assert_eq!(
                            Some(*frame),
                            made.map(protocol::FrameToken::Local),
                            "the frame made goes"
                        );
                        break;
                    }
                    _ => {}
                }
            }
            window.view.on_contents_event(tab, event);
        }
        assert!(
            start.elapsed() < TIMEOUT,
            "the renderer tells of the frame gone"
        );
    }
    window.close();
}

/// What a renderer the tab ended sent counts for nothing: the view hands
/// it to no one, while the tab shows its sad tab, or once another renderer
/// took its place.
#[test]
fn an_ended_renderers_late_message_counts_for_nothing() {
    let server = server(&[("/", "<!DOCTYPE html><iframe></iframe>")]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.view.navigate(&server.url("/"));
    // Its child frame's coming, held back.
    let start = Instant::now();
    let (tab, renderer, local_root, held) = loop {
        while let Ok(msg) = window.viz.try_recv() {
            window.viz_message(msg);
        }
        window.send_begin_frames();
        if let Ok((tab, event)) = window.host.recv_timeout(Duration::from_millis(5)) {
            match event {
                ContentsEvent::Renderer {
                    renderer,
                    local_root,
                    msg: msg @ RendererHostMsg::DidCreateChildFrame { .. },
                } => break (tab, renderer, local_root, msg),
                event => {
                    window.view.on_contents_event(tab, event);
                }
            }
        }
        assert!(start.elapsed() < TIMEOUT, "the renderer tells");
    };
    let late = |msg: &RendererHostMsg| ContentsEvent::Renderer {
        renderer,
        local_root,
        msg: msg.clone(),
    };
    window.view.navigate("about:crash");
    assert!(window.view.on_contents_event(tab, late(&held)).is_empty());
    window.shortcut("r");
    window.until_loaded();
    assert!(window.view.on_contents_event(tab, late(&held)).is_empty());
    window.close();
}

/// A tab whose renderer has gone shows its sad tab, the last one too;
/// its button, or reloading, launches another renderer. A tab behind shows
/// its own once shown.
#[test]
fn a_tab_whose_renderer_has_gone_shows_its_sad_tab() {
    // A box, not the root's background (which fills a frame of any size):
    // drawn only by a renderer told its size.
    let server = server(&[(
        "/green",
        "<!DOCTYPE html><title>green</title><style>html, body { margin: 0 }
         div { height: 200px; background-color: green }</style><div></div>",
    )]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/green"));
    let page = (5, TOP as u32 + 5);
    let sad = Color::rgb(248, 249, 250).premultiplied();
    window.view.navigate("about:crash");
    window.until_pixel(page.0, page.1, sad);
    assert_eq!(window.view.tab_count(), 1);
    assert!(!window.view.close_requested());
    assert_eq!(window.view.title(), "green");
    // Its button: the page again, in a new renderer.
    let layout = window.view.sad_tab_layout(TabId(0));
    let button = layout.expect("its tab is sad").reload_rect();
    window.click(
        button.x + button.width / 2.0,
        TOP + button.y + button.height / 2.0,
    );
    assert!(!window.view.web_contents().is_crashed());
    // Nothing until the new renderer draws: not the old one's last frame.
    assert_eq!(window.pixel(page.0, page.1), [255, 255, 255, 255]);
    window.until_loaded();
    window.until_pixel(page.0, page.1, GREEN);
    // Gone on its own; reloading brings it back too.
    window
        .view
        .on_renderer_message(TabId(0), &RendererHostMsg::RendererGone);
    window.until_pixel(page.0, page.1, sad);
    window.shortcut("r");
    window.until_loaded();
    window.until_pixel(page.0, page.1, GREEN);
    // Behind, seen once shown.
    window.shortcut("t");
    window.until_loaded();
    window
        .view
        .on_renderer_message(TabId(0), &RendererHostMsg::RendererGone);
    assert_eq!(window.pixel(page.0, page.1), [255, 255, 255, 255]);
    window.shortcut("1");
    window.until_pixel(page.0, page.1, sad);
    window.close();
}

/// A window's message is only handed on: the UI isn't brought up to date
/// for it (a page may post thousands at once), unless the tab's renderer
/// was ended for it, a bad one: then the sad tab shows at once.
#[test]
fn a_window_message_leaves_the_ui_as_it_is_unless_it_ends_the_tab() {
    let server = server(&[(
        "/green",
        "<!DOCTYPE html><title>green</title><style>html, body { margin: 0 }
         div { height: 200px; background-color: green }</style><div></div>",
    )]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/green"));
    let contents = window.view.web_contents();
    let (tab, renderer, root) = (
        contents.tab(),
        contents.renderer_id(),
        contents.frame_tree().root_local_token(),
    );
    let origin = server.url("");
    let post = |resolved_blobs_token| ContentsEvent::Renderer {
        renderer,
        local_root: Some(root),
        msg: RendererHostMsg::RouteMessageEvent {
            source: Some(root),
            source_origin: protocol::Unverified::new(
                protocol::BoundedUrl::try_new(&origin).unwrap(),
            ),
            target: protocol::RemoteFrameToken([0xAA; 16]),
            target_origin: None,
            message: protocol::renderer::TransferableMessage {
                resolved_blobs_token,
                ..Default::default()
            },
        },
    };
    let updates = window.view.ui_updates_for_testing();
    // To a frame of no renderer's: dropped, as one to a frame gone is.
    for _ in 0..100 {
        window.view.on_contents_event(Some(tab), post(None));
    }
    assert!(!window.view.web_contents().is_crashed());
    assert_eq!(window.view.ui_updates_for_testing(), updates);
    // With a token only the browser gives: the renderer is ended, and the
    // UI brought up to date with it, before anything else comes.
    window
        .view
        .on_contents_event(Some(tab), post(Some(u64::MAX)));
    assert!(window.view.web_contents().is_crashed());
    assert!(window.view.ui_updates_for_testing() > updates);
    let page = (5, TOP as u32 + 5);
    window.until_pixel(page.0, page.1, Color::rgb(248, 249, 250).premultiplied());
    window.close();
}

#[test]
fn keys_and_the_pointer_go_to_the_shown_tab() {
    let server = server(&[("/stripes", STRIPES)]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/stripes"));
    // Down in the first tab's page (under its link), which has the pointer.
    window.view.pointer_moved(PointF::new(10.0, TOP + 150.0));
    window.view.mouse_input(MouseButton::Left, true);
    window.shortcut("t");
    window.until_loaded();
    assert_eq!(window.url(), Some("about:blank"));
    window.load(&server.url("/stripes"));
    // Another tab shown, the pointer is free: its moves go to that one.
    window.view.pointer_moved(PointF::new(20.0, TOP + 50.0));
    window.until_cursor_from(TabId(1));
    assert_eq!(window.view.cursor(), CursorType::Hand);
    window.view.mouse_input(MouseButton::Left, false);
    // The keys are the shown tab's: the second's here, the first left as
    // it was.
    window.shortcut("1");
    window.shortcut("2");
    let top = (5, (TOP + 5.0) as u32);
    window.key(NamedKey::End);
    window.until_pixel(top.0, top.1, GREEN);
    window.shortcut("1");
    window.until_pixel(top.0, top.1, RED);
    window.key(NamedKey::End);
    window.until_pixel(top.0, top.1, GREEN);
    window.close();
}

#[test]
fn the_tab_strip_switches_closes_and_opens_tabs() {
    let server = server(&[("/green", GREEN_PAGE), ("/blue", BLUE_PAGE)]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/green"));
    window.shortcut("t");
    window.until_loaded();
    // A page with no title: its URL.
    assert_eq!(window.view.tab_strip().titles(), ["green", "about:blank"]);
    window.load(&server.url("/blue"));
    assert_eq!(window.view.tab_strip().titles(), ["green", "blue"]);
    // Navigated as if from the address field, which shows where it went.
    assert!(window.view.ime_area().is_none());
    assert_eq!(window.field_text(), server.url("/blue"));
    let strip = |window: &Window, at: fn(&TabStrip) -> RectF| at(window.view.tab_strip());
    let middle = |rect: RectF| PointF::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
    let first = middle(strip(&window, |s| s.tab_rect(0)));
    // The active tab is the toolbar's color, the other the strip's.
    let above_title = |at: PointF| (at.x as u32, at.y as u32 - 10);
    let (x, y) = above_title(middle(strip(&window, |s| s.tab_rect(1))));
    assert_eq!(window.pixel(x, y), TOOLBAR);
    let (x, y) = above_title(first);
    assert_eq!(window.pixel(x, y), TAB_STRIP);
    // Hovered, until the pointer leaves the strip.
    window.view.pointer_moved(first);
    assert_eq!(window.pixel(x, y), HOVERED_TAB);
    window.view.pointer_moved(PointF::new(10.0, TOP + 10.0));
    assert_eq!(window.pixel(x, y), TAB_STRIP);
    // A press on a tab shows it.
    window.click(first.x, first.y);
    assert_eq!(window.view.active_tab_index(), 0);
    window.until_pixel(1, TOP as u32 + 1, GREEN);
    assert_eq!(window.pixel(x, y), TOOLBAR);
    // Its close button closes the other.
    let close = middle(strip(&window, |s| s.close_rect(1)));
    window.click(close.x, close.y);
    assert_eq!(window.view.tab_count(), 1);
    assert_eq!(*window.closed.borrow(), [TabId(1)]);
    assert_eq!(window.view.tab_strip().titles(), ["green"]);
    // The new tab button opens one, the address field focused.
    let new_tab = middle(strip(&window, TabStrip::new_tab_rect));
    window.click(new_tab.x, new_tab.y);
    assert_eq!(window.view.tab_count(), 2);
    assert_eq!(window.view.active_tab_index(), 1);
    assert!(window.view.ime_area().is_some());
    // The middle button closes the tab it clicks.
    let second = middle(strip(&window, |s| s.tab_rect(1)));
    window.view.pointer_moved(second);
    window.view.mouse_input(MouseButton::Middle, true);
    window.view.mouse_input(MouseButton::Middle, false);
    assert_eq!(window.view.tab_count(), 1);
    window.close();
}

/// Three links, 50px high each: to a new tab (`target`), to green, and
/// one to blue whose middle click (`auxclick`) is canceled (there is no
/// `onauxclick` attribute yet).
const LINKS: &str =
    "<!DOCTYPE html><style>html, body { margin: 0 } a { display: block; height: 50px }</style>
     <a href='/blue' target='_blank'></a><a href='/green'></a>
     <a id=canceled href='/blue'></a>
     <script>document.getElementById('canceled')
       .addEventListener('auxclick', event => event.preventDefault())</script>";

#[test]
fn links_open_tabs_where_the_click_says() {
    let server = server(&[("/", LINKS), ("/green", GREEN_PAGE), ("/blue", BLUE_PAGE)]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    let opened = |msg: &RendererHostMsg| matches!(msg, RendererHostMsg::OpenUrl { .. });
    let created = |msg: &RendererHostMsg| matches!(msg, RendererHostMsg::CreateNewWindow { .. });
    let (blank, green, canceled) = (TOP + 25.0, TOP + 75.0, TOP + 125.0);
    // `target`: a new tab, shown.
    window.click(10.0, blank);
    window.until(created);
    assert_eq!(window.view.tab_count(), 2);
    assert_eq!(window.view.active_tab_index(), 1);
    window.until_loaded();
    assert_eq!(window.url(), Some(server.url("/blue").as_str()));
    // Closed, back to the tab it was opened from.
    window.shortcut("w");
    assert_eq!(window.view.active_tab_index(), 0);
    // The middle button: a tab behind, right of this one.
    let middle = |window: &mut Window, y: f32| {
        window.view.pointer_moved(PointF::new(10.0, y));
        window.view.mouse_input(MouseButton::Middle, true);
        window.view.mouse_input(MouseButton::Middle, false);
    };
    middle(&mut window, green);
    window.until(opened);
    assert_eq!(window.view.tab_count(), 2);
    assert_eq!(window.view.active_tab_index(), 0);
    // Hidden, as big as the tab shown.
    let behind = window.view.contents(TabId(2)).expect("the tab behind");
    assert!(!behind.is_visible());
    assert_eq!(behind.viewport_size(), Size::new(400, 300 - TOP as u32));
    assert!(window.view.web_contents().is_visible());
    // The platform's key for a new tab: behind too, after the one before.
    let key = if cfg!(target_os = "macos") {
        ModifiersState::SUPER
    } else {
        ModifiersState::CONTROL
    };
    window.view.set_modifiers(key);
    window.click(10.0, green);
    window.until(opened);
    assert_eq!(window.view.tab_count(), 3);
    assert_eq!(window.view.active_tab_index(), 0);
    // With Shift: shown, after those two.
    window.view.set_modifiers(key | ModifiersState::SHIFT);
    window.click(10.0, green);
    window.view.set_modifiers(ModifiersState::empty());
    window.until(opened);
    assert_eq!(window.view.tab_count(), 4);
    assert_eq!(window.view.active_tab_index(), 3);
    window.until_loaded();
    // A new tab at the end, then back to the last one opened and closed:
    // to the tab it came from, not its neighbor.
    window.shortcut("t");
    window.shortcut("4");
    window.shortcut("w");
    assert_eq!(window.view.active_tab_index(), 0);
    assert_eq!(window.view.tab_count(), 4);
    // A canceled middle click opens nothing: the next one opens the first
    // tab after it.
    middle(&mut window, canceled);
    middle(&mut window, green);
    let mut first = None;
    window.until(|msg| match msg {
        RendererHostMsg::OpenUrl { url, .. } => {
            first = Some(url.as_str().to_owned());
            true
        }
        _ => false,
    });
    assert_eq!(first, Some(server.url("/green")));
    assert_eq!(window.view.tab_count(), 5);
    window.close();
}

/// Says its document's visibility state in its title, as it starts and
/// as it changes.
const VISIBILITY: &str = "<!DOCTYPE html><script>document.title = document.visibilityState;
     document.addEventListener('visibilitychange',
       () => { document.title = document.visibilityState; })</script>";

/// A tab opened behind (by a link's middle click, or by what drives the
/// browser) is hidden before its first document commits, so that document
/// starts hidden; shown, it becomes visible.
#[test]
fn a_tab_opened_behind_starts_hidden() {
    let server = server(&[("/", &links(&["/visibility"])), ("/visibility", VISIBILITY)]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/visibility"));
    assert_eq!(window.view.web_contents().title(), "visible");
    window.load(&server.url("/"));
    window.view.pointer_moved(PointF::new(10.0, TOP + 25.0));
    window.view.mouse_input(MouseButton::Middle, true);
    window.view.mouse_input(MouseButton::Middle, false);
    let title = |of: TabId, wanted: &'static str| {
        move |tab: TabId, msg: &RendererHostMsg| {
            tab == of && matches!(msg, RendererHostMsg::UpdateTitle(title) if title == wanted)
        }
    };
    window.until_from(title(TabId(1), "hidden"));
    assert_eq!(window.view.active_tab_index(), 0);
    window.ctrl(NamedKey::Tab, false);
    window.until_from(title(TabId(1), "visible"));
    let behind = window
        .view
        .open_tab(&server.url("/visibility"), true)
        .expect("a tab");
    window.until_from(title(behind, "hidden"));
    assert!(!window.view.contents(behind).unwrap().is_visible());
    window.close();
}

/// A closed tab's id isn't given again: its renderer's last messages may
/// still come, and are no other tab's.
#[test]
fn a_closed_tabs_id_isnt_given_again() {
    let server = server(&[("/green", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/green"));
    window.shortcut("t");
    assert_eq!(window.view.web_contents().tab(), TabId(1));
    window.shortcut("w");
    window.shortcut("t");
    assert_eq!(window.view.web_contents().tab(), TabId(2));
    // The closed one's renderer going: nothing to do with this one.
    window
        .view
        .on_renderer_message(TabId(1), &RendererHostMsg::RendererGone);
    assert_eq!(window.view.tab_count(), 2);
    window.close();
}

/// A select at the page's top left; its value in `#out`.
const SELECT: &str = "<!DOCTYPE html><style>html, body { margin: 0 }
     select { display: block; width: 100px; height: 20px }</style>
     <select id=s><option>one</option><option>two</option><option>three</option></select>
     <p id=out>one</p>
     <script>const s = document.getElementById('s');
     s.onchange = () => { document.getElementById('out').textContent = s.value; };</script>";

/// A renderer of another site taking the tab's place (a navigation to
/// another site) has none of the UI the one before had: the cursor it
/// asked for, the pointer's capture, its dropdown.
#[test]
fn another_sites_renderer_has_none_of_the_ui_the_one_before_had() {
    let server = server(&[
        ("/", &links(&["/a"])),
        ("/select", SELECT),
        ("/plain", "<!DOCTYPE html>plain"),
    ]);
    let other = server.url_for_host("localhost", "/plain");
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    // Over the link, the hand; pressed there, the page has the pointer.
    window.view.pointer_moved(PointF::new(10.0, TOP + 10.0));
    window.until(|msg| matches!(msg, RendererHostMsg::SetCursor(_)));
    assert_eq!(window.view.cursor(), CursorType::Hand);
    window.view.mouse_input(MouseButton::Left, true);
    window.load(&other);
    assert_eq!(window.view.cursor(), CursorType::Pointer, "the cursor");
    // Not captured: over the address field, its I-beam.
    let field = window.view.omnibox_rect();
    window
        .view
        .pointer_moved(PointF::new(field.x + 20.0, field.y + 10.0));
    assert_eq!(window.view.cursor(), CursorType::IBeam, "the capture");
    window.view.mouse_input(MouseButton::Left, false);
    window.load(&server.url("/select"));
    window.click(10.0, TOP + 10.0);
    window.until(|msg| matches!(msg, RendererHostMsg::ShowPopupMenu { .. }));
    assert!(window.view.popup_menu().is_some());
    window.load(&other);
    assert!(window.view.popup_menu().is_none(), "the dropdown");
    window.close();
}

/// As a renderer of another site takes the tab's place, the page before
/// shows till the new one draws if the user acted on it (Chromium's paint
/// holding, kept by the old renderer's surface standing in for the new
/// one's); if they didn't (the page navigated itself), the tab shows the
/// new page, empty, at once.
#[test]
fn the_page_before_shows_till_another_sites_renderer_draws_if_the_user_acted_on_it() {
    let server = TestServer::start(HashMap::from([
        ("/".to_owned(), Route::ok("text/html", GREEN_PAGE)),
        (
            "/b".to_owned(),
            Route::ok(
                "text/html",
                "<!DOCTYPE html><link rel=stylesheet href=/slow.css><p>b",
            ),
        ),
        (
            "/slow.css".to_owned(),
            Route::ok("text/css", "html { background-color: blue }")
                .with_delay(Duration::from_secs(3)),
        ),
    ]))
    .expect("test server starts");
    let blue = [0, 0, 255, 255];
    let other = server.url_for_host("localhost", "/b");
    let at = (10, (TOP + 10.0) as u32);
    for acted in [true, false] {
        let mut window = Window::open(Size::new(400, 300), 1.0);
        window.load(&server.url("/"));
        window.until_pixel(at.0, at.1, GREEN);
        if acted {
            window.click(10.0, TOP + 10.0);
            window.until(|msg| matches!(msg, RendererHostMsg::UpdateUserActivationState { .. }));
        }
        let before = window.view.web_contents().renderer_id();
        window.view.navigate(&other);
        window.until(|msg| matches!(msg, RendererHostMsg::DidCommitNavigation { .. }));
        assert_ne!(window.view.web_contents().renderer_id(), before);
        window.draw();
        if acted {
            assert_eq!(window.pixel(at.0, at.1), GREEN, "the page before");
        } else {
            assert_ne!(window.pixel(at.0, at.1), GREEN, "not the page before");
        }
        window.until_pixel(at.0, at.1, blue);
        assert_eq!(
            window.view.web_contents().fallback_surface_id(),
            None,
            "the page before goes once the new one draws"
        );
        if acted {
            // Back to the first site the same way: its renderer gone
            // before it draws, the page before goes with it (the sad tab
            // shows).
            window.click(10.0, TOP + 10.0);
            window.until(|msg| matches!(msg, RendererHostMsg::UpdateUserActivationState { .. }));
            window.view.navigate(&server.url("/b"));
            window.until(|msg| matches!(msg, RendererHostMsg::DidCommitNavigation { .. }));
            assert!(window.view.web_contents().fallback_surface_id().is_some());
            window
                .view
                .on_renderer_message(TabId(0), &RendererHostMsg::RendererGone);
            assert_eq!(window.view.web_contents().fallback_surface_id(), None);
        }
        window.close();
    }
}

/// A select's dropdown: a click opens it below the select, drawn by the
/// browser over the page's surface; ↓ and Enter pick the next option,
/// which the page hears. A press on the toolbar closes it; one on the
/// select while it is shown closes it, and doesn't open it again; the tab
/// shown changing closes it.
#[test]
fn a_selects_dropdown_is_over_the_page() {
    a_selects_dropdown(Window::open(window_size(1.0), 1.0));
}

fn a_selects_dropdown(mut window: Window) {
    let server = server(&[("/", SELECT)]);
    window.load(&server.url("/"));
    let shown = |msg: &RendererHostMsg| matches!(msg, RendererHostMsg::ShowPopupMenu { .. });
    window.click(10.0, TOP + 10.0);
    window.until(shown);
    let rect = window.view.popup_menu().expect("shown").rect();
    assert_eq!((rect.x, rect.y), (0.0, TOP + 20.0));
    // Its first row, highlighted (`SelectedItem`), over the page.
    window.until_pixel(5, (rect.y + 3.0) as u32, [25, 103, 210, 255]);
    window.key(NamedKey::ArrowDown);
    window.key(NamedKey::Enter);
    assert!(window.view.popup_menu().is_none());
    window.until_out(TabId(0), "two");

    window.click(10.0, TOP + 10.0);
    window.until(shown);
    window.click(390.0, TOOLBAR_Y + 5.0);
    assert!(window.view.popup_menu().is_none(), "the toolbar's press");

    window.click(10.0, TOP + 10.0);
    window.until(shown);
    window.click(10.0, TOP + 10.0);
    window.until(|msg| matches!(msg, RendererHostMsg::HidePopupMenu));
    // Everything the presses asked is in once `#out` is read.
    assert_eq!(window.out_of(TabId(0)), "two");
    assert!(window.view.popup_menu().is_none(), "not shown again");

    // A click on its third row picks it.
    window.click(10.0, TOP + 10.0);
    window.until(shown);
    let rect = window.view.popup_menu().expect("shown").rect();
    let row = (rect.height - 2.0) / 3.0;
    window.click(10.0, rect.y + 1.0 + 2.5 * row);
    assert!(window.view.popup_menu().is_none());
    window.until_out(TabId(0), "three");
    // A press elsewhere on the page closes it, by the renderer.
    window.click(10.0, TOP + 10.0);
    window.until(shown);
    window.click(300.0, TOP + 200.0);
    window.until(|msg| matches!(msg, RendererHostMsg::HidePopupMenu));
    assert!(window.view.popup_menu().is_none(), "a press on the page");
    // So does a wheel outside it.
    window.click(10.0, TOP + 10.0);
    window.until(shown);
    window.view.pointer_moved(PointF::new(300.0, TOP + 200.0));
    window.view.wheel(ScrollDelta::Pixels { x: 0.0, y: 10.0 });
    assert!(window.view.popup_menu().is_none(), "a wheel");
    assert_eq!(window.out_of(TabId(0)), "three");

    window.click(10.0, TOP + 10.0);
    window.until(shown);
    window.view.resize(Size::new(410, 300), 1.0);
    assert!(window.view.popup_menu().is_none(), "a resize closes it");
    window.close();
}

/// Only the tab shown has a dropdown: one asked for by another web view's
/// renderer isn't shown.
#[test]
fn only_the_tab_shown_has_a_dropdown() {
    let server = server(&[("/", SELECT)]);
    let url = server.url("/");
    let mut window = Window::side_by_side(1.0, false, &url, &url);
    let menu = protocol::renderer::PopupMenu {
        bounds: RectF::new(0.0, 0.0, 100.0, 20.0),
        font_size: 13.0,
        color: Color::BLACK,
        items: Vec::new(),
        selected: None,
        right_aligned: false,
    };
    window.view.on_renderer_message(
        SECOND,
        &RendererHostMsg::ShowPopupMenu {
            id: 1,
            menu: protocol::Unverified::new(menu.clone()),
        },
    );
    assert!(window.view.popup_menu().is_none());
    window.view.on_renderer_message(
        TabId(0),
        &RendererHostMsg::ShowPopupMenu {
            id: 2,
            menu: protocol::Unverified::new(menu),
        },
    );
    assert!(window.view.popup_menu().is_some());
    window.close();
}

/// A select, and an element whose presses don't move the focus.
/// A select in a bar fixed to the window, the page scrolled under it: its
/// dropdown is below it, where it shows.
#[test]
fn a_selects_dropdown_in_a_fixed_bar() {
    let mut window = Window::open(window_size(1.0), 1.0);
    let server = server(&[("/", SELECT_IN_FIXED)]);
    window.load(&server.url("/"));
    window.until_out(TabId(0), "500");
    window.click(10.0, TOP + 40.0);
    window.until(|msg| matches!(msg, RendererHostMsg::ShowPopupMenu { .. }));
    let rect = window.view.popup_menu().expect("shown").rect();
    assert_eq!((rect.x, rect.y), (0.0, TOP + 50.0));
}

const SELECT_IN_FIXED: &str =
    "<!DOCTYPE html><style>html, body { margin: 0 } body { height: 3000px }
     div { position: fixed; left: 0; top: 30px }
     select { display: block; width: 100px; height: 20px }</style>
     <div><select><option>one</option><option>two</option></select></div>
     <p id=out></p>
     <script>scrollTo(0, 500); document.getElementById('out').textContent = scrollY;</script>";

const SELECT_AND_STILL: &str = "<!DOCTYPE html><style>html, body { margin: 0 }
     select { display: block; width: 100px; height: 20px } div { height: 50px }</style>
     <select id=s><option>one</option><option>two</option></select>
     <div onmousedown='event.preventDefault()'>still</div>";

/// A press on the page closes the list, by the renderer, though the select
/// keeps the focus (its `mousedown` canceled).
#[test]
fn a_press_that_keeps_the_focus_closes_the_dropdown() {
    let mut window = Window::open(window_size(1.0), 1.0);
    let server = server(&[("/", SELECT_AND_STILL)]);
    window.load(&server.url("/"));
    window.click(10.0, TOP + 10.0);
    window.until(|msg| matches!(msg, RendererHostMsg::ShowPopupMenu { .. }));
    // Beside the list, on the element.
    window.click(300.0, TOP + 40.0);
    window.until(|msg| matches!(msg, RendererHostMsg::HidePopupMenu));
    assert!(window.view.popup_menu().is_none());
    window.close();
}

/// A right-to-left select's dropdown is aligned to its right, and each
/// item goes its own option's way.
#[test]
fn a_right_to_left_dropdown() {
    let mut window = Window::open(window_size(1.0), 1.0);
    let server = server(&[(
        "/",
        "<!DOCTYPE html><style>html, body { margin: 0 }
         select { display: block; width: 100px; height: 20px }</style>
         <select dir=rtl><option>one</option><option dir=ltr>two</option></select>",
    )]);
    window.load(&server.url("/"));
    window.click(10.0, TOP + 10.0);
    let mut shown = None;
    window.until(|msg| match msg {
        RendererHostMsg::ShowPopupMenu { menu, .. } => {
            shown = Some(menu.clone().verify_with(|m| m));
            true
        }
        _ => false,
    });
    let menu = shown.expect("shown");
    assert!(menu.right_aligned);
    let rtl: Vec<bool> = menu.items.iter().map(|item| item.rtl).collect();
    assert_eq!(rtl, [true, false]);
    window.close();
}

/// A list box of three rows and five options; whether it scrolled, and
/// what is selected, in `#out` at each change.
const LIST_BOX: &str = "<!DOCTYPE html><style>html, body { margin: 0 }
     select { display: block; width: 100px }</style>
     <select id=s size=3 multiple><option>a</option><option>b</option><option>c</option><option>d</option>
     <option>e</option></select><p id=out>none</p>
     <script>const s = document.getElementById('s');
     s.onchange = () => {
       const picked = [...s.selectedOptions].map(o => o.text).join(' ');
       document.getElementById('out').textContent = picked + (s.scrollTop > 0 ? ' scrolled' : ' top');
     };</script>";

/// A list box: a click selects the option under it, Shift+↓ extends the
/// range, and the option it goes to below the rows shown scrolls into view
/// in it (the page doesn't); Home selects the first alone and scrolls back.
#[test]
fn a_list_box_scrolls_to_its_selection() {
    let server = server(&[("/", LIST_BOX)]);
    let mut window = Window::open(window_size(1.0), 1.0);
    window.load(&server.url("/"));
    // The second row.
    window.click(10.0, TOP + 22.0);
    window.until_out(TabId(0), "b top");
    window.view.set_modifiers(ModifiersState::SHIFT);
    window.key(NamedKey::ArrowDown);
    window.key(NamedKey::ArrowDown);
    window.view.set_modifiers(ModifiersState::empty());
    window.until_out(TabId(0), "b c d scrolled");
    window.key(NamedKey::Home);
    window.until_out(TabId(0), "a top");
    window.close();
}

/// A select that a task removes after the click that opens its list.
const REMOVED_SELECT: &str = "<!DOCTYPE html><style>html, body { margin: 0 }
     select { display: block; width: 100px; height: 20px }</style>
     <select id=s><option>one</option><option>two</option></select>
     <script>const s = document.getElementById('s');
     s.addEventListener('mouseup', () => setTimeout(() => s.remove(), 0));</script>";

/// A select whose focus a task moves away after the click that opens its
/// list.
const BLURRED_SELECT: &str = "<!DOCTYPE html><style>html, body { margin: 0 }
     select { display: block; width: 100px; height: 20px }</style>
     <select id=s><option>one</option><option>two</option></select><input id=i>
     <script>const s = document.getElementById('s');
     s.addEventListener('mouseup', () => setTimeout(() => document.getElementById('i').focus(), 0));
     </script>";

/// The list of a select that loses the focus closes.
#[test]
fn a_blurred_selects_dropdown_closes() {
    a_blurred_selects_dropdown(Window::open(window_size(1.0), 1.0));
}

fn a_blurred_selects_dropdown(mut window: Window) {
    let server = server(&[("/", BLURRED_SELECT)]);
    window.load(&server.url("/"));
    window.click(10.0, TOP + 10.0);
    window.until(|msg| matches!(msg, RendererHostMsg::ShowPopupMenu { .. }));
    window.until(|msg| matches!(msg, RendererHostMsg::HidePopupMenu));
    assert!(window.view.popup_menu().is_none());
    window.close();
}

/// The renderer closes the list of a select taken out of its document.
#[test]
fn a_removed_selects_dropdown_closes() {
    a_removed_selects_dropdown(Window::open(window_size(1.0), 1.0));
}

fn a_removed_selects_dropdown(mut window: Window) {
    let server = server(&[("/", REMOVED_SELECT)]);
    window.load(&server.url("/"));
    window.click(10.0, TOP + 10.0);
    window.until(|msg| matches!(msg, RendererHostMsg::ShowPopupMenu { .. }));
    window.until(|msg| matches!(msg, RendererHostMsg::HidePopupMenu));
    assert!(window.view.popup_menu().is_none());
    window.close();
}

#[test]
fn the_sidebar_comes_and_goes_with_its_shortcut_and_the_page_moves() {
    let server = server(&[("/", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(800, 600), 1.0);
    window.load(&server.url("/"));
    assert_eq!(window.view.ui_layout(), UiLayout::Horizontal);
    assert_eq!(
        window.view.web_view_bounds(TabId(0)),
        Some(RectF::new(0.0, TOP, 800.0, 600.0 - TOP))
    );
    window.toggle_sidebar();
    assert_eq!(window.view.ui_layout(), UiLayout::Sidebar);
    // 260 CSS px of sidebar, then the page as a card, 8 from the sidebar
    // and the window's edges.
    assert_eq!(
        window.view.web_view_bounds(TabId(0)),
        Some(RectF::new(268.0, 8.0, 524.0, 584.0))
    );
    window.until_pixel(280, 20, GREEN);
    // The sidebar where the page was: its background.
    assert_eq!(window.pixel(100, 590), SIDEBAR);
    window.toggle_sidebar();
    assert_eq!(
        window.view.web_view_bounds(TabId(0)),
        Some(RectF::new(0.0, TOP, 800.0, 600.0 - TOP))
    );
    window.until_pixel(270, 590, GREEN);
    window.close();
}

/// By the times of Viz's `BeginFrame`s, which the UI asks for only until it
/// is gone; each of them only draws the UI.
#[test]
fn a_close_button_in_the_sidebar_fades_out_frame_by_frame() {
    let server = server(&[("/", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(800, 600), 1.0);
    window.load(&server.url("/"));
    window.shortcut("t");
    window.load(&server.url("/"));
    window.toggle_sidebar();
    window.until_pixel(280, 20, GREEN);
    assert_eq!(window.view.animation_mode(), ui::AnimationMode::Off);
    window.view.set_animation_mode(ui::AnimationMode::Full);
    // The middle of the first row's, 10 from its end.
    let cross = (8 + 244 - 18, 126 + 18);
    assert_eq!(window.pixel(cross.0, cross.1), SIDEBAR);
    window.view.pointer_moved(PointF::new(100.0, 144.0));
    let shown = window.pixel(cross.0, cross.1);
    assert!(shown[0] < 128, "{shown:?}");
    assert!(window.next_ui_begin_frame().is_none());
    window.view.pointer_moved(PointF::new(500.0, 300.0));
    let updates = window.view.ui_updates_for_testing();
    let mut seen = vec![shown[0]];
    while let Some(args) = window.next_ui_begin_frame() {
        assert_eq!(window.view.on_ui_begin_frame(args), None);
        seen.push(window.pixel(cross.0, cross.1)[0]);
    }
    assert!(seen.is_sorted(), "{seen:?}");
    // 200 ms at 60 Hz, and the spring's slow end.
    assert!((12..=20).contains(&seen.len()), "{seen:?}");
    assert_eq!(window.pixel(cross.0, cross.1), SIDEBAR);
    assert_eq!(window.view.ui_updates_for_testing(), updates);
    // The sidebar's edge dragged meanwhile, it is gone at once, from where
    // the row's end is now.
    window.view.pointer_moved(PointF::new(100.0, 144.0));
    window.view.pointer_moved(PointF::new(264.0, 300.0));
    let leaving = window.pixel(cross.0, cross.1);
    assert_eq!(leaving, shown);
    window.view.mouse_input(MouseButton::Left, true);
    window.view.pointer_moved(PointF::new(304.0, 300.0));
    let args = window.next_ui_begin_frame().expect("the edge moves");
    window.view.on_ui_begin_frame(args);
    // Shown with the page at its new size; no other frame of the UI comes.
    window.until_pixel(cross.0 + 40, cross.1, SIDEBAR);
    window.view.mouse_input(MouseButton::Left, false);
    window.close();
}

/// A page that turns blue where it is clicked, wherever that is.
const TURNS_BLUE: &str = "<style>html{height:100%;background:#008000}</style>\
    <script>onclick=()=>document.documentElement.style.background='#0000ff'</script>";

/// How many pixels of `copy`, from the left of its row `y`, are `color`.
fn run_of(copy: &CopyOutputResult, y: u32, color: [u8; 4]) -> usize {
    let row = (y * copy.size.width * 4) as usize;
    copy.pixels[row..]
        .as_chunks::<4>()
        .0
        .iter()
        .take(copy.size.width as usize)
        .take_while(|pixel| **pixel == color)
        .count()
}

/// The box of `copy`'s pixels under `top` that aren't `color`: left, top,
/// right, bottom.
fn box_of_others(copy: &CopyOutputResult, top: u32, color: [u8; 4]) -> Option<[u32; 4]> {
    let (width, mut found) = (copy.size.width, None);
    for (at, pixel) in (0_u32..).zip(copy.pixels.as_chunks::<4>().0) {
        let (x, y) = (at % width, at / width);
        if y >= top && *pixel != color {
            let [l, t, r, b] = found.unwrap_or([x, y, x, y]);
            found = Some([l.min(x), t.min(y), r.max(x), b.max(y)]);
        }
    }
    found
}

impl Window {
    /// The next frame the UI asked for, drawn and read back; `None` if it
    /// asked for none.
    fn next_ui_frame(&mut self) -> Option<CopyOutputResult> {
        let args = self.next_ui_begin_frame()?;
        assert_eq!(self.view.on_ui_begin_frame(args), None);
        Some(self.drawn())
    }

    /// Viz draws every frame sent so far, and what it shows then.
    fn drawn(&mut self) -> CopyOutputResult {
        self.draw();
        self.read_back()
    }
}

#[test]
fn the_sidebar_slides_over_the_page_and_back() {
    let server = server(&[("/", TURNS_BLUE)]);
    let mut window = Window::open(Size::new(800, 600), 1.0);
    window.load(&server.url("/"));
    window.toggle_sidebar();
    window.view.pointer_moved(PointF::new(500.0, 300.0));
    toggle_collapsed(&mut window);
    window.until_pixel(100, 300, GREEN);
    window.view.set_animation_mode(ui::AnimationMode::Full);
    // How far it is over the page, where nothing of it is but its background.
    let over = |copy: &CopyOutputResult| run_of(copy, 500, SIDEBAR);
    // The page's card is 8 from the window's edge.
    let none = over(&window.drawn());
    assert_eq!(none, 8);

    // From past the left edge. The pointer waits at the first row's close
    // button, where it isn't yet.
    window.view.pointer_moved(PointF::new(2.0, 300.0));
    assert_eq!(over(&window.drawn()), none);
    let cross = (8 + 244 - 18, 126 + 18);
    window
        .view
        .pointer_moved(PointF::new(cross.0 as f32, cross.1 as f32));
    let updates = window.view.ui_updates_for_testing();
    let (mut seen, mut ends) = (Vec::new(), HashSet::new());
    while let Some(copy) = window.next_ui_frame() {
        let to = over(&copy);
        seen.push(to);
        let row = (500 * copy.size.width as usize + to) * 4;
        ends.insert(copy.pixels[row..row + 8].to_vec());
    }
    // By whole px: the line where it ends, and the page, are as sharp all the
    // way.
    assert_eq!(ends.len(), 1, "{ends:?}");
    assert!(seen.is_sorted(), "{seen:?}");
    assert!((20..=32).contains(&seen.len()), "{seen:?}");
    assert!((40..220).contains(&seen[6]), "{seen:?}");
    // Its last px is the line where it ends.
    assert_eq!(seen.last(), Some(&259));
    assert_eq!(window.view.ui_updates_for_testing(), updates);
    // It came under the pointer: the button shows.
    let [dark, ..] = window.pixel(cross.0, cross.1);
    assert!(dark < 128, "{dark}");

    // Off it, it goes back; at the edge again, it comes from where it is.
    window.view.pointer_moved(PointF::new(500.0, 300.0));
    let mut back = vec![over(&window.drawn())];
    for _ in 0..6 {
        back.push(over(&window.next_ui_frame().expect("on its way")));
    }
    assert_eq!(back[0], 259);
    assert!(back.is_sorted_by(|a, b| a >= b), "{back:?}");
    let halfway = back[6];
    assert!((40..220).contains(&halfway), "{back:?}");
    window.view.pointer_moved(PointF::new(2.0, 300.0));
    assert_eq!(over(&window.drawn()), halfway);
    while window.next_ui_frame().is_some() {}
    assert_eq!(over(&window.drawn()), 259);

    // What is on its way out isn't there to press: the page is.
    window.view.pointer_moved(PointF::new(500.0, 300.0));
    window.next_ui_frame().expect("on its way");
    assert_eq!(window.pixel(100, 500), SIDEBAR);
    window.click(100.0, 500.0);
    window.until_pixel(500, 300, BLUE);
    while window.next_ui_frame().is_some() {}
    assert_eq!(over(&window.drawn()), none);
    assert!(window.next_ui_begin_frame().is_none());
    window.close();
}

/// A page green beside the sidebar and blue without it, in a window 800 wide;
/// red once it is clicked 92 from its left.
const BLUE_WHEN_WIDE: &str = "<style>html{height:100%;background:#008000}\
    @media(min-width:600px){html{background:#0000ff}}</style>\
    <script>onclick=e=>{if(e.clientX==92)document.documentElement.style.background='#ff0000'}\
    </script>";

fn pixel_of(copy: &CopyOutputResult, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * copy.size.width + x) * 4) as usize;
    copy.pixels[at..at + 4].try_into().unwrap()
}

impl Window {
    /// 800 by 600, `BLUE_WHEN_WIDE` beside the sidebar, animated from now on.
    fn beside_the_sidebar(server: &TestServer) -> Self {
        let mut window = Self::open(Size::new(800, 600), 1.0);
        window.load(&server.url("/"));
        window.toggle_sidebar();
        window.view.pointer_moved(PointF::new(500.0, 300.0));
        window.until_pixel(500, 300, GREEN);
        window.view.set_animation_mode(ui::AnimationMode::Full);
        window
    }

    /// Until the browser hears that Viz has the page at the size it was told
    /// last, with no frame of the UI's meanwhile.
    fn until_page_resized(&mut self) {
        self.until_view("the page is drawn at its new size", |view| {
            view.web_contents().has_frame_of_latest_size()
        });
    }

    /// How wide the page is wherever Viz says that input is its, as of the
    /// last frame drawn.
    fn page_regions(&self) -> Vec<f32> {
        let page = self.view.web_contents().surface_id().frame_sink_id;
        let regions = self.display.hit_test_regions().expect("drawn");
        let regions = regions.iter().filter(|region| region.frame_sink_id == page);
        regions.map(|region| region.rect.width).collect()
    }

    /// Collapses the sidebar, or shows it again, and draws `frames` of the UI's
    /// once the page is drawn at its new size.
    fn slide_sidebar(&mut self, frames: usize) -> Vec<CopyOutputResult> {
        toggle_collapsed(self);
        self.until_page_resized();
        let seen = std::iter::from_fn(|| self.next_ui_frame());
        seen.take(frames).collect()
    }
}

#[test]
fn the_page_fades_in_at_its_new_size_beside_the_sliding_sidebar() {
    let server = server(&[("/", BLUE_WHEN_WIDE)]);
    let mut window = Window::beside_the_sidebar(&server);
    // Where the page's card starts.
    let edge = |copy: &CopyOutputResult| run_of(copy, 500, SIDEBAR);
    let middle = |copy: &CopyOutputResult| pixel_of(copy, 600, 300);
    assert_eq!(edge(&window.drawn()), 268);

    // Its renderer takes long (what Viz tells the browser isn't handed on):
    // the page before stays where it was, however far the sidebar is.
    toggle_collapsed(&mut window);
    let card = Some(RectF::new(8.0, 8.0, 784.0, 584.0));
    assert_eq!(window.view.web_view_bounds(TabId(0)), card);
    let mut waited = 0;
    while let Some(copy) = window.next_ui_frame() {
        assert_eq!((edge(&copy), middle(&copy)), (268, GREEN));
        waited += 1;
    }
    assert!((15..=40).contains(&waited), "{waited}");

    // It is there: over the one before and where that wasn't, at once.
    window.until_page_resized();
    let mut seen = Vec::new();
    while let Some(copy) = window.next_ui_frame() {
        assert_eq!(edge(&copy), 8);
        seen.push((middle(&copy), pixel_of(&copy, 100, 300)));
        // It is clicked where it is, not where it was.
        assert_eq!(window.page_regions(), [784.0]);
    }
    // What was before isn't drawn under it anymore.
    assert_eq!(window.embedded.0, 1);
    let blue = |pixel: &[u8; 4]| pixel[2];
    assert!(seen.is_sorted_by_key(|(over, _)| blue(over)), "{seen:?}");
    assert!((20..=60).contains(&seen.len()), "{seen:?}");
    let between = |(over, alone): &([u8; 4], [u8; 4])| {
        // Both of the page before and of it; and of the window and of it.
        (64..192).contains(&blue(over)) && (32..96).contains(&over[1]) && alone[0] > 60
    };
    assert!(seen.iter().any(between), "{seen:?}");
    assert_eq!(seen.last(), Some(&(BLUE, BLUE)));
    let copy = window.drawn();
    assert_eq!(pixel_of(&copy, 8, 8), SIDEBAR, "its corner is round");
    assert_eq!(pixel_of(&copy, 16, 16), BLUE);
    assert!(window.next_ui_begin_frame().is_none());

    // The sidebar comes back over the page before, whose card's edge goes
    // with the sidebar's.
    let updates = window.view.ui_updates_for_testing();
    let seen = window.slide_sidebar(usize::MAX);
    let edges: Vec<usize> = seen.iter().map(edge).collect();
    assert!(edges.is_sorted(), "{edges:?}");
    let on_the_way = seen.iter().find(|copy| (80..200).contains(&edge(copy)));
    let on_the_way = on_the_way.unwrap_or_else(|| panic!("{edges:?}"));
    let (left, top) = (edge(on_the_way) as u32, 8);
    assert_eq!(pixel_of(on_the_way, left, 300), BLUE);
    assert_eq!(pixel_of(on_the_way, left, top), SIDEBAR, "round there too");
    assert_eq!(edges.last(), Some(&268));
    assert_eq!(seen.last().map(middle), Some(GREEN));
    // Brought up to date as it was collapsed and as the page's frames came,
    // not at each of the UI's.
    assert!(window.view.ui_updates_for_testing() < updates + 10);
    window.close();
}

#[test]
fn a_sidebar_turned_back_goes_on_from_where_it_is_and_so_does_the_page() {
    let server = server(&[("/", BLUE_WHEN_WIDE)]);
    let mut window = Window::beside_the_sidebar(&server);
    let edge = |copy: &CopyOutputResult| run_of(copy, 500, SIDEBAR);
    let middle = |copy: &CopyOutputResult| pixel_of(copy, 600, 300);
    let seen = window.slide_sidebar(9);
    let before = seen.last().expect("on its way");
    assert!((20..200).contains(&edge(before)), "{}", edge(before));
    assert!(
        (64..192).contains(&middle(before)[2]),
        "{:?}",
        middle(before)
    );
    toggle_collapsed(&mut window);
    let turned = window.drawn();
    assert_eq!(
        (edge(&turned), middle(&turned)),
        (edge(before), middle(before))
    );
    window.until_page_resized();
    let next = window.next_ui_frame().expect("it goes on");
    assert!(edge(&next).abs_diff(edge(before)) < 60, "{}", edge(&next));
    let blue = |copy: &CopyOutputResult| middle(copy)[2];
    assert!(blue(&next) > blue(before) / 2, "{:?}", middle(&next));
    let mut last = next;
    while let Some(copy) = window.next_ui_frame() {
        last = copy;
    }
    assert_eq!((edge(&last), middle(&last)), (268, GREEN));

    // Over and over, faster than the page fades in: always the page, of one
    // size or the other, and never what is behind it.
    for _ in 0..7 {
        for copy in window.slide_sidebar(2) {
            assert_eq!(middle(&copy)[0], 0, "{:?}", middle(&copy));
        }
    }
    // And faster than it is drawn at any of the sizes.
    toggle_collapsed(&mut window);
    for _ in 0..6 {
        let told = window.view.web_contents().surface_id();
        toggle_collapsed(&mut window);
        window.until_view("told the next size", |view| {
            view.web_contents().surface_id() != told
        });
        let copy = window.drawn();
        assert_eq!(middle(&copy)[0], 0, "{:?}", middle(&copy));
    }
    window.until_page_resized();
    while window.next_ui_frame().is_some() {}
    // Turned an even number of times.
    assert_eq!(middle(&window.drawn()), GREEN);
    window.close();
}

#[test]
fn a_page_fading_in_is_there_at_once_when_something_else_changes_it() {
    let server = server(&[("/", BLUE_WHEN_WIDE), ("/red", RED_PAGE)]);
    let there = |mut window: Window, color| {
        // Without a frame of the UI's after it.
        window.until_pixel(600, 300, color);
        // And once the sidebar has gone.
        while window.next_ui_frame().is_some() {}
        window.until_pixel(100, 300, color);
        window.close();
    };
    let halfway = || {
        let mut window = Window::beside_the_sidebar(&server);
        let seen = window.slide_sidebar(6);
        assert_eq!(seen.len(), 6);
        window
    };

    // It is clicked where it is laid out, the sidebar still over it.
    let mut window = halfway();
    window.click(100.0, 500.0);
    while window.next_ui_frame().is_some() {}
    there(window, RED);

    let mut window = halfway();
    window.view.resize(Size::new(790, 600), 1.0);
    there(window, BLUE);

    let mut window = halfway();
    window
        .view
        .on_renderer_message(TabId(0), &RendererHostMsg::RendererGone);
    let sad = Color::rgb(248, 249, 250).premultiplied();
    window.until_pixel(100, 500, sad);
    window.view.navigate(&server.url("/"));
    there(window, BLUE);

    // Another site's, in another renderer.
    let mut window = halfway();
    window
        .view
        .navigate(&server.url_for_host("localhost", "/red"));
    there(window, RED);

    // Another tab, and back.
    let mut window = halfway();
    window.shortcut("t");
    window.shortcut("1");
    there(window, BLUE);

    // What it showed before is gone with the GPU, before there is anything to
    // fade in and after.
    let mut window = halfway();
    window.view.did_lose_context();
    there(window, BLUE);
    let mut window = Window::beside_the_sidebar(&server);
    toggle_collapsed(&mut window);
    window.next_ui_frame().expect("the sidebar slides");
    window.view.did_lose_context();
    window.until_pixel(600, 300, BLUE);
    // The sidebar goes on, over it.
    assert_eq!(window.pixel(100, 300), SIDEBAR);
    there(window, BLUE);
}

#[test]
fn with_less_motion_the_sidebar_goes_at_once_and_the_page_fades_in() {
    let server = server(&[("/", BLUE_WHEN_WIDE)]);
    let mut window = Window::beside_the_sidebar(&server);
    window.view.set_animation_mode(ui::AnimationMode::Reduced);
    // The address field's ground.
    assert_ne!(window.pixel(12, 57), SIDEBAR);
    toggle_collapsed(&mut window);
    assert_eq!(window.pixel(12, 57), SIDEBAR);
    // The page isn't waited for.
    assert_eq!(window.embedded.1, 0);
    while let Some(copy) = window.next_ui_frame() {
        assert_eq!(pixel_of(&copy, 600, 300), GREEN);
    }
    window.until_page_resized();
    let copy = window.next_ui_frame().expect("the page fades in");
    assert_eq!(run_of(&copy, 500, SIDEBAR), 8);
    let [_, green, blue, _] = pixel_of(&copy, 600, 300);
    assert!(green > 64 && blue > 0 && blue < 64, "{green} {blue}");
    while window.next_ui_frame().is_some() {}
    assert_eq!(window.pixel(600, 300), BLUE);
    window.close();
}

#[test]
fn tabs_slide_and_the_next_close_button_comes_under_the_pointer() {
    let server = server(&[("/", GREEN_PAGE)]);
    // Room for 432 of tabs, from 8 on.
    let mut window = Window::open(Size::new(476, 300), 1.0);
    window.load(&server.url("/"));
    for _ in 0..2 {
        window.shortcut("t");
        window.load(&server.url("/"));
    }
    window.until_pixel(400, 200, GREEN);
    window.view.set_animation_mode(ui::AnimationMode::Full);
    // Where the active tab is, along a line under its title.
    let active = |copy: &CopyOutputResult| {
        let row = (32 * copy.size.width * 4) as usize;
        let row = copy.pixels[row..].as_chunks::<4>().0.iter();
        let row = (0..copy.size.width).zip(row.take(copy.size.width as usize));
        let mut its = row.filter(|(_, pixel)| **pixel == TOOLBAR);
        let left = its.next().map(|(x, _)| x);
        left.map(|left| (left, its.next_back().map_or(left, |(x, _)| x) + 1))
    };
    assert_eq!(active(&window.drawn()), Some((296, 440)));

    // The fourth comes in from where they end.
    window.shortcut("t");
    assert_eq!(active(&window.drawn()), None);
    let updates = window.view.ui_updates_for_testing();
    let mut seen = Vec::new();
    while let Some(copy) = window.next_ui_frame() {
        seen.push(active(&copy).expect("it shows"));
    }
    assert!(seen.is_sorted_by(|a, b| a.0 >= b.0), "{seen:?}");
    assert!(seen.iter().all(|tab| tab.1 == 440), "{seen:?}");
    // 210 ms at 60 Hz, and the spring's slow end; fewer if the new page asks
    // for frames of its own meanwhile.
    assert!((5..=24).contains(&seen.len()), "{seen:?}");
    let on_the_way = |tab: &(u32, u32)| (345..435).contains(&tab.0);
    assert!(seen.iter().any(on_the_way), "{seen:?}");
    assert_eq!(seen.last(), Some(&(332, 440)));
    assert_eq!(window.view.ui_updates_for_testing(), updates);

    // The first's close button. The next one's comes to the same place: the
    // pointer stays, and presses that.
    window.click(100.0, 20.0);
    assert_eq!(window.view.tab_count(), 3);
    while window.next_ui_frame().is_some() {}
    assert_eq!(active(&window.drawn()), Some((224, 332)));
    window.view.mouse_input(MouseButton::Left, true);
    window.view.mouse_input(MouseButton::Left, false);
    assert_eq!(window.view.tab_count(), 2);
    while window.next_ui_frame().is_some() {}
    assert_eq!(active(&window.drawn()), Some((116, 224)));

    // Over the page, they get wider.
    window.view.pointer_moved(PointF::new(200.0, 200.0));
    let mut seen = vec![active(&window.drawn()).unwrap()];
    while let Some(copy) = window.next_ui_frame() {
        seen.push(active(&copy).unwrap());
    }
    assert_eq!(seen[0], (116, 224));
    assert!(seen.is_sorted(), "{seen:?}");
    assert!((5..=24).contains(&seen.len()), "{seen:?}");
    assert_eq!(seen.last(), Some(&(224, 440)));
    window.close();
}

#[test]
fn a_tab_s_row_slides_up_under_the_pointer() {
    let server = server(&[("/", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(800, 600), 1.0);
    window.load(&server.url("/"));
    for _ in 0..2 {
        window.shortcut("t");
        window.load(&server.url("/"));
    }
    window.toggle_sidebar();
    window.until_pixel(280, 20, GREEN);
    window.view.set_animation_mode(ui::AnimationMode::Full);
    // The first row's close button.
    let cross = (8 + 244 - 18, 126 + 18);
    window.click(cross.0 as f32, cross.1 as f32);
    assert_eq!(window.view.tab_count(), 2);
    // Its place is empty until the next one is there.
    assert_eq!(window.pixel(cross.0, cross.1), SIDEBAR);
    let updates = window.view.ui_updates_for_testing();
    let mut frames = 0;
    while window.next_ui_frame().is_some() {
        frames += 1;
    }
    assert!((5..=22).contains(&frames), "{frames}");
    assert_eq!(window.view.ui_updates_for_testing(), updates);
    // It came under the pointer: the button shows, and is there to press.
    let [dark, ..] = window.pixel(cross.0, cross.1);
    assert!(dark < 128, "{dark}");
    window.view.mouse_input(MouseButton::Left, true);
    window.view.mouse_input(MouseButton::Left, false);
    assert_eq!(window.view.tab_count(), 1);
    window.close();
}

#[test]
fn a_bubble_grows_out_of_its_icon_and_fades_out() {
    let page = "<style>html{height:100%;background:#008000}</style>\
        <script>open('/p1');\
        onclick=()=>document.documentElement.style.background='#0000ff'</script>";
    let server = server(&[("/", page), ("/p1", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(800, 600), 1.0);
    let tab = window.view.web_contents().tab();
    window
        .view
        .update_contents(tab, |c, _| c.set_block_popups_override(Some(true)));
    window.load(&server.url("/"));
    window.until_pixel(600, 200, GREEN);
    window.view.set_animation_mode(ui::AnimationMode::Full);
    let icon = window.view.popup_indicator_rect().expect("an icon");
    let on_icon = PointF::new(icon.x + icon.width / 2.0, icon.y + icon.height / 2.0);

    // Under the toolbar, where it shows over the page.
    let top = TOP as u32;
    let size = |copy: &CopyOutputResult| {
        box_of_others(copy, top, GREEN).map_or((0, 0), |[l, _, r, b]| (r - l + 1, b - top + 1))
    };
    window.click(on_icon.x, on_icon.y);
    assert!(window.view.is_popup_bubble_open());
    assert_eq!(size(&window.drawn()), (0, 0));
    let mut seen = Vec::new();
    while let Some(copy) = window.next_ui_frame() {
        if let Some([left, _, right, _]) = box_of_others(&copy, top, GREEN) {
            // Always about the icon, as far as the window has room for it.
            let icon = on_icon.x as u32;
            assert!((left..=right).contains(&icon), "{left} to {right}");
        }
        seen.push(size(&copy));
    }
    let last = *seen.last().unwrap();
    let card = window.view.popup_bubble_rect().unwrap();
    // The card and its shadow.
    assert!(last.0 as f32 >= card.width, "{last:?} for {card:?}");
    assert!((15..=40).contains(&seen.len()), "{seen:?}");
    // A little larger than it is, then back.
    let most = seen.iter().map(|size| size.1).max().unwrap();
    let passed = seen.iter().position(|size| size.1 == most).unwrap();
    assert!((1..=8).contains(&(most - last.1)), "{seen:?}");
    assert!(seen[..=passed].is_sorted_by(|a, b| a.1 <= b.1), "{seen:?}");
    assert!((9..=18).contains(&passed), "{seen:?}");

    // Pressed off it, it goes: it fades where it is, and what is pressed
    // there then is the page.
    let inside = (card.x as u32 + 40, card.bottom() as u32 - 10);
    assert_eq!(window.pixel(inside.0, inside.1), [255, 255, 255, 255]);
    window.key(NamedKey::Escape);
    assert!(!window.view.is_popup_bubble_open());
    assert_eq!(window.view.popup_bubble_rect(), None);
    let mut fading = vec![window.pixel(inside.0, inside.1)[0]];
    for _ in 0..4 {
        let copy = window.next_ui_frame().expect("on its way");
        // As large as it was, but for the shadow's faint edge.
        let now = size(&copy);
        assert!(now.0 as f32 >= card.width && now <= last, "{now:?}");
        fading.push(window.pixel(inside.0, inside.1)[0]);
    }
    assert!(fading.is_sorted_by(|a, b| a > b), "{fading:?}");
    // The GPU lost meanwhile, it is drawn again, as faint, and goes on.
    window.view.did_lose_context();
    assert_eq!(Some(&window.pixel(inside.0, inside.1)[0]), fading.last());
    window.next_ui_frame().expect("on its way");
    assert!(Some(&window.pixel(inside.0, inside.1)[0]) < fading.last());
    window.click(inside.0 as f32, inside.1 as f32);
    window.until_pixel(600, 300, BLUE);
    while window.next_ui_frame().is_some() {}
    assert_eq!(window.pixel(inside.0, inside.1), BLUE);
    assert!(window.next_ui_begin_frame().is_none());
    window.close();
}

#[test]
fn the_fullscreen_hint_fades_in_and_out() {
    let page = "<style>html,:fullscreen{height:100%;background:#008000}</style>\
        <script>onclick=()=>document.documentElement.requestFullscreen()</script>";
    let server = server(&[("/", page)]);
    let mut window = Window::open(Size::new(800, 600), 1.0);
    window.view.set_show_fullscreen_bubble(true);
    window.load(&server.url("/"));
    window.view.set_animation_mode(ui::AnimationMode::Full);
    window.click(400.0, 300.0);
    let start = Instant::now();
    while !window.view.is_tab_fullscreen() {
        assert!(start.elapsed() < TIMEOUT, "the page is shown fullscreen");
        window.send_begin_frames();
        while let Ok(msg) = window.viz.try_recv() {
            window.viz_message(msg);
        }
        if let Ok((tab, event)) = window.host.recv_timeout(Duration::from_millis(5)) {
            window.view.on_contents_event(tab, event);
        }
    }
    let pill = window.view.fullscreen_bubble_rect().expect("the hint");
    let inside = (pill.x as u32 + 8, (pill.y + pill.height / 2.0) as u32);
    // The page under it all first.
    window.until_pixel(400, 5, GREEN);
    while window.next_ui_frame().is_some() {}
    let shown = window.pixel(inside.0, inside.1);
    assert!(shown[1] < 100, "{shown:?}");

    let deadline = window.view.next_deadline().expect("it goes");
    assert!(window.view.tick_fullscreen_bubble(deadline));
    assert_eq!(window.view.fullscreen_bubble_rect(), None);
    let mut seen = vec![window.pixel(inside.0, inside.1)[1]];
    assert_eq!(seen[0], shown[1]);
    while window.next_ui_frame().is_some() {
        seen.push(window.pixel(inside.0, inside.1)[1]);
    }
    assert!(seen.is_sorted(), "{seen:?}");
    assert!((10..=20).contains(&seen.len()), "{seen:?}");
    assert_eq!(seen.last(), Some(&GREEN[1]));
    window.close();
}

#[test]
fn a_row_in_the_sidebar_shows_its_tab() {
    let server = server(&[("/green", GREEN_PAGE), ("/blue", BLUE_PAGE)]);
    let mut window = Window::open(Size::new(800, 600), 1.0);
    window.load(&server.url("/green"));
    window.shortcut("t");
    window.load(&server.url("/blue"));
    window.toggle_sidebar();
    window.until_pixel(280, 20, BLUE);
    // The first row, under the buttons, the field and new tab.
    window.click(100.0, 126.0 + 18.0);
    assert_eq!(window.view.active_tab_index(), 0);
    window.until_pixel(280, 20, GREEN);
    // A row is its tab's, wherever the tab is: with the first closed, the
    // first row is the blue one, whose id is 1.
    window.shortcut("w");
    window.until_pixel(280, 20, BLUE);
    window.shortcut("t");
    window.load(&server.url("/green"));
    window.until_pixel(280, 20, GREEN);
    window.click(100.0, 126.0 + 18.0);
    assert_eq!(window.view.active_tab_index(), 0);
    window.until_pixel(280, 20, BLUE);
    window.close();
}

#[test]
fn dragging_the_sidebar_s_edge_resizes_the_page_within_bounds() {
    let server = server(&[("/", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(800, 600), 1.0);
    window.load(&server.url("/"));
    window.toggle_sidebar();
    let drag = |window: &mut Window, from: f32, to: f32| {
        window.view.pointer_moved(PointF::new(from, 300.0));
        assert_eq!(window.view.cursor(), CursorType::EastWestResize);
        window.view.mouse_input(MouseButton::Left, true);
        window.view.pointer_moved(PointF::new(to, 300.0));
        window.view.mouse_input(MouseButton::Left, false);
    };
    let page_x = |window: &Window| window.view.web_view_bounds(TabId(0)).unwrap().x;
    // From the middle of the gap right of it, 8 wide: the page is 8 from
    // the sidebar.
    drag(&mut window, 264.0, 364.0);
    assert_eq!(page_x(&window), 368.0);
    // No wider than half the window, no narrower than 200.
    drag(&mut window, 364.0, 700.0);
    assert_eq!(page_x(&window), 408.0);
    drag(&mut window, 404.0, 10.0);
    assert_eq!(page_x(&window), 208.0);
    // The page's renderer is told its new size.
    window.until_pixel(220, 20, GREEN);
    window.close();
}

#[test]
fn the_sidebar_is_no_wider_than_half_a_narrow_window() {
    let server = server(&[("/", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    window.toggle_sidebar();
    assert_eq!(
        window.view.web_view_bounds(TabId(0)),
        Some(RectF::new(208.0, 8.0, 184.0, 284.0))
    );
    window.close();
}

#[test]
fn the_ui_turns_dark_and_light_again_and_the_page_stays_as_it_is() {
    let server = server(&[("/", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(800, 600), 1.0);
    window.load(&server.url("/"));
    // Right of the new tab button; above the field; in the field, right
    // of its text; the page.
    let strip = (790, 3);
    let toolbar = (400, TOOLBAR_Y as u32 + 2);
    let field = (400, TOOLBAR_Y as u32 + 20);
    let page = (400, TOP as u32 + 50);
    let at = |window: &mut Window, (x, y): (u32, u32)| window.pixel(x, y);
    assert_eq!(at(&mut window, strip), [222, 225, 230, 255]);
    assert_eq!(at(&mut window, toolbar), [241, 243, 244, 255]);
    assert_eq!(at(&mut window, field), [222, 225, 229, 255]);
    window.view.set_color_mode(ColorMode::Dark);
    assert_eq!(window.view.color_mode(), ColorMode::Dark);
    // Chrome's dark frame, toolbar and address field.
    assert_eq!(at(&mut window, strip), [32, 33, 36, 255]);
    assert_eq!(at(&mut window, toolbar), [53, 54, 58, 255]);
    assert_eq!(at(&mut window, field), [32, 33, 36, 255]);
    assert_eq!(at(&mut window, page), GREEN);
    // The sidebar, and its active row (left of the title), dark too.
    window.toggle_sidebar();
    window.until_pixel(280, 20, GREEN);
    assert_eq!(window.pixel(100, 590), [53, 54, 58, 255]);
    assert_eq!(window.pixel(14, 126 + 18), [81, 82, 86, 255]);
    window.view.set_color_mode(ColorMode::Light);
    assert_eq!(window.pixel(100, 590), SIDEBAR);
    assert_eq!(window.pixel(14, 126 + 18), [255, 255, 255, 255]);
    assert_eq!(window.pixel(280, 20), GREEN);
    window.close();
}

#[test]
fn the_ui_changes_its_language_and_back() {
    let server = server(&[("/", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(800, 600), 1.0);
    window.load(&server.url("/"));
    window.toggle_sidebar();
    window.until_pixel(280, 20, GREEN);
    // The row that opens a tab, under the field.
    let row = |window: &mut Window| {
        window.draw();
        let copy = window.read_back();
        let stride = copy.size.width as usize * 4;
        let lines = copy.pixels.chunks_exact(stride).skip(82).take(36);
        lines
            .flat_map(|line| line[8 * 4..252 * 4].to_vec())
            .collect::<Vec<u8>>()
    };
    let english = row(&mut window);
    window
        .view
        .set_application_locale(&"zh-TW".parse().unwrap());
    let chinese = row(&mut window);
    assert_ne!(chinese, english);
    window.view.set_application_locale(&l10n::ENGLISH);
    assert_eq!(row(&mut window), english);
    window.close();
}

#[test]
fn the_sidebar_s_rows_scroll_cut_to_their_list() {
    let server = server(&[("/", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(800, 300), 1.0);
    window.load(&server.url("/"));
    for _ in 0..5 {
        window.shortcut("t");
    }
    window.toggle_sidebar();
    // Six rows of 36, 2 apart, from 126 (226 of them) in a list down to
    // 292 (166). The last, new and shown, scrolled to: at the bottom.
    const ACTIVE: [u8; 4] = [255, 255, 255, 255];
    assert_eq!(window.pixel(14, 274), ACTIVE);
    // Up past the top: the fourth row (240 to 276), not shown, is there.
    window.view.pointer_moved(PointF::new(100.0, 220.0));
    window.view.wheel(ScrollDelta::Pixels { x: 0.0, y: -100.0 });
    assert_eq!(window.pixel(14, 274), SIDEBAR);
    // The first shown: at the top. Scrolled 20 down, it is cut at the
    // list's top: New Tab's row above stays.
    window.shortcut("1");
    assert_eq!(window.pixel(14, 130), ACTIVE);
    window.view.wheel(ScrollDelta::Pixels { x: 0.0, y: 20.0 });
    assert_eq!(window.pixel(14, 130), ACTIVE);
    assert_eq!(window.pixel(14, 115), SIDEBAR);
    // A click goes to the row where it is now: the second (144 to 180).
    window.click(100.0, 160.0);
    assert_eq!(window.view.active_tab_index(), 1);
    // The page didn't move.
    assert_eq!(
        window.view.web_view_bounds(TabId(1)),
        Some(RectF::new(268.0, 8.0, 524.0, 284.0))
    );
    window.close();
}

/// Cmd+Shift+L (Ctrl+Shift+L elsewhere; Shift makes it `L`).
fn toggle_collapsed(window: &mut Window) {
    window
        .view
        .set_modifiers(ModifiersState::SUPER | ModifiersState::SHIFT);
    press(
        &mut window.view,
        Key::Character("L".into()),
        Some("L".into()),
    );
    window.view.set_modifiers(ModifiersState::empty());
}

#[test]
fn the_page_beside_the_sidebar_is_a_card_with_round_corners_its_sad_tab_too() {
    let server = server(&[("/", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(800, 600), 1.0);
    window.load(&server.url("/"));
    window.toggle_sidebar();
    window.until_pixel(280, 20, GREEN);
    // The card from (268, 8) to (792, 592), its corners' radius 8: the
    // corners' own pixels are the gap's.
    assert_eq!(window.pixel(268, 8), SIDEBAR);
    assert_eq!(window.pixel(791, 591), SIDEBAR);
    assert_eq!(window.pixel(276, 16), GREEN);
    assert_eq!(window.pixel(784, 8), GREEN);
    let sad = Color::rgb(248, 249, 250).premultiplied();
    window.view.navigate("about:crash");
    window.until_pixel(280, 20, sad);
    assert_eq!(window.pixel(268, 8), SIDEBAR);
    assert_eq!(window.pixel(791, 591), SIDEBAR);
    window.close();
}

#[test]
fn collapsed_the_sidebar_floats_over_the_page_from_the_left_edge() {
    let server = server(&[("/green", GREEN_PAGE), ("/blue", BLUE_PAGE)]);
    let mut window = Window::open(Size::new(800, 600), 1.0);
    window.load(&server.url("/green"));
    window.shortcut("t");
    window.load(&server.url("/blue"));
    window.toggle_sidebar();
    // Where the pointer is isn't known yet: not at the edge.
    toggle_collapsed(&mut window);
    window.until_pixel(100, 300, BLUE);
    toggle_collapsed(&mut window);
    window.view.pointer_moved(PointF::new(500.0, 300.0));
    toggle_collapsed(&mut window);
    // The page takes the window, 8 from its edges.
    let card = Some(RectF::new(8.0, 8.0, 784.0, 584.0));
    assert_eq!(window.view.web_view_bounds(TabId(1)), card);
    window.until_pixel(100, 300, BLUE);
    // The pointer at the left edge floats it over the page, which stays.
    window.view.pointer_moved(PointF::new(2.0, 300.0));
    assert_eq!(window.pixel(100, 300), SIDEBAR);
    assert_eq!(window.view.web_view_bounds(TabId(1)), card);
    // Over it, it stays; a row there is the row's, not the page's.
    window.click(100.0, 126.0 + 18.0);
    assert_eq!(window.view.active_tab_index(), 0);
    assert_eq!(window.pixel(100, 300), SIDEBAR);
    window.until_pixel(500, 300, GREEN);
    // Off it, it goes.
    window.view.pointer_moved(PointF::new(500.0, 300.0));
    assert_eq!(window.pixel(100, 300), GREEN);
    // Cmd+L floats it with the field's keys; Escape puts it away.
    window.shortcut("l");
    assert!(window.view.omnibox().is_focused());
    assert_eq!(window.pixel(100, 300), SIDEBAR);
    window.key(NamedKey::Escape);
    assert_eq!(window.pixel(100, 300), GREEN);
    // Pressed in it, it stays while the button is down, wherever the
    // pointer goes.
    window.view.pointer_moved(PointF::new(2.0, 300.0));
    window.view.pointer_moved(PointF::new(100.0, 400.0));
    window.view.mouse_input(MouseButton::Left, true);
    window.view.pointer_moved(PointF::new(500.0, 300.0));
    assert_eq!(window.pixel(100, 300), SIDEBAR);
    window.view.mouse_input(MouseButton::Left, false);
    window.view.pointer_moved(PointF::new(501.0, 300.0));
    assert_eq!(window.pixel(100, 300), GREEN);
    // Out of the window from the edge, it goes too.
    window.view.pointer_moved(PointF::new(2.0, 300.0));
    assert_eq!(window.pixel(100, 300), SIDEBAR);
    window.view.pointer_left_window();
    assert_eq!(window.pixel(100, 300), GREEN);
    // Expanded again: the card right of it.
    toggle_collapsed(&mut window);
    assert_eq!(
        window.view.web_view_bounds(TabId(0)),
        Some(RectF::new(268.0, 8.0, 524.0, 584.0))
    );
    // Across the top there is nothing to collapse: back in the sidebar,
    // it is as it was.
    window.toggle_sidebar();
    toggle_collapsed(&mut window);
    assert_eq!(
        window.view.web_view_bounds(TabId(0)),
        Some(RectF::new(0.0, TOP, 800.0, 600.0 - TOP))
    );
    window.toggle_sidebar();
    assert_eq!(
        window.view.web_view_bounds(TabId(0)),
        Some(RectF::new(268.0, 8.0, 524.0, 584.0))
    );
    window.close();
}

/// What a page left in `localStorage` is there after the tab took the
/// other engine for a wasm document and back: the renderer's new DOM gets
/// its areas from the browser again.
#[test]
fn local_storage_outlasts_the_engine_taken_for_a_wasm_document() {
    let server = TestServer::start(HashMap::from([
        (
            "/write".to_owned(),
            Route::ok(
                "text/html",
                "<script>localStorage.kept = 'yes'; document.title = 'written'</script>",
            ),
        ),
        (
            "/wasm".to_owned(),
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><meta name="script" content="wasm"><title>wasm</title>"#,
            ),
        ),
        (
            "/read".to_owned(),
            Route::ok(
                "text/html",
                "<script>document.title = 'kept ' + localStorage.kept</script>",
            ),
        ),
    ]))
    .expect("the test server starts");
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.view.navigate(&server.url("/write"));
    window.until(|msg| matches!(msg, RendererHostMsg::UpdateTitle(title) if title == "written"));
    window.view.navigate(&server.url("/wasm"));
    window.until(|msg| matches!(msg, RendererHostMsg::UpdateTitle(title) if title == "wasm"));
    window.view.navigate(&server.url("/read"));
    let mut title = String::new();
    window.until(|msg| match msg {
        RendererHostMsg::UpdateTitle(read) if read.starts_with("kept") => {
            title = read.as_str().to_owned();
            true
        }
        _ => false,
    });
    assert_eq!(title, "kept yes");
    window.close();
}

/// F5 reloads, validating the page with the server; Shift+F5 reloads past
/// the HTTP cache (`no-cache`), as Chrome's do.
#[test]
fn shift_reload_goes_past_the_http_cache() {
    let server = TestServer::start(
        [(
            "/".to_owned(),
            Route::ok("text/html", GREEN_PAGE)
                .with_header("Cache-Control", "max-age=60")
                .with_header("ETag", "\"g\"")
                .revalidated(),
        )]
        .into_iter()
        .collect(),
    )
    .expect("test server starts");
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    window.key(NamedKey::F5);
    window.until_loaded();
    window.view.set_modifiers(ModifiersState::SHIFT);
    window.key(NamedKey::F5);
    window.view.set_modifiers(ModifiersState::empty());
    window.until_loaded();
    let sent: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|request| request.target == "/")
        .map(|request| {
            (
                request.header("cache-control").map(str::to_owned),
                request.header("if-none-match").map(str::to_owned),
            )
        })
        .collect();
    assert_eq!(
        sent,
        [
            (None, None),
            (Some("max-age=0".to_owned()), Some("\"g\"".to_owned())),
            (Some("no-cache".to_owned()), None),
        ]
    );
    window.close();
}

/// The middle of the first of the `count` URLs the popup blocker's bubble
/// lists, from the card's bottom: what is above them may take more lines.
fn first_blocked_url(card: RectF, count: u8) -> PointF {
    let (padding, row, gap) = (12.0, 28.0, 2.0);
    let count = f32::from(count);
    let list = count * row + (count - 1.0) * gap;
    PointF::new(card.x + 80.0, card.bottom() - padding - list + row / 2.0)
}

/// End-to-end popup blocker indicator & floating bubble inside `BrowserView`:
/// unprompted popups show the trailing omnibox badge without focusing the
/// address field, the bubble composites over the green web page in Light and
/// Dark modes, clicking the indicator again closes without bouncing back,
/// clicking a blocked row reopens it as a foreground tab, and the radio
/// permission toggles immediate allow/block behavior.
#[test]
fn popup_blocker_indicator_bubble_reopen_permission_and_pixels() {
    let server = TestServer::start(HashMap::from([
        (
            "/".to_owned(),
            Route::ok(
                "text/html",
                "<style>html,body{margin:0;background:#008000;height:100%}</style>\
                 <script>\
                   window.open('/p1');\
                   window.open('/p2');\
                 </script>",
            ),
        ),
        (
            "/p1".to_owned(),
            Route::ok("text/html", "<title>popup-one</title><p>one</p>"),
        ),
        (
            "/p2".to_owned(),
            Route::ok("text/html", "<title>popup-two</title><p>two</p>"),
        ),
        (
            "/p3".to_owned(),
            Route::ok("text/html", "<title>popup-three</title><p>three</p>"),
        ),
    ]))
    .expect("test server starts");

    let mut window = Window::open(Size::new(800, 600), 1.0);
    let tab0 = window.view.web_contents().tab();
    window
        .view
        .update_contents(tab0, |c, _| c.set_block_popups_override(Some(true)));
    window.load(&server.url("/"));
    window.until_pixel(600, 200, GREEN);

    assert_eq!(window.view.tab_count(), 1);
    assert_eq!(window.view.popup_indicator(), PopupIndicator::Blocked);
    let indicator = window
        .view
        .popup_indicator_rect()
        .expect("indicator shown inside omnibox");
    let omni = window.view.omnibox_rect();
    assert!(indicator.x >= omni.x && indicator.right() <= omni.right());

    // Hovering the indicator yields default arrow cursor, not omnibox I-beam.
    let btn_center = PointF::new(
        indicator.x + indicator.width / 2.0,
        indicator.y + indicator.height / 2.0,
    );
    window.view.pointer_moved(btn_center);
    assert_eq!(window.view.cursor(), CursorType::Pointer);

    // Click indicator -> opens bubble without focusing omnibox.
    window.click(btn_center.x, btn_center.y);
    assert!(window.view.is_popup_bubble_open());
    assert!(!window.view.omnibox().is_focused());
    let card = window.view.popup_bubble_rect().expect("bubble card rect");
    assert!(card.bottom() > TOP, "bubble overlaps the web view area");

    // Verify bubble composites ABOVE the green web page (white card in Light mode).
    let sample_x = (card.right() - 16.0) as u32;
    let sample_y = (card.bottom() - 10.0) as u32;
    assert_ne!(window.pixel(sample_x, sample_y), GREEN);
    assert_eq!(window.pixel(sample_x, sample_y), [255, 255, 255, 255]);

    // Dark mode repaints the floating bubble with the dark bubble surface color.
    window.view.set_color_mode(ColorMode::Dark);
    assert_eq!(window.pixel(sample_x, sample_y), [41, 42, 45, 255]);
    window.view.set_color_mode(ColorMode::Light);

    // Clicking the indicator button while open closes cleanly without toggling back open.
    window.click(btn_center.x, btn_center.y);
    assert!(!window.view.is_popup_bubble_open());

    // Reopen bubble and click the first blocked popup row (`/p1`) -> opens foreground tab.
    window.click(btn_center.x, btn_center.y);
    assert!(window.view.is_popup_bubble_open());
    let card = window.view.popup_bubble_rect().unwrap();
    let first = first_blocked_url(card, 2);
    window.click(first.x, first.y);
    assert!(!window.view.is_popup_bubble_open());
    assert_eq!(window.view.tab_count(), 2);
    window.until(|msg| matches!(msg, RendererHostMsg::UpdateTitle(t) if t == "popup-one"));

    // Switch back to tab 0, open bubble, and click "Always allow" radio.
    window.view.activate(tab0);
    window.click(btn_center.x, btn_center.y);
    assert!(window.view.is_popup_bubble_open());
    let card = window.view.popup_bubble_rect().unwrap();
    // Allow radio center: padding 12 + header 24 + gap 8 + 13 = card.y + 57.
    window.click(card.x + 80.0, card.y + 57.0);
    assert!(window.view.is_popup_bubble_open());
    assert_eq!(window.view.popup_indicator(), PopupIndicator::Allowed);
    assert!(window.view.web_contents().is_popup_allowed_for_top_origin());

    // Subsequent unprompted popup from tab 0 now opens immediately.
    let opener = window.view.web_contents().frame_tree().root_local_token();
    window.view.on_renderer_message(
        tab0,
        &RendererHostMsg::CreateNewWindow {
            request_id: 99,
            opener,
            url: protocol::BoundedUrl::try_new(server.url("/p3")).unwrap(),
            name: protocol::BoundedFrameName::new(),
            user_gesture: false,
            noopener: true,
            noreferrer: false,
            referrer_policy: Default::default(),
            post_data: None,
            form_submission: false,
        },
    );
    assert_eq!(window.view.tab_count(), 3);
    window.until(|msg| matches!(msg, RendererHostMsg::UpdateTitle(t) if t == "popup-three"));

    // Back to tab 0: toggle back to "Continue blocking" via the second radio.
    window.view.activate(tab0);
    window.click(btn_center.x, btn_center.y);
    let card = window.view.popup_bubble_rect().unwrap();
    // Block radio: over the first URL, the separator (1) and a gap (8) on each side of it.
    let first = first_blocked_url(card, 1);
    window.click(first.x, first.y - 14.0 - 17.0 - 13.0);
    assert!(!window.view.web_contents().is_popup_allowed_for_top_origin());
    assert_eq!(window.view.popup_indicator(), PopupIndicator::Blocked);

    window.close();
}

/// Verifies every popup bubble close trigger (Escape, outside click, tab switch,
/// resize, window blur, layout/sidebar toggles, main navigation/crash, and
/// `<select>` popup menu mutual exclusion) plus collapsed floating sidebar
/// persistence while the bubble extends over the page.
#[test]
fn popup_blocker_bubble_close_triggers_and_floating_sidebar_and_opaque() {
    let server = TestServer::start(HashMap::from([
        (
            "/".to_owned(),
            Route::ok(
                "text/html",
                "<style>html,body{margin:0;background:#008000;height:100%}</style>\
                 <button id='btn' style='position:fixed;left:20px;top:20px;width:100px;height:40px'>ok</button>\
                 <div id='out'>0</div>\
                 <script>\
                   let clicks = 0, escs = 0;\
                   document.getElementById('btn').onclick = () => {\
                     clicks++; document.getElementById('out').textContent = 'c=' + clicks + ',e=' + escs;\
                   };\
                   window.onkeydown = (e) => {\
                     if (e.key === 'Escape') { escs++; document.getElementById('out').textContent = 'c=' + clicks + ',e=' + escs; }\
                   };\
                   window.open('/blocked');\
                 </script>",
            ),
        ),
        ("/blocked".to_owned(), Route::ok("text/html", "<p>b</p>")),
        ("/other".to_owned(), Route::ok("text/html", "<p>other</p>")),
    ]))
    .expect("test server starts");

    let mut window = Window::open(Size::new(800, 600), 1.0);
    let tab0 = window.view.web_contents().tab();
    window
        .view
        .update_contents(tab0, |c, _| c.set_block_popups_override(Some(true)));
    window.load(&server.url("/"));
    window.until_pixel(600, 200, GREEN);

    let open_bubble = |window: &mut Window| {
        let ind = window.view.popup_indicator_rect().expect("indicator");
        window.click(ind.x + ind.width / 2.0, ind.y + ind.height / 2.0);
        assert!(window.view.is_popup_bubble_open());
    };

    // 1. Escape closes the bubble without reaching the page.
    open_bubble(&mut window);
    window.key(NamedKey::Escape);
    assert!(!window.view.is_popup_bubble_open());
    assert_eq!(window.out_of(tab0), "0");

    // 2. Clicking outside on the web page closes the bubble AND reaches `#btn`.
    open_bubble(&mut window);
    window.click(50.0, TOP + 35.0);
    assert!(!window.view.is_popup_bubble_open());
    window.until_out(tab0, "c=1,e=0");

    // 3. Resize closes the bubble.
    open_bubble(&mut window);
    window.view.resize(Size::new(820, 600), 1.0);
    assert!(!window.view.is_popup_bubble_open());
    window.view.resize(Size::new(800, 600), 1.0);

    // 4. Window focus loss closes the bubble.
    open_bubble(&mut window);
    window.view.set_window_focused(false);
    assert!(!window.view.is_popup_bubble_open());
    window.view.set_window_focused(true);

    // 5. Layout switch (`set_ui_layout`) & `ToggleSidebar` close the bubble.
    open_bubble(&mut window);
    window.view.set_ui_layout(UiLayout::Sidebar);
    assert!(!window.view.is_popup_bubble_open());

    // 6. Collapsed floating Sidebar stays floated while the bubble extends past sidebar width.
    window
        .view
        .run(shell::browser_view::Command::ToggleSidebarCollapsed);
    // Bring floating sidebar out by moving pointer to left edge.
    window.view.pointer_moved(PointF::new(1.0, 60.0));
    let ind = window
        .view
        .popup_indicator_rect()
        .expect("indicator visible in floating sidebar");
    window.click(ind.x + ind.width / 2.0, ind.y + ind.height / 2.0);
    assert!(window.view.is_popup_bubble_open());
    let card = window.view.popup_bubble_rect().unwrap();
    assert!(
        card.right() > 260.0,
        "bubble extends cleanly past the 260px sidebar over the page"
    );
    // Move pointer into the part of the bubble over the web page (`x > 260`):
    // sidebar must remain floated and the bubble must composite above the green page.
    window.view.pointer_moved(PointF::new(290.0, card.y + 30.0));
    assert!(window.view.is_popup_bubble_open());
    assert!(
        window.view.popup_indicator_rect().is_some(),
        "floating sidebar stays open while bubble is open"
    );
    assert_eq!(
        window.pixel(40, 400),
        SIDEBAR,
        "floating sidebar remains rendered beneath the bubble when pointer moves onto the bubble"
    );
    assert_eq!(
        window.pixel((card.right() - 12.0) as u32, (card.bottom() - 10.0) as u32),
        [255, 255, 255, 255]
    );

    // ToggleSidebarCollapsed closes the bubble.
    window
        .view
        .run(shell::browser_view::Command::ToggleSidebarCollapsed);
    assert!(!window.view.is_popup_bubble_open());
    window.view.set_ui_layout(UiLayout::Horizontal);

    // 7. Mutual exclusion with `<select>` PopupMenu.
    open_bubble(&mut window);
    window.view.on_renderer_message(
        tab0,
        &RendererHostMsg::ShowPopupMenu {
            id: 1,
            menu: protocol::Unverified::new(protocol::renderer::PopupMenu {
                bounds: RectF::new(10.0, 10.0, 100.0, 24.0),
                font_size: 13.0,
                color: Color::BLACK,
                selected: Some(0),
                right_aligned: false,
                items: vec![protocol::renderer::MenuItem {
                    label: "one".into(),
                    kind: protocol::renderer::MenuItemKind::Option,
                    enabled: true,
                    rtl: false,
                }],
            }),
        },
    );
    assert!(!window.view.is_popup_bubble_open());
    assert!(window.view.popup_menu().is_some());
    // Opening the popup bubble closes an open `<select>` PopupMenu.
    open_bubble(&mut window);
    assert!(window.view.popup_menu().is_none());

    // 8. Tab switch closes the bubble.
    window.view.open_tab(&server.url("/other"), true);
    assert!(window.view.is_popup_bubble_open());
    window.view.run(shell::browser_view::Command::NextTab);
    assert!(!window.view.is_popup_bubble_open());
    window.view.activate(tab0);

    // Same-document navigation preserves the indicator; main-frame navigation clears both.
    let root_tok = window.view.web_contents().frame_tree().root_local_token();
    window.view.on_renderer_message(
        tab0,
        &RendererHostMsg::DidCommitSameDocumentNavigation {
            frame: root_tok,
            url: protocol::BoundedUrl::try_new(server.url("/#frag")).unwrap(),
            replace: false,
            state: None,
            blobs: protocol::BoundedHistoryBlobs::new(),
            resolved_blobs_token: None,
            navigation_id: None,
        },
    );
    assert_eq!(window.view.popup_indicator(), PopupIndicator::Blocked);
    open_bubble(&mut window);
    // Navigate via `WebContents` directly (as a renderer-initiated navigation
    // does, bypassing `BrowserView::navigate`) so `DidCommitNavigation` closes
    // the open bubble.
    window
        .view
        .update_contents(tab0, |c, hosts| c.navigate(hosts, server.url("/other")));
    assert!(window.view.is_popup_bubble_open());
    window.until_loaded();
    assert!(!window.view.is_popup_bubble_open());
    assert_eq!(window.view.popup_indicator(), PopupIndicator::Hidden);

    // Opaque origin (`data:`): shows Blocked indicator and bubble without radio rows,
    // and `about:crash` closes the bubble and hides the indicator.
    window.load("data:text/html,<script>window.open('about:blank')</script>");
    assert_eq!(window.view.popup_indicator(), PopupIndicator::Blocked);
    open_bubble(&mut window);
    let opaque_card = window.view.popup_bubble_rect().unwrap();
    // Without the two 26px radio rows + 8px gap, a 1-item opaque bubble is compact (~105px).
    assert!(opaque_card.height < 130.0, "height={}", opaque_card.height);
    window.view.navigate("about:crash");
    assert!(!window.view.is_popup_bubble_open());
    assert_eq!(window.view.popup_indicator(), PopupIndicator::Hidden);

    window.close();
}

/// Resizing a browser window synchronizes the root chrome frame with the tab's
/// new `LocalSurfaceId` (deferring stale-sized draws until the tab responds or
/// the 4-frame deadline expires), fills deadline gutters with the page's CSS
/// canvas background color, and keeps subsequent chrome-only redraws unblocked.
#[test]
fn top_level_resize_waits_for_tab_sync_and_fills_dark_gutter_on_deadline() {
    const DARK: [u8; 4] = [30, 30, 30, 255];
    let server = server(&[(
        "/",
        "<!DOCTYPE html><style>html, body { margin: 0; background: #1e1e1e }</style>",
    )]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    assert_eq!(window.pixel(50, TOP as u32 + 50), DARK);

    let drain_browser_only = |window: &mut Window| {
        let mut deferred = Vec::new();
        while let Ok(msg) = window.viz.try_recv() {
            let is_tab = matches!(
                &msg,
                VizMsg::FrameSink(sink, _) if *sink != BROWSER_FRAME_SINK
            );
            if is_tab {
                deferred.push(msg);
            } else {
                window.submit(msg);
            }
        }
        deferred
    };

    // 1. Growing the window makes BROWSER_FRAME_SINK pending on tab's new sequence
    //    number and defers drawing the stale 400x300 root onto the 500x400 output.
    let size_500 = Size::new(500, 400);
    window.view.resize(size_500, 1.0);
    let deferred_500 = drain_browser_only(&mut window);
    window.display.resize(size_500, 1.0);
    assert!(
        window.display.has_pending_surfaces(),
        "root frame waits for tab's resized LocalSurfaceId"
    );
    assert!(
        !window.display.draw_and_swap(),
        "stale 400x300 root must not draw onto 500x400 output while pending"
    );

    // Replay any tab messages held above, then let the tab submit its resized frame:
    // both activate together and draw cleanly.
    let tab = window.view.web_contents().frame_sink_id();
    for msg in deferred_500 {
        window.viz_message(msg);
    }
    if window.display.has_pending_surfaces() {
        window.until_frame_from(tab);
    }
    assert!(!window.display.has_pending_surfaces());
    assert_eq!(window.pixel(450, 200), DARK);
    assert_eq!(window.pixel(200, 360), DARK);

    // 2. Growing again to 600x500 WITHOUT letting the tab produce a frame:
    //    stays pending for 3 ticks, forces activation on the 4th tick, and fills
    //    the newly exposed right/bottom gutter strips with the page's DARK color.
    let size_600 = Size::new(600, 500);
    window.view.resize(size_600, 1.0);
    let _held_tab_msgs = drain_browser_only(&mut window);
    window.display.resize(size_600, 1.0);
    assert!(window.display.has_pending_surfaces());
    for tick in 1..=3 {
        assert!(
            window.display.tick_deadlines().is_empty(),
            "must stay pending on tick {tick} of 4"
        );
        assert!(!window.display.draw_and_swap());
    }
    let expired = window.display.tick_deadlines();
    assert!(
        matches!(
            expired.as_slice(),
            [VizHostMsg::FrameTokenChanged(sink, ..)] if *sink == BROWSER_FRAME_SINK
        ),
        "{expired:?}"
    );
    assert!(!window.display.has_pending_surfaces());
    // Read back without letting the tab frame through: right & bottom gutters are DARK!
    let copy = window.read_back();
    assert_eq!(copy.size, size_600);
    let at = |x: u32, y: u32| -> [u8; 4] {
        let i = ((y * copy.size.width + x) * 4) as usize;
        copy.pixels[i..i + 4].try_into().unwrap()
    };
    assert_eq!(
        at(550, 250),
        DARK,
        "right gutter uses page's dark gutter_color"
    );
    assert_eq!(
        at(250, 460),
        DARK,
        "bottom gutter uses page's dark gutter_color"
    );

    // 3. Subsequent chrome-only redraws (e.g. typing in the omnibox) while the tab is
    //    still stalled must activate immediately (0-frame wait, no deadline stall).
    window.view.run(shell::browser_view::Command::FocusLocation);
    press(
        &mut window.view,
        Key::Character("a".into()),
        Some("a".to_owned()),
    );
    let _ = drain_browser_only(&mut window);
    assert!(
        !window.display.has_pending_surfaces(),
        "chrome-only redraw must not stall behind a stalled tab"
    );

    window.close();
}

/// Interactive window resizes coalesce onto Viz's `BeginFrame` cadence, keep
/// a single in-flight `LocalSurfaceId` per tab via backpressure while preserving
/// Viz's activation sync deadline on bounds changes, answer idle ticks with
/// `DidNotProduceFrame`, flush deferred trailing resizes on activation, and
/// unsubscribe from `BeginFrame` once idle.
#[test]
fn interactive_resize_coalesces_until_begin_frame_and_backpressures_tab() {
    const DARK: [u8; 4] = [30, 30, 30, 255];
    let server = server(&[(
        "/",
        "<!DOCTYPE html><style>html, body { margin: 0; background: #1e1e1e }</style>",
    )]);
    let mut window = Window::open(Size::new(400, 300), 1.0);
    window.load(&server.url("/"));
    assert_eq!(window.pixel(50, TOP as u32 + 50), DARK);
    while let Ok(msg) = window.viz.try_recv() {
        window.viz_message(msg);
    }
    while let Ok((tab, event)) = window.host.try_recv() {
        window.view.on_contents_event(tab, event);
    }
    while window.ui_begin_frames.try_recv().is_ok() {}

    let tab_sink = window.view.web_contents().frame_sink_id();
    let initial_seq = window
        .view
        .web_contents()
        .surface_id()
        .local_surface_id
        .parent_sequence_number;

    // 1. Multiple high-frequency interactive resizes + scale change coalesce
    //    without submitting any browser frame or advancing tab LocalSurfaceId
    //    until Viz issues a `BeginFrame` for `BROWSER_FRAME_SINK`.
    window.view.schedule_resize(Size::new(450, 330), 1.0);
    window.view.schedule_resize(Size::new(500, 360), 1.0);
    window.view.schedule_resize(Size::new(500, 360), 2.0);
    window.view.schedule_resize(Size::new(600, 450), 2.0);
    assert_eq!(window.view.size(), Size::new(400, 300));
    assert_eq!(
        window
            .view
            .web_contents()
            .surface_id()
            .local_surface_id
            .parent_sequence_number,
        initial_seq,
        "coalesced resize must not advance tab LocalSurfaceId before BeginFrame"
    );

    let mut saw_needs_true = false;
    while let Ok(msg) = window.viz.try_recv() {
        match &msg {
            VizMsg::FrameSink(sink, CompositorFrameSinkMsg::SubmitCompositorFrame { .. })
                if *sink == BROWSER_FRAME_SINK =>
            {
                panic!("BROWSER_FRAME_SINK must not submit before BeginFrame");
            }
            VizMsg::FrameSink(sink, CompositorFrameSinkMsg::SetNeedsBeginFrame(true))
                if *sink == BROWSER_FRAME_SINK =>
            {
                saw_needs_true = true;
            }
            _ => {}
        }
        window.viz_message(msg);
    }
    assert!(
        saw_needs_true,
        "schedule_resize must subscribe to BeginFrame"
    );

    // `window.viz_message` above may already have issued a BeginFrame to
    // `BROWSER_FRAME_SINK` right after receiving `SetNeedsBeginFrame(true)`.
    window.send_begin_frames();
    assert!(
        window.ui_begin_frames.try_recv().is_ok(),
        "Viz must deliver BeginFrame to BROWSER_FRAME_SINK"
    );
    assert_eq!(
        window.view.on_ui_begin_frame(ui_begin_frame(0.0)),
        Some(Size::new(600, 450)),
        "first BeginFrame flushes the coalesced final (size, scale)"
    );
    assert_eq!(window.view.size(), Size::new(600, 450));
    assert_eq!(window.view.scale(), 2.0);
    let seq_after_first = window
        .view
        .web_contents()
        .surface_id()
        .local_surface_id
        .parent_sequence_number;
    assert_eq!(seq_after_first, initial_seq + 1);
    assert!(window.view.web_contents().is_resize_ack_pending());

    let mut browser_frames = Vec::new();
    let mut deferred_tab = Vec::new();
    while let Ok(msg) = window.viz.try_recv() {
        match &msg {
            VizMsg::FrameSink(
                sink,
                CompositorFrameSinkMsg::SubmitCompositorFrame { frame, .. },
            ) if *sink == BROWSER_FRAME_SINK => {
                browser_frames.push(frame.metadata.deadline_in_frames);
                window.viz_message(msg);
            }
            VizMsg::FrameSink(sink, _) if *sink != BROWSER_FRAME_SINK => {
                deferred_tab.push(msg);
            }
            _ => {
                window.viz_message(msg);
            }
        }
    }
    assert_eq!(
        browser_frames,
        vec![protocol::viz::DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES],
        "exactly one root frame with 4-frame sync deadline must be submitted"
    );
    window.display.resize(Size::new(600, 450), 1.0);
    assert!(window.display.has_pending_surfaces());

    // 2. While the tab's `seq_after_first` has not yet activated in Viz,
    //    another interactive resize updates chrome bounds but holds tab's
    //    LocalSurfaceId steady AND keeps `deadline_in_frames == 4` so Viz's
    //    pending activation wait is not prematurely canceled.
    window.view.schedule_resize(Size::new(680, 480), 2.0);
    window.send_begin_frames();
    assert!(window.ui_begin_frames.try_recv().is_ok());
    assert_eq!(
        window.view.on_ui_begin_frame(ui_begin_frame(0.0)),
        Some(Size::new(680, 480))
    );
    assert_eq!(
        window
            .view
            .web_contents()
            .surface_id()
            .local_surface_id
            .parent_sequence_number,
        seq_after_first,
        "backpressure must keep tab LocalSurfaceId unchanged while ack pending"
    );

    let mut second_deadlines = Vec::new();
    while let Ok(msg) = window.viz.try_recv() {
        match &msg {
            VizMsg::FrameSink(
                sink,
                CompositorFrameSinkMsg::SubmitCompositorFrame { frame, .. },
            ) if *sink == BROWSER_FRAME_SINK => {
                second_deadlines.push(frame.metadata.deadline_in_frames);
                window.viz_message(msg);
            }
            VizMsg::FrameSink(sink, _) if *sink != BROWSER_FRAME_SINK => {
                deferred_tab.push(msg);
            }
            _ => {
                window.viz_message(msg);
            }
        }
    }
    assert_eq!(
        second_deadlines,
        vec![protocol::viz::DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES],
        "bounds change during resize backpressure must preserve 4-frame sync deadline"
    );
    window.display.resize(Size::new(680, 480), 1.0);

    // 3. A pure chrome redraw (typing in omnibox) while backpressure is pending
    //    must still use deadline 0 so UI never stalls behind a slow tab.
    window.view.run(shell::browser_view::Command::FocusLocation);
    press(
        &mut window.view,
        Key::Character("z".into()),
        Some("z".to_owned()),
    );
    let mut chrome_deadlines = Vec::new();
    while let Ok(msg) = window.viz.try_recv() {
        match &msg {
            VizMsg::FrameSink(
                sink,
                CompositorFrameSinkMsg::SubmitCompositorFrame { frame, .. },
            ) if *sink == BROWSER_FRAME_SINK => {
                chrome_deadlines.push(frame.metadata.deadline_in_frames);
                window.viz_message(msg);
            }
            VizMsg::FrameSink(sink, _) if *sink != BROWSER_FRAME_SINK => {
                deferred_tab.push(msg);
            }
            _ => {
                window.viz_message(msg);
            }
        }
    }
    assert!(
        !chrome_deadlines.is_empty() && chrome_deadlines.iter().all(|&d| d == 0),
        "pure chrome redraw must keep deadline 0 even while resize backpressure is pending"
    );

    // 4. An idle BeginFrame tick while still waiting on tab activation must
    //    answer Viz with `DidNotProduceFrame` so BeginFrameSource does not stall.
    window.send_begin_frames();
    assert!(window.ui_begin_frames.try_recv().is_ok());
    assert_eq!(window.view.on_ui_begin_frame(ui_begin_frame(0.0)), None);
    let mut saw_dnpf = false;
    while let Ok(msg) = window.viz.try_recv() {
        if matches!(
            &msg,
            VizMsg::FrameSink(sink, CompositorFrameSinkMsg::DidNotProduceFrame)
                if *sink == BROWSER_FRAME_SINK
        ) {
            saw_dnpf = true;
        }
        if matches!(&msg, VizMsg::FrameSink(sink, _) if *sink != BROWSER_FRAME_SINK) {
            deferred_tab.push(msg);
        } else {
            window.viz_message(msg);
        }
    }
    assert!(
        saw_dnpf,
        "no-op UI BeginFrame must emit DidNotProduceFrame so BeginFrameSource clears pending"
    );

    // 5. Replay deferred tab messages and let the tab activate `seq_after_first`:
    //    FrameTokenChanged clears backpressure and immediately pipelines the
    //    trailing deferred resize (`680x480`, `seq_after_first + 1`) to the tab
    //    and BROWSER root frame without waiting for an extra UI BeginFrame.
    for msg in deferred_tab {
        window.viz_message(msg);
    }
    let start = Instant::now();
    while window
        .view
        .web_contents()
        .surface_id()
        .local_surface_id
        .parent_sequence_number
        == seq_after_first
    {
        assert!(
            start.elapsed() < TIMEOUT,
            "tab activates first resized lsid and immediately pipelines deferred resize"
        );
        window.send_begin_frames();
        if let Ok(msg) = window.viz.recv_timeout(Duration::from_millis(5)) {
            assert!(
                !matches!(
                    &msg,
                    VizMsg::FrameSink(sink, CompositorFrameSinkMsg::SetNeedsBeginFrame(false))
                        if *sink == BROWSER_FRAME_SINK
                ),
                "BROWSER_FRAME_SINK must not unsubscribe while resize ack or deferred resize is pending"
            );
            window.viz_message(msg);
        }
        while let Ok((tab, event)) = window.host.try_recv() {
            window.view.on_contents_event(tab, event);
        }
    }
    assert_eq!(
        window
            .view
            .web_contents()
            .surface_id()
            .local_surface_id
            .parent_sequence_number,
        seq_after_first + 1,
        "FrameTokenChanged must immediately pipeline deferred resize to tab without waiting for an extra UI BeginFrame"
    );
    assert!(
        window.view.web_contents().is_resize_ack_pending(),
        "pipelined deferred resize must re-arm backpressure for the new lsid"
    );
    let mut saw_pipelined_browser_frame = false;
    while let Ok(msg) = window.viz.try_recv() {
        if let VizMsg::FrameSink(sink, CompositorFrameSinkMsg::SubmitCompositorFrame { frame, .. }) =
            &msg
            && *sink == BROWSER_FRAME_SINK
            && frame
                .metadata
                .activation_dependencies
                .iter()
                .any(|id| id.local_surface_id.parent_sequence_number == seq_after_first + 1)
        {
            assert_eq!(
                frame.metadata.deadline_in_frames,
                protocol::viz::DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES
            );
            saw_pipelined_browser_frame = true;
        }
        window.viz_message(msg);
    }
    assert!(
        saw_pipelined_browser_frame,
        "pipelined flush on FrameTokenChanged must update BROWSER's embedded SurfaceRange immediately"
    );

    // 6. Once the trailing resize activates with no further work queued,
    //    BROWSER_FRAME_SINK unsubscribes (`SetNeedsBeginFrame(false)`).
    let mut saw_needs_false = false;
    let start = Instant::now();
    while !saw_needs_false {
        assert!(
            start.elapsed() < TIMEOUT,
            "BROWSER_FRAME_SINK unsubscribes once trailing resize activates"
        );
        window.send_begin_frames();
        while let Ok(msg) = window.viz.try_recv() {
            if matches!(
                &msg,
                VizMsg::FrameSink(sink, CompositorFrameSinkMsg::SetNeedsBeginFrame(false))
                    if *sink == BROWSER_FRAME_SINK
            ) {
                saw_needs_false = true;
            }
            window.viz_message(msg);
        }
        while let Ok((tab, event)) = window.host.try_recv() {
            window.view.on_contents_event(tab, event);
        }
        if window.ui_begin_frames.try_recv().is_ok() {
            window.view.on_ui_begin_frame(ui_begin_frame(0.0));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!window.view.web_contents().has_pending_resize_work());
    assert_eq!(window.view.web_contents().frame_sink_id(), tab_sink);

    // 7. When a tab stalls and never sends `FrameTokenChanged`, backpressure
    //    expires after `MAX_RESIZE_BACKPRESSURE_FRAMES` UI `BeginFrame` ticks
    //    and `on_ui_begin_frame` flushes the deferred size directly.
    let seq_before_timeout = window
        .view
        .web_contents()
        .surface_id()
        .local_surface_id
        .parent_sequence_number;
    window.view.schedule_resize(Size::new(720, 500), 2.0);
    window.send_begin_frames();
    let _ = window.ui_begin_frames.try_recv();
    assert_eq!(
        window.view.on_ui_begin_frame(ui_begin_frame(0.0)),
        Some(Size::new(720, 500))
    );
    assert_eq!(
        window
            .view
            .web_contents()
            .surface_id()
            .local_surface_id
            .parent_sequence_number,
        seq_before_timeout + 1
    );
    window.view.schedule_resize(Size::new(760, 520), 2.0);
    window.send_begin_frames();
    let _ = window.ui_begin_frames.try_recv();
    assert_eq!(
        window.view.on_ui_begin_frame(ui_begin_frame(0.0)),
        Some(Size::new(760, 520))
    );
    assert_eq!(
        window
            .view
            .web_contents()
            .surface_id()
            .local_surface_id
            .parent_sequence_number,
        seq_before_timeout + 1,
        "second size is deferred while tab backpressure is armed"
    );
    for _ in 0..5 {
        window.send_begin_frames();
        let _ = window.ui_begin_frames.try_recv();
        assert_eq!(window.view.on_ui_begin_frame(ui_begin_frame(0.0)), None);
    }
    assert_eq!(
        window
            .view
            .web_contents()
            .surface_id()
            .local_surface_id
            .parent_sequence_number,
        seq_before_timeout + 2,
        "on_ui_begin_frame must flush deferred resize once backpressure expires"
    );

    window.close();
}

/// Dragging the sidebar splitter coalesces intermediate pointer moves onto
/// Viz's `BeginFrame` cadence, and releasing the mouse flushes any remaining
/// pending width immediately.
#[test]
fn sidebar_drag_coalesces_until_begin_frame_and_flushes_on_mouse_up() {
    let server = server(&[("/", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(800, 600), 1.0);
    window.load(&server.url("/"));
    window.toggle_sidebar();
    while let Ok(msg) = window.viz.try_recv() {
        window.viz_message(msg);
    }
    while let Ok((tab, event)) = window.host.try_recv() {
        window.view.on_contents_event(tab, event);
    }
    while window.ui_begin_frames.try_recv().is_ok() {}

    let page_x = |window: &Window| window.view.web_view_bounds(TabId(0)).unwrap().x;
    assert_eq!(page_x(&window), 268.0);

    // Grab splitter edge and send 5 pointer moves without releasing.
    window.view.pointer_moved(PointF::new(264.0, 300.0));
    window.view.mouse_input(MouseButton::Left, true);
    while let Ok(msg) = window.viz.try_recv() {
        window.viz_message(msg);
    }
    for x in [284.0, 304.0, 324.0, 344.0, 364.0] {
        window.view.pointer_moved(PointF::new(x, 300.0));
    }
    assert_eq!(
        page_x(&window),
        268.0,
        "sidebar drag must coalesce until Viz BeginFrame"
    );
    let mut saw_needs_true = false;
    while let Ok(msg) = window.viz.try_recv() {
        match &msg {
            VizMsg::FrameSink(sink, CompositorFrameSinkMsg::SubmitCompositorFrame { .. })
                if *sink == BROWSER_FRAME_SINK =>
            {
                panic!("sidebar drag must not submit browser frame before BeginFrame");
            }
            VizMsg::FrameSink(sink, CompositorFrameSinkMsg::SetNeedsBeginFrame(true))
                if *sink == BROWSER_FRAME_SINK =>
            {
                saw_needs_true = true;
            }
            _ => {}
        }
        window.viz_message(msg);
    }
    assert!(saw_needs_true);

    // One UI BeginFrame flushes the coalesced final dragged width once.
    window.send_begin_frames();
    assert!(window.ui_begin_frames.try_recv().is_ok());
    assert_eq!(window.view.on_ui_begin_frame(ui_begin_frame(0.0)), None);
    assert_eq!(page_x(&window), 368.0);
    let mut submitted = 0usize;
    while let Ok(msg) = window.viz.try_recv() {
        if matches!(
            &msg,
            VizMsg::FrameSink(sink, CompositorFrameSinkMsg::SubmitCompositorFrame { .. })
                if *sink == BROWSER_FRAME_SINK
        ) {
            submitted += 1;
        }
        window.viz_message(msg);
    }
    assert_eq!(
        submitted, 1,
        "coalesced sidebar drag submits exactly 1 frame"
    );

    // Drag further and release mouse button: mouse-up flushes immediately.
    window.view.pointer_moved(PointF::new(384.0, 300.0));
    window.view.pointer_moved(PointF::new(394.0, 300.0));
    assert_eq!(page_x(&window), 368.0);
    window.view.mouse_input(MouseButton::Left, false);
    assert_eq!(page_x(&window), 398.0);

    window.close();
}

/// Transient startup `Resized` bursts that return to the current size (such as
/// Win32 replaying `CW_USEDEFAULT` before the requested inner size) cancel
/// cleanly while coalesced without submitting any browser frame or resizing the
/// tab.
#[test]
fn startup_resize_burst_before_first_frame_coalesces_without_flushing() {
    let mut window = Window::open(Size::new(800, 600), 1.0);
    while let Ok(msg) = window.viz.try_recv() {
        window.viz_message(msg);
    }

    let initial_seq = window
        .view
        .web_contents()
        .surface_id()
        .local_surface_id
        .parent_sequence_number;

    window.view.schedule_resize(Size::new(2858, 1481), 1.0);
    assert_eq!(window.view.size(), Size::new(800, 600));
    window.view.schedule_resize(Size::new(800, 600), 1.0);
    assert_eq!(
        window
            .view
            .web_contents()
            .surface_id()
            .local_surface_id
            .parent_sequence_number,
        initial_seq,
        "canceled startup resize burst must not advance tab LocalSurfaceId"
    );
    assert!(!window.view.web_contents().is_resize_ack_pending());
    while let Ok(msg) = window.viz.try_recv() {
        if matches!(
            &msg,
            VizMsg::FrameSink(sink, CompositorFrameSinkMsg::SubmitCompositorFrame { .. })
                if *sink == BROWSER_FRAME_SINK
        ) {
            panic!("canceled startup resize burst must not submit a browser frame");
        }
        window.viz_message(msg);
    }

    window.close();
}

/// Mouse, pointer, and wheel events fired inside a `BrowserView` report
/// `screenX` / `screenY` in screen CSS coordinates: the window's screen origin
/// plus the web view's chrome offset (tab strip + toolbar) plus the viewport
/// client coordinates, while `window.screenX` / `window.screenY` remain the
/// outer window origin.
#[test]
fn mouse_pointer_and_wheel_screen_coords_include_window_and_chrome_offset() {
    let page = r#"<!doctype html>
<style>html, body { margin: 0; width: 100%; height: 100%; }</style>
<p id="out">pending</p>
<script>
  const seen = {};
  const record = e => {
    seen[e.type] = [e.clientX, e.clientY, e.screenX, e.screenY].join(',');
    if (seen.pointerdown && seen.mousedown && seen.wheel) {
      document.getElementById('out').textContent = [
        window.screenX + ',' + window.screenY,
        seen.pointerdown,
        seen.mousedown,
        seen.wheel,
      ].join('|');
    }
  };
  document.addEventListener('pointerdown', record);
  document.addEventListener('mousedown', record);
  document.addEventListener('wheel', record);
</script>"#;
    let server = server(&[("/", page)]);
    let mut window = Window::open(Size::new(600, 500), 1.0);
    window.view.move_to(PointF::new(150.0, 90.0));
    window.load(&server.url("/"));
    // Draw a frame so `UpdateScreenRects` is processed by the committed document.
    let _ = window.try_pixel(10, TOP as u32 + 10);

    // Click & wheel inside the web view at client (200, 60) => window (200, TOP + 60).
    let win_x = 200.0;
    let win_y = TOP + 60.0;
    window.view.pointer_moved(PointF::new(win_x, win_y));
    window.view.mouse_input(MouseButton::Left, true);
    window.view.mouse_input(MouseButton::Left, false);
    window.view.wheel(ScrollDelta::Lines { x: 0.0, y: -1.0 });

    let expected_sx = 150.0 + 200.0;
    let expected_sy = 90.0 + TOP + 60.0;
    let pair = format!("200,60,{expected_sx},{expected_sy}");
    window.until_out(TabId(0), &format!("150,90|{pair}|{pair}|{pair}"));
    window.close();
}

/// Long URLs above 32 KiB are truncated in the omnibox (32 KiB UTF-16) and
/// empty-title tab fallback (4,096 UTF-16), while pressing Enter without
/// modifying the truncated omnibox navigates to the full `visible_url` and
/// editing the text navigates to the edited URL instead.
#[test]
fn long_url_ui_truncation_and_unmodified_enter_navigates_full_url() {
    let long_target = format!("/page?q={}", "a".repeat(40_000));
    let server = TestServer::start(HashMap::from([
        (
            long_target.clone(),
            Route::ok("text/html", "<!doctype html><p>long</p>"),
        ),
        (
            "/edited".to_owned(),
            Route::ok("text/html", "<!doctype html><title>edited</title>"),
        ),
    ]))
    .expect("test server starts");
    let full_url = server.url(&long_target);
    assert!(full_url.len() > shell::omnibox::MAX_URL_DISPLAY_CHARS);

    let mut window = Window::open(Size::new(800, 600), 1.0);
    window.load(&full_url);

    // Browser keeps full visible_url while omnibox and empty-title tab title are truncated.
    assert_eq!(
        window.view.web_contents().visible_url(),
        Some(full_url.as_str())
    );
    let shown_url = shell::omnibox::display_url(&full_url);
    assert_eq!(window.view.omnibox().text(), shown_url);
    assert_eq!(
        window.view.omnibox().text().len(),
        shell::omnibox::MAX_URL_DISPLAY_CHARS
    );
    assert_eq!(window.view.title().len(), 4096);
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|r| r.target == long_target)
            .count(),
        1
    );

    // Focus omnibox and press Enter without editing: reloads the FULL URL, not the 32 KiB prefix.
    window.shortcut("l");
    window.key(NamedKey::Enter);
    window.until(|msg| matches!(msg, RendererHostMsg::DidFinishLoad { .. }));
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|r| r.target == long_target)
            .count(),
        2,
        "unmodified Enter on a truncated omnibox URL must navigate to the full visible_url"
    );

    // Editing the omnibox text navigates to the edited URL.
    let edited_url = server.url("/edited");
    window.shortcut("l");
    window.type_text(&edited_url);
    window.key(NamedKey::Enter);
    window.until(|msg| matches!(msg, RendererHostMsg::UpdateTitle(t) if t == "edited"));
    assert_eq!(
        window.view.web_contents().visible_url(),
        Some(edited_url.as_str())
    );

    window.close();
}

/// Spoofed `DidFinishLoad` / `ReftestWaitEnded` with an uncommitted
/// `navigation_id` (even from the main renderer and main local root) are
/// dropped by `BrowserView::on_contents_event`, and `BrowserView::ime_area()`
/// stays strictly inside the tab's web-view bounds.
#[test]
fn spoofed_load_events_dropped_and_ime_area_clamped_to_web_view() {
    let server = server(&[("/", "<!doctype html><title>ok</title><p>hi</p>")]);
    let mut window = Window::open(Size::new(800, 600), 1.0);
    window.load(&server.url("/"));

    let tab = TabId(0);
    let renderer = window.view.contents(tab).unwrap().renderer_id();
    let main_root = window
        .view
        .contents(tab)
        .unwrap()
        .frame_tree()
        .root_local_token();

    // Uncommitted future navigation_id (u64::MAX) is dropped for both DidFinishLoad and ReftestWaitEnded.
    let spoofed_load = window.view.on_contents_event(
        Some(tab),
        browser::ContentsEvent::Renderer {
            renderer,
            local_root: Some(main_root),
            msg: RendererHostMsg::DidFinishLoad {
                navigation_id: u64::MAX,
                failed_subresources: protocol::FailedSubresourceList::new(),
                reftest_wait: false,
            },
        },
    );
    assert!(
        spoofed_load.is_empty(),
        "spoofed DidFinishLoad must not be forwarded: {spoofed_load:?}"
    );

    let spoofed_reftest = window.view.on_contents_event(
        Some(tab),
        browser::ContentsEvent::Renderer {
            renderer,
            local_root: Some(main_root),
            msg: RendererHostMsg::ReftestWaitEnded {
                navigation_id: u64::MAX,
                frame_token: Some(1),
            },
        },
    );
    assert!(
        spoofed_reftest.is_empty(),
        "spoofed ReftestWaitEnded must not be forwarded: {spoofed_reftest:?}"
    );

    // Out-of-viewport UpdateTextInputState caret is clamped inside the web-view slot.
    let web_view = window.view.web_view_bounds(tab).expect("web view bounds");
    window.view.on_renderer_message(
        tab,
        &RendererHostMsg::UpdateTextInputState(protocol::Unverified::new(
            protocol::renderer::TextInputState {
                editable: true,
                ime_enabled: true,
                caret_rect: Some(RectF::new(-500.0, -500.0, 5000.0, 5000.0)),
            },
        )),
    );
    let ime = window.view.ime_area().expect("ime area");
    assert!(ime.x >= web_view.x);
    assert!(ime.y >= web_view.y);
    assert!(ime.right() <= web_view.right() + 0.01);
    assert!(ime.bottom() <= web_view.bottom() + 0.01);

    window.close();
}

/// `BrowserView::on_contents_event` refuses `DevToolsMessage` from the main
/// local root when `session` is not attached to that root (no `is_main_root`
/// bypass), swallows browser-internal URL breakpoint replay replies, and
/// `BrowserView::next_deadline()` / `tick()` expire cross-site fallback sinks.
#[test]
fn main_root_cannot_spoof_devtools_message_and_fallback_sink_ticks_out() {
    let srv = server(&[
        ("/", "<!doctype html><title>ok</title><p>hi</p>"),
        ("/two", "<!doctype html><title>two</title><p>two</p>"),
    ]);
    let mut window = Window::open(Size::new(800, 600), 1.0);
    window.load(&srv.url("/"));

    let tab = TabId(0);
    let renderer = window.view.contents(tab).unwrap().renderer_id();
    let main_root = window
        .view
        .contents(tab)
        .unwrap()
        .frame_tree()
        .root_local_token();

    // Unattached / foreign session spoofed from main_root is dropped.
    let spoofed = window.view.on_contents_event(
        Some(tab),
        browser::ContentsEvent::Renderer {
            renderer,
            local_root: Some(main_root),
            msg: RendererHostMsg::DevToolsMessage {
                session: "subframe-session".to_owned(),
                message: r#"{"id":1,"result":{"spoofed":true}}"#.to_owned(),
            },
        },
    );
    assert!(
        spoofed.is_empty(),
        "main_root must not bypass devtools_session_is_at: {spoofed:?}"
    );

    // Attached main-root session passes its normal replies through.
    window
        .view
        .contents_mut(tab)
        .unwrap()
        .devtools_attach("main-session");
    let legit = window.view.on_contents_event(
        Some(tab),
        browser::ContentsEvent::Renderer {
            renderer,
            local_root: Some(main_root),
            msg: RendererHostMsg::DevToolsMessage {
                session: "main-session".to_owned(),
                message: r#"{"id":1,"result":{}}"#.to_owned(),
            },
        },
    );
    assert_eq!(legit.len(), 1, "owned DevToolsMessage must be forwarded");

    // Mark user activation on the drawn page, then navigate cross-site to
    // `localhost` so `replace_renderer` arms `fallback_sink`.
    window.view.on_contents_event(
        Some(tab),
        browser::ContentsEvent::Renderer {
            renderer,
            local_root: Some(main_root),
            msg: RendererHostMsg::UpdateUserActivationState {
                frame: main_root,
                update: protocol::renderer::UserActivationUpdate::Notify,
            },
        },
    );
    let cross_site = srv.url_for_host("localhost", "/two");
    window.view.navigate(&cross_site);
    let wait_deadline = Instant::now() + TIMEOUT;
    while window
        .view
        .contents(tab)
        .unwrap()
        .next_fallback_deadline()
        .is_none()
    {
        assert!(
            Instant::now() < wait_deadline,
            "cross-site navigation should arm fallback_sink"
        );
        if let Ok((ev_tab, ev)) = window.host.recv_timeout(Duration::from_millis(50)) {
            window.view.on_contents_event(ev_tab, ev);
        }
    }
    let deadline = window
        .view
        .contents(tab)
        .unwrap()
        .next_fallback_deadline()
        .expect("cross-site swap armed fallback deadline");
    assert!(
        window.view.next_deadline().is_some_and(|d| d <= deadline),
        "BrowserView::next_deadline must include fallback_sink deadline"
    );
    window.view.tick(deadline);
    assert_eq!(
        window.view.contents(tab).unwrap().fallback_surface_id(),
        None,
        "BrowserView::tick(deadline) must expire fallback_sink"
    );

    window.close();
}

/// Each of its buttons, 100x40 from 20 below the page's top 400, opens a
/// dialog and says what it was told. Every key that comes to the page is
/// told after that. The title says whether the page has the focus, and where
/// in it. Enter in the text field opens one too.
const DIALOGS: &str = "<!DOCTYPE html>
     <style>html, body { margin: 0; background: green; height: 100% }
       button { position: fixed; top: 420px; width: 100px; height: 40px }</style>
     <button id=confirm style='left: 20px'></button>
     <button id=prompt style='left: 140px'></button>
     <button id=twice style='left: 260px'></button>
     <button id=later style='left: 380px'></button>
     <select id=list style='position: fixed; left: 500px; top: 420px; width: 100px; height: 40px'>
       <option>one<option>two</select>
     <input id=field style='position: fixed; left: 620px; top: 420px; width: 40px; height: 30px'>
     <div id=out>ready</div>
     <script>
       let log = '';
       const out = document.getElementById('out');
       const tell = text => { out.textContent = text; log = ''; };
       const on = (id, run) => document.getElementById(id).addEventListener('click', run);
       on('confirm', () => tell('confirm ' + confirm('Sure?')));
       on('prompt', () => {
         const name = prompt('Name?', 'abc');
         tell(name !== null && name.length > 20 ? 'prompt of ' + name.length : 'prompt ' + name);
       });
       on('twice', () => { alert('one'); alert('two'); tell('twice'); });
       on('later', () => setTimeout(() => { alert('late'); tell('later'); }, 0));
       document.getElementById('list').addEventListener('mousedown',
         () => setTimeout(() => { alert('over the list'); tell('list'); }, 300));
       document.getElementById('field').addEventListener('keydown',
         event => { if (event.key === 'Enter') tell('field ' + confirm('Field?')); });
       const where = () => {
         document.title = document.hasFocus() + ' ' + document.activeElement.id;
       };
       for (const type of ['focus', 'blur', 'focusin']) addEventListener(type, where);
       const say = event => { log += ' ' + event.type + ':' + event.key; out.textContent = log; };
       addEventListener('keydown', say);
       addEventListener('keyup', say);
     </script>";

impl Window {
    /// 800x600, the dialogs pages open shown, with `url` loaded.
    fn with_dialogs(url: &str) -> Self {
        let mut window = Self::open(Size::new(800, 600), 1.0);
        window.view.set_javascript_dialogs_override(Some(true));
        window.load(url);
        window.until_pixel(700, 500, GREEN);
        window
    }

    /// Until the window shows a dialog, or none: script waits in it, so
    /// nothing can be asked of the page.
    fn until_dialog(&mut self, shown: bool) {
        let what = format!("a dialog is shown: {shown}");
        self.until_view(&what, |view| view.dialog().is_some() == shown);
    }

    /// Until `done`, which is of `what` the browser knows by itself.
    fn until_view(&mut self, what: &str, mut done: impl FnMut(&mut BrowserView) -> bool) {
        let start = Instant::now();
        while !done(&mut self.view) {
            assert!(start.elapsed() < TIMEOUT, "{what}");
            while let Ok(msg) = self.viz.try_recv() {
                self.viz_message(msg);
            }
            self.send_begin_frames();
            if let Ok((tab, event)) = self.host.recv_timeout(Duration::from_millis(5)) {
                self.view.on_contents_event(tab, event);
            }
        }
    }

    /// Presses the page's button there, and waits for the dialog.
    fn open_dialog(&mut self, x: f32) {
        self.click(x, TOP + 440.0);
        self.until_dialog(true);
    }

    fn message(&self) -> &str {
        &self.view.dialog().expect("a dialog").message
    }

    fn click_dialog(&mut self, button: &str) {
        let rect = self.view.dialog_button_rect(button).unwrap();
        self.click(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
    }
}

const CONFIRM: f32 = 70.0;
const PROMPT: f32 = 190.0;
const TWICE: f32 = 310.0;
const LATER: f32 = 430.0;
const LIST: f32 = 550.0;
const FIELD: f32 = 640.0;

#[test]
fn a_dialog_is_over_the_page_and_the_toolbar() {
    let server = server(&[("/", DIALOGS)]);
    let mut window = Window::with_dialogs(&server.url("/"));
    assert_eq!(window.view.dialog_rect(), None);
    window.open_dialog(CONFIRM);
    let white = [255, 255, 255, 255];
    let card = window.view.dialog_rect().unwrap();
    let (x, right) = (card.x as u32, card.right() as u32);
    // Over the toolbar's last rows, and then over the page.
    assert_eq!(window.pixel(x + 40, TOP as u32 - 2), white);
    assert_eq!(window.pixel(x + 40, TOP as u32 + 2), white);
    assert_eq!(window.pixel(x + 2, card.bottom() as u32 - 12), white);
    // The page is around it, below its shadow.
    assert_eq!(window.pixel(x - 40, TOP as u32 + 2), GREEN);
    assert_eq!(window.pixel(right + 40, TOP as u32 + 2), GREEN);
    // In the dark.
    window.view.set_color_mode(ColorMode::Dark);
    assert_eq!(window.pixel(x + 40, TOP as u32 + 2), [41, 42, 45, 255]);
    window.view.set_color_mode(ColorMode::Light);
    // Answered, it goes, and the page is as it was.
    window.click_dialog(shell::dialog::OK);
    assert!(window.view.dialog().is_none());
    assert_eq!(window.view.dialog_rect(), None);
    window.until_out(TabId(0), "confirm true");
    assert_eq!(window.pixel(x + 40, TOP as u32 + 40), GREEN);
    window.open_dialog(CONFIRM);
    window.click_dialog(shell::dialog::CANCEL);
    window.until_out(TabId(0), "confirm false");
    window.close();
}

/// As the system's language changes, say, while they are shown.
#[test]
fn what_is_shown_is_said_again_in_another_language() {
    let server = server(&[("/", DIALOGS)]);
    let mut window = Window::with_dialogs(&server.url("/"));
    window.open_dialog(CONFIRM);
    let said = |window: &Window| {
        let dialog = window.view.dialog().unwrap();
        let cancel = dialog.cancel.clone().unwrap();
        (dialog.title.clone(), dialog.message.clone(), cancel)
    };
    let (english, message, cancel) = said(&window);
    assert!(english.ends_with(" says"), "{english}");
    assert_eq!((&message[..], &cancel[..]), ("Sure?", "Cancel"));
    window.view.set_application_locale(&"ja".parse().unwrap());
    let (japanese, message, cancel) = said(&window);
    assert!(japanese.ends_with("からのメッセージ"), "{japanese}");
    // The page's own words are as they were.
    assert_eq!((&message[..], &cancel[..]), ("Sure?", "キャンセル"));
    window.click_dialog(shell::dialog::OK);
    window.until_out(TabId(0), "confirm true");

    // A tab whose renderer has gone, whose words are no view's.
    window
        .view
        .on_renderer_message(TabId(0), &RendererHostMsg::RendererGone);
    let words = |window: &mut Window| {
        window.draw();
        let copy = window.read_back();
        let stride = copy.size.width as usize * 4;
        let below = copy.pixels.chunks_exact(stride).skip(TOP as usize);
        below.flatten().copied().collect::<Vec<u8>>()
    };
    let japanese = words(&mut window);
    window.view.set_application_locale(&l10n::ENGLISH);
    let english = words(&mut window);
    assert_ne!(english, japanese);
    window.view.set_application_locale(&"ja".parse().unwrap());
    assert_eq!(words(&mut window), japanese);
    window.close();
}

#[test]
fn a_dialog_has_the_keys_and_then_the_page_has_them() {
    let server = server(&[("/", DIALOGS)]);
    let mut window = Window::with_dialogs(&server.url("/"));
    window.open_dialog(CONFIRM);
    window.key(NamedKey::Tab);
    window.type_text("x");
    window.key(NamedKey::Escape);
    window.until_out(TabId(0), "confirm false");
    // Neither the key that closed it going up nor those before came to the
    // page; the next one does.
    window.type_text("b");
    window.until_out(TabId(0), " keydown:b keyup:b");
    // Enter held on: the second dialog isn't answered by it.
    window.open_dialog(TWICE);
    assert_eq!(window.message(), "one");
    let enter = shell::keyboard::KeyInput::press(Key::Named(NamedKey::Enter), None);
    window.view.key(&enter);
    window.until_dialog(false);
    window.until_dialog(true);
    assert_eq!(window.message(), "two");
    let held = shell::keyboard::KeyInput {
        repeat: true,
        ..enter.clone()
    };
    window.view.key(&held);
    window.view.key(&held);
    window.view.key(&enter.release());
    assert_eq!(window.message(), "two");
    window.key(NamedKey::Enter);
    window.until_out(TabId(0), "twice");
    window.close();
}

#[test]
fn a_prompts_field_takes_what_is_typed_and_composed() {
    let server = server(&[("/", DIALOGS), ("/before", GREEN_PAGE)]);
    let mut window = Window::with_dialogs(&server.url("/before"));
    window.load(&server.url("/"));
    window.open_dialog(PROMPT);
    let card = window.view.dialog_rect().unwrap();
    let at = window.view.ime_area().expect("where it is composed");
    assert!(card.contains(PointF::new(at.x, at.y)), "{at:?} in {card:?}");
    window
        .view
        .pointer_moved(PointF::new(at.x + 1.0, at.y + 1.0));
    assert_eq!(window.view.cursor(), CursorType::IBeam);
    // What is composed goes over the default, all of it selected.
    window.view.ime_preedit("ming ming", Some((9, 9)));
    let composing = window.view.ime_area().unwrap();
    assert!(composing.width > at.width, "{composing:?} after {at:?}");
    window.view.ime_preedit("", None);
    window.view.ime_commit("名");
    window.type_text("a");
    // On macOS, Cmd+Left is the start of the field, not the page before.
    window.view.set_modifiers(ModifiersState::SUPER);
    window.key(NamedKey::ArrowLeft);
    window.view.set_modifiers(ModifiersState::empty());
    window.type_text("b");
    window.key(NamedKey::Enter);
    window.until_out(TabId(0), "prompt b名a");
    // As much of it as a dialog's text may be, in UTF-16.
    window.open_dialog(PROMPT);
    window.view.ime_commit(&"𝒳".repeat(6000));
    window.key(NamedKey::Enter);
    window.until_out(TabId(0), "prompt of 10240");
    // Off the field, there is nothing to compose in, and Cmd+Left goes back:
    // the dialog goes with its page.
    window.open_dialog(PROMPT);
    window.key(NamedKey::Tab);
    assert_eq!(window.view.ime_area(), None);
    window.view.set_modifiers(ModifiersState::SUPER);
    window.key(NamedKey::ArrowLeft);
    window.view.set_modifiers(ModifiersState::empty());
    window.until_dialog(false);
    window.until_loaded();
    assert_eq!(window.url(), Some(server.url("/before").as_str()));
    // Nor is there on a confirm's buttons, over a page's text field.
    window.load(&server.url("/"));
    window.click(FIELD, TOP + 435.0);
    window.until_view("the page's field has the focus", |view| {
        view.ime_area().is_some()
    });
    window.key(NamedKey::Enter);
    window.until_dialog(true);
    assert_eq!(window.view.ime_area(), None);
    window.key(NamedKey::Enter);
    window.close();
}

#[test]
fn the_address_field_gives_the_keys_back_to_the_dialog() {
    let server = server(&[("/", DIALOGS)]);
    let mut window = Window::with_dialogs(&server.url("/"));
    window.open_dialog(PROMPT);
    window.shortcut("l");
    assert!(window.view.omnibox().is_focused());
    let at = window.view.ime_area().unwrap();
    assert!(at.y < TOP, "in the address field: {at:?}");
    window.type_text("q");
    assert_eq!(window.field_text(), "q");
    // Tab goes to the dialog, not into the page.
    window.key(NamedKey::Tab);
    assert!(!window.view.omnibox().is_focused());
    window.type_text("w");
    // A press on the page is the dialog's to ignore, the keys stay with it.
    window.click(20.0, TOP + 300.0);
    window.type_text("e");
    window.key(NamedKey::Enter);
    window.until_out(TabId(0), "prompt we");
    // What had the focus in the page still has it.
    assert_eq!(window.view.web_contents().title(), "true prompt");
    window.close();
}

/// A renderer that draws while the dialog is over it (its alert didn't wait:
/// the tab was behind), and one that opens it while its list is shown.
#[test]
fn a_dialog_goes_with_its_tab_and_closes_the_list() {
    let server = server(&[("/", DIALOGS), ("/blue", BLUE_PAGE)]);
    let mut window = Window::with_dialogs(&server.url("/"));
    window.click(LIST, TOP + 440.0);
    window.until(|msg| matches!(msg, RendererHostMsg::ShowPopupMenu { .. }));
    assert!(window.view.popup_menu().is_some());
    window.until_dialog(true);
    assert!(window.view.popup_menu().is_none());
    window.key(NamedKey::Enter);
    window.until_out(TabId(0), "list");
    // The tab shown is another one, which opens none.
    window.open_dialog(LATER);
    window.shortcut("t");
    assert!(window.view.dialog().is_none());
    window.load(&server.url("/blue"));
    window.until_pixel(700, 500, BLUE);
    assert_eq!(window.pixel(400, TOP as u32 + 20), BLUE);
    // The page went on; its alert is there still.
    window.view.activate(TabId(0));
    assert_eq!(window.message(), "late");
    window.until_out(TabId(0), "later");
    assert_eq!(window.message(), "late");
    // Though it goes on, it hasn't the focus: the dialog has.
    let title = |window: &Window| window.view.web_contents().title().to_owned();
    assert_eq!(title(&window), "false later");
    // Closed by something else than the user, it goes at once. (The page,
    // which didn't wait for it, has nothing to say to that.)
    let DialogId::JavaScript(id) = window.view.dialog().unwrap().id else {
        panic!("the page's own");
    };
    window
        .view
        .contents_mut(TabId(0))
        .unwrap()
        .respond_javascript_dialog(id, protocol::renderer::JavaScriptDialogReply::Canceled);
    loop {
        let (tab, event) = window.host.recv_timeout(TIMEOUT).expect("it is told");
        let changed = matches!(event, ContentsEvent::JavaScriptDialogChanged);
        window.view.on_contents_event(tab, event);
        if changed {
            break;
        }
    }
    assert!(window.view.dialog().is_none());
    window.until_out(TabId(0), "later");
    assert_eq!(title(&window), "true later");
    window.close();
}

#[test]
fn bubbles_and_the_floating_sidebar_are_over_a_dialog() {
    let page = format!("{DIALOGS}<script>open('/green')</script>");
    let server = server(&[("/", &page), ("/green", GREEN_PAGE)]);
    let mut window = Window::open(Size::new(800, 600), 1.0);
    window.view.set_javascript_dialogs_override(Some(true));
    window.view.set_block_popups_override(Some(true));
    window.load(&server.url("/"));
    window.open_dialog(LATER);
    let ok = window.view.dialog_button_rect(shell::dialog::OK).unwrap();
    // The button's blue, right of its text.
    let (x, y) = (ok.right() - 8.0, ok.y + ok.height / 2.0);
    let button = window.pixel(x as u32, y as u32);
    assert_eq!(button, [26, 115, 232, 255]);
    let indicator = window.view.popup_indicator_rect().expect("the indicator");
    let on_indicator = (indicator.x + 12.0, indicator.y + 12.0);
    window.click(on_indicator.0, on_indicator.1);
    let bubble = window.view.popup_bubble_rect().expect("the bubble");
    assert!(bubble.contains(PointF::new(x, y)), "{bubble:?} over {ok:?}");
    assert_ne!(window.pixel(x as u32, y as u32), button);
    window.key(NamedKey::Escape);
    assert!(!window.view.is_popup_bubble_open());
    assert_eq!(window.message(), "late");
    // The sidebar, over the page and what is on it.
    window.view.pointer_moved(PointF::new(500.0, 500.0));
    window.toggle_sidebar();
    toggle_collapsed(&mut window);
    let card = window.view.dialog_rect().unwrap();
    let new_tab = PointF::new(200.0, 100.0);
    assert!(card.contains(new_tab), "{card:?}");
    // Viz waits this long for the page's frame of its new size, which comes
    // only once the dialog is answered.
    let start = Instant::now();
    while window.try_pixel(200, 100) != Some([255, 255, 255, 255]) {
        assert!(start.elapsed() < TIMEOUT, "the card moves with the page");
        window.display.tick_deadlines();
    }
    window.view.pointer_moved(PointF::new(2.0, 300.0));
    window.until_pixel(200, 124, SIDEBAR);
    window.click(new_tab.x, new_tab.y);
    assert_eq!(window.view.tab_count(), 2);
    window.close();
}

/// A green page whose links are to another program's URLs: the second's
/// comes with an alert.
const EXTERNAL: &str = "<!DOCTYPE html>
     <style>html, body { margin: 0; background: green; height: 100% }
       a { position: fixed; top: 420px; width: 100px; height: 40px }</style>
     <a href='slack:one' style='left: 20px'></a>
     <a href='slack:two' style='left: 140px' onclick=\"setTimeout(() => alert('Hi'), 0)\"></a>
     <div id=out>ready</div>
     <script>addEventListener('keydown', event => {
       document.getElementById('out').textContent = event.key;
     })</script>";
const ONE: f32 = 70.0;
const TWO: f32 = 190.0;

impl Window {
    /// 800x600, with `EXTERNAL` loaded on a machine that has Slack, a dialog
    /// about which may be answered `protection` after it shows.
    fn with_slack(protection: Duration) -> (Self, PretendApplications, TestServer) {
        let server = server(&[("/", EXTERNAL), ("/blue", BLUE_PAGE)]);
        let mut window = Self::open(Size::new(800, 600), 1.0);
        let applications = PretendApplications::default();
        applications.register("slack".to_owned(), "Slack".to_owned());
        let handler = ExternalProtocolHandler::new(Box::new(applications.clone()));
        window.view.set_external_protocol_handler_override(handler);
        window.view.set_dialog_protection_interval(protection);
        window.load(&server.url("/"));
        window.until_pixel(700, 500, GREEN);
        (window, applications, server)
    }

    /// Until `applications` had to open `url` last.
    fn until_opened(&mut self, applications: &PretendApplications, url: &str) {
        self.until_view(&format!("{url:?} is opened"), |_| {
            applications.last_opened().as_deref() == Some(url)
        });
    }
}

/// The program's name is in marks that keep its direction to itself.
const OPEN_SLACK: &str = "Open \u{2068}Slack\u{2069}?";

#[test]
fn another_program_starts_once_the_user_says_so() {
    let (mut window, applications, server) = Window::with_slack(Duration::ZERO);
    window.open_dialog(ONE);
    let site = url::Url::parse(&server.url("/")).unwrap().origin();
    let asks = format!(
        "\u{2068}{}\u{2069} wants to open this application.",
        site.ascii_serialization()
    );
    assert_eq!(window.message(), asks);
    assert_eq!(window.view.dialog().unwrap().title, OPEN_SLACK);
    // Enter is no, as Escape is, and they aren't the page's.
    for key in [NamedKey::Enter, NamedKey::Escape] {
        window.key(key);
        window.until_dialog(false);
        assert_eq!(applications.last_opened(), None);
        window.open_dialog(ONE);
    }
    window.click_dialog(shell::dialog::CANCEL);
    window.until_dialog(false);
    assert_eq!(applications.last_opened(), None);
    window.until_out(TabId(0), "ready");
    window.open_dialog(ONE);
    window.click_dialog(shell::dialog::OK);
    window.until_dialog(false);
    window.until_opened(&applications, "slack:one");
    window.type_text("b");
    window.until_out(TabId(0), "b");
    window.close();
}

impl Window {
    /// Checks the dialog's checkbox, or no longer.
    fn click_checkbox(&mut self) {
        let checkbox = self.view.dialog_checkbox_rect().expect("a checkbox");
        self.click(checkbox.x + 8.0, checkbox.y + 12.0);
    }

    /// Opens the bubble under the address field's icon.
    fn open_permissions(&mut self) -> RectF {
        let icon = self.view.external_protocol_indicator_rect().expect("icon");
        self.click(icon.x + 12.0, icon.y + 12.0);
        assert!(self.view.is_external_protocol_bubble_open());
        self.view.external_protocol_bubble_rect().expect("a card")
    }

    /// Has the page's first link open in Slack without asking from now on.
    fn always_open_in_slack(&mut self, applications: &PretendApplications) {
        self.open_dialog(ONE);
        self.click_checkbox();
        self.click_dialog(shell::dialog::OK);
        self.until_opened(applications, "slack:one");
        self.until_view("the icon shows", |view| {
            view.external_protocol_indicator_rect().is_some()
        });
        assert!(self.view.dialog().is_none());
    }
}

/// Only once the user says so for good: checked and not opened, or opened and
/// not checked, it is asked again.
#[test]
fn a_site_asked_about_no_more_is_so_till_the_user_takes_it_back() {
    let (mut window, applications, _server) = Window::with_slack(Duration::ZERO);
    window.open_dialog(ONE);
    window.click_checkbox();
    window.click_dialog(shell::dialog::CANCEL);
    window.until_dialog(false);
    window.open_dialog(ONE);
    window.click_checkbox();
    window.click_checkbox();
    window.click_dialog(shell::dialog::OK);
    window.until_opened(&applications, "slack:one");
    window.until_dialog(false);
    assert_eq!(window.view.external_protocol_indicator_rect(), None);

    window.always_open_in_slack(&applications);
    window.click(TWO, TOP + 440.0);
    window.until_opened(&applications, "slack:two");
    assert!(window.view.dialog().is_none());

    let card = window.open_permissions();
    // Over the page.
    let (x, y) = (card.x + 40.0, card.bottom() - 6.0);
    assert!(y > TOP, "{card:?}");
    window.until_pixel(x as u32, y as u32, [255, 255, 255, 255]);
    // Its only button, at the right end of its only row; the page under it
    // hears nothing of the click.
    window.click(card.right() - 50.0, card.bottom() - 12.0 - 18.0);
    assert!(!window.view.is_external_protocol_bubble_open());
    assert_eq!(window.view.external_protocol_bubble_rect(), None);
    assert_eq!(window.view.external_protocol_indicator_rect(), None);
    window.open_dialog(ONE);
    window.close();
}

#[test]
fn the_bubble_of_what_isnt_asked_closes_as_the_others_do() {
    let (mut window, applications, server) = Window::with_slack(Duration::ZERO);
    window.always_open_in_slack(&applications);
    let tab = window.view.web_contents().tab();
    let is_closed = |window: &Window| !window.view.is_external_protocol_bubble_open();

    // Its icon, its button, a key the page doesn't get, and a press on the
    // page, which it does.
    let icon = window.view.external_protocol_indicator_rect().unwrap();
    window.open_permissions();
    window.click(icon.x + 12.0, icon.y + 12.0);
    assert!(is_closed(&window));
    let card = window.open_permissions();
    window.click(card.right() - 22.0, card.y + 24.0);
    assert!(is_closed(&window));
    window.open_permissions();
    window.key(NamedKey::Escape);
    assert!(is_closed(&window));
    window.until_out(tab, "ready");
    window.open_permissions();
    window.click(TWO, TOP + 440.0);
    assert!(is_closed(&window));
    window.until_opened(&applications, "slack:two");

    window.open_permissions();
    window.view.set_window_focused(false);
    assert!(is_closed(&window));
    window.view.set_window_focused(true);
    window.open_permissions();
    window.view.resize(Size::new(820, 600), 1.0);
    assert!(is_closed(&window));
    window.view.resize(Size::new(800, 600), 1.0);

    // Beside a sidebar over the page, which stays while it is open.
    window.toggle_sidebar();
    toggle_collapsed(&mut window);
    window.view.pointer_moved(PointF::new(1.0, 60.0));
    let card = window.open_permissions();
    window
        .view
        .pointer_moved(PointF::new(card.right() - 4.0, card.y + 4.0));
    assert!(window.view.external_protocol_indicator_rect().is_some());
    window.key(NamedKey::Escape);
    window.view.pointer_moved(PointF::new(500.0, 500.0));
    assert_eq!(window.view.external_protocol_indicator_rect(), None);
    toggle_collapsed(&mut window);
    window.toggle_sidebar();

    // Another tab has its own; so has another page.
    window.open_permissions();
    window.shortcut("t");
    assert!(is_closed(&window));
    assert_eq!(window.view.external_protocol_indicator_rect(), None);
    window.view.activate(tab);
    window.open_permissions();
    window
        .view
        .update_contents(tab, |c, hosts| c.navigate(hosts, server.url("/blue")));
    window.until_loaded();
    assert!(is_closed(&window));
    assert!(window.view.external_protocol_indicator_rect().is_some());
    window.load("about:blank");
    assert_eq!(window.view.external_protocol_indicator_rect(), None);
    window.close();
}

/// One of the address field's bubbles at a time.
#[test]
fn a_bubble_takes_the_place_of_another() {
    let page = "<!DOCTYPE html><style>html, body { margin: 0; height: 100% }
          a { position: fixed; top: 420px; left: 20px; width: 100px; height: 40px }</style>
        <a href='slack:one'></a><script>window.open('/blocked')</script>";
    let (mut window, applications, _server) = Window::with_slack(Duration::ZERO);
    let server = server(&[("/", page)]);
    let tab = window.view.web_contents().tab();
    window
        .view
        .update_contents(tab, |c, _| c.set_block_popups_override(Some(true)));
    window.load(&server.url("/"));
    window.always_open_in_slack(&applications);
    let site = |url| browser::Site::of_url(&url::Url::parse(url).unwrap());
    let here = window.view.web_contents().top_level_site().unwrap();
    let settings = window.view.web_contents().content_settings().clone();
    let allow = browser::StorageAccessDecision::Allow;
    assert!(settings.set_storage_access(&site("https://idp.example"), &here, allow));
    window.view.set_window_focused(true);

    type Rect = fn(&BrowserView) -> Option<RectF>;
    let icons: [Rect; 3] = [
        BrowserView::popup_indicator_rect,
        BrowserView::storage_access_indicator_rect,
        BrowserView::external_protocol_indicator_rect,
    ];
    let cards: [Rect; 3] = [
        BrowserView::popup_bubble_rect,
        BrowserView::storage_access_bubble_rect,
        BrowserView::external_protocol_bubble_rect,
    ];
    let open = |window: &Window| cards.map(|card| card(&window.view).is_some());
    for (from, to) in [(0, 1), (1, 2), (2, 0), (0, 2), (2, 1), (1, 0)] {
        for which in [from, to] {
            let icon = icons[which](&window.view).expect("an icon");
            window.click(icon.x + 12.0, icon.y + 12.0);
            let card = cards[which](&window.view).expect("a card");
            assert_eq!((card.right(), card.y), (icon.right(), icon.bottom() + 4.0));
            assert_eq!(open(&window), [0, 1, 2].map(|one| one == which));
        }
        window.key(NamedKey::Escape);
        assert_eq!(open(&window), [false; 3]);
    }
    // Storage Access's alone, which may ask something, waits for the user to
    // come back.
    for (which, icon) in icons.into_iter().enumerate() {
        let icon = icon(&window.view).unwrap();
        window.click(icon.x + 12.0, icon.y + 12.0);
        window.view.set_window_focused(false);
        assert_eq!(open(&window)[which], which == 1);
        window.view.set_window_focused(true);
        window.key(NamedKey::Escape);
    }
    window.close();
}

/// Two buttons that open a window for a program's URL, the second writing to
/// it, and a link for one that the page can't have.
const OPENS_EXTERNAL: &str = "<!DOCTYPE html>
     <style>html, body { margin: 0; background: green; height: 100% }
       a { position: fixed; top: 420px; width: 100px; height: 40px }</style>
     <a style='left: 20px' onclick=\"window.open('slack:one')\"></a>
     <a style='left: 140px' onclick=\"window.open('slack:two').document.write('<title>Written</title>')\"></a>
     <a href='slack:three' target=_blank style='left: 260px'></a>
     <div id=out>ready</div>
     <script>addEventListener('keydown', event => {
       document.getElementById('out').textContent = event.key;
     })</script>";
const NO_WINDOW: f32 = 310.0;

impl Window {
    /// [`Self::with_slack`], with `OPENS_EXTERNAL` in its tab.
    fn that_opens_external() -> (Self, PretendApplications, TestServer) {
        let (mut window, applications, _server) = Window::with_slack(Duration::ZERO);
        let server = server(&[("/", OPENS_EXTERNAL)]);
        window.load(&server.url("/"));
        window.until_pixel(700, 500, GREEN);
        (window, applications, server)
    }

    /// Until it has `count` tabs.
    fn until_tabs(&mut self, count: usize) {
        self.until_view(&format!("{count} tabs"), |view| view.tab_count() == count);
    }
}

#[test]
fn a_tab_opened_for_another_program_closes_once_that_is_over() {
    let (mut window, applications, _server) = Window::that_opens_external();
    let page = window.view.web_contents().tab();
    for answer in [shell::dialog::CANCEL, shell::dialog::OK] {
        window.open_dialog(ONE);
        assert_eq!(window.view.tab_count(), 2);
        assert_ne!(window.view.web_contents().tab(), page, "on the new tab");
        window.click_dialog(answer);
        window.until_tabs(1);
        assert_eq!(window.view.web_contents().tab(), page);
        assert!(window.view.dialog().is_none());
    }
    window.until_opened(&applications, "slack:one");
    window.type_text("b");
    window.until_out(page, "b");

    // The page can't have this one: it asks where it is.
    window.open_dialog(NO_WINDOW);
    assert_eq!(window.view.tab_count(), 1);
    window.click_dialog(shell::dialog::OK);
    window.until_opened(&applications, "slack:three");
    window.type_text("c");
    window.until_out(page, "c");
    assert_eq!(window.view.tab_count(), 1);
    window.close();
}

#[test]
fn a_tab_with_something_in_it_or_the_last_stays() {
    let (mut window, applications, _server) = Window::that_opens_external();
    let page = window.view.web_contents().tab();
    window.open_dialog(TWO);
    window.until_view("the page wrote to it", |view| {
        view.web_contents().title() == "Written"
    });
    window.click_dialog(shell::dialog::OK);
    window.until_opened(&applications, "slack:two");
    assert_eq!(window.view.tab_count(), 2);
    let written = window.view.web_contents().tab();
    assert_ne!(written, page);
    window.view.close(written);

    window.open_dialog(ONE);
    let opened = window.view.web_contents().tab();
    window.view.close(page);
    window.click_dialog(shell::dialog::OK);
    loop {
        let (tab, event) = window.host.recv_timeout(TIMEOUT).expect("it is empty");
        let is_left_empty = matches!(event, ContentsEvent::LeftEmpty);
        window.view.on_contents_event(tab, event);
        if is_left_empty {
            break;
        }
    }
    window.until_opened(&applications, "slack:one");
    assert!(window.view.web_contents().is_left_empty());
    assert_eq!(window.view.web_contents().tab(), opened);
    assert!(!window.view.close_requested());
    window.close();
}

/// By the time the window hears that a tab was left empty, something may
/// have come to be in it.
#[test]
fn a_tab_gone_somewhere_since_stays() {
    let (mut window, _applications, server) = Window::that_opens_external();
    window.open_dialog(ONE);
    let opened = window.view.web_contents().tab();
    window.view.navigate(&server.url("/"));
    window
        .view
        .on_contents_event(Some(opened), ContentsEvent::LeftEmpty);
    assert_eq!(window.view.tab_count(), 2);
    window.close();
}

#[test]
fn a_blocked_popup_of_another_program_opens_no_tab() {
    let page = "<!DOCTYPE html><script>open('slack:one')</script>";
    let (mut window, applications, _server) = Window::with_slack(Duration::ZERO);
    let server = server(&[("/", page)]);
    let tab = window.view.web_contents().tab();
    window
        .view
        .update_contents(tab, |c, _| c.set_block_popups_override(Some(true)));
    window.load(&server.url("/"));
    let icon = window.view.popup_indicator_rect().expect("an icon");
    window.click(icon.x + 12.0, icon.y + 12.0);
    let card = window.view.popup_bubble_rect().expect("a card");
    let only = first_blocked_url(card, 1);
    window.click(only.x, only.y);
    window.until_dialog(true);
    assert_eq!(window.view.tab_count(), 1);
    window.click_dialog(shell::dialog::OK);
    window.until_opened(&applications, "slack:one");
    assert_eq!(window.view.tab_count(), 1);
    window.close();
}

/// Nothing else may come that has the window look at its tab again.
#[test]
fn the_question_shows_as_the_browser_says_there_is_one() {
    let (mut window, _applications, _server) = Window::with_slack(Duration::ZERO);
    window.click(ONE, TOP + 440.0);
    loop {
        let (tab, event) = window.host.recv_timeout(TIMEOUT).expect("it is asked");
        let is_asked = matches!(event, ContentsEvent::ExternalProtocolStateChanged);
        window.view.on_contents_event(tab, event);
        if is_asked {
            break;
        }
    }
    assert!(window.view.dialog().is_some());
    window.close();
}

/// The page may have the user click, or type, where the question is about to
/// be.
#[test]
fn a_press_right_after_the_question_shows_is_no_answer() {
    let hour = Duration::from_secs(3600);
    let (mut window, applications, _server) = Window::with_slack(hour);
    window.open_dialog(ONE);
    window.click_dialog(shell::dialog::OK);
    window.click_dialog(shell::dialog::CANCEL);
    window.key(NamedKey::Escape);
    window.view.set_dialog_protection_interval(Duration::ZERO);
    window.click_dialog(shell::dialog::OK);
    window.until_opened(&applications, "slack:one");
    window.until_dialog(false);

    // It starts over as the window comes to the front, and as the tab does;
    // nothing less does that.
    let gap = Duration::from_secs(1);
    window.open_dialog(ONE);
    std::thread::sleep(gap);
    window.view.set_dialog_protection_interval(gap);
    window.click_dialog(shell::dialog::CANCEL);
    window.until_dialog(false);
    window.view.set_dialog_protection_interval(Duration::ZERO);
    for way in ["window", "tab"] {
        window.open_dialog(ONE);
        std::thread::sleep(gap);
        window.view.set_dialog_protection_interval(gap);
        let start = Instant::now();
        if way == "window" {
            window.view.set_window_focused(false);
            window.view.set_window_focused(true);
        } else {
            window.shortcut("t");
            assert!(window.view.dialog().is_none());
            window.view.activate(TabId(0));
        }
        window.click_dialog(shell::dialog::CANCEL);
        // A machine that took this long here has given the user the time.
        if start.elapsed() < gap {
            window.view.set_dialog_protection_interval(Duration::ZERO);
            window.click_dialog(shell::dialog::CANCEL);
        }
        window.until_dialog(false);
    }
    window.close();
}

/// Its script waits for the answer to its own; the other question is there
/// after it.
#[test]
fn the_pages_own_dialog_is_over_the_question_about_a_program() {
    let (mut window, applications, _server) = Window::with_slack(Duration::ZERO);
    window.view.set_javascript_dialogs_override(Some(true));
    window.click(TWO, TOP + 440.0);
    let message = |view: &BrowserView| view.dialog().map(|dialog| dialog.message.clone());
    // Whichever came first.
    window.until_view("both are there", |view| {
        let asks = view.web_contents().external_protocol_dialog().is_some();
        asks && message(view).as_deref() == Some("Hi")
    });
    // Not as it was before the browser heard of the other.
    window.view.set_window_focused(true);
    assert_eq!(message(&window.view).as_deref(), Some("Hi"));
    window.key(NamedKey::Enter);
    window.until_view("the alert closes", |view| {
        message(view).as_deref() != Some("Hi")
    });
    assert_eq!(window.view.dialog().unwrap().title, OPEN_SLACK);
    assert_eq!(applications.last_opened(), None);
    window.click_dialog(shell::dialog::OK);
    window.until_opened(&applications, "slack:two");
    window.close();
}

/// A tab opened later has it too; a page beside the tab shown, which can't
/// ask, has nothing opened.
#[test]
fn every_tab_asks_for_itself() {
    let (mut window, applications, server) = Window::with_slack(Duration::ZERO);
    window.open_dialog(ONE);
    window.shortcut("t");
    assert!(window.view.dialog().is_none());
    window.load(&server.url("/"));
    window.until_pixel(700, 500, GREEN);
    window.open_dialog(ONE);
    window.click_dialog(shell::dialog::OK);
    window.until_opened(&applications, "slack:one");
    window.until_dialog(false);
    // The first still asks.
    window.view.activate(TabId(0));
    assert_eq!(window.view.dialog().unwrap().tab, TabId(0));
    // Gone to another page of its site, it does; elsewhere, no more.
    window.load(&server.url("/blue"));
    assert!(window.view.dialog().is_some());
    window.view.navigate("about:blank");
    window.until_dialog(false);

    let mut beside = start_contents(
        window.view.hosts_mut(),
        TabId(9),
        &window.viz_tx,
        &window.host_tx,
    );
    let handler = ExternalProtocolHandler::new(Box::new(applications.clone()));
    beside.set_external_protocol_handler(handler.clone());
    window
        .view
        .set_external_protocol_handler_override(handler.clone());
    window.view.add_web_view(beside);
    let has_it = |contents: &WebContents| *contents.external_protocol_handler() == handler;
    assert!(window.view.tabs().all(has_it));
    assert!(!has_it(window.view.contents(TabId(9)).unwrap()));
    window.close();
}

/// Its title says when its script has gone on.
const ALERT: &str = "<!DOCTYPE html><title>before</title>
     <script>alert('Hi'); document.title = 'after'</script>";

fn until_after(window: &mut Window, tab: TabId) {
    let start = Instant::now();
    while window.view.contents(tab).unwrap().title() != "after" {
        assert!(start.elapsed() < TIMEOUT, "{tab:?}'s script goes on");
        window.until(|_| true);
    }
}

/// However a tab is opened, its page's dialogs are shown, or not, as the
/// window is told.
#[test]
fn every_tab_of_the_window_shows_dialogs() {
    tabs_opened_every_way(true);
}

#[test]
fn no_tab_of_the_window_shows_dialogs() {
    tabs_opened_every_way(false);
}

fn tabs_opened_every_way(shown: bool) {
    let opener = "<!DOCTYPE html><style>html, body { margin: 0; background: green; height: 100% }
           a, div { display: block; height: 50px }</style>
         <a href='/alert' target=_blank rel=opener></a><a href='/alert' target=_blank></a>
         <a href='/alert'></a>";
    let server = server(&[("/", opener), ("/alert", ALERT)]);
    let mut window = Window::open(Size::new(800, 600), 1.0);
    // The last it is told counts, for the tab there already too.
    window.view.set_javascript_dialogs_override(Some(!shown));
    window.view.set_javascript_dialogs_override(Some(shown));
    window.view.navigate(&server.url("/alert"));
    if shown {
        window.until_dialog(true);
        window.key(NamedKey::Enter);
    }
    until_after(&mut window, TabId(0));
    // `window.open` with its opener and without; behind, by the middle
    // button; and by the keyboard.
    for way in 0..4 {
        window.view.activate(TabId(0));
        window.load(&server.url("/"));
        let tabs = window.view.tab_count();
        match way {
            0 => window.click(10.0, TOP + 25.0),
            1 => window.click(10.0, TOP + 75.0),
            2 => {
                window.view.pointer_moved(PointF::new(10.0, TOP + 125.0));
                window.view.mouse_input(MouseButton::Middle, true);
                window.view.mouse_input(MouseButton::Middle, false);
            }
            _ => {
                window.shortcut("t");
                window.view.navigate(&server.url("/alert"));
            }
        }
        let start = Instant::now();
        while window.view.tab_count() == tabs {
            assert!(start.elapsed() < TIMEOUT, "way {way} opens a tab");
            window.until(|_| true);
        }
        let tab = if way == 2 {
            let mut tabs = window.view.tabs().map(|contents| contents.tab());
            tabs.find(|tab| *tab != TabId(0)).unwrap()
        } else {
            window.view.web_contents().tab()
        };
        window.view.activate(tab);
        if shown {
            window.until_dialog(true);
            assert_eq!(window.message(), "Hi", "way {way}");
            window.key(NamedKey::Enter);
        }
        until_after(&mut window, tab);
        assert!(window.view.dialog().is_none(), "way {way}");
        window.shortcut("w");
    }
    window.close();
}

/// Beside the tab shown, a page would wait for an answer nobody is asked
/// for: it opens none, whatever the window is told.
#[test]
fn a_page_beside_the_tab_shown_opens_no_dialog() {
    let server = server(&[("/alert", ALERT)]);
    // As it was made: nor does this one.
    let mut window = Window::open(Size::new(800, 600), 1.0);
    window.view.set_javascript_dialogs_override(None);
    window.view.navigate(&server.url("/alert"));
    until_after(&mut window, TabId(0));
    let mut beside = start_contents(
        window.view.hosts_mut(),
        SECOND,
        &window.viz_tx,
        &window.host_tx,
    );
    beside.set_javascript_dialogs_enabled(true);
    window.view.set_javascript_dialogs_override(Some(true));
    window.view.set_layout(Some(side_by_side_layout(false)));
    window.view.add_web_view(beside);
    let url = server.url("/alert");
    window
        .view
        .update_contents(SECOND, |contents, hosts| contents.navigate(hosts, url));
    until_after(&mut window, SECOND);
    window.close();
}
