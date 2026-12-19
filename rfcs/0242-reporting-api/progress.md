# RFC 0242 的進度：Reporting API 與 CSP／COOP／COEP 回報

- 開始日期：2026-12-19

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：Reporting API 底座與 `ReportingObserver` | 完成 | 2026-12-19 |
| 第 2 階段：CSP 回報（`report-uri` 與 `report-to`） | 完成 | 2026-12-19 |
| 第 3 階段：COEP 與 COOP 導覽回報與收尾 | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 第 1 階段：`site::reporting` `Reporting-Endpoints` 解析、trustworthy origin／loopback 檢查、URL 去敏、重複覆寫與上限 | `cargo test -p site reporting`（6 passed） |
| 第 1 階段：`protocol::reporting` bounded wire 型別（無 `legacy_unbounded`）與 `MESSAGES.md` 同步 | `cargo test -p protocol reporting`（1 passed）；`python3 scripts/protocol_overview.py --check` |
| 第 1 階段：`net::reporting` 100 ms 批次投遞、同源 cookie／跨源 CORS preflight、410 移除、5xx 退避重試、source 銷毀立即 flush 與隔離、`Clear-Site-Data` 清空排隊報告 | `cargo test -p net reporting`（4 unit + 7 HTTP 整合測試全部通過） |
| 第 1 階段：Browser 權威 source 生命週期、`verify_queued_report`、`QueueReport` IPC 邊界（`UnknownLoader`／`WorkerLoaderMismatch`／worker 不繼承 creator source）與 WebDriver `generate_test_report` 參數驗證 | `cargo test -p browser --lib verify_queued_report`、`cargo test -p browser --lib queue_report`、`cargo test -p driver --lib generate_test_report` |
| 第 1 階段：`ReportingObserver`／`Report`／`ReportBody`／`TestReportBody`（`#[no_interface_object]`、`toJSON()`、每類 100 筆上限與跨類產生順序、`disconnect()` 保留已排隊報告、巢狀報告、Window 與 DedicatedWorker 暴露）與 `dom_wasm` WIT 零擴充 | `cargo test -p dom_api --test it`（271 passed）、`cargo test -p dom_wasm --test it`（83 passed）、`cargo test -p dom_js --test it reporting`（4 passed） |
| 第 1 階段：WPT `reporting/` 納管與端對端 WebDriver `generate_test_report` + `Reporting-Endpoints` 驗證 | `python3 scripts/test.py wpt reporting/`（26 tests：9 全過、10 預期失敗、7 disabled、0 unexpected） |
| 第 2 階段：`site::csp` `report-to`／`report-uri` 解析、`<meta>` 規則、`report-to` 覆寫 `report-uri` 與 `CspViolationReportFields` 雙格式 JSON 序列化 | `cargo test -p site report_to_and_report_uri`（1 passed） |
| 第 2 階段：`protocol::reporting` `WireCspViolationBody` bounded 型別與 `MESSAGES.md` 同步 | `cargo test -p protocol reporting`（1 passed）；`python3 scripts/protocol_overview.py --check` |
| 第 2 階段：`CSPViolationReportBody`（`#[no_interface_object]`、11 個屬性與 `toJSON()`）、`ReportingObserver` 不去重投遞、每 `ExecutionContext` 網路 CSP 報告有界去重（512 上限）與 `dom_wasm` WIT 零擴充 | `cargo test --workspace -- csp_violation_delivers_report_body interfaces_have_their_parents the_wit_is_the_tables a_guest_gets_the_plain_members` |
| 第 2 階段：`net::cors` 放行 `RequestDestination::Report` 的 `NoCors` + `RedirectMode::Error` 與 `net::reporting::send_csp_report_uri`（同源帶 cookie、同站跨源不帶 cookie、無 CORS preflight、不跟 302 轉址） | `cargo test -p net --test it csp_report_uri`（1 passed） |
| 第 2 階段：Renderer `after_task`／`DidCommitNavigation` 前／結束時排空 `PendingCspReport`（`report-to` 與 keepalive `report-uri`）與 Browser `frame-ancestors`（enforced／report-only、`Reporting-Endpoints` 臨時 source、跨源不帶父頁 cookie 與 report-only `ReportingObserver` 投遞） | `cargo test --workspace -- csp_reporting_end_to_end`（1 passed） |
| 第 2 階段：WPT `reporting/`（由 9 全過升至 17 全過）、`content-security-policy/frame-ancestors/`（`report-blocked-frame`／`report-only-frame` 雙雙轉 PASS）、納管 `content-security-policy/reporting/` 與 `content-security-policy/reporting-api/` 並回歸檢查既有 CSP 目錄 | `python3 scripts/test.py wpt reporting/ content-security-policy/frame-ancestors/ content-security-policy/reporting/ content-security-policy/reporting-api/ content-security-policy/meta/ content-security-policy/securitypolicyviolation/`（424 checks / 142 tests，0 unexpected）與 `parsing/`、`img-src/`、`blob/`（71 checks / 23 tests，0 unexpected） |
| 第 3 階段 | （待開始） |

## 做過的檢查

### 第 1 階段（2026-12-19，Windows 11）

- **Mutation test**（`python3 scripts/test.py mutate rfcs/0242-reporting-api/mutants-stage1.toml`）：21 條全數抓到（21/21 caught），涵蓋 `site::reporting`（5 條）、`net::reporting`（5 條）、`browser::renderer_claim`（2 條）、`browser::render_process_host`（2 條）、`driver::http`（2 條）、`dom::reporting`（4 條）與 `dom_js::templates`（1 條）。過程抓出並補齊 4 個測試盲點：
  1. `net::reporting` `Clear-Site-Data` 原本未在清除後再排新報告，導致只清 timer 未清 `source.queues` 的變異漏抓；補上清除後再排報告並驗證舊報告不外洩。
  2. `net::reporting` `destroy_source` 原本只等 3 秒收報，未區分立即 flush 與 100 ms timer 自然到期；改以 FIFO 緊接 `Clear-Site-Data` 的因果斷言驗證立即排空送出。
  3. `browser::render_process_host` 原本以 `data:` opaque worker 測 `reporting_source` 隔離，未命中 same-origin `owner.clone()` 路徑；改為 `https://a.example/worker.js` 同源 dedicated worker。
  4. `dom_js::tests::it::reporting` 內 `\` 續行 JS 字串誤含 `//` 註解而註解掉第二次 `obs.observe()`；移除該行註解後成功抓到重複 replay 變異。
- **Sanity 與靜態檢查**：
  - `sanity.py boundary` 初次執行抓出 `crates/net/src/lib.rs` 新增了 1 條內部 unbounded channel，改為 `tokio::sync::mpsc::channel(1024)` 後 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 與 `protocol_overview.py --check` 全部通過。
  - 階段總驗證（`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`）全數通過。
- **不穩定測試調查**：
  - 跑 `cargo test --workspace` 時，既有測試 `browser` `navigation::oversized_window_name_and_iframe_name_cap_at_64kib_and_preserve_local_read` 失敗一次（`name_updates` 為 `["init"]` 而非預期 `["init", ""]`），單獨重跑通過、30 次迴圈壓測首輪即重現。原因與本 RFC 無關：同一 `<script>` 連續指派 `window.name = 'init'` 與超長名稱（映射為 `""`）時，`IoThreadHost::names`（`crates/browser/src/render_process_host.rs`）會在 UI thread 尚未 `route` 第一筆 `DidChangeName("init")` 前將第二筆 `""` 合併進 `newer_name` 並直接套用至 `FrameTree`，使 `host_rx` 只收到一則 `DidChangeName("init")`（最終 `FrameTree` 名稱仍正確為 `""`），而該既有測試誤假設 UI thread 永遠先讀走第一筆訊息。

### 第 2 階段（2026-12-19，Windows 11）

- **Mutation test**（`python3 scripts/test.py mutate rfcs/0242-reporting-api/mutants-stage2.toml`）：16 條全數抓到（16/16 caught），涵蓋 `site::csp`（4 條）、`net::cors`（1 條）、`net::reporting`（3 條）、`dom::reporting`／`dom::csp`（3 條）、`dom_api::reporting`（1 條）、`renderer::render_thread`（1 條）與 `browser::web_contents`（3 條）。過程抓出並補齊 2 個測試盲點：
  1. `net::tests::it::reporting` 跨源 `report-uri` 測試原本用跨站來源（`a.localhost` → `b.localhost`），即使錯誤改為 `CredentialsMode::Include` 仍被第三方 cookie 阻擋而漏抓變異；改用同站跨來源（`a.localhost` → `sub.a.localhost`）後成功抓到跨源 cookie 洩漏變異。
  2. `browser::tests::it::content_security_policy` 的端對端測試原本僅在含子 iframe 的頁面觸發 `img-src` 違規，移除 `after_task` 排空時仍被子 iframe `DidCommitNavigation` 前的 flush 順帶送出而漏抓；補上無子 iframe 的獨立頁面驗證後成功抓到 `after_task` 漏排空變異。
- **WPT 驗證**：
  - `reporting/`（26 tests）：全過由 9 升至 17（`cross-origin-report-no-credentials`、`cross-origin-reports-isolated`、`cross-origin-same-site-credentials`、`same-origin-report-credentials`、`same-origin-same-site-credentials`、`reporting-isolated-across-navigations`、`reporting-api-honors-limits`、`reporting-api-orders-reports-buffered` 均轉 PASS）；其餘為 `crashReport`、deprecation／`Document-Policy` 與預設第三方 cookie 阻擋下的 `same-origin-cross-site-credentials`。
  - `content-security-policy/frame-ancestors/`：`report-blocked-frame.sub.html` 與 `report-only-frame.sub.html` 雙雙轉 PASS。
  - 新納管 `content-security-policy/reporting/` 與 `content-security-policy/reporting-api/`，連同 `reporting/`、`frame-ancestors/`、`meta/`、`securitypolicyviolation/`（424 checks / 142 tests，0 unexpected）與 `parsing/`、`img-src/`、`blob/`（71 checks / 23 tests，0 unexpected）全數通過。
- **Sanity 與總驗證**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/protocol_overview.py --check`、7 項 `scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）、純 LF 檢查與 `cargo test --workspace -- --test-threads=4` 全數通過。
