# RFC 0163：CSS `@layer`、`revert`／`revert-layer` 與 CSS Nesting

- 開始日期：2026-12-06
- 狀態：🚧 已排程：2026-12-06
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

補齊現代 CSS 最常導致真實網站整段樣式消失的三項層疊與語法核心——**`revert`／`revert-layer`（含 `all` shorthand）**、**`@layer`（Cascade Layers）** 與 **CSS Nesting（含 `&`、相對選擇器、巢狀規則與 `CSSNestedDeclarations`）**，連同完整 CSSOM（`CSSLayerBlockRule`、`CSSLayerStatementRule`、`CSSNestedDeclarations`、`CSSStyleRule` 改繼承 `CSSGroupingRule`）與 DevTools `CSS.getMatchedStylesForNode` 支援。

設計上維持 **100% 純 safe Rust** 與現有 **零結構膨脹** 熱路徑不變式（`CascadePriority` 維持 24 B、`ActiveRule` 維持 16 B、`CachedBlock` 維持 16 B、`CssPropertyValueSet` 維持 32 B、`HotEntry`/`ColdEntry` 維持 24/20 B、`dom::CssRule` GC 物件不變），並延續現有雙表 `MatchedPropertiesCache`（full＋partial hit）與按需 `FlatTree` 多核平行重算。分三段落地：第 1 段 `revert`／`revert-layer`（含 `all`）→ 第 2 段 `@layer` → 第 3 段 CSS Nesting（與 DevTools／WPT 匯入）。

## 動機

目前 [crates/css/src/stylesheet.rs](../../crates/css/src/stylesheet.rs) 只認識 `@media`、`@supports` 與 `@keyframes`，其餘 at-rule 與樣式規則內的巢狀規則一律被 parser **整塊丟棄**，且 CSS-wide 關鍵字缺少 `revert`／`revert-layer`、shorthand 缺少 `all`：

1. **現代網站直接整段失去樣式**：Tailwind v4（全面以 `@layer theme, base, components, utilities;` 與 `@layer ... { ... }` 包裝）、GitHub、MDN 與多數現代元件庫廣泛使用 `@layer` 與 CSS Nesting；缺乏個別視覺屬性頂多缺特效，但缺乏 `@layer` 與 Nesting 會讓整個樣式區塊蒸發。
2. **既有 WPT 與現有架構剛好就位**：
   - `css/cssom/`、`css/css-variables/`、`css/css-backgrounds/`、`css/css-ui/`、`css/css-text/`、`css/css-pseudo/`、`css/css-display/` 等已收錄 WPT 中有多筆因缺 `revert`、`revert-layer`、`@layer`、`CSSStyleRule : CSSGroupingRule` 與 `&` 而失敗；上游 `css/css-cascade/` 與 `css/css-nesting/` 亦可納入回歸驗證。
   - 現有相依套件 `cssparser 0.37.0`（`RuleBodyParser` 與 `rule_without_block`）與 `selectors 0.40.0`（`Component::ParentSelector`、`ParseRelative::ForNesting`、`SelectorList::replace_parent_selector`）均已原生支援，且 `crates/style/src/matcher.rs` 早已將 `Component::ParentSelector` 編譯為 `Op::Scope`、`dom_api`/`dom_js` 已內建 `FrozenStrings`（`FrozenArray<DOMString>`）。
   - 剛完成 `RuleIndex`／`BytecodeStore`／`MatchedPropertiesCache`／`FlatTree` 重構，趁結構最清晰時將層序與巢狀語意一次對齊，避免日後返工。

**目標**：

- 實作 CSS Cascade 5 的 `revert`、`revert-layer`（一般屬性、custom properties 與 `var()` 展開後產出、`::selection` highlight、keyframe／Web Animations 與 `all` shorthand）及 `@layer`（block／statement／匿名層／點分巢狀層名、TreeScope 跨表合併、normal 與 `!important` 反向層序、`@keyframes` 依層序勝出、CSSOM 與 invalidation）。
- 實作 CSS Nesting 1（含 2024 修訂版 `CSSNestedDeclarations`）：`&` 選擇器（含頂層退化為 `:scope`）、隱式前置 `&` 與開頭 combinator、巢狀 style rule 與巢狀 `@media`/`@supports`/`@layer`、裸宣告包裝為 `CSSNestedDeclarations`、`CSSStyleRule` 改繼承 `CSSGroupingRule`、`insertRule` 巢狀上下文與 `selectorText` 序列化、以及單分支 `:is(...)` 桶索引優化。
- 不影響未用 `@layer`／`revert`／Nesting 的現有頁面效能（0 額外記憶體膨脹、0 新增熱路徑配置），且維持全部 debug build 交叉檢查（`MatchedPropertiesCache`、`verify_only`、`verify_parallel_styled`）與 `sanity.py` 全 7 項通過。

**不在範圍內**：

- **`@import`（含 `@import ... layer(...)`）**：牽涉外部樣式表遞迴網路載入與 parser blocking，另開獨立 RFC；本 RFC 僅預留 layer 樹介面。
- **`@property` / `CSS.registerProperty`**（型別化自訂屬性）、**`@scope`**、**`@starting-style`**。
- **CSS Cascade 6 的 `revert-rule`**（尚為草案）。
- **瀏覽器 `User` origin**（machopo 僅有 `UserAgent` 與 `Author` 兩個 origin，故 Author 層級的 `revert` 直接回退至 `UserAgent`）。
- **DevTools 新增 `CSS.getLayersForNode` CDP 指令**（本 RFC 先讓既有 `CSS.getMatchedStylesForNode` 與 `css::inspector` 正確走進 `@layer` 與巢狀規則，不丟失 range 與宣告文字）。

**要解決的 `docs/limitations.md` 限制**：

- 「Parser 和載入」：移除「沒有 `@layer`」與「也沒有 CSS nesting」（`@import`、`@namespace`、`@container`、`@property` 仍保留）。
- 「Style」：
  - CSS-wide 關鍵字移除「沒有 `revert`、`revert-layer`」；
  - 自訂 property 移除「自訂 property 的 `revert`、`revert-layer` 也沒有」；
  - stylesheet 的 CSSOM 更新支援 `@layer`（`CSSLayerBlockRule`、`CSSLayerStatementRule`）、巢狀規則、`CSSNestedDeclarations` 與 `CSSStyleRule` 繼承 `CSSGroupingRule`。

## 設計概要

對網頁作者而言：

- `@layer reset, base, components;` 與 `@layer base { ... }`（含匿名 `@layer { ... }`、點分 `@layer a.b { ... }` 與巢狀 `@layer`）照 CSS Cascade 5 運作：同 TreeScope（document 或單一 shadow root）跨所有 `<style>`、`<link>` 與 `adoptedStyleSheets` 依首次宣告順序排層；一般宣告後層勝前層、無層勝有層、`!important` 則完全反向（前層勝後層、有層勝無層）；inline `style` 在所有 author layer 之上（含 `!important`）；presentational hints 在所有 author layer 之下；`@keyframes` 同樣遵守層序。
- 宣告值（含 `all` shorthand、自訂屬性與 `var()` 展開結果）接受 `revert`（回退至前一個 origin，即 UA）與 `revert-layer`（回退至同 origin 前一個 cascade layer，在最底層時落回 presentational hints → UA）。
- 樣式規則內可寫 `&`、相對選擇器（`> .item`、`+ p`）、隱式巢狀規則（`.card { .title { ... } }`）、巢狀 `@media`/`@supports`/`@layer` 以及穿插在子規則之後或巢狀條件規則內的裸宣告（包裝為 `CSSNestedDeclarations`，沿用外層原始 selector list 與各自 specificity）；`CSSStyleRule` 成為 `CSSGroupingRule` 子類，支援 `cssRules`、`insertRule()`、`deleteRule()`。

對維護 `css`、`style_resolver`、`style`、`dom`、`dom_api` 與 `renderer` 的開發者而言（詳見 `details.md`）：

- **零膨脹核心結構**：
  - `CssPropertyValueSet::flags` 由 `u8` 擴為 `u16`（利用現有 7B padding，仍 32 B），新增 `FLAG_HAS_REVERT`；
  - `CascadePriority` 在現有 6B padding 塞入 `layer: u16`（仍 24 B），排序序為 `level → tree → style_attribute → layer → specificity → order`；
  - `ActiveRule` 在現有 4B padding 塞入 `local_layer: u16`（仍 16 B）；
  - `CachedBlock` 在 enum payload 塞入 `layer: u16`（仍 16 B），保住多 shadow root 與 `revert-layer` 下的 MPC 正確性。
- **跨表不可變 `PinnedRuleIndex` 共享不變式**：`RuleSet` 與 `PinnedRuleIndex` 僅記**局部**層樹與 `local_layer: u16`，維持 100% `Send + Sync` 且可跨 shadow root 與大 sheet 快取共享；TreeScope 收集時才合併出 `CascadeLayerMap` 並給各 `Source` 一份輕量 `Option<Arc<[u16]>>` 映射表（無 `@layer` 時為 `None`）。

## 詳細設計

### 第 1 段：`revert`、`revert-layer`（含 `all` shorthand）與 `cascade.rs` 回退機制

改動模組：`crates/css/src/properties.rs`、`crates/css/src/property_set.rs`、`crates/css/src/serialize.rs`、`crates/css/src/variables.rs`、`crates/style_resolver/src/cascade.rs`、`crates/style/src/lib.rs`。

#### 選項 1A：`cascade_as`／`cascade_inherited_only` 如何處理 `revert` 與 `revert-layer`（已確認採 **1A-a**）

| 選項 | 做法 | 優缺點與成本 | 與 Chromium 等瀏覽器對照 |
| --- | --- | --- | --- |
| **1A-a（採用）** | 維持既有高到低單趟 `blocks.iter().rev()` 掃描＋`Declared` 32 B 位元圖；`CssPropertyValueSet::flags` 擴為 `u16` 增設 `FLAG_HAS_REVERT`（0 膨脹）；僅當實際遇到 `revert`／`revert-layer`（含 `var()` 展開後）時，在惰性稀疏表 `SmallVec<[(LonghandId, RevertCutoff); 4]>` 記下該物理屬性的回退門檻（`revert` → 跳至更低 origin；`revert-layer` → 跳過相同 `(level, tree, style_attribute, layer)`）而不先寫入 `seen` 與 `AuthorStyled`，等掃到低於門檻的第一筆有效宣告才套用並標記；`font-size` 於 `own_variables` 算完後掃描 `has_font_size` 區塊並套用同套 cutoff；自訂屬性 `--*` 在偵測到 `var()` 或 `revert*` 時則借鏡 Blink `CascadeMap::CustomMap` 保留每變數分層候選鏈（支援 `var()` 展開出 `revert`/`revert-layer` 後回退並維持 cycle detection）；`cascade_inherited_only`（partial hit）與 `cascade_highlight`（`::selection`）共用同套 cutoff 邏輯 | 99.9% 無 `revert` 元素完全零開銷、零配置，守住既有效能；無須帶回 4 KiB 勝出表；既有 debug build MPC 全量重算比對直接守住正確性 | **Blink** `StyleCascade` 以 `CascadeMap`＋平坦陣列索引串列 `CascadePriorityList`（同層原地覆蓋 head，僅跨層／跨 origin 才推新節點）搭配 `FindRevert`／`FindRevertLayer`（`ForLayerComparison`）回查；**Stylo** 依 `CascadeLevel`/`LayerOrder` 過濾。machopo 的 `blocks` 已按完整優先序排妥，反序＋惰性 cutoff 對一般 longhand 與 Blink 回查 100% 等價且零勝出表開銷，僅在自訂屬性層保留迷你候選鏈 |
| **1A-b** | 恢復 4 KiB 勝出表（或改雙趟先蒐集勝出者再套用） | 程式碼寫法略直觀，但直接倒退 `cascade_as` 記憶體與 L1 效率，無必要 | 接近舊版實作，不符 machopo 現行高到低直套架構 |

#### 選項 1B：是否在第 1 段一併補上 `all` shorthand（已確認採 **1B-a**）

| 選項 | 做法 | 優缺點與成本 | 與 Chromium 等瀏覽器對照 |
| --- | --- | --- | --- |
| **1B-a（採用）** | 在 `crates/css/src/properties.rs` 新增 `Shorthand::All`（僅接受 CSS-wide keyword 與 `var()`），依 CSS Logical Properties 1 § 1 展開至除 `Direction` 與 `UnicodeBidi` 外全部 `LonghandId`（邏輯屬性在前、物理屬性在後，使 `all: inherit;`＋全部 longhands 寫入時於 `css_text` 正確合併且覆寫既有邏輯宣告；`removeProperty("all")` 同樣依 `is_affected_by_all()` 清除並保留 `direction`/`unicode-bidi`/`--*`）；`CssPropertyValueSet::css_text` 與 `all_shorthand_value` 先以 O(1) 長度閘門跳過未滿目標數之宣告列並以單趟 O(N) 檢查，全數吻合時合併序列化為 `all: <keyword>;` 並支援 `getPropertyValue("all")` 與 `CSS.supports("all: revert")` | 改動集中在 `properties.rs`／`property_set.rs`／`serialize.rs`／`computed.rs`；立刻打通真實網頁最常見的 `all: revert`／`all: revert-layer`／`all: unset` reset 用法，並轉綠既有的 `css/cssom/*all*.html`（含 subtest #5 `all` with all longhands）、`css/css-ui/appearance-revert-001.tentative.html` 與 `css/css-cascade/all-prop-revert*.html` | 與 CSS Cascade 4/5、CSS Logical Properties 1 § 1 及 **Blink** `IsAffectedByAll()`／`StylePropertySerializer` 語意一致 |
| **1B-b** | 本 RFC 不做 `all` shorthand | 略少幾十行程式，但大量 `css-cascade` revert WPT 與實戰 reset 寫法無法運作 | 缺少 CSS Cascade 4 基本 shorthand |

---

### 第 2 段：`@layer`（Cascade Layers、TreeScope 層序合併、`@keyframes` 與 CSSOM）

改動模組：`crates/css/src/stylesheet.rs`、`crates/css/src/rule_set.rs`、`crates/css/src/inspector.rs`、`crates/style_resolver/src/cascade.rs`、`crates/style/src/lib.rs`、`crates/style/src/rule_index.rs`、`crates/style/src/rule_set_invalidation.rs`、`crates/style/src/shadow_sheets.rs`、`crates/style/src/parallel.rs`、`crates/dom/src/cssom.rs`、`crates/dom_api/src/interfaces.rs`、`crates/dom_api/src/typed.rs`、`crates/dom_api/src/cssom.rs`、`crates/renderer/src/render_thread/css_agent.rs`。

#### 選項 2A：TreeScope 跨表 `@layer` 層序與 `PinnedRuleIndex` 共享模型（已確認採 **2A-a**）

| 選項 | 做法 | 優缺點與成本 | 與 Chromium 等瀏覽器對照 |
| --- | --- | --- | --- |
| **2A-a（採用）** | 每個 `RuleSet` 建構局部 `CascadeLayer` 樹（記錄具名／點分／匿名層宣告序；無效 `@media`/`@supports` 內不註冊），將 `local_layer: u16` 塞入 `ActiveRule` 現有 4B padding、`@keyframes` 改存 `(name, local_layer)` 最後一條；`PinnedRuleIndex` 保持 100% 不可變且可跨 `ShadowRoot` 與大 sheet 快取共享。在 `StyleEngine::collect_sheets` 與 `ShadowScopes::collect` 合併該 TreeScope 所有 active index 的局部層樹為 `CascadeLayerMap`，產出每份 index 的 `Option<Arc<[u16]>>` 映射（無 `@layer` 為 `None` 零成本）交給 `Source` 與 `ParallelShared`；`CascadePriority::layer: u16`（normal：hints=0、層 `1..N`、unlayered=`u16::MAX`；`!important` 反轉 `!layer`；`style_attribute` 排在 `layer` 之前）；`CachedBlock` 塞入 `layer: u16` 維持 16 B；層序變動時 `RuleSetInvalidation` 保守退回整份／整棵 shadow tree 重算；CSSOM 新增 `CSSLayerBlockRule : CSSGroupingRule`（`name`）與 `CSSLayerStatementRule : CSSRule`（`nameList: FrozenStrings`），兩者 `type == 0` | 完整保留大 sheet 與千個 shadow root 共用 `PinnedRuleIndex` 的記憶體與效能紅利；`ActiveRule`/`CascadePriority`/`CachedBlock` 全數零膨脹；對無 `@layer` 頁面零額外分支成本；完全 `Send + Sync` 直通 `FlatTree` 多核平行 | 直接對齊 **Blink** `RuleSet::CascadeLayer` 局部樹＋`ScopedStyleResolver`/`CascadeLayerMap` TreeScope 合併與 `CascadePriority` layer 位元；**Stylo** 同採 per-sheet layer tree＋per-scope `CascadeLayerMap` 映射 |
| **2A-b** | 把最終 `scope_layer_order` 直接烘焙進 `RuleIndex` | 破壞大 sheet 快取與 shadow root 同內容 `PinnedRuleIndex` 共享，新增或重排任一層都要重建整份 index | 較差，Blink／Stylo 皆不採此做法 |

---

### 第 3 段：CSS Nesting、`CSSNestedDeclarations`、`CSSStyleRule : CSSGroupingRule` 與 DevTools／WPT 整合

改動模組：`crates/css/src/selector.rs`、`crates/css/src/stylesheet.rs`、`crates/css/src/rule_set.rs`、`crates/css/src/inspector.rs`、`crates/style_resolver/src/cascade.rs`、`crates/style/src/lib.rs`、`crates/style/src/rule_index.rs`、`crates/style/src/rule_set_invalidation.rs`、`crates/style/src/parallel.rs`、`crates/dom/src/cssom.rs`、`crates/dom_api/src/interfaces.rs`、`crates/dom_api/src/typed.rs`、`crates/dom_api/src/cssom.rs`、`crates/dom_api/src/css_style.rs`、`crates/renderer/src/render_thread/css_agent.rs`。

#### 選項 3A：巢狀規則與 `CSSNestedDeclarations` 的資料模型與 `BlockSource`／`CachedBlock` 表示（已確認採 **3A-a**）

| 選項 | 做法 | 優缺點與成本 | 與 Chromium 等瀏覽器對照 |
| --- | --- | --- | --- |
| **3A-a（採用）** | (1) `StyleRule` 新增 `rules: Vec<CssRule>`，將 `block` 改為 `Arc<CssPropertyValueSet>`，新增 `CssRule::NestedDeclarations(Arc<NestedDeclarationsRule>)`（持有 `block: Arc<CssPropertyValueSet>`）；`StyleRule` 本體保留原始 selector 供 CSSOM `selectorText`（並核對隱式前置 `&` 序列化對齊 Chrome／WPT）與重編譯。(2) Parser 使用 `cssparser 0.37` `RuleBodyParser`（declarations＋nested qualified＋at-rules 同時啟用）與 `selectors 0.40` `ParseRelative::ForNesting`＋`parse_parent_selector() = true`，將子規則後或巢狀 `@media`/`@supports`/`@layer` 內的連續裸宣告自動包為 `CSSNestedDeclarations`；`insertRule` 沿 `parent` 鏈判斷巢狀上下文並於寫入樹前先以 `url_context` 解析新插入規則的 `url()`（同時修正既有 COW `Arc::ptr_eq` 隱憂）。(3) `RuleSet` 展平時，巢狀 `StyleRule` 以 `SelectorList::replace_parent_selector` 展開 `&`（重算 specificity 並剝除父規則 pseudo-element），`CSSNestedDeclarations` 則直接使用最近外層 `StyleRule` 展開後的**原始 selector list**（不包 `:is()`，保留各分支原 specificity 與 `::before` 等 pseudo-element 能力！）。(4) `BlockSource::Rule`、`CachedBlock` 與 `ActiveRule` 直接存 `Arc<CssPropertyValueSet>`（`CachedBlock` 與 `ActiveRule` 皆維持 16 B 零膨脹），原始規則參照放冷路徑平行 `origins` 陣列、展開後 `selectors` 放稀疏表 `expanded_selectors`（無 Nesting 樣式表 0 byte 配置）；`CSSStyleRule` 改繼承 `CSSGroupingRule`，`css::inspector` 與 `css_agent::rule_path` 補上進入 `LayerBlock`／`Style` 子規則 | 精確符合 2024 CSS Nesting 1 規範（含 `CSSNestedDeclarations` specificity 與 pseudo-element 語意）；`CachedBlock` 與 `ActiveRule` 零膨脹且 `Arc::ptr_eq` 跨重建穩定；DevTools 完整反查巢狀規則與 range；無須複製宣告集 | 直接對齊 **Blink**（Chrome 130+ `CSSNestedDeclarations`、`StyleRule` 持有 child rules、selector nesting desugar）與 **Gecko／WebKit** 現行實作 |
| **3A-b** | 在 `RuleSet` 展平時為每筆 `CSSNestedDeclarations` 合成臨時 `Arc<StyleRule>`，維持 `CachedBlock` 存 `Arc<StyleRule>` | 每次 `RuleSet` 重建都 clone 一份宣告集且破壞 MPC `Arc::ptr_eq` 命中，DevTools `rule_path` 亦對不回真實規則 | 不符合 Blink／Stylo 實作方式 |

#### 選項 3B：`RuleIndex` 是否展開單分支 `:is(compound)` 進對應桶（已確認採 **3B-a**）

| 選項 | 做法 | 優缺點與成本 | 與 Chromium 等瀏覽器對照 |
| --- | --- | --- | --- |
| **3B-a（採用）** | 在 `crates/style/src/rule_index.rs` 的分桶鍵提取擴充單分支 `:is(compound)`（如 `.card { &:hover {} }` 展開成 `:is(.card):hover`）提取其 id／class／tag／attr 鍵進對應桶，而非全數落入 `other` 桶 | 改動僅數十行且有既有 debug `verify_only` 核對；避免大量使用 CSS Nesting 的現代頁面在 `other` 桶線性掃描退化 | **Blink** `RuleSet::FindBestRuleSetAndAdd` 會拆解單一引數 `:is()` 提取最優桶鍵；**Stylo** 同理 |
| **3B-b** | 不動分桶邏輯，讓非 tag-union 的 `:is()` 嵌套規則進 `other` 桶 | 實作略省幾十行，但 `.cls { &:hover {} }` 類規則在每個元素都會進入 `other` 桶比對 | 落後 Blink／Stylo 對 Nesting 規則的桶最佳化 |

---

### 測試

- **單元與整合測試**：
  - `css`：`revert`／`revert-layer`／`all` shorthand、`@layer` block／statement／匿名層／點分巢狀層／無效 `@media` 內 `@layer`、CSS Nesting parser（`&`、開頭 combinator、隱式 `&`、宣告與子規則交錯、`CSSNestedDeclarations`、`--custom:` 不誤判為規則、序列化與 `insertRule`/`deleteRule`）。
  - `style_resolver` 與 `style`：多層 normal／`!important` 反向序、inline style vs layer `!important`、presentational hints vs layer `revert-layer`、custom property 經 `var()` 展開成 `revert`/`revert-layer` 與循環偵測、跨 `<style>`/`adoptedStyleSheets`/ShadowRoot 層序、`@keyframes` 層序、`:is()` 單分支分桶、`CSSNestedDeclarations` specificity 與 `::before`、4-thread `FlatTree` 平行與單核逐位元等價測試、以及 `explain()`。
  - `dom`／`dom_api`／`dom_js`／`dom_wasm`／`shell`：`CSSLayerBlockRule`、`CSSLayerStatementRule`（`FrozenArray` 同物件不變式）、`CSSNestedDeclarations`、`CSSStyleRule instanceof CSSGroupingRule`、WIT golden 更新與 DevTools `CSS.getMatchedStylesForNode` 測試。
- **既有與新增 WPT**：
  - 更新 `tests/wpt/metadata/` 中因缺 `revert`／`revert-layer`／`@layer`／CSS Nesting 而失敗的既有期待（`css/cssom/`、`css/css-variables/`、`css/css-backgrounds/`、`css/css-ui/`、`css/css-text/`、`css/css-transforms/`、`css/css-pseudo/`、`css/css-display/`、`web-animations/`）；
  - 分段匯入 `css/css-cascade/` 與 `css/css-nesting/` 進 `tests/wpt/include.txt`（不含依賴 `@import`/`@property`/`@scope`/`revert-rule` 之項目則留預期結果或待後續 RFC）。
- **Debug 交叉核對與 Mutation test**：全程開啟既有 MPC、`verify_only`、`verify_parallel_styled` 與 `assert_tree_style_clean` 交叉核對；每段配獨立 mutation spec 驗證測試覆蓋。

### 分階段

每段開始前只確認該段要決定的選項，完成並通過全工作區測試與審核後可獨立階段 merge 回 `main`：

1. **第 1 段（`revert`、`revert-layer` 與 `all` shorthand）**：已確認 **1A-a**、**1B-a**；落地 `CssWideKeyword::{Revert, RevertLayer}`、`Shorthand::All`、`CssPropertyValueSet` `u16` flags、高到低惰性 rollback（一般 longhand、`font-size`、`cascade_inherited_only`、`cascade_highlight`、custom properties + `var()`），更新既有 WPT 期待與匯入 `css/css-cascade/` revert 測項。
2. **第 2 段（`@layer` Cascade Layers 與 CSSOM）**：已確認 **2A-a**；落地 `@layer` block／statement 解析與局部層樹、`TreeScope` `CascadeLayerMap` 合併（含大 sheet／ShadowRoot 共享與 `@keyframes` 層序）、`CascadePriority`/`CachedBlock` 零膨脹 `layer: u16`、`rule_set_invalidation`、`FlatTree` 平行串接、`CSSLayerBlockRule`／`CSSLayerStatementRule` CSSOM 與 DevTools `inspector`/`css_agent` 走入 `LayerBlock`，匯入 `css/css-cascade/` layer 測項。
3. **第 3 段（CSS Nesting、`CSSNestedDeclarations`、`CSSStyleRule : CSSGroupingRule` 與 DevTools）**：已確認 **3A-a**、**3B-a**；落地 Nesting parser 與 `CSSNestedDeclarations`、`SelectorList::replace_parent_selector` 展平與單分支 `:is()` 分桶、`ActiveRule`/`BlockSource`/`CachedBlock` 轉用 `Arc<CssPropertyValueSet>`（維持 16 B）、`CSSStyleRule` 繼承 `CSSGroupingRule`、巢狀 `insertRule`＋URL 解析、`css::inspector`/`css_agent` 支援與 `css/css-nesting/` WPT 匯入。

## 缺點

- **CSS Nesting 解析與錯誤恢復邊界細節繁多**：`cssparser` 雖提供 `RuleBodyParser`，但宣告與選擇器歧義（例如 `foo:hover {}` vs `foo: bar;`、`--custom: {}`、無效巢狀選擇器與後續裸宣告如何切分 `CSSNestedDeclarations`）、`CSSStyleRule.selectorText` 隱式 `&` 序列化以及 `insertRule` 在巢狀內的合法性檢查，必須逐條對照 WPT `css/css-nesting/` 驗證。
- **`@layer` 順序變動採保守整份重算**：新增或調整 `@layer` 宣告順序會影響整個 TreeScope 的優先序，第 2 段採退回 `Everything`（與 Blink 在 layer map 變動時重建一致），不另做細粒度跨層 diff。
- **尚未包含 `@import ... layer(...)` 與 `@property`**：部分 `css/css-cascade/` WPT（涉及 `@import` 或 registered custom property）仍須待後續 RFC 補齊。

## 理由和其他做法

完整分析見 `details.md`：

- **為何將 `revert`/`revert-layer`、`@layer` 與 CSS Nesting 放進同一份分三段 RFC**：三者共用同條管線（`CssRule`、`RuleSet`、`CascadePriority`、`CachedBlock`、`CSSGroupingRule`、`css::inspector`/`css_agent`）且彼此直接交互（`revert-layer` 驗證需 `@layer`、`@layer` 可嵌於巢狀規則內、巢狀 `@layer` 內裸宣告產出 `CSSNestedDeclarations`），一次設計好零膨脹結構佈局可避免 `CachedBlock`／`ActiveRule`／`CssRule` 反覆重寫三次。
- **為何先做第 1 段 `revert`/`revert-layer` 再做 `@layer` 再做 Nesting**：由底層值語意 → 層疊優先序 → 規則樹巢狀化逐層遞進，每段皆可獨立驗收與階段 merge，風險最低。

## 先例

- **Chrome / Blink**：參考 `RuleSet::CascadeLayer` 局部層樹＋`CascadeLayerMap` 跨表合併、`CascadePriority::ForLayerComparison`（inline `!important` 勝過 `@layer` `!important`、presentational hints 為 Author 最低隱式層）、`CSSNestedDeclarations`（沿用外層原始 selector 與 specificity）與單分支 `:is()` 桶提取。
- **Firefox / Stylo**：同採 per-sheet layer tree＋per-scope 層序映射，以及 `selectors` crate 的 `ParseRelative::ForNesting`／`replace_parent_selector`（machopo 直接使用同一套上游 `selectors 0.40.0` 原語）。
- **Safari / WebKit**：同採 2024 修訂版 `CSSNestedDeclarations` 與 `CSSStyleRule : CSSGroupingRule`。

## 已決定的事項

1. **2026-12-06（整體方向接受）**：以單一 RFC 分三段落地 `revert`/`revert-layer`（含 `all`）→ `@layer` → CSS Nesting／`CSSNestedDeclarations`／`CSSStyleRule : CSSGroupingRule`，維持 100% 純 safe Rust、熱路徑零結構膨脹並相容既有雙表 MPC 與多核 `FlatTree`；`@import`、`@property`、`@scope`、`@starting-style` 與 `revert-rule` 不在本 RFC 範圍內。
2. **2026-12-06（第 1 段 決定 1A 選 1A-a）**：維持高到低單趟 `blocks.iter().rev()` 掃描＋`Declared` 位元圖，透過 `CssPropertyValueSet` 擴為 `u16` 的 `FLAG_HAS_REVERT` 與惰性稀疏 `RevertCutoff` 表處理一般 longhand、`font-size`、`cascade_inherited_only` 與 `cascade_highlight` 回退（僅在自訂屬性含 `var()` 或 `revert*` 時借鏡 Blink `CascadeMap::CustomMap` 保留每變數分層候選鏈）；不選恢復 4 KiB 勝出表或雙趟掃描的 1A-b，以避免倒退無 `revert` 路徑效能。
3. **2026-12-06（第 1 段 決定 1B 選 1B-a）**：於第 1 段一併補上 `Shorthand::All`（僅收 CSS-wide keyword 與 `var()`，依 CSS Logical Properties 1 § 1 展開除 `Direction`/`UnicodeBidi` 外的全部 `LonghandId` 且邏輯在前、物理在後，`removeProperty("all")` 依 `is_affected_by_all()` 一併移除，並於 `css_text`／`all_shorthand_value` 加 O(1) 長度閘門支援單趟 O(N) 合併序列化為 `all: <keyword>;`）；不選延後實作 `all` 的 1B-b，以直接涵蓋實戰 reset 用法與既有／新增 `all` WPT。實作中同步將 presentational hints 設為獨立 `CascadePriority::LEVEL_PRESENTATIONAL_HINTS` 層級（位於 UA normal 與所有 Author 規則之間），確保 shadow `:host` 勝過 hints 且 `revert`／`revert-layer` 行為精準符合規範。
4. **2026-12-06（第 2 段 決定 2A 選 2A-a）**：每個 `RuleSet` 建構局部 `CascadeLayer` 樹並將 `local_layer: u16` 放入 `ActiveRule` 現有 4 B padding（維持 16 B）、`@keyframes` 改依 `(name, local_layer)` 記錄最後一條；`PinnedRuleIndex` 維持不可變與跨大 sheet／`ShadowRoot` 共享；TreeScope 收集時合併出 `CascadeLayerMap`（post-order DFS 排定 `1..=65534`、unlayered 為 `u16::MAX`）並產生每份 index 的 `Option<Arc<[u16]>>` 映射交由 `Source`、`ParallelShared` 與 `find_keyframes` 使用；層結構／順序改變時保守退回 `SheetsChange::Everything`／`every_element()`，層結構不變僅改區塊內規則則保留細粒度失效；CSSOM 新增 `CSSLayerBlockRule : CSSGroupingRule`（`name`）與 `CSSLayerStatementRule : CSSRule`（`nameList` 直接複用 `FrozenStrings`），兩者 `type == 0`，同步補齊 `dom_wasm` golden WIT 與 `inspector`/`css_agent` 進入 `LayerBlock`。不選烘焙全域層序進 `RuleIndex` 的 2A-b，以保住大 sheet 與多 `ShadowRoot` 的索引共享。
5. **2026-12-06（第 3 段 決定 3A 選 3A-a）**：`StyleRule` 新增 `rules: Vec<CssRule>` 並將 `block` 改為 `Arc<CssPropertyValueSet>`，新增 `CssRule::NestedDeclarations(Arc<NestedDeclarationsRule>)`；Parser 採 `cssparser 0.37` `RuleBodyParser` 與 `selectors 0.40` `ParseRelative::ForNesting`（`parse_parent_selector() = true`，已核對 WPT `css/css-nesting/parsing.html` 預期相對／隱式巢狀選擇器保留顯式 `&`），將子規則後或巢狀條件／`@layer` 規則內連續裸宣告包裝為 `CSSNestedDeclarations`，`insertRule` 依 `parent` 鏈判斷巢狀上下文並先以 `url_context` 解析 `url()` 再寫入樹；`RuleSet` 展平時巢狀 `StyleRule` 採 `SelectorList::replace_parent_selector`，`CSSNestedDeclarations` 直接沿用最近外層 `StyleRule` 展開後的原始 selector list（不包 `:is()`，保留原 specificity 與 pseudo-element）；`ActiveRule`、`BlockSource::Rule` 與 `CachedBlock` 改持 `Arc<CssPropertyValueSet>`（`ActiveRule` 與 `CachedBlock` 皆維持 16 B 零膨脹），原始規則參照放冷路徑平行 `origins` 陣列、展開選擇器放稀疏表 `expanded_selectors`（無 Nesting 時 0 byte 配置）；`CSSStyleRule` 改繼承 `CSSGroupingRule`、`CSSNestedDeclarations : CSSRule`（`type == 0`、`style` + `[PutForwards=cssText]`），`css::inspector` 與 `css_agent` 走入 `Style` 子規則與 `NestedDeclarations`。不選每次重建合成臨時 `Arc<StyleRule>` 的 3A-b，以避免 clone 宣告集、破壞 MPC `Arc::ptr_eq` 與 DevTools `rule_path` 反查。
6. **2026-12-06（第 3 段 決定 3B 選 3B-a）**：在 `crates/style/src/rule_index.rs` 擴充單分支 `:is(compound)`（如 `.card { &:hover {} }` 展開成 `:is(.card):hover`）遞迴提取 `id`／`class`／`tag`／`attr` 桶鍵（跨 `:is()` 邊界保守停用首 op 略過），由既有 debug `verify_only` 核對正確性；不選落入 `other` 桶線性掃描的 3B-b，以避免大量使用 CSS Nesting 的頁面比對退化。

## 待決定

目前全部三段設計決定均已確認，無待決事項。

## 之後的可能

- **`@import`（含 `layer(...)` 與 `supports(...)`）**：補上外部樣式表遞迴載入後，直接掛進本 RFC 的 `CascadeLayer` 樹與 `CSSImportRule.layerName`。
- **`@property` / `CSS.registerProperty`**：補上型別化 custom property 後，讓 `css-variables/` 剩餘 registered `revert`／`revert-layer` 測試全數轉綠並支援自訂屬性動畫。
- **DevTools `CSS.getLayersForNode` 與 `RuleMatch.layers` / `nestingSelectors`**：擴充 CDP 回應欄位供 DevTools Styles 面板顯示完整層級樹。
- **CSS Color 4/5（`hsl`/`oklch`/`color-mix`/`light-dark`）與獨立 `translate`/`rotate`/`scale`**：補完與 `@layer`＋Nesting 最常搭配使用的現代 CSS 配色與變換特性。
