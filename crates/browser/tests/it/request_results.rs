//! What the browser does when the renderer fails one of its requests
//! (`RequestFailed`): a commit, which is taken back; a same-document
//! traversal, which loads its entry instead. The renderer is the test's
//! (`FakeRenderer`), which answers as a renderer would that dropped or
//! refused what it was sent.

use std::time::Duration;

use browser::BadMessageReason;
use protocol::renderer::{BeginNavigationKind, RendererHostMsg, RendererMsg};
use protocol::request::{RequestFailure, RequestOwner};
use protocol::{FrameToken, LocalFrameToken};

use crate::fake_renderer::FakeRenderer;
use crate::navigation::{in_memory, server};

const TIMEOUT: Duration = Duration::from_secs(30);

/// Two pages of one site, and the renderer with the first committed.
fn committed() -> (net::test_server::TestServer, FakeRenderer, String) {
    let server = server(&[
        ("/", net::test_server::Route::ok("text/html", "first")),
        ("/next", net::test_server::Route::ok("text/html", "next")),
    ]);
    let page = server.url("/");
    let mut renderer = FakeRenderer::new(in_memory());
    renderer
        .commit(&page, TIMEOUT)
        .expect("the first page commits");
    (server, renderer, page)
}

/// The browser's commit of `url` the renderer heard since `from`: its
/// navigation's number, and its request's.
fn commit_of(renderer: &FakeRenderer, from: usize, url: &str) -> Option<(u64, u64)> {
    renderer.heard[from..].iter().find_map(|msg| match msg {
        RendererMsg::CommitNavigation {
            url: committed,
            navigation_id,
            browser_request_id,
            ..
        } if committed == url => Some((*navigation_id, *browser_request_id)),
        _ => None,
    })
}

fn begin(main: LocalFrameToken, id: u64, url: &str) -> RendererHostMsg {
    RendererHostMsg::BeginNavigation {
        frame: FrameToken::Local(main),
        initiator: main,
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
    }
}

/// A commit the renderer drops (the frame it was for gone as it came)
/// is taken back: the page's navigation that asked for it is told it
/// was dropped, the frame's document stays, and the renderer may not
/// say it committed it after all. The renderer's failure of a request
/// of the same number from another tab's table changes nothing first.
#[test]
fn a_commit_the_renderer_fails_is_taken_back() {
    let (server, mut renderer, page) = committed();
    let next = server.url("/next");
    let main = renderer.web_contents.frame_tree().root_local_token();
    let from = renderer.heard.len();
    renderer.send(begin(main, 9, &next));
    renderer.send(RendererHostMsg::NavigationCancellationWindowEnded { ids: vec![9] });
    let mut sent = None;
    assert!(renderer.wait_for(TIMEOUT, |renderer| {
        sent = commit_of(renderer, from, &next);
        sent.is_some()
    }));
    let (navigation_id, request) = sent.unwrap();
    // A number the browser gave no commit of.
    let from = renderer.heard.len();
    renderer.send(RendererHostMsg::RequestFailed {
        id: request + 1000,
        owner: RequestOwner::Ui,
        reason: RequestFailure::Dropped,
    });
    assert!(
        renderer.heard[from..].is_empty(),
        "{:?}",
        &renderer.heard[from..]
    );
    // The IO thread's own table's number, the same.
    renderer.send(RendererHostMsg::RequestFailed {
        id: request,
        owner: RequestOwner::Ports,
        reason: RequestFailure::Dropped,
    });
    assert!(
        renderer.heard[from..].is_empty(),
        "{:?}",
        &renderer.heard[from..]
    );

    renderer.send(RendererHostMsg::RequestFailed {
        id: request,
        owner: RequestOwner::Ui,
        reason: RequestFailure::Dropped,
    });
    assert!(
        matches!(
            &renderer.heard[from..],
            [RendererMsg::NavigationDropped { frame, id: 9 }] if *frame == FrameToken::Local(main)
        ),
        "{:?}",
        &renderer.heard[from..]
    );
    assert_eq!(
        renderer.web_contents.last_committed_url(),
        Some(page.as_str())
    );
    assert!(renderer.refused.is_empty(), "{:?}", renderer.refused);
    // Failed once: again, nothing.
    let from = renderer.heard.len();
    renderer.send(RendererHostMsg::RequestFailed {
        id: request,
        owner: RequestOwner::Ui,
        reason: RequestFailure::ReplyRefused,
    });
    assert!(
        renderer.heard[from..].is_empty(),
        "{:?}",
        &renderer.heard[from..]
    );
    assert!(renderer.refused.is_empty(), "{:?}", renderer.refused);
    renderer.send(RendererHostMsg::DidCommitNavigation {
        frame: main,
        navigation_id,
        url: protocol::BoundedUrl::try_new(next).unwrap(),
    });
    assert_eq!(renderer.refused, [BadMessageReason::CommitOfNoNavigation]);
    renderer.shutdown();
}

/// The same, of the browser's own navigation: nobody to tell, and the
/// renderer's next navigation commits.
#[test]
fn a_commit_of_the_browsers_navigation_the_renderer_fails_is_taken_back() {
    let (server, mut renderer, page) = committed();
    let next = server.url("/next");
    let from = renderer.heard.len();
    renderer.navigate(&next);
    let mut sent = None;
    assert!(renderer.wait_for(TIMEOUT, |renderer| {
        sent = commit_of(renderer, from, &next);
        sent.is_some()
    }));
    let (_, request) = sent.unwrap();
    let from = renderer.heard.len();
    renderer.send(RendererHostMsg::RequestFailed {
        id: request,
        owner: RequestOwner::Ui,
        reason: RequestFailure::ReplyRefused,
    });
    assert!(
        renderer.heard[from..].is_empty(),
        "{:?}",
        &renderer.heard[from..]
    );
    assert_eq!(
        renderer.web_contents.last_committed_url(),
        Some(page.as_str())
    );
    let committed = renderer
        .commit(&next, TIMEOUT)
        .expect("the next navigation commits");
    assert_eq!(committed.url, next);
    assert!(renderer.refused.is_empty(), "{:?}", renderer.refused);
    renderer.shutdown();
}

/// A same-document traversal the renderer refuses (its document not the
/// one the browser sent it for) loads its entry across documents, as one
/// it says it couldn't does; an answer of another number is left.
#[test]
fn a_traversal_the_renderer_fails_loads_its_entry() {
    let (_server, mut renderer, page) = committed();
    let main = renderer.web_contents.frame_tree().root_local_token();
    let pushed = format!("{page}#pushed");
    renderer.send(RendererHostMsg::DidCommitSameDocumentNavigation {
        frame: main,
        url: protocol::BoundedUrl::try_new(pushed.clone()).unwrap(),
        replace: false,
        state: None,
        blobs: protocol::BoundedHistoryBlobs::new(),
        resolved_blobs_token: None,
        navigation_id: None,
    });
    assert_eq!(
        renderer.web_contents.last_committed_url(),
        Some(pushed.as_str())
    );
    let from = renderer.heard.len();
    assert!(renderer.go_back());
    let sent = renderer.heard[from..].iter().find_map(|msg| match msg {
        RendererMsg::CommitSameDocumentNavigation {
            navigation_id,
            browser_request_id,
            ..
        } => Some((*navigation_id, *browser_request_id)),
        _ => None,
    });
    let Some((navigation_id, request)) = sent else {
        panic!("a traversal: {:?}", &renderer.heard[from..]);
    };
    // Not its number: left.
    renderer.send(RendererHostMsg::DidCommitSameDocumentNavigation {
        frame: main,
        url: protocol::BoundedUrl::try_new(page.clone()).unwrap(),
        replace: false,
        state: None,
        blobs: protocol::BoundedHistoryBlobs::new(),
        resolved_blobs_token: None,
        navigation_id: Some(navigation_id + 1000),
    });
    assert_eq!(
        renderer.web_contents.last_committed_url(),
        Some(pushed.as_str())
    );

    let from = renderer.heard.len();
    renderer.send(RendererHostMsg::RequestFailed {
        id: request,
        owner: RequestOwner::Ui,
        reason: RequestFailure::ReplyRefused,
    });
    assert!(renderer.wait_for(TIMEOUT, |renderer| {
        commit_of(renderer, from, &page).is_some()
    }));
    assert!(renderer.refused.is_empty(), "{:?}", renderer.refused);
    renderer.shutdown();
}
