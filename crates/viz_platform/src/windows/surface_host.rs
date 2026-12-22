//! What a window shows of what Viz draws, on Windows: the window's
//! DirectComposition tree (Chromium's `gl::DCLayerTree`), whose visuals
//! show composition surfaces.
//!
//! ```text
//! IDCompositionTarget (HWND, topmost = true)
//!   └── root_visual
//!         ├── bg_visual      (1×1 backdrop surface scaled 32768×32768, nearest-neighbor)
//!         └── content_visual (content surface, 1:1 physical pixels)
//! ```
//!
//! A composition surface is a kernel object, known by its handle: Viz makes
//! a swap chain on it ([`super::dcomp`]), whose presents go to DWM with
//! nothing done here, and the tree shows it from the window's own process,
//! the only one DirectComposition lets have a tree on the window (Chromium
//! has the tree and a child window for it in the GPU process, and shows a
//! protected video's surface, which another process draws, this way).
//!
//! Paired with `WS_EX_NOREDIRECTIONBITMAP`, this eliminates GDI redirection
//! bitmap flashes and HWND swapchain stretching during interactive resize: the
//! old content frame remains anchored at 1:1 from `(0, 0)` while uncovered
//! right/bottom edges immediately show `bg_visual`'s theme color at zero
//! per-frame GPU cost.

use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle as _, OwnedHandle};

use raw_window_handle::RawWindowHandle;
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Graphics::DirectComposition::{
    DCOMPOSITION_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, IDCompositionDevice,
    IDCompositionScaleTransform, IDCompositionTarget, IDCompositionVisual,
};
use windows::core::IUnknown;

use super::DCompLib;
use crate::presenter::NativeWindowHandles;

/// Scale factor applied to the 1×1 theme-color background visual so it covers
/// any desktop monitor size up to 32K×32K while DWM clips it strictly to the
/// `HWND` client area.
const BG_VISUAL_SCALE: f32 = 32_768.0;

/// The two composition surfaces a window shows, by their handles: the
/// content's, and the 1×1 backdrop's. A surface takes one swap chain at a
/// time; the next is made on it once the last has been let go.
#[derive(Debug)]
pub struct WindowSurfaces {
    pub(super) content: OwnedHandle,
    pub(super) backdrop: OwnedHandle,
}

impl WindowSurfaces {
    /// Two new surfaces, which show nothing until a swap chain on them
    /// presents.
    pub fn new() -> Result<Self, String> {
        let lib = DCompLib::load().ok_or("dcomp.dll is not available")?;
        Ok(Self {
            content: lib.create_surface_handle()?,
            backdrop: lib.create_surface_handle()?,
        })
    }

    /// Other handles to the same surfaces.
    fn try_clone(&self) -> std::io::Result<Self> {
        Ok(Self {
            content: self.content.try_clone()?,
            backdrop: self.backdrop.try_clone()?,
        })
    }
}

/// The window's tree and the surfaces it shows. The UI thread's alone (its
/// COM objects aren't `Send`), which makes it before Viz starts and lets go
/// of it once Viz has ended, while the window is alive.
pub struct SurfaceHost {
    // Drop order: the tree lets go of the surfaces before their handles go.
    _tree: DCompTree,
    shown: WindowSurfaces,
}

impl SurfaceHost {
    /// A tree on the window `handles` is of, showing two new surfaces.
    pub fn new(handles: NativeWindowHandles) -> Result<Self, String> {
        let hwnd = match handles.window {
            RawWindowHandle::Win32(win32) => HWND(win32.hwnd.get() as *mut c_void),
            other => {
                return Err(format!(
                    "SurfaceHost requires a Win32 window handle, got {other:?}"
                ));
            }
        };
        let shown = WindowSurfaces::new()?;
        let tree = DCompTree::new(hwnd)?;
        tree.show(&shown)?;
        Ok(Self { _tree: tree, shown })
    }

    /// The surfaces the window shows, for what draws into them.
    pub fn surfaces(&self) -> Result<WindowSurfaces, String> {
        self.shown
            .try_clone()
            .map_err(|err| format!("another handle to a composition surface: {err}"))
    }
}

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

impl DCompTree {
    fn new(hwnd: HWND) -> Result<Self, String> {
        let lib = DCompLib::load().ok_or("dcomp.dll is not available")?;
        let device = lib.create_device()?;

        // SAFETY: `device` is a valid `IDCompositionDevice`, and `hwnd` is a
        // live top-level Win32 window handle whose lifetime outlives this tree
        // (the shell lets go of its `SurfaceHost` before the window).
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

    /// The visuals show `surfaces` from DWM's next frame on, both at once.
    fn show(&self, surfaces: &WindowSurfaces) -> Result<(), String> {
        for (visual, handle) in [
            (&self.content_visual, &surfaces.content),
            (&self.bg_visual, &surfaces.backdrop),
        ] {
            // SAFETY: `self.device` is a valid `IDCompositionDevice`, and
            // `handle` a composition surface's, open for the call.
            let surface = unsafe {
                self.device
                    .CreateSurfaceFromHandle(HANDLE(handle.as_raw_handle()))
            }
            .map_err(|err| format!("IDCompositionDevice::CreateSurfaceFromHandle: {err}"))?;
            // SAFETY: `visual` and `surface` are valid COM objects of
            // `self.device`'s; the visual takes a reference of its own.
            unsafe { visual.SetContent(&surface) }
                .map_err(|err| format!("IDCompositionVisual::SetContent: {err}"))?;
        }
        // SAFETY: `self.device` is a valid `IDCompositionDevice`.
        unsafe { self.device.Commit() }.map_err(|err| format!("IDCompositionDevice::Commit: {err}"))
    }
}

impl Drop for DCompTree {
    fn drop(&mut self) {
        // SAFETY: `content_visual`, `bg_visual`, and `device` are valid COM
        // objects owned by `self`.
        unsafe {
            let _ = self.content_visual.SetContent(Option::<&IUnknown>::None);
            let _ = self.bg_visual.SetContent(Option::<&IUnknown>::None);
            let _ = self.device.Commit();
        }
    }
}

#[cfg(test)]
mod tests {
    use raw_window_handle::{RawDisplayHandle, WaylandDisplayHandle, WaylandWindowHandle};
    use std::ptr::NonNull;

    use super::*;

    #[test]
    fn a_window_that_is_not_win32s_is_refused() {
        let handles = NativeWindowHandles {
            window: RawWindowHandle::Wayland(WaylandWindowHandle::new(NonNull::dangling())),
            display: RawDisplayHandle::Wayland(WaylandDisplayHandle::new(NonNull::dangling())),
        };
        let err = SurfaceHost::new(handles)
            .err()
            .expect("non-Win32 handle must fail cleanly");
        assert!(err.contains("Win32"), "unexpected error: {err}");
    }
}
