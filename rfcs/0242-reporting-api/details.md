# RFC 0242 細節：程式碼盤點、規範結構、邊界上限與 WPT 清單

本文件補充 `README.md` 的程式碼盤點（盤點基準：2026-12-19，`main` `b2401053`）、W3C Reporting API／CSP3／COEP／COOP 報告格式、跨行程邊界上限與 WPT 對應清單。

## 1. 現有程式碼盤點

### 1.1 `crates/site`

- **`crates/site/src/structured_headers.rs`**：已實作無 panic 的 RFC 8941 `parse_dictionary`（上限 `MAX_MEMBERS = 1024`、`MAX_PARAMS = 64`）與 `join_header_values`，可直接解析 `Reporting-Endpoints` 標頭，無須額外引入 `sfv` 至 `site`。
- **`crates/site/src/csp.rs`**：
  - `Directive` 已含 `ReportTo`（`counts_in_report_only = true`、`counts_in_meta = true`）與 `ReportUri`（`counts_in_report_only = true`、`counts_in_meta = false`），兩者 `takes_sources = false`，原文存於 `Policy.directives` 的 `Entry.value`。
  - `strip_url_for_report(url)` 已實作（非 `http`/`https`/`ws`/`wss` 僅回傳 scheme，其餘剝除 fragment 與 userinfo）。
  - `Violation` 目前僅含 `effective_directive`、`original_policy`、`disposition`、`blocked_url`、`message`，尚缺對應 `Policy` 的 `report_to` 與 `report_uris`。

### 1.2 `crates/net` 與 `crates/browser`

- **COOP／COEP／CORP**：
  - `crates/net/src/cross_origin_opener_policy.rs` 與 `crates/net/src/cross_origin_embedder_policy.rs` 目前使用 `sfv::Parser` 僅讀 enforce 標頭且明確忽略 `report-to` 參數與 `-Report-Only` 標頭。
  - `crates/net/src/corp.rs` 的 `blocks` 與 `blocks_navigation` 目前僅收單一 enforced `CrossOriginEmbedderPolicy`。
  - `crates/net/src/policy_container.rs` 的 `PolicyContainer` 目前含 `opener_policy`、`embedder_policy`、`referrer_policy`、`is_web_secure_context`、`content_security_policies: Arc<[site::csp::Policy]>`，尚無 `reporting_source`、report-only COOP/COEP 或端點資訊。
- **網路執行緒與生命週期**：
  - `NetworkContext`（`crates/net/src/lib.rs`）執行於單執行緒 Tokio current-thread runtime（`Job::{Load, Cookies, Manager, ClearHttpCache, WebSocket}`），可自然新增 `Job::Reporting` 管理所有 reporting source、批次 timer 與背景上傳。
  - `crates/net/src/sec_fetch.rs` 的 `dest_value` 對應 `protocol::network::RequestDestination`，目前尚未有 `Report`（`"report"`）。
  - `crates/net/src/clear_site_data.rs` 的 `storage_key_for_hop` 已能算出每跳分區 `StorageKey`，於 `apply` 清除 `"cookies"`／`"*"` 時可順帶通知 `ReportingService` 清除該分區未送出報告。
- **Browser 端導覽與 Worker Commit**：
  - 文件導覽：`WebContents::commit_response` → `WebContents::commit` → `FrameTree::committing_on` 與 `RenderProcessHost::register_loader`（`LoaderParams` 持有 `storage_key`、`policy_container`、`trusted`）。
  - Dedicated Worker：`RenderProcessHost` IO thread 處理 `DedicatedWorkerCreated`，經 `WorkerScriptCheck::check_head` 寫入 `OnceLock`；Shared Worker：`SharedWorkerService::on_script_fetched` 解析標頭並註冊 `Loaders::shared_workers`。
  - `crates/net/src/frame_ancestors.rs` 的 `Checked::violations` 目前僅回傳 `Vec<(usize, String)>`，`WebContents::check_ancestors` 僅發 `ContentsEvent::CspViolation`，不洩漏跨源 URL 給祖先 renderer。

### 1.3 `crates/dom`、`crates/dom_api`、`crates/dom_js`、`crates/renderer`、`crates/driver`

- **CSP 違規事件**：`crates/dom/src/csp.rs` 的 `report_csp_violation` 建立 `SecurityPolicyViolationEventValues`、寫入 `ConsoleNote` 並排入 `ElementTaskKind::SecurityPolicyViolation`；目前掛在 `Window` 而非 `ExecutionContext`，worker 尚未接通。
- **Observer 先例**：`crates/dom/src/performance.rs`（`PerformanceObserver`）完整示範掛在 `ExecutionContext` 的跨 `Window`／`DedicatedWorker`／`SharedWorker` 強引用 observer、`JsEdge` callback、`Cx::push_context_task` 排程與 `ScriptHost` 呼叫模式；非 node 介面不入 `dom_wasm` WIT 白名單（僅更新 `crates/dom_wasm/tests/it/wit.rs` 非 plain 介面斷言）。
- **`toJSON()` 機制**：`crates/dom_api/src/typed.rs` 的 `DictValue` 目前為平坦列舉（`Bool | String | Number | Null`），尚不支援巢狀物件。
- **WebDriver 擴充**：`tests/wpt/wptrunner_machopo/wptrunner_machopo/executors.py` 直接繼承 `WebDriverTestharnessExecutor`，已內建 `POST /session/{sessionId}/reporting/generate_test_report` 客戶端呼叫；僅需在 `crates/driver/src/http.rs`、`crates/driver/src/session.rs`、`crates/protocol/src/automation.rs` 與 `crates/shell/src/automation_session.rs` 補上對應路由與處理。

## 2. 規範 JSON 酬載與欄位規格

### 2.1 Reporting API v1 批次酬載（`Content-Type: application/reports+json`）

```json
[
  {
    "age": 120,
    "type": "csp-violation",
    "url": "https://example.test/page.html",
    "user_agent": "Mozilla/5.0 ...",
    "body": { ... }
  }
]
```

- `url`：觸發報告之文件／worker URL，依 W3C Reporting API §3.2 剝除 fragment 與 userinfo。
- `age`：送出時刻減去報告建立時刻之毫秒數（非負整數）。
- 網路上傳規範：
  - `method`: `POST`
  - `Content-Type`: `application/reports+json`
  - `destination`: `RequestDestination::Report`（可信網址送 `Sec-Fetch-Dest: report`）
  - `mode`: `RequestMode::Cors`（對跨源端點自動發 `OPTIONS` preflight）
  - `credentials`: `CredentialsMode::SameOrigin`（同源帶 cookie、跨源不帶 cookie，對齊 `cross-origin-report-no-credentials`、`same-origin-report-credentials`、`cross-origin-same-site-credentials`）
  - `410 Gone`：從該 `reporting_source` 移除該端點；`2xx`／其他 `4xx` 視為送達結束；`5xx`／網路失敗依退避重試上限後放棄。

### 2.2 CSP `report-uri` 單筆酬載（`Content-Type: application/csp-report`）

```json
{
  "csp-report": {
    "document-uri": "https://example.test/page.html",
    "referrer": "https://referrer.test/",
    "violated-directive": "img-src",
    "effective-directive": "img-src",
    "original-policy": "img-src 'none'; report-uri /report",
    "disposition": "enforce",
    "blocked-uri": "https://blocked.test/a.png",
    "line-number": 0,
    "column-number": 0,
    "source-file": "",
    "status-code": 200,
    "script-sample": ""
  }
}
```

- 規範要求：`keepalive: true`、`CredentialsMode::SameOrigin`、`RedirectMode::Error`、`RequestDestination::Report`；若該 `Policy` 同時設有有效 `report-to`，依 CSP3 §5.5.2 略過 `report-uri`。

### 2.3 `ReportBody` 子型別

- **`TestReportBody`**（`type: "test"`）：`{ "message": String }`
- **`CSPViolationReportBody`**（`type: "csp-violation"`）：`{ "documentURL", "referrer", "blockedURL", "effectiveDirective", "originalPolicy", "sourceFile", "sample", "disposition", "statusCode", "lineNumber", "columnNumber" }`
- **COEP Report Body**（`type: "coep"`）：
  - CORP 違規：`{ "type": "corp", "blockedURL", "destination", "disposition" }`（`disposition`: `"enforce"` | `"reporting"`）
  - 導覽／Worker COEP 不符：`{ "type": "navigation" | "worker initialization", "blockedURL", "disposition" }`
- **COOP 導覽 Report Body**（`type: "coop"`）：
  - `navigation-to-response`：`{ "disposition", "effectivePolicy", "previousResponseURL", "referrer", "type": "navigation-to-response" }`
  - `navigation-from-response`：`{ "disposition", "effectivePolicy", "nextResponseURL", "type": "navigation-from-response" }`（依規範於跨源情境僅填同源可見 URL 或空字串，不外洩跨源導覽目標）

## 3. Process 邊界與有界記憶體不變式

遵守 `crates/protocol/src/bounded.rs` 與 `scripts/sanity.py boundary`：

- 零新增 `#[wire_len(legacy_unbounded)]`。
- 所有新 `RendererMsg`／`RendererHostMsg` 變體皆實作 `MaxWireLen` 與單行 `/// @boundary size=...; reply=...; retain=...; auth=...`。
- Renderer 上送之 `RendererHostMsg::QueueReport` 內容以 `Unverified<...>` 包裝，Browser 端驗證：
  1. `loader` 屬於發送該訊息之 `RendererId`（非法即 `BadMessageReason::UnknownLoader`）；
  2. 僅使用 Browser 端已登錄該 `loader` 對應之 `ReportingSourceId` 與 `StorageKey`，renderer 不可偽造任意 `ReportingSourceId`、端點 URL 或跨站分區；
  3. 端點名稱（`<= 256 B`）、report type（`<= 64 B`）、URL（`<= 4,096 B`）與 JSON body（`<= 16 KiB`）受型別編譯期與執行期雙重限幅。
- `ReportingService` 記憶體上限：單一 source 最多 64 個端點、最多 100 筆待送報告，整個 `NetworkService` 最多 1,000 筆待送報告，並於 source 銷毀後回收全部狀態。

## 4. WPT 對應清單

- **第 1 階段新納管**：`reporting/`（涵蓋 `idlharness.any.js`、`ReportingObserver` 緩衝／順序／disconnect、`generateTestReport*`、`document-reporting-*`、`cross-origin-report-no-credentials`、`same-origin-report-credentials`、`reporting-isolated-across-navigations`、`reporting-api-honors-limits`；其中使用未實作 `Document-Policy-Report-Only` 或 `crashReport` 之測試記最小 `.ini`）。
- **第 2 階段新納管與收斂**：
  - `content-security-policy/reporting/`、`content-security-policy/reporting-api/`（未實作之 P2／P3 directive 子測試隨 P2／P3 逐步轉綠，先收斂 `img-src`、`default-src`、`frame-ancestors`、`<meta>` 與報告格式案例）；
  - 收斂既有 `content-security-policy/frame-ancestors/report-blocked-frame.sub.html` 與 `report-only-frame.sub.html`。
- **第 3 階段收斂**：
  - `html/cross-origin-embedder-policy/` 既有 `reporting-navigation.https.html`、`reporting-to-document-reporting-endpoint.https.window.js`、`reporting-to-endpoint.https.html`、`reporting-subresource-corp.https.html`、`reporting-to-frame-owner.https.html`、`reporting-to-worker-owner.https.html`、`credentialless/reporting-*.https.window.js`、`multi-globals/workers-coep-report.https.html`（解除 `disabled` 並大幅收斂預期失敗）；
  - `html/cross-origin-opener-policy/reporting/`：移除目錄層級 `disabled`，啟用 `navigation-reporting/`（14 檔）與 `document-reporting/`（4 檔），僅對 `access-reporting/`（31 檔）保留 `__dir__.ini` 停用。

## 5. 參考資料

- [W3C Reporting API](https://w3c.github.io/reporting/)（§2 `Reporting-Endpoints`、§3 Delivery、§4 `ReportingObserver`、§6 WebDriver `generate_test_report`）
- [Content Security Policy Level 3](https://w3c.github.io/webappsec-csp/)（§5.5 Reporting、`CSPViolationReportBody`、`report-uri`、`report-to`）
- [HTML Standard](https://html.spec.whatwg.org/)（COEP Reporting、COOP Navigation Reporting）
- Chromium 原始碼：`net/reporting/`、`services/network/public/cpp/reporting_api_*`、`third_party/blink/renderer/core/frame/reporting_context.cc`、`content/browser/renderer_host/cross_origin_opener_policy_reporter.cc`
