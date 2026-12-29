//! All on the CPU's own device, which any Windows has: it decodes no video, and no driver of a
//! GPU's has a part in it.

use std::mem::ManuallyDrop;
use std::time::Duration;

use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D11::D3D11_SUBRESOURCE_DATA;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE_COPY, D3D12_COMMAND_QUEUE_DESC, D3D12_FENCE_FLAG_NONE,
    D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_READBACK,
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_TEXTURE_COPY_LOCATION, D3D12_TEXTURE_COPY_LOCATION_0,
    D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
    D3D12_TEXTURE_LAYOUT_ROW_MAJOR, D3D12CreateDevice, ID3D12CommandAllocator, ID3D12CommandList,
    ID3D12CommandQueue, ID3D12Fence, ID3D12GraphicsCommandList,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1};
use windows::Win32::Media::MediaFoundation::MFCreateDXGISurfaceBuffer;

use super::*;
use crate::D3d11H264Decoder;
use crate::windows::h264_decoder::tests::packets;

const SIZE: (u32, u32) = (64, 48);
const SHAPE: Shape = Shape {
    width: 64,
    height: 48,
};

fn factory() -> IDXGIFactory4 {
    // SAFETY: it makes what it is asked for.
    unsafe { CreateDXGIFactory1() }.unwrap()
}

/// A device on `adapter`, if it has any.
fn on(adapter: &IDXGIAdapter1) -> Option<ID3D12Device> {
    let mut device = None;
    // SAFETY: `device` is a place for the interface that is asked for.
    unsafe { D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0, &mut device) }.ok()?;
    device
}

/// The CPU's.
fn warp() -> ID3D12Device {
    // SAFETY: it gives what it is asked for.
    on(&unsafe { factory().EnumWarpAdapter() }.unwrap()).unwrap()
}

/// One of Direct3D 11 beside it, that needn't decode.
fn beside(drawn_with: &ID3D12Device) -> Arc<D3d11Device> {
    Arc::new(D3d11Device::with(drawn_with, D3D11_CREATE_DEVICE_FLAG(0)).unwrap())
}

fn copier(drawn_with: &ID3D12Device) -> Copier {
    Copier::new(beside(drawn_with), drawn_with, 1 << 20).unwrap()
}

/// A picture whose every byte tells where it is, and of which picture: rows of Y, and then
/// those of U and V.
fn bytes((width, height): (u32, u32), seed: u32) -> Vec<u8> {
    let len = width * height * 3 / 2;
    (0..len)
        .map(|at| (at * 7 + at / 251 + seed) as u8)
        .collect()
}

/// A texture with a layer for each of `layers`, pixels of `size`.
fn texture(
    device: &D3d11Device,
    size: (u32, u32),
    format: DXGI_FORMAT,
    layers: &[Vec<u8>],
) -> ID3D11Texture2D {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: size.0,
        Height: size.1,
        MipLevels: 1,
        ArraySize: layers.len() as u32,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        ..Default::default()
    };
    let pitch = if format == DXGI_FORMAT_NV12 { 1 } else { 4 } * size.0;
    let layers: Vec<_> = layers
        .iter()
        .map(|bytes| {
            assert!(bytes.len() as u32 >= pitch * size.1);
            D3D11_SUBRESOURCE_DATA {
                pSysMem: bytes.as_ptr().cast(),
                SysMemPitch: pitch,
                SysMemSlicePitch: 0,
            }
        })
        .collect();
    let mut texture = None;
    // SAFETY: there is data for each layer, as long as it is read, and `texture` is a place
    // for what is made.
    unsafe {
        let made = &mut texture;
        device
            .device
            .CreateTexture2D(&desc, Some(layers.as_ptr()), Some(made))
            .unwrap();
    }
    texture.unwrap()
}

/// What a decoder gives for the packet of `time`: a layer of `texture`.
fn sample(texture: &ID3D11Texture2D, layer: u32, time: i64) -> IMFSample {
    let (sample, _) = library().unwrap().sample(16).unwrap();
    // SAFETY: all are there, and the sample has references of its own.
    unsafe {
        let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, layer, false);
        sample.RemoveAllBuffers().unwrap();
        sample.AddBuffer(&buffer.unwrap()).unwrap();
        sample.SetSampleTime(time).unwrap();
    }
    sample
}

/// What Direct3D 12 has in `texture`, of `size`: rows of Y, and then those of U and V.
fn read(texture: &ID3D12Resource, size: (u32, u32)) -> Vec<u8> {
    let mut device = None;
    // SAFETY: all that is made is made of the one device, and is there till the GPU is done
    // with it. The places are where that device says that they are.
    unsafe {
        texture.GetDevice::<ID3D12Device>(&mut device).unwrap();
        let device = device.unwrap();
        let desc = texture.GetDesc();
        assert_eq!((desc.Width, desc.Height), (size.0.into(), size.1));
        let mut places = [D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); 2];
        let mut len = 0;
        let start = Some(places.as_mut_ptr());
        device.GetCopyableFootprints(&desc, 0, 2, 0, start, None, None, Some(&mut len));
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_READBACK,
            ..Default::default()
        };
        let buffer = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: len,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: desc.SampleDesc,
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let (none, state) = (D3D12_HEAP_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
        let mut back = None::<ID3D12Resource>;
        device
            .CreateCommittedResource(&heap, none, &buffer, state, None, &mut back)
            .unwrap();
        let back = back.unwrap();
        let kind = D3D12_COMMAND_LIST_TYPE_COPY;
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: kind,
                ..Default::default()
            })
            .unwrap();
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).unwrap();
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, kind, &allocator, None).unwrap();
        for (plane, place) in places.iter().enumerate() {
            let mut from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(texture.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: plane as u32,
                },
            };
            let mut to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(back.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: *place,
                },
            };
            list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            ManuallyDrop::drop(&mut from.pResource);
            ManuallyDrop::drop(&mut to.pResource);
        }
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().unwrap())]);
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        queue.Signal(&fence, 1).unwrap();
        fence.SetEventOnCompletion(1, HANDLE::default()).unwrap();
        let mut start = null_mut();
        back.Map(0, None, Some(&mut start)).unwrap();
        let all = std::slice::from_raw_parts(start.cast::<u8>(), len as usize);
        let mut bytes = Vec::new();
        for (place, rows) in places.iter().zip([size.1, size.1 / 2]) {
            let rows = (0..rows).map(|row| row * place.Footprint.RowPitch);
            for row in rows.map(|row| (place.Offset + u64::from(row)) as usize) {
                bytes.extend(&all[row..row + size.0 as usize]);
            }
        }
        back.Unmap(0, None);
        bytes
    }
}

/// WebGL is drawn by it as well, on a thread of its own, and has more of the better level.
#[test]
fn it_is_for_others_to_draw_by_too() {
    let device = beside(&warp());
    // SAFETY: they only say what it is.
    let (level, is_protected) = unsafe {
        let level = device.device().GetFeatureLevel();
        (level, device.lock.GetMultithreadProtected())
    };
    assert_eq!(level, D3D_FEATURE_LEVEL_11_1);
    assert!(is_protected.as_bool());
}

/// Whichever layer of a decoder's texture it is in, and each with its own time.
#[test]
fn a_picture_is_there_for_the_other_device() {
    let drawn_with = warp();
    let mut copier = copier(&drawn_with);
    let layers = [bytes(SIZE, 0), bytes(SIZE, 101)];
    let from = texture(&copier.device, SIZE, DXGI_FORMAT_NV12, &layers);
    for (layer, time) in [(1, 7), (0, 5)] {
        let picture = copier.copy(sample(&from, layer, time), SHAPE).unwrap();
        assert_eq!(picture.time(), time);
        assert_eq!((picture.width(), picture.height()), SIZE);
        let picture = picture.wait().unwrap();
        assert!(read(picture.texture(), SIZE) == layers[layer as usize]);
    }
    assert!(!copier.device.is_lost());
}

/// They outlive the decoder, and no other is written over one that is still there. The
/// texture of one that isn't is the next one's.
#[test]
fn a_picture_that_is_kept_stays_as_it_is() {
    let drawn_with = warp();
    let mut copier = copier(&drawn_with);
    let device = Arc::clone(&copier.device);
    let mut picture = |seed| {
        let from = texture(&device, SIZE, DXGI_FORMAT_NV12, &[bytes(SIZE, seed)]);
        copier.copy(sample(&from, 0, 0), SHAPE).unwrap()
    };
    let first = picture(1).wait().unwrap();
    let second = picture(2).wait().unwrap();
    let its = second.texture().clone();
    assert_ne!(first.texture(), &its);
    drop(second);
    let third = picture(3).wait().unwrap();
    assert_eq!(third.texture(), &its);
    // One that nobody waits for goes as it is, and leaves its texture too.
    let unfinished = picture(4);
    let its = unfinished.picture.texture().clone();
    drop(unfinished);
    let fifth = picture(5).wait().unwrap();
    assert_eq!(fifth.texture(), &its);
    drop(copier);
    for (picture, seed) in [(&first, 1), (&third, 3), (&fifth, 5)] {
        assert!(read(picture.texture(), SIZE) == bytes(SIZE, seed), "{seed}");
    }
}

/// A decoder's textures may be larger than its pictures, and are of another size as those are.
#[test]
fn textures_are_as_large_as_the_decoders() {
    let drawn_with = warp();
    let mut copier = copier(&drawn_with);
    let free = Arc::clone(&copier.free);
    let count = || free.0.lock().unwrap().len();
    for (size, left) in [((64, 48), 1), ((64, 64), 1), ((80, 64), 1)] {
        let from = texture(&copier.device, size, DXGI_FORMAT_NV12, &[bytes(size, 9)]);
        let picture = copier.copy(sample(&from, 0, 0), SHAPE).unwrap();
        assert_eq!((picture.width(), picture.height()), SIZE);
        let picture = picture.wait().unwrap();
        assert!(read(picture.texture(), size) == bytes(size, 9));
        // Those of before aren't kept for nothing.
        assert_eq!(count(), 0);
        drop(picture);
        assert_eq!(count(), left);
    }
}

#[test]
fn what_no_picture_is_to_be_in_is_an_error() {
    let drawn_with = warp();
    let mut copier = copier(&drawn_with);
    let nv12 = texture(&copier.device, SIZE, DXGI_FORMAT_NV12, &[bytes(SIZE, 0)]);
    let colors = DXGI_FORMAT_B8G8R8A8_UNORM;
    let colors = texture(&copier.device, SIZE, colors, &[vec![0; 64 * 48 * 4]]);
    let expected = Some(GpuError::from("a texture that no picture is to be in"));
    let shape = |width, height| Shape { width, height };
    for (from, layer, shape) in [
        (&colors, 0, SHAPE),
        (&nv12, 1, SHAPE),
        (&nv12, 0, shape(80, 48)),
        (&nv12, 0, shape(64, 64)),
    ] {
        assert_eq!(copier.copy_layer(from, layer, shape).err(), expected);
    }
    copier.most_pixels = 64 * 48 - 1;
    assert_eq!(copier.copy_layer(&nv12, 0, SHAPE).err(), expected);
    copier.most_pixels += 1;
    assert!(copier.copy_layer(&nv12, 0, SHAPE).is_ok());
    // One in memory, as a decoder gives that has the CPU do it.
    let (in_memory, _) = library().unwrap().sample(16).unwrap();
    // SAFETY: it only sets a value.
    unsafe { in_memory.SetSampleTime(0) }.unwrap();
    let error = copier.copy(in_memory, SHAPE).err().unwrap();
    assert!(
        error
            .to_string()
            .starts_with("a picture that isn't in a texture (0x")
    );
}

/// Of all but the last so many, whose samples the decoder doesn't have back before.
#[test]
fn the_oldest_copies_are_waited_for() {
    let drawn_with = warp();
    let mut copier = copier(&drawn_with);
    let from = texture(&copier.device, SIZE, DXGI_FORMAT_NV12, &[bytes(SIZE, 0)]);
    let _pictures: Vec<_> = (0..3)
        .map(|time| copier.copy(sample(&from, 0, time), SHAPE).unwrap())
        .collect();
    for (most, left) in [(5, &[1, 2, 3][..]), (1, &[3]), (0, &[])] {
        copier.wait_till(most).unwrap();
        let copying = copier.copying.iter().map(|(value, _)| *value);
        assert_eq!(copying.collect::<Vec<_>>(), left);
    }
}

#[test]
fn the_gpu_is_waited_for() {
    let drawn_with = warp();
    let copier = copier(&drawn_with);
    let (device, fence) = (&copier.device, &copier.fence);
    std::thread::scope(|scope| {
        let waits = scope.spawn(|| device.wait_for(fence, 2));
        // Longer than it goes without a look at the device, which is there.
        std::thread::sleep(Duration::from_millis(u64::from(PATIENCE) + 100));
        // SAFETY: the context is used by one at a time, as `Copier` does.
        let signal = |value| unsafe {
            device.lock.Enter();
            device.context.Signal(fence, value).unwrap();
            device.context.Flush();
            device.lock.Leave();
        };
        signal(1);
        std::thread::sleep(Duration::from_millis(20));
        assert!(!waits.is_finished(), "it isn't there yet");
        signal(2);
        assert_eq!(waits.join().unwrap(), Ok(()));
    });
    assert_eq!(device.wait_for(fence, 2), Ok(()));
}

/// What is decoded on one can't be drawn by another, if there is any here.
#[test]
fn it_is_for_one_gpu() {
    let device = beside(&warp());
    let adapters = (0..).map_while(|index| {
        // SAFETY: past the last one it is an error.
        unsafe { factory().EnumAdapters1(index) }.ok()
    });
    for other in adapters.filter_map(|adapter| on(&adapter)) {
        // SAFETY: it only says which.
        if unsafe { other.GetAdapterLuid() } != device.adapter {
            let made = Copier::new(Arc::clone(&device), &other, 1 << 20);
            let expected = GpuError::from("pictures are drawn by another GPU");
            assert_eq!(made.err(), Some(expected));
        }
    }
}

/// Whether it says so at once, or with the first picture: it doesn't have the CPU decode
/// instead, and leaves nothing behind that waits.
#[test]
fn a_device_that_decodes_no_video_is_an_error() {
    let drawn_with = warp();
    let device = beside(&drawn_with);
    let decode = || -> Result<usize, GpuError> {
        let mut decoder = D3d11H264Decoder::new(&device, &drawn_with, (640, 368), 1 << 20)?;
        let mut pictures = 0;
        for (packet, time) in packets().iter().zip(0..) {
            decoder.send(packet, time)?;
            while decoder.receive()?.is_some() {
                pictures += 1;
            }
        }
        Ok(pictures)
    };
    let error = decode().expect_err("nothing decodes it");
    println!("{error}");
    assert!(!device.is_lost());
}
