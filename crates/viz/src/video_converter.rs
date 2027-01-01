//! Makes a video's picture RGB, all of it, upright and as large as it is: for the textures
//! of WebGL's that show it, and for the 2D canvases that are drawn with it (Chromium's
//! `media::PaintCanvasVideoRenderer`, which has Skia do so). What Viz shows itself it never
//! does that for ([`crate::video`]).

use gfx::{RectF, Size, VideoRotation};
use protocol::webgl::VideoConversion;

use crate::gpu_context::{GpuContext, QUAD_UNIFORM_SIZE};
use crate::video::{PICTURE_WGSL, PlaneConfig, VideoPicture};

/// What a picture is made in: how the system has the textures that WebGL is lent.
pub(crate) const CONVERTED_FORMAT: wgpu::TextureFormat = if cfg!(target_os = "macos") {
    wgpu::TextureFormat::Bgra8Unorm
} else {
    wgpu::TextureFormat::Rgba8Unorm
};

/// The shader, with [`PICTURE_WGSL`].
const WGSL: &str = r#"
struct Place {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

// One triangle over all that is drawn into. Its number says how the picture is turned, and
// flipped after that (`first_vertex`).
@vertex
fn vs_turned(@builtin(vertex_index) index: u32) -> Place {
    let corner = vec2<f32>(f32(index & 1u), f32((index >> 1u) & 1u)) * 2.0;
    var at = corner;
    if ((index >> 4u) & 1u) == 1u {
        at.y = 1.0 - at.y;
    }
    // Where that is in the picture before it is turned.
    switch (index >> 2u) & 3u {
        case 1u: { at = vec2<f32>(at.y, 1.0 - at.x); }
        case 2u: { at = vec2<f32>(1.0 - at.x, 1.0 - at.y); }
        case 3u: { at = vec2<f32>(1.0 - at.y, at.x); }
        default: {}
    }
    let position = vec4<f32>(corner.x * 2.0 - 1.0, 1.0 - corner.y * 2.0, 0.0, 1.0);
    return Place(position, at);
}

@fragment
fn fs_i420(in: Place) -> @location(0) vec4<f32> {
    return vec4<f32>(i420_at(in.uv), 1.0);
}

@fragment
fn fs_nv12(in: Place) -> @location(0) vec4<f32> {
    return vec4<f32>(nv12_at(in.uv), 1.0);
}
"#;

fn shader() -> String {
    format!("{PICTURE_WGSL}{WGSL}")
}

/// The first of the triangle's three vertices for a picture that is turned and flipped so.
fn first_vertex(rotation: VideoRotation, is_flipped: bool) -> u32 {
    let turned = match rotation {
        VideoRotation::None => 0,
        VideoRotation::Quarter => 1 << 2,
        VideoRotation::Half => 2 << 2,
        VideoRotation::ThreeQuarters => 3 << 2,
    };
    turned | u32::from(is_flipped) << 4
}

/// What draws the pictures, on one device: made as the first is, which few pages ever have.
pub(crate) struct ConverterPipelines {
    i420: wgpu::RenderPipeline,
    nv12: wgpu::RenderPipeline,
}

impl ConverterPipelines {
    pub(crate) fn new(
        device: &wgpu::Device,
        planes_layout: &wgpu::BindGroupLayout,
        uniforms_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viz video converter shader"),
            source: wgpu::ShaderSource::Wgsl(shader().into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("viz video converter layout"),
            bind_group_layouts: &[Some(planes_layout), Some(uniforms_layout)],
            immediate_size: 0,
        });
        let pipeline = |config: PlaneConfig| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("viz video converter pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_turned"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(config.entry_point()),
                    compilation_options: Default::default(),
                    targets: &[Some(CONVERTED_FORMAT.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            i420: pipeline(PlaneConfig::I420),
            nv12: pipeline(PlaneConfig::Nv12),
        }
    }
}

impl VideoPicture {
    /// How large it is once it is upright.
    pub(crate) fn upright_size(&self, rotation: VideoRotation) -> Size {
        let visible = self.area.visible_rect();
        rotation.turned(Size::new(visible.width, visible.height))
    }

    /// What draws it, upright, over all of `target`, which is of
    /// [`CONVERTED_FORMAT`] and as large as it is then. None if there is nothing of it.
    pub(crate) fn converted(
        &self,
        gpu: &GpuContext,
        conversion: &VideoConversion,
        target: &wgpu::Texture,
    ) -> Option<wgpu::CommandBuffer> {
        let uniform = self.uniform(RectF::new(0.0, 0.0, 1.0, 1.0))?;
        let pipelines = gpu.converter_pipelines();
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viz video converter uniform"),
            size: QUAD_UNIFORM_SIZE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue
            .write_buffer(&buffer, 0, bytemuck::bytes_of(&uniform));
        let uniforms = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("viz video converter bg"),
            layout: &gpu.uniforms_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(QUAD_UNIFORM_SIZE),
                }),
            }],
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let described = wgpu::CommandEncoderDescriptor {
            label: Some("viz video converter"),
        };
        let mut encoder = gpu.device.create_command_encoder(&described);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("viz video converter"),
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
        pass.set_pipeline(match self.config {
            PlaneConfig::I420 => &pipelines.i420,
            PlaneConfig::Nv12 => &pipelines.nv12,
        });
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_bind_group(1, &uniforms, &[0]);
        let first = first_vertex(conversion.rotation, conversion.is_flipped);
        pass.draw(first..first.saturating_add(3), 0..1);
        drop(pass);
        Some(encoder.finish())
    }
}
