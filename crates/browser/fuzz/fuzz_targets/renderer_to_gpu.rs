//! The GPU process against a renderer process taken over, which sends on
//! its channel there whatever it likes: its messages made as their types
//! say, naming what the browser gave it, or bytes as they come, in between
//! the browser's grants. The checks are the integration tests'
//! (`tests/it/renderer_to_gpu_fuzz.rs`, its messages made by
//! `tests/it/message_generator.rs`), which also replay
//! `regressions/renderer_to_gpu/`.

#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../../tests/it/fake_renderer.rs"]
#[allow(dead_code)]
mod fake_renderer;
#[path = "../../tests/it/message_generator.rs"]
#[allow(dead_code)]
mod message_generator;
#[path = "../../tests/it/renderer_to_gpu_fuzz.rs"]
#[allow(dead_code)]
mod renderer_to_gpu_fuzz;

fuzz_target!(|data: &[u8]| {
    renderer_to_gpu_fuzz::run(data);
});
