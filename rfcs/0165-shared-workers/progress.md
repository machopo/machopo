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
| 第 2 段：多 Global 泛化與 Classic `SharedWorker` | 待開始 | |
| 第 3 段：Module `SharedWorker`、自身 COEP／`crossOriginIsolated` 與 WPT／文件收尾 | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 第 1 段 1D：`PortBridge` 啟動前綁定、無 isolate 相依 `MessageCodec` 立即注入、`PortClosed` 保留 `arriving` 緩衝訊息 | `renderer` 單元測試 `port_bridge::tests::port_closed_before_import_keeps_queued_messages`、`install_port_bridge_sets_codec_before_any_engine_starts`；mutation test 2/2 caught |
| 第 1 段 1B：Tagged 128-bit `WorkerToken`、重複 token 回報 `WorkerTokenInUse`、`RequestDestination::SharedWorker`、`Sec-Fetch-Dest: sharedworker`、per-worker `LoaderParams` 與巢狀 worker COEP 繼承（含 `data:` module worker 保留 outside creator origin） | `browser` 單元測試 `render_process_host::tests::the_io_thread_hosts_blob_urls`、`nested_worker_inherits_parent_worker_coep_and_opaque_blob_partition`、`a_blob_urls_policy_container_is_its_makers`、`a_workers_request_goes_through_its_loader`；`net` `sec_fetch` 單元測試；`shell` 整合測試 `workers::nested_worker_inherits_parent_worker_coep`、`workers::a_data_module_worker_imports_for_its_page`；WPT `html/cross-origin-embedder-policy/dedicated-worker.https.html` |
| 第 1 段 1C：`BlobUrlRegistry` 授權（tuple `StorageKey`／opaque `(renderer, loader, Option<WorkerToken>)`）與回收（`(owner_renderer, Option<WorkerToken>)`）解耦、頁面↔worker 雙向 `URL.revokeObjectURL`、W3C File API 撤銷完全比對（帶 `#fragment` 不撤銷，`load`/`is_revoked` 忽略 fragment） | `net` 單元測試 `blob::tests::partitioned_by_storage_key_and_opaque_context`、`another_renderers_url_is_kept`、`revoked_by_same_partition_and_cleaned_up_by_owner`；`renderer` 單元測試 `loader::tests::blob_urls_are_registered_and_revoked`；`shell` 整合測試 `workers::page_and_worker_can_revoke_each_others_blob_urls`；WPT `FileAPI/url`（`cross-global-revoke.sub.html` 3/3 轉綠並移除 `.ini`）與 `fetch/corb/script-html-via-cross-origin-blob-url.sub.html`（1/1 轉綠並移除 `.ini`） |
| 第 1 段 1A：`worker_only` 行程不掃描系統字型且 `ThreadShared::lazy` 延遲建立 `Box<TextContext>`、`RenderProcessHosts` 的 `worker_ref_count` 保活與歸零釋放、無 tab 行程的 `handle_process_message`／`kill_renderer` 與兩階段全表 Shutdown | `renderer` 單元測試 `frame_view::tests::thread_shared_lazy_defers_text_context_init`；`browser` 單元測試 `site_instance::tests::worker_only_host_survives_add_and_releases_on_zero_refs`、`tabless_worker_host_bad_message_and_renderer_gone_clean_up`；`browser` 跨行程整合測試 `renderer_process::a_worker_only_renderer_process_starts_handles_bad_message_and_shuts_down` |
| 未動到 `crates/dom_api/src/interfaces.rs` 宣告、未提前暴露 `SharedWorker` Web API | `git status` 確認未修改 `interfaces.rs` |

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
