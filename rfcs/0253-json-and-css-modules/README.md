# RFC 0253：JSON 與 CSS Module Scripts（`with { type: "json" | "css" }`）

- 開始日期：2026-12-20
- 狀態：✅ 已完成：2026-12-20（實作平台：Linux x86_64；已決定的事項第 1 到 5 條；進度與驗收見 `progress.md`）
- 細節：`details.md`
- 進度和驗收：`progress.md`

## 摘要

實作 WHATWG HTML §8.1.6.5 與 ECMA-262 Import Attributes 的 **JSON Module Scripts**（`with { type: "json" }`）與 **CSS Module Scripts**（`with { type: "css" }`），包含靜態 `import ... with { type: "json" | "css" }`、動態 `import(specifier, { with: { type: "json" | "css" } })`、`(URL, ModuleType)` 複合鍵 Module Map、V8 Synthetic Module Record 封裝、MIME Sniffing §4.3 JSON／CSS 嚴格類型與 UTF-8 解碼、`Accept` 與 `Sec-Fetch-Dest` 網路標頭、CSP（`connect-src`／`style-src-elem`）與 Mixed Content、Worker 支援 JSON 並於請求前拒絕 CSS，以及 `<link rel="modulepreload" as="json" | "style">` 連同 `media` 屬性篩選。整體改動集中在 `bindings`、`site`、`protocol`（僅 `RequestDestination::Json` 與 DevTools 分類）、`net`、`dom`、`dom_api`、`dom_js`、`renderer`，不碰 `viz`、`viz_platform`、`ipc`、`compositor`、`browser` 與 `shell`，與進行中的 GPU process（RFC 0250）零衝突。

## 動機

現況：

- `bindings::ModuleRecords` 與 `dom_api::module::Modulator` 目前僅支援 JavaScript `SourceTextModule`，`Modulator::map` 僅以單一 `Url` 為鍵；`resolve_request_with` 遇到任何 `with { type: ... }`（包含 `"json"` 與 `"css"`）一律以 `TypeError` 拒絕。
- `dom_api::subresource::module_loaded` 硬編碼檢查 `is_javascript_mime_type`；`protocol::network::RequestDestination` 缺少 `Json`，因此無法為 JSON module 送出 `Accept: application/json,*/*;q=0.5` 與 `Sec-Fetch-Dest: json`，也無法將 JSON／CSS module 分別交由 CSP 的 `connect-src` 與 `style-src-elem` 檢查。
- `<link rel="modulepreload">` 遇到 `as="json"` 或 `as="style"` 一律直接派發 `error` 事件且不送出請求，亦未評估 `media` 屬性。
- 現代 Web 元件、設計系統與前端框架普遍以 `import data from "./config.json" with { type: "json" }` 與 `import styles from "./card.css" with { type: "css" }; shadowRoot.adoptedStyleSheets = [styles]` 載入設定與樣式表；先前完成的 Import Maps 與 `adoptedStyleSheets` 底座皆已就緒，補上 JSON 與 CSS Module Scripts 可完整串起現代原生態 ES Modules 開發體驗。

目標：

1. 完整支援靜態與動態 **JSON Module Scripts**（`with { type: "json" }`），於 `Window`、`DedicatedWorker` 與 `SharedWorker` 皆可使用，支援所有合法 JSON 根值（object、array、string、number、boolean、null）、嚴格 MIME Sniffing §4.3 驗證、強制 UTF-8 解碼（去 UTF-8 BOM、忽略 `charset` 與 UTF-16 BOM）、`Accept: application/json,*/*;q=0.5`、`Sec-Fetch-Dest: json`、CSP `connect-src`、SRI／Import Map `integrity`、CORS、credentials 與 referrer policy，以及語法錯誤回報 `SyntaxError`。
2. 完整支援靜態與動態 **CSS Module Scripts**（`with { type: "css" }`），產出所屬文件 realm 的 constructed `CSSStyleSheet`（`baseURL` 為轉址後回應 URL、`origin-clean` 為 `true`、`href` 為 `null`、可直接加入 `document.adoptedStyleSheets` 與 `shadowRoot.adoptedStyleSheets`、忽略 `@import`、容忍語法錯誤並恢復後續規則）、嚴格 `text/css` MIME 檢查、強制 UTF-8 解碼、`Accept: text/css,*/*;q=0.1`、`Sec-Fetch-Dest: style`、CSP `style-src-elem`、SRI／Import Map `integrity`、CORS、credentials 與 referrer policy，並於 Worker 中**在發起任何請求之前**以 `TypeError` 拒絕。
3. 依 HTML §8.1.6.5 將 realm 的 Module Map 改以 `(URL, ModuleType)` 雙鍵索引，允許同一 URL 分別以不同 module type 載入而不互相汙染，維持失敗 fetch 不快取、同一鍵重複匯入回傳同一物件（`===`）。
4. 擴充 `<link rel="modulepreload">` 支援 `as="json"`、`as="style"`（含與後續靜態／動態 `import` 共用 module map、語法錯誤仍觸發 `load`、MIME 不符觸發 `error`）及 `media` 屬性比對。
5. 完整涵蓋 WPT `html/semantics/scripting-1/the-script-element/json-module/`、`css-module/`、`import-attributes/`，並收斂既有的 `content-security-policy/connect-src/connect-src-json-import-*.sub.html`、`content-security-policy/style-src/import-style-*.sub.html`、`preload/modulepreload-as.html` 與 `preload/modulepreload.html`。

**不在範圍內**：

- Text Module Scripts（`with { type: "text" }` 與 `<link rel="modulepreload" as="text">`）：非本次範圍，仍維持 `TypeError`／`error`。
- WebAssembly ESM Integration（`import ... from "./mod.wasm"`）與 `import source` / `import defer`。
- 舊版非標準 `assert { type: ... }` 語法（V8 與 TC39 已全面移轉至 `with { type: ... }`）。
- `Link: <...>; rel=modulepreload` HTTP 標頭與 Resource Timing（`performance.getEntriesByName`）。
- Service Worker 中的 JSON／CSS module（machopo 尚未實作 Service Worker）。
- `dom_wasm` WIT 與非 JS 引擎（JSON／CSS module 屬 ES Module 機制，僅供 JS realm 使用）。

要解決的 `docs/limitations.md` 裡的限制（完成後更新或移除）：

- 「Script」：module script 條目中「僅支援 JavaScript module（`with { type: "json" }`、`"css"` 是 `TypeError`）」。
- 「Script」：`modulepreload` 條目中「`as` 是 `json`、`style`、`text` 的分派 `error`、不抓（machopo 只有 JavaScript 的 module，Chrome 會抓 JSON 和 CSS 的）」→ 收斂為僅 `as="text"` 仍分派 `error`。
- 「隔離」：CSP 條目中補記 JSON module 受 `connect-src` 管轄、CSS module 受 `style-src-elem` 管轄。

## 設計概要

對網頁作者而言，完成後可直接使用標準 Import Attributes 載入 JSON 與 CSS 模組，並搭配 Import Maps 與 `adoptedStyleSheets`：

```html
<link rel="modulepreload" href="/data/config.json" as="json">
<link rel="modulepreload" href="/styles/theme.css" as="style" media="screen">

<script type="module">
  import config from "/data/config.json" with { type: "json" };
  import themeSheet from "/styles/theme.css" with { type: "css" };

  document.adoptedStyleSheets = [...document.adoptedStyleSheets, themeSheet];
  console.log(config.version);

  const extra = await import("/data/extra.json", { with: { type: "json" } });
  console.log(extra.default);
</script>
```

關鍵行為變化：

- **型別隔離與單例語意**：同一 URL 搭配 `with { type: "json" }`、`with { type: "css" }` 或無 `with`（JavaScript）在 Module Map 中分屬不同鍵；同一 `(URL, ModuleType)` 重複靜態或動態匯入永遠回傳同一個解析物件或 `CSSStyleSheet` 實例（`===`）；未帶 `with { type: "json" | "css" }` 而直接匯入 `.json`／`.css` 或以 `<script type="module" src="...">` 載入，仍因 JavaScript MIME 檢查失敗而觸發錯誤。
- **Worker 行為**：`DedicatedWorker` 與 `SharedWorker`（`{ type: "module" }` 或 classic worker 的動態 `import()`）可正常匯入 JSON module；匯入 CSS module 時直接產生 `TypeError` 且不發出網路請求。
- **網路與安全標頭**：JSON module 送出 `Accept: application/json,*/*;q=0.5` 與 `Sec-Fetch-Dest: json`，並受 CSP `connect-src` 管制；CSS module 送出 `Accept: text/css,*/*;q=0.1` 與 `Sec-Fetch-Dest: style`，並受 CSP `style-src-elem`（支援繼承自 `<script>` 或 `<link rel="modulepreload">` 的 `nonce`）管制。

## 詳細設計

### 1. V8 Synthetic Module（`crates/bindings`）

採用選項 1A（`Strong` 持有 1 元素 `v8::Array` box 的 `v8::Global<v8::Array>`、`Linkage` 僅持有 `v8::Weak<v8::Array>`）：

- `crates/bindings/src/module_record.rs` 新增：
  - `ModuleRecords::compile_synthetic(&mut self, scope, url: &str, base_url: &str, default_export: v8::Local<'_, v8::Value>) -> Compiled`：
    - 建立單元素 `v8::Array::new_with_elements(scope, &[default_export])` 作為 heap box（讓 `null`、`true`、`false`、Smi、字串、物件與 `CSSStyleSheet` wrapper 皆能合法建立 `v8::Weak`）。
    - 呼叫 `v8::Module::create_synthetic_module(scope, module_name, &[default_str], evaluate_synthetic_module)` 建立 `SyntheticModule`。
    - 將 `v8::Global<v8::Module>` 與 `v8::Global<v8::Array>` 存入 `ModuleRecords::modules`（`Strong`）；將 `v8::Weak<v8::Module>` 與 `v8::Weak<v8::Array>` 存入 context slot 的 `Linkage`（`Linked`），維持 `Linkage` **零 `v8::Global`** 的既有 soundness 不變式。
    - 回傳 `Compiled { module, requests: Some(Vec::new()) }`（Synthetic Module 無子依賴）。
  - `ModuleRecords::compile_error(&mut self, scope, base_url: &str, error: v8::Local<'_, v8::Value>) -> Compiled`：供 JSON 解析失敗（`v8::json::parse` 拋出 `SyntaxError`）時直接建立帶 `parse_error` 的模組紀錄（`record: None`、`requests: None`）。
  - `evaluate_synthetic_module(context, module) -> Option<v8::Local<'s, v8::Value>>`：
    - 使用 `v8::callback_scope!(unsafe scope, context)`（與同檔案 `resolve_module`、`initialize_import_meta` 相同前提：僅於 V8 在 `context` 的 isolate thread 執行 `Module::evaluate` 時同步回呼；補齊 `// SAFETY:` 註解並同步更新 `crates/bindings/soundness.md`）。
    - 透過 `Linkage::find(scope, module)` 取得 `Linked::synthetic_export` 的弱參照，解出 index `0` 的值，呼叫 `module.set_synthetic_module_export(scope, "default", value)`。
    - 建立並以 `undefined` resolve 一個 `v8::PromiseResolver`，回傳 `Some(resolver.get_promise(scope).into())`（與 Blink `ValueWrapperSyntheticModuleScript::EvaluationSteps` 相同，讓 `Evaluation::evaluate` 的 `v8::Local::<v8::Promise>::try_from(completion)` 統一適用於根為 Synthetic Module 的動態 `import()` 與靜態子依賴）。
- 既有 `resolve_module` 已透過 `(specifier, attributes)` 比對 `Linked::requests`，同一模組對同一 specifier 帶不同 `with { type: ... }` 會自然對應到不同索引。
- 新增 `bindings` 單元測試（靜態／動態匯入 Synthetic Module、原始型別與物件匯出、重複求值單例，以及擴充 `modules_go_with_their_realm` 驗證持有跨參照物件的 Synthetic Module 隨 realm 回收不洩漏）。

### 2. `ModuleType`、Module Map 鍵值與請求解析（`site` / `dom` / `dom_api`）

採用選項 2A（`dom::ModuleType` 貫穿 `Modulator`、`ScriptRequest`、`ScriptFetch`、`SentScript`、`subresource::module_loaded` 與 `WorkerGlobalHost`，JSON 直接用 `v8::json::parse`，CSS 直接建 constructed `CssStyleSheet`）：

- **`crates/site/src/mime.rs`**：新增 `is_json_mime_type(essence: &str) -> bool`，實作 MIME Sniffing §4.3：確認 `type/subtype` 兩段皆為合法 HTTP token，且為 `application/json`、`text/json`（ASCII 不分大小寫）或 `subtype` 以 `+json` 結尾（ASCII 不分大小寫）。（既有 `extract_mime_type` 已先拒絕含控制字元、分隔字元、空白或非 ASCII 的無效 `Content-Type`。）
- **`crates/dom/src/script.rs` 與 `crates/dom/src/fetch.rs`**：
  - 定義 `#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)] pub enum ModuleType { #[default] JavaScript, Json, Css }`。
  - `ScriptFetch` 與 `SentScript` 新增 `module_type: ModuleType`（或將既有 `module: bool` 整合為 `module: Option<ModuleType>`，保持呼叫點清晰且無法表達無效狀態）。
- **`crates/dom_api/src/module.rs`**：
  - 定義 `ModuleKey = (Url, dom::ModuleType)`；`Modulator::map`、`Linker::visited`、`ModuleScript::children` 全部改用 `ModuleKey` 索引，`PendingFetch` 改存 `key: ModuleKey`。
  - `ModuleHost::fetch` 與 `ModuleHost::compile` 新增 `module_type: dom::ModuleType` 參數；`Modulator::fetch_tree_with_referrer` 新增 `module_type: dom::ModuleType` 參數（`<script type="module">` 永遠傳 `JavaScript`；`import()` 與 `<link rel="modulepreload">` 傳解析後的 `ModuleType`）。
  - `resolve_request_with` / `resolve_dynamic_request_with` 新增 `allow_css: bool` 參數並回傳 `Result<(Url, dom::ModuleType), ModuleParseError>`，嚴格遵守 WPT `import-attributes/invalid-import-errors-order.html` 的錯誤順序：
    1. 檢查是否存在 `key != "type"` 的屬性：靜態匯入回 `ModuleParseError::Syntax`，動態 `import()` 回 `ModuleParseError::Type`。
    2. 呼叫 `resolve(base_url, specifier)`（`Window` 經 Import Map、Worker 僅 URL-like），失敗回 `ModuleParseError::Type`。
    3. 依 `"type"` 屬性值決定 `ModuleType`：未提供 → `JavaScript`；`"json"` → `Json`；`"css"` → 若 `allow_css` 為 `true` 則 `Css`，否則（Worker）直接回 `ModuleParseError::Type("CSS modules are not supported in workers")`（不送任何網路請求）；其他任意值（含 `""`、`"javascript"`、`"js"`、`"text"`）回 `ModuleParseError::Type`。
  - `Modulator::fetch_descendants` 與 `fetch_single` 在遇到 JSON／CSS module 時將正確的 `ModuleType` 傳給 `ModuleHost::fetch`。
- **`crates/dom_api/src/subresource.rs`**：
  - `module_loaded(result, integrity, module_type: dom::ModuleType)` 依 `module_type` 檢查 MIME essence：
    - `JavaScript`：`site::mime::is_javascript_mime_type(response.mime_type)`
    - `Json`：`site::mime::is_json_mime_type(response.mime_type)`
    - `Css`：`response.mime_type.eq_ignore_ascii_case("text/css")`（嚴格比對，無 quirks fallback）
  - 解碼對三種 module 一律維持 `encoding_rs::UTF_8.decode_with_bom_removal(response.body)`（對齊 HTML §8.1.6.5 UTF-8 decode：僅剝除 UTF-8 BOM、忽略 HTTP `charset` 與文件編碼，UTF-16 BOM 位元組轉為 U+FFFD）。

### 3. JSON 解析與 CSS `CSSStyleSheet` 建構（`dom_api` / `dom_js`）

- **JSON Module（`crates/dom_js/src/modules.rs`）**：
  - `Host::compile` 收到 `ModuleType::Json` 時，於 `self.context` 的 `ContextScope` + `TryCatch` 內以 `v8::String::new(tc, source)` 與 `v8::json::parse(tc, code)` 解析。
  - 解析成功：呼叫 `self.records.compile_synthetic(tc, url.as_str(), base_url.as_str(), value)`。
  - 解析失敗：取出 `tc.exception()`（`SyntaxError`；若字串過大無例外則建 `RangeError`），以 `v8::Private` 符號（`machopo:module:error_url`）附掛來源 URL（供 `listeners::Thrown::of` 在 V8 匿名內部 script 無 `resource_name` 時填入 `ErrorEvent.filename`，同時 `Thrown::of` 僅對具備字串 `resource_name` 的跨源 classic script 靜音為 `Script error.`），再呼叫 `self.records.compile_error(tc, base_url.as_str(), error)`。
- **CSS Module（`crates/dom_api/src/css_style_sheet.rs` 與 `crates/dom_js/src/modules.rs`）**：
  - `dom_api::css_style_sheet` 新增 `create_css_module_sheet<'gc>(cx: &dom::Cx<'_, 'gc>, document: NodeRef<'gc>, source: &str, base_url: &Url) -> Gc<'gc, dom::CssStyleSheet>`：
    - 建立 `css::UrlContext`（以轉址後的 `base_url` 為 base，保留文件的 `for_document` URL，確保 `url('./image.png')` 依回應 URL 解析）。
    - 以 `StyleSheetContents::parse(source, Some(context))` 解析（既有解析器已跳過 `@import` 並對語法錯誤進行 CSS Syntax 恢復，且 `cssparser` 已依規範將 `\0` 轉為 U+FFFD）。
    - 呼叫 `cx.create_style_sheet(document, Arc::new(contents), "", false)` 建立 `SheetSource::Constructed`、`origin_clean: true`、`href: None`、`media: ""`、`disabled: false` 之 `CssStyleSheet`。
  - `Host::compile` 收到 `ModuleType::Css` 時（`Realm::Document(document)`），建立該 `CssStyleSheet` 並透過 `dom_js` 既有 wrapper 工廠包成該 realm 的 JS `CSSStyleSheet` 物件，再傳給 `self.records.compile_synthetic`。

### 4. 網路標頭、CSP、Mixed Content 與 Worker（`protocol` / `net` / `dom` / `dom_api` / `renderer`）

採用選項 3A（在 `protocol::network::RequestDestination` 新增 `Json`，不觸動任何既有 IPC 訊息欄位或 Browser／Shell 邏輯）：

- **`crates/protocol/src/network.rs` 與 `devtools_network.rs`**：
  - `RequestDestination` 新增 `Json` variant：
    - `allows_cross_origin_referrer()` 涵蓋 `Self::Json`（跨源 ES module 匯入 JSON module 須能攜帶跨源 `Referer`）。
    - `as_report_str()` 回傳 `"json"`。
  - `devtools_network::resource_type(RequestDestination::Json)` 回傳 `"Fetch"`（對齊 Chromium DevTools Network 面板分類；`RequestDestination::Style` 維持 `"Stylesheet"`）。
- **`crates/net/src/url_loader.rs` 與 `sec_fetch.rs`**：
  - `accept_for(RequestDestination::Json) => "application/json,*/*;q=0.5"`（CSS 沿用既有 `RequestDestination::Style => "text/css,*/*;q=0.1"`）。
  - `dest_value(RequestDestination::Json) => "json"`（CSS 沿用既有 `RequestDestination::Style => "style"`）。
- **CSP 與 Mixed Content（`dom` / `dom_api` / `dom_js` / `renderer`）**：
  - `dom_api::script::send_script_fetches_for` 與 `dom::csp::Dom::sent_request`（轉址重檢）依 `ModuleType` 決定檢查目標：
    - `JavaScript`（含 classic script）：CSP `RequestDestination::Script`（`script-src-elem`）、Mixed Content `ResourceKind::Script`。
    - `Json`：CSP `RequestDestination::Empty`（`connect-src`）、Mixed Content `ResourceKind::Fetch`。
    - `Css`：CSP `RequestDestination::Style`（`style-src-elem`，支援元素／後代 `nonce`）、Mixed Content `ResourceKind::Style`。
  - `renderer/src/render_thread/documents.rs` `start_script_fetch` 依 `ScriptFetch` 的 `ModuleType` 選用 `protocol::network::RequestDestination::{Script, Json, Style}`。
  - `dom_js/src/modules.rs` 與 `renderer/src/worker_thread.rs`（Worker JSON module）：
    - `WorkerGlobalHost::start_module_fetch` 與 `ModuleFetch` 攜帶 `dom::ModuleType`。
    - 網路 `RequestDestination`：`ModuleType::Json` 固定為 `RequestDestination::Json`（不論靜態 `outside` 或動態 `import()`，依 HTML §8.1.6.5 "module type to destination"）；`ModuleType::JavaScript` 維持 `outside` 用 `Worker`/`SharedWorker`、動態用 `Script`。
    - CSP：動態 `import(..., { with: { type: "json" } })` 於 `dom_js` 檢查 worker 自身的 `connect-src`（`site::csp::RequestDestination::Empty`）與 `ResourceKind::Fetch`；靜態 `import ... with { type: "json" }`（`outside == true`）由 `OutsideCsp` 檢查建立者的 `connect-src` 與 Mixed Content（含轉址重檢）；回應到達時於 `worker_thread.rs` 先結束 `module_fetches.borrow_mut().remove(&request_id)` 借用再呼叫 `engine.module_fetched`（避免微任務立即觸發下一筆動態 `import()` 時二次借用 `RefCell`），並以 `crate::loader::module_loaded(&result, fetch.module_type)` 驗證 MIME。

### 5. `<link rel="modulepreload">` 擴充（`dom` / `dom_js`）

採用選項 4A（同時支援 `as="json"`、`as="style"` 與 `media` 屬性篩選）：

- `crates/dom_js/src/modules.rs` `preload()`：
  - 先評估 `media` 屬性（若存在且非空）：透過 `dom_api::ApiCx::with_layouts` 呼叫 `dom_api::matches_media`，重用 `environment_for` 與 `css::media::MediaQueryList` 判斷；不匹配時直接返回（不送請求，不派發 `load` 或 `error`，符合 HTML §4.6.6.11）。
  - 依 `as` 屬性（ASCII 不分大小寫）決定 `ModuleType`：
    - 缺省、空字串、無效 destination 或 script-like destination（`script`、`worker`、`sharedworker`、`serviceworker`、`audioworklet`、`paintworklet`）→ `ModuleType::JavaScript`。
    - `"json"` → `ModuleType::Json`。
    - `"style"` → `ModuleType::Css`。
    - 其餘合法但非支援模組之 destination（含 `"text"`、`"image"`、`"font"`、`"fetch"` 等）→ 派發 `error` 事件、不送請求。
  - 將解析後的 `ModuleType` 傳入 `Modulator::fetch_tree_with_referrer(..., GraphFor::Preload(link), ...)`，共用同一 `(Url, ModuleType)` 鍵（含既有的 `crossorigin`、`referrerpolicy`、`nonce` 與 `Option<integrity>` Import Map 回退）；若語法錯誤，`Modulator::run` 既有邏輯仍會保留已抓取的 module entry 並派發 `load`，後續 `import` 直接拋出該 `SyntaxError` 不重抓。
- `crates/dom/src/script.rs` `link_attribute_changed` 同步將 `names::local::MEDIA` 列入相關屬性。

### 測試

- **單元與整合測試**：
  - `crates/bindings`：`compile_synthetic`（靜態／動態、原始值／物件／重複求值）與 `modules_go_with_their_realm` GC 回收驗證。
  - `crates/site`：`is_json_mime_type` 完整覆蓋合法／非法 MIME 與邊角字元。
  - `crates/protocol` 與 `crates/net`：`RequestDestination::Json` 的 `Accept`、`Sec-Fetch-Dest`、`allows_cross_origin_referrer`、`as_report_str` 與 DevTools `resource_type`。
  - `crates/dom_api`：`Modulator` `(Url, ModuleType)` 雙鍵隔離、Worker 禁 CSS 不發請求、`subresource::module_loaded` 三種 MIME 與 UTF-8／BOM 解碼。
  - `crates/dom_js`：端到端整合測試（JSON 各根型別與 `SyntaxError`、CSS `CSSStyleSheet` 建構／`adoptedStyleSheets`／相對 `url()`／轉址後 `baseURL`／忽略 `@import`／容錯恢復、CSP `connect-src` 與 `style-src-elem`、Import Map 解析與 `integrity`、`modulepreload` `as="json"|"style"` 與 `media`、Worker 匯入 JSON 與拒絕 CSS）。
- **Mutation test**：第 1、2 階段各寫臨時 mutation spec 驗證關鍵分支（MIME 檢查、`(Url, ModuleType)` 雙鍵、Worker 禁 CSS、JSON/CSS `Accept`/`Sec-Fetch-Dest`/CSP 路由、`modulepreload` `as`/`media`），收尾前刪除 spec 並將結果記入 `progress.md`。
- **WPT**：納管 `html/semantics/scripting-1/the-script-element/json-module/`、`css-module/`（以及 `fetch/metadata/generated/script-json-module-import-static*.html`），收斂 `import-attributes/`、`content-security-policy/connect-src/connect-src-json-import-*.sub.html`、`content-security-policy/style-src/import-style-*.sub.html`、`preload/modulepreload-as.html` 與 `preload/modulepreload.html`。
- **Demo 與情境測試**：於 `resources/demo.html` 增設互動區塊並補上 `tests/scenarios/` 情境測試。
- **人工審查**：`crates/bindings/src/module_record.rs` 新增的 `v8::callback_scope!` 與 `crates/bindings/soundness.md` 更新，並執行 `python3 scripts/sanity.py unsafe`。

### 分階段

1. **第 1 階段：Synthetic Module 底座與 JSON Module Scripts**
   - 實作 `bindings::ModuleRecords::{compile_synthetic, compile_error}` 與 `evaluate_synthetic_module`（含 `soundness.md` 更新與 GC 測試）。
   - 實作 `site::mime::is_json_mime_type`、`protocol::network::RequestDestination::Json`、`net` `Accept`／`Sec-Fetch-Dest`。
   - 導入 `dom::ModuleType`、`Modulator` `(Url, ModuleType)` 複合鍵、靜態／動態 `with { type: "json" }` 完整端到端管線（含 `Window`／`Worker`、CSP `connect-src`、Mixed Content、SRI／Import Map `integrity`）。
   - 補齊單元測試、整合測試與第 1 階段 mutation test。
2. **第 2 階段：CSS Module Scripts 與 `<link rel="modulepreload">` 擴充**
   - 實作 `dom_api::css_style_sheet::create_css_module_sheet` 與 `dom_js` `with { type: "css" }`（含 `baseURL`、相對 `url()`、轉址、`adoptedStyleSheets`、忽略 `@import`、CSS 容錯、Worker 請求前拒絕、CSP `style-src-elem`、SRI／Import Map `integrity`）。
   - 擴充 `<link rel="modulepreload">` 支援 `as="json"`、`as="style"` 與 `media` 屬性篩選。
   - 補齊單元測試、整合測試與第 2 階段 mutation test。
3. **第 3 階段：WPT 納管與收斂、Demo、情境測試與文件收尾**
   - 納管 `json-module/`、`css-module/`（及 `fetch/metadata` JSON 靜態匯入測試），收斂既有 CSP／`modulepreload`／`import-attributes` `.ini`。
   - 更新 `resources/demo.html` 與新增 `tests/scenarios/` 情境測試。
   - 更新 `docs/limitations.md`、`tests/wpt/README.md` 與相關 crate `README.md`，刪除暫存 mutation spec，執行完整 workspace 測試、clippy、fmt 與 `scripts/sanity.py`。

## 缺點

- `crates/bindings/src/module_record.rs` 增加一處 `v8::callback_scope!`（`unsafe`）以實作 V8 `SyntheticModuleEvaluationSteps` 回呼，須維護 `crates/bindings/soundness.md` 論證；不過其安全前提與同檔既有的 `resolve_module`、`initialize_import_meta` 完全一致。
- 選項 1A 為每個 JSON／CSS module 多配置一個 1 元素 `v8::Array` box（約 32 B），以換取 `Linkage`（context slot）維持零 `v8::Global` 的純淨不變式。
- `ModuleHost`、`ScriptFetch`、`SentScript` 與 `WorkerGlobalHost::start_module_fetch` 簽章增加 `ModuleType` 參數，測試 mock 須同步微調（集中在 `dom_js/tests/it/` 與 `renderer/src/worker_thread.rs`）。
- 尚不支援 `with { type: "text" }` 與 `Link` HTTP 標頭的 `modulepreload`；`preload/modulepreload.html` 內涉及 Resource Timing（`performance.getEntriesByName`）與 `text` module 的子測試仍會留於 `.ini`。

## 理由和其他做法

完整逐項比較見 `details.md`：

- **Synthetic Module export 儲存（1A vs 1B）**：1A 以 `Strong` 持 `v8::Global<v8::Array>`、`Linkage` 持 `v8::Weak<v8::Array>`，不破壞「context slot 不放 `v8::Global`」的既有結構且相容 JSON 原始型別（Smi／`null`／boolean）；1B 改在 `Linkage` 放 `v8::Global` 並依賴 `ModuleRecords::drop` 清理，多增加一條 `soundness.md` 例外規則。
- **JSON 解析（2A vs 2B）**：2A 直接呼叫 V8 的 `v8::json::parse`，零中介配置、與 ECMA-262 `%JSON.parse%`（含 `-0`、surrogate、`__proto__` 與原生 `SyntaxError`）逐位元一致；2B 用 `serde_json` 轉中間值再開 V8 物件多一次配置且易出語意落差。
- **網路 `RequestDestination`（3A vs 3B）**：3A 在 `protocol::network::RequestDestination` 新增 `Json`，一次正確處理 `Accept`、`Sec-Fetch-Dest`、`allows_cross_origin_referrer`、COEP 報告與 DevTools 分類，且與 GPU process 零衝突；3B 在 renderer 偽造 `Accept` 標頭會違反 `ResourceRequest` 驗證規則並送出錯誤的 `Sec-Fetch-Dest: script`。
- **`modulepreload` `media` 屬性（4A vs 4B）**：4A 僅需複用既有 `MediaQueryList` 約 15 行程式碼即可收斂 `preload/modulepreload.html` 的所有 JS／JSON／CSS `media` 子測試，成本極低。

## 先例

- **Chromium / Blink**：
  - `ValueWrapperSyntheticModuleScript`（`third_party/blink/renderer/core/script/value_wrapper_synthetic_module_script.cc`）以 `v8::Module::CreateSyntheticModule` 封裝單一 `default` 匯出值；`EvaluationSteps` 呼叫 `SetSyntheticModuleExport` 並回傳已 resolve 的 `v8::Promise`。
  - JSON 解析直接呼叫 `v8::JSON::Parse`；CSS 建立 constructed `CSSStyleSheet`（`CSSStyleSheetInit`、`base_url` 為回應 URL、`allow_import_rules = false`）。
  - `ModuleMap` 以 `std::pair<KURL, ModuleType>` 為鍵；`ModulatorImplBase::ModuleTypeFromRequest` 於 Worker 中拒絕 CSS module 並阻止發起 fetch。
  - `network::mojom::RequestDestination::kJson` 送出 `Accept: application/json,*/*;q=0.5` 與 `Sec-Fetch-Dest: json`，CSP 對應 `connect-src`；CSS module 使用 `kStyle`，送出 `Accept: text/css,*/*;q=0.1` 與 `Sec-Fetch-Dest: style`，CSP 對應 `style-src-elem`。
  - **本 RFC 刻意簡化之處**：不實作 Blink 的 streaming module compilation 與 V8 code cache，亦暫不納入實驗性／較新的 Text Modules。

## 已決定的事項

2026-12-20 確認（全數採建議選項，對齊 Chromium／Blink）：

1. **V8 Synthetic Module export 儲存（1A）**：於 `bindings::ModuleRecords` 新增 `compile_synthetic` 與 `compile_error`；以 1 元素 `v8::Array` box 封裝 `default` export（涵蓋 `null`、`true`、`false`、Smi、字串、物件與 `CSSStyleSheet`），強參照 `v8::Global<v8::Array>` 留在 `ModuleRecords::modules`（`Strong`），context slot 的 `Linkage` 僅持弱參照 `v8::Weak<v8::Array>`，維持 `Linkage` 零 `v8::Global` 不變式；`evaluate_synthetic_module` 以 `v8::callback_scope!` 呼叫 `set_synthetic_module_export` 並回傳已 resolve 的 `v8::Promise`，同步更新 `crates/bindings/soundness.md`。不選 1B（於 context slot 放 `v8::Global` 靠 `Drop` 清除）。
2. **Module Map 鍵值、JSON 解析與 CSS 建表（2A）**：於 `dom` 定義 `ModuleType { JavaScript, Json, Css }`，`Modulator` 依 HTML §8.1.6.5 全面以 `(Url, ModuleType)` 索引並貫穿 `ScriptFetch`／`SentScript`／`WorkerGlobalHost`／`subresource::module_loaded`；MIME 檢查統一由 `site::mime::is_json_mime_type`（MIME Sniffing §4.3）與嚴格 `text/css` 負責，解碼一律走 `UTF_8.decode_with_bom_removal`；JSON 於 `dom_js` 直接呼叫 `v8::json::parse`（不選 2B 的 `serde_json` 中介轉換）；CSS 建立 constructed `CssStyleSheet`（轉址後回應 URL 為 `baseURL`、`origin_clean: true`、忽略 `@import`、標準語法恢復）；Worker 於請求解析階段直接以 `TypeError` 拒絕 CSS module 且不送請求。
3. **網路 `RequestDestination::Json` 與 CSP／Mixed Content（3A）**：於 `protocol::network::RequestDestination` 新增 `Json`（不選 3B 沿用 `Script` 硬填 `Accept`），`net` 自動附帶 `Accept: application/json,*/*;q=0.5` 與 `Sec-Fetch-Dest: json`，`allows_cross_origin_referrer()` 涵蓋 `Json`，DevTools `resource_type` 為 `"Fetch"`；CSS 沿用 `RequestDestination::Style`；CSP 對應 JSON→`connect-src`（含 Worker 靜態／動態與轉址）、CSS→`style-src-elem`（支援繼承 `nonce`），Mixed Content 對應 `ResourceKind::Fetch`／`Style`。
4. **`<link rel="modulepreload">` 擴充範圍（4A）**：同時支援 `as="json"`、`as="style"`（`as="text"` 仍回 `error`）與 `media` 屬性比對（不選 4B 略過 `media`），複用既有 `css::media::MediaQueryList`，不匹配時靜默略過不發請求與事件。
5. **三階段實作順序**：第 1 階段 Synthetic Module 底座＋JSON Module Scripts（`Window`／`Worker`）；第 2 階段 CSS Module Scripts＋`<link rel="modulepreload">` `as`/`media`；第 3 階段 WPT 納管／收斂、Demo、情境測試與文件收尾。

## 待決定

無

## 之後的可能

- Text Module Scripts（`with { type: "text" }` 與 `<link rel="modulepreload" as="text">`）：有了 `dom::ModuleType` 與 `compile_synthetic` 底座後只需補一種 variant 與 `text/*` MIME 規則即可落地。
- HTTP `Link: <...>; rel=modulepreload` 回應標頭與 Resource Timing（`PerformanceResourceTiming`）。
- WebAssembly ESM Integration（`import ... from "./mod.wasm"`）與 `import defer`。
