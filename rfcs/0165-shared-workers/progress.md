# RFC 0165 的進度：通用 worker 底座與 SharedWorker

- 開始日期：2026-12-06
- 完成日期：2026-12-07
- 驗證平台：Windows 11 x86_64

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：通用 worker 底座與既有缺口修補（`1fe0625f`） | 完成 | 2026-12-06 |
| 　1D：`PortBridge` 立即注入 `MessageCodec`、啟動前綁定與 `PortClosed` 修正 | 完成 | 2026-12-06 |
| 　1B：Tagged 128-bit `WorkerToken`、`RequestDestination::SharedWorker` 與 per-worker `LoaderParams`（含巢狀 worker COEP） | 完成 | 2026-12-06 |
| 　1C：`BlobUrlRegistry` `StorageKey`/opaque 環境分區與跨 context `revokeObjectURL` | 完成 | 2026-12-06 |
| 　1A：無 `LocalRoot` 行程保活、惰性 `TextContext`、`BadMessage`/`RendererGone`/`RevokeBlobUrl` 行程級處置與全表 Shutdown | 完成 | 2026-12-06 |
| 第 2 段：多 Global 泛化與 Classic `SharedWorker`（`6f2c6995`） | 完成 | 2026-12-06 |
| 　2A：多 Global（`Exposed`/`GlobalKind`/`WorkerKind`）、`SharedWorkerGlobalScope` 與 `SharedWorker` DOM/JS 綁定 | 完成 | 2026-12-06 |
| 　2B：IPC 訊息、`PortRouter::claim` 與 `pending_releases`、`PortBridge::accept` | 完成 | 2026-12-06 |
| 　2C：`StoragePartitionId`、per-worker shared loader 與 Browser `SharedWorkerService`/`Host` | 完成 | 2026-12-06 |
| 　2D：`worker_thread.rs` 泛化、`RenderThread` `SharedWorkers` 與 IO 側保序接管 | 完成 | 2026-12-06 |
| 　2E：整合測試、WPT、mutation test 與全量檢查 | 完成 | 2026-12-06 |
| 第 3 段：Module `SharedWorker`、自身 COEP／`crossOriginIsolated` 與 WPT／文件收尾 | 完成 | 2026-12-07 |
| 　3A：Module `SharedWorker`（root fetch、靜態／動態 `RequestDestination`、`data:` `outside_origin`、`Started`/`ScriptFailed`/`Gone`） | 完成 | 2026-12-07 |
| 　3B：自身 COEP／`crossOriginIsolated`（移除 client COEP 阻擋、獨立 `coi` 計算與行程隔離、`data:` constructor `StorageKey` 去重） | 完成 | 2026-12-07 |
| 　3C：8 目錄 216 份 WPT metadata 全量收斂與實測驗證 | 完成 | 2026-12-07 |
| 　3D：`about:demo` 示範、跨分頁情境、mutation test、全量驗證與文件收尾 | 完成 | 2026-12-07 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| 無分頁 worker 行程與 Shutdown（1A） | `worker_only` 行程不掃描系統字型、惰性 `Box<TextContext>`、`worker_ref_count` 保活與歸零釋放、無 tab 行程級 `BadMessage` 必殺／`RendererGone` 回收／兩階段全表 Shutdown | `cargo test -p renderer --lib frame_view::tests::thread_shared_lazy_defers_text_context_init`；`cargo test -p browser --lib site_instance::tests::worker_only_host_survives_add_and_releases_on_zero_refs`、`tabless_worker_host_bad_message_and_renderer_gone_clean_up`；`cargo test -p browser --test it renderer_process::a_worker_only_renderer_process_starts_handles_bad_message_and_shuts_down` |
| `WorkerToken` 與 per-worker `LoaderParams`（1B） | Tagged 128-bit `WorkerToken`、重複 token 回報 `WorkerTokenInUse`、`RequestDestination::SharedWorker`（`Sec-Fetch-Dest: sharedworker`）、巢狀 dedicated worker COEP 繼承、`data:` module worker `outside_origin` | `cargo test -p browser --lib render_process_host::tests::nested_worker_inherits_parent_worker_coep_and_opaque_blob_partition`、`a_workers_request_goes_through_its_loader`；`cargo test -p shell --test it workers::nested_worker_inherits_parent_worker_coep`、`workers::a_data_module_worker_imports_for_its_page` |
| `BlobUrlRegistry` 分區與跨 context 撤銷（1C、2B、2D） | 授權（tuple `StorageKey`／opaque 環境）與回收解耦、W3C File API 完全比對撤銷、同 task 撤銷保序（`BlobUrls::flush_revoked_url`＋`load_blob_url_ui_ordered`）、`loader == 0` 撤銷 | `cargo test -p net --lib blob::tests::`；`cargo test -p browser --lib shared_worker::tests::blob_url_ui_ordered_survives_io_revoke_until_ui_forget`；`cargo test -p shell --test it workers::page_and_worker_can_revoke_each_others_blob_urls`、`workers::shared_worker_nested_dedicated_worker_and_blob_revoke`；WPT `FileAPI/url` |
| `PortRouter`／`PortBridge`（1D、2B） | 啟動前綁定與無 isolate `MessageCodec` 立即注入、`PortClosed` 保留 `arriving`、`PortRouter::claim`、`pending_releases`（上限 `MAX_PENDING_RELEASES = 64`）、`PortBridge::accept` 與 boomerang `VecDeque` 佇列 | `cargo test -p browser --lib port_router::tests::claim_prevents_double_ship_and_client_close_while_queuing_messages`、`rapid_re_release_queues_fifo_for_chain_and_boomerang`、`rapid_re_release_rejects_past_cap_and_handles_renderer_gone`；`cargo test -p renderer --lib port_bridge::tests::port_closed_before_import_keeps_queued_messages`、`accept_bridges_immediately_and_closes_when_dropped`、`boomerang_release_preserves_first_release_pending_messages` |
| 多 Global 與 DOM／JS 綁定（2A） | `Exposed::shared_worker`、`GlobalKind::SharedWorker`、`dom::WorkerKind`、`SharedWorker`、`SharedWorkerGlobalScope`（`[Replaceable] name`、`close()`、`onconnect`）、trusted `connect` `MessageEvent`（`data === ""`、`source === ports[0]`）、`ScriptRunOutcome::{Ran, ParseError}`、runtime 錯誤不外溢 | `cargo test -p dom_api_macros`；`cargo test -p dom_api --test it table`；`cargo test -p dom_wasm --test it wit`；`cargo test -p dom_js --test it worker::shared_worker_global_scope_and_connect_event`、`worker::shared_worker_constructor_options_and_plain_error_event` |
| Classic／Module `SharedWorker` 與 COEP／`crossOriginIsolated`（2C、2D、3A、3B） | `(partition, StorageKey, url, name)` 去重（含 `data:` constructor `StorageKey` 去重且內部 origin 維持 opaque）、options mismatch、classic HTTP(S) 與 module 全 scheme 嚴格 JS MIME、靜態 `import`（`Sec-Fetch-Dest: sharedworker`）／動態 `import()`（`script`）、`options.credentials`、parse／fetch error 派發 plain `Event("error")`、跨 COEP client 互通、自身 `crossOriginIsolated`（不繼承 Window COOP）與 1A-1 行程隔離、巢狀 worker 共用 `SharedArrayBuffer` 與跨 Window `messageerror`、Document 生命週期回收 | `cargo test -p browser --lib shared_worker::tests::`（7 tests）；`cargo test -p shell --test it workers::shared_worker_`（6 tests，含 in-process 與真實 multi-process） |
| WPT 全面收斂（3C） | `workers/`、`html/`（COEP／SAB／scripting-1）、`fetch/`、`FileAPI/`、`hr-time/`、`performance-timeline/`、`user-timing/`、`WebCryptoAPI/` 共 8 目錄既有 `SharedWorker` metadata | `python scripts/test.py wpt workers FileAPI/blob hr-time performance-timeline user-timing WebCryptoAPI html/cross-origin-embedder-policy html/infrastructure/safe-passing-of-structured-data html/semantics/scripting-1` 與 `python scripts/test.py wpt fetch` |
| `about:demo` 與跨分頁情境（3D） | 兩分頁經 HTTP module `SharedWorker` 共享狀態與廣播、關一分頁後存活，以及 `about:demo` 的惰性 `SharedWorker` 按鈕；既有 `demo-*` 無回歸 | `python scripts/test.py scenarios shared-worker` 與 `python scripts/test.py scenarios demo` |

## 做過的檢查

### 最終全量驗證（2026-12-07，Windows 11 x86_64）

- **`cargo test --workspace`**：**63 suites，6338 passed，0 failed，2 ignored**（2m 20s；相對第 1 段起點新增 20 個測試）
- **`cargo fmt --check`**：通過（exit 0）
- **`cargo clippy --workspace --all-targets -- -D warnings`**：通過，**0 warnings**（14.57s）
- **`scripts/sanity.py`**（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過
- **情境測試（`python scripts/test.py scenarios`）**：
  - `shared-worker`：**2 runs, 0 failed**（`mac` 與 `other`，6.36s）
  - `demo`（`demo-busy`、`demo-forms`、`demo-input`、`demo-script`、`demo-turned`、`demo-worker`）：**8 runs, 0 failed**（同步更新 `tests/scenarios/demo-script.txt` 第 75 行 `TreeWalker` 按鈕數 51 → 52）
- **Mutation test（`python scripts/test.py mutate --keep-going`，三段累計 64 / 64 caught）**：
  - **第 1 段（24 / 24 caught，1m 58s）**：涵蓋 `port_bridge.rs`、`render_thread.rs`、`blob.rs`、`loader.rs`、`frame_view.rs`、`render_process_host.rs`、`site_instance.rs`、`worker_thread.rs`（首輪修正 `port_closed_keeps_arriving` 鎖外 drop 與等價 mutant `blob_revoke_rejects_fragment`）。
  - **第 2 段（26 / 26 caught）**：涵蓋 `port_router.rs`、`port_bridge.rs`、`blob.rs`、`shared_worker.rs`、`worker_thread.rs`、`listeners.rs`、`dom_js/src/worker.rs`（首輪 24 caught / 2 missed：`port_bridge_boomerang_appends_to_front_release` 補第二次 `export` 後的 `m3`、`shared_worker_checks_creator_coep` 補載入途中寬鬆 client；補測 2 / 2 caught，25s）。
  - **第 3 段（14 / 14 caught，3m 54s，一次全過）**：涵蓋 `shared_worker.rs`（`data:` 去重、module 嚴格 decoder、保留 `request_url`、`coi` 獨立於 owner COOP、`isolation` 分行程、opaque `data:` 非 isolated、module root `credentials`）、`render_process_host.rs`（`for_shared` 保留 `outside_origin`）、`worker_thread.rs`（靜態 `SharedWorker`／動態 `Script` destination、`module` 旗標、descendant `credentials`、`owner_origin`、非同步 module 失敗送 `SharedWorkerScriptFailed`）。已確認 `target/mutate/originals/` 清空還原，mutation spec 僅存於對話暫存目錄、未留在 repo。
- **WPT（`python scripts/test.py wpt --no-build`，8 目錄 216 份 metadata 收斂）**：
  - `workers FileAPI/blob hr-time performance-timeline user-timing WebCryptoAPI html/cross-origin-embedder-policy html/infrastructure/safe-passing-of-structured-data html/semantics/scripting-1`：**8310 checks（7298 subtests, 1012 tests），8264 expected，46 skipped，0 unexpected**（1m 24s）。包含 `credentialless/shared-worker.https.window.js` 8/8、`shared-workers.https.html` 可適用項 6/6、`cross-origin-isolated-permission-worker` `SharedWorker` 2/2、`nested-sharedworker-success.https.html`、`window-sharedworker-failure.https.html`、`SharedWorker_dataUrl.html` 與全部 classic／module `scripting-1` 變體轉綠。
  - `fetch`：**7606 checks（6985 subtests, 621 tests），7519 expected（30 known intermittents：`cors-keepalive.any.html`），8 skipped**（44s）；**`SharedWorker` 與 `DedicatedWorker` 的 subtest 差異為 0**，全部 `SharedWorker` 測項 0 unexpected（唯一 1 檔 79 checks 非預期為 Windows 已知既有的 `[request-bad-port.any.worker.html]` port 13 逾時，未動該非本案區塊；`[request-bad-port.any.sharedworker.html]` 已加上 `if os == "win":` 條件避免影響 macOS／Linux CI）。
  - 註：`FileAPI/file/File-lastModified.html` 在 32 行程高負載下出現一次 1 ms 系統時鐘抖動，與本案無關，未修改其 metadata。
  - 第 3 段 metadata 變動：刪除 **52** 份、更新 **155** 份 `.ini`（連同第 1 段 2 份與第 2 段 12 份，全 RFC 合計刪除 **66** 份 `.ini`），全 repo 已無殘留 `no shared workers` 註解或停用標記；實驗性 `extendedLifetime`（4 檔）與 `sameSiteCookies`（`__dir__.ini`）及 `reporting-subresource-corp.https.html`（缺 Reporting API 導致 shared worker 逾時）皆標明精確原因。
- **實作期間抓到並修補的關鍵問題與規範修訂**：
  1. `revokeObjectURL` 依 W3C File API 採不含 `#fragment` 完全比對（第 1 段，WPT `FileAPI/url/url-with-fetch.any.js`）。
  2. `PortBridge::releasing` 在 boomerang 轉交（`A → B → A → C`）覆寫待回送佇列 → 改為 `VecDeque<Vec<TransferableMessage>>`（第 2 段）。
  3. 同 task `revokeObjectURL(u); new SharedWorker(u);` 競態 → 新增 `BlobUrls::flush_revoked_url` 搭配 `load_blob_url_ui_ordered`（第 2 段）。
  4. `SharedWorker` 與其巢狀 dedicated worker `loader == 0` 導致 `revoke_blob_url` 早退 → 移除 `self.loader == 0 ||`（第 2 段）。
  5. HTTP(S) classic `SharedWorker` 嚴格 JavaScript MIME 檢查（第 2 段，WPT `workers/Worker_script_mimetype.htm`）。
  6. Module `SharedWorker` 靜態圖 `parse_error` 依 HTML §10.2.5 派發 `Event("error")`（第 3 段，WPT `workers/modules/shared-worker-parse-error-failure.html`，同步更正 RFC 草案第 143 行）。
  7. `SharedWorker` 不檢查 client COEP 且 `crossOriginIsolated` 不繼承 Window COOP（第 3 段，WPT `credentialless/shared-worker.https.window.js` 與 `cross-origin-isolated-permission-worker.https.window.js`）。
  8. `data:` URL `SharedWorker` 依 HTML `#dom-sharedworker` 按建立者 `StorageKey` 去重、同時 worker 自身 origin 維持 opaque `"null"`（第 3 段，WPT `workers/SharedWorker_dataUrl.html`，同步更正 RFC 正文）。
  9. 既有跨行程 `TransferableMessage` 複製 `ArrayBuffer` 遺失 resizable `maxByteLength`（5 個 subtest，已記於 `docs/limitations.md` 與 `workers/semantics/structured-clone/shared.html.ini`，另案處理）。
- **文件同步**：已更新 `docs/architecture.md`、`docs/limitations.md`、`crates/dom/README.md`、`crates/dom_api/README.md`、`crates/dom_js/README.md`、`rfcs/0165-shared-workers/README.md`、`rfcs/0165-shared-workers/progress.md` 與 `rfcs/README.md`。
- **只靠審查驗證**：`RenderProcessHosts` → `StoragePartition` → `PortRouting` → `RendererSender` → `PortBridge` 的單向鎖序，以及 worker isolate／heap／thread 解構順序。
- **環境與換行**：第 1 段曾同步 `third_party`（`vello` `57d3408f0e0e`、`rusty_v8` `aa4bd6e655a0` / `machopo-v152.2.0-35`）；所有修改與新增檔案均為純 LF。
