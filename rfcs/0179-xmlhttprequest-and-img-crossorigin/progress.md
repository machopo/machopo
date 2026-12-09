# RFC 0179 的進度：`XMLHttpRequest` 與 `<img crossorigin>`

- 開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`<img crossorigin>`（CORS 載入、`ImageCacheKey`、per-request `origin_clean`、`relevant-mutations`） | 已完成 | 2026-12-09 |
| 第 2 段：非同步 `XMLHttpRequest`（`Window`／`DedicatedWorker`／`SharedWorker`） | 待辦 | — |
| 第 3 段：同步 `XMLHttpRequest`、Basic Auth、`about:demo`／情境與收尾 | 待辦 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `<img crossorigin>` | `ScriptCors::from_attribute` / `as_keyword`、`relevant-mutations` 規範狀態去重、`ImageCacheKey { url, cors, origin }`（含 opaque `origin_document` 與同站跨源隔離）、per-request `origin_clean`、併發 `no-cors`/`cors` 回報配對與 `loading="lazy"` `resuming` 重設 | `cargo test -p dom --test it images::` |
| `<img crossorigin>` | 響應式 `srcset` 候選快取查找遵循元素自身的 `crossorigin` 狀態 | `cargo test -p dom_api --test it images::` |
| `<img crossorigin>` | 端對端跨源 `anonymous`／`use-credentials` 載入、`Sec-Fetch-Mode: cors`、`Origin`、cookie 攜帶／省略、`<canvas>` `getImageData` taint 隔離、同站跨源 iframe 快取隔離、跨源 redirect 與 CORP 互動 | `cargo test -p shell --test it images::img_crossorigin_cors_headers_and_canvas_taint` |
| `<img crossorigin>` | 已納管 WPT（CORP `image-loads`、`the-img-element` `relevant-mutations` 與 lazy `crossorigin`、COEP `credentialless/image`、`fetch/metadata/generated/element-{img,picture}`、`reflection-embedded`、`script-crossorigin*`） | `python scripts/test.py wpt fetch/cross-origin-resource-policy/image-loads.html html/semantics/embedded-content/the-img-element/relevant-mutations.html html/semantics/embedded-content/the-img-element/image-loading-lazy-crossorigin-change.sub.html html/semantics/embedded-content/the-img-element/image-loading-lazy-different-crossorigin.html html/cross-origin-embedder-policy/credentialless/image.https.window.js fetch/metadata/generated/element-img.https.sub.html fetch/metadata/generated/element-picture.https.sub.html` |
| 非同步 `XMLHttpRequest` | 核心狀態機、events、headers、CORS preflight、`responseType` 與 worker 暴露 | 待第 2 段 |
| 同步 `XMLHttpRequest` | Worker 與 Window 同步 XHR、timeout、Basic Auth 與全站收斂 | 待第 3 段 |

## 做過的檢查

- 2026-12-09：草稿定案（確認 `S-A`、`SCOPE-A` 與第 1 段 `1A`/`2A`/`3A`），切至分支 `0179` 開始實作第 1 段。
- 2026-12-09（第 1 段，Windows 11）：
  - 定向測試：`cargo test -p dom -p dom_api -p shell --test it -- images` 全部通過（`dom` 32/32、`dom_api` 9/9、`shell` 12/12）。
  - 已納管 WPT 驗證：跑 `html/semantics/embedded-content/the-img-element`、`fetch/metadata/generated/element-{img,picture}.https.sub.html`、`cookies/samesite/img.https.html`、`fetch/cross-origin-resource-policy`、`html/cross-origin-embedder-policy`、`html/semantics/embedded-content/the-canvas-element` 共 2,977 checks（2,642 subtests、335 tests），測得 24 項 `UNEXPECTED-PASS`、0 regression。刪除 5 份全數通過的 `.ini`（`fetch/cross-origin-resource-policy/image-loads.html.ini`、`html/semantics/embedded-content/the-img-element/relevant-mutations.html.ini`、`image-loading-lazy-crossorigin-change.sub.html.ini`、`image-loading-lazy-different-crossorigin.html.ini`、`html/cross-origin-embedder-policy/credentialless/image.https.window.js.ini`）並精簡 `element-{img,picture}.https.sub.html.ini` 移去 15 項 `sec-fetch-mode` 預期失敗後，重跑受影響 12 份測試達 9,779/9,779 checks、0 unexpected。
  - 未納管 WPT 量測：`python scripts/test.py wpt --all --no-build --processes 8 referrer-policy/4K referrer-policy/4K-1 referrer-policy/4K+1` 共 324 檔／1,572 checks（1,248 subtests），全通過檔數由 276/324 升至 288/324（1,380/1,572 checks、1,056/1,248 subtests），所有 `img-tag` 測試全數通過；剩餘 36 檔／192 subtests 皆為 `ReferenceError: XMLHttpRequest is not defined`（待第 2 段完成後再評估納管）。
  - Mutation test（`rfcs/0179-xmlhttprequest-and-img-crossorigin/stage1-mutate.toml`，14/14 caught，0 missed、0 build error）：
    - `dom`（`cargo test -q -p dom --test it images::`）：抓到 `script_cors_from_attribute_always_anonymous`、`script_cors_from_attribute_trims_whitespace`、`script_cors_from_attribute_case_sensitive`、`crossorigin_relevant_mutation_always_updates`、`crossorigin_relevant_mutation_raw_string_compare`、`image_cache_key_ignores_cors`、`image_cache_key_ignores_origin`、`opaque_origin_ignores_origin_document`、`image_request_matches_key_ignores_cors`、`update_image_data_keeps_stale_resuming`、`image_for_canvas_always_origin_clean`。
    - `dom_api`（`cargo test -q -p dom_api --test it images::`）：抓到 `select_among_ignores_image_cors`。
    - `shell`（`cargo test -q -p shell --test it images::img_crossorigin_cors_headers_and_canvas_taint`）：抓到 `start_image_fetch_stays_no_cors`、`start_image_fetch_ignores_script_credentials`。
  - 全域驗證：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、7 項 `scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）皆通過；`cargo test --workspace --no-fail-fast` 63 個 suite 中 62 個全過（6,621 passed、2 ignored），`shell` 的 `automation_pipe::a_client_not_reading_doesnt_hold_machopo_up` 在 Windows 平行啟動 928 個整合測試的系統負載下以 `10.65s` 略超 10s 門檻（`crates/shell/tests/it/automation_pipe.rs:3703`，與圖片無關），單獨重跑 `cargo test -p shell --test it` 928/928 全過（合計 63 suites、6,622 passed、0 failed、2 ignored）。
