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
