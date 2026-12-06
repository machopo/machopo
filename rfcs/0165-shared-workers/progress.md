# RFC 0165 的進度：通用 worker 底座與 SharedWorker

開始日期：2026-12-06

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：通用 worker 底座與既有缺口修補 | 完成 | 2026-12-06 |
| 　1D：`PortBridge` 立即注入 `MessageCodec`、啟動前綁定與 `PortClosed` 修正 | 完成 | 2026-12-06 |
| 　1B：Tagged 128-bit `WorkerToken`、`RequestDestination::SharedWorker` 與 per-worker `LoaderParams`（含巢狀 worker COEP） | 完成 | 2026-12-06 |
| 　1C：`BlobUrlRegistry` `StorageKey`/opaque 環境分區與跨 context `revokeObjectURL` | 完成 | 2026-12-06 |
| 　1A：無 `LocalRoot` 行程保活、惰性 `TextContext`、`BadMessage`/`RendererGone`/`RevokeBlobUrl` 行程級處置與全表 Shutdown | 完成 | 2026-12-06 |
| 第 2 段：多 Global 泛化與 Classic `SharedWorker` | 完成 | 2026-12-06 |
| 　2A：多 Global（`Exposed`/`GlobalKind`/`WorkerKind`）、`SharedWorkerGlobalScope` 與 `SharedWorker` DOM/JS 綁定 | 完成 | 2026-12-06 |
| 　2B：IPC 訊息、`PortRouter::claim` 與 `pending_releases`、`PortBridge::accept` | 完成 | 2026-12-06 |
| 　2C：`StoragePartitionId`、per-worker shared loader 與 Browser `SharedWorkerService`/`Host` | 完成 | 2026-12-06 |
| 　2D：`worker_thread.rs` 泛化、`RenderThread` `SharedWorkers` 與 IO 側保序接管 | 完成 | 2026-12-06 |
| 　2E：整合測試、WPT、mutation test 與全量檢查 | 完成 | 2026-12-06 |
| 第 3 段：Module `SharedWorker`、自身 COEP／`crossOriginIsolated` 與 WPT／文件收尾 | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 第 1 段 1D：`PortBridge` 啟動前綁定、無 isolate 相依 `MessageCodec` 立即注入、`PortClosed` 保留 `arriving` 緩衝訊息 | `renderer` 單元測試 `port_bridge::tests::port_closed_before_import_keeps_queued_messages`、`install_port_bridge_sets_codec_before_any_engine_starts`；mutation test 2/2 caught |
| 第 1 段 1B：Tagged 128-bit `WorkerToken`、重複 token 回報 `WorkerTokenInUse`、`RequestDestination::SharedWorker`、`Sec-Fetch-Dest: sharedworker`、per-worker `LoaderParams` 與巢狀 worker COEP 繼承（含 `data:` module worker 保留 outside creator origin） | `browser` 單元測試 `render_process_host::tests::the_io_thread_hosts_blob_urls`、`nested_worker_inherits_parent_worker_coep_and_opaque_blob_partition`、`a_blob_urls_policy_container_is_its_makers`、`a_workers_request_goes_through_its_loader`；`net` `sec_fetch` 單元測試；`shell` 整合測試 `workers::nested_worker_inherits_parent_worker_coep`、`workers::a_data_module_worker_imports_for_its_page`；WPT `html/cross-origin-embedder-policy/dedicated-worker.https.html` |
| 第 1 段 1C：`BlobUrlRegistry` 授權（tuple `StorageKey`／opaque `(renderer, loader, Option<WorkerToken>)`）與回收（`(owner_renderer, Option<WorkerToken>)`）解耦、頁面↔worker 雙向 `URL.revokeObjectURL`、W3C File API 撤銷完全比對（帶 `#fragment` 不撤銷，`load`/`is_revoked` 忽略 fragment） | `net` 單元測試 `blob::tests::partitioned_by_storage_key_and_opaque_context`、`another_renderers_url_is_kept`、`revoked_by_same_partition_and_cleaned_up_by_owner`；`renderer` 單元測試 `loader::tests::blob_urls_are_registered_and_revoked`；`shell` 整合測試 `workers::page_and_worker_can_revoke_each_others_blob_urls`；WPT `FileAPI/url`（`cross-global-revoke.sub.html` 3/3 轉綠並移除 `.ini`）與 `fetch/corb/script-html-via-cross-origin-blob-url.sub.html`（1/1 轉綠並移除 `.ini`） |
| 第 1 段 1A：`worker_only` 行程不掃描系統字型且 `ThreadShared::lazy` 延遲建立 `Box<TextContext>`、`RenderProcessHosts` 的 `worker_ref_count` 保活與歸零釋放、無 tab 行程的 `handle_process_message`／`kill_renderer` 與兩階段全表 Shutdown | `renderer` 單元測試 `frame_view::tests::thread_shared_lazy_defers_text_context_init`；`browser` 單元測試 `site_instance::tests::worker_only_host_survives_add_and_releases_on_zero_refs`、`tabless_worker_host_bad_message_and_renderer_gone_clean_up`；`browser` 跨行程整合測試 `renderer_process::a_worker_only_renderer_process_starts_handles_bad_message_and_shuts_down` |
| 未動到 `crates/dom_api/src/interfaces.rs` 宣告、未提前暴露 `SharedWorker` Web API | `git status` 確認未修改 `interfaces.rs` |
| 第 2 段 2A：多 Global（`Exposed::shared_worker`、`GlobalKind::SharedWorker`、`dom::WorkerKind`）、`SharedWorker`（`[Exposed=Window]`）與 `SharedWorkerGlobalScope`（`[Exposed=SharedWorker]`、`[Replaceable] name`、`close()`、`onconnect`）、trusted `connect` `MessageEvent`（`data == ""`、`source == ports[0]`、未 start port）、`ScriptRunOutcome::{Ran, ParseError}` 與 runtime 錯誤不外溢 `SharedWorker.onerror` | `dom_api_macros` 單元測試、`dom_api` `table`、`dom_wasm` `wit`、`dom_js` 整合測試 `worker::shared_worker_global_scope_and_connect_event` 與 `worker::shared_worker_constructor_options_and_plain_error_event` |
| 第 2 段 2B：IPC 訊息（`CreateSharedWorker`／`SharedWorkerConnect`／`TerminateSharedWorker`／`SharedWorkerError` 與 `ConnectSharedWorker`／`SharedWorker{Started,ScriptFailed,Gone}`）、`PortRouter::claim` 與 `pending_releases`（上限 `MAX_PENDING_RELEASES = 64`）、`PortBridge::accept` 與 boomerang `VecDeque` 佇列、`NetworkContext::load_blob_url_ui_ordered` | `browser` 單元測試 `port_router::tests::claim_prevents_double_ship_and_client_close_while_queuing_messages`、`rapid_re_release_queues_fifo_for_chain_and_boomerang`、`rapid_re_release_rejects_past_cap_and_handles_renderer_gone`；`renderer` 單元測試 `port_bridge::tests::accept_bridges_immediately_and_closes_when_dropped`、`boomerang_release_preserves_first_release_pending_messages` |
| 第 2 段 2C：`StoragePartitionId`、per-worker standalone shared loader、UI-thread `SharedWorkerService` 狀態機（`FetchingScript` → `Starting` → `Running`）、`(partition, StorageKey, url, name)` 去重、`data:` 不共用、options mismatch／COEP 檢查、`(partition, StorageKey, isolation)` worker-only 行程共用與 Document 導覽／移除／關閉回收 | `browser` 單元測試 `shared_worker::tests::deduplicates_by_partition_storage_key_url_name_and_never_shares_data_urls`、`options_mismatch_and_invalid_urls_reject_client_and_drop_port`、`ports_wait_until_started_and_script_failed_rejects_all_pending`、`pools_worker_process_and_sync_close_drops_port_without_error`、`coep_mismatch_rejects_incompatible_worker_and_stricter_client`、`blob_url_ui_ordered_survives_io_revoke_until_ui_forget` |
| 第 2 段 2D：`worker_thread.rs` `SharedWorkers`、IO 側 `SharedWorkerConnect` 同步呼叫 `PortBridge::accept`、`BlobUrls::flush_revoked_url` 同 task 撤銷保序、`loader == 0` 允許 `revokeObjectURL`、classic HTTP(S) 主腳本嚴格 JavaScript MIME 檢查（`decode_classic_worker_script`） | `shell` 整合測試 `workers::shared_worker_connect_options_data_blob_and_errors`、`workers::shared_worker_nested_dedicated_worker_and_blob_revoke`、`workers::shared_worker_multi_tab_and_process_reuse_in_process`、`workers::shared_worker_multi_tab_and_process_reuse_multi_process` |
| 第 2 段 2E：既有啟用 WPT 無回歸、newly-passing `SharedWorker` 測試轉綠移除 `.ini` | `python scripts/test.py wpt workers` 1423 checks（336 tests）、0 unexpected；定向 6 檔 WPT 38 checks、0 unexpected |

## 做過的檢查

### 2026-12-06 — 第 1 段完成（Windows 11 x86_64）

- 環境同步：`python scripts/ci.py third-party`（對齊 `vello` 至 `57d3408f0e0e`、`rusty_v8` 至 `aa4bd6e655a0` / `machopo-v152.2.0-35`）
- `cargo test --workspace`：**63 suites，6318 passed，0 failed，2 ignored**（2m 28s）
- `cargo fmt --check`：通過（exit 0）
- `cargo clippy --workspace --all-targets -- -D warnings`：通過，0 warnings（9.67s）
- `python scripts/test.py mutate --keep-going`（24 mutants，14 test commands，涵蓋 `port_bridge.rs`、`render_thread.rs`、`blob.rs`、`loader.rs`、`frame_view.rs`、`render_process_host.rs`、`site_instance.rs`、`worker_thread.rs`）：**24 of 24 caught**（1m 58s）
  - 備註：首次試跑發現 2 筆規格問題並修正（`port_closed_keeps_arriving` 改在鎖外 drop `arriving` 避免重入鎖死鎖；`blob_revoke_rejects_fragment` 原刪去 `fragment().is_some()` 檢查屬等價 mutant，改為突變 `exact_key(url)` → `key(url)` 並補上 `blob_forget_rejects_fragment`）
- 相關 WPT（`python scripts/test.py wpt`）：
  - `FileAPI/url` + `html/cross-origin-embedder-policy/dedicated-worker.https.html`：124 checks（107 subtests, 17 tests），121 expected，3 skipped，0 unexpected（19.83s）；`cross-global-revoke.sub.html` 3/3 通過，移除 `tests/wpt/metadata/FileAPI/url/cross-global-revoke.sub.html.ini`；初版對 `revokeObjectURL` 去除 fragment 被 `url-with-fetch.any.{html,worker.html}` 攔下並依 W3C File API 改回完全比對（同步修訂 RFC README 1-b-1 備註）
  - `fetch/corb/script-html-via-cross-origin-blob-url.sub.html`、`fetch/api/basic/scheme-blob.sub.any.js`、`fetch/range/blob.any.js`、`workers/interfaces/WorkerUtils/importScripts/blob-url.worker.js`、`html/cross-origin-opener-policy/coep-blob-popup.https.html`、`html/cross-origin-embedder-policy/worker-inheritance.sub.https.html`：124 checks（116 subtests, 8 tests），124 expected，0 unexpected（7.69s）；`script-html-via-cross-origin-blob-url.sub.html` 轉綠，移除其 `.ini`
- `scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過
- 文件更新：移除 `docs/limitations.md` 中已解決的 blob URL 跨分頁／同 renderer 跨 origin 限制，以及 dedicated worker 的跨 context `revokeObjectURL`、巢狀 worker COEP 與既有過時 `keepalive` 限制條目
- `git status`／換行檢查：所有修改與新增檔案均為純 LF，尚未 commit 或 push

### 2026-12-06 — 第 2 段完成（Windows 11 x86_64）

- 設計決定：已於 `README.md` 補記第 2 段決定 `2-a-1`、`2-b-1-a`、`2-b-2-a`、`2-c-1`（編號 8–11）
- `cargo test --workspace`：**63 suites，6335 passed，0 failed，2 ignored**（6m 12s，含 3m 57s 編譯；較第 1 段新增 17 個測試）
- `cargo fmt --check`：通過（exit 0）
- `cargo clippy --workspace --all-targets -- -D warnings`：通過，0 warnings（6.68s；修正 `render_thread.rs` 的 `type-complexity`、`shared_worker.rs` 將 `HostState::FetchingScript` 的 `owner_params`/`launch` 裝箱與測試 helper `#[expect(clippy::too_many_arguments)]`、`web_contents.rs` 多餘 `return`、`port_router.rs` `assert!(..)`）
- `python scripts/test.py mutate --keep-going`（26 mutants，14 test commands，涵蓋 `port_router.rs`、`port_bridge.rs`、`blob.rs`、`shared_worker.rs`、`worker_thread.rs`、`listeners.rs`、`dom_js/src/worker.rs`）：**26 of 26 caught**
  - 首輪跑出 24 caught / 2 missed（17m 47s，含冷編譯 `-p browser` 302s 與 `-p dom_js` 170s）：
    - `port_bridge_boomerang_appends_to_front_release`：原測試在第二次 `export` 前送入在途訊息 `m2`（佇列長度 1，`front == back`），補送第二次 `export` 後的 `m3` 驗證佇列長度 2 時仍附加到 `front_mut()`。
    - `shared_worker_checks_creator_coep`：原測試只有 COEP creator 單一 client，被後續 `pending` 過濾迴圈一併擋下；補上載入途中加入的寬鬆 client，驗證 creator COEP 失敗時整份 worker 與所有等待中的 client 一起收到 `SharedWorkerError` 與 `PortClosed`。
  - 補測這 2 個 mutants：**2 of 2 caught**（25s），並確認 `target/mutate/originals/` 已清空還原。
- 相關 WPT（`python scripts/test.py wpt`）：
  - 定向 6 檔（`workers/abrupt-completion.html`、`workers/Worker_script_mimetype.htm`、`workers/semantics/multiple-workers/exposure.any.js`、`html/cross-origin-embedder-policy/worker-inheritance.sub.https.html`、`fetch/api/request/destination/fetch-destination-worker.https.html`、`html/semantics/scripting-1/the-script-element/module/import-meta/import-meta-url.html`）：38 checks（29 subtests, 9 tests），36 expected，2 skipped，0 unexpected（7.03s）
  - `workers/` 全目錄（`--no-build`）：**1423 checks（1087 subtests, 336 tests），1311 expected（1 known intermittent：`xhr-in-moduleworker.html`），112 skipped，0 unexpected**（42s）
  - 轉綠移除 12 份 `.ini`：`html/cross-origin-embedder-policy/worker-inheritance.sub.https.html.ini`、`workers/abrupt-completion.html.ini`、`workers/name-property.html.ini`、`workers/semantics/multiple-workers/{001,004,008}.html.ini`、`workers/semantics/reporting-errors/{001,002,003,004}.html.ini`、`workers/semantics/run-a-worker/{002,003}.html.ini`
  - 收斂 2 份 `.ini`：`workers/semantics/multiple-workers/exposure.any.js.ini`、`workers/Worker_script_mimetype.htm.ini`
  - 4 份因 `SharedWorker` 錯誤依規範不外溢至 `window.onerror` 而由快速 `FAIL` 改為等待缺席之 `XMLHttpRequest` 逾時的測試（`workers/semantics/encodings/004.html.ini`、`workers/semantics/xhr/{003,004,006}.html.ini`）比照 `opaque-origin.html.ini` 標為 `disabled:`
  - `workers/semantics/structured-clone/shared.html.ini`：107/152 subtests 通過，其餘 40 項與 `dedicated.html.ini` 相同，另 5 項為既有的跨行程 `TransferableMessage` 複製 `ArrayBuffer` 遺失 resizable `max_byte_length` 限制（保留啟用以守住 107 個跨行程 subtest）
- 測試過程中發現並修補的 bug：
  - `PortBridge::releasing` 在 boomerang 轉交（`A → B → A → C`）時會覆寫前一次尚未完成 `PortReleased` 的待回送訊息 → 改為 `HashMap<PortId, VecDeque<Vec<TransferableMessage>>>`
  - 同 task 內 `URL.revokeObjectURL(u); new SharedWorker(u);` 因 `BlobUrls::revoke` 延後至 task 結束 flush 造成誤載入 → 新增 `BlobUrls::flush_revoked_url(&url)` 搭配 `NetworkContext::load_blob_url_ui_ordered` 同時保證 `create → new → revoke` 成功、`create → revoke → new` 失敗
  - `SharedWorker` 與其巢狀 dedicated worker 的 `loader == 0` 導致 `GlobalHost::revoke_blob_url` 提早 return → 移除 `self.loader == 0 ||` 條件
  - HTTP(S) classic `SharedWorker` 依 HTML 需嚴格檢查 JavaScript MIME type（被 WPT `workers/Worker_script_mimetype.htm` 攔下）→ 於 `decode_classic_worker_script` 補上檢查（不影響 dedicated worker 既有的寬鬆 MIME 規則）
- `scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過
- 文件更新：更新 `docs/limitations.md`（補記 classic `SharedWorker` 現況與仍缺的 module／`extendedLifetime`／`sameSiteCookies`／worker DevTools target，以及跨行程 `ArrayBuffer` transfer 遺失 resizable `maxByteLength` 的既有現況）與 `rfcs/README.md` 索引列
- `git status`／換行檢查：所有修改與新增檔案均為純 LF，尚未 commit 或 push
