//! How soon a thread runs once it has something to do.

use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
};

/// The calling thread runs before every other of a process of the usual
/// priority. Whether the system lets it.
pub(crate) fn raise_for_audio() -> bool {
    // SAFETY: the handle stands for the calling thread, and is none to close;
    // the call takes any priority, and reads and writes nothing here.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) != 0 }
}
