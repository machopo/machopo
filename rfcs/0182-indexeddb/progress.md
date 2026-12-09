# RFC 0182 的進度：IndexedDB 核心

- 開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`protocol` 共用鍵值層與 `indexed_db` SQLite 儲存引擎／鎖排程 | 完成 | 2026-12-09 |
| 第 2 段：IPC、`StoragePartition`／worker 路由與連線／交易基礎介面 | 待辦 | — |
| 第 3 段：`IDBObjectStore` CRUD、`autoIncrement`／key injection 與 store schema | 待辦 | — |
| 第 4 段：`IDBIndex`、`IDBCursor`、`about:demo`／情境測試、WPT 納管與定稿 | 待辦 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 鍵值層與儲存引擎 | `IdbString`、`IdbKey`、`EncodedIdbKey(BigBuffer)` UTF-16 保序迭代編解碼（深度上限 2000）、`IdbKeyRange`、`keyPath` 與獨立 `indexed_db` crate（固定 5 表含 `row_id`、`SAVEPOINT`、`Catalog` 自動重建、`.corrupt`／`raze()`／`Error::Newer`、`VersionChange` `ack`→`Blocked`、共享 `readonly` snapshot、FIFO `readwrite`、四方向 live cursor、`forget_client` 與閒置 LRU 64） | `cargo test -p protocol --lib indexed_db::`（8 通過）、`cargo test -p indexed_db --test it`（13 通過）與 `mutate-stage1.toml`（19/19 抓到） |
| 連線與交易介面 | `DOMStringList`、`IDBVersionChangeEvent`、`IDBKeyRange`、`IDBRequest`／`IDBOpenDBRequest`、`IDBFactory`、`IDBDatabase`、`IDBTransaction`（含冒泡、auto-commit 與 rollback） | 待第 2 段 |
| ObjectStore CRUD | `put`/`add`/`delete`/`clear`/`get`/`getKey`/`getAll`/`getAllKeys`/`count`、`autoIncrement`、key injection 與建／刪／改名 | 待第 3 段 |
| Index、Cursor 與收斂 | `IDBIndex`（`unique`/`multiEntry`/回填/改名）、`IDBCursor`／`IDBCursorWithValue`、`about:demo`／情境測試與 `IndexedDB/` WPT 納管 | 待第 4 段 |

## 做過的檢查

- 2026-12-09：草稿定案並排程（確認方案 A 與 `0-1A`、`0-2A`、`0-3A`，commit `5d720574`）。
- 2026-12-09：第 1 段確認 `1-1A`、`1-2A`（含 `row_id`）、`1-3A`、`1-4A`，完成 `crates/protocol/src/indexed_db.rs`（`EncodedIdbKey` 改由 `BigBuffer` 包裝以符合跨行程邊界規則）與獨立 crate `crates/indexed_db`（`catalog.rs`、`store.rs`、`engine.rs`、`context.rs`、`lib.rs`、`README.md`、`tests/it/main.rs`），純 safe Rust、零新外部 crate（`Cargo.lock` 僅增內部 `indexed_db` 條目），尚未暴露任何網頁 API（無新增 `GcObject`）。
  - 單元與整合測試：`protocol::indexed_db` 8/8 通過；`indexed_db --test it` 13/13 通過。
  - 突變測試（`python scripts/test.py mutate rfcs/0182-indexeddb/mutate-stage1.toml`）：**19/19 全數抓到**（首輪 18 抓到、1 筆 `engine_drops_open_blocked_event` 因移動 `&mut out` 編譯失敗，修正 mutator 為 `let _ = (client, request_id, old_v, target_v);` 後 `--only` 重跑 1/1 抓到；原檔全數還原，`target/mutate/originals` 已清除）：
    - `protocol`（7/7）：`f64_negative_zero_not_normalized`、`f64_decode_accepts_raw_negative_zero`、`utf16_decode_accepts_noncanonical_3byte`、`key_depth_off_by_one`、`key_range_allows_equal_open_bound`、`key_generator_moves_backwards`、`key_path_allows_empty_for_auto_increment`。
    - `catalog`（1/1）：`catalog_skips_rebuild_when_empty`。
    - `store`（6/6）：`store_savepoint_skips_rollback`、`store_add_allows_overwrite`、`store_get_all_keys_treats_zero_count_as_zero`、`store_unique_cursor_uses_max_primary_key`、`store_cursor_continue_skips_monotonic_check`、`store_delete_skips_index_cleanup`。
    - `engine`（5/5）：`engine_blocks_parallel_readonly`、`engine_drops_open_blocked_event`、`engine_fires_open_blocked_before_ack`、`engine_keeps_new_db_file_on_initial_upgrade_abort`、`engine_skips_idle_lru_eviction`。
  - 靜態與格式檢查：`cargo fmt --check` 通過；`cargo clippy --workspace --all-targets -- -D warnings` 通過（0 warnings）；`scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）通過；所有變更檔皆為 LF。
  - 全 workspace 測試：`cargo test --workspace` 前 51 suites 通過 5,524、略過 2，僅 `shell --test it` 的 `automation_pipe::a_client_not_reading_doesnt_hold_machopo_up` 於 944 項平行 CPU 負載下逾時（`10.53s` > 10s，與本段無關之既知 Windows 平行負載時序問題；單獨執行 `-- --exact` 於 `2.04s` 通過）；續跑 `site`～`viz_platform` 其餘 9 個 crate 14 suites 通過 1,166、失敗 0。合計覆蓋 65 suites、6,691 通過、0 失敗、2 略過。
  - 暫存檔 `rfcs/0182-indexeddb/mutate-stage1.toml` 留存至第 4 段整份 RFC 收尾時一併刪除。
