//! The browser raises its limit on open files as it starts, its renderers
//! taking it after it (Chromium's `BrowserMainLoop::IncreaseFdLimit`): its
//! connections, channels and databases take a file each.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

use crate::automation_pipe::start_machopo;

/// The soft and hard limits on open files `limits` (a `/proc/*/limits`)
/// says.
fn open_files(limits: &str) -> (String, String) {
    let line = limits
        .lines()
        .find(|line| line.starts_with("Max open files"))
        .expect("a limit on open files");
    let mut words = line.split_whitespace().skip(3);
    (
        words.next().unwrap().to_owned(),
        words.next().unwrap().to_owned(),
    )
}

/// Ended as the test does, as it fails too.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_browser_raises_its_limit_on_open_files_to_the_hard_one() {
    let (_, hard) = open_files(&std::fs::read_to_string("/proc/self/limits").unwrap());
    // Started with a lower one than its shell's, which may have the hard
    // one already.
    let mut command = Command::new("sh");
    command
        .args([
            "-c",
            r#"ulimit -S -n 512 && exec "$0" "$@""#,
            env!("CARGO_BIN_EXE_machopo"),
            "--remote-debugging-pipe",
            "--headless",
            "--test-fonts",
            crate::automation_pipe::GPU_PROCESS,
            "--remote-debugging-port=0",
            shell::DISABLE_ACCELERATED_VIDEO_DECODE_SWITCH,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // Its pipe, kept open till the test is over: it ends as the pipe does.
    let (child, _input, _output) = start_machopo(&mut command);
    let mut browser = Running(child);
    // Kept open till the test is over, so writing to it doesn't fail.
    let mut stderr = BufReader::new(browser.0.stderr.take().unwrap()).lines();
    // It raises the limit before it listens.
    let listening = stderr
        .by_ref()
        .map_while(Result::ok)
        .any(|line| line.starts_with("DevTools listening on"));
    assert!(listening, "machopo says where it listens");
    let limits = std::fs::read_to_string(format!("/proc/{}/limits", browser.0.id())).unwrap();
    assert_eq!(open_files(&limits), (hard.clone(), hard));
}
