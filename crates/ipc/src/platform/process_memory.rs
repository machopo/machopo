//! How much of the system's memory a process has, this one or another, as the
//! system counts it (Chromium's
//! `memory_instrumentation::OSMetrics::FillOSMemoryDump`). No two systems
//! count alike: what is said of each is the nearest it has to "what would be
//! there again if the process went" (Chromium's private footprint).

/// A process's memory, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessMemory {
    /// Now: macOS's `phys_footprint` (Activity Monitor's "Memory"), which has
    /// the GPU's and what it has touched of the shared memory it maps; Linux's
    /// private memory and what was swapped out of it; Windows' private bytes.
    /// The last two have no shared memory.
    pub now: u64,
    /// The most there was since it began. On Linux it is of all its memory,
    /// with the files and the shared memory it maps, as the kernel keeps no
    /// other.
    pub peak: u64,
}

/// What the process `pid` has. `None` if there is none any more, or the system
/// doesn't say. It is for whoever started the process and has yet to hear that
/// it ended: another may have its number after.
#[cfg(target_os = "macos")]
pub fn process_memory(pid: u32) -> Option<ProcessMemory> {
    let pid = libc::c_int::try_from(pid).ok()?;
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
    // SAFETY: `RUSAGE_INFO_V4` says that what is to be written is a
    // `rusage_info_v4`, which `usage` is, alive for the call.
    let result =
        unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, usage.as_mut_ptr().cast()) };
    if result != 0 {
        return None;
    }
    // SAFETY: the call succeeded, so it wrote it; all zeroes is one too.
    let usage = unsafe { usage.assume_init() };
    Some(ProcessMemory {
        now: usage.ri_phys_footprint,
        peak: usage.ri_lifetime_max_phys_footprint,
    })
}

#[cfg(target_os = "linux")]
pub fn process_memory(pid: u32) -> Option<ProcessMemory> {
    of_status(&std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?)
}

#[cfg(windows)]
pub fn process_memory(pid: u32) -> Option<ProcessMemory> {
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};

    use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
    // SAFETY: it takes no memory of this process's.
    let process = unsafe { OpenProcess(access, 0, pid) };
    if process.is_null() {
        return None;
    }
    // SAFETY: the call succeeded: a new handle, this process's alone.
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = u32::try_from(size_of_val(&counters)).ok()?;
    // SAFETY: `process` is open for the call; `counters` is alive for it and
    // `size` long, by which the call knows which of its two forms it is.
    let done =
        unsafe { GetProcessMemoryInfo(process.as_raw_handle(), (&raw mut counters).cast(), size) };
    // One that has ended can be opened, and has a little, for as long as anyone
    // has a handle of it, as who started it does. Looked at last: it may end
    // meanwhile.
    // SAFETY: `process` is open for the call, which waits for nothing.
    let runs = unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } == WAIT_TIMEOUT;
    if done == 0 || !runs {
        return None;
    }
    Some(ProcessMemory {
        now: u64::try_from(counters.PrivateUsage).ok()?,
        peak: u64::try_from(counters.PeakPagefileUsage).ok()?,
    })
}

/// Of a `/proc/<pid>/status`. A process that has ended and wasn't waited for
/// has one without the lines asked for.
#[cfg(any(test, target_os = "linux"))]
fn of_status(status: &str) -> Option<ProcessMemory> {
    let field = |name: &str| {
        let value = status
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
        let kib = value.trim().strip_suffix(" kB")?.parse::<u64>().ok()?;
        kib.checked_mul(1024)
    };
    Some(ProcessMemory {
        now: field("RssAnon")?.checked_add(field("VmSwap")?)?,
        peak: field("VmHWM")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_is_read() {
        let status = "Name:\tVmSwap: 9 kB\nVmPeak:\t  999 kB\nVmHWM:\t  300 kB\nVmRSS:\t  280 kB\n\
                      RssAnon:\t  120 kB\nRssFile:\t  100 kB\nRssShmem:\t  60 kB\nVmSwap:\t  8 kB\n";
        let read = of_status(status);
        let (now, peak) = (128 << 10, 300 << 10);
        assert_eq!(read, Some(ProcessMemory { now, peak }));
        assert_eq!(of_status("Name:\ta\nState:\tZ (zombie)\n"), None);
    }
}
