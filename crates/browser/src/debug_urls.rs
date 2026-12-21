//! URLs that do something instead of loading a page
//! (`//content/browser/renderer_host/debug_urls.cc`): typed in the address
//! field, they act in the browser and nothing is navigated.

/// What a debug URL does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DebugUrl {
    /// `about:gpucrash`: the GPU process crashes (`chrome://gpucrash`), and
    /// another is started in its place. With Viz as the browser's threads
    /// there is none, and nothing is done.
    GpuCrash,
    /// `about:gpuhang`: the GPU process's `CrGpuMain` hangs
    /// (`chrome://gpuhang`), its watchdog ends it, and another is started
    /// in its place. With Viz as the browser's threads nothing would end
    /// it, and nothing is done.
    GpuHang,
    /// `about:gpulost`: Viz loses its GPU device, as a driver reset would,
    /// and takes another (Chromium has no such URL).
    GpuLost,
    /// `about:crash`: the tab's renderer crashes, which shows its sad tab.
    /// A renderer process ends itself abnormally (`chrome://crash`); one
    /// that is this process's threads can't (a thread unwinding through V8
    /// can't), and is ended from here (like `chrome://kill`).
    Crash,
}

/// `IsDebugURL`: what `url` does, if it is a debug URL.
pub(crate) fn debug_url(url: &str) -> Option<DebugUrl> {
    match url {
        "about:gpucrash" => Some(DebugUrl::GpuCrash),
        "about:gpuhang" => Some(DebugUrl::GpuHang),
        "about:gpulost" => Some(DebugUrl::GpuLost),
        "about:crash" => Some(DebugUrl::Crash),
        _ => None,
    }
}
