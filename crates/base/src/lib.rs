//! What every crate builds on, with no dependencies of its own (Chromium's
//! `base/`): integer conversions that say what overflow does
//! ([`numerics`]), sequence numbers that panic rather than wrap
//! ([`SequenceNumber`], [`AtomicSequenceNumber`]), and a thread's task
//! queues ([`sequence_manager`]), the renderer's and each worker's;
//! budgets that what is charged to them gives back as it goes ([`budget`]);
//! what the process uses memory for ([`memory_dump`]), and its Rust's for
//! what work ([`memory`]);
//! and a temporary directory removed with its owner ([`ScopedTempDir`]).
//! The rules for integer arithmetic are in this crate's README.

#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "tests"
    )
)]

pub mod budget;
pub mod census;
pub mod memory;
pub mod memory_dump;
pub mod numerics;
mod scoped_temp_dir;
mod sequence;
pub mod sequence_manager;

pub use scoped_temp_dir::ScopedTempDir;
pub use sequence::{AtomicSequenceNumber, SequenceNumber};
