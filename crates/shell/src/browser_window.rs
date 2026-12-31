//! A browser window without the platform's window (Chromium's
//! `content::Shell`, minus its `ShellPlatformDelegate`): the tabs and their
//! renderers, the Viz thread, and the [`BrowserView`]. The `machopo` window puts
//! winit and wgpu around it; the scenario tests run it with a software
//! renderer, so they go through what the window does, its `RendererFlags`
//! and Viz's own `BeginFrame`s included.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use browser::{
    ContentsEvent, ContentsEventCallback, ExternalProtocolHandler, GpuHost, GpuHostOutcome,
    GpuLauncher, NetworkContextParams, RenderProcessHosts, RendererFlags, StoragePartition,
    WebContents,
};
use gfx::{Color, Size};
use protocol::TabId;
use protocol::renderer::RendererHostMsg;
use protocol::viz::{
    BeginFrameArgs, CaContextId, CopyOutputResult, GpuInfo, VizInit, VizMsg, VizSender,
};

use crate::browser_view::{BROWSER_FRAME_SINK, BrowserView, TabFactory, UiFrameSinkEvent};
use crate::external_protocols::SystemApplications;
use crate::omnibox::Clipboard;

/// How the window's tabs run.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// `RendererFlags::test_fonts`, the toolbar's text too.
    pub test_fonts: bool,
    /// `RendererFlags::automation`.
    pub automation: bool,
    /// `RendererFlags::num_raster_threads`.
    pub num_raster_threads: Option<usize>,
    /// `RendererFlags::num_style_threads`.
    pub num_style_threads: Option<usize>,
    /// `RendererFlags::num_image_decode_threads`.
    pub num_image_decode_threads: Option<usize>,
    /// Each tab's renderer is a process of its own (`--process-per-tab`).
    pub process_per_tab: bool,
    /// What such a process is started as: machopo's executable, for a browser in
    /// another, as a test's, which can't be a renderer; `None`: this one.
    pub renderer_executable: Option<std::path::PathBuf>,
    /// `RendererFlags::wait_for_all_pipeline_stages_before_draw`: wait for each
    /// started main frame to commit instead of answering Viz on the short
    /// commit deadline (for deterministic headless tests).
    pub wait_for_all_pipeline_stages_before_draw: bool,
    /// `RendererFlags::caret_blink_interval`.
    pub caret_blink_interval: Option<std::time::Duration>,
    /// `RendererFlags::hide_scrollbars`.
    pub hide_scrollbars: bool,
    /// `RendererFlags::autoplay_without_gesture`.
    pub autoplay_without_gesture: bool,
    /// The languages pages are told the user reads (`--lang`, or the
    /// system's); by default English.
    pub accept_languages: l10n::AcceptLanguages,
    /// The network service's: the user agent and `Accept-Language` are the
    /// browser's whatever it says; web tests map WPT's domains and trust its
    /// root certificate.
    pub network: NetworkContextParams,
    /// Where what the window's tabs keep is; by default in memory.
    pub profile: browser::Profile,
    /// What their sound comes out of; by default nobody hears it.
    pub audio: browser::AudioService,
    /// The screen the window is on, physical px: the tiles' memory grows
    /// with it (`browser::tile_memory_limit`); `None`, as a window as big
    /// as the output (headless).
    pub screen: Option<Size>,
}

pub struct BrowserWindow {
    view: BrowserView,
    /// Viz, which it starts and ends; the copies the window asks it for,
    /// and its GPU.
    gpu_host: GpuHost,
    /// The profile's storage, as the tabs' is: closed as the window shuts
    /// down, once they have.
    partition: StoragePartition,
    /// The output's scale for Viz: physical px a point of the platform's
    /// window, which `--scale` doesn't change ([`Self::set_output_scale`]);
    /// and the one Viz was last told.
    output_scale: f32,
    output_scale_sent: f32,
}

impl BrowserWindow {
    /// Starts the first tab's renderer and Viz, run as `gpu` says, into an
    /// output `size` physical px at `scale`. Every tab's renderer's
    /// messages go to `on_message`, on the IO thread, and what Viz tells
    /// the browser, on Viz's; what Viz tells `BROWSER_FRAME_SINK` goes to
    /// `on_ui_frame_sink`, on Viz's thread. The embedder hands each to the
    /// window on the UI thread ([`Self::on_contents_event`],
    /// [`Self::on_ui_begin_frame`], [`BrowserView::did_lose_context`]).
    pub fn start(
        options: Options,
        size: Size,
        scale: f32,
        gpu: GpuLauncher,
        clipboard: Box<dyn Clipboard>,
        on_message: ContentsEventCallback,
        on_ui_frame_sink: Box<dyn Fn(UiFrameSinkEvent) + Send + Sync>,
    ) -> Result<Self, String> {
        // The one user agent, and the one list of languages: requests send
        // them, and pages read them.
        let user_agent = browser::user_agent();
        let network = NetworkContextParams {
            user_agent: user_agent.clone(),
            accept_language: browser::accept_language(options.accept_languages),
            ..options.network
        };
        let partition = StoragePartition::new(&options.profile, network)
            .map_err(|e| format!("start the storage and the network service: {e}"))?
            .with_audio(options.audio);
        // The GPU's memory, the browser's to give (Blink's
        // `GetGpuMemoryPolicy`, worked out here: a renderer in its sandbox
        // knows neither the screen nor the machine): each renderer's
        // tiles, and Viz's limits on every client's shared images.
        let memory = ipc::platform::amount_of_physical_memory();
        let tile_memory_limit = browser::tile_memory_limit(options.screen.unwrap_or(size), memory);
        let mut shared_image_limits = browser::shared_image_limits(tile_memory_limit, memory);
        if !crate::GPU_CANVAS.load(Ordering::Relaxed) {
            shared_image_limits.canvas_bytes_per_client = 0;
        }
        tracing::debug!(tile_memory_limit, ?shared_image_limits, "the GPU's memory");
        let on_message = Arc::new(Mutex::new(on_message));

        // The browser's own frame is the root; it embeds the active tab's.
        // Each tab's renderer asks Viz for `BeginFrame`s; the browser's UI
        // subscribes to `BeginFrame`s while coalescing interactive resizes and
        // submits immediately for other UI updates. What Viz tells the
        // browser goes to the UI thread, to the tab whose sink it names
        // (`HostFrameSinkManager`, on Chromium's UI thread too). Started
        // first, so its process starts as the first tab's renderer does.
        let viz_host = Arc::clone(&on_message);
        let gpu_host = GpuHost::launch(
            gpu,
            VizInit {
                root_frame_sink: BROWSER_FRAME_SINK,
                shared_image_limits,
            },
            Arc::new(move |msg| {
                if let Some((tab, event)) = browser::viz_host_event(msg) {
                    let on_message = viz_host.lock().unwrap_or_else(|e| e.into_inner());
                    on_message(tab, event);
                }
            }),
        )
        .map_err(|e| format!("start Viz: {e}"))?;

        let mut tabs = WindowTabs {
            launcher: crate::renderer_launcher(
                options.process_per_tab,
                options.renderer_executable,
                options.test_fonts,
            ),
            flags: RendererFlags {
                test_fonts: options.test_fonts,
                web_tests: false,
                hide_scrollbars: options.hide_scrollbars,
                autoplay_without_gesture: options.autoplay_without_gesture,
                // Scrolling goes on while the page's script runs unless a
                // headless test asks for deterministic full-pipeline commits.
                wait_for_all_pipeline_stages_before_draw: options
                    .wait_for_all_pipeline_stages_before_draw,
                automation: options.automation,
                user_agent,
                accept_languages: options.accept_languages,
                system_colors: crate::system_colors::for_window(options.test_fonts),
                num_raster_threads: options.num_raster_threads,
                num_style_threads: options.num_style_threads,
                num_image_decode_threads: options.num_image_decode_threads,
                tile_memory_limit: Some(tile_memory_limit),
                caret_blink_interval: options.caret_blink_interval,
                parser_budget: Default::default(),
                new_content_rendering_delay: browser::NEW_CONTENT_RENDERING_DELAY,
            },
            viz: gpu_host.viz().clone(),
            partition: partition.clone(),
            external_protocol_handler: ExternalProtocolHandler::new(Box::new(SystemApplications)),
            on_message,
        };
        let mut hosts = RenderProcessHosts::new();
        let web_contents = tabs.create(&mut hosts, TabId(0))?;

        let mut view = BrowserView::new_with_ui_frame_sink(
            web_contents,
            hosts,
            gpu_host.viz().clone(),
            options.test_fonts,
            clipboard,
            on_ui_frame_sink,
        );
        view.set_tab_factory(Box::new(tabs));
        if options.automation {
            // A driver does nothing by mistake.
            view.set_paste_menu_interval(Duration::ZERO);
            view.set_dialog_protection_interval(Duration::ZERO);
        }
        view.resize(size, scale);
        Ok(Self {
            view,
            gpu_host,
            partition,
            output_scale: scale,
            output_scale_sent: scale,
        })
    }

    pub fn view(&self) -> &BrowserView {
        &self.view
    }

    pub fn view_mut(&mut self) -> &mut BrowserView {
        &mut self.view
    }

    /// Viz's end, for what the window asks of the display.
    pub fn viz(&self) -> &VizSender {
        self.gpu_host.viz()
    }

    /// What a tab's renderer, its navigation or Viz told the browser,
    /// posted to the UI thread: what Viz told of no tab goes to the
    /// window's [`GpuHost`], the rest to the view, whose messages for the
    /// renderers are returned. A GPU process started in place of one gone,
    /// or Viz threads of this process in place of one that can't run, is
    /// told again what the window and its tabs told the one gone
    /// ([`BrowserView::gpu_process_started_again`]). That Viz can't draw is
    /// returned as `Err`, for the embedder to end machopo as closing the
    /// window does.
    pub fn on_contents_event(
        &mut self,
        tab: Option<TabId>,
        event: ContentsEvent,
    ) -> Result<Vec<(TabId, RendererHostMsg)>, String> {
        match event {
            ContentsEvent::Gpu(event) => {
                let outcome = self.gpu_host.on_event(event);
                let sites = self.gpu_host.take_broken_with_webgl();
                if !sites.is_empty() {
                    self.view.gpu_broke_with_webgl(sites);
                }
                match outcome {
                    GpuHostOutcome::Nothing => Ok(Vec::new()),
                    // Viz threads of this process in place of a GPU process
                    // that can't run are told again as another GPU process is.
                    GpuHostOutcome::StartedAgain | GpuHostOutcome::FellBack => {
                        self.view.gpu_process_started_again();
                        Ok(Vec::new())
                    }
                    GpuHostOutcome::Failed(error) => Err(error),
                }
            }
            // Of the browser's processes, only this one knows whose it is.
            ContentsEvent::AsksForWebGl {
                ask,
                renderer,
                local_root,
            } => {
                let site = self.view.may_have_webgl(renderer, local_root);
                self.gpu_host.answer_webgl(ask, site);
                Ok(Vec::new())
            }
            event => Ok(self.view.on_contents_event(tab, event)),
        }
    }

    /// Where the GPU process draws the window's output, as it last said:
    /// for the embedder to show in the window.
    pub fn ca_layer_params(&self) -> Option<CaContextId> {
        self.gpu_host.ca_layer_params()
    }

    /// The platform's window is `scale` physical px a point now, whatever
    /// the device scale factor the view lays out at (`--scale`): what a
    /// layer Viz draws into in another process is sized by. Goes with the
    /// output's next resize ([`Self::schedule_resize`] follows, as the
    /// window's pixels change with its scale), or the next `BeginFrame`.
    pub fn set_output_scale(&mut self, scale: f32) {
        self.output_scale = scale;
    }

    fn resize_output(&mut self, size: Size) {
        self.output_scale_sent = self.output_scale;
        if let Err(error) = self.gpu_host.resize_output(size, self.output_scale) {
            tracing::debug!(?error, "the output's size for Viz gone");
        }
    }

    /// Asks Viz for a copy of the next frame it draws, physical px, which
    /// goes to `callback` on the UI thread (as [`Self::on_contents_event`]
    /// takes Viz's answer); `None` if it can't be read back.
    pub fn request_copy_of_output(
        &mut self,
        callback: impl FnOnce(Option<CopyOutputResult>) + 'static,
    ) {
        self.gpu_host.request_copy_of_output(callback);
    }

    /// The GPU Viz draws with, as it last said.
    pub fn gpu_info(&self) -> Option<&GpuInfo> {
        self.gpu_host.gpu_info()
    }

    /// The GPU process's id, while Viz runs in one.
    pub fn gpu_process_id(&self) -> Option<u32> {
        self.gpu_host.gpu_process_id()
    }

    /// The output is now `size` physical px, at `scale` (immediate path:
    /// initial sizing, automation `SetBounds`, and window restore from empty).
    pub fn resize(&mut self, size: Size, scale: f32) {
        // Submit the browser's resized root frame (with its child surface
        // activation dependency) before `DisplayMsg::Resize` on the same FIFO
        // Viz channel so `Display::draw_and_swap` sees the matching pending
        // root frame and defers drawing the stale root onto the resized output.
        self.view.resize(size, scale);
        self.resize_output(size);
    }

    /// Schedules an interactive output resize to flush on the next Viz
    /// `BeginFrame`. Initial sizing from an empty (`0x0`) output flushes
    /// immediately so the first frame is presented without delay.
    pub fn schedule_resize(&mut self, size: Size, scale: f32) {
        if self.view.size().is_empty() {
            self.resize(size, scale);
        } else {
            self.view.schedule_resize(size, scale);
        }
    }

    /// Handles a Viz `BeginFrame` for `BROWSER_FRAME_SINK`, sending
    /// `DisplayMsg::Resize` on the same FIFO Viz channel immediately after a
    /// resized root frame is submitted.
    pub fn on_ui_begin_frame(&mut self, args: BeginFrameArgs) {
        let resized = self.view.on_ui_begin_frame(args);
        // A window's scale changes with its size but for one whose size in
        // points changed too, just so: the same pixels, shown at another.
        let rescaled = self.output_scale != self.output_scale_sent;
        if let Some(size) = resized.or_else(|| rescaled.then(|| self.view.size())) {
            self.resize_output(size);
        }
    }

    /// Updates the theme-matched OS window backdrop color behind the primary
    /// swapchain (used by native OS compositor presenters during resize).
    pub fn set_background_color(&mut self, color: Color) {
        if let Err(error) = self.gpu_host.set_background_color(color) {
            tracing::debug!(?error, "the background for Viz gone");
        }
    }

    /// Blocks web-originated HTTP(S) and WebSocket requests targeting `port`
    /// on loopback or unspecified addresses within this window's storage
    /// partition (e.g., the local DevTools HTTP/WebSocket server port).
    pub fn block_loopback_port(&self, port: u16) {
        self.partition.network().block_loopback_port(port);
    }

    /// Stops the tabs' renderers and the Viz thread, waiting for Viz, and
    /// closes the profile, what the tabs stored written: machopo may then
    /// end at once, its destructors not run.
    pub fn shutdown(&mut self) {
        self.view.shutdown();
        self.gpu_host.shutdown();
        self.partition.close();
    }
}

/// One that goes without `shutdown` (a start that failed part way, an
/// early return) is shut down all the same, as Chromium's
/// `BrowserMainRunnerImpl` is as it goes: its tabs' renderers end before
/// the profile closes. Viz would be ended either way, as the `GpuHost`
/// goes.
impl Drop for BrowserWindow {
    fn drop(&mut self) {
        if self.gpu_host.runs_viz() {
            self.shutdown();
        }
    }
}

/// Gates `WindowEvent::RedrawRequested` -> `DisplayMsg::ForceRedraw` so
/// OS-paired paint notifications emitted immediately after a resize or scale
/// change (Windows `WM_SIZE -> WM_PAINT`, macOS `frameDidChange -> drawRect:`,
/// Wayland `Resized -> RedrawRequested`) do not force Viz to draw a stale
/// surface while `BrowserView` is still coalescing or syncing the resize,
/// while preserving standalone OS damage repaints (Windows lock/wake
/// `WM_PAINT`, X11 partial `Expose`, initial show) and `Occluded(false)`
/// recovery.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RedrawGate {
    suppress_next_redraw_after_resize: bool,
}

impl RedrawGate {
    /// Records a `Resized` event (`non_empty == true` for real visible sizes;
    /// minimized `0x0` resizes do not expect a paired paint).
    pub fn on_resized(&mut self, non_empty: bool) {
        if non_empty {
            self.suppress_next_redraw_after_resize = true;
        }
    }

    /// Records a `ScaleFactorChanged` event (which is followed by a resize and
    /// paired paint).
    pub fn on_scale_factor_changed(&mut self) {
        self.suppress_next_redraw_after_resize = true;
    }

    /// Clears any stale resize suppression when the window regains focus (e.g.
    /// after returning from lock screen or another workspace).
    pub fn on_focused(&mut self, focused: bool) {
        if focused {
            self.suppress_next_redraw_after_resize = false;
        }
    }

    /// Handles `WindowEvent::Occluded(occluded)`. Returns `true` when the
    /// window became visible again and no resize is pending so Viz should
    /// force a redraw in case frames were skipped while occluded.
    pub fn on_occluded(&mut self, occluded: bool, has_pending_resize: bool) -> bool {
        if occluded {
            return false;
        }
        self.suppress_next_redraw_after_resize = false;
        !has_pending_resize
    }

    /// Handles `WindowEvent::RedrawRequested`. Returns `true` if the shell
    /// should send `DisplayMsg::ForceRedraw` to Viz.
    pub fn on_redraw_requested(&mut self, has_pending_resize: bool) -> bool {
        let paired_with_resize = std::mem::take(&mut self.suppress_next_redraw_after_resize);
        !(has_pending_resize || paired_with_resize)
    }
}

/// Action the platform window shell should perform to synchronize winit's
/// borderless fullscreen state with [`BrowserView::wants_window_fullscreen`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullscreenSyncAction {
    /// No transition required.
    None,
    /// Request OS borderless fullscreen (`window.set_fullscreen(Some(Borderless(None)))`),
    /// then pass `window.fullscreen().is_some()` to [`FullscreenLatch::on_enter_requested`].
    Enter,
    /// Exit OS borderless fullscreen (`window.set_fullscreen(None)`).
    Exit,
    /// The OS exited fullscreen externally after previously confirming it;
    /// notify [`BrowserView::on_os_exited_fullscreen`].
    OsExited,
}

/// Two-phase confirmation latch synchronizing `winit` borderless fullscreen
/// with [`BrowserView`].
///
/// On platforms whose fullscreen transition is asynchronous (macOS Spaces,
/// Wayland compositors), `window.fullscreen()` may still report `None` right
/// after `set_fullscreen(Some(...))`. Latching `os_fullscreen_confirmed` once
/// `window.fullscreen().is_some()` is observed prevents an in-flight async
/// entry from being misread as an OS-initiated exit, while still detecting a
/// genuine external exit (macOS green title-bar button, menu bar, or WM
/// restore) as soon as `window.fullscreen()` returns to `None`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FullscreenLatch {
    applied_fullscreen: bool,
    os_fullscreen_confirmed: bool,
}

impl FullscreenLatch {
    /// Computes the next transition given whether the view wants OS fullscreen
    /// (`wants`) and whether the platform window currently reports fullscreen
    /// (`is_os_fullscreen`).
    pub fn sync(&mut self, wants: bool, is_os_fullscreen: bool) -> FullscreenSyncAction {
        if wants && !self.applied_fullscreen {
            return FullscreenSyncAction::Enter;
        }
        if !wants && self.applied_fullscreen {
            self.applied_fullscreen = false;
            self.os_fullscreen_confirmed = false;
            return FullscreenSyncAction::Exit;
        }
        if wants && self.applied_fullscreen {
            if !self.os_fullscreen_confirmed && is_os_fullscreen {
                self.os_fullscreen_confirmed = true;
            } else if self.os_fullscreen_confirmed && !is_os_fullscreen {
                self.applied_fullscreen = false;
                self.os_fullscreen_confirmed = false;
                return FullscreenSyncAction::OsExited;
            }
        }
        FullscreenSyncAction::None
    }

    /// Records that [`FullscreenSyncAction::Enter`] was applied to the OS
    /// window, latching immediate confirmation if `is_os_fullscreen` is already
    /// true (as on Windows).
    pub fn on_enter_requested(&mut self, is_os_fullscreen: bool) {
        self.applied_fullscreen = true;
        self.os_fullscreen_confirmed = is_os_fullscreen;
    }

    /// Whether the latch currently believes OS fullscreen is applied.
    pub fn is_applied(&self) -> bool {
        self.applied_fullscreen
    }

    /// Whether the OS has confirmed the current fullscreen session.
    pub fn is_os_confirmed(&self) -> bool {
        self.os_fullscreen_confirmed
    }
}

/// Finds the fullscreen transitions that `winit` asked macOS for and macOS
/// ignored.
///
/// `winit` keeps what is asked during a transition, and asks macOS as that
/// one ends, from the window's delegate (`windowDidEnterFullScreen:`). macOS
/// ignores what is asked there, but `winit` says it is so: a page left with
/// `Escape` while its window was still entering had the browser's toolbar
/// back, in a window that stayed in fullscreen. Chromium's
/// `NativeWidgetNSWindowFullscreenController` asks from a task of its own
/// instead.
///
/// In a transition that macOS does, the window says what it will be from
/// its beginning. So when `winit` says it is what was asked and the window
/// says otherwise, it has to be asked again, from outside the delegate.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FullscreenToggleWatch {
    /// Whether fullscreen was asked for or asked to end, and when; until it
    /// is so.
    asked: Option<(bool, Instant)>,
    /// When it was last asked again.
    asked_again: Option<Instant>,
}

/// How often it is looked at: no event says that a transition ended.
const TOGGLE_CHECK_INTERVAL: Duration = Duration::from_millis(16);

/// How long until it is asked yet again: longer than a transition takes
/// (some 0.6 s), as macOS ignores what is asked during one.
const TOGGLE_AGAIN_INTERVAL: Duration = Duration::from_secs(1);

/// How long it is looked at: what macOS refuses, as with the screen locked,
/// never is so.
const TOGGLE_WATCHED_FOR: Duration = Duration::from_secs(5);

impl FullscreenToggleWatch {
    /// `winit` was asked for fullscreen, or to end it.
    pub fn on_asked(&mut self, fullscreen: bool, now: Instant) {
        *self = Self {
            asked: Some((fullscreen, now)),
            asked_again: None,
        };
    }

    /// Whether to toggle the window's fullscreen, as what was asked was
    /// ignored. `winit_says` and `window_says` whether it is in fullscreen;
    /// the latter is only asked while there is something to find.
    pub fn is_ignored(
        &mut self,
        winit_says: bool,
        window_says: impl FnOnce() -> bool,
        now: Instant,
    ) -> bool {
        let Some((asked, at)) = self.asked else {
            return false;
        };
        if now.saturating_duration_since(at) >= TOGGLE_WATCHED_FOR {
            self.asked = None;
            return false;
        }
        if winit_says != asked {
            // Kept until the transition there is ends.
            return false;
        }
        if window_says() == asked {
            self.asked = None;
            return false;
        }
        let too_soon = self
            .asked_again
            .is_some_and(|at| now.saturating_duration_since(at) < TOGGLE_AGAIN_INTERVAL);
        if too_soon {
            return false;
        }
        self.asked_again = Some(now);
        true
    }

    /// When to look again if nothing happens before.
    pub fn next_check(&self, now: Instant) -> Option<Instant> {
        self.asked?;
        now.checked_add(TOGGLE_CHECK_INTERVAL)
    }
}

/// Makes the window's tabs, all alike (Chromium's `Browser` with the
/// window's profile), and tells Viz of their frame sinks
/// (`HostFrameSinkManager`).
struct WindowTabs {
    launcher: browser::RendererLauncher,
    flags: RendererFlags,
    viz: VizSender,
    /// The window's profile's storage, which holds the profile (its
    /// folder the window's while it is up).
    partition: StoragePartition,
    /// Has the system's programs open the URLs of theirs, for every tab.
    external_protocol_handler: ExternalProtocolHandler,
    /// Shared by every tab's renderer.
    on_message: Arc<Mutex<ContentsEventCallback>>,
}

impl WindowTabs {
    /// A tab that a person looks at asks them, and may start other programs;
    /// nobody answers in one that a program drives, and it starts none.
    fn set_up(&self, contents: &mut WebContents) {
        if !self.flags.automation {
            contents.enable_interactive_ask_timeout();
            contents.set_storage_access_prompt_enabled(true);
            contents.set_javascript_dialogs_enabled(true);
            contents.set_external_protocol_handler(self.external_protocol_handler.clone());
        }
    }
}

impl TabFactory for WindowTabs {
    fn create(
        &mut self,
        hosts: &mut RenderProcessHosts,
        tab: TabId,
    ) -> Result<WebContents, String> {
        let on_message = self.on_message.clone();
        let mut contents = WebContents::new(
            tab,
            hosts,
            self.flags.clone(),
            self.launcher.clone(),
            self.viz.clone(),
            self.partition.clone(),
            Box::new(move |tab, msg| {
                let on_message = on_message.lock().unwrap_or_else(|e| e.into_inner());
                on_message(tab, msg);
            }),
        )
        .map_err(|e| format!("failed to start renderer: {e}"))?;
        self.set_up(&mut contents);
        Ok(contents)
    }

    fn create_window(
        &mut self,
        hosts: &mut RenderProcessHosts,
        tab: TabId,
        opener: &WebContents,
        params: &browser::NewWindowParams,
    ) -> Result<(WebContents, u64), String> {
        let on_message = self.on_message.clone();
        let (mut contents, initial_loader) = WebContents::new_window_in(
            hosts,
            tab,
            opener,
            params,
            self.flags.clone(),
            self.launcher.clone(),
            self.viz.clone(),
            Box::new(move |tab, msg| {
                let on_message = on_message.lock().unwrap_or_else(|e| e.into_inner());
                on_message(tab, msg);
            }),
        )
        .ok_or_else(|| "opener renderer is gone".to_owned())?;
        self.set_up(&mut contents);
        Ok((contents, initial_loader))
    }

    fn destroy(&mut self, hosts: &mut RenderProcessHosts, mut contents: WebContents) {
        let sinks = contents.all_frame_sink_ids();
        contents.shutdown(hosts);
        for sink in sinks {
            let _ = self.viz.send(VizMsg::InvalidateFrameSinkId(sink));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window's tabs, driven by a program or not, and what Viz hears.
    fn window_tabs(automation: bool) -> (WindowTabs, crossbeam_channel::Receiver<VizMsg>) {
        let (viz, viz_rx) = crossbeam_channel::unbounded();
        let tabs = WindowTabs {
            launcher: crate::renderer_launcher(false, None, true),
            flags: RendererFlags {
                test_fonts: true,
                web_tests: false,
                hide_scrollbars: false,
                autoplay_without_gesture: false,
                wait_for_all_pipeline_stages_before_draw: false,
                automation,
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
            },
            viz: viz.into(),
            partition: StoragePartition::new(
                &browser::Profile::in_memory(),
                NetworkContextParams {
                    user_agent: browser::user_agent(),
                    ..Default::default()
                },
            )
            .unwrap(),
            external_protocol_handler: ExternalProtocolHandler::default(),
            on_message: Arc::new(Mutex::new(Box::new(|_, _| {}))),
        };
        (tabs, viz_rx)
    }

    /// Viz hears of a tab's frame sink when the tab is made, and that it
    /// has gone when the tab is closed.
    #[test]
    fn window_tabs_tell_viz_of_their_frame_sinks() {
        let (mut tabs, viz_rx) = window_tabs(false);
        let mut hosts = RenderProcessHosts::new();
        let contents = tabs.create(&mut hosts, TabId(3)).unwrap();
        let sink = contents.frame_sink_id();
        assert!(
            viz_rx
                .try_iter()
                .any(|msg| matches!(msg, VizMsg::RegisterFrameSinkId(id, _, _) if id == sink))
        );
        tabs.destroy(&mut hosts, contents);
        assert!(
            viz_rx
                .try_iter()
                .any(|msg| matches!(msg, VizMsg::InvalidateFrameSinkId(id) if id == sink))
        );
    }

    /// The dialogs pages open are shown to a person, and other programs
    /// started for them, in a tab opened by them and in one that a page
    /// opened; a program's tabs have nobody to answer, and start none.
    #[test]
    fn a_persons_tabs_show_dialogs() {
        for automation in [false, true] {
            let (mut tabs, _viz) = window_tabs(automation);
            let mut hosts = RenderProcessHosts::new();
            let mut opener = tabs.create(&mut hosts, TabId(0)).unwrap();
            assert_eq!(opener.javascript_dialogs_enabled(), !automation);
            let systems = tabs.external_protocol_handler.clone();
            let has_it = |tab: &WebContents| *tab.external_protocol_handler() == systems;
            assert_eq!(has_it(&opener), !automation);
            opener.set_opens_windows(true);
            let asked = RendererHostMsg::CreateNewWindow {
                request_id: 1,
                opener: opener.frame_tree().root_local_token(),
                url: protocol::BoundedUrl::try_new(String::new()).unwrap(),
                name: protocol::BoundedFrameName::new(),
                user_gesture: true,
                noopener: false,
                noreferrer: false,
                referrer_policy: Default::default(),
                post_data: None,
                form_submission: false,
            };
            opener.on_renderer_message(&mut hosts, &asked);
            let params = opener.take_new_windows().pop().expect("a window asked for");
            let (opened, _) = tabs
                .create_window(&mut hosts, TabId(1), &opener, &params)
                .unwrap();
            assert_eq!(opened.javascript_dialogs_enabled(), !automation);
            assert_eq!(has_it(&opened), !automation);
            tabs.destroy(&mut hosts, opened);
            tabs.destroy(&mut hosts, opener);
        }
    }

    #[test]
    fn redraw_gate_suppresses_resize_paired_redraw_but_preserves_standalone_and_unoccluded() {
        let mut gate = RedrawGate::default();

        // Standalone RedrawRequested (initial paint / Windows lock-wake WM_PAINT /
        // X11 partial Expose) passes through when no resize is pending.
        assert!(gate.on_redraw_requested(false));

        // Paired Resized -> RedrawRequested while coalescing is suppressed,
        // and any extra RedrawRequested while still coalescing stays suppressed.
        gate.on_resized(true);
        assert!(!gate.on_redraw_requested(true));
        assert!(!gate.on_redraw_requested(true));
        // Once the coalesced resize has flushed (`has_pending_resize == false`),
        // a later standalone RedrawRequested passes through again.
        assert!(gate.on_redraw_requested(false));

        // Immediate resize (e.g. SetBounds / initial non-empty resize, where
        // `has_pending_resize` is already false) still suppresses its paired
        // RedrawRequested once, then allows subsequent standalone redraws.
        gate.on_resized(true);
        assert!(!gate.on_redraw_requested(false));
        assert!(gate.on_redraw_requested(false));

        // ScaleFactorChanged suppresses its paired RedrawRequested as well.
        gate.on_scale_factor_changed();
        assert!(!gate.on_redraw_requested(false));
        assert!(gate.on_redraw_requested(false));

        // Empty (minimized 0x0) resize does not arm suppression.
        gate.on_resized(false);
        assert!(gate.on_redraw_requested(false));

        // Regaining focus clears stale suppression if an earlier resize had no
        // paired RedrawRequested.
        gate.on_resized(true);
        gate.on_focused(false);
        gate.on_focused(true);
        assert!(gate.on_redraw_requested(false));

        // Occluded(true) never forces redraw; Occluded(false) forces redraw
        // when no resize is pending and clears stale suppression.
        gate.on_resized(true);
        assert!(!gate.on_occluded(true, false));
        assert!(gate.on_occluded(false, false));
        assert!(gate.on_redraw_requested(false));
        assert!(!gate.on_occluded(false, true));
    }

    #[test]
    fn fullscreen_latch_handles_sync_and_async_enter_exit_and_os_initiated_exit() {
        // Synchronous platform (e.g. Windows): `window.fullscreen()` is `Some`
        // immediately after `set_fullscreen(Some(...))`.
        let mut latch = FullscreenLatch::default();
        assert_eq!(latch.sync(false, false), FullscreenSyncAction::None);
        assert_eq!(latch.sync(true, false), FullscreenSyncAction::Enter);
        latch.on_enter_requested(true);
        assert!(latch.is_applied() && latch.is_os_confirmed());
        // Steady-state fullscreen does nothing.
        assert_eq!(latch.sync(true, true), FullscreenSyncAction::None);
        // External OS exit while view still wants fullscreen -> OsExited & reset.
        assert_eq!(latch.sync(true, false), FullscreenSyncAction::OsExited);
        assert!(!latch.is_applied() && !latch.is_os_confirmed());
        // Once view updates wants=false, no redundant Exit is issued.
        assert_eq!(latch.sync(false, false), FullscreenSyncAction::None);

        // Asynchronous platform (e.g. macOS / Wayland): `window.fullscreen()`
        // stays `None` until the compositor finishes transitioning.
        let mut async_latch = FullscreenLatch::default();
        assert_eq!(async_latch.sync(true, false), FullscreenSyncAction::Enter);
        async_latch.on_enter_requested(false);
        assert!(async_latch.is_applied() && !async_latch.is_os_confirmed());
        // While transitioning (`is_os_fullscreen == false`), MUST NOT report OsExited.
        assert_eq!(async_latch.sync(true, false), FullscreenSyncAction::None);
        assert!(async_latch.is_applied() && !async_latch.is_os_confirmed());
        // Once compositor confirms fullscreen, latch flips to confirmed.
        assert_eq!(async_latch.sync(true, true), FullscreenSyncAction::None);
        assert!(async_latch.is_applied() && async_latch.is_os_confirmed());
        // Subsequent OS exit is now detected.
        assert_eq!(
            async_latch.sync(true, false),
            FullscreenSyncAction::OsExited
        );
        assert!(!async_latch.is_applied() && !async_latch.is_os_confirmed());

        // App-initiated exit (Escape / document.exitFullscreen()) works both
        // before and after OS confirmation.
        assert_eq!(async_latch.sync(true, false), FullscreenSyncAction::Enter);
        async_latch.on_enter_requested(false);
        assert_eq!(async_latch.sync(false, false), FullscreenSyncAction::Exit);
        assert!(!async_latch.is_applied() && !async_latch.is_os_confirmed());
        assert_eq!(async_latch.sync(false, false), FullscreenSyncAction::None);
    }

    #[test]
    fn a_fullscreen_transition_that_was_ignored_is_asked_again() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut watch = FullscreenToggleWatch::default();
        // Nothing was asked: the user is on the way out by the green button.
        assert!(!watch.is_ignored(true, || false, at(0)));
        assert_eq!(watch.next_check(at(0)), None);

        // One that is done at once.
        watch.on_asked(true, at(0));
        assert_eq!(watch.next_check(at(0)), Some(at(16)));
        assert!(!watch.is_ignored(true, || true, at(20)));
        assert_eq!(watch.next_check(at(20)), None);
        assert!(!watch.is_ignored(true, || false, at(30)));

        // Out of it while the window still enters: `winit` keeps that.
        watch.on_asked(false, at(100));
        assert!(!watch.is_ignored(true, || true, at(116)));
        assert!(!watch.is_ignored(true, || false, at(600)));
        assert_eq!(watch.next_check(at(600)), Some(at(616)));
        // It says it is out, and the window that it isn't.
        assert!(watch.is_ignored(false, || true, at(616)));
        assert!(!watch.is_ignored(false, || true, at(632)));
        assert!(!watch.is_ignored(false, || false, at(648)));
        assert_eq!(watch.next_check(at(648)), None);

        // The same the other way, and each has its own time to be asked
        // again.
        watch.on_asked(true, at(700));
        assert!(!watch.is_ignored(false, || false, at(716)));
        assert!(watch.is_ignored(true, || false, at(1300)));
        assert!(!watch.is_ignored(true, || false, at(2299)));
        assert!(watch.is_ignored(true, || false, at(2300)));
        assert_eq!(watch.next_check(at(2300)), Some(at(2316)));
        watch.on_asked(false, at(2400));
        assert!(watch.is_ignored(false, || true, at(2416)));
    }

    #[test]
    fn a_fullscreen_transition_refused_is_not_looked_at_for_ever() {
        let start = Instant::now();
        let refused = [(false, false), (true, false)];
        for (winit_says, window_says) in refused {
            let mut watch = FullscreenToggleWatch::default();
            watch.on_asked(true, start);
            let last = start + TOGGLE_WATCHED_FOR - Duration::from_millis(1);
            watch.is_ignored(winit_says, || window_says, last);
            assert!(watch.next_check(last).is_some());
            let after = start + TOGGLE_WATCHED_FOR;
            assert!(!watch.is_ignored(winit_says, || window_says, after));
            assert_eq!(watch.next_check(after), None);
        }
    }
}
