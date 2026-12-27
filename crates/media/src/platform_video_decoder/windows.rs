//! By Media Foundation.

use std::thread::available_parallelism;

use gfx::Size;
use media_base::h264::Sps;
use media_platform::{H264Decoder, VideoFrame};

use super::MOST_PIXELS;
use crate::Error;
use crate::video_planes::PictureInMemory;

/// It gives none of the pictures that are smaller, and doesn't say so.
pub(super) const LEAST_CODED: Size = Size::new(48, 32);

/// What it writes as NV12 is out of place if something is cropped at the left or above. As
/// I420, as here, it isn't; but nothing says so, and it needn't know: what is seen is for
/// whoever draws it.
pub(super) const CROPS: bool = false;

/// It goes on by itself where the pictures are of another size.
pub(super) const TAKES_OTHER_SIZES: bool = true;

pub(super) type Decoder = H264Decoder;

pub(super) fn is_there() -> bool {
    media_platform::has_h264()
}

pub(super) fn takes_fields() -> bool {
    true
}

/// One of pictures of which so much is coded.
pub(super) fn open(coded: Size) -> Result<Decoder, Error> {
    let cpus = available_parallelism().map_or(1, |cpus| cpus.get());
    let threads = threads(coded, cpus.try_into().unwrap_or(u32::MAX));
    H264Decoder::new((coded.width, coded.height), MOST_PIXELS, threads).map_err(of_decoder)
}

/// How many threads decode pictures of `size` where there are so many `cpus`. More gain
/// nothing, and small pictures have nothing to share out.
fn threads(size: Size, cpus: u32) -> u32 {
    let is_large = size.width.saturating_mul(size.height) >= 1280 * 720;
    if is_large { cpus.clamp(1, 3) } else { 1 }
}

/// What `error` says of the file.
fn of_decoder(error: media_platform::Error) -> Error {
    match error {
        media_platform::Error::InvalidData => Error::Malformed,
        media_platform::Error::NotSupported => Error::NotSupported,
    }
}

pub(super) fn send(decoder: &mut Decoder, stream: &[u8], number: i64) -> Result<(), Error> {
    decoder.send(stream, number).map_err(of_decoder)
}

/// The next picture, and its number.
pub(super) fn receive(decoder: &mut Decoder) -> Result<Option<(i64, VideoFrame)>, Error> {
    let frame = decoder.receive().map_err(of_decoder)?;
    Ok(frame.map(|frame| (frame.time(), frame)))
}

pub(super) fn finish(decoder: &mut Decoder) {
    // If it can't, those that it has left don't come.
    let _ = decoder.finish();
}

/// What it was sent is forgotten.
pub(super) fn reset(decoder: &mut Option<Decoder>) {
    if let Some(decoder) = decoder {
        decoder.reset();
    }
}

/// What is seen of `frame`, if that is what `sps` says. All that is coded is there.
pub(super) fn seen(frame: VideoFrame, sps: &Sps) -> Option<PictureInMemory> {
    if Size::new(frame.width(), frame.height()) != sps.coded_size {
        return None;
    }
    PictureInMemory::of_platform(frame, sps.visible_rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_pictures_are_decoded_by_one_thread() {
        for (size, expected) in [
            ((48, 32), 1),
            ((1280, 704), 1),
            ((1280, 720), 3),
            ((720, 1280), 3),
            ((4096, 2304), 3),
        ] {
            assert_eq!(threads(Size::new(size.0, size.1), 99), expected, "{size:?}");
        }
        for (cpus, expected) in [(0, 1), (1, 1), (2, 2), (3, 3), (4, 3)] {
            assert_eq!(threads(Size::new(1920, 1088), cpus), expected, "{cpus}");
        }
    }
}
