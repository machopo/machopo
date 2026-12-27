//! By the FFmpeg that is installed, whichever decoder that has.

use std::thread::available_parallelism;

use gfx::Size;
use media_base::h264::Sps;
use media_ffmpeg::{SystemH264Decoder, SystemVideoFrame};

use crate::Error;
use crate::ffmpeg_video_decoder::{LIMITS, of_file, threads};
use crate::video_planes::PictureInMemory;

/// A picture is of one block at least.
pub(super) const LEAST_CODED: Size = Size::new(16, 16);

/// Whether it leaves out what isn't seen of a picture: to the pixel, on every side.
pub(super) const CROPS: bool = true;

/// It goes on by itself where the pictures are of another size, but OpenH264's lose those
/// that they held back by then.
pub(super) const TAKES_OTHER_SIZES: bool = false;

pub(super) type Decoder = SystemH264Decoder;

pub(super) fn is_there() -> bool {
    SystemH264Decoder::is_there()
}

/// Whether pictures of two fields are decoded. OpenH264 has none of those.
pub(super) fn takes_fields() -> bool {
    SystemH264Decoder::takes_fields()
}

/// One of pictures of which so much is coded.
pub(super) fn open(coded: Size) -> Result<Decoder, Error> {
    let cpus = available_parallelism().map_or(1, |cpus| cpus.get());
    let threads = threads(coded, cpus.try_into().unwrap_or(u32::MAX));
    SystemH264Decoder::new(LIMITS, threads).map_err(of_file)
}

pub(super) fn send(decoder: &mut Decoder, stream: &[u8], number: i64) -> Result<(), Error> {
    decoder.send(stream, number).map_err(of_file)
}

/// The next picture, and its number.
pub(super) fn receive(decoder: &mut Decoder) -> Result<Option<(i64, SystemVideoFrame)>, Error> {
    let frame = decoder.receive().map_err(of_file)?;
    Ok(frame.map(|frame| (frame.number(), frame)))
}

pub(super) fn finish(decoder: &mut Decoder) {
    decoder.finish();
}

/// What it was sent is forgotten: with it, as it would keep some.
pub(super) fn reset(decoder: &mut Option<Decoder>) {
    *decoder = None;
}

/// What is seen of `frame`, if that is what `sps` says.
pub(super) fn seen(frame: SystemVideoFrame, sps: &Sps) -> Option<PictureInMemory> {
    let visible = sps.visible_rect;
    let is_as_said = (frame.width(), frame.height()) == (visible.width, visible.height);
    is_as_said.then(|| PictureInMemory::of_system_ffmpeg(frame))
}

#[cfg(test)]
mod tests {
    use media_base::h264::{ParameterSets, length_bytes, to_annex_b};

    use super::*;

    /// What is drawn is as large as the stream says, and what is there is as large as the
    /// decoder does.
    #[test]
    fn a_picture_of_another_size_is_none() {
        let clip = include_bytes!("../../../media_ffmpeg/tests/samples/h264_cropped.packets");
        let mut rest = &clip[12..];
        let mut take = |len: usize| rest.split_off(..len).unwrap();
        let mut number = || u32::from_le_bytes(take(4).try_into().unwrap()) as usize;
        let (len, _count) = (number(), number());
        let record = take(len);
        let first = u32::from_le_bytes(take(4).try_into().unwrap()) as usize;
        let first = take(first);

        let sets = ParameterSets::of_record(record).unwrap();
        let sps = Sps::read(sets.sps[0]).unwrap();
        let mut stream = sets.to_annex_b();
        stream.extend(to_annex_b(first, length_bytes(record)));
        let is_seen = |sps: &Sps| {
            let mut decoder = open(sps.coded_size).unwrap();
            send(&mut decoder, &stream, 5).unwrap();
            finish(&mut decoder);
            let (number, frame) = receive(&mut decoder).unwrap().unwrap();
            assert_eq!(number, 5);
            seen(frame, sps).is_some()
        };
        assert!(is_seen(&sps));
        for (width, height) in [(2, 0), (0, 2)] {
            let mut other = sps;
            other.visible_rect.width -= width;
            other.visible_rect.height -= height;
            assert!(!is_seen(&other));
        }
    }
}
