# RFC 0244：CSP `sandbox` directive

- 開始日期：2026-12-19
- 狀態：🚧 已排程：2026-12-19（已決定的事項第 1 到 7 條，進度見 `progress.md`）
- 路線圖：RFC 0237 的 P4（`../0237-csp-and-web-security-roadmap/roadmap.md`）
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

實作 Content Security Policy Level 3 的 `sandbox` directive，使透過 HTTP `Content-Security-Policy` 標頭送達的沙箱旗標與既有的 `<iframe sandbox>`、popup 沙箱與 local-scheme／歷史繼承統一合併並貫穿文件與 Worker，同時解決 RFC 0130 遺留的「最上層文件被 sandbox 成 opaque origin 時的 process lock」問題；純 safe Rust、零新外部 crate、零新 `unsafe`、零新增 `legacy_unbounded`、`dom_wasm` WIT 零擴張：

1. **頂層 opaque origin 獨立行程隔離（`1A`）**：頂層非錯誤文件因 `SandboxFlags::ORIGIN` 成為 opaque origin 時，由 `SiteInfo::of_document` 配置獨立的 opaque `SiteInfo`（複用既有 `data:`／`blob:null/` 的 `SiteInfo::Web { site: Site::Opaque(..), .. }`），與未 sandbox 的同站文件隔離於不同 renderer process；reload／history 沿用 `kept_site` 前核對 opaque／tuple 一致性。子 frame 暫維持既有 `SiteInfo::of_subframe`（不連帶引入整套 `IsolateSandboxedIframes`）。
2. **`SandboxFlags` 下移至 `site::sandbox` 並併入 CSP 解析（`2A`）**：將 `SandboxFlags`、`ParsedSandbox`、`is_token` 與 `parse()` 由 `crates/protocol/src/sandbox.rs` 移至 `crates/site/src/` 新增的 `sandbox` 模組（`protocol::sandbox` 完整 re-export 並保留 `MaxWireLen` 實作，外部零破壞）；`site::csp::Policy::parse` 直接解析 `Directive::Sandbox`、於 `Policy` 儲存 4-byte `SandboxFlags`，並將無效 token 錯誤（Chromium 原文）寫入 `policy.errors()`，沿既有 `note_csp_parse_errors` 進入 DevTools Console（零新 IPC）。
3. **統一於 commit 路徑合併與 COOP 聯動（`3A`）**：維持 `net::PolicyContainer` 不重複存 `sandbox_flags`；在 `WebContents::commit_response`（解析完回應 CSP 或取得 `inherited_policy_container` 後、`frame-ancestors` 與 COOP 之前）及 `commit_about_page` 統一從最終 `PolicyContainer.content_security_policies` 抽取 `sandbox` 聯集進 `CommitParams`（絕不寫回 `FrameTreeNode::pending_sandbox`），同步修正 COOP 的 `origin` 與 `refuses_sandboxed` 檢查。
4. **納入 Worker 與頂層 sandbox 直接邊角（`4A`）**：納入 `DedicatedWorker` 與 `SharedWorker` 腳本回應的 `CSP: sandbox` 處理（含 `shared_worker.rs` opaque process lock 與 `!opaque` reporting），並一併修補跨行程 `postMessage(..., "/")` opaque 比對、`Page.frameNavigated` commit 瞬間 opaque origin、`sandbox_allows_navigation` 頂層與 permitted sandboxed navigator、同行程 `window.close()` 及 `FrameTree::did_open_document` 同 opaque popup 誤報壞訊息。
5. **兩階段推進（`5A`）**：第 1 階段完成核心解析、文件導覽合併、頂層 opaque `SiteInfo`、COOP 聯動與 `postMessage`／`frameNavigated` 修補；第 2 階段完成 Worker、剩餘頂層導覽邊角與全目錄 `content-security-policy/sandbox/` WPT 納管收斂。

## 動機

### 現況與問題

完整盤點見 `details.md`，主要缺口如下：

1. **CSP `sandbox` 僅解析不生效**：`crates/site/src/csp.rs` 已宣告 `Directive::Sandbox` 並於 `<meta>` 與 Report-Only 忽略報錯，但 `Policy::parse` 未驗證 token 值，`crates/browser/src/web_contents.rs` 亦未在導覽 commit 時讀取並合併至 `CommitParams.sandbox_flags`。
2. **頂層 opaque origin 與未 sandbox 同站共用 process lock**：`SiteInfo::of_document`（`crates/browser/src/site_info.rs`）對非 `about:blank` 一律依 URL 計算 site，忽略 `SandboxFlags::ORIGIN` 所致的 opaque origin，使帶 `CSP: sandbox` 的頂層頁與未 sandbox 的同站文件共用同一個 tuple `ProcessLock` 與 renderer process（RFC 0130「之後的可能」點名須先解決）。
3. **COOP 與 CSP `sandbox` 互動缺失**：`WebContents::commit_response` 在檢查 COOP 時，傳入 `status.on_response` 的是 URL 的 tuple origin 而非受 `SandboxFlags::ORIGIN` 調整後的 opaque origin，`refuses_sandboxed` 亦未納入回應自身帶來的 CSP `sandbox`，導致既有的三支 COOP＋CSP sandbox WPT 全部失敗。
4. **Worker 未處理回應的 `CSP: sandbox`**：`DedicatedWorker`（`crates/browser/src/render_process_host.rs`）在抓腳本前即固定 `opaque`／`storage_key`／`worker_partitions`，`SharedWorker`（`crates/browser/src/shared_worker.rs`）雖在回應後建構但尚未讀 `Directive::Sandbox`，且 opaque shared worker 的 process 處於未鎖定狀態。
5. **跨行程與頂層 sandbox 的既有邊角**：跨行程 `postMessage(..., "/")` 在送端（`crates/dom_api/src/message.rs`）、Browser 路由（`crates/browser/src/web_contents.rs`）與收端（`crates/dom_js/src/engine.rs`）均將 opaque origin 序列化為 `"null"` 並以字串相等比對，在頂層獨立 opaque process 下會誤認不同 opaque origin 同源；另有 `Page.frameNavigated` 初始 origin、`sandbox_allows_navigation` 誤將任意頂層視窗等同自家頂層、本地 `window.close()` 漏查與 `did_open_document` 誤殺等邊角。

### 目標

- 依 CSP Level 3 與 HTML 規範執行 HTTP header 送達的 `Content-Security-Policy: sandbox`（多份 header／逗號分隔 policy 取聯集、單份 policy 重複 directive 只取第一個、`<meta>` 與 Report-Only 維持忽略並報錯），無效 token 依 Chromium 原文寫入 console。
- 頂層頁帶 `CSP: sandbox`（不含 `allow-same-origin`）時以獨立 opaque `SiteInfo` 鎖入專屬 renderer process，且 reload／history 增刪 `CSP: sandbox` 時正確切換鎖；不汙染 `FrameTreeNode::pending_sandbox`，跨頁導覽至未帶 `CSP: sandbox` 之頁面即恢復一般行為，而其建立之子 iframe、popup（無 `allow-popups-to-escape-sandbox`）、`about:blank`／`about:srcdoc`／`blob:`／`data:` 與 session history 均正確繼承。
- 修正 COOP 與 CSP `sandbox` 的衝突拒絕與 opaque origin BCG 切換，使既有的 `coop-csp-sandbox.https.html`、`coop-csp-sandbox-navigate.https.html`、`coop-navigate-same-origin-csp-sandbox.html` 轉綠。
- 補齊 `DedicatedWorker` 與 `SharedWorker` 的 CSP `sandbox` 支援與上述頂層 sandbox 邊角，並整目錄納管 WPT `content-security-policy/sandbox/`。

### 要解決的 `docs/limitations.md` 限制

- 「隔離」的「CSP 只查文件和 worker 的子資源、worker 的腳本、導覽和 `frame-ancestors`」段落中，將 `sandbox` 由「還不執行的」移至已執行項目並精確記載現行支援與限制。
- 「事件」或「iframe」中 `docs/limitations.md` 記載「沒有 CSP 的 `sandbox`」的條目移除並更新。
- `docs/test-gaps.md` 關於 `data:` 網址文件繼承發起者 sandbox 旗標的等價註記（註明有了 CSP `sandbox` 時補測試）於第 2 階段補齊測試並移除該等價條目。

### 不在範圍內

- **子 frame 的 `IsolateSandboxedIframes`（將同站 `<iframe sandbox>`／CSP-sandboxed iframe 放進各自獨立的 OOPIF process）**：已決定的事項第 1 條；留給後續獨立 RFC 設計 grouping policy（per-site／per-origin／per-document）。
- **machopo 尚未實作之 Web 平台功能對應的 sandbox 旗標**：`MODALS`（`alert`/`confirm`/`prompt`）、`DOWNLOADS`（檔案下載）、`POINTER_LOCK`、`PRESENTATION_CONTROLLER`、`PLUGINS`、`TOP_NAVIGATION_TO_CUSTOM_PROTOCOLS`、`ALLOW_SAME_SITE_NONE_COOKIES` 仍維持只解析與傳遞。
- **`<iframe sandbox>` 屬性無效 token 寫入 console**：仍受限於 HTML parser 未將元素行號交給屬性處理（與 RFC 0130 相同，僅 CSP `sandbox` 走 `Policy::errors()` 寫入 console）。
- **`<iframe csp>`（CSP Embedded Enforcement）**：非 RFC 0237 範圍（`sandbox-inherited-from-required-csp.html` 維持既有預期）。

## 設計概要

- **對網頁開發者**：
  - 伺服器於 HTTP 回應送出 `Content-Security-Policy: sandbox`（或 `sandbox allow-scripts allow-forms ...`）時，頂層文件與子 iframe 皆會受對應沙箱旗標限制：未帶 `allow-same-origin` 時文件為獨立 opaque origin（`window.origin === "null"`，無法存取 cookie／`localStorage`／`sessionStorage`／`IndexedDB`，`fetch` 送出 `Origin: null`），未帶 `allow-scripts` 時封鎖所有腳本與事件處理器，未帶 `allow-forms` 時禁止表單送出，未帶 `allow-popups` 時禁止 `window.open` 與 `target=_blank`；帶無效 token 時於 DevTools Console 顯示 Chromium 同文錯誤訊息。
  - 若未逃逸之 sandboxed popup（含由帶 `CSP: sandbox` 的文件所開啟且未設 `allow-popups-to-escape-sandbox` 之視窗）導覽至帶有非 `unsafe-none` `Cross-Origin-Opener-Policy` 之回應，瀏覽器依 HTML 規範以網路錯誤阻擋；若未受 popup 沙箱限制之視窗收到同時帶 `COOP: same-origin` 與 `CSP: sandbox`（無 `allow-same-origin`）之回應，該文件會正常 commit 為 opaque origin，並因跨源與開啟端切換 browsing context group。
  - 頂層文件的 `CSP: sandbox` 僅作用於該份文件及其後代／未逃逸 popup／繼承的 local scheme；該頂層視窗之後導覽至未帶 `CSP: sandbox` 的頁面時即解除沙箱。
- **對後續維護者**：
  - `SandboxFlags` 與解析函式集中於 `crates/site/src/` 新增的 `sandbox` 模組（`protocol::sandbox` 完整 re-export），`site::csp::Policy` 內建 `sandbox_flags()` 與錯誤收錄。
  - Browser 在 `commit_response` 與 `commit_about_page` 透過單一 helper 從最終 `PolicyContainer` 的 CSP 清單抽出並聯集 `SandboxFlags` 至 `CommitParams`，與 `FrameTreeNode::pending_sandbox` 嚴格分離，並在 `SiteInfo::of_document` 為非錯誤之頂層 sandboxed opaque 文件配置獨立 opaque `SiteInfo`。

## 詳細設計

完整盤點、Chromium 對照與未採用方案分析見 `details.md`。

### 1. 第 1 階段：核心解析、文件導覽合併、頂層 Opaque 鎖與 COOP 聯動

- **型別下移與解析（`crates/site/src/` 新增 `sandbox` 模組、`crates/site/src/csp.rs`、`crates/protocol/src/sandbox.rs`）**：
  - 將 `SandboxFlags`、`ParsedSandbox`、`is_token`、`parse` 移至 `crates/site/src/` 新增的 `sandbox` 模組（`crates/site` 已有 `serde` 依賴，開啟無 panic lint）；`crates/protocol/src/sandbox.rs` 保留 `pub use site::sandbox::{ParsedSandbox, SandboxFlags, is_token, parse};` 並實作 `impl MaxWireLen for SandboxFlags`（`u32::MAX_WIRE_LEN`）。
  - `site::csp::Policy` 新增 `sandbox: SandboxFlags` 欄位與 `pub fn sandbox_flags(&self) -> SandboxFlags`（以及多份 policy 聯集輔助函式 `pub fn sandbox_flags_of(policies: &[Policy]) -> SandboxFlags`）。在 `Policy::parse` 處理 `Directive::Sandbox`（僅 `Enforce`＋`Header`，其餘已被既有檢查過濾）時呼叫 `crate::sandbox::parse(value)`，將 `parsed.flags` 存進 `policy.sandbox`，若 `parsed.error` 為 `Some(err)` 則推入 `format!("Error while parsing the 'sandbox' Content Security Policy directive: {err}")` 至 `policy.errors`（對齊 Chromium `content_security_policy.cc::ParseSandbox`）。
- **文件導覽合併與繼承（`crates/browser/src/render_process_host.rs`、`crates/browser/src/web_contents.rs`）**：
  - `CommitParams` 新增 `pub(crate) fn union_sandbox_flags(&mut self, flags: SandboxFlags)`，將 `flags` 以位元 OR 併入 `self.sandbox_flags`（不觸碰 `FrameTreeNode::pending_sandbox`）。
  - 在 `WebContents::commit_response`：
    - 非 `blob:`／非 `data:` 回應於 Step 2 解析完回應 CSP 後，立即執行 `commit_params.union_sandbox_flags(site::csp::sandbox_flags_of(&policies))`（早於 Step 3 `frame-ancestors` 報告與 Step 6 COOP 檢查）。
    - `blob:` 與 `data:` 回應於 Step 4 取得 `inherited_policy_container` 後，執行 `commit_params.union_sandbox_flags(site::csp::sandbox_flags_of(&inherited_policy_container.content_security_policies))`。
  - 在 `WebContents::commit_about_page`：從 `document.policy_container.content_security_policies` 執行 `commit_params.union_sandbox_flags(site::csp::sandbox_flags_of(...))`，確保 `about:blank`、`about:srcdoc` 及 session history 還原的 `kept_policy_container` 一律一致套用 CSP `sandbox`。
- **COOP 互動修正（`crates/browser/src/web_contents.rs`）**：
  - Step 6 組裝 `CoopStepInput` 時，若 `commit_params.sandbox_flags().contains(SandboxFlags::ORIGIN)`（含回應自身的 `CSP: sandbox`），則傳給 `status.on_response` 的 `origin` 改為 `url::Origin::new_opaque()`（而非 `url.origin()`），使 `COOP: same-origin` 導覽至同 URL 但帶 `CSP: sandbox`（無 `allow-same-origin`）之頁面正確偵測跨源並觸發 BCG swap。
  - `refuses_sandboxed(creation_sandbox, policy)` 僅檢查回應合併前的 `creation_sandbox`（即 browsing context 的 popup creation `pending_sandbox`；原本規劃在合併回應 `CSP: sandbox` 後一併拒絕，實測 WPT `coop-navigate-same-origin-csp-sandbox.html` 與 `coop-csp-sandbox.https.html` 確認 HTML §7.5.6 僅對 popup creation 沙箱拒絕 COOP，回應自身帶 `CSP: sandbox`＋COOP 會正常 commit 並於其開啟未逃逸子 popup 時將沙箱寫入該 popup 的 `pending_sandbox` 而拒絕子 popup 的 COOP 回應）；`!blob` 守衛維持不變（照 Chromium `SanitizeResponse`）。
- **頂層 Opaque `SiteInfo` 與 `kept_site` 核對（`crates/browser/src/site_info.rs`、`crates/browser/src/web_contents.rs`）**：
  - `SiteInfo::of_document(url, origin, sandboxed_origin: bool)`：對非 `about:` URL，當 `sandboxed_origin` 為 `true` 時直接回傳 `Some(SiteInfo::for_origin(origin.origin.clone()))`（獨特 opaque `SiteInfo::Web`）；錯誤頁（`document.error_page == true`）傳入 `sandboxed_origin = false`，維持既有的 URL site 行為。
  - `SiteInfo` 新增 `pub(crate) fn is_opaque_web(&self) -> bool`（`matches!(self, Self::Web { site, .. } if site.is_opaque())`）。
  - `prepare_main_frame_commit` 計算 `sandboxed_origin = !document.error_page && params.sandbox_flags().contains(SandboxFlags::ORIGIN)`，過濾 `kept_site`：若 `sandboxed_origin` 則僅保留 `kept.is_opaque_web()`；若 `!document.error_page && !sandboxed_origin && origin.origin.is_tuple()` 則僅保留 `!kept.is_opaque_web()`。確保同一 URL 在 reload 時增刪 `CSP: sandbox` 不會誤用舊鎖。
- **跨行程 `postMessage(..., "/")` 與 `Page.frameNavigated` 修補**：
  - `crates/dom_api/src/message.rs`（`remote_window_post_message`）：當 `targetOrigin` 解析成 opaque origin（`"/"` 且呼叫端為 opaque，或 URL 為 `data:` 等非 tuple）時，執行 `message.ship(cx)` 消耗 transferred ports 後直接返回（不送跨行程訊息，因不同行程絕無同一 opaque origin）。
  - `crates/browser/src/web_contents.rs`（`route_message_event`）與 `crates/dom_js/src/engine.rs`（`deliver_window_message`）：當 `target_origin` 為 `Some("null")` 或目標文件為 `!origin.is_tuple()` 時，任何具名 `target_origin` 一律不匹配並丟棄（防禦被攻破 renderer 偽造 `target_origin: Some("null")`）。
  - `crates/renderer/src/render_thread/documents.rs`：`main_frame_info` 與 `committing_child_info` 接收 `sandbox: SandboxFlags`，若 `sandbox.contains(SandboxFlags::ORIGIN)` 則直接序列化 `origin` 為 `"://"`。

### 2. 第 2 階段：Worker CSP `sandbox`、頂層導覽邊角與全套 WPT 收斂

*(本階段開始前會先依實測 `../third_party/wpt/content-security-policy/sandbox/` 確認 Worker 細部決定，再動工。)*

- **`DedicatedWorker` 與 `SharedWorker` 的 CSP `sandbox`**：
  - `crates/browser/src/shared_worker.rs`：於 `on_script_fetched` 從 `content_security_policies` 取出 `sandbox_flags_of`，依確認之規範處理（阻擋或轉 opaque origin）；補上 `L598` `reporting_source` 的 `!opaque` 守衛，並於 `acquire_worker_process` 對 opaque shared worker 鎖定 `SiteInfo::for_origin(worker_origin.clone())`（消除未鎖定 worker process）。
  - `crates/browser/src/render_process_host.rs` + `crates/renderer/src/worker_thread.rs`：於 `WorkerScriptCheck::check_head` 處理回應 CSP 的 `sandbox`（若是 opaque 則同步切換 `Worker` 的 `OnceLock` 覆寫狀態、`worker_partitions`、skip `WorkerReportingRegistration`，並通知 renderer `worker_thread.rs` 以 opaque origin 建立 realm；若是阻擋則直接失敗腳本載入）。
- **頂層 sandbox 既有邊角修補**：
  - `crates/dom_api/src/frame.rs`：`sandbox_allows_navigation`／`sandbox_allows_remote_navigation` 區分「`target` 是自己的 top-level（`top_of(source) == target`）」與「其他頂層視窗」，並補齊 HTML 的 permitted sandboxed navigator（允許 sandboxed 文件導覽自己開出的 popup）；本地 `frame::close` 補上與 `remote_close` 一致的 `sandbox_allows_navigation` 檢查。
  - `crates/browser/src/frame_tree.rs`（`did_open_document`）：修正 sandboxed opaque opener 對同 opaque origin 初始 `about:blank` popup 呼叫 `document.open()` 時的 `DocumentOpenedAtAnotherOrigin` 檢查。
- **WPT 納管與收斂**：
  - 納管整目錄 `content-security-policy/sandbox/` 至 `tests/wpt/include.txt`，檢視並更新 `html/browsers/sandboxing/*.ini`、`content-security-policy/inheritance/*.ini` 與 `tests/wpt/README.md`（既有的 3 支 COOP＋CSP sandbox WPT 已於第 1 階段全過並刪除 `.ini`）。
  - 補齊 `docs/test-gaps.md` 所註記的 `data:` 網址文件繼承發起者 sandbox 測試。

### 測試

- **單元測試（`crates/site`、`crates/protocol`）**：`Policy::parse` 驗證 `Directive::Sandbox`（空值＝`ALL`、各 `allow-*` token、多份 policy 取聯集、單份重複取第一份、report-only 與 `<meta>` 忽略且不設定旗標、無效 token 產生 Chromium 原文錯誤訊息）、`protocol::sandbox` re-export 與 `MaxWireLen`。
- **整合測試（`crates/browser`、`crates/dom_js`、`crates/shell`）**：
  - 頂層與子 frame 的 `CSP: sandbox` 合併、不寫回 `pending_sandbox`（再導覽回一般頁恢復）、`SiteInfo` 鎖定與換 process（含 reload 增刪 `CSP: sandbox` 不誤用 `kept_site`）、cookie／storage／`postMessage(..., "/")` 跨行程阻擋、`about:blank`／`about:srcdoc`／`blob:`／`data:` 與 back/forward 繼承、COOP 拒絕與 BCG swap。
  - Worker（Dedicated / Shared）腳本回應帶 `CSP: sandbox`、opaque shared worker process lock。
  - `devtools_log` 驗證無效 `sandbox` token 的 console error 與 `Page.frameNavigated` 的 `"://"` origin。
- **WPT**：`html/cross-origin-opener-policy/`、`html/browsers/sandboxing/`、`content-security-policy/sandbox/`、`content-security-policy/inheritance/`、`content-security-policy/meta/`。
- **Mutation test**：每階段各自建立暫存 mutation spec，收尾前刪除並將結果記於 `progress.md`。

### 分階段

1. **第 1 階段 — 核心解析、文件導覽合併、頂層 Opaque 鎖與 COOP 聯動**：`site::sandbox` 下移與 `Policy::sandbox_flags()`、`commit_response`/`commit_about_page` 合併與繼承、頂層 opaque `SiteInfo` 與 `kept_site` 核對、COOP 修正、`postMessage(..., "/")` 與 `frameNavigated` 修補、單元／整合測試、3 支既有 COOP WPT 轉綠、第 1 階段 mutation test。
2. **第 2 階段 — Worker CSP `sandbox`、頂層導覽邊角與全套 WPT 收斂**：先確認 Worker 細部決定，再實作 `DedicatedWorker`/`SharedWorker` CSP `sandbox`、`sandbox_allows_navigation`/`window.close()`/`document.open()` 修補、納管 `content-security-policy/sandbox/`、補 `data:` 測試、第 2 階段 mutation test 與文件收尾。

## 缺點

- **頂層進／出 CSP `sandbox` 會多換一次 renderer process**：與導覽到 `data:` 頁的切換成本相同，屬於嚴格 Site Isolation 的必要代價（一般未帶 `CSP: sandbox` 的頁面零額外開銷）。
- **每份 `site::csp::Policy` 增加 4 bytes**：存放 `SandboxFlags(u32)`，影響極微。
- **同站 `<iframe sandbox>` 仍未行程隔離**：依決定 `1A`，留待未來獨立實作 `IsolateSandboxedIframes`；此限制持續明載於 `docs/limitations.md`。

## 理由和其他做法

完整選項比較見 `details.md`，核心理由摘要如下：

- **不選 `1B`（同步做完整 `IsolateSandboxedIframes`）**：需額外設計多 sandboxed iframe 的 grouping 政策與大量既有 OOPIF 預期重整，規模遠超本 RFC。
- **不選 `1C`（頂層不換 process）**：被攻破的 sandboxed 頂層頁仍持有同站 tuple `ProcessLock`，無法滿足 Site Isolation。
- **不選 `2B`（留在 `protocol`、Browser 另送 console）**：讓 `sandbox` 成為唯一不在 `Policy::parse` 驗證值的 directive，且 worker 缺少 `AddMessageToConsole` 路徑。
- **不選 `3B`（把 `sandbox_flags` 搬入 `net::PolicyContainer`）**：與 `FrameTreeNode::sandbox` 形成雙重真相來源並擴大重構至 `net`/`blob_storage`。
- **不選 `4B`（排除 Worker 與頂層邊角）**：啟用 `1A` 後跨行程 `postMessage(..., "/")` 會立即暴露安全破口，且無法完整收斂 `content-security-policy/sandbox/`。

## 先例

- **Chromium**：
  - `services/network/public/cpp/web_sandbox_flags.cc`（`ParseWebSandboxPolicy`）與 `content_security_policy.cc`（`ParseSandbox` 將解析結果與錯誤併入 `ContentSecurityPolicy`）。
  - `content/browser/renderer_host/navigation_policy_container_builder.cc`（`ComputeFinalPolicies` 合併回應與繼承的 sandbox flags，不汙染 frame 的 `pending_frame_policy`）。
  - `content/browser/renderer_host/navigation_request.cc`（`EnforceCOOP` 以最終 sandbox flags 檢查衝突並對 `kOrigin` 轉 opaque origin；`GetOriginForURLLoaderFactoryBeforeResponse`）。
  - `content/browser/site_info.cc`（`IsolateSandboxedIframes` 與 `is_sandboxed_` 隔離 sandboxed opaque 文件不與未 sandbox 同站共用 process）。
- **Firefox / WebKit**：均在各自 CSP parser 內解析 `sandbox` token 並於導覽 commit 時與 iframe sandbox 取聯集，COOP 拒絕帶有非空 sandbox flags 的回應。

## 已決定的事項

以下於 **2026-12-19** 確認（使用者回覆「都照建議」）：

1. **`1A` — 頂層 opaque origin 配獨立 opaque `SiteInfo`，子 frame 暫維持既有策略**：非錯誤頂層文件含 `SandboxFlags::ORIGIN` 時使用 `SiteInfo::for_origin(origin)`（複用既有 `data:`／`blob:null/` 的 opaque `SiteInfo`）並於 `kept_site` 核對 opaque／tuple 一致性；不連帶實作子 frame `IsolateSandboxedIframes`（排除 `1B`、`1C`）。
2. **`2A` — `SandboxFlags` 與 `parse()` 下移至 `site::sandbox`，`Policy::parse` 直接解析並報錯**：`protocol::sandbox` 完整 re-export 並保留 `MaxWireLen`，無效 token 錯誤經既有 `policy.errors()` 進 console、零新 IPC（排除 `2B`）。
3. **`3A` — 維持 `PolicyContainer` 不另存 `sandbox_flags`，於 `commit_response` 與 `commit_about_page` 統一從最終 CSP 抽出聯集進 `CommitParams` 並修正 COOP**：絕不寫回 `pending_sandbox`，兼顧 `blob:`/`data:`/`about:`/history 繼承與 COOP 拒絕／BCG swap（排除 `3B`）。
4. **`4A` — 納入 `DedicatedWorker`／`SharedWorker` 的 CSP `sandbox` 與頂層 sandbox 直接邊角修補**：含跨行程 `postMessage(..., "/")` opaque 比對、`frameNavigated` opaque origin、`sandbox_allows_navigation`／本地 `window.close()`／`did_open_document`（排除 `4B`）。
5. **`5A` — 分兩階段推進**：第 1 階段完成核心解析、文件導覽合併、頂層 opaque 鎖、COOP 與 `postMessage`/`frameNavigated`；第 2 階段完成 Worker、剩餘導覽邊角與全目錄 WPT 收斂（排除 `5B`）。
6. **`1-1A` — 頂層 `CSP: sandbox` 頁面重載／歷史返回且前後皆為 opaque 時沿用 `kept_site`**（2026-12-19，第 1 階段確認）：與 `data:` 頁規則一致，避免無謂重開 renderer process（仍維持 opaque `ProcessLock` 並給新 document 全新 opaque origin）；僅於伺服器增刪 `CSP: sandbox` 導致 opaque／tuple 翻轉時丟棄 `kept_site` 重新計算（排除 `1-1B`）。
7. **`1-2A` — 頂層 `about:blank` 維持 `SiteInfo::of_document("about:blank", opaque) == None`**（2026-12-19，第 1 階段確認）：僅對非 `about:` URL（`http:`/`https:`/`blob:` 等）於 `!document.error_page && sandbox.contains(SandboxFlags::ORIGIN)` 時配置獨立 opaque `SiteInfo`，保留既有 `about:blank` 與 popup 初始空白頁行為，與 Chromium `ShouldAssignSiteForURL` 一致（排除 `1-2B`）。

## 待決定

- **第 2 階段開始前**：
  - Worker 腳本回應帶 `Content-Security-Policy: sandbox` 時，依 WPT `content-security-policy/sandbox/` 實測確認是照 CSP3 §6.4.1 直接阻擋載入、還是照 Chromium 實作賦予 opaque origin（以及 `allow-scripts` 缺失時的行為）。
  - `sandbox_allows_navigation` 的 permitted sandboxed navigator 追蹤方式（同行程 vs 跨行程 `window.open` opener 標記）。

## 之後的可能

- **子 frame `IsolateSandboxedIframes`**：將同站 `<iframe sandbox>` 與 CSP-sandboxed iframe 隔離至獨立 OOPIF process（需搭配 per-site／per-origin／per-document grouping 策略）。
- **`<iframe sandbox>` 屬性無效 token 的 console 訊息**：待 HTML parser 將元素行號傳遞給屬性變更 hook 後啟用（訊息格式已在 `site::sandbox::parse` 就緒）。
- **`SandboxFlags::ALLOW_SAME_SITE_NONE_COOKIES`**（`allow-same-site-none-cookies` token）：於 `net` 的 `CookieJar` 與 `LoaderParams` 接線。
- **`MODALS`／`DOWNLOADS`／`POINTER_LOCK`／`PRESENTATION_CONTROLLER`**：於對應 Web 平台功能實作時直接讀取既有 `document_sandbox(cx, doc)` 阻擋。
