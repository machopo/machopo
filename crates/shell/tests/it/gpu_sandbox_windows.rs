//! The GPU process's sandbox on Windows: a real GPU process that draws is
//! in it by the system's account, and draws as one outside does; what it
//! refuses is refused, tried from inside by the executable itself
//! (`--type=gpu-sandbox-probe`: it starts itself as its browser starts a
//! GPU process, and that process lowers itself on another thread than its
//! first, as the GPU process does, then tries one thing on that thread,
//! on its first (`first`) or on a new one (`thread`); with `no-gpu` before
//! it, as one that found no GPU).

use std::os::windows::io::AsHandle as _;
use std::path::PathBuf;
use std::process::Stdio;

use sunaba::windows::{
    LOW, Mitigation, UNTRUSTED, handles, in_app_container, integrity, loader_threads, open,
};

use crate::automation_pipe::{Browser, gpu_pid, renderer_pids};
use crate::gpu_sandbox::PAGE;
use crate::renderer_process::MACHOPO;
use crate::renderer_sandbox_windows::{
    DENIED, Outcome, document, flags, is_lockdown, is_on_a_browsers_desktop, probed_by, system_root,
};
use crate::trace::{Trace, child_files, has_thread, trace_file};

/// Once the browser's GPU process has drawn a page, it is in its sandbox,
/// lowered all the way; told `--no-sandbox`, it is in none. It draws the
/// page as one in none does.
#[test]
fn a_gpu_process_that_draws_is_in_the_sandbox() {
    let drawn = |args: &[&str], check: &dyn Fn(u32)| {
        let mut browser = Browser::start_in(args, &[], Stdio::null());
        let session = browser.attach();
        browser.navigate(&session, PAGE);
        browser.drawn(&session);
        // It has drawn: it lowered itself before it read the renderer's
        // frame.
        check(u32::try_from(gpu_pid(&mut browser)).unwrap());
        let pixels = browser.capture();
        assert!(browser.end().success(), "{args:?}");
        pixels
    };
    let sandboxed = |id: u32| {
        let process = open(id).unwrap();
        assert!(in_app_container(process.as_handle()).unwrap());
        assert!(is_lockdown(&process));
        assert_eq!(integrity(process.as_handle()).unwrap(), UNTRUSTED);
        assert_eq!(loader_threads(id), Some(1));
        // On the user's desktop: with win32k it can't start on another.
        assert!(!is_on_a_browsers_desktop(id));
        let kernel_security = handles(id)
            .unwrap()
            .into_iter()
            .filter(|handle| handle.name.as_deref() == Some(r"\Device\KsecDD".as_ref()))
            .count();
        assert_eq!(kernel_security, 0);
        // win32k, which the driver calls into, and no file system control
        // codes; the rest as a renderer's.
        assert_eq!(flags(id, Mitigation::SystemCallDisable) & 0b101, 0b100);
        assert_eq!(flags(id, Mitigation::ExtensionPointDisable) & 1, 1);
        assert_eq!(flags(id, Mitigation::FontDisable) & 1, 1);
        assert_eq!(flags(id, Mitigation::ImageLoad) & 0b11, 0b11);
        assert_eq!(flags(id, Mitigation::ChildProcess) & 1, 1);
        assert_eq!(flags(id, Mitigation::SideChannelIsolation) & 1, 1);
        assert_eq!(flags(id, Mitigation::StrictHandleCheck) & 0b11, 0b11);
    };
    let inside = drawn(&["--gpu-process"], &|id| {
        sandboxed(id);
        // Microsoft's DLLs alone.
        assert_eq!(flags(id, Mitigation::Signature) & 1, 1);
    });
    let allowing = drawn(&["--gpu-process", "--allow-third-party-modules"], &|id| {
        sandboxed(id);
        assert_eq!(flags(id, Mitigation::Signature) & 1, 0);
    });
    let outside = drawn(&["--gpu-process", "--no-sandbox"], &|id| {
        let process = open(id).unwrap();
        assert!(!in_app_container(process.as_handle()).unwrap());
        assert!(!is_lockdown(&process));
        assert_eq!(loader_threads(id), Some(0));
        assert!(integrity(process.as_handle()).unwrap() > LOW);
        assert_eq!(flags(id, Mitigation::Signature) & 1, 0);
    });
    assert!(inside == outside, "drawn otherwise in the sandbox");
    assert!(allowing == outside, "drawn otherwise in the sandbox");
}

/// A GPU process that has drawn what a renderer sent it has no handle to
/// the renderer, nor to any other process: with one, whoever takes it over
/// has every page the other process shows. In its sandbox or out of it: it
/// is never given one.
#[test]
fn a_gpu_process_that_draws_has_no_handle_to_a_process() {
    for args in [&["--gpu-process"][..], &["--gpu-process", "--no-sandbox"]] {
        let mut browser = Browser::start_in(args, &[], Stdio::null());
        let session = browser.attach();
        browser.navigate(&session, PAGE);
        browser.drawn(&session);
        let held = handles(u32::try_from(gpu_pid(&mut browser)).unwrap()).unwrap();
        assert!(browser.end().success(), "{args:?}");
        let of = |kind: &str| {
            held.iter()
                .filter(|handle| handle.kind.as_deref() == Some(kind.as_ref()))
                .count()
        };
        // They were asked what they are: it has the shared memory it draws
        // from.
        assert!(of("Section") > 0, "{args:?}: {held:?}");
        assert_eq!(of("Process"), 0, "{args:?}: {held:?}");
    }
}

/// In its sandbox it can't open its trace's file: its browser hands it
/// over, named by its id as one outside names its own.
#[test]
fn a_gpu_process_writes_its_trace_in_the_sandbox() {
    for args in [&["--gpu-process"][..], &["--gpu-process", "--no-sandbox"]] {
        let file = trace_file(&format!("gpu-sandbox-{}", args.len()));
        let mut browser =
            Browser::start_in(args, &[("MACHOPO_TRACE", file.as_os_str())], Stdio::null());
        let session = browser.attach();
        browser.navigate(&session, PAGE);
        browser.drawn(&session);
        let gpu = gpu_pid(&mut browser);
        assert!(browser.end().success(), "{args:?}");
        let mut own = file.clone().into_os_string();
        own.push(format!(".{gpu}"));
        let own = PathBuf::from(own);
        assert!(child_files(&file).contains(&own), "{args:?}: {own:?}");
        let trace = Trace::read(&std::fs::read(&own).unwrap());
        assert!(has_thread(&trace, "CrGpuMain"), "{args:?}");
    }
}

/// A GPU process, in its sandbox or out of it, is given only the listed
/// part of its browser's environment: not a secret, nor where the user's
/// files are, but machopo's switches, wgpu's and where Windows is.
#[test]
fn a_gpu_process_has_only_the_listed_part_of_its_browsers_environment() {
    let env = [
        (
            "SOME_API_TOKEN",
            std::ffi::OsStr::new("not for a GPU process"),
        ),
        ("MACHOPO_TEST_SWITCH", std::ffi::OsStr::new("given")),
        // One no wgpu reads, in another case, as Windows has names.
        ("Wgpu_Machopo_Test", std::ffi::OsStr::new("set")),
    ];
    for args in [&["--gpu-process"][..], &["--gpu-process", "--no-sandbox"]] {
        let mut browser = Browser::start_in(args, &env, Stdio::null());
        let gpu = u32::try_from(gpu_pid(&mut browser)).unwrap();
        let environment = sunaba::windows::environment(gpu).unwrap();
        assert!(browser.end().success(), "{args:?}");
        let names: Vec<_> = environment.iter().map(|(name, _)| name).collect();
        for name in &names {
            // Set after the environment is limited: a handle's value, closed
            // by now, by which it took the token it started with.
            if args.len() == 1 && *name == "SUNABA_INITIAL_TOKEN" {
                continue;
            }
            assert!(
                shell::gpu_sandbox::passes_to_gpu(name),
                "{args:?}: {name:?} isn't listed: {names:?}"
            );
        }
        let value = |name: &str| {
            environment
                .iter()
                .find(|(found, _)| found.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.to_str().unwrap())
        };
        for absent in [
            "SOME_API_TOKEN",
            "USERPROFILE",
            "PATH",
            "TEMP",
            "LOCALAPPDATA",
        ] {
            assert_eq!(value(absent), None, "{args:?}: {absent}");
        }
        assert_eq!(value("MACHOPO_TEST_SWITCH"), Some("given"), "{args:?}");
        assert_eq!(value("WGPU_MACHOPO_TEST"), Some("set"), "{args:?}");
        assert_eq!(
            value("SystemRoot"),
            Some(system_root().as_str()),
            "{args:?}"
        );
    }
}

/// Started by hand it is in no sandbox, whatever it was told of one: it
/// doesn't go on.
#[test]
fn a_gpu_process_that_wasnt_started_in_the_sandbox_doesnt_go_on() {
    let run = |args: &[&str]| {
        let output = std::process::Command::new(MACHOPO)
            .arg(shell::GPU_PROCESS_SWITCH)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("machopo runs");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let (code, said) = run(&[]);
    assert_eq!(
        code,
        Some(i32::from(shell::renderer_sandbox::NO_SANDBOX_EXIT)),
        "{said}"
    );
    assert!(
        said.contains("it couldn't enter its sandbox: it wasn't started in one"),
        "{said}"
    );
    // Told `--no-sandbox` it goes on, to find it has no browser.
    let (code, said) = run(&["--no-sandbox"]);
    assert_eq!(code, Some(i32::from(shell::NO_CHANNEL_EXIT)), "{said}");
}

fn probe_with_stderr(attempt: &[&str]) -> (Outcome, String) {
    probed_by(shell::gpu_sandbox::PROBE_SWITCH, &[], attempt)
}

fn probe(attempt: &[&str]) -> Outcome {
    probe_with_stderr(attempt).0
}

/// The threads the probe tries on: the one that had the token the process
/// started with and lowered it, the process's first, and one made after.
const THREADS: [&[&str]; 3] = [&[], &["first"], &["thread"]];

#[test]
fn the_probe_is_started_as_a_gpu_process_is_and_lowers_itself() {
    for thread in THREADS {
        assert_eq!(probe(&[thread, &["nothing"]].concat()), Outcome::Ok(0));
        // A lockdown token can't be read even by its own process: what it
        // is is read from outside (`a_gpu_process_that_draws_is_in_the_sandbox`).
        assert_eq!(probe(&[thread, &["container"]].concat()), DENIED);
    }
    // The GPU process's policy, not a renderer's: win32k is let through.
    assert_eq!(probe(&["mitigation", "4"]), Outcome::Ok(0b100));
    // With no sandbox there is nothing to probe.
    let (outcome, said) = probed_by(
        shell::gpu_sandbox::PROBE_SWITCH,
        &["--no-sandbox"],
        &["nothing"],
    );
    assert_eq!(outcome, Outcome::Exit(2));
    assert!(said.contains("no sandbox to probe"), "{said}");
}

/// No file is opened, the user's or the system's, on any thread.
#[test]
fn a_gpu_process_opens_no_file() {
    let (file, dir) = document("gpu");
    let new = format!(r"{dir}\new.txt");
    let system = format!(r"{}\win.ini", system_root());
    let dll = format!(r"{}\System32\kernel32.dll", system_root());
    for thread in THREADS {
        for attempt in [
            &["read", file.as_str()][..],
            &["stat", &file],
            &["list", &dir],
            &["write", &file],
            &["write", &new],
            &["remove", &file],
            &["read", &system],
            &["read", &dll],
        ] {
            let attempt = [thread, attempt].concat();
            assert_eq!(probe(&attempt), DENIED, "{attempt:?}");
        }
    }
    assert_eq!(std::fs::read(&file).unwrap(), b"private");
    assert!(!PathBuf::from(&new).exists());
}

#[test]
fn a_gpu_process_reaches_no_network_starts_no_program_and_opens_no_process() {
    let cmd = format!(r"{}\System32\cmd.exe", system_root());
    // The user's own, which this is, and a renderer: in a sandbox itself,
    // but another's, with a page in it.
    let mut browser = Browser::start_in(&["--gpu-process"], &[], Stdio::null());
    let session = browser.attach();
    browser.navigate(&session, PAGE);
    let renderers = renderer_pids(&mut browser);
    let renderer = u32::try_from(renderers[0]).unwrap();
    assert!(in_app_container(open(renderer).unwrap().as_handle()).unwrap());
    let processes = [std::process::id(), renderer].map(|id| id.to_string());
    for thread in THREADS {
        let run = [thread, &["run", &cmd, "/c", "exit 0"]].concat();
        assert_eq!(probe(&run), DENIED, "{thread:?}");
        for id in &processes {
            let process = [thread, &["process", id]].concat();
            assert_eq!(probe(&process), DENIED, "{process:?}");
        }
    }
    // It was there all the while.
    assert_eq!(renderer_pids(&mut browser), renderers);
    assert!(browser.end().success());
    // Winsock is loaded when a socket is first made, which a process that
    // has lowered itself can't: it ends.
    let (outcome, stderr) = probe_with_stderr(&["connect", "192.0.2.1:80"]);
    assert_eq!(
        outcome,
        Outcome::Exit(0xC06D_007E_u32.cast_signed()),
        "{stderr}"
    );
}

/// A GPU process that draws on the CPU where the machine has a GPU, which
/// DXGI lists in the sandbox too, isn't to, told that its browser falls
/// back to threads; told no such thing it enters the sandbox and draws so.
/// One that draws on a GPU enters, whatever it was told.
#[test]
fn a_gpu_process_that_cant_use_the_gpu_leaves_it_to_its_browsers_threads() {
    let probed = |switches: &[&str], attempt: &[&str]| {
        probed_by(shell::gpu_sandbox::PROBE_SWITCH, switches, attempt)
    };
    let falls_back = &[shell::gpu_sandbox::FALLS_BACK_SWITCH][..];
    let (outcome, said) = probed(falls_back, &["no-gpu", "nothing"]);
    match viz_platform::windows::gpu_listed() {
        Some(gpu) => {
            assert_eq!(outcome, Outcome::Exit(2), "{said}");
            assert!(
                said.contains(&format!("can't use the machine's GPU ({gpu})")),
                "{said}"
            );
        }
        // With none to use, there is none to leave to the threads.
        None => assert_eq!(outcome, Outcome::Ok(0), "{said}"),
    }
    for (switches, attempt) in [
        (falls_back, &["nothing"][..]),
        (&[], &["no-gpu", "nothing"]),
        (&[], &["no-gpu", "first", "nothing"]),
    ] {
        assert_eq!(probed(switches, attempt).0, Outcome::Ok(0), "{attempt:?}");
    }
}
