# RFC 0241 的進度：CSS Style Container Queries（`@container style(...)` 與 Style Range Queries）

開始日期：2026-12-19
完成日期：2026-12-19（macOS Apple Silicon）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 語法、序列化、求值引擎與 CSS Color 4 色彩相等（`computed_style`、`css`） | ✅ 完成 | 2026-12-19 |
| 2. `style` 執行期整合、動態失效、WPT 收斂納管與情境驗證 | ✅ 完成 | 2026-12-19 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| CSS Color 4 § 12 色彩相等 | 跨色空間等價黑色、顯式 `none` 非等價、`lch`（`0.0015`）／`oklch`（`0.000004`）無效色相邊界、`hsl`/`hwb` 無效色相、色相 0°/360° 環繞、`StyleColor::style_query_eq` 與清單自訂值遞迴比對 | `cargo test -p computed_style --lib color_space::tests::css_color_equal_cross_space_missing_and_powerless_hues`、`cargo test -p computed_style --lib variables::tests::typed_values_distinguish_raw_and_variants` |
| `@container style(...)` 語法、序列化與求值引擎 | 宣告／存在性／`!important`／`var()`／CSS-wide keywords／`@property` 型別化／Style Range Queries 單雙邊與數學函式／`BareZero`／三值邏輯／括號保留序列化／未知特性降級／`RuleSet` 旗標與相對 URL 擷取 | `cargo test -p css --lib container::tests::` |
| `CSSContainerRule` CSSOM | `STYLE(--x: 1)` 規範化序列化為 `style(--x: 1)`、未知函式 `UNKNOWN(foo)` 保留原文 | `cargo test -p dom_js --test it style_sheets::` |
| `style` 執行期容器選取、快取與動態失效 | 匿名直屬父元素與具名／複合 size+style／`:root`／`display: contents`／跨 Shadow DOM／偽元素（`::before`/`::selection`/`::backdrop`）／`inherits: false`／具名容器 `evaluator_cache` 未翻轉零後代重算／`em`/`rem`/`lh`/`rlh`/`vw`/`cqi`/`light-dark()`/`inherit`/`container-name`/`@property` 移除／`explain()` 與 `explain_with_token()`／4 執行緒 `StylePool` 退回與無 `style()` 頁面平行路徑保持 | `cargo test -p style --test it container::` |
| WPT `css/css-conditional/container-queries/` | 37 支新納管測試（33 支零 `.ini` 全通過＋4 支最小 `.ini` 高覆蓋整合測試），連同既有 175 支共 212 支測試（1,098 checks）全數符合預期 | `python3 scripts/test.py wpt --processes 8 css/css-conditional/container-queries/` |
| 端對端 `about:demo` 與視覺情境 | `#container-queries-demo` 動態切換 `@container style(--cq-theme: dark)`、`@container card style(--cq-level >= 2)` 與尺寸容器，驗證計算結果、CSSOM 與截圖差異 | `python3 scripts/test.py scenarios container-queries` |

## 做過的檢查

完成日期：2026-12-19，平台：macOS Apple Silicon（`rust-toolchain.toml` 釘住之 toolchain）。

- **單元與整合測試**：
  - `computed_style`（27/27 通過）：新增 `css_color_equal_cross_space_missing_and_powerless_hues` 與 `ComputedCustomValue::style_query_eq` 覆蓋。
  - `css`（79/79 通過）：新增 `style_query_parsing_and_serialization`（涵蓋 `at-container-style-parsing.html` 全 35 條已知與 8 條未知條件、`at-container-style-serialization.html` 全 17 條與 `container-rule-cssom.html`）、`style_query_declaration_evaluation`、`style_query_range_evaluation` 與 `rule_set_tracks_style_queries_and_resolves_query_urls`。
  - `dom_js`：更新 `tests/it/style_sheets.rs` 覆蓋 `style(...)` 小寫規範化與未知函式保留原文。
  - `style`（18 單元＋668 整合全通過，其中 `container::` 14/14 通過）：新增 5 支完整整合測試涵蓋匿名／具名／複合／`:root`／`display: contents`／`inherits: false`／具名 `evaluator_cache` 零重算／普通元素與容器偽元素／Shadow DOM（slotted、`:host::before`、未分配子節點）／`backdrop_style_for`／`explain()` 與 `explain_with_token()`／`em`、`rem`、`lh`、`rlh`、`vw`、`cqi`（含排除自身容器）、`light-dark()`（含 query 端與容器端）、`inherit`／`unset`、`@property` 移除、`linear_matching` 及 4 執行緒 `StylePool` 守衛。
- **Mutation test（33/33 全數抓到；spec 已於記錄後移除）**：
  - **第 1 階段（17/17 抓到）**：初跑漏掉 1 條（`style revert keyword does not always fail`：原測試僅對已設值 `--foo` 測 `revert`，未覆蓋未設值 `--unset-var` 仍須回 `false`），補齊斷言後 17/17 全抓（涵蓋 `lch`/`oklch` 邊界、跨色空間顯式 `none`、Oklab 轉換、色相環繞、清單色彩等價、未知特徵傳播、布林反轉、空值對 guaranteed-invalid、已註冊 IACVT、`revert`、非繼承 `unset`、範圍混向拒絕、`BareZero` 長度比對、雙邊範圍第二段、`RuleSet::has_style_container_queries` 與 `stylesheet` URL 解析）。
  - **第 2 階段（16/16 抓到）**：初跑 13/16 抓到，漏掉 3 條（`evaluate_query_against hardcodes light color scheme`、`evaluate_query_against omits root_lh_source`、`container_evaluator_changed ignores color_scheme_changed`——原測試僅在容器端測 `light-dark()` 且初始 pass 未以 `:root { line-height: 20px }` 匹配 `5rlh`），於 `style_query_units_color_scheme_inherit_and_property_removal` 補齊 query 端 `style(--clr: light-dark(white, black))` 隨 `color-scheme` 翻轉與初始 `5rlh` 斷言後重跑 **16/16 全數抓到**（另涵蓋 `ancestors_above` 排除自身、空 stack 下 `direct_style_target`、`lookup_container_parent_style`、匿名 `cq_axes` 登記、`vars_changed`、`inherit_parent_changed`、`style_query_inputs_differ` 非繼承變數、`can_parallelize_under`、`differs` 非繼承變數、`below_mode` `inherit` 父層傳播、普通元素偽元素延後重算、`viewport_changed` 匿名 `style()` 與 Shadow DOM 未分配子節點 `Parents::element`）。
- **WPT（`css/css-conditional/container-queries/`）**：
  - 全目錄 `--all` 試跑 319 支：既有 175 支零回歸，新增 33 支零 `.ini` 全通過（含 `at-container-style-parsing.html` 41/41、`at-container-style-serialization.html` 17/17、`custom-property-style-queries.html` 77/77、`query-style-color.html` reftest、`query-style-color-powerless.html` 9/9、`style-negation-with-container-name.html` reftest 等），另納管 4 支高覆蓋整合測試並附最小 `.ini`（`query-evaluation-style.html` 87/91、`style-container-for-shadow-dom.html` 7/12、`style-query-registered-custom-root-relative-units-change.html` 3/4、`style-range-dynamic.html` 6/7）。
  - 納管後複驗 `python3 scripts/test.py wpt --processes 8 css/css-conditional/container-queries/`：**212 支測試、1,098 checks、0 unexpected results、0 unexpected passes**。
- **情境測試與視覺確認**：
  - `python3 scripts/test.py scenarios container-queries` 通過，並檢視 `target/scenario-results/container-queries/other/` 下三張截圖（`container-queries-wide.png`、`container-queries-dark.png`、`container-queries-compact-dark.png`），確認深色主題、紫色高階 badge、緊湊欄排與狀態文字顯示正確。
- **全量檢查與品質驗證**：
  - `cargo fmt --check` 與 `cargo clippy --workspace --all-targets -- -D warnings` 全部零警告通過。
  - `python3 scripts/sanity.py` 全項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 736 份文件）通過。
  - `cargo test --workspace --no-fail-fast`：8,409 passed、1 筆既有無關 `shell` OOPIF 時序波動（`webdriver::frames_of_another_site_are_worked_in`），單獨複驗通過（合計 8,410 passed，0 實質失敗）。
