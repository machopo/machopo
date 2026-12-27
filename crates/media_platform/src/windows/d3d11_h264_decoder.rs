//! The decoder of H.264 on the GPU.
//!
//! A driver that has too much to decode at once, or whose textures go while it still does,
//! may leave the GPU decoding nothing for any program until the computer is started again.
//! So a decoder here is given the next picture only when the last one is done, and has
//! nothing left to do when it goes.

use std::sync::Arc;

use windows::Win32::Graphics::Direct3D12::ID3D12Device;
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVLowLatencyMode, IMFDXGIDeviceManager, IMFMediaType, IMFTransform,
    MFT_MESSAGE_SET_D3D_MANAGER, MFVideoFormat_NV12,
};
use windows::core::{GUID, Interface};

use super::d3d11::{Copier, D3d11Device, GpuError, UnfinishedPicture, failed};
use super::h264_decoder::{Shape, input_type};
use super::library::library;
use super::transform::{Output, Transform};

/// How many pictures it may have left inside, at the very most: a stream makes others of 16.
const MOST_LEFT: usize = 64;

/// Pictures in the decoder's own textures.
struct Textures;

impl Output for Textures {
    type Shape = Shape;
    type Room = ();

    const SUBTYPE: GUID = MFVideoFormat_NV12;

    fn shape(&self, kind: &IMFMediaType) -> Option<Shape> {
        Shape::of(kind)
    }

    /// It is asked before each picture: it may only know with the first that it can't have
    /// the GPU decode them.
    fn room(&self, _: Option<u32>) -> Option<()> {
        Some(())
    }
}

/// Decodes a video of H.264, 8 bits of 4:2:0, on the GPU. (Chromium's
/// `media::D3D11VideoDecoder`, which has the driver do it by itself.)
///
/// All its pictures are to be as large as it is made for, and of the same set of parameters.
/// For others there is to be another, made once this one has given all that it has left.
pub struct D3d11H264Decoder {
    transform: Transform<Textures>,
    copier: Copier,
    /// It has nothing left inside.
    is_empty: bool,
    /// What the decoder has the device by.
    _manager: IMFDXGIDeviceManager,
}

/// Has `decoder` be one on the device of `manager`, that holds back no picture that needn't
/// wait for another.
fn set_up(decoder: &IMFTransform, manager: &IMFDXGIDeviceManager) -> windows::core::Result<()> {
    // SAFETY: it only sets a value, of an attribute that is the decoder's for that. The
    // message's number is where a manager is, of which the decoder has a reference of its own
    // by the time that the call is back.
    unsafe {
        let attributes = decoder.GetAttributes()?;
        attributes.SetUINT32(&CODECAPI_AVLowLatencyMode, 1)?;
        let manager = manager.as_raw().expose_provenance();
        decoder.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager)
    }
}

impl D3d11H264Decoder {
    /// One on `device` for pictures of `size`, across and down, that has decoded nothing.
    /// They are drawn with `drawn_with`, which is to be on the same GPU, and none is decoded
    /// to a texture of more than `most_pixels`.
    pub fn new(
        device: &Arc<D3d11Device>,
        drawn_with: &ID3D12Device,
        (width, height): (u32, u32),
        most_pixels: u32,
    ) -> Result<Self, GpuError> {
        let copier = Copier::new(Arc::clone(device), drawn_with, most_pixels)?;
        let decoder = library().and_then(|library| library.h264_decoder());
        let decoder = decoder.ok_or("no decoder of H.264")?;
        let manager = device.manager()?;
        set_up(&decoder, &manager).map_err(failed("a decoder that takes no device"))?;
        let input = input_type(width, height).ok_or("no type of media")?;
        let transform = Transform::open(decoder, &input, Textures);
        Ok(Self {
            transform: transform.ok_or("a decoder that takes no such pictures")?,
            copier,
            is_empty: true,
            _manager: manager,
        })
    }

    /// Takes the next packet: a picture, whose units have the marks of annex B before them.
    /// `time` comes back with it, and is any number. It waits for the GPU to be done with
    /// those before.
    ///
    /// It takes none while it has pictures to give: [`receive`](Self::receive) is to give
    /// none first.
    pub fn send(&mut self, packet: &[u8], time: i64) -> Result<(), GpuError> {
        self.copier.wait_till(0)?;
        self.is_empty = false;
        if packet.is_empty() || !self.transform.send(packet, Some(time)) {
            return Err("a packet that the decoder doesn't take".into());
        }
        Ok(())
    }

    /// The next picture, in the order that they are shown in. None if it takes another
    /// packet to give one.
    pub fn receive(&mut self) -> Result<Option<UnfinishedPicture>, GpuError> {
        let made = self.transform.receive_its_own();
        let Some(sample) = made.ok_or("it decodes no more, or not on the GPU")? else {
            return Ok(None);
        };
        let picture = self.copier.copy(sample, self.transform.shape)?;
        // As one after the other comes out, none waits for a texture that another has.
        self.copier.wait_till(usize::from(!self.is_empty))?;
        Ok(Some(picture))
    }

    /// There are no more packets: [`receive`](Self::receive) gives the pictures that it has
    /// left.
    pub fn finish(&mut self) -> Result<(), GpuError> {
        self.copier.wait_till(0)?;
        if !std::mem::replace(&mut self.is_empty, true) {
            let finished = self.transform.finish();
            finished.ok_or("a decoder that doesn't come to an end")?;
        }
        Ok(())
    }

    /// Has the GPU done with all that it was given.
    fn settle(&mut self) -> Result<(), GpuError> {
        self.finish()?;
        for _ in 0..MOST_LEFT {
            if self.receive()?.is_none() {
                break;
            }
        }
        Ok(())
    }
}

impl Drop for D3d11H264Decoder {
    fn drop(&mut self) {
        // Its textures go with it. If something is wrong, what it has given is still waited
        // for, unless the device is lost: then the GPU is at nothing of its any more.
        let _ = self.settle();
        let _ = self.copier.wait_till(0);
        self.transform.flush();
    }
}
