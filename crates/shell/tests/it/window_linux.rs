//! Where machopo opens a window on Linux: only a Wayland compositor's that
//! has what the window's content subsurface needs, wherever Viz runs.
//! What it says otherwise, before anything is opened.

use std::process::Command;

/// machopo started to open a window with `args` where there is no Wayland
/// compositor and no X server (an X11 session's window would be no
/// better): what it exits with, and what it says.
fn without_a_compositor(args: &[&str]) -> (Option<i32>, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_machopo"))
        .args(args)
        .arg("about:blank")
        .env("WAYLAND_DISPLAY", "machopo-no-such-compositor")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("DISPLAY")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    (output.status.code(), said)
}

#[test]
fn no_window_opens_without_a_wayland_compositor() {
    for args in [&[][..], &["--gpu-process"], &["--in-process-gpu"]] {
        let (code, said) = without_a_compositor(args);
        assert_eq!(code, Some(2), "{args:?}: {said}");
        assert!(said.contains("no Wayland compositor"), "{args:?}: {said}");
        assert!(said.contains("opens no window"), "{args:?}: {said}");
        // There is no other way to have one.
        assert!(!said.contains("--in-process-gpu"), "{args:?}: {said}");
    }
}
