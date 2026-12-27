//! The system's own FFmpeg, for H.264 and AAC on Linux: whoever installed it decides
//! what it decodes, and has it updated (Firefox's `FFmpegRuntimeLinker`; Chromium comes
//! with its own).
//!
//! Which version is there isn't known as this is built. So nothing is linked with it,
//! and hardly anything is read and written but what all of its versions here have in the
//! same place: what differs is said and asked by the functions for that.

mod decoder;
mod h264;
mod library;
mod vaapi;

pub(crate) use decoder::{Context, Frame};
pub use h264::{SystemH264Decoder, SystemVideoFrame};
#[cfg(test)]
pub(crate) use library::FrameStart;
pub use library::load;
pub(crate) use library::{aac_decoder, library};
pub use vaapi::{VaapiH264Decoder, VaapiH264Frame};

#[cfg(test)]
pub(crate) mod tests {
    /// What comes before the packets of a clip of `tests/samples/`, and the first.
    pub fn start_of(mut clip: &[u8]) -> (&[u8], &[u8]) {
        let mut take = |len: usize| clip.split_off(..len).unwrap();
        let mut number = || u32::from_le_bytes(take(4).try_into().unwrap()) as usize;
        let [_codec, _rate, _channels, said, _count] = std::array::from_fn(|_| number());
        let said = take(said);
        let first = u32::from_le_bytes(take(4).try_into().unwrap()) as usize;
        (said, take(first))
    }
}
