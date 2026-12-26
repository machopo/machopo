//! What draws WebGL, in a whole machopo: its GPU process is in its sandbox.

use std::path::Path;
use std::process::{Command, Stdio};

use crate::automation_pipe::{Browser, GPU_PROCESS};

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
        assert_eq!(said.contains("WebGL can be drawn"), opens, "{said}");
        assert!(!said.contains("there is no WebGL"), "{said}");
    }
}
