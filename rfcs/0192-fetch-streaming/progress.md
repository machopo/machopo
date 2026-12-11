# RFC 0192 的進度：Fetch 串流回應與 `Request`／`Response` 共用 `Body` 串流語意

開始日期：2026-12-11

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`dom_api::FetchStreamSink` 與 `renderer` `FetchStreamManager` pull-driven 層 | 完成 | 2026-12-11 |
| 第 2 階段：`dom` `body_stream: JsEdge` 與 `Request`／`Response` 本地 `Body` mixin | 完成 | 2026-12-11 |
| 第 3 階段：開啟 `fetch()` 串流回應、跨行程 E2E、WPT 與收尾 | 未開始 | — |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `dom_api` 提供共用 `StreamPullResult`（別名 `BlobPullResult`）、`StreamReadEvent`、`FetchStreamSink`、`FetchedResponseBody` 及 `ScriptEngine`／`WorkerEngine` 預設 no-op hook | `crates/dom_api/src/{fetch.rs,engine.rs,lib.rs}` 編譯通過，不改動 `dom_wasm` |
| `renderer::fetch_stream::FetchStreamManager` 支援無 `pending_max` 背壓、同步取回與 `Consumer::watch` 非同步喚醒、`Read::Done` 與 `ResourceComplete` 雙向會合、失敗立即丟棄 `body_pipe`、`max_bytes == 0`／重複註冊防禦、取消回呼單次送出與 DevTools bytes 條件收集 | `cargo test -p renderer --lib fetch_stream::tests`（5 項單元測試）與第 1 階段 mutation test（12／12 抓到） |
| `resource.stream_response` 暫維持 `request.is_xhr`，零既有行為回歸 | `crates/renderer/src/loader.rs` 僅包裝 `FetchedResponseBody::Inline`，workspace clippy 與測試通過 |
| `Request`／`Response` `body_stream: JsEdge`、`RequestInit.duplex`、本地 `Body` mixin 與原生 `READ_REQ_COLLECT_BYTES` | `cargo test -p dom_js --test it -- streams::fetch_body_`（5 項整合測試，含統一 heap 循環回收與跨 realm 錯誤）與第 2 階段 mutation test（20／20 抓到） |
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

### 第 2 階段（2026-12-11，Windows 11）

- **新增檔案與主要變更（零新增 `unsafe`、零改動 `dom_wasm`）**：
  - `crates/dom/src/fetch.rs`：於 `Request`／`Response` 新增 `body_stream: JsEdge`（初始化為 `()`）與 `Cx::request_body_stream_edge`／`Cx::response_body_stream_edge`；於 `RequestData`／`ResponseData` 新增 `body_is_stream: bool`。
  - `crates/dom_api/src/{typed.rs,blob.rs,body.rs,request.rs,response.rs,fetch.rs,xhr.rs,interfaces.rs,lib.rs}`：新增 `BodyStreamState`、`BodyArg::Stream(N)`（`XMLHttpRequest.send` 維持停用串流路徑以依規範轉字串）、`FetchRequestInit`／`FetchResponseInit`（於字典轉換完成後即時重讀 arg 0 與 `init.body` 的 lock／disturbed 狀態，可重入且不受 `init` getter 竄改）、`ConstructPending::DummyRequestBody`／`ConstructedRequest`、`FetchPromise`／`FetchStartOutcome`（即使 `fetch()` 於建出內部 `Request` 後立即 reject 仍補放 dummy disturbed+locked stream）、`BodyOutcome::PendingStream`、`BodyPromiseBlob` 與共用 `settle_body_read_bytes`（新增 `BlobReadKind::BodyBlob`）；`Request` 與 `Response` 的 `clone()`、`bodyUsed` 與 6 個消費方法改採 `#[calls_script]` 透過預設 no-op `ScriptHost` hook 協作（不改動 `InfoFront::read`／`mutate` 熱路徑）；`new Request` 補齊 `duplex: "half"` 必填、`keepalive` 禁用串流、locked／disturbed 拒絕與搬移 body 後釋放靜態 payload；`fetch()` 遇 `body_is_stream == true` 明確以 `TypeError` reject 並於靜態 `Request` 曾讀取 `.body` 時同步鎖定與標記 disturbed。
  - `crates/dom_js/src/streams/fetch_body.rs`（新增）及 `crates/dom_js/src/streams/{mod.rs,common.rs,readable.rs,byte.rs,source.rs}`、`crates/dom_js/src/{templates.rs,front.rs,info_front.rs,listeners.rs}`：於 `Request.prototype` 與 `Response.prototype` 安裝 JS-only 的唯讀 `body` getter（靜態 `BodyData` 惰性具現化為 `type: "bytes"` `ReadableStream`，已消費則回 disturbed closed byte stream，已 aborted 之靜態 fetch 回應則回 errored byte stream）；於 `readable.rs` 加入 `READ_REQ_COLLECT_BYTES` 並以迭代 pump 驅動內部 default reader（不碰 `getReader`／`read`／`Promise.prototype.then`，嚴格檢查 `is_uint8_array()` 與 `!detached`，`Vec::try_reserve` 防禦，壞 chunk 取消 reader 並於 promise 建置 realm 拋 `TypeError`，隱藏 reader 的 `closed` 與 cancel promise 皆標記 handled 避免誤報 `unhandledrejection`，`BodyCollectors` 以 `v8::Weak::with_finalizer` 清除棄置讀取）；抽出 `readable_stream_default_tee_branches`／`readable_byte_stream_tee_branches` 供 `clone()` 原生分叉。
- **新的測試（`crates/dom_js/tests/it/streams.rs`，5 passed / 0 failed / 0 ignored，0.02s）**：
  - `fetch_body_getter_descriptors_and_null_cases`
  - `fetch_body_request_response_construction_and_move`
  - `fetch_body_clone_consume_and_tamper_resistance`
  - `fetch_body_static_lazy_fetch_abort_gc_and_cross_realm`
  - `fetch_body_stream_cycle_collected_by_unified_gc`（以 `Env::window` + `WeakRef` + stackless `full_gc()` 同時驗證活體 `Response.body` 不被誤收，以及 `Response`／`Request` 與捕獲自身 wrapper 的 `ReadableStream` closure 循環均可回收）
- **Mutation test（暫存 `rfcs/0192-fetch-streaming/mutate-stage2.toml`，目標 `cargo test -p dom_js --test it -- streams::fetch_body_`，最終 20／20 抓到）**：
  - 首輪 19／20 抓到、1 漏（36m20s）；修補後以 `--only fetch_body_getter_skips_body_used_disturb` 單項重跑 1／1 抓到（4m21s），確認 `target/mutate/originals` 已清除。
  - 首輪漏抓與修正：
    - `fetch_body_getter_skips_body_used_disturb` 漏抓：因 `fetch_body_static_lazy_fetch_abort_gc_and_cross_realm` 在呼叫 `await rd.read()` 之後才讀取 `consumed.bodyUsed`（`read()` 本身就會設 disturbed）；改為在 `b.getReader()` 之前擷取 `usedBeforeRead = consumed.bodyUsed` 後即抓到。
  - 20 項 mutant 清單（皆由 `streams::fetch_body_*` 抓到）：
    - `front_allow_stream_in_xhr`（`front.rs` 允許 `XHR.send` 走 `BodyArg::Stream`，90s）
    - `request_skip_duplex_required`（`request.rs` 跳過串流 body 必填 `duplex`，102s）
    - `request_skip_keepalive_stream_reject`（`request.rs` 允許直接建構 `keepalive: true` 串流 `Request`，74s）
    - `request_skip_move_keepalive_reject`（`request.rs` 允許搬移串流 `Request` 時設 `keepalive: true`，75s）
    - `request_skip_init_stream_readable_check`（`request.rs` 跳過 `init.body` 串流可用性檢查，75s）
    - `request_skip_input_stream_unusable_check`（`request.rs` 搬移 `input` 時忽略 `body_stream` locked／disturbed，74s）
    - `request_skip_copy_body_stream`（`request.rs` 搬移時跳過複製 `body_stream` edge，101s）
    - `request_skip_moved_input_dummy`（`request.rs` 搬移後跳過安裝 dummy disturbed+locked 串流，100s）
    - `response_skip_stream_readable_check`（`response.rs` 跳過 `body` 串流可用性檢查，74s）
    - `response_skip_tee_on_clone`（`response.rs` `clone()` 跳過 `tee_body_stream`，98s）
    - `fetch_allow_stream_upload`（`fetch.rs` 放行 `body_is_stream == true` 上傳，113s）
    - `fetch_skip_disturb_static_request`（`fetch.rs` 消費靜態 `Request` 後跳過鎖定與標記已具現化串流，112s）
    - `body_used_reports_locked_as_true`（`body.rs` 將僅 locked 未 disturbed 回報為 `bodyUsed = true`，112s）
    - `body_usable_ignores_locked`（`body.rs` 忽略 locked 僅看 disturbed，25s）
    - `body_skip_aborted_static_response`（`body.rs` 跳過已 aborted 靜態 `Response` 檢查，192s）
    - `fetch_body_getter_skips_body_used_disturb`（`fetch_body.rs` 已消費靜態 body 惰性 `.body` 未標 disturbed，181s）
    - `fetch_body_collect_accepts_non_uint8_array`（`fetch_body.rs` 將 `is_uint8_array()` 放寬為 `is_array_buffer_view()`，171s）
    - `fetch_body_collect_accepts_detached_view`（`fetch_body.rs` 允許 detached `Uint8Array` chunk，74s）
    - `fetch_body_collect_skips_cancel_on_bad_chunk`（`fetch_body.rs` 遇到無效 chunk 時跳過取消 reader，74s）
    - `fetch_body_collect_wrong_realm_type_error`（`fetch_body.rs` 壞 chunk `TypeError` 誤用目前 context 而非 promise 建置 realm，74s）
- **視窗裡的手動確認**：無（本階段不涉及視窗層或 `fetch()` 網路開關切換）。
- **找到的 bug／設計細節**：`RequestInit`／`duplex` 已於既有 `dom_api` 宣告且由 `dom_api_macros` 依字母序讀取；實作時改以 `FetchRequestInit`／`FetchResponseInit` 於字典讀取後重讀狀態，避免 `init` getter 事後鎖定串流產生 TOCTOU；此外改為隱藏 reader 的 `closed` promise 與 bad-chunk cancel promise 一併 `mark_as_handled()` 避免誤觸 `unhandledrejection`。
- **不穩定的測試**：全 workspace 併行執行時，`shell --test it` 有 3 項時限／取樣斷言抖動——`automation_pipe::a_client_not_reading_doesnt_hold_machopo_up`（`10.3769246s`）、`automation_pipe::the_profiler_samples_the_pages_script`（`[20462, 5479]`）與 `webdriver::a_session_with_a_hung_page_ends_in_time`（`4.1260178s`）；單獨重跑均通過（`3 passed; 0 failed; finished in 4.26s`）。
- **跑過的檢查與測試數字**：
  - `cargo fmt --check`（通過）；依 clippy `question_mark` 修正 `crates/dom_js/src/streams/fetch_body.rs` 第 647 行後另跑 `rustfmt --edition 2024 --check crates/dom_js/src/streams/fetch_body.rs`（通過）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 warnings）。
  - `python scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：7／7 通過。
  - `cargo test --workspace --no-fail-fast`：67 suites，7054 passed / 3 failed / 3 ignored（3 項均為上述 `shell --test it` 併行時限／取樣抖動，單獨重跑 3 passed / 0 failed）。
