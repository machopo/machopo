//! A video's decoder in the GPU process, as a renderer process uses it
//! (Chromium's `media.mojom.VideoDecoder`, and the `VideoDecoderClient`
//! back). The renderer takes the file apart, and sends what is in it for the
//! decoder, still compressed, by its channel to the GPU process
//! ([`crate::frame_sink_channel`]). The pictures stay on the GPU that Viz
//! draws with: the renderer hears of each, and shows it by its number
//! ([`CompositorFrameSinkMsg::CreateDecodedImage`]).
//!
//! A web page wrote what the packets hold, and one that has taken its
//! renderer over what the messages say. So each is bounded, and so is what
//! waits for a decoder: a renderer sends no more than the decoder said it has
//! room for, and one that does is ended. A decoder that can't go on, for
//! whatever reason, says so and is gone; the renderer then decodes the video
//! by itself.
//!
//! [`CompositorFrameSinkMsg::CreateDecodedImage`]: crate::viz::CompositorFrameSinkMsg::CreateDecodedImage

use std::time::Duration;

use gfx::Size;
use serde::{Deserialize, Serialize};

use crate::viz::{DecodedPictureId, MAX_VIDEO_IMAGE_BYTES, VideoDecoderId, is_video_size};
use crate::{BoundedBigBuffer, MaxWireLen};

/// The most bytes that a packet has: one picture, compressed. Many times what
/// one of 4K takes at the best quality that anyone uses.
pub const MAX_PACKET_BYTES: usize = 16 << 20;

/// The most packets a decoder is sent that it hasn't said it took (Chromium's
/// `MojoVideoDecoder` has as many).
pub const MAX_PACKETS_ON_THE_WAY: usize = 4;

/// The most bytes that those have together: as many as one may have alone, so
/// that a renderer has the GPU process keep no more for a decoder than that.
pub const MAX_BYTES_ON_THE_WAY: usize = MAX_PACKET_BYTES;

/// The most of a decoder's pictures that are its client's at a time: while
/// there are as many the decoder waits, as each is one of its textures.
pub const MAX_PICTURES_HELD: usize = 8;

/// The most bytes that a file has for its decoder before the first packet.
/// H.264's are the sets of parameters, of which a file has one or two, and
/// each is less than a hundred bytes.
pub const MAX_EXTRA_DATA_BYTES: usize = 64 << 10;

/// The smallest picture that is worth it: smaller ones take the CPU hardly
/// anything (Chromium decodes none lower by hardware), and some GPUs say that
/// they decode them, and don't.
const MIN_SIZE: Size = Size::new(128, 360);

/// Whether pictures of `size` are for a GPU to decode: as large as they have
/// to be, and no larger than Viz draws.
pub fn is_for_gpu(size: Size) -> bool {
    size.width >= MIN_SIZE.width && size.height >= MIN_SIZE.height && is_video_size(size)
}

/// What a track is compressed as (Chromium's `media.mojom.VideoCodec`, of which
/// these are the ones that a GPU may decode here). Which of them a system's
/// decoders are for, only the GPU process says: it has none for the others
/// ([`VideoDecoderClientMsg::Lost`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub enum VideoCodec {
    H264,
    Vp9,
}

/// What a decoder has to know of a track before its first packet (Chromium's
/// `media.mojom.VideoDecoderConfig`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct VideoDecoderConfig {
    pub codec: VideoCodec,
    /// What the file has for the decoder: MP4's `avcC`, for H.264. Nothing for
    /// VP9, whose packets say all.
    pub extra_data: BoundedBigBuffer<MAX_EXTRA_DATA_BYTES>,
    /// Of a picture, in pixels, as the file says: those that are decoded may
    /// turn out to be of another.
    pub size: Size,
}

/// A renderer process -> the GPU process
/// ([`to_gpu::VIDEO_DECODER`](crate::frame_sink_channel::to_gpu::VIDEO_DECODER)):
/// what it has one of its decoders do.
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
pub struct ToVideoDecoder {
    pub decoder: VideoDecoderId,
    pub msg: VideoDecoderMsg,
}

/// What a client has its decoder do, each in its turn. Of a decoder that there
/// isn't, all but `Create`, `Release` and `Read` do nothing: it may just have gone.
#[derive(Debug, Clone, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum VideoDecoderMsg {
    /// There is one from now on. Whether it can decode the track turns out
    /// later: it is gone then ([`VideoDecoderClientMsg::Lost`]).
    /// @boundary size=bounded(64KiB); reply=none; retain=video-decoder; auth=none
    Create(VideoDecoderConfig),
    /// The next packet, in the order that they are decoded in, as the file has
    /// it. The first one is a key, and so is the first after a `Reset`.
    ///
    /// No more of them than the decoder has room for
    /// ([`MAX_PACKETS_ON_THE_WAY`], [`MAX_BYTES_ON_THE_WAY`]), and none after
    /// a `Finish`.
    /// @boundary size=bounded(16MiB); reply=VideoDecoderClientMsg::Taken; retain=video-decoder; auth=none
    Decode {
        /// When its picture is shown, in whole microseconds; none if it isn't,
        /// though others may be made from it. It comes back with the picture.
        time: Option<Duration>,
        data: BoundedBigBuffer<MAX_PACKET_BYTES>,
    },
    /// There are no more packets: it gives the pictures that it has left, and
    /// says when it has none
    /// ([`Finished`](VideoDecoderClientMsg::Finished)).
    Finish,
    /// What it was sent is forgotten, a `Finish` too: the next packet is from
    /// elsewhere (a seek). What it says of its pictures from then on has a
    /// higher `epoch`.
    Reset,
    /// Its client is done with that picture: it makes no image of it, or has
    /// let go of the one that it made, so that the decoder has its texture again
    /// once Viz draws it no more. Said once of each picture that it was told of,
    /// even if the decoder is gone.
    Release { picture: u64 },
    /// Its client wants the samples of that picture in memory, as a script draws it
    /// on a canvas: they come as [`PictureSamples`], and till then it asks for no
    /// others, of whichever of its decoders.
    /// @boundary size=fixed; reply=PictureSamples; retain=none; auth=none
    Read { picture: u64 },
    /// It decodes nothing more, and says nothing more once it hears so. The
    /// pictures that its client was told of are still the client's.
    Close,
}

/// The GPU process -> a renderer process
/// ([`to_renderer::VIDEO_DECODER`](crate::frame_sink_channel::to_renderer::VIDEO_DECODER)):
/// what one of its decoders tells it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct FromVideoDecoder {
    pub decoder: VideoDecoderId,
    pub msg: VideoDecoderClientMsg,
}

/// What a decoder tells its client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
#[wire_len(check_message_limit)]
pub enum VideoDecoderClientMsg {
    /// It is done with so many of the packets on their way to it, the first of
    /// them, whether it decoded them or dropped them for a `Reset`: there is
    /// room for others.
    Taken { packets: u32 },
    /// There is another picture, whose samples are all there, in the order
    /// that they are shown in. It is the client's, to make an image of and
    /// show, till it says that it is done with it
    /// ([`VideoDecoderMsg::Release`]).
    Picture {
        /// How many `Reset`s came before what it was made from: one of before
        /// the last is of no use any more.
        epoch: u64,
        /// The decoder's own, which counts them.
        picture: u64,
        /// Its packet's.
        time: Duration,
        info: DecodedPictureInfo,
    },
    /// It has no more pictures, after a `Finish` in this `epoch`.
    Finished { epoch: u64 },
    /// It can't go on, or not even start. It says nothing more; the pictures
    /// that its client was told of are still the client's.
    Lost,
}

/// The GPU process -> a renderer process
/// ([`to_renderer::PICTURE_SAMPLES`](crate::frame_sink_channel::to_renderer::PICTURE_SAMPLES)):
/// what it asked for with a [`VideoDecoderMsg::Read`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct PictureSamples {
    pub picture: DecodedPictureId,
    /// Those of Y, then those of U, and those of V, a byte each: each plane's rows
    /// from the top, with nothing between them. None if the picture isn't there, or
    /// went with the GPU.
    pub samples: Option<BoundedBigBuffer<MAX_VIDEO_IMAGE_BYTES>>,
}

/// What a stream says of one of its pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, MaxWireLen)]
pub struct DecodedPictureInfo {
    /// In pixels, without those that it says to crop.
    pub size: Size,
    /// How wide a pixel is, and how high, if that is said.
    pub pixel_aspect: Option<(u32, u32)>,
    /// How its planes are colors, by H.273's number: 2 if that isn't said.
    pub matrix: u8,
    /// Whether black is 0 and white 255, not 16 and 235.
    pub is_full_range: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::viz::{MAX_TEXTURE_SIZE, MAX_VIDEO_PIXELS};

    #[test]
    fn small_pictures_are_not_for_a_gpu() {
        for (width, height) in [(640, 360), (128, 360), (1920, 1080), (4096, 2304)] {
            assert!(is_for_gpu(Size::new(width, height)), "{width}x{height}");
        }
        let too_wide = MAX_TEXTURE_SIZE + 1;
        for (width, height) in [
            (127, 1080),
            (1920, 359),
            (16, 16),
            (0, 0),
            (too_wide, 360),
            (4096, 2305),
        ] {
            assert!(!is_for_gpu(Size::new(width, height)), "{width}x{height}");
        }
        assert_eq!(4096 * 2304, MAX_VIDEO_PIXELS);
    }
}
