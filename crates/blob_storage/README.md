# `blob_storage`

Browser 側的不可變 Blob 註冊表、per-renderer capability 引用計數與範圍串流讀取器（對應 Chromium 的 `storage/browser/blob/`）。

## 設計與不變量

- **純 safe Rust 與無 panic**：crate 根目錄開啟 `unwrap_used`、`expect_used`、`indexing_slicing`、`panic`、`unreachable` clippy lints，禁止 `unsafe`，列入 `BROWSER_SIDE`。
- **分離的 capability 命名空間**：內部條目使用單調遞增 `BlobId`（`0` 為保留無效值）；跨 IPC 邊界使用 `protocol::blob::WireBlobId::{Host(u64), Client(u64)}`。每個 `RendererId` 對應一份 `RendererTable`，將 `host_refs: HashMap<BlobId, u64>`（由 `export_to_renderer` 匯出）與 `client_aliases: HashMap<u64, BlobId>`（由 `register_from_renderer` 綁定，每筆持有 1 份引用）分開記帳，防止同一 `BlobId` 同時以 `Client` 與 `Host` 出現於同一 renderer 時互相誤扣；不綁死 `StorageKey` 以支援跨 origin capability 傳遞。
- **RAII `BlobLease` 與鎖外釋放**：Browser 內部持有者統一使用 `BlobLease`；`BlobEntry.total_refs` 統計所有 `BlobLease`、`host_refs` 計數與 `client_aliases` 條目總和。每當條目回收（包含 `BlobLease::drop`、`drop_renderer_blob` 與 `forget_renderer`），其 `Arc<[BlobItem]>` 一律在釋放 `MutexGuard` 之後才 `Drop`，避免外部檔 lease 析構造成鎖重入或死鎖。`export_to_renderer` 與 `read_range` 均驗證 `Arc::ptr_eq` 防止跨 `StoragePartition` 混用 lease。
- **建構時展平與配額保護**：`BlobEntry` 存不可變扁平清單 `Arc<[BlobItem]>`（支援 `Bytes(bytes::Bytes)`、純 Browser 內部的 `File { path, offset, len, expected_file_size, lease }`，以及實作 `BlobChunkReader` trait 的隨機存取 `Reader { reader, offset, len, lease }`［經 `register_reader` 註冊，不計入記憶體預算，例如 IndexedDB 的 `sqlite3_blob_read`］）；`register_from_renderer` 立即裁剪並展平來源切片，並驗證 inline 上傳總長不超過 `MAX_INLINE_BLOB_UPLOAD_BYTES`（預設 `64 MiB`）。外部資源釋放守衛（`BlobExternalLease`）須透過獨立 `lease` 參數傳入，避免與 `reader` 綁定導致未開始輪詢即中止的任務延遲釋放。若觸發 `max_blob_items`（`4_096`）、`MAX_BLOB_BYTE_LENGTH`（`2^53 - 1`）、分區記憶體型 `Bytes` 配額（預設 `1 GiB`，對每個條目的 `Bytes` 切片長度保守累計；子切片保留底層 `Bytes` `Arc` 直到全數釋放）、建立的 renderer 的份額（`register_from_renderer` 與 `register_bytes_for` 帶著的 `base::budget::Budget`，`browser` 給每個 renderer 256 MiB；`Charge` 放在條目裡，條目沒有人拿著、釋放時還）、引用已損毀來源或已進入 `close()`，則建立佔 0 backing bytes 的 `Broken { logical_len, error }` 條目（仍保留 `logical_len` 供後續邊界檢查）。
- **先扣、之後填入**（`reserve_bytes_for` → `BytesReservation`，Chromium 的 `BlobMemoryController::ReserveMemoryQuota`）：還在 renderer 那邊、要由 Browser 拉的位元組（`blob:` 網址的 blob），照長度先扣 renderer 的份額和分區的配額，扣不到時回 `OutOfMemory`、不拉；`fill_from(consumer)` 把 pipe 讀進一次配置好的一塊（`try_reserve_exact`），讀到的剛好是預留的長度時變成 `BlobLease`，扣的跟著條目；少了、多了是 `NotReadable`。沒填就放掉（拉失敗、future 被丟掉）時兩邊都還。
- **嚴格位元組數串流**：`read_range`／`read_range_for_renderer`（後者另受每 renderer `64` 條併發讀取上限保護）於 `closed`、`Broken` 或越界時直接回錯；合法且 `len == 0` 時回傳已關閉空 `ipc::data_pipe`（`expected_len = 0`），不觸碰磁碟也不 spawn task。`len > 0` 時透過注入的 `tokio::runtime::Handle` 非同步推送 `64 KiB` chunk 至 `512 KiB` `ipc::data_pipe`；讀檔以 `Semaphore(4)` 限制併發 `spawn_blocking`，每塊讀完即釋放 permit（避免慢速 consumer 佔住讀檔名額），並在開檔與最後一塊返回前核對 `expected_file_size`。遇開檔失敗、大小不符、I/O 錯誤或提前 EOF 時立刻停寫並 drop `Producer`，呼叫端以 `received == expected_len` 嚴格判別完整成功與截斷失敗。
- **共用 runtime 優雅關閉**：本 crate 僅持有注入的 `tokio::runtime::Handle`，不擁有 `Runtime` 且永不呼叫 `block_on`（另提供 `spawn_abortable -> TaskAbort` 供 `browser` 端同 partition 元件在共用 runtime 上執行可取消背景任務而無需直接依賴 `tokio`）；`runtime.spawn` 一律在釋放 `MutexGuard` 後執行，避免對已關閉 runtime 同步 drop future 造成鎖重入死鎖。`Arc<ActiveTaskGuard>` 同時持於外層 async future 與內層 `spawn_blocking` closure，`close()` 設定 `closed = true`、置位 `cancelled` 並中止所有待登記／進行中任務，`forget_renderer` 亦同步中止該 renderer 的讀取，`closed_by(deadline)` 於 `Condvar` 等待活躍任務歸零。

## 模組

| 模組 | 職責 |
| --- | --- |
| `lib` | `BlobStorageContext`、`BlobLease`、capability 記帳、註冊展平、配額與關閉控制 |
| `stream` | `BlobItem` 切片展平與 `ipc::data_pipe` 非同步背壓／`spawn_blocking` 讀檔任務 |
