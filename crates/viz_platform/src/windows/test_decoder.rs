//! What stands in for a video decoder on Direct3D 12 in tests, those of the
//! crates above too, which have no `unsafe`: a machine may have no decoder,
//! and wgpu writes into no texture of NV12.

use std::mem::ManuallyDrop;

use gfx::Size;
use wgpu::hal::api::Dx12;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE_COPY, D3D12_COMMAND_QUEUE_DESC, D3D12_FENCE_FLAG_NONE,
    D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE, D3D12_HEAP_TYPE_DEFAULT,
    D3D12_HEAP_TYPE_UPLOAD, D3D12_PLACED_SUBRESOURCE_FOOTPRINT, D3D12_RANGE, D3D12_RESOURCE_DESC,
    D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
    D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_STATES,
    D3D12_TEXTURE_COPY_LOCATION, D3D12_TEXTURE_COPY_LOCATION_0,
    D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
    D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ID3D12CommandAllocator, ID3D12CommandList, ID3D12CommandQueue,
    ID3D12Device, ID3D12Device5, ID3D12Fence, ID3D12GraphicsCommandList, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::core::Interface as _;

use super::nv12::d3d12_device;

/// What a texture of NV12 of `size` is made as.
pub(super) fn nv12_desc(size: Size) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(size.width),
        Height: size.height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        ..Default::default()
    }
}

/// Writes pictures into textures of NV12 on a device of wgpu's as a decoder
/// does: by a queue of its own, which it waits for, and which leaves them in
/// `D3D12_RESOURCE_STATE_COMMON`.
pub struct TestDecoder {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    /// What `fence` is at once all it was told to write is written.
    written: u64,
}

impl TestDecoder {
    pub fn new(device: &wgpu::Device) -> Result<Self, String> {
        let device = d3d12_device(device)?;
        let queue = D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_COPY,
            ..Default::default()
        };
        // SAFETY: made of the one device, with a description that is there
        // for the call. A list is made being recorded: closed, as each
        // picture records it anew.
        let made = unsafe {
            (|| {
                let queue = device.CreateCommandQueue(&queue)?;
                let allocator: ID3D12CommandAllocator =
                    device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)?;
                let list: ID3D12GraphicsCommandList =
                    device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None)?;
                list.Close()?;
                let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
                Ok::<_, windows::core::Error>((queue, allocator, list, fence))
            })()
        };
        let (queue, allocator, list, fence) = made.map_err(|err| err.to_string())?;
        Ok(Self {
            device,
            queue,
            allocator,
            list,
            fence,
            written: 0,
        })
    }

    /// A texture for pictures of `size`, whose sides are even: none is in it
    /// yet.
    pub fn texture(&self, size: Size) -> Result<ID3D12Resource, String> {
        self.made_as(&nv12_desc(size))
    }

    pub(super) fn made_as(&self, desc: &D3D12_RESOURCE_DESC) -> Result<ID3D12Resource, String> {
        self.resource(D3D12_HEAP_TYPE_DEFAULT, desc, D3D12_RESOURCE_STATE_COMMON)
    }

    fn resource(
        &self,
        heap: D3D12_HEAP_TYPE,
        desc: &D3D12_RESOURCE_DESC,
        state: D3D12_RESOURCE_STATES,
    ) -> Result<ID3D12Resource, String> {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: heap,
            ..Default::default()
        };
        let mut made = None;
        // SAFETY: both descriptions are there for the call, and `made` is a
        // place for the interface it is asked for.
        unsafe {
            self.device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                desc,
                state,
                None,
                &mut made,
            )
        }
        .map_err(|err| format!("CreateCommittedResource: {err}"))?;
        made.ok_or_else(|| "CreateCommittedResource made none".to_owned())
    }

    /// Writes a picture over what is in `texture`, one of
    /// [`Self::texture`]'s: `y`, a byte a pixel, and `uv`, one of U and one
    /// of V for each four. It is written when this returns.
    pub fn write(&mut self, texture: &ID3D12Resource, y: &[u8], uv: &[u8]) -> Result<(), String> {
        // SAFETY: reads what the texture was made as.
        let desc = unsafe { texture.GetDesc() };
        // A row of either plane is as many bytes as there are pixels.
        let row = usize::try_from(desc.Width).map_err(|err| err.to_string())?;
        let rows = usize::try_from(desc.Height).map_err(|err| err.to_string())?;
        let is_plane = |samples: &[u8], rows: usize| Some(samples.len()) == row.checked_mul(rows);
        if desc.Format != DXGI_FORMAT_NV12 || !is_plane(y, rows) || !is_plane(uv, rows / 2) {
            return Err("not the planes of the texture".to_owned());
        }
        let mut placed = [D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); 2];
        let mut bytes = 0;
        // SAFETY: `placed` has room for the two planes a texture of NV12
        // has, and `bytes` for a number.
        unsafe {
            self.device.GetCopyableFootprints(
                &desc,
                0,
                2,
                0,
                Some(placed.as_mut_ptr()),
                None,
                None,
                Some(&mut bytes),
            );
        }
        let upload = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let upload = self.resource(
            D3D12_HEAP_TYPE_UPLOAD,
            &upload,
            D3D12_RESOURCE_STATE_GENERIC_READ,
        )?;
        let len = usize::try_from(bytes).map_err(|err| err.to_string())?;
        let mut mapped = std::ptr::null_mut();
        // SAFETY: a buffer the CPU writes: `mapped` is where its bytes are,
        // of which none is read.
        unsafe { upload.Map(0, Some(&D3D12_RANGE::default()), Some(&mut mapped)) }
            .map_err(|err| format!("Map: {err}"))?;
        // SAFETY: the buffer's `len` bytes, zeroed as it was made, which
        // nothing else reads or writes till it is unmapped.
        let mapped = unsafe { std::slice::from_raw_parts_mut(mapped.cast::<u8>(), len) };
        for (placed, samples) in placed.iter().zip([y, uv]) {
            let start = usize::try_from(placed.Offset).unwrap_or(len);
            let pitch = usize::try_from(placed.Footprint.RowPitch).unwrap_or(len);
            let plane = mapped.get_mut(start..).unwrap_or_default();
            for (to, from) in plane
                .chunks_mut(pitch.max(1))
                .zip(samples.chunks(row.max(1)))
            {
                if let Some(to) = to.get_mut(..from.len()) {
                    to.copy_from_slice(from);
                }
            }
        }
        // SAFETY: nothing uses its bytes any more.
        unsafe { upload.Unmap(0, None) };
        self.copy(&upload, &placed, texture)
            .map_err(|err| format!("copying a picture: {err}"))
    }

    /// Copies the planes, `placed` in `upload`, into `texture`, and waits
    /// for it.
    fn copy(
        &mut self,
        upload: &ID3D12Resource,
        placed: &[D3D12_PLACED_SUBRESOURCE_FOOTPRINT; 2],
        texture: &ID3D12Resource,
    ) -> windows::core::Result<()> {
        // SAFETY: the last picture was waited for, so nothing the GPU has to
        // do is of the allocator's any more.
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
        }
        for (plane, &placed) in (0..).zip(placed) {
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(upload.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: placed,
                },
            };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(texture.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: plane,
                },
            };
            // SAFETY: both are there for the call, each of the kind its type
            // says, and the resources till the copy is waited for, below:
            // the caller's. A copy queue takes a texture from
            // `D3D12_RESOURCE_STATE_COMMON` and leaves it there.
            unsafe { self.list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
            drop(ManuallyDrop::into_inner(from.pResource));
            drop(ManuallyDrop::into_inner(to.pResource));
        }
        self.written = self.written.saturating_add(1);
        // SAFETY: a list of the queue's kind, closed; with no event, the
        // last call returns once the fence is there.
        unsafe {
            self.list.Close()?;
            let list = self.list.cast::<ID3D12CommandList>()?;
            self.queue.ExecuteCommandLists(&[Some(list)]);
            self.queue.Signal(&self.fence, self.written)?;
            self.fence
                .SetEventOnCompletion(self.written, HANDLE::default())
        }
    }
}

/// Has `device` removed, as Windows does when its driver fails
/// ([`is_device_removed`](super::is_device_removed)): only in this process.
pub fn remove_device(device: &wgpu::Device) -> Result<(), String> {
    let device = d3d12_device(device)?
        .cast::<ID3D12Device5>()
        .map_err(|err| err.to_string())?;
    // SAFETY: it may be called at any time, on any thread: what is made of the
    // device stays there, and fails.
    unsafe { device.RemoveDevice() };
    Ok(())
}

/// Holds a queue of wgpu's: nothing submitted to it from now on is done till
/// this is dropped.
pub struct HeldQueue(ID3D12Fence);

impl HeldQueue {
    pub fn new(queue: &wgpu::Queue) -> Result<Self, String> {
        // SAFETY: nothing is destroyed through it.
        let queue = unsafe { queue.as_hal::<Dx12>() }.ok_or("not a Direct3D 12 queue")?;
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: `device` is a place for the interface it is asked for. A
        // queue may be told to wait, and to signal, on any thread; the fence
        // is there till it has done both (`drop`).
        unsafe {
            (|| {
                queue.as_raw().GetDevice(&mut device)?;
                let device = device.ok_or_else(windows::core::Error::empty)?;
                let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
                queue.as_raw().Wait(&fence, 1)?;
                queue.as_raw().Signal(&fence, 2)?;
                Ok(Self(fence))
            })()
        }
        .map_err(|err: windows::core::Error| err.to_string())
    }
}

impl Drop for HeldQueue {
    fn drop(&mut self) {
        // SAFETY: signaled from here, for the queue to go on; with no event,
        // the wait returns once it has.
        let went_on = unsafe {
            self.0
                .Signal(1)
                .and_then(|()| self.0.SetEventOnCompletion(2, HANDLE::default()))
        };
        if let Err(err) = went_on {
            tracing::warn!(%err, "viz_platform: letting a queue go on");
        }
    }
}
