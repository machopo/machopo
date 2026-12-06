# RFC 0163 的進度：CSS `@layer`、`revert`／`revert-layer` 與 CSS Nesting

開始日期：2026-12-06

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`revert`、`revert-layer`（含 `all` shorthand）與 `cascade.rs` 回退機制（1A-a、1B-a） | 完成 | 2026-12-06 |
| 第 2 段：`@layer`（Cascade Layers、TreeScope 層序合併、`@keyframes` 與 CSSOM）（2A-a） | 完成 | 2026-12-06 |
| 第 3 段：CSS Nesting、`CSSNestedDeclarations`、`CSSStyleRule : CSSGroupingRule` 與 DevTools／WPT 整合 | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `revert`、`revert-layer` 與 `all` shorthand 解析、CSSOM 序列化、`removeProperty("all")`、`CSS.supports` 與零膨脹結構（`CssPropertyValueSet` 32 B、`CascadePriority` 24 B、`CachedBlock` 16 B） | `css` 單元測試（`revert_flags_and_all_shorthand_cssom`、`declaration_types_stay_compact`、編譯期 `size_of` 斷言）與 WPT `css/cssom/`、`css/css-cascade/parsing/all-*.html`、`css/css-backgrounds/parsing/`、`css/css-text/parsing/`、`css/css-transforms/parsing/`、`css/css-ui/parsing/` |
| Cascade 回退（UA／presentational hints／author normal／`@layer`／inline `style`／`!important`／`@keyframes`／Shadow DOM `:host` 與 `::slotted()`）、自訂屬性 `var()` fallback 回退與循環偵測、`::selection` highlight、`MatchedPropertiesCache`（full＋partial hit 與 `(layer, tree)` 鍵值）及 4-thread 平行等價 | `style_resolver` 單元測試（`revert_and_revert_layer_across_origins_layers_inline_animation_and_hints`、`revert_custom_properties_font_size_var_cycles_and_all_shorthand`、`highlight_revert_and_mpc_layer_tree_and_partial_hit_rollback`）、`style` 整合測試（`crates/style/tests/it/revert.rs`）與 WPT `css/css-cascade/`（25 份新納入測項）、`css/css-variables/`、`css/css-pseudo/selection-background-color-revert.html`、`css/css-ui/appearance-revert-001.tentative.html`、`web-animations/interfaces/KeyframeEffect/copy-constructor-revert-layer.html` |
| `@layer` 解析與序列化（`LayerName`、`LayerBlockRule`、`LayerStatementRule`、無空白／註解 dotted 層名驗證、URL 解析、`insertRule` 省略結尾 `;`）與 `CascadeLayerTree`／`CascadeLayerMap`（匿名層唯一性、DFS 後序層序、`UNLAYERED_LAYER`、`ActiveRule` 維持 16 B） | `css` 單元測試（`layer_parsing_serialization_validation_and_urls`、`empty_when_no_layers_and_post_order_across_sheets`、`conditional_layers_and_keyframes_per_local_layer`、編譯期 `size_of` 斷言）與 WPT `css/css-cascade/parsing/layer.html`、`layer-rule-invalid-name.html`、`layer-namespace-sandwich-crash.html`、`layer-statement-copy-crash.html` |
| TreeScope 層序串接（`ScopedIndex` 共享不可變 `PinnedRuleIndex`、大型 `@layer` 樣式表 `is_large_rule_list` 快取、`@keyframes` 跨層覆寫、`!important` 反轉、inline `style`、presentational hints、`revert-layer`、`::marker`、`::selection`、Shadow DOM 隔離／`:host`／`::slotted()`、重複 adopt `[a, b, a]`、保守失效與命名層細粒度失效、`@media` 動態重排與 4-thread 平行等價） | `style` 單元測試（`layer_invalidation_distinguishes_statement_anonymous_and_named`）、`style` 整合測試（`crates/style/tests/it/layers.rs`）與 WPT `css/css-cascade/`（30 份新納入測項）、`css/css-variables/revert-layer-in-fallback.html` |
| `CSSLayerBlockRule : CSSGroupingRule`、`CSSLayerStatementRule : CSSRule`（`type === 0`、`name`、`nameList` 複用 `FrozenStrings` 維持同物件不變量、巢狀 `insertRule`/`deleteRule`）與 DevTools `css::inspector`／`css_agent` 索引對齊與 source range 追蹤 | `css` 單元測試（`layer_rules_are_found_where_they_are`）、`dom_api`／`dom_wasm` 介面表測試、`dom_js` 整合測試（`layer_rules`）、`shell` DevTools 整合測試（`matched_rules_and_keyframes_inside_layers_keep_source_ranges`）與 WPT `css/css-cascade/idlharness.html`、`layer-cssom-order-reverse.html`、`css/cssom/CSSRule-type.html`、`css/cssom/change-rule-with-layers-crash.html` |

## 做過的檢查

### 2026-12-06（第 2 段完成）

- **Mutation test**（`python3 scripts/test.py mutate rfcs/0163-cascade-layers-and-nesting/stage2-mutants.toml`）：30 個 mutant 全數抓到（30/30 caught），並已確認所有實作檔案還原；前兩輪抓出 `::marker` 單執行緒與平行測試未測同權重反序而補強斷言，整合測試亦先發現 `group_sheets` 僅看頂層 `rules().len()` 使大型 `@layer` 樣式表無法進入 `large_indexes` 快取的 bug，已改以 `is_large_rule_list` 遞迴計數修正。
- **Targeted WPT**（`python3 scripts/test.py wpt --no-build --processes 8 css/css-cascade/ css/cssom/ css/css-variables/ css/css-transitions/starting-style-name-defining-rules.html web-animations/interfaces/KeyframeEffect/copy-constructor-revert-layer.html`）：610 項測試、6,106 項檢查（5,496 subtests、610 tests），`Expected results: 6082, Skipped: 24, Unexpected results: 0 (OK)`；新納入 30 份 `css/css-cascade/` 測項（28 份全數通過，`idlharness.html` 與 `layer-cssom-order-reverse.html` 因尚未支援 `@font-face`／`@import`／`@scope` 附 `.ini`），刪除 1 份既有 `.ini`（`revert-layer-in-fallback.html.ini`）、縮減 1 份（`CSSRule-type.html.ini`），共 6 項既有失敗轉為通過，另更新 5 份 `css/css-variables/*.ini` 過期註解。略過 `layer-rules-cssom.html`（缺 `CSSImportRule` 且 `@import` load 逾時）與 `layer-media-query.html`（含 `@import` 與既有 `iframe.width` 同步 layout 限制）。
- **Workspace 測試**（`cargo test --workspace --no-fail-fast -- --quiet`）：63 suites，6,233 passed, 1 failed, 1 ignored；唯一失敗為 `shell` 的 `webdriver::frames_of_another_site_are_worked_in`（`webdriver.rs:849` 回傳 `400 element not interactable: the element isn't in view`）。該測試僅使用跨站 `iframe` 與行內 `style`、未涉及 `@layer` 或 CSSOM；單獨執行 3 次皆通過，於同一個 `it` 程序中接在其他 `webdriver::` 測試（含 `webdriver::frames_ -- --test-threads=1`）後會重現，屬與本段無關的跨 process `iframe` WebDriver 時序問題。
- **格式與 Lint**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 全數通過。
- **Sanity 檢查**：`scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）全數通過。

### 2026-12-06（第 1 段完成）

- **Mutation test**（`python3 scripts/test.py mutate rfcs/0163-cascade-layers-and-nesting/stage1-mutants.toml`）：35 個 mutant 全數抓到（35/35 caught），並已確認所有實作檔案還原；過程中抓出 `all_shorthand_value` 漏測含額外自訂屬性時的計數檢查與 `compute_element_variables` 同層非 `var()` 自訂屬性誤提前 finalize 隱藏較早層宣告的真實邊界 bug，均已修正並補齊測試與 mutant。
- **Targeted WPT**（`python3 scripts/test.py wpt --no-build --processes 8 css/css-cascade/ css/cssom/ css/css-variables/ ...`）：583 項測試、5,700 項檢查（含 25 份新納入之 `css/css-cascade/` 測項，其中 `all-prop-revert-noop.html` 含 8 chunks），`Expected results: 5676, Skipped: 24, Unexpected results: 0 (OK)`；10 份既有 `.ini` 全數轉綠刪除、7 份縮減（共 47 項既有失敗轉為通過）。
- **Workspace 測試**（`cargo test --workspace`）：63 suites，6,220 passed, 0 failed, 1 ignored。
- **格式與 Lint**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 全數通過。
- **Sanity 檢查**：`scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）全數通過。
