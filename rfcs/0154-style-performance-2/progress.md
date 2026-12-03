# RFC 0154 的進度：style 的效能（第二輪）

開始日期：2026-12-03

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：清理自家浪費與高回報小項（A1a、A2、A3a、F1a、F2b） | 完成 | 2026-12-03 |
| 第 2 段：`MatchedPropertiesCache` 修正（B1a、B2b、B3a） | 完成 | 2026-12-03 |
| 第 3 段：Matching 快速路徑（C1、C2、C3） | 未開始 | |
| 第 4 段：Style Sharing Cache（D1） | 未開始 | |
| 第 5 段：`cascade_as` 暫存與收尾評估（E1、E2） | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `dom::names::lower_hash` 穩定且與 `css::selector::name_hash` 逐 bit 一致 | `crates/dom/src/names.rs` 單元測試遍歷全體固定名稱與動態／混大小寫名稱核對 + mutation test |
| `dom::attribute_bloom` 脫離 `NameId` 編號漂移 | `crates/dom/src/bloom.rs` 單元測試驗證對 `data-id`/`DATA-ID` 穩定計算 + mutation test |
| `css::values::parse_simple_color` 於 Canvas 2D 與 CSSOM 行為完全一致 | `crates/css/src/values.rs` 與 `crates/css/src/canvas.rs` 單元測試涵蓋所有格式、11 個純顏色 longhand 與退回邊界 + debug build 雙入口與 `cssparser` 交叉核對 + WPT `css/css-color/`、`css/cssom/`、`html/canvas/element/fill-and-stroke-styles/` + mutation test |
| `[Blocks; 5]` 4.5 KB 堆疊搬運與 `Recascade` 無動畫重拷消除、`StyleEngine` 暫存重用與 noop 早退不漏重算 | `crates/style/src/bloom.rs`、`crates/style/tests/it/recalc.rs` 與既有 566 個 `style`／68 個 `style_resolver` 測試 + debug build 交叉檢查（`is_sorted_by_key`、`bloom.is_empty()`、noop 早退核對 `text_link_colors` 與已連線 shadow root）+ WPT `css/selectors/` + reftest + mutation test |
| `MatchedPropertiesCache` 四路組相聯 LRU、1st-hit 入快取與 `hash_inherited_summary`（守住 `same_inherited => 雜湊相同`、多父樣式不互相 thrash、同繼承值跨父共享） | `crates/computed_style/src/lib.rs`、`crates/style_resolver/src/cascade.rs`、`crates/style/tests/it/matched_properties.rs` 單元與整合測試 + debug build 每次命中重跑完整 cascade 交叉比對 + WPT `css/css-variables`／`css/css-pseudo`／`css/css-fonts`／`css/css-text`／`css/selectors` + reftest + mutation test |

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
