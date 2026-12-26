//! Platform window presentation and native display VSync boundary for Viz
//! (`//ui/gfx`, `//ui/gl`, `//components/viz/service/display_embedder`), and
//! the textures the system's video decoders write, for Viz to draw.
//!
//! Isolates OS compositor and display-sync integration behind safe traits and
//! `raw-window-handle` so `viz`, `shell`, and `browser` remain 100% safe Rust
//! and this crate never depends on `winit`.

#![cfg_attr(
    any(windows, target_os = "macos", target_os = "linux"),
    allow(
        unsafe_code,
        reason = "FFI of OS compositors, display VSync and decoders' textures isolated in platform modules (see soundness.md)"
    )
)]
// Runs inside the browser process: avoid accidental panics on window/GPU edge
// cases. Every place that cannot be rewritten says why with `#[expect]`.
#![warn(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unreachable
)]
#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::unreachable,
        reason = "tests"
    )
)]

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
mod presenter;
#[cfg(all(test, any(windows, target_os = "linux")))]
mod test_planes;
mod vsync;
#[cfg(windows)]
pub mod windows;

pub use presenter::{
    DeviceNeeds, FrameTarget, MakeSurface, NativeWindowHandles, PlatformPresenter, PresentError,
    SurfaceAcquireOutcome, SurfacePresenter, acquire_surface_with_retry, apply_surface_resize,
    build_surface_config, clear_color_for_format, select_present_mode, surface_acquire_status,
    swap_chain_alpha_mode, swap_chain_format,
};
pub use vsync::{
    DEFAULT_VSYNC_INTERVAL, ForwardTicks, ForwardedVSyncSource, MAX_HARDWARE_VSYNC_INTERVAL,
    MIN_VSYNC_INTERVAL, SoftwareVSyncSource, VSyncSource, VSyncTick, advance_interval,
    clamp_vsync_interval, refresh_interval_from_display_link_timestamps,
    refresh_interval_from_dwm_timing, refresh_interval_from_hz,
    refresh_interval_from_presentation_feedback, smooth_measured_interval,
};
