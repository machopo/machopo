//! Windows presentation (DirectComposition visual tree) and native display
//! VSync (`DCompositionWaitForCompositorClock` with `IDXGIOutput::WaitForVBlank`
//! fallback).
//!
//! `dcomp.dll` is loaded dynamically via `LoadLibraryW` / `GetProcAddress` so
//! the `machopo` binary never acquires a static import on `dcomp.dll` (which
//! would break Windows renderer AppContainer startup before sandbox lowering).

pub mod adapters;
pub mod animation_settings;
pub mod d3d11;
pub mod dcomp;
pub mod nv12;
pub mod scheme_handlers;
pub mod shared_texture;
pub mod surface_host;
pub mod test_decoder;
pub mod vsync;

use std::ffi::c_void;
use std::os::windows::io::{FromRawHandle as _, OwnedHandle};
use std::sync::OnceLock;

use windows::Win32::Foundation::{CloseHandle, FreeLibrary, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::DirectComposition::{
    COMPOSITIONOBJECT_READ, COMPOSITIONOBJECT_WRITE, IDCompositionDevice,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForSingleObject,
};
use windows::core::{GUID, HRESULT, Interface as _, PCWSTR, s, w};

pub use adapters::{descriptor_table_memory, gpu_listed, gpu_memory, gpu_memory_in_use};
pub use animation_settings::client_area_animation;
pub use d3d11::{load_shader_compiler, open_d3d11_device};
pub use dcomp::WindowsDCompPresenter;
pub use nv12::{d3d12_device, is_device_removed, nv12_texture};
pub use scheme_handlers::{application_name_for_scheme, open_url};
pub use shared_texture::{AcquiredTexture, LentTexture, SharedTexture, SharedTextures};
pub use surface_host::{SurfaceHost, WindowSurfaces, composition_surfaces_supported};
pub use vsync::{WindowsVSyncBackend, WindowsVSyncSource, create_windows_vsync_source};

type DCompositionCreateDevice2Fn = unsafe extern "system" fn(
    rendering_device: *mut c_void,
    iid: *const GUID,
    dcomposition_device: *mut *mut c_void,
) -> HRESULT;

type DCompositionCreateSurfaceHandleFn = unsafe extern "system" fn(
    desired_access: u32,
    security_attributes: *const c_void,
    surface_handle: *mut HANDLE,
) -> HRESULT;

type DCompositionWaitForCompositorClockFn =
    unsafe extern "system" fn(count: u32, handles: *const HANDLE, timeout_in_ms: u32) -> u32;

/// Dynamically resolved `dcomp.dll` entry points kept loaded for the process
/// lifetime so COM objects and `wgpu-hal` never dangle into an unloaded module.
pub(crate) struct DCompLib {
    create_device2: DCompositionCreateDevice2Fn,
    create_surface_handle: Option<DCompositionCreateSurfaceHandleFn>,
    wait_for_compositor_clock: Option<DCompositionWaitForCompositorClockFn>,
}

static DCOMP_LIB: OnceLock<Option<DCompLib>> = OnceLock::new();

impl DCompLib {
    /// Loads `dcomp.dll` on first call and resolves its optional entry points.
    pub(crate) fn load() -> Option<&'static Self> {
        DCOMP_LIB.get_or_init(Self::load_uncached).as_ref()
    }

    fn load_uncached() -> Option<Self> {
        // SAFETY: `w!("dcomp.dll")` is a static null-terminated UTF-16 string;
        // loading a system DLL is thread-safe and has no preconditions.
        let module = match unsafe { LoadLibraryW(w!("dcomp.dll")) } {
            Ok(module) => module,
            Err(err) => {
                tracing::debug!(%err, "viz_platform: dcomp.dll unavailable");
                return None;
            }
        };

        // SAFETY: `module` is a live `HMODULE` returned by `LoadLibraryW` and
        // `s!("DCompositionCreateDevice2")` is a static null-terminated ASCII
        // export name.
        let create_proc = unsafe { GetProcAddress(module, s!("DCompositionCreateDevice2")) };
        let Some(create_proc) = create_proc else {
            // SAFETY: `module` was returned by `LoadLibraryW` above and no COM
            // objects or function pointers from it have escaped.
            let _ = unsafe { FreeLibrary(module) };
            return None;
        };
        // SAFETY: `DCompositionCreateDevice2` has the exact `stdcall`/`system`
        // ABI signature declared by `DCompositionCreateDevice2Fn` (documented in
        // Windows SDK `dcomp.h`).
        let create_device2: DCompositionCreateDevice2Fn =
            unsafe { std::mem::transmute(create_proc) };

        // SAFETY: `module` is live and `s!("DCompositionCreateSurfaceHandle")`
        // is a static null-terminated ASCII export name (Windows 8+).
        let surface_proc = unsafe { GetProcAddress(module, s!("DCompositionCreateSurfaceHandle")) };
        let create_surface_handle = surface_proc.map(|proc| {
            // SAFETY: `DCompositionCreateSurfaceHandle` has the exact `system`
            // ABI signature declared by `DCompositionCreateSurfaceHandleFn`
            // (Windows SDK `dcomp.h`; `SECURITY_ATTRIBUTES *` is a pointer).
            unsafe { std::mem::transmute::<_, DCompositionCreateSurfaceHandleFn>(proc) }
        });

        // SAFETY: `module` is live and `s!("DCompositionWaitForCompositorClock")`
        // is a static null-terminated ASCII export name (present on Win11+).
        let wait_proc = unsafe { GetProcAddress(module, s!("DCompositionWaitForCompositorClock")) };
        let wait_for_compositor_clock = wait_proc.map(|proc| {
            // SAFETY: `DCompositionWaitForCompositorClock` has the exact
            // `system` ABI signature declared by
            // `DCompositionWaitForCompositorClockFn` (Windows SDK `dcomp.h`).
            unsafe { std::mem::transmute::<_, DCompositionWaitForCompositorClockFn>(proc) }
        });

        // Intentionally retain `module` loaded for the process lifetime so COM
        // objects created from `dcomp.dll` remain valid until process exit.
        Some(Self {
            create_device2,
            create_surface_handle,
            wait_for_compositor_clock,
        })
    }

    /// Creates a rendering-device-independent `IDCompositionDevice`.
    pub(crate) fn create_device(&self) -> Result<IDCompositionDevice, String> {
        let mut raw: *mut c_void = std::ptr::null_mut();
        let iid = IDCompositionDevice::IID;
        // SAFETY: `create_device2` lives in the permanently loaded `dcomp.dll`;
        // a null `renderingDevice` requests a device-independent DirectComposition
        // device per Windows SDK docs, `&iid` points to `IDCompositionDevice::IID`,
        // and `&mut raw` is a valid writable out-pointer.
        let hr = unsafe { (self.create_device2)(std::ptr::null_mut(), &iid, &mut raw) };
        if hr.is_err() || raw.is_null() {
            return Err(format!("DCompositionCreateDevice2 failed: {hr:?}"));
        }
        // SAFETY: `DCompositionCreateDevice2` succeeded and returned a non-null
        // COM interface pointer matching `IDCompositionDevice::IID` with an owned
        // reference count of 1, adopted by `IDCompositionDevice::from_raw`.
        Ok(unsafe { IDCompositionDevice::from_raw(raw) })
    }

    /// A new composition surface's handle: this process's alone (no child
    /// inherits it), with every right to it.
    pub(crate) fn create_surface_handle(&self) -> Result<OwnedHandle, String> {
        // `COMPOSITIONOBJECT_ALL_ACCESS`: a visual reads it, a swap chain on
        // it writes it.
        const ACCESS: u32 = (COMPOSITIONOBJECT_READ | COMPOSITIONOBJECT_WRITE).cast_unsigned();
        let create = self
            .create_surface_handle
            .ok_or("dcomp.dll has no DCompositionCreateSurfaceHandle")?;
        let mut raw = HANDLE::default();
        // SAFETY: `create` lives in the permanently loaded `dcomp.dll`; null
        // attributes are the default ones, and `&mut raw` is a valid writable
        // out-pointer.
        let hr = unsafe { create(ACCESS, std::ptr::null(), &mut raw) };
        if hr.is_err() || raw.is_invalid() {
            return Err(format!("DCompositionCreateSurfaceHandle failed: {hr:?}"));
        }
        // SAFETY: the call succeeded: a new handle, this process's alone.
        Ok(unsafe { OwnedHandle::from_raw_handle(raw.0) })
    }

    /// Whether `DCompositionWaitForCompositorClock` was exported by `dcomp.dll`.
    pub(crate) fn has_compositor_clock(&self) -> bool {
        self.wait_for_compositor_clock.is_some()
    }

    /// Waits for the DWM compositor clock or `wake_event` (when `Some`), up to
    /// `timeout_ms` milliseconds. Returns `None` if the API is unavailable.
    pub(crate) fn wait_for_compositor_clock(
        &self,
        wake_event: Option<&WinEvent>,
        timeout_ms: u32,
    ) -> Option<u32> {
        let wait_fn = self.wait_for_compositor_clock?;
        let handle_storage = wake_event.map(WinEvent::raw);
        let (count, ptr) = match &handle_storage {
            Some(handle) => (1u32, std::ptr::from_ref(handle)),
            None => (0u32, std::ptr::null()),
        };
        // SAFETY: `wait_for_compositor_clock` lives in the permanently loaded
        // `dcomp.dll`; when `count == 1`, `ptr` points to a valid live Win32
        // event handle borrowed from `wake_event` for the duration of this call;
        // when `count == 0`, `ptr` is null as required by MSDN.
        Some(unsafe { wait_fn(count, ptr, timeout_ms) })
    }
}

/// Owned Win32 manual-reset event handle used to wake or stop the Windows VSync
/// worker thread with zero idle CPU usage.
pub(crate) struct WinEvent(HANDLE);

// SAFETY: Win32 kernel event handles are process-global opaque handles that can
// be transferred across threads freely; ownership stays unique inside `WinEvent`.
unsafe impl Send for WinEvent {}

// SAFETY: `SetEvent`, `ResetEvent`, and `WaitForSingleObject` are kernel-
// synchronized Win32 APIs safe for concurrent calls on the same handle from
// multiple threads. `CloseHandle` executes only in `Drop` once all shared
// references (`Arc`) are gone.
unsafe impl Sync for WinEvent {}

impl WinEvent {
    /// Creates an unsignaled manual-reset Win32 event.
    pub(crate) fn new_manual_reset() -> Result<Self, String> {
        // SAFETY: Default security attributes (`None`), manual reset (`true`),
        // initially unsignaled (`false`), unnamed (`PCWSTR::null()`).
        let handle = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
            .map_err(|err| format!("CreateEventW failed: {err}"))?;
        if handle.is_invalid() {
            return Err("CreateEventW returned an invalid handle".to_owned());
        }
        Ok(Self(handle))
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0
    }

    /// Signals the event, waking any thread blocked in `wait_infinite` or
    /// `DCompositionWaitForCompositorClock`.
    pub(crate) fn set(&self) {
        // SAFETY: `self.0` is a valid owned event handle created by
        // `CreateEventW` and closed only in `Drop`.
        let _ = unsafe { SetEvent(self.0) };
    }

    /// Resets the event back to the unsignaled state.
    pub(crate) fn reset(&self) {
        // SAFETY: `self.0` is a valid owned event handle created by
        // `CreateEventW` and closed only in `Drop`.
        let _ = unsafe { ResetEvent(self.0) };
    }

    /// Blocks indefinitely until the event is signaled. Returns `true` on
    /// `WAIT_OBJECT_0` and `false` on an unexpected Win32 wait failure.
    pub(crate) fn wait_infinite(&self) -> bool {
        // SAFETY: `self.0` is a valid owned event handle created by
        // `CreateEventW` and remains valid for the entire wait because `&self`
        // borrows `WinEvent`.
        unsafe { WaitForSingleObject(self.0, INFINITE) == WAIT_OBJECT_0 }
    }
}

impl Drop for WinEvent {
    fn drop(&mut self) {
        // SAFETY: `self.0` is uniquely owned by this `WinEvent` and never closed
        // elsewhere.
        let _ = unsafe { CloseHandle(self.0) };
    }
}
