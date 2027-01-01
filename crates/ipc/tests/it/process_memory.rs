//! How much memory a process has, as another is told: the test starts itself
//! again as a child (this file's `child`), which takes memory and gives it
//! back as it is told to.

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Command, Stdio};

use ipc::platform::process_memory;

const ROLE: &str = "MACHOPO_IPC_PROCESS_MEMORY_CHILD";
const MIB: u64 = 1 << 20;
const TAKES: u64 = 128 * MIB;

#[test]
fn another_process_memory_is_told_as_it_goes_up_and_down() {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "process_memory::child", "--nocapture"])
        .env(ROLE, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let mut tell = child.stdin.take().unwrap();
    let mut said = BufReader::new(child.stdout.take().unwrap()).lines();
    // What it has once it says it has come so far.
    let mut at = |step: &str| {
        assert!(said.any(|line| line.unwrap().ends_with(step)), "{step}");
        process_memory(pid).expect("it runs")
    };
    let before = at("started");
    tell.write_all(b"\n").unwrap();
    let with = at("taken");
    tell.write_all(b"\n").unwrap();
    let after = at("given back");
    tell.write_all(b"\n").unwrap();
    assert!(child.wait().unwrap().success());

    assert!(with.now >= before.now + TAKES, "{before:?} {with:?}");
    assert!(after.now < before.now + TAKES / 2, "{before:?} {after:?}");
    assert!(after.peak >= with.now, "{with:?} {after:?}");
    // (`child` still has it open, which on Windows leaves something to ask.)
    assert_eq!(process_memory(pid), None, "it has ended");
}

/// The child of the test above, and nothing by itself.
#[test]
fn child() {
    if std::env::var_os(ROLE).is_none() {
        return;
    }
    let mut lines = std::io::stdin().lines();
    println!("started");
    lines.next().unwrap().unwrap();
    let len = usize::try_from(TAKES).unwrap();
    // Windows counts only what is the process's own, which the heap's is, and
    // there a block that long is given back as it is freed: macOS keeps it.
    #[cfg(windows)]
    let mut taken = vec![0_u8; len];
    #[cfg(not(windows))]
    let mut taken = memmap2::MmapMut::map_anon(len).unwrap();
    taken.fill(1);
    std::hint::black_box(&mut taken);
    println!("taken");
    lines.next().unwrap().unwrap();
    drop(taken);
    println!("given back");
    lines.next().unwrap().unwrap();
}
