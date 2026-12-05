# RFC 0157：ComputedStyle 全分組、MPC partial hit 與殘餘熱點優化

- 開始日期：2026-12-04
- 狀態：✅ 已完成：2026-12-06
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

承接 RFC 0154（將 Speedometer 3.1 的 `recalc_style` 由 `85.1 ms` 壓至 `55.4 ms`，對照 Chrome `32.2 ms`）並作為「單核資料模型重構 → 平行 Style 引擎」兩份 RFC 路線的第一步，在**維持純 safe Rust、單執行緒與現有 crate 邊界**的前提下，透過四個階段重塑 `ComputedStyle` 與 CSS 宣告資料模型並消除實測盤點出的殘餘單核熱點：

1. **低風險止血與高頻小重算加速**：為 `ComputedStyle::PartialEq`（與 `Transitions::PartialEq`）補上 `Arc::ptr_eq` 短路、將 `SvgStyle` 拆分為 `SvgInherited` 與 `SvgNonInherited`（消除純 HTML 元素每次 `cascade_start` 的 `Arc::new([])` 配置）、替 `Walk::element` 加入 clean 兄弟 O(1) 早退、將廢棄旗標 `StyleFlags::CHILDREN_ATTRIBUTES_CHANGED` 改作 `StyleFlags::EMPTY_CHANGED` 並讓文字節點 `data_changed` 僅於長度在 `0` 與 `> 0` 切換時標記（不誤觸 `:nth-child`）、`hints::text_link_colors` 單調旗標早退，並將 `FrameView::update_style_and_layout` 拆出單鏈更新 `FrameView::update_style_and_layout_for`（經 `FrameLayout::update_style_and_layout_for_selected`）與替 `BoxTree::update` 加 `LayoutTreeFlags::CLEAN` 早退；
2. **`ComputedStyle` 分組重構**：將 `ComputedStyle` 由 592 bytes（73 個頂層欄位）瘦身至 **152 bytes（−74.3%）**（`StyleVariables` 24 → 8 B，將 `BoxData`、`SurroundData`、`BorderData`（雙單例零配置）、`FlexData`、`EffectsData` 與 `Arc<Transitions>` 外移為 `Arc` 群組、`outline_*` 併入 `RareNonInherited`、4 個表格／清單欄位併入 `RareInherited`，保留高頻核心純量於頂層），同步將 `layout::StyleDifference::between` 改寫為零複製、零配置的窮舉群組比對；
3. **雙表 `MatchedPropertiesCache` partial hit（不加 `GroupCache`）**：用滿 `CssPropertyValueSet::flags` 剩餘 3 個位元預計算 `has_inherited` 與 `has_non_inherited_var`、`ComputeContext` 追蹤非繼承 `em` 與分離繼承／非繼承 `viewport_used`，保留 `1024 × 4` 主表（`H_full`）保住多父 full hit 零抖動，並新增共用 `Arc<CacheEntry>` 的 `1024 × 2` 副表（`H_base` 前綴複用雜湊）於 full miss 時複用非繼承群組、僅補算繼承宣告並回填主表；暫不導入跨元素 `GroupCache`；
4. **CSS 宣告瘦身與 SVG Presentation Hints 深度優化**：壓縮 `LengthUnit`（1 B `ViewportUnit`）、`SpecifiedColor`（5 B `Copy` 1-byte `NamedColor` 零配置）、`CssUrlData`（8 B）、`Shorthand`（2 B）並裝箱罕見大型變體，將 `Value`／`Declaration`／`PropertyValue` 壓至 **24／32／40 bytes**；為常見 ASCII SVG 屬性補上零配置快路徑與延遲配置 `512 × 2` 二路 LRU 單屬性快取；新增 per-`StyleEngine` `SvgHintTable`（`NameId` 派發跳過非表現屬性）、2-sighting 過濾 `WholeElementPresentationCache`（命中 MPC `Arc::ptr_eq`）、以 `Node::PRESENTATION_VALID` 啟用 `ElementStyle::presentation` 跨重算沿用；`<path d>` 單趟絕對化為 `Value::AbsolutePath(Arc<[PathSegment]>)` 並對長 `d` 免雜湊與 MPC 污染；`Walk::cascade` 以 `partition_point` 有序合併免排序。

驗收、mutation test（162／162）與 Speedometer 3.1 實測結果（20 套件幾何平均 `0.980`／−2.0%、多數複雜 DOM／SVG 套件 renderer 峰值降 21–41 MB）見 `progress.md`。本份完成後已定型緊湊的 `ComputedStyle` 與雙表 partial-hit 結構，供後續平行 Style 引擎 RFC 直接承接。

## 動機

RFC 0154 落地後（2026-12-04，Apple M4、AC 供電、`perf` profile），Speedometer 3.1 的 `recalc_style` 已由 `85.1 ms` 降至 `55.4 ms`（非動畫 `49.4 ms`），但距離單執行緒的 Chrome（`32.2 ms`）仍有約 `23 ms` 差距。針對 `crates/computed_style`、`crates/style_resolver`、`crates/style`、`crates/dom`、`crates/dom_api` 與 `crates/renderer` 的靜態稽核與取樣拆解（詳見 `details.md`）揭露了四組尚未解決的資料模型與單核熱點問題：

1. **`ComputedStyle` 體積龐大且隱含多處浪費**：
   - `ComputedStyle` 原有 **73 個頂層欄位（68 內聯 + 5 `Arc` 群組），實測 592 bytes**；每次 `cascade_start` 需搬運 592 bytes 並執行 **12–13 次 `Arc` 原子加減**（光 `Transitions` 內聯 5 個 `Arc<[_]>` 就佔 80 bytes）。
   - `ComputedStyle::PartialEq` 為 `#[derive(PartialEq)]`，因 5 個 `Arc` 群組皆含 `f32` 而非 `Eq`，Rust 標準庫的 `Arc::eq` **完全不做 `Arc::ptr_eq` 短路**，每次 `*old == *style` 都深度比對 ~1,560 bytes 欄位（RFC 0154 取樣佔 ~1.8 ms）。
   - `SvgStyle` 混裝 13 個繼承與 10 個非繼承欄位，導致 `ComputedStyle::inherit` 每次都呼叫 `SvgStyle::inherit`，其 `..Self::initial()` 內的 `stroke_dasharray: Arc::new([])` 在**每一個純 HTML 元素**上都白做一次 heap 配置再立刻釋放（RFC 0154 取樣佔 0.4 ms）。
   - `layout::StyleDifference::between` 每次樣式變更皆 clone 整份 592-byte `ComputedStyle`，甚至對 paint-only 變更臨時分配 904-byte `RareNonInherited`。
2. **`MatchedPropertiesCache` 僅支援 full hit，缺乏 partial hit 與群組去重**：
   - 現有 `MatchedPropertiesCache::hash` 將父節點繼承摘要混入雜湊且 `CacheEntry::matches` 要求 `same_inherited` 完全相等；只要不同容器的 `color`/`font-weight`/`text-align` 不同即全數 miss，無法像 Blink 在父繼承變動時沿用非繼承群組，也缺乏 Ladybird 的 `GroupCache` 跨元素共用相同 style group（對含 inline `style` 或 MPC miss 元素尤具價值）。
3. **SVG Presentation Hints 仍耗 `5.04 ms/iter`（佔 `recalc_style` 9.1%）**：
   - `ElementStyle::presentation` 目前「只寫不讀」；每次新建 SVG 元素皆經 `Vec<Declaration>` → `Vec<PropertyValue>` → 全新 `Arc<CssPropertyValueSet>` 三次配置，導致 MPC 的 `Arc::ptr_eq` **永遠失敗**。
   - 未裝箱的 `Value::BorderImageWidth`（128 bytes）與大型變體撐大整個 `Value` 至 136 bytes（`Declaration` 144 B、`PropertyValue` 152 B）；無單位 SVG 數值（`<rect width="12.5" height="80">`）每次 miss 皆先跑一次必敗 `cssparser` 再配置三個 `String`/`Vec` 重開第二次 `cssparser`；唯一座標洗爆 4,096 筆 `PresentationAttributeCache` 並整表清空；`<path d>` 建兩次 `Arc<[PathSegment]>` 還對全文算無意義 `digest`。
4. **高頻小 `UpdateStyle` 仍慢 Chrome 2.4×–4.5×**（NewsSite-Next 6.72 vs 2.11 ms、NewsSite-Nuxt 6.67 vs 2.81 ms、Perf-Dashboard 3.75 vs 0.84 ms，外加數千次 noop 呼叫）：
   - `Walk::element` 對完全乾淨的兄弟節點無 O(1) 早退，走訪 `CHILD_NEEDS_STYLE_RECALC` 路徑時仍對沿途所有 clean 兄弟進 `invalidate`、clone 又 drop `Arc<ComputedStyle>` 並查 `clear_style_flags`（對應 `Walk::children` 4.2 ms）。
   - `StyleFlags::CHILDREN_ATTRIBUTES_CHANGED` 只寫不讀卻破壞父節點的 `CLEAN` 狀態；文字節點 `data_changed` 誤設 `CHILDREN_CHANGED` 觸發含 `:nth-child` 父元素重算全部子元素。
   - `Frame::update_style_and_layout` 每次皆從最頂層整棵 frame tree 全面 flush（子 iframe 每次 `clientWidth`/`getBoundingClientRect`/`scrollTop` 都連頂層 runner document 與其他無關子 frame 一起跑 `update_style` 與無 `CLEAN` 早退的 `BoxTree::update`，製造數百至數千次 noop 呼叫）。（對照 Chrome 實測非 noop 次數後確認 Chrome 在 `clientWidth`/`Element.scrollTop` 上同樣會 flush，故不改動 `dom_api` flush 語意以免破壞規範與轉場測試。）

**目標**：

- 在純 safe Rust、單執行緒與不改動外部網頁行為的前提下，系統性壓低 `ComputedStyle` 體積與複製／比對成本、提升 `MatchedPropertiesCache` 命中率、大幅削減 SVG hints 與高頻小 `UpdateStyle` 耗時，推動單執行緒 `recalc_style` 逼近或追平 Chrome。
- 為後續平行 Style 引擎 RFC 預先完成緊湊的 `ComputedStyle` 分組介面與雙表 partial-hit 快取形狀，避免在並發化後返工。

**不在範圍內**：

- **多執行緒平行 Style 與 `FlatTree`／SoA `Projection`、`Reasons` 規則級增量**：留待下一份獨立 RFC（本份先定好資料模型底座）。
- **在舊 `StyleElement(NodeRef<'gc>)` 上大幅擴充 `EasySelector` 為完整 bytecode matcher**：因下一份多核 RFC 將把讀取介面換至 `FlatTree`，避免先寫一套又重寫一次。
- **文字引擎（`crates/text`）、`dom` GC 配置器、box layout 演算法與 PGO 建置**。

**要解決的 `docs/limitations.md` 限制**：

- 「Invalidation」中關於 `MatchedPropertiesCache` 只有 full hit（沒有 partial hit）的描述；
- 「Invalidation」中關於 `ComputedStyle` 僅少用欄位分 5 組、其餘約 67 欄位在主體整份複製的描述。

## 設計概要

對網頁作者與瀏覽器使用者而言，頁面渲染結果、CSSOM、layout flush 語意與動畫行為完全不變。

對維護 `computed_style`、`css`、`style_resolver`、`style`、`layout`、`paint`、`dom` 與 `renderer` 的開發者而言，建立以下不變式（已同步更新 `docs/architecture.md` 的「快取和增量：加新東西時要跟著改的地方」）：

- **`ComputedStyle` 分組與純資料約束**：維持 `Send + Sync + 'static` 且無自訂 `Drop`（符合 `elise::External` 規則）；`ComputedStyle::PartialEq` 以 `Arc::ptr_eq` 短路所有群組（仰賴所有存入 `ComputedStyle` 的 `f32` 皆已濾除 `NaN`）；`SvgInherited` 與 `SvgNonInherited` 分離，繼承不觸發堆配置；非核心大塊非繼承欄位改走群組存取與 `*_mut()` CoW 寫入（搭配 `set_group!` 等值守衛與 `BorderData` 雙單例避免無異動 `make_mut`）。
- **雙表 `MatchedPropertiesCache` partial hit**：`CssPropertyValueSet` 預計算 `FLAG_NORMAL_INHERITED`、`FLAG_IMPORTANT_INHERITED` 與 `FLAG_NON_INHERITED_VAR` 旗標；`ComputeContext` 以 `em_used` 追蹤非繼承 `em` 並分離繼承／非繼承 `viewport_used`；主表 `1024 × 4`（`H_full`）保住多父 full hit、副表 `1024 × 2`（`H_base`）共用 `Arc<CacheEntry>`，僅在 `em`、`flow_relative`、非繼承 `var()`、`PseudoId::Marker` 與 `SearchFieldCancelButton` 相依條件全數守住時才複製非繼承群組並補跑繼承宣告與後處理調整（回填主表），且 debug build 每次 full／partial hit 皆重跑完整 cascade＋adjust 逐欄比對。
- **SVG hints 與高頻小重算不變式**：`SvgHintTable` 由每個 `StyleEngine` 的 `WholeElementPresentationCache` 延遲持有（不放跨 renderer 靜態變數）；`ElementStyle::presentation` 以 `Node::PRESENTATION_VALID` 守衛，於非 `id`/`class`/`style` 屬性變更與 `RTL` 翻轉時清除（HTML `<td>`/`<th>` 由 `can_cache_on_element` 排除，`moved` 時重算，debug build 每次重用與快路徑皆交叉驗證）；`Walk::element` clean 兄弟早退嚴格守住 `StyleFlags::CLEAN`、`down` 無任務、非動畫推進、非首次樣式且無父樣式變動（並以 `debug_assert!` 斷言 `viewport_used`、`!removed_since_styled` 與無待取 `AttributeChanges`）；`FrameView::update_style_and_layout_for` 僅 flush 查詢目標所相依的祖先／自身路徑（跨 frame hit test 與座標換算改走 `ApiCx::with_all_layout`）。

## 詳細設計

### 第 1 段：低風險立效清理與高頻小重算止血

改動模組：`crates/computed_style/src/lib.rs`、`crates/computed_style/src/animation.rs`、`crates/css/src/properties.rs`、`crates/css/src/computed.rs`、`crates/css/src/interpolate.rs`、`crates/layout/src/svg.rs`、`crates/layout/src/svg_gradient.rs`、`crates/dom/src/style.rs`、`crates/dom/src/lib.rs`、`crates/dom/src/form.rs`、`crates/dom/src/animations.rs`、`crates/dom_api/src/layout.rs`、`crates/dom_api/src/lib.rs`、`crates/dom_api/src/geometry.rs`、`crates/dom_api/src/input.rs`、`crates/dom_api/src/webdriver.rs`、`crates/style/src/lib.rs`、`crates/style/src/hints.rs`、`crates/renderer/src/frame_view.rs`。

#### 選項 1A：`ComputedStyle::PartialEq` 短路與 `SvgStyle` 拆分（已確認採 **1A-a**）

| 選項 | 做法 | 優缺點與成本 | 四大瀏覽器對照 |
| --- | --- | --- | --- |
| **1A-a（採用）** | 手寫 `ComputedStyle::PartialEq` 與 `Transitions::PartialEq`（先對所有 `Arc` 群組與 `Arc<[_]>` 跑 `Arc::ptr_eq` 再進內容比對）＋將 `SvgStyle`（216 B）拆為 `svg: Arc<SvgInherited>`（112 B）與 `svg_non_inherited: Arc<SvgNonInherited>`（112 B；原草稿擬名 `SvgGeometry`，實作時因與 `crates/gfx` 既有的 `gfx::SvgGeometry` 重名且 10 欄除形狀幾何外尚含漸層 `stop_color`/`stop_opacity`，故改名 `SvgNonInherited` 對齊 `RareInherited`/`RareNonInherited`），徹底移除 `SvgStyle::inherit` 的 `Arc::new([])` 分配與比對 | 改動小（僅 SVG 非繼承 10 欄位讀寫點 < 60 處），零風險直接砍掉 `PartialEq` ~1.8 ms 大半與純 HTML 元素每次 `cascade_start` 的無謂 heap 配置，且讓第 3 段 partial hit 可直接 `Arc::clone` SVG 非繼承群組 | **Blink** 拆 `StyleSVGData`（`SVGInherited` / `SVGRare`）並以 `DataRef::operator==` 先比指標；**Stylo** 拆 `InheritedSVG` / `SVG` 並以 `Arc::ptr_eq` 短路；**WebKit** 拆 `SVGRenderStyle` 的 `inherited` / `nonInherited`（`DataRef` 指標短路）；**Ladybird** `StyleGroups` 以指標短路並分離繼承群組 |
| **1A-b** | 只手寫 `ComputedStyle::PartialEq` 短路，保留單一 `SvgStyle` 並只修 `SvgStyle::inherit` 的 `Arc::new([])` | 改動更小，但每次 SVG 元素改幾何（如 `x`/`y`/`d`）仍需複製整個 216 B 結構且無法在 partial hit 單獨複製 SVG 非繼承群組 | 仍落後四大瀏覽器，且第 3 段 partial hit 時 `SvgStyle` 無法靠群組指標直接複製非繼承部分 |

#### 選項 1B-1：`style`／`dom` 的走樹早退與旗標修正（已確認採 **1B-1a**）

| 選項 | 做法 | 優缺點與成本 | 四大瀏覽器對照 |
| --- | --- | --- | --- |
| **1B-1a（採用）** | (1) `Walk::element` 開頭對完全乾淨兄弟加 O(1) 早退（免 `invalidate`、免 `Arc::clone`、免 `clear_style_flags`，並以 `Cx::animations_moved_on` 只讀檢查動畫推進；因 `Walk::viewport_used` 由 `StyleEngine::viewport_used` 承接且移除回歸必帶髒旗標或 `Mode::Subtree`，兩項提昇為 `debug_assert!`）；(2) 移除只寫不讀的 `StyleFlags::CHILDREN_ATTRIBUTES_CHANGED`，將其 bit 3 重用為 `StyleFlags::EMPTY_CHANGED`；(3) 文字 `data_changed` 僅在長度於 `0` 與 `> 0` 切換時標 `EMPTY_CHANGED`（只影響 `:empty` 與 `:empty` 兄弟集，不觸發 `:nth-child` 的 `structural` 全子元素重算）；(4) `FormState::seen` 擴為 `u32` 並增 `LINK_COLORS_SEEN` 供 `hints::text_link_colors` 早退（debug build 交叉斷言），同時將 `form_inserted`/`form_removed` 守衛收窄為 `FORM_SUBTREE_SEEN \| PICTURES_SEEN` | 改動集中且小，直擊 `Walk::children` 4.2 ms clean 兄弟開銷與文字更新誤重算，各項皆配單元測試與 debug 斷言守衛 | **Blink** 跳過無 dirty bit 兄弟、文字節點僅透過 `AffectedByEmpty` 觸發 `:empty`、`HTMLBodyElement` 寫入時推送 `TextLinkColors`；**Stylo** 直接跳過無 dirty bit 兄弟；**WebKit** 同 Blink 分離 `:empty` 與 child index；**Ladybird** 僅遍歷髒節點 |
| **1B-1b** | 只做 (1) `Walk::element` 早退與 (2) 刪廢棄旗標，不動文字 `data_changed` 與 `text_link_colors` | 改動更小，但保留文字更新誤重算 `:nth-child` 子元素與每次非 noop 重掃 `<body>` 的浪費 | 落後四大瀏覽器對文字節點與 `TextLinkColors` 的處理 |

#### 選項 1B-2：`renderer` 單鏈 flush 與 `BoxTree::update` 早退（已確認採 **1B-2a**）

| 選項 | 做法 | 優缺點與成本 | 四大瀏覽器對照 |
| --- | --- | --- | --- |
| **1B-2a（採用）** | (1) `FrameView` 新增 `update_style_and_layout_for(document)` 並於 `FrameLayout` 增 `update_style_and_layout_for_selected`（`ApiCx::with_layout` 走單鏈更新，僅沿「頂層 → … → 目標 frame」祖先鏈更新、跳過無關兄弟與子孫 iframe；跨 frame hit test 與座標換算改走 `ApiCx::with_all_layout`、`paint()`／`begin_main_frame()` 維持全樹）；(2) `FrameView::update_style_and_layout_only` 在 `LayoutTreeFlags::CLEAN` 時於 release 跳過 `BoxTree::update`（debug build 仍執行並斷言回傳空更新）。**不改動 `dom_api` 的 `clientWidth`／`Element.scrollTop` flush 語意**（實測非 noop 次數與 Chrome 一致，維持規範與 CSS 轉場測試相容） | 改動小、100% 符合規範不破 WPT，立刻消掉 Speedometer 子 iframe 查詢時對無關 frame 與乾淨頂層 document 的大量重複 `BoxTree::update` 開銷 | **Blink** `Document::UpdateStyleAndLayoutTreeForNode` 只沿父 frame 鏈更新、clean 即 O(1) 返回；**Stylo** `FlushPendingNotifications` 只沿 parent document 鏈更新；**WebKit** `updateLayoutIgnorePendingStylesheets` 僅沿 owner frame 鏈更新；**Ladybird** 僅更新目標 navigable 鏈 |
| **1B-2b** | 不動 `renderer` 與 `BoxTree::update`，第 1 段只做 `1A-a` + `1B-1a` | 零跨 crate 改動，但子 iframe 查詢時仍重跑無關子 frame 與乾淨頂層的 `BoxTree::update` | 仍保留不必要的跨 frame flush 浪費 |

---

### 第 2 段：`ComputedStyle` 分組重構

改動模組：`crates/computed_style/src/lib.rs`、`crates/computed_style/src/variables.rs`、`crates/css/src/properties.rs`、`crates/css/src/computed.rs`、`crates/css/src/interpolate.rs`、`crates/style_resolver/src/cascade.rs`、`crates/style_resolver/src/theme.rs`、`crates/style/src/lib.rs`、`crates/layout/src/`、`crates/paint/src/`、`crates/dom_api/src/`、`crates/renderer/src/`。

#### 選項 2A：`ComputedStyle` 分組粒度與頂層保留策略

| 選項 | 做法 | 估算本體大小與改動點 | 優缺點 | 四大瀏覽器對照 |
| --- | --- | --- | --- | --- |
| **2A-a（採用，Blink 務實分組）** | 保留最高頻核心於頂層（`display`/`original_display`/`position`/`float`/`clear`/`overflow_*`/`unicode_bidi`/`text_overflow`/`appearance`/`effective_appearance`/`table_layout`/`has_viewport_units`/`explicit_inheritance` 與常用 paint 純量 `background_color`/`opacity`/`text_decoration_line` 約 28 B，核心繼承純量 `color`/`line_height`/`text_*`/`visibility`/`pointer_events`/wheel 約 20 B，以及將 `StyleVariables` 的 `len`/`hash` 收進 `Option<Arc<...>>` 由 24 B 壓為 8 B）；其餘外移為 6 個 `Arc` 群組：**`BoxData`**（`box_sizing`/`width`/`height`/`min-*`/`max-*`/`vertical_align`/`z_index`/`effective_z_index`）、**`SurroundData`**（`margin`/`padding`/`inset`）、**`BorderData`**（`border_width`/`border_style`/`border_color`，配 `INITIAL`/`CASCADE_START` 雙單例免 `finish` 分配）、**`FlexData`**（`flex_*`/`order`/`justify_*`/`align_*`/`*_gap`）、**`Arc<Transitions>`**（80 B → 8 B，砍掉每次 `initial()` 5 次 refcount）與輕量 **`EffectsData`**（`transform`/`transform_origin`/`transform_box`/`box_shadow`，避免 `transform` 與動畫複製 `RareNonInherited`）；`outline_*` 併入 `RareNonInherited`、繼承表格／清單 4 個 1-byte enum 併入 `RareInherited`。同步重寫 `layout::StyleDifference::between` 改為零 clone／零配置之群組 `Arc::ptr_eq` 比對 | 本體 **592 B → 152 B**（−74.3%）；`cascade_start` 原子 refcount 砍半以上且無 `BorderData` 臨時分配；熱度最高的 `display`/`color`/`line_height` 維持零間接存取 | 寫入頻率相近的屬性同組（改 `padding` 不拖累 `flex`/`border`，`transform` 動畫不拖累 `RareNonInherited`）；高頻小純量內聯亦壓低下一份多核 RFC 下的原子 refcount 爭用 | **Blink** `ComputedStyleBase`（核心欄位內聯於本體＋`SurroundData`/`BoxData`/`FlexibleBoxData`/`StyleTransformData` 等 `DataRef` 群組）；**WebKit** `RenderStyle` 同採核心位元內聯＋`StyleBoxData`/`StyleSurroundData`/`StyleTransformData`；**Stylo** 拆 ~25 組 `Arc`（全外移）；**Ladybird** CoW `StyleGroups`（全外移，含 `GroupCache`） |
| **2A-b（Stylo / Ladybird 全外移極致分組）** | 將全部 73 欄位（含 `display`、`color`、`line_height`、`position`）拆成 ~15–20 個 `Arc` 群組，本體只剩群組指標（~120–160 B） | 本體 ~136 B；總改動 **~837 處**（含 `display` 118 處、`color`/`line_height` 97 處） | 繼承與非繼承群組 100% 指標化、對 `GroupCache` 最純粹；但 `display`/`color`/`line_height` 在 layout/paint 幾乎每個節點都讀，多一層指標解參照且本體大小與 2A-a 幾乎相同（因為多了更多 8 B 指標），反增改動量近一倍 | **Stylo**（~25 個 `Arc` style struct）與 **Ladybird**（全群組 `StyleGroups`） |
| **2A-c（極小改動：只外移 `Transitions` + `Surround` + `box_shadow`/`transform`）** | 僅把最大的 3 塊（256 B）移出，保留 `BoxSizing`/`Border`/`Flex`/`Outline` 在本體 | 本體 592 B → ~344 B；改動 ~133 處 | 改動小，但 `ComputedStyle` 仍逾 340 B，對第 3 段 partial hit 與下一份多核 RFC 的效益打折 | 介於舊 Blink 與現代 Blink 之間 |

#### 選項 2B：群組欄位存取介面風格

| 選項 | 做法 | 優缺點 | 四大瀏覽器對照 |
| --- | --- | --- | --- |
| **2B-a（採用）** | 沿用 machopo 現有慣例（如 `style.rare.x` / `style.rare_mut()`、`style.font.size` / `style.font_mut()`），以具名 `pub` `Arc<Group>` 欄位＋`*_mut()` CoW helper 存取 | 與現有 6 個群組完全一致、無巨集／codegen 魔法、型別與借用一目了然，未來調整群組由編譯器精確標出每一處 | **Stylo** `style.get_box()` / `mutate_box()`；**Ladybird** 具名 group accessor；**Blink** 以 Python codegen 產生數百個 getter/setter（對純 Rust 專案維護成本過高）；**WebKit** 手寫 wrapper getter/setter |
| **2B-b** | 為每個屬性在 `ComputedStyle` 上加上 getter 方法（`style.width()`、`style.margin()`）隱藏底層分組 | 未來再搬群組不必改呼叫端；但需維護上百個 boilerplate getter 且與現有 `style.rare.*`/`style.font.*` 風格不一致 | **Blink** / **WebKit**（C++ 用宏或 codegen 產生） |

---

### 第 3 段：雙表 `MatchedPropertiesCache` partial hit（與 `GroupCache` 評估）

改動模組：`crates/css/src/property_set.rs`、`crates/css/src/values.rs`、`crates/css/src/properties.rs`、`crates/style_resolver/src/cascade.rs`、`crates/style/src/lib.rs`。

#### 選項 3A：`MatchedPropertiesCache` 鍵值與 partial hit 策略

由靜態稽核（`details.md` 的「Partial Hit 相依條件完整證明」）確認：machopo 目前只有 `Em`、`Rem`、`Viewport` 三種相對單位，`currentcolor` 不在 cascade 期間解析（僅 `applied_text_decorations` 屬繼承群組），`CssPropertyValueSet::flags` 尚餘 3 個免費位元。非繼承群組可合法複製的充要條件為：
1. `!entry.has_non_inherited_em() || style.font.size == entry.style.font.size`（同時覆蓋 `SearchFieldCancelButton` 依 `font.size` 調整的寬高）；
2. `!entry.has_flow_relative || style.writing_direction() == entry.style.writing_direction()`；
3. `!entry.has_non_inherited_var() || parent.variables == entry.parent.variables`；
4. `position.pseudo != Some(PseudoId::Marker) || parent.rare_inherited.list_style_position == entry.parent.rare_inherited.list_style_position`。

| 選項 | 做法 | 優缺點與成本 | 四大瀏覽器對照 |
| --- | --- | --- | --- |
| **3A-a1（單表每規則 1 格）** | 將 `MatchedPropertiesCache` 雜湊改為**不含 `parent`** 的 `(blocks, position, root_font_size)`，每組規則只留 1 筆 entry；同鍵時比對 `same_inherited` 決定 full hit 或 partial hit | 單表省記憶體且不跑 `hash_inherited_summary`；但同一規則在 2 種以上父樣式間交替時會互相覆蓋，把原本 ~1 ns 的 full hit 打回 ~30 ns＋heap 配置的 partial hit | **Blink** `MatchedPropertiesCache`（單表每 key 1 筆）；**WebKit** `MatchedDeclarationsCache`（同 Blink 單表） |
| **3A-a2（單表同規則多格）** | 單表無 parent 鍵，但在同 bucket 內允許同規則佔多格（限佔 ≤ 2 格或升 8-way）以共存多父 full hit | 2 父內不抖動，但 3–10 種以上父樣式仍降級成 partial hit，或把同 bucket 碰撞的其他規則擠掉（升 8-way 則喪失 1 cache line 優勢） | Blink／WebKit 單表多格變體 |
| **3A-b（採用，主副雙表＋前綴複用雜湊）** | 保留主表 `1024 × 4`（含 `parent` 的 `H_full`，100% 保住現有 4,096 格多父 full hit 零抖動），並新增共用 `Arc<CacheEntry>` 的 `1024 × 2` 副表（不含 `parent` 的 `H_base`，陣列僅 32 KB）。`hashes()` 先算完 `(blocks, position, root_font_size)` 取出 `H_base`，再沿用同一個 `FxHasher` 寫入 `parent.hash_inherited_summary()` 取出 `H_full`（零重複雜湊）；full hit 完全不碰副表，full miss 才查副表觸發 partial hit 並把新樣式回填主表（同父下一個兄弟立即 full hit），且 2-way 副表可同時保留兩個不同字級版本供 `em` 規則命中 | 零退化保住全部既有 full hit、前綴複用幾乎免雜湊成本、共用 `Arc<CacheEntry>` 不重複複製 `blocks`；僅雙 miss 冷元素多摸一條 32 B cache line（相較完整 cascade < 2%） | 結合 **Ladybird**（含 parent 零抖動 full hit）＋ **Stylo**（`RuleCache` 獨立依規則鏈存非繼承範本、依 font-size 分存）＋ **Blink / WebKit** partial hit |

#### 選項 3B：群組級去重 `GroupCache`（Ladybird 路線）

| 選項 | 做法 | 優缺點與成本 | 四大瀏覽器對照 |
| --- | --- | --- | --- |
| **3B-a** | 在 `StyleEngine` 上為高重複率非繼承群組維護固定容量組相聯 `GroupCache`，cascade 後針對異動群組 intern 去重 | 對 inline `style`（MPC 跳過）與不同規則同結果群組可減少駐留記憶體並提高 `Arc::ptr_eq`；但在無 stack `StyleBuilder` 下命中仍已做臨時 `Arc::make_mut`＋drop 且每個 MPC miss 須付雜湊與查表成本 | **Ladybird** `GroupCache`（因無 Blink 式 partial hit 且於配置前 intern） |
| **3B-b（採用）** | 第 3 段先不做 `GroupCache`，專注落地 `3A-b` 並實測驗證，視取樣結果決定後續是否需要 | 對齊三家主流引擎、零額外雜湊開銷與維護複雜度，優先收下 `3A-b` 與第 4 段 SVG hints 的高確定性收益 | **Blink** / **WebKit** / **Stylo**（三家均不做通用群組 hash intern） |

---

### 第 4 段：SVG Presentation Hints 深度優化（針對 `5.04 ms/iter`）

改動模組：`crates/css/src/properties.rs`、`crates/css/src/property_set.rs`、`crates/css/src/values.rs`、`crates/css/src/css_url_data.rs`、`crates/css/src/border_image.rs`、`crates/css/src/masking.rs`、`crates/css/src/serialize.rs`、`crates/css/src/canvas.rs`、`crates/css/src/background.rs`、`crates/css/src/svg.rs`、`crates/computed_style/src/path_data.rs`、`crates/style_resolver/src/hints.rs`、`crates/style_resolver/src/lib.rs`、`crates/style/src/hints.rs`、`crates/style/src/lib.rs`、`crates/dom/src/style.rs`、`crates/dom/src/directionality.rs`、`crates/dom/src/lib.rs`。

#### 選項 4A：`Declaration` 瘦身、SVG 快路徑與快取修復

| 選項 | 做法 | 優缺點與成本 | 四大瀏覽器對照 |
| --- | --- | --- | --- |
| **4A-a（採用，全套根治）** | (1) 壓縮 `LengthUnit`（將 16 種 viewport 單位由 `&'static str` 改為 1-byte enum、`Length`/`LengthPercentage` 減半）、封裝 `CssUrlData` 為 8 B、以 1-byte `NamedColor` 壓縮 `SpecifiedColor` 至 5 B `Copy` 並將 `Value::BorderImageWidth`/`BorderImageOutset`/`BorderImageSlice`/`Clip`/`TransformOrigin`/`ObjectPosition`/`TrackList`/`CornerRadius` 等大變體裝箱，將 `Value`／`Declaration`／`PropertyValue` 由 136／144／152 B 壓至 24／32／40 B；(2) 為無單位 SVG 長度／數值／顏色／關鍵字屬性新增純 ASCII 快速解析路徑，徹底消除「先開必敗 `cssparser` → `format!`/`Vec`/`join` → 重開第二次 `cssparser`」；(3) 以 `NameId` 直接派發 SVG presentation 屬性並跳過非 presentation 屬性讀值，將 `PresentationAttributeCache` 改為固定組相聯防全清洗爆，新增帶 2-sighting 過濾之整元素 `Arc<CssPropertyValueSet>` 快取（直接以 `DomString` 為鍵免複製、命中 MPC `Arc::ptr_eq`）；(4) 以 `Node::more` 剩餘 bit (`PRESENTATION_VALID`) 真正啟用並維護 `ElementStyle::presentation`（屬性變更、`directionality` 翻轉、`moved` 與 HTML `<td>`/`<th>` 正確作廢，debug build 交叉斷言）；(5) `<path d>` 單趟直接輸出絕對化 `Arc<[PathSegment]>`（`Value::AbsolutePath` 免 `apply` 二次配置）並對長 `d` 跳過全文 `digest` 與快取污染；(6) `Walk::cascade` 直接依 `CascadePriority` 有序插入 hints 免複製排序 | 直接對症下藥解決 `details.md` 盤點的全部 8 項根因；`Value` 瘦身同時加速全站 CSS 解析、`CSSPropertySetterGetter` 與所有 cascade；所有快路徑與快取皆於 debug build 交叉核對完整路徑 | **Blink** `PresentationAttributeCache`（整元素 `MutableCSSPropertyValueSet` 快取＋`Element::EnsurePresentationAttributeStyle` 真的重用＋`CSSParserFastPaths` 直接解析簡單數值／顏色）；**WebKit** `PresentationAttributeCache` 整元素快取＋快速數值解析；**Stylo** 元素快取映射宣告＋內建 fast-path SVG attr 解析；**Ladybird** 直接轉型為預解析值＋元素快取免大宣告中介 |
| **4A-b（整元素快取＋刪除 `ElementStyle::presentation`）** | 做上述 (1)(2)(3)(5)(6) 與整元素快取，但刪除 `ElementStyle::presentation`（幫每個 `ElementData` 省回 16 B） | `ElementData` 省 16 B 且省去元素級作廢不變式；但既有帶長 `<path d>` 或唯一座標的 SVG 在 hover／class／父樣式變更重算時仍須重跑快速解析 | 介於 Blink 與無狀態重建之間（四大瀏覽器實務上皆保留元素級快取） |
| **4A-c（極簡：不加整元素快取＋刪除 `ElementStyle::presentation`）** | 做上述 (1)(2)(5)(6) 與改良單屬性快取，不加整元素快取並刪除 `ElementStyle::presentation` | 實作最簡、`ElementData` 省 16 B；但新建重複 SVG 仍逐個配置 `Arc<CssPropertyValueSet>` 且 MPC 無法 `Arc::ptr_eq` 短路 | 精簡過渡版，四家主力瀏覽器皆未採此低配 |

---

### 測試

- **既有回歸測試**：`cargo test -p computed_style -p css -p style_resolver -p style -p layout -p paint -p dom -p dom_api -p renderer`，以及相關 WPT（`css/css-variables`、`css/css-values`、`css/css-pseudo`、`css/css-text`、`css/selectors`、`css/cssom-view`、`svg/`）與 reftest。
- **Debug build 全量交叉檢查**：
  - `ComputedStyle::PartialEq` 與 `SvgInherited`/`SvgNonInherited` 拆分：單元測試驗證 `Arc::ptr_eq` 短路、每個群組欄位差異偵測與繼承隔離；
  - `Walk::element` clean 兄弟早退與文字 `data_changed`：debug build 交叉驗證跳過節點重新 cascade 與舊 style 一致；
  - `MatchedPropertiesCache` partial hit：debug build 每次 partial hit 皆重跑完整 `cascade_declarations + adjust` 斷言完全相等（`debug_assert_eq!`）；
  - SVG ASCII 快速解析與 `ElementStyle::presentation` 快取：debug build 交叉比對 `cssparser` 與重新收集結果。
- **Mutation test**：四段各自配備獨立 mutation spec（完成後已依規範刪除並留存於 git 歷史），確認每項新快取、早退條件、大小鎖定與 partial hit 守衛皆由單元／整合測試直接守住。
- **效能驗收**：實作結果、mutation test 與 AC 供電 Speedometer 3.1 各階段及累積對照結果均記於 `progress.md`；仍成立的限制記於 `docs/limitations.md`。

### 分階段

四個階段均已依序確認選項並完成實作與驗證（完整驗收指令與結果見 `progress.md`）：

1. **第 1 段（低風險止血與小重算加速）**：採 **1A-a**、**1B-1a**、**1B-2a**，完成 `PartialEq` 短路、`SvgInherited`/`SvgNonInherited` 拆分、`Walk::element` clean 早退、`StyleFlags::EMPTY_CHANGED` 與文字 `data_changed` 修正、`LINK_COLORS_SEEN` 單調旗標，以及單鏈 `update_style_and_layout_for` 與 `BoxTree::update` `CLEAN` 早退。
2. **第 2 段（`ComputedStyle` 分組重構）**：採 **2A-a**（含 `2A-1a`、`2A-2a`）、**2B-a**，將 `ComputedStyle` 由 592 B 壓至 152 B（`StyleVariables` 24 → 8 B、`BorderData` 雙單例與 `set_group!` 無變動免 `make_mut`），並將 `layout::StyleDifference::between` 重寫為零複製、零配置窮舉比對。
3. **第 3 段（雙表 `MatchedPropertiesCache` partial hit）**：採 **3A-b**、**3B-b**，補上 `CssPropertyValueSet` 3 個預計算旗標、`ComputeContext::em_used` 與分離 `viewport_used`、`ComputedStyle::from_inherited_and_non_inherited`、雙表 `1024 × 4` full ＋ `1024 × 2` partial hit 快取；暫不做 `GroupCache`。
4. **第 4 段（CSS 宣告瘦身與 SVG Presentation Hints 深度優化）**：採 **4A-a**，將 `Value`／`Declaration`／`PropertyValue` 壓至 24／32／40 B（`SpecifiedColor` 5 B `Copy`、1-byte `NamedColor`）、實作單趟 `PathAbsoluter`／`Value::AbsolutePath`、純 ASCII SVG 屬性快路徑、2-way LRU 單屬性快取、per-`StyleEngine` `SvgHintTable`、2-sighting `WholeElementPresentationCache`、`PRESENTATION_VALID` 元素級重用，以及 `Walk::cascade` `partition_point` 有序插入。

## 缺點

- **跨 crate 機械性改動較多**：第 2 段搬移群組欄位觸及 `css`、`layout`、`paint`、`style_resolver`、`style` 等約 430 處讀寫點，雖由編譯器完全把關，但與其他同時修改 `layout`/`paint` 的 branch 合併時較易產生文字衝突。
- **Partial hit 維護成本**：未來新增任何依賴繼承屬性的非繼承 CSS 屬性或相對長度單位（例如 `ex`/`ch`/`lh`、`writing-mode`、`container` 單位）時，必須同步更新 partial hit 的相依檢查條件；現以 debug build 全量重算比對與 `docs/architecture.md` 檢查清單守住。
- **SVG 快速解析與快取條件**：新增 SVG presentation attribute 時須同步對齊快速解析與作廢邏輯，同樣由 debug build 交叉斷言守住。

## 理由和其他做法

- **為什麼先做本份資料模型 RFC，再另開下一份多執行緒 `FlatTree` + `rayon` RFC**（詳見 `details.md` 的「兩份 RFC 切分理由與多執行緒路線對照」）：
  - 本份改動集中在 `computed_style`、`style_resolver`、`layout`、`paint`，與下一份的 `dom`/`style` 執行模型重構完全正交；分兩份可獨立歸因與驗收，不拖成橫跨 7 個 crate 的巨型 branch。
  - 先把 `ComputedStyle` 縮小 74.3%（592 → 152 B）並定型雙表 partial-hit 快取形狀，下一份設計並發 MPC 與 `FlatTree` 輸出層時即可一次到位、零返工。
  - 刻意不在本份對舊 `StyleElement(NodeRef<'gc>)` 大舉擴充 `EasySelector`，留待下一份直接在 `FlatTree` 上實作完整 bytecode matcher，避免寫兩套。

## 先例

完整四大瀏覽器逐項對照見 `details.md` 的「與四大瀏覽器的對照」：

- **Chrome / Blink**：參考 `ComputedStyleBase` 核心內聯＋`DataRef` 分組與指標短路比對、`MatchedPropertiesCache` 單表 full＋partial hit、`Document::UpdateStyleAndLayoutTreeForNode` 單鏈更新，以及整元素 `PresentationAttributeCache`。
- **Firefox / Stylo**：參考 `InheritedSVG`/`SVG` 分離、`Arc::ptr_eq` 短路與走訪直接跳過無 dirty bit 節點；不採用其全欄位 25 組外移與 Rule Tree。
- **Safari / WebKit**：參考 `RenderStyle` 核心內聯＋子群組分層、`MatchedDeclarationsCache` partial hit 與 `Document` 單鏈 layout 更新。
- **Ladybird**：參考 `StyleGroups` 指標短路、含 `parent` 的 full-hit 防抖動思路與避免大宣告中介層的快速 SVG 屬性轉換（其 `GroupCache` 依 3B-b 決定暫不採用）；其 SoA `Projection`、`rayon` 平行化與 `Reasons` 留待下一份 RFC。

## 已決定的事項

1. **2026-12-04（第 1 段 決定 1A 選 1A-a；2026-12-05 命名調整）**：手寫 `ComputedStyle::PartialEq` 與 `Transitions::PartialEq` 為所有 `Arc` 群組與 `Arc<[_]>` 加入 `Arc::ptr_eq` 短路，並將 `SvgStyle` 拆為 `svg: Arc<SvgInherited>`（13 個繼承欄位）與 `svg_non_inherited: Arc<SvgNonInherited>`（10 個非繼承欄位；原擬名 `SvgGeometry`，因與 `gfx::SvgGeometry` 重名且涵蓋 `stop_color`/`stop_opacity`，實作時改名 `SvgNonInherited` 對齊 `RareNonInherited`），徹底消除純 HTML 元素每次 `cascade_start` 的 `Arc::new([])` 堆配置與 216 B 比對，同時替第 3 段 partial hit 鋪平 SVG 非繼承群組複製；不選維持單一 `SvgStyle` 的 1A-b。
2. **2026-12-04（第 1 段 決定 1B-1 選 1B-1a）**：一併實作 `Walk::element` clean 兄弟 O(1) 早退、移除只寫不讀的 `StyleFlags::CHILDREN_ATTRIBUTES_CHANGED`、修正文字節點 `data_changed` 僅於長度在 `0` 與 `> 0` 切換時通知 `:empty`（不觸發 `:nth-child` 的 `structural` 重算）以及 `hints::text_link_colors` 單調旗標早退；不選跳過文字與 `text_link_colors` 的 1B-1b。
3. **2026-12-04（第 1 段 決定 1B-2 選 1B-2a）**：實作單鏈 `FrameView::update_style_and_layout_for(document)`（經 `FrameLayout::update_style_and_layout_for_selected`，僅更新「頂層 → 目標 frame」祖先鏈，跳過無關兄弟與子孫 iframe）與 `BoxTree::update` 的 `LayoutTreeFlags::CLEAN` O(1) 早退（附 debug 斷言），並撤回原草稿對 `dom_api` `clientWidth`/`Element.scrollTop` 跳過 flush 的提議（核對 Chrome 實測非 noop 次數後確認 Chrome 同樣 flush，維持規範與 CSS 轉場測試相容）；不選保留全樹 flush 的 1B-2b。
4. **2026-12-05（第 2 段 決定 2A 選 2A-a、2A-1a、2A-2a）**：採核心內聯＋分組 `Arc`（對齊 Blink/WebKit，避免無 Rule Tree 下的 `display`/`color` 每次寫入 heap 分配與多核 refcount 爭用），將 `z_index`/`effective_z_index` 併入 `BoxData`、將 `StyleVariables` 的 `len`/`hash` 收進 `Option<Arc<...>>`（24 B → 8 B）、`BorderData` 配雙單例避免 `cascade_start`/`finish` 分配、`outline_*` 併入 `RareNonInherited`（對齊 Blink/WebKit，且 `outline_width` 初始值已是 `3.0` 不觸發複製）、獨立輕量 `EffectsData` 收 `transform`/`transform_origin`/`transform_box`/`box_shadow`（保護 `transform` 動畫免複製 904 B `RareNonInherited`），並將 `layout::StyleDifference::between` 重寫為零 clone／零配置比對；不選全外移的 2A-b、小改動的 2A-c、把 `outline_*` 放進 `BorderData` 的 2A-1b/c 或把 `transform` 塞進 `RareNonInherited` 的 2A-2b。
5. **2026-12-05（第 2 段 決定 2B 選 2B-a）**：沿用既有的具名 `pub Arc<Group>` 欄位＋`*_mut()` CoW helper（`box_data`/`surround`/`border`/`flex`/`transitions`/`effects`），與既有 6 個群組保持一致；不選新增上百個 boilerplate getter 的 2B-b。
6. **2026-12-05（第 3 段 決定 3A 選 3A-b）**：採主副雙表＋前綴複用雜湊＋共用 `Arc<CacheEntry>`（主表維持 `1024 × 4` 用 `H_full` 100% 保住多父 full hit 零抖動、副表 `1024 × 2` 用 `H_base` 僅 32 KB 於 full miss 時提供 non-inherited partial hit 並立即回填主表，且以 `CssPropertyValueSet` 3 個剩餘 bit 預計算 `has_inherited`／`has_non_inherited_var`、`ComputeContext` 追蹤非繼承 `em` 與 `viewport`）；不選會把既有跨父 full hit 降級或引發同桶競爭的單表 3A-a1／3A-a2。
7. **2026-12-05（第 3 段 決定 3B 選 3B-b）**：暫不做跨元素 `GroupCache`（對齊 Blink／WebKit／Stylo，避免在無 stack `StyleBuilder` 下付出臨時配置與雜湊成本），先專注完成 `3A-b` 並以實測驗證；不選先做實驗性 `GroupCache` 的 3B-a。
8. **2026-12-05（第 4 段 決定 4A 選 4A-a）**：全套落地 SVG Presentation Hints 深度優化——瘦身 `Value`／`Declaration`（`LengthUnit` 1-byte enum、`CssUrlData` 8 B 與大變體裝箱）、純 ASCII SVG 數值／長度／顏色／關鍵字快路徑、`NameId` 直接派發＋固定組相聯單屬性快取＋2-sighting 過濾之整元素 `Arc<CssPropertyValueSet>` 快取（命中 MPC `Arc::ptr_eq`）、以 `Node::more` 的 `PRESENTATION_VALID` 真正啟用並維護 `ElementStyle::presentation`（對齊 Blink／WebKit，守住長 `<path d>` 與互動圖表重算）、`<path d>` 單趟直接輸出絕對化 `Arc<[PathSegment]>` 並跳過長 `d` 雜湊／快取污染，以及 `Walk::cascade` 有序插入 hints 免排序；不選刪除 `ElementStyle::presentation` 的 4A-b／4A-c。

## 待決定

無。

## 之後的可能

- **平行 Style 引擎（下一份主軸 RFC）**：導入 StyleBench 等大樹基準，解耦 Invalidation 與 Matching/Cascade、讓 `RuleIndex`/`dom::names` 具備 `Sync` 快照、在 `FlatTree` 上實作純 safe Rust 完整 bytecode matcher 與 `rayon` 多核平行化（先按需大批次 `FlatTree`，視實測升級為 Lazy-Sync 持久 SoA + Ladybird 風格規則級增量 `Reasons`）。
- **`ComputedStyle::hash_inherited_summary` 納入 `variables` 雜湊**：若實測發現大量僅差 custom properties 的父元素在 MPC 產生碰撞，可再補入。
- **`:has()` 精細 invalidation**：若後續實測確認實際網頁或套件因 `:has()` 觸發 `force = true` 整份重算，另行開項實作對齊 Blink 的 `:has()` invalidation set。
