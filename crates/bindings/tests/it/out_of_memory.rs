//! A script that runs V8 out of memory ends its process at once, with
//! `bindings::OUT_OF_MEMORY_EXIT` and a line on stderr saying so: what the
//! browser tells a renderer that ran out by. The test binary runs again as
//! the process that runs out, under a small heap.

use std::io::Write as _;
use std::process::{Command, Output};

use bindings::{ScriptState, V8PerIsolateData};

/// The script of the test run that is to run out.
const RUNS_OUT: &str = "MACHOPO_TEST_RUNS_OUT_OF_MEMORY";

/// The exit code of a side whose script ended.
const DONE: i32 = 3;

/// What the side that runs out leaves in stdout's buffer (no newline):
/// written out only if something of the process's ran as it ended.
const BUFFERED: &str = "still in stdout's buffer";

/// The side that runs out, when `RUNS_OUT` says so; without it (the test
/// run itself) it does nothing.
#[test]
fn child() {
    let Ok(script) = std::env::var(RUNS_OUT) else {
        return;
    };
    let _ = std::io::stdout().write_all(BUFFERED.as_bytes());
    let mut data = V8PerIsolateData::new();
    let state = ScriptState::new(&mut data);
    let result = state.evaluate_classic_script(&mut data, &script);
    // V8 let it go on.
    std::process::exit(match result {
        Ok(_) => DONE,
        Err(error) => {
            eprintln!("{error:?}");
            1
        }
    });
}

fn run_out(script: &str, flags: &str) -> Output {
    Command::new(std::env::current_exe().expect("the test's own path"))
        .args(["out_of_memory::child", "--exact", "--nocapture"])
        .env(RUNS_OUT, script)
        // (None of a stress run's.)
        .env("MACHOPO_V8_FLAGS", flags)
        .output()
        .expect("the test runs again")
}

#[test]
fn a_script_that_runs_v8_out_of_its_heap_ends_its_process_saying_so() {
    let output = run_out(
        "const held = []; for (;;) held.push(new Array(1 << 14).fill(held.length));",
        // Out soon.
        "--max-old-space-size=16",
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(i32::from(bindings::OUT_OF_MEMORY_EXIT)),
        "{stderr}"
    );
    // What ran out, and where V8 says it did.
    let line = stderr
        .lines()
        .find_map(|line| line.strip_prefix("V8 ran out of memory: its heap's limit ("))
        .unwrap_or_else(|| panic!("{stderr}"));
    let location = line.strip_suffix(')').unwrap_or_else(|| panic!("{stderr}"));
    assert!(!location.is_empty(), "{stderr}");
    // At once: nothing buffered is written out, and the test harness's own
    // line after the test never comes.
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains(BUFFERED), "{stdout}");
    assert!(!stdout.contains("test result"), "{stdout}");
}

/// A script gets an exception for a buffer there is no room for; what V8
/// needs in its sandbox itself (a long multiplication's digits) it can't go on
/// without. The buffers aren't written, so they take no memory (on Windows
/// they count as if they were).
#[cfg(not(windows))]
#[test]
fn a_script_that_fills_v8s_sandbox_ends_its_process_when_v8_needs_some() {
    let output = run_out(
        "const long = (1n << 2000000n) - 1n;
         const held = [];
         let refused = 0;
         for (let length = 2 ** 32; length >= 64;) {
             try { held.push(new ArrayBuffer(length)); }
             catch (error) {
                 if (!(error instanceof RangeError)) throw error;
                 refused++;
                 length /= 2;
             }
         }
         if (held.length < 16 || refused !== 27) throw new Error(`${held.length} ${refused}`);
         long * long;",
        "",
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(i32::from(bindings::OUT_OF_MEMORY_EXIT)),
        "{stderr}"
    );
    assert!(
        stderr.contains("V8 ran out of memory: the memory it could have (in its sandbox)\n"),
        "{stderr}"
    );
}

/// What freed buffers leave is kept for the next ones, but not from the
/// system when it has nothing else: a buffer that only fits in it is made.
/// One that doesn't is an exception, the script goes on, and the place it
/// would have had is there for others.
#[cfg(target_os = "linux")]
#[test]
fn a_buffer_gets_the_memory_that_was_kept() {
    // (V8 starts no threads later on: their stacks would count too.)
    let output = Command::new(std::env::current_exe().expect("the test's own path"))
        .args(["out_of_memory::limited_child", "--exact", "--nocapture"])
        .env(RUNS_OUT, "limited")
        .env("MACHOPO_V8_FLAGS", "--single-threaded")
        .output()
        .expect("the test runs again");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(DONE), "{stderr}");
}

/// The side of the test above whose memory is limited.
#[cfg(target_os = "linux")]
#[test]
fn limited_child() {
    /// The process's own memory, written or not, in bytes: what the limit
    /// is of.
    fn own_memory() -> u64 {
        let status = std::fs::read_to_string("/proc/self/status").expect("Linux has it");
        let line = status.lines().find_map(|line| line.strip_prefix("VmData:"));
        let kib = line.and_then(|line| line.trim().strip_suffix(" kB"));
        kib.expect("a size").parse::<u64>().expect("a number") << 10
    }
    fn limit(bytes: &str) {
        let status = Command::new("prlimit")
            .args(["--pid", &std::process::id().to_string()])
            .arg(format!("--data={bytes}:"))
            .status()
            .expect("util-linux is there");
        assert!(status.success());
    }
    if std::env::var(RUNS_OUT).as_deref() != Ok("limited") {
        return;
    }
    let mut data = V8PerIsolateData::new();
    let state = ScriptState::new(&mut data);
    let mut run = |script: &str| {
        if let Err(error) = state.evaluate_classic_script(&mut data, script) {
            eprintln!("{error:?}");
            std::process::exit(1);
        }
    };
    limit(&(own_memory() + (450 << 20)).to_string());
    run("
        const MIB = 2 ** 20;
        // Garbage, soon: all of it is less than what comes after, and doesn't
        // fit beside it.
        for (let i = 0; i < 6; i++) new Uint8Array(60 * MIB).fill(1);
        const long = new Uint8Array(400 * MIB);
        if (long.includes(1)) throw new Error('not zeros');
        for (let length = 4096 * MIB; length > 50 * MIB; length /= 2) {
            let refused;
            try { new Uint8Array(length) } catch (error) { refused = error }
            if (!(refused instanceof RangeError)) throw new Error(`${length}: ${refused}`);
        }");
    limit("unlimited");
    // Each as long as there is: whole parts of the sandbox, all but the one
    // the others are in.
    run("
        const held = [];
        while (held.length < 15) held.push(new Uint8Array(4096 * MIB));");
    std::process::exit(DONE);
}
