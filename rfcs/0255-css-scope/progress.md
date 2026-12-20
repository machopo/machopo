# RFC 0255 的進度：CSS `@scope`（CSS Cascading and Inheritance Level 6）

- 開始日期：2026-12-20
- 完成日期：2026-12-20（Windows 11，x86_64）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：AST、Parser、RuleSet 骨架、CSSOM 與 Inspector | 完成 | 2026-12-20 |
| 第 2 階段：核心求值、Proximity 層疊、Shadow DOM 與隱含共享快取 | 完成 | 2026-12-20 |
| 第 3 階段：Style Invalidation、多核 `StylePool`、WPT 與收尾 | 完成 | 2026-12-20 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| 解析、序列化與 `RuleSet` | 嚴格（unforgiving）無偽元素 `<scope-start>`／`to (<scope-end>)`、雙維度 `ScopeContext`＋`in_style_rule`（頂層 vs 巢狀 statement `@layer`／全域名稱規則）、相對選擇器、`RuleSet` 零膨脹 `ScopeNode` 鏈（`ActiveRule == 16 B`、惰性 `rule_scopes`、`single_outer_scope()`、`ActiveRuleOrigin::ScopedDeclarations`）與 Inspector source range | `cargo test -p css`；WPT `css/css-cascade/at-scope-parsing.html`（43/43）、`css/css-cascade/at-scope-relative-syntax.html`（8/8） |
| CSSOM（`CSSScopeRule`） | `CSSScopeRule : CSSGroupingRule`（非 `CSSConditionRule`）、`start`、`end`、`type === 0`、`cssText`、`insertRule`／`deleteRule`／`selectorText` 雙維度語境、GC 存活、`dom_wasm` JS-only 豁免 | `cargo test -p dom_api --test it css_style::`、`cargo test -p dom_js --test it style_sheets::`、`cargo test -p dom_wasm --test it wit::`；WPT `css/css-cascade/scope-cssom.html`（13/13）、`css/css-nesting/nested-declarations-cssom.html`（12/12）、`css/cssom/CSSRule-type.html`、`css/css-cascade/idlharness.html` |
| 核心求值與 Proximity 層疊 | `CascadePriority::proximity: u16`（維持 `24 B`、`!important` 不反轉、`specificity`/`@layer` 優先於 proximity、多選擇器 `(specificity, proximity)` 合併）、donut `<scope-end>`、多重活化由近到遠回退、`&`／裸宣告零特異度、90 層深層迭代巢狀、隱含夾心、bytecode 與 `linear` 一致性、`single_outer_scope()` 整表早退 | `cargo test -p style_resolver`、`cargo test -p style --test it scope::`；WPT `scope-evaluation.html`（24/24）、`scope-proximity.html`、`scope-specificity.html`、`scope-nesting.html`（17/17）、`scope-deep.html`、`scope-layer.html`、`scope-name-defining-rules.html`、`scope-container.html`、`scope-media.html`、`scope-supports.html`、`scope-declarations.html`、`nested-declarations-matching.html` |
| 隱含根共享、Shadow DOM 與 DevTools | `<style>`／`<link>`／constructed／`adoptedStyleSheets` 隱含根外掛側表維持 `SheetTextCache` 與 `PinnedRuleIndex` 共享（`implicit_key` 隔離與搬移 `<style>` `scope_root` 差異不抵銷）、Shadow DOM 邊界（`:host`、`::slotted()`、UA shadow parts、多 shadow root 共享索引、featureless `:scope`）、偽元素與 `StyleEngine::explain()`／`css_agent` | `cargo test -p style --test it scope::`、`cargo test -p renderer`；WPT `scope-implicit.html`、`scope-implicit-remove-sheet.html`、`scope-shadow-sharing.html`、`scope-pseudo-element.html`、`scope-featureless.html`、`scope-ua-shadow-host.html`、`scope-style-sharing-001.html`、`scope-style-sharing-002.html` |
| 精細 Style Invalidation 與多核 `StylePool` | `<scope-start>`／`<scope-end>` 精細 descendant／sibling invalidation sets、`:nth-child(of S)` `sibling_then_descendant`、`:has()` 非主題 anchor、`RuleSetInvalidation` 細粒度 `selectorText` 改動、4 執行緒 `StylePool` 泛型 `ScopeFrame<u32>`（含 proximity、`:scope >`、`::marker`、祖先兄弟 `+`、`StyleRecalcRoot` 增量重算與樹外隱含 `<style>` 映為 `None`） | `cargo test -p style --test it scope::`；WPT `scope-invalidation.html`、`scope-hover.html`（4/4）、`scope-focus.html`（4/4）、`css/css-nesting/set-selector-text.html`（7/7） |
| 瀏覽器 Demo 與自動化情境 | `about:demo` `#at-scope-demo`（donut limit、proximity 競爭、隱含 `@scope`、互動切換重算與 `CSSScopeRule` CSSOM） | `python scripts/test.py scenarios at-scope` |

## 做過的檢查

- **Mutation test（總計 33/33 全數抓到，所有暫存 spec TOML 已刪除）**：
  - 第 1 階段（11/11 caught）：涵蓋 `crates/css/src/{selector,stylesheet,rule_set}.rs` 與 `crates/dom_api/src/cssom.rs`（移除 `parse_scope_prelude_list` 與 `SelectorList::parse` 重複之等價空清單檢查並改測 `::slotted()` 拒絕）。
  - 第 2 階段（12/12 caught）：涵蓋 `crates/style_resolver/src/cascade.rs` 與 `crates/style/src/{matcher,rule_index,scope,lib,rule_set_invalidation}.rs`；期間透過突變測試與 debug `debug_assert_eq!` 抓出兩項關鍵修正：搬移同 `Arc` 隱含 `<style>` 時 `changed_rules` 誤抵銷（加入 `(address, scope_root)` 鍵值修復），以及 `matcher.rs` featureless `:scope` 行為對齊 `selectors 0.40.0`。
  - 第 3 階段（10/10 caught）：涵蓋 `crates/style/src/{invalidation,rule_index,rule_set_invalidation,parallel,lib}.rs`；期間移除 `RuleIndex` 對 UA shadow part 的冗餘 `scope_force_any`（重算 `<input>` 本身即重算 UA shadow tree，移除後精準度更佳），並強化平行測試反轉 `.inner`/`.outer` 宣告序與雙層樹外 `<style>` 隔離驗證。
- **WPT 實機驗證**：納管 31 份 `css/css-cascade/` `@scope` 核心測試（全數零 `.ini` 通過），刪除過期的 `tests/wpt/metadata/css/css-nesting/set-selector-text.html.ini`，移除 `tests/wpt/metadata/css/cssom/CSSRule-type.html.ini` 的 `CSSScopeRule` 項目並清除 `tests/wpt/metadata/css/css-cascade/idlharness.html.ini` 全部 8 筆 `CSSScopeRule` 介面／原型／屬性失敗（僅留因缺 `@import` 導致索引移位的 6 項）；執行 `python scripts/test.py wpt css/css-cascade css/css-nesting css/cssom/CSSRule-type.html` 全數通過、零非預期結果。
- **情境測試**：`python scripts/test.py scenarios at-scope` 1/1 通過（驗證初始渲染、點擊切換前後像素差異與計算樣式）。
- **靜態檢查與格式**：`cargo fmt --check`、全文字檔 LF 換行檢查、`cargo clippy --workspace --all-targets -- -D warnings` 與 `python scripts/sanity.py deps/spans/boundary/unsafe/tests/numerics/docs` 全數通過（第 1 階段即依 `sanity.py boundary` 將 `implicit_scope_selectors` 由全域 `static` 改為 `RuleSet` 惰性欄位）。
- **完整 Workspace 測試**：於最終程式碼執行 `cargo test --workspace` 全數通過（註：Windows 高併發全量執行偶有既有 `shell` `automation_pipe` 兩筆不穩定測試 `discovery_tells_of_the_tabs`／`the_machopo_domain_uses_the_window`，單獨重跑均穩定通過）。
