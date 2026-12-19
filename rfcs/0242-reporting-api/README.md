# RFC 0242：Reporting API 與 CSP／COOP／COEP 回報

- 開始日期：2026-12-19
- 狀態：✅ 已完成：2026-12-19（已決定的事項第 1 到 11 條，驗收與突變測試結果見 `progress.md`）
- 路線圖：RFC 0237 的 R（`../0237-csp-and-web-security-roadmap/roadmap.md`）
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

實作 W3C Reporting API v1（`Reporting-Endpoints`、`ReportingObserver`、`Report`、`ReportBody` 與批次背景上傳）並補齊 CSP（`report-uri` 與 `report-to`）、COEP（`Cross-Origin-Embedder-Policy-Report-Only` 與 `report-to`）及 COOP 導覽回報（`Cross-Origin-Opener-Policy-Report-Only` 與 `report-to`），純 safe Rust、零新外部 crate、零新 `unsafe`、零新增 `legacy_unbounded`、`dom_wasm` WIT 零擴張：

1. **僅實作 v1 `Reporting-Endpoints`（`1A`）**：複用 `site::structured_headers::parse_dictionary` 解析每份文件／worker 獨立的 RFC 8941 端點表，隨 `reporting_source` 生命週期隔離、銷毀時自動 flush 並回收，不實作已棄用的 v0 JSON `Report-To` 標頭與跨頁持久化快取。
2. **跨行程分流架構（`2A`）**：`report-to` 由 `net`（`NetworkService` 內建 reporting 服務）按 `(reporting_source, StorageKey, endpoint_url)` 分批佇列以 `POST`（`Content-Type: application/reports+json`、`Sec-Fetch-Dest: report`、`CredentialsMode::SameOrigin`）送出；renderer 端 CSP `report-uri` 走 `keepalive` POST（`Content-Type: application/csp-report`、`RedirectMode::Error`、`CredentialsMode::SameOrigin`），Browser 端違規（如 `frame-ancestors`）由 Browser／`net` 直接送出。
3. **完整 `ReportingObserver` 與 WebDriver 測試端點（`3A`）**：比照 `PerformanceObserver` 透過 `dom`＋`dom_api::declare!` 在 `Window`、`DedicatedWorker` 與 `SharedWorker` 暴露 `ReportingObserver`、`Report`、`ReportBody`、`CSPViolationReportBody` 及 COEP body，並於 `driver`／`shell` 補上 W3C §6 `POST /session/{sessionId}/reporting/generate_test_report`。
4. **COEP 完整回報＋COOP 導覽回報（`4A`）**：補齊 COEP（`corp`、`navigation`、`worker`）與 COOP 導覽切換（`navigation-to-response`、`navigation-from-response`）之 enforce 與 report-only 回報；COOP `access-reporting/`（跨視窗 `WindowProxy` 屬性存取回報）留作「之後的可能」。
5. **三階段推進（`5A`）**：依序完成「Reporting API 底座與 `ReportingObserver`」→「CSP 回報（`report-uri` 與 `report-to`）」→「COEP 與 COOP 導覽回報與收尾」，納管 `reporting/`、`content-security-policy/reporting/`、`content-security-policy/reporting-api/` 並解鎖既有 COEP／COOP reporting WPT。

## 動機

### 現況與問題

完整盤點見 `details.md`，主要缺口如下：

1. **無 Reporting API 基礎設施**：`site` 雖已有 RFC 8941 `structured_headers::parse_dictionary`，但 `net`／`browser`／`protocol` 均未解析 `Reporting-Endpoints`，無 `reporting_source` 端點隔離與批次上傳佇列，`Clear-Site-Data` 亦無對應清理；`dom`／`dom_api` 亦無 `ReportingObserver`、`Report`、`ReportBody` 介面。
2. **CSP 違規只印 console 與發事件，不會送出報告**：`crates/site/src/csp.rs` 已宣告 `Directive::ReportTo` 與 `Directive::ReportUri` 並保留原文，但尚未解析 `report-uri` URL 清單或 `report-to` token，`Violation` 未攜帶目標端點；`crates/dom/src/csp.rs` 的 `report_csp_violation` 僅寫 console 與派發 `securitypolicyviolation`，Browser 側 `frame-ancestors`（`crates/net/src/frame_ancestors.rs`）亦只回傳文字訊息。
3. **COEP 與 COOP 不讀 `-Report-Only` 與 `report-to`**：`crates/net/src/cross_origin_embedder_policy.rs` 與 `crates/net/src/cross_origin_opener_policy.rs` 明確忽略 `report-to` 參數與 `-Report-Only` 標頭，致使既有 COEP 報告 WPT 全部 `FAIL`／`disabled`，COOP `reporting/` 整個目錄 `disabled`。

### 目標

- 提供符合 W3C Reporting API v1 的文件／worker 級 `Reporting-Endpoints` 解析、分區隔離、批次佇列、背景送出、導覽／關閉 flush、有界記憶體上限與 `ReportingObserver`（含 `Window`、`DedicatedWorker`、`SharedWorker`）及 WebDriver `generate_test_report`。
- 補齊 CSP Level 3 的 `report-uri`（renderer keepalive POST，有 `report-to` 時依規範被覆寫）與 `report-to`（`CSPViolationReportBody` 送 `ReportingObserver` 與 `application/reports+json` 端點），涵蓋 renderer 子資源違規與 Browser 側 `frame-ancestors` 違規，且任何跨源轉址 URL 均先經 `strip_url_for_report` 清理。
- 補齊 COEP（`Cross-Origin-Embedder-Policy-Report-Only`、`report-to`、`corp`／`navigation`／`worker` 報告，送 `ReportingObserver` 與端點）與 COOP 導覽回報（`Cross-Origin-Opener-Policy-Report-Only`、`report-to`、`navigation-to-response`／`navigation-from-response` 報告）。
- 納管 WPT `reporting/`、`content-security-policy/reporting/`、`content-security-policy/reporting-api/`，並收斂既有 `content-security-policy/frame-ancestors/report-*.sub.html`、`html/cross-origin-embedder-policy/reporting-*.https.*` 與 `html/cross-origin-opener-policy/reporting/{navigation-reporting,document-reporting}/`。

### 要解決的 `docs/limitations.md` 限制

- 「隔離」的「CSP 只有 `frame-ancestors`……」中「沒有送出去的報告（`report-uri`、`report-to`）」移除並更新為反映現行回報能力。
- 「事件」的 `Cross-Origin-Opener-Policy` 中移除「`Cross-Origin-Opener-Policy-Report-Only` 不讀、`report-to` 不看：沒有 Reporting API」，改為精確記載已支援導覽回報、僅剩 `access-reporting` 尚未實作。
- 「事件」的 `Cross-Origin-Embedder-Policy` 中移除「`Cross-Origin-Embedder-Policy-Report-Only` 不讀、`report-to` 不看：沒有 Reporting API」，改為精確反映剩餘限制（僅剩 Cache Storage 與 Service Worker 相關項目）。

### 不在範圍內

- **已棄用的 Reporting API v0 `Report-To` JSON 標頭與跨頁持久化端點快取**（已決定的事項第 1 條）。
- **COOP `access-reporting/`**（`Cross-Origin-Opener-Policy-Report-Only` 虛擬雙 BCG 追蹤與 `WindowProxy`／`Location` 跨源屬性存取回報，已決定的事項第 4 條）。
- **Document Policy（`Document-Policy-Report-Only`）與 `Permissions-Policy-Report-Only` 回報**：Document Policy 非 RFC 0237 範圍；Permissions Policy 回報留作後續獨立補完。
- **Deprecation／Intervention／Crash report 產生器**：底座支援任意 report type，但不額外實作特定 deprecation／crash 產生器（`reporting/crashReport-test.html` 與 `Document-Policy-Report-Only` 案例於 WPT `.ini` 記為預期失敗／停用）。
- **CSP `report-hash`（實驗性）與尚未實作的 CSP P2／P3／P4／X directive 違規**：本 RFC 將回報管線接上 `site::csp` 與既有檢查點（`img-src`／`default-src`／`frame-ancestors`），P2／P3／P4／X 實作完成後自動複用同一條回報通道。

## 設計概要

- **對網頁開發者**：
  - 伺服器回傳 `Reporting-Endpoints: csp="https://example.test/reports"` 搭配 `Content-Security-Policy: img-src 'self'; report-to csp`（或 `report-uri /csp-report`）時，違規會自動批次以 `POST`（`application/reports+json` 或 `application/csp-report`）送達端點，且同頁面內的 `new ReportingObserver(cb, { types: ['csp-violation'], buffered: true })` 亦可即時觀測。
  - 設定 `Cross-Origin-Embedder-Policy-Report-Only: require-corp; report-to="coep"` 或 `Cross-Origin-Opener-Policy-Report-Only: same-origin; report-to="coop"` 時，可在不影響現行頁面隔離的前提下於端點與 `ReportingObserver` 收集實際違規與導覽切換報告。
- **對後續維護者**：
  - `Reporting-Endpoints` 解析集中於 `crates/site`；佇列、分區、批次合併與 HTTP 上傳集中於 `crates/net`；文件／worker 生命週期與安全驗證集中於 `crates/browser`；`ReportingObserver` 與 `Report` 介面複用 `ExecutionContext` 統一排程，零新增 `dom_wasm` WIT 成員與 `legacy_unbounded`。

## 詳細設計

完整型別、JSON 結構、線材邊界與安全不變式見 `details.md`，核心設計分三段如下：

### 1. 第 1 階段：Reporting API 底座與 `ReportingObserver`

- **端點解析（`crates/site/src/` 新增 `reporting` 模組，開啟無 panic lint）**：
  - 呼叫 `site::structured_headers::parse_dictionary` 解析合併後的 `Reporting-Endpoints` 標頭，僅接受可信來源（`is_potentially_trustworthy`）回應；每個成員必須為 RFC 8941 String（非 String 或帶無效 URL 則略過該成員），以回應 URL 解析相對路徑（涵蓋 path-absolute `/...`），並驗證結果 URL 具可信來源（`https:` 或 `http://localhost`／loopback）；上限單一回應 64 個端點、每名稱 256 B、每 URL 2,048 B。
- **Reporting Source 與 `net` 端批次上傳服務（`crates/net/src/` 新增 `reporting` 模組，接入 `crates/net/src/lib.rs`）**：
  - 每個 document／worker 在 Browser 建立唯一 `ReportingSourceId(u64)`（單調遞增），與 `(StorageKey, response_url, user_agent, endpoints)` 一起註冊至 `NetworkService` 的 `ReportingService`（經 `Job::Reporting`）。
  - 佇列結構按 `(ReportingSourceId, endpoint_name)` 聚合，施加嚴格有界上限（每 source 上限 100 筆、全域上限 1,000 筆、單筆 JSON body 上限 16 KiB，超過時依規範淘汰最舊項目）。
  - 上傳請求走既有的 `url_loader::load`：方法 `POST`、標頭 `Content-Type: application/reports+json`、`RequestDestination::Report`（`crates/protocol/src/network.rs` 新增，對應 `Sec-Fetch-Dest: report`）、`RequestMode::Cors`（對跨源端點自動發 `OPTIONS` preflight 並依同源／跨源帶 `CredentialsMode::SameOrigin`）、`RedirectMode::Follow`（不快取、不計入 renderer 的 `2,700` 載入上限），每筆元素帶 `age`（毫秒）、`type`、`url`、`user_agent`、`body`。批次送出採統一 `100 ms` 視窗（`1-1A`，滿 100 筆或 source 銷毀立即 flush，指數退避最多重試 2 次，`410 Gone` 移除該端點）。
  - 文件換頁／關閉／worker 結束時，Browser 呼叫 `ReportingService::source_destroyed(source_id)` 立即觸發該 source 剩餘報告 flush，完成上傳後即移除端點表與狀態（對應 `document-reporting-destroy-after-document-close` 與 `reporting-isolated-across-navigations`）。
  - `Clear-Site-Data` 收到 `"cookies"` 或 `"*"` 時，清除對應 `StorageKey` 尚未送出的佇列報告。
- **跨行程協定（`crates/protocol/src/network.rs`、`crates/protocol/src/renderer.rs`）**：
  - `RequestDestination` 新增 `Report`（`Sec-Fetch-Dest: report`）。
  - 新增全有界（`MaxWireLen`，零 `legacy_unbounded`）與附 `/// @boundary` 標註之訊息：
    - `RendererHostMsg::QueueReport`（renderer→Browser：包裝於 `Unverified<WireQueuedReport>`，含 `loader`、`endpoint`、`report_type`、`url`、`body_json`，Browser 驗證 `loader` 歸屬、URL 與大小上限後轉交 `ReportingService`）。
    - `RendererMsg::DeliverReport`（Browser→renderer：用於 Browser 產生的 COEP／CSP／WebDriver test report 派送至目標 frame／worker 的 `ReportingObserver`，URL 先經清理）。
- **`ReportingObserver` Web API（`crates/dom/`、`crates/dom_api/`、`crates/dom_js/`、`crates/renderer/`）**：
  - 比照 `crates/dom/src/performance.rs` 於 `ExecutionContext` 新增 `ReportingData`（每類型緩衝上限 100 筆，活躍 observer 由 `ExecutionContext` 強持有、`callback: JsEdge` 統一追蹤，經 `Cx::push_context_task` 於 Window／DedicatedWorker／SharedWorker 統一排程派發）。
  - 於 `crates/dom_api/src/interfaces.rs` 宣告 `#[exposed(Window, Worker)]` 之 `ReportingObserver`（`observe()`、`disconnect()`、`takeRecords()`、`types`、`buffered`）、`Report`（`type`、`url`、`body`、`toJSON()`）、`ReportBody`（`toJSON()`）與 `TestReportBody`（`message`）；擴充 `dom_api::typed::DictValue::Object` 統一支撐巢狀 `toJSON()`（`1-2A`，零新 `Front` 方法）；於 `crates/dom_wasm/tests/it/wit.rs` 登記非 plain 介面，維持 `machopo-dom.wit` 零擴充。
- **WebDriver `generate_test_report`（`crates/driver/`、`crates/protocol/src/automation.rs`、`crates/shell/`）**：
  - `crates/driver/src/http.rs` 與 `session.rs` 新增 W3C Reporting API §6 `POST /session/{sessionId}/reporting/generate_test_report`（`{ message, group? }`），透過 `Machopo.generateTestReport` 交由目標文件／`ReportingService` 產生 `"test"` 報告（同時進 `ReportingObserver` 與對應端點，預設 `"default"`）。

### 2. 第 2 階段：CSP 回報（`report-uri` 與 `report-to`）

- **`site::csp` 解析擴充（`crates/site/src/csp.rs`）**：
  - 新增 `Policy::report_to(&self) -> Option<&str>`（取首個合法 token；多個 token 僅取第一個並記解析警告）與 `Policy::report_uris(&self) -> Vec<&str>`（依 ASCII 空白切分 URI-reference）。
  - 擴充 `Violation` 攜帶觸發該違規之 `Policy` 的 `report_to: Option<String>`、`report_uris: Vec<String>`（若同時存在 `report-to`，依 CSP3 §5.5.2 略過 `report-uri`）。
- **Renderer 端 CSP 報告送出（`crates/dom/src/csp.rs`、`crates/dom_api/src/csp.rs`、`crates/dom_api/src/interfaces.rs`、`crates/renderer/`）**：
  - `dom_api` 新增 `CSPViolationReportBody`（繼承 `ReportBody`，含 `documentURL`、`referrer`、`blockedURL`、`effectiveDirective`、`originalPolicy`、`sourceFile`、`sample`、`disposition`、`statusCode`、`lineNumber`、`columnNumber` 與 `toJSON()`）。
  - `report_csp_violation` 除既有的 console 與 `securitypolicyviolation` 事件外：
    1. 構造 `CSPViolationReportBody` 寫入 `ExecutionContext` 的 `ReportingData` 通知 `ReportingObserver`（`type: "csp-violation"`）；
    2. 若有 `report-to` 端點名稱：經 `RendererHostMsg::QueueReport` 送交 Browser／`ReportingService`（URL 預先經 `strip_url_for_report` 清理）；
    3. 否則若有 `report-uri`：對每個解析成功之 HTTP(S) URL 由 renderer 發起 `keepalive: true`、`POST`、`Content-Type: application/csp-report`、`CredentialsMode::SameOrigin`、`RedirectMode::Error`、`RequestDestination::Report` 之非串流請求，酬載為標準 `{"csp-report": { "document-uri", "referrer", "violated-directive", "effective-directive", "original-policy", "disposition", "blocked-uri", "line-number", "column-number", "source-file", "status-code", "script-sample" }}`（不佔用頁面 64 KiB `sendBeacon` 配額）。
- **Browser 端 `frame-ancestors` 報告送出（`crates/net/src/frame_ancestors.rs`、`crates/browser/src/web_contents.rs`）**：
  - `frame_ancestors::Checked` 保留結構化違規資料（`Policy`、`disposition`、`report_to`、`report_uris`、`original_policy`），於 `commit_response` 觸發違規時直接在 Browser／`net` 送出 `report-to`（對該回應自己的 `Reporting-Endpoints`）與 `report-uri`（以該回應自己的 `StorageKey` 與 `CredentialsMode::SameOrigin`，絕不帶入父框架 cookie，對齊 `report-frame-ancestors-no-parent-cookies.sub.html`）。

### 3. 第 3 階段：COEP 與 COOP 導覽回報與收尾

- **COEP 解析、報告序列化與 `COEPReportBody`（`crates/site/src/reporting.rs`、`crates/net/src/cross_origin_embedder_policy.rs`、`crates/net/src/policy_container.rs`、`crates/protocol/src/reporting.rs`、`crates/dom/`、`crates/dom_api/`）**：
  - `net::cross_origin_embedder_policy` 新增 `EmbedderPolicy`、`parse_full` 與 `of_response_full`（合併多同名標頭後以 `sfv::Item` 解析 `Cross-Origin-Embedder-Policy` 與 `Cross-Origin-Embedder-Policy-Report-Only` 及其 `report-to="..."` String 參數；非安全環境回傳預設值），並於 `PolicyContainer` 儲存四個 COEP 欄位（enforced／report-only 值與端點名稱）。
  - `site::reporting` 新增 `ReportDisposition`（`"enforce"`／`"reporting"`）、`CoepReportType`（`"corp"`／`"navigation"`／`"worker initialization"`）、`CoepReportFields::to_reporting_api_json()`（`destination` 為 `None` 時省略該鍵）與 `sanitize_coep_blocked_url`（對應 Chromium `CrossOriginEmbedderPolicyReporter::SanitizeURLForReport`，僅清 credentials 與 `#fragment`、保留 `about:blank`／`data:`／`blob:` 本地 scheme）。
  - `protocol::reporting` 新增有界 `WireCoepReportType`／`WireCoepReportBody`；`dom`／`dom_api` 新增 `#[no_interface_object] #[exposed(Window, Worker)]` 之 `COEPReportBody : ReportBody`（`type`、`blockedURL`、`destination`、`disposition`、`toJSON()`），零 `dom_wasm` WIT 擴充。
- **COEP 子資源、導覽與 Worker 回報（`crates/net/src/{reporting,lib,url_loader}.rs`、`crates/browser/src/{frame_tree,render_process_host,shared_worker,web_contents}.rs`）**：
  - 依決定 `3-1A`，維持 `protocol::network::TrustedParams` 精簡不新增 IPC 欄位，改於行程內 `net::LoadOptions` 傳入 `Option<CoepReportingContext>`（非 COEP 環境為 `None` 零配置）。`url_loader` 於子資源 CORP 檢查先評估 report-only 再評估 enforce（略過 `RequestDestination::Report`，僅對 COEP 預設 `same-origin` 所致的 `CorpNotSameOriginAfterDefaultedToSameOriginByCoep` 發報，並以去敏後的 `initial_url` 避免洩漏跨源轉址目標），直接經有界內部通道排入 `ReportingService` 並透過回呼發送 `RendererMsg::DeliverReport` 至目標 frame／worker 之 `ReportingObserver`。
  - `web_contents` 實作子頁導覽之 `check_child_navigation_corp`（每跳轉址與最終回應，保留 `navigation.url` 為 `blockedURL`）與 `check_child_navigation_coep_adherence`，並將子頁檢查順序對齊規範：**CORP → CSP `frame-ancestors` → COEP adherence → `X-Frame-Options`**；同時於 `commit_about_page` 檢查本地 `about:blank` 子頁繼承自發起者的 COEP adherence（修復 `block-local-documents-inheriting-none.https.html`）。
  - `render_process_host`（DedicatedWorker）與 `shared_worker`（SharedWorker）改用 `resolve_worker_embedder_policy_full` 解析完整 COEP 與端點；`WorkerScriptCheck` 於 dedicated worker 主腳本缺少相容 COEP 時向父文件或父 worker 同時送出 `worker initialization` 報告至端點與 `ReportingObserver`。
- **COOP 導覽回報（`crates/site/src/reporting.rs`、`crates/net/src/cross_origin_opener_policy.rs`、`crates/browser/src/{site_instance,cross_origin_opener_policy,web_contents}.rs`）**：
  - `net::cross_origin_opener_policy` 新增 `OpenerPolicy`、`parse_full` 與 `of_response_full`（`unsafe-none` 亦保留 `report-to` 參數；report-only `same-origin` 於 enforced 或 report-only COEP 具 COI 相容性時升級為 `same-origin-plus-coep`），並於 `PolicyContainer` 儲存四個 COOP 欄位。
  - `site_instance::RenderProcessHosts::has_other_tabs_in_browsing_instance` 追蹤同 `BrowsingInstance` 是否存在其他頂層視窗；`CrossOriginOpenerPolicyStatus::on_response` 實作與 Chromium `EnforceCOOP` 一致之四向切換比對（`enforced_swap`、`both_ro_swap && prev_ro_vs_next_enforced_swap`、`both_ro_swap && prev_enforced_vs_next_ro_swap`）與跨源 `previousResponseURL`／`nextResponseURL` 去敏。
  - `web_contents` 於每次頂層轉址跳與最終回應呼叫 `dispatch_coop_reports`（對轉址中途 hop 與未 commit 回應按需建立、flush 並銷毀臨時 `ReportingSourceId`；彈出視窗初始 `about:blank` 導覽以同源 opener 之 URL 與 `ReportingSourceId` 發出 `navigation-from-response`），依決定 `3-2A` 僅送往 `Reporting-Endpoints`（不進 `ReportingObserver`）。

### 測試

- **單元與整合測試**：
  - `crates/site`：`Reporting-Endpoints` RFC 8941 解析（多標頭、相對路徑、非可信 URL 拒收、非 String 成員略過、上限截斷）；`csp` `report-to`／`report-uri` 解析與 `Violation` 目標欄位。
  - `crates/net`：`ReportingService` 批次合併、跨 source 隔離、導覽／銷毀 flush、410 移除端點、佇列上限淘汰、`Clear-Site-Data` 清除、`CredentialsMode::SameOrigin` 與 `Sec-Fetch-Dest: report`、CORS preflight；COEP／COOP `-Report-Only` 與 `report-to` 參數解析。
  - `crates/dom`／`crates/dom_api`／`crates/dom_js`：`ReportingObserver`（`types`、`buffered`、`disconnect`、`takeRecords`、`toJSON`、Window／Worker 暴露）、`CSPViolationReportBody`、`report-uri` keepalive POST 與 `report-to` 覆寫 `report-uri`。
  - `crates/browser`／`crates/shell`／`crates/driver`：`Unverified` 驗權、跨源轉址 URL 清理、`frame-ancestors` 不帶父框架 cookie、COEP／COOP 端對端送報告、`generate_test_report` WebDriver 測試。
- **WPT**：
  - 第 1 階段：納管 `reporting/`。
  - 第 2 階段：納管 `content-security-policy/reporting/`、`content-security-policy/reporting-api/`，重跑 `content-security-policy/frame-ancestors/`。
  - 第 3 階段：重跑 `html/cross-origin-embedder-policy/` 與 `html/cross-origin-opener-policy/reporting/`（`access-reporting/` 以 `__dir__.ini` 維持停用）。
- **突變測試與靜態檢查**：每階段跑 `python3 scripts/test.py mutate`、改動 crate 測試、`cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`scripts/protocol_overview.py --check` 與 `scripts/sanity.py`（含 `boundary`、`numerics`、`docs`）。

### 分階段

1. **第 1 階段：Reporting API 底座與 `ReportingObserver`**（`site`、`protocol`、`net`、`browser`、`dom`、`dom_api`、`dom_js`、`renderer`、`driver`、`shell`、WPT `reporting/`）
2. **第 2 階段：CSP 回報（`report-uri` 與 `report-to`）**（`site`、`net`、`browser`、`dom`、`dom_api`、`renderer`、WPT `content-security-policy/reporting/`、`content-security-policy/reporting-api/`、`frame-ancestors/`）
3. **第 3 階段：COEP 與 COOP 導覽回報與收尾**（`net`、`protocol`、`browser`、`dom`、`dom_api`、`renderer`、WPT `html/cross-origin-embedder-policy/`、`html/cross-origin-opener-policy/reporting/`、`docs/`）

## 缺點

- **不支援已棄用的 v0 `Report-To` JSON 標頭（`1A`）**：極少數未遷移至 `Reporting-Endpoints` 的舊站無法以 `report-to` 接收報告（仍可由 `report-uri` 相容）。
- **不包含 COOP `access-reporting`（`4A`）**：`html/cross-origin-opener-policy/reporting/access-reporting/` 需等日後實作虛擬雙 BCG 與 `WindowProxy` 存取攔截後再啟用。
- **跨行程新增兩則有界訊息與 `NetworkService` 狀態**：所有訊息強制 `MaxWireLen`＋`Unverified` 驗權，佇列均設固定容量上限防止記憶體無界成長。

## 理由和其他做法

完整比較見 `details.md`，核心取捨摘要如下：

- **僅做 v1 `Reporting-Endpoints`（`1A`）vs 雙軌 v0＋v1（`1B`）**：W3C 標準已廢除 v0，現行 WPT 幾乎全為 v1，省去跨頁持久化 store 與過期複雜度。
- **`report-to` 走 `net` 批次＋`report-uri` 走 renderer keepalive（`2A`）vs 全放 Browser（`2B`）**：對齊三家瀏覽器與 DevTools 可觀測性，且自然與 RFC 0239（P2）解耦。
- **納入 `ReportingObserver` 與 `generate_test_report`（`3A`）vs 僅做網路送出（`3B`）**：COEP 與 `reporting/` 大量 WPT 直接依賴 `ReportingObserver` 與 `generate_test_report` 驗收。
- **COOP 僅做導覽回報（`4A`）vs 含 `access-reporting`（`4B`）**：避免於 `WindowProxy` 熱路徑引入高複雜度虛擬 BCG 狀態，將工期收斂於 `M`。
- **分 3 階段（`5A`）vs 2 階段（`5B`）**：讓底座、CSP、COEP／COOP 各自對應獨立 WPT 套件與可控審查量。

## 先例

- **Chromium**：`net/reporting/`（`ReportingService`、`ReportingDeliveryAgent`、`ReportingCache`）負責 `Reporting-Endpoints` 與批次上傳；Blink `ReportingContext`／`ReportingObserver` 提供 JS 觀測、`PingLoader::SendViolationReport` 送 `report-uri`；`CrossOriginEmbedderPolicyReporter` 與 `CrossOriginOpenerPolicyReporter` 負責 COEP／COOP 回報。與 Chromium 刻意不同處：不實作已棄用的 v0 `Report-To` 持久化快取，且暫不實作 COOP `access-reporting`。
- **Firefox / WebKit / W3C**：Firefox 與 Safari 均採 v1 `Reporting-Endpoints` 取代 v0 `Report-To`，三家皆由 content process 送出 `report-uri` 並以 `report-to` 覆寫 `report-uri`。

## 已決定的事項

2026-12-19，使用者決定：

1. **1A（僅實作 W3C Reporting API v1 `Reporting-Endpoints`）**：複用 `site::structured_headers::parse_dictionary` 實作 per-document／per-worker 生命週期的 `Reporting-Endpoints`，不實作已棄用的 v0 JSON `Report-To` 與跨頁持久化端點快取。不選 1B（多一套過期持久化 store 而 WPT 幾乎無額外收益）。
2. **2A（`report-to` 走 `net` 批次佇列、`report-uri` 由 renderer 發 keepalive POST、Browser 違規由 Browser／`net` 直接送出）**：在 `NetworkService` 建置有界 `ReportingService` 統一處理 `application/reports+json` 批次上傳與銷毀 flush；renderer 端 CSP `report-uri` 走 keepalive POST（`application/csp-report`、`SameOrigin` credentials、`RedirectMode::Error`），Browser 側 `frame-ancestors` 直接由 `net` 送出。不選 2B（renderer 端 `report-uri` 在 DevTools 不可見且偏離三家共識）。
3. **3A（完整實作 `ReportingObserver` 與 WebDriver `generate_test_report`）**：比照 `PerformanceObserver` 於 `dom`＋`dom_api::declare!` 暴露 `ReportingObserver`／`Report`／`ReportBody`／`CSPViolationReportBody`（含 COEP body）於 `Window`／`DedicatedWorker`／`SharedWorker`（零 `dom_wasm` WIT 擴充），並於 `driver`／`shell` 實作 W3C §6 `generate_test_report`。不選 3B（COEP 與 `reporting/` 大半 WPT 無法驗收）。
4. **4A（實作完整 COEP 回報與 COOP 導覽回報，COOP `access-reporting/` 留作「之後的可能」）**：補齊 `COEP-Report-Only`／`COOP-Report-Only`、`report-to` 參數、COEP `corp`/`navigation`/`worker` 與 COOP `navigation-to-response`/`navigation-from-response` 報告；不實作虛擬雙 BCG 與 `WindowProxy` 跨源存取攔截。不選 4B（跨行程複雜度高且工期膨脹至 `L`）。
5. **5A（分 3 階段推進並納管對應 WPT）**：依序執行第 1 階段（Reporting API 底座＋`ReportingObserver`＋`reporting/`）、第 2 階段（CSP `report-uri`／`report-to`＋`content-security-policy/reporting{,-api}/`）、第 3 階段（COEP＋COOP 導覽回報＋既有 COEP／COOP reporting WPT 與收尾）。不選 5B（第 1 階段過大）。
6. **1-1A（`net` 端統一 `100 ms` 批次送出視窗）**：不另增 `--short-reporting-delay` 命令列旗標，統一採用 `100 ms` 批次視窗（單批滿 100 筆或文件／worker 銷毀時立即 flush，指數退避最多重試 2 次，`410 Gone` 移除端點），確保同一 task 連續違規合併成單一 `POST` 同時自然滿足 WPT 輪詢時序與零 CLI 擴張。不選 1-1B（多一套測試與生產分歧時序與 CLI 旗標）。
7. **1-2A（擴充既有 `dom_api::typed::DictValue::Object` 支撐巢狀 `toJSON()`）**：在既有 `DictValue` 新增 `Object(Vec<(&'static str, DictValue)>)` 變體供 `Report.toJSON()`、`ReportBody.toJSON()`、`CSPViolationReportBody.toJSON()` 共用 `DictionaryOut` 管線，零新 `Front` 方法且 `dom_wasm` 零改動。不選 1-2B（每種巢狀 `toJSON()` 新增專用 `RetType` 與 `Front` stub）。
8. **2-1A（`dom` 暫存 CSP 網路報告佇列並於 `renderer` 統一 flush，`report-uri` 獨立於頁面 64 KiB `sendBeacon` 配額）**：`dom::Cx::report_csp_violation` 同時派發 `securitypolicyviolation`、`ReportingObserver` 並將待送網路報告排入暫存佇列，由 `renderer` 統一將 `report-to` 轉送 `RendererHostMsg::QueueReport`、`report-uri` 走獨立 `keepalive` POST（`RequestDestination::Report`、`RequestMode::NoCors`、`CredentialsMode::SameOrigin`、`RedirectMode::Error`、`Content-Type: application/csp-report`，單文件上限 100 筆防風暴），對齊 Chromium `PingLoader::SendViolationReport` 且讓未來 P2 directive 零重複實作。不選 2-1B（與頁面 `sendBeacon` 64 KiB 配額混用會吃掉安全報告）。
9. **2-2A（`ReportingObserver` 與 `securitypolicyviolation` 不去重；CSP 網路上報依文件維持上限 512 筆的有界去重集）**：對齊 CSP3 與 Chromium `ShouldSendViolationReport`，`ReportingObserver` 與事件保留每筆違規（支援連續 105 筆上限測試），網路上報（`report-uri`／`report-to`）以 `(document_url, blocked_url, effective_directive, original_policy, disposition, source_file, line, col)` 去重（懶配置，無違規零開銷）。不選 2-2B（重複違規會重複打端點且違反 `report-multiple-violations-02.html`）。
10. **3-1A（COEP 子資源 CORP 回報改經行程內 `net::LoadOptions` 傳入 `Option<CoepReportingContext>`，不擴充 `protocol::network::TrustedParams`）**：非 COEP 文件為 `None`（零額外配置），`url_loader` 在 enforce／report-only CORP 違規（含 redirect hop）時直接排入同執行緒 `ReportingService` 並透過 `LoadOptions` 回呼通知 Browser 發送 `RendererMsg::DeliverReport` 給目標 frame／worker 的 `ReportingObserver`，對齊 Chromium `CrossOriginEmbedderPolicyReporter` 且不膨脹跨行程 `ResourceRequest` 線材上限。不選 3-1B（汙染 `TrustedParams` 並需在 `ResponseHead`／`NetError` 額外回傳中途報告）。
11. **3-2A（COEP 新增 `#[no_interface_object]` `COEPReportBody` 同時進 `ReportingObserver` 與 `Reporting-Endpoints`；COOP 僅進 `Reporting-Endpoints`）**：依 HTML 規範與 Chromium，COEP 的 `corp`／`navigation`／`worker initialization` 報告（`disposition: "enforce" | "reporting"`）同時投遞端點與 `ReportingObserver`（零 `dom_wasm` WIT 擴充），COOP 的 `navigation-to-response`／`navigation-from-response` 報告僅投遞端點（不進 `ReportingObserver`）。不選 3-2B（COEP WPT 直接以 `ReportingObserver` 斷言且違背 3A）。

## 待決定

- （無：全部階段設計已決定）

## 之後的可能

- **COOP `access-reporting/`**：虛擬雙 browsing context group 與 `WindowProxy`／`Location` 跨源屬性存取回報。
- **`Permissions-Policy-Report-Only` 與違規回報**：接上本 RFC 的 `ReportingService` 與 `ReportingObserver`。
- **Deprecation／Intervention／Crash report 產生器**與 **DevTools `Network.reportingApiReportAdded` CDP 事件**。
- **CSP `report-hash`**（實驗性）與 **P2／P3／P4／X directive 違規上報**（直接複用本 RFC 管線）。
