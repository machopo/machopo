# RFC 0154：style 的效能（第二輪）

- 開始日期：2026-12-03
- 完成日期：2026-12-04
- 狀態：✅ 已完成：2026-12-04
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

承接 RFC 0059，針對 Speedometer 3.1 中 machopo 的 `style` 仍比 Chrome 慢約 2.7 倍的差距（2026-12-03 Apple M4 實測：`recalc_style` 85.1 ms 對 Chrome trace 32.2 ms，差 +53 ms），連同取樣歸在 `style` 類別的兩項獨立熱點（`SelectorQuery` 6.4 ms、Canvas 2D 顏色解析 4.3 ms），在**維持純 safe Rust、單執行緒與現有 crate 分層**的前提下，完成四段實作並實測評估撤回 Style Sharing Cache：

1. **消除高成本浪費與獨立熱點**：消除 `[Blocks; 5]` 4.5 KB 堆疊搬運與 `Recascade::cascade` 無動畫重拷、`StyleEngine` 跨次重用暫存與 O(1) noop 早退、新增編譯期＋動態 `dom::names::lower_hash` 穩定雜湊表以根治 `SelectorQuery` 子樹 bloom 漂移，以及新增 Canvas 2D／CSSOM 共用的零配置 `parse_simple_color` 快速路徑；
2. **`MatchedPropertiesCache` 修正與升級**：將父樣式核心繼承純量雜湊（`hash_inherited_summary`）與 `root_font_size` 納入快取鍵、升級為延遲配置的 `1024 × 4` 四路組相聯 LRU 與 1st-hit 直接入快取；
3. **Matching 快速路徑**：直接掃桶免 `candidates` 複製排序、改 `multi_selector` 命中後合併、新增 `RuleIndex` 的 `key_bits`／64-bit `subject_bloom`／整條 `covered` 短路，以及 `StyleBloom` 512-byte L1 bitset 鏡像；
4. **Style Sharing Cache 實測撤回**：完整實作兩輪 AC 實測後，在 4-way MPC 與快速 matching 之上淨收益不敵長期維護成本，依 Chrome / Blink 路線撤回；
5. **Blink 路線通用單執行緒最佳化**：以 32-byte `Declared` 位元圖直接套用 `cascade_as`（移除 4 KiB `winners` 陣列，搭配 `CssPropertyValueSet` 預計算旗標與惰性 `variables` 複製）、DOM 單調快速旗標（`HAS_ID`、`HAS_STYLE_ATTRIBUTE`、`DIRS_SEEN`、`EDITING_SEEN`）與 HTML／SVG hints 零配置單趟快路徑、16-byte 6 變體 `CachedBlock` 與走訪層級 `sync_environment`（查詢熱路徑零 `Environment` 比對），以及頂層屬性 `subject_bloom` 與平面 `EasySelector`（`EasyOp`）快路徑。

完整驗收項目、突變測試與實測數據見 `progress.md`；目前仍成立的限制記於 `docs/limitations.md`。架構代價高的規則級增量重比對（`Reasons`）、`ComputedStyle` 全分組、SoA DOM 投影與多執行緒平行化留在「之後的可能」。

## 動機

RFC 0059 在 2026-10-19 把 Speedometer 的 style 每個 iteration 從 151 ms 降到 92 ms 後告一段落，但之後歷經換 DOM、shadow DOM 與各類功能擴充，style 仍是除文字引擎外最大的單一效能差距。

**2026-12-03 實測起點**（Apple M4、macOS 26.7.3、AC 供電、`main` `f71fe7cc`、`perf` profile，Chrome for Testing 152.0.7977.82；完整拆解見 `details.md` 的「2026-12-03 實測拆解」）：

- 20 個 suite 的 Speedometer 合計：machopo 648.3 ms、Chrome 412.6 ms（幾何平均 1.505，總差 +235.7 ms）。
- 雙邊 `--trace` 的 `style` 合計：machopo 88.2 ms、Chrome 32.2 ms（**+56.0 ms、2.74 倍**）。差最多的是 NewsSite-Next（14.4 / 4.7）、NewsSite-Nuxt（13.8 / 4.2）、React-Stockcharts-SVG（10.0 / 3.3）、Charts-observable-plot（7.1 / 2.1）、Perf-Dashboard（4.9 / 1.1）、TodoMVC-Lit-Complex-DOM（5.1 / 1.6）、TodoMVC-WebComponents（4.3 / 1.4）。
- `samply` 取樣歸在 `categories.py` 的 `style` 合計 91.5 ms，按入口拆開包含三塊：
  1. **`StyleEngine::recalc_style`（含其呼叫的 DOM/GC，inclusive 85.1 ms）**：
     - Matching（`Walk::blocks` 21.0 ms + `selectors::matching` 15.2 ms）：**36.2 ms（42.5%）**
     - `cascade_as` / `apply` / `ComputedStyle` 建構：**12.4 ms（14.6%）**
     - `[Blocks; 5]` 堆疊搬運與 `Recascade::cascade` 重拷：**8.8 ms（10.3%）**（`Walk::cascade` 內 `_platform_memmove` 4.7 ms）
     - 走樹、`PartialEq` 與 `StyleBloom`：**10.0 ms（11.8%）**（`Walk::children` / `element` 7.6 ms + `StyleBloom` 2.4 ms）
     - `MatchedPropertiesCache`：**7.2 ms（8.5%）**（`CacheEntry::matches` 2.6 ms、`hash` 1.6 ms、`add` 1.0 ms）
     - Presentation / SVG hints：**4.3 ms（5.1%）**
     - Animate / transitions：**3.6 ms（4.3%）**
     - Invalidation（0.3 ms）與 sheet / `RuleIndex` 建置（0.6 ms）：**0.9 ms（1.1%）**
  2. **`SelectorQuery`（6.4 ms，`query_first` inclusive 8.4 ms）**：`crates/dom/src/bloom.rs` 的 `attribute_bloom` 直接對 `NameId` 編號乘常數，固定名稱表數量變動時動態屬性 `data-id` 的 bloom bit 漂移並碰撞常見屬性，拖慢 `TodoMVC-JavaScript-ES6-Webpack-Complex-DOM` 的 `query_first`（3.3 ms）。
  3. **Canvas 2D `parse_canvas_color`（4.3 ms）**：`crates/css/src/canvas.rs` 每次設定 `fillStyle` / `strokeStyle` 皆建立完整 `cssparser::Parser`，佔 `Charts-chartjs` 差距近四分之一。
- 雙邊 trace 的 `UpdateStyle` 呼叫分布顯示約 **68% 時間在數百到數千元素的大批次（≥ 0.5 ms）**，另約 **32% 在高頻小增量重算**（NewsSite-Next/Nuxt 各約 147 次 20–100 µs、Perf-Dashboard 約 130 次小呼叫加上 2,810 次空呼叫）。

**目標與範圍**：

- 在單執行緒、零 `unsafe`（維持 `crates/style`、`crates/style_resolver`、`crates/css`、`crates/dom` 全部純安全 Rust）與不引入循環依賴的前提下，大幅壓低 `recalc_style`、`SelectorQuery` 與 Canvas 2D 簡單顏色解析成本；所有快取與短路路徑皆配 debug build 全量交叉檢查，網頁行為與畫面不變。
- 不在範圍內：引入或 fork Ladybird 的 `libweb_rust` 或 Servo 的 `stylo`、文字引擎（`crates/text`）與行內排版、DOM 節點配置成本、box layout／paint／GC、以及高侵入性的 SoA 投影＋多執行緒、`Reasons` 規則級增量與 `ComputedStyle` 全分組。
- **對應 `docs/limitations.md` 的限制**：更新「Invalidation」中已過時的 style 匹配（屬性 `subject_bloom` 與 `NameId` 比對）、`MatchedPropertiesCache`（1st-hit 四路組相聯 LRU）與不採納 style sharing 的說明。

## 設計概要

對網頁作者與瀏覽器使用者而言，頁面行為、CSSOM 與渲染結果完全不變。對維護 `dom`、`css`、`style`、`style_resolver` 與 `renderer` 的開發者而言，建立以下核心不變式（同步記於 `docs/architecture.md` 的「快取和增量：加新東西時要跟著改的地方」）：

- **`dom::names` 預計算名稱雜湊**：`crates/dom/build.rs` 於編譯期產出與 `css::selector::name_hash` 逐 bit 一致的 `LOWER_HASHES`，動態名稱於 `names::intern` 寫入 `lower_hashes`；`dom::attribute_bloom` 與 `style::StyleBloom` 共用 `names::lower_hash`。
- **`StyleEngine` 跨次重用暫存與 noop 早退**：`initial: Arc<ComputedStyle>`、`StyleBloom` 與 `matched_multi` 跨 `recalc_style` 保留（走訪與 `explain` 結束時清空放回）；`recalc_style` 在無任何 dirty flag、環境變動與 constructed/adopted sheet 變動時 O(1) 早退（debug build 額外核對 `text_link_colors` 與已連線 shadow root）。
- **`RuleIndex` 快速過濾、`covered` 與 `EasySelector` 短路**：每個 40-byte `BucketEntry` 內嵌 64-bit `subject_bloom`（涵蓋 tag、class、id 與頂層 subject 屬性名）、單純主題短路 `Covered` 或平面右至左 `EasyOp` 指令區間（僅對本樹桶啟用；未列入白名單的新 `Component` 一律保守退回完整 `matches_selector`）；debug build 對每次 `covered` 命中、`EasySelector` 真假結果與 `subject_bloom` 拒絕皆以無副作用 `StyleElement::verify_only` 跑完整 `matches_selector` 交叉斷言，`RuleIndex` 的 `key_bits` 跳桶則斷言桶表確實無對應鍵。
- **DOM 單調快速旗標**：`Node::flags` 的 `HAS_ID`、`Node::more` 的 `HAS_STYLE_ATTRIBUTE` 以及 `FormState::seen` 的 `DIRS_SEEN`、`EDITING_SEEN` 供 `attribute_value_by_id(_, ID)`、`inline_style`、`content_editable`／`is_editable` 與 HTML hints O(1) 早退；`for_each_attribute_local` 不觸發延後寫回的 `style` 屬性序列化而在 `STYLE_ATTRIBUTE_DIRTY` 時補報 `names::local::STYLE`（debug build 逐項斷言不變式）。
- **`MatchedPropertiesCache`**：延遲配置的 `1024 × 4` 四路組相聯 LRU＋1st-hit 入快取，鍵值納入 `ComputedStyle::hash_inherited_summary` 與 `root_font_size`，每個區塊存成 16-byte 6 變體 `CachedBlock`，`Environment` 由 `StyleEngine::recalc_style` 開頭呼叫一次 `sync_environment` 檢查變更即清空（查詢熱路徑零環境比對、`cascade_blocks` 以 debug 斷言守衛）；debug build 每次命中重跑完整 cascade＋adjust 比對。
- **`CssPropertyValueSet` 預計算旗標與直接套用 `cascade_as`**：每個宣告區塊維持 `has_important`、`has_custom`、`has_font_size` 旗標於所有修改入口同步更新；`cascade_as` 仰賴 `properties::apply`／`finish` 不讀 `style.variables` 且除 `FontSize` 與 flow-relative `direction` 外無同元素相依。
- **簡單顏色快速路徑**：`css::values::parse_simple_color` 由 `css::canvas::parse_canvas_color` 與 `CssPropertyValueSet::set_property_resolved`（11 個純顏色 longhand）共用，複雜或非法語法一律回 `None` 退回 `cssparser`，debug build 雙入口交叉核對。

## 詳細設計

### A. 消除自家浪費與跨次重用暫存

改動模組：`crates/style/src/lib.rs`、`crates/style/src/bloom.rs`、`crates/style_resolver/src/cascade.rs`、`crates/style_resolver/src/animation_style.rs`、`crates/renderer/src/frame_view.rs`、`crates/dom/build.rs`、`crates/dom/src/names.rs`、`crates/dom/src/slot.rs`、`crates/dom/src/style_sheet.rs`、`crates/dom/src/ua_shadow.rs`。

- **A1a（消除 `[Blocks; 5]` 4.5 KB 搬運與 `Recascade` 無動畫重拷）**：`Walk<'s>` 持有跨元素重用的 `matched_rules: [Vec<Block<'s>>; 5]`，`collect_rule_blocks` 就地填入並排序；無 `inline`/`presentation` 時 `Walk::cascade` 零拷貝直接借用 `&matched[0]`，有才於單一 `SmallVec` 合併；`cascade_blocks` 與 `cascade_highlight` 改收已排序 `&[Block]`，`Recascade::cascade` 無 keyframe 時直接重用原切片、有 keyframe 時以 `partition_point` 有序插入。
- **A2（`StyleEngine` 跨次重用暫存與 noop 早退）**：`StyleEngine` 跨次保留 `initial: Arc<ComputedStyle>`、`bloom: Option<StyleBloom>`（走訪結束驗空並限容、`explain` 結束清零放回）與 `matched_multi` 緩衝；`recalc_style` 在文件與環境無變更且無 constructed/adopted sheet 變動時 O(1) 早退（由 `dom` 提供 `create_scheduled_shadow_trees`、`recalc_slot_assignments`、`take_changed_style_sheets`、`listed_sheet_changed_roots` 的零配置早退）；`FrameView::update_style` 無背景圖 URL 時跳過 `node_id` 查詢。
- **A3a（`NameId` 穩定小寫雜湊表）**：`crates/dom/build.rs` 於編譯期產出 `LOWER_HASHES: [u32; FIXED_COUNT]`（與 `css::selector::name_hash` 逐 bit 一致），`names::Table` 對動態名稱於 `intern` 時同步計算寫入 `lower_hashes`，提供 `dom::names::lower_hash(NameId) -> u32`；`dom::style::ClassName`、`dom::attribute_bloom` 與 `style::bloom::each_hash` 共用。

### B. `MatchedPropertiesCache` 修正與升級

改動模組：`crates/computed_style/src/lib.rs`、`crates/style_resolver/src/cascade.rs`、`crates/style/src/lib.rs`。

- **B1a（父繼承核心純量雜湊）**：在 `ComputedStyle` 新增 `hash_inherited_summary`（將 `color`、`font.size`/`weight`/`style`、`line_height` 與核心繼承枚舉／旗標壓進 3 個 `u64`，正規化 `-0.0`），併入 `MatchedPropertiesCache::hash` 與 `root_font_size`（保留 `0` 作空槽標記），`cascade_blocks` 單次計算雜湊共用於 `find_hashed` 與 `add_hashed`；同步在 `ComputedStyle::same_inherited` 補上 `Arc::ptr_eq(&self.svg, &other.svg)`。
- **B2b（1024 × 4 四路組相聯 LRU）**：首次寫入才配置 `1024` 個 `CacheBucket`，每組將 `hashes: [u64; 4]` 集中置於單條 cache line（未命中不碰 `Box<CacheEntry>`），命中提升至 MRU、滿槽逐出 LRU，`clear()` 就地清槽不釋放外層陣列；`CacheEntry::blocks` 改用 `SmallVec<[CachedBlock; 4]>`，`BlockSource::Hints` 改持 `Arc<CssPropertyValueSet>` 消除深拷貝。
- **B3a（1st-hit 直接入快取）**：移除 `missed: FxHashSet<u64>` 與滿 4,096 筆斷崖清表，首次未命中即寫入 MRU 槽位（對齊 Blink 與 Ladybird）。

### C. Matching 快速路徑

改動模組：`crates/style/src/rule_index.rs`、`crates/style/src/lib.rs`、`crates/style/src/bloom.rs`。

- **C1a（直接掃桶 + class `lower` 跳重 + `multi_selector` 命中後合併）**：徹底移除 `candidates` 複製與排序（`linear_matching` 測試模式改直接遍歷 `index.set.rules()`）；`Walk::matching` 透過 `RuleIndex::for_each_tree_bucket` 原地掃桶並跳過重複 `class.lower`，單 selector 規則命中即直出，僅命中的 `multi_selector` 規則進重用的 `matched_multi` 合併最大 `specificity`（≤ 16 筆線性合併、超過退回 sort+dedup）。
- **C2a（元素鍵單次抽取 + `key_bits` + 64-bit `subject_bloom` + 整條 `covered` 短路）**：每元素在 `collect_rule_blocks` 單次建立 `ElementKeys`（`local`、`id_addr`/`id_bit`、`classes`、`classes_bits` 與 64-bit `element_bloom`）；`RuleIndex` 維護 `id_bits`、`class_bits`、`tag_bits: u64` 跳過不可能命中的桶；40-byte `BucketEntry` 內嵌 64-bit `subject_bloom` 與單一進桶條件短路 `Covered`（單 `#id`/`.class`/`tag`/`*` 含單純 `::before`/`::after`/`::marker`，搭配精確大小寫與 `DefaultNamespace(HTML)`，非本樹桶 `:host`/`::slotted()`/UA shadow part 一律停用）。實測確認 `has_local_name` 為 `0.00 ms`、`has_class` 為 `0.46 ms`，不為 `subject_covered` fork `selectors`。
- **C3a（`StyleBloom` 512-byte L1 bitset 鏡像）**：移除 `Box<selectors::bloom::BloomFilter>`，改以 512-byte `bits: [u64; 64]` L1 bitset 鏡像搭配 `counters: Box<[u8; 4096]>` 與飽和歸空重置（相容 `AncestorHashes::packed_hashes` 24-bit 槽位）。實測 `prev_sibling_element` 為 `0.00 ms`，確認不做 `SiblingFilter`。

### D. `Walk` 內的 Style Sharing Cache（2026-12-04 實測後撤回）

原規劃實作按深度分層的 8 筆 LRU `SharingCache`（含歸納式 `parent_identity`、`RevalidationBuckets` + 32-bit `required_attr_bloom`、`tested_id_bloom`、`presentation_digest`、`assigned_slot`／`::slotted()` 與 `state_dependencies` 傳遞）。完成實作並經兩輪 AC 實測（修復 `DepthLru` 1.4 KiB `memmove` 與 `may_animate`/`may_transition` 阻擋新建元素後），在 4-way MPC 與第 3 段快速 matching 之上，`recalc_style` 僅淨省 3.30 ms/iter（61.05 → 57.75 ms，Speedometer 總時間仍落入雜訊內），且對佔 `recalc_style` 27% 的 SVG 圖表零收益（詳見 `progress.md`）。依 Chrome / Blink 2017 年移除 Style Sharing Cache 的相同結論，撤回本段以免長期背負 ~650 行跨模組共享與 revalidation 維護稅，將第 5 段聚焦於全元素受益的通用單執行緒最佳化。

### E. Blink 路線通用單執行緒最佳化

改動模組：`crates/css/src/property_set.rs`、`crates/style_resolver/src/cascade.rs`、`crates/style_resolver/src/hints.rs`、`crates/dom/src/{lib,style,form,directionality,editing}.rs`、`crates/style/src/{hints,rule_index,lib}.rs`。

- **E1d（無 `winners` 陣列直接套用 cascade，Stylo / Ladybird 路線）**：
  - `CssPropertyValueSet` 新增 1-byte `flags`（`has_important`、`has_custom`、`has_font_size`，於 `from_values`／`set`／`remove_property` 同步維護，debug build 逐項斷言不變式）。
  - 移除 `cascade_as` 的 4 KiB 堆疊 `winners` 陣列：Pass 1 倒序掃 `blocks`，藉旗標 O(1) 跳過無 custom property 且無 `FontSize` 的區塊（≤ 8 筆線性去重、> 8 筆惰性 `FxHashSet`），無 custom property 時直接借用 `&parent.variables` 零複製；套用動畫或勝出 `FontSize` 後標記於 32-byte `seen: Declared`（同時守住無效 `var()` 不掉回低優先級，以及防止 `font-size: calc(2em + 0px)` 在 Pass 2 重算加倍）；Pass 2 倒序掃 `blocks` 與宣告，映射 `physical_for`、追蹤 `flow_relative`、以 `seen` 守衛直接就地套用並內聯累積 `AuthorStyled`；`cascade_highlight` 亦改用 `has_custom`。
- **E2a（DOM 快速旗標 + HTML hints 早退 + SVG 零配置單趟 hints）**：
  - **DOM**：`Node::more` padding byte 新增 `HAS_STYLE_ATTRIBUTE`（節點維持 56B / 64B slot），`FormState::seen` 新增 `EDITING_SEEN` 並公開 `has_seen_dir`／`has_seen_content_editable`；`attribute_value_by_id(_, ID)` 查 `HAS_ID`、`inline_style` 先查 `HAS_INLINE_STYLE` 並在 `HAS_STYLE_ATTRIBUTE == 0` 時跳過 `ElementData` 與屬性掃描、`content_editable`／`is_editable` 查 `EDITING_SEEN` 早退；新增不觸發 `style` 同步序列化的 `for_each_attribute_local`（`STYLE_ATTRIBUTE_DIRTY` 時補報 `names::local::STYLE`）。
  - **HTML hints**：`crates/style/src/hints.rs` 單次取 `qualified_name`，無 hint 標籤且文件未見 `dir`/`contenteditable` 時在 `attribute_count` 前早退（避開 CSSOM `style` 延後序列化）；0 屬性元素（`<td>`/`<th>`/`<bdi>` 除外）直接早退；`dir_declarations` 改借用屬性字串並傳入 `local` 消除字串配置與重複查表。
  - **SVG hints**：`style_resolver::svg_hint` 由 61 項線性掃描改為 O(1) `match`；`PresentationAttributeCache` 改存 `Box<[Declaration]>` 並提供單次查表 `extend_declarations` 消除 `Arc` 原子計數；`svg_declarations` 以 `names::fixed_text`、非 hint 過濾與借用 `&str` 單趟零配置走訪並同步計算 `digest`。
- **E3a（16-byte `CachedBlock` 與走訪層級 `sync_environment`）**：
  - 將 40–48 byte `CachedBlock` + `CachedSource` 壓縮為 **16-byte** 6 變體列舉（`RuleUaNormal`／`RuleUaImportant`／`RuleAuthorNormal`／`RuleAuthorImportant`／`HintsNormal`／`HintsImportant`），簡化雜湊與比對。
  - 將 `env: Option<Environment>` 上移至 `MatchedPropertiesCache` 並自 `CacheKey` 移除，由 `StyleEngine::recalc_style`（與 `explain`）於走訪前呼叫一次 `sync_environment` 檢查變更即整表清空、`cascade_blocks` 以 debug 斷言守衛，消除每元素 84B 複製與 `Environment::eq` 開銷，`CacheEntry` 自 ~280B 縮至 ~112B。
- **E4a（屬性 `subject_bloom` 與平面 `EasySelector`）**：
  - 在既有 64-bit `subject_bloom`／`element_bloom` 混入 `ATTR_BLOOM_SALT` 涵蓋右側頂層 `AttributeInNoNamespaceExists`、`AttributeInNoNamespace`、`AttributeOther`（元素端由 `for_each_attribute_local` 填充）。
  - 在 `RuleIndex` 新增 12-byte 平面指令 `EasyOp` 與 `easy_ops: Vec<EasyOp>`，透過共用 `covered_or_easy: u32` 與尾端 padding `easy_len: u8` 維持 `BucketEntry` 精確 **40 bytes**；為非 `covered` 的無副作用本樹選擇器編譯右至左指令，於 `Walk::matching` 執行 `match_easy_selector`（純 `Descendant` 鏈貪婪零回溯、僅 `Child` 在 `Descendant` 左側時遞迴回溯，守住 shadow root／document root 邊界），debug build 對真假結果全量與 `matches_selector` 交叉斷言。

### F. 兩項獨立高回報小項（`SelectorQuery` 與簡單顏色快速解析）

改動模組：`crates/dom/src/bloom.rs`、`crates/style/src/query.rs`、`crates/css/src/values.rs`、`crates/css/src/canvas.rs`、`crates/css/src/properties.rs`、`crates/css/src/property_set.rs`。

- **F1a（`SelectorQuery` 子樹 bloom 穩定化）**：`Node.bloom` 維持 `Cell<u32>`（不撐大 56-byte `Node`），`dom::attribute_bloom` 改以 `names::lower_hash(local)` 加 Fibonacci 混合計算，徹底脫離 `NameId` 編號漂移。
- **F2b（零配置簡單顏色快速解析）**：`crates/css/src/values.rs` 新增 `Copy` 的 `SimpleColor` 與純 ASCII `parse_simple_color`（涵蓋 hex、`rgb`/`rgba` 逗號語法、`currentcolor`、`transparent`、`SystemColor` 與具名色，複雜或非法語法一律回 `None` 退回 `cssparser`），由 `parse_canvas_color` 與 `CssPropertyValueSet::set_property_resolved`（`LonghandId::is_simple_color` 11 個純顏色 longhand）共用，debug build 雙入口與 `cssparser` 交叉核對。

### 測試與驗收

完整測試項目、突變測試（4 份 spec 全部抓到）、WPT、reftest、`blink-perf` 與 AC 供電 Speedometer 3.1／`--sample` 驗證結果見 `progress.md`。

## 缺點

- **快取與短路條件增加維護成本**：`covered`／`EasySelector` 白名單、`subject_bloom`、DOM 單調快速旗標、`CssPropertyValueSet` 旗標與 `MatchedPropertiesCache::sync_environment` 均要求未來新增 selector、屬性或直接寫入路徑時同步維護；現由 debug build 全量交叉斷言與 `docs/architecture.md` 檢查清單守住。
- **`RuleIndex` 記憶體微幅增加**：40-byte `BucketEntry` 與 `easy_ops` 向量對典型數千條規則的樣式表多佔數十 KB，可接受。
- **`StyleEngine` 常駐暫存增加**：每份文件保留 `StyleBloom`（~4.5 KB）、`matched_multi`（限容）與延遲配置的 `MatchedPropertiesCache`（僅非空時配置）。
- **單執行緒天花板**：本份不做多執行緒平行化，在純測超大 DOM 樹多核吞吐量的場景不會拿到核數加速（但在 Speedometer 與一般網頁已大幅逼近單執行緒的 Chrome）。

## 理由和其他做法

- **為什麼不直接採用或 fork Ladybird 的 `libweb_rust` 或 Servo 的 `stylo`**：詳見 `details.md` 的「為什麼不直接採用或 fork Ladybird 或 Stylo」——兩者皆深度耦合自有 DOM／GC／CSSOM 並含大量 `unsafe`，會破壞 machopo 照 Chromium 切分的無 `unsafe` crate 分層。
- **為什麼先做單執行緒而非 SoA 投影＋`rayon` 多執行緒**：單執行緒光靠本份落地項目已把 `recalc_style` 壓低 ~35%，且無須為 `elise` GC DOM 額外維護雙向 CoW SoA 投影與 DOM mutation 成本。
- **為什麼不納入 `Reasons` 規則級增量重比對**：invalidation 在 Speedometer 僅佔 ~0.3–1.0 ms 且 68% style 時間在新建或換頁大批次，保留至「之後的可能」視後續量測決定。

## 先例

詳細逐項程式碼對照見 `details.md` 的「與 Ladybird、Chromium、Stylo 的對照」：

- **Ladybird**（`Libraries/LibWeb/Rust/src/css/style/`）：借鏡 `key_bits`、`subject_bloom`、`covered` 短路、512-byte L1 bitset 祖先過濾、多路 `MatchedDeclarationsCache`、反向直接套用 cascade 與 ASCII 簡單顏色快速路徑；不採納其 SoA `Projection`、`rayon` 平行化、Style Sharing Cache 與 `Reasons`。
- **Chromium / Blink**：沿用 `RuleSet`、`SelectorFilter`、`MatchedPropertiesCache`（4 路 LRU＋1st-hit＋精簡鍵＋環境變更清空）、`EasySelectorChecker` 平面快路徑、元素快速旗標、`CSSParserFastPaths::ParseColor` 與不採納 Style Sharing Cache 的路線。
- **Firefox / Stylo**：沿用跨走訪重用 `StyleBloom` 與反向遍歷＋`Declared` 位元圖直接套用的 cascade 策略。
- **Safari / WebKit**：對照其 `PropertyCascade` 與單趟 presentation attribute 查表快取，改採零 `Arc` 借用快取並省略 Style Sharing Cache。

## 已決定的事項

1. **2026-12-03（A1 選 A1a）**：消除 `[Blocks; 5]` 4.5 KB 堆疊搬運與 `Recascade::cascade` 重拷採 **A1a**（`Walk<'s>` 持有可重用 `matched_rules: [Vec<Block<'s>>; 5]`、`inline`/`presentation` 僅在存在時於單一 `SmallVec` 合併，`cascade_blocks` 與 `cascade_highlight` 改收已排序 `&[Block]`，`Recascade::cascade` 無 keyframe 時零重拷），不選只縮小 `SmallVec` 容量的 A1b。
2. **2026-12-03（A3 選 A3a）**：`NameId` 穩定小寫字串雜湊表採 **A3a**（在 `crates/dom/build.rs` 產出編譯期 `LOWER_HASHES`、動態名稱在 `Table::add` 同步寫入 `Vec<u32>`，提供 `dom::names::lower_hash`，與 `css::selector::name_hash` 逐 bit 一致），不選在 `style` 另建懶快取的 A3b。
3. **2026-12-03（F1 選 F1a）**：`SelectorQuery` 子樹 bloom 修正採 **F1a**（`Node.bloom` 維持 `Cell<u32>`，僅將 `attribute_bloom` 改用 `names::lower_hash`），不選擴成 64-bit 的 F1b（避免撐大 56-byte `dom::Node`）。
4. **2026-12-03（F2 選 F2b）**：簡單顏色快速解析採 **F2b**（在 `crates/css/src/values.rs` 實作零 heap 分配 `Copy` 的 `SimpleColor` 與純 ASCII `parse_simple_color`，由 `css::canvas::parse_canvas_color` 與 `CssPropertyValueSet::set_property_resolved` 的 11 個純顏色 longhand 共用，並於 debug build 雙入口交叉驗證），不選只寫在 Canvas 2D 的 F2a。
5. **2026-12-03（第 2 段 決定 1 選 B1a）**：`MatchedPropertiesCache::hash` 採 **B1a**（納入 `parent.hash_inherited_summary` 核心繼承純量值與 `root_font_size`，同時修補 `ComputedStyle::same_inherited` 的 `Arc::ptr_eq(&self.svg, ...)` 與消除 `find`/`add` 重複算 hash），不選雜湊群組指標的 B1b 或不含 parent 的 B1c。
6. **2026-12-03（第 2 段 決定 2 選 B2b）**：`MatchedPropertiesCache` 資料結構採 **B2b**（懶配置 `1024` 組 × `4` 路固定組相聯快取，每組集中存放 `hashes: [u64; 4]` 供單 cache line 掃描，採 MRU／LRU 旋轉淘汰），不選 `FxHashMap<u64, SmallVec>` 的 B2a。
7. **2026-12-03（第 2 段 決定 3 選 B3a）**：快取寫入時機採 **B3a**（1st-hit 直接寫入並移除 `missed: FxHashSet<u64>`，同時將 `CacheEntry::blocks` 改為 `SmallVec<[CachedBlock; 4]>`、`BlockSource::Hints` 改持 `Arc<CssPropertyValueSet>`），不選維持 2nd-hit 門檻的 B3b。
8. **2026-12-03（第 3 段 決定 1 選 C1a）**：拿掉 `candidates` 複製排序後的去重與同規則合併採 **C1a**（直接掃桶、掃 class 前跳過重複 `class.lower`、建索引時標記 `multi_selector`，單 selector 規則命中即直出，僅命中的 `multi_selector` 規則進小型暫存合併最大 `specificity`），不選大陣列 stamp 的 C1b。
9. **2026-12-03（第 3 段 決定 2 選 C2a）**：Bucket 快速拒絕與短路採 **C2a**（每元素單次預計算 key 與 64-bit `element_bloom`、`RuleIndex` 64-bit `key_bits`、每筆 `BucketEntry` 64-bit `subject_bloom` 與整條 `covered` 短路，並於 debug build 交叉斷言），不選為 `subject_covered` fork `selectors` 的 C2b。
10. **2026-12-03（第 3 段 決定 3 選 C3a）**：`StyleBloom` 與 `SiblingFilter` 採 **C3a**（將 `StyleBloom` 改為 512-byte `bits: [u64; 64]` L1 bitset 鏡像搭配 4 KiB `counters`；第 3 段後 AC `--sample` 確認 `prev_sibling_element` 為 `0.00 ms`、`has_local_name` 為 `0.00 ms`、`has_class` 為 `0.46 ms`，正式確認不做 `SiblingFilter` 與 `subject_covered`）。
11. **2026-12-04（第 4 段 實測後撤回 Style Sharing Cache）**：完成實作與兩輪 AC 驗收後，淨收益（−3.30 ms/iter，對佔 27% 的 SVG 圖表零收益）不敵 ~650 行跨模組共享與 revalidation 維護成本，依 Chrome / Blink 路線撤回並將第 5 段聚焦於全元素受益的通用單執行緒最佳化。
12. **2026-12-04（第 5 段 決定 1 選 E1d）**：`cascade_as` 重寫採 **E1d**（反向遍歷＋32-byte `Declared` 位元圖直接套用，完全移除 4 KiB 堆疊 `winners` 陣列，在 `CssPropertyValueSet` 加入 `has_important`/`has_custom`/`has_font_size` 旗標、惰性借用 `parent.variables` 並內聯累積 `AuthorStyled`），不選 `CascadeScratch` 的 E1a/E1b。
13. **2026-12-04（第 5 段 決定 2 選 E2a）**：DOM 快速旗標與 HTML/SVG presentation hints 採 **E2a**（`HAS_ID`、`HAS_STYLE_ATTRIBUTE`、`DIRS_SEEN`、`EDITING_SEEN` 早退與 `for_each_attribute_local`，SVG `svg_hint` 改 O(1) `match`、`Box<[Declaration]>` 快取與單趟零配置同步算 `digest`）。
14. **2026-12-04（第 5 段 決定 3 選 E3a）**：`MatchedPropertiesCache` 壓縮採 **E3a**（16-byte 6 變體 `CachedBlock` 列舉，並將 `env: Option<Environment>` 移至 `MatchedPropertiesCache` 本體於每次走訪前 `sync_environment` 一次檢查變更即整表清空，查詢熱路徑零環境比對，把 `CacheEntry` 縮至 ~112B）。
15. **2026-12-04（第 5 段 決定 4 選 E4a）**：Matching 剩餘熱點採 **E4a**（在既有 64-bit `subject_bloom`／`element_bloom` 併入右側頂層屬性選擇器雜湊位元，並對齊 Blink `EasySelectorChecker` 在 `RuleIndex` 新增平面 `EasyOp` 快路徑涵蓋無副作用本樹選擇器，維持 `BucketEntry` 40 bytes 並附 debug 全量交叉斷言）。

## 待決定

無；所有設計決定均已完成，後續高侵入性架構方向留於「之後的可能」。

## 之後的可能

- **規則級增量重比對（Ladybird 的 `Reasons` + `flipped_reasons_lose`）**：待後續量測高頻小重算中既有元素（`old.is_some()`）重算比例與翻盤率，若仍占顯著時間再開 RFC。
- **`ComputedStyle` 全部分組與 `GroupCache`（承接 RFC 0059 5c）**：當 `cascade_as` 與 `ComputedStyle` 複製重新成為 style 最大項時，將剩餘 ~67 個頂層欄位照 Blink `DataRef` 或 Stylo style struct 分組並跨元素共用群組。
- **SoA DOM 投影與 `rayon` 多執行緒平行 style**：若目標推進至超大 DOM 樹多核吞吐量（如 StyleBench），再評估在 `elise` GC DOM 旁維護 CoW SoA 投影與平行走訪／invalidation。
- **64-bit 子樹 Bloom summary 用於 style invalidation 剪枝**：當 `Node.bloom` 擴充為 64-bit 後，可進一步讓 `DescendantInvalidations` 下行時跳過缺特徵的子樹。
- **SVG `d` 屬性與 presentation attributes 的進一步快取**：進一步減少 SVG 圖表的 `path_data` 重複解析與 `CssPropertyValueSet` 配置。
- **高頻小 `UpdateStyle` 呼叫排查**：檢視 NewsSite-Next/Nuxt 與 Perf-Dashboard 裡 `scroll_element`／`getBoundingClientRect`／`clientWidth` 觸發高頻小重算的具體成因，確認是否有不必要的 dirty 標記。
