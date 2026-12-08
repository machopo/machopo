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
            opener.window_ignored(&params);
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
