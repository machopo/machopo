//! Windowed mode: winit on the UI thread, Viz presenting through wgpu in the
//! GPU process, or on its own thread here. This file only translates winit's events for the
//! [`BrowserView`](shell::browser_view::BrowserView) and applies what it
//! asks of the window (cursor, title, IME); the rest of the browser is a
//! [`BrowserWindow`].
//!
//! With `--remote-debugging-pipe` (and no `--headless`), what started machopo
//! drives the window through the pipe (`shell::devtools_pipe_handler`:
//! machopodriver, or the scenario tests' runner), through the window's
//! `AutomationSession`, whose input goes in as winit's events would. The
//! platform's own input is ignored meanwhile, as `interactive_ui_tests` own
//! the window they drive. With
//! `--remote-debugging-port` the session has the server's clients too
//! (`shell::devtools_http_handler`), in a window a person may be using.

use std::sync::Arc;
use std::time::Instant;

use base::numerics::f32_from_f64;
use browser::{ContentsEvent, NetworkContextParams};
use crossbeam_channel::unbounded;
use gfx::{PointF, RectF, Size};
use protocol::TabId;
use protocol::automation::{Message, WindowState};
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
use protocol::gpu_channel::GpuOutput;
use protocol::input::{MouseButton, ScrollDelta, WheelPhase};
use protocol::renderer::CursorType;
use protocol::viz::{BeginFrameArgs, DisplayMsg, VizMsg};
use shell::automation_session::{AutomationSession, ClientEvent, Input, Reply};
use shell::browser_view::{Command, UiFrameSinkEvent};
#[cfg(target_os = "macos")]
use shell::browser_window::FullscreenToggleWatch;
use shell::browser_window::{
    self, BrowserWindow, FullscreenLatch, FullscreenSyncAction, RedrawGate,
};
use shell::chrome::UiLayout;
use shell::devtools_http_handler::{self, DevToolsHttpHandler};
use shell::devtools_pipe_handler::{self, Pipe, Read};
use shell::keyboard::KeyInput;
use shell::mouse::{ClickCounter, double_click_interval};
use shell::omnibox::Clipboard;
use shell::theme::{BrowserTheme, ColorMode};
use shell::windowless::MemoryClipboard;
use viz_platform::PlatformPresenter;
#[cfg(not(target_os = "linux"))]
use viz_platform::SurfacePresenter;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{
    DeviceId, ElementState, Ime, MouseButton as WinitButton, MouseScrollDelta, TouchPhase,
    WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::ModifiersState;
use winit::window::{CursorIcon, Fullscreen, Theme, Window, WindowId, WindowLevel};

/// Events posted to the UI thread from other threads.
#[derive(Debug)]
enum ShellEvent {
    /// From a renderer process, or a tab's navigation. Boxed: a navigation's
    /// response is much bigger than the other events.
    FromContents(Option<TabId>, Box<ContentsEvent>),
    /// Viz issued a `BeginFrame` for `BROWSER_FRAME_SINK`: flush coalesced
    /// interactive window/sidebar resizes, tick resize backpressure and move
    /// the UI's animations on.
    UiBeginFrame(BeginFrameArgs),
    /// The system's setting, read when the window opened or got the focus,
    /// says what of the UI is animated.
    AnimationMode(ui::AnimationMode),
    /// The toolbar's shared images are gone (Viz took a new GPU device, or
    /// had no memory for one of them): its tiles go on again.
    ContextLost,
    /// Viz asks for a new surface for the window (only the thread that
    /// made the window can make one). Not on Linux, whose window Viz draws
    /// on a subsurface of the window's.
    #[cfg(not(target_os = "linux"))]
    MakeSurface(crossbeam_channel::Sender<Result<wgpu::Surface<'static>, String>>),
    /// From the pipe's reader.
    Automation(Read),
    /// The pipe's input has ended.
    AutomationDone,
    /// From the remote debugging server's thread.
    DevTools(ClientEvent),
    /// SIGTERM, SIGINT or SIGHUP: machopo ends as when the window closes.
    Signal,
}

/// The window's half of a run that drives it (`machopo
/// --remote-debugging-pipe`, no `--headless`).
struct Automating {
    /// The pipe's ends, until the window is up and the pipe starts.
    pipe: Option<Pipe>,
    /// The pipe's writer, to wait for once the session has gone.
    writer: Option<std::thread::JoinHandle<()>>,
    /// Set while the window gives itself the driver's input, which goes
    /// through; the platform's doesn't.
    injecting: bool,
    /// The pipe's input has ended, or `Browser.close` was answered.
    done: bool,
}

/// Has the window hear from the system what of its UI to animate.
fn read_animation_mode(proxy: &EventLoopProxy<ShellEvent>) {
    let proxy = proxy.clone();
    shell::animation_settings::read(move |mode| {
        // Gone, there is no window to tell.
        let _ = proxy.send_event(ShellEvent::AnimationMode(mode));
    });
}

/// The platform's input, which the window ignores while the pipe drives
/// it.
fn is_input(event: &WindowEvent) -> bool {
    matches!(
        event,
        WindowEvent::CursorMoved { .. }
            | WindowEvent::CursorEntered { .. }
            | WindowEvent::CursorLeft { .. }
            | WindowEvent::MouseInput { .. }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::KeyboardInput { .. }
            | WindowEvent::ModifiersChanged(_)
            | WindowEvent::Ime(_)
            | WindowEvent::Touch(_)
    )
}

/// The OS clipboard through `arboard`; without one (no display server),
/// copying and pasting do nothing.
struct SystemClipboard(Option<arboard::Clipboard>);

impl Clipboard for SystemClipboard {
    fn read(&mut self) -> Option<String> {
        self.0.as_mut()?.get_text().ok()
    }

    fn write(&mut self, text: &str) -> bool {
        let Some(clipboard) = &mut self.0 else {
            return false;
        };
        let written = clipboard.set_text(text);
        if let Err(err) = &written {
            tracing::warn!(%err, "couldn't copy to the clipboard");
        }
        written.is_ok()
    }

    #[cfg(windows)]
    fn change_count(&mut self) -> Option<u64> {
        clipboard_win::raw::seq_num().map(|count| u64::from(count.get()))
    }

    #[cfg(target_os = "macos")]
    fn change_count(&mut self) -> Option<u64> {
        let count = objc2_app_kit::NSPasteboard::generalPasteboard().changeCount();
        u64::try_from(count).ok()
    }

    #[cfg(target_os = "macos")]
    fn denies_reading(&mut self) -> bool {
        // Older ones let every program read.
        objc2::available!(macos = 15.4)
            && objc2_app_kit::NSPasteboard::generalPasteboard().accessBehavior()
                == objc2_app_kit::NSPasteboardAccessBehavior::AlwaysDeny
    }
}

/// `window`'s `NSWindow`, whose address is `winit`'s id of it.
#[cfg(target_os = "macos")]
fn ns_window(window: &Window) -> Option<objc2::rc::Retained<objc2_app_kit::NSWindow>> {
    let id = u64::from(window.id());
    let main_thread = objc2::MainThreadMarker::new()?;
    objc2_app_kit::NSApplication::sharedApplication(main_thread)
        .windows()
        .iter()
        .find(|window| u64::try_from(objc2::rc::Retained::as_ptr(window).addr()) == Ok(id))
}

/// State that exists once the window does.
struct Running {
    window: Arc<Window>,
    browser: BrowserWindow,
    /// What was last applied to the window.
    cursor: CursorType,
    title: String,
    ime: Option<RectF>,
    /// The click count of the mouse's presses, and where the pointer is
    /// (logical px), which it goes by.
    clicks: ClickCounter,
    pointer: PointF,
    /// `--scale`: the device scale factor in place of the screen's.
    forced_scale: Option<f64>,
    /// Gates OS `RedrawRequested` / `Occluded` events -> `ForceRedraw`.
    redraw_gate: RedrawGate,
    /// Two-phase confirmation latch for OS borderless fullscreen transitions
    /// and external OS-initiated fullscreen exits.
    fullscreen_latch: FullscreenLatch,
    #[cfg(target_os = "macos")]
    fullscreen_toggle_watch: FullscreenToggleWatch,
    /// Last monitor handle and logical scale used to compute `ScreenInfo`, so
    /// dragging within a single monitor avoids re-enumerating video modes.
    last_monitor: Option<(winit::monitor::MonitorHandle, u64)>,
    /// Where a Wayland window's presenter hears how big the window is now
    /// (Viz's in this process, or a GPU process's buffers' host).
    #[cfg(target_os = "linux")]
    window_extent: viz_platform::linux::WaylandWindowExtent,
    /// What shows the buffers a GPU process draws the Wayland window
    /// into, when Viz is one: its backdrop is the window's.
    #[cfg(target_os = "linux")]
    dmabuf_host: Option<viz_platform::linux::DmabufHost>,
    /// Where the window shows the layer a GPU process draws into, when
    /// Viz is one.
    #[cfg(target_os = "macos")]
    remote_layer: Option<viz_platform::macos::RemoteLayerHost>,
    /// Where the window shows the surfaces Viz draws into; none where Viz
    /// draws on the window itself.
    #[cfg(windows)]
    surface_host: Option<viz_platform::windows::SurfaceHost>,
}

impl Running {
    /// Shows what Viz draws in the window, as Viz last said: where a GPU
    /// process draws it (Chromium's
    /// `AcceleratedWidgetMac::UpdateCALayerTree`); or, once Viz is threads
    /// of this process in place of one that can't run, nothing of the GPU
    /// process's, as they draw into the window themselves.
    #[cfg(target_os = "macos")]
    fn show_viz(&mut self) {
        if !self.browser.viz().is_process() {
            self.remote_layer = None;
            return;
        }
        if let (Some(remote_layer), Some(context)) =
            (&mut self.remote_layer, self.browser.ca_layer_params())
        {
            remote_layer.show(context.0);
        }
    }

    /// The device scale factor: `--scale`'s, or the screen's.
    fn scale(&self) -> f64 {
        self.forced_scale
            .unwrap_or_else(|| self.window.scale_factor())
    }

    /// Tells a Wayland window's presenter the window is `size` now, as soon
    /// as the window is: it clips the frames drawn for a bigger one to that
    /// until the browser's frame for the new size comes. The scale is the
    /// one the compositor shows the window at, whatever `--scale` says.
    fn window_is_now(&self, size: PhysicalSize<u32>) {
        #[cfg(target_os = "linux")]
        self.window_extent
            .set(size_of(size), self.window.scale_factor());
        #[cfg(not(target_os = "linux"))]
        let _ = size;
    }

    /// Pushes updated monitor metrics to the view when the window moves to a
    /// different monitor or its effective scale changes.
    fn sync_screen_info(&mut self) {
        let Some(monitor) = self.window.current_monitor() else {
            self.last_monitor = None;
            return;
        };
        let scale = self.forced_scale.unwrap_or_else(|| monitor.scale_factor());
        if !scale.is_finite() || scale <= 0.0 {
            return;
        }
        let key = (monitor.clone(), scale.to_bits());
        if self.last_monitor.as_ref() == Some(&key) {
            return;
        }
        self.last_monitor = Some(key);
        let pos = monitor.position().to_logical::<f32>(scale);
        let size = monitor.size().to_logical::<f32>(scale);
        let color_depth = monitor
            .video_modes()
            .next()
            .map(|mode| protocol::renderer::normalize_screen_color_depth(mode.bit_depth()))
            .unwrap_or(protocol::renderer::DEFAULT_SCREEN_COLOR_DEPTH);
        self.browser.view_mut().set_screen_info(Some(
            protocol::renderer::ScreenInfo {
                rect: RectF::new(pos.x, pos.y, size.width, size.height),
                color_depth,
            }
            .sanitized(),
        ));
    }

    /// Synchronizes winit borderless fullscreen with [`BrowserView`] and
    /// propagates external OS-initiated fullscreen exits back into the view.
    fn sync_fullscreen(&mut self) {
        let wants = self.browser.view().wants_window_fullscreen();
        let is_os = self.window.fullscreen().is_some();
        let action = self.fullscreen_latch.sync(wants, is_os);
        #[cfg(target_os = "macos")]
        if matches!(
            action,
            FullscreenSyncAction::Enter | FullscreenSyncAction::Exit
        ) {
            self.fullscreen_toggle_watch.on_asked(wants, Instant::now());
        }
        match action {
            FullscreenSyncAction::None => {}
            FullscreenSyncAction::Enter => {
                self.window
                    .set_fullscreen(Some(Fullscreen::Borderless(None)));
                self.fullscreen_latch
                    .on_enter_requested(self.window.fullscreen().is_some());
            }
            FullscreenSyncAction::Exit => {
                self.window.set_fullscreen(None);
            }
            FullscreenSyncAction::OsExited => {
                self.browser.view_mut().on_os_exited_fullscreen();
            }
        }
    }

    /// Asks macOS again for the fullscreen transition it ignored, if it did.
    /// Only from the event loop itself: the window's events may come from
    /// inside its delegate, where macOS ignores it.
    #[cfg(target_os = "macos")]
    fn toggle_ignored_fullscreen(&mut self) {
        let now = Instant::now();
        if self.fullscreen_toggle_watch.next_check(now).is_none() {
            return;
        }
        let Some(window) = ns_window(&self.window) else {
            return;
        };
        let window_says = || {
            window
                .styleMask()
                .contains(objc2_app_kit::NSWindowStyleMask::FullScreen)
        };
        let winit_says = self.window.fullscreen().is_some();
        if self
            .fullscreen_toggle_watch
            .is_ignored(winit_says, window_says, now)
        {
            tracing::info!(
                fullscreen = winit_says,
                "macOS ignored a fullscreen transition"
            );
            window.toggleFullScreen(None);
        }
    }

    /// Brings the window's fullscreen state, cursor, title and IME in line
    /// with the view.
    fn apply(&mut self) {
        self.sync_fullscreen();
        let view = self.browser.view_mut();
        let (cursor, title, ime) = (view.cursor(), view.title(), view.ime_area());
        if cursor != self.cursor {
            // `none` hides the pointer; any other shows it again.
            match cursor_icon(cursor) {
                Some(icon) => {
                    if self.cursor == CursorType::None {
                        self.window.set_cursor_visible(true);
                    }
                    self.window.set_cursor(icon);
                }
                None => self.window.set_cursor_visible(false),
            }
            self.cursor = cursor;
        }
        if title != self.title {
            self.window.set_title(&title);
            self.title = title;
        }
        if ime != self.ime {
            match ime {
                Some(area) => {
                    if self.ime.is_none() {
                        self.window.set_ime_allowed(true);
                    }
                    let scale = self.scale();
                    self.window.set_ime_cursor_area(
                        LogicalPosition::new(area.x, area.y).to_physical::<f64>(scale),
                        LogicalSize::new(area.width, area.height).to_physical::<f64>(scale),
                    );
                }
                None => self.window.set_ime_allowed(false),
            }
            self.ime = ime;
        }
    }

    fn shutdown(&mut self) {
        self.browser.shutdown();
        // Nothing draws into the window any more: its tree goes while the
        // window is alive (it has already where a GPU process drew it, as
        // Viz ended).
        #[cfg(windows)]
        if let Some(host) = self.surface_host.take() {
            host.close();
        }
    }
}

struct App {
    initial_url: String,
    /// How the UI is laid out at first (`--ui-layout`).
    ui_layout: UiLayout,
    /// Light or dark (`--ui-theme`); `None`: as the system is, and as it
    /// changes.
    ui_theme: Option<ColorMode>,
    application_locale: l10n::Locale,
    accept_languages: l10n::AcceptLanguages,
    test_fonts: bool,
    num_raster_threads: Option<usize>,
    num_style_threads: Option<usize>,
    num_image_decode_threads: Option<usize>,
    process_per_tab: bool,
    /// The window's profile (`--user-data-dir`, or the user's own).
    profile: browser::Profile,
    /// What the window's sound comes out of.
    audio: browser::AudioService,
    autoplay_without_gesture: bool,
    /// Network service settings (cookie encryption, blocked loopback ports,
    /// and `--remote-debugging-pipe`'s host rules and trust anchors when present).
    network: NetworkContextParams,
    proxy: EventLoopProxy<ShellEvent>,
    running: Option<Running>,
    error: Option<String>,
    automating: Option<Automating>,
    /// `--remote-debugging-port`'s settings.
    remote_debugging: Option<devtools_http_handler::Options>,
    /// Once the window is up, if something drives it or it serves remote
    /// debugging.
    session: Option<AutomationSession>,
    /// The remote debugging server, while the window is up.
    devtools: Option<DevToolsHttpHandler>,
    /// Answered once the window has the size asked for.
    resized: Option<Reply>,
    /// `--scale`: the device scale factor in place of the screen's.
    forced_scale: Option<f64>,
    /// The size what drives the window last asked for, and when: kept
    /// against a compositor's overriding it (`ASKED_SIZE_KEPT`).
    asked_size: Option<(PhysicalSize<u32>, std::time::Instant)>,
    /// `--gpu-process`, or the platform's default: what Viz's process is
    /// started from, and whether it falls back.
    #[cfg_attr(
        not(any(windows, target_os = "macos", target_os = "linux")),
        expect(
            dead_code,
            reason = "this platform's window doesn't show what a GPU process draws: `main` starts \
                      none for a window, and this is always `None`"
        )
    )]
    gpu_process: Option<shell::GpuProcess>,
}

/// How long after what drives the window asks for a size another size
/// from the system is taken for its overriding it: a Wayland compositor
/// configures a new window to the size it was made with, after a size asked
/// for before that (a scenario's `window size=`), and the window asks
/// again, once. The system's own resizes come later than this.
const ASKED_SIZE_KEPT: std::time::Duration = std::time::Duration::from_secs(1);

/// winit's icon for `cursor` (they are CSS's keywords), `None` to hide
/// the pointer (`ui::mojom::CursorType` to the platform's cursor, as
/// `ui::Cursor` does).
fn cursor_icon(cursor: CursorType) -> Option<CursorIcon> {
    use CursorType as C;
    Some(match cursor {
        C::Pointer => CursorIcon::Default,
        C::Cross => CursorIcon::Crosshair,
        C::Hand => CursorIcon::Pointer,
        C::IBeam => CursorIcon::Text,
        C::Wait => CursorIcon::Wait,
        C::Help => CursorIcon::Help,
        C::EastResize => CursorIcon::EResize,
        C::NorthResize => CursorIcon::NResize,
        C::NorthEastResize => CursorIcon::NeResize,
        C::NorthWestResize => CursorIcon::NwResize,
        C::SouthResize => CursorIcon::SResize,
        C::SouthEastResize => CursorIcon::SeResize,
        C::SouthWestResize => CursorIcon::SwResize,
        C::WestResize => CursorIcon::WResize,
        C::NorthSouthResize => CursorIcon::NsResize,
        C::EastWestResize => CursorIcon::EwResize,
        C::NorthEastSouthWestResize => CursorIcon::NeswResize,
        C::NorthWestSouthEastResize => CursorIcon::NwseResize,
        C::ColumnResize => CursorIcon::ColResize,
        C::RowResize => CursorIcon::RowResize,
        C::Move => CursorIcon::Move,
        C::VerticalText => CursorIcon::VerticalText,
        C::Cell => CursorIcon::Cell,
        C::ContextMenu => CursorIcon::ContextMenu,
        C::Alias => CursorIcon::Alias,
        C::Progress => CursorIcon::Progress,
        C::NoDrop => CursorIcon::NoDrop,
        C::Copy => CursorIcon::Copy,
        C::None => return None,
        C::NotAllowed => CursorIcon::NotAllowed,
        C::ZoomIn => CursorIcon::ZoomIn,
        C::ZoomOut => CursorIcon::ZoomOut,
        C::Grab => CursorIcon::Grab,
        C::Grabbing => CursorIcon::Grabbing,
    })
}

fn size_of(p: PhysicalSize<u32>) -> Size {
    Size::new(p.width, p.height)
}

#[cfg(windows)]
fn use_windows_dcomp(override_kind: Option<wgpu::Dx12SwapchainKind>) -> bool {
    override_kind != Some(wgpu::Dx12SwapchainKind::DxgiFromHwnd)
}

/// Why a window can't show what a GPU process draws on Windows, if it can't:
/// it has no DirectComposition tree, as `override_kind` says or as
/// `dcomp.dll` lacks what one needs.
#[cfg(windows)]
pub fn composition_lacks(override_kind: Option<wgpu::Dx12SwapchainKind>) -> Result<(), String> {
    if !use_windows_dcomp(override_kind) {
        return Err("WGPU_DX12_PRESENTATION_SYSTEM draws on the window itself".to_owned());
    }
    viz_platform::windows::composition_surfaces_supported()
}

impl App {
    fn start(&mut self, event_loop: &ActiveEventLoop) -> Result<Running, String> {
        // In the screen's logical px, with `--scale` too: a window as big
        // in the forced scale's px may not fit the screen (at 2 on a
        // laptop's), and the compositor would maximize it, keeping it so
        // whatever size it is asked for after.
        let mut attrs = Window::default_attributes()
            .with_title("machopo")
            .with_inner_size(LogicalSize::new(1024.0, 768.0));
        // The executable's icon (`build.rs`), which Windows gives a window
        // only if it asks: small in the title bar, large on the taskbar.
        #[cfg(windows)]
        {
            use winit::platform::windows::{IconExtWindows as _, WindowAttributesExtWindows as _};
            let icon = winit::window::Icon::from_resource(1, None).ok();
            attrs = attrs.with_window_icon(icon.clone()).with_taskbar_icon(icon);
        }
        // What a Wayland desktop finds the window's icon by: the name of
        // `resources/linux/machopo.desktop`.
        #[cfg(target_os = "linux")]
        {
            use winit::platform::wayland::WindowAttributesExtWayland as _;
            attrs = attrs.with_name("machopo", "machopo");
        }
        // On Windows, Viz presents through a DirectComposition visual tree
        // (unless `WGPU_DX12_PRESENTATION_SYSTEM=hwnd` is set for capture
        // tools such as RenderDoc). Disabling the GDI redirection bitmap
        // (`WS_EX_NOREDIRECTIONBITMAP`) avoids a redundant surface and prevents
        // GDI white/black flashes on newly uncovered edges during resize.
        #[cfg(windows)]
        let want_dcomp = use_windows_dcomp(wgpu::Dx12SwapchainKind::from_env());
        #[cfg(windows)]
        if want_dcomp {
            use winit::platform::windows::WindowAttributesExtWindows as _;
            attrs = attrs.with_no_redirection_bitmap(true);
        }
        let network = self.network.clone();
        let automation = self.automating.is_some();
        if automation {
            // Nothing covers it: a window hidden has no frames to read back.
            attrs = attrs.with_window_level(WindowLevel::AlwaysOnTop);
        } else if let Some(mode) = self.ui_theme {
            // The title bar too, where the system draws it.
            attrs = attrs.with_theme(Some(match mode {
                ColorMode::Light => Theme::Light,
                ColorMode::Dark => Theme::Dark,
            }));
        }
        // Driven through the pipe, the caret doesn't blink, so each frame
        // comes out the same; a person's blinks as the system's does.
        let caret_blink_interval = if automation {
            None
        } else {
            shell::system_colors::caret_blink_interval_for_window(self.test_fonts, false)
        };
        let window = Arc::new(
            event_loop
                .create_window(attrs)
                .map_err(|e| format!("create_window: {e}"))?,
        );
        let size = size_of(window.inner_size());
        let scale = f32_from_f64(self.forced_scale.unwrap_or_else(|| window.scale_factor()));
        let initial_mode = if automation {
            ColorMode::Light
        } else {
            self.ui_theme
                .unwrap_or_else(|| window.theme().map_or(ColorMode::Light, color_mode))
        };
        let initial_backdrop = BrowserTheme::window_backdrop_color(initial_mode);

        // The presenter and surfaces are created here on the UI thread (they
        // borrow the window handle) and then moved to `CrGpuMain`, which
        // creates the device and does all drawing.
        let display = event_loop.owned_display_handle();
        #[cfg(not(any(windows, target_os = "linux")))]
        let instance = window_instance(display);

        #[cfg(windows)]
        let (vsync, is_hardware_vsync) = viz_platform::windows::create_windows_vsync_source();
        #[cfg(target_os = "macos")]
        let (vsync, is_hardware_vsync) = match viz_platform::NativeWindowHandles::from_host(
            window.as_ref(),
        ) {
            Ok(handles) => viz_platform::macos::create_macos_vsync_source(handles),
            Err(err) => {
                tracing::warn!(
                    %err,
                    "AppKit window handles unavailable for VSync; falling back to 60 Hz software timer"
                );
                (
                    Box::new(viz_platform::SoftwareVSyncSource::default_60hz())
                        as Box<dyn viz_platform::VSyncSource>,
                    false,
                )
            }
        };
        // A Wayland window shows what Viz draws on a subsurface of the
        // window's, ticked by the compositor's frame callbacks (machopo
        // opens no window where the session lacks what that needs): what
        // Viz draws in this process, or the buffers a GPU process draws
        // into, the ticks going to it from here.
        #[cfg(target_os = "linux")]
        let (gpu, window_extent, dmabuf_host) = match self.gpu_process.clone() {
            Some(shell::GpuProcess {
                executable,
                falls_back,
            }) => {
                let shown = gpu_process_window(
                    &window,
                    display,
                    executable,
                    falls_back,
                    size,
                    initial_backdrop,
                    automation,
                )?;
                (shown.launcher, shown.extent, Some(shown.host))
            }
            None => {
                let extent =
                    viz_platform::linux::WaylandWindowExtent::new(size, window.scale_factor());
                let wayland = viz_platform::NativeWindowHandles::from_host(window.as_ref())
                    .map_err(|e| format!("NativeWindowHandles: {e}"))
                    .and_then(|handles| {
                        viz_platform::linux::create_wayland_window(
                            handles,
                            &window_instance(display),
                            size,
                            extent.clone(),
                            scale,
                            initial_backdrop,
                            automation,
                        )
                    })
                    .map_err(|e| format!("the window's content subsurface: {e}"))?;
                let gpu = in_process_gpu(Box::new(wayland.presenter), Box::new(wayland.vsync));
                (gpu, extent, None)
            }
        };
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        let (vsync, is_hardware_vsync): (Box<dyn viz_platform::VSyncSource>, bool) = (
            Box::new(viz_platform::SoftwareVSyncSource::default_60hz()),
            false,
        );

        #[cfg(not(target_os = "linux"))]
        let make_fallback_presenter = |window: &Arc<Window>,
                                       instance: &wgpu::Instance,
                                       proxy: EventLoopProxy<ShellEvent>|
         -> Result<Box<dyn PlatformPresenter>, String> {
            surface_presenter(window, instance, proxy, size, scale, automation)
        };

        // The window's DirectComposition tree stays here, showing composition
        // surfaces Viz draws into by their handles, wherever it runs; the
        // display's ticks go to it from here. Drawn in a GPU process, this
        // process makes no wgpu instance, which would load the GPU's drivers.
        #[cfg(windows)]
        let shown_by_a_gpu_process = match self.gpu_process.clone() {
            Some(gpu_process) => match window_surface_host(&window) {
                Ok(host) => Some((gpu_process, host)),
                // Threads can draw on the window itself.
                Err(e) if gpu_process.falls_back => {
                    tracing::warn!(
                        "the window can't show what a GPU process draws ({e}); Viz runs in the \
                         browser's process, without the GPU process's sandbox"
                    );
                    None
                }
                Err(e) => {
                    return Err(format!("show the GPU process's drawing in the window: {e}"));
                }
            },
            None => None,
        };
        #[cfg(windows)]
        let (gpu, surface_host) = match shown_by_a_gpu_process {
            Some((
                shell::GpuProcess {
                    executable,
                    falls_back,
                },
                host,
            )) => {
                let output = GpuOutput::Window {
                    size,
                    scale: f32_from_f64(window.scale_factor()),
                    background: initial_backdrop,
                    readback: automation,
                    dmabuf: None,
                };
                let presentation: Arc<dyn browser::GpuPresentation> =
                    Arc::new(SurfacePresentation(host.clone()));
                let fall_back = falls_back.then(|| window_fall_back(host.clone(), display));
                let gpu = shell::gpu_process_launcher(
                    executable,
                    output,
                    Some(vsync),
                    fall_back,
                    Some(presentation),
                );
                (gpu, Some(host))
            }
            None => {
                let instance = window_instance(display);
                let shown = if want_dcomp {
                    window_surface_host(&window)
                        .and_then(|host| {
                            let (_, surfaces) = host.connect()?;
                            let presenter = viz_platform::windows::WindowsDCompPresenter::new(
                                surfaces,
                                &instance,
                                size,
                                scale,
                                initial_backdrop,
                                automation,
                                is_hardware_vsync,
                                None,
                            )?;
                            Ok((presenter, host))
                        })
                        .map_err(|err| {
                            tracing::warn!(
                                %err,
                                "DirectComposition presenter unavailable; falling back to HWND surface"
                            );
                        })
                        .ok()
                } else {
                    None
                };
                match shown {
                    Some((presenter, host)) => {
                        (in_process_gpu(Box::new(presenter), vsync), Some(host))
                    }
                    None => {
                        let presenter =
                            make_fallback_presenter(&window, &instance, self.proxy.clone())?;
                        (in_process_gpu(presenter, vsync), None)
                    }
                }
            }
        };
        // Drawn in a GPU process, the window shows the layer it draws into,
        // and the display link stays here, with the window's view: its
        // ticks go to the GPU process. Without one (a timer in its place),
        // the GPU process ticks itself.
        #[cfg(target_os = "macos")]
        let (gpu, remote_layer) = match self.gpu_process.clone() {
            Some(shell::GpuProcess {
                executable,
                falls_back,
            }) => {
                let remote_layer = viz_platform::NativeWindowHandles::from_host(window.as_ref())
                    .map_err(|e| format!("NativeWindowHandles: {e}"))
                    .and_then(|handles| {
                        viz_platform::macos::RemoteLayerHost::new(handles, initial_backdrop)
                    })
                    .map_err(|e| format!("show the GPU process's drawing in the window: {e}"))?;
                let output = GpuOutput::Window {
                    size,
                    scale: f32_from_f64(window.scale_factor()),
                    background: initial_backdrop,
                    readback: automation,
                    dmabuf: None,
                };
                let fall_back =
                    falls_back.then(|| window_fall_back(window.clone(), self.proxy.clone()));
                (
                    shell::gpu_process_launcher(executable, output, Some(vsync), fall_back, None),
                    Some(remote_layer),
                )
            }
            None => {
                let presenter: Box<dyn PlatformPresenter> =
                    match viz_platform::NativeWindowHandles::from_host(window.as_ref())
                        .map_err(|e| format!("NativeWindowHandles: {e}"))
                        .and_then(|handles| {
                            viz_platform::macos::create_ca_presenter(
                                handles,
                                &instance,
                                size,
                                scale,
                                initial_backdrop,
                                automation,
                                is_hardware_vsync,
                            )
                        }) {
                        Ok(ca) => Box::new(ca),
                        Err(err) => {
                            tracing::warn!(
                                %err,
                                "Core Animation presenter unavailable; falling back to default wgpu surface"
                            );
                            make_fallback_presenter(&window, &instance, self.proxy.clone())?
                        }
                    };
                (in_process_gpu(presenter, vsync), None)
            }
        };
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        let presenter: Box<dyn PlatformPresenter> = {
            let _ = (initial_backdrop, is_hardware_vsync);
            make_fallback_presenter(&window, &instance, self.proxy.clone())?
        };
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        let gpu = in_process_gpu(presenter, vsync);

        let proxy = self.proxy.clone();
        let ui_frame_sink = self.proxy.clone();
        let clipboard: Box<dyn Clipboard> = if automation {
            Box::new(MemoryClipboard::default())
        } else {
            Box::new(SystemClipboard(
                arboard::Clipboard::new()
                    .map_err(|err| tracing::warn!(%err, "no clipboard"))
                    .ok(),
            ))
        };
        let mut browser = BrowserWindow::start(
            browser_window::Options {
                test_fonts: self.test_fonts,
                automation,
                accept_languages: self.accept_languages,
                network,
                num_raster_threads: self.num_raster_threads,
                num_style_threads: self.num_style_threads,
                num_image_decode_threads: self.num_image_decode_threads,
                process_per_tab: self.process_per_tab,
                renderer_executable: None,
                wait_for_all_pipeline_stages_before_draw: false,
                caret_blink_interval,
                hide_scrollbars: false,
                autoplay_without_gesture: self.autoplay_without_gesture,
                profile: self.profile.clone(),
                audio: self.audio.clone(),
                // Where it opens (Chromium's `initial_screen_size`): moved
                // to another, its renderers keep what they were given.
                screen: window
                    .current_monitor()
                    .map(|monitor| size_of(monitor.size())),
            },
            size,
            scale,
            gpu,
            clipboard,
            Box::new(move |tab, msg| {
                let _ = proxy.send_event(ShellEvent::FromContents(tab, Box::new(msg)));
            }),
            Box::new(move |event| {
                let _ = ui_frame_sink.send_event(match event {
                    UiFrameSinkEvent::BeginFrame(args) => ShellEvent::UiBeginFrame(args),
                    UiFrameSinkEvent::ContextLost => ShellEvent::ContextLost,
                });
            }),
        )?;
        // A layer Viz draws into elsewhere is the window's size in points,
        // whatever `--scale` lays the UI out at.
        browser.set_output_scale(f32_from_f64(window.scale_factor()));
        browser
            .view_mut()
            .set_application_locale(&self.application_locale);
        // Through the pipe the tab starts with a document, as Chrome's
        // does, and the pipe navigates.
        if automation {
            devtools_pipe_handler::start_blank(&mut browser);
        } else {
            browser.view_mut().set_show_fullscreen_bubble(true);
            browser.view_mut().set_ui_layout(self.ui_layout);
            // Driven through the pipe the UI stays light, whatever the
            // system: the screenshots don't change with the machine.
            browser.view_mut().set_color_mode(initial_mode);
            browser.view_mut().navigate(&self.initial_url);
            read_animation_mode(&self.proxy);
        }
        let mut running = Running {
            window,
            browser,
            cursor: CursorType::Pointer,
            title: String::new(),
            ime: None,
            clicks: ClickCounter::new(double_click_interval()),
            pointer: PointF::new(0.0, 0.0),
            forced_scale: self.forced_scale,
            redraw_gate: RedrawGate::default(),
            fullscreen_latch: FullscreenLatch::default(),
            #[cfg(target_os = "macos")]
            fullscreen_toggle_watch: FullscreenToggleWatch::default(),
            last_monitor: None,
            #[cfg(target_os = "linux")]
            window_extent,
            #[cfg(target_os = "linux")]
            dmabuf_host,
            #[cfg(target_os = "macos")]
            remote_layer,
            #[cfg(windows)]
            surface_host,
        };
        // No GPU process started, and Viz fell back: it draws into the
        // window itself.
        #[cfg(target_os = "macos")]
        running.show_viz();
        running.sync_screen_info();
        running.apply();
        Ok(running)
    }

    /// Starts what drives the window, now that it is up: the session, and
    /// the pipe's reader and writer.
    fn start_automation(&mut self) {
        let (Some(running), Some(automating)) = (&self.running, &mut self.automating) else {
            return;
        };
        let Some(Pipe { input, output }) = automating.pipe.take() else {
            return;
        };
        let (outbox, messages) = unbounded::<Message>();
        self.session = Some(AutomationSession::new(&running.browser, outbox).in_platform_window());
        let proxy = self.proxy.clone();
        let send = move |read| proxy.send_event(ShellEvent::Automation(read)).is_ok();
        let done = self.proxy.clone();
        let spawned = devtools_pipe_handler::spawn_writer(output, messages)
            .and_then(|writer| {
                automating.writer = Some(writer);
                devtools_pipe_handler::spawn_reader(input, send, move || {
                    let _ = done.send_event(ShellEvent::AutomationDone);
                })
            })
            .map(drop);
        if let Err(e) = spawned {
            self.error = Some(format!("start what drives the window: {e}"));
        }
    }

    /// Starts the remote debugging server, now that the window is up, with
    /// a session of its own if nothing drives the window.
    fn start_remote_debugging(&mut self) -> Result<(), String> {
        let (Some(running), Some(options)) = (&self.running, &self.remote_debugging) else {
            return Ok(());
        };
        if self.session.is_none() {
            self.session = Some(
                AutomationSession::for_remote_debugging(&running.browser).in_platform_window(),
            );
        }
        let proxy = self.proxy.clone();
        let server = DevToolsHttpHandler::start(options, move |event| {
            proxy.send_event(ShellEvent::DevTools(event)).is_ok()
        })
        .map_err(|e| format!("--remote-debugging-port: {e}"))?;
        running.browser.block_loopback_port(server.port());
        self.devtools = Some(server);
        Ok(())
    }

    /// Gives the window `input` as winit would: the pointer's moves,
    /// buttons and wheel as its events; keys straight to the view (winit's
    /// key events can't be made outside it). `done` is answered once the
    /// window has it.
    fn inject(&mut self, event_loop: &ActiveEventLoop, input: Input, done: Reply) {
        let Some(running) = &mut self.running else {
            return;
        };
        let scale = running.scale();
        let device_id = DeviceId::dummy();
        let pointer = |at: gfx::PointF| WindowEvent::CursorMoved {
            device_id,
            position: LogicalPosition::new(at.x, at.y).to_physical::<f64>(scale),
        };
        let events = match input {
            Input::Move(at) => vec![pointer(at)],
            Input::Click(at) | Input::DoubleClick(at) => {
                // A `click` is the first of its series, however soon after
                // the last; a double click's two come at once.
                running.clicks.reset();
                let clicks = if matches!(input, Input::Click(_)) {
                    1
                } else {
                    2
                };
                let mut events = vec![pointer(at)];
                for _ in 0..clicks {
                    for state in [ElementState::Pressed, ElementState::Released] {
                        events.push(WindowEvent::MouseInput {
                            device_id,
                            state,
                            button: WinitButton::Left,
                        });
                    }
                }
                events
            }
            Input::Wheel { at, delta } => {
                // The other way from `window_event`: winit's deltas move the
                // content.
                let delta = match delta {
                    ScrollDelta::Pixels { x, y } => MouseScrollDelta::PixelDelta(
                        PhysicalPosition::new(-x as f64 * scale, -y as f64 * scale),
                    ),
                    ScrollDelta::Lines { x, y } => MouseScrollDelta::LineDelta(-x, -y),
                };
                vec![
                    pointer(at),
                    WindowEvent::MouseWheel {
                        device_id,
                        delta,
                        phase: TouchPhase::Moved,
                    },
                ]
            }
            Input::Key {
                key,
                modifiers,
                text,
            } => {
                let view = running.browser.view_mut();
                view.set_modifiers(modifiers);
                let press = KeyInput::press(key, text);
                view.key(&press);
                view.key(&press.release());
                view.set_modifiers(ModifiersState::empty());
                running.apply();
                done.done();
                return;
            }
            Input::SetBounds {
                window_state,
                origin,
                width,
                height,
            } => {
                match window_state {
                    Some(WindowState::Fullscreen) => {
                        let was_fs = running.window.fullscreen().is_some();
                        let before = running.window.inner_size();
                        let monitor_size = running.window.current_monitor().map(|m| m.size());
                        self.asked_size = None;
                        running.browser.view_mut().set_browser_fullscreen(true);
                        running.apply();
                        if was_fs {
                            done.done();
                        } else {
                            let after = running.window.inner_size();
                            if after != before {
                                running.window_is_now(after);
                                running.browser.resize(size_of(after), f32_from_f64(scale));
                                running.apply();
                                done.done();
                            } else if monitor_size == Some(before) {
                                done.done();
                            } else {
                                self.resized = Some(done);
                            }
                        }
                        return;
                    }
                    Some(WindowState::Normal) => {
                        let was_fs = running.window.fullscreen().is_some();
                        let before = running.window.inner_size();
                        let saved = running.browser.view_mut().exit_all_fullscreen();
                        running.apply();
                        if let Some(origin) = origin {
                            let position = LogicalPosition::new(origin.x, origin.y);
                            running
                                .window
                                .set_outer_position(position.to_physical::<i32>(scale));
                            running.browser.view_mut().move_to(origin);
                            running.sync_screen_info();
                        }
                        let after_exit = running.window.inner_size();
                        if let (Some(w), Some(h)) = (width, height) {
                            let wanted: PhysicalSize<u32> =
                                LogicalSize::new(w, h).to_physical(scale);
                            self.asked_size = Some((wanted, std::time::Instant::now()));
                            if after_exit == wanted {
                                if after_exit != before {
                                    running.window_is_now(after_exit);
                                    running
                                        .browser
                                        .resize(size_of(after_exit), f32_from_f64(scale));
                                    running.apply();
                                }
                                done.done();
                            } else if let Some(applied) = running.window.request_inner_size(wanted)
                            {
                                running.window_is_now(applied);
                                running
                                    .browser
                                    .resize(size_of(applied), f32_from_f64(scale));
                                running.apply();
                                done.done();
                            } else {
                                self.resized = Some(done);
                            }
                        } else if !was_fs {
                            done.done();
                        } else if after_exit != before {
                            running.window_is_now(after_exit);
                            running
                                .browser
                                .resize(size_of(after_exit), f32_from_f64(scale));
                            running.apply();
                            done.done();
                        } else if saved.is_some_and(|(_, s)| {
                            LogicalSize::new(s.width, s.height).to_physical::<u32>(scale) == before
                        }) {
                            done.done();
                        } else {
                            self.resized = Some(done);
                        }
                        return;
                    }
                    None => {}
                }
                // The view takes the `Moved` that follows as it takes the
                // platform's; it has the position at once meanwhile.
                if let Some(origin) = origin {
                    let position = LogicalPosition::new(origin.x, origin.y);
                    running
                        .window
                        .set_outer_position(position.to_physical::<i32>(scale));
                    running.browser.view_mut().move_to(origin);
                    running.sync_screen_info();
                }
                let Some((width, height)) = width.zip(height) else {
                    done.done();
                    return;
                };
                let size = LogicalSize::new(width, height);
                let wanted: PhysicalSize<u32> = size.to_physical(scale);
                let now = running.window.inner_size();
                self.asked_size = Some((wanted, std::time::Instant::now()));
                if now == wanted {
                    // Already that size: no `Resized` comes (Windows sends
                    // none for the size the window has).
                    done.done();
                } else if let Some(applied) = running.window.request_inner_size(wanted) {
                    // Resized at once, and no `Resized` follows: a Wayland
                    // client picks its own size, with no round trip to the
                    // compositor. The window knows, but nothing else does
                    // yet, so tell the browser here, as the event would.
                    // (`applied` is what the window could do: the size it
                    // keeps while it is maximized or tiled, say.) macOS,
                    // Windows and X11 send the request to the system and
                    // answer `None`, and their `Resized` does this.
                    running.window_is_now(applied);
                    running
                        .browser
                        .resize(size_of(applied), f32_from_f64(scale));
                    running.apply();
                    done.done();
                } else {
                    self.resized = Some(done);
                }
                return;
            }
        };
        if let Some(automating) = &mut self.automating {
            automating.injecting = true;
        }
        for event in events {
            self.window_event(event_loop, WindowId::dummy(), event);
        }
        if let Some(automating) = &mut self.automating {
            automating.injecting = false;
        }
        done.done();
    }

    fn exit(&mut self, event_loop: &ActiveEventLoop) {
        let ending = std::time::Instant::now();
        if let Some(mut running) = self.running.take() {
            running.shutdown();
        }
        // The pipe's writer and the server's websockets end with the
        // session, having sent all; the server waits for them as it stops.
        self.session = None;
        self.devtools = None;
        if let Some(automating) = &mut self.automating
            && let Some(writer) = automating.writer.take()
        {
            devtools_pipe_handler::wait_for_writer(writer, ending);
        }
        event_loop.exit();
    }
}

impl ApplicationHandler<ShellEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.running.is_some() {
            return;
        }
        match self.start(event_loop) {
            Ok(r) => {
                self.running = Some(r);
                self.start_automation();
                if let Err(e) = self.start_remote_debugging() {
                    self.error = Some(e);
                    self.exit(event_loop);
                }
            }
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(running) = &mut self.running else {
            return;
        };
        if let Some(automating) = &mut self.automating
            && !automating.injecting
            && is_input(&event)
        {
            return;
        }
        let scale = running.scale();
        if let WindowEvent::Resized(mut new_size) = event {
            running.sync_fullscreen();
            // Overridden as soon as asked for: asked for again (and on
            // Wayland, which answers at once, taken at once). Skip while in
            // OS fullscreen so a recent automation `SetBounds` never fights a
            // fullscreen resize.
            let mut immediate = false;
            if running.browser.view().wants_window_fullscreen() {
                self.asked_size = None;
            } else if let Some((asked, at)) = self.asked_size.take()
                && new_size != asked
                && at.elapsed() < ASKED_SIZE_KEPT
                && let Some(applied) = running.window.request_inner_size(asked)
            {
                new_size = applied;
                immediate = true;
            }
            running.window_is_now(new_size);
            let resized_to = size_of(new_size);
            running.redraw_gate.on_resized(!resized_to.is_empty());
            if let Some(done) = self.resized.take() {
                running.browser.resize(resized_to, f32_from_f64(scale));
                done.done();
            } else if immediate {
                running.browser.resize(resized_to, f32_from_f64(scale));
            } else {
                running
                    .browser
                    .schedule_resize(resized_to, f32_from_f64(scale));
            }
        }
        if let WindowEvent::RedrawRequested = event {
            let has_pending_resize = running.browser.view().has_pending_resize();
            if running.redraw_gate.on_redraw_requested(has_pending_resize) {
                let viz = running.browser.viz();
                let _ = viz.send(VizMsg::Display(DisplayMsg::ForceRedraw));
            }
        }
        if let WindowEvent::Occluded(occluded) = event {
            let has_pending_resize = running.browser.view().has_pending_resize();
            if running
                .redraw_gate
                .on_occluded(occluded, has_pending_resize)
            {
                let viz = running.browser.viz();
                let _ = viz.send(VizMsg::Display(DisplayMsg::ForceRedraw));
            }
        }
        if let WindowEvent::ScaleFactorChanged { scale_factor, .. } = event {
            // The same pixels, shown at another scale.
            running.window_is_now(running.window.inner_size());
            running.browser.set_output_scale(f32_from_f64(scale_factor));
            running.sync_screen_info();
        }
        if matches!(event, WindowEvent::Moved(_)) {
            running.sync_screen_info();
        }
        let mut backdrop_color = None;
        let view = running.browser.view_mut();
        match event {
            WindowEvent::CloseRequested => return self.exit(event_loop),
            // Above: they go to Viz too.
            WindowEvent::Resized(_) | WindowEvent::RedrawRequested | WindowEvent::Occluded(_) => {}
            // A `Resized` with the new physical size follows; both coalesce
            // onto the next Viz `BeginFrame`. A forced scale stays.
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                running.redraw_gate.on_scale_factor_changed();
                view.schedule_resize(
                    size_of(running.window.inner_size()),
                    f32_from_f64(running.forced_scale.unwrap_or(scale_factor)),
                );
            }
            WindowEvent::CursorMoved { position, .. } => {
                let p = position.to_logical::<f32>(scale);
                running.pointer = PointF::new(p.x, p.y);
                view.pointer_moved(running.pointer);
            }
            WindowEvent::Moved(position) => {
                let p = position.to_logical::<f32>(scale);
                view.move_to(PointF::new(p.x, p.y));
            }
            WindowEvent::ModifiersChanged(modifiers) => view.set_modifiers(modifiers.state()),
            WindowEvent::Focused(focused) => {
                running.redraw_gate.on_focused(focused);
                view.set_window_focused(focused);
                // The user may have been to the system's settings. (Driven
                // through the pipe, the window has the driver's.)
                if focused && self.automating.is_none() {
                    read_animation_mode(&self.proxy);
                }
            }
            WindowEvent::CursorLeft { .. } => view.pointer_left_window(),
            // The system's changed: the UI follows, unless `--ui-theme`
            // chose, or the pipe drives it.
            WindowEvent::ThemeChanged(theme)
                if self.automating.is_none() && self.ui_theme.is_none() =>
            {
                let mode = color_mode(theme);
                view.set_color_mode(mode);
                backdrop_color = Some(BrowserTheme::window_backdrop_color(mode));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = state == ElementState::Pressed;
                let page_button = match button {
                    WinitButton::Left => Some(MouseButton::Left),
                    WinitButton::Middle => Some(MouseButton::Middle),
                    WinitButton::Right => Some(MouseButton::Right),
                    _ => None,
                };
                if let Some(button) = page_button {
                    // Chromium's platform layer counts the clicks too.
                    let count = if pressed {
                        running
                            .clicks
                            .press(Instant::now(), running.pointer, button)
                    } else {
                        0
                    };
                    view.mouse_input_with_count(button, pressed, count);
                }
                match button {
                    // The mouse's own back and forward buttons go through
                    // history, as in Chrome.
                    WinitButton::Back if pressed => view.run(Command::Back),
                    WinitButton::Forward if pressed => view.run(Command::Forward),
                    _ => {}
                }
            }
            WindowEvent::MouseWheel { delta, phase, .. } => {
                // winit's deltas move the content (positive: right and
                // down); ours move the scroll offset, the other way.
                let phase = match phase {
                    TouchPhase::Started => WheelPhase::Started,
                    TouchPhase::Moved => WheelPhase::Moved,
                    TouchPhase::Ended => WheelPhase::Ended,
                    TouchPhase::Cancelled => WheelPhase::Cancelled,
                };
                view.wheel_with_phase(
                    match delta {
                        MouseScrollDelta::LineDelta(x, y) => ScrollDelta::Lines { x: -x, y: -y },
                        MouseScrollDelta::PixelDelta(p) => ScrollDelta::Pixels {
                            x: f32_from_f64(-p.x / scale),
                            y: f32_from_f64(-p.y / scale),
                        },
                    },
                    phase,
                );
            }
            WindowEvent::KeyboardInput { event, .. } => {
                view.key(&KeyInput {
                    logical: event.logical_key.clone(),
                    physical: event.physical_key,
                    location: event.location,
                    text: event.text.as_deref().map(str::to_owned),
                    pressed: event.state == ElementState::Pressed,
                    repeat: event.repeat,
                });
            }
            WindowEvent::Ime(Ime::Preedit(text, cursor)) => view.ime_preedit(&text, cursor),
            WindowEvent::Ime(Ime::Commit(text)) => view.ime_commit(&text),
            _ => {}
        }
        if let Some(color) = backdrop_color {
            #[cfg(target_os = "macos")]
            if let Ok(handles) =
                viz_platform::NativeWindowHandles::from_host(running.window.as_ref())
            {
                let _ = viz_platform::macos::set_window_background_color(handles, color);
            }
            #[cfg(target_os = "macos")]
            if let Some(remote_layer) = &running.remote_layer {
                remote_layer.set_background_color(color);
            }
            #[cfg(target_os = "linux")]
            if let Some(host) = &running.dmabuf_host {
                host.set_background_color(color);
            }
            running.browser.set_background_color(color);
        }
        running.apply();
        if let Some(session) = self.session.as_mut() {
            session.sync(&mut running.browser);
        }
        if running.browser.view().close_requested() {
            self.exit(event_loop);
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: ShellEvent) {
        // Asked to end: what drives the window is done with it too.
        if let ShellEvent::Signal = event {
            if let Some(automating) = &mut self.automating {
                automating.done = true;
            }
            return self.exit(event_loop);
        }
        let Some(running) = &mut self.running else {
            return;
        };
        let messages = match event {
            ShellEvent::FromContents(tab, event) => {
                let event = *event;
                #[cfg(target_os = "macos")]
                let from_viz = matches!(event, ContentsEvent::Gpu(_));
                // A navigation's, to DevTools before the tab goes on with it.
                if let Some(tab) = tab
                    && !matches!(event, ContentsEvent::Renderer { .. })
                    && let Some(session) = self.session.as_mut()
                {
                    session.on_contents_event(tab, &event, &mut running.browser);
                }
                let messages = match running.browser.on_contents_event(tab, event) {
                    Ok(messages) => messages,
                    Err(error) => {
                        self.error = Some(devtools_pipe_handler::gpu_failed(&error));
                        return self.exit(event_loop);
                    }
                };
                #[cfg(target_os = "macos")]
                if from_viz {
                    running.show_viz();
                }
                messages
            }
            ShellEvent::UiBeginFrame(args) => {
                running.browser.on_ui_begin_frame(args);
                running.apply();
                return;
            }
            ShellEvent::AnimationMode(mode) => {
                running.browser.view_mut().set_animation_mode(mode);
                return;
            }
            ShellEvent::ContextLost => {
                running.browser.view_mut().did_lose_context();
                return;
            }
            #[cfg(not(target_os = "linux"))]
            ShellEvent::MakeSurface(reply) => {
                let surface = viz::gpu_context::instance()
                    .create_surface(running.window.clone())
                    .map_err(|e| format!("create_surface: {e}"));
                let _ = reply.send(surface);
                return;
            }
            ShellEvent::Automation(read) => {
                let Some(session) = self.session.as_mut() else {
                    return;
                };
                match read {
                    Ok(command) => {
                        let input = session.command(command, &mut running.browser);
                        let close = session.close_requested();
                        if let Some((input, done)) = input {
                            self.inject(event_loop, input, done);
                        }
                        if close {
                            if let Some(automating) = &mut self.automating {
                                automating.done = true;
                            }
                            return self.exit(event_loop);
                        }
                    }
                    Err((id, error)) => session.refuse(id, error),
                }
                return;
            }
            ShellEvent::AutomationDone => {
                if let Some(automating) = &mut self.automating {
                    automating.done = true;
                }
                return self.exit(event_loop);
            }
            ShellEvent::Signal => return,
            ShellEvent::DevTools(event) => {
                let Some(session) = self.session.as_mut() else {
                    return;
                };
                let input = session.client_event(event, &mut running.browser);
                let close = session.close_requested();
                if let Some((input, done)) = input {
                    self.inject(event_loop, input, done);
                }
                let Some(running) = &mut self.running else {
                    return;
                };
                if close || running.browser.view().close_requested() {
                    if let Some(automating) = &mut self.automating {
                        automating.done = true;
                    }
                    return self.exit(event_loop);
                }
                running.apply();
                return;
            }
        };
        if let Some(session) = self.session.as_mut() {
            if messages.is_empty() {
                session.sync(&mut running.browser);
            } else {
                for (tab, msg) in messages {
                    session.on_renderer_message(tab, &msg, &mut running.browser);
                }
            }
        }
        if running.browser.view().close_requested() {
            return self.exit(event_loop);
        }
        running.apply();
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(running) = &mut self.running else {
            return;
        };
        if running.browser.view_mut().tick(Instant::now())
            && let Some(session) = self.session.as_mut()
        {
            session.sync(&mut running.browser);
        }
        #[cfg(target_os = "macos")]
        running.toggle_ignored_fullscreen();
        running.apply();
        let deadline = running.browser.view().next_deadline();
        #[cfg(target_os = "macos")]
        let deadline = [
            deadline,
            running.fullscreen_toggle_watch.next_check(Instant::now()),
        ]
        .into_iter()
        .flatten()
        .min();
        if let Some(deadline) = deadline {
            event_loop.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(deadline));
        } else {
            event_loop.set_control_flow(winit::event_loop::ControlFlow::Wait);
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(mut running) = self.running.take() {
            running.shutdown();
        }
    }
}

/// What `run` opens a window with.
pub struct Options {
    pub url: String,
    /// `--ui-layout`.
    pub ui_layout: UiLayout,
    /// `--ui-theme`; `None`: the system's.
    pub ui_theme: Option<ColorMode>,
    /// The UI's language (`--lang`, or the system's).
    pub application_locale: l10n::Locale,
    /// The languages pages are told the user reads, of the same.
    pub accept_languages: l10n::AcceptLanguages,
    pub test_fonts: bool,
    pub num_raster_threads: Option<usize>,
    pub num_style_threads: Option<usize>,
    pub num_image_decode_threads: Option<usize>,
    /// Each tab's renderer is a process of its own (`--process-per-tab`).
    pub process_per_tab: bool,
    /// Network service settings (cookie encryption for disk profiles, blocked
    /// loopback ports, and `--remote-debugging-pipe`'s host rules and trust
    /// anchors when present).
    pub network: NetworkContextParams,
    /// `--remote-debugging-pipe` (no `--headless`): the pipe drives the window.
    pub pipe: Option<Pipe>,
    pub remote_debugging: Option<devtools_http_handler::Options>,
    pub profile: browser::Profile,
    /// The system's sound output, or with `--disable-audio-output` none.
    pub audio: browser::AudioService,
    /// `RendererFlags::autoplay_without_gesture` (`--autoplay-policy`).
    pub autoplay_without_gesture: bool,
    /// `--scale`: the device scale factor in place of the screen's (as
    /// Chromium's `--force-device-scale-factor`), the window that many
    /// physical px a CSS px. The real window's scenarios run with 1, as
    /// the windowless ones: on a screen scaled by a fraction, their points
    /// and sizes would be rounded to physical px and come back off.
    pub scale: Option<f32>,
    /// `--gpu-process`, or the platform's default: what Viz's process is
    /// started from, and whether it falls back. Only macOS's window and
    /// Linux's on Wayland show what a GPU process draws: elsewhere `main`
    /// refuses it.
    pub gpu_process: Option<shell::GpuProcess>,
}

/// What draws into `window`'s own surface, `size` physical px at `scale`
/// of them a CSS px: where the platform's own way to show what Viz draws
/// isn't there (Linux's always is, or machopo opens no window).
#[cfg(not(target_os = "linux"))]
fn surface_presenter(
    window: &Arc<Window>,
    instance: &wgpu::Instance,
    proxy: EventLoopProxy<ShellEvent>,
    size: Size,
    scale: f32,
    automation: bool,
) -> Result<Box<dyn PlatformPresenter>, String> {
    let surface = instance
        .create_surface(window.clone())
        .map_err(|e| format!("create_surface: {e}"))?;
    // Another, for Viz on its own thread, made here: a lost device's next
    // one may need one (Chromium's GPU process gets its surfaces from the
    // browser, which owns the window).
    let make_surface = move || {
        let gone = || "the window has gone".to_owned();
        let (reply, made) = crossbeam_channel::bounded(1);
        proxy
            .send_event(ShellEvent::MakeSurface(reply))
            .map_err(|_| gone())?;
        made.recv().map_err(|_| gone())?
    };
    Ok(Box::new(SurfacePresenter::unconfigured(
        surface,
        Some(Box::new(make_surface)),
        size,
        scale,
        automation,
        false,
    )))
}

/// Viz as threads of this process in place of a GPU process that can't
/// run any more: it draws into the window itself again, as it does
/// without one, made on the UI thread for the output as it is then, and
/// is ticked by a display link of its own (the one that ticked the GPU
/// process has stopped). The layer the GPU process drew into goes as the
/// way to Viz is no process's any more ([`Running::show_viz`]).
#[cfg(target_os = "macos")]
fn window_fall_back(
    window: Arc<Window>,
    proxy: EventLoopProxy<ShellEvent>,
) -> browser::GpuFallBack {
    Box::new(move |output| {
        let GpuOutput::Window {
            size,
            scale,
            background,
            readback,
            ..
        } = output.clone()
        else {
            return Err("the GPU process drew no window".to_owned());
        };
        let handles = || {
            viz_platform::NativeWindowHandles::from_host(window.as_ref())
                .map_err(|e| format!("NativeWindowHandles: {e}"))
        };
        let (vsync, is_hardware_vsync) = viz_platform::macos::create_macos_vsync_source(handles()?);
        let instance = viz::gpu_context::instance();
        let presenter: Box<dyn PlatformPresenter> = match handles().and_then(|handles| {
            viz_platform::macos::create_ca_presenter(
                handles,
                &instance,
                size,
                scale,
                background,
                readback,
                is_hardware_vsync,
            )
        }) {
            Ok(ca) => Box::new(ca),
            Err(err) => {
                tracing::warn!(
                    %err,
                    "Core Animation presenter unavailable; falling back to default wgpu surface"
                );
                surface_presenter(&window, &instance, proxy, size, scale, readback)?
            }
        };
        Ok(in_process_gpu(presenter, vsync))
    })
}

/// Viz as threads of this process in place of a GPU process that can't
/// run any more: it draws into a content subsurface of the window's of its
/// own, as it does without one, made on the UI thread for the output as it
/// is then, and is ticked by that subsurface's frame callbacks. The GPU
/// process's subsurface, and the VSync that ticked it, went as the browser
/// closed what showed its buffers; the window's size goes on to `extent`,
/// as it went for them.
#[cfg(target_os = "linux")]
fn window_fall_back(
    window: Arc<Window>,
    display: winit::event_loop::OwnedDisplayHandle,
    extent: viz_platform::linux::WaylandWindowExtent,
) -> browser::GpuFallBack {
    Box::new(move |output| {
        let GpuOutput::Window {
            size,
            scale,
            background,
            readback,
            ..
        } = output.clone()
        else {
            return Err("the GPU process drew no window".to_owned());
        };
        let wayland = viz_platform::NativeWindowHandles::from_host(window.as_ref())
            .map_err(|e| format!("NativeWindowHandles: {e}"))
            .and_then(|handles| {
                viz_platform::linux::create_wayland_window(
                    handles,
                    &window_instance(display),
                    size,
                    extent.clone(),
                    scale,
                    background,
                    readback,
                )
            })
            .map_err(|e| format!("the window's content subsurface: {e}"))?;
        Ok(in_process_gpu(
            Box::new(wayland.presenter),
            Box::new(wayland.vsync),
        ))
    })
}

/// Viz as threads of this process in place of a GPU process that can't
/// run any more: it draws into surfaces of its own that the window's tree,
/// `host`, shows as it did the GPU process's, whose last frame stays till
/// there is one in these; ticked by a VSync of its own (the one that ticked
/// the GPU process has stopped). Made on the UI thread for the output as it
/// is then, with this process's first wgpu instance.
#[cfg(windows)]
fn window_fall_back(
    host: viz_platform::windows::SurfaceHost,
    display: winit::event_loop::OwnedDisplayHandle,
) -> browser::GpuFallBack {
    Box::new(move |output| {
        let GpuOutput::Window {
            size,
            scale,
            background,
            readback,
            ..
        } = output.clone()
        else {
            return Err("the GPU process drew no window".to_owned());
        };
        let (vsync, is_hardware_vsync) = viz_platform::windows::create_windows_vsync_source();
        let (generation, surfaces) = host.connect()?;
        let first_frame = Box::new(move || {
            if let Err(err) = host.first_frame(generation) {
                tracing::error!(%err, "the window doesn't show what Viz draws");
            }
        });
        let presenter = viz_platform::windows::WindowsDCompPresenter::new(
            surfaces,
            &window_instance(display),
            size,
            scale,
            background,
            readback,
            is_hardware_vsync,
            Some(first_frame),
        )?;
        Ok(in_process_gpu(Box::new(presenter), vsync))
    })
}

/// A Wayland window a GPU process draws: how Viz is started, where the
/// window's size goes, and what shows the buffers it draws into.
#[cfg(target_os = "linux")]
struct GpuProcessWindow {
    launcher: browser::GpuLauncher,
    extent: viz_platform::linux::WaylandWindowExtent,
    host: viz_platform::linux::DmabufHost,
}

/// The process's wgpu instance, made for `display`'s windows if this is
/// the first. On Linux only when Viz draws in this process: one a GPU
/// process draws leaves the GPU's drivers (Vulkan's and EGL's, which the
/// instance loads, tens of ms and their memory) to the GPU process, as
/// Chromium's browser process does, unless Viz falls back to threads here.
fn window_instance(display: winit::event_loop::OwnedDisplayHandle) -> wgpu::Instance {
    viz::gpu_context::instance_with(move || {
        wgpu::InstanceDescriptor::new_with_display_handle(Box::new(display))
    })
}

/// Viz in a GPU process started from `executable`, drawing `window`
/// (`size` physical px, `background` where nothing is drawn yet) into
/// buffers it shares, which the window shows on a subsurface of its own
/// (Chromium's Ozone/Wayland with its GPU process); the compositor's frame
/// callbacks tick it from here. Once none can run, Viz is threads of this
/// process, if it `falls_back`. An error if the window can't show them.
#[cfg(target_os = "linux")]
fn gpu_process_window(
    window: &Arc<Window>,
    display: winit::event_loop::OwnedDisplayHandle,
    executable: std::path::PathBuf,
    falls_back: bool,
    size: Size,
    background: gfx::Color,
    readback: bool,
) -> Result<GpuProcessWindow, String> {
    use protocol::gpu_channel::{DmabufTarget, DrmModifiers, PciAddress};
    let shown = viz_platform::NativeWindowHandles::from_host(window.as_ref())
        .map_err(|e| format!("NativeWindowHandles: {e}"))
        .and_then(|handles| {
            viz_platform::linux::create_wayland_dmabuf_window(
                handles,
                size,
                window.scale_factor(),
                background,
                protocol::viz::MAX_TEXTURE_SIZE,
            )
        })
        .map_err(|e| format!("show the GPU process's drawing in the window: {e}"))?;
    let target = DmabufTarget {
        device: shown
            .formats
            .pci_bus_id
            .as_deref()
            .and_then(PciAddress::parse),
        modifiers: DrmModifiers::new(shown.formats.modifiers.iter().copied()),
    };
    // Those that fit in the message: what the GPU process may use.
    shown.host.accept_modifiers(target.modifiers.as_slice());
    let output = GpuOutput::Window {
        size,
        scale: f32_from_f64(window.scale_factor()),
        background,
        readback,
        dmabuf: Some(Box::new(target)),
    };
    let presentation: Arc<dyn browser::GpuPresentation> =
        Arc::new(DmabufPresentation(shown.host.clone()));
    let fall_back =
        falls_back.then(|| window_fall_back(window.clone(), display, shown.extent.clone()));
    Ok(GpuProcessWindow {
        launcher: shell::gpu_process_launcher(
            executable,
            output,
            Some(Box::new(shown.vsync)),
            fall_back,
            Some(presentation),
        ),
        extent: shown.extent,
        host: shown.host,
    })
}

/// What shows the buffers a GPU process draws a Wayland window into, as
/// the browser hears of them (Chromium's `WaylandBufferManagerHost`).
#[cfg(target_os = "linux")]
struct DmabufPresentation(viz_platform::linux::DmabufHost);

#[cfg(target_os = "linux")]
impl browser::GpuPresentation for DmabufPresentation {
    fn connect(
        &self,
        released: Box<dyn Fn(protocol::gpu_channel::BufferId) + Send + Sync>,
    ) -> Result<browser::GpuConnected, String> {
        let generation = self.0.connect(Box::new(move |id| {
            released(protocol::gpu_channel::BufferId(id));
        }));
        Ok(browser::GpuConnected {
            generation,
            surfaces: None,
        })
    }

    fn take(
        &self,
        generation: u64,
        msg: protocol::gpu_channel::PresentationMsg,
    ) -> Result<(), String> {
        use protocol::gpu_channel::PresentationMsg;
        match msg {
            PresentationMsg::CreateBuffer(buffer) => {
                let planes: Vec<_> = buffer
                    .planes
                    .iter()
                    .map(|plane| viz_platform::linux::DmabufPlane {
                        offset: plane.offset,
                        stride: plane.stride,
                    })
                    .collect();
                self.0.create_buffer(
                    generation,
                    buffer.id.0,
                    buffer.dmabuf.into(),
                    buffer.size,
                    buffer.modifier,
                    &planes,
                )
            }
            PresentationMsg::Present(id) => self.0.present(generation, id.0),
            PresentationMsg::DestroyBuffer(id) => self.0.destroy_buffer(generation, id.0),
            PresentationMsg::FirstFrame => {
                Err("a frame in surfaces a Wayland window has none of".to_owned())
            }
        }
    }

    /// Viz in this process draws into a subsurface of its own.
    fn hand_over(&self) {
        self.0.close();
    }

    fn close(&self) {
        self.0.close();
    }
}

/// The tree of `window` that shows what Viz draws.
#[cfg(windows)]
fn window_surface_host(window: &Window) -> Result<viz_platform::windows::SurfaceHost, String> {
    viz_platform::NativeWindowHandles::from_host(window)
        .map_err(|e| format!("NativeWindowHandles: {e}"))
        .and_then(viz_platform::windows::SurfaceHost::new)
}

/// What shows the surfaces a GPU process draws a Windows window into: each
/// process gets its own, shown as the browser hears of its first frame.
#[cfg(windows)]
struct SurfacePresentation(viz_platform::windows::SurfaceHost);

#[cfg(windows)]
impl browser::GpuPresentation for SurfacePresentation {
    fn connect(
        &self,
        _: Box<dyn Fn(protocol::gpu_channel::BufferId) + Send + Sync>,
    ) -> Result<browser::GpuConnected, String> {
        let (generation, surfaces) = self.0.connect()?;
        Ok(browser::GpuConnected {
            generation,
            surfaces: Some(protocol::gpu_channel::CompositionSurfaces {
                content: surfaces.content.into(),
                backdrop: surfaces.backdrop.into(),
            }),
        })
    }

    fn take(
        &self,
        generation: u64,
        msg: protocol::gpu_channel::PresentationMsg,
    ) -> Result<(), String> {
        use protocol::gpu_channel::PresentationMsg;
        match msg {
            PresentationMsg::FirstFrame => self.0.first_frame(generation),
            PresentationMsg::CreateBuffer(_)
            | PresentationMsg::Present(_)
            | PresentationMsg::DestroyBuffer(_) => {
                Err("a buffer of its own, not the window's surfaces".to_owned())
            }
        }
    }

    /// The tree stays, for the surfaces Viz in this process draws into
    /// ([`window_fall_back`]).
    fn hand_over(&self) {}

    fn close(&self) {
        self.0.close();
    }
}

/// Viz on threads of this process, drawing with `presenter` at each of
/// `vsync`'s ticks.
fn in_process_gpu(
    presenter: Box<dyn PlatformPresenter>,
    vsync: Box<dyn viz_platform::VSyncSource>,
) -> browser::GpuLauncher {
    browser::GpuLauncher::InProcess {
        // Tiles go straight onto the GPU Viz draws with once its device
        // is up (Chromium's shared images).
        make_renderer: Box::new(move || {
            viz::WgpuRenderer::with_presenter(presenter, viz::GpuSharedImages::new())
        }),
        vsync,
    }
}

/// Opens a window at `options.url`, until it is closed; or, with
/// `options.pipe`, lets the pipe drive the window until its input ends, or
/// `Browser.close`.
pub fn run(options: Options) -> Result<(), String> {
    let Options {
        url,
        ui_layout,
        ui_theme,
        application_locale,
        accept_languages,
        test_fonts,
        num_raster_threads,
        num_style_threads,
        num_image_decode_threads,
        process_per_tab,
        network,
        pipe,
        remote_debugging,
        profile,
        audio,
        autoplay_without_gesture,
        scale,
        gpu_process,
    } = options;
    let event_loop = EventLoop::<ShellEvent>::with_user_event()
        .build()
        .map_err(|e| format!("event loop: {e}"))?;
    let signalled = event_loop.create_proxy();
    shell::shutdown_signals::listen(move || {
        let _ = signalled.send_event(ShellEvent::Signal);
    });
    let mut app = App {
        initial_url: url,
        ui_layout,
        ui_theme,
        application_locale,
        accept_languages,
        test_fonts,
        num_raster_threads,
        num_style_threads,
        num_image_decode_threads,
        process_per_tab,
        profile,
        audio,
        autoplay_without_gesture,
        network,
        proxy: event_loop.create_proxy(),
        running: None,
        error: None,
        automating: pipe.map(|pipe| Automating {
            pipe: Some(pipe),
            writer: None,
            injecting: false,
            done: false,
        }),
        remote_debugging,
        session: None,
        devtools: None,
        resized: None,
        forced_scale: scale.map(f64::from),
        asked_size: None,
        gpu_process,
    };
    event_loop
        .run_app(&mut app)
        .map_err(|e| format!("event loop: {e}"))?;
    if let Some(e) = app.error {
        return Err(e);
    }
    match app.automating {
        Some(Automating { done: false, .. }) => {
            Err("the window closed before what drove it was done".into())
        }
        _ => Ok(()),
    }
}

fn color_mode(theme: Theme) -> ColorMode {
    match theme {
        Theme::Light => ColorMode::Light,
        Theme::Dark => ColorMode::Dark,
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn windows_dcomp_defaults_enabled_and_respects_hwnd_override() {
        assert!(use_windows_dcomp(None));
        assert!(use_windows_dcomp(Some(
            wgpu::Dx12SwapchainKind::DxgiFromVisual
        )));
        assert!(!use_windows_dcomp(Some(
            wgpu::Dx12SwapchainKind::DxgiFromHwnd
        )));
        // A GPU process's drawing needs it.
        assert_eq!(composition_lacks(None), Ok(()));
        let hwnd = composition_lacks(Some(wgpu::Dx12SwapchainKind::DxgiFromHwnd)).unwrap_err();
        assert!(hwnd.contains("WGPU_DX12_PRESENTATION_SYSTEM"), "{hwnd}");
    }
}
