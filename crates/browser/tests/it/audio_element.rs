//! A page's `<audio>`, from its file on a server to the device (one that is
//! heard by the test alone): what it is told on the way, what it asks the
//! server for, and what becomes of a file that isn't there or can't be played.

use std::sync::{Arc, Mutex};

use browser::{AudioService, RendererLauncher};
use net::test_server::{Gate, Route, TestServer};

use crate::dom_storage::titles_until;
use crate::navigation::{
    SCRIPT_ENGINES, TIMEOUT, in_memory, server, tab_in, tab_shown, tab_with_renderer_flags,
};
use crate::renderer_process::launching;

const RATE: u32 = 8_000;

/// A file `frames` long of one level, a quarter of the loudest.
fn wav(frames: u32) -> Vec<u8> {
    let mut file = Vec::new();
    file.extend(b"RIFF");
    file.extend((36 + frames * 2).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16_u32.to_le_bytes());
    // PCM, of one channel.
    file.extend([1, 0, 1, 0]);
    file.extend(RATE.to_le_bytes());
    file.extend((RATE * 2).to_le_bytes());
    file.extend([2, 0, 16, 0]);
    file.extend(b"data");
    file.extend((frames * 2).to_le_bytes());
    for _ in 0..frames {
        file.extend(8_192_i16.to_le_bytes());
    }
    file
}

/// What was heard: the samples that aren't silent, on the left.
type Heard = Arc<Mutex<Vec<f32>>>;

/// The title that the page at `server`'s `/` ends with, which begins with `[`,
/// in a renderer that `launcher` launches and that plays without the user's
/// acting; and what was heard.
fn title_and_sound(launcher: RendererLauncher, server: &TestServer) -> (String, Vec<f32>) {
    let heard = Heard::default();
    let hears = heard.clone();
    let manager = audio::FakeAudioManager::new(48_000, move |frames: &[audio::StereoFrame]| {
        let left = frames.iter().map(|[left, _]| *left);
        hears
            .lock()
            .unwrap()
            .extend(left.filter(|left| left.abs() > 0.001));
    });
    let partition = in_memory().with_audio(AudioService::new(Box::new(manager)));
    let flags = browser::RendererFlags {
        autoplay_without_gesture: true,
        ..crate::window_open::flags(false)
    };
    let (mut web_contents, host_rx) =
        tab_shown(tab_with_renderer_flags(launcher, flags, partition));
    web_contents.navigate(server.url("/"));
    let title = titles_until(&mut web_contents, &host_rx, |title| title.starts_with('['));
    web_contents.shutdown();
    let heard = std::mem::take(&mut *heard.lock().unwrap());
    (title, heard)
}

fn title(server: &TestServer) -> String {
    title_and_sound(RendererLauncher::InProcess(SCRIPT_ENGINES), server).0
}

fn html(page: impl Into<Vec<u8>>) -> Route {
    Route::ok("text/html", page)
}

/// Half as loud as the file is, and as long, whichever process the page is in.
#[test]
fn what_an_element_plays_is_heard_to_its_end() {
    const PAGE: &str = r"<!DOCTYPE html><audio id=a></audio><script>
const told = [];
for (const type of ['loadstart', 'durationchange', 'loadedmetadata', 'loadeddata',
                    'canplay', 'canplaythrough', 'play', 'playing', 'waiting', 'pause',
                    'ended', 'error', 'emptied', 'abort'])
  a.addEventListener(type, () => told.push(type));
a.volume = 0.5;
a.src = '/a.wav';
a.play().then(() => told.push('played'), (e) => told.push(e.name));
a.addEventListener('ended', () => {
  told.push(a.currentTime, a.duration, a.played.end(0), a.networkState);
  document.title = JSON.stringify(told);
});
</script>";
    let server = server(&[
        ("/", html(PAGE)),
        ("/a.wav", Route::ok("audio/wav", wav(RATE / 4))),
    ]);
    std::thread::scope(|scope| {
        for launcher in [
            RendererLauncher::InProcess(SCRIPT_ENGINES),
            launching("a renderer"),
        ] {
            let server = &server;
            scope.spawn(move || {
                let (title, heard) = title_and_sound(launcher, server);
                assert_eq!(
                    title,
                    concat!(
                        r#"["play","waiting","loadstart","durationchange","loadedmetadata","#,
                        r#""loadeddata","canplay","playing","played","canplaythrough","#,
                        r#""pause","ended",0.25,0.25,0.25,1]"#
                    )
                );
                // Its beginning and end aren't as sharp as the file has them,
                // at another rate.
                let level = heard.iter().filter(|left| (**left - 0.125).abs() < 0.01);
                let count = level.count();
                assert!((11_500..=12_100).contains(&count), "{count}");
                assert!(heard.len() < 12_500, "{}", heard.len());
            });
        }
    });
}

/// What it asks for, and how: all of it, as it is.
#[test]
fn the_request_for_an_elements_file() {
    const PAGE: &str = r"<!DOCTYPE html><audio src=/a.wav></audio><script>
document.querySelector('audio').onloadedmetadata = () => document.title = '[]';
</script>";
    let server = server(&[
        ("/", html(PAGE)),
        ("/a.wav", Route::ok("audio/wav", wav(RATE))),
    ]);
    title(&server);
    let requests = server.requests();
    let asked: Vec<_> = requests
        .iter()
        .filter(|request| request.target == "/a.wav")
        .collect();
    assert_eq!(asked.len(), 1);
    for (name, value) in [
        ("sec-fetch-dest", Some("audio")),
        ("sec-fetch-mode", Some("no-cors")),
        ("sec-fetch-site", Some("same-origin")),
        ("accept-encoding", Some("identity")),
        ("range", None),
        ("referer", Some(&*server.url("/"))),
    ] {
        assert_eq!(asked[0].header(name), value, "{name}");
    }
}

/// Each `src`'s error, with why, and what `play()`'s promise is rejected with.
#[test]
fn files_that_cant_be_played() {
    let other = server(&[
        ("/a.wav", Route::ok("audio/wav", wav(RATE))),
        ("/none.wav", Route::ok("audio/wav", "no sound at all")),
    ]);
    let refused = net::test_server::refused_port();
    let page = format!(
        r"<!DOCTYPE html><script>
const errors = [];
const next = (sources) => {{
  if (!sources.length) {{
    document.title = JSON.stringify(errors);
    return;
  }}
  const a = new Audio(sources[0]);
  if (sources[0].includes('#cors')) a.crossOrigin = 'anonymous';
  const rejected = a.play().catch((e) => e.name);
  a.onerror = async () => {{
    errors.push([a.error.code, a.error.message, await rejected, a.networkState]);
    next(sources.slice(1));
  }};
}};
next(['/gone.wav', '/page', 'http://127.0.0.1:{}/', '{}', '{}']);
</script>",
        refused.port(),
        other.url("/none.wav"),
        other.url("/a.wav#cors"),
    );
    let server = server(&[
        ("/", html(page)),
        ("/page", html("<!DOCTYPE html><p>No sound.")),
    ]);
    assert_eq!(
        title(&server),
        concat!(
            r#"[[4,"MEDIA_ELEMENT_ERROR: Format error","NotSupportedError",3],"#,
            r#"[4,"DEMUXER_ERROR_COULD_NOT_OPEN","NotSupportedError",3],"#,
            r#"[4,"MEDIA_ELEMENT_ERROR: Format error","NotSupportedError",3],"#,
            // Of another origin, which the page is told nothing of.
            r#"[4,"","NotSupportedError",3],"#,
            r#"[4,"MEDIA_ELEMENT_ERROR: Format error","NotSupportedError",3]]"#
        )
    );
}

/// The connection ends in the middle of the file.
#[test]
fn a_file_that_breaks_off() {
    const PAGE: &str = r"<!DOCTYPE html><script>
const a = new Audio('/a.wav');
a.preload = 'auto';
let duration;
a.onloadedmetadata = () => duration = a.duration;
a.onerror = () =>
  document.title = JSON.stringify([duration, a.error.code, a.error.message, a.networkState]);
</script>";
    let file = wav(RATE);
    let len = file.len().to_string();
    let broken = Route::ok("audio/wav", file[..file.len() / 4].to_vec())
        .with_header("Content-Length", &len)
        .close_delimited();
    let server = server(&[("/", html(PAGE)), ("/a.wav", broken)]);
    assert_eq!(title(&server), r#"[1,2,"PIPELINE_ERROR_READ",1]"#);
}

/// The first `<source>` that there is, and that is sound.
#[test]
fn a_source_after_those_that_cant_be_played() {
    const PAGE: &str = r"<!DOCTYPE html><audio>
<source src=/gone.wav><source src=/page><source src=/a.wav>
</audio><script>
let failed = 0;
const a = document.querySelector('audio');
for (const source of document.querySelectorAll('source')) source.onerror = () => ++failed;
a.onloadeddata = () =>
  document.title = JSON.stringify([failed, new URL(a.currentSrc).pathname, a.error]);
</script>";
    let server = server(&[
        ("/", html(PAGE)),
        ("/page", html("<!DOCTYPE html><p>No sound.")),
        ("/a.wav", Route::ok("audio/wav", wav(RATE))),
    ]);
    assert_eq!(title(&server), r#"[2,"/a.wav",null]"#);
}

/// The last `<source>` hears that it failed once there is no other to go on
/// to: the element waits for one.
#[test]
fn no_source_is_left_when_the_last_fails() {
    const PAGE: &str = r"<!DOCTYPE html><audio><source src=/gone.wav></audio><script>
const a = document.querySelector('audio');
document.querySelector('source').onerror = () =>
  document.title = JSON.stringify([a.networkState, a.error]);
</script>";
    let server = server(&[("/", html(PAGE))]);
    assert_eq!(title(&server), "[3,null]");
}

/// Where the policy doesn't let it go, by a redirect: it isn't asked for there.
#[test]
fn a_redirect_the_content_security_policy_refuses() {
    const PAGE: &str = r"<!DOCTYPE html><script>
const told = [];
const tell = (what) => {
  told.push(what);
  if (told.length == 2) document.title = JSON.stringify(told.sort());
};
document.addEventListener('securitypolicyviolation', (e) => tell(e.effectiveDirective));
const a = new Audio('/moved.wav');
a.onerror = () => tell('error ' + a.error.code);
a.onloadedmetadata = () => tell('loaded');
</script>";
    let other = server(&[("/a.wav", Route::ok("audio/wav", wav(RATE)))]);
    let server = server(&[
        (
            "/",
            html(PAGE).with_header("Content-Security-Policy", "media-src 'self'"),
        ),
        ("/moved.wav", Route::redirect(302, &other.url("/a.wav"))),
    ]);
    assert_eq!(title(&server), r#"["error 4","media-src"]"#);
    assert!(other.requests().is_empty());
}

/// One made by the page: its URL is needed no longer than till it is asked for.
#[test]
fn a_blobs_sound() {
    const PAGE: &str = r"<!DOCTYPE html><script>
(async () => {
  const url = URL.createObjectURL(await (await fetch('/a.wav')).blob());
  const a = new Audio(url);
  a.onloadstart = () => URL.revokeObjectURL(url);
  a.onerror = () => document.title = '[' + a.error.message + ']';
  a.oncanplaythrough = () => {
    const none = new Audio(url);
    none.onerror = () => document.title = JSON.stringify([a.duration, none.error.code]);
  };
  a.preload = 'auto';
})();
</script>";
    let server = server(&[
        ("/", html(PAGE)),
        ("/a.wav", Route::ok("audio/wav", wav(RATE))),
    ]);
    assert_eq!(title(&server), "[1,4]");
}

/// The page goes, and with it the request for what it was to play.
#[test]
fn a_page_that_is_left_asks_for_no_more() {
    const PAGE: &str = r"<!DOCTYPE html><script>
const a = new Audio('/a.wav');
a.onloadstart = () => fetch('/asked').then(() => location.href = '/next');
</script>";
    let never = Gate::new();
    let server = server(&[
        ("/", html(PAGE)),
        ("/a.wav", Route::ok("audio/wav", wav(RATE)).held(&never)),
        ("/asked", Route::ok("text/plain", "")),
        ("/next", html("<title>next</title>")),
    ]);
    let (mut web_contents, host_rx) = tab_in(in_memory());
    web_contents.navigate(server.url("/"));
    titles_until(&mut web_contents, &host_rx, |title| title == "next");
    assert!(server.wait_for_abandoned("/a.wav", TIMEOUT));
    web_contents.shutdown();
}
