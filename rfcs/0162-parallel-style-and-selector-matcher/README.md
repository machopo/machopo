# RFC 0162：統一 Bytecode Selector Matcher、Style 膠合層瘦身與按需 `FlatTree` 平行 Style 引擎

- 開始日期：2026-12-06
- 狀態：✅ 已完成：2026-12-06
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

承接 RFC 0157（完成 `ComputedStyle` 152 B 分組、雙表 `MatchedPropertiesCache` partial hit 與 CSS 宣告／SVG hints 瘦身，將 Apple M4 上 Speedometer 3.1 的 `recalc_style` 由 `55.42 ms/iter` 壓至 `45.07 ms/iter`）並落實兩份 Style 路線圖的第二步：在**維持 100% 純 safe Rust、既有 crate 邊界與 `sanity.py boundary`（無全域／TLS 執行緒池）**的前提下，以單一 RFC 分五段同時收割 Speedometer 3.1 單核熱點與大批次／大樹多核擴展性：

1. **Walk／Cascade／動畫膠合層止血與低開銷 `recalc_style`**：加入節點級動畫／顯式繼承快篩旗標（維持 `Node` 56 B）、移除無動畫元素每趟 5–8 次 `node_rare` 與 4 次空 `keep_detached_animations`、為 `animation_style::style_change` 補上相同樣式早退與群組 `Arc::ptr_eq` 跳過（含零配置 `for_each_longhand_of` 與具名 `transition-property` 堆疊快路徑）、跳過葉／單一非元素子節點 `StyleBloom::push`/`pop`、借用 `&UrlContext`，並導入 `StyleRecalcRoot`（含 `siblings_changed_under` 零祖先走訪）壓低高頻 `20–50 µs` 小呼叫（`8.89 ms/iter`）；
2. **統一純 Safe Rust Bytecode Selector Matcher（`MatchElement` + `MatchSink`）與 `Walk::matching`／桶收集瘦身**：以零 `unsafe`、零 `dyn` 單態化泛型 trait 實作涵蓋全選擇器語法之平面 Bytecode Matcher（12-byte `Op`、`Send + Sync` `BytecodeStore`），同時服務單核 `DomMatchElement`、`SelectorQuery` 與多核 `FlatMatchElement`；同步以 24-byte `HotEntry`／20-byte `ColdEntry` 冷熱分離、`attrs`/`marker`（延後至 `display: list-item`）/`selection` 專桶、`:is()` 與 `:link`/`:any-link` 標籤展開、頂層不可達 `:visited` 剪枝、`SkipKey` 首指令跳過與精確互斥 `COLD_MULTI_SELECTOR` 消除 `selectors` crate 的 `_platform_memcmp` 陷阱與桶收集空轉（直攻 `18.90 ms/iter` Matching 熱點）；
3. **`SelectorQuery` 全面加速**：接入同一份 Bytecode Matcher 與零副作用 `NoopSink`（免建 `SelectorCaches`/`MatchingContext` 與 `&mut dyn FnMut`），補上單 compound 零配置走樹與多 compound `SmallVec`、跳過非元素節點、以 interned `DomString::addr()` 加速 `#id`/屬性比對、在 `dom::Cx::has_class_without_alloc` 對 `CLASSES_STALE` 免配置掃描、以 subject `list_bloom` 交集推廣子樹剪枝並修正 quirks mode `query_first("#id")` 大小寫行為（直攻 `8.05 ms/iter`）；
4. **`Sync` 底座、實例擁有 `StylePool` 與 Pass 1／Pass 2 解耦**：拆離 `PinnedRuleIndex { Arc<RuleIndex>, Rc<[DomString]> }`、建置惰性唯讀 `Arc<NameSnapshot>`（讓 worker 零接觸 `dom::names::TABLE` TLS）、移除 `RefCell<MatchedPropertiesCache>` 並補齊 MPC／`WholeElementPresentationCache`/`PresentationAttributeCache` 無鎖唯讀查詢、仿 `compositor::RasterPool` 建立實例擁有惰性 `StylePool`（搭配 `RendererFlags::num_style_threads` 與 `--num-style-threads`），並以 `Node::recalc: Cell<u8>`（零記憶體膨脹）將 `Walk::invalidate`（Pass 1）與 `Walk::restyle`（Pass 2）完全解耦、消滅尾端二次走樹；
5. **按需輕量 `FlatTree`（SoA）＋ `rayon` 多核平行 Style ＋ 並發 L1/L2 雙表 MPC**：在跨次重用、帶上限回收的 `StyleEngine::flat_arena` 上對達門檻（預設 `384` 非委派髒元素）之一般 light-DOM 子樹進行拍平，透過 `StylePool`（預設總執行緒 `(cores / 2).clamp(1, 4)`、背景 `N - 1` 條 8 MiB stack `StyleWorker`）與 `in_place_scope`＋共享 `Mutex<Vec<SiblingChunk>>` 動態工作竊取（`WORK_UNIT = 32`、`PARALLEL_SPLIT_MIN = 64`，`CrRendererMain` 直接參與 chunk 0、單一大子樹脊柱原地降層）並行執行 Matching／Cascade／Hints，搭配「唯讀共享 L2＋每執行緒私有 64-set L1 MPC（附 `hit_ways` 與 `merge_hot_from` 熱項目回併）」零爭用快取，並於 debug build 以 `verify_parallel_styled` 全量交叉核對單執行緒結果。

完整驗收、mutation test、reftest／WPT 與 Speedometer 3.1／`samply` 實測結果（Apple M4 20 套件累積幾何平均 **`0.964`／−3.6%**、總和 `568.3 → 551.2 ms`、`samply` `recalc_style` 降逾 25%、`SelectorQuery` 降 13.3%）見 `progress.md`。相關現行限制記於 `docs/limitations.md`。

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
   - `.pftrace` 實測顯示上述 `31.26 ms/iter` 僅來自 **34.3 次/iter** 的大批次重算（單次 `0.5–2.7 ms`，涵蓋 `Charts-observable-plot` 98%、`TodoMVC-Lit` 98%、各 Complex-DOM 87–96%、`NewsSite-Next`/`Nuxt` 各半）；在真實大頁面或大樹整頁重算上，單執行緒更有明顯瓶頸。
   - 原本的 `RuleIndex`（含 `Rc` 與 `Vec<DomString>`）、`dom::names::TABLE` TLS、`RefCell<MatchedPropertiesCache>` 與耦合於同趟 DFS 的 `Walk::invalidate`／`Walk::restyle` 阻擋了純 safe Rust 多核平行化。

**目標**：

- 在 100% 純 safe Rust、零 `sanity.py boundary` 例外、不影響網頁行為的前提下：
  - 透過第 1–3 段大幅削減單核 `recalc_style` 膠合層、Matching 與 `SelectorQuery` 成本（讓 `< 200 µs` 小批次、`SelectorQuery` 與大批次底速同步受益）；
  - 透過第 4–5 段建立實例擁有 `StylePool`、可重用 `FlatTreeArena` 與零爭用 L1/L2 並發快取，使大批次與大樹頁獲得多核平行加速且不拖累小型批次或記憶體峰值。

**不在範圍內**：

- **Eager Write-Through 或持久型 SoA DOM 鏡像**（如原版 Ladybird）：維持按需大批次 `FlatTree`，避免拖慢 `createElement`/`setAttribute`/`innerHTML` 等 DOM 寫入路徑；持久 Lazy-Sync SoA 與規則級增量 `Reasons` 留待後續視需要再議。
- **使用 `unsafe` 繞過 `elise` GC 借用或實作無鎖指標結構**：全篇維持 `unsafe_code = "deny"`。
- **HTML／CSS parser、文字引擎（`crates/text`，另由 RFC 0161 處理）、box layout、paint 與 V8 PGO**。
- **平行化 `:has()` 與首版平行化複雜 Shadow DOM 內部**：遇 `:has()` 退回單執行緒、Shadow host／動畫／移除子樹局部委派回單執行緒 `Walk`（純 light DOM 子樹全速平行），相關限制已同步記於 `docs/limitations.md`。

## 設計概要

對網頁作者與瀏覽器使用者而言，所有樣式計算結果、CSSOM、選擇器查詢、動畫／轉場事件與 DevTools `explain` 行為完全不變（並額外修正 quirks mode 下 `querySelector("#id")` 大小寫匹配 bug）。

對維護 `dom`、`css`、`style_resolver`、`style`、`animation`、`renderer`、`browser` 與 `shell` 的開發者而言，建立以下架構與不變式（已同步更新 `docs/architecture.md`、`docs/testing.md` 與 `crates/style/README.md`）：

- **單核膠合層與快篩位元**：`Node::more` 新增 `HAS_ANIMATIONS`、`HAS_PSEUDO_ANIMATIONS`、`CHILD_HAS_EXPLICIT_INHERITANCE`，`Node` 既有 2-byte padding 新增 `recalc: Cell<u8>`（維持 `size_of::<Node>() == 56`）；無動畫元素完全跳過 `node_rare` 與 `forget_pseudo_animations`、`animation_style::style_change` 與 `transition: all` 以群組 `Arc::ptr_eq` 與零配置堆疊路徑早退、葉／單一非元素子節點跳過 `StyleBloom::push`/`pop`，並由 `DocumentData::style_recalc_root` 維護最小重算根 LCA。
- **統一 Bytecode Selector Matcher**：`crates/style/src/matcher.rs` 以零 `unsafe` 單態化 `MatchElement` + `MatchSink` 泛型引擎取代執行期 `selectors::matching` 與舊 `EasySelector`／`Compounds` 兩套局部快路徑，同時服務 `DomMatchElement`、`SelectorQuery` 與多核 `FlatMatchElement`；debug build 保留與 `selectors::matches_selector` 的逐筆交叉核對。
- **`Sync` 規則索引與 `StylePool`**：`RuleIndex` 拆離主執行緒 pin 並由 `PinnedRuleIndex { Arc<RuleIndex>, Rc<[DomString]> }` 共享；`dom::names::snapshot()` 提供惰性失效重建之唯讀 `Arc<NameSnapshot>`；`MatchedPropertiesCache`、`PresentationAttributeCache` 與 `WholeElementPresentationCache` 移除 `RefCell` 並提供無鎖唯讀查詢；每個 renderer 實例擁有惰性 `Arc<StylePool>`（仿 `compositor::RasterPool`，預設 `(cores / 2).clamp(1, 4)` 建 `N - 1` 條 8 MiB stack `StyleWorker`，`--num-style-threads N` 覆寫，零全域靜態 pool）。
- **兩階段解耦與按需 `FlatTree`**：Pass 1（`Walk::invalidate_*`）獨立展開失效集合與兄弟／slotted 標記寫入 `LOCAL_STYLE_RECALC`/`NEEDS_STYLE_RECALC`；Pass 2（`Walk::restyle_*`）在未達門檻的小批次走單核快路徑，對達門檻（預設 `384` 非委派髒元素）的一般 light-DOM 子樹拍平至可重用 `StyleEngine::flat_arena`，透過 `pool.in_place_scope`＋共享 `Mutex<Vec<SiblingChunk>>` 讓主執行緒與 `StyleWorker` 以 `split_at_mut`＋`WORK_UNIT = 32` 動態工作竊取並行計算（唯讀共享 L2＋每執行緒私有 64-set L1 MPC 附 `hit_ways` 追蹤），Phase 3 於主執行緒依序寫回 `AtomicU16` 依賴旗標、以 `merge_hot_from` 回併熱 L1 快取、寫回 `ElementStyle` 與執行 inline 委派（debug build 以 `verify_parallel_styled` 逐筆核對單執行緒結果）。

## 詳細設計

### 第 1 段：Walk／Cascade／動畫膠合層止血與低開銷 `recalc_style`

主要改動：`crates/dom/src/{lib,style,animations,event,ua_shadow}.rs`、`crates/css/src/{properties,interpolate}.rs`、`crates/animation/src/{timing,transition,css_animation}.rs`、`crates/style_resolver/src/animation_style.rs`、`crates/style/src/lib.rs`。

#### 選項 1A：節點級動畫／顯式繼承快篩與 `Walk::cascade`／`Walk::children` 清理（已採 **1A-a**）

| 選項 | 做法 | 優缺點與成本 | 四大瀏覽器對照 |
| --- | --- | --- | --- |
| **1A-a（採用）** | (1) `Node::more` 新增 `HAS_ANIMATIONS`、`HAS_PSEUDO_ANIMATIONS` 與 `CHILD_HAS_EXPLICIT_INHERITANCE`：`Walk::cascade` 僅在有動畫位元或 `may_start_change` 成立時進 `Walk::animate`，僅在 `HAS_PSEUDO_ANIMATIONS` 置位時呼 `forget_pseudo_animations`；`keep_detached_animations` 先判 `!removed.is_empty()`；(2) `animation_style::style_change` 與 `may_start_change` 先以 `Arc::ptr_eq`／`diff_groups` 早退，編譯期常數 `PHYSICAL_ANIMATABLE_TABLE`＋零配置 `for_each_longhand_of`＋`#[inline]` `diff_groups`/`style_group`＋`milliseconds` 64-byte 堆疊緩衝＋`ElementAnimations::style_change` 單筆與 ≤16 筆具名 `transition-property` 堆疊快路徑＋`CssAnimations::style_change` 空清單早退；(3) 以文件級活躍動畫旗標搭配節點級 `HAS_ANIMATIONS` 維持非動畫子元素 clean fast-path，以父節點 `CHILD_HAS_EXPLICIT_INHERITANCE`（懶清除）取代全子掃描；(4) 非 host／非 `<slot>` 父節點直接走 `first_child`/`next_sibling`（`invalidate_children_direct`/`restyle_children_direct`）、葉／單一非元素子節點跳過 `StyleBloom::push`/`pop`、`form_control` 先判 `IN_SHADOW_TREE`/tag、`has_own_blocking_wheel_listener` 先判 `HAS_LISTENERS`、`Walk` 直接借用 `&UrlContext` | 改動高度集中、零架構風險，直接消滅 `Walk`/`animations`/`transitions` 固定稅（實測單段 `animations/transitions` −60.6%、`NewsSite-Nuxt` −4.3%），各項皆由 debug 斷言與 mutation test 守住 | **Blink** `Node::HasAnimations`、`Element::HasExplicitlyInheritedProperties`、葉節點免 bloom、transition 比較先比 `DataRef` 指標；**WebKit** 同以 `RenderStyle` 群組指標與每元素動畫旗標早退；**Stylo** 葉節點跳過 `StyleBloom`；**Ladybird** 每元素動畫旗標與葉節點早退 |
| **1A-b（極簡版）** | 只做動畫早退與 `keep_detached_animations` 空判，不加節點快篩位元、不動葉節點 `StyleBloom` 與具名 transition 堆疊快路徑 | 改動更小，但無法解除 `animated_children` 對 clean fast-path 的干擾，葉節點仍白跑 bloom，具名 transition 仍反覆配置 | 落後四大瀏覽器對葉節點與每元素動畫快篩的處理 |

#### 選項 1B：是否在第 1 段導入 `StyleRecalcRoot`（已採 **1B-a**）

| 選項 | 做法 | 優缺點與成本 | 四大瀏覽器對照 |
| --- | --- | --- | --- |
| **1B-a（採用）** | 效法 Blink `StyleRecalcRoot`，在 `dom::DocumentData::style_recalc_root` 維護所有已連線髒節點之最小共同祖先（LCA），搭配 `OWN_DIRTY_STYLE_MASK` 早退、`ptr_eq` 早退與一般父節點直系兄弟 `siblings_changed_under` 零祖先走訪快路徑，於節點移除涵蓋目前根、`attach_shadow` 或 slot 重新分配移動節點時保守退回 `document`；`StyleEngine::recalc_style` 在無全域條件且上層祖先乾淨時透過 `Walk::recalc_root_ancestors` 沿根祖先鏈建立 `StyleBloom` 與 `Parents`，由 `Walk::invalidate_from_root`／`Walk::restyle_from_root` 局部起動並往後傳播兄弟集，debug build 走訪完執行全樹清零斷言 `assert_tree_style_clean` | 精準命中 `NewsSite-Next`/`Nuxt` 與 `Perf-Dashboard` 的高頻小呼叫，並成為第 4 段 Pass 1 的最小起點；LCA 不變式由單元測試、mutation test 與 debug 全樹掃描守住 | **Blink** `StyleRecalcRoot`（`StyleTraversalRoot`）；**Stylo** `ServoRestyleRoot`；**WebKit** 沿祖先 `hasDirtyStyle` 定位最小根；**Ladybird** 尚未做通用 LCA 根 |
| **1B-b** | 第 1 段不做 `StyleRecalcRoot`，維持從 `document` 頂層走起 | 零 DOM LCA 維護成本，但數百次 1–5 節點更新仍須掃過頂層寬容器的所有乾淨兄弟 | 落後 Blink `StyleRecalcRoot` 與 Gecko `ServoRestyleRoot` |

---

### 第 2 段：統一純 Safe Rust Bytecode Selector Matcher 與 `Walk::matching`／桶收集瘦身

主要改動：`crates/style/src/matcher.rs`（新增）、`crates/style/src/rule_index.rs`、`crates/style/src/selector.rs`、`crates/style/src/lib.rs`。

#### 選項 2A：Bytecode Selector Matcher 涵蓋範圍與架構（已採 **2A-a**）

- **2A-a（採用：完整純 Safe Rust Bytecode + `MatchElement`/`MatchSink` 泛型 trait）**：將全部 30 種 `selectors::parser::Component`（窮舉無 wildcard）與 24 種 `SimplePseudoClass`（含 `:lang()`/`:dir()` 共 26 種非結構偽類）編譯進緊湊 12-byte `Op` 之 `Send + Sync` `BytecodeStore`（雙 `NameId` 整數比對免 `_platform_memcmp`、標準 `#id` 與區分大小寫 `[attr=val]` 以 interned `DomString::addr()` O(1) 比對、quirks `:hover`/`:active`、DevTools 強制狀態、`:nth-*`/`of S` 與 `:has()` 跨 `RuleIndex` `store_addr` 隔離快取、無遞迴貪婪 `Descendant` 與深層回溯、`DomMatchElement`/`DomSink` 批次寫回 subject `state_dependencies`），編譯時上提 bucket 主鍵至 op 0 搭配 `SkipKey` 跳過重測；`selectors::matching::matches_selector` 僅留為 `linear` 測試、debug 逐筆交叉斷言與超過 `u16` 上限的惰性 fallback（實測所有測試 `fallback_selectors_for_testing() == 0`）。
- **2A-b（不選：漸進擴充 `EasySelector`）**：`:is`/`:not`/`:nth-*`/`:host`/`::slotted` 仍掉回 `selectors` crate，且多核 `FlatNode` 仍須另寫一套 `selectors::Element`。

#### 選項 2B：`Walk::matching`／`RuleIndex` 桶結構與 UA 規則瘦身（已採 **2B-a**）

- **2B-a（採用：全套桶瘦身）**：(1) 24-byte `HotEntry`＋20-byte `ColdEntry` 冷熱分離；(2) 新增 `attrs`（配 `attr_bits` 與 `has_attr_selectors`，無 author/shadow 屬性選擇器時只對 UA 已知 `{hidden, dir, type}` 算屬性 bloom）、`marker`（樹層延後至 `display: list-item` 比對）與 `selection` 專桶；(3) `:is()` 有限標籤聯集與 `:link`/`:any-link` 展開入標籤桶，頂層不可達 `:visited` 直接剪枝不入桶（UA `html.css` 的 `other` 桶縮至 3 條，對 HTML 元素僅剩 1 條 `:focus-visible`）；(4) `eval_covered` 覆蓋 quirks `#id` 與混寫重複 class 零 fallback，同規則跨非互斥桶才設 `COLD_MULTI_SELECTOR`；(5) 僅 fallback 時才惰性建構 `MatchingContext`／`SelectorCaches`。
- **2B-b（不選：保守瘦身）**：保留 40-byte `BucketEntry`，L1 快取密度較低。

---

### 第 3 段：`SelectorQuery` 全面加速

主要改動：`crates/dom/src/style.rs`、`crates/style/src/selector.rs`、`crates/style/src/query.rs`。

#### 選項 3A：`SelectorQuery` 接入 Bytecode Matcher 與走樹／屬性快路徑（已採 **3A-a**）

- **3A-a（採用：統一接入＋DOM 零配置查詢）**：
  1. `SelectorQuery` 預編譯全部非 pseudo-element 選擇器進統一 `BytecodeStore`＋pinned `DomString` 位址，直接執行統一 bytecode＋`NoopSink`（徹底消除 `SelectorCaches`/`MatchingContext` 與 `&mut dyn FnMut`，全為 pseudo-element 清單 O(1) 早退）；
  2. 單 compound 查詢走零配置 `walk_single_compound`（無 `levels`/`chain` `Vec` 與 `matched_above`），多 compound 用堆疊 `SmallVec`，全部走樹跳過非元素節點不呼 `first_child`；
  3. `dom::Cx::has_class_without_alloc` 於 `CLASSES_STALE` 時直接掃描原始 `class` 屬性（單 token 標準模式走 interned `DomString::addr()` O(1) 比對）而不觸發 `make_class_list` 堆配置，同步切入 `DomMatchElement` 與 `StyleElement`；
  4. `Compound::matches` 按 `tag → #id (interned addr) → .class (has_class_without_alloc) → [attr=val] (interned addr)` 比對，並修正 quirks mode 下 `query_first("#id")` 誤走區分大小寫 `element_by_id` 的既有 bug；
  5. 維持 `Node::bloom` 為 32-bit（守住 `Node` 56 B 與建樹零額外開銷），於含 `+`/`~`/多選擇器清單的一般走樹以各非 pseudo-element 分支 subject bloom 交集（`list_bloom`）剪枝，並為 `matches`/`closest` 補上單 compound 快路徑。
- **3A-b（不選：擴大 `Node::bloom`）**：會撐大 `Node` 或加速 32-bit bloom 飽和並拖慢 DOM 建樹。
- **3A-c（不選：僅接 Bytecode 不修單 compound 與 `CLASSES_STALE`）**：放掉 `TodoMVC-jQuery` `make_class_list` 與單 compound 走樹配置熱點。

---

### 第 4 段：`Sync` 底座、實例擁有 `StylePool` 與 Pass 1／Pass 2 解耦

主要改動：`crates/dom/src/{names,lib,style,slot}.rs`、`crates/style_resolver/src/{cascade,hints,animation_style}.rs`、`crates/style/src/{pool,hints,rule_index,shadow_sheets,lib}.rs`、`crates/style/Cargo.toml`、`crates/renderer/src/{render_thread,frame_view,render_thread/documents}.rs`、`crates/browser/src/{render_process_host,web_contents}.rs`、`crates/shell/src/{main,window,headless,browser_window,devtools_pipe_handler}.rs`。

#### 選項 4A：`Sync` 底座與實例擁有 `StylePool`（已採 **4A-a**，並經第 5 段選項 A 收斂執行緒數與排程模型）

- **4A-a（採用）**：
  1. `RuleIndex` 抽離 `DomString`（編譯期斷言 `Send + Sync`），由主執行緒上的 `PinnedRuleIndex { index: Arc<RuleIndex>, _pins: Rc<[DomString]> }` 持有 `Arc<RuleIndex>` 並釘住所引用字串位址；`WholeElementPresentationCache` 鍵改存 `Box<str>`、透過 `ensure_svg_table` 預建 `SvgHintTable` 並提供無鎖唯讀 `get_readonly`；
  2. `dom::names::snapshot()` 惰性產出 `Arc<NameSnapshot>`（`Send + Sync`，於新增動態名稱或查表式 `QualifiedName` 時失效重建），確保 worker 零接觸 `dom::names::TABLE` TLS；
  3. 移除 `RefCell<MatchedPropertiesCache>`，`MatchedPropertiesCache` 與 `PresentationAttributeCache` 加上無鎖唯讀查詢與編譯期 `Send + Sync` 斷言；
  4. 仿 `compositor::RasterPool` 建立實例擁有、惰性啟動的 `StylePool { num_threads, pool: OnceLock<Option<rayon::ThreadPool>> }`（8 MiB stack、背景建立 `num_threads - 1` 條 `StyleWorker` 與主執行緒合計 `num_threads` 條，零全域靜態 pool；`StyleEngine::new()` 預設 `None`，renderer 預設總執行緒數採 `(cores / 2).clamp(1, 4)` 並串接 `RendererFlags::num_style_threads` 與 `--num-style-threads N`）。
- **4A-b（不選：保守固定單執行緒且不接 CLI 旗標）**。

#### 選項 4B：Pass 1（Invalidation）與 Pass 2（Restyle）解耦程度（已採 **4B-a**）

- **4B-a（採用）**：實查 `Node::flags` 32 bit 已滿（bit 29 為 `mutation::HAS_OBSERVERS`），改於 `Node` 原有 2-byte padding 增設 `recalc: Cell<u8>`（編譯期斷言 `size_of::<Node>() == 56`）承載 `StyleFlags::LOCAL_STYLE_RECALC`，區分僅重算自身與 `NEEDS_STYLE_RECALC`（整棵子樹）；將 `Walk` 完整拆為 Pass 1（`invalidate_from_root`／`invalidate_element`，`force == true` 或乾淨 `StyleRecalcRoot` 時 O(1) 跳過，否則一次展開全部 `InvalidationSet`、`structural`、`mark_earlier_siblings`、slotted 兄弟與 `<slot>` `::slotted()` 分配元素並寫入 `LOCAL_STYLE_RECALC`/`NEEDS_STYLE_RECALC`）與 Pass 2（`restyle_from_root`／`restyle_element` 純計算），徹底消滅尾端二次走樹並讓第 5 段 `FlatTree` 直接吃到 class／attribute 觸發的大面積子樹失效（對標 Blink `StyleInvalidator`＋`StyleChangeType::kLocalStyleChange`/`kSubtreeStyleChange`）。
- **4B-b（不選：最小解耦）**：無法讓第 5 段平行化 class／attribute 觸發的大面積子樹失效。

---

### 第 5 段：按需輕量 `FlatTree`（SoA）＋ `rayon` 多核平行 Style ＋ 並發 L1/L2 雙表 MPC

主要改動：`crates/dom/src/lib.rs`、`crates/style_resolver/src/{cascade,hints}.rs`、`crates/style/src/{parallel,pool,bloom,matcher,rule_index,hints,lib}.rs`、`crates/shell/src/main.rs`。

#### 選項 5A：平行遍歷模型與跨執行緒快取策略（已採 **5A-a**＋**選項 A** 實測微調）

- **5A-a（採用：DFS 前序 `FlatTreeArena` + `in_place_scope` 動態工作竊取 + 唯讀 L2／私有 64-set L1 熱回併快取）**：
  - **按需拍平與門檻**：`StyleEngine::flat_arena` 跨次重用全部 SoA `Vec`（帶上限 `shrink_if_large`、編譯期斷言 `Send + Sync`、零 TLS）；Pass 2 進入一般 light-DOM 容器（非 `moved`、無 `:has()`、無 bytecode fallback、無 `viewport_changed`/強制狀態/shadow/`<use>`）時，先以有界 `reaches_parallel_threshold`（`DEFAULT_PARALLEL_THRESHOLD = 384`）回傳 `ThresholdProbe { reached, skipped_light_delegate }`——跳過 shadow host、`<slot>`、UA shadow 控制項與動畫／移除委派節點，若未達門檻但曾略過帶子節點之動畫容器仍允許往子層探測非動畫子樹，否則關閉子層探測。拍平時建立祖先 context 前綴（含 `Features::ancestor_positional` 與 `Features::ancestor_sibling_or_type` 至多 512 兄弟，及任意 HTML `<table>` 屬性），並以 `dom::Cx::for_each_attribute_raw` 避開無 `[style]` 規則之 `style` 序列化、僅於有 `class` 屬性時呼 `cx.class_names`。
  - **無空等 `in_place_scope` 動態排程**：背景僅開 `num_threads - 1` 條 `StyleWorker`（預設總執行緒 `(cores / 2).clamp(1, 4)`，Apple M4 對應 4 顆 P-core、免落入 E-core 拖尾並將 worker mimalloc 記憶體減半）；單一大子樹脊柱與 `< 64`（`PARALLEL_SPLIT_MIN`）切片直接在主執行緒原地處理免喚醒；多塊分叉以純 safe Rust `split_at_mut`＋`WORK_UNIT = 32` 打包小兄弟子樹，經 `pool.in_place_scope` 與共享 `Mutex<Vec<SiblingChunk>>` 讓主執行緒（獨立 `scratches[0]`、t=0 立刻執行 chunk 0、免 `__psynch_cvwait` 空等）與背景 worker 同步消化，worker 遇大子樹時以 `par_iter_mut` 遞迴切分。
  - **每執行緒 `WorkerScratch` 與 L1/L2 快取**：每條執行緒透過獨立 `Mutex<WorkerScratch>`（只在葉順序單元持鎖、絕不跨 `rayon` 派發，零爭用零死鎖）維護 LCA 差量同步 `StyleBloom`、`64`-set L1 MPC（`L1_MPC_SETS = 64` 附 `hit_ways` 64-byte 重用追蹤，L2 零配置）與惰性 `64`-set SVG 屬性／整元素 L1，搭配 `FlatMatchElement`（16 B `Copy`）／`FlatSink`（先讀後 `fetch_or` 原子 `selector_flags`/`state_deps`）與 `cascade_blocks_l1_l2`/`extend_declarations_l1_l2` 無鎖查讀 L2、寫入 L1。
  - **確定性 Phase 3 寫回與委派**：依序寫回非零原子 `selector_flags`/`state_deps`，依執行緒編號確定性合併 L1 回 L2（MPC 使用 `merge_hot_from`：`<= 16` 筆全併、`> 16` 筆僅併具 `hit_ways` 重用紀錄之熱項目以免一次性 SVG 幾何驅逐 L2）並保留容量重設 L1，最後按 DFS preorder 寫回 `ElementStyle`、`content: attr()`、`background_image_urls`、`viewport_used`、`CHILD_HAS_EXPLICIT_INHERITANCE` 與執行 inline `Delegate`；debug build 對每筆平行元素以獨立 `verify_cache` 跑 `verify_parallel_styled` 與單執行緒 `Walk::cascade` 逐筆核對。
- **5A-b（不選：BFS 逐層平行 + 分片鎖 MPC）**：深層樹每層均有 barrier 且每跨父節點需重建 `StyleBloom`，分片鎖在 Zipf 樣式分布下易生快取行乒乓（詳見 `details.md`）。

---

### 測試

所有階段皆以回歸測試、debug build 全量交叉檢查、mutation test、目標 reftest／WPT 與 Speedometer 3.1／`samply` 實測驗收，詳細結果與數據見 `progress.md`；各項 debug build 交叉斷言同步登錄於 `docs/testing.md`。

### 分階段

五個階段皆已完成並通過對應驗收（詳見 `progress.md`）：

1. **第 1 段（Walk／Cascade／動畫膠合層止血與 `recalc_style` 低開銷化）**：採 **1A-a**、**1B-a**，完成節點快篩位元、`transition: all` 群組早退與具名 transition 堆疊快路徑、葉節點免 bloom、暫存重用與 `StyleRecalcRoot`。
2. **第 2 段（統一 Bytecode Selector Matcher 與 `Walk::matching`／桶瘦身）**：採 **2A-a**、**2B-a**，落地純 safe Rust `MatchElement`/`MatchSink` 全語法 Bytecode Matcher 與冷熱分離 `RuleIndex` 桶瘦身。
3. **第 3 段（`SelectorQuery` 全面加速）**：採 **3A-a**，全面接入統一 Bytecode Matcher＋`NoopSink` 與零配置走樹／屬性／`has_class_without_alloc` 快路徑。
4. **第 4 段（`Sync` 底座、`StylePool` 與 Pass 1／Pass 2 解耦）**：採 **4A-a**、**4B-a**，清除跨執行緒阻礙、建立實例擁有 `StylePool` 並完整拆離 Invalidation 與 Restyle。
5. **第 5 段（按需 `FlatTree`＋`rayon` 多核平行 Style ＋ 並發 L1/L2 MPC）**：採 **5A-a** 並經 **選項 A** 實測微調，完成 `in_place_scope` 零空等排程、4 執行緒上限、熱項目回併 L1/L2 MPC 與全量驗證。

## 缺點

- **自研 Bytecode Selector Matcher 的規範維護成本**：未來新增 CSS selector 語法（如新的 pseudo-class 或 combinator）時，需同步更新 `SimplePseudoClass`、`BytecodeStore::compile_component`、`DomMatchElement`、`FlatMatchElement` 與 `rule_index::analyze`；現以 debug build 逐筆對照 `selectors::matches_selector` 與 WPT `css/selectors/` 守住語意一致。
- **按需 `FlatTree` 存在串行拍平與委派邊界**：未達 384 非委派髒元素門檻之批次及 `:has()`／Shadow DOM 內部／動畫子樹維持單執行緒（或局部委派回主執行緒），無法吃到多核（見 `docs/limitations.md`）。
- **`StyleRecalcRoot` 的 DOM 生命週期不變式**：任何移除、搬移或跨 shadow 樹操作皆不可留下過期 LCA 指標，需由 `dom` 單元測試與 debug `assert_tree_style_clean` 守住。

## 理由和其他做法

完整比較見 `details.md`：

- **為何選擇「薄泛型 trait 共用 Bytecode Matcher ＋ 單核瘦身 ＋ 按需 `FlatTree` 多核」（方案 A），而不選純多核綁死 `FlatTree`（方案 C）或純單核（方案 B）**：
  - `.pftrace` 實測證明 Speedometer 3.1 的 `Document::UpdateStyle` 呈現明顯雙峰：**61.5%（`31.26 ms/iter`）在 `>= 500 µs` 大批次**（可吃多核），另有 **27.5%（`14.01 ms/iter`）在 `< 200 µs` 小批次**外加 **`8.05 ms/iter` `SelectorQuery`**（絕不能開多核）。
  - 方案 C 若把 Bytecode Matcher 綁死在 `FlatTree`，小批次與 `SelectorQuery` 共 `22.1 ms/iter` 完全吃不到；方案 B 則放棄大批次與大樹頁的多核上限。方案 A 透過零成本單態化泛型 trait 只寫一套 Matcher，實測單核半場已收割 −3.0%（`0.970`）、疊加第 5 段多核再推至 −3.6%（`0.964`，`Charts-observable-plot` 單套件再 −3.8%）。
- **為何先做按需大批次 `FlatTree` 而非 Eager Write-Through 持久 SoA**：避免在 ~30+ DOM 寫入點增加維護成本與拖慢 `createElement`/`setAttribute`/`innerHTML`；待後續若有反覆局部大樹瓶頸再評估 Lazy-Sync 持久 SoA。
- **為何採用「唯讀 L2＋每執行緒私有 64-set L1＋`merge_hot_from`」快取與 `in_place_scope` 實例擁有 `StylePool`**：單執行緒零開銷、多執行緒零鎖爭用、100% 通過 `sanity.py boundary`；實測證實改用 `in_place_scope`（主執行緒免 `__psynch_cvwait` 空等）＋4 執行緒上限（避免落 E-core 拖尾與 mimalloc arena 膨脹）＋熱項目回併（防止一次性 SVG 驅逐 L2）是大批次穩定獲益的關鍵。

## 先例

完整四大瀏覽器逐項對照見 `details.md` 的「與四大瀏覽器的對照」：

- **Chrome / Blink**：參考 `StyleRecalcRoot`（`StyleTraversalRoot`）、`Node::HasAnimations`／`HasExplicitlyInheritedProperties`、transition 比較跳過相同 `DataRef` 群組、`StyleInvalidator` 與 `StyleResolver` 兩階段分離；Blink 本身為單執行緒匹配，machopo 進一步借鏡 Stylo 導入多核平行化。
- **Firefox / Stylo**：參考按需平行 DFS 子樹工作竊取（`WORK_UNIT` 兄弟分批＋`StyleBloom` LCA 同步）與 `ServoRestyleRoot`；不採用其跨執行緒借用 DOM 之 `unsafe` 實作，改以純 safe Rust `FlatTreeArena` 隔離 GC 生命週期。
- **Safari / WebKit**：參考編譯式選擇器快路徑（Selector JIT／bytecode 思想，machopo 改純 safe Rust bytecode 避開 JIT 複雜度與安全面）與 `RenderStyle` 群組指標早退。
- **Ladybird**：參考 SoA `FlatTree` 隔離 DOM 與 `rayon` 平行樣式計算；不採用其 Eager Write-Through 寫入鉤子（改按需大批次攤平），其規則級增量 `Reasons` 留待後續視需要評估。

## 已決定的事項

1. **2026-12-06（整體方向接受）**：採單一 RFC 分五段同時收割單核與多核（薄泛型 trait 共用 Bytecode Matcher ＋ Walk／動畫／`SelectorQuery` 單核瘦身 ＋ 按需 `FlatTree`／`rayon` 多核平行 Style 與 L1/L2 並發 MPC），不選放棄小批次與 `SelectorQuery` 的純 `FlatTree` 綁定方案，也不選放棄大批次多核上限的純單核方案。
2. **2026-12-06（第 1 段 決定 1A 選 1A-a）**：全套落地 Walk／Cascade／動畫膠合層止血——導入節點級動畫與顯式繼承快篩位元、跳過無動畫元素的 `Walk::animate` 與 3 次 `Walk::forget_pseudo_animations`、`keep_detached_animations` 空清單早退、`animation_style::style_change` 相同 `Arc`/值早退與 `transition: all` 編譯期常數物理表＋零配置 `for_each_longhand_of`／具名 transition 堆疊快路徑＋群組 `Arc::ptr_eq` 跳過、葉／單一非元素子節點跳過 `StyleBloom::push`/`pop`、`form_control`/`wheel` 快篩，以及借用 `&UrlContext`；不選保留過半固定開銷的極簡版 1A-b。
3. **2026-12-06（第 1 段 決定 1B 選 1B-a）**：於第 1 段同步導入對標 Blink `StyleRecalcRoot` 之髒節點 LCA（複雜異動保守退回 `document`、一般直系兄弟走 `siblings_changed_under` 零祖先走訪、debug build 全樹驗證無遺漏），精準消滅高頻小呼叫掃描頂層寬兄弟清單，並替第 4 段 Pass 1 Invalidation 打底；不選延後處理的 1B-b。
4. **2026-12-06（第 2 段 決定 2A 選 2A-a）**：建立純 Safe Rust 泛型 `MatchElement`/`MatchSink` trait 與完整平面 Bytecode Selector Matcher（覆蓋全部 30 種 `Component` 與 24 種 `SimplePseudoClass`、雙 `NameId` 整數比對、屬性 interned `value_addr`、`:not`/`:is`/`:where`、`:nth-*`/`of S`、`:empty`/`:root`、全部 combinator、`:host`/`::slotted`/`::part`/`::selection`、`:has` 與 subject 去重，debug build 保留與 `selectors::matches_selector` 交叉斷言），同時服務單核 `Walk::matching`、第 3 段 `SelectorQuery` 與第 5 段多核 `FlatNode`；不選僅漸進擴充 `EasySelector`、仍殘留 `selectors` crate 開銷與重複 trait 實作的 2A-b。
5. **2026-12-06（第 2 段 決定 2B 選 2B-a）**：全套落地 `RuleIndex`／`Walk::matching` 桶結構與 UA 規則瘦身——含 `has_attr_selectors` 跳過屬性掃描、24-byte `HotEntry`／20-byte `ColdEntry` 冷熱分離、僅跨非互斥桶規則設 `COLD_MULTI_SELECTOR`、獨立 `attrs`/`marker`（延後至 `display: list-item`）/`selection` 桶、`:is()` 與 `:link`/`:any-link` 標籤展開、頂層不可達 `:visited` 剪枝與僅 fallback 才建構 `MatchingContext`；不選保留 40-byte `BucketEntry` 的 2B-b。
6. **2026-12-06（第 3 段 決定 3A 選 3A-a）**：`SelectorQuery` 全面切入統一 Bytecode Matcher＋`NoopSink`（預編譯 `SelectorList` 進 `BytecodeStore`＋pinned `DomString` 位址、`matches`/`closest` 與一般查詢免建 `SelectorCaches`/`MatchingContext` 與 `&mut dyn FnMut`），補上單 compound 零配置走樹（免 `levels`/`chain` `Vec` 與 `matched_above`）＋ `SmallVec` 堆疊緩衝＋非元素節點跳過 `first_child`、`Compound` interned 位址比對與 `dom::Cx::has_class_without_alloc`（`CLASSES_STALE` 時直接掃描 `class` 屬性免觸發 `make_class_list` 堆配置）；維持 `Node::bloom` 為 32-bit（屬性＋class，守住 `Node` 56 B 與建樹零額外開銷），並在 `SelectorQuery` 側將 bloom 剪枝依 subject 需求位元交集推廣至含 `+`/`~`/偽類與多選擇器清單；不選撐大或加速飽和 `Node::bloom` 的 3A-b，也不選放掉單 compound 與 `make_class_list` 熱點的 3A-c。
7. **2026-12-06（第 4 段 決定 4A 選 4A-a）**：全套落地純 Safe Rust `Sync` 底座（`PinnedRuleIndex`／`Arc<RuleIndex>`、`WholeElementPresentationCache` 改 `Box<str>`＋預建 `SvgHintTable`＋`get_readonly`、`dom::names::Arc<NameSnapshot>`、移除 `RefCell<MatchedPropertiesCache>`＋MPC／`PresentationAttributeCache` 無鎖 `find_readonly`）與仿 `compositor::RasterPool` 之實例擁有惰性 `StylePool`（8 MiB stack、`StyleWorker`、`StyleEngine::new()` 預設 `None`、並補 `RendererFlags::num_style_threads` 與 `--num-style-threads`；原初設 `(cores * 3 / 4).clamp(1, 8)`，後依第 10 項決定調整為 `(cores / 2).clamp(1, 4)` 建 `N - 1` 條 worker）；不選寫死 1 核且缺執行期旗標的 4A-b。
8. **2026-12-06（第 4 段 決定 4B 選 4B-a）**：於 `Node` 原有 2-byte padding 增設 `recalc: Cell<u8>`（原本打算用 `Node::flags` 空餘位元，但實查 bit 29 已為 `mutation::HAS_OBSERVERS`，改用 padding 仍嚴格維持 `size_of::<Node>() == 56`）區分 `LOCAL_STYLE_RECALC` 與 `NEEDS_STYLE_RECALC`，將 `Walk::invalidate` 抽為獨立 Pass 1（無屬性／子節點／規則異動或 `force` 時 O(1) 跳過，有變更時沿 `StyleRecalcRoot`／髒路徑一次展開全部 `InvalidationSet`、`structural`、`mark_earlier_siblings` 與 slotted 兄弟傳播），Pass 2 成為純 Restyle 並徹底消滅尾端二次 `walk.children`，讓第 5 段 `FlatTree` 直接涵蓋 class／attribute 切換觸發的大面積子樹失效；不選僅預掃兄弟的 4B-b。
9. **2026-12-06（第 5 段 決定 5A 選 5A-a）**：採用按需可重用 DFS 前序 `FlatTreeArena`（SoA）＋純 safe Rust `split_at_mut` 兄弟分批工作單元（`WORK_UNIT = 32` 兼顧寬扁大樹與深層樹、無逐層 barrier）＋每執行緒重用 `WorkerScratch`（含 `StyleBloom` LCA 同步與緊湊 L1 `MatchedPropertiesCache`／`PresentationAttributeCache`／`WholeElementPresentationCache`，查詢順序 `私有 L1 → 唯讀 L2`，Phase 3 依序回併 L2 並寫回 DOM、`AtomicU16` 依賴旗標、`content: attr()`、局部委派 Shadow host／動畫子樹），debug build 逐元素交叉核對單執行緒結果；不選具逐層 barrier 與鎖競爭的 BFS＋分片鎖（5A-b）。
10. **2026-12-06（第 5 段 實測微調選 選項 A）**：依 Speedometer 3.1 與 `samply` 剖面結果收斂四處瓶頸——改用 `ThreadPool::in_place_scope`＋共享 `Mutex<Vec<SiblingChunk>>` 讓主執行緒直接參與 chunk 0 免 `__psynch_cvwait` 空等、將自動總執行緒數調整為 `(cores / 2).clamp(1, 4)`（建立 `N - 1` 條 `StyleWorker`，貼合 Apple M4 4 顆 P-core 並將 worker mimalloc 記憶體減半）、`can_parallelize_under` 排除 `parents.moved` 且 `reaches_parallel_threshold` 跳過動畫／移除委派容器並保留其子樹平行機會（消除 `NewsSite-Nuxt` 1.21 ms/iter 無效雙重計算）、`push_node_record` 僅於有 `class` 屬性時呼叫 `cx.class_names`、L1 MPC 改為 64 sets 搭配 `hit_ways` 與 `merge_hot_from`（> 16 筆時僅回併曾重用項目，消除 `React-Stockcharts-SVG` 0.49 ms/iter 合併與 L2 驅逐），並將 `DEFAULT_PARALLEL_THRESHOLD` 調升至 `384`、`PARALLEL_SPLIT_MIN` 調至 `64`；不選僅調門檻的選項 B 或維持初版退步的選項 C。

## 待決定

無。

## 之後的可能

- **Lazy-Sync 持久 SoA ＋ 規則級增量 `Reasons`**：若後續實測發現中大型頁面反覆局部改動仍受限於按需拍平成本，可將 `FlatTreeArena` 升級為惰性同步持久層並搭配規則級增量。
- **Shadow DOM 內部平行化**：補上 `ScopeSources` 表與 `dom_parent` 陣列，使含大量 Web Components／Shadow Root 的頁面（如 `TodoMVC-Lit-Complex-DOM`）也能直接進入 `FlatTree` 平行計算。
- **`:has()` 精細 invalidation 與平行支援**：消除含 `:has()` 時 `force = true` 整份重算。
- **`ComputedStyle::hash_inherited_summary` 納入 `variables` 雜湊**：若實測發現大量僅差 custom properties 的父元素在 MPC 產生碰撞時補入。
