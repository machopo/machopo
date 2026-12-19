# RFC 0249 的細節：Mixed Content 補完、`upgrade-insecure-requests` 與 `block-all-mixed-content`

這份是 `README.md` 的補充，放現況盤點、W3C 規範與瀏覽器對照、設計選項完整比較、WPT 盤點與參考資料。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## machopo 現況盤點

2026-12-19，`main` 的 `9d88890f`（已含 RFC 0243，以下均為直接閱讀原始碼確認）。

### 1. `crates/site` 與 `crates/net`

- **可信來源判斷**（`crates/site/src/lib.rs:361-387`）：
  - `is_potentially_trustworthy_origin(origin)`：`https:`/`wss:`，或 loopback／`localhost`／`*.localhost` 上的 `http:`/`ws:`；opaque origin 一律 `false`。
  - `is_potentially_trustworthy_url(url)`：`about:blank`、`about:srcdoc`、`data:`、`file:` 回傳 `true`，其餘委派給 `is_potentially_trustworthy_origin(&url.origin())`（對 `blob:` 會解出內嵌 tuple origin）。
- **CSP 既有解析**（`crates/site/src/csp.rs:74, 95, 174, 180, 211, 218, 716-723`）：
  - 已定義 `Directive::UpgradeInsecureRequests` 與 `Directive::BlockAllMixedContent`。
  - `takes_sources() == false`、`fallback() == None`、`counts_in_meta() == true`。
  - `counts_in_report_only()`：`UpgradeInsecureRequests` 為 `false`（report-only 忽略並報錯）；`BlockAllMixedContent` 為 `true`。
  - 兩者若帶非空值均會寫入 Chromium 原文解析警告並照樣保留 directive，但目前無任何模組讀取它們。
- **現有 Mixed Content 檢查**（`crates/net/src/security.rs:27-31`）：
  - `is_mixed_content(origin, top_frame_origin, target)` 僅檢查 `caller_trustworthy = is_potentially_trustworthy_origin(origin) || top_frame_origin.is_some_and(is_potentially_trustworthy_origin)` 且 `!is_potentially_trustworthy_url(target)`。
  - 全庫僅兩處呼叫：
    1. `crates/net/src/url_loader.rs:335-337, 1253-1277`（`check_event_source_security`）：僅在 `request.event_source.is_some()` 時執行，每個 hop 回傳 `NetErrorCode::BlockedByClient`；`top_frame_origin` 取自 `request.trusted.top_frame_site`。
    2. `crates/net/src/websocket.rs:70-76, 713-722`（`is_mixed_content_websocket`）：握手前檢查，失敗以 `code: 1006` 關閉連線，不寫 console。
  - 缺陷：不涵蓋中間祖先層（例如 `http:` 頂層 → `https:` 子框 → `about:srcdoc` 孫框時，孫框與頂層皆非 trustworthy，會漏判中間 `https:` 層）。
- **`url_loader::load` 的 hop 迴圈順序**（`crates/net/src/url_loader.rs:193-905`）：
  1. URL 解析、禁 header／禁 method、初始化 `Cors` 與 `referrer`。
  2. 分流 `file:`／`data:`／`http:`|`https:`（`blob:` 由 `NetworkContext::load_blob_url` 處理）。
  3. 每個 hop：`strip_credentials` → `is_blocked_port`（`UnsafePort`）→ `check_event_source_security` → `blocks_url_host` → `hop_referer` → `CookieJar`＋Storage Access → `Origin`＋CORS preflight → 附加 `Referer`／`Sec-Fetch-*`／Client Hints／`Last-Event-ID` → `http_cache::transaction::send` → `Set-Cookie`／`Clear-Site-Data` → Storage Access retry / 401 Basic retry → `cors.check` → `no-cors` CORP／COEP → redirect 處理：
     - `redirect_target(&url, &raw)` 取得 `next` → `cors.redirect` → 方法降級（301/302/303）→ 跨源清 `authorization` → 更新 `Referrer-Policy` 與 `Accept-CH` → `redirects.check(&next)`（Browser 自行跟隨的 CSP 檢查點）→ `redirects.wait_at`（`AtRedirects::Wait` 等 renderer／`WebContents` 放行）→ 推進 `url = next`。
  - 若在 `redirect_target` 之後、`cors.redirect`／`redirects.check`／`redirects.wait_at` 之前對 `request.upgrade_if_insecure && next.scheme() == "http"` 就地升級，則單一位置即可涵蓋所有 5 類請求的轉址升級，且讓後續 CSP 與 CORS 檢查皆看到升級後的 `https:` URL。
  - 在 `http_cache::transaction::send` 之前（與 `sec_fetch::add_headers` 同位置）對 `request.mode == RequestMode::Navigate` 附加 `Upgrade-Insecure-Requests: 1`，可自動納入 HTTP cache 的 `Vary` 比對。
- **`PolicyContainer`**（`crates/net/src/policy_container.rs:14-50`）：
  - 目前持有 `opener_policy`（含 report-only 與 endpoints）、`embedder_policy`（含 report-only 與 endpoints）、`referrer_policy`、`is_web_secure_context: bool`、`content_security_policies: Arc<[Policy]>`。

### 2. `crates/browser` 與 `crates/protocol`

- **導覽管線**（`crates/browser/src/web_contents.rs`）：
  - `start_navigation`（`L4310-4775`）：計算 `initiator_policy_container`、組裝 `NavigationCsp`（子框 `frame-src`、表單 `form-action`）、組裝 `ResourceRequest`（`RequestMode::Navigate`、`Document`/`Iframe`）、呼叫 `check_navigation_csp`（`L4676`）、啟動 `load_blob_url` 或 `network.load_with_options(..., AtRedirects::Wait, ...)`。
  - `on_navigation_redirected`（`L7142-7297`）：子框 CORP → 更新狀態／POST 降 GET → 主框 COOP → `check_navigation_csp(..., true)` → `follow_redirect`／`abort_navigation`／`fail_at_redirect`。
  - `commit_response`（`L7901-8410`）與 `commit_about_page`（`L5153-5206`）匯入共用 `commit`（`L6544-6910`）：計算 `is_web_secure_context = local_or_url_secure && parent_secure`（祖先鏈 AND），寫入 `NavigationController`（`about:blank`/`blob:`/`data:` 存進 `FrameNavigationEntry::policy_container`，`about:srcdoc` 不存）、註冊 `LoaderParams` 並送出 `CommitNavigation`。
  - `FrameTree`（`crates/browser/src/frame_tree.rs`）：已有 `parent`、`ancestors`、`ancestor_origins`、`ancestors_top_down`；`<meta>` CSP 更新經 `DidAddContentSecurityPolicies` → `FrameTree::add_content_security_policies`（`L1971-2004`）替換 `node.policy_container.content_security_policies` 並呼叫 `rph.set_loader_content_security_policies` 同步至 IO thread 的 `LoaderParams`。
- **子資源授權與 Browser 跟隨的轉址**（`crates/browser/src/render_process_host.rs`）：
  - `check_request`（`L1803-1918`）拒絕 renderer 夾帶 `trusted` 或 `Navigate`，並將 `LoaderParams.policy_container` 的 `embedder_policy`、`referrer_policy` 等寫入 `TrustedParams`。
  - 四類 Browser 跟隨轉址（`L4112-4157, 6066-6118`）：sync XHR、`EventSource`、DedicatedWorker 主腳本、detached keepalive 皆透過 `LoadOptions::redirect_check`（`RedirectCsp`）或 `handle.detach(check)` 檢查。
  - `DedicatedWorker`（`L1137-1197, 1300, 1568-1659`）：`Worker::effective_policy_container()` 目前直接沿用建立者的 `is_web_secure_context`，尚未於 `WorkerScriptCheck::check_head` 納入主腳本最終 URL（`SharedWorker` 於 `crates/browser/src/shared_worker.rs:536-546` 已正確計算 `owner && blob_secure && url_secure`）。
- **IPC 邊界與錯誤碼**（`crates/protocol/src/network.rs`、`crates/protocol/src/renderer.rs`）：
  - `RendererMsg`、`RendererHostMsg`、`WebSocketHostRequest` 皆啟用 `#[wire_len(check_message_limit)]`（編譯期拒絕新增無界欄位）。
  - `NetErrorCode`（`protocol/src/network.rs:1113-1195`）已有 `BlockedByClient`（`ERR_BLOCKED_BY_CLIENT`）與 `BlockedByCsp`（`ERR_BLOCKED_BY_CSP`，`devtools_blocked_reason` 回 `"csp"`）；`BlockedByClient` 目前 `devtools_blocked_reason` 回 `None`。
  - `RendererMsg::AddMessageToConsole`（`protocol/src/renderer.rs:1591-1596`）僅含 `{ frame, level, text }`，renderer 側固定以 `source: "other"` 記入 `LogAgent`；Browser 側 `ContentsEvent::CspViolation` 則直接透過 `AutomationSession::browser_logs` 寫入 `source: "security"`。

### 3. `crates/dom`、`crates/dom_api`、`crates/dom_js` 與 `crates/renderer`

- **執行上下文安全欄位**：
  - `ExecutionContext`（`crates/dom/src/execution_context.rs:23-124`，`Window` 與 `WorkerGlobalScope` 共用）：存 `is_secure_context: Cell<bool>`、`cross_origin_isolated: Cell<bool>`。
  - `DocumentData`（`crates/dom/src/lib.rs:694-950`）與 `WorkerGlobalScope`（`crates/dom/src/worker_global.rs:27-61`）：各存 `content_security_policies: Arc<[Policy]>`、`referrer_policy`、`origin`、`url`。
  - `<meta>` CSP 經 `crates/dom/src/language.rs:54-76` → `crates/dom/src/csp.rs:1090-1174` 解析並更新文件 CSP，再由 `dom_api/src/frame.rs:224-229` 經 `DidAddContentSecurityPolicies` 同步至 Browser。
- **全部請求出發點與現行 CSP／快取順序**（均已對照原始碼確認）：

| 種類 | 出發點 | 現行 CSP 檢查與快取順序 | Redirect 誰跟 |
| --- | --- | --- | --- |
| `<img>`／`<picture>`／`srcset` | `dom/src/image.rs:933, 1494` → `documents.rs:7723` | 同步快取捷徑與 microtask 均在共用 image cache 前查 `Image`；無 `crossorigin` 為 `NoCors`，有則 `Cors` | renderer (`sent_image`) |
| CSS `background-image`／`image-set()` | `frame_view.rs:2659` → `dom/src/image.rs:1568` → `documents.rs:7723` | 共用 image cache 前查 `Image`；`NoCors` | renderer (`sent_image`) |
| `<script>`（classic/wasm/module/`import()`）與 `modulepreload` | `dom_api/src/script.rs:696` → `documents.rs:7765` | 送前查 `Script`（帶 nonce／parser metadata） | renderer (`sent_script`) |
| `<link rel="stylesheet">` | `dom_api/src/link_style.rs:138` → `documents.rs:7812` | 送前查 `Style`（帶 nonce） | renderer (`sent_sheet`) |
| `@font-face`／`new FontFace()` | `web_fonts.rs:1566` → `documents.rs:5018` | 共用 `WebFontStore` 前查 `Font`；`Cors` | renderer (`web_fonts.requester_of`) |
| `fetch()`／async XHR／`sendBeacon()` | `dom/src/fetch.rs:813` → `loader.rs:413` → `documents.rs:7509` / `worker_thread.rs:1520` | 送前查 `Empty` | renderer (`sent_fetch` / `worker_redirect_received`)；keepalive 放手後由 Browser 跟 |
| sync XHR | `dom_api/src/xhr.rs:153` → `documents.rs:7618` / `worker_thread.rs:1577` | 阻塞前查 `Empty` | Window 由 Browser 跟；Worker 由 worker thread 跟 |
| `EventSource` | `dom_api/src/eventsource.rs:94` → `renderer/src/eventsource.rs:105` | 送前查 `Empty`（`net` 已有 Mixed Content） | Browser (`AtRedirects::Follow`) |
| `WebSocket` | `dom_api/src/websocket.rs:109` → `renderer/src/websocket.rs:256` | 送前查 `Empty`（`net` 已有 Mixed Content） | 不跟 redirect |
| `new Worker`／`new SharedWorker` | `dom_api/src/worker.rs:393, 506` → `worker_thread.rs:694, 815` | 建立者送前查 `Worker` | Browser (`AtRedirects::Follow`) |
| Worker `importScripts()` | `dom_api/src/worker.rs:682` → `worker_thread.rs:1487` | 送前查 worker 自身 `Script` | worker thread (`load_with_timeout`) |
| Worker module（靜態／動態） | `dom_js/src/modules.rs:109` → `worker_thread.rs:1615` | 靜態查建立者 `OutsideCsp(Worker)`；動態查 worker 自身 `Script` | worker thread (`worker_redirect_received`) |
| 表單送出 | `dom_api/src/forms.rs:598-972` → `BeginNavigation` / `CreateNewWindow`（`form_submission: true`） | renderer 只查 `javascript:` `form-action`；HTTP(S) 交 Browser | Browser (`WebContents`) |
| 子 `<iframe>` 導覽 | `dom_api/src/frame.rs:514` → `frame_ops.rs:20` → `documents.rs:7127` (`BeginNavigation`) | Browser 查 `frame-src` | Browser (`WebContents`) |
| `report-uri` | `render_thread.rs:737-868` | 不查 CSP（`RedirectMode::Error`） | 不跟 redirect |

- **尚未實作的請求類型**：`<audio>`、`<video>`、`<object>`、`<embed>`、`<link rel="icon">`（favicon）、`<link rel="preload">`／`prefetch`、CSS `@import`、`list-style-image`/`border-image`/`mask-image`、Service Worker。

## 規範與瀏覽器對照

### W3C Mixed Content Level 2 與 Fetch §4.1 順序

Fetch §4.1（main fetch，每次初始請求與每次 HTTP-redirect fetch 皆重新執行）確切順序：

1. **Upgrade Insecure Requests**（W3C Upgrade Insecure Requests §4.1）：若適用，先將 `http:`→`https:`、`ws:`→`wss:`（`:80` 改為 `None`）。
2. **Mixed Content 自動升級**（W3C Mixed Content Level 2 §4.2）：若來源環境 `prohibits_mixed_security_contexts`、目標 URL 非 potentially trustworthy、host 非 IP 位址、`destination` 為 `image`/`audio`/`video`、`mode == no-cors` 且未啟用 `block-all-mixed-content`，將 `http:` 升級為 `https:`（失敗絕不退回 HTTP）。
3. **CSP 檢查**（CSP3）：以升級後的 URL 檢查對應 directive。
4. **Mixed Content 阻擋檢查**（W3C Mixed Content Level 2 §4.3）：若來源環境 `prohibits_mixed_security_contexts` 且目標 URL 仍非 potentially trustworthy，除規範例外外一律阻擋。

關鍵語意差別：
- **Mixed Content 的「禁止 mixed security contexts」**（§4.2）：檢查自己 **或** 任一 browsing context 祖先是否為 potentially trustworthy（**OR**）；與 Secure Contexts 的 `is_web_secure_context`（自己 **且** 所有祖先皆 potentially trustworthy，**AND**）不同。
- **CORS 圖片不自動升級**：`<img crossorigin>` 的 `mode` 是 `cors`，依 Mixed Content Level 2 §4.2 與 Chromium 不走自動升級，直接阻擋。
- **IP 位址不自動升級**：非 loopback IP（如 `http://192.168.1.1/a.png`）因憑證多綁網域名稱，不自動升級。

### W3C Upgrade Insecure Requests

- **繼承規則（§3.2）**：
  - 每個環境有 `insecure requests policy`（`DoNotUpgrade` / `Upgrade`）與 `upgrade insecure navigations set`（`(host, port)` 集合）。
  - 收到 `Content-Security-Policy: upgrade-insecure-requests`（HTTP header 或 `<meta>`；Report-Only 忽略）時，啟用 `Upgrade` 並將自身 origin 的 `(host, port)` 加入集合。
  - **跨源 `<iframe>` 亦繼承**：nested browsing context 建立或導覽時繼承父文件的 `insecure requests policy` 與 `upgrade insecure navigations set`（與一般 CSP 只繼承給 local scheme 不同）。
  - `DedicatedWorker` 繼承建立者的 `insecure requests policy`；`SharedWorker` 除 local scheme 外僅依自身回應。
- **導覽 vs 子資源（§4.1）**：
  - 子資源與子 `<iframe>` 導覽：只要啟用 `Upgrade` 即升級。
  - 頂層／新分頁導覽（含表單）：僅當目標 `(host, port)` 在 `upgrade insecure navigations set` 內才升級（避免把連往外部僅支援 HTTP 網站的超連結強迫升級而壞掉）。
- **請求標頭（§3.1）**：對導覽請求附加 `Upgrade-Insecure-Requests: 1`；子資源不附掛，避免觸發 CORS preflight。

### Chromium 實作對照

- **Blink**（`third_party/blink/renderer/core/loader/mixed_content_checker.cc`）：
  - `MixedContentChecker::UpgradeInsecureRequest`：依 `InsecureRequestPolicy` 改寫 URL、設 `ResourceRequest::SetUpgradeIfInsecure(true)`。
  - `MixedContentChecker::ShouldAutoupgrade`：對 `no-cors` 媒體／圖片自動升級，排除 IP host 與 `kBlockAllMixedContent`（`kStrictMixedContentChecking`）。
  - `MixedContentChecker::ShouldBlockFetch`：阻擋剩餘 mixed content 並輸出 console 錯誤。
  - `MixedContentChecker::IsMixedFormAction`：偵測不安全表單 action 並記錄 console warning／通知 Browser UI。
- **Network Stack**（`net/url_request/url_request.h`、`url_request_job.cc`）：
  - `URLRequest::upgrade_if_insecure_` 在 `URLRequestJob::IsRedirectResponse` 中直接把 `http:` `Location` 升級為 `https:`，並透過 `RedirectInfo::insecure_scheme_was_upgraded` 通知上層。
- **Browser**（`content/browser/renderer_host/navigation_request.cc`、`mixed_content_navigation_throttle.cc`）：
  - `navigation_request.cc` 對導覽請求附加 `Upgrade-Insecure-Requests: 1`（`SetHeaderIfMissing`）。
  - `MixedContentNavigationThrottle` 在 `WillStartRequest` 與 `WillRedirectRequest` 攔截子 frame 的 Mixed Content 導覽。
  - 跨行程同步：`FrameReplicationState` 傳遞 `insecure_request_policy` 與 `insecure_navigations_set`（Chromium 存 `uint32_t` host hash；machopo 改用有界 `(host, port)` 避免雜湊碰撞且直接對齊規範）。

## 設計選項完整比較

（已於 2026-12-19 逐條確認。）

| 議題 | 選項 | 優點 | 缺點／成本 | 決定 |
| --- | --- | --- | --- | --- |
| 1. 檢查與升級分邊 | **`1A`**：子資源與 `WebSocket` 在 renderer 跑「升級 → CSP → 阻擋」，`net` 以 `upgrade_if_insecure` 升級所有轉址；導覽在 Browser；Browser 跟的轉址由 Browser/`net` 擋 | 嚴格符合 Fetch §4.1 順序；與既有 renderer CSP 零衝突；攔在共用 image/font 快取前；無政策頁面 O(1) 早退；對齊 Chromium | renderer 與 Browser 各有呼叫點（共用 `site` 純邏輯，規則唯一） | **已採用（`1A`）** |
| 1. 檢查與升級分邊 | `1B`：全放 Browser／`net` | 檢查集中於一處 | 與既有 renderer CSP 順序衝突（`upgrade-insecure-requests` 會先被 CSP 誤擋）；繞不過 renderer 共用快取與同步命中路徑 | 未採用 |
| 2. 狀態與繼承模型 | **`2A`**：`site` 新增 `InsecureRequestPolicy(u8)`＋有界 `UpgradeInsecureNavigationsSet`（上限 256）＋`prohibits_mixed_security_contexts: bool`，進 `PolicyContainer`／`CommitNavigation`／`SharedWorkerInit`／`dom` | 精確區分祖先鏈 OR vs AND；支援跨源 OOPIF 繼承 UIR/`block-all-mixed-content`；全有界、零 `legacy_unbounded`；`<meta>` 沿用既有 IPC | `PolicyContainer` 與 `CommitNavigation` 增 3 個小欄位 | **已採用（`2A`）** |
| 2. 狀態與繼承模型 | `2B`：沿用 `is_web_secure_context` 與現場掃描 `content_security_policies` | 不加新欄位 | `http → https` 嵌套誤放 mixed content；跨源 OOPIF 無法繼承父頁 `upgrade-insecure-requests` | 未採用 |
| 3. 圖片自動升級與 `block-all-mixed-content` | **`3A`**：`Image` + `NoCors` + 非 IP host 自動升級（失敗不退回 HTTP）；`block-all-mixed-content` 關閉自動升級直接阻擋 | 對齊 Mixed Content Level 2、三家瀏覽器與 RFC 0237 目標；可過 WPT `img-tag` autoupgrade 與 `opt-in-blocks` 兩組測試 | HTTPS 頁內嵌純 HTTP 圖片會失敗（與現代三家相同） | **已採用（`3A`）** |
| 3. 圖片自動升級與 `block-all-mixed-content` | `3B`：不做自動升級 | 少數十行邏輯 | WPT `mixed-content/` 大量測試失敗；不符合路線圖目標 | 未採用 |
| 4. Mixed Form | **`4A`**：有 UIR 依導覽規則升級；送子 `<iframe>` 由子框擋下；頂層與新分頁記 console warning、不硬擋 | 與 Chromium／Firefox／WebKit 預設行為一致；不阻塞正常表單與自動化 | 不提供瀏覽器互動式警告攔截頁 | **已採用（`4A`）** |
| 4. Mixed Form | `4B`：所有頂層不安全表單一律硬擋 | 較嚴格 | 與三家預設不同，可能破壞既有網站與 WPT | 未採用 |
| 4. 導覽標頭 | **`4C`**：`net::url_loader` 對所有 HTTP(S) `Navigate` 附掛 `Upgrade-Insecure-Requests: 1` | 僅數行程式、自動進入 HTTP cache `Vary`、通過 WPT 標頭測試、對齊 Chromium | 每個導覽請求多 29 bytes 標頭 | **已採用（`4C`）** |
| 4. 導覽標頭 | `4D`：不送該標頭 | 省 29 bytes | 違反 W3C Upgrade Insecure Requests §3.1，WPT 失敗 | 未採用 |
| 5. 錯誤碼與分階段 | **`5A`**：新增 `NetErrorCode::BlockedByMixedContent`（`ERR_BLOCKED_BY_CLIENT` + `"mixed-content"`），分 3 階段（Mixed Content → UIR → WPT 收尾） | DevTools `blockedReason` 精準且不誤標 loopback/credentials；每段範圍適中好審查與 mutation test；WPT 兩者到位後一次納管不重複改 `.ini` | 多一個 `NetErrorCode` 變體、分 3 次 merge | **已採用（`5A`）** |
| 5. 錯誤碼與分階段 | `5B`：合併為 2 階段（Mixed Content＋UIR 合為一段，WPT 另一段） | 少一次階段收尾 | 第 1 階段同時跨越 8 個 crate 與大量狀態，審查與突變範圍偏大 | 未採用 |

## WPT 盤點

- **測試環境確認**（`tests/wpt/wptrunner_machopo/wptrunner_machopo/__init__.py` 與 `run.py`）：
  - `wptrunner` 已啟動 HTTPS 測試伺服器（`--ssl-type pregenerated`、`cacert.pem`）並傳遞 `--additional-trust-anchors` 與 `HOST_RESOLVER_RULES`（`MAP nonexistent.*.test ^NOTFOUND, MAP *.test 127.0.0.1, MAP *.test. 127.0.0.1`），涵蓋 `web-platform.test`、`www1.web-platform.test`、`www2.web-platform.test` 等 WPT 網域。
- **預計納管的新目錄**（檔案數引自 RFC 0237 `details.md` 的盤點）：
  - `mixed-content/`（532 檔，含 support 與產生器測試）：覆蓋 blockable、optionally-blockable／autoupgrade、`block-all-mixed-content`、嵌套 iframe、worker、redirect。預期不支援項目（`<audio>`/`<video>`/`<object>`/Service Worker/Worklet/`prefetch`/`@import`）以最小 `.ini` 紀錄。
  - `upgrade-insecure-requests/`（253 檔）：覆蓋 HTTP header／`<meta>`、子資源、WebSocket、iframe、跨源 iframe 繼承、worker、redirect、`Upgrade-Insecure-Requests: 1` 標頭與導覽集合。
- **既已納管且受本 RFC 直接改善的 3 份 `.ini`**：
  - `tests/wpt/metadata/content-security-policy/securitypolicyviolation/upgrade-insecure-requests-reporting.https.html.ini`：目前整檔 `TIMEOUT`／`FAIL`（3 個子測試驗證升級後圖片與 iframe 的 CSP 違規回報），第 2 階段完成後應轉綠刪除。
  - `tests/wpt/metadata/content-security-policy/reporting/report-original-url-on-mixed-content-frame.https.sub.html.ini`：目前標註 mixed-content iframe 尚未接線，第 1 階段後複驗。
  - `tests/wpt/metadata/websockets/mixed-content.https.any.js.ini`：既有僅停用 serviceworker 變體，維持全綠回歸檢查。

## 參考資料

- [W3C Mixed Content Level 2](https://w3c.github.io/webappsec-mixed-content/)
- [W3C Upgrade Insecure Requests](https://w3c.github.io/webappsec-upgrade-insecure-requests/)
- [W3C Secure Contexts](https://w3c.github.io/webappsec-secure-contexts/)
- [WHATWG Fetch Standard（§4.1 Main fetch）](https://fetch.spec.whatwg.org/#main-fetch)
- [W3C Content Security Policy Level 3](https://w3c.github.io/webappsec-csp/)
