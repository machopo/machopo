# The fuzzers' finds

Each `.bin` is an input a fuzzer failed on, kept with the fix: `cargo test -p browser` replays them. Name one for what it found.

- Here: the decoded messages' (`tests/it/renderer_message_fuzz.rs`).
- `compromised_renderer/`: the messages made as their types say, from a committed page (`tests/it/compromised_renderer_fuzz.rs`).
