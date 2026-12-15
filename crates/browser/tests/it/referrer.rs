//! End-to-end `Referrer-Policy`, `PolicyContainer` inheritance, `Referer`
//! header, `Document.referrer`, session history reload/back-forward replay,
//! `window.open(..., "noreferrer")`, `about:srcdoc` ancestor resolution, and
//! redirected worker `fetch()` tests.

use browser::{HostMappingRules, NetworkContextParams, Profile, StoragePartition};
use net::test_server::Route as ServerRoute;
use protocol::network::ReferrerPolicy;

use crate::cross_origin_opener_policy::{Tabs, pump_until};
use crate::navigation::server;

fn test_partition() -> StoragePartition {
    StoragePartition::new(
        &Profile::in_memory(),
        NetworkContextParams {
            user_agent: browser::user_agent(),
            host_resolver_rules: HostMappingRules::parse(
                "MAP *.test 127.0.0.1, MAP *.localhost 127.0.0.1",
            )
            .expect("host mapping parses"),
            ..Default::default()
        },
    )
    .expect("storage partition starts")
}

type Committed<'a> = &'a dyn Fn(Option<&str>) -> bool;

fn child(tab: &browser::WebContents, index: usize) -> Option<(Option<String>, ReferrerPolicy)> {
    let tree = tab.frame_tree();
    let child = *tree.children(tree.root()).get(index)?;
    Some((
        tree.url(child).map(str::to_owned),
        tree.policy_container(child).referrer_policy,
    ))
}

#[test]
fn policy_container_referrer_policy_and_inheritance() {
    let page = "<iframe src=/own></iframe>\
        <iframe srcdoc='<p>srcdoc</p>'></iframe>\
        <iframe></iframe>\
        <iframe src='data:text/html,<p>data</p>'></iframe>\
        <script>\
          const blob = document.createElement('iframe');\
          blob.src = URL.createObjectURL(new Blob(['<p>blob</p>'], {type: 'text/html'}));\
          document.body.append(blob);\
          const blank = document.createElement('iframe');\
          blank.src = '/own?blank';\
          blank.onload = () => {\
            if (!blank.dataset.went) {\
              blank.dataset.went = '1';\
              blank.contentWindow.location = 'about:blank';\
            }\
          };\
          document.body.append(blank);\
          const js = document.createElement('iframe');\
          document.body.append(js);\
          js.src = \"javascript:'<p>js</p>'\";\
        </script>";
    let server = server(&[
        (
            "/",
            ServerRoute::ok("text/html", page).with_header("Referrer-Policy", "origin"),
        ),
        (
            "/own",
            ServerRoute::ok("text/html", "<p>own</p>")
                .with_header("Referrer-Policy", "same-origin"),
        ),
    ]);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    let url = server.url_for_host("a.test", "/");
    tabs.load(0, &mut [&mut tab], &url);

    let tree = tab.frame_tree();
    assert_eq!(
        tree.policy_container(tree.root()).referrer_policy,
        ReferrerPolicy::Origin,
        "document adopts HTTP Referrer-Policy even on insecure HTTP"
    );
    let own = server.url_for_host("a.test", "/own");
    let expected: [(Committed<'_>, ReferrerPolicy); 7] = [
        (&|u| u == Some(own.as_str()), ReferrerPolicy::SameOrigin),
        (&|u| u == Some("about:srcdoc"), ReferrerPolicy::Origin),
        (&|u| u.is_none(), ReferrerPolicy::Origin),
        (
            &|u| u.is_some_and(|u| u.starts_with("data:")),
            ReferrerPolicy::Origin,
        ),
        (
            &|u| u.is_some_and(|u| u.starts_with("blob:")),
            ReferrerPolicy::Origin,
        ),
        (&|u| u == Some("about:blank"), ReferrerPolicy::Origin),
        (
            &|u| u.is_some_and(|u| u.starts_with("javascript:")),
            ReferrerPolicy::Origin,
        ),
    ];
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        expected.iter().enumerate().all(|(index, (ready, _))| {
            child(tabs[0], index).is_some_and(|(u, _)| ready(u.as_deref()))
        })
    });
    for (index, (_, policy)) in expected.iter().enumerate() {
        assert_eq!(
            child(&tab, index).map(|(_, p)| p),
            Some(*policy),
            "child frame {index}"
        );
    }
}

#[test]
fn navigation_referer_document_referrer_reload_and_history() {
    let report_html = "<script>document.title = 'REF=' + document.referrer;</script>";
    let start_html =
        "<script>onload = () => { document.title = 'START=' + document.referrer; };</script>";
    let start_go_html = "<script>onload = () => { location.href = '/target'; };</script>";
    let origin_start = "<script>onload = () => { location.href = '/target-origin'; };</script>";
    let blank_host = "<iframe></iframe>\
      <script>\
        onload = () => {\
          const f = document.querySelector('iframe');\
          f.onload = () => { document.title = 'BLANK=' + f.contentDocument.referrer; };\
          f.src = 'about:blank';\
        };\
      </script>";
    let server = server(&[
        ("/start", ServerRoute::ok("text/html", start_html)),
        ("/start-go", ServerRoute::ok("text/html", start_go_html)),
        (
            "/origin-start",
            ServerRoute::ok("text/html", origin_start).with_header("Referrer-Policy", "origin"),
        ),
        (
            "/target",
            ServerRoute::ok("text/html", report_html).with_header("Cache-Control", "no-store"),
        ),
        ("/target-origin", ServerRoute::ok("text/html", report_html)),
        ("/third", ServerRoute::ok("text/html", report_html)),
        ("/blank-host", ServerRoute::ok("text/html", blank_host)),
    ]);

    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());

    // 1. Browser-initiated load has empty `document.referrer` and no `Referer`.
    let start_plain = server.url_for_host("a.test", "/start");
    tabs.load(0, &mut [&mut tab], &start_plain);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == "START="
    });
    assert_eq!(
        server
            .requests()
            .iter()
            .rfind(|r| r.target == "/start")
            .and_then(|r| r.header("referer")),
        None
    );

    // 2. Script navigation sends full same-origin `Referer` and sets `document.referrer`.
    let start_go = server.url_for_host("a.test", "/start-go");
    tabs.load(0, &mut [&mut tab], &start_go);
    let expected_ref = format!("REF={start_go}");
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == expected_ref
    });
    let target_hits_before = server
        .requests()
        .iter()
        .filter(|r| r.target == "/target")
        .count();

    // 3. Reload replays stored history referrer (`start_go`), not `/target`.
    tab.reload(&mut tabs.hosts);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        server
            .requests()
            .iter()
            .filter(|r| r.target == "/target")
            .count()
            > target_hits_before
            && tabs[0].title() == expected_ref
    });
    assert_eq!(
        server
            .requests()
            .iter()
            .rfind(|r| r.target == "/target")
            .and_then(|r| r.header("referer")),
        Some(start_go.as_str())
    );

    // 4. Navigating to `/third` then going back replays `start_go`.
    let third = server.url_for_host("a.test", "/third");
    tabs.load(0, &mut [&mut tab], &third);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == "REF="
    });
    let hits_before_back = server
        .requests()
        .iter()
        .filter(|r| r.target == "/target")
        .count();
    assert!(tab.go_back(&mut tabs.hosts));
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        server
            .requests()
            .iter()
            .filter(|r| r.target == "/target")
            .count()
            > hits_before_back
            && tabs[0].title() == expected_ref
    });
    assert_eq!(
        server
            .requests()
            .iter()
            .rfind(|r| r.target == "/target")
            .and_then(|r| r.header("referer")),
        Some(start_go.as_str())
    );

    // 5. `Referrer-Policy: origin` header trims same-origin navigation to `origin + "/"`.
    let origin_url = server.url_for_host("a.test", "/origin-start");
    let expected_origin = server.url_for_host("a.test", "/");
    let expected_origin_title = format!("REF={expected_origin}");
    tabs.load(0, &mut [&mut tab], &origin_url);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == expected_origin_title
    });

    // 6. Explicit `iframe.src = "about:blank"` gets `origin + "/"` under default policy.
    let blank_url = server.url_for_host("a.test", "/blank-host");
    let expected_blank = format!("BLANK={expected_origin}");
    tabs.load(0, &mut [&mut tab], &blank_url);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == expected_blank
    });
}

#[test]
fn fetch_srcdoc_and_redirected_worker_send_expected_referer() {
    let worker_origin_js = "fetch('/worker-origin-ping').then(() => postMessage('done'));";
    let worker_plain_js = "fetch('/worker-plain-ping').then(() => postMessage('done'));";
    let page = "<iframe srcdoc=\"<script>fetch('/srcdoc-ping').then(() => parent.postMessage('s','*'));</script>\"></iframe>\
      <script>\
        let done = 0;\
        const finish = () => { if (++done === 6) document.title = 'ALL_DONE'; };\
        addEventListener('message', e => { if (e.data === 's') finish(); });\
        fetch('/default-ping').then(finish);\
        fetch('/custom-ping', { referrer: '/custom/ref#frag' }).then(finish);\
        fetch('/none-ping', { referrer: '' }).then(finish);\
        const w1 = new Worker('/worker-redir-origin');\
        w1.onmessage = finish;\
        const w2 = new Worker('/worker-redir-plain');\
        w2.onmessage = finish;\
      </script>";
    let server = server(&[
        ("/page", ServerRoute::ok("text/html", page)),
        ("/default-ping", ServerRoute::ok("text/plain", "ok")),
        ("/custom-ping", ServerRoute::ok("text/plain", "ok")),
        ("/none-ping", ServerRoute::ok("text/plain", "ok")),
        ("/srcdoc-ping", ServerRoute::ok("text/plain", "ok")),
        ("/worker-origin-ping", ServerRoute::ok("text/plain", "ok")),
        ("/worker-plain-ping", ServerRoute::ok("text/plain", "ok")),
        (
            "/worker-redir-origin",
            ServerRoute::redirect(302, "/workers/final-origin.js"),
        ),
        (
            "/workers/final-origin.js",
            ServerRoute::ok("text/javascript", worker_origin_js)
                .with_header("Referrer-Policy", "origin"),
        ),
        (
            "/worker-redir-plain",
            ServerRoute::redirect(302, "/workers/final-plain.js"),
        ),
        (
            "/workers/final-plain.js",
            ServerRoute::ok("text/javascript", worker_plain_js),
        ),
    ]);

    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    let page_url = server.url_for_host("a.test", "/page");
    tabs.load(0, &mut [&mut tab], &page_url);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == "ALL_DONE"
    });

    let reqs = server.requests();
    let referer_of = |target: &str| {
        reqs.iter()
            .rfind(|r| r.target == target)
            .and_then(|r| r.header("referer"))
            .map(str::to_owned)
    };
    assert_eq!(
        referer_of("/default-ping").as_deref(),
        Some(page_url.as_str())
    );
    assert_eq!(
        referer_of("/custom-ping").as_deref(),
        Some(server.url_for_host("a.test", "/custom/ref").as_str())
    );
    assert_eq!(referer_of("/none-ping"), None);
    // `about:srcdoc` walks up to its parent container document URL.
    assert_eq!(
        referer_of("/srcdoc-ping").as_deref(),
        Some(page_url.as_str())
    );
    // Redirected worker with `Referrer-Policy: origin` sends origin + "/".
    assert_eq!(
        referer_of("/worker-origin-ping").as_deref(),
        Some(server.url_for_host("a.test", "/").as_str())
    );
    // Redirected worker with default policy sends its final response URL.
    assert_eq!(
        referer_of("/worker-plain-ping").as_deref(),
        Some(
            server
                .url_for_host("a.test", "/workers/final-plain.js")
                .as_str()
        )
    );
}

#[test]
fn window_open_noreferrer_omits_referer_while_noopener_keeps_it() {
    let opener_html = "<script>\
        onload = () => {\
          window.open('/opened-noref', '_blank', 'noreferrer');\
          window.open('/opened-withref', '_blank', 'noopener');\
        };\
      </script>";
    let opened_html = "<script>document.title = 'OPENED=' + document.referrer;</script>";
    let server = server(&[
        ("/opener", ServerRoute::ok("text/html", opener_html)),
        ("/opened-noref", ServerRoute::ok("text/html", opened_html)),
        ("/opened-withref", ServerRoute::ok("text/html", opened_html)),
    ]);

    let mut tabs = Tabs::new();
    let partition = test_partition();
    let mut opener = tabs.tab_in(0, partition.clone());
    opener.set_opens_windows(true);
    let url = server.url_for_host("a.test", "/opener");
    tabs.load(0, &mut [&mut opener], &url);

    let mut requested = Vec::new();
    let deadline = std::time::Instant::now() + crate::navigation::TIMEOUT;
    loop {
        for params in opener.take_new_windows() {
            assert!(params.noopener);
            opener.window_ignored(&params).unwrap();
            requested.push(params);
        }
        if requested.len() >= 2 {
            break;
        }
        let ev = tabs
            .events
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .expect("new window event before timeout");
        match ev {
            (
                _,
                browser::ContentsEvent::Renderer {
                    renderer,
                    local_root,
                    msg,
                },
            ) => opener.on_renderer_message_for_root(&mut tabs.hosts, renderer, local_root, &msg),
            (_, ev) => opener.on_navigation_event(&mut tabs.hosts, ev),
        }
    }

    let mut tab_noref = tabs.tab_in(1, partition.clone());
    let mut tab_withref = tabs.tab_in(2, partition);
    tab_noref.navigate_opened(&mut tabs.hosts, &requested[0].open_url_params());
    tab_withref.navigate_opened(&mut tabs.hosts, &requested[1].open_url_params());
    let expected_withref = format!("OPENED={url}");
    pump_until(
        &mut [&mut tab_noref, &mut tab_withref],
        &mut tabs.hosts,
        &tabs.events,
        &|tabs| tabs[0].title() == "OPENED=" && tabs[1].title() == expected_withref,
    );

    let reqs = server.requests();
    assert_eq!(
        reqs.iter()
            .rfind(|r| r.target == "/opened-noref")
            .and_then(|r| r.header("referer")),
        None
    );
    assert_eq!(
        reqs.iter()
            .rfind(|r| r.target == "/opened-withref")
            .and_then(|r| r.header("referer")),
        Some(url.as_str())
    );
}

#[test]
fn meta_referrer_updates_policy_container_fragment_order_and_legacy_keywords() {
    let page = "<!doctype html><head></head><body><script>\
        async function run() {\
          const pre = document.createElement('script');\
          pre.textContent = \"window.p1 = fetch('/frag-pre');\";\
          const meta = document.createElement('meta');\
          meta.name = 'referrer';\
          meta.content = 'no-referrer';\
          const post = document.createElement('script');\
          post.textContent = \"window.p2 = fetch('/frag-post');\";\
          const frag = new DocumentFragment();\
          frag.append(pre, meta, post);\
          document.head.append(frag);\
          await Promise.all([window.p1, window.p2]);\
          /* Shadow DOM <meta name=referrer> must be ignored. */\
          const host = document.createElement('div');\
          const sr = host.attachShadow({ mode: 'open' });\
          const sm = document.createElement('meta');\
          sm.name = 'referrer';\
          sm.content = 'unsafe-url';\
          sr.append(sm);\
          document.body.append(host);\
          await fetch('/after-shadow');\
          /* Empty and invalid content must leave the previous policy intact. */\
          meta.content = '';\
          await fetch('/after-empty');\
          meta.content = 'not-a-valid-policy';\
          await fetch('/after-invalid');\
          /* Legacy keywords: always -> unsafe-url, never -> no-referrer, origin-when-crossorigin, default. */\
          meta.content = '  always  ';\
          await fetch('/legacy-always');\
          meta.content = 'never';\
          await fetch('/legacy-never');\
          meta.content = 'origin-when-crossorigin';\
          await fetch('/legacy-owc');\
          meta.content = 'default';\
          await fetch('/legacy-default');\
          /* Final dynamic update synced to Browser PolicyContainer & LoaderParams. */\
          meta.content = 'origin';\
          document.title = 'META_ORIGIN';\
        }\
        run();\
      </script></body>";
    let server = server(&[
        ("/dir/page", ServerRoute::ok("text/html", page)),
        ("/frag-pre", ServerRoute::ok("text/plain", "ok")),
        ("/frag-post", ServerRoute::ok("text/plain", "ok")),
        ("/after-shadow", ServerRoute::ok("text/plain", "ok")),
        ("/after-empty", ServerRoute::ok("text/plain", "ok")),
        ("/after-invalid", ServerRoute::ok("text/plain", "ok")),
        ("/legacy-always", ServerRoute::ok("text/plain", "ok")),
        ("/legacy-never", ServerRoute::ok("text/plain", "ok")),
        ("/legacy-owc", ServerRoute::ok("text/plain", "ok")),
        ("/legacy-default", ServerRoute::ok("text/plain", "ok")),
        (
            "/after-meta-nav",
            ServerRoute::ok(
                "text/html",
                "<script>document.title = 'NAV=' + document.referrer;</script>",
            ),
        ),
    ]);

    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    let page_url = server.url_for_host("a.test", "/dir/page");
    let origin_url = server.url_for_host("a.test", "/");
    tabs.load(0, &mut [&mut tab], &page_url);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        let tree = tabs[0].frame_tree();
        tabs[0].title() == "META_ORIGIN"
            && tree.policy_container(tree.root()).referrer_policy == ReferrerPolicy::Origin
    });

    let reqs = server.requests();
    let referer_of = |target: &str| {
        reqs.iter()
            .rfind(|r| r.target == target)
            .and_then(|r| r.header("referer"))
            .map(str::to_owned)
    };
    assert_eq!(referer_of("/frag-pre").as_deref(), Some(page_url.as_str()));
    assert_eq!(referer_of("/frag-post"), None);
    assert_eq!(referer_of("/after-shadow"), None);
    assert_eq!(referer_of("/after-empty"), None);
    assert_eq!(referer_of("/after-invalid"), None);
    assert_eq!(
        referer_of("/legacy-always").as_deref(),
        Some(page_url.as_str())
    );
    assert_eq!(referer_of("/legacy-never"), None);
    assert_eq!(
        referer_of("/legacy-owc").as_deref(),
        Some(page_url.as_str())
    );
    assert_eq!(
        referer_of("/legacy-default").as_deref(),
        Some(page_url.as_str())
    );

    // Wait-free check after DidUpdateReferrerPolicy applied on UI thread: a
    // new `blob:` iframe created now inherits `Origin` from updated LoaderParams,
    // and a subsequent link navigation sends `origin + "/"`.
    tab.webdriver(
        1,
        None,
        protocol::webdriver::WebDriverCommand::ExecuteScript {
            body: "const f = document.createElement('iframe');\
                   f.src = URL.createObjectURL(new Blob(['<p>b</p>'], {type: 'text/html'}));\
                   document.body.append(f);"
                .to_owned(),
            args: Vec::new(),
            is_async: false,
        },
    )
    .unwrap();
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        child(tabs[0], 0).is_some_and(|(u, p)| {
            u.is_some_and(|u| u.starts_with("blob:")) && p == ReferrerPolicy::Origin
        })
    });

    tab.webdriver(
        2,
        None,
        protocol::webdriver::WebDriverCommand::ExecuteScript {
            body: "const a = document.createElement('a');\
                   a.href = '/after-meta-nav';\
                   a.click();"
                .to_owned(),
            args: Vec::new(),
            is_async: false,
        },
    )
    .unwrap();
    let expected_title = format!("NAV={origin_url}");
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == expected_title
    });
    assert_eq!(
        server
            .requests()
            .iter()
            .rfind(|r| r.target == "/after-meta-nav")
            .and_then(|r| r.header("referer")),
        Some(origin_url.as_str())
    );
}

#[test]
fn did_update_referrer_policy_rejects_unknown_frame_and_wrong_local_root() {
    let server = server(&[("/", ServerRoute::ok("text/html", "<title>ok</title>"))]);

    // 1. Unknown frame token kills the renderer with ReferrerPolicyOfUnknownFrame.
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    let url = server.url_for_host("a.test", "/");
    tabs.load(0, &mut [&mut tab], &url);
    let root = tab.frame_tree().root();
    let renderer = tab.frame_tree().renderer_id(root).unwrap();
    let root_local = tab.frame_tree().local_token(root).unwrap();
    tab.on_renderer_message_for_root(
        &mut tabs.hosts,
        renderer,
        Some(root_local),
        &protocol::renderer::RendererHostMsg::DidUpdateReferrerPolicy {
            frame: protocol::LocalFrameToken([0xEE; 16]),
            policy: ReferrerPolicy::NoReferrer,
        },
    );
    assert!(tab.is_crashed());
    assert_eq!(
        tab.frame_tree()
            .policy_container(tab.frame_tree().root())
            .referrer_policy,
        ReferrerPolicy::Default
    );

    // 2. Real frame token routed through a spoofed local_root also kills.
    let mut tabs2 = Tabs::new();
    let mut tab2 = tabs2.tab_in(0, test_partition());
    tabs2.load(0, &mut [&mut tab2], &url);
    let root2 = tab2.frame_tree().root();
    let renderer2 = tab2.frame_tree().renderer_id(root2).unwrap();
    let root_local2 = tab2.frame_tree().local_token(root2).unwrap();
    tab2.on_renderer_message_for_root(
        &mut tabs2.hosts,
        renderer2,
        Some(protocol::LocalFrameToken([0xDD; 16])),
        &protocol::renderer::RendererHostMsg::DidUpdateReferrerPolicy {
            frame: root_local2,
            policy: ReferrerPolicy::NoReferrer,
        },
    );
    assert!(tab2.is_crashed());
    assert_eq!(
        tab2.frame_tree()
            .policy_container(tab2.frame_tree().root())
            .referrer_policy,
        ReferrerPolicy::Default
    );
}

#[test]
fn element_referrerpolicy_and_rel_noreferrer_end_to_end() {
    let server = server(&[
        ("/img-origin.png", ServerRoute::ok("image/png", "")),
        ("/img-none.png", ServerRoute::ok("image/png", "")),
        ("/img-default.png", ServerRoute::ok("image/png", "")),
        ("/script-origin.js", ServerRoute::ok("text/javascript", "")),
        ("/script-none.js", ServerRoute::ok("text/javascript", "")),
        ("/script-default.js", ServerRoute::ok("text/javascript", "")),
        ("/css-origin.css", ServerRoute::ok("text/css", "body{}")),
        ("/css-default.css", ServerRoute::ok("text/css", "body{}")),
        ("/iframe-none", ServerRoute::ok("text/html", "<p>none</p>")),
        (
            "/iframe-origin",
            ServerRoute::ok("text/html", "<p>origin</p>"),
        ),
        (
            "/iframe-target",
            ServerRoute::ok("text/html", "<p>init</p>"),
        ),
        (
            "/link-origin",
            ServerRoute::ok("text/html", "<p>link-origin</p>"),
        ),
        (
            "/link-noref",
            ServerRoute::ok("text/html", "<p>link-noref</p>"),
        ),
        (
            "/link-cleared",
            ServerRoute::ok("text/html", "<p>link-cleared</p>"),
        ),
        (
            "/area-noref",
            ServerRoute::ok("text/html", "<p>area-noref</p>"),
        ),
        (
            "/remote-init",
            ServerRoute::ok("text/html", "<p>remote-init</p>"),
        ),
        (
            "/remote-unsafe",
            ServerRoute::ok("text/html", "<p>remote-unsafe</p>"),
        ),
        (
            "/remote-noref",
            ServerRoute::ok("text/html", "<p>remote-noref</p>"),
        ),
        (
            "/popup-noref",
            ServerRoute::ok(
                "text/html",
                "<script>document.title = 'POP=' + document.referrer;</script>",
            ),
        ),
        (
            "/popup-origin",
            ServerRoute::ok(
                "text/html",
                "<script>document.title = 'POP=' + document.referrer;</script>",
            ),
        ),
        (
            "/dir/page",
            ServerRoute::ok(
                "text/html",
                "<!doctype html><head>\
                 <link rel='stylesheet' referrerpolicy='origin' href='/css-origin.css'>\
                 <link rel='stylesheet' href='/css-default.css'>\
                 <script referrerpolicy='origin' src='/script-origin.js'></script>\
                 <script referrerpolicy='no-referrer' src='/script-none.js'></script>\
                 <script src='/script-default.js'></script>\
                 </head><body>\
                 <img referrerpolicy='origin' src='/img-origin.png'>\
                 <img referrerpolicy='no-referrer' src='/img-none.png'>\
                 <img src='/img-default.png'>\
                 <iframe referrerpolicy='no-referrer' src='/iframe-none'></iframe>\
                 <iframe referrerpolicy='origin' src='/iframe-origin'></iframe>\
                 <iframe name='tgt' src='/iframe-target'></iframe>\
                 <a id='lnk' target='tgt'></a>\
                 <area id='ar' target='tgt' rel='noreferrer' href='/area-noref'>\
                 </body>",
            ),
        ),
    ]);

    let mut tabs = Tabs::new();
    let partition = test_partition();
    let mut tab = tabs.tab_in(0, partition.clone());
    tab.set_opens_windows(true);
    let page_url = server.url_for_host("a.test", "/dir/page");
    let origin_url = server.url_for_host("a.test", "/");
    let remote_init = server.url_for_host("b.test", "/remote-init");
    let remote_unsafe = server.url_for_host("b.test", "/remote-unsafe");
    let remote_noref = server.url_for_host("b.test", "/remote-noref");
    tabs.load(0, &mut [&mut tab], &page_url);

    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|_| {
        let reqs = server.requests();
        [
            "/css-origin.css",
            "/css-default.css",
            "/script-origin.js",
            "/script-none.js",
            "/script-default.js",
            "/img-origin.png",
            "/img-none.png",
            "/img-default.png",
            "/iframe-none",
            "/iframe-origin",
            "/iframe-target",
        ]
        .iter()
        .all(|t| reqs.iter().any(|r| r.target == *t))
    });

    let run_js = |id: u64, tab: &mut browser::WebContents, code: &str| {
        tab.webdriver(
            id,
            None,
            protocol::webdriver::WebDriverCommand::ExecuteScript {
                body: code.to_owned(),
                args: Vec::new(),
                is_async: false,
            },
        )
        .unwrap();
    };

    // 1. <a referrerpolicy="origin"> targeting local iframe.
    run_js(
        1,
        &mut tab,
        "const a = document.getElementById('lnk');\
         a.rel = ''; a.referrerPolicy = 'origin'; a.href = '/link-origin'; a.click();",
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        child(tabs[0], 2)
            .is_some_and(|(u, _)| u.as_deref().is_some_and(|u| u.ends_with("/link-origin")))
    });

    // 2. <a rel="noreferrer" referrerpolicy="unsafe-url">: noreferrer wins.
    run_js(
        2,
        &mut tab,
        "const a = document.getElementById('lnk');\
         a.rel = 'noreferrer'; a.referrerPolicy = 'unsafe-url'; a.href = '/link-noref'; a.click();",
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        child(tabs[0], 2)
            .is_some_and(|(u, _)| u.as_deref().is_some_and(|u| u.ends_with("/link-noref")))
    });

    // 3. Clearing rel="noreferrer" restores Referer under referrerpolicy="origin".
    run_js(
        3,
        &mut tab,
        "const a = document.getElementById('lnk');\
         a.rel = ''; a.referrerPolicy = 'origin'; a.href = '/link-cleared'; a.click();",
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        child(tabs[0], 2)
            .is_some_and(|(u, _)| u.as_deref().is_some_and(|u| u.ends_with("/link-cleared")))
    });

    // 4. <area rel="noreferrer"> omits Referer.
    run_js(4, &mut tab, "document.getElementById('ar').click();");
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        child(tabs[0], 2)
            .is_some_and(|(u, _)| u.as_deref().is_some_and(|u| u.ends_with("/area-noref")))
    });

    // 5. Cross-site remote iframe navigated by <a target="rem" referrerpolicy="unsafe-url">
    // (sends full page URL cross-origin, distinct from default origin-only).
    run_js(
        5,
        &mut tab,
        &format!(
            "const f = document.createElement('iframe');\
             f.name = 'rem'; f.src = '{remote_init}'; document.body.append(f);"
        ),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        child(tabs[0], 3).is_some_and(|(u, _)| u.as_deref() == Some(remote_init.as_str()))
    });
    run_js(
        6,
        &mut tab,
        &format!(
            "const a = document.createElement('a');\
             a.target = 'rem'; a.referrerPolicy = 'unsafe-url'; a.href = '{remote_unsafe}'; a.click();"
        ),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        child(tabs[0], 3).is_some_and(|(u, _)| u.as_deref() == Some(remote_unsafe.as_str()))
    });
    run_js(
        8,
        &mut tab,
        &format!(
            "const a = document.createElement('a');\
             a.target = 'rem'; a.rel = 'noreferrer'; a.referrerPolicy = 'unsafe-url';\
             a.href = '{remote_noref}'; a.click();"
        ),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        child(tabs[0], 3).is_some_and(|(u, _)| u.as_deref() == Some(remote_noref.as_str()))
    });

    // 6. <a target="_blank" rel="noreferrer"> vs <a target="_blank" referrerpolicy="origin">.
    run_js(
        7,
        &mut tab,
        "const a1 = document.createElement('a');\
         a1.target = '_blank'; a1.rel = 'noreferrer'; a1.href = '/popup-noref'; a1.click();\
         const a2 = document.createElement('a');\
         a2.target = '_blank'; a2.referrerPolicy = 'origin'; a2.href = '/popup-origin'; a2.click();",
    );
    let mut requested = Vec::new();
    let deadline = std::time::Instant::now() + crate::navigation::TIMEOUT;
    loop {
        for params in tab.take_new_windows() {
            tab.window_ignored(&params).unwrap();
            requested.push(params);
        }
        if requested.len() >= 2 {
            break;
        }
        let ev = tabs
            .events
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .expect("popup request before timeout");
        match ev {
            (
                _,
                browser::ContentsEvent::Renderer {
                    renderer,
                    local_root,
                    msg,
                },
            ) => tab.on_renderer_message_for_root(&mut tabs.hosts, renderer, local_root, &msg),
            (_, ev) => tab.on_navigation_event(&mut tabs.hosts, ev),
        }
    }
    let mut pop1 = tabs.tab_in(1, partition.clone());
    let mut pop2 = tabs.tab_in(2, partition);
    pop1.navigate_opened(&mut tabs.hosts, &requested[0].open_url_params());
    pop2.navigate_opened(&mut tabs.hosts, &requested[1].open_url_params());
    let expected_pop2 = format!("POP={origin_url}");
    pump_until(
        &mut [&mut pop1, &mut pop2],
        &mut tabs.hosts,
        &tabs.events,
        &|tabs| tabs[0].title() == "POP=" && tabs[1].title() == expected_pop2,
    );

    let reqs = server.requests();
    let referer_of = |target: &str| {
        reqs.iter()
            .rfind(|r| r.target == target)
            .and_then(|r| r.header("referer"))
            .map(str::to_owned)
    };
    assert_eq!(
        referer_of("/css-origin.css").as_deref(),
        Some(origin_url.as_str())
    );
    assert_eq!(
        referer_of("/css-default.css").as_deref(),
        Some(page_url.as_str())
    );
    assert_eq!(
        referer_of("/script-origin.js").as_deref(),
        Some(origin_url.as_str())
    );
    assert_eq!(referer_of("/script-none.js"), None);
    assert_eq!(
        referer_of("/script-default.js").as_deref(),
        Some(page_url.as_str())
    );
    assert_eq!(
        referer_of("/img-origin.png").as_deref(),
        Some(origin_url.as_str())
    );
    assert_eq!(referer_of("/img-none.png"), None);
    assert_eq!(
        referer_of("/img-default.png").as_deref(),
        Some(page_url.as_str())
    );
    assert_eq!(referer_of("/iframe-none"), None);
    assert_eq!(
        referer_of("/iframe-origin").as_deref(),
        Some(origin_url.as_str())
    );
    assert_eq!(
        referer_of("/link-origin").as_deref(),
        Some(origin_url.as_str())
    );
    assert_eq!(referer_of("/link-noref"), None);
    assert_eq!(
        referer_of("/link-cleared").as_deref(),
        Some(origin_url.as_str())
    );
    assert_eq!(referer_of("/area-noref"), None);
    assert_eq!(
        referer_of("/remote-unsafe").as_deref(),
        Some(page_url.as_str())
    );
    assert_eq!(referer_of("/remote-noref"), None);
    assert_eq!(referer_of("/popup-noref"), None);
    assert_eq!(
        referer_of("/popup-origin").as_deref(),
        Some(origin_url.as_str())
    );
}

fn wait_for_requests(
    tab: &mut browser::WebContents,
    tabs: &mut Tabs,
    server: &net::test_server::TestServer,
    expected_targets: &[&str],
) {
    let deadline = std::time::Instant::now() + crate::navigation::TIMEOUT;
    loop {
        let reqs = server.requests();
        if expected_targets
            .iter()
            .all(|t| reqs.iter().any(|r| r.target == *t))
        {
            return;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            let missing: Vec<_> = expected_targets
                .iter()
                .filter(|t| !reqs.iter().any(|r| r.target == **t))
                .collect();
            panic!("timed out waiting for requests: {missing:?}");
        }
        let wait = (deadline - now).min(std::time::Duration::from_millis(10));
        if let Ok((_, ev)) = tabs.events.recv_timeout(wait) {
            match ev {
                browser::ContentsEvent::Renderer {
                    renderer,
                    local_root,
                    msg,
                } => tab.on_renderer_message_for_root(&mut tabs.hosts, renderer, local_root, &msg),
                ev => tab.on_navigation_event(&mut tabs.hosts, ev),
            }
        }
    }
}

#[test]
fn module_graph_dynamic_import_and_modulepreload_referrer() {
    let cors_js = |body: &str| {
        ServerRoute::ok("text/javascript", body).with_header("Access-Control-Allow-Origin", "*")
    };
    let server = server(&[
        ("/mod/root.mjs", cors_js("import '/mod/inherit.mjs';")),
        (
            "/mod/inherit.mjs",
            cors_js("import('./dyn-after-inherit.mjs');")
                .with_header("Referrer-Policy", "unsafe-url, not-a-policy"),
        ),
        ("/mod/dyn-after-inherit.mjs", cors_js("export const d = 1;")),
        (
            "/mod/cross-parent.mjs",
            cors_js("import './cross-peer.mjs';").with_header("Referrer-Policy", "same-origin"),
        ),
        (
            "/mod/cross-peer.mjs",
            cors_js(
                "import(`http://a.test:${location.port}/mod/dyn-from-remote.mjs`);\
                 import(`http://a.test:${location.port}/mod/back.mjs`);",
            )
            .with_header("Referrer-Policy", "unsafe-url"),
        ),
        (
            "/mod/cross-static-parent.mjs",
            cors_js("import './cross-same.mjs';").with_header("Referrer-Policy", "same-origin"),
        ),
        ("/mod/cross-same.mjs", cors_js("export const s = 1;")),
        ("/mod/dyn-from-remote.mjs", cors_js("export const r = 1;")),
        ("/mod/back.mjs", cors_js("export const b = 1;")),
        ("/mod/inline-dep.mjs", cors_js("export const i = 1;")),
        ("/mod/from-data-static.mjs", cors_js("export const ds = 1;")),
        ("/mod/from-data-dyn.mjs", cors_js("export const dd = 1;")),
        ("/mod/from-srcdoc.mjs", cors_js("export const sd = 1;")),
        ("/mod/preload-origin.mjs", cors_js("export const p1 = 1;")),
        ("/mod/preload-default.mjs", cors_js("export const p2 = 1;")),
        (
            "/mod/classic-parser-dyn.mjs",
            cors_js("export const cp = 1;"),
        ),
        (
            "/mod/classic-inline-dyn.mjs",
            cors_js("export const ci = 1;"),
        ),
        (
            "/mod/classic-ext.js",
            cors_js("import('/mod/classic-ext-dyn.mjs');"),
        ),
        ("/mod/classic-ext-dyn.mjs", cors_js("export const ce = 1;")),
        (
            "/dir/mod-page",
            ServerRoute::ok(
                "text/html",
                "<!doctype html><head>\
                 <link rel='modulepreload' referrerpolicy='origin' href='/mod/preload-origin.mjs'>\
                 <link rel='modulepreload' href='/mod/preload-default.mjs'>\
                 <script type='module' referrerpolicy='origin' src='/mod/root.mjs'></script>\
                 <script type='module' referrerpolicy='no-referrer'>\
                   import '/mod/inline-dep.mjs';\
                 </script>\
                 <script referrerpolicy='origin'>\
                   import('/mod/classic-parser-dyn.mjs');\
                 </script>\
                 <script referrerpolicy='no-referrer' src='/mod/classic-ext.js'></script>\
                 </head><body>\
                 <script>\
                   const port = location.port;\
                   const dynClassic = document.createElement('script');\
                   dynClassic.referrerPolicy = 'origin';\
                   dynClassic.textContent = \"import('/mod/classic-inline-dyn.mjs');\";\
                   document.body.append(dynClassic);\
                   const remote = document.createElement('script');\
                   remote.type = 'module';\
                   remote.referrerPolicy = 'unsafe-url';\
                   remote.src = `http://b.test:${port}/mod/cross-parent.mjs`;\
                   document.body.append(remote);\
                   const dataMod = document.createElement('script');\
                   dataMod.type = 'module';\
                   dataMod.src = `data:text/javascript,import 'http://a.test:${port}/mod/from-data-static.mjs'; import('http://a.test:${port}/mod/from-data-dyn.mjs');`;\
                   document.body.append(dataMod);\
                   const frame = document.createElement('iframe');\
                   frame.srcdoc = `<script type='module'>import 'http://a.test:${port}/mod/from-srcdoc.mjs';<\\/script>`;\
                   document.body.append(frame);\
                 </script>\
                 </body>",
            ),
        ),
    ]);

    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    let page_url = server.url_for_host("a.test", "/dir/mod-page");
    let a_origin = server.url_for_host("a.test", "/");
    let inherit_url = server.url_for_host("a.test", "/mod/inherit.mjs");
    let cross_parent_url = server.url_for_host("b.test", "/mod/cross-parent.mjs");
    let cross_peer_url = server.url_for_host("b.test", "/mod/cross-peer.mjs");
    tabs.load(0, &mut [&mut tab], &page_url);

    let expected_targets = [
        "/mod/preload-origin.mjs",
        "/mod/preload-default.mjs",
        "/mod/root.mjs",
        "/mod/inherit.mjs",
        "/mod/dyn-after-inherit.mjs",
        "/mod/cross-parent.mjs",
        "/mod/cross-peer.mjs",
        "/mod/dyn-from-remote.mjs",
        "/mod/back.mjs",
        "/mod/inline-dep.mjs",
        "/mod/from-data-static.mjs",
        "/mod/from-data-dyn.mjs",
        "/mod/from-srcdoc.mjs",
        "/mod/classic-parser-dyn.mjs",
        "/mod/classic-inline-dyn.mjs",
        "/mod/classic-ext-dyn.mjs",
    ];
    wait_for_requests(&mut tab, &mut tabs, &server, &expected_targets);

    let reqs = server.requests();
    let referer_of = |target: &str| {
        reqs.iter()
            .rfind(|r| r.target == target)
            .and_then(|r| r.header("referer"))
            .map(str::to_owned)
    };
    assert_eq!(
        referer_of("/mod/preload-origin.mjs").as_deref(),
        Some(a_origin.as_str())
    );
    assert_eq!(
        referer_of("/mod/preload-default.mjs").as_deref(),
        Some(page_url.as_str())
    );
    assert_eq!(
        referer_of("/mod/root.mjs").as_deref(),
        Some(a_origin.as_str())
    );
    assert_eq!(
        referer_of("/mod/inherit.mjs").as_deref(),
        Some(a_origin.as_str()),
        "descendant inherits parent element origin policy when parent has no header"
    );
    assert_eq!(
        referer_of("/mod/dyn-after-inherit.mjs").as_deref(),
        Some(inherit_url.as_str()),
        "parent response Referrer-Policy header overrides inherited origin policy (ignoring invalid token)"
    );
    assert_eq!(
        referer_of("/mod/cross-parent.mjs").as_deref(),
        Some(page_url.as_str()),
        "cross-origin root module with referrerpolicy=unsafe-url receives full page URL"
    );
    assert_eq!(
        referer_of("/mod/cross-peer.mjs").as_deref(),
        Some(cross_parent_url.as_str()),
        "cross-origin parent module URL is preserved as Referer under same-origin policy"
    );
    assert_eq!(
        referer_of("/mod/dyn-from-remote.mjs").as_deref(),
        Some(cross_peer_url.as_str()),
        "dynamic import() uses referencing module URL and its compiled Referrer-Policy"
    );
    assert_eq!(referer_of("/mod/inline-dep.mjs"), None);
    assert_eq!(
        referer_of("/mod/from-data-static.mjs"),
        None,
        "static import from data: module must not leak document URL"
    );
    assert_eq!(
        referer_of("/mod/from-data-dyn.mjs"),
        None,
        "dynamic import() from data: module must not leak document URL"
    );
    assert_eq!(
        referer_of("/mod/from-srcdoc.mjs").as_deref(),
        Some(page_url.as_str()),
        "inline module inside about:srcdoc walks up to parent document URL"
    );
    assert_eq!(
        referer_of("/mod/classic-parser-dyn.mjs").as_deref(),
        Some(a_origin.as_str()),
        "parser-inserted inline classic <script referrerpolicy=origin> applies policy to import()"
    );
    assert_eq!(
        referer_of("/mod/classic-inline-dyn.mjs").as_deref(),
        Some(a_origin.as_str()),
        "dynamically-inserted inline classic <script referrerpolicy=origin> applies policy to import()"
    );
    assert_eq!(
        referer_of("/mod/classic-ext-dyn.mjs"),
        None,
        "external classic <script referrerpolicy=no-referrer> applies policy to import()"
    );
}

#[test]
fn dedicated_and_shared_worker_script_import_scripts_and_module_referrer() {
    let cors_js = |body: &str| {
        ServerRoute::ok("text/javascript", body).with_header("Access-Control-Allow-Origin", "*")
    };
    let server = server(&[
        (
            "/w/classic.js",
            cors_js("importScripts(`http://b.test:${location.port}/w/imported.js`);")
                .with_header("Referrer-Policy", "unsafe-url"),
        ),
        ("/w/imported.js", cors_js("self.ok = 1;")),
        (
            "/w/mod-no-header.mjs",
            cors_js("import '/w/dw-static.mjs'; import('/w/dw-dyn.mjs');"),
        ),
        ("/w/dw-static.mjs", cors_js("export const s = 1;")),
        ("/w/dw-dyn.mjs", cors_js("export const d = 1;")),
        (
            "/w/mod-override.mjs",
            cors_js("import '/w/dw-override-static.mjs'; import('/w/dw-override-dyn.mjs');")
                .with_header("Referrer-Policy", "no-referrer"),
        ),
        ("/w/dw-override-static.mjs", cors_js("export const s = 1;")),
        ("/w/dw-override-dyn.mjs", cors_js("export const d = 1;")),
        ("/w/dw-from-data.mjs", cors_js("export const dd = 1;")),
        (
            "/w/parent-origin.js",
            cors_js("new Worker('/w/nested-mod.mjs', { type: 'module' });")
                .with_header("Referrer-Policy", "no-referrer"),
        ),
        (
            "/w/nested-mod.mjs",
            cors_js("import '/w/nested-static.mjs'; import('/w/nested-dyn.mjs');"),
        ),
        ("/w/nested-static.mjs", cors_js("export const ns = 1;")),
        ("/w/nested-dyn.mjs", cors_js("export const nd = 1;")),
        (
            "/sw/classic.js",
            cors_js("importScripts(`http://b.test:${location.port}/sw/imported.js`);")
                .with_header("Referrer-Policy", "unsafe-url"),
        ),
        ("/sw/imported.js", cors_js("self.ok = 1;")),
        (
            "/sw/mod-no-header.mjs",
            cors_js("import '/sw/static.mjs'; import('/sw/dyn.mjs');"),
        ),
        ("/sw/static.mjs", cors_js("export const s = 1;")),
        ("/sw/dyn.mjs", cors_js("export const d = 1;")),
        (
            "/sw/mod-override.mjs",
            cors_js("import '/sw/override-static.mjs';")
                .with_header("Referrer-Policy", "no-referrer"),
        ),
        ("/sw/override-static.mjs", cors_js("export const s = 1;")),
        ("/sw/from-child.js", cors_js("self.ok = 1;")),
        (
            "/dir/child-sw",
            ServerRoute::ok(
                "text/html",
                "<script>new SharedWorker('/sw/from-child.js');</script>",
            ),
        ),
        (
            "/dir/worker-page",
            ServerRoute::ok(
                "text/html",
                "<!doctype html><body>\
                 <iframe src='/dir/child-sw'></iframe>\
                 <script>\
                   const port = location.port;\
                   new Worker('/w/classic.js');\
                   new Worker('/w/mod-no-header.mjs', { type: 'module' });\
                   new Worker('/w/mod-override.mjs', { type: 'module' });\
                   new Worker('/w/parent-origin.js');\
                   new Worker(`data:text/javascript,import 'http://a.test:${port}/w/dw-from-data.mjs';`, { type: 'module' });\
                   new SharedWorker('/sw/classic.js');\
                   new SharedWorker('/sw/mod-no-header.mjs', { type: 'module' });\
                   new SharedWorker('/sw/mod-override.mjs', { type: 'module' });\
                 </script>\
                 </body>",
            )
            .with_header("Referrer-Policy", "origin"),
        ),
    ]);

    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    let page_url = server.url_for_host("a.test", "/dir/worker-page");
    let child_url = server.url_for_host("a.test", "/dir/child-sw");
    let a_origin = server.url_for_host("a.test", "/");
    let dw_classic_url = server.url_for_host("a.test", "/w/classic.js");
    let dw_mod_url = server.url_for_host("a.test", "/w/mod-no-header.mjs");
    let sw_classic_url = server.url_for_host("a.test", "/sw/classic.js");
    let sw_mod_url = server.url_for_host("a.test", "/sw/mod-no-header.mjs");
    let nested_mod_url = server.url_for_host("a.test", "/w/nested-mod.mjs");
    tabs.load(0, &mut [&mut tab], &page_url);

    let expected_targets = [
        "/w/classic.js",
        "/w/imported.js",
        "/w/mod-no-header.mjs",
        "/w/dw-static.mjs",
        "/w/dw-dyn.mjs",
        "/w/mod-override.mjs",
        "/w/dw-override-static.mjs",
        "/w/dw-override-dyn.mjs",
        "/w/dw-from-data.mjs",
        "/w/parent-origin.js",
        "/w/nested-mod.mjs",
        "/w/nested-static.mjs",
        "/w/nested-dyn.mjs",
        "/sw/classic.js",
        "/sw/imported.js",
        "/sw/mod-no-header.mjs",
        "/sw/static.mjs",
        "/sw/dyn.mjs",
        "/sw/mod-override.mjs",
        "/sw/override-static.mjs",
        "/sw/from-child.js",
    ];
    wait_for_requests(&mut tab, &mut tabs, &server, &expected_targets);

    let reqs = server.requests();
    let referer_of = |target: &str| {
        reqs.iter()
            .rfind(|r| r.target == target)
            .and_then(|r| r.header("referer"))
            .map(str::to_owned)
    };
    assert_eq!(
        referer_of("/w/classic.js").as_deref(),
        Some(a_origin.as_str())
    );
    assert_eq!(
        referer_of("/w/imported.js").as_deref(),
        Some(dw_classic_url.as_str()),
        "importScripts() sends worker script URL under worker policy"
    );
    assert_eq!(
        referer_of("/w/mod-no-header.mjs").as_deref(),
        Some(a_origin.as_str())
    );
    assert_eq!(
        referer_of("/w/dw-static.mjs").as_deref(),
        Some(a_origin.as_str()),
        "dedicated worker static import inherits owner policy when root has no header"
    );
    assert_eq!(
        referer_of("/w/dw-dyn.mjs").as_deref(),
        Some(dw_mod_url.as_str()),
        "dedicated worker dynamic import() uses worker's own default policy"
    );
    assert_eq!(referer_of("/w/dw-override-static.mjs"), None);
    assert_eq!(referer_of("/w/dw-override-dyn.mjs"), None);
    assert_eq!(referer_of("/w/dw-from-data.mjs"), None);
    assert_eq!(
        referer_of("/w/nested-mod.mjs"),
        None,
        "nested dedicated worker main script obeys parent worker's no-referrer policy"
    );
    assert_eq!(
        referer_of("/w/nested-static.mjs"),
        None,
        "nested dedicated module worker static import inherits parent worker's no-referrer policy"
    );
    assert_eq!(
        referer_of("/w/nested-dyn.mjs").as_deref(),
        Some(nested_mod_url.as_str()),
        "nested dedicated module worker dynamic import() uses its own default policy"
    );

    assert_eq!(
        referer_of("/sw/classic.js").as_deref(),
        Some(a_origin.as_str())
    );
    assert_eq!(
        referer_of("/sw/imported.js").as_deref(),
        Some(sw_classic_url.as_str())
    );
    assert_eq!(
        referer_of("/sw/mod-no-header.mjs").as_deref(),
        Some(a_origin.as_str())
    );
    assert_eq!(
        referer_of("/sw/static.mjs").as_deref(),
        Some(a_origin.as_str()),
        "shared worker static import inherits owner policy when root has no header"
    );
    assert_eq!(
        referer_of("/sw/dyn.mjs").as_deref(),
        Some(sw_mod_url.as_str()),
        "shared worker dynamic import() uses worker's own default policy"
    );
    assert_eq!(referer_of("/sw/override-static.mjs"), None);
    assert_eq!(
        referer_of("/sw/from-child.js").as_deref(),
        Some(child_url.as_str()),
        "shared worker from child iframe resolves descendant loader referrer URL"
    );
}

#[test]
fn css_stylesheet_background_image_referrer_and_policy() {
    let png = || ServerRoute::ok("image/png", "");
    let server = server(&[
        (
            "/styles/no-header.css",
            ServerRoute::ok(
                "text/css",
                ".a { background-image: url(/bg/ext-default.png); }",
            ),
        ),
        (
            "/styles/origin.css",
            ServerRoute::ok(
                "text/css",
                ".b { background-image: url(/bg/ext-origin.png); }",
            )
            .with_header("Referrer-Policy", "origin"),
        ),
        (
            "/styles/none.css",
            ServerRoute::ok(
                "text/css",
                ".c { background-image: url(/bg/ext-none.png); }",
            )
            .with_header("Referrer-Policy", "no-referrer"),
        ),
        ("/bg/ext-default.png", png()),
        ("/bg/ext-origin.png", png()),
        ("/bg/ext-none.png", png()),
        ("/bg/data-sheet.png", png()),
        ("/bg/inline-noref.png", png()),
        ("/bg/inline-origin.png", png()),
        ("/bg/attr-origin.png", png()),
        ("/bg/srcdoc.png", png()),
        (
            "/dir/css-origin",
            ServerRoute::ok(
                "text/html",
                "<!doctype html><head>\
                 <meta name='referrer' content='origin'>\
                 <style>.e { background-image: url(/bg/inline-origin.png); }</style>\
                 </head><body>\
                 <div class='e'></div><div class='g'></div>\
                 <div style='background-image: url(/bg/attr-origin.png)'></div>\
                 <script>\
                   const l = document.createElement('link');\
                   l.rel = 'stylesheet';\
                   l.href = `data:text/css,.g{background-image:url(http://a.test:${location.port}/bg/data-sheet.png)}`;\
                   document.head.append(l);\
                   const f = document.createElement('iframe');\
                   f.srcdoc = `<style>div{background-image:url(http://a.test:${location.port}/bg/srcdoc.png)}</style><div></div>`;\
                   document.body.append(f);\
                 </script>\
                 </body>",
            ),
        ),
        (
            "/dir/css-page",
            ServerRoute::ok(
                "text/html",
                "<!doctype html><head>\
                 <meta name='referrer' content='no-referrer'>\
                 <link rel='stylesheet' href='/styles/no-header.css'>\
                 <link rel='stylesheet' href='/styles/origin.css'>\
                 <link rel='stylesheet' href='/styles/none.css'>\
                 <style>.e { background-image: url(/bg/inline-noref.png); }</style>\
                 </head><body>\
                 <div class='a'></div><div class='b'></div><div class='c'></div>\
                 <div class='e'></div>\
                 <iframe src='/dir/css-origin'></iframe>\
                 </body>",
            ),
        ),
    ]);

    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    let page_url = server.url_for_host("a.test", "/dir/css-page");
    let no_header_css = server.url_for_host("a.test", "/styles/no-header.css");
    let a_origin = server.url_for_host("a.test", "/");
    tabs.load(0, &mut [&mut tab], &page_url);

    let expected_targets = [
        "/bg/ext-default.png",
        "/bg/ext-origin.png",
        "/bg/ext-none.png",
        "/bg/data-sheet.png",
        "/bg/inline-noref.png",
        "/bg/inline-origin.png",
        "/bg/attr-origin.png",
        "/bg/srcdoc.png",
    ];
    wait_for_requests(&mut tab, &mut tabs, &server, &expected_targets);

    let reqs = server.requests();
    let referer_of = |target: &str| {
        reqs.iter()
            .rfind(|r| r.target == target)
            .and_then(|r| r.header("referer"))
            .map(str::to_owned)
    };
    assert_eq!(
        referer_of("/bg/ext-default.png").as_deref(),
        Some(no_header_css.as_str()),
        "external HTTP stylesheet without Referrer-Policy does not inherit document no-referrer"
    );
    assert_eq!(
        referer_of("/bg/ext-origin.png").as_deref(),
        Some(a_origin.as_str())
    );
    assert_eq!(referer_of("/bg/ext-none.png"), None);
    assert_eq!(
        referer_of("/bg/data-sheet.png"),
        None,
        "data: stylesheet must not leak document URL"
    );
    assert_eq!(referer_of("/bg/inline-noref.png"), None);
    assert_eq!(
        referer_of("/bg/inline-origin.png").as_deref(),
        Some(a_origin.as_str())
    );
    assert_eq!(
        referer_of("/bg/attr-origin.png").as_deref(),
        Some(a_origin.as_str())
    );
    assert_eq!(
        referer_of("/bg/srcdoc.png").as_deref(),
        Some(a_origin.as_str()),
        "inline style in about:srcdoc walks past srcdoc and inherits parent origin policy"
    );
}

#[test]
fn long_hash_and_long_url_subresources_sanitize_referrer_without_killing_renderer() {
    let page = "<!doctype html><body><script>\
        (async () => {\
          location.hash = 'h'.repeat(10000);\
          await fetch('/from-hash');\
          history.pushState(null, '', '/dir/' + 'p'.repeat(5000));\
          await fetch('/from-long-fetch');\
          await new Promise((resolve) => {\
            const es = new EventSource('/from-long-sse');\
            es.onmessage = () => { es.close(); resolve(); };\
          });\
          const img = document.createElement('img');\
          img.src = '/from-long-img.png';\
          document.body.append(img);\
          const script = document.createElement('script');\
          script.src = '/from-long-script.js';\
          document.body.append(script);\
          const link = document.createElement('link');\
          link.rel = 'stylesheet';\
          link.href = '/from-long-style.css';\
          document.head.append(link);\
          await new Promise((resolve) => {\
            const w = new Worker('/from-long-worker.js');\
            w.onmessage = () => resolve();\
          });\
          document.title = 'LONG_REF_OK';\
        })();\
      </script></body>";
    let server = server(&[
        ("/dir/start", ServerRoute::ok("text/html", page)),
        ("/from-hash", ServerRoute::ok("text/plain", "ok")),
        ("/from-long-fetch", ServerRoute::ok("text/plain", "ok")),
        (
            "/from-long-sse",
            ServerRoute::ok("text/event-stream", "data: ok\n\n"),
        ),
        ("/from-long-img.png", ServerRoute::ok("image/png", "")),
        (
            "/from-long-script.js",
            ServerRoute::ok("text/javascript", ""),
        ),
        ("/from-long-style.css", ServerRoute::ok("text/css", "")),
        (
            "/from-long-worker.js",
            ServerRoute::ok(
                "text/javascript",
                "importScripts('/from-long-import.js'); postMessage('done');",
            ),
        ),
        (
            "/from-long-import.js",
            ServerRoute::ok("text/javascript", ""),
        ),
    ]);

    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    let start_url = server.url_for_host("a.test", "/dir/start");
    let a_origin = server.url_for_host("a.test", "/");
    let worker_url = server.url_for_host("a.test", "/from-long-worker.js");
    tabs.load(0, &mut [&mut tab], &start_url);

    let expected_targets = [
        "/from-hash",
        "/from-long-fetch",
        "/from-long-sse",
        "/from-long-img.png",
        "/from-long-script.js",
        "/from-long-style.css",
        "/from-long-worker.js",
        "/from-long-import.js",
    ];
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        if tabs[0].title() != "LONG_REF_OK" {
            return false;
        }
        let reqs = server.requests();
        expected_targets
            .iter()
            .all(|target| reqs.iter().any(|r| r.target == *target))
    });
    assert!(
        !tab.is_crashed(),
        "conforming long-URL page must stay alive"
    );

    let reqs = server.requests();
    let referer_of = |target: &str| {
        reqs.iter()
            .rfind(|r| r.target == target)
            .and_then(|r| r.header("referer"))
            .map(str::to_owned)
    };
    // Stripping the 10 KiB fragment leaves the path under 4096 bytes.
    assert_eq!(
        referer_of("/from-hash").as_deref(),
        Some(start_url.as_str()),
        "long fragment is stripped before enforcing the 4096-byte referrer cap"
    );
    // Past 4096 bytes after pushState, all subresources downgrade to `origin + "/"`.
    for target in [
        "/from-long-fetch",
        "/from-long-sse",
        "/from-long-img.png",
        "/from-long-script.js",
        "/from-long-style.css",
        "/from-long-worker.js",
    ] {
        assert_eq!(
            referer_of(target).as_deref(),
            Some(a_origin.as_str()),
            "{target} must downgrade >4096-byte referrer to origin"
        );
    }
    assert_eq!(
        referer_of("/from-long-import.js").as_deref(),
        Some(worker_url.as_str())
    );
}
