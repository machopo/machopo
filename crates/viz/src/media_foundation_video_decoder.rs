//! Decodes the renderers' videos of H.264 on the GPU through Media Foundation, on a
//! Direct3D 11 device of its own: each picture is a texture that Viz's device has, too,
//! which it draws as it is. What a page wrote is taken apart by the system; here only
//! what is needed to ask for that is read of it ([`crate::h264_pictures`]). (Chromium's
//! `media::D3D11VideoDecoder`, which takes it apart by itself.)

use std::sync::Arc;

use gfx::{Rect, Size};
use media_platform::{D3d11Device, D3d11H264Decoder, UnfinishedPicture as SystemsPicture};
use protocol::viz::MAX_VIDEO_PIXELS;
use viz_platform::windows::{d3d12_device, nv12_texture};

use crate::decoded_pictures::{DecodedPicture, DecodedPlanes, DecodingDevice};
use crate::h264_pictures::{self, Numbered, NumbersPictures};
use crate::video_decoders::{CantDecode, PictureDecoder};

/// How many of these there may be at once: more were never tried, and a driver that has
/// too much to decode may take the whole computer's GPU with it. A page seldom has as many;
/// the renderer decodes the others.
pub(crate) const MOST_AT_ONCE: usize = 8;

/// How many pixels a texture may have that a picture is decoded to: a driver may have
/// more than the picture.
const MOST_PIXELS: u32 = MAX_VIDEO_PIXELS.saturating_mul(2);

/// One for a track whose file has `extra_data`, that decodes on `system`, for pictures
/// that are left on `device`.
pub(crate) fn create(
    system: &Arc<D3d11Device>,
    device: DecodingDevice,
    extra_data: &[u8],
) -> Result<Box<dyn PictureDecoder>, CantDecode> {
    let (system, drawn_with) = (Arc::clone(system), d3d12_device(device.device())?);
    let make = move |Size { width, height }| {
        let size = (width, height);
        let made = D3d11H264Decoder::new(&system, &drawn_with, size, MOST_PIXELS);
        made.map_err(CantDecode::from)
    };
    h264_pictures::decoder(extra_data, device, make)
}

impl NumbersPictures for D3d11H264Decoder {
    type Picture = SystemsPicture;

    fn send(&mut self, packet: &[u8], number: i64) -> Result<(), CantDecode> {
        Ok(self.send(packet, number)?)
    }

    fn receive(&mut self) -> Result<Option<SystemsPicture>, CantDecode> {
        Ok(self.receive()?)
    }

    fn finish(&mut self) -> Result<(), CantDecode> {
        Ok(self.finish()?)
    }
}

impl Numbered for SystemsPicture {
    fn number(&self) -> i64 {
        self.time()
    }

    fn size(&self) -> Size {
        Size::new(self.width(), self.height())
    }

    fn wait(self, device: &DecodingDevice, visible: Rect) -> Result<DecodedPicture, CantDecode> {
        // The system's own, which has it once the GPU is done.
        let picture = self.wait()?;
        let texture = nv12_texture(device.device(), picture.texture())?;
        let planes = DecodedPlanes::Together(&texture);
        let picture = device.picture(planes, visible, picture);
        picture.ok_or_else(|| "a picture that Viz doesn't draw".into())
    }
}
