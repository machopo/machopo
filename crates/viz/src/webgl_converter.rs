//! Makes what WebGL drew a picture that 2D canvases are drawn with: upright, of sRGB, and
//! multiplied by its alpha, whichever of these the page had otherwise (Chromium's
//! `RasterInterface::CopySharedImage` has Skia do so, for a `CanvasResourceProvider`'s image).
//! What Viz shows itself it never does that for: the quads' shader does as it draws them.

use crate::gpu_context::{GpuContext, RENDER_PASS_FORMAT};
use crate::wgpu_renderer::{AlphaType, DISPLAY_P3_WGSL, SurfaceOrigin, UploadedResource};

/// The shader, with [`DISPLAY_P3_WGSL`].
const WGSL: &str = r#"
@group(0) @binding(0) var picture: texture_2d<f32>;

struct Place {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) how: u32,
}

const IS_BOTTOM_UP: u32 = 1u;
const IS_UNPREMULTIPLIED: u32 = 2u;
const IS_DISPLAY_P3: u32 = 4u;

// One triangle over all that is drawn into. Its number says how the picture is
// (`first_vertex`).
@vertex
fn vs_all(@builtin(vertex_index) index: u32) -> Place {
    let corner = vec2<f32>(f32(index & 1u), f32((index >> 1u) & 1u)) * 4.0 - 1.0;
    return Place(vec4<f32>(corner, 0.0, 1.0), index >> 2u);
}

@fragment
fn fs_upright(in: Place) -> @location(0) vec4<f32> {
    var at = vec2<u32>(in.position.xy);
    if (in.how & IS_BOTTOM_UP) != 0u {
        at.y = textureDimensions(picture).y - 1u - at.y;
    }
    let sampled = textureLoad(picture, at, 0);
    let is_unpremultiplied = (in.how & IS_UNPREMULTIPLIED) != 0u;
    if (in.how & IS_DISPLAY_P3) == 0u {
        let by = select(1.0, sampled.a, is_unpremultiplied);
        return vec4<f32>(sampled.rgb * by, sampled.a);
    }
    let color = select(sampled.rgb / max(sampled.a, 0.0001), sampled.rgb, is_unpremultiplied);
    // What sRGB has no color for is the nearest that it has, as where the CPU does this: more
    // than all of one would be light that is added to what is below.
    let of_srgb = min(srgb_from_display_p3(min(color, vec3<f32>(1.0))), vec3<f32>(1.0));
    return vec4<f32>(of_srgb * sampled.a, sampled.a);
}
"#;

fn shader() -> String {
    format!("{DISPLAY_P3_WGSL}{WGSL}")
}

/// The first of the triangle's three vertices for what `picture` is.
fn first_vertex(picture: &UploadedResource) -> u32 {
    let is_bottom_up = picture.origin == SurfaceOrigin::BottomLeft;
    let is_unpremultiplied = picture.alpha_type == AlphaType::Unpremultiplied;
    let is_display_p3 = picture.color_space == gfx::PredefinedColorSpace::DisplayP3;
    u32::from(is_bottom_up) << 2
        | u32::from(is_unpremultiplied) << 3
        | u32::from(is_display_p3) << 4
}

/// What draws the pictures, on one device: made as the first is, which few pages ever have.
pub(crate) struct WebGlConverter(wgpu::RenderPipeline);

impl WebGlConverter {
    pub(crate) fn new(device: &wgpu::Device, picture_layout: &wgpu::BindGroupLayout) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viz WebGL converter shader"),
            source: wgpu::ShaderSource::Wgsl(shader().into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("viz WebGL converter layout"),
            bind_group_layouts: &[Some(picture_layout)],
            immediate_size: 0,
        });
        let described = wgpu::RenderPipelineDescriptor {
            label: Some("viz WebGL converter pipeline"),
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
                entry_point: Some("fs_upright"),
                compilation_options: Default::default(),
                targets: &[Some(RENDER_PASS_FORMAT.into())],
            }),
            multiview_mask: None,
            cache: None,
        };
        Self(device.create_render_pipeline(&described))
    }
}

/// `picture`, which is `gpu`'s, as a canvas's.
pub(crate) fn as_canvas(gpu: &GpuContext, picture: &UploadedResource) -> UploadedResource {
    let made = gpu.canvas(picture.size);
    let described = wgpu::CommandEncoderDescriptor {
        label: Some("viz WebGL converter"),
    };
    let mut encoder = gpu.device.create_command_encoder(&described);
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("viz WebGL converter"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &made.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    pass.set_pipeline(&gpu.webgl_converter().0);
    pass.set_bind_group(0, &picture.bind_group, &[]);
    let first = first_vertex(picture);
    pass.draw(first..first.saturating_add(3), 0..1);
    drop(pass);
    let _submitting = gpu.submit_lock.lock().unwrap_or_else(|e| e.into_inner());
    gpu.queue.submit([encoder.finish()]);
    made
}
