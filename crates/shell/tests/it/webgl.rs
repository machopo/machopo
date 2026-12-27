//! What draws WebGL, in a whole machopo: its GPU process is in its sandbox.

use std::path::Path;
use std::process::{Command, Stdio};
#[cfg(not(windows))]
use std::sync::Arc;

#[cfg(not(windows))]
use protocol::gpu_channel::WebGlDrivers;

use crate::automation_pipe::{Browser, GPU_PROCESS};
#[cfg(not(windows))]
use crate::webgl_drawing::{SIZE, draws_and_shows};

/// What is said of ANGLE as machopo starts, if it is to be opened: on macOS it is only
/// once a page draws.
const OPENS: &str = if cfg!(target_os = "macos") {
    "WebGL is opened once there is something to draw"
} else {
    "WebGL can be drawn"
};

/// ANGLE is opened if a switch says so, and machopo goes on in either case.
#[test]
fn webgls_driver_is_opened_if_a_switch_says_so() {
    for (switches, opens) in [(&["--webgl=any"][..], true), (&[], false)] {
        let log = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("shell-webgl-{opens}.log"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_machopo"));
        command
            .args(["--remote-debugging-pipe", "--headless", GPU_PROCESS])
            .arg(shell::DISABLE_ACCELERATED_VIDEO_DECODE_SWITCH)
            .args(switches)
            .env("RUST_LOG", "viz=info")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap());
        let mut browser = Browser::started(&mut command);
        browser.attach();
        browser.capture();
        assert!(browser.end().success());
        let said = std::fs::read_to_string(&log).unwrap();
        assert_eq!(said.contains(OPENS), opens, "{said}");
        let is_open = said.contains("WebGL can be drawn");
        assert_eq!(is_open, opens && !cfg!(target_os = "macos"), "{said}");
        assert!(!said.contains("there is no WebGL"), "{said}");
    }
}

/// On Linux both drivers are open when the process enters its sandbox, on macOS none is.
/// In there WebGL's compiles a shader, makes a context and is given memory of Viz's, and
/// Viz draws what is in it. (On Windows a process's first thread has to begin it, which is
/// libtest's here: `tests/webgl_sandbox_windows.rs`.)
#[cfg(not(windows))]
#[test]
fn webgl_is_drawn_and_shown_in_the_sandbox() {
    const INSIDE: &str = "MACHOPO_TEST_IN_THE_GPU_SANDBOX";
    if std::env::var_os(INSIDE).is_none() {
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture"])
            .arg("webgl::webgl_is_drawn_and_shown_in_the_sandbox")
            .env(INSIDE, "1")
            .status()
            .unwrap();
        assert!(status.success(), "{status}");
        return;
    }
    #[cfg(target_os = "macos")]
    assert!(matches!(
        shell::gpu_sandbox::enter([]),
        Ok(viz::GpuSandbox::BeforeViz)
    ));
    let images = viz::GpuSharedImages::new();
    let mut renderer = viz::WgpuRenderer::offscreen(SIZE, Arc::clone(&images)).unwrap();
    let webgl = viz::WebGl::new(Arc::clone(&images), viz::WatchedThread::default(), |_| {});
    webgl.open(WebGlDrivers::Any);
    #[cfg(target_os = "linux")]
    shell::gpu_sandbox::linux::enter_or_end();
    assert!(std::fs::File::open("/etc/passwd").is_err(), "it is outside");

    draws_and_shows(&webgl, images, &mut renderer);
}
