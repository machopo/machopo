//! macOS's: Core Audio's own decoders, called without what usually calls them.
//!
//! `AudioConverter` looks for a decoder among all that the system and the user
//! have, by asking other processes, which the renderer's sandbox keeps from it.
//! Who asks them first and then goes into the sandbox keeps what it asked them
//! through, and that still answers. So this takes the decoders from where they
//! are, and asks nobody.

mod decoder;
mod library;

pub use decoder::AacDecoder;
pub use library::{has_aac, load};
