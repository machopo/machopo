//! The clips in `samples/`, packets out of their container, and what the tests
//! decode them with. `samples/README.md` says how they were made.

use media_ffmpeg::{AudioDecoder, AudioFrame, Error, VideoDecoder, VideoFrame, VideoLimits};

/// What a page's video gets.
pub const LIMITS: VideoLimits = VideoLimits {
    max_side: 8192,
    max_pixels: 8192 * 4352,
};

/// A `.packets` file, or a `.pictures` one.
pub struct Clip {
    pub extradata: Vec<u8>,
    pub packets: Vec<Vec<u8>>,
}

impl Clip {
    /// Little-endian: codec, sample rate, channels, length of the extradata
    /// and count of the packets as `u32`s, the extradata, then each packet as
    /// its length and its bytes.
    pub fn parse(mut data: &[u8]) -> Self {
        let mut take = |len: usize| data.split_off(..len).expect("a whole clip");
        let mut number = || u32::from_le_bytes(take(4).try_into().unwrap()) as usize;
        let [_codec, _rate, _channels, extradata, count] = std::array::from_fn(|_| number());
        let extradata = take(extradata).to_vec();
        let packets = (0..count)
            .map(|_| {
                let len = u32::from_le_bytes(take(4).try_into().unwrap()) as usize;
                take(len).to_vec()
            })
            .collect();
        Self { extradata, packets }
    }
}

macro_rules! clip {
    ($name:literal) => {
        crate::clip::Clip::parse(include_bytes!(concat!("../samples/", $name, ".packets")))
    };
}
pub(crate) use clip;

/// What a clip of H.264 decodes to, as VP9. Its extradata is the place of each of the
/// clip's packets among them.
macro_rules! decoded {
    ($name:literal) => {
        crate::clip::Clip::parse(include_bytes!(concat!("../samples/", $name, ".pictures")))
    };
}
pub(crate) use decoded;

/// Every frame of `clip`, until something fails; each packet's timestamp is
/// ten times its place.
macro_rules! decode_all {
    ($name:ident, $decoder:ty, $frame:ty) => {
        pub fn $name(decoder: &mut $decoder, clip: &Clip) -> Result<Vec<$frame>, Error> {
            let mut all = Vec::new();
            for (at, packet) in clip.packets.iter().enumerate() {
                decoder.send(packet, at as i64 * 10)?;
                while let Some(frame) = decoder.receive()? {
                    all.push(frame);
                }
            }
            decoder.finish();
            while let Some(frame) = decoder.receive()? {
                all.push(frame);
            }
            Ok(all)
        }
    };
}
decode_all!(pictures, VideoDecoder, VideoFrame);
decode_all!(sounds, AudioDecoder, AudioFrame);

/// A picture's planes, one after the other.
pub fn bytes(frame: &VideoFrame) -> Vec<u8> {
    [frame.y(), frame.u(), frame.v()]
        .into_iter()
        .flat_map(|plane| plane.rows())
        .flatten()
        .copied()
        .collect()
}

/// Numbers that look random and are the same each run (xorshift).
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed * 2 + 1)
    }

    /// Under `end`.
    pub fn below(&mut self, end: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 32) as u32 % end
    }
}
