//! Wasm documents in a whole browser: a document that declares its scripts
//! wasm (`<meta name="script" content="wasm">`) runs the components its
//! `<script type="application/wasm" src>`s name, served as
//! `application/wasm`, and what they add to the page is drawn; one that
//! isn't served so, or isn't there, is a failed subresource and doesn't
//! run; a document that doesn't declare it fetches and runs none. (What
//! the page does between such documents is the scenario `wasm-document`.)

use std::path::PathBuf;

use gfx::Size;
use shell::headless::{self, Frame};

/// A page with `html` in this test's scratch directory, the page guest
/// beside it as `page.wasm` and, the same bytes, as `page.bin` (not
/// `application/wasm`); its `file:` URL.
pub(crate) fn page(name: &str, html: &str) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("shell-wasm-documents");
    std::fs::create_dir_all(&dir).unwrap();
    let guest =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../dom_wasm/tests/guests/page.wasm");
    // Once for all the tests: they run at once and share the directory,
    // and a copy made while another test's page is fetching the guest
    // hands it a file cut short, which loads and runs nothing.
    static COPIED: std::sync::Once = std::sync::Once::new();
    COPIED.call_once(|| {
        for copy in ["page.wasm", "page.bin"] {
            std::fs::copy(&guest, dir.join(copy)).unwrap();
        }
    });
    let path = dir.join(name);
    std::fs::write(&path, html).unwrap();
    net::file_url(&path).expect("an absolute path")
}

fn render(url: &str) -> Frame {
    headless::render(url, Size::new(200, 100), 1.0, true).expect("the page renders")
}

/// The page with `head` in its head and one script, `script`: the guest's
/// `hello` case appends a paragraph to the root element.
pub(crate) fn document(head: &str, script: &str) -> String {
    format!(r#"<!DOCTYPE html><html data-case="hello"><head>{head}</head><body>{script}"#)
}

pub(crate) const META: &str = r#"<meta name="script" content="wasm">"#;

#[test]
fn a_wasm_documents_script_runs_and_what_it_adds_is_drawn() {
    let ran = render(&page(
        "runs.html",
        &document(
            META,
            r#"<script type="application/wasm" src="page.wasm"></script>"#,
        ),
    ));
    assert_eq!(ran.failed_subresources, [""; 0]);
    // The same page with no script draws nothing.
    let empty = render(&page("empty.html", &document(META, "")));
    assert!(ran.pixels != empty.pixels, "the guest's paragraph is drawn");
}

#[test]
fn a_wasm_script_not_served_as_wasm_fails_to_load() {
    let failed = render(&page(
        "not-wasm.html",
        &document(
            META,
            r#"<script type="application/wasm" src="page.bin"></script>"#,
        ),
    ));
    assert_eq!(
        failed.failed_subresources.len(),
        1,
        "{:?}",
        failed.failed_subresources
    );
    assert!(failed.failed_subresources[0].contains("page.bin"));
    let empty = render(&page("empty.html", &document(META, "")));
    assert!(failed.pixels == empty.pixels, "it didn't run");
}

#[test]
fn a_wasm_script_that_isnt_there_fails_to_load() {
    let failed = render(&page(
        "missing.html",
        &document(
            META,
            r#"<script type="application/wasm" src="none.wasm"></script>"#,
        ),
    ));
    assert_eq!(
        failed.failed_subresources.len(),
        1,
        "{:?}",
        failed.failed_subresources
    );
    assert!(failed.failed_subresources[0].contains("none.wasm"));
}

/// Without the declaration the document is a JS one: its wasm script is
/// of a type it doesn't run, not fetched.
#[test]
fn a_document_that_doesnt_declare_it_runs_no_wasm() {
    let script = r#"<script type="application/wasm" src="none.wasm"></script>"#;
    let js = render(&page("js.html", &document("", script)));
    assert_eq!(js.failed_subresources, [""; 0], "not fetched");
    // Nor with a `<meta>` of another name, or another content.
    for head in [
        r#"<meta name="scripts" content="wasm">"#,
        r#"<meta name="script" content="js">"#,
    ] {
        let other = render(&page("other.html", &document(head, script)));
        assert_eq!(other.failed_subresources, [""; 0], "{head}");
    }
    // Nor a document that isn't `text/html`, whatever it declares.
    let xhtml = render(&page("declares.xhtml", &document(META, script)));
    assert_eq!(xhtml.failed_subresources, [""; 0], "XHTML");
}

/// JS in a wasm document isn't run, nor fetched: only wasm scripts are.
#[test]
fn a_wasm_document_runs_no_js() {
    let page = render(&page(
        "no-js.html",
        &document(
            META,
            r#"<script src="none.js"></script><script>document.body.append("JS")</script>"#,
        ),
    ));
    assert_eq!(page.failed_subresources, [""; 0], "not fetched");
    let empty = render(&self::page("empty.html", &document(META, "")));
    assert!(page.pixels == empty.pixels, "it didn't run");
}

/// A page whose `<iframe>`, the whole of the frame, shows `child`: with
/// `head` in its head, a wasm document if that declares it.
fn framing(head: &str, child: &str) -> String {
    format!(
        r#"<!DOCTYPE html><html><head>{head}</head><body style="margin: 0"><iframe src="{child}" style="display: block; width: 200px; height: 100px; border: 0"></iframe>"#
    )
}

/// The children the framing pages show: a wasm document whose script adds
/// a paragraph, and the same with no script.
fn framed_children(prefix: &str) -> (String, String) {
    let runs = format!("{prefix}-child-runs.html");
    let empty = format!("{prefix}-child-empty.html");
    page(
        &runs,
        &document(
            META,
            r#"<script type="application/wasm" src="page.wasm"></script>"#,
        ),
    );
    page(&empty, &document(META, ""));
    (runs, empty)
}

/// A wasm document in a JS document's `<iframe>` runs its script: the
/// frame's document is of the other engine, so it is in a renderer of its
/// own, whose engine is the wasm one.
#[test]
fn a_wasm_document_in_a_js_documents_iframe_runs_its_script() {
    let (runs, empty) = framed_children("in-js");
    let ran = render(&page("in-js-runs.html", &framing("", &runs)));
    assert_eq!(ran.failed_subresources, [""; 0]);
    let none = render(&page("in-js-empty.html", &framing("", &empty)));
    assert!(ran.pixels != none.pixels, "the guest's paragraph is drawn");
}

/// A JS document in a wasm document's `<iframe>` is loaded and drawn, as
/// in a JS document's: the iframe has a frame, and its document, of the
/// other engine, is in a renderer of its own.
#[test]
fn a_js_document_in_a_wasm_documents_iframe_is_drawn() {
    let child = |name: &str, body: &str| {
        page(
            name,
            &format!(r#"<!DOCTYPE html><body style="margin: 0">{body}"#),
        );
        name.to_owned()
    };
    let says = child("in-wasm-js-says.html", "<p>hello</p>");
    let empty = child("in-wasm-js-empty.html", "");
    let drawn = render(&page("in-wasm-js.html", &framing(META, &says)));
    assert_eq!(drawn.failed_subresources, [""; 0]);
    let none = render(&page("in-wasm-js-none.html", &framing(META, &empty)));
    assert!(
        drawn.pixels != none.pixels,
        "the child's paragraph is drawn"
    );
    let in_js = render(&page("in-js-js.html", &framing("", &says)));
    assert!(drawn.pixels == in_js.pixels, "as a JS document's iframe");
}

/// A wasm document in a wasm document's `<iframe>` runs its own script,
/// in the same renderer: what its guest adds to it is drawn in the frame,
/// as in a JS document's iframe (where it is in a renderer of its own),
/// and the page's load is reached.
#[test]
fn a_wasm_document_in_a_wasm_documents_iframe_runs_its_script() {
    let (runs, empty) = framed_children("in-wasm");
    let ran = render(&page("in-wasm-runs.html", &framing(META, &runs)));
    assert_eq!(ran.failed_subresources, [""; 0]);
    let none = render(&page("in-wasm-empty.html", &framing(META, &empty)));
    assert!(ran.pixels != none.pixels, "the child's guest ran");
    let in_js = render(&page("in-wasm-as-js.html", &framing("", &runs)));
    assert!(ran.pixels == in_js.pixels, "as in a JS document's iframe");
}

/// A wasm document's `srcdoc` iframe is a wasm document whatever it
/// declares, in its parent's renderer: its wasm script runs (its URL
/// resolved against its parent's), and JS in it doesn't.
#[test]
fn a_wasm_documents_srcdoc_is_a_wasm_document() {
    let srcdoc = |head: &str, content: &str| {
        format!(
            r#"<!DOCTYPE html><html><head>{head}</head><body style="margin: 0"><iframe srcdoc='{content}' style="display: block; width: 200px; height: 100px; border: 0"></iframe>"#
        )
    };
    const GUEST: &str =
        r#"<html data-case="hello"><script type="application/wasm" src="page.wasm"></script>"#;
    const JS: &str = r#"<html><script>document.documentElement.append("hello")</script>"#;
    let ran = render(&page("srcdoc-runs.html", &srcdoc(META, GUEST)));
    assert_eq!(ran.failed_subresources, [""; 0]);
    let none = render(&page("srcdoc-empty.html", &srcdoc(META, "<html>")));
    assert!(ran.pixels != none.pixels, "the srcdoc's guest ran");
    let js = render(&page("srcdoc-js.html", &srcdoc(META, JS)));
    assert!(js.pixels == none.pixels, "its JS didn't run");
    // In a JS document it is a JS document: the same markup's JS runs.
    let in_js = render(&page("srcdoc-in-js.html", &srcdoc("", JS)));
    assert!(
        in_js.pixels != none.pixels,
        "a JS document's srcdoc runs JS"
    );
}

/// A page of `tests/scenarios/pages`, at 800 by 600.
fn scenario_page(name: &str) -> Frame {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/scenarios/pages")
        .join(name)
        .canonicalize()
        .expect("the page exists");
    let url = net::file_url(&path).expect("an absolute path");
    headless::render(&url, Size::new(800, 600), 1.0, true).expect("the page renders")
}

/// TodoMVC's todos as the wasm guest builds them (`todomvc.c`, on the JS
/// app's markup and style sheets) are drawn as the same items written out
/// in the markup, pixel for pixel.
#[test]
fn the_wasm_todomvc_is_drawn_as_its_markup_written_out() {
    let wasm = scenario_page("todomvc-wasm.html");
    assert_eq!(wasm.failed_subresources, [""; 0]);
    let written = scenario_page("todomvc-static.html");
    assert_eq!(written.failed_subresources, [""; 0]);
    assert!(wasm.pixels == written.pixels);
    // Not both of them empty: the JS app, which starts with no todo,
    // looks otherwise.
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/sites/todomvc/index.html")
        .canonicalize()
        .unwrap();
    let app = headless::render(
        &net::file_url(&path).unwrap(),
        Size::new(800, 600),
        1.0,
        true,
    )
    .expect("the page renders");
    assert!(wasm.pixels != app.pixels);
}

/// A guest's `focus()` focuses an element of the page (its focus ring is
/// drawn), and `blur()` after it takes the focus away again.
#[test]
fn a_guest_focuses_and_blurs_an_element() {
    let script = r#"<script type="application/wasm" src="page.wasm"></script>"#;
    let with = |case: &str| {
        let html =
            format!(r#"<!DOCTYPE html><html data-case="{case}"><head>{META}</head><body>{script}"#);
        render(&page(&format!("{case}.html"), &html))
    };
    let focused = with("focus");
    assert_eq!(focused.failed_subresources, [""; 0]);
    let blurred = with("blur");
    assert!(focused.pixels != blurred.pixels, "the focus ring");
    // Blurred, it is as it was before the focus: the same field, and the
    // guest's paragraph after it.
    assert!(blurred.pixels == with("blur").pixels);
}

/// The scenario `name`'s lines after its heading (the comment before its
/// first command), the page it goes to left out.
fn scenario_steps(name: &str) -> Vec<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/scenarios")
        .join(name);
    let text = std::fs::read_to_string(&path).unwrap();
    let steps: Vec<String> = text
        .lines()
        .skip_while(|line| line.starts_with('#'))
        .filter(|line| !line.starts_with("navigate "))
        .map(str::to_owned)
        .collect();
    // One page each: what is left out is that line alone.
    assert_eq!(
        text.lines()
            .filter(|line| line.starts_with("navigate "))
            .count(),
        1,
        "{name}"
    );
    steps
}

/// The interactive TodoMVC scenarios, the JS app's and the wasm guest's,
/// are the same steps but for the page: what one checks of its app the
/// other checks of its own.
#[test]
fn the_todomvc_scenarios_of_both_apps_are_the_same_steps() {
    let js = scenario_steps("todomvc-app-js.txt");
    let wasm = scenario_steps("todomvc-app-wasm.txt");
    assert!(js.iter().any(|line| line.starts_with("wait-text ")));
    for (at, (js, wasm)) in js.iter().zip(&wasm).enumerate() {
        assert_eq!(js, wasm, "step {at}");
    }
    assert_eq!(js.len(), wasm.len());
}

/// The engine is the one the body's start declares, its first 1024 bytes
/// whatever pause comes in them: a page whose server pauses before its
/// `<meta>` is a wasm document still, whose JS doesn't run.
#[test]
fn the_engine_is_the_one_the_bodys_start_declares_across_a_pause() {
    use std::collections::HashMap;
    use std::time::Duration;

    use net::test_server::{Route, TestServer};
    let doctype = "<!DOCTYPE html>";
    let page = |meta: &str| {
        format!("{doctype}{meta}<title>wasm</title><script>document.title = 'js';</script>")
    };
    let paused = |meta: &str| {
        Route::ok("text/html", page(meta))
            .with_pause_in_body(doctype.len(), Duration::from_millis(300))
    };
    let server = TestServer::start(HashMap::from([
        ("/wasm".to_owned(), paused(META)),
        ("/js".to_owned(), paused("")),
    ]))
    .expect("the test server starts");
    assert_eq!(render(&server.url("/wasm")).title.as_deref(), Some("wasm"));
    assert_eq!(render(&server.url("/js")).title.as_deref(), Some("js"));
}

/// A JS document's `pagehide` and `unload` call `fetch()` as a wasm
/// document replaces it, its engine with it: the wasm document loads.
/// (That the requests are cancelled is `devtools_network`'s.)
#[test]
fn a_js_documents_unload_may_fetch_as_a_wasm_document_replaces_it() {
    use std::collections::HashMap;

    use net::test_server::{Route, TestServer, Unanswered};
    let server = TestServer::start(HashMap::from([
        (
            "/js".to_owned(),
            // Never loaded (its image never comes), so the wasm document's
            // is the load the frame is rendered after.
            Route::ok(
                "text/html",
                "<!DOCTYPE html><title>js</title><script>onpagehide = () => fetch('/hidden'); \
                 onunload = () => fetch('/unloaded'); location.href = '/wasm';</script><img src=/never>",
            ),
        ),
        (
            "/never".to_owned(),
            Route::ok("image/png", "").unanswered(Unanswered::Never),
        ),
        (
            "/wasm".to_owned(),
            Route::ok("text/html", format!("<!DOCTYPE html>{META}<title>wasm</title>")),
        ),
        ("/hidden".to_owned(), Route::ok("text/plain", "")),
        ("/unloaded".to_owned(), Route::ok("text/plain", "")),
    ]))
    .expect("the test server starts");
    assert_eq!(render(&server.url("/js")).title.as_deref(), Some("wasm"));
}
