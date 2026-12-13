//! The browser's side of a tab against a renderer taken over, which
//! starts from a page it committed and sends messages made as their types
//! say, naming what the browser gave it: the checks are the integration
//! tests' (`tests/it/compromised_renderer_fuzz.rs`, its messages made by
//! `tests/it/message_generator.rs`, the renderer they speak for
//! `tests/it/fake_renderer.rs`), which also replay
//! `regressions/compromised_renderer/`.

#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../../tests/it/fake_renderer.rs"]
#[allow(dead_code)]
mod fake_renderer;
#[path = "../../tests/it/message_generator.rs"]
#[allow(dead_code)]
mod message_generator;
#[path = "../../tests/it/compromised_renderer_fuzz.rs"]
#[allow(dead_code)]
mod compromised_renderer_fuzz;

fuzz_target!(|data: &[u8]| {
    compromised_renderer_fuzz::run(data);
});
