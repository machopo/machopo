# RFC 0191 的進度：`Blob.stream()`、`Blob.textStream()` 與 pull-driven 遠端串流讀取

- 開始日期：2026-12-11
- 完成日期：2026-12-11
- 驗收平台：Windows 11

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：pull-driven 遠端 `Blob` 串流層（`dom_api`／`renderer::blob`） | 完成 | 2026-12-11 |
| 第 2 階段：`dom_js` `HostByteSources`、`Blob.stream()`／`Blob.textStream()`、端對端測試、WPT 與收尾 | 完成 | 2026-12-11 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| Renderer pull-driven 遠端讀取 | 背壓（無 `pending_max` 時 `drain` 留置資料於 pipe）、同步緩衝取回、`Consumer::watch` 非同步喚醒、`pull_read` 先於 `ReadStarted`、`expected_len == 0` 與開檔失敗延遲／立即回報、`actual_len` 不符、提前截斷、超送位元組、`max_bytes == 0` 取消、中途取消與 `Buffered` 隔離 | `cargo test -p renderer --lib blob::tests` |
| `Blob.stream()` 本地與介面契約 | WebIDL 屬性描述子（`length = 0`、不可建構、receiver brand check、`[NewObject]`、`File` 繼承）、空 `Blob`（default 與 BYOB `respond(0)`）、`140,000` byte 64 KiB 多塊切片、`slice()`、BYOB 直接寫入與 `{ min }` 跨塊續拉、未對齊 `Uint16Array` 於 EOF 拒絕 `TypeError` | `cargo test -p dom_js --test it streams::` |
| `Blob.textStream()` UTF-8 串流解碼 | 空 `Blob`、開頭單一 UTF-8 BOM 剝除、僅含 BOM 回傳 0 chunk、雙 BOM 保留第二個、4-byte emoji 橫跨 65,536-byte 邊界不斷裂、非法位元組與尾端不完整序列轉 `U+FFFD`、忽略 `blob.type` 的 `charset`、對竄改 `ReadableStream.prototype.pipeThrough` 與 `Promise.prototype.then` 免疫 | `cargo test -p dom_js --test it streams::` |
| 跨 realm 與 detached frame | 移除 `iframe` 後借用 `iframe.contentWindow.Blob.prototype.{stream,textStream}.call(mainBlob)` 回傳主 realm 的 `ReadableStream`；以 `detachedBlob.stream()` 呼叫仍可於原 realm 讀完 | `cargo test -p dom_js --test it streams::` |
| 遠端串流控制與 GC 生命週期（mock `BlobReadSink`） | 未讀與 0-byte 遠端 `Blob` 零 IPC 惰性開啟、`slice()` 偏移傳遞、BYOB `max_bytes` 限制、同步與非同步混讀、遠端 `textStream()` 跨空解碼 BOM／半字元片段於原 promise 續拉、pending 與閒置時 `cancel()` 立即 `cancel_read` 並忽略晚到事件、`Broken` 與遠端 `Error` 產生該 realm 的 `NotReadableError` `DOMException`、中途棄置串流經 GC 與 `prune()` 取消、engine `Drop` 取消殘留讀取 | `cargo test -p dom_js --test it streams::` |
| 跨行程端對端串流 | 真實 multi-process OS `ipc::data_pipe` 下於 `Window` 與 dedicated worker 驗證 140,000-byte 遠端檔（含 BOM 與跨 64 KiB 邊界 emoji）的 default reader、BYOB reader、`textStream()`、中途 `cancel()`，以及檔案截斷後兩方法皆回 `NotReadableError` | `cargo test -p shell --test it blob_registry::blob_stream_and_text_stream_multi_process` |
| 上游 WPT 符合度 | `FileAPI/` 與 `streams/` 套件（刪除已全過的 `tests/wpt/metadata/FileAPI/blob/Blob-stream.any.js.ini`，並移除 `Blob-newobject.any.js.ini`、`Blob-textStream.any.js.ini`、`Blob-methods-from-detached-frame.html.ini` 與 `idlharness.any.js.ini` 中全部 `stream()`／`textStream()` 預期失敗） | `python scripts/test.py wpt --processes 8 FileAPI/ streams/` |

## 做過的檢查

完成日期：2026-12-11，平台：Windows 11（兩階段合併紀錄；無新增 `unsafe`、`elise` `GcObject`／`JsEdge` 或外部 crate，`Cargo.lock` 僅於 `dom_js` 新增既有 `encoding_rs` 依賴邊；無新增視窗層／畫面變更故未改 `about:demo` 或跑真視窗情境）：

- **單元與整合測試**：
  - `cargo test -p renderer --lib blob::tests`：6 passed, 0 failed, 0 ignored（0.00s；初次編譯修正 3 處新測試輔助型別：`decode_read_request`、`TryWriteError::Full`、`handle.clone()`）。
  - `cargo test -p dom_js --test it streams::`：26 passed, 0 failed, 0 ignored（0.04s；初次執行修正 4 處新測試斷言／microtask 切分：`createTestRemoteBlob` 先耗用 `read_id` 1–3、`Uint16Array(4)` 讀未對齊 EOF 改用 1-byte `Blob`，以及將 `cancel()`／`gc()` 移至 `start()` microtask 之後）。
  - `cargo test -p shell --test it blob_registry::blob_stream_and_text_stream_multi_process`：1 passed, 0 failed（0.62s）。
  - 實作期間修正的邊界：於 `compute_max_bytes` 補上 `Brand::ReadableByteStreamController` 檢查，避免 `textStream()` 的 default controller 讀取 byte controller internal fields；`close_byte_controller` 以 `v8::tc_scope!` 包覆並於存在 pending pull-into descriptor 時依 File API 補呼 `byte_controller_respond(0)`；`encode_source_id`／`decode_source_id` 改用 `to_le_bytes`／`from_le_bytes` 消除 `as` 轉型與未觸發之 `clippy::cast_possible_truncation` 期望。
- **WPT 驗證**（`python scripts/test.py wpt --processes 8 FileAPI/ streams/`，2m32s 含 `cargo clean` 後重建 `target/wptrunner/`）：共執行 **6,003 checks（5,612 subtests、391 tests）**，5,929 expected、71 skipped、3 unexpected。5 份更新後的 `Blob.stream()`／`Blob.textStream()` metadata、`Blob-stream-byob-crash.html`、`Blob-stream-sync-xhr-crash.html` 與整套 `streams/` 均為 0 unexpected。其餘 3 項與本次無關且維持原檔未動：
  - `FileAPI/file/File-lastModified.html`：1 項既有時間差失敗（`1796936027068` 超出 `Date.now()` 區間 `[1796936027067, 1796936027067]` 1 ms，屬 `File.lastModified` 與 `Date.now()` 時鐘取樣量化差）。
  - `FileAPI/url/url-lifetime.html`：2 項既有 `UNEXPECTED-PASS`（`Terminating worker revokes its URLs`、`Removing an iframe revokes its URLs`）。
- **Mutation test**（合計 **28/28 caught**；兩份暫存 spec 已刪除，`target/mutate/originals` 確認不存在）：
  - 第 1 階段（`crates/renderer/src/blob.rs`，`cargo test -p renderer --lib blob::tests`，54s，**12/12 caught**）：`stream_skip_actual_len_check`（5 s）、`stream_zero_len_returns_error`（4 s）、`stream_skip_pending_dispatch_on_read_started`（6 s）、`stream_early_outcome_always_drops`（6 s）、`stream_early_outcome_dispatches_without_pending`（4 s）、`stream_allow_overshoot`（4 s）、`stream_skip_read_so_far_update`（4 s）、`stream_keep_pending_max_after_chunk`（4 s）、`stream_eof_ignores_truncation`（4 s）、`stream_skip_rearm_pending_max_on_empty`（4 s）、`stream_drain_ignores_backpressure`（4 s）、`stream_allow_zero_max_bytes`（4 s）。
  - 第 2 階段（`crates/dom_js/src/streams/source.rs`，`cargo test -p dom_js --test it streams::`，5m38s，**16/16 caught**）：`source_skip_prune_on_create`（9 s）、`source_skip_finalizer_push`（8 s）、`source_skip_remote_cancel_on_cancel`（8 s）、`source_skip_remote_cancel_on_drop`（52 s）、`source_wrong_realm_for_blob_stream`（92 s）、`source_ignore_slice_start`（89 s）、`source_ignore_remote_offset`（8 s）、`source_ignore_zero_len_remote`（8 s）、`source_ignore_byob_pending_len`（8 s）、`source_emit_empty_utf8_chunk`（8 s）、`source_skip_utf8_eof_flush`（8 s）、`source_utf8_keep_bom`（8 s）、`source_skip_byob_respond_zero_on_eof`（8 s）、`source_broken_returns_eof`（8 s）、`source_error_uses_type_error`（8 s）、`source_re_park_async_utf8_drops_pending`（8 s）。
- **Workspace 收尾檢查**：
  - 第 1 階段：`cargo fmt --check` 通過、`cargo clippy --workspace --all-targets -- -D warnings` 通過（0 warnings，1m31s）、`cargo test --workspace --no-fail-fast` 通過（67 suites，6,958 passed，0 failed，3 ignored，8m40s 含冷編譯）、`scripts/sanity.py` 7/7 通過（609 docs）。
  - 第 2 階段：`cargo fmt -p dom_js -- --check` 通過（其餘 crate 維持已通過狀態）、`cargo clippy --workspace --all-targets -- -D warnings` 通過（0 warnings，2.82s，另修正測試一處 `clippy::drain_collect`）、`cargo test --workspace --no-fail-fast`（5m06s）67 suites 共 6,962 passed、1 failed、3 ignored（全部新增與既有 `dom_js`／`renderer`／`dom_api`／`blob_registry` 測試均通過；唯一失敗為與本次無關的 `automation_pipe::a_client_not_reading_doesnt_hold_machopo_up`，在 979 支 `shell` 測試高並行負載下處理 5,000 筆 `Browser.getVersion` 耗時 `10.0119551s`，僅超出 10 s 門檻 12 ms，單獨執行 `cargo test -p shell --test it automation_pipe::a_client_not_reading_doesnt_hold_machopo_up` 以 2.06s 通過）、`scripts/sanity.py` 7/7 通過。
