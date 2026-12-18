# RFC 0237 的細節：CSP 和相關的安全功能

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

每一節開頭寫它憑的是什麼：「讀過」是讀了那一段程式，「agent 讀的」是盤點時由另一個 session 讀的、這份沒有逐條複查，「照記憶」是沒有讀。子 RFC 開始時，用到的那幾條要自己再讀一次。

## machopo 的現況：CSP

2026-12-18，`main` 的 `c0a4c395`。前七條讀過，其餘是 agent 讀的。

- **parser 在 `net`，只有 Browser 用**（`net` 的 `csp.rs`，`mod csp` 是私有的；RFC 0238 的第 1 段搬到 `site`）：讀 `Content-Security-Policy` 和 `-Report-Only`，逗號切 policy、分號切 directive、重複的留第一個；每份 policy 的 directive 是原文的名字和值，全部留著，只有 `frame-ancestors` 有人讀。
- **來源**：`'self'`、`*`、`'none'`、scheme、host（`*.` 開頭的萬用、port、`:*`、path 解碼過）。比對的是 **origin，不是 URL**：path 不是空的或 `/` 就一律不合；scheme 的升級只有 `http` 到 `https`、`ws` 到 `wss`。
- **renderer 沒有任何 CSP 的狀態**：`CommitNavigation` 不帶回應的 header，只帶算好的 `sandbox_flags`、`referrer_policy`、`permissions_policy`、`is_secure_context`。
- **policy 容器不帶 CSP**（`crates/net/src/policy_container.rs`，註解寫明「CSP is not yet stored here」）；它是 `Copy`，現在帶 COOP、COEP、referrer policy 和 secure context。
- **Browser 的子資源檢查點拿得到 policy 容器**：`LoaderParams.policy_container`（`crates/browser/src/render_process_host.rs`）。
- **元素沒有 `nonce`**：`dom`、`dom_api`、`html`、`renderer` 裡沒有這個字。
- **V8 的 hook 沒接**，釘住的 rusty_v8（`44a64b1`）有 `Context::set_allow_generation_from_strings`、`Isolate::set_modify_code_generation_from_strings_callback`、`set_allow_wasm_code_generation_callback`，不用改 fork。
- 沒有的：對 URL 的比對（path 的前綴和完全相等、轉址之後不看 path）、`'unsafe-inline'`、`'unsafe-eval'`、`'strict-dynamic'`、`'unsafe-hashes'`、`'wasm-unsafe-eval'`、`'report-sample'`、nonce、hash、fallback 的鏈、`report-uri`／`report-to`／`sandbox` 的值、`<meta>` 的限制、`*` 對 `ws`／`wss` 和自己的 scheme。（盤點時把 IPv6 的 host 也列成缺的；規範的文法和 Chromium 的 parser 都沒有，不是缺。）
- 違規的訊息只有一條路：Browser 直接送 DevTools（`ContentsEvent::CspViolation`）。`onsecuritypolicyviolation` 只有 handler 屬性，沒有 `SecurityPolicyViolationEvent`。

### 每個檢查接在哪裡

agent 讀的。R 是 renderer，B 是 Browser；現在全部沒有 CSP 的檢查，列的是請求或操作今天經過的地方。

| 檢查 | R | B |
| --- | --- | --- |
| `script-src`（`-elem`） | `dom_api` 的 `script.rs`（`<script src>`、module、wasm）、`dom` 的 `script.rs`（modulepreload）、`renderer` 的 `worker_thread.rs`（worker 的 module）、`dom_api` 的 `worker.rs`（`importScripts`） | 所有子資源共同：`render_process_host.rs` 的 `check_request`，再到 `net` 的 `url_loader.rs` 的 `load`（每一跳的轉址、ORB 都在這裡） |
| `style-src`（`-elem`） | `dom_api` 的 `link_style.rs`。沒有 `@import`（`css` 丟掉） | 同上 |
| `img-src` | `dom_api` 的 `image.rs`，含 CSS 的 `url()` | 同上 |
| `font-src` | `renderer` 的 `documents.rs` 的 `start_font_fetches` | 同上 |
| `connect-src` | `dom_api` 的 `fetch.rs`、`xhr.rs`、`eventsource.rs`；worker 的在 `worker_thread.rs` | 同上；`WebSocket` 是 `browser` 的 `websocket.rs` 的 `open` |
| `frame-src`、`child-src` | `documents.rs` 的 `navigate_child` | `web_contents.rs` 的 `begin_navigation`、`on_navigation_redirected` |
| `worker-src` | `dom_api` 的 `worker.rs`（dedicated、shared） | 主 script 由 Browser 抓：`render_process_host.rs`（`DedicatedWorkerCreated`）、`shared_worker.rs` 的 `connect` |
| `media-src`、`object-src`、`manifest-src` | 沒有對應的元素（沒有 media、`<object>`、`<embed>`，不載入 manifest） | 無 |
| inline `<script>` | `dom_api` 的 `script.rs`（`Prepared::Inline`；「是不是 parser 插入的」已經有） | 做不到 |
| 事件屬性 | `dom` 的 `event.rs` 的 `handler_attribute_changed`，編譯在 `dom_js` 的 `handlers.rs` | 做不到 |
| `javascript:` | `dom` 的 `window.rs`、`dom_api` 的 `history.rs` 的 `run_javascript_urls` | 做不到 |
| inline `<style>`、`style` 屬性 | `dom` 的 `cssom.rs`、`style.rs` | 做不到 |
| `eval`、`new Function`、`setTimeout(字串)`、wasm | V8 的 callback 只能放 `bindings`、`dom_js`（context 建在 `dom_js` 的 `window.rs`、`worker.rs`）；`setTimeout` 的字串在 `dom_api` 的 `timer.rs` | 做不到 |
| `base-uri` | `dom` 的 `base.rs` | 無 |
| `form-action` | `dom_api` 的 `forms.rs` 的 `submit_form` | `begin_navigation`；`BeginNavigationKind::To` 只有 `post_data`，沒有「是表單」的標記（讀過），GET 的表單 Browser 分不出來 |
| `sandbox` | 無 | 旗標在 Browser 算（`web_contents.rs`、`frame_tree.rs`），由 `CommitNavigation.sandbox_flags` 送出 |
| `<meta http-equiv>` | `dom` 的 `language.rs` 的 `pragma_connected`；先例是 `<meta name=referrer>` 一路告訴 Browser | `frame_tree.rs` |
| 繼承 | referrer policy 的做法：`documents.rs`、`dom_api` 的 `frame_ops.rs`、`frame.rs` | `web_contents.rs`、`navigation_request.rs`、`net` 的 `blob_url_policy_container`、`navigation_controller.rs`；worker 是 `render_process_host.rs` 的 `effective_policy_container`、`shared_worker.rs` |

**轉址在哪裡看得到**：

- 非同步的子資源：renderer 每一跳都收到 `ReceivedRedirect`，`did_receive_redirect` 現在一律回 `FollowRedirect`（讀過）；worker 的也一樣。
- 同步的 XHR、放手的 keepalive：Browser 自己跟，renderer 事後才知道。
- 導覽：只有 Browser 看得到。
- `WebSocket`：不跟 3xx。

`RequestDestination` 只有 `Document`、`Iframe`、`Style`、`Image`、`Font`、`Script`、`Worker`、`SharedWorker`、`Empty`（讀過）。

## machopo 的現況：相關的安全功能

2026-12-18。標「讀過」的以外是 agent 讀的。

| 功能 | 狀態 | 在哪裡 | 路線圖 |
| --- | --- | --- | --- |
| SRI | 沒有：`integrity` 只有 reflection，值不過 process 的邊界 | `dom_api` 的 `interfaces.rs`、`dom` 的 `fetch.rs` | I |
| Mixed Content | 只有 `WebSocket` 和 `EventSource`（讀過：`is_mixed_content` 只有兩個呼叫點，都在 `net`） | `net` 的 `security.rs`、`websocket.rs`、`url_loader.rs` | X |
| `upgrade-insecure-requests`、`block-all-mixed-content` | 沒有 | — | X |
| HSTS | 沒有（讀過：唯一的命中是 HTTP cache 的 header 名單） | — | 不做 |
| script 的 MIME 和 `nosniff` | classic `<script>` 只擋 `image/`、`audio/`、`video/`、`text/csv`，不讀 `nosniff`（讀過）；module 的要是 JavaScript 的；worker 有 `nosniff` | `dom_api` 的 `subresource.rs`、`renderer` 的 `worker_thread.rs` | F |
| stylesheet 的 MIME 和 `nosniff` | 不是 quirks 的要 `text/css`；quirks 的什麼都收，不分同源跨源，不讀 `nosniff`（讀過） | `dom_api` 的 `subresource.rs` | F |
| ORB | Chromium 的 v0.1：沒有 `Content-Type` 的不檢查，看不出是 HTML、XML、JSON 的放行，沒有最後的 JS parse | `net` 的 `orb.rs` | F |
| bad port | 只有 `WebSocket` 和 `EventSource` | `net` 的 `security.rs` | F |
| Reporting API | 沒有；COOP、COEP 的 report-only 不讀，`report-to` 不看 | — | R |
| Trusted Types | 沒有 | — | 不做 |
| Private Network Access | 沒有；只擋 Browser 自己的 DevTools、WebDriver port | `net` 的 `blocked_loopback.rs` | 不做 |
| CORS | 做完，只缺 preflight 的快取 | `net` 的 `cors.rs` | 不做 |
| Document Policy | 沒有 | — | 不做 |
| CORP、`X-Frame-Options`、COOP、COEP、Permissions Policy、Referrer Policy、Fetch Metadata、`Origin-Agent-Cluster`、`SameSite` 和第三方 cookie、`blob:` 的分區、`Clear-Site-Data`、最上層的 `data:` 導覽 | 做完（COOP、COEP 缺回報） | — | — |

沒查到底的：`javascript:` 在 renderer 這一側的 origin 檢查；`Content-Disposition: attachment` 的導覽（machopo 沒有下載）。

## 三家的做法

agent 在 2026-12-18 從三個 repo 的 `main` 讀的（Chromium `a1d1fbe9b7`、Firefox `47997181c4`、WebKit `df47ac8c14`），這份沒有逐條複查。標【推斷】的是從讀到的程式推的，【照記憶】的沒有讀。

### 解析

- **Chromium**：一份 parser，在 `services/network/public/cpp/content_security_policy/content_security_policy.cc`，產出 `network::mojom::ContentSecurityPolicy`（`self_origin`、原文的 directive、解析過的來源清單、`sandbox`、`upgrade_insecure_requests`、回報的端點、`trusted_types`、解析的錯誤）。Blink 不另外 parse（`platform/network/http_parsers.cc` 只是呼叫它再轉型別）。導覽的 header 由 network service 解析，Browser 放進 `PolicyContainerHost` 再交給 renderer；`<meta>` 由 renderer 用同一份 parser（`core/loader/http_equiv.cc`），再用 `PolicyContainer::AddContentSecurityPolicies` 告訴 Browser。
- **Firefox**：`dom/security/nsCSPParser.cpp`。header 在 content process 的 `Document::InitCSP` 解析，parent 為了 `frame-ancestors` 另外 parse 一次；跨 process 傳原文，收到才重新 parse。
- **WebKit**：`Source/WebCore/page/csp/`。跨 process 傳原文的 header，Network process 要用時重新 parse。
- 三家都只有一份 parser。Chromium 跨 process 傳解析過的結構，另外兩家傳字串。

### 檢查在哪個 process

| 項目 | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 子資源 | renderer（`base_fetch_context.cc`） | content（`CSPService::ShouldLoad`） | WebContent（`CachedResourceLoader.cpp`） |
| 子資源的轉址 | renderer（`resource_loader.cc`） | content（`nsContentPolicy.cpp`） | WebContent；Network process 只查一部分 |
| `frame-src` | 只在 Browser（`navigation_request.cc`：開始、轉址、回應各一次） | 轉址在 parent；第一次在 parent【推斷】 | WebContent |
| `form-action` | 只在 Browser；Blink 只查 `javascript:`（`html_form_element.cc`：「All other schemes are checked in the browser」） | content | WebContent |
| `frame-ancestors` | Browser（`ancestor_throttle.cc`，只看最後的回應） | parent | Network process |
| `sandbox` | Browser（`navigation_policy_container_builder.cc`） | content | 解析時套用 |
| `base-uri`、`worker-src`、`WebSocket`、inline、`eval` | renderer | content（`base-uri`、`worker-src` 沒讀） | WebContent |

renderer 之外有沒有重查子資源：

- **Chromium 沒有**：`network::mojom::URLRequest` 只帶 `upgrade_if_insecure`，network service 的介面沒有 CSP 的欄位。Chromium 講被攻破的 renderer 的那份安全文件（`compromised-renderers`）只把 `frame-ancestors` 和 `X-Frame-Options` 列為要擋被攻破的 renderer 的。Browser 查到的違規經 `RenderFrameHostCSPContext` 送回 renderer 回報，URL 先清理（「avoid leaking information between potentially separate renderers」）。
- **Firefox 沒有**：`nsContentPolicy.cpp` 的註解寫明在 content process 做，parent 只對文件的載入跑轉址的檢查。
- **WebKit 有一部分**：Network process 查 worker、`importScripts` 和空 destination 的 `connect-src`，其餘是 FIXME；policy 是 WebContent 自己送來的，所以不是防被攻破的 WebContent【推斷】。

### 帶著走和繼承

- **Chromium**：`PolicyContainerPolicies.content_security_policies`。`NavigationPolicyContainerBuilder::ComputeFinalPolicies` 分三種：不是 local scheme 的用回應的；local scheme 而且是 history 導覽的用 history 存的（`about:srcdoc` 除外）；其餘 local scheme 的，`srcdoc` 複製 parent、其他複製發起者。worker：network scheme 的用回應的，local scheme 的用 owner 的。
- **Firefox**：`about:blank`、`srcdoc`、`blob`、`data`、`filesystem`、`javascript` 繼承（`CSP_ShouldURIInheritCSP`）；session history 存著。
- **WebKit**：`PolicyContainer` 存原文的 header；worker 用回應的，沒有就用建立者的。

### `eval` 和 wasm

- **Chromium**：`v8_initializer.cc` 裝 `SetModifyCodeGenerationFromStringsCallback` 和 `SetAllowWasmCodeGenerationCallback`；report-only 也先關掉 `eval`，由 callback 決定放不放行。
- **Firefox**：`JSSecurityCallbacks`；**WebKit**：`JSGlobalObject` 的 `m_evalEnabled`、`m_webAssemblyEnabled`。

### nonce、hash、`'strict-dynamic'`

三家都在 content process。三家都只在 policy 是 header 送來的時候才隱藏 nonce（Chromium 的 `Element::HideNonce`；Firefox 的註解寫「to avoid CSS Selector nonce exfiltration」）。

### 回報

- 三家的事件和 `report-uri` 的 POST 都由 content process 發。Chromium 是 `PingLoader::SendViolationReport`：`application/csp-report`、keepalive、credentials 是 same-origin、轉址當成錯誤；有 `report-to` 就不送 `report-uri`。
- `report-to`：Chromium 是 renderer 的 `ReportingContext` 經 mojo 到 Browser 的 `reporting_service_proxy.cc`，再到 `net/reporting`【最後一段照記憶】。三家都支援 `report-to`。

### `upgrade-insecure-requests`

- **Chromium**：子資源由 renderer 的 `MixedContentChecker::UpgradeInsecureRequest` 改 URL 並設 `upgrade_if_insecure`，轉址由 network stack 升級；導覽在 Browser；`WebSocket` 在 renderer。
- **Firefox**：`LoadInfo` 上的旗標，channel 裡升級。**WebKit**：WebContent 和 Network process 各做一次。

### Trusted Types

三家的 `main` 都已經啟用。Chromium 的兩個 directive 在 network 的 parser 解析，執行在 `core/trustedtypes/` 和 V8 的 callback。

### 規模和 directive

不含測試的行數：Chromium 的 Blink `core/frame/csp/` 5,409 加 network 的 3,118；Firefox 9,042（Trusted Types 另計）；WebKit 4,876。

三家都有的 26 個 directive：

- 抓資源的：`default-src`、`script-src`、`script-src-elem`、`script-src-attr`、`style-src`、`style-src-elem`、`style-src-attr`、`img-src`、`font-src`、`media-src`、`object-src`、`connect-src`、`frame-src`、`child-src`、`worker-src`、`manifest-src`
- 文件和導覽的：`base-uri`、`form-action`、`frame-ancestors`、`sandbox`
- 回報：`report-uri`、`report-to`
- 其他：`upgrade-insecure-requests`、`block-all-mixed-content`、`require-trusted-types-for`、`trusted-types`

各自獨有的：Chromium 的 `fenced-frame-src`、`script-src-v2`（在 flag 後面）；Firefox 的 `reflected-xss`（舊的）；WebKit 的 `plugin-types`（已棄用）、`prefetch-src`。三家都沒有 `navigate-to`。

沒讀到的：Firefox 的 `base-uri`、`worker-src` 的呼叫點；service worker 和 shared worker 的 policy 從哪裡來；Chromium 的 `net/reporting`。

## WPT

`../third_party/wpt/content-security-policy/` 共 1,376 個檔，現在只收 `frame-ancestors/`。每個子目錄的檔案數（含 support 的檔）和歸哪一份：

| 子 RFC | 目錄（檔案數） |
| --- | --- |
| P1 | `parsing/`（3）、`meta/`（8）、`inheritance/`（41）、`generic/`（54）、`securitypolicyviolation/`（40）、`blob/`（6）、`frame-ancestors/`（46，已經收了） |
| P2 | `gen/`（390）、`default-src/`（7）、`img-src/`（15）、`font-src/`（5）、`connect-src/`（38）、`worker-src/`（31）、`child-src/`（9）、`frame-src/`（17）、`form-action/`（16）、`navigation/`（10）、`inside-worker/`（20）、`svg/`（11）、`resource-hints/`（9）、`media-src/`（10）、`object-src/`（20）；`script-src/`（173）、`style-src/`（49）的網址的部分 |
| P3 | `script-src/`、`style-src/` 的其餘、`script-src-attr-elem/`（10）、`style-src-attr-elem/`（7）、`unsafe-eval/`（17）、`unsafe-hashes/`（26）、`wasm-unsafe-eval/`（21）、`nonce-hiding/`（13）、`base-uri/`（7） |
| P4 | `sandbox/`（45） |
| R | `reporting/`（62）、`reporting-api/`（25）、`report-hash/`（19）；最上層的 `reporting/`（60） |
| I | `subresource-integrity/`（43） |
| X | `mixed-content/`（532）、`upgrade-insecure-requests/`（253） |
| F | `fetch/nosniff/`（14）、`fetch/security/`（15）、`fetch/content-type/`（9）、`fetch/orb/`（51，已經收了）、`fetch/api/request/` 的 bad port |
| 不做 | `embedded-enforcement/`（30，`<iframe csp>`）、`webrtc/`（6）、`xslt/`（10）、`plugin-types/`（5）、`trusted-types/`（343） |

`media-src/`、`object-src/` 沒有對應的元素，預期大多不過。

## 測試寫在哪裡

現有的同類（agent 讀的）：

- 純邏輯：`net` 的 `csp.rs`、`frame_ancestors.rs`、`orb.rs` 的單元測試。
- Browser 加假的 renderer：`crates/browser/tests/it/navigation.rs`。
- renderer 這一側的 DOM 對假的 `LoadSink`，斷言沒有送出請求：`crates/dom_api/tests/it/link_style.rs`、`crates/dom_js/tests/it/fetch.rs`。
- 端到端（真的 renderer、本機的 server、DevTools）：`crates/shell/tests/it/devtools_log.rs`（ORB、CORP、`frame-ancestors`）。

## 參考資料

- [Content Security Policy Level 3](https://w3c.github.io/webappsec-csp/)
- [Subresource Integrity](https://w3c.github.io/webappsec-subresource-integrity/)
- [Mixed Content](https://w3c.github.io/webappsec-mixed-content/)、[Upgrade Insecure Requests](https://w3c.github.io/webappsec-upgrade-insecure-requests/)
- [Reporting API](https://w3c.github.io/reporting/)
- [Fetch](https://fetch.spec.whatwg.org/)（main fetch 的檢查、ORB、`nosniff`、bad port）
