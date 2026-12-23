//! A direct channel, one of whose two ends sends whatever it likes: the
//! checks are the integration tests' (`tests/it/direct_fuzz.rs`), which
//! also replay `regressions/direct/`.

#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../../tests/it/direct_fuzz.rs"]
#[allow(dead_code)]
mod direct_fuzz;

fuzz_target!(|data: &[u8]| direct_fuzz::run(data));
