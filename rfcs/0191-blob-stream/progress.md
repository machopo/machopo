# RFC 0191 的進度：`Blob.stream()`、`Blob.textStream()` 與 pull-driven 遠端串流讀取

開始日期：2026-12-11

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：pull-driven 遠端 `Blob` 串流層（`dom_api`／`renderer::blob`） | 完成 | 2026-12-11 |
| 第 2 階段：`dom_js` `HostByteSources`、`Blob.stream()`／`Blob.textStream()`、端對端測試、WPT 與收尾 | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 遠端串流 pull-driven 背壓、同步緩衝取回與 `Consumer::watch` 非同步喚醒 | `cargo test -p renderer --lib blob::tests` |
| 遠端串流 `expected_len == 0`、`ReadStarted` 提早完成／失敗、`actual_len` 不符、提前截斷、超送位元組、`max_bytes == 0`、取消與 `Buffered` 隔離 | `cargo test -p renderer --lib blob::tests` |

## 做過的檢查

### 第 1 階段（2026-12-11，Windows 11）

- **實作摘要**：
  - `crates/dom_api/src/blob.rs`、`crates/dom_api/src/lib.rs`：新增並匯出 `BlobPullResult::{Chunk, Eof, Error, Pending}`，擴充 `BlobReadEvent::{Chunk, Eof}` 與 `BlobReadSink::{start_stream_read, pull_read}`。
  - `crates/renderer/src/blob.rs`：將 `ActiveRead` 拆為 `ActiveReadMode::{Buffered, Streaming}`，實作 `PendingStreamOutcome`、`finish_early_stream`、`poll_stream_locked`、`start_stream_read`、`pull_read`（全程以 `u64` 嚴格比對 `expected_len`；`pending_max` 為 `None` 時 `drain_locked` 留置管線資料施加背壓；`max_bytes == 0` 取消並回 `Error`），並保留既有 `Buffered` 行為。
  - `crates/dom_js/src/engine.rs`、`crates/dom_js/src/worker.rs`：補上 `BlobReadEvent::{Chunk, Eof}` 暫時 no-op match 分支維持編譯。
- **新增測試**：`crates/renderer/src/blob.rs` 新增 `streaming_read_applies_backpressure_and_serves_sync_then_async` 與 `streaming_read_validates_lengths_early_outcomes_and_cancel`。
- **編譯／單元測試**：
  - 初次編譯修正 3 處測試輔助型別錯誤（`decode_read_request` 參數型別、`TryWriteError::Full` unit variant、`handle.clone()`）。
  - `cargo test -p renderer --lib blob::tests`：6 passed, 0 failed, 0 ignored（0.00s）。
- **Mutation test**（`python scripts/test.py mutate rfcs/0191-blob-stream/mutate-stage1.toml --keep-going`，54s，**12/12 caught**，已確認 `target/mutate/originals` 移除）：
  - `stream_skip_actual_len_check`：caught（5 s）
  - `stream_zero_len_returns_error`：caught（4 s）
  - `stream_skip_pending_dispatch_on_read_started`：caught（6 s）
  - `stream_early_outcome_always_drops`：caught（6 s）
  - `stream_early_outcome_dispatches_without_pending`：caught（4 s）
  - `stream_allow_overshoot`：caught（4 s）
  - `stream_skip_read_so_far_update`：caught（4 s）
  - `stream_keep_pending_max_after_chunk`：caught（4 s）
  - `stream_eof_ignores_truncation`：caught（4 s）
  - `stream_skip_rearm_pending_max_on_empty`：caught（4 s）
  - `stream_drain_ignores_backpressure`：caught（4 s）
  - `stream_allow_zero_max_bytes`：caught（4 s）
- **階段收尾檢查**：
  - `cargo fmt --check`：通過。
  - `cargo test --workspace --no-fail-fast`：67 suites，6,958 passed，0 failed，3 ignored（8m40s，含 `cargo clean` 後冷編譯）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 warnings，1m31s）。
  - `scripts/sanity.py`：7 項全部通過（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`［609 docs］）。
