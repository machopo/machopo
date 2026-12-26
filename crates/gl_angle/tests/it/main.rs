//! `gl_angle`'s integration tests, one binary, as every crate's: a new test
//! file joins it (a module here) instead of being a binary of its own.
//!
//! They draw with this computer's driver, or on Linux with whichever
//! `VK_DRIVER_FILES` names (Mesa's lavapipe, where there is no GPU).

#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "tests"
)]

mod angle;
mod contexts;
#[cfg(target_os = "linux")]
mod dmabuf;
mod draw;
mod open;
mod refused;
