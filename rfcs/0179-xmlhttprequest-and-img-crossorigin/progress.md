# RFC 0179 的進度：`XMLHttpRequest` 與 `<img crossorigin>`

- 開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`<img crossorigin>`（CORS 載入、`ImageCacheKey`、per-request `origin_clean`、`relevant-mutations`） | 已完成 | 2026-12-09 |
| 第 2 段：非同步 `XMLHttpRequest`（`Window`／`DedicatedWorker`／`SharedWorker`） | 已完成 | 2026-12-09 |
| 第 3 段：同步 `XMLHttpRequest`、Basic Auth、`about:demo`／情境與收尾 | 待辦 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `<img crossorigin>` | `ScriptCors::from_attribute` / `as_keyword`、`relevant-mutations` 規範狀態去重、`ImageCacheKey { url, cors, origin }`（含 opaque `origin_document` 與同站跨源隔離）、per-request `origin_clean`、併發 `no-cors`/`cors` 回報配對與 `loading="lazy"` `resuming` 重設 | `cargo test -p dom --test it images::` |
| `<img crossorigin>` | 響應式 `srcset` 候選快取查找遵循元素自身的 `crossorigin` 狀態 | `cargo test -p dom_api --test it images::` |
| `<img crossorigin>` | 端對端跨源 `anonymous`／`use-credentials` 載入、`Sec-Fetch-Mode: cors`、`Origin`、cookie 攜帶／省略、`<canvas>` `getImageData` taint 隔離、同站跨源 iframe 快取隔離、跨源 redirect 與 CORP 互動 | `cargo test -p shell --test it images::img_crossorigin_cors_headers_and_canvas_taint` |
| `<img crossorigin>` | 已納管 WPT（CORP `image-loads`、`the-img-element` `relevant-mutations` 與 lazy `crossorigin`、COEP `credentialless/image`、`fetch/metadata/generated/element-{img,picture}`、`reflection-embedded`、`script-crossorigin*`） | `python scripts/test.py wpt fetch/cross-origin-resource-policy/image-loads.html html/semantics/embedded-content/the-img-element/relevant-mutations.html html/semantics/embedded-content/the-img-element/image-loading-lazy-crossorigin-change.sub.html html/semantics/embedded-content/the-img-element/image-loading-lazy-different-crossorigin.html html/cross-origin-embedder-policy/credentialless/image.https.window.js fetch/metadata/generated/element-img.https.sub.html fetch/metadata/generated/element-picture.https.sub.html` |
| 非同步 `XMLHttpRequest` | HTTP/1.x 自訂／空 `statusText`、`use_cors_preflight` 強制 `OPTIONS`、`send("")` `Content-Length: 0` | `cargo test -p net --test it` |
| 非同步 `XMLHttpRequest` | XML 宣告 `encoding` 擷取、單趟 XML 1.0 well-formedness 前檢查與 `XMLDocument` 介面標記、精簡 XML serializer | `cargo test -p html --test it xml::` |
| 非同步 `XMLHttpRequest` | `Window`／`DedicatedWorker`／`SharedWorker` 端對端非同步狀態機、`data_pipe` 漸進串流（含 UTF-8 跨 chunk 與 BOM）、中途 `abort()` 釋放 `Consumer`、`loadstart` 內 `abort()`、各式 `send()` body 與 charset 覆寫、CORS / `xhr.upload` preflight、`timeout` 動態重排、`overrideMimeType`、`responseType` 與 `JsEdge` 快取、HTML/XML `responseXML`、`data:`/`blob:`/revoked `blob:`、GC keep-alive、DevTools `"XHR"` | `cargo test -p shell --test it xhr::` |
| 非同步 `XMLHttpRequest` | 已納管受影響 WPT（`fetch/api/{response,headers}`、`FileAPI/url`、`encoding/single-byte-decoder.any.js`、`xhr_responseType_document`、`workers/{baseurl/alpha,semantics/xhr,semantics/interface-objects}`、`xhr/formdata` 等）與未納管 `referrer-policy/4K*`、`xhr/` | `python scripts/test.py wpt --no-build --processes 8 ...` |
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
- 2026-12-09（第 2 段，Windows 11；定案 `2-1A`、`2-2A`、`2-3A`、`2-4A`）：
  - 定向測試：`cargo test -p net --test it` 193/193、`cargo test -p html --test it xml::` 8/8、`cargo test -p dom_api --lib` 53/53、`cargo test -p shell --test it xhr::` 10/10 全數通過（含 worker `onerror` 內重送 XHR 回歸測試、中途 `abort()` `wait_for_abandoned` 驗證與 `POST /empty` `Content-Length: 0`）。
  - 已納管 WPT 收斂：首輪 226 tests / 2,342 checks 測得 42 項 `UNEXPECTED-PASS` + 1 項 `UNEXPECTED-OK`、0 `UNEXPECTED-FAIL`，並於 `FileAPI/url/url-with-xhr.any.worker.html` 抓出並修正 `worker_thread.rs` `fetches.borrow_mut()` 跨 script 呼叫的 `RefCell` 重入 panic。刪除 10 份全綠／重新啟用的 `.ini`（`dom/events/event-global-extra.window.js.ini`、`dom/nodes/Document-contentType/contentType/xhr_responseType_document.html.ini`、`html/browsers/browsing-the-web/navigating-across-documents/refresh/subresource.any.js.ini`、`html/browsers/origin/relaxing-the-same-origin-restriction/document_domain.html.ini`、`html/semantics/embedded-content/the-iframe-element/sandbox_027.htm.ini`、`web-animations/interfaces/Animatable/animate-no-browsing-context.html.ini`、`workers/semantics/xhr/001.html.ini`、`workers/semantics/xhr/003.html.ini`、`FileAPI/url/url_xmlhttprequest_img.html.ini`、`encoding/single-byte-decoder.any.js.ini`）並精簡 8 份 `.ini`（`FileAPI/url/url-with-xhr.any.js.ini`、`dom/events/relatedTarget.window.js.ini`、`fetch/api/headers/header-values-normalize.any.js.ini`、`fetch/api/headers/header-values.any.js.ini`、`html/syntax/serializing-html-fragments/escaping.html.ini`、`workers/constructors/Worker/expected-self-properties.worker.js.ini`、`workers/semantics/interface-objects/001.worker.js.ini`、`workers/semantics/interface-objects/003.any.js.ini`）；重跑受影響 226 tests / 2,549 checks（2,323 subtests，4 skipped）達 **0 unexpected**（含重新啟用的 `url_xmlhttprequest_img.html` reftest、`workers/semantics/xhr/003.html` 與 `encoding/single-byte-decoder.any.html?XMLHttpRequest`）。
  - 未納管 WPT 量測：
    - `referrer-policy/4K`、`4K-1`、`4K+1`：**324/324 檔全數通過（0 失敗）**（由第 1 段的 288/324 升至滿分）。
    - `xhr/` 整套（434 tests / 2,672 checks）：首輪 **0 crashes**、2,193/2,672 通過（270/434 檔全綠；125 檔為第 3 段同步 XHR `NotSupportedError`、8 檔 timeout、31 檔其他非同步項目）。補齊 6 處非同步規格邊界（`blob` fallback `"text/xml"`、`overrideMimeType` 未知 charset 停在 UTF-8、`send(URLSearchParams)` charset 覆寫、`responseType == ""` XML `responseText` 偵測 `<?xml encoding?>`、`send(SharedArrayBuffer)` 拋 `TypeError`、`is_fully_active` 檢查與 `abort()` 期間 `open()` 事件順序）後，重測 15 個目標檔中有 **13 檔轉綠（436/439 checks）**，推升非同步 `xhr/` 至 **282/309 檔通過（約 91.3%）**（全套納管待第 3 段收斂）。
  - Mutation test（`rfcs/0179-xmlhttprequest-and-img-crossorigin/stage2-mutate.toml`，**17/17 caught**，0 missed、0 build error，`target/mutate/originals` 已清除）：首輪 16/17 caught，抓出 `html/tests/it/xml.rs` 缺少 `is_xml_document_interface` 直接斷言（`xml_checked_skips_xml_document_interface`），補上斷言後 `--only` 重測 1/1 caught。
  - 全域驗證：更新 `dom_api/tests/it/table.rs` 與 `dom_wasm/tests/it/wit.rs` 介面清單 snapshot；`cargo fmt --check`、純 LF（0 CRLF）、`cargo clippy --workspace --all-targets -- -D warnings`、7 項 `scripts/sanity.py`（`582 docs`）全數通過；`cargo test --workspace --no-fail-fast`（搭配重跑更新後的 `dom_api --test it` 242/242、`dom_wasm --test it` 83/83 及 Windows 高平行負載時序 flake `automation_pipe::a_client_not_reading_doesnt_hold_machopo_up` 1/1 2.05s）63 suites 合計 **6,638 passed、0 failed、2 ignored**。
  - 備註：`XhrData` 與 `XhrUploadData` 為新增 `GcObject`，待分支 merge 回 `main` 後需手動觸發 GitHub Actions `gc.yml`。
