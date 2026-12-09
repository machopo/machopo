# RFC 0182 的進度：IndexedDB 核心

- 開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`protocol` 共用鍵值層與 `indexed_db` SQLite 儲存引擎／鎖排程 | 待辦 | — |
| 第 2 段：IPC、`StoragePartition`／worker 路由與連線／交易基礎介面 | 待辦 | — |
| 第 3 段：`IDBObjectStore` CRUD、`autoIncrement`／key injection 與 store schema | 待辦 | — |
| 第 4 段：`IDBIndex`、`IDBCursor`、`about:demo`／情境測試、WPT 納管與定稿 | 待辦 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 鍵值層與儲存引擎 | `IdbKey`、UTF-16 保序編碼、`IdbKeyRange`、`keyPath` 與 SQLite backing store／連線／交易鎖排程 | 待第 1 段 |
| 連線與交易介面 | `DOMStringList`、`IDBVersionChangeEvent`、`IDBKeyRange`、`IDBRequest`／`IDBOpenDBRequest`、`IDBFactory`、`IDBDatabase`、`IDBTransaction`（含冒泡、auto-commit 與 rollback） | 待第 2 段 |
| ObjectStore CRUD | `put`/`add`/`delete`/`clear`/`get`/`getKey`/`getAll`/`getAllKeys`/`count`、`autoIncrement`、key injection 與建／刪／改名 | 待第 3 段 |
| Index、Cursor 與收斂 | `IDBIndex`（`unique`/`multiEntry`/回填/改名）、`IDBCursor`／`IDBCursorWithValue`、`about:demo`／情境測試與 `IndexedDB/` WPT 納管 | 待第 4 段 |

## 做過的檢查

- 2026-12-09：草稿定案並排程（確認方案 A 與 `0-1A`、`0-2A`、`0-3A`）。
