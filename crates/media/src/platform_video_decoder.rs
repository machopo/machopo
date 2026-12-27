//! H.264 decoded by the system, on the CPU of this process. (Chromium has FFmpeg do that
//! everywhere, and the system's decoders only what the GPU does.)
//!
//! The system's decoder says nothing of what a picture looks like but how large it is, and
//! nothing at all of those that it can't do. So what a stream says of its pictures is read
//! here, and each is known by a number.

use std::collections::VecDeque;
use std::thread::available_parallelism;
use std::time::Duration;

use gfx::{Rect, Size};
use media_base::h264::{ParameterSets, Sps, UnitKind, length_bytes, to_annex_b, units};
use media_base::{H264Error, H264Rules, H264Step, H264Stream};
use media_platform::H264Decoder;
use protocol::viz::{MAX_TEXTURE_SIZE, MAX_VIDEO_PIXELS, is_video_size};

use crate::Error;
use crate::video::{VideoConfig, VideoPacket};
use crate::video_decoder::{Received, Sent, VideoDecoder, VideoDecoderError};
use crate::video_frame::{DecodedInfo, VideoFrame, VideoPixels};
use crate::video_planes::PictureInMemory;

/// The least that is coded of the pictures that it decodes: it gives none of the others, and
/// doesn't say so.
const LEAST_CODED: Size = Size::new(48, 32);

/// The most: what can be drawn, and what is added to that for whole blocks.
const MOST_PIXELS: u32 = MAX_VIDEO_PIXELS + 16 * 2 * MAX_TEXTURE_SIZE;

/// How many pictures may be coming at once: the decoder holds back fewer, and there is none
/// of a packet that was broken.
const MOST_COMING: usize = 64;

/// What the decoder takes.
struct Rules;

impl H264Rules for Rules {
    fn check(&self, sps: &Sps) -> Result<(), &'static str> {
        let (coded, visible) = (sps.coded_size, sps.visible_rect);
        if !sps.samples.is_8_bit_420_or_gray() {
            return Err("samples that aren't 4:2:0 of 8 bits");
        }
        if coded.width < LEAST_CODED.width || coded.height < LEAST_CODED.height {
            return Err("its pictures are too small");
        }
        let is_drawn = is_video_size(Size::new(visible.width, visible.height));
        let is_too_long = coded.width.max(coded.height) > MAX_TEXTURE_SIZE;
        let pixels = u64::from(coded.width).saturating_mul(coded.height.into());
        if !is_drawn || is_too_long || pixels > MOST_PIXELS.into() {
            return Err("its pictures are too large");
        }
        Ok(())
    }

    /// What it writes as NV12 is out of place if something is cropped at the left or above.
    /// As I420, as here, it isn't; but nothing says so, and it needn't know: what is seen is
    /// for whoever draws it.
    fn is_uncropped(&self, _: &Sps) -> bool {
        true
    }
}

/// What is known of a packet's picture before it comes.
struct Coming {
    number: i64,
    /// None if it isn't shown.
    time: Option<Duration>,
    sps: Sps,
}

pub(crate) struct PlatformVideoDecoder {
    config: VideoConfig,
    length_bytes: usize,
    stream: H264Stream<Rules>,
    /// None before the first packet: only then is it sure how large the pictures are.
    decoder: Option<H264Decoder>,
    /// By their packets.
    coming: VecDeque<Coming>,
    /// The next packet's.
    number: i64,
    /// One that came as a packet was sent.
    ready: Option<VideoFrame>,
}

impl PlatformVideoDecoder {
    pub(crate) fn new(config: &VideoConfig) -> Result<Self, Error> {
        if !media_platform::has_h264() {
            return Err(Error::NotSupported);
        }
        Ok(Self {
            stream: H264Stream::new(&config.extra_data, Rules).map_err(of_stream)?,
            length_bytes: length_bytes(&config.extra_data),
            config: config.clone(),
            decoder: None,
            coming: VecDeque::new(),
            number: 0,
            ready: None,
        })
    }

    /// The next picture that is shown.
    fn next_picture(&mut self) -> Result<Option<VideoFrame>, Error> {
        let Some(decoder) = &mut self.decoder else {
            return Ok(None);
        };
        while let Some(frame) = decoder.receive().map_err(of_decoder)? {
            let number = frame.time();
            // One that isn't known is of what was missing of a packet, or of the first of
            // more broken ones than are kept: the system gives the next picture its time.
            let Some(at) = self.coming.iter().position(|one| one.number == number) else {
                continue;
            };
            let Some(Coming { time, sps, .. }) = self.coming.remove(at) else {
                continue;
            };
            if Size::new(frame.width(), frame.height()) != sps.coded_size {
                return Err(Error::Malformed);
            }
            let Some(time) = time else {
                continue;
            };
            let Rect { width, height, .. } = sps.visible_rect;
            let info = DecodedInfo {
                size: Size::new(width, height),
                pixel_aspect: sps.pixel_aspect,
                matrix: sps.matrix,
                is_full_range: sps.is_full_range,
            };
            let picture = PictureInMemory::of_platform(frame, sps.visible_rect);
            let pixels = VideoPixels::InMemory(picture.ok_or(Error::Malformed)?);
            return Ok(Some(VideoFrame::new(&self.config, time, &info, pixels)));
        }
        Ok(None)
    }
}

/// How many threads decode pictures of `size` where there are so many `cpus`. More gain
/// nothing, and small pictures have nothing to share out.
fn threads(size: Size, cpus: u32) -> u32 {
    let is_large = size.width.saturating_mul(size.height) >= 1280 * 720;
    if is_large { cpus.clamp(1, 3) } else { 1 }
}

fn of_stream(error: H264Error) -> Error {
    match error {
        H264Error::Malformed(_) => Error::Malformed,
        H264Error::NotSupported(_) => Error::NotSupported,
    }
}

/// What `error` says of the file.
fn of_decoder(error: media_platform::Error) -> Error {
    match error {
        media_platform::Error::InvalidData => Error::Malformed,
        media_platform::Error::NotSupported => Error::NotSupported,
    }
}

impl VideoDecoder for PlatformVideoDecoder {
    fn send(&mut self, packet: &VideoPacket) -> Result<Sent, VideoDecoderError> {
        // It takes none as long as it has pictures.
        if self.ready.is_none() {
            self.ready = self.next_picture()?;
        }
        if self.ready.is_some() {
            return Ok(Sent::Full);
        }
        if packet.data.is_empty() {
            return Ok(Sent::Taken);
        }
        let step = self.stream.next(&packet.data, packet.time);
        let H264Step::Decode {
            sps,
            record,
            packet: data,
        } = step.map_err(of_stream)?
        else {
            return Ok(Sent::Taken);
        };
        // The decoder says nothing of one without a picture.
        let mut its_units = units(&data, self.length_bytes);
        if !its_units.any(|unit| UnitKind::of(unit) == UnitKind::Slice) {
            return Err(Error::Malformed.into());
        }
        // What the packet's picture is decoded by, if the decoder doesn't have it.
        let mut stream = Vec::new();
        if let Some(record) = record {
            let sets = ParameterSets::of_record(&record).ok_or(Error::Malformed)?;
            stream = sets.to_annex_b();
        }
        stream.extend(to_annex_b(&data, self.length_bytes));

        let decoder = match &mut self.decoder {
            Some(decoder) => decoder,
            none => {
                let size = sps.coded_size;
                let cpus = available_parallelism().map_or(1, |cpus| cpus.get());
                let threads = threads(size, cpus.try_into().unwrap_or(u32::MAX));
                let made = H264Decoder::new((size.width, size.height), MOST_PIXELS, threads);
                none.insert(made.map_err(of_decoder)?)
            }
        };
        let number = self.number;
        decoder.send(&stream, number).map_err(of_decoder)?;
        #[expect(clippy::arithmetic_side_effects, reason = "a packet each, for 64 bits")]
        {
            self.number += 1;
        }
        if self.coming.len() == MOST_COMING {
            self.coming.pop_front();
        }
        self.coming.push_back(Coming {
            number,
            time: packet.time,
            sps,
        });
        Ok(Sent::Taken)
    }

    fn receive(&mut self) -> Result<Received, VideoDecoderError> {
        let picture = match self.ready.take() {
            Some(picture) => Some(picture),
            None => self.next_picture()?,
        };
        Ok(picture.map_or(Received::NeedsPacket, Received::Picture))
    }

    fn finish(&mut self) {
        // If it can't, those that it has left don't come.
        if let Some(decoder) = &mut self.decoder {
            let _ = decoder.finish();
        }
    }

    fn reset(&mut self) {
        if let Some(decoder) = &mut self.decoder {
            decoder.reset();
        }
        self.stream.restart();
        self.coming.clear();
        self.ready = None;
    }

    fn most_held(&self) -> usize {
        // Each that is kept is memory of its own.
        usize::MAX
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gfx::VideoRotation;

    use super::*;
    use crate::video::VideoCodec;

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

    /// Nothing is said of those that no picture comes of, however many there are.
    #[test]
    fn broken_packets_are_forgotten() {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../media_ffmpeg/tests/samples");
        let clip = std::fs::read(samples.join("h264_grays.packets")).unwrap();
        let mut rest = &clip[12..];
        let mut take = |len: usize| rest.split_off(..len).unwrap();
        let mut number = || u32::from_le_bytes(take(4).try_into().unwrap()) as usize;
        let (len, count) = (number(), number());
        let extra_data = take(len);
        let packets: Vec<_> = (0..count)
            .map(|_| {
                let len = u32::from_le_bytes(take(4).try_into().unwrap());
                take(len as usize)
            })
            .collect();
        let config = VideoConfig {
            codec: VideoCodec::H264,
            size: Size::new(640, 360),
            pixel_aspect: None,
            rotation: VideoRotation::None,
            color_space: None,
            is_pushed: false,
            extra_data: extra_data.into(),
        };
        let mut decoder = PlatformVideoDecoder::new(&config).unwrap();
        let mut send = |at: u64, data: &[u8]| {
            let packet = VideoPacket {
                data: data.into(),
                time: Some(Duration::from_secs(at)),
                duration: Duration::from_secs(1),
                is_key: at == 0,
            };
            assert_eq!(decoder.send(&packet), Ok(Sent::Taken));
            let picture = decoder.next_picture().unwrap().map(|frame| frame.time);
            (picture, decoder.coming.len())
        };
        // A slice of a picture, of which nothing else is there.
        for at in 0..200 {
            let (picture, coming) = send(at, &[0, 0, 0, 2, 0x65, 0x88]);
            assert_eq!(picture, None);
            assert!(coming <= MOST_COMING, "{coming}");
        }
        // The first picture after them has the time of the first of them, which nobody
        // knows any more. The others come as ever.
        let mut found = Vec::new();
        for (at, packet) in (200..).zip(&packets) {
            found.extend(send(at, packet).0);
        }
        decoder.finish();
        while let Some(frame) = decoder.next_picture().unwrap() {
            found.push(frame.time);
        }
        let expected: Vec<_> = (201..224).map(Duration::from_secs).collect();
        assert_eq!(found, expected);
    }
}
