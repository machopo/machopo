# RFC 0182：IndexedDB 核心

- 開始日期：2026-12-09
- 狀態：✅ 已完成（2026-12-10）
- 細節：無
- 進度：`progress.md`

## 摘要

在 `Window`、`DedicatedWorker` 與 `SharedWorker`（`self.indexedDB`）提供 W3C IndexedDB 3.0 核心 API（12 個 WebIDL 介面：`DOMStringList`、`IDBVersionChangeEvent`、`IDBKeyRange`、`IDBRequest`、`IDBOpenDBRequest`、`IDBFactory`、`IDBDatabase`、`IDBTransaction`、`IDBObjectStore`、`IDBIndex`、`IDBCursor` 與 `IDBCursorWithValue`）。設計採 **per-database SQLite 檔案**（決定 `0-1A`，重用 [crates/sql/src/lib.rs](../../crates/sql/src/lib.rs) 與 workspace 既有的 `sha2`）、**共用純資料鍵值／range／`keyPath` 模組置於 `protocol` 並新建獨立 Browser 側 `indexed_db` crate**（決定 `0-2A`，掛進 [crates/browser/src/storage_partition.rs](../../crates/browser/src/storage_partition.rs) 的背景儲存執行緒）、**僅對 JS 暴露（不擴充 `dom_wasm` WIT）、全程純 safe Rust（零新增 `unsafe`）、零新外部 crate**，並重用 [crates/dom_js/src/serialize.rs](../../crates/dom_js/src/serialize.rs) 的 `serialize_for_storage`／`deserialize_message` 與 `site::StorageKey` 分區（決定 `0-3A`）。全案分四階段落地，與 [RFC 0181](../0181-paint-cull-rect/README.md)（paint cull rect）無檔案重疊。

## 動機

machopo 目前已有持久化的 `localStorage`／`sessionStorage`（[crates/browser/src/dom_storage.rs](../../crates/browser/src/dom_storage.rs)）與 SQLite 封裝（[crates/sql/src/lib.rs](../../crates/sql/src/lib.rs)），但缺少 IndexedDB：

1. **真實網頁與前端生態需求**：離線狀態、結構化物件與二進位緩衝區快取、索引查詢、游標遍歷與 worker 端持久化儲存皆仰賴 `self.indexedDB`（`localStorage` 僅支援同步字串鍵值對且無法於 worker 使用）。
2. **既有底座齊全**：
   - [crates/sql/src/lib.rs](../../crates/sql/src/lib.rs) 已提供 `rusqlite`、in-memory 連線、`locking_mode=EXCLUSIVE`、`PRAGMA user_version` migration、`.corrupt` 損毀隔離與 `raze()`，可直接承擔交易原子性、`versionchange` rollback 與崩潰一致性。
   - [crates/browser/src/storage_partition.rs](../../crates/browser/src/storage_partition.rs) 與 [crates/browser/src/dom_storage.rs](../../crates/browser/src/dom_storage.rs) 已建立 per-profile 背景儲存執行緒、`ended` deadline shutdown、`StorageKey` 分區與 renderer 斷線清理（`Forget { renderer }`）模式。
   - [crates/dom_js/src/serialize.rs](../../crates/dom_js/src/serialize.rs) 已提供 V8 `ValueSerializer` 的 `serialize_for_storage` 與 `deserialize_message`。
3. **WPT 覆蓋**：原有 3 份受缺少 IndexedDB 影響的 WPT metadata（`tests/wpt/metadata/html/infrastructure/safe-passing-of-structured-data/shared-array-buffers/serialization-via-idb.any.js.ini`、`tests/wpt/metadata/workers/data-url.html.ini` 與 `tests/wpt/metadata/workers/data-url-shared.html.ini`）已隨實作完成全數通過並刪除，並於 `tests/wpt/include.txt` 納管 60 份上游 `IndexedDB/` 核心測試。

**目標**（決定 `0-3A`）：

- 在 `Window`、`DedicatedWorker` 與 `SharedWorker`（僅 JS）暴露 12 個 IndexedDB 核心介面與事件冒泡鏈（`IDBRequest` → `IDBTransaction` → `IDBDatabase`）。
- 提供符合規範的 key 總序（`number`、`date`、**UTF-16 code unit 序** `string`、`binary`、巢狀 `array`）、保序二進位編碼、`IDBKeyRange`、`keyPath` 語法驗證與取值、`autoIncrement` key generator 與 key injection。
- 跨 tab（含跨 process renderer）與 worker 共享同一 `(StorageKey, db_name)` 資料庫，正確處理 `open`／`deleteDatabase` 佇列、`versionchange`、`blocked`、`close()`、renderer 斷線中止、transaction 鎖排程（`readonly`／`readwrite`／`versionchange`）、`versionchange` rollback、`commit()`／`abort()` 與 event-loop microtask auto-commit 語意。
- 支援 `IDBObjectStore` 完整 CRUD（`put`/`add`/`delete`/`clear`/`get`/`getKey`/`getAll`/`getAllKeys`/`count`/`openCursor`/`openKeyCursor`）與 schema 變更（建／刪／改名），以及 `IDBIndex`（`unique`、`multiEntry`、既有資料回填、改名）與 `IDBCursor`／`IDBCursorWithValue`（`next`/`nextunique`/`prev`/`prevunique`、`advance`/`continue`/`continuePrimaryKey`/`update`/`delete`）。
- 沿用 `site::StorageKey` 分區；opaque origin（`file:`、`data:`、無 `allow-same-origin` 的 `sandbox` iframe）依規範拒擲 `SecurityError`；Browser 側對所有來自 renderer 的 key bytes、range、handle、名稱與單筆 IPC payload（上限 64 MiB）嚴格防禦且啟用無 panic clippy lints；零新增 `unsafe`、零新外部 crate。

**不在範圍內**（決定 `0-3A`，留給後續 RFC）：

- **`Blob`／`File`／`FileList`／`ImageData` 的 structured clone 與磁碟外部 blob 檔儲存／GC**：維持 `serialize_for_storage` 現行行為（丟 `DataCloneError`），避免在本 RFC 連動全站 `postMessage`／`structuredClone`／`history.pushState` 契約與既有 WPT 預期。
- **`durability: "relaxed"` 的磁碟同步分流**：IDL 接受並正確反映 `"default"`／`"strict"`／`"relaxed"`，底層統一走 `sql::Synchronous::Full`。
- **Per-origin quota／LRU eviction 與 `navigator.storage`**：本 RFC 僅守住 IPC 單筆 payload 上限（64 MiB）。
- **Cursor prefetch 批次快取**：先逐筆 IPC 確保語意單純正確，後續依量測需求再最佳化。
- **同一 DB 內非重疊 `readwrite` 交易的多連線併發**：先以 per-database 寫入序列排程（符合規範，不同 DB／不同 origin 完全互不阻塞）。
- **較新或周邊 API**：IndexedDB 3.0 `getAllRecords()`、Storage Buckets API、DevTools `IndexedDB` domain、`Clear-Site-Data` 整合。
- **`dom_wasm` 的 WIT 擴充**：僅對 JS 暴露。

**相關現況文件**：

- 已支援的 IndexedDB 核心與剩餘排除限制已記於 [docs/limitations.md](../../docs/limitations.md)「Bindings 和 DOM API」，`protocol::indexed_db` 與 Browser 側 `indexed_db` crate／路由架構已更新至 [docs/architecture.md](../../docs/architecture.md)，各段與最終驗證結果見 [progress.md](progress.md)。

## 設計概要

- **儲存與隔離（`0-1A`）**：
  - 磁碟 profile 在 `<profile>/IndexedDB/` 下維護一個輕量 `Catalog` SQLite 資料庫記錄 `(storage_key, db_name, version, file_id)` 供 `indexedDB.databases()` 列舉與檔案對應；每個 `(StorageKey, db_name)` 各自存成獨立的 SQLite 檔（以 SHA-256 對應安全檔名，避開 Windows 非法字元、大小寫不分衝突與路徑長度限制）。
  - In-memory profile 以 `HashMap<(StorageKey, String), sql::Database>` 為每個資料庫各自開啟獨立的 `:memory:` SQLite 連線。
  - 統一由掛載於 `StoragePartition` 的單一 `IndexedDbContext` 背景執行緒管理開啟中的資料庫，並對已無活躍連線／未決請求的檔案型連線設 LRU 上限（例如 64），避免耗盡檔案描述符；`deleteDatabase()` 於最後一條連線關閉後直接關檔並刪檔回收磁碟空間。
- **前後端切分（`0-2A`）**：
  - `protocol` 新增純資料 `indexed_db` 模組，提供 `IdbKey`、UTF-16 序保序編碼／解碼、`IdbKeyRange` 與 `keyPath` 語法解析／驗證，供 renderer 同步 API（`indexedDB.cmp`、`IDBKeyRange.*`、`keyPath` 檢查與 key 抽取編碼）與 Browser 側共同使用。
  - 新建獨立 workspace crate `indexed_db`（列入 `scripts/sanity.py` 的 `BROWSER_SIDE`，零新外部 crate），封裝 SQLite backing store、catalog、LRU、連線／`versionchange`／`blocked` 佇列、交易鎖排程與 `IndexedDbContext`；`crates/browser` 僅以薄膠水掛進 `StoragePartition` 與 `RenderProcessHost`。
- **Renderer 物件與事件迴圈**：
  - 在 `dom` 以 `GcObject` 存放各 IndexedDB 介面狀態並掛載於 `ExecutionContext`（進行中的請求與未結束的交易由 `ExecutionContext` 保活），透過 `EventTargetImpl` 支援 `IDBRequest` → `IDBTransaction` → `IDBDatabase` 冒泡路徑。
  - Value 序列化直接重用 `dom_js` 的 `serialize_for_storage` 與 `deserialize_message`；交易建立後的 auto-commit 停用點設於 `dom_js` 的 `perform_microtask_checkpoint()` 尾端，並於 `success`/`error` 回呼期間以 `dispatch_depth` 保護重新活化狀態（詳見第 2 節）。

## 詳細設計

### 1. 第 1 段：`protocol` 共用鍵值層與 `indexed_db` SQLite 儲存引擎（決定 `1-1A`、`1-2A`、`1-3A`、`1-4A`）

- 於 `crates/protocol/src/indexed_db.rs` 新增純資料與保序編解碼模組（零 closure／`serde(skip)`，啟用無 panic clippy lints）：
  - `IdbString(Vec<u16>)`：保留 lone surrogate 與內嵌 `\0`，採 UTF-16 code unit 序，提供無終止符保序編碼（`U+0000..=U+00FD` → 單 byte `0x01..=0xFE`；`U+00FE..=U+FFFF` → 3 bytes `[0xFF, hi, lo]`）。
  - `IdbKey` 與 `EncodedIdbKey`：type tag `0x00` 陣列結尾、`0x10` `Number`（拒 `NaN`，`-0.0 → +0.0`，IEEE 754 `f64` 符號翻轉 big-endian 8 bytes）、`0x20` `Date`（僅收 finite，同 `f64` 編碼）、`0x30` `String`（共用 `IdbString` 編碼後補 `0x00`）、`0x40` `Binary`（`0x00` 跳脫為 `0x00 0x01`，`0x00 0x00` 結尾）、`0x50` `Array`（元素接續後補 `0x00`）。陣列深度上限 `MAX_KEY_DEPTH = 2000`（對齊 Blink），encode／decode／`validate`／比較／`Drop` 皆採顯式迴圈避免爆 stack；解碼器嚴格拒絕非規範編碼、負零位元組、截斷與尾端多餘位元組。
  - `IdbKeyRange`（`unbounded`/`only`/`lower_bound`/`upper_bound`/`bound`/`validate`/`contains`）、`IdbKeyPath`（單字串／非空字串陣列語法驗證與二進位編碼）、`IdbTransactionMode`、`IdbCursorDirection` 與資料庫／store／index metadata 結構。
- 新建 workspace crate `crates/indexed_db`（開啟 `unwrap_used`、`expect_used`、`indexing_slicing`、`panic`、`unreachable` lints，加入 `scripts/sanity.py` 的 `BROWSER_SIDE`）：
  - **SQLite schema**（每庫 `PRAGMA user_version = 1`，固定 5 張表）：`db_meta`（單列 `id = 1`，含 `storage_key TEXT`、`name BLOB`、`version`、`next_store_id`、`next_index_id`）、`object_stores`（含 `next_key`，初始 `1`、耗盡哨兵 `2^53 + 1`）、`indexes`、`records(row_id INTEGER PRIMARY KEY, store_id, key, value, UNIQUE(store_id, key))`、`index_entries(index_id, store_id, is_unique, index_key, primary_key, record_row_id, PRIMARY KEY(index_id, index_key, primary_key)) WITHOUT ROWID` 搭配 partial unique index（`WHERE is_unique = 1`）與反向索引 `index_entries_by_record(record_row_id)`。單筆寫入／schema 變更／索引回填包在 SQLite `SAVEPOINT` 內，失敗時精確回滾該筆記錄、索引與 `next_key`。
  - **Catalog 與復原**：磁碟 profile 於 `<profile>/IndexedDB/` 以 `db-<sha256>.sqlite`（長度前綴 `(storage_key, encoded_db_name)`）扁平存放，每檔 `db_meta` 為唯一真相來源；`Catalog` SQLite（`databases(storage_key, name, version, filename) WITHOUT ROWID`）作為 `databases()` 快速索引，啟動時若為空且目錄已有 `db-*.sqlite` 則掃描自動重建。opaque `StorageKey`（`serialize() == None`）拒擲 `Security`；重用 `sql::Database` `.corrupt` 隔離與 `raze()`，`sql::Error::Newer` 絕不覆寫或刪檔而直接回 `Unknown`。
  - **連線佇列與交易排程**：每 DB 維護單一 FIFO `connection_queue`；升級或刪庫只對 `close_pending == false` 既有連線送 `VersionChange`，等全部 `ack_version_change`（或關連／`forget_client`）後若仍有未關閉連線則發一次 `Blocked`，全關後才啟動 `versionchange`（`old_version == 0` 且 abort 時刪檔）或刪庫（先 drop 句柄再刪檔與 `-journal`）。交易於 `begin_transaction` 建立當下按 FIFO 入列（保留 `scope`）；前段無寫入交易阻擋時連續 `readonly` 並行共享單一 SQLite `BEGIN DEFERRED` snapshot（`active_readonly_count`）；`readwrite`／`versionchange` 獨佔 `BEGIN IMMEDIATE`。
  - **CRUD／索引／游標引擎與背景服務**：提供完整 `create_object_store`/`delete_object_store`/`rename_object_store`、`create_index`（含既有記錄回填輸入）／`delete_index`/`rename_index`、`put`/`add`（含 `autoIncrement` 產生與外來數值鍵推進）／`delete`/`clear`/`get`/`get_key`/`get_all`/`get_all_keys`/`count`/`scan_store_records`（供 renderer 索引回填讀取）、以及四方向游標（`open_cursor`/`advance`/`continue_to`/`update`/`delete`，交易結束自動釋放）；`IndexedDbContext` 封裝單一背景執行緒、預設上限 `64` 的磁碟閒置連線 LRU（絕不淘汰 in-memory DB）、`forget_client` 與 `closed_by` deadline shutdown。

### 2. 第 2 段：IPC、連線與交易生命週期（決定 `2-1A`、`2-2A`、`2-3A`）

- 於 `crates/protocol/src/indexed_db.rs` 補入第 2 段 wire 訊息型別（`IdbSource`、`IdbHostRequest`、`IdbClientEvent`、`IdbWireError`、`IdbDurability`），並於 `RendererHostMsg`／`RendererMsg` 各新增單一封裝 variant（`IndexedDb`）。
- `StoragePartition` 持有 `IndexedDbHost`（內部封裝 `IndexedDbContext`［磁碟 profile 置於 `<profile>/IndexedDB/`，in-memory 為 `None`］與 `ClientId` 路由表），於 `StoragePartition::close()` 依 `deadline` 一併關閉等待。
- `RenderProcessHost::IoThreadHost` 直接驗證並轉送 `RendererHostMsg::IndexedDb` 至背景執行緒（不繞經 UI thread）：wire 訊息不帶 `StorageKey`，由 `loaders` 與 `lookup_worker` 查出權威 `LoaderParams.storage_key`，並為每個 `ExecutionContext`（`Document { loader, scope_id }` 或 `Worker(WorkerToken)`）各自配發 Browser 端單調 `ClientId`（同 `scope_id` 企圖改綁不同 `loader` 視為 `BadMessage`；已移除的 `loader`/`worker` 對晚到 factory 請求回 `Abort`）。文件卸載送 `ForgetScope(scope_id)`，worker 終止於 Browser 反註冊點直接 `forget_client`，renderer 斷線一次清理其名下全部 `ClientId`。
- Renderer 端於 `task_queue::RendererSender::send` 與跨行程接收端將 `worker: Some(worker)` 直接 `post_to_worker` 繞過主執行緒；`Window`（主執行緒）與 `DedicatedWorker`／`SharedWorker` 各自經 `GlobalHost` 收發 IndexedDB 訊息。
- 新增 `DOMStringList`、`IDBVersionChangeEvent`、`IDBKeyRange`（含完整 JS ↔ `IdbKey` 雙向轉換與 raw UTF-16 `IdbString` 支援）、`IDBRequest`、`IDBOpenDBRequest`、`IDBFactory`（`self.indexedDB` 於 opaque origin 維持存在，`open()`／`deleteDatabase()` 同步擲 `SecurityError`，`databases()` 回傳 rejected `Promise(SecurityError)`，Browser 側仍二次強制拒絕）、`IDBDatabase` 與 `IDBTransaction`（`commit()`、`abort()`、`durability` 字串反映、事件冒泡鏈 `IDBRequest → IDBTransaction → IDBDatabase`、listener 未捕獲例外或未 `preventDefault()` 的 `error` 事件自動 abort）。
- 於 `dom_js` 的 `perform_microtask_checkpoint()`（主執行緒與 worker 兩處）排空微任務之後呼叫 `deactivate_pending_transactions()`（派發期間以 `dispatch_depth` 保護當前交易不誤關）；GC 保活比照 `xhr` 掛載惰性 `IdbContextData`（`ExecutionContext::indexed_db`）。

### 3. 第 3 段：`IDBObjectStore` CRUD 與 schema 操作（決定 `3-1A`、`3-2A`）

- `IdbDatabaseMetadata` 補上 `next_store_id: i64` 與 `next_index_id: i64`（直接來自 `db_meta`），`TxOp::CreateObjectStore` 改由呼叫端帶入 `store_id: i64`（Browser 側嚴格驗證 `store_id >= self.next_store_id`、無重複與無 `i64` 溢位後寫入並推進 `next_store_id = store_id + 1`）。
- Wire 層於 `crates/protocol/src/indexed_db.rs` 新增 `IdbWireRecord`、`IdbWireOp`（`CreateObjectStore`、`DeleteObjectStore`、`RenameObjectStore`、`Put`、`Delete`、`Clear`、`Get`、`GetKey`、`GetAll`、`GetAllKeys`、`Count`）、`IdbWireOpResult`（所有值 payload 皆採 `BigBuffer`），並於 `IdbHostRequest`／`IdbClientEvent` 各新增單一封裝變體 `SubmitOp` 與 `OpResult`；`crates/browser/src/indexed_db.rs` 驗證名稱、`keyPath`、key bytes、range 與 64 MiB payload 上限（`getAll`／`getAllKeys` 總位元組亦受 64 MiB 上限約束，超限回 `PayloadTooLarge`）。
- `IDBDatabase` 補上 `createObjectStore(name, options)` 與 `deleteObjectStore(name)`；`IDBTransaction` 補上 `objectStore(name)`（per-transaction 實例快取確保同一交易同 store 回傳同一 `IDBObjectStore` 實例，並供 `versionchange` abort 時立即同步回復 `db.version`、`db.objectStoreNames`、`tx.objectStoreNames` 以及既有／新建 store handle 的名稱與 `deleted` 狀態：既有 store 還原為升級前名稱、本次升級新建的 store 保留最後指定名稱）。
- 新增 `[Exposed=(Window,Worker)] interface IDBObjectStore`（`name`［可於活躍 `versionchange` 內改名］、`keyPath`［陣列快取維持同實例］、`indexNames`、`transaction`、`autoIncrement`、`put`、`add`、`delete`、`clear`、`get`、`getKey`、`getAll`、`getAllKeys`、`count`），並將 `IDBRequest.source` 連回對應 `IDBObjectStore`；`request.result` 首次反序列化／解碼後快取於 `result_edge`。
- `put`／`add` 嚴格先驗證 store 未刪除、交易為 `Active`、模式非 `readonly`、inline／out-of-line key 規則與顯式 key 合法性，再呼叫 `serialize_for_storage(value)`；若 store 具 `keyPath` 或活著的 index，於 `dom_js` 以 `deserialize_message` 還原乾淨副本執行 `evaluate_key_path`（支援 `String.length` 與 `Array.length`，確保 getter 只呼叫一次且絕不改動原物件）。具 inline `keyPath` 且 `autoIncrement = true` 缺鍵時同步執行 `can_inject_key_into_value` 驗證（不可注入即同步擲 `DataError`）並送 `key: None` 給 Browser 產生主鍵；`get`／`getAll`／`cursor.value` 僅於 `auto_increment && key_path.is_some()` 的 store 併回 `primary_key`，renderer 反序列化後若該路徑無有效鍵值再注入。
- `OpResult` 派發 `success`／`error`（`error` 可冒泡且可取消）時僅於交易仍為 `Inactive` 時暫時重新活化為 `Active`，未 `preventDefault()` 的 `error` 事件以該請求的錯誤中止交易（未捕獲 listener 例外於交易尚未進入顯式 `commit()` 的 `Committing` 狀態時以 `AbortError` 中止），交易中止時依 FIFO 順序以 `AbortError` 結算所有未決請求後再派發交易 `abort` 事件（`IDBOpenDBRequest` 與交易的連結於取消登記一般交易請求之後才清除，確保 abort `error` 事件可冒泡至 `IDBDatabase`）。顯式 `transaction.commit()` 若仍有未決請求或回填在途，會延後送出 `CommitTransaction` 直到排空，使在途未取消的 `error` 事件仍可依規範中止交易。

### 4. 第 4 段：`IDBIndex`、`IDBCursor`、示範與 WPT 收斂（決定 `4-1A`、`4-2A`、`4-3A`）

- **索引同步配號、既有資料回填 barrier 與 `autoIncrement` placeholder（`4-1A`）**：
  - 比照 `3-2A`，`IDBObjectStore.createIndex` 於獨佔 `versionchange` 交易內由 renderer 直接從 `db.next_index_id` 遞增配出正式 `index_id` 送進 `IdbWireOp::CreateIndex`（Browser 側嚴格驗證 `index_id >= self.next_index_id`、無重複且無 `i64` 溢位後推進 `db_meta.next_index_id = index_id + 1`）。
  - 若該 object store 是於本次 `versionchange` 新建且尚未送出任何寫入（`has_writes == false`），直接略過回填（0 次額外 IPC）；否則立即送出內部 `ScanStoreRecords { store_id }`（`store.rs` 同樣套用 64 MiB 總位元組上限）。`IndexedDbEngine` 於 `versionchange` 交易完成 `ScanStoreRecords` 回傳 `Records` 時設下 `awaiting_backfill` barrier，暫停排空後續 `queued_ops` 與 `commit_requested`，直到 renderer 逐筆反序列化（若 `auto_increment && key_path.is_some()` 先補注 `primary_key`）、依規範抽取並去重索引鍵（缺鍵或非法鍵值靜默略過），再回送內部 `PopulateIndex { store_id, index_id, entries }`。Browser 繞過暫停佇列優先執行 `PopulateIndex` 後解除 barrier（若 `unique: true` 命中重複鍵或發生錯誤則以該錯誤中止整個 `versionchange` 交易）。
  - Wire 層以 `IdbWireIndexKey`（`Exact(EncodedIdbKey)`、`GeneratedPrimaryKey`、`Array(Vec<IdbWireIndexKey>)`，Browser 側採顯式迴圈驗證深度上限 `MAX_KEY_DEPTH` 與總位元組上限）表達 `put`/`add` 缺 inline key（`key: None`）時指向待產生主鍵的索引路徑片段，涵蓋單鍵（`'id'`）、`multiEntry` 與複合鍵（`['id', 'tag']`），由 SQLite 產生主鍵後原地展開、編碼、去重並寫入 `index_entries`，零額外 IPC 往返。
- **伺服器端游標生命週期與介面契約（`4-2A`）**：
  - 重用既有 `TxState.cursors: HashMap<CursorId, CursorState>` 逐筆 live IPC（無 prefetch）；`CursorId` 由 renderer 單調配發，耗盡回傳 `None` 時立即自 `tx.cursors` 移除，其餘游標隨交易 `commit`/`abort`/`forget_client` 釋放。`store.rs::open_cursor` 加入每交易防禦上限 `MAX_CURSORS_PER_TRANSACTION = 1_024`（超限回 `IdbError::Unknown`）。
  - 新增 `IDBIndex`（per-`IDBObjectStore` 實例快取、`name` 可於活躍 `versionchange` 改名並納入 `revert_upgrade_metadata` 同步回復［既有 index 還原原名、本次升級新建 index 保留最後指定名稱］、`keyPath` 快取、`unique`/`multiEntry`、`get`/`getKey`/`getAll`/`getAllKeys`/`count`/`openCursor`/`openKeyCursor`）、`IDBCursor` 與 `IDBCursorWithValue : IDBCursor`（四方向 `next`/`nextunique`/`prev`/`prevunique`、`advance`/`continue`/`continuePrimaryKey`/`update`/`delete`；同一迭代重用同一 `IDBRequest` 與游標 JS 實例並以 `got_value` 防止重入，耗盡時 `request.result` 為 `null`，`cursor.value` 支援惰性主鍵注入，`advance(0)` 同步擲 `TypeError`）。
- **示範、情境與 WPT 收斂（`4-3A`）**：
  - 已於 `resources/demo.html`（`about:demo`）新增 `#idb-demo` 英文互動示範區塊，並補上 `tests/scenarios/indexed-db.txt` 與 `tests/scenarios/pages/indexed-db.html` headless 情境測試。
  - 已刪除既有 3 份過時 `.ini`（`serialization-via-idb.any.js.ini`、`workers/data-url.html.ini`、`workers/data-url-shared.html.ini`），並於 `tests/wpt/include.txt` 納管 60 份上游 `IndexedDB/` 核心 WPT（於 `tests/wpt/metadata/IndexedDB/` 停用無 Service Worker 的 `.any.serviceworker.html` 變體，僅對 2 份測試中複製 `Blob` 的 3 項子測項標記 `expected: FAIL`；原擬納入之 `idb-explicit-commit.any.js` 因其中一項仰賴同 DB 非重疊 store 與開啟中 `readwrite` 並行而改納 `idb-explicit-commit-throw.any.js`）。
  - 已更新 `docs/limitations.md`、`docs/architecture.md`、`docs/test-gaps.md`、`tests/wpt/README.md` 與 `crates/indexed_db/README.md`，並於記錄完所有突變測試結果後刪除暫存的 `mutate-stage1.toml`–`mutate-stage4.toml`。

### 測試

- **第 1 段**：`protocol` 與 `indexed_db` 的單元／整合測試（key 總序含 `-0.0`/`+0.0`/`Infinity` 與 UTF-16 surrogate pair 順序、編解碼 round-trip 與惡意截斷輸入防禦、`IdbKeyRange`、`keyPath`、CRUD 與 `unique`/`multiEntry`/cursor 查詢、`versionchange` rollback、`blocked` 佇列、跨重開持久化、閒置 LRU 回收、損毀檔隔離），加上 mutation test。
- **第 2–4 段**：`shell` 端對端整合測試（跨 tab／跨 process `versionchange` 與 `blocked`、`DedicatedWorker`／`SharedWorker` 共用、renderer 斷線中止、auto-commit 時序、CRUD + `autoIncrement` + key injection、index 回填與 cursor 四方向操作、opaque origin 擲 `SecurityError`）、每段對應 mutation test、`about:demo` 與情境測試、既有 `.ini` 收斂與上游 `IndexedDB/` WPT 納管。
- 因第 2–4 段新增多個 `GcObject` 型別，merge 回 `main` 後需於 GitHub Actions 手動觸發 `gc.yml`。完整驗收數據、WPT 摘要與突變測試結果見 [progress.md](progress.md)。

### 分階段

1. **第 1 段**：`protocol` 共用鍵值層 ＋ 獨立 `indexed_db` SQLite 儲存引擎與鎖排程（純 Rust，不暴露半套網頁 API，可先獨立 merge）。
2. **第 2 段**：IPC、`StoragePartition`／worker 路由，與 `DOMStringList`／`IDBVersionChangeEvent`／`IDBKeyRange`／`IDBRequest`／`IDBOpenDBRequest`／`IDBFactory`／`IDBDatabase`／`IDBTransaction`。
3. **第 3 段**：`IDBObjectStore` 完整 CRUD、`autoIncrement`／key injection 與 store schema 操作。
4. **第 4 段**：`IDBIndex`、`IDBCursor`／`IDBCursorWithValue`、`about:demo`／情境測試、WPT 納管與文件定稿。

- **踩過的坑（實測修正記錄）**：
  - `IDBKeyRange.lowerBound()`／`upperBound()` 缺省邊界的 `upperOpen`／`lowerOpen` 須回傳 `true`；`new IDBVersionChangeEvent` 的 `newVersion: null` 不能走一般 `Option<f64>` 轉型成 `0`（改由 `DictFront::dict_nullable_number` 保留 `null` 且維持 getter 單次求值）。
  - `IDBDatabase.deleteObjectStore()` 須立即清空該 store handle 的 `index_names`，使刪除當下讀取 `store.indexNames` 為空。
  - `settle_transaction` 清除 `IDBOpenDBRequest` 交易連結須晚於取消登記一般交易請求，否則 abort 派發的請求 `error` 事件無法冒泡到 `IDBDatabase`。
  - 顯式 `transaction.commit()` 在仍有未決請求或回填時須延後送出 `CommitTransaction`；且交易進入 `Committing` 後，後續 callback 拋出的例外不得中止交易，但未取消的請求 `error` 事件仍須中止交易。

## 缺點

- **新增內部 workspace crate 與大量 `GcObject`**：`Cargo.lock` 會增加內部 `indexed_db` package 記錄（無外部相依變動），DOM GC heap 會新增多個 IndexedDB 型別（merge 後需跑 `gc.yml`）。
- **磁碟檔數量與 catalog 同步**：per-database SQLite 檔比單檔方案多一層 `Catalog` 對應與閒置連線 LRU 管理。
- **同 DB 非重疊 `readwrite` 先採序列排程**：單連線下同一 DB 同時操作兩個不重疊 objectStore 的寫入交易會依序執行而非並行（符合規範，不同 DB 不受影響）。
- **初版不支援存入 `Blob`／`File`**：沿用 `serialize_for_storage` 限制，待後續獨立 RFC 補齊外部 blob 儲存與 GC。

## 理由和其他做法

- **為什麼選 per-database SQLite（`0-1A`）而非全 profile 單檔（`0-1B`）或自訂 WAL（`0-1C`）？**：SQLite 單連線無法任意交錯 commit／rollback 兩筆獨立交易，`0-1B` 會造成跨站寫入互鎖或被迫手刻記憶體 MVCC overlay 且刪庫不釋放空間；`0-1C` 需從零重造持久化與崩潰恢復。`0-1A` 直接復用 SQLite 原子交易、天然隔離不同 DB 與損毀檔案，且刪庫即回收空間。
- **為什麼將儲存引擎拆成獨立 `indexed_db` crate（`0-2A`）而非塞進 `crates/browser`（`0-2B`）或拆成兩個 crate（`0-2C`）？**：`0-2A` 在編譯期隔離儲存引擎與 UI/`WebContents`，並讓純 Rust 測試與 mutation test 維持秒級回饋；共用鍵值結構放入既有的 `protocol` 即可，無需 `0-2C` 的雙 crate 樣板。
- **為什麼將 `Blob`／`File` 排除在核心 RFC 外（`0-3A` vs `0-3B`）且保留 worker／`databases()`／`commit()`（`0-3A` vs `0-3C`）？**：`0-3B` 必須改動全站 `serialize.rs` 並引發既有序列化測試與日後外部檔 migration 成本；`0-3C` 省下的接線很少，卻會讓大量 `.any.js` worker 測項失效。

## 先例

- **Chromium**：前後端共用型別位於 `third_party/blink/public/common/indexeddb/`，儲存服務位於 `content/browser/indexed_db/`；新一代 `instance/sqlite/` 後端同樣採 per-database SQLite 檔案以簡化 transactional DDL rollback 與磁碟空間回收，並將外部 blob 儲存、quota manager、DevTools agent 與 cursor prefetch 分離為獨立元件／層級。
- **與 Chromium 刻意不同的地方**：
  - 核心階段統一使用 `sql::Database` 預設 `Synchronous::Full`（暫不對 `durability: "relaxed"` 分流），且同一 DB 內先以單一 SQLite 連線序列化排程。
  - Cursor 先採逐筆請求而不實作 prefetch 批次緩衝。

## 已決定的事項

2026-12-09（使用者確認）：

1. **拆分為「核心 RFC + 後續進階 RFC」（方案 A）**：IndexedDB 核心以本 RFC 分 4 段落地，`Blob`/`File` 外部檔案儲存與 GC、quota／eviction、cursor prefetch 與長尾 API 留待後續 RFC，避免單份 RFC 戰線過長。
2. **`0-1A`（儲存後端布局）**：採每個 `(StorageKey, db_name)` 獨立 SQLite 檔案（磁碟 profile 置於 `<profile>/IndexedDB/` 搭配 `Catalog` SQLite 與 SHA-256 檔名，閒置無活躍連線設 LRU 上限；in-memory profile 各開獨立 `:memory:` 連線），由 `StoragePartition` 下的背景執行緒管理。不選 `0-1B`（全 profile 單檔導致跨站寫入互鎖或被迫手刻 MVCC overlay）與 `0-1C`（自訂 WAL 重造輪子）。
3. **`0-2A`（模組與 crate 落點）**：共用純資料鍵值／UTF-16 保序編碼／`IdbKeyRange`／`keyPath` 模組放於 `protocol`；Browser 側 SQLite backing store、排程器與 `IndexedDbContext` 新建獨立 workspace crate `indexed_db`（零新外部 crate、開啟無 panic clippy lints、列入 `scripts/sanity.py` 的 `BROWSER_SIDE`），`crates/browser` 僅保留薄膠水。不選 `0-2B`（放進 `crates/browser` 拖慢重編與突變測試且邊界較鬆）與 `0-2C`（過度拆成兩個新 crate）。
4. **`0-3A`（核心範圍邊界與 4 段切分）**：涵蓋 `Window`／`DedicatedWorker`／`SharedWorker`（僅 JS）、12 個核心 WebIDL 介面（含 `indexedDB.databases()` 與 `transaction.commit()`）、`serialize_for_storage` 純 JS 值 + `DOMException`、`site::StorageKey` 分區（opaque origin 擲 `SecurityError`）與單筆 IPC payload 上限（64 MiB）；排除 `Blob`/`File`/`FileList`/`ImageData` 序列化與外部 blob GC、`durability: "relaxed"` 磁碟同步分流、quota／eviction、cursor prefetch、同 DB 非重疊 `readwrite` 多連線併發、`getAllRecords()`、Storage Buckets、DevTools `IndexedDB` domain 與 `dom_wasm` WIT 擴充。不選 `0-3B`（內嵌 blob 波及全站 `serialize.rs` 與日後 migration）與 `0-3C`（割捨 worker／`databases()`／`commit()` 得不償失）。
5. **`1-1A`（UTF-16 保序鍵編碼與巢狀深度上限）**：`IdbKey::String` 採 `IdbString(Vec<u16>)`（只限 IndexedDB 模組內，不動全站 `DomString`，保留 lone surrogate 與 UTF-16 code unit 序），搭配極簡 self-delimiting 保序二進位編碼存入 SQLite `BLOB`（直接使用原生 `BINARY` `memcmp`，ASCII／Latin-1 `U+0000..=U+00FD` 僅 1 byte），陣列巢狀深度上限 `2000`（對齊 Blink），encode／decode／`validate`／比較／`Drop` 全採顯式迴圈。不選 `1-1A'`（`String` 會把 lone surrogate 轉成 `U+FFFD`）、`1-1B`（自訂 SQLite collation 每次比較跨 FFI 且不利外部工具讀寫）與 `1-1C`（UTF-8 位元組序違反規範，連合法 Unicode 如 `U+1D11E` 與 `U+FFFD` 都會排反）。
6. **`1-2A`（單庫 SQLite schema，含 `row_id`）**：每庫固定 5 張表（`db_meta`、`object_stores`、`indexes`、`records`、`index_entries`），以單調遞增不重用的 `i64` `store_id`／`index_id` 關聯、名稱共用 `1-1A` UTF-16 保序 `BLOB`、`records` 保留整數 `row_id INTEGER PRIMARY KEY` 並搭配 `index_entries_by_record(record_row_id)`（對齊 Chromium、避免大複合 primary key 於反向索引重複複製，並預留給未來 `Blob`/`File` 外部儲存的 `blob_references` 免重建表）、`unique` 索引以 partial unique index（`WHERE is_unique = 1`）原子把關、`autoIncrement` `next_key` 存於 `object_stores` 並以單筆 SQLite `SAVEPOINT` 確保請求失敗加 `preventDefault()` 時連同索引與 `next_key` 一併回滾。不選 `1-2A` 無 `row_id` 版（未來加 `Blob` 參照需搬移 `WITHOUT ROWID` 表）、`1-2B`（動態 `CREATE TABLE` 破壞 prepared statement cache 且增加 DDL 複雜度）與 `1-2C`（無反向索引導致刪除／覆寫退化或往返 renderer 重算）。
7. **`1-3A`（交易鎖排程與 `open`/`deleteDatabase` 佇列）**：交易於 `begin_transaction` 建立當下按 FIFO 入列（保留 `scope`）；前段無寫入交易阻擋時連續 `readonly` 並行共享單一 SQLite `BEGIN DEFERRED` snapshot（`active_readonly_count`，避免雙 `readonly` 交錯保活測試 deadlock）；因 SQLite 單庫為 single-writer，`readwrite`／`versionchange` 獨佔 `BEGIN IMMEDIATE` 且寫入排隊後採 FIFO 防飢餓；`open`／`deleteDatabase` 共用每庫 FIFO `connection_queue`，對 `close_pending == false` 既有連線發送 `VersionChange` 並等待顯式 `ack_version_change`（或關連／`forget_renderer`）後若仍有未關閉連線才發一次 `Blocked`。不選 `1-3B`（全序列連 `readonly` 都互擋會直接卡死上游雙 `readonly` 並行 WPT）與 `1-3C`（在 SQLite 上實作 per-transaction staging overlay 複雜度過高且留待後續 RFC）。
8. **`1-4A`（`Catalog`、檔名雜湊、損毀復原與閒置 LRU）**：磁碟檔以長度前綴 `(storage_key, encoded_db_name)` 的 SHA-256 決定性命名為 `db-<hex>.sqlite`，每檔 `db_meta` 併存 `storage_key` 作為唯一真相來源，`Catalog` SQLite 僅作 `databases()` 可重建索引（缺失或被 `.corrupt` 隔離為空時掃描目錄下 `db-*.sqlite` 自動重建）；opaque `StorageKey` 拒擲 `Security`；重用 `sql::Database` 的 `.corrupt` 隔離與 `raze()`，遇到 `sql::Error::Newer` 絕不覆寫或刪檔直接回 `Unknown`；閒置磁碟連線 LRU 預設上限 `64`（可於測試注入較小上限），僅淘汰無連線／無佇列／無交易條目，絕不淘汰 in-memory DB。不選 `1-4B`（遞增序號檔名失去決定性定位且 `Catalog` 壞損即失聯）與 `1-4C`（無 `Catalog` 每次 `databases()` 掃目錄全開 SQLite）。
9. **`2-1A`（IPC 訊息與 `RenderProcessHost` 路由）**：於 `RendererHostMsg`／`RendererMsg` 各新增 1 個封裝 variant（`IndexedDb`），由 `IoThreadHost` 直接驗證並轉送至 `StoragePartition` 的 `IndexedDbContext` 背景執行緒（不繞經 Browser UI thread），worker 回應比照 `ResourceResponse` 直接 `post_to_worker` 繞過 renderer main thread；第 2 段僅加入本段所需 wire 變體，不留未接線死協定，延續 `BigBuffer` 承載二進位欄位。不選 `2-1B`（經 UI thread 增加跳轉且不利 `SharedWorker`）與 `2-1C`（為每個 `ExecutionContext` 動態建 OS IPC 通道成本過高）。
10. **`2-2A`（`StorageKey` 授權與 `ClientId` 清理粒度）**：wire 訊息不帶 `StorageKey`，僅帶 `IdbSource`（`Document { loader, scope_id }` 或 `Worker(WorkerToken)`），`IoThreadHost` 重用 `loaders` 與 `lookup_worker` 取得權威 `LoaderParams.storage_key`（一次覆蓋 `Window`、`DedicatedWorker`、`SharedWorker`），並為每個 `ExecutionContext` 配置 Browser 端單調 `ClientId`（同 `scope_id` 改綁 `loader` 視為 `BadMessage`；已撤銷 `loader`/`worker` 對晚到 factory 請求回 `Abort`）；opaque origin 採雙層守門（renderer 側依 WPT 同步對 `open()`／`deleteDatabase()` 擲 `SecurityError`、`databases()` 回傳 rejected `Promise`，Browser 側仍以 `serialize() == None` 強制拒絕）。不選 `2-2B`（全行程共用單一 `ClientId` 無法於單頁導覽或 `worker.terminate()` 獨立原子清理）與 `2-2C`（信任 renderer 自報 `StorageKey` 僅核對 `ProcessLock` 粒度過粗）。
11. **`2-3A`（Microtask auto-commit 與 GC 保活掛勾點）**：在 `dom_js` 主執行緒與 worker 的 `perform_microtask_checkpoint()` 排空微任務之後呼叫 `deactivate_pending_transactions()`，事件派發期間以 `dispatch_depth` 保護外層正在派發的交易，對齊 WPT `transaction-deactivation-timing.any.js` 語意且零新增 `rusty_v8`／`elise` 改動；GC 保活比照 `xhr` 在 `dom::ExecutionContext` 掛載惰性 `IndexedDbState`（`elise` `Member` 追蹤）。不選 `2-3B`（建立交易時排入普通 FIFO microtask 會早於下一行 `Promise.then` 誤關交易）與 `2-3C`（延後至 macrotask 尾端 `after_task` 會使前一個 listener 新建的交易洩漏至下一個 listener）。
12. **`3-1A`（`keyPath` 抽取、`autoIncrement` key injection 與序列化時機）**：`put`/`add` 通過同步前置檢核後先執行 `StructuredSerializeForStorage(value)`；僅在 store 具 `keyPath`（或第 4 段有 index）時反序列化乾淨副本做 `keyPath` 抽取（確保 getter 僅呼叫一次、免疫 Proxy 副作用且不改動呼叫端原物件）；inline `keyPath` 且 `autoIncrement = true` 缺鍵時同步執行 `can_inject` 檢查並送 `key: None` 給 Browser 端 SQLite 原子配號；讀取端（`get`／`getAll`／第 4 段 `cursor.value`）僅對 `auto_increment && key_path.is_some()` 的 store 併回 `primary_key`，由 renderer 反序列化後若該路徑無有效鍵值再注入（對齊 Chromium `IDBValueWrapper`／`InjectIDBKeyIntoV8Value`，不改 SQLite schema）。不選 `3-1B`（同步或兩段非同步 IPC 預取 `next_key` 會阻塞主執行緒或打亂 FIFO／產生空洞）與 `3-1C`（在無 sandbox 的 Browser 側改寫 V8 serialized bytes 風險高且破壞引擎無關邊界）。
13. **`3-2A`（`createObjectStore` 同步 `store_id` 配號與 `versionchange` abort snapshot 回復）**：於 `IdbDatabaseMetadata` 補帶 `next_store_id` 與 `next_index_id`（取自既有 `db_meta`），利用 `versionchange` 獨佔資料庫的特性由 renderer 同步遞增配出正式 `store_id` 送進 `TxOp::CreateObjectStore`（Browser 側仍嚴格驗證 `store_id >= self.next_store_id` 且無溢位／重複後推進 `next_store_id = store_id + 1`，對齊 Chromium `max_object_store_id`），並於進入 `upgradeneeded` 時快照 `(old_version, next_store_id, next_index_id, stores)`，於交易中止（含 `transaction.abort()` 同步返回前）立即還原 `db`、`tx` 與既有關聯 `IDBObjectStore` 的 metadata（既有 store 回復原名、該次升級新建 store 保留最後指定名稱）。不選 `3-2B`（負數臨時 ID 映射表增加每筆 op 轉譯狀態）與 `3-2C`（同步 IPC 配號阻塞主執行緒）。
14. **`4-1A`（`createIndex` 同步 `index_id` 配號、非同步回填 barrier 與 `autoIncrement` 索引鍵 placeholder）**：比照 `3-2A` 由 renderer 從 `db.next_index_id` 同步配出 `index_id`（Browser 側嚴格檢查 `index_id >= self.next_index_id`、無重複且無 `i64` 溢位）；本次升級新建且尚無寫入的 store 直接略過回填，其餘送出內部 `ScanStoreRecords`，由 `IndexedDbEngine` 的 `awaiting_backfill` barrier 暫停該 `versionchange` 交易後續佇列與 commit 直到 renderer 反序列化抽取鍵值並回傳 `PopulateIndex`（若失敗則中止升級交易）；`put`/`add` 具 `autoIncrement` 缺 inline key（`key: None`）時以 `IdbWireIndexKey::GeneratedPrimaryKey`（支援巢狀 `Array` 與顯式深度檢查）由 SQLite 產生主鍵後原地展開、編碼並去重，零額外往返。不選 `4-1B`（renderer 端全量快取既有記錄或阻塞同步掃描）與 `4-1C`（先等主鍵回傳再發第二趟補寫索引，增加往返且難以維持單筆 `SAVEPOINT` 原子性）。
15. **`4-2A`（游標伺服器端狀態生命週期與每交易上限）**：重用既有 `TxState.cursors` 逐筆 live IPC（無 prefetch，對齊 `0-3A`），`CursorId` 由 renderer 單調配發，耗盡回傳 `None` 即時移除，其餘隨交易結束或 `forget_client` 釋放，並於 `store.rs::open_cursor` 加入防禦上限 `MAX_CURSORS_PER_TRANSACTION = 1_024`；renderer 端於迭代期間重用同一 `IDBRequest` 與游標 JS 實例並以 `got_value` 閘門防重入。不選 `4-2B`（在本次 RFC 提前加入 prefetch 批次緩衝增加失效與 live visibility 複雜度）與 `4-2C`（無上限允許惡意 renderer 無限累積游標狀態）。
16. **`4-3A`（既有 `.ini` 收斂與上游 `IndexedDB/` 核心 WPT 納管）**：收斂既有 3 份受缺少 IndexedDB 影響的 `.ini` 檔，並在 `tests/wpt/include.txt` 納管精選核心上游 `IndexedDB/` WPT（約 40–60 檔，略過超出核心範圍的 `blob`/`file` 與 `getAllRecords`），本機實跑修正真實規範缺陷。不選 `4-3B`（一口氣全量納管 231 檔導致大量非核心長尾預期與 CI 時長暴增）與 `4-3C`（僅留 `shell` 整合測試不納管上游 `IndexedDB/` WPT）。

## 待決定

無。

## 之後的可能

- `Blob`／`File`／`FileList`／`ImageData` 的 `[Serializable]` 與 IndexedDB 磁碟外部 blob 檔參照計數與回收。
- Per-origin quota／eviction 與 `navigator.storage`。
- 單一 DB 切換 WAL 並開副讀連線讓不重疊 `readonly` 與單筆 `readwrite` 並行，或以 per-transaction staging overlay 支援非重疊 `readwrite` 交錯排程，以及 `durability: "relaxed"` 分流。
- Cursor prefetch 批次快取以降低大量列舉時的 IPC 往返。
- IndexedDB 3.0 `getAllRecords()`、Storage Buckets、`Clear-Site-Data` 與 DevTools `IndexedDB` domain。
