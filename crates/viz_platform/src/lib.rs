//! Platform window presentation and native display VSync boundary for Viz
//! (`//ui/gfx`, `//ui/gl`, `//components/viz/service/display_embedder`).
//!
//! Isolates OS compositor and display-sync integration behind safe traits and
//! `raw-window-handle` so `viz`, `shell`, and `browser` remain 100% safe Rust
//! and this crate never depends on `winit`.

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

mod presenter;
mod vsync;

pub use presenter::{
    FrameTarget, NativeWindowHandles, PlatformPresenter, PresentError, SurfaceAcquireOutcome,
    SurfacePresenter, acquire_surface_with_retry, apply_surface_resize, surface_acquire_status,
};
pub use vsync::{
    DEFAULT_VSYNC_INTERVAL, MIN_VSYNC_INTERVAL, SoftwareVSyncSource, VSyncSource, VSyncTick,
    advance_interval,
};
