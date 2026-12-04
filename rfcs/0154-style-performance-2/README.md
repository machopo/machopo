# RFC 0154：style 的效能（第二輪）

- 開始日期：2026-12-03
- 狀態：🚧 已排程：2026-12-03
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

承接 RFC 0059，針對 Speedometer 3.1 中 machopo 的 `style` 仍比 Chrome 慢約 2.7 倍的差距（2026-12-03 Apple M4 實測：`recalc_style` 85.1 ms 對 Chrome trace 32.2 ms，差 +53 ms），連同取樣歸在 `style` 類別的兩項獨立熱點（`SelectorQuery` 6.4 ms、Canvas 2D 顏色解析 4.3 ms），在**維持純 safe Rust、單執行緒與現有 crate 分層**的前提下，分階段整合：(1) 消除 machopo 現有的高成本浪費（`[Blocks; 5]` 4.5 KB 堆疊搬運、`StyleEngine` 重用暫存、noop 早退與 `NameId` 雜湊表）、(2) 修正並升級 `MatchedPropertiesCache`、(3) 借鏡 Ladybird Rust style 引擎的 Matching 快速路徑（免 `candidates` 複製排序、改 `multi_selector` 命中後合併、`key_bits` / `subject_bloom` / `covered` 短路與 L1 bitset 祖先過濾）、(4) 評估並實測 `Walk` 內 Style Sharing Cache（實測淨益不敵維護成本，依 Blink 路線撤回）、(5) Blink 路線通用單執行緒最佳化（無 `winners` 陣列的直接套用 cascade、DOM 快速旗標與 HTML/SVG hints 快路徑、壓縮 `MatchedPropertiesCache` 項目與外提環境檢查、屬性 `subject_bloom` 與 `EasySelector` 平面快路徑），以及 (6) `SelectorQuery` 子樹 bloom 雜湊修正與 Canvas 2D 簡單顏色快速解析。架構代價高的規則級增量重比對（`Reasons`）、`ComputedStyle` 全分組、SoA DOM 投影與多執行緒平行化先留在「之後的可能」。

## 動機

RFC 0059 在 2026-10-19 把 Speedometer 的 style 每個 iteration 從 151 ms 降到 92 ms 後告一段落，但之後歷經換 DOM、shadow DOM 與各類功能擴充，style 仍是除文字引擎外最大的單一效能差距。

**2026-12-03 實測現況**（Apple M4、macOS 26.7.3、AC 供電、`main` `f71fe7cc`、`perf` profile，Chrome for Testing 152.0.7977.82；完整表見 `details.md` 的「2026-12-03 實測拆解」）：

- 20 個 suite 的 Speedometer 合計：machopo 648.3 ms、Chrome 412.6 ms（幾何平均 1.506，總差 +235.7 ms）。
- 雙邊 `--trace` 的 `style` 合計：machopo 88.2 ms、Chrome 32.2 ms（**+56.0 ms、2.74 倍**）。差最多的是 NewsSite-Next（14.4 / 4.7）、NewsSite-Nuxt（13.8 / 4.2）、React-Stockcharts-SVG（10.0 / 3.3）、Charts-observable-plot（7.1 / 2.1）、Perf-Dashboard（4.9 / 1.1）、TodoMVC-Lit-Complex-DOM（5.1 / 1.6）、TodoMVC-WebComponents（4.3 / 1.4）。
- `samply` 取樣歸在 `categories.py` 的 `style` 合計 91.5 ms，按入口拆開包含三塊：
  1. **`StyleEngine::recalc_style`（含其呼叫的 DOM/GC，inclusive 85.1 ms）**：
     - Matching（`Walk::blocks` 21.0 ms + `selectors::matching` 15.2 ms）：**36.2 ms（42.5%）**
     - `cascade_as` / `apply` / `ComputedStyle` 建構：**12.4 ms（14.6%）**
     - `[Blocks; 5]` 堆疊搬運與 `Recascade::cascade` 重拷：**8.8 ms（10.3%）**（光是 `Walk::cascade` 內部的 `_platform_memmove` 就佔 4.7 ms）
     - 走樹、`PartialEq` 與 `StyleBloom`：**10.0 ms（11.8%）**（`Walk::children` / `element` 7.6 ms + `StyleBloom` 2.4 ms）
     - `MatchedPropertiesCache`：**7.2 ms（8.5%）**（`CacheEntry::matches` 2.6 ms、`hash` 1.6 ms、`add` 1.0 ms）
     - Presentation / SVG hints：**4.3 ms（5.1%）**
     - Animate / transitions：**3.6 ms（4.3%）**
     - Invalidation（0.3 ms）與 sheet / `RuleIndex` 建置（0.6 ms）：**0.9 ms（1.1%）**
  2. **`SelectorQuery`（6.4 ms，`query_first` inclusive 8.4 ms）**：`crates/dom/src/bloom.rs` 的 `attribute_bloom` 直接對 `NameId` 編號乘常數，只要固定名稱表數量變動，`data-id` 這類動態名稱的 bloom bit 就會換位並與常見屬性碰撞，導致 `TodoMVC-JavaScript-ES6-Webpack-Complex-DOM` 的 `query_first` 單獨吃掉 3.3 ms（先前在 RFC 0012 的 `progress.md` 已二分確認）。
  3. **Canvas 2D `parse_canvas_color`（4.3 ms）**：`crates/css/src/canvas.rs` 每次設定 `fillStyle` / `strokeStyle` 都走完整的 `cssparser`；在 macOS Metal GPU 環境下 `Charts-chartjs` 比值 1.71（+14.9 ms），這塊佔近四分之一差距。
- 雙邊 trace 的 `UpdateStyle` 呼叫分布顯示約 **68% 時間在數百到數千元素的大批次（≥ 0.5 ms）**，另約 **32% 在高頻小增量重算**（NewsSite-Next/Nuxt 各約 147 次 20–100 µs、Perf-Dashboard 約 130 次小呼叫加上 2,810 次空呼叫）。

**目標**：

- 把 `recalc_style` 的單執行緒成本壓低一半以上（目標在同環境從 ~85 ms 降至 ~38–48 ms，逼近 Chrome 的 ~32 ms）。
- 消除 `TodoMVC-JavaScript-ES6-Webpack-Complex-DOM` 的 `SelectorQuery` bloom 雜湊漂移與 `Charts-chartjs` 的 Canvas 2D 簡單顏色解析瓶頸（合計預期再省 6–7 ms）。
- 全程維持 `crates/style`、`crates/style_resolver`、`crates/css`、`crates/dom` **零 `unsafe`**，不引入跨 crate 循環依賴，所有快取與短路路徑皆配 debug build 交叉檢查。
- 網頁行為與畫面不變，既有 WPT、reftest、情境與單元測試全部通過。

**不在範圍內**：

- **直接引入或 fork Ladybird 的 `libweb_rust` 或 Servo 的 `stylo`**（見「理由和其他做法」與 `details.md`）。
- **文字引擎（`crates/text`）與行內排版（Editor-TipTap）**：屬獨立子系統，另案處理。
- **DOM 節點成本（jQuery）、box layout（taffy / SVG layout）、paint 與 GC**：不在本份範圍。
- **SoA DOM 投影與 `rayon` 多執行緒平行 style**、**規則級增量重比對（`Reasons`）**、**`ComputedStyle` 全分組（RFC 0059 5c）**：成本與侵入性高，待本份單執行緒項目落地重測後再決定，詳列於「之後的可能」。

**對應 `docs/limitations.md` 的限制**：

- 「Invalidation」一節中關於 style 的重算與快取（目前寫「沒有 style sharing」、「bloom filter … 不放屬性的名字」、「matched properties 的快取 … 沒有 partial hit」等）：本份完成匹配與快取升級後，同步更新該段描述，補上不採納 style sharing 的實測理由並移出已不再成立的部分。

## 設計概要

對網頁作者與瀏覽器使用者而言，頁面行為、CSSOM 與渲染結果完全不變，只有 style 重算、`querySelector` 與 Canvas 2D 設定顏色的速度變快。

對之後維護 `dom`、`css`、`style`、`style_resolver` 與 `renderer` 的開發者而言，有幾條新的不變式（完成對應階段時寫進 `docs/architecture.md` 的「快取和增量：加新東西時要跟著改的地方」）：

- **`dom::names` 的名稱雜湊表**：每個 `NameId` 對應穩定的 ASCII 小寫字串雜湊（編譯期對固定名稱產表、動態名稱在 `intern` 時計算一次）；`dom::attribute_bloom` 與 `style::bloom` 共用，不再因固定名稱編號平移而漂移。
- **`StyleEngine` 的可重用暫存與 scratch**：`StyleBloom`、`candidates`、`Blocks` scratch、`SelectorCaches` 與 `initial` 跨 `recalc_style` 保留；新增 walk 欄位時須確認每次 recalc 開始或結束時正確清狀態。
- **`RuleIndex` 的 bucket 快速過濾、`covered` 與 `EasySelector` 短路**：每個 bucket entry 攜帶 64-bit `subject_bloom`（含右側頂層 tag / class / id / attribute 的 ASCII 小寫雜湊位元）、`covered` 旗標與選用的平面 `EasyOp` 區間；新增 selector 種類或 pseudo-class 時，需確認 `covered` 與 `EasySelector` 判斷保守（不確定的維持退回完整 `selectors::matching`）。
- **DOM 快速旗標（`HAS_ID`、`HAS_INLINE_STYLE`、`DIRS_SEEN`、`EDITING_SEEN`）**：`attribute_value_by_id(_, ID)`、`inline_style()`、`content_editable()` 與 HTML `hints::declarations()` 依賴元素／文件級單調旗標早退；新增會寫入 `id`、`style`、`dir` 或 `contenteditable`（含 parser、CSSOM 與 clone）的路徑時必須同步設旗標。
- **`MatchedPropertiesCache`**：key 雜湊納入父樣式繼承識別並支援 4 路組相聯槽位，`CachedBlock` 僅保存 cascade 實際讀取的 `(is_author, important, Arc)`，`Environment` 置於整個快取上於環境變動時整表清空；調整輸入照舊維持在 `Position` 裡。
- **`CssPropertyValueSet` 快速掃描旗標**：每個宣告區塊維護 `has_custom` 與 `has_font_size` 旗標（依 normal / important 分別追蹤），任何修改 `values` 的入口（parse、`set`、`remove_property`、`from_declarations`）都須維持一致，供 `cascade_as` 第一趟 O(1) 跳過無關區塊。
- **簡單顏色快速路徑**：`css::values::parse_simple_color` 先嘗試無 `cssparser` 快速解析常見顏色語法，由 `css::canvas::parse_canvas_color` 與 `CssPropertyValueSet::set_property_resolved`（純顏色 longhand）共用；不確定或複雜語法一律退回既有 `cssparser` 路徑，確保相容性零退步。

## 詳細設計

### A. 消除自家浪費與跨次重用暫存

改動模組：`crates/style/src/lib.rs`、`crates/style/src/bloom.rs`、`crates/style_resolver/src/cascade.rs`、`crates/style_resolver/src/animation_style.rs`、`crates/renderer/src/frame_view.rs`、`crates/dom/src/names.rs`。

#### A1. 消除 `[Blocks; 5]` 4.5 KB 堆疊搬運與 `Recascade::cascade` 重拷

目前 `Blocks<'a> = SmallVec<[Block<'a>; 16]>`（單個約 912 bytes），`Walk::blocks` 按值回傳 `[Blocks<'b>; 5]`（約 4.5 KB），且 `Recascade::cascade` 在呼叫 `cascade_blocks` 前又把 `self.blocks` 複製進新的 `SmallVec`。實測光這條路徑佔 8.8 ms（`Walk::cascade` 內 `_platform_memmove` 4.7 ms）。

| 選項 | 做法 | 優缺點 | 2026-12-03 的看法 |
| --- | --- | --- | --- |
| **A1a** | **`Walk` 持有可重用 `MatchedBlocks`（主元素一個 `Vec<Block>`，四個 pseudo-element 共用一個小型 `Vec` 或按需分流）+ `cascade_blocks` 改收 `&mut [Block]`**；`Recascade::cascade` 只在真的有 `keyframe` 時才另組臨時 slice | 零 stack 大塊 memmove、無動畫時零複製；需把 `blocks` 生命週期理順（`explain` 另用自己的區域暫存） | **傾向 A1a**：改動局限在 `style` 與 `style_resolver`，直接拿掉 ~6–8 ms |
| **A1b** | 保留回傳值，只把 `Blocks` 的 `SmallVec` 容量從 16 降成 4，pseudo 用 `Option<Box<Blocks>>` | 改動最小，但仍有 `Recascade::cascade` 重拷與部分 stack 搬運 | 收益不如 A1a 徹底 |

#### A2. `StyleEngine` 跨次重用暫存與 noop 早退

目前每次進入 `recalc_style`（`crates/style/src/lib.rs`）都配置新的 `Arc::new(ComputedStyle::initial())`、`StyleBloom::new()`（8 KB 清零）、`Vec::new()` 與兩份 `SelectorCaches`；且 `crates/renderer/src/frame_view.rs` 的 `FrameView::update_style` 在文件完全無 dirty 時仍跑完 `create_scheduled_shadow_trees`、`update_use_trees`、`recalc_slot_assignments`、`collect_shadow_sheets`、`text_link_colors`、`page_focused` 才早退（Perf-Dashboard 每個 iteration 2,810 次空呼叫）。

- 將 `StyleBloom`、`candidates`、`initial`、`SelectorCaches` 與 `MatchedBlocks` 留在 `StyleEngine`（`recalc_style` 開始時 `std::mem::take` 進 `Walk`、結束放回，如現有的 `matched_properties` 與 `presentation_attributes`）。
- 在 `FrameView::update_style` / `StyleEngine::recalc_style` 最前面加快速無變更檢查：若文件與 shadow root 無待建樹、無 pending `<use>`、無待算 slot、無 sheet 變動、無 style flag 與環境變動，O(1) 直接返回。

#### A3. `NameId` 穩定字串雜湊表

目前 `crates/style/src/bloom.rs` 的 `each_hash` 每次推入祖先都呼叫 `names::get(local)` 與 `names::get(namespace)` 再對字串重算 `name_hash`；`crates/dom/src/bloom.rs` 的 `attribute_bloom` 則直接乘 `NameId` 造成碰撞漂移。

| 選項 | 做法 | 優缺點 | 2026-12-03 的看法 |
| --- | --- | --- | --- |
| **A3a** | 在 `crates/dom/build.rs` 為固定名稱產出編譯期 `LOWER_HASHES: [u32; FIXED_COUNT]`（ASCII 小寫的 FxHash），動態名稱在 `names::intern` 時同步寫入 thread-local `Vec<u32>`，提供 `names::lower_hash(NameId) -> u32` | 固定名稱一次常數陣列讀取不借表、動態名稱 O(1) 陣列索引；`StyleBloom` 與 `dom::attribute_bloom` 共用同一套穩定雜湊 | **傾向 A3a**：對齊 `HANDLER_ATTRIBUTES` / `FORM_KINDS` 既有做法 |
| **A3b** | 在 `crates/style` 自己維護 `Vec<u32>` 懶快取 | 不改 `dom`，但解決不了 `dom::attribute_bloom` 的漂移 | 無法一石二鳥 |

---

### B. `MatchedPropertiesCache` 修正與升級

改動模組：`crates/computed_style/src/lib.rs`、`crates/style_resolver/src/cascade.rs`、`crates/style/src/lib.rs`。

原 `MatchedPropertiesCache` 佔 7.2 ms：其 `hash()` 只雜湊 `blocks` 與 `position`、不含 `parent` 的繼承狀態，在單槽 `FxHashMap` 下不同父層配到同一組規則會互相覆蓋並一再落入 `same_inherited` 比對；此外 `find`／`add` 重複計算兩次 hash、`ComputedStyle::same_inherited` 對 `svg: Arc<SvgStyle>` 漏了 `Arc::ptr_eq`，且 `missed: FxHashSet<u64>` 的 2nd-hit 門檻導致重複 2 次的元素命中率為 0% 並於滿 4,096 筆時整表清空。

第 2 段採用以下設計（對應決定 5–7）：

- **B1a（父繼承核心純量雜湊）**：在 `ComputedStyle` 新增 `inherited_hash(&self) -> u64`（雜湊 `color`、`font.size`/`weight`/`style`、`line_height`、`text_align`、`white_space_collapse`、`text_wrap_mode`、`text_transform`、`visibility`、`pointer_events`、`inside_blocking_wheel_event_handler`、`rare_inherited.direction`，`-0.0` 正規化為 `0`），併入 `MatchedPropertiesCache::hash`（連同 `root_font_size`），並且每次 `cascade_blocks` 只算一次 hash 同時供 `find` 與 `add` 使用；同步在 `ComputedStyle::same_inherited` 補上 `Arc::ptr_eq(&self.svg, &other.svg)`。
- **B2b（1024 組 × 4 路懶配置組相聯快取）**：第一次寫入時配置 `1024` 個 `CacheBucket`，每組集中存放 `hashes: [u64; 4]`（單 cache line 掃描，未命中不碰 `Box<CacheEntry>`）與 `entries: [Option<Box<CacheEntry>>; 4]`，採 MRU／LRU 旋轉淘汰（無滿表斷崖清空）；`CacheEntry::blocks` 改 `SmallVec<[CachedBlock; 4]>`，`CachedSource::Hints` 改直接持有 `Arc<CssPropertyValueSet>` 避開深拷貝。
- **B3a（1st-hit 直接寫入）**：移除 `missed: FxHashSet<u64>`，第一次未命中即寫入該組 MRU 槽位（對齊 Blink 與 Ladybird），讓重複 2 次以上的元素從第 2 個起就命中。
- 兩階段查表（先查 matched rule IDs、未中再查 cascade winners）留待第 5 段依前四段實測決定。

---

### C. Matching 快速路徑（借鏡 Ladybird）

改動模組：`crates/style/src/rule_index.rs`、`crates/style/src/lib.rs`、`crates/style/src/bloom.rs`。

目前 Matching 是 `recalc_style` 最大單一開銷（**36.2 ms / 42.5%**）。

第 3 段採用以下設計（對應決定 8–10）：

- **C1a（直接掃桶 + class `lower` 跳重 + `multi_selector` 命中後合併）**：建 `RuleIndex` 時標記「同 rule、同 target 有 ≥ 2 條 selector」的項目為 `multi_selector`；`Walk::matching` 徹底移除 `candidates` 複製與排序（`linear_matching` 測試模式也直接遍歷 `index.set.rules()`），掃 class 桶前跳過重複的 `class.lower`，單 selector 規則命中直接呼叫 `found()`，僅真正命中的 `multi_selector` 規則才進重用的小型暫存合併最大 `specificity`。
- **C2a（元素 key 單次抽取 + `key_bits` + `subject_bloom` + 整條 `covered` 短路）**：
  - 每個元素在 `collect_rule_blocks` 開始只抽一次 `id`（無 `HAS_ID` 跳過）、`classes`、`local` 與 64-bit `element_bloom`（直接重用 `class.hash` 與 `names::lower_hash(local)`）；每個 `RuleIndex` 維護 `id_bits`、`class_bits`、`tag_bits: u64`，AND 為 0 直接跳過 hash lookup。
  - 每筆 `BucketEntry` 內嵌 64-bit `subject_bloom`（rightmost compound 所有 `tag`/`class`/`id` 的 ASCII 小寫雜湊位元，standards 與 quirks 雙模式皆成立），`(entry.subject_bloom & !element_bloom) != 0` 直接踢掉。
  - 建 `RuleIndex` 時對整條僅由單一進桶條件組成的 selector（單 `#id`、`.class`、`tag`、`*`，以及帶單純 `::before`/`::after`/`::marker` 者，搭配精確大小寫與 `DefaultNamespace(HTML)` 條件）標記 `covered`，命中桶且滿足條件直接判中、零次呼叫 `matches_selector`（不改動上游 `selectors` crate；debug build 每次 `covered` 命中與 `subject_bloom` 拒絕皆與 `matches_selector` 交叉斷言）。
  - `subject_covered`（C2b）留待本段後依 `--sample` 評估。
- **C3a（`StyleBloom` 512-byte L1 bitset 鏡像）**：將 `crates/style/src/bloom.rs` 由包裝 `Box<selectors::bloom::BloomFilter>`（4 KiB counting array）改為自建 512-byte `bits: [u64; 64]` L1 bitset 鏡像搭配 `counters: Box<[u8; 4096]>`（相容 `AncestorHashes::packed_hashes` 編排，探測工作集縮至 1/8）；`SiblingFilter` 留待本段後依 `--sample` 評估。

---

### D. `Walk` 內的 Style Sharing Cache（2026-12-04 實測後不採納，改走 Blink 通用路徑）

原規劃承接 RFC 0059「之後的可能」與 Ladybird `pipeline/sharing.rs`（原型為 Stylo / WebKit 的 Style Sharing Cache），在單趟 `Walk` 內以平樹深度分層的 8 筆 LRU 維護 `SharingCache`（含歸納式 `parent_identity`、`RuleIndex::revalidation` + 32-bit `required_attr_bloom`、`tested_id_bloom`、`presentation_digest`、`assigned_slot` / `::slotted()`、以及 `state_dependencies` 傳遞與祖先狀態選擇器重驗）。

**實作與兩輪 AC 實測結論（2026-12-04，Apple M4，詳見 `progress.md`）**：

- 初版通過 28/28 mutation test、WPT 3,072 項檢查與 reftest 168/168，在 `blink-perf` 的 `ExplicitInheritance.html` 降了 −54.5%（2.2 → 1.0 ms），但在 Speedometer 3.1 上 `recalc_style` 僅從 61.05 降至 60.22 ms/iter（−0.83 ms），總時間 612.2 → 615.5 ms。
- 診斷後確認三項瓶頸：(1) 每次 miss 對 ~200-byte `SharingCandidate` 做 1.4 KiB `memmove`，(2) `may_start` 連新建元素的 `transition` 也一併阻擋，(3) shadow host（Lit / WebComponents / `<input>`）全排除。修完不增加規則複雜度的前兩項（零 `memmove` 的 slot-indexed `DepthLru` + 區分 `may_animate` 與 `may_transition`）重測後，`recalc_style` 降至 **57.75 ms/iter（淨省 3.30 ms/iter）**、`NewsSite-Next`/`Nuxt` 各省 0.9 ms，但整體 Speedometer 總時間仍落在單次雜訊範圍內（618.3 ms），且對佔 `recalc_style` 27% 的 SVG 圖表（`React-Stockcharts-SVG` 9.30 ms + `Charts-observable-plot` 6.18 ms，幾乎 100% 獨立座標屬性）毫無幫助。
- **不採納理由（與 Chrome / Blink 2017 年移除 Style Sharing Cache 相同）**：在第 2 段 4-way `MatchedPropertiesCache` 與第 3 段快速 matching 之上，`SharingCache` 的邊際收益僅約 3.3 ms/iter，卻需長期維護 ~650 行跨 `rule_index`／`sharing`／`lib` 的共享鍵、嚴格白名單與 `state_dependencies` 不變式（未來新增 `@container`、`@scope`、`@starting-style`、`:visited` 或任何 `adjust` 輸入都須同步維護）。因此依數據撤回本段，把第 5 段火力集中在全元素受益、無共享邊界維護稅的 Blink 路線通用最佳化。

---

### E. Blink 路線通用單執行緒最佳化

改動模組：`crates/css/src/property_set.rs`、`crates/style_resolver/src/cascade.rs`、`crates/style_resolver/src/hints.rs`、`crates/dom/src/{lib,style,form,editing}.rs`、`crates/style/src/{hints,rule_index,lib}.rs`。

第 4 段撤回 Style Sharing Cache 後，依第 3 段 AC `--sample` 抓出 `recalc_style`（61.05 ms/iter）剩餘的四大通用熱點，定案以下四項全元素受益、零共享邊界維護稅的改進（對應決定 12–15）：

- **E1d（無 `winners` 陣列的直接套用 cascade，Stylo / Ladybird 路線）**：
  - 驗證 `crates/css/src/properties.rs` 的 `properties::apply` 除 `style.variables` 與 `style.font.size` 外無其他同元素屬性相依（跨屬性互動集中在 `properties::finish`）。
  - 在 `CssPropertyValueSet` 維護 O(1) 旗標（normal / important 各自是否有 custom property 或 `FontSize`），同步於所有建構與 CSSOM 修改路徑。
  - 徹底移除 `cascade_as` 的 4 KiB 堆疊 `winners: [Option<(&Declaration, bool)>; LonghandId::COUNT]` 陣列（不需 `CascadeScratch` 也不改動 `cascade_blocks` 簽名）：
    1. 第一趟反序掃 `blocks`：利用區塊旗標 O(1) 跳過無 custom property 且無 `FontSize` 的區塊，僅收集 custom property 並找出最高優先的 `FontSize`（≤ 8 筆 custom property 用線性去重，免 `FxHashSet` 配置）。
    2. 建出 `style = properties::cascade_start(parent)` 並計算 `style.variables`（不再無條件 `style.variables.clone()`，僅於真正遇到 `Value::Unparsed` 時惰性複製／借用）；套用勝出的 `FontSize`（或動畫字級）並在 32-byte 堆疊 `seen: Declared` 位元組標記 `FontSize`（包含 `var()` 計算期無效時仍佔位，維持不掉回低優先 `font-size` 的 CSS 語意）。
    3. 第二趟反序掃 `blocks` 與每塊 `declarations(*important).rev()`：映射 `physical_for(writing_direction)`、追蹤 `flow_relative`、以 `seen` 判斷首位勝出並直接就地 `apply(&mut style, id, declaration, &cx)`，同時於 `author == true` 時內聯累積 `AuthorStyled`（`background` / `border` / `border_radius`）。
- **E2a（DOM 快速旗標 + HTML hints 早退 + SVG 零配置單趟 hints）**：
  - **DOM**：`Cx::attribute_value_by_id` 對 `names::ID` 先查 `HAS_ID` 旗標直接早退（debug 驗證不變式）；`Cx::inline_style` 僅在 `HAS_INLINE_STYLE` 設起時才查 `existing_element_data` 避免觸碰 `node_rare`，旗標為 0 且無屬性時直接回 `None`；公開 `dom::form` 既有的 `DIRS_SEEN`（`Cx::has_seen_dir`）並新增 `EDITING_SEEN`（`Cx::has_seen_content_editable`，於 `contenteditable` 屬性寫入／解析／複製時設起，同步加速 `Cx::content_editable`）。
  - **HTML hints**：`crates/style/src/hints.rs` 的 `declarations` 單次取得 `qname` 與 `attr_count` 往下傳；非 hint 元素若文件未見過 `dir` 與 `contenteditable`（或無屬性且非 `<bdi>`）直接 O(1) 回 `None`；無屬性的非表格單元 hint 元素跳過屬性掃描；只在對應全文件旗標設起且有屬性時才查詢 `content_editable`／`dir_declarations`。
  - **SVG hints**：`PresentationAttributeCache::get` 改存 `Box<[Declaration]>` 並直接借出 `&[Declaration]`（消除每次查表 `Arc` 原子計數）；`svg_declarations` 無屬性立即早退、改借用 `&value.borrow().to_str()` 消除每個屬性的 `String` heap 配置、改以 `NameId` 快速分流跳過非 presentation 屬性（如 `id`/`class`/`style`），並於**同一趟屬性掃描**中同步計算 `digest` 避免二次掃描。
- **E3a（壓縮 `MatchedPropertiesCache` 項目與外提環境檢查）**：
  - 驗證 `cascade_declarations` 僅需每塊的 `(is_author, important, source)`、從不讀取 `CascadePriority` 的 `tree`/`specificity`/`order`/`style_attribute`。
  - 將 40–48 byte 的 `CachedBlock` 壓縮為 **16 byte** 的 6 變體列舉（`RuleUaNormal` / `RuleUaImportant` / `RuleAuthorNormal` / `RuleAuthorImportant` / `HintsNormal` / `HintsImportant`），同步精簡 `MatchedPropertiesCache::hash` 與 `CacheEntry::matches`。
  - 將 `env: Option<Environment>` 從每筆 `CacheEntry` 移到 `MatchedPropertiesCache` 本身並自 `CacheKey` 移除（改於每次 `StyleEngine::recalc_style` 開頭呼叫一次 `sync_environment` 偵測變更即整表清空、`cascade_blocks` 以 debug 斷言守衛，查詢熱路徑零 `Environment` 複製與比對），把 `CacheEntry` 由 ~280 B 縮至 ~112 B（< 2 cache lines）。
- **E4a（頂層屬性併入 64-bit `subject_bloom` + Blink `EasySelector` 平面快路徑）**：
  - **屬性 `subject_bloom`**：在既有 64-bit `subject_bloom`／`element_bloom` 中新增 `ATTR_BLOOM_SALT` 混入右側頂層屬性選擇器（`AttributeInNoNamespaceExists`、`AttributeInNoNamespace`、`AttributeOther` 的 ASCII 小寫名稱雜湊），並在 `ElementKeys::new` 掃元素屬性填入 `element_bloom`（`BucketEntry` 維持 40 byte 不膨脹），以 1 次位元 AND 擋掉 UA `html.css` `[hidden]`/`[dir=...]` 與一般 `[attr]` 規則的大批無效比對（沿用既有 debug 交叉斷言）。
  - **`EasySelector` 平面快路徑**：在 `RuleIndex` 新增連續指令陣列 `easy_ops: Vec<EasyOp>`，為尚未 `covered` 的樹桶單純選擇器（僅含 `LocalName`、`Class`、`ID`、`DefaultNamespace(HTML)`、`*`、單純 `::before`/`::after`/`::marker` 與 `Child`/`Descendant` 組合子，零 state 偽類、零兄弟／結構偽類、零屬性選擇器，因此無 `state_dependencies` 也無 `ElementSelectorFlags` 副作用）編譯平面指令，於 `Walk::matching` 就地迭代比對祖先（正確處理 `Descendant` 左側接 `Child` 的回溯與 shadow root 邊界，跳過 `selectors` crate 的遞迴與通用包裝），debug build 每次 `EasySelector` 結果（無論 `true` 或 `false`）皆與完整 `matches_selector` 交叉斷言。

---

### F. 兩項獨立高回報小項（`SelectorQuery` 與 Canvas 2D 顏色解析）

這兩項不在 `recalc_style` 裡，但都在本次取樣中歸為 `style` 類別且改動極小、回報明確（合計預期省 6–7 ms）：

#### F1. `SelectorQuery` 子樹 bloom 雜湊穩定化

改動模組：`crates/dom/src/bloom.rs`、`crates/dom/src/names.rs`、`crates/style/src/query.rs`。

- **問題**：`crates/dom/src/bloom.rs` 的 `attribute_bloom(local: NameId)` 直接對 `local` 編號做乘法雜湊，只要 `FIXED_COUNT` 改變，像 `data-id` 這類動態屬性的 bit 就會換位並和常見屬性碰撞，造成 `ES6-Webpack-Complex-DOM` 的 `SelectorQuery::query_first` 退步（+3.3 ms）。
- **做法**：改用 A3 的穩定名稱雜湊 `names::lower_hash(local)` 算 bloom bit，完全脫離 `NameId` 編號。

| 選項 | 做法 | 優缺點 | 2026-12-03 的看法 |
| --- | --- | --- | --- |
| **F1a** | 保持 `Node.bloom: Cell<u32>`（32-bit），只把 `attribute_bloom` 改用 `names::lower_hash` | 節點大小不變（0 bytes 增加），消除隨 commit 漂移的碰撞問題 | **傾向 F1a 先做**，並量 ES6-Webpack 的 `query_first` 跳過率 |
| **F1b** | 同時把 `Node.bloom` 擴成 `Cell<u64>`（64-bit，同 Ladybird 的 64-bit 子樹 Bloom summary） | 大子樹飽和率大幅下降，未來也能直接給 style invalidation 剪枝用；但需確認是否會撐大 `dom::Node` 尺寸 | 若 `dom::Node` 有現成 padding 可放則選 F1b，否則先 F1a |

#### F2. 簡單顏色快速解析（Canvas 2D 與 CSSOM 共用）

改動模組：`crates/css/src/values.rs`、`crates/css/src/canvas.rs`、`crates/css/src/properties.rs`、`crates/css/src/property_set.rs`。

- **問題**：`crates/css/src/canvas.rs` 的 `parse_canvas_color` 每次都建立 `cssparser::ParserInput` 與 `Parser`（4.3 ms，集中在 `Charts-chartjs`）；`CssPropertyValueSet::set_property_resolved` 在設定單一純顏色 longhand 時也有相同入口（對齊 Blink `CSSParserFastPaths::ParseColor`）。
- **做法**：在 `crates/css/src/values.rs` 實作零 heap 分配的 `Copy` 中介型別 `SimpleColor` 與純 ASCII 位元組快速路徑 `parse_simple_color(&str) -> Option<SimpleColor>`，由 Canvas 2D 與 CSSOM 共用：
  - 去頭尾 CSS ASCII whitespace（`0x09` / `0x0A` / `0x0C` / `0x0D` / `0x20`）；
  - 快速處理 `#rgb`、`#rgba`、`#rrggbb`、`#rrggbbaa`（直接呼叫 `cssparser::color::parse_hash_color`）；
  - 快速處理逗號分隔的 `rgb(r, g, b)`、`rgba(r, g, b, a)`（整數／簡單小數，無註解、無百分比、無科學記號、無空白分隔語法，共用 `values.rs` 的 `alpha()` 捨入）；
  - 快速處理純 ASCII 字母識別字（stack `[u8; 24]` 轉小寫，依序查 `currentcolor`、`transparent`、`SystemColor::from_name` 與 `cssparser::color::parse_named_color`）；
  - 任何不符合快速條件的字串（註解、空白分隔語法、百分比、CSS-wide keyword、`var()`、`-webkit-focus-ring-color` 或非法輸入）一律回 `None` 退回既有 `cssparser` 路徑；
  - `parse_canvas_color` 直接由 `SimpleColor` 轉 `CanvasColor`（零 heap 分配）；`set_property_resolved` 對 `LonghandId::is_simple_color()` 的 11 個純顏色 longhand 轉成 `SpecifiedColor` 直設 `Declaration`；
  - debug build 兩邊入口在快速路徑命中時皆照跑原 `cssparser` 路徑並 `assert_eq!` 交叉核對。

---

### 測試

- **單元測試與整合測試**：
  - `dom`：`names::lower_hash` 穩定性（增減固定名稱不影響字串雜湊結果）與 `attribute_bloom` 測試。
  - `css`：`parse_canvas_color` 快速路徑覆蓋所有格式、空白、大小寫、溢位／夾緊、小數 alpha 捨入、註解與非法語法 fallback。
  - `style` 與 `style_resolver`：
    - Matching 快速路徑（`covered`、`subject_bloom`、`key_bits`、多桶 stamp 去重、quirks mode 大小寫、shadow tree / `:host` / `::slotted` / UA parts）。
    - Style Sharing Cache（同父與跨同構父共享、revalidation 屬性／兄弟／`:nth-child` 差異、id 測試排除、inline style / presentation hint / shadow host / 動畫排除、pseudo-element 共用）。
    - `MatchedPropertiesCache`（同規則不同父繼承值不互相覆蓋、多路命中與清空）。
- **Debug build 交叉檢查**（零逃漏）：
  - `covered` 與 `subject_bloom` 短路／略過的候選在 debug build 仍用完整 `selectors::matching` 核對；
  - Style Sharing Cache 命中時在 debug build 重新完整 `restyle` 比對 `ComputedStyle` 與 `PseudoStyles`；
  - `parse_canvas_color` 快速路徑命中時在 debug build 與完整 `cssparser` 路徑比對。
- **既有回歸測試與 mutation test**：
  - 每段跑改到 crate 的 `cargo test` 與針對新邏輯的 **mutation test**；
  - 相關 WPT：`css/selectors/`、`css/css-cascade/`、`css/css-scoping/`、`html/canvas/element/fill-and-stroke-styles/` 與 reftest；
  - 效能驗證：開發過程用 `blink-perf css/` 觀察微基準趨勢，各段收尾時視使用者要求決定是否跑 Speedometer（遵循平常不例行跑 Speedometer 的約定）。

### 分階段

每段開始前只確認該段要決定的項目，完成並通過檢查後可獨立階段 merge：

1. **第 1 段 — 清理自家浪費與高回報小項（A1、A2、A3、F1、F2）**：消除 `[Blocks; 5]` 4.5 KB 搬運與 `Recascade` 重拷、跨次重用 `StyleBloom`/`initial`/`candidates` 與 noop 早退、加入 `NameId` 雜湊表，並一併完成 `SelectorQuery` bloom 修正與 Canvas 2D 簡單顏色快速解析。
2. **第 2 段 — `MatchedPropertiesCache` 修正（B1）**：將父樣式繼承識別納入雜湊並升級為多路快取，消除 thrashing。
3. **第 3 段 — Matching 快速路徑（C1、C2、C3）**：免 `candidates` 複製排序改 stamp 去重、加入 `key_bits` / `subject_bloom` / `covered` 短路，視實測補 L1 bitset 與 `SiblingFilter`。
4. **第 4 段 — Style Sharing Cache（已於 2026-12-04 實作實測後撤回）**：完整實作並兩輪 AC 實測，因淨收益（−3.3 ms/iter）不敵長期維護成本，依 Blink 路線撤回並留存數據於 `progress.md`。
5. **第 5 段 — Blink 路線通用單執行緒最佳化（E1d、E2a、E3a、E4a）**：依第 3 段與第 4 段 `--sample` 抓出的四大通用熱點，依序落地無 `winners` 陣列直接套用 cascade（E1d）、DOM 快速旗標與 HTML/SVG hints 零配置快路徑（E2a）、16-byte `CachedBlock` 與快取級 `Environment` 壓縮（E3a），以及頂層屬性 `subject_bloom` 與平面 `EasySelector` 快路徑（E4a）；其餘高侵入性架構改動留待「之後的可能」。

## 缺點

- **快取與短路條件增加維護成本**：`covered` 靜態分析、`SharingKey` 與 `revalidation` 標記只要少考慮一種新加入的 selector 或元素狀態，就會造成漏重算或錯共享。必須嚴格依賴 debug build 交叉檢查與 `docs/architecture.md` 的檢查清單守住。
- **`RuleIndex` 記憶體微幅增加**：每條 bucket entry 多存 64-bit `subject_bloom` 與旗標（約 +8–12 bytes / selector），對一般幾千條規則的頁面約數十 KB，可接受。
- **`StyleEngine` 常駐暫存增加**：保留 `StyleBloom`（~8 KB）與 scratch `Vec` 在每份文件的 `StyleEngine` 上，文件多時須設容量上限避免膨脹。
- **單執行緒天花板**：本份不做多執行緒平行化，在純測超大 DOM 樹 style 吞吐量的 StyleBench 上不會像多核引擎那樣拿到多倍核數加速（但在 Speedometer 與一般網頁上足以逼近單執行緒的 Chrome）。

## 理由和其他做法

- **為什麼不直接採用或 fork Ladybird 的 `Libraries/LibWeb/Rust/src/css/style/`**：
  1. 它不是獨立 crate，而是單體 `libweb_rust` 內的模組，直接耦合 `ak`、`libgc_api`、`libgfx_rust`、`libcompositing_rust` 與 Ladybird 自己的 `Properties.json` codegen；
  2. 它透過數百處 `extern "C"` 與 `unsafe` 綁定 C++ 端字型解析、allocator 與 `StyleGroups` 原始指標佈局，直接違反 machopo「`unsafe` 僅限 `bindings` 與 `ipc`」的架構規則；
  3. 它建立在「DOM mutation 先投影到獨立 CoW SoA 欄位」的資料流上，硬接進 `elise` GC DOM 會多出雙向轉換、額外記憶體與兩套 CSS property 定義，且上游變動後幾乎無法維護 fork。
- **為什麼不改用 Servo 的 `stylo` crate**：
  - `stylo` 連帶綁定自己的 CSSOM / parser / computed value 體系並含大量 `unsafe`，會推翻 machopo 照 Chromium 切分的 `css` / `style` / `computed_style` 分層與無 `unsafe` 保證。
- **為什麼先做單執行緒而非直接上 SoA Projection + `rayon` 多執行緒**：
  - 本次實測顯示單執行緒光靠消除自家浪費（11–16 ms）＋ Matching 快速路徑（12–18 ms）＋ Style Sharing（10–15 ms）就足以吃掉與 Chrome 差距（+53 ms）的 70%–85%。多執行緒必須對 `elise` GC DOM 額外維護一份 `Send + Sync` 的 SoA 投影，增加記憶體與 DOM mutation 成本（可能拖慢 jQuery / ES6-Webpack），CP 值遠低於先把單執行緒做好。
- **為什麼不把規則級增量重比對（Ladybird 的 `Reasons`）放進本份**：
  - 實測 machopo 目前 invalidation 只佔 0.3 ms，且 68% 的 style 時間在新建或換頁的大批次（`old == None`，完全用不到 `Reasons`）；而為每個元素額外保存 `MatchList` 與精確 `(node, rule_entry)` invalidation map 的記憶體與複雜度成本高，應等前幾段落地後量測高頻小呼叫裡 `old.is_some()` 的真實佔比再決定。
- **不做會怎樣**：
  - style 繼續維持 Chrome 的 2.7 倍（+56 ms），在 NewsSite-Next/Nuxt、Stockcharts-SVG、Lit、WebComponents 與 Perf-Dashboard 上持續拖累整體比值；`ES6-Webpack` 的 `querySelector` 也會繼續因任何新增固定名稱而隨機退步。

## 先例

詳細逐項程式碼對照見 `details.md` 的「與 Ladybird、Chromium、Stylo 的對照」：

- **Ladybird**（`Libraries/LibWeb/Rust/src/css/style/`，2026-12-02）：借鏡其 `Buckets::key_bits()`、`subject_bloom`、`covered` 短路、per-walk stamp 去重、512-byte L1 `AncestorFilter` bitset、`SiblingFilter`、16 筆 LRU `SharingCache`（含 `revalidation`）、多路 `MatchedDeclarationsCache`，以及 `libweb_rust` 的 `parse_simple_color_ascii`；**不照做**其 SoA `Projection`、`rayon` 4 階段平行化與規則級 `Reasons` 重比對（留待之後評估）。
- **Chromium / Blink**：沿用 `RuleSet`、`SelectorFilter`、`MatchedPropertiesCache`（補齊 4 路、parent hash 與精簡 key）、`Element::attribute_or_class_bloom_`（改為穩定雜湊）與 `EasySelectorChecker` 平面快路徑；同樣於第 4 段實測後不採納 Style Sharing Cache。
- **Firefox / Stylo**：沿用跨走訪重用的 `StyleBloom` 與反向遍歷＋`Declared` 位元組直接套用的 cascade 策略。
- **Safari / WebKit**：對照其 `PropertyCascade`、`StyleSharing` 與 presentation attribute cache 做法；machopo 採用零 `Arc` 借用快取並省略複雜的跨元素共享。

## 已決定的事項

1. **2026-12-03（A1 選 A1a）**：消除 `[Blocks; 5]` 4.5 KB 堆疊搬運與 `Recascade::cascade` 重拷採 **A1a**（`Walk<'s>` 持有可重用 `matched_rules: [Vec<Block<'s>>; 5]`、`inline`/`presentation` 僅在存在時於單一 `SmallVec` 合併，`cascade_blocks` 與 `cascade_highlight` 改收已排序 `&[Block]`，`Recascade::cascade` 無 keyframe 時零重拷），不選只縮小 `SmallVec` 容量的 A1b，因為 A1a 徹底消除 8.8 ms 的主要開銷且與第 3 段免 `candidates` 複製銜接最順。
2. **2026-12-03（A3 選 A3a）**：`NameId` 穩定小寫字串雜湊表採 **A3a**（在 `crates/dom/build.rs` 產出編譯期 `LOWER_HASHES`、動態名稱在 `Table::add` 同步寫入 `Vec<u32>`，提供 `dom::names::lower_hash`，與 `css::selector::name_hash` 逐 bit 一致），不選在 `style` 另建懶快取的 A3b，因為固定名稱一次常數讀取零借用，且同時根治 `dom::attribute_bloom` 漂移。
3. **2026-12-03（F1 選 F1a）**：`SelectorQuery` 子樹 bloom 修正採 **F1a**（`Node.bloom` 維持 `Cell<u32>`，僅將 `attribute_bloom` 改用 `names::lower_hash`），不選擴成 64-bit 的 F1b，因為 `dom::Node` 目前欄位已貼滿 56 bytes（含 8-byte GC header 剛好 64-byte slot，只剩 2 bytes padding），擴成 64-bit 會撐大每個 DOM 節點；64-bit 子樹 bloom 留待「之後的可能」。
4. **2026-12-03（F2 選 F2b）**：簡單顏色快速解析採 **F2b**（在 `crates/css/src/values.rs` 實作零 heap 分配 `Copy` 的 `SimpleColor` 與純 ASCII `parse_simple_color`，由 `css::canvas::parse_canvas_color` 與 `CssPropertyValueSet::set_property_resolved` 的 11 個純顏色 longhand 共用，並於 debug build 雙入口交叉驗證），不選只寫在 Canvas 2D 的 F2a，因為 `set_property_resolved` 已先解完 `LonghandId` 與 `important`、接入只需約 10 行且對齊 Blink `CSSParserFastPaths::ParseColor`，一次做乾淨無 CSSOM 風險。
5. **2026-12-03（第 2 段 決定 1 選 B1a）**：`MatchedPropertiesCache::hash` 採 **B1a**（納入 `parent.inherited_hash()` 核心繼承純量值與 `root_font_size`，同時修補 `ComputedStyle::same_inherited` 漏寫的 `Arc::ptr_eq(&self.svg, ...)` 與消除 `find`/`add` 重複算 hash），不選雜湊 `Arc` 群組指標的 B1b（machopo 無 `GroupCache`，指標不同會拆散原本可跨父命中的項目，而輕量事後 `Arc` 去重無法省下建構成本），也不選不含 parent 的 B1c（多父層仍會擠爆同組）。
6. **2026-12-03（第 2 段 決定 2 選 B2b）**：`MatchedPropertiesCache` 資料結構採 **B2b**（懶配置 `1024` 組 × `4` 路固定組相聯快取，每組集中存放 `hashes: [u64; 4]` 供單 cache line 掃描，採 MRU／LRU 旋轉淘汰），不選 `FxHashMap<u64, SmallVec>` 的 B2a，因為 B2b 省去 `FxHashMap` probing 與滿表斷崖清表，且空文件零配置。
7. **2026-12-03（第 2 段 決定 3 選 B3a）**：快取寫入時機採 **B3a**（1st-hit 直接寫入並移除 `missed: FxHashSet<u64>`，對齊 Blink 與 Ladybird，同時將 `CacheEntry::blocks` 改為 `SmallVec<[CachedBlock; 4]>`、`CachedSource::Hints` 改持 `Arc<CssPropertyValueSet>`），不選維持 2nd-hit 門檻的 B3b，因為 4-way LRU 已能自然淘汰只出現一次的冷項目，1st-hit 讓重複 2 次以上的元件立刻命中並省掉額外過濾查表。
8. **2026-12-03（第 3 段 決定 1 選 C1a）**：拿掉 `candidates` 複製排序後的去重與同規則合併採 **C1a**（直接掃桶、掃 class 前跳過重複 `class.lower`、建索引時標記 `multi_selector`，單 selector 規則命中即直出，僅命中的 `multi_selector` 規則進小型暫存合併最大 `specificity`），不選 Ladybird 式 `offered`/`rule_stamp: Vec<u32>` 的 C1b，因為 machopo 採多張獨立 `RuleIndex` 且每條 selector 只進單一最窄桶，C1a 省去大陣列隨機讀寫與 cache miss。
9. **2026-12-03（第 3 段 決定 2 選 C2a）**：Bucket 快速拒絕與短路採 **C2a**（每元素單次預計算 key 與 64-bit `element_bloom`、`RuleIndex` 64-bit `key_bits`、每筆 `BucketEntry` 64-bit `subject_bloom` 與整條 `covered` 短路，涵蓋 `#id`/`.class`/`tag`/`*` 與單純 `::before`/`::after`/`::marker` 並於 debug build 交叉斷言），不選同時做 `subject_covered` 的 C2b（避免重寫 combinator 走訪或 fork `selectors`，留待本段 `--sample` 評估）。
10. **2026-12-03（第 3 段 決定 3 選 C3a）**：`StyleBloom` 與 `SiblingFilter` 採 **C3a**（將 `StyleBloom` 改為 512-byte `bits: [u64; 64]` L1 bitset 鏡像搭配 4 KiB `counters`，`SiblingFilter` 留待本段 `--sample` 看 `prev_sibling_element` 佔比再決定），不選一併實作 `SiblingFilter` 的 C3b（避免為尚未證實是熱點的 `~` 規則增加手動維護 `ElementSelectorFlags` 邊界）也不選延後 L1 bitset 的 C3c（僅約 60 行且對所有祖先選擇器普遍有效）。第 3 段後 AC `--sample` 確認 `prev_sibling_element` 為 `0.00 ms`、`has_local_name` 為 `0.00 ms`、`has_class` 為 `0.46 ms`，正式確認不做 `SiblingFilter`（C3b）與不為 `subject_covered`（C2b）fork `selectors`。
11. **2026-12-04（第 4 段 實測後撤回 Style Sharing Cache）**：完整實作按深度分層 8 筆 LRU `SharingCache`（含 `RevalidationBuckets`、`required_attr_bloom`、`tests_id`、presentational hints、`assigned_slot`／`::slotted()` 與 `state_dependencies` 傳遞）並針對實測瓶頸再做零 `memmove` slot-indexed `DepthLru` 與 `may_animate`/`may_transition` 分離兩輪驗收後，在已有第 2 段 4-way MPC 與第 3 段快速 matching 的前提下，Speedometer 3.1 的 `recalc_style` 僅淨省 `3.30 ms/iter`（`61.05 → 57.75 ms`，整體總時間仍落入雜訊且對佔 27% 的 SVG 圖表零收益）。決定採納 Chrome / Blink（2017 年移除 Style Sharing Cache）的路線撤回本段，保留乾淨的 `crates/style`，將第 5 段重心轉向全元素受益的通用單執行緒最佳化。
12. **2026-12-04（第 5 段 決定 1 選 E1d）**：`cascade_as` 重寫採 **E1d**（借鏡 Firefox / Stylo 與 Ladybird 的反向遍歷＋32-byte `Declared` 位元組直接套用，完全移除 4 KiB 堆疊 `winners` 陣列，在 `CssPropertyValueSet` 加上 `has_custom`/`has_font_size` 旗標讓第一趟 O(1) 跳過無關區塊，惰性複製 `style.variables` 並內聯累積 `AuthorStyled`），不選改用 `CascadeScratch` 重用陣列的 E1a/E1b（省去 `CascadeScratch` 狀態與介面更動且零陣列寫讀開銷，同時避開 Blink/WebKit 級大型 `CascadeMap` 結構複雜度）。
13. **2026-12-04（第 5 段 決定 2 選 E2a）**：DOM 快速旗標與 HTML/SVG presentation hints 採 **E2a**（`Cx::attribute_value_by_id(_, ID)` 查 `HAS_ID`、`Cx::inline_style` 查 `HAS_INLINE_STYLE` 避碰 `node_rare`、公開 `DIRS_SEEN` 並新增 `EDITING_SEEN` 文件級單調旗標讓非 hint HTML 元素 O(1) 早退，SVG `svg_declarations` 改借用 `&str` 零配置查表、以 `Box<[Declaration]>` 省去 `Arc` 原子計數、用 `NameId` 分流並於單趟掃描同步算 `digest`），對齊 Blink / WebKit 的元素旗標與單趟 presentation attribute 查表，不選只修局部或留待重構 DOM 儲存的方案，因為改動小且直擊 SVG 圖表（佔 `recalc_style` 27%）與全體 HTML 元素的固定稅。
14. **2026-12-04（第 5 段 決定 3 選 E3a）**：`MatchedPropertiesCache` 壓縮採 **E3a**（以 16-byte 6 變體 `CachedBlock` 列舉取代含 24-byte 無用 `CascadePriority` 的結構，並將 `env: Option<Environment>` 移至 `MatchedPropertiesCache` 本體於每次走訪前 `sync_environment` 一次檢查變更即整表清空（查詢熱路徑零環境比對），把 `CacheEntry` 縮至 < 2 cache lines），不選只做單項壓縮或引入 Blink 式跨元素 `MatchedPropertiesCache` 分層快取的方案，因為 `cascade_declarations` 本就不讀 `specificity`/`order`/`tree`，一次做完零風險且直接降低 `CacheEntry::matches` 與 `hash` 成本。
15. **2026-12-04（第 5 段 決定 4 選 E4a）**：Matching 剩餘熱點採 **E4a**（在既有 64-bit `subject_bloom`／`element_bloom` 併入右側頂層屬性選擇器雜湊位元以零空間增幅擋掉 UA `[hidden]`/`[dir]` 等 ~120k/iter 無效呼叫，並對齊 Blink `EasySelectorChecker` 在 `RuleIndex` 新增平面 `EasyOp` 快路徑處理尚未 `covered` 的單純 `LocalName`/`Class`/`ID`/`DefaultNamespace(HTML)`/`*`/plain pseudo + `Child`/`Descendant` 選擇器，附 debug 全量交叉斷言），不選僅加屬性 bloom 或只用 `selectors` crate 通用遞迴的方案，也不選修改上游 `selectors` fork（維持上游乾淨並涵蓋非 `covered` 中 ~40% 常見多 compound 選擇器）。

## 待決定

第 1–5 段設計均已定案；後續高侵入性架構項目（`Reasons`、`ComputedStyle` 全分組、多執行緒平行化等）視本份完工後的實測數據決定是否另開 RFC。

## 之後的可能

- **規則級增量重比對（Ladybird 的 `Reasons` + `flipped_reasons_lose`）**：待第 1–4 段做完後，統計 NewsSite-Next/Nuxt（各 147 次小呼叫）與 Perf-Dashboard（130 次小呼叫）中既有元素（`old.is_some()`）重算比例與翻盤率，若仍占顯著時間再開 RFC。
- **`ComputedStyle` 全部分組與 `GroupCache`（承接 RFC 0059 5c）**：當 `cascade_as` 與 `ComputedStyle` 複製重新成為 style 最大項時，將剩餘 ~67 個頂層欄位照 Blink `DataRef` 或 Stylo style struct 分組並跨元素共用群組。
- **SoA DOM 投影與 `rayon` 多執行緒平行 style**：若單執行緒已追平 Chrome、且目標推進至 StyleBench 這類大 DOM 樹多核吞吐量，再評估在 `elise` GC DOM 旁維護 CoW SoA 投影與平行走訪／invalidation。
- **64-bit 子樹 Bloom summary 用於 style invalidation 剪枝**：當 F1 擴充為 64-bit 後，可進一步讓 `DescendantInvalidations` 下行時直接跳過缺特徵的子樹（對齊 Ladybird `projection.rs`）。
- **SVG `d` 屬性與 presentation attributes 的進一步快取**（承接 RFC 0059「之後的可能」：`Charts-observable-plot` 1.8 ms、`React-Stockcharts-SVG` 1.5 ms）。
- **高頻小 `UpdateStyle` 呼叫排查**：檢視 NewsSite-Next/Nuxt 與 Perf-Dashboard 裡 `scroll_element` / `getBoundingClientRect` / `clientWidth` 觸發 130–147 次小重算的具體成因，確認是否有不必要的 dirty 標記。
