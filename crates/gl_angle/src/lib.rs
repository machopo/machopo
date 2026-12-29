//! ANGLE's OpenGL ES, by WebGL's rules, behind a safe API: what Chromium's
//! `//ui/gl` is to its `GLES2DecoderPassthroughImpl`. It draws where it is
//! told to and knows no web page, no process and no screen.
//!
//! OpenGL's functions don't say which context they are for: they are the
//! thread's current one's. So they are all [`Current`]'s, which
//! [`Display::make_current`] gives for one context, and which has to be let go
//! of before there is another:
//!
//! ```compile_fail,E0499
//! # fn two(display: &mut gl_angle::Display, mut a: gl_angle::Context, mut b: gl_angle::Context) {
//! let mut one = display.make_current(&mut a).unwrap();
//! let mut other = display.make_current(&mut b).unwrap();
//! one.flush();
//! # }
//! ```
//!
//! Nor does the context go while it is in use:
//!
//! ```compile_fail,E0505
//! # fn gone(display: &mut gl_angle::Display, mut a: gl_angle::Context) {
//! let mut one = display.make_current(&mut a).unwrap();
//! drop(a);
//! one.flush();
//! # }
//! ```
//!
//! And all of it stays on the thread that opened ANGLE:
//!
//! ```compile_fail,E0277
//! fn is_send<T: Send>() {}
//! is_send::<gl_angle::Display>();
//! ```
//! ```compile_fail,E0277
//! fn is_send<T: Send>() {}
//! is_send::<gl_angle::Context>();
//! ```
//! ```compile_fail,E0277
//! fn is_send<T: Send>() {}
//! is_send::<gl_angle::Current<'static>>();
//! ```
//!
//! `unsafe` is allowed here: ANGLE is C++. Whatever a caller does with this
//! crate, there is no undefined behaviour as long as ANGLE keeps its own
//! word; `soundness.md` says what that takes. A bug of ANGLE's own is the GPU
//! process's sandbox's to hold.

#![allow(
    unsafe_code,
    reason = "ANGLE is C++: its calls are kept in this crate (see soundness.md)"
)]
// Runs in the GPU process, or the browser's, with what a web page asks for:
// it must not end either. Every place that cannot be rewritten says why with
// `#[expect]`.
#![warn(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unreachable
)]
#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        clippy::unwrap_used,
        reason = "tests"
    )
)]

mod context;
mod current;
#[cfg(windows)]
mod d3d11;
mod display;
#[cfg(target_os = "linux")]
mod dmabuf;
mod error;
mod fence;
mod ffi;
pub mod gl;
mod image;
#[cfg(target_os = "macos")]
mod metal;

pub use context::{Context, WebGl};
pub use current::{ActiveInfo, Blocks, Current, Texels, UniformBlock, UniformPlace};
pub use display::{Display, Gpu};
#[cfg(target_os = "linux")]
pub use dmabuf::{Dmabuf, DmabufPlane};
pub use error::Error;
pub use fence::Fence;
