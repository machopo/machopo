# RFC 0170 的進度：Encoding 補完（`TextEncoder`／`TextDecoder`、HTML URL 編碼與文件解碼修正）

開始日期：2026-12-07

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `dom::encoding` 共用層、HTML `encoding-parse a URL` 與文件解碼順修 | 還沒開始 | |
| 2. `TextEncoder`／`TextDecoder`（`[AllowShared]` 與 `bindings::write_backing_store_bytes`）與收尾 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 共用輸出編碼與 UTF-8 零配置快路徑 | `dom` 單元測試（`output_encoding`、`encode_html`、`parse_url_with_encoding`） |
| HTML `encoding-parse a URL` 全入口與 UTF-8 例外 | `dom`/`dom_api`/`dom_js` 測試與 WPT（`anchor-src-encoding.html`、`location-encoding-parse.html`、`worker-url-encoding.html`、`encoding/*-encoder.html`、`encode-href`、`url/percent-encoding.window.js`） |
| 文件解碼順修（雙 BOM、XML MIME、同源子 iframe 繼承） | `html`/`dom_api`/`shell` 測試與 WPT（`encoding/remove-only-one-bom.html`、`encoding/utf-32.html`、`encoding/utf-32-from-win1252.html`） |
| `TextDecoder` 與 `TextEncoder`（含 SAB 原地 relaxed atomic 寫入與拒絕 RAB／GSAB） | `dom`/`dom_api`/`dom_js` 測試、WPT（`allow-resizable.html`、`Blob-{array-buffer,bytes,text}.any.js`、`encoding/` 根目錄與 `legacy-mb-schinese` decoder），零新增 `unsafe` |
| Mutation test 與全 workspace 靜態檢查 | 每段 `test.py mutate`、`sanity.py` 全項、`cargo test --workspace`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`；merge 後手動觸發 `gc.yml` |

## 做過的檢查

待第 1 段開始後記錄。
