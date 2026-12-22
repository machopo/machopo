//! What the GPU process does alike on Linux and Windows, where it enters
//! its sandbox once its device is made. The sandbox itself is each
//! platform's own test (`gpu_sandbox_linux`, `gpu_sandbox_windows`).

use std::io::Read;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::automation_pipe::{Browser, gpu_pid};

/// A page with shapes, a gradient, text and a filter: each a shader of
/// Viz's.
pub(crate) const PAGE: &str = "data:text/html,<body style='margin: 0; \
    background: linear-gradient(red, blue)'><div style='width: 120px; height: 60px; \
    border-radius: 12px; background: lime; filter: blur(3px)'></div>\
    <p style='font: 30px serif; opacity: 0.5'>Sandbox</p>";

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
