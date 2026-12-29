//! Browser-side Storage Access API & third-party cookie grant end-to-end
//! tests across real OOPIFs (`a.localhost`, `b.localhost`, `c.localhost`):
//! - First-party default access vs. cross-site OOPIF default denial.
//! - Headless fail-closed default when prompts are disabled vs. interactive
//!   `ContentsEvent::StorageAccessPrompt` (`Dismiss`, `Allow`, `Deny`,
//!   coalescing, and transient activation consumption).
//! - Sibling OOPIF isolation (no auto-inherit) + gestureless grant once
//!   `ContentSettings` holds `Allow`.
//! - Live revocation via `ContentSettings` + `revoke_storage_access_for_site`.
//! - Same-origin self-navigation / reload inheritance, Dedicated Worker
//!   inheritance, and cross-origin navigation clearing.
//! - `A -> B -> A` nested OOPIF, sandboxed iframes with/without
//!   `allow-storage-access-by-user-activation`, and `Activate-Storage-Access: load`.
//! - `BadMessageReason::InvalidStorageAccessRequest` on forged tokens vs.
//!   harmless retired tokens, plus browser-side sandbox re-verification.

use browser::{
    BadMessageReason, HostMappingRules, NetworkContextParams, PermissionChange, Profile,
    StorageAccessDecision, StorageAccessPromptResponse, StoragePartition,
};
use net::test_server::{Route, TestServer};
use protocol::LocalFrameToken;
use protocol::input::{InputEvent, KeyboardEvent, Modifiers};
use protocol::renderer::RendererHostMsg;
use protocol::sandbox::SandboxFlags;
use site::Site;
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

pub(crate) fn key_char(ch: &str) -> [InputEvent; 2] {
    let code_pt = u16::try_from(ch.chars().next().unwrap() as u32).unwrap();
    [
        InputEvent::Key(KeyboardEvent {
            down: true,
            key: ch.to_owned(),
            code: format!("Key{}", ch.to_ascii_uppercase()),
            text: ch.to_owned(),
            location: 0,
            key_code: code_pt,
            repeat: false,
            modifiers: Modifiers::NONE,
            clipboard_token: None,
            mac_shortcuts: cfg!(target_os = "macos"),
        }),
        InputEvent::Key(KeyboardEvent {
            down: false,
            key: ch.to_owned(),
            code: format!("Key{}", ch.to_ascii_uppercase()),
            text: String::new(),
            location: 0,
            key_code: code_pt,
            repeat: false,
            modifiers: Modifiers::NONE,
            clipboard_token: None,
            mac_shortcuts: cfg!(target_os = "macos"),
        }),
    ]
}

fn last_header(srv: &TestServer, target: &str, name: &str) -> Option<String> {
    srv.requests()
        .into_iter()
        .rfind(|r| r.target == target)
        .and_then(|r| r.header(name).map(str::to_owned))
}

fn reset_idle(tab: &mut OopifTab) {
    tab.eval_main("window.__reply = null; document.title = 'idle'; 0");
    tab.wait_for(|tab| tab.contents.title() == "idle");
}

fn send_cmd_and_wait(tab: &mut OopifTab, iframe_id: &str, cmd: &str) -> String {
    reset_idle(tab);
    tab.eval_main(&format!(
        "document.getElementById('{iframe_id}').contentWindow.postMessage('{cmd}', '*'); 0"
    ));
    tab.wait_for(|tab| {
        // Poll via title / message handler in main frame.
        tab.contents.title().starts_with("reply:")
    });
    let reply = tab
        .eval_main("window.__reply")
        .as_str()
        .unwrap_or("")
        .to_owned();
    reset_idle(tab);
    reply
}

#[test]
fn first_party_and_cross_site_oopif_prompt_grant_cookies_and_revocation() {
    let srv = server(&[
        (
            "/seed-b",
            Route::ok("text/html", "<title>seeded</title>")
                .with_header("Set-Cookie", "none_c=1; Path=/; Secure; SameSite=None")
                .with_header("Set-Cookie", "lax_c=2; Path=/; Secure; SameSite=Lax"),
        ),
        ("/echo", Route::ok("text/plain", "ok")),
        (
            "/child",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><script>
function reply(v) { parent.postMessage('reply:' + v, '*'); }
window.addEventListener('message', async (e) => {
    const cmd = e.data;
    if (cmd === 'status') {
        const has = await document.hasStorageAccess();
        await fetch('/echo?tag=s', { credentials: 'include' });
        reply(has + '|' + navigator.cookieEnabled + '|' + document.cookie);
    } else if (cmd === 'request') {
        try {
            await document.requestStorageAccess();
            reply('ok');
        } catch (err) {
            reply('err:' + err.name);
        }
    } else if (cmd === 'arm-gesture') {
        window.__armed = true;
        reply('armed');
    }
});
window.addEventListener('keydown', async () => {
    if (!window.__armed) return;
    window.__armed = false;
    try {
        await document.requestStorageAccess();
        reply('gesture-ok');
    } catch (err) {
        reply('gesture-err:' + err.name);
    }
});
</script>"#,
            ),
        ),
        (
            "/top",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><title>top-ready</title><script>
window.__reply = null;
window.addEventListener('message', (e) => {
    if (typeof e.data === 'string' && e.data.startsWith('reply:')) {
        window.__reply = e.data.slice(6);
        document.title = e.data;
    }
});
</script>
<iframe id="f1"></iframe>
<iframe id="f2"></iframe>"#,
            ),
        ),
    ]);

    let partition = localhost_partition();
    let mut tab = OopifTab::start_with_partition(in_process_launcher(), partition.clone());

    // 1. Seed SameSite=None and SameSite=Lax cookies on b.localhost as first-party.
    tab.navigate(srv.url_for_host("b.localhost", "/seed-b"));
    tab.wait_for(|tab| tab.contents.title() == "seeded");

    // 2. Load top-level a.localhost; top-level hasStorageAccess & requestStorageAccess succeed.
    tab.navigate(srv.url_for_host("a.localhost", "/top"));
    tab.wait_for(|tab| {
        tab.contents.title() == "top-ready"
            && tab
                .contents
                .frame_tree()
                .children(tab.contents.frame_tree().root())
                .len()
                == 2
    });
    tab.eval_main(
        "window.__topRes = ''; (async () => { const h = await document.hasStorageAccess(); await document.requestStorageAccess(); window.__topRes = 'top:' + h; document.title = window.__topRes; })(); 0",
    );
    tab.wait_for(|tab| tab.contents.title() == "top:true");
    tab.eval_main("document.title = 'idle'; 0");

    // 3. Load f1 & f2 as cross-site OOPIFs on b.localhost.
    let child_url = srv.url_for_host("b.localhost", "/child");
    tab.eval_main(&format!(
        "document.getElementById('f1').src = '{child_url}'; document.getElementById('f2').src = '{child_url}'; 0"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        let root = tree.root();
        let kids = tree.children(root);
        kids.len() == 2
            && kids
                .iter()
                .all(|&c| tree.url(c) == Some(child_url.as_str()) && !tree.has_speculative(c))
            && !tab.contents.has_pending_subframe_loads()
    });
    let root = tab.contents.frame_tree().root();
    let f1 = tab.contents.frame_tree().children(root)[0];
    let f2 = tab.contents.frame_tree().children(root)[1];
    assert_ne!(
        tab.contents.frame_tree().renderer_id(root),
        tab.contents.frame_tree().renderer_id(f1),
        "b.localhost must run out-of-process from a.localhost"
    );

    // 4. Initial cross-site OOPIF state: no storage access, no cookies, cookieEnabled false.
    assert_eq!(send_cmd_and_wait(&mut tab, "f1", "status"), "false|false|");
    assert_eq!(
        last_header(&srv, "/echo?tag=s", "sec-fetch-storage-access").as_deref(),
        Some("none")
    );
    assert_eq!(last_header(&srv, "/echo?tag=s", "cookie"), None);

    // 5. Without user activation: rejects NotAllowedError, no prompt emitted.
    assert_eq!(
        send_cmd_and_wait(&mut tab, "f1", "request"),
        "err:NotAllowedError"
    );
    assert!(tab.storage_access_prompts.is_empty());

    // 6. With user activation while prompt_enabled == false (headless): fails closed.
    assert_eq!(send_cmd_and_wait(&mut tab, "f1", "arm-gesture"), "armed");
    tab.eval_main("document.getElementById('f1').focus(); 0");
    tab.wait_for(|tab| tab.contents.focused_frame() == f1);
    for ev in key_char("a") {
        tab.contents.forward_input_event(ev);
    }
    tab.wait_for(|tab| tab.contents.title().starts_with("reply:"));
    assert_eq!(
        tab.eval_main("window.__reply").as_str(),
        Some("gesture-err:NotAllowedError")
    );
    reset_idle(&mut tab);
    assert!(tab.storage_access_prompts.is_empty());

    // 7. Enable interactive prompts: sibling f2 (no user activation) still
    //    rejects NotAllowedError without emitting a prompt; on f1 with gesture,
    //    Dismiss rejects once without persisting Deny.
    tab.contents.set_storage_access_prompt_enabled(true);
    assert_eq!(
        send_cmd_and_wait(&mut tab, "f2", "request"),
        "err:NotAllowedError"
    );
    assert!(tab.storage_access_prompts.is_empty());
    assert_eq!(send_cmd_and_wait(&mut tab, "f1", "arm-gesture"), "armed");
    for ev in key_char("b") {
        tab.contents.forward_input_event(ev);
    }
    tab.wait_for(|tab| tab.storage_access_prompts.len() == 1);
    assert_eq!(
        tab.storage_access_prompts[0],
        (
            "http://b.localhost".to_owned(),
            "http://a.localhost".to_owned()
        )
    );
    assert_eq!(
        tab.contents
            .respond_storage_access_prompt(&tab.hosts, StorageAccessPromptResponse::Dismiss),
        None
    );
    tab.wait_for(|tab| tab.contents.title().starts_with("reply:"));
    assert_eq!(
        tab.eval_main("window.__reply").as_str(),
        Some("gesture-err:NotAllowedError")
    );
    reset_idle(&mut tab);
    let b_site = Site::of_url(&Url::parse("http://b.localhost").unwrap());
    let a_site = Site::of_url(&Url::parse("http://a.localhost").unwrap());
    assert_eq!(
        partition
            .content_settings()
            .storage_access_decision(&b_site, &a_site),
        StorageAccessDecision::Prompt
    );

    // 8. Re-prompt and click Allow -> resolves, persists 30-day Allow, unlocks cookies!
    assert_eq!(send_cmd_and_wait(&mut tab, "f1", "arm-gesture"), "armed");
    for ev in key_char("c") {
        tab.contents.forward_input_event(ev);
    }
    tab.wait_for(|tab| tab.storage_access_prompts.len() == 2);
    assert_eq!(
        tab.contents
            .respond_storage_access_prompt(&tab.hosts, StorageAccessPromptResponse::Allow),
        Some(PermissionChange::StorageAccess {
            embedded_site: b_site.clone(),
            top_level_site: a_site.clone(),
        })
    );
    tab.wait_for(|tab| tab.contents.title().starts_with("reply:"));
    assert_eq!(tab.eval_main("window.__reply").as_str(), Some("gesture-ok"));
    reset_idle(&mut tab);
    assert_eq!(
        partition
            .content_settings()
            .storage_access_decision(&b_site, &a_site),
        StorageAccessDecision::Allow
    );

    // f1 now has storage access, cookieEnabled=true, and ONLY SameSite=None cookie.
    assert_eq!(
        send_cmd_and_wait(&mut tab, "f1", "status"),
        "true|true|none_c=1"
    );
    assert_eq!(
        last_header(&srv, "/echo?tag=s", "sec-fetch-storage-access").as_deref(),
        Some("active")
    );
    assert_eq!(
        last_header(&srv, "/echo?tag=s", "cookie").as_deref(),
        Some("none_c=1")
    );

    // 9. Sibling f2 does NOT auto-inherit, but resolves requestStorageAccess()
    //    WITHOUT a user gesture because ContentSettings already holds Allow!
    assert!(!tab.contents.frame_tree().has_storage_access(f2));
    assert_eq!(send_cmd_and_wait(&mut tab, "f2", "status"), "false|false|");
    assert_eq!(
        last_header(&srv, "/echo?tag=s", "sec-fetch-storage-access").as_deref(),
        Some("inactive")
    );
    assert_eq!(send_cmd_and_wait(&mut tab, "f2", "request"), "ok");
    assert!(tab.contents.frame_tree().has_storage_access(f2));
    assert_eq!(
        send_cmd_and_wait(&mut tab, "f2", "status"),
        "true|true|none_c=1"
    );

    // 10. Revoking to Deny takes effect immediately on both f1 and f2.
    partition
        .content_settings()
        .set_storage_access(&b_site, &a_site, StorageAccessDecision::Deny);
    tab.contents
        .revoke_storage_access_for_site(&tab.hosts, &b_site, &a_site);
    assert_eq!(send_cmd_and_wait(&mut tab, "f1", "status"), "false|false|");
    assert_eq!(
        last_header(&srv, "/echo?tag=s", "sec-fetch-storage-access").as_deref(),
        Some("none")
    );
    assert_eq!(last_header(&srv, "/echo?tag=s", "cookie"), None);
    // Denied site rejects even with gesture, without prompting again.
    assert_eq!(send_cmd_and_wait(&mut tab, "f1", "arm-gesture"), "armed");
    for ev in key_char("d") {
        tab.contents.forward_input_event(ev);
    }
    tab.wait_for(|tab| tab.contents.title().starts_with("reply:"));
    assert_eq!(
        tab.eval_main("window.__reply").as_str(),
        Some("gesture-err:NotAllowedError")
    );
    assert_eq!(tab.storage_access_prompts.len(), 2);

    // 11. Re-granting in ContentSettings must NOT silently resurrect f1's
    //     revoked LoaderParams activation until f1 explicitly requests again.
    partition
        .content_settings()
        .set_storage_access(&b_site, &a_site, StorageAccessDecision::Allow);
    assert_eq!(send_cmd_and_wait(&mut tab, "f1", "status"), "false|false|");
    assert_eq!(
        last_header(&srv, "/echo?tag=s", "sec-fetch-storage-access").as_deref(),
        Some("inactive")
    );
    assert_eq!(last_header(&srv, "/echo?tag=s", "cookie"), None);

    tab.shutdown();
}

#[test]
fn same_origin_self_navigation_dedicated_worker_and_cross_origin_clear() {
    let srv = server(&[
        (
            "/seed-b",
            Route::ok("text/html", "<title>seeded</title>")
                .with_header("Set-Cookie", "none_c=1; Path=/; Secure; SameSite=None"),
        ),
        ("/worker-echo", Route::ok("text/plain", "worker-ok")),
        (
            "/worker.js",
            Route::ok(
                "text/javascript",
                r#"
                fetch('/worker-echo', { credentials: 'include' })
                    .then(() => postMessage('worker-done'))
                    .catch((e) => postMessage('worker-err:' + e));
                "#,
            ),
        ),
        (
            "/page1",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><script>
window.addEventListener('message', async (e) => {
    if (e.data === 'activate-and-worker') {
        await document.requestStorageAccess();
        const w = new Worker('/worker.js');
        w.onmessage = (ev) => parent.postMessage('reply:' + ev.data, '*');
    } else if (e.data === 'nav-same') {
        location.href = '/page2';
    }
});
</script>"#,
            ),
        ),
        (
            "/page2",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><script>
(async () => {
    const has = await document.hasStorageAccess();
    parent.postMessage('reply:page2:' + has + '|' + document.cookie, '*');
})();
window.addEventListener('message', (e) => {
    if (typeof e.data === 'string' && e.data.startsWith('nav:')) {
        location.href = e.data.slice(4);
    }
});
</script>"#,
            ),
        ),
        (
            "/cross-other",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><script>
(async () => {
    const has = await document.hasStorageAccess();
    parent.postMessage('reply:cross:' + has, '*');
})();
</script>"#,
            ),
        ),
        (
            "/top",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><title>top-ready</title><script>
window.__reply = null;
window.addEventListener('message', (e) => {
    if (typeof e.data === 'string' && e.data.startsWith('reply:')) {
        window.__reply = e.data.slice(6);
        document.title = e.data;
    }
});
</script><iframe id="f1"></iframe>"#,
            ),
        ),
    ]);

    let partition = localhost_partition();
    let b_site = Site::of_url(&Url::parse("http://b.localhost").unwrap());
    let a_site = Site::of_url(&Url::parse("http://a.localhost").unwrap());
    partition
        .content_settings()
        .set_storage_access(&b_site, &a_site, StorageAccessDecision::Allow);

    let mut tab = OopifTab::start_with_partition(in_process_launcher(), partition);
    tab.navigate(srv.url_for_host("b.localhost", "/seed-b"));
    tab.wait_for(|tab| tab.contents.title() == "seeded");

    tab.navigate(srv.url_for_host("a.localhost", "/top"));
    tab.wait_for(|tab| tab.contents.title() == "top-ready");

    let page1_url = srv.url_for_host("b.localhost", "/page1");
    tab.eval_main(&format!(
        "document.getElementById('f1').src = '{page1_url}'; 0"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        let kids = tree.children(tree.root());
        kids.len() == 1
            && tree.url(kids[0]) == Some(page1_url.as_str())
            && !tree.has_speculative(kids[0])
            && !tab.contents.has_pending_subframe_loads()
    });

    // 1. Activate and spawn a Dedicated Worker -> worker inherits storage access!
    assert_eq!(
        send_cmd_and_wait(&mut tab, "f1", "activate-and-worker"),
        "worker-done"
    );
    assert_eq!(
        last_header(&srv, "/worker-echo", "sec-fetch-storage-access").as_deref(),
        Some("active")
    );
    assert_eq!(
        last_header(&srv, "/worker-echo", "cookie").as_deref(),
        Some("none_c=1")
    );

    // 2. Same-origin self-navigation (`/page1 -> /page2`) inherits storage access
    //    on BOTH the outgoing navigation request AND the newly committed document.
    assert_eq!(
        send_cmd_and_wait(&mut tab, "f1", "nav-same"),
        "page2:true|none_c=1"
    );
    assert_eq!(
        last_header(&srv, "/page2", "sec-fetch-storage-access").as_deref(),
        Some("active")
    );
    assert_eq!(
        last_header(&srv, "/page2", "cookie").as_deref(),
        Some("none_c=1")
    );

    // 3. Cross-origin self-navigation (`/page2 -> c.localhost/cross-other`) clears it!
    let cross_url = srv.url_for_host("c.localhost", "/cross-other");
    assert_eq!(
        send_cmd_and_wait(&mut tab, "f1", &format!("nav:{cross_url}")),
        "cross:false"
    );
    let child = tab
        .contents
        .frame_tree()
        .children(tab.contents.frame_tree().root())[0];
    assert!(!tab.contents.frame_tree().has_storage_access(child));

    tab.shutdown();
}

#[test]
fn aba_nested_oopif_sandbox_and_activate_header_load() {
    let srv = server(&[
        (
            "/seed-a",
            Route::ok("text/html", "<title>seeded-a</title>")
                .with_header("Set-Cookie", "a_none=42; Path=/; Secure; SameSite=None"),
        ),
        (
            "/seed-b",
            Route::ok("text/html", "<title>seeded-b</title>")
                .with_header("Set-Cookie", "b_none=99; Path=/; Secure; SameSite=None"),
        ),
        (
            "/aba-inner",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><script>
(async () => {
    const before = await document.hasStorageAccess();
    const cookieBefore = document.cookie;
    await document.requestStorageAccess();
    const after = await document.hasStorageAccess();
    const cookieAfter = document.cookie;
    window.top.postMessage('reply:aba:' + before + '|' + cookieBefore + '|' + after + '|' + cookieAfter, '*');
})();
</script>"#,
            ),
        ),
        (
            "/aba-mid",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><body><script>
const f = document.createElement('iframe');
f.src = 'http://a.localhost:' + location.port + '/aba-inner';
document.body.appendChild(f);
</script></body>"#,
            ),
        ),
        (
            "/sb-check",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><script>
(async () => {
    try {
        await document.requestStorageAccess();
        window.top.postMessage('reply:sb-ok:' + document.cookie, '*');
    } catch (e) {
        window.top.postMessage('reply:sb-err:' + e.name, '*');
    }
})();
</script>"#,
            ),
        ),
        (
            "/header-load",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><script>
(async () => {
    const has = await document.hasStorageAccess();
    window.top.postMessage('reply:hdr:' + has + '|' + document.cookie, '*');
})();
</script>"#,
            )
            .with_header("Activate-Storage-Access", "load"),
        ),
        (
            "/top",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><title>top-ready</title><body><script>
window.__reply = null;
window.addEventListener('message', (e) => {
    if (typeof e.data === 'string' && e.data.startsWith('reply:')) {
        window.__reply = e.data.slice(6);
        document.title = e.data;
    }
});
</script></body>"#,
            ),
        ),
    ]);

    let partition = localhost_partition();
    let mut tab = OopifTab::start_with_partition(in_process_launcher(), partition.clone());

    tab.navigate(srv.url_for_host("a.localhost", "/seed-a"));
    tab.wait_for(|tab| tab.contents.title() == "seeded-a");
    tab.navigate(srv.url_for_host("b.localhost", "/seed-b"));
    tab.wait_for(|tab| tab.contents.title() == "seeded-b");

    tab.navigate(srv.url_for_host("a.localhost", "/top"));
    tab.wait_for(|tab| tab.contents.title() == "top-ready");

    // 1. A -> B -> A: initially false & no cookie; requestStorageAccess() resolves
    //    without gesture or persisted grant, then unlocks a_none=42!
    let mid_url = srv.url_for_host("b.localhost", "/aba-mid");
    reset_idle(&mut tab);
    tab.eval_main(&format!(
        "{{ const f = document.createElement('iframe'); f.src = '{mid_url}'; document.body.appendChild(f); }} 0"
    ));
    tab.wait_for(|tab| tab.contents.title().starts_with("reply:"));
    assert_eq!(
        tab.eval_main("window.__reply").as_str(),
        Some("aba:false||true|a_none=42")
    );

    // Grant (b.localhost, a.localhost) for sandbox & Activate-Storage-Access: load checks.
    let b_site = Site::of_url(&Url::parse("http://b.localhost").unwrap());
    let a_site = Site::of_url(&Url::parse("http://a.localhost").unwrap());
    partition
        .content_settings()
        .set_storage_access(&b_site, &a_site, StorageAccessDecision::Allow);

    // 2. Sandboxed iframe WITHOUT allow-storage-access-by-user-activation rejects even when granted.
    let sb_url = srv.url_for_host("b.localhost", "/sb-check");
    reset_idle(&mut tab);
    tab.eval_main(&format!(
        "{{ const f = document.createElement('iframe'); f.sandbox = 'allow-scripts allow-same-origin'; f.src = '{sb_url}'; document.body.appendChild(f); }} 0"
    ));
    tab.wait_for(|tab| tab.contents.title().starts_with("reply:"));
    assert_eq!(
        tab.eval_main("window.__reply").as_str(),
        Some("sb-err:NotAllowedError")
    );

    // 3. Sandboxed iframe WITH allow-storage-access-by-user-activation resolves and unlocks cookie.
    reset_idle(&mut tab);
    tab.eval_main(&format!(
        "{{ const f = document.createElement('iframe'); f.sandbox = 'allow-scripts allow-same-origin allow-storage-access-by-user-activation'; f.src = '{sb_url}'; document.body.appendChild(f); }} 0"
    ));
    tab.wait_for(|tab| tab.contents.title().starts_with("reply:"));
    assert_eq!(
        tab.eval_main("window.__reply").as_str(),
        Some("sb-ok:b_none=99")
    );

    // 4. `Activate-Storage-Access: load` commits with hasStorageAccess=true immediately!
    let hdr_url = srv.url_for_host("b.localhost", "/header-load");
    reset_idle(&mut tab);
    tab.eval_main(&format!(
        "{{ const f = document.createElement('iframe'); f.src = '{hdr_url}'; document.body.appendChild(f); }} 0"
    ));
    tab.wait_for(|tab| tab.contents.title().starts_with("reply:"));
    assert_eq!(
        tab.eval_main("window.__reply").as_str(),
        Some("hdr:true|b_none=99")
    );

    tab.shutdown();
}

#[test]
fn forged_storage_access_ipc_is_bad_message_and_retired_token_is_ignored() {
    // 1. Forged unknown LocalFrameToken -> BadMessageReason::InvalidStorageAccessRequest.
    let srv = server(&[
        ("/page", Route::ok("text/html", "<p>hi</p>")),
        ("/child", Route::ok("text/html", "<p>child</p>")),
    ]);
    let mut r = FakeRenderer::new(localhost_partition());
    let _committed = r
        .commit(&srv.url_for_host("a.localhost", "/page"), TIMEOUT)
        .expect("commits");
    let forged = LocalFrameToken([0xCC; 16]);
    r.send(RendererHostMsg::HasStorageAccess {
        request_id: 1,
        frame: forged,
    });
    assert_eq!(
        r.refused,
        vec![BadMessageReason::InvalidStorageAccessRequest]
    );
    assert!(r.web_contents.is_crashed());
    r.shutdown();

    // 2. Compromised renderer bypassing local sandbox check on a cross-site OOPIF
    //    -> browser independently re-verifies sandbox and refuses activation.
    let cross_srv = server(&[("/cross", Route::ok("text/html", "<title>cross</title>"))]);
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<title>top</title><iframe id='sb' sandbox='allow-scripts allow-same-origin'></iframe><iframe id='swap' name=child></iframe>",
        ),
    )]);
    let partition = localhost_partition();
    let b_site = Site::of_url(&Url::parse("http://b.localhost").unwrap());
    let a_site = Site::of_url(&Url::parse("http://a.localhost").unwrap());
    partition
        .content_settings()
        .set_storage_access(&b_site, &a_site, StorageAccessDecision::Allow);
    let mut tab = OopifTab::start_with_partition(in_process_launcher(), partition);
    tab.navigate(top_srv.url_for_host("a.localhost", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root()).len() == 2
    });
    let root = tab.contents.frame_tree().root();
    let sb_child = tab.contents.frame_tree().children(root)[0];
    let swap_child = tab.contents.frame_tree().children(root)[1];
    let r_a = tab.contents.frame_tree().renderer_id(root).unwrap();
    let old_local_child = tab.contents.frame_tree().local_token(swap_child).unwrap();
    let cross_url = cross_srv.url_for_host("b.localhost", "/cross");

    tab.eval_main(&format!(
        "document.getElementById('sb').src = '{cross_url}'; 0"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(sb_child) == Some(cross_url.as_str())
            && !tree.has_speculative(sb_child)
            && !tab.contents.has_pending_subframe_loads()
    });
    assert!(
        tab.contents
            .frame_tree()
            .sandbox(sb_child)
            .contains(SandboxFlags::STORAGE_ACCESS_BY_USER_ACTIVATION)
    );
    let sb_renderer = tab.contents.frame_tree().renderer_id(sb_child).unwrap();
    let sb_token = tab.contents.frame_tree().local_token(sb_child).unwrap();
    // Simulate a compromised renderer sending RequestStorageAccess despite sandbox.
    tab.contents.on_renderer_message_for_root_with(
        &mut tab.hosts,
        &mut browser::Peers::none(),
        sb_renderer,
        Some(sb_token),
        &RendererHostMsg::RequestStorageAccess {
            request_id: 99,
            frame: sb_token,
            has_user_activation: true,
        },
    );
    assert!(
        !tab.contents.frame_tree().has_storage_access(sb_child),
        "browser must independently reject sandboxed frame even when ContentSettings has Allow"
    );
    assert!(!tab.contents.is_crashed());

    // 3. Retired LocalFrameToken after cross-site OOPIF swap is ignored without killing renderer.
    tab.set_hold_lifecycle_acks(true);
    tab.eval_main(&format!(
        "document.getElementById('swap').src = '{cross_url}'; 0"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(swap_child) == Some(cross_url.as_str())
            && !tree.has_speculative(swap_child)
            && tree.renderer_id(swap_child) != Some(r_a)
    });
    let root_token = tab.contents.frame_tree().local_token(root).unwrap();
    tab.contents.on_renderer_message_for_root_with(
        &mut tab.hosts,
        &mut browser::Peers::none(),
        r_a,
        Some(root_token),
        &RendererHostMsg::RequestStorageAccess {
            request_id: 55,
            frame: old_local_child,
            has_user_activation: true,
        },
    );
    assert!(
        !tab.contents.is_crashed(),
        "retired token must be ignored, not kill renderer"
    );
    tab.flush_lifecycle_acks();
    tab.shutdown();
}
