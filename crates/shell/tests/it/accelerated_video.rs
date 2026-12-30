//! A `<video>` whose pictures the computer's GPU decodes, or the system without it, in a
//! whole machopo: its GPU process is in its sandbox. The other tests' machopos are told
//! not to use the GPU ([`shell::DISABLE_ACCELERATED_VIDEO_DECODE_SWITCH`]).

#[cfg(target_os = "macos")]
use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Stdio};

use net::test_server::{Route, TestServer};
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

/// What says that there is no decoder in the GPU process that does, of those that were
/// asked for.
const HAS_NONE: &str = "a video isn't decoded by the GPU process";

/// The system's software is reached from within the sandbox: only the hardware is found
/// not to decode it.
#[cfg(target_os = "macos")]
#[test]
fn the_systems_software_decodes_a_video() {
    let file = "moving.mp4";
    let (seen, _, said) = visits(&serving(file, "video/mp4"), file, false);
    let seen: BTreeSet<_> = seen.as_array().unwrap().iter().map(Value::as_str).collect();
    assert_eq!(seen.len(), 8, "one for each place");
    assert_eq!(said.matches(HAS_NONE).count(), 1, "{said}");
    assert!(!said.contains("can't go on"), "{said}");
}

/// H.264 can be played where the renderer has the system's decoder of it, wherever that
/// runs, and on macOS if there is a GPU process, whose system's are used. Sound is the
/// renderer's.
#[test]
fn what_can_be_played_goes_by_where_it_is_decoded() {
    const ASKED: &str = "
        const h264 = 'video/mp4; codecs=\"avc1.42E01E\"';
        const aac = 'audio/mp4; codecs=\"mp4a.40.2\"';
        const video = document.createElement('video');
        return [h264, aac].map(type =>
          [video.canPlayType(type) === 'probably', MediaSource.isTypeSupported(type)]);";
    let has_its_own = !cfg!(target_os = "macos");
    let server = server(&[("/", Route::ok("text/html", "<!DOCTYPE html>"))]);
    for viz_is in [GPU_PROCESS, "--in-process-gpu", "--single-process"] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_machopo"));
        command
            .args(["--remote-debugging-pipe", "--headless", viz_is])
            .arg(shell::DISABLE_ACCELERATED_VIDEO_DECODE_SWITCH)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut browser = Browser::started(&mut command);
        let session = browser.attach();
        browser.navigate(&session, &server.url("/"));
        let can_be = script(&mut browser, &session, ASKED, json!([])).unwrap();
        assert!(browser.end().success());
        let has_the_systems = cfg!(target_os = "macos") && viz_is == GPU_PROCESS;
        let h264 = has_its_own || has_the_systems;
        assert_eq!(can_be, json!([[h264, h264], [true, true]]), "{viz_is}");
    }
}

/// Who installed Linux may have it without an FFmpeg. A page is told so, and its video
/// plays from another source.
#[cfg(target_os = "linux")]
#[test]
fn without_the_systems_ffmpeg_there_is_vp9() {
    const PLAYED: &str = "
        const video = document.querySelector('video');
        const can = ['video/mp4; codecs=\"avc1.42E01E\"', 'audio/mp4; codecs=\"mp4a.40.2\"']
          .map(type => [video.canPlayType(type), MediaSource.isTypeSupported(type)]);
        return new Promise(resolve => {
          const say = () => resolve([can, video.currentSrc.split('/').pop()]);
          if (video.readyState >= 2) say(); else video.onloadeddata = say;
        });";
    // The linker looks here first, and what it finds is no library.
    let none = Path::new(env!("CARGO_TARGET_TMPDIR")).join("shell-no-ffmpeg");
    std::fs::create_dir_all(&none).unwrap();
    for version in 60..=63 {
        std::fs::write(none.join(format!("libavcodec.so.{version}")), "").unwrap();
    }
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../media/tests/data");
    let file = |name, kind| Route::ok(kind, std::fs::read(data.join(name)).unwrap());
    let page = "<!DOCTYPE html><video muted><source src=moving.mp4><source src=pictures.webm>";
    let server = server(&[
        ("/", Route::ok("text/html", page)),
        ("/moving.mp4", file("moving.mp4", "video/mp4")),
        ("/pictures.webm", file("pictures.webm", "video/webm")),
    ]);
    let mut command = Command::new(env!("CARGO_BIN_EXE_machopo"));
    command
        .args(["--remote-debugging-pipe", "--headless"])
        .arg(shell::DISABLE_ACCELERATED_VIDEO_DECODE_SWITCH)
        .env("LD_LIBRARY_PATH", &none)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut browser = Browser::started(&mut command);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let played = script(&mut browser, &session, PLAYED, json!([])).unwrap();
    assert!(browser.end().success());
    std::fs::remove_dir_all(&none).unwrap();
    let no = json!(["", false]);
    assert_eq!(played, json!([[no, no], "pictures.webm"]));
}

/// To script, and in the window. On Linux the driver may have been built without H.264,
/// for the patents on it: that is the CPU's then.
#[test]
#[ignore = "the GPU's driver decodes: run by hand"]
fn a_video_looks_the_same_whatever_decodes_it() {
    looks_the_same("moving.mp4", "video/mp4");
    looks_the_same("moving.webm", "video/webm");
}

/// How large it is, and its pixels.
type Window = ((u64, u64), Vec<u8>);

/// Has a page with the video in `file`.
fn serving(file: &str, mime: &'static str) -> TestServer {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let video = std::fs::read(dir.join("../media/tests/data").join(file)).unwrap();
    let page = "<!DOCTYPE html><style>body { margin: 0 }</style>
        <video preload=auto src=video></video>";
    server(&[
        ("/", Route::ok("text/html", page)),
        ("/video", Route::ok(mime, video)),
    ])
}

/// What is seen there, and in the window in the end, and what machopo says.
fn visits(server: &TestServer, file: &str, by_gpu: bool) -> (Value, Window, String) {
    let log = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("shell-accelerated-{file}-{by_gpu}.log"));
    let mut command = Command::new(env!("CARGO_BIN_EXE_machopo"));
    command
        .args(["--remote-debugging-pipe", "--headless", GPU_PROCESS])
        .arg(shell::NO_GPU_RASTER)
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
    (seen, window, std::fs::read_to_string(&log).unwrap())
}

fn looks_the_same(file: &str, mime: &'static str) {
    // What Linux's GPU process says that its driver is for, before it is in its sandbox.
    let vp9_alone = "the GPU decodes [Vp9],";
    // The same for both: the window has the page's address, too, and so its port.
    let server = serving(file, mime);
    let [by_gpu, by_cpu] = [true, false].map(|by_gpu| {
        let (seen, window, said) = visits(&server, file, by_gpu);
        // The renderer asks for one, and says so if it has to do without.
        let has_none = !by_gpu || (mime == "video/mp4" && said.contains(vp9_alone));
        assert_eq!(said.contains(HAS_NONE), has_none, "{file}: {said}");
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
