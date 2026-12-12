# RFC 0201 的進度：`EventSource`（Server-Sent Events）

開始日期：2026-12-12

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：網路微調與 DOM／`dom_api`／`dom_js`／`renderer` 端到端實作 | ✅ 已完成 | 2026-12-12 |
| 第 2 段：WPT 納管、示範／情境與文件收尾 | ⏳ 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `protocol::network` 請求驗證（`GET`、無 body、`stream_response`、`Cors`、`Empty`、`Follow`、單一 `Accept: text/event-stream`、`Last-Event-ID` 64 KiB 與禁 `\r`/`\n`/`\0`）與 Browser `check_request` `BadMessageReason::InvalidEventSourceRequest`、`AtRedirects::Follow` | `cargo test -p protocol --lib validates_event_source_request_constraints`、`cargo test -p browser --lib check_request_enforces_event_source_invariants`、`mutants-1.toml` 6 條 mutation test |
| `net` 共用 bad port／Mixed Content 安全檢查、`NetError::is_cors_error`、`Last-Event-ID` 過 preflight 後附掛原始 UTF-8、繞過 HTTP cache、永久重導 `301`/`308` 追蹤、缺少 `Content-Type` 略過 512 B 探測與免 60 秒 body 閒置逾時 | `cargo test -p net --test it event_source::`（4 支整合測試）、`cargo test -p net --lib websocket::`（8 支既有測試無退步）、`mutants-1.toml` 5 條 mutation test |
| `EventSource` WebIDL 介面（`Window`／`DedicatedWorker`／`SharedWorker` 暴露、不限 `[SecureContext]`、`dom_wasm` WIT 零擴張）、跨 realm URL 解析與 `MessageEvent` realm、WHATWG §9.2.6 串流解析器（單次 BOM 去除、跨 chunk UTF-8／`CR`/`LF`/`CRLF`、`id:` 持久／重置／含 NUL 略過／空 `data` 提交／64 KiB 上限、64 MiB buffer 上限、`retry:` 嚴格十進位）、致命 vs 暫時錯誤重連分類、GC rooting 與 `window.stop()`／導覽／worker 關閉中止 | `cargo test -p dom_api --lib eventsource::`（7 支）、`cargo test -p dom_api --test it table::`（13 支）、`cargo test -p dom_wasm --test it wit::`（3 支）、`cargo test -p dom_js --test it eventsource::`（6 支）、`mutants-1.toml` 12 條 mutation test |
| `renderer::EventSourceManager` 有界 `64 KiB`/turn pipe 排空、EOF 與 `ResourceComplete` 會合、錯誤立即釋放 pipe、主執行緒與 `DedicatedWorker`／`SharedWorker` 真跨行程端對端串流／重連／`301`／`withCredentials`／`window.stop()`／導覽中止 | `cargo test -p renderer --lib eventsource::`（3 支）、`cargo test -p shell --test it eventsource::`（4 支跨行程測試）、`mutants-1.toml` 3 條 mutation test |

## 做過的檢查

### 第 1 段（2026-12-12，macOS Apple Silicon）

- `cargo fmt --check`：通過。
- `cargo clippy --workspace --all-targets -- -D warnings`：通過，零警告。
- `scripts/sanity.py` 全部 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過。
- 針對性測試：`protocol`（1/1）、`browser`（1/1）、`net` `event_source::`（4/4）與 `websocket::`（8/8）、`dom_api` `eventsource::`（7/7）與 `table::`（13/13）、`dom_wasm` `wit::`（3/3）、`dom_js` `eventsource::`（6/6）、`renderer` `eventsource::`（3/3）、`shell` `eventsource::`（4/4）。
- Mutation test（`python3 scripts/test.py mutate rfcs/0201-event-source/mutants-1.toml --keep-going`）：26 / 26 抓到（初跑 24 caught、1 missed、1 build failed；「`EventSourceParser skips line buffer limit`」漏抓是因為原本單元測試尾端含 `\n` 由 `process_line` 的 `data:` 上限擋下，已於 `crates/dom_api/src/eventsource.rs` 補上未換行超長註解行測試與跨多行累加測試，另修正 `window.stop()` mutant 避免 move `host`，重跑 `--only` 2 / 2 抓到，確認 `target/mutate/` 已清空還原）。
- `cargo test --workspace --no-fail-fast`：68 suites，7,227 passed，0 failed，2 ignored。
