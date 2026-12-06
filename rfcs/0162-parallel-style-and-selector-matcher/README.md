# RFC 0162：統一 Bytecode Selector Matcher、Style 膠合層瘦身與按需 `FlatTree` 平行 Style 引擎

- 開始日期：2026-12-06
- 狀態：🚧 已排程：2026-12-06
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

承接 RFC 0157（完成 `ComputedStyle` 152 B 分組、雙表 `MatchedPropertiesCache` partial hit 與 CSS 宣告／SVG hints 瘦身，將 Apple M4 上 Speedometer 3.1 的 `recalc_style` 由 `55.42 ms/iter` 壓至 `45.07 ms/iter`）並落實兩份 Style 路線圖的第二步：在**維持 100% 純 safe Rust、既有 crate 邊界與 `sanity.py boundary`（無全域／TLS 執行緒池）**的前提下，以單一 RFC 分五段同時收割 Speedometer 3.1 單核熱點與大批次／大樹多核擴展性：

1. **Walk／Cascade／動畫膠合層止血與低開銷 `recalc_style`**：加入節點級動畫／顯式繼承快篩旗標、移除無動畫元素每趟 5–8 次 `node_rare` 與 4 次空 `keep_detached_animations`、為 `animation_style::style_change` 補上相同樣式早退與群組 `Arc::ptr_eq` 跳過、跳過葉節點 `StyleBloom::push`/`pop`、`StyleEngine` 重用 `matched_rules`/`SelectorCaches` 與借用 `url_context`，並評估 `StyleRecalcRoot` 壓低高頻 `20–50 µs` 小呼叫（`8.89 ms/iter`）；
2. **統一純 Safe Rust Bytecode Selector Matcher（`MatchElement` + `MatchSink`）與 `Walk::matching`／桶收集瘦身**：以零 `unsafe`、零 `dyn` 單態化泛型 trait 實作涵蓋全選擇器語法之 Bytecode Matcher，同時服務單核 `StyleElement`、`SelectorQuery` 與後續多核 `FlatNode`；同步消除 `selectors` crate 的 `_platform_memcmp` 陷阱、重測 bucket key、互斥 tag 誤觸 `matched_multi`、無屬性規則白掃 `attr_bloom` 與 `ua.other` 的 `::marker`／`:visited`／`:focus-visible` 空轉（直攻 `18.90 ms/iter` Matching 熱點）；
3. **`SelectorQuery` 全面加速**：接入同一份 Bytecode Matcher 與零副作用 `NoopSink`，消除單 compound 走樹配置與 `with_full_match` 空建構、跳過非元素節點、以 interned `DomString::addr()` 加速屬性值比對、對 `CLASSES_STALE` 免配置掃描並擴充 `subtree_bloom` 與 `#id` 快路徑（直攻 `8.05 ms/iter`，含 `TodoMVC-JavaScript-ES6-Webpack-Complex-DOM` 單一套件 `4.57 ms/iter`）；
4. **`Sync` 底座、實例擁有 `StylePool` 與 Pass 1／Pass 2 解耦**：拆離 `PinnedRuleIndex`／`Arc<RuleIndex>`、建置唯讀 `NameSnapshot`（讓 worker 零接觸 `dom::names::TABLE` TLS）、補齊 `MatchedPropertiesCache`/`WholeElementPresentationCache`/`PresentationAttributeCache` 唯讀查詢、仿 `compositor::RasterPool` 建立實例擁有 `StylePool`，並將 `Walk::invalidate`（Pass 1）與 `Walk::restyle`（Pass 2）解耦；
5. **按需輕量 `FlatTree`（SoA）＋ `rayon` 多核平行 Style ＋ 並發 L1/L2 雙表 MPC**：在重用 arena（穩態零重配置、核心 ~116 B/元素）上對達門檻之大批次子樹（涵蓋 Speedometer 3.1 中 **61.5%／`31.26 ms/iter`** 的 `>= 500 µs` 單次呼叫，以及萬級節點 StyleBench 大樹頁）進行 DFS 前序 `split_at_mut`＋兄弟工作單元平行 Matching／Cascade／Hints，搭配「唯讀共享 L2＋每 worker 私有 L1」零爭用快取，並於 debug build 全量交叉核對單執行緒結果。

## 動機

2026-12-06 於 Apple M4（AC 供電、`perf` profile、`samply` 1,000 Hz＋20 份 Perfetto `.pftrace`）對 `main`（`944513a3`，RFC 0157 合併後）重做全套 Speedometer 3.1 取樣，揭露了四組明確且可獨立歸因的殘餘瓶頸（詳見 `details.md`）：

1. **Matching 佔 `recalc_style`（`45.07 ms/iter`）高達 41.9%（`18.90 ms/iter`）**：
   - `EasySelector` 本身僅耗 `0.51 ms/iter`，但凡出現屬性、偽類、`:not`/`:is`/`:where`、sibling combinator、`:nth-*` 或非樹桶（`:host`/`::slotted`/`::part`）即整體掉回 `selectors::matching::matches_complex_selector_internal`（`9.72 ms/iter`），踩中 `CssIdent::eq` 的 `_platform_memcmp`（`0.62 ms`）、每 combinator 呼叫 `is_link`、`attr_matches` 重複 `1 + 2N` 次屬性同步、以及 `ua.other` 12 條規則在每個 HTML 元素空轉（`:focus-visible` 甚至逼迫新元素提前配置 `ElementData`）。
   - `Walk::matching`（`4.52 ms`）＋`Walk::collect_rule_blocks`（`3.44 ms`）合計 `7.96 ms/iter`：無屬性選擇器仍對全屬性算 `attr_bloom`、無條件初始化兩份 `MatchingContext`、重測 bucket key、互斥 tag 規則（`html.css` 50/126 條）誤進 `matched_multi`，以及 `ua.other` 的 `::marker` 在全 DOM 每個元素上 `push_block` 再丟棄。
2. **Walk／Cascade／動畫膠合層合計 `15.08 ms/iter`（33.5% of `recalc_style`）**：
   - 每個無動畫、無 pseudo-element、甚至 MPC 命中的普通元素，仍無條件跑 1 次 `Walk::animate`＋3 次 `Walk::forget_pseudo_animations`（`::before`/`::after`/`::marker`），累計每元素呼叫 **5–8 次 `node_rare`** 與 **4 次空 `keep_detached_animations`**；
   - 帶 `transition-duration > 0`（特別是預設 `transition-property: all`）的元素在樣式未變（MPC 命中同一 `Arc`）時仍缺少早退，對全部 251 個 `LonghandId` 執行 ~680 次 `physical_for` 與 ~180 次 `interpolate::visit` 後丟棄結果（`NewsSite-Nuxt` `1.67 ms`、`NewsSite-Next` `1.03 ms`）；
   - 一旦 isolate 出現過任何動畫，`animated_children` 即迫使所有樣式變更展開子節點並關閉 clean fast-path；葉節點仍做 `StyleBloom::push`/`pop`；`form_control` 在檢查 tag 前就呼叫非 inline 的 `shadow_pseudo_id`；每次 `recalc_style` 重配 `matched_rules`、`SelectorCaches` 與 `url::Url`；缺乏 `StyleRecalcRoot` 導致 354 次/iter 的 `20–50 µs` 高頻小呼叫（`8.89 ms/iter`）每次都從 `document` 頂層掃過寬兄弟清單。
3. **`SelectorQuery` 獨立耗費 `8.05 ms/iter`（比整個 `cascade` 或 `hints` 還貴）**：
   - `TodoMVC-JavaScript-ES6-Webpack-Complex-DOM` 單一套件高達 **`4.57 ms/iter`**（為該套件 `recalc_style` `1.60 ms` 的 2.9 倍），另有 `TodoMVC-jQuery` `1.35 ms`、`NewsSite-Next` `1.30 ms`。
   - 根因包括：即使 `compounds.full == false` 仍進 `with_full_match` 建 6 張 `FxHashMap` 的 `SelectorCaches`；單 compound 查詢仍建 `levels: Vec` 並爬整條祖先鏈；遍歷所有文字與註解節點；屬性值比對做 `String` `memcmp` 而非 interned `DomString::addr()`；在剛 `innerHTML` 的 DOM 上觸發大量 `make_class_list`（`jQuery` `0.76 ms`）；且 `Compounds::of` 拒絕 `>`、`+`、`~`、雙 class 與 `[attr]` 存在檢查。
4. **Speedometer 3.1 仍有 `61.5%`（`31.26 ms/iter`）集中在單次 `>= 500 µs` 的大批次 `Document::UpdateStyle`（含 `200–500 µs` 更達 `72.5%`／`36.86 ms/iter`），且缺乏大樹多核擴展性**：
   - `.pftrace` 實測顯示上述 `31.26 ms/iter` 僅來自 **34.3 次/iter** 的大批次重算（單次 `0.5–2.7 ms`，涵蓋 `Charts-observable-plot` 98%、`TodoMVC-Lit` 98%、各 Complex-DOM 87–96%、`NewsSite-Next`/`Nuxt` 各半）；在真實大頁面或 StyleBench 萬級節點整頁重算上，單執行緒更有明顯瓶頸。
   - 現行 `RuleIndex`（含 `Rc` 與 `Vec<DomString>`）、`dom::names::TABLE` TLS、`RefCell<MatchedPropertiesCache>` 與耦合於同趟 DFS 的 `Walk::invalidate`／`Walk::restyle` 阻擋了純 safe Rust 多核平行化。

**目標**：

- 在 100% 純 safe Rust、零 `sanity.py boundary` 例外、不影響網頁行為的前提下：
  - 透過第 1–3 段大幅削減單核 `recalc_style` 膠合層、Matching 與 `SelectorQuery` 成本（讓 `< 200 µs` 小批次、`SelectorQuery` 與大批次底速同步受益）；
  - 透過第 4–5 段建立實例擁有 `StylePool`、可重用 `FlatTreeArena` 與零爭用 L1/L2 並發快取，使 Speedometer 大批次與萬級節點大樹頁同時獲得多核平行加速。

**不在範圍內**：

- **Eager Write-Through 或持久型 SoA DOM 鏡像**（如原版 Ladybird）：維持按需大批次 `FlatTree`，避免拖慢 `createElement`/`setAttribute`/`innerHTML` 等 DOM 寫入路徑；持久 Lazy-Sync SoA 與規則級增量 `Reasons` 留待本份落地後視實測再議。
- **使用 `unsafe` 繞過 `elise` GC 借用或實作無鎖指標結構**：全篇維持 `#[forbid(unsafe_code)]` / `unsafe_code = "deny"`。
- **HTML／CSS parser、文字引擎（`crates/text`，另由 RFC 0161 處理）、box layout、paint 與 V8 PGO**。
- **平行化 `:has()` 與首版平行化複雜 Shadow DOM 內部**：首版針對 `:has()` 退回單執行緒、Shadow host 子樹可局部委派單執行緒 `Walk`（純 light DOM 子樹全速平行），後續視需要補上 `ScopeSources` 表擴展。

**要解決的 `docs/limitations.md` 限制**：

- 「Invalidation」中關於 `MatchedPropertiesCache` 僅單執行緒且無跨執行緒共享／無 `StyleRecalcRoot`（如有相關記述，完成時逐條核對並更新 `docs/architecture.md` 與 `docs/performance-gaps.md`）。

## 設計概要

對網頁作者與瀏覽器使用者而言，所有樣式計算結果、CSSOM、選擇器查詢、動畫／轉場事件與 DevTools `explain` 行為完全不變。

對維護 `dom`、`css`、`style_resolver`、`style`、`animation` 與 `renderer` 的開發者而言，建立以下架構與不變式：

- **單核膠合層與快篩位元**：節點級 `HAS_ANIMATIONS` 與父節點 `CHILD_HAS_EXPLICIT_INHERITANCE` 位元（於 `dom::Node::more`／`ElementData` 維護）讓無動畫元素完全跳過 `node_rare` 與 `forget_pseudo_animations`、`animation_style::style_change` 在 `Arc::ptr_eq` 或值相等時 O(1) 早退，葉節點跳過 `StyleBloom::push`/`pop`。
- **統一 Bytecode Selector Matcher**：`crates/style` 內以單一 `MatchElement` + `MatchSink` 泛型引擎取代 `selectors::matching` 執行期比對與舊 `EasySelector`／`Compounds` 兩套局部快路徑；debug build 保留與 `selectors::matches_selector` 的交叉核對。
- **`Sync` 規則索引與 `StylePool`**：`RuleIndex` 拆離主執行緒 pin 並改以 `Arc<RuleIndex>` 共享；`dom::names` 提供惰性更新之唯讀 `NameSnapshot`；每個 renderer 實例擁有惰性 `Arc<StylePool>`（仿 `compositor::RasterPool`，無全域 pool、無 `static` 內部可變性）。
- **兩階段解耦與按需 `FlatTree`**：Pass 1（Invalidation）獨立完成失效傳播與兄弟標記；Pass 2 對未達門檻的小批次走單核快路徑，對達門檻之 `Mode::Subtree` 大批次攤平至 `StyleEngine::flat_arena`，於 `StylePool` 上以 DFS 前序 `split_at_mut`＋兄弟工作單元平行計算（L1 worker 私有＋L2 唯讀共享快取），Phase 3 於主執行緒寫回 `Arc<ComputedStyle>` 與 `AtomicU16` 旗標（debug build 與單執行緒完整比對）。

## 詳細設計

### 第 1 段：Walk／Cascade／動畫膠合層止血與低開銷 `recalc_style`

改動模組：`crates/dom/src/style.rs`、`crates/dom/src/animations.rs`、`crates/dom/src/event.rs`、`crates/dom/src/lib.rs`、`crates/style/src/lib.rs`、`crates/style_resolver/src/animation_style.rs`、`crates/animation/src/transition.rs`、`crates/animation/src/css_animation.rs`、`crates/css/src/interpolate.rs`。

#### 選項 1A：節點級動畫／顯式繼承快篩與 `Walk::cascade`／`Walk::children` 清理（已確認採 **1A-a**）

| 選項 | 做法 | 優缺點與成本 | 四大瀏覽器對照 |
| --- | --- | --- | --- |
| **1A-a（採用）** | (1) `Walk::cascade` 僅在元素既有動畫位元（`HAS_ANIMATIONS`）或 `may_start(&base)` 時才呼叫 `Walk::animate`；僅在 `HAS_PSEUDO_ANIMATIONS`（或 `HAS_ANIMATIONS`）置位時才呼叫 `Walk::forget_pseudo_animations`；`keep_detached_animations` 先判 `!removed.is_empty()` 免去 4× `document_of` 與跨 crate 空呼叫；(2) `animation_style::style_change` 於無既有動畫且 `Arc::ptr_eq(old, &base)`（或 `*old == *base`）時 O(1) 早退，並在 `matching_transitions`/`same_value` 中快取 `LonghandId::ALL` 物理 animatable 靜態表＋先以 `ComputedStyle` 群組 `Arc::ptr_eq` 跳過整組未變屬性（徹底消除 `transition: all` 680+ 次 `physical_for` 與 `CssAnimations` 空 `HashMap` 配置）；(3) 以節點級 `HAS_ANIMATIONS`（及子樹位元）取代 isolate 級 `animated_children` 強制展開，並以父節點 `CHILD_HAS_EXPLICIT_INHERITANCE` 位元取代 `a_child_inherits_explicitly` 全子掃描；(4) `Walk::element` 葉節點（無 `first_child` 且非 `SHADOW_HOST`）跳過 `style.clone()`、`StyleBloom::push`/`pop` 與 `Walk::children`；`form_control` 先判 `IN_SHADOW_TREE`／固定 tag 再讀 `shadow_pseudo_id`；`has_own_blocking_wheel_listener` 在 `!HAS_LISTENERS`（非 root）直接回 `false`；`StyleEngine` 重用 `matched_rules` 與 `SelectorCaches` 並借用 `&UrlContext` 免 `url::Url` 複製 | 改動高度集中、零架構風險，直接消滅取樣中 `Walk::children`/`Walk::cascade`/`animations` 最明顯的 ~7–9 ms/iter 固定稅（且大幅降低 `NewsSite-Next`/`Nuxt` 20–50 µs 呼叫與動畫成本），各項皆可配 debug 斷言與 mutation test 嚴格把關 | **Blink** `Node::HasAnimations()` 位元、`Element::HasExplicitlyInheritedProperties`、葉節點免 `StyleTraversalRoot`／bloom push、transition 比較先比 `DataRef` 群組指標；**WebKit** 同以 `RenderStyle` 群組指標與 per-element animation bit 早退；**Stylo** 葉節點跳過 `StyleBloom` push/pop、transition 跳過指標相同 style struct；**Ladybird** per-element animation flag 與葉節點早退 |
| **1A-b（極簡版）** | 只做 (1)(2) 的動畫早退與 `keep_detached_animations` 空判，不加節點快篩位元、不動葉節點 `StyleBloom` 與 `StyleEngine` 暫存重用 | 改動更小，但 `NewsSite-Next`/`Nuxt` 仍受 `animated_children` 癱瘓 clean fast-path、葉節點仍白跑 bloom、且每次 `recalc_style` 仍重配 `matched_rules`/`url::Url` | 仍落後四大瀏覽器對葉節點與每元素動畫快篩的處理 |

#### 選項 1B：是否在第 1 段導入 `StyleRecalcRoot`（已確認採 **1B-a**）

| 選項 | 做法 | 優缺點與成本 | 四大瀏覽器對照 |
| --- | --- | --- | --- |
| **1B-a（採用）** | 效法 Blink `StyleRecalcRoot`，在 `dom::Document`（或 `StyleState`）維護當前髒節點之最小共同祖先（LCA）`recalc_root`（僅在純 `NEEDS_STYLE_RECALC`／`ATTRIBUTES_CHANGED`／`CHILDREN_CHANGED` 標記時更新，移除或複雜狀態退回 `document`）；當 `recalc_root != document` 且無全份重算需求時，`recalc_style` 直接沿 `recalc_root` 祖先鏈建立 `StyleBloom` 與 `Parents` 後只走 `recalc_root` 子樹（並以 debug build 驗證 `document` 至 `recalc_root` 外無任何未清髒節點），免去 354 次/iter 小呼叫掃描頂層寬兄弟清單 | 精準命中 `NewsSite-Next`/`Nuxt`（各 ~4.1 ms）與 `Perf-Dashboard`（2.5 ms）的 `20–50 µs` 高頻小呼叫，且直接成為第 4 段 Pass 1 Invalidation 的起點；需在 `dom` 節點移除／搬移／shadow 切換時嚴格維護 LCA 退回 `document` 不變式（由 debug 檢查守住） | **Blink** `StyleRecalcRoot`（`StyleTraversalRoot` 維護單一髒根 LCA，移除時退回或更新）；**Stylo** `dirty_root` 概念（Gecko `ServoRestyleRoot`）；**WebKit** 沿祖先 `hasDirtyStyle` 定位最小重算根；**Ladybird** 尚未做通用 LCA 根 |
| **1B-b** | 第 1 段先不做 `StyleRecalcRoot`，維持從 `document` 頂層走起（僅靠 1A 壓低單次開銷） | 零 `dom` 生命週期 LCA 維護成本；但 `NewsSite-Next`/`Nuxt` 與 `Perf-Dashboard` 數百次 1–5 節點更新仍須每次掃過頂層寬容器的數百個乾淨兄弟 | 仍落後 Blink `StyleRecalcRoot` 與 Gecko `ServoRestyleRoot` |

---

### 第 2 段：統一純 Safe Rust Bytecode Selector Matcher 與 `Walk::matching`／桶收集瘦身

改動模組：`crates/style/src/rule_index.rs`、`crates/style/src/selector.rs`、`crates/style/src/lib.rs`、`crates/style_resolver/resources/html.css`、`crates/css/src/selector.rs`。

#### 選項 2A：Bytecode Selector Matcher 涵蓋範圍與架構（已確認採 **2A-a**）

- **2A-a（完整純 Safe Rust Bytecode + `MatchElement`/`MatchSink` 泛型 trait）**：編譯全 `selectors::parser::Component` 為緊湊平面 bytecode（含 `LocalName`/`Class`/`ID` 雙 `NameId` 免 `_platform_memcmp`、`AttrExists`/`AttrOp` 附 interned `value_addr`、全部 26 種非結構偽類、`:not`/`:is`/`:where`、`:nth-*`/`of S`、`:empty`/`:root`、`+`/`~`/`>`/` `、`:host`/`::slotted`/`::part`/`::selection` 與 `:has`），編譯時直接省略已被 bucket key 擔保的 subject 指令；debug build 保留與 `selectors::matches_selector` 的交叉斷言。
- **2A-b（漸進擴充 `EasySelector`）**：只把屬性、常見偽類與 `+`/`~` 加進 `EasyOp`，`:is`/`:not`/`:nth-*`/`:host`/`::slotted` 仍退回 `selectors` crate；改動較小但無法消滅 UA `:is(dir, menu, ol, ul)`、頁面 `:not`/`:is` 與 `selectors` crate 的 `_platform_memcmp` 與 `is_link` 開銷（且多核 `FlatNode` 仍須另實作 `selectors::Element`）。

#### 選項 2B：`Walk::matching`／`RuleIndex` 桶結構與 UA 規則瘦身（已確認採 **2B-a**）

- **2B-a（全套桶瘦身）**：(1) 每個 `RuleIndex` 記錄 `has_attr_selectors`，無屬性選擇器時 `ElementKeys` 跳過 `for_each_attribute_local`；(2) `BucketEntry` 熱／冷拆分（或壓縮至 16–24 B 提升 L1 密度）；(3) 僅在規則跨非互斥桶時才設 `FLAG_MULTI_SELECTOR`（免 UA 50 條多 tag 規則走 `matched_multi`）；(4) 分離 `::before`/`::after`/`::marker`/`::selection` 桶（或為 `::marker` 限定 `ListItem`、`ua.other` 跳過恆假 `:visited`、延遲記錄 `:focus-visible` 避免為新元素強配 `ElementData`）；(5) 僅在 fallback 時才惰性建構 `MatchingContext`。
- **2B-b（保守瘦身）**：只做 (1)(3)(4)(5)，維持現有 40-byte `BucketEntry`。

---

### 第 3 段：`SelectorQuery` 全面加速（針對 `8.05 ms/iter`）

改動模組：`crates/style/src/query.rs`、`crates/dom/src/lib.rs`、`crates/dom/src/style.rs`、`crates/dom/src/bloom.rs`。

#### 選項 3A：`SelectorQuery` 接入 Bytecode Matcher 與走樹／屬性快路徑（已確認採 **3A-a**）

- **3A-a（統一接入＋DOM 零配置查詢）**：(1) `SelectorQuery` 共用第 2 段 Bytecode Matcher＋`NoopSink`（徹底移除 `with_full_match` 無條件配置 6 張 `FxHashMap` 的 `SelectorCaches`，僅 `NEEDS_CACHES` 時延遲建構，連 `matches`/`closest` 一起受益）；(2) 單 compound 查詢走零配置專門迴圈（無 `levels: Vec`、無 `matched_above` 祖先爬樹）；(3) 遍歷時直接跳過文字／註解節點（加元素直連或快速位元判斷）；(4) 屬性精確比對在 `SelectorQuery::parse` 時以 `dom::string::find_value` 取得 interned `DomString::addr()` 做指標比對（免 `_platform_memcmp`），且僅在 `local == STYLE` 時呼叫 `synchronize_attributes`；(5) `QueryElement::has_class` 遇 `CLASSES_STALE` 直接掃原始 `class` 字串免觸發 `make_class_list` 堆配置（直擊 `TodoMVC-jQuery` `0.76 ms`）；(6) 視實測評估 `subtree_bloom` 補 tag bits／擴 64-bit 與 `#id .child`／`div#id` ID 索引快路徑。
- **3A-b（僅接入 Bytecode＋移除 `with_full_match`／單 compound 配置）**：不動 `dom::bloom` 位寬與 `CLASSES_STALE` 直掃。

---

### 第 4 段：`Sync` 底座、實例擁有 `StylePool` 與 Pass 1／Pass 2 解耦

改動模組：`crates/style/src/rule_index.rs`、`crates/style/src/shadow_sheets.rs`、`crates/style/src/hints.rs`、`crates/style/src/lib.rs`、`crates/style/Cargo.toml`、`crates/style_resolver/src/cascade.rs`、`crates/style_resolver/src/hints.rs`、`crates/dom/src/names.rs`、`crates/renderer/src/render_thread.rs`、`crates/renderer/src/frame_view.rs`。

#### 選項 4A：`Sync` 底座與實例擁有 `StylePool`（已確認採 **4A-a**）

- **4A-a（採用）**：
  1. `RuleIndex` 拆出 `PinnedRuleIndex { index: Arc<RuleIndex>, _pins: Rc<[DomString]> }`（`RuleIndex` 本體不含 `DomString`、`Send + Sync`），`StyleEngine`/`ShadowScopes` 改持 `PinnedRuleIndex`／`Arc<RuleIndex>`；`WholeElementPresentationCache` 改存 `Box<str>`、主執行緒可透過 `ensure_svg_table` 預建 `SvgHintTable` 並新增唯讀 `get_readonly(&self)`；
  2. `dom::names` 提供隨動態名稱成長才重建的 `Arc<NameSnapshot>`，確保 worker 100% 不碰 `dom::names::TABLE` TLS（同時根除 `--single-process` 下 `IdentAtom` 覆寫風險）；
  3. 移除 `RefCell<MatchedPropertiesCache>`，為 MPC、`PresentationAttributeCache` 加上無鎖唯讀 `find_readonly(&self)`；
  4. 仿 `compositor::RasterPool` 建立實例擁有、惰性啟動的 `StylePool { num_threads, pool: OnceLock<Option<rayon::ThreadPool>> }`（8 MiB stack、背景建立 `num_threads - 1` 條 `StyleWorker` 與主執行緒合計 `num_threads` 條，零全域 pool、零 `sanity.py boundary` 例外；`StyleEngine::new()` 預設 `None` 不開執行緒，renderer 預設總執行緒數採 `(cores / 2).clamp(1, 4)` 並比照 `num_raster_threads` 加上 `RendererFlags::num_style_threads` 與 `--num-style-threads`；原於第 4 段初設 `(cores * 3 / 4).clamp(1, 8)` 與 `pool.install`，經第 5 段 Apple M4 實測發現 7 條 worker 落入慢速 E-core 拖尾且每條執行緒新增 ~4 MiB mimalloc arena，故改為 4 執行緒上限＋主執行緒以 `in_place_scope` 直接參與）。
- **4A-b（保守固定）**：同上底座，但 `StylePool` 預設寫死 `1` 且不接 `RendererFlags`／CLI 旗標。

#### 選項 4B：Pass 1（Invalidation）與 Pass 2（Restyle）解耦程度（已確認採 **4B-a**）

- **4B-a（採用）**：實作時確認 `Node::flags` 的 32 個 bit 均已佔用（bit 29 為 `mutation::HAS_OBSERVERS`），改於 `Node` 原有 2-byte struct padding 中新增 `recalc: Cell<u8>` 存放 `LOCAL_STYLE_RECALC`（維持 `size_of::<Node>() == 56` 編譯期斷言、零記憶體增加）以區分僅重算自身與既有 `NEEDS_STYLE_RECALC`（整棵子樹），將 `Walk::invalidate` 抽為獨立 Pass 1（`force == true` 或乾淨 `StyleRecalcRoot` 時 O(1) 跳過；有變更時沿 `StyleRecalcRoot`／髒路徑一次展開全部 `InvalidationSet`、`structural`、`mark_earlier_siblings` 與 slotted 兄弟傳播並寫入 `LOCAL_STYLE_RECALC`/`NEEDS_STYLE_RECALC`）；Pass 2 成為純計算階段，徹底消滅尾端二次 `walk.children`，並讓第 5 段 `FlatTree` 直接吃到 class／attribute 切換觸發的大面積子樹失效（對標 Blink `StyleInvalidator`＋`StyleChangeType::kLocalStyleChange`/`kSubtreeStyleChange`）。
- **4B-b（最小解耦）**：僅拆出 `mark_earlier_siblings`／slotted `mark_siblings` 預掃，其餘 `Walk::invalidate` 維持內聯於 Pass 2；改動較小但第 5 段無法平行化 class／attr 觸發的大面積子樹失效。

---

### 第 5 段：按需輕量 `FlatTree`（SoA）＋ `rayon` 多核平行 Style ＋ 並發 L1/L2 雙表 MPC

改動模組：`crates/style/src/lib.rs`、`crates/style/src/hints.rs`、新增 `FlatTree` 與平行排程模組（`crates/style/src/`）、`crates/style_resolver/src/cascade.rs`、`scripts/bench/`（視需要補 StyleBench 或大樹基準）。

#### 選項 5A：平行遍歷模型與跨執行緒快取策略（已確認採 **5A-a**）

- **5A-a（採用：DFS 前序 `FlatTreeArena` + `split_at_mut` 兄弟批次 + 唯讀 L2／每 worker 私有 L1 快取）**：
  - `StyleEngine::flat_arena` 跨次重用所有 SoA `Vec`（核心 ~116 B/元素，穩態 0 次重配置，`shrink_to` 設上限）；達門檻（如 `>= 128–256` 髒元素，待實測調校）之 `Mode::Subtree` 根節點在主執行緒預先處理 `<html>` 定案 `root_font_size` 後一次前序攤平。
  - 平行期以 100% 純 safe Rust `split_at_mut` 將子樹切片與 `WORK_UNIT ≈ 32–64` 兄弟批次派給 `StylePool`（無逐層 barrier、支援寬扁 SVG 與深層樹、維持確定 DFS 前序輸出）；工作單元內沿 `StyleBloom` O(1) push/pop、跨偷取時做一次 LCA 同步；`selector_flags`/`state_deps` 寫入 `FlatTree` 的 `AtomicU16`（先 `load(Relaxed)` 檢查未設位元再 `fetch_or`，穩態零爭用）。
  - 快取走「L1 worker 私有 → L2 主執行緒唯讀共享快照」，零鎖爭用且單核零開銷；Phase 3 回主執行緒寫回 `Arc<ComputedStyle>`、合併 L1 回 L2、補完 `content: attr()` 與動畫／layout 髒標記。
  - 首版遇 `:has()` 或含動畫／Shadow host 子樹局部退回單執行緒 `Walk`；debug build 提供與單執行緒結果逐元素全欄比對。
- **5A-b（BFS 逐層平行 + 分片鎖 MPC）**：實作較直觀，但深層樹每層均有 barrier 且每跨父節點需重建 `StyleBloom`，分片鎖在 Zipf 樣式分布下易生快取行乒乓（詳見 `details.md`）。

---

### 測試

- **既有回歸測試**：`cargo test -p dom -p css -p style_resolver -p style -p animation -p layout -p renderer`，以及相關 WPT（`css/selectors/`、`css/css-transitions/`、`css/css-animations/`、`css/css-variables/`、`css/css-pseudo/`、`shadow-dom/`、`dom/nodes/ParentNode-querySelector*`、`svg/`）與 reftest。
- **Debug build 全量交叉檢查**：
  - 第 1 段：`HAS_ANIMATIONS`／`CHILD_HAS_EXPLICIT_INHERITANCE`／葉節點跳過／`StyleRecalcRoot` 均於 debug build 與完整掃描交叉斷言；
  - 第 2–3 段：Bytecode Selector Matcher 每次命中／拒絕皆與 `selectors::matches_selector`（`verify_only`）交叉核對；`SelectorQuery` 與完整比對交叉核對；
  - 第 4–5 段：Pass 1／Pass 2 解耦與 `FlatTree` 多核輸出於 debug build 與單執行緒完整重算逐元素比對（含 `ComputedStyle`、`PseudoStyles`、`selector_flags`、`state_dependencies`、`viewport_used` 與 `background_image_urls`）；`python3 scripts/sanity.py boundary`、`unsafe`、`deps` 嚴格把關。
- **Mutation test**：每段皆配獨立 mutation spec，確認每項快篩、bytecode opcode、早退條件、LCA 維護與平行合併邏輯皆由測試直接守住（RFC 完成時依規範刪除並將結果記進 `progress.md`）。
- **效能驗收**：依使用者要求以 AC 供電跑 Speedometer 3.1（`--against` 與 `--sample`）、`blink-perf`（`css/PseudoClassSelectors`、`css/ClassDescendantSelector`、`css/SelectorCountScaling`、`parser/query-selector-all-class`）及萬級節點大樹基準驗證多核擴展性。

### 分階段

每段開始前只確認該段要決定的選項並寫入「已決定的事項」，完成後均可在通過全工作區檢查與審核後獨立階段 merge 回 `main`：

1. **第 1 段（Walk／Cascade／動畫膠合層止血與 `recalc_style` 低開銷化）**：已確認 **1A-a**、**1B-a**，先收割無動畫快篩、`transition: all` 早退、葉節點免 bloom、暫存重用與 `StyleRecalcRoot`。
2. **第 2 段（統一 Bytecode Selector Matcher 與 `Walk::matching`／桶瘦身）**：確認 **2A**、**2B**，落地 `MatchElement`/`MatchSink` 全語法 Bytecode Matcher 並瘦身桶收集與 UA 規則。
3. **第 3 段（`SelectorQuery` 全面加速）**：確認 **3A**，接入 Bytecode Matcher＋`NoopSink` 與零配置走樹／屬性／class 快路徑。
4. **第 4 段（`Sync` 底座、`StylePool` 與 Pass 1／Pass 2 解耦）**：確認 **4A**，清除全部 `!Send`/`!Sync`/TLS 阻礙、建立 `StylePool` 並拆清 Invalidation 與 Restyle。
5. **第 5 段（按需 `FlatTree`＋`rayon` 多核平行 Style ＋ 並發 L1/L2 MPC）**：確認 **5A**，落地多核平行 Style 並完成大樹與 Speedometer 驗收。

## 缺點

- **總工程量橫跨 5 個階段**：同時涵蓋單核匹配／查詢重構與多核平行架構，透過五段明確切分與階段 merge 控制風險與分支存活時間。
- **自研 Bytecode Selector Matcher 的規範維護成本**：未來新增 CSS selector 語法（如新的 pseudo-class 或 combinator）時，需同步更新 bytecode compiler 與 interpreter；現以 debug build 對照 `selectors::matches_selector` 與 WPT `css/selectors/` 守住語意一致。
- **按需 `FlatTree` 存在門檻調校與串行攤平稅**：在 Speedometer `0.5–1.5 ms` 中大批次上，攤平與回寫成本必須壓低在 ~20–25% 以內才能穩定贏過單執行緒，需透過第 5 段實測精準校準派工門檻與 `WORK_UNIT` 大小；且首版 Shadow DOM 內部與 `:has()` 維持單執行緒。
- **`StyleRecalcRoot` 的 DOM 生命週期不變式**：任何移除、搬移或跨 shadow 樹操作皆不可留下過期 LCA 指標，需由 `dom` 單元測試、mutation test 與 debug 全樹掃描斷言守住。

## 理由和其他做法

完整比較見 `details.md`：

- **為何選擇「薄泛型 trait 共用 Bytecode Matcher ＋ 單核瘦身 ＋ 按需 `FlatTree` 多核」（方案 A），而不選純多核綁死 `FlatTree`（方案 C）或純單核（方案 B）**：
  - `.pftrace` 實測證明 Speedometer 3.1 的 `Document::UpdateStyle` 呈現明顯雙峰：**61.5%（`31.26 ms/iter`）在 `>= 500 µs` 大批次**（可吃多核），另有 **27.5%（`14.01 ms/iter`）在 `< 200 µs` 小批次**外加 **`8.05 ms/iter` `SelectorQuery`**（絕不能開多核）。
  - 方案 C 若把 Bytecode Matcher 綁死在 `FlatTree`，小批次與 `SelectorQuery` 共 `22.1 ms/iter` 完全吃不到；方案 B 則放棄 61.5% 大批次與萬級節點頁的多核上限。方案 A 透過零成本單態化泛型 trait 只寫一套 Matcher，同時吃滿兩邊。
- **為何先做按需大批次 `FlatTree` 而非 Eager Write-Through 持久 SoA**：避免在 ~30+ DOM 寫入點增加維護成本與拖慢 Speedometer 的 `createElement`/`setAttribute`/`innerHTML`；待本份量完按需攤平佔比後，若大樹頻繁小改動仍受限再評估 Lazy-Sync 持久 SoA。
- **為何採用「唯讀 L2＋每 worker 私有 L1」快取而非分片鎖或全域 `rayon` pool**：前者在單執行緒零開銷、多執行緒零爭用且 100% 通過 `sanity.py boundary`；分片鎖在 Zipf 樣式分布下鎖競爭過重，全域 pool 則違反 multi-renderer 邊界規範。

## 先例

完整四大瀏覽器逐項對照見 `details.md` 的「與四大瀏覽器的對照」：

- **Chrome / Blink**：參考 `StyleRecalcRoot`（`StyleTraversalRoot`）、`Node::HasAnimations`／`HasExplicitlyInheritedProperties`、transition 比較跳過相同 `DataRef` 群組、`StyleInvalidator` 與 `StyleResolver` 兩階段分離；Blink 本身為單執行緒匹配，machopo 進一步借鏡 Stylo 導入多核平行化。
- **Firefox / Stylo**：參考按需平行 DFS 子樹工作竊取（`WORK_UNIT` 兄弟分批＋`StyleBloom` LCA 同步）與 `ServoRestyleRoot`；不採用其跨執行緒借用 DOM 之 `unsafe` 實作，改以純 safe Rust `FlatTreeArena` 隔離 GC 生命週期。
- **Safari / WebKit**：參考編譯式選擇器快路徑（Selector JIT／bytecode 思想，machopo 改純 safe Rust bytecode 避開 JIT 複雜度與安全面）與 `RenderStyle` 群組指標早退。
- **Ladybird**：參考 SoA `FlatTree` 隔離 DOM 與 `rayon` 平行樣式計算；不採用其 Eager Write-Through 寫入鉤子（改按需大批次攤平），其規則級增量 `Reasons` 留待本份後視實測評估。

## 已決定的事項

1. **2026-12-06（整體方向接受）**：採單一 RFC 分五段同時收割單核與多核（薄泛型 trait 共用 Bytecode Matcher ＋ Walk／動畫／`SelectorQuery` 單核瘦身 ＋ 按需 `FlatTree`／`rayon` 多核平行 Style 與 L1/L2 並發 MPC），不選放棄小批次與 `SelectorQuery` 的純 `FlatTree` 綁定方案，也不選放棄大批次多核上限的純單核方案。
2. **2026-12-06（第 1 段 決定 1A 選 1A-a）**：全套落地 Walk／Cascade／動畫膠合層止血——導入節點級動畫與顯式繼承快篩位元、跳過無動畫元素的 `Walk::animate` 與 3 次 `Walk::forget_pseudo_animations`、`keep_detached_animations` 空清單早退、`animation_style::style_change` 相同 `Arc`/值早退與 `transition: all` 靜態物理表＋群組 `Arc::ptr_eq` 跳過、葉節點跳過 `StyleBloom::push`/`pop`、`form_control`/`wheel` 快篩，以及 `StyleEngine` 重用 `matched_rules`/`SelectorCaches` 與借用 `&UrlContext`；不選保留過半固定開銷的極簡版 1A-b。
3. **2026-12-06（第 1 段 決定 1B 選 1B-a）**：於第 1 段同步導入對標 Blink `StyleRecalcRoot` 之髒節點 LCA（複雜異動保守退回 `document`、debug build 全樹驗證無遺漏），精準消滅 354 次/iter `20–50 µs` 高頻小呼叫掃描頂層寬兄弟清單，並替第 4 段 Pass 1 Invalidation 打底；不選延後處理的 1B-b。
4. **2026-12-06（第 2 段 決定 2A 選 2A-a）**：建立純 Safe Rust 泛型 `MatchElement`/`MatchSink` trait 與完整平面 Bytecode Selector Matcher（覆蓋雙 `NameId` 整數比對、屬性 interned `value_addr`、全部 26 種非結構偽類、`:not`/`:is`/`:where`、`:nth-*`/`of S`、`:empty`/`:root`、全 4 種 combinator、`:host`/`::slotted`/`::part`/`::selection`、`:has` 與 subject 去重，debug build 保留與 `selectors::matches_selector` 交叉斷言），同時服務單核 `Walk::matching`、第 3 段 `SelectorQuery` 與第 5 段多核 `FlatNode`；不選僅漸進擴充 `EasySelector`、仍殘留 `selectors` crate 開銷與重複 trait 實作的 2A-b。
5. **2026-12-06（第 2 段 決定 2B 選 2B-a）**：全套落地 `RuleIndex`／`Walk::matching` 桶結構與 UA 規則瘦身——含 `has_attr_selectors` 跳過屬性掃描、`BucketEntry` 熱／冷拆分壓縮（16–24 B 提升 L1 密度）、僅跨非互斥桶規則設 `FLAG_MULTI_SELECTOR`、獨立 pseudo-element 桶與 `::marker` 限定 `ListItem`、`ua.other` 跳過恆假 `:visited` 與延遲 `:focus-visible` 依賴記錄、僅 fallback 才建構 `MatchingContext`；不選保留 40-byte `BucketEntry` 的 2B-b。
6. **2026-12-06（第 3 段 決定 3A 選 3A-a）**：`SelectorQuery` 全面切入統一 Bytecode Matcher＋`NoopSink`（預編譯 `SelectorList` 進 `BytecodeStore`＋pinned `DomString` 位址、`matches`/`closest` 與一般查詢免建 `SelectorCaches`/`MatchingContext` 與 `&mut dyn FnMut`），補上單 compound 零配置走樹（免 `levels`/`chain` `Vec` 與 `matched_above`）＋ `SmallVec` 堆疊緩衝＋非元素節點跳過 `first_child`、`Compound` interned 位址比對與 `dom::Cx::has_class_without_alloc`（`CLASSES_STALE` 時直接掃描 `class` 屬性免觸發 `make_class_list` 堆配置）；維持 `Node::bloom` 為 32-bit（屬性＋class，守住 `Node` 56 B 與建樹零額外開銷），並在 `SelectorQuery` 側將 bloom 剪枝依 subject 需求位元交集推廣至含 `+`/`~`/偽類與多選擇器清單；不選撐大或加速飽和 `Node::bloom` 的 3A-b，也不選放掉單 compound 與 `make_class_list` 熱點的 3A-c。
7. **2026-12-06（第 4 段 決定 4A 選 4A-a）**：全套落地純 Safe Rust `Sync` 底座（`PinnedRuleIndex`／`Arc<RuleIndex>`、`WholeElementPresentationCache` 改 `Box<str>`＋預建 `SvgHintTable`＋`get_readonly`、`dom::names::Arc<NameSnapshot>`、移除 `RefCell<MatchedPropertiesCache>`＋MPC／`PresentationAttributeCache` 無鎖 `find_readonly`）與仿 `compositor::RasterPool` 之實例擁有惰性 `StylePool`（8 MiB stack、`StyleWorker1..N`、`StyleEngine::new()` 預設 `None`、renderer 預設採 Stylo 式 `(cores * 3 / 4).clamp(1, 8)` 並補 `RendererFlags::num_style_threads` 與 `--num-style-threads`）；不選寫死 1 核且缺執行期旗標的 4A-b。
8. **2026-12-06（第 4 段 決定 4B 選 4B-a）**：於 `Node` 原有 2-byte padding 增設 `recalc: Cell<u8>`（原本打算用 `Node::flags` 空餘位元，但實查 bit 29 已為 `mutation::HAS_OBSERVERS`，改用 padding 仍嚴格維持 `size_of::<Node>() == 56`）區分 `LOCAL_STYLE_RECALC` 與 `NEEDS_STYLE_RECALC`，將 `Walk::invalidate` 抽為獨立 Pass 1（無屬性／子節點／規則異動或 `force` 時 O(1) 跳過，有變更時沿 `StyleRecalcRoot`／髒路徑一次展開全部 `InvalidationSet`、`structural`、`mark_earlier_siblings` 與 slotted 兄弟傳播），Pass 2 成為純 Restyle 並徹底消滅尾端二次 `walk.children`，讓第 5 段 `FlatTree` 直接涵蓋 class／attribute 切換觸發的大面積子樹失效；不選僅預掃兄弟的 4B-b。
9. **2026-12-06（第 5 段 決定 5A 選 5A-a）**：採用按需可重用 DFS 前序 `FlatTreeArena`（SoA）＋純 safe Rust `split_at_mut` 兄弟分批工作單元（`WORK_UNIT` 兼顧寬扁大樹與深層樹、無逐層 barrier）＋每 worker 重用 `WorkerScratch`（含 `StyleBloom` LCA 同步與緊湊 L1 `MatchedPropertiesCache`／`PresentationAttributeCache`／`WholeElementPresentationCache`，查詢順序 `私有 L1 → 唯讀 L2`，Phase 3 依序回併 L2 並寫回 DOM、`AtomicU16` 依賴旗標、`content: attr()`、局部委派 Shadow host／動畫子樹），debug build 逐元素交叉核對單執行緒結果；不選具逐層 barrier 與鎖競爭的 BFS＋分片鎖（5A-b）。
10. **2026-12-06（第 5 段 實測微調選 選項 A）**：依 Speedometer 3.1 與 `samply` 剖面結果收斂四處瓶頸——改用 `ThreadPool::in_place_scope`＋共享 `Mutex<Vec<SiblingChunk>>` 讓主執行緒直接參與 chunk 0 免 `__psynch_cvwait` 空等、將自動總執行緒數調整為 `(cores / 2).clamp(1, 4)`（建立 `N - 1` 條 `StyleWorker`，貼合 Apple M4 4 顆 P-core 並將 worker mimalloc 記憶體減半）、`can_parallelize_under` 排除 `parents.moved` 且 `reaches_parallel_threshold` 跳過動畫／移除委派容器並保留其子樹平行機會（消除 `NewsSite-Nuxt` 1.21 ms/iter 無效雙重計算）、`push_node_record` 僅於有 `class` 屬性時呼叫 `cx.class_names`、L1 MPC 改為 64 sets 搭配 `hit_ways` 與 `merge_hot_from`（> 16 筆時僅回併曾重用項目，消除 `React-Stockcharts-SVG` 0.49 ms/iter 合併與 L2 驅逐），並將 `DEFAULT_PARALLEL_THRESHOLD` 調升至 `384`；不選僅調門檻的選項 B 或維持初版退步的選項 C。

## 待決定

無（全五段設計決定均已確認；第 5 段完成後依實測校準派工門檻、`WORK_UNIT` 與量測結果）。

## 之後的可能

- **Lazy-Sync 持久 SoA ＋ 規則級增量 `Reasons`**：若第 5 段實測發現中大型頁面反覆局部改動仍受限於按需攤平成本，可將 `FlatTreeArena` 升級為惰性同步持久層並搭配規則級增量。
- **Shadow DOM 內部平行化**：補上 `ScopeSources` 表與 `dom_parent` 陣列，使含大量 Web Components／Shadow Root 的頁面（如 `TodoMVC-Lit-Complex-DOM`）也能直接進入 `FlatTree` 平行計算。
- **`:has()` 精細 invalidation 與平行支援**：消除含 `:has()` 時 `force = true` 整份重算。
- **`ComputedStyle::hash_inherited_summary` 納入 `variables` 雜湊**：若實測發現大量僅差 custom properties 的父元素在 MPC 產生碰撞時補入。
