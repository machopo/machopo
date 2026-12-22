# The decoders' fuzzers' inputs worth keeping

Each `.bin`, in the folder of its codec, is an input a fuzzer failed on, kept with the fix: `cargo test -p media_ffmpeg` replays them (`tests/it/decoder_fuzz.rs`, which says what is in one), and the fuzzers start from them. Name one for what it found. The nightly run's (`nightly.yml`'s `media-fuzz`) is in its `media-fuzz-failures` artifact, under the fuzzer's `artifacts/`.

- `h264/a_field_given_out_alone.bin` was made by hand: FFmpeg draws the other field into a picture it gave out, which `soundness.md` says we live with. It is one the fuzzers let pass, and has them start from a picture coded as two fields.
