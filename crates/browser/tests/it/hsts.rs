//! Browser-level HSTS navigation tests: verifying that a top-level navigation
//! upgraded via a synthetic `307 Internal Redirect` commits at the `https://`
//! URL, and that a failed TLS handshake after an HSTS upgrade commits its error
//! page at the upgraded `https://` URL rather than the stale `http://` URL.

use browser::{NetworkContextParams, Profile, StoragePartition};
use net::HostMappingRules;
use net::test_server::{Route, TestServer};
use url::Url;

use crate::cross_origin_opener_policy::{Tabs, pump_until};

fn wpt_cert(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../third_party/wpt/tools/certs")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

#[test]
fn hsts_navigation_upgrades_url_and_failed_tls_error_page_shows_https_url() {
    let ca = wpt_cert("cacert.pem");
    let leaf = wpt_cert("web-platform.test.pem");
    let key = wpt_cert("web-platform.test.key");

    let https = TestServer::start_https(
        [
            (
                "/enable".to_owned(),
                Route::ok("text/html", "<!DOCTYPE html><title>HSTS_SET</title>")
                    .with_header("Strict-Transport-Security", "max-age=3600"),
            ),
            (
                "/upgraded".to_owned(),
                Route::ok("text/html", "<!DOCTYPE html><title>HSTS_UPGRADED</title>"),
            ),
        ]
        .into_iter()
        .collect(),
        &leaf,
        &key,
    )
    .expect("https server starts");
    let https_port = Url::parse(&https.url("/")).unwrap().port().unwrap();

    // Non-TLS TCP listener that records the first wire byte and immediately
    // replies with plain HTTP bytes so a TLS handshake fails right away without
    // an HTTP response.
    let tls_fail_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind listener");
    let tls_fail_port = tls_fail_listener.local_addr().expect("addr").port();
    let (first_byte_tx, first_byte_rx) = std::sync::mpsc::channel::<u8>();
    std::thread::spawn(move || {
        use std::io::{Read as _, Write as _};
        if let Ok((mut stream, _)) = tls_fail_listener.accept() {
            let mut buf = [0u8; 1];
            if stream.read_exact(&mut buf).is_ok() {
                let _ = first_byte_tx.send(buf[0]);
            }
            let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
        }
    });

    let mut params = NetworkContextParams {
        user_agent: browser::user_agent(),
        host_resolver_rules: HostMappingRules::parse("MAP *.test 127.0.0.1").unwrap(),
        ..Default::default()
    };
    params.add_trust_anchors_pem(&ca).expect("ca parses");
    let partition = StoragePartition::new(&Profile::in_memory(), params).expect("partition starts");

    let mut tabs = Tabs::new();
    let mut tab = tabs.tab_in(0, partition);

    // 1. Prime HSTS over valid HTTPS.
    tabs.load(
        0,
        &mut [&mut tab],
        &https.url_for_host("web-platform.test", "/enable"),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == "HSTS_SET"
    });

    // 2. Navigating to `http://web-platform.test:{https_port}/upgraded`
    // upgrades via synthetic 307 and commits at the `https://` URL.
    let expected_upgraded = format!("https://web-platform.test:{https_port}/upgraded");
    tab.navigate(
        &mut tabs.hosts,
        format!("http://web-platform.test:{https_port}/upgraded"),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        tabs[0].title() == "HSTS_UPGRADED"
    });
    assert_eq!(
        tab.frame_tree().url(tab.frame_tree().root()),
        Some(expected_upgraded.as_str())
    );
    assert_eq!(tab.visible_url(), Some(expected_upgraded.as_str()));

    // 3. Navigating to `http://web-platform.test:{tls_fail_port}/fail-tls`
    // upgrades to `https://web-platform.test:{tls_fail_port}/fail-tls`, fails
    // TLS without a response, and commits its error page at the `https://` URL.
    let expected_error_url = format!("https://web-platform.test:{tls_fail_port}/fail-tls");
    tab.navigate(
        &mut tabs.hosts,
        format!("http://web-platform.test:{tls_fail_port}/fail-tls"),
    );
    pump_until(&mut [&mut tab], &mut tabs.hosts, &tabs.events, &|tabs| {
        let root = tabs[0].frame_tree().root();
        tabs[0].frame_tree().url(root) == Some(expected_error_url.as_str())
    });
    assert_eq!(
        tab.frame_tree().url(tab.frame_tree().root()),
        Some(expected_error_url.as_str())
    );
    assert_eq!(tab.visible_url(), Some(expected_error_url.as_str()));
    assert_eq!(
        first_byte_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("listener saw connection"),
        0x16,
        "HSTS must initiate a TLS ClientHello (0x16), never plaintext HTTP"
    );
}
