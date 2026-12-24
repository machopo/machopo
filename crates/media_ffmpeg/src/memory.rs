//! Where the memory of FFmpeg's pictures comes from: the platform's `malloc`.

/// Has a picture's memory go back to the system as it is freed, from now on and in
/// the whole process.
///
/// glibc has the system map each block that is large, and unmap it. But whenever
/// one is freed it takes as large only what is larger than that, up to 32 MiB, and
/// keeps the others in its heap, which seldom shrinks: of the memory of decoders
/// that are gone, most would stay for as long as the process does. Told what is
/// large it leaves that as it is.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(crate) fn give_large_blocks_back() {
    /// As much as it starts with.
    const LARGE: std::ffi::c_int = 128 << 10;

    // SAFETY: it sets two numbers of glibc's own, the ones that its `free` changes and
    // reads in any thread and with nothing locked, and which only say where the next
    // block comes from.
    unsafe { libc::mallopt(libc::M_MMAP_THRESHOLD, LARGE) };
}

/// The others do of themselves.
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub(crate) fn give_large_blocks_back() {}
