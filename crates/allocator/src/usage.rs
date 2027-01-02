//! What the process's memory is for, as far as the system can tell its mappings
//! apart, and how much its two allocators have, Rust's and C's (Chromium's
//! `base::trace_event::MallocDumpProvider` and the memory maps of
//! `memory_instrumentation`), for the process's memory dumps
//! (`base::memory_dump`).
//!
//! What the allocators hold is more than what is in use: what was freed is kept
//! for a while, and a page with one block in it is held whole. mimalloc can't
//! say how much it holds on macOS and Linux, where what it gives back it goes
//! on counting: the system is asked there. On macOS that knows its memory by a
//! name; on Linux not every kernel keeps names, and mimalloc says which of the
//! mappings are its own.
//! The same look at the mappings tells what nobody in the process could: how
//! much of the shared memory was ever touched, and what the program's own data
//! takes.

use std::sync::Arc;

use base::memory_dump::{self, Amount, Answer, MemoryDumpProvider, Registration, Source};

/// Has what the system and the allocators say in the process's memory dumps
/// until what is returned is dropped. At the process's start, before its
/// sandbox: on Linux the file that says it can't be opened after.
pub fn register_memory_dump_provider() -> Registration {
    memory_dump::register(Arc::new(Provider {
        #[cfg(target_os = "linux")]
        smaps: std::fs::File::open("/proc/self/smaps")
            .ok()
            .map(std::sync::Mutex::new),
    }))
}

struct Provider {
    /// The process's mappings, as the kernel has them each time it is read.
    #[cfg(target_os = "linux")]
    smaps: Option<std::sync::Mutex<std::fs::File>>,
}

/// Bytes of memory, or of what was swapped out of it, by what they are for.
/// `None` where the system doesn't tell them from the rest.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Held {
    rust: Option<u64>,
    malloc: Option<u64>,
    gpu: Option<u64>,
    shared_memory: Option<u64>,
    program: Option<u64>,
}

/// `bytes` more of what `sum` is of.
fn add(sum: &mut Option<u64>, bytes: u64) {
    *sum = Some(sum.unwrap_or(0).saturating_add(bytes));
}

impl MemoryDumpProvider for Provider {
    fn on_memory_dump(&self, answer: Answer) {
        let (held, malloc_in_use) = self.read();
        // What is in use of the others, who has them says: the ledger, where
        // one is kept, whoever maps shared memory, the GPU's driver.
        let only = |held| Amount { in_use: None, held };
        answer.give(&[
            (Source::Rust, only(held.rust)),
            (
                Source::Malloc,
                Amount {
                    in_use: malloc_in_use,
                    held: held.malloc,
                },
            ),
            (Source::Gpu, only(held.gpu)),
            (Source::SharedMemory, only(held.shared_memory)),
            (Source::Program, only(held.program)),
        ]);
    }
}

#[cfg(target_os = "macos")]
impl Provider {
    fn read(&self) -> (Held, Option<u64>) {
        (macos::held(), Some(macos::malloc_in_use()))
    }
}

#[cfg(target_os = "linux")]
impl Provider {
    fn read(&self) -> (Held, Option<u64>) {
        let read = |smaps: &std::sync::Mutex<std::fs::File>| {
            use std::io::Seek as _;
            let mut smaps = smaps
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            smaps.rewind().ok()?;
            // A line at a time: room for all of it would be Rust's memory too,
            // and there only while this looks.
            of_smaps(std::io::BufReader::new(&*smaps), linux::is_rusts).ok()
        };
        let mut held = self.smaps.as_ref().and_then(read).unwrap_or_default();
        let malloc = linux_malloc();
        held.malloc = malloc.held;
        (held, malloc.in_use)
    }
}

#[cfg(windows)]
impl Provider {
    fn read(&self) -> (Held, Option<u64>) {
        let malloc = windows_malloc();
        let held = Held {
            rust: committed(),
            malloc: malloc.held,
            ..windows::of_mappings()
        };
        (held, malloc.in_use)
    }
}

/// The name mimalloc's memory has on macOS, for the system to tell it from the
/// rest: nothing else in the process has this one (V8's has 255). mimalloc's own
/// choice is 100, which is the GPU driver's.
#[cfg(target_os = "macos")]
const RUST_TAG: std::ffi::c_int = 241;

/// mimalloc's `mi_option_page_commit_on_demand`, which `libmimalloc-sys` has no
/// name for: its place in the C enum.
#[cfg(all(windows, not(miri)))]
const PAGE_COMMIT_ON_DEMAND: libmimalloc_sys::mi_option_t = 40;
// Another version may have moved it.
#[cfg(all(windows, not(miri)))]
const _: () = assert!(libmimalloc_sys::_mi_option_last == 47);

/// Sets mimalloc's options. Before its first block: what it has by then stays
/// as it was made.
#[cfg(not(miri))]
pub(crate) fn set_options() {
    #[cfg(target_os = "macos")]
    // SAFETY: it writes one number, which only mimalloc reads, as it asks the
    // system for memory: no other thread is in it yet (E1).
    unsafe {
        libmimalloc_sys::mi_option_set(libmimalloc_sys::mi_option_os_tag, RUST_TAG.into());
    }
    // Windows counts what is committed, touched or not, against what the
    // machine has, and a page of mimalloc's, which each thread has of each
    // size, may be 4 MiB for the one block in it. (The others count what is
    // touched, and mimalloc commits all it has there at once.) The default: the
    // environment's own, `MIMALLOC_PAGE_COMMIT_ON_DEMAND`, goes before it.
    #[cfg(windows)]
    // SAFETY: as above (E1).
    unsafe {
        libmimalloc_sys::mi_option_set_default(PAGE_COMMIT_ON_DEMAND, 1);
    }
}
#[cfg(miri)]
pub(crate) fn set_options() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{c_uchar, c_uint};

    use mach2::kern_return::KERN_SUCCESS;
    use mach2::task::task_info;
    use mach2::task_info::{TASK_VM_INFO, task_vm_info};
    use mach2::traps::mach_task_self;
    use mach2::vm::mach_vm_region_recurse;
    use mach2::vm_region::{SM_SHARED, SM_TRUESHARED, vm_region_submap_info_64};

    use super::{Held, add};

    /// The names the system's `malloc` gives its memory, those of
    /// `<mach/vm_statistics.h>` from `VM_MEMORY_MALLOC` to
    /// `VM_MEMORY_MALLOC_PROB_GUARD` but for the one for other use in between
    /// (`VM_MEMORY_ANALYSIS_TOOL`).
    fn is_malloc(tag: c_uint) -> bool {
        matches!(tag, 1..=9 | 11..=13)
    }

    /// A thread's stack (`VM_MEMORY_STACK`).
    const STACK: c_uint = 30;

    /// Whether the memory is one for all who map it, not a copy of each's.
    fn is_shared(share_mode: c_uchar) -> bool {
        matches!(share_mode, SM_SHARED | SM_TRUESHARED)
    }

    pub(super) fn held() -> Held {
        Held {
            gpu: gpu(),
            ..of_mappings().unwrap_or_default()
        }
    }

    /// Looks at each of the process's mappings. `None` if the system doesn't
    /// say how long a page is.
    fn of_mappings() -> Option<Held> {
        // SAFETY: it only answers.
        let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
        let mut held = Held::default();
        let mut address = 0;
        loop {
            let mut size = 0;
            // Not into what is mapped as one for every process (the system's
            // libraries): none of it is an allocator's.
            let mut depth = 0;
            let mut info = vm_region_submap_info_64::default();
            let mut count = vm_region_submap_info_64::count();
            // SAFETY: the five are locals the call reads and writes, alive
            // for it; `count` is how many words `info` has, which it writes no
            // more than. It reads this process's map alone.
            let result = unsafe {
                mach_vm_region_recurse(
                    mach_task_self(),
                    &raw mut address,
                    &raw mut size,
                    &raw mut depth,
                    (&raw mut info).cast(),
                    &raw mut count,
                )
            };
            // Past the last.
            if result != KERN_SUCCESS {
                return Some(held);
            }
            // Those written, as the process's total counts them: one that was
            // given back, for the system to take when it will, is resident.
            let pages = u64::from(info.pages_dirtied).saturating_add(info.pages_swapped_out.into());
            let bytes = pages.saturating_mul(page);
            let (tag, is_file) = (info.user_tag, info.external_pager != 0);
            // Of a file, what was written to a copy of it: the data of the
            // program and its libraries. What is written to the file itself
            // is no memory of the process's.
            let is_copy = is_file && info.shadow_depth > 0;
            if tag == super::RUST_TAG.unsigned_abs() {
                add(&mut held.rust, bytes);
            } else if is_malloc(tag) {
                add(&mut held.malloc, bytes);
            } else if tag == STACK || is_copy {
                add(&mut held.program, bytes);
            } else if tag == 0 && is_shared(info.share_mode) && !is_file {
                // (The GPU's is shared with its driver, and has its names.)
                add(&mut held.shared_memory, bytes);
            }
            let Some(next) = address.checked_add(size.max(1)) else {
                return Some(held);
            };
            address = next;
        }
    }

    /// What of the process's total the system says is for the GPU and for the
    /// pictures it is given, whether or not the process has it mapped: buffers
    /// and textures, what the driver keeps, and surfaces (`IOSurface`), which
    /// the system counts as purgeable memory in use. Nothing else of ours is
    /// purgeable.
    fn gpu() -> Option<u64> {
        /// How long the call's answer may be, in its words.
        const WORDS: usize = size_of::<task_vm_info>() / size_of::<c_uint>();
        let mut info = task_vm_info::default();
        let mut count = c_uint::try_from(WORDS).ok()?;
        // SAFETY: `info` is alive for the call, which writes no more words than
        // `count` says it has; it reads of this process alone.
        let result = unsafe {
            task_info(
                mach_task_self(),
                TASK_VM_INFO,
                (&raw mut info).cast(),
                &raw mut count,
            )
        };
        if result != KERN_SUCCESS {
            return None;
        }
        // An older system writes fewer words, and the rest are zero.
        [
            info.ledger_tag_graphics_footprint,
            info.ledger_tag_graphics_footprint_compressed,
            info.ledger_tag_media_footprint,
            info.ledger_tag_media_footprint_compressed,
            info.ledger_purgeable_nonvolatile,
            info.ledger_purgeable_novolatile_compressed,
        ]
        .into_iter()
        .map(|bytes| u64::try_from(bytes).unwrap_or(0))
        .reduce(u64::saturating_add)
    }

    pub(super) fn malloc_in_use() -> u64 {
        let mut statistics = libc::malloc_statistics_t {
            blocks_in_use: 0,
            size_in_use: 0,
            max_size_in_use: 0,
            size_allocated: 0,
        };
        // SAFETY: it writes `statistics`, alive for the call; no zone asks for
        // all of them together.
        unsafe { libc::malloc_zone_statistics(std::ptr::null_mut(), &raw mut statistics) };
        u64::try_from(statistics.size_in_use).unwrap_or(u64::MAX)
    }
}

#[cfg(windows)]
mod windows {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_IMAGE, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_READWRITE,
        PAGE_WRITECOMBINE, PAGE_WRITECOPY, VirtualQuery,
    };

    use super::{Held, add};

    /// Looks at each of the process's mappings, which have no names: what they
    /// are for shows in how they were made (Firefox's
    /// `WindowsAddressSpaceReporter` goes by the same). All that is committed
    /// counts, written or not, as it does in the process's total.
    pub(super) fn of_mappings() -> Held {
        let mut held = Held {
            gpu: Some(0),
            program: Some(0),
            ..Held::default()
        };
        // Where the last that had a guard page starts.
        let mut stack = std::ptr::null_mut();
        let mut address = 0;
        loop {
            let mut region = MEMORY_BASIC_INFORMATION::default();
            // SAFETY: it reads nothing at `address`, and writes `region`,
            // alive for the call, which is as long as it is told.
            let written = unsafe {
                VirtualQuery(
                    std::ptr::without_provenance(address),
                    &raw mut region,
                    size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            // Past the last.
            if written == 0 {
                return held;
            }
            let has = |protection: u32| region.Protect & protection != 0;
            let bytes = u64::try_from(region.RegionSize).unwrap_or(u64::MAX);
            match region.Type {
                _ if region.State != MEM_COMMIT => {}
                // The data of the program and its libraries, which has a place
                // as the process's own from when it is mapped.
                MEM_IMAGE if has(PAGE_READWRITE | PAGE_WRITECOPY) => add(&mut held.program, bytes),
                // Only what a GPU reads as the CPU writes it is made so, by its
                // driver.
                MEM_PRIVATE if has(PAGE_WRITECOMBINE) => add(&mut held.gpu, bytes),
                // A thread's stack: it grows down into its guard page.
                MEM_PRIVATE if has(PAGE_GUARD) || region.AllocationBase == stack => {
                    stack = region.AllocationBase;
                    add(&mut held.program, bytes);
                }
                _ => {}
            }
            let Some(next) = address.checked_add(region.RegionSize.max(1)) else {
                return held;
            };
            address = next;
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::ops::Range;

    /// How mimalloc divides its memory (`MI_ARENA_SLICE_SIZE`): a page of its
    /// is some of these, and it knows of each whose it is.
    const SLICE: usize = 64 << 10;

    /// Whether mimalloc has blocks at any of these addresses, which are one
    /// mapping's. It asks for a GiB at once and keeps it apart from others'
    /// mappings, so one with any of its blocks is all its.
    pub(super) fn is_rusts(addresses: Range<usize>) -> bool {
        addresses.step_by(SLICE).any(|address| {
            // SAFETY: it looks the address up in a table of mimalloc's own,
            // which is there as long as the process, and reads nothing at it.
            unsafe { libmimalloc_sys::mi_is_in_heap_region(std::ptr::without_provenance(address)) }
        })
    }
}

/// glibc's, all its arenas' and its large blocks'.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn linux_malloc() -> Amount {
    // SAFETY: it only answers, taking each arena's lock as it does.
    let info = unsafe { libc::mallinfo2() };
    let sum = |one: usize, other: usize| u64::try_from(one.saturating_add(other)).ok();
    Amount {
        in_use: sum(info.uordblks, info.hblkhd),
        held: sum(info.arena, info.hblkhd),
    }
}
/// Another C library doesn't say.
#[cfg(all(target_os = "linux", not(target_env = "gnu")))]
fn linux_malloc() -> Amount {
    Amount::default()
}

/// The process's heap, which C's `malloc` is over.
#[cfg(windows)]
fn windows_malloc() -> Amount {
    use windows_sys::Win32::System::Memory::{GetProcessHeap, HEAP_SUMMARY, HeapSummary};
    let mut summary = HEAP_SUMMARY {
        cb: u32::try_from(size_of::<HEAP_SUMMARY>()).unwrap_or(0),
        ..Default::default()
    };
    // SAFETY: the process's heap is there for as long as the process;
    // `summary` is alive for the call, which writes it, and says how long it
    // is.
    let done = unsafe { HeapSummary(GetProcessHeap(), 0, &raw mut summary) };
    if done == 0 {
        return Amount::default();
    }
    Amount {
        in_use: u64::try_from(summary.cbAllocated).ok(),
        held: u64::try_from(summary.cbCommitted).ok(),
    }
}

/// What mimalloc says it has committed: on Windows, what it holds. (On Linux it
/// isn't, and asking makes a system call, `getrusage`, that a process in its
/// sandbox ends by.)
#[cfg(any(all(test, not(miri)), windows))]
pub(crate) fn committed() -> Option<u64> {
    let statistics = mimalloc::MiMalloc::stats_json().ok()?;
    committed_of(statistics.to_str().ok()?)
}

/// The `current` of the `committed` of mimalloc's statistics, which are JSON.
#[cfg(any(all(test, not(miri)), windows))]
fn committed_of(statistics: &str) -> Option<u64> {
    let (_, after) = statistics.split_once("\"committed\"")?;
    let (committed, _) = after.split_once('}')?;
    let (_, current) = committed.split_once("\"current\"")?;
    let current = current.trim_start_matches([':', ' ']);
    let end = current
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(current.len());
    current.get(..end)?.parse().ok()
}

/// Whose a mapping of `smaps` is.
#[cfg(any(all(test, not(miri)), target_os = "linux"))]
enum Mapping {
    Rust,
    SharedMemory,
    Program,
    /// An allocator's, or some library's: at these addresses.
    Unnamed(std::ops::Range<usize>),
    /// Nobody's who is asked here. (C's `malloc` can tell itself what it has.)
    Other,
}

#[cfg(any(all(test, not(miri)), target_os = "linux"))]
impl Mapping {
    /// By the line a mapping begins with, whose first word is `addresses`:
    /// `7f00-7f01 rw-p 0 00:00 0   name`.
    fn new(addresses: &str, rest: &str) -> Self {
        let name = (0..4).fold(rest, |rest, _| {
            rest.trim_start()
                .split_once(' ')
                .map_or("", |(_, rest)| rest)
        });
        let name = name.trim();
        if name.starts_with("/memfd:") {
            Self::SharedMemory
        } else if name.starts_with('/')
            || name == "[stack]"
            || name.starts_with("[anon: glibc: pthread stack")
        {
            // Of a file, what is anonymous is a copy, made as it was written:
            // the data of the program and its libraries.
            Self::Program
        } else if name.is_empty() || name.starts_with("[anon:") {
            // Who made it may have named it, where the kernel keeps that
            // (`CONFIG_ANON_VMA_NAME`); the same is asked where it doesn't.
            let address = |hex| usize::from_str_radix(hex, 16).ok();
            addresses
                .split_once('-')
                .and_then(|(start, end)| Some(Self::Unnamed(address(start)?..address(end)?)))
                .unwrap_or(Self::Other)
        } else {
            Self::Other
        }
    }
}

/// What the mappings in `smaps` (Linux's `/proc/self/smaps`) have. `is_rusts`
/// says whether the addresses of one that has no name of its own are mimalloc's.
#[cfg(any(all(test, not(miri)), target_os = "linux"))]
fn of_smaps(
    mut smaps: impl std::io::BufRead,
    is_rusts: impl Fn(std::ops::Range<usize>) -> bool,
) -> std::io::Result<Held> {
    let mut held = Held::default();
    let mut mapping = Mapping::Other;
    let mut line = String::new();
    loop {
        line.clear();
        if smaps.read_line(&mut line)? == 0 {
            return Ok(held);
        }
        let Some((key, value)) = line.split_once(' ') else {
            continue;
        };
        // `Anonymous:   64 kB` tells of the mapping whose line was the last
        // that began with its addresses.
        let Some(key) = key.strip_suffix(':') else {
            mapping = Mapping::new(key, value);
            continue;
        };
        let of_memory = match mapping {
            Mapping::Other => continue,
            Mapping::SharedMemory => "Rss",
            Mapping::Rust | Mapping::Program | Mapping::Unnamed(_) => "Anonymous",
        };
        if key != of_memory && key != "Swap" {
            continue;
        }
        let kib = value.trim().strip_suffix(" kB").map(str::parse::<u64>);
        let Some(Ok(kib)) = kib else {
            continue;
        };
        // Asked of those alone that have anything: V8 and the DOM's heap
        // reserve a great many addresses.
        if let Mapping::Unnamed(addresses) = &mapping {
            if kib == 0 {
                continue;
            }
            mapping = if is_rusts(addresses.clone()) {
                Mapping::Rust
            } else {
                Mapping::Other
            };
        }
        let sum = match mapping {
            Mapping::Rust => &mut held.rust,
            Mapping::SharedMemory => &mut held.shared_memory,
            Mapping::Program => &mut held.program,
            Mapping::Unnamed(_) | Mapping::Other => continue,
        };
        add(sum, kib.saturating_mul(1024));
    }
}

#[cfg(all(test, not(miri)))]
mod tests {
    use std::sync::{OnceLock, mpsc};
    use std::time::{Duration, Instant};

    use base::memory_dump::ProcessMemoryDump;

    use super::*;

    const MIB: u64 = 1 << 20;

    fn dump() -> ProcessMemoryDump {
        // Once for all the tests: with two, all there is is said twice.
        static REGISTERED: OnceLock<Registration> = OnceLock::new();
        REGISTERED.get_or_init(register_memory_dump_provider);
        let (done, dump) = mpsc::channel();
        memory_dump::collect_on_thread(Duration::from_secs(60), move |dump| {
            done.send(dump).expect("waited for");
        })
        .expect("a thread");
        dump.recv().expect("told")
    }

    fn held(source: Source) -> u64 {
        dump().of(source).held.expect("said")
    }

    /// Each allocator's memory is its own, and what it gives back isn't held
    /// any more. (Other tests allocate meanwhile, but far less: the margins are
    /// for theirs.)
    #[test]
    fn what_is_held_follows_what_is_used() {
        let (rust, malloc) = (held(Source::Rust), held(Source::Malloc));

        let mut block = vec![1_u8; 256 << 20];
        std::hint::black_box(&mut block);
        assert!(held(Source::Rust) >= rust + 250 * MIB);
        assert!(held(Source::Malloc) < malloc + 50 * MIB);
        drop(block);
        // It is kept for a while for who asks next, and held until then. Only
        // one thread gives back at a time: while another does, this one's call
        // does nothing, and is made again.
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            // SAFETY: any thread may, at any time.
            unsafe { libmimalloc_sys::mi_collect(true) };
            let after = held(Source::Rust);
            if after < rust + 50 * MIB {
                break;
            }
            assert!(Instant::now() < deadline, "{after} {rust}");
        }

        let size = 256 << 20;
        // SAFETY: a block of `size` bytes, all written, and freed once.
        let dump = unsafe {
            let block = libc::malloc(size);
            assert!(!block.is_null());
            libc::memset(block, 1, size);
            std::hint::black_box(block);
            let dump = dump();
            libc::free(block);
            dump
        };
        let after = dump.of(Source::Rust).held.expect("said");
        assert!(after < rust + 50 * MIB, "{after} {rust}");
        let in_use = dump.of(Source::Malloc);
        assert!(in_use.held.expect("said") >= malloc + 250 * MIB);
        assert!(in_use.in_use.expect("said") >= 250 * MIB);
        // (The system's may keep it, and then holds it still.)
        let now = self::dump().of(Source::Malloc).in_use.expect("said");
        assert!(now < 50 * MIB, "{now}");

        // Here, and not a test of its own: it would be too much beside this.
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        what_any_thread_has_of_malloc_counts();
    }

    /// Small blocks are in the arena of the thread that asked for them, which
    /// isn't the program's first.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    fn what_any_thread_has_of_malloc_counts() {
        let before = dump().of(Source::Malloc);
        // SAFETY: new blocks, all written.
        let blocks: Vec<_> = std::iter::repeat_with(|| unsafe {
            let block = libc::malloc(1000);
            assert!(!block.is_null());
            libc::memset(block, 1, 1000)
        })
        .take(64 << 10)
        .collect();
        let after = dump().of(Source::Malloc);
        for block in blocks {
            // SAFETY: each was made above, and is freed once.
            unsafe { libc::free(block) };
        }
        let more = |of: fn(Amount) -> Option<u64>| {
            of(after)
                .expect("said")
                .saturating_sub(of(before).expect("said"))
        };
        assert!(
            more(|amount| amount.in_use) >= 50 * MIB,
            "{before:?} to {after:?}"
        );
        assert!(
            more(|amount| amount.held) >= 50 * MIB,
            "{before:?} to {after:?}"
        );
    }

    /// Maps `len` bytes, of `file` if there is one.
    #[cfg(unix)]
    fn map(len: usize, flags: libc::c_int, file: libc::c_int) -> *mut u8 {
        let protection = libc::PROT_READ | libc::PROT_WRITE;
        // SAFETY: a new mapping, in place of none.
        let mapped = unsafe { libc::mmap(std::ptr::null_mut(), len, protection, flags, file, 0) };
        assert_ne!(mapped, libc::MAP_FAILED);
        mapped.cast()
    }

    /// How much there is of the program's, by a thread that has used 8 MiB of
    /// its stack.
    #[inline(never)]
    fn with_stack_used() -> u64 {
        let mut used = [0_u8; 8 << 20];
        used.fill(1);
        std::hint::black_box(&mut used);
        held(Source::Program)
    }

    /// Writes a byte to each page of the first `len` bytes of `mapped`, which
    /// has more.
    #[cfg(unix)]
    fn write_pages(mapped: *mut u8, len: usize) {
        for at in (0..len).step_by(4096) {
            // SAFETY: inside of a mapping of the test's alone, still there.
            unsafe { mapped.add(at).write_volatile(1) };
        }
    }

    /// What is written of a file mapped for the process alone is its own copy,
    /// as its program's data is; what is only read isn't. And a thread's stack
    /// is, as far down as it was used (without optimization, by two of the
    /// array).
    #[cfg(unix)]
    #[test]
    fn what_is_written_of_a_mapped_file_and_of_stacks_is_the_programs() {
        use std::os::fd::AsRawFd as _;
        let (len, written) = (4 << 20, 3 << 20);
        let path = std::env::temp_dir().join(format!("machopo-usage-{}", std::process::id()));
        std::fs::write(&path, vec![2; len]).expect("room for it");
        let program = std::fs::File::options().read(true).write(true).open(&path);
        let program = program.expect("just written");
        std::fs::remove_file(&path).expect("its file stays as long as it is open");
        let before = held(Source::Program);
        let file = map(len, libc::MAP_PRIVATE, program.as_raw_fd());
        for at in (0..len).step_by(4096) {
            // SAFETY: inside of the mapping, which is there until it is
            // unmapped below.
            std::hint::black_box(unsafe { file.add(at).read_volatile() });
        }
        let read = held(Source::Program);
        assert!(read < before + MIB, "{before} to {read}");
        write_pages(file, written);
        let after = held(Source::Program);
        // (Other tests' threads come and go.)
        assert!(after >= before + 2 * MIB, "{before} to {after}");
        assert!(after < before + 4 * MIB, "{before} to {after}");
        // SAFETY: the whole mapping, once.
        assert_eq!(unsafe { libc::munmap(file.cast(), len) }, 0);

        // What is written to the file itself is the file's, no one's memory.
        let file = map(len, libc::MAP_SHARED, program.as_raw_fd());
        write_pages(file, len);
        let after = held(Source::Program);
        assert!(after < before + 2 * MIB, "{before} to {after}");
        // SAFETY: as above.
        assert_eq!(unsafe { libc::munmap(file.cast(), len) }, 0);

        // glibc's have had a name for some versions only.
        if cfg!(target_os = "macos") {
            let thread = std::thread::Builder::new().stack_size(32 << 20);
            let after = thread.spawn(with_stack_used).expect("a thread");
            let after = after.join().expect("it only looks");
            assert!(after >= before + 7 * MIB, "{before} to {after}");
            assert!(after <= before + 33 * MIB, "{before} to {after}");
        }
    }

    /// `len` bytes at a new address, `state` of them.
    #[cfg(windows)]
    fn made(len: usize, state: u32, protection: u32) -> *mut std::ffi::c_void {
        use windows_sys::Win32::System::Memory::{MEM_RESERVE, VirtualAlloc};
        // SAFETY: new memory, in place of none.
        let made = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | state, protection) };
        assert!(!made.is_null());
        made
    }

    #[cfg(windows)]
    fn free(made: *mut std::ffi::c_void) {
        use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
        // SAFETY: the whole of what `made` gave, once.
        assert_ne!(unsafe { VirtualFree(made, 0, MEM_RELEASE) }, 0);
    }

    /// All of an executable's data that can be written, and it still once some
    /// is; no other memory; and of a thread's stack, what was used.
    #[cfg(windows)]
    #[test]
    fn the_executables_data_and_the_stacks_are_the_programs() {
        use std::sync::atomic::{AtomicU8, Ordering};
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, PAGE_GUARD, PAGE_READWRITE, VirtualAlloc,
        };
        const LEN: usize = 32 << 20;
        static DATA: [AtomicU8; LEN] = [const { AtomicU8::new(0) }; LEN];
        // (Nobody reads it: without this there is none.)
        let data = std::hint::black_box(&DATA);
        let before = held(Source::Program);
        // Their code is no one's own.
        assert!((32 * MIB..36 * MIB).contains(&before), "{before}");
        for page in data[..LEN / 2].iter().step_by(4096) {
            page.store(1, Ordering::Relaxed);
        }
        let after = held(Source::Program);
        // (Other tests' threads come and go.)
        let about = before - 4 * MIB..before + 4 * MIB;
        assert!(about.contains(&after), "{before} to {after}");

        let other = made(LEN, MEM_COMMIT, PAGE_READWRITE);
        // Like a stack, but for nothing past its guard page.
        let unused = made(LEN, 0, PAGE_READWRITE);
        // SAFETY: a page of it, which stays as long as it.
        let guard = unsafe { VirtualAlloc(unused, 4096, MEM_COMMIT, PAGE_READWRITE | PAGE_GUARD) };
        assert!(!guard.is_null());
        let after = held(Source::Program);
        free(other);
        free(unused);
        assert!(about.contains(&after), "{before} to {after}");

        let thread = std::thread::Builder::new().stack_size(32 << 20);
        let after = thread.spawn(with_stack_used).expect("a thread");
        let after = after.join().expect("it only looks");
        assert!(after >= before + 7 * MIB, "{before} to {after}");
        assert!(after <= before + 12 * MIB, "{before} to {after}");
    }

    /// What a driver has in the process for its GPU to read, which a test can
    /// have without one.
    #[cfg(windows)]
    #[test]
    fn what_is_written_for_the_gpu_to_read_is_the_gpus() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, PAGE_READWRITE, PAGE_WRITECOMBINE};
        let before = held(Source::Gpu);
        let len = 24 << 20;
        let protection = PAGE_READWRITE | PAGE_WRITECOMBINE;
        let committed = made(len, MEM_COMMIT, protection);
        // Only addresses, which take up nothing.
        let reserved = made(len, 0, protection);
        let after = held(Source::Gpu);
        assert_eq!(after - before, 24 * MIB);
        free(committed);
        free(reserved);
        assert_eq!(held(Source::Gpu), before);
    }

    /// Memory another process could have too, `len` bytes of it, as `ipc` makes
    /// it.
    #[cfg(target_os = "macos")]
    fn shared(len: usize) -> *mut u8 {
        use mach2::kern_return::KERN_SUCCESS;
        use mach2::traps::mach_task_self;
        use mach2::vm::{mach_make_memory_entry_64, mach_vm_map};
        const MAP_MEM_NAMED_CREATE: libc::c_int = 0x02_0000;
        let len = u64::try_from(len).expect("short");
        let (mut size, mut entry, mut address) = (len, 0, 0);
        // SAFETY: new memory and a new mapping of it; the locals are alive for
        // the calls that write them. The entry stays for as long as the test.
        unsafe {
            let access = libc::PROT_READ | libc::PROT_WRITE;
            let made = mach_make_memory_entry_64(
                mach_task_self(),
                &raw mut size,
                0,
                MAP_MEM_NAMED_CREATE | access,
                &raw mut entry,
                0,
            );
            assert_eq!(made, KERN_SUCCESS);
            let anywhere = mach2::vm_statistics::VM_FLAGS_ANYWHERE;
            let mapped = mach_vm_map(
                mach_task_self(),
                &raw mut address,
                len,
                0,
                anywhere,
                entry,
                0,
                0,
                access,
                access,
                mach2::vm_inherit::VM_INHERIT_NONE,
            );
            assert_eq!(mapped, KERN_SUCCESS);
        }
        std::ptr::with_exposed_provenance_mut(usize::try_from(address).expect("an address"))
    }

    #[cfg(target_os = "linux")]
    fn shared(len: usize) -> *mut u8 {
        // SAFETY: a new file, which stays for as long as the test.
        let file = unsafe {
            let file = libc::memfd_create(c"machopo-test".as_ptr(), libc::MFD_CLOEXEC);
            let long = libc::off_t::try_from(len).expect("short");
            assert_eq!(libc::ftruncate(file, long), 0);
            file
        };
        map(len, libc::MAP_SHARED, file)
    }

    /// As much as was touched of it, not as much as was mapped.
    #[cfg(unix)]
    #[test]
    fn shared_memory_is_held_once_it_is_touched() {
        let len = 64 << 20;
        let mapped = shared(len);
        assert!(held(Source::SharedMemory) < MIB);
        write_pages(mapped, len / 2);
        let held = held(Source::SharedMemory);
        assert!((32 * MIB..33 * MIB).contains(&held), "{held}");
    }

    /// Surfaces are purgeable memory, which a test can have without the GPU.
    #[cfg(target_os = "macos")]
    #[test]
    fn what_a_surface_is_made_of_is_the_gpus() {
        const VM_FLAGS_PURGABLE: libc::c_int = 2;
        let len = 24 << 20;
        let before = held(Source::Gpu);
        let mut address = 0;
        // SAFETY: a new mapping, whose address the call writes.
        let made = unsafe {
            mach2::vm::mach_vm_allocate(
                mach2::traps::mach_task_self(),
                &raw mut address,
                24 * MIB,
                mach2::vm_statistics::VM_FLAGS_ANYWHERE | VM_FLAGS_PURGABLE,
            )
        };
        assert_eq!(made, mach2::kern_return::KERN_SUCCESS);
        let address = usize::try_from(address).expect("an address");
        write_pages(std::ptr::with_exposed_provenance_mut(address), len);
        let after = held(Source::Gpu);
        assert_eq!(after - before, 24 * MIB);
    }

    #[test]
    fn mimalloc_says_what_it_committed() {
        let block = vec![1_u8; 8 << 20];
        std::hint::black_box(&block);
        let committed = committed().expect("said");
        assert!((8 * MIB..1 << 40).contains(&committed), "{committed}");
    }

    #[test]
    fn the_committed_bytes_are_those_now() {
        let statistics = r#"{ "page_committed": { "total": 1, "peak": 2, "current": 3 },
            "committed": { "total": 10, "peak": 20, "current": 30 }, "reset": { "current": 4 } }"#;
        assert_eq!(committed_of(statistics), Some(30));
        assert_eq!(committed_of(r#"{ "committed": { "total": 10 } }"#), None);
        assert_eq!(committed_of("{}"), None);
    }

    /// What has no name is Rust's where its addresses are said to be, whether
    /// or not the kernel keeps the name mimalloc gave it.
    #[test]
    fn the_mappings_of_each_are_added_up() {
        let smaps = "\
20000000000-20000100000 rw-p 00000000 00:00 0                            [anon:mimalloc]
Size:               1024 kB
Rss:                 100 kB
Anonymous:            60 kB
SwapPss:               1 kB
Swap:                  4 kB
VmFlags: rd wr mr mw me ac
20000200000-20000300000 rw-p 00000000 00:00 0
Anonymous:             8 kB
Swap:                  0 kB
20000400000-20000500000 rw-p 00000000 00:00 0
Anonymous:             0 kB
Swap:                 16 kB
7f0000100000-7f0000200000 rw-p 00000000 00:00 0
Anonymous:           500 kB
Swap:                500 kB
7f0000200000-7f0000300000 r-xp 00000000 08:01 12   /usr/lib/a library [anon:mimalloc].so
Anonymous:           500 kB
7f0000300000-7f0000380000 rw-p 00000000 00:00 0                          [anon: glibc: pthread stack: 7]
Anonymous:            32 kB
7f0000400000-7f0000500000 rw-s 00000000 00:01 7                          /memfd:machopo-region (deleted)
Rss:                  12 kB
Anonymous:             0 kB
Swap:                  2 kB
7f0000600000-7f0000700000 rw-p 00000000 00:00 0                          [heap]
Anonymous:           700 kB
7ffc00000000-7ffc00100000 rw-p 00000000 00:00 0                          [stack]
Rss:                  40 kB
Anonymous:            36 kB
7ffc00200000-7ffc00201000 r-xp 00000000 00:00 0                          [vdso]
Anonymous:             4 kB
";
        let kib = |kib: u64| Some(kib * 1024);
        let asked = std::cell::RefCell::new(Vec::new());
        let held = of_smaps(smaps.as_bytes(), |addresses| {
            asked.borrow_mut().push(addresses.clone());
            addresses.start < 1 << 42
        });
        assert_eq!(
            held.expect("it is all there"),
            Held {
                rust: kib(88),
                malloc: None,
                gpu: None,
                shared_memory: kib(14),
                program: kib(568),
            }
        );
        let each = |start: usize| start..start + (1 << 20);
        assert_eq!(
            *asked.borrow(),
            [
                each(0x200_0000_0000),
                each(0x200_0020_0000),
                each(0x200_0040_0000),
                each(0x7f00_0010_0000)
            ]
        );
        // With nothing in memory there is nothing to ask of.
        let (empty, _) = smaps.split_once("Rss").expect("a line of it");
        let empty = format!("{empty}Anonymous:             0 kB\nSwap:                  0 kB\n");
        let held = of_smaps(empty.as_bytes(), |_| panic!("asked"));
        assert_eq!(held.expect("it is all there"), Held::default());
    }
}
