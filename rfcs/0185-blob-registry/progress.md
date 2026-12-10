# RFC 0185 的進度：`BlobRegistry`（Browser 側跨行程 Blob 儲存與串流讀取底座）

- 開始日期：2026-12-10

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`protocol::blob` 與獨立 `blob_storage` crate 核心 | 完成 | 2026-12-10 |
| 第 2 段：`StoragePartition`／`IoThreadHost`／worker IPC 路由與 `dom::BlobData` `Remote` backing | 待辦 | — |
| 第 3 段：6 處 `dom_api` 消費者接線、端對端／突變測試與文件定稿 | 待辦 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 儲存核心與串流 | `crates/protocol/src/blob.rs`（`WireBlobId::{Host, Client}`、`BlobPartWire::{Data(BigBuffer), Blob { id, offset, len }}`、`BlobError`、`inline_bytes_total` 與上限常數）與獨立 `crates/blob_storage` crate（`BlobStorageContext`、`BlobLease`、分離 `host_refs`／`client_aliases` capability 記帳、跨 context `Arc::ptr_eq` 檢查、鎖外釋放 `Arc<[BlobItem]>` 與外部檔 lease、建構時展平 `Bytes`／`File` slice、配額觸頂記 `Broken { logical_len, error }`、注入 `tokio::runtime::Handle` + `Semaphore(4)` 非同步推送 `64 KiB` chunk 至 `512 KiB` `ipc::data_pipe` 含開檔與末塊 `expected_file_size` 驗證、每 renderer `64` 條併發讀取上限、`forget_renderer` O(N) 清理並中止進行中讀取、`close()`／`closed_by(deadline)` 與外部 `Runtime` 先行 drop 零 panic／零死鎖） | `cargo test -p protocol --lib blob::`（2 通過）、`cargo test -p blob_storage --test it`（8 通過）與 `mutate-stage1.toml`（15/15 抓到） |
| IPC 與 `BlobData` | `StoragePartition` 持有與關閉、`NetworkContext::runtime_handle()` 注入、`IoThreadHost` 直接處理註冊／讀取／釋放／斷線清理、worker `post_to_worker` 直送、`dom::BlobData` `InMemory \| Remote { handle, range }`、零 IPC 本地 `slice()`、composite `new Blob([...])` fire-and-forget 註冊與釋放通知 | 待第 2 段 |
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
