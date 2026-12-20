# RFC 0253 的細節：JSON 與 CSS Module Scripts（`with { type: "json" | "css" }`）

這份是 `README.md` 的補充，記錄設計選項分析、規範邊角檢查清單、現有程式碼接點與上游 WPT 盤點。結論與決定以 `README.md` 為準。

## 設計選項逐項比較

### 1. V8 Synthetic Module 的 default export 儲存（1A vs 1B）

| 面向 | 選項 1A：`Strong` 持 `Global<Array>` + `Linkage` 持 `Weak<Array>`（建議） | 選項 1B：`Linkage` 持 `HashMap<usize, Global<Value>>` + `ModuleRecords::drop` |
| --- | --- | --- |
| Context slot soundness | `Linkage` 維持 100% 僅含 `v8::Weak` 與純 Rust 資料，絕不會因漏清而撐住 `v8::Context` | 須依賴 `impl Drop for ModuleRecords` 清空 `Linkage` 中的 `Global`（與 `PromiseResolvers` 同例） |
| JSON 原始型別相容性 | `null`、`true`、`false`、Smi（如 `42`）、字串包於 1 元素 `v8::Array`（保證為 heap object），可安全建 `v8::Weak` | 直接存 `v8::Global<v8::Value>`，不需 boxing |
| 記憶體開銷 | 每個 JSON／CSS module 多配置一個 1 元素 `v8::Array`（約 32 B） | 無額外 JS 物件配置 |
| 執行期效能 | 零差異：求值執行一次 `SetSyntheticModuleExport` 後，後續讀取由 V8 直接自 module export cell 取得 | 相同 |
| 對照 Chromium | Blink `ValueWrapperSyntheticModuleScript` 由 `cppgc` 的 `TraceWrapperV8Reference`（從 `ModuleScript` 追蹤）持有值，不放進無 GC 追蹤的外部表 | 較接近 `PromiseResolvers` 而非 Blink `ModuleRecord` |

### 2. JSON 解析方式（2A vs 2B）

| 面向 | 選項 2A：`dom_js` 直接呼叫 `v8::json::parse`（建議） | 選項 2B：`dom_api` 先以 `serde_json` 解析成中間結構 |
| --- | --- | --- |
| 規範相符度 | 100% 對應 ECMA-262 §16.2.1.10 `ParseJSONModule`（呼叫 `%JSON.parse%`，不受頁面覆寫 `globalThis.JSON.parse` 影響），原生正確處理 `-0`、IEEE 754 精度、UTF-16 surrogate、`__proto__` 自有屬性與 realm 原生 `SyntaxError` | `serde_json::Value` 無法區分 `-0.0`／整數／特定大數，且須自行實作 `Object` 建構並避開 `[[Set]]` 觸發 `__proto__` 原型鍊污染 |
| 記憶體與效能 | 單次解析直接於 V8 heap 建構物件，零中介配置 | 多一次 Rust AST 配置與遞迴轉換成 V8 值 |
| 引擎隔離 | `dom_api` 仍與 V8 無關，僅在 `ModuleHost::compile` 傳遞 `source: &str` 與 `ModuleType` | `dom_api` 多出僅給 JSON module 用的中間型別 |
| 對照 Chromium | Blink `ValueWrapperSyntheticModuleScript::CreateJSONWrapperSyntheticModuleScript` 直接呼叫 `v8::JSON::Parse` | 無 |

### 3. `RequestDestination::Json` 與網路標頭（3A vs 3B）

| 面向 | 選項 3A：在 `protocol::network::RequestDestination` 新增 `Json`（建議） | 選項 3B：沿用 `RequestDestination::Script` 並由 renderer 手動加 `Accept` |
| --- | --- | --- |
| `Accept` 標頭 | `net::url_loader::accept_for(RequestDestination::Json)` 統一回傳 `application/json,*/*;q=0.5` | `protocol::network::ResourceRequest::validate` 禁止非 `EventSource` 在 renderer 端自填 `Accept`，須破壞既有安全檢查 |
| `Sec-Fetch-Dest` 標頭 | `net::sec_fetch::dest_value` 正確送出 `Sec-Fetch-Dest: json`（通過 WPT `fetch/metadata`） | 錯送成 `Sec-Fetch-Dest: script`，違反 Fetch Metadata 規範 |
| 跨源 `Referer` 檢查 | `RequestDestination::allows_cross_origin_referrer()` 納入 `Self::Json`，`browser::renderer_claim` 自動放行跨源模組的 `Referer`，不需改動 `browser` | 維持 `Script` 雖可過 `renderer_claim`，但語意混雜 |
| 與 RFC 0250（GPU process）衝突 | **零衝突**：僅動 `protocol/src/network.rs`（enum 加 1 variant，線材長度維持 1 byte）與 `devtools_network.rs`、`net/src/{url_loader,sec_fetch}.rs`；不動 `protocol::viz`、`ipc`、`viz`、`viz_platform`、`browser`、`shell` | 零衝突但無法通過標準測試 |

### 4. `<link rel="modulepreload">` 的 `media` 屬性（4A vs 4B）

- HTML §4.6.6.11 要求 `modulepreload` 在解析 URL 前／後檢查 `media` 屬性是否符合目前文件的媒體環境；不符合時直接中止（不送請求、不派發 `load` 或 `error`）。
- 既有 `css::media::MediaQueryList::parse` 與 `LayoutHost::media_environment` 已用於 `<link rel="stylesheet">` 與 `<picture>/<source media>`，`dom_js::modules::preload` 直接複用即可一次通過 `preload/modulepreload.html` 中 `script`、`style`、`json` 三類的 `matching media`、`non-matching media` 與 `empty media` 子測試。

## 規範與邊角檢查清單

1. **Import Attributes 驗證順序**（HTML §8.1.6.5 與 WPT `import-attributes/invalid-import-errors-order.html`）：
   - 先檢查是否有不支援的 attribute key（`key != "type"`）：靜態 `import` 丟 `SyntaxError`，動態 `import()` 丟 `TypeError`。
   - 再解析 specifier（`Window` 經 Import Map、Worker 僅 URL-like）：失敗丟 `TypeError`。
   - 最後檢查 `"type"` 值：缺省 → `JavaScript`；`"json"` → `Json`；`"css"` → `Window` 允許、`Worker` 丟 `TypeError` 且**不送網路請求**；其他任何值（包含 `""`、`"javascript"`、`"js"`、`"text"`）丟 `TypeError`。
2. **MIME 檢查**（HTML §8.1.6.5 + MIME Sniffing §4.3）：
   - JavaScript：`site::mime::is_javascript_mime_type`（既有 16 種 essence）。
   - JSON：`site::mime::is_json_mime_type`（`application/json`、`text/json`、或合法 HTTP token 之 `*/*+json`；任何含控制字元、分隔字元、空白或非 ASCII 的 `Content-Type` 均由 `extract_mime_type` 拒絕）。
   - CSS：嚴格等於 `text/css`（無視 quirks mode，與 `<link rel="stylesheet">` 不同）。
   - `<script type="module" src="x.json|x.css">` 與 `new Worker("x.css", { type: "module" })` 的根請求類型固定為 `JavaScript`，故遇到 JSON／CSS MIME 時必因 MIME 不符失敗。
3. **字元編碼與 BOM**（HTML §8.1.6.5 UTF-8 decode）：
   - 三種 module 一律使用 `encoding_rs::UTF_8.decode_with_bom_removal`：僅剝除開頭 UTF-8 BOM（`EF BB BF`），完全忽略 HTTP `Content-Type` 的 `charset` 參數與文件編碼；UTF-16BE／UTF-16LE BOM 視為無效 UTF-8 位元組轉為 U+FFFD（JSON 進而觸發 `SyntaxError`，CSS 依 CSS Syntax §3.3 同時將 `\0` 轉為 U+FFFD 並產生含 U+FFFD 的 selector）。
4. **Module Map 與轉址**：
   - 鍵值為 `(request_url, ModuleType)`（**請求 URL**，而非轉址後 URL），故透過轉址抓到同一目標與直接抓取目標屬於兩個不同的 module map entry（回傳不同 `CSSStyleSheet` 物件；WPT `css-module/redirect.html`）。
   - CSS module 的 `baseURL` 則為**轉址後的回應 URL**，確保相對 `url('./image.png')` 依最終位置解析（WPT `css-module/redirect-relative-urls.html`）。
   - 失敗的 fetch（網路錯誤、404、CORS 失敗、MIME 不符、SRI 不符、CSP 擋下）不留在 module map 中，後續同一 `(URL, ModuleType)` 會重新抓取（WPT `json-module/repeated-imports.any.js`、`css-module/repeated-import.html`）。
5. **CSS Module `CSSStyleSheet` 特性**：
   - 屬 constructed stylesheet（`SheetSource::Constructed`、`origin_clean: true`、`href: null`、`ownerNode: null`、`media: ""`、`disabled: false`），可加入同一文件或所屬 shadow root 的 `adoptedStyleSheets`，並支援 `cssRules`／`rules`／`insertRule`／`deleteRule`／`replaceSync`／`replace`。
   - `@import` 規則依 HTML／CSSOM 規範靜默略過，不觸發網路請求亦不拋錯，其後規則照常生效（WPT `css-module/import-css-module-basic.html`）。
   - 畸形 CSS 依標準 CSS error recovery 處理，仍成功產出 `CSSStyleSheet` 且重複匯入回傳同一實例（`===`；WPT `css-module/css-module-parse-error.html`）。
6. **CSP、Mixed Content 與 SRI／Import Map**：
   - JSON module：CSP `connect-src`（`Window` 與 `Worker` 靜態／動態與轉址皆同）、Mixed Content `ResourceKind::Fetch`（blockable）。
   - CSS module：CSP `style-src-elem`（繼承 `<script>` 或 `<link rel="modulepreload">` 的 `nonce`，轉址重檢）、Mixed Content `ResourceKind::Style`（blockable）。
   - SRI 與 Import Map `integrity`：靜態／動態匯入 JSON／CSS module 時，`Modulator::fetch_single` 既有 `host.resolve_integrity(&url)` 自動套用 Import Map `integrity`；`<link rel="modulepreload" as="json"|"style" integrity="...">` 與 `<script type="module" integrity="...">` 照既有規則驗證。

## Soundness 影響檢查（`crates/bindings`）

- 新增唯一 `unsafe` 區塊位於 `crates/bindings/src/module_record.rs` 的 `evaluate_synthetic_module` 中之 `v8::callback_scope!(unsafe scope, context)`：
  - **前提**：V8 僅在 isolate 執行緒上、於 `context` 內執行 `v8::Module::evaluate`（由 `Evaluation::evaluate` 在有效 `ContextScope` 內呼叫）時同步呼叫 `SyntheticModuleEvaluationSteps`。
  - **不碰 DOM**：該回呼僅查詢 `context.get_slot::<RefCell<Linkage>>()`（唯讀借用，不借 `StateScope`、不執行任意 JS），取出 `Weak<v8::Array>` 並呼叫 `set_synthetic_module_export` 與建立已 resolve 的 `Promise`。
  - **零 context 洩漏**：`Linkage` 不新增任何 `v8::Global`，強參照全部留在 `ModuleRecords::modules`（隨 realm drop）。
  - 實作第 1 階段時須同步更新 `crates/bindings/soundness.md` 的「`bindings` 的 V8 callback 和 context 的 slot」段落並執行 `python3 scripts/sanity.py unsafe`。

## 上游 WPT 盤點

### 計畫納管目錄與測試

- `html/semantics/scripting-1/the-script-element/json-module/`（約 21 支測試檔）：
  - `module.html`、`non-object.any.js`（window / dedicatedworker / sharedworker）、`parse-error.html`、`valid-content-type.html`、`invalid-content-type.any.js`、`charset.html`、`charset-2.html`、`charset-bom.any.js`、`http-accept-header.sub.html`、`cors-crossorigin-requests.html`、`credentials.sub.html`、`integrity.html`、`load-error-events.html`、`referrer-policies.sub.html`、`repeated-imports.any.js`、`script-element-json-src.html`、`parse-error-location.tentative.html`（若未附檔名則保留精準 `.ini` 或於實作期評估附檔名）、`json-module-service-worker-test.https.html`（未實作 Service Worker，預期失敗／略過）。
- `html/semantics/scripting-1/the-script-element/css-module/`（17 支測試檔）：
  - `import-css-module-basic.html`、`import-css-module-dynamic.html`、`css-module-parse-error.html`、`css-module-worker-test.html`、`content-type-checking.html`、`charset.html`、`charset-2.html`、`charset-bom.html`、`cors-crossorigin-requests.html`、`credentials.sub.html`、`integrity.html`、`load-error-events.html`、`redirect.html`、`redirect-relative-urls.html`、`relative-urls.html`、`referrer-policies.sub.html`、`repeated-import.html`、`script-element-css-src.html`。
- `fetch/metadata/generated/script-json-module-import-static.sub.html` 與 `script-json-module-import-static.https.sub.html`：驗證靜態 JSON module 的 `Sec-Fetch-Site`、`Sec-Fetch-Mode: cors`、`Sec-Fetch-Dest: json` 與無 `Sec-Fetch-User`。

### 預期收斂的既有 WPT `.ini`

- `content-security-policy/connect-src/connect-src-json-import-blocked.sub.html.ini` → 預期全過並刪除。
- `content-security-policy/connect-src/connect-src-json-import-allowed.sub.html.ini` → 預期全過並刪除。
- `content-security-policy/style-src/import-style-blocked.sub.html.ini` → 預期全過並刪除。
- `content-security-policy/style-src/import-style-allowed.sub.html.ini` → 預期全過並刪除。
- `preload/modulepreload-as.html.ini` → 刪除 `as="style"` 與 `as="json"` 兩筆失敗，僅保留 `as="text"`。
- `preload/modulepreload.html.ini` → 刪除 `script` non-matching media 以及 `style`／`json` 全部非 Resource Timing 子測試失敗（使用 `performance.getEntriesByName` 與 `text` module 的子測試保留）。
- `html/semantics/scripting-1/the-script-element/import-attributes/` → 確認全過無回歸。

## 參考資料

- WHATWG HTML Living Standard §8.1.6.5（Module scripts: "module type allowed", "module type to destination", "fetch a single module script", "create a JSON module script", "create a CSS module script"）
- WHATWG HTML Living Standard §4.6.6.11（Link type `"modulepreload"`）
- WHATWG Fetch Standard（`Accept` header、Request destination `"json"`／`"style"`、`Sec-Fetch-Dest`）
- WHATWG MIME Sniffing Standard §4.3（JSON MIME type）
- W3C Content Security Policy Level 3 §6.6.1（`connect-src`）、§6.6.1（`style-src-elem`）
- ECMA-262 §16.2.1.10（`ParseJSONModule`）與 Synthetic Module Records
- Chromium Blink：`third_party/blink/renderer/core/script/value_wrapper_synthetic_module_script.cc`、`module_map.cc`、`modulator_impl_base.cc`、`preload_helper.cc`
