//! A renderer process against a GPU process taken over, which sends on their
//! channel whatever it likes: its messages made as their types say, or bytes
//! as they come, in between what the browser tells the renderer and what the
//! renderer draws. The checks are the integration tests'
//! (`tests/it/gpu_to_renderer_fuzz.rs`, its messages made by
//! `tests/it/message_generator.rs`), which also replay
//! `regressions/gpu_to_renderer/`.

#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../../tests/it/fake_renderer.rs"]
#[allow(dead_code)]
mod fake_renderer;
#[path = "../../tests/it/gpu_to_renderer_fuzz.rs"]
#[allow(dead_code)]
mod gpu_to_renderer_fuzz;
#[path = "../../tests/it/message_generator.rs"]
#[allow(dead_code)]
mod message_generator;

fuzz_target!(|data: &[u8]| {
    gpu_to_renderer_fuzz::run(data);
});
