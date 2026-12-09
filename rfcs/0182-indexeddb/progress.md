# RFC 0182 的進度：IndexedDB 核心

- 開始日期：2026-12-09
- 完成日期：2026-12-10
- 驗證平台：Windows 11（`rust-toolchain.toml` `1.99.0`，branch `0182`，基準 `5d720574`）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`protocol` 共用鍵值層與 `indexed_db` SQLite 儲存引擎／鎖排程 | 完成 | 2026-12-09 |
| 第 2 段：IPC、`StoragePartition`／worker 路由與連線／交易基礎介面 | 完成 | 2026-12-09 |
| 第 3 段：`IDBObjectStore` CRUD、`autoIncrement`／key injection 與 store schema | 完成 | 2026-12-09 |
| 第 4 段：`IDBIndex`、`IDBCursor`、`about:demo`／情境測試、WPT 納管與定稿 | 完成 | 2026-12-10 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 鍵值層與儲存引擎 | `IdbString`、`IdbKey`、`EncodedIdbKey(BigBuffer)` UTF-16 保序迭代編解碼（深度上限 2000）、`IdbKeyRange`、`IdbKeyPath`、`advance_key_generator` 與獨立 `indexed_db` crate（固定 5 表含 `row_id`、partial unique index、`SAVEPOINT`、`Catalog` 自動重建、`.corrupt`／`raze()`／`Error::Newer`、客戶端單調 `store_id`/`index_id` 驗證、`IdbWireIndexKey::GeneratedPrimaryKey` 原地展開、`awaiting_backfill` barrier、`VersionChange` `ack`→`Blocked` FIFO 佇列、共享 `readonly` snapshot／獨佔 FIFO `readwrite`、64 MiB 單筆與批次／掃描上限、四方向逐筆 live cursor 與 `MAX_CURSORS_PER_TRANSACTION = 1_024`、`forget_client` 與預設 64 筆閒置磁碟連線 LRU） | `cargo test -p protocol --lib indexed_db::`（8 通過）、`cargo test -p indexed_db --test it`（14 通過）；`mutate-stage1.toml`（19/19 抓到）、`mutate-stage3.toml` `indexed_db`（2/2 抓到）、`mutate-stage4.toml` `indexed_db`（5/5 抓到） |
| 連線與交易介面 | `DOMStringList`、`IDBVersionChangeEvent`、`IDBKeyRange`、`IDBRequest`／`IDBOpenDBRequest`、`IDBFactory`、`IDBDatabase`、`IDBTransaction`（`IndexedDbHost` 掛於 `StoragePartition`、`IoThreadHost` 權威 `StorageKey` 與 `BadMessageReason::IndexedDbLoaderMismatch`、worker 直送 `post_to_worker` 繞過主執行緒、raw UTF-16 含 lone surrogate、opaque origin 雙閘、`IDBRequest → IDBTransaction → IDBDatabase` 冒泡、explicit `abort()` 維持 `tx.error === null`、explicit `commit()` 於仍有未決請求／回填時延後送出且進入 `Committing` 後例外不中止交易、`VersionChange`→`ack`→`Blocked`、`unload_document` 釋放連線鎖與 microtask checkpoint 後 `deactivate_pending_transactions`、GC 保活） | `cargo test -p browser --lib render_process_host::tests::indexed_db_scope_loader_mismatch_opaque_and_stale_loader -- --exact`（1 通過）、`cargo test -p shell --test it indexed_db::`（含於 23 通過）；`mutate-stage2.toml`（16/16 抓到） |
| ObjectStore CRUD | `IDBDatabase.createObjectStore`／`deleteObjectStore`（即時清空 `index_names`）、`IDBTransaction.objectStore`（同交易實例快取）、`IDBObjectStore`（`name` 含升級改名與 `abort()` 同步 snapshot 回復、`keyPath` 快取、`indexNames`、`transaction`、`autoIncrement`、`put`/`add`/`delete`/`clear`/`get`/`getKey`/`getAll`/`getAllKeys`/`count`）、`IDBRequest.source`／快取 `result`、前置檢核先於 `StructuredSerializeForStorage`、clone 副本 `keyPath` 抽取（含 `String.length`／`Array.length` 與 getter 單次求值）、`autoIncrement` 讀取端延遲 key injection、未取消 `error` 以請求錯誤中止交易與顯式 `abort()` FIFO 結算未決請求 | `cargo test -p shell --test it indexed_db::`（含於 23 通過）；`mutate-stage3.toml` `dom_api`／`dom_js`（13/13 抓到） |
| Index 與 Cursor | `IDBObjectStore.createIndex`／`deleteIndex`／`index`／`openCursor`／`openKeyCursor`、`IDBIndex`（per-store 實例快取、改名與 `abort()` 同步回復［既有 index 還原原名、新建保留最後名稱］、`keyPath` 快取、`unique`/`multiEntry`、空新建 store 略過回填與 `ScanStoreRecords`→`PopulateIndex` 回填、`get`/`getKey`/`getAll`/`getAllKeys`/`count`/`openCursor`/`openKeyCursor`）與 `IDBCursor`／`IDBCursorWithValue`（四方向 `next`/`nextunique`/`prev`/`prevunique`、`advance`/`continue`/`continuePrimaryKey`/`update`/`delete`、同實例與同 `IDBRequest` 重用、`got_value` 防重入閘門、耗盡 `result === null` 與 `cursor.value` 惰性主鍵注入） | `cargo test -p shell --test it indexed_db::`（23/23 通過，0.32s）；`dom_api` 與 `dom_wasm` 介面 snapshot 清單同步更新（12 個 JS-only 介面，WIT 零擴張）；`mutate-stage4.toml` `dom_api`／`dom_js`（11/11 抓到） |
| 示範、情境與 WPT | `resources/demo.html`（`about:demo` `#idb-demo` 英文示範）、`tests/scenarios/indexed-db.txt` 與 `tests/scenarios/pages/indexed-db.html`；刪除 3 份既有過時 `.ini`（`serialization-via-idb.any.js.ini`、`workers/data-url.html.ini`、`workers/data-url-shared.html.ini`）；`tests/wpt/include.txt` 納管 60 份核心 `IndexedDB/` WPT（`tests/wpt/metadata/IndexedDB/` 含 55 份 `.ini` 停用 service worker 變體，僅 3 項 `Blob` 複製子測項標為 `expected: FAIL`） | `python scripts/test.py scenarios indexed-db`（1 runs, 0 failed）；3 份既有 `.ini` 對應 4 tests / 22 subtests 全過（6 項原 `FAIL` 全轉 `PASS`）；`python scripts/test.py wpt IndexedDB`（1,566 checks：1,339 subtests、227 tests，`Expected: 1,511`、`Skipped: 55`、`Unexpected: 0`，20.20s） |

## 做過的檢查

- **2026-12-09 ～ 2026-12-10 全案摘要**（commit `5d720574` 後於 branch `0182` 依序完成第 1–3 段本地 commit `a8c8c965`、`2e616faf`、`09c185b4` 與第 4 段收尾；純 safe Rust、零新增 `unsafe`、零新外部 crate，`Cargo.lock` 僅增內部 `indexed_db 0.0.1` 與 `browser -> indexed_db`；`dom_wasm` 僅補 6 個 `ExceptionName` 錯誤碼 28–33，WIT 介面零擴張）：
  - **過程中由測試與 WPT 揭露並修正的規格差異**：
    1. `IDBKeyRange.lowerBound()`／`upperBound()` 缺省邊界的 `upperOpen`／`lowerOpen` 改回傳 `true`（`crates/dom_api/src/indexed_db.rs`）。
    2. `new IDBVersionChangeEvent('versionchange', { newVersion: null })` 改經 `DictFront::dict_nullable_number`／`NullableNumber` 保留 `null` 且維持 getter 單次求值。
    3. `IDBDatabase.deleteObjectStore()` 立即清空 store handle 的 `index_names`（修掉 `transaction-abort-index-metadata-revert.any.js`）。
    4. `settle_transaction` 延後至取消登記一般交易請求之後才清除 `IDBOpenDBRequest` 交易連結，確保 abort 請求的 `error` 事件可冒泡至 `IDBDatabase`（修掉 `transaction-abort-request-error.any.js`）。
    5. 顯式 `transaction.commit()` 若仍有 `pending_requests > 0 || !pending_backfills.is_empty()` 則延後送出 `CommitTransaction`（並於 `shell` 整合測試 `cursor_update_delete_live_visibility_and_key_injection` 補上在途未取消 `add()` 衝突仍 abort 交易的斷言）；`finish_tx_event_dispatch` 於 `*lifecycle == IdbTxLifecycle::Committing` 時不因 callback 拋出例外而中止交易（修掉 `idb-explicit-commit-throw.any.js`）。
    6. 原擬納管之 `idb-explicit-commit.any.js` 因其中一項仰賴同 DB 非重疊 store 與開啟中 `readwrite` 並行而改納 `idb-explicit-commit-throw.any.js`。
  - **突變測試（合計 66/66 全數抓到；全部原檔已還原、`target/mutate/originals` 已不存在，4 份暫存 TOML `mutate-stage1.toml`–`mutate-stage4.toml` 已於定稿時刪除）**：
    - 第 1 段（`mutate-stage1.toml`，**19/19**；`engine_drops_open_blocked_event` 首輪因 move 編譯失敗修正後 `--only` 重跑 1/1 抓到）：`f64_negative_zero_not_normalized`、`f64_decode_accepts_raw_negative_zero`、`utf16_decode_accepts_noncanonical_3byte`、`key_depth_off_by_one`、`key_range_allows_equal_open_bound`、`key_generator_moves_backwards`、`key_path_allows_empty_for_auto_increment`、`catalog_skips_rebuild_when_empty`、`store_savepoint_skips_rollback`、`store_add_allows_overwrite`、`store_get_all_keys_treats_zero_count_as_zero`、`store_unique_cursor_uses_max_primary_key`、`store_cursor_continue_skips_monotonic_check`、`store_delete_skips_index_cleanup`、`engine_blocks_parallel_readonly`、`engine_drops_open_blocked_event`、`engine_fires_open_blocked_before_ack`、`engine_keeps_new_db_file_on_initial_upgrade_abort`、`engine_skips_idle_lru_eviction`。
    - 第 2 段（`mutate-stage2.toml`，**16/16**；首輪 2 筆漏網：`dom_api_commit_allows_non_active` 補齊 `try/catch` 與 `unhandledrejection` 轉失敗，`dom_js_realms_gone_skips_forget_scope` 因 `frame.remove()` 先走 `unload_document` 改測 `dom_api_unload_skips_forget_scope` 並將 `realms_gone` 備援路徑記入 `docs/test-gaps.md`，`--only` 重跑 2/2 抓到）：`browser_loader_mismatch_ignored`、`browser_stale_loader_no_abort`、`renderer_worker_routing_dropped`、`dom_api_event_parent_skips_idb_bubbling`、`dom_api_open_allows_opaque_origin`、`dom_api_open_allows_version_zero`、`dom_api_explicit_abort_sets_error`、`dom_api_thrown_upgrade_does_not_abort`、`dom_api_commit_allows_non_active`、`dom_api_versionchange_skips_ack`、`dom_api_unload_skips_forget_scope`、`dom_api_key_range_absent_bound_closed`、`dom_js_sparse_array_reads_prototype`、`dom_js_detached_array_buffer_accepted`、`dom_js_listeners_threw_flag_not_recorded`、`dom_js_dict_nullable_number_coerces_null`。
    - 第 3 段（`mutate-stage3.toml`，**15/15**；首輪 3 筆因測試寫法漏網：調整 `store_accepts_stale_client_store_id` 測刪除後重用舊 ID，並為 `onupgradeneeded` 同步斷言補上 `try/catch` 與 `syncChecksPassed` 後 `--only` 重跑 3/3 抓到）：`store_accepts_stale_client_store_id`、`store_skips_key_injection_record_mode`、`dom_api_create_store_allows_duplicate_name`、`dom_api_tx_object_store_skips_identity_cache`、`dom_api_tx_object_store_ignores_scope`、`dom_api_abort_skips_sync_metadata_revert`、`dom_api_uncanceled_error_uses_abort_error`、`dom_api_settle_abort_skips_pending_request_errors`、`dom_api_revert_overwrites_created_store_name`、`dom_js_put_skips_readonly_check_before_serialize`、`dom_js_put_extracts_from_original_instead_of_clone`、`dom_js_can_inject_accepts_non_object_intermediate`、`dom_js_inject_key_skipped`、`dom_js_eval_key_path_skips_string_length`、`dom_api_deactivate_context_skips_non_upgrade`。
    - 第 4 段（`mutate-stage4.toml`，**16/16** 首輪一次抓到，總耗時 27m 01s；`dom_api_cursor_exhausted_returns_undefined` 執行前先修正縮排使其唯一匹配）：
      - `indexed_db`（5/5）：`store_accepts_stale_client_index_id`（3s）、`store_allows_placeholder_with_explicit_key`（3s）、`store_skips_cursor_per_tx_cap`（2s）、`engine_skips_backfill_barrier_on_scan`（2s）、`engine_ignores_backfill_populate_error`（2s）。
      - `dom_api`（8/8）：`dom_api_index_skips_identity_cache`（173s）、`dom_api_create_index_skips_backfill_flag`（172s）、`dom_api_revert_skips_existing_index_name`（65s）、`dom_api_revert_clears_created_index_name`（170s）、`dom_api_cursor_advance_zero_allowed`（165s）、`dom_api_cursor_continue_skips_got_value_guard`（65s）、`dom_api_cursor_cpk_allows_unique_direction`（169s）、`dom_api_cursor_exhausted_returns_undefined`（168s）。
      - `dom_js`（3/3）：`dom_js_multientry_drops_array_expansion`（179s）、`dom_js_generated_key_placeholder_omitted`（104s）、`dom_js_cursor_update_ignores_key_mismatch`（172s）。
  - **2026-12-10 最終收尾驗證（Windows 11，Rust `1.99.0`）**：
    - `python scripts/test.py wpt IndexedDB`：1,566 checks（1,339 subtests、227 tests），`Expected: 1,511`（含 `clone-before-keypath-eval.any.js.ini` 3 筆與 `idbtransaction_abort.any.js.ini` 6 筆 `Blob` 複製預期 `FAIL`），`Skipped: 55` tests（`.any.serviceworker.html`），`Unexpected: 0`（20.20s）。（前一次 32 行程重跑曾出現 2 筆 WebDriver `create_test_window` 錯誤且無 Rust panic；本次修正 `finish_tx_event_dispatch` 後全數一次通過。）
    - `cargo test -p shell --test it indexed_db::`：23/23 通過（0.32s）。
    - `python scripts/test.py scenarios indexed-db`：1 runs, 0 failed。
    - `cargo fmt --check`：通過。
    - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 warnings，30.11s）。
    - `scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`［590 份文件］）：全數通過。
    - 所有修改與新增文字檔皆為 LF 換行（無 CRLF）。
    - `cargo test --workspace --no-fail-fast`：**65 suites、6,716 通過、0 失敗、2 略過**（一次通過，9m 00s）。
  - **Merge 後後續動作提醒**：
    - 第 2–4 段於 `crates/dom/src/indexed_db.rs` 新增 9 個 `GcObject` 型別（`DomStringList`、`IdbKeyRange`、`IdbFactory`、`IdbVersionChangeEventData`、`IdbObjectStore`、`IdbIndex`、`IdbCursor`、`IdbTargetData`、`IdbContextData`），merge 回 `main` 後請於 GitHub Actions 手動觸發 `gc.yml`（以及 `matrix`／`fuzz` GC 驗證）。
    - merge 完成後請執行 `cargo clean` 清理本 RFC 重編與突變測試殘留於 `target/` 的建置產物。
