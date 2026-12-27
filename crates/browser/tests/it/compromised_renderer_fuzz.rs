//! A renderer taken over, against the browser's side of a tab: the checks
//! the second fuzzer runs (`fuzz/fuzz_targets/compromised_renderer.rs`),
//! which are these, so what it finds is replayed here
//! (`fuzz/regressions/compromised_renderer/`).
//!
//! Unlike `renderer_message_fuzz`'s, whose messages are bytes decoded and
//! name nothing the browser gave, this renderer starts where one does:
//! the browser loads a page in it and it commits the page, as a renderer
//! does. Its messages are made as their types say (`message_generator`),
//! naming what the browser gave it (the page's loader, its frames'
//! tokens, ...) most of the time, so they reach past the first check: to
//! what takes several messages that pass to get to. In between, the
//! browser loads the page again (and the renderer commits it), navigates
//! elsewhere, loses its renderer, or waits for its other threads.
//!
//! The page comes from a server in the process; every other host resolves
//! to nothing, so no input makes a request that leaves it.
//!
//! What it looks for is a panic: a renderer that can end the browser ends
//! every tab with it. A refused message ends the renderer, which is right.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

use browser::{BadMessageReason, NetworkContextParams, Profile, StoragePartition};
use net::test_server::{Route, TestServer};
use protocol::renderer::RendererHostMsg;

use crate::fake_renderer::FakeRenderer;
use crate::message_generator::{Context, generate, url};

/// What an input came to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// How many times the renderer had the page committed, to start from
    /// and after.
    pub committed: usize,
    /// How many navigations elsewhere the browser started.
    pub navigated: usize,
    /// How many messages the renderer sent.
    pub sent: usize,
    /// What the browser found wrong with them, in order.
    pub refused: Vec<BadMessageReason>,
    /// Whether the renderer was gone at the end.
    pub ended: bool,
}

/// The host the page is at, which the server answers for.
const PAGE_HOST: &str = "page.test";

/// The page's server and the storage every input shares, whose network
/// reaches the server alone. Shared because starting them is most of what
/// a run would cost; an input's cookies and blob URLs are there for the
/// next, which makes a find depend on the inputs before it only if it is
/// about those.
fn shared() -> &'static (TestServer, StoragePartition) {
    static SHARED: OnceLock<(TestServer, StoragePartition)> = OnceLock::new();
    SHARED.get_or_init(|| {
        let page = "<!DOCTYPE html><iframe src=/frame></iframe>";
        let server = TestServer::start(HashMap::from([
            ("/".to_owned(), Route::ok("text/html", page)),
            (
                "/frame".to_owned(),
                Route::ok("text/html", "<!DOCTYPE html>"),
            ),
        ]))
        .expect("the page's server starts");
        // Its record of the requests would grow with every input.
        server.forget_requests();
        let params = NetworkContextParams {
            host_resolver_rules: browser::HostMappingRules::parse(&format!(
                "MAP {PAGE_HOST} 127.0.0.1, MAP * ^NOTFOUND"
            ))
            .expect("the rules parse"),
            ..Default::default()
        };
        let partition =
            StoragePartition::new(&Profile::in_memory(), params).expect("the storage starts");
        (server, partition)
    })
}

/// The page every input starts from.
fn page() -> String {
    shared().0.url_for_host(PAGE_HOST, "/")
}

/// How long the browser has to have the page committed: past it, the
/// input goes on from where the renderer is.
const COMMIT: Duration = Duration::from_secs(10);

/// One input: steps of an operation, a length (two bytes) and that many
/// bytes, which a message is made from.
pub fn run(data: &[u8]) -> Outcome {
    let (_, partition) = shared();
    let page = page();
    let mut renderer = FakeRenderer::new(partition.clone());
    renderer.web_contents.set_javascript_dialogs_enabled(true);
    let mut outcome = Outcome {
        committed: usize::from(renderer.commit(&page, COMMIT).is_some()),
        ..Outcome::default()
    };
    let mut rest = data;
    while let [op, low, high, after @ ..] = rest {
        let len = usize::from(u16::from_le_bytes([*low, *high])).min(after.len());
        let (bytes, after) = after.split_at(len);
        rest = after;
        match op % 16 {
            // The browser loads the page again, and the renderer commits
            // it: a document, and its loader, of its own.
            12 => {
                if renderer.commit(&page, COMMIT).is_some() {
                    outcome.committed += 1;
                }
            }
            // The browser navigates where the bytes say, which loads
            // nothing (or a page of its own) and commits nothing in the
            // renderer by itself.
            13 => {
                let context = Context {
                    given: &renderer.given,
                    page: Some(&page),
                };
                let before = renderer.web_contents.latest_navigation_id();
                renderer.navigate(url(bytes, &context));
                if renderer.web_contents.latest_navigation_id() != before {
                    outcome.navigated += 1;
                }
            }
            // The renderer goes, as one whose channel is over.
            14 => renderer.gone(),
            // What the browser's other threads do comes back.
            15 => {
                renderer.wait(Duration::from_millis(20));
            }
            // The renderer sends.
            _ => {
                let context = Context {
                    given: &renderer.given,
                    page: Some(&page),
                };
                if let Some(msg) = generate::<RendererHostMsg>(bytes, &context) {
                    outcome.sent += 1;
                    renderer.send(msg);
                }
            }
        }
    }
    outcome.refused = std::mem::take(&mut renderer.refused);
    outcome.ended = renderer.web_contents.is_crashed();
    renderer.shutdown();
    outcome
}

#[test]
fn an_inputs_steps_are_taken() {
    // An input starts from the page committed.
    assert_eq!(
        run(&[]),
        Outcome {
            committed: 1,
            ..Outcome::default()
        }
    );
    // The page loaded and committed again; a navigation elsewhere (the
    // bytes pick `http://another.test/`), which commits nothing; the
    // renderer gone; a message sent, made of zeros past the input's end.
    assert_eq!(run(&[12, 0, 0]).committed, 2);
    assert_eq!(
        run(&[13, 1, 0, 3]),
        Outcome {
            committed: 1,
            navigated: 1,
            ..Outcome::default()
        }
    );
    assert_eq!(
        run(&[14, 0, 0]),
        Outcome {
            committed: 1,
            ended: true,
            ..Outcome::default()
        }
    );
    assert_eq!(run(&[0, 0, 0]).sent, 1);
    // One the browser refuses: cookies through loader 0, which it never
    // gives.
    let set_cookie = crate::message_generator::variants::<RendererHostMsg>()
        .iter()
        .position(|variant| *variant == "SetCookie")
        .expect("a variant");
    let set_cookie = u8::try_from(set_cookie).expect("fewer than 256 variants");
    assert_eq!(
        run(&[0, 1, 0, set_cookie]),
        Outcome {
            committed: 1,
            sent: 1,
            refused: vec![BadMessageReason::UnknownLoader],
            ended: true,
            ..Outcome::default()
        }
    );
}

#[test]
fn regressions_run() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fuzz/regressions/compromised_renderer");
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "bin") {
            run(&std::fs::read(&path).unwrap());
        }
    }
}

#[test]
fn messages_made_reach_what_takes_the_pages_loader() {
    // A blob URL of the page's origin, registered through the page's
    // loader, is the page's: a message made with what the browser gave
    // gets that far, where one with a loader made up is refused at the
    // first check.
    use protocol::network::{RequestDestination, ResourceRequest};
    let variant = crate::message_generator::variants::<RendererHostMsg>()
        .iter()
        .position(|variant| *variant == "RegisterBlobUrl")
        .expect("a variant");
    let (_, partition) = shared();
    let page = page();
    // Registered: found, even if its blob is broken (what a blob made up
    // is, as what the renderer keeps can't be made here).
    let loads = |url: &str| {
        let request = ResourceRequest::try_new(url, RequestDestination::Document).unwrap();
        !matches!(
            partition.network().read_blob_url(&request, None),
            Err(err) if err.code == protocol::network::NetErrorCode::FileNotFound
        )
    };
    let mut registered = 0;
    for seed in 0..3000 {
        let mut renderer = FakeRenderer::new(partition.clone());
        renderer.web_contents.set_javascript_dialogs_enabled(true);
        renderer.commit(&page, COMMIT).expect("the page committed");
        let mut input = crate::message_generator::bytes(seed, 256);
        input[0] = u8::try_from(variant).expect("fewer than 256 variants");
        let context = Context {
            given: &renderer.given,
            page: Some(&page),
        };
        let msg = generate::<RendererHostMsg>(&input, &context).expect("made");
        let RendererHostMsg::RegisterBlobUrl { url, .. } = &msg else {
            panic!("{msg:?}")
        };
        let url = url.clone();
        let before = loads(&url);
        renderer.send(msg);
        if !before && loads(&url) && renderer.refused.is_empty() {
            registered += 1;
        }
        renderer.shutdown();
    }
    // A blob URL of the page's origin is one URL in nine, a message
    // without a worker one in two, and a blob a broken one one in three
    // (one the renderer keeps can't be made here, and one of the browser's
    // made up is refused): 28 of these 3000 register through the page's
    // loader, 3 when every loader is made up (a small number now and then
    // the page's).
    assert!(registered >= 14, "{registered}");
}
