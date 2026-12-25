//! A video decoder's pictures on Direct3D 12: the textures of NV12 it
//! writes them into, as wgpu's on the same device (`gpu::D3DImageBacking`
//! of a decoder's picture buffer), for Viz to draw with no copy.

use wgpu::hal::api::Dx12;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
    D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE, ID3D12Device, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
use windows::core::{IUnknown, Interface as _};

/// The Direct3D 12 device that `device` is, for a decoder to be made on: a
/// reference of its own.
pub fn d3d12_device(device: &wgpu::Device) -> Result<ID3D12Device, String> {
    // SAFETY: nothing is destroyed through it: all that is taken is a
    // reference of its own to the device.
    let hal = unsafe { device.as_hal::<Dx12>() }.ok_or("not a Direct3D 12 device")?;
    Ok(hal.raw_device().clone())
}

/// Whether the Direct3D 12 device that `device` is has been removed, as Windows
/// does when its driver fails: nothing more comes of it. wgpu hears of that only
/// from a call that fails for it, which not all do.
pub fn is_device_removed(device: &wgpu::Device) -> bool {
    // SAFETY: it only says how the device is, at any time, on any thread.
    d3d12_device(device).is_ok_and(|device| unsafe { device.GetDeviceRemovedReason() }.is_err())
}

/// How large the picture of NV12 is that a texture made as `desc` has, if it
/// is one of its own, that a shader may sample.
fn picture_size(desc: &D3D12_RESOURCE_DESC) -> Option<wgpu::Extent3d> {
    let is_one = desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && desc.Format == DXGI_FORMAT_NV12
        && desc.DepthOrArraySize == 1
        && desc.MipLevels == 1
        && desc.SampleDesc.Count == 1
        && !desc
            .Flags
            .contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE);
    let width = u32::try_from(desc.Width).ok().filter(|_| is_one)?;
    Some(wgpu::Extent3d {
        width,
        height: desc.Height,
        depth_or_array_layers: 1,
    })
}

/// `resource`, a texture of NV12 on the Direct3D 12 device that `device`
/// is, as one of wgpu's to sample: the same memory, which is there as long
/// as what is returned, or anything submitted that samples it.
///
/// The GPU keeps no order between a decoder's queue and wgpu's. So what is
/// in it is to be written before what draws it is submitted, and written
/// over only once that is done. It is to be in
/// `D3D12_RESOURCE_STATE_COMMON` then too, where a decoder's queue leaves
/// what it wrote: a queue that only samples it takes it from there and
/// leaves it there, with no barrier, and none is made here. (Otherwise what
/// is drawn is anything, or the device is lost.)
pub fn nv12_texture(
    device: &wgpu::Device,
    resource: &ID3D12Resource,
) -> Result<wgpu::Texture, String> {
    if !device
        .features()
        .contains(wgpu::Features::TEXTURE_FORMAT_NV12)
    {
        return Err("a device that samples no NV12".to_owned());
    }
    let mut made_on: Option<ID3D12Device> = None;
    // SAFETY: `made_on` is a place for the interface it is asked for, which
    // it writes there, or nothing.
    unsafe { resource.GetDevice(&mut made_on) }.map_err(|err| format!("GetDevice: {err}"))?;
    // Two interfaces are of one object if it says it is the same `IUnknown`.
    let identity = |device: &ID3D12Device| device.cast::<IUnknown>().ok();
    let this = identity(&d3d12_device(device)?);
    if this.is_none() || made_on.as_ref().and_then(identity) != this {
        return Err("a texture of another device".to_owned());
    }
    // SAFETY: reads what the resource was made as.
    let made_as = unsafe { resource.GetDesc() };
    let size = picture_size(&made_as)
        .ok_or_else(|| format!("not a picture of NV12 to sample: {made_as:?}"))?;
    let descriptor = wgpu::TextureDescriptor {
        label: Some("a decoder's picture"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::NV12,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    };
    // SAFETY: `descriptor` says what `made_as` does. The reference it takes
    // to the resource is one of its own, let go with the texture, which wgpu
    // keeps as long as anything submitted samples it.
    let texture = unsafe {
        wgpu::hal::dx12::Device::texture_from_raw(
            resource.clone(),
            descriptor.format,
            descriptor.dimension,
            descriptor.size,
            descriptor.mip_level_count,
            descriptor.sample_count,
        )
    };
    // SAFETY: it is of this device, as `descriptor` says, and `RESOURCE` is
    // what `D3D12_RESOURCE_STATE_COMMON` is to a queue that samples it. That
    // it is in that state, and that its samples are written, the caller
    // says; if not, the GPU reads the texture otherwise than was meant, and
    // writes nothing.
    Ok(unsafe {
        device.create_texture_from_hal::<Dx12>(texture, &descriptor, wgpu::TextureUses::RESOURCE)
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use gfx::Size;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_MESSAGE, D3D12_MESSAGE_SEVERITY_ERROR, D3D12_RESOURCE_DIMENSION_BUFFER,
        ID3D12InfoQueue,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_P010, DXGI_SAMPLE_DESC};

    use super::*;
    use crate::windows::test_decoder::{HeldQueue, TestDecoder, nv12_desc};

    /// Held by each test: an adapter's Direct3D 12 device is one in the
    /// process, whoever makes another, and what is said against it is of
    /// them all.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    fn one_at_a_time() -> MutexGuard<'static, ()> {
        ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A device on the adapter every machine has, WARP, and with its GPU if
    /// it has any.
    fn devices(features: wgpu::Features) -> Vec<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let device = |force_fallback_adapter| {
            let options = wgpu::RequestAdapterOptions {
                force_fallback_adapter,
                ..Default::default()
            };
            let adapter = pollster::block_on(instance.request_adapter(&options)).ok()?;
            // Without a GPU, WARP is what there is either way.
            let is_warp = adapter.get_info().device_type == wgpu::DeviceType::Cpu;
            if is_warp != force_fallback_adapter {
                return None;
            }
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                required_features: features,
                ..Default::default()
            }))
            .ok()
        };
        let warp = device(true).expect("WARP");
        std::iter::once(warp).chain(device(false)).collect()
    }

    /// The samples of planes of `size`, unlike their neighbors', each of `y`
    /// a byte and each of `uv` two.
    fn samples(size: Size, salt: usize) -> (Vec<u8>, Vec<u8>) {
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
    fn draw_plane(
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
    fn read(device: &wgpu::Device, buffer: &wgpu::Buffer, row: usize) -> Vec<u8> {
        buffer.map_async(wgpu::MapMode::Read, .., Result::unwrap);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = buffer.get_mapped_range(..).unwrap();
        bytes
            .chunks(256)
            .flat_map(|bytes| &bytes[..row])
            .copied()
            .collect()
    }

    /// What Direct3D 12's debug layer says was done wrong on `device`:
    /// nothing if it isn't there to say.
    fn complaints(device: &wgpu::Device) -> Vec<String> {
        let device = d3d12_device(device).unwrap();
        let Ok(said) = device.cast::<ID3D12InfoQueue>() else {
            return Vec::new();
        };
        // SAFETY: each message is read into a buffer as long as it said the
        // message is, aligned for what it starts with, and its text while
        // the buffer is there.
        let messages = unsafe {
            (0..said.GetNumStoredMessages()).map(|at| {
                let mut bytes = 0;
                said.GetMessage(at, None, &mut bytes).unwrap();
                let mut buffer = vec![0_u64; bytes.div_ceil(8)];
                let message = buffer.as_mut_ptr().cast::<D3D12_MESSAGE>();
                said.GetMessage(at, Some(message), &mut bytes).unwrap();
                let message = &*message;
                let text = std::slice::from_raw_parts(
                    message.pDescription,
                    message.DescriptionByteLength.saturating_sub(1),
                );
                (message.Severity, String::from_utf8_lossy(text).into_owned())
            })
        };
        messages
            .filter(|(severity, _)| severity.0 <= D3D12_MESSAGE_SEVERITY_ERROR.0)
            .map(|(_, text)| text)
            .collect()
    }

    /// Both planes are sampled as they were written, each time the decoder
    /// writes others over them, whoever else still holds the texture; and
    /// Direct3D 12 has nothing against how.
    #[test]
    fn a_decoders_planes_are_sampled_where_it_wrote_them() {
        let _alone = one_at_a_time();
        for gpu in devices(wgpu::Features::TEXTURE_FORMAT_NV12) {
            let mut decoder = TestDecoder::new(&gpu.0).unwrap();
            let size = Size::new(34, 18);
            let resource = decoder.texture(size).unwrap();
            let kept = nv12_texture(&gpu.0, &resource).unwrap();
            assert_eq!((kept.width(), kept.height()), (34, 18));
            for salt in 0..3 {
                let (y, uv) = samples(size, salt);
                decoder.write(&resource, &y, &uv).unwrap();
                for texture in [&kept, &nv12_texture(&gpu.0, &resource).unwrap()] {
                    let plane =
                        |aspect, format, size| draw_plane(&gpu, texture, aspect, format, size);
                    let drawn_y = plane(
                        wgpu::TextureAspect::Plane0,
                        wgpu::TextureFormat::R8Unorm,
                        size,
                    );
                    let drawn_uv = plane(
                        wgpu::TextureAspect::Plane1,
                        wgpu::TextureFormat::Rg8Unorm,
                        Size::new(17, 9),
                    );
                    assert!(read(&gpu.0, &drawn_y, 34) == y, "Y, {salt}");
                    assert!(read(&gpu.0, &drawn_uv, 34) == uv, "U and V, {salt}");
                }
            }
            assert_eq!(complaints(&gpu.0), [""; 0]);
        }
    }

    /// What is submitted while the queue is held isn't done till it is let
    /// go.
    #[test]
    fn a_held_queue_does_nothing_till_let_go() {
        let _alone = one_at_a_time();
        for gpu in devices(wgpu::Features::TEXTURE_FORMAT_NV12) {
            let mut decoder = TestDecoder::new(&gpu.0).unwrap();
            let size = Size::new(4, 4);
            let resource = decoder.texture(size).unwrap();
            let (y, uv) = samples(size, 0);
            decoder.write(&resource, &y, &uv).unwrap();
            let texture = nv12_texture(&gpu.0, &resource).unwrap();
            let held = HeldQueue::new(&gpu.1).unwrap();
            let (aspect, format) = (wgpu::TextureAspect::Plane0, wgpu::TextureFormat::R8Unorm);
            let drawn = draw_plane(&gpu, &texture, aspect, format, size);
            // The decoder's own queue goes on: what it writes meanwhile is
            // what is drawn.
            let (y, uv) = samples(size, 1);
            decoder.write(&resource, &y, &uv).unwrap();
            drop(held);
            assert_eq!(read(&gpu.0, &drawn, 4), y);
        }
    }

    /// Only a texture that is one picture of NV12 is one to sample.
    #[test]
    fn a_texture_is_one_picture_or_none() {
        let one = nv12_desc(Size::new(1920, 1088));
        let size = wgpu::Extent3d {
            width: 1920,
            height: 1088,
            depth_or_array_layers: 1,
        };
        assert_eq!(picture_size(&one), Some(size));
        for other in [
            D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                ..one
            },
            D3D12_RESOURCE_DESC {
                Format: DXGI_FORMAT_P010,
                ..one
            },
            D3D12_RESOURCE_DESC {
                DepthOrArraySize: 2,
                ..one
            },
            D3D12_RESOURCE_DESC {
                MipLevels: 2,
                ..one
            },
            D3D12_RESOURCE_DESC {
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 4,
                    Quality: 0,
                },
                ..one
            },
            // As a decoder may make those that only it reads.
            D3D12_RESOURCE_DESC {
                Flags: D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE,
                ..one
            },
            D3D12_RESOURCE_DESC {
                Width: 1 << 32,
                ..one
            },
        ] {
            assert_eq!(picture_size(&other), None, "{other:?}");
        }
    }

    /// Nor is one of another device, or what isn't a picture, one of this
    /// device's.
    #[test]
    fn what_isnt_a_picture_of_the_device_is_refused() {
        let _alone = one_at_a_time();
        let gpus = devices(wgpu::Features::TEXTURE_FORMAT_NV12);
        let (device, _) = &gpus[0];
        let decoder = TestDecoder::new(device).unwrap();
        let picture = decoder.texture(Size::new(16, 16)).unwrap();
        assert!(nv12_texture(device, &picture).is_ok());
        let two = D3D12_RESOURCE_DESC {
            DepthOrArraySize: 2,
            ..nv12_desc(Size::new(16, 16))
        };
        let why = nv12_texture(device, &decoder.made_as(&two).unwrap()).unwrap_err();
        assert!(why.starts_with("not a picture of NV12"), "{why}");
        let (without, _) = &devices(wgpu::Features::empty())[0];
        let why = nv12_texture(without, &picture).unwrap_err();
        assert_eq!(why, "a device that samples no NV12");
        // The GPU's, where there is one.
        for (another, _) in &gpus[1..] {
            let why = nv12_texture(another, &picture).unwrap_err();
            assert_eq!(why, "a texture of another device");
        }
    }
}
