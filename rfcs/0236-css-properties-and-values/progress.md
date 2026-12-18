# RFC 0236 的進度：CSS Properties and Values API Level 1

開始日期：2026-12-18

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`@property` 語法、`CSSPropertyRule`、`CSS.registerProperty()`、Syntax Grammar 與 `PropertyRegistry` 底座 | 完成 | 2026-12-18 |
| 第 2 階段：型別化 Cascade、非繼承／初始值、單位循環偵測、`getComputedStyle` 與 MPC／`StylePool` 整合 | 完成 | 2026-12-18 |
| 第 3 階段：自訂屬性動畫與 `var()` 連動、WPT 全量納管、`about:demo` 與文件定稿 | 未開始 | — |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 雙軌 `StyleVariables` 與 `ComputedStyle <= 176 B` 預算 | `computed_style` 單元測試與編譯期／size 斷言 |
| 15 種語法型別、`+`/`#`/`|`/`*` 與計算無關檢查 | `css` 單元測試與突變測試 |
| `@property` 解析／序列化／CSSOM 與 `CSS.registerProperty()` 驗證 | `css`／`dom_js`／`dom_wasm` 測試與 WPT `at-property-cssom.html`、`register-property*.html` |
| 型別化 Cascade、非繼承、單位循環、MPC／`StylePool`、`getComputedStyle` | `style_resolver`／`style`／`dom_js` 測試、突變測試與 WPT |
| 自訂屬性 Transition／`@keyframes`／Web Animations 與 `var()` 連動 | `animation`／`style` 測試、突變測試、WPT `animation/` 與 `at-property` 情境 |

## 做過的檢查

### 第 1 階段（2026-12-18）
- `cargo test -p computed_style`：26 通過（含雙軌 `VariableValue::{Raw, Typed}`、`RareNonInherited::non_inherited_variables` 與 `ComputedStyle <= 176 B`／`StyleVariables == 8 B` 編譯期斷言）。
- `cargo test -p css`：74 通過（含 15 種語法型別、`+`/`#`/`|`/`*`、計算無關驗證、靜態初始值預快取 vs 動態 viewport／`color-scheme` 初始值、`@property` descriptor 解析與 `!important` 忽略、`RuleSet::properties()` 與 `PropertyRegistry` 優先權合併）。
- `cargo test -p dom -p dom_api -p dom_js -p dom_wasm -p style_resolver -p style -p layout`：全部通過（含 `dom_js` 947/947、`dom_api` 269/269、`dom_wasm` 14 單元 + 83 整合測試與 `CSSPropertyRule` JS-only WIT 豁免、`at_property_and_register_property` 涵蓋 `CSSPropertyRule`／`CSS.registerProperty()`／錯誤碼／GC 存活）。
- 突變測試 `python3 scripts/test.py mutate rfcs/0236-css-properties-and-values/stage1.toml`：14 / 14 全部抓到（並實際抓出 1 個 `@property` descriptor `!important` `slice_from` 僅截到 `!` 的 bug 以及 1 個 `VariableValue::eq` 未直接斷言的測試缺口，皆已修正重測通過）。
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python3 scripts/sanity.py`：全數通過。

### 第 2 階段（2026-12-18）
- `cargo test -p computed_style -p css -p style_resolver -p style`：全部通過（含 `computed_style` 3-state `get_state` / `get_custom_property_state`、`css` `CustomDeclaration` 延遲 `UrlContext` 擷取與邏輯視口單位 `vi`/`vb`/`svi`/`svb`/`lvi`/`lvb`/`dvi`/`dvb`、`style_resolver` `registered_custom_properties_unit_cycles_inheritance_and_mpc_guards`、`style` 4 個 `property_registry::*` 整合測試含 `@layer`／JS 覆寫、Shadow DOM 全域註冊與宿主移除、視口縮放＋跨表 `var()` URL 解析、以及 4 執行緒 `StylePool` 一致性）。
- 突變測試 `python3 scripts/test.py mutate rfcs/0236-css-properties-and-values/stage2.toml`：16 / 16 全部抓到（同時抓出 `try_partial_hit` 內與 `add_with_hashes` 重複的冗餘檢查分支，改為 `debug_assert!` 並改對 `ENTRY_HAS_NON_INHERITED_CUSTOM` 設旗處做突變後全數抓到）。
- WPT `css/css-properties-values-api/`（非動畫 55 檔，含新增邏輯視口單位重測 `at-property-viewport-units.html` 24/24）：41 / 55 整檔 100% 通過（含 `at-property.html`、`at-property-cssom.html`、`at-property-shadow.html`、`at-property-stylesheets.html`、`at-property-viewport-units*.html`、`determine-registration.html`、`get-computed-style-enumeration.html`、`idlharness.html`、`invalid-at-computed-value-time.html`、`property-cascade.html`、`register-property.html`、`registered-properties-inheritance.html`、`registered-property-computation-color-001..004/006`、`url-resolution.html` 18/18、`var-reference-registered-properties-cycles.html`、`var-reference-unit-cycles.html`、`crashtests/*`；其餘皆屬第 3 階段動畫測試、非本 RFC 範圍之 Typed OM 或未實作 CSS Values 5／Images 5 語法）。
- WPT 回歸 `css/css-variables/`（249 檔，807 checks）：0 退步，並新增 17 個 unexpected pass（既有依賴 `@property`／`CSS.registerProperty()` 的失敗預期子測試現已通過，將於第 3 階段一併收斂 `.ini`）。
- `cargo test --workspace`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`python3 scripts/sanity.py`（含 `docs`）：全數通過。
