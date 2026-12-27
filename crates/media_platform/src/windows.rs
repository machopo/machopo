//! Windows': Media Foundation's own decoders, called without what usually finds them.
//!
//! COM looks in the registry for which file has a decoder, and Media Foundation is to
//! be started first, which keeps the user's part of the registry open. A renderer can
//! do neither once it is in its sandbox. So this asks the file itself, which is loaded
//! before that.

mod aac_decoder;
mod d3d11;
mod d3d11_h264_decoder;
mod h264_decoder;
mod library;
mod transform;

pub use aac_decoder::AacDecoder;
pub use d3d11::{D3d11Device, D3d11Picture, GpuError, UnfinishedPicture};
pub use d3d11_h264_decoder::D3d11H264Decoder;
pub use h264_decoder::{H264Decoder, VideoFrame};
pub use library::{has_aac, has_h264, load};
