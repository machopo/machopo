# RFC 0257 的進度：統一 `dom`／`dom_api` 與 `renderer` 的宿主交握介面

開始日期：2026-12-21
完成日期：2026-12-21（Windows 11）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`dom` 層 `DomSink` 整併與 `teardown_execution_context` 底座 | 完成 | 2026-12-21 |
| 第 2 階段：`dom_api` 窄 trait 去重、3 組 Bundle 接線與 `Storage`/`Cookie` 即時推入 | 完成 | 2026-12-21 |
| 第 3 階段：清理路徑收斂、Worker `WorkerRuntime`＋RAII Guard 與收尾 | 完成 | 2026-12-21 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `dom` 即時推入與執行環境清理底座 | `dom::DomSink` 與 `DomRuntimeConfig` 整併 6 類命令（WebCrypto、WebSocket、EventSource、BroadcastChannel、CanvasEncode、ImageBitmapJob）、`RecordingDomSink` 與 `Cx::teardown_execution_context` | `cargo test -p dom sink::tests`、`cargo test -p dom_api lifecycle::tests::unload_document_tears_down_transports_idb_and_stream_ports`、`cargo test -p renderer renderer_dom_sink_dispatches_canvas_encode_and_image_bitmap_immediately` |
| `dom_api` 窄 trait 去重與即時推入 | `StreamSink`（合併 `BlobReadSink`＋`FetchStreamSink`）、Worker 共用 `IndexedDbSink`、engine 級 `StorageHost`、`InputMonitor` 原地槽位更新（`DrawnDocumentSlot`）、`Storage`/`Cookie` 經 `OpFront` 即時推入與 `Microtasks::{STORAGE_LISTENERS, SCRIPTS}` | `cargo test -p dom --test it storage::storage_listeners_and_scripts_microtask_bits_are_precise`、`cargo test -p dom_js --test it multi_local_root::storage_and_cookies_push_immediately_and_share_engine_storage_host`、`cargo test -p dom_js worker::tests::worker_uses_shared_indexed_db_sink_and_teardown_cleans_local_state`、`cargo test -p renderer pending_user_input::tests::monitor_reflects_drawn_document_updates_in_place`、`cargo test -p renderer blob::tests`、`cargo test -p renderer fetch_stream::tests` |
| 3 組 Host Bundle 接線與 `dom_wasm` 簡化 | `CommonThreadHosts`、`MainThreadHostBundle`、`LocalRootHostBundle`（`OpenedPage` 共用）、`WorkerHostBundle`、`dom_js::Caches` 單一 `Box<HostServices>` 與 `WasmEngine` 僅消費所需宿主 | `cargo test -p dom_wasm --test it engine::bind_hosts_drops_js_only_hosts_and_keeps_wasm_hosts`、`cargo test -p dom_js --test it multi_local_root`、`cargo test -p dom_js --test it worker` |
| LocalRoot 與 `HostServices` 清理對齊 | `destroy_local_root` 結算待決 fullscreen／storage-access promises、經 `realms_gone` 清理 IndexedDB `ForgetScope`／stream ports／遠端 blob 讀取（不影響共存 local root）、`swap_local_root_to_remote` 維持 `WindowProxy` 交接順序、以及 `HostServices::drop` 取消剩餘 `blob_reads.pending` | `cargo test -p dom_api --test it frame_ops::`、`cargo test -p dom_js --test it multi_local_root::destroy_local_root_cleans_idb_stream_ports_blob_reads_and_promises_without_touching_peer`、`cargo test -p dom_js --test it multi_local_root::swap_local_root_to_remote_preserves_window_proxy_while_cleaning_host_state`、`cargo test -p dom_js --test it multi_local_root::dropping_engine_cancels_remaining_pending_remote_blob_reads` |
| Worker `WorkerRuntime` RAII 清理與 CSP drain | Dedicated／Shared Worker 共用 `WorkerRuntime` 與 `impl Drop for WorkerRuntime`（正常關閉、頂層 `self.close()`、腳本語法錯誤、`shared.stopping()` 早退皆依序執行 `teardown`、`drain_pending_csp_reports`、`ws.abort_all()`＋`ws.finish_worker()` 先於 `event_sources.abort_all()` 與 `workers.terminate_all()`）與每拍 `drain_pending_csp_reports` | `cargo test -p dom_js worker::tests::drain_pending_csp_reports_empties_worker_report_queue`、`cargo test -p renderer worker_thread::tests::worker_runtime_raii_tears_down_on_all_early_exits_and_drains_csp_reports` |

## 做過的檢查

- **Mutation test（合計 39/39 caught，全數原檔確認還原，暫存 spec 已於 repo 外管理不留檔）**：
  - 第 1 階段（14/14 caught）：涵蓋 `DomSink` 6 類派發、`DomRuntimeConfig`、`Cx::teardown_execution_context`、`discard_one_document`、`set_frame_document`、`lifecycle::unload_document` 與 `RendererDomSink`；首輪 2 個漏網突變由新增 `dom::sink::tests` 與 `dom_api::lifecycle::tests` 精準補齊。
  - 第 2 階段（15/15 caught）：涵蓋 `Microtasks::{SCRIPTS, STORAGE_LISTENERS}`、`Storage`/`Cookie` 即時推入（`dom_api` 與 `dom_js` `OpFront`）、`open_storage_area` 的 `local_root`/`frame` 區分、`Host::send_indexed_db`、`V8WorkerEngine::teardown`、`WasmEngine::local_root_bind_hosts`、`PendingUserInputMonitor` 原地槽位讀取與 `RendererStreamSink`；首輪 3 個漏網突變由補齊動態 `<script>`、Worker `UpgradeNeeded` `ScriptHost::send_indexed_db` 與真實 `RendererStreamSink` 測試全數抓獲。
  - 第 3 階段（10/10 caught）：涵蓋 `destroy_local_root` 的 `settle_gone_promises`／`realms_gone`、V8 `realms_gone` 逐項清理（`teardown_execution_context`、IDB `ForgetScope`、stream ports、`blob_reads.pending` 與 `when_defined`）、`HostServices::drop` 取消剩餘 blob 讀取、`V8WorkerEngine::drain_pending_csp_reports` 與 `WorkerRuntime::drop` 主動呼叫 `engine.teardown()`／`ws.finish_worker()`（先於 `event_sources.abort_all()` 與 `workers.terminate_all()`）；首輪 2 個漏網突變由改以雙引擎避開每 `ExecutionContext` CSP 去重，以及斷言 `ws_done_pos < es_cancel_pos`（區分 `WorkerRuntime::drop` 主動送出與 `WebSocketManager::drop` 兜底）重跑全數抓獲。
- **靜態、格式與文件檢查（2026-12-21）**：
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（0 警告）、全部修改檔案 LF 行尾檢查皆通過。
  - `python scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`numerics`、`unsafe`、`tests`、`docs`）皆通過。
- **全 workspace 測試（2026-12-21，Windows 11，釘住 toolchain）**：
  - `cargo test --workspace --no-fail-fast`：所有改動 crate 全數通過（`dom` 41+390、`dom_api` 87+277、`dom_js` 11+1063+1、`dom_wasm` 14+84、`renderer` 372），其餘 workspace crate 除兩項既有 Windows 環境現象外全數通過：
    - `html::xml::billion_laughs_and_circular_entities_fail_fast` 在 Windows debug build 下 wall-clock 超過 2 s 斷言（既有與本 RFC 無關）。
    - `shell` `automation_pipe`（`discovery_tells_of_the_tabs`、`the_machopo_domain_uses_the_window`、`the_profiler_samples_the_pages_script`）於全 workspace 高併發負載下逾時／閃爍，單獨以 `--test-threads=1` 重跑全數通過（4.36 s）。
- **WPT 回歸測試（2026-12-21，Windows 11，涵蓋本 RFC 牽動之 9 個目錄）**：
  - `websockets/`、`eventsource/`、`webmessaging/broadcastchannel/`：918 tests（2,653 checks），277 skipped，0 unexpected。
  - `IndexedDB/`：245 tests（1,617 checks），57 skipped，0 unexpected。
  - `workers/`：336 tests（1,869 checks），24 skipped，0 unexpected（1 已知間歇）。
  - `FileAPI/`、`WebCryptoAPI/`：291 tests（39,862 checks），2 skipped，1 unexpected（`FileAPI/file/File-lastModified.html` 差 1 ms，屬 `docs/limitations.md` 已記錄之 Windows 時鐘精度差異；單獨重跑 1/1 PASS、0 unexpected）。
  - `webstorage/`、`cookies/`：143 tests（2,722 checks），1 skipped，1 unexpected（`cookies/partitioned-cookies/partitioned-cookies-top-level-redirect.tentative.https.html` 逾時）。經以 `RUST_LOG` 與 `git log` 追蹤確認為既有問題、與本 RFC 無關：該測試的 inline `<script>` 設完 `document.cookie` 後於解析期間設定 `window.location` 觸發 `abort_for_navigation`（自 `c275cd67` 起以 `DocumentReadiness::Aborted` 結束而不觸發 `load`），其後跨站與回站轉址（navigation 3、4）皆於 ~60 ms 內順利 commit（驗證即時推入的 `document.cookie` 正常運作），但 `driver::Session::wait_for_load` 僅等待原 `loader_id="2"` 的 `Page.lifecycleEvent("load")` 致外部逾時；該測試的 `.ini` 上次更新於 `1615359e`（早於 `c275cd67`），非本 RFC 範圍故未順帶更動 `driver` 或 `.ini`。
- **效能微基準註記**：`scripts/bench.py calls` 僅支援 Linux `perf`，本機為 Windows 11 無法執行；程式碼結構已嚴格移除 `dom::Changes` 10 個欄位、將 `dom::Changes::sink` 置於尾端，並將 `dom_js::Caches` 所有冷宿主集中於尾端單一 `Box<HostServices>` 以守住熱路徑版面。
