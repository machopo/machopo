use std::process::Command;
use std::sync::mpsc;

use base::memory::{Part, part};
#[cfg(not(miri))]
use base::memory_dump;

#[cfg(not(miri))]
use mimalloc::MiMalloc;

use super::*;

#[global_allocator]
static GLOBAL: Allocator = Allocator;

/// Set in the processes the tests start.
const IN_CHILD: &str = "ALLOCATOR_TEST_CHILD";

/// Runs `test` in a process of its own that keeps a ledger: whether one is
/// kept is settled by a process's first allocation, and a test that reads the
/// sums can't have another's allocations in them. `name` is the test's.
fn with_ledger(name: &str, test: impl FnOnce()) {
    // Miri starts no processes, and runs the tests one at a time. A ledger
    // kept for the tests themselves isn't enough elsewhere: they share it.
    if cfg!(miri) || std::env::var_os(IN_CHILD).is_some() {
        let kept = memory::usage().is_some();
        assert!(kept, "asked for a ledger, and none is kept");
        return test();
    }
    passes_in_child(name, |child| child.env("MACHOPO_MEMORY_PARTS", "1"));
}

/// Runs the test called `name` in a process of its own, started as `with` has
/// it.
fn passes_in_child(name: &str, with: impl FnOnce(&mut Command) -> &mut Command) {
    let mut child = Command::new(std::env::current_exe().expect("this test's executable"));
    child
        .args(["--exact", &format!("tests::{name}"), "--nocapture"])
        .env(IN_CHILD, "1");
    let child = with(&mut child).output().expect("started");
    let said = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && said.contains("1 passed"),
        "{said}{}",
        String::from_utf8_lossy(&child.stderr)
    );
}

fn has(part: Part) -> isize {
    memory::usage().expect("kept").of(part)
}

fn in_part<R>(of: Part, work: impl FnOnce() -> R) -> R {
    let _part = part(of);
    work()
}

#[test]
fn a_block_is_its_parts_until_it_is_freed() {
    with_ledger("a_block_is_its_parts_until_it_is_freed", || {
        let block = in_part(Part::Layout, || vec![7_u8; 1_000]);
        assert_eq!(has(Part::Layout), 1_000);
        // Zeroed blocks are asked for another way.
        let zeroed = in_part(Part::Paint, || vec![0_u64; 50]);
        assert_eq!(has(Part::Paint), 400);
        in_part(Part::Text, || drop(block));
        assert_eq!(has(Part::Layout), 0);
        assert_eq!(has(Part::Text), 0);
        assert!(zeroed.iter().all(|&n| n == 0));
        drop(zeroed);
        assert_eq!(has(Part::Paint), 0);
    });
}

#[test]
fn what_grows_or_shrinks_stays_its_parts() {
    with_ledger("what_grows_or_shrinks_stays_its_parts", || {
        let mut block = in_part(Part::Dom, || Vec::<u8>::with_capacity(10));
        block.extend_from_slice(&[1; 10]);
        in_part(Part::Script, || {
            // Through sizes that stay in place and sizes that move.
            let largest = if cfg!(miri) { 6_000 } else { 3_000_000 };
            for size in [11, 100, 5_000, largest] {
                block.reserve_exact(size - block.len());
                assert_eq!(has(Part::Dom), block.capacity() as isize);
                block.resize(size, 1);
            }
            block.truncate(20);
            block.shrink_to_fit();
        });
        assert_eq!(block.capacity(), 20);
        assert_eq!(has(Part::Dom), 20);
        assert_eq!(has(Part::Script), 0);
        assert_eq!(block, [1; 20]);
    });
}

#[test]
fn blocks_are_aligned_and_their_owners_are_outside_them() {
    with_ledger(
        "blocks_are_aligned_and_their_owners_are_outside_them",
        || {
            #[repr(align(4096))]
            struct Page([u8; 4096]);
            #[repr(align(64))]
            struct Line([u8; 64]);
            let _part = part(Part::Viz);
            let blocks: Vec<(Box<Page>, Box<Line>, Box<u8>)> = (0..100)
                .map(|n| {
                    (
                        Box::new(Page([n; 4096])),
                        Box::new(Line([n; 64])),
                        Box::new(n),
                    )
                })
                .collect();
            for (n, (page, line, byte)) in (0..).zip(&blocks) {
                assert!((&raw const **page).addr().is_multiple_of(4096));
                assert!((&raw const **line).addr().is_multiple_of(64));
                assert!(page.0.iter().chain(&line.0).all(|&b| b == n));
                assert_eq!(**byte, n);
            }
            let row = size_of::<(Box<Page>, Box<Line>, Box<u8>)>();
            assert_eq!(
                has(Part::Viz),
                (100 * (4096 + 64 + 1) + blocks.capacity() * row) as isize
            );
            drop(blocks);
            assert_eq!(has(Part::Viz), 0);
        },
    );
}

#[test]
fn a_block_too_large_to_have_an_owner_is_refused() {
    with_ledger("a_block_too_large_to_have_an_owner_is_refused", || {
        let _part = part(Part::Media);
        // The largest a layout can be, so one byte more isn't one.
        let mut block = Vec::<u8>::new();
        assert!(block.try_reserve_exact(isize::MAX as usize).is_err());
        block.reserve_exact(64);
        assert!(block.try_reserve_exact(isize::MAX as usize).is_err());
        assert_eq!(has(Part::Media), 64);
        let layout = Layout::from_size_align(isize::MAX as usize, 1).expect("a layout");
        // SAFETY: not empty.
        assert!(unsafe { GLOBAL.alloc_zeroed(layout) }.is_null());
        assert_eq!(has(Part::Media), 64);
    });
}

/// A generator of numbers that is the same each time (an LCG).
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, end: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % end
    }
}

/// Threads make blocks for different parts, resize them, hand them to each
/// other, free them and end. What the ledger says then is what is left, to
/// the byte.
#[test]
fn the_ledger_is_exact() {
    const THREADS: usize = 4;
    const STEPS: usize = if cfg!(miri) { 100 } else { 50_000 };
    const PARTS: [Part; 5] = [
        Part::Style,
        Part::Layout,
        Part::Paint,
        Part::Images,
        Part::Network,
    ];
    type Block = (Part, Vec<u8>);

    fn work(seed: u64, to: &[mpsc::Sender<Block>], from: &mpsc::Receiver<Block>) -> Vec<Block> {
        let mut numbers = Numbers(seed);
        let mut kept = Vec::new();
        for _ in 0..STEPS {
            let large = if cfg!(miri) { 1_000 } else { 70_000 };
            let largest = if numbers.below(50) == 0 { large } else { 400 };
            let size = 1 + numbers.below(largest);
            let of = PARTS[numbers.below(PARTS.len())];
            // What holds the block is no part's here.
            let mut block = in_part(of, || {
                if size.is_multiple_of(2) {
                    vec![0; size]
                } else {
                    Vec::with_capacity(size)
                }
            });
            let _part = part(Part::Ui);
            match numbers.below(8) {
                0 => block.reserve_exact(size * 3),
                1 => {
                    block.truncate(size / 2);
                    block.shrink_to(size / 2 + 1);
                }
                _ => {}
            }
            match numbers.below(3) {
                0 => to[numbers.below(to.len())].send((of, block)).expect("sent"),
                1 => kept.push((of, block)),
                _ => drop(block),
            }
            if let Ok(block) = from.try_recv()
                && numbers.below(2) == 0
            {
                kept.push(block);
            }
            if kept.len() > 200 {
                let some = numbers.below(kept.len());
                kept.swap_remove(some);
            }
        }
        kept
    }

    with_ledger("the_ledger_is_exact", || {
        let (senders, receivers): (Vec<_>, Vec<_>) = (0..THREADS).map(|_| mpsc::channel()).unzip();
        let workers: Vec<_> = receivers
            .into_iter()
            .zip(1..)
            .map(|(from, seed)| {
                let to = senders.clone();
                std::thread::spawn(move || (work(seed, &to, &from), from))
            })
            .collect();
        drop(senders);
        // Every one before the first channel is closed: others send to it.
        let ended: Vec<_> = workers
            .into_iter()
            .map(|worker| worker.join().expect("joined"))
            .collect();
        let left: Vec<Block> = ended
            .into_iter()
            .flat_map(|(kept, from)| kept.into_iter().chain(from.try_iter().collect::<Vec<_>>()))
            .collect();
        assert!(left.len() > if cfg!(miri) { 20 } else { 500 });
        for of in PARTS {
            let bytes: usize = left
                .iter()
                .filter(|(part, _)| *part == of)
                .map(|(_, block)| block.capacity())
                .sum();
            assert!(bytes > 0);
            assert_eq!(has(of), bytes as isize, "{of:?}");
        }
        drop(left);
        for of in PARTS {
            assert_eq!(has(of), 0, "{of:?}");
        }
    });
}

/// Without a ledger there is none to read, rather than one of zeros, and a
/// block is the one mimalloc gives for what was asked.
#[test]
#[cfg(not(miri))]
fn without_a_ledger_the_blocks_are_mimallocs() {
    if memory::usage().is_some() {
        // `MACHOPO_MEMORY_PARTS=1` was set for the tests themselves.
        assert!(std::env::var_os(IN_CHILD).is_none());
        return;
    }
    let _part = part(Part::Layout);
    for size in [1, 8, 16, 64, 1_024, 65_536] {
        let layout = Layout::from_size_align(size, 1).expect("a layout");
        // SAFETY: not empty; each is freed once, with the layout it has.
        unsafe {
            let ours = GLOBAL.alloc(layout);
            let theirs = MiMalloc.alloc(layout);
            assert_eq!(MiMalloc.usable_size(ours), MiMalloc.usable_size(theirs));
            let ours = GLOBAL.realloc(ours, layout, size * 2);
            let theirs = MiMalloc.realloc(theirs, layout, size * 2);
            assert_eq!(MiMalloc.usable_size(ours), MiMalloc.usable_size(theirs));
            let layout = Layout::from_size_align(size * 2, 1).expect("a layout");
            GLOBAL.dealloc(ours, layout);
            MiMalloc.dealloc(theirs, layout);
            let zeroed = GLOBAL.alloc_zeroed(layout);
            let theirs = MiMalloc.alloc_zeroed(layout);
            assert_eq!(MiMalloc.usable_size(zeroed), MiMalloc.usable_size(theirs));
            GLOBAL.dealloc(zeroed, layout);
            MiMalloc.dealloc(theirs, layout);
        }
    }
    assert_eq!(memory::usage(), None);
}

/// Only "1" asks for one.
#[test]
#[cfg(not(miri))]
fn another_value_is_no_ledger() {
    const NAME: &str = "tests::without_a_ledger_the_blocks_are_mimallocs";
    for value in ["", "0", "11"] {
        let child = Command::new(std::env::current_exe().expect("this test's executable"))
            .args(["--exact", NAME, "--nocapture"])
            .env("MACHOPO_MEMORY_PARTS", value)
            .env(IN_CHILD, "1")
            .output()
            .expect("started");
        let said = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && said.contains("1 passed"),
            "{said}"
        );
    }
}

/// Linux is not asked for huge pages: a block of a few bytes would take 2 MiB
/// where nothing else is yet, which is so in each process for most sizes.
#[cfg(all(target_os = "linux", not(miri)))]
#[test]
fn no_huge_pages_are_asked_for() {
    let block = std::hint::black_box(Box::new(1_u64));
    let address = std::ptr::from_ref(&*block).addr();
    let smaps = std::fs::read_to_string("/proc/self/smaps").expect("read");
    let has_it = |line: &str| {
        let (start, end) = line.split_once(' ')?.0.split_once('-')?;
        let at = |hex| usize::from_str_radix(hex, 16).ok();
        Some((at(start)?..at(end)?).contains(&address))
    };
    let flags = smaps
        .lines()
        .skip_while(|line| has_it(line) != Some(true))
        .find_map(|line| line.strip_prefix("VmFlags:"))
        .expect("the block's mapping");
    // `hg` is `MADV_HUGEPAGE`'s.
    assert!(flags.split_whitespace().all(|flag| flag != "hg"), "{flags}");
}

/// The first block of a page takes what it needs of the system, and not the
/// page's 4 MiB; but for who starts the process with mimalloc's own variable
/// for it. In processes of their own: other tests' blocks come and go.
#[cfg(windows)]
#[test]
fn a_page_is_committed_as_it_fills() {
    const VARIABLE: &str = "MIMALLOC_PAGE_COMMIT_ON_DEMAND";
    if std::env::var_os(IN_CHILD).is_none() {
        let name = "a_page_is_committed_as_it_fills";
        passes_in_child(name, |child| child.env_remove(VARIABLE));
        return passes_in_child(name, |child| child.env(VARIABLE, "0"));
    }
    let committed = || usage::committed().expect("said");
    // What it says it in has its place from here on.
    committed();
    let before = committed();
    // Of four sizes, whose pages are their own.
    let blocks = [100, 200, 300, 400].map(|kib| vec![1_u8; kib << 10]);
    let more = committed() - before;
    drop(std::hint::black_box(blocks));
    if std::env::var_os(VARIABLE).is_some() {
        assert!(more >= 16 << 20, "{more}");
    } else {
        assert!((1_000 << 10..2 << 20).contains(&more), "{more}");
    }
}

/// What other threads free of a thread's own stays held until the thread gives
/// it back, and then goes to the system at once. In a process of its own: other
/// tests' blocks come and go.
#[cfg(not(miri))]
#[test]
fn a_thread_gives_back_what_others_freed_of_its_own() {
    if std::env::var_os(IN_CHILD).is_none() {
        let name = "a_thread_gives_back_what_others_freed_of_its_own";
        return passes_in_child(name, |child| child);
    }
    const MIB: u64 = 1 << 20;
    let _registered = register_memory_dump_provider();
    let held = || {
        let (done, dump) = mpsc::channel();
        let wait = std::time::Duration::from_secs(60);
        let said = memory_dump::collect_on_thread(wait, move |dump| done.send(dump).unwrap());
        said.unwrap();
        let dump = dump.recv().unwrap();
        dump.of(memory_dump::Source::Rust).held.expect("said")
    };
    // What it says it in has its place from here on.
    held();
    let before = held();
    let (give, given) = mpsc::channel();
    let (go, may_go) = mpsc::channel();
    let (gone, went) = mpsc::channel();
    let owner = std::thread::spawn(move || {
        give.send(vec![vec![1_u8; 16 << 10]; 4 << 10]).unwrap();
        may_go.recv().unwrap();
        collect_thread();
        gone.send(()).unwrap();
        // Ended, it would leave its pages to the others.
        let _ = may_go.recv();
    });
    drop(given.recv().unwrap());
    let freed = held();
    assert!(freed >= before + 50 * MIB, "{freed} {before}");
    go.send(()).unwrap();
    went.recv().unwrap();
    let after = held();
    assert!(after < before + 10 * MIB, "{after} {before}");
    drop(go);
    owner.join().unwrap();
}
