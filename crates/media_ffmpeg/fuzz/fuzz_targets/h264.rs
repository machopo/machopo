//! The checks are the integration tests' (`tests/it/decoder_fuzz.rs`), which
//! also replay `regressions/h264/`.

#![no_main]

use libfuzzer_sys::fuzz_target;
use media_ffmpeg::VideoCodec;

#[path = "../../tests/it/decoder_fuzz.rs"]
#[allow(dead_code)]
mod decoder_fuzz;

fuzz_target!(|data: &[u8]| {
    decoder_fuzz::video(VideoCodec::H264, data);
});
