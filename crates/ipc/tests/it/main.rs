//! `ipc`'s integration tests, one binary, as every crate's: a new test file
//! joins it (a module here) instead of being a binary of its own.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "tests"
)]

mod codec;
mod data_pipe;
mod disk_space;
mod endpoint;
mod endpoint_fuzz;
mod file_in_message;
mod frame_fuzz;
// Wherever there is a platform's pipe to be driven through.
#[cfg(any(unix, windows))]
mod inherited_pipe;
// An experiment: one hop against two between real processes.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod latency;
#[cfg(target_os = "linux")]
mod linux_channel;
#[cfg(target_os = "macos")]
mod mach_channel;
mod pipe_fuzz;
mod pipe_in_message;
// Wherever there is a platform's channel.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod process_channel;
mod region_fuzz;
#[cfg(target_os = "macos")]
mod rendezvous;
mod shared_buffer;
mod time_ticks;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix_exit;
#[cfg(windows)]
mod windows_channel;
