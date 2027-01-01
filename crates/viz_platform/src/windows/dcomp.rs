//! Windows DirectComposition presenter (`gl::DCompPresenter` /
//! `viz::SkiaOutputDeviceDComp`): what Viz draws a window with, on the two
//! composition surfaces the window shows ([`super::surface_host`], which has
//! the window's tree): the content's, as large as the window, and a 1×1
//! backdrop, the theme's color. It knows the surfaces by their handles alone:
//! the window may be another process's.

use std::os::windows::io::{AsRawHandle as _, OwnedHandle};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gfx::{Color, Size};

use super::surface_host::WindowSurfaces;
use crate::presenter::{
    FrameTarget, PlatformPresenter, PresentError, SurfaceAcquireOutcome,
    acquire_surface_with_retry, apply_surface_resize, build_surface_config, clear_color_for_format,
    sanitize_scale, select_present_mode, swap_chain_alpha_mode, swap_chain_buffers,
    swap_chain_format,
};

/// What makes a swap chain on `surface` as it is configured.
fn create_surface_on(
    instance: &wgpu::Instance,
    surface: &OwnedHandle,
) -> Result<wgpu::Surface<'static>, String> {
    let raw = surface.as_raw_handle();
    // SAFETY: `surface` is a composition surface's handle, which `wgpu-hal`'s
    // DX12 backend borrows until the `wgpu::Surface` goes: it stays open that
    // long, as `WindowsDCompPresenter` declares its `wgpu::Surface` fields
    // before `surfaces`, and so drops them first.
    unsafe { instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::SurfaceHandle(raw)) }
        .map_err(|err| format!("create_surface_unsafe(SurfaceHandle): {err}"))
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
    // CRITICAL DROP ORDER: both `wgpu::Surface`s MUST drop before `surfaces`,
    // whose handles they borrow.
    content_surface: Option<wgpu::Surface<'static>>,
    bg_surface: Option<wgpu::Surface<'static>>,
    surfaces: WindowSurfaces,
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
    /// Told once the first frame has been presented.
    first_frame: Option<Box<dyn FnOnce() + Send>>,
}

impl WindowsDCompPresenter {
    /// Draws into `surfaces`, which a window shows, if not yet, from
    /// `first_frame` on, which is told once: each has no swap chain on it
    /// yet.
    #[expect(
        clippy::too_many_arguments,
        reason = "what a window's output is, each a type of its own"
    )]
    pub fn new(
        surfaces: WindowSurfaces,
        instance: &wgpu::Instance,
        size: Size,
        scale: f32,
        background_color: Color,
        readback: bool,
        prefer_mailbox: bool,
        first_frame: Option<Box<dyn FnOnce() + Send>>,
    ) -> Result<Self, String> {
        let bg_surface = create_surface_on(instance, &surfaces.backdrop)?;
        let content_surface = create_surface_on(instance, &surfaces.content)?;

        Ok(Self {
            content_surface: Some(content_surface),
            bg_surface: Some(bg_surface),
            surfaces,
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
            first_frame,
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
        let mut needs_reconfigure = false;
        let acquired = acquire_surface_with_retry(
            &mut needs_reconfigure,
            || {
                let _no_submits = submit_lock.lock().unwrap_or_else(|e| e.into_inner());
                surface.configure(device, config);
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
        // Release the swapchains tied to the lost DX12 device first: a
        // composition surface takes one at a time. The window shows the last
        // frame until the next one's first.
        self.content_surface = None;
        self.bg_surface = None;
        self.content_config = None;
        self.bg_config = None;

        self.bg_surface = Some(create_surface_on(instance, &self.surfaces.backdrop)?);
        self.content_surface = Some(create_surface_on(instance, &self.surfaces.content)?);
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

    fn buffers(&self) -> u32 {
        swap_chain_buffers(self.content_config.as_ref())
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
            if let Some(told) = self.first_frame.take() {
                told();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A device on the adapter every machine has, WARP: what is on the
    /// screen isn't looked at here.
    struct Gpu {
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        submit_lock: Mutex<()>,
    }

    impl Gpu {
        fn new(instance: &wgpu::Instance) -> Self {
            let adapter =
                pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    force_fallback_adapter: true,
                    ..Default::default()
                }))
                .expect("WARP");
            let (device, queue) =
                pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                    .expect("a device");
            Self {
                adapter,
                device,
                queue,
                submit_lock: Mutex::new(()),
            }
        }

        /// `presenter` draws with this device from now on.
        fn configure(&self, presenter: &mut WindowsDCompPresenter) {
            presenter
                .configure_for_device(&self.adapter, &self.device, &self.queue, &self.submit_lock)
                .unwrap();
        }

        /// `presenter` presents a frame: its size.
        fn draw(&self, presenter: &mut WindowsDCompPresenter) -> Size {
            let target = presenter
                .acquire_target(&self.device, &self.queue, &self.submit_lock)
                .expect("a frame to draw into");
            let FrameTarget::Surface(frame) = &target else {
                panic!("not a swap chain's");
            };
            let size = Size::new(frame.texture.width(), frame.texture.height());
            let view = frame.texture.create_view(&Default::default());
            let mut encoder = self.device.create_command_encoder(&Default::default());
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations::default(),
                })],
                ..Default::default()
            });
            self.queue.submit([encoder.finish()]);
            presenter.present(&self.queue, target, &self.submit_lock);
            size
        }
    }

    fn instance() -> wgpu::Instance {
        wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        })
    }

    /// A presenter of new surfaces, and what it says of its first frame.
    fn presenter(
        instance: &wgpu::Instance,
    ) -> (WindowsDCompPresenter, crossbeam_channel::Receiver<()>) {
        let (told, first_frame) = crossbeam_channel::unbounded();
        let presenter = WindowsDCompPresenter::new(
            WindowSurfaces::new().unwrap(),
            instance,
            Size::new(80, 60),
            1.0,
            Color::WHITE,
            false,
            true,
            Some(Box::new(move || told.send(()).unwrap())),
        )
        .unwrap();
        (presenter, first_frame)
    }

    /// The surfaces are drawn into with no window that shows them, as large
    /// as was last asked; and after the device is lost, with the next one:
    /// the last one's swap chains let go of the surfaces first, which take
    /// one at a time (with what of theirs is still on the old device, which
    /// goes first too, as `viz`'s renderer has it).
    #[test]
    fn surfaces_are_drawn_into_again_after_the_device_is_lost() {
        let instance = instance();
        let (mut presenter, first_frame) = presenter(&instance);
        let first = Gpu::new(&instance);
        first.configure(&mut presenter);
        assert!(!presenter.bg_dirty, "the backdrop is drawn");
        assert!(first_frame.is_empty(), "which isn't a frame");
        assert_eq!(first.draw(&mut presenter), Size::new(80, 60));
        assert_eq!(first_frame.try_iter().count(), 1);
        presenter.resize(Size::new(100, 70), 1.0);
        assert_eq!(first.draw(&mut presenter), Size::new(100, 70));

        presenter.prepare_for_device_lost(&instance).unwrap();
        drop(first);
        let second = Gpu::new(&instance);
        second.configure(&mut presenter);
        assert!(!presenter.bg_dirty, "the backdrop is drawn again");
        assert_eq!(second.draw(&mut presenter), Size::new(100, 70));
        assert!(first_frame.is_empty(), "only the first is said");
    }
}
