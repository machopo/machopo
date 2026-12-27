//! H.264 decoded by the system, on the CPU of this process: by Media Foundation on Windows,
//! and by the FFmpeg that is installed on Linux. (Chromium has its own FFmpeg do that
//! everywhere, and the system's decoders only what the GPU does.)
//!
//! The system's decoder says nothing of what a picture looks like but how large it is, and
//! may say nothing at all of those that it can't do. So what a stream says of its pictures
//! is read here, and each is known by a number.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

use std::time::Duration;

use gfx::{Rect, Size};
use media_base::h264::{ParameterSets, Sps, UnitKind, length_bytes, to_annex_b, units};
use media_base::{ComingPictures, H264Error, H264Rules, H264Step, H264Stream};
use protocol::viz::{MAX_TEXTURE_SIZE, MAX_VIDEO_PIXELS, is_video_size};

#[cfg(target_os = "linux")]
use self::linux as system;
#[cfg(windows)]
use self::windows as system;
use crate::Error;
use crate::video::{VideoConfig, VideoPacket};
use crate::video_decoder::{Received, Sent, VideoDecoder, VideoDecoderError};
use crate::video_frame::{DecodedInfo, VideoFrame, VideoPixels};

/// The most that is coded of a picture: what can be drawn, and what is added to that for whole blocks.
const MOST_PIXELS: u32 = MAX_VIDEO_PIXELS + 16 * 2 * MAX_TEXTURE_SIZE;

/// What the decoder takes.
struct Rules;

impl H264Rules for Rules {
    fn check(&self, sps: &Sps) -> Result<(), &'static str> {
        let (coded, visible) = (sps.coded_size, sps.visible_rect);
        if !sps.samples.is_8_bit_420_or_gray() {
            return Err("samples that aren't 4:2:0 of 8 bits");
        }
        let least = system::LEAST_CODED;
        if coded.width < least.width || coded.height < least.height {
            return Err("its pictures are too small");
        }
        if sps.has_fields && !system::takes_fields() {
            return Err("its pictures may be of two fields");
        }
        let is_drawn = is_video_size(Size::new(visible.width, visible.height));
        let is_too_long = coded.width.max(coded.height) > MAX_TEXTURE_SIZE;
        let pixels = u64::from(coded.width).saturating_mul(coded.height.into());
        if !is_drawn || is_too_long || pixels > MOST_PIXELS.into() {
            return Err("its pictures are too large");
        }
        Ok(())
    }

    fn is_uncropped(&self, _: &Sps) -> bool {
        !system::CROPS
    }
}

/// A packet as the decoder takes it.
struct Next {
    /// How much is coded of its picture.
    coded_size: Size,
    stream: Vec<u8>,
    number: i64,
}

/// What is known of a packet's picture before it comes.
struct Coming {
    /// None if it isn't shown.
    time: Option<Duration>,
    sps: Sps,
}

pub(crate) struct PlatformVideoDecoder {
    config: VideoConfig,
    length_bytes: usize,
    stream: H264Stream<Rules>,
    /// None before the first packet: only then is it sure how large the pictures are.
    decoder: Option<system::Decoder>,
    /// What another decoder is to be made for, once this one has given what it has left.
    next: Option<Next>,
    /// There are no more packets.
    is_finished: bool,
    coming: ComingPictures<Coming>,
    /// The decoder has given a picture, whichever it was of.
    has_given: bool,
    /// One that came as a packet was sent.
    ready: Option<VideoFrame>,
}

impl PlatformVideoDecoder {
    pub(crate) fn new(config: &VideoConfig) -> Result<Self, Error> {
        if !system::is_there() {
            return Err(Error::NotSupported);
        }
        Ok(Self {
            stream: H264Stream::new(&config.extra_data, Rules).map_err(of_stream)?,
            length_bytes: length_bytes(&config.extra_data),
            config: config.clone(),
            decoder: None,
            next: None,
            is_finished: false,
            coming: ComingPictures::default(),
            has_given: false,
            ready: None,
        })
    }

    /// The next picture that is shown.
    fn next_picture(&mut self) -> Result<Option<VideoFrame>, Error> {
        loop {
            let picture = self.next_of_decoder()?;
            if picture.is_some() {
                return Ok(picture);
            }
            let Some(next) = self.next.take() else {
                // Media Foundation's says nothing of broken packets. A few are passed over,
                // but if there never was a picture, it is the file that is broken.
                let is_nothing = self.is_finished && !self.has_given && !self.coming.is_empty();
                return if is_nothing {
                    Err(Error::Malformed)
                } else {
                    Ok(None)
                };
            };
            self.decoder = None;
            self.decode(&next)?;
            if self.is_finished {
                self.finish();
            }
        }
    }

    /// Gives the decoder `next`, or one that is made for it.
    fn decode(&mut self, next: &Next) -> Result<(), Error> {
        let decoder = match &mut self.decoder {
            Some(decoder) => decoder,
            none => none.insert(system::open(next.coded_size)?),
        };
        system::send(decoder, &next.stream, next.number)
    }

    /// The next picture that is shown of those that the decoder has.
    fn next_of_decoder(&mut self) -> Result<Option<VideoFrame>, Error> {
        let Some(decoder) = &mut self.decoder else {
            return Ok(None);
        };
        while let Some((number, frame)) = system::receive(decoder)? {
            self.has_given = true;
            let Some(Coming { time, sps }) = self.coming.take(number) else {
                continue;
            };
            let picture = system::seen(frame, &sps).ok_or(Error::Malformed)?;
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
            let pixels = VideoPixels::InMemory(picture);
            return Ok(Some(VideoFrame::new(&self.config, time, &info, pixels)));
        }
        Ok(None)
    }
}

fn of_stream(error: H264Error) -> Error {
    match error {
        H264Error::Malformed(_) => Error::Malformed,
        H264Error::NotSupported(_) => Error::NotSupported,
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
        let is_for_another = record.is_some() && !system::TAKES_OTHER_SIZES;
        if let Some(record) = record {
            let sets = ParameterSets::of_record(&record).ok_or(Error::Malformed)?;
            stream = sets.to_annex_b();
        }
        stream.extend(to_annex_b(&data, self.length_bytes));

        let time = packet.time;
        let next = Next {
            coded_size: sps.coded_size,
            stream,
            number: self.coming.push(Coming { time, sps }),
        };
        match &mut self.decoder {
            Some(decoder) if is_for_another => {
                system::finish(decoder);
                self.next = Some(next);
            }
            _ => self.decode(&next)?,
        }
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
        self.is_finished = true;
        // If another is to be made, it is told then.
        if let Some(decoder) = &mut self.decoder {
            system::finish(decoder);
        }
    }

    fn reset(&mut self) {
        system::reset(&mut self.decoder);
        self.next = None;
        self.is_finished = false;
        self.stream.restart();
        self.coming.clear();
        self.ready = None;
    }

    fn most_held(&self) -> usize {
        // Each that is kept is memory of its own.
        usize::MAX
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::path::Path;

    use gfx::VideoRotation;

    use super::*;
    use crate::video::VideoCodec;

    /// A slice of a picture, of which nothing else is there.
    const BROKEN: &[u8] = &[0, 0, 0, 2, 0x65, 0x88];

    /// A decoder of a clip, and its packets.
    fn of_clip() -> (PlatformVideoDecoder, Vec<Vec<u8>>) {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../media_ffmpeg/tests/samples");
        let clip = std::fs::read(samples.join("h264_grays.packets")).unwrap();
        let mut rest = &clip[12..];
        let mut take = |len: usize| rest.split_off(..len).unwrap();
        let mut number = || u32::from_le_bytes(take(4).try_into().unwrap()) as usize;
        let (len, count) = (number(), number());
        let extra_data = take(len);
        let packets = (0..count)
            .map(|_| {
                let len = u32::from_le_bytes(take(4).try_into().unwrap());
                take(len as usize).to_vec()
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
        (PlatformVideoDecoder::new(&config).unwrap(), packets)
    }

    /// Gives `decoder` the packet of a second: when what comes of it is shown.
    fn send(decoder: &mut PlatformVideoDecoder, at: u64, data: &[u8]) -> Option<Duration> {
        let packet = VideoPacket {
            data: data.into(),
            time: Some(Duration::from_secs(at)),
            duration: Duration::from_secs(1),
            is_key: at == 0,
        };
        assert_eq!(decoder.send(&packet), Ok(Sent::Taken));
        decoder.next_picture().unwrap().map(|frame| frame.time)
    }

    /// Nothing is said of those that no picture comes of, however many there are.
    #[test]
    fn broken_packets_are_forgotten() {
        let (mut decoder, packets) = of_clip();
        for at in 0..200 {
            assert_eq!(send(&mut decoder, at, BROKEN), None);
        }
        // The first picture after them has the time of the first of them, which nobody
        // knows any more. The others come as ever.
        let mut found = Vec::new();
        for (at, packet) in (200..).zip(&packets) {
            found.extend(send(&mut decoder, at, packet));
        }
        decoder.finish();
        while let Some(frame) = decoder.next_picture().unwrap() {
            found.push(frame.time);
        }
        let expected: Vec<_> = (201..224).map(Duration::from_secs).collect();
        assert_eq!(found, expected);
    }

    /// But if there is nothing else, that is an error, once no more come.
    #[test]
    fn nothing_but_broken_packets_is_an_error() {
        let (mut decoder, packets) = of_clip();
        for at in 0..3 {
            assert_eq!(send(&mut decoder, at, BROKEN), None);
        }
        decoder.finish();
        assert!(matches!(decoder.next_picture(), Err(Error::Malformed)));

        // Of no packets, there is none.
        decoder.reset();
        decoder.finish();
        assert!(matches!(decoder.next_picture(), Ok(None)));

        // One that had pictures before has a file that is broken only here.
        decoder.reset();
        let mut has_come = false;
        for (at, packet) in (0..).zip(&packets) {
            has_come |= send(&mut decoder, at, packet).is_some();
        }
        assert!(has_come);
        decoder.reset();
        assert_eq!(send(&mut decoder, 0, BROKEN), None);
        decoder.finish();
        assert!(matches!(decoder.next_picture(), Ok(None)));
    }
}
