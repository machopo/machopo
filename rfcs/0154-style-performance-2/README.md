# RFC 0154：style 的效能（第二輪）

- 開始日期：2026-12-03
- 狀態：🚧 已排程：2026-12-03
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

承接 RFC 0059，針對 Speedometer 3.1 中 machopo 的 `style` 仍比 Chrome 慢約 2.7 倍的差距（2026-12-03 Apple M4 實測：`recalc_style` 85.1 ms 對 Chrome trace 32.2 ms，差 +53 ms），連同取樣歸在 `style` 類別的兩項獨立熱點（`SelectorQuery` 6.4 ms、Canvas 2D 顏色解析 4.3 ms），在**維持純 safe Rust、單執行緒與現有 crate 分層**的前提下，分階段整合：(1) 消除 machopo 現有的高成本浪費（`[Blocks; 5]` 4.5 KB 堆疊搬運、`StyleEngine` 重用暫存、noop 早退與 `NameId` 雜湊表）、(2) 修正並升級 `MatchedPropertiesCache`、(3) 借鏡 Ladybird Rust style 引擎的 Matching 快速路徑（免 `candidates` 複製排序、改 stamp 去重、`key_bits` / `subject_bloom` / `covered` 短路與 L1 bitset 祖先過濾）、(4) `Walk` 內的 Style Sharing Cache、(5) `cascade_as` 暫存重用與靜態值快路徑，以及 (6) `SelectorQuery` 子樹 bloom 雜湊修正與 Canvas 2D 簡單顏色快速解析。架構代價高的規則級增量重比對（`Reasons`）、`ComputedStyle` 全分組、SoA DOM 投影與多執行緒平行化先留在「之後的可能」。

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

- 「Invalidation」一節中關於 style 的重算與快取（目前寫「沒有 style sharing」、「bloom filter … 不放屬性的名字」、「matched properties 的快取 … 沒有 partial hit」等）：本份實作完成 style sharing 與匹配的加速路徑後，同步更新該段描述，移出已不再成立的部分。

## 設計概要

對網頁作者與瀏覽器使用者而言，頁面行為、CSSOM 與渲染結果完全不變，只有 style 重算、`querySelector` 與 Canvas 2D 設定顏色的速度變快。

對之後維護 `dom`、`css`、`style`、`style_resolver` 與 `renderer` 的開發者而言，有幾條新的不變式（完成對應階段時寫進 `docs/architecture.md` 的「快取和增量：加新東西時要跟著改的地方」）：

- **`dom::names` 的名稱雜湊表**：每個 `NameId` 對應穩定的 ASCII 小寫字串雜湊（編譯期對固定名稱產表、動態名稱在 `intern` 時計算一次）；`dom::attribute_bloom` 與 `style::bloom` 共用，不再因固定名稱編號平移而漂移。
- **`StyleEngine` 的可重用暫存與 scratch**：`StyleBloom`、`candidates`、`Blocks` scratch、`SelectorCaches` 與 `initial` 跨 `recalc_style` 保留；新增 walk 欄位時須確認每次 recalc 開始或結束時正確清狀態。
- **`RuleIndex` 的 bucket 快速過濾與短路**：每個 bucket entry 攜帶 subject bloom 與 `covered` / `subject_covered` 旗標；新增 selector 種類或 pseudo-class 時，需確認 `covered` 判斷保守（不確定的維持 `false` 走完整 `selectors::matching`）。
- **Style Sharing Cache**：單趟 `Walk` 內快取最近算過的樣式候選；新增影響計算結果且不屬於共享 key 的元素狀態（如新的 form 狀態、adjustment 輸入或 pseudo-element 種類）時，須納入 `SharingKey` 或排除共享。
- **`MatchedPropertiesCache`**：key 雜湊納入父樣式繼承識別並支援多路槽位；調整輸入照舊維持在 `Position` 裡。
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

改動模組：`crates/style/src/rule_index.rs`、`crates/style/src/lib.rs`、`crates/style/src/bloom.rs`、`crates/css/src/rule_set.rs`。

目前 Matching 是 `recalc_style` 最大單一開銷（**36.2 ms / 42.5%**）。

#### C1. 拿掉每元素 `candidates` 複製與排序，改直接掃 bucket + stamp 去重

目前 `Walk::matching`（`crates/style/src/lib.rs`）把所有命中桶的 `RuleData` 複製到 `self.candidates`，再跑 `sort_unstable()` + `dedup()`（單排序加搬運就佔 4.7 ms）。

- **做法**：在建 `RuleIndex` 時記錄每條 entry 是否出現在多個桶中（`in_other_buckets` 旗標，單一 selector 通常只在 1 個最窄桶，只有 tag 大小寫分桶或 quirks 才可能重複；同一個 `StyleRule` 的多個 selector 則依 rule index 去重並取最高 specificity）。
- **走訪時直接遍歷命中桶**：用 `Walk` 內的 `stamp: u32` 與 `offered: Vec<u32>`（跨 recalc 重用）在 `in_other_buckets` 或同 rule 多 selector 時 O(1) 去重，免複製與免排序；最後收進 `MatchedBlocks` 的通常是少數命中的規則（遠小於所有候選數），在 `cascade_blocks` 排序的數量大幅縮水。

#### C2. Bucket 快速拒絕與短路（`key_bits`、`subject_bloom`、`covered` / `subject_covered`）

借鏡 Ladybird `pipeline/matching.rs` 與 `rules.rs`：

1. **64-bit `Buckets::key_bits`**：每個 `RuleIndex` 記錄所有非空 id / class / tag 桶的 64-bit bloom 聯集；元素先算自己的 64-bit `dispatch_bloom`（id + classes + tag），與 `key_bits` 做一次 AND，沒交集直接跳過整個 index 或該鍵的 hash lookup。
2. **Bucket entry 內嵌 64-bit `subject_bloom`**：對 rightmost compound 的所有 id / class（標準模式下）壓成 64-bit mask，候選檢查 `(entry.subject_bloom & !element_bloom) != 0` 直接踢掉，不讀 `Selector`。
3. **`covered` / `subject_covered` 短路**：建 `RuleIndex` 時對每條 selector 靜態分析其 rightmost compound：
   - 若整條 selector 只有單一進桶條件（例如標準模式下的 `.foo`、HTML 文件裡的 `div`、無 combinator、無其他 simple selector、無 pseudo-element / pseudo-class），標記 **`covered = true`**：命中該桶即直接判中，**完全不呼叫 `selectors::matching`**！
   - 若進桶條件已涵蓋整個 subject compound 但左側仍有 combinator（例如 `.parent .foo`），標記 `subject_covered`（若 `selectors` crate 支援從下一段開始比對則跳過 subject，否則先只實作整條 `covered`）。

| 選項 | 做法 | 優缺點 | 2026-12-03 的看法 |
| --- | --- | --- | --- |
| **C2a** | 做 `key_bits` + `subject_bloom` + 整條 `covered` 短路（不改動上游 `selectors` crate 內部） | 零第三方 fork 改動、純 safe Rust；針對大量單 class / 單 tag 規則直接避開 `matches_complex_selector_internal` | **傾向 C2a**：先拿最大甜頭，不必 fork `selectors` |
| **C2b** | C2a 再加上 `subject_covered`（需自己實作 subject 外的左向比對或修改 `selectors` crate） | 對 `.a .b` 類規則省下 subject 檢查，但要維護第二套比對器或 fork `selectors` | 等 C2a 量完剩餘 `matches_complex_selector_internal` 佔比再決定 |

#### C3. `StyleBloom` L1 bitset 鏡像與 `SiblingFilter`

- `selectors::bloom::BloomFilter` 內部是 8 KB counting array（`[u8; 8192]`）；在 `StyleBloom` 旁加一份 512 bytes（`[u64; 64]`）或 1 KB 的 bitset 鏡像，或先對比 `selector_may_match` 實測是否成為熱點再決定是否替換為自寫的 L1 鏡像 filter（同 Ladybird `pipeline/bloom.rs`）。
- 針對含 `~`（`LaterSibling`）的候選規則，可在 `Walk::children` 維護 256-bit `SiblingFilter`（`[u64; 4]`），在 bucket 層先擋掉前面兄弟不可能符合的規則。

---

### D. `Walk` 內的 Style Sharing Cache

改動模組：`crates/style/src/lib.rs`。

承接 RFC 0059「之後的可能」與 Ladybird `pipeline/sharing.rs`（原型為 Firefox Stylo 與 WebKit 的 Style Sharing Cache）。

- **機制**：在單趟 `Walk` 內（甚至按層或按父節點）維護固定容量（預設 16 筆）的 LRU `SharingCache`。
- **共享條件（`SharingKey`）**：
  - 父節點相同，或兩者的父節點共享同一個 `sharing_identity`（歸納保證整條祖先鏈對 selector 不可區分）；
  - 相同的 tag（`QualifiedName`）、tree scope、assigned slot、pseudo-class 狀態位元、directionality / language、form control 種類、`blocking_wheel`、`inline` 與 `presentation` 均為 `None`（無自身宣告）、非 shadow host、無進行中動畫／transition；
  - 元素沒有任何會被 `RuleIndex` 測試到的 `id`（先檢查 `id` 是否在 `index.ids` 中），且 `class_names` 列表完全相等。
- **Revalidation（處理屬性與兄弟選擇器）**：
  - 建 `RuleIndex` 時將含屬性選擇器、位置 pseudo-class（`:nth-child` 等）、sibling combinator（`+`/`~`）或 `:has()` 的規則標記 `revalidates`，另外收一份輕量 `revalidation` 桶（或清單）。
  - 候選 key 吻合時，只對該元素跑這份少量的 `revalidation` 規則比對；結果與候選完全相同，就直接沿用候選的 `Arc<ComputedStyle>` 與 `PseudoStyles`（並繼承候選的 `sharing_identity`），**完全跳過 `Walk::blocks`、`MatchedPropertiesCache`、`cascade_as` 與 `PartialEq`**！
- **正確性保證**：debug build 命中 Style Sharing 時照樣跑完整 `restyle` 並 `assert_eq!` 比對（和現有 `MatchedPropertiesCache`、invalidation 交叉檢查一致）。

| 選項 | 做法 | 優缺點 | 2026-12-03 的看法 |
| --- | --- | --- | --- |
| **D1** | **完整歸納式 `SharingCache`（含 `sharing_identity` 與 `revalidation` 清單）** | 跨兄弟與跨同構父節點（例如 NewsSite 多張新聞卡、TodoMVC 多列 `<li>`、SVG 多個 `<g>` 子樹）都能命中 | **傾向 D1**：實作約 250–350 行純 safe Rust，覆蓋面遠大於僅同父兄弟 |
| **D2** | 只做同父且規則無屬性／兄弟條件的極簡兄弟快取 | 實作更短，但只要頁面有一條 `[data-*]` 或 `:first-child` 規則就整頁失效 | 在現代網頁與 Speedometer 上命中率會被嚴重打折 |

---

### E. `cascade_as` 暫存重用與靜態值快路徑

改動模組：`crates/style_resolver/src/cascade.rs`、`crates/css/src/properties.rs`。

針對 `cascade_as` / `apply` / `ComputedStyle` 建構（12.4 ms，主要發生在 Style Sharing 與 MPC 均未命中時）：

- **E1. `winners` 改重用暫存**：目前 `cascade_as`（`crates/style_resolver/src/cascade.rs`）每次在 stack 上清零整個 `[Option<(&Declaration, bool)>; LonghandId::COUNT]`。改為存在可重用 `CascadeScratch` 裡存索引 `(block_idx: u16, decl_idx: u16, author: bool)`（純 safe Rust、無 lifetime 衝突），每次結束只清 `declared` bitset 裡設過的槽位（通常只有 5–20 個屬性而非整個表）。
- **E2. 靜態宣告快路徑／`ComputedStyle` 複製觀察**：第 1–4 段做完後重測 `cascade_as` 與 `ComputedStyle::rare_mut`/`clone` 的剩餘佔比，再決定是否對常見無相依值（如固定 px、enum keyword、color）加預計算表，或重啟 RFC 0059 5c 的分組。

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
4. **第 4 段 — Style Sharing Cache（D1）**：在 `Walk` 內加入 16 筆 LRU 共享快取與 `revalidation` 機制。
5. **第 5 段 — `cascade_as` 暫存與收尾評估（E1、E2）**：改重用 `CascadeScratch`，依第 1–4 段後的最新取樣決定是否補靜態值預計算或第二階段 MPC，其餘留待「之後的可能」。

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
- **Chromium / Blink**：沿用 `RuleSet`、`SelectorFilter`、`MatchedPropertiesCache`（補齊多路與 parent hash）與 `Element::attribute_or_class_bloom_`（改為穩定雜湊）；Blink 已拿掉 Style Sharing Cache，machopo 改採 Stylo / WebKit / Ladybird 路線補上。
- **Firefox / Stylo**：Style Sharing Cache 的歸納式 parent sharing identity 與 `revalidation` 設計，以及 `StyleBloom` 跨走訪重用。

## 已決定的事項

1. **2026-12-03（A1 選 A1a）**：消除 `[Blocks; 5]` 4.5 KB 堆疊搬運與 `Recascade::cascade` 重拷採 **A1a**（`Walk<'s>` 持有可重用 `matched_rules: [Vec<Block<'s>>; 5]`、`inline`/`presentation` 僅在存在時於單一 `SmallVec` 合併，`cascade_blocks` 與 `cascade_highlight` 改收已排序 `&[Block]`，`Recascade::cascade` 無 keyframe 時零重拷），不選只縮小 `SmallVec` 容量的 A1b，因為 A1a 徹底消除 8.8 ms 的主要開銷且與第 3 段免 `candidates` 複製銜接最順。
2. **2026-12-03（A3 選 A3a）**：`NameId` 穩定小寫字串雜湊表採 **A3a**（在 `crates/dom/build.rs` 產出編譯期 `LOWER_HASHES`、動態名稱在 `Table::add` 同步寫入 `Vec<u32>`，提供 `dom::names::lower_hash`，與 `css::selector::name_hash` 逐 bit 一致），不選在 `style` 另建懶快取的 A3b，因為固定名稱一次常數讀取零借用，且同時根治 `dom::attribute_bloom` 漂移。
3. **2026-12-03（F1 選 F1a）**：`SelectorQuery` 子樹 bloom 修正採 **F1a**（`Node.bloom` 維持 `Cell<u32>`，僅將 `attribute_bloom` 改用 `names::lower_hash`），不選擴成 64-bit 的 F1b，因為 `dom::Node` 目前欄位已貼滿 56 bytes（含 8-byte GC header 剛好 64-byte slot，只剩 2 bytes padding），擴成 64-bit 會撐大每個 DOM 節點；64-bit 子樹 bloom 留待「之後的可能」。
4. **2026-12-03（F2 選 F2b）**：簡單顏色快速解析採 **F2b**（在 `crates/css/src/values.rs` 實作零 heap 分配 `Copy` 的 `SimpleColor` 與純 ASCII `parse_simple_color`，由 `css::canvas::parse_canvas_color` 與 `CssPropertyValueSet::set_property_resolved` 的 11 個純顏色 longhand 共用，並於 debug build 雙入口交叉驗證），不選只寫在 Canvas 2D 的 F2a，因為 `set_property_resolved` 已先解完 `LonghandId` 與 `important`、接入只需約 10 行且對齊 Blink `CSSParserFastPaths::ParseColor`，一次做乾淨無 CSSOM 風險。
5. **2026-12-03（第 2 段 決定 1 選 B1a）**：`MatchedPropertiesCache::hash` 採 **B1a**（納入 `parent.inherited_hash()` 核心繼承純量值與 `root_font_size`，同時修補 `ComputedStyle::same_inherited` 漏寫的 `Arc::ptr_eq(&self.svg, ...)` 與消除 `find`/`add` 重複算 hash），不選雜湊 `Arc` 群組指標的 B1b（machopo 無 `GroupCache`，指標不同會拆散原本可跨父命中的項目，而輕量事後 `Arc` 去重無法省下建構成本），也不選不含 parent 的 B1c（多父層仍會擠爆同組）。
6. **2026-12-03（第 2 段 決定 2 選 B2b）**：`MatchedPropertiesCache` 資料結構採 **B2b**（懶配置 `1024` 組 × `4` 路固定組相聯快取，每組集中存放 `hashes: [u64; 4]` 供單 cache line 掃描，採 MRU／LRU 旋轉淘汰），不選 `FxHashMap<u64, SmallVec>` 的 B2a，因為 B2b 省去 `FxHashMap` probing 與滿表斷崖清表，且空文件零配置。
7. **2026-12-03（第 2 段 決定 3 選 B3a）**：快取寫入時機採 **B3a**（1st-hit 直接寫入並移除 `missed: FxHashSet<u64>`，對齊 Blink 與 Ladybird，同時將 `CacheEntry::blocks` 改為 `SmallVec<[CachedBlock; 4]>`、`CachedSource::Hints` 改持 `Arc<CssPropertyValueSet>`），不選維持 2nd-hit 門檻的 B3b，因為 4-way LRU 已能自然淘汰只出現一次的冷項目，1st-hit 讓重複 2 次以上的元件立刻命中並省掉額外過濾查表。

## 待決定

每段開始前只確認該段要決定的項目：

1. **第 3 段（C2、C3）**：第 3 段先只做整條 `covered`（C2a）還是連 `subject_covered` 一起做（C2b）；以及實測 C1+C2 後 `StyleBloom` L1 bitset 與 `SiblingFilter`（C3）是否仍有足夠收益。
2. **第 4 段（D1、D2）**：確認 `SharingCache` 的容量（16 筆）、`SharingKey` 欄位清單與 `revalidation` 規則分桶策略。
3. **第 5 段（E1、E2、B2）**：待第 1–4 段完成重測後，依剩餘熱點決定 `cascade_as` 之外是否做靜態值預計算或兩階段 MPC（B2）。

## 之後的可能

- **規則級增量重比對（Ladybird 的 `Reasons` + `flipped_reasons_lose`）**：待第 1–4 段做完後，統計 NewsSite-Next/Nuxt（各 147 次小呼叫）與 Perf-Dashboard（130 次小呼叫）中既有元素（`old.is_some()`）重算比例與翻盤率，若仍占顯著時間再開 RFC。
- **`ComputedStyle` 全部分組與 `GroupCache`（承接 RFC 0059 5c）**：當 `cascade_as` 與 `ComputedStyle` 複製重新成為 style 最大項時，將剩餘 ~67 個頂層欄位照 Blink `DataRef` 或 Stylo style struct 分組並跨元素共用群組。
- **SoA DOM 投影與 `rayon` 多執行緒平行 style**：若單執行緒已追平 Chrome、且目標推進至 StyleBench 這類大 DOM 樹多核吞吐量，再評估在 `elise` GC DOM 旁維護 CoW SoA 投影與平行走訪／invalidation。
- **64-bit 子樹 Bloom summary 用於 style invalidation 剪枝**：當 F1 擴充為 64-bit 後，可進一步讓 `DescendantInvalidations` 下行時直接跳過缺特徵的子樹（對齊 Ladybird `projection.rs`）。
- **SVG `d` 屬性與 presentation attributes 的進一步快取**（承接 RFC 0059「之後的可能」：`Charts-observable-plot` 1.8 ms、`React-Stockcharts-SVG` 1.5 ms）。
- **高頻小 `UpdateStyle` 呼叫排查**：檢視 NewsSite-Next/Nuxt 與 Perf-Dashboard 裡 `scroll_element` / `getBoundingClientRect` / `clientWidth` 觸發 130–147 次小重算的具體成因，確認是否有不必要的 dirty 標記。
