//! Windows DirectComposition presenter (`gl::DCompPresenter` /
//! `viz::SkiaOutputDeviceDComp`).
//!
//! Owns a two-visual DirectComposition tree bound to the window's `HWND`:
//!
//! ```text
//! IDCompositionTarget (HWND, topmost = true)
//!   └── root_visual
//!         ├── bg_visual      (1×1 swapchain scaled 32768×32768, nearest-neighbor)
//!         └── content_visual (content swapchain, 1:1 physical pixels)
//! ```
//!
//! Paired with `WS_EX_NOREDIRECTIONBITMAP`, this eliminates GDI redirection
//! bitmap flashes and HWND swapchain stretching during interactive resize: the
//! old content frame remains anchored at 1:1 from `(0, 0)` while uncovered
//! right/bottom edges immediately show `bg_visual`'s theme color at zero
//! per-frame GPU cost.

use std::ffi::c_void;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gfx::{Color, Size};
use raw_window_handle::RawWindowHandle;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::DirectComposition::{
    DCOMPOSITION_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, IDCompositionDevice,
    IDCompositionScaleTransform, IDCompositionTarget, IDCompositionVisual,
};
use windows::core::{IUnknown, Interface as _};

use super::DCompLib;
use crate::presenter::{
    FrameTarget, NativeWindowHandles, PlatformPresenter, PresentError, SurfaceAcquireOutcome,
    acquire_surface_with_retry, apply_surface_resize, build_surface_config, clear_color_for_format,
    sanitize_scale, select_present_mode, swap_chain_alpha_mode, swap_chain_format,
};

/// Scale factor applied to the 1×1 theme-color background visual so it covers
/// any desktop monitor size up to 32K×32K while DWM clips it strictly to the
/// `HWND` client area.
const BG_VISUAL_SCALE: f32 = 32_768.0;

/// Owned DirectComposition visual tree attached to a Win32 `HWND`.
struct DCompTree {
    // Drop order: child visuals and transform first, then root visual, then
    // HWND target, and finally the DirectComposition device that created them.
    content_visual: IDCompositionVisual,
    bg_visual: IDCompositionVisual,
    _bg_scale: IDCompositionScaleTransform,
    _root_visual: IDCompositionVisual,
    _target: IDCompositionTarget,
    device: IDCompositionDevice,
}

// SAFETY: DirectComposition COM interfaces (`IDCompositionDevice`,
// `IDCompositionTarget`, `IDCompositionVisual`, `IDCompositionScaleTransform`)
// are free-threaded per Microsoft documentation and safe to call across threads
// when externally synchronized. `DCompTree` is constructed on the UI thread,
// moved once into `WindowsDCompPresenter`, and thereafter accessed exclusively
// via `&mut self` on `CrGpuMain` (never `Sync`).
unsafe impl Send for DCompTree {}

impl DCompTree {
    fn new(hwnd: HWND) -> Result<Self, String> {
        let lib = DCompLib::load().ok_or("dcomp.dll is not available")?;
        let device = lib.create_device()?;

        // SAFETY: `device` is a valid `IDCompositionDevice`, and `hwnd` is a
        // live top-level Win32 window handle whose lifetime outlives this
        // presenter (enforced by `BrowserWindow::shutdown` joining Viz before
        // destroying the window).
        let target = unsafe { device.CreateTargetForHwnd(hwnd, true) }
            .map_err(|err| format!("IDCompositionDevice::CreateTargetForHwnd: {err}"))?;
        // SAFETY: `device` is a valid `IDCompositionDevice`.
        let root_visual = unsafe { device.CreateVisual() }
            .map_err(|err| format!("IDCompositionDevice::CreateVisual(root): {err}"))?;
        // SAFETY: `device` is a valid `IDCompositionDevice`.
        let bg_visual = unsafe { device.CreateVisual() }
            .map_err(|err| format!("IDCompositionDevice::CreateVisual(bg): {err}"))?;
        // SAFETY: `device` is a valid `IDCompositionDevice`.
        let content_visual = unsafe { device.CreateVisual() }
            .map_err(|err| format!("IDCompositionDevice::CreateVisual(content): {err}"))?;
        // SAFETY: `device` is a valid `IDCompositionDevice`.
        let bg_scale = unsafe { device.CreateScaleTransform() }
            .map_err(|err| format!("IDCompositionDevice::CreateScaleTransform: {err}"))?;

        // SAFETY: All COM interfaces above were created on `device` and are
        // exclusively owned here while assembling the visual tree.
        unsafe {
            bg_scale
                .SetScaleX2(BG_VISUAL_SCALE)
                .map_err(|err| format!("IDCompositionScaleTransform::SetScaleX2: {err}"))?;
            bg_scale
                .SetScaleY2(BG_VISUAL_SCALE)
                .map_err(|err| format!("IDCompositionScaleTransform::SetScaleY2: {err}"))?;
            bg_visual
                .SetTransform(&bg_scale)
                .map_err(|err| format!("IDCompositionVisual::SetTransform(bg): {err}"))?;
            bg_visual
                .SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR)
                .map_err(|err| {
                    format!("IDCompositionVisual::SetBitmapInterpolationMode(bg): {err}")
                })?;
            root_visual
                .AddVisual(&bg_visual, false, None)
                .map_err(|err| format!("IDCompositionVisual::AddVisual(bg): {err}"))?;
            root_visual
                .AddVisual(&content_visual, true, Some(&bg_visual))
                .map_err(|err| format!("IDCompositionVisual::AddVisual(content): {err}"))?;
            target
                .SetRoot(&root_visual)
                .map_err(|err| format!("IDCompositionTarget::SetRoot: {err}"))?;
            device
                .Commit()
                .map_err(|err| format!("IDCompositionDevice::Commit: {err}"))?;
        }

        Ok(Self {
            content_visual,
            bg_visual,
            _bg_scale: bg_scale,
            _root_visual: root_visual,
            _target: target,
            device,
        })
    }

    fn commit(&self) {
        // SAFETY: `self.device` is a valid `IDCompositionDevice` exclusively
        // accessed through `&mut WindowsDCompPresenter`.
        if let Err(err) = unsafe { self.device.Commit() } {
            tracing::warn!(%err, "viz_platform: IDCompositionDevice::Commit failed");
        }
    }

    fn detach_surfaces(&self) {
        // SAFETY: `content_visual`, `bg_visual`, and `device` are valid COM
        // objects owned by `self`; clearing visual contents before releasing
        // swapchains guarantees DWM drops references to old back buffers.
        unsafe {
            let _ = self.content_visual.SetContent(Option::<&IUnknown>::None);
            let _ = self.bg_visual.SetContent(Option::<&IUnknown>::None);
            let _ = self.device.Commit();
        }
    }
}

impl Drop for DCompTree {
    fn drop(&mut self) {
        self.detach_surfaces();
    }
}

fn create_surface_for_visual(
    instance: &wgpu::Instance,
    visual: &IDCompositionVisual,
) -> Result<wgpu::Surface<'static>, String> {
    let raw = visual.as_raw();
    // SAFETY: `visual` is a live `IDCompositionVisual` owned by `DCompTree`.
    // `wgpu-hal`'s DX12 backend immediately clones the COM reference inside
    // `create_surface_unsafe`, and `WindowsDCompPresenter` declares its
    // `wgpu::Surface` fields strictly before `dcomp` so every surface drops
    // before `DCompTree` detaches and releases the visual tree.
    unsafe { instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CompositionVisual(raw)) }
        .map_err(|err| format!("create_surface_unsafe(CompositionVisual): {err}"))
}

fn build_bg_surface_config(
    surface: &wgpu::Surface<'_>,
    adapter: &wgpu::Adapter,
) -> Result<wgpu::SurfaceConfiguration, String> {
    let caps = surface.get_capabilities(adapter);
    let format = swap_chain_format(&caps.formats).ok_or("bg surface reports no formats")?;
    let mut config = surface
        .get_default_config(adapter, 1, 1)
        .ok_or("bg surface is not supported by the adapter")?;
    config.format = format;
    config.alpha_mode = swap_chain_alpha_mode(&caps.alpha_modes);
    // Prefer Mailbox so presenting the 1×1 backdrop color never blocks CrGpuMain
    // for a full VSync period.
    config.present_mode = select_present_mode(&caps.present_modes, true);
    config.usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
    config.desired_maximum_frame_latency = 1;
    Ok(config)
}

/// DirectComposition [`PlatformPresenter`] for Windows windows.
pub struct WindowsDCompPresenter {
    // CRITICAL DROP ORDER: both `wgpu::Surface`s MUST drop before `dcomp` so
    // their DXGI swapchains release before `DCompTree::drop` detaches visual
    // contents and releases the DirectComposition target and device.
    content_surface: Option<wgpu::Surface<'static>>,
    bg_surface: Option<wgpu::Surface<'static>>,
    dcomp: DCompTree,
    content_config: Option<wgpu::SurfaceConfiguration>,
    bg_config: Option<wgpu::SurfaceConfiguration>,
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

impl WindowsDCompPresenter {
    /// Creates a DirectComposition visual tree on the window's `HWND` and wraps
    /// both its 1×1 backdrop visual and primary content visual in
    /// `wgpu::Surface`s on `instance`.
    ///
    /// Must be called on the UI thread while the window handle is alive; the
    /// returned presenter is then moved to `CrGpuMain`.
    pub fn new(
        handles: NativeWindowHandles,
        instance: &wgpu::Instance,
        size: Size,
        scale: f32,
        background_color: Color,
        readback: bool,
        prefer_mailbox: bool,
    ) -> Result<Self, String> {
        let hwnd = match handles.window {
            RawWindowHandle::Win32(win32) => HWND(win32.hwnd.get() as *mut c_void),
            other => {
                return Err(format!(
                    "WindowsDCompPresenter requires a Win32 window handle, got {other:?}"
                ));
            }
        };

        let dcomp = DCompTree::new(hwnd)?;
        let bg_surface = create_surface_for_visual(instance, &dcomp.bg_visual)?;
        let content_surface = create_surface_for_visual(instance, &dcomp.content_visual)?;

        Ok(Self {
            content_surface: Some(content_surface),
            bg_surface: Some(bg_surface),
            dcomp,
            content_config: None,
            bg_config: None,
            requested_size: Size::new(size.width.max(1), size.height.max(1)),
            scale: sanitize_scale(scale),
            background_color,
            bg_dirty: true,
            requested_readback: readback,
            effective_readback: false,
            prefer_mailbox,
            needs_reconfigure: false,
            skipped: 0,
        })
    }

    fn paint_background(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        submit_lock: &Mutex<()>,
    ) {
        if !self.bg_dirty {
            return;
        }
        let (Some(surface), Some(config)) = (&self.bg_surface, &self.bg_config) else {
            return;
        };
        let dcomp = &self.dcomp;
        let mut needs_reconfigure = false;
        let acquired = acquire_surface_with_retry(
            &mut needs_reconfigure,
            || {
                let _no_submits = submit_lock.lock().unwrap_or_else(|e| e.into_inner());
                surface.configure(device, config);
                dcomp.commit();
            },
            || SurfaceAcquireOutcome::from(surface.get_current_texture()),
        );
        let Ok(frame) = acquired else {
            tracing::debug!(
                "viz_platform: could not acquire 1x1 DirectComposition backdrop surface; will retry"
            );
            return;
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let clear = clear_color_for_format(self.background_color, config.format);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("viz_platform dcomp background"),
        });
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("viz_platform dcomp background clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        {
            let _submitting = submit_lock.lock().unwrap_or_else(|e| e.into_inner());
            queue.submit([encoder.finish()]);
        }
        queue.present(frame);
        self.bg_dirty = false;
    }
}

/// Convenience constructor for [`WindowsDCompPresenter`].
pub fn create_dcomp_presenter(
    handles: NativeWindowHandles,
    instance: &wgpu::Instance,
    size: Size,
    scale: f32,
    background_color: Color,
    readback: bool,
    prefer_mailbox: bool,
) -> Result<WindowsDCompPresenter, String> {
    WindowsDCompPresenter::new(
        handles,
        instance,
        size,
        scale,
        background_color,
        readback,
        prefer_mailbox,
    )
}

impl PlatformPresenter for WindowsDCompPresenter {
    fn compatible_surface(&self) -> Option<&wgpu::Surface<'static>> {
        self.content_surface.as_ref()
    }

    fn configure_for_device(
        &mut self,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        submit_lock: &Mutex<()>,
    ) -> Result<(), String> {
        let bg_surface = self
            .bg_surface
            .as_ref()
            .ok_or("no DirectComposition background surface to configure")?;
        let content_surface = self
            .content_surface
            .as_ref()
            .ok_or("no DirectComposition content surface to configure")?;

        let bg_config = build_bg_surface_config(bg_surface, adapter)?;
        let (content_config, readback_ok) = build_surface_config(
            content_surface,
            adapter,
            self.requested_size,
            self.requested_readback,
            self.prefer_mailbox,
        )?;

        {
            let _no_submits = submit_lock.lock().unwrap_or_else(|e| e.into_inner());
            bg_surface.configure(device, &bg_config);
            content_surface.configure(device, &content_config);
        }
        // `wgpu-hal`'s `SurfaceTarget::Visual` calls `visual.SetContent(sc)`
        // without calling `IDCompositionDevice::Commit()`, so commit the tree
        // now to bind both swapchains atomically in DWM.
        self.dcomp.commit();

        self.bg_config = Some(bg_config);
        self.content_config = Some(content_config);
        self.effective_readback = readback_ok;
        self.needs_reconfigure = false;
        self.skipped = 0;
        self.bg_dirty = true;
        self.paint_background(device, queue, submit_lock);

        tracing::info!(
            size = ?self.requested_size,
            present_mode = ?self.content_config.as_ref().map(|c| c.present_mode),
            readback = readback_ok,
            "viz_platform: configured Windows DirectComposition presenter"
        );
        Ok(())
    }

    fn prepare_for_device_lost(&mut self, instance: &wgpu::Instance) -> Result<(), String> {
        // Release swapchains tied to the lost DX12 device before detaching
        // visuals and creating fresh `wgpu::Surface`s on the existing tree.
        self.content_surface = None;
        self.bg_surface = None;
        self.content_config = None;
        self.bg_config = None;
        self.dcomp.detach_surfaces();

        self.bg_surface = Some(create_surface_for_visual(instance, &self.dcomp.bg_visual)?);
        self.content_surface = Some(create_surface_for_visual(
            instance,
            &self.dcomp.content_visual,
        )?);
        self.bg_dirty = true;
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
        if let Some(config) = &mut self.content_config {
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
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        submit_lock: &Mutex<()>,
    ) {
        self.paint_background(device, queue, submit_lock);
    }

    fn size(&self) -> Size {
        self.content_config
            .as_ref()
            .map_or(self.requested_size, |c| Size::new(c.width, c.height))
    }

    fn scale(&self) -> f32 {
        self.scale
    }

    fn format(&self) -> wgpu::TextureFormat {
        self.content_config
            .as_ref()
            .map_or(wgpu::TextureFormat::Bgra8Unorm, |c| c.format)
    }

    fn supports_readback(&self) -> bool {
        self.effective_readback
    }

    fn acquire_target(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        submit_lock: &Mutex<()>,
    ) -> Result<FrameTarget, PresentError> {
        if self.bg_dirty {
            self.paint_background(device, queue, submit_lock);
        }
        let (Some(surface), Some(config)) = (&self.content_surface, &self.content_config) else {
            return Err(PresentError::SkipFrame);
        };
        let dcomp = &self.dcomp;
        let result = acquire_surface_with_retry(
            &mut self.needs_reconfigure,
            || {
                let _no_submits = submit_lock.lock().unwrap_or_else(|e| e.into_inner());
                surface.configure(device, config);
                // Commit in case `wgpu-hal` recreated the composition swapchain
                // and rebound `content_visual.SetContent`.
                dcomp.commit();
            },
            || {
                let asked = Instant::now();
                let current = surface.get_current_texture();
                let waited = asked.elapsed();
                if waited > Duration::from_millis(100) {
                    tracing::debug!(
                        ?waited,
                        "viz_platform: waited for next DComp surface texture"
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
        if let FrameTarget::Surface(surface_texture) = target {
            queue.present(surface_texture);
        }
    }
}

#[cfg(test)]
mod tests {
    use raw_window_handle::{RawDisplayHandle, WaylandDisplayHandle, WaylandWindowHandle};
    use std::ptr::NonNull;

    use super::*;

    #[test]
    fn dcomp_presenter_rejects_non_win32_handle() {
        let handles = NativeWindowHandles {
            window: RawWindowHandle::Wayland(WaylandWindowHandle::new(NonNull::dangling())),
            display: RawDisplayHandle::Wayland(WaylandDisplayHandle::new(NonNull::dangling())),
        };
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let err = create_dcomp_presenter(
            handles,
            &instance,
            Size::new(800, 600),
            1.0,
            Color::WHITE,
            false,
            true,
        )
        .err()
        .expect("non-Win32 handle must fail cleanly");
        assert!(err.contains("Win32"), "unexpected error: {err}");
    }
}
