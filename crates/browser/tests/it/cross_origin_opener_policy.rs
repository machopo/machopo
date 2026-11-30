//! `Cross-Origin-Opener-Policy` as the browser takes it from a top-level
//! document's response: the main frame's document has it, a popup's
//! initial `about:blank` has its opener's, and a popup sandboxed by its
//! opener is refused a document with one.

use std::time::{Duration, Instant};

use browser::{
    ContentsEvent, RenderProcessHosts, RendererFlags, RendererLauncher, Route, WebContents,
};
use crossbeam_channel::{Receiver, unbounded};
use net::cross_origin_opener_policy::CrossOriginOpenerPolicy;
use net::test_server::Route as ServerRoute;
use protocol::TabId;
use protocol::network::BlockedByResponseReason;
use protocol::renderer::RendererHostMsg;
use protocol::viz::VizMsg;

use crate::navigation::{SCRIPT_ENGINES, TIMEOUT, in_memory, server};

type Events = Receiver<(Option<TabId>, ContentsEvent)>;

fn flags() -> RendererFlags {
    RendererFlags {
        test_fonts: true,
        web_tests: false,
        wait_for_all_pipeline_stages_before_draw: true,
        automation: true,
        user_agent: browser::user_agent(),
        system_colors: gfx::SystemColors::DEFAULT,
        num_raster_threads: None,
        tile_memory_limit: None,
        caret_blink_interval: None,
        parser_budget: Default::default(),
        new_content_rendering_delay: Duration::ZERO,
    }
}

/// The URL of the document `tab`'s main frame committed last.
fn committed(tab: &WebContents) -> Option<&str> {
    let tree = tab.frame_tree();
    tree.url(tree.root())
}

/// The opener policy of `tab`'s main frame's document.
fn opener_policy(tab: &WebContents) -> CrossOriginOpenerPolicy {
    let tree = tab.frame_tree();
    tree.opener_policy(tree.root())
}

/// The origin of `tab`'s main frame's document.
fn top_origin(tab: &WebContents) -> url::Origin {
    let tree = tab.frame_tree();
    tree.origin(tree.root()).cloned().expect("a main frame")
}

/// The next event, before the timeout.
fn next(events: &Events, deadline: Instant) -> (Option<TabId>, ContentsEvent) {
    events
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .expect("an event before the timeout")
}

/// Hands `event` to its tab.
fn hand_on(
    tabs: &mut [&mut WebContents],
    hosts: &mut RenderProcessHosts,
    tab: Option<TabId>,
    event: ContentsEvent,
) {
    match event {
        ContentsEvent::Renderer {
            renderer,
            local_root,
            msg,
        } => {
            let ids = match hosts.route(renderer, local_root, &msg) {
                Route::LocalRoot { tab, .. } => vec![tab],
                Route::Renderer(ids) => ids,
                _ => Vec::new(),
            };
            for id in ids {
                if let Some(contents) = tabs.iter_mut().find(|c| c.tab() == id)
                    && contents.is_current_renderer(renderer)
                {
                    contents.on_renderer_message(hosts, &msg);
                }
            }
        }
        event => {
            if let Some(tab) = tab
                && let Some(contents) = tabs.iter_mut().find(|c| c.tab() == tab)
            {
                contents.on_navigation_event(hosts, event);
            }
        }
    }
}

/// Hands each event on till the tabs are as `until` says.
fn pump_until(
    tabs: &mut [&mut WebContents],
    hosts: &mut RenderProcessHosts,
    events: &Events,
    until: &dyn Fn(&[&mut WebContents]) -> bool,
) {
    let deadline = Instant::now() + TIMEOUT;
    while !until(tabs) {
        let (tab, event) = next(events, deadline);
        assert!(
            !matches!(event, ContentsEvent::NavigationRefused { .. }),
            "nothing refused: {event:?}"
        );
        hand_on(tabs, hosts, tab, event);
    }
}

/// Hands each event on till one is a refused navigation's, which it
/// returns (not handing it on).
fn pump_till_refused(
    tabs: &mut [&mut WebContents],
    hosts: &mut RenderProcessHosts,
    events: &Events,
) -> (Option<TabId>, protocol::network::NetError) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match next(events, deadline) {
            (tab, ContentsEvent::NavigationRefused { error, .. }) => return (tab, error),
            (tab, event) => hand_on(tabs, hosts, tab, event),
        }
    }
}

/// A top-level document has its response's policy (`127.0.0.1` and
/// `localhost` are secure contexts). A popup's initial `about:blank` has
/// its opener's top-level document's if the opener is of that document's
/// origin, else none. A popup a sandboxed iframe opens (with
/// `allow-popups`, its sandbox propagating to it) is refused a document
/// whose response has a policy: its navigation is blocked by the response
/// (Chromium's `kCoopSandboxedIFrameCannotNavigateToCoopPage`) and its
/// error page commits. One with none commits; a popup that isn't
/// sandboxed commits either.
#[test]
fn documents_and_popups_have_their_opener_policy_and_a_sandboxed_popup_none() {
    let server = server(&[
        (
            "/",
            ServerRoute::ok(
                "text/html",
                "<iframe sandbox='allow-scripts allow-popups' src='/child'></iframe>",
            )
            .with_header("Cross-Origin-Opener-Policy", "same-origin-allow-popups"),
        ),
        ("/child", ServerRoute::ok("text/html", "<p>sandboxed</p>")),
        (
            "/coop",
            ServerRoute::ok("text/html", "<p>coop</p>")
                .with_header("Cross-Origin-Opener-Policy", "same-origin"),
        ),
        ("/plain", ServerRoute::ok("text/html", "<p>plain</p>")),
    ]);
    let (viz, _viz) = unbounded::<VizMsg>();
    let (sender, events) = unbounded::<(Option<TabId>, ContentsEvent)>();
    let mut hosts = RenderProcessHosts::new();
    let to_events = |sender: &crossbeam_channel::Sender<_>| {
        let sender = sender.clone();
        Box::new(move |tab, event| {
            let _ = sender.send((tab, event));
        })
    };
    let mut opener = WebContents::new(
        TabId(0),
        &mut hosts,
        flags(),
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        viz.clone(),
        None,
        in_memory(),
        to_events(&sender),
    )
    .expect("the opener starts");
    opener.set_opens_windows(true);
    opener.navigate(&mut hosts, server.url("/"));
    let child_url = server.url("/child");
    pump_until(&mut [&mut opener], &mut hosts, &events, &|tabs| {
        let tree = tabs[0].frame_tree();
        tree.children(tree.root())
            .first()
            .is_some_and(|&child| tree.url(child) == Some(child_url.as_str()))
    });
    // `127.0.0.1` is a secure context: its policy is the document's.
    assert_eq!(
        opener_policy(&opener),
        CrossOriginOpenerPolicy::SameOriginAllowPopups
    );

    // The sandboxed iframe's popup.
    let tree = opener.frame_tree();
    let child = tree
        .local_token(tree.children(tree.root())[0])
        .expect("the iframe's token");
    let open = |opener: &mut WebContents, hosts: &mut RenderProcessHosts, frame, tab| {
        opener.on_renderer_message(
            hosts,
            &RendererHostMsg::CreateNewWindow {
                request_id: tab,
                opener: frame,
                url: String::new(),
                name: String::new(),
                user_gesture: true,
                noopener: false,
            },
        );
        let [params] = <[_; 1]>::try_from(opener.take_new_windows()).expect("one new window");
        let (opened, initial_loader) = WebContents::new_window_in(
            hosts,
            TabId(tab.try_into().expect("a small tab id")),
            opener,
            &params,
            flags(),
            RendererLauncher::InProcess(SCRIPT_ENGINES),
            viz.clone(),
            to_events(&sender),
        )
        .expect("the popup is made");
        opener.window_opened(&params, &opened, initial_loader);
        opened
    };
    // The popups navigate to another site (`localhost`, a secure context
    // as `127.0.0.1` is): the renderer they share with their opener has no
    // page of theirs (the test, not the page, asked for them), and a
    // cross-site navigation takes them to a renderer of their own.
    let elsewhere = |path| server.url(path).replace("127.0.0.1", "localhost");
    let mut sandboxed = open(&mut opener, &mut hosts, child, 1);
    // Its opener (opaque, sandboxed) isn't of its top-level document's
    // origin: none.
    assert_eq!(
        opener_policy(&sandboxed),
        CrossOriginOpenerPolicy::UnsafeNone
    );
    sandboxed.navigate(&mut hosts, elsewhere("/coop"));
    let (tab, error) = pump_till_refused(&mut [&mut opener, &mut sandboxed], &mut hosts, &events);
    assert_eq!(tab, Some(TabId(1)));
    assert_eq!(
        error.blocked_by_response,
        Some(BlockedByResponseReason::CoopSandboxedIframeCannotNavigateToCoopPage)
    );
    // Without a policy, it goes.
    let plain = elsewhere("/plain");
    sandboxed.navigate(&mut hosts, plain.clone());
    pump_until(
        &mut [&mut opener, &mut sandboxed],
        &mut hosts,
        &events,
        &|tabs| committed(tabs[1]) == Some(plain.as_str()),
    );
    // (Its documents' origins are opaque, sandboxed without
    // `allow-same-origin`: that it wasn't refused says it is no error
    // page.)

    // The main frame's popup isn't sandboxed: it shows the document.
    let main = opener.frame_tree().root_local_token();
    let mut free = open(&mut opener, &mut hosts, main, 2);
    // Its opener is the top-level document: its policy.
    assert_eq!(
        opener_policy(&free),
        CrossOriginOpenerPolicy::SameOriginAllowPopups
    );
    let coop = elsewhere("/coop");
    free.navigate(&mut hosts, coop.clone());
    pump_until(
        &mut [&mut opener, &mut sandboxed, &mut free],
        &mut hosts,
        &events,
        &|tabs| committed(tabs[2]) == Some(coop.as_str()),
    );
    assert!(
        top_origin(&free).is_tuple(),
        "a document, not an error page"
    );
    assert_eq!(opener_policy(&free), CrossOriginOpenerPolicy::SameOrigin);

    free.shutdown(&mut hosts);
    sandboxed.shutdown(&mut hosts);
    opener.shutdown(&mut hosts);
}
