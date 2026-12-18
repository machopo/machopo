# RFC 0236 的進度：CSS Properties and Values API Level 1

開始日期：2026-12-18

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`@property` 語法、`CSSPropertyRule`、`CSS.registerProperty()`、Syntax Grammar 與 `PropertyRegistry` 底座 | 完成 | 2026-12-18 |
| 第 2 階段：型別化 Cascade、非繼承／初始值、單位循環偵測、`getComputedStyle` 與 MPC／`StylePool` 整合 | 未開始 | — |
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
