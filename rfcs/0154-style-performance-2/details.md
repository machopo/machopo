# RFC 0154 的細節：style 的效能（第二輪）

這份是 `README.md` 的補充，放支撐它的實測數據、與 Ladybird／Chromium／Stylo 的逐項程式碼對照，以及未選或暫緩做法的完整分析。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 2026-12-03 實測拆解

環境：`main` `f71fe7cc`（`perf` profile：ThinLTO、無 PGO、獨立 renderer process），Chrome for Testing `152.0.7977.82`（ThinLTO 加 PGO），macOS 26.7.3（arm64）、Apple M4（10 核、AC 供電、Metal GPU）。
工具：`bench.py speedometer`（20 個 default suite、10 iteration）、`--trace --iterations 5`、`--sample --iterations 5`（`samply`，1000 Hz，只留 renderer main thread 在 runner 計時區間內的樣本並縮放回不取樣的中位數 648.3 ms）。

### 1. `categories.py` 的 `style`（91.5 ms）依呼叫入口拆解

| 入口 | 耗時（ms） | 說明 |
| --- | ---: | --- |
| `StyleEngine::recalc_style` | 77.9 | 加上其在 `DOM`／`GC` 內呼叫的函式，inclusive 共 **85.1 ms** |
| `SelectorQuery`（`querySelector` / `matches`） | 6.4 | inclusive `query_first` 8.4 ms；`TodoMVC-JavaScript-ES6-Webpack-Complex-DOM` 單獨佔 3.3 ms |
| Canvas 2D（`parse_canvas_color` → `cssparser`） | 4.3 | 主要在 `Charts-chartjs`（3.8 ms）與 `Perf-Dashboard` |
| Animations / transitions（`recalc_style` 外） | 1.4 | |
| CSSOM / inline style 解析 | 0.7 | |
| 其他（layout 讀 style 等） | 0.8 | |

### 2. `StyleEngine::recalc_style`（inclusive 85.1 ms）子階段與主要熱點

| 子階段 | ms | 佔比 | 關鍵函式與觀察 |
| --- | ---: | ---: | --- |
| 1a. `Walk::blocks`（扣掉 `selectors::matching`） | 21.0 | 24.7% | `<self>` 11.7（`RuleIndex::collect` 查表、dedup、bloom、pseudo 檢查）、`RuleData` 排序（`smallsort`/`ipnsort`/`quicksort`）2.8、`_platform_memmove` 1.9、`Cx::class_names` 1.9、`push_block` 1.4、`attribute_value_by_id` 0.5 |
| 1b. `selectors::matching` | 15.2 | 17.8% | `matches_complex_selector_internal` 15.2（含 `match_non_ts_pseudo_class` 0.7、`attr_matches` 0.6、`matches_complex_selector_list` 0.6） |
| 2b. `cascade_as` / `apply` / `ComputedStyle` 建構 | 12.4 | 14.6% | `cascade_as` 3.9、`rare_mut` 1.5、`ComputedStyle::clone` 1.1、`cascade_blocks::{closure#2}` 1.0、`inherit` 0.8、`initial` 0.8、`adjust` 0.7、`SvgStyle::inherit` 0.4、`rare_inherited_mut` 0.4 |
| 2c. `Walk::cascade` / `Recascade` 搬運開銷 | 8.8 | 10.3% | `Walk::cascade` 內 `_platform_memmove` **4.7 ms**（`[Blocks; 5]` 按值回傳 ~4.5 KB）、`Recascade::cascade` 1.5（再 clone 一次 `SmallVec`）、`Walk::cascade` `<self>` 1.4、`Control::for_element` 0.4 |
| 7. 走樹（`Walk::children` / `element` / `PartialEq`） | 7.6 | 9.0% | `Walk::children` 4.2、`ComputedStyle` 與欄位 `PartialEq` 合計 ~1.8、`selector_flags` 0.4、`removed_since_styled` 0.2 |
| 2a. `MatchedPropertiesCache` | 7.2 | 8.5% | `CacheEntry::matches` 2.6、`hash` 1.6、`add` 1.0、`find` 0.5（`hash` 不含 parent，單槽 thrashing） |
| 3. Presentation / SVG hints | 4.3 | 5.1% | `Charts-observable-plot` 1.8、`React-Stockcharts-SVG` 1.5 |
| 2d. Animate / transitions | 3.6 | 4.3% | `css::interpolate::visit` 0.6、`ElementAnimations::style_change` 0.6、`LonghandId::animation_type` 0.6、`animation_style::style_change` 0.3 |
| 4. `StyleBloom` push / pop | 2.4 | 2.8% | 每次 `each_hash` 經 `names::get` 取字串重算 `name_hash` 並查 `ID` 屬性 |
| 8. `recalc_style` 設定／其他 | 1.6 | 1.9% | `Arc::new(ComputedStyle::initial())`、`StyleBloom::new()`（8 KB 清零）等 |
| 6. Sheet 收集／`RuleIndex::new` | 0.6 | 0.7% | |
| 5. Invalidation（sets / sheet diff） | 0.3 | 0.4% | |

### 3. 前 10 大 suite 的 `recalc_style` 組成與雙邊呼叫次數分布

下表左側為 `samply` 拆解的 `recalc_style` inclusive ms（括號為 Chrome `--trace` 的 `style` ms），右側為雙邊 trace 中 `Document::UpdateStyle` 與 `Document::recalcStyle` 每 iteration 的呼叫次數及「≥ 0.5 ms 大批次 / < 0.5 ms 小呼叫」耗時（ms）：

| Suite | machopo `recalc_style`（Chrome） | machopo 次數（大 / 小 ms） | Chrome 次數（大 / 小 ms） | 主要子階段 |
| --- | ---: | --- | --- | --- |
| NewsSite-Next | 15.0（4.7） | 624（7.64 / 6.72，含 471 noop） | 146.6（2.19 / 2.11） | 1b 3.6、2a 2.6、1a 2.3、7 2.0 |
| NewsSite-Nuxt | 13.6（4.2） | 635（7.28 / 6.67，含 481 noop） | 151.4（1.03 / 2.81） | 1a 3.0、2b 2.7、2a 1.8、1b 1.7 |
| React-Stockcharts-SVG | 8.8（3.3） | 229（6.16 / 3.79，含 199 noop） | 27.0（0.43 / 2.75） | 2b 2.4、2c 1.5、3 1.5、1a 1.4 |
| Charts-observable-plot | 6.5（2.1） | 12（7.06 / 0.08） | 5.0（1.65 / 0.45） | 3 1.8、1a 1.1、1b 1.1、2b 1.1 |
| TodoMVC-WebComponents | 5.2（1.4） | 24（4.12 / 0.21） | 3.4（1.56 / 0.05） | 2b 1.1、2c 0.9、1a 0.9、2a 0.6 |
| TodoMVC-Lit-Complex-DOM | 5.1（1.6） | 14（4.98 / 0.10） | 5.4（1.67 / 0.08） | 1a 1.7、2b 1.6、2c 0.7、7 0.4 |
| Perf-Dashboard | 5.1（1.1） | 2,942（1.14 / 3.75，含 2,810 noop） | 110.0（0.00 / 0.84） | 1b 1.2、7 1.1、1a 0.8、2b 0.6 |
| TodoMVC-Vue | 3.6（1.7） | 24（2.67 / 0.18） | 3.4（1.90 / 0.04） | 1a 1.6、1b 0.6、7 0.5、4 0.2 |
| TodoMVC-Backbone | 3.1（1.1） | 42（—） | — | 1a 0.9、1b 0.7、2b 0.6、2c 0.6 |
| TodoMVC-ES6-Webpack | 2.9（1.4） | 24（2.65 / 0.16） | 3.4（1.60 / 0.03） | 1a 1.6、1b 0.8、2c 0.4 |

關鍵觀察：

1. **大批次佔 ~68%，高頻小呼叫佔 ~32%**：NewsSite-Next/Nuxt 各有 ~147 次 20–100 µs 的小重算（由 `scroll_element` 與 `getBoundingClientRect` 觸發，各耗 6.4–6.5 ms），Perf-Dashboard 有 ~130 次小重算（由 `clientWidth` 觸發，耗 3.3 ms）外加 2,810 次空呼叫（0.45 ms）。
2. **`[Blocks; 5]` 搬運純屬意外開銷**：`crates/style_resolver/src/cascade.rs` 的 `Blocks<'a> = SmallVec<[Block<'a>; 16]>` 單個約 912 bytes，5 個按值回傳等於每個元素搬 4.5 KB；加上 `Recascade::cascade` 無條件把 `self.blocks` 再 clone 一次，共吃掉 8.8 ms。

## 與 Ladybird、Chromium、Stylo 的對照

2026-12-03 檢視 Ladybird `master`（`Libraries/LibWeb/Rust/src/css/style/`，最新一批 2026-12-02 commit `5139dc9b5f` 至 `333aa74c2f`，以及 `Documentation/Style/StyleEngine.md`、`RustCSSMigration.md`）。Ladybird 在 StyleBench 跑贏 Chrome 3 倍以上來自六層疊加：

| 技術 | Ladybird 實作 | Chromium / Blink | Firefox / Stylo | machopo 現況 | 本 RFC 處置 |
| --- | --- | --- | --- | --- | --- |
| **Bucket 快速過濾與短路** | `pipeline/matching.rs` + `rules.rs`：64-bit `Buckets::key_bits()`、entry 內嵌 64-bit `subject_bloom`、`covered` / `subject_covered` 跳過 selector 評估、per-pass `stamp` 去重不排序 | `ElementRuleCollector` 掃 bucket 不排序候選（命中後再排）＋`EasySelectorChecker` 平面快路徑 | `SelectorMap` + `Rule` fast path | 複製進 `candidates` + `sort_unstable` + `dedup`，全部走 `selectors::matching` | **第 3、5 段採用**（直接掃桶免排序＋`multi_selector` 命中合併＋`key_bits`＋含頂層屬性的 64-bit `subject_bloom`＋`covered`＋平面 `EasySelector`；實測不為 `subject_covered` fork `selectors`） |
| **祖先／兄弟 Bloom** | `pipeline/bloom.rs`：counting array 旁加 512-byte L1 `bits: [u64; 64]` 鏡像、12-byte 內嵌 `AncestorHashes`、256-bit `SiblingFilter` | `SelectorFilter`（8 KB counting array） | `StyleBloom`（`selectors::bloom::BloomFilter`，8 KB） | 每次 `recalc_style` 新建 `StyleBloom`（8 KB）、每次 `push` 重查字串算 hash | **第 1、3 段採用**（跨次重用＋`NameId` 雜湊表＋512-byte L1 bitset 鏡像；實測 `prev_sibling_element` 為 `0.00 ms`，不做 `SiblingFilter`） |
| **Style Sharing Cache** | `pipeline/sharing.rs`：每執行緒 16 筆 LRU、歸納式 `parent sharing_identity` + `revalidation` 規則清單，連 pseudo-element 共用 | 已移除（靠 MPC + `DataRef`） | Style Sharing Cache（LRU + revalidation） | 無 | **第 4 段實測後撤回**（兩輪 AC 實測淨省 3.30 ms/iter 不敵 ~650 行維護成本，改走 Blink 路線） |
| **Matched Properties / Declarations Cache** | `pipeline/matched_declarations.rs`：5-way cache-line bucket、無鎖跨執行緒跨 pass、兩階段（matched rule IDs → cascade winners）、key 含父繼承群組指標 | `MatchedPropertiesCache`（多路、full + partial hit） | Rule Tree + 繼承群組共用 | 單槽 `FxHashMap<u64, CacheEntry>`，hash **不含 parent**，易 thrashing | **第 2、5 段採用**（`1024 × 4` 四路組相聯 LRU＋1st-hit＋`hash_inherited_summary`＋16-byte 6 變體 `CachedBlock`＋走訪層級 `sync_environment`；不做兩階段） |
| **Cascade / ComputedStyle** | `pipeline/cascade.rs` + `compute.rs` + `drive.rs`：>16 block 不排序寫 `MaybeUninit`、靜態值預計算、CoW `StyleGroups` + `GroupCache` | `CascadeMap` 固定陣列 + `DataRef` 全分組 | `StyleBuilder` + 25 組 `Arc` style struct | `[Blocks; 5]` 按值回傳 4.5 KB、`Recascade` 重拷、stack 清零 `winners`、5 組共用的 `ComputedStyle` | **第 1、5 段採用**（消除 `[Blocks; 5]` 搬運＋改以 32-byte `Declared` 位元圖直接套用、移除 4 KiB `winners` 陣列；全分組放「之後的可能」） |
| **規則級增量重比對** | `pipeline/invalidation.rs` + `traversal.rs`：每個元素存 `MatchList`，變更時只重測受影響的 `Reasons` entry，搭配 `flipped_reasons_lose` 早停 | Invalidation Set（重比對整個元素） | Invalidation（重比對整個元素） | Invalidation Set（0.3 ms） | **放「之後的可能」**（68% 為新建大批次，先量小呼叫 `old.is_some()` 比例再決定） |
| **SoA DOM 投影 + 多執行緒** | `pipeline/projection.rs`（64 列 chunk CoW SoA + 64-bit 子樹 Bloom）+ `rayon` 4 階段平行化（traversal ≥ 64 元素、invalidation、rule_changes、install） | 單執行緒直接讀 Oilpan DOM | `rayon` work-stealing 平行走訪（直接讀 Gecko DOM） | 單執行緒直接讀 `elise` GC DOM | **放「之後的可能」**（單執行緒先把差距吃掉 70%–85%，避免雙份 DOM 投影代價） |
| **Canvas 2D 簡單顏色解析** | `libweb_rust/src/lib.rs` 的 `parse_simple_color_ascii` / `utf16` | `CSSParser::ParseColor` 內建 fast path（`CSSParserFastPaths::ParseColor`） | 同 Blink 概念的 fast path | 一律開 `cssparser::Parser`（4.3 ms） | **第 1 段採用** |

## 為什麼不直接採用或 fork Ladybird 或 Stylo

檢查 Ladybird `Libraries/LibWeb/Rust/Cargo.toml` 與 `src/lib.rs` 後確認直接複用或 fork 不可行：

1. **單體結構與私有依賴**：`css/style` 不是獨立 crate，而是單體 `libweb_rust` 裡的一個內部模組，與 `dom`、`html`、`css`、`animations`、`layout`、`painting`、`render_state`、`svg` 共享 `pub(crate)` 內部型別，並依賴 `ak`、`libcompositing_rust`、`libgc_api`、`libgfx_rust`、`libipc_rust`、`liburl_rust`、`libxml_rust`、`ladybird_allocator` 等 Ladybird 內部 crate（連單元測試都需 `gc_test_stubs`、`gfx_test_stubs`、`url_test_stubs` 補 C++ 符號）。
2. **重度 C++ FFI 與 `unsafe`**：僅 `Libraries/LibWeb/Rust/src/css/style/` 內就包含數百處 `bridge::` / `Ffi*` / `extern "C"` / `unsafe`（含 raw pointer `StyleGroups::adopt`、`MaybeUninit`、`AtomicPtr` 與 `Properties.json` build-time codegen）。machopo 規定 `unsafe` 僅限 `crates/bindings` 與 `crates/ipc`（`docs/architecture.md` 的「V8 和 `unsafe` 的位置」），直接導入違反此底線。
3. **資料流與型別邊界不相容**：Ladybird 的 style 輸出直接寫進其專屬的 `StyleGroups` 與 layout arena column；若硬接進 machopo，需要在邊界做 `elise` DOM ↔ `Projection` 與 `StyleGroups` ↔ `ComputedStyle` 雙向轉換，同時維護兩套 CSS property 定義，額外成本與記憶體開銷會抵銷大半收益，且無法跟隨上游同步。
4. **授權差異**：Ladybird 為 `BSD-2-Clause`，machopo 為 `MIT OR Apache-2.0`；借鏡公開設計思路以 safe Rust 自行實作則完全無此負擔。
5. **Servo `stylo`**：雖為獨立 crate，但同樣連帶綁定自己的 CSSOM／parser／computed values 並含大量 `unsafe`，與 machopo 照 Chromium 分層且 `style` 零 `unsafe` 的設計衝突。

## 未選或暫緩做法的完整分析

### 1. 規則級增量重比對（Ladybird `Reasons` + `flipped_reasons_lose`）

- **原理**：每個元素的 `Record` 保存上次命中的排序規則編號陣列（`MatchList`）。invalidation 不只標記「元素要重算」，而是算出精確的 `(element, rule_entry_id)` 清單。走訪時只重測清單上的那幾條規則，沒有任何一條翻盤就直接沿用舊 style；即使翻盤，若翻盤的規則在每個宣告的屬性上都輸給既有更高優先規則（`flipped_reasons_lose`），也只更新 `MatchList` 而不重做 cascade。
- **為何暫緩**：
  - StyleBench 大量測試在數千節點樹上反覆切換單一 class／attribute，因此 `Reasons` 效益極高。
  - 在 machopo 目前的 Speedometer 實測中，68% 的 style 時間在新建子樹或整頁切換的大批次（`old == None`，無既有 `MatchList` 可沿用），invalidation 本身僅 0.3 ms；且保存每元素的 `MatchList` 會增加常駐記憶體與規則變更時的維護複雜度。
  - 留待後續針對 NewsSite-Next/Nuxt（各 147 次小呼叫）與 Perf-Dashboard（130 次小呼叫）實測 `old.is_some()` 佔比與翻盤率，確認仍有可觀收益時再立項。

### 2. SoA DOM 投影 + `rayon` 多執行緒平行化

- **原理**：DOM mutation 時同步寫入平鋪的 CoW SoA 欄位（`Projection`），使 style 期間不碰 GC 物件且天然 `Send + Sync`，再以 `rayon` 對走訪（≥ 64 元素）、invalidation、rule 變更與安裝平行化。
- **為何暫緩**：
  - machopo 的 DOM 節點位於 `elise` GC heap（`NodeRef<'gc>` 非 `Send + Sync`），要平行化必須額外維護一份同步的 SoA 投影（或在 recalc 前拷貝 snapshot），直接增加 DOM 寫入成本（可能拖慢 jQuery 與 ES6-Webpack）與記憶體峰值。
  - 本份單執行緒優化已將 `recalc_style` 由 ~85.1 ms 壓降至 55.4 ms/iter，留待後續若目標推進至超大 DOM 樹多核吞吐量（如 StyleBench）再評估。

### 3. `ComputedStyle` 全部分組（RFC 0059 5c）

- 目前 `ComputedStyle` 已有 5 個共用群組（`rare`、`rare_inherited`、`font`、`backgrounds`、`svg`），全部分組需修改 `layout`、`paint`、`style` 約 640 處讀寫點；本份透過直接套用 `cascade_as` 與 4-way MPC 已將 `cascade_as`/`apply`/`adjust` 壓至 6.58 ms/iter，留待未來它再度成為最大瓶頸時再決定是否重啟。

## 參考資料

- Ladybird style engine（2026-12-02 `master`）：`LadybirdBrowser/ladybird` 的 `Documentation/Style/StyleEngine.md`、`Documentation/Style/RustCSSMigration.md`、`Libraries/LibWeb/Rust/Cargo.toml`、`Libraries/LibWeb/Rust/src/lib.rs`，以及 `Libraries/LibWeb/Rust/src/css/style/pipeline/`（`matching.rs`、`bloom.rs`、`sharing.rs`、`matched_declarations.rs`、`cascade.rs`、`rules.rs`、`invalidation.rs`、`traversal.rs`、`projection.rs`）。
- Chromium / Blink：`RuleSet`、`ElementRuleCollector`、`SelectorFilter`、`MatchedPropertiesCache`、`CSSParserFastPaths::ParseColor`、`Element::attribute_or_class_bloom_`。
- Firefox / Stylo：Style Sharing Cache、`StyleBloom`。
- 本 repo 相關文件與實作：
  - `rfcs/0059-style-performance/README.md`（第一輪 style 效能優化與「之後的可能」）
  - `rfcs/0063-selector-queries/README.md`（`SelectorQuery` 與子樹 bloom filter）
  - `rfcs/0012-speedometer/progress.md`（ES6-Webpack `data-id` bloom 碰撞二分紀錄）
  - `docs/performance-gaps.md`、`docs/limitations.md`、`docs/architecture.md`
  - `crates/style/src/lib.rs`、`crates/style/src/rule_index.rs`、`crates/style/src/bloom.rs`、`crates/style/src/query.rs`
  - `crates/style_resolver/src/cascade.rs`、`crates/style_resolver/src/animation_style.rs`
  - `crates/dom/src/bloom.rs`、`crates/dom/src/names.rs`
  - `crates/css/src/canvas.rs`、`crates/css/src/rule_set.rs`
  - `crates/renderer/src/frame_view.rs`
