# RFC 0145：Cross-origin isolation（COEP、`crossOriginIsolated`、`SharedArrayBuffer`）

- 開始日期：2026-11-30
- 狀態：✅ 已完成：2026-12-01
- 進度和驗收：`progress.md`
- 細節：`details.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 **`X`**（M3 的最後一塊），接在 `W2`（[RFC 0141](../0141-cross-origin-opener-policy/README.md)，COOP）和 [RFC 0128](../0128-orb/README.md)（CORP）之後。

## 摘要

照 HTML 和 Chrome 做 cross-origin isolation：Browser 讀文件和 dedicated worker 的回應的 `Cross-Origin-Embedder-Policy`（`require-corp`、`credentialless`），記在每份文件的 policy container 裡，綁在它的 loader 上；`net` 照它檢查子資源的 CORP（`credentialless` 時跨源的 `no-cors` 請求不帶 cookie），Browser 照 parent 的檢查 iframe 的導覽回應。最上層文件 COOP `same-origin` 又有 COEP 時，COOP 的值是 `same-origin-plus-COEP`，換到一個 cross-origin isolated 的 `BrowsingInstance`：它的 renderer 只放 isolated 的文件（`SiteInfo` 加隔離的維度）。renderer 照 Browser 給的隔離狀態給 `self.crossOriginIsolated`、只在 isolated 的 realm 裝上 `SharedArrayBuffer`（照 Chromium 的 per-context callback）、讓 `SharedArrayBuffer` 在同一個 agent cluster 裡用 `postMessage` 共用（window 和它的 dedicated worker 之間共用同一塊記憶體）、計時器照 Chrome 的 `TimeClamper` 降到 5 µs 或 100 µs 加上確定的 jitter。主 thread 照 Chrome 不能 `Atomics.wait`。

## 動機

現況（2026-11-30 盤點，`details.md` 的「現況」）：

- **`SharedArrayBuffer` 在每個頁面都有**：V8 沒有打開 `--enable-sharedarraybuffer-per-context`，`SharedArrayBuffer` 裝在每個 window 和 worker 的 global 上，主 thread 也能 `Atomics.wait`（實測回傳 `"timed-out"`），共享的 `WebAssembly.Memory` 也建得出來。只有 `postMessage` 和 `structuredClone` 一律丟 `DataCloneError`，所以拿到了也共用不了。Chrome 92 起只有 cross-origin isolated 的頁面有 `SharedArrayBuffer`（Spectre：共享記憶體能做出高精度的計時器），主 thread 一律不能 `Atomics.wait`。`docs/limitations.md` 寫「machopo 沒有 `SharedArrayBuffer`」，寫錯了。
- **沒有 COEP**：CORP 的檢查（RFC 0128）的 embedder policy 寫死成 `unsafe-none`；iframe 的導覽不看 CORP；COOP 的 `same-origin-plus-COEP` 做不出來，有 COOP 和 COEP 的文件當成 `same-origin`。
- **沒有 `crossOriginIsolated`**：window 和 worker 都沒有這個屬性，WPT 有好幾個測試因此失敗（`hr-time/clamped-time-origin`、structured clone 的 growable `SharedArrayBuffer`、COOP 的 `coep-*`）。DevTools 的 `crossOriginIsolatedContextType` 寫死成 `NotIsolated`。
- **計時器一律 100 µs、沒有 jitter**：Chrome 的 `TimeClamper` 對 isolated 的頁面是 5 µs，其他 100 µs，都加上確定的 jitter。
- **沒有 policy container**：COOP 只記在 Browser 的 main frame 上，iframe、worker 和 `about:blank`、`srcdoc`、`blob:`、`data:` 的文件沒有可以繼承的 policy。COEP 是每份文件和每個 worker 的，需要它。

目標：

1. Browser 讀、記住、繼承 COEP（文件、iframe、dedicated worker；只在 secure context），`net` 和 Browser 照它擋子資源和 iframe，`credentialless` 時跨源的 `no-cors` 請求不帶 credentials。
2. COOP + COEP 的最上層文件是 cross-origin isolated：換到 isolated 的 `BrowsingInstance`，isolated 和不是 isolated 的文件不共用 renderer。
3. `self.crossOriginIsolated`、`self.origin`（window、dedicated worker）；`SharedArrayBuffer` 只留給 isolated 的 realm；isolated 時 `SharedArrayBuffer` 可以在同一個 agent cluster 裡 `postMessage`（window 和 window、window 和 dedicated worker），不同時照 Chrome 送 `messageerror`。
4. 主 thread 不能 `Atomics.wait`（和 isolation 無關，照 Chrome）。
5. 計時器照 Chrome 的 `TimeClamper`：isolated 5 µs、其他 100 µs，加上確定的 jitter。
6. WPT：`html/cross-origin-embedder-policy/`（報告和 credentialless iframe 以外的）、`html/infrastructure/safe-passing-of-structured-data/shared-array-buffers/`、COOP 的 `coep-*`、`hr-time` 的 isolated 的子測試。

要解決的 `docs/limitations.md` 的限制：

- 「Bindings 和 DOM API」的 bytes 那一條裡「machopo 沒有 `SharedArrayBuffer`」（改成照實寫：只有 cross-origin isolated 的頁面有）；
- `Performance` 那一條的「沒有 `crossOriginIsolated`」；
- 時間那一條的「時間降到 100 µs，沒有 Chrome 的 jitter」；
- COOP 那一條的「`same-origin-plus-COEP`（沒有 COEP，有 COEP 的文件當成 `same-origin`）」；
- dedicated worker 那一條裡「machopo 還沒有 COEP、policy container」的部分。

不在範圍內：

- **Reporting**：COEP 的違規報告、`Cross-Origin-Embedder-Policy-Report-Only`、`report-to`（沒有 Reporting API；和 COOP 的報告一起，之後另一份 RFC）。報告的 WPT（約 14 個）停用。
- **`<iframe credentialless>`**（WPT 的 `html/anonymous-iframe/`，tentative）：要每個 page 的 nonce 分開網路和儲存。COEP 的 `credentialless` 值在範圍內，屬性不在。
- **shared worker、service worker**：machopo 沒有。
- **Permissions Policy**：沒有 `Permissions-Policy` header 和 iframe 的 `allow`；`cross-origin-isolated` 這個 feature 照它的預設 allowlist（`self`）算（「已決定的事項」第 7 條）。
- **`document.domain` 和 `Origin-Agent-Cluster`**：[RFC 0140](../0140-document-domain/README.md)（`G`）還沒做。做的時候 isolated 的 agent cluster 一律照 origin（`Origin-Agent-Cluster: ?0` 不看，`document.domain` 的 setter 不做事），寫進 RFC 0140。
- `performance.measureUserAgentSpecificMemory()`、Temporal 的精度。

## 設計概要

給網頁的作者：

- 頁面回應帶 `Cross-Origin-Opener-Policy: same-origin` 和 `Cross-Origin-Embedder-Policy: require-corp`（或 `credentialless`），在 HTTPS（或 `localhost`）上載入，`self.crossOriginIsolated` 是 `true`，有 `SharedArrayBuffer`，可以把它 `postMessage` 給自己的 dedicated worker，兩邊看到同一塊記憶體；`performance.now()` 的精度是 5 µs。
- 這樣的頁面裡，跨源的子資源（`<img>`、`<script>`、`no-cors` 的 `fetch()`）要帶 `Cross-Origin-Resource-Policy`（`require-corp`），或者不帶 cookie 載入（`credentialless`）；跨源的 iframe 要帶 CORP，而且自己也要有 COEP。沒有的被擋下，和 Chrome 一樣（網路錯誤；iframe 是錯誤頁）。
- 沒有 isolation 的頁面沒有 `SharedArrayBuffer`（共享的 `WebAssembly.Memory` 照舊能建，和 Chrome 一樣），`crossOriginIsolated` 是 `false`，計時器 100 µs。
- 主 thread 的 `Atomics.wait` 丟 `TypeError`，worker 裡照舊能用。

給改 machopo 的人：

- **policy container**（Chromium 的 `PolicyContainerPolicies`）：Browser 為每份文件和每個 dedicated worker 記一份（COOP、COEP，之後 CSP、referrer policy 也放進來），照 Chromium 的規則繼承（`about:blank`、`srcdoc` 照 parent 或 initiator，`blob:` 照做出它的文件，`data:` 照 initiator）。loader 帶著它，`net` 只信 Browser 給的。子 frame 的文件的 COOP 是最上層文件的（同源時），它把別的視窗導覽到 `about:blank` 時，那份文件繼承到的才不會換 `BrowsingInstance`。
- **隔離的維度**：`SiteInfo` 和 `BrowsingInstance` 帶著隔離狀態（不是 isolated，或 isolated 和最上層的 origin，Chromium 的 `WebExposedIsolationInfo`），process 的鎖拒絕不相符的。renderer 在 commit 時拿到每份文件的 `crossOriginIsolated`（capability：agent 是 isolated，而且 `cross-origin-isolated` 在這份文件可以用）。
- **V8**：照 Chromium 打開 `--enable-sharedarraybuffer-per-context`，V8 建 context 時不裝 `SharedArrayBuffer`；rusty_v8 的 fork 綁 per-context 的 callback 和 `InstallConditionalFeatures`（release `machopo-v152.2.0-32`），realm 建好時 V8 問 callback，有 capability 的才裝上（「已決定的事項」第 5 條）。主 thread 的 isolate 關掉 `allow_atomics_wait`；序列化的 `SharedArrayBuffer` 帶著它的 backing store，只在同一個 agent cluster 裡反序列化。

## 詳細設計

每一個用到的地方、Chromium 的對應和沒選的做法在 `details.md`。

### `net`

- 解析 `Cross-Origin-Embedder-Policy`（`sfv` 的 Item，只認 token `require-corp`、`credentialless`，其他和壞的是 `unsafe-none`；參數不看），只在 secure context 的回應有（Chromium 的 `ParseCrossOriginEmbedderPolicy`，「obtain an embedder policy」）。`-Report-Only` 不讀。
- `corp::EmbedderPolicy` 加上 `RequireCorp`、`Credentialless`：`require-corp` 時沒有 CORP 的跨源回應當成 `same-origin`（`CorpNotSameOriginAfterDefaultedToSameOriginByCoep`）；`credentialless` 時只有帶 credentials 的請求要 CORP。
- `url_loader` 的 embedder policy 不再是預設值，是 loader 的（Browser 給的）；`credentialless` 時跨源的 `no-cors` 請求不送也不存 cookie，每一步 redirect 照新的 URL 重新判斷（Fetch 的「cross-origin embedder policy allows credentials」，Chromium 的 `WebPoliciesAllowCredentials`）。
- COOP 的 `same-origin` 遇到 COEP 是 `require-corp` 或 `credentialless` 時變成 `SameOriginPlusCoep`（Chromium 的 `AugmentCoopWithCoep`）。
- blob URL 的登記從記一個 COOP 改成記做出它的文件的 policy container。
- HTTP cache 照請求帶不帶 credentials 分開（key 的第一欄 `1/` 或 `0/`，Chromium 的 `SplitCacheByIncludeCredentials`；Chrome 預設沒打開，「已決定的事項」第 13 條）：`credentialless` 的頁面拿掉 credentials 的請求，不會拿到別人帶 credentials 存下的回應。

### Browser

- **policy container**：`PolicyContainer { opener_policy, embedder_policy, is_web_secure_context }`，取代 `FrameTreeNode`、`LoaderParams`、`NavigationRequest`、blob URL 的 `opener_policy`。導覽回應的照回應的 header；local scheme（`about:`、`blob:`、`data:`）的照繼承的規則（`srcdoc` 照 parent，其他照 initiator，`blob:` 照登記的）。子 frame 的文件（初始 `about:blank`、`javascript:` 的文件也是）的 COOP 是最上層文件的（同源時，Chromium 的 "Set embedded documents' cross-origin-opener-policy from their top level"），不同源的沒有。dedicated worker 的：腳本的 final URL 是 `blob:` 時照做出那個 blob URL 的文件或 worker（HTML 的「create a policy container from a fetch response」：blob URL entry 的環境的），`about:`、`data:` 時照 owner 的，否則照腳本的回應。session history 的 entry 記著 local scheme 文件的，上一頁、下一頁時照它（Chromium 一樣）。sandbox flags 照舊分開記。
- **iframe 的導覽**（`prepare_subframe_commit` 和 redirect 的每一步）：
  - parent 的 COEP 不是 `unsafe-none` 時，跨源的回應要 CORP（`IsNavigationBlocked`，navigation 一律算帶 credentials，所以 `credentialless` 也要）；
  - parent 的 COEP 是 `require-corp` 或 `credentialless`，子文件的不是時擋下（「check a navigation response's adherence to its embedder policy」，`CoepFrameResourceNeedsCoepHeader`）；
  - 擋下的 commit 錯誤頁（`net::ERR_BLOCKED_BY_RESPONSE`），和 Chrome 一樣。
- **dedicated worker**：IO thread 載入腳本之後算 worker 的 COEP，owner 的是 `require-corp` 或 `credentialless`、worker 的不是時載入失敗（worker 的 `error` 事件；「check a global object's embedder policy」）。
- **隔離**：
  - 最上層文件的 COOP 是 `SameOriginPlusCoep` 時，它是 cross-origin isolated：`WebExposedIsolation::Isolated(最上層的 origin)`，否則 `NotIsolated`。COOP 的比較照現有的表（`same-origin` 和 `same-origin-plus-COEP` 不同，換 `BrowsingInstance`）。
  - `SiteInfo` 加 `isolation`，`BrowsingInstance` 記著它的；子 frame 和彈出視窗的初始文件照 `BrowsingInstance` 的。`admits`、`allows`、`allows_origin`（process 的鎖）在隔離狀態不同時不相符，`instance_for` 不重用不相符的 renderer。
  - `--single-process` 也照 Chrome 給 capability（concrete）：它是開發用的模式。
  - renderer：`CommitNavigation` 帶這份文件的 `cross_origin_isolated`（agent 是 isolated，而且這份文件和一路往上的祖先都同 origin，照 `cross-origin-isolated` 的預設 allowlist `self`）。dedicated worker 的照 owner 的（`data:` 的 worker 一律不是）。

### renderer、`dom_api`、`dom_js`、`bindings`

- `self.crossOriginIsolated`、`self.origin`：`Window` 和 `WorkerGlobalScope` 的屬性，capability 記在 realm 的 `ExecutionContext` 上：window 的是建它的參數（engine 的 `create_sandboxed_window`，「已決定的事項」第 10 條），iframe 和彈出視窗的初始 `about:blank` 照 creator，沿用初始 `about:blank` 的 window 的文件照它 commit 的，worker 照 `WorkerGlobalParams`。
- `SharedArrayBuffer`：`bindings` 把 `--enable-sharedarraybuffer-per-context` 釘在 platform 的 flag 裡、提供 callback 的 trampoline（`set_shared_array_buffer_check`，從 context 開 callback scope，`unsafe` 只在這裡）；`dom_js` 的 callback 從 context 的 global 找到 window 或 worker global，回答它的 capability（「已決定的事項」第 9 條），realm 建好時（window、初始 `about:blank`、沿用 window 的文件、worker）呼叫 `InstallConditionalFeatures`。`Atomics` 照舊有。rusty_v8 的 fork 加這兩個 API 的綁定（`binding.cc` 和 Rust 的包裝，標上 `machopo:`），發了一版新的 release。
- `postMessage`、`structuredClone`、`MessagePort`：
  - 送出端：有 `SharedArrayBuffer` 時，不是 isolated 的丟 `DataCloneError`（「SharedArrayBuffer transfer requires self.crossOriginIsolated.」，照 Chrome 的訊息）；存起來的（`history.state`）一律丟。
  - 序列化帶著 backing store（`v8::SharedRef<BackingStore>`，`ValueSerializerImpl::get_shared_array_buffer_id`），訊息記著送出端的 agent cluster（`SerializedMessage::agent_cluster`，Blink 的 `IsLockedToAgentCluster`）；收到的一端 agent cluster 不同時反序列化失敗、改送 `messageerror`，相同時用同一個 backing store 建 `SharedArrayBuffer`（`get_shared_array_buffer_from_id`、`with_backing_store`）。User Timing 的 `detail` 存成 bytes，帶不了記憶體，照舊 `DataCloneError`（Chrome 不同，記在 `docs/limitations.md`）。
  - agent cluster（`dom` 的 `AgentCluster`，「已決定的事項」第 12 條）：window 的是它的頁面的群組（這個 renderer 裡用 opener 串起來的相關頁面，`dom_js` 建頁面時告訴 dom）加上它的文件的 origin；dedicated worker 帶 owner 的（`WorkerStart`），`data:` 的也是。
- `Atomics.wait`：window 的 isolate 建立時 `allow_atomics_wait(false)`（`TypeError`），worker 的照舊（Chromium 的 `kDisallowAtomicsWait`）。
- 計時器：`dom_api` 的 `coarsen` 改成 Chromium 的 `TimeClamper`：5 µs（isolated）或 100 µs，往下取整後照「時間和 process 的 secret 的雜湊」決定進不進位（確定的 jitter：同一段時間的結果一樣，不會倒退）。`performance.now()`、`timeOrigin`、`Event.timeStamp`、rAF、IntersectionObserver 都走它（現在用 `coarsen` 的地方）；精度在 realm 建立時定下。做的時候改了兩處（2026-12-01）：`Event.timeStamp` 不在讀的時候用讀它的 realm 換算（Blink 用目前的 `ScriptState`，machopo 的 attribute getter 拿不到目前的 realm），事件建立時在 `flags` 的一個 bit 記下它的 realm 有沒有 capability，clamp 相對於 time origin 的時間（記兩個 `f64` 會讓 `Event` 從 48 bytes 變成 56）；idle 的 deadline 照 Blink 存原始的，`timeRemaining()` 照 realm 的精度往下取整、不加 jitter（Blink 加 jitter，可能超過剩下的時間；machopo 原本就保證不超過，WPT 的 `deadline-max-rAF` 查這件事）。
- DevTools 的 `crossOriginIsolatedContextType` 照實回答（`Isolated`、`NotIsolated`）。

### 測試

- `net`：COEP 的解析（每個 token、大小寫、參數、壞的、好幾個 header、`http:`）；`require-corp`、`credentialless` 的 CORP 的表；`credentialless` 拿掉 credentials（跨源、同源、redirect 的每一步）；COOP 加 COEP 的值。
- `browser`：
  - policy container 的繼承（`about:blank`、`srcdoc`、`blob:`、`data:`、彈出視窗的初始文件）；
  - iframe 的兩項檢查（CORP、子文件的 COEP），redirect 的一步擋下；
  - 隔離：COOP + COEP 換 `BrowsingInstance`、新的 renderer；isolated 和不是的不共用 renderer（同網站的彈出視窗、`--site-per-process` 的子 frame）；
  - dedicated worker 的 COEP 檢查。
- `dom_js`、`renderer`、`browser` 的整合測試：`crossOriginIsolated`；不是 isolated 的 realm 沒有 `SharedArrayBuffer`、共享的 `WebAssembly.Memory` 照舊；isolated 頁面的每個 realm 的 `SharedArrayBuffer` 和 capability 一致；`SharedArrayBuffer` 在 window、它的 dedicated worker（`data:` 的也是）、同源的子 frame、`MessageChannel` 之間共用（一邊寫、一邊讀到）；不同 agent cluster 的 `messageerror`；主 thread 的 `Atomics.wait` 丟 `TypeError`；`TimeClamper`（精度、確定、不倒退、jitter 的分佈）；DevTools 的 `crossOriginIsolatedContextType`。
- WPT：加了 `html/cross-origin-embedder-policy/`、`html/infrastructure/safe-passing-of-structured-data/shared-array-buffers/`，要 machopo 沒有的東西的（報告、shared worker 和 service worker、Cache Storage、`BroadcastChannel`、iframe 的 `allow`……）照原因標成預期的失敗，會逾時的停用；COOP 的 `coep-*`、`hr-time`、structured clone 的 growable `SharedArrayBuffer`、`workers/` 用 `SharedArrayBuffer` 看平行的三個、`fetch/http-cache/credentials.tentative` 的預期跟著改。結果和找到的差異見 `progress.md`。
- mutation test：COEP 的解析和 CORP 的表、拿掉 credentials 的條件、iframe 的兩項檢查、隔離的比較、capability、callback 回答的條件、realm 建好時裝、agent cluster 的比較、`TimeClamper`、blob 的 worker 的 COEP、cache 照 credentials 分開（`mutants-*.toml`）。

### 分階段

1. `net` 和 Browser：policy container（COOP 搬進去）、COEP 的解析和繼承、子資源和 iframe 的檢查、`credentialless` 拿掉 credentials、dedicated worker 的檢查；`net`、`browser` 的測試。頁面還拿不到 capability。
2. 隔離：COOP 的 `same-origin-plus-COEP`、`SiteInfo` 和 `BrowsingInstance` 的隔離維度、process 的鎖、`CommitParams` 的 `cross_origin_isolated`（預設 allowlist）；renderer 的 `crossOriginIsolated` 和 `origin`、`TimeClamper`、主 thread 的 `Atomics.wait`。
3. `SharedArrayBuffer`：
   - 3a. rusty_v8 的 fork 綁 `SetSharedArrayBufferConstructorEnabledCallback` 和 `InstallConditionalFeatures`，發新的 release（三個平台重編 V8 要時間，可以在第 1、2 段時先做）；`bindings` 打開 per-context 的 flag、註冊 callback，realm 建好時呼叫。
   - 3b. 共用：序列化的 backing store、agent cluster、`messageerror`。
   - 3c. WPT 的匯入和預期；匯入時找到、照 Chrome 修的：blob URL 的 worker 的 COEP 照做出它的文件、HTTP cache 照 credentials 分開；文件。

## 缺點

- **規模約 M 到 L**（做完是 L：五段、十幾個 crate 和 rusty_v8 的 fork）：牽動 `net`、`browser`、`protocol`、`renderer`、`dom_api`、`dom_js`、`bindings`，policy container 會改到 COOP 現有的幾個地方。
- **改 rusty_v8 的 fork**：兩個 API 的綁定是 C++，要發一版新的 V8 release（三個平台重編）。
- **收回 `SharedArrayBuffer`**：現在任何頁面都有，做完之後只有 isolated 的頁面有。和 Chrome 92 之後一樣；machopo 現在也共用不了它，用得到的頁面少。
- **跨 isolate 的共享記憶體**：window 和 worker 的 isolate 共用同一個 backing store，`Atomics.wait`、`Atomics.notify` 跨 thread。V8 本來就支援（Chrome 一樣這樣用），但它是 machopo 第一次讓兩條 thread 的 JS 看到同一塊記憶體，要守住 GC 和關閉的順序（backing store 由 `SharedRef` 計數，誰最後放掉誰釋放）。
- **沒有 Permissions Policy**：跨源的 iframe 在 isolated 的頁面裡一律不是 isolated（預設 allowlist `self`），`allow="cross-origin-isolated"` 不看。Chrome 照 `allow` 委派。

## 理由和其他做法

`details.md` 有完整的比較。

- **不做**：`SharedArrayBuffer` 照舊在每個頁面都有（比 Chrome 寬，Spectre 的風險）、但共用不了（比 Chrome 窄）；COEP 的 WPT 和 COOP 的 `coep-*` 一直失敗；路線圖的 M3 少一塊。
- **只做 logical 的隔離**（限制照樣套用，不給 capability、不給 `SharedArrayBuffer`）：HTML 允許，給做不到 process 隔離的實作。machopo 的 `BrowsingInstance` 換的時候本來就換 renderer，做得到 concrete，Chrome 也是 concrete。不選。

## 先例

- **Chromium**：COEP 綁在每個 `URLLoaderFactory` 的 `ClientSecurityState` 上，network service 逐個回應和 redirect 檢查 CORP（`CrossOriginResourcePolicy::IsBlocked`）；`NavigationRequest` 的 `EnforceCOEP`、`CheckResponseAdherenceToCoep` 檢查 iframe；`DedicatedWorkerHost::CheckCOEP` 檢查 worker；`WebExposedIsolationInfo` 放在 `BrowsingInstance`、`SiteInfo` 和 `ProcessLock` 裡，isolated 和不是的永遠不共用 process；renderer 用 V8 的 per-context callback 決定裝不裝 `SharedArrayBuffer`；`TimeClamper` 5 µs 或 100 µs 加確定的 jitter；主 thread 不能 `Atomics.wait`。
- **HTML**：cross-origin isolation mode（none、logical、concrete）、COOP 的 `same-origin-plus-COEP`、建 realm 時不是 isolated 的沒有 `SharedArrayBuffer`；HR-Time 的「coarsen time」。
- **Firefox**：同樣只給 COOP + COEP 的頁面 `SharedArrayBuffer`（Firefox 79 起）。

## 已決定的事項

2026-11-30 確認：

1. **範圍**（A）：照「目標」和「不在範圍內」。COEP 的兩個值（`credentialless` 只在網路層拿掉 credentials）、子資源、iframe、dedicated worker 的檢查、隔離、`crossOriginIsolated`、收回 `SharedArrayBuffer`、在 agent cluster 裡共用它（window 和 dedicated worker 之間共用 backing store）、主 thread 的 `Atomics.wait`、計時器都在這份。Reporting（連同 `-Report-Only`、`report-to`）、`<iframe credentialless>`、Permissions Policy、shared worker 和 service worker、`document.domain` 之後另做。不選先不做共用（B）：isolated 的頁面拿到 `SharedArrayBuffer` 卻傳不給 worker，用處很小；也不選連 Reporting API 一起做（C）：它本身是一份 M 的 RFC，規模大約多一倍。
2. **COEP 由 Browser 決定、`net` 執行**（A）：Browser 從回應的 header 或繼承的規則算出每份文件和每個 dedicated worker 的 COEP，放進它的 loader 的參數（`LoaderParams`），`net` 照 loader 的檢查 CORP、拿掉 credentials；renderer 給的不算。和 Chromium（`URLLoaderFactory` 的 `ClientSecurityState`）、machopo 的 CORP 和 ORB 一樣。不選 renderer 在每個請求上帶自己的 COEP（B）：被攻破的 renderer 不帶就能把沒有 CORP 的跨源回應讀進 isolated 的 process，保護只在 renderer 正常時有效。
3. **最小的 policy container**（A）：`net` 的 `PolicyContainer` 只放 COOP 和 COEP（和 secure context），取代 `FrameTreeNode`、`Committing`、`LoaderParams`、`NavigationRequest`、blob URL 的登記各自記的 `opener_policy`（COOP 的行為不變）；繼承的規則（`about:blank` 和 `data:` 照 initiator、`srcdoc` 照 parent、`blob:` 照做出它的文件、dedicated worker 的 `about:`、`data:` 照 owner，`blob:` 照做出它的；2026-12-01 第 3c 段匯入 WPT 時發現原本寫的「dedicated worker 的 local scheme 一律照 owner」和 HTML、Chrome 不同，`blob:` 的改照做出它的）寫在一個函式裡（Chromium 的 `NavigationPolicyContainerBuilder::ComputeFinalPolicies`）；session history 的 entry 記著 local scheme 文件的，上一頁時照它。sandbox flags 這次不搬進來。不選每個地方旁邊各加一個 `embedder_policy`（B）：COEP 的繼承要在導覽、彈出視窗、`blob:`、worker 各寫一次，和 COOP 的容易不一致，之後的 CSP、referrer policy 又要每處再加。
4. **concrete 的隔離，`SiteInfo` 和 process 的鎖帶著它**（A）：`BrowsingInstance` 和 `SiteInfo` 帶隔離狀態（不是 isolated，或 isolated 加上最上層的 origin，Chromium 的 `WebExposedIsolationInfo`），Browser 登記 loader 時隔離狀態不同就拒絕，`instance_for` 不重用不同的 renderer；子 frame 和彈出視窗的初始文件照所在 `BrowsingInstance` 的；isolated 的文件有 capability。`--single-process` 也給 capability（照 Chrome：開發和 CI 的模式，WPT 兩種跑法的結果一致；HTML 給沒有 process 隔離的實作 logical）。不選只靠 COOP 的換、不放進 `SiteInfo`（B）：現在的分配下結果一樣，但隔離只靠 COOP 的表剛好會換，之後 OOPIF 改 process 的分配（renderer 發起的導覽、process 重用、`--site-per-process` 的子 frame）時容易混在一起；也不選 logical（C）：頁面拿不到 capability，只多了限制。
5. **`SharedArrayBuffer` 照 Chromium 的 per-context callback 裝**（B）：V8 的 `--enable-sharedarraybuffer-per-context`（建 context 時不裝）；rusty_v8 的 fork 綁 `Isolate::SetSharedArrayBufferConstructorEnabledCallback` 和 `Isolate::InstallConditionalFeatures`，`bindings` 註冊 callback（回答這個 context 的 realm 有沒有 capability），每個 realm 建好時呼叫 `InstallConditionalFeatures`，V8 照 callback 用 `DONT_ENUM` 裝上（Blink 的 `V8Initializer`、`LocalWindowProxy::InstallConditionalFeatures`）。預設是沒有，漏了一條建 realm 的路只會少了功能，不會讓不是 isolated 的頁面拿到；結構和 Chrome 一樣，之後要在 context 建好之後才決定的（origin trial 之類）也接得上。判斷照 Chrome 看 realm 的 capability，不看 HTML 的「隔離模式不是 none」（只在 isolated 頁面裡的跨源 iframe 不同）。代價：改 fork 的 C++（`binding.cc`），發一版新的 V8 release。不選 V8 照預設裝、不是 isolated 的再刪掉（A，HTML 的寫法）：漏了一條路就讓不該有的頁面拿到；也不選打開 flag、isolated 的由 machopo 自己裝（C，不用改 fork）：結果相同，但和 Chrome 的結構不同，事後再裝的情況要另做。
6. **計時器照 Chromium 的 `TimeClamper`**（A）：isolated 的 realm 5 µs、其他 100 µs（HR-Time 的上限）；往下取整後，用「這一格的時間 XOR 每個 renderer 啟動時的隨機 secret」的 MurmurHash3 決定這一格的門檻，過了門檻就進位（確定的 jitter：結果是精度的倍數、不倒退、同一個時刻量幾次都一樣，平均消不掉）；「現在」和 time origin 各自 clamp 再相減；精度在 realm 建立時定下。jitter 擋的是「找刻度邊緣」：空轉到剛跳格，就知道自己在刻度的起點，量出比精度細的時間。不選只改精度、沒有 jitter（B）：找邊緣照樣有效，isolated 的頁面又有 5 µs 和 `SharedArrayBuffer`；也不選一律 100 µs 只加 jitter（C）：和 Chrome、WPT 的 `hr-time` 不同。
7. **`cross-origin-isolated` 只照預設 allowlist `self`**（A）：Browser 在 commit 時算，文件和一路往上的祖先都同源才有 capability（最上層的文件一定有）；iframe 的 `allow` 和 `Permissions-Policy` header 不看，記成限制。沒有 `allow` 的頁面和 Chrome 一樣；WPT 裡要 `allow` 委派的子測試（`cross-origin-isolated-permission-iframe.https.window.js` 之類）標成預期的失敗、寫明原因。不選只為這個 feature 做最小的 `allow`（B）：Permissions Policy 是整套的（header、`allow` 的語法、container policy、繼承），只做一個 feature 的做整套時要重寫；也不選這份做整套 Permissions Policy（C）：它本身是一份 M 以上的 RFC。
8. **`self.origin` 也在這份**（2026-11-30，第 2 段開始前）：`WindowOrWorkerGlobalScope` 的 `origin`（序列化的 origin，opaque 的是 `"null"`），和 `crossOriginIsolated` 同一個 mixin，第 2 段一起做。COEP 和 `SharedArrayBuffer` 的 WPT 大量用它：第 1 段跑的 COEP 的 WPT 裡，`data:`、`sandbox`、`blob:`、`javascript:` 那幾個都卡在它，走不到要測的地方。不補的話，第 3c 段匯入 WPT 時這些測試因為和 COEP 無關的原因失敗，看不出 COEP 對不對。
9. **`SharedArrayBuffer` 的 callback 從 context 找到它的 realm**（A，2026-12-01，第 3a 段開始前）：`dom_js` 註冊 callback，照 context 找出它是哪個 window 或 worker global 的 realm，回答那個 realm 的 `ExecutionContext` 記著的 capability（Chromium 的 `ToExecutionContext(context)->SharedArrayBufferTransferAllowed()`）。做的時候（2026-12-01）找 realm 改成經過 context 的 global（`window::global_of`，Chromium 的 `ToExecutionContext` 也是），不用 frame 的清單（`realm_of_context`）：realm 建好、裝功能的當下，新的 context 還沒登記進 frame 的清單。呼叫 `InstallConditionalFeatures` 時不能正借著 DOM（callback 要讀它）。不選答案跟著呼叫一起給、callback 只讀 isolate 的 slot（B）：比較簡單，但和 Chromium 的結構不同，之後 per-context 的功能要一個個跟著傳，也靠「V8 只在 `InstallConditionalFeatures` 裡問」。
10. **capability 是建 window 的參數**（A，2026-12-01，第 3a 段開始前）：engine 的 `create_sandboxed_window` 多帶 `cross_origin_isolated`，在裡面設好 `ExecutionContext` 的 capability、裝好要 capability 的功能才回傳；`dom_js` 建初始 `about:blank` 的地方繼承之後同樣在裡面裝，worker 照 `WorkerGlobalParams`。沒有 window 已經存在、功能還沒決定的時刻（Chromium 的 `LocalWindowProxy::Initialize` 最後呼叫 `InstallConditionalFeatures`，那時文件的 policy container 已經設好）。不選保留「建 window、設 capability」兩步再加第三步裝功能（B）：每條建 realm 的路都要記得依序呼叫三個方法。
11. **fork 的綁定在本機的 V8 上測過就 push fork、打 tag**（A，2026-12-01，第 3a 段開始前）：release 的 workflow（三個平台，幾個小時）和 machopo 這邊的開發重疊；本機用 `ci.py v8` 編的 V8（`RUSTY_V8_ARCHIVE`）開發，release 編好之後換 `RUSTY_V8_MIRROR_TAG` 和 `third_party.toml`、測過才 commit 第 3a 段。綁定要再改就再發一版。不選 machopo 這邊做完才 push（B：做完之後還要等幾個小時），也不選先審 fork 的 diff 再 push（C）。
12. **agent cluster 的 id 由 renderer 給**（A，2026-12-01，第 3b 段開始前）：renderer 照相關頁面的群組（`PageData::related`，opener 串起來的頁面：HTML 的 browsing context group 在這個 renderer 裡的部分）加上 origin 給每個 window 一個 agent cluster id（isolated 的群組照 origin 分，Chromium 的 origin-keyed agent cluster），dedicated worker 帶 owner 的。不改協定：跨 process 本來就不共用記憶體（帶 `SharedArrayBuffer` 的訊息到別的 process 一律 `messageerror`），同一個 renderer 裡用群組判斷就夠。Chromium：Blink 的 `WindowAgentFactory` 每組「互相拿得到」的文件一個（`window.opener`、`window.frames`），照 `AgentClusterKey` 給 window 一個 agent；dedicated worker 建立時帶著建立它的 context 的 `GetAgentClusterID()`。不選 Browser 照 `BrowsingInstance` 和 origin 算、跟著 `CommitNavigation` 送下來（B）：要改協定，初始 `about:blank` 和 worker 照樣要在 renderer 裡繼承，和 Chromium 的結構不同。

13. **HTTP cache 照 credentials 分開**（A，2026-12-01，第 3c 段）：匯入 WPT 時發現 `credentialless` 的頁面拿掉 credentials 的請求，會拿到之前帶 credentials 的請求存下的回應（`credentialless/cache.window.js`，Chrome 通過），等於 `credentialless` 要擋的個人化回應從 cache 漏進來。照 Chromium 的 `SplitCacheByIncludeCredentials`，cache key 的第一欄是這一步帶不帶 credentials（`1/` 或 `0/`），所有沒帶的請求（`omit`、被 COEP 拿掉的、`same-origin` 模式到別的 origin）和帶的分開。Chromium 這個 feature 預設沒打開（Chrome 的測試環境可能用 field trial 打開，沒查證），所以兩種模式混用同一個資源時，machopo 的 cache 命中比 Chrome 少一點；WPT 的 `fetch/http-cache/credentials.tentative` 因此通過（Chrome 沒有）。不選只分開被 COEP 拿掉的（B）：影響最小，但和 Chromium 的機制（看送不送，不分原因）不同；也不選不改、記成限制（C）：`credentialless` 的保護有洞。

## 待決定

無。分階段的每一段開始前，再決定那一段的細節。

## 之後的可能

- Reporting API（`ReportingObserver`、`Reporting-Endpoints`、`Report-To`）：COEP 和 COOP 的報告、`-Report-Only`。
- `<iframe credentialless>`：每個 page 的 nonce 分開網路和儲存。
- Permissions Policy：`Permissions-Policy` header、iframe 的 `allow`，`cross-origin-isolated` 的委派。
- shared worker、service worker 的 COEP 和隔離（Chromium 的 shared worker 一律不是 isolated，service worker 只要 COEP 就是）。
- RFC 0140（`G`）做的時候：isolated 的 agent cluster 一律照 origin，`document.domain` 的 setter 不做事。
- Permissions Policy 做的時候：`data:` 的 iframe（opaque 的 origin）在 isolated 的頁面裡的 capability（Chrome 給，`shared-array-buffers/blob-data.https.html`）。
- 跨 process 的 `postMessage` 做的時候：帶 `SharedArrayBuffer` 的訊息到別的 process 一律 `messageerror`；`BroadcastChannel` 做的時候：別的群組的同源頁面收到 `messageerror`（現在測不到群組那一半，`docs/test-gaps.md`）。
- User Timing 的 `detail` 存成序列化的訊息（帶記憶體），isolated 的頁面可以放 `SharedArrayBuffer`（Chrome 可以）。
