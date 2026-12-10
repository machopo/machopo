# RFC 0188 的進度：`Blob`/`File` structured clone 與 IndexedDB schema v2 Blob 儲存／GC

- 開始日期：2026-12-10

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：同行程 structured clone、`PerformanceEntry.detail` 與本機 `history.state` | 完成 | 2026-12-10 |
| 第 2 段：跨行程 `window.postMessage`／`MessagePort`／`SharedWorker` 與 `history.state` | 完成 | 2026-12-10 |
| 第 3 段：`blob_storage` `BlobItem::Reader` 與 `indexed_db` schema v2／active lease GC 核心 | 待辦 | — |
| 第 4 段：`IndexedDbHost` 串接、DOM key path／backfill、WPT 納管與文件定稿 | 待辦 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 同行程 clone | `dom::StoredSerializedValue`、`serialize.rs` `BLOB_INDEX_TAG = b'b'` 與 `Vec<dom::BlobData>` 側表（`[b, b]` 身分保留、`File`/`Blob` 還原、transfer list 仍丟 `DataCloneError`），涵蓋 `structuredClone`、同行程 `postMessage`／`MessagePort`、`DedicatedWorker`、`PerformanceEntry.detail` 與本機 `history.state` | `dom_js --test it blobs::`（7 通過，含 `structured_clone_messaging_performance_detail_and_history_state_preserve_blobs_and_files` 與 `cross_process_blob_message_locks_until_wire_support_exists`）、相關 5 組 `dom_js --test it`（68 通過）、`mutate-stage1.toml`（6/6 抓到）與 18 份 WPT 回歸（1,064 expected、2 skipped、0 unexpected；清掉 156 項 `UNEXPECTED-PASS` 與 2 份 `UNEXPECTED-OK`） |
| 跨行程與歷史 | `protocol::blob::{BlobDataWire, WireFileInfo, SerializedBlob}`、送端保活 `RemoteBlob`、收端即時領養 `WireBlobId::Host`（含關閉 port 釋放 grant 與 `PortReleaseDone` 雙向 guard）、Browser `ResolvedBlob`（`<= 64 KiB` inline、`> 64 KiB` 進 `BlobStorageContext`）、`LiveRendererGate`、`IoThreadHost`／`PortRouter` 與 `FrameNavigationEntry` | `protocol --lib blob::`（3/3）、`dom_js --test it blobs::`（7/7）、`renderer --lib port_bridge::`（13/13）、`browser --lib` 新增 4 項（4/4）、`shell --test it blob_registry::`（5/5，含跨行程 `window.postMessage`／`MessagePort`／`SharedWorker`／`history.state`）、`mutate-stage2.toml`（13/13 抓到）與定向 79 份 WPT（收斂 `shared.html.ini` 22 項 `UNEXPECTED-PASS` 後複跑 153/153 expected、0 unexpected） |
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
- 2026-12-10（Windows 11，Rust `1.99.0`，branch `0188`，基準 `b376ea02`）：第 2 段依決定 `2-1A` 打通跨行程 `Blob`/`File` structured clone（28 個異動檔 + 新增 `mutate-stage2.toml`；純 safe Rust、零新增 `unsafe`、零新增 `GcObject`、零 `Cargo.toml`/`Cargo.lock` 變動、`dom_wasm` WIT 零擴張）：
  - `protocol`（`crates/protocol/src/{blob,renderer}.rs`）：`BlobUrlData` 重命名為 `BlobDataWire`（保留 `pub type BlobUrlData = BlobDataWire`）、新增 `WireFileInfo`、`SerializedBlob`（含 `check()`）、`serialized_blobs_inline_bytes_total` 與 `serialized_blobs_valid`；`HistoryEntryParams` 新增 `blobs`，`TransferableMessage` 與 `RendererHostMsg::DidCommitSameDocumentNavigation` 新增 `blobs` 與 `resolved_blobs_token`（renderer 端 `check()` 強制 `resolved_blobs_token.is_none()` 與 `MAX_INLINE_BLOB_UPLOAD_BYTES` 上限，並將 inline `Data` 計入 `TransferableMessage::size()`）。
  - `dom_api`／`dom_js`／`dom_wasm`：`dom_api::TransferableMessage` 新增 `blobs: Vec<dom::BlobData>`（`PortBridge` 與 `MessageCodec` trait 零改動）；`ScriptEngine::{traverse_within_document, restore_history}` 改收 `Option<dom::StoredSerializedValue>`；`crates/dom_js/src/serialize.rs` 移除 `into_transferable` 的 `!blobs.is_empty()` 鎖定保護並於 `from_transferable` 保留 `blobs`。
  - `browser`（`crates/browser/src/{storage_partition,port_router,render_process_host,web_contents,navigation_controller}.rs`）：新增 `ResolvedBlobData`／`ResolvedBlob`／`ResolvedBlobs`、`resolve_serialized_blobs`（`<= 64 KiB` 保留 inline、`> 64 KiB` 透過 `blobs.register_bytes` 納入 partition 256 MiB 預算，超額或非同步註冊已轉 `Broken` 之 client alias 均降級為 `Broken` 不踢掉合法 renderer）、`ResolvedBlobStore` 與 `LiveRendererGate`（全域鎖序 `PortRouting` → `LiveRendererGate` → `BlobStorageContext`），並於 `StoragePartition::close()` 先清空 `test_blobs`、`resolved_post_bodies`、`resolved_blobs`、`ports` 再關閉 `blobs`；`PortRouter` 的 `Queued` 與 `Action::Message` 直接掛載 `Option<ResolvedBlobs>` 並計入 `PORT_QUEUE_LIMIT`；`IoThreadHost` 驗證／拒絕偽造 `resolved_blobs_token` 與 `DidCommitSameDocumentNavigation` 在 `state.is_none() || navigation_id.is_some()` 攜帶非空 `blobs`，並在 `on_channel_closed` 呼叫 `unregister_and_forget`；`WebContents` 與 `NavigationController` 保存 `FrameNavigationEntry.state_blobs` 並於送出時透過 `export_blobs_and_send` 匯出。
  - `renderer`（`crates/renderer/src/{blob,port_bridge,render_thread,render_thread/document_body,render_thread/documents}.rs`）：全 renderer 共用 `PortBridge::new` 建立的單一 `Arc<RendererBlobTransport>`（避免 `WireBlobId::Client` 衝突），且 `PortBridge::close()` 同步清空 `to_browser` 與 `blobs` 避免 `InProcess` 關閉卡住；新增 `to_serialized_blobs`、`from_serialized_blobs`、`adopt_wire_blob_guards`、`drop_unadopted_blobs`、`adopt_history_state`；`Ports::releasing` 統一為出入向訊息保存 `Vec<RemoteBlob>` guard，於 `PortReleaseDone` 入佇後才 FIFO 釋放；關閉／未知 port 或欠缺 `codec` 立即釋放 host grant；`PostMessageEvent`、`CommitNavigation`、`CommitSameDocumentNavigation` 入口先領養 host grant 再做任何早退；送出 `RouteMessageEvent`、`PostPortMessage` 與 `DidCommitSameDocumentNavigation` 均於 `send` 完成後才 drop 保活 guard。
  - 單元與整合測試：`cargo test -p protocol --lib blob::` 3/3（0.00s，含 `serialized_blobs_valid_checks_lengths_ids_and_inline_cap`）；`cargo test -p dom_js --test it blobs::` 7/7（0.02s，含更新後 `cross_process_blob_message_forwards_blob_side_table`）；`cargo test -p renderer --lib port_bridge::` 13/13（0.00s，含新增 `port_bridge_blob_grant_lifecycle_on_closed_port_release_and_close`）；`cargo test -p browser --lib` 新增 4 項（`storage_partition::tests::{resolve_serialized_blobs_threshold_budget_bounds_and_broken_client, live_renderer_gate_blocks_export_after_unregister_and_forget}`、`render_process_host::tests::io_thread_validates_blob_tokens_and_same_document_invariants`、`port_router::tests::queued_inline_blobs_count_toward_limit_and_clear_releases_leases`）4/4（0.00s）；`cargo test -p shell --test it blob_registry::` 5/5（1.27s，含新增跨行程 `cross_process_structured_clone_window_port_shared_worker_and_history`）。
  - 突變測試（`python scripts/test.py mutate rfcs/0188-blob-structured-clone-and-idb-storage/mutate-stage2.toml --keep-going`，初跑 12/13 抓到，補上 `protocol::blob::tests::serialized_blobs_valid_checks_lengths_ids_and_inline_cap` 的 `MAX_BLOB_ITEMS` / `MAX_BLOB_ITEMS + 1` 斷言後單獨重跑 `--only protocol_serialized_blobs_skips_count_limit` 通過）：**13/13 全數抓到**（原檔已全數還原，`target/mutate/originals` 已不存在）：
    - `protocol_serialized_blobs_skips_count_limit`（重跑 3s）
    - `storage_partition_inline_threshold_off_by_one`（24s）
    - `storage_partition_over_budget_errors_instead_of_broken`（7s）
    - `storage_partition_broken_client_checked_after_bounds`（7s）
    - `storage_partition_remote_slice_skips_end_check`（7s）
    - `live_renderer_gate_skips_live_check`（7s）
    - `io_thread_skips_forged_blob_token_check`（8s）
    - `io_thread_same_doc_skips_state_none_guard`（8s）
    - `io_thread_same_doc_skips_nav_id_guard`（8s）
    - `port_router_ignores_inline_blob_queue_bytes`（8s）
    - `port_bridge_closed_port_leaks_blob_grants`（17s）
    - `port_bridge_releasing_skips_host_blob_guards`（7s）
    - `port_bridge_close_keeps_blob_transport`（8s）
  - 暫存檔 `rfcs/0188-blob-structured-clone-and-idb-storage/mutate-stage2.toml` 留存至第 4 段整份 RFC 收尾時一併刪除。
  - WPT 收斂與驗證：
    - 執行 `workers/semantics/structured-clone/shared.html`、`webmessaging/Channel_postMessage_Blob.any.js`、`html/infrastructure/safe-passing-of-structured-data/messagechannel.any.js`、`html/infrastructure/safe-passing-of-structured-data/window-postmessage.window.js` 與 `html/browsers/history/the-history-interface/`（共 79 tests、995 checks）：初跑 972 expected、1 skipped、22 unexpected pass（全數位於 `/workers/semantics/structured-clone/shared.html`，0 unexpected fail）。
    - 以 `MACHOPO_UPDATE_EXPECTATIONS=1 --no-build` 移除 `tests/wpt/metadata/workers/semantics/structured-clone/shared.html.ini` 共 22 項新通過子測項（刪減 66 行，LF、無 `if os ==` 殘留），複跑 `workers/semantics/structured-clone/shared.html --no-build`：**153/153 expected（142/152 subtests passed、0 unexpected、OK）**。
  - 靜態與格式檢查：`cargo fmt --check` 通過；`cargo clippy --workspace --all-targets -- -D warnings` 通過（0 warnings，13.89s）；`scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 604 份文件）通過；所有變更檔皆為 LF。
  - 全 workspace 測試：`cargo test --workspace --no-fail-fast` 涵蓋 **67 suites、6,888 通過、0 失敗、2 略過**（一次通過，編譯 3m19s、總耗時 6m58s）。
