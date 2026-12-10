# RFC 0188 的進度：`Blob`/`File` structured clone 與 IndexedDB schema v2 Blob 儲存／GC

- 開始日期：2026-12-10

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：同行程 structured clone、`PerformanceEntry.detail` 與本機 `history.state` | 完成 | 2026-12-10 |
| 第 2 段：跨行程 `window.postMessage`／`MessagePort`／`SharedWorker` 與 `history.state` | 待辦 | — |
| 第 3 段：`blob_storage` `BlobItem::Reader` 與 `indexed_db` schema v2／active lease GC 核心 | 待辦 | — |
| 第 4 段：`IndexedDbHost` 串接、DOM key path／backfill、WPT 納管與文件定稿 | 待辦 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 同行程 clone | `dom::StoredSerializedValue`、`serialize.rs` `BLOB_INDEX_TAG = b'b'` 與 `Vec<dom::BlobData>` 側表（`[b, b]` 身分保留、`File`/`Blob` 還原、transfer list 仍丟 `DataCloneError`），涵蓋 `structuredClone`、同行程 `postMessage`／`MessagePort`、`DedicatedWorker`、`PerformanceEntry.detail` 與本機 `history.state` | `dom_js --test it blobs::`（7 通過，含 `structured_clone_messaging_performance_detail_and_history_state_preserve_blobs_and_files` 與 `cross_process_blob_message_locks_until_wire_support_exists`）、相關 5 組 `dom_js --test it`（68 通過）、`mutate-stage1.toml`（6/6 抓到）與 18 份 WPT 回歸（1,064 expected、2 skipped、0 unexpected；清掉 156 項 `UNEXPECTED-PASS` 與 2 份 `UNEXPECTED-OK`） |
| 跨行程與歷史 | `protocol::blob::{BlobDataWire, WireFileInfo, SerializedBlob}`、送端保活 `RemoteBlob`、收端即時領養 `WireBlobId::Host`（含關閉 port 釋放 grant）、Browser `ResolvedBlob`（`<= 64 KiB` inline、`> 64 KiB` 進 `BlobStorageContext`）、`IoThreadHost`／`PortRouter`／`PortReleaseDone` 與 `FrameNavigationEntry` | 待第 2 段 |
| SQLite v2 與 GC | `rusqlite` `"blob"` feature、`blob_storage` `BlobItem::Reader`、IndexedDB `DB_SCHEMA_VERSION = 2`（`next_blob_number`、`blobs`、`record_blobs`、`Catalog` `1..=2`、磁碟與 `:memory:` 同路徑）、`active_blobs` 延遲 `DELETE ... WHERE NOT EXISTS`、開庫孤兒清掃、`deleteDatabase` 退休檔與 LRU 驅逐後惰性重開 | 待第 3 段 |
| IDB 串接與 WPT | `IndexedDbHost` per-transaction FIFO pre-fetch 閘門（防自複製死鎖）、`router → blobs.state` 斷線競態閉合、DOM key path `Blob.{size,type}`／`File.{name,lastModified}`、`versionchange` index backfill、跨重啟／刪庫續讀端對端測試、既有 `.ini` 收斂與上游 `IndexedDB/` blob／file WPT 納管 | 待第 4 段 |

## 做過的檢查

- 2026-12-10：草稿定案並排程（確認 `0-1A`、`0-2A`、`0-3C1`、`0-4A`、`0-5A`，分 4 段落地；基準 `main` `6850343f`，因 `origin/main` `6e0b4066` 已排入 RFC 0187，順延重編為 RFC 0188 並推送至 `origin/main` `7e2598ec`）。
- 2026-12-10（Windows 11，Rust `1.99.0`，branch `0188`，基準 `7e2598ec`）：第 1 段完成 `dom::StoredSerializedValue`（`crates/dom/src/{blob,frame,history,lib,message,performance}.rs`，`BlobBacking`／`BlobData` 補齊 `PartialEq, Eq`）、`dom_api`（`crates/dom_api/src/{history,typed}.rs` 切換 `Serialized` 與 `SerializedState` 為 `dom::StoredSerializedValue`，`traverse_within_document`／`restore_history` 暫保留 `Option<Vec<u8>>` 以待第 2 段接通跨行程歷史 IPC）、`dom_js`（`crates/dom_js/src/serialize.rs` 新增 `BLOB_INDEX_TAG = b'b' as u32`、`Transferred.blobs`、`ForMessage.cloned_blobs`、`FromMessage.blobs`、`serialize_for_storage -> Option<dom::StoredSerializedValue>`、`serialize_for_storage_bytes`［供 `crates/dom_js/src/indexed_db.rs` 於第 4 段前維持造訪當下擲 `DataCloneError`］與 `deserialize_stored`；`into_transferable` 遇非空 `blobs` 暫回 `locked_message(ports)` 觸發 `messageerror` 以待第 2 段；`front.rs` 與 `info_front.rs` 接通 `dict_serialized`、`serialized_state_arg`、`history_state` 與 `entry_detail`）與 `renderer`（`crates/renderer/src/render_thread/documents.rs` 送出 `DidCommitSameDocumentNavigation` 時暫略過含 `blobs` 之 `state` 以待第 2 段）。純 safe Rust、零新增 `unsafe`、零新增 `GcObject`、零 `Cargo.toml`/`Cargo.lock` 變動、`dom_wasm` WIT 零擴張。
  - 單元與整合測試：`cargo test -p dom_js --test it blobs::` 7/7 通過（0.02s，含新增 `structured_clone_messaging_performance_detail_and_history_state_preserve_blobs_and_files` 與 `cross_process_blob_message_locks_until_wire_support_exists`）；`dom_js --test it` 相關套件 `history::`／`messages::`／`performance::`／`remote_message::`／`worker::` 68/68 通過（0.08s）。
  - 突變測試（`python scripts/test.py mutate rfcs/0188-blob-structured-clone-and-idb-storage/mutate-stage1.toml --keep-going`，總耗時 13m49s）：**6/6 全數抓到**（原檔已全數還原，`target/mutate/originals` 已不存在）：
    - `serialize_into_transferable_skips_blob_lock`（77s）
    - `serialize_write_host_object_skips_blob`（176s）
    - `serialize_read_host_object_skips_blob`（168s）
    - `serialize_message_has_transferred_ignores_blobs`（167s）
    - `serialize_for_storage_drops_blobs`（165s）
    - `deserialize_stored_drops_blobs`（71s）
  - 暫存檔 `rfcs/0188-blob-structured-clone-and-idb-storage/mutate-stage1.toml` 留存至第 4 段整份 RFC 收尾時一併刪除。
  - WPT 收斂與驗證：
    - 刪除 `tests/wpt/metadata/webmessaging/Channel_postMessage_Blob.any.js.ini`（`.html` 與 `.worker.html` 皆 `OK`／`PASS`），並以 `MACHOPO_UPDATE_EXPECTATIONS=1 --no-build` 清除 `structured-clone.any.js.ini`、`messagechannel.any.js.ini`、`window-postmessage.window.js.ini` 與 `workers/semantics/structured-clone/dedicated.html.ini` 共 156 項新通過之 `Blob`/`File` 子測項（合計刪減 474 行，並同步更新前 3 份檔頭註解移除已通過之 `Blob, File`）。
    - 複跑上述 5 組 WPT 與 `IndexedDB/clone-before-keypath-eval.any.js`、`IndexedDB/idbtransaction_abort.any.js`（共 18 tests、1,066 checks）：**1,064 expected、2 skipped、0 unexpected**（15.91s）。
    - `workers/semantics/structured-clone/shared.html`（跨行程 `SharedWorker`）：因第 1 段 `into_transferable` 暫將含 `Blob` 跨行程訊息標為 `locked_to_agent_cluster`（觸發 `messageerror` 而非同步拋錯），執行時逾時於 `Blob basic`；先不修改其 `.ini`，留待第 2 段跨行程 `MessagePort` 打通後一併收斂。
  - 靜態與格式檢查：`cargo fmt --check` 通過；`cargo clippy --workspace --all-targets -- -D warnings` 通過（0 warnings，54.98s）；`scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）通過；所有變更檔皆為 LF。
  - 全 workspace 測試：`cargo test --workspace --no-fail-fast` 涵蓋 67 suites（編譯 3m23s、總耗時 6m41s；初跑 6,879 通過、2 失敗、2 略過；2 筆失敗皆為 `shell --test it` 於 973 項平行負載下與本段無關之既有時序雜訊：`automation_pipe::a_client_not_reading_doesnt_hold_machopo_up` `10.99666s` 與 `automation_pipe::the_profiler_samples_the_pages_script` `[21300, 6263]`，單獨執行已編譯測試檔 `--exact` 分別於 `2.10s` 與 `3.37s` 通過）。合計覆蓋 67 suites、6,881 通過、0 失敗、2 略過。
