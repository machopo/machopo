//! Reads a picture that a decoder left on the GPU back into memory, for a
//! script that draws it on a canvas (Chromium's
//! `RasterInterface::ReadbackYUVPixelsAsync`, for a `media::VideoFrame` of
//! textures).
//!
//! Each of its planes is drawn into a texture of Viz's own, and copied from
//! there: what is around the picture in the decoder's textures stays behind, and
//! those are only ever sampled, whatever kind they are.

use std::any::Any;
use std::sync::{Arc, PoisonError, Weak};
use std::time::Duration;

use gfx::{Rect, Size};
use protocol::viz::chroma_size;

use crate::decoded_pictures::DecodingDevice;
use crate::gpu_context::GpuContext;
use crate::video::PictureArea;

/// How often it is seen whether the GPU is done: it takes a millisecond or
/// two.
const LOOK_EVERY: Duration = Duration::from_micros(200);

/// What a plane's rows are a multiple of bytes apart in the buffer that the GPU
/// copies them into, and what it starts at a multiple of: Direct3D copies
/// anywhere else by way of another buffer.
const ROW_ALIGNMENT: u32 = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
const PLANE_ALIGNMENT: u64 = 512;

/// The shaders that draw a plane as it is, sample for sample.
const WGSL: &str = r#"
@group(0) @binding(0) var y_plane: texture_2d<f32>;
@group(0) @binding(1) var uv_plane: texture_2d<f32>;

// Where the picture starts in the plane of Y (xy), and in that of U and V (zw).
@group(1) @binding(0) var<uniform> corner: vec4<i32>;

// One triangle, over all that is drawn into.
@vertex
fn vs_all(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let at = vec2<f32>(f32(index & 1u), f32(index >> 1u));
    return vec4<f32>(at.x * 4.0 - 1.0, 1.0 - at.y * 4.0, 0.0, 1.0);
}

@fragment
fn fs_y(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let y = textureLoad(y_plane, vec2<i32>(at.xy) + corner.xy, 0).r;
    return vec4<f32>(y, 0.0, 0.0, 1.0);
}

@fragment
fn fs_u(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let u = textureLoad(uv_plane, vec2<i32>(at.xy) + corner.zw, 0).r;
    return vec4<f32>(u, 0.0, 0.0, 1.0);
}

@fragment
fn fs_v(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let v = textureLoad(uv_plane, vec2<i32>(at.xy) + corner.zw, 0).g;
    return vec4<f32>(v, 0.0, 0.0, 1.0);
}
"#;

/// What draws the planes, on one device: made as the first is read, which few
/// pages ever do.
pub(crate) struct PlanePipelines {
    corner_layout: wgpu::BindGroupLayout,
    /// Y's, U's and V's.
    pipelines: [wgpu::RenderPipeline; 3],
}

impl PlanePipelines {
    pub(crate) fn new(device: &wgpu::Device, planes_layout: &wgpu::BindGroupLayout) -> Self {
        let corner_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("viz picture corner bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("viz picture planes layout"),
            bind_group_layouts: &[Some(planes_layout), Some(&corner_layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viz picture planes shader"),
            source: wgpu::ShaderSource::Wgsl(WGSL.into()),
        });
        let pipelines = ["fs_y", "fs_u", "fs_v"].map(|entry_point| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("viz picture plane pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_all"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry_point),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::TextureFormat::R8Unorm.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        });
        Self {
            corner_layout,
            pipelines,
        }
    }
}

/// A plane's rows in the buffer that they are copied into.
struct PlaneRows {
    size: Size,
    offset: u64,
    stride: u32,
}

/// Where the planes of a picture of `size` go in a buffer, and how long that
/// is.
fn rows_of(size: Size) -> Option<([PlaneRows; 3], u64)> {
    let mut end = 0_u64;
    let mut place = |size: Size| {
        let stride = size.width.checked_next_multiple_of(ROW_ALIGNMENT)?;
        let offset = end.checked_next_multiple_of(PLANE_ALIGNMENT)?;
        let bytes = u64::from(stride).checked_mul(u64::from(size.height))?;
        end = offset.checked_add(bytes)?;
        Some(PlaneRows {
            size,
            offset,
            stride,
        })
    };
    let chroma = chroma_size(size);
    let planes = [place(size)?, place(chroma)?, place(chroma)?];
    Some((planes, end))
}

/// A picture that a decoder left on the GPU, which the decoder doesn't have back
/// while this is there.
pub(crate) struct PictureToRead {
    /// The device it is on.
    pub(crate) gpu: Weak<GpuContext>,
    pub(crate) bind_group: wgpu::BindGroup,
    pub(crate) area: PictureArea,
    pub(crate) _held: Arc<dyn Any + Send + Sync>,
}

impl PictureToRead {
    /// Its samples of Y, then those of U, and those of V: each plane's rows from
    /// the top, with nothing between them. `None` if the device is lost, or
    /// fails it.
    ///
    /// Waits for the GPU, which has to be through with what it was given before:
    /// not for a thread that has more to do.
    pub(crate) fn read(self) -> Option<Vec<u8>> {
        let _span = trace_event::trace_event!("PictureToRead::Read");
        let gpu = self.gpu.upgrade()?;
        let Rect { width, height, .. } = self.area.visible_rect();
        let (planes, len) = rows_of(Size::new(width, height))?;
        let (buffer, error) = gpu.scoped("reading a decoded picture", || {
            self.copy(&gpu, &planes, len)
        });
        if error.is_some() {
            return None;
        }
        let is_mapped = Arc::new(std::sync::OnceLock::new());
        let says = Arc::clone(&is_mapped);
        buffer.map_async(wgpu::MapMode::Read, .., move |mapped| {
            says.set(mapped.is_ok()).ok();
        });
        let device = DecodingDevice::of(gpu);
        // Not by a wait of wgpu's: Viz can't show a frame during one. Whether the
        // device is lost is asked too, so as not to rely on what wgpu does then with
        // what waits to be mapped.
        while is_mapped.get().is_none() {
            if device.is_lost() || device.device().poll(wgpu::PollType::Poll).is_err() {
                return None;
            }
            std::thread::sleep(LOOK_EVERY);
        }
        // What a lost device was given counts as done, but isn't mapped.
        if is_mapped.get() != Some(&true) {
            return None;
        }
        let mapped = buffer.get_mapped_range(..).ok()?;
        let mut samples = Vec::with_capacity(mapped.len());
        for PlaneRows {
            size,
            offset,
            stride,
        } in planes
        {
            let (stride, width) = (
                usize::try_from(stride).ok()?,
                usize::try_from(size.width).ok()?,
            );
            let rows = mapped.get(usize::try_from(offset).ok()?..)?.chunks(stride);
            for row in rows.take(usize::try_from(size.height).ok()?) {
                samples.extend_from_slice(row.get(..width)?);
            }
        }
        Some(samples)
    }

    /// Has the GPU copy the samples into a buffer of `len` bytes, each plane where
    /// `planes` says.
    fn copy(&self, gpu: &GpuContext, planes: &[PlaneRows; 3], len: u64) -> wgpu::Buffer {
        let device = &gpu.device;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viz picture samples"),
            size: len,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let PlanePipelines {
            corner_layout,
            pipelines,
        } = gpu.plane_pipelines();
        let Rect { x, y, .. } = self.area.visible_rect();
        // Each sample of U and of V is two pixels wide and high.
        let corner = [x, y, x.div_euclid(2), y.div_euclid(2)];
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viz picture corner"),
            size: size_of_val(&corner) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue
            .write_buffer(&uniform, 0, bytemuck::cast_slice(&corner));
        let corner = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("viz picture corner bg"),
            layout: corner_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("viz picture"),
        });
        for (plane, pipeline) in planes.iter().zip(pipelines) {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("viz picture plane"),
                size: wgpu::Extent3d {
                    width: plane.size.width,
                    height: plane.size.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("viz picture plane"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_bind_group(1, &corner, &[]);
            pass.draw(0..3, 0..1);
            drop(pass);
            encoder.copy_texture_to_buffer(
                texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: plane.offset,
                        bytes_per_row: Some(plane.stride),
                        rows_per_image: None,
                    },
                },
                texture.size(),
            );
        }
        let submitting = gpu.submit_lock.lock();
        let _submitting = submitting.unwrap_or_else(PoisonError::into_inner);
        gpu.queue.submit([encoder.finish()]);
        buffer
    }
}
