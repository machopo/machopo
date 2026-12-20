# RFC 0251：Import Maps（`<script type="importmap">`、Multiple Import Maps、`integrity` 與 `import.meta.resolve()`）

- 開始日期：2026-12-20
- 完成日期：2026-12-20
- 狀態：✅ 已完成：2026-12-20（三個階段全數完成於 Linux x86_64；已決定的事項第 1 到 5 條，其中第 4 條依 WPT 校正為僅套用於 module 相關抓取與省略屬性回退）
- 細節：[`details.md`](details.md)
- 進度：[`progress.md`](progress.md)

## 摘要

實作 WHATWG HTML §8.1.6.5 Import Maps：支援 `<script type="importmap">`（含 `imports`、`scopes` 與 `integrity` 頂層欄位）、現行標準的 Multiple Import Maps 合併規則（`resolved module set` 與增量合併）、`HTMLScriptElement.supports("importmap")`，以及將靜態 `import`、動態 `import()`、`import.meta.resolve()`、`<link rel="modulepreload">` 與外部 module `<script>` 的 SRI 查詢全面接上 Import Map。同時修正既有 `import.meta.resolve` 缺少函式 `.name` 與誤為 constructor 的缺口。

已決定的架構（已決定的事項第 1 到 5 條：`1A`、`2A`、`3A`、`4A`［依 WPT 校正］、`5A`）：全數程式碼變更落在 renderer 的 `dom`、`dom_api`、`dom_js`、`bindings` 內，**不碰 `viz`、`viz_platform`、`ipc`、`protocol`、`browser`、`net`、`shell`（零跨行程 IPC、零新外部 crate、零新增 `unsafe`、零新增 `GcObject` 型別、`dom_wasm` WIT 零擴張）**，與 [RFC 0250（GPU process）](../0250-gpu-process/README.md) 完全零衝突並行。由 `dom::Window` 以惰性 `LocalExternal<RefCell<Option<Box<dom::ImportMap>>>>` 持有狀態（無 import map 頁面零配置），JSON 解析與演算法置於引擎無關的 `dom_api::import_map`（複用 workspace 既有的 `serde_json` 搭輕量有序 `Deserialize` Visitor），分三階段完成。

## 動機

### 現況與問題

完整接點盤點見 `details.md` 的「machopo 現況盤點」：

- **bare specifier 一律失敗**：`crates/dom_api/src/module.rs` 的 `resolve_module_specifier` 僅支援 `/`、`./`、`../` 相對路徑與完整 URL，寫 `import "lodash"` 或 `import "@app/util"` 一律丟 `TypeError`；`<script type="importmap">` 在 `crates/dom_api/src/script.rs` 被當作不認得的類型直接略過，`HTMLScriptElement.supports("importmap")` 回傳 `false`。
- **現代無打包（no-build）ESM 網頁與測試受阻**：現今 CDN ESM（esm.sh、unpkg、jspm）、現代元件庫範例與 Web 標準測試大量使用 `<script type="importmap">` 映射套件名稱、依路徑覆寫 `scopes`，並以 `integrity` 欄位為整個 module graph 的後代模組指定 SRI 雜湊（[RFC 0248](../0248-subresource-integrity/README.md) 完成 SRI 時因尚無 import map 而明確留作後續）。
- **`import.meta.resolve()` 未查 Import Map 且屬性不合規範**：`crates/bindings/src/module_record.rs` 已提供 `import.meta.resolve`，但其 `ResolveSpecifier` 是無狀態函式指標，查不到 realm 的 import map，且未設函式 `.name` 與 non-constructor 行為，導致既有的 `import-meta-resolve-importmap.html` 與 `import-meta-resolve.any.{worker,sharedworker}-module.html` 帶有失敗預期。

### 目標

1. 完整實作 WHATWG HTML §8.1.6.5 Import Map 解析、正規化（URL 解析、UTF-16 code unit 降序排序、trailing slash 檢查）、`imports`／`scopes` 解析與 `resolved module set` 追蹤。
2. 支援現行標準的 **Multiple Import Maps**（`merge existing and new import maps`）：同一份文件（含 parser 插入、動態 DOM 插入與 `document.write()`）可註冊多份 `<script type="importmap">`，先註冊的規則優先、與已解析模組衝突的新規則略過並輸出 console warning。
3. 落實 `<script type="importmap">` 的 prepare／execute 生命週期：僅限 inline（設 `src` 時派發 `error` 事件、不抓取）、受 CSP inline `script-src-elem` 約束（nonce／hash／`'unsafe-inline'`）、不受 render-blocking stylesheet 阻擋、JSON 語法錯誤回報 `SyntaxError`、頂層結構錯誤回報 `TypeError`（走 `report an exception` 到 `window`）、次要條目錯誤忽略並印出 `ConsoleLevel::Warning`。
4. 實作 `HTMLScriptElement.supports("importmap") === true`（大小寫敏感）。
5. 全面接通 `integrity` 欄位（`resolve a module integrity metadata`）：module 靜態 `import` 後代、省略 `integrity` 屬性之外部 module `<script>`、動態 `import()` 與 `<link rel="modulepreload">`，並自動連動既有的 SRI 驗證與 CSP 外部 script SRI hash 放行（依 HTML §4.12.1.1／§8.1.6.4，classic `<script src>` 與顯式空屬性 `integrity=""` 不回退至 import map `integrity`）。
6. 讓 `import.meta.resolve(specifier)` 查詢該 `Window` 的 Import Map 並更新 `resolved module set`，同時修正 `import.meta.resolve` 的 `.name`（`"resolve"`）與 non-constructor 行為（Worker realm 無 Import Map，仍照 URL-like 解析並受惠於屬性修正）。
7. 納管 WPT `import-maps/` 測試並收斂既有的 `import-meta-resolve*.ini`。

### 不在範圍內

- **JSON／CSS Module Scripts**（`import data from "./a.json" with { type: "json" }`、`with { type: "css" }`）：屬於 module type 擴充，與 Import Maps 正交，留於「之後的可能」。
- **Speculation Rules**（`<script type="speculationrules">`）：`HTMLScriptElement.supports("speculationrules")` 維持 `false`。
- **Worker 中的 Import Maps**：HTML 規範明確規定 Import Maps 僅存在於 `Window`（Worker 中沒有 `<script>` 與 import map；Worker 內的 `import.meta.resolve()` 仍只做 URL-like 解析）。
- **wasm 文件（`dom_wasm`）**：照 [RFC 0015](../0015-es-modules/README.md) 先例，Import Maps 是 JS ES module 機制，wasm 文件不執行 `type="importmap"`，`machopo:dom` WIT 不擴張。

### 要解決的 `docs/limitations.md` 限制

完成時同步更新 `docs/limitations.md`：

- 「隔離」的 Subresource Integrity 條目：移除「尚未實作… import map `integrity`」之敘述，並補充支援 Import Map `integrity` 回退查詢。
- 「Script」的 module script 條目：移除「沒有 import map，bare specifier（`import "lodash"`）是 `TypeError`」以及過時的「`import.meta.resolve` 沒有」。

## 設計概要

做完之後，從網頁作者的角度：

```html
<script type="importmap">
{
  "imports": {
    "lodash": "/vendor/lodash-es/lodash.js",
    "pkg/": "/vendor/pkg/",
    "blocked": null
  },
  "scopes": {
    "/legacy/": {
      "lodash": "/vendor/lodash-v3/lodash.js"
    }
  },
  "integrity": {
    "/vendor/lodash-es/lodash.js": "sha384-..."
  }
}
</script>
<script type="module">
  import _ from "lodash";
  import { util } from "pkg/util.js";
  console.log(import.meta.resolve("lodash"));
</script>
```

- 靜態 `import`、動態 `import("lodash")` 與 `import.meta.resolve("lodash")` 都會依 `scopes`（最長符合前綴優先）→ `imports` 順序解析 bare specifier 與可重映射的 URL-like specifier；映射為 `null` 的項目會顯式阻擋解析並丟出 `TypeError`。
- 頁面可在不同位置或由 script 動態插入多份 `<script type="importmap">`；先註冊的規則優先，已解析過的模組路徑不會被後來的 import map 改寫（衝突條目於 console 顯示警告）。
- `integrity` 欄位的雜湊會自動套用於 module graph 後代、省略 `integrity` 屬性的外部 module `<script>`、動態 `import()` 與 `<link rel="modulepreload">`，同時能配合 CSP `script-src` hash 放行（classic `<script src>` 與顯式空屬性 `integrity=""` 則依規範不回退）。
- `<script type="importmap" src="...">` 不抓取外部檔案並於元素上觸發 `error` 事件；inline 內容不合法 JSON 或頂層非物件時在 `window` 上觸發 `ErrorEvent`（`SyntaxError` 或 `TypeError`）；CSP 未放行 inline script 時遭阻擋並回報違規。
- `HTMLScriptElement.supports("importmap")` 回傳 `true`。

從之後維護這塊程式的人的角度：

- 每個 `Window` 惰性持有一份 `dom::ImportMap`（含 `resolved_module_set`）；初始 `about:blank` 沿用 `Window` 時自動保留。
- 解析、合併、specifier 解析與 `integrity` 查表集中於引擎無關的 `dom_api::import_map`；`Modulator`、`import()`、`import.meta.resolve()`、`preload` 與 `prepare_script` 全數走同一組函式。

## 詳細設計

完整規範演算法逐條對照、設計選項比較與 Chromium／Firefox／WebKit 先例見 `details.md`。下列設計落實已決定的事項第 1 到 5 條（`1A`、`2A`、`3A`、`4A`、`5A`）。

### 1. 資料結構與所有權（`crates/dom` 與 `crates/dom_api`）

- **`dom::ImportMap`**（置於 `crates/dom/src/import_map.rs`，純資料結構、無 `serde_json` 依賴、無 `GcObject`）：
  - `imports: Vec<(Box<str>, Option<Url>)>`：已正規化並依 **UTF-16 code unit 降序**排序（使最長前綴匹配線性掃描首次命中即最佳匹配，與 Blink `ImportMap` 相同）。
  - `scopes: Vec<(Box<str>, Vec<(Box<str>, Option<Url>)>)>`：外層依 scope prefix 的 UTF-16 code unit 降序排序，內層各自依 specifier key 的 UTF-16 code unit 降序排序。
  - `integrity: HashMap<Box<str>, Box<str>>`：key 為正規化後的 serialized URL，value 為原始 integrity metadata 字串。
  - `resolved_module_set: HashSet<ResolvedSpecifier>`：記錄每個已解析的 `(serialized_base_url: Option<Box<str>>, specifier: Box<str>)`（照 HTML §8.1.6.5 specifier resolution record）。
  - 掛載於 `dom::Window`：`pub(crate) import_map: LocalExternal<RefCell<Option<Box<crate::ImportMap>>>>`（比照 `navigation_timing`／`storage_events`，不增大 `GcObject` 追蹤表；未用 import map 的頁面為 `None`、零額外配置）。
  - 因為初始 `about:blank` 被同源新文件沿用 window 時直接沿用同一個 `Window` 物件，其 `import_map` 與 `resolved_module_set` 自然保留，符合 HTML 規範定義。
- **`dom_api::import_map`**（置於 `crates/dom_api/src/import_map.rs`，`dom_api` 加入 workspace 既有的 `serde_json`）：
  - **有序 JSON 解析**（`OrderedJsonValue`）：透過輕量自訂 `serde::de::Visitor` 解析 RFC 8259 JSON，保留物件插入順序、重複鍵後蓋前，並在迭代物件鍵時採 ECMAScript `OwnPropertyKeys` 順序（array index 升序在前，其餘依插入序），確保同一物件中正規化後撞成同一 URL 的不同 key（如 `"./a.js"` 與 `"/a.js"`）由後出現者覆寫前者。
  - **UTF-16 code unit 比較**：`cmp_utf16_code_units(a, b)` 在兩者皆 ASCII 時走 `a.cmp(b)` 快路，否則以 `a.encode_utf16().cmp(b.encode_utf16())` 比較，避免 `U+E000..U+FFFF` 與 supplementary plane（`U+10000..`）在 UTF-8 與 UTF-16 排序倒置。
  - **解析與驗證（`parse_import_map_string(input, base_url)`）**：
    - 回傳 `ImportMapParseResult { import_map: Option<ImportMap>, error: Option<ImportMapError>, warnings: Vec<String> }`：
      - JSON 語法錯誤 → `ImportMapError::Syntax(msg)`。
      - 頂層值非 JSON object，或 `imports`／`scopes`／`integrity` 存在但非 JSON object，或 `scopes` 內某 scope 值非 JSON object → `ImportMapError::Type(msg)`。
      - 未知頂層欄位、空 specifier key、address 非字串或無法解析成 URL、prefix specifier（`/` 結尾）對應的 address 不以 `/` 結尾、scope prefix 無法解析成 URL、integrity key 無法解析成 URL 或 value 非字串 → 忽略該條目並收集進 `warnings`（非 fatal，不中止整份 import map）。
  - **合併（`merge_existing_and_new_import_maps`）**：
    - 嚴格實作 HTML §8.1.6.5 合併演算法：
      1. 篩掉 `new_map.scopes` 中與 `resolved_module_set`（同 scope prefix 規則且匹配 specifier）衝突的條目並記錄 warning；對 `old_map.scopes` 既有 scope 只補入不存在的 key（既有 key 優先並記 warning），新 scope 維持 UTF-16 code unit 降序插入。
      2. 合併 `integrity`：既有 URL 優先，重複者略過並記 warning。
      3. 篩掉 `new_map.imports` 中與 `resolved_module_set` 任一紀錄衝突的條目並記 warning；對 `old_map.imports` 既有 key 略過並記 warning，其餘維持 UTF-16 code unit 降序插入。
  - **解析 specifier（`resolve_module_specifier_with_map`）**：
    - 實作 HTML「resolve a module specifier(referringScript, specifier)」：
      1. 先算 `as_url = resolve_url_like(base_url, specifier)` 與 `normalized_specifier = as_url.as_str() 或 specifier`。
      2. 依序查 `scopes`（`scope_prefix == base_str` 或 `scope_prefix.ends_with('/') && base_str.starts_with(scope_prefix)`）→ 查 `imports`：
         - 在每一張 specifier map 內依 UTF-16 code unit 降序掃描：
           - 精確匹配：`key == normalized_specifier` → 若值為 `None`（原為 `null`）直接回 `TypeError`（blocked by null entry），否則回傳該 URL。
           - 前綴匹配：`key.ends_with('/') && normalized_specifier.starts_with(key)` → 若值為 `None` 回 `TypeError`；否則以 `after_prefix = &normalized_specifier[key.len()..]` 呼叫 `resolution_url.join(after_prefix)`，並驗證結果 URL 字串仍以 `resolution_url.as_str()` 開頭（防 `../` 逃逸前綴，逃逸則回 `TypeError`）。
      3. 若 map 未命中但 `as_url` 為 `Some(url)`，回傳 `url`；否則回傳 `TypeError`（無法解析的 bare specifier）。
      4. **僅於有 `Window` 時**（Worker 無 import map）將 `(Some(base_url_str), normalized_specifier)` 寫入 `resolved_module_set`（按規範「add module to resolved module set」，無論是命中 map 或 fallback `as_url` 成功解析都記入，僅在回傳前或依規範條件記錄；詳見 `details.md` 的規範細則）。

### 2. `<script type="importmap">` 生命週期與錯誤回報

- **`crates/dom_api/src/script.rs`**：
  - `Prepared` 新增變體：`Prepared::ImportMap { source: String, base_url: Option<Url> }`（或直接在 `prepare_with` 回傳已解析的 `ImportMapParseResult`）。
  - `is_importmap_type(type_attr)`：去掉前後 ASCII 空白後 ASCII 不分大小寫等於 `"importmap"`。
  - `script_supports`：改為 `matches!(kind, "classic" | "module" | "importmap")`。
  - `prepare_with`：
    - 認出 `type="importmap"`（`nomodule` 與 `for`/`event` 只看 classic，不作用於 `importmap`）。
    - 若為 `importmap` 且 `src.is_some()`：排程 `error` element task（`cx.queue_element_task(script, names::event::ERROR)`），同時寫一筆 console error 說明外部 import map 不受支援，回傳 `Prepared::Nothing`。
    - inline `importmap` 照常通過 `cx.csp_allows_inline(script, InlineType::Script, &source, flags.parser_inserted)`（涵蓋 nonce、hash、`'unsafe-inline'`，與規範一致）。
    - 回傳 `Prepared::ImportMap { source, base_url }`（於 prepare 當下快照 `document_base_url`）。
- **立即同步執行（不進 `loader.blocking`、不等 stylesheet）**：
  - 在 `document_loader.rs::stopped_at_script`（含 `document.write()` 的 `Writing` 路徑）與 `script.rs::update_script`（DOM 動態插入或空 script 後補 `textContent`）：
    - 呼叫 `host.register_import_map(&document, source, base_url)`（或透過 `ScriptHost` / `ScriptEngine` 新方法）。
    - 解析產生的 `warnings` 透過 `cx.add_console_note(...)`（`ConsoleSource::JavaScript`／`ConsoleLevel::Warning`）輸出。
    - 若有 fatal `error`（`SyntaxError` 或 `TypeError`）：由 `dom_js` 在該 document 的 realm 建構對應的 V8 `SyntaxError`／`TypeError` 物件並呼叫 `listeners::report_value`（觸發 `window` 上的 `ErrorEvent` / `window.onerror`，不觸發 `<script>` 的 `error` 事件、不拋給 `appendChild` 呼叫端，也不動 `document.currentScript`）。
    - 若解析成功：呼叫 `merge_existing_and_new_import_maps` 寫入 `Window.import_map`，將合併衝突警告送至 console。

### 3. 與 `Modulator`、`import()`、`import.meta.resolve()` 及 SRI 接線

- **`Modulator`（`crates/dom_api/src/module.rs`）**：
  - `ModuleHost` 新增兩個輕量方法（具預設實作，讓既有 mock host／Worker 無痛相容）：
    - `resolve_specifier(&mut self, base_url: &Url, specifier: &str) -> Result<Url, String>`（預設走 URL-like `resolve_module_specifier`；`dom_js` 對 `Realm::Document` 委派給 `Window.import_map` 的 `resolve_module_specifier_with_map`，`Realm::Worker` 維持 URL-like）。
    - `resolve_integrity(&mut self, url: &Url) -> Option<String>`（預設 `None`；`dom_js` 對 `Realm::Document` 查詢 `Window.import_map.resolve_integrity(url)`）。
  - `Modulator::create` 呼叫 `host.resolve_specifier(base_url, &request.specifier)` 取代靜態 `resolve_module_specifier`。
  - `Modulator::fetch_single`：接收 `integrity: Option<&str>`；當傳入 `None`（外部 module `<script>`／`<link rel="modulepreload">` 省略 `integrity` 屬性，或靜態 `import` 後代／動態 `import()`）時呼叫 `host.resolve_integrity(&url)` 回退查詢；當傳入 `Some(val)`（含顯式空屬性 `Some("")`）時直接使用 `val` 而不回退。後續既有邏輯會把該有效 `integrity` 同時放進 `FetchMetadata`（供 CSP 外部 script SRI hash 放行）與 `ScriptRequest::integrity`（供 `subresource::module_loaded` 驗證 SRI）。
    - 如此一來，**外部 module 根模組、靜態 `import` 後代、動態 `import()` 與 `<link rel="modulepreload">` 一次全部打通 Import Map `integrity`**，同時嚴格對齊 HTML §4.12.1.1 與 §8.1.6.4（classic `<script src>` 不查詢 import map `integrity`）。
- **動態 `import()`（`crates/dom_js/src/modules.rs::import_dynamically`）**：
  - 對 `Realm::Document(document)` 改以 `Window.import_map` 執行 `resolve_dynamic_request_with_map`（更新 `resolved_module_set`）；`Realm::Worker` 維持 URL-like 解析。
- **`import.meta.resolve()`（`crates/bindings/src/module_record.rs` 與 `crates/dom_js/src/modules.rs`）**：
  - 將 `bindings::ResolveSpecifier` 改為 `fn(scope: &mut v8::PinScope<'_, '_>, base_url: &str, specifier: &str) -> Result<String, String>`。
  - 在 `initialize_import_meta` 改用 `v8::FunctionTemplate::builder(import_meta_resolve).data(url.into()).length(1).constructor_behavior(v8::ConstructorBehavior::Throw)`（在 V8 中 `ConstructorBehavior::Throw` 本身即同時移除 `.prototype` 並拒絕 `new`），取得 `Function` 後設定 `set_name("resolve")`（確保 `import.meta.resolve.name === "resolve"`、`length === 1`、`!("prototype" in import.meta.resolve)`、`new import.meta.resolve("x")` 拋 `TypeError`）。
  - 在 `import_meta_resolve` 先執行 `args.get(0).to_string(scope)`（保留使用者 `toString()` 副作用時序，例如在 `toString()` 中動態註冊新 import map），再呼叫 `resolve(scope, &base_url, &specifier)`；`dom_js` 的實作透過 `crate::state::scope(scope)` 查出 `realm_of_context`，對 `Realm::Document` 呼叫 `Window.import_map` 解析並記入 `resolved_module_set`，對 `Realm::Worker` 走 URL-like 解析。
  - **安全性（`crates/bindings/soundness.md`）**：不新增任何 `unsafe` 區塊；`import_meta_resolve` 是 V8 從 JS 呼叫的安全 `FunctionCallback`（與 `import_dynamically` 相同前提，不在 DOM operation 內），開 `StateScope` 僅讀寫 `Window.import_map` 且不重入 JS。

### 測試

- **單元測試（`crates/dom_api`、`crates/dom`、`crates/bindings`）**：
  - `dom_api::import_map`：JSON 語法錯（`SyntaxError`）、頂層／子欄位型別錯（`TypeError`）、非 fatal 警告（未知頂層欄位、空鍵、非法 URL、trailing slash 不合、不合法 scope、不合法 integrity）、UTF-16 code unit 排序（含 BMP `U+E000` vs supplementary plane `U+10000`）、同物件重複鍵與正規化碰撞鍵序（`"./a.js"` vs `"/a.js"`、array index 鍵序）、prefix `../` 逃逸阻擋、`null` 顯式封鎖、Multiple Import Maps 合併與 `resolved_module_set` 衝突過濾、`integrity` 查表與合併優先序。
  - `bindings`：`import.meta.resolve` 的 `.name`、`.length`、non-constructor（`new` 拋 `TypeError`）與帶 `scope` 回呼。
- **整合測試（`crates/dom_js`、`crates/shell`）**：
  - 靜態 `import`、動態 `import()`（含 classic script／event handler 內）、`import.meta.resolve()`（含 `ToString()` 副作用動態插 import map）、`<link rel="modulepreload">` 與 classic `<script>` 套用 `integrity`（含搭配 CSP `script-src` hash 放行）、`src` 屬性派發 `error` 事件、CSP inline 阻擋（無 nonce／hash 與帶 nonce／hash）、Multiple Import Maps、`document.write()`、動態 `appendChild`、初始 `about:blank` 沿用 window、detached document／`<template>` 忽略、`HTMLScriptElement.supports("importmap")`。
- **WPT**：
  - 納管 `import-maps/` 相關測試目錄。
  - 複驗並刪除既有 `.ini`：`html/semantics/scripting-1/the-script-element/module/import-meta/import-meta-resolve-importmap.html.ini` 與 `import-meta-resolve.any.js.ini`（worker／sharedworker 兩組全過，僅保留未實作 Service Worker 項目）。
- **情境與示範**：`about:demo`（`resources/demo.html`）加入 Import Map 示範區塊並新增 `tests/scenarios/` 情境測試。
- **Mutation test**：每階段以 `python3 scripts/test.py mutate` 檢驗核心解析、合併與接線分支。

### 分階段

已決定的事項第 5 條（`5A`，分 3 階段）：

1. **第 1 階段 — Import Map 資料模型與純演算法引擎**：`dom::ImportMap`（掛載於 `dom::Window` 惰性 `LocalExternal`）、`dom_api::import_map` 的有序 JSON 解析、正規化、UTF-16 code unit 排序、specifier 解析、`integrity` 查表、`resolved_module_set` 與 Multiple Import Maps 合併；完整單元測試與 mutation test。
2. **第 2 階段 — `<script type="importmap">` 管線、SRI／CSP 整合與 `import.meta.resolve()`**：`prepare_script`、`HTMLScriptElement.supports("importmap")`、立即執行與錯誤／警告回報（parser、`document.write()`、動態插入）、`Modulator`／`import()`／`modulepreload`／classic script `integrity` 接線、`bindings` 的 `import.meta.resolve` 函式屬性修正與 realm 查詢；整合測試與 mutation test。
3. **第 3 階段 — WPT 納管、示範與文件收尾**：納管 WPT `import-maps/`、收斂既有 `import-meta-resolve*.ini`、補齊 `about:demo` 與情境測試、更新 `docs/limitations.md` 與 crate README、全量驗證與 mutation test。

## 缺點

- **無 Import Map 頁面的檢查開銷**：每次解析 module specifier 或準備外部 script 時多一次讀取 `Window.import_map` 的 `Option` 檢查（`None` 時 O(1) 立即跳過，幾乎零成本）；一旦頁面註冊過 Import Map，每次解析 module specifier 皆會在 `resolved_module_set` 寫入一筆紀錄（與規範與三家瀏覽器一致，活到 `Window` 結束）。
- **新增 `dom_api → serde_json` 依賴邊**：`serde_json` 已在 workspace 與 `dom_js`/`bindings` 等 crate 中使用，不增加新的外部 crate，但 `dom_api` 編譯單元略增。
- **UTF-8 字串邊界**：沿用 machopo DOM UTF-8 假設，JSON 含孤立 UTF-16 surrogate escape（如 `"\uD800"`）時 `serde_json` 會拒絕為語法錯誤（除非補輕量預處理轉為 U+FFFD，待第 1 階段確認 WPT 是否涵蓋）。

## 理由和其他做法

完整選項比較表見 `details.md` 的「設計選項完整比較」。核心取捨摘要：

- **1. 規範版本（`1A` Multiple Import Maps vs `1B` 舊版單一 Import Map）**：選 `1A`（已決定的事項第 1 條）。現行 WHATWG 規範、三家主流瀏覽器與上游 WPT 皆已切換為 Multiple Import Maps，合併演算法精簡且避免先實作即過時。
- **2. 狀態歸屬（`2A` `dom::Window` 惰性持有 vs `2B` `dom_js` `Modulator` 持有）**：選 `2A`（已決定的事項第 2 條）。符合規範歸屬在 `Window`、自動支援 initial `about:blank` window 沿用，且讓引擎無關的 `dom_api::script::prepare_script` 可直接替 classic `<script>` 與 CSP `FetchMetadata` 查詢 `integrity`，不需額外跨層回呼。
- **3. JSON 解析器（`3A` `serde_json` ＋輕量有序 Visitor vs `3B` 預設 `Value`/`preserve_order` vs `3C` V8 `v8::json::parse`）**：選 `3A`（已決定的事項第 3 條）。`3B` 的 `BTreeMap` 會破壞正規化鍵碰撞覆寫方向、`preserve_order` 會拉新依賴且不符 array index 鍵序；`3C` 會把解析綁死在 V8。
- **4. `integrity` 覆蓋範圍（`4A` 全覆蓋含 classic script 與 CSP 放行 vs `4B` 僅 module）**：選 `4A`（已決定的事項第 4 條）。搭配 `2A` 僅多數行程式碼即可符合現行 HTML 規範。
- **5. `import.meta.resolve()` 與分階段（`5A` 同步修正函式屬性並分 3 階段 vs `5B` 併為 2 階段）**：選 `5A`（已決定的事項第 5 條）。順手清空既有 `import-meta-resolve*.ini`，且 3 階段拆法讓演算法與管線各自獨立完成突變測試。

## 先例

詳見 `details.md` 的「規範與瀏覽器對照」：

- **Chromium（Blink）**：`third_party/blink/renderer/core/script/import_map.cc`、`modulator_impl_base.cc`、`script_loader.cc`。`ImportMap` 以正規化並依 UTF-16 code unit 降序排序的映射表實作，透過 `ModulatorImplBase::MergeExistingAndNewImportMaps` 支援 Multiple Import Maps 與 `resolved_module_set`；`<script type="importmap">` 走 CSP `AllowInline`、外部 `src` 派發 `error`、inline 直接同步註冊不進 parser-blocking 佇列；`integrity` 查詢用於 module、modulepreload、dynamic import 與 classic script。
- **Firefox（Gecko）與 WebKit**：皆實作 Multiple Import Maps、`imports`／`scopes`／`integrity`、`import.meta.resolve()` 與 `HTMLScriptElement.supports("importmap")`，並在解析警告與衝突規則上輸出 console warning。

## 已決定的事項

以下於 **2026-12-20** 確認：

1. **`1A` — 實作現行 WHATWG HTML §8.1.6.5 Multiple Import Maps**：每個 `Window` 維護 `ImportMap`（含 `imports`、`scopes`、`integrity`）與 `resolved_module_set`，多份 `<script type="importmap">` 依 `merge existing and new import maps` 增量合併（先註冊規則優先，與已解析模組衝突的新規則略過並輸出 console warning）。不選 `1B`（舊版單一 Import Map）：現行三家瀏覽器與上游 WPT `import-maps/` 皆已切換為 Multiple Import Maps，合併演算法僅約 80 行純 Rust。
2. **`2A` — `dom::Window` 惰性持有純資料 `dom::ImportMap`，解析與演算法置於引擎無關的 `dom_api::import_map`**：`dom` 新增純資料型別 `dom::ImportMap`（零 `serde_json` 依賴、零新 `GcObject` 型別），由 `dom::Window` 以 `LocalExternal<RefCell<Option<Box<dom::ImportMap>>>>` 惰性持有（無 import map 頁面為 `None`、零配置，且 initial `about:blank` 沿用 window 時自動保留）。不選 `2B`（放在 `dom_js` `Modulator`）：`dom_api::script::prepare_script` 拿不到 `dom_js::RealmModules`，放 `Window` 讓 classic `<script>`、module `<script>`、CSP `FetchMetadata`、`Modulator` 與 `import.meta.resolve()` 共享單一來源且零跨層回呼。
3. **`3A` — `dom_api` 使用 workspace 既有 `serde_json` 搭配輕量有序 `Deserialize` Visitor（`OrderedJsonValue`）**：保留重複鍵後蓋前語意並按 ECMAScript `OwnPropertyKeys` 順序（array index 升序在前、其餘依插入序）迭代，零新外部 crate 且維持 100% 引擎無關。不選 `3B`（預設 `BTreeMap` 會破壞正規化鍵碰撞順序、`preserve_order` 仍不處理 array index 序且多拉依賴）；不選 `3C`（V8 `v8::json::parse` 將解析綁死於 V8）。
4. **`4A`（2026-12-20 依 WPT `import-maps/nonimport-integrity.html` 校正）— `integrity` 欄位覆蓋所有 module 相關抓取（外部 module `<script>`、靜態 `import` 後代、動態 `import()` 與 `<link rel="modulepreload">`），並連動 CSP 外部 script SRI hash 放行**：`Modulator::fetch_single` 以 `Option<&str>` 嚴格區分省略屬性（`None` → 回退 `resolve_integrity`）與顯式空屬性 `integrity=""`（`Some("")` → 抑制回退）；實測 WPT 確認 WHATWG HTML §8.1.6.4 的 classic `<script src>` 不應查詢 import map `integrity`，已移除初版對 classic script 的回退。
5. **`5A` — 同步修正 `import.meta.resolve()` 函式屬性（`.name = "resolve"` 與 non-constructor）並分 3 階段推進**：擴充 `bindings::ResolveSpecifier` 接收 `&mut v8::PinScope`（零新增 `unsafe`，維持 `ToString` 先於查表）、改以 `FunctionTemplate` 建構 `import.meta.resolve`，分 3 階段推進（第 1 階段演算法與資料模型、第 2 階段管線與接線、第 3 階段 WPT 納管與收尾）。不選 `5B`（併為 2 階段審查與突變測試粒度過大）。範圍聚焦 Import Maps，JSON／CSS Module Scripts 與 Speculation Rules 明確不在範圍內。

## 待決定

全部事項皆已於 2026-12-20 實作與 WPT 實測後收斂完成（WPT `import-maps/` 全數測試包含 `data-driven/` 皆以現行 `OrderedJsonValue` 100% 通過，無需額外孤立 UTF-16 surrogate 預處理）。

## 之後的可能

- **JSON 與 CSS Module Scripts**（`with { type: "json" | "css" }`）：可複用既有 `CSSStyleSheet` 與 Import Maps 的 specifier 解析與 `integrity` 查詢。
- **Speculation Rules**（`<script type="speculationrules">`）：另一種 JSON inline `<script>` 類型，可複用 `<script>` 類型分派與 `supports()` 機制。
- **Import Map 衝突與警告對接 DevTools Issues / Audits**：目前先輸出至 DevTools Console（`ConsoleLevel::Warning`），待日後建立 `Audits` domain 時可視需求細化。
