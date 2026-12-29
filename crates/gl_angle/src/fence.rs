//! When the GPU is done with what it was asked for (`gl::GLFenceEGL`; on Windows, where ANGLE
//! has none of EGL's, `gfx::D3DSharedFence`).

use crate::current::Current;
#[cfg(windows)]
use crate::d3d11::Mark;
use crate::gl;

/// What a context asked for till a time: whether the GPU did it all is seen without waiting,
/// whatever context is drawn with by then, or if its own is gone.
pub struct Fence(Option<Mark>);

impl Current<'_> {
    /// Has the GPU begin with all that was asked for till now, and gives what says when it is
    /// done. That it begins is certain, which it isn't with [`flush`](Self::flush): ANGLE keeps
    /// what is drawn to one picture for as long as more of it may come.
    pub fn submit(&mut self) -> Fence {
        let mark = Mark::new(self);
        if mark.is_some() {
            // Without it the GPU isn't told of any.
            self.flush();
        } else {
            self.finish();
        }
        // ANGLE flushes nothing of a context that is lost. Vulkan's was told of the mark as it
        // was made, but Metal's is never told, and would never be done.
        if cfg!(target_os = "macos") && self.get_graphics_reset_status() != gl::GL_NO_ERROR {
            return Fence(None);
        }
        Fence(mark)
    }
}

impl Fence {
    /// Whether the GPU did all of it. If it was reset it does nothing more, and this is true.
    pub fn is_done(&self) -> bool {
        self.0.as_ref().is_none_or(Mark::is_done)
    }
}

/// A sync object of EGL's, after what the current context asked for.
#[cfg(not(windows))]
struct Mark {
    display: crate::ffi::EGLDisplay,
    sync: crate::ffi::EGLSync,
}

#[cfg(not(windows))]
impl Mark {
    fn new(_: &mut Current<'_>) -> Option<Self> {
        use crate::ffi;
        // SAFETY: the context is current, and so its display is the thread's, and open. The
        // sync is of what was asked of the context so far, and has no attributes.
        let (display, sync) = unsafe {
            let display = ffi::eglGetCurrentDisplay();
            let kind = ffi::EGL_SYNC_FENCE;
            (display, ffi::eglCreateSync(display, kind, std::ptr::null()))
        };
        (!sync.is_null()).then_some(Self { display, sync })
    }

    fn is_done(&self) -> bool {
        use crate::ffi::{EGL_SIGNALED, EGL_SYNC_STATUS, EGL_TRUE, EGLAttrib, eglGetSyncAttrib};
        let mut status = 0;
        // Not `eglClientWaitSync`, which Metal's takes for an error while no context is current.
        // SAFETY: the display is never closed, and the sync is its, there until `drop`. ANGLE
        // writes one number, to where it is told to.
        let is_known = unsafe {
            let name = EGL_SYNC_STATUS.cast_signed();
            eglGetSyncAttrib(self.display, self.sync, name, &raw mut status) == EGL_TRUE
        };
        !is_known || status == EGLAttrib::try_from(EGL_SIGNALED).unwrap_or_default()
    }
}

#[cfg(not(windows))]
impl Drop for Mark {
    fn drop(&mut self) {
        // SAFETY: as in `is_done`, and nothing uses the sync after this.
        unsafe { crate::ffi::eglDestroySync(self.display, self.sync) };
    }
}
