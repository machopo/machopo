# RFC 0223 進度：IndexedDB 和 storage 的大值與上限（B6）

- Branch：`0223`
- 開始日期：2026-12-16
- 完成日期：2026-12-17
- 驗證平台：Windows 11（`rust-toolchain.toml` 釘住之 toolchain）
- 設計文件：[`README.md`](README.md)、[`details.md`](details.md)

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| `protocol` 雙軌有界化與靜態鎖定 | `IdbHostRequest`、`IdbClientEvent`、`OpenedStorageArea` 編譯期 `IS_FULLY_BOUNDED`（`indexed_db.rs` `legacy_unbounded` 73 → 0 移出白名單、`renderer.rs` 90 → 86）；Track 1（名稱／`scope`／錯誤訊息）與 Track 2a `BoundedWire`（`Op`／`OpResult`／`Metadata`／`Databases`／`OpenedStorageArea::items`）超限拒收、損毀反序列化報 `InvalidIndexedDbRequest`；`IdbClientEvent::window_charge_bytes()` 精確對齊 `BoundedWire::wire_len()`；`PROTOCOL_BOUNDED_WIRE_INNER_TYPES` 過期與重疊檢核；`MESSAGES.md` 同步 | `cargo test -p protocol`、`python scripts/sanity_boundary_test.py`、`python scripts/protocol_overview.py --check`、`python scripts/sanity.py boundary` |
| 送收兩端預檢與 `BlobStaging` 上限 | `dom_js` `prepare_put_input`／`prepare_cursor_update_input` 合併 64 MiB 預檢（`effective_key + value + inline_blobs + index_keys`）；`dom_api` 對 `open`／`deleteDatabase`／`transaction`／`createObjectStore`／`createIndex`／`rename`／`keyRange`／`CursorContinue`／`PopulateIndex` 送端預檢回 `QuotaExceededError` 不觸發 `BadMessage`；`browser` `validate_and_stage_op` 合併 64 MiB 與 `StagingState` 每 renderer `64 MiB`／`4_096` 筆上限；`LocalStorage::read` 磁碟讀入配額與 `20 MiB` 線材預算重驗 | `cargo test -p dom_api`、`cargo test -p dom_js --test it -- indexed_db_failures`、`cargo test -p browser --lib -- indexed_db`、`cargo test -p browser --lib -- dom_storage` |
| IndexedDB 結構／資源上限 | `IndexedDbLimits` 強制單一名稱／`keyPath`（`65_536` UTF-16、`1_024` 段）、`1_024` object store、`256` index、`4 MiB` `IdbDatabaseMetadata`、`1_024` DB／`StorageKey`、`4 MiB` `databases()`、`256` 活躍磁碟 DB（先依 LRU 驅逐閒置 DB）、`256` 活躍連線／renderer；`ResultBudget` 計入每筆紀錄與 `Blob` 結構線材開銷防百萬空紀錄破 128 MiB | `cargo test -p indexed_db --test it` |
| 雙背景佇列有界化與節流 | 移除 `dom_storage.rs` 與 `indexed_db/src/context.rs` 的 `crossbeam_channel::unbounded()`（自 `BROWSER_UNBOUNDED_CHANNELS_ALLOWED` 移除，並清掉 `dom_storage.rs` `let_underscore_must_use`）；`dom_storage` per-renderer `32 MiB`／`4_096` 筆（常態保留完整 `storage` 事件，壓力下同鍵合併與冗餘壓縮＋`dom/src/storage.rs` per-key `pending` 與 `acked_pending` 對帳、優先 `Open`、因果排序 `Forget`／`ForgetNamespace` 與 Finding 11 `renderer_gone`）；`IndexedDbContext` 高優先控制＋per-renderer `64 MiB`／`4_096` 筆 round-robin；renderer 端 `IdbSubmitThrottle`（`32 MiB`／`1_024` 筆）讓連續大寫入全數成功 | `cargo test -p dom --test it -- storage`、`cargo test -p browser --test it -- dom_storage`、`cargo test -p indexed_db --test it`、`cargo test -p renderer --lib -- idb_submit_throttle` |
| IndexedDB 48 MiB 結果視窗與 `AckResults` 流控 | `ResultWindowState` 送出前先記帳（送失敗退回）、於 `48 MiB` 原子切換 `IndexedDbContext::set_renderer_paused`（`in_flight == 0` 放行單筆至 `64 MiB` 不死鎖），`IndexedDbEngine` 跳過暫停 renderer 並每吐出 `>= 1 MiB` 結果即讓出交回記帳，不影響其他 renderer；renderer `MainThreadScheduler::route_locally` 經 `IdbAckBatcher`（`1 MiB`／`64` 則）同時支援多行程與 `--single-process` 批次送回 `AckResults` | `cargo test -p browser --lib -- result_window_pauses`、`cargo test -p renderer --lib -- idb_ack_batcher`、`cargo test -p indexed_db --test it -- engine_yields` |
| 壓力情境、探索測試與 WPT | 既有 5 支＋新增 4 支 `tests/boundary/` 情境（`indexeddb-concurrent-large-reads`、`indexeddb-open-many-dbs`、`indexeddb-many-stores-metadata`、`local-storage-heavy-churn-and-open`）與 `--explore 20` 零意外；`IndexedDB/` 與 `webstorage/` WPT 零退步 | `python scripts/test.py boundary`、`python scripts/test.py boundary --explore 20`、`python scripts/test.py wpt IndexedDB/ webstorage/` |

## 做過的檢查

### 靜態檢查、格式化與全量測試（2026-12-17）

- `cargo fmt --check`：通過；全部修改與新增檔案皆確認為 LF
- `cargo clippy --workspace --all-targets -- -D warnings`：零警告通過
- `cargo test --workspace -- --test-threads=8`：**70 suites、7,899 passed、0 failed、3 ignored**
- `python scripts/sanity_boundary_test.py`：21 tests OK
- `python scripts/protocol_overview.py --check`：up to date
- `python scripts/sanity.py` 全部 8 項（`boundary`、`numerics`、`unsafe`、`deps`、`spans`、`tests`、`tla`、`docs`［690 docs］）：全數通過

### Mutation Test（累計 42/42 caught，100%，暫存 spec 已全數清除）

- **第 1 階段（14/14 caught）**：涵蓋 `protocol` `keyPath`／`keyRange`、`sanity.py` 頂層清單重疊檢查、`render_process_host` 損毀 `BoundedIdbOp`、`browser` 合併 64 MiB／`CursorContinue`／`StagingState` 位元組與筆數上限／`LocalStorage::read` 與 `encode_storage_area_items`、`dom_js` inline blob 與 `effective_key` 合併 64 MiB、`dom_api` `open` 名稱與 `require_query_on`。
- **第 2 階段（18/18 caught）**：涵蓋 `store` 的 store／index／metadata／`ResultBudget` 線材開銷、`engine` 的 DB 數／`databases()`／活躍磁碟 DB／每 renderer 連線數、`context` 的 per-renderer 佇列筆數與累積位元組上限及暫停排程、`dom/src/storage.rs` `acked_pending` 扣減、`browser/src/dom_storage.rs` 佇列筆數上限／壓力下冗餘壓縮／`Open` 搶佔寫入洪流／Finding 11、`renderer` `IdbSubmitThrottle` 位元組上限與 `CommitTransaction` 保序。
  - 過程中初跑抓到 `context` 累積位元組上限 mutant 漏測（因原測試僅送單筆超限走空佇列分支）；隨即統一為單一 `RendererQueue::can_accept` 並補上多筆累積超限斷言後複測全數命中。
- **第 3 階段（10/10 caught）**：涵蓋 `IdbClientEvent::window_charge_bytes()`（`OpResult(Ok)` 與 `OpenSuccess`）、`IndexedDbEngine` 暫停跳過與 `result_yield_bytes` 讓出條件、`ResultWindowState` 的 `>= IDB_RESULT_WINDOW_BYTES` 門檻／送前記帳退回／`ack_results` 恢復喚醒，以及 `IdbAckBatcher` 的位元組與則數批次門檻。

### 壓力測試與 WPT（2026-12-17，Windows 11）

- **`python scripts/test.py boundary`（`ci` profile）**：**77 run、0 unexpected**（10m 6s）；4 支新情境實測摘要：
  - `indexeddb-concurrent-large-reads`（20×32 MiB = 640 MiB 併發讀，`memory_limit_mib = 384`）：machopo 全數讀回、0 `QueueFull`、Browser RSS 增幅穩在 `289–291 MiB`（常數級：對應 32 MiB 寫入＋視窗在途雙份 shm／編解碼緩衝）；Chrome `--browser chrome` 通過（+2 MiB）。
  - `indexeddb-open-many-dbs`（300 庫超過 256 上限，`files_limit = 512`）：machopo 開滿 256 庫、後 44 庫優雅回 `QuotaExceededError`，Browser RSS +51–52 MiB、handle +338（總計 667–675）；Chrome 頁面檢查全過但於 Windows 觸發 `browser-files`（+1,131 handles），已於 `.toml` 註明。
  - `indexeddb-many-stores-metadata`（預設上限）：machopo 通過（RSS +67–70 MiB、總計 346 handles）；Chrome 頁面檢查全過但於 Windows 觸發 `browser-files`（+434 handles），已於 `.toml` 註明。
  - `local-storage-heavy-churn-and-open`（預設上限）：machopo 通過（RSS +43 MiB、348 handles）；Chrome 通過（+24 MiB）。
- **`python scripts/test.py boundary --explore 20`**：**20 run、0 unexpected、20 pass**（5m 43s）。
- **`python scripts/test.py wpt --processes 8 IndexedDB/ webstorage/`**：**2,961 checks（2,662 subtests、299 tests）、2,903 expected、58 skipped、0 unexpected**（初次 32 併發因 Windows DX12 裝置初始化搶資源致 1 個 worker `GpuFailed`，改以 `--processes 8` 跑全數通過）。

### 實作期間抓到並修復的問題

- **`dom_storage` 佇列合併與 `storage` 事件語意**：第 2 階段初期無條件合併寫入導致 `each_renderer_with_an_area_is_told_its_changes` 漏收連續事件，改為常態保留逐筆事件、僅於達佇列壓力上限時才合併與壓縮冗餘同鍵項目（並由 `storage-events-to-another-tab` 與 `local-storage-heavy-churn-and-open` 同時把關）。
- **`dom_storage` 活著的 `forget()` 與先到寫入排序**：改為依 `seq` 因果排序的 `BarrierKind::Forget`（僅排空該 renderer 佇列），與 `renderer_gone` 墓碑（Finding 11）區隔。
- **`IndexedDbEngine` 單輪 `pump_db` 傾瀉大結果**：排在寫鎖後方的多筆 32 MiB `Get` 若於單次 `pump_db` 全部執行完才回報 `on_event`，會在暫停生效前吐出 640 MiB；新增 `result_yield_bytes = 1 MiB` 單輪讓出與 `NextWork::PumpEngine` 公平交錯排程，徹底壓平記憶體峰值。
