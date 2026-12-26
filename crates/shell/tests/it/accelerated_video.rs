//! A `<video>` whose pictures the computer's GPU decodes, in a whole machopo: its GPU
//! process is in its sandbox. The other tests' machopos are told not to
//! ([`shell::DISABLE_ACCELERATED_VIDEO_DECODE_SWITCH`]).

use std::path::Path;
use std::process::{Command, Stdio};

use net::test_server::Route;
use serde_json::{Value, json};

use crate::automation_pipe::{Browser, GPU_PROCESS, script, server};

/// The video goes to one place after another, and a canvas has what is there each time.
/// Each is of another picture, and is found by starting at another key, or going on from
/// the one before: H.264's second key is one that pictures after it go back past.
const VISITS: &str = "
    const video = document.querySelector('video');
    const canvas = document.createElement('canvas');
    [canvas.width, canvas.height] = [video.videoWidth, video.videoHeight];
    const context = canvas.getContext('2d', { willReadFrequently: true });
    return (async () => {
      const seen = [];
      for (const n of [0, 12, 3, 13, 9, 23, 1, 17]) {
        await new Promise(resolve => {
          video.onseeked = resolve;
          video.currentTime = (n + 0.5) / 24;
        });
        context.drawImage(video, 0, 0);
        const { data } = context.getImageData(0, 0, canvas.width, canvas.height);
        const digest = await crypto.subtle.digest('SHA-256', data);
        seen.push(new Uint8Array(digest).join());
      }
      return seen;
    })();";

/// To script, and in the window. On Linux the driver may have been built without H.264,
/// for the patents on it: that is the CPU's then.
#[test]
#[ignore = "the GPU's driver decodes: run by hand"]
fn a_video_looks_the_same_whatever_decodes_it() {
    looks_the_same("moving.mp4", "video/mp4");
    looks_the_same("moving.webm", "video/webm");
}

fn looks_the_same(file: &str, mime: &str) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let video = std::fs::read(dir.join("../media/tests/data").join(file)).unwrap();
    let page = "<!DOCTYPE html><style>body { margin: 0 }</style>
        <video preload=auto src=video></video>";
    let server = server(&[
        ("/", Route::ok("text/html", page)),
        ("/video", Route::ok(mime, video)),
    ]);
    let of_the_gpu_process = "a video isn't decoded by the GPU process";
    // What Linux's GPU process says that its driver is for, before it is in its sandbox.
    let vp9_alone = "the GPU decodes [Vp9],";
    let [by_gpu, by_cpu] = [true, false].map(|by_gpu| {
        let log = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("shell-accelerated-{file}-{by_gpu}.log"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_machopo"));
        command
            .args(["--remote-debugging-pipe", "--headless", GPU_PROCESS])
            .args((!by_gpu).then_some(shell::DISABLE_ACCELERATED_VIDEO_DECODE_SWITCH))
            .env("RUST_LOG", "viz=info,renderer=info")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap());
        let mut browser = Browser::started(&mut command);
        let session = browser.attach();
        browser.navigate(&session, &server.url("/"));
        let seen = script(&mut browser, &session, VISITS, json!([])).unwrap();
        let window = browser.capture();
        assert!(browser.end().success());
        let said = std::fs::read_to_string(&log).unwrap();
        // The renderer asks for one, and says so if it has to do without.
        let has_none = !by_gpu || (mime == "video/mp4" && said.contains(vp9_alone));
        assert_eq!(
            said.contains(of_the_gpu_process),
            has_none,
            "{file}: {said}"
        );
        assert!(!said.contains("can't go on"), "{file}: {said}");
        (seen, window)
    });
    let Value::Array(seen) = &by_gpu.0 else {
        panic!("{:?}", by_gpu.0);
    };
    let mut different = seen.clone();
    different.sort_by_key(Value::to_string);
    different.dedup();
    assert_eq!(different.len(), 8, "{file}: one for each place");
    assert_eq!(by_gpu.0, by_cpu.0, "{file}");
    assert!(by_gpu.1 == by_cpu.1, "{file}: the window");
}
