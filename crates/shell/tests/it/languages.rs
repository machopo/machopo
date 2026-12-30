//! What `machopo --lang` tells pages, in every place that tells them: the
//! requests' `Accept-Language`, `navigator`, `Intl`'s default locale, SVG's
//! `systemLanguage` and the words the browser itself puts into a page. In
//! processes of machopo's, as the default locale of `Intl` is a process's.

use net::test_server::Route;
use serde_json::json;

use crate::automation_pipe::{Browser, other_site, script, server};

/// What a script is told: of a window, and of a worker.
const TOLD: &str = "const told = () => [navigator.language, navigator.languages.join(),
    Intl.DateTimeFormat().resolvedOptions().locale].join(' ');";

/// Which of these the user reads, and what a field that has to be filled in
/// says.
const SHOWN: &str = r#"
<svg width=10 height=10><switch>
<rect id=de systemLanguage=de width=1 height=1 /><rect id=ja systemLanguage=ja width=1 height=1 />
<rect id=zh systemLanguage=zh width=1 height=1 /><rect id=en systemLanguage=en width=1 height=1 />
</switch></svg><input required>
<script>
const shown = () => [...document.querySelectorAll('rect')]
  .filter(rect => rect.getBoundingClientRect().width > 0).map(rect => rect.id).join() +
  ' ' + document.querySelector('input').validationMessage;
</script>"#;

/// What the page at `/` says each script was told, and the `Accept-Language`
/// of each request.
fn seen(args: &[&str]) -> (serde_json::Value, Vec<(String, String)>) {
    let page = Route::ok("text/html", "");
    let server = server(&[("/", page)]);
    let frame = other_site(&server, "/frame");
    let page = format!(
        "<!DOCTYPE html>{SHOWN}<script>{TOLD}
        const heard = (from, start) =>
          new Promise(resolve => {{ from.onmessage = event => resolve(event.data); start?.(); }});
        const shared = new SharedWorker('/shared.js').port;
        const frame = document.createElement('iframe');
        frame.src = '{frame}';
        const all = Promise.all([
          fetch('/fetched').then(() => told()),
          heard(new Worker('/worker.js')),
          heard(shared),
          heard(window, () => document.body.append(frame)),
        ]);
        </script>"
    );
    let framed = format!(
        "<!DOCTYPE html>{SHOWN}<script>{TOLD}
        onload = () => parent.postMessage(told() + ' ' + shown(), '*');
        </script>"
    );
    server.serve("/", Route::ok("text/html", page));
    server.serve("/frame", Route::ok("text/html", framed));
    server.serve("/fetched", Route::ok("text/plain", ""));
    let script_of = |body: String| Route::ok("text/javascript", body);
    let worker = format!("{TOLD} fetch('/by-worker').then(() => postMessage(told()));");
    server.serve("/worker.js", script_of(worker));
    server.serve("/by-worker", Route::ok("text/plain", ""));
    let shared = format!("{TOLD} onconnect = event => event.ports[0].postMessage(told());");
    server.serve("/shared.js", script_of(shared));

    let mut browser = Browser::start_with_args_and_env(args, &[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let read = "return all.then(all => [...all, shown()])";
    let told = script(&mut browser, &session, read, json!([])).unwrap();
    let requests = server.requests();
    let asked = requests.iter().map(|request| {
        let header = request.header("accept-language").unwrap_or("none");
        (request.target.clone(), header.to_owned())
    });
    let mut asked: Vec<_> = asked
        .filter(|(target, _)| target != "/favicon.ico")
        .collect();
    asked.sort();
    (told, asked)
}

/// The values are Chrome's, started with the same `--lang`.
#[test]
fn a_page_is_told_the_same_languages_everywhere() {
    let traditional = (
        "zh-TW zh-TW,zh,en-US,en zh-TW",
        "zh 請填寫這個欄位。",
        "zh-TW,zh;q=0.9,en-US;q=0.8,en;q=0.7",
    );
    let japanese = (
        "ja ja,en-US,en ja",
        "ja このフィールドに入力してください。",
        "ja,en-US;q=0.9,en;q=0.8",
    );
    // The UI has no German, and pages are told of it all the same.
    let german = (
        "de-DE de-DE,de,en-US,en de",
        "de Please fill out this field.",
        "de-DE,de;q=0.9,en-US;q=0.8,en;q=0.7",
    );
    let english = (
        "en-US en-US,en en-US",
        "en Please fill out this field.",
        "en-US,en;q=0.9",
    );
    for (args, (told, shown, header)) in [
        (&["--lang=zh-TW"][..], traditional),
        (&["--lang=ja"], japanese),
        (&["--lang=ja", "--single-process"], japanese),
        (&["--lang=de-AT"], german),
        // Whatever this machine's are.
        (&[], english),
    ] {
        let (seen, asked) = seen(args);
        let framed = format!("{told} {shown}");
        assert_eq!(seen, json!([told, told, told, framed, shown]), "{args:?}");
        let targets = [
            "/",
            "/by-worker",
            "/fetched",
            "/frame",
            "/shared.js",
            "/worker.js",
        ];
        let expected = targets.map(|target| (target.to_owned(), header.to_owned()));
        assert_eq!(asked, expected, "{args:?}");
    }
}
