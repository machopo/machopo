# RFC 0239 的細節：CSP 抓資源的 directive

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

這裡的清單是 2026-12-19 在 `main`（`d8b976bb`）上讀程式列的，行號是那時候的；三家的做法是讀原始碼的（Chromium 的檔案一部分是 `a1d1fbe9b7`，一部分是當天的 `main`；Firefox 和 WebKit 是 RFC 0237 開始時抓的那一份）。每一條後面寫它讀的是哪個檔案的哪個函式；沒有讀到的寫「沒讀」。

## 每一種請求從哪裡送出

### 文件（renderer 的 main thread）

| 請求 | `dom`／`dom_api` 的出發點 | renderer 送出的地方（`render_thread/documents.rs`） | `RequestDestination` |
| --- | --- | --- | --- |
| script：parser 等的、`defer`、不等 parser 的、module 和它 import 的、`modulepreload` | `dom` 的 `ScriptFetch` 佇列（`script.rs` 的 `queue_script`、`queue_parser_script`、`queue_module_fetch` 三個入口），`dom_api/src/script.rs:673` 拿走 | `start_script_fetch`（7626） | `Script` |
| `<link rel=stylesheet>` | `dom_api/src/link_style.rs:129` | `start_sheet_fetch`（7673） | `Style` |
| `@font-face` 的字型 | renderer 自己（style 要用到時） | `start_font_fetches`（4940） | `Font` |
| 圖片（已查） | `dom_api/src/image.rs:101` | `start_image_fetch`（7584） | `Image` |
| `fetch()`、XHR、`sendBeacon` | `dom` 的 `FetchRequest`（`is_xhr`、`is_beacon`、`keepalive`），`dom_js/src/frames.rs` | `start_fetch`（7390） | `Empty` |
| 同步 XHR | 同上 | `fetch_sync`（7488，`FetchResourceSync`） | `Empty` |
| `EventSource` | `dom` 的 `EventSourceCommand` | `eventsource.rs:126`（main thread 和 worker thread 共用） | `Empty` |
| `WebSocket` | `dom` 的命令 | `websocket.rs:286`（`WebSocketHostRequest::Open`，共用） | 不是 `ResourceRequest` |
| DevTools 重抓 stylesheet 的文字 | 不是文件要的 | `start_css_refetches`（6096） | `Style`；不查（DevTools 的請求） |

導覽：`BeginNavigation`（6332、6374、6908、7103）、`OpenUrl`（6791）、`CreateNewWindow`（6969）。`dom::FrameNavigation` 的 `To` 和 `Post` 分開，但 GET 的表單走 `To`，到 Browser 時和一般的導覽一樣；`BeginNavigationKind::To { url, replace, post_data }` 沒有「是表單送出的」。

### worker thread（`worker_thread.rs`）

| 請求 | 出發點 | `RequestDestination` |
| --- | --- | --- |
| dedicated worker 的主腳本 | `start`（690），送 `DedicatedWorkerCreated`（773）；請求是 `script_request`（2915） | `Worker` |
| shared worker 的主腳本 | `start_shared`（816），送 `ConnectSharedWorker`（848）；Browser 抓 | `SharedWorker` |
| `importScripts` | `fetch_script`（1289），同步載入 | `Script` |
| module 的 import | `start_module_fetch`（1367） | `Script` |
| `fetch()`、XHR | `start_fetch`（1312） | `Empty` |
| 同步 XHR | `load_with_timeout`（1162） | `Empty` |
| `EventSource`、`WebSocket` | 和文件共用的兩個模組 | 同上 |

建立 worker 的那一方（文件或另一個 worker）在 `dom_api` 的 `WorkerHost::start_worker`、`start_shared_worker`。

## 轉址誰跟

| 請求 | 誰跟 | 讀的地方 |
| --- | --- | --- |
| 文件的非同步子資源（script、stylesheet、字型、圖片、`fetch()`、XHR） | renderer：收到 `ReceivedRedirect`，回 `FollowRedirect` | `render_thread.rs` 的 `did_receive_redirect` |
| worker thread 的 `fetch()`、module、同步載入（`importScripts`、同步 XHR） | worker thread：每一跳都收到 `ReceivedRedirect` | `worker_thread.rs` 1210、2827 附近 |
| main thread 的同步 XHR | **Browser**：`ResourceClient::on_receive_redirect` 自己跟，跟過的清單和回應一起回來 | `render_process_host.rs`（`LoadKey::SyncResource`） |
| `EventSource` | **Browser**（net 跟：`AtRedirects::Follow`） | `render_process_host.rs` |
| dedicated worker 的主腳本 | **Browser**（`LoadKey::WorkerScript`，`AtRedirects::Follow`） | `render_process_host.rs` |
| shared worker 的主腳本 | **Browser** | `shared_worker.rs` |
| keepalive、`redirect: "follow"`、client 走了之後 | **Browser**（`HeldLoad::outlives_client`） | `render_process_host.rs` |
| 導覽 | Browser | `web_contents.rs` 的 `on_navigation_redirected` |
| `WebSocket` | 沒有人：3xx 不跟 | |

所以 renderer 看不到每一跳的是粗體的五列，四種請求（dedicated 和 shared 的主腳本算一種）。

### Browser 這一側現在有什麼

- `net` 的載入在轉址有兩種做法（`net::AtRedirects`）：`Wait`（告訴 client、等它的 handle 說跟）和 `Follow`（自己跟、不告訴任何人）。`EventSource` 和 worker 的主腳本是 `Follow`（`render_process_host.rs` 的 `fetch_for_renderer`、`shared_worker.rs`），其他是 `Wait`。
- 同步 XHR 是 `Wait`，但 Browser 的 `ResourceClient::on_receive_redirect` 當場就跟，把這一跳記進 `followed`，和回應一起回給 renderer。
- 放手的 keepalive：`HeldLoad::client_gone` 呼叫 `LoadHandle::detach`，之後 `net` 自己跟到完或到時間。
- renderer main thread 的 sync call（`task_queue.rs` 的 `sync_call_of`）是一則訊息等一個編號相同的回答；worker thread 的同步載入（`load_with_timeout`）是自己的迴圈，中間收得到 `ReceivedRedirect`。
- policy：文件的在 loader 的參數的 policy 容器裡（`set_loader_content_security_policies` 跟著 `<meta>` 更新），worker 的在 Browser 的 worker 記錄裡（`resolve_worker_content_security_policies`）。

## 三家的做法

### 一個請求問哪個 directive、nonce

- **Chromium**：`CSPDirectiveListAllowFromSource(csp, policy, type, document_url, url, url_before_redirects, redirect_status, reporting_disposition, …, nonce, integrity_metadata, parser_disposition)`（`csp_directive_list.cc`）。函式裡的順序：nonce 合就准；不是 parser 插入的而且有 `'strict-dynamic'` 就准；`integrity` 的 hash；最後比 URL。呼叫的人是 `BaseFetchContext::CheckCSPForRequestInternal`（`base_fetch_context.cc`），每一個請求和每一跳轉址都走它（`redirect_status`）。
- **Firefox**：`nsCSPContext::ShouldLoad` 到 `permitsInternal(…, aNonce, aParserCreated, …)`（`nsCSPContext.cpp`）；nonce 和「是不是 parser 建的」放在 load info 裡跟著請求走。
- **WebKit**：`ContentSecurityPolicy::allowScriptFromSource(url, sourcePosition, redirectResponseReceived, preRedirectURL, subResourceIntegrity, nonce)`、`allowStyleFromSource(…, nonce)`（`ContentSecurityPolicy.cpp`）。

### 轉址

- **Chromium**：
  - 非同步的：renderer 的 `ResourceLoader::WillFollowRedirect` 走上面那個函式。
  - 同步的：`ResourceRequestSender::SendSync`（`resource_request_sender.cc`）等一個事件，每一跳轉址在等著的那條 thread 上呼叫 `client->OnReceivedRedirect`，回 `FollowRedirect` 或 `CancelRedirect` 再繼續等。所以同步的 XHR 的每一跳 renderer 也查得到。
  - 放手的 keepalive：`KeepAliveURLLoader::WillFollowRedirect`（`keep_alive_url_loader.cc`）在 Browser 用 `policy_container_host_->policies().content_security_policies` 查 `connect-src`（`IsRedirectAllowedByCSP`），不准就 `ERR_BLOCKED_BY_CSP`；違規不回報（原始碼的 TODO）。
  - worker 的主腳本：renderer 在請求前查（`AbstractWorker::ResolveURL` 的 `AllowWorkerContextFromSource`，不准丟 `SecurityError`；`DedicatedWorker::Start` 的 `CheckAllowedByCSPForNoThrow`）。Browser 抓的那條路（`worker_script_fetcher.cc`、`worker_script_loader.cc`）裡沒有 CSP 的檢查，轉址只查「目標安不安全」和 same-origin 的模式。
  - `sendBeacon`：`ping_loader.cc` 的 `SendBeaconCommon`，`connect-src` 不准時不送、回傳 `true`（註解：模擬網路失敗）。
- **Firefox**：`nsContentPolicy::AsyncOnChannelRedirect`（`nsContentPolicy.cpp`）呼叫 `CSPService::ConsultCSPForRedirect`，照 load info 的 content policy type 查，worker 的也算。在 parent process 而且 channel 是 IPC 過來的時候直接放行（註解：沒有 request context、沒有發事件的目標，交給 content process 查），只有文件的載入（`DocumentLoadListener`）在 parent 查。worker 的 `ScriptLoader.cpp` 怎麼接這條沒讀。
- **WebKit**：`NetworkLoadChecker`（Network process）用 WebContent 送來的 CSP header 自己建一份 policy，`checkRedirection` 走 `isAllowedByContentSecurityPolicy`：照 destination，worker 和 shared worker 問 `allowWorkerFromSource`，`Script` 只有 `importScripts` 問 `allowScriptFromSource`（原始碼的 FIXME：其他 script 沒查），空的 destination 問 `allowConnectToSource`。請求前的檢查在 WebContent（`AbstractWorker.cpp` 的 `allowWorkerFromSource`、`WebSocket.cpp` 和 `PingLoader.cpp` 的 `allowConnectToSource`）。Network process 查到的違規送回 WebContent：`NetworkResourceLoader` 是那份 policy 的 client，`enqueueSecurityPolicyViolationEvent` 送 `WebPage::EnqueueSecurityPolicyViolationEvent`，console 的訊息送 `WebPage::AddConsoleMessage`。

### 導覽

- **Chromium**：`NavigationRequest::CheckContentSecurityPolicy`（`navigation_request.cc`）。
  - `about:` 的 URL 和 same-document 的不查。
  - `frame-src` 對 parent 的 policy（`policy_container_builder_->ParentPolicies()`）；不准是 `ERR_BLOCKED_BY_CSP`（錯誤頁）。
  - `form-action` 對發起者的 policy，只在 `begin_params_->is_form_submission` 時查，回應的那一次不查；不准是 `ERR_ABORTED`（沒有錯誤頁）。
  - 三個呼叫點：開始、轉址、回應。report-only 的先查，再查強制的。
  - 發起的文件已經走掉時用一個不做事的 context，事件不會發在別的文件上。
  - 違規送回 renderer：`RenderFrameHostCSPContext::ReportContentSecurityPolicyViolation` 經 `ReportCSPViolation`；`SanitizeDataForUseInCspViolation` 把 `frame-src` 的被擋的 URL（跨源時）和來源位置（跨源時）砍到只剩 origin。
- **WebKit**：`FrameLoader.cpp` 的 `allowFormAction`（送出前和轉址）、`PolicyChecker.cpp` 的 `allowChildFrameFromSource`，都在 WebContent。
- **Firefox**：沒讀（文件的載入在 parent 的 `DocumentLoadListener` 查轉址，上面 `nsContentPolicy.cpp` 的註解）。

## WPT

`content-security-policy/` 裡和這份有關的目錄（還沒有跑；數字在做的時候記到 `progress.md`）：

- `connect-src/`：`fetch()`、XHR、同步 XHR、`sendBeacon`、`EventSource`、`WebSocket`、keepalive，各有 allowed、blocked 和 `redirect-to-blocked`；worker 和 shared worker 裡的 `connect-src`。同步 XHR 和 `EventSource` 的 `redirect-to-blocked` 會等 `securitypolicyviolation`：Browser 查到的違規要回得到文件。WebTransport、JSON 和 text 的 import 的沒有對應的功能。
- `worker-src/`：dedicated 和 shared 的 fallback 鏈（`worker-src`、`child-src`、`script-src`、`default-src`）；service worker 的沒有對應的功能。裡面沒有主腳本轉址的測試。
- `inside-worker/`：worker 裡的 `connect-src`、`script-src`、report-only。
- `frame-src/`、`child-src/`：allowed、blocked、轉址、`about:blank`、same-document 的導覽、sandbox 的 iframe。
- `form-action/`：allowed、blocked、GET、轉址、`target=_blank` 和 frame、`javascript:` 的。
- `font-src/`、`default-src/`、`navigation/`、`gen/`、`svg/`、`resource-hints/`、`media-src/`、`object-src/`，和 `script-src/`、`style-src/` 裡只靠 URL 和 nonce 的。

## 參考資料

- CSP3：<https://w3c.github.io/webappsec-csp/>（「Get the effective directive for request」、「script directives pre-request check」、「Should navigation request of type be blocked by Content Security Policy?」）。
- Fetch：<https://fetch.spec.whatwg.org/>（main fetch 和 HTTP-redirect fetch 裡呼叫 CSP 的地方）。
