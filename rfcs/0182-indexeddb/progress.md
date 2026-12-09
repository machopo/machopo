# RFC 0182 的進度：IndexedDB 核心

- 開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`protocol` 共用鍵值層與 `indexed_db` SQLite 儲存引擎／鎖排程 | 完成 | 2026-12-09 |
| 第 2 段：IPC、`StoragePartition`／worker 路由與連線／交易基礎介面 | 完成 | 2026-12-09 |
| 第 3 段：`IDBObjectStore` CRUD、`autoIncrement`／key injection 與 store schema | 待辦 | — |
| 第 4 段：`IDBIndex`、`IDBCursor`、`about:demo`／情境測試、WPT 納管與定稿 | 待辦 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 鍵值層與儲存引擎 | `IdbString`、`IdbKey`、`EncodedIdbKey(BigBuffer)` UTF-16 保序迭代編解碼（深度上限 2000）、`IdbKeyRange`、`keyPath` 與獨立 `indexed_db` crate（固定 5 表含 `row_id`、`SAVEPOINT`、`Catalog` 自動重建、`.corrupt`／`raze()`／`Error::Newer`、`VersionChange` `ack`→`Blocked`、共享 `readonly` snapshot、FIFO `readwrite`、四方向 live cursor、`forget_client` 與閒置 LRU 64） | `cargo test -p protocol --lib indexed_db::`（8 通過）、`cargo test -p indexed_db --test it`（13 通過）與 `mutate-stage1.toml`（19/19 抓到） |
| 連線與交易介面 | `DOMStringList`、`IDBVersionChangeEvent`、`IDBKeyRange`、`IDBRequest`／`IDBOpenDBRequest`、`IDBFactory`、`IDBDatabase`、`IDBTransaction`（含 `IoThreadHost` 權威 `StorageKey`／`BadMessageReason::IndexedDbLoaderMismatch`、worker 直送繞過主執行緒、raw UTF-16 含 lone surrogate、opaque origin 雙閘、`IDBRequest → IDBTransaction → IDBDatabase` 冒泡、explicit `abort()` 維持 `tx.error === null`、例外自動 abort、`VersionChange`→`ack`→`Blocked`、`unload_document`／`realms_gone` 釋放連線鎖與 GC 保活） | `cargo test -p browser --lib render_process_host::tests::indexed_db_scope_loader_mismatch_opaque_and_stale_loader -- --exact`（1 通過）、`cargo test -p shell --test it indexed_db::`（10 通過）與 `mutate-stage2.toml`（16/16 抓到） |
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
- 2026-12-09：第 2 段確認 `2-1A`、`2-2A`、`2-3A`，完成跨行程 wire 訊息（`crates/protocol/src/indexed_db.rs`、`crates/protocol/src/renderer.rs`）、Browser 側 `IndexedDbHost`（`crates/browser/src/indexed_db.rs`，掛於 `StoragePartition`，`IoThreadHost` 直轉背景執行緒、`BadMessageReason::IndexedDbLoaderMismatch`、opaque `StorageKey` 拒絕、worker／unload／renderer 斷線清理）、Renderer 主執行緒與 worker 直送路由（`crates/renderer/src/task_queue.rs`、`render_thread.rs`、`worker_thread.rs`）、DOM GC 型別（`crates/dom/src/indexed_db.rs` 新增 `DomStringList`、`IdbKeyRange`、`IdbFactory`、`IdbTargetData`、`IdbContextData`、`Event::flags` bit 12 `LISTENERS_THREW`，`crates/dom/dictionary_members.txt` 新增 `durability`、`newVersion`、`oldVersion`）、8 個 JS-only `[Exposed=(Window,Worker)]` 介面與事件冒泡／交易生命週期（`crates/dom_api/src/indexed_db.rs`、`interfaces.rs`、`typed.rs`、`event_target.rs`、`lifecycle.rs`），以及 `crates/dom_js`（`indexed_db.rs`、`front.rs`、`info_front.rs`、`listeners.rs`、`frames.rs`、`engine.rs`、`worker.rs`）之迭代 key 轉換、raw UTF-16 讀寫、microtask checkpoint 後 `deactivate_all` 與 `databases()` Promise 結算。`dom_wasm` 僅補齊 6 個新 `ExceptionName` 的固定錯誤碼（28–33），WIT 介面零擴張（`Cargo.lock` 僅在 `browser` 下增內部 `indexed_db` 依賴）；純 safe Rust、零新增 `unsafe`。
  - 測試中抓出並修正之規格差異：
    1. `IDBKeyRange.lowerBound()`／`upperBound()` 缺省邊界的 `upperOpen`／`lowerOpen` 依 W3C IndexedDB 3.0 §5.3（`../third_party/wpt/IndexedDB/idbkeyrange.any.js`）須回傳 `true`，已於 `crates/dom_api/src/indexed_db.rs` 的 `key_range_lower_open`／`key_range_upper_open` 補上 `lower.is_none() || lower_open` 與 `upper.is_none() || upper_open`。
    2. `new IDBVersionChangeEvent('versionchange', { newVersion: null })` 原先走 `DictMember for Option<f64>` 會將 `null` 轉型為 `0`，已補上單次讀取屬性的 `DictFront::dict_nullable_number` 與 `NullableNumber`（同時覆蓋 `newVersion: 0` 與 getter 單次求值）。
  - 單元與整合測試：`browser` `render_process_host::tests::indexed_db_scope_loader_mismatch_opaque_and_stale_loader` 1/1 通過（0.01s）；`shell --test it indexed_db::` 10/10 通過（0.31s）；同步更新 `crates/dom_api/tests/it/table.rs` 與 `crates/dom_wasm/tests/it/wit.rs` 之 8 個介面期待清單（`dom_api --test it` 243/243、`dom_wasm --test it` 83/83 通過）。
  - 突變測試（`python scripts/test.py mutate rfcs/0182-indexeddb/mutate-stage2.toml --keep-going`）：**16/16 全數抓到**（首輪 14 抓到、2 筆漏網：`dom_api_commit_allows_non_active` 因 `runMicrotaskCommit` 內 microtask 斷言拋出成為 unhandled rejection 未轉呼叫 `reject(e)`，補上 `try/catch`、`microtaskChecked` 斷言與全域 `unhandledrejection` 轉失敗；`dom_js_realms_gone_skips_forget_scope` 因 `frame.remove()` 先經 `dom_api::indexed_db::unload_document` 送出 `ForgetScope` 並清空 context，改測主要 unload 路徑 `dom_api_unload_skips_forget_scope`，`--only` 重跑 2/2 抓到；原檔全數還原，`target/mutate/originals` 已清除）：
    - `browser`（2/2）：`browser_loader_mismatch_ignored`、`browser_stale_loader_no_abort`。
    - `renderer`（1/1）：`renderer_worker_routing_dropped`。
    - `dom_api`（9/9）：`dom_api_event_parent_skips_idb_bubbling`、`dom_api_open_allows_opaque_origin`、`dom_api_open_allows_version_zero`、`dom_api_explicit_abort_sets_error`、`dom_api_thrown_upgrade_does_not_abort`、`dom_api_commit_allows_non_active`、`dom_api_versionchange_skips_ack`、`dom_api_unload_skips_forget_scope`、`dom_api_key_range_absent_bound_closed`。
    - `dom_js`（4/4）：`dom_js_sparse_array_reads_prototype`、`dom_js_detached_array_buffer_accepted`、`dom_js_listeners_threw_flag_not_recorded`、`dom_js_dict_nullable_number_coerces_null`。
  - 已知待第 3 段補齊之端對端覆蓋：`deactivate_all` 對非 upgrade 交易（`db.transaction(store, ...)`）的 microtask checkpoint 後失活時序將於第 3 段加入 `createObjectStore` 後直接以端對端與 WPT 覆蓋；`crates/dom_js/src/frames.rs` `realms_gone` 之 `ForgetScope` 清理為未經 `unload_document` 卸載情境的防禦性 fallback。
  - 靜態與格式檢查：`cargo fmt --check` 通過；`cargo clippy --workspace --all-targets -- -D warnings` 通過（0 warnings；修掉 `crates/dom/src/indexed_db.rs` 2 處 `type_complexity` 與 `crates/dom_api/src/typed.rs` 1 處 `map_identity`，補完測試清單後亦重跑 `cargo clippy -p dom_api -p dom_wasm --tests -- -D warnings` 0 warnings）；`scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）通過；所有變更檔皆為 LF。
  - 全 workspace 測試：`cargo test --workspace --no-fail-fast` 涵蓋 65 suites（初跑 6,698 通過、4 失敗、2 略過）；其中 3 筆為新增 8 個介面的 snapshot 清單更新（已修並重跑 `dom_api --test it` 243/243 與 `dom_wasm --test it` 83/83 通過），另 1 筆為 `shell --test it` 的 `automation_pipe::a_client_not_reading_doesnt_hold_machopo_up` 於平行負載下逾時（`11.32s` > 10s，既知 Windows 平行負載時序問題；單獨執行 `-- --exact` 於 `2.06s` 通過）。合計 65 suites、6,702 通過、0 失敗、2 略過。
  - 提醒：本段於 `crates/dom` 新增 `GcObject` 型別（`DomStringList`、`IdbKeyRange`、`IdbFactory`、`IdbTargetData`、`IdbContextData`），後續整份 RFC merge 回 `main` 後請於 Actions 手動觸發 `gc.yml`。
  - 暫存檔 `rfcs/0182-indexeddb/mutate-stage2.toml` 留存至第 4 段整份 RFC 收尾時一併刪除。
