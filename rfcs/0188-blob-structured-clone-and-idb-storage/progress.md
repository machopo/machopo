# RFC 0188 的進度：`Blob`/`File` structured clone 與 IndexedDB schema v2 Blob 儲存／GC

- 開始日期：2026-12-10

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：同行程 structured clone、`PerformanceEntry.detail` 與本機 `history.state` | 待辦 | — |
| 第 2 段：跨行程 `window.postMessage`／`MessagePort`／`SharedWorker` 與 `history.state` | 待辦 | — |
| 第 3 段：`blob_storage` `BlobItem::Reader` 與 `indexed_db` schema v2／active lease GC 核心 | 待辦 | — |
| 第 4 段：`IndexedDbHost` 串接、DOM key path／backfill、WPT 納管與文件定稿 | 待辦 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 同行程 clone | `dom::StoredSerializedValue`、`serialize.rs` `BLOB_INDEX_TAG = b'b'` 與 `Vec<dom::BlobData>` 側表（`[b, b]` 身分保留、`File`/`Blob` 還原、transfer list 仍丟 `DataCloneError`），涵蓋 `structuredClone`、同行程 `postMessage`／`MessagePort`、`DedicatedWorker`、`PerformanceEntry.detail` 與本機 `history.state` | 待第 1 段 |
| 跨行程與歷史 | `protocol::blob::{BlobDataWire, WireFileInfo, SerializedBlob}`、送端保活 `RemoteBlob`、收端即時領養 `WireBlobId::Host`（含關閉 port 釋放 grant）、Browser `ResolvedBlob`（`<= 64 KiB` inline、`> 64 KiB` 進 `BlobStorageContext`）、`IoThreadHost`／`PortRouter`／`PortReleaseDone` 與 `FrameNavigationEntry` | 待第 2 段 |
| SQLite v2 與 GC | `rusqlite` `"blob"` feature、`blob_storage` `BlobItem::Reader`、IndexedDB `DB_SCHEMA_VERSION = 2`（`next_blob_number`、`blobs`、`record_blobs`、`Catalog` `1..=2`、磁碟與 `:memory:` 同路徑）、`active_blobs` 延遲 `DELETE ... WHERE NOT EXISTS`、開庫孤兒清掃、`deleteDatabase` 退休檔與 LRU 驅逐後惰性重開 | 待第 3 段 |
| IDB 串接與 WPT | `IndexedDbHost` per-transaction FIFO pre-fetch 閘門（防自複製死鎖）、`router → blobs.state` 斷線競態閉合、DOM key path `Blob.{size,type}`／`File.{name,lastModified}`、`versionchange` index backfill、跨重啟／刪庫續讀端對端測試、既有 `.ini` 收斂與上游 `IndexedDB/` blob／file WPT 納管 | 待第 4 段 |

## 做過的檢查

- 2026-12-10：草稿定案並排程（確認 `0-1A`、`0-2A`、`0-3C1`、`0-4A`、`0-5A`，分 4 段落地；基準 `main` `6850343f`）。
