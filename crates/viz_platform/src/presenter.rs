//! Platform presentation boundary (`viz::SkiaOutputDevice` + platform layer
//! root) decoupled from `winit`.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use gfx::{Color, Size};
use raw_window_handle::{
    HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};

/// Borrowed native OS window and display handles obtained on the UI thread via
/// `raw-window-handle`, without coupling `viz_platform` to `winit`.
#[derive(Debug, Clone, Copy)]
pub struct NativeWindowHandles {
    pub window: RawWindowHandle,
    pub display: RawDisplayHandle,
}

impl NativeWindowHandles {
    /// Extracts raw window and display handles from any host implementing the
    /// standard `raw-window-handle` traits.
    pub fn from_host<W>(host: &W) -> Result<Self, HandleError>
    where
        W: HasWindowHandle + HasDisplayHandle,
    {
        Ok(Self {
            window: host.window_handle()?.as_raw(),
            display: host.display_handle()?.as_raw(),
        })
    }
}

/// Why [`PlatformPresenter::acquire_target`] could not provide a drawable
/// texture for the current frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentError {
    /// Window is hidden, minimized, occluded, or timed out waiting for a
    /// swapchain image. Callers should skip this frame without answering
    /// queued `CopyOutputRequest`s prematurely.
    SkipFrame,
    /// Swapchain or surface is lost and could not recover in-place on this
    /// attempt.
    Lost,
}

/// Drawable output target acquired for one frame.
///
/// Wraps either a `wgpu::SurfaceTexture` (first-pass native-layer surface
/// presenters) or a standalone `wgpu::Texture` (future `wgpu-hal` BufferQueue
/// or offscreen presenters).
pub enum FrameTarget {
    Surface(wgpu::SurfaceTexture),
    Texture(wgpu::Texture),
}

impl FrameTarget {
    pub fn texture(&self) -> &wgpu::Texture {
        match self {
            Self::Surface(surface_texture) => &surface_texture.texture,
            Self::Texture(texture) => texture,
        }
    }
}

/// Outcome of a single swapchain acquisition attempt, mirroring
/// `wgpu::CurrentSurfaceTexture` so retry logic can be deterministically
/// unit-tested without a live GPU surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceAcquireOutcome<T> {
    Success(T),
    Suboptimal(T),
    Outdated,
    Lost,
    Timeout,
    Occluded,
    Validation,
}

impl From<wgpu::CurrentSurfaceTexture> for SurfaceAcquireOutcome<wgpu::SurfaceTexture> {
    fn from(value: wgpu::CurrentSurfaceTexture) -> Self {
        match value {
            wgpu::CurrentSurfaceTexture::Success(t) => Self::Success(t),
            wgpu::CurrentSurfaceTexture::Suboptimal(t) => Self::Suboptimal(t),
            wgpu::CurrentSurfaceTexture::Outdated => Self::Outdated,
            wgpu::CurrentSurfaceTexture::Lost => Self::Lost,
            wgpu::CurrentSurfaceTexture::Timeout => Self::Timeout,
            wgpu::CurrentSurfaceTexture::Occluded => Self::Occluded,
            wgpu::CurrentSurfaceTexture::Validation => Self::Validation,
        }
    }
}

/// Short human-readable status label for logging skipped frames.
pub fn surface_acquire_status<T>(outcome: &SurfaceAcquireOutcome<T>) -> &'static str {
    match outcome {
        SurfaceAcquireOutcome::Success(_) => "success",
        SurfaceAcquireOutcome::Suboptimal(_) => "suboptimal",
        SurfaceAcquireOutcome::Outdated => "outdated",
        SurfaceAcquireOutcome::Lost => "lost",
        SurfaceAcquireOutcome::Timeout => "timeout",
        SurfaceAcquireOutcome::Occluded => "occluded",
        SurfaceAcquireOutcome::Validation => "validation",
    }
}

/// Acquires a surface texture with deferred reconfiguration and a single
/// in-place recovery retry for `Outdated` / `Lost`:
///
/// 1. If `*needs_reconfigure` is set, calls `reconfigure()` first and clears
///    the flag.
/// 2. Calls `acquire()`.
/// 3. On `Outdated` or `Lost`, calls `reconfigure()` and retries `acquire()`
///    **at most once** in the same frame so transient resize races (common on
///    Wayland and Windows) draw immediately instead of dropping the frame.
/// 4. On `Suboptimal(t)`, uses `t` for this frame and sets
///    `*needs_reconfigure = true` for the next draw.
/// 5. Any remaining failure (or a second `Outdated`/`Lost` on retry) returns
///    `Err(status)` without looping.
pub fn acquire_surface_with_retry<T>(
    needs_reconfigure: &mut bool,
    mut reconfigure: impl FnMut(),
    mut acquire: impl FnMut() -> SurfaceAcquireOutcome<T>,
) -> Result<T, &'static str> {
    if std::mem::take(needs_reconfigure) {
        reconfigure();
    }
    for attempt in 0..2u8 {
        let outcome = acquire();
        match outcome {
            SurfaceAcquireOutcome::Success(t) => return Ok(t),
            SurfaceAcquireOutcome::Suboptimal(t) => {
                tracing::debug!("viz_platform: suboptimal surface");
                *needs_reconfigure = true;
                return Ok(t);
            }
            SurfaceAcquireOutcome::Outdated | SurfaceAcquireOutcome::Lost if attempt == 0 => {
                let status = surface_acquire_status(&outcome);
                tracing::debug!(status, "viz_platform: reconfiguring surface and retrying");
                reconfigure();
            }
            other => {
                return Err(surface_acquire_status(&other));
            }
        }
    }
    Err("outdated")
}

/// Per-window presentation backend owned by `CrGpuMain` (Chromium's
/// `SkiaOutputDevice` + platform layer tree root).
///
/// Window-level state (`resize`, `set_background_color`) is separated from
/// primary content-slot presentation (`acquire_target`, `present`) so future
/// multi-layer OS compositor trees can extend this boundary without rewriting
/// `WgpuRenderer`.
pub trait PlatformPresenter: Send {
    /// Updates the desired physical pixel size and device scale factor.
    /// Reconfiguration is deferred until [`Self::acquire_target`] so resize
    /// bursts coalesce into a single swapchain configure.
    fn resize(&mut self, size: Size, scale: f32);

    /// Updates the theme-matched OS background fill color (used by native
    /// compositor backends to avoid black resize edges).
    fn set_background_color(&mut self, color: Color);

    /// Desired physical output size.
    fn size(&self) -> Size;

    /// Desired device scale factor.
    fn scale(&self) -> f32;

    /// Texture format of acquired targets.
    fn format(&self) -> wgpu::TextureFormat;

    /// Whether acquired targets support `COPY_SRC` readback.
    fn supports_readback(&self) -> bool;

    /// Acquires the next drawable target, applying any deferred reconfigure
    /// and retrying once on `Outdated`.
    fn acquire_target(
        &mut self,
        device: &wgpu::Device,
        submit_lock: &Mutex<()>,
    ) -> Result<FrameTarget, PresentError>;

    /// Presents `target` to the OS compositor.
    fn present(&mut self, queue: &wgpu::Queue, target: FrameTarget);
}

/// Records a new physical surface size and marks the swap chain for deferred
/// reconfiguration on the next actual draw, coalescing queued or deferred
/// resizes into a single `surface.configure()` call (Chromium's
/// `SkiaOutputSurfaceImplOnGpu::Reshape`).
pub fn apply_surface_resize(
    config: &mut wgpu::SurfaceConfiguration,
    needs_reconfigure: &mut bool,
    size: Size,
) {
    if config.width != size.width || config.height != size.height {
        config.width = size.width;
        config.height = size.height;
        *needs_reconfigure = true;
    }
}

/// Safe `wgpu::Surface`-backed [`PlatformPresenter`] used as the cross-platform
/// baseline (X11 / generic window surfaces) and as the core swapchain manager
/// for first-pass native-layer `SurfaceTargetUnsafe` presenters.
pub struct SurfacePresenter {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    scale: f32,
    background_color: Color,
    readback: bool,
    needs_reconfigure: bool,
    skipped: u64,
}

impl SurfacePresenter {
    pub fn new(
        surface: wgpu::Surface<'static>,
        config: wgpu::SurfaceConfiguration,
        scale: f32,
        readback: bool,
    ) -> Self {
        Self {
            surface,
            config,
            scale: if scale.is_finite() && scale > 0.0 {
                scale
            } else {
                1.0
            },
            background_color: Color::WHITE,
            readback,
            needs_reconfigure: false,
            skipped: 0,
        }
    }

    pub fn surface(&self) -> &wgpu::Surface<'static> {
        &self.surface
    }

    pub fn config(&self) -> &wgpu::SurfaceConfiguration {
        &self.config
    }

    pub fn background_color(&self) -> Color {
        self.background_color
    }

    pub fn needs_reconfigure(&self) -> bool {
        self.needs_reconfigure
    }

    /// Replaces the inner `wgpu::Surface`, dropping the previous one first
    /// (required on DX12 when recreating a lost device's swap chain).
    pub fn replace_surface(&mut self, surface: wgpu::Surface<'static>) {
        drop(std::mem::replace(&mut self.surface, surface));
    }

    /// Consumes the presenter, returning its inner `wgpu::Surface` (e.g. during
    /// device-lost context recreation).
    pub fn into_surface(self) -> wgpu::Surface<'static> {
        self.surface
    }
}

impl PlatformPresenter for SurfacePresenter {
    fn resize(&mut self, size: Size, scale: f32) {
        if scale.is_finite() && scale > 0.0 {
            self.scale = scale;
        }
        if size.is_empty() {
            return;
        }
        apply_surface_resize(&mut self.config, &mut self.needs_reconfigure, size);
    }

    fn set_background_color(&mut self, color: Color) {
        self.background_color = color;
    }

    fn size(&self) -> Size {
        Size::new(self.config.width, self.config.height)
    }

    fn scale(&self) -> f32 {
        self.scale
    }

    fn format(&self) -> wgpu::TextureFormat {
        self.config.format
    }

    fn supports_readback(&self) -> bool {
        self.readback
    }

    fn acquire_target(
        &mut self,
        device: &wgpu::Device,
        submit_lock: &Mutex<()>,
    ) -> Result<FrameTarget, PresentError> {
        let surface = &self.surface;
        let config = &self.config;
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
                    tracing::debug!(?waited, "viz_platform: waited for next surface texture");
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
    use std::collections::VecDeque;

    use super::*;

    #[test]
    fn outdated_reconfigures_and_retries_once_successfully() {
        let mut needs_reconfigure = false;
        let mut reconfigures = 0u32;
        let mut outcomes = VecDeque::from([
            SurfaceAcquireOutcome::Outdated,
            SurfaceAcquireOutcome::Success(42u32),
        ]);

        let target = acquire_surface_with_retry(
            &mut needs_reconfigure,
            || reconfigures += 1,
            || outcomes.pop_front().unwrap(),
        );
        assert_eq!(target, Ok(42));
        assert_eq!(reconfigures, 1);
        assert!(!needs_reconfigure);
    }

    #[test]
    fn outdated_followed_by_suboptimal_succeeds_and_marks_next_reconfigure() {
        let mut needs_reconfigure = false;
        let mut reconfigures = 0u32;
        let mut outcomes = VecDeque::from([
            SurfaceAcquireOutcome::Outdated,
            SurfaceAcquireOutcome::Suboptimal(7u32),
        ]);

        let target = acquire_surface_with_retry(
            &mut needs_reconfigure,
            || reconfigures += 1,
            || outcomes.pop_front().unwrap(),
        );
        assert_eq!(target, Ok(7));
        assert_eq!(reconfigures, 1);
        assert!(needs_reconfigure);
    }

    #[test]
    fn repeated_outdated_stops_after_single_retry() {
        let mut needs_reconfigure = false;
        let mut reconfigures = 0u32;
        let mut acquires = 0u32;

        let target: Result<u32, _> = acquire_surface_with_retry(
            &mut needs_reconfigure,
            || reconfigures += 1,
            || {
                acquires += 1;
                SurfaceAcquireOutcome::Outdated
            },
        );
        assert_eq!(target, Err("outdated"));
        assert_eq!(reconfigures, 1);
        assert_eq!(acquires, 2);
    }

    #[test]
    fn lost_reconfigures_and_retries_once_then_reports_lost() {
        let mut needs_reconfigure = false;
        let mut reconfigures = 0u32;
        let mut acquires = 0u32;

        let target: Result<u32, _> = acquire_surface_with_retry(
            &mut needs_reconfigure,
            || reconfigures += 1,
            || {
                acquires += 1;
                SurfaceAcquireOutcome::Lost
            },
        );
        assert_eq!(target, Err("lost"));
        assert_eq!(reconfigures, 1);
        assert_eq!(acquires, 2);
    }

    #[test]
    fn timeout_and_occluded_do_not_reconfigure_or_retry() {
        for (outcome, expected) in [
            (SurfaceAcquireOutcome::<u32>::Timeout, "timeout"),
            (SurfaceAcquireOutcome::<u32>::Occluded, "occluded"),
            (SurfaceAcquireOutcome::<u32>::Validation, "validation"),
        ] {
            let mut needs_reconfigure = false;
            let mut reconfigures = 0u32;
            let mut acquires = 0u32;
            let result = acquire_surface_with_retry(
                &mut needs_reconfigure,
                || reconfigures += 1,
                || {
                    acquires += 1;
                    outcome
                },
            );
            assert_eq!(result, Err(expected));
            assert_eq!(reconfigures, 0);
            assert_eq!(acquires, 1);
        }
    }

    #[test]
    fn deferred_needs_reconfigure_runs_before_first_acquire() {
        let mut needs_reconfigure = true;
        let log = std::cell::RefCell::new(Vec::new());
        let target = acquire_surface_with_retry(
            &mut needs_reconfigure,
            || log.borrow_mut().push("reconfigure"),
            || {
                log.borrow_mut().push("acquire");
                SurfaceAcquireOutcome::Success(99u32)
            },
        );
        assert_eq!(target, Ok(99));
        assert_eq!(*log.borrow(), ["reconfigure", "acquire"]);
        assert!(!needs_reconfigure);
    }
}
