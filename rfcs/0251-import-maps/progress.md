# RFC 0251 的進度：Import Maps

開始日期：2026-12-20
完成日期：2026-12-20

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `dom::ImportMap` 資料模型與 `dom_api::import_map` 純演算法引擎（解析、正規化、UTF-16 排序、合併與查表） | ✅ | 2026-12-20 |
| 2. `<script type="importmap">` 管線、SRI／CSP 整合、`HTMLScriptElement.supports("importmap")` 與 `import.meta.resolve()` | ✅ | 2026-12-20 |
| 3. WPT `import-maps/` 納管、既有 `.ini` 收斂、`about:demo`／情境測試與文件收尾 | ✅ | 2026-12-20 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 第 1 階段：`dom::ImportMap` 惰性 Window 狀態與 `dom_api::import_map` 完整解析／正規化／UTF-16 排序／合併／specifier 與 integrity 查詢 | `cargo test -p dom_api --lib import_map::`、`cargo test -p dom` |
| 第 2 階段：`<script type="importmap">` 管線、SRI／CSP 整合、`HTMLScriptElement.supports("importmap")` 與 `import.meta.resolve()` | `cargo test -p bindings --test it modules::`、`cargo test -p dom_api --lib module::`、`cargo test -p dom_js --test it import_maps::` |
| 第 3 階段：WPT `import-maps/` 整目錄納管、既有 `import-meta-resolve*.ini` 收斂、`about:demo` `#import-maps-demo` 與 `import-maps` 情境測試、文件與全量工作區驗證 | `python3 scripts/test.py wpt import-maps/ html/semantics/scripting-1/the-script-element/module/import-meta/ html/semantics/scripting-1/the-script-element/script-supports.html preload/modulepreload-sri-importmap.html`、`python3 scripts/test.py scenarios import-maps subresource-integrity`、`cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`python3 scripts/sanity.py` 全項 |

## 做過的檢查

### 第 1 階段（2026-12-20，Linux x86_64）

- **新測試**：`crates/dom_api/src/import_map.rs` 新增 7 項單元測試，涵蓋 JSON 語法／型別錯誤區分、非 fatal 警告與 `null` 阻擋、ECMAScript `OwnPropertyKeys`（含 array index 與重複鍵原地覆寫）與正規化鍵碰撞順序、UTF-16 code unit 降序排序（含 `U+E000` vs `U+1F600`）、bare／prefix／scope 最長前綴／non-special URL 限制／prefix `../` 逃逸阻擋、Multiple Import Maps 合併與 `resolved_module_set` 衝突過濾、以及 `dom::Window` 惰性配置與 `reuse_window` 保留。
- **Mutation test**：22 條（涵蓋 UTF-16 排序、non-special URL 限制、URL-like 解析、prefix 逃逸阻擋、語法／型別錯誤區分、array index 鍵序、合併優先序與 `resolved_module_set` 衝突過濾）：初輪 21/22 caught、1 條漏網（`json_visitor_skips_array_index_order` 因 `visit_map` 先拆分 `array_indexed` 導致停用重排時順便丟棄 `"1"`）；改寫 `visit_map` 僅於存在 array index key 時才拆分重排後重測，**22/22 全部 caught**。
- **靜態檢查**：`cargo clippy -p dom -p dom_api --all-targets -- -D warnings` 零警告；`sanity.py`（`deps`、`spans`、`unsafe`、`tests`、`numerics`）全數通過。

### 第 2 階段（2026-12-20，Linux x86_64）

- **新測試**：`crates/bindings/tests/it/modules.rs` 新增 `import_meta_resolve_has_spec_properties_and_is_not_a_constructor`；`crates/dom_api/src/module.rs` 新增 `host_specifier_and_integrity_resolution_integrate_with_modulator`；`crates/dom_js/tests/it/import_maps.rs` 新增 10 項整合測試，涵蓋 `HTMLScriptElement.supports("importmap")`、parser 與動態 `<script type="importmap">`（含靜態／動態／scoped 解析、外部 `src` 拒絕與錯誤事件、無效 JSON／型別錯誤回報不拋出不觸發元素 `error`、非 fatal 警告）、`import.meta.resolve()`（屬性、非建構子、`ToString()` 副作用順序、`resolved_module_set` 鎖定與跨 iframe realm 隔離）、Multiple Import Maps 合併、CSP inline 控制、module／descendant／dynamic／modulepreload 的 `integrity` 回退與 CSP 外部雜湊放行（並確認 classic `<script src>` 與顯式空屬性 `integrity=""` 抑制回退）、parser 不受 render-blocking stylesheet 阻塞，以及 Dedicated／Shared Module Worker 的 `import.meta.resolve()`。
- **回歸與靜態檢查**：`bindings`（9/9）、`dom_api::module`（17/17）、`dom_js`（`scripts`／`sri`／`worker`／`document_write`／`import_maps` 共 141/141）全數通過；`cargo clippy -p bindings -p dom -p dom_api -p dom_js --all-targets -- -D warnings` 零警告；`sanity.py`（`deps`、`spans`、`unsafe`、`tests`、`numerics`、`boundary`）全數通過。
- **Mutation test**：初輪 15 條中 13 條 caught，2 條在 `bindings` 漏網（因 `ConstructorBehavior::Throw` 與 `template.remove_prototype()` 在 V8 互為冗餘）；移除冗餘的 `template.remove_prototype()` 後重測 `bindings` 2 條全數 caught（14/14）。

### 第 3 階段（2026-12-20，Linux x86_64）

- **WPT 實測與規格校正**：
  - 首度跑完 `import-maps/`、`import-meta/`、`script-supports.html`、`modulepreload-sri-importmap.html`（共 72 檔、437 項子測試）發現 `import-maps/nonimport-integrity.html` 的 3 項失敗（其餘 434 項含全部 `data-driven/resolving.html`、`multiple-import-maps/`、`not-overridden/`、`csp/`、`acquiring/` 皆一次通過）：
    1. WHATWG HTML §8.1.6.4 的 classic `<script src>` 不查詢 import map `integrity`。
    2. `<script type="module" integrity="">` 與 `<link rel="modulepreload" integrity="">` 帶有顯式空屬性（`Some("")`）時抑制 import map `integrity` 回退，僅於省略 `integrity` 屬性（`None`）或無元素屬性的 static descendant／dynamic `import()` 時才回退。
  - 修正 `dom_api::script`、`dom_api::module::Modulator`（`integrity: Option<&str>`）與 `dom_js::modules`（`ModuleStart::integrity: Option<String>` 與 `preload` 的 `Option<String>`），補齊對應單元／整合測試與 4 條 `Modulator` 突變測試（初測捕獲冗餘 `match` 後簡化為單一 `match integrity`，**4/4 全部 caught**，全案累計 **36/36 全部 caught**）。
  - 刪除已全過的 `tests/wpt/metadata/html/semantics/scripting-1/the-script-element/module/import-meta/import-meta-resolve-importmap.html.ini`，收斂 `import-meta-resolve.any.js.ini`（僅保留未實作 Service Worker 的 `ERROR`），並於 `tests/wpt/include.txt` 整目錄納管 `import-maps/`。
  - 重跑納管結果：`import-maps/` 單獨 58 測試／392 子測試／450 檢查（**零 `.ini`、0 unexpected**）；合併 `import-meta/`、`script-supports.html`、`modulepreload-sri-importmap.html` 共 72 測試／437 子測試／509 檢查（**509/509 符合預期、0 unexpected**）。
- **示範與情境測試**：於 `resources/demo.html` 新增 `#import-maps-demo` 區塊，新增 `tests/scenarios/import-maps.txt` 與 `tests/scenarios/pages/import-maps{,-pkg,-extra,-bad}.*`，執行 `python3 scripts/test.py scenarios import-maps subresource-integrity` 2/2 通過。
- **文件與全量驗證**：更新 `docs/limitations.md`、`crates/dom/README.md`、`crates/dom_api/README.md`、`crates/dom_js/README.md`、`tests/wpt/README.md`、`rfcs/0251-import-maps/README.md` 與 `rfcs/README.md`，刪除暫存的 `stage1-mutants.toml` 與 `stage2-mutants.toml`；全量 `cargo test --workspace -- --test-threads=8`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 與 8 項 `scripts/sanity.py`（`deps`、`spans`、`boundary`、`tla`、`unsafe`、`tests`、`numerics`、`docs`）全數通過。
