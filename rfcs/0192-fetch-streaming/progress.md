# RFC 0192 的進度：Fetch 串流回應與 `Request`／`Response` 共用 `Body` 串流語意

開始日期：2026-12-11

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`dom_api::FetchStreamSink` 與 `renderer` `FetchStreamManager` pull-driven 層 | 完成 | 2026-12-11 |
| 第 2 階段：`dom` `body_stream: JsEdge` 與 `Request`／`Response` 本地 `Body` mixin | 未開始 | — |
| 第 3 階段：開啟 `fetch()` 串流回應、跨行程 E2E、WPT 與收尾 | 未開始 | — |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `dom_api` 提供共用 `StreamPullResult`（別名 `BlobPullResult`）、`StreamReadEvent`、`FetchStreamSink`、`FetchedResponseBody` 及 `ScriptEngine`／`WorkerEngine` 預設 no-op hook | `crates/dom_api/src/{fetch.rs,engine.rs,lib.rs}` 編譯通過，不改動 `dom_wasm` |
| `renderer::fetch_stream::FetchStreamManager` 支援無 `pending_max` 背壓、同步取回與 `Consumer::watch` 非同步喚醒、`Read::Done` 與 `ResourceComplete` 雙向會合、失敗立即丟棄 `body_pipe`、`max_bytes == 0`／重複註冊防禦、取消回呼單次送出與 DevTools bytes 條件收集 | `cargo test -p renderer --lib fetch_stream::tests`（5 項單元測試）與第 1 階段 mutation test（12／12 抓到） |
| `resource.stream_response` 暫維持 `request.is_xhr`，零既有行為回歸 | `crates/renderer/src/loader.rs` 僅包裝 `FetchedResponseBody::Inline`，workspace clippy 與測試通過 |
| `Request`／`Response` `body_stream: JsEdge`、`RequestInit.duplex`、本地 `Body` mixin 與原生 `READ_REQ_COLLECT_BYTES` | 第 2 階段驗證 |
| `fetch()` 串流回應、`AbortSignal` 弱參考中止、DevTools `"Fetch"` 標記、跨行程 chunked E2E 與 `fetch/`／`streams/` WPT | 第 3 階段驗證 |

## 做過的檢查

### 第 1 階段（2026-12-11，Windows 11）

- **新增檔案與主要變更**：
  - `crates/dom_api/src/fetch.rs`、`crates/dom_api/src/engine.rs`、`crates/dom_api/src/lib.rs`：新增 `StreamPullResult`（`pub type` 別名 `BlobPullResult`）、`StreamReadEvent::{Chunk, Eof, Error}`（附 `from_pull`）、`FetchStreamSink { pull_stream, cancel_stream }`、`FetchedResponseBody::{Inline(Arc<[u8]>), Stream(u64)}`（`make_response` 暫將 `Stream(_)` 映為 `None` 待第 3 階段接線），以及 `ScriptEngine`／`WorkerEngine` 預設 no-op `set_fetch_stream_sink` 與 `fetch_stream_event`。
  - `crates/renderer/src/fetch_stream.rs`、`crates/renderer/src/lib.rs`：實作 `Window`／worker 共用的 `FetchStreamManager`、`RendererFetchStreamSink`、`FetchStreamFinished`、`FetchCompleteOutcome`（所有 `CancelFn`／`FinishFn` 皆於釋放 `RefCell` borrow 後執行），並先以暫存 `expect(dead_code)`／`cfg_attr(not(test), expect(dead_code))` 標記待第 3 階段移除。
  - `crates/renderer/src/loader.rs`、`crates/dom_js/tests/it/fetch.rs`、`crates/dom_js/tests/it/worker.rs`：同步包裝 `FetchedResponseBody::Inline(...)`。
- **新的測試（`crates/renderer/src/fetch_stream.rs` `fetch_stream::tests`，5 passed / 0 failed / 0 ignored，0.00s）**：
  - `backpressure_sync_drain_watch_and_done_before_complete`
  - `complete_before_done_preserves_buffered_bytes_and_skips_devtools_when_off`
  - `completion_error_drops_pipe_immediately_whether_parked_or_idle`
  - `cancel_zero_max_bytes_and_re_register_emit_single_finish`
  - `callbacks_run_without_holding_manager_borrow`
- **Mutation test（暫存 `rfcs/0192-fetch-streaming/mutate-stage1.toml`，目標 `cargo test -p renderer --lib fetch_stream::tests`，最終 12／12 抓到）**：
  - 首輪 10／12 抓到、2 漏（1m17s）；修補後重跑 2／2 抓到（23s），確認 `target/mutate/originals` 已清除。
  - 首輪漏抓與修正：
    - 原 `fetch_stream_skip_early_error_check` 漏抓：因 `on_complete_locked` 在 `status.error.is_some()` 時已立即清空 `entry.body_pipe = None`，導致 `pull_stream_locked` 入口的重複錯誤檢查成為不可達分支；移除該冗餘分支並改以 `fetch_stream_none_pipe_ignores_error_status` 覆蓋。
    - `fetch_stream_keep_pending_max_after_chunk` 漏抓：原本非同步喚醒測試僅寫入 1 byte `b"!"`，清不清 `pending_max` 結果相同；改寫入 `b"!?"` 並以 `pull_stream(1, 1)` 喚醒後斷言二次 `drain` 回傳 `None`。
  - 12 項 mutant 清單（皆由 `fetch_stream::tests` 抓到）：
    - `fetch_stream_skip_replace_cancel`（重複註冊時跳過取消舊串流，5s）
    - `fetch_stream_skip_watch`（註冊時跳過 `body_pipe.watch`，12s）
    - `fetch_stream_drain_ignores_backpressure`（`drain` 在 `pending_max` 為 `None` 時仍讀 1 byte，11s）
    - `fetch_stream_allow_zero_max_bytes`（停用 `max_bytes == 0` 防禦取消，5s）
    - `fetch_stream_none_pipe_ignores_error_status`（`body_pipe` 為 `None` 時忽略 `status.error` 一律回成功，5s）
    - `fetch_stream_skip_devtools_capture`（停用 DevTools chunk 記錄，5s）
    - `fetch_stream_always_devtools_capture`（忽略 `record_for_devtools` 永遠記錄 chunk，5s）
    - `fetch_stream_keep_pending_max_after_chunk`（讀到 chunk 後未清空 `pending_max`，5s）
    - `fetch_stream_done_ignores_missing_completion`（`Read::Done` 未等 `ResourceComplete` 即直接回 `Eof`，5s）
    - `fetch_stream_on_complete_error_keeps_pipe`（完成狀態帶錯時未立即丟棄 `body_pipe`，5s）
    - `fetch_stream_on_complete_ignores_body_pipe_remaining`（`on_complete` 忽略 `body_pipe` 剩餘資料提前結束，5s）
    - `fetch_stream_cancel_always_sends_ipc`（已完成串流被 cancel 時仍重送取消回呼，5s）
- **視窗裡的手動確認**：無（本階段不涉及視窗層或既有行為切換）。
- **找到的 bug／冗餘**：mutation test 揪出 `pull_stream_locked` 內一處因 `on_complete_locked` 提前 drop `body_pipe` 而不可達的早期錯誤檢查分支，已直接移除。
- **不穩定的測試**：全 workspace 併行執行時，`shell --test it` 有 2 項牆鐘時限斷言超時——`automation_pipe::a_client_not_reading_doesnt_hold_machopo_up`（`12.9750849s`）與 `webdriver::a_session_with_a_hung_page_ends_in_time`（`4.0380874s`）；單獨重跑均通過（`2 passed; 0 failed; finished in 2.66s`）。
- **跑過的檢查與測試數字**：
  - `cargo fmt --check`（通過）；補抽 `CancelFn`／`FinishFn` 型別別名後另跑 `rustfmt --edition 2024 --check crates/renderer/src/fetch_stream.rs`（通過）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 warnings）。
  - `python scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：7／7 通過。
  - `cargo test --workspace --no-fail-fast`：67 suites，7050 passed / 2 failed / 3 ignored（2 項均為上述 `shell --test it` 併行時限抖動，單獨重跑 2 passed / 0 failed）。
