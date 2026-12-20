# RFC 0249 的進度：Mixed Content 補完、`upgrade-insecure-requests` 與 `block-all-mixed-content`

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-19

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 共用底座與 Mixed Content 補完（含圖片自動升級與 `block-all-mixed-content`） | ✅ | 2026-12-20 |
| 2. `upgrade-insecure-requests` 完整實作（`UpgradeInsecureNavigationsSet`、跨源 OOPIF 繼承、`<meta>` 與 `Upgrade-Insecure-Requests: 1`） | ✅ | 2026-12-20 |
| 3. WPT 整目錄納管（`mixed-content/`、`upgrade-insecure-requests/`）與收尾（達成 M2） | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `site::mixed_content` 位元旗標、URL 升級（`:80` 消除與自訂 port 保留）、`file:` 排除、IP host 排除、`should_autoupgrade`／`is_blocked` 與 `csp::insecure_requests_policy_of`（僅 Enforce） | `cargo test -p site --lib mixed_content` 與 `cargo test -p site --lib csp::tests` |
| `protocol` `InsecureRequestPolicy` 緊確線材界限、`NetErrorCode::BlockedByMixedContent`（`ERR_BLOCKED_BY_CLIENT` + `mixed-content`）與 `ConsoleMessageSource::Security` | `cargo test -p protocol` |
| `net` 每跳 Mixed Content 兜底、圖片 `no-cors` 轉址自動升級（排除 `cors`、raw IP、`block-all-mixed-content`）、`EventSource` 與 `WebSocket` 封鎖、`BlockedByMixedContent` 報告歸類 | `cargo test -p net --test it mixed_content`、`cargo test -p net --test it event_source` 與 `cargo test -p net --lib reporting` |
| `dom` / `dom_api` / `dom_js` Fetch §4.1 順序（autoupgrade → CSP → Mixed Content）、`img.currentSrc` 保留原始 `http:`、CSS `background-image` 自動升級與快取查詢、`<meta>` `block-all-mixed-content`、`script`/`link`/`fetch`/XHR/`EventSource`/`WebSocket`/`Worker`/`SharedWorker`/`importScripts()`/worker `import()` 封鎖 | `cargo test -p dom --test it csp::mixed_content`、`cargo test -p dom_api --test it link_style::mixed_content`、`cargo test -p dom_js --test it csp::mixed_content` |
| `renderer` `@font-face` / `FontFace` Mixed Content 封鎖（CSP 後、共享快取前）與 worker 轉址 Mixed Content 封鎖 | `cargo test -p renderer --lib mixed_content` |
| `browser` 子 frame 直接／轉址封鎖、實測 HTTPS `<img>` 保留自訂 port 自動升級、`block-all-mixed-content` 與跨源 OOPIF 繼承、三層 `http → https → srcdoc` 祖先鏈 OR、`file:` 放行、頂層表單警告不阻擋 | `cargo test -p browser --test it content_security_policy::mixed_content` |
| `shell` DevTools `Log.entryAdded` `source: "security"`（含 Browser 子 frame、renderer 直接子資源、renderer 轉址與圖片自動升級警告）與 `Network.loadingFailed` `blockedReason: "mixed-content"` | `cargo test -p shell --test it devtools_log::mixed_content` 與 `cargo test -p shell --test it devtools_network::mixed_content` |
| `site::mixed_content` `UpgradeInsecureNavigationHost`（預設埠 `:80`／`:443` 正規化、自訂埠保留、256 筆上限）、`should_upgrade_insecure_request`（跳過 potentially trustworthy）、`should_upgrade_top_level_navigation`、`downgrade_https_url_to_http` 與 `csp::violations_of_*_with_pre_upgrade`（W3C UIR §3.4 `Report-Only` 評估升級前 URL） | `cargo test -p site --lib mixed_content` 與 `cargo test -p site --lib csp::tests` |
| `net` `Upgrade-Insecure-Requests: 1` 僅附掛於 `Navigate` 並進入 HTTP cache `Vary`、轉址跳過 potentially trustworthy 目標、`Navigate` 轉址依 `upgrade_insecure_navigations` 升級並設定 `RedirectInfo::insecure_scheme_was_upgraded` 與 `RedirectCheck` pre-upgrade URL | `cargo test -p net --test it mixed_content::upgrade_insecure_requests` |
| `dom` / `dom_api` / `dom_js` 全種類 Window 與 Worker API（`<img>` 含 `crossorigin`／raw IP／`block-all-mixed-content` 並存、CSS `background-image`、`<script>`、`fetch()`、async／sync XHR、`sendBeacon`、`EventSource`、`WebSocket` `ws:`→`wss:`、`new Worker`、`new SharedWorker`、`importScripts()`、worker `import()`）於 CSP 前升級、跳過 `localhost`、`https:` hop 0 仍立起 `upgrade_if_insecure`、動態 `<meta>` 即時生效與 `Report-Only` 報告升級前 URL | `cargo test -p dom --test it csp::upgrade_insecure_requests` 與 `cargo test -p dom_js --test it csp::upgrade_insecure_requests` |
| `renderer` `@font-face` / `FontFace` 於 `font-src` CSP 前升級（`Report-Only` 見升級前 URL、跳過 `localhost`）、module worker 靜態 `outside` import 升級與 async／sync 轉址還原 pre-upgrade URL | `cargo test -p renderer --lib upgrade_insecure_requests` |
| `browser` 端對端 `Upgrade-Insecure-Requests: 1` 標頭、`Report-Only` pre-upgrade 報告、沙箱跨源 OOPIF 繼承 `upgrade_insecure_navigations_set` 升級頂層導覽、集合外 host 維持 HTTP、動態 `<meta>` 更新導覽集合、mixed `<form>` 升級與 `localhost` 豁免 | `cargo test -p browser --test it content_security_policy::upgrade_insecure_requests` |
| 既有 WPT `content-security-policy/securitypolicyviolation/upgrade-insecure-requests-reporting.https.html` 全數通過（移除 `.ini`）與 `upgrade-insecure-requests/` 抽測 | `python scripts/test.py wpt content-security-policy/securitypolicyviolation/upgrade-insecure-requests-reporting.https.html` |

## 做過的檢查

### 步驟 1（2026-12-20，Windows 11）

- **新增測試**：
  - `site`：`mixed_content::tests`（6 支單元測試）與 `csp::tests` 新增 `insecure_requests_policy_of` 測試
  - `protocol`：`bounded`（`InsecureRequestPolicy` 緊確上界）與 `network`（`BlockedByMixedContent` `devtools_blocked_reason`）
  - `net`：`tests/it/mixed_content.rs`（5 支整合測試）、`event_source` 更新與 `reporting` 錯誤分類測試
  - `dom`：`tests/it/csp.rs`（`mixed_content_images_autoupgrade_before_csp_and_respect_block_all_and_cors`）
  - `dom_api`：`tests/it/link_style.rs`（`mixed_content_refuses_insecure_stylesheet`）
  - `dom_js`：`tests/it/csp.rs`（`mixed_content_blocks_active_subresources_and_autoupgrades_nocors_images`、`mixed_content_blocks_worker_import_scripts_fetch_and_dynamic_import`）
  - `renderer`：`web_fonts::tests::mixed_content_skips_insecure_font_candidate_and_queues_security_note`、`worker_thread::tests::worker_redirects_enforce_mixed_content_after_csp`
  - `browser`：`tests/it/content_security_policy.rs`（`mixed_content_enforces_subframes_ancestors_oopif_autoupgrade_forms_and_file`）
  - `shell`：`tests/it/devtools_log.rs`（`mixed_content_logs_security_source_for_browser_subframe_and_renderer_subresources`）、`tests/it/devtools_network.rs`（`mixed_content_reports_mixed_content_blocked_reason_for_subframe_and_redirects`）
- **Mutation test**（`python scripts/test.py mutate rfcs/0249-mixed-content-and-upgrade-insecure-requests/mutate-1.toml`，共 18 條，18/18 全數抓到）：
  - 初次執行抓出 `site_file_not_prohibited` 漏網：發現 `prohibits_mixed_security_contexts_for_url` 內的 `if url.scheme() == "file"` 為冗餘 dead branch（`url::Url::origin()` 對 `file:` 本身為 opaque，`is_potentially_trustworthy_origin` 已回傳 `false`）；後續依 `cross_origin_isolation` 測試對齊 Chromium `DoesOriginSchemeRestrictMixedContent` 改為僅限加密 scheme（`https:`／`wss:`），並將 mutation 更新為 `site_cryptographic_scheme_only`（改回 `is_potentially_trustworthy_origin(&url.origin())`），重測由 `site::mixed_content::tests` 抓到。
  - 首輪完整執行 17/18 抓到、1 條 `renderer_document_redirect_blocks_mixed_content`（`crates/renderer/src/render_thread.rs`）漏網：因 `net` 端下一跳仍回報 `blockedReason: "mixed-content"`，但跳過 renderer 轉址檢查會漏印文件 security console 錯誤。於 `crates/shell/tests/it/devtools_log.rs` 補入 `/hop-fetch` 轉址至不安全端點的 `Log.entryAdded` 斷言後重測即抓到（18/18）。
  - 抓到的全部 18 條：`site_cryptographic_scheme_only`、`site_autoupgrade_requires_no_cors`、`site_autoupgrade_respects_block_all`、`site_autoupgrade_excludes_raw_ip`、`site_autoupgrade_excludes_trustworthy`、`site_blocked_exempts_trustworthy`（`site --lib mixed_content`）、`site_csp_policy_enforce_only`（`site --lib csp::tests`）、`net_hop_blocks_mixed_content`、`net_redirect_autoupgrade_requires_nocors`（`net --test it mixed_content`）、`dom_image_autoupgrades_nocors`、`dom_image_blocks_mixed_content`、`dom_meta_updates_insecure_policy`（`dom --test it mixed_content`）、`renderer_web_fonts_blocks_mixed_content`、`renderer_worker_redirect_blocks_mixed_content`（`renderer --lib mixed_content`）、`renderer_document_redirect_blocks_mixed_content`（`shell --test it mixed_content`）、`browser_commit_ancestor_or_not_and`、`browser_commit_inherits_parent_insecure_policy`、`browser_subframe_check_enforced`（`browser --test it mixed_content`）。
- **找到的 bug**：
  - 全 workspace 測試抓出 `browser::cross_origin_isolation::secure_context_propagates_across_ancestor_chain_sandbox_local_schemes_and_workers` 失敗：原實作對 `http://a.localhost` 啟用 Mixed Content 限制而誤擋其內嵌的 `http://insecure.test` iframe。核對 Chromium `DoesOriginSchemeRestrictMixedContent`／Blink `SchemeRegistry::ShouldTreatURLSchemeAsRestrictingMixedContent`、Firefox、Safari（`w3c/webappsec-mixed-content#73`）與 WPT `secure-contexts/` 後，統一改為僅加密 scheme（`https:`／`wss:`）啟用發起端限制（目標端仍由 `is_potentially_trustworthy_url` 豁免 `localhost`／loopback），並同步將 `shell` 兩支 Mixed Content DevTools 測試改跑真實 HTTPS 頁面。
- **高併發觀察（既有、與本次無關）**：
  - 預設高併發執行 `shell --test it` 時，`automation_pipe::the_machopo_domain_uses_the_window`（未帶 `--hide-scrollbars`，高負載下截圖間距跨過 1 秒 overlay scrollbar 淡出期）與 `automation_pipe::discovery_tells_of_the_tabs`（Windows 行程終止碼落至 `"killed"`）兩支出現失敗；獨立執行與 `RUST_TEST_THREADS=4` 下均 100% 通過。
  - `test.py boundary`（84 支）中 83/84 符合預期，僅與 Mixed Content 無關的圖形情境 `canvases-past-the-regions-every-frame` 在 Windows DX12（AMD RX 7900 XTX）回報 `browser-memory`（`grew 425 MiB`）；`test.py boundary --explore 20` 20/20 全數通過（0 非預期）。
- **跑過的檢查與測試數字**：
  - `python scripts/protocol_overview.py --check`：通過
  - `python scripts/sanity.py deps` / `spans` / `boundary` / `unsafe` / `tests` / `numerics` / `tla`（確認 `body_collector.rs` 僅改測試 fixture 後更新 `Bodies.tla` 雜湊） / `docs`（761 份文件全部通過）：全數通過
  - `cargo fmt --check`：通過
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 警告）
  - `RUST_TEST_THREADS=4 cargo test --workspace`：**8,605 passed, 0 failed, 3 ignored**（71 組套件，含 `protocol` 8 支 doctest）
  - `python scripts/test.py boundary`：83/84 符合預期（見上）；`python scripts/test.py boundary --explore 20`：20/20 pass（0 非預期）
  - 相關 WPT 抽測：`python scripts/test.py wpt websockets/mixed-content.https.any.js content-security-policy/reporting/report-original-url-on-mixed-content-frame.https.sub.html secure-contexts/`（49 checks、0 unexpected）；另以 `--all --no-build` 抽測上游 `mixed-content/blob.https.sub.html`、`mixed-content/nested-iframes.window.js`、`mixed-content/csp.https.window.js`（7/7 subtests 全數通過、0 unexpected）。

### 步驟 2（2026-12-20，Windows 11）

- **新增測試**：
  - `site`：`mixed_content::tests`（`upgrade_insecure_navigation_host_normalizes_default_ports_and_enforces_cap`、`should_upgrade_helpers_skip_trustworthy_and_downgrade_reconstructs_http`）與 `csp::tests`（`violations_with_pre_upgrade_evaluates_report_only_on_original_url`）
  - `net`：`tests/it/mixed_content.rs`（`upgrade_insecure_requests_navigation_header_and_vary_cache`、`upgrade_insecure_requests_redirect_navigations_set_and_trustworthy_skip`）
  - `dom`：`tests/it/csp.rs`（`upgrade_insecure_requests_upgrades_subresources_reports_pre_upgrade_and_supports_meta`）
  - `dom_js`：`tests/it/csp.rs`（`upgrade_insecure_requests_upgrades_window_and_worker_apis_and_reports_pre_upgrade`）
  - `renderer`：`web_fonts::tests::upgrade_insecure_requests_upgrades_font_before_csp_and_reports_pre_upgrade`、`worker_thread::tests::upgrade_insecure_requests_for_worker_static_imports_and_redirects`
  - `browser`：`tests/it/content_security_policy.rs`（`upgrade_insecure_requests_end_to_end_headers_reporting_navigations_set_oopif_sandbox_and_meta`）
- **Mutation test**（`python scripts/test.py mutate rfcs/0249-mixed-content-and-upgrade-insecure-requests/mutate-2.toml`，共 18 條，首輪 18/18 全數抓到）：
  - 抓到的全部 18 條：`site_nav_host_normalizes_default_ports`、`site_nav_set_enforces_cap`、`site_uir_skips_potentially_trustworthy`、`site_top_level_nav_requires_set_match`（`site --lib mixed_content`）、`site_csp_report_only_uses_pre_upgrade_url`（`site --lib csp::tests`）、`net_uir_header_sent_on_navigate`、`net_uir_header_restricted_to_navigate`、`net_redirect_skips_trustworthy_target`、`net_redirect_uses_navigations_set`、`net_redirect_passes_pre_upgrade_to_check`（`net --test it upgrade_insecure_requests`）、`dom_prepare_request_url_upgrades_under_uir`、`dom_prepare_request_url_sets_upgrade_if_insecure_on_https`（`dom --test it upgrade_insecure_requests`）、`dom_js_worker_dynamic_import_upgrades`（`dom_js --test it upgrade_insecure_requests`）、`renderer_web_fonts_upgrades_before_csp`、`renderer_worker_static_import_upgrades`（`renderer --lib upgrade_insecure_requests`）、`browser_frame_tree_meta_updates_nav_set`、`browser_commit_inherits_parent_nav_set`、`browser_start_navigation_upgrades_subframe`（`browser --test it upgrade_insecure_requests`）。
- **設計調整紀錄**：
  - `upgrade_insecure_navigations_set` 僅存於 Browser `PolicyContainer` 與 `net::LoadOptions`，不於 `CommitNavigation` 新增無用 IPC 欄位（所有 HTTP(S) 導覽與 `CreateNewWindow` 皆在 Browser 執行，且 `<meta>` 更新依既有 `DidAddContentSecurityPolicies` FIFO 送達）；`RedirectInfo` 新增 1-byte `insecure_scheme_was_upgraded: bool` 並擴充 `net::RedirectCheck` 傳入 `pre_upgrade: Option<&Url>`，完整實作 W3C UIR §3.4 `Report-Only` 評估升級前 URL。
  - `SharedWorkerHost` 的 `HostState::FetchingScript::blob_maker` 改為 `Option<Box<PolicyContainer>>` 以滿足 `clippy::large_enum_variant` 並縮減常態記憶體佔用。
- **跑過的檢查與測試數字**：
  - `python scripts/protocol_overview.py --check`：通過
  - `python scripts/sanity.py deps` / `spans` / `boundary` / `unsafe` / `tests` / `numerics` / `tla`（確認 `body_collector.rs` 僅改測試 `RedirectInfo` fixture 後更新 `Bodies.tla` 雜湊） / `docs`（761 份文件全部通過）：全數通過
  - `cargo fmt --check`（含零 CRLF 檢查）：通過
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（0 警告）
  - `RUST_TEST_THREADS=4 cargo test --workspace`：**8,615 passed, 0 failed, 3 ignored**（71 組套件，含 `protocol` 8 支 doctest）
  - `python scripts/test.py boundary`：83/84 符合預期（唯一非預期仍為既有與本改動無關之 Windows DX12 `canvases-past-the-regions-every-frame` `browser-memory` `425 MiB`）；`python scripts/test.py boundary --explore 20`：20/20 pass（0 非預期）
  - WPT 驗證：已移除 `tests/wpt/metadata/content-security-policy/securitypolicyviolation/upgrade-insecure-requests-reporting.https.html.ini`，執行 `python scripts/test.py wpt content-security-policy/securitypolicyviolation/upgrade-insecure-requests-reporting.https.html content-security-policy/reporting/report-original-url-on-mixed-content-frame.https.sub.html websockets/mixed-content.https.any.js secure-contexts/` 獲 **53 checks（39 subtests、14 tests）、50 expected、3 skipped、0 unexpected**；另以 `--all --no-build` 抽測上游 `upgrade-insecure-requests/link-upgrade.sub.https.html`（8/8）與 10 支 `upgrade-insecure-requests/gen/` 測試（涵蓋 `top.http-rp`、`top.meta`、`iframe-blank-inherit.meta`、`worker-classic`、`worker-module`、`sharedworker-classic`、`websocket`、`img-tag`、`fetch`、`xhr`），共 **66 checks（55 subtests、11 tests）、0 unexpected**。
