# RFC 0163 的進度：CSS `@layer`、`revert`／`revert-layer` 與 CSS Nesting

開始日期：2026-12-06

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`revert`、`revert-layer`（含 `all` shorthand）與 `cascade.rs` 回退機制（1A-a、1B-a） | 完成 | 2026-12-06 |
| 第 2 段：`@layer`（Cascade Layers、TreeScope 層序合併、`@keyframes` 與 CSSOM） | 待開始 | |
| 第 3 段：CSS Nesting、`CSSNestedDeclarations`、`CSSStyleRule : CSSGroupingRule` 與 DevTools／WPT 整合 | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `revert`、`revert-layer` 與 `all` shorthand 解析、CSSOM 序列化、`removeProperty("all")`、`CSS.supports` 與零膨脹結構（`CssPropertyValueSet` 32 B、`CascadePriority` 24 B、`CachedBlock` 16 B） | `css` 單元測試（`revert_flags_and_all_shorthand_cssom`、`declaration_types_stay_compact`、編譯期 `size_of` 斷言）與 WPT `css/cssom/`、`css/css-cascade/parsing/all-*.html`、`css/css-backgrounds/parsing/`、`css/css-text/parsing/`、`css/css-transforms/parsing/`、`css/css-ui/parsing/` |
| Cascade 回退（UA／presentational hints／author normal／`@layer`／inline `style`／`!important`／`@keyframes`／Shadow DOM `:host` 與 `::slotted()`）、自訂屬性 `var()` fallback 回退與循環偵測、`::selection` highlight、`MatchedPropertiesCache`（full＋partial hit 與 `(layer, tree)` 鍵值）及 4-thread 平行等價 | `style_resolver` 單元測試（`revert_and_revert_layer_across_origins_layers_inline_animation_and_hints`、`revert_custom_properties_font_size_var_cycles_and_all_shorthand`、`highlight_revert_and_mpc_layer_tree_and_partial_hit_rollback`）、`style` 整合測試（`crates/style/tests/it/revert.rs`）與 WPT `css/css-cascade/`（25 份新納入測項）、`css/css-variables/`、`css/css-pseudo/selection-background-color-revert.html`、`css/css-ui/appearance-revert-001.tentative.html`、`web-animations/interfaces/KeyframeEffect/copy-constructor-revert-layer.html` |

## 做過的檢查

### 2026-12-06（第 1 段完成）

- **Mutation test**（`python3 scripts/test.py mutate rfcs/0163-cascade-layers-and-nesting/stage1-mutants.toml`）：35 個 mutant 全數抓到（35/35 caught），並已確認所有實作檔案還原；過程中抓出 `all_shorthand_value` 漏測含額外自訂屬性時的計數檢查與 `compute_element_variables` 同層非 `var()` 自訂屬性誤提前 finalize 隱藏較早層宣告的真實邊界 bug，均已修正並補齊測試與 mutant。
- **Targeted WPT**（`python3 scripts/test.py wpt --no-build --processes 8 css/css-cascade/ css/cssom/ css/css-variables/ ...`）：583 項測試、5,700 項檢查（含 25 份新納入之 `css/css-cascade/` 測項，其中 `all-prop-revert-noop.html` 含 8 chunks），`Expected results: 5676, Skipped: 24, Unexpected results: 0 (OK)`；10 份既有 `.ini` 全數轉綠刪除、7 份縮減（共 47 項既有失敗轉為通過）。
- **Workspace 測試**（`cargo test --workspace`）：63 suites，6,220 passed, 0 failed, 1 ignored。
- **格式與 Lint**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 全數通過。
- **Sanity 檢查**：`scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）全數通過。
