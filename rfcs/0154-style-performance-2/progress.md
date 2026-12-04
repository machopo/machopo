# RFC 0154 的進度：style 的效能（第二輪）

開始日期：2026-12-03

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：清理自家浪費與高回報小項（A1a、A2、A3a、F1a、F2b） | 完成 | 2026-12-03 |
| 第 2 段：`MatchedPropertiesCache` 修正（B1a、B2b、B3a） | 完成 | 2026-12-03 |
| 第 3 段：Matching 快速路徑（C1a、C2a、C3a） | 完成 | 2026-12-03 |
| 第 4 段：Style Sharing Cache（D1） | 不採納（實測後撤回） | 2026-12-04 |
| 第 5 段：Blink 路線通用單執行緒最佳化（E1d、E2a、E3a、E4a） | 完成 | 2026-12-04 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `dom::names::lower_hash` 穩定且與 `css::selector::name_hash` 逐 bit 一致 | `crates/dom/src/names.rs` 單元測試遍歷全體固定名稱與動態／混大小寫名稱核對 + mutation test |
| `dom::attribute_bloom` 脫離 `NameId` 編號漂移 | `crates/dom/src/bloom.rs` 單元測試驗證對 `data-id`/`DATA-ID` 穩定計算 + mutation test |
| `css::values::parse_simple_color` 於 Canvas 2D 與 CSSOM 行為完全一致 | `crates/css/src/values.rs` 與 `crates/css/src/canvas.rs` 單元測試涵蓋所有格式、11 個純顏色 longhand 與退回邊界 + debug build 雙入口與 `cssparser` 交叉核對 + WPT `css/css-color/`、`css/cssom/`、`html/canvas/element/fill-and-stroke-styles/` + mutation test |
| `[Blocks; 5]` 4.5 KB 堆疊搬運與 `Recascade` 無動畫重拷消除、`StyleEngine` 暫存重用與 noop 早退不漏重算 | `crates/style/src/bloom.rs`、`crates/style/tests/it/recalc.rs` 與既有 566 個 `style`／68 個 `style_resolver` 測試 + debug build 交叉檢查（`is_sorted_by_key`、`bloom.is_empty()`、noop 早退核對 `text_link_colors` 與已連線 shadow root）+ WPT `css/selectors/` + reftest + mutation test |
| `MatchedPropertiesCache` 四路組相聯 LRU、1st-hit 入快取與 `hash_inherited_summary`（守住 `same_inherited => 雜湊相同`、多父樣式不互相 thrash、同繼承值跨父共享） | `crates/computed_style/src/lib.rs`、`crates/style_resolver/src/cascade.rs`、`crates/style/tests/it/matched_properties.rs` 單元與整合測試 + debug build 每次命中重跑完整 cascade 交叉比對 + WPT `css/css-variables`／`css/css-pseudo`／`css/css-fonts`／`css/css-text`／`css/selectors` + reftest + mutation test |
| `Walk::matching` 直接掃桶免 `candidates` 複製排序、`RuleIndex` `key_bits`／`subject_bloom`／`covered` 短路與 `StyleBloom` 512-byte L1 bitset 鏡像 | `crates/style/src/{bloom,rule_index}.rs` 與 `crates/style/tests/it/matching.rs` 單元與整合測試（涵蓋 4 雜湊 16 子集與 `selectors::bloom::BloomFilter` 對照、大小寫／namespace／quirks／UA shadow part 邊界、超過 16 條多 selector 規則合併與 `explain`）+ debug build 每次 `covered` 命中／`subject_bloom` 拒絕／`key_bits` 跳桶交叉斷言 + WPT `css/selectors`／`css/css-pseudo`／`shadow-dom` + reftest + mutation test |
| E1d 無 `winners` 陣列直接套用 cascade（`CssPropertyValueSet` 旗標、惰性 `variables` 複製、`FontSize` 優先與無效 `var()` 佔位、flow-relative 重跑與 `AuthorStyled`） | `crates/css/src/property_set.rs` 與 `crates/style_resolver/src/cascade.rs` 單元測試（含 `em`/`var(--fs)`/無效 `var()` 不退回低優先級、> 8 custom properties、flow-relative `direction` 切換、`AuthorStyled` 與旗標增刪同步）+ WPT `css/css-cascade`/`css/css-variables` + mutation test |
| E2a DOM 快速旗標（`HAS_ID`、`HAS_INLINE_STYLE`、`DIRS_SEEN`、`EDITING_SEEN`）、HTML hints 早退與 SVG 零配置單趟 hints | `crates/dom/`、`crates/style_resolver/src/hints.rs`、`crates/style/src/hints.rs` 單元與整合測試（含 parser、`setAttribute`/`setAttributeNS`、`cloneNode`、CSSOM inline style、SVG 混大小寫與非 hint 屬性、`digest` 一致性）+ debug build 旗標不變式斷言 + reftest + mutation test |
| E3a `MatchedPropertiesCache` 16-byte 6 變體 `CachedBlock` 與快取級 `Environment` 變更清空 | `crates/style_resolver/src/cascade.rs` 與 `crates/style/tests/it/matched_properties.rs` 測試（含 `size_of::<CachedBlock>() <= 16`、同塊不同 origin/important 區隔、跨順序共享與 viewport 環境變更清空）+ debug build 命中交叉核對 + mutation test |
| E4a 屬性 `subject_bloom` 與平面 `EasySelector` 快路徑（`LocalName`/`Class`/`ID`/`DefaultNamespace(HTML)`/`*`/plain pseudo + `Child`/`Descendant`） | `crates/style/src/rule_index.rs` 與 `crates/style/tests/it/matching.rs` 單元與整合測試（含 UA `[hidden]`/`[dir]`、自訂屬性、SVG 混大小寫屬性、多層 `Child`/`Descendant` 回溯、HTML/SVG namespace、quirks、shadow root 邊界與 `linear_matching` 逐項一致）+ debug build 每次 `EasySelector` 與屬性 `subject_bloom` 全量交叉斷言 + WPT `css/selectors`/`css/css-pseudo`/`shadow-dom` + reftest + mutation test |

## 做過的檢查

### 第 1 段（2026-12-03，macOS 26.7.3，Apple M4）

- **實作項目**：
  - **A3a + F1a**：`crates/dom/build.rs` 產出與 `css::selector::name_hash` 逐 bit 一致的編譯期 `LOWER_HASHES`、`names::Table` 對動態名稱於 `intern` 時計算並存於 `lower_hashes`，提供 `dom::names::lower_hash(NameId) -> u32`；`dom::attribute_bloom` 改以 `names::lower_hash` 加 Fibonacci 混合計算（`Node.bloom` 維持 `Cell<u32>` 不膨脹）；`dom::style::ClassName` 與 `style::bloom::each_hash` 改直接讀 `names::lower_hash`。
  - **F2b**：`crates/css/src/values.rs` 新增零 heap 分配 `Copy` 的 `SimpleColor` 與純 ASCII `parse_simple_color`，由 `canvas::parse_canvas_color` 與 `property_set::set_property_resolved`（搭配 `LonghandId::is_simple_color` 11 個純顏色 longhand）共用，debug build 雙入口皆與 `cssparser` 路徑交叉核對。
  - **A1a + A2**：`style_resolver::cascade::{cascade_blocks, cascade_highlight}` 改收已排序 `&[Block]`，`Recascade::cascade` 無 keyframe 時零重拷、有 keyframe 時用 `partition_point` 有序插入；`Walk` 持有跨元素重用的 `matched_rules: [Vec<Block<'s>>; 5]`，無 `inline`/`presentation` 時零拷貝借用 `&matched[0]`，有才於單一 `SmallVec` 合併；`StyleEngine` 跨次保留 `initial: Arc<ComputedStyle>`、`bloom: Option<StyleBloom>`（走訪結束驗空並限容、`explain` 結束 `clear()`）與 `candidates: Vec<RuleData>`，並在 `recalc_style` 加入 O(1) noop 早退與 `dom` 零配置早退（`create_scheduled_shadow_trees`、`recalc_slot_assignments`、`take_changed_style_sheets`、`listed_sheet_changed_roots`），`FrameView::update_style` 無背景圖 URL 時跳過 `node_id` 查詢。
- **新增測試**：
  - `dom`：`names::tests::lower_hash_matches_css_selector_name_hash_for_all_fixed_names`、`lower_hash_matches_css_selector_name_hash_for_dynamic_and_mixed_case_names`、`bloom::tests::attribute_bloom_depends_on_name_text_not_id`
  - `css`：`values::tests::parse_simple_color_matches_cssparser_and_declines_complex_or_invalid`、`cssom_set_property_fast_path_for_all_simple_color_longhands`，擴充 `canvas::tests::a_canvas_color_is_a_whole_css_color`
  - `style`：`bloom::tests::clear_removes_pushed_hashes_from_filter`、`recalc::explain_clears_reused_bloom_for_following_recalc`、`recalc::noop_recalc_still_picks_up_body_link_and_adopted_sheet_changes`、`recalc::cascade_merges_hints_rules_inline_and_animation_keyframe_in_order`
- **找到與修正的問題**：
  - `sanity.py boundary` 抓到初版把 `INITIAL_STYLE` 寫成 process-wide `static` 違反單行程 renderer 邊界，改為 `StyleEngine` 的 `initial: Arc<ComputedStyle>` 欄位後通過。
  - 首輪 30 條 mutation test 抓到 28 條，未抓到的 2 條指出 noop 早退裡的 `has_stale_slot_assignments` 與 `has_sheet_changed_roots` 檢查對已連線文件是冗餘的（已連線 shadow root 的 slot／sheet 變動都已標記到 `document` 的 `StyleFlags`）；移除這兩個冗餘檢查（改於 debug build 用 `debug_assert!` 驗證不變式），重跑 28/28 全數抓到。
  - `clippy` 抓到 `crates/style/src/bloom.rs` 的 `mod tests` 放在 `each_hash` 之前，移至檔尾後全 workspace 零警告。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0154-style-performance-2/stage1-mutants.toml`）：**28 / 28 抓到**（涵蓋 `dom::names`、`dom::bloom`、`style::bloom`、`css::values`、`css::canvas`、`css::property_set`、`css::properties`、`style_resolver::animation_style` 與 `style::lib`），所有檔案已還原。
- **WPT**（`python3 scripts/test.py wpt --no-build --processes 6 css/css-color css/cssom css/selectors html/canvas/element/fill-and-stroke-styles`）：**678 測試 / 6,260 項檢查，0 unexpected**（6,247 expected、13 skipped）。
- **Reftest**（`python3 scripts/test.py reftest --no-build --processes 6`）：**168 / 168 通過，0 unexpected**。
- **完整階段驗證**：
  - `cargo test --workspace`：**62 個 test suite，5,913 passed，0 failed，1 ignored**
  - `cargo fmt --check`：通過
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：本段改動全數通過。

### 第 2 段（2026-12-03，macOS 26.7.3，Apple M4）

- **實作項目**：
  - **B1a**：`crates/computed_style/src/lib.rs` 的 `ComputedStyle::same_inherited` 補上 `svg` 的 `Arc::ptr_eq` 快速路徑，並新增 `ComputedStyle::hash_inherited_summary`（將 `color`、`font.size`／`weight`／`style`／`stretch`、`line_height` 與核心繼承枚舉／旗標壓進 3 個 `u64`，正規化 `-0.0`）；`MatchedPropertiesCache::hash` 併入 `parent.hash_inherited_summary` 與 `root_font_size`（保留 `0` 作空槽標記）。
  - **B2b**：`crates/style_resolver/src/cascade.rs` 將 `MatchedPropertiesCache` 重寫為延遲配置的 `1024 × 4 = 4,096` 槽四路組相聯快取（每組打包 `hashes: [u64; 4]` 置於單條 cache line，命中提升至 MRU、寫滿逐出該組 LRU，`clear()` 就地清槽不釋放外層陣列）；`cascade_blocks` 單次計算 `hash` 共用於 `find_hashed` 與 `add_hashed`。
  - **B3a**：改為 1st-hit 直接入快取並移除 `missed: FxHashSet<u64>`；`CacheEntry::blocks` 改用 `SmallVec<[CachedBlock; 4]>`；`BlockSource::Hints` 與 `CachedSource::Hints` 改持 `Arc<CssPropertyValueSet>`（入快取零深拷貝、比對先查 `Arc::ptr_eq`）。
- **新增與更新測試**：
  - `computed_style`：`tests::inherited_summary_hash_respects_same_inherited_and_separates_core_fields`（驗證 `same_inherited => 雜湊相同`、`-0.0`/`0.0` 正規化，以及各核心繼承欄位含 `LineHeight::Number` 不同值雜湊分離）
  - `style_resolver`：`cascade::tests::four_way_lru_evicts_least_recently_used_and_promotes_on_hit`、`cascade::tests::explicit_inheritance_is_not_cached`（含 `root_font_size` 雜湊分離）
  - `style`：`matched_properties::different_parents_do_not_thrash_each_other`（5 種不同父色交替仍 100% 命中）、`different_parents_with_same_inherited_values_share_cache`、`same_core_inherited_scalars_with_different_rare_or_svg_coexist`，並更新 3 條舊 2nd-hit 斷言為 1st-hit 語意。
- **找到與修正的問題**：
  - 首輪 21 條 mutation test 抓到 20 條，未抓到的 1 條（`hash_inherited_summary` 忽略 `LineHeight::Number` 數值）指出原單元測試僅比對 `Normal` 與 `Number(1.5)`（tag 本就不同）；補上 `Number(1.5)` vs `Number(2.0)` 測試後重跑 21/21 全數抓到。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0154-style-performance-2/stage2-mutants.toml`）：**21 / 21 抓到**（涵蓋 `computed_style::ComputedStyle::{same_inherited, hash_inherited_summary}` 與 `style_resolver::cascade::{MatchedPropertiesCache, CacheEntry}`），所有檔案已還原。
- **WPT**（`python3 scripts/test.py wpt --no-build --processes 6 css/css-variables css/css-pseudo css/css-fonts css/css-text css/selectors`）：**1,109 測試 / 8,998 項檢查，0 unexpected**（8,987 expected、11 skipped；debug build 每次快取命中皆重算並交叉核對）。
- **Reftest**（`python3 scripts/test.py reftest --no-build --processes 6`）：**168 / 168 通過，0 unexpected**。
- **`blink-perf`（`--against HEAD`，對照第 1 段 `cc1aa3fc`）**：4 頁有效 CSS 基準頁（`PseudoClassSelectors`、`ClassDescendantSelector`、`SelectorCountScaling`、`ExplicitInheritance`）幾何平均 `0.998`（−0.2%，無退步；`ExplicitInheritance` 2.5 → 2.4 ms，−2.0%）。
- **完整階段驗證**：
  - `cargo test --workspace`：**62 個 test suite，5,919 passed，0 failed，1 ignored**
  - `cargo check --profile perf -p computed_style -p style_resolver -p style`：通過
  - `cargo fmt --check`：通過
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。

### 第 3 段（2026-12-03，macOS 26.7.3，Apple M4）

- **實作項目**：
  - **C3a**：`crates/style/src/bloom.rs` 移除 `Box<selectors::bloom::BloomFilter>`，改為 512-byte L1 bitset 鏡像（`bits: [u64; 64]`）搭配 `counters: Box<[u8; 4096]>` 與飽和旗標（計數器達 `u8::MAX` 後於歸空／`clear()` 時清零重置），相容 `selectors::parser::AncestorHashes::packed_hashes` 的 24-bit 編排。
  - **C2a**：`crates/style/src/rule_index.rs` 新增 40-byte `BucketEntry`（內嵌 64-bit `subject_bloom`、`Covered`、`covered_name`、預計算 `target` 與 `multi_selector`／`requires_html_ns` 旗標）、`ElementKeys`（每元素在 `collect_rule_blocks` 單次抽取 `local`、`id`、`classes`、`classes_bits` 與 64-bit `element_bloom`）與 `RuleIndex` 的 `id_bits`/`class_bits`/`tag_bits`；`analyze` 對 `covered` 採白名單（涵蓋單 `#id`、`.class`、`tag`、`*` 與單純 `::before`/`::after`/`::marker`，非本樹桶 `:host`/`::slotted()`/UA shadow part 一律清 0）。
  - **C1a**：`crates/style/src/lib.rs` 移除 `StyleEngine.candidates` 與 `Walk.candidates`（`linear_matching` 測試模式也直接遍歷 `index.set.rules()`），`Walk::matching` 透過 `RuleIndex::for_each_tree_bucket` 原地掃桶並跳過重複 `class.lower`，單 selector 規則命中即直出，僅命中的 `multi_selector` 規則進跨次重用的 `matched_multi` 緩衝合併最大 `specificity`（≤ 16 筆線性合併，超過退回 sort+dedup）；debug build 以無副作用的 `StyleElement::verify_only` 對每次 `covered` 命中、`subject_bloom` 拒絕與 `key_bits` 跳桶交叉斷言。
- **新增與更新測試**：
  - `style`（`bloom::tests`）：`l1_mirror_matches_selectors_bloom_filter_for_all_four_packed_hashes`（4 祖先 16 子集與 `selectors::bloom::BloomFilter` 逐項對照）、`duplicate_pushes_keep_bit_until_last_pop_and_saturation_clears_on_drain`
  - `style`（`rule_index::tests`）：`covered_and_subject_bloom_classification`、`user_agent_default_namespace_sets_requires_html_ns`、`non_tree_buckets_clear_subject_bloom_and_covered`、`key_bits_cover_every_inserted_bucket`
  - `style`（`tests/it/matching.rs`）：更新 `few_selectors_are_matched` 與 `pseudo_element_rules_are_in_their_elements_buckets` 驗證 `covered` 降至 0 次完整比對且非 `covered` 仍縮至單桶，並新增 `subject_bloom_rejects_mismatched_tag_class_and_id_without_full_match`、`covered_shortcut_respects_case_namespace_and_quirks`（含 `createElementNS` HTML 大寫 `DIV`、SVG `div`/`clipPath` 與 quirks 飽和 `element_bloom`）、`multi_selector_rules_merge_max_specificity_over_threshold`（25 條多 selector 規則合併與 `explain`）。
- **找到與修正的問題**：
  - 首輪 27 條 mutation test 抓到 25 條，未抓到的 2 條指出 quirks mode 下 `Covered::Id => true` 平常被 `subject_bloom` 掩護、以及非本樹桶 `is_tree_bucket` 守衛需由 `parts::` 測試覆蓋；補上 quirks mode 80 class 飽和 `element_bloom` 測試、`rule_index::tests` 直接斷言並將該條突變對準 `parts::` 後，27/27 全數抓到。
  - `clippy` 抓到 4 處 debug 斷言裡的 `.get(&k).is_none()`，改為 `!contains_key(&k)` 後全 workspace 零警告。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0154-style-performance-2/stage3-mutants.toml`）：**27 / 27 抓到**（涵蓋 `style::bloom`、`style::rule_index` 與 `style::lib`），所有檔案已還原。
- **WPT**（`python3 scripts/test.py wpt --processes 6 css/selectors css/css-pseudo shadow-dom`）：**642 測試 / 2,265 項檢查，0 unexpected**（2,104 expected、161 skipped；debug build 每次 `covered`、`subject_bloom` 與 `key_bits` 皆交叉斷言）。
- **Reftest**（`python3 scripts/test.py reftest --no-build --processes 6`）：**168 / 168 通過，0 unexpected**。
- **`blink-perf`（`--against HEAD`，對照第 2 段 `55abbbf6`）**：4 頁有效 CSS 基準頁幾何平均 `0.976`（**−2.4%**；`ExplicitInheritance` 2.4 → 2.2 ms **−8.3%**、`SelectorCountScaling` 1118.5 → 1144.3 runs/s **+2.3%**、`PseudoClassSelectors` +0.4%、`ClassDescendantSelector` −1.5%）。
- **Speedometer 3.1（交流電，第 1–3 段累計 `e4bb84fd` vs `main` AC 基準 `f71fe7cc` 與 Chrome 152.0.7977.82）**：
  - 20 套件總時間：`648.3 → 612.2 ms`（**−36.1 ms / −5.6%**）；對 Chrome 幾何平均：`1.505× → 1.406×`（**−0.099×**）；19 套件進步、1 持平、0 退步（`NewsSite-Next` −6.2 ms、`NewsSite-Nuxt` −5.7 ms、`Charts-chartjs` −3.9 ms、`TodoMVC-WebComponents` −2.8 ms、`TodoMVC-ES6-Webpack` −2.3 ms、`Perf-Dashboard` −2.3 ms）。
  - `--sample` 拆解：`recalc_style` 自 `~85.1 → 61.05 ms/iter`（**−28.3%**，約 Chrome `32.2 ms` 的 `1.90×`），其中 matching（`matches_selector` + `Walk::matching`）`36.2 → 23.46 ms`（−35.2%）、`cascade_as`/`apply`/`adjust` `12.4 → 8.28 ms`（−33.2%）、`MatchedPropertiesCache` `7.2 → 5.58 ms`、`StyleBloom` 降至 `0.40 ms`、`prev_sibling_element` 為 `0.00 ms`（確認不需 `SiblingFilter`），`has_local_name` `0.00 ms` / `has_class` `0.46 ms`（確認不為 `subject_covered` fork `selectors`）。
- **完整階段驗證**：
  - `cargo test --workspace`：**62 個 test suite，5,928 passed，0 failed，1 ignored**
  - `cargo check --profile perf -p style`：通過
  - `cargo fmt --check`：通過
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。

### 第 4 段實驗與撤回紀錄（2026-12-04，macOS 26.7.3，Apple M4，AC 供電）

- **實驗內容**：在 `e4bb84fd` 之上完整實作走訪期按深度分層 8 筆 LRU `SharingCache`（歸納式 `parent_identity`、`RevalidationBuckets` + 32-bit `required_attr_bloom`、`tested_id_bloom`/`tests_id`、presentational hints、`assigned_slot`／`::slotted()`、`state_dependencies` 傳遞與祖先狀態選擇器重驗、DevTools `has_forced_pseudo_classes` 停用，及 debug 全量交叉比對）；初版通過 28/28 mutation test、workspace 5,940 測試、WPT 3,072 項檢查與 reftest 168/168。
- **兩輪 AC 實測數據（對照第 3 段 `e4bb84fd`）**：
  - **初版**：
    - `blink-perf`（4 頁 CSS）：幾何平均 `0.825`（−17.5%；`ExplicitInheritance` `2.2 → 1.0 ms` −54.5%、`SelectorCountScaling` +1.5%、`PseudoClassSelectors` −0.5%、`ClassDescendantSelector` −2.8%）。
    - Speedometer 3.1：`612.2 → 615.5 ms`（對 Chrome `1.406× → 1.415×`）；`--sample` `recalc_style` `61.05 → 60.22 ms/iter`（−0.83 ms）。
    - 臨時命中率診斷揭露 3 項瓶頸：(1) `DepthLru::insert` 每次 miss 搬移 7 × ~200B = 1.4 KiB，拖慢 `React-Stockcharts-SVG`（`miss_pres = 433`、0% 命中）與 `TodoMVC-Lit`（`_platform_memmove` +3.0 ms）；(2) `may_start` 連新建元素的 `transition` 也擋掉（`NewsSite` `skip_ins_trans = 150` 連帶造成 `miss_pid = 250–305`、`TodoMVC-React` `200`、`TodoMVC-Vue` `300` 導致 0% 命中）；(3) shadow host（`TodoMVC-Lit` 100 個 `<todo-item>`）排除導致子樹 `miss_pid = 299`。
  - **第 4b 驗收版（改零 `memmove` slot-indexed `DepthLru` + 區分 `may_animate` 與 `may_transition` 放行新建／未變更元素，不動 shadow host）**：
    - Speedometer 3.1：`618.3 ms`（`1.425×`，單次波動內；`NewsSite-Next` `52.1 → 51.2 ms` −0.9 ms、`NewsSite-Nuxt` `46.1 → 45.2 ms` −0.9 ms）。
    - `--sample` `recalc_style`：`61.05 → 57.75 ms/iter`（淨省 **3.30 ms/iter / −5.4%**，`matches_complex_selector_internal` 降至 7.44 ms；但 `React-Stockcharts-SVG` 9.30 ms + `Charts-observable-plot` 6.18 ms = 15.48 ms 完全無法受惠）。
- **結論**：在第 2 段 4-way MPC + 第 3 段快速 matching 之上，`SharingCache` 的 Speedometer 淨收益（3.30 ms/iter）未達維護 ~650 行共享與 revalidation 狀態的門檻，依 Blink 路線於 2026-12-04 退回 `e4bb84fd` 並改將第 5 段聚焦於全元素受益的通用單執行緒最佳化。

### 第 5 段（2026-12-04，macOS 26.7.3，Apple M4）

- **實作項目**：
  - **E1d**：`crates/css/src/property_set.rs` 為 `CssPropertyValueSet` 新增 1-byte 預計算 `flags`（`has_important`、`has_custom`、`has_font_size`，於 `from_values`／`set`／`remove_property` 同步維護，debug build 逐項斷言不變式）；`crates/style_resolver/src/cascade.rs` 重寫 `cascade_as` 移除 4 KiB 堆疊 `winners` 陣列，改為 Pass 1 倒序藉旗標 O(1) 收集 custom properties（< 8 筆線性去重、≥ 8 筆惰性 `FxHashSet`）與勝出的 `FontSize`（無 custom properties 時直接借用 `&parent.variables` 零複製），套用 `FontSize` 後寫入 32-byte `seen: Declared`（防止無效 `var()` 退回低優先級及 `calc(2em + 0px)` 重算），Pass 2 倒序映射 `physical_for` 直接套用並同步累計 `AuthorStyled`；`cascade_highlight` 同步改用 `has_custom`。
  - **E2a**：`crates/dom/src/form.rs` 新增 `EDITING_SEEN`（`Changes::seen` 最後一個空位）；`crates/dom/src/style.rs` 於 `Node::more` padding byte 新增 `HAS_STYLE_ATTRIBUTE`（節點維持 56B / 64B slot），`Cx::inline_style` 先查 `HAS_INLINE_STYLE` 並在 `HAS_STYLE_ATTRIBUTE == 0` 時跳過 `ElementData` 與屬性掃描；`crates/dom/src/lib.rs` 於 `attribute_value_by_id(names::ID)` 藉 `HAS_ID` 早退並新增不觸發 `style` 同步序列化的 `for_each_attribute_local`；`crates/dom/src/directionality.rs` 與 `crates/dom/src/editing.rs` 公開 `has_seen_dir`／`has_seen_content_editable` 並藉 `EDITING_SEEN` 短路 `content_editable`／`is_editable`；`crates/style_resolver/src/hints.rs` 將 `PresentationAttributeCache` 改為 `Box<[Declaration]>` + 單次查表 `extend_declarations`，`svg_hint` 由 61 項線性掃描改為 O(1) `match`；`crates/style/src/hints.rs` 單次取 `qualified_name`、無 hint 標籤且無 `dir`/`contenteditable` 時在 `attribute_count` 前早退（`<td>`/`<th>`/`<bdi>` 例外）、零配置 `dir_declarations` 與單趟零配置 `svg_declarations` 同步計算 `digest`。
  - **E3a**：`crates/style_resolver/src/cascade.rs` 將 `CachedBlock` + `CachedSource`（~48B）壓縮為 16-byte 6 變體枚舉 `CachedBlock::{RuleUaNormal, RuleUaImportant, RuleAuthorNormal, RuleAuthorImportant, HintsNormal, HintsImportant}`，簡化 `MatchedPropertiesCache::hash`，並將 `env: Option<Environment>` 上移至 `MatchedPropertiesCache` 層級、自 `CacheKey` 移除（改由 `StyleEngine::recalc_style` 開頭呼叫一次 `sync_environment` 檢查變更即整表清空、`cascade_blocks` 以 `debug_assert!` 守衛，熱路徑零 `Environment` 比對），`CacheEntry` 由 ~280B 縮至 ~112B。
  - **E4a**：`crates/style/src/rule_index.rs` 將頂層 subject 屬性（`AttributeInNoNamespaceExists`、`AttributeInNoNamespace`、`AttributeOther`）併入 64-bit `subject_bloom`（元素端由 `for_each_attribute_local` 填充），並新增 12-byte 平面指令 `EasyOp` 與 `RuleIndex::easy_ops`，藉由共用 `covered_or_easy: u32` 與尾端 padding `easy_len: u8` 維持 `BucketEntry` 剛好 40 bytes 不膨脹；`crates/style/src/lib.rs` 實作 `match_easy_selector`（純 `Descendant` 鏈貪婪零回溯、僅 `Child` 位於 `Descendant` 左側時遞迴回溯，守住 shadow root／document root 邊界）並於 debug build 對真假結果全量與 `matches_selector` 交叉斷言。
- **新增與更新測試**：
  - `css`：`property_set::tests::flags_track_important_custom_and_font_size_across_mutations`
  - `style_resolver`：`cascade::tests::direct_cascade_font_size_var_and_invalid_var_do_not_fall_through`、`cascade::tests::direct_cascade_many_custom_properties_flow_relative_and_author_styled`、`cascade::tests::compact_cached_block_distinguishes_origin_importance_and_clears_on_env_change`、`hints::tests::svg_hint_dispatch_covers_all_presentation_and_element_specific_attributes`
  - `dom`：`editing::fast_flags_track_id_inline_style_dir_and_contenteditable`
  - `style`：`rule_index::tests::attribute_subject_bloom_and_easy_selector_compilation`、`hints::dynamic_dir_bdi_contenteditable_and_svg_single_pass_hints`、`matching::attribute_subject_bloom_handles_present_absent_svg_case_and_cssom_style`、`matching::easy_selector_handles_compounds_backtracking_quirks_namespaces_and_shadow_boundaries`，並更新 `matching::few_selectors_are_matched` 與 `matching::pseudo_element_rules_are_in_their_elements_buckets`。
- **找到與修正的問題**：
  - 首輪 38 條 mutation test 抓到 25 條、第二輪抓到 35 條，逐一補齊真實測試空缺（空 `CssPropertyValueSet` 推入、`font-size: calc(2em + 0px)` 驗證 `seen.insert(FontSize)` 防重算、雜湊碰撞模擬直測 `CachedBlock::matches`、未經 `find` 直接 `add` 換環境清空、0 屬性 `<td>`/`<bdi>` 與帶前綴 `x:fill` SVG hint、`[*|data-ns]`/`[*|viewBox]` `AttributeOther`、SVG `<hgroup><p>` `EasyOp::HtmlNamespace`、直測 `compile_easy_component` 拒絕非 HTML `DefaultNamespace`，以及 `set_inline_style` 後直測 `for_each_attribute_local`）後，第三輪 **38 / 38 全數抓到**。
  - `clippy` 抓到 `crates/style_resolver/src/cascade.rs` 的 `clippy::op_ref`（`&***existing == &**name`），修正為 `***existing == **name` 後全 workspace 零警告。
  - `cargo test --workspace` 高併發執行期間，既有測試 `shell::resize_observers::the_device_pixel_content_box` 發生一次時序搶佔不穩定（於 `crates/renderer/src/render_thread.rs` 的 `assert_no_dom_task_lost` 裡，`scheduler.has_task(TaskQueues::ALL)` 與 `engine.has_dom_task_due_for(5.0)` 之間 `CrRendererMain` 被排程搶佔逾 5 ms 導致延遲 timer 看似逾期；與本段改動無關，單獨執行 0.77s 穩定通過）。
  - 首輪 `--sample` 抓出 `MatchedPropertiesCache::{find_hashed, add_hashed}` 逐元素比對 108B `Environment` 耗去 `1.24 ms/iter`（佔整個 MPC 30%），改為 `StyleEngine::recalc_style` 走訪前呼叫一次 `sync_environment` 並自 `CacheKey` 移除 `env`（`cascade_blocks` 留 `debug_assert!` 守衛，亦同步修正 `has_environment` 在 `perf` profile 下需常駐宣告），重跑 E3a 4/4 突變測試全數抓到且 `--sample` 中 `Environment::eq` 歸零（`0.00 ms/iter`）。
- **Mutation test**（`python3 scripts/test.py mutate rfcs/0154-style-performance-2/stage5-mutants.toml`）：**38 / 38 抓到**（涵蓋 `css::property_set`、`style_resolver::cascade`、`style_resolver::hints`、`dom::style`、`dom::lib`、`dom::editing`、`style::hints`、`style::rule_index` 與 `style::lib`；`sync_environment` 調整後重跑 `--only E3a` 4/4 抓到），所有檔案已還原。
- **WPT**（`python3 scripts/test.py wpt --processes 6 css/selectors css/css-cascade css/css-variables css/css-pseudo shadow-dom`）：**891 測試 / 3,072 項檢查，0 unexpected**（2,900 expected、172 skipped；`css/css-cascade` 未列於 `tests/wpt/include.txt`）。
- **Reftest**（`python3 scripts/test.py reftest --no-build --processes 6`）：**168 / 168 通過，0 unexpected**。
- **`blink-perf`（`--against HEAD`，對照第 3 段程式碼 `d6018c2d`）**：4 頁有效 CSS 基準頁幾何平均 `0.933`（**−6.7%**；`ExplicitInheritance` `2.3 → 1.9 ms` **−17.4%**、`SelectorCountScaling` `1145.5 → 1290.5 runs/s` **+12.7%**、`PseudoClassSelectors` `9667.1 → 9637.3 runs/s` −0.3%、`ClassDescendantSelector` `397.6 → 386.7 runs/s` −2.7%）。
- **Speedometer 3.1（交流電，第 1–5 段累計 vs 第 3 段 `e4bb84fd`、`main` AC 基準 `f71fe7cc` 與 Chrome 152.0.7977.82）**：
  - 20 套件中位數總時間：`648.3 → 612.2 → 603.4 / 609.6 ms`（兩輪交流電量測，對應 Chrome `407.8 / 411.3 ms`，對 Chrome 幾何平均 `1.397× / 1.408×`；較 `main` 累計降 **−38.7 至 −44.9 ms / −6.0% 至 −6.9%**，`TodoMVC-Backbone` 連續兩輪 `1.00×`、`TodoMVC-React-Redux` `1.06–1.07×`、`NewsSite-Next` `50.5 ms`、`NewsSite-Nuxt` `44.9–45.2 ms`、`React-Stockcharts-SVG` `52.3–52.5 ms` / `1.38×`）。
  - `--sample` 拆解（`sync_environment` 修正後完整 20 套件）：`recalc_style` 自 `~85.1 → 61.05 → 55.42 ms/iter`（第 5 段淨降 **−5.63 ms/iter / −9.2%**，比撤回的第 4b 版 Style Sharing Cache `57.75 ms` 再快 `2.33 ms`，較 `main` 累計 **−29.68 ms / −34.9%**；扣除單次動畫幀波動之非動畫 `recalc_style` 更自 `57.27 → 49.36 ms/iter` **−7.91 ms / −13.8%**）：
    - **E4a**：matching 合計 `23.46 → 20.79 ms`（**−2.67 ms**；`selectors::matches_selector` `13.62 → 9.99 ms` **−3.63 ms**，`EasySelector` `1.09 ms`）；
    - **E1d**：`cascade_as`/`apply`/`adjust` `8.28 → 6.58 ms`（**−1.70 ms / −20.5%**）；
    - **E2a**：presentation hints `6.55 → 5.04 ms`（**−1.51 ms**）＋ `inline_style` `0.61 → 0.20 ms`（**−0.41 ms**），合計 **−1.92 ms**；
    - **E3a**：`MatchedPropertiesCache` `5.58 → 4.15 ms`（**−1.43 ms / −25.6%**，`Environment::eq` 降至 **`0.00 ms`**）；
    - 套件降幅最大：`React-Stockcharts-SVG` `9.44 → 7.59 ms`（**−1.85 ms / −19.6%**）、`TodoMVC-ES6-Webpack` `2.20 → 1.62 ms`（−0.58 ms）、`TodoMVC-React-Redux` `1.64 → 1.06 ms`（−0.58 ms）、`Charts-observable-plot` `5.83 → 5.27 ms`（−0.56 ms）、`TodoMVC-Preact` `1.66 → 1.18 ms`（−0.48 ms）、`Perf-Dashboard` `3.54 → 3.07 ms`（−0.47 ms）、`TodoMVC-WebComponents` `2.17 → 1.73 ms`（−0.44 ms）、`NewsSite-Next` `8.27 → 7.87 ms`（−0.40 ms）、`TodoMVC-Lit` `4.12 → 3.74 ms`（−0.38 ms）。
- **完整階段驗證**：
  - `cargo test --workspace`（連同 `shell::resize_observers::the_device_pixel_content_box` 隔離重跑與剩餘 crates `site`、`sql`、`style`、`style_resolver`、`text`、`trace_event`、`ui`、`viz`）：全數通過
  - `cargo check --profile perf -p dom -p css -p style_resolver -p style`：通過
  - `cargo fmt --check`：通過
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。
