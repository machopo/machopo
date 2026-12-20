# RFC 0255：CSS `@scope`（CSS Cascading and Inheritance Level 6）

- 開始日期：2026-12-20
- 狀態：✅ 已完成：2026-12-20（確認決定 `1A`–`6A`，三階段全數完成於 Windows 11；驗收、WPT、情境與 33/33 突變測試結果見 `progress.md`）
- 細節：無（主要設計比較、結構版面與與 Chromium／Firefox 對照均收錄於本檔）
- 進度和驗收：`progress.md`

## 摘要

補齊 CSS Cascading and Inheritance Level 6 的 **`@scope`** 規則（含顯式 `<scope-start>`、上下界 `to (<scope-end>)`、無 prelude 隱含 `@scope`、巢狀 `@scope` 與 CSS Nesting／`@layer`／`@media`／`@supports`／`@container` 完整交互）、**proximity（近接性）層疊優先序**、**`CSSScopeRule`** CSSOM 介面（僅對 JS 暴露、複用既有 `dom::CssRule`、`dom_wasm` WIT 零擴張）、**Shadow DOM 邊界與 `host` 桶整合**，以及**精細 Style Invalidation 與 `StylePool` 多核平行重算**。

實作維持 **100% 純 safe Rust**、**零新增 `unsafe`**、**零新增外部 crate**、**零新增 `GcObject`**、**零跨行程 IPC**，守住全部熱路徑結構體大小斷言（`CascadePriority == 24 B`、`ActiveRule == 16 B`、`CachedBlock == 16 B`、`HotEntry == 24 B`、`ColdEntry == 20 B`、`ComputedStyle <= 176 B`），並透過外掛式 `ImplicitScopeRoot` 側表完整保留 `SheetTextCache` 與 `PinnedRuleIndex` 跨元件共享。全案集中在 `css`、`style_resolver`、`style`、`dom`、`dom_api`、`dom_wasm`（僅豁免測試）與 `renderer/src/render_thread/css_agent.rs`，與進行中的 GPU process（RFC 0250）及 XML 文件管線（RFC 0254）近乎零衝突。

## 動機

現況下，[crates/css/src/stylesheet.rs](../../crates/css/src/stylesheet.rs) 已支援 `@media`、`@supports`、`@container`、`@layer`、`@keyframes`、`@font-face`、`@property` 與 CSS Nesting，但遇到 `@scope` 仍會整塊丟棄，造成：

1. **現代元件化樣式缺失**：元件庫與設計系統廣泛以 `@scope (.card) to (.card-slot) { ... }`（donut scope）或內嵌 `<style>@scope { ... }</style>` 隔離元件樣式並利用 proximity 取代繁瑣的 BEM 命名；缺少 `@scope` 會讓整段元件樣式完全蒸發。
2. **既有底座幾乎就緒**：
   - 上游 `selectors 0.40.0` 已原生提供 `ParseRelative::ForScope`、`Component::Scope`、`Component::ImplicitScope` 與 `Selector::has_scope_selector()`，[crates/style/src/matcher.rs](../../crates/style/src/matcher.rs) 已編譯 `Op::Scope`。
   - [crates/style_resolver/src/cascade.rs](../../crates/style_resolver/src/cascade.rs) 的 `CascadePriority`（24 B）正好有 4 B 空閒 padding，可零膨脹容納 16-bit proximity；`MatchedPropertiesCache` 雜湊已排序區塊序列，可直接相容 `@scope`。
   - `FlatTree`（[crates/style/src/parallel.rs](../../crates/style/src/parallel.rs)）已拍平完整 light-DOM 祖先鏈與屬性／狀態快照，且與單執行緒共跑同一個泛型 `MatchElement` 與 `BytecodeStore`，可一步到位支援多核平行重算。
   - 既有收錄的 `css/css-nesting/set-selector-text.html`、`css/css-cascade/idlharness.html` 與 `css/cssom/CSSRule-type.html` 均明確卡在缺 `@scope`／`CSSScopeRule`，且上游 `css/css-cascade/` 已有完整的 `@scope` WPT 測試組。

### 目標

- 支援完整 `@scope [ (<scope-start>) ]? [ to (<scope-end>) ]? { ... }` 語法、嚴格（unforgiving）`<selector-list>`（CSSWG #10042）、序列化與任意深度巢狀。
- 支援隱含無 prelude `@scope`（HTML／SVG `<style>`、`<link rel="stylesheet">`、constructed／`adoptedStyleSheets`），同時維持 `SheetTextCache` 與 `PinnedRuleIndex` 跨元件共享。
- 支援完整 CSS Nesting 交互（CSSWG #9740 與 #10196）：`&` 在 `@scope` 內行為等價 `:where(:scope)`（0 specificity）、裸宣告包裝為 `CSSNestedDeclarations`（`:where(:scope)` 0 specificity）、相對選擇器 `> .foo` 序列化與 `selectorText`／`insertRule` 上下文區分，以及頂層 `@scope` 內 `@layer` statement／`@keyframes`／`@font-face`／`@property` 正常運作。
- 僅對 JS 暴露 `CSSScopeRule : CSSGroupingRule`（`start`、`end`、`type == 0`、`cssRules`、`insertRule`、`deleteRule`、`cssText`），零新增 `GcObject` 與 `dom_wasm` WIT 擴張。
- 實作泛型 `ScopeFrame<E::Id>` 惰性活化快取、`RuleSet::single_outer_scope()` 整表早退、`CascadePriority::proximity` 層疊優先序、Shadow DOM（DOM tree 邊界、`:host`／`::slotted()`／UA shadow parts、`host` 桶補錄）與 DevTools `explain()`／`inspector`／`css_agent` 下鑽。
- 實作完整精細 Style Invalidation（`StyleNames`、`Features`、`FeatureSets`、`ElementSelectorFlags`、`state_dependencies`、`RuleSetInvalidation`）與 `StylePool` 多核平行重算（附 4 執行緒平行一致性與 debug `verify_parallel_styled` 交叉驗證）。
- 納管 `css/css-cascade/` 的核心 `@scope` WPT 測試、清除受阻既有 `.ini` 項目，並補齊 `about:demo` 與自動化情境測試。

### 明確不在範圍內

- **`@import ... scope(...)`**：machopo 尚未實作 `@import`，留待 `@import` RFC 串接。
- **Declarative Shadow DOM（`<template shadowrootmode>`）**：留待後續 RFC；依賴 DSD 的少數 WPT（例如 `scope-shadow.html`）以註解記明原因，改以 `attachShadow()` 撰寫完整 Shadow DOM `@scope` 測試覆蓋全部語意。
- **`@starting-style` 與 `@scope` 互動**：machopo 尚未實作 `@starting-style`。
- **`::part()` 與 `:visited` 繪製歷史**：正交未實作功能，對應 WPT 測試留待相關功能落地。
- **`dom_wasm` WIT 擴張**：比照 `CSSContainerRule`、`CSSLayerBlockRule` 與 `CSSPropertyRule`，`CSSScopeRule` 僅對 JS 暴露。
- **DevTools CDP `CSSRule.scopes` 陣列欄位**：先確保 `css_agent` 正確下鑽 `CssRule::Scope` 保留規則匹配與 source `range`，CDP 額外群組陣列留待與 `layers`／`containerQueries` 一併補齊。

### 本 RFC 要解決的 `docs/limitations.md` 限制

完成時同步更新 [docs/limitations.md](../../docs/limitations.md)：

- 「Parser 和載入」：移除 `@scope` 丟棄說明，改記 `@scope` 支援範圍與剩餘正交限制（不含 `@import ... scope(...)`）。
- 「Style」：於 stylesheet CSSOM 清單補上 `CSSScopeRule`（含 `start`、`end` 與 `insertRule`）。
- 「自動化和除錯」：於 DevTools 說明中將 `@scope` 從丟棄 at-rule 移入保留 `range` 並正常列出規則的群組規則清單（與 `@container`、`@layer` 並列）。

## 設計概要

完成後，網頁作者可使用標準的顯式、上下界（donut）與隱含 `@scope`：

```css
/* 1. 顯式與 donut scope：套用於 .card 內部，但在 .card-slot（含其子孫）停止 */
@scope (.card) to (.card-slot) {
  :scope { border: 1px solid gray; }
  .title { font-weight: bold; }
  > p { margin-block: 8px; }
}

/* 2. 近接性優先於出現順序（同 specificity 下較近的 scope root 勝出） */
@scope (.light) { a { color: navy; } }
@scope (.dark)  { a { color: skyblue; } }

/* 3. 無 prelude 隱含 @scope（寫在 <style> 內自動以父元素為 scope root） */
@scope {
  color: inherit;          /* CSSNestedDeclarations，以 :where(:scope) 零特異度作用於父元素 */
  .badge { color: green; }
}
```

核心行為：

1. **隱含 `:scope` 與特異度（CSSWG #9740、#10196）**：`@scope` 內的普通選擇器（不含 `:scope` 或 `&`）自動前置零特異度 `<implicit-scope> `（descendant combinator），因此不誤配 scope root 本身；相對選擇器 `> .x` 前置零特異度 `<implicit-scope> >`；直接位於 `@scope` 內的 `&` 與裸宣告（`CSSNestedDeclarations`）皆等價於 `:where(:scope)`（0 specificity）；顯式 `:scope` 則依規範計 `(0, 1, 0)` specificity。
2. **層疊順序**：`Origin & Importance → Tree Scope → Style Attribute → Cascade Layer → Specificity → Scoping Proximity → Order of Appearance`。未受 `@scope` 約束的規則 proximity 為無窮大（同 specificity 下由具更近有限跳數的 scoped 規則勝出），且 **`!important` 不反轉 proximity**。
3. **CSSOM**：`CSSScopeRule` 繼承 `CSSGroupingRule`（非 `CSSConditionRule`），`type` 為 `0`，唯讀屬性 `start` 與 `end` 省略時回傳 `null`、存在時回傳標準序列化選擇器字串；`insertRule()` 依規則所在巢狀語境正確處理裸宣告、相對選擇器與子 at-rule 限制。

## 詳細設計

### 1. AST、雙維度巢狀語境與解析（`crates/css/`）

- **Rule AST**（[crates/css/src/stylesheet.rs](../../crates/css/src/stylesheet.rs)）：
  - 新增 `ScopeRule { start: Option<SelectorList<Impl>>, end: Option<SelectorList<Impl>>, rules: Vec<CssRule> }` 與 `CssRule::Scope(Arc<ScopeRule>)`。
  - 序列化：`start_text() -> Option<String>`、`end_text() -> Option<String>` 與 `css_text()`（依 `scope-cssom.html`／`at-scope-parsing.html`：`@scope {\n}`、`@scope (.a) {\n}`、`@scope to (.b) {\n}`、`@scope (.a) to (.b) {\n  ...\n}`；複用 `Component::ImplicitScope` 空字串序列化）。
  - 所有遍歷／修改方法（`rules_use_font_metric_media`、`same`、`child_rules`、`with_child_rules`、`resolve_rule_urls`、`has_unresolved_urls`、`Stylesheet::style_rules`、`StyleEngine::is_large_rule_list`）同步涵蓋 `CssRule::Scope`。
- **嚴格 Prelude 解析（CSSWG #10042）**：
  - `@scope [ (<scope-start>) ]? [ to (<scope-end>) ]?` 兩者皆採嚴格（unforgiving）`<selector-list>`：空括號 `()`、任何非法分支（如 `.a, .c <> .d`）或含偽元素（`Component::PseudoElement(_)`、`Component::Slotted(_)`）皆拒絕整條 `@scope` 規則。
  - `<scope-start>` 繼承外層 `ParseRelative`（頂層 `No`、`StyleRule` 內 `ForNesting`、外層 `@scope` 內 `ForScope`）；`<scope-end>` 固定以 `ParseRelative::ForScope` 解析。
- **雙維度巢狀語境（取代單一 `nested: bool`）**：
  - 拆分「最近樣式／作用域祖先」`ScopeContext::{None, StyleRule, Scope}` 與「是否位於任意外層 `StyleRule` 內」`in_style_rule: bool`，同時供 stylesheet 解析器、`CSSGroupingRule::insertRule` 與 `CSSStyleRule::selectorText` setter 共用：
    - `ScopeContext::StyleRule`：`StyleRule` prelude／`selectorText` 走 `ParseRelative::ForNesting`（`> .foo` 序列化為 `& > .foo`），裸宣告繼承外層 `StyleRule` 原始 selector list。
    - `ScopeContext::Scope`：`StyleRule` prelude／`selectorText` 走 `ParseRelative::ForScope`（`> .foo` 序列化為 `> .foo`），裸宣告包成 `CSSNestedDeclarations` 並以 `:where(:scope)`（`SelectorList::implicit_scope()`）零特異度套用於 scope root。
    - 頂層 `@scope`（`in_style_rule == false`）：允許 `@media`、`@supports`、`@container`、`@layer`（block 與 statement 皆可）、巢狀 `@scope`、`@keyframes`、`@font-face`、`@property`（後三者依規範全域註冊，不受 `@scope` 範圍限制）及裸宣告。
    - `StyleRule` 內之 `@scope`（`in_style_rule == true`）：僅允許群組規則（`@media`、`@supports`、`@container`、`@layer` block、`@scope`）、`StyleRule` 與裸宣告，拒絕 statement `@layer` 與名稱定義型 at-rule（`insertRule` 丟 `HierarchyRequestError`）。
- **巢狀 `&` 展平規則**：
  - `.a { @scope (.b) { ... } }` 的 `<scope-start>` 在 `StyleRule` 語境下以 `replace_parent_selector` 將 `&` 展開為 `:is(.a)`。
  - 直接位於 `@scope` 內的 `StyleRule`（`ScopeContext::Scope`）中的 `&`（`Component::ParentSelector`）不替換成 `<scope-start>`，直接交由 `Op::Scope` 當作 `:where(:scope)`（0 specificity）比對。
  - `@scope` 內再更深巢狀的 `StyleRule`（`ScopeContext::StyleRule`）沿用既有的 `replace_parent_selector`，將 `&` 展開為外層已含 `ImplicitScope` 的 selector list。

### 2. 零膨脹 `RuleSet`、`CascadePriority` 與共享快取（`crates/css/`、`crates/style_resolver/`、`crates/style/`）

- **`CascadePriority`（維持 `24 B`）**（[crates/style_resolver/src/cascade.rs](../../crates/style_resolver/src/cascade.rs)）：
  - 利用原有 4 B padding，在 `specificity: u32` 與 `order: usize` 之間新增 `pub proximity: u16`（仍留 2 B padding），以反轉編碼（未受 `@scope` 約束為 `0`；0 跳為 `u16::MAX`；`hops` 跳為 `u16::MAX - hops.min(65534)`）直接沿用 `#[derive(PartialOrd, Ord)]`；`!important` 不反轉 `proximity`。
  - `CachedBlock`（16 B）與 `MatchedPropertiesCache` 鍵值零變動，scoped 規則直接參與 full＋partial hit。
  - 單執行緒 `Walk` 與平行 `WorkerScratch` 的 `matched_multi` 同步攜帶 `proximity: u16`，合併同規則多選擇器時取 `(specificity, proximity)` 最大者。
- **`RuleSet` 與 `RuleIndex`（`ActiveRule == 16 B`、`HotEntry == 24 B`、`ColdEntry == 20 B`）**（[crates/css/src/rule_set.rs](../../crates/css/src/rule_set.rs)、[crates/style/src/rule_index.rs](../../crates/style/src/rule_index.rs)）：
  - `ActiveRule` 維持 16 B 不擴張；於 `RuleSet` 新增 `scopes: Vec<ScopeNode>` 鏈結樹（`parent: u32`、`start: Option<Arc<SelectorList<Impl>>>`、`end: Option<Arc<SelectorList<Impl>>>`、`sheet: u32`）、惰性 `rule_scopes: Vec<u32>`（無 `@scope` 時空 `Vec` 零配置；有 `@scope` 時以 `rule_idx` O(1) 陣列索引）與惰性 `implicit_scope_selectors: Option<SelectorList<Impl>>`（避免跨 renderer 共用靜態狀態，守住 `sanity.py boundary`），並提供 O(1) `has_scopes()` 與 `single_outer_scope() -> Option<u32>`（當整份 `RuleSet` 所有規則共用單一最外層 `@scope` 時供掃桶前整表早退）。
  - `RuleIndex::build` 將每個 `ScopeNode` 的 `<scope-start>` 與 `<scope-end>` 編譯進既有 `BytecodeStore`（`CompiledScope`，零 GC 依賴，維持 `RuleIndex: Send + Sync`；超過 `u16` 指令長度時標記 `fallback` 與 `has_fallback_selectors`）。
  - 若 scoped 規則的 subject compound 含 `:scope`／`&`／`ImplicitScope`（含位於 `:is()`/`:where()` 內）且所屬 `@scope` 鏈可配 `:host` 或為隱含 `@scope`，同步登記進 `RuleIndex::host` 桶，使 Shadow DOM 的 `@scope (:host) { :scope {} }` 與隱含 `@scope { :scope {} }` 正確作用於 shadow host。
- **隱含 `@scope` 宿主與共享快取不變式**（[crates/style/src/lib.rs](../../crates/style/src/lib.rs)、[crates/style/src/shadow_sheets.rs](../../crates/style/src/shadow_sheets.rs)）：
  - 定義明確型別 `ImplicitScopeRoot<Id> { Node(Id), DocumentRoot, None }`（`DocumentRoot` 依 `element.is_root()` 匹配文件根元素、`None` 不匹配任何元素），絕不將 `NodeId` 寫入 `StyleSheetContents`、`RuleSet` 或 `PinnedRuleIndex`。
  - 依 CSS Cascade 6 §2.5.1 於收集樣式表時解析 `implicit_scope_root`：有 `ownerNode`（HTML／SVG `<style>` 或 `<link rel="stylesheet">`）者取其父元素（父為 `ShadowRoot` 取 `shadow_host`、父為 `Document` 取 `DocumentRoot`）；無 `ownerNode` 之 constructed／`adoptedStyleSheets` 於 `ShadowRoot` 取 `shadow_host`、於 `Document` 取 `DocumentRoot`。
  - `style::Sheet` 新增 `implicit_scope_root: ImplicitScopeRoot<NodeId>` 並納入 `same` 與 `changed_rules` 的 `(address, scope_root)` 鍵值比對（實作期間由搬移 `<style>` 整合測試抓出同 `Arc` 規則在 `changed_rules` 誤抵銷的邊界 bug，改以 `(address, scope_root)` 徹底修復）；`ScopedIndex` 攜帶輕量 `implicit_roots: Option<Arc<[ImplicitScopeRoot<NodeId>]>>`（無隱含 `@scope` 時為 `None` 零配置），比對期以 `ScopeNode::sheet` 查表取得。

### 3. 泛型惰性 `ScopeFrame` 求值、Shadow DOM 與多核 `StylePool`（`crates/style/`）

- **泛型 `ScopeFrame<Id>`（對 `E: MatchElement` 泛型，[crates/style/src/scope.rs](../../crates/style/src/scope.rs)）**：
  - 單執行緒 `Walk`（`DomMatchElement` / `usize`）與平行 `WorkerScratch`（`FlatMatchElement` / `u32`）共用同一份求值核心。
  - 無 `@scope` 規則的 TreeScope 零配置、零檢查；有 `@scope` 且 `RuleSet::single_outer_scope()` 存在時，掃桶前先檢該外層 scope 是否活躍，未活躍即整表早退。
  - 規則經桶／`subject_bloom`／`StyleBloom` 過濾命中後，若 `rule_scope_id != 0`，才向 `ScopeFrame` 按需查詢 `(start_elem, index_addr, implicit_key, current_host, initial_hops, initial_featureless)` 的活化清單 `SmallVec<[ScopeActivation<Id>; 4]>`（`implicit_key` 區分共享同一 `RuleIndex` 但不同 `implicit_roots` 的樣式表；活化清單由近到遠按 `hops` 升冪排序），並以 per-recalc `start_cache`／`end_cache`（僅在 `S::NEEDS_FLAGS` 時啟用）跨兄弟元素重用祖先求值結果：
    - 沿 **DOM TreeScope 父鏈**（不跨 `<slot>`；ShadowRoot 樣式表往上跨出 ShadowRoot 止於 `shadow_host`，以 `featureless = true` 匹配 `:host`／`:host()`）收集祖先鏈。
    - 巢狀 `@scope` 沿 `ScopeNode::parent` 鏈以**迭代（外→內）**方式計算，避免深層遞迴（無痛支援 `scope-deep.html` 90 層深層巢狀）：內層 `@scope` 僅在外層有活躍活化且候選位於外層活化內（含同根 `ci <= outer_ci`）時才求值 `<scope-start>`，並由上而下獨立檢核 `<scope-end>`（limit 元素本身及其後代皆排除出該活化）。
    - 比對 `<scope-start>`／`<scope-end>` 時將 `match_ctx.subject_id` 與 `subject_keys` 設為 `None`、`in_scope_prelude = true`（使 `:has()` 記為非主題 anchor），並傳入 `sink` 記錄 flags 與 state 依賴；同時在 `matcher.rs` 將 `nth_of_index` 與 `has_results` 快取限定於 `scope_element.is_none()` 以防跨不同 scoping root 誤命中。
    - 逐個活化由近到遠設定 `match_ctx.scope_element = Some(act.root)` 呼叫 `match_compiled`（並於 [crates/style/src/matcher.rs](../../crates/style/src/matcher.rs) 的 `compound_matches_featureless` 對齊 `selectors 0.40.0` 放行 `Op::Scope`，由 `Op::Scope` 本身比對 `ctx.scope_element` 與 `RuleIndex::host` 分桶共同守衛；實作期間由 mutation test 與 debug `debug_assert_eq!` 驗證與 `selectors 0.40.0` 逐筆一致），第一個命中者即為最小 `hops`（最大反轉 `proximity`）並立即早退。
  - `Which::Slotted` 比對 `::slotted()` 規則時，沿該 `<slot>` 所在的 shadow tree 往上檢核該 shadow tree 的 `@scope`（起算 `initial_hops = 1`）；`Which::Part` 比對 UA shadow parts（如 `input::placeholder`）時自 `containing_shadow_host()` 起算 `initial_hops = 0`。
- **多核平行 `StylePool` 整合**（[crates/style/src/parallel.rs](../../crates/style/src/parallel.rs)）：
  - Phase 1（`flatten_for_parallel`）：若任一 author `ScopedIndex` 具 `implicit_roots`，將各 `ImplicitScopeRoot<NodeId>` 映為 `ImplicitScopeRoot<u32>`（位於本次局部 `FlatTree` 之外的 `<style>` 父節點安全映為 `ImplicitScopeRoot::None`，`DocumentRoot` 原樣保留）。
  - Phase 2（`WorkerScratch`）：持有獨立 `ScopeFrame<u32>`（`reset_after_merge` 清空並依上限回收，零鎖、記憶體有界），於 `match_flat_index` 與 `match_flat_marker_index` 呼叫同一泛型求值函式並將 `(specificity, proximity)` 寫入 `CascadePriority`。
  - Debug build 透過既有 `verify_parallel_styled` 自動逐筆核對平行與單執行緒結果完全一致。

### 4. Style Invalidation（`crates/style/src/invalidation.rs`、`rule_index.rs`、`rule_set_invalidation.rs`）

- **`StyleNames` 與 `Features`**：`RuleIndex::build` 將全部 `<scope-start>` 與 `<scope-end>` 選擇器納入 `RuleIndex::names`（確保 DOM 記錄相關屬性／class／id／state 變更）與 `RuleIndex::features`（透過 `Features::add_with_depth(sel, true, true)` 與 `SiblingReach::of(sel)` 涵蓋 `:has()`、`sibling_reach`、`sibling_then_descendant`、`window_inactive`；最右 compound 內的兄弟 combinator 與位置偽類同步置位 `ancestor_positional`、`ancestor_sibling_or_type` 與 `sibling_then_descendant`，確保 `FlatTree` Phase 1 拍平祖先兄弟與 Pass 1 兄弟子樹傳播完整不漏）。
- **精細 `FeatureSets`**：為每個 `ScopeNode` 預計算其包含規則（含巢狀子 `@scope`）的 subject `InvalidationFeatures` 聯集（含 `*`、`:scope` 主題、無特徵規則或 `::slotted()` 則標 `any = true`；實作期間發現原本對 UA shadow part 額外設的 `force_any` 屬冗餘——因重算 `<input>` 本身即自動重算其 UA shadow tree——移除後精準度更佳），並透過 `FeatureSets::add_scope_selector` 將 `<scope-start>` 與 `<scope-end>` 各 compound 特徵加入 descendant／sibling invalidation sets，指向上述 subject 聯集（或 `any`）；比對 `<scope-start>`／`<scope-end>` 時經 `DomSink`／`FlatSink` 寫入 `ElementSelectorFlags` 與 `state_dependencies`。
- **`RuleSetInvalidation`**：透過 `(address, scope_root)` 鍵值防止搬移隱含 `<style>` 時誤抵銷，並於 `CssRule::Scope` 遞迴萃取受影響規則 subject 特徵（`:scope`／`&` 主題或裸 `CSSNestedDeclarations` 退取顯式 `<scope-start>` 子樹特徵，無特徵、含 `:has()` 或隱含無具體 subject 才保守退回整樹）。
- Debug build 維持 `check_passed_over` 與 `verify_nodes` 全量交叉檢查，守住零漏失效。

### 5. CSSOM 與 DevTools（`crates/dom/`、`crates/dom_api/`、`crates/dom_wasm/`、`crates/css/src/inspector.rs`、`crates/renderer/`）

- **`dom`**：[crates/dom/src/cssom.rs](../../crates/dom/src/cssom.rs) 於 `RuleKind` 新增 `RuleKind::Scope`（完全重用既有 `dom::CssRule` GC 型別與 `children`/`list` 欄位，零新 `GcObject`）。
- **`dom_api`**：
  - [crates/dom_api/src/interfaces.rs](../../crates/dom_api/src/interfaces.rs) 宣告 `interface CSSScopeRule : CSSGroupingRule [type = dom::CssRule]`（唯讀 `start: Option<DomString>`、`end: Option<DomString>`），[crates/dom_api/src/cssom.rs](../../crates/dom_api/src/cssom.rs) 補上 `rule_type` 回傳 `0`、`scope_start`／`scope_end` getter，並將 `insert_rule` 與 `set_selector_text` 的祖先語境判斷升級為雙維度 `ScopeContext`＋`in_style_rule`。
  - [crates/dom_api/src/typed.rs](../../crates/dom_api/src/typed.rs) 補齊 `RuleKind::Scope` 介面分派；[crates/dom_api/tests/it/table.rs](../../crates/dom_api/tests/it/table.rs) 與 [crates/dom_wasm/tests/it/wit.rs](../../crates/dom_wasm/tests/it/wit.rs)（JS-only 豁免表）同步補上 `"CSSScopeRule"`。
- **DevTools**：`StyleEngine::explain()` 共用 `ScopeFrame` 自動過濾與排序；[crates/css/src/inspector.rs](../../crates/css/src/inspector.rs) 新增 `SourceRuleKind::Scope`；[crates/renderer/src/render_thread/css_agent.rs](../../crates/renderer/src/render_thread/css_agent.rs) 的 `rule_path`、`keyframes_path` 與 `rule_json` 完整下鑽 `CssRule::Scope`。

### 測試

- **單元與整合測試**：
  - `crates/css`：prelude 嚴格解析與錯誤拒收、`start`/`end`/`cssText` 序列化、`ScopeContext` 巢狀與 `insertRule`／`selectorText`、URL 解析與 `inspector` 記錄、`RuleSet` scope 樹與 `single_scope()`。
  - `crates/style_resolver`：`CascadePriority::proximity` 順序（含 `!important` 不反轉）、`size_of` 斷言與 MPC full＋partial hit。
  - `crates/style`：顯式／donut／隱含／多重重疊活化／深層巢狀／Shadow DOM（`:host`、`::slotted()`、多 ShadowRoot 共享 `<style>`）／`@layer`／`@media`／`@supports`／`@container`／`@keyframes`／`@property`／CSS Nesting `&` 與 `CSSNestedDeclarations`／動態屬性與 `:nth-child(of S)` 與 `:has()` 失效／`explain()`／**4 執行緒 `StylePool` 平行一致性測試**（覆蓋 `StyleRecalcRoot` 局部拍平、樹外 `<style>`、祖先兄弟與 `verify_parallel_styled`）。
  - `crates/dom_js`：`CSSScopeRule` 原型鏈（繼承 `CSSGroupingRule` 非 `CSSConditionRule`）、`start`/`end`/`type`/`cssRules`/`insertRule`/`deleteRule`/`selectorText` 與 GC 存活。
  - `crates/renderer`：DevTools `CSS.getMatchedStylesForNode` 命中 `@scope` 規則與 source `range`。
- **WPT**：納管 `css/css-cascade/` 核心 `@scope` 測試（不含 `@import`、`::part()`、`@starting-style`、列印與 DSD 依賴），刪除 `tests/wpt/metadata/css/css-nesting/set-selector-text.html.ini`，收斂 `css/css-cascade/idlharness.html.ini` 與 `css/cssom/CSSRule-type.html.ini`。
- **Demo、情境與 Mutation Test**：補齊 `resources/demo.html` 的 `@scope` 展示區與 `tests/scenarios/` 情境測試；每階段完成後執行針對性 mutation test 與全工作區 `cargo test`／`clippy`／`fmt`／`sanity.py`。

### 分階段

1. **第 1 階段（AST、Parser、RuleSet 骨架、CSSOM 與 Inspector）**：
   - `css`：`ScopeRule`、`CssRule::Scope`、嚴格 prelude 解析與序列化、雙維度 `ScopeContext`＋`in_style_rule`、`RuleSet` scope 樹／`rule_scopes`／`single_scope()`、`SourceRuleKind::Scope`。
   - `dom`／`dom_api`／`dom_js`／`dom_wasm`／`renderer`：`RuleKind::Scope`、`CSSScopeRule`（含 `insertRule`／`selectorText` 語境升級）、`css_agent` 走入 `CssRule::Scope`。
   - 本階段完成後即可通過 `at-scope-parsing.html`、`at-scope-relative-syntax.html`、`scope-cssom.html`、`idlharness.html` 與 `CSSRule-type.html` 的 `CSSScopeRule` 測試。
2. **第 2 階段（核心求值、Proximity 層疊、Shadow DOM 與隱含共享快取）**：
   - `style_resolver`：`CascadePriority::proximity: u16`（24 B 不變）。
   - `style`：`RuleIndex` scope bytecode 編譯與 `host` 桶補錄、`Sheet`/`ScopedIndex` 外掛 `ImplicitScopeRoot<NodeId>` 維持共享快取、泛型 `ScopeFrame<E::Id>` 惰性活化快取與 `single_scope()` 早退、Shadow DOM（DOM tree 邊界、featureless `:scope` 修正、`Which::Slotted`）、`matched_multi` 帶 `proximity`、`StyleEngine::explain()`。
3. **第 3 階段（Style Invalidation、多核 `StylePool`、WPT 與收尾）**：
   - `style`：完整 `StyleNames`、`Features`（含最右 compound 祖先兄弟／位置旗標）、精細 `FeatureSets`、`DomSink`/`FlatSink` flags 與 state 依賴、`RuleSetInvalidation`；`parallel.rs` 接通泛型 `ScopeFrame<u32>` 與 4 執行緒平行一致性測試。
   - 收尾：全量納管 `css/css-cascade/` `@scope` WPT 並收斂既有 `.ini`，補齊 `about:demo` 與自動化情境，更新 `docs/limitations.md` 與相關 crate README。

## 缺點

- **解析上下文複雜度略升**：原本布林 `nested: bool` 拆成 `ScopeContext`＋`in_style_rule` 兩維度，須在 parser、`insertRule` 與 `selectorText` 三處同步守衛，靠完整單元測試與 `at-scope-relative-syntax.html`／`scope-nesting.html` 守住。
- **失效集合保守邊界**：若 `<scope-start>`／`<scope-end>` 內含 `:scope` 主題、萬用選擇器或巢狀 `@scope`，對應 invalidation set 退回子樹級（`any = true`）；若隱含 `<style>` 移動父元素，樣式表差異退回整份重算。實務上與 Blink 做法一致，且不影響未使用 `@scope` 的頁面。
- **`FlatTree` 平行化需額外拍平祖先兄弟**：當 `<scope-start>`／`<scope-end>` 使用兄弟或位置選擇器時，`FlatTree` Phase 1 會依 `ancestor_positional`／`ancestor_sibling_or_type` 多拍平 `Context` 祖先的淺層兄弟（既有上限與機制，僅在規則真的用到該語法時觸發）。

## 理由和其他做法

- **不將 `@scope` 拆成「先顯式、後隱含／Nesting」兩份 RFC**（1A vs 1B）：隱含 `<style>@scope {}</style>` 與 `&` 巢狀是現代元件核心寫法，且多數上游 WPT 混測三者，一次在 3 階段內落地能避免重複改動 `Sheet` 與 `NestingContext`。
- **不擴張 `ActiveRule` 至 24 B、不繞過 `SheetTextCache` 共享**（2A vs 2B）：維持全站每條無 `@scope` 規則零膨脹，並透過外掛 `ImplicitScopeRoot` 側表讓重複元件 `<style>@scope {}</style>` 繼續共享 `StyleSheetContents` 與 `PinnedRuleIndex`。
- **不採無快取回溯或全樹主動預計算**（3A vs 3B／3C）：惰性 `ScopeFrame` 兼顧未命中元素零開銷與深樹／深巢狀 $O(N + \text{命中祖先數} \times S)$ 效率，並同時支援全樹、`StyleRecalcRoot`、`explain()` 與 `FlatTree`。
- **不把 `@scope` 內 `&` 替換為 `:is(<scope-start>)`**（4A vs 4B）：嚴守 CSSWG #9740／#10042／#10196，複用 `selectors 0.40.0` `ParseRelative::ForScope` 與 `Component::ImplicitScope`。
- **不退回單執行緒 `Walk`**（5A vs 5B）：`@scope` 與 `@container style()` 不同，不依賴排版或父元素 `ComputedStyle`，只讀 `FlatTree` 既有的 DOM 結構與屬性快照；以泛型 `ScopeFrame<E::Id>` 直通 `StylePool` 僅多少量膠水即可保持與 `@layer`／Nesting／`@property` 一致的多執行緒能力。
- **暫不新增 CDP `CSSRule.scopes` 陣列**（6A vs 6B）：與現行 `@container`／`@layer` 的 `css_agent` 輸出維持一致，待日後統一補齊群組陣列欄位。

## 先例

- **Chrome / Blink**：參考 `CascadePriority` 16-bit 反轉 proximity、`RuleSet` 外置 scope 側表＋`SingleScope()` 整表早退、`StyleScopeFrame` 惰性祖先鏈活化快取、`RuleFeatureSet` 精細失效，以及 Chrome 130+ 對 CSSWG #9740／#10042／#10196 與 `CSSNestedDeclarations` 的完整語意。不同處在於 machopo 透過外掛 `ImplicitScopeRoot` 側表連隱含 `<style>@scope {}</style>` 也能安全共享 `StyleSheetContents` 與 `PinnedRuleIndex`。
- **Firefox / Stylo**：直接使用同源上游 `selectors 0.40.0` 的 `ParseRelative::ForScope`／`Component::ImplicitScope` 原語，並比照 Stylo 讓 `@scope` 直接進入多核平行 style pass（machopo 以純 safe Rust `FlatTreeArena` 實作而非跨執行緒 `unsafe` 借用 DOM）。

## 已決定的事項

1. **2026-12-20（決定 1A）**：於單一 RFC 分 3 階段（1. AST／Parser／RuleSet／CSSOM／Inspector → 2. 核心求值／Proximity／Shadow DOM／隱含共享 → 3. 失效／多核 `StylePool`／WPT／Demo 收尾）落地完整 CSS Cascade 6 `@scope` 核心；`@import ... scope(...)`、Declarative Shadow DOM、`@starting-style`、`::part()`、`:visited` 繪製與 `dom_wasm` WIT 擴張明確不在範圍內。不選先拆離隱含 `@scope` 與 Nesting 的 1B，以避免重工與大面積 `.ini` 殘留。
2. **2026-12-20（決定 2A）**：`CascadePriority` 利用既有 4 B padding 於 `specificity` 與 `order` 間新增 `pub proximity: u16`（維持 24 B、反轉編碼、`!important` 不反轉），`CachedBlock`（16 B）與 MPC 鍵值零變動，`matched_multi` 兩端同步帶 `proximity`；`ActiveRule`（16 B）、`HotEntry`（24 B）、`ColdEntry`（20 B）維持零膨脹，改於 `RuleSet` 新增 `scopes: Vec<ScopeNode>` 鏈結樹＋`rule_scopes: Vec<u32>`（無 `@scope` 零配置）；`Sheet` 與 `ScopedIndex` 透過外掛 `ImplicitScopeRoot<NodeId> { Node(Id), None }` 維持 `StyleSheetContents` 與 `PinnedRuleIndex` 共享及 `Send + Sync`。不選擴張 `ActiveRule` 與放棄隱含表共享的 2B。
3. **2026-12-20（決定 3A）**：採對 `E: MatchElement` 泛型之惰性 `ScopeFrame<E::Id>` 祖先鏈活化快取（沿 DOM TreeScope 父鏈、迭代展開巢狀 `@scope`、由近到遠比對早退、比對 `<scope-start>`/`<scope-end>` 時清空 `subject_id`/`subject_keys`）搭配 `RuleSet::single_scope()` 整表早退；於 `WorkerScratch` 與 `bloom_path` 同步 LCA 清除。不選無快取回溯（3B）與全樹主動預計算（3C）。
4. **2026-12-20（決定 4A）**：`<scope-start>` 與 `<scope-end>` 依 CSSWG #10042 採嚴格（unforgiving）`<selector-list>` 並拒收空括號與偽元素；將既有 `nested: bool` 拆為雙維度 `ScopeContext::{None, StyleRule, Scope}`＋`in_style_rule: bool`；複用 `selectors 0.40.0` `ParseRelative::ForScope` 與 `Component::ImplicitScope`，依 CSSWG #9740／#10196 使 `@scope` 下 `&` 與 `CSSNestedDeclarations` 皆為 `:where(:scope)`（0 specificity），頂層 `@scope` 容許 statement `@layer` 與全域 `@keyframes`／`@font-face`／`@property`；Shadow DOM 下 subject 含 `:scope`/`&` 且起始可配 `:host` 或隱含之規則同步登記進 `RuleIndex::host` 桶。不選單一 `nested: bool` 與 `:is(<scope-start>)` 展開的 4B。
5. **2026-12-20（決定 5A）**：失效採精細 `FeatureSets`（`<scope-start>`／`<scope-end>` 全量注入 `StyleNames`、`Features`［最右 compound 兄弟／位置同步置位 `ancestor_positional`／`ancestor_sibling_or_type`］與指向內層規則 subject 聯集之 descendant／sibling invalidation set，比對經 `DomSink`／`FlatSink` 寫入 `ElementSelectorFlags` 與 `state_dependencies`，`RuleSetInvalidation` 細粒度加保守兜底）；平行化採泛型 `ScopeFrame<u32>` 直通 `StylePool`（Phase 1 將 `ImplicitScopeRoot<NodeId>` 映為 `ImplicitScopeRoot<u32>`，樹外 `<style>` 安全映成 `None`，補 4 執行緒平行一致性測試與 debug `verify_parallel_styled` 核對）。不選退回單執行緒 `Walk` 的 5B。
6. **2026-12-20（決定 6A）**：統一依 CSS Cascade 6 §2.5.1 解析隱含 `@scope` 宿主（HTML／SVG `<style>` 與 `<link>` 取父元素或 `ShadowRoot`→host／`Document`→`documentElement`，constructed／`adoptedStyleSheets` 取 `TreeScope` 根）；Shadow DOM 採 DOM tree 邊界、修正 `matcher.rs` featureless `:scope` 僅限 `scope_element == current_host`、`Which::Slotted` 沿 shadow tree 檢查 `@scope`；DevTools `explain()` 自動支援且 `inspector`／`css_agent` 下鑽 `CssRule::Scope` 保留 source `range`，暫不新增 CDP `CSSRule.scopes` 陣列欄位（不選 6B，維持與 `@container`／`@layer` 一致）。

## 待決定

無（各階段細部邊角於進入對應階段前如有新增疑問再逐條確認）。

## 之後的可能

- **`@import ... scope(...)`**：待獨立 `@import` RFC 落地後，直接掛入本 RFC 的 `ScopeNode` 與 `ImplicitScopeRoot`。
- **Declarative Shadow DOM 與 `scope-shadow.html` 納管**：待 DSD RFC 完成後直接將 `css/css-cascade/scope-shadow.html` 納入 WPT 清單。
- **DevTools CDP 群組規則陣列補齊**：統一補上 `CSS.CSSRule` 的 `scopes`、`layers`、`containerQueries` 與 `nestingSelectors` 欄位。
- **容器查詢多核平行化**：日後若有需要，可另案讓尺寸 `@container`（量完尺寸後的子樹）與 `@container style()`（讀已定案祖先 `Arc<ComputedStyle>`）亦接回 `StylePool`。
