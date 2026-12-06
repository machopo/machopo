# RFC 0163 的細節：CSS `@layer`、`revert`／`revert-layer` 與 CSS Nesting

這份是 `README.md` 的補充，記錄 2026-12-06 對 `crates/css`、`crates/style_resolver`、`crates/style`、`crates/dom`、`crates/dom_api`、`crates/dom_js`、`crates/renderer` 及上游 WPT 測試盤點所得的精確型別佈局、關鍵語意細節與修改清單。結論與決定以 `README.md` 為準。

## 1. 上游相依套件能力實查

- **`cssparser = "0.37.0"`**：
  - `RuleBodyParser`（`rules_and_declarations.rs:197-319`）原生實作 CSS Syntax `consume-a-blocks-contents`：同時開啟 `parse_declarations() = true` 與 `parse_qualified() = true` 時，遇到 `Ident` 先試解析宣告（`ParseUntilErrorBehavior::Stop`，不吞掉 `{`），失敗才回溯以 `nested = true` 解析 qualified rule（並依規格略過 `--foo:` 避免把自訂屬性誤當規則）。
  - `AtRuleParser::rule_without_block` 原生支援 `@layer a, b;` 類 statement at-rule。
  - 注意：`cssparser::parse_one_rule` 寫死 `nested = false` 且不接受裸宣告；`CSSGroupingRule.insertRule` 在巢狀 style rule 上下文內需走專屬解析入口（接受相對 selector 規則、允許的巢狀 at-rule，或裸宣告包裝成 `CSSNestedDeclarations`）。
- **`selectors = "0.40.0"`**：
  - 具備 `Component::ParentSelector`（`&`）、`Parser::parse_parent_selector(&self) -> bool`、`ParseRelative::ForNesting`（開頭 combinator 自動前置 `&`；整條不含 `&` 則前置 `& `），以及 `SelectorList::replace_parent_selector(&self, parent)`（將 `&` 換成 `:is(parent)`、以 `for_nesting_parent = true` 重算 specificity 並剝除 `SelectorFlags::forbidden_for_nesting()`：`HAS_PSEUDO | HAS_SLOTTED | HAS_PART`）。
  - 未替換之頂層 `&` 於 `selectors/matching.rs:1305` 當 `:scope` 比對（無 scope 時為 `:root`）；`crates/style/src/matcher.rs:846-848` 已將 `Component::ParentSelector` 編譯為 `Op::Scope`，且 `DomMatchElement` 與 `FlatMatchElement` 皆已實作 `is_root()`。
  - 序列化實測：`selectors 0.40.0` 的 `ParseRelative::ForNesting` 會把隱式前置的 `&` 寫入 `Selector` 內部，`ToCss` 輸出 `& .b` / `& + #foo`，已確認與 Chrome 及 WPT `css/css-nesting/parsing.html` 一致，未替換頂層 `&` 的 specificity 亦為 0。

## 2. 零膨脹核心記憶體佈局稽核（64-bit）

| 型別 | 檔案位置 | 現有大小與空位 | RFC 0163 調整 | 調整後大小 |
| --- | --- | --- | --- | --- |
| `CssPropertyValueSet` | `crates/css/src/property_set.rs` | 32 B（24 B `Vec` + 1 B `flags` + **7 B pad**） | `flags: u8 → u16`（新增 `FLAG_NORMAL_REVERT`、`FLAG_IMPORTANT_REVERT`） | **32 B（+0）** |
| `ActiveRule` | `crates/css/src/rule_set.rs` | 16 B（8 B `Arc` + 4 B `sheet` + **4 B pad**） | 改持 `Arc<CssPropertyValueSet>` 並加入 `local_layer: u16`（原始規則放冷路徑平行 `origins`、展開 selector 放稀疏表 `expanded_selectors`） | **16 B（+0）** |
| `CascadePriority` | `crates/style_resolver/src/cascade.rs` | 24 B（8+4+4+1+1 = 18 B + **6 B pad**） | 在 `style_attribute` 與 `specificity` 間插入 `layer: u16` | **24 B（+0）** |
| `CachedBlock` | `crates/style_resolver/src/cascade.rs` | 16 B（1 B tag + **7 B pad** + 8 B `Arc`） | 4 個 `Rule*` variant 改持 `(Arc<CssPropertyValueSet>, layer: u16, tree_low16: u16)`，`HintsNormal`／`HintsImportant` 持 `Arc<CssPropertyValueSet>` | **16 B（+0）** |
| `HotEntry` / `ColdEntry` | `crates/style/src/rule_index.rs` | 24 B / 20 B | 不改動（匹配命中才讀 `ActiveRule::local_layer`） | **24 B / 20 B（+0）** |
| `dom::CssRule` | `crates/dom/src/cssom.rs` | GC 物件已同時具 `children`/`list`/`style`/`media` | 僅擴充 `RuleKind` enum | **不變（+0）** |

## 3. 關鍵規範邊界與防坑清單

### 3.1 `revert`、`revert-layer` 與 `all` shorthand 的層級細節
1. **Blink `StyleCascade` 對照**：Blink 在 `StyleCascade::AnalyzeMatchResult` 把宣告依序塞入 `CascadeMap`（原生與自訂屬性各自維護以平坦 `backing_vector_` 實作的索引串列 `CascadePriorityList`；同層／同 origin 原地覆蓋 head，僅跨層／跨 origin 才推新節點），套用時遇 `revert`／`revert-layer` 呼叫 `FindRevert`／`FindRevertLayer`（`ForLayerComparison`）沿 `next_index` 回找。machopo 進入 `cascade_as` 前已將 `blocks` 依完整 `CascadePriority` 排序，故 `blocks.iter().rev()` 本身即與 Blink 回查序等價，僅須對一般屬性用惰性稀疏 `RevertCutoff`、對含 `var()`/`revert*` 的自訂屬性保留每變數分層候選鏈即可零成本達成完全等價語意。
2. **`all` shorthand 展開與序列化（對齊 Blink `IsAffectedByAll` 與 WPT `css/cssom/cssstyledeclaration-*all-shorthand.html`）**：`all` 僅收 CSS-wide keyword 與 `var()`；依 CSS Logical Properties 1 § 1 展開為除 `Direction` 與 `UnicodeBidi` 外的全部 `LonghandId`（**邏輯屬性在前、物理屬性在後**，確保覆寫既有邏輯宣告且在全量 longhand 寫入時可正確合併），`removeProperty("all")` 則依 `is_affected_by_all()` 一併移除（保留 `direction`、`unicode-bidi` 與 `--*`）；`css_text()` 與 `all_shorthand_value` 先以 O(1) 長度閘門跳過未滿目標數之宣告列並於單趟 O(N) 檢查中排除額外自訂屬性，全數吻合時合併為 `all: <keyword>;`。
3. **優先序全序（CSS Cascade 5 §6.1）**：
   - `level`：`UA normal` < `LEVEL_PRESENTATIONAL_HINTS`（獨立層級，確保 Shadow DOM `:host` 勝過 hints 且 `revert`/`revert-layer` 行為精確）< `Author normal` < `Animation` < `Author !important` < `UA !important`（註：Transitions 在 animation 取樣層套用）。
   - `tree`：normal 時外樹勝內樹（`!tree_order`）；`!important` 時內樹勝外樹（`tree_order`）。
   - `style_attribute`：inline `style` 在同 `(level, tree)` 下排在所有 `@layer` 之上——**含 `!important`**（即 inline `!important` 勝過 `@layer` `!important`，符合 CSSWG #6894 與 Blink）。
   - `layer: u16`：
     - Presentational hints（獨立 `LEVEL_PRESENTATIONAL_HINTS = 1`）：`layer = 0`。
     - Author normal（`LEVEL_AUTHOR_NORMAL = 2`）：具名／匿名 `@layer` = `1..=65534`、unlayered = `u16::MAX`。
     - Author `!important`（`LEVEL_AUTHOR_IMPORTANT = 4`）：取 `!layer_order`，因此最先宣告的層（`1`）反轉為最高，unlayered（`u16::MAX`）反轉為 `0` 最低，presentational hints 無 `!important`。
4. **Author `revert` 與 Animation / Shadow DOM**：
   - 依規格，Author origin 的 `revert` 回退至前一個 origin（machopo 無 User origin，故直接回退至 `UA normal`，同時跳過 Author normal、Shadow tree 與 presentational hints；而 `UA !important` 優先序高於 Author，早已在高到低掃描中先套用）。
   - Keyframe（`LEVEL_ANIMATION = 3`）內的 `revert` 跳回 UA；`revert-layer` 則回退至 Author origin（見 `web-animations/interfaces/KeyframeEffect/copy-constructor-revert-layer.html`：`revert-layer in a keyframe follows the author value as it changes`）。
5. **Custom Properties + `var()` 展開後回退**：
   - 若 `--a: var(--b)` 而 `--b: revert-layer`，`Resolver::resolve` 替換後再次辨識出 `RevertLayer`，可查到 `--a` 在更低層（或更低 origin）的宣告並繼續參與 cycle detection（實作已於含 `var()`／`revert*` 時攜帶同屬性次高優先序後備鏈）。
6. **`cascade_inherited_only`（MPC partial hit）與 `cascade_highlight`（`::selection`）**：
   - 兩者皆須共用同一份 rollback cutoff 邏輯；`CachedBlock` 納入 `layer: u16`（及必要之 shadow tree 區分）後，確保不同層組合不會誤命中同一份 MPC entry。
   - `AuthorStyled`（供 `theme::adjust_style` 判斷作者是否覆寫背景／邊框）只在真正套用非 revert 宣告時才置位。

### 3.2 `@layer` 跨表合併與 `@keyframes`
- **TreeScope 隔離**：document 的所有 `<style>`、`<link>` 與 `adoptedStyleSheets` 共用一份 `CascadeLayerMap`；每個 `ShadowRoot` 各自獨立合併，互不影響。
- **條件規則內的 `@layer`**：不成立的 `@media` 或 `@supports` 內的 `@layer`（含 statement）**不可**影響層序；當 viewport 改變導致 `did_media_query_results_change()` 翻轉時重建 `RuleSet` 並重新合併 `CascadeLayerMap`。
- **匿名層唯一性**：每次出現匿名 `@layer { ... }` 都是獨立不可合併的層（在局部層樹與合併時絕不依空字串合併）。
- **`@keyframes` 層序**：`RuleSet::keyframes` 改以 `(name, local_layer)` 保留該層最後一條規則，由 `crates/style/src/lib.rs` 的 `find_keyframes`／`find_keyframes_in_scope`（與 `Walk::find_keyframes`）跨同一 TreeScope 各 `RuleIndex` 比較 `(scope_layer_order, index_pos)` 取最高者。
- **Invalidation**：若 TreeScope 合併前後之層名／層序（映射表）改變，`sheets_change` 必須退回 `SheetsChange::Everything`（ShadowRoot 退回整棵 shadow tree 重算），因既有未改動規則的相對優先序已變。

### 3.3 CSS Nesting、`CSSNestedDeclarations` 與 CSSOM / DevTools
- **`CSSNestedDeclarations` 規格重點（2024 修訂版）**：
  - 寫法如 `#id, .cls { color: red; .child {} color: blue; }` 或 `#id, .cls { @media all { color: blue; } }`：後段 `color: blue` 包裝成 `CSSNestedDeclarations`。
  - 匹配時沿用最近外層 `StyleRule` 的**原始展開 selector list**（各自保留 `#id` 的 `(1,0,0)` 與 `.cls` 的 `(0,1,0)` specificity，**不可**包成 `:is(#id, .cls)`，且對 `.a::before { @media all { content: "x"; } }` 同樣生效）。
  - 相反地，顯式或隱式巢狀 `StyleRule`（如 `#id, .cls { & { color: blue; } }`）依規範透過 `replace_parent_selector` 展開為 `:is(#id, .cls)`，兩者行為刻意不同，WPT `css/css-nesting/` 有專門測試區分。
- **COW `Arc::ptr_eq` 與 `resolve_rule_urls` 修正**：
  - `StyleSheetContents::with_rules` 若在插入後才跑 `resolve_rule_urls`，會產出新 `Arc` 導致與已建立之 `dom::CssRule` 內快取的 `Arc` 失配。已於 `dom_api` 的 `insert_rule` 經 `CssRule::insert_rule_in_context`（內部呼叫 `resolve_rule_urls`）與 `set_rule_block` 呼叫 `CssPropertyValueSet::resolve_urls`，先解析 `url()` 再寫入樹與 `dom::CssRule`。
- **CSSOM 介面與既有測試調整**：
  - `crates/dom_api/src/interfaces.rs`：`CSSStyleRule : CSSGroupingRule`、`CSSLayerBlockRule : CSSGroupingRule`（`name: DomString`）、`CSSLayerStatementRule : CSSRule`（`nameList: FrozenStrings`）、`CSSNestedDeclarations : CSSRule`（`style: CSSStyleProperties` + `[PutForwards=cssText]`）；三個新介面 `CSSRule.type` 皆回傳 `0`。
  - 同步更新介面斷言測試：`crates/dom_api/tests/it/table.rs`、`crates/dom_wasm/tests/it/wit.rs`（非 node 介面不匯出至 `machopo-dom.wit`）、`crates/dom_js/tests/it/style_sheets.rs`（原斷言 `CSSStyleRule` 不繼承 `CSSGroupingRule`）。
- **DevTools 與 `css::inspector`**：
  - `crates/css/src/inspector.rs`（`SourceRuleKind`、`declarations_for_inspector`）與 `crates/renderer/src/render_thread/css_agent.rs`（`rule_path`、`keyframes_path`、`rule_json`）已擴充進入 `LayerBlock`、`Style` 子規則與 `NestedDeclarations`，確保 `CSS.getMatchedStylesForNode` 保留正確原文 range 與宣告狀態。

## 4. 上游與既有 WPT 盤點（2026-12-06 實作前基線；實際納入結果見 `progress.md`）

- **上游可匯入目錄（`../third_party/wpt`，實作前尚未加入 `tests/wpt/include.txt`）**：
  - `css/css-cascade/`：141 份測試（含 44 份 `layer*`、39 份 `revert*`；部分依賴 `@import`/`@property`/`@scope`/`revert-rule`）。
  - `css/css-nesting/`：47 份測試（涵蓋 `&`、相對選擇器、隱式巢狀、`CSSNestedDeclarations`、序列化與 CSSOM `insertRule`）。
- **實作前 `tests/wpt/metadata/` 盤點受惠項目**：
  - `css/cssom/`：`idlharness.html`、`CSSRule-type.html`、`cssstyledeclaration-nested.html`、`grouping-rule-no-nested-declarations.html`、`CSS-supports.html`；
  - `css/css-variables/`：`variable-css-wide-keywords.html`、`variable-css-wide-keywords-after-substitution.html`、`variable-definition-keywords.html`、`revert-in-fallback.html`、`revert-layer-in-fallback.html`；
  - 其餘模組：`css/css-backgrounds/parsing/border-radius-valid.html`、`css/css-ui/parsing/caret-color-valid.html`、`css/css-transforms/parsing/webkit-transform-valid.tentative.html`、`css/css-text/parsing/text-wrap-mode-valid.html`、`css/css-text/parsing/white-space-collapse-valid.html`、`css/css-text/parsing/text-wrap-valid.html`、`css/css-pseudo/selection-background-color-revert.html`、`css/css-display/display-contents-pseudo-click-target.html`、`web-animations/interfaces/KeyframeEffect/copy-constructor-revert-layer.html`。
