//! What Windows is measured with besides: priorities. Chromium's audio
//! threads run at the highest there is without a privilege (time critical),
//! and `cpal`'s callback too.

use std::ffi::c_void;

use crate::Priority;

const THREAD_SET_INFORMATION: u32 = 0x0020;
const THREAD_PRIORITY_HIGHEST: i32 = 2;
const THREAD_PRIORITY_TIME_CRITICAL: i32 = 15;

#[link(name = "kernel32")]
unsafe extern "system" {
    safe fn GetCurrentThreadId() -> u32;
    safe fn OpenThread(access: u32, inherit: i32, thread: u32) -> *mut c_void;
    fn SetThreadPriority(thread: *mut c_void, priority: i32) -> i32;
    fn CloseHandle(handle: *mut c_void) -> i32;
}

pub(crate) fn this_thread() -> i32 {
    GetCurrentThreadId().cast_signed()
}

pub(crate) fn raise(priority: Priority, _: u32, threads: &[i32]) {
    let value = match priority {
        Priority::Normal => return,
        Priority::Nice => THREAD_PRIORITY_HIGHEST,
        Priority::RealTime => THREAD_PRIORITY_TIME_CRITICAL,
    };
    for thread in threads {
        let handle = OpenThread(THREAD_SET_INFORMATION, 0, thread.cast_unsigned());
        assert!(!handle.is_null(), "{}", std::io::Error::last_os_error());
        // SAFETY: a thread's handle, just opened for this.
        let set = unsafe { SetThreadPriority(handle, value) };
        assert_ne!(set, 0, "{}", std::io::Error::last_os_error());
        // SAFETY: the same, not used after.
        unsafe { CloseHandle(handle) };
    }
}
