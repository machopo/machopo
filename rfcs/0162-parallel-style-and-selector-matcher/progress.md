# RFC 0162 的進度：統一 Bytecode Selector Matcher、Style 膠合層瘦身與按需 `FlatTree` 平行 Style 引擎

開始日期：2026-12-06

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：Walk／Cascade／動畫膠合層止血與低開銷 `recalc_style`（1A-a、1B-a） | 完成 | 2026-12-06 |
| 第 2 段：統一純 Safe Rust Bytecode Selector Matcher 與 `Walk::matching`／桶收集瘦身 | 待開始 | |
| 第 3 段：`SelectorQuery` 全面加速 | 待開始 | |
| 第 4 段：`Sync` 底座、實例擁有 `StylePool` 與 Pass 1／Pass 2 解耦 | 待開始 | |
| 第 5 段：按需輕量 `FlatTree`（SoA）＋ `rayon` 多核平行 Style ＋ 並發 L1/L2 雙表 MPC | 待開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 第 1 段：`Node::more` 三個節點快路徑位元（`HAS_ANIMATIONS`、`HAS_PSEUDO_ANIMATIONS`、`CHILD_HAS_EXPLICIT_INHERITANCE`，維持 `Node` 56 bytes）與 `dom` 零配置快路徑（`removed_since_styled`、`keep_detached_animations`、`forget_removed`、`clear_style_flags`、`shadow_pseudo_id`、`has_own_blocking_wheel_listener`、`is_slot`） | `dom::it::style::node_more_animation_and_explicit_inheritance_flags`、`dom::it::events::wheel_listeners_are_counted_and_block`、`dom::it::ua_shadow::*` 與 `stage1-mutants.toml` |
| 第 1 段：`StyleRecalcRoot`（`DocumentData::style_recalc_root` LCA 追蹤、保守退回、批次 DOM 異動跳過重複 LCA 與直系兄弟 `siblings_changed_under` 零祖先走訪快路徑，以及 `StyleEngine::try_recalc_from_root` 局部起動＋兄弟傳播＋debug 全樹清零驗證 `assert_tree_style_clean`） | `dom::it::style::style_recalc_root_tracks_lca_and_conservative_fallbacks`、`dom::it::style::style_recalc_root_bulk_mutations_siblings_and_animation_only_removal`、`style::it::recalc::style_recalc_root_*`、`style::it::animations::transition_all_unchanged_style_skips_animation_state_and_tick_uses_recalc_root` 與 `stage1-mutants.toml` |
| 第 1 段：`transition: all` 編譯期常數物理可動畫表（`PHYSICAL_ANIMATABLE_TABLE`）＋ 單一／多筆具名 `transition-property` 零配置堆疊快路徑（`for_each_longhand_of`、`matching_transitions` 線性去重與惰性 `milliseconds` 堆疊緩衝）＋ `ComputedStyle` 群組 `Arc::ptr_eq` 跳過（`diff_groups`／`style_group` `#[inline]`）、`animation_style::may_start_change` `diff_groups` 早退、純 transition 堆疊快路徑與 `CssAnimations::style_change` 空清單早退 | `css::properties::tests::*`、`css::interpolate::tests::*`、`animation::timing::tests::*`、`style_resolver::animation_style::tests::*`、`animation::it::transitions::*`、`style::it::animations::*` 與 `stage1-mutants.toml` |
| 第 1 段：`Walk::children_direct`、葉／單一非元素子節點跳過 `StyleBloom::push`/`pop`、`CHILD_HAS_EXPLICIT_INHERITANCE` 懶清除、文件層級活躍動畫旗標與 `Walk::url_context` 借用 | `style::it::recalc::explicit_inheritance_bit_propagates_and_clears_lazily`、`style::it::recalc::leaf_and_single_text_child_elements_clear_text_flags_and_skip_bloom`、`style::it::animations::animated_child_updates_while_non_animated_sibling_stays_fast` 與 `stage1-mutants.toml` |

## 做過的檢查

### 2026-12-06（第 1 段）

- **Mutation test**（`python3 scripts/test.py mutate rfcs/0162-parallel-style-and-selector-matcher/stage1-mutants.toml`）：
  - 首輪 48 條（涵蓋 `css`、`animation`、`style_resolver`、`dom`、`style` 全部新位元、快路徑與 `StyleRecalcRoot` 規則）：45 條抓到、3 條未抓到（`transition: all` 已完成 transition 在 `before != after` 擋重啟、`sync_animation_flags` 於 target 清空但 `moved_on` 仍為真、`try_recalc_from_root` 兄弟傳播原本被同 stylesheet 的 `:nth-last-child(2 of .hit)` 第二輪走訪遮蔽）。補齊 3 項測試後重跑 3/3 抓到；另將 `physical_animatable_all` 由 `LazyLock` 改為純編譯期 `const` 陣列（符合 `sanity.py boundary`）後重跑該條 1/1 抓到。總計 **48/48（100%）抓到，0 漏、0 等價**。
- **靜態檢查與格式**：
  - `python3 scripts/sanity.py deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`（540 docs）全部通過。
  - `cargo fmt --check` 通過。
  - `cargo clippy --workspace --all-targets -- -D warnings` 通過（0 警告）。
- **測試**：
  - `cargo test --workspace`：63 個 suite、6,173 passed、0 failed、1 ignored（既有）。
  - `python3 scripts/test.py reftest --processes 6 cascade invalidation shadow generated`：33/33 通過、0 非預期。
  - `python3 scripts/test.py wpt --no-build --processes 6 css/css-transitions css/css-animations css/css-shadow css/selectors/invalidation`：5,673 checks（565 tests / 5,108 subtests；expected 5,625、skipped 48）、0 非預期。

### 2026-12-06（第 1 段效能微調與 Speedometer 3.1 A/B 實測）

- **首輪量測與 `--sample` 剖面**：
  - 初版第 1 段（`5c895195`）對照 `main`（`af82e6f4`）Speedometer 3.1（3 runs 交錯、10 iters、Apple M4、AC 電源）：20 suite geomean `0.993`（−0.7%）；`NewsSite-Nuxt` −4.9%、`NewsSite-Next` −3.5%，但 `TodoMVC-jQuery` +1.2%（`+0.94 ms/iter` 落在 `replace_all` 批次增刪重複呼叫 `update_style_recalc_root`／`siblings_changed`）、`TodoMVC-JavaScript-ES5` +2.4%、`TodoMVC-JavaScript-ES6-Webpack-Complex-DOM` +1.7%，且 `NewsSite-Nuxt` 的具名 `transition-property` 清單仍因 `longhands_of` 與 4 KiB `at` 表配置花費 `0.94 ms/iter`。
- **兩項針對性修正**：
  1. `dom`：`OWN_DIRTY_STYLE_MASK` 配合 `mark_style`／`mark_ancestors` 早退、`update_style_recalc_root` 提早檢查 `ptr_eq`、一般父節點 `siblings_changed_under` 直接標記兄弟並免祖先走訪與 LCA 更新，`removed_connected` 以 `maybe_recalc_root` 閘門避免對無樣式／無動畫節點查 `DocumentData`。
  2. `css`／`animation`／`style_resolver`：新增零配置 `for_each_longhand_of`、`#[inline]` `diff_groups`/`style_group`、`milliseconds` 64-byte 堆疊緩衝與 `0.0` 早退、`ElementAnimations::style_change` 全面零配置單筆與 ≤16 筆具名 `transition-property` 堆疊快路徑、`matching_transitions` ≤16 筆線性去重、以及 `animation_style::style_change` 純 transition 堆疊早退與 `may_start_change` 改用 `diff_groups`。
- **微調後驗證**：
  - **Mutation test**（`rfcs/0162-parallel-style-and-selector-matcher/stage1-mutants.toml`）：擴充至 **61/61（100%）抓到，0 漏、0 等價**（首輪補上 `transition: all` 正 duration 等量負 delay 與 shadow host 跨 `<slot>` 移除兄弟兩個測試缺口後重跑全抓）。
  - **靜態檢查與格式**：`sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 540 docs）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 全過。
  - **單元／整合測試**：受影響 5 個 crate（`dom`、`css`、`animation`、`style_resolver`、`style`）全部 1,048 筆通過；`cargo test --workspace` 於高並發 `shell` 出現 1 筆既有跨站 iframe 時序 flake（`webdriver::frames_of_another_site_are_worked_in`），單獨連跑 3/3 通過。
- **Speedometer 3.1 A/B 重測**（`caffeinate -i python3 scripts/bench.py speedometer --against main`，3 runs 交錯、10 iters、Apple M4、AC 電源，對照 `main` `af82e6f4`）：
  - **20 suite geomean：`0.985`（−1.5%）**；全 20 項無退步（17 項進步、3 項持平於 `+0.0%`–`+0.2%`），峰值記憶體 −2.2% 至 +2.4%。
  - 主要改善：`NewsSite-Nuxt` −4.3%（41.9 → 40.1 ms）、`TodoMVC-Vue` −3.5%（14.3 → 13.8 ms）、`TodoMVC-Svelte-Complex-DOM` −3.3%、`TodoMVC-Preact-Complex-DOM` −3.1%、`TodoMVC-React-Redux` −2.8%、`NewsSite-Next` −2.5%（46.8 → 45.7 ms）、`React-Stockcharts-SVG` −1.8%、`TodoMVC-JavaScript-ES6-Webpack-Complex-DOM` −1.1%（由 +1.7% 翻正）、`TodoMVC-JavaScript-ES5` −0.9%（由 +2.4% 翻正）、`Perf-Dashboard` −0.7%（由 +0.5% 翻正）、`TodoMVC-jQuery` +0.1%（由 +1.2% 歸零）、`Editor-CodeMirror` +0.0%（由 +2.5% 歸零）。
