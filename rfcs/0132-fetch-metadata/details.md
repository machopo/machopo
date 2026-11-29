# RFC 0132 細節：盤點、Chrome 實測、Chromium 對照與 WPT 清單

## 盤點（2026-11-29）

### 請求與發起者

- `crates/protocol/src/network.rs`：
  - `RequestDestination` 目前有 7 種：`Document`、`Iframe`、`Style`、`Image`、`Script`、`Worker`、`Empty`。
  - `RequestMode` 目前有 3 種：`SameOrigin`、`NoCors`、`Cors`（沒有 `Navigate`）。`dom::RequestMode`（`crates/dom/src/fetch.rs`）已經有 `Navigate`。
  - `TrustedParams` 已有 `initiator: Option<String>`（Browser 自發導覽是 `None`，頁面導覽和子資源是 Browser 驗證過的發起者 origin，opaque context 是 `Some("null")`），尚無 `has_user_activation`。
  - `is_forbidden_request_header` 已經擋掉所有 `sec-`（不分大小寫）開頭的 header；`crates/net/src/url_loader.rs` 載入前會再次拒絕任何 forbidden request header，所以被攻破的 renderer 無法直接塞入 `Sec-Fetch-*`。
- `crates/browser/src/render_process_host.rs`：
  - `check_request` 同時被 `FetchResource` 與 `DedicatedWorkerCreated` 呼叫，檢查 `trusted.is_none()`、loader 權限、initiator 與 lock 一致，以及 opaque worker / `"null"` initiator 拿 opaque 參數。
  - `FetchResource` 已經擋下 `RequestDestination::Document | Iframe` 當壞訊息（`BadMessageReason::DocumentRequest`），但還沒擋 `RequestMode::Navigate`（因為型別還沒有）。
- `crates/browser/src/web_contents.rs`：
  - `start_navigation`（第 1338–1350 行）依 `main_frame` 選 `RequestDestination::Document` 或 `Iframe`，建 `ResourceRequest::new(url, destination)`（目前 `mode` 沿用預設 `NoCors`），並填入 `frame_tree.navigation_params` 算出的 `TrustedParams`（`OpenUrl` 另外從 `asked.opener` 填 `trusted.initiator`）。
  - Browser 自發導覽入口：`navigate`、`navigate_initial`、`reload`、`reload_bypassing_cache`、`go_back` / `go_forward`（Browser 端 `go_to_offset`），皆是 `renderer_initiated = false` 且 `opener = None`。
  - 頁面發起導覽入口：`begin_renderer_navigation`（`BeginNavigation`）、`navigate_opened`（`OpenUrl`）、`go_to_offset` 的 renderer 路徑（`GoToEntryAtOffset`）。
- `crates/dom/src/window.rs` 與 `crates/dom_api/`：
  - 已有 `has_transient_activation`（5 秒視窗）與 `notify_activation`（滑鼠／鍵盤觸發時標記祖先與同源子樹）。
  - `NavigationAsked`、`ChildNavigationAsked`（`crates/dom_api/src/engine.rs`）尚未帶 `has_user_activation`。
- `crates/net/src/url_loader.rs`、`crates/net/src/cors.rs`、`crates/net/src/http_cache/`：
  - `url_loader::load` 自行跟 redirect（最多 20 跳），每跳重新組 `sent` header 交給 `http_cache::transaction::send`；`http_cache::vary::VaryData` 直接看 `sent`（不分大小寫），所以把 `Sec-Fetch-*` 放進 `sent` 就自動支援 `Vary: Sec-Fetch-*`。
  - `cors::Cors::preflight` 建出 `OPTIONS` 請求的 header 並由 `url_loader` 直接呼叫 `transport.send("OPTIONS", &url, "*/*", &preflight, None)`。
- `crates/site/src/lib.rs` 與 `crates/net/src/cookies/cookie_util.rs`：
  - `site::Site` 是 schemeful site（`net::SchemefulSite`），保留尾端句點（`web-platform.test.` ≠ `web-platform.test`），對 IP 位址以 `(scheme, ip)` 當 site（不同 port 同站）。
  - `cookie_util.rs` 已有 `is_cryptographic`（`https:` / `wss:`）和 `is_localhost`（IPv4/IPv6 loopback、`localhost`、`*.localhost`，含尾端 `.`）。

## Chrome 實測

使用本機 Chrome for Testing `152.0.7977.82`（Windows，`--headless=new --host-resolver-rules="MAP *.test 127.0.0.1" --remote-debugging-pipe`）對兩個本機 HTTP server（`127.0.0.1:P1`、`127.0.0.1:P2`）實測以下情境：

| 情境 | 目標 URL | 實測收到的 `Sec-Fetch-*` |
| --- | --- | --- |
| Browser `Page.navigate` 直接載入 | `http://127.0.0.1:P1/browser-nav-direct` | `site: none`, `mode: navigate`, `dest: document`, `user: ?1` |
| Browser `Page.navigate` 跨站 redirect（`127.0.0.1:P1` → `localhost:P2`） | 第 1 跳 `127.0.0.1:P1` | `site: none`, `mode: navigate`, `dest: document`, `user: ?1` |
| 同上，第 2 跳 | 第 2 跳 `localhost:P2` | **`site: none`**（維持 `none`）, `mode: navigate`, `dest: document`, `user: ?1` |
| Browser `Page.navigate` 非可信 → 可信 redirect（`a.test:P1` → `127.0.0.1:P1`） | 第 1 跳 `http://a.test:P1` | （無任何 `Sec-Fetch-*`） |
| 同上，第 2 跳 | 第 2 跳 `http://127.0.0.1:P1` | **`site: none`**（維持 `none`）, `mode: navigate`, `dest: document`, `user: ?1` |
| `127.0.0.1:P1` 頁面 `fetch` 同源 | `http://127.0.0.1:P1/fetch-same-origin` | `site: same-origin`, `mode: cors`, `dest: empty` |
| `127.0.0.1:P1` 頁面 `fetch` 同 IP 不同 port | `http://127.0.0.1:P2/fetch-diff-port-ip` | **`site: same-site`**, `mode: cors`, `dest: empty` |
| `127.0.0.1:P1` 頁面 `<iframe>` 同 IP 不同 port | `http://127.0.0.1:P2/iframe-diff-port` | **`site: same-site`**, `mode: navigate`, `dest: iframe` |
| `127.0.0.1:P1` 頁面 `fetch` / `<iframe>` 到非可信 `http://a.test` | `http://a.test:P1/...` | （無任何 `Sec-Fetch-*`） |
| `127.0.0.1:P1` 頁面 `fetch` 經非可信跳回同源（`127.0.0.1` → `a.test` → `127.0.0.1`） | 第 1 跳 `a.test` / 第 2 跳 `127.0.0.1` | 第 1 跳無；第 2 跳 **`site: cross-site`**, `mode: cors`, `dest: empty` |
| `127.0.0.1:P1` 頁面 `fetch` 跨站再跳回同源（`127.0.0.1` → `localhost` → `127.0.0.1`） | 終點 `127.0.0.1:P1` | **`site: cross-site`**, `mode: cors`, `dest: empty` |
| `sandbox="allow-scripts" srcdoc` 的 opaque iframe `fetch` 父頁面 origin | `http://127.0.0.1:P1/from-opaque-sandbox` | **`site: cross-site`**, `mode: cors`, `dest: empty` |
| `127.0.0.1:P1` 帶自訂 header `fetch` `localhost:P2`（preflight `OPTIONS`） | `OPTIONS http://localhost:P2/fetch-preflight` | **`site: cross-site`**, **`mode: cors`**, **`dest: empty`**（無 `user`） |
| `127.0.0.1:P1` `fetch` 經同站不同 port 跳回同源（`P1` → `P2` → `P1`，觸發 CORS tainted） | 終點 `127.0.0.1:P1/final-simple` | `Origin: null`，但 **`site: same-site`**（CORS taint 不把 `Sec-Fetch-Site` 降成 `cross-site`） |
| Browser `Page.navigate` 後直接 Browser `Page.reload` | `http://127.0.0.1:P1/fresh` | `site: none`, `mode: navigate`, `dest: document`, `user: ?1` |
| 頁面 `setTimeout(() => location.reload())` | `http://127.0.0.1:P1/reload-page` | `site: same-origin`, `mode: navigate`, `dest: document`（無 `user`） |
| 上一筆 `location.reload()` 之後再按 Browser `Page.reload` | `http://127.0.0.1:P1/reload-page` | `site: same-origin`（沿用該筆 history entry 的 `initiator_origin`）, `user: ?1` |

值得記下的實測發現：
1. Browser 自發導覽（無發起者）在經過跨站 redirect、甚至從非可信 `http:` 跳到可信網址後，最後一跳仍維持 `Sec-Fetch-Site: none`（與 W3C Fetch Metadata §2.1 一致）。
2. IP 位址（`127.0.0.1`）不同 port 在 Chrome 確實算 `same-site`（符合 `net::SchemefulSite`）。
3. Chrome 的 `NavigationEntry` 會保存該筆 entry 當時的 `initiator_origin`，所以 Browser reload 一筆先前由頁面導覽建立的 entry 時送 `same-origin`；machopo 目前不存 entry 的 `initiator_origin`，Browser reload 一律送 `none`，記為已知差異。

## Chromium

主要參考檔案：
- `services/network/sec_header_helpers.cc`：`SetFetchMetadataHeaders`、`MaybeRemoveSecHeaders`、`SetSecFetchSiteHeader`、`SetSecFetchModeHeader`、`SetSecFetchDestHeader`、`SetSecFetchUserHeader`。
  - 只在 `IsUrlPotentiallyTrustworthy(target_url)` 時寫入，降級到非可信 URL 時移除舊的 `Sec-Fetch-*`。
  - `SetSecFetchSiteHeader`：沒有 `request.initiator()` 時為 `kNone`；有發起者時比較 `initiator` 與 `url_chain` 每個 URL 對 `target_url` 的關係，取最差值（`kSameOrigin` → `kSameSite` → `kCrossSite`）。
  - `SetSecFetchUserHeader`：只在 `has_user_activation`（來自 `TrustedUrlRequestParams`）為真且為 navigate 時寫入 `?1`。
- `services/network/url_loader.cc` 與 `services/network/url_loader_factory.cc`：untrusted factory 擋下 renderer 送 `kNavigate` mode 或 frame destination。
- `services/network/cors/preflight_controller.cc`：preflight `OPTIONS` 以 `mode = kCors`、`destination = kEmpty` 走同一套 `SetFetchMetadataHeaders`。

## WPT `fetch/metadata/` 盤點

`../third_party/wpt/fetch/metadata/` 共約 80 個實際測試檔（不含 `tools/templates/`、`resources/`、`META.yml`）：

- **已納入 `tests/wpt/include.txt`（24 份檔案，展開為 33 個測試變體）**：
  - 頂層（6 份）：`navigation.https.sub.html`、`fetch.https.sub.any.js`、`fetch-preflight.https.sub.any.js`、`trailing-dot.https.sub.any.js`（另於 `tests/wpt/wptrunner_machopo/` 比照上游 Chrome product 補上 `MAP *.test. 127.0.0.1`）、`style.https.sub.html`、`worker.https.sub.html`
  - `generated/`（18 份）：
    - `fetch.https.sub.html`、`fetch.sub.html`
    - `element-iframe.https.sub.html`、`element-iframe.sub.html`（含 `sec-fetch-user with user activation` 全過，僅 `sec-fetch-storage-access` 預期失敗）
    - `element-img.https.sub.html`、`element-img.sub.html`（僅 `<img crossorigin>` 與 `sec-fetch-storage-access` 預期失敗）
    - `element-picture.https.sub.html`、`element-picture.sub.html`（僅 `crossorigin` 與 `sec-fetch-storage-access` 預期失敗）
    - `element-script.https.sub.html`、`element-script.sub.html`（僅 `sec-fetch-storage-access` 預期失敗）
    - `script-module-import-static.https.sub.html`、`script-module-import-static.sub.html`
    - `script-module-import-dynamic.https.sub.html`、`script-module-import-dynamic.sub.html`
    - `worker-dedicated-constructor.https.sub.html`、`worker-dedicated-constructor.sub.html`
    - `worker-dedicated-importscripts.https.sub.html`、`worker-dedicated-importscripts.sub.html`（僅 `sec-fetch-storage-access` 預期失敗）
- **這次不納入（實測確認依賴缺席功能或上游測試 bug）**：
  - 依賴 `window.open`（等 RFC 0131）：`window-open.https.sub.html`、`generated/element-a.*`、`generated/element-area.*`、`generated/window-location.*`、`generated/window-history.*`、`redirect/*`（`RunCommonRedirectTests` 用 `window.open` 與 `<embed>`/`<object>`/`<video>`/`@font-face`）
  - 實測確認無法納入的候選：`generated/element-img-environment-change.*`（全數呼叫尚未實作的 `document.open()`）、`generated/svg-image.*`（SVG `<image href>` 尚未載入）、`generated/css-images.*.tentative.html`（上游 `background-image` subtest 對陣列用 `assert_equals` 且 rejection callback 漏呼叫 `t.unreached_func()()` 導致逾時，且其餘 4 個 CSS 屬性未實作）
  - 依賴其他未實作的元素／API：`audio-worklet`、`paint-worklet`、`embed`、`object`、`preload`、`report`、`serviceworker*`、`sharedworker`、`track`、`unload`（`sendBeacon`）、`text`、`generated/css-font-face.*`、`generated/element-audio.*`、`generated/element-video*`、`generated/element-frame.*`、`generated/element-input-image.*`、`generated/element-link-*`、`generated/element-meta-refresh.*`、`generated/form-submission.*`、`generated/header-*`、`generated/script-json-module-*`、`generated/script-text-module-*`、`generated/fetch-via-serviceworker.*`。
