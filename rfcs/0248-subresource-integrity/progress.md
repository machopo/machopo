# RFC 0248 的進度：Subresource Integrity（SRI）

開始日期：2026-12-19

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`site::sri`、`<script>`／`<link rel="stylesheet">`／`<link rel="modulepreload">` 與 CSP 外部 script SRI hash 放行 | 完成 | 2026-12-19 |
| 第 2 階段：`fetch()` SRI（Window／DedicatedWorker／SharedWorker）、示範情境與收尾 | 完成 | 2026-12-19 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `site::sri` 解析（SHA-256／384／512、base64url、省略 padding、`?options`、`1 mod 4` 保留）、最強演算法挑選、opaque 阻擋與 Chromium 風格錯誤訊息 | `cargo test -p site --lib sri::`（6 passed）、第 1 階段 mutation test |
| `<script>`（classic／module 根模組／wasm）、`<link rel="stylesheet">`（含 `alternate stylesheet` `link.disabled = false` 啟用）、`<link rel="modulepreload">`（失敗不汙染 module map、監聽 `integrity` 變更）SRI 驗證與 Security console 錯誤 | `cargo test -p dom_api --lib subresource::`、`cargo test -p style --test it sheets::`、`cargo test -p dom_js --test it sri::`（8 passed）、WPT `subresource-integrity/subresource-integrity.html`（60/60，0 `.ini`）、`html/semantics/scripting-1/the-script-element/module/integrity.html`（刪除 `.ini`）、`preload/modulepreload-sri.html` 與 `preload/modulepreload-sri-importmap.html`（刪除 `.ini`）、`preload/modulepreload.html`（移除兩項 SRI 失敗） |
| CSP3 §6.7.2.1 外部 script SRI hash 放行（`script-src`／`script-src-elem`／`default-src`，含 `'strict-dynamic'`、轉址保留與排除 stylesheet） | `cargo test -p site --lib csp::`、`cargo test -p dom_js --test it sri::`、WPT `script-src-sri_hash.sub.html`、`default-src-sri_hash.sub.html`、`script-src-strict_dynamic_hashes.html`、`script-src-report-only-policy-works-with-external-hash-policy.html`（四份 `.ini` 全數刪除） |
| `fetch()` SRI（Window／DedicatedWorker／SharedWorker：`stream_response = false` 複用 `BodyCollector`、opaque／opaque-redirect／null-body 204／404 有合法 body／keepalive 配額釋放／非預期串流 fail-closed／`AbortSignal`／主執行緒與 worker 失敗與轉址通知一致） | `cargo test -p renderer --lib`（357 passed，含 `loader::tests::`、`render_thread::documents::tests::`、`worker_thread::tests::`）、`cargo test -p dom_js --test it sri::fetch_sri_`（2 passed）、WPT `fetch/api/basic/integrity.sub.any.js`（Window／DedicatedWorker／SharedWorker 54/54 全過，刪除 `.ini`）、`fetch/api/basic/`（119 檔 1,234 checks、0 unexpected） |
| 端對端 DevTools `Log` Security 錯誤、`about:demo` 與自動化情境 | `cargo test -p shell --test it devtools_log::sri_failures_log_security_console_entries_for_script_stylesheet_and_fetch`（1 passed）、`python3 scripts/test.py scenarios subresource-integrity`（1/1 passed）與 `demo-script`（1/1 passed） |

## 做過的檢查

- 2026-12-19（macOS Apple Silicon，兩階段合併）：
  - 全 workspace 測試：`cargo test --workspace` 全過（註：首輪全跑時未動到的 `style_resolver::cascade::tests::merge_hot_from_promotes_reused_entries_and_skips_one_shots` 出現一次既有位址雜湊碰撞偶發失敗，重跑後半段 `style_resolver` 至 `webcrypto` 全數通過）。
  - 格式與靜態檢查：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 與 `python3 scripts/sanity.py` 全 8 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`tla`、`docs` 759 份文件）全過。
  - WPT：第 1 階段 9 份目標檔（158 checks、0 unexpected；`subresource-integrity/subresource-integrity.html` 60/60，刪除 7 份全過 `.ini` 與收斂 `modulepreload.html.ini`），第 2 階段 `fetch/api/basic/` 整目錄 119 檔（1,234 checks、0 unexpected，刪除 `integrity.sub.any.js.ini`）；`content-security-policy/script-src/`、`default-src/`、`module/`、`preload/` 無迴歸。
  - 情境：`python3 scripts/test.py scenarios subresource-integrity` 與 `demo-script` 全過。
  - Mutation test：合計 35/35 caught（第 1 階段 20/20，抓出 `subresource::tests` 漏測 `wasm_loaded` 失敗分支並補測；第 2 階段 15/15，抓出 `redirect: "manual"` 測試 302 模擬回應應帶相符 body bytes 與檢查 ineligible console 錯誤並補測）。
