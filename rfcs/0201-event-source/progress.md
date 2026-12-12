# RFC 0201 的進度：`EventSource`（Server-Sent Events）

開始日期：2026-12-12
完成日期：2026-12-12（macOS Apple Silicon）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：網路微調與 DOM／`dom_api`／`dom_js`／`renderer` 端到端實作 | ✅ 已完成 | 2026-12-12 |
| 第 2 段：WPT 納管、示範／情境與文件收尾 | ✅ 已完成 | 2026-12-12 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `protocol::network` 請求驗證（`GET`、無 body、`stream_response`、`Cors`、`Empty`、`Follow`、單一 `Accept: text/event-stream`、`Last-Event-ID` `64 KiB` 與禁 `\r`/`\n`/`\0`）、Browser `check_request` `BadMessageReason::InvalidEventSourceRequest` 與串流 `EventSource` `AtRedirects::Follow` | `cargo test -p protocol --lib validates_event_source_request_constraints`、`cargo test -p browser --lib check_request_enforces_event_source_invariants`、6 條 mutation test |
| `net` 共用 bad-port／Mixed Content 安全檢查、`NetError::is_cors_error`、`Last-Event-ID` 過 preflight 後附掛原始 UTF-8、繞過 HTTP cache、永久重導 `301`/`308` 追蹤、缺少 `Content-Type` 略過 `512 B` 探測與免 60 秒 body 閒置逾時 | `cargo test -p net --test it event_source::`（4 支整合測試）、`cargo test -p net --lib websocket::`（8 支無退步）、5 條 mutation test |
| `EventSource` WebIDL 介面（`Window`／`DedicatedWorker`／`SharedWorker` 暴露、不限 `[SecureContext]`、`dom_wasm` WIT 零擴張）、跨 realm URL 解析與 `MessageEvent` realm、WHATWG §9.2.6 串流解析器（單次 BOM 去除、跨 chunk UTF-8／`CR`/`LF`/`CRLF`、`id:` 持久／重置／含 NUL 略過／空 `data` 提交／`64 KiB` 上限、`64 MiB` buffer 上限、`retry:` 嚴格十進位）、致命 vs 暫時錯誤重連分類、GC rooting 與 `window.stop()`／導覽／worker 關閉中止 | `cargo test -p dom_api --lib eventsource::`（7 支）、`cargo test -p dom_api --test it table::`（13 支）、`cargo test -p dom_wasm --test it wit::`（3 支）、`cargo test -p dom_js --test it eventsource::`（6 支）、12 條 mutation test |
| `renderer::EventSourceManager` 有界 `64 KiB`/turn pipe 排空、EOF 與 `ResourceComplete` 會合、錯誤立即釋放 pipe、主執行緒與 `DedicatedWorker`／`SharedWorker` 真跨行程端對端串流／重連／`301`／`withCredentials`／`window.stop()`／導覽中止 | `cargo test -p renderer --lib eventsource::`（3 支）、`cargo test -p shell --test it eventsource::`（4 支跨行程測試）、3 條 mutation test |
| 上游 WPT `eventsource/` 整目錄納管（`tests/wpt/include.txt`）與既有 4 份 `.ini` 收斂 | `python3 scripts/test.py wpt --no-build --processes 8 eventsource/ workers/constructors/Worker/expected-self-properties.worker.js workers/semantics/interface-objects/001.worker.js workers/semantics/interface-objects/003.any.js fetch/api/request/destination/fetch-destination.https.html` |
| `about:demo` `#eventsource-demo` 離線互動驗證（常數、`SyntaxError`、`data:text/event-stream` 串流事件與 port 22 非同步封鎖）與自動化情境 | `python3 scripts/test.py scenarios eventsource websocket` |

## 做過的檢查

2026-12-12（macOS Apple Silicon，Rust 1.99）：

- **Mutation test**：共 26 條涵蓋 `protocol`、`browser`、`net`、`dom`、`dom_api` 與 `renderer`，**26 / 26 抓到**（初跑 24 caught、1 missed、1 build failed；`EventSourceParser skips line buffer limit` 漏抓係因原單元測試尾端含 `\n` 由 `process_line` 的 `data:` 上限擋下，已於 `crates/dom_api/src/eventsource.rs` 補上未換行超長註解行與跨多行累加測試，另修正 `window.stop()` mutant 避免 move `host`，重跑 `--only` 2 / 2 抓到；實作期間另由 `shell` 跨行程 `301` 測試抓出 Browser `StreamingResourceClient` 對 `EventSource` 採 `AtRedirects::Wait` 的卡住問題並補入對應 mutant；收尾已刪除暫存 TOML 並確認 `target/mutate/` 清空）。
- **WPT**：
  - `eventsource/` 全部 **99 支非 Service Worker 測試（141 / 141 subtests）首跑 100% 通過，零 `expected: FAIL`**；僅為 2 支自動產生的 `serviceworker` 變體（`eventsource-constructor-empty-url.any.serviceworker.html`、`eventsource-constructor-url-bogus.any.serviceworker.html`）加入 `disabled` `.ini`。
  - 既有 `.ini` 收斂：刪除已 5 / 5 全過的 `workers/constructors/Worker/expected-self-properties.worker.js.ini`；自 `workers/semantics/interface-objects/001.worker.js.ini` 與 `003.any.js.ini` 移除 `EventSource` 失敗項；`fetch/api/request/destination/fetch-destination.https.html.ini` 仍受 Service Worker 初始化前置阻擋維持原狀。合計 105 支測試、406 checks、404 expected、2 skipped、0 unexpected。
- **情境測試**：`python3 scripts/test.py scenarios eventsource websocket` 2 / 2 通過（離線 `data:text/event-stream` 完整走完 `open`／`message`／自訂 `ping`／`lastEventId`／`close()` 與 port 22 封鎖失敗）。
- **格式、靜態與 sanity 檢查**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（零警告），以及 `scripts/sanity.py` 全部 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）全數通過。
- **全 workspace 測試**：`cargo test --workspace --no-fail-fast` 68 suites，7,227 passed，0 failed，2 ignored。因新增 `EventSourceData` GC 物件與 `ExecutionContext::event_sources`／`EventTargetImpl::event_source` 欄位，merge 回 `main` 後可於 CI 手動觸發 `nightly.yml` 驗證 GC。
