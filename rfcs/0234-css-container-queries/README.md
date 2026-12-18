# RFC 0234：CSS Container Queries（尺寸容器查詢、`cq*` 單位與交錯式 Style／Layout）

- 開始日期：2026-12-18
- 完成日期：2026-12-18
- 狀態：✅ 已完成：2026-12-18（分 3 階段於 macOS Apple Silicon 全部完成，驗收與突變測試結果見 `progress.md`，剩餘限制見 `docs/limitations.md`）
- 細節：無（主要設計比較與架構皆收錄於本檔）

## 摘要

實作 CSS Conditional Rules Module Level 5 的尺寸容器查詢（Size Container Queries）完整核心，涵蓋 `container-type`（`normal | size | inline-size`）、`container-name`、`container` shorthand、`@container` 規則與 `CSSContainerRule` CSSOM、六個容器相對長度單位（`cqw`、`cqh`、`cqi`、`cqb`、`cqmin`、`cqmax`，支援計算表達式樹與動畫），以及 Blink 風格的**單趟真交錯（Interleaved）Style／Layout** 管線。核心方向為純 safe Rust、零新增 `unsafe`、零新增外部 crate、零新增 `GcObject` 型別、`dom_wasm` WIT 零擴張、不動 `taffy` fork、不增加 `layout → style` 依賴邊、守住 `ComputedStyle <= 176 B` 與 `ActiveRule == 16 B`，並對未使用容器查詢的頁面維持零額外開銷。

## 動機

現代網頁元件設計與 CSS 框架已廣泛以 `@container` 與 `cqi`/`cqw` 取代全域 `@media` 斷點，讓卡片、側欄、嵌入式小工具與設計系統元件依自身所處容器的實際排版尺寸調整版面。現況下 machopo 尚未支援容器查詢，造成兩類問題：

1. **相容性缺口**：使用 `@container` 與 `cqw`/`cqi` 的網站與元件庫無法依容器尺寸套用對應樣式，且相關規則被 parser 直接丟棄；`CSS.supports("container-type: size")` 回傳 `false`。
2. **管線能力缺口**：machopo 目前的 `FrameView::update_style_and_layout_only` 採嚴格循序「先完整 Style、再完整 Layout」，缺乏排版期間同步回呼 Style 重算容器子樹的交錯能力，也尚未在 `getComputedStyle()` 中依容器相依性條件升級為排版。

同時，本專案先前已補齊大部分關鍵前置底座：

- `computed_style::Contain` 與 `layout` 已完整實作 `inline-size`／`size`／`layout`／`style` containment（含 `contain-intrinsic-{width,height}`、`empty_grid_size` 與 table-part 資格過濾）。
- RFC 0232 已落地 `CalcExpression` 計算表達式樹與全部 10 個字型相對單位（`ex`/`cap`/`ch`/`ic`/`lh` 及根變體）與 `css::FontMetricsProvider`，可直接銜接 `cq*` 單位進入 `min()`/`max()`/`clamp()` 及 `@container` 條件內的容器字型長度求解。
- `css::media` 已具完整的 Media Queries 4 三值邏輯、range syntax 與 `<general-enclosed>` 骨架；`dom_api` 已有 `CSSConditionRule` 與 `CSSGroupingRule` 階層。

### 目標

- 支援 `container-type`（`normal | size | inline-size`）、`container-name`（`none | <custom-ident>+`）與 `container` shorthand，並正確套用隱含 containment 語意。
- 支援 `@container` 規則（含單一與逗號分隔多條件、具名／匿名／純名稱存在性查詢、size features `width`/`height`/`inline-size`/`block-size`/`aspect-ratio`/`orientation`、range syntax、`not`/`and`/`or` 三值邏輯、`<general-enclosed>`、`calc()`／數學函式與字型／視口單位、與 `@media`/`@supports`/`@layer` 及 CSS Nesting 任意巢狀）。
- 僅對 JS 暴露 `CSSContainerRule : CSSConditionRule`（`containerName`、`containerQuery`、`conditions`），重用既有 `dom::CssRule` GC 型別。
- 支援六個容器相對長度單位（`cqw`、`cqh`、`cqi`、`cqb`、`cqmin`、`cqmax`），涵蓋計算表達式樹、`<color>` 通道內 `calc()`、`@keyframes` 與 CSS transition／animation。
- 建立單趟交錯 Style／Layout 管線與每容器 `ContainerQueryEvaluator` 條件結果快取，兼顧任意巢狀深度單趟完成、非跨越斷點縮放零子樹重算、單一 style change event（不誤觸 transition）與跨 Shadow DOM flat-tree 查找。
- 納管 WPT `css/css-conditional/container-queries/` 穩定通過測試並補齊 `about:demo` 與自動化情境。

### 明確不在範圍內

- **Style container queries（`style(...)`）**：現行 WPT `style()` 測試大量仰賴尚未實作的 `@property` 型別化自訂屬性與 CSS Values 5 `attr()` 範圍比較；本 RFC 將 `style(...)` 依規範作為 `<general-enclosed>` 保留原文大小寫（使 WPT `assert_implements_style_container_queries()` 正確辨識未支援），留待 `@property` 落地後另開 RFC。
- **Scroll-state container queries（`container-type: scroll-state`、`scroll-state(...)`）**：屬於較新的捲動狀態查詢擴充，延後至後續 RFC。
- **垂直書寫模式（`writing-mode: vertical-*`）**：machopo 目前尚未實作 `writing-mode`，容器邏輯軸固定對映 `horizontal-tb`（`inline-size` ＝ `width`、`block-size` ＝ `height`、`cqi` ＝ `cqw`、`cqb` ＝ `cqh`）；資料結構與求值介面會以邏輯／實體軸分開命名，供日後 `writing-mode` RFC 直接接上。
- **`::part()` 與尚未實作之選擇器／`@import`**：與容器查詢正交，維持既有行為。
- **`dom_wasm` WIT 擴張**：與其他 CSSOM 規則介面一致，僅對 JS 暴露。

### 本 RFC 解決的 `docs/limitations.md` 限制

完成時已同步更新 `docs/limitations.md`：

- 「Parser 和載入」：移除 `@container` 丟棄限制，補齊尺寸容器查詢（含 `cq*` 單位與 CSS Nesting 巢狀 `@container`）現況及剩餘限制（`style()`、`scroll-state()`、垂直 `writing-mode`、`@container` prelude 內 `var()`）。
- 「Style」：移除「長度沒有 container 的單位」，更新 `<color>` 通道內 `calc()` 對 `cqw` 的支援、stylesheet CSSOM 的 `CSSContainerRule` 清單，並移除子 iframe `getAnimations()` 不先 layout 父 document 的舊限制。
- 「Layout」與「自動化和除錯」：更新 `contain` 的 `container-type` 隱含 containment 行為，移除 DevTools 對 `@container` 的丟棄描述。

## 設計概要

完成後，網頁作者與測試可直接使用標準尺寸容器查詢與容器相對單位：

```css
.card-host {
  container: card / inline-size;
}

@container card (inline-size >= 400px) {
  .card {
    display: grid;
    grid-template-columns: 1fr 2fr;
    gap: clamp(8px, 3cqi, 24px);
  }
}

@container (width > 30em) and (aspect-ratio > 1 / 1) {
  .badge {
    font-size: 4cqw;
  }
}
```

從行為面看：

1. **隱含 Containment**：依 CSS Conditional 5（CSSWG #10544）與釘選 WPT，設了 `container-type: inline-size` 的元素自動套用 `inline-size` 與 `style` containment 並建立獨立 formatting context（BFC）；設了 `container-type: size` 的元素自動套用 `size` 與 `style` containment 並建立獨立 formatting context。不套用完整 `layout` containment（因此 `position: absolute`/`fixed`、baseline 與可捲動溢出可正常穿透容器）。`getComputedStyle(el).contain` 仍回傳作者所設的值（預設 `"none"`）。
2. **容器挑選規則**：
   - `@container` 沿 flat tree 往上找最近的容器（符合可選名稱與查詢所需軸向）；若該容器沒有合格的 size-contained principal box（如 `display: none`、`display: contents`、`display: inline`、table row/cell），查詢條件求值為 `unknown`（不跳過往外找）。
   - `cqw`/`cqh`/`cqi`/`cqb`/`cqmin`/`cqmax` 則各軸獨立沿 flat tree 往上找最近的**合格**尺寸容器（跳過無 principal box 或未封閉該軸的容器），若均無則回退為視口尺寸。
   - 偽元素 `::before`、`::after`、`::marker` 以其 originating element 作為起點候選容器（因此容器自身的 `::before` 可查詢該容器本身）。
   - 依現行 CSSWG 決議與釘選 WPT，`container-name` 非 tree-scoped，可跨 Shadow DOM 邊界配對。
3. **動態回應與 `getComputedStyle`**：當容器寬高改變（視窗縮放、父層改寬、flex／grid 分配改變、DOM 異動或 `container-type`／`container-name` 變更）時，下一幀或腳本讀取 `getComputedStyle()` 時會同步反映最新容器查詢結果與 `cq*` 計算長度，且在同一輪樣式變更事件內僅計算一次最終樣式，不會觸發錯誤的 CSS transition。

## 詳細設計

### 1. 資料結構與記憶體預算（`computed_style`、`css`）

- **`computed_style`**（`crates/computed_style/src/lib.rs`）：
  - 新增 `ContainerType`（`#[repr(u8)]`: `Normal = 0`, `InlineSize = 1`, `Size = 2`，`size_of == 1`），提供 `implied_contain(self) -> Contain`（依 CSSWG #10544：`Normal => NONE`、`InlineSize => INLINE_SIZE | STYLE`、`Size => SIZE | STYLE`；獨立 formatting context 於 `layout::box_style` 比照 `Display::FlowRoot` 設 `taffy::Contain::PAINT`，不套用完整 `Contain::LAYOUT`，使 `no-layout-containment-{abspos,fixedpos,baseline,scroll}` 與 `container-type-containment` 皆成立）與 `is_size_container(self) -> bool`。
  - 新增 `ContainerName`（`None` 或 `Names(Arc<[Arc<str>]>)`），置於 `RareNonInherited` 內，與 `container_type: ContainerType` 並列。因 `RareNonInherited` 置於 `Arc` 後方，`ComputedStyle` 本體維持 `<= 176 B` 不變，未設容器屬性的元素零額外配置。
  - 新增 `ComputedStyle::effective_contain(&self) -> Contain` 回傳 `self.rare.contain.union(self.rare.container_type.implied_contain())`。全 workspace 讀取實際套用 containment 的位置（`ComputedStyle::creates_stacking_context`、`layout::applied_containment`、`layout::applies_any_containment`、`layout::counters`、`layout::list_items`、`layout::replaced`）改讀 `effective_contain()`；序列化 `contain` 屬性則維持讀取 `style.rare.contain`。
  - 於既有 `UnitFlags(u8)`（目前使用 bit 0–2）新增 bit 3：`pub const CONTAINER_UNITS: Self = Self(1 << 3)`，零位元組膨脹。
- **`css`**（`crates/css/src/`）：
  - 新增屬性 `LonghandId::ContainerType`、`LonghandId::ContainerName` 與 shorthand `container`（語法 `<container-name> [ / <container-type> ]?`，保留字如 `none`/`and`/`not`/`or`/`default` 與 CSS-wide 關鍵字依規範拒絕）。納入 `all` shorthand、`css::interpolate` 離散插值與 `layout::rare_layout_equal`。
  - 於 `LengthUnit` 新增 `Cqw`、`Cqh`、`Cqi`、`Cqb`、`Cqmin`、`Cqmax`（目前 36 變體 → 42 變體，維持 `size_of::<LengthUnit>() == 1`、`Value <= 24 B`）。擴充 `ComputeContext` 帶入 `container_sizes: ContainerUnitSizes`（含 `inline: f32`、`block: f32` 及已使用軸追蹤旗標，預設回退視口尺寸）與 `used_container_units: Cell<ContainerUnitAxes>`；`CalcExpression` 既有的 `LengthUnit` 求值路徑自動支援 `min()`/`max()`/`clamp()` 與 `<color>` 通道內 `calc()`。
  - 於 `crates/css/src/` 新增 `container` 模組（對照 Blink `ContainerQuery`／`ContainerSelector`／`ContainerQueryParser`），複用 `media.rs` 的三值邏輯與 range comparison 結構：
    - `ContainerQueryList(Vec<ContainerQuery>)`：支援逗號分隔多條件（任一成立即匹配），每項含 `name: Option<Arc<str>>` 與 `condition: Option<ContainerCondition>`（兩者至少其一；無 condition 時為名稱存在性查詢）。
    - `ContainerCondition`：`Not`、`And`、`Or`、`Group`、`SizeFeature(SizeFeature)`、`Unknown(String)`（`<general-enclosed>` 保留原文大小寫，供 `style(...)` 等未來函式平滑退化）。
    - `SizeFeature` 支援 `width`、`height`、`inline-size`、`block-size`、`aspect-ratio`、`orientation`（含 `min-*`/`max-*` 與 range syntax），值支援 `<length>`（含 `calc()`/`min()`/`max()`/`clamp()` 及容器字型／根字型／視口單位）、`<ratio>` 與關鍵字。
    - 依 CSS Conditional 5 與 WPT `at-container-serialization.html` 實作 `to_css()`、`container_name()`、`container_query()` 與 `conditions()` 序列化。
  - 於 `CssRule` 新增 `Container(Arc<ContainerRule>)`；CSS Nesting 支援於 style rule 內部巢狀 `@container`（同 `@media`/`@supports` 展開規則）與 `@container` 內部巢狀 `@container`/`@media`/`@supports`/`@layer`/`CSSNestedDeclarations`。
  - **`RuleSet` 與 `ActiveRule`（維持 16 B）**：
    - `ActiveRule` 利用 `local_layer: u16` 後既有的 2 bytes 結構對齊空位新增 `pub container_query: u16`（`0`＝無 `@container`；`1..=65534`＝`RuleSet::container_queries` 1-based 索引；`u16::MAX` 走稀疏溢位表 `FxHashMap<u32, u32>`），編譯期 `assert!(size_of::<ActiveRule>() == 16)` 不變。
    - `RuleSet` 新增 `container_queries: Vec<ContainerQueryNode>`，每項存 `{ parent: u16, query: Arc<ContainerQueryList> }` 以鏈結共享巢狀 `@container` 前綴。無 `@container` 規則的表 `container_queries` 為空，`RuleIndex::has_container_queries()` 回傳 `false`。
    - `RuleSet` 跨容器縮放保持不可變；`rule_set_invalidation` 展開 `CssRule::Container` 內的子規則，使動態插入／刪除 `@container` 規則精準失效受影響選擇器。

### 2. CSSOM（`dom`、`dom_api`、`dom_js`）

- 於 `dom::RuleKind` 新增 `Container`（重用既有 `dom::CssRule` GC 物件，零新 GC 型別）。
- 於 `crates/dom_api/src/interfaces.rs` 宣告：
  ```webidl
  dictionary CSSContainerCondition {
    required CSSOMString name;
    required CSSOMString query;
  };

  interface CSSContainerRule : CSSConditionRule [type = dom::CssRule] {
    readonly attribute CSSOMString containerName;
    readonly attribute CSSOMString containerQuery;
    readonly attribute FrozenArray<CSSContainerCondition> conditions;
  };
  ```
- `CSSGroupingRule::insertRule` / `deleteRule` 與巢狀規則階層檢查（`HierarchyRequestError` vs `SyntaxError`）比照 `CSSMediaRule`/`CSSSupportsRule` 處理 `CSSContainerRule`。
- 僅對 JS 暴露，`crates/dom_wasm/tests/it/wit.rs` 同步列入 JS-only 豁免清單，WIT 零擴張。

### 3. 單趟交錯 Style／Layout 引擎（`style`、`layout`、`renderer`）

此處為確認方案（第 2 條）的完整架構，對照 Blink 的 `StyleEngine::UpdateStyleAndLayoutTreeForContainer` + `BlockNode::Layout`：

- **無循環依賴的 crate 邊界**：`layout` 不依賴 `style`、`style` 不依賴 `layout`，由上層 `renderer::FrameView` 橋接：
  ```rust
  // crates/layout/src/lib.rs
  pub trait ContainerLayoutCallback {
      fn update_container_subtree(
          &mut self,
          box_tree: &mut BoxTree,
          element: NodeId,
          box_index: usize,
          inline_size: f32,
          block_size: Option<f32>,
      );
  }
  ```
  `BoxTree::layout_with_containers` 以區域包裝型別 `LayoutRunner<'a> { tree: &'a mut BoxTree, callback: Option<&'a mut dyn ContainerLayoutCallback> }` 實作 `taffy::LayoutPartialTree`，不改動 `taffy` fork、不使用 `unsafe` 或 `Rc<RefCell>`。

- **容器狀態與查詢快取（`style`）**：
  - `StyleEngine` 維護 `containers: FxHashMap<NodeId, ContainerState>`（無容器頁面維持空表，O(1) 早退 `has_size_containers()`）與 `pending_containers: FxHashMap<NodeId, PendingContainerWalk>`（集中記錄待排版補算之延後走訪參數：`parent_changed`、`force`、`rules_changed`、`viewport_changed`、`font_metrics_changed`）。
  - `ContainerState` 保存：
    - `query_size: ContainerQuerySize`（`Ineligible` 或 `Sized { inline: f32, block: Option<f32> }`）；
    - `container_font: Option<FontRelativeMetrics>` 與 `font_size: f32`、`line_height: f32`（容器字型相對長度求值與變更偵測，非延後路徑同步回寫）；
    - `evaluator_cache: FxHashMap<QueryCacheKey, bool>`（對此容器求值過的 `@container` 結果表）；
    - `referenced_units: ContainerUnitAxes`（後代是否對此容器使用了 `inline` / `block` 軸 `cq*` 單位）；
    - `restyle_pending: bool`（預排版跳過待排版補算，或外層容器變更待穿透傳播）。
  - `Walk` 走訪 flat tree 時於堆疊上維護活躍祖先容器清單 `active_containers: SmallVec<[ActiveContainer; 8]>`（記錄 `NodeId`、`ContainerType`、`ContainerName`、尺寸與字型）；規則比對 `collect_rule_blocks` 遇 `active_rule.container_query != 0` 時，依序驗完整條 `@container` 鏈（沿 `active_containers` 由內往外尋找對應容器並透過 `ContainerState::evaluator_cache` 記憶結果）。
  - 元素自身的 `::before`/`::after`/`::marker` 在 `Walk::cascade` 中將**該元素自身**（若為容器）暫時壓入 `active_containers` 頂端再比對與 cascade，使容器自身的偽元素正確查詢該容器自身。

- **預排版階段（`StyleEngine::recalc_style`）**：
  - 當 `Walk` 遇見**合格**尺寸容器 `C`（`container_type != Normal`、`parents.rendered`、非 `display: none`/`contents`/`inline`、非 table-part、非 replaced element、非內部 SVG）：
    - 若 `C` 尚未有快取尺寸，或 `C` 自身樣式發生影響排版／容器屬性／容器字型變更，或 `viewport_changed`／`font_metrics_changed`／文件 `style_recalc_root` 位於容器之外：只計算 `C` 自身樣式，將 `C` 標記 `restyle_pending = true` 並將 `PendingContainerWalk`（含 `viewport_changed` 與 `font_metrics_changed` 合併旗標）寫入 `pending_containers`，**跳過 `C` 的偽元素與後代**，待排版時由 `lay_out_box` 一次完成（避免同一輪樣式變更觸發兩次 style change event）。
    - 若 `C` 已有有效快取尺寸且 `C` 自身與外部均無排版變更（例如 JS 僅改容器內部某個按鈕的 class／`color`）：直接將 `C` 的快取尺寸壓入 `active_containers` 並照常重算內部髒節點；若變更為 paint-only，完全不觸發 layout。
  - 若 `C` 為**不合格**尺寸容器（例如 `display: none`、`display: contents`、`display: inline`、table-part）：不跳過後代，立即以 `ContainerQuerySize::Ineligible` 壓入 `active_containers` 繼續走訪（`@container` 選中 `C` 得 `unknown`，`cq*` 跳過 `C` 續找外層）。若 `C` 原本有快取尺寸但本次變為 `Ineligible`（或 `container-type` 由 `size`/`inline-size` 改為 `normal`，或 `container-name` 改變），強制失效 `C` 的後代子樹。

- **排版中交錯回呼（`BoxTree::lay_out_box`）**：
  - 進入 `lay_out_box(id, inputs, block_ctx)` 且盒子的元素為尺寸容器時：
    - `RunMode::ComputeSize`：若為 `container-type: size`，其寬高完全獨立於子樹，不須呼叫回呼、直接依 size containment 計算；若為 `container-type: inline-size` 且僅問 `Horizontal` 軸亦同；僅於 `Vertical`/`Both` 軸或 `RunMode::PerformLayout` 須排子樹時，先預解確定的 content-box 寬度（扣除 border/padding，與 `size` 容器之確定高度）。
    - 若該容器為 `restyle_pending` 或解出的 `(inline_size, block_size)` 與 `ContainerState` 上次記錄不同：
      - 呼叫 `ContainerLayoutCallback::update_container_subtree(tree, element, box_index, inline_size, block_size)`：
        1. `StyleEngine::recalc_container_subtree` 先檢查 `ContainerQueryEvaluator`：若 `!restyle_pending` 且所有已快取 `@container` 查詢結果不變且無 `referenced_units` 受影響軸變動，**O(1) 早退**（僅更新快取尺寸，零後代重算、零 box 更新）。
        2. 否則自 `element` 的 flat-tree 祖先重建 `active_containers`（加上 `element` 自身新尺寸），帶著已合併的 `viewport_changed`／`font_metrics_changed` 重算 `element` 的偽元素與後代子樹（並對直接子元素檢查 `animations_moved_on` 以免遺漏已推進的動畫旗標；遇內層合格容器 `C2` 則重算 `C2` 自身並標記 `C2.restyle_pending = true` 後停止，交給稍後排到 `C2` 時處理；對內層未遮蔽之具名／跨軸依賴亦標記穿透傳播）。
        3. `BoxTree::update_container_subtree` 僅在 `box_index` 底下執行局部增量 `update` 與容器內 style-contained counter 重算，保持 `box_index` 與所有外層 `taffy::NodeId` 有效。
      - 確保標記了 `restyle_pending` 的容器不走 `taffy` 舊排版快取（透過清除通往該盒之 cache）。
    - 回到 `lay_out_box` 後照常執行 `compute_content` / `compute_inline`；若實際 `output.size` 扣除 border/padding 與預解尺寸出現偏差，容許單次重試並計入 `BoxTree::container_layout_retries_for_testing()` 供測試確認常規容器零重試。
  - **排版後安全排空（Safety Drain）**：`FrameView::update_style_and_layout_only` 在 `layout_with_containers` 結束後，若仍有未進 `lay_out_box` 的 `restyle_pending` 容器（例如位於 replaced element 內部或特殊不排版分支），立即以 `Ineligible` 完成其樣式重算，保證 `assert_tree_style_clean` 恆真。

- **Top Layer 互動**：位於容器後代的 top-layer 元素（`<dialog>`、popover、`:fullscreen`）其 `LayoutBox` 掛於 `LAYOUT_VIEW` 尾端（排在 `root_box` 之後）。當外層容器於 `root_box` 排版中重算並更新 top-layer 元素樣式與盒子後，`BoxTree::update_container_subtree` 原地替換 `LAYOUT_VIEW.children` 對應槽位並回收過期槽位，讓 `LAYOUT_VIEW` 接著排 top-layer 盒子時直接取得最新樣式，同樣單趟完成。

### 4. `getComputedStyle`、快取、平行 Style 與 DevTools 整合

- **`getComputedStyle` 與動畫 API（`dom_api/src/computed_style.rs`、`renderer/src/frame_view.rs`）**：
  - `FrameLayout::update_style_for_element(cx, node)`（由 `ApiCx::with_style` 呼叫）：當目標為子 `<iframe>` 內節點且 `ancestor_layout_dirty_to` 發現任一祖先文件存在髒樣式／變更樣式表／待決容器／髒排版時，先沿祖先鏈執行 `update_style_and_layout_for` 更新父層排版與子 frame 視口（同時修復子 iframe 縮放後的 `getComputedStyle()` 與 `getAnimations()`）；於目標文件本身，無尺寸容器時維持原樣純 style-only，存在尺寸容器時沿 flat-tree 包含式祖先檢查，僅在涉及尺寸容器或待決狀態時條件升級為 `update_style_and_layout_for_selected`。
- **MPC（`style_resolver::cascade::MatchedPropertiesCache`）**：
  - `MatchedPropertiesCache::takes` 排除 `style.unit_flags.has_container_units()`（含 partial-hit backfill 檢查），與 `FONT_METRIC` 處理同型；僅受 `@container` 條件篩選但不含 `cq*` 的元素仍照常命中 MPC。
- **平行 Style（`style/src/parallel.rs`）**：
  - 無容器且無 `@container` 規則的頁面維持 100% 原速平行 `FlatTree`。
  - `FlatTree` 掃描遇 `container_type != Normal` 標記 `WorkMode::DelegateSubtree` 交由主執行緒 `Walk`；活躍 `RuleIndex` 含 `@container` 規則時於容器作用域內走單執行緒 `Walk`。
- **動畫與 `@keyframes`**：
  - `animation::KeyframeSource` 記錄求值當下的 `ContainerUnitSizes`（以 `bits_eq` 精確比對）並於 `cq*` 使用時標記 `CONTAINER_UNITS`，當所依賴容器縮放時自動觸發 keyframe 重算；單趟交錯保證容器與內層容器同幀縮放屬單一 style change event，不誤觸 CSS transition。
- **DevTools `StyleEngine::explain()`**：
  - 傳入 `StyleEngine::containers` 快取狀態建立 `active_containers`，讓 `CSS.getMatchedStylesForNode` 精確反映目前命中的 `@container` 規則。

### 測試

完整驗收結果、WPT 納管明細、情境驗證與全部 32 項突變測試紀錄見 `progress.md`。

- **單元與整合測試**：
  - `crates/css`：`container-type` / `container-name` / `container` shorthand、`@container` 單／多條件／range syntax／三值邏輯／`<general-enclosed>`／字型單位與 `calc()` 解析與序列化、`cq*` 單位解析與求值。
  - `crates/style`：容器選取（具名／匿名／純名稱／不合格容器／Shadow DOM／偽元素）、`ContainerQueryEvaluator` 非跨越斷點零重算、`PendingContainerWalk` 動畫與視口傳播、MPC 排除 `cq*`、`@keyframes` `cq*` 重算與 4 執行緒 `StylePool` 委派一致性。
  - `crates/layout` + `crates/renderer`：單趟交錯排版（含多層巢狀、`inline-size` 自動高度、flex／grid／float／OOF 容器、`top-layer`、零 retry 核對）、`getComputedStyle` 條件升級排版與子 iframe 縮放同步、單一 style change event 不誤觸 transition。
- **突變測試（`test.py mutate`）**：3 個階段皆對新增核心邏輯跑 mutation spec 並全數抓到，完成後已移除暫存 spec。
- **WPT**：本機全量跑 `css/css-conditional/container-queries/`（319 支）並掃描既有相關套件，修補 3 處實測缺陷後納管穩定通過測試至 `tests/wpt/include.txt` 並收斂既有 `.ini` 檔。
- **端對端情境與視覺驗證**：於 `resources/demo.html` 新增 `#container-queries-demo`，並於 `tests/scenarios/container-queries.txt` 驗證寬／窄容器切換、`50cqw`／`50cqh`、`clamp(14px, 4cqi, 22px)`、巢狀 `aspect-ratio` 容器與 `CSSContainerRule` CSSOM，人工檢查截圖視覺正確。

### 分階段

1. **第 1 階段 — 屬性、語法、CSSOM 與隱含 Containment 底座**
   - `computed_style`：`ContainerType`、`ContainerName`、`effective_contain()`、`UnitFlags::CONTAINER_UNITS`。
   - `css`：`container-type`/`container-name`/`container`、`cq*` 單位（先回退視口尺寸）、`@container` 解析／序列化／巢狀、`ActiveRule::container_query`（維持 16 B）、`RuleSet::container_queries`、`rule_set_invalidation`。
   - `dom` / `dom_api` / `dom_js`：`CSSContainerRule`（`containerName`、`containerQuery`、`conditions`）與 `insertRule`/`deleteRule` 階層規則。
   - `layout` / `paint`：全 workspace containment 查詢改讀 `effective_contain()`。
   - 驗收：單元測試、突變測試與純語法／CSSOM／containment WPT 通過。
2. **第 2 階段 — 單趟交錯 Style／Layout、`ContainerQueryEvaluator`、`cq*` 實值與 `getComputedStyle`**
   - `style`：`ContainerState`／`ContainerQueryEvaluator`、flat-tree `active_containers`、規則比對 `@container` 求值（含容器／根字型單位）、偽元素查自身、預排版跳過與 `recalc_container_subtree`、跨巢狀容器失效、MPC 與 `StylePool` 守衛、`@keyframes` `cq*` 重算、`explain()` 支援。
   - `layout`：`ContainerLayoutCallback`、`LayoutRunner`、`BoxTree::layout_with_containers`、`lay_out_box` 預解尺寸＋交錯回呼＋debug 核對、`BoxTree::update_container_subtree`、`RunMode::ComputeSize` 早退。
   - `renderer` / `dom_api`：`FrameView` 交錯接線與 post-layout safety drain、`getComputedStyle` 條件升級排版。
   - 驗收：單元與整合測試、突變測試、核心 `@container`／`cq*`／Shadow DOM／invalidation／transition WPT 驗證。
3. **第 3 階段 — WPT 收斂納管、`about:demo` 與文件定稿**
   - 全量跑 `css/css-conditional/container-queries/`，修補邊角問題並納管穩定通過測試至 `tests/wpt/include.txt`（未實作之 `style()`、`scroll-state()`、`writing-mode` 等依慣例不納管或註記）。
   - 補齊 `resources/demo.html` `#container-queries-demo` 與 `tests/scenarios/` 的 `container-queries` 情境並視覺驗證。
   - 更新 `docs/limitations.md`、`docs/architecture.md`、相關 crate `README.md`、`tests/wpt/README.md` 與 `rfcs/README.md`，定稿本 RFC 與 `progress.md`。

## 缺點

- **排版與樣式耦合點增加**：`FrameView` 必須管理預排版跳過狀態、`ContainerLayoutCallback` 與 post-layout safety drain，維護者改動 `StyleEngine::recalc_style`、`BoxTree::update` 或 `lay_out_box` 時須守住交錯不變式。
- **預解容器尺寸邏輯須與 `taffy` 一致**：`lay_out_box` 在進入 `compute_content` 前預先推算容器 content-box 寬高；雖有 debug build 斷言與單次重試護欄，若未來升級 `taffy` 調整 sizing 邊角（如 `aspect-ratio`＋`min-content`），須同步維護預解函式。
- **大型容器子樹暫走單執行緒 Style**：目前於容器作用域內退回單執行緒 `Walk` 以簡化正確性與快取共享；若未來實測有頁面在單一容器內放置數萬節點且成為效能瓶頸，須再將唯讀容器堆疊快照導入 `FlatTree` 平行化。
- **不含 `style()`、`scroll-state()` 與垂直 `writing-mode`**：涵蓋範圍鎖定在最主流的水平書寫尺寸容器查詢與 `cq*` 單位，其餘進階特性待相依底座就緒後補齊。

## 理由和其他做法

- **單趟真交錯（2A） vs 多趟收斂迴圈（2B）**：
  - 2B 雖然不動 `BoxTree::layout`，但對 `container-type: inline-size`（網頁最常用的容器類型，其高度依賴子樹）會在第一趟算出錯誤的 0 高度或以錯誤尺寸白排子樹一次，並使深度 $k$ 的巢狀容器退化為 $k+1$ 趟完整 `BoxTree::update`＋`compute_root_layout`，同時難以在不引入複雜暫存狀態下滿足 WPT `transition-style-change-event.html` 的單一 style change event 語意。
  - 2A 透過極窄的 `ContainerLayoutCallback` trait 保持零循環依賴與零 `unsafe`，一次完成任意深度容器與 `inline-size` 高度，且與 Blink 實際架構一致。
- **`RuleSet` 不可變＋`ActiveRule` 零膨脹索引（3A） vs 縮放時重建 `RuleSet`（3B）**：
  - `@container` 在同一份文件裡可能對應數十個不同尺寸的容器，無法像 `@media` 以單一全域環境預先過濾 `RuleSet`。3A 善用 `ActiveRule` 既有的 2 bytes padding 達到熱路徑零增肥，且保留 `large_indexes` 與 Shadow DOM 索引共享，搭配 `ContainerQueryEvaluator` 在未跨斷點時零重算。
- **`container-type` 隱含 `Contain::STYLE`（5A） vs 不隱含（5B）**：
  - 釘選 WPT（`0f195499`）的 `container-type-containment.html` 明確驗證 `container-type: inline-size`/`size` 開啟 `style` containment；且隱含 `style` containment 可讓 `BoxTree::update_container_subtree` 合法地只重算容器內 counter 而不掃整份文件。

## 先例

- **Chromium / Blink**：
  - `ContainerQuery`、`ContainerSelector` 與 `ContainerQueryEvaluator`（`third_party/blink/renderer/core/css/`）於規則比對時動態求值並快取每容器結果；`ContainerQueryEvaluator::ContainerChanged` 在無條件翻轉且無 `cq*` 依賴時略過子樹重算。
  - `StyleEngine::UpdateStyleAndLayoutTreeForContainer` 由 `BlockNode::Layout` 同步呼叫，預排版以 `SkipStyleRecalcForContainer` 跳過待排版容器後代；`Document::UpdateStyleAndLayoutTreeForElement` 在目標祖先含尺寸容器時升級排版；`MatchedPropertiesCache::IsCacheable` 排除使用 `cq*` 單位的樣式。
  - **本 RFC 照做的部分**：單趟交錯回呼、`ContainerQueryEvaluator` 快取、預排版跳過、`getComputedStyle` 條件升級、MPC 排除 `cq*`、不對無容器頁面增加開銷。
  - **刻意不同的部分**：Blink 以 C++ 雙向指標與 `LayoutObject` 直接呼叫 `StyleEngine`；machopo 採窄 trait `ContainerLayoutCallback` 維持單向 crate DAG 與純 safe Rust，且不修改 `taffy` fork。
- **Gecko / Stylo**：同樣在 layout 階段觸發 container subtree 的 Stylo 重算（`Servo_TraverseSubtree` 搭配 `TraversalFlags::ForCSSRuleChanges`／container snapshot）並快取每容器求值結果。
- **WebKit**：同樣於 layout 內執行 interleaved style resolution（`Style::TreeResolver` 與 `RenderElement` 交錯）。

## 已決定的事項

2026-12-18 確認：

1. **涵蓋範圍（1A）**：完整實作 Size Container Queries（`container-type: normal | size | inline-size`、`container-name`、`container` shorthand、`@container` 單／多條件與 range syntax、`CSSContainerRule`、6 個 `cq*` 單位含計算表達式樹與動畫、Shadow DOM 與偽元素）；不選 1B（將依賴 `@property` 與 CSS Values 5 `attr()` 的 `style()` 查詢與 `scroll-state()` 延後至後續 RFC）及 1C（不拆離 `cq*` 或 `CSSContainerRule`）。
2. **Style 與 Layout 交錯執行架構（2A）**：採單趟真交錯回呼（`layout` 定義極窄 `ContainerLayoutCallback` trait，預排版跳過待排版合格容器子樹，`BoxTree::lay_out_box` 解出容器 content-box 尺寸後同步回呼 `StyleEngine::recalc_container_subtree` ＋ `BoxTree::update_container_subtree` 再一次排完子樹；對照 Blink）；不選 2B（`FrameView` 多趟收斂迴圈會讓 `inline-size` 容器自動高度重排、深度 $k$ 嵌套需 $k+1$ 趟並易違反單一 style change event）。
3. **`@container` 在 `RuleSet`／`RuleIndex` 的表示與失效策略（3A）**：利用 `ActiveRule` 既有 2 bytes 對齊空位存放 `container_query: u16`（維持 `ActiveRule == 16 B`）、`RuleSet::container_queries` 鏈結共享前綴、`RuleSet` 跨容器縮放保持不可變並於比對時即時求值，搭配每容器 `ContainerQueryEvaluator` 快取（未跨斷點且無 `cq*` 依賴時 O(1) 零子樹重算）；不選 3B（不重建容器專屬 `RuleSet`，亦不省略每容器查詢快取）。
4. **`getComputedStyle`、MPC 與平行 Style 策略（4A）**：`getComputedStyle` 僅在文件含 size container 且目標／祖先涉及容器或待決狀態時條件升級排版（無容器頁面維持純 style-only）；`UnitFlags::CONTAINER_UNITS`（0 B 增肥）排除 `cq*` 樣式寫入 MPC（非 `cq*` 之 `@container` 樣式仍命中 MPC）；`StylePool` `FlatTree` 遇容器標記 `DelegateSubtree` 委派主執行緒（無容器頁面維持 100% 平行）；不選 4B。
5. **`container-type` 隱含 Containment 與不合格容器行為（5A）**：對齊釘選 WPT（含 CSSWG #10544 之 `no-layout-containment-*` 與 `container-type-containment`），`container-type: inline-size` 隱含 `inline-size | style`、`size` 隱含 `size | style`（經 `ComputedStyle::effective_contain()`，不改動 `getComputedStyle(el).contain`）並於 `layout` 建立獨立 formatting context（不套用完整 `layout` containment，保留 abspos/fixedpos、baseline 與 scrollable overflow 傳播）；`@container` 選中不合格容器得 `unknown`（不外溢跳過），`cq*` 單位跳過不合格容器續找外層並最終回退視口；不選 5B（不省略 `Contain::STYLE`）。（2026-12-18 實作第 1 階段盤點釘選 WPT `no-layout-containment-{abspos,fixedpos,baseline,scroll}.html` 後，將原先初擬之隱含 `layout` containment 精確化為「獨立 formatting context ＋ `size`/`inline-size` ＋ `style` containment」。）
6. **第 2 階段預排版跳過容器子樹的判定範圍（A）**：合格尺寸容器於 (1) 尚無快取尺寸、(2) 自身發生影響排版或容器屬性變更、(3) `viewport`／全域字型度量改變，或 (4) 文件 `style_recalc_root` 位於容器之外時標記 `restyle_pending = true` 並跳過子樹（含自身偽元素）交給 `lay_out_box` 單趟一次算完；僅於容器內部變動且已有快取尺寸時直接沿用快取尺寸（paint-only 不觸發 layout）。不選 B（避免 flex／grid 後方兄弟與容器後代同幀改動產生兩次 style change event 干擾 CSS transition）。
7. **第 2 階段容器內 `BoxTree` 局部更新與 Top-Layer 處理（A）**：新增 `BoxTree::update_container_subtree` 複用增量 `walk` 與 `collect_again` 局部重整 `box_index` 子樹與自身偽元素、清空通往內層待重算容器之 taffy cache，並對容器內位於 top layer 的後代僅原地替換 `LAYOUT_VIEW.children` 對應槽位（`LAYOUT_VIEW` 先排 `root_box` 再排 top layer，不觸發整頁重建）。不選 B（避免退回多趟整頁重建）。
8. **第 2 階段 `getComputedStyle` 與動畫 API 的條件升級排版（A）**：`FrameLayout` 新增 `update_style_for_element(cx, node)`（由 `ApiCx::with_style` 呼叫）：無尺寸容器 O(1) 早退；`node` 為 `Element` 時沿 flat tree 檢查包含式祖先（含自身偽元素情境）僅於涉及 `restyle_pending` 或髒排版尺寸容器時升級 `update_style_and_layout_for_selected`；`node` 為 `Document`（`getAnimations()` 等）於存在待決容器或髒排版時升級。不選 B（避免對與容器無關之元素無條件觸發 layout）。

## 待決定

無。

## 之後的可能

- **Style Container Queries（`@container style(--foo: ...)`）**：待 `@property` 與型別化自訂屬性落地後，直接掛入既有的 `ContainerCondition` AST、交錯管線與 `ContainerQueryEvaluator` 即可擴充。
- **Scroll-state Container Queries（`container-type: scroll-state`、`scroll-state(...)`）**：待 sticky／scroll-snapped／overflow 狀態追蹤與容器查詢串接後擴充。
- **垂直書寫模式（`writing-mode`）**：實作 `writing-mode` 時，將容器查詢與 `cq*` 的 `inline-size`/`block-size` 改依容器自身 `writing_direction()` 對應實體寬高即可。
- **大型容器子樹內平行 Style**：若未來基準測試顯示大型容器內部重算成為熱點，可將唯讀 `active_containers` 快照傳入 `ParallelShared` 啟用容器內平行 `FlatTree`。
