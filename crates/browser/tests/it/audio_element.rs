//! A page's `<audio>`, from its file on a server to the device (one that is
//! heard by the test alone): what it is told on the way, what it asks the
//! server for, and what becomes of a file that isn't there or can't be played.

use std::sync::{Arc, Mutex};
use std::time::Duration;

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

/// What was heard, on the left.
type Heard = Arc<Mutex<Vec<f32>>>;

/// The title that the page at `server`'s `/` ends with, which begins with `[`,
/// in a renderer that `launcher` launches and that plays without the user's
/// acting; and what was heard, but for silence.
fn title_and_sound(launcher: RendererLauncher, server: &TestServer) -> (String, Vec<f32>) {
    let (title, mut heard) = title_and_all_sound(launcher, server);
    heard.retain(|left| left.abs() > 0.001);
    (title, heard)
}

/// And with what silence there was.
fn title_and_all_sound(launcher: RendererLauncher, server: &TestServer) -> (String, Vec<f32>) {
    let heard = Heard::default();
    let hears = heard.clone();
    let manager = audio::FakeAudioManager::new(48_000, move |frames: &[audio::StereoFrame]| {
        let left = frames.iter().map(|[left, _]| *left);
        hears.lock().unwrap().extend(left);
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

/// What it asks for, and how: all of it, as it is, and in parts if it has them.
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
        ("range", Some("bytes=0-")),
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

/// What the requests for `target` said of the part that they were for, and
/// whether each was given up.
fn parts_asked_for(server: &TestServer, target: &str) -> Vec<(Option<String>, bool)> {
    let requests = server.requests().into_iter();
    requests
        .filter(|request| request.target == target)
        .map(|request| {
            let range = request.header("range").map(str::to_owned);
            (range, request.abandoned)
        })
        .collect()
}

/// What the first asks for.
fn all() -> Option<String> {
    Some("bytes=0-".to_owned())
}

/// More than fits between a server and a page that doesn't read it: the sockets
/// of both ends may take 10 MiB and more. A server that has got rid of all of a
/// file doesn't notice that it was given up.
const MUCH: u32 = 20 << 20;

/// [`wav`]'s sound, behind much that is of no use.
fn sound_far_on() -> Vec<u8> {
    let mut file = wav(RATE / 4);
    let sound = file.split_off(36);
    file.extend(b"junk");
    file.extend(MUCH.to_le_bytes());
    file.resize(file.len() + MUCH as usize, 0);
    file.extend(sound);
    let len = u32::try_from(file.len() - 8).unwrap();
    file[4..8].copy_from_slice(&len.to_le_bytes());
    file
}

const PLAYS: &str = r"<!DOCTYPE html><script>
const a = new Audio(FILE);
a.onended = () => document.title = JSON.stringify([a.duration]);
a.onerror = () => document.title = JSON.stringify([a.duration, a.error.message]);
a.play();
</script>";

fn plays(url: &str) -> Route {
    html(PLAYS.replace("FILE", &format!("'{url}'")))
}

/// Where the first request was led to, from where on it is needed. The page may
/// know nothing of the file, and the browser lets it through all the same.
#[test]
fn what_is_far_on_in_a_file_is_asked_for() {
    let file = Route::ok("audio/wav", sound_far_on()).with_header("ETag", "a");
    let other = server(&[("/a.wav", file.clone().with_ranges()), ("/none.wav", file)]);
    for (name, has_parts) in [("/a.wav", true), ("/none.wav", false)] {
        let moved = Route::redirect(302, &other.url(name));
        let server = server(&[("/", plays("/moved.wav")), ("/moved.wav", moved)]);
        let (title, heard) = title_and_sound(RendererLauncher::InProcess(SCRIPT_ENGINES), &server);
        assert_eq!(title, "[0.25]");
        assert!((11_500..12_500).contains(&heard.len()), "{}", heard.len());
        assert_eq!(parts_asked_for(&server, "/moved.wav").len(), 1);
        assert!(other.wait_for_abandoned(name, TIMEOUT), "{name}");
        let asked = parts_asked_for(&other, name);
        assert_eq!(asked[0], (all(), true), "{name}");
        let range = asked[1].0.as_deref().unwrap();
        let from = range.strip_prefix("bytes=").unwrap().trim_end_matches('-');
        assert!(from.parse::<u32>().unwrap() > MUCH - (1 << 20), "{range}");
        assert!(!asked[1].1, "{name}: all of it comes if there are no parts");
        assert_eq!(asked.len(), 2, "{name} {has_parts}: {asked:?}");
    }
}

/// The server breaks off in the middle, and sends the rest when it is asked for
/// that; which has to be of the same file, and from the same place.
#[test]
fn a_file_that_breaks_off_is_gone_on_with() {
    let file = wav(RATE / 4);
    let len = file.len().to_string();
    let half = file.len() / 2;
    let other = server(&[("/a.wav", Route::ok("audio/wav", file.clone()).with_ranges())]);
    for (tag, moved, plays_on) in [("a", false, true), ("b", false, false), ("a", true, false)] {
        let rest = if moved {
            Route::redirect(302, &other.url("/a.wav"))
        } else {
            Route::ok("audio/wav", file.clone())
                .with_header("ETag", tag)
                .with_ranges()
        };
        let broken = Route::ok("audio/wav", file[..half].to_vec())
            .with_header("Content-Length", &len)
            .with_header("ETag", "a")
            .close_delimited()
            .then(rest);
        let server = server(&[("/", plays("/a.wav")), ("/a.wav", broken)]);
        let (title, heard) = title_and_sound(RendererLauncher::InProcess(SCRIPT_ENGINES), &server);
        let (told, samples) = if plays_on {
            ("[0.25]", 11_500..12_500)
        } else {
            (r#"[0.25,"PIPELINE_ERROR_READ"]"#, 0..6_500)
        };
        assert_eq!(title, told, "{tag} {moved}");
        assert!(samples.contains(&heard.len()), "{}", heard.len());
        let asked = parts_asked_for(&server, "/a.wav");
        let rest = Some(format!("bytes={half}-"));
        assert_eq!(asked, [(all(), false), (rest, false)]);
        assert!(other.requests().is_empty(), "nobody asks there");
    }
}

/// There is enough before the user plays it: others may have its connection.
/// The rest is asked for as it is played.
#[test]
fn a_long_file_is_asked_for_again_as_it_is_played() {
    const PAGE: &str = r"<!DOCTYPE html><script>
const a = new Audio('/a.wav');
a.preload = 'auto';
let ahead;
a.onsuspend = () => {
  a.onsuspend = null;
  ahead = a.buffered.end(0);
  a.play();
};
a.ontimeupdate = () => {
  if (a.buffered.end(0) > ahead) document.title = JSON.stringify([a.duration, ahead]);
};
a.onerror = () => document.title = JSON.stringify([a.error.message]);
</script>";
    // Of four channels, at a rate as high as that: 1.5 MiB are a second.
    const FRAMES: u32 = 192_000;
    let mut file = wav(FRAMES * 4 * 24);
    // Ten seconds are downloaded ahead.
    assert!(file.len() > (FRAMES * 8 * 10 + MUCH) as usize);
    file[22] = 4;
    file[24..28].copy_from_slice(&FRAMES.to_le_bytes());
    file[28..32].copy_from_slice(&(FRAMES * 8).to_le_bytes());
    file[32] = 8;
    let server = server(&[
        ("/", html(PAGE)),
        ("/a.wav", Route::ok("audio/wav", file).with_ranges()),
    ]);
    let title = title(&server);
    let ahead = title.strip_prefix("[24,").unwrap().trim_end_matches(']');
    let ahead = ahead.parse::<f64>().unwrap() * f64::from(FRAMES * 8);
    assert!(server.wait_for_abandoned("/a.wav", TIMEOUT));
    let asked = parts_asked_for(&server, "/a.wav");
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!(asked[0], (all(), true));
    let range = asked[1].0.as_deref().unwrap();
    let from = range.strip_prefix("bytes=").unwrap().trim_end_matches('-');
    let from: f64 = from.parse().unwrap();
    assert!(from >= f64::from(FRAMES * 8 * 10), "{range}");
    assert!((from - ahead).abs() < 100.0, "{range}, from {ahead} on");
}

/// Several elements of a page that have the same short sound load it once, and
/// so does one that comes later, whatever the server says of its version.
#[test]
fn a_short_sound_is_loaded_once() {
    const PAGE: &str = r"<!DOCTYPE html><script>
const load = (then) => {
  const a = new Audio('/a.wav');
  a.oncanplaythrough = () => then(a);
  a.onerror = () => document.title = JSON.stringify([a.error.message]);
};
let left = 5;
for (let i = 0; i < 5; i++) load(() => {
  if (--left === 0) load((a) => document.title = JSON.stringify([a.duration]));
});
</script>";
    let sound = Route::ok("audio/wav", wav(RATE / 4))
        .with_header("Cache-Control", "max-age=60")
        .with_header("ETag", "W/\"v1\"")
        .with_pause_in_body(100, Duration::from_millis(200));
    for sound in [sound.clone().with_ranges(), sound] {
        let server = server(&[("/", html(PAGE)), ("/a.wav", sound)]);
        assert_eq!(title(&server), "[0.25]");
        assert_eq!(parts_asked_for(&server, "/a.wav"), [(all(), false)]);
    }
}

/// What a page had loaded of its file when it was left, the next one has
/// without loading it again: the server is asked only whether it is still that
/// file, and for what comes after.
#[test]
fn a_file_loaded_halfway_goes_on_in_the_next_page() {
    let page = |then: &str| {
        let script = r"<!DOCTYPE html><script>
const a = new Audio('/a.wav');
a.preload = 'auto';
a.onsuspend = () => { a.onsuspend = null; THEN };
a.onerror = () => document.title = JSON.stringify([a.error.message]);
</script>";
        html(script.replace("THEN", then))
    };
    // As much as one in memory may take, and not all of it at once.
    let file = wav((5 << 20) / 2);
    let sound = Route::ok("audio/wav", file)
        .with_header("ETag", "\"v1\"")
        .with_header("Cache-Control", "no-cache")
        .revalidated()
        .with_ranges();
    let ahead = "document.title = JSON.stringify([a.duration, a.buffered.end(0) >= 100])";
    let server = server(&[
        ("/", page("location = '/next'")),
        ("/next", page(ahead)),
        ("/a.wav", sound),
    ]);
    assert_eq!(title(&server), "[327.68,true]");
    let requests = server.requests().into_iter();
    let asked: Vec<_> = requests.filter(|r| r.target == "/a.wav").collect();
    assert_eq!(asked[0].header("if-none-match"), None);
    assert_eq!(asked[1].header("if-none-match"), Some("\"v1\""));
    // Two MiB are loaded ahead; less than a piece of what came may be lost.
    for rest in &asked[2..] {
        assert_eq!(rest.header("if-range"), Some("\"v1\""));
        let range = rest.header("range").unwrap();
        let from = range.strip_prefix("bytes=").unwrap();
        let from: usize = from.split_once('-').unwrap().0.parse().unwrap();
        assert!(from > (3 << 20) / 2, "{range}");
    }
}

/// It is heard from there on, and what is far on is asked for at once: the page
/// needn't wait for all that is before it.
#[test]
fn where_a_page_sends_its_sound() {
    const PAGE: &str = r"<!DOCTYPE html><script>
const a = new Audio('/a.wav');
const told = [];
const times = (ranges) => [...Array(ranges.length).keys()].map(
  (i) => [ranges.start(i), ranges.end(i)]);
for (const type of ['play', 'playing', 'waiting', 'seeking', 'seeked', 'pause', 'ended', 'error'])
  a.addEventListener(type, () => told.push(type));
const once = (type) => new Promise((done) => a.addEventListener(type, done, { once: true }));
(async () => {
  await once('loadeddata');
  told.push(times(a.seekable));
  a.currentTime = 599.75;
  told.push(a.seeking, a.currentTime);
  await once('seeked');
  told.push(a.seeking, a.currentTime);
  // Or it may have to wait.
  if (a.readyState < a.HAVE_FUTURE_DATA) await once('canplay');
  a.play();
  await once('ended');
  // From its start again, but not for long.
  a.play();
  told.push(a.currentTime);
  await once('playing');
  a.currentTime = 599.875;
  await once('ended');
  told.push(a.played.end(a.played.length - 1));
  document.title = JSON.stringify(told);
})();
</script>";
    // It is loud at its end only.
    let mut file = wav(600 * RATE);
    let loud = file.len() - RATE as usize / 2;
    file[44..loud].fill(0);
    let server = server(&[
        ("/", html(PAGE)),
        ("/a.wav", Route::ok("audio/wav", file).with_ranges()),
    ]);
    let (title, heard) = title_and_sound(RendererLauncher::InProcess(SCRIPT_ENGINES), &server);
    assert_eq!(
        title,
        concat!(
            r#"[[[0,600]],true,599.75,"seeking","seeked",false,599.75,"play","playing","#,
            r#""pause","ended",0,"seeking","play","waiting","seeked","playing","seeking","#,
            r#""waiting","seeked","playing","pause","ended",600]"#
        )
    );
    // A quarter of a second, and an eighth.
    assert!((17_500..18_500).contains(&heard.len()), "{}", heard.len());
    let asked = parts_asked_for(&server, "/a.wav");
    let range = asked[1].0.as_deref().unwrap();
    let from = range.strip_prefix("bytes=").unwrap().trim_end_matches('-');
    assert!(from.parse::<usize>().unwrap() > loud - (1 << 20), "{range}");
}

/// What is heard is the file again and again, and nothing in between.
#[test]
fn a_sound_that_loops_has_no_gaps() {
    const PAGE: &str = r"<!DOCTYPE html><script>
const a = new Audio('/a.wav');
a.loop = true;
const told = [];
let rounds = 0;
for (const type of ['play', 'playing', 'waiting', 'seeking', 'seeked', 'pause', 'ended', 'error'])
  a.addEventListener(type, () => told.push(type));
a.addEventListener('seeked', () => {
  told.push(a.readyState, a.ended);
  if (++rounds == 3) a.loop = false;
});
a.addEventListener('ended', () => {
  told.push(a.currentTime, a.ended, a.played.length, a.played.end(0));
  document.title = JSON.stringify(told);
});
a.play();
</script>";
    const FRAMES: u32 = RATE / 4;
    // It gets louder from its start to its end: from a tenth to a fifth.
    let mut file = wav(FRAMES);
    for (at, sample) in (0..FRAMES).zip(file[44..].chunks_mut(2)) {
        let level = (3_277 + 3_277 * at / FRAMES) as i16;
        sample.copy_from_slice(&level.to_le_bytes());
    }
    let server = server(&[("/", html(PAGE)), ("/a.wav", Route::ok("audio/wav", file))]);
    let launcher = RendererLauncher::InProcess(SCRIPT_ENGINES);
    let (title, heard) = title_and_all_sound(launcher, &server);
    // A page that is late to say that it is enough hears it once more.
    let round = r#""seeking","seeked",4,false,"#;
    let told = title.matches(round).count();
    assert!(told >= 3, "{title}");
    assert_eq!(
        title.replace(round, ""),
        r#"["play","waiting","playing","pause","ended",0.25,true,1,0.25]"#
    );

    // Where the loudest was last, before each time that it is the least loud.
    let (mut turns, mut loudest) = (0, None);
    for (at, left) in heard.iter().enumerate() {
        if *left > 0.195 {
            loudest = Some(at);
        } else if (0.09..0.105).contains(left)
            && let Some(loudest) = loudest.take()
        {
            turns += 1;
            // Of the conversion to the device's rate, 3 ms have some of both.
            assert!(at - loudest < 48 * 3, "{} frames", at - loudest);
        }
    }
    assert!(turns >= told, "{turns}, {told}");
}
