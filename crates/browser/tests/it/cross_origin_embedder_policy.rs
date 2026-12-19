//! `Cross-Origin-Embedder-Policy` as the browser keeps it, in each
//! document's policy container: a document's own from its response (on
//! `localhost` and `127.0.0.1`, secure contexts), or inherited by one of a
//! local scheme (an `about:srcdoc` from its parent, an `about:blank` and a
//! `data:` URL from their initiator, a blob URL from its maker, a child
//! frame's initial `about:blank` from its parent).

use net::cross_origin_opener_policy::CrossOriginOpenerPolicy;
use net::test_server::Route as ServerRoute;
use protocol::network::CrossOriginEmbedderPolicy;

use crate::cross_origin_opener_policy::{Tabs, committed, pump_till_refused, pump_until};
use crate::navigation::server;
use protocol::network::BlockedByResponseReason;

/// The URL its document committed (none for an initial `about:blank`,
/// which the browser commits none of) and the embedder policy of the
/// `index`th child frame of `tab`'s main frame.
fn child(
    tab: &browser::WebContents,
    index: usize,
) -> Option<(Option<String>, CrossOriginEmbedderPolicy)> {
    let tree = tab.frame_tree();
    let child = *tree.children(tree.root()).get(index)?;
    Some((
        tree.url(child).map(str::to_owned),
        tree.policy_container(child).embedder_policy,
    ))
}

/// Whether a child frame's URL as committed (none for an initial
/// `about:blank`) is the one a test waits for.
type Committed<'a> = &'a dyn Fn(Option<&str>) -> bool;

#[test]
fn documents_have_their_embedder_policy_and_inherit_it() {
    let page = "<iframe src=/credentialless></iframe>\
        <iframe srcdoc='<p>srcdoc</p>'></iframe>\
        <iframe></iframe>\
        <iframe src='data:text/html,<p>data</p>'></iframe>\
        <script>\
          const blob = document.createElement('iframe');\
          blob.src = URL.createObjectURL(new Blob(['<p>blob</p>'], {type: 'text/html'}));\
          document.body.append(blob);\
          const blank = document.createElement('iframe');\
          blank.src = '/credentialless?blank';\
          blank.onload = () => {\
            if (!blank.dataset.went) {\
              blank.dataset.went = '1';\
              blank.contentWindow.location = 'about:blank';\
            }\
          };\
          document.body.append(blank);\
          const js = document.createElement('iframe');\
          document.body.append(js);\
          js.src = \"javascript:'<p>javascript</p>'\";\
        </script>";
    let server = server(&[
        (
            "/",
            ServerRoute::ok("text/html", page)
                .with_header("Cross-Origin-Embedder-Policy", "require-corp")
                .with_header("Cross-Origin-Opener-Policy", "same-origin"),
        ),
        (
            "/credentialless",
            ServerRoute::ok("text/html", "<p>own</p>")
                .with_header("Cross-Origin-Embedder-Policy", "credentialless"),
        ),
    ]);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab(0);
    let url = server.url("/");
    tabs.load(0, &mut [&mut tab], &url);
    let tree = tab.frame_tree();
    assert_eq!(
        tree.policy_container(tree.root()).embedder_policy,
        CrossOriginEmbedderPolicy::RequireCorp,
        "the page's own"
    );
    let own = server.url("/credentialless");
    // In the order the page adds them, each its URL as committed (the
    // initial `about:blank` none) and its embedder policy.
    let expected: [(Committed<'_>, CrossOriginEmbedderPolicy); 7] = [
        (
            &|url| url == Some(own.as_str()),
            CrossOriginEmbedderPolicy::Credentialless,
        ),
        (
            &|url| url == Some("about:srcdoc"),
            CrossOriginEmbedderPolicy::RequireCorp,
        ),
        (&|url| url.is_none(), CrossOriginEmbedderPolicy::RequireCorp),
        (
            &|url| url.is_some_and(|url| url.starts_with("data:")),
            CrossOriginEmbedderPolicy::RequireCorp,
        ),
        (
            &|url| url.is_some_and(|url| url.starts_with("blob:")),
            CrossOriginEmbedderPolicy::RequireCorp,
        ),
        (
            &|url| url == Some("about:blank"),
            CrossOriginEmbedderPolicy::RequireCorp,
        ),
        (
            &|url| url.is_some_and(|url| url.starts_with("javascript:")),
            CrossOriginEmbedderPolicy::RequireCorp,
        ),
    ];
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        expected.iter().enumerate().all(|(index, (committed, _))| {
            child(tabs[0], index).is_some_and(|(url, _)| committed(url.as_deref()))
        })
    });
    for (index, (_, policy)) in expected.iter().enumerate() {
        assert_eq!(
            child(&tab, index).map(|(_, policy)| policy),
            Some(*policy),
            "child {index}"
        );
    }
    // Each of the page's origin has the page's opener policy (`same-origin`
    // with its embedder policy), whatever it inherits (Chromium's "Set
    // embedded documents' cross-origin-opener-policy from their top level":
    // what an `about:blank` it navigates a window to inherits); the `data:`
    // one, of an opaque origin, none.
    let tree = tab.frame_tree();
    assert_eq!(
        tree.opener_policy(tree.root()),
        CrossOriginOpenerPolicy::SameOriginPlusCoep
    );
    let children = tree.children(tree.root());
    assert_eq!(children.len(), expected.len());
    for (index, &child) in children.iter().enumerate() {
        let expected = if index == 3 {
            CrossOriginOpenerPolicy::UnsafeNone
        } else {
            CrossOriginOpenerPolicy::SameOriginPlusCoep
        };
        assert_eq!(tree.opener_policy(child), expected, "child {index}");
    }
    assert_eq!(committed(&tab), Some(url.as_str()));
    tab.shutdown(&mut tabs.hosts);
}

/// A traversal back to a document of a local scheme has the policy
/// container its history item kept, not that of the page that went back
/// (nor an empty one): its initiator then is long gone.
#[test]
fn a_traversal_has_its_history_items_policy_container() {
    let page = "<iframe id=f src='data:text/html,<p>data</p>'></iframe>\
        <script>\
          f.onload = () => {\
            if (!f.dataset.went) {\
              f.dataset.went = '1';\
              f.src = '/credentialless';\
            }\
          };\
        </script>";
    let server = server(&[
        (
            "/",
            ServerRoute::ok("text/html", page)
                .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
        ),
        (
            "/credentialless",
            ServerRoute::ok(
                "text/html",
                "<script>onload = () => setTimeout(() => history.back());</script>",
            )
            .with_header("Cross-Origin-Embedder-Policy", "credentialless"),
        ),
    ]);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab(0);
    tabs.load(0, &mut [&mut tab], &server.url("/"));
    let own = server.url("/credentialless");
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        child(tabs[0], 0).is_some_and(|(url, _)| url.as_deref() == Some(own.as_str()))
    });
    assert_eq!(
        child(&tab, 0).map(|(_, policy)| policy),
        Some(CrossOriginEmbedderPolicy::Credentialless)
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        child(tabs[0], 0).is_some_and(|(url, _)| url.is_some_and(|url| url.starts_with("data:")))
    });
    assert_eq!(
        child(&tab, 0).map(|(_, policy)| policy),
        Some(CrossOriginEmbedderPolicy::RequireCorp),
        "the data: URL's again"
    );
    tab.shutdown(&mut tabs.hosts);
}

/// A popup's initial `about:blank` has its opener's embedder policy (its
/// creator's policy container).
#[test]
fn a_popups_initial_document_has_its_openers_embedder_policy() {
    let server = server(&[(
        "/",
        ServerRoute::ok("text/html", "<p>opener</p>")
            .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
    )]);
    let mut tabs = Tabs::new();
    let mut opener = tabs.tab(0);
    tabs.load(0, &mut [&mut opener], &server.url("/"));
    let frame = opener.frame_tree().root_local_token();
    let popup = tabs.popup(&mut opener, frame, 1, "popup");
    let tree = popup.frame_tree();
    assert_eq!(
        tree.policy_container(tree.root()).embedder_policy,
        CrossOriginEmbedderPolicy::RequireCorp
    );
}

/// A document's `no-cors` loads of another origin go by its embedder
/// policy, as its loader has it: `require-corp`'s only with that origin's
/// say (`Cross-Origin-Resource-Policy`), `credentialless`'s and
/// `unsafe-none`'s without; an `about:srcdoc` child's by its parent's,
/// which it inherits.
#[test]
fn a_documents_loads_go_by_its_embedder_policy() {
    let other = server(&[
        ("/plain", net::test_server::Route::ok("text/plain", "plain")),
        (
            "/corp",
            net::test_server::Route::ok("text/plain", "corp")
                .with_header("Cross-Origin-Resource-Policy", "cross-origin"),
        ),
    ]);
    let plain = other.url("/plain").replace("127.0.0.1", "localhost");
    let corp = other.url("/corp").replace("127.0.0.1", "localhost");
    let page = format!(
        r#"<!DOCTYPE html><iframe id=s srcdoc='<p>srcdoc</p>'></iframe><script>
const load = (w, url) => w.fetch(url, {{mode: 'no-cors'}}).then(() => 'loaded', () => 'blocked');
onload = async () => {{
  const srcdoc = s.contentWindow;
  document.title = JSON.stringify([
    await load(window, '{plain}'),
    await load(window, '{corp}'),
    await load(srcdoc, '{plain}'),
  ]);
}};
</script>"#
    );
    let with = |policy: Option<&str>| {
        let route = net::test_server::Route::ok("text/html", page.clone());
        match policy {
            Some(policy) => route.with_header("Cross-Origin-Embedder-Policy", policy),
            None => route,
        }
    };
    let server = server(&[
        ("/require-corp", with(Some("require-corp"))),
        ("/credentialless", with(Some("credentialless"))),
        ("/none", with(None)),
    ]);
    for (path, expected) in [
        ("/require-corp", r#"["blocked","loaded","blocked"]"#),
        ("/credentialless", r#"["loaded","loaded","loaded"]"#),
        ("/none", r#"["loaded","loaded","loaded"]"#),
    ] {
        let (mut web_contents, host_rx) = crate::navigation::tab_in(crate::dom_storage::partition(
            &browser::Profile::in_memory(),
        ));
        web_contents.navigate(server.url(path));
        assert_eq!(
            crate::dom_storage::titles_until(&mut web_contents, &host_rx, |title| title
                .starts_with('[')),
            expected,
            "{path}"
        );
        web_contents.shutdown();
    }
}

/// Only a secure context has an embedder policy, by its top-level
/// document's URL: under a top-level document of `http://a.test` (not
/// potentially trustworthy), neither that document's header nor that of
/// a child frame of `localhost` (which is) holds, and their loads of
/// another origin go without that origin's say.
#[test]
fn an_insecure_top_level_documents_frames_have_no_embedder_policy() {
    let other = server(&[("/plain", net::test_server::Route::ok("text/plain", "plain"))]);
    let load = format!(
        "fetch('{}', {{mode: 'no-cors'}}).then(() => 'loaded', () => 'blocked')",
        other.url("/plain")
    );
    let children = server(&[(
        "/child",
        net::test_server::Route::ok(
            "text/html",
            format!("<script>{load}.then((r) => parent.postMessage(r, '*'));</script>"),
        )
        .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
    )]);
    let child = children.url("/child").replace("127.0.0.1", "localhost");
    let page = format!(
        "<script>\
           const told = [];\
           const tell = (what) => {{\
             told.push(what);\
             if (told.length == 2) document.title = JSON.stringify(told.sort());\
           }};\
           onmessage = (e) => tell('child ' + e.data);\
           {load}.then((r) => tell('top ' + r));\
         </script><iframe src='{child}'></iframe>"
    );
    let tops = server(&[(
        "/top",
        net::test_server::Route::ok("text/html", page)
            .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
    )]);
    let partition = browser::StoragePartition::new(
        &browser::Profile::in_memory(),
        net::NetworkContextParams {
            user_agent: browser::user_agent(),
            host_resolver_rules: net::HostMappingRules::parse("MAP *.test 127.0.0.1").unwrap(),
            ..Default::default()
        },
    )
    .unwrap();
    let (mut web_contents, host_rx) = crate::navigation::tab_in(partition);
    web_contents.navigate(tops.url("/top").replace("127.0.0.1", "a.test"));
    assert_eq!(
        crate::dom_storage::titles_until(&mut web_contents, &host_rx, |title| title
            .starts_with('[')),
        r#"["child loaded","top loaded"]"#
    );
    web_contents.shutdown();
}

/// A child frame's response a page of an embedder policy refuses, with its
/// reason, as the page adds an iframe of `src`: its error page commits in
/// its place.
fn refused_child(
    policy: &str,
    src: &str,
    routes: &[(&str, ServerRoute)],
) -> Option<BlockedByResponseReason> {
    let page = format!("<iframe src='{src}'></iframe>");
    let mut all = vec![(
        "/",
        ServerRoute::ok("text/html", page).with_header("Cross-Origin-Embedder-Policy", policy),
    )];
    all.extend(routes.iter().cloned());
    let server = server(&all);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab(0);
    tab.navigate(&mut tabs.hosts, server.url("/"));
    let (_, error) = pump_till_refused(&mut [&mut tab], &mut tabs.hosts, &tabs.events);
    tab.shutdown(&mut tabs.hosts);
    error.blocked_by_response
}

/// A child frame of a page of `policy` whose response is at `src`
/// commits (none refused): its URL, as the browser has it.
fn committed_child(policy: &str, src: &str, routes: &[(&str, ServerRoute)]) -> String {
    let page = format!("<iframe src='{src}'></iframe>");
    let mut all = vec![(
        "/",
        ServerRoute::ok("text/html", page).with_header("Cross-Origin-Embedder-Policy", policy),
    )];
    all.extend(routes.iter().cloned());
    let server = server(&all);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab(0);
    tab.navigate(&mut tabs.hosts, server.url("/"));
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        child(tabs[0], 0).is_some_and(|(url, _)| url.is_some())
    });
    let url = child(&tab, 0).and_then(|(url, _)| url).expect("committed");
    tab.shutdown(&mut tabs.hosts);
    url
}

/// What a page of an embedder policy refuses of its child frames, with
/// their reasons, and what it lets commit: a child of another origin
/// without a `Cross-Origin-Resource-Policy` that allows it
/// (`credentialless`'s too: a navigation has credentials), even at a step
/// of its redirects; a child without an embedder policy, of its origin or
/// with the header; a page of none refuses nothing.
#[test]
fn a_pages_embedder_policy_refuses_its_child_frames() {
    let html = |body: &str| ServerRoute::ok("text/html", body.to_owned());
    let other = server(&[
        ("/plain", html("<p>plain</p>")),
        (
            "/corp",
            html("<p>corp</p>")
                .with_header("Cross-Origin-Resource-Policy", "cross-origin")
                .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
        ),
        (
            "/corp-only",
            html("<p>corp only</p>").with_header("Cross-Origin-Resource-Policy", "cross-origin"),
        ),
        ("/bounce", ServerRoute::redirect(302, "/corp")),
    ]);
    let o = |path: &str| other.url(path).replace("127.0.0.1", "localhost");
    let defaulted =
        Some(BlockedByResponseReason::CorpNotSameOriginAfterDefaultedToSameOriginByCoep);
    let needs_coep = Some(BlockedByResponseReason::CoepFrameResourceNeedsCoepHeader);
    assert_eq!(refused_child("require-corp", &o("/plain"), &[]), defaulted);
    assert_eq!(
        refused_child("credentialless", &o("/plain"), &[]),
        defaulted
    );
    assert_eq!(
        refused_child("require-corp", &o("/bounce"), &[]),
        defaulted,
        "the redirect's step, though its end would do"
    );
    assert_eq!(
        refused_child("require-corp", &o("/corp-only"), &[]),
        needs_coep
    );
    assert_eq!(
        refused_child("require-corp", "/same", &[("/same", html("<p>same</p>"))]),
        needs_coep
    );
    assert_eq!(
        committed_child("require-corp", &o("/corp"), &[]),
        o("/corp")
    );
    assert!(
        committed_child(
            "require-corp",
            "/same",
            &[(
                "/same",
                html("<p>same</p>").with_header("Cross-Origin-Embedder-Policy", "credentialless")
            )]
        )
        .ends_with("/same"),
        "of its origin, no CORP needed"
    );
    assert_eq!(
        committed_child("unsafe-none", &o("/plain"), &[]),
        o("/plain")
    );
}

/// A child frame's blob URL document has its maker's embedder policy: of a
/// maker without one (a page of another tab, of the same origin and
/// profile), a page of `require-corp` refuses it.
#[test]
fn a_blob_of_a_maker_without_an_embedder_policy_is_refused() {
    let server = server(&[
        (
            "/maker",
            ServerRoute::ok(
                "text/html",
                "<script>document.title = URL.createObjectURL(\
                   new Blob(['<p>blob</p>'], {type: 'text/html'}));</script>",
            ),
        ),
        (
            "/framer",
            ServerRoute::ok(
                "text/html",
                "<body><script>const f = document.createElement('iframe');\
                   f.src = decodeURIComponent(location.hash.slice(1));\
                   document.body.append(f);</script>",
            )
            .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
        ),
    ]);
    let partition = crate::navigation::in_memory();
    let mut tabs = Tabs::new();
    let mut maker = tabs.tab_in(0, partition.clone());
    let mut framer = tabs.tab_in(1, partition);
    tabs.load(0, &mut [&mut maker, &mut framer], &server.url("/maker"));
    pump_until(
        &mut [&mut maker, &mut framer],
        &mut tabs.hosts,
        &tabs.events,
        &|tabs| tabs[0].title().starts_with("blob:"),
    );
    let blob = maker.title().to_owned();
    let framed = format!("{}#{}", server.url("/framer"), url_escape(&blob));
    framer.navigate(&mut tabs.hosts, framed);
    let (_, error) = pump_till_refused(
        &mut [&mut maker, &mut framer],
        &mut tabs.hosts,
        &tabs.events,
    );
    assert_eq!(
        error.blocked_by_response,
        Some(BlockedByResponseReason::CoepFrameResourceNeedsCoepHeader)
    );
    maker.shutdown(&mut tabs.hosts);
    framer.shutdown(&mut tabs.hosts);
}

/// `text` for a URL's fragment (`:` and `/` escaped too).
fn url_escape(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// A dedicated worker has its own embedder policy, from its script's
/// response (for a blob URL's script, what made the URL's: a page's of
/// none with a worker of the URL its `require-corp` child frame made, the
/// child's), and its loads go by it: a page of `require-corp` gets an
/// `error` for a worker without one; a worker of `require-corp`'s loads of
/// another origin need that origin's say, whatever its page's policy.
#[test]
fn a_worker_has_its_own_embedder_policy() {
    let other = server(&[("/plain", net::test_server::Route::ok("text/plain", "plain"))]);
    let plain = other.url("/plain").replace("127.0.0.1", "localhost");
    let load = format!(
        "fetch('{plain}', {{mode: 'no-cors'}}).then(() => postMessage('loaded'), () => postMessage('blocked'))"
    );
    let worker_js = |policy: Option<&str>| {
        let route = net::test_server::Route::ok("text/javascript", load.clone());
        match policy {
            Some(policy) => route.with_header("Cross-Origin-Embedder-Policy", policy),
            None => route,
        }
    };
    let page = |make: &str| {
        format!(
            "<script>const w = {make};\
               w.onmessage = (e) => document.title = 'worker ' + e.data;\
               w.onerror = () => document.title = 'worker error';</script>"
        )
    };
    let html = |body: String, policy: Option<&str>| {
        let route = net::test_server::Route::ok("text/html", body);
        match policy {
            Some(policy) => route.with_header("Cross-Origin-Embedder-Policy", policy),
            None => route,
        }
    };
    let blob = format!(
        "new Worker(URL.createObjectURL(new Blob([\"{load}\"], {{type: 'text/javascript'}})))"
    );
    let server = server(&[
        ("/none.js", worker_js(None)),
        ("/require-corp.js", worker_js(Some("require-corp"))),
        (
            "/refused",
            html(page("new Worker('/none.js')"), Some("require-corp")),
        ),
        ("/own", html(page("new Worker('/require-corp.js')"), None)),
        ("/blob", html(page(&blob), Some("require-corp"))),
        ("/open", html(page("new Worker('/none.js')"), None)),
        (
            "/maker",
            html(
                format!(
                    "<script>parent.postMessage(URL.createObjectURL(\
                     new Blob([\"{load}\"], {{type: 'text/javascript'}})), '*')</script>"
                ),
                Some("require-corp"),
            ),
        ),
        (
            "/made-elsewhere",
            html(
                format!(
                    "<iframe src=/maker></iframe><script>onmessage = (e) => {{ {} }};</script>",
                    page("new Worker(e.data)")
                        .trim_start_matches("<script>")
                        .trim_end_matches("</script>")
                ),
                None,
            ),
        ),
    ]);
    for (path, expected) in [
        ("/refused", "worker error"),
        ("/own", "worker blocked"),
        ("/blob", "worker blocked"),
        ("/open", "worker loaded"),
        ("/made-elsewhere", "worker blocked"),
    ] {
        let (mut web_contents, host_rx) = crate::navigation::tab_in(crate::dom_storage::partition(
            &browser::Profile::in_memory(),
        ));
        web_contents.navigate(server.url(path));
        assert_eq!(
            crate::dom_storage::titles_until(&mut web_contents, &host_rx, |title| title
                .starts_with("worker")),
            expected,
            "{path}"
        );
        web_contents.shutdown();
    }
}

/// End-to-end COEP reporting across subresource CORP (including fragment
/// stripping, redirect initial-URL preservation, and explicit CORP suppression),
/// child frame navigation (including `frame-ancestors` vs `X-Frame-Options`
/// ordering), and dedicated worker initialization to both `ReportingObserver`
/// and `Reporting-Endpoints`.
#[test]
fn coep_subresource_navigation_and_worker_reports_deliver_to_endpoints_and_observers() {
    let other = server(&[
        ("/plain.txt", ServerRoute::ok("text/plain", "hi")),
        (
            "/explicit-corp.txt",
            ServerRoute::ok("text/plain", "hi")
                .with_header("Cross-Origin-Resource-Policy", "same-origin"),
        ),
        (
            "/child-no-coep",
            ServerRoute::ok("text/html", "<p>child</p>")
                .with_header("Cross-Origin-Resource-Policy", "cross-origin"),
        ),
        (
            "/child-csp-fa",
            ServerRoute::ok("text/html", "<p>fa</p>")
                .with_header("Cross-Origin-Resource-Policy", "cross-origin")
                .with_header("Content-Security-Policy", "frame-ancestors 'none'"),
        ),
        (
            "/child-xfo",
            ServerRoute::ok("text/html", "<p>xfo</p>")
                .with_header("Cross-Origin-Resource-Policy", "cross-origin")
                .with_header("X-Frame-Options", "DENY"),
        ),
    ]);
    let other_plain = other.url("/plain.txt").replace("127.0.0.1", "localhost");
    let other_explicit = other
        .url("/explicit-corp.txt")
        .replace("127.0.0.1", "localhost");
    let other_child_no_coep = other
        .url("/child-no-coep")
        .replace("127.0.0.1", "localhost");
    let other_child_csp_fa = other.url("/child-csp-fa").replace("127.0.0.1", "localhost");
    let other_child_xfo = other.url("/child-xfo").replace("127.0.0.1", "localhost");

    let page_html = format!(
        r#"<!doctype html><script>
const seen = [];
const obs = new ReportingObserver(rs => {{
  for (const r of rs) seen.push(r.toJSON());
  if (seen.length >= 10) document.title = JSON.stringify(seen);
}});
obs.observe();
(async () => {{
  await fetch('{other_plain}#secret', {{mode: 'no-cors', cache: 'no-store'}}).catch(() => {{}});
  await fetch('{other_explicit}', {{mode: 'no-cors', cache: 'no-store'}}).catch(() => {{}});
  await fetch('/redir-to-other', {{mode: 'no-cors', cache: 'no-store'}}).catch(() => {{}});
  for (const src of ['{other_child_no_coep}', '{other_child_csp_fa}', '{other_child_xfo}']) {{
    const f = document.createElement('iframe');
    f.src = src;
    document.body.appendChild(f);
  }}
  const w = new Worker('/worker-no-coep.js');
  w.onerror = () => {{}};
}})();
</script>"#
    );

    let main_server = server(&[
        (
            "/page",
            ServerRoute::ok("text/html", page_html)
                .with_header(
                    "Cross-Origin-Embedder-Policy",
                    r#"require-corp; report-to="enforce-ep""#,
                )
                .with_header(
                    "Cross-Origin-Embedder-Policy-Report-Only",
                    r#"require-corp; report-to="ro-ep""#,
                )
                .with_header(
                    "Reporting-Endpoints",
                    r#"enforce-ep="/report-enforce", ro-ep="/report-ro""#,
                ),
        ),
        ("/redir-to-other", ServerRoute::redirect(302, &other_plain)),
        (
            "/worker-no-coep.js",
            ServerRoute::ok("text/javascript", "postMessage('ok');"),
        ),
        ("/report-enforce", ServerRoute::ok("text/plain", "ok")),
        ("/report-ro", ServerRoute::ok("text/plain", "ok")),
    ]);

    let (mut web_contents, host_rx) =
        crate::navigation::tab_in(crate::dom_storage::partition(&browser::Profile::in_memory()));
    let page_url = main_server.url("/page");
    let redir_url = main_server.url("/redir-to-other");
    let worker_url = main_server.url("/worker-no-coep.js");
    web_contents.navigate(page_url.clone());

    let title =
        crate::dom_storage::titles_until(&mut web_contents, &host_rx, |t| t.starts_with('['));
    let observed: Vec<serde_json::Value> = serde_json::from_str(&title).expect("valid JSON");
    assert_eq!(observed.len(), 10, "observed reports: {observed:?}");

    // Helper checking (body.type, body.blockedURL, body.destination, body.disposition).
    let has_obs = |kind: &str, blocked: &str, dest: Option<&str>, disp: &str| {
        observed.iter().any(|r| {
            r["type"] == "coep"
                && r["url"] == page_url
                && r["body"]["type"] == kind
                && r["body"]["blockedURL"] == blocked
                && r["body"].get("destination").and_then(|v| v.as_str()) == dest
                && r["body"]["disposition"] == disp
        })
    };
    // Fragment stripped on subresource CORP, reporting ordered before enforce.
    assert!(has_obs("corp", &other_plain, Some(""), "reporting"));
    assert!(has_obs("corp", &other_plain, Some(""), "enforce"));
    // Redirect preserves initial URL (never leaks cross-origin target).
    assert!(has_obs("corp", &redir_url, Some(""), "reporting"));
    assert!(has_obs("corp", &redir_url, Some(""), "enforce"));
    // Explicit CORP: same-origin emitted no report.
    assert!(
        !observed
            .iter()
            .any(|r| r["body"]["blockedURL"] == other_explicit)
    );
    // Child navigation COEP mismatch (destination omitted!).
    assert!(has_obs(
        "navigation",
        &other_child_no_coep,
        None,
        "reporting"
    ));
    assert!(has_obs("navigation", &other_child_no_coep, None, "enforce"));
    // CSP frame-ancestors blocked BEFORE COEP mismatch -> zero reports for child-csp-fa.
    assert!(
        !observed
            .iter()
            .any(|r| r["body"]["blockedURL"] == other_child_csp_fa)
    );
    // COEP mismatch ran BEFORE X-Frame-Options -> reports emitted for child-xfo.
    assert!(has_obs("navigation", &other_child_xfo, None, "reporting"));
    assert!(has_obs("navigation", &other_child_xfo, None, "enforce"));
    // Dedicated worker initialization mismatch.
    assert!(has_obs(
        "worker initialization",
        &worker_url,
        None,
        "reporting"
    ));
    assert!(has_obs(
        "worker initialization",
        &worker_url,
        None,
        "enforce"
    ));

    // Wait for batched Reporting-Endpoints deliveries to both endpoints.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let collect_reports = |path: &str| -> Vec<serde_json::Value> {
        main_server
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.target == path)
            .flat_map(|r| {
                serde_json::from_slice::<Vec<serde_json::Value>>(&r.body).unwrap_or_default()
            })
            .collect()
    };
    let (enforce_net, ro_net) = loop {
        let e = collect_reports("/report-enforce");
        let r = collect_reports("/report-ro");
        if e.len() >= 5 && r.len() >= 5 {
            break (e, r);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for COEP network reports: enforce={e:?}, ro={r:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    };
    assert!(
        enforce_net.iter().any(|r| r["type"] == "coep"
            && r["body"]["type"] == "worker initialization"
            && r["body"]["disposition"] == "enforce"),
        "{enforce_net:?}"
    );
    assert!(
        ro_net.iter().any(|r| r["type"] == "coep"
            && r["body"]["type"] == "navigation"
            && r["body"]["disposition"] == "reporting"),
        "{ro_net:?}"
    );

    web_contents.shutdown();
}
