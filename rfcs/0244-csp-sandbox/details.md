# RFC 0244 的細節：CSP `sandbox` directive

這份是 `README.md` 的補充，放盤點紀錄、Chromium 對照、未採用方案分析與參考資料。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 盤點（2026-12-19，`main` `97dd0ec6`）

### 1. `crates/protocol/src/sandbox.rs` 與 `crates/site/src/csp.rs`

- `SandboxFlags(u32)` 共有 19 個位元旗標（`NONE = 0`，`ALL = (1 << 19) - 1`），`lifted(token)` 辨識全部 15 個 HTML／Chromium `allow-*` token（不分大小寫）；`NAVIGATION`、`PLUGINS`、`DOCUMENT_DOMAIN` 沒有解除 token。
- `parse(value: &str) -> ParsedSandbox` 以 ASCII 空白（`[' ', '\n', '\t', '\r', '\x0C']`）切分，從 `ALL` 扣掉認得的旗標，並以不重複保序方式產出 Chromium 格式錯誤：`"'x' is an invalid sandbox flag."` 或 `"'x', 'y' are invalid sandbox flags."`。
- `crates/site/src/csp.rs` 已定義 `Directive::Sandbox`：
  - `takes_sources() == false`、`counts_in_report_only() == false`、`counts_in_meta() == false`、`fallback() == None`。
  - `Content-Security-Policy: sandbox` 的 `policy.value(Directive::Sandbox)` 回傳 `Some("")`（與未指定時的 `None` 區分）。
  - 單一 policy 內重複出現 `sandbox` 時只留第一個，後續記錄 `"Ignoring duplicate Content-Security-Policy directive 'sandbox'."`。
  - 多個 `Content-Security-Policy` header 或逗號分隔的多份 policy 解析為多筆獨立 `Policy`（上限 `MAX_POLICIES = 32`）。
- 依賴方向：`protocol -> site`，且 `crates/site/Cargo.toml` 已依賴 `serde`。`MaxWireLen` 定義於 `crates/protocol`，因此將 `SandboxFlags` 移至 `crates/site/src/` 新增的 `sandbox` 模組後，可在 `crates/protocol/src/sandbox.rs` 透過 `pub use site::sandbox::*` 並直接實作 `impl MaxWireLen for SandboxFlags`（零孤兒規則問題、外部呼叫端 100% 相容）。

### 2. Browser 導覽管線與 `FrameTreeNode`

- `FrameTreeNode`（`crates/browser/src/frame_tree.rs`）區分兩個欄位：
  - `pending_sandbox: SandboxFlags`：frame 級的持久沙箱（`<iframe sandbox>` 屬性 OR 父 frame active sandbox，或 popup 未帶 `allow-popups-to-escape-sandbox` 時由 `set_main_frame_sandbox` 設定並跨 renderer swap 保留）。
  - `sandbox: SandboxFlags`：目前 committed 文件的 active sandbox（由 `did_commit_on` 更新）。
- `WebContents::start_navigation`（`crates/browser/src/web_contents.rs`）以 `pending_sandbox(frame)` 初始化 `CommitParams.sandbox_flags`，對 `about:blank` 與 `data:` 再 OR 上發起者的 `sandbox`。
- `WebContents::commit_response` 執行順序：
  1. 子 frame CORP 檢查（`check_child_navigation_corp`）。
  2. 解析回應 CSP header（`site::csp::of_headers`＋`fit`）。
  3. 預先評估 `frame-ancestors` 與 `X-Frame-Options`（拒絕時呼叫 `emit_ancestor_violations` 讀取 `commit_params.sandbox_flags()` 決定 `framed_origin`）。
  4. 計算 `inherited_policy_container`（`blob:` 取 `blob_policy_container`，`about:`/`data:` 取 `initiator_policy_container`）與子 frame COEP adherence。
  5. 執行 `X-Frame-Options` 拒絕與 report-only `frame-ancestors` 報告。
  6. Top-level COOP：`status.on_response(...)` 與 `cross_origin_opener_policy::refuses_sandboxed(commit_params.sandbox_flags(), policy)`（`!blob` 才檢查拒絕）。
  7. 組裝最終 `policy_container`（非繼承時塞入 `policies`）並解析 OAC／Permissions-Policy／Reporting-Endpoints。
  8. 呼叫 `WebContents::commit` → 依 `SandboxFlags::ORIGIN` 決定 `CommittedOrigin::opaque()` → 呼叫 `prepare_main_frame_commit`／`prepare_subframe_commit` 選擇 `SiteInstance` 與鎖定 `ProcessLock` → 註冊 `LoaderParams` 與 `Reporting-Endpoints` → 送出 `RendererMsg::CommitNavigation`。
- `about:blank` 與 `about:srcdoc` 不經過 `commit_response`，而是由 `start_navigation` → `about_document` → `commit_about_page` → `commit`；因此兩條路徑皆須從最終 `policy_container.content_security_policies` 抽取 CSP `sandbox`。

### 3. Top-Level Opaque Origin、`SiteInfo` 與各子系統現況

- `SiteInfo::of_document`（`crates/browser/src/site_info.rs`）原僅對 `about:blank` 讀取 `origin`，其餘一律走 `SiteInfo::of_url`，導致頂層 `https://a.example/` 帶 `CSP: sandbox` 時仍拿到 tuple `SiteInfo::Web { site: https://a.example, .. }`。
- `CommittedDocument::error_page` 亦帶有 `CommittedOrigin::opaque()`，但既有不變量要求錯誤頁歸屬於其目標 URL 的 site（`site_info.rs` 單元測試 `an_error_page_is_its_urls`），因此須以 `sandboxed_origin = !document.error_page && params.sandbox_flags().contains(SandboxFlags::ORIGIN)` 區分兩者。
- `SiteInfo::for_origin(origin)` 對 opaque origin 產生 `SiteInfo::Web { site: Site::of(&opaque), origin: None, isolation: None }`：
  - `site_info::admits` 會強制換新 renderer process。
  - `site_info::allows_origin(Some(&opaque_lock), &tuple_origin)` 回傳 `false`（杜絕被攻破 renderer 偽造同站 tuple 請求或 `postMessage` 來源）；`allows_origin(Some(&opaque_lock), &opaque_origin)` 回傳 `true`。
  - `browsing_instance_swap` 僅於 `params.browser_initiated() && Standard` 時因 `!is_same_site` 切換 browsing instance；renderer 發起的導覽（如 `window.open`／`<a href>`／`location.href`）保留同一 browsing instance，維持 `window.opener` 與 `postMessage` 關係（除非 COOP 強制 swap）。
- 各子系統對頂層 opaque origin 的支援現況：
  - **Cookies**：`frame_tree.loader_params` 對 opaque origin 自動清零 `site_for_cookies`／`top_frame_site`／`frame_site` 並設 `initiator = Some("null")`，`net::CookieJar` 不讀寫任何 cookie；`document.cookie` 兩端阻擋（`BadMessageReason::CookiesOfOpaqueOrigin`）。
  - **Storage**：`localStorage`、`sessionStorage`、`IndexedDB` 均於 renderer 拋 `SecurityError` 並於 Browser 拒絕（`StorageKey::serialize() -> None`）。
  - **`BroadcastChannel`／`Blob`**：分別以獨立 opaque `StorageKey` 與 `BlobPartition::Opaque` 隔離。
  - **`document.domain`**：`crates/dom_api/src/document.rs` 先檢 `SandboxFlags::DOCUMENT_DOMAIN` 再檢 opaque origin，一律拋 `SecurityError`。
  - **Renderer 執行面**：`CommitNavigation::sandbox_flags` 在 `render_thread.rs` → `documents.rs` → `create_sandboxed_window` → `commit_document` 已無任何 subframe 專屬前提；script、`<noscript>`、`loading="lazy"`、`autofocus`、`<form>`、`window.open`、`fetch`（`Origin: null`、`Sec-Fetch-Site: cross-site`）均已對頂層文件運作。

### 4. 稽核發現的具體邊角與 Worker 缺口

1. **跨行程 `postMessage(..., "/")` opaque 比對錯誤**：
   - `crates/dom_api/src/message.rs`（`remote_window_post_message`）將 opaque `targetOrigin` 序列化為 `Some("null")`。
   - `crates/browser/src/web_contents.rs`（`route_message_event`）與 `crates/dom_js/src/engine.rs`（`deliver_window_message`）皆比對 `serialize_origin(target) != target_origin`，使 `"null" == "null"` 誤判同源。
2. **DevTools `Page.frameNavigated` commit 瞬間 origin 錯誤**：
   - `crates/renderer/src/render_thread/documents.rs` 的 `main_frame_info` 與 `committing_child_info` 僅依 `url.origin()` 序列化，未看 `SandboxFlags::ORIGIN`。
3. **`sandbox_allows_navigation` 與本地 `window.close()`**：
   - `crates/dom_api/src/frame.rs` 以 `frame_owner(target).is_none() && window_remote_parent.is_none()` 判斷 `top`，等同「任意頂層視窗」而非「自己的頂層視窗」，且未追蹤 HTML 的 permitted sandboxed navigator；本地 `frame::close` 未比照 `remote_close` 呼叫 `sandbox_allows_navigation`。
4. **`FrameTree::did_open_document`（`crates/browser/src/frame_tree.rs`）**：
   - 若帶 `CSP: sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox` 的頁面開啟同 opaque origin 初始 `about:blank` popup 後呼叫 `popup.document.open()`，`DidOpenDocumentInputStream` 帶入主頁 tuple URL 與 popup opaque origin 不等，可能誤觸 `BadMessageReason::DocumentOpenedAtAnotherOrigin`。
5. **Workers**：
   - `DedicatedWorker`：`crates/browser/src/render_process_host.rs` 在收到 `DedicatedWorkerCreated`（發送請求前）即固定 `Worker` 的 `opaque`/`origin`/`storage_key`/`worker_partitions` 與 `WorkerReportingRegistration`，`WorkerScriptCheck::check_head` 取得回應 CSP 後未處理 `Directive::Sandbox`；renderer `worker_thread.rs` 亦未讀回應 CSP 的 `sandbox`。
   - `SharedWorker`：`crates/browser/src/shared_worker.rs` 的 `on_script_fetched` 已在取得回應 CSP 後才算 `opaque` 與建構 `SharedWorkerInit`，只缺讀取 `Directive::Sandbox`、補上 `reporting_source` 的 `!opaque` 條件，以及於 `acquire_worker_process` 鎖定 opaque `SiteInfo`（目前 `!opaque` 才設 `site_info`）。

## 未採用方案完整比較

| 議題 | 未採用選項 | 優點 | 不選的理由 |
| --- | --- | --- | --- |
| 頂層 Process Lock | `1B`（同步做子 frame `IsolateSandboxedIframes`） | 連同站 `<iframe sandbox>` 也行程隔離 | 須連帶設計 multi-iframe grouping 策略（per-site／per-origin／per-document）與重調大量 OOPIF 測試，規模遠超本 RFC |
| 頂層 Process Lock | `1C`（沿用 URL tuple `SiteInfo`） | 改動最少、不換 process | 被攻破的 sandboxed 頂層頁持有同站 tuple `ProcessLock`，違反 Site Isolation 與 RFC 0130 留這題的初衷 |
| `SandboxFlags` 分層 | `2B`（留在 `protocol`，Browser 送 `AddMessageToConsole`） | 幾乎不動 `site/src/csp.rs` | `sandbox` 成為唯一不在 `Policy::parse` 驗證的 directive，且 worker 缺少 `AddMessageToConsole` 路徑 |
| 旗標存放位置 | `3B`（搬進 `net::PolicyContainer`） | 結構貼近 Chromium `PolicyContainerPolicies` | 與 `FrameTreeNode::sandbox` 並存成雙重真相來源，重構擴及 `net`/`blob_storage` |
| Worker 與邊角範圍 | `4B`（僅做文件導覽） | 範圍更小 | 啟用 `1A` 後跨行程 `postMessage(..., "/")` 立即形成安全破口，且 `content-security-policy/sandbox/` WPT 無法完整收斂 |

## WPT 盤點

- **待納管新目錄**：`content-security-policy/sandbox/`（RFC 0237 `details.md` 盤點為 45 檔，含 support 檔）。
- **既有直接受惠 `.ini`**：
  - `tests/wpt/metadata/html/cross-origin-opener-policy/coop-csp-sandbox.https.html.ini`
  - `tests/wpt/metadata/html/cross-origin-opener-policy/coop-csp-sandbox-navigate.https.html.ini`
  - `tests/wpt/metadata/html/cross-origin-opener-policy/coop-navigate-same-origin-csp-sandbox.html.ini`
- **既有可連帶檢視 `.ini`**：
  - `tests/wpt/metadata/html/browsers/sandboxing/*.ini`（`sandbox-document-open.html.ini`、`sandbox-javascript-window-open.html.ini`、`sandbox-window-open-srcdoc.html.ini`、`window-open-blank-from-different-initiator.html.ini`；`sandbox-inherited-from-required-csp.html.ini` 屬 `<iframe csp>` 不在範圍內）
  - `tests/wpt/metadata/content-security-policy/inheritance/` 下的 4 份 `sandboxed`/`unsandboxed` `blob`/`data`-scheme `.ini`（`sandboxed-blob-scheme.html.ini`、`sandboxed-data-scheme.html.ini`、`unsandboxed-blob-scheme.html.ini`、`unsandboxed-data-scheme.html.ini`）

## 參考資料

- [Content Security Policy Level 3 — §6.4.1 `sandbox`](https://w3c.github.io/webappsec-csp/#directive-sandbox)
- [HTML Living Standard — Sandboxing](https://html.spec.whatwg.org/multipage/browsers.html#sandboxing)
- [HTML Living Standard — Cross-Origin-Opener-Policy & sandboxing](https://html.spec.whatwg.org/multipage/browsers.html#obtain-browsing-context-navigation)
- [HTML Living Standard — Window `postMessage` steps](https://html.spec.whatwg.org/multipage/web-messaging.html#posting-messages)
- Chromium：`services/network/public/cpp/web_sandbox_flags.cc`、`services/network/public/cpp/content_security_policy/content_security_policy.cc`、`content/browser/renderer_host/navigation_policy_container_builder.cc`、`content/browser/renderer_host/navigation_request.cc`、`content/browser/site_info.cc`
