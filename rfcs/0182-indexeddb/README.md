# RFC 0182：IndexedDB 核心

- 開始日期：2026-12-09
- 狀態：🚧 已排程：2026-12-09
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
3. **WPT 覆蓋**：既有已納管 metadata 中 [serialization-via-idb.any.js.ini](../../tests/wpt/metadata/html/infrastructure/safe-passing-of-structured-data/shared-array-buffers/serialization-via-idb.any.js.ini)、[data-url.html.ini](../../tests/wpt/metadata/workers/data-url.html.ini) 與 [data-url-shared.html.ini](../../tests/wpt/metadata/workers/data-url-shared.html.ini) 直接受缺少 IndexedDB 影響；完成後亦可直接納管上游 `IndexedDB/` 核心套件。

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

**要解決的 `docs/limitations.md` 限制**：

- 目前 [docs/limitations.md](../../docs/limitations.md) 尚未單列 IndexedDB 項目；完成時於「Bindings 和 DOM API」如實記載已支援的 IndexedDB 核心與剩餘限制（上述排除項），並同步於 [docs/architecture.md](../../docs/architecture.md) 補入新的 Browser 側 `indexed_db` crate 與背景儲存執行緒。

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
  - Value 序列化直接重用 `dom_js` 的 `serialize_for_storage` 與 `deserialize_message`；交易建立後的 auto-commit 停用點與 `success`/`error` 回呼期間的重新活化由第 2 段細部設計定案。

## 詳細設計

### 1. 第 1 段：`protocol` 共用鍵值層與 `indexed_db` SQLite 儲存引擎（細部設計於開工前定案）

- 於 `protocol` 新增 `indexed_db` 模組：`IdbKey`、`encode_key`／`decode_key`（IEEE 754 `f64` 總序、`date`、UTF-16 code unit 序 `string`、`binary`、巢狀 `array` 與遞迴深度上限）、`IdbKeyRange`（lower/upper/open 邊界驗證與 `contains`）、`keyPath` 解析與 WebIDL 識別字驗證。
- 新建 workspace crate `indexed_db`（開啟 `unwrap_used`、`expect_used`、`indexing_slicing`、`panic`、`unreachable` lints，加入 `scripts/sanity.py` 的 `BROWSER_SIDE`）：
  - SQLite schema 與 `Catalog` 設計（object stores、records、index entries、`autoIncrement` key generator、per-database `user_version`）。
  - 單一 DB 的連線生命週期、`open`／`deleteDatabase` 佇列、`versionchange`／`blocked` 通知與強制關連（renderer 斷線）。
  - 交易排程與 SQLite transaction 對應（`readonly`、`readwrite`、`versionchange` 與 abort rollback 回復 schema 與資料）。
  - `IndexedDbContext` 背景執行緒、閒置檔案連線 LRU 與 `closed_by` deadline shutdown。

### 2. 第 2 段：IPC、連線與交易生命週期（細部設計於開工前定案）

- 定義 `protocol` 的 IndexedDB 請求／回應／通知 IPC 訊息，於 `StoragePartition`／`RenderProcessHost`／`render_thread`／`worker_thread` 串接 `Window`、`DedicatedWorker` 與 `SharedWorker`（opaque origin 與未授權 `StorageKey` 於 Browser 側拒絕）。
- 新增 `DOMStringList`、`IDBVersionChangeEvent`、`IDBKeyRange`、`IDBRequest`、`IDBOpenDBRequest`、`IDBFactory`、`IDBDatabase` 與 `IDBTransaction`（含 `commit()`、`abort()`、冒泡與 `preventDefault()` 中止語意、microtask auto-commit 與 `HasPendingActivity` 保活）。

### 3. 第 3 段：`IDBObjectStore` CRUD 與 schema 操作（細部設計於開工前定案）

- `IDBDatabase.createObjectStore`／`deleteObjectStore` 與 `IDBObjectStore.name` rename（含 `versionchange` rollback 時 renderer 端 metadata snapshot 回復）。
- `put`／`add`／`delete`／`clear`／`get`／`getKey`／`getAll`／`getAllKeys`／`count`。
- JS 端的 key 抽取（支援字串與序列 `keyPath`、`.length`／`Blob` 等內建邊角）、`autoIncrement` key generator 推進與 key injection 規則。

### 4. 第 4 段：`IDBIndex`、`IDBCursor`、示範與 WPT 收斂（細部設計於開工前定案）

- `IDBObjectStore.createIndex`／`deleteIndex`／`index`、`IDBIndex.name` rename、`unique` 唯一性檢查、`multiEntry` 陣列去重展開、既有資料建立索引回填與失敗中止交易。
- `IDBCursor` 與 `IDBCursorWithValue`：`openCursor`／`openKeyCursor`（四種方向 `next`、`nextunique`、`prev`、`prevunique`）、`advance`、`continue`、`continuePrimaryKey`、`update` 與 `delete`。
- 補上 `resources/demo.html` 互動示範區塊與 `tests/scenarios/` 情境測試，收斂既有 3 份 `.ini` 並納管上游 `IndexedDB/` 核心 WPT，更新 `docs/limitations.md`、`docs/architecture.md` 與相關 crate README，刪除暫存 mutation TOML spec。

### 測試

- **第 1 段**：`protocol` 與 `indexed_db` 的單元／整合測試（key 總序含 `-0.0`/`+0.0`/`Infinity` 與 UTF-16 surrogate pair 順序、編解碼 round-trip 與惡意截斷輸入防禦、`IdbKeyRange`、`keyPath`、CRUD 與 `unique`/`multiEntry`/cursor 查詢、`versionchange` rollback、`blocked` 佇列、跨重開持久化、閒置 LRU 回收、損毀檔隔離），加上 mutation test。
- **第 2–4 段**：`shell` 端對端整合測試（跨 tab／跨 process `versionchange` 與 `blocked`、`DedicatedWorker`／`SharedWorker` 共用、renderer 斷線中止、auto-commit 時序、CRUD + `autoIncrement` + key injection、index 回填與 cursor 四方向操作、opaque origin 擲 `SecurityError`）、每段對應 mutation test、`about:demo` 與情境測試、既有 `.ini` 收斂與上游 `IndexedDB/` WPT 納管。
- 因第 2–4 段將新增多個 `GcObject` 型別，對應階段或整份 RFC merge 回 `main` 後需於 GitHub Actions 手動觸發 `gc.yml`。

### 分階段

1. **第 1 段**：`protocol` 共用鍵值層 ＋ 獨立 `indexed_db` SQLite 儲存引擎與鎖排程（純 Rust，不暴露半套網頁 API，可先獨立 merge）。
2. **第 2 段**：IPC、`StoragePartition`／worker 路由，與 `DOMStringList`／`IDBVersionChangeEvent`／`IDBKeyRange`／`IDBRequest`／`IDBOpenDBRequest`／`IDBFactory`／`IDBDatabase`／`IDBTransaction`。
3. **第 3 段**：`IDBObjectStore` 完整 CRUD、`autoIncrement`／key injection 與 store schema 操作。
4. **第 4 段**：`IDBIndex`、`IDBCursor`／`IDBCursorWithValue`、`about:demo`／情境測試、WPT 納管與文件定稿。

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

## 待決定

- **第 1 段開工前**：UTF-16 保序鍵編碼細節與巢狀陣列深度上限、SQLite schema 表結構（records／index_entries／meta 與 `autoIncrement` 儲存）、同 DB 內 `readonly` 與 `readwrite` 交易的鎖排程與 `open`/`deleteDatabase` 佇列規則、`Catalog` 與檔名雜湊／損毀復原細節。
- **第 2 段開工前**：IndexedDB IPC 訊息設計與 `RenderProcessHost` 路由（IO thread 轉送背景執行緒 vs UI thread）、`StorageKey` 授權查詢方式（含 `DedicatedWorker`/`SharedWorker`）、transaction microtask auto-commit 的事件迴圈掛勾點。
- **第 3 段開工前**：`keyPath` 抽取／key injection 於 `dom_js` 的序列化順序（依規範 `StructuredSerializeForStorage` 與 `clone` 副本注入）。
- **第 4 段開工前**：cursor 伺服器端狀態生命週期（交易結束自動釋放、上限與 `nextunique`/`prevunique` 掃描語意）、`IndexedDB/` WPT 納管粒度。

## 之後的可能

- `Blob`／`File`／`FileList`／`ImageData` 的 `[Serializable]` 與 IndexedDB 磁碟外部 blob 檔參照計數與回收。
- Per-origin quota／eviction 與 `navigator.storage`。
- 單一 DB 切換 WAL 並支援非重疊 `readwrite` 與多路 `readonly` 的跨連線併發，以及 `durability: "relaxed"` 分流。
- Cursor prefetch 批次快取以降低大量列舉時的 IPC 往返。
- IndexedDB 3.0 `getAllRecords()`、Storage Buckets、`Clear-Site-Data` 與 DevTools `IndexedDB` domain。
