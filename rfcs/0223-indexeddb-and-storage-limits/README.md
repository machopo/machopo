# RFC 0223：IndexedDB 和 storage 的大值與上限（B6）

- 開始日期：2026-12-16
- 狀態：✅ 已完成：2026-12-17（三階段全數完成於 Windows 11；驗收與檢查結果見 [`progress.md`](progress.md)，剩餘已知限制記於 `docs/limitations.md`）
- 路線圖：[RFC 0203](../0203-process-boundary-roadmap/README.md) 的 B6（`roadmap.md` 的「軌道 B：大的資料怎麼走」）。依賴 A1（[RFC 0211](../0211-request-results-and-budgets/README.md)），承接 A2（[RFC 0216](../0216-page-state-limits/README.md)）與 B3（[RFC 0220](../0220-websocket-receive-flow-control/README.md)）的 `256 MiB` 控制通道預算表。
- 細節：[`details.md`](details.md)（改前盤點、`indexed_db.rs` 73 處 `legacy_unbounded` 分類、各選項分析與三家瀏覽器對照）

## 摘要

目前 IndexedDB 與 DOM Storage 在行程邊界上仍留有四項缺口：IndexedDB 背景執行緒做好查詢結果就直接推往控制通道，單一頁面併發多筆大讀取（如 20×32 MiB）就會灌爆 `256 MiB` 通道並殺掉 renderer，也未守住 RFC 0220 配額表分配給 B6 的 **`≤ 64 MiB`** 上限；DB／objectStore／index 名稱合計、`databases()` 清單、活躍磁碟 DB 與連線數均無上限，且送端多處缺預檢（`Put` 的 `key + value + inline_blobs` 分開檢查可破 128 MiB）；`crates/indexed_db/src/context.rs` 與 `crates/browser/src/dom_storage.rs` 兩條背景工作通道仍為 `crossbeam_channel::unbounded()`；`crates/protocol/src/indexed_db.rs` 尚餘 **73 處** `#[wire_len(legacy_unbounded)]`（另加 `crates/protocol/src/renderer.rs` 4 處）。

本份 RFC 維持範圍精簡（不動 `crates/ipc`、`blob.rs`、`blob_storage`、`paint`、`compositor`、`viz`、`net`，與同步進行中的 B5 零衝突），以四項已確認設計一次收斂：

- **IndexedDB 結果位元組視窗流控（`1A`）**：每個 renderer 維護 `IDB_RESULT_WINDOW_BYTES = 48 MiB` 在途結果額度（加 `StorageAreaOpened ≤ 16 MiB` 合計恆 `≤ 64 MiB`），收端 IO 執行緒批次送 `IdbHostRequest::AckResults { bytes }` 歸還額度；滿額時於 `IndexedDbEngine` 暫停該 renderer 的後續讀取排程（不把結果囤進 Browser RAM、不拖累其他 renderer）。
- **名稱、Schema／`databases()`、活躍 DB 與連線分層上限及送端預檢（`2A`）**：名稱與 `keyPath` 上限 `65_536` UTF-16 code units；單 DB 最多 `1_024` store／每 store `256` index／`IdbDatabaseMetadata ≤ 4 MiB`；每 `StorageKey` 最多 `1_024` DB／`databases() ≤ 4 MiB`；每 partition 活躍磁碟 DB 上限 `256`、每 renderer 活躍連線上限 `256`；補齊 `dom_js`／`dom_api`／`browser` 送收兩端合併 64 MiB 預檢與 `BlobStaging::queues` 上限（超限均依規範回 `QuotaExceededError`，不殺 renderer）。
- **兩處背景工作佇列改為 per-renderer 有界排隊＋`Condvar` 喚醒（`3A`）**：移除 `crates/browser/src/dom_storage.rs` 與 `crates/indexed_db/src/context.rs` 的 `crossbeam_channel::unbounded()`（`BROWSER_UNBOUNDED_CHANNELS_ALLOWED` 各 1 → 0）；`dom_storage` 佇列內依 `(area, key)` 合併重複寫入、控制與 `OpenStorageArea` 走獨立優先通道並修 Finding 11 與磁碟讀入重驗配額；`indexed_db` 配對 renderer 端 `32 MiB`／`1_024` 筆在途 `SubmitOp` 節流（複用既有 `OpResult` 回報，零新增 IPC），讓正常迴圈大寫入全部成功而惡意 renderer 停在 `64 MiB`。
- **`protocol` 雙軌有界化一次清光 `indexed_db.rs`（`4A`）**：簡單欄位走 Track 1（`BoundedString`／`BoundedVec`），複合／遞迴載荷（`IdbWireOp`、`IdbWireOpResult`、`IdbDatabaseMetadata`、`Vec<IdbDatabaseInfo>`、`OpenedStorageArea::items`）走 K1 既有的 Track 2a `BoundedWire<T, MAX>`，將 `crates/protocol/src/indexed_db.rs` **73 → 0**（移出白名單）與 `crates/protocol/src/renderer.rs` **90 → 86**，且零波及 `crates/protocol/src/blob.rs` 與 `crates/blob_storage`。

## 動機

改前的情況（完整檔案與行號見 [`details.md`](details.md)）：

- **IndexedDB 併發大讀取可觸發 `QueueFull` 殺 renderer（違反 RFC 0203 規則 6 與 RFC 0220 `B6 ≤ 64 MiB` 配額）**：
  - `IndexedDbEngine` 在 `indexed-db` 背景執行緒逐筆跑完查詢後直接透過 `deliver_event`（`crates/browser/src/indexed_db.rs`）推往控制通道，沒有在途位元組視窗；頁面在單一或多個交易內併發 20 筆 32 MiB `get()`／`getAll()`（640 MiB）即撐爆 `256 MiB` 通道並結束 renderer。
  - `get_all`／`get_all_records`／`get_all_keys` 目前只累加原始 payload bytes（64 MiB），未計入 struct／varint 固定線材開銷，數百萬筆 0-byte 紀錄仍可突破 128 MiB。
- **名稱、清單、活躍 DB 與連線缺上限，送端缺預檢（違反規則 1、4、7）**：
  - 單一名稱在 Browser 端容許至 `32M` UTF-16 code units（postcard 最壞 96 MiB），`dom_api` 送端未檢查；單一 DB 的 `IdbDatabaseMetadata`（`UpgradeNeeded`／`OpenSuccess`）與 `indexedDB.databases()` 清單皆無上限，累積超過 128 MiB 將使 DB 永久打不開。
  - `DEFAULT_MAX_IDLE_DBS = 64` 僅回收閒置磁碟 DB；頁面開 1,000 個不關的 DB 會吃爆 SQLite fd 與記憶體；活躍連線數亦無上限。
  - `dom_js` 的 `Put`／`CursorUpdate` 未將 `effective_key` 與 `inline_blobs` 合併進 64 MiB 檢查（三段分算可破 128 MiB）；`PopulateIndex`、`keyRange`、`scope` 缺送端預檢；Browser 端 `BlobStaging::queues` 無上限。
- **兩處背景執行緒使用 `crossbeam_channel::unbounded()`（違反規則 3、6）**：
  - `crates/indexed_db/src/context.rs` 與 `crates/browser/src/dom_storage.rs` 仍列在 `scripts/sanity.py` 的 `BROWSER_UNBOUNDED_CHANNELS_ALLOWED`；`dom_storage.rs` 另有 `DomStorageContext::send` 的 `let_underscore_must_use`、磁碟 `read()` 未重驗配額，以及 `order-messaging.txt` Finding 11（`Forget(R)` 與 `OpenStorageArea` 交錯）。
- **`crates/protocol/src/indexed_db.rs` 累積 73 處 `legacy_unbounded`（違反規則 1）**：
  - 為目前全 repo 最大的未遷移 protocol 檔案，加上 `crates/protocol/src/renderer.rs` 的 4 處（`OpenedStorageArea::items`、`StorageAreaOpened`、`RendererMsg::IndexedDb`、`RendererHostMsg::IndexedDb`）。

### 目標

1. **守住 `B6 ≤ 64 MiB` 控制通道預算**：每個 renderer 的 IndexedDB 在途結果上限 `48 MiB`（`in_flight == 0` 時放行單筆至 `64 MiB` 不死鎖），加 `StorageAreaOpened ≤ 16 MiB` 恆 `≤ 64 MiB`；併發 20×32 MiB 讀取全部成功，Browser 記憶體平穩、不觸發 `QueueFull`。
2. **所有 IndexedDB 名稱、清單、活躍資源兩端有界**：補齊名稱／`keyPath`（`65_536` UTF-16）、Schema metadata（`1_024` store、`256` index、`4 MiB`）、`databases()`（`1_024` DB、`4 MiB`）、活躍磁碟 DB（`256`）與每 renderer 活躍連線（`256`）上限，以及送端合併 64 MiB／`BlobStaging` 檢查，超限皆優雅回報 `QuotaExceededError`。
3. **清掉兩處 `unbounded()` 背景佇列且互不拖累**：`crates/browser/src/dom_storage.rs` 與 `crates/indexed_db/src/context.rs` 自 `BROWSER_UNBOUNDED_CHANNELS_ALLOWED` 移除，清掉 `dom_storage.rs` 的 `let_underscore_must_use`（1 → 0），修齊 Finding 11 與磁碟讀入重驗配額。
4. **清光 `crates/protocol/src/indexed_db.rs` 全部 73 處 `legacy_unbounded`（73 → 0）與 `renderer.rs` B6 4 處（90 → 86）**：於 `protocol` 整合測試加上編譯期 `IS_FULLY_BOUNDED` 斷言，同步更新 `crates/protocol/MESSAGES.md`。
5. **補齊 4 支 `tests/boundary/` 新壓力情境並維持既有測試與 WPT 零退步**。

### 不在範圍內

- **IndexedDB 單筆大於 `64 MiB` 或改走 `ipc::data_pipe`**：單筆讀寫維持既有 `64 MiB` 上限（已有外部 `Blob` 儲存與 WPT 覆蓋）。
- **跨 renderer 的 `StorageAreaChanged` 事件扇出流控**：歸屬路線圖 B4。
- **`crates/protocol/src/blob.rs` 的 `SerializedBlob` 與 `crates/blob_storage` 重構**：維持不變，以 `BoundedWire` 在 IndexedDB 訊息邊界直接收斂。
- **IndexedDB 完整磁碟空間配額（`StorageManager`／LRU 淘汰）與 `getAllRecords()`／cursor prefetch**：維持記錄於 `docs/limitations.md`。
- **改動 `crates/ipc`、`paint`、`compositor`、`viz`、`net`、`Cargo.toml`／`Cargo.lock` 或新增 `unsafe`**：全程純 safe Rust，與 B5（[RFC 0222](../0222-pixels-to-viz/README.md)）零核心衝突。

### 已更新的現況文件

- `docs/limitations.md`：「Bindings 和 DOM API」之 `IndexedDB` 與 `Web Storage` 條目已更新為所有新增上限、背景佇列保護與 per-renderer 結果視窗流控現況。
- `crates/indexed_db/README.md`：補齊 `IndexedDbLimits`、`ResultBudget`、`IndexedDbContext` 高優先控制＋per-renderer 有界佇列、`set_renderer_paused` 與 `result_yield_bytes` 說明。
- `crates/protocol/MESSAGES.md`：同步反映 `indexed_db.rs` 全有界化、`IdbHostRequest::AckResults`、`StorageAreaOpened` 與 `StorageAreaChanged.acked_pending`。

## 設計概要

**給網頁作者與使用者**：

- 頁面在同一或多個 IndexedDB transaction 裡一次發出數十筆大型 `get()`／`getAll()`，或在迴圈連續 `put()` 數百筆 1 MiB 資料，或是高頻反覆改寫同一個 1 MiB `localStorage` key，全都能穩定完成，不會再因為控制通道或背景佇列爆滿而導致分頁當掉或拖慢其他分頁。
- 嘗試建立極端長名稱（超過 `65_536` UTF-16 字元）、超過 `1_024` 個 objectStore／資料庫、超過 `4 MiB` schema metadata，或同時開啟超過 `256` 條活躍連線／磁碟資料庫時，頁面收到標準的 `QuotaExceededError`，不會讓資料庫損壞打不開或耗盡系統 fd。

**給後續維護者**：

- **零新外部依賴、零 `crates/ipc` 改動、零 TLA+ 過度膨脹**：全部限制集中在 `protocol::indexed_db`、`indexed_db`、`browser/{indexed_db,dom_storage}`、`dom_api/src/indexed_db.rs`、`dom_js/src/indexed_db.rs` 與 `renderer` 對應入口。
- **`IdbHostRequest`、`IdbClientEvent` 與 `OpenedStorageArea` 編譯期全有界**：未來新增欄位若忘記套用有界容器或 `BoundedWire`，編譯器與 `sanity.py` 會直接拒絕。

## 詳細設計

### 1. IndexedDB 結果位元組視窗流控（`1A`）

- **常數**：`IDB_RESULT_WINDOW_BYTES = 48 * 1024 * 1024`（`48 MiB`）、`IDB_ACK_BATCH_BYTES = 1 * 1024 * 1024`（`1 MiB`）、`IDB_ACK_BATCH_COUNT = 64`；加上 `StorageAreaOpened` 最壞約 `16 MiB`（`OpenedStorageArea::items` `BoundedWire` 上限 `20 MiB` 內的實際配額上限 `15.88 MiB`），合計恆守 RFC 0220 的 **`B6 ≤ 64 MiB`** 邏輯配額。
- **控制訊息與共用計費**：`IdbHostRequest::AckResults { bytes: u32 }`（固定 8 bytes）；`IdbClientEvent::window_charge_bytes(&self) -> usize` 僅對帶變長載荷的 `OpResult(Ok)`、`OpenSuccess`、`UpgradeNeeded`、`DatabasesResult(Ok)` 以 `BoundedWire::wire_len()` 精確計費（錯誤與生命週期事件計 `0`），確保送收雙端位元組帳目嚴格一致。
- **收端回報（`crates/renderer/src/task_queue.rs`）**：
  - `MainThreadScheduler::route_locally` 內建 `IdbAckBatcher`（同時涵蓋多行程 `Chrome_ChildIOThread` 與 `--single-process`，且在 `worker_target` 路由前即累計，確保遲到被丟棄的 worker 結果也不會漏還額度）。
  - 每次收到計費 `RendererMsg::IndexedDb` 時累計待回報位元組與則數；每當累計 `>= 1 MiB` 或 `>= 64` 則即透過 `PortBridge::send_idb_ack` 立刻送出 `RendererHostMsg::IndexedDb(IdbHostRequest::AckResults { bytes })`（不等待 JS 主執行緒）。因 `1 MiB << 48 MiB`，縱使通道無 `end_of_batch` 回呼，最多僅有 `< 1 MiB` 滯留於批次器，至少 `47+ MiB` 額度必然回流，數學上保證絕不死鎖。
- **Browser 端視窗與按 renderer 暫停排程（`crates/browser/src/indexed_db.rs` + `crates/indexed_db/src/{engine,context}.rs`）**：
  - `ResultWindowState` 為每個活躍 renderer 追蹤 `in_flight_bytes: usize` 與 `paused: bool`。
  - `IndexedDbHost::deliver_event` **於送出前先記帳**（防止收端極快回送 `AckResults` 超車記帳導致額度洩漏；送出失敗 `Err` 時立即退回），並在持有 `ResultWindowState` 鎖的同一臨界區內原子呼叫 `IndexedDbContext::set_renderer_paused(renderer_id, paused)`（嚴格單向鎖序 `ResultWindowState → WorkQueue.state`），避免 pause／resume 反轉競態；`RenderProcessHost::handle_indexed_db` 收到 `AckResults { bytes }` 直接在 IO 執行緒 `saturating_sub` 扣回並喚醒暫停的 renderer，renderer 結束時由 `forget_renderer` 清理狀態。
  - **在 `IndexedDbContext` / `IndexedDbEngine` 暫停執行並單輪讓出（不囤結果進 RAM）**：當某 renderer 的 `in_flight_bytes >= IDB_RESULT_WINDOW_BYTES`（`in_flight_bytes == 0` 時放行單筆至 `64 MiB` 不死鎖），`IndexedDbContext` 停止從該 renderer 佇列取出新的非控制任務，`IndexedDbEngine` 亦跳過該 renderer 已預排在交易內或等待鎖的讀取作業（同時維持 `AbortTransaction`、空 `CommitTransaction` 與其他 renderer 正常執行）。此外 `IndexedDbContext` 開啟 `engine.set_result_yield_bytes(Some(IDB_ACK_BATCH_BYTES))`，使 `drive_active_readonly`／`drive_active_write` 每吐出 `>= 1 MiB` 結果即先行讓出並交回 `on_event` 記帳，徹底阻斷寫鎖解開後同一交易內預排的 20×32 MiB 讀取於單次 `pump_db` 傾瀉而出。

### 2. 名稱、Schema／`databases()`、活躍 DB 與連線上限及送端預檢（`2A`）

- **統一常數定義於 `crates/protocol/src/indexed_db.rs`（送收共用單一來源）**：
  - `MAX_IDB_NAME_UTF16_UNITS = 65_536`（單一 DB／objectStore／index 名稱與單一 `keyPath` 合計 UTF-16 code units 上限）
  - `MAX_IDB_KEY_PATH_ITEMS = 1_024`（`IdbKeyPath::Sequence` 陣列元素數上限）
  - `MAX_IDB_OBJECT_STORES = 1_024`（單一 DB objectStore 數上限）
  - `MAX_IDB_INDEXES_PER_STORE = 256`（單一 store index 數上限）
  - `MAX_IDB_DATABASES_PER_STORAGE_KEY = 1_024`（單一 `StorageKey` 資料庫數上限）
  - `MAX_IDB_OPEN_DISK_DBS = 256`（單一 `StoragePartition` 同時開啟磁碟 DB 實例上限，優先驅逐閒置 DB）
  - `MAX_IDB_CONNECTIONS_PER_RENDERER = 256`（單一 renderer 同時活躍連線數上限）
  - `MAX_IDB_SCOPE_STORES = 100_000`（移自 `browser/src/indexed_db.rs` 至 `protocol` 供兩端共用）
  - `MAX_IDB_ERROR_MESSAGE_BYTES = 512`（同上）
  - `MAX_IDB_METADATA_WIRE_BYTES = 4 * 1024 * 1024`（`4 MiB`，`IdbDatabaseMetadata` 與 `Vec<IdbDatabaseInfo>` 各自線材上限）
  - `MAX_IDB_OP_WIRE_BYTES = 68 * 1024 * 1024`（`68 MiB`，涵蓋 `64 MiB` 邏輯載荷＋`4 MiB` 結構與 varint 開銷）
  - `MAX_IDB_RESULT_WIRE_BYTES = 68 * 1024 * 1024`（`68 MiB`）
- **引擎與目錄上限強制（`crates/indexed_db/`）**：
  - `Catalog::list()` 與新建 DB 時檢查 `MAX_IDB_DATABASES_PER_STORAGE_KEY` 與 `4 MiB` 線材預算，超限回 `IdbError::PayloadTooLarge`（對映 `QuotaExceededError`）。
  - `create_object_store`／`create_index`／`rename_*` 檢查 `1_024` store、`256` index 與變更後 `metadata()` 不超過 `4 MiB` 線材上限，超限失敗回 `IdbError::PayloadTooLarge`（abort 升級交易，確保既有 DB 結構不受損且永遠打得開）。
  - `IndexedDbEngine::open()` 檢查每 renderer 活躍連線 `<= 256` 與活躍磁碟 DB `<= 256`（先嘗試驅逐閒置磁碟 DB，若仍滿則回 `IdbError::PayloadTooLarge`）。
  - `get_all`／`get_all_records`／`get_all_keys`／`scan_store_records`／`iterate_cursor` 除了累加 raw bytes，亦累加每筆估算固定開銷（如每筆 64 B＋每個 blob 64 B）並在建構 `BoundedWire` 時做最終線材長度把關，防止百萬筆空紀錄爆 128 MiB。
- **送端預檢與 `BlobStaging` 上限（規則 4）**：
  - `crates/dom_js/src/indexed_db.rs`：`prepare_put_input` 與 `prepare_cursor_update_input` 改將 `effective_key + value + inline_blobs + index_keys` 合併計算並對齊 `64 MiB`，超限同步擲 `QuotaExceededError`。
  - `crates/dom_api/src/indexed_db.rs`：`open`、`deleteDatabase`、`transaction`（`scope`）、`createObjectStore`、`createIndex`、`rename`、所有 `keyRange`／`CursorContinue` 與 `PopulateIndex` 補齊送端長度預檢（超限依規範同步擲或非同步回 `QuotaExceededError`）。
  - `crates/browser/src/indexed_db.rs`：`validate_and_convert_non_write_op` 補上 `range` 與 `CursorContinue` 合併上限；`BlobStaging::queues` 加上每 renderer `64 MiB`／`4_096` 筆暫存上限（超限中止交易回 `QuotaExceededError`）。

### 3. 背景工作佇列有界化與 `dom_storage` 收斂（`3A`）

- **`crates/browser/src/dom_storage.rs`**：
  - 移除 `crossbeam_channel::unbounded()`，改以 `Mutex<WorkState>` + `Condvar` 驅動 `LocalStorage` 背景執行緒（以 `Condvar::wait_timeout` 原生取代原本 `recv_timeout` 的 5 秒磁碟 flush 排程）。
  - `WorkState` 分為兩層：
    1. **控制／優先佇列**：`Open`、`CloneNamespace`、`ClearForStorageKey`、`Flush`、`Close` 與依因果序（`seq`）排程的 `BarrierKind::{Forget, ForgetNamespace}`，不被寫入洪流餓死（`Forget` 僅需排空該單一 renderer 的舊寫入）；同時在 `renderer_gone` 維護 `gone_renderers` 墓碑修復 `order-messaging.txt` Finding 11（`renderer_gone` 先到時拒絕遲來的 `Open`）。
    2. **Per-renderer 寫入佇列**：上限 `32 MiB`／`4_096` 筆；常態負載下保留逐筆 `storage` 事件不改變既有跨分頁事件語意，**僅當佇列觸及上限壓力時**才對同一 `(area, key, source)` 的重複 `Set`/`Remove` 進行原地合併與冗餘壓縮（搭配 `dom/src/storage.rs` per-key `pending` 計數與 `StorageAreaChanged.acked_pending` 精確對帳），確保正常高頻迴圈改寫同 key 不超限也不漏事件；惡意 renderer 以數千不同大 key 塞爆上限時拒絕超額變更並回報 `StorageAreaChangeFailed`。
  - 移除 `DomStorageContext::send` 的 `let_underscore_must_use`（1 → 0）；於 `LocalStorage::read` 讀入磁碟資料時重驗 `PER_STORAGE_AREA_QUOTA + PER_STORAGE_AREA_OVER_QUOTA_ALLOWANCE` 並確認能編進 `20 MiB` `OpenedStorageArea::items` `BoundedWire`（損壞超額檔安全截斷／清空重建，避免 `StorageAreaOpened` 送不出去）。
- **`crates/indexed_db/src/context.rs` + Renderer 端 `SubmitOp` 節流**：
  - 移除 `crossbeam_channel::unbounded()`，改以 `Mutex<IdbWorkQueue>` + `Condvar`：控制任務（`CloseConnection`、`AbortTransaction`、`AckVersionChange`、`AckResults`、`ForgetScope`、`ForgetRenderer`、`ClearForStorageKey`、`Flush`、`Close`）走不阻擋優先佇列；每個 renderer 獨立維護待處理工作佇列，上限 **`64 MiB`／`4_096` 筆**，單一失控 renderer 滿載時立即對該筆超額請求回 `QuotaExceededError`（不阻擋 IO 執行緒，也不影響其他 renderer，背景執行緒採 round-robin 輪詢各未暫停的 renderer）。
  - Renderer 端（`crates/renderer/src/render_thread/documents.rs` 與 `crates/renderer/src/worker_thread.rs` 對應 IDB 送端）加一層輕量 per-client 在途節流：最多同時送出 **`32 MiB`／`1_024` 筆**未回報 `SubmitOp`（單筆本身 `> 32 MiB` 且在途為 0 時照常放行），多出的先排在 renderer 自己 sandbox 佇列，每收到既有的 `OpResult`（或交易結束）即續送；零新 IPC 訊息。

### 4. `protocol` 雙軌有界化（`4A`）

- **`crates/protocol/src/indexed_db.rs`（73 → 0 `legacy_unbounded`）**：
  - Track 1 獨立有界型別：
    - `BoundedIdbName = BoundedVec<u16, MAX_IDB_NAME_UTF16_UNITS>`（用於 `Open.name`、`DeleteDatabase.name`）
    - `BoundedIdbScope = BoundedVec<i64, MAX_IDB_SCOPE_STORES>`（用於 `BeginTransaction.scope`）
    - `IdbWireError::Unknown(BoundedString<MAX_IDB_ERROR_MESSAGE_BYTES>)`
  - Track 2a `BoundedWire` 複合／遞迴載荷型別：
    - `BoundedIdbOp = BoundedWire<IdbWireOp, MAX_IDB_OP_WIRE_BYTES>`（`SubmitOp.op`）
    - `BoundedIdbOpResult = BoundedWire<IdbWireOpResult, MAX_IDB_RESULT_WIRE_BYTES>`（`OpResult.result`）
    - `BoundedIdbMetadata = BoundedWire<IdbDatabaseMetadata, MAX_IDB_METADATA_WIRE_BYTES>`（`UpgradeNeeded.metadata`、`OpenSuccess.metadata`）
    - `BoundedIdbDatabases = BoundedWire<Vec<IdbDatabaseInfo>, MAX_IDB_DATABASES_WIRE_BYTES>`（`DatabasesResult.result`）
  - 內部只透過 `BoundedWire` 序列化的型別（`IdbString`、`EncodedIdbKey`、`IdbKeyRange`、`IdbKeyPath`、`IdbIndexMetadata`、`IdbObjectStoreMetadata`、`IdbDatabaseMetadata`、`IdbDatabaseInfo`、`IdbWireValue`、`IdbWireRecord`、`IdbWireCursorEntry`、`IdbWireIndexKey`、`IdbWireIndexKeys`、`IdbWireResolvedIndexKeys`、`IdbWireIndexBackfillEntry`、`IdbWireOp`、`IdbWireOpResult`）不再實作 `MaxWireLen`（由 Rust 型別系統靜態保證絕不可能被裸嵌進任何 `#[derive(MaxWireLen)]` 跨行程訊息），並在 `scripts/sanity.py` 以專屬白名單（`PROTOCOL_BOUNDED_WIRE_INNER_TYPES`，附「只能透過 `BoundedWire` 承載」規則說明）管理。
- **`crates/protocol/src/renderer.rs`（90 → 86）**：
  - `OpenedStorageArea::items: Option<BoundedWire<Vec<(String, String)>, MAX_STORAGE_AREA_WIRE_BYTES>>`（`MAX_STORAGE_AREA_WIRE_BYTES = 20 * 1024 * 1024`），並移除 `StorageAreaOpened`、`RendererMsg::IndexedDb`、`RendererHostMsg::IndexedDb` 共 4 處 `legacy_unbounded`。
- **編譯期斷言與總覽**：於 `crates/protocol/tests/it/boundary.rs` 加上 `IdbHostRequest::IS_FULLY_BOUNDED`、`IdbClientEvent::IS_FULLY_BOUNDED` 與 `OpenedStorageArea::IS_FULLY_BOUNDED` 斷言，並以 `scripts/protocol_overview.py` 更新 `crates/protocol/MESSAGES.md`。

### 測試

- **單元與整合測試**：
  - `protocol`：`IS_FULLY_BOUNDED` 編譯期斷言、各 `BoundedWire` 與 Track 1 上限的建構／超長拒收／惡意反序列化測試。
  - `indexed_db`：名稱／`keyPath`／`1_024` store／`256` index／`4 MiB` metadata／`1_024` DB／`4 MiB` `databases()`／`256` 活躍磁碟 DB（含先驅逐閒置 DB）／`256` 連線上限測試；per-renderer 有界工作佇列與多 renderer 互不阻塞測試；`in_flight` 滿額暫停讀取與 `AckResults` 恢復測試（含單筆 64 MiB 不死鎖）。
  - `browser`：`dom_storage` per-renderer 佇列合併寫入、超額保護、`OpenStorageArea` 不被寫入餓死、Finding 11 `Forget` 交錯、磁碟超額檔重驗配額；`browser/src/indexed_db.rs` `BlobStaging` 上限與 `AckResults` 串接。
  - `dom_js`／`dom_api`／`renderer`／`shell`：送端合併 64 MiB 預檢（`key + value + inline_blobs`）、超長名稱／`keyPath`／`scope` 送端回 `QuotaExceededError` 不觸發 `BadMessage`、renderer 端 32 MiB `SubmitOp` 節流讓 100×1 MiB 連續 `put()` 全部成功。
- **壓力測試（`scripts/test.py boundary`）**：
  - 既有 5 支（`indexeddb-put-over-a-message`、`indexeddb-transactions-in-two-sites`、`local-storage-churn`、`storage-events-to-another-tab`、`storage-quota`）全數維持通過。
  - 新增 4 支壓力情境（預設沿用 `128 MiB`／`256` files，並對有結構性常數峰值的 2 支於 `.toml` 註明微調理由；驗收數據與 Chrome 對照見 [`progress.md`](progress.md)）：
    1. `indexeddb-concurrent-large-reads`（`memory_limit_mib = 384`）：併發 20 筆 32 MiB `get()`（640 MiB），驗證不殺 renderer、全數讀回且 Browser RSS 維持常數級平穩；
    2. `indexeddb-open-many-dbs`（`files_limit = 512`）：連續開啟 300 個不關的 DB（超逾 `256` 上限），驗證超限回 `QuotaExceededError` 且不耗盡 fd／OOM；
    3. `indexeddb-many-stores-metadata`（預設上限）：建立超過上限的 store／長名稱 metadata，驗證優雅回 `QuotaExceededError` 且既有 DB 仍可開啟、`databases()` 正常；
    4. `local-storage-heavy-churn-and-open`（預設上限）：高頻大量寫入搭配跨分頁 `OpenStorageArea`，驗證佇列有界且不餓死開啟。
- **WPT、Mutation Test 與靜態檢查**：全部結果記於 [`progress.md`](progress.md)。

### 分階段

每階段開工前確認該段細部決定：

- **第 1 階段（`protocol` 有界化與送收端預檢）**：落地 `crates/protocol/src/indexed_db.rs`（73 → 0）與 `crates/protocol/src/renderer.rs`（90 → 86）雙軌有界化、`scripts/sanity.py` 更新、`crates/protocol/MESSAGES.md` 更新、`LocalStorage::read` 磁碟讀入配額重驗，以及 `dom_js`／`dom_api`／`browser` 送收兩端合併 64 MiB 與 `BlobStaging` 上限補齊。
- **第 2 階段（IndexedDB 資源上限與雙背景佇列有界化）**：落地名稱／`keyPath`／Schema／`databases()`／活躍磁碟 DB／每 renderer 連線上限；將 `crates/browser/src/dom_storage.rs`（含 `(area, key)` 合併與 Finding 11）與 `crates/indexed_db/src/context.rs` 改為 per-renderer 有界排隊＋`Condvar`（清光兩處 `unbounded()` 與 `dom_storage` `let_underscore_must_use`），並加上 renderer 端 32 MiB `SubmitOp` 節流。
- **第 3 階段（IndexedDB 結果視窗流控、壓力測試與收尾）**：實作 `48 MiB` `IDB_RESULT_WINDOW_BYTES`＋`AckResults` 按 renderer 暫停排程流控，新增 4 支 `tests/boundary/` 壓力情境並全數跑過，執行 `IndexedDB/` 與 `webstorage/` WPT、mutation test、更新 `docs/limitations.md` 與 crate README，完成全量驗證。

## 缺點

- **`BoundedWire` 增加一次內部緩衝編碼**：`SubmitOp`、`OpResult`、`IdbDatabaseMetadata`、`DatabasesResult`、`OpenedStorageArea::items` 多一次 postcard 緩衝序列化與反序列化；對大值因本就跨 shm region 且 SQLite I/O 為主耗時，實際影響極微。
- **單筆 IndexedDB 仍維持 64 MiB 上限**：未改走 `data_pipe` 串流放大至 1 GiB，但已與既有 `docs/limitations.md` 一致且涵蓋全部 WPT（超大二進位物件在網頁實務上通常以 `Blob` 存放，已有獨立串流讀取）。
- **活躍連線／DB 硬上限（256）**：極端同時開超過 256 個未關閉 DB 或連線的網頁會收到 `QuotaExceededError`（一般網頁遠低於此數）。

## 理由和其他做法

- **為什麼結果流控選位元組視窗（`1A`）而非 `data_pipe`（`1B`）**：IndexedDB 單筆本來就限 64 MiB 且引擎是同步單執行緒，位元組視窗＋按 renderer 暫停排程只需約 60–80 行純 Rust 即可硬守 `B6 ≤ 64 MiB`，避免引入收端交易保序重組器與同步／tokio 背壓橋接複雜度。
- **為什麼背景佇列選 per-renderer 有界排隊（`3A`）而非全域 `bounded(1024)`（`3B`）**：全域固定槽數會讓單一失控分頁堵死無辜分頁（違反規則 6）且未真正約束位元組；per-renderer 排隊搭配 `dom_storage` 鍵合併與 `indexed_db` 送端 32 MiB 節流，同時守住規則 1、3、6。
- **為什麼用 `BoundedWire`（`4A`）而非重構 `SerializedBlob` 與打平遞迴鍵（`4B`）**：直接沿用 K1 為遞迴／複合預算設計的 Track 2a 原語，一口氣清光 73 處 `legacy_unbounded` 且零波及 `blob.rs`、`blob_storage` 與 B4 子系統。
- **不做會怎樣**：單一頁面併發 20 筆合法的 32 MiB 讀取就會把自己的 renderer 殺掉、開 1,000 個 DB 會耗盡 Browser fd、建立過多 store 會讓 DB 永久打不開，且 `indexed_db.rs` 73 處與 2 處無界背景佇列舊債無法清空。

## 先例

- **Chromium**：IndexedDB 大值（> 64–128 MiB）寫成外部 `Blob` 檔只傳 handle，`IndexedDBContextImpl` 控管閒置回收與開放檔案數；`LocalStorage` 在 renderer 端以 `CommitBatch` 依 key 合併批次送出並按 renderer 排程。
- **Firefox**：IndexedDB 透過 `PBackground` 傳遞，超過 ~1 MiB 改走外部檔案／Blob，`QuotaManager` 控管連線與容量；`LocalStorage` 採雙層 `LSWriteOptimizer` 合併。
- **WebKit**：`IDBServer` 管理活躍連線與每 origin 檔案，大值走 out-of-line shmem。
- **與三家差異**：三家均不設 256 MiB 控制通道殺收端防線；machopo 保留此防線防禦惡意對端，因此以 `48 MiB` 結果視窗守住 RFC 0220 配額表的 `B6 ≤ 64 MiB`。

## 已決定的事項

2026-12-16 確認（4 條頂層設計決定）：

1. **（`1A`）IndexedDB 結果流控機制**：採 per-renderer `48 MiB` 位元組視窗（加 `StorageAreaOpened ≤ 16 MiB` 恆 `≤ 64 MiB`，`in_flight == 0` 放行單筆至 `64 MiB` 不死鎖）＋在 `IndexedDbEngine` 按 renderer 暫停後續讀取排程＋收端 IO 執行緒批次送 `AckResults { bytes }`。不選大結果改走 `ipc::data_pipe`（`1B`）：單筆已限 64 MiB，同步引擎搭收端交易保序重組器過於複雜。
2. **（`2A`）IndexedDB 名稱、Schema／`databases()`、活躍 DB 與連線上限及送端預檢**：名稱／`keyPath` 限 `65_536` UTF-16 code units（`keyPath` 陣列最多 `1_024` 段）；單 DB 限 `1_024` store、每 store `256` index、`IdbDatabaseMetadata ≤ 4 MiB`；每 `StorageKey` 限 `1_024` DB、`databases() ≤ 4 MiB`；每 partition 活躍磁碟 DB 限 `256`（先驅逐閒置）、每 renderer 活躍連線限 `256`；補齊送端合併 64 MiB（`key + value + inline_blobs + index_keys`）與 `BlobStaging` 上限，超限均回 `QuotaExceededError`。不選略過活躍 DB／連線數上限（`2B`）。
3. **（`3A`）背景工作佇列有界化**：`crates/browser/src/dom_storage.rs`（per-renderer `32 MiB`／`4_096` 筆＋佇列內 `(area, key)` 合併＋優先控制佇列＋Finding 11＋磁碟讀入配額重驗）與 `crates/indexed_db/src/context.rs`（per-renderer `64 MiB`／`4_096` 筆＋優先控制佇列＋renderer 端 `32 MiB`／`1_024` 筆 `SubmitOp` 節流）皆改以 `Mutex` + `Condvar` 取代 `crossbeam_channel::unbounded()`。不選全域 `bounded(1024)`（`3B`）。
4. **（`4A`）`protocol` 雙軌有界化**：簡單欄位走 Track 1，複合與遞迴載荷（`IdbWireOp`、`IdbWireOpResult`、`IdbDatabaseMetadata`、`Vec<IdbDatabaseInfo>`、`OpenedStorageArea::items`）走 Track 2a `BoundedWire<T, MAX>`，清光 `crates/protocol/src/indexed_db.rs`（73 → 0）與 `crates/protocol/src/renderer.rs` B6 4 處（90 → 86），不動 `crates/protocol/src/blob.rs` 與 `crates/blob_storage`。不選重構 `SerializedBlob` 與手動打平遞迴鍵（`4B`）。

2026-12-16 確認（第 1 階段細部決定）：

5. **（`1-1A`）`scripts/sanity.py` 對 `BoundedWire` 內部型別的檢核方式**：新增獨立的 `PROTOCOL_BOUNDED_WIRE_INNER_TYPES` 清單（與僅限 in-process 的 `PROTOCOL_NO_MAX_WIRE_LEN_ALLOWED` 分開），列出 17 個僅透過 `BoundedWire<T, MAX>` 跨行程傳遞的 `crates/protocol/src/indexed_db.rs` 內部 payload 型別；同時檢查條目不可過期且不可與 `PROTOCOL_ROOT_MESSAGE_LIMIT` 重疊，並於 `scripts/sanity_boundary_test.py` 補上單元測試。
6. **（`1-2A`）`BoundedWire` 在假 renderer 測試中的覆蓋方式**：`crates/browser/tests/it/message_generator.rs` 維持不改（既有的 `BoundedBigBuffer<MAX>` 反序列化路徑已直接餵入 `BoundedWire::decode()` 測試惡意位元組）；另於 `crates/protocol/tests/it/boundary.rs` 與 `crates/browser/src/indexed_db.rs` 補上損毀／超長 `BoundedWire` 負面測試，驗證 Browser IO 執行緒立即回報 `BadMessageReason::InvalidIndexedDbRequest`。

2026-12-16 確認（第 2 階段細部決定）：

7. **（`2-1A`）`dom_storage` 佇列合併寫入與 `dom/src/storage.rs` `pending` 對齊**：將 `crates/dom/src/storage.rs` 的 `Area::pending` 由 `VecDeque<Option<String>>` 改為比照 Blink `CachedStorageArea` 的 per-key 計數表（`HashMap<String, usize>` 加 `pending_clears: usize`），並在 `RendererMsg::StorageAreaChanged` 加上固定長度欄位 `acked_pending: u32`（預設 `1`）。當 `dom_storage` per-renderer 佇列合併 $k$ 筆同 `(area, key)` 寫入時，背景執行緒對寫入者回送 1 則帶 `acked_pending = k` 的事件（其他分頁仍收 1 則正常事件），避免交錯 key 寫入時的確認漂移且不增加額外事件。
8. **（`2-2A`）`IndexedDbContext` per-renderer 排程與 `IndexedDbEngine` 暫停掛勾**：將 `renderer_id: u64` 帶入 `IndexedDbContext`（單元測試單一 renderer 預設 `0`），把背景工作佇列切為高優先控制佇列（`ForgetClient`、`AbortTransaction`、`CloseConnection`、`AckVersionChange`、`DeleteForStorageKey`、`ReadBlobChunk`、`ReleaseBlob`、`Flush`、`Close`）與 per-renderer 有界佇列（每 renderer `64 MiB`／`4_096` 筆，超限即不阻擋回報 `IdbError::PayloadTooLarge`），以 `VecDeque<u64>` round-robin 輪詢並預留 `paused_renderers: HashSet<u64>` 掛勾供第 3 階段結果視窗流控直接串接。

2026-12-17 確認（第 3 階段細部決定）：

9. **（`3-1A`）`AckResults { bytes }` 計費口徑與收端批次門檻**：於 `protocol::indexed_db::IdbClientEvent` 定義送收共用的 `window_charge_bytes(&self) -> usize`，僅對 `OpResult(Ok)`、`OpenSuccess`、`UpgradeNeeded`、`DatabasesResult(Ok)` 以 `BoundedWire::wire_len()` 精確計費；Renderer 端於 `MainThreadScheduler::route_locally`（涵蓋多行程 `Chrome_ChildIOThread` 與單行程模式）以 `1 MiB`／`64` 則門檻批次送回 `IdbHostRequest::AckResults { bytes }`；Browser 端送出前先記帳（送失敗退回）並於 `in_flight_bytes >= 48 MiB` 時原子切換 `IndexedDbContext::set_renderer_paused(renderer_id, true)`（連同 `IndexedDbEngine` 單輪 `>= 1 MiB` 讓出機制避免預排交易一次吐出多筆大結果），降回 `< 48 MiB` 時解除暫停。不選逐筆回送 `AckResults`（`3-1B`）：小查詢會將控制通道訊息量加倍。
10. **（`3-2A`）4 支新 `tests/boundary/` 壓力情境門檻策略**：預設沿用 `memory_limit_mib = 128` 與 `files_limit = 256`，並先以 `--browser chrome` 確認 Chrome 通過；僅於 `ci` profile 實測確有結構性峰值（如單筆 32 MiB 讀出＋`BoundedWire` 雙份緩衝或 256 個活躍 SQLite 檔加 journal handle）時，才對該單支情境微調上限並於 `.toml` 註明理由。不選全面先放寬至 `256 MiB`／`512 files`（`3-2B`）：會削弱對回歸的偵測靈敏度。

## 待決定

目前全部頂層與分階段細部決定均已確認。

## 之後的可能

- **B4（renderer 之間的訊息）**：補齊跨分頁 `StorageAreaChanged` 扇出流控、`BroadcastChannel`、`postMessage`、`MessagePort` 與 `SerializedBlob` 的大負載串流。
- **完整磁碟空間配額（`StorageManager`）與 LRU 淘汰**：為每個 origin 建立跨 IndexedDB／Cache／DOM Storage 的磁碟總上限。
- **IndexedDB 單筆超大值（> 64 MiB）與 cursor prefetch**：未來若有真實網站需求，可比照 Chromium 將超限值透明改存為外部 `Blob` 檔或走串流管線。
- **`LocalStorage.areas` 閒置記憶體驅逐**：在確認無活躍 renderer 參照時自記憶體釋放已刷盤的 `localStorage` area。
