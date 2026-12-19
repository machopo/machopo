# RFC 0248 的細節：Subresource Integrity（SRI）

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

每一節開頭寫它憑的是什麼：「讀過」是 2026-12-19 在 `main`（`9d88890f`）上直接讀過程式或測試；「查過規範／摘要」是透過網路查詢對照 W3C SRI、Fetch、CSP3 與 Chromium 原始碼摘要，開工實作各段前若涉邊角須再以測試與程式碼複核。

## 現有的接點

讀過，2026-12-19 在 `main`（`9d88890f`）上。

| 項目 | 現在經過的地方 | 現況 |
| --- | --- | --- |
| `<script integrity>` reflection | `crates/dom_api/src/interfaces.rs`（`HTMLScriptElement`） | 已有 `integrity` content attribute reflection（`names::local::INTEGRITY`），但 `prepare_with` 與 `prepare_wasm_script` 未讀取 |
| `<link integrity>` reflection | `crates/dom_api/src/interfaces.rs`（`HTMLLinkElement`） | 已有 `integrity` reflection，但 `link_style.rs` 與 `dom_js/src/modules.rs::preload` 未讀取 |
| `RequestInit.integrity` / `Request.integrity` | `crates/dom/src/fetch.rs`（`RequestData::integrity`）、`crates/dom_api/src/request.rs` | 已存於 `RequestData` 並可讀取，但 `dom_api/src/fetch.rs::start` 建立 `FetchRequest` 時未帶出，也沒有在 `FetchRecord` 保存 |
| Hash 型別與 base64 解碼 | `crates/site/src/csp.rs` | 已有 `HashAlgorithm`（`Sha256 < Sha384 < Sha512`，已衍生 `Ord`）、`Hash { algorithm, digest }`、`is_base64`、`HASH_ENGINE`（支援 base64／base64url、不拘 padding、允許尾端位元） |
| 同步 SHA-256／384／512 計算 | `crates/webcrypto/src/lib.rs`（`webcrypto::digest`） | 已有吃 slice 的同步 `webcrypto::digest(HashAlgorithm, &[u8]) -> Vec<u8>`（底層 AWS-LC），`dom` 與 `dom_api` 均已依賴 `webcrypto` |
| HTTP `Content-Encoding` 解壓縮 | `crates/net/src/http.rs`、`crates/net/src/content_encoding.rs` | `net` 端已還原 `gzip`／`deflate`／`br`，送至 renderer 的位元組即為解壓縮後的原始 body（W3C SRI 所要求的雜湊對象） |
| Classic／module／wasm `<script>` 回應 | `crates/dom_api/src/subresource.rs`（`script_loaded`、`module_loaded`、`wasm_loaded`）、`crates/dom_api/src/document_loader.rs`（`script_fetched`） | 已帶 `SubresourceResponse { status, mime_type, charset, url, opaque, nosniff, body, referrer_policy }`，未驗 SRI |
| `<link rel="stylesheet">` 回應 | `crates/dom_api/src/link_style.rs`（`send_sheet_fetches`）、`crates/dom_api/src/subresource.rs`（`stylesheet_text`）、`crates/dom_api/src/document_loader.rs`（`sheet_fetched`） | `SentSheet` 未記 `integrity`；`stylesheet_text` 回傳 `None` 時 `sheet_fetched` 設空樣式表、記失敗並派發 `error` |
| `<link rel="alternate stylesheet" disabled>` | `crates/dom/src/cssom.rs`（`stylesheet_link_href`）、`crates/style/src/sheets.rs`（`of_preferred_set`） | `link.disabled = false` 會移除 `disabled` 屬性觸發抓取，但 `of_preferred_set` 因無 `explicitly_enabled` 旗標而忽略有 `title` 的 alternate stylesheet；`Node::flags` 的 `NON_BLOCKING` 位元在 `<link>` 上閒置可借用 |
| `<link rel="modulepreload">` 與 module map | `crates/dom_js/src/modules.rs`（`preload`、`start_graph`）、`crates/dom_api/src/module.rs`（`Modulator`） | `Modulator::fetched` 在抓取失敗（`None`）時已從 `self.map` 移除，不會汙染後續載入；`Linker` 目前將 `metadata` 向下傳給所有後代，新增 `integrity` 時須注意**只作用於根模組**不傳給靜態 `import` 後代 |
| `fetch()` 串流 vs 整份收齊 | `crates/renderer/src/loader.rs`（`fetch_resource_request`）、`crates/renderer/src/body_collector.rs`（`BodyCollector`）、`crates/browser/src/render_process_host.rs`（`fetch_for_renderer`） | `resource.stream_response = false` 時 Browser 送 `ResourceResponseHead { collect: true }`，renderer IO thread 的 `BodyCollector` 收齊（守 1 GiB `BODY_LIMIT`）後以 `ResourceResponse` 投遞；main thread（`documents.rs::resource`）與 worker thread（`worker_thread.rs`）均已處理 `ResourceResponse` 轉交 `engine.fetch_response` |
| `start_fetch` 與 `refuse_fetch` 的 `streaming` 標記 | `crates/renderer/src/render_thread/documents.rs`（`RendererLoadSink::start_fetch`）、`crates/renderer/src/worker_thread.rs`（`refuse_fetch`） | `documents.rs` 目前對 `request_urls.sent_by_sink` 硬編碼 `true`、`worker_thread.rs::refuse_fetch` 傳 `!request.is_beacon`；當帶 SRI 的 `fetch()` 改為 `stream_response = false` 時兩處須同步改依 `stream_response` 判斷 |
| CSP 外部請求檢查 | `crates/site/src/csp.rs`（`FetchMetadata`、`refusal_of_request`） | `FetchMetadata` 目前只有 `nonce` 與 `parser_inserted`；`refusal_of_request` 尚未以 SRI hash 放行外部 `script-src-elem` |

## 規範與邊角整理

查過規範／摘要並直接核對 WPT（2026-12-19）：

### 1. W3C SRI 解析與比對（§3.1–§3.3）

- **切分與語法**：以 ASCII 空白（` `、`\t`、`\n`、`\x0C`、`\r`）切 token；每個 token 先以第一個 `?` 切出 `hash-expression`（忽略 `?` 後選項，如 `?foo=bar?spam=eggs`）；再比對 `sha256-`、`sha384-`、`sha512-`（ASCII 不分大小寫，不含 `sha-256-`）。
- **Base64 寬鬆度與非法字元**：
  - 須接受標準 base64（`+`、`/`）與 base64url（`-`、`_`），且允許省略尾端 `=` padding（WPT `fetch/api/basic/integrity.sub.any.js` 明確測 `missing padding`、`base64url`、`base64url with missing padding` 皆須通過）。
  - 含非 base64 字元（如 `.`、`%`）或中間含 `=` 或尾端多於 2 個 `=` 時，該 token 視為無效並忽略（WPT `subresource-integrity.html` 的 `sha256-...` 與 `preload/modulepreload.html` 的 `...=%` 皆預期載入成功）。
  - 語法合法但長度與實際雜湊位元組數不符（如 `sha256-deadbeef...` 44 字元無 `=`、`sha384-doesnotmatch`、`sha256-xyz`）**不可**在解析階段丟棄，必須保留為該演算法的項目，讓比對必然失敗（WPT `subresource-integrity.html`、`module/integrity.html`、`preload/modulepreload.html`、`script-src-sri_hash.sub.html` 皆測此情況）。
- **最強演算法原則（Priority）**：
  - 強度順序：`sha512 > sha384 > sha256`。
  - 只取已解析集合中最強演算法的子集合；只要該子集合中**任一**項目符合實際雜湊即通過；若較弱演算法相符但較強演算法不符，仍判失敗。
  - 若解析後集合為空（空字串、全為未知演算法如 `foo666-...`、或全為格式錯誤 token），直接通過（不擋、不算雜湊）。
- **回應資格（CORS-same-origin）**：
  - 僅同源（`ResponseTainting::Basic`）或 CORS 允許（`ResponseTainting::Cors`）的回應有資格做 SRI 驗證；`ResponseTainting::Opaque`（跨源 `no-cors`）與 `OpaqueRedirect`（`redirect: "manual"` 收到 3xx）一律失敗。
- **空 body vs null body**：
  - HTTP `200` 帶 0-byte body 是空位元組序列（`b""`），以空序列的 SHA-256／384／512 驗證。
  - HTTP `101`／`103`／`204`／`205`／`304` 屬 null-body status，對帶有效 SRI 的 `fetch()` 依 Fetch §4.3 視為驗證失敗（網路錯誤）。
  - HTTP `404` 等錯誤狀態碼：`<script>` 與 `<link rel="stylesheet">` 本身就會因 `!(200..300)` 失敗；`fetch()` 不擋非 2xx，仍對其 body 驗 SRI，通過即 resolve 該 `Response`。

### 2. CSP3 外部 script SRI hash 放行（CSP3 §6.7.2.1）

- 僅套用於 `script-src-elem`（涵蓋 fallback 至 `script-src` 與 `default-src`）。
- 若請求帶有的 `integrity` 解析出非空 hash 集合，且集合中的**每一筆**（all）已識別 hash 都存在於治理 directive 的 hash 來源清單（不區分演算法大小寫、相容 base64／base64url）中，則允許該請求，優先於 `'strict-dynamic'` 與 host 比對（WPT `script-src-sri_hash.sub.html`、`default-src-sri_hash.sub.html`、`script-src-strict_dynamic_hashes.html`、`script-src-report-only-policy-works-with-external-hash-policy.html`）。
- 未知演算法（如 `sha999-xyz`）在解析階段略過，因此「有效匹配 hash + 未知演算法」仍通過；「有效匹配 hash + 另一個不在 policy 的 `sha256-xyz`」不通過 hash 放行（改回落到 host 比對）。
- 若 host 本身已被 policy 放行，但 `integrity` 的 hash 不在 policy 裡，CSP 仍由 host 放行，實際內容後續仍由 SRI 驗證。

### 3. 元素與模組生命週期邊角

- **`<script>` 快照時機**：`integrity` 在 HTML「prepare the script element」當下快照；prepare 之後移除或改寫 `integrity` 屬性不影響進行中的驗證（`subresource-integrity.html` 測了四組組合）。
- **Inline `<script>`**：無論 classic 或 module，inline `<script>` 一律忽略 `integrity`（`module/integrity.html`）。
- **Module graph**：`<script type="module" src="…" integrity="…">` 的 `integrity` 只驗根模組，不繼承給靜態 `import` 後代與動態 `import()`（`module/integrity.html` 測根模組與其相依子模組一併執行）。
- **`modulepreload` 失敗不汙染 module map**：`modulepreload` 因 SRI 失敗時移出 module map 並派發 `error`，後續無 `integrity` 的 `<script type="module">` 重新抓取成功（`preload/modulepreload-sri.html`）。

## Chromium 的做法

查過規範／摘要（2026-12-19）：

- **SRI 解析與驗證**：`third_party/blink/renderer/platform/loader/subresource_integrity.cc`（`SubresourceIntegrity::ParseAttribute`、`ParseDigest`、`CheckSubresourceIntegrity`、`CheckSubresourceIntegrityImpl`）。在 renderer（Blink）端執行，收齊資源位元組後使用 BoringSSL 計算最強演算法雜湊；空有效 metadata 早退放行；不具 CORS-same-origin 資格時拒絕並輸出 console 錯誤；雜湊不符時計算實際雜湊並輸出 console 錯誤（`Failed to find a valid digest in the 'integrity' attribute for resource '…' with computed SHA-… integrity '…'. The resource has been blocked.`）。
- **`fetch()`**：`FetchManager::Loader` 在帶有 `integrity` metadata 時緩衝完整回應 body，驗證通過才 resolve `Response`，否則以網路錯誤 reject。
- **CSP 外部 script hash**：`third_party/blink/renderer/core/frame/csp/csp_directive_list.cc`（`CSPDirectiveListAllowFromSource`）在 `script-src-elem` 檢查全部已解析 `integrity_metadata` hash 是否皆在 source list 中。

## WPT 盤點

讀過 `target/wptrunner/MANIFEST.json` 與各測試檔原文（2026-12-19）：

### 本 RFC 涵蓋

- **新增納管**：
  - `subresource-integrity/subresource-integrity.html`（classic `<script>` 與 `<link rel="stylesheet">` 完整 SRI 矩陣，含 prepare 後改屬性、CORS、未知演算法、`?` 選項、`rel` 多關鍵字、`alternate stylesheet` 啟用）。
- **既有測試收斂（預期清光 `.ini`）**：
  - `fetch/api/basic/integrity.sub.any.js`（window、dedicatedworker、sharedworker 三種 global）。
  - `html/semantics/scripting-1/the-script-element/module/integrity.html`。
  - `preload/modulepreload-sri.html`。
  - `content-security-policy/script-src/script-src-sri_hash.sub.html`。
  - `content-security-policy/default-src/default-src-sri_hash.sub.html`。
  - `content-security-policy/script-src/script-src-strict_dynamic_hashes.html`。
  - `content-security-policy/script-src/script-src-report-only-policy-works-with-external-hash-policy.html`。
- **既有測試部分收斂**：
  - `preload/modulepreload.html`：預期清除「`link rel=modulepreload with integrity mismatch`」與「`link rel=modulepreload with integrity mismatch2`」兩項失敗（其餘失敗屬 Resource Timing 與 JSON／CSS／text module，不在範圍內）。

### 不納入的 WPT 與原因

- `subresource-integrity/signatures/`：簽章式 SRI（`ed25519`、`Accept-Signature`），不在範圍內。
- `subresource-integrity/integrity-policy/`：`Integrity-Policy` HTTP 標頭，不在範圍內。
- `subresource-integrity/unencoded-digest/`：`Unencoded-Digest` HTTP 標頭，不在範圍內。
- `preload/subresource-integrity*.html`：依賴 `<link rel="preload">` 與 Resource Timing，不在範圍內。
- `preload/modulepreload-sri-importmap.html`、`import-maps/*integrity*.html`：依賴 import map，不在範圍內。
- `html/semantics/scripting-1/the-script-element/{css,json,text}-module/integrity.html`：machopo 僅支援 JavaScript module。
- `css/css-values/urls/integrity/`：CSS Values 5 `url(... integrity(...))`，不在範圍內。

## 參考資料

- [Subresource Integrity（W3C）](https://w3c.github.io/webappsec-subresource-integrity/)
- [Fetch Standard（WHATWG）](https://fetch.spec.whatwg.org/)（main fetch 的 integrity metadata 檢查）
- [Content Security Policy Level 3（W3C）](https://w3c.github.io/webappsec-csp/)（§6.7.2.1 Does request match source list?）
- [HTML Standard（WHATWG）](https://html.spec.whatwg.org/)（prepare the script element、fetch a single module script、`<link rel="stylesheet">`、`modulepreload`）
