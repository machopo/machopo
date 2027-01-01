//! macOS presentation (Core Animation `CAMetalLayer` sublayer with
//! non-stretching top-left gravity and native theme backdrop; or, drawn by
//! a GPU process, in a `CAContext` the browser's window hosts) and native
//! display VSync (macOS 14+ `CADisplayLink` on a dedicated `VizVSyncMac`
//! `CFRunLoop` thread).

pub mod ca;
mod io_surface;
pub mod remote_layer;
mod shared_texture;
pub mod test_decoder;
mod video_toolbox;
pub mod vsync;

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gfx::Color;
use objc2::rc::{Retained, autoreleasepool};
use objc2::{ClassType as _, MainThreadMarker};
use objc2_app_kit::{NSColor, NSView};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGColor;
use objc2_foundation::NSObjectProtocol as _;
use objc2_quartz_core::CATransaction;
use raw_window_handle::RawWindowHandle;

use crate::presenter::{
    FrameTarget, NativeWindowHandles, PresentError, SurfaceAcquireOutcome,
    acquire_surface_with_retry,
};

pub use ca::{MacOSCoreAnimationPresenter, create_ca_presenter, visual_top_left_gravity};
pub use io_surface::DecodedImage;
pub use remote_layer::{RemoteLayerHost, RemoteLayerPresenter, remote_layer_api_supported};
pub use shared_texture::{
    AcquiredTexture, LentTexture, SharedTexture, SharedTextures, gpu_memory, gpu_memory_in_use,
    registry_id,
};
pub use video_toolbox::{
    DecoderKind, DecompressionSession, UnfinishedImage, VideoCodec, VideoFormat,
};
pub use vsync::{MacOSVSyncSource, create_macos_vsync_source, preferred_frame_rate_range_values};

/// The user's cache directory as Darwin keeps it (`confstr`'s
/// `_CS_DARWIN_USER_CACHE_DIR`, under `/var/folders`), where Metal keeps
/// its shader cache for a program that isn't in an app bundle: the GPU
/// process's sandbox lets it use that cache (Chromium's
/// `DARWIN_USER_CACHE_DIR` sandbox parameter). `None` where the system
/// doesn't say.
pub fn darwin_user_cache_dir() -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStringExt as _;
    // `PATH_MAX`: no path the system gives is longer.
    let mut buffer = vec![0_u8; 1024];
    // SAFETY: `buffer` is writable for the length passed; `confstr` writes
    // at most that many bytes, a NUL last, and returns the length the
    // whole value needs with its NUL (0 on an error).
    let needed = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_CACHE_DIR,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
        )
    };
    // 0 is an error, and longer than the buffer a value cut short.
    if needed > buffer.len() {
        return None;
    }
    buffer.truncate(needed.checked_sub(1)?);
    Some(std::ffi::OsString::from_vec(buffer).into())
}

/// Normalizes an sRGB [`Color`] into `[0.0, 1.0]` `f64` channels for
/// `CGColor::new_srgb` and `NSColor::colorWithSRGBRed_green_blue_alpha`.
pub(crate) fn srgb_components(color: Color) -> (f64, f64, f64, f64) {
    (
        f64::from(color.r) / 255.0,
        f64::from(color.g) / 255.0,
        f64::from(color.b) / 255.0,
        f64::from(color.a) / 255.0,
    )
}

/// Converts an sRGB [`Color`] into a CoreGraphics sRGB [`CGColor`].
pub(crate) fn cg_color_from_srgb(color: Color) -> CFRetained<CGColor> {
    let (r, g, b, a) = srgb_components(color);
    CGColor::new_srgb(r, g, b, a)
}

/// Converts an sRGB [`Color`] into an AppKit sRGB [`NSColor`].
pub(crate) fn ns_color_from_srgb(color: Color) -> Retained<NSColor> {
    let (r, g, b, a) = srgb_components(color);
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a)
}

/// Executes `f` inside an autorelease pool and an explicit `CATransaction`
/// with implicit Core Animation actions disabled so layer geometry and
/// backdrop updates apply immediately without 0.25 s interpolation animations
/// and commit promptly even from background threads (`CrGpuMain`).
pub(crate) fn with_disabled_actions<R>(f: impl FnOnce() -> R) -> R {
    autoreleasepool(|_| {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let result = f();
        CATransaction::commit();
        result
    })
}

/// The next drawable of a `CAMetalLayer`'s `surface`, configured again
/// first if `needs_reconfigure` says so and once more if it is outdated.
/// `skipped` counts the frames that got none, for one line when that
/// starts and one when it ends.
pub(crate) fn acquire_metal_texture(
    surface: &wgpu::Surface<'static>,
    config: &wgpu::SurfaceConfiguration,
    device: &wgpu::Device,
    submit_lock: &Mutex<()>,
    needs_reconfigure: &mut bool,
    skipped: &mut u64,
) -> Result<FrameTarget, PresentError> {
    let result = acquire_surface_with_retry(
        needs_reconfigure,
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
            if *skipped > 0 {
                tracing::info!(skipped = *skipped, "viz_platform: drawing again");
                *skipped = 0;
            }
            Ok(FrameTarget::Surface(texture))
        }
        Err(status) => {
            if *skipped == 0 {
                tracing::info!(
                    status,
                    "viz_platform: can't draw, skipping frames until it can"
                );
            }
            *skipped = skipped.saturating_add(1);
            if status == "lost" {
                Err(PresentError::Lost)
            } else {
                Err(PresentError::SkipFrame)
            }
        }
    }
}

/// Extracts the raw `NSView*` pointer from an AppKit [`NativeWindowHandles`],
/// rejecting non-AppKit window handles cleanly.
pub(crate) fn extract_ns_view_ptr(handles: NativeWindowHandles) -> Result<NonNull<c_void>, String> {
    match handles.window {
        RawWindowHandle::AppKit(appkit) => Ok(appkit.ns_view),
        other => Err(format!(
            "macOS viz_platform requires an AppKit window handle, got {other:?}"
        )),
    }
}

/// Borrows the live `NSView` pointed to by `ptr` on the UI main thread after
/// verifying its Objective-C runtime class.
///
/// # Safety
/// `ptr` must point to a live Objective-C object valid for lifetime `'a`
/// (guaranteed when borrowed from a live window handle on the UI thread).
pub(crate) unsafe fn borrow_ns_view<'a>(
    ptr: NonNull<c_void>,
    _mtm: MainThreadMarker,
) -> Result<&'a NSView, String> {
    // SAFETY: Caller guarantees `ptr` is a valid live Objective-C object on
    // the main thread. We inspect it as `NSObject` first so `isKindOfClass:`
    // validates the runtime class before casting to `&NSView`.
    let obj: &'a objc2_foundation::NSObject = unsafe { ptr.cast().as_ref() };
    if !obj.isKindOfClass(NSView::class()) {
        return Err("AppKit window handle is not an NSView instance".to_owned());
    }
    // SAFETY: `isKindOfClass(NSView::class())` succeeded above, so `ptr` is a
    // valid `NSView` live for `'a` on the main thread.
    Ok(unsafe { ptr.cast::<NSView>().as_ref() })
}

/// Updates the hosting `NSWindow`'s background color on the UI main thread so
/// the AppKit window backing matches the active Light/Dark theme during system
/// theme transitions.
pub fn set_window_background_color(
    handles: NativeWindowHandles,
    color: Color,
) -> Result<(), String> {
    let mtm = MainThreadMarker::new().ok_or_else(|| {
        "set_window_background_color must be called on the main thread".to_owned()
    })?;
    let ptr = extract_ns_view_ptr(handles)?;
    // SAFETY: `handles` is borrowed from a live window on the UI main thread.
    let ns_view = unsafe { borrow_ns_view(ptr, mtm)? };
    autoreleasepool(|_| {
        if let Some(window) = ns_view.window() {
            let ns_color = ns_color_from_srgb(color);
            window.setBackgroundColor(Some(&ns_color));
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use raw_window_handle::{
        AppKitWindowHandle, RawDisplayHandle, WaylandDisplayHandle, WaylandWindowHandle,
    };

    use super::*;

    #[test]
    fn the_user_cache_directory_is_darwins() {
        let dir = darwin_user_cache_dir().unwrap();
        let said = std::process::Command::new("/usr/bin/getconf")
            .arg("DARWIN_USER_CACHE_DIR")
            .output()
            .unwrap();
        let said = String::from_utf8(said.stdout).unwrap();
        assert_eq!(dir, std::path::Path::new(said.trim_end()));
        assert!(dir.is_dir());
    }

    #[test]
    fn srgb_components_normalize_channels_accurately() {
        let (r, g, b, a) = srgb_components(Color::rgba(53, 54, 58, 128));
        assert!((r - 53.0 / 255.0).abs() < 1e-12);
        assert!((g - 54.0 / 255.0).abs() < 1e-12);
        assert!((b - 58.0 / 255.0).abs() < 1e-12);
        assert!((a - 128.0 / 255.0).abs() < 1e-12);

        let cg = cg_color_from_srgb(Color::rgba(53, 54, 58, 128));
        assert_eq!(CGColor::number_of_components(Some(&cg)), 4);
        // SAFETY: `cg` is a live 4-component sRGB `CGColor` created above.
        let comps = unsafe { std::slice::from_raw_parts(CGColor::components(Some(&cg)), 4) };
        assert!((comps[0] - 53.0 / 255.0).abs() < 1e-6);
        assert!((comps[1] - 54.0 / 255.0).abs() < 1e-6);
        assert!((comps[2] - 58.0 / 255.0).abs() < 1e-6);
        assert!((comps[3] - 128.0 / 255.0).abs() < 1e-6);
    }

    #[test]
    fn extract_ns_view_ptr_accepts_appkit_and_rejects_other_handles() {
        let sentinel = NonNull::dangling();
        let appkit_handles = NativeWindowHandles {
            window: RawWindowHandle::AppKit(AppKitWindowHandle::new(sentinel)),
            display: RawDisplayHandle::AppKit(raw_window_handle::AppKitDisplayHandle::new()),
        };
        assert_eq!(extract_ns_view_ptr(appkit_handles), Ok(sentinel));

        let non_appkit = NativeWindowHandles {
            window: RawWindowHandle::Wayland(WaylandWindowHandle::new(NonNull::dangling())),
            display: RawDisplayHandle::Wayland(WaylandDisplayHandle::new(NonNull::dangling())),
        };
        let err = extract_ns_view_ptr(non_appkit).expect_err("non-AppKit handle must fail cleanly");
        assert!(err.contains("AppKit"), "unexpected error: {err}");
    }
}
