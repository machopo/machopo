//! What the tests of a decoder's pictures here have in common: samples to write in
//! place of a decoder, and what the GPU samples of them.

use gfx::Size;

/// The samples of planes of `size`, unlike their neighbors', each of `y`
/// a byte and each of `uv` two.
pub(crate) fn samples(size: Size, salt: usize) -> (Vec<u8>, Vec<u8>) {
    let of = |plane: usize| {
        move |at: usize| u8::try_from((at * 7 + at / 3 + (plane + salt) * 83) % 251).unwrap()
    };
    let y = (size.width * size.height) as usize;
    ((0..y).map(of(0)).collect(), (0..y / 2).map(of(1)).collect())
}

const COPY: &str = "
    @group(0) @binding(0) var plane: texture_2d<f32>;
    @vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
        return vec4f(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
    }
    @fragment fn fs(@builtin(position) at: vec4f) -> @location(0) vec4f {
        return textureLoad(plane, vec2u(at.xy), 0);
    }";

/// Draws the samples of a plane of `texture`, of `format`, one each to a
/// pixel, into the buffer they are to be read back from.
pub(crate) fn draw_plane(
    (device, queue): &(wgpu::Device, wgpu::Queue),
    texture: &wgpu::Texture,
    aspect: wgpu::TextureAspect,
    format: wgpu::TextureFormat,
    size: Size,
) -> wgpu::Buffer {
    let plane = texture.create_view(&wgpu::TextureViewDescriptor {
        aspect,
        format: Some(format),
        ..Default::default()
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(COPY.into()),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: None,
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: None,
            compilation_options: Default::default(),
            targets: &[Some(format.into())],
        }),
        multiview_mask: None,
        cache: None,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(&plane),
        }],
    });
    let extent = wgpu::Extent3d {
        width: size.width,
        height: size.height,
        depth_or_array_layers: 1,
    };
    #[expect(clippy::disallowed_methods, reason = "a test's, which nothing counts")]
    let drawn = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256 * u64::from(size.height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &drawn.create_view(&Default::default()),
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations::default(),
        })],
        ..Default::default()
    });
    pass.set_pipeline(&pipeline);
    pass.set_bind_group(0, &bind_group, &[]);
    pass.draw(0..3, 0..1);
    drop(pass);
    encoder.copy_texture_to_buffer(
        drawn.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &read,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: None,
            },
        },
        extent,
    );
    queue.submit([encoder.finish()]);
    read
}

/// What `buffer` has, rows of `row` bytes 256 apart, once the GPU has
/// written it.
pub(crate) fn read(device: &wgpu::Device, buffer: &wgpu::Buffer, row: usize) -> Vec<u8> {
    buffer.map_async(wgpu::MapMode::Read, .., Result::unwrap);
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let bytes = buffer.get_mapped_range(..).unwrap();
    bytes
        .chunks(256)
        .flat_map(|bytes| &bytes[..row])
        .copied()
        .collect()
}
