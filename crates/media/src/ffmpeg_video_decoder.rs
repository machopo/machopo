//! Pictures decoded by FFmpeg (Chromium's `media::FFmpegVideoDecoder`).

use std::thread::available_parallelism;
use std::time::Duration;

use gfx::Size;
use media_ffmpeg::{
    Error as FfmpegError, VideoCodec as Codec, VideoDecoder as Decoder, VideoFrame as Frame,
    VideoLimits,
};
use protocol::viz::{MAX_TEXTURE_SIZE, MAX_VIDEO_PIXELS, is_video_size};

use crate::Error;
use crate::video::{VideoCodec, VideoConfig, VideoPacket};
use crate::video_decoder::{Received, Sent, VideoDecoder, VideoDecoderError};
use crate::video_frame::{DecodedInfo, VideoFrame, VideoPixels};
use crate::video_planes::PictureInMemory;

/// What can be drawn, and a little more, as FFmpeg takes a row for up to 63
/// pixels longer than it is.
pub(crate) const LIMITS: VideoLimits = VideoLimits {
    max_side: MAX_TEXTURE_SIZE,
    max_pixels: MAX_VIDEO_PIXELS + 63 * MAX_TEXTURE_SIZE,
};

/// The time of a picture that isn't shown.
const NOT_SHOWN: i64 = -1;

pub(crate) struct FfmpegVideoDecoder {
    decoder: Decoder,
    config: VideoConfig,
}

impl FfmpegVideoDecoder {
    pub(crate) fn new(config: &VideoConfig) -> Result<Self, Error> {
        let codec = match config.codec {
            VideoCodec::H264 => Codec::H264,
            VideoCodec::Vp9 => Codec::Vp9,
        };
        let cpus = available_parallelism().map_or(1, |cpus| cpus.get());
        let threads = threads(config.size, cpus.try_into().unwrap_or(u32::MAX));
        let decoder = Decoder::new(codec, &config.extra_data, LIMITS, threads).map_err(of_file)?;
        Ok(Self {
            decoder,
            config: config.clone(),
        })
    }

    /// `frame`, if it is shown.
    fn shown(&self, frame: Frame) -> Result<Option<VideoFrame>, VideoDecoderError> {
        let Ok(time) = u64::try_from(frame.timestamp()) else {
            return Ok(None);
        };
        let colors = frame.color_space();
        let info = DecodedInfo {
            size: Size::new(frame.width(), frame.height()),
            pixel_aspect: frame.pixel_aspect(),
            matrix: colors.matrix,
            is_full_range: colors.full_range,
        };
        if !is_video_size(info.size) {
            return Err(Error::NotSupported.into());
        }
        let time = Duration::from_micros(time);
        let pixels = VideoPixels::InMemory(PictureInMemory::of_ffmpeg(frame));
        Ok(Some(VideoFrame::new(&self.config, time, &info, pixels)))
    }
}

/// How many threads decode pictures of `size` where there are so many `cpus`: 3
/// for 1080p, more for larger ones, but always some, as they wait for each other
/// (Chromium's `GetFFmpegVideoDecoderThreadCount` for H.264).
pub(crate) fn threads(size: Size, cpus: u32) -> u32 {
    let pixels = u64::from(size.width).saturating_mul(size.height.into());
    let threads = pixels.saturating_mul(3) / (1920 * 1080);
    u32::try_from(threads)
        .unwrap_or(u32::MAX)
        .min(cpus)
        .clamp(2, 16)
}

/// What `error` says of the file. (No device is lost where the CPU decodes, and
/// the pictures may be of any size there.)
pub(crate) fn of_file(error: FfmpegError) -> Error {
    match error {
        FfmpegError::Unsupported => Error::NotSupported,
        FfmpegError::InvalidData
        | FfmpegError::FramesWaiting
        | FfmpegError::Finished
        | FfmpegError::OutOfMemory
        | FfmpegError::DeviceLost
        | FfmpegError::DriverFailed(_)
        | FfmpegError::SizeChanged => Error::Malformed,
    }
}

impl VideoDecoder for FfmpegVideoDecoder {
    fn send(&mut self, packet: &VideoPacket) -> Result<Sent, VideoDecoderError> {
        // To FFmpeg, that would be the end.
        if packet.data.is_empty() {
            return Ok(Sent::Taken);
        }
        let time = packet.time.map_or(NOT_SHOWN, |time| {
            i64::try_from(time.as_micros()).unwrap_or(i64::MAX)
        });
        match self.decoder.send(&packet.data, time) {
            Ok(()) => Ok(Sent::Taken),
            Err(FfmpegError::FramesWaiting) => Ok(Sent::Full),
            Err(error) => Err(of_file(error).into()),
        }
    }

    fn receive(&mut self) -> Result<Received, VideoDecoderError> {
        while let Some(frame) = self.decoder.receive().map_err(of_file)? {
            if let Some(frame) = self.shown(frame)? {
                return Ok(Received::Picture(frame));
            }
        }
        Ok(Received::NeedsPacket)
    }

    fn finish(&mut self) {
        self.decoder.finish();
    }

    fn reset(&mut self) {
        self.decoder.flush();
    }

    fn most_held(&self) -> usize {
        // Each that is kept is memory of its own.
        usize::MAX
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn larger_pictures_are_decoded_by_more_threads() {
        for (size, expected) in [
            ((1920, 1080), 3),
            ((1080, 1920), 3),
            ((2560, 1440), 5),
            ((3840, 2160), 12),
            ((4096, 2304), 13),
            ((8192, 8192), 16),
            ((u32::MAX, u32::MAX), 16),
            ((1280, 720), 2),
            ((0, 0), 2),
        ] {
            assert_eq!(threads(Size::new(size.0, size.1), 99), expected, "{size:?}");
        }
        // No more than there are CPUs, but always two.
        for (cpus, expected) in [(1, 2), (2, 2), (8, 8), (12, 12), (16, 12)] {
            assert_eq!(threads(Size::new(3840, 2160), cpus), expected, "{cpus}");
        }
    }
}
