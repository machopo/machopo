# `indexed_db`

Browser 側的 IndexedDB 儲存引擎、連線佇列、交易鎖排程與背景服務執行緒（對應 Chromium 的 `content/browser/indexed_db/`）。

## 布局與不變量

- **Per-database SQLite 檔案**：磁碟 profile 於 `<profile>/IndexedDB/` 以長度前綴 `(storage_key, encoded_db_name)` 的 SHA-256 決定性命名為 `db-<64位小寫hex>.sqlite`（重用 `sql::Database`，`locking_mode = EXCLUSIVE`、`journal_mode = TRUNCATE`、`Synchronous::Full`）；in-memory profile（`dir = None`）為每個資料庫開啟獨立的 `:memory:` 連線。
- **固定 5 張表 schema**（`PRAGMA user_version = 1`）：`db_meta`（單列 `id = 1`，存 `storage_key`、`name`、`version`、`next_store_id`、`next_index_id`）、`object_stores`（含 `autoIncrement` 現值 `next_key`，初始 `1`、耗盡哨兵 `2^53 + 1`）、`indexes`、`records(row_id INTEGER PRIMARY KEY, store_id, key, value, UNIQUE(store_id, key))` 與 `index_entries(index_id, store_id, is_unique, index_key, primary_key, record_row_id, PRIMARY KEY(index_id, index_key, primary_key)) WITHOUT ROWID`（搭配 `WHERE is_unique = 1` partial unique index 與反向索引 `index_entries_by_record(record_row_id)`）。
- **UTF-16 保序鍵與名稱**：共用 `protocol::indexed_db` 的 `IdbString`、`EncodedIdbKey`、`IdbKeyRange` 與 `IdbKeyPath`；名稱與鍵值皆以保序二進位 `BLOB` 儲存，保留 lone surrogate 與內嵌 `\0`，排序直接沿用 SQLite 原生 `BINARY` 比較。
- **不透明 payload 與同步 ID／索引鍵**：`value` 為已序列化的原始位元組（單筆與批次讀取 `get_all`／`get_all_records`／`get_all_keys`／`scan_store_records` 上限皆為 64 MiB，超限回 `IdbError::PayloadTooLarge`），本 crate 不相依 V8，亦不反序列化 JS 物件。`CreateObjectStore` 與 `CreateIndex` 由呼叫端於獨佔 `versionchange` 交易內同步配出 `store_id`／`index_id`，本 crate 嚴格驗證其大於等於 `next_store_id`／`next_index_id`、全庫不重複且無 `i64` 溢位後才寫入並推進計數器。`put`／`add` 透過 `IdbWireIndexKey`（含 `Exact`、`GeneratedPrimaryKey` 與巢狀 `Array`）傳入已抽好的索引鍵，當 `autoIncrement` 產生 inline 主鍵時於 SQLite 端原地展開、編碼、去重並以 `SAVEPOINT idb_op` 及 partial unique index 原子把關（顯式傳入主鍵時拒絕 `GeneratedPrimaryKey`）。
- **索引回填 barrier 與游標上限**：`versionchange` 交易執行 `ScanStoreRecords` 成功後，`IndexedDbEngine` 會設下 `awaiting_backfill` barrier，暫停後續 `queued_ops` 與 `commit_requested`，僅允許對應的 `PopulateIndex` 優先執行並解除 barrier（若 `PopulateIndex` 回傳 `IdbError` 則立即中止升級交易，遇損毀則走執行期復原）。每筆交易的 live cursor 存於 `TxState.cursors` 並採逐筆查詢（無 prefetch），耗盡時即時移除，上限為 `MAX_CURSORS_PER_TRANSACTION = 1_024`（超限回 `IdbError::Unknown`），其餘隨交易結束或 `forget_client` 釋放。
- **`Catalog` 與復原**：`<profile>/IndexedDB/Catalog` 僅作 `databases()` 的快速索引，各資料庫檔案的 `db_meta` 才是唯一真相來源；開庫時若版本不一致會惰性校正 `Catalog`，若 `Catalog` 遺失或被隔離成 `Catalog.corrupt` 則掃描目錄下有效 `db-*.sqlite` 自動重建。單庫損毀沿用 `sql::Database` 的 `.corrupt` 隔離或執行期中止交易並 `raze()`；遇 `sql::Error::Newer` 絕不覆寫或刪檔，直接回 `IdbError::Unknown`。
- **連線佇列與交易排程**：每個 `(StorageKey, db_name)` 維護單一 FIFO `connection_queue`；升級與刪庫僅對 `close_pending == false` 的既有連線送出 `VersionChange`，待全部 `ack_version_change`（或關連／`forget_client`）後若仍有未關閉連線才發送一次 `Blocked`。交易於 `begin_transaction` 建立當下按 FIFO 入列；前段無寫入阻擋時連續 `readonly` 並行共享單一 SQLite `BEGIN DEFERRED` snapshot；`readwrite` 與 `versionchange` 獨佔 `BEGIN IMMEDIATE`。
- **閒置連線 LRU 與隔離**：預設最多保留 64 個閒置磁碟 SQLite 連線（活躍連線與 in-memory 資料庫絕不淘汰）；opaque `StorageKey`（`serialize() == None`）一律回 `IdbError::Security`；所有來自 `ClientId` 的連線／交易操作均驗證擁有者；crate 根目錄開啟無 panic clippy lints（`unwrap_used`、`expect_used`、`indexing_slicing`、`panic`、`unreachable`），禁止 `unsafe`。

## 模組

| 模組 | 職責 |
| --- | --- |
| `catalog` | SHA-256 檔名對應、刪檔清理與可重建的 `Catalog` SQLite 索引 |
| `store` | 單庫 SQLite 連線、schema migration、metadata 快取、`SAVEPOINT` 操作與四方向 live cursor |
| `engine` | 同步決定性狀態機 `IndexedDbEngine`（連線佇列、交易鎖排程、斷線清理、損毀復原與 LRU） |
| `context` | 單一背景執行緒封裝 `IndexedDbContext`（`OnEvent` 回呼、`flush`、`close` 與 `closed_by`） |
