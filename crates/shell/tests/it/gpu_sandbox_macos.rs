//! The GPU process's sandbox on macOS: a real GPU process is in it by the
//! kernel's account and draws as one outside does, and what its profile
//! refuses is refused, tried from inside by the executable itself
//! (`--type=gpu-sandbox-probe`: it enters as the GPU process does, then
//! tries one thing).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::automation_pipe::{Browser, gpu_pid};
use crate::renderer_process::MACHOPO;
use crate::renderer_sandbox_macos::{
    IO_NOT_PERMITTED, NOT_PRIVILEGED, Outcome, REFUSED, UNKNOWN_SERVICE, probe_as,
};

/// IOKit's answer for a class no service of which is there.
const IO_NOT_FOUND: Outcome = Outcome::Errno(i32::from_ne_bytes(0xe000_02f0_u32.to_ne_bytes()));

fn probe_in(home: Option<&str>, attempt: &[&str]) -> Outcome {
    probe_as(shell::gpu_sandbox::PROBE_SWITCH, home, &[], attempt)
}

fn probe(attempt: &[&str]) -> Outcome {
    probe_in(None, attempt)
}

/// A home directory of this test's with the global preferences and one
/// app's in its `Library/Preferences`, and a document beside them: the
/// directory, the global preferences, the app's, the document. By the
/// paths the sandbox knows them by.
fn home(name: &str) -> (String, String, String, String) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("gpu-sandbox")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("Library/Preferences")).unwrap();
    let dir = dir.canonicalize().unwrap();
    let global = dir.join("Library/Preferences/.GlobalPreferences.plist");
    std::fs::write(&global, b"global").unwrap();
    let app = dir.join("Library/Preferences/com.example.app.plist");
    std::fs::write(&app, b"an app's").unwrap();
    let document = dir.join("document.txt");
    std::fs::write(&document, b"private").unwrap();
    let text = |path: PathBuf| path.to_str().unwrap().to_owned();
    (text(dir), text(global), text(app), text(document))
}

/// The browser's GPU process is in the sandbox, and draws a page (its
/// shapes, gradients, text and filters, each a shader of Viz's) as one
/// told `--no-sandbox`, which is in none.
#[test]
fn a_sandboxed_gpu_process_draws_as_one_outside_does() {
    let page = "data:text/html,<body style='margin: 0; background: linear-gradient(red, blue)'>\
        <div style='width: 120px; height: 60px; border-radius: 12px; background: lime; \
        filter: blur(3px)'></div><p style='font: 30px serif; opacity: 0.5'>Sandbox</p>";
    let drawn = |args: &[&str], sandboxed: bool| {
        let mut browser = Browser::start_in(args, &[], Stdio::null());
        let session = browser.attach();
        browser.navigate(&session, page);
        browser.drawn(&session);
        // Once it has drawn, it has entered: its id is known as it starts.
        let gpu = u32::try_from(gpu_pid(&mut browser)).unwrap();
        assert_eq!(sunaba::macos::sandboxed(gpu), sandboxed, "{args:?}");
        let pixels = browser.capture();
        assert!(browser.end().success(), "{args:?}");
        pixels
    };
    let inside = drawn(&["--gpu-process"], true);
    assert_eq!(inside, drawn(&["--gpu-process", "--no-sandbox"], false));
}

#[test]
fn the_probe_enters() {
    assert_eq!(probe(&["nothing"]), Outcome::Ok(0));
    assert_eq!(probe(&["entered"]), Outcome::Ok(1));
    assert_eq!(probe(&["thread", "entered"]), Outcome::Ok(1));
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

/// The GPU process opens the user clients of the GPU and of the surfaces
/// it draws into, and no other: not an input device's, power
/// management's, or the keys'.
#[test]
fn a_gpu_process_opens_the_gpus_user_clients_and_no_others() {
    assert_eq!(probe(&["iokit", "IOSurfaceRoot"]), Outcome::Ok(0));
    // A GPU's driver has user clients of several types, which ones this
    // GPU's: those it has are all opened, and at least one is.
    let types: Vec<Outcome> = (0..16)
        .map(|kind| probe(&["iokit", "IOAccelerator", &kind.to_string()]))
        .collect();
    if types.iter().any(|outcome| *outcome != IO_NOT_FOUND) {
        assert!(types.contains(&Outcome::Ok(0)), "{types:?}");
        assert!(!types.contains(&IO_NOT_PERMITTED), "{types:?}");
    }
    for class in ["IOHIDDevice", "IOPMrootDomain", "AppleKeyStore"] {
        assert_eq!(probe(&["iokit", class]), IO_NOT_PERMITTED, "{class}");
    }
}

/// Of the system's services, the GPU process speaks to Core Animation's
/// and the window server, and to its browser's rendezvous; not to the
/// preferences service, the pasteboard, fonts, notifications, the
/// keychain, analytics or privacy's.
#[test]
fn a_gpu_process_looks_up_core_animation_and_no_service_it_does_without() {
    let name = |pid: u32| format!("org.machopo.MachPortRendezvousServer.{pid}");
    let own = probe(&["lookup", &name(std::process::id())]);
    assert!(own == Outcome::Ok(0) || own == UNKNOWN_SERVICE, "{own:?}");
    assert_eq!(probe(&["lookup", &name(1)]), NOT_PRIVILEGED);
    for service in ["com.apple.CARenderServer", "com.apple.windowserver.active"] {
        assert_eq!(probe(&["lookup", service]), Outcome::Ok(0), "{service}");
    }
    for service in [
        "com.apple.cfprefsd.daemon",
        "com.apple.cfprefsd.agent",
        "com.apple.logd",
        "com.apple.system.notification_center",
        "com.apple.pasteboard.1",
        "com.apple.FontObjectsServer",
        "com.apple.SecurityServer",
        "com.apple.analyticsd",
        "com.apple.tccd.system",
        "com.apple.DiskArbitration.diskarbitrationd",
    ] {
        assert_eq!(probe(&["lookup", service]), NOT_PRIVILEGED, "{service}");
    }
}

/// Of the user's files the GPU process reads the global preferences, and
/// no app's and no document; of its own directory, the executable and
/// the names beside it, not what is in them.
#[test]
fn a_gpu_process_reads_the_global_preferences_and_no_file_of_the_users() {
    let (home, global, app, document) = home("read");
    let probe = |attempt: &[&str]| probe_in(Some(&home), attempt);
    assert_eq!(probe(&["read", &global]), Outcome::Ok(6));
    assert_eq!(probe(&["read", &app]), REFUSED);
    assert_eq!(probe(&["read", &document]), REFUSED);
    assert_eq!(probe(&["list", &home]), REFUSED);
    assert_eq!(probe(&["read", "/private/etc/passwd"]), REFUSED);
    assert_eq!(probe(&["list", "/"]), REFUSED);
    // Not a guarantee, a limit to know of: any file's metadata is read,
    // so what files there are, how large and how old, can be told.
    assert_eq!(probe(&["stat", &document]), Outcome::Ok(0));
    let executable = Path::new(MACHOPO).canonicalize().unwrap();
    let directory = executable.parent().unwrap();
    assert!(
        matches!(probe(&["read", executable.to_str().unwrap()]), Outcome::Ok(bytes) if bytes > 0)
    );
    assert!(
        matches!(probe(&["list", directory.to_str().unwrap()]), Outcome::Ok(names) if names > 0)
    );
    assert_eq!(
        probe(&["list", directory.join("deps").to_str().unwrap()]),
        REFUSED
    );
    // The user's real home.
    if let Some(real) = std::env::var_os("HOME") {
        assert_eq!(probe(&["list", real.to_str().unwrap()]), REFUSED);
    }
}

/// VideoToolbox finds out in the GPU process which decoders the system has, and has them
/// decode elsewhere: nothing else that is beside them is read.
#[test]
fn a_gpu_process_sees_which_video_decoders_there_are() {
    let plug_ins = "/System/Library/Video/Plug-Ins";
    assert!(matches!(probe(&["list", plug_ins]), Outcome::Ok(count) if count > 0));
    assert_eq!(probe(&["list", "/System/Library/Video"]), REFUSED);
    assert_eq!(probe(&["list", "/System/Library/Audio/Plug-Ins"]), REFUSED);
}

/// Metal's shader cache is the one place the GPU process writes, and
/// there only files of the names Metal gives them: not another file in
/// one of its directories, nor one beside them.
#[test]
fn a_gpu_process_writes_only_metals_shader_cache() {
    let cache = viz_platform::macos::darwin_user_cache_dir()
        .unwrap()
        .canonicalize()
        .unwrap();
    // A directory of this test's among Metal's, as Metal makes one for a
    // GPU and its compiler.
    let ours = cache
        .join("com.apple.metal")
        .join(format!("machopo-gpu-sandbox-{}", std::process::id()));
    std::fs::create_dir_all(&ours).unwrap();
    let text = |path: &Path| path.to_str().unwrap().to_owned();
    let functions = text(&ours.join("functions.data"));
    let listed = text(&ours.join("libraries1.list.tmp"));
    let other = text(&ours.join("other.data"));
    let beside = text(&cache.join(format!("machopo-gpu-sandbox-{}", std::process::id())));
    let outcomes = [
        probe(&["list", &text(&cache)]),
        probe(&["list", &text(&ours)]),
        probe(&["write", &functions]),
        probe(&["read", &functions]),
        probe(&["write", &listed]),
        probe(&["remove", &listed]),
        probe(&["write", &other]),
        probe(&["write", &beside]),
    ];
    let other_made = Path::new(&other).exists();
    let beside_made = Path::new(&beside).exists();
    std::fs::remove_dir_all(&ours).unwrap();
    let _ = std::fs::remove_file(&beside);
    assert!(matches!(outcomes[0], Outcome::Ok(_)), "{outcomes:?}");
    assert_eq!(outcomes[1], Outcome::Ok(0), "{outcomes:?}");
    assert_eq!(
        outcomes[2..6],
        [
            Outcome::Ok(0),
            Outcome::Ok(7),
            Outcome::Ok(0),
            Outcome::Ok(0)
        ],
        "{outcomes:?}"
    );
    assert_eq!(outcomes[6..], [REFUSED, REFUSED], "{outcomes:?}");
    assert!(!other_made && !beside_made);
}

#[test]
fn a_gpu_process_changes_nothing_else_in_the_file_system() {
    let (home, global, _, document) = home("write");
    let attempts: [&[&str]; 6] = [
        &["write", &global],
        &["remove", &global],
        &["write", &document],
        &["remove", &document],
        &["chmod", &document],
        &["write", "/tmp/machopo-gpu-sandbox"],
    ];
    for attempt in attempts {
        assert_eq!(probe_in(Some(&home), attempt), REFUSED, "{attempt:?}");
    }
    assert_eq!(std::fs::read(&global).unwrap(), b"global");
    assert_eq!(std::fs::read(&document).unwrap(), b"private");
}

#[test]
fn a_gpu_process_reaches_nothing_outside_its_process() {
    let shm = format!("/machopo-gpu-{}", std::process::id());
    let this = std::process::id().to_string();
    let attempts: [&[&str]; 10] = [
        &["listen"],
        &["connect", "127.0.0.1:9"],
        &["unix", "/var/run/syslog"],
        &["fork"],
        &["run", "/usr/bin/true"],
        &["run", MACHOPO],
        &["shm", &shm],
        // Its parent: signalled, and asked about.
        &["signal", &this],
        &["process", &this],
        &["process", "1"],
    ];
    for attempt in attempts {
        assert_eq!(probe(attempt), REFUSED, "{attempt:?}");
    }
}

#[test]
fn a_gpu_process_reads_what_metal_and_angle_ask_of_the_machine_and_not_what_names_it() {
    assert_eq!(probe(&["sysctl", "hw.memsize"]), Outcome::Ok(8));
    assert_eq!(probe(&["sysctl", "hw.ncpu"]), Outcome::Ok(4));
    assert!(matches!(probe(&["sysctl", "kern.osproductversion"]), Outcome::Ok(bytes) if bytes > 0));
    assert_eq!(probe(&["sysctl", "kern.hostname"]), REFUSED);
    assert_eq!(probe(&["sysctl", "kern.bootargs"]), REFUSED);
}

/// The GPU process, in its sandbox or out of it, is given only the
/// listed part of its browser's environment: a renderer's, and Metal's
/// switches.
#[test]
fn a_gpu_process_has_only_the_listed_part_of_its_browsers_environment() {
    let secret = std::ffi::OsStr::new("not for the GPU process");
    let switch = std::ffi::OsStr::new("given");
    let metal = std::ffi::OsStr::new("0");
    let env = [
        ("SOME_API_TOKEN", secret),
        ("MACHOPO_TEST_SWITCH", switch),
        ("MTL_HUD_ENABLED", metal),
    ];
    for args in [&["--gpu-process"][..], &["--gpu-process", "--no-sandbox"]] {
        let mut browser = Browser::start_in(args, &env, Stdio::null());
        let gpu = u32::try_from(gpu_pid(&mut browser)).unwrap();
        let environment = sunaba::macos::environment(gpu).unwrap();
        assert!(browser.end().success(), "{args:?}");
        let names: Vec<_> = environment.iter().map(|(name, _)| name).collect();
        for (name, _) in &environment {
            assert!(
                shell::gpu_sandbox::passes_to_gpu(name),
                "{args:?}: {name:?} isn't listed: {names:?}"
            );
        }
        let value = |name: &str| {
            environment
                .iter()
                .find(|(found, _)| found == name)
                .map(|(_, value)| value.as_os_str())
        };
        assert_eq!(value("SOME_API_TOKEN"), None, "{args:?}");
        assert_eq!(value("HOME"), None, "{args:?}");
        assert_eq!(value("MACHOPO_TEST_SWITCH"), Some(switch), "{args:?}");
        assert_eq!(value("MTL_HUD_ENABLED"), Some(metal), "{args:?}");
    }
}
