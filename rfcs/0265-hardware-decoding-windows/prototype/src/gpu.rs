//! Viz's part: a wgpu device on Direct3D 12, made as `viz::gpu_context` makes its own, that samples a decoder's pictures.
use crate::clip::hash_nv12;
use wgpu::hal::api::Dx12;
use windows::Win32::Graphics::Direct3D12::{D3D12_MESSAGE, D3D12_MESSAGE_SEVERITY_WARNING, ID3D12CommandQueue, ID3D12Device, ID3D12Fence, ID3D12InfoQueue, ID3D12Resource};
use windows::core::Interface;
use windows::Win32::Graphics::Dxgi::{DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3};

pub struct Gpu {
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    layout: wgpu::BindGroupLayout,
    luma: wgpu::RenderPipeline,
    chroma: wgpu::RenderPipeline,
}

const WGSL: &str = "
@group(0) @binding(0) var y: texture_2d<f32>;
@group(0) @binding(1) var uv: texture_2d<f32>;
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}
@fragment fn luma(@builtin(position) at: vec4f) -> @location(0) vec4f { return textureLoad(y, vec2u(at.xy), 0); }
@fragment fn chroma(@builtin(position) at: vec4f) -> @location(0) vec4f { return textureLoad(uv, vec2u(at.xy), 0); }
";

impl Gpu {
    pub fn new(validate: bool, warp: bool) -> Self {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::DX12;
        descriptor.flags = if validate { wgpu::InstanceFlags::VALIDATION } else { wgpu::InstanceFlags::empty() };
        let instance = wgpu::Instance::new(descriptor);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance, force_fallback_adapter: warp, ..Default::default()
        })).unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::TEXTURE_FORMAT_NV12,
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        })).unwrap();
        device.set_device_lost_callback(|reason, message| println!("  THE DEVICE IS LOST: {reason:?} {message}"));
        device.on_uncaptured_error(std::sync::Arc::new(|error| println!("  WGPU: {error}")));
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(WGSL.into()) });
        let entry = |binding| wgpu::BindGroupLayoutEntry {
            binding, visibility: wgpu::ShaderStages::FRAGMENT, count: None,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &[entry(0), entry(1)] });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
        let pipeline = |entry, format: wgpu::TextureFormat| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None, layout: Some(&pipeline_layout), cache: None, multiview_mask: None,
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            primitive: Default::default(), depth_stencil: None, multisample: Default::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some(entry), compilation_options: Default::default(), targets: &[Some(format.into())] }),
        });
        let (luma, chroma) = (pipeline("luma", wgpu::TextureFormat::R8Unorm), pipeline("chroma", wgpu::TextureFormat::Rg8Unorm));
        Self { adapter, device, queue, layout, luma, chroma }
    }

    pub fn raw_device(&self) -> ID3D12Device {
        unsafe { self.device.as_hal::<Dx12>() }.unwrap().raw_device().clone()
    }

    pub fn raw_queue(&self) -> ID3D12CommandQueue {
        unsafe { self.device.as_hal::<Dx12>() }.unwrap().raw_queue().clone()
    }

    /// What Direct3D 12's debug layer has said, by message, with how many times.
    pub fn complaints(&self) -> std::collections::BTreeMap<String, usize> { unsafe {
        let mut said = std::collections::BTreeMap::new();
        let Ok(queue) = self.raw_device().cast::<ID3D12InfoQueue>() else { return said };
        for i in 0..queue.GetNumStoredMessages() {
            let mut length = 0;
            queue.GetMessage(i, None, &mut length).unwrap();
            let mut bytes = vec![0u64; length.div_ceil(8)];
            let message = bytes.as_mut_ptr().cast::<D3D12_MESSAGE>();
            queue.GetMessage(i, Some(message), &mut length).unwrap();
            let m = &*message;
            if m.Severity.0 > D3D12_MESSAGE_SEVERITY_WARNING.0 { continue }
            let text = std::slice::from_raw_parts(m.pDescription, m.DescriptionByteLength.saturating_sub(1));
            let text = String::from_utf8_lossy(text);
            let text: String = text.split_whitespace().map(|w| if w.starts_with("0x0") { "0x…" } else { w }).collect::<Vec<_>>().join(" ");
            *said.entry(format!("[{}] {text}", m.ID.0)).or_default() += 1;
        }
        said
    } }

    pub fn raw_adapter(&self) -> IDXGIAdapter3 {
        unsafe { self.adapter.as_hal::<Dx12>() }.unwrap().as_raw().clone()
    }

    /// Bytes of the GPU's own memory this process uses, in MiB.
    pub fn memory(&self) -> f64 {
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        unsafe { self.raw_adapter().QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info) }.unwrap();
        info.CurrentUsage as f64 / 1048576.0
    }

    /// The next submit waits, on the GPU, until `fence` is at `value`.
    pub fn wait(&self, fence: &ID3D12Fence, value: u64) {
        unsafe { self.queue.as_hal::<Dx12>() }.unwrap().add_wait_fence(fence.clone(), value);
    }

    /// `resource`, a decoder's NV12 texture, as one of wgpu's. Nothing is copied.
    pub fn import(&self, resource: ID3D12Resource) -> wgpu::Texture {
        let desc = unsafe { resource.GetDesc() };
        let size = wgpu::Extent3d { width: desc.Width as u32, height: desc.Height, depth_or_array_layers: u32::from(desc.DepthOrArraySize) };
        let format = wgpu::TextureFormat::NV12;
        unsafe {
            let texture = wgpu::hal::dx12::Device::texture_from_raw(resource, format, wgpu::TextureDimension::D2, size, 1, 1);
            self.device.create_texture_from_hal::<Dx12>(texture, &wgpu::TextureDescriptor {
                label: None, size, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING, view_formats: &[],
            }, wgpu::TextureUses::RESOURCE)
        }
    }

    fn bind(&self, texture: &wgpu::Texture, slice: u32) -> wgpu::BindGroup {
        let view = |aspect, format| texture.create_view(&wgpu::TextureViewDescriptor {
            aspect, format: Some(format), dimension: Some(wgpu::TextureViewDimension::D2), base_array_layer: slice, array_layer_count: Some(1), ..Default::default()
        });
        let (y, uv) = (view(wgpu::TextureAspect::Plane0, wgpu::TextureFormat::R8Unorm), view(wgpu::TextureAspect::Plane1, wgpu::TextureFormat::Rg8Unorm));
        self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.layout, entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&y) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&uv) },
        ] })
    }

    /// Draws the picture's two planes, each with a shader that samples it, and hashes what was drawn, read back.
    pub fn draw_and_hash(&self, texture: &wgpu::Texture, slice: u32, width: u32, height: u32) -> u64 {
        let bind = self.bind(texture, slice);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut draw = |pipeline: &wgpu::RenderPipeline, format: wgpu::TextureFormat, width: u32, height: u32, texel: u32| {
            let size = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
            let target = self.device.create_texture(&wgpu::TextureDescriptor {
                label: None, size, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC, view_formats: &[],
            });
            let view = target.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &view, resolve_target: None, depth_slice: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
            drop(pass);
            let stride = (width * texel).next_multiple_of(256);
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: u64::from(stride * height), usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            encoder.copy_texture_to_buffer(target.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(stride), rows_per_image: None } }, size);
            (buffer, stride as usize)
        };
        let (y, y_stride) = draw(&self.luma, wgpu::TextureFormat::R8Unorm, width, height, 1);
        let (uv, uv_stride) = draw(&self.chroma, wgpu::TextureFormat::Rg8Unorm, width.div_ceil(2), height.div_ceil(2), 2);
        self.queue.submit([encoder.finish()]);
        y.slice(..).map_async(wgpu::MapMode::Read, |r| if let Err(e) = r { println!("  mapping: {e}") });
        uv.slice(..).map_async(wgpu::MapMode::Read, |r| if let Err(e) = r { println!("  mapping: {e}") });
        self.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        if let Err(e) = unsafe { self.raw_device().GetDeviceRemovedReason() } { println!("  Direct3D 12 says the device is gone: {e}"); std::process::exit(3) }
        let (y, uv) = (y.slice(..).get_mapped_range().unwrap(), uv.slice(..).get_mapped_range().unwrap());
        hash_nv12(width as usize, height as usize, &y, y_stride, &uv, uv_stride)
    }

    /// Draws the picture, and reads nothing back: what a frame of a page with a video costs.
    pub fn draw(&self, texture: &wgpu::Texture, slice: u32, target: &wgpu::TextureView) {
        let bind = self.bind(texture, slice);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: target, resolve_target: None, depth_slice: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } })],
            ..Default::default()
        });
        pass.set_pipeline(&self.luma);
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        self.queue.submit([encoder.finish()]);
        self.device.poll(wgpu::PollType::Poll).unwrap();
    }

    pub fn target(&self, width: u32, height: u32) -> wgpu::TextureView {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: None, size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 }, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm, usage: wgpu::TextureUsages::RENDER_ATTACHMENT, view_formats: &[],
        }).create_view(&Default::default())
    }
}
