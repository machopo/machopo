//! Platform presentation boundary (`viz::SkiaOutputDevice` + platform layer
//! root) decoupled from `winit`.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use gfx::{Color, Size};
use raw_window_handle::{
    HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};

/// Factory callback that creates a fresh `wgpu::Surface<'static>` for a window
/// (used by [`SurfacePresenter`] on DX12 device-lost recovery, where the old
/// swapchain must be replaced on the UI thread).
pub type MakeSurface = Box<dyn Fn() -> Result<wgpu::Surface<'static>, String> + Send>;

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

/// Selects the swapchain texture format from a surface's supported list:
/// prefers 8-bit non-sRGB (`Bgra8Unorm` or `Rgba8Unorm`) because Viz's shaders
/// and tiles carry sRGB-encoded bytes directly without hardware linearisation
/// (matching Chromium); otherwise the first non-sRGB format, or the surface's
/// own first choice.
pub fn swap_chain_format(formats: &[wgpu::TextureFormat]) -> Option<wgpu::TextureFormat> {
    let eight_bit = |f: &wgpu::TextureFormat| {
        matches!(
            f,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm
        )
    };
    let mut formats = formats.iter().copied();
    formats
        .clone()
        .find(eight_bit)
        .or_else(|| formats.clone().find(|f| !f.is_srgb()))
        .or_else(|| formats.next())
}

/// Selects the swapchain composite alpha mode: prefers `Opaque` so native OS
/// compositors (DirectComposition, CoreAnimation, Wayland) never blend browser
/// content with the desktop behind it.
pub fn swap_chain_alpha_mode(modes: &[wgpu::CompositeAlphaMode]) -> wgpu::CompositeAlphaMode {
    if modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
        wgpu::CompositeAlphaMode::Opaque
    } else {
        modes
            .first()
            .copied()
            .unwrap_or(wgpu::CompositeAlphaMode::Auto)
    }
}

/// Selects the swapchain present mode: uses `Mailbox` when a hardware display
/// VSync source drives `VizCompositorThread` (preventing double-VSync stalls
/// while keeping zero tearing under the OS compositor), else `AutoVsync`.
pub fn select_present_mode(modes: &[wgpu::PresentMode], prefer_mailbox: bool) -> wgpu::PresentMode {
    if prefer_mailbox && modes.contains(&wgpu::PresentMode::Mailbox) {
        wgpu::PresentMode::Mailbox
    } else {
        wgpu::PresentMode::AutoVsync
    }
}

fn srgb_channel_to_linear(channel: u8) -> f64 {
    let s = f64::from(channel) / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

/// Converts an sRGB [`Color`] into a [`wgpu::Color`] clear value matching
/// `format` (linearized when `format.is_srgb()`, direct normalized bytes when
/// non-sRGB such as `Bgra8Unorm` / `Rgba8Unorm`).
pub fn clear_color_for_format(color: Color, format: wgpu::TextureFormat) -> wgpu::Color {
    let channel = |c: u8| {
        if format.is_srgb() {
            srgb_channel_to_linear(c)
        } else {
            f64::from(c) / 255.0
        }
    };
    wgpu::Color {
        r: channel(color.r),
        g: channel(color.g),
        b: channel(color.b),
        a: f64::from(color.a) / 255.0,
    }
}

/// Builds a `wgpu::SurfaceConfiguration` for `surface` on `adapter` at `size`,
/// returning `(config, effective_readback)`.
pub fn build_surface_config(
    surface: &wgpu::Surface<'_>,
    adapter: &wgpu::Adapter,
    size: Size,
    readback: bool,
    prefer_mailbox: bool,
) -> Result<(wgpu::SurfaceConfiguration, bool), String> {
    let caps = surface.get_capabilities(adapter);
    let format = swap_chain_format(&caps.formats).ok_or("surface reports no formats")?;
    let mut config = surface
        .get_default_config(adapter, size.width.max(1), size.height.max(1))
        .ok_or("surface is not supported by the adapter")?;
    config.format = format;
    config.alpha_mode = swap_chain_alpha_mode(&caps.alpha_modes);
    config.present_mode = select_present_mode(&caps.present_modes, prefer_mailbox);
    // Only request `COPY_SRC` when asked: copying from the swapchain disables
    // driver optimizations such as Metal's `framebufferOnly`.
    let readback_ok = readback && {
        // Four bytes per pixel: what `Readback` copies out.
        let supported = caps.usages.contains(wgpu::TextureUsages::COPY_SRC)
            && format.block_copy_size(None) == Some(4);
        if !supported {
            tracing::error!(
                usages = ?caps.usages,
                ?format,
                "viz_platform: the surface can't be read back"
            );
        }
        supported
    };
    if readback_ok {
        config.usage |= wgpu::TextureUsages::COPY_SRC;
    }
    Ok((config, readback_ok))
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

/// What the device a presenter draws with must be, beyond what Viz needs
/// of any ([`PlatformPresenter::device_needs`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceNeeds {
    /// The adapter on this PCI bus (`domain:bus:device.function`, as
    /// `wgpu::AdapterInfo::device_pci_bus_id` has it), if there is one:
    /// the GPU the window's compositor composites on. Another draws for it
    /// too, at a cost the presenter knows.
    pub pci_bus_id: Option<String>,
    /// A Vulkan device that exports a submission's end as a Linux
    /// sync_file (`VK_KHR_external_semaphore_fd`), which wgpu doesn't open
    /// by itself: the presenter can't do without one.
    pub exports_sync_files: bool,
}

/// Per-window presentation backend owned by `CrGpuMain` (Chromium's
/// `SkiaOutputDevice` + platform layer tree root).
///
/// Window-level state (`resize`, `set_background_color`) is separated from
/// primary content-slot presentation (`acquire_target`, `present`) so native OS
/// compositor layer trees (DirectComposition, CoreAnimation, Wayland
/// subsurfaces) can evolve behind this trait without rewriting `WgpuRenderer`.
pub trait PlatformPresenter: Send {
    /// Returns a `wgpu::Surface` compatible with this presenter so `GpuContext`
    /// can select an adapter able to present to it, or `None` for surface-less
    /// backends.
    fn compatible_surface(&self) -> Option<&wgpu::Surface<'static>>;

    /// What the device it draws with must be, beyond what Viz needs of any:
    /// nothing, but where the window is shown by another process.
    fn device_needs(&self) -> DeviceNeeds {
        DeviceNeeds::default()
    }

    /// Configures this presenter's swapchain(s) and native backing surfaces for
    /// `adapter` / `device` / `queue` (called once at startup and again after a
    /// lost GPU device is replaced).
    fn configure_for_device(
        &mut self,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        submit_lock: &Mutex<()>,
    ) -> Result<(), String>;

    /// Releases swapchains tied to a lost DX12 device and prepares fresh
    /// `wgpu::Surface` handles on `instance` before `GpuContext::replace_lost`
    /// selects the replacement device.
    fn prepare_for_device_lost(&mut self, _instance: &wgpu::Instance) -> Result<(), String> {
        Ok(())
    }

    /// Updates the desired physical pixel size and the window's scale
    /// (physical pixels a point of the platform's window, whatever
    /// `--scale` says).
    /// Reconfiguration is deferred until [`Self::acquire_target`] so resize
    /// bursts coalesce into a single swapchain configure.
    fn resize(&mut self, size: Size, scale: f32);

    /// Updates the theme-matched OS background fill color (used by native
    /// compositor backends to avoid uncovered black/white resize edges).
    fn set_background_color(&mut self, color: Color);

    /// Immediately flushes any pending OS background layer color update when a
    /// theme change arrives while the window is idle.
    fn flush_background(
        &mut self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _submit_lock: &Mutex<()>,
    ) {
    }

    /// Desired physical output size.
    fn size(&self) -> Size;

    /// Desired device scale factor.
    fn scale(&self) -> f32;

    /// Texture format of acquired targets.
    fn format(&self) -> wgpu::TextureFormat;

    /// Whether acquired targets support `COPY_SRC` readback.
    fn supports_readback(&self) -> bool;

    /// How many textures as large as the one a frame is drawn into it has, for
    /// the window to show one as the next is drawn: what they take is counted
    /// by who draws.
    fn buffers(&self) -> u32;

    /// Acquires the next drawable target, applying any deferred reconfigure
    /// and retrying once on `Outdated`.
    fn acquire_target(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        submit_lock: &Mutex<()>,
    ) -> Result<FrameTarget, PresentError>;

    /// Presents `target` to the OS compositor. What it submits it submits
    /// holding `submit_lock`, as every submission to `queue` is.
    fn present(&mut self, queue: &wgpu::Queue, target: FrameTarget, submit_lock: &Mutex<()>);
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

/// How many textures the swap chain `config` is of has: one the window shows,
/// and as many as there may be frames on their way to it, which is what wgpu
/// asks of every system.
pub(crate) fn swap_chain_buffers(config: Option<&wgpu::SurfaceConfiguration>) -> u32 {
    config.map_or(0, |config| {
        config.desired_maximum_frame_latency.saturating_add(1)
    })
}

/// Safe `wgpu::Surface`-backed [`PlatformPresenter`] used as the cross-platform
/// baseline (generic window surfaces / Windows HWND override).
pub struct SurfacePresenter {
    surface: Option<wgpu::Surface<'static>>,
    make_surface: Option<MakeSurface>,
    config: Option<wgpu::SurfaceConfiguration>,
    requested_size: Size,
    scale: f32,
    background_color: Color,
    requested_readback: bool,
    effective_readback: bool,
    prefer_mailbox: bool,
    needs_reconfigure: bool,
    skipped: u64,
}

impl SurfacePresenter {
    /// Creates an already-configured [`SurfacePresenter`].
    pub fn new(
        surface: wgpu::Surface<'static>,
        config: wgpu::SurfaceConfiguration,
        scale: f32,
        readback: bool,
    ) -> Self {
        let requested_size = Size::new(config.width, config.height);
        Self {
            surface: Some(surface),
            make_surface: None,
            config: Some(config),
            requested_size,
            scale: sanitize_scale(scale),
            background_color: Color::WHITE,
            requested_readback: readback,
            effective_readback: readback,
            prefer_mailbox: false,
            needs_reconfigure: false,
            skipped: 0,
        }
    }

    /// Creates an unconfigured [`SurfacePresenter`] whose swapchain will be
    /// configured on `CrGpuMain` via [`PlatformPresenter::configure_for_device`].
    pub fn unconfigured(
        surface: wgpu::Surface<'static>,
        make_surface: Option<MakeSurface>,
        size: Size,
        scale: f32,
        readback: bool,
        prefer_mailbox: bool,
    ) -> Self {
        Self {
            surface: Some(surface),
            make_surface,
            config: None,
            requested_size: Size::new(size.width.max(1), size.height.max(1)),
            scale: sanitize_scale(scale),
            background_color: Color::WHITE,
            requested_readback: readback,
            effective_readback: false,
            prefer_mailbox,
            needs_reconfigure: false,
            skipped: 0,
        }
    }

    pub fn surface(&self) -> Option<&wgpu::Surface<'static>> {
        self.surface.as_ref()
    }

    pub fn config(&self) -> Option<&wgpu::SurfaceConfiguration> {
        self.config.as_ref()
    }

    pub fn background_color(&self) -> Color {
        self.background_color
    }

    pub fn needs_reconfigure(&self) -> bool {
        self.needs_reconfigure
    }
}

pub(crate) fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

impl PlatformPresenter for SurfacePresenter {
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
            .ok_or("no surface available to configure")?;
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
        self.config = Some(config);
        self.effective_readback = readback_ok;
        self.needs_reconfigure = false;
        self.skipped = 0;
        Ok(())
    }

    fn prepare_for_device_lost(&mut self, _instance: &wgpu::Instance) -> Result<(), String> {
        let Some(make_surface) = &self.make_surface else {
            return Ok(());
        };
        // Drop the old surface first so its DX12 swapchain detaches from the
        // HWND before requesting a fresh one.
        self.surface = None;
        self.config = None;
        let fresh =
            make_surface().map_err(|err| format!("no new surface for the window: {err}"))?;
        self.surface = Some(fresh);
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
        self.background_color = color;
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

    fn present(&mut self, queue: &wgpu::Queue, target: FrameTarget, _submit_lock: &Mutex<()>) {
        if let FrameTarget::Surface(surface_texture) = target {
            queue.present(surface_texture);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    /// As wgpu makes it on every system: none until it is configured.
    #[test]
    fn a_swap_chain_has_one_more_than_frames_wait_for_it() {
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: wgpu::TextureFormat::Bgra8Unorm,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: 8,
            height: 8,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: Vec::new(),
        };
        assert_eq!(swap_chain_buffers(Some(&config)), 3);
        assert_eq!(swap_chain_buffers(None), 0);
    }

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

    #[test]
    fn swap_chain_format_prefers_8bit_non_srgb_then_non_srgb_then_first() {
        use wgpu::TextureFormat as F;
        assert_eq!(
            swap_chain_format(&[F::Rgba16Float, F::Bgra8UnormSrgb, F::Bgra8Unorm]),
            Some(F::Bgra8Unorm)
        );
        assert_eq!(
            swap_chain_format(&[F::Bgra8UnormSrgb, F::Rgba8Unorm]),
            Some(F::Rgba8Unorm)
        );
        assert_eq!(
            swap_chain_format(&[F::Bgra8UnormSrgb, F::Rgba16Float]),
            Some(F::Rgba16Float)
        );
        assert_eq!(
            swap_chain_format(&[F::Bgra8UnormSrgb]),
            Some(F::Bgra8UnormSrgb)
        );
        assert_eq!(swap_chain_format(&[]), None);
    }

    #[test]
    fn swap_chain_alpha_mode_prefers_opaque_and_falls_back() {
        use wgpu::CompositeAlphaMode as A;
        assert_eq!(
            swap_chain_alpha_mode(&[A::PreMultiplied, A::Opaque, A::PostMultiplied]),
            A::Opaque
        );
        assert_eq!(
            swap_chain_alpha_mode(&[A::PreMultiplied, A::Inherit]),
            A::PreMultiplied
        );
        assert_eq!(swap_chain_alpha_mode(&[]), A::Auto);
    }

    #[test]
    fn select_present_mode_uses_mailbox_only_when_preferred_and_supported() {
        use wgpu::PresentMode as P;
        assert_eq!(
            select_present_mode(&[P::Fifo, P::Mailbox], true),
            P::Mailbox
        );
        assert_eq!(
            select_present_mode(&[P::Fifo, P::Immediate], true),
            P::AutoVsync
        );
        assert_eq!(
            select_present_mode(&[P::Fifo, P::Mailbox], false),
            P::AutoVsync
        );
    }

    #[test]
    fn clear_color_for_format_handles_unorm_and_srgb_formats() {
        // Dark toolbar color: rgb(53, 54, 58).
        let dark = Color::rgb(53, 54, 58);
        let unorm = clear_color_for_format(dark, wgpu::TextureFormat::Bgra8Unorm);
        assert!((unorm.r - 53.0 / 255.0).abs() < 1e-6);
        assert!((unorm.g - 54.0 / 255.0).abs() < 1e-6);
        assert!((unorm.b - 58.0 / 255.0).abs() < 1e-6);
        assert!((unorm.a - 1.0).abs() < 1e-6);

        // sRGB format linearizes RGB channels while leaving alpha linear.
        let srgb = clear_color_for_format(dark, wgpu::TextureFormat::Bgra8UnormSrgb);
        assert!(srgb.r < unorm.r && srgb.r > 0.03 && srgb.r < 0.04);
        assert!((srgb.a - 1.0).abs() < 1e-6);

        // Linear segment threshold (c = 10 -> 10/255 = 0.0392 <= 0.04045 -> s/12.92).
        let near_black = clear_color_for_format(
            Color::rgba(10, 0, 255, 128),
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );
        assert!((near_black.r - (10.0 / 255.0) / 12.92).abs() < 1e-6);
        assert_eq!(near_black.g, 0.0);
        assert!((near_black.b - 1.0).abs() < 1e-6);
        assert!((near_black.a - 128.0 / 255.0).abs() < 1e-6);
    }
}
