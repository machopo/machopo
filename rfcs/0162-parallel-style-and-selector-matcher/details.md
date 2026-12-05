# RFC 0162 的細節：統一 Bytecode Selector Matcher、Style 膠合層瘦身與按需 `FlatTree` 平行 Style 引擎

這份是 `README.md` 的補充，記錄 2026-12-06 於 Apple M4（AC 供電、`main` `944513a3`、`perf` profile）實測的 Speedometer 3.1 `samply` 與 `.pftrace` 拆解數據、逐檔程式碼根因稽核、`MatchElement`/`MatchSink` 完整介面草案、所有 `!Send`/`!Sync`/TLS 阻礙清單、`FlatTree` SoA 記憶體佈局計算，以及四大瀏覽器對照。結論與決定以 `README.md` 為準。

## 2026-12-06 實測基線（Apple M4、AC 供電、10 iterations）

### 1. 全 20 套件 `samply` 分類與 `recalc_style` 子項拆解

總 CPU：`589.26 ms/iter`（`JS` 205.69、`text` 78.96、`DOM` 71.29、**`style` 49.87 (8.5%)**、`box layout` 40.51、`paint` 35.84、`sampling` 27.92、`other` 22.13、`GC` 16.29、`HTML parse` 15.18、`bindings` 13.09、`V8 API` 9.29、`canvas` 3.18）。

`recalc_style` 合計 **`45.07 ms/iter`**（對照 RFC 0154 落地時同機 `55.42 ms/iter`，RFC 0157 實降 `10.35 ms / −18.7%`）；獨立 `SelectorQuery` 合計 **`8.05 ms/iter`**。

| `recalc_style` 子項 | ms/iter | 佔比 | 代表函式（self ms/iter） |
| --- | ---: | ---: | --- |
| `matching: selectors crate` | 9.72 | 21.6% | `matches_complex_selector_internal` 6.69、`match_non_ts_pseudo_class` 0.92、`_platform_memcmp` 0.62、`attribute_name_at` 0.32、`attr_matches` 0.31、`matches_complex_selector_list` 0.20 |
| `matching: bucket/index/collect` | 8.67 | 19.2% | `Walk::matching::{closure#1}` (`offer_bucket`) 4.52、`Walk::collect_rule_blocks` 3.44 |
| `matching: EasySelector` | 0.51 | 1.1% | `match_easy_compound` 0.24、`match_easy_rest` 0.21 |
| `Walk`／`cascade` 膠合層與雜項 | 9.63 | 21.4% | `Walk::children` 2.99、`Walk::cascade` 2.08、`recalc_style` 0.40、`node_rare` 0.39、`Walk::animate` 0.61、`has_own_blocking_wheel_listener` 0.27、`FlatChildren::next` 0.26、`shadow_pseudo_id` 0.20、`removed_since_styled` 0.12 |
| `cascade/apply/adjust` | 5.47 | 12.1% | `cascade_as` 0.84、`cascade_blocks` 0.83、`css::properties::apply` 0.41、`inherit_with_border` 0.29、`svg_non_inherited_mut` 0.29 |
| `animations/transitions` | 3.65 | 8.1% | `ElementAnimations::style_change` 0.63、`interpolate::visit` 0.33、`LonghandId::physical_for` 0.33、`keep_detached_animations` 0.30、`LonghandId::animation_type` 0.30 |
| `hints (HTML+SVG)` | 3.47 | 7.7% | `style::hints::declarations` 0.90、`dec2flt::parse_number` 0.33、`svgtypes::parse_number` 0.28、`parse_hash_color` 0.21、`compute_flags` 0.16 |
| `MatchedPropertiesCache` | 2.15 | 4.8% | `hashes` 0.60、`find_hashed` 0.40、`same_inherited` 0.30、`matches_base` 0.19 |
| `ComputedStyle` eq/inherit | 0.67 | 1.5% | `PartialEq`、`inherit` |
| `invalidation` / `sheets` / `StyleBloom` / `inline` | 1.12 | 2.5% | `invalidation` 0.40、`sheets/rule_index_build` 0.37、`StyleBloom` 0.28、`inline_style` 0.07 |

`SelectorQuery`（`8.05 ms/iter`）：`query_first` 3.19、`Compound::matches` 1.14、`query_all` 0.90、`attribute_value_by_id` 0.80、`class_names`（含 `make_class_list` 配置）1.24、`matches_complex_selector_internal` 0.45、`_platform_memcmp` 0.15。套件集中度：`TodoMVC-JavaScript-ES6-Webpack-Complex-DOM` **4.57 ms**、`TodoMVC-jQuery` **1.35 ms**、`NewsSite-Next` **1.30 ms**、`TodoMVC-JavaScript-ES5` **0.48 ms**。

### 2. Perfetto `.pftrace` 單次 `Document::UpdateStyle` 耗時分佈（20 套件合計 `50.87 ms/iter`）

| 單次呼叫區間 | 呼叫次數／iter | 累計耗時／iter | 佔比 |
| --- | ---: | ---: | ---: |
| `< 20 µs`（noop／極小） | 5,253.3 | 2.26 ms | 4.4% |
| `20–50 µs` | 353.7 | 8.89 ms | 17.5% |
| `50–200 µs` | 27.7 | 2.86 ms | 5.6% |
| `200–500 µs` | 16.3 | 5.60 ms | 11.0% |
| `0.5–1.0 ms` | 23.2 | 16.64 ms | 32.7% |
| `1.0–2.0 ms` | 10.9 | 14.09 ms | 27.7% |
| `>= 2.0 ms` | 0.2 | 0.53 ms | 1.0% |

關鍵結論：
- **`>= 500 µs` 的大批次佔 `31.26 ms/iter`（61.5%）**，僅由 34.3 次/iter 貢獻（`>= 200 µs` 共 `36.86 ms/iter`／72.5%，50.6 次/iter），代表多核 `FlatTree`＋`rayon` 若把串行攤平＋回寫壓在 ~20–25% 內，在 Speedometer 3.1 亦具 ~12–18 ms/iter 的實質加速空間。
- **`< 200 µs` 的小批次佔 `14.01 ms/iter`（27.5%）**（尤以 `NewsSite-Next` 4.16 ms、`NewsSite-Nuxt` 4.09 ms、`Perf-Dashboard` 2.49 ms 為主），加上 `SelectorQuery` `8.05 ms/iter`，合計 `22.06 ms/iter` 必須靠單核膠合層瘦身、`StyleRecalcRoot` 與共用 Bytecode Matcher 解決。

## 第 1 段程式碼根因稽核（Walk／Cascade／動畫與高頻小呼叫）

1. **無動畫元素的 5–8 次 `node_rare` 與 4 次空 `keep_detached_animations`**：
   - `crates/style/src/lib.rs` 的 `Walk::cascade` 無條件呼叫 `Walk::animate`（1 次 `node_rare`）並對不存在的 `::before`/`::after`/`::marker` 各呼一次 `Walk::forget_pseudo_animations`（再 3 次 `node_rare`），兩者均未檢查 `removed.is_empty()` 即呼 `document_of` + `keep_detached_animations`（`crates/dom/src/animations.rs`）。
   - `Walk::element` 的 `take_animations_moved_on` 與 `read_animations` 亦未先以 `has_seen_animations()`／節點位元快篩；`removed_since_styled` 在 `has_seen_animations()` 後曾有節點移除時對每個被訪節點呼 `cx.node_id`（替無 id 節點分配 id）再查 `FxHashSet`。
2. **`transition: all` 且樣式未變時的 680+ 次 `physical_for` 浪費**：
   - `crates/style_resolver/src/animation_style.rs` 的 `style_change` 缺少無既有動畫時 `Arc::ptr_eq(old, &base)` / `*old == *base` 早退，且 `CssAnimations::style_change`（`crates/animation/src/css_animation.rs`）在無 CSS animation 時仍配置 `HashMap` 與 `Vec`。
   - `crates/animation/src/transition.rs` 的 `matching_transitions` 遇 `TransitionProperty::All` 遍歷全部 251 個 `LonghandId::ALL`，呼叫 `physical_for`（第 1 次）與 `animation_type`（內部再呼 `physical_for`，第 2 次），再於迴圈內對 ~180 個屬性呼叫 `css::interpolate::visit`（內部第 3 次呼叫 `physical_for`），且未先以 `ComputedStyle` 各 `Arc` 群組指標相等跳過整組未變欄位。
3. **Clean fast-path 癱瘓與葉節點 `StyleBloom` 空轉**：
   - `Walk::element` 中 `animated_children = changed && has_seen_animations()` 在 isolate 見過任何動畫後對每個樣式變動元素強制展開子節點並置 `parents.changed = true`，破壞所有子節點 clean fast-path。
   - `Walk::element` 在 `differs` 為真時無條件掃描全部直接子節點（`a_child_inherits_explicitly`）；葉節點（無 `first_child` 且非 `SHADOW_HOST`）仍執行 `style.clone()`、`StyleBloom::push`（雜湊 tag/ns/id/classes）、空 `Walk::children` 與 `StyleBloom::pop`。
4. **其餘每元素與每趟固定開銷**：
   - `form_control` 在檢查 `IN_SHADOW_TREE`／固定 tag 前就先呼叫非 inline 的 `cx.shadow_pseudo_id`（`crates/dom/src/ua_shadow.rs`）；
   - `cx.has_own_blocking_wheel_listener`（`crates/dom/src/event.rs`）即使節點無 listener 仍查 `parent`/`kind`/`is_shadow_root`；
   - `StyleEngine::recalc_style` 每次重新配置 `matched_rules: [Vec::new(); 5]`、2 份 `SelectorCaches` 並 clone `url_context`（含 `url::Url` heap `String`）；缺乏 `StyleRecalcRoot` 導致 354 次/iter 的 `20–50 µs` 呼叫每次從 `document` 頂層走過所有乾淨兄弟。

## 第 2–3 段程式碼根因稽核（Matching、`SelectorQuery` 與統一 Bytecode 介面）

### 1. `selectors` crate 與 `Walk::matching` 瓶頸清單
- **掉出 `EasySelector` 範圍**：`crates/style/src/rule_index.rs` 的 `compile_easy_component` 僅接受 `LocalName`、`Class`、`ID`、`DefaultNamespace(HTML)`、`ExplicitUniversalType` 與 `Child`/`Descendant`；所有屬性、26 種非結構偽類、`:not`/`:is`/`:where`/`:has`、`:nth-*`/`:empty`/`:root`、`+`/`~`、非 HTML namespace、`:host`/`::slotted`/`::part`/`::selection` 皆整體退回 `selectors::matching`。
- **隱藏 `_platform_memcmp`（0.62 ms/iter）**：`selectors` 的 `select_name` 先比較 `CssIdent::eq`（`crates/css/src/selector.rs`，比 `String` bytes！）才比較 `NameId`；`has_id` 與 `AttrSelectorOperator::eval_str` 亦走逐 byte `memcmp` 而非 interned `DomString::addr()`。
- **UA `html.css` 12 條未索引規則與 `::marker`**：`ua.other` 中 `:link`/`:visited`/`:active`、3 條 `:is(dir, menu, ol, ul) :is(...)`、`svg|*:not(svg|svg)`、`:focus-visible` 在每個 HTML 元素進入 `selectors::matching`（`:focus-visible` 觸發 `add_state_dependencies` 迫使新元素配置 `ElementData`；`:visited` 恆假）；`ua.other` 的 `::marker`（`Covered::Universal`）在每個 HTML 元素上 `push_block` 進 `matched_rules[3]` 再於 `Walk::cascade` 丟棄。
- **`Walk::collect_rule_blocks`／`offer_bucket` 浪費**：無屬性選擇器仍呼 `for_each_attribute_local` 掃全屬性算 `attr_bloom`；每份 `Source` 無條件建兩份 `MatchingContext`；`easy_ops` 重測已由 bucket lookup 擔保的 `id`/`class`/`tag`；`html.css` 50/126 條互斥 tag 多選擇器規則因 `FLAG_MULTI_SELECTOR` 全進 `matched_multi` 延遲去重路徑；40-byte `BucketEntry` L1 密度偏低。

### 2. `SelectorQuery`（`8.05 ms/iter`）瓶頸清單（`crates/style/src/query.rs`）
1. 即使 `compounds.full == false` 仍進 `with_full_match`，建構 6 張 `FxHashMap` 的 `SelectorCaches` + `MatchingContext` + `&mut dyn FnMut`；`matches`/`closest` 永遠走慢路徑。
2. 單 compound 查詢（如 `ES6-Webpack` 的 `[data-id="99"]`）仍建 `levels: Vec` 並呼叫 `matched_above` 爬祖先鏈配置 `chain: Vec`。
3. 走樹經由 `first_child`/`next_sibling` 遍歷所有文字與註解節點並雙重檢查 `NodeKind::Element`。
4. 屬性值比對存 `String` 做 `memcmp` 而非 interned `DomString::addr()`；對 `CLASSES_STALE` 的新 DOM 呼叫 `cx.class_names` 觸發大量 `make_class_list` 堆配置（`TodoMVC-jQuery` `0.76 ms`）。
5. `Compounds::of` 僅收單條選擇器、拒絕 `+`/`~`、`>` 強制 `full = true`、每 compound 限 1 class／1 `=` attr。

### 3. 統一純 Safe Rust `MatchElement` + `MatchSink` 泛型 Trait 草案
- **`MatchElement: Copy + Eq`**（16 B handle，單態化零 vtable）：
  - `type Id: Copy + Eq + Hash`（`StyleElement` 用 `std::ptr::from_ref(node.into_ref()).addr()` 零 `unsafe`；`FlatNode` 用 `u32`）；
  - `qualified_name() -> (NameId, NameId)`；
  - `matches_id(addr, text, ascii_ci)`、`has_class(exact, lower, quirks)`、`has_attr(ns, local)`、`attr_matches(ns, local, op, val, val_addr, ascii_ci)`；
  - 跳過非元素節點的 light-tree 導覽：`parent_element`、`prev_sibling_element`、`next_sibling_element`、`first_element_child`、`is_root`、`is_empty`；
  - Shadow／Part：`parent_is_shadow_root`、`containing_shadow_host`、`is_slot`、`assigned_slot`、`matches_shadow_pseudo_id`；
  - 偽類：`matches_pseudo_class(SimplePseudoClass)`、`forced_pseudo_class(SimplePseudoClass)`（僅 `ctx.has_forced_pseudo_classes` 時呼叫）、`matches_lang(&[LangRange])`；
  - 可選加速：`sibling_element_index() -> Option<(i32, i32)>`（`FlatNode` O(1) 免 `NthIndexCache`）、`subtree_may_contain_has_bloom(u64)`。
- **`MatchSink<E>`**（`const NEEDS_FLAGS: bool`, `const NEEDS_STATE_DEPS: bool`）：
  - `NoopSink`（ZST，供 `SelectorQuery`、`explain`、`verify_only`，編譯期移除所有依賴記錄分支）；
  - `DomSink`（單執行緒 `Walk`，subject `state_bits` 累積於區域 `u16` 單次寫回）；
  - `FlatSink`（平行 `FlatNode`，先 `load(Relaxed)` 檢查未設位元再 `fetch_or(Relaxed)` 寫入 `FlatTree` 的 `AtomicU16`，零 GC 互動）。
- **關鍵語意對齊**：預編譯 `(exact, lower)` 雙 `NameId` 消滅 `_platform_memcmp`；預編譯 1-bit `ONLY_HOVER_OR_ACTIVE` 處理 quirks `:hover`/`:active`；`:nth-* of S` 依序先記 `apply_selector_flags` 再判定提前返回；`apply_selector_flags` 傳子元素本身以正確處理 `ShadowRoot` 父節點；tree bucket 編譯時省略已被 bucket key 擔保之 subject op。

## 第 4–5 段 `Sync` 阻礙、`sanity.py boundary` 與 `FlatTree` SoA 設計

### 1. 所有 `!Send`/`!Sync` 與 TLS 隱性阻礙及解法

| 項目 | 檔案位置 | 阻礙類型 | 純 Safe Rust 解法 |
| --- | --- | --- | --- |
| `dom::DomString` | `crates/dom/src/string.rs` | `Rc<str>`（`!Send + !Sync`），`VALUES` 為 TLS | `DomString::addr()` 為 `usize`（`Copy + Send + Sync`），主執行緒 pin 住不釋放即可跨執行緒比對位址 |
| `RuleIndex` | `crates/style/src/rule_index.rs`、`crates/style/src/lib.rs` | 含 `id_strings: Vec<DomString>` 且全處用 `Rc<RuleIndex>` | 拆為 `PinnedRuleIndex { index: Arc<RuleIndex>, _id_pins: Vec<DomString> }`；`RuleIndex` 內改 `Vec<(usize, Box<str>)>` |
| `ShadowScopes` | `crates/style/src/shadow_sheets.rs` | 持有 `Rc<RuleIndex>` | 改 `Arc<RuleIndex>` 後整體即 `Send + Sync` |
| `WholeElementPresentationCache` | `crates/style/src/hints.rs` | `WholeEntry::attrs` 存 `DomString`、`svg_table` 延遲呼叫 `names::intern`、API 收 `StrRef` 與 `&mut self` | 改存 `Box<str>`（2-sighting 過濾、上限 1,024 筆），主執行緒預建 `SvgHintTable`，新增唯讀 `get_readonly(&self)` |
| `MatchedPropertiesCache`、`PresentationAttributeCache` | `crates/style_resolver/src/cascade.rs`、`crates/style_resolver/src/hints.rs` | 型別本身已 `Send + Sync`，但前者包在 `RefCell` 且兩者查表時就地改 LRU | 移除 `RefCell` 改顯式借用，新增不改動 LRU 之唯讀 `find_readonly(&self)` |
| `dom::names::TABLE` TLS 與 `css::IdentAtom` | `crates/dom/src/names.rs`、`crates/css/src/selector.rs` | 隱性陷阱：worker 上呼叫 `lower_hash`/`get`/`QualifiedName::ids` 對動態名稱會 panic、`find` 靜默回 `None`；`--single-process` 下多 renderer 共享 `StyleRule` 可能覆寫單槽 `IdentAtom` | 建 `FlatTree` 時於主執行緒預先解包 `local`/`namespace`/`local_hash`；主執行緒維護隨動態名稱增長才更新的 `Arc<NameSnapshot>` 供 worker 查表，worker 零接觸 TLS |

已確認本身已是 `Send + Sync + 'static`：`ComputedStyle`、`CssPropertyValueSet`、`StyleRule`、`RuleSet`、`StyleSheetContents`。

### 2. `sanity.py`（`unsafe`、`deps`、`boundary`）合規設計
- `rayon = "1.12"` 已在 workspace `Cargo.toml` 中，`crates/style`／`crates/renderer` 引入符合 `sanity.py deps`。
- `scripts/sanity.py` 的 `boundary` 禁止在 `RENDERER_SIDE` 新增具內部可變性的 `static`（含 `OnceLock<ThreadPool>` 或新 `thread_local!`），亦不可使用全域 `rayon` pool（違反 `--single-process` 多 renderer 隔離與生命週期回收）。
- 設計仿照 `compositor::RasterPool`（`crates/compositor/src/layer_tree_host_impl.rs`）：定義實例擁有、惰性建立的 `StylePool { num_threads: usize, pool: OnceLock<Option<rayon::ThreadPool>> }`（8 MiB stack、`StyleWorker1..N`），掛在 `renderer` 每個 renderer 實例之 `ThreadState`／`ThreadShared`，以 `Arc<StylePool>` 交給各 `FrameView` 的 `StyleEngine`；`StyleEngine::new()` 預設 `None` 走單執行緒。

### 3. On-Demand `FlatTree`（SoA）記憶體估算與平行排程
- **每元素 SoA 佈局**（`nodes: Vec<NodeRef<'gc>>` 留於主執行緒區域變數，`FlatTree` 不含 `'gc` 並由 `StyleEngine::flat_arena` 跨次重用）：
  - 樹拓撲（DFS 前序：`parent`/`subtree_size`/`first_child`/`prev_sibling`/`next_sibling`）：20 B
  - 匹配鍵（`local`/`namespace`/`local_hash`/`id_idx`/`attr_bloom`）：24 B
  - Classes／Attrs 索引範圍：12 B（指向共用 `Vec<ClassName>`、`Vec<FlatAttr>` 與 `String` arena；無屬性規則且無 hints 時跳過複製屬性值）
  - 狀態與控制項（`flags`/`pseudo_states`/`control`）：12 B
  - 樣式句柄（`inline_style`/`old_style`/`pres_idx`）：20 B
  - 跨執行緒依賴（`selector_flags: AtomicU16`、`state_deps: AtomicU16`）：4 B
  - 輸出槽位 `StyleOutput`（`computed`/`pseudo`/`pres_out_idx`/`out_flags`）：~24 B
  - **合計**：核心 ~**116 B／元素**（10,000 元素約 1.4–1.8 MiB，穩態重用 arena 零重配置）。
- **DFS 前序 `split_at_mut`＋`WORK_UNIT` 兄弟分批**：`<html>` 先於主執行緒算定 `root_font_size`；子樹在 `outputs` 中為連續切片 `&mut outputs[i .. i + subtree_size[i]]`，可 100% 純 safe Rust 無鎖切割，並將連續小型兄弟子樹聚合成 `WORK_UNIT ≈ 32–64` 節點切片交由 `par_iter_mut`／`rayon::join` 派發（兼具寬扁 SVG 樹與深層樹平衡、無逐層 barrier、`same_inherited` 提早截斷子切片、維持確定 DFS 前序輸出）。
- **L1/L2 零爭用快取**：worker 查表順序 `L1 (thread-private) → L2 (&Cache read-only)`，miss／partial backfill 只寫入 L1；Phase 3 主執行緒依確定順序合併回 L2 並寫回 `Arc<ComputedStyle>`、`AtomicU16`、`content: attr()` 與 `background_image_urls`。

## 與四大瀏覽器的對照

| 項目 | Chrome / Blink | Firefox / Stylo | Safari / WebKit | Ladybird | RFC 0162 設計 |
| --- | --- | --- | --- | --- | --- |
| **單核走樹起點與快篩** | `StyleRecalcRoot`、`HasAnimations`、群組指標 transition 早退 | `ServoRestyleRoot`、葉節點免 bloom、struct 指標跳過 | 最小髒根、群組指標早退 | per-element flag、葉節點早退 | **第 1 段**：`HAS_ANIMATIONS`、`CHILD_HAS_EXPLICIT_INHERITANCE`、`transition` 相同 `Arc`/群組早退、葉節點跳過 bloom、`StyleRecalcRoot` |
| **Selector Matching 執行引擎** | 手寫 C++ `SelectorChecker`（跳過已命中 bucket key） | 泛型 `selectors::matching`（綁 Stylo `TElement`） | 編譯式 Selector JIT（直接生成機器碼） | 手寫 C++ matcher + 扁平化規則 | **第 2–3 段**：純 safe Rust 單態化 Bytecode Matcher（`MatchElement` + `MatchSink`），同時覆蓋 `StyleElement`、`SelectorQuery` 與 `FlatNode`，零 `_platform_memcmp`、省略 bucket key |
| **多核平行 Style** | 單執行緒（不平行） | `rayon` 工作竊取 DFS（借 DOM 含 `unsafe`）＋`StyleBloom` LCA 同步 | 單執行緒（不平行） | Eager SoA `Projection` ＋ `rayon` 平行 | **第 4–5 段**：100% 純 safe Rust 按需可重用 `FlatTreeArena`（SoA）＋實例擁有 `StylePool`＋Stylo 式 DFS 前序 `split_at_mut`／兄弟分批＋唯讀 L2／私有 L1 零爭用 MPC |
