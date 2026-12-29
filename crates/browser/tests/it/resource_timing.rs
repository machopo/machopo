//! What the browser tells a document of what its `<iframe>`s loaded, for its
//! Resource Timing (`AddResourceTimingFromChild`): only what the document's
//! origin may know, however much its renderer asks. The renderer is the test's
//! (`FakeRenderer`).

use std::time::Duration;

use net::test_server::{Route, TestServer};
use protocol::renderer::{BeginNavigationKind, FrameLoadTiming, RendererHostMsg, RendererMsg};
use protocol::{FrameToken, LocalFrameToken};

use crate::fake_renderer::FakeRenderer;
use crate::navigation::server;

const TIMEOUT: Duration = Duration::from_secs(30);

/// A tab whose renderer, the test, has committed `server`'s `/` at `a.test`.
fn committed(server: &TestServer) -> FakeRenderer {
    let partition = browser::StoragePartition::new(
        &browser::Profile::in_memory(),
        browser::NetworkContextParams {
            user_agent: browser::user_agent(),
            host_resolver_rules: browser::HostMappingRules::parse("MAP *.test 127.0.0.1").unwrap(),
            ..Default::default()
        },
    )
    .expect("the storage starts");
    let mut renderer = FakeRenderer::new(partition);
    renderer
        .commit(&server.url_for_host("a.test", "/"), TIMEOUT)
        .expect("the page commits");
    renderer
}

/// A new frame of the page's.
fn child(renderer: &mut FakeRenderer, number: u8) -> LocalFrameToken {
    let frame = LocalFrameToken([number; 16]);
    renderer.send(RendererHostMsg::DidCreateChildFrame {
        parent: renderer.web_contents.frame_tree().root_local_token(),
        frame,
        name: protocol::BoundedFrameName::new(),
        created_by_script: false,
        sandbox: protocol::sandbox::SandboxFlags::NONE,
        container_policy: protocol::permissions_policy::WireContainerPolicy::empty(),
    });
    frame
}

/// `initiator` asks for `frame`'s navigation to `url`, as number `id`.
fn begin(
    renderer: &mut FakeRenderer,
    frame: LocalFrameToken,
    initiator: LocalFrameToken,
    id: u64,
    url: &str,
) {
    renderer.send(RendererHostMsg::BeginNavigation {
        frame: FrameToken::Local(frame),
        initiator,
        id,
        kind: BeginNavigationKind::To {
            url: protocol::BoundedUrl::try_new(url).unwrap(),
            replace: false,
            post_data: None,
            form_submission: false,
        },
        devtools_initiator: None,
        history_in_new_child_frame: false,
        load_flags: Default::default(),
        has_user_activation: false,
        referrer_policy: Default::default(),
    });
}

/// The task that asked for navigation `id` is over: it may commit.
fn asked(renderer: &mut FakeRenderer, id: u64) {
    renderer.send(RendererHostMsg::NavigationCancellationWindowEnded { ids: vec![id] });
}

/// What the page's renderer hears of navigation `id`, in order: `timing`, or
/// what a document in the same renderer is told, or that there is none.
fn heard(renderer: &FakeRenderer, id: u64) -> Vec<&'static str> {
    let mut navigation = None;
    let mut heard = Vec::new();
    for message in &renderer.heard {
        match message {
            RendererMsg::AddResourceTimingFromChild { id: its, .. } if *its == id => {
                heard.push("timing");
            }
            RendererMsg::CommitNavigation {
                begin_id: Some(its),
                navigation_id,
                loaded,
                ..
            } if *its == id => {
                navigation = Some(*navigation_id);
                heard.push("commit");
                if loaded.as_ref().is_none_or(|loaded| loaded.end.is_some()) {
                    heard.push("ended");
                }
            }
            RendererMsg::NavigationLoadCompleted { navigation_id, .. }
                if Some(*navigation_id) == navigation =>
            {
                heard.push("ended");
            }
            RendererMsg::NavigationDropped { id: its, .. } if *its == id => heard.push("dropped"),
            _ => {}
        }
    }
    heard
}

/// What the page is told of navigation `id`.
fn timing(renderer: &FakeRenderer, id: u64) -> Option<&FrameLoadTiming> {
    renderer.heard.iter().find_map(|message| match message {
        RendererMsg::AddResourceTimingFromChild {
            frame,
            id: its,
            timing,
        } if *its == id => {
            assert_eq!(
                *frame,
                renderer.web_contents.frame_tree().root_local_token()
            );
            Some(&**timing)
        }
        _ => None,
    })
}

/// Another site's document is told of, less what it is, if its server lets the
/// page's origin know; another origin's in the same renderer isn't without,
/// nor one that shows no document; the page's own is told of whole.
#[test]
fn a_page_hears_what_it_may_know_of_what_its_iframes_loaded() {
    let html = || Route::ok("text/html", "hello").with_header("Server-Timing", "a;dur=1");
    let allowed = |route: Route| route.with_header("Timing-Allow-Origin", "*");
    let server = server(&[
        ("/", html()),
        ("/allowed", allowed(html())),
        ("/nothing", Route::new(204, "")),
        ("/nothing-allowed", allowed(Route::new(204, ""))),
    ]);
    let mut renderer = committed(&server);
    let main = renderer.web_contents.frame_tree().root_local_token();
    let cases = [
        ("a.test", "/", &["timing", "ended"][..]),
        ("other.a.test", "/", &["ended"]),
        ("other.a.test", "/allowed", &["timing", "ended"]),
        // Its document is another renderer's to commit.
        ("b.test", "/allowed", &["timing"]),
        ("a.test", "/nothing", &["timing", "dropped"]),
        ("b.test", "/nothing", &["dropped"]),
        ("b.test", "/nothing-allowed", &["timing", "dropped"]),
    ];
    for (id, (host, path, expected)) in (1..).zip(cases) {
        let frame = child(&mut renderer, id);
        let id = u64::from(id);
        let url = server.url_for_host(host, path);
        begin(&mut renderer, frame, main, id, &url);
        // All of it has come by then, but on a slow machine.
        while renderer.wait(Duration::from_millis(100)) {}
        asked(&mut renderer, id);
        // Its document may commit before that or after.
        let heard = |renderer: &FakeRenderer| {
            let mut heard = heard(renderer, id);
            heard.retain(|&what| what != "commit");
            heard
        };
        renderer.wait_for(TIMEOUT, |renderer| heard(renderer).len() >= expected.len());
        assert_eq!(heard(&renderer), expected, "{url}");
        let Some(timing) = timing(&renderer, id) else {
            continue;
        };
        let nothing = path.starts_with("/nothing");
        assert_eq!(timing.protocol, "http/1.1", "{url}");
        assert_eq!(
            timing.server_timing.as_deref(),
            (!nothing).then_some("a;dur=1"),
            "{url}"
        );
        let length = if nothing { 0 } else { 5 };
        assert_eq!(
            (timing.encoded_body_length, timing.decoded_body_length),
            (length, length),
            "{url}"
        );
        let answer = timing.response.as_ref().map(|response| response.status);
        let own = if nothing { 204 } else { 200 };
        assert_eq!(answer, (host == "a.test").then_some(own), "{url}");
    }
    assert!(renderer.refused.is_empty(), "{:?}", renderer.refused);
    renderer.shutdown();
}

/// Only what the page's `<iframe>` asked for: not where its document goes
/// itself, though in the same renderer.
#[test]
fn a_page_does_not_hear_where_its_iframes_document_goes() {
    let server = server(&[
        ("/", Route::ok("text/html", "hello")),
        ("/nothing", Route::new(204, "")),
    ]);
    let mut renderer = committed(&server);
    let frame = child(&mut renderer, 1);
    for (id, path, expected) in [
        (7, "/", &["commit", "ended"][..]),
        (8, "/nothing", &["dropped"]),
    ] {
        let url = server.url_for_host("a.test", path);
        begin(&mut renderer, frame, frame, id, &url);
        asked(&mut renderer, id);
        renderer.wait_for(TIMEOUT, |renderer| {
            heard(renderer, id).len() >= expected.len()
        });
        assert_eq!(heard(&renderer, id), expected, "{path}");
    }
    renderer.shutdown();
}

/// A document whose body is still to come as it commits is told of once that
/// has ended, before its own renderer hears that it has; one whose body stops
/// short, not at all.
#[test]
fn a_page_hears_once_the_whole_body_has_come() {
    let body = "x".repeat(100_000);
    let pause = Duration::from_millis(30);
    let slow = || Route::ok("text/html", body.as_str()).with_pause_in_body(50_000, pause);
    let server = server(&[
        ("/", Route::ok("text/html", "hello")),
        ("/slow", slow()),
        (
            "/short",
            slow()
                .close_delimited()
                .with_header("Content-Length", "200000"),
        ),
    ]);
    let mut renderer = committed(&server);
    let main = renderer.web_contents.frame_tree().root_local_token();
    for (id, path) in [(1, "/slow"), (2, "/short")] {
        let frame = child(&mut renderer, id);
        let id = u64::from(id);
        begin(
            &mut renderer,
            frame,
            main,
            id,
            &server.url_for_host("a.test", path),
        );
        asked(&mut renderer, id);
        assert!(
            renderer.wait_for(TIMEOUT, |renderer| heard(renderer, id).contains(&"ended")),
            "{path}: {:?}",
            heard(&renderer, id)
        );
    }
    assert_eq!(heard(&renderer, 1), ["commit", "timing", "ended"]);
    assert_eq!(heard(&renderer, 2), ["commit", "ended"]);
    let timing = timing(&renderer, 1).unwrap();
    let times = &timing.timing;
    // Since the request: a busy machine may hear of the headers only when a
    // part of the pause is over.
    let took = times.response_end.saturating_since(times.request_start);
    assert!(took >= pause, "{times:?}");
    assert_eq!(timing.encoded_body_length, 100_000);
    assert_eq!(timing.decoded_body_length, 100_000);
    renderer.shutdown();
}
