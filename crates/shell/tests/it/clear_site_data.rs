//! End-to-end multi-process `Clear-Site-Data: "*"` integration test covering
//! cookies (including `HttpOnly`), `localStorage` (memory + disk),
//! `sessionStorage`, `IndexedDB` (live connection `close`, database deletion,
//! and immediate `Blob` lease revocation), `HttpCache`, renderer `ImageCache`,
//! and renderer `WebFontStore`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use base::AtomicSequenceNumber;
use base64::Engine;
use browser::{NetworkContextParams, Profile, RendererLauncher, RendererProcess};
use net::test_server::{Route, TestServer};
use shell::headless;

static AHEM: &[u8] = include_bytes!("../../../../resources/test_fonts/Ahem.ttf");
static PNG_1X1_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
static TEMP_SEQ: AtomicSequenceNumber<u64> = AtomicSequenceNumber::<u64>::starting_at(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEMP_SEQ.get_next();
        let dir = std::env::temp_dir().join(format!(
            "machopo-shell-csd-{}-{}-{seq}",
            std::process::id(),
            label
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn profile(&self) -> Profile {
        Profile::open(self.0.clone()).expect("profile opens")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn multi_process() -> RendererLauncher {
    RendererLauncher::Process {
        start: Arc::new(|| {
            let mut command = Command::new(crate::renderer_process::MACHOPO);
            command
                .arg(shell::RENDERER_PROCESS_SWITCH)
                .stdin(Stdio::null());
            RendererProcess::new(command)
        }),
        wasm_engine: false,
    }
}

#[test]
fn clear_site_data_wildcard_clears_all_storage_and_live_renderer_caches_multi_process() {
    let png = base64::engine::general_purpose::STANDARD
        .decode(PNG_1X1_B64)
        .expect("valid 1x1 png");
    let page = r#"<!DOCTYPE html>
<meta charset="utf-8">
<body>
<script>
const report = text => testRunner.reportHarnessResults(String(text));
const fail = err => report('FAIL: ' + (err && err.stack ? err.stack : err));
const assert = (cond, msg) => { if (!cond) throw new Error(msg || 'assertion failed'); };

function loadImg(url) {
  return new Promise((resolve, reject) => {
    const img = document.createElement('img');
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error('img load failed: ' + url));
    img.src = url;
    document.body.appendChild(img);
  });
}

function openAndSeedIdb() {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open('app', 1);
    req.onupgradeneeded = () => {
      const db = req.result;
      const store = db.createObjectStore('items');
      store.put({ tag: 'v1', blob: new Blob(['idb-secret'], { type: 'text/plain' }) }, 'k1');
    };
    req.onerror = () => reject(req.error);
    req.onsuccess = () => {
      const db = req.result;
      const tx = db.transaction('items', 'readonly');
      const get = tx.objectStore('items').get('k1');
      get.onerror = () => reject(get.error);
      get.onsuccess = () => resolve({ db, blob: get.result.blob });
    };
  });
}

(async () => {
  let storageEvents = 0;
  window.addEventListener('storage', () => { storageEvents += 1; });

  // 1. Populate cookies, localStorage, sessionStorage, IndexedDB (+ Blob lease),
  //    HTTP cache, renderer ImageCache, and renderer WebFontStore.
  document.cookie = 'js=1; path=/';
  localStorage.setItem('ls', 'v1');
  sessionStorage.setItem('ss', 'v2');

  const { db, blob: oldBlob } = await openAndSeedIdb();
  let dbClosed = false;
  db.addEventListener('close', () => { dbClosed = true; });
  assert((await oldBlob.text()) === 'idb-secret', 'blob readable before clear');

  const origImg = await loadImg('/pic.png');
  assert(origImg.naturalWidth === 1, 'origImg loaded');
  // Second img before clear should hit ImageCache without hitting server.
  const cachedImg = await loadImg('/pic.png');
  assert(cachedImg.naturalWidth === 1, 'cachedImg hit');

  const f1 = new FontFace('AhemOne', 'url(/ahem.ttf)');
  await f1.load();
  document.fonts.add(f1);

  assert((await (await fetch('/cached')).text()) === 'cached-body', 'first cached fetch');
  assert((await (await fetch('/cached')).text()) === 'cached-body', 'second cached fetch hits HttpCache');

  // 2. Trigger Clear-Site-Data: "*".
  const logout = await fetch('/logout');
  assert(logout.ok, 'logout succeeded');

  // Allow queued ConnectionClosed task to fire `close` on the open IDBDatabase.
  await new Promise(r => setTimeout(r, 50));

  // 3. Verify immediate post-clear state inside the live renderer.
  assert(storageEvents === 0, 'no storage events fired, got ' + storageEvents);
  assert(localStorage.length === 0, 'localStorage cleared');
  assert(sessionStorage.length === 0, 'sessionStorage cleared');
  assert(document.cookie === '', 'document.cookie cleared, got ' + document.cookie);
  assert(dbClosed === true, 'open IDBDatabase fired close');
  const dbs = await indexedDB.databases();
  assert(dbs.length === 0, 'indexedDB.databases() empty, got ' + JSON.stringify(dbs));

  let blobRejected = false;
  try {
    await oldBlob.text();
  } catch (_) {
    blobRejected = true;
  }
  assert(blobRejected, 'previously acquired IDB Blob lease must fail after clear');

  // Original active <img> retains its already-held decoded image.
  assert(origImg.naturalWidth === 1, 'active img retains pixels');

  // Verify HttpOnly cookie is gone and image/font/http caches re-fetch from server.
  await fetch('/check-cookie');
  const refetchImg = await loadImg('/pic.png');
  assert(refetchImg.naturalWidth === 1, 'refetchImg loaded');

  const f2 = new FontFace('AhemTwo', 'url(/ahem.ttf)');
  await f2.load();
  document.fonts.add(f2);

  assert((await (await fetch('/cached')).text()) === 'cached-body', 'refetch /cached');

  report('PASS');
})().catch(fail);
</script>
</body>"#;

    let verify_after_restart = r#"<!DOCTYPE html>
<meta charset="utf-8">
<script>
const report = text => testRunner.reportHarnessResults(String(text));
const fail = err => report('FAIL: ' + (err && err.stack ? err.stack : err));
const assert = (cond, msg) => { if (!cond) throw new Error(msg || 'assertion failed'); };
(async () => {
  assert(document.cookie === '', 'cookie stays empty after restart');
  assert(localStorage.length === 0, 'localStorage stays empty after restart');
  const dbs = await indexedDB.databases();
  assert(dbs.length === 0, 'IDB stays empty after restart');
  report('RESTART_PASS');
})().catch(fail);
</script>"#;

    let mut routes = HashMap::new();
    routes.insert(
        "/".to_owned(),
        Route::ok("text/html; charset=utf-8", page)
            .with_header("Set-Cookie", "secret=1; HttpOnly; Path=/"),
    );
    routes.insert(
        "/verify".to_owned(),
        Route::ok("text/html; charset=utf-8", verify_after_restart),
    );
    routes.insert(
        "/pic.png".to_owned(),
        Route::ok("image/png", png).with_header("Cache-Control", "public, max-age=3600"),
    );
    routes.insert(
        "/ahem.ttf".to_owned(),
        Route::ok("font/ttf", AHEM.to_vec()).with_header("Cache-Control", "public, max-age=3600"),
    );
    routes.insert(
        "/cached".to_owned(),
        Route::ok("text/plain", "cached-body").with_header("Cache-Control", "public, max-age=3600"),
    );
    routes.insert(
        "/logout".to_owned(),
        Route::ok("text/plain", "bye")
            .with_header("Cache-Control", "no-store")
            .with_header("Clear-Site-Data", "\"*\""),
    );
    routes.insert(
        "/check-cookie".to_owned(),
        Route::ok("text/plain", "ok").with_header("Cache-Control", "no-store"),
    );

    let server = TestServer::start(routes).expect("test server starts");
    let dir = TempDir::new("wildcard");

    let first = headless::run_testharness_in_profile(
        &dir.profile(),
        &server.url("/"),
        Duration::from_secs(30),
        NetworkContextParams {
            cookie_crypto: Some(browser::mock_cookie_crypto()),
            ..Default::default()
        },
        Some(multi_process()),
        |_| {},
    )
    .expect("first run completes");
    assert_eq!(first, "PASS");

    let reqs = server.requests();
    let hits = |path: &str| reqs.iter().filter(|r| r.target == path).count();
    assert_eq!(
        hits("/pic.png"),
        2,
        "pic.png must hit server once before clear and once after (ImageCache + HttpCache cleared)"
    );
    assert_eq!(
        hits("/ahem.ttf"),
        2,
        "ahem.ttf must hit server once before clear and once after (WebFontStore + HttpCache cleared)"
    );
    assert_eq!(
        hits("/cached"),
        2,
        "/cached must hit server once before clear and once after (HttpCache cleared)"
    );
    let check_cookie = reqs
        .iter()
        .find(|r| r.target == "/check-cookie")
        .expect("/check-cookie request recorded");
    assert!(
        !check_cookie
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("cookie")),
        "HttpOnly cookie must not be sent after Clear-Site-Data: {:?}",
        check_cookie.headers
    );

    // Reopen disk profile in a fresh StoragePartition + renderer process.
    let second = headless::run_testharness_in_profile(
        &dir.profile(),
        &server.url("/verify"),
        Duration::from_secs(30),
        NetworkContextParams {
            cookie_crypto: Some(browser::mock_cookie_crypto()),
            ..Default::default()
        },
        Some(multi_process()),
        |_| {},
    )
    .expect("second run completes");
    assert_eq!(second, "RESTART_PASS");
}
