//! `gl_angle`'s integration tests, one binary, as every crate's: a new test
//! file joins it (a module here) instead of being a binary of its own.
//!
//! They draw with this computer's driver, or on Linux with whichever
//! `VK_DRIVER_FILES` names (Mesa's lavapipe, where there is no GPU).

#![cfg_attr(
    any(target_os = "macos", windows),
    allow(unsafe_code, reason = "textures of the system's, for ANGLE to draw to")
)]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "tests"
)]

mod angle;
mod contexts;
#[cfg(windows)]
mod d3d11;
#[cfg(target_os = "linux")]
mod dmabuf;
mod draw;
mod extensions;
mod feedback;
mod framebuffers;
#[cfg(target_os = "macos")]
mod metal;
mod open;
mod pixels;
mod programs;
mod queries;
mod refused;
mod volumes;
mod webgl2;
