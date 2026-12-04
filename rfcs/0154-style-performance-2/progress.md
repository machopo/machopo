# RFC 0154 的進度：style 的效能（第二輪）

開始日期：2026-12-03
完成日期：2026-12-04（macOS 26.7.3，Apple M4）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：清理自家浪費與高回報小項（A1a、A2、A3a、F1a、F2b） | 完成 | 2026-12-03 |
| 第 2 段：`MatchedPropertiesCache` 修正（B1a、B2b、B3a） | 完成 | 2026-12-03 |
| 第 3 段：Matching 快速路徑（C1a、C2a、C3a） | 完成 | 2026-12-03 |
| 第 4 段：Style Sharing Cache（D1） | 不採納（實測後撤回） | 2026-12-04 |
| 第 5 段：Blink 路線通用單執行緒最佳化（E1d、E2a、E3a、E4a） | 完成 | 2026-12-04 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 名稱雜湊與 `SelectorQuery` | `dom::names::lower_hash` 與 `css::selector::name_hash` 逐 bit 一致；`dom::attribute_bloom` 脫離 `NameId` 編號漂移 | `cargo test -p dom --lib names::tests`、`cargo test -p dom --lib bloom::tests` + `stage1-mutants.toml` |
| 簡單顏色快速解析 | `css::values::parse_simple_color` 於 Canvas 2D 與 CSSOM 11 個純顏色 longhand 行為一致、複雜／非法輸入保守退回 `cssparser` | `cargo test -p css --lib values::tests`、`cargo test -p css --lib canvas::tests` + debug build 雙入口與 `cssparser` 交叉核對 + WPT `css/css-color/`、`css/cssom/`、`html/canvas/element/fill-and-stroke-styles/` + `stage1-mutants.toml` |
| Walk 暫存重用與早退 | 消除 `[Blocks; 5]` 4.5 KB 搬運與 `Recascade` 無動畫重拷、`StyleEngine` 保留 `initial`/`StyleBloom`/`matched_multi` 與 O(1) noop 早退不漏重算 | `cargo test -p style --lib bloom::tests`、`cargo test -p style --test it recalc::` + debug build 交叉檢查（`is_sorted_by_key`、`bloom.is_empty()`、noop 核對 `text_link_colors` 與已連線 shadow root）+ `stage1-mutants.toml` |
| `MatchedPropertiesCache` | 四路組相聯 LRU、1st-hit 入快取、`hash_inherited_summary`（守住 `same_inherited => 雜湊相同`）、16-byte 6 變體 `CachedBlock` 與走訪層級 `sync_environment`（查詢熱路徑零環境比對） | `cargo test -p computed_style --lib`、`cargo test -p style_resolver --lib cascade::tests`、`cargo test -p style --test it matched_properties::` + debug build 每次命中重算交叉核對與 `has_environment` 斷言 + WPT `css/css-variables`／`css/css-pseudo`／`css/css-fonts`／`css/css-text`／`css/selectors` + `stage2-mutants.toml`、`stage5-mutants.toml` |
| Matching 快速路徑 | 直接掃桶免 `candidates` 複製排序、`key_bits`、64-bit `subject_bloom`（含頂層屬性）、`covered` 短路、40-byte `BucketEntry` 內嵌平面 `EasySelector`（`EasyOp`）與 `StyleBloom` 512-byte L1 bitset 鏡像 | `cargo test -p style --lib bloom::tests`、`cargo test -p style --lib rule_index::tests`、`cargo test -p style --test it matching::` + debug build 每次 `covered` 命中、`EasySelector` 真假結果、`subject_bloom` 拒絕與 `key_bits` 跳桶全量交叉斷言 + WPT `css/selectors`／`css/css-pseudo`／`shadow-dom` + reftest + `stage3-mutants.toml`、`stage5-mutants.toml` |
| 直接套用 cascade 與 DOM／Hints 快路徑 | 無 4 KiB `winners` 陣列直接套用 `cascade_as`（`CssPropertyValueSet` 預計算旗標、惰性 `variables` 借用、`FontSize` 佔位防無效 `var()` 退回與 `calc(2em + 0px)` 重算）、DOM 單調快速旗標（`HAS_ID`、`HAS_STYLE_ATTRIBUTE`、`DIRS_SEEN`、`EDITING_SEEN`、`for_each_attribute_local`）、HTML hints 早退與 SVG 單趟零配置 hints（O(1) `svg_hint` + `Box<[Declaration]>` 快取） | `cargo test -p css --lib property_set::tests`、`cargo test -p style_resolver --lib cascade::tests`、`cargo test -p style_resolver --lib hints::tests`、`cargo test -p dom --test it editing::`、`cargo test -p style --test it hints::` + debug build 旗標與 `digest` 斷言 + WPT `css/css-variables` + reftest + `stage5-mutants.toml` |

## 做過的檢查

以下均於 2026-12-03 至 2026-12-04 在 macOS 26.7.3（Apple M4，AC 供電，`rust-toolchain.toml` 釘住之 toolchain）執行：

- **Mutation test（合計 114 / 114 抓到，原檔均已還原）**：
  - `stage1-mutants.toml`：**28 / 28**（涵蓋 `dom::names`、`dom::bloom`、`style::bloom`、`css::values`、`css::canvas`、`css::property_set`、`css::properties`、`style_resolver::animation_style`、`style::lib`）。
  - `stage2-mutants.toml`：**21 / 21**（涵蓋 `computed_style::ComputedStyle::{same_inherited, hash_inherited_summary}`、`style_resolver::cascade::{MatchedPropertiesCache, CacheEntry}`）。
  - `stage3-mutants.toml`：**27 / 27**（涵蓋 `style::bloom`、`style::rule_index`、`style::lib`）。
  - `stage5-mutants.toml`：**38 / 38**（涵蓋 `css::property_set`、`style_resolver::cascade`、`style_resolver::hints`、`dom::style`、`dom::lib`、`dom::editing`、`style::hints`、`style::rule_index`、`style::lib`，含 `sync_environment` 調整後重跑 E3a 4/4）。
- **實作期間抓到並修掉的問題**：
  - `sanity.py boundary` 抓到第 1 段初版將 `INITIAL_STYLE` 寫成 process-wide `static`，改為 `StyleEngine::initial` 欄位後通過。
  - 各段突變測試逐輪揭露多處冗餘守衛與真實測試空缺（第 1 段 noop 早退冗餘檢查改為 `debug_assert!`；第 2 段補 `LineHeight::Number` 異值分離；第 3 段補 quirks 飽和 `element_bloom` 與 `parts::` 測試；第 5 段補空 `CssPropertyValueSet` 推入、`font-size: calc(2em + 0px)` 驗證 `seen.insert(FontSize)` 防重算、雜湊碰撞模擬直測 `CachedBlock::matches`、0 屬性 `<td>`/`<bdi>` 與 `x:fill` SVG hint、`[*|data-ns]`/`[*|viewBox]` `AttributeOther`、SVG `<hgroup><p>` `EasyOp::HtmlNamespace`、直測拒絕非 HTML `DefaultNamespace` 與 `set_inline_style` 後直測 `for_each_attribute_local`）。
  - 第 5 段首輪 `--sample` 抓出 `MatchedPropertiesCache::{find_hashed, add_hashed}` 每元素比對 84B `Environment` 耗去 `1.24 ms/iter`（佔 MPC 30%），上提至 `StyleEngine::recalc_style` 開頭一次 `sync_environment` 後歸零（`0.00 ms/iter`），同步修正 `has_environment` 於 `perf` profile 的編譯可見性。
  - 高併發跑 `cargo test --workspace` 時既有測試 `shell::resize_observers::the_device_pixel_content_box` 曾因 `CrRendererMain` 被排程搶佔逾 5 ms 觸發一次 `assert_no_dom_task_lost` 時序波動（與本份無關，單獨執行 0.77s 穩定通過）。
- **第 4 段 Style Sharing Cache 實驗與撤回紀錄（2026-12-04）**：
  - 於第 3 段 `e4bb84fd` 上完整實作按深度分層 8 筆 LRU `SharingCache`（含 `RevalidationBuckets`、`required_attr_bloom`、`tests_id`、presentational hints、`assigned_slot`／`::slotted()`、`state_dependencies` 傳遞與 debug 全量交叉核對），並針對首輪實測瓶頸補做零 `memmove` slot-indexed `DepthLru` 與 `may_animate`/`may_transition` 分離。
  - 兩輪 AC 實測在 `blink-perf` 的 `ExplicitInheritance` 降 54.5%（`2.2 → 1.0 ms`），但 Speedometer 3.1 的 `recalc_style` 僅淨省 `3.30 ms/iter`（`61.05 → 57.75 ms`，整體 20 套件 `615.5 / 618.3 ms` 落入雜訊內，且對佔 27% 的 SVG 圖表零收益）。依 Blink 路線退回 `e4bb84fd`，轉向第 5 段通用最佳化（最終實測 `55.42 ms/iter` 更勝第 4b 版 `2.33 ms/iter`）。
- **WPT 與 Reftest**：
  - WPT：涵蓋 `css/css-color`、`css/cssom`、`css/selectors`、`css/css-variables`、`css/css-pseudo`、`css/css-fonts`、`css/css-text`、`shadow-dom`、`html/canvas/element/fill-and-stroke-styles`（最終段 891 測試 / 3,072 項檢查，0 unexpected；各段均 0 unexpected）。
  - Reftest（`python3 scripts/test.py reftest --no-build --processes 6`）：**168 / 168 通過，0 unexpected**。
- **`blink-perf`（4 頁有效 CSS 基準頁：`PseudoClassSelectors`、`ClassDescendantSelector`、`SelectorCountScaling`、`ExplicitInheritance`）**：
  - 第 2 段 vs 第 1 段：幾何平均 `0.998`（−0.2%）；
  - 第 3 段 vs 第 2 段：幾何平均 `0.976`（−2.4%，`ExplicitInheritance` −8.3%、`SelectorCountScaling` +2.3%）；
  - 第 5 段 vs 第 3 段：幾何平均 **`0.933`（−6.7%**，`ExplicitInheritance` `2.3 → 1.9 ms` **−17.4%**、`SelectorCountScaling` `1145.5 → 1290.5 runs/s` **+12.7%**）。
- **Speedometer 3.1 與 `--sample`（AC 供電，對照 `main` `f71fe7cc` 與 Chrome 152.0.7977.82）**：
  - 20 套件中位數總時間：`648.3 ms`（`1.505×`）→ 第 3 段 `612.2 ms`（`1.406×`）→ 第 5 段最終兩輪 `603.4 / 609.6 ms`（對應 Chrome `407.8 / 411.3 ms`，幾何平均 **`1.397× / 1.408×`**，較 `main` 累計降 **−38.7 至 −44.9 ms / −6.0% 至 −6.9%**；`TodoMVC-Backbone` 連續兩輪 `1.00×`、`TodoMVC-React-Redux` `1.06–1.07×`、`NewsSite-Next` `50.5 ms`、`NewsSite-Nuxt` `44.9–45.2 ms`、`React-Stockcharts-SVG` `52.3–52.5 ms`）。
  - `--sample` `recalc_style`（20 套件）：`~85.1 ms` → 第 3 段 `61.05 ms` → 第 5 段最終 **`55.42 ms/iter`**（累計 **−29.68 ms / −34.9%**；非動畫 `recalc_style` `57.27 → 49.36 ms/iter`）。各子項（第 3 段 → 第 5 段最終）：matching `23.46 → 20.79 ms`（`selectors::matches_selector` `13.62 → 9.99 ms`、`EasySelector` `1.09 ms`）、`cascade_as`/`apply`/`adjust` `8.28 → 6.58 ms`、presentation hints `6.55 → 5.04 ms`＋`inline_style` `0.61 → 0.20 ms`、`MatchedPropertiesCache` `5.58 → 4.15 ms`（`Environment::eq = 0.00 ms`）、`StyleBloom` `0.38 ms`。
- **最終全工作區驗證（2026-12-04，macOS 26.7.3，Apple M4）**：
  - `cargo test --workspace`：**62 個 test suite，5,938 passed，0 failed，1 ignored**（高併發執行期間既有測試 `shell::webdriver::frames_of_another_site_are_worked_in` 出現一次跨行程子頁尚未進入視窗之時序波動，單獨執行 2.51s 穩定通過）
  - `cargo check --profile perf -p computed_style -p css -p dom -p style_resolver -p style`：通過
  - `cargo fmt --check`：通過
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過（零警告）
  - `python3 scripts/sanity.py`（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。
