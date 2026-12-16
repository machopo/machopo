# RFC 0223 進度：IndexedDB 和 storage 的大值與上限（B6）

- Branch：`0223`
- 開始日期：2026-12-16
- 設計文件：[`README.md`](README.md)、[`details.md`](details.md)

## 第 1 階段：`protocol` 有界化與送收端預檢（2026-12-16 完成）

- [x] `crates/protocol/src/indexed_db.rs`：新增共用上限常數（`MAX_IDB_NAME_UTF16_UNITS = 65_536`、`MAX_IDB_KEY_PATH_ITEMS = 1_024`、`MAX_IDB_OBJECT_STORES = 1_024`、`MAX_IDB_INDEXES_PER_STORE = 256`、`MAX_IDB_DATABASES_PER_STORAGE_KEY = 1_024`、`MAX_IDB_OPEN_DISK_DBS = 256`、`MAX_IDB_CONNECTIONS_PER_RENDERER = 256`、`MAX_IDB_SCOPE_STORES = 100_000`、`MAX_IDB_ERROR_MESSAGE_BYTES = 512`、4 MiB／68 MiB 線材預算）、Track 1（`BoundedIdbName`、`BoundedIdbScope`、`BoundedIdbErrorMessage`）與 Track 2a（`BoundedIdbOp`、`BoundedIdbOpResult`、`BoundedIdbMetadata`、`BoundedIdbDatabases`），清除全部 73 處 `legacy_unbounded`（73 → 0）並更新 `@boundary` 標註
- [x] `crates/protocol/src/renderer.rs`：新增 `MAX_STORAGE_AREA_WIRE_BYTES = 20 MiB` 與 `BoundedStorageAreaItems`，移除 `OpenedStorageArea::items`、`StorageAreaOpened`、`RendererMsg::IndexedDb`、`RendererHostMsg::IndexedDb` 共 4 處 `legacy_unbounded`（90 → 86）
- [x] `scripts/sanity.py`、`scripts/sanity_boundary_test.py`、`crates/protocol/MESSAGES.md`：新增 `PROTOCOL_BOUNDED_WIRE_INNER_TYPES` 獨立清單（17 個內部型別）與過期／重疊檢核測試，移除 `indexed_db.rs` 白名單並更新 `renderer.rs` 計數，更新 `MESSAGES.md` 與 `crates/protocol/tests/it/boundary.rs` 編譯期 `IS_FULLY_BOUNDED` 斷言
- [x] `crates/dom_api`、`crates/dom_js`、`crates/renderer`：改為 `OutboundIdbRequest`／`AdoptedIdbEventKind` 單次 `BoundedWire` 編解碼邊界，補齊 `prepare_put_input`／`prepare_cursor_update_input` 合併 64 MiB 預檢（`effective_key + value + inline_blobs + index_keys`），以及 `open`／`deleteDatabase`／`transaction`／`createObjectStore`／`createIndex`／`rename`／`keyRange`／`CursorContinue`／`PopulateIndex` 送端預檢
- [x] `crates/browser`：新增 `BadMessageReason::InvalidIndexedDbRequest`、IO 執行緒單次解碼 `BoundedIdbOp`、補齊 `validate_and_stage_op` 合併 64 MiB 與 `range`／`CursorContinue`／`name`／`keyPath` 驗證、新增 `StagingState` per-renderer 上限（`64 MiB`／`4_096` 筆）、`LocalStorage::read` 磁碟讀入配額與線材預算重驗及 `BoundedStorageAreaItems` 編碼
- [x] 單元測試、整合測試、clippy、全部 `sanity.py`、Stage 1 mutation test（14/14 caught）

### 做過的檢查（第 1 階段，2026-12-16）

- `python scripts/sanity_boundary_test.py`：21 tests OK
- `python scripts/protocol_overview.py --check`：up to date
- `python scripts/sanity.py` 全部 8 項（`boundary`、`numerics`、`unsafe`、`deps`、`spans`、`tests`、`tla`、`docs`）：全數通過
- `cargo fmt --check`：通過
- `cargo clippy -p protocol -p indexed_db -p dom_api -p dom_js -p renderer -p browser -p shell --all-targets -- -D warnings`：零警告通過
- `cargo test -p protocol -p indexed_db -p dom_api -p dom_js -p renderer -p browser -- --test-threads=8`：
  - `protocol`：90 unit + 21 it + 6 doc passed
  - `indexed_db`：23 it passed
  - `dom_api`：69 unit + 267 it passed
  - `dom_js`：10 unit + 939 it（1 ignored）+ 1 marking passed
  - `renderer`：307 unit passed
  - `browser`：267 unit + 393 it passed
- `cargo test -p shell --test it -- indexed_db dom_storage a_storage_areas_first_use`：26 passed
- Mutation test（14 條 mutant，涵蓋 `protocol` `keyPath`/`keyRange`、`sanity.py` 頂層重疊檢查、`render_process_host` 損毀 `BoundedIdbOp`、`browser` 合併 64 MiB／`CursorContinue`／`StagingState` 位元組與筆數上限／`LocalStorage::read` 與 `encode_storage_area_items`、`dom_js` inline blob 與 `effective_key` 合併 64 MiB、`dom_api` `open` 名稱與 `require_query_on`）：**14/14 caught（100%）**

## 第 2 階段：IndexedDB 資源上限與雙背景佇列有界化（2026-12-16 完成）

- [x] 確認第 2 階段細部決定（`2-1A`、`2-2A`）
- [x] 名稱／`keyPath`／Schema／`databases()`／活躍磁碟 DB／每 renderer 連線上限與每筆結果固定線材開銷（`crates/indexed_db/src/{lib,store,engine}.rs`、`crates/indexed_db/tests/it/main.rs`）
- [x] `crates/browser/src/dom_storage.rs` 改為 per-renderer 有界排隊（`32 MiB`／`4_096` 筆，壓力下同鍵合併與冗餘壓縮、優先不餓死 `Open`、因果排序 `Forget`／`ForgetNamespace` 與 Finding 11 `renderer_gone`）＋`Condvar`，移除 `unbounded()` 與 `let_underscore_must_use`，並配合 `crates/dom/src/storage.rs` per-key 計數與 `acked_pending`（`crates/protocol/src/renderer.rs`、`crates/dom_api`、`crates/dom_js`、`crates/renderer`、`crates/browser/src/render_process_host.rs`）
- [x] `crates/indexed_db/src/context.rs` 改為高優先控制佇列＋per-renderer 有界排隊（`64 MiB`／`4_096` 筆、round-robin 排程與 `set_renderer_paused` 掛勾）＋`Condvar`，移除 `unbounded()`，並於 `crates/renderer/src/blob.rs` 加上 `IdbSubmitThrottle`（`32 MiB`／`1_024` 筆在途節流）串接至 `render_thread` 與 `worker_thread`
- [x] `scripts/sanity.py` 自 `BROWSER_UNBOUNDED_CHANNELS_ALLOWED` 移除 `dom_storage.rs` 與 `context.rs`（各 1 → 0），並自 `LET_UNDERSCORE_EXPECT_ALLOWED` 移除 `dom_storage.rs`（1 → 0）

### 做過的檢查（第 2 階段，2026-12-16）

- `python scripts/sanity_boundary_test.py`：21 tests OK
- `python scripts/protocol_overview.py --check`：up to date
- `python scripts/sanity.py` 全部 8 項（`boundary`、`numerics`、`unsafe`、`deps`、`spans`、`tests`、`tla`、`docs`）：全數通過
- `cargo fmt --check`：通過；全部修改檔案皆為 LF
- `cargo clippy --workspace --all-targets -- -D warnings`：零警告通過
- `cargo test -p protocol -p dom -p indexed_db -p dom_api -p dom_js -p renderer -p browser -- --test-threads=8`：
  - `protocol`：90 unit + 21 it + 6 doc passed
  - `dom`：32 unit + 359 it passed
  - `indexed_db`：1 unit + 28 it passed
  - `dom_api`：69 unit + 267 it passed
  - `dom_js`：10 unit + 939 it（1 ignored）+ 1 marking passed
  - `renderer`：308 unit passed
  - `browser`：269 unit + 394 it passed
- `cargo test -p shell --test it -- indexed_db dom_storage a_storage_areas_first_use`：26 passed
- Mutation test（18 條 mutant，涵蓋 `store` 的 `max_object_stores`／`max_indexes_per_store`／`metadata` 線材上限／`ResultBudget` 線材開銷、`engine` 的 `max_databases_per_storage_key`／`databases()` 線材上限／`max_open_disk_dbs`／`max_connections_per_renderer`、`context` 的 per-renderer 佇列筆數與累積位元組上限及暫停排程、`dom/src/storage.rs` `acked_pending` 扣減、`browser/src/dom_storage.rs` 佇列筆數上限／壓力下冗餘壓縮／`Open` 搶佔寫入洪流／Finding 11 阻擋已離線 renderer 遲來 `open`、`renderer` `IdbSubmitThrottle` 位元組上限與 `CommitTransaction` 保序）：**18/18 caught（100%）**（初跑漏掉 `context` 累積位元組上限，因測試原僅送單筆超限走空佇列分支；已收斂為單一 `can_accept` 並補上多筆累積超限測試後複測全數命中）

## 第 3 階段：IndexedDB 結果視窗流控、壓力測試與收尾（待開工）

- [ ] 確認第 3 階段細部決定
- [ ] `48 MiB` `IDB_RESULT_WINDOW_BYTES`＋`AckResults` 按 renderer 暫停排程流控
- [ ] 新增 4 支 `tests/boundary/` 壓力情境並驗證全套測試與 WPT
- [ ] 更新 `docs/limitations.md` 與 crate README、全量收尾驗證
