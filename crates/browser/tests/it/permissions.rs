//! The permissions the browser tells documents of
//! (`navigator.permissions.query()`): what each frame of a page with
//! out-of-process iframes finds, and who hears of a change;
//! `BadMessageReason::InvalidPermissionQuery` on a forged token.

use browser::{
    BadMessageReason, HostMappingRules, NetworkContextParams, PermissionChange, PermissionName,
    PermissionState, Profile, Site, StorageAccessDecision, StoragePartition,
};
use net::test_server::Route;
use protocol::LocalFrameToken;
use protocol::renderer::RendererHostMsg;
use url::Url;

use crate::fake_renderer::FakeRenderer;
use crate::navigation::{TIMEOUT, server};
use crate::site_per_process::{OopifTab, in_process_launcher};

fn localhost_partition() -> StoragePartition {
    StoragePartition::new(
        &Profile::in_memory(),
        NetworkContextParams {
            user_agent: browser::user_agent(),
            host_resolver_rules: HostMappingRules::parse("MAP *.localhost 127.0.0.1")
                .expect("host mapping parses"),
            ..Default::default()
        },
    )
    .expect("storage partition starts")
}

/// Asks for both permissions, and tells what it finds and hears by `say`.
const ASK: &str = "for (const name of ['storage-access', 'screen-wake-lock']) \
    navigator.permissions.query({ name }).then(status => { \
        status.onchange = () => say(name + ' became ' + status.state); \
        say(name + ' ' + status.state); });";

/// The next `count` things the page's frames said, sorted: frames of other
/// processes say theirs in no order.
fn said(tab: &mut OopifTab, count: usize) -> Vec<String> {
    tab.wait_for(|tab| {
        tab.contents
            .title()
            .parse::<usize>()
            .is_ok_and(|said| said >= count)
    });
    let said =
        tab.eval_main("(() => { document.title = '0'; return said.splice(0).sort().join(); })()");
    tab.wait_for(|tab| tab.contents.title() == "0");
    said.as_str()
        .expect("a string")
        .split(',')
        .map(str::to_owned)
        .collect()
}

#[test]
fn each_frame_finds_its_own_and_hears_of_its_changes() {
    let child = format!(
        "<!DOCTYPE html><script>const say = what => parent.postMessage(location.search.slice(1) + ' ' + what, '*'); {ASK}</script>"
    );
    let top = format!(
        "<!DOCTYPE html><title>0</title><body><script>var said = []; \
         const say = what => {{ said.push(what); document.title = said.length; }}; \
         onmessage = e => say(e.data); \
         {{ const say = what => window.postMessage('top ' + what, '*'); {ASK} }} \
         for (const [name, host, allow] of [['b1', 'b', 1], ['b2', 'b', 1], ['c', 'c', 1], ['same', 'a', 1], ['kept', 'b', 0]]) {{ \
             const f = document.createElement('iframe'); if (allow) f.allow = 'screen-wake-lock'; \
             f.src = `http://${{host}}.localhost:${{location.port}}/child?${{name}}`; document.body.append(f); }}</script>"
    );
    let srv = server(&[
        ("/top", Route::ok("text/html", top)),
        ("/child", Route::ok("text/html", child)),
    ]);
    let partition = localhost_partition();
    let settings = partition.content_settings().clone();
    let mut tab = OopifTab::start_with_partition(in_process_launcher(), partition);
    tab.navigate(srv.url_for_host("a.localhost", "/top"));

    // `kept` may not have the lock: its parent's policy says so.
    assert_eq!(
        said(&mut tab, 12),
        [
            "b1 screen-wake-lock granted",
            "b1 storage-access prompt",
            "b2 screen-wake-lock granted",
            "b2 storage-access prompt",
            "c screen-wake-lock granted",
            "c storage-access prompt",
            "kept screen-wake-lock denied",
            "kept storage-access prompt",
            "same screen-wake-lock granted",
            "same storage-access prompt",
            "top screen-wake-lock granted",
            "top storage-access granted",
        ]
    );

    let origin = |host: &str| {
        Url::parse(&srv.url_for_host(host, "/"))
            .expect("a URL")
            .origin()
    };
    let site = |host: &str| Site::of(&origin(host));
    let storage_access = |embedded: &str, top: &str| PermissionChange::StorageAccess {
        embedded_site: site(embedded),
        top_level_site: site(top),
    };
    let decide = |decision| {
        settings.set_storage_access(&site("b.localhost"), &site("a.localhost"), decision);
    };
    let lock = |tab: &OopifTab, host: &str, state| {
        let origin = origin(host);
        assert!(settings.override_permission(PermissionName::ScreenWakeLock, &origin, state));
        tab.contents.permission_changed(&PermissionChange::Origin(
            PermissionName::ScreenWakeLock,
            origin,
        ));
    };

    // Allowed: that site's frames alone hear.
    decide(StorageAccessDecision::Allow);
    tab.contents
        .permission_changed(&storage_access("b.localhost", "a.localhost"));
    // Heard after, by every process: nothing else was said before it.
    lock(&tab, "a.localhost", PermissionState::Denied);
    lock(&tab, "b.localhost", PermissionState::Denied);
    lock(&tab, "c.localhost", PermissionState::Prompt);
    assert_eq!(
        said(&mut tab, 8),
        [
            "b1 screen-wake-lock became denied",
            "b1 storage-access became granted",
            "b2 screen-wake-lock became denied",
            "b2 storage-access became granted",
            "c screen-wake-lock became prompt",
            "kept storage-access became granted",
            "same screen-wake-lock became denied",
            "top screen-wake-lock became denied",
        ]
    );

    // The same site's under another top-level one isn't this tab's.
    decide(StorageAccessDecision::Prompt);
    tab.contents
        .permission_changed(&storage_access("b.localhost", "c.localhost"));
    lock(&tab, "b.localhost", PermissionState::Prompt);
    assert_eq!(
        said(&mut tab, 2),
        [
            "b1 screen-wake-lock became prompt",
            "b2 screen-wake-lock became prompt",
        ]
    );

    // Refused by the user: told as if it never was asked.
    decide(StorageAccessDecision::Deny);
    tab.contents
        .permission_changed(&storage_access("b.localhost", "a.localhost"));
    assert_eq!(
        said(&mut tab, 3),
        [
            "b1 storage-access became prompt",
            "b2 storage-access became prompt",
            "kept storage-access became prompt",
        ]
    );

    // Everything back as it was.
    settings.clear_permission_overrides();
    tab.contents.permission_changed(&PermissionChange::All);
    assert_eq!(
        said(&mut tab, 5),
        [
            "b1 screen-wake-lock became granted",
            "b2 screen-wake-lock became granted",
            "c screen-wake-lock became granted",
            "same screen-wake-lock became granted",
            "top screen-wake-lock became granted",
        ]
    );
    tab.shutdown();
}

#[test]
fn a_query_for_a_frame_that_isn_t_there_ends_its_renderer() {
    let srv = server(&[("/page", Route::ok("text/html", "<p>hi</p>"))]);
    let mut renderer = FakeRenderer::new(localhost_partition());
    renderer
        .commit(&srv.url_for_host("a.localhost", "/page"), TIMEOUT)
        .expect("commits");
    renderer.send(RendererHostMsg::QueryPermission {
        request_id: 1,
        frame: LocalFrameToken([0xCC; 16]),
        name: PermissionName::StorageAccess,
    });
    assert_eq!(
        renderer.refused,
        vec![BadMessageReason::InvalidPermissionQuery]
    );
    assert!(renderer.web_contents.is_crashed());
    renderer.shutdown();
}
