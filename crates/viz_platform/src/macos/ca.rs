//! macOS Core Animation presenter (`viz::SkiaOutputDevice` + `CARendererLayerTree`
//! equivalent for single-layer Metal presentation).
//!
//! Keeps `NSView` layer-backed (`wantsLayer = YES`, preserving AppKit's
//! `drawRect:`, IME, and `wgpu-hal`'s `NSWindow.occlusionState` check via
//! `superlayer` traversal) and attaches a custom `CAMetalLayer` subclass
//! (`MachopoMetalLayer`) beneath the view's backing `root_layer`:
//!
//! ```text
//! NSView (wantsLayer = YES, isFlipped = true in winit)
//!   └── root_layer (backing CALayer, theme backgroundColor)
//!         └── MachopoMetalLayer (CAMetalLayer subclass)
//!               • KVO-synced bounds & real backing contentsScale
//!               • contentsGravity = visual top-left (no resize stretching)
//!               • actions = NSNull dict + explicit CATransaction (no 0.25 s animation)
//!               • backgroundColor = theme backdrop (fills newly uncovered edges)
//!               • presentsWithTransaction = false (no CrGpuMain/AppKit deadlock)
//! ```

use std::ffi::c_void;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gfx::{Color, Size};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject};
use objc2::{
    AllocAnyThread as _, ClassType as _, DefinedClass as _, MainThreadMarker, define_class,
    msg_send,
};
use objc2_foundation::{
    NSDictionary, NSKeyValueChangeKey, NSKeyValueChangeNewKey, NSKeyValueObservingOptions, NSNull,
    NSNumber, NSObjectNSKeyValueObserverRegistration as _, NSString, NSValue, ns_string,
};
use objc2_quartz_core::{
    CAAction, CALayer, CALayerContentsGravity, CAMetalLayer, kCAGravityBottomLeft,
    kCAGravityTopLeft,
};

use super::{
    borrow_ns_view, cg_color_from_srgb, extract_ns_view_ptr, ns_color_from_srgb,
    with_disabled_actions,
};
use crate::presenter::{
    FrameTarget, NativeWindowHandles, PlatformPresenter, PresentError, SurfaceAcquireOutcome,
    acquire_surface_with_retry, apply_surface_resize, build_surface_config, sanitize_scale,
};

/// Returns the Core Animation `contentsGravity` constant that anchors stale
/// drawables at the **visual top-left** corner during interactive resize.
///
/// Per `CALayer.h`, `"bottom"` always means minimum Y and `"top"` always means
/// maximum Y in the layer's coordinate space:
/// - In flipped coordinates (`contents_are_flipped == true`, e.g. under a
///   flipped `NSView` where +Y points downward), minimum Y is the visual top,
///   so `kCAGravityBottomLeft` anchors at the visual top-left.
/// - In standard macOS unflipped coordinates (`contents_are_flipped == false`,
///   where +Y points upward), maximum Y is the visual top, so
///   `kCAGravityTopLeft` anchors at the visual top-left.
pub fn visual_top_left_gravity(contents_are_flipped: bool) -> &'static CALayerContentsGravity {
    // SAFETY: `kCAGravityBottomLeft` and `kCAGravityTopLeft` are immutable
    // QuartzCore constant `NSString` globals linked by Core Animation.
    unsafe {
        if contents_are_flipped {
            kCAGravityBottomLeft
        } else {
            kCAGravityTopLeft
        }
    }
}

/// Builds an `actions` dictionary mapping every layer property touched during
/// resize, display moves, or theme switches to `NSNull` so Core Animation
/// never triggers implicit 0.25 s interpolation animations.
fn disabled_layer_actions() -> Retained<NSDictionary<NSString, ProtocolObject<dyn CAAction>>> {
    let null = NSNull::null();
    let action: &ProtocolObject<dyn CAAction> = ProtocolObject::from_ref(&*null);
    let keys = [
        ns_string!("bounds"),
        ns_string!("position"),
        ns_string!("frame"),
        ns_string!("contents"),
        ns_string!("contentsScale"),
        ns_string!("backgroundColor"),
        ns_string!("sublayers"),
        ns_string!("opaque"),
        ns_string!("drawableSize"),
    ];
    let values = [action; 9];
    NSDictionary::from_slices(&keys, &values)
}

define_class!(
    /// Custom `CAMetalLayer` sublayer whose `frame` and `contentsScale` track
    /// its hosting `NSView`'s backing `root_layer` via KVO without stretching
    /// stale drawables or running implicit Core Animation transitions.
    //
    // SAFETY:
    // - `CAMetalLayer` permits subclassing with no extra requirements.
    // - `MachopoMetalLayer::drop` deregisters KVO observers using the stored
    //   `Weak<CALayer>` without calling overridden methods or retaining `self`.
    #[unsafe(super(CAMetalLayer))]
    #[name = "MachopoMetalLayer"]
    #[ivars = Weak<CALayer>]
    struct MachopoMetalLayer;

    // SAFETY: Selector and types match `NSObject(NSKeyValueObserving)` in
    // Foundation headers.
    impl MachopoMetalLayer {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn _observe_value(
            &self,
            key_path: Option<&NSString>,
            object: Option<&AnyObject>,
            change: Option<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
            context: *mut c_void,
        ) {
            self.observe_value(key_path, object, change, context);
        }
    }
);

impl Drop for MachopoMetalLayer {
    fn drop(&mut self) {
        if let Some(root_layer) = self.ivars().load() {
            // SAFETY: Both key paths were registered on `root_layer` with
            // `Self::kvo_context()` in `MachopoMetalLayer::new` and are removed
            // once here before `self` is deallocated.
            unsafe {
                root_layer.removeObserver_forKeyPath_context(
                    self,
                    ns_string!("contentsScale"),
                    Self::kvo_context(),
                );
                root_layer.removeObserver_forKeyPath_context(
                    self,
                    ns_string!("bounds"),
                    Self::kvo_context(),
                );
            }
        }
    }
}

impl MachopoMetalLayer {
    fn kvo_context() -> *mut c_void {
        std::ptr::from_ref::<AnyClass>(Self::class())
            .cast_mut()
            .cast()
    }

    fn new(root_layer: &CALayer, background_color: Color) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Weak::new(root_layer));
        // SAFETY: Sending `-[CAMetalLayer init]` to freshly allocated subclass
        // storage initializes the superclass cleanly.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };

        let actions = disabled_layer_actions();
        this.setActions(Some(&actions));

        with_disabled_actions(|| {
            // Attach to `root_layer` *before* querying `contentsAreFlipped()`
            // because Core Animation computes flippedness by walking ancestors.
            root_layer.addSublayer(&this);
            let gravity = visual_top_left_gravity(this.contentsAreFlipped());
            this.setContentsGravity(gravity);
            this.setPresentsWithTransaction(false);
            let bg = cg_color_from_srgb(background_color);
            this.setBackgroundColor(Some(&bg));
            root_layer.setBackgroundColor(Some(&bg));
        });

        // Observe the view backing layer's real `contentsScale` (independent
        // of any `--scale` logical override) and `bounds` so interactive resize
        // immediately repositions the sublayer at 1:1 without waiting for
        // `CrGpuMain`.
        // SAFETY: Both observers use `Self::kvo_context()` and are deregistered
        // in `Drop` while `self` is still valid.
        unsafe {
            root_layer.addObserver_forKeyPath_options_context(
                &this,
                ns_string!("contentsScale"),
                NSKeyValueObservingOptions::New | NSKeyValueObservingOptions::Initial,
                Self::kvo_context(),
            );
            root_layer.addObserver_forKeyPath_options_context(
                &this,
                ns_string!("bounds"),
                NSKeyValueObservingOptions::New | NSKeyValueObservingOptions::Initial,
                Self::kvo_context(),
            );
        }

        this
    }

    fn observe_value(
        &self,
        key_path: Option<&NSString>,
        object: Option<&AnyObject>,
        change: Option<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
        context: *mut c_void,
    ) {
        if context != Self::kvo_context() {
            // SAFETY: Unrecognized KVO context belongs to superclass; forward
            // with the exact `NSKeyValueObserving` signature.
            unsafe {
                let _: () = msg_send![
                    super(self),
                    observeValueForKeyPath: key_path,
                    ofObject: object,
                    change: change,
                    context: context,
                ];
            }
            return;
        }

        let Some(change) = change else {
            return;
        };
        // SAFETY: `NSKeyValueChangeNewKey` is an immutable Foundation constant.
        let key = unsafe { NSKeyValueChangeNewKey };
        let Some(new_value) = change.objectForKey(key) else {
            return;
        };

        with_disabled_actions(|| {
            if key_path == Some(ns_string!("contentsScale")) {
                if let Ok(number) = new_value.downcast::<NSNumber>() {
                    let scale = number.as_cgfloat();
                    if scale.is_finite() && scale > 0.0 {
                        self.setContentsScale(scale);
                    }
                }
            } else if key_path == Some(ns_string!("bounds"))
                && let Ok(value) = new_value.downcast::<NSValue>()
                && let Some(bounds) = value.get_rect()
            {
                self.setFrame(bounds);
            }
        });
    }
}

/// Owned Core Animation layer pair attached to a layer-backed `NSView`.
struct CATree {
    metal_layer: Retained<MachopoMetalLayer>,
    root_layer: Retained<CALayer>,
}

// SAFETY: Core Animation `CALayer` and `CAMetalLayer` properties are internally
// synchronized and safe to manipulate across threads inside explicit
// `CATransaction`s (as relied upon by `wgpu-hal`'s Metal surface and
// `raw-window-metal::Layer`). `CATree` is created on the UI main thread, moved
// once into `MacOSCoreAnimationPresenter`, and accessed exclusively via
// `&mut self` on `CrGpuMain` (never `Sync`).
unsafe impl Send for CATree {}

impl CATree {
    fn new(root_layer: Retained<CALayer>, background_color: Color) -> Self {
        let metal_layer = MachopoMetalLayer::new(&root_layer, background_color);
        Self {
            metal_layer,
            root_layer,
        }
    }

    fn metal_layer_ptr(&self) -> *mut c_void {
        Retained::as_ptr(&self.metal_layer).cast_mut().cast()
    }

    fn set_background_color(&self, color: Color) {
        with_disabled_actions(|| {
            let bg = cg_color_from_srgb(color);
            self.metal_layer.setBackgroundColor(Some(&bg));
            self.root_layer.setBackgroundColor(Some(&bg));
        });
    }

    fn ensure_present_settings(&self, color: Color) {
        with_disabled_actions(|| {
            self.metal_layer.setContentsGravity(visual_top_left_gravity(
                self.metal_layer.contentsAreFlipped(),
            ));
            self.metal_layer.setPresentsWithTransaction(false);
            let bg = cg_color_from_srgb(color);
            self.metal_layer.setBackgroundColor(Some(&bg));
            self.root_layer.setBackgroundColor(Some(&bg));
        });
    }
}

impl Drop for CATree {
    fn drop(&mut self) {
        with_disabled_actions(|| {
            self.metal_layer.removeFromSuperlayer();
        });
    }
}

fn create_surface_for_metal_layer(
    instance: &wgpu::Instance,
    ca_tree: &CATree,
) -> Result<wgpu::Surface<'static>, String> {
    let raw = ca_tree.metal_layer_ptr();
    // SAFETY: `raw` points to a live `MachopoMetalLayer` (subclass of
    // `CAMetalLayer`) retained by `ca_tree`. `wgpu-hal`'s Metal backend
    // immediately retains the layer inside `Surface::from_layer`, and
    // `MacOSCoreAnimationPresenter` declares `surface` strictly before
    // `ca_tree` so the `wgpu::Surface` drops before `CATree::drop` detaches
    // the layer from `root_layer`.
    unsafe { instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(raw)) }
        .map_err(|err| format!("create_surface_unsafe(CoreAnimationLayer): {err}"))
}

/// Core Animation [`PlatformPresenter`] for macOS windows.
pub struct MacOSCoreAnimationPresenter {
    // CRITICAL DROP ORDER: `surface` MUST drop before `ca_tree` so `wgpu-hal`
    // releases its swapchain references before `CATree::drop` detaches
    // `MachopoMetalLayer` from `root_layer` and deregisters KVO observers.
    surface: Option<wgpu::Surface<'static>>,
    ca_tree: CATree,
    config: Option<wgpu::SurfaceConfiguration>,
    requested_size: Size,
    scale: f32,
    background_color: Color,
    bg_dirty: bool,
    requested_readback: bool,
    effective_readback: bool,
    prefer_mailbox: bool,
    needs_reconfigure: bool,
    skipped: u64,
}

impl MacOSCoreAnimationPresenter {
    /// Attaches a non-stretching `CAMetalLayer` sublayer with theme backdrop to
    /// the window's `NSView` and wraps it in a `wgpu::Surface` on `instance`.
    ///
    /// Must be called on the UI main thread while the window handle is alive;
    /// the returned presenter is then moved to `CrGpuMain`.
    pub fn new(
        handles: NativeWindowHandles,
        instance: &wgpu::Instance,
        size: Size,
        scale: f32,
        background_color: Color,
        readback: bool,
        prefer_mailbox: bool,
    ) -> Result<Self, String> {
        let mtm = MainThreadMarker::new().ok_or_else(|| {
            "MacOSCoreAnimationPresenter::new must be called on the main thread".to_owned()
        })?;
        let ns_view_ptr = extract_ns_view_ptr(handles)?;
        // SAFETY: `handles` borrows a live `NSView` on the UI main thread whose
        // lifetime outlives this presenter (enforced by `BrowserWindow::shutdown`
        // joining Viz before destroying the window).
        let ns_view = unsafe { borrow_ns_view(ns_view_ptr, mtm)? };

        ns_view.setWantsLayer(true);
        let root_layer = ns_view.layer().ok_or_else(|| {
            "NSView did not create a backing CALayer after setWantsLayer(true)".to_owned()
        })?;

        if let Some(window) = ns_view.window() {
            let ns_color = ns_color_from_srgb(background_color);
            window.setBackgroundColor(Some(&ns_color));
        }

        let ca_tree = CATree::new(root_layer, background_color);
        let surface = create_surface_for_metal_layer(instance, &ca_tree)?;

        Ok(Self {
            surface: Some(surface),
            ca_tree,
            config: None,
            requested_size: Size::new(size.width.max(1), size.height.max(1)),
            scale: sanitize_scale(scale),
            background_color,
            bg_dirty: false,
            requested_readback: readback,
            effective_readback: false,
            prefer_mailbox,
            needs_reconfigure: false,
            skipped: 0,
        })
    }
}

/// Convenience constructor for [`MacOSCoreAnimationPresenter`].
pub fn create_ca_presenter(
    handles: NativeWindowHandles,
    instance: &wgpu::Instance,
    size: Size,
    scale: f32,
    background_color: Color,
    readback: bool,
    prefer_mailbox: bool,
) -> Result<MacOSCoreAnimationPresenter, String> {
    MacOSCoreAnimationPresenter::new(
        handles,
        instance,
        size,
        scale,
        background_color,
        readback,
        prefer_mailbox,
    )
}

impl PlatformPresenter for MacOSCoreAnimationPresenter {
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
            .ok_or("no Core Animation surface available to configure")?;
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
        self.ca_tree.ensure_present_settings(self.background_color);
        self.config = Some(config);
        self.effective_readback = readback_ok;
        self.needs_reconfigure = false;
        self.bg_dirty = false;
        self.skipped = 0;

        tracing::info!(
            size = ?self.requested_size,
            present_mode = ?self.config.as_ref().map(|c| c.present_mode),
            readback = readback_ok,
            flipped = self.ca_tree.metal_layer.contentsAreFlipped(),
            "viz_platform: configured macOS Core Animation presenter"
        );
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
        if self.bg_dirty {
            self.ca_tree.set_background_color(self.background_color);
            self.bg_dirty = false;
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

    fn acquire_target(
        &mut self,
        device: &wgpu::Device,
        _queue: &wgpu::Queue,
        submit_lock: &Mutex<()>,
    ) -> Result<FrameTarget, PresentError> {
        if self.bg_dirty {
            self.ca_tree.set_background_color(self.background_color);
            self.bg_dirty = false;
        }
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
                        "viz_platform: waited for next Core Animation surface texture"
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

    fn present(&mut self, queue: &wgpu::Queue, target: FrameTarget) {
        if let FrameTarget::Surface(surface_texture) = target {
            queue.present(surface_texture);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ptr::NonNull;

    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use raw_window_handle::{
        RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
    };

    use super::*;

    #[test]
    fn visual_top_left_gravity_accounts_for_flipped_coordinates() {
        // SAFETY: QuartzCore gravity constants are immutable static globals.
        let (bottom_left, top_left) = unsafe { (kCAGravityBottomLeft, kCAGravityTopLeft) };
        assert_eq!(visual_top_left_gravity(true), bottom_left);
        assert_eq!(visual_top_left_gravity(false), top_left);
    }

    fn assert_cg_color_matches(layer: &CALayer, expected: Color) {
        let cg = layer
            .backgroundColor()
            .expect("layer must have a backgroundColor");
        assert_eq!(
            objc2_core_graphics::CGColor::number_of_components(Some(&cg)),
            4
        );
        // SAFETY: `cg` is a live 4-component sRGB `CGColor` retained above.
        let comps = unsafe {
            std::slice::from_raw_parts(objc2_core_graphics::CGColor::components(Some(&cg)), 4)
        };
        assert!((comps[0] - f64::from(expected.r) / 255.0).abs() < 1e-5);
        assert!((comps[1] - f64::from(expected.g) / 255.0).abs() < 1e-5);
        assert!((comps[2] - f64::from(expected.b) / 255.0).abs() < 1e-5);
        assert!((comps[3] - f64::from(expected.a) / 255.0).abs() < 1e-5);
    }

    #[test]
    fn metal_layer_tracks_bounds_scale_gravity_actions_and_backdrop_without_leaking() {
        let root_flipped = CALayer::new();
        root_flipped.setGeometryFlipped(true);
        root_flipped.setContentsScale(2.0);
        root_flipped.setBounds(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(640.0, 480.0),
        ));

        let dark = Color::rgb(53, 54, 58);
        let tree = CATree::new(root_flipped.clone(), dark);

        // Initial KVO sync matches bounds, backing scale, visual top-left
        // gravity for flipped coordinates, disabled actions, and no transaction present.
        assert_eq!(tree.metal_layer.contentsScale(), 2.0);
        assert_eq!(tree.metal_layer.bounds().size, CGSize::new(640.0, 480.0));
        assert!(tree.metal_layer.contentsAreFlipped());
        // SAFETY: `kCAGravityBottomLeft` is an immutable QuartzCore global.
        let bottom_left = unsafe { kCAGravityBottomLeft };
        assert_eq!(&*tree.metal_layer.contentsGravity(), bottom_left);
        assert!(!tree.metal_layer.presentsWithTransaction());
        let actions = tree
            .metal_layer
            .actions()
            .expect("implicit actions must be disabled");
        for key in [
            ns_string!("bounds"),
            ns_string!("position"),
            ns_string!("frame"),
            ns_string!("contents"),
            ns_string!("contentsScale"),
            ns_string!("backgroundColor"),
        ] {
            assert!(
                actions.objectForKey(key).is_some(),
                "missing NSNull action for {key}"
            );
        }
        assert_cg_color_matches(&tree.metal_layer, dark);
        assert_cg_color_matches(&root_flipped, dark);

        // Subsequent root layer resizes and display scale changes propagate
        // immediately via KVO.
        root_flipped.setBounds(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(1024.0, 768.0),
        ));
        root_flipped.setContentsScale(3.0);
        assert_eq!(tree.metal_layer.bounds().size, CGSize::new(1024.0, 768.0));
        assert_eq!(tree.metal_layer.contentsScale(), 3.0);

        // Theme color update synchronizes both the metal sublayer and root layer.
        let light = Color::rgb(241, 243, 244);
        tree.set_background_color(light);
        assert_cg_color_matches(&tree.metal_layer, light);
        assert_cg_color_matches(&root_flipped, light);

        // Drop detaches sublayer and deregisters KVO so later mutations on
        // `root_flipped` do not crash.
        drop(tree);
        // SAFETY: `root_flipped` is a valid `CALayer` owned locally in this test.
        assert!(unsafe { root_flipped.sublayers() }.is_none_or(|layers| layers.is_empty()));
        root_flipped.setContentsScale(1.0);
        root_flipped.setBounds(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(320.0, 240.0),
        ));

        // Unflipped root layer uses `kCAGravityTopLeft`.
        let root_unflipped = CALayer::new();
        root_unflipped.setGeometryFlipped(false);
        let unflipped_tree = CATree::new(root_unflipped, Color::WHITE);
        assert!(!unflipped_tree.metal_layer.contentsAreFlipped());
        // SAFETY: `kCAGravityTopLeft` is an immutable QuartzCore global.
        let top_left = unsafe { kCAGravityTopLeft };
        assert_eq!(&*unflipped_tree.metal_layer.contentsGravity(), top_left);
    }

    #[test]
    fn ca_presenter_rejects_non_appkit_handle_or_off_main_thread() {
        let handles = NativeWindowHandles {
            window: RawWindowHandle::Wayland(WaylandWindowHandle::new(NonNull::dangling())),
            display: RawDisplayHandle::Wayland(WaylandDisplayHandle::new(NonNull::dangling())),
        };
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let err = create_ca_presenter(
            handles,
            &instance,
            Size::new(800, 600),
            2.0,
            Color::WHITE,
            false,
            true,
        )
        .err()
        .expect("non-AppKit handle or non-main thread must fail cleanly");
        assert!(
            err.contains("AppKit") || err.contains("main thread"),
            "unexpected error: {err}"
        );
    }
}
