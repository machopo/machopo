# RFC 0251 的細節：Import Maps

這份是 [`README.md`](README.md) 的補充，放支撐它的現況盤點、規範演算法細則、設計選項完整比較與瀏覽器先例。結論和決定以 `README.md` 為準，這裡不重複。

## machopo 現況盤點

截至 2026-12-20，machopo 的 ES module 與腳本載入管線分層如下：

| 層級與檔案 | 現有職責 | Import Maps 需要的接點 |
| --- | --- | --- |
| `crates/dom/src/window.rs` | `Window` GC 物件，以 `LocalExternal<Cell<Option<Box<…>>>>` 惰性保存非 GC 狀態（如 `navigation_timing`） | 新增惰性 `import_map: LocalExternal<RefCell<Option<Box<ImportMap>>>>`（`2A`），initial `about:blank` 沿用 window 時自動保留 |
| `crates/dom/src/script.rs` | 記錄動態建立／插入／修改的 `<script>`（`ElementChange::Script`）與 `<link rel="modulepreload">`（`ElementChange::ModulePreload`） | 現有觸發條件（connected、插入子節點、`src` 變更）已覆蓋 `<script type="importmap">`，無須改動觸發點 |
| `crates/dom_api/src/script.rs` | `prepare_script`、`Prepared`、`update_script`、`script_supports`、`send_script_fetches` | 辨識 `type="importmap"`、拒絕 `src`（派發 `error`）、走 inline CSP 檢查、回傳 `Prepared::ImportMap`、`script_supports("importmap") == true`、classic `<script src>` 查 import map `integrity` |
| `crates/dom_api/src/document_loader.rs` 與 `dynamic_markup.rs` | `stopped_at_script`（parser 與 `document.write()` 共用 `ParserScripts` trait） | 處理 `Prepared::ImportMap`：立即同步註冊，不進 `loader.blocking`、不等 stylesheet |
| `crates/dom_api/src/module.rs` | `Modulator`、`ModuleHost`、`resolve_request`、`resolve_dynamic_request`、`resolve_module_specifier` | `ModuleHost` 新增 `resolve_specifier` 與 `resolve_integrity`；`Modulator::create` 改呼叫 `host.resolve_specifier`；`Modulator::fetch_single` 在 `integrity` 為空時呼叫 `host.resolve_integrity` |
| `crates/dom_js/src/modules.rs` | `RealmModules`、`Host`（實作 `ModuleHost`）、`import_dynamically`、`preload`、`resolve_specifier` | 實作 `register_import_map`（含 `SyntaxError`／`TypeError` 透過 `listeners::report_value` 回報與 warning 進 console）、`Host::resolve_specifier`/`resolve_integrity`、`import_dynamically` 與 `import.meta.resolve` 改讀 `Window.import_map` |
| `crates/bindings/src/module_record.rs` | `ModuleRecords`、`ResolveSpecifier`、`initialize_import_meta`、`import_meta_resolve` | `ResolveSpecifier` 改收 `&mut v8::PinScope`；`import.meta.resolve` 改用 `FunctionTemplate` 設 `ConstructorBehavior::Throw`、`remove_prototype()`、`set_name("resolve")` |
| `crates/dom_api/src/subresource.rs` 與 `crates/site/src/csp.rs` | `module_loaded`／`script_loaded` 的 SRI 雜湊驗證，以及 `script-src-elem` 外部 script SRI hash 放行 | **無須改動**：只要 `ScriptRequest::integrity` 與 `FetchMetadata::integrity` 帶入 import map 查到的字串即自動生效 |

### 既有測試與 `.ini` 狀態

- `tests/wpt/metadata/html/semantics/scripting-1/the-script-element/module/import-meta/import-meta-resolve-importmap.html.ini`：4 項全因缺少 import map 標為 `FAIL`。
- `tests/wpt/metadata/html/semantics/scripting-1/the-script-element/module/import-meta/import-meta-resolve.any.js.ini`：`worker-module` 與 `sharedworker-module` 各有 2 項失敗（`import.meta.resolve is a function with the right properties` 與 `import.meta.resolve is not a constructor`），原因為 `bindings/src/module_record.rs` 用 `v8::Function::builder` 建函式而未設 `.name` 與 `ConstructorBehavior::Throw`。
- `tests/wpt/include.txt` 中 `preload/modulepreload-sri-importmap.html` 已納入並通過（其僅測 preload SRI 不汙染 module map，未依賴 import map）。

## WHATWG HTML §8.1.6.5 規範演算法細則

### 1. Parse an import map string（`input`, `baseURL`）

1. 以 RFC 8259 JSON 語意解析 `input`；失敗拋出 `SyntaxError`。
2. 頂層值必須是 JSON object，否則拋出 `TypeError`。
3. 處理 `"imports"`：
   - 若存在且不是 JSON object，拋出 `TypeError`。
   - 若存在，呼叫「sort and normalize a module specifier map(`parsed["imports"]`, `baseURL`)」。
4. 處理 `"scopes"`：
   - 若存在且不是 JSON object，拋出 `TypeError`。
   - 若存在，呼叫「sort and normalize scopes(`parsed["scopes"]`, `baseURL`)」。
5. 處理 `"integrity"`：
   - 若存在且不是 JSON object，拋出 `TypeError`。
   - 若存在，呼叫「normalize a module integrity map(`parsed["integrity"]`, `baseURL`)」。
6. 對任何不在 `{"imports", "scopes", "integrity"}` 中的頂層 key，輸出 console warning（忽略之）。
7. 回傳 `ImportMap { imports, scopes, integrity }`。

### 2. Sort and normalize a module specifier map（`originalMap`, `baseURL`）

依 ECMAScript `OwnPropertyKeys` 順序遍歷 `originalMap` 的每個 `(specifierKey, value)`：

1. 若 `specifierKey` 為空字串：輸出 warning 並略過。
2. 計算 `normalizedSpecifierKey = normalize_specifier_key(specifierKey, baseURL)`：
   - 呼叫 `resolve_url_like(baseURL, specifierKey)`；若成功回傳其 serialized URL，否則保留 `specifierKey` 原字串。
3. 若 `value` 不是字串（包含 `null`、數字、布林、陣列、物件）：
   - 輸出 warning，將 `normalized[normalizedSpecifierKey] = None`（**注意**：依規範，非字串值包含 `null` 都會寫入 `null` 佔位，藉此覆寫同 map 較早出現的同 key 並阻擋後續解析！）。
4. 若 `value` 是字串：
   - 呼叫 `addressURL = resolve_url_like(baseURL, value)`。
   - 若 `addressURL` 為 `None`：輸出 warning，寫入 `normalized[normalizedSpecifierKey] = None`。
   - 若 `specifierKey` 以 `'/'` 結尾，但 `addressURL.as_str()` **不**以 `'/'` 結尾：輸出 warning，寫入 `normalized[normalizedSpecifierKey] = None`。
   - 否則寫入 `normalized[normalizedSpecifierKey] = Some(addressURL)`。
5. 最後將 `normalized` 依 key 的 **UTF-16 code unit 降序**排序（使較長或 code unit 較大的前綴排在前面）。

### 3. Sort and normalize scopes（`originalMap`, `baseURL`）

依鍵順序遍歷每個 `(scopePrefix, potentialSpecifierMap)`：

1. 若 `potentialSpecifierMap` 不是 JSON object：直接拋出 `TypeError`（整份 import map 失敗）。
2. 以 `baseURL.join(scopePrefix)` 解析（**注意**：scope prefix 是一般 URL 解析，**不是** `resolve_url_like`，所以 `"foo/"` 這類相對路徑會相對於 `baseURL` 解析成合法 URL！）。
3. 若解析失敗：輸出 warning 並略過。
4. 否則將 `normalized[scopePrefixURL.as_str()] = sort_and_normalize_specifier_map(potentialSpecifierMap, baseURL)`。
5. 最後依 key 的 **UTF-16 code unit 降序**排序。

### 4. Normalize a module integrity map（`originalMap`, `baseURL`）

依鍵順序遍歷每個 `(key, value)`：

1. 呼叫 `resolvedURL = resolve_url_like(baseURL, key)`（**注意**：依 HTML 規範，integrity map 的 key 使用 `resolve a URL-like module specifier`，不允許 bare specifier！）。
2. 若 `resolvedURL` 為 `None`：輸出 warning 並略過。
3. 若 `value` 不是字串：輸出 warning 並略過。
4. 否則設定 `normalized[resolvedURL.as_str()] = value`（重複 key 後蓋前）。

### 5. Merge existing and new import maps（`global`, `newImportMap`）

HTML §8.1.6.5（whatwg/html#10528）Multiple Import Maps 合併規則：

1. 深拷貝 `newImportMap.scopes` 與 `newImportMap.imports`。
2. 準備 `oldImportMap = global.import_map`。
3. **合併 `scopes`**：對 `newImportMapScopes` 的每一對 `(scopePrefix, scopeImports)`：
   - 對 `global.resolved_module_set` 的每一筆 `record`：
     - 若 `scopePrefix == record.serialized_base_url` 或（`scopePrefix.ends_with('/')` 且 `record.serialized_base_url.starts_with(scopePrefix)`）：
       - 對 `scopeImports` 中每個 `specifier`：若 `specifier == record.specifier` 或（`specifier.ends_with('/')` 且 `record.specifier.starts_with(specifier)`），輸出 warning 並從 `scopeImports` 移除該 `specifier`（避免破壞已解析模組的穩定性）。
   - 若 `oldImportMap.scopes` 已有 `scopePrefix`：
     - 將 `scopeImports` 中尚未存在於 `oldScopeImports` 的項目合併進去並重新依 UTF-16 code unit 降序排序（既有 key 優先，衝突者輸出 warning 並略過）。
   - 否則插入 `(scopePrefix, scopeImports)` 並維持 `oldImportMap.scopes` 依 UTF-16 code unit 降序排序。
4. **合併 `integrity`**：對 `newImportMap.integrity` 每一對 `(url, integrity)`：
   - 若 `oldImportMap.integrity` 已有 `url`，輸出 warning 並略過；否則插入。
5. **合併 `imports`**：
   - 對 `global.resolved_module_set` 每一筆 `record`：
     - 對 `newImportMapImports` 中每個 `specifier`：若 `specifier == record.specifier` 或（`specifier.ends_with('/')` 且 `record.specifier.starts_with(specifier)`），輸出 warning 並移除該 `specifier`。
   - 對剩餘的 `(specifier, url)`：若 `oldImportMap.imports` 已有 `specifier`，輸出 warning 並略過；否則插入並維持 UTF-16 code unit 降序排序。

### 6. Resolve a module specifier 與 `add module to resolved module set`

1. `as_url = resolve_url_like(base_url, specifier)`。
2. `normalized_specifier = as_url.map(|u| u.as_str()).unwrap_or(specifier)`。
3. `result = None`：
   - 依序檢查 `import_map.scopes` 中符合 `base_url` 的每一個 `scope_imports`：呼叫 `resolve_imports_match(normalized_specifier, as_url, scope_imports)`；若回傳 `Some(Ok(url))` 或 `Some(Err(err))` 則直接定案（**注意**：若內層 scope 匹配到 `null` 條目會直接拋 `TypeError`，不會 fallback 到外層 scope 或 top-level `imports`；但若該 scope 中完全沒有任何 key 匹配，則繼續往下一個更短的符合 scope 或 top-level `imports`！）。
   - 若未定案，查 top-level `import_map.imports`；若回傳 `Some(Ok(url))` 或 `Some(Err(err))` 則定案。
   - 若仍未定案，若 `as_url` 是 `Some(url)` 則定案為 `Ok(url)`，否則回傳 `Err(TypeError)`。
4. 若最終為 `Ok(url)` 且在 `Window` realm：將 `(Some(base_url.as_str()), normalized_specifier)` 寫入 `resolved_module_set`（依規範「add module to resolved module set」，若 `base_url` 屬 `Window` 環境則連同 `serialized_base_url` 一併記入；須特別確認規範對於 `as_url` 為 `Some` 且未改寫時亦記入 `resolved_module_set`——如此後續 import map 才無法事後劫持已解析的 URL-like specifier）。
5. **Prefix 逃逸檢查**（`resolve_imports_match` 步驟 1.3.4）：
   - 當 `specifier_key.ends_with('/')` 且 `normalized_specifier.starts_with(specifier_key)`：
     - `after_prefix = &normalized_specifier[specifier_key.len()..]`。
     - `resolution_result = resolution_url.join(after_prefix)`。
     - 檢查 `resolution_result.as_str().starts_with(resolution_url.as_str())`：若為 `false`（例如 `pkg/../secret.js` 跳出對應前綴目錄），必須直接拋出 `TypeError`！

### 7. `<script type="importmap">` 的 CSP 與執行時序細節

- **CSP inline 檢查**：HTML §4.12.1.1 在決定 `el`'s type 後、針對沒有 `src` 的元素呼叫 CSP3「Should element's inline type behavior be blocked by Content Security Policy?」（`script-src-elem`）。
  - `crates/dom/src/csp.rs` 的 `csp_allows_inline(script, InlineType::Script, &source, flags.parser_inserted)` 已完整處理 nonce、SHA-256／384／512 hash、`'unsafe-inline'` 與 `'strict-dynamic'`，直接適用。
  - 注意：`prepare_with` 中若 `type="importmap"` 且有 `src`，必須在 CSP inline 檢查之前就拒絕並排程 `error` 事件（因為有 `src` 不是 inline，規範於 step 28/31 處理）。
- **不進 `loader.blocking`、不等待 stylesheet**：
  - HTML §4.12.1.1 step 33：當 `el`'s type 是 `"importmap"` 時直接同步執行 `execute the script element`（呼叫 `register an import map`），即使有 render-blocking `<link rel="stylesheet">` 正在載入中也不等待。
- **不觸發 `load` 事件、不動 `document.currentScript`**：
  - 與 inline classic script 相同，`<script type="importmap">` 執行完不派發 `load` 事件；且依規範只有 classic script 會設定 `document.currentScript`，`importmap` 不應改動 `currentScript`。
- **空白與無連線狀態**：
  - 內容完全為空字串的 `<script type="importmap"></script>` 於 `prepare_with` 前段直接回傳 `Prepared::Nothing`（不設 `already_started`，失去 `parser_inserted`）；若之後 script 寫入 `textContent`，`script_children_changed` 會重新觸發 prepare 並註冊。
  - 內容僅含空白字元（如 `"   "`）的 `<script type="importmap">   </script>` 非空字串，會進入 JSON 解析並回報 `SyntaxError`（符合規範與三家瀏覽器）。

## 設計選項完整比較

### 選項 1：規範版本

| 項目 | `1A` Multiple Import Maps（推薦） | `1B` 舊版單一 Import Map |
| --- | --- | --- |
| 規範相容度 | 對齊現行 WHATWG HTML §8.1.6.5（whatwg/html#10528）與 Chrome 133+／Firefox／Safari | 已廢棄的 2021 舊版規則 |
| WPT 相容度 | 可直接通過 2026 年上游 WPT `import-maps/`（含 `multiple-import-maps/`） | 大批 WPT 測試會失敗 |
| 實作複雜度 | 多一個 `resolved_module_set` 與 ~80 行合併函式 | 僅少一個 `bool` 檢查，但日後仍得重寫 |
| 效能成本 | 無 import map 時零成本；有 import map 時每次解析多一次 `HashSet` 插入 | 同左但無法支援現代多微前端／元件庫各自宣告 import map |

### 選項 2：狀態歸屬

| 項目 | `2A` `dom::Window` 惰性持有（推薦） | `2B` `dom_js` `Modulator` 持有 |
| --- | --- | --- |
| 規範對應 | 精確對應 HTML `Window`'s import map 與 resolved module set | 間接透過 `ScriptState`／`Modulator` |
| Classic `<script>` 查 `integrity` | `dom_api::script::prepare_script` 直接讀 `&Cx`，零跨層回呼 | `prepare_script` 拿不到 `dom_js::RealmModules`，須另開 `ScriptHost` 管線或延後補寫 |
| Initial `about:blank` 沿用 | 隨同一個 `Window` GC 物件自然保留 | 依賴 `frames.rs` 搬移 `old.modules` |
| GC / 記憶體影響 | `LocalExternal<RefCell<Option<Box<ImportMap>>>>`，零新 `GcObject`、無 import map 零堆配置 | 同為惰性配置，但僅能在 `RealmModules` 建立後查詢 |
| `dom` crate 依賴 | 零新依賴（`dom` 只存純資料結構，JSON 解析在 `dom_api`） | 無須動 `dom` |

### 選項 3：JSON 解析與鍵序

| 項目 | `3A` `serde_json` ＋輕量有序 Visitor（推薦） | `3B` 預設 `serde_json::Value` 或 `preserve_order` | `3C` V8 `v8::json::parse` |
| --- | --- | --- | --- |
| 引擎無關性 | 100% 引擎無關，`dom_api` 可純 Rust 單測 | 同左 | 綁死 V8，違反 `dom_api` 分層原則 |
| 同物件正規化鍵碰撞順序（如 `"./a"` vs `"/a"`） | 精確符合 ECMAScript `OwnPropertyKeys` 順序 | 預設 `BTreeMap` 字典序會錯；`preserve_order` 不處理 array index 順序 | 100% 符合 ECMAScript |
| 外部依賴 | 零新外部 crate（workspace 已有 `serde_json`） | `preserve_order` 會讓全 workspace `serde_json` 拉入 `indexmap` | 零新外部 crate |
| 孤立 UTF-16 surrogate（`"\uD800"`） | `serde_json` 預設拒絕（需要時可加小段預處理轉 U+FFFD） | 同左 | 原生保留再於轉 UTF-8 時變 U+FFFD |

### 選項 4：`integrity` 欄位覆蓋範圍

| 項目 | `4A` 全覆蓋含 classic `<script>` 與 CSP 放行（推薦） | `4B` 僅涵蓋 module 與 `modulepreload` |
| --- | --- | --- |
| 規範對齊 | 完整符合 HTML §8.1.6.4（`fetch a classic script` + `fetch a single module script`） | 漏掉 classic `<script>` |
| 實作成本 | 搭配 `2A` 僅多約 5 行程式碼 | 省極少程式碼，但 classic script integrity WPT 會失敗 |
| CSP 連動 | 自動為 classic／module／preload 帶入 `FetchMetadata::integrity` | 僅 module 帶入 |

### 選項 5：`import.meta.resolve()` 與分階段

| 項目 | `5A` 同步修正函式屬性並分 3 階段（推薦） | `5B` 併為 2 階段 |
| --- | --- | --- |
| 既有 `.ini` 收斂 | 一次清空 `import-meta-resolve-importmap.html.ini` 與 `import-meta-resolve.any.js.ini`（worker／sharedworker） | 若不修屬性仍會殘留 `.ini` |
| 審查與突變測試粒度 | 第 1 階段專攻純演算法與邊角、第 2 階段專攻管線接線、第 3 階段專攻 WPT 與收尾 | 第 1 階段過大，演算法與管線混在同一輪突變測試 |

## 規範與瀏覽器對照

- **WHATWG HTML Standard**：
  - §4.12.1.1 Processing model（prepare the script element / execute the script element for `"importmap"`）
  - §4.12.1.2 `HTMLScriptElement.supports(type)`
  - §8.1.6.4 Fetching scripts（`resolve a module integrity metadata` 於 classic script 與 single module script）
  - §8.1.6.5 Import maps（parse / sort and normalize / merge existing and new import maps / resolve a module specifier / add module to resolved module set）
- **Chromium（Blink）**：
  - `third_party/blink/renderer/core/script/import_map.h`, `import_map.cc`
  - `third_party/blink/renderer/core/script/modulator_impl_base.cc`（`MergeExistingAndNewImportMaps`、`ResolveModuleSpecifier`、`ResolveIntegrityMetadata`）
  - `third_party/blink/renderer/core/script/script_loader.cc`（`ScriptTypeAtPrepare::kImportMap`、`PrepareScript` 同步註冊與 `src` 拒絕）
  - `third_party/blink/renderer/bindings/core/v8/module_record.cc`（`ImportMetaResolve`）
- **Firefox（Gecko）與 WebKit**：
  - Gecko `js/loader/ImportMap.cpp`、`dom/script/ScriptLoader.cpp`；WebKit `JavaScriptCore/runtime/ImportMap.cpp`、`WebCore/dom/ScriptElement.cpp`。三家均已支援 Multiple Import Maps、`scopes`、`integrity`、`import.meta.resolve()` 與 `HTMLScriptElement.supports("importmap")`。

## 參考資料

- [WHATWG HTML Standard — Import maps](https://html.spec.whatwg.org/multipage/webappapis.html#import-maps)
- [WHATWG HTML PR #10528 — Support multiple import maps](https://github.com/whatwg/html/pull/10528)
- [WHATWG HTML PR #10373 — Extend importmap `integrity` to classic scripts / module scripts](https://github.com/whatwg/html/pull/10373)
- [W3C Content Security Policy Level 3 — Inline check for script elements](https://w3c.github.io/webappsec-csp/#should-block-inline)
