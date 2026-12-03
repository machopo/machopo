//! A browser window without the platform's window (Chromium's
//! `content::Shell`, minus its `ShellPlatformDelegate`): the tabs and their
//! renderers, the Viz thread, and the [`BrowserView`]. The `machopo` window puts
//! winit and wgpu around it; the scenario tests run it with a software
//! renderer, so they go through what the window does, its `RendererFlags`
//! and Viz's own `BeginFrame`s included.

use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use browser::{
    ContentsEvent, ContentsEventCallback, NetworkContextParams, RenderProcessHosts, RendererFlags,
    StoragePartition, WebContents,
};
use crossbeam_channel::Sender;
use gfx::Size;
use protocol::TabId;
use protocol::renderer::RendererHostMsg;
use protocol::viz::{ContextProvider, DisplayMsg, VizMsg};
use viz::DirectRenderer;

use crate::browser_view::{BROWSER_FRAME_SINK, BrowserView, TabFactory};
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
    /// Each tab's renderer is a process of its own (`--process-per-tab`).
    pub process_per_tab: bool,
    /// `RendererFlags::caret_blink_interval`.
    pub caret_blink_interval: Option<std::time::Duration>,
    /// The network service's: the user agent is the browser's whatever it
    /// says; web tests map WPT's domains and trust its root certificate.
    pub network: NetworkContextParams,
    /// Where what the window's tabs keep is; by default in memory.
    pub profile: browser::Profile,
    /// The screen the window is on, physical px: the tiles' memory grows
    /// with it (`browser::tile_memory_limit`); `None`, as a window as big
    /// as the output (headless).
    pub screen: Option<Size>,
}

pub struct BrowserWindow {
    view: BrowserView,
    viz: Sender<VizMsg>,
    viz_thread: Option<JoinHandle<()>>,
    /// The profile's storage, as the tabs' is: closed as the window shuts
    /// down, once they have.
    partition: StoragePartition,
}

impl BrowserWindow {
    /// Starts the first tab's renderer and the Viz thread, drawing with
    /// what `make_renderer` makes there, into an output `size` physical px
    /// at `scale`. `gpu` is where tiles go on the GPU Viz draws with
    /// (with `None`, to Viz as pixels it uploads). Every tab's renderer's
    /// messages go to `on_message`, on the IO thread; Viz's `BeginFrame`
    /// notifications for `BROWSER_FRAME_SINK` go to `on_ui_begin_frame`, on
    /// Viz's thread; the embedder hands both to the view on the UI thread.
    #[allow(clippy::too_many_arguments)]
    pub fn start<R, F>(
        options: Options,
        size: Size,
        scale: f32,
        gpu: Option<Arc<dyn ContextProvider>>,
        make_renderer: F,
        clipboard: Box<dyn Clipboard>,
        on_message: ContentsEventCallback,
        on_ui_begin_frame: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Self, String>
    where
        R: DirectRenderer,
        F: FnOnce() -> Result<R, String> + Send + 'static,
    {
        let (viz_tx, viz_rx) = crossbeam_channel::unbounded();
        // The one user agent: requests send it, and pages read it.
        let user_agent = browser::user_agent();
        let network = NetworkContextParams {
            user_agent: user_agent.clone(),
            ..options.network
        };
        let partition = StoragePartition::new(&options.profile, network)
            .map_err(|e| format!("start the storage and the network service: {e}"))?;
        // The GPU's memory, the browser's to give (Blink's
        // `GetGpuMemoryPolicy`, worked out here: a renderer in its sandbox
        // knows neither the screen nor the machine): each renderer's
        // tiles, and Viz's limits on every client's shared images.
        let memory = ipc::platform::amount_of_physical_memory();
        let tile_memory_limit = browser::tile_memory_limit(options.screen.unwrap_or(size), memory);
        let shared_image_limits = browser::shared_image_limits(tile_memory_limit, memory);
        tracing::debug!(tile_memory_limit, ?shared_image_limits, "the GPU's memory");
        let mut tabs = WindowTabs {
            launcher: crate::renderer_launcher(options.process_per_tab, options.test_fonts),
            flags: RendererFlags {
                test_fonts: options.test_fonts,
                web_tests: false,
                // Scrolling goes on while the page's script runs.
                wait_for_all_pipeline_stages_before_draw: false,
                automation: options.automation,
                user_agent,
                system_colors: crate::system_colors::for_window(options.test_fonts),
                num_raster_threads: options.num_raster_threads,
                tile_memory_limit: Some(tile_memory_limit),
                caret_blink_interval: options.caret_blink_interval,
                parser_budget: Default::default(),
                new_content_rendering_delay: browser::NEW_CONTENT_RENDERING_DELAY,
            },
            viz: viz_tx.clone(),
            gpu: gpu.clone(),
            partition: partition.clone(),
            on_message: Arc::new(Mutex::new(on_message)),
        };
        let mut hosts = RenderProcessHosts::new();
        // Registered with Viz before it starts: the message waits for it.
        let web_contents = tabs.create(&mut hosts, TabId(0))?;

        // The browser's own frame is the root; it embeds the active tab's.
        // Each tab's renderer asks Viz for `BeginFrame`s; the browser's UI
        // subscribes to `BeginFrame`s while coalescing interactive resizes and
        // submits immediately for other UI updates.
        let on_hit_test = Arc::clone(&tabs.on_message);
        let viz_thread = viz::spawn_viz_compositor_thread_with_hit_test(
            viz_rx,
            BROWSER_FRAME_SINK,
            viz::BeginFrameSource::new(),
            shared_image_limits,
            Some(Arc::new(move |regions| {
                let on_message = on_hit_test.lock().unwrap_or_else(|e| e.into_inner());
                on_message(None, ContentsEvent::HitTestRegions(regions));
            })),
            make_renderer,
        )
        .map_err(|e| format!("spawn viz thread: {e}"))?;

        let mut view = BrowserView::new_with_begin_frame(
            web_contents,
            hosts,
            viz_tx.clone(),
            gpu,
            options.test_fonts,
            clipboard,
            on_ui_begin_frame,
        );
        view.set_tab_factory(Box::new(tabs));
        view.resize(size, scale);
        Ok(Self {
            view,
            viz: viz_tx,
            viz_thread: Some(viz_thread),
            partition,
        })
    }

    pub fn view(&self) -> &BrowserView {
        &self.view
    }

    pub fn view_mut(&mut self) -> &mut BrowserView {
        &mut self.view
    }

    /// Viz's end, for what the window asks of the display.
    pub fn viz(&self) -> &Sender<VizMsg> {
        &self.viz
    }

    /// The output is now `size` physical px, at `scale` (immediate path:
    /// initial sizing, automation `SetBounds`, and window restore from empty).
    pub fn resize(&mut self, size: Size, scale: f32) {
        // Submit the browser's resized root frame (with its child surface
        // activation dependency) before `DisplayMsg::Resize` on the same FIFO
        // Viz channel so `Display::draw_and_swap` sees the matching pending
        // root frame and defers drawing the stale root onto the resized output.
        self.view.resize(size, scale);
        let _ = self.viz.send(VizMsg::Display(DisplayMsg::Resize(size)));
    }

    /// Schedules an interactive output resize. Flushes immediately on the
    /// leading edge when idle (or from an empty `0x0` output) and coalesces
    /// follow-up bursts onto Viz's `BeginFrame` / `FrameTokenChanged` cadence.
    pub fn schedule_resize(&mut self, size: Size, scale: f32) {
        if self.view.size().is_empty() {
            self.resize(size, scale);
        } else if let Some(resized) = self.view.schedule_resize(size, scale) {
            let _ = self.viz.send(VizMsg::Display(DisplayMsg::Resize(resized)));
        }
    }

    /// Handles a Viz `BeginFrame` for `BROWSER_FRAME_SINK`, sending
    /// `DisplayMsg::Resize` on the same FIFO Viz channel immediately after a
    /// resized root frame is submitted.
    pub fn on_ui_begin_frame(&mut self) {
        if let Some(size) = self.view.on_ui_begin_frame() {
            let _ = self.viz.send(VizMsg::Display(DisplayMsg::Resize(size)));
        }
    }

    /// Handles a contents/renderer event, sending `DisplayMsg::Resize` on the
    /// same FIFO Viz channel immediately if a pipelined `FrameTokenChanged`
    /// resize flush changed the window output size.
    pub fn on_contents_event(
        &mut self,
        tab: Option<TabId>,
        event: ContentsEvent,
    ) -> Vec<(TabId, RendererHostMsg)> {
        let prev_size = self.view.size();
        let delivered = self.view.on_contents_event(tab, event);
        let new_size = self.view.size();
        if new_size != prev_size {
            let _ = self.viz.send(VizMsg::Display(DisplayMsg::Resize(new_size)));
        }
        delivered
    }

    /// Stops the tabs' renderers and the Viz thread, waiting for Viz, and
    /// closes the profile, what the tabs stored written: machopo may then
    /// end at once, its destructors not run.
    pub fn shutdown(&mut self) {
        self.view.shutdown();
        let _ = self.viz.send(VizMsg::Display(DisplayMsg::Shutdown));
        if let Some(t) = self.viz_thread.take() {
            let _ = t.join();
        }
        self.partition.close();
    }
}

/// One that goes without `shutdown` (a start that failed part way, an
/// early return) is shut down all the same, as Chromium's
/// `BrowserMainRunnerImpl` is as it goes: else Viz may still be making its
/// GPU device as the process exits, and the drivers' destructors run while
/// it does.
impl Drop for BrowserWindow {
    fn drop(&mut self) {
        if self.viz_thread.is_some() {
            self.shutdown();
        }
    }
}

/// Makes the window's tabs, all alike (Chromium's `Browser` with the
/// window's profile), and tells Viz of their frame sinks
/// (`HostFrameSinkManager`).
struct WindowTabs {
    launcher: browser::RendererLauncher,
    flags: RendererFlags,
    viz: Sender<VizMsg>,
    gpu: Option<Arc<dyn ContextProvider>>,
    /// The window's profile's storage, which holds the profile (its
    /// folder the window's while it is up).
    partition: StoragePartition,
    /// Shared by every tab's renderer.
    on_message: Arc<Mutex<ContentsEventCallback>>,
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
            self.gpu.clone(),
            self.partition.clone(),
            Box::new(move |tab, msg| {
                let on_message = on_message.lock().unwrap_or_else(|e| e.into_inner());
                on_message(tab, msg);
            }),
        )
        .map_err(|e| format!("failed to start renderer: {e}"))?;
        if !self.flags.automation {
            contents.enable_interactive_ask_timeout();
        }
        let _ = self.viz.send(VizMsg::RegisterFrameSinkId(
            contents.frame_sink_id(),
            contents.begin_frame_observer(),
        ));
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
        if !self.flags.automation {
            contents.enable_interactive_ask_timeout();
        }
        let _ = self.viz.send(VizMsg::RegisterFrameSinkId(
            contents.frame_sink_id(),
            contents.begin_frame_observer(),
        ));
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

    /// Viz hears of a tab's frame sink when the tab is made, and that it
    /// has gone when the tab is closed.
    #[test]
    fn window_tabs_tell_viz_of_their_frame_sinks() {
        let (viz, viz_rx) = crossbeam_channel::unbounded();
        let mut tabs = WindowTabs {
            launcher: crate::renderer_launcher(false, true),
            flags: RendererFlags {
                test_fonts: true,
                web_tests: false,
                wait_for_all_pipeline_stages_before_draw: false,
                automation: false,
                user_agent: browser::user_agent(),
                system_colors: gfx::SystemColors::DEFAULT,
                num_raster_threads: None,
                tile_memory_limit: None,
                caret_blink_interval: None,
                parser_budget: Default::default(),
                new_content_rendering_delay: browser::NEW_CONTENT_RENDERING_DELAY,
            },
            viz,
            gpu: None,
            partition: StoragePartition::new(
                &browser::Profile::in_memory(),
                NetworkContextParams {
                    user_agent: browser::user_agent(),
                    ..Default::default()
                },
            )
            .unwrap(),
            on_message: Arc::new(Mutex::new(Box::new(|_, _| {}))),
        };
        let mut hosts = RenderProcessHosts::new();
        let contents = tabs.create(&mut hosts, TabId(3)).unwrap();
        let sink = contents.frame_sink_id();
        assert!(
            viz_rx
                .try_iter()
                .any(|msg| matches!(msg, VizMsg::RegisterFrameSinkId(id, _) if id == sink))
        );
        tabs.destroy(&mut hosts, contents);
        assert!(
            viz_rx
                .try_iter()
                .any(|msg| matches!(msg, VizMsg::InvalidateFrameSinkId(id) if id == sink))
        );
    }
}
