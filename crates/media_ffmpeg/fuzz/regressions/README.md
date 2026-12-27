# The decoders' fuzzers' inputs worth keeping

Each `.bin`, in the folder of its codec, is an input a fuzzer failed on, kept with the fix: `cargo test -p media_ffmpeg` replays them (`tests/it/decoder_fuzz.rs`, which says what is in one), and the fuzzers start from them. Name one for what it found. The nightly run's (`nightly.yml`'s `media-fuzz`) is in its `media-fuzz-failures` artifact, under the fuzzer's `artifacts/`.
