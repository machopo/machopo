# RFC 0223 的細節：改前盤點、舊債分類與三家對照

這份放 [README.md](README.md) 之外的盤點細節（2026-12-16 稽核自 `main` `0a8d32ab`）。

## 1. `crates/protocol/src/indexed_db.rs` 全部 73 處 `legacy_unbounded` 分類

與 `scripts/sanity.py` `PROTOCOL_LEGACY_UNBOUNDED` 計數（73）完全吻合：

| 組別 | 處數 | 涵蓋型別與欄位 | 遷移方案（`4A`） |
| --- | ---: | --- | --- |
| 1. 基本字串／鍵／範圍／路徑 | 6 | `IdbString`、`EncodedIdbKey`、`IdbKeyRange::{lower,upper}`、`IdbKeyPath::{Single,Sequence}` | 隨外層進 `BoundedWire`（根訊息名稱另採 Track 1 `BoundedIdbName`） |
| 2. Schema metadata 與 `databases()` | 8 | `IdbIndexMetadata`、`IdbObjectStoreMetadata`、`IdbDatabaseMetadata`、`IdbDatabaseInfo` | 隨外層進 `BoundedWire<..., 4 MiB>` |
| 3. 錯誤訊息 | 1 | `IdbWireError::Unknown(String)` | Track 1：`BoundedString<512>` |
| 4. 值／紀錄／游標載荷 | 9 | `IdbWireValue`、`IdbWireRecord`、`IdbWireCursorEntry`（含 `SerializedBlob`） | 隨外層進 `BoundedWire<..., 68 MiB>` |
| 5. 索引鍵／回填型別 | 6 | `IdbWireIndexKey`（遞迴 enum）、`IdbWireIndexKeys`、`IdbWireResolvedIndexKeys`、`IdbWireIndexBackfillEntry` | 隨外層進 `BoundedWire<..., 68 MiB>` |
| 6. `IdbWireOp` 變體欄位 | 23 | Schema／寫入／查詢／刪除／游標 16 種操作欄位 | 隨 `SubmitOp.op` 進 `BoundedWire<IdbWireOp, 68 MiB>` |
| 7. `IdbWireOpResult` 變體 | 8 | `Key`、`OptionalValue`、`OptionalRecord`、`OptionalKey`、`Values`、`Records`、`Keys`、`Cursor` | 隨 `OpResult.result` 進 `BoundedWire<IdbWireOpResult, 68 MiB>` |
| 8. `IdbHostRequest` 變體 | 5 | `Open.name`、`DeleteDatabase.name`、`BeginTransaction.scope`、`SubmitOp.op`、`AbortTransaction.error` | `name`→Track 1 `BoundedIdbName`；`scope`→Track 1 `BoundedVec<i64, 100_000>`；`op`→`BoundedWire`；`error`→Track 1 |
| 9. `IdbClientEvent` 變體 | 7 | `DatabasesResult.result`、`UpgradeNeeded.metadata`、`OpenSuccess.metadata`、`OpenError.error`、`DeleteError.error`、`OpResult.result`、`TransactionAbort.error` | `result`/`metadata`→`BoundedWire`；`error`→Track 1 |
| **合計** | **73** | — | **73 → 0（整檔自白名單移除）** |

另 `crates/protocol/src/renderer.rs` 屬 B6 的 **4 處**（全檔 90 → 86）：
- `OpenedStorageArea::items` → `Option<BoundedWire<Vec<(String, String)>, 20 MiB>>`
- `RendererMsg::StorageAreaOpened::area` → 移除 `legacy_unbounded`
- `RendererMsg::IndexedDb::event` → 移除 `legacy_unbounded`
- `RendererHostMsg::IndexedDb` → 移除 `legacy_unbounded`

## 2. 改前常數與發現的漏洞對照

| 項目 | 改前狀態 | B6 改後 |
| --- | --- | --- |
| 結果控制通道配額 | 無流控，併發 20×32 MiB 觸發 `QueueFull` 殺 renderer | 每 renderer `IDB_RESULT_WINDOW_BYTES = 48 MiB`＋`AckResults`（加 `StorageAreaOpened ≤ 16 MiB` 恆 `≤ 64 MiB`） |
| 單一名稱／`keyPath` | Browser 限 32M UTF-16（postcard 96 MiB），送端不檢 | 兩端統一 `65_536` UTF-16 code units、`keyPath` 陣列 `≤ 1_024` |
| Schema metadata / `databases()` | 無上限，超 128 MiB 導致 DB 永久無法 `open()` | `1_024` store、`256` index、`1_024` DB、各 `≤ 4 MiB` `BoundedWire` |
| 活躍磁碟 DB／連線 | `DEFAULT_MAX_IDLE_DBS = 64` 僅管閒置；活躍無上限 | 活躍磁碟 DB `256`（先驅逐閒置）、每 renderer 連線 `256` |
| `Put` / `CursorUpdate` 大小 | `key`、`value + index_keys`、`inline_blobs` 分開各檢 64 MiB，合計可破 128 MiB | 送收兩端合併檢 `≤ 64 MiB`，外層 `BoundedWire` 硬守 `≤ 68 MiB` |
| `getAll` / `iterate_cursor` | 只算 raw bytes，數百萬筆空紀錄 varint 開銷可破 128 MiB | 累加每筆固定結構開銷並受 `68 MiB` `BoundedWire` 兜底 |
| `BlobStaging::queues` | 無排隊筆數與位元組上限 | 每 renderer `64 MiB`／`4_096` 筆上限 |
| 背景工作佇列 | `dom_storage.rs` 與 `indexed_db/src/context.rs` 均用 `unbounded()` | 均改 per-renderer 有界排隊＋`Condvar`（`dom_storage` `32 MiB`＋鍵合併；`indexed_db` `64 MiB`＋送端 `32 MiB` 節流） |
| `dom_storage` Finding 11 & 磁碟讀入 | `Forget(R)` 與 `OpenStorageArea` 交錯可重建死 renderer；磁碟 `read()` 未重驗配額 | 記錄 `forgotten_renderers` 堵競態；`read()` 重驗配額與 `20 MiB` `BoundedWire` |

## 3. `scripts/sanity.py` 白名單變動明細

- **`PROTOCOL_LEGACY_UNBOUNDED`**：
  - `crates/protocol/src/indexed_db.rs`：73 → **0（整筆移除）**
  - `crates/protocol/src/renderer.rs`：90 → **86**
- **`BROWSER_UNBOUNDED_CHANNELS_ALLOWED`**：
  - `crates/browser/src/dom_storage.rs`：1 → **0（移除）**
  - `crates/indexed_db/src/context.rs`：1 → **0（移除）**
- **`LET_UNDERSCORE_EXPECT_ALLOWED`**：
  - `crates/browser/src/dom_storage.rs`：1 → **0（移除）**
  - `crates/browser/src/indexed_db.rs`：維持 **0**

## 4. 三家瀏覽器對照與控制通道配額表

承接 [RFC 0220](../0220-websocket-receive-flow-control/README.md) 確立的 Browser→Renderer `256 MiB` 控制通道邏輯預算表：

| 子系統 | 邏輯配額上限 | 備註 |
| --- | --- | --- |
| B3（WebSocket） | `≤ 2 MiB` | 已完成（payload 走 `256 KiB` `data_pipe`） |
| B4（renderer 之間訊息） | `≤ 96 MiB` | 待實作 |
| B5（Viz） | `≤ 4 MiB` | 同步進行中 |
| **B6（IndexedDB / `StorageAreaOpened`）** | **`≤ 64 MiB`** | 本 RFC：`IDB 48 MiB` 視窗＋`StorageAreaOpened ≤ 16 MiB` |
| 系統控制與餘裕 | `≥ 90 MiB` | 導覽、輸入、DevTools、退役屏障 |
| **合計** | **`166 MiB < 256 MiB`** | 閒置記憶體 0 bytes |

與三家瀏覽器差異：
- **Chromium**：IndexedDB 超過 `kMaxIDBMessageSizeInBytes`（64–128 MiB）改存外部 Blob 檔並傳 handle；`IndexedDBContextImpl` 控管閒置關閉與 fd；`LocalStorage` 採 `CommitBatch` 依 key 合併（5 秒、每小時 60 次、10 MiB）。
- **Firefox**：IndexedDB 經 `PBackground` 傳遞、超過 ~1 MiB 改走外部檔案／Blob，`QuotaManager` 控管活躍連線與配額；`LocalStorage` 採雙層 `LSWriteOptimizer` 合併（5 秒、5 MiB）。
- **WebKit**：`IDBServer` 管理活躍連線與每 origin 檔案，大值走 out-of-line shmem；`LocalStorage` 500 ms 交易合併（5 MiB）。
- 三家皆無 256 MiB 控制通道殺收端防線；machopo 以 `48 MiB` 結果位元組視窗＋按 renderer 暫停排程即可在不複雜化同步 SQLite 引擎的前提下完全守住防線。
