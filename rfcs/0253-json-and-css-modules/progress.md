# RFC 0253 的進度：JSON 與 CSS Module Scripts（`with { type: "json" | "css" }`）

開始日期：2026-12-20

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：Synthetic Module 底座與 JSON Module Scripts | 進行中 | |
| 第 2 階段：CSS Module Scripts 與 `<link rel="modulepreload">` 擴充 | 未開始 | |
| 第 3 階段：WPT 納管與收斂、Demo、情境測試與文件收尾 | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| V8 Synthetic Module（`compile_synthetic` / `evaluate_synthetic_module`）與 realm GC 不洩漏 | `bindings` 單元測試（靜態／動態、原始值／物件、重複求值單例、`modules_go_with_their_realm`）與 `scripts/sanity.py unsafe` |
| MIME Sniffing §4.3 JSON MIME、`RequestDestination::Json`、`Accept`、`Sec-Fetch-Dest` | `site`、`protocol`、`net` 單元測試與 WPT `json-module/{valid,invalid}-content-type*`、`http-accept-header.sub.html`、`fetch/metadata/generated/script-json-module-import-static*.html` |
| JSON Module Scripts 端到端（`Window`／`Worker`、UTF-8／BOM、CSP `connect-src`、SRI／Import Map、CORS、credentials、referrer policy、parse error） | `dom_api`、`dom_js`、`renderer` 測試、第 1 階段 mutation test 與 WPT `json-module/`、`content-security-policy/connect-src/connect-src-json-import-*.sub.html` |
| CSS Module Scripts 端到端（constructed `CSSStyleSheet`、轉址後 `baseURL`、相對 `url()`、`adoptedStyleSheets`、忽略 `@import`、容錯、Worker 請求前拒絕、CSP `style-src-elem`、SRI／Import Map） | `dom_api`、`dom_js` 測試、第 2 階段 mutation test 與 WPT `css-module/`、`content-security-policy/style-src/import-style-*.sub.html` |
| `<link rel="modulepreload">` 支援 `as="json"`、`as="style"` 與 `media` 篩選 | `dom_js` 測試、第 2 階段 mutation test 與 WPT `preload/modulepreload-as.html`、`preload/modulepreload.html` |
| Demo 與情境測試 | `resources/demo.html` 區塊與 `tests/scenarios/` 情境測試 |

## 做過的檢查

（進行中）
