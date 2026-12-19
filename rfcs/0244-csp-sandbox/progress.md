# RFC 0244 的進度：CSP `sandbox` directive

開始日期：2026-12-19  
完成日期：2026-12-19（Windows 11）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：核心解析、文件導覽合併、頂層 Opaque 鎖與 COOP 聯動 | 已完成 | 2026-12-19 |
| 第 2 階段：`SharedWorker` 硬化、頂層導覽邊角與全套 WPT 收斂 | 已完成 | 2026-12-19 |

## 驗收

### 核心解析與協定

| 項目 | 怎麼驗證 |
| --- | --- |
| `site::sandbox` 型別與 `Policy::parse` 解析 `Directive::Sandbox`、無效 token 錯誤與多 policy 聯集 | `cargo test -p site sandbox` |
| `protocol::sandbox` re-export 與 `MaxWireLen` 編解碼驗證（含 `permitted_sandboxed_navigator` 訊息欄位） | `cargo test -p protocol sandbox`、`cargo test -p protocol bounded::tests::primitive_and_external_wire_bounds_match_ipc_codec`、`python3 scripts/protocol_overview.py --check` |

### 文件導覽、隔離、COOP 與歷史繼承

| 項目 | 怎麼驗證 |
| --- | --- |
| `SiteInfo::of_document` 頂層 sandboxed opaque 獨立鎖與 built-in `about:` 例外 | `cargo test -p browser --lib site_info::` |
| 頂層／子 frame `CSP: sandbox` 合併、不寫回 `pending_sandbox`、`kept_site` 重載翻轉、`about:srcdoc`/`data:`/`blob:`/`about:blank` 歷史繼承與 COOP 聯動 | `cargo test -p browser --test it content_security_policy::csp_sandbox_` |
| 移除 `<iframe sandbox>` 後 `data:` 導覽繼承發起者沙箱與 sandboxed `about:srcdoc` 自行 reload（`may_commit_srcdoc`） | `cargo test -p browser --test it content_security_policy::data_url_iframe_inherits_initiator_sandbox_and_sandboxed_srcdoc_reloads` |

### `SharedWorker` 硬化與頂層導覽邊角

| 項目 | 怎麼驗證 |
| --- | --- |
| Opaque `SharedWorker`（`data:` 與 sandboxed `blob:null/...`）鎖入獨立 opaque `SiteInfo` 且略過 `Reporting-Endpoints` 註冊；tuple `SharedWorker` 回應帶 `CSP: sandbox` 不變 opaque | `cargo test -p browser --lib shared_worker::tests::opaque_shared_worker_locks_worker_process_and_skips_reporting_source` |
| 本地 `one permitted sandboxed navigator`、收緊之 `top` 導覽判定與本地 `window.close()` 檢查 | `cargo test -p dom_js --test it window_open::sandboxed_local_permitted_navigator_and_window_close_checks` |
| 遠端 `one permitted sandboxed navigator`、拒絕導覽他頁頂層視窗與遠端父層下 local root 呼叫 `window.close()` 靜默拒絕 | `cargo test -p dom_js --test it remote_navigation::sandboxed_remote_navigation_honors_permitted_navigator_and_rejects_other_top_level`、`cargo test -p dom_js --test it remote_frame::subframe_local_root_is_distinct_from_main_frame` |
| 跨行程 `one permitted sandboxed navigator` 經 swap 與 `window.opener = null` 後維持有效，及 opaque `CSP: sandbox` 文件與同源 popup `document.open()` 不誤觸壞訊息 | `cargo test -p browser --test it content_security_policy::csp_sandbox_permitted_navigator_survives_cross_process_swap_and_opener_null`、`cargo test -p browser --lib frame_tree::tests::did_open_document_allows_same_opaque_origin_tuple_url_and_peer` |

### 跨行程通訊與 DevTools

| 項目 | 怎麼驗證 |
| --- | --- |
| 跨行程 `postMessage(..., "/")` 與 `target_origin: Some("null")` 三端拒絕 | `cargo test -p dom_js --test it remote_message::opaque_origin_remote_post_message_never_matches_slash_or_null`、`cargo test -p browser --lib route_message_event_refuses_null_target_origin_for_opaque_target` |
| DevTools `Log.entryAdded` 無效 `sandbox` token 與主／子框 `Page.frameNavigated` `securityOrigin: "://"` | `cargo test -p shell --test it devtools_log::csp_sandbox_invalid_token_is_logged_and_frame_navigated_reports_opaque_origin` |

### WPT

| 項目 | 怎麼驗證 |
| --- | --- |
| 既有 3 支 COOP＋CSP sandbox WPT 全過（移除 3 份 `.ini`） | `python3 scripts/test.py wpt html/cross-origin-opener-policy/coop-csp-sandbox.https.html html/cross-origin-opener-policy/coop-csp-sandbox-navigate.https.html html/cross-origin-opener-policy/coop-navigate-same-origin-csp-sandbox.html` |
| 整目錄納管 `content-security-policy/sandbox/` 與 sandboxing／inheritance／meta 零退步 | `python3 scripts/test.py wpt content-security-policy/sandbox/ html/browsers/sandboxing/ content-security-policy/inheritance/ content-security-policy/meta/` |

## 做過的檢查

以下檢查均於 **2026-12-19（Windows 11）** 執行完成：

- **實作期間修正的設計與發現**：
  - **COOP `refuses_sandboxed` 邊界**：實測 WPT `coop-navigate-same-origin-csp-sandbox.html`、`coop-csp-sandbox.https.html` 與 `coop-csp-sandbox-navigate.https.html` 確認 HTML §7.5.6／Chromium `EnforceCOOP` 僅檢查合併回應 CSP 前的 popup creation 沙箱（`creation_sandbox`）；回應自身同時帶 `COOP: same-origin` 與 `CSP: sandbox` 時不拒絕自己，而是以 opaque origin 觸發跨源 BCG 切換，並於其開啟未逃逸子 popup 時把沙箱寫入子 popup 的 `pending_sandbox` 從而拒絕子 popup 的 COOP 回應。
  - **Worker `CSP: sandbox` 規範對齊（`2-1A`）**：實測 WPT `content-security-policy/sandbox/shared-worker-sandbox.html`（引用 `w3c/webappsec-csp#279`）確認 `SharedWorker` 腳本回應帶 `Content-Security-Policy: sandbox allow-scripts` 時 origin 不可被 sandbox；因此維持 Dedicated／Shared Worker 腳本回應不套用 `CSP: sandbox`，並於 `shared_worker.rs` 補上 opaque worker-only process `SiteInfo` 鎖定與 `!opaque` reporting 守衛。
  - **跨行程測試管線修補**：在 `crates/browser/tests/it/content_security_policy.rs` 的 `dispatch_with_peers` 確認 `Route::EveryTab`（如 `NavigateRemoteFrame`）不應在目標分頁換行程後被發送端 `has_renderer` 過濾。
  - **DevTools 端對端驗證**：確認頂層 `CSP: sandbox` 配獨立 opaque `SiteInfo` 後，同站未 sandbox 的子 `<iframe src="/child">` 自然拆入獨立 OOPIF renderer（獨立 DevTools target）。
- **Mutation test（合計 37/37 全數抓到，0 漏網；兩份暫存 mutation spec 已於收尾刪除）**：
  - **第 1 階段（20/20 抓到）**：涵蓋 `site::csp`（4 項；初跑第 3 項 `sandbox_flags_of` 漏網，已補強為互斥旗標與無 `sandbox` 第三份 policy 後複跑抓到）、`browser::site_info`（3 項）、`browser::web_contents`（8 項）、`dom_api::message`（2 項）、`dom_js::engine`（1 項）與 `renderer::documents`（2 項）。
  - **第 2 階段（17/17 抓到）**：涵蓋 `browser::shared_worker`（2 項：opaque 行程鎖、`!opaque` reporting 守衛）、`browser::frame_tree`（2 項：`did_open_document_with_peer_check` tuple／opaque 分支與 peer tab 查詢）、`browser::web_contents`（5 項：`permitted_sandboxed_navigator` 來源／BCG 清除／`window.opener = null` 保留、`begin_navigation` `data:` 發起者沙箱繼承、`may_commit_srcdoc` `reloads`）、`dom_api::frame`（7 項：本地與遠端 `permitted_sandboxed_navigator`、本地與遠端 `top_of` 收緊、本地 `window.close()` `window_remote_parent`／`sandbox_allows_navigation`／`caller` incumbent）與 `dom_api::frame_ops`（1 項：僅於 `SandboxFlags::NAVIGATION` 設位時寫入 `permitted_sandboxed_navigator`）。同時解決並移除 `docs/test-gaps.md` 原本記載的 3 項缺口／等價註記。
- **WPT**：
  - 3 支 COOP＋CSP sandbox WPT（`coop-csp-sandbox.https.html`、`coop-csp-sandbox-navigate.https.html`、`coop-navigate-same-origin-csp-sandbox.html`）：5/5 subtests 通過、0 unexpected（刪除 3 份 `.ini`）。
  - `content-security-policy/sandbox/`（17 支整目錄納管）、`html/browsers/sandboxing/`、`content-security-policy/inheritance/`、`content-security-policy/meta/`：合計 70 支測試／206 項檢查全數符合預期（0 unexpected）；其中 `content-security-policy/sandbox/` 14/17 全過，3 份 `.ini` 為未實作功能或上游 WPT 錯誤（`service-worker-sandbox.https.html` 缺 Service Worker、`autoplay-disabled-by-csp.html` 上游 headers 漏 `allow-same-origin` 致測項自身觸發 `SecurityError`、`sandbox-empty.sub.html` 上游支援檔少 `.html` 副檔名）。
- **最終全 workspace 測試與靜態檢查**：
  - `cargo test --workspace -- --test-threads=4`：全數通過（0 failed）。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python3 scripts/protocol_overview.py --check`、`python3 scripts/sanity.py`（全部 8 項：`deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs`）皆通過，所有修改與新增檔案均為純 LF。
