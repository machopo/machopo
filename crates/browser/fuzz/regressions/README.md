# The fuzzers' finds

Each `.bin` is an input a fuzzer failed on, kept with the fix: `cargo test -p browser` replays them. Name one for what it found. The nightly run's (`nightly.yml`'s `browser-fuzz`) is in its `browser-fuzz-failures` artifact, under the fuzzer's `artifacts/`.

- Here: the decoded messages' (`tests/it/renderer_message_fuzz.rs`).
- `compromised_renderer/`: the messages made as their types say, from a committed page (`tests/it/compromised_renderer_fuzz.rs`).
- `gpu_message/`: a GPU process's messages to the browser (`tests/it/gpu_message_fuzz.rs`).
- `renderer_to_gpu/`: a renderer process's messages to the GPU process, on its channel there (`tests/it/renderer_to_gpu_fuzz.rs`).
- `gpu_to_renderer/`: a GPU process's messages to a renderer process, on the same channel (`tests/it/gpu_to_renderer_fuzz.rs`).
