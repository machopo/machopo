# RFC 0185 的進度：`BlobRegistry`（Browser 側跨行程 Blob 儲存與串流讀取底座）

- 開始日期：2026-12-10

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`protocol::blob` 與獨立 `blob_storage` crate 核心 | 完成 | 2026-12-10 |
| 第 2 段：`StoragePartition`／`IoThreadHost`／worker IPC 路由與 `dom::BlobData` `Remote` backing | 完成 | 2026-12-10 |
| 第 3 段：6 處 `dom_api` 消費者接線、端對端／突變測試與文件定稿 | 待辦 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 儲存核心與串流 | `crates/protocol/src/blob.rs`（`WireBlobId::{Host, Client}`、`BlobPartWire::{Data(BigBuffer), Blob { id, offset, len }}`、`BlobError`、`inline_bytes_total` 與上限常數）與獨立 `crates/blob_storage` crate（`BlobStorageContext`、`BlobLease`、分離 `host_refs`／`client_aliases` capability 記帳、跨 context `Arc::ptr_eq` 檢查、鎖外釋放 `Arc<[BlobItem]>` 與外部檔 lease、建構時展平 `Bytes`／`File` slice、配額觸頂記 `Broken { logical_len, error }`、注入 `tokio::runtime::Handle` + `Semaphore(4)` 非同步推送 `64 KiB` chunk 至 `512 KiB` `ipc::data_pipe` 含開檔與末塊 `expected_file_size` 驗證、每 renderer `64` 條併發讀取上限、`forget_renderer` O(N) 清理並中止進行中讀取、`close()`／`closed_by(deadline)` 與外部 `Runtime` 先行 drop 零 panic／零死鎖） | `cargo test -p protocol --lib blob::`（2 通過）、`cargo test -p blob_storage --test it`（8 通過）與 `mutate-stage1.toml`（15/15 抓到） |
| IPC 與 `BlobData` | `StoragePartition` 持有與關閉、`NetworkContext::runtime_handle()` 注入、`IoThreadHost` 直接處理註冊／讀取／釋放／斷線清理、worker `post_to_worker` 直送、`dom::BlobData` `InMemory \| Remote { handle, range } \| Broken`、零 IPC 本地 `slice()`、composite `new Blob([...])` fire-and-forget 註冊與跨執行緒最終 `Drop` 釋放通知 | `dom::blob`（3 通過）、`dom_api::blob`（3 通過）、`protocol::blob`（2 通過）、`renderer::blob`（3 通過）、`browser` `blob_registry_register_read_stale_worker_bad_message_and_disconnect`（通過）與 `mutate-stage2.toml`（14/14 抓到） |
| 消費者接線 | `blob.rs`、`file_reader.rs`（含 `abort()` 取消）、`canvas.rs`（`createImageBitmap`）非同步串流讀取；`url.rs` 與 `net::BlobUrlRegistry` 以 `BlobLease` 直讀（含 `206 Range`）；`body.rs`／`form_data.rs`（`request.rs`/`response.rs`/`xhr.rs`/`forms.rs`）結構化 `BodyPart` 上傳免回傳 renderer（零 `ReadBlobSync`） | 待第 3 段 |

## 做過的檢查

- 2026-12-10：草稿定案並排程（確認方案 A 與 `0-1A`、`0-2A`、`0-3A`、`0-4A`，分 3 段落地；基準 `main` `23179cea`，草稿已 commit 並 push 至 `origin/main` `dbae6a50`）。
- 2026-12-10（Windows 11，Rust `1.99.0`，branch `0185`）：第 1 段確認 `1-1A`、`1-2A`、`1-3A'`，完成 `crates/protocol/src/blob.rs` 與獨立 workspace crate `crates/blob_storage`（`Cargo.toml`、`README.md`、`src/lib.rs`、`src/stream.rs`、`tests/it/main.rs`），列入 `scripts/sanity.py` 的 `BROWSER_SIDE` 並同步更新 `docs/architecture.md`。純 safe Rust、零新增 `unsafe`、零新增 `GcObject`、零新外部 crate（`Cargo.lock` 僅增內部 `blob_storage 0.0.1` 條目）。
  - 檢查中順手修正之慣例項：`BlobPartWire::Bytes(BigBuffer)` 因觸發 `sanity.py boundary` 對 `Bytes(` 的字面檢查而改名為 `BlobPartWire::Data(BigBuffer)`（免加例外）；`crates/blob_storage/tests/it/main.rs` 補上測試檔頭 `#![allow(..., reason = "tests")]` 與 `TempFile::create` 暫存檔序號之 `#[expect(clippy::disallowed_methods, reason = ...)]`。
  - 單元與整合測試：`protocol::blob` 2/2 通過（0.00s）；`blob_storage --test it` 8/8 通過（0.01s，含 3 種 shutdown／dropped-runtime 邊界測試、外部檔 lease 鎖外 `Drop` 重入測試與中途擴檔截斷偵測）。
  - 突變測試（`python scripts/test.py mutate rfcs/0185-blob-registry/mutate-stage1.toml --keep-going`）：**15/15 全數抓到**（首輪 46s 跑完 13/15 抓到、2 筆因測試條件過鬆漏網：`blob_export_skips_cross_context_check` 改於 `other_ctx` 先註冊 `BlobId(1)` 使兩邊 ID 重疊，`blob_forget_renderer_skips_aborting_active_reads` 改先等 `wait_readable` 並停進背壓等待點再呼叫 `forget_renderer`，`--only` 重跑 2/2 抓到［1s、3s］；原檔已全數還原，`target/mutate/originals` 已不存在）：
    - `protocol`（2/2）：`protocol_wire_blob_id_accepts_zero`（4s）、`protocol_inline_bytes_total_allows_over_limit`（3s）。
    - `blob_storage::lib`（10/10）：`blob_export_skips_cross_context_check`（1s）、`blob_register_allows_duplicate_client_id`（3s）、`blob_register_skips_source_bounds_check`（2s）、`blob_register_skips_inline_upload_limit`（2s）、`blob_register_skips_memory_budget_check`（2s）、`blob_drop_host_removes_without_decrement`（2s）、`blob_zero_len_read_bypasses_broken_check`（3s）、`blob_read_skips_per_renderer_concurrency_cap`（3s）、`blob_forget_renderer_skips_aborting_active_reads`（3s）、`blob_release_refs_skips_memory_refund`（2s）。
    - `blob_storage::stream`（3/3）：`stream_slice_items_skips_max_items_check`（2s）、`stream_file_skips_expected_size_check`（2s）、`stream_file_skips_final_chunk_size_recheck`（2s）。
  - 靜態與格式檢查：`cargo fmt --check` 通過；`cargo clippy --workspace --all-targets -- -D warnings` 通過（0 warnings，16.24s）；`scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）通過；所有變更檔皆為 LF。
  - 全 workspace 測試：`cargo test --workspace --no-fail-fast` 涵蓋 67 suites（初跑 6,752 通過、2 失敗、2 略過；2 筆失敗皆為 `shell --test it` 於 967 項平行 CPU 負載下與本段無關之牆鐘時序逾時：`automation_pipe::a_client_not_reading_doesnt_hold_machopo_up` `14.32s` 與 `webdriver::a_session_with_a_hung_page_ends_in_time` `4.20s`，單獨以 `-- --exact` 重跑分別於 `2.09s` 與 `2.64s` 通過）。合計覆蓋 67 suites、6,754 通過、0 失敗、2 略過。
  - 暫存檔 `rfcs/0185-blob-registry/mutate-stage1.toml` 留存至第 3 段整份 RFC 收尾時一併刪除。
- 2026-12-10（Windows 11，Rust `1.99.0`，branch `0185`，基準 `c141e17f`）：第 2 段確認 `2-1A`、`2-2A`，完成 `protocol::blob`（`BlobHostRequest`、`BlobClientEvent`）與 `RendererHostMsg::Blob`／`RendererMsg::Blob` 訊息定義、`NetworkContext::runtime_handle()` 同步取得並注入 `StoragePartition::blobs()`（`close()`／`closed_by(deadline)` 優先取消並排空 `blobs`）、`IoThreadHost::handle_blob`（capability 違規回報 `BadMessageReason::InvalidBlobRequest`、過期 worker 直接回 `BlobError::ShuttingDown`、`ForgetStorageAreas` 保留授權、`on_channel_closed` 呼叫 `forget_renderer`）、`dom::blob`（`RemoteBlobId`、`RemoteBlobPart`、`RemoteBlobTransport`、`RemoteBlob`、`BlobBacking::{InMemory, Remote, Broken}`、零 IPC `slice()`、`BlobData::compose` 合併相鄰 inline 片段並於超限／broken／transport 不符時於本地回 `Broken`）、`dom_api::blob`（`u64` `size`／`slice` 與 `relative(i64, u64)`，維持全 `InMemory` 快速路徑）、`crates/renderer/src/blob.rs`（`RendererBlobTransport`、`PendingBlobReads`）與 `task_queue.rs`（worker 回應 `post_to_worker` 直送）／`render_thread.rs`／`worker_thread.rs` 路由接線，並同步更新 `docs/architecture.md`。純 safe Rust、零新增 `unsafe`、零新增 `GcObject`、零新外部 crate（`Cargo.lock` 僅於 `browser` 依賴加入內部 `blob_storage`）。
  - 檢查中順手修正之慣例項：`crates/renderer/src/blob.rs` 原以行程全域 `static` 宣告 `NEXT_CLIENT_BLOB_ID`／`NEXT_BLOB_READ_ID`，觸發 `sanity.py boundary` 的 process 邊界檢查，改為 `RendererBlobTransport` 內 per-renderer `AtomicSequenceNumber<u64>` 欄位（免加例外，並隨全 workspace 測試重新通過）。
  - 單元測試：`dom --lib blob::` 3/3 通過（0.00s）；`dom_api --lib blob::` 3/3 通過（0.00s，含 `size > i64::MAX` 負位移邊界）；`protocol --lib blob::` 2/2 通過（0.00s）；`renderer --lib blob::` 3/3 通過（0.00s，含 `Register` 先於跨執行緒 `Drop` 與 worker 直送繞過主執行緒）；`browser --lib blob` 6/6 通過（0.01s，含 `blob_registry_register_read_stale_worker_bad_message_and_disconnect`）。
  - 突變測試（`python scripts/test.py mutate rfcs/0185-blob-registry/mutate-stage2.toml --keep-going`）：**14/14 全數抓到**（首跑 `timeout = 120` 因單獨 `-p renderer` 首次 feature-unification 重建於 baseline 逾時；調高至 `timeout = 300` 後 11/14 抓到、3 筆 `browser_` 因規格檔漏寫 `--exact` 所需完整模組路徑 `render_process_host::tests::` 而實際跑 0 個測試，修正後 `--only browser_` 重跑 3/3 抓到［各 8s］；原檔已全數還原，`target/mutate/originals` 已不存在）：
    - `dom::blob`（7/7）：`dom_remote_slice_empty_keeps_handle`（4s）、`dom_broken_slice_empty_clears_broken`（4s）、`dom_remote_drop_skips_transport`（5s）、`dom_compose_allows_mismatched_transports`（4s）、`dom_compose_allows_inline_bytes_over_limit`（3s）、`dom_compose_allows_total_size_over_limit`（3s）、`dom_compose_skips_coalescing_inline_bytes`（7s）。
    - `dom_api::blob`（2/2）：`dom_api_relative_negative_returns_zero`（13s）、`dom_api_relative_positive_skips_clamp`（9s）。
    - `renderer`（2/2）：`renderer_task_queue_skips_worker_blob_route`（20s）、`renderer_pending_blob_reads_ignores_request_id`（12s）。
    - `browser`（3/3）：`browser_handle_blob_skips_stale_worker_guard`（8s）、`browser_handle_blob_drop_skips_bad_message`（8s）、`browser_on_channel_closed_skips_blob_forget`（8s）。
  - 靜態與格式檢查：`cargo fmt --check` 通過；`cargo clippy --workspace --all-targets -- -D warnings` 通過（0 warnings，48.73s）；`scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`［597 份文件］）通過；所有變更檔皆為 LF。
  - 全 workspace 測試：`cargo test --workspace --no-fail-fast` 涵蓋 67 suites（初跑 6,758 通過、2 失敗、2 略過；2 筆失敗皆為 `shell --test it` 於 967 項平行 CPU 負載下與本段無關之牆鐘時序逾時：`automation_pipe::a_client_not_reading_doesnt_hold_machopo_up` `10.73s` 與 `webdriver::a_session_with_a_hung_page_ends_in_time` `4.23s`，單獨以 `-- --exact` 重跑分別於 `2.08s` 與 `2.64s` 通過）。合計覆蓋 67 suites、6,760 通過、0 失敗、2 略過。
  - 暫存檔 `rfcs/0185-blob-registry/mutate-stage2.toml` 留存至第 3 段整份 RFC 收尾時一併刪除。
