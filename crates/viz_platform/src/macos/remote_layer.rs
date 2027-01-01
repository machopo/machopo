//! A window's output drawn in one process and shown in another's window
//! (Chromium's `ui/base/cocoa/remote_layer_api.h`): the GPU process puts
//! the `CAMetalLayer` it draws into in a `CAContext`
//! ([`RemoteLayerPresenter`]; Chromium's `CALayerTreeCoordinator`) and
//! tells the browser the context's number, which the browser shows in its
//! window with a `CALayerHost` ([`RemoteLayerHost`]; Chromium's
//! `DisplayCALayerTree`):
//!
//! ```text
//! browser                                  GPU process
//! NSView (flipped)
//!   └── root_layer (theme backgroundColor)
//!         └── CALayerHost ── contextId ──▶ CAContext
//!                                            └── CAMetalLayer (wgpu's surface)
//! ```
//!
//! `CAContext`, `CALayerHost` and `CGSMainConnectionID` are private. All
//! three are looked up as the process runs ([`remote_layer_api_supported`]):
//! a system without one of them still starts, and draws in the browser's
//! own process.

use std::ffi::c_void;
use std::sync::Mutex;

use gfx::{Color, Size};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{MainThreadMarker, msg_send, sel};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSDictionary, NSString};
use objc2_quartz_core::{CALayer, CAMetalLayer, CATransaction};

use super::ca::{disabled_layer_actions, visual_top_left_gravity};
use super::{
    acquire_metal_texture, borrow_ns_view, cg_color_from_srgb, extract_ns_view_ptr,
    ns_color_from_srgb, with_disabled_actions,
};
use crate::presenter::{
    FrameTarget, NativeWindowHandles, PlatformPresenter, PresentError, apply_surface_resize,
    build_surface_config, sanitize_scale, swap_chain_buffers,
};

/// macOS's `CGSConnectionID CGSMainConnectionID(void)`: the process's
/// connection to the window server.
type MainConnectionFn = unsafe extern "C" fn() -> u32;

/// The private API, as found in this process.
#[derive(Clone, Copy)]
struct RemoteLayerApi {
    context_class: &'static AnyClass,
    host_class: &'static AnyClass,
    main_connection: MainConnectionFn,
}

impl RemoteLayerApi {
    /// Finds the classes, the methods used of them and the function, as
    /// Chromium's `RemoteLayerAPISupported` does: what is missing is the
    /// error.
    fn find() -> Result<Self, String> {
        let context_class =
            AnyClass::get(c"CAContext").ok_or("this macOS has no CAContext class")?;
        // `contextId` and `layer` are dynamic properties, which the class
        // doesn't say its instances respond to: the properties are asked
        // for by name.
        let has_property = |name: &std::ffi::CStr| {
            // SAFETY: `context_class` is a registered class and `name` a
            // NUL-terminated string; the runtime only reads both.
            !unsafe { objc2::ffi::class_getProperty(context_class, name.as_ptr()) }.is_null()
        };
        if context_class
            .class_method(sel!(contextWithCGSConnection:options:))
            .is_none()
            || !has_property(c"contextId")
            || !has_property(c"layer")
        {
            return Err("this macOS's CAContext isn't the one known".to_owned());
        }
        let host_class =
            AnyClass::get(c"CALayerHost").ok_or("this macOS has no CALayerHost class")?;
        if !host_class.responds_to(sel!(contextId)) || !host_class.responds_to(sel!(setContextId:))
        {
            return Err("this macOS's CALayerHost isn't the one known".to_owned());
        }
        // Looked up by name, not linked: a system without it would refuse
        // to start a process that names it, whatever that process draws
        // with.
        // SAFETY: `dlsym` reads a NUL-terminated name and searches the
        // images loaded already.
        let symbol = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"CGSMainConnectionID".as_ptr()) };
        if symbol.is_null() {
            return Err("this macOS has no CGSMainConnectionID".to_owned());
        }
        // SAFETY: the symbol of that name is CoreGraphics'
        // `CGSConnectionID CGSMainConnectionID(void)` (a `uint32_t`), as
        // Chromium declares it; a data pointer and a function pointer are
        // the same size on every macOS target.
        let main_connection =
            unsafe { std::mem::transmute::<*mut c_void, MainConnectionFn>(symbol) };
        Ok(Self {
            context_class,
            host_class,
            main_connection,
        })
    }
}

/// Whether this macOS has what showing another process's layer needs
/// (Chromium's `ui::RemoteLayerAPISupported`): what it lacks is the error.
/// Asked in the browser before it starts a GPU process for a window: the
/// GPU process is the same executable on the same system.
pub fn remote_layer_api_supported() -> Result<(), String> {
    RemoteLayerApi::find().map(drop)
}

/// The layer's bounds for `size` physical pixels of a window whose points
/// are `scale` pixels each.
fn bounds_in_points(size: Size, scale: f32) -> CGRect {
    let scale = f64::from(scale);
    CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(
            f64::from(size.width) / scale,
            f64::from(size.height) / scale,
        ),
    )
}

/// Sends what this thread changed of its layers to the window server. The
/// thread that draws has no run loop to commit Core Animation's implicit
/// transactions when a turn ends (Chromium's GPU threads run an
/// `NSRunLoop`): unflushed, the layer is configured and drawn into and
/// the window shows none of it. The one place that sends them, which the
/// tests count.
fn flush() {
    CATransaction::flush();
    #[cfg(test)]
    tests::FLUSHES.with(|flushes| flushes.set(flushes.get() + 1));
}

/// The GPU process's context and the layer in it.
struct RemoteLayer {
    layer: Retained<CAMetalLayer>,
    /// Kept: the context shows `layer` while it lives.
    context: Retained<AnyObject>,
    context_id: u32,
}

// SAFETY: as `CATree`: Core Animation's layers are synchronized inside and
// changed here in explicit transactions; the `CAContext` is only kept
// alive. A `RemoteLayer` is made and used on `CrGpuMain` alone, through
// `&mut RemoteLayerPresenter` (never `Sync`).
unsafe impl Send for RemoteLayer {}

impl RemoteLayer {
    fn new(
        api: RemoteLayerApi,
        size: Size,
        scale: f32,
        background_color: Color,
    ) -> Result<Self, String> {
        // SAFETY: `CGSMainConnectionID` takes nothing and returns the
        // process's connection, making it on the first call.
        let connection = unsafe { (api.main_connection)() };
        let options = NSDictionary::<NSString, AnyObject>::new();
        // SAFETY: `+[CAContext contextWithCGSConnection:options:]` takes a
        // `uint32_t` and an `NSDictionary *` and returns an autoreleased
        // context or nil (Chromium's declaration); `find` checked the
        // class has the method.
        let context: Option<Retained<AnyObject>> = unsafe {
            msg_send![api.context_class, contextWithCGSConnection: connection, options: &*options]
        };
        let context =
            context.ok_or("the window server gave no CAContext (no connection to it?)")?;
        let layer = CAMetalLayer::new();
        layer.setActions(Some(&disabled_layer_actions()));
        with_disabled_actions(|| {
            // At the host's origin, which is the window's top left.
            layer.setAnchorPoint(CGPoint::new(0.0, 0.0));
            layer.setPosition(CGPoint::new(0.0, 0.0));
            layer.setContentsScale(f64::from(scale));
            layer.setBounds(bounds_in_points(size, scale));
            layer.setOpaque(true);
            layer.setPresentsWithTransaction(false);
            // Gravity goes by this layer's own tree, whose root it is: the
            // flipped layer that hosts the context doesn't flip it. Taken as
            // flipped, a frame shown in a layer of another size (the
            // drawable and the transaction reach the window server apart)
            // was put at the window's bottom and jumped as it was resized.
            layer.setContentsGravity(visual_top_left_gravity(layer.contentsAreFlipped()));
            let bg = cg_color_from_srgb(background_color);
            layer.setBackgroundColor(Some(&bg));
            // SAFETY: `layer` is a retained `CALayer *` property of
            // `CAContext`, which `find` checked; the setter takes a layer.
            unsafe {
                let _: () = msg_send![&*context, setLayer: &*layer];
            }
        });
        // SAFETY: `contextId` is a `uint32_t` property of `CAContext`,
        // which `find` checked.
        let context_id: u32 = unsafe { msg_send![&*context, contextId] };
        if context_id == 0 {
            return Err("the CAContext has no number to be shown by".to_owned());
        }
        flush();
        Ok(Self {
            layer,
            context,
            context_id,
        })
    }

    /// Not flushed: it goes with the frame drawn at this size, when that
    /// is presented.
    fn set_geometry(&self, size: Size, scale: f32) {
        with_disabled_actions(|| {
            self.layer.setContentsScale(f64::from(scale));
            self.layer.setBounds(bounds_in_points(size, scale));
        });
    }

    fn set_background_color(&self, color: Color) {
        with_disabled_actions(|| {
            let bg = cg_color_from_srgb(color);
            self.layer.setBackgroundColor(Some(&bg));
        });
        flush();
    }
}

impl Drop for RemoteLayer {
    fn drop(&mut self) {
        with_disabled_actions(|| {
            // SAFETY: as in `new`; nil is a layer property's "none".
            unsafe {
                let _: () = msg_send![&*self.context, setLayer: None::<&CALayer>];
            }
        });
        flush();
    }
}

/// The GPU process's [`PlatformPresenter`] for the browser's window
/// (Chromium's `CALayerTreeCoordinator` with a `CAContext`): wgpu's
/// surface is a `CAMetalLayer` in a context of this process's, which the
/// browser's [`RemoteLayerHost`] shows.
pub struct RemoteLayerPresenter {
    // The surface goes first: wgpu lets go of the layer's drawables before
    // the layer leaves its context.
    surface: Option<wgpu::Surface<'static>>,
    remote: RemoteLayer,
    config: Option<wgpu::SurfaceConfiguration>,
    requested_size: Size,
    scale: f32,
    /// The size and scale the layer has: it takes a new size as the
    /// swapchain does, so what it shows always fills it.
    layer_geometry: (Size, f32),
    background_color: Color,
    bg_dirty: bool,
    requested_readback: bool,
    effective_readback: bool,
    needs_reconfigure: bool,
    skipped: u64,
}

impl RemoteLayerPresenter {
    /// Makes the context and the layer, `size` physical pixels of a window
    /// whose points are `scale` pixels each, and wgpu's surface on it. On
    /// the thread that will draw (`CrGpuMain`); needs no `NSApplication`.
    pub fn new(
        instance: &wgpu::Instance,
        size: Size,
        scale: f32,
        background_color: Color,
        readback: bool,
    ) -> Result<Self, String> {
        let api = RemoteLayerApi::find()?;
        let size = Size::new(size.width.max(1), size.height.max(1));
        let scale = sanitize_scale(scale);
        let remote = RemoteLayer::new(api, size, scale, background_color)?;
        let raw: *mut c_void = Retained::as_ptr(&remote.layer).cast_mut().cast();
        // SAFETY: `raw` is the live `CAMetalLayer` `remote` retains, which
        // wgpu-hal retains again; `surface` is declared before `remote`,
        // so it drops first.
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(raw))
        }
        .map_err(|err| format!("create_surface_unsafe(CoreAnimationLayer): {err}"))?;
        Ok(Self {
            surface: Some(surface),
            remote,
            config: None,
            requested_size: size,
            scale,
            layer_geometry: (size, scale),
            background_color,
            bg_dirty: false,
            requested_readback: readback,
            effective_readback: false,
            needs_reconfigure: false,
            skipped: 0,
        })
    }

    /// The context's number, for the browser's [`RemoteLayerHost`].
    pub fn context_id(&self) -> u32 {
        self.remote.context_id
    }

    /// The layer takes the size and scale last asked for, if it hasn't.
    fn sync_layer_geometry(&mut self) {
        let wanted = (self.requested_size, self.scale);
        if self.layer_geometry != wanted {
            self.remote.set_geometry(wanted.0, wanted.1);
            self.layer_geometry = wanted;
        }
    }
}

impl PlatformPresenter for RemoteLayerPresenter {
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
            .ok_or("no remote layer surface available to configure")?;
        // The browser's display isn't this process's to wait on: frames
        // are presented as they are drawn.
        let (config, readback_ok) = build_surface_config(
            surface,
            adapter,
            self.requested_size,
            self.requested_readback,
            false,
        )?;
        {
            let _no_submits = submit_lock.lock().unwrap_or_else(|e| e.into_inner());
            surface.configure(device, &config);
        }
        // What wgpu set of the layer as it configured, with the first frame.
        self.sync_layer_geometry();
        tracing::info!(
            size = ?self.requested_size,
            scale = self.scale,
            context_id = self.remote.context_id,
            present_mode = ?config.present_mode,
            readback = readback_ok,
            "viz_platform: configured macOS remote layer presenter"
        );
        self.config = Some(config);
        self.effective_readback = readback_ok;
        self.needs_reconfigure = false;
        self.skipped = 0;
        Ok(())
    }

    fn resize(&mut self, size: Size, scale: f32) {
        if scale.is_finite() && scale > 0.0 && scale != self.scale {
            self.scale = scale;
            // The layer's size in points changes with it.
            self.needs_reconfigure = true;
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
        if std::mem::take(&mut self.bg_dirty) {
            self.remote.set_background_color(self.background_color);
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
        if std::mem::take(&mut self.bg_dirty) {
            self.remote.set_background_color(self.background_color);
        }
        // With the swapchain's new size, not when it was asked for: a
        // layer larger than what it shows would place the old frame by
        // its gravity for a frame or two.
        if self.needs_reconfigure {
            self.sync_layer_geometry();
        }
        let (Some(surface), Some(config)) = (&self.surface, &self.config) else {
            return Err(PresentError::SkipFrame);
        };
        acquire_metal_texture(
            surface,
            config,
            device,
            submit_lock,
            &mut self.needs_reconfigure,
            &mut self.skipped,
        )
    }

    fn present(&mut self, queue: &wgpu::Queue, target: FrameTarget, _submit_lock: &Mutex<()>) {
        if let FrameTarget::Surface(surface_texture) = target {
            queue.present(surface_texture);
        }
        // What configuring the swapchain and a new size changed of the
        // layer goes with the frame.
        flush();
    }
}

/// The browser's half, on the UI thread: shows the GPU process's context
/// in the window (Chromium's `DisplayCALayerTree`).
pub struct RemoteLayerHost {
    api: RemoteLayerApi,
    root_layer: Retained<CALayer>,
    /// The `CALayerHost` shown and its context's number.
    host: Option<(Retained<CALayer>, u32)>,
}

impl RemoteLayerHost {
    /// For the window's view, whose layer gets `background_color` (what
    /// shows where the GPU process's layer isn't yet, as a window grows).
    /// On the UI thread, while the window lives.
    pub fn new(handles: NativeWindowHandles, background_color: Color) -> Result<Self, String> {
        let mtm = MainThreadMarker::new()
            .ok_or("RemoteLayerHost::new must be called on the main thread")?;
        let ns_view_ptr = extract_ns_view_ptr(handles)?;
        // SAFETY: `handles` borrows a live `NSView` on the UI main thread.
        let ns_view = unsafe { borrow_ns_view(ns_view_ptr, mtm)? };
        ns_view.setWantsLayer(true);
        let root_layer = ns_view
            .layer()
            .ok_or("NSView did not create a backing CALayer after setWantsLayer(true)")?;
        if let Some(window) = ns_view.window() {
            let ns_color = ns_color_from_srgb(background_color);
            window.setBackgroundColor(Some(&ns_color));
        }
        Self::for_layer(root_layer, background_color)
    }

    fn for_layer(root_layer: Retained<CALayer>, background_color: Color) -> Result<Self, String> {
        let api = RemoteLayerApi::find()?;
        // A hosted layer sits at its host's origin: the window's top left
        // only in a flipped layer, which a window's view has.
        if !root_layer.contentsAreFlipped() {
            return Err(
                "the window's layer isn't flipped: a hosted layer wouldn't stay at its top left"
                    .to_owned(),
            );
        }
        with_disabled_actions(|| {
            let bg = cg_color_from_srgb(background_color);
            root_layer.setBackgroundColor(Some(&bg));
        });
        Ok(Self {
            api,
            root_layer,
            host: None,
        })
    }

    /// Shows the context `context_id` names, in place of the one shown. A
    /// number that names no context shows the window's background.
    pub fn show(&mut self, context_id: u32) {
        if self
            .host
            .as_ref()
            .is_some_and(|(_, shown)| *shown == context_id)
        {
            return;
        }
        // SAFETY: `CALayerHost` is a `CALayer` subclass (Chromium's
        // declaration), so `new` returns a layer.
        let host: Retained<CALayer> = unsafe {
            let host: Retained<AnyObject> = msg_send![self.api.host_class, new];
            Retained::cast_unchecked(host)
        };
        host.setActions(Some(&disabled_layer_actions()));
        with_disabled_actions(|| {
            host.setAnchorPoint(CGPoint::new(0.0, 0.0));
            host.setPosition(CGPoint::new(0.0, 0.0));
            // SAFETY: `contextId` is a `uint32_t` property of `CALayerHost`
            // whose setter `find` checked.
            unsafe {
                let _: () = msg_send![&*host, setContextId: context_id];
            }
            self.root_layer.addSublayer(&host);
            if let Some((old, _)) = self.host.replace((host, context_id)) {
                old.removeFromSuperlayer();
            }
        });
    }

    /// The window's background, where the GPU process's layer isn't.
    pub fn set_background_color(&self, color: Color) {
        with_disabled_actions(|| {
            let bg = cg_color_from_srgb(color);
            self.root_layer.setBackgroundColor(Some(&bg));
        });
    }

    /// The number of the context shown.
    pub fn shown(&self) -> Option<u32> {
        self.host.as_ref().map(|(_, id)| *id)
    }
}

impl Drop for RemoteLayerHost {
    fn drop(&mut self) {
        if let Some((host, _)) = self.host.take() {
            with_disabled_actions(|| host.removeFromSuperlayer());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::ptr::NonNull;

    use objc2::runtime::Bool;
    use objc2_foundation::ns_string;
    use objc2_quartz_core::kCAGravityTopLeft;
    use raw_window_handle::{
        RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
    };

    use super::*;

    thread_local! {
        /// How many times this thread sent its layers' changes.
        pub(super) static FLUSHES: Cell<usize> = const { Cell::new(0) };
    }

    fn flushes() -> usize {
        FLUSHES.with(Cell::get)
    }

    fn points(width: f64, height: f64) -> CGSize {
        CGSize::new(width, height)
    }

    fn background(layer: &CALayer) -> [f64; 4] {
        let cg = layer.backgroundColor().expect("a background color");
        assert_eq!(
            objc2_core_graphics::CGColor::number_of_components(Some(&cg)),
            4
        );
        // SAFETY: `cg` is a live 4-component `CGColor` retained above.
        let components = unsafe {
            std::slice::from_raw_parts(objc2_core_graphics::CGColor::components(Some(&cg)), 4)
        };
        [components[0], components[1], components[2], components[3]]
    }

    fn srgb(color: Color) -> [f64; 4] {
        [color.r, color.g, color.b, color.a].map(|c| f64::from(c) / 255.0)
    }

    fn layer_of(context: &AnyObject) -> Option<Retained<CALayer>> {
        // SAFETY: as `RemoteLayer::new`'s `setLayer:`; the getter returns
        // the context's layer or nil.
        unsafe { msg_send![context, layer] }
    }

    #[test]
    fn this_macos_has_the_private_api() {
        assert_eq!(remote_layer_api_supported(), Ok(()));
    }

    /// The GPU process's half needs no `NSApplication` or main thread: a
    /// test's thread has neither.
    #[test]
    fn a_context_shows_a_layer_set_up_for_the_window_and_lets_go_of_it() {
        let api = RemoteLayerApi::find().unwrap();
        let dark = Color::rgb(53, 54, 58);
        let before = flushes();
        let remote = RemoteLayer::new(api, Size::new(800, 600), 2.0, dark).unwrap();
        assert!(flushes() > before, "what made the context is sent");
        assert_ne!(remote.context_id, 0);
        let shown = layer_of(&remote.context).expect("the context shows a layer");
        assert!(std::ptr::eq(
            Retained::as_ptr(&shown).cast::<u8>(),
            Retained::as_ptr(&remote.layer).cast::<u8>()
        ));

        // Physical px over the window's scale, at the host's origin.
        let layer = &remote.layer;
        assert_eq!(layer.bounds().size, points(400.0, 300.0));
        assert_eq!(layer.contentsScale(), 2.0);
        assert_eq!(layer.anchorPoint(), CGPoint::new(0.0, 0.0));
        assert_eq!(layer.position(), CGPoint::new(0.0, 0.0));
        // The context's root isn't flipped, though what hosts it is.
        // SAFETY: an immutable QuartzCore global.
        assert_eq!(&*layer.contentsGravity(), unsafe { kCAGravityTopLeft });
        assert!(layer.isOpaque());
        assert!(!layer.presentsWithTransaction());
        let actions = layer.actions().expect("implicit actions are disabled");
        for key in [ns_string!("bounds"), ns_string!("contentsScale")] {
            assert!(actions.objectForKey(key).is_some(), "{key}");
        }
        assert_eq!(background(layer), srgb(dark));

        // Not sent by itself: it goes with the frame drawn at that size.
        let before = flushes();
        remote.set_geometry(Size::new(1000, 500), 1.0);
        assert_eq!(flushes(), before);
        assert_eq!(layer.bounds().size, points(1000.0, 500.0));
        assert_eq!(layer.contentsScale(), 1.0);

        let light = Color::rgb(241, 243, 244);
        remote.set_background_color(light);
        assert_eq!(flushes(), before + 1);
        assert_eq!(background(layer), srgb(light));

        let context = remote.context.clone();
        drop(remote);
        assert_eq!(flushes(), before + 2);
        assert!(layer_of(&context).is_none(), "the context shows nothing");
    }

    /// What a frame is drawn with.
    struct Gpu {
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        submit_lock: Mutex<()>,
    }

    impl Gpu {
        fn for_presenter(instance: &wgpu::Instance, presenter: &RemoteLayerPresenter) -> Self {
            let adapter =
                pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    compatible_surface: presenter.compatible_surface(),
                    ..Default::default()
                }))
                .expect("a Metal adapter");
            let (device, queue) =
                pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                    .expect("a Metal device");
            Self {
                adapter,
                device,
                queue,
                submit_lock: Mutex::new(()),
            }
        }

        /// Draws and presents one frame; the size it was drawn at.
        fn frame(&self, presenter: &mut RemoteLayerPresenter) -> Size {
            let target = presenter
                .acquire_target(&self.device, &self.queue, &self.submit_lock)
                .expect("a drawable");
            let size = Size::new(target.texture().width(), target.texture().height());
            let view = target.texture().create_view(&Default::default());
            let mut encoder = self.device.create_command_encoder(&Default::default());
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLUE),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            self.queue.submit([encoder.finish()]);
            presenter.present(&self.queue, target, &self.submit_lock);
            size
        }
    }

    /// The layer takes a new size and scale with the frame drawn at them,
    /// and every frame sends what changed of it.
    #[test]
    fn the_layer_takes_a_new_size_and_scale_with_the_frame_drawn_at_them() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let mut presenter =
            RemoteLayerPresenter::new(&instance, Size::new(800, 600), 2.0, Color::WHITE, true)
                .unwrap();
        assert_ne!(presenter.context_id(), 0);
        let gpu = Gpu::for_presenter(&instance, &presenter);
        presenter
            .configure_for_device(&gpu.adapter, &gpu.device, &gpu.queue, &gpu.submit_lock)
            .unwrap();
        let layer = presenter.remote.layer.clone();
        assert_eq!(layer.bounds().size, points(400.0, 300.0));
        assert!(presenter.supports_readback());

        let before = flushes();
        assert_eq!(gpu.frame(&mut presenter), Size::new(800, 600));
        assert_eq!(flushes(), before + 1, "a frame sends what changed with it");

        presenter.resize(Size::new(1000, 500), 2.0);
        assert_eq!(
            layer.bounds().size,
            points(400.0, 300.0),
            "not before the frame"
        );
        assert_eq!(gpu.frame(&mut presenter), Size::new(1000, 500));
        assert_eq!(layer.bounds().size, points(500.0, 250.0));
        assert_eq!(layer.contentsScale(), 2.0);

        // Moved to a screen of another scale: the same pixels, more points.
        presenter.resize(Size::new(1000, 500), 1.0);
        assert_eq!(presenter.scale(), 1.0);
        assert_eq!(gpu.frame(&mut presenter), Size::new(1000, 500));
        assert_eq!(layer.bounds().size, points(1000.0, 500.0));
        assert_eq!(layer.contentsScale(), 1.0);

        // A scale that isn't one changes nothing.
        for scale in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            presenter.resize(Size::new(1000, 500), scale);
            assert_eq!(presenter.scale(), 1.0, "{scale}");
        }
        // An empty window keeps the last size.
        presenter.resize(Size::new(0, 0), 1.0);
        assert_eq!(gpu.frame(&mut presenter), Size::new(1000, 500));

        let dark = Color::rgb(53, 54, 58);
        presenter.set_background_color(dark);
        let before = flushes();
        presenter.flush_background(&gpu.device, &gpu.queue, &gpu.submit_lock);
        assert_eq!(flushes(), before + 1);
        assert_eq!(background(&layer), srgb(dark));
        // Once: nothing changed since.
        presenter.flush_background(&gpu.device, &gpu.queue, &gpu.submit_lock);
        assert_eq!(flushes(), before + 1);
    }

    /// The browser's half: a `CALayerHost` for the context last named, in
    /// the window's flipped layer.
    #[test]
    fn the_window_hosts_the_context_last_named() {
        let unflipped = CALayer::new();
        let err = RemoteLayerHost::for_layer(unflipped, Color::WHITE)
            .err()
            .unwrap();
        assert!(err.contains("flipped"), "{err}");

        let root = CALayer::new();
        root.setGeometryFlipped(true);
        let mut host = RemoteLayerHost::for_layer(root.clone(), Color::WHITE).unwrap();
        assert_eq!(host.shown(), None);
        assert_eq!(background(&root), srgb(Color::WHITE));
        // SAFETY: `root` is a live layer of this test's.
        let hosts = || unsafe { root.sublayers() }.map_or(Vec::new(), |layers| layers.to_vec());
        assert!(hosts().is_empty());
        let context_of = |layer: &CALayer| -> u32 {
            // SAFETY: a `CALayerHost`'s `uint32_t` `contextId`.
            unsafe { msg_send![layer, contextId] }
        };

        host.show(5);
        let [first] = hosts().try_into().unwrap();
        let class = AnyClass::get(c"CALayerHost").unwrap();
        // SAFETY: `isKindOfClass:` of a live object.
        let kind: Bool = unsafe { msg_send![&*first, isKindOfClass: class] };
        assert!(kind.as_bool());
        assert_eq!(context_of(&first), 5);
        assert_eq!(first.anchorPoint(), CGPoint::new(0.0, 0.0));
        assert_eq!(first.position(), CGPoint::new(0.0, 0.0));
        assert_eq!(host.shown(), Some(5));

        // The same context again: the same host.
        host.show(5);
        let [again] = hosts().try_into().unwrap();
        assert!(std::ptr::eq(
            Retained::as_ptr(&first),
            Retained::as_ptr(&again)
        ));

        // Another in its place.
        host.show(6);
        let [second] = hosts().try_into().unwrap();
        assert_eq!(context_of(&second), 6);
        assert_eq!(host.shown(), Some(6));

        let dark = Color::rgb(53, 54, 58);
        host.set_background_color(dark);
        assert_eq!(background(&root), srgb(dark));

        drop(host);
        assert!(hosts().is_empty());
    }

    #[test]
    fn the_window_half_needs_an_appkit_view_on_the_main_thread() {
        let handles = NativeWindowHandles {
            window: RawWindowHandle::Wayland(WaylandWindowHandle::new(NonNull::dangling())),
            display: RawDisplayHandle::Wayland(WaylandDisplayHandle::new(NonNull::dangling())),
        };
        let err = RemoteLayerHost::new(handles, Color::WHITE).err().unwrap();
        assert!(
            err.contains("AppKit") || err.contains("main thread"),
            "{err}"
        );
    }
}
