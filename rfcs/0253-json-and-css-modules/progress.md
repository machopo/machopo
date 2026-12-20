# RFC 0253 的進度：JSON 與 CSS Module Scripts（`with { type: "json" | "css" }`）

開始日期：2026-12-20
完成日期：2026-12-20（平台：Linux x86_64）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：Synthetic Module 底座與 JSON Module Scripts | 已完成 | 2026-12-20 |
| 第 2 階段：CSS Module Scripts 與 `<link rel="modulepreload">` 擴充 | 已完成 | 2026-12-20 |
| 第 3 階段：WPT 納管與收斂、Demo、情境測試與文件收尾 | 已完成 | 2026-12-20 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| V8 Synthetic Module（`compile_synthetic`、`compile_error`、`evaluate_synthetic_module`）與 realm GC 不洩漏 | `cargo test -p bindings`（`synthetic_module_supports_static_dynamic_primitives_and_identity`、`modules_go_with_their_realm`、`cppgc_traced_marking`、`isolate_teardown`）與 `python3 scripts/sanity.py unsafe` |
| MIME Sniffing §4.3 JSON MIME、`RequestDestination::Json`、`Accept`、`Sec-Fetch-Dest`、DevTools 分類 | `cargo test -p site -p protocol -p net` 與 WPT `html/semantics/scripting-1/the-script-element/json-module/{valid,invalid}-content-type*`、`http-accept-header.sub.html`、`fetch/metadata/generated/script-json-module-import-static*.html` |
| JSON Module Scripts 端到端（`Window`／`DedicatedWorker`／`SharedWorker`、`(Url, ModuleType)` 複合鍵、UTF-8／BOM、`ErrorEvent.filename`、CSP `connect-src`、SRI／Import Map、CORS、credentials、referrer policy） | `cargo test -p dom -p dom_api -p dom_js --test it json_css_modules::`、`cargo test -p renderer --lib worker_json_module_uses_json_destination_and_connect_src_csp`、`worker_reentrant_module_fetch_does_not_double_borrow` 與 WPT `html/semantics/scripting-1/the-script-element/json-module/`、`content-security-policy/connect-src/connect-src-json-import-*.sub.html` |
| CSS Module Scripts 端到端（constructed `CSSStyleSheet`、轉址後 `baseURL`、相對 `url()`、`adoptedStyleSheets`、忽略 `@import`、容錯恢復、嚴格 `text/css`、Worker 請求前拒絕、CSP `style-src-elem` + `nonce`、SRI／Import Map） | `cargo test -p dom_js --test it json_css_modules::` 與 WPT `html/semantics/scripting-1/the-script-element/css-module/`、`content-security-policy/style-src/import-style-*.sub.html` |
| `<link rel="modulepreload">` 支援 `as="json"`、`as="style"` 與 `media` 動態篩選 | `cargo test -p dom_js --test it modulepreload_supports_json_style_media_and_rejects_text`、`cargo test -p shell --test it modulepreload_fetches_the_module_alone` 與 WPT `preload/modulepreload-as.html`、`preload/modulepreload.html` |
| Demo 與情境測試 | `python3 scripts/test.py scenarios json-css-modules import-maps demo-script`（`about:demo` `#json-css-modules-demo` 與 `tests/scenarios/pages/json-css-modules.html`） |

## 做過的檢查

日期：2026-12-20，平台：Linux x86_64。

- **實作過程發現並修正的 3 個問題**：
  1. **V8 `v8::json::parse` 匿名錯誤遭誤靜音**：V8 的 `v8::json::parse` 語法錯誤附加內部匿名腳本（`script_id > 0`、`resource_name = undefined`、`is_shared_cross_origin = false`），原 `crates/dom_js/src/listeners.rs` 的 `Thrown::of` 因此誤將 JSON parse error 靜音為 `Script error.`（`e.error = null`）。修正為僅當訊息具字串 `resource_name` 且 `!is_shared_cross_origin()` 時靜音（保留跨源 muted classic script 行為），並以 `v8::Private`（`machopo:module:error_url`）在 `Host::compile` 寫入來源 URL 供 `Thrown::of` 補上 `ErrorEvent.filename`（`parse-error-location.tentative.html` 與 `json_module_parse_error_and_intrinsic_json_parse` 皆通過）。
  2. **獨立（未經靜態匯入）Synthetic Module 動態求值回傳值**：第 1 階段 mutation test 的 `bindings_synthetic_return_undefined_not_promise` 揭露原測試只對已靜態求值過的 synthetic module 做動態求值；補上未經靜態匯入的獨立 synthetic module 測試以確保 `evaluate_synthetic_module` 確實回傳已 resolve 的 `v8::Promise`。
  3. **Worker 連續動態 `import()` 之 `module_fetches` `RefCell` 重入借用**：WPT `json-module/*.any.{worker,sharedworker}.html` 揭露 `crates/renderer/src/worker_thread.rs` 於 `ResourceResponse` 處理在 `else if let Some(fetch) = module_fetches.borrow_mut().remove(&request_id)` 期間持續持有 `RefMut` 跨過 `engine.module_fetched`，導致微任務立刻觸發下一筆 `import()` 時 panic。改為先結束借用再呼叫 `engine.module_fetched`，並補上單元測試 `worker_reentrant_module_fetch_does_not_double_borrow`。
- **Mutation test（總計 31 / 31 caught；暫存 TOML 已於收尾移除）**：
  - 第 1 階段（Synthetic Module＋JSON Module Scripts）：**15 / 15 caught**（`bindings` 2、`site` 2、`protocol` 1、`net` 2、`dom_api` 4、`dom_js` 2、`renderer` 2）。
  - 第 2 階段（CSS Module Scripts＋`<link rel="modulepreload">`）：**16 / 16 caught**（`dom_api` 6、`dom` 1、`dom_js` 9）。
- **WPT 納管與回歸驗證**（`python3 scripts/test.py wpt --no-build`）：
  - 涵蓋 `html/semantics/scripting-1/the-script-element/{json-module,css-module,import-attributes,module}`、`import-maps`、`content-security-policy/{connect-src,style-src}`、`preload`、`fetch/metadata/generated/script-json-module-import-static*.html`：共跑 **338 tests / 1,904 checks**（1,899 expected、5 skipped、**0 unexpected**）。
  - 新納管 `json-module/` 25/26 全過（僅 `json-module-service-worker-test.https.html` 留 3 項 `.ini` 因尚未實作 Service Worker）、`css-module/` 18/18 零 `.ini` 全過、`script-json-module-import-static{.https,}.sub.html` 2/2（35/35 subtests）全過；刪除 4 份已全過 CSP `.ini`（`connect-src-json-import-{allowed,blocked}.sub.html.ini`、`import-style-{allowed,blocked}.sub.html.ini`），收斂 `modulepreload-as.html.ini`（移除 `json`/`style`）與 `modulepreload.html.ini`（移除 12 項）。
- **情境測試**：`python3 scripts/test.py scenarios json-css-modules import-maps demo-script` **3 / 3 通過**。
- **全量工作區與靜態檢查**：
  - `cargo test --workspace -- --test-threads=8`：**71 個測試二進位檔，8,730 passed / 0 failed / 2 ignored**（另註：`crates/browser/src/shared_worker.rs` 有一支與本變更無關的既有時序敏感測試在重跑中一次偶發失敗、次輪 352/352 通過）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：零警告通過。
  - `cargo fmt --check`：通過。
  - `python3 scripts/protocol_overview.py --check`：通過。
  - `python3 scripts/sanity.py` 全 8 項（`deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs`［774 份文件］）：全數通過。
- **後續建議**：本 RFC 動到 `crates/bindings/src/module_record.rs` 的 GC／`unsafe` 邊界（`evaluate_synthetic_module` 與 `v8::Weak<v8::Array>`），merge 回 `main` 後依規範於 CI 手動觸發一次 `gc.yml`（`matrix`／`fuzz`）。
