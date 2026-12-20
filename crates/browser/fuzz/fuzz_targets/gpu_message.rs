//! The browser against a GPU process that sends whatever it likes: its
//! messages made as their types say, naming what the browser told Viz, or
//! bytes as they come. The checks are the integration tests'
//! (`tests/it/gpu_message_fuzz.rs`, its messages made by
//! `tests/it/message_generator.rs`, the tab's renderer
//! `tests/it/fake_renderer.rs`), which also replay
//! `regressions/gpu_message/`.

#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../../tests/it/fake_renderer.rs"]
#[allow(dead_code)]
mod fake_renderer;
#[path = "../../tests/it/message_generator.rs"]
#[allow(dead_code)]
mod message_generator;
#[path = "../../tests/it/gpu_message_fuzz.rs"]
#[allow(dead_code)]
mod gpu_message_fuzz;

fuzz_target!(|data: &[u8]| {
    gpu_message_fuzz::run(data);
});
