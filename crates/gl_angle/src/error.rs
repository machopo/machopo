//! Why there is no display, or no context.

use std::fmt;

use crate::ffi;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// [`Display::open`](crate::Display::open) gave this process's already.
    AlreadyOpen,
    /// The GPU was reset, or its device is gone. No context of before it works
    /// again.
    ContextLost,
    /// Memory that a picture can't be in as was said.
    #[cfg(target_os = "linux")]
    Dmabuf,
    /// One that a picture isn't drawn to.
    #[cfg(any(target_os = "macos", windows))]
    Texture,
    /// EGL's own number for what it is.
    Egl(ffi::EGLint),
}

impl Error {
    /// Why the EGL function that this thread called last failed.
    pub(crate) fn last() -> Self {
        // SAFETY: it takes nothing and gives a number.
        Self::of(unsafe { ffi::eglGetError() })
    }

    fn of(number: ffi::EGLint) -> Self {
        match number {
            LOST => Self::ContextLost,
            other => Self::Egl(other),
        }
    }
}

#[expect(
    clippy::cast_possible_wrap,
    reason = "a constant, 0x300E: `eglGetError` gives the same one as an EGLint"
)]
const LOST: ffi::EGLint = ffi::EGL_CONTEXT_LOST as ffi::EGLint;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyOpen => f.write_str("ANGLE is open already"),
            Self::ContextLost => f.write_str("the GPU was reset"),
            #[cfg(target_os = "linux")]
            Self::Dmabuf => f.write_str("no picture is in memory that way"),
            #[cfg(any(target_os = "macos", windows))]
            Self::Texture => f.write_str("no picture is drawn to such a texture"),
            Self::Egl(error) => write!(f, "EGL failed with {error:#x}"),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lost_context_is_told_apart() {
        assert_eq!(Error::of(0x300E), Error::ContextLost);
        assert_eq!(Error::of(0x3001), Error::Egl(0x3001));
    }
}
