# RFC 0172 的進度：`Referrer-Policy`、`Referer` header 與 `document.referrer`

開始日期：2026-12-08

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 核心型別、`net` `Referer` 管線、`PolicyContainer` 繼承、`fetch()` 與 `Document.referrer` | 還沒開始 | |
| 2. `<meta name="referrer">`、元素 `referrerpolicy` 與 `rel="noreferrer"` | 還沒開始 | |
| 3. Module Graph、Worker Module、CSS Stylesheet 與收尾 | 還沒開始 | |

## 驗收

| 領域 | 怎麼驗證 |
| --- | --- |
| `ReferrerPolicy` 與 `net` 計算核心 | 第 1 段驗證：`protocol`／`net` 單元與整合測試（header 解析、8 種政策矩陣、4096-byte 降 origin、redirect 單調降級與覆寫、preflight `Referer`、`Vary: Referer`、`Origin: null`） |
| `PolicyContainer` 繼承與安全邊界 | 第 1 段驗證：`browser` 測試（HTTP header、`about:blank`、`srcdoc`、`data:`、`blob:`、dedicated／shared worker、session history、導覽權威取值、subresource `check_request`） |
| `fetch()` 與 `Document.referrer` | 第 1 段驗證：`dom_js`／`shell` 測試與 `fetch/api/`、基礎導覽 WPT |
| `<meta name="referrer">`、元素 `referrerpolicy` 與 `rel="noreferrer"` | 第 2 段驗證：`dom`／`dom_api`／`dom_js`／`browser` 測試（`DidUpdateReferrerPolicy`、`PRAGMAS_SEEN`、legacy 關鍵字、`rel-attribute-clearing`、`the-img-element/relevant-mutations`） |
| Module Graph 與 CSS Stylesheet | 第 3 段驗證：`module/`、`workers/modules/`、`referrer-policy/css-integration/` 與相關 WPT |
| Mutation test 與全 workspace 靜態檢查 | 每段跑對應 TOML mutation spec、`sanity.py` 全項、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` |

## 做過的檢查

尚無。
