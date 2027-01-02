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
use crate::{
    DEFAULT_VSYNC_INTERVAL, NativeWindowHandles, PlatformPresenter, VSyncSource, VSyncTick,
};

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

    /// A window's presenter and VSync, and where the window's size goes.
    fn window(&self) -> Option<(WaylandWindow, WaylandWindowExtent)> {
        let size = Size::new(800, 600);
        let extent = WaylandWindowExtent::new(size, 1.0);
        create_wayland_window(
            self.handles(),
            &self.instance,
            size,
            extent.clone(),
            1.0,
            Color::rgb(53, 54, 58),
            false,
        )
        .map(|window| (window, extent))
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
    let Some((
        WaylandWindow {
            presenter,
            mut vsync,
        },
        _,
    )) = host.window()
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
        let (WaylandWindow { presenter, vsync }, extent) = window;
        extent.set(Size::new(640, 480), 2.0);
        drop(presenter);
        drop(vsync);
        host.assert_healthy();
    }
    let Some((WaylandWindow { presenter, vsync }, _)) = host.window() else {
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

    /// One whose submissions' ends come out as sync_files, as a GPU
    /// process's that draws a Wayland window.
    fn exporting_sync_files(host: &Host) -> Option<Self> {
        let adapter = pollster::block_on(
            host.instance
                .request_adapter(&wgpu::RequestAdapterOptions::default()),
        )
        .ok()?;
        let (device, queue) =
            request_device_exporting_sync_files(&adapter, &wgpu::DeviceDescriptor::default())
                .map_err(|err| eprintln!("skipped: {err}"))
                .ok()?;
        Some(Self {
            adapter,
            device,
            queue,
            submit_lock: Mutex::new(()),
        })
    }

    fn configure(&self, presenter: &mut dyn PlatformPresenter) {
        presenter
            .configure_for_device(&self.adapter, &self.device, &self.queue, &self.submit_lock)
            .expect("the content surface is configured");
    }

    /// Draws and presents one frame; the size it was drawn at.
    fn frame(&self, presenter: &mut dyn PlatformPresenter) -> Size {
        self.try_frame(presenter).expect("a texture to draw into")
    }

    /// Draws and presents one frame, if there is a texture to draw into;
    /// the size it was drawn at.
    fn try_frame(&self, presenter: &mut dyn PlatformPresenter) -> Option<Size> {
        let target = presenter
            .acquire_target(&self.device, &self.queue, &self.submit_lock)
            .ok()?;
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
        presenter.present(&self.queue, target, &self.submit_lock);
        Some(size)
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
    let Some((
        WaylandWindow {
            mut presenter,
            mut vsync,
        },
        extent,
    )) = host.window()
    else {
        return;
    };
    let Some(gpu) = Gpu::for_presenter(&host, &presenter) else {
        eprintln!("skipped: no GPU adapter for the surface");
        return;
    };
    gpu.configure(&mut presenter);
    assert_eq!(presenter.size(), Size::new(800, 600));
    assert!(presenter.buffers() > 1, "one is shown as the next is drawn");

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
    let mut last: Option<VSyncTick> = None;
    for _ in 0..12 {
        let tick = ticks
            .recv_timeout(Duration::from_secs(10))
            .expect("ticks go on");
        // The refreshes they tell are whole intervals apart, however the
        // callbacks come (but for what the interval says anew).
        if let Some(last) = last.replace(tick) {
            let intervals = (tick.refresh - last.refresh).div_duration_f64(tick.interval);
            let off = (intervals - intervals.round()).abs();
            assert!(off < 0.05, "{last:?} {tick:?}");
        }
        assert!(tick.refresh < tick.timestamp, "no refresh was reported");
    }
    assert!(vsync.ticked_by_frame_callbacks());

    drop(presenter);
    drop(vsync);
    host.assert_healthy();
}

/// A GPU process's window as the browser has it, and the presenter that
/// draws into it, as the GPU process has it: what the one says goes to the
/// other by hand.
struct DmabufWindow {
    window: WaylandDmabufWindow,
    generation: u64,
    presenter: DmabufPresenter,
    events: crossbeam_channel::Receiver<BufferEvent>,
    releaser: BufferReleaser,
    gpu: Gpu,
}

impl DmabufWindow {
    /// `None` (the test is skipped) where the compositor or the GPU can't.
    fn new(host: &Host, released: Box<dyn Fn(u32) + Send + Sync>) -> Option<Self> {
        let window = create_wayland_dmabuf_window(
            host.handles(),
            Size::new(640, 480),
            1.0,
            Color::rgb(53, 54, 58),
            8192,
        )
        .map_err(|err| eprintln!("skipped: {err}"))
        .ok()?;
        let gpu = Gpu::exporting_sync_files(host)?;
        // A frame says at most that a buffer was made and that it is shown,
        // a resize that some are dropped: each taken before the next.
        let (send, events) = crossbeam_channel::bounded(16);
        let (releaser, releases) = buffer_releases();
        let mut presenter = DmabufPresenter::new(
            Size::new(640, 480),
            1.0,
            false,
            window.formats.clone(),
            Box::new(move |event| send.try_send(event).unwrap()),
            releases,
        );
        gpu.configure(&mut presenter);
        let generation = window.host.connect(released);
        Some(Self {
            window,
            generation,
            presenter,
            events,
            releaser,
            gpu,
        })
    }

    /// Draws a frame, if a buffer is free, and has the browser take what
    /// the presenter said: the buffers made, and the one shown.
    fn frame(&mut self) -> (Vec<u32>, Option<u32>) {
        let drawn = self.gpu.try_frame(&mut self.presenter).is_some();
        let (made, shown) = self.take();
        assert_eq!(shown.is_some(), drawn);
        (made, shown)
    }

    /// Has the browser take what the presenter said since: the buffers
    /// made, and the last shown.
    fn take(&mut self) -> (Vec<u32>, Option<u32>) {
        let mut made = Vec::new();
        let mut shown = None;
        for event in self.events.try_iter() {
            match event {
                BufferEvent::Created {
                    id,
                    dmabuf,
                    size,
                    modifier,
                    planes,
                } => {
                    self.window
                        .host
                        .create_buffer(self.generation, id, dmabuf, size, modifier, &planes)
                        .expect("a buffer the compositor takes");
                    made.push(id);
                }
                BufferEvent::Present(id) => {
                    self.window.host.present(self.generation, id).unwrap();
                    shown = Some(id);
                }
                BufferEvent::Destroyed(id) => {
                    self.window
                        .host
                        .destroy_buffer(self.generation, id)
                        .unwrap();
                }
            }
        }
        (made, shown)
    }
}

/// The buffers a GPU process draws into are ones the compositor takes
/// (it ends the connection for one it doesn't), at most three of them,
/// each drawn into again once it comes back; one that comes back after a
/// frame went undrawn for want of one has Viz draw again. What the browser
/// can't take of them, it refuses, before the compositor sees it.
#[test]
fn a_gpu_processs_buffers_are_taken_by_the_compositor() {
    let Some(mut host) = Host::connect() else {
        eprintln!("skipped: no Wayland compositor");
        return;
    };
    let Some(mut window) = DmabufWindow::new(&host, Box::new(|_| {})) else {
        return;
    };
    assert!(!window.window.formats.modifiers.is_empty());
    // Three, made as they are needed, and then none free.
    for id in 1..=3 {
        assert_eq!(window.frame(), (vec![id], Some(id)));
        assert_eq!(window.presenter.buffers(), id);
        host.assert_healthy();
    }
    assert_eq!(window.frame(), (vec![], None));
    // The second back: drawn into again, and Viz is to draw, a frame
    // having gone undrawn.
    assert!(window.releaser.released(2));
    assert_eq!(window.frame(), (vec![], Some(2)));
    assert!(!window.releaser.released(1));
    assert_eq!(window.frame(), (vec![], Some(1)));
    host.assert_healthy();

    // What it can't take: one made twice, one that isn't a dmabuf, too
    // many, and one shown or destroyed that isn't there.
    let host_side = window.window.host.clone();
    let generation = window.generation;
    let memfd = rustix::fs::memfd_create("not a dmabuf", rustix::fs::MemfdFlags::CLOEXEC).unwrap();
    rustix::fs::ftruncate(&memfd, 4 << 20).unwrap();
    let plane = [DmabufPlane {
        offset: 0,
        stride: 2560,
    }];
    let refused = |id: u32, fd: std::os::fd::OwnedFd| {
        host_side
            .create_buffer(generation, id, fd, Size::new(640, 480), 0, &plane)
            .unwrap_err()
    };
    assert_eq!(
        refused(1, memfd.try_clone().unwrap()),
        "buffer 1 made twice"
    );
    assert_eq!(
        refused(4, memfd.try_clone().unwrap()),
        "more than 3 buffers"
    );
    assert!(host_side.present(generation, 4).is_err());
    assert!(host_side.destroy_buffer(generation, 4).is_err());
    host.assert_healthy();

    // A new size: the free ones of the old go now, the others as they come
    // back, and the new are made. Nothing of it is an error.
    window.presenter.resize(Size::new(320, 240), 1.0);
    window.releaser.released(3);
    let (made, shown) = window.frame();
    assert_eq!((made.len(), shown), (1, made.first().copied()));
    host.assert_healthy();
    // One destroyed is let go of, the one shown when it is replaced.
    for id in [1, 2] {
        window.releaser.released(id);
    }
    let (made, shown) = window.frame();
    assert_eq!(made.len(), 1);
    window.take();
    host.assert_healthy();
    assert!(refused(9, memfd.try_clone().unwrap()).starts_with("a buffer that isn't a dmabuf"));
    let (Some(&last), Some(shown)) = (made.first(), shown) else {
        panic!("one made and shown");
    };
    let before = window.window.host.buffers();
    assert_eq!(before.len(), 2, "{before:?}");
    let (_, other) = before
        .iter()
        .copied()
        .find(|&(_, id)| id != shown)
        .expect("another");
    assert_eq!(window.window.host.destroy_buffer(generation, shown), Ok(()));
    assert_eq!(window.window.host.buffers(), before);
    assert!(window.window.host.present(generation, shown).is_err());
    assert!(
        window
            .window
            .host
            .destroy_buffer(generation, shown)
            .is_err()
    );
    assert_eq!(window.window.host.present(generation, other), Ok(()));
    assert_eq!(window.window.host.buffers(), [(generation, other)]);
    assert_eq!(last, shown);
    // One more, shown: the other is still there.
    let (made, now) = window.frame();
    let (Some(&newest), Some(now)) = (made.first(), now) else {
        panic!("one more made and shown");
    };
    assert_eq!(newest, now);
    assert_eq!(
        window.window.host.buffers(),
        [(generation, other), (generation, newest)]
    );
    host.assert_healthy();

    // Another GPU process: what the one gone says is nothing; its buffers
    // go as soon as they aren't shown.
    let old = window.generation;
    window.generation = window.window.host.connect(Box::new(|_| {}));
    assert!(window.generation > old);
    assert_eq!(window.window.host.buffers(), [(old, newest)]);
    assert_eq!(window.window.host.present(old, 1), Ok(()));
    assert_eq!(window.window.host.destroy_buffer(old, 77), Ok(()));
    host.assert_healthy();

    // Closed, nothing is shown, and nothing is an error.
    window.window.host.close();
    assert_eq!(window.window.host.present(window.generation, 1), Ok(()));
    window.window.host.set_background_color(Color::WHITE);
    let DmabufWindow {
        presenter,
        window: WaylandDmabufWindow { vsync, .. },
        ..
    } = window;
    drop(presenter);
    drop(vsync);
    host.assert_healthy();
}

/// The whole of it, on the screen (with `MACHOPO_WINDOW_TESTS`): a GPU
/// process's frames are shown, ticked by the compositor's frame callbacks,
/// which the browser forwards, and its buffers come back as the
/// compositor is done with them, three of them drawn into again and again.
#[test]
fn a_gpu_processs_window_is_shown_and_its_buffers_come_back() {
    if std::env::var_os("MACHOPO_WINDOW_TESTS").is_none() {
        eprintln!("skipped without MACHOPO_WINDOW_TESTS");
        return;
    }
    let Some(mut host) = Host::connect() else {
        eprintln!("skipped: no Wayland compositor");
        return;
    };
    if host.become_a_window(640, 480).is_none() {
        eprintln!("skipped: the compositor has no xdg_wm_base or wp_viewporter");
        return;
    }
    // The compositor has at most three to give back before the test takes
    // them.
    let (back, came_back) = crossbeam_channel::bounded(16);
    let Some(mut window) = DmabufWindow::new(&host, Box::new(move |id| back.try_send(id).unwrap()))
    else {
        return;
    };
    let (ticked, ticks) = crossbeam_channel::bounded(4);
    assert!(window.window.vsync.forward_ticks(Box::new(move |tick| {
        // Full, the frame waits for the next.
        let _ = ticked.try_send(tick);
        true
    })));
    window.window.vsync.set_active(true);
    let mut made = Vec::new();
    let mut shown = 0;
    while shown < 60 {
        ticks
            .recv_timeout(Duration::from_secs(10))
            .expect("a tick, the compositor's or the timer's");
        for id in came_back.try_iter() {
            window.releaser.released(id);
        }
        let (new, frame) = window.frame();
        made.extend(new);
        shown += usize::from(frame.is_some());
    }
    assert!(made.len() <= 3, "{made:?}");
    assert!(window.window.vsync.ticked_by_frame_callbacks());
    host.assert_healthy();
    window.window.host.close();
    drop(window);
    host.assert_healthy();
}
