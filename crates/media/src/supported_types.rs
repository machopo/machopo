//! What there is to decode with (Chromium's `media/base/supported_types.cc`, and what a
//! `media::MediaClient` adds to that).

use crate::{AudioCodec, VideoCodec};

/// Which decoders there are of what this program doesn't have its own of everywhere: the
/// system's are used then, if it has some. All else is always decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decoders {
    pub aac: bool,
    pub h264: bool,
}

impl Decoders {
    pub(crate) const ALL: Self = Self {
        aac: true,
        h264: true,
    };

    /// Those that [`audio_decoder`](crate::audio_decoder) and
    /// [`video_decoder`](crate::video_decoder) make.
    pub fn of_this_process() -> Self {
        #[cfg(any(target_os = "macos", windows))]
        let aac = media_platform::has_aac();
        #[cfg(target_os = "linux")]
        let aac = media_ffmpeg::has_aac();
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let aac = false;
        #[cfg(windows)]
        let h264 = media_platform::has_h264();
        #[cfg(target_os = "linux")]
        let h264 = media_ffmpeg::SystemH264Decoder::is_there();
        // On macOS the system's are in the GPU process.
        #[cfg(not(any(target_os = "linux", windows)))]
        let h264 = false;
        Self { aac, h264 }
    }

    pub(crate) fn can_decode_sound(self, codec: AudioCodec) -> bool {
        self.aac || codec != AudioCodec::Aac
    }

    pub(crate) fn can_decode_pictures(self, codec: VideoCodec) -> bool {
        self.h264 || codec != VideoCodec::H264
    }
}
