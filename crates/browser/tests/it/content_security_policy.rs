//! A document's Content Security Policies in the browser's policy
//! container, end to end: what a response's headers give it, what the
//! documents of local schemes inherit, and what the browser does with more
//! than a document carries.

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
