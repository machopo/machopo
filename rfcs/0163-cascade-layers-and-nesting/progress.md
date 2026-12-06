# RFC 0163 的進度：CSS `@layer`、`revert`／`revert-layer` 與 CSS Nesting

開始日期：2026-12-06
完成日期：2026-12-06（macOS 26.7.3，Apple Silicon / arm64，`rustc 1.99.0`）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`revert`、`revert-layer`（含 `all` shorthand）與 `cascade.rs` 回退機制（1A-a、1B-a） | 完成 | 2026-12-06 |
| 第 2 段：`@layer`（Cascade Layers、TreeScope 層序合併、`@keyframes` 與 CSSOM）（2A-a） | 完成 | 2026-12-06 |
| 第 3 段：CSS Nesting、`CSSNestedDeclarations`、`CSSStyleRule : CSSGroupingRule` 與 DevTools／WPT 整合（3A-a、3B-a） | 完成 | 2026-12-06 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `revert`／`revert-layer` 與 `all` shorthand | `CssWideKeyword::{Revert, RevertLayer}`、`Shorthand::All`（依 CSS Logical Properties 1 § 1 展開除 `Direction`/`UnicodeBidi` 外的全部 `LonghandId`，邏輯在前、物理在後）、`removeProperty("all")`、`css_text`/`all_shorthand_value` 單趟 O(N) 合併序列化（含 O(1) 長度閘門）、`CSS.supports`、`CssPropertyValueSet` `u16` flags（`FLAG_NORMAL_REVERT`／`FLAG_IMPORTANT_REVERT`，32 B）；高到低單趟惰性 `RevertCutoffs` 回退（UA／獨立 `LEVEL_PRESENTATIONAL_HINTS`／author normal／`@layer`／inline `style`／`!important`／`@keyframes`／Shadow DOM `:host` 與 `::slotted()`）、`font-size` 回退、自訂屬性分層候選鏈（`var()` 展開與循環偵測）、`::selection` highlight、`MatchedPropertiesCache`（full＋partial hit 與 `(layer, tree)` 鍵值）及 4-thread 平行等價 | `css` 單元測試（`revert_flags_and_all_shorthand_cssom`、`declaration_types_stay_compact`、編譯期 `size_of` 斷言）、`style_resolver` 單元測試（`revert_and_revert_layer_across_origins_layers_inline_animation_and_hints`、`revert_custom_properties_font_size_var_cycles_and_all_shorthand`、`highlight_revert_and_mpc_layer_tree_and_partial_hit_rollback`）、`style` 整合測試（`crates/style/tests/it/revert.rs`）與 WPT `css/css-cascade/`（25 份 revert／`all`／hints 測項）、`css/cssom/`、`css/css-variables/`、`css/css-backgrounds/parsing/`、`css/css-text/parsing/`、`css/css-transforms/parsing/`、`css/css-ui/`、`css/css-pseudo/selection-background-color-revert.html`、`web-animations/interfaces/KeyframeEffect/copy-constructor-revert-layer.html` |
| `@layer` 與 TreeScope 層序合併 | `LayerName`、`LayerBlockRule`、`LayerStatementRule`（無空白／註解 dotted 層名驗證、URL 解析、`insertRule` 省略結尾 `;`）；`RuleSet` 局部 `CascadeLayerTree`（無效 `@media`/`@supports` 內不註冊、匿名層唯一性、DFS 後序層序、`UNLAYERED_LAYER = u16::MAX`、`@keyframes` 依 `(name, local_layer)` 保留最後一條）；`ScopedIndex` 共享不可變 `PinnedRuleIndex`、TreeScope `CascadeLayerMap` 跨表合併與 `Option<Arc<[u16]>>` 映射（無層為 `None`）、`is_large_rule_list` 遞迴計數、`!important` 反轉、inline `style` 與 presentational hints 排序、Shadow DOM 隔離與重複 adopt `[a, b, a]`、層序變動保守退回 `Everything` 與命名層內細粒度失效、`@media` 動態重排與 4-thread 平行等價 | `css` 單元測試（`layer_parsing_serialization_validation_and_urls`、`empty_when_no_layers_and_post_order_across_sheets`、`conditional_layers_and_keyframes_per_local_layer`）、`style` 單元測試（`layer_invalidation_distinguishes_statement_anonymous_and_named`）、`style` 整合測試（`crates/style/tests/it/layers.rs`）與 WPT `css/css-cascade/`（30 份 layer 測項）、`css/css-variables/revert-layer-in-fallback.html`、`css/cssom/change-rule-with-layers-crash.html` |
| CSS Nesting 與單分支 `:is()` 分桶 | `parse_parent_selector()` 與 `ParseRelative::ForNesting`（頂層 `&` 退化為 `:scope` 且 specificity 為 0、相對／隱式巢狀保留顯式 `&`、`@supports selector(...)` 維持 `ParseRelative::No`）、`NestedBodyParser`（交易式回溯、`CSSNestedDeclarations` 連續裸宣告分組與清空保留、拒絕巢狀 `@layer` statement 與 `@keyframes`）、巢狀 `insertRule`（含裸宣告與 `HierarchyRequestError`）與 CSSOM 兩空白多行序列化；`RuleSet` 展平（`StyleRule` 走 `replace_parent_selector`、`CSSNestedDeclarations` 保留外層原始 selector list／各別 specificity／`::before`）、`ActiveRule`/`BlockSource::Rule`/`CachedBlock` 改持 `Arc<CssPropertyValueSet>`（維持 16 B）、冷路徑平行 `origins` 與稀疏 `expanded_selectors`（無 Nesting 0 配置）；`RuleIndex` 單分支 `:is()`/`:where()` 遞迴提取桶鍵並停用跨界 `SkipKey`、含 subject `:host` 同步入 `host` 桶、失效遞迴與 4-thread 平行等價 | `css` 單元測試（`nesting_parsing_serialization_insert_rule_and_urls`、`nested_rules_and_declarations_flattening_and_zero_overhead`）、`style` 單元測試（`single_branch_is_buckets_nested_selectors`）、`style` 整合測試（`crates/style/tests/it/nesting.rs`，4 項）與 WPT `css/css-nesting/`（整目錄 47 份，45 份全綠）、`css/css-variables/variable-css-wide-keywords*.html`、`css/css-display/display-contents-pseudo-click-target.html` |
| CSSOM 介面與 URL 同步 | `CSSLayerBlockRule : CSSGroupingRule`（`name`）、`CSSLayerStatementRule : CSSRule`（`nameList` 複用 `FrozenStrings` 維持同物件不變量）、`CSSStyleRule : CSSGroupingRule`、`CSSNestedDeclarations : CSSRule`（`style` 重用 `[PutForwards=cssText]`），三項新介面 `type === 0`；巢狀 `selectorText` setter 走 `ParseRelative::ForNesting`；`insert_rule` 與 `set_rule_block` 預先解析 `url()` 保住 COW `Arc::ptr_eq` | `dom_api`／`dom_wasm` 介面表測試、`dom_js` 整合測試（`layer_rules`、`nesting_cssom_and_url_arc_sync`）與 WPT `css/css-cascade/idlharness.html`、`layer-cssom-order-reverse.html`、`css/cssom/`（`idlharness.html`、`CSSRule-type.html`、`CSSGroupingRule-insertRule.html`、`cssstyledeclaration-nested.html`、`grouping-rule-no-nested-declarations.html`） |
| DevTools `inspector`／`css_agent` | `css::inspector` 與 `css_agent` 走入 `LayerBlock`、`Style` 子規則與 `NestedDeclarations`；`StyleRule` 前導 `block` range 止於首條保留子規則、略過被丟棄巢狀規則（保留含 `{` 之合法自訂屬性）、`NestedDeclarations` 沿用外層 `selectorList` 與獨立 `block` range 並輸出解析後屬性 | `css` 單元測試（`layer_rules_are_found_where_they_are`、`nested_rules_and_declarations_keep_index_parity_and_ranges`）與 `shell` DevTools 整合測試（`matched_rules_and_keyframes_inside_layers_keep_source_ranges`、`matched_nested_rules_and_declarations_keep_source_ranges`） |

## 做過的檢查

以下均於 2026-12-06 在 macOS 26.7.3（Apple Silicon / arm64，`rust-toolchain.toml` 釘住之 `rustc 1.99.0`）執行：

- **核心結構大小不變式（編譯期斷言鎖定，全程零膨脹）**：`CssPropertyValueSet` 32 B（`flags: u8 → u16`）、`CascadePriority` 24 B（新增 `layer: u16`）、`ActiveRule` 16 B（`Arc<CssPropertyValueSet>` + `local_layer: u16`）、`CachedBlock` 16 B（`Arc<CssPropertyValueSet>` + `layer: u16`）、`HotEntry` 24 B / `ColdEntry` 20 B。
- **Mutation test（合計 100 / 100 抓到，100%，0 missed、0 build failed、0 等價，原檔均已還原；3 份 spec 於完成時依規範刪除，留存於 git 歷史至 `8b406bea`）**：
  - `stage1-mutants.toml`：**35 / 35**（抓出並修正 `all_shorthand_value` 含額外自訂屬性時計數漏判，以及 `compute_element_variables` 同層非 `var()` 自訂屬性誤提前 finalize 隱藏較早層宣告兩個真實邊界 bug）。
  - `stage2-mutants.toml`：**30 / 30**（前兩輪補強 `::marker` 單執行緒與平行同權重反序斷言後全數抓到）。
  - `stage3-mutants.toml`：**35 / 35**（首輪 28/35，補強顯式 `&`、無前導 `url()` 的子規則遞迴、非繼承 `padding-top` 失效、`outer.block` 排除子規則與 `:bad-sel {}`、直接查驗 `StyleSheetContents` `Arc::ptr_eq` 與 DevTools 解析後 `cssProperties` 斷言後第 2 輪 35/35；隨後僅於 `crates/css/src/rule_set.rs` 套用兩筆 clippy 風格微調 `collapsible_match`／`clone_on_copy`）。
- **實作期間抓到並修正的真實問題**：
  - 將 presentational hints 獨立為 `CascadePriority::LEVEL_PRESENTATIONAL_HINTS`（介於 UA normal 與所有 Author 規則之間），確保 Shadow DOM `:host` 勝過 hints 且 `revert`／`revert-layer` 回退語意精確。
  - `group_sheets` 原僅看頂層 `rules().len()`，使大型 `@layer`／巢狀樣式表無法進入 `large_indexes` 快取，已改以 `is_large_rule_list` 遞迴計數修正。
  - `StyleSheetContents::with_rules` 原於寫入後才呼叫 `resolve_rule_urls`，會替換祖先 `Arc` 導致已快取之 `dom::CssRule` 失配 `Arc::ptr_eq`；已改於 `dom_api` 的 `insert_rule` 與 `set_rule_block` 寫入樹前先解析 `url()`。
- **Targeted WPT（累計新納入 102 份測項、刪除 16 份全綠 `.ini`、共 67 項既有失敗轉綠）**：
  - 新納入 `css/css-cascade/` **55 份**（第 1 段 25 份 revert／`all`／hints、第 2 段 30 份 layer；53 份全綠，僅 `idlharness.html` 與 `layer-cssom-order-reverse.html` 因尚未支援 `@font-face`／`@import`／`@scope` 附 `.ini`；略過依賴 `@import` 的 `layer-rules-cssom.html` 與 `layer-media-query.html`）與整目錄 `css/css-nesting/` **47 份**（含 17 份 reftest 與 6 份 crashtest；45 份全綠、167/173 checks 通過，僅 `set-selector-text.html` 的 2 項 `@container`/`@scope` 與 `nesting-revert-rule.html` 的 4 項 `revert-rule` 附 `.ini`）。
  - 既有 `.ini` 刪除 16 份（第 1 段 10 份、第 2 段 1 份、第 3 段 5 份）、縮減／更新註解 12 份，合計 67 項既有失敗轉為通過（47 + 6 + 14）。
  - 最終第 3 段回歸執行（`python3 scripts/test.py wpt --no-build --processes 8`）：
    - `css/css-nesting/ css/cssom/ css/css-variables/ css/css-display/display-contents-pseudo-click-target.html css/css-cascade/`：656 項測試、6,275 項檢查（5,619 subtests、656 tests），`Expected: 6251, Skipped: 24, Unexpected: 0 (OK)`。
    - `css/selectors/ css/css-conditional/ css/css-pseudo/`：401 項測試、2,544 項檢查（2,143 subtests、401 tests），`Expected: 2544, Unexpected: 0 (OK)`。
- **Workspace 測試（`cargo test --workspace --no-fail-fast -- --quiet`）**：
  - 第 1 段：`63 suites, 6,220 passed, 0 failed, 1 ignored`。
  - 第 2 段：`63 suites, 6,233 passed, 1 failed, 1 ignored`。
  - 第 3 段（rebase 前）：`63 suites, 6,243 passed, 1 failed, 1 ignored`；rebase 至 `main`（`be5ee5db`）後最終重跑：`63 suites, 6,347 passed, 1 failed, 1 ignored`（全部新增單元與整合測試皆通過）。唯一失敗為與本 RFC 無關之 `shell` `webdriver::frames_of_another_site_are_worked_in`（`crates/shell/tests/it/webdriver.rs:849` 回傳 `400 element not interactable: the element isn't in view`）：該測項僅使用跨站 `iframe` 與行內 `style`、未涉及 `@layer`／CSSOM／Nesting；單獨執行 3/3 次通過，於同一個 `it` 程序中接在其他 `webdriver::` 測試（含 `webdriver::frames_ -- --test-threads=1`）後會重現，屬既有的跨 process `iframe` WebDriver 時序問題。
- **格式、Lint 與 Sanity**：
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 全數通過，零警告。
  - `python3 scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）全數通過。
- **後續 CI**：整套 `wpt`、`wdspec`、`reftest`、`scenarios` 由每日 CI 執行（本 RFC 未更動 GC `unsafe` 邊界或視窗平台層）。
