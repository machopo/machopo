# RFC 0163：CSS `@layer`、`revert`／`revert-layer` 與 CSS Nesting

- 開始日期：2026-12-06
- 狀態：✅ 已完成：2026-12-06
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

補齊現代 CSS 最常導致真實網站整段樣式消失的三項層疊與語法核心——**`revert`／`revert-layer`（含 `all` shorthand）**、**`@layer`（Cascade Layers）** 與 **CSS Nesting（含 `&`、相對選擇器、巢狀規則與 `CSSNestedDeclarations`）**，連同完整 CSSOM（`CSSLayerBlockRule`、`CSSLayerStatementRule`、`CSSNestedDeclarations`、`CSSStyleRule` 改繼承 `CSSGroupingRule`）與 DevTools `CSS.getMatchedStylesForNode` 支援。

實作維持 **100% 純 safe Rust** 與 **零結構膨脹** 熱路徑不變式（`CascadePriority` 維持 24 B、`ActiveRule` 維持 16 B、`CachedBlock` 維持 16 B、`CssPropertyValueSet` 維持 32 B、`HotEntry`/`ColdEntry` 維持 24/20 B、`dom::CssRule` GC 物件不變），完整相容雙表 `MatchedPropertiesCache`（full＋partial hit）與按需 `FlatTree` 多核平行重算。三段（`revert`／`revert-layer` 與 `all` → `@layer` → CSS Nesting）均已落地，驗收與測試結果見 `progress.md`，剩餘未實作項目記於 `docs/limitations.md`。

## 動機

完成前，[crates/css/src/stylesheet.rs](../../crates/css/src/stylesheet.rs) 只認識 `@media`、`@supports` 與 `@keyframes`，其餘 at-rule 與樣式規則內的巢狀規則一律被 parser **整塊丟棄**，且 CSS-wide 關鍵字缺少 `revert`／`revert-layer`、shorthand 缺少 `all`：

1. **現代網站直接整段失去樣式**：Tailwind v4（全面以 `@layer theme, base, components, utilities;` 與 `@layer ... { ... }` 包裝）、GitHub、MDN 與多數現代元件庫廣泛使用 `@layer` 與 CSS Nesting；缺乏個別視覺屬性頂多缺特效，但缺乏 `@layer` 與 Nesting 會讓整個樣式區塊蒸發。
2. **既有 WPT 與現有架構就位**：
   - `css/cssom/`、`css/css-variables/`、`css/css-backgrounds/`、`css/css-ui/`、`css/css-text/`、`css/css-pseudo/`、`css/css-display/` 等已收錄 WPT 中有多筆因缺 `revert`、`revert-layer`、`@layer`、`CSSStyleRule : CSSGroupingRule` 與 `&` 而失敗；上游 `css/css-cascade/` 與 `css/css-nesting/` 亦一併納入回歸驗證。
   - 現有相依套件 `cssparser 0.37.0`（`RuleBodyParser` 與 `rule_without_block`）與 `selectors 0.40.0`（`Component::ParentSelector`、`ParseRelative::ForNesting`、`SelectorList::replace_parent_selector`）均已原生支援，且 `crates/style/src/matcher.rs` 已將 `Component::ParentSelector` 編譯為 `Op::Scope`、`dom_api`/`dom_js` 已內建 `FrozenStrings`（`FrozenArray<DOMString>`）。
   - 承接 `RuleIndex`／`BytecodeStore`／`MatchedPropertiesCache`／`FlatTree` 架構，趁結構清晰時將層序與巢狀語意一次對齊。

**達成範圍**：

- CSS Cascade 5 的 `revert`、`revert-layer`（一般屬性、custom properties 與 `var()` 展開後產出、`::selection` highlight、keyframe／Web Animations 與 `all` shorthand）及 `@layer`（block／statement／匿名層／點分巢狀層名、TreeScope 跨表合併、normal 與 `!important` 反向層序、`@keyframes` 依層序勝出、CSSOM 與 invalidation）。
- CSS Nesting 1（含 2024 修訂版 `CSSNestedDeclarations`）：`&` 選擇器（含頂層退化為 `:scope` 且 specificity 為 0）、隱式前置 `&` 與開頭 combinator、巢狀 style rule 與巢狀 `@media`/`@supports`/`@layer`、裸宣告包裝為 `CSSNestedDeclarations`、`CSSStyleRule` 改繼承 `CSSGroupingRule`、`insertRule` 巢狀上下文與 `selectorText` 序列化、以及單分支 `:is()`/`:where()` 桶索引優化。
- 對未用 `@layer`／`revert`／Nesting 的頁面維持零結構膨脹與零額外熱路徑配置，並保留全部 debug build 交叉檢查（`MatchedPropertiesCache`、`verify_only`、`verify_parallel_styled`）與 `sanity.py` 全 7 項檢查。

**不在範圍內**（現行限制見 `docs/limitations.md`）：

- **`@import`（含 `@import ... layer(...)`）**：牽涉外部樣式表遞迴網路載入與 parser blocking，留待獨立 RFC；本設計已預留 layer 樹介面。
- **`@property` / `CSS.registerProperty`**（型別化自訂屬性）、**`@scope`**、**`@starting-style`**。
- **CSS Cascade 6 的 `revert-rule`**（尚為草案）。
- **瀏覽器 `User` origin**（machopo 僅有 `UserAgent` 與 `Author` 兩個 origin，故 Author 層級的 `revert` 直接回退至 `UserAgent`）。
- **DevTools 新增 `CSS.getLayersForNode` CDP 指令**（既有 `CSS.getMatchedStylesForNode` 與 `css::inspector` 已完整走進 `@layer`、巢狀規則與 `NestedDeclarations`，保留正確 range 與宣告文字）。

**已於 `docs/limitations.md` 移除或更新的限制**：

- 「Parser 和載入」：移除「沒有 `@layer`」與「也沒有 CSS nesting」（`@import`、`@namespace`、`@container`、`@property` 仍保留）。
- 「Style」：
  - CSS-wide 關鍵字移除「沒有 `revert`、`revert-layer`」；
  - 自訂 property 移除「自訂 property 的 `revert`、`revert-layer` 也沒有」；
  - stylesheet 的 CSSOM 更新反映支援 `@layer`（`CSSLayerBlockRule`、`CSSLayerStatementRule`）、巢狀規則、`CSSNestedDeclarations` 與 `CSSStyleRule : CSSGroupingRule`。

## 最終設計概要

對網頁作者而言：

- `@layer reset, base, components;` 與 `@layer base { ... }`（含匿名 `@layer { ... }`、點分 `@layer a.b { ... }` 與巢狀 `@layer`）照 CSS Cascade 5 運作：同 TreeScope（document 或單一 shadow root）跨所有 `<style>`、`<link>` 與 `adoptedStyleSheets` 依首次宣告順序排層；一般宣告後層勝前層、無層勝有層、`!important` 則完全反向（前層勝後層、有層勝無層）；inline `style` 在所有 author layer 之上（含 `!important`）；presentational hints 在所有 author layer 之下（高於 UA normal）；`@keyframes` 同樣遵守層序。
- 宣告值（含 `all` shorthand、自訂屬性與 `var()` 展開結果）接受 `revert`（回退至前一個 origin，即 UA）與 `revert-layer`（回退至同 origin 前一個 cascade layer，在最底層時落回 presentational hints → UA）。
- 樣式規則內可寫 `&`、相對選擇器（`> .item`、`+ p`）、隱式巢狀規則（`.card { .title { ... } }`）、巢狀 `@media`/`@supports`/`@layer` 以及穿插在子規則之後或巢狀條件規則內的裸宣告（包裝為 `CSSNestedDeclarations`，沿用外層原始 selector list 與各自 specificity）；`CSSStyleRule` 繼承 `CSSGroupingRule`，支援 `cssRules`、`insertRule()`、`deleteRule()`。

對維護 `css`、`style_resolver`、`style`、`dom`、`dom_api` 與 `renderer` 的開發者而言（詳見 `details.md`）：

- **零膨脹核心結構**（均由編譯期 `size_of` 斷言鎖定）：
  - `CssPropertyValueSet::flags` 由 `u8` 擴為 `u16`（利用原有 7 B padding，仍 32 B），新增 `FLAG_NORMAL_REVERT` 與 `FLAG_IMPORTANT_REVERT`（`has_revert(important)`）；
  - `CascadePriority` 在原有 6 B padding 塞入 `layer: u16`（仍 24 B），排序序為 `level → tree → style_attribute → layer → specificity → order`，並以獨立 `LEVEL_PRESENTATIONAL_HINTS` 分隔 UA normal 與 Author normal（含 Shadow DOM `:host`）；
  - `ActiveRule` 改持 `Arc<CssPropertyValueSet>` 並在原有 4 B padding 塞入 `local_layer: u16`（仍 16 B），原始規則參照置於冷路徑平行 `origins: Vec<ActiveRuleOrigin>`、展開選擇器置於稀疏表 `expanded_selectors: FxHashMap<u32, Arc<SelectorList<Impl>>>`（無 Nesting 樣式表 0 配置）；
  - `CachedBlock` 改持 `Arc<CssPropertyValueSet>` 並在 enum payload 塞入 `layer: u16`（仍 16 B），維持多 shadow root 與 `revert-layer` 下的 MPC 正確性。
- **跨表不可變 `PinnedRuleIndex` 共享不變式**：`RuleSet` 與 `PinnedRuleIndex` 僅記**局部**層樹（`CascadeLayerTree`）與 `local_layer: u16`，維持 100% `Send + Sync` 且可跨 shadow root 與大 sheet 快取共享；`is_large_rule_list` 遞迴計入 `@layer` 與巢狀 `StyleRule` 子規則；TreeScope 收集時才合併出 `CascadeLayerMap` 並給各 `Source` 一份輕量 `Option<Arc<[u16]>>` 映射表（無 `@layer` 時為 `None`）。
- **CSSOM 預先解析 `url()` 不變式**：`dom_api` 的 `insert_rule` 傳入 `url_context` 給 `CssRule::insert_rule_in_context`（內部呼叫 `resolve_rule_urls`）、`set_rule_block` 直接呼叫 `CssPropertyValueSet::resolve_urls`，在寫入 `StyleSheetContents` 前完成解析，避免 `StyleSheetContents::with_rules` 事後替換整條祖先 `Arc` 鏈而破壞已快取 `dom::CssRule` 的 `Arc::ptr_eq`。

## 各段設計與選項紀錄

### 第 1 段：`revert`、`revert-layer`（含 `all` shorthand）與 `cascade.rs` 回退機制

改動模組：`crates/css/src/{canvas,computed,properties,property_set,serialize,variables}.rs`、`crates/style_resolver/src/cascade.rs`、`crates/style/src/{lib,parallel}.rs`。

#### 選項 1A：`cascade_as`／`cascade_inherited_only` 如何處理 `revert` 與 `revert-layer`（採 **1A-a**）

| 選項 | 做法 | 優缺點與成本 | 與 Chromium 等瀏覽器對照 |
| --- | --- | --- | --- |
| **1A-a（採用）** | 維持既有高到低單趟 `blocks.iter().rev()` 掃描＋`Declared` 32 B 位元圖；`CssPropertyValueSet::flags` 擴為 `u16` 增設 `FLAG_NORMAL_REVERT`／`FLAG_IMPORTANT_REVERT`（`has_revert`，0 膨脹）；僅當實際遇到 `revert`／`revert-layer`（含 `var()` 展開後）時，在惰性 `RevertCutoffs`（內嵌 `SmallVec<[(LonghandId, RevertCutoff); 8]>`，超過 8 筆升級為固定表 `Option<Box<[Option<RevertCutoff>; LonghandId::COUNT]>>`）記下該物理屬性的回退門檻（`revert` → 跳至更低 origin；`revert-layer` → 跳過相同 `(level, tree, style_attribute, layer)`）而不先寫入 `seen` 與 `AuthorStyled`，等掃到低於門檻的第一筆有效宣告才套用並標記；`font-size` 於 `own_variables` 算完後掃描 `has_font_size` 區塊並套用同套 cutoff；自訂屬性 `--*` 在偵測到 `var()` 或 `revert*` 時則借鏡 Blink `CascadeMap::CustomMap` 保留每變數分層候選鏈（支援 `var()` 展開出 `revert`/`revert-layer` 後回退並維持 cycle detection）；`cascade_inherited_only`（partial hit）與 `cascade_highlight`（`::selection`）共用同套 cutoff 邏輯 | 無 `revert` 元素完全零開銷、零配置，守住既有效能；無須帶回 4 KiB 勝出表；既有 debug build MPC 全量重算比對直接守住正確性 | **Blink** `StyleCascade` 以 `CascadeMap`＋平坦陣列索引串列 `CascadePriorityList`（同層原地覆蓋 head，僅跨層／跨 origin 才推新節點）搭配 `FindRevert`／`FindRevertLayer`（`ForLayerComparison`）回查；**Stylo** 依 `CascadeLevel`/`LayerOrder` 過濾。machopo 的 `blocks` 已按完整優先序排妥，反序＋惰性 cutoff 對一般 longhand 與 Blink 回查 100% 等價且零勝出表開銷，僅在自訂屬性層保留迷你候選鏈 |
| **1A-b** | 恢復 4 KiB 勝出表（或改雙趟先蒐集勝出者再套用） | 程式碼寫法略直觀，但直接倒退 `cascade_as` 記憶體與 L1 效率，無必要 | 接近舊版實作，不符 machopo 現行高到低直套架構 |

#### 選項 1B：是否在第 1 段一併補上 `all` shorthand（採 **1B-a**）

| 選項 | 做法 | 優缺點與成本 | 與 Chromium 等瀏覽器對照 |
| --- | --- | --- | --- |
| **1B-a（採用）** | 在 `crates/css/src/properties.rs` 新增 `Shorthand::All`（僅接受 CSS-wide keyword 與 `var()`），依 CSS Logical Properties 1 § 1 展開至除 `Direction` 與 `UnicodeBidi` 外全部 `LonghandId`（邏輯屬性在前、物理屬性在後，使 `all: inherit;`＋全部 longhands 寫入時於 `css_text` 正確合併且覆寫既有邏輯宣告；`removeProperty("all")` 同樣依 `is_affected_by_all()` 清除並保留 `direction`/`unicode-bidi`/`--*`）；`CssPropertyValueSet::css_text` 與 `all_shorthand_value` 先以 O(1) 長度閘門跳過未滿目標數之宣告列並以單趟 O(N) 檢查（同時正確排除額外自訂屬性干擾），全數吻合時合併序列化為 `all: <keyword>;` 並支援 `getPropertyValue("all")` 與 `CSS.supports("all: revert")` | 改動集中在 `properties.rs`／`property_set.rs`／`serialize.rs`／`computed.rs`；直接打通實戰最常見的 `all: revert`／`all: revert-layer`／`all: unset` reset 用法與相關 WPT | 與 CSS Cascade 4/5、CSS Logical Properties 1 § 1 及 **Blink** `IsAffectedByAll()`／`StylePropertySerializer` 語意一致 |
| **1B-b** | 本 RFC 不做 `all` shorthand | 略少幾十行程式，但大量 `css-cascade` revert WPT 與實戰 reset 寫法無法運作 | 缺少 CSS Cascade 4 基本 shorthand |

---

### 第 2 段：`@layer`（Cascade Layers、TreeScope 層序合併、`@keyframes` 與 CSSOM）

改動模組：`crates/css/src/{lib,stylesheet,rule_set,inspector}.rs`、`crates/style/src/{lib,rule_set_invalidation,shadow_sheets,parallel}.rs`、`crates/dom/src/cssom.rs`、`crates/dom_api/src/{interfaces,typed,cssom}.rs`、`crates/renderer/src/render_thread/css_agent.rs`。

#### 選項 2A：TreeScope 跨表 `@layer` 層序與 `PinnedRuleIndex` 共享模型（採 **2A-a**）

| 選項 | 做法 | 優缺點與成本 | 與 Chromium 等瀏覽器對照 |
| --- | --- | --- | --- |
| **2A-a（採用）** | 每個 `RuleSet` 建構局部 `CascadeLayerTree`（記錄具名／點分／匿名層宣告序；無效 `@media`/`@supports` 內不註冊），將 `local_layer: u16` 塞入 `ActiveRule` 原有 4 B padding、`@keyframes` 改存 `(name, local_layer)` 最後一條；`PinnedRuleIndex` 保持 100% 不可變且可跨 `ShadowRoot` 與大 sheet 快取共享。在 `StyleEngine::collect_sheets` 與 `ShadowScopes::collect` 合併該 TreeScope 所有 active index 的局部層樹為 `CascadeLayerMap`（post-order DFS 排定 `1..=65534`、unlayered=`u16::MAX`），產出每份 index 的 `Option<Arc<[u16]>>` 映射（無 `@layer` 為 `None` 零成本）交給 `Source`、`ParallelShared` 與 `find_keyframes`；`CascadePriority::layer: u16`（`!important` 反轉 `!layer`；`style_attribute` 排在 `layer` 之前）；`CachedBlock` 塞入 `layer: u16` 維持 16 B；層結構／順序變動（含匿名層或 statement 變動）時 `RuleSetInvalidation` 保守退回整份／整棵 shadow tree 重算，僅改具名層內規則則保留細粒度失效；CSSOM 新增 `CSSLayerBlockRule : CSSGroupingRule`（`name`）與 `CSSLayerStatementRule : CSSRule`（`nameList: FrozenStrings`），兩者 `type == 0` | 完整保留大 sheet 與多 shadow root 共用 `PinnedRuleIndex` 的記憶體與效能紅利；`ActiveRule`/`CascadePriority`/`CachedBlock` 全數零膨脹；對無 `@layer` 頁面零額外分支成本；完全 `Send + Sync` 直通 `FlatTree` 多核平行 | 直接對齊 **Blink** `RuleSet::CascadeLayer` 局部樹＋`ScopedStyleResolver`/`CascadeLayerMap` TreeScope 合併與 `CascadePriority` layer 位元；**Stylo** 同採 per-sheet layer tree＋per-scope `CascadeLayerMap` 映射 |
| **2A-b** | 把最終 `scope_layer_order` 直接烘焙進 `RuleIndex` | 破壞大 sheet 快取與 shadow root 同內容 `PinnedRuleIndex` 共享，新增或重排任一層都要重建整份 index | 較差，Blink／Stylo 皆不採此做法 |

---

### 第 3 段：CSS Nesting、`CSSNestedDeclarations`、`CSSStyleRule : CSSGroupingRule` 與 DevTools／WPT 整合

改動模組：`crates/css/src/{lib,selector,stylesheet,rule_set,inspector}.rs`、`crates/style_resolver/src/cascade.rs`、`crates/style/src/{lib,rule_index,rule_set_invalidation,parallel}.rs`、`crates/dom/src/cssom.rs`、`crates/dom_api/src/{interfaces,typed,cssom,css_style,css_style_sheet}.rs`、`crates/renderer/src/render_thread/css_agent.rs`。

#### 選項 3A：巢狀規則與 `CSSNestedDeclarations` 的資料模型與 `BlockSource`／`CachedBlock` 表示（採 **3A-a**）

| 選項 | 做法 | 優缺點與成本 | 與 Chromium 等瀏覽器對照 |
| --- | --- | --- | --- |
| **3A-a（採用）** | (1) `StyleRule` 新增 `rules: Vec<CssRule>`，將 `block` 改為 `Arc<CssPropertyValueSet>`，新增 `CssRule::NestedDeclarations(Arc<NestedDeclarationsRule>)`（持有 `block: Arc<CssPropertyValueSet>`）；`StyleRule` 本體保留原始 selector 供 CSSOM `selectorText`（相對／隱式巢狀保留顯式 `&` 對齊 Chrome／WPT）與重編譯。(2) `NestedBodyParser` 使用 `cssparser 0.37` `RuleBodyParser`（交易式回溯避免 `color:hover {}` 洩漏宣告）與 `selectors 0.40` `ParseRelative::ForNesting`＋`parse_parent_selector() = true`（`@supports selector(...)` 維持 `ParseRelative::No`），將首條保留子規則後或巢狀 `@media`/`@supports`/`@layer` 內的連續裸宣告包為 `CSSNestedDeclarations`，並拒絕巢狀 statement `@layer` 與 `@keyframes`；`insertRule` 沿 `parent` 鏈判斷巢狀上下文、回報 `HierarchyRequestError`，並先以 `url_context` 解析 `url()`。(3) `RuleSet` 展平時，巢狀 `StyleRule` 以 `SelectorList::replace_parent_selector` 展開 `&`（重算 specificity 並剝除父規則 pseudo-element），`CSSNestedDeclarations` 直接沿用最近外層 `StyleRule` 展開後的**原始 selector list**（不包 `:is()`，保留各分支原 specificity 與 `::before`）。(4) `BlockSource::Rule`、`CachedBlock` 與 `ActiveRule` 改持 `Arc<CssPropertyValueSet>`（`CachedBlock` 與 `ActiveRule` 皆維持 16 B），原始規則參照放冷路徑平行 `origins` 陣列、展開後 `selectors` 放稀疏表 `expanded_selectors`（無 Nesting 0 byte 配置）；`CSSStyleRule` 改繼承 `CSSGroupingRule`，`css::inspector`（前導 `block` 止於首條保留子規則並略過被丟棄巢狀規則）與 `css_agent` 走入 `Style` 子規則與 `NestedDeclarations` | 精確符合 2024 CSS Nesting 1 規範（含 `CSSNestedDeclarations` specificity 與 pseudo-element 語意）；`CachedBlock` 與 `ActiveRule` 零膨脹且 `Arc::ptr_eq` 跨重建穩定；DevTools 完整反查巢狀規則與 range；無須複製宣告集 | 直接對齊 **Blink**（Chrome 130+ `CSSNestedDeclarations`、`StyleRule` 持有 child rules、selector nesting desugar）與 **Gecko／WebKit** 現行實作 |
| **3A-b** | 在 `RuleSet` 展平時為每筆 `CSSNestedDeclarations` 合成臨時 `Arc<StyleRule>`，維持 `CachedBlock` 存 `Arc<StyleRule>` | 每次 `RuleSet` 重建都 clone 一份宣告集且破壞 MPC `Arc::ptr_eq` 命中，DevTools `rule_path` 亦對不回真實規則 | 不符合 Blink／Stylo 實作方式 |

#### 選項 3B：`RuleIndex` 是否展開單分支 `:is(compound)` 進對應桶（採 **3B-a**）

| 選項 | 做法 | 優缺點與成本 | 與 Chromium 等瀏覽器對照 |
| --- | --- | --- | --- |
| **3B-a（採用）** | 在 `crates/style/src/rule_index.rs` 以 `extract_single_is_keys` 遞迴展開單分支 `:is()`/`:where()`（如 `.card { &:hover {} }` 展開成 `:is(.card):hover`）提取 `id`／`class`／`tag`／`attr` 桶鍵與 `subject_bloom`（跨 `:is()` 邊界停用 `SkipKey`）；純 `:host` 入 `host` 桶，混合 `:is(:host, .a)` 則同步補推 `subject_bloom = 0` 項目至 `host` 桶 | 改動集中且由既有 debug `verify_only` 核對；避免大量使用 CSS Nesting 的現代頁面在 `other` 桶線性掃描退化 | **Blink** `RuleSet::FindBestRuleSetAndAdd` 會拆解單一引數 `:is()` 提取最優桶鍵；**Stylo** 同理 |
| **3B-b** | 不動分桶邏輯，讓非 tag-union 的 `:is()` 嵌套規則進 `other` 桶 | 實作略省幾十行，但 `.cls { &:hover {} }` 類規則在每個元素都會進入 `other` 桶比對 | 落後 Blink／Stylo 對 Nesting 規則的桶最佳化 |

---

## 實作踩過的坑與關鍵修正

1. **Presentational hints 優先序層級**：起初若僅用 `layer = 0` 與 Author normal 共用 `level`，Shadow DOM `:host` 與 `revert-layer` 邊界易與 author 規則混淆；改設獨立 `CascadePriority::LEVEL_PRESENTATIONAL_HINTS`（介於 UA normal 與 Author normal 之間）後一次理清。
2. **第 1 段 mutation test 抓出的兩處邊界 bug**：`all_shorthand_value` 合併判斷原先漏計額外自訂屬性；`compute_element_variables` 對同層非 `var()` 自訂屬性誤提前 finalize，隱藏較早層供 `revert-layer` 回退的候選值。兩者皆已修正並補上單元測試。
3. **大型 `@layer`／巢狀樣式表快取漏網**：`group_sheets` 原僅看頂層 `rules().len()`，導致整張表包在少數 `@layer` 或頂層 `StyleRule` 內時無法命中 `large_indexes` 快取；已改以 `is_large_rule_list` 遞迴計數（涵蓋 `Media`、`Supports`、`LayerBlock` 與 `Style`）。
4. **COW `Arc::ptr_eq` 與 `resolve_rule_urls` 失配**：`StyleSheetContents::with_rules` 若在插入規則後才遞迴解析 `url()`，會替換整條祖先 `Arc` 鏈，使 `dom::CssRule` 快取的舊 `Arc` 在後續 `.style` 修改時 `Arc::ptr_eq` 靜默失敗；已改於 `dom_api` 的 `insert_rule` 經 `CssRule::insert_rule_in_context`（內部呼叫 `resolve_rule_urls`）與 `set_rule_block` 直接呼叫 `CssPropertyValueSet::resolve_urls`，於寫入樹前先完成解析。
5. **`selectors 0.40.0` `ParseRelative::ForNesting` 序列化與頂層 `&`**：實測確認相對／隱式巢狀輸出顯式 `&`（`> .bar` → `& > .bar`、`.foo` → `& .foo`）與未替換頂層 `&` specificity 為 0 均與 Chrome 及 WPT `css/css-nesting/` 一致，無須自寫後處理。
6. **Inspector 跳過被丟棄巢狀規則**：`declarations_for_inspector` 改為略過 `result.is_err() && slice[range].contains('{')`，避免將無效巢狀規則誤報為錯誤宣告，同時保留合法含 `{` 的自訂屬性（如 `--x: { a };`）。

## 驗收與測試

完整單元測試、整合測試、WPT 匯入與 metadata 變更、100/100 mutation test 結果、workspace 測試與 `sanity.py` 檢查均記於 [`progress.md`](progress.md)。

## 已知取捨與限制

- **`@layer` 順序變動採保守整份重算**：新增、重排 `@layer` statement 或異動匿名層會影響整個 TreeScope 的優先序，採退回 `SheetsChange::Everything`／`every_element()`（與 Blink 重建 layer map 一致）；僅改具名層內規則仍保留細粒度失效。
- **未包含之關聯規格**：`@import`（含 `layer(...)`）、`@property`、`@scope`、`@container`、`@starting-style` 與 `revert-rule` 仍記於 `docs/limitations.md`。

## 理由和其他做法

完整前期盤點見 `details.md`：

- **將三項放進同一份分三段 RFC**：三者共用同條管線（`CssRule`、`RuleSet`、`CascadePriority`、`CachedBlock`、`CSSGroupingRule`、`css::inspector`/`css_agent`）且彼此直接交互（`revert-layer` 需 `@layer`、`@layer` 可嵌於巢狀規則內、巢狀 `@layer` 內裸宣告產出 `CSSNestedDeclarations`），一次規劃零膨脹結構佈局避免 `CachedBlock`／`ActiveRule`／`CssRule` 反覆重寫。
- **依序分三段落地**：由底層值語意（`revert`/`revert-layer`/`all`）→ 層疊優先序（`@layer`）→ 規則樹巢狀化（CSS Nesting）逐層遞進，每段獨立完成 mutation test、WPT 與全工作區驗證。

## 先例

- **Chrome / Blink**：參考 `RuleSet::CascadeLayer` 局部層樹＋`CascadeLayerMap` 跨表合併、`CascadePriority::ForLayerComparison`（inline `!important` 勝過 `@layer` `!important`、presentational hints 為 Author 最低隱式層）、`CSSNestedDeclarations`（沿用外層原始 selector 與 specificity）與單分支 `:is()` 桶提取。
- **Firefox / Stylo**：同採 per-sheet layer tree＋per-scope 層序映射，以及 `selectors` crate 的 `ParseRelative::ForNesting`／`replace_parent_selector`（machopo 直接使用同一套上游 `selectors 0.40.0` 原語）。
- **Safari / WebKit**：同採 2024 修訂版 `CSSNestedDeclarations` 與 `CSSStyleRule : CSSGroupingRule`。

## 已決定的事項

1. **2026-12-06（整體方向接受）**：以單一 RFC 分三段落地 `revert`/`revert-layer`（含 `all`）→ `@layer` → CSS Nesting／`CSSNestedDeclarations`／`CSSStyleRule : CSSGroupingRule`，維持 100% 純 safe Rust、熱路徑零結構膨脹並相容既有雙表 MPC 與多核 `FlatTree`；`@import`、`@property`、`@scope`、`@starting-style` 與 `revert-rule` 不在本 RFC 範圍內。
2. **2026-12-06（第 1 段 決定 1A 選 1A-a）**：維持高到低單趟 `blocks.iter().rev()` 掃描＋`Declared` 位元圖，透過 `CssPropertyValueSet` 擴為 `u16` 的 `FLAG_NORMAL_REVERT`／`FLAG_IMPORTANT_REVERT`（`has_revert`）與惰性 `RevertCutoffs` 表處理一般 longhand、`font-size`、`cascade_inherited_only` 與 `cascade_highlight` 回退（僅在自訂屬性含 `var()` 或 `revert*` 時借鏡 Blink `CascadeMap::CustomMap` 保留每變數分層候選鏈）；不選恢復 4 KiB 勝出表或雙趟掃描的 1A-b，以避免倒退無 `revert` 路徑效能。
3. **2026-12-06（第 1 段 決定 1B 選 1B-a）**：於第 1 段一併補上 `Shorthand::All`（僅收 CSS-wide keyword 與 `var()`，依 CSS Logical Properties 1 § 1 展開除 `Direction`/`UnicodeBidi` 外的全部 `LonghandId` 且邏輯在前、物理在後，`removeProperty("all")` 依 `is_affected_by_all()` 一併移除，並於 `css_text`／`all_shorthand_value` 加 O(1) 長度閘門支援單趟 O(N) 合併序列化為 `all: <keyword>;`）；不選延後實作 `all` 的 1B-b，以直接涵蓋實戰 reset 用法與既有／新增 `all` WPT。實作中同步將 presentational hints 設為獨立 `CascadePriority::LEVEL_PRESENTATIONAL_HINTS` 層級（位於 UA normal 與所有 Author 規則之間），確保 shadow `:host` 勝過 hints 且 `revert`／`revert-layer` 行為精準符合規範。
4. **2026-12-06（第 2 段 決定 2A 選 2A-a）**：每個 `RuleSet` 建構局部 `CascadeLayerTree` 並將 `local_layer: u16` 放入 `ActiveRule` 原有 4 B padding（維持 16 B）、`@keyframes` 改依 `(name, local_layer)` 記錄最後一條；`PinnedRuleIndex` 維持不可變與跨大 sheet／`ShadowRoot` 共享；TreeScope 收集時合併出 `CascadeLayerMap`（post-order DFS 排定 `1..=65534`、unlayered 為 `u16::MAX`）並產生每份 index 的 `Option<Arc<[u16]>>` 映射交由 `Source`、`ParallelShared` 與 `find_keyframes` 使用；層結構／順序改變時保守退回 `SheetsChange::Everything`／`every_element()`，層結構不變僅改區塊內規則則保留細粒度失效；CSSOM 新增 `CSSLayerBlockRule : CSSGroupingRule`（`name`）與 `CSSLayerStatementRule : CSSRule`（`nameList` 直接複用 `FrozenStrings`），兩者 `type == 0`，同步補齊 `dom_wasm` 介面表測試與 `inspector`/`css_agent` 進入 `LayerBlock`。不選烘焙全域層序進 `RuleIndex` 的 2A-b，以保住大 sheet 與多 `ShadowRoot` 的索引共享。
5. **2026-12-06（第 3 段 決定 3A 選 3A-a）**：`StyleRule` 新增 `rules: Vec<CssRule>` 並將 `block` 改為 `Arc<CssPropertyValueSet>`，新增 `CssRule::NestedDeclarations(Arc<NestedDeclarationsRule>)`；Parser 採 `cssparser 0.37` `RuleBodyParser` 與 `selectors 0.40` `ParseRelative::ForNesting`（`parse_parent_selector() = true`，已核對 WPT `css/css-nesting/parsing.html` 預期相對／隱式巢狀選擇器保留顯式 `&`），將子規則後或巢狀條件／`@layer` 規則內連續裸宣告包裝為 `CSSNestedDeclarations`，`insertRule` 依 `parent` 鏈判斷巢狀上下文並先以 `url_context` 解析 `url()` 再寫入樹；`RuleSet` 展平時巢狀 `StyleRule` 採 `SelectorList::replace_parent_selector`，`CSSNestedDeclarations` 直接沿用最近外層 `StyleRule` 展開後的原始 selector list（不包 `:is()`，保留原 specificity 與 pseudo-element）；`ActiveRule`、`BlockSource::Rule` 與 `CachedBlock` 改持 `Arc<CssPropertyValueSet>`（`ActiveRule` 與 `CachedBlock` 皆維持 16 B 零膨脹），原始規則參照放冷路徑平行 `origins` 陣列、展開選擇器放稀疏表 `expanded_selectors`（無 Nesting 時 0 byte 配置）；`CSSStyleRule` 改繼承 `CSSGroupingRule`、`CSSNestedDeclarations : CSSRule`（`type == 0`、`style` + `[PutForwards=cssText]`），`css::inspector` 與 `css_agent` 走入 `Style` 子規則與 `NestedDeclarations`。不選每次重建合成臨時 `Arc<StyleRule>` 的 3A-b，以避免 clone 宣告集、破壞 MPC `Arc::ptr_eq` 與 DevTools `rule_path` 反查。
6. **2026-12-06（第 3 段 決定 3B 選 3B-a）**：在 `crates/style/src/rule_index.rs` 擴充單分支 `:is()`/`:where()`（如 `.card { &:hover {} }` 展開成 `:is(.card):hover`）遞迴提取 `id`／`class`／`tag`／`attr` 桶鍵與 `subject_bloom`（跨 `:is()` 邊界停用 `SkipKey`，含 subject `:host` 同步入 `host` 桶），由既有 debug `verify_only` 核對正確性；不選落入 `other` 桶線性掃描的 3B-b，以避免大量使用 CSS Nesting 的頁面比對退化。

## 之後的可能

- **`@import`（含 `layer(...)` 與 `supports(...)`）**：補上外部樣式表遞迴載入後，直接掛進本 RFC 的 `CascadeLayerTree` 與 `CSSImportRule.layerName`。
- **`@property` / `CSS.registerProperty`**：補上型別化 custom property 後，讓 `css-variables/` 剩餘 registered `revert`／`revert-layer` 測試全數轉綠並支援自訂屬性動畫。
- **DevTools `CSS.getLayersForNode` 與 `RuleMatch.layers` / `nestingSelectors`**：擴充 CDP 回應欄位供 DevTools Styles 面板顯示完整層級樹。
- **CSS Color 4/5（`hsl`/`oklch`/`color-mix`/`light-dark`）與獨立 `translate`/`rotate`/`scale`**：補完與 `@layer`＋Nesting 最常搭配使用的現代 CSS 配色與變換特性。
