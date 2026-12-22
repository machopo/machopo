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
use std::sync::{Arc, Mutex, MutexGuard};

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
    pub content: OwnedHandle,
    pub backdrop: OwnedHandle,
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

/// Whether `dcomp.dll` has what a window needs to show composition surfaces,
/// or why not (Windows 8 has it).
pub fn composition_surfaces_supported() -> Result<(), String> {
    WindowSurfaces::new().map(drop)
}

/// The window's tree and the surfaces it shows: those of whoever draws the
/// window now, Viz in this process or a GPU process, which come in pairs as
/// one is started after another ([`Self::connect`]). Shared (`Arc` and a
/// lock): the UI thread makes it before Viz starts, connects each GPU
/// process (or Viz in this process, in place of the last), and closes it
/// once Viz has ended, while the window is alive; whoever hears there is a
/// frame in the next's surfaces shows them, not waiting for the UI thread:
/// the browser's IO thread from a GPU process, `CrGpuMain` in this process.
#[derive(Clone)]
pub struct SurfaceHost(Arc<Mutex<Option<HostState>>>);

/// `None` in the host once it is closed: nothing is shown after.
struct HostState {
    // Drop order: the tree lets go of the surfaces before their handles go.
    tree: DCompTree,
    /// How many have been connected: the last one's number.
    generation: u64,
    /// What the window shows; none till the first is connected.
    shown: Option<WindowSurfaces>,
    /// The last connected one's, till there is a frame in them.
    next: Option<WindowSurfaces>,
}

impl HostState {
    /// The window shows `surfaces` from now on, not what it did.
    fn show(&mut self, surfaces: WindowSurfaces) -> Result<(), String> {
        self.tree.show(&surfaces)?;
        self.shown = Some(surfaces);
        Ok(())
    }
}

impl SurfaceHost {
    /// A tree on the window `handles` is of, showing nothing yet.
    pub fn new(handles: NativeWindowHandles) -> Result<Self, String> {
        let hwnd = match handles.window {
            RawWindowHandle::Win32(win32) => HWND(win32.hwnd.get() as *mut c_void),
            other => {
                return Err(format!(
                    "SurfaceHost requires a Win32 window handle, got {other:?}"
                ));
            }
        };
        Ok(Self(Arc::new(Mutex::new(Some(HostState {
            tree: DCompTree::new(hwnd)?,
            generation: 0,
            shown: None,
            next: None,
        })))))
    }

    fn state(&self) -> MutexGuard<'_, Option<HostState>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Another draws the window from now on: its number, and the surfaces
    /// it draws into, which no other has drawn into (one a GPU process had
    /// a swap chain on takes no other, though the process has gone). The
    /// first one's are shown at once, for the backdrop, which is drawn
    /// before the first frame; another's once they have a frame
    /// ([`Self::first_frame`]), what is there staying till then.
    pub fn connect(&self) -> Result<(u64, WindowSurfaces), String> {
        let mut state = self.state();
        let state = state.as_mut().ok_or("the window has closed")?;
        let surfaces = WindowSurfaces::new()?;
        let given = surfaces
            .try_clone()
            .map_err(|err| format!("another handle to a composition surface: {err}"))?;
        state.generation = state.generation.saturating_add(1);
        if state.shown.is_none() {
            state.show(surfaces)?;
        } else {
            state.next = Some(surfaces);
        }
        Ok((state.generation, given))
    }

    /// There is a frame in the surfaces number `generation` was given: the
    /// window shows them. Nothing if it does already, or they are of one
    /// gone, or after [`Self::close`].
    pub fn first_frame(&self, generation: u64) -> Result<(), String> {
        match &mut *self.state() {
            Some(state) if state.generation == generation => match state.next.take() {
                Some(surfaces) => state.show(surfaces),
                None => Ok(()),
            },
            _ => Ok(()),
        }
    }

    /// Nothing draws the window any more: its tree goes, here on the UI
    /// thread, while the window is alive.
    pub fn close(&self) {
        drop(self.state().take());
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

// SAFETY: DirectComposition is thread-safe, its objects not bound to the
// thread that made them (Microsoft's "Architecture and components": "An
// application can call any method from any thread at any time"), and what
// this needs beyond that, that a tree's changes are committed as one, is
// `SurfaceHost`'s lock: every call but those that make the tree is under it.
unsafe impl Send for DCompTree {}

impl DCompTree {
    fn new(hwnd: HWND) -> Result<Self, String> {
        let lib = DCompLib::load().ok_or("dcomp.dll is not available")?;
        let device = lib.create_device()?;

        // SAFETY: `device` is a valid `IDCompositionDevice`, and `hwnd` is a
        // live top-level Win32 window handle whose lifetime outlives this tree
        // (its `SurfaceHost` is closed before the window goes).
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
    use std::num::NonZeroIsize;
    use std::ptr::NonNull;

    use raw_window_handle::{
        RawDisplayHandle, WaylandDisplayHandle, WaylandWindowHandle, Win32WindowHandle,
        WindowsDisplayHandle,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP,
    };
    use windows::core::w;

    use super::*;

    /// A window of the test's thread, never shown.
    struct Window(HWND);

    impl Window {
        fn new() -> Self {
            // SAFETY: a class of the system's own, static strings, and
            // nothing else for the call to read.
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    w!("viz_platform's test"),
                    WS_POPUP,
                    0,
                    0,
                    80,
                    60,
                    None,
                    None,
                    None,
                    None,
                )
            };
            Self(hwnd.expect("a window"))
        }

        fn handles(&self) -> NativeWindowHandles {
            let hwnd = NonZeroIsize::new(self.0.0 as isize).expect("a window");
            NativeWindowHandles {
                window: RawWindowHandle::Win32(Win32WindowHandle::new(hwnd)),
                display: RawDisplayHandle::Windows(WindowsDisplayHandle::new()),
            }
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            // SAFETY: this thread's window, destroyed once.
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }

    /// The handles of what the window shows, and of what waits for its
    /// first frame.
    fn handles(host: &SurfaceHost) -> (Option<isize>, Option<isize>) {
        let of = |surfaces: &Option<WindowSurfaces>| {
            surfaces
                .as_ref()
                .map(|surfaces| surfaces.content.as_raw_handle() as isize)
        };
        let state = host.state();
        let state = state.as_ref().expect("open");
        (of(&state.shown), of(&state.next))
    }

    /// Who draws the window first is shown at once; who does after, from
    /// its first frame on, whatever the one before it says meanwhile. Closed,
    /// the window shows nothing any more, and takes no one else.
    #[test]
    fn who_draws_the_window_next_is_shown_from_its_first_frame_on() {
        let window = Window::new();
        let host = SurfaceHost::new(window.handles()).unwrap();
        assert_eq!(handles(&host), (None, None));

        let (first, given) = host.connect().unwrap();
        let (shown, None) = handles(&host) else {
            panic!("shown at once");
        };
        let shown = shown.expect("shown at once");
        // Handles of the one that draws's own: it closes them as it goes.
        assert_ne!(given.content.as_raw_handle() as isize, shown);
        assert_ne!(
            given.content.as_raw_handle(),
            given.backdrop.as_raw_handle()
        );
        host.first_frame(first).unwrap();
        assert_eq!(handles(&host), (Some(shown), None));

        let (second, _) = host.connect().unwrap();
        assert_ne!(second, first);
        let (still, waiting) = handles(&host);
        assert_eq!(still, Some(shown), "till the next one's first frame");
        assert!(waiting.is_some());
        host.first_frame(first).unwrap();
        assert_eq!(handles(&host), (Some(shown), waiting), "of one gone");
        host.first_frame(second).unwrap();
        assert_eq!(handles(&host), (waiting, None));
        host.first_frame(second).unwrap();
        assert_eq!(handles(&host), (waiting, None), "said again");

        // One gone before it drew: the next one's take its place.
        host.connect().unwrap();
        let (third, _) = host.connect().unwrap();
        let (_, waiting) = handles(&host);
        host.first_frame(third).unwrap();
        assert_eq!(handles(&host), (waiting, None));

        host.close();
        assert!(host.state().is_none());
        host.first_frame(third).unwrap();
        assert!(host.connect().is_err());
        host.close();
    }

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
