//! Wayland presentation: the content on a `wl_subsurface` of the window's
//! surface with a `wp_viewport` of its own, over a one-pixel backdrop
//! (Chromium's overlay delegation: `ui::WaylandWindow::primary_subsurface`
//! over a single-pixel-buffer root surface).
//!
//! The window host keeps a `wp_viewport` on its own surface, set to the
//! window's size: whatever buffer is on that surface is stretched over the
//! window, an older frame's too. So the content goes on a surface of ours,
//! whose viewport says how big each frame is shown, and the host's surface
//! carries one pixel of the theme's backdrop, which its viewport stretches
//! over what the content doesn't cover yet.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base::numerics::clamp_round;
use gfx::{Color, Size};
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
};
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_region::WlRegion;
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_subcompositor::WlSubcompositor;
use wayland_client::protocol::wl_subsurface::WlSubsurface;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::presentation_time::client::wp_presentation::WpPresentation;
use wayland_protocols::wp::presentation_time::client::wp_presentation_feedback::{
    self, WpPresentationFeedback,
};
use wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;

use super::vsync::WaylandVSyncSource;
use crate::presenter::{
    FrameTarget, NativeWindowHandles, PlatformPresenter, PresentError, SurfaceAcquireOutcome,
    acquire_surface_with_retry, apply_surface_resize, build_surface_config, sanitize_scale,
    swap_chain_buffers,
};

/// What the queue's events leave for the VSync worker, which dispatches it.
#[derive(Debug, Default)]
pub(crate) struct Events {
    /// A `wl_surface.frame` callback came.
    pub frame_done: bool,
    /// What a presentation feedback reported.
    pub presented: Option<Presented>,
    /// The compositor's dmabuf feedback, read as a GPU process's window opens.
    pub feedback: super::dmabuf_host::FeedbackReader,
}

/// A presentation feedback's `presented` event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Presented {
    /// The output's refresh, on the compositor's clock: `None` if what was
    /// presented wasn't with one.
    pub at: Option<Duration>,
    /// The time from one refresh to the next, in nanoseconds; 0 if there is
    /// no such.
    pub refresh_ns: u32,
}

impl Presented {
    /// As the event has it: the time in seconds, whose upper half is on its
    /// own, and nanoseconds.
    fn new(secs: (u32, u32), nanos: u32, refresh_ns: u32, with_refresh: bool) -> Self {
        let secs = u64::from(secs.0) << 32 | u64::from(secs.1);
        let at = Duration::from_secs(secs).saturating_add(Duration::from_nanos(nanos.into()));
        Self {
            at: with_refresh.then_some(at),
            refresh_ns,
        }
    }
}

delegate_noop!(Events: ignore WlCompositor);
delegate_noop!(Events: ignore WlSubcompositor);
delegate_noop!(Events: ignore WlSurface);
delegate_noop!(Events: ignore WlSubsurface);
delegate_noop!(Events: ignore WlRegion);
delegate_noop!(Events: ignore WlBuffer);
delegate_noop!(Events: ignore WpViewporter);
delegate_noop!(Events: ignore WpViewport);
delegate_noop!(Events: ignore WpSinglePixelBufferManagerV1);
delegate_noop!(Events: ignore WpPresentation);

impl Dispatch<WlRegistry, GlobalListContents> for Events {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlCallback, ()> for Events {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.frame_done = true;
        }
    }
}

impl Dispatch<WpPresentationFeedback, ()> for Events {
    fn event(
        state: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation_feedback::Event::Presented {
            tv_sec_hi,
            tv_sec_lo,
            tv_nsec,
            refresh,
            flags,
            ..
        } = event
        {
            let with_refresh = flags
                .into_result()
                .is_ok_and(|kind| kind.contains(wp_presentation_feedback::Kind::Vsync));
            state.presented = Some(Presented::new(
                (tv_sec_hi, tv_sec_lo),
                tv_nsec,
                refresh,
                with_refresh,
            ));
        }
    }
}

/// What the presenter (on `CrGpuMain`) and the VSync worker both use of the
/// content surface.
pub(crate) struct WaylandShared {
    pub(super) conn: Connection,
    pub(super) qh: QueueHandle<Events>,
    /// The surface the content is presented on: ours, not the window host's.
    pub(super) content: WlSurface,
    presentation: Option<WpPresentation>,
    /// Held across every group of requests that ends with a commit of
    /// `content`. Its viewport's source is set for the buffer the next
    /// present attaches: the worker's commit between the two would apply it
    /// to the buffer before, and a source outside its buffer is a protocol
    /// error, which ends the whole connection, the window host's too.
    pub(super) commit: Mutex<()>,
}

impl WaylandShared {
    /// Asks the compositor for a frame callback, with a commit that carries
    /// only that.
    pub(crate) fn request_frame(&self, with_feedback: bool) {
        let _commits = self.commit.lock().unwrap_or_else(|e| e.into_inner());
        self.content.frame(&self.qh, ());
        if with_feedback && let Some(presentation) = &self.presentation {
            presentation.feedback(&self.content, &self.qh, ());
        }
        self.content.commit();
    }

    /// Asks for presentation feedback (the output's refresh interval) of
    /// the content's next commit. The caller holds `commit`.
    pub(super) fn request_feedback(&self) {
        if let Some(presentation) = &self.presentation {
            presentation.feedback(&self.content, &self.qh, ());
        }
    }

    pub(crate) fn flush(&self) {
        // Full, the socket takes the rest with the next flush, the window
        // host's included.
        if let Err(err) = self.conn.flush() {
            tracing::debug!(%err, "viz_platform: flushing the Wayland connection");
        }
    }
}

/// The window's size as its host last heard it, and the scale its surface is
/// shown at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WindowExtent {
    pub physical: Size,
    pub scale: f64,
}

/// Where the window host says how big the window is now, as soon as it
/// hears: the presenter shows no more of a frame than that, without waiting
/// for the frame that is drawn for the new size.
///
/// Shared (`Arc` and a lock) because the host writes it on the UI thread and
/// the presenter reads it on `CrGpuMain`, once a frame.
#[derive(Debug, Clone)]
pub struct WaylandWindowExtent(Arc<Mutex<WindowExtent>>);

impl WaylandWindowExtent {
    /// A window `physical` pixels big, its surface shown at `scale`.
    pub fn new(physical: Size, scale: f64) -> Self {
        Self(Arc::new(Mutex::new(WindowExtent { physical, scale })))
    }

    /// The window is `physical` pixels now, its surface shown at `scale`
    /// (the compositor's, not one the user forced on the content).
    pub fn set(&self, physical: Size, scale: f64) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = WindowExtent { physical, scale };
    }

    pub(super) fn get(&self) -> WindowExtent {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// How much of a buffer the content surface shows, and how big.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ViewportExtent {
    /// The buffer's top-left part that is shown, in its pixels.
    pub source: Size,
    /// The size it is shown at, in surface-local (logical) units.
    pub destination: (i32, i32),
}

/// The part of a `buffer` to show in a window of `window`: no more than the
/// window, since a subsurface isn't clipped to its parent and a frame drawn
/// for a bigger window would hang over the edge of one made smaller since;
/// and at the window's scale, never stretched to its size.
pub(crate) fn viewport_extent(buffer: Size, window: WindowExtent) -> ViewportExtent {
    let scale = if window.scale.is_finite() && window.scale > 0.0 {
        window.scale
    } else {
        1.0
    };
    // A window of no size (minimized) shows what it last did.
    let within = |buffer: u32, window: u32| {
        if window == 0 {
            buffer.max(1)
        } else {
            buffer.min(window).max(1)
        }
    };
    let source = Size::new(
        within(buffer.width, window.physical.width),
        within(buffer.height, window.physical.height),
    );
    let logical = |pixels: u32| clamp_round::<i32>(f64::from(pixels) / scale).max(1);
    ViewportExtent {
        source,
        destination: (logical(source.width), logical(source.height)),
    }
}

/// A `wp_single_pixel_buffer_manager_v1` channel (the full `u32` range) of
/// an 8-bit one.
pub(crate) fn single_pixel_channel(channel: u8) -> u32 {
    u32::from(channel).saturating_mul(0x0101_0101)
}

/// The Wayland objects of a window's content: our subsurface under the
/// host's surface, its viewport, and the backdrop.
pub(super) struct SubsurfaceTree {
    pub(super) shared: Arc<WaylandShared>,
    /// The window host's surface: not ours, and alive only as long as the
    /// window.
    pub(super) parent: WlSurface,
    subsurface: WlSubsurface,
    viewport: WpViewport,
    pixels: WpSinglePixelBufferManagerV1,
    /// The one-pixel buffer on `parent`.
    backdrop: Option<WlBuffer>,
}

impl SubsurfaceTree {
    pub(super) fn set_viewport(&self, extent: ViewportExtent) {
        self.viewport.set_source(
            0.0,
            0.0,
            f64::from(extent.source.width),
            f64::from(extent.source.height),
        );
        self.viewport
            .set_destination(extent.destination.0, extent.destination.1);
    }

    /// Attaches a pixel of `color` to the host's surface, for its next
    /// commit. The buffer it replaces, to destroy after that commit.
    pub(super) fn attach_backdrop(&mut self, color: Color) -> Option<WlBuffer> {
        let buffer = self.pixels.create_u32_rgba_buffer(
            single_pixel_channel(color.r),
            single_pixel_channel(color.g),
            single_pixel_channel(color.b),
            u32::MAX,
            &self.shared.qh,
            (),
        );
        self.parent.attach(Some(&buffer), 0, 0);
        if self.parent.version() >= 4 {
            self.parent.damage_buffer(0, 0, 1, 1);
        } else {
            self.parent.damage(0, 0, i32::MAX, i32::MAX);
        }
        self.backdrop.replace(buffer)
    }
}

impl Drop for SubsurfaceTree {
    fn drop(&mut self) {
        // The host's surface keeps the backdrop it shows: its buffer goes
        // with the window.
        self.viewport.destroy();
        self.subsurface.destroy();
        self.shared.content.destroy();
        self.pixels.destroy();
        if let Some(presentation) = &self.shared.presentation {
            presentation.destroy();
        }
        self.shared.flush();
    }
}

/// A `wgpu::Surface` on the content surface.
fn create_surface_for_content(
    instance: &wgpu::Instance,
    shared: &WaylandShared,
) -> Result<wgpu::Surface<'static>, String> {
    let display = std::ptr::NonNull::new(shared.conn.backend().display_ptr())
        .ok_or("the Wayland connection has no display")?;
    // Null once the surface has been destroyed.
    let content = std::ptr::NonNull::new(shared.content.id().as_ptr())
        .ok_or("the content surface is gone")?;
    let target = wgpu::SurfaceTargetUnsafe::RawHandle {
        raw_display_handle: Some(RawDisplayHandle::Wayland(WaylandDisplayHandle::new(
            display.cast(),
        ))),
        raw_window_handle: RawWindowHandle::Wayland(WaylandWindowHandle::new(content.cast())),
    };
    // SAFETY: `display` is the window host's `wl_display`, which lives as
    // long as its event loop (and the process's wgpu instance holds it too).
    // `content` is the `wl_proxy` of a `wl_surface` this crate made, destroyed
    // only by `SubsurfaceTree::drop`: `WaylandSubsurfacePresenter` declares
    // `surface` before `tree`, so the `wgpu::Surface` (and the WSI's wrapper
    // of the proxy) is dropped first.
    unsafe { instance.create_surface_unsafe(target) }
        .map_err(|err| format!("create_surface_unsafe(Wayland subsurface): {err}"))
}

/// [`PlatformPresenter`] for a Wayland window: the content on a subsurface
/// of the window's surface, never stretched, over a backdrop of the theme's
/// color.
pub struct WaylandSubsurfacePresenter {
    // DROP ORDER: `surface` before `tree`, so the swapchain lets go of the
    // content surface before `SubsurfaceTree::drop` destroys it.
    surface: Option<wgpu::Surface<'static>>,
    tree: SubsurfaceTree,
    extent: WaylandWindowExtent,
    config: Option<wgpu::SurfaceConfiguration>,
    requested_size: Size,
    scale: f32,
    background_color: Color,
    /// The backdrop on the host's surface isn't `background_color` yet.
    bg_dirty: bool,
    /// A frame has been presented: the host's surface has been committed
    /// with a buffer, after the content it goes with.
    presented: bool,
    /// Presents until presentation feedback is asked for again.
    presents_until_feedback: u32,
    requested_readback: bool,
    effective_readback: bool,
    prefer_mailbox: bool,
    needs_reconfigure: bool,
    skipped: u64,
}

/// Presentation feedback is asked for with the first present and then with
/// every N-th. The VSync worker asks too, with its own commits, but the
/// compositor discards the feedback of a commit that a present replaces
/// within the same refresh, which is every one of them while frames are
/// drawn.
const FEEDBACK_EVERY_PRESENTS: u32 = 60;

/// Whether this present asks for feedback, and the count for the next.
pub(crate) fn feedback_due(presents_until_feedback: u32) -> (bool, u32) {
    match presents_until_feedback.checked_sub(1) {
        Some(left) => (false, left),
        None => (true, FEEDBACK_EVERY_PRESENTS.saturating_sub(1)),
    }
}

impl WaylandSubsurfacePresenter {
    /// Commits the host's surface, which applies what the host has set on
    /// it since (the window's new geometry, the configure it answered), and
    /// the backdrop if it changed.
    /// How a frame of `buffer` pixels is shown in the window as it is now.
    pub(super) fn viewport_for(&self, buffer: Size) -> ViewportExtent {
        viewport_extent(buffer, self.extent.get())
    }

    fn commit_parent(&mut self) {
        let replaced = if self.bg_dirty {
            self.bg_dirty = false;
            self.tree.attach_backdrop(self.background_color)
        } else {
            None
        };
        self.tree.parent.commit();
        if let Some(replaced) = replaced {
            replaced.destroy();
        }
    }
}

impl PlatformPresenter for WaylandSubsurfacePresenter {
    fn compatible_surface(&self) -> Option<&wgpu::Surface<'static>> {
        self.surface.as_ref()
    }

    fn configure_for_device(
        &mut self,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        submit_lock: &Mutex<()>,
    ) -> Result<(), String> {
        let surface = self
            .surface
            .as_ref()
            .ok_or("no Wayland surface available to configure")?;
        let (config, readback_ok) = build_surface_config(
            surface,
            adapter,
            self.requested_size,
            self.requested_readback,
            self.prefer_mailbox,
        )?;
        {
            let _no_submits = submit_lock.lock().unwrap_or_else(|e| e.into_inner());
            surface.configure(device, &config);
        }
        tracing::info!(
            size = ?self.requested_size,
            present_mode = ?config.present_mode,
            readback = readback_ok,
            "viz_platform: configured Wayland subsurface presenter"
        );
        self.config = Some(config);
        self.effective_readback = readback_ok;
        self.needs_reconfigure = false;
        self.skipped = 0;
        Ok(())
    }

    fn prepare_for_device_lost(&mut self, instance: &wgpu::Instance) -> Result<(), String> {
        // The old surface first: a `wl_surface` takes one swapchain at a
        // time, and the lost device's is still on it.
        self.surface = None;
        self.config = None;
        self.surface = Some(create_surface_for_content(instance, &self.tree.shared)?);
        Ok(())
    }

    fn resize(&mut self, size: Size, scale: f32) {
        if scale.is_finite() && scale > 0.0 {
            self.scale = scale;
        }
        if size.is_empty() {
            return;
        }
        self.requested_size = size;
        if let Some(config) = &mut self.config {
            apply_surface_resize(config, &mut self.needs_reconfigure, size);
        }
    }

    fn set_background_color(&mut self, color: Color) {
        if color != self.background_color {
            self.background_color = color;
            self.bg_dirty = true;
        }
    }

    fn flush_background(
        &mut self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _submit_lock: &Mutex<()>,
    ) {
        // Before the first frame the host's surface gets no buffer: the
        // compositor may not have configured it yet, and the first present
        // attaches the backdrop anyway.
        if self.bg_dirty && self.presented {
            self.commit_parent();
            self.tree.shared.flush();
        }
    }

    fn size(&self) -> Size {
        self.config
            .as_ref()
            .map_or(self.requested_size, |c| Size::new(c.width, c.height))
    }

    fn scale(&self) -> f32 {
        self.scale
    }

    fn format(&self) -> wgpu::TextureFormat {
        self.config
            .as_ref()
            .map_or(wgpu::TextureFormat::Bgra8Unorm, |c| c.format)
    }

    fn supports_readback(&self) -> bool {
        self.effective_readback
    }

    fn buffers(&self) -> u32 {
        swap_chain_buffers(self.config.as_ref())
    }

    fn acquire_target(
        &mut self,
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        submit_lock: &Mutex<()>,
    ) -> Result<FrameTarget, PresentError> {
        let (Some(surface), Some(config)) = (&self.surface, &self.config) else {
            return Err(PresentError::SkipFrame);
        };
        let result = acquire_surface_with_retry(
            &mut self.needs_reconfigure,
            || {
                let _no_submits = submit_lock.lock().unwrap_or_else(|e| e.into_inner());
                surface.configure(device, config);
            },
            || {
                let asked = Instant::now();
                let current = surface.get_current_texture();
                let waited = asked.elapsed();
                if waited > Duration::from_millis(100) {
                    tracing::debug!(
                        ?waited,
                        "viz_platform: waited for next Wayland surface texture"
                    );
                }
                SurfaceAcquireOutcome::from(current)
            },
        );
        match result {
            Ok(texture) => {
                if self.skipped > 0 {
                    tracing::info!(skipped = self.skipped, "viz_platform: drawing again");
                    self.skipped = 0;
                }
                Ok(FrameTarget::Surface(texture))
            }
            Err(status) => {
                if self.skipped == 0 {
                    tracing::info!(
                        status,
                        "viz_platform: can't draw, skipping frames until it can"
                    );
                }
                self.skipped = self.skipped.saturating_add(1);
                if status == "lost" {
                    Err(PresentError::Lost)
                } else {
                    Err(PresentError::SkipFrame)
                }
            }
        }
    }

    fn present(&mut self, queue: &wgpu::Queue, target: FrameTarget, _submit_lock: &Mutex<()>) {
        let FrameTarget::Surface(texture) = target else {
            return;
        };
        let buffer = Size::new(texture.texture.width(), texture.texture.height());
        let extent = self.viewport_for(buffer);
        {
            let shared = Arc::clone(&self.tree.shared);
            let _commits = shared.commit.lock().unwrap_or_else(|e| e.into_inner());
            // For the commit the present makes, which attaches `buffer`.
            self.tree.set_viewport(extent);
            let (ask, left) = feedback_due(self.presents_until_feedback);
            self.presents_until_feedback = left;
            if ask {
                shared.request_feedback();
            }
            queue.present(texture);
            // After the content, so the window's new size never shows
            // before a frame that is clipped to it.
            self.commit_parent();
        }
        self.presented = true;
        self.tree.shared.flush();
    }
}

/// A Wayland window's presenter and its VSync source.
pub struct WaylandWindow {
    pub presenter: WaylandSubsurfacePresenter,
    pub vsync: WaylandVSyncSource,
}

/// Puts a content subsurface under the Wayland window of `handles` and
/// starts its VSync worker. `size` is the window's in physical pixels, and
/// `extent` where its host says how big the window is and the scale the
/// compositor shows it at (one made for it, or the one that a GPU
/// process's buffers were shown by); `content_scale` is what the content
/// is laid out at (the window's, unless forced).
///
/// `Err` if the window isn't a Wayland one, or the compositor lacks
/// `wl_subcompositor`, `wp_viewporter` or `wp_single_pixel_buffer_manager_v1`
/// ([`wayland_window_supported`](super::wayland_window_supported) says so
/// before the window opens). Nothing is left on the window's surface in
/// that case.
///
/// Must be called on the UI thread while the window is alive; the window
/// must outlive both the presenter and the VSync source.
pub fn create_wayland_window(
    handles: NativeWindowHandles,
    instance: &wgpu::Instance,
    size: Size,
    extent: WaylandWindowExtent,
    content_scale: f32,
    background_color: Color,
    readback: bool,
) -> Result<WaylandWindow, String> {
    let (tree, queue, _) = make_subsurface_tree(handles)?;
    let shared = Arc::clone(&tree.shared);
    let surface = create_surface_for_content(instance, &shared)?;
    let vsync = WaylandVSyncSource::start(queue, Arc::clone(&shared))?;
    shared.flush();

    Ok(WaylandWindow {
        presenter: WaylandSubsurfacePresenter {
            surface: Some(surface),
            tree,
            extent,
            config: None,
            requested_size: Size::new(size.width.max(1), size.height.max(1)),
            scale: sanitize_scale(content_scale),
            background_color,
            bg_dirty: true,
            presented: false,
            presents_until_feedback: 0,
            requested_readback: readback,
            effective_readback: false,
            // Ticks come from the compositor's frame callbacks: a present
            // that waited for one too would wait twice.
            prefer_mailbox: true,
            needs_reconfigure: false,
            skipped: 0,
        },
        vsync,
    })
}

/// The content subsurface under the Wayland window of `handles`, on an
/// event queue of its own, and the compositor's globals, for what else is
/// bound on that queue. Must be called on the UI thread while the window
/// is alive; the window must outlive the tree.
pub(super) fn make_subsurface_tree(
    handles: NativeWindowHandles,
) -> Result<(SubsurfaceTree, EventQueue<Events>, GlobalList), String> {
    let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(window)) =
        (handles.display, handles.window)
    else {
        return Err("not a Wayland window".to_owned());
    };
    // SAFETY: `display` is the window host's live `wl_display`, borrowed on
    // the UI thread; it lives as long as the host's event loop, which ends
    // after every window, presenter and VSync source has gone. A backend made
    // this way doesn't own the display: it reads its events on a queue of its
    // own and leaves the host's alone.
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let conn = Connection::from_backend(backend);
    let (globals, queue) = registry_queue_init::<Events>(&conn)
        .map_err(|err| format!("reading the Wayland registry: {err}"))?;
    let qh = queue.handle();

    // SAFETY: `window` is the live `wl_proxy` of the host's `wl_surface`
    // (`from_ptr` checks the interface), borrowed on the UI thread. The
    // proxies made from it are held by the presenter only, which the window
    // outlives.
    let parent =
        unsafe { ObjectId::from_ptr(WlSurface::interface(), window.surface.as_ptr().cast()) }
            .and_then(|id| WlSurface::from_id(&conn, id))
            .map_err(|_| "the window handle is not a wl_surface".to_owned())?;

    let missing = |what: &'static str| move |err| format!("no {what}: {err}");
    let compositor = globals
        .bind::<WlCompositor, _, _>(&qh, 1..=6, ())
        .map_err(missing("wl_compositor"))?;
    let subcompositor = globals
        .bind::<WlSubcompositor, _, _>(&qh, 1..=1, ())
        .map_err(missing("wl_subcompositor"))?;
    let viewporter = globals
        .bind::<WpViewporter, _, _>(&qh, 1..=1, ())
        .map_err(missing("wp_viewporter"))?;
    let pixels = globals
        .bind::<WpSinglePixelBufferManagerV1, _, _>(&qh, 1..=1, ())
        .map_err(missing("wp_single_pixel_buffer_manager_v1"))?;
    let presentation = globals.bind::<WpPresentation, _, _>(&qh, 1..=1, ()).ok();

    let content = compositor.create_surface(&qh, ());
    let subsurface = subcompositor.get_subsurface(&content, &parent, &qh, ());
    subsurface.set_position(0, 0);
    // Its commits apply without the parent's: the worker's (a frame
    // callback's request alone) must not apply what the host has set on its
    // surface since, ahead of the content that goes with it.
    subsurface.set_desync();
    // No input of its own: every pointer and touch event goes through to the
    // host's surface below.
    let nothing = compositor.create_region(&qh, ());
    content.set_input_region(Some(&nothing));
    nothing.destroy();
    let viewport = viewporter.get_viewport(&content, &qh, ());
    viewporter.destroy();
    subcompositor.destroy();

    let shared = Arc::new(WaylandShared {
        conn,
        qh,
        content,
        presentation,
        commit: Mutex::new(()),
    });
    // From here the tree's `Drop` undoes it all, should anything fail.
    let tree = SubsurfaceTree {
        shared,
        parent,
        subsurface,
        viewport,
        pixels,
        backdrop: None,
    };
    Ok((tree, queue, globals))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(width: u32, height: u32, scale: f64) -> WindowExtent {
        WindowExtent {
            physical: Size::new(width, height),
            scale,
        }
    }

    #[test]
    fn a_presented_events_time_is_that_of_a_refresh_or_none() {
        let presented = Presented::new((1, 2), 3, 4, true);
        assert_eq!(presented.at, Some(Duration::new((1 << 32) + 2, 3)));
        assert_eq!(presented.refresh_ns, 4);
        let without = Presented::new((1, 2), 3, 4, false);
        assert_eq!((without.at, without.refresh_ns), (None, 4));
        // More nanoseconds than a second has, and the longest time.
        let most = Presented::new((u32::MAX, u32::MAX), u32::MAX, 0, true);
        assert_eq!(most.at, Some(Duration::MAX));
    }

    #[test]
    fn a_frame_of_the_windows_size_is_shown_whole_at_the_windows_scale() {
        // 1024x768 logical at 4/3: what the host's own viewport is set to.
        assert_eq!(
            viewport_extent(Size::new(1365, 1024), window(1365, 1024, 4.0 / 3.0)),
            ViewportExtent {
                source: Size::new(1365, 1024),
                destination: (1024, 768),
            }
        );
        assert_eq!(
            viewport_extent(Size::new(800, 600), window(800, 600, 1.0)),
            ViewportExtent {
                source: Size::new(800, 600),
                destination: (800, 600),
            }
        );
        assert_eq!(
            viewport_extent(Size::new(2048, 1536), window(2048, 1536, 2.0)),
            ViewportExtent {
                source: Size::new(2048, 1536),
                destination: (1024, 768),
            }
        );
    }

    #[test]
    fn a_frame_for_a_bigger_window_is_clipped_to_the_window() {
        // Narrower since, as tall: the width alone is clipped.
        assert_eq!(
            viewport_extent(Size::new(1000, 600), window(900, 600, 1.0)),
            ViewportExtent {
                source: Size::new(900, 600),
                destination: (900, 600),
            }
        );
        // Shorter since.
        assert_eq!(
            viewport_extent(Size::new(1000, 600), window(1000, 450, 2.0)),
            ViewportExtent {
                source: Size::new(1000, 450),
                destination: (500, 225),
            }
        );
    }

    #[test]
    fn a_frame_for_a_smaller_window_is_shown_at_its_own_size_not_stretched() {
        assert_eq!(
            viewport_extent(Size::new(800, 600), window(1000, 700, 1.0)),
            ViewportExtent {
                source: Size::new(800, 600),
                destination: (800, 600),
            }
        );
        assert_eq!(
            viewport_extent(Size::new(800, 600), window(1000, 700, 2.0)),
            ViewportExtent {
                source: Size::new(800, 600),
                destination: (400, 300),
            }
        );
    }

    #[test]
    fn nothing_the_compositor_rejects_comes_of_odd_sizes_and_scales() {
        // A window of no size (minimized): the frame as it is.
        assert_eq!(
            viewport_extent(Size::new(800, 600), window(0, 0, 1.0)),
            ViewportExtent {
                source: Size::new(800, 600),
                destination: (800, 600),
            }
        );
        // No scale to speak of: 1.
        for scale in [0.0, -2.0, f64::NAN, f64::INFINITY] {
            assert_eq!(
                viewport_extent(Size::new(800, 600), window(800, 600, scale)).destination,
                (800, 600),
                "scale {scale}"
            );
        }
        // Never an empty source or destination, which are protocol errors.
        let tiny = viewport_extent(Size::new(1, 1), window(1, 1, 3.0));
        assert_eq!(tiny.source, Size::new(1, 1));
        assert_eq!(tiny.destination, (1, 1));
        let none = viewport_extent(Size::new(0, 0), window(0, 0, 1.0));
        assert_eq!(none.source, Size::new(1, 1));
        assert_eq!(none.destination, (1, 1));
        // Nor one past what the protocol's signed sizes hold.
        let huge = viewport_extent(Size::new(u32::MAX, u32::MAX), window(0, 0, 0.001));
        assert_eq!(huge.destination, (i32::MAX, i32::MAX));
    }

    #[test]
    fn feedback_is_asked_for_with_the_first_present_and_every_sixtieth() {
        let mut left = 0;
        let mut asked = Vec::new();
        for present in 0..125u32 {
            let (ask, next) = feedback_due(left);
            left = next;
            if ask {
                asked.push(present);
            }
        }
        assert_eq!(asked, [0, 60, 120]);
    }

    #[test]
    fn a_single_pixel_channel_fills_the_whole_range() {
        assert_eq!(single_pixel_channel(0), 0);
        assert_eq!(single_pixel_channel(255), u32::MAX);
        assert_eq!(single_pixel_channel(0x35), 0x3535_3535);
        assert_eq!(single_pixel_channel(1), 0x0101_0101);
    }

    #[test]
    fn the_extent_is_what_the_host_last_set() {
        let extent = WaylandWindowExtent::new(Size::new(1365, 1024), 4.0 / 3.0);
        let presenters = extent.clone();
        assert_eq!(presenters.get(), window(1365, 1024, 4.0 / 3.0));
        extent.set(Size::new(800, 600), 1.0);
        assert_eq!(presenters.get(), window(800, 600, 1.0));
    }

    #[test]
    fn a_window_that_is_not_waylands_is_refused_before_anything_is_touched() {
        use raw_window_handle::{XlibDisplayHandle, XlibWindowHandle};
        let handles = NativeWindowHandles {
            window: RawWindowHandle::Xlib(XlibWindowHandle::new(1)),
            display: RawDisplayHandle::Xlib(XlibDisplayHandle::new(None, 0)),
        };
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let err = create_wayland_window(
            handles,
            &instance,
            Size::new(800, 600),
            WaylandWindowExtent::new(Size::new(800, 600), 1.0),
            1.0,
            Color::WHITE,
            false,
        )
        .err()
        .expect("an X11 window has no Wayland surface");
        assert_eq!(err, "not a Wayland window");
    }
}
