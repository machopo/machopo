//! A document's Content Security Policies in the browser's policy
//! container, end to end: what a response's headers give it, what the
//! documents of local schemes inherit, what the browser does with more
//! than a document carries, and what a document's `<meta>`s add: enforced
//! in its renderer (an image refused is never asked for, a redirect
//! refused never followed) and told to the browser as their texts.

use browser::{HostMappingRules, NetworkContextParams, Profile, StoragePartition};
use net::test_server::Route as ServerRoute;
use site::csp::{Delivery, Directive, Disposition, MAX_POLICIES, MAX_POLICY_TEXT_BYTES};

use crate::cross_origin_opener_policy::{Tabs, pump_till_refused, pump_until};
use crate::navigation::server;

const CSP: &str = "Content-Security-Policy";
const REPORT_ONLY: &str = "Content-Security-Policy-Report-Only";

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

/// A policy as the tests compare it: its text, whether it is enforced, and
/// the host and port `'self'` is.
type Seen = (String, bool, String, Option<u16>);

fn seen(tab: &browser::WebContents, frame: browser::FrameTreeNodeId) -> Vec<Seen> {
    tab.frame_tree()
        .policy_container(frame)
        .content_security_policies
        .iter()
        .map(|policy| {
            assert_eq!(policy.delivery(), Delivery::Header);
            assert!(policy.errors().is_empty(), "the renderer's to tell");
            (
                policy.text().to_owned(),
                policy.disposition() == Disposition::Enforce,
                policy.self_source().host().to_owned(),
                policy.self_source().port(),
            )
        })
        .collect()
}

fn child(tab: &browser::WebContents, index: usize) -> Option<browser::FrameTreeNodeId> {
    let tree = tab.frame_tree();
    tree.children(tree.root()).get(index).copied()
}

type Committed<'a> = &'a dyn Fn(Option<&str>) -> bool;

/// A document has its response's policies, the enforced ones first, each
/// with the `'self'` of the response; the documents of local schemes have
/// the ones of the document they come from, whose `'self'` they keep.
#[test]
fn a_document_has_its_responses_policies_and_local_schemes_inherit_them() {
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
            ServerRoute::ok("text/html", page)
                .with_header(REPORT_ONLY, "font-src 'none'")
                .with_header(CSP, "img-src 'self' data:, media-src 'self'; nonsense"),
        ),
        (
            "/own",
            ServerRoute::ok("text/html", "<p>own</p>").with_header(CSP, "img-src 'none'"),
        ),
        ("/none", ServerRoute::ok("text/html", "<p>none</p>")),
    ]);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    let url = server.url_for_host("a.test", "/");
    let port = url::Url::parse(&url).unwrap().port();
    assert!(port.is_some());
    tabs.load(0, &mut [&mut tab], &url);

    let host = "a.test".to_owned();
    let tops: Vec<Seen> = vec![
        ("img-src 'self' data:".to_owned(), true, host.clone(), port),
        (
            "media-src 'self'; nonsense".to_owned(),
            true,
            host.clone(),
            port,
        ),
        ("font-src 'none'".to_owned(), false, host.clone(), port),
    ];
    let root = tab.frame_tree().root();
    assert_eq!(seen(&tab, root), tops);
    let policies = tab.frame_tree().policy_container(root);
    let policies = &policies.content_security_policies;
    assert_eq!(policies[0].value(Directive::ImgSrc), Some("'self' data:"));
    assert_eq!(policies[1].value(Directive::MediaSrc), Some("'self'"));

    let own = server.url_for_host("a.test", "/own");
    let owns: Vec<Seen> = vec![("img-src 'none'".to_owned(), true, host, port)];
    let expected: [(Committed<'_>, &[Seen]); 7] = [
        (&|u| u == Some(own.as_str()), &owns),
        (&|u| u == Some("about:srcdoc"), &tops),
        (&|u| u.is_none(), &tops),
        (&|u| u.is_some_and(|u| u.starts_with("data:")), &tops),
        (&|u| u.is_some_and(|u| u.starts_with("blob:")), &tops),
        (&|u| u == Some("about:blank"), &tops),
        (&|u| u.is_some_and(|u| u.starts_with("javascript:")), &tops),
    ];
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        expected.iter().enumerate().all(|(index, (ready, _))| {
            child(tabs[0], index).is_some_and(|frame| ready(tabs[0].frame_tree().url(frame)))
        })
    });
    for (index, (_, policies)) in expected.iter().enumerate() {
        let frame = child(&tab, index).expect("a child");
        assert_eq!(&seen(&tab, frame), policies, "child frame {index}");
    }

    // A document of a response without the header has none, whatever the
    // one before it had.
    let none = server.url_for_host("a.test", "/none");
    tabs.load(0, &mut [&mut tab], &none);
    let root = tab.frame_tree().root();
    assert_eq!(tab.frame_tree().url(root), Some(none.as_str()));
    assert_eq!(seen(&tab, root), []);
}

/// A policy of `length` bytes of text.
fn policy_of_length(length: usize) -> String {
    let text = format!("img-src {}", "a".repeat(length - "img-src ".len()));
    assert_eq!(text.len(), length);
    text
}

/// A response with an enforced policy longer than a document carries, or
/// with more enforced policies than one carries, is refused: its error
/// page commits (of an opaque origin). At the limits it commits. A
/// report-only policy past them is left out, and the rest kept.
#[test]
fn a_response_with_more_than_a_document_carries_is_refused() {
    let longest = policy_of_length(MAX_POLICY_TEXT_BYTES);
    let too_long = policy_of_length(MAX_POLICY_TEXT_BYTES + 1);
    let many = |count: usize| vec!["img-src 'self'"; count].join(", ");
    let server = server(&[
        (
            "/longest",
            ServerRoute::ok("text/html", "<p>longest</p>").with_header(CSP, &longest),
        ),
        (
            "/too-long",
            ServerRoute::ok("text/html", "<p>too long</p>")
                .with_header(CSP, &format!("img-src 'self', {too_long}")),
        ),
        (
            "/most",
            ServerRoute::ok("text/html", "<p>most</p>").with_header(CSP, &many(MAX_POLICIES)),
        ),
        (
            "/too-many",
            ServerRoute::ok("text/html", "<p>too many</p>")
                .with_header(CSP, &many(MAX_POLICIES + 1)),
        ),
        (
            "/report-too-long",
            ServerRoute::ok("text/html", "<p>report</p>")
                .with_header(CSP, "img-src 'self'")
                .with_header(REPORT_ONLY, &format!("{too_long}, font-src 'none'")),
        ),
        (
            "/report-too-many",
            ServerRoute::ok("text/html", "<p>report</p>")
                .with_header(CSP, &many(MAX_POLICIES - 1))
                .with_header(REPORT_ONLY, "font-src 'none', media-src 'none'"),
        ),
    ]);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    // How many policies the document at `path` has, and how many of them
    // only report.
    let load = |tabs: &mut Tabs, tab: &mut browser::WebContents, path: &str| {
        let url = server.url_for_host("a.test", path);
        tabs.load(0, &mut [tab], &url);
        let tree = tab.frame_tree();
        let policies = tree.policy_container(tree.root()).content_security_policies;
        (
            policies.len(),
            policies
                .iter()
                .filter(|policy| policy.disposition() == Disposition::Report)
                .count(),
        )
    };
    // The navigation to `path` is refused, and why; its error page then
    // commits in its place, of an opaque origin and with no policies.
    let refused = |tabs: &mut Tabs, tab: &mut browser::WebContents, path: &str| {
        let url = server.url_for_host("a.test", path);
        tab.navigate(&mut tabs.hosts, url.clone());
        let (_, error) = pump_till_refused(&mut [tab], &mut tabs.hosts, &tabs.events);
        assert_eq!(
            error.code,
            protocol::network::NetErrorCode::BlockedByResponse
        );
        pump_until(&mut [tab], &mut tabs.hosts, &tabs.events, &|tabs| {
            let tree = tabs[0].frame_tree();
            tree.url(tree.root()) == Some(url.as_str())
        });
        let tree = tab.frame_tree();
        let root = tree.root();
        assert!(
            !tree.origin(root).unwrap().is_tuple(),
            "{path}: an error page"
        );
        assert!(
            tree.policy_container(root)
                .content_security_policies
                .is_empty(),
            "{path}"
        );
        error.detail
    };
    assert_eq!(load(&mut tabs, &mut tab, "/longest"), (1, 0));
    assert_eq!(
        refused(&mut tabs, &mut tab, "/too-long"),
        format!(
            "{}: its Content Security Policy is more than a document carries (PolicyTooLong)",
            server.url_for_host("a.test", "/too-long")
        )
    );
    assert_eq!(load(&mut tabs, &mut tab, "/most"), (MAX_POLICIES, 0));
    assert_eq!(
        refused(&mut tabs, &mut tab, "/too-many"),
        format!(
            "{}: its Content Security Policy is more than a document carries (TooManyPolicies)",
            server.url_for_host("a.test", "/too-many")
        )
    );
    assert_eq!(load(&mut tabs, &mut tab, "/report-too-long"), (2, 1));
    assert_eq!(
        load(&mut tabs, &mut tab, "/report-too-many"),
        (MAX_POLICIES, 1)
    );
}

/// A traversal back to a document of a local scheme has the policies its
/// history item kept: its initiator's as it was made, not those of the
/// document that went back, nor none.
#[test]
fn a_traversal_has_its_history_items_policies() {
    let page = "<iframe id=f src='data:text/html,<p>data</p>'></iframe>\
        <script>\
          f.onload = () => {\
            if (!f.dataset.went) {\
              f.dataset.went = '1';\
              f.src = '/own';\
            }\
          };\
        </script>";
    let server = server(&[
        (
            "/",
            ServerRoute::ok("text/html", page).with_header(CSP, "img-src 'self'"),
        ),
        (
            "/own",
            ServerRoute::ok(
                "text/html",
                "<script>onload = () => setTimeout(() => history.back());</script>",
            )
            .with_header(CSP, "img-src 'none'"),
        ),
    ]);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    tabs.load(0, &mut [&mut tab], &server.url_for_host("a.test", "/"));
    let texts = |tab: &browser::WebContents| -> Vec<String> {
        let frame = child(tab, 0).expect("a child");
        seen(tab, frame).into_iter().map(|seen| seen.0).collect()
    };
    let own = server.url_for_host("a.test", "/own");
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        child(tabs[0], 0).is_some_and(|frame| tabs[0].frame_tree().url(frame) == Some(own.as_str()))
    });
    assert_eq!(texts(&tab), ["img-src 'none'"]);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        child(tabs[0], 0).is_some_and(|frame| {
            tabs[0]
                .frame_tree()
                .url(frame)
                .is_some_and(|url| url.starts_with("data:"))
        })
    });
    assert_eq!(texts(&tab), ["img-src 'self'"], "the data: URL's again");
    tab.shutdown(&mut tabs.hosts);
}

/// A policy with how it was delivered: its text, whether a `<meta>` gave
/// it, and the host and port `'self'` is.
fn delivered(tab: &browser::WebContents, frame: browser::FrameTreeNodeId) -> Vec<Seen> {
    tab.frame_tree()
        .policy_container(frame)
        .content_security_policies
        .iter()
        .map(|policy| {
            assert_eq!(policy.disposition(), Disposition::Enforce);
            assert!(policy.errors().is_empty(), "the renderer's to tell");
            (
                policy.text().to_owned(),
                policy.delivery() == Delivery::Meta,
                policy.self_source().host().to_owned(),
                policy.self_source().port(),
            )
        })
        .collect()
}

fn run_script(tab: &mut browser::WebContents, request_id: u64, body: &str) {
    tab.webdriver(
        request_id,
        None,
        protocol::webdriver::WebDriverCommand::ExecuteScript {
            body: body.to_owned(),
            args: Vec::new(),
            is_async: false,
        },
    )
    .unwrap();
}

/// A `<meta>` in the `<head>` adds its policies to the document's, in
/// its renderer and in the browser, which is told their texts and says
/// the rest itself: an image the policy refuses is never asked for, a
/// redirect it refuses is never followed, each tells the document, and
/// a document made from it afterwards inherits the `<meta>`'s policies
/// with the response's. A `<meta>` outside the `<head>` adds nothing.
#[test]
fn a_metas_policies_are_enforced_and_told_to_the_browser() {
    let other = server(&[
        ("/blocked.png", ServerRoute::ok("image/png", "")),
        ("/redirected.png", ServerRoute::ok("image/png", "")),
    ]);
    let elsewhere = other.url_for_host("b.test", "");
    let page = format!(
        "<!DOCTYPE html><html><head>\
         <meta http-equiv=\"Content-Security-Policy\" content=\"img-src 'self', media-src 'none'\">\
         </head><body>\
         <meta http-equiv=\"Content-Security-Policy\" content=\"img-src 'none'\">\
         <script>\
           const log = [];\
           let left = 3;\
           addEventListener('securitypolicyviolation',\
             e => log.push('refused ' + e.blockedURI + ' ' + e.statusCode));\
           for (const src of ['/ok.png', '{elsewhere}/blocked.png', '/hop']) {{\
             const image = new Image();\
             image.onload = image.onerror = () => {{\
               if (--left === 0) document.title = 'DONE ' + log.join(' ');\
             }};\
             image.src = src;\
           }}\
         </script></body></html>"
    );
    let server = server(&[
        (
            "/",
            ServerRoute::ok("text/html", page).with_header(CSP, "font-src 'none'"),
        ),
        ("/ok.png", ServerRoute::ok("image/png", "")),
        (
            "/hop",
            ServerRoute::redirect(302, &format!("{elsewhere}/redirected.png")),
        ),
    ]);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    let url = server.url_for_host("a.test", "/");
    let port = url::Url::parse(&url).unwrap().port();
    tabs.load(0, &mut [&mut tab], &url);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title().starts_with("DONE")
    });
    // Each refusal told by the URL asked for, the redirect's by the one
    // it started from, with the status of the document's response.
    let hop = server.url_for_host("a.test", "/hop");
    assert_eq!(
        tab.title(),
        format!("DONE refused {elsewhere}/blocked.png 200 refused {hop} 200")
    );
    let asked = |server: &net::test_server::TestServer| -> Vec<String> {
        server
            .requests()
            .into_iter()
            .map(|request| request.target)
            .filter(|target| target != "/favicon.ico")
            .collect()
    };
    let mut own = asked(&server);
    own.sort();
    assert_eq!(own, ["/", "/hop", "/ok.png"]);
    assert_eq!(asked(&other), Vec::<String>::new());

    let host = "a.test".to_owned();
    let all: Vec<Seen> = vec![
        ("font-src 'none'".to_owned(), false, host.clone(), port),
        ("img-src 'self'".to_owned(), true, host.clone(), port),
        ("media-src 'none'".to_owned(), true, host, port),
    ];
    let root = tab.frame_tree().root();
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0]
            .frame_tree()
            .policy_container(root)
            .content_security_policies
            .len()
            == 3
    });
    assert_eq!(delivered(&tab, root), all);

    // What the document makes from now on has them too: a frame from
    // the frame tree's copy, a blob URL from its loader's.
    run_script(
        &mut tab,
        1,
        "const f = document.createElement('iframe'); f.srcdoc = '<p>srcdoc</p>'; \
         document.body.append(f); \
         const b = document.createElement('iframe'); \
         b.src = URL.createObjectURL(new Blob(['<p>blob</p>'], {type: 'text/html'})); \
         document.body.append(b);",
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        let url = |index| child(tabs[0], index).and_then(|frame| tabs[0].frame_tree().url(frame));
        url(0) == Some("about:srcdoc") && url(1).is_some_and(|url| url.starts_with("blob:"))
    });
    for index in 0..2 {
        assert_eq!(
            delivered(&tab, child(&tab, index).expect("a child")),
            all,
            "child frame {index}"
        );
    }
}

/// A sandboxed document's `<meta>`'s `'self'` is its URL's, in its
/// renderer (its own image is asked for) and in the browser, though its
/// origin is opaque. And a document whose `<meta>`s give it more than it
/// carries tells the browser, which gives it the policy that refuses
/// everything as its renderer did.
#[test]
fn a_sandboxed_documents_self_and_a_document_past_the_limit_reach_the_browser() {
    let framed = "<!DOCTYPE html><html><head>\
         <meta http-equiv=\"Content-Security-Policy\" content=\"img-src 'self'\">\
         </head><body><img src=\"/own.png\"></body></html>";
    let server = server(&[
        (
            "/",
            ServerRoute::ok(
                "text/html",
                "<!DOCTYPE html><html><head></head><body>\
                 <iframe sandbox=\"allow-scripts\" src=\"/framed\"></iframe></body></html>",
            ),
        ),
        ("/framed", ServerRoute::ok("text/html", framed)),
        ("/own.png", ServerRoute::ok("image/png", "")),
    ]);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    let url = server.url_for_host("a.test", "/");
    let port = url::Url::parse(&url).unwrap().port();
    tabs.load(0, &mut [&mut tab], &url);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        child(tabs[0], 0).is_some_and(|frame| {
            tabs[0]
                .frame_tree()
                .policy_container(frame)
                .content_security_policies
                .len()
                == 1
        }) && server
            .requests()
            .iter()
            .any(|request| request.target == "/own.png")
    });
    let host = "a.test".to_owned();
    assert_eq!(
        delivered(&tab, child(&tab, 0).expect("the frame")),
        [("img-src 'self'".to_owned(), true, host.clone(), port)]
    );

    // One more than the document carries.
    let root = tab.frame_tree().root();
    assert_eq!(delivered(&tab, root), []);
    run_script(
        &mut tab,
        1,
        &format!(
            "for (let i = 0; i <= {MAX_POLICIES}; i++) {{ \
               const m = document.createElement('meta'); \
               m.httpEquiv = 'Content-Security-Policy'; m.content = 'img-src *'; \
               document.head.append(m); }}"
        ),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0]
            .frame_tree()
            .policy_container(root)
            .content_security_policies
            .len()
            > MAX_POLICIES
    });
    let mut all = vec![("img-src *".to_owned(), true, host.clone(), port); MAX_POLICIES];
    all.push((
        "default-src 'none'; base-uri 'none'; form-action 'none'".to_owned(),
        false,
        host,
        port,
    ));
    assert_eq!(delivered(&tab, root), all);
}

/// The document a frame's `javascript:` URL makes is its renderer's own
/// to commit, and keeps the policies of the one it replaces: an image of
/// that document they refuse isn't asked for.
#[test]
fn a_javascript_urls_document_keeps_the_policies_in_its_renderer() {
    let page = "<!DOCTYPE html><body><script>\
          const js = document.createElement('iframe');\
          document.body.append(js);\
          js.src = \"javascript:'<p>js</p>'\";\
        </script>";
    let server = server(&[
        (
            "/",
            ServerRoute::ok("text/html", page).with_header(CSP, "img-src 'none'"),
        ),
        ("/js.png", ServerRoute::ok("image/png", "")),
    ]);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    let url = server.url_for_host("a.test", "/");
    tabs.load(0, &mut [&mut tab], &url);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        child(tabs[0], 0).is_some_and(|frame| {
            tabs[0]
                .frame_tree()
                .url(frame)
                .is_some_and(|url| url.starts_with("javascript:"))
        })
    });
    // By its whole URL: the document's own, a `javascript:` one, is no
    // base to resolve against.
    let image = server.url_for_host("a.test", "/js.png");
    run_script(
        &mut tab,
        1,
        &format!(
            "const inner = document.querySelector('iframe').contentDocument; \
             const image = inner.createElement('img'); \
             inner.addEventListener('securitypolicyviolation', \
               e => document.title = 'refused ' + e.blockedURI); \
             image.onload = () => document.title = 'loaded'; \
             image.src = {image:?};"
        ),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        !tabs[0].title().is_empty()
    });
    assert_eq!(tab.title(), format!("refused {image}"));
    assert!(
        server
            .requests()
            .iter()
            .all(|request| request.target != "/js.png")
    );
}

fn meta_policies(
    texts: &[&str],
    and_deny_all: bool,
) -> protocol::content_security_policy::WireMetaContentSecurityPolicies {
    let texts: Vec<String> = texts.iter().map(|text| (*text).to_owned()).collect();
    protocol::content_security_policy::WireMetaContentSecurityPolicies::new(&texts, and_deny_all)
}

/// What a renderer says its document's `<meta>`s gave it is added as the
/// browser parses it: enforced, a `<meta>`'s, of the document's own
/// `'self'`. Past what a document carries, and when the renderer says
/// so, the policy that refuses everything is added, once.
#[test]
fn the_browser_adds_a_metas_policies_within_the_limit() {
    let server = server(&[("/", ServerRoute::ok("text/html", "<title>ok</title>"))]);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    let url = server.url_for_host("a.test", "/");
    let port = url::Url::parse(&url).unwrap().port();
    tabs.load(0, &mut [&mut tab], &url);
    let root = tab.frame_tree().root();
    let renderer = tab.frame_tree().renderer_id(root).unwrap();
    let token = tab.frame_tree().local_token(root).unwrap();
    let mut add = |tab: &mut browser::WebContents, texts: &[&str], and_deny_all: bool| {
        tab.on_renderer_message_for_root(
            &mut tabs.hosts,
            renderer,
            Some(token),
            &protocol::renderer::RendererHostMsg::DidAddContentSecurityPolicies {
                frame: token,
                policies: meta_policies(texts, and_deny_all),
            },
        );
        assert!(!tab.is_crashed());
        delivered(tab, root)
    };
    let host = "a.test".to_owned();
    let meta = |text: &str| (text.to_owned(), true, host.clone(), port);
    // The one that stands for those past the limit isn't a `<meta>`'s.
    let deny_all = (
        "default-src 'none'; base-uri 'none'; form-action 'none'".to_owned(),
        false,
        host.clone(),
        port,
    );

    assert_eq!(add(&mut tab, &[], false), []);
    assert_eq!(
        add(
            &mut tab,
            &["img-src 'self'; nonsense", "media-src *"],
            false
        ),
        [meta("img-src 'self'; nonsense"), meta("media-src *")]
    );
    // Up to the limit.
    let rest = vec!["img-src *"; MAX_POLICIES - 2];
    assert_eq!(add(&mut tab, &rest, false).len(), MAX_POLICIES);
    // Past it: everything refused, once, however it is said.
    let over = add(&mut tab, &["img-src *"], false);
    assert_eq!(over.len(), MAX_POLICIES + 1);
    assert_eq!(over.last(), Some(&deny_all));
    assert_eq!(add(&mut tab, &["img-src *"], false), over);
    assert_eq!(add(&mut tab, &[], true), over);

    // The renderer's word that it is past the limit, with room here.
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    tabs.load(0, &mut [&mut tab], &url);
    let root = tab.frame_tree().root();
    let renderer = tab.frame_tree().renderer_id(root).unwrap();
    let token = tab.frame_tree().local_token(root).unwrap();
    tab.on_renderer_message_for_root(
        &mut tabs.hosts,
        renderer,
        Some(token),
        &protocol::renderer::RendererHostMsg::DidAddContentSecurityPolicies {
            frame: token,
            policies: meta_policies(&["img-src *"], true),
        },
    );
    assert!(!tab.is_crashed());
    assert_eq!(delivered(&tab, root), [deny_all]);
}

/// A renderer that names a frame it doesn't have, routes its own through
/// another local root, or gives a text that is two policies', is killed,
/// and nothing is added.
#[test]
fn a_metas_policies_of_another_frame_or_not_one_policy_each_are_bad_messages() {
    let server = server(&[("/", ServerRoute::ok("text/html", "<title>ok</title>"))]);
    let url = server.url_for_host("a.test", "/");
    type Forged = fn(
        protocol::LocalFrameToken,
    ) -> (
        Option<protocol::LocalFrameToken>,
        protocol::LocalFrameToken,
        &'static str,
    );
    let forged: [Forged; 3] = [
        |_| (None, protocol::LocalFrameToken([0xEE; 16]), "img-src *"),
        |own| {
            (
                Some(protocol::LocalFrameToken([0xDD; 16])),
                own,
                "img-src *",
            )
        },
        |own| (Some(own), own, "img-src *, img-src 'none'"),
    ];
    for (index, forge) in forged.into_iter().enumerate() {
        let mut tabs = Tabs::new();
        let mut tab = tabs.tab_in(0, test_partition());
        tabs.load(0, &mut [&mut tab], &url);
        let root = tab.frame_tree().root();
        let renderer = tab.frame_tree().renderer_id(root).unwrap();
        let own = tab.frame_tree().local_token(root).unwrap();
        let (routed, frame, text) = forge(own);
        let texts =
            protocol::BoundedVec::try_new(vec![protocol::BoundedString::try_new(text).unwrap()])
                .unwrap();
        tab.on_renderer_message_for_root(
            &mut tabs.hosts,
            renderer,
            routed.or(Some(own)),
            &protocol::renderer::RendererHostMsg::DidAddContentSecurityPolicies {
                frame,
                policies: protocol::content_security_policy::WireMetaContentSecurityPolicies {
                    texts,
                    and_deny_all: false,
                },
            },
        );
        assert!(tab.is_crashed(), "case {index}");
        assert_eq!(delivered(&tab, tab.frame_tree().root()), [], "case {index}");
    }
}

/// A child frame's navigation is asked of its parent's `frame-src` (here
/// `child-src`'s fallback too) as it starts and at each redirect, its
/// report-only policies too: each violation goes to the parent, naming a
/// frame of another origin by its origin alone, and one refused fails,
/// its error page committing (the iframe's `load` still fires) without a
/// request where it was refused. Only the enforced refuse.
#[test]
fn a_frames_navigation_is_asked_of_its_parents_frame_src_as_it_starts_and_redirects() {
    let other = server(&[
        ("/child", ServerRoute::ok("text/html", "<p>child</p>")),
        ("/redirected", ServerRoute::ok("text/html", "<p>led</p>")),
    ]);
    let elsewhere = other.url_for_host("b.test", "");
    let page = format!(
        "<!DOCTYPE html><body><script>\
           const log = [];\
           let loads = 0;\
           const done = () => {{\
             if (loads === 3 && log.length === 7) document.title = 'DONE ' + log.sort().join(' | ');\
           }};\
           addEventListener('securitypolicyviolation', e => {{\
             log.push(e.disposition + ' ' + e.effectiveDirective + ' ' + e.blockedURI);\
             done();\
           }});\
           for (const src of ['/own', '{elsewhere}/child', '/hop']) {{\
             const frame = document.createElement('iframe');\
             frame.onload = () => {{ loads++; done(); }};\
             frame.src = src;\
             document.body.append(frame);\
           }}\
         </script></body>"
    );
    let server = server(&[
        (
            "/",
            ServerRoute::ok("text/html", page)
                .with_header(CSP, "child-src 'self'")
                .with_header(REPORT_ONLY, "frame-src 'none'"),
        ),
        ("/own", ServerRoute::ok("text/html", "<p>own</p>")),
        ("/hop", ServerRoute::redirect(302, "/hop2")),
        (
            "/hop2",
            ServerRoute::redirect(302, &format!("{elsewhere}/redirected")),
        ),
    ]);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    tabs.load(0, &mut [&mut tab], &server.url_for_host("a.test", "/"));
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title().starts_with("DONE")
    });
    let own = server.url_for_host("a.test", "");
    let other_origin = elsewhere.trim_end_matches('/');
    assert_eq!(
        tab.title(),
        format!(
            "DONE enforce frame-src {other_origin} | enforce frame-src {other_origin} | \
             report frame-src {own}/hop | report frame-src {own}/hop2 | \
             report frame-src {own}/own | \
             report frame-src {other_origin} | report frame-src {other_origin}"
        )
    );
    assert!(other.requests().is_empty(), "{:?}", other.requests());
    let asked: Vec<_> = server.requests().iter().map(|r| r.target.clone()).collect();
    for target in ["/own", "/hop2"] {
        assert!(asked.iter().any(|t| t == target), "{target}: {asked:?}");
    }
}

/// The browser's events and its tabs' messages handed on till `until`
/// says, counting the navigations that stopped without a document.
fn pump_counting_aborted(
    tabs: &mut [&mut browser::WebContents],
    hosts: &mut browser::RenderProcessHosts,
    events: &crate::cross_origin_opener_policy::Events,
    until: &dyn Fn(&[&mut browser::WebContents], usize) -> bool,
) -> usize {
    let deadline = std::time::Instant::now() + crate::navigation::TIMEOUT;
    let mut aborted = 0;
    while !until(tabs, aborted) {
        let (tab, event) = crate::cross_origin_opener_policy::next(events, deadline);
        if matches!(event, browser::ContentsEvent::NavigationAborted { .. }) {
            aborted += 1;
        }
        crate::cross_origin_opener_policy::hand_on(tabs, hosts, tab, event);
    }
    aborted
}

/// A form's navigation is asked of its document's `form-action` as it
/// starts and at each redirect, the report-only policies first, `GET`'s
/// and `POST`'s: what it refuses stops, no document committing and no
/// request made where it was refused, and the form's document is told,
/// of the URL the form asked for.
#[test]
fn a_forms_navigation_is_asked_of_its_documents_form_action_and_stops() {
    let other = server(&[("/out", ServerRoute::ok("text/html", "<p>out</p>"))]);
    let elsewhere = other.url_for_host("b.test", "");
    let page = format!(
        "<!DOCTYPE html><body>\
         <form id=out action='{elsewhere}/out'></form>\
         <form id=hop method=post action='/hop'></form>\
         <script>\
           const log = [];\
           addEventListener('securitypolicyviolation', e => {{\
             log.push(e.disposition + ' ' + e.effectiveDirective + ' ' + e.blockedURI);\
             if (log.length === 2) document.getElementById('hop').submit();\
             if (log.length === 5) document.title = 'DONE ' + log.join(' | ');\
           }});\
           onload = () => document.getElementById('out').submit();\
         </script></body>"
    );
    let server = server(&[
        (
            "/",
            ServerRoute::ok("text/html", page)
                .with_header(CSP, "form-action 'self'")
                .with_header(REPORT_ONLY, "form-action 'none'"),
        ),
        (
            "/hop",
            ServerRoute::redirect(302, &format!("{elsewhere}/out")),
        ),
    ]);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    let url = server.url_for_host("a.test", "/");
    tabs.load(0, &mut [&mut tab], &url);
    // Wait for both the violation-driven title and the two `NavigationAborted`
    // events: `check_navigation_csp` notifies the renderer before
    // `abort_navigation` posts `NavigationAborted`, so the renderer's
    // `DidChangeTitle` can overtake `NavigationAborted` on the shared channel.
    let aborted = pump_counting_aborted(
        &mut [&mut tab],
        &mut tabs.hosts,
        &tabs.events,
        &|tabs, aborted| tabs[0].title().starts_with("DONE") && aborted >= 2,
    );
    let out = format!("{elsewhere}/out?");
    let hop = server.url_for_host("a.test", "/hop");
    assert_eq!(
        tab.title(),
        format!(
            "DONE report form-action {out} | enforce form-action {out} | \
             report form-action {hop} | \
             report form-action {hop} | enforce form-action {hop}"
        )
    );
    // Each stopped as the browser refused it, before its document's told.
    assert_eq!(aborted, 2);
    assert_eq!(
        crate::cross_origin_opener_policy::committed(&tab),
        Some(url.as_str())
    );
    assert_eq!(tab.controller().entry_count(), 1);
    assert!(other.requests().is_empty(), "{:?}", other.requests());
    assert!(
        server
            .requests()
            .iter()
            .any(|request| request.target == "/hop")
    );
}

/// A form's navigation of another frame, here one of another site's, is
/// asked of the form's document's `form-action`, and of the frame's
/// parent's `frame-src`: both told the parent, in that order, and the
/// frame's refusal wins, its error page committing.
#[test]
fn a_form_targeting_a_child_frame_is_asked_of_its_own_documents_form_action() {
    let other = server(&[
        (
            "/child",
            ServerRoute::ok("text/html", "<p>child</p>").with_header(CSP, "form-action *"),
        ),
        ("/x", ServerRoute::ok("text/html", "<p>x</p>")),
    ]);
    let elsewhere = other.url_for_host("b.test", "");
    let third = other.url_for_host("c.test", "");
    let page = format!(
        "<!DOCTYPE html><body>\
         <iframe name=target src='{elsewhere}/child'></iframe>\
         <form id=f target=target action='{third}/x'></form>\
         <script>\
           const log = [];\
           let loads = 0;\
           const done = () => {{\
             if (loads === 2 && log.length === 2) document.title = 'DONE ' + log.join(' | ');\
           }};\
           addEventListener('securitypolicyviolation', e => {{\
             log.push(e.effectiveDirective + ' ' + e.blockedURI);\
             done();\
           }});\
           const frame = document.querySelector('iframe');\
           frame.onload = () => {{\
             if (++loads === 1) document.getElementById('f').submit();\
             done();\
           }};\
         </script></body>"
    );
    let server = server(&[(
        "/",
        ServerRoute::ok("text/html", page)
            .with_header(CSP, &format!("form-action 'none'; frame-src {elsewhere}")),
    )]);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    tabs.load(0, &mut [&mut tab], &server.url_for_host("a.test", "/"));
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title().starts_with("DONE")
    });
    let third_origin = third.trim_end_matches('/');
    assert_eq!(
        tab.title(),
        format!("DONE frame-src {third_origin} | form-action {third}/x?")
    );
    assert!(
        !other
            .requests()
            .iter()
            .any(|request| request.target == "/x?"),
        "{:?}",
        other.requests()
    );
}

/// A form opening a tab of its own (`target=_blank`, no opener) has its
/// navigation there asked of the form's document's `form-action`, which
/// is told in the opener's tab; the new tab's stops at its initial
/// document.
#[test]
fn a_form_opening_a_tab_is_asked_of_its_documents_form_action() {
    let other = server(&[("/x", ServerRoute::ok("text/html", "<p>x</p>"))]);
    let elsewhere = other.url_for_host("b.test", "");
    let page = format!(
        "<!DOCTYPE html><body>\
         <form id=f target=_blank action='{elsewhere}/x'></form>\
         <script>\
           addEventListener('securitypolicyviolation', e => {{\
             document.title = 'DONE ' + e.effectiveDirective + ' ' + e.blockedURI;\
           }});\
           onload = () => document.getElementById('f').submit();\
         </script></body>"
    );
    let server = server(&[(
        "/",
        ServerRoute::ok("text/html", page).with_header(CSP, "form-action 'self'"),
    )]);
    let mut tabs = Tabs::new();
    let partition = test_partition();
    let mut opener = tabs.tab_in(0, partition.clone());
    tabs.load(0, &mut [&mut opener], &server.url_for_host("a.test", "/"));
    let deadline = std::time::Instant::now() + crate::navigation::TIMEOUT;
    let params = loop {
        let mut windows = opener.take_new_windows();
        if let Some(params) = windows.pop() {
            assert!(windows.is_empty(), "one new window");
            break params;
        }
        let (tab, event) = crate::cross_origin_opener_policy::next(&tabs.events, deadline);
        crate::cross_origin_opener_policy::hand_on(&mut [&mut opener], &mut tabs.hosts, tab, event);
    };
    assert!(params.noopener);
    opener.window_ignored(&params).unwrap();
    let mut opened = tabs.tab_in(1, partition);
    opened.navigate_opened(&mut tabs.hosts, &params.open_url_params());
    let aborted = pump_counting_aborted(
        &mut [&mut opener, &mut opened],
        &mut tabs.hosts,
        &tabs.events,
        &|tabs, aborted| tabs[0].title().starts_with("DONE") && aborted >= 1,
    );
    assert_eq!(opener.title(), format!("DONE form-action {elsewhere}/x?"));
    assert_eq!(aborted, 1);
    assert!(other.requests().is_empty(), "{:?}", other.requests());
}

/// A form's navigation of a frame of another tab's (`InitiatedElsewhere`,
/// begun once the embedder found its initiator) is asked of the
/// initiator's `form-action`, as the embedder has it, and stops; its
/// violation goes to the initiator's document, through what the
/// embedder found. Here the frame and the initiator are the same tab's,
/// the initiator's token one the tab doesn't know, as another tab's is.
#[test]
fn a_form_of_another_tabs_is_asked_of_its_documents_form_action() {
    let other = server(&[("/x", ServerRoute::ok("text/html", "<p>x</p>"))]);
    let elsewhere = other.url_for_host("b.test", "/x");
    let page = "<!DOCTYPE html><script>\
           addEventListener('securitypolicyviolation', e => {\
             document.title = 'DONE ' + e.effectiveDirective + ' ' + e.blockedURI;\
           });\
         </script>";
    let server = server(&[(
        "/",
        ServerRoute::ok("text/html", page).with_header(CSP, "form-action 'self'"),
    )]);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    let url = server.url_for_host("a.test", "/");
    tabs.load(0, &mut [&mut tab], &url);
    let main = tab.frame_tree().root_local_token();
    tab.on_renderer_message(
        &mut tabs.hosts,
        &protocol::renderer::RendererHostMsg::BeginNavigation {
            frame: protocol::FrameToken::Local(main),
            initiator: protocol::LocalFrameToken([0xAB; 16]),
            id: 1,
            kind: protocol::renderer::BeginNavigationKind::To {
                url: protocol::BoundedUrl::try_new(elsewhere.clone()).unwrap(),
                replace: false,
                post_data: None,
                form_submission: true,
            },
            devtools_initiator: None,
            history_in_new_child_frame: false,
            load_flags: Default::default(),
            has_user_activation: true,
            referrer_policy: Default::default(),
        },
    );
    let [parked] = <[_; 1]>::try_from(tab.take_initiated_elsewhere()).expect("parked");
    let state = tab.initiator_state(main).expect("the page's state");
    tab.begin_initiated_elsewhere(&mut tabs.hosts, parked, Some(state));
    let aborted = pump_counting_aborted(
        &mut [&mut tab],
        &mut tabs.hosts,
        &tabs.events,
        &|tabs, aborted| tabs[0].title().starts_with("DONE") && aborted >= 1,
    );
    assert_eq!(tab.title(), format!("DONE form-action {elsewhere}"));
    assert_eq!(aborted, 1);
    assert_eq!(
        crate::cross_origin_opener_policy::committed(&tab),
        Some(url.as_str())
    );
    assert!(other.requests().is_empty(), "{:?}", other.requests());
}

/// End-to-end CSP reporting:
/// 1) Enforced `frame-ancestors 'none'; report-to` delivers to the child's
///    `Reporting-Endpoints` and never to the parent's.
/// 2) Report-only `frame-ancestors 'none'; report-uri` commits the child
///    document, delivers a `csp-violation` report to the child's
///    `ReportingObserver({buffered: true})`, and sends `application/csp-report`.
/// 3) Cross-origin `frame-ancestors 'none'; report-uri` pointing at the
///    parent's origin omits the parent's cookies.
/// 4) Renderer `<meta>` `img-src 'none'; report-to` delivers to the document's
///    `Reporting-Endpoints` (overriding `report-uri`), while a separate
///    `report-uri` policy sends `application/csp-report`.
#[test]
fn csp_reporting_end_to_end_for_frame_ancestors_and_renderer_violations() {
    use std::time::{Duration, Instant};

    let srv = server(&[
        (
            "/parent-cookie",
            ServerRoute::ok("text/html", "<title>cookie</title>")
                .with_header("Set-Cookie", "parent_secret=1; Path=/"),
        ),
        ("/collect-cross", ServerRoute::ok("text/plain", "ok")),
    ]);

    // b.localhost's frame-ancestors report-uri targets a.localhost directly (parent's origin).
    let parent_origin = srv.url_for_host("a.localhost", "");
    let srv2 = server(&[(
        "/child-to-parent-uri",
        ServerRoute::ok("text/html", "<p>never-shown</p>").with_header(
            CSP,
            &format!("frame-ancestors 'none'; report-uri {parent_origin}/collect-cross"),
        ),
    )]);
    let cross_iframe_url = srv2.url_for_host("b.localhost", "/child-to-parent-uri");
    let srv3 = server(&[
        (
            "/page",
            ServerRoute::ok(
                "text/html",
                format!(
                    "<head><meta http-equiv=\"Content-Security-Policy\" content=\"img-src 'none'; report-to img-ep; report-uri /collect-unused\"></head>\
                     <body>\
                       <iframe src=\"/child-report-to\"></iframe>\
                       <iframe src=\"/child-report-only\"></iframe>\
                       <iframe src=\"{cross_iframe_url}\"></iframe>\
                       <img src=\"/blocked.png\">\
                     </body>"
                ),
            )
            .with_header(
                "Reporting-Endpoints",
                r#"parent-ep="/collect-parent", img-ep="/collect-img""#,
            )
            .with_header(REPORT_ONLY, "img-src 'none'; report-uri /collect-img-uri")
            .with_header("Set-Cookie", "parent_secret=1; Path=/"),
        ),
        (
            "/child-report-to",
            ServerRoute::ok("text/html", "<p>never-shown</p>")
                .with_header("Reporting-Endpoints", r#"child-ep="/collect-child""#)
                .with_header(CSP, "frame-ancestors 'none'; report-to child-ep"),
        ),
        (
            "/child-report-only",
            ServerRoute::ok(
                "text/html",
                "<script>\
                   new ReportingObserver(rs => {\
                     const r = rs[0];\
                     fetch('/ro-observed?dir=' + encodeURIComponent(r.body.effectiveDirective) + '&disp=' + encodeURIComponent(r.body.disposition));\
                   }, { buffered: true }).observe();\
                 </script>",
            )
            .with_header(
                REPORT_ONLY,
                "frame-ancestors 'none'; report-uri /collect-ro-uri",
            ),
        ),
        ("/collect-parent", ServerRoute::ok("text/plain", "ok")),
        ("/collect-child", ServerRoute::ok("text/plain", "ok")),
        ("/collect-img", ServerRoute::ok("text/plain", "ok")),
        ("/collect-img-uri", ServerRoute::ok("text/plain", "ok")),
        ("/collect-ro-uri", ServerRoute::ok("text/plain", "ok")),
        ("/ro-observed", ServerRoute::ok("text/plain", "ok")),
        ("/collect-unused", ServerRoute::ok("text/plain", "ok")),
        ("/blocked.png", ServerRoute::ok("image/png", "nope")),
        (
            "/standalone-img",
            ServerRoute::ok("text/html", "<img src=\"/blocked.png\">")
                .with_header(CSP, "img-src 'none'; report-uri /collect-standalone"),
        ),
        ("/collect-standalone", ServerRoute::ok("text/plain", "ok")),
    ]);

    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    // Seed parent cookie on srv's a.localhost so /collect-cross on srv would carry it if leaked.
    let cookie_url = srv.url_for_host("a.localhost", "/parent-cookie");
    tabs.load(0, &mut [&mut tab], &cookie_url);

    let page_url = srv3.url_for_host("a.localhost", "/page");
    tabs.load(0, &mut [&mut tab], &page_url);

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok((tid, event)) = tabs.events.recv_timeout(Duration::from_millis(25)) {
            crate::cross_origin_opener_policy::hand_on(
                &mut [&mut tab],
                &mut tabs.hosts,
                tid,
                event,
            );
        }
        let reqs3 = srv3.requests();
        let got_child = reqs3
            .iter()
            .any(|r| r.method == "POST" && r.target == "/collect-child");
        let got_img = reqs3
            .iter()
            .any(|r| r.method == "POST" && r.target == "/collect-img");
        let got_img_uri = reqs3
            .iter()
            .any(|r| r.method == "POST" && r.target == "/collect-img-uri");
        let got_ro_uri = reqs3
            .iter()
            .any(|r| r.method == "POST" && r.target == "/collect-ro-uri");
        let got_ro_obs = reqs3
            .iter()
            .any(|r| r.target == "/ro-observed?dir=frame-ancestors&disp=report");
        let got_cross = srv
            .requests()
            .iter()
            .any(|r| r.method == "POST" && r.target == "/collect-cross");
        if got_child && got_img && got_img_uri && got_ro_uri && got_ro_obs && got_cross {
            break;
        }
    }

    let reqs3 = srv3.requests();
    assert!(
        !reqs3.iter().any(|r| r.target == "/collect-parent"),
        "child frame-ancestors report must not go to parent's Reporting-Endpoints: {reqs3:?}"
    );
    assert!(
        !reqs3.iter().any(|r| r.target == "/collect-unused"),
        "report-to must override report-uri: {reqs3:?}"
    );
    assert!(
        !reqs3.iter().any(|r| r.target == "/blocked.png"),
        "blocked image must not be fetched"
    );

    let child_post = reqs3
        .iter()
        .find(|r| r.method == "POST" && r.target == "/collect-child")
        .expect("child frame-ancestors report-to POST");
    assert_eq!(
        child_post.header("content-type"),
        Some("application/reports+json")
    );
    let child_body = std::str::from_utf8(&child_post.body).unwrap();
    assert!(
        child_body.contains(r#""type":"csp-violation""#),
        "{child_body}"
    );
    assert!(
        child_body.contains(r#""effectiveDirective":"frame-ancestors""#),
        "{child_body}"
    );

    let img_post = reqs3
        .iter()
        .find(|r| r.method == "POST" && r.target == "/collect-img")
        .expect("meta CSP img-src report-to POST");
    assert_eq!(
        img_post.header("content-type"),
        Some("application/reports+json")
    );
    let img_body = std::str::from_utf8(&img_post.body).unwrap();
    assert!(img_body.contains(r#""type":"csp-violation""#), "{img_body}");
    assert!(
        img_body.contains(r#""effectiveDirective":"img-src""#),
        "{img_body}"
    );

    let img_uri_post = reqs3
        .iter()
        .find(|r| r.method == "POST" && r.target == "/collect-img-uri")
        .expect("renderer report-uri POST");
    assert_eq!(
        img_uri_post.header("content-type"),
        Some("application/csp-report")
    );
    let img_uri_body = std::str::from_utf8(&img_uri_post.body).unwrap();
    assert!(
        img_uri_body.contains(r#""effective-directive":"img-src""#),
        "{img_uri_body}"
    );

    let ro_uri_post = reqs3
        .iter()
        .find(|r| r.method == "POST" && r.target == "/collect-ro-uri")
        .expect("report-only frame-ancestors report-uri POST");
    assert_eq!(
        ro_uri_post.header("content-type"),
        Some("application/csp-report")
    );
    assert!(
        reqs3
            .iter()
            .any(|r| r.target == "/ro-observed?dir=frame-ancestors&disp=report"),
        "report-only frame-ancestors must deliver CSPViolationReportBody to ReportingObserver: {reqs3:?}"
    );

    let cross_post = srv
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.target == "/collect-cross")
        .expect("cross-origin frame-ancestors report-uri POST");
    assert_eq!(
        cross_post.header("content-type"),
        Some("application/csp-report")
    );
    assert_eq!(
        cross_post.header("cookie"),
        None,
        "cross-origin frame-ancestors report-uri targeting parent origin must not send parent cookies"
    );
    let cross_body = std::str::from_utf8(&cross_post.body).unwrap();
    assert!(
        cross_body.contains(r#""effective-directive":"frame-ancestors""#),
        "{cross_body}"
    );

    // Load a standalone page with no subframes so only `RenderThread::after_task`
    // (not a later child commit) flushes the blocked-image CSP report.
    let standalone_url = srv3.url_for_host("a.localhost", "/standalone-img");
    tabs.load(0, &mut [&mut tab], &standalone_url);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok((tid, event)) = tabs.events.recv_timeout(Duration::from_millis(25)) {
            crate::cross_origin_opener_policy::hand_on(
                &mut [&mut tab],
                &mut tabs.hosts,
                tid,
                event,
            );
        }
        if srv3
            .requests()
            .iter()
            .any(|r| r.method == "POST" && r.target == "/collect-standalone")
        {
            break;
        }
    }
    assert!(
        srv3.requests()
            .iter()
            .any(|r| r.method == "POST" && r.target == "/collect-standalone"),
        "standalone page img-src report-uri must flush in after_task"
    );
}

/// Top-level `Content-Security-Policy: sandbox` isolates an opaque origin into
/// its own renderer process, preserves the opaque `kept_site` across matching
/// reloads, swaps back when the server flips between opaque and tuple across
/// reloads, clears on subsequent navigation to an unsandboxed page, combines
/// strictly with `<iframe sandbox>`, and propagates to `about:srcdoc`, `data:`,
/// and `blob:` documents.
#[test]
fn csp_sandbox_enforces_top_level_opaque_isolation_merges_with_iframe_and_clears_on_navigation() {
    use protocol::sandbox::SandboxFlags as F;

    let probe = |tag: &str| {
        format!(
            "<script>\
             let cookieErr = 'ok';\
             try {{ void document.cookie; }} catch (e) {{ cookieErr = e.name; }}\
             let storageErr = 'ok';\
             try {{ void localStorage.length; }} catch (e) {{ storageErr = e.name; }}\
             document.title = ['{tag}', window.origin, cookieErr, storageErr].join('|');\
             </script>"
        )
    };
    let sandbox_page_1 = format!(
        "<!DOCTYPE html>{}\
         <iframe id='srcdoc' srcdoc='<p>sd</p>'></iframe>\
         <iframe id='data' src='data:text/html,<p>d</p>'></iframe>\
         <script>\
           const blob = document.createElement('iframe');\
           blob.src = URL.createObjectURL(new Blob(['<p>b</p>'], {{type: 'text/html'}}));\
           document.body.append(blob);\
         </script>",
        probe("sb1")
    );
    let sandbox_page_2 = format!("<!DOCTYPE html>{}", probe("sb2"));
    let plain_page = format!(
        "<!DOCTYPE html>{}\
         <iframe id='merged' sandbox='allow-scripts' src='/iframe-origin-only'></iframe>",
        probe("plain")
    );
    let iframe_origin_only = "<!DOCTYPE html><script>document.title = 'ran';</script><p>sub</p>";
    let flip_route = ServerRoute::ok("text/html", format!("<!DOCTYPE html>{}", probe("f1"))).then(
        ServerRoute::ok("text/html", format!("<!DOCTYPE html>{}", probe("f2")))
            .with_header(CSP, "sandbox allow-scripts")
            .then(ServerRoute::ok(
                "text/html",
                format!("<!DOCTYPE html>{}", probe("f3")),
            )),
    );

    let server = server(&[
        ("/plain", ServerRoute::ok("text/html", plain_page)),
        (
            "/sandboxed",
            ServerRoute::ok("text/html", sandbox_page_1)
                .with_header(CSP, "sandbox allow-scripts")
                .then(
                    ServerRoute::ok("text/html", sandbox_page_2)
                        .with_header(CSP, "sandbox allow-scripts"),
                ),
        ),
        (
            "/sandboxed-strict",
            ServerRoute::ok(
                "text/html",
                "<!DOCTYPE html><title>no-script</title><script>document.title='ran';</script>",
            )
            .with_header(CSP, "sandbox"),
        ),
        (
            "/iframe-origin-only",
            ServerRoute::ok("text/html", iframe_origin_only)
                .with_header(CSP, "sandbox allow-same-origin"),
        ),
        ("/flip", flip_route),
    ]);

    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    let plain_url = server.url_for_host("a.test", "/plain");
    let sandboxed_url = server.url_for_host("a.test", "/sandboxed");
    let strict_url = server.url_for_host("a.test", "/sandboxed-strict");
    let flip_url = server.url_for_host("a.test", "/flip");
    let expected_tuple_origin = url::Url::parse(&plain_url)
        .unwrap()
        .origin()
        .ascii_serialization();

    // 1. Unsandboxed top-level page + iframe merging `<iframe sandbox="allow-scripts">`
    //    with response `CSP: sandbox allow-same-origin` -> union keeps BOTH `ORIGIN` and `SCRIPTS`.
    tabs.load(0, &mut [&mut tab], &plain_url);
    let child_url = server.url_for_host("a.test", "/iframe-origin-only");
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == format!("plain|{expected_tuple_origin}|ok|ok")
            && child(tabs[0], 0)
                .is_some_and(|f| tabs[0].frame_tree().url(f) == Some(child_url.as_str()))
    });
    let plain_renderer = tab.renderer_id();
    let root = tab.frame_tree().root();
    assert_eq!(tab.frame_tree().sandbox(root), F::NONE);
    let merged_child = child(&tab, 0).expect("merged iframe");
    let merged_flags = tab.frame_tree().sandbox(merged_child);
    assert!(merged_flags.contains(F::ORIGIN), "{merged_flags:?}");
    assert!(merged_flags.contains(F::SCRIPTS), "{merged_flags:?}");
    assert!(
        !tab.frame_tree()
            .origin(merged_child)
            .expect("child origin")
            .is_tuple()
    );

    // 2. Same-site navigation to top-level `CSP: sandbox allow-scripts` MUST swap into
    //    a dedicated opaque renderer process and enforce opaque origin/cookie/storage.
    tabs.load(0, &mut [&mut tab], &sandboxed_url);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        let tree = tabs[0].frame_tree();
        let children = tree.children(tree.root());
        tabs[0].title() == "sb1|null|SecurityError|SecurityError"
            && children.len() == 3
            && children.iter().all(|&f| {
                tree.url(f).is_some_and(|u| {
                    u == "about:srcdoc" || u.starts_with("data:") || u.starts_with("blob:null/")
                })
            })
    });
    let sandboxed_renderer = tab.renderer_id();
    assert_ne!(
        sandboxed_renderer, plain_renderer,
        "top-level CSP sandbox opaque document must not share renderer with unsandboxed same-site"
    );
    let root = tab.frame_tree().root();
    assert!(!tab.frame_tree().origin(root).unwrap().is_tuple());
    assert!(tab.frame_tree().sandbox(root).contains(F::ORIGIN));
    assert!(!tab.frame_tree().sandbox(root).contains(F::SCRIPTS));
    for &c in tab.frame_tree().children(root) {
        assert!(tab.frame_tree().sandbox(c).contains(F::ORIGIN));
        assert!(!tab.frame_tree().origin(c).unwrap().is_tuple());
    }

    // 3. Reloading the same CSP-sandboxed opaque page keeps its opaque `kept_site`
    //    (same opaque renderer, no unnecessary process respawn).
    tab.reload(&mut tabs.hosts);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == "sb2|null|SecurityError|SecurityError"
    });
    assert_eq!(
        tab.renderer_id(),
        sandboxed_renderer,
        "reloading a still-sandboxed opaque page reuses its opaque kept_site"
    );

    // 4. Empty `CSP: sandbox` blocks inline scripts on a top-level page.
    tabs.load(0, &mut [&mut tab], &strict_url);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == "no-script"
    });
    assert_eq!(tab.frame_tree().sandbox(tab.frame_tree().root()), F::ALL);

    // 5. Navigating away from CSP-sandboxed top-level page to `/plain` MUST clear
    //    sandbox flags (`pending_sandbox` was never polluted).
    tabs.load(0, &mut [&mut tab], &plain_url);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == format!("plain|{expected_tuple_origin}|ok|ok")
    });
    assert_eq!(tab.frame_tree().sandbox(tab.frame_tree().root()), F::NONE);
    assert!(
        tab.frame_tree()
            .origin(tab.frame_tree().root())
            .unwrap()
            .is_tuple()
    );

    // 6. Reloading `/flip` as the server flips tuple -> CSP sandbox opaque -> tuple
    //    MUST discard mismatched `kept_site` and swap renderer processes both times.
    tabs.load(0, &mut [&mut tab], &flip_url);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == format!("f1|{expected_tuple_origin}|ok|ok")
    });
    let flip_tuple_1 = tab.renderer_id();

    tab.reload(&mut tabs.hosts);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == "f2|null|SecurityError|SecurityError"
    });
    let flip_opaque = tab.renderer_id();
    assert_ne!(
        flip_opaque, flip_tuple_1,
        "reload adding CSP sandbox must discard tuple kept_site and swap to opaque renderer"
    );

    tab.reload(&mut tabs.hosts);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == format!("f3|{expected_tuple_origin}|ok|ok")
    });
    let flip_tuple_2 = tab.renderer_id();
    assert_ne!(
        flip_tuple_2, flip_opaque,
        "reload removing CSP sandbox must discard opaque kept_site and swap to tuple renderer"
    );

    tab.shutdown(&mut tabs.hosts);
}

/// A response carrying both `COOP: same-origin` and `CSP: sandbox` commits in an
/// unsandboxed popup (swapping BCG when `CSP: sandbox` makes the origin opaque),
/// while any popup opened *from* that CSP-sandboxed document (without
/// `allow-popups-to-escape-sandbox`) inherits its sandbox into `pending_sandbox`
/// and is refused a `COOP: same-origin` document with
/// `CoopSandboxedIframeCannotNavigateToCoopPage`. Navigating the first
/// CSP-sandboxed popup itself to a `COOP: same-origin` document succeeds because
/// `CSP: sandbox` does not pollute `pending_sandbox`.
#[test]
fn csp_sandbox_coop_refusal_and_bcg_swap() {
    use protocol::network::BlockedByResponseReason;

    let server = server(&[
        (
            "/coop-opener",
            ServerRoute::ok("text/html", "<title>coop-opener</title>")
                .with_header("Cross-Origin-Opener-Policy", "same-origin"),
        ),
        (
            "/coop-and-sandbox-same-origin",
            ServerRoute::ok("text/html", "<title>cs-same</title>")
                .with_header("Cross-Origin-Opener-Policy", "same-origin")
                .with_header(CSP, "sandbox allow-popups allow-scripts allow-same-origin"),
        ),
        (
            "/coop-and-sandbox-opaque",
            ServerRoute::ok("text/html", "<title>cs-opaque</title>")
                .with_header("Cross-Origin-Opener-Policy", "same-origin")
                .with_header(CSP, "sandbox allow-popups allow-scripts"),
        ),
        (
            "/sandbox-only",
            ServerRoute::ok("text/html", "<title>sandbox-only</title>")
                .with_header(CSP, "sandbox allow-popups allow-scripts"),
        ),
        (
            "/coop-only",
            ServerRoute::ok("text/html", "<title>coop-only</title>")
                .with_header("Cross-Origin-Opener-Policy", "same-origin"),
        ),
    ]);

    let mut tabs = Tabs::new();
    let partition = test_partition();
    let mut opener = tabs.tab_in(0, partition);
    tabs.load(0, &mut [&mut opener], &server.url("/coop-opener"));
    let opener_bi = opener.browsing_instance();
    let opener_token = opener
        .frame_tree()
        .local_token(opener.frame_tree().root())
        .expect("opener token");

    // 1. Opening a popup from a `COOP: same-origin` document to a same-URL-origin
    //    `COOP: same-origin` + `CSP: sandbox allow-popups allow-scripts` (opaque)
    //    response MUST commit and swap BCG (because the response's origin is opaque,
    //    not same-origin with opener), and a child popup opened *from* it inherits
    //    `pending_sandbox != NONE` and is refused a COOP page.
    let elsewhere = |path: &str| server.url(path).replace("127.0.0.1", "localhost");
    let mut popup = tabs.popup(&mut opener, opener_token, 1, "");
    popup.set_opens_windows(true);
    tabs.load(
        1,
        &mut [&mut opener, &mut popup],
        &server.url("/coop-and-sandbox-opaque"),
    );
    pump_until(
        &mut [&mut opener, &mut popup],
        &mut tabs.hosts,
        &tabs.events,
        &|tabs| tabs[1].title() == "cs-opaque",
    );
    assert_ne!(popup.browsing_instance(), opener_bi);

    let popup_token = popup
        .frame_tree()
        .local_token(popup.frame_tree().root())
        .expect("popup token");
    let mut nested = tabs.popup(&mut popup, popup_token, 2, "");
    nested.navigate(&mut tabs.hosts, elsewhere("/coop-only"));
    let (tid, error) = pump_till_refused(
        &mut [&mut opener, &mut popup, &mut nested],
        &mut tabs.hosts,
        &tabs.events,
    );
    assert_eq!(tid, Some(protocol::TabId(2)));
    assert_eq!(
        error.blocked_by_response,
        Some(BlockedByResponseReason::CoopSandboxedIframeCannotNavigateToCoopPage),
    );
    nested.shutdown(&mut tabs.hosts);
    popup.shutdown(&mut tabs.hosts);

    // 2. Same-origin `COOP: same-origin` + `CSP: sandbox ... allow-same-origin`
    //    keeps the same browsing instance (tuple origin matches), and a popup opened
    //    from it still inherits `pending_sandbox != NONE` and is refused a COOP page.
    tabs.load(
        0,
        &mut [&mut opener],
        &server.url("/coop-and-sandbox-same-origin"),
    );
    pump_until(&mut [&mut opener], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == "cs-same"
    });
    assert_eq!(opener.browsing_instance(), opener_bi);
    let opener_token = opener
        .frame_tree()
        .local_token(opener.frame_tree().root())
        .expect("opener token");
    let mut nested2 = tabs.popup(&mut opener, opener_token, 3, "");
    nested2.navigate(&mut tabs.hosts, elsewhere("/coop-only"));
    let (tid, error) = pump_till_refused(
        &mut [&mut opener, &mut nested2],
        &mut tabs.hosts,
        &tabs.events,
    );
    assert_eq!(tid, Some(protocol::TabId(3)));
    assert_eq!(
        error.blocked_by_response,
        Some(BlockedByResponseReason::CoopSandboxedIframeCannotNavigateToCoopPage),
    );
    nested2.shutdown(&mut tabs.hosts);

    // 3. Normal popup -> `CSP: sandbox` (no COOP) -> `COOP: same-origin` (no CSP sandbox)
    //    must succeed because CSP sandbox does not pollute `pending_sandbox`.
    tabs.load(0, &mut [&mut opener], &server.url("/coop-opener"));
    let opener_token = opener
        .frame_tree()
        .local_token(opener.frame_tree().root())
        .expect("opener token");
    let mut popup2 = tabs.popup(&mut opener, opener_token, 4, "");
    tabs.load(
        1,
        &mut [&mut opener, &mut popup2],
        &elsewhere("/sandbox-only"),
    );
    pump_until(
        &mut [&mut opener, &mut popup2],
        &mut tabs.hosts,
        &tabs.events,
        &|tabs| tabs[1].title() == "sandbox-only",
    );
    let bi_before = popup2.browsing_instance();
    tabs.load(1, &mut [&mut opener, &mut popup2], &elsewhere("/coop-only"));
    pump_until(
        &mut [&mut opener, &mut popup2],
        &mut tabs.hosts,
        &tabs.events,
        &|tabs| tabs[1].title() == "coop-only",
    );
    assert_ne!(popup2.browsing_instance(), bi_before);

    popup2.shutdown(&mut tabs.hosts);
    opener.shutdown(&mut tabs.hosts);
}

/// Traversing history back to an `about:blank` entry whose `kept_policy_container`
/// holds `CSP: sandbox` restores its sandbox flags through `commit_about_page`
/// even when the frame has no persistent `pending_sandbox` and no live initiator.
#[test]
fn csp_sandbox_restores_on_about_blank_history_traversal() {
    use protocol::sandbox::SandboxFlags as F;

    let server = server(&[
        (
            "/start",
            ServerRoute::ok(
                "text/html",
                "<!DOCTYPE html><script>onload = () => { location.href = 'about:blank'; };</script>",
            )
            .with_header(CSP, "sandbox allow-scripts"),
        ),
        (
            "/other",
            ServerRoute::ok("text/html", "<!DOCTYPE html><title>other</title>"),
        ),
    ]);

    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    let start_url = server.url_for_host("a.test", "/start");
    let other_url = server.url_for_host("a.test", "/other");

    tab.navigate(&mut tabs.hosts, start_url);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].frame_tree().url(tabs[0].frame_tree().root()) == Some("about:blank")
            && tabs[0]
                .frame_tree()
                .has_committed_real_load(tabs[0].frame_tree().root())
    });
    let root = tab.frame_tree().root();
    assert!(tab.frame_tree().sandbox(root).contains(F::ORIGIN));

    tabs.load(0, &mut [&mut tab], &other_url);
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == "other"
    });
    assert_eq!(tab.frame_tree().sandbox(tab.frame_tree().root()), F::NONE);

    assert!(tab.go_back(&mut tabs.hosts));
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].frame_tree().url(tabs[0].frame_tree().root()) == Some("about:blank")
    });
    let root = tab.frame_tree().root();
    assert!(
        tab.frame_tree().sandbox(root).contains(F::ORIGIN),
        "history traversal back to about:blank must restore CSP sandbox from kept_policy_container"
    );
    assert!(!tab.frame_tree().origin(root).unwrap().is_tuple());

    tab.shutdown(&mut tabs.hosts);
}

/// A top-level `CSP: sandbox allow-scripts allow-popups` page (opaque process)
/// remains its popup's one permitted sandboxed navigator across a cross-process
/// swap and after the popup clears `window.opener = null`, and may also call
/// `document.open()` on its own opaque tuple-URL document without triggering a
/// bad-message renderer termination.
#[test]
fn csp_sandbox_permitted_navigator_survives_cross_process_swap_and_opener_null() {
    let other = server(&[
        (
            "/p1",
            ServerRoute::ok(
                "text/html",
                "<!DOCTYPE html><title>p1</title>\
                 <script>window.opener = null; document.title = 'p1-disowned';</script>",
            ),
        ),
        (
            "/p2",
            ServerRoute::ok("text/html", "<!DOCTYPE html><title>p2</title>"),
        ),
    ]);
    let p1_url = other.url_for_host("b.test", "/p1");
    let p2_url = other.url_for_host("b.test", "/p2");

    let opener_html = format!(
        "<!DOCTYPE html><title>opener-init</title><script>\
           globalThis.w = window.open('{p1_url}');\
           window.addEventListener('message', e => {{\
             if (e.data === 'nav') {{\
               try {{\
                 globalThis.w.location = '{p2_url}';\
                 document.title = 'nav-ok';\
               }} catch (err) {{\
                 document.title = 'nav-err:' + err.name;\
               }}\
             }} else if (e.data === 'open-self') {{\
               document.open();\
               document.write('<title>opened-self</title>');\
               document.close();\
             }}\
           }});\
           document.title = globalThis.w ? 'opened' : 'null';\
         </script>"
    );

    let main_server = server(&[(
        "/opener",
        ServerRoute::ok("text/html", opener_html)
            .with_header(CSP, "sandbox allow-scripts allow-popups"),
    )]);

    let mut tabs = Tabs::new();
    let mut opener = tabs.tab_in(0, test_partition());
    let opener_url = main_server.url_for_host("a.test", "/opener");

    let dispatch_with_peers = |all: &mut Vec<browser::WebContents>,
                               hosts: &mut browser::RenderProcessHosts,
                               tab: Option<protocol::TabId>,
                               event: browser::ContentsEvent| {
        match event {
            browser::ContentsEvent::Renderer {
                renderer,
                local_root,
                msg,
            } => {
                let route = hosts.route(renderer, local_root, &msg);
                let check_renderer = !matches!(route, browser::Route::EveryTab);
                let ids = match route {
                    browser::Route::LocalRoot { tab, .. } => vec![tab],
                    browser::Route::Renderer(ids) => ids,
                    browser::Route::EveryTab => all.iter().map(|c| c.tab()).collect(),
                    _ => Vec::new(),
                };
                for id in ids {
                    let Some(idx) = all.iter().position(|c| c.tab() == id) else {
                        continue;
                    };
                    if check_renderer && !all[idx].has_renderer(renderer) {
                        continue;
                    }
                    let (before, rest) = all.split_at_mut(idx);
                    let (target, after) = rest.split_first_mut().unwrap();
                    let mut peers =
                        browser::Peers::new(before.iter_mut().chain(after.iter_mut()).collect());
                    target.on_renderer_message_for_root_with(
                        hosts, &mut peers, renderer, local_root, &msg,
                    );
                    let initiated_elsewhere = target.take_initiated_elsewhere();
                    for elsewhere in initiated_elsewhere {
                        let sender_renderer = elsewhere.renderer();
                        let state = before.iter().chain(after.iter()).find_map(|peer| {
                            let owner = peer.renderer_of_local(elsewhere.initiator())?;
                            (owner == sender_renderer)
                                .then(|| peer.initiator_state(elsewhere.initiator()))
                                .flatten()
                        });
                        let mut peers = browser::Peers::new(
                            before.iter_mut().chain(after.iter_mut()).collect(),
                        );
                        target.begin_initiated_elsewhere_with(hosts, &mut peers, elsewhere, state);
                    }
                }
            }
            other => {
                if let Some(id) = tab
                    && let Some(idx) = all.iter().position(|c| c.tab() == id)
                {
                    let (before, rest) = all.split_at_mut(idx);
                    let (target, after) = rest.split_first_mut().unwrap();
                    let mut peers =
                        browser::Peers::new(before.iter_mut().chain(after.iter_mut()).collect());
                    target.on_navigation_event_with(hosts, &mut peers, other);
                }
            }
        }
    };

    opener.navigate(&mut tabs.hosts, opener_url);
    let mut all = vec![opener];
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !(all.len() == 2 && all[0].title() == "opened" && all[1].title() == "p1-disowned") {
        let Ok((tab, event)) = tabs
            .events
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
        else {
            panic!(
                "timed out waiting for popup p1-disowned: tabs={}, titles={:?}",
                all.len(),
                all.iter().map(|t| t.title()).collect::<Vec<_>>()
            );
        };
        dispatch_with_peers(&mut all, &mut tabs.hosts, tab, event);
        if all.len() == 1 {
            for params in all[0].take_new_windows() {
                let popup = tabs.open_pending_window(&mut all[0], &params, 1);
                all.push(popup);
            }
        }
    }
    assert_eq!(all[0].title(), "opened");
    assert_eq!(all[1].title(), "p1-disowned");
    assert_ne!(
        all[0].renderer_id(),
        all[1].renderer_id(),
        "popup on b.test must have swapped into a different renderer process"
    );

    // Trigger `w.location = p2_url` from the sandboxed opener after `window.opener = null`.
    run_script(&mut all[0], 1, "window.postMessage('nav', '*');");
    while !(all[0].title() == "nav-ok" && all[1].title() == "p2") {
        let Ok((tab, event)) = tabs
            .events
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
        else {
            panic!(
                "timed out waiting for p2: titles={:?}",
                all.iter().map(|t| t.title()).collect::<Vec<_>>()
            );
        };
        dispatch_with_peers(&mut all, &mut tabs.hosts, tab, event);
    }
    assert_eq!(all[0].title(), "nav-ok");
    assert_eq!(all[1].title(), "p2");

    // Calling `document.open()` on the opaque CSP-sandboxed opener itself must
    // commit cleanly without killing the renderer with DocumentOpenedAtAnotherOrigin.
    run_script(&mut all[0], 2, "window.postMessage('open-self', '*');");
    while all[0].title() != "opened-self" {
        let Ok((tab, event)) = tabs
            .events
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
        else {
            panic!(
                "timed out waiting for opened-self: title={:?}, crashed={}",
                all[0].title(),
                all[0].is_crashed()
            );
        };
        dispatch_with_peers(&mut all, &mut tabs.hosts, tab, event);
    }
    assert!(!all[0].is_crashed());

    for mut tab in all {
        tab.shutdown(&mut tabs.hosts);
    }
}

/// Verifies two sandbox navigation inheritance paths:
/// 1. Navigating an iframe to a `data:` URL inherits its initiator's active
///    sandbox flags in `WebContents::begin_navigation` even after the iframe's
///    `sandbox` attribute (`pending_sandbox`) has been removed and without any
///    CSP header.
/// 2. A sandboxed `about:srcdoc` iframe (opaque origin distinct from its
///    parent) reloading itself via `location.reload()` succeeds via
///    `may_commit_srcdoc`'s self-reload rule rather than failing with an error
///    page.
#[test]
fn data_url_iframe_inherits_initiator_sandbox_and_sandboxed_srcdoc_reloads() {
    use protocol::sandbox::SandboxFlags as F;

    let server = server(&[
        (
            "/data-host",
            ServerRoute::ok(
                "text/html",
                "<!DOCTYPE html><body>\
                 <iframe id='f' sandbox='allow-scripts allow-same-origin' src='/child'></iframe>\
                 <script>\
                   window.addEventListener('message', e => {\
                     if (e.data === 'child-ready') {\
                       const f = document.getElementById('f');\
                       f.removeAttribute('sandbox');\
                       f.contentWindow.postMessage('go-data', '*');\
                     } else if (e.data === 'data-loaded') {\
                       document.title = 'DATA-DONE';\
                     } else if (e.data === 'plain-loaded') {\
                       document.title = 'PLAIN-DONE';\
                     }\
                   });\
                 </script></body>",
            ),
        ),
        (
            "/plain",
            ServerRoute::ok(
                "text/html",
                "<!DOCTYPE html><script>parent.postMessage('plain-loaded', '*');</script>",
            ),
        ),
        (
            "/child",
            ServerRoute::ok(
                "text/html",
                "<!DOCTYPE html><script>\
                   window.addEventListener('message', e => {\
                     if (e.data === 'go-data') {\
                       location.href = 'data:text/html,<script>parent.postMessage(\"data-loaded\",\"*\")<' + '/script>';\
                     }\
                   });\
                   parent.postMessage('child-ready', '*');\
                 </script>",
            ),
        ),
        (
            "/srcdoc-host",
            ServerRoute::ok(
                "text/html",
                "<!DOCTYPE html><body>\
                 <iframe id='s' sandbox='allow-scripts' srcdoc=\"<script>\
                   parent.postMessage('srcdoc-ran', '*');\
                   window.addEventListener('message', e => { if (e.data === 'reload') location.reload(); });\
                 </script>\"></iframe>\
                 <script>\
                   let count = 0;\
                   window.addEventListener('message', e => {\
                     if (e.data === 'srcdoc-ran') {\
                       count++;\
                       if (count === 1) {\
                         document.getElementById('s').contentWindow.postMessage('reload', '*');\
                       } else {\
                         document.title = 'SRCDOC-RELOADED-' + count;\
                       }\
                     }\
                   });\
                 </script></body>",
            ),
        ),
    ]);

    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());

    // 1. `data:` navigation after `removeAttribute('sandbox')` keeps initiator sandbox.
    tabs.load(
        0,
        &mut [&mut tab],
        &server.url_for_host("a.test", "/data-host"),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == "DATA-DONE"
    });
    let root = tab.frame_tree().root();
    let child = tab.frame_tree().children(root)[0];
    assert!(
        tab.frame_tree().sandbox(child).contains(F::FORMS),
        "data: child must inherit initiator's active sandbox flags even when pending_sandbox is NONE: {:?}",
        tab.frame_tree().sandbox(child)
    );
    // Navigating the same iframe to a plain HTTP URL confirms its `sandbox`
    // attribute (`pending_sandbox`) was indeed cleared before the `data:` load.
    run_script(&mut tab, 10, "document.getElementById('f').src = '/plain';");
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == "PLAIN-DONE"
    });
    let child = tab.frame_tree().children(tab.frame_tree().root())[0];
    assert_eq!(tab.frame_tree().sandbox(child), F::NONE);

    // 2. Sandboxed opaque `about:srcdoc` reloading itself must re-commit `about:srcdoc`.
    tabs.load(
        0,
        &mut [&mut tab],
        &server.url_for_host("a.test", "/srcdoc-host"),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == "SRCDOC-RELOADED-2"
    });
    let root = tab.frame_tree().root();
    let srcdoc_child = tab.frame_tree().children(root)[0];
    assert_eq!(tab.frame_tree().url(srcdoc_child), Some("about:srcdoc"));
    assert!(tab.frame_tree().sandbox(srcdoc_child).contains(F::ORIGIN));

    tab.shutdown(&mut tabs.hosts);
}

/// What a document's policies refuse on the page itself is reported as
/// a request's refusal is: an inline script, a string compiled as script
/// and a `<base>`, to `report-uri` as `application/csp-report` and to
/// `report-to`'s endpoint as `application/reports+json`, `blockedURI`
/// saying `inline`, `eval` or the URL, `'report-sample'` giving the
/// sample.
#[test]
fn inline_eval_and_base_violations_are_reported_with_their_samples() {
    use std::time::{Duration, Instant};

    let srv = server(&[
        (
            "/page",
            ServerRoute::ok(
                "text/html",
                "<script>blocked()</script>\
                 <script nonce=n>try { eval('1+1') } catch (e) {}</script>\
                 <base href=\"https://other.test/x/\">",
            )
            .with_header(
                CSP,
                "script-src 'nonce-n' 'report-sample'; base-uri 'self'; report-uri /collect-uri",
            )
            .with_header(REPORT_ONLY, "script-src 'nonce-n'; report-to ep")
            .with_header("Reporting-Endpoints", r#"ep="/collect-ep""#),
        ),
        ("/collect-uri", ServerRoute::ok("text/plain", "ok")),
        ("/collect-ep", ServerRoute::ok("text/plain", "ok")),
    ]);
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, test_partition());
    tabs.load(0, &mut [&mut tab], &srv.url("/page"));

    let bodies = |target: &str| -> Vec<(Option<String>, String)> {
        srv.requests()
            .into_iter()
            .filter(|request| request.method == "POST" && request.target == target)
            .map(|request| {
                (
                    request.header("content-type").map(str::to_owned),
                    String::from_utf8_lossy(&request.body).into_owned(),
                )
            })
            .collect()
    };
    let reported = |target: &str, wanted: &[&str]| {
        let bodies = bodies(target);
        wanted
            .iter()
            .all(|field| bodies.iter().any(|(_, body)| body.contains(field)))
    };
    let uri_wanted = [
        r#""blocked-uri":"inline""#,
        r#""script-sample":"blocked()""#,
        r#""blocked-uri":"eval""#,
        r#""script-sample":"1+1""#,
        r#""blocked-uri":"https://other.test/x/""#,
        r#""effective-directive":"base-uri""#,
    ];
    let ep_wanted = [r#""blockedURL":"inline""#, r#""blockedURL":"eval""#];
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline
        && !(reported("/collect-uri", &uri_wanted) && reported("/collect-ep", &ep_wanted))
    {
        if let Ok((tid, event)) = tabs.events.recv_timeout(Duration::from_millis(25)) {
            crate::cross_origin_opener_policy::hand_on(
                &mut [&mut tab],
                &mut tabs.hosts,
                tid,
                event,
            );
        }
    }
    let uri = bodies("/collect-uri");
    assert!(reported("/collect-uri", &uri_wanted), "{uri:?}");
    assert!(
        uri.iter()
            .all(|(kind, _)| kind.as_deref() == Some("application/csp-report")),
        "{uri:?}"
    );
    let ep = bodies("/collect-ep");
    assert!(reported("/collect-ep", &ep_wanted), "{ep:?}");
    assert!(
        ep.iter().all(
            |(kind, body)| kind.as_deref() == Some("application/reports+json")
                && body.contains(r#""disposition":"report""#)
                && body.contains(r#""sample":"""#)
        ),
        "report-only, no 'report-sample': {ep:?}"
    );
}

#[test]
fn mixed_content_enforces_subframes_ancestors_oopif_autoupgrade_forms_and_file() {
    use net::test_server::TestServer;

    let certs = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../third_party/wpt/tools/certs");
    let ca = std::fs::read(certs.join("cacert.pem")).expect("wpt ca cert");
    let leaf = std::fs::read(certs.join("web-platform.test.pem")).expect("wpt leaf cert");
    let key = std::fs::read(certs.join("web-platform.test.key")).expect("wpt leaf key");

    let https_partition = || {
        let mut params = NetworkContextParams {
            user_agent: browser::user_agent(),
            host_resolver_rules: HostMappingRules::parse(
                "MAP *.test 127.0.0.1, MAP *.localhost 127.0.0.1",
            )
            .expect("host mapping parses"),
            ..Default::default()
        };
        params.add_trust_anchors_pem(&ca).expect("ca parses");
        StoragePartition::new(&Profile::in_memory(), params).expect("partition starts")
    };

    // Valid 1x1 red PNG for verifying autoupgraded image fetches.
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
        0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    let insecure = server(&[
        ("/frame", ServerRoute::ok("text/html", "<p>insecure</p>")),
        (
            "/submit",
            ServerRoute::ok("text/html", "<title>submitted</title>"),
        ),
        (
            "/oopif-child",
            ServerRoute::ok("text/html", "<title>oopif</title>"),
        ),
        (
            "/outer-http",
            ServerRoute::ok("text/html", "<p>placeholder</p>"),
        ),
    ]);
    let insecure_frame = insecure.url_for_host("insecure.test", "/frame");
    let insecure_submit = insecure.url_for_host("insecure.test", "/submit");
    let localhost_oopif = insecure.url_for_host("a.localhost", "/oopif-child");

    let https_placeholder = TestServer::start_https(
        [
            ("/pic.png".to_owned(), ServerRoute::ok("image/png", PNG_1X1)),
            (
                "/pic-cors.png".to_owned(),
                ServerRoute::ok("image/png", PNG_1X1)
                    .with_header("Access-Control-Allow-Origin", "*"),
            ),
            (
                "/redir-insecure".to_owned(),
                ServerRoute::redirect(302, &insecure_frame),
            ),
            (
                "/mid-https".to_owned(),
                ServerRoute::ok("text/html", "<iframe srcdoc='<p>grandchild</p>'></iframe>"),
            ),
        ]
        .into_iter()
        .collect(),
        &leaf,
        &key,
    )
    .expect("https server starts");
    let https_port = url::Url::parse(&https_placeholder.url("/"))
        .unwrap()
        .port()
        .unwrap();

    // Build main HTTPS pages referencing the exact ports.
    let secure_page_html = format!(
        "<!DOCTYPE html>\
         <iframe src='{insecure_frame}'></iframe>\
         <iframe src='/redir-insecure'></iframe>\
         <img src='http://web-platform.test:{https_port}/pic.png' \
              onload=\"document.title='IMG_OK'\" onerror=\"document.title='IMG_ERR'\">"
    );
    let block_all_html = format!(
        "<!DOCTYPE html>\
         <script>\
           let imgOk = false, spvOk = false;\
           function check() {{ if (imgOk && spvOk) document.title = 'BAMC_DONE'; }}\
           document.addEventListener('securitypolicyviolation', e => {{\
             if (e.effectiveDirective === 'block-all-mixed-content') {{ spvOk = true; check(); }}\
           }});\
         </script>\
         <iframe src='{localhost_oopif}'></iframe>\
         <iframe src='/redir-insecure'></iframe>\
         <img crossorigin='anonymous' src='http://web-platform.test:{https_port}/pic-cors.png' \
              onload='imgOk = true; check();' onerror=\"document.title='CORS_IMG_ERR'\">"
    );
    let form_html = format!(
        "<!DOCTYPE html>\
         <form id='f' action='{insecure_submit}' method='GET'></form>\
         <script>document.getElementById('f').submit();</script>"
    );
    let https = TestServer::start_https(
        [
            (
                "/secure".to_owned(),
                ServerRoute::ok("text/html", secure_page_html),
            ),
            (
                "/block-all".to_owned(),
                ServerRoute::ok("text/html", block_all_html)
                    .with_header(CSP, "block-all-mixed-content; report-uri /bamc-report"),
            ),
            (
                "/bamc-report".to_owned(),
                ServerRoute::ok("text/plain", "ok"),
            ),
            ("/form".to_owned(), ServerRoute::ok("text/html", form_html)),
            (
                "/redir-insecure".to_owned(),
                ServerRoute::redirect(302, &insecure_frame),
            ),
            (
                "/mid-https".to_owned(),
                ServerRoute::ok("text/html", "<iframe srcdoc='<p>grandchild</p>'></iframe>"),
            ),
        ]
        .into_iter()
        .collect(),
        &leaf,
        &key,
    )
    .expect("main https server starts");
    let mid_https_url = https.url_for_host("web-platform.test", "/mid-https");
    let outer_http_server = server(&[(
        "/outer",
        ServerRoute::ok(
            "text/html",
            format!("<iframe src='{mid_https_url}'></iframe>"),
        ),
    )]);

    // 1. Subframe Mixed Content (direct & redirect) blocked with error page,
    // while `no-cors` `<img>` autoupgrades to HTTPS (preserving custom port) and loads.
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, https_partition());
    tabs.load(
        0,
        &mut [&mut tab],
        &https.url_for_host("web-platform.test", "/secure"),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        let t = &*tabs[0];
        let c0_opaque = child(t, 0)
            .and_then(|f| t.frame_tree().origin(f))
            .is_some_and(|o| !o.is_tuple());
        let c1_opaque = child(t, 1)
            .and_then(|f| t.frame_tree().origin(f))
            .is_some_and(|o| !o.is_tuple());
        t.title() == "IMG_OK" && c0_opaque && c1_opaque
    });
    assert!(
        https_placeholder
            .requests()
            .iter()
            .any(|r| r.target == "/pic.png"),
        "autoupgraded image must hit HTTPS server"
    );
    assert!(
        insecure.requests().iter().all(|r| r.target != "/frame"),
        "blocked mixed-content iframes must never touch insecure.test: {:?}",
        insecure.requests()
    );
    let root = tab.frame_tree().root();
    assert!(
        tab.frame_tree()
            .policy_container(root)
            .prohibits_mixed_security_contexts
    );

    // 2. Cross-origin OOPIF inherits `block-all-mixed-content` from parent;
    // per Mixed Content Level 2 §4.1/§5 `<img crossorigin="anonymous">` still
    // autoupgrades, and a blocked mixed-content iframe redirect sends a
    // `block-all-mixed-content` CSP report naming the pre-redirect original URL.
    tabs.load(
        0,
        &mut [&mut tab],
        &https.url_for_host("web-platform.test", "/block-all"),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        let t = &*tabs[0];
        let oopif_ok =
            child(t, 0).and_then(|f| t.frame_tree().url(f)) == Some(localhost_oopif.as_str());
        oopif_ok && t.title() == "BAMC_DONE"
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let report_req = loop {
        if let Some(req) = https
            .requests()
            .into_iter()
            .find(|r| r.target == "/bamc-report")
        {
            break req;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for /bamc-report CSP report: {:?}",
            https.requests()
        );
        while let Ok((id, event)) = tabs.events.try_recv() {
            crate::cross_origin_opener_policy::hand_on(&mut [&mut tab], &mut tabs.hosts, id, event);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let oopif = child(&tab, 0).expect("oopif child");
    assert!(
        tab.frame_tree()
            .policy_container(oopif)
            .insecure_requests_policy
            .blocks_all_mixed_content(),
        "cross-origin OOPIF must inherit block-all-mixed-content"
    );
    assert!(
        https_placeholder
            .requests()
            .iter()
            .any(|r| r.target == "/pic-cors.png"),
        "CORS image must autoupgrade under Mixed Content Level 2 §4.1/§5"
    );
    let report_body = String::from_utf8_lossy(&report_req.body);
    assert!(
        report_body.contains(r#""effective-directive":"block-all-mixed-content""#),
        "expected block-all-mixed-content directive in report: {report_body}"
    );
    assert!(
        report_body.contains("/redir-insecure") && !report_body.contains("insecure.test"),
        "report blocked-uri must contain pre-redirect original URL, not redirect target: {report_body}"
    );

    // 3. 3-level ancestor OR vs secure-context AND:
    // http://insecure.test -> https://web-platform.test -> about:srcdoc
    tabs.load(
        0,
        &mut [&mut tab],
        &outer_http_server.url_for_host("insecure.test", "/outer"),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        let Some(mid) = child(tabs[0], 0) else {
            return false;
        };
        let Some(&grand) = tabs[0].frame_tree().children(mid).first() else {
            return false;
        };
        tabs[0].frame_tree().url(grand) == Some("about:srcdoc")
    });
    let outer_root = tab.frame_tree().root();
    let mid = child(&tab, 0).expect("mid https frame");
    let grand = tab.frame_tree().children(mid)[0];
    assert!(
        !tab.frame_tree()
            .policy_container(outer_root)
            .prohibits_mixed_security_contexts
    );
    assert!(
        !tab.frame_tree().policy_container(mid).is_web_secure_context,
        "https child in http top-level is NOT a secure context (AND)"
    );
    assert!(
        tab.frame_tree()
            .policy_container(mid)
            .prohibits_mixed_security_contexts,
        "https child in http top-level DOES prohibit mixed contexts (OR)"
    );
    assert!(
        !tab.frame_tree()
            .policy_container(grand)
            .is_web_secure_context
    );
    assert!(
        tab.frame_tree()
            .policy_container(grand)
            .prohibits_mixed_security_contexts,
        "srcdoc grandchild under https middle frame MUST prohibit mixed contexts (OR)"
    );

    // 4. Top-level mixed form submission from HTTPS to HTTP is NOT blocked.
    tabs.load(
        0,
        &mut [&mut tab],
        &https.url_for_host("web-platform.test", "/form"),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        let root = tabs[0].frame_tree().root();
        tabs[0]
            .frame_tree()
            .url(root)
            .is_some_and(|u| u.starts_with(insecure_submit.as_str()))
    });

    // 5. Top-level `file:` page does NOT prohibit mixed security contexts.
    let tmp = std::env::temp_dir().join(format!("machopo-mixed-file-{}.html", std::process::id()));
    std::fs::write(&tmp, "<!DOCTYPE html><title>file</title>").expect("write temp file");
    let file_url = net::file_url(&tmp).expect("file url");
    tabs.load(0, &mut [&mut tab], file_url.as_str());
    let file_root = tab.frame_tree().root();
    assert!(
        !tab.frame_tree()
            .policy_container(file_root)
            .prohibits_mixed_security_contexts,
        "top-level file: document must not prohibit mixed security contexts"
    );
    let _ = std::fs::remove_file(&tmp);
}

#[test]
fn upgrade_insecure_requests_end_to_end_headers_reporting_navigations_set_oopif_sandbox_and_meta() {
    use net::test_server::TestServer;

    let certs = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../third_party/wpt/tools/certs");
    let ca = std::fs::read(certs.join("cacert.pem")).expect("wpt ca cert");
    let leaf = std::fs::read(certs.join("web-platform.test.pem")).expect("wpt leaf cert");
    let key = std::fs::read(certs.join("web-platform.test.key")).expect("wpt leaf key");

    let https_partition = || {
        let mut params = NetworkContextParams {
            user_agent: browser::user_agent(),
            host_resolver_rules: HostMappingRules::parse(
                "MAP *.test 127.0.0.1, MAP *.localhost 127.0.0.1",
            )
            .expect("host mapping parses"),
            ..Default::default()
        };
        params.add_trust_anchors_pem(&ca).expect("ca parses");
        StoragePartition::new(&Profile::in_memory(), params).expect("partition starts")
    };

    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
        0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    // Secondary HTTPS server hosting upgraded subresources and subframes.
    let https_target = TestServer::start_https(
        [
            ("/pic.png".to_owned(), ServerRoute::ok("image/png", PNG_1X1)),
            (
                "/subframe".to_owned(),
                ServerRoute::ok("text/html", "<title>SUB_UPGRADED</title>"),
            ),
        ]
        .into_iter()
        .collect(),
        &leaf,
        &key,
    )
    .expect("target https server starts");
    let target_port = url::Url::parse(&https_target.url("/"))
        .unwrap()
        .port()
        .unwrap();

    // Plain HTTP server for:
    // - third-party non-upgraded top-level destination (`outside.test`)
    // - potentially trustworthy `localhost` target (must NOT upgrade)
    let plain_http = server(&[
        (
            "/outside",
            ServerRoute::ok("text/html", "<title>STAYED_HTTP</title>"),
        ),
        (
            "/local-sub",
            ServerRoute::ok("text/html", "<title>LOCAL_HTTP</title>"),
        ),
    ]);
    let outside_http = plain_http.url_for_host("outside.test", "/outside");
    let local_http = plain_http.url_for_host("localhost", "/local-sub");
    let local_port = url::Url::parse(&plain_http.url("/"))
        .unwrap()
        .port()
        .unwrap();

    // Cross-origin HTTPS server (`www1.web-platform.test`) that navigates
    // `top.location.href` to the URL passed in `location.hash`.
    let oopif_server = TestServer::start_https(
        [(
            "/nav-top".to_owned(),
            ServerRoute::ok(
                "text/html",
                "<!DOCTYPE html><script>top.location.href = location.hash.slice(1);</script>",
            ),
        )]
        .into_iter()
        .collect(),
        &leaf,
        &key,
    )
    .expect("oopif https server starts");
    let oopif_nav_base = oopif_server.url_for_host("www1.web-platform.test", "/nav-top");

    // Primary HTTPS server hosting `web-platform.test:<main_port>`. The page
    // is done once the image has loaded too: its violation is reported before
    // its request is sent, so the three reports don't say the server has it.
    let uir_page_html = format!(
        "<!DOCTYPE html><script>\
         var seen = [];\
         function saw(what) {{\
           seen.push(what);\
           if (seen.length >= 4) document.title = 'RPTS=' + seen.sort().join('|');\
         }}\
         document.addEventListener('securitypolicyviolation', function(e) {{\
           saw(e.disposition + ':' + e.effectiveDirective + ':' + e.blockedURI);\
         }});\
         </script>\
         <img src='http://web-platform.test:{target_port}/pic.png' \
              onload=\"saw('img:load')\" onerror=\"saw('img:error')\">\
         <iframe src='http://web-platform.test:{target_port}/subframe'></iframe>\
         <iframe src='{local_http}'></iframe>"
    );
    let sandbox_host_html = format!(
        "<!DOCTYPE html><body><script>\
         var f = document.createElement('iframe');\
         f.setAttribute('sandbox', 'allow-scripts allow-top-navigation');\
         f.src = '{oopif_nav_base}#http://' + location.host + '/target-self';\
         document.body.appendChild(f);\
         </script></body>"
    );
    let outside_host_html =
        format!("<!DOCTYPE html><iframe src='{oopif_nav_base}#{outside_http}'></iframe>");
    let main_https = TestServer::start_https(
        [
            (
                "/uir-page".to_owned(),
                ServerRoute::ok("text/html", uir_page_html)
                    .with_header(
                        CSP,
                        &format!(
                            "upgrade-insecure-requests; img-src https:; frame-src https: http://localhost:{local_port}"
                        ),
                    )
                    .with_header(
                        "Content-Security-Policy-Report-Only",
                        "img-src https:; frame-src https:",
                    ),
            ),
            (
                "/sandbox-host".to_owned(),
                ServerRoute::ok("text/html", sandbox_host_html)
                    .with_header(CSP, "upgrade-insecure-requests"),
            ),
            (
                "/outside-host".to_owned(),
                ServerRoute::ok("text/html", outside_host_html)
                    .with_header(CSP, "upgrade-insecure-requests"),
            ),
            (
                "/target-self".to_owned(),
                ServerRoute::ok("text/html", "<title>SELF_UPGRADED</title>"),
            ),
            (
                "/meta".to_owned(),
                ServerRoute::ok(
                    "text/html",
                    format!(
                        "<!DOCTYPE html><head></head><body><script>\
                         var m = document.createElement('meta');\
                         m.httpEquiv = 'Content-Security-Policy';\
                         m.content = 'upgrade-insecure-requests';\
                         document.head.appendChild(m);\
                         var f = document.createElement('iframe');\
                         f.src = 'http://web-platform.test:{target_port}/subframe';\
                         document.body.appendChild(f);\
                         </script></body>"
                    ),
                ),
            ),
            (
                "/meta-form".to_owned(),
                ServerRoute::ok(
                    "text/html",
                    "<!DOCTYPE html><head>\
                     <meta http-equiv='Content-Security-Policy' content='upgrade-insecure-requests'>\
                     </head><body>\
                     <form id='f' method='GET'></form>\
                     <script>\
                     var f = document.getElementById('f');\
                     f.action = 'http://' + location.host + '/form-target';\
                     f.submit();\
                     </script></body>",
                ),
            ),
            (
                "/form-target".to_owned(),
                ServerRoute::ok("text/html", "<title>FORM_UPGRADED</title>"),
            ),
        ]
        .into_iter()
        .collect(),
        &leaf,
        &key,
    )
    .expect("main https server starts");
    let main_port = url::Url::parse(&main_https.url("/"))
        .unwrap()
        .port()
        .unwrap();

    // 1. Subresource & subframe upgrade, Upgrade-Insecure-Requests: 1 only on navigations,
    // Report-Only fires against pre-upgrade URLs, and localhost iframe stays HTTP.
    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, https_partition());
    tabs.load(
        0,
        &mut [&mut tab],
        &main_https.url_for_host("web-platform.test", "/uir-page"),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        let t = &*tabs[0];
        let c0_ok = child(t, 0).and_then(|f| t.frame_tree().url(f))
            == Some(format!("https://web-platform.test:{target_port}/subframe").as_str());
        let c1_ok = child(t, 1).and_then(|f| t.frame_tree().url(f)) == Some(local_http.as_str());
        t.title().starts_with("RPTS=") && c0_ok && c1_ok
    });
    let title = tab.title().to_owned();
    assert!(
        title.contains(&format!(
            "report:img-src:http://web-platform.test:{target_port}/pic.png"
        )),
        "missing Report-Only img violation with pre-upgrade URL: {title}"
    );
    assert!(
        title.contains(&format!(
            "report:frame-src:http://web-platform.test:{target_port}"
        )),
        "missing Report-Only frame violation with pre-upgrade URL: {title}"
    );
    assert!(
        title.contains("img:load"),
        "the upgraded image must load: {title}"
    );
    assert!(
        main_https
            .requests()
            .iter()
            .any(|r| r.target == "/uir-page" && r.header("upgrade-insecure-requests") == Some("1")),
        "top-level navigation must send Upgrade-Insecure-Requests: 1"
    );
    assert!(
        https_target
            .requests()
            .iter()
            .any(|r| r.target == "/subframe" && r.header("upgrade-insecure-requests") == Some("1")),
        "iframe navigation must send Upgrade-Insecure-Requests: 1"
    );
    assert!(
        https_target
            .requests()
            .iter()
            .any(|r| r.target == "/pic.png" && r.header("upgrade-insecure-requests").is_none()),
        "subresource image must NOT send Upgrade-Insecure-Requests"
    );

    // 2. Sandboxed cross-origin OOPIF (`www1.web-platform.test`, opaque origin) inherits
    // parent's `upgrade_insecure_navigations_set` (`web-platform.test:<main_port>`) and
    // upgrades top-level navigation to `https://web-platform.test:<main_port>/target-self`.
    tabs.load(
        0,
        &mut [&mut tab],
        &main_https.url_for_host("web-platform.test", "/sandbox-host"),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == "SELF_UPGRADED"
    });
    assert_eq!(
        tab.frame_tree().url(tab.frame_tree().root()),
        Some(format!("https://web-platform.test:{main_port}/target-self").as_str()),
        "sandboxed cross-origin OOPIF must upgrade top-level nav to host in parent's navigations set"
    );

    // 3. Cross-origin OOPIF navigating top-level to host OUTSIDE set stays HTTP.
    tabs.load(
        0,
        &mut [&mut tab],
        &main_https.url_for_host("web-platform.test", "/outside-host"),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == "STAYED_HTTP"
    });
    assert_eq!(
        tab.frame_tree().url(tab.frame_tree().root()),
        Some(outside_http.as_str()),
        "top-level navigation to host outside upgrade_insecure_navigations_set must stay HTTP"
    );

    // 4. Dynamic `<meta http-equiv="Content-Security-Policy" content="upgrade-insecure-requests">`
    // updates parent's `upgrade_insecure_navigations_set` and upgrades subsequent child iframe.
    tabs.load(
        0,
        &mut [&mut tab],
        &main_https.url_for_host("web-platform.test", "/meta"),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        child(tabs[0], 0).and_then(|f| tabs[0].frame_tree().url(f))
            == Some(format!("https://web-platform.test:{target_port}/subframe").as_str())
    });
    let meta_root = tab.frame_tree().root();
    assert!(
        tab.frame_tree()
            .policy_container(meta_root)
            .insecure_requests_policy
            .upgrades_insecure_requests()
    );
    assert!(
        !tab.frame_tree()
            .policy_container(meta_root)
            .upgrade_insecure_navigations_set
            .is_empty(),
        "dynamic <meta> must record document host in upgrade_insecure_navigations_set"
    );

    // 5. `<meta>` UIR upgrades top-level `<form action="http://...">` targeting host in set.
    tabs.load(
        0,
        &mut [&mut tab],
        &main_https.url_for_host("web-platform.test", "/meta-form"),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == "FORM_UPGRADED"
    });
    assert_eq!(
        tab.frame_tree().url(tab.frame_tree().root()),
        Some(format!("https://web-platform.test:{main_port}/form-target?").as_str()).or_else(
            || tab.frame_tree().url(tab.frame_tree().root()).filter(|u| {
                u.starts_with(&format!(
                    "https://web-platform.test:{main_port}/form-target"
                ))
            })
        ),
        "form targeting host in upgrade_insecure_navigations_set must upgrade to HTTPS"
    );
}
