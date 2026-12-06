# RFC 0162 的進度：統一 Bytecode Selector Matcher、Style 膠合層瘦身與按需 `FlatTree` 平行 Style 引擎

開始日期：2026-12-06

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：Walk／Cascade／動畫膠合層止血與低開銷 `recalc_style`（1A-a、1B-a） | 完成 | 2026-12-06 |
| 第 2 段：統一純 Safe Rust Bytecode Selector Matcher 與 `Walk::matching`／桶收集瘦身（2A-a、2B-a） | 完成 | 2026-12-06 |
| 第 3 段：`SelectorQuery` 全面加速（3A-a） | 完成 | 2026-12-06 |
| 第 4 段：`Sync` 底座、實例擁有 `StylePool` 與 Pass 1／Pass 2 解耦（4A-a、4B-a） | 完成 | 2026-12-06 |
| 第 5 段：按需輕量 `FlatTree`（SoA）＋ `rayon` 多核平行 Style ＋ 並發 L1/L2 雙表 MPC（5A-a） | 完成 | 2026-12-06 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 第 1 段：`Node::more` 三個節點快路徑位元（`HAS_ANIMATIONS`、`HAS_PSEUDO_ANIMATIONS`、`CHILD_HAS_EXPLICIT_INHERITANCE`，維持 `Node` 56 bytes）與 `dom` 零配置快路徑（`removed_since_styled`、`keep_detached_animations`、`forget_removed`、`clear_style_flags`、`shadow_pseudo_id`、`has_own_blocking_wheel_listener`、`is_slot`） | `dom::it::style::node_more_animation_and_explicit_inheritance_flags`、`dom::it::events::wheel_listeners_are_counted_and_block`、`dom::it::ua_shadow::*` 與 `stage1-mutants.toml` |
| 第 1 段：`StyleRecalcRoot`（`DocumentData::style_recalc_root` LCA 追蹤、保守退回、批次 DOM 異動跳過重複 LCA 與直系兄弟 `siblings_changed_under` 零祖先走訪快路徑，以及 `StyleEngine::try_recalc_from_root` 局部起動＋兄弟傳播＋debug 全樹清零驗證 `assert_tree_style_clean`） | `dom::it::style::style_recalc_root_tracks_lca_and_conservative_fallbacks`、`dom::it::style::style_recalc_root_bulk_mutations_siblings_and_animation_only_removal`、`style::it::recalc::style_recalc_root_*`、`style::it::animations::transition_all_unchanged_style_skips_animation_state_and_tick_uses_recalc_root` 與 `stage1-mutants.toml` |
| 第 1 段：`transition: all` 編譯期常數物理可動畫表（`PHYSICAL_ANIMATABLE_TABLE`）＋ 單一／多筆具名 `transition-property` 零配置堆疊快路徑（`for_each_longhand_of`、`matching_transitions` 線性去重與惰性 `milliseconds` 堆疊緩衝）＋ `ComputedStyle` 群組 `Arc::ptr_eq` 跳過（`diff_groups`／`style_group` `#[inline]`）、`animation_style::may_start_change` `diff_groups` 早退、純 transition 堆疊快路徑與 `CssAnimations::style_change` 空清單早退 | `css::properties::tests::*`、`css::interpolate::tests::*`、`animation::timing::tests::*`、`style_resolver::animation_style::tests::*`、`animation::it::transitions::*`、`style::it::animations::*` 與 `stage1-mutants.toml` |
| 第 1 段：`Walk::children_direct`、葉／單一非元素子節點跳過 `StyleBloom::push`/`pop`、`CHILD_HAS_EXPLICIT_INHERITANCE` 懶清除、文件層級活躍動畫旗標與 `Walk::url_context` 借用 | `style::it::recalc::explicit_inheritance_bit_propagates_and_clears_lazily`、`style::it::recalc::leaf_and_single_text_child_elements_clear_text_flags_and_skip_bloom`、`style::it::animations::animated_child_updates_while_non_animated_sibling_stays_fast` 與 `stage1-mutants.toml` |
| 第 2 段：統一純 Safe Rust Bytecode Selector Matcher（`style::matcher`：`MatchElement`/`MatchSink` trait、12-byte `Op`、`Send + Sync` `BytecodeStore`、全部 27 種 `Component` 與 24 種 `SimplePseudoClass`、interned 位址比對、quirks `:hover`/`:active`、DevTools 強制狀態、`:nth-*`/`of S` 與 `:has()` 跨 `RuleIndex` `store_addr` 隔離快取、無遞迴貪婪 `Descendant` 與深層回溯、`DomMatchElement`/`DomSink` 批次 subject `state_dependencies` 寫回）與 debug 逐筆交叉斷言 | `style::matcher::tests::*`、`style::it::matching::bytecode_*`、`fallback_selectors_for_testing() == 0` 與 `stage2-mutants.toml` |
| 第 2 段：`RuleIndex` 24-byte `HotEntry`／20-byte `ColdEntry` 冷熱分離、`attrs` 桶（`attr_bits`＋`has_attr_selectors` UA 三屬性快濾）、`marker`（延後至 `display: list-item`）與 `selection` 專桶、`:is()` 標籤聯集與 `:link`/`:any-link` 展開、頂層不可達 `:visited` 剪枝、`eval_covered` 全分支無 fallback、`SkipKey` 跳首指令與精確互斥 `COLD_MULTI_SELECTOR` | `style::rule_index::tests::*`（含 `ua_stylesheet_empties_other_and_uses_only_known_subject_attrs`）、`style::it::matching::*`、`style::it::explain::*` 與 `stage2-mutants.toml` |
| 第 3 段：`dom::Cx::has_class_without_alloc`（`CLASSES_STALE` 時只讀掃描 `class` 屬性與單 token interned 位址快路徑，免物化 `ClassList`）與 `SelectorQuery` 統一 Bytecode＋`NoopSink` 整合（單 compound 零配置走樹、`SmallVec` 多 compound 走樹、非元素跳過 `first_child`、`Compound` interned 位址比對、subject `list_bloom` 交集剪枝、`never_matches` O(1) 短路、quirks `#id` 修正與 `matches`/`closest` 快路徑） | `dom::it::style::has_class_without_alloc_avoids_materializing_stale_class_list`、`style::it::query::*`（`fallback_matches_for_testing() == 0`）與 `stage3-mutants.toml` |
| 第 4 段：純 Safe Rust `Sync` 底座（`dom::names::Arc<NameSnapshot>`、`PinnedRuleIndex { Arc<RuleIndex>, Rc<[DomString]> }`、`WholeElementPresentationCache` 改 `Box<str>`＋`SvgHintTable` 預建＋`get_readonly`、移除 `RefCell<MatchedPropertiesCache>` 與 MPC／`PresentationAttributeCache` 無鎖唯讀查詢＋L1/L2 `merge_from`）與實例擁有惰性 `StylePool`（8 MiB stack、`StyleWorker1..N`、`(cores * 3 / 4).clamp(1, 8)` 預設、`RendererFlags::num_style_threads` 與 `--num-style-threads`） | `dom::names::tests::name_snapshot_*`、`style_resolver::hints::tests::presentation_attribute_cache_readonly_*`、`style_resolver::cascade::tests::readonly_lookup_*`、`style::hints::tests::whole_element_cache_readonly_*`、`style::rule_index::tests::pinned_rule_index_*`、`style::pool::tests::*`、`shell` CLI 單元測試與 `stage4-mutants.toml` |
| 第 4 段：Pass 1（Invalidation）／Pass 2（Restyle）解耦（`Node::recalc: Cell<u8>` 維持 `size_of::<Node>() == 56`、`StyleFlags::LOCAL_STYLE_RECALC`、`clear_invalidation_flags`／`mark_style_recalc_local`／`mark_style_recalc_subtree`、`Walk::invalidate_*` 與 `Walk::restyle_*` 徹底移除尾端二次走樹、`<slot>` 含 `::slotted()` 規則時傳播分配元素、debug 唯讀 `verify` 與 `assert_tree_style_clean`） | `dom::it::style::local_recalc_*`、`style::it::recalc::pass1_pass2_decoupling_*`、`style::it::invalidation::*`、`style::it::shadow::*`、reftest（`cascade`/`invalidation`/`shadow`/`generated`）、WPT（`css/selectors/invalidation`、`css/css-shadow`）與 `stage4-mutants.toml` |
| 第 5 段：按需輕量 SoA `FlatTree`／`FlatTreeArena`（`dom::Cx::for_each_attribute_raw`/`has_any_attribute_fast` 避開非 `[style]` 序列化、ancestor context 前綴含 `Features::ancestor_positional`/`ancestor_sibling_or_type` 與 `<table>` 屬性、100% 純 safe Rust 零 TLS）＋ `rayon` DFS-preorder `split_at_mut`／`WORK_UNIT = 32` 兄弟批次與大子樹脊柱降層 ＋ 並發 L1/L2 快取（`cascade_blocks_l1_l2`、`extend_declarations_l1_l2`、`WholeElementPresentationCache::merge_from`）＋ Phase 3 確定性寫回、inline 委派與 debug `verify_parallel_styled` 逐元素交叉核對 | `dom::it::style::for_each_attribute_raw_skips_dirty_style_unless_requested`、`style_resolver::cascade::tests::cascade_blocks_l1_l2_*`、`style_resolver::hints::tests::presentation_attribute_cache_l1_l2_*`、`style::it::parallel::*`（8 組 4-thread vs single-thread 逐位元等價測試）、reftest（`cascade`/`invalidation`/`shadow`/`generated`）、WPT（`css/selectors`、`css/css-shadow`、`css/css-pseudo`、`css/css-transitions`、`svg`）與 `stage5-mutants.toml` |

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

### 2026-12-06（第 2 段：統一 Bytecode Selector Matcher 與 `RuleIndex` 瘦身）

- **實作摘要**：
  - 新增 `crates/style/src/matcher.rs`（純 safe Rust、`size_of::<Op>() == 12`、`BytecodeStore: Send + Sync`），覆蓋 machopo 全部 27 種 `selectors::parser::Component`（`LocalName`、`Class`、`ID`、namespace、全部屬性存在／運算子／大小寫規則、24 種 `SimplePseudoClass`、`:lang()`、`:dir()`、`:root`、`:empty`、`:scope`、`:nth-*`/`of S`、`:is()`/`:where()`/`:not()`、`:host`/`:host()`、`::slotted()`、UA shadow part、`::selection`、`:has()` 與全部 6 種 combinator），取代原本的 `EasySelector` 與熱路徑 `selectors::matching::matches_selector`（保留為 `linear` 測試、debug 逐筆交叉斷言與溢位惰性 fallback，平時不配置 `SelectorCaches`）。
  - `crates/style/src/selector.rs` 新增 `DomMatchElement`（16 bytes，標準 `#id` 與區分大小寫 `[attr=val]` 以 interned `DomString` 位址 O(1) 比對）與 `DomSink`（subject `state_dependencies` 累計於區域 `u16`，全部來源比對完成後一次 `flush()`）。
  - `crates/style/src/rule_index.rs` 改為 24-byte `HotEntry`＋20-byte `ColdEntry` 冷熱分離，新增 `attrs`（含 `attr_bits` 與 `has_attr_selectors`）、`marker` 與 `selection` 專桶、`:is()` 標籤聯集與 `:link`/`:any-link` 展開、頂層不可達 `:visited` 剪枝、`eval_covered`（涵蓋 quirks `#id` 與混寫重複 class，零 fallback）、`SkipKey` 首指令跳過與精確互斥 `COLD_MULTI_SELECTOR`；UA `html.css` 的 `other` 桶從 14 條縮為 3 條（對 HTML 元素僅剩 1 條 `:focus-visible`），無 author 屬性選擇器時只對 UA 已知 `{hidden, dir, type}` 計算屬性 bloom。
  - `crates/style/src/lib.rs` 將樹層 `::marker` 延後至 `style.display == Display::ListItem` 時才匹配（`explain()` 仍一併收集），並對 `eval_covered`、bytecode 執行、`HotEntry::matches_namespace` 與 `subject_bloom` 全面在 debug build 與 `selectors::matching::matches_selector` 逐筆交叉斷言。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0162-parallel-style-and-selector-matcher/stage2-mutants.toml`）：
  - 首輪 43 條抓到 36 條，揪出 4 項真實測試缺口（兩張小 `<style>` 被合併進同一個 `RuleIndex` 未實際測到 `store_addr` 隔離、quirks `#MyId.on` 缺負例與 `subject_bloom` 飽和測試、`Op::Child` 缺 `.a1 > .b1 > .c1 .d1` 深層回溯、`match_nth_inner` flags 需以 `invalidation::` 驗證）以及 1 條 parser 已保證不可達的 stateless pseudo 檢查（刪除死碼 `component_matches_for_stateless_pseudo_element` 並補上 `Op::Not` 與 `Op::SlotAssignment`）。補齊測試並修正 `mutually_exclusive` mutant 語法後重跑達成 **44/44（100%）抓到，0 漏、0 等價**。
- **靜態檢查與格式**：
  - `python3 scripts/sanity.py deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`（540 docs）全部通過。
  - `cargo fmt --check` 通過。
  - `cargo clippy --workspace --all-targets -- -D warnings` 通過（0 警告）。
- **測試**：
  - `cargo test -p style`：12 個單元測試＋596 個整合測試全部通過（所有非 linear 測試均驗證 `fallback_selectors_for_testing() == 0` 且 debug 逐筆交叉斷言零分歧）。
  - `cargo test --workspace`：63 個 suite、6,186 passed、0 failed、1 ignored（既有）。
  - `python3 scripts/test.py reftest --processes 6 cascade invalidation shadow generated`：33/33 通過、0 非預期。
  - `python3 scripts/test.py wpt --no-build --processes 6 css/selectors css/css-shadow css/css-pseudo`：1,295 checks（504 tests / 791 subtests；expected 1,247、skipped 48）、0 非預期。
  - `python3 scripts/test.py wpt --no-build --processes 6 css/css-lists`：1,196 checks（224 tests / 972 subtests；expected 1,192、skipped 4）、0 非預期。
- **Speedometer 3.1 A/B 實測**（`caffeinate -i python3 scripts/bench.py speedometer --against 2a695832`，3 runs 交錯、10 iters、Apple M4、AC 電源，第 2 段 `6d22bd6a` 對照第 1 段微調後 `2a695832`）：
  - **20 suite geomean：`0.982`（−1.8%）**（疊加第 1 段對 `main` 之 `0.985`，兩段累計約 **`0.967`（−3.3%）**）；18 項進步、2 項持平於雜訊範圍（`Editor-TipTap` +0.1%、`Editor-CodeMirror` +0.8% 且 95% CI 重疊），0 實質退步。
  - 主要改善：`TodoMVC-Svelte-Complex-DOM` −5.3%（7.5 → 7.1 ms）、`TodoMVC-Lit-Complex-DOM` −3.9%（11.5 → 11.0 ms）、`TodoMVC-Preact-Complex-DOM` −3.7%（8.0 → 7.7 ms）、`TodoMVC-Vue` −2.8%（14.0 → 13.7 ms）、`TodoMVC-WebComponents` −2.4%（12.7 → 12.4 ms）、`NewsSite-Nuxt` −2.2%（40.3 → 39.4 ms）、`TodoMVC-JavaScript-ES5` −2.1%（23.4 → 23.0 ms）、`NewsSite-Next` −2.0%（45.8 → 44.9 ms）、`TodoMVC-React-Redux` −2.0%（19.8 → 19.4 ms）、`TodoMVC-Backbone` −1.8%（14.0 → 13.8 ms）、`TodoMVC-React-Complex-DOM` −1.5%（20.2 → 19.9 ms）、`TodoMVC-JavaScript-ES6-Webpack-Complex-DOM` −1.3%（31.6 → 31.2 ms）、`Charts-observable-plot` −1.2%、`TodoMVC-Angular-Complex-DOM` −1.1%、`React-Stockcharts-SVG` −1.1%、`TodoMVC-jQuery` −0.8%（81.6 → 80.9 ms）、`Charts-chartjs` −0.7%、`Perf-Dashboard` −0.5%。
  - 峰值記憶體：多數持平或微降（−2.4% 至 +1.5%）；`TodoMVC-Angular-Complex-DOM`（+9.8%）與 `Editor-TipTap`（+7.1%）為 V8 GC 觸發時序波動（`RuleIndex` 索引本身僅數十 KB）。

### 2026-12-06（第 3 段：`SelectorQuery` 全面加速）

- **實作摘要**：
  - `crates/dom/src/style.rs` 新增只讀零配置 `Cx::has_class_without_alloc`：`!CLASSES_STALE` 時直接掃描已快取 `ClassName` 的 `NameId`；`CLASSES_STALE` 時直接借閱 `class` 屬性（非空白單 token 標準模式以 interned `DomString::addr()` O(1) 比對，其餘走 `split_ascii_whitespace()`），不配置 `ClassList` 亦不清除 `CLASSES_STALE`。`crates/style/src/selector.rs` 的 `DomMatchElement::has_class` 與 `StyleElement::has_class` 同步切入，使查詢與 debug 交叉斷言皆不觸發 `make_class_list`。
  - `crates/style/src/query.rs` 全面切入統一 `BytecodeStore`＋`NoopSink`（預編譯全部非 pseudo-element 選擇器並 pin 字串位址，per-instance `fallback_matches` 驗證零 fallback 且無新增 `thread_local!`）：
    - 全為 pseudo-element 的查詢清單 O(1) 早退；修正 quirks mode 下 `query_first("#id")` 誤走區分大小寫 `element_by_id` 的既有 bug。
    - 單 compound 查詢走零配置 `walk_single_compound`（免 `levels`/`chain` `Vec` 與 `matched_above`），多 compound 走 `SmallVec` 堆疊緩衝，全部走樹遇到非元素節點直接跳過不呼 `first_child`；`Compound::matches` 採 `tag → #id (interned addr) → .class (has_class_without_alloc) → [attr=val] (interned addr)` 順序。
    - 含 `+`/`~`/多選擇器清單的一般走樹以各非 pseudo-element 分支 subject bloom 的交集（`list_bloom`）透過 32-bit `Node::bloom` 剪枝；`matches`/`closest` 單純單 compound 直走 `Compound::matches`，其餘走統一 bytecode＋`NoopSink`（無 `SelectorCaches`／`MatchingContext`／`&mut dyn FnMut`）。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0162-parallel-style-and-selector-matcher/stage3-mutants.toml`）：
  - 首輪 21 條抓到 15 條，補齊 4 項測試缺口（`matches`/`closest` 單 compound `full == true` 負例、`matches` 逃逸空白 class、`list_bloom` 多分支不交集測試防 6% 32-bit bloom 偶發碰撞），並將 2 條因迴圈內同條件子節點檢查而完全等價的 root-only 早退 mutant 替換為子節點 bloom 剪枝與 `matched_above` mutant 後達成 **21/21（100%）抓到，0 漏**。
- **靜態檢查與格式**：
  - `python3 scripts/sanity.py deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`（540 docs）全部通過。
  - `cargo fmt --check` 通過。
  - `cargo clippy --workspace --all-targets -- -D warnings` 通過（0 警告）。
- **測試**：
  - `cargo test -p dom --test it style::has_class_without_alloc` 與 `cargo test -p style --test it query::`（13/13，零 fallback、零 `ClassList` 物化）全過。
  - `cargo test --workspace`：前 49 個 suite（5,163 passed）僅在 `shell` 出現與第 1 段相同之既有跨站 iframe 併發時序 flake（`webdriver::frames_of_another_site_are_worked_in`），單獨連跑 3/3 通過；另完整驗證剩餘全部受影響與下游 crate（`style`、`dom`、`dom_api`、`dom_js`、`renderer`、`layout`、`paint`、`browser`、`text`、`ui`、`viz`、`viz_platform`）全數通過、0 失敗。
  - `python3 scripts/test.py wpt --processes 6 dom/nodes css/selectors`：**15,910 checks**（531 tests / 15,379 subtests；expected 15,882、skipped 28）、**0 非預期**。
- **Speedometer 3.1 A/B 與 `--sample` 單核半場總驗收**（2026-12-06，`caffeinate -i python3 scripts/bench.py speedometer --against main` 與 `--against main --sample`，3 runs 交錯、10 iters、Apple M4、AC 電源，第 1–3 段 `e97defad` 對照 `main` `af82e6f4`）：
  - **20 suite geomean：`0.970`（−3.0%）**；全 20 項 0 退步（19 項進步、1 項 `TodoMVC-React-Redux` 0.0% 持平）。
  - 主要累計改善：`TodoMVC-Svelte-Complex-DOM` −7.2%（7.7 → 7.1 ms）、`NewsSite-Nuxt` −7.2%（42.6 → 39.6 ms）、`NewsSite-Next` −6.2%（47.6 → 44.7 ms）、`TodoMVC-Preact-Complex-DOM` −6.0%（8.3 → 7.8 ms）、`TodoMVC-Lit-Complex-DOM` −5.9%（11.9 → 11.2 ms）、`TodoMVC-Vue` −4.2%（14.3 → 13.7 ms）、`TodoMVC-WebComponents` −3.8%（13.0 → 12.5 ms）、`Charts-observable-plot` −3.4%（25.1 → 24.2 ms）、`TodoMVC-React-Complex-DOM` −3.2%（20.5 → 19.9 ms）、`Perf-Dashboard` −2.5%（28.3 → 27.6 ms）、`TodoMVC-Angular-Complex-DOM` −1.9%、`React-Stockcharts-SVG` −1.7%、`TodoMVC-JavaScript-ES6-Webpack-Complex-DOM` −1.6%、`Editor-TipTap` −1.3%、`Charts-chartjs` −1.0%、`TodoMVC-jQuery` −0.9%、`TodoMVC-Backbone` −0.8%。
  - **`samply` 3-run 剖面拆解（全 20 套件合計 ms/iter）**：
    - `recalc_style`：`44.80 → 34.20 ms/iter`（**−10.60 ms / −23.7%**）——其中 selector matching（`selectors` crate 10.55 + 舊 `EasySelector` 0.56 → 統一 bytecode 5.56）**腰斬 −50.0%（−5.55 ms）**，`animations/transitions`（5.82 → 2.30）**−60.6%（−3.53 ms）**，`bucket/collect/index`（9.44 → 7.70）**−18.5%（−1.75 ms）**，`walk/glue/other`（7.60 → 6.36）**−16.2%（−1.23 ms）**，`_platform_memcmp` 歸零。
    - `SelectorQuery`：`9.69 → 8.41 ms/iter`（**−1.29 ms / −13.3%**）——`TodoMVC-jQuery` 1.19 → 0.61 ms（−49%，`class_names`/`make_class_list` 歸零）、`TodoMVC-WebComponents` 0.22 → 0.03 ms（−86%）、`TodoMVC-JavaScript-ES5` 1.02 → 0.81 ms（−21%）、`TodoMVC-JavaScript-ES6-Webpack-Complex-DOM` 5.61 → 5.19 ms（剩餘 5.19 ms 幾乎全為對數千節點 `[data-id="..."]` 的 DOM 樹指標走訪與 `attribute_value_by_id`）。
    - 第 4–5 段多核目標：`recalc_style` 剩餘 34.20 ms 中，71.5%（24.47 ms）落在每元素可平行化的 matcher／bucket／cascade／MPC／hints，且前 4 大樹套件（`React-Stockcharts-SVG` 5.50、`NewsSite-Nuxt` 4.30、`NewsSite-Next` 4.12、`Charts-observable-plot` 3.10）即佔 17.02 ms。

### 2026-12-06（第 4 段：`Sync` 底座、實例擁有 `StylePool` 與 Pass 1／Pass 2 解耦）

- **實作摘要**：
  - **`Sync` 底座（`4A-a`）**：
    - `crates/dom/src/names.rs` 新增 `NameSnapshot`（編譯期斷言 `Send + Sync`）與執行緒表惰性快取的 `dom::names::snapshot() -> Arc<NameSnapshot>`，於 `Table::add` 與 `QualifiedName::new_tabled` 失效重建，提供 `get`/`lower_hash`/`find`/`qualified_ids` 零 TLS 跨執行緒查詢。
    - `crates/style_resolver/src/{hints,cascade,animation_style}.rs` 移除 `RefCell<MatchedPropertiesCache>`（`cascade_blocks` 與 `Recascade::cascade` 改收 `Option<&mut MatchedPropertiesCache>`），並為 `PresentationAttributeCache`（`get_readonly`/`insert`）與 `MatchedPropertiesCache`（`find_readonly`/`find_hashed_readonly`/`find_partial_hashed_readonly`/`backfill_partial`/`merge_from`）加上無鎖唯讀查詢與編譯期 `Send + Sync` 斷言。
    - `crates/style/src/{hints,rule_index,shadow_sheets,lib}.rs` 將 `WholeElementPresentationCache` 鍵改存 `Box<str>`、補上 `get_readonly`/`insert_strs`/`ensure_svg_table`（`WholeElementPresentationCache` 與 `SvgHintTable` 皆編譯期斷言 `Send + Sync`）；將 `RuleIndex` 抽離 `DomString`（編譯期斷言 `Send + Sync`）並以 `PinnedRuleIndex { index: Arc<RuleIndex>, _pins: Rc<[DomString]> }` 取代 `StyleEngine`、`AuthorSheets`、`USER_AGENT`、`ShadowScopes` 與 `Walk` 中的所有 `Rc<RuleIndex>`。
  - **實例擁有惰性 `StylePool` 與執行期旗標（`4A-a`）**：
    - 新增 `crates/style/src/pool.rs`（`StylePool { num_threads, pool: OnceLock<Option<rayon::ThreadPool>> }`，8 MiB stack、`StyleWorker1..N`、`default_num_threads_for(cores) = (cores * 3 / 4).clamp(1, 8)`、`<= 1` 永不建立執行緒，零全域靜態變數）。
    - `StyleEngine::new()` 預設 `pool: None`，於 `crates/renderer/src/{render_thread,frame_view,render_thread/documents}.rs` 在 `ThreadState` 建立 `Arc<StylePool>` 並注入全部 3 處 `FrameView::new`；於 `crates/shell` 與 `crates/browser` 串接 `RendererFlags::num_style_threads` 與 `--num-style-threads N` CLI 參數（含 `--help` 與單元測試）。
  - **Pass 1／Pass 2 解耦（`4B-a`）**：
    - 實查 `Node::flags` 32 bit 已滿（bit 29 為 `mutation::HAS_OBSERVERS`），改於 `Node` 原有 2-byte padding 增設 `recalc: Cell<u8>`（編譯期斷言 `size_of::<Node>() == 56`）承載 `StyleFlags::LOCAL_STYLE_RECALC`，並補上 `StyleFlags::INVALIDATION_MASK`、`clear_invalidation_flags`、`mark_style_recalc_local` 與 `mark_style_recalc_subtree`（將 `CHILD_NEEDS_STYLE_RECALC` 推向元素祖先但不汙染 `Document` 旗標或 `style_recalc_root`）。
    - `crates/style/src/lib.rs` 將 `Walk` 完整拆為 Pass 1（`invalidate_from_root`／`invalidate_siblings_after`／`invalidate_children*`／`invalidate_element`）與 Pass 2（`restyle_from_root`／`restyle_siblings_through`／`restyle_children*`／`restyle_element`），`force == true` 或乾淨 `StyleRecalcRoot` O(1) 跳過 Pass 1，徹底移除尾端二次 `walk.children`（含 slotted 兄弟前移至 Pass 1 與 `<slot>` 含 `::slotted()` 規則時對直接分配元素傳播），並於 debug build 保留唯讀 `verify_nodes`/`verify_ancestors` 與每次重算後的 `assert_tree_style_clean`。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0162-parallel-style-and-selector-matcher/stage4-mutants.toml`）：
  - 首輪 29 條（涵蓋 `dom::names::NameSnapshot`、`dom::style` `LOCAL_STYLE_RECALC` 傳播、`style_resolver` 無鎖唯讀 `PresentationAttributeCache`／`MatchedPropertiesCache`、`style` `WholeElementPresentationCache::get_readonly`、`StylePool`、`PinnedRuleIndex` 與 Pass 1／Pass 2 解耦不變式）抓到 27 條；未抓到的 2 條為 `PresentationAttributeCache::get_readonly` 與 `MatchedPropertiesCache::find_hashed_readonly` 的單純雜湊碰撞負例測項未落入同一個 2-way／4-way set。補齊同 set 雜湊碰撞負例後以 `--only` 重跑 2/2 抓到，總計 **29/29（100%）抓到，0 漏、0 等價**。
- **靜態檢查與格式**：
  - `python3 scripts/sanity.py deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 全部通過。
  - `cargo fmt --check` 通過。
  - `cargo clippy --workspace --all-targets -- -D warnings` 通過（0 警告）。
- **測試**：
  - `cargo test --workspace`：63 個 suite、6,200 passed、0 failed、1 ignored（既有）。
  - `python3 scripts/test.py reftest --processes 6 cascade invalidation shadow generated`：33/33 通過、0 非預期。
  - `python3 scripts/test.py wpt --no-build --processes 6 css/selectors/invalidation css/css-shadow`：474 checks（216 tests / 258 subtests；expected 426、skipped 48）、0 非預期。

### 2026-12-06（第 5 段：按需輕量 `FlatTree`（SoA）＋ `rayon` 多核平行 Style ＋ 並發 L1/L2 雙表 MPC）

- **實作摘要**：
  - **DOM 單趟原始屬性走訪與 L1/L2 快取底座**：
    - `crates/dom/src/lib.rs` 新增 `Cx::for_each_attribute_raw(element, sync_style, f)` 與 `Cx::has_any_attribute_fast`，無 `[style]` 規則時單趟拍平不觸發延後 `style` 屬性序列化。
    - `crates/style_resolver/src/{cascade,hints}.rs` 與 `crates/style/src/hints.rs` 為 `MatchedPropertiesCache`、`PresentationAttributeCache`、`WholeElementPresentationCache` 補上可設定組數 `with_sets`、`reset_entries`、`merge_from` 及零鎖爭用 L1/L2 入口（`cascade_blocks_l1_l2`、`extend_declarations_l1_l2`、`flat_html_declarations`、`flat_svg_declarations`、`HtmlHintNames::capture`）。
    - `crates/style/src/{bloom,matcher,rule_index}.rs` 補上零 TLS `StyleBloom::push_precomputed`、`ElementKeys::new_with_hash`、`Features::{ancestor_positional, ancestor_sibling_or_type}`、`RuleIndex::has_fallback_selectors`，並將 `match_nth_inner` 的 `sibling_element_index` O(1) 快路徑提前覆蓋 `:first-child`/`:last-child`/`:only-child`。
  - **純 Safe Rust SoA `FlatTree` 與 `rayon` 平行引擎（`crates/style/src/parallel.rs`）**：
    - `FlatTree`／`FlatTreeArena`（編譯期斷言 `Send + Sync`，帶上限 `shrink_if_large` 跨次重用）＋有界 `reaches_parallel_threshold`（預設 `128` 髒元素，未達門檻關閉子樹重複探測）；`flatten_for_parallel` 產出只讀祖先 context 前綴（`ancestor_sibling_or_type` 時淺層物化至多 512 祖先兄弟、任意 HTML `<table>` 皆快照屬性供 `<td>`/`<th>` hints）與 DFS-preorder 工作切片。
    - `run_parallel_style` 以 `split_at_mut` 切分互斥輸出切片、`WORK_UNIT = 32` 打包小兄弟批次、`PARALLEL_SPLIT_MIN = 48` 脊柱原地降層並以 `par_iter_mut` 派發至 `StylePool`；每條 worker 透過 `rayon::current_thread_index()` 索引獨立 `Mutex<WorkerScratch>`（僅在葉順序工作單元持鎖、絕不跨 `rayon` 派發，零爭用零死鎖），持有 LCA 差量同步 `StyleBloom` 與 `128`-set L1 MPC／惰性 `64`-set SVG L1；`FlatMatchElement`（16 bytes `Copy`、零 TLS）與 `FlatSink`（先讀後 `fetch_or` 原子 `selector_flags`/`state_deps`）共用統一 bytecode matcher；`Skip`/`CleanContainer` 遇祖先變更、動畫 `may_start_change`、shadow host、`<slot>`、UA shadow 控制項與 `LocalOnly` 變動子樹皆標記為 Phase 3 inline 委派。
  - **Pass 2 串接與確定性寫回（`crates/style/src/lib.rs`）**：
    - `Walk::restyle_children_direct` 於滿足條件且達門檻時切入 `restyle_children_parallel`：預建 `SvgHintTable`、拍平、平行執行、Phase 3a 原子 `selector_flags`/`state_deps` 寫回、Phase 3b 確定性 worker 編號順序 L1→L2 合併重設、Phase 3c DFS-preorder 寫回（含 `content: attr()`、`background_image_urls`、`viewport_used`、`CHILD_HAS_EXPLICIT_INHERITANCE` 與 inline `Delegate`），並於 debug build 對每筆平行元素以獨立 `verify_cache` 執行 `verify_parallel_styled` 與單執行緒 `Walk::cascade` 逐筆交叉斷言。
- **Mutation test**（`python3 scripts/test.py mutate --keep-going rfcs/0162-parallel-style-and-selector-matcher/stage5-mutants.toml`）：
  - 首輪 33 條（涵蓋 `dom::for_each_attribute_raw`/`has_any_attribute_fast`、`cascade_blocks_l1_l2`、`PresentationAttributeCache` L1/L2、`match_nth_inner` `is_edge`、`Features::ancestor_*`、`StyleBloom::push_precomputed`、`HtmlHintNames`/`WholeElementPresentationCache`、`reaches_parallel_threshold`、`sync_bloom_to`、quirks `#id`/`.class`、`:lang`、`FlatSink`、`<table>` hints、`Delegate`／`Skip`／`CleanContainer`／`may_start_change`／`LocalOnly`／`explicit_inheritance`、`:has()` 閘門、`content: attr()`、`background_image_urls`、`viewport_used`）抓到 29 條；4 條未抓到原因皆明確（`header + main .item` 被同測項 `:nth-of-type(2)` 遮蔽、quirks `#MyId`/`.MyClass` 單 compound 走了 `eval_covered` 而未經 `FlatMatchElement`、以及 `set_viewport` 放在單執行緒 `c1` 變更之後）。補齊 3 處測試（獨立 `header + main .item` 增量、quirks `#MyMain .item`/`.MyWrap .item` 祖先匹配、平行 pass 後立刻 `set_viewport`）後重跑達成 **33/33（100%）抓到，0 漏、0 等價**。
- **靜態檢查與格式**：
  - `python3 scripts/sanity.py deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 全部通過。
  - `cargo fmt --check` 通過。
  - `cargo clippy --workspace --all-targets -- -D warnings` 通過（0 警告）。
- **測試**：
  - 單元與整合測試：`dom`（`style::for_each_attribute_raw_skips_dirty_style_unless_requested`）、`style_resolver`（20/20）、`style`（16 unit + 609 integration，含 `parallel::*` 8 組 4-thread vs single-thread 逐位元等價驗證與零 fallback）、`text`、`ui`、`viz`、`viz_platform` 與 workspace 全部 63 個 suite 全數驗證通過；其中 `cargo test --workspace` 全體並發期間曾出現 2 筆與 style 無關之既有高負載時序 flake（首輪 `ipc` `inherited_pipe::children_started_at_once_each_have_their_own_ends_alone` 8 子行程併發逾時 `BrokenPipe`，重跑整包 `ipc` 135/135 全過；次輪 `shell` 既有跨站 iframe 測項 `webdriver::frames_of_another_site_are_worked_in` 於併發負載下失敗，於無背景編譯負載下單獨連跑 3/3 皆通過）。
  - `python3 scripts/test.py reftest --processes 6 cascade invalidation shadow generated`：33/33 通過、0 非預期（於預設多執行緒 `StylePool` ＋ debug `verify_parallel_styled` 開啟下執行）。
  - `python3 scripts/test.py wpt --no-build --processes 6 css/selectors css/css-shadow css/css-pseudo css/css-transitions svg`：7,731 checks（755 tests / 6,976 subtests；expected 7,683、skipped 48）、0 非預期。

### 2026-12-06（第 5 段效能實測與選項 A 微調驗收）

- **初版第 5 段實測與 `samply` 診斷（`69c3f53f`）**：
  - `speedometer --against main`：20 suite geomean `0.974`（−2.6%）；`speedometer --against e60690f1`（隔離第 5 段 vs 第 4 段）：`1.004`（+0.4%，`Charts-observable-plot` −3.1% 但 `NewsSite-Nuxt` +2.3%、`React-Stockcharts-SVG` +2.3%、小型 `TodoMVC-*` +0.4%～+1.9%，且 Complex-DOM renderer 峰值記憶體 +15～29 MB）。
  - `speedometer --against main --sample`（全 20 套件 `recalc_style`：`45.10 → 33.68 ms/iter` −25.3%，`Charts-observable-plot` `3.68 → 1.69 ms/iter` −54.0%）定位四項根因：(1) `NewsSite-Nuxt` 有 `1.21 ms/iter` 經 `restyle_children_parallel` 退回 `Walk::restyle_element`（`reaches_parallel_threshold` 未跳過動畫包裝與 `parents.moved`）；(2) `pool.install` 讓主執行緒空等 `__psynch_cvwait`（`React-Stockcharts-SVG` `2.41 ms/iter`）且 Apple M4 7 條 worker 落到 3 顆 E-core 拖尾並增加 ~28 MB mimalloc per-thread segment；(3) `MatchedPropertiesCache::merge_from`＋`reset_entries` 在 `React-Stockcharts-SVG` 拷貝數百筆一次性 SVG 幾何項目花 `0.49 ms/iter` 並驅逐 L2；(4) `DEFAULT_PARALLEL_THRESHOLD = 128` 讓小型 `TodoMVC` 批次承擔喚醒與拍平負成本。
  - `blink-perf css/ --against e60690f1`（`css/PseudoClassSelectors.html`）：`15,096 → 15,110 runs/s`（小樹未達門檻，單核路徑零退步）。
- **選項 A 四項針對性微調**：
  1. `StylePool`：`MAX_AUTO_STYLE_THREADS` 改為 `4`（`(cores / 2).clamp(1, 4)`），背景僅建立 `num_threads - 1` 條 `StyleWorker`，主執行緒透過 `rayon::ThreadPool::in_place_scope`＋共享 `Mutex<Vec<SiblingChunk>>` 動態工作竊取直接參與 chunk 0（零喚醒延遲、全落 P-core、worker mimalloc 記憶體砍半）。
  2. 無效委派與門檻：`DEFAULT_PARALLEL_THRESHOLD = 384`、`PARALLEL_SPLIT_MIN = 64`；`can_parallelize_under` 排除 `parents.moved`；`reaches_parallel_threshold` 回傳 `ThresholdProbe { reached, skipped_light_delegate }` 跳過動畫／移除委派節點且保留其非動畫子樹平行機會；`push_node_record` 僅在偵測到 `class` 屬性時呼叫 `cx.class_names`。
  3. 熱項目回併：`MatchedPropertiesCache` 新增 L1 專用 `hit_ways`（`sets <= 128`，64 bytes，L2 零配置）與 `merge_hot_from`（`other.len > 16` 時僅將曾二次命中或 partial backfill 之項目併入 L2）；worker `L1_MPC_SETS` 縮為 `64`。
- **微調後驗證**：
  - **Mutation test**（`rfcs/0162-parallel-style-and-selector-matcher/stage5-mutants.toml`）：擴充至 **38/38（100%）全部抓到**（涵蓋 `merge_hot_from`、`hit_ways` 重設、`skipped_light_delegate` 與 `has_class_attr`）。
  - **測試與靜態檢查**：`style_resolver`（21/21）、`style`（16 unit + 609 integration）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（0 警告）與 `sanity.py` 全 7 項全過。
- **微調後 Speedometer 3.1 A/B 實測**（3 runs 交錯、10 iters、Apple M4、AC 電源）：
  - **對照第 4 段（`--against e60690f1`）**：**20 suite geomean `0.995`（−0.5%）**（由 `+0.4%` 翻正），峰值記憶體 −5.1% 至 +5.8%（Complex-DOM +20–29 MB 暴增完全消除）；`Charts-observable-plot` **−3.8%**（`23.9 → 23.0 ms`）、`TodoMVC-Angular-Complex-DOM` **−1.9%**、`TodoMVC-Svelte-Complex-DOM` **−1.4%**、`TodoMVC-React-Redux` **−1.3%**、`TodoMVC-Preact-Complex-DOM` **−1.3%**、`React-Stockcharts-SVG` **−0.5%**（由 +2.3% 翻正）、`NewsSite-Nuxt` +0.3%（由 +2.3% 歸零）；僅 `NewsSite-Next` 為 +2.3%。
  - **整份 RFC 0162 累計對照 `main`（`--against main` `af82e6f4`）**：**20 suite geomean `0.964`（−3.6%）**；全 20 套件 18 項進步、2 項持平、0 實質退步，峰值記憶體 −6.6% 至 +7.6%。主要累計改善：`TodoMVC-Svelte-Complex-DOM` −9.2%（7.6 → 6.9 ms）、`TodoMVC-Preact-Complex-DOM` −7.3%（8.2 → 7.6 ms）、`Charts-observable-plot` −6.9%（24.7 → 23.0 ms）、`NewsSite-Nuxt` −6.2%（41.9 → 39.3 ms）、`TodoMVC-Lit-Complex-DOM` −5.6%（11.7 → 11.0 ms）、`NewsSite-Next` −5.2%（47.3 → 44.8 ms）、`TodoMVC-Vue` −5.2%（14.5 → 13.8 ms）、`TodoMVC-Backbone` −4.5%（14.3 → 13.7 ms）、`TodoMVC-Angular-Complex-DOM` −3.5%（記憶體 −5.9%）、`TodoMVC-React-Complex-DOM` −3.2%、`TodoMVC-WebComponents` −3.1%、`TodoMVC-JavaScript-ES6-Webpack-Complex-DOM` −2.5%、`Perf-Dashboard` −2.5%、`React-Stockcharts-SVG` −2.0%、`Editor-TipTap` −1.6%（記憶體 −6.6%）、`TodoMVC-jQuery` −1.4%、`TodoMVC-React-Redux` −1.2%。
