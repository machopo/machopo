# RFC 0192 的進度：Fetch 串流回應與 `Request`／`Response` 共用 `Body` 串流語意

- 開始日期：2026-12-11
- 完成日期：2026-12-11（Windows 11，pinned Rust toolchain；**merge 回 `main` 後可於 GitHub Actions 手動開始 `nightly.yml`（選 `gc`），亦會於每日排程執行**）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`dom_api::FetchStreamSink` 與 `renderer` `FetchStreamManager` pull-driven 層 | 完成 | 2026-12-11 |
| 第 2 階段：`dom` `body_stream: JsEdge` 與 `Request`／`Response` 本地 `Body` mixin | 完成 | 2026-12-11 |
| 第 3 階段：開啟 `fetch()` 串流回應、跨行程 E2E、WPT 與收尾 | 完成 | 2026-12-11 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `dom_api` 跨層介面 | 複用 `StreamPullResult`（別名 `BlobPullResult`），新增 `StreamReadEvent`、`FetchStreamSink { pull_stream, cancel_stream }`、`FetchedResponseBody::{Inline, Stream}`、`ScriptEngine`／`WorkerEngine` 預設 no-op `set_fetch_stream_sink`／`fetch_stream_event` 與 `ScriptHost::{bind_fetch_response_stream, cancel_fetch_stream}`（`did_receive_response` 立即取消未綁定／opaque／opaque-redirect／null-body 串流）；不擴充 `dom_wasm` WIT | `cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py deps`、`dom_js --test it -- streams::fetch_stream_source_` 與第 3 階段 mutation test |
| `renderer` pull-driven 管理 | `renderer::fetch_stream::FetchStreamManager`（`Window` 與 `DedicatedWorker`／`SharedWorker` 共用）於無 `pending_max` 時維持 `ipc::data_pipe` 端對端背壓、支援同步取回與 `Consumer::watch` 非同步喚醒、`Read::Done` 與 `ResourceComplete { status }` 雙向會合、失敗立即丟棄 `body_pipe`、`max_bytes == 0`／重複註冊防禦、`CompletionState` 確保 `on_finish` 至多送出一次且均於 `RefCell` borrow 外執行；僅在 `record_for_devtools == true` 且收到 `ResourceComplete` 後將已結束的 pipe 排空至 `buffered: VecDeque<Bytes>` 並保留 ref-counted 切片供後續 `pull_stream` 讀取 | `cargo test -p renderer --lib fetch_stream::tests`（6／6 通過，0.00s）、第 1 階段 mutation test（12／12）與第 3 階段 `fetch_stream` mutation test（3／3） |
| `dom` 與本地 `Body` mixin | `dom::Request`／`dom::Response` 各新增 `body_stream: elise::JsEdge`（初始化為 `()`，統一 heap 可回收循環）與 `body_is_stream: bool`（零新增 `GcObject` 種類、零新增 `unsafe`）；`FetchRequestInit`／`FetchResponseInit` 於字典轉換後重讀 lock／disturbed 快照、強制 `RequestInit.duplex: "half"`、禁止 `keepalive: true` 攜帶或搬移串流、搬移後釋放靜態 payload 並置入 dummy disturbed／locked stream；`Request`／`Response` `clone()`（已具現化時原生 `tee`）、`bodyUsed` 與 6 個消費方法採 `#[calls_script]` 經預設 no-op `ScriptHost` hook 協作；`fetch()` 遇 `body_is_stream == true` 明確以 `TypeError` reject；JS-only `Request.prototype.body`／`Response.prototype.body` 靜態 body 惰性具現化（已消費回 locked 且 disturbed 的 closed byte stream），並以原生 `READ_REQ_COLLECT_BYTES` 迭代收集嚴格 `Uint8Array` chunk（對 prototype 竄改免疫、跨 realm `TypeError`） | `cargo test -p dom_js --test it -- streams::fetch_body_`（5／5 通過，0.03s，含 `fetch_body_stream_cycle_collected_by_unified_gc`）、第 2 階段 mutation test（20／20）與 `fetch/` WPT |
| `fetch()` 串流回應與 DevTools／Log | `HostByteSource::FetchResponse { stream_id, abort_callback_id }` 以 `controller_weak` 搭僅攜帶 `source_id` 的 `dom::AbortAlgorithm` 回呼達成同步中止且不釘死棄置串流；`TypeError("Failed to fetch")`、`cancel_unbound_fetch_response()`（涵蓋 `V8Engine`／`window`／`V8WorkerEngine` 早退）與 `Caches::drop` 全數取消；`loader.rs` 對非同步 `fetch()` 啟用 `resource.stream_response = true`；`NetworkAgent::will_send` 改傳明確 `is_xhr: bool` 區分 `"Fetch"` 與 `"XHR"`；`documents.rs` 保留 4xx／5xx 與失敗 `fetch()` 至 `log_agent`／`log_load` 的紀錄 | `dom_js --test it -- streams:: fetch::`（38／38）、`shell --test it -- fetch:: xhr:: devtools_network:: devtools_log::`（含 `streaming_fetch_chunked_byob_cancel_abort_truncated_and_worker`、`devtools_network_distinguishes_streaming_fetch_from_xhr` 與 `devtools_log::failed_loads_are_logged_and_kept`）與第 3 階段 `shell`／`dom` mutation test（4／4＋8／8） |
| WPT 與文件收尾 | `streams/` 零迴歸；收斂 `tests/wpt/metadata/fetch/` 受惠預期檔；刪除所有暫存 mutation spec；同步更新 `docs/limitations.md`、`docs/architecture.md`、`crates/{dom,dom_api,dom_js}/README.md`、`rfcs/0192-fetch-streaming/README.md` 與 `rfcs/README.md` | `python scripts/test.py wpt --processes 8 fetch/ streams/`、`python scripts/sanity.py`（7／7，611 份文件） |

## 做過的檢查（2026-12-11，Windows 11）

### 主要實作與新增測試

- **`renderer`（[fetch_stream.rs](../../crates/renderer/src/fetch_stream.rs) `fetch_stream::tests`，6 passed / 0 failed，0.00s；`renderer --lib` 191 passed / 0 failed，0.16s［新增第 6 項後另跑 `fetch_stream::tests` 6／6］）**：
  - `backpressure_sync_drain_watch_and_done_before_complete`、`complete_before_done_preserves_buffered_bytes_and_skips_devtools_when_off`、`completion_error_drops_pipe_immediately_whether_parked_or_idle`、`cancel_zero_max_bytes_and_re_register_emit_single_finish`、`callbacks_run_without_holding_manager_borrow`、`devtools_reports_completed_unread_stream_once_and_preserves_body`。
- **`dom_js`（[streams.rs](../../crates/dom_js/tests/it/streams.rs)，`streams:: fetch::` 38 passed / 0 failed，0.06s；修正鎖定語意後 `streams::fetch_body_` 5 passed / 0 failed，0.03s）**：
  - `fetch_body_getter_descriptors_and_null_cases`、`fetch_body_request_response_construction_and_move`、`fetch_body_clone_consume_and_tamper_resistance`、`fetch_body_static_lazy_fetch_abort_gc_and_cross_realm`、`fetch_body_stream_cycle_collected_by_unified_gc`、`fetch_stream_source_sync_async_byob_abort_gc_and_drop`。
- **`shell` 跨行程端對端測試（[fetch.rs](../../crates/shell/tests/it/fetch.rs)、[xhr.rs](../../crates/shell/tests/it/xhr.rs)）**：
  - `fetch::streaming_fetch_chunked_byob_cancel_abort_truncated_and_worker`（原始 `TcpListener` chunked server 搭配 `Gate` barrier 驗證主視窗與 dedicated worker EOF 前逐塊送達、BYOB 讀取、`reader.cancel()` 與 `AbortController.abort()` 關閉伺服器 socket，以及截斷 chunked 回應 reject `TypeError`）。
  - `xhr::devtools_network_distinguishes_streaming_fetch_from_xhr`（驗證 `Network.requestWillBeSent`／`responseReceived` 回報 `type == "Fetch"` 與完整 `Network.getResponseBody`）。
  - 既有 `blob_registry::truncated_file_blob_fails_cleanly_across_all_consumers` 同步更新為讀取 `await (await fetch(url)).arrayBuffer()` 以符合串流 `fetch()` 於標頭即 resolve 的語意。

### WPT

- `python scripts/test.py wpt --processes 8 fetch/ streams/`（906 個測試檔，1m55s）：`streams/` 零迴歸；`fetch/` 共有 89 個測試檔、449 項子測試轉為 `UNEXPECTED-PASS`（已知間歇項目：`/fetch/api/cors/cors-keepalive.any.html` 30 subtests）。
- 修正 `response-stream-disturbed-5.any.{html,worker,sharedworker}` 後，以 `MACHOPO_UPDATE_EXPECTATIONS=1` 重跑受影響的 34 份 `fetch/` 測試（115 個子頁，55s；89 unexpected results 中 86 項為 unexpected pass，其餘 3 項皆為 `request-upload.h2.any.{html,worker,sharedworker}`），共更新 34 份 `.ini`（修改 26 份、刪除 8 份已全過檔案，`-1333 / +13` 行，全數為 LF；新增行僅限 `request-upload.h2.any.js.ini`，因 `new Request(..., { body: stream, duplex: "half" })` 現已支援而跨網路串流上傳依設計以 `TypeError` reject）。
- **未動到的既有 Windows 逾時**：`fetch/api/request/request-bad-port.any.worker.html` 在全跑與單獨重跑皆於 port 13 逾時（與 `tests/wpt/metadata/fetch/api/request/request-bad-port.any.js.ini` 內既有的 `.html`／`.sharedworker.html` `if os == "win": TIMEOUT` 屬同一 Windows loopback `ECONNREFUSED` 耗時問題），維持未改動。

### Mutation test（合計 47／47 抓到；暫存 TOML 皆已刪除，並確認 `target/mutate/originals` 不存在）

- **第 1 階段（`renderer --lib fetch_stream::tests`，12／12；首輪 10／12［1m17s］，移除不可達早期錯誤檢查與補雙位元組 `b"!?"` 喚醒斷言後補跑 2／2［23s］）**：`fetch_stream_skip_replace_cancel`（5s）、`fetch_stream_skip_watch`（12s）、`fetch_stream_drain_ignores_backpressure`（11s）、`fetch_stream_allow_zero_max_bytes`（5s）、`fetch_stream_none_pipe_ignores_error_status`（5s）、`fetch_stream_skip_devtools_capture`（5s）、`fetch_stream_always_devtools_capture`（5s）、`fetch_stream_keep_pending_max_after_chunk`（5s）、`fetch_stream_done_ignores_missing_completion`（5s）、`fetch_stream_on_complete_error_keeps_pipe`（5s）、`fetch_stream_on_complete_ignores_body_pipe_remaining`（5s）、`fetch_stream_cancel_always_sends_ipc`（5s）。
- **第 2 階段（`dom_js --test it -- streams::fetch_body_`，20／20；首輪 19／20［36m20s］，將 `consumed.bodyUsed` 讀取提前至 `b.getReader()` 前後單項重跑 1／1［4m21s］）**：`front_allow_stream_in_xhr`（90s）、`request_skip_duplex_required`（102s）、`request_skip_keepalive_stream_reject`（74s）、`request_skip_move_keepalive_reject`（75s）、`request_skip_init_stream_readable_check`（75s）、`request_skip_input_stream_unusable_check`（74s）、`request_skip_copy_body_stream`（101s）、`request_skip_moved_input_dummy`（100s）、`response_skip_stream_readable_check`（74s）、`response_skip_tee_on_clone`（98s）、`fetch_allow_stream_upload`（113s）、`fetch_skip_disturb_static_request`（112s）、`body_used_reports_locked_as_true`（112s）、`body_usable_ignores_locked`（25s）、`body_skip_aborted_static_response`（192s）、`fetch_body_getter_skips_body_used_disturb`（181s）、`fetch_body_collect_accepts_non_uint8_array`（171s）、`fetch_body_collect_accepts_detached_view`（74s）、`fetch_body_collect_skips_cancel_on_bad_chunk`（74s）、`fetch_body_collect_wrong_realm_type_error`（74s）。
- **第 3 階段（15／15 一次全數抓到）**：
  - `renderer --lib fetch_stream::tests`（3／3，28s）：`fetch_stream_devtools_skip_drain_on_complete`（8s）、`fetch_stream_buffered_ignores_max_bytes`（8s）、`fetch_stream_drain_skips_devtools_flush`（8s）。
  - `shell --test it -- fetch::streaming_fetch_chunked_ xhr::devtools_network_distinguishes_`（4／4，3m05s）：`loader_disable_fetch_stream_response`（33s）、`network_agent_invert_is_xhr`（18s）、`documents_skip_streaming_fetch_branch`（58s）、`worker_skip_streaming_fetch_branch`（58s）。
  - `dom_js --test it -- streams::fetch_stream_source_ streams::fetch_body_static_lazy_`（8／8，17m02s）：`dom_api_skip_unbound_response_cancel`（74s）、`dom_api_skip_null_body_stream_drop`（73s）、`engine_skip_early_return_stream_cancel`（191s）、`fetch_body_skip_lock_when_already_used`（173s）、`source_fetch_error_kind_not_readable`（165s）、`source_skip_controller_weak_store`（173s）、`source_abort_cb_skip_cancel_stream`（157s）、`source_cancel_all_skip_fetch_cancel`（13s）。

### 找到並修正的 bug 與設計調整

1. **不可達分支移除（第 1 階段）**：`on_complete_locked` 遇錯即清空 `entry.body_pipe = None`，移除 `pull_stream_locked` 內重複的早期錯誤檢查。
2. **TOCTOU 與 `unhandledrejection` 防護（第 2 階段）**：改用 `FetchRequestInit`／`FetchResponseInit` 於字典轉換後重讀串流狀態以防 `init` getter 事後鎖定；將隱藏 reader 的 `closed` 與 bad-chunk cancel promise 皆標記 handled。
3. **早退未取消串流（第 3 階段）**：`V8Engine::fetch_response`、`window::fetch_response` 與 `V8WorkerEngine::fetch_response` 若在抵達 `dom_api::did_receive_response` 前返回（例如 fetch 已提前 abort），原本會漏掉 `cancel_stream`；已抽出 `cancel_unbound_fetch_response()` 於三處補齊。
4. **DevTools 未讀 `fetch()` 遲未觸發 `Network.loadingFinished`（第 3 階段）**：8 項 `devtools_network::` 測試呼叫 `fetch(...)` 後未消費 body；於 `FetchStreamManager` 補上僅在 `record_for_devtools == true` 且收到 `ResourceComplete` 後將已結束的 pipe 排空至 `buffered: VecDeque<Bytes>` 並透過 `CompletionState` 單次送出 `on_finish`（重跑 `devtools_network::` 18／18 通過，2.78s）。
5. **已消費靜態 body 惰性 `.body` 未鎖定（第 3 階段）**：WPT `response-stream-disturbed-5.any.{html,worker,sharedworker}` 揪出靜態 body 先消費後再存取 `.body` 時僅設 disturbed 未 lock reader；於 `fetch_body.rs` `open_body_getter` 補上 `acquire_default_reader` + `mark_reader_closed_handled`。
6. **串流 `fetch()` 錯誤與 4xx／5xx 未寫入 `log_agent`（第 3 階段）**：`devtools_log::failed_loads_are_logged_and_kept` 揪出切換 `stream_response = true` 後失敗請求改走 `did_receive_resource_head`／`did_receive_resource_complete` 而繞過 `log_load`；已於 `documents.rs` 補回（重跑 `devtools_log::`、`blob_registry::truncated_file_blob_` 與下述抖動項共 14／14 通過，4.69s）。

### 最終檢查與不穩定測試

- **視窗裡的手動確認**：無（本 RFC 不涉及視窗層繪製或輸入流程）。
- **LF 檢查**：改動與新增檔案 0 個 CRLF。
- **`cargo fmt --check`**：通過（後續補改 `window.rs`、`documents.rs`、`blob_registry.rs` 皆經 `rustfmt --edition 2024 --check` 通過）。
- **`cargo clippy --workspace --all-targets -- -D warnings`**：通過（修正 `window.rs` 一處 `clippy::drop-non-drop` 後 0 warnings；補改 `documents.rs`／`blob_registry.rs` 後再跑 `-p renderer -p shell --all-targets -- -D warnings` 通過）。
- **`python scripts/sanity.py`**（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：7／7 通過（611 份文件）。
- **`cargo test --workspace --no-fail-fast`**：
  - 第 1 階段：67 suites，7050 passed / 2 failed / 3 ignored（`shell --test it` 2 項併行牆鐘時限抖動 `automation_pipe::a_client_not_reading_doesnt_hold_machopo_up`［`12.975s`］、`webdriver::a_session_with_a_hung_page_ends_in_time`［`4.038s`］，單獨重跑 2／2 通過，2.66s）。
  - 第 2 階段：67 suites，7054 passed / 3 failed / 3 ignored（`shell --test it` 3 項併行時限／取樣抖動，另含 `automation_pipe::the_profiler_samples_the_pages_script`，單獨重跑 3／3 通過，4.26s）。
  - 第 3 階段最終全跑：67 suites，7058 passed / 3 failed / 3 ignored；其中 2 項為上述 `devtools_log::failed_loads_are_logged_and_kept` 與 `blob_registry::truncated_file_blob_fails_cleanly_across_all_consumers`，第 3 項為已知併行時限抖動 `automation_pipe::a_client_not_reading_doesnt_hold_machopo_up`（`11.379253s`）；修補後連同整個 `devtools_log::` 重跑共 14 passed / 0 failed（4.69s）。
