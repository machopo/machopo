//! What the process has used, and which DLLs and threads are in it.
use windows::Win32::Foundation::{FILETIME, HMODULE};
use windows::Win32::System::ProcessStatus::{EnumProcessModules, GetModuleBaseNameW, GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread, GetProcessTimes};
use windows::Win32::System::WindowsProgramming::{QueryProcessCycleTime, QueryThreadCycleTime};

/// CPU time used, in milliseconds, by the cycles its threads ran: the times the system keeps are in steps of 15.6 ms.
pub fn cpu() -> f64 {
    static PER_MS: std::sync::LazyLock<f64> = std::sync::LazyLock::new(|| {
        let of_thread = || { let mut n = 0; unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut n) }.unwrap(); n };
        let (from, t) = (of_thread(), std::time::Instant::now());
        while t.elapsed().as_millis() < 30 {}
        (of_thread() - from) as f64 / t.elapsed().as_secs_f64() / 1000.0
    });
    let per_ms = *PER_MS;
    let mut n = 0;
    unsafe { QueryProcessCycleTime(GetCurrentProcess(), &mut n) }.unwrap();
    n as f64 / per_ms
}

/// As the system keeps it.
pub fn ticks() -> f64 {
    let mut t = [FILETIME::default(); 4];
    let [a, b, kernel, user] = &mut t;
    unsafe { GetProcessTimes(GetCurrentProcess(), a, b, kernel, user) }.unwrap();
    let ms = |t: &FILETIME| ((u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)) as f64 / 10_000.0;
    ms(kernel) + ms(user)
}

/// Private bytes, in MiB: now, and at most so far.
pub fn private() -> f64 { counters().PrivateUsage as f64 / 1048576.0 }
pub fn most() -> f64 { counters().PeakPagefileUsage as f64 / 1048576.0 }

fn counters() -> PROCESS_MEMORY_COUNTERS_EX {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = size_of_val(&counters) as u32;
    unsafe { GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(), size) }.unwrap();
    counters
}

pub fn modules() -> std::collections::BTreeSet<String> {
    let mut found = vec![HMODULE::default(); 1024];
    let mut needed = 0;
    unsafe { EnumProcessModules(GetCurrentProcess(), found.as_mut_ptr(), (found.len() * size_of::<HMODULE>()) as u32, &mut needed) }.unwrap();
    found.truncate(needed as usize / size_of::<HMODULE>());
    found.into_iter().map(|module| {
        let mut name = [0u16; 260];
        let n = unsafe { GetModuleBaseNameW(GetCurrentProcess(), Some(module), &mut name) };
        String::from_utf16_lossy(&name[..n as usize]).to_lowercase()
    }).collect()
}
