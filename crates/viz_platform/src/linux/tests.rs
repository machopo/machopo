//! Against the session's compositor, where there is one: the tests are their
//! own window host, with a connection and a surface as `winit` would have.
//! Skipped without a compositor; the one that shows a window, also without
//! `MACHOPO_WINDOW_TESTS`.

use std::ptr::NonNull;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gfx::{Color, Size};
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;
use wayland_protocols::xdg::shell::client::xdg_wm_base::{self, XdgWmBase};

use super::*;
use crate::{DEFAULT_VSYNC_INTERVAL, NativeWindowHandles, PlatformPresenter, VSyncSource};

#[derive(Default)]
struct HostState {
    /// The compositor configured the toplevel, and it was acknowledged.
    configured: bool,
}

delegate_noop!(HostState: ignore WlCompositor);
delegate_noop!(HostState: ignore WlSurface);
delegate_noop!(HostState: ignore WpViewporter);
delegate_noop!(HostState: ignore WpViewport);
delegate_noop!(HostState: ignore XdgToplevel);

impl Dispatch<WlRegistry, GlobalListContents> for HostState {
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

impl Dispatch<XdgWmBase, ()> for HostState {
    fn event(
        _: &mut Self,
        wm: &XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for HostState {
    fn event(
        state: &mut Self,
        surface: &XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            state.configured = true;
        }
    }
}

/// What a window host has: a connection and a surface.
struct Host {
    conn: Connection,
    queue: EventQueue<HostState>,
    globals: GlobalList,
    surface: WlSurface,
    state: HostState,
    instance: wgpu::Instance,
}

impl Host {
    /// `None` (the test is skipped) without a compositor to connect to.
    fn connect() -> Option<Self> {
        let conn = Connection::connect_to_env().ok()?;
        let (globals, queue) = registry_queue_init::<HostState>(&conn).ok()?;
        let qh = queue.handle();
        let compositor = globals.bind::<WlCompositor, _, _>(&qh, 1..=6, ()).ok()?;
        let surface = compositor.create_surface(&qh, ());
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::VULKAN;
        Some(Self {
            conn,
            queue,
            globals,
            surface,
            state: HostState::default(),
            instance: wgpu::Instance::new(descriptor),
        })
    }

    /// Makes the surface a window of `width` x `height`, as `winit` does: a
    /// toplevel, with a viewport of the window's size on its surface, and
    /// no buffer of its own.
    fn become_a_window(&mut self, width: i32, height: i32) -> Option<()> {
        let qh = self.queue.handle();
        let wm = self.globals.bind::<XdgWmBase, _, _>(&qh, 1..=1, ()).ok()?;
        let viewporter = self
            .globals
            .bind::<WpViewporter, _, _>(&qh, 1..=1, ())
            .ok()?;
        let xdg_surface = wm.get_xdg_surface(&self.surface, &qh, ());
        let toplevel = xdg_surface.get_toplevel(&qh, ());
        toplevel.set_title("viz_platform test".to_owned());
        viewporter
            .get_viewport(&self.surface, &qh, ())
            .set_destination(width, height);
        self.surface.commit();
        while !self.state.configured {
            self.queue.blocking_dispatch(&mut self.state).ok()?;
        }
        Some(())
    }

    fn handles(&self) -> NativeWindowHandles {
        let display = NonNull::new(self.conn.backend().display_ptr()).unwrap();
        let surface = NonNull::new(self.surface.id().as_ptr()).unwrap();
        NativeWindowHandles {
            window: RawWindowHandle::Wayland(WaylandWindowHandle::new(surface.cast())),
            display: RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display.cast())),
        }
    }

    /// The compositor has taken everything sent so far, and found no
    /// protocol error in it.
    fn assert_healthy(&mut self) {
        self.queue
            .roundtrip(&mut self.state)
            .expect("the host's connection still works");
        assert!(self.conn.protocol_error().is_none());
    }

    fn window(&self) -> Option<WaylandWindow> {
        create_wayland_window(
            self.handles(),
            &self.instance,
            Size::new(800, 600),
            1.0,
            1.0,
            Color::rgb(53, 54, 58),
            false,
        )
        .map_err(|err| eprintln!("skipped: {err}"))
        .ok()
    }
}

#[test]
fn a_surface_that_is_not_shown_is_ticked_by_the_timer_once_the_watchdog_expires() {
    let Some(mut host) = Host::connect() else {
        eprintln!("skipped: no Wayland compositor");
        return;
    };
    // The host's surface has no role: nothing of it is ever shown.
    let Some(WaylandWindow {
        presenter,
        mut vsync,
        ..
    }) = host.window()
    else {
        return;
    };
    let ticks = vsync.external_receiver().unwrap().clone();
    assert!(!vsync.is_active());
    assert_eq!(vsync.interval(), DEFAULT_VSYNC_INTERVAL);
    // Idle, nothing ticks.
    assert!(ticks.try_recv().is_err());

    // The worker is waiting by now, with nothing to wake it but this.
    std::thread::sleep(Duration::from_millis(300));
    let activated = Instant::now();
    vsync.set_active(true);
    assert!(vsync.is_active());
    // No frame callback comes for a surface that isn't shown: the first
    // tick is the timer's, no sooner than the watchdog's time.
    let first = ticks
        .recv_timeout(Duration::from_secs(10))
        .expect("the timer stands in for the callback");
    assert!(
        activated.elapsed() >= Duration::from_millis(100),
        "ticked {:?} after activation, before the watchdog",
        activated.elapsed()
    );
    assert_eq!(first.interval, DEFAULT_VSYNC_INTERVAL);
    assert!(!vsync.ticked_by_frame_callbacks());
    // And it keeps ticking.
    for _ in 0..5 {
        ticks
            .recv_timeout(Duration::from_secs(10))
            .expect("a tick an interval");
    }

    // Idle again, the ticks stop: some wait for one comes to nothing.
    vsync.set_active(false);
    let stopped = (0..50).any(|_| ticks.recv_timeout(Duration::from_millis(200)).is_err());
    assert!(stopped, "ticks kept coming after deactivation");

    // The worker ends with its source, and nothing sent was an error.
    let dropping = Instant::now();
    drop(vsync);
    assert!(dropping.elapsed() < Duration::from_secs(5));
    drop(presenter);
    host.assert_healthy();
}

#[test]
fn a_window_made_and_dropped_leaves_the_hosts_connection_as_it_was() {
    let Some(mut host) = Host::connect() else {
        eprintln!("skipped: no Wayland compositor");
        return;
    };
    for _ in 0..3 {
        let Some(window) = host.window() else {
            return;
        };
        host.assert_healthy();
        // In the order a window's threads end in, and the other.
        let WaylandWindow {
            presenter,
            vsync,
            extent,
        } = window;
        extent.set(Size::new(640, 480), 2.0);
        drop(presenter);
        drop(vsync);
        host.assert_healthy();
    }
    let Some(WaylandWindow {
        presenter, vsync, ..
    }) = host.window()
    else {
        return;
    };
    drop(vsync);
    drop(presenter);
    host.assert_healthy();
}

/// What a frame is drawn with.
struct Gpu {
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    submit_lock: Mutex<()>,
}

impl Gpu {
    fn for_presenter(host: &Host, presenter: &WaylandSubsurfacePresenter) -> Option<Self> {
        let adapter =
            pollster::block_on(host.instance.request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: presenter.compatible_surface(),
                ..Default::default()
            }))
            .ok()?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
        Some(Self {
            adapter,
            device,
            queue,
            submit_lock: Mutex::new(()),
        })
    }

    fn configure(&self, presenter: &mut WaylandSubsurfacePresenter) {
        presenter
            .configure_for_device(&self.adapter, &self.device, &self.queue, &self.submit_lock)
            .expect("the content surface is configured");
    }

    /// Draws and presents one frame; the size it was drawn at.
    fn frame(&self, presenter: &mut WaylandSubsurfacePresenter) -> Size {
        let target = presenter
            .acquire_target(&self.device, &self.queue, &self.submit_lock)
            .expect("a texture to draw into");
        let size = Size::new(target.texture().width(), target.texture().height());
        let view = target.texture().create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::GREEN),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        self.queue.submit([encoder.finish()]);
        presenter.present(&self.queue, target);
        size
    }
}

/// The whole of it, on the screen: a window opens for a second or so, so it
/// runs only with `MACHOPO_WINDOW_TESTS`. A screenshot can't tell what this
/// does: it is read from the swapchain, which is drawn into whether or not
/// the compositor shows it. The compositor's frame callbacks can, as it
/// sends them only for a surface it shows; and its protocol errors, which
/// end the connection.
#[test]
fn a_window_is_shown_ticked_by_the_compositor_and_resized_without_error() {
    if std::env::var_os("MACHOPO_WINDOW_TESTS").is_none() {
        eprintln!("skipped without MACHOPO_WINDOW_TESTS");
        return;
    }
    let Some(mut host) = Host::connect() else {
        eprintln!("skipped: no Wayland compositor");
        return;
    };
    if host.become_a_window(800, 600).is_none() {
        eprintln!("skipped: the compositor has no xdg_wm_base or wp_viewporter");
        return;
    }
    let Some(WaylandWindow {
        mut presenter,
        mut vsync,
        extent,
    }) = host.window()
    else {
        return;
    };
    let Some(gpu) = Gpu::for_presenter(&host, &presenter) else {
        eprintln!("skipped: no GPU adapter for the surface");
        return;
    };
    gpu.configure(&mut presenter);
    assert_eq!(presenter.size(), Size::new(800, 600));

    // Frames, until the compositor's callbacks tick: they come only once
    // the host's surface is mapped (the backdrop on it, committed) with the
    // content on it.
    let ticks = vsync.external_receiver().unwrap().clone();
    vsync.set_active(true);
    let mut by_callbacks = false;
    for _ in 0..600 {
        assert_eq!(gpu.frame(&mut presenter), Size::new(800, 600));
        ticks
            .recv_timeout(Duration::from_secs(10))
            .expect("a tick, the compositor's or the timer's");
        if vsync.ticked_by_frame_callbacks() {
            by_callbacks = true;
            break;
        }
    }
    assert!(by_callbacks, "the compositor never sent a frame callback");
    host.assert_healthy();

    // A smaller frame while the window is still the old size: its viewport
    // is set before the present that attaches it, or its source would lie
    // outside the buffer.
    presenter.resize(Size::new(400, 300), 1.0);
    assert_eq!(gpu.frame(&mut presenter), Size::new(400, 300));
    host.assert_healthy();
    let shown = presenter.viewport_for(Size::new(400, 300));
    assert_eq!(shown.source, Size::new(400, 300));
    assert_eq!(shown.destination, (400, 300));
    // The window smaller than the frame: clipped to it.
    extent.set(Size::new(300, 200), 1.0);
    let shown = presenter.viewport_for(Size::new(400, 300));
    assert_eq!(shown.source, Size::new(300, 200));
    assert_eq!(shown.destination, (300, 200));
    assert_eq!(gpu.frame(&mut presenter), Size::new(400, 300));
    host.assert_healthy();
    // A bigger frame, the window not yet.
    presenter.resize(Size::new(1000, 700), 1.0);
    assert_eq!(gpu.frame(&mut presenter), Size::new(1000, 700));
    host.assert_healthy();
    extent.set(Size::new(1000, 700), 2.0);
    assert_eq!(
        presenter.viewport_for(Size::new(1000, 700)).destination,
        (500, 350)
    );
    assert_eq!(gpu.frame(&mut presenter), Size::new(1000, 700));
    host.assert_healthy();

    // Another backdrop, with a frame and without one.
    presenter.set_background_color(Color::WHITE);
    gpu.frame(&mut presenter);
    host.assert_healthy();
    presenter.set_background_color(Color::rgb(53, 54, 58));
    presenter.flush_background(&gpu.device, &gpu.queue, &gpu.submit_lock);
    host.assert_healthy();

    // A new surface on the same content, as after a lost device.
    presenter
        .prepare_for_device_lost(&host.instance)
        .expect("a new surface on the content");
    gpu.configure(&mut presenter);
    assert_eq!(gpu.frame(&mut presenter), Size::new(1000, 700));
    host.assert_healthy();

    // Still the compositor's callbacks, through all of it, and with no
    // frame drawn: a commit with nothing but the request for a callback
    // gets one. (More ticks than were on their way, or waiting to be read,
    // when the last frame was presented. A compositor that answers only a
    // commit with a buffer would have the timer tick here, after the
    // watchdog's time.)
    while ticks.try_recv().is_ok() {}
    for _ in 0..12 {
        ticks
            .recv_timeout(Duration::from_secs(10))
            .expect("ticks go on");
    }
    assert!(vsync.ticked_by_frame_callbacks());

    drop(presenter);
    drop(vsync);
    host.assert_healthy();
}
