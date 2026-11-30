# RFC 0145 的細節：Cross-origin isolation（COEP、`crossOriginIsolated`、`SharedArrayBuffer`）

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 現況

2026-11-30 在 `main`（`ffe96aca`）上盤點。

### 實測

用 automation pipe 在 `about:blank` 上跑（debug build，Linux）：

| 項目 | 結果 |
| --- | --- |
| window 的 `typeof SharedArrayBuffer` | `"function"` |
| dedicated worker（`blob:`）的 `typeof SharedArrayBuffer` | `"function"` |
| 主 thread 的 `Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 0)` | `"timed-out"`（能等） |
| `new WebAssembly.Memory({initial: 1, maximum: 1, shared: true}).buffer instanceof SharedArrayBuffer` | `true` |
| `typeof self.crossOriginIsolated` | `"undefined"` |

### 程式

| 項目 | 現在 | 在哪裡 |
| --- | --- | --- |
| COEP 的解析 | 沒有；COOP 的測試確認不讀 `cross-origin-embedder-policy` | `net/src/cross_origin_opener_policy.rs` 的測試 |
| CORP 的 embedder policy | 只有 `UnsafeNone`，`url_loader` 一律給預設值 | `net/src/corp.rs` 的 `EmbedderPolicy`、`blocks`；`net/src/url_loader.rs` |
| CORP 檢查的範圍 | renderer 的 `no-cors` 請求、redirect 的每一步；iframe 的導覽不檢查 | `net/src/url_loader.rs` |
| COOP | 四個值，沒有 `same-origin-plus-COEP`（`same-origin-plus-coep` 這個 token 是 `unsafe-none`）、不讀 `-Report-Only` | `net/src/cross_origin_opener_policy.rs`；`browser/src/cross_origin_opener_policy.rs` 的 `requires_swap` |
| COOP 記在哪裡 | main frame 的 `FrameTreeNode.opener_policy`、`LoaderParams.opener_policy`、`NavigationRequest.opener_policy`、blob URL 的 `Entry.opener_policy` | `browser/src/frame_tree.rs`、`render_process_host.rs`、`navigation_request.rs`、`net/src/blob.rs` |
| policy container | 沒有；`about:blank`、`srcdoc` 只繼承 origin 和 sandbox | `browser/src/frame_tree.rs` |
| `SiteInfo` | `Web { site, origin: Option<Origin> }`（origin 的維度預留給 `Origin-Agent-Cluster: ?1`，一律 `None`）、`File`、`BuiltIn`；沒有隔離的維度 | `browser/src/site_info.rs` |
| process 的鎖 | `RenderProcessHost.site_info`，`register_loader` 用 `allows_origin` 或 `allows` 檢查 | `browser/src/render_process_host.rs` |
| `BrowsingInstance` | 只有 `BrowsingInstanceId`，沒有自己的結構；換的原因 `OpenerPolicy`、`Security` | `browser/src/site_instance.rs`；`web_contents.rs` 的 `browsing_instance_swap` |
| V8 的 `SharedArrayBuffer` | 沒有 `--enable-sharedarraybuffer-per-context`，每個 global 都有 | `bindings/src/platform.rs` |
| `Atomics.wait` | `CreateParams` 的預設（允許），window 和 worker 都能等 | `bindings/src/script_state.rs` |
| 序列化的 `SharedArrayBuffer` | 一律 `DataCloneError`（postMessage、`MessagePort`、`structuredClone`、`history.state` 共用） | `dom_js/src/serialize.rs` |
| 計時器 | `coarsen`：往下取到 100 µs 的倍數，沒有 jitter；`performance.now()`、`timeOrigin`、Navigation Timing、`Event.timeStamp`、rAF、IntersectionObserver、idle 的 deadline 用它 | `dom_api/src/event.rs` 的 `coarsen` |
| `crossOriginIsolated`、`isSecureContext` | 都沒有；DevTools 寫死 `NotIsolated` | `renderer/src/render_thread/page_agent.rs` |
| worker | 只有 dedicated worker；IO thread 載入腳本，renderer 的 `worker_script()` 只看狀態、MIME 和 `nosniff`，不留 header | `browser/src/render_process_host.rs`；`renderer/src/worker_thread.rs` |
| Reporting、Permissions Policy | 都沒有 | |
| isolate | window 的引擎一個、每個 worker 一個 | `bindings/src/script_state.rs`、`dom_js/src/engine.rs`、`dom_js/src/worker.rs` |

rusty_v8 的 fork 已經有這份要用的：`SharedArrayBuffer::get_backing_store`、`with_backing_store`、`ValueSerializerImpl::get_shared_array_buffer_id`、`ValueDeserializerImpl::get_shared_array_buffer_from_id`、`CreateParams::allow_atomics_wait`、`Isolate::set_allow_atomics_wait`。沒有綁的：`Isolate::SetSharedArrayBufferConstructorEnabledCallback`、`Isolate::InstallConditionalFeatures`。

## Chromium 的對應

2026-11-30 讀 chromium.googlesource.com 的 `main`。

| 部分 | Chromium | 這份 |
| --- | --- | --- |
| COEP 的解析 | `services/network/public/cpp/cross_origin_embedder_policy_parser.cc` 的 `ParseCrossOriginEmbedderPolicy`：structured headers 的 Item，`require-corp`、`credentialless` 以外是 `kNone`；`report-to` 參數是 endpoint；`-Report-Only` 同一個 parser | 一樣，不讀 `-Report-Only` 和 `report-to` |
| secure context | `NavigationRequest::ComputeCrossOriginEmbedderPolicy`：top-level creation URL 不是 potentially trustworthy 時是 `unsafe-none` | 一樣 |
| 誰執行 | Browser 把 COEP 放進每個 `URLLoaderFactory` 的 `ClientSecurityState`，network service 的 `URLLoader` 在 redirect 和回應時呼叫 `CrossOriginResourcePolicy::IsBlocked` | Browser 的 `LoaderParams` 帶 policy container，`net` 的 `url_loader` 檢查 |
| `credentialless` | `url_loader_util.cc` 的 `WebPoliciesAllowCredentials`：`no-cors`、client 的 COEP 是 `credentialless`、不同源時不送不存 cookie | 一樣 |
| iframe | `NavigationRequest::EnforceCOEP`（parent 的 COEP 下 CORP，`IsNavigationBlocked`）、`CheckResponseAdherenceToCoep`（`CoepBlockIframe`） | 一樣，在 `prepare_subframe_commit` 和 redirect |
| local scheme 的繼承 | `NavigationPolicyContainerBuilder::ComputeFinalPolicies`：history 的、`srcdoc` 照 parent、其他照 initiator | 一樣；`blob:` 照登記時的 |
| dedicated worker | `DedicatedWorkerHost::DidStartScriptLoad`（local scheme 照 creator，否則照回應）、`CheckCOEP`；`crossOriginIsolated` 和 agent cluster 照 owner | 一樣；`data:` 的照 HTML 一律不是 isolated |
| 隔離 | `NavigationRequest::ComputeWebExposedIsolationInfo`；`WebExposedIsolationInfo`（含最上層的 origin）在 `BrowsingInstance`、`SiteInfo`、`ProcessLock` 裡，`AreCompatible` 比較 | `WebExposedIsolation` 在 `BrowsingInstance` 和 `SiteInfo` 裡，process 的鎖比較 |
| capability | renderer 的 `LocalDOMWindow::CrossOriginIsolatedCapability`：agent 是 isolated，而且 permissions policy 的 `cross-origin-isolated` 允許（預設 `self`） | Browser 在 commit 時算好給 renderer，只照預設 allowlist |
| `SharedArrayBuffer` | `--enable-sharedarraybuffer-per-context` 加 `SetSharedArrayBufferConstructorEnabledCallback`，`InstallConditionalFeatures` 時裝 | 一樣（fork 加綁定） |
| 共用 | `V8ScriptValueSerializer` 送出端檢查 capability；`locked_to_sender_agent_cluster`，`MessagePort::CreateMessageEvent` 在 agent cluster 不同時送 `messageerror` | 一樣 |
| `Atomics.wait` | `V8PerIsolateData::AllowAtomicWaits` = 不是主 thread | window 的 isolate 不允許 |
| 計時器 | `TimeClamper`：5 µs 或 100 µs，往下取整後照 MurmurHash3(時間 ^ secret) 和門檻決定進位；process 一個 secret | 一樣 |

### 沒有照做的

- **capability 在哪裡算**：Chromium 在 renderer 照 agent 和 permissions policy 算，Browser 只拿它抓行為不正常的 renderer。machopo 沒有 permissions policy，預設 allowlist 只看 origin，Browser 在 commit 時就知道，直接給。
- **shared worker、service worker**：machopo 沒有。Chromium 的 shared worker 一律不是 isolated（process 在知道它的 COEP 之前就分配了，crbug 40122193），service worker 只要 COEP 就是。

## 設計選擇的比較

各條的結論在 `README.md` 的「已決定的事項」。

### 第 2 條：COEP 在哪裡執行

renderer 被攻破時，B 等於沒有 COEP：它可以把跨源、沒有 CORP 的回應讀進 isolated 的 process，再用 `SharedArrayBuffer` 做的計時器讀出 process 裡的東西。A 是 Chromium 的做法，也和 machopo 的 CORP、ORB 一致（`net` 只信 Browser 給 loader 的）。成本：`LoaderParams` 多一個欄位，`url_loader` 拿 loader 的而不是預設值。

### 第 3 條：policy container

COEP 和 COOP 不同：COOP 只看最上層的文件，COEP 每份文件、每個 worker 都有，而且要照 local scheme 的規則繼承（`about:blank`、`srcdoc` 照 parent，`data:` 照 initiator，`blob:` 照做出它的文件）。B 要在 `FrameTreeNode`、`Committing`、`LoaderParams`、`NavigationRequest`、blob URL、worker 各加一個欄位，繼承的規則在導覽、彈出視窗、worker 各寫一次。A 把它們收成一個結構，繼承只寫一次；COOP 搬進去（行為不變），之後的 CSP（現在只有 `frame-ancestors`，不記在文件上）、referrer policy 有地方放。Chromium 的 `PolicyContainerHost` 還放 CSP、referrer policy、`is_credentialless`、sandbox、IP address space，這份只放 COOP、COEP。

### 第 4 條：隔離放進 process 模型

machopo 換 `BrowsingInstance` 時一定換 renderer，彈出視窗和子 frame 只在同一個 `BrowsingInstance` 裡共用。COOP 的表本來就讓 `same-origin-plus-COEP` 和其他值換 `BrowsingInstance`，所以 isolated 和不是的文件已經不會在同一個 `BrowsingInstance`。`SiteInfo` 的隔離維度是第二道：process 的鎖在 Browser 端拒絕 isolated 的 renderer 載入不是 isolated 的文件（例如 renderer 自己發起的導覽、之後 OOPIF 的 process 重用），和 Chromium 的 `ProcessLock` 一樣。B（logical）不給 capability，頁面拿不到 `SharedArrayBuffer`，做了等於只多了限制。

`--single-process`：所有 renderer 是 browser process 的 thread，沒有 process 隔離。HTML 給這種情況 logical，Chromium 的 `--single-process` 照樣給。它是開發和 CI 的一種跑法（WPT 有兩種模式），照 Chrome 給，兩種模式的結果才一樣。

### 第 5 條：`SharedArrayBuffer` 怎麼收回

V8（`init/bootstrapper.cc` 的 `Genesis::InitializeGlobal_sharedarraybuffer`、`execution/isolate.cc` 的 `Isolate::InstallConditionalFeatures`、`IsSharedArrayBufferConstructorEnabled`）：沒有 `--enable-sharedarraybuffer-per-context` 時建 context 就把 `shared_array_buffer_fun` 用 `DONT_ENUM` 裝在 global 上；有的時候不裝，embedder 呼叫 `InstallConditionalFeatures` 時問 callback（沒有 callback 是不可以），可以而且還沒有才裝。

Chromium：`content/renderer/render_process_impl.cc` 設這個 flag（`features::kSharedArrayBuffer` 或企業政策 `SharedArrayBufferUnrestrictedAccessAllowed` 時不設）；Blink 的 `V8Initializer` 註冊 callback，回答 `ExecutionContext::SharedArrayBufferTransferAllowed()`（capability、runtime feature、scheme 的白名單、reverse origin trial、企業政策，任一成立）；`LocalWindowProxy::InstallConditionalFeatures` 在 context 建好時、origin trial 的 token 之後生效時呼叫 V8 的。callback 的結構是為了「context 建好之後才決定」（Chrome 92 收回 `SharedArrayBuffer` 時的 reverse origin trial，桌面延到 Chrome 124）。

比較過的三種：

| | 預設 | 漏了一條建 realm 的路 | 改 fork |
| --- | --- | --- | --- |
| A：照預設裝，不是 isolated 的刪掉（HTML 的寫法） | 有 | 不該有的頁面拿到 | 不用 |
| B：照 Chromium，flag 加 callback、`InstallConditionalFeatures` | 沒有 | 只是少了功能 | 綁兩個 API（C++），發新的 release |
| C：打開 flag，isolated 的由 machopo 自己裝（從長度 0 的 `SharedArrayBuffer` 的 prototype 拿 constructor） | 沒有 | 只是少了功能 | 不用 |

選了 B（「已決定的事項」第 5 條）。對頁面來說三種一樣：global 上沒有 `SharedArrayBuffer`，`Atomics` 在，共享的 `WebAssembly.Memory` 照舊建得出來、它的 buffer 照舊是 `SharedArrayBuffer`（WPT 的 `no-coop-coep.https.any.js` 靠這個）。

### 第 6 條：計時器

jitter 讓「把很多次量測平均」拿不到比精度細的時間（確定的 jitter 對同一段時間的結果一樣，平均消不掉）。成本：每個 process 一個 secret、一個雜湊；`coarsen` 要知道 realm 是不是 isolated。現有的測試裡斷言時間是 100 µs 的倍數的要改成容許進位。

### 第 7 條：`cross-origin-isolated` 這個 feature

只照預設 allowlist 時，跨源的 iframe 在 isolated 的頁面裡沒有 capability（Chrome 在沒有 `allow` 時也一樣），WPT 的 `cross-origin-isolated-permission-iframe.https.window.js` 裡要 `allow` 的子測試失敗。整套的 Permissions Policy（header 的解析、`allow` 的解析、容器的 policy、繼承、`document.featurePolicy`）是另一份的大小。

## WPT

本地 `../third_party/wpt` 的數字（2026-11-30）：

- `html/cross-origin-embedder-policy/`：77 個測試檔（共 153 個檔），約 200 個 test。不算 `credentialless/` 的 55 個裡，用到 `new Worker(` 16、service worker 15、CacheStorage 9、`window.open` 6、`SharedWorker` 5、`BroadcastChannel` 4、dispatcher 的 executor 5。報告的約 14 個（`reporting-*`、`report-only-require-corp`、`cache-storage-reporting-*`、`multi-globals/workers-coep-report`、`credentialless/reporting-*`），約 10 個要 `ReportingObserver` 或 endpoint。
- `credentialless/`：22 個測試，20 個用 `/common/dispatcher/dispatcher.js`，10 個用彈出視窗，5 個用 service worker。
- `html/anonymous-iframe/`（`<iframe credentialless>`）：18 個，tentative，不在範圍內。
- `html/infrastructure/safe-passing-of-structured-data/shared-array-buffers/`：18 個測試（約 39 個 subtest），16 個用 `SharedArrayBuffer`、9 個用 worker、3 個 `SharedWorker`、3 個 `BroadcastChannel`、3 個 `WebAssembly.Memory`；大多用 `.headers` 檔送 COOP 和 COEP。
- 現在已經跑、會跟著變的：COOP 的 `coep-navigate-popup`、`coep-blob-popup`、`coep-redirect`、`coep-with-*` 的 `crossOriginIsolated` 子測試、`coop-coep-sandbox`；`hr-time/timing-attack`、`hr-time/clamped-time-origin`；structured clone 的 growable `SharedArrayBuffer`（`structured-clone.any.js`、`messagechannel.any.js`、`window-postmessage.window.js`、`workers/semantics/structured-clone/dedicated.html`）；`workers/postMessage_block.https.html`；`navigating-across-documents/failure-check-sequence.https` 的三個 COEP 子測試。

## 參考資料

- HTML：「Cross-origin opener policies」、「Cross-origin embedder policies」（「obtain an embedder policy」、「check a navigation response's adherence to its embedder policy」、「check a global object's embedder policy」）、「cross-origin isolation mode」、「set up a window environment settings object」、「obtain a similar-origin window agent」。
- Fetch：「cross-origin resource policy check」、「cross-origin embedder policy allows credentials」。
- HR-Time：「coarsen time」。
- Chromium：`services/network/public/cpp/cross_origin_embedder_policy_parser.cc`、`cross_origin_resource_policy.cc`、`url_loader_util.cc`；`content/browser/renderer_host/navigation_request.cc`、`navigation_policy_container_builder.cc`；`content/browser/worker_host/dedicated_worker_host.cc`；`content/browser/web_exposed_isolation_info.h`、`agent_cluster_key.h`；`third_party/blink/renderer/core/timing/time_clamper.cc`；`third_party/blink/renderer/bindings/core/v8/serialization/v8_script_value_serializer.cc`。
- [SharedArrayBuffer updates in Android Chrome 88 and Desktop Chrome 92](https://developer.chrome.com/blog/enabling-shared-array-buffer)。
