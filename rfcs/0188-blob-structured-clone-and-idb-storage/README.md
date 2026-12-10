# RFC 0188：`Blob`/`File` structured clone 與 IndexedDB schema v2 Blob 儲存／GC

- 開始日期：2026-12-10
- 狀態：✅ 已完成（2026-12-10）
- 細節：無
- 進度：`progress.md`

## 摘要

建構於 [RFC 0185](../0185-blob-registry/README.md)（`BlobRegistry`／`BlobStorageContext`）與 [RFC 0182](../0182-indexeddb/README.md)（IndexedDB 核心）之上，補齊 `Blob`／`File` 跨全部既有序列化入口的 structured clone（`structuredClone()`、同／跨行程 `window.postMessage`、`MessagePort`、`DedicatedWorker`、`SharedWorker`、`PerformanceMark`/`PerformanceMeasure.detail` 與 `history.pushState`/`replaceState`），以及 IndexedDB schema v2 的 SQLite `blobs` 表持久化儲存、分段 `sqlite3_blob_read` 串流讀取、active lease 延遲 GC 與 key path 屬性（`Blob.size`、`Blob.type`、`File.name`、`File.lastModified`）。本 RFC 僅對 JS 暴露（`dom_wasm` WIT 零擴張）、全程純 safe Rust 零新增 `unsafe`、零新增外部 crate（僅於根 [Cargo.toml](../../Cargo.toml) 為既有 bundled `rusqlite` 加開 `"blob"` feature），不動 `crates/sql` 的 `EXCLUSIVE` + `TRUNCATE` 單連線設定（並保留未來零遷移升級為短交易 WAL reader 池的邊界）；與排程中的 [RFC 0186](../0186-web-fonts/README.md)（`@font-face` Web Fonts）無核心檔案重疊。

## 動機

1. **現況缺口**：[RFC 0185](../0185-blob-registry/README.md) 已完成 Browser 側 `BlobStorageContext`、`WireBlobId::{Host, Client}`、`ipc::data_pipe` 非同步串流與全部 6 處 `dom_api` 消費者接線，但網頁目前仍無法建立跨行程或持久化的 `Remote` `Blob`：[serialize.rs](../../crates/dom_js/src/serialize.rs) 的 `ForMessage::write_host_object` 尚未處理 `dom::Blob`，導致 `structuredClone()`、`postMessage()`、`MessagePort`、`Worker`/`SharedWorker`、`history.pushState`/`replaceState`、`Performance.mark`/`measure` `detail` 與 IndexedDB 寫入 `Blob`／`File` 一律擲出 `DataCloneError`。
2. **解鎖既有 WPT 與 IndexedDB 持久化**：`tests/wpt/metadata/` 中已有 `Channel_postMessage_Blob.any.js.ini`、`structured-clone.any.js.ini`、`messagechannel.any.js.ini`、`window-postmessage.window.js.ini`、`workers/semantics/structured-clone/{dedicated,shared}.html.ini`、`IndexedDB/clone-before-keypath-eval.any.js.ini` 與 `IndexedDB/idbtransaction_abort.any.js.ini` 因缺 `Blob`/`File` clone 而標記失敗，且 `IndexedDB/` 的 `blob`／`file` 上游測試尚未納管。
3. **單庫 ACID 儲存與未來可擴充性**：比照 Chromium 新版 SQLite IndexedDB backend，將非空 `Blob` 直接存入每庫獨立 SQLite 的 `blobs` 表並透過 `blob_storage` 新增的 `BlobItem::Reader` 分段 `sqlite3_blob_read`，消除「SQLite + sidecar 檔案目錄」雙儲存層的狀態分裂與 Windows 小檔開關稅，同時讓磁碟與 `:memory:` 共用同一套實作，且不鎖死未來升級為短交易多連線 WAL reader 池的路徑。

**目標**（確認決定 `0-1A`、`0-2A`、`0-3C1`、`0-4A`、`0-5A`）：

- **全既有入口一致支援（`0-1A`）**：涵蓋 `structuredClone()`、同／跨行程 `window.postMessage`、`MessagePort`、`DedicatedWorker`、`SharedWorker`、`PerformanceMark`/`PerformanceMeasure.detail`、`history.pushState`/`replaceState`（`history.state`），以及 IndexedDB `put`/`add`/`cursor.update`/`get`/`getAll`/`cursor`/`versionchange` index backfill 與 W3C IndexedDB 3.0 §4.7 key path 屬性（`Blob.size`、`Blob.type`、`File.name`、`File.lastModified`）。
- **統一側表與三態跨行程 wire（`0-2A`）**：`serialize.rs` 新增單一 host tag `BLOB_INDEX_TAG = b'b' as u32` + `index: u32`，metadata（`size: u64`、`content_type: String`、`file: Option<FileInfo>`）統一置於 out-of-band 側表作為唯一真相來源；同行程直接搬移 `Vec<dom::BlobData>`（`Arc::clone`、零位元組複製、零 IPC）；跨行程重用 `BlobDataWire::{Data(BigBuffer), Blob { id, offset, len }, Broken}` 包進 `protocol::blob::SerializedBlob`（單訊上限 `MAX_BLOB_ITEMS = 4_096`、`MAX_INLINE_BLOB_UPLOAD_BYTES = 64 MiB`），訊息／`history.state` 於 Browser IO thread 對 `<= 64 KiB` 保留 `Inline(Bytes)` 免開 pipe、`> 64 KiB` 升格進 `BlobStorageContext` 受 `256 MiB` 分區記憶體預算控管，IndexedDB 寫入收到 `Data` 直接轉交 `"indexed-db"` 執行緒。
- **單連線 SQLite `blobs` 表與 `BlobItem::Reader`（`0-3C1`）**：為既有 bundled `rusqlite` 加開 `"blob"` feature（零新外部 crate），於 `blob_storage` 新增 `BlobItem::Reader { reader: Arc<dyn BlobChunkReader>, offset, len, lease }`（沿用 `Semaphore(4)`、`64 KiB` chunk、`512 KiB` `ipc::data_pipe` 背壓與 `ActiveTaskGuard` 關閉順序）；`indexed_db` 升 `DB_SCHEMA_VERSION = 2`（`db_meta.next_blob_number`、`blobs` 表、`record_blobs` 表與索引，`Catalog::rebuild_from_dir` 放寬為 `1..=DB_SCHEMA_VERSION`），磁碟與 `:memory:` 共用同一路徑，不動 `crates/sql` 的 `EXCLUSIVE` + `TRUNCATE`。
- **防自我死鎖寫入排程與 active lease GC（`0-4A`）**：`IndexedDbHost` 增設 per-transaction FIFO pre-fetch 閘門（沿用 `MAX_IPC_PAYLOAD_BYTES = 64 MiB`，純 inline 且前方無 staging op 直接通過零額外 hop；含 `Remote` `BlobLease` 者經 `BlobStorageContext::spawn_abortable` 於共用 Tokio runtime 非同步讀齊再依原交易序寫入）；以 `DbInstanceId` 與 `active` 引用計數保護讀取中或仍被 JS 握持的 `blobs` 列，搭配 `tx == None` 時執行 `DELETE ... WHERE NOT EXISTS`、交易 `rollback_write` 前將仍被 script 持有的未提交列快照至記憶體 `detached`（跨實例總上限 `256 MiB`）、開庫孤兒列清掃、`deleteDatabase` 退休改名 `db-<sha256>.deleted-<gen>.sqlite`（啟動清掃殘留檔）、閒置驅逐惰性重開，以及共用 `LiveRendererGate::export_blobs_and_send`（鎖序 `live_renderers → blobs.state`）閉合 `on_channel_closed` vs `export_to_renderer` 斷線競態；SQLite 維持預設 `auto_vacuum = NONE`。

**不在範圍內**（留待後續 RFC）：

- `FileList` 介面與 `<input type=file>` 本機檔案選取器。
- `ImageData` structured clone。
- `BroadcastChannel`（目前尚未實作）。
- 大於 `64 MiB` 的純本地 `InMemory` 串流上傳通道（對應 Chromium `BytesProvider`）、大於 `64 MiB` 的 IndexedDB 串流 `zeroblob` 寫入、突破 SQLite 單列 `SQLITE_MAX_LENGTH`（預設 `10^9` bytes，硬上限約 `2 GiB - 1`）的分塊 `blob_chunks` 表，以及 per-origin Storage Quota（`QuotaManager`）。
- 多連線 SQLite `WAL` reader 池與 `PRAGMA auto_vacuum = INCREMENTAL`。
- `dom_wasm` WIT 介面擴充（僅 JS）。

**相關現況文件**：

- 完成後更新 [docs/architecture.md](../../docs/architecture.md)（`protocol`、`blob_storage`、`indexed_db`、`browser`、`renderer` 跨行程序列化與 `blobs` 表摘要）、[docs/limitations.md](../../docs/limitations.md)（解除 `Blob`/`File` structured clone 與 IndexedDB 儲存限制，補記 `64 MiB` 寫入上限與 SQLite 單列上限）、[crates/blob_storage/README.md](../../crates/blob_storage/README.md) 與 [crates/indexed_db/README.md](../../crates/indexed_db/README.md)；若有僅靠審查守住的邊界同步記入 [docs/test-gaps.md](../../docs/test-gaps.md)。

## 設計概要

- **同行程路徑**：`dom::StoredSerializedValue { pub bytes: Vec<u8>, pub blobs: Vec<dom::BlobData> }` 統一承載 `PerformanceEntry.detail`、`dom::History` 與 IndexedDB 準備／結果資料；`dom::SerializedMessage` 的 `Transferred` 側表亦增加 `blobs: Vec<dom::BlobData>`。V8 `ValueSerializer` 內建的 `id_map_` 自動去重同一物件圖內的重複參照，使 `structuredClone([b, b])` 滿足 `r[0] === r[1] && r[0] !== b`；`FromMessage::read_host_object` 以 `blobs[index].clone()` 讀出並交由既有的 `dom_api::interface_of` 依 `file().is_some()` 還原為 `File` 或 `Blob`。放入 transfer list 的 `Blob`／`File` 維持丟出 `DataCloneError`。
- **跨行程路徑（`0-2A`）**：於 `protocol::blob` 將既有 `BlobUrlData` 共用／更名為 `BlobDataWire::{Data(BigBuffer), Blob { id: WireBlobId, offset: u64, len: u64 }, Broken}`，定義 `WireFileInfo { name: String, last_modified: i64 }` 與 `SerializedBlob { size: u64, content_type: String, file: Option<WireFileInfo>, data: BlobDataWire }`（`size == 0` 直接以空 `Data` 表示，不釘住 lease）。送端送出 `Remote` blob 時保留 `Vec<RemoteBlob>` 直到 `BrowserSender::send` 完成入隊，確保 FIFO 序嚴格早於 `BlobHostRequest::Drop`；收端收到 `WireBlobId::Host` 時立刻以該 renderer 共用的 `Arc<RendererBlobTransport>` 包成 `RemoteBlob`（包含訊息被丟棄、port 已關閉、cursor 覆寫、request 未讀 `.result` 即 GC 等路徑）。
- **Browser 側訊息與歷史保存（`0-2A`）**：Browser 內部使用 `ResolvedBlob::{Inline(Bytes), Lease { lease: BlobLease, offset: u64, len: u64 }, Broken}`。`IoThreadHost` 於 IO 執行緒（與 `RendererHostMsg::Blob` 同 FIFO 序）驗證並解析 `RouteMessageEvent`、`DidCommitSameDocumentNavigation` 與 `MessagePort` 訊息：`Blob` 立即呼叫 `acquire_from_renderer`（違規回報 `BadMessageReason::InvalidBlobRequest`）；`Data` 先核對 `data.len() == size` 與單訊總量 `<= 64 MiB`（筆數 `<= 4_096`），`<= 64 KiB` 保留 `Inline(Bytes)`、`> 64 KiB` 立即呼叫 `blobs.register_bytes` 納入 `256 MiB` 分區記憶體預算（超限轉 0-byte `Broken`）。`PortRouter` 佇列（與 `PortReleaseDone` 退回的 `pending`）及 `FrameNavigationEntry` 改持 `Vec<ResolvedBlob>`，直到送往目標 renderer 時才對 `Lease` 呼叫 `export_to_renderer`。
- **IndexedDB schema v2 與串流讀取（`0-3C1`、`0-4A`）**：每庫 SQLite 新增 `db_meta.next_blob_number`、`blobs (blob_number INTEGER PRIMARY KEY, data BLOB)` 與 `record_blobs` 表；讀取時以 `(DbInstanceId, blob_number, expected_size)` 建立實作 `BlobChunkReader` 的 handle（`Clone`／`Drop` 維護 `active_blobs` 計數）註冊至 `BlobStorageContext`，經 `BlobItem::Reader` 每次 64 KiB 向 `"indexed-db"` 執行緒呼叫唯讀 `Connection::blob_open` 與 `read_at`。寫入時 `Data(BigBuffer)` 直通 `"indexed-db"` 執行緒，含 `Remote` `BlobLease` 的寫入先經 `IndexedDbHost` 的 per-transaction FIFO pre-fetch 閘門在共用 Tokio runtime 非同步讀齊（上限 `64 MiB`），徹底避開同執行緒自複製（`store.put(await store.get(1), 2)`）自我死鎖。

## 詳細設計

### 1. 第 1 段：同行程 structured clone、`PerformanceEntry.detail` 與本機 `history.state`

- 於 [crates/dom/src/message.rs](../../crates/dom/src/message.rs) 新增 `StoredSerializedValue { pub bytes: Vec<u8>, pub blobs: Vec<BlobData> }`（純記憶體無 `Blob` 時 `blobs` 為空 `Vec`，零額外配置）。
- 於 [crates/dom_js/src/serialize.rs](../../crates/dom_js/src/serialize.rs) 新增 `BLOB_INDEX_TAG = b'b' as u32`；擴充 `ForMessage`、`FromMessage` 與 `Transferred` 攜帶 `blobs: Vec<dom::BlobData>`（支援 `serialize_message` 與改回傳 `StoredSerializedValue` 的 `serialize_for_storage`），讀取時做邊界檢查並以 `blobs[index].clone()` 建立 wrapper，越界則 cleanly 失敗回傳 `None`。
- 接通全部同行程呼叫端：`structuredClone`／`worker_structured_clone`、同行程 `window.postMessage`、未橋接 `MessagePort`、`DedicatedWorker`、`dom::Performance`（`PerformanceMarkOptions.detail`／`PerformanceMeasureOptions.detail` 與 `entry_detail`）以及 `dom::History` 本機 `serialized`（第 1 段跨行程送出前對含 `Blob` 訊息與導覽暫保留明確降級或 `DataCloneError`，隨第 2 段完整打通）。
- IndexedDB 在本段暫將 `prepare_put_input`／`prepare_cursor_update_input` 收到非空 `blobs` 時維持拋 `DataCloneError`，直到第 4 段接上持久化儲存。

（第 1 段實作開始前若有細部邊界選項，屆時單獨確認。）

### 2. 第 2 段：跨行程 `postMessage`／`MessagePort`／`SharedWorker` 與 `history.state`（決定 `2-1A`）

- **協定擴充**：[crates/protocol/src/blob.rs](../../crates/protocol/src/blob.rs) 統一 `BlobDataWire::{Data(BigBuffer), Blob { id: WireBlobId, offset: u64, len: u64 }, Broken}`、`WireFileInfo`、`SerializedBlob` 與 `serialized_blobs_inline_bytes_total` 驗證輔助函式；[crates/protocol/src/renderer.rs](../../crates/protocol/src/renderer.rs) 與 [crates/dom_api/src/engine.rs](../../crates/dom_api/src/engine.rs) 的 `TransferableMessage`、`DidCommitSameDocumentNavigation`、`HistoryEntryParams` 均增掛 `blobs: Vec<SerializedBlob>`。
- **Renderer 端生命週期保活**：[crates/renderer/src/port_bridge.rs](../../crates/renderer/src/port_bridge.rs) 與 [crates/renderer/src/render_thread/documents.rs](../../crates/renderer/src/render_thread/documents.rs) 在組裝跨行程訊息時把涉及的 `RemoteBlob` handle 放進送出 guard，直到 `BrowserSender::send` 返回後才 drop；`from_protocol` 注入該 renderer 共用的 `Arc<RendererBlobTransport>` 以即時領養 `WireBlobId::Host`；`port_bridge::on_port_message`（含目標 port 已關閉丟棄分支）確保未派送來訊的 host grant 立即釋放。
- **Browser 端 IO thread 解析與保存**：
  - 於 `browser` 新增 `ResolvedBlob::{Inline(Bytes), Lease { lease: BlobLease, offset: u64, len: u64 }, Broken}` 與常數 `MAX_INLINE_RESOLVED_BLOB_BYTES: usize = 64 * 1024`。
  - `IoThreadHost` 於 IO thread 依 FIFO 序解析 `RouteMessageEvent`（參照 `ResolvedPostBodies` 模式暫存 token 轉交 UI thread `WebContents::route_message_event`，於 `RendererGone` 與 `StoragePartition::close()` 清理孤兒項目）、`DidCommitSameDocumentNavigation`（同 token 交接至 `NavigationController` 的 `FrameNavigationEntry`；`self.sweep()` 與關分頁釋放，輸出 `HistoryEntryParams` 時轉為目標 renderer 的 `SerializedBlob`）與 `MessagePort`（[crates/browser/src/port_router.rs](../../crates/browser/src/port_router.rs) 佇列改存 `ResolvedBlob`，`Inline` 續計入 `PORT_QUEUE_LIMIT`／`SENDER_QUEUE_LIMIT`；`PortReleaseDone` 退回 `pending` 時於 IO thread 重新 resolve；`StoragePartition::close()` 一併清空 `ports` 佇列釋放 `BlobLease`）。
  - `SharedWorker` 的 `port.postMessage` 自動沿用跨行程 `MessagePort` 管線。
  - 若 renderer 跨行程送出 `blobs.len() > MAX_BLOB_ITEMS` 或 inline 總 bytes 超過 `MAX_INLINE_BLOB_UPLOAD_BYTES`：`postMessage`／`MessagePort` 沿用 `port_bridge::to_protocol` 既有慣例降級為 `messageerror`；`Data` 長度與 `size` 不符、非零 `offset + len > size` 或非法／無權限 `WireBlobId` 於 Browser 側判 `BadMessageReason::InvalidBlobRequest`；單筆 `> 64 KiB` 升格進 `blobs.register_bytes` 若觸發 `256 MiB` 分區預算，降為 0-byte `Broken`（讀取回 `NotReadableError` 而不殺合法 renderer）。

### 3. 第 3 段：`blob_storage` `BlobChunkReader` 與 `indexed_db` schema v2 核心（決定 `3-1A`）

- **依賴調整**：根 [Cargo.toml](../../Cargo.toml) 將 `rusqlite` 由 `features = ["bundled"]` 改為 `features = ["bundled", "blob"]`（零新增外部 crate）。
- **`blob_storage` 擴充**：[crates/blob_storage/src/lib.rs](../../crates/blob_storage/src/lib.rs) 與 [crates/blob_storage/src/stream.rs](../../crates/blob_storage/src/stream.rs) 新增：
  - `pub trait BlobChunkReader: Send + Sync { fn read_at(&self, offset: u64, dst: &mut [u8]) -> Result<usize, BlobError>; }`
  - `BlobItem::Reader { reader: Arc<dyn BlobChunkReader>, offset: u64, len: u64, lease: Option<BlobExternalLease> }` 與 `BlobStorageContext::register_reader(...)`（不計入 `partition_memory_budget_bytes`；`slice_items` 支援位移裁剪與 composite 展平；`start_read` 同 `File` 變體於鎖外清除 `sliced` 內重複 clone 之 `lease` 並改由 `guard.lease` 統一保活）。
  - `pump_items_inner` 沿用 `file_semaphore`（`Semaphore(4)`）、`64 KiB` chunk、`spawn_blocking` 回傳 `(out, bg_guard)` 與 `cancelled` 檢查，任何 `Err` 或 `read_at == 0`（提前 EOF）即提前 drop `producer`。
- **`indexed_db` schema v2 與 active lease GC**：
  - [crates/indexed_db/src/store.rs](../../crates/indexed_db/src/store.rs) 將 `DB_SCHEMA_VERSION` 升至 `2`，新增遷移腳本：
    - `ALTER TABLE db_meta ADD COLUMN next_blob_number INTEGER NOT NULL DEFAULT 1;`
    - `CREATE TABLE blobs (blob_number INTEGER PRIMARY KEY, data BLOB NOT NULL);`
    - `CREATE TABLE record_blobs (record_row_id INTEGER NOT NULL, store_id INTEGER NOT NULL, slot_index INTEGER NOT NULL, blob_number INTEGER, size INTEGER NOT NULL, content_type TEXT NOT NULL, is_file INTEGER NOT NULL, file_name TEXT, last_modified INTEGER, PRIMARY KEY (record_row_id, slot_index)) WITHOUT ROWID;`
    - `CREATE INDEX record_blobs_by_store ON record_blobs (store_id, record_row_id);`
    - `CREATE INDEX record_blobs_by_blob ON record_blobs (blob_number) WHERE blob_number IS NOT NULL;`
  - [crates/indexed_db/src/catalog.rs](../../crates/indexed_db/src/catalog.rs) 與 `store::read_readonly_header` 放寬為接受 `1..=DB_SCHEMA_VERSION`，避免 v1 資料庫於首次開啟遷移前在 catalog 重建時遺失。
  - `size == 0` 的 `Blob` 寫入 `record_blobs` 時設 `blob_number = NULL`，不插入 `blobs` 表。
  - 每次 `put` 覆寫、`delete`、`clear`、`delete_object_store` 先查出受影響的 `blob_number`：若活躍計數為 `0`，於同一 `SAVEPOINT idb_op` 交易內直接 `DELETE FROM blobs WHERE blob_number = ?1`；若 `> 0`，暫留該列，待最後一個 lease drop 回傳 `ReleaseBlob` 且該庫無進行中交易（`tx == None`）時排空 `pending_gc` 執行 `DELETE FROM blobs WHERE blob_number = ?1 AND NOT EXISTS (SELECT 1 FROM record_blobs WHERE blob_number = ?1)`。此外（第 4 段由 WPT `IndexedDB/blob-valid-after-abort.any.js` 揭露），交易 `rollback_write()` 之前若仍有 `blob_number >= committed_next_blob_number` 的未提交活躍 lease，將其位元組快照至記憶體 `InstanceBlobState.detached`（跨實例總上限 `256 MiB`，無未提交活躍 lease 時零配置），於最終 `release_blob` 即刻移除；若屬 `old_version == 0` 初始升級中止則仍刪檔並轉為 `InstanceLocation::Retired { filename: None, store: None }` 直到 lease 釋放。
  - 每次 `ensure_store_loaded`（首次開庫，該實例 `active_blobs` 為空）執行一次孤兒清掃 `DELETE FROM blobs WHERE NOT EXISTS (SELECT 1 FROM record_blobs WHERE record_blobs.blob_number = blobs.blob_number)`；若遇 `.corrupt`／`handle_runtime_corruption` 則沿用既有隔離／`raze()` 並移除對應 `active_blobs`（既有存活 reader 後續 `read_at` 回 `Err(BlobError::NotReadable)`）。
  - `deleteDatabase()` 若 `active_blobs[instance_id]` 非空：磁碟庫先關閉 `sql::Database` 釋放排他鎖與 Windows file handle，rename 為 `db-<sha256>.deleted-<gen>.sqlite` 移入 `retired_dbs[instance_id]`（`:memory:` 直接移入 `DatabaseStore`），讓同名新 `open()` 立即建立空庫；最後一個 lease 釋放時移除並刪除退休檔（含 `-journal`）；引擎啟動時主動清掃 `<profile>/IndexedDB/` 內殘留的 `*.deleted-*.sqlite*`。
  - 閒置磁碟庫遭 `evict_idle_file_dbs` 驅逐後，若仍有活躍 `Blob`，`ReadBlobChunk` 與 `ReleaseBlob` 依 `(path, expected_size)` 惰性重開（並於 `blob_open(MAIN_DB, "blobs", "data", blob_number, true)` 後驗證 `blob.len() == expected_size`；`rusqlite` 0.43 以 `MAIN_DB` 常數取代 `DatabaseName::Main`）。

### 4. 第 4 段：`IndexedDbHost` 串接、DOM key path／backfill、WPT 與文件收尾（決定 `4-1A`）

- **協定與 host pre-fetch 閘門**：[crates/protocol/src/indexed_db.rs](../../crates/protocol/src/indexed_db.rs) 新增 `IdbWireValue` 並為 `IdbWireRecord`、`IdbWireCursorEntry`、`IdbWireOp::{Put, CursorUpdate}` 與 `IdbWireOpResult::{OptionalValue, Values}` 增掛 `blobs: Vec<SerializedBlob>`（`MAX_BLOB_ITEMS = 4_096`）。[crates/browser/src/indexed_db.rs](../../crates/browser/src/indexed_db.rs) 注入 `BlobStorageContext`（透過其新增之 `spawn_abortable -> TaskAbort`，不讓 `browser` 直接依賴 `tokio`）與 `LiveRendererGate`：
  - `IoThreadHost::handle_indexed_db` 於 IO 執行緒 FIFO 驗證並呼叫 `resolve_write_blobs` 將寫入中的 `SerializedBlob` 轉為 `StagedBlobData::{Inline, Remote, Broken}`（`Broken` 檢查排在 `end > lease.len()` 前與 `resolve_serialized_blobs` 一致）。
  - 純 inline 寫入且該交易無 staging 中 op 時，直接送往 `"indexed-db"` 執行緒（零額外 hop）。
  - 含 `Remote` `BlobLease` 的寫入啟動 per-transaction FIFO pre-fetch 閘門：在共用 Tokio runtime 非同步讀成 `Vec<u8>`（單筆寫入 `value.len() + sum(blob_lens) <= MAX_IPC_PAYLOAD_BYTES = 64 MiB`），同交易後續 `SubmitOp` 與 `CommitTransaction` 暫存於該交易 `VecDeque`（`BeginTransaction` 已先進入排程器維持跨交易建立序，`ReadBlobChunk` 與其他交易完全不阻塞，杜絕自複製同庫 `Blob` 自我死鎖）；遠端超限、`Broken` 或截斷回傳該 op 的 `IdbWireError::Unknown` 不動 SQLite（純 inline 超限回 `IdbWireError::PayloadTooLarge`）；收到 `AbortTransaction`、`ForgetScope`／`forget_client`、`forget_shared_worker`、`forget_renderer` 或 `clear_staging()`（`StoragePartition::close()` 於 `blobs.close()` 前呼叫）時以 monotonic `generation` 丟棄佇列並忽略晚到 pre-fetch 結果。**實作修正**：`CloseConnection` 刻意**不**取消 staging 佇列，因 W3C IndexedDB 3.0 規定 `db.close()` 僅標記 `close_pending = true`，已啟動的交易（例如 `store.put(remoteBlob, k); db.close();`）必須完成 pre-fetch 並正常 commit。
  - `"indexed-db"` 執行緒回呼立即將每個非空 `StoredBlobRef` 包成獨立 RAII `IdbBlobLease`，搭配非擁有 `IdbBlobReader`（以 `Weak<IndexedDbContext>` 避免未呼叫 `close()` 時形成循環洩漏背景執行緒）註冊為 `BlobItem::Reader`，並透過共用 `LiveRendererGate::export_blobs_and_send`（嚴格鎖序 `live_renderers → blobs.state`）匯出與送出 IPC，防止斷線後重建 `renderers[rid]` 洩漏 grant。
- **Renderer／DOM 收尾**：
  - Renderer 收到 `IdbClientEvent` 當下立即將所有 `WireBlobId::Host` 以共用 `Arc<RendererBlobTransport>` 包裝為 `RemoteBlob`（含 `!alive`、cursor 覆寫、request 未讀 `.result` 即被 GC 路徑）。
  - `dom::IdbCursorState` 與 `dom::IdbRequestResultKind` 改存 `StoredSerializedValue`。
  - [crates/dom_js/src/indexed_db.rs](../../crates/dom_js/src/indexed_db.rs) 的 `evaluate_single_key_path` 補上 `Blob.size`、`Blob.type` 與 `File.name`、`File.lastModified`（依 W3C IndexedDB 3.0 §4.7，優先於 own-property 查找並保留既有 expando stripping 語意）；`extract_index_backfill` 還原含外部 blob 的紀錄 metadata 以正確建索引，並在函式返回前 drop 暫時 `RemoteBlob` 不洩漏 host grant。
- **WPT 與文件**：清除因本 RFC 通過的既有 `tests/wpt/metadata/` `.ini` 項目（涵蓋 `webmessaging/Channel_postMessage_Blob.any.js.ini`、`structured-clone.any.js.ini`、`messagechannel.any.js.ini`、`window-postmessage.window.js.ini`、`workers/semantics/structured-clone/{dedicated,shared}.html.ini`、`IndexedDB/clone-before-keypath-eval.any.js.ini` 與 `IndexedDB/idbtransaction_abort.any.js.ini`），並於 `tests/wpt/include.txt` 納管上游 `IndexedDB/` 的 `blob`／`file` 核心測試；同步更新 `docs/architecture.md`、`docs/limitations.md`、`crates/blob_storage/README.md` 與 `crates/indexed_db/README.md`。

### 測試

- **第 1 段**：`dom_js` 單元／整合測試（`Blob`／`File` 含 `name`/`lastModified`/`type` 與 `slice()`、空 0-byte blob、`[b, b]` 身分 `===`、`new Blob` expando 剝除、transfer list 仍丟 `DataCloneError`、`Performance.mark`/`measure` `detail`、同文件 `history.state`），收斂同行程 WPT `.ini` 與突變測試。
- **第 2 段**：`protocol::blob`、`browser`（`PortRouter` 佇列／`PortReleaseDone`／`OverLimit` 釋放、`ResolvedBlob` `64 KiB` 分流與 `256 MiB` 預算轉 `Broken`、`InvalidBlobRequest`、`FrameNavigationEntry` `sweep()` 釋放）單元測試，`shell --test it` 跨行程端對端測試（`window.postMessage`、`MessagePort`、`SharedWorker`、`history.back()` 還原含 `Remote` `File`-backed blob 與關閉 port 釋放 grant），收斂跨行程 WPT `.ini` 與突變測試。
- **第 3 段**：`blob_storage --test it`（`BlobItem::Reader` 串流、range 裁剪、提前 EOF／錯誤截斷、composite 展平、`close()`/`closed_by()` 順序），`indexed_db` 單元／整合測試（v1→v2 遷移、v1 `Catalog::rebuild_from_dir`、`:memory:` 與磁碟同路徑、`SAVEPOINT idb_op`／交易 abort 回滾、無 lease 即刪與有 lease 延遲至 `tx == None` 刪除、重啟孤兒列清掃、`deleteDatabase` 後續讀存活 `Blob` 並重開同名空庫、啟動清掃 `*.deleted-*.sqlite*`、LRU 驅逐後惰性重開與 `expected_size` 不符），加上突變測試。
- **第 4 段**：`browser` 測試（per-transaction FIFO pre-fetch 順序與取消、`on_channel_closed` 與 `export_to_renderer` 競態、`> 64 MiB`／`Broken`／截斷轉 `UnknownError`），`shell --test it` 端對端測試（跨重啟持久化讀取、自複製 `store.put(await store.get(1), 2)` 零死鎖、刪紀錄／刪庫後 `FileReader` 與 `fetch(POST)` 續讀、`Blob.size`/`type` 與 `File.name`/`lastModified` 索引／key path、`versionchange` backfill），針對性回歸 `structured-clone`／`webmessaging`／`workers`／`history`／`FileAPI`／`IndexedDB` WPT 與突變測試。
- **驗收結果**：見 [`progress.md`](progress.md)；目前仍成立的限制記於 [docs/limitations.md](../../docs/limitations.md)。
- **無視覺變動**：屬無 UI 的序列化與儲存功能，不另新增 `about:demo` 區塊或視覺情境測試。

### 分階段

1. **第 1 段**：同行程 structured clone、`PerformanceEntry.detail` 與本機 `history.state`（含突變測試與同行程 `.ini` 收斂）。
2. **第 2 段**：跨行程 `window.postMessage`／`MessagePort`／`SharedWorker` 與 `history.state`（含 `0-2A` `ResolvedBlob`、`PortRouter`、`FrameNavigationEntry`、端對端與突變測試）。
3. **第 3 段**：`rusqlite` `"blob"` feature、`blob_storage` `BlobItem::Reader` 與 `indexed_db` schema v2／active lease GC 核心（含突變測試）。
4. **第 4 段**：`IndexedDbHost` pre-fetch 閘門與斷線競態閉合、DOM key path／backfill、端對端與突變測試、WPT 納管與文件定稿。

## 缺點

- **單筆寫入 IndexedDB 暫受 `64 MiB` 上限與寫入瞬間記憶體暫存約束（`0-4A`）**：超過 `64 MiB` 的本地 `InMemory` 或 `Remote` `Blob` 寫入 IndexedDB 會失敗（`BlobRegistry` 本身對 `File`-backed blob 仍支援至 `2^53 - 1` 並可直接串流上傳／`postMessage`）。
- **SQLite `blobs` 單列上限與 rollback journal 放大（`0-3C1`）**：bundled SQLite 預設 `SQLITE_MAX_LENGTH = 10^9` bytes（約 `953 MiB`，32-bit `int` 硬頂約 `2 GiB - 1`）；在 `TRUNCATE` 模式下刪除大型 `Blob` 會將釋出的 overflow page 寫進 rollback journal，且預設 `auto_vacuum = NONE` 空間先回 SQLite freelist 供重用、不主動縮檔（直到 `deleteDatabase`）。
- **串流讀塊共用單一 `"indexed-db"` 執行緒（`0-3C1`）**：64 KiB `ReadBlobChunk` 與 IndexedDB 交易排在同一條事件迴圈交錯執行，冷碟併發讀大檔時尾延遲略高於獨立檔案直讀。

## 理由和其他做法

- **為什麼納入 `history.state` 與 `PerformanceEntry.detail`（`0-1A`）而非排除（`0-1B`）或順便做 `ImageData`（`0-1C`）？**：`PerformanceEntry.detail` 不跨行程、改用 `StoredSerializedValue` 成本極低；`history.state` 複用與 `ResolvedPostBodies` 同型的 IO thread token 交接即可與 HTML／Chromium 語意完全一致，避免 `serialize_for_storage` 維持雙軌規則。`ImageData` 與 `BlobRegistry`／IndexedDB 外部生命週期無關，獨立拆開以控管審查面。
- **為什麼跨行程採 3 態 wire + `64 KiB` 內聯門檻（`0-2A`）而非無門檻全轉 `BlobLease`（`0-2A'`）、送端一律 `Register`（`0-2B`）或全攤平 `BigBuffer`（`0-2C`）？**：沿用 RFC 0185 的 `BlobUrlData`／`RequestBodyPart` 三態慣例且維持 `Codec::into_transferable` 無副作用 IPC；`<= 64 KiB` 小 `Blob` 跨行程維持單趟 IPC 免開 `data_pipe`，`> 64 KiB` 於 Browser IO thread 轉進 `BlobStorageContext` 受 `256 MiB` 分區預算控管，IndexedDB 寫入 `Data` 則直達 `"indexed-db"` 執行緒免繞道。`0-2C` 因無 `ReadBlobSync` 無法搬運磁碟 `Remote` `Blob` 而不可行。
- **為什麼 IndexedDB 採單連線 SQLite `blobs` 表 + 分段 `sqlite3_blob_read`（`0-3C1`）而非獨立 sidecar 檔（`0-3A`）、64 KiB 混合（`0-3B`）或立即切多連線 WAL（`0-3C2`）？**：`0-3C1` 把 durability 與 `SAVEPOINT`/abort 回滾完全收斂在單一 SQLite 交易內，消滅雙儲存層狀態分裂、孤兒檔掃描與 Windows 高頻小檔建刪稅，且磁碟與 `:memory:` 共用同一實作；未來若需讀寫併發，可在不改 schema 與不改 `BlobChunkReader` 邊界的前提下切換為短交易 WAL reader 池（每次 64 KiB 讀塊才短暫持有 snapshot，避免慢速上傳卡死 WAL checkpoint）。
- **為什麼 `IndexedDbHost` 採 per-transaction FIFO pre-fetch 閘門 + `auto_vacuum = NONE`（`0-4A`）而非跨 async `zeroblob` 串流寫入（`0-4B`）或立即開 `auto_vacuum = INCREMENTAL`（`0-4C`）？**：在目前 `MAX_IPC_PAYLOAD_BYTES = 64 MiB` 上限下，pre-fetch 閘門已徹底避免同執行緒自複製自我死鎖且不把 `BEGIN IMMEDIATE` 寫交易掛在非同步 I/O 上，實作遠比跨 async `zeroblob` 精簡；`auto_vacuum = NONE` 避免額外 pointer-map 與 v1/v2 行為差異，未來放寬 `64 MiB` 時再單獨替換 pre-fetch 階段即可。
- **為什麼分 4 段（`0-5A`）而非合併第 3、4 段成 3 段（`0-5B`）？**：先在第 3 段把 `BlobItem::Reader` 與 SQLite schema v2／active lease GC 純儲存核心與突變測試鎖死，第 4 段再集中處理 async pre-fetch 閘門、DOM key path／backfill 與 WPT 收斂，單段 diff 均勻且易排查。

## 先例

- **Chromium**：
  - V8 序列化透過 `kBlobIndexTag` + `u32` 索引指向 out-of-band `blob_data_handles_`／`blink.mojom.SerializedBlob`，全入口（`structuredClone`、`postMessage`、`MessagePort`、`Worker`/`SharedWorker`、`performance.mark/measure` `detail`、`history.pushState/replaceState` 與 IndexedDB）共用同一份 `blink::SerializedScriptValue`。
  - IndexedDB 新版 SQLite backend（`//content/browser/indexed_db/instance/sqlite/`）已由舊 LevelDB + `.blob/` sidecar 目錄轉向單庫 SQLite `blobs` 表，搭配 active reference 計數保護存活 `Blob` 與分段 `sqlite3_blob_read` 串流，並在 key path 評估支援 `Blob.{size,type}` 與 `File.{name,lastModified}`。
- **與 Chromium 刻意不同的地方**：
  - 純本地小 `Blob`（`<= 64 KiB`）跨行程直接隨 `SerializedBlob` 內聯傳遞（1 趟 IPC，免開 `data_pipe`），僅 `> 64 KiB` 與既有 `Remote` blob 經 `BlobStorageContext` capability 傳遞。
  - 寫入 IndexedDB 的 `Remote` `BlobLease` 現階段以 `64 MiB` 上限做 per-transaction FIFO pre-fetch（而非直接串流寫入 `zeroblob`），且尚未支援跨 session 磁碟還原 `history.state` 與 per-origin `QuotaManager`。

## 已決定的事項

2026-12-10（使用者確認）：

1. **`0-1A`（功能範圍與 `serialize_for_storage` 既有入口）**：涵蓋 `Blob`／`File` 跨全部現有 structured clone 入口（`structuredClone()`、同／跨行程 `window.postMessage`、`MessagePort`、`DedicatedWorker`、`SharedWorker`、`PerformanceMark`/`PerformanceMeasure.detail`、`history.pushState`/`replaceState`）與 IndexedDB schema v2 儲存／GC 及 key path 屬性（`Blob.size`、`Blob.type`、`File.name`、`File.lastModified`）；排除 `FileList`、`ImageData`、`BroadcastChannel` 與 `dom_wasm` WIT 擴張。不選 `0-1B`（放任 `history.state` 與 `detail` 維持雙軌 `DataCloneError`）與 `0-1C`（混入無關的 `ImageData` 像素複製）。
2. **`0-2A`（序列化側表格式與跨行程 wire 表示）**：`serialize.rs` 新增單一 `BLOB_INDEX_TAG = b'b' as u32` + `index: u32`，metadata 統一置於 out-of-band 側表（同行程直接搬移 `Vec<dom::BlobData>` 零 IPC；V8 `id_map_` 保留 `[b, b]` 身分；反序列化採 `blobs[index].clone()`）；跨行程重用 `BlobDataWire::{Data(BigBuffer), Blob { id, offset, len }, Broken}` 包進 `protocol::blob::SerializedBlob`（單訊上限 `MAX_BLOB_ITEMS = 4_096`、`MAX_INLINE_BLOB_UPLOAD_BYTES = 64 MiB`）；`postMessage`／`MessagePort`／`history.state` 於 Browser IO thread 對 `<= 64 KiB` 保留 `Inline(Bytes)` 免開 pipe、`> 64 KiB` 升格進 `BlobStorageContext` 受 `256 MiB` 分區記憶體預算控管；IndexedDB 寫入收到 `Data` 直接轉交 `"indexed-db"` 執行緒。不選 `0-2A'`（小 `Blob` 跨行程也開 pipe）、`0-2B`（送端一律預發 `Register` IPC）與 `0-2C`（跨行程攤平 `BigBuffer`，無法處理磁碟 `Remote` blob）。
3. **`0-3C1`（IndexedDB schema v2 儲存結構與讀取路徑）**：磁碟與 `:memory:` 一律將非空 `Blob` 存入單連線 SQLite 的 `blobs (blob_number INTEGER PRIMARY KEY, data BLOB)` 表，搭配 `db_meta.next_blob_number`（不重用 `records.row_id`）、`record_blobs` 1:1 metadata 表（`size == 0` 存 `NULL`）與 `Catalog::rebuild_from_dir` 放寬為 `1..=DB_SCHEMA_VERSION`；為既有 bundled `rusqlite` 加開 `"blob"` feature（零新外部 crate），於 `blob_storage` 新增 `BlobItem::Reader(Arc<dyn BlobChunkReader>)` 分段（64 KiB）`sqlite3_blob_read`；不動 `crates/sql` 的 `EXCLUSIVE` + `TRUNCATE`。不選 `0-3A`（sidecar 檔雙儲存層分裂與小檔稅）、`0-3B`（inline／file 雙分支）與 `0-3C2`（此刻直接改多連線 WAL 拉大範圍）。
4. **`0-4A`（遠端 `Blob` 寫入排程與空間回收）**：`IndexedDbHost` 增設 per-transaction FIFO pre-fetch 閘門，純 inline 且前方無 staging op 直接通過零額外 hop，含 `Remote` `BlobLease` 者於共用 Tokio runtime 非同步讀成 `Bytes`（單筆上限沿用 `MAX_IPC_PAYLOAD_BYTES = 64 MiB`）再原序寫入 SQLite，避免自複製同庫 `Blob` 自我死鎖；active lease GC 採 `DELETE ... WHERE NOT EXISTS`（無 lease 即時隨 `SAVEPOINT idb_op` 刪，有 lease 延後至 `tx == None` 刪除 + 開庫清掃孤兒列 + `deleteDatabase` 退休改名 `db-<sha256>.deleted-<gen>.sqlite`），並以 `router → blobs.state` 單向鎖序閉合斷線 `export_to_renderer` 競態；SQLite 維持預設 `auto_vacuum = NONE`。不選 `0-4B`（跨 async `zeroblob` 串流寫入與 `INCREMENTAL` 增加複雜度）與 `0-4C`（此刻啟用 `INCREMENTAL` 造成 v1/v2 縮檔不一致）。
5. **`0-5A`（分階段切法）**：分 4 段落地（第 1 段同行程 clone + `detail` + 本機 `history.state`；第 2 段跨行程訊息／`SharedWorker`／`history.state`；第 3 段 `BlobItem::Reader` + `indexed_db` schema v2／active lease GC 核心；第 4 段 `IndexedDbHost` 串接、DOM key path／backfill、WPT 納管與文件收尾），不選 `0-5B`（合併第 3、4 段導致單段過重）。
6. **`2-1A`（跨執行緒 `ResolvedBlob` 保存、IO→UI 交接與斷線匯出閘門）**：於 `crates/browser` 定義輕量 `ResolvedBlobs(Arc<[ResolvedBlob]>)`（以 `BlobLease::id()` 實作 `PartialEq`/`Eq`），[port_router.rs](../../crates/browser/src/port_router.rs) 的 `Queued` 與 `Action::Message` 直接附掛 `Option<ResolvedBlobs>`（不耦合 `BlobStorageContext`），由 `IoThreadHost`／`PortRouting` 在進出邊界（含 `PortReleaseDone` 退回的 `pending`）做 resolve／export 並於 `StoragePartition::close()` 補上 `ports.clear()`；`TransferableMessage` 與 `DidCommitSameDocumentNavigation` 沿用 `PostData::resolved_token` 慣例附掛 `resolved_blobs_token: Option<u64>`（renderer 自填 `Some(_)` 判 `BadMessageReason::InvalidBlobRequest`），經 `StoragePartition::resolved_blobs()` 交接至 `WebContents` 與 `FrameNavigationEntry::state_blobs`；同時於 `StoragePartition` 加入單一共用 `live_renderers: RwLock<HashSet<RendererId>>` 閘門（嚴格鎖序 `live_renderers → blobs.state`），供 `WebContents`、`PortRouting` 與第 4 段 `IndexedDbHost` 共用 `export_blobs_and_send` 防止斷線後重建 `renderers[rid]` 洩漏 grant。不選 `2-1B`（直接將 `BlobStorageContext` 注入 `PortRouter`／`NavigationController` 並改寫 `ContentsEvent` 與 `shell` 轉發層）。
7. **`3-1A`（`indexed_db` 與 `blob_storage` 的依賴邊界與活躍 Blob 讀取介面）**：維持 `crates/indexed_db` 不依賴 `blob_storage` 與 `tokio`（與 `blob_storage` 保持同層平級，`IndexedDbEngine` 維持純同步決定性狀態機）；讀出紀錄夾帶純資料 `StoredBlobRef { instance_id, blob_number: Option<i64>, size, content_type, file }`（`size == 0` 為 `None`；非 `None` 時由 engine 遞增 `active_blobs[instance_id][blob_number]`），並於 `IndexedDbEngine`／`IndexedDbContext` 提供 `read_blob_chunk(instance_id, blob_number, expected_size, offset, max_len) -> Result<Vec<u8>, BlobError>`（直接複用 `protocol::blob::BlobError`）與 `release_blob(instance_id, blob_number)`；第 4 段再由 [crates/browser/src/indexed_db.rs](../../crates/browser/src/indexed_db.rs) 以薄層 RAII `IdbBlobReader` 實作 `blob_storage::BlobChunkReader` 並於 `Drop` 送出 `release_blob`。同時於 `IndexedDbEngine` 依 `DbInstanceId` 維護單調遞增的 `high_water_blob_number` 防止未提交讀出後 abort／`SAVEPOINT` 回滾造成 `blob_number` aliasing。不選 `3-1B`（讓 `indexed_db` 直接依賴 `blob_storage` 並將 `Engine`／`Context` 事件型別拆分為二或泛型化）。
8. **`4-1A`（上游 `IndexedDB/` WPT 納管清單）**：除收斂既有 `clone-before-keypath-eval.any.js.ini` 與 `idbtransaction_abort.any.js.ini` 外，於 [tests/wpt/include.txt](../../tests/wpt/include.txt) 納管 6 份 `IndexedDB/blob-*.any.js`（`blob-composite-blob-reads`、`blob-contenttype`、`blob-delete-objectstore-db`、`blob-valid-after-abort`、`blob-valid-after-deletion`、`blob-valid-before-commit`）與 `IndexedDB/keypath-special-identifiers.any.js` 共 7 份（`serviceworker` variant 依慣例標為 `disabled`）；排除依賴 `<input type="file">`／`test_driver.send_keys` 的 `file_support.sub.html` 與含大量非範圍型別的 `structured-clone.any.js`。不選 `4-1B`（略過 `keypath-special-identifiers.any.js`）與 `4-1C`（連同 6 個 `structured-clone.any.js` variant 一併納管引入大量無關失敗預期與 CI 時長）。

## 待決定

無（所有決定已列於上方「已決定的事項」並於四個階段落地）。

## 之後的可能

- 短交易多連線 SQLite `WAL` reader 池（零 schema 遷移、零 `BlobChunkReader` 介面變動；每次 64 KiB `read_at` 短暫持 snapshot 避開 WAL checkpoint 膨脹）。
- 分塊表 `blob_chunks(blob_number, chunk_index, data)` 搭配 64 KiB 串流寫入（突破 `64 MiB` 寫入上限與 SQLite 預設 `10^9` bytes 單列上限），並結合 per-origin `QuotaManager` 與 `PRAGMA auto_vacuum = INCREMENTAL`。
- `RegisterBlobStream(ipc::data_pipe)`（對應 Chromium `BytesProvider`）支援 renderer 上傳大於 `64 MiB` 的純本地 `InMemory` `Blob`。
- `ImageData` structured clone、`<input type=file>`／`FileList` 與 `BroadcastChannel`。
