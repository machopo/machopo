//! The GPU process's sandbox on Linux: once a real GPU process draws,
//! every thread of it is in the sandbox by the kernel's account (its
//! driver's too, started before it entered), and it draws as one outside
//! does; what its policy refuses is refused, tried from inside by the
//! executable itself (`--type=gpu-sandbox-probe`: it enters as the GPU
//! process does, with a thread already running, then tries one thing on
//! the thread that entered, on the one running before (`earlier`) or on
//! a new one (`thread`)).

use std::io::Read;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use std::time::{Duration, Instant};

use serde_json::json;

use crate::automation_pipe::{Browser, gpu_pid};
use crate::renderer_process::MACHOPO;
use crate::renderer_sandbox::{environment_of, names_of_every_thread, of_every_thread};

/// What the probe did: its line (`ok N`, `error ERRNO`) or the signal that
/// ended it.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Ok(u64),
    Errno(i32),
    Signal(i32),
}

const SIGSYS: Outcome = Outcome::Signal(libc::SIGSYS);
const EACCES: Outcome = Outcome::Errno(libc::EACCES);
const EPERM: Outcome = Outcome::Errno(libc::EPERM);

fn probe_with_stderr(attempt: &[&str]) -> (Outcome, String) {
    let output = Command::new(MACHOPO)
        .arg(shell::gpu_sandbox::PROBE_SWITCH)
        .arg("--")
        .args(attempt)
        .output()
        .expect("machopo runs");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let outcome = if let Some(signal) = output.status.signal() {
        Outcome::Signal(signal)
    } else if let Some(number) = stdout.trim().strip_prefix("ok ") {
        Outcome::Ok(number.parse().unwrap())
    } else if let Some(errno) = stdout.trim().strip_prefix("error ") {
        Outcome::Errno(errno.parse().unwrap())
    } else {
        panic!(
            "the probe printed {stdout:?}, exited {:?} ({stderr})",
            output.status
        );
    };
    (outcome, stderr)
}

fn probe(attempt: &[&str]) -> Outcome {
    probe_with_stderr(attempt).0
}

/// `call` with `arguments`, on `thread` (`[]`, `["earlier"]` or
/// `["thread"]`).
fn syscall_on(thread: &[&str], call: libc::c_long, arguments: &[i64]) -> Outcome {
    let mut attempt: Vec<String> = thread.iter().map(|word| (*word).to_owned()).collect();
    attempt.push("syscall".to_owned());
    attempt.push(call.to_string());
    attempt.extend(arguments.iter().map(i64::to_string));
    let attempt: Vec<&str> = attempt.iter().map(String::as_str).collect();
    probe(&attempt)
}

fn syscall(call: libc::c_long, arguments: &[i64]) -> Outcome {
    syscall_on(&[], call, arguments)
}

/// The threads the probe tries on: the one that entered, the one running
/// before it did, and one made after.
const THREADS: [&[&str]; 3] = [&[], &["earlier"], &["thread"]];

/// A directory of this test's, with `file.txt` in it.
fn directory(name: &str) -> (PathBuf, String) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("gpu-sandbox")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("file.txt");
    std::fs::write(&file, b"contents").unwrap();
    (dir, file.to_str().unwrap().to_owned())
}

/// A page with shapes, a gradient, text and a filter: each a shader of
/// Viz's.
const PAGE: &str = "data:text/html,<body style='margin: 0; background: linear-gradient(red, \
    blue)'><div style='width: 120px; height: 60px; border-radius: 12px; background: lime; \
    filter: blur(3px)'></div><p style='font: 30px serif; opacity: 0.5'>Sandbox</p>";

/// Once the browser's GPU process has drawn a page, every thread of it is
/// in the sandbox, those its driver started before it entered too; told
/// `--no-sandbox`, none is. It draws the page as one in none does.
#[test]
fn every_thread_of_a_gpu_process_that_draws_is_in_the_sandbox() {
    let drawn = |args: &[&str], sandboxed: bool| {
        let mut browser = Browser::start_in(args, &[], Stdio::null());
        let session = browser.attach();
        browser.navigate(&session, PAGE);
        browser.drawn(&session);
        // It has drawn: it entered before it read the renderer's frame.
        let gpu = u32::try_from(gpu_pid(&mut browser)).unwrap();
        let names = names_of_every_thread(gpu);
        for name in [
            "Chrome_ChildIOT",
            "VizCompositorTh",
            "CrGpuMain",
            "GpuWatchdog",
        ] {
            assert!(
                names.iter().any(|n| n == name),
                "{args:?}: {name}: {names:?}"
            );
        }
        // The driver's threads besides Viz's.
        assert!(names.len() > 5, "{args:?}: {names:?}");
        let mode = if sandboxed { 2 } else { 0 };
        let filtered = of_every_thread(gpu, "Seccomp");
        assert!(
            filtered.iter().all(|m| *m == mode),
            "{args:?}: {filtered:?}"
        );
        let no_new_privs = of_every_thread(gpu, "NoNewPrivs");
        let set = u32::from(sandboxed);
        assert!(
            no_new_privs.iter().all(|s| *s == set),
            "{args:?}: {no_new_privs:?}"
        );
        let pixels = browser.capture();
        assert!(browser.end().success(), "{args:?}");
        pixels
    };
    let inside = drawn(&["--gpu-process"], true);
    let outside = drawn(&["--gpu-process", "--no-sandbox"], false);
    assert!(inside == outside, "drawn otherwise in the sandbox");
}

/// A GPU process in its sandbox that loses its device (`about:gpulost`,
/// as a driver's reset would) makes no other there, where the driver
/// can't read what it makes one with: Viz tells the browser it can't draw,
/// the browser starts another GPU process, and the page is drawn again
/// there (the one gone didn't crash trying). Out of the sandbox the same
/// process makes a new device, and draws the page again on it.
#[test]
fn a_gpu_process_that_loses_its_device_in_the_sandbox_is_started_again() {
    for (args, again) in [
        (&["--gpu-process"][..], true),
        (&["--gpu-process", "--no-sandbox"], false),
    ] {
        // The browser's log without colors.
        let mut browser = Browser::start_in(
            args,
            &[("NO_COLOR", std::ffi::OsStr::new("1"))],
            Stdio::piped(),
        );
        let mut stderr = browser.child.stderr.take().expect("piped");
        let log = std::thread::spawn(move || {
            let mut text = String::new();
            drop(stderr.read_to_string(&mut text));
            text
        });
        let session = browser.attach();
        browser.navigate(&session, PAGE);
        browser.drawn(&session);
        let before = browser.capture();
        let gpu = gpu_pid(&mut browser);
        browser
            .call(
                None,
                "Machopo.navigateFromAddressBar",
                json!({ "url": "about:gpulost" }),
            )
            .unwrap();
        if again {
            let start = Instant::now();
            while gpu_pid(&mut browser) == gpu {
                assert!(
                    start.elapsed() < Duration::from_secs(30),
                    "no GPU process in place of {gpu}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        // The renderer is told its tiles were lost with the device, and
        // draws them again.
        let start = Instant::now();
        while browser.capture() != before {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "{args:?}: the page isn't drawn again"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(gpu_pid(&mut browser) == gpu, !again, "{args:?}");
        assert!(browser.end().success(), "{args:?}");
        let log = log.join().unwrap();
        let ended: Vec<&str> = log
            .lines()
            .filter(|line| line.contains("the GPU process ended"))
            .collect();
        if again {
            assert!(
                log.contains("a GPU process is started in place of the one gone")
                    && log.contains("none is made again in this process"),
                "{log}"
            );
            // Ended by the browser, not by a signal of its own.
            assert!(
                ended.len() == 2 && ended[0].contains("killed=true"),
                "{ended:#?}"
            );
        } else {
            assert!(log.contains("moved to a new GPU device"), "{log}");
            assert_eq!(ended.len(), 1, "{ended:#?}");
        }
    }
}

/// A GPU process, in its sandbox or out of it, is given only the listed
/// part of its browser's environment: not a secret, nor where the
/// compositor is (its driver would connect to it), but machopo's
/// switches, the graphics stack's and the user's directories.
#[test]
fn a_gpu_process_has_only_the_listed_part_of_its_browsers_environment() {
    let secret = std::ffi::OsStr::new("not for a GPU process");
    let switch = std::ffi::OsStr::new("given");
    let mesa = std::ffi::OsStr::new("set");
    let display = std::ffi::OsStr::new("wayland-not-there");
    let env = [
        ("SOME_API_TOKEN", secret),
        ("MACHOPO_TEST_SWITCH", switch),
        // A Mesa switch that no driver reads.
        ("MESA_MACHOPO_TEST", mesa),
        ("WAYLAND_DISPLAY", display),
    ];
    for args in [&["--gpu-process"][..], &["--gpu-process", "--no-sandbox"]] {
        let mut browser = Browser::start_in(args, &env, Stdio::null());
        let gpu = gpu_pid(&mut browser);
        let environment = environment_of(gpu);
        assert!(browser.end().success(), "{args:?}");
        let names: Vec<&str> = environment.iter().map(|(name, _)| name.as_str()).collect();
        for (name, _) in &environment {
            assert!(
                shell::gpu_sandbox::passes_to_gpu(name.as_ref()),
                "{args:?}: {name} isn't listed: {names:?}"
            );
        }
        let value = |name: &str| {
            environment
                .iter()
                .find(|(found, _)| found == name)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(value("SOME_API_TOKEN"), None, "{args:?}");
        assert_eq!(value("WAYLAND_DISPLAY"), None, "{args:?}");
        assert_eq!(value("XDG_RUNTIME_DIR"), None, "{args:?}");
        assert_eq!(value("MACHOPO_TEST_SWITCH"), Some("given"), "{args:?}");
        assert_eq!(value("MESA_MACHOPO_TEST"), Some("set"), "{args:?}");
        assert_eq!(
            value("HOME").map(std::ffi::OsStr::new),
            std::env::var_os("HOME").as_deref(),
            "{args:?}"
        );
        // Set after the environment is limited: the channel's.
        assert!(value("MACHOPO_IPC_FD").is_some(), "{args:?}: {names:?}");
    }
}

#[test]
fn the_probe_enters_with_a_thread_running() {
    for thread in THREADS {
        let nothing = [thread, &["nothing"]].concat();
        assert_eq!(probe(&nothing), Outcome::Ok(0), "{thread:?}");
    }
    // Told `--no-sandbox`, there is no sandbox to probe.
    let output = Command::new(MACHOPO)
        .args([
            shell::gpu_sandbox::PROBE_SWITCH,
            "--no-sandbox",
            "--",
            "nothing",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("no sandbox to probe"),
        "{output:?}"
    );
}

/// No file is opened, not even to read, nor any path looked at: on every
/// thread, the one running before it entered too. Refused, not fatal.
#[test]
fn a_gpu_process_opens_no_file_and_looks_at_no_path() {
    let (dir, file) = directory("no-path");
    let dir = dir.to_str().unwrap();
    for thread in THREADS {
        for attempt in [
            &["read", &file][..],
            &["open", &file],
            &["stat", &file],
            &["list", dir],
            &["write", &format!("{dir}/new.txt")],
            &["remove", &file],
            &["chmod", &file],
            &["truncate", &file],
            // The GPU's own files, which its driver opened before.
            &["open", "/dev/dri"],
            &["read", "/sys/class/drm/version"],
        ] {
            let attempt = [thread, attempt].concat();
            assert_eq!(probe(&attempt), EACCES, "{attempt:?}");
        }
    }
    assert_eq!(std::fs::read(&file).unwrap(), b"contents");
    // Every call that names a path, refused before its arguments are read.
    let mut calls = vec![
        libc::SYS_openat,
        libc::SYS_openat2,
        libc::SYS_newfstatat,
        libc::SYS_statx,
        libc::SYS_faccessat,
        libc::SYS_faccessat2,
        libc::SYS_readlinkat,
        libc::SYS_statfs,
        libc::SYS_unlinkat,
        libc::SYS_renameat,
        libc::SYS_renameat2,
        libc::SYS_mkdirat,
        libc::SYS_mknodat,
        libc::SYS_symlinkat,
        libc::SYS_linkat,
        libc::SYS_fchmodat,
        libc::SYS_fchownat,
        libc::SYS_utimensat,
        libc::SYS_truncate,
        libc::SYS_fchmod,
        libc::SYS_fchown,
    ];
    #[cfg(target_arch = "x86_64")]
    calls.extend([
        libc::SYS_open,
        libc::SYS_creat,
        libc::SYS_stat,
        libc::SYS_lstat,
        libc::SYS_access,
        libc::SYS_readlink,
        libc::SYS_unlink,
        libc::SYS_rename,
        libc::SYS_mkdir,
        libc::SYS_rmdir,
        libc::SYS_mknod,
        libc::SYS_symlink,
        libc::SYS_link,
        libc::SYS_chmod,
        libc::SYS_chown,
        libc::SYS_lchown,
    ]);
    for call in calls {
        assert_eq!(syscall(call, &[]), EACCES, "{call}");
    }
}

#[test]
fn a_gpu_process_that_reaches_outside_its_process_is_ended() {
    let socket = libc::SYS_socket.to_string();
    for thread in THREADS {
        let socket = [thread, &["syscall", &socket, "2", "1", "0"]].concat();
        let (outcome, stderr) = probe_with_stderr(&socket);
        assert_eq!(outcome, SIGSYS, "{thread:?}");
        assert!(
            stderr.contains("(socket) isn't allowed in this sandbox"),
            "{thread:?}: {stderr}"
        );
    }
    for call in [
        libc::SYS_socket,
        libc::SYS_socketpair,
        libc::SYS_connect,
        libc::SYS_bind,
        libc::SYS_execve,
        libc::SYS_execveat,
        libc::SYS_ptrace,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
        libc::SYS_io_uring_setup,
        libc::SYS_bpf,
        libc::SYS_mount,
        libc::SYS_unshare,
        libc::SYS_setns,
        libc::SYS_chroot,
        libc::SYS_chdir,
        libc::SYS_setuid,
        libc::SYS_seccomp,
        libc::SYS_landlock_restrict_self,
        libc::SYS_perf_event_open,
        libc::SYS_userfaultfd,
        libc::SYS_pidfd_open,
        libc::SYS_kcmp,
    ] {
        assert_eq!(syscall(call, &[]), SIGSYS, "{call}");
    }
    // A process: `fork`'s `clone`.
    assert_eq!(
        syscall(libc::SYS_clone, &[i64::from(libc::SIGCHLD)]),
        SIGSYS
    );
    let other = i64::from(std::process::id());
    assert_eq!(syscall(libc::SYS_kill, &[other, 0]), SIGSYS);
    assert_eq!(syscall(libc::SYS_tgkill, &[other, other, 0]), SIGSYS);
}

/// An `ioctl` is made of the GPU's kinds alone (DRM's, dma-buf's,
/// udmabuf's, NVIDIA's), or asks whether a descriptor is a terminal; any
/// other (a terminal's that does something, a socket's, a file's) ends
/// the process, on every thread. Tried on standard input (`/dev/null`):
/// what is let through the kernel answers is no terminal.
#[test]
fn a_gpu_processs_ioctls_are_the_gpus_kinds() {
    let not_a_tty = Outcome::Errno(libc::ENOTTY);
    let ioctl = |thread: &[&str], request: u64| {
        syscall_on(
            thread,
            libc::SYS_ioctl,
            &[0, i64::try_from(request).unwrap()],
        )
    };
    for thread in THREADS {
        for kind in *b"dbuF" {
            // A request of the kind, with a size and a direction.
            let request = 0xc010_0000 | (u64::from(kind) << 8) | 0x42;
            assert_eq!(ioctl(thread, request), not_a_tty, "{thread:?} {kind}");
        }
        for request in [libc::TCGETS, libc::TCGETS2] {
            assert_eq!(ioctl(thread, request), not_a_tty, "{thread:?} {request:#x}");
        }
        for request in [
            libc::TIOCSTI,
            libc::FIONREAD,
            libc::FIOCLEX,
            libc::FIONBIO,
            libc::SIOCGIFCONF,
            libc::SIOCGIFHWADDR,
            // DRM's type a byte too high: not DRM's.
            0x0064_0000,
        ] {
            assert_eq!(ioctl(thread, request), SIGSYS, "{thread:?} {request:#x}");
        }
    }
}

/// What Mesa's worker threads ask of the scheduler as they start (a lower
/// priority, any CPU) is refused, not fatal: the calls take any thread's
/// id.
#[test]
fn a_gpu_process_changes_no_threads_scheduling() {
    for thread in THREADS {
        let batch = i64::from(libc::SCHED_BATCH);
        assert_eq!(
            syscall_on(thread, libc::SYS_sched_setscheduler, &[0, batch, 0]),
            EPERM
        );
        let process = i64::from(libc::PRIO_PROCESS);
        assert_eq!(
            syscall_on(thread, libc::SYS_setpriority, &[process, 0, 19]),
            EPERM
        );
        assert_eq!(
            syscall_on(thread, libc::SYS_sched_setaffinity, &[0, 128, 0]),
            EPERM
        );
    }
}

#[test]
fn a_gpu_processs_calls_are_allowed_for_the_arguments_it_uses() {
    // `prctl`: a crash's core dump turned off, a thread's name, and
    // nothing else of it.
    let dumpable = i64::from(libc::PR_SET_DUMPABLE);
    assert_eq!(syscall(libc::SYS_prctl, &[dumpable, 0]), Outcome::Ok(0));
    assert_eq!(syscall(libc::SYS_prctl, &[dumpable, 1]), SIGSYS);
    let ptracer = 0x5961_6d61;
    assert_eq!(syscall(libc::SYS_prctl, &[ptracer, 0]), SIGSYS);
    // Its own limits, read, not set.
    let stack = i64::from(libc::RLIMIT_STACK);
    assert_eq!(syscall(libc::SYS_prlimit64, &[0, stack, 1, 0]), SIGSYS);
    // Advice only of the kinds listed.
    let wipe = i64::from(libc::MADV_WIPEONFORK);
    assert_eq!(syscall(libc::SYS_madvise, &[0, 0, wipe]), SIGSYS);
    // A hole punched in what is open, as the CPU's driver frees memory,
    // and no other `fallocate`. Let through, the kernel answers that -1
    // is no descriptor.
    let punch = i64::from(libc::FALLOC_FL_KEEP_SIZE | libc::FALLOC_FL_PUNCH_HOLE);
    assert_eq!(
        syscall(libc::SYS_fallocate, &[-1, punch, 0, 4096]),
        Outcome::Errno(libc::EBADF)
    );
    assert_eq!(syscall(libc::SYS_fallocate, &[-1, 0, 0, 4096]), SIGSYS);
    // A signal to itself: `abort`.
    assert_eq!(probe(&["abort"]), Outcome::Signal(libc::SIGABRT));
}
