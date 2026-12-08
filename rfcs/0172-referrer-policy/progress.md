# RFC 0172 的進度：`Referrer-Policy`、`Referer` header 與 `document.referrer`

開始日期：2026-12-08

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 核心型別、`net` `Referer` 管線、`PolicyContainer` 繼承、`fetch()` 與 `Document.referrer` | ✅ 完成 | 2026-12-08 |
| 2. `<meta name="referrer">`、元素 `referrerpolicy` 與 `rel="noreferrer"` | 還沒開始 | |
| 3. Module Graph、Worker Module、CSS Stylesheet 與收尾 | 還沒開始 | |

## 驗收

| 領域 | 測了什麼與怎麼驗證 |
| --- | --- |
| `ReferrerPolicy` 與 protocol 欄位 | `crates/protocol/src/network.rs` 1-byte `ReferrerPolicy`、`parse_token`／`parse_exact`／`parse_meta_token`（含 legacy 關鍵字）、`as_str`／`effective`／`or_fallback`、serde round-trip、`MAX_REFERRER_URL`、`ResourceRequest`／`TrustedParams`／`ResponseHead`、`CommitNavigation`／`BeginNavigation`／`OpenUrl`／`CreateNewWindow`／`SharedWorkerInit` 與 `devtools_network`：`cargo test -p protocol --test it network::` |
| `net` `Referer` 計算與 `url_loader`／`cors` | `crates/net/src/referrer.rs`（`parse_header`、`strip_url`、`determine_referrer` 8 政策矩陣與 4096-byte 降 origin）、`url_loader.rs` 逐 hop 單調降級與 redirect `Referrer-Policy` 覆寫、CORS preflight `OPTIONS` `Referer`、`Vary: Referer` 與快取命中保留 `effective_referrer`、`data:`／`blob:` `effective_referrer`、`Cors::add_origin` 依 `request.mode != RequestMode::Cors` 於 `no-referrer`／跨源 `same-origin`／降級時輸出 `Origin: null`：`cargo test -p net --lib referrer::tests`、`cargo test -p net --test it referrer::` |
| `PolicyContainer` 繼承與安全邊界 | HTTP(S) `Referrer-Policy`（不限 secure context）、`about:blank`、`about:srcdoc`、`data:`、`blob:`、dedicated／shared worker `resolve_worker_referrer_policy`、`NavigationController` session history `kept_referrer`（`reload()` 與 `go_back()`）、`FrameTree::referrer_url` 權威取值（僅跨過 `about:srcdoc`）、`window.open` `noreferrer` vs `noopener`、subresource `check_request`（禁 raw `Referer` header、`MAX_REFERRER_URL`、drop 非 HTTP(S)、`fetch()` 嚴格比對 `origin_lock` 且 opaque 歸 `None`、剝除 credentials／fragment）：`cargo test -p browser --lib`、`cargo test -p browser --test it referrer::` |
| `dom`、`fetch()` 與 `Document.referrer` | `dom::ReferrerPolicy` 鏡像列舉與 `dom_api` 轉換、`DocumentData`／`WorkerGlobalScope` `referrer` 與 `referrer_policy`、`Document.referrer` getter、`fetch()` client referrer（`srcdoc` 祖先鏈、redirected worker 最終 URL）、初始 `about:blank` 繼承 `referrer_policy` 與 `javascript:` 子 frame 保留既有 `referrer`／`referrer_policy`：`cargo test -p dom_api --test it document::` |
| `<meta name="referrer">`、元素 `referrerpolicy` 與 `rel="noreferrer"` | 第 2 段驗證：`dom`／`dom_api`／`dom_js`／`browser` 測試（`DidUpdateReferrerPolicy`、`PRAGMAS_SEEN`、legacy 關鍵字、`rel-attribute-clearing`、`the-img-element/relevant-mutations`） |
| Module Graph 與 CSS Stylesheet | 第 3 段驗證：`module/`、`workers/modules/`、`referrer-policy/css-integration/` 與相關 WPT |
| Mutation test 與全 workspace 靜態檢查 | 每段跑對應 TOML mutation spec、`scripts/sanity.py` 全項、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` |

## 做過的檢查

### 2026-12-08（第 1 段，macOS Apple Silicon，branch `0172` 基於 `df2dada0`）

- **全 workspace 檢查**：
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告；順手修掉 `crates/browser/tests/it/referrer.rs` 的 `type_complexity` 與 `crates/shell/src/headless.rs` `Event::Host` 的 `large_enum_variant` 改為 `Box<RendererHostMsg>`）。
  - `cargo test --workspace --no-fail-fast`：63 個測試套件全數通過（6,527 passed、0 failed、1 ignored）。主要改動 crate：`protocol`（32 unit + 16 integration）、`net`（176 unit + 190 integration，含 6 個新 `referrer::` 整合測試與 4 個 unit 測試）、`browser`（157 unit + 352 integration，含 3 個新 unit 與 4 個新 `referrer::` 整合測試）、`dom`（17 unit + 300 integration）、`dom_api`（43 unit + 239 integration）、`renderer`（164 unit）、`shell`（110 unit + 928 integration）。
  - `python3 scripts/sanity.py`（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）：全數通過；與 RFC 0171（`html::fast_path*`、`ElementData`、`FormAssociation`、文字節點、`link`）零重疊，亦未動到 `<meta>` hook（留第 2 段）。
- **WPT 收斂（`--no-build --processes 4`，因 macOS 預設 32 processes 會撞 `EMFILE`）**：
  - 廣範圍掃描 `fetch/api/`、`fetch/http-cache/`、`fetch/metadata/`、`navigating-across-documents/`、`nested-browsing-contexts/`（705 支）與 `html/browsers/the-window-object/`、`html/semantics/links/`、`document-state.https.html`（41 支，321 checks）：零回歸。
  - 針對 25 份更新／刪除 `.ini` 對應的 32 個測試 URL 複驗：**419 checks（387 subtests、32 tests），0 unexpected、4 skipped**。
  - 總計新增 **+297 個 subtest 通過**（289 個由 `FAIL`/`TIMEOUT` 轉 `PASS` + `the-history-interface/009.html` 與 `010.html` 解除 disabled 各 4/4 通過）、1 支由 `ERROR` 轉 `OK`（`iframe-referrer.html`）。
  - 刪除 **20 份**全綠 `.ini`：`fetch/api/basic/referrer.any.js.ini`、`fetch/api/basic/request-referrer-redirected-worker.html.ini`、`fetch/api/cors/cors-preflight-referrer.any.js.ini`、`fetch/api/redirect/redirect-referrer.any.js.ini`、`fetch/api/redirect/redirect-referrer-override.any.js.ini`、`html/browsers/history/the-location-interface/{assign-with-nested-iframe,replace-with-nested-iframe,assign-replace-from-iframe,assign-replace-from-top-to-nested-iframe}.html.ini`、`html/browsers/browsing-the-web/navigating-across-documents/multiple-globals/{context-for-location-assign,context-for-location-href,context-for-location}.html.ini`、`html/browsers/browsing-the-web/navigating-across-documents/source/{navigate-child-function-parent-then-fragment,navigate-child-function-parent,navigate-child-function-src,navigate-child-function,navigate-child-src-about-blank}.html.ini`、`html/browsers/windows/nested-browsing-contexts/iframe-referrer.html.ini`、`html/browsers/history/the-history-interface/{009,010}.html.ini`。
  - 精簡 **1 份** `.ini`：`fetch/api/basic/request-referrer.any.js.ini`（+6 subtests 轉綠，僅保留 `.serviceworker.html: ERROR`）。
  - 更新 **4 份**推進後改為逾時的 `.ini`（標記 `disabled` + `expected: TIMEOUT`，前段 `Referer`/`document.referrer` 斷言皆已通過，卡在尚未實作的功能）：`javascript-url-referrer.window.js.ini`（缺 `javascript:` URL 字串取代文件）、`refresh/{after-same-document-navigation.html,navigate.window.js,same-document-refresh.html}.ini`（缺 HTTP `Refresh`／`<meta http-equiv="refresh">`）。
  - `document-state.https.html` 仍 0/2 失敗，因首條斷言檢查 `sec-fetch-site: cross-site`（session history 尚未保存 `initiator_origin`）。
- **Mutation test（`scripts/test.py mutate --keep-going`，24 mutants / 8 test commands，耗時 1m44s）**：**24/24 全數 caught（0 missed、0 build failure）**；原檔已確認還原（`target/mutate/originals/` 不存在），暫存 TOML spec 已刪除。
  - `protocol`（`cargo test -q -p protocol --test it network::referrer_policy`）：`protocol_parse_exact_ignores_case`、`protocol_effective_wrong_default`、`protocol_or_fallback_keeps_default`。
  - `net` 單元（`cargo test -q -p net --lib referrer::tests`）：`net_parse_header_first_wins`、`net_parse_header_unknown_resets`、`net_strip_url_keeps_fragment`、`net_determine_4096_off_by_one`、`net_determine_ignores_downgrade`。
  - `net` 整合（`cargo test -q -p net --test it referrer::`）：`net_url_loader_no_monotonic_strip`、`net_url_loader_no_redirect_policy_override`、`net_url_loader_no_preflight_referer`、`net_url_loader_data_no_effective_referrer`、`net_cors_origin_masks_cors_mode_post`、`net_cors_origin_no_downgrade_null`。
  - `browser` 單元（`check_request_validates_and_sanitizes_referrer`、`worker_referrer_policy_inheritance`、`referrer_url_walks_past_srcdoc_ancestors_only`）：`browser_sanitize_allows_raw_referer_header`、`browser_sanitize_max_len_off_by_one`、`browser_sanitize_allows_cross_origin_fetch`、`browser_sanitize_opaque_fetch_keeps_referrer`、`browser_worker_policy_blob_ignores_maker`、`browser_worker_policy_gates_on_secure_context`、`browser_frame_tree_referrer_stops_at_srcdoc`、`browser_frame_tree_referrer_skips_blank`。
  - `browser` 整合與 `dom_api`（`referrer::navigation_referer_document_referrer_reload_and_history`、`referrer::fetch_srcdoc_and_redirected_worker_send_expected_referer`）：`browser_web_contents_reload_drops_kept_referrer`、`dom_api_fetch_srcdoc_no_walk`。
- **實作發現與修正紀錄**：
  - `Cors::add_origin` 核對 `fetch/origin/assorted.window.js` 後確認必須判斷 `request.mode != RequestMode::Cors`（不可用 `tainting != ResponseTainting::Cors`，因同源 `mode: "cors"` `POST` 在 `no-referrer` 下 `tainting` 為 `Basic`，仍須送出實際 `Origin`）。
  - `crates/dom` 不依賴 `protocol`，比照 `dom::RequestMode` 等列舉新增 1-byte `dom::ReferrerPolicy`，於 `dom_api` 提供 `const fn` 轉換函式；`elise` GC 物件欄位須包成 `LocalExternal<Cell<ReferrerPolicy>>`。
  - 第 1 段刻意不改動 `start_image_fetch`／`start_script_fetch`／`start_sheet_fetch`，避免提前觸動 `module/` 等第 2、3 段 WPT `.ini`。
  - 情境／`about:demo`：第 1 段為底層 HTTP `Referer`／`fetch()`／`Document.referrer` 協定與管線（無獨立視窗外觀變更），既有測試與 WPT 覆蓋回歸。
