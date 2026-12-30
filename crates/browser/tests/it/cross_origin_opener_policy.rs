//! `Cross-Origin-Opener-Policy` as the browser takes it from a top-level
//! document's response: the main frame's document has it, a popup's
//! initial `about:blank` has its opener's, a popup sandboxed by its opener
//! is refused a document with one, and a navigation it requires it of
//! takes its tab to a browsing instance of its own; as does a navigation
//! the browser starts to another site.

use std::time::{Duration, Instant};

use browser::{
    ContentsEvent, RenderProcessHosts, RendererFlags, RendererLauncher, Route, WebContents,
};
use crossbeam_channel::{Receiver, unbounded};
use net::cross_origin_opener_policy::CrossOriginOpenerPolicy;
use net::test_server::Route as ServerRoute;
use protocol::network::BlockedByResponseReason;
use protocol::renderer::RendererHostMsg;
use protocol::viz::VizMsg;
use protocol::{LocalFrameToken, TabId};

use crate::navigation::{SCRIPT_ENGINES, TIMEOUT, in_memory, server};

pub(crate) type Events = Receiver<(Option<TabId>, ContentsEvent)>;

fn flags() -> RendererFlags {
    RendererFlags {
        test_fonts: true,
        web_tests: false,
        hide_scrollbars: false,
        autoplay_without_gesture: false,
        wait_for_all_pipeline_stages_before_draw: true,
        automation: true,
        user_agent: browser::user_agent(),
        accept_languages: Default::default(),
        system_colors: gfx::SystemColors::DEFAULT,
        num_raster_threads: None,
        num_style_threads: None,
        num_image_decode_threads: None,
        tile_memory_limit: None,
        caret_blink_interval: None,
        parser_budget: Default::default(),
        new_content_rendering_delay: Duration::ZERO,
    }
}

/// The URL of the document `tab`'s main frame committed last.
pub(crate) fn committed(tab: &WebContents) -> Option<&str> {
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
pub(crate) fn next(events: &Events, deadline: Instant) -> (Option<TabId>, ContentsEvent) {
    events
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .expect("an event before the timeout")
}

/// Hands `event` to its tab.
pub(crate) fn hand_on(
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
                // Every tab, as the shell has it: one may wait on a
                // renderer it has no frame in.
                Route::EveryTab => {
                    for contents in tabs.iter_mut() {
                        contents.on_renderer_message_for_root(hosts, renderer, local_root, &msg);
                    }
                    return;
                }
                _ => Vec::new(),
            };
            for id in ids {
                // Any renderer with a frame of the tab's: a frame of
                // another site is in one of its own.
                if let Some(contents) = tabs.iter_mut().find(|c| c.tab() == id)
                    && contents.has_renderer(renderer)
                {
                    contents.on_renderer_message_for_root(hosts, renderer, local_root, &msg);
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
pub(crate) fn pump_until(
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
pub(crate) fn pump_till_refused(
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

/// What the tabs of a test share: the table of their renderers, the events
/// they post, Viz.
pub(crate) struct Tabs {
    pub(crate) hosts: RenderProcessHosts,
    sender: crossbeam_channel::Sender<(Option<TabId>, ContentsEvent)>,
    pub(crate) events: Events,
    viz: crossbeam_channel::Sender<VizMsg>,
    _viz: Receiver<VizMsg>,
}

impl Tabs {
    pub(crate) fn new() -> Self {
        let (viz, viz_rx) = unbounded::<VizMsg>();
        let (sender, events) = unbounded();
        Self {
            hosts: RenderProcessHosts::new(),
            sender,
            events,
            viz,
            _viz: viz_rx,
        }
    }

    fn to_events(&self) -> Box<dyn Fn(Option<TabId>, ContentsEvent) + Send> {
        let sender = self.sender.clone();
        Box::new(move |tab, event| {
            let _ = sender.send((tab, event));
        })
    }

    /// A tab the user opened, `tab`, which may open windows.
    pub(crate) fn tab(&mut self, tab: u32) -> WebContents {
        self.tab_in(tab, in_memory())
    }

    /// [`Tabs::tab`], of `partition` (another tab's too, if it is that
    /// one's).
    pub(crate) fn tab_in(&mut self, tab: u32, partition: browser::StoragePartition) -> WebContents {
        let events = self.to_events();
        let mut contents = WebContents::new(
            TabId(tab),
            &mut self.hosts,
            flags(),
            RendererLauncher::InProcess(SCRIPT_ENGINES),
            self.viz.clone(),
            partition,
            events,
        )
        .expect("the tab starts");
        contents.set_opens_windows(true);
        contents
    }

    /// The popup `tab` `frame` of `opener` opens, named `name`, at its
    /// initial `about:blank`. (The test, not the page, asks for it: the
    /// renderer the popup shares with its opener has no page of the
    /// popup's, so it commits only once in a renderer of its own.)
    pub(crate) fn popup(
        &mut self,
        opener: &mut WebContents,
        frame: LocalFrameToken,
        tab: u32,
        name: &str,
    ) -> WebContents {
        opener.on_renderer_message(
            &mut self.hosts,
            &RendererHostMsg::CreateNewWindow {
                request_id: u64::from(tab),
                opener: frame,
                url: protocol::BoundedUrl::new(),
                name: protocol::bounded_frame_name(name),
                user_gesture: true,
                noopener: false,
                noreferrer: false,
                referrer_policy: Default::default(),
                post_data: None,
                form_submission: false,
            },
        );
        let [params] = <[_; 1]>::try_from(opener.take_new_windows()).expect("one new window");
        let events = self.to_events();
        let (opened, initial_loader) = WebContents::new_window_in(
            &mut self.hosts,
            TabId(tab),
            opener,
            &params,
            flags(),
            RendererLauncher::InProcess(SCRIPT_ENGINES),
            self.viz.clone(),
            events,
        )
        .expect("the popup is made");
        opener
            .window_opened(&params, &opened, initial_loader)
            .unwrap();
        opened
    }

    /// Opens a script-requested `NewWindowParams` returned by
    /// `opener.take_new_windows()` as tab `tab` and replies `window_opened`.
    pub(crate) fn open_pending_window(
        &mut self,
        opener: &mut WebContents,
        params: &browser::NewWindowParams,
        tab: u32,
    ) -> WebContents {
        let events = self.to_events();
        let (mut opened, initial_loader) = WebContents::new_window_in(
            &mut self.hosts,
            TabId(tab),
            opener,
            params,
            flags(),
            RendererLauncher::InProcess(SCRIPT_ENGINES),
            self.viz.clone(),
            events,
        )
        .expect("the popup is made");
        opened.set_opens_windows(true);
        opener
            .window_opened(params, &opened, initial_loader)
            .unwrap();
        opened
    }

    /// `tab` navigates to `url`, the others handed their events, till its
    /// main frame commits it.
    pub(crate) fn load(&mut self, tab: usize, tabs: &mut [&mut WebContents], url: &str) {
        tabs[tab].navigate(&mut self.hosts, url.to_owned());
        pump_until(tabs, &mut self.hosts, &self.events, &|tabs| {
            committed(tabs[tab]) == Some(url)
        });
    }
}

/// The main frame's name (`window.name`).
fn name(tab: &WebContents) -> &str {
    let tree = tab.frame_tree();
    tree.name(tree.root()).expect("a main frame")
}

/// The page names its window `name` (`DidChangeName`).
fn rename(tabs: &mut Tabs, tab: &mut WebContents, name: &str) {
    let frame = tab.frame_tree().root_local_token();
    tab.on_renderer_message(
        &mut tabs.hosts,
        &RendererHostMsg::DidChangeName {
            frame,
            name: protocol::bounded_frame_name(name),
        },
    );
}

/// A top-level document has its response's policy (`127.0.0.1` and
/// `localhost` are secure contexts). A popup's initial `about:blank` has
/// its opener's top-level document's if the opener is of that document's
/// origin, else none. A popup a sandboxed iframe opens (with
/// `allow-popups`, its sandbox propagating to it) is refused a document
/// whose response has a policy: its navigation is blocked by the response
/// (Chromium's `kCoopSandboxedIFrameCannotNavigateToCoopPage`) and its
/// error page commits. One with none commits, a blob of a maker with one
/// too (its response has none); a popup that isn't sandboxed commits
/// either.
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
        (
            "/through",
            ServerRoute::redirect(302, "/plain")
                .with_header("Cross-Origin-Opener-Policy", "same-origin"),
        ),
    ]);
    let mut tabs = Tabs::new();
    let partition = in_memory();
    let mut opener = tabs.tab_in(0, partition.clone());
    opener.navigate(&mut tabs.hosts, server.url("/"));
    let child_url = server.url("/child");
    pump_until(&mut [&mut opener], &mut tabs.hosts, &tabs.events, &|tabs| {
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

    // The sandboxed iframe's popup. The popups navigate to another site
    // (`localhost`, a secure context as `127.0.0.1` is), to a renderer of
    // their own.
    let tree = opener.frame_tree();
    let child = tree
        .local_token(tree.children(tree.root())[0])
        .expect("the iframe's token");
    let elsewhere = |path| server.url(path).replace("127.0.0.1", "localhost");
    let mut sandboxed = tabs.popup(&mut opener, child, 1, "");
    // Its opener (opaque, sandboxed) isn't of its top-level document's
    // origin: none.
    assert_eq!(
        opener_policy(&sandboxed),
        CrossOriginOpenerPolicy::UnsafeNone
    );
    sandboxed.navigate(&mut tabs.hosts, elsewhere("/coop"));
    let (tab, error) = pump_till_refused(
        &mut [&mut opener, &mut sandboxed],
        &mut tabs.hosts,
        &tabs.events,
    );
    assert_eq!(tab, Some(TabId(1)));
    assert_eq!(
        error.blocked_by_response,
        Some(BlockedByResponseReason::CoopSandboxedIframeCannotNavigateToCoopPage)
    );
    // Without a policy, it goes. (Its documents' origins are opaque,
    // sandboxed without `allow-same-origin`: that it wasn't refused says
    // it is no error page.)
    tabs.load(1, &mut [&mut opener, &mut sandboxed], &elsewhere("/plain"));
    // Nor to a blob whose maker had one: the blob's document has its
    // maker's, but its response has none (Chromium's `SanitizeResponse`
    // reads the response's headers).
    let maker = url::Url::parse(&elsewhere("/")).unwrap();
    let blob = format!("blob:{}made", maker.as_str());
    partition
        .network()
        .register_blob_url(
            0,
            None,
            net::BlobPartition::StorageKey(site::StorageKey::first_party(&maker.origin())),
            &blob,
            "text/html".to_owned(),
            b"<p>blob</p>".to_vec().into(),
            net::policy_container::PolicyContainer {
                opener_policy: CrossOriginOpenerPolicy::SameOrigin,
                ..Default::default()
            },
        )
        .unwrap();
    tabs.load(1, &mut [&mut opener, &mut sandboxed], &blob);
    // Nor through a redirect with one, whatever the document's
    // (Chromium's `SanitizeResponse` as it redirects).
    sandboxed.navigate(&mut tabs.hosts, elsewhere("/through"));
    let (tab, error) = pump_till_refused(
        &mut [&mut opener, &mut sandboxed],
        &mut tabs.hosts,
        &tabs.events,
    );
    assert_eq!(tab, Some(TabId(1)));
    assert_eq!(
        error.blocked_by_response,
        Some(BlockedByResponseReason::CoopSandboxedIframeCannotNavigateToCoopPage)
    );

    // The main frame's popup isn't sandboxed: it shows the document.
    let main = opener.frame_tree().root_local_token();
    let mut free = tabs.popup(&mut opener, main, 2, "");
    // Its opener is the top-level document: its policy.
    assert_eq!(
        opener_policy(&free),
        CrossOriginOpenerPolicy::SameOriginAllowPopups
    );
    tabs.load(
        2,
        &mut [&mut opener, &mut sandboxed, &mut free],
        &elsewhere("/coop"),
    );
    assert!(
        top_origin(&free).is_tuple(),
        "a document, not an error page"
    );
    assert_eq!(opener_policy(&free), CrossOriginOpenerPolicy::SameOrigin);

    free.shutdown(&mut tabs.hosts);
    sandboxed.shutdown(&mut tabs.hosts);
    opener.shutdown(&mut tabs.hosts);
}

/// A `same-origin` page's frame of another origin (of its site: another
/// port) opens its windows with no opener and no name (HTML's rules for
/// choosing a navigable; Chromium's `CoopSuppressOpener`); a frame of the
/// page's origin, or one of a page of another policy, as it asks.
#[test]
fn a_same_origin_pages_frames_of_another_origin_open_windows_with_no_opener() {
    let framed = server(&[("/", ServerRoute::ok("text/html", "<p>framed</p>"))]);
    let page = |policy: &str| {
        ServerRoute::ok(
            "text/html",
            format!("<iframe src='{}'></iframe>", framed.url("/")),
        )
        .with_header("Cross-Origin-Opener-Policy", policy)
    };
    let server = server(&[
        ("/coop", page("same-origin")),
        ("/soap", page("same-origin-allow-popups")),
    ]);
    let mut tabs = Tabs::new();
    for (path, suppressed) in [("/coop", true), ("/soap", false)] {
        let mut tab = tabs.tab(0);
        tab.navigate(&mut tabs.hosts, server.url(path));
        let framed_url = framed.url("/");
        pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
            let tree = tabs[0].frame_tree();
            tree.children(tree.root())
                .first()
                .is_some_and(|&child| tree.url(child) == Some(framed_url.as_str()))
        });
        let tree = tab.frame_tree();
        let child = tree
            .local_token(tree.children(tree.root())[0])
            .expect("the iframe's token");
        for (frame, of_another_origin) in [(child, true), (tree.root_local_token(), false)] {
            tab.on_renderer_message(
                &mut tabs.hosts,
                &RendererHostMsg::CreateNewWindow {
                    request_id: 1,
                    opener: frame,
                    url: protocol::BoundedUrl::new(),
                    name: protocol::bounded_frame_name("asked"),
                    user_gesture: true,
                    noopener: false,
                    noreferrer: false,
                    referrer_policy: Default::default(),
                    post_data: None,
                    form_submission: false,
                },
            );
            let [params] = <[_; 1]>::try_from(tab.take_new_windows()).expect("one new window");
            let expected = suppressed && of_another_origin;
            assert_eq!(
                params.noopener, expected,
                "{path}, the iframe's: {of_another_origin}"
            );
            assert_eq!(params.name, if expected { "" } else { "asked" });
            tab.window_ignored(&params).unwrap();
        }
        tab.shutdown(&mut tabs.hosts);
    }
}

/// A popup whose navigation's policy requires it goes to a browsing
/// instance of its own: a renderer of its own, its name gone (Chromium's
/// `kCoopSwap`), its policy the document's; one of the same origin and
/// policy as its opener's top-level document. A `same-origin-allow-popups`
/// page's popup keeps its browsing instance and name on its first
/// navigation, to a page of none on another site.
#[test]
fn an_opener_policy_takes_a_popup_to_a_browsing_instance_of_its_own() {
    let server = server(&[
        ("/", ServerRoute::ok("text/html", "<p>opener</p>")),
        (
            "/coop",
            ServerRoute::ok("text/html", "<p>coop</p>")
                .with_header("Cross-Origin-Opener-Policy", "same-origin"),
        ),
        (
            "/soap",
            ServerRoute::ok("text/html", "<p>soap</p>")
                .with_header("Cross-Origin-Opener-Policy", "same-origin-allow-popups"),
        ),
        ("/plain", ServerRoute::ok("text/html", "<p>plain</p>")),
    ]);
    let mut tabs = Tabs::new();
    let mut opener = tabs.tab(0);
    tabs.load(0, &mut [&mut opener], &server.url("/"));
    let main = opener.frame_tree().root_local_token();
    let mut popup = tabs.popup(&mut opener, main, 1, "named");
    assert_eq!(popup.browsing_instance(), opener.browsing_instance());
    tabs.load(1, &mut [&mut opener, &mut popup], &server.url("/coop"));
    assert_ne!(popup.browsing_instance(), opener.browsing_instance());
    assert_ne!(popup.renderer_id(), opener.renderer_id());
    assert_eq!(name(&popup), "", "an opener policy's swap takes the name");
    assert_eq!(opener_policy(&popup), CrossOriginOpenerPolicy::SameOrigin);

    let mut soap = tabs.tab(2);
    tabs.load(0, &mut [&mut soap], &server.url("/soap"));
    let main = soap.frame_tree().root_local_token();
    let mut kept = tabs.popup(&mut soap, main, 3, "kept");
    let plain = server.url("/plain").replace("127.0.0.1", "localhost");
    tabs.load(1, &mut [&mut soap, &mut kept], &plain);
    assert_eq!(kept.browsing_instance(), soap.browsing_instance());
    assert_eq!(name(&kept), "kept");
    assert_ne!(kept.renderer_id(), soap.renderer_id(), "another site's");

    for tab in [&mut kept, &mut soap, &mut popup, &mut opener] {
        tab.shutdown(&mut tabs.hosts);
    }
}

/// An error page in place of a document with a policy is compared as a
/// response of none and an opaque origin: it swaps (Chromium's
/// `ComputePoliciesToCommitForError`). So does a navigation one step of
/// whose redirects requires it, whatever its last response.
#[test]
fn an_error_page_and_a_redirects_step_swap() {
    let refused = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let gone = format!(
        "http://127.0.0.1:{}/",
        refused.local_addr().expect("its address").port()
    );
    drop(refused);
    let server = server(&[
        ("/", ServerRoute::ok("text/html", "<p>plain</p>")),
        (
            "/coop",
            ServerRoute::ok("text/html", "<p>coop</p>")
                .with_header("Cross-Origin-Opener-Policy", "same-origin"),
        ),
        (
            "/through",
            ServerRoute::redirect(302, "/")
                .with_header("Cross-Origin-Opener-Policy", "same-origin"),
        ),
    ]);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab(0);
    tabs.load(0, &mut [&mut tab], &server.url("/coop"));
    rename(&mut tabs, &mut tab, "named");
    let before = tab.browsing_instance();
    tabs.load(0, &mut [&mut tab], &gone);
    assert!(!top_origin(&tab).is_tuple(), "an error page");
    assert_ne!(tab.browsing_instance(), before);
    assert_eq!(name(&tab), "");

    let mut other = tabs.tab(1);
    tabs.load(0, &mut [&mut other], &server.url("/"));
    let before = other.browsing_instance();
    other.navigate(&mut tabs.hosts, server.url("/through"));
    let landed = server.url("/");
    let first = other.latest_navigation_id();
    pump_until(&mut [&mut other], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].latest_navigation_id() == first
            && committed(tabs[0]) == Some(landed.as_str())
            && tabs[0].browsing_instance() != before
    });
    assert_eq!(opener_policy(&other), CrossOriginOpenerPolicy::UnsafeNone);

    tab.shutdown(&mut tabs.hosts);
    other.shutdown(&mut tabs.hosts);
}

/// A blob URL's document has the opener policy of the document that made
/// it (Chromium's blob URL's policy container): a `same-origin` page that
/// navigates itself to a blob of its own stays in its browsing instance,
/// as it does to one its iframe of its origin made (which has the page's
/// policy, Chromium's embedded documents'), the blob's document
/// `same-origin`'s too.
#[test]
fn a_blob_urls_document_has_its_makers_opener_policy() {
    let to_blob = |navigated: &str| {
        format!(
            "<script>onload = () => {navigated}.location = URL.createObjectURL(new Blob(['<p>blob</p>'], {{type: 'text/html'}}));</script>"
        )
    };
    let server = server(&[
        (
            "/itself",
            ServerRoute::ok("text/html", to_blob("window"))
                .with_header("Cross-Origin-Opener-Policy", "same-origin"),
        ),
        (
            "/framed",
            ServerRoute::ok("text/html", "<iframe src='/frame'></iframe>")
                .with_header("Cross-Origin-Opener-Policy", "same-origin"),
        ),
        ("/frame", ServerRoute::ok("text/html", to_blob("top"))),
    ]);
    let mut tabs = Tabs::new();
    for path in ["/itself", "/framed"] {
        let mut tab = tabs.tab(0);
        tab.navigate(&mut tabs.hosts, server.url(path));
        let page = server.url(path);
        pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
            committed(tabs[0]) == Some(page.as_str())
        });
        let before = tab.browsing_instance();
        pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
            committed(tabs[0]).is_some_and(|url| url.starts_with("blob:"))
        });
        assert_eq!(tab.browsing_instance(), before, "{path}");
        assert_eq!(
            opener_policy(&tab),
            CrossOriginOpenerPolicy::SameOrigin,
            "{path}"
        );
        tab.shutdown(&mut tabs.hosts);
    }
}

/// A navigation the browser starts to another site than the tab shows
/// takes the tab to a browsing instance of its own (Chromium's
/// `kSecuritySwap`), clearing `window.name` per HTML `#resetBCName`; one to
/// the same site, a reload, a traversal, a new tab's first navigation, an
/// error page's, and one to a `data:` URL keep it.
#[test]
fn a_navigation_the_browser_starts_to_another_site_swaps() {
    let server = server(&[
        ("/", ServerRoute::ok("text/html", "<p>a</p>")),
        ("/other", ServerRoute::ok("text/html", "<p>other</p>")),
    ]);
    let a = server.url("/");
    let b = server.url("/").replace("127.0.0.1", "localhost");
    let b2 = server.url("/other").replace("127.0.0.1", "localhost");
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab(0);
    let opened = tab.browsing_instance();
    tabs.load(0, &mut [&mut tab], &a);
    assert_eq!(
        tab.browsing_instance(),
        opened,
        "a new tab's first navigation"
    );
    rename(&mut tabs, &mut tab, "kept");
    tabs.load(0, &mut [&mut tab], &b);
    let swapped = tab.browsing_instance();
    assert_ne!(swapped, opened);
    assert_eq!(
        name(&tab),
        "",
        "a browsing instance swap clears window.name"
    );
    tabs.load(0, &mut [&mut tab], &b2);
    assert_eq!(tab.browsing_instance(), swapped, "the same site");
    let reloaded = tab.latest_navigation_id();
    tab.reload(&mut tabs.hosts);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].latest_navigation_id() > reloaded && committed(tabs[0]) == Some(b2.as_str())
    });
    assert_eq!(tab.browsing_instance(), swapped, "a reload");
    assert!(tab.go_back(&mut tabs.hosts));
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        committed(tabs[0]) == Some(b.as_str())
    });
    assert!(tab.go_back(&mut tabs.hosts));
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        committed(tabs[0]) == Some(a.as_str())
    });
    assert_eq!(
        tab.browsing_instance(),
        swapped,
        "a traversal to another site"
    );
    let refused = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let gone = format!(
        "http://localhost:{}/",
        refused.local_addr().expect("its address").port()
    );
    drop(refused);
    tabs.load(0, &mut [&mut tab], &gone);
    assert!(!top_origin(&tab).is_tuple(), "an error page");
    assert_eq!(tab.browsing_instance(), swapped, "an error page's");
    // (The error page is of its URL's site: back to `a` is another site's
    // again.)
    tabs.load(0, &mut [&mut tab], &a);
    let at_a = tab.browsing_instance();
    let data = "data:text/html,<p>data</p>";
    tabs.load(0, &mut [&mut tab], data);
    assert_eq!(tab.browsing_instance(), at_a, "a data: URL's");

    tab.shutdown(&mut tabs.hosts);
}

/// End-to-end COOP navigation reporting: verifies enforced + report-only
/// four-report delivery (including COEP-RO augmentation of COOP-RO), redirect
/// hop `navigation-to-response` + `navigation-from-response` delivery, and
/// suppression when a browsing context group holds only a single window.
#[test]
fn coop_navigation_reports_deliver_for_enforce_report_only_and_redirect_hops() {
    let other = server(&[
        (
            "/popup",
            ServerRoute::ok("text/html", "<p>popup</p>")
                .with_header(
                    "Cross-Origin-Opener-Policy",
                    r#"same-origin-allow-popups; report-to="pop-ep""#,
                )
                .with_header("Cross-Origin-Embedder-Policy", "require-corp")
                .with_header(
                    "Cross-Origin-Opener-Policy-Report-Only",
                    r#"same-origin; report-to="pop-ro""#,
                )
                .with_header(
                    "Reporting-Endpoints",
                    r#"pop-ep="/pop-ep", pop-ro="/pop-ro""#,
                ),
        ),
        ("/pop-ep", ServerRoute::ok("text/plain", "ok")),
        ("/pop-ro", ServerRoute::ok("text/plain", "ok")),
        ("/hop-ep", ServerRoute::ok("text/plain", "ok")),
        ("/plain", ServerRoute::ok("text/html", "<p>plain</p>")),
    ]);
    let main_server = server(&[
        (
            "/opener",
            ServerRoute::ok("text/html", "<p>opener</p>")
                .with_header(
                    "Cross-Origin-Opener-Policy",
                    r#"same-origin-allow-popups; report-to="op-ep""#,
                )
                .with_header(
                    "Cross-Origin-Opener-Policy-Report-Only",
                    r#"same-origin; report-to="op-ro""#,
                )
                .with_header("Cross-Origin-Embedder-Policy-Report-Only", "require-corp")
                .with_header("Referrer-Policy", "origin")
                .with_header("Reporting-Endpoints", r#"op-ep="/op-ep", op-ro="/op-ro""#),
        ),
        ("/final", ServerRoute::ok("text/html", "<p>final</p>")),
        (
            "/alone",
            ServerRoute::ok("text/html", "<p>alone</p>")
                .with_header(
                    "Cross-Origin-Opener-Policy",
                    r#"same-origin; report-to="alone-ep""#,
                )
                .with_header("Reporting-Endpoints", r#"alone-ep="/alone-ep""#),
        ),
        ("/op-ep", ServerRoute::ok("text/plain", "ok")),
        ("/op-ro", ServerRoute::ok("text/plain", "ok")),
        ("/alone-ep", ServerRoute::ok("text/plain", "ok")),
    ]);
    let redir_target = main_server.url("/final");
    let redirect_server = server(&[
        (
            "/hop",
            ServerRoute::redirect(302, &redir_target)
                .with_header(
                    "Cross-Origin-Opener-Policy",
                    r#"same-origin; report-to="hop-ep""#,
                )
                .with_header("Reporting-Endpoints", r#"hop-ep="/hop-ep""#),
        ),
        ("/hop-ep", ServerRoute::ok("text/plain", "ok")),
    ]);

    let partition = in_memory();
    let mut tabs = Tabs::new();

    // 1. Cross-origin popup with both enforced and report-only COOP -> 4 reports.
    let mut opener = tabs.tab_in(0, partition.clone());
    let opener_url = main_server.url("/opener");
    tabs.load(0, &mut [&mut opener], &opener_url);
    let root_token = opener.frame_tree().root_local_token();
    let mut popup = tabs.popup(&mut opener, root_token, 1, "");
    let popup_url = other.url("/popup").replace("127.0.0.1", "localhost");
    tabs.load(1, &mut [&mut opener, &mut popup], &popup_url);

    // 2. Redirect hop with COOP `same-origin` between `unsafe-none` opener and
    //    `unsafe-none` final page -> hop receives both `to` and `from` reports.
    let mut opener2 = tabs.tab_in(2, partition.clone());
    let final_url = main_server.url("/final");
    tabs.load(0, &mut [&mut opener2], &final_url);
    let root2 = opener2.frame_tree().root_local_token();
    let mut popup2 = tabs.popup(&mut opener2, root2, 3, "");
    let hop_url = redirect_server
        .url("/hop")
        .replace("127.0.0.1", "localhost");
    popup2.navigate(&mut tabs.hosts, hop_url);
    pump_until(
        &mut [&mut opener, &mut popup, &mut opener2, &mut popup2],
        &mut tabs.hosts,
        &tabs.events,
        &|ts| committed(ts[3]) == Some(final_url.as_str()),
    );

    // 3. Single-tab BCG: navigating from COOP `same-origin` to cross-origin
    //    `unsafe-none` emits zero reports because no other window is severed.
    let mut alone = tabs.tab_in(4, partition);
    tabs.load(0, &mut [&mut alone], &main_server.url("/alone"));
    tabs.load(
        0,
        &mut [&mut alone],
        &other.url("/plain").replace("127.0.0.1", "localhost"),
    );

    let collect = |srv: &net::test_server::TestServer, path: &str| -> Vec<serde_json::Value> {
        srv.requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.target == path)
            .flat_map(|r| {
                serde_json::from_slice::<Vec<serde_json::Value>>(&r.body).unwrap_or_default()
            })
            .collect()
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let (op_ep, op_ro, pop_ep, pop_ro, hop_ep) = loop {
        let a = collect(&main_server, "/op-ep");
        let b = collect(&main_server, "/op-ro");
        let c = collect(&other, "/pop-ep");
        let d = collect(&other, "/pop-ro");
        let e = collect(&redirect_server, "/hop-ep");
        if !a.is_empty() && !b.is_empty() && !c.is_empty() && !d.is_empty() && e.len() >= 2 {
            break (a, b, c, d, e);
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for COOP reports: op_ep={a:?}, op_ro={b:?}, pop_ep={c:?}, pop_ro={d:?}, hop_ep={e:?}"
        );
        std::thread::sleep(Duration::from_millis(25));
    };

    assert_eq!(op_ep[0]["type"], "coop");
    assert_eq!(op_ep[0]["url"], opener_url);
    assert_eq!(op_ep[0]["body"]["type"], "navigation-from-response");
    assert_eq!(op_ep[0]["body"]["disposition"], "enforce");
    assert_eq!(
        op_ep[0]["body"]["effectivePolicy"],
        "same-origin-allow-popups"
    );

    assert_eq!(op_ro[0]["body"]["type"], "navigation-from-response");
    assert_eq!(op_ro[0]["body"]["disposition"], "reporting");
    assert_eq!(op_ro[0]["body"]["effectivePolicy"], "same-origin-plus-coep");

    assert_eq!(pop_ep[0]["url"], popup_url);
    assert_eq!(pop_ep[0]["body"]["type"], "navigation-to-response");
    assert_eq!(pop_ep[0]["body"]["disposition"], "enforce");
    assert_eq!(
        pop_ep[0]["body"]["effectivePolicy"],
        "same-origin-allow-popups"
    );
    assert_eq!(pop_ep[0]["body"]["previousResponseURL"], "");

    assert_eq!(pop_ro[0]["body"]["type"], "navigation-to-response");
    assert_eq!(pop_ro[0]["body"]["disposition"], "reporting");
    assert_eq!(
        pop_ro[0]["body"]["effectivePolicy"],
        "same-origin-plus-coep"
    );

    assert!(hop_ep.iter().any(|r| {
        r["body"]["type"] == "navigation-to-response"
            && r["body"]["disposition"] == "enforce"
            && r["body"]["effectivePolicy"] == "same-origin"
    }));
    assert!(hop_ep.iter().any(|r| {
        r["body"]["type"] == "navigation-from-response"
            && r["body"]["disposition"] == "enforce"
            && r["body"]["effectivePolicy"] == "same-origin"
    }));

    // Single-tab BCG must never emit COOP breakage reports.
    assert!(collect(&main_server, "/alone-ep").is_empty());

    alone.shutdown(&mut tabs.hosts);
    popup2.shutdown(&mut tabs.hosts);
    opener2.shutdown(&mut tabs.hosts);
    popup.shutdown(&mut tabs.hosts);
    opener.shutdown(&mut tabs.hosts);
}
