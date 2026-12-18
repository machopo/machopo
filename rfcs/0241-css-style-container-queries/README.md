# RFC 0241：CSS Style Container Queries（`@container style(...)` 與 Style Range Queries）

- 開始日期：2026-12-19
- 狀態：🚧 已排程：2026-12-19
- 細節：無（主要選項比較與架構皆收錄於本檔）

## 摘要

實作 CSS Conditional Rules Module Level 5 的樣式容器查詢（Style Container Queries），涵蓋自訂屬性宣告查詢（`style(--foo: bar)`、`style(--foo)`、`!important`、`var()` 代換、CSS-wide keywords 與 `@property` 型別化比對）、樣式範圍查詢（Style Range Queries，如 `style(--x >= 3)`、`style(10px <= --len < 20px)`、`style(mod(var(--n), 2) = 0)`），以及 CSS Color 4 § 12 色彩相等比對。建構於 RFC 0234（尺寸容器查詢）與 RFC 0236（CSS Properties and Values API Level 1）的既有基礎之上，純 safe Rust、零新增 `unsafe`、零新增外部 crate、零新增 `GcObject` 型別、不動 `dom_api`/`renderer`/`browser`/`protocol`/`net`（與進行中的 CSP P2／F 完全零衝突），守住 `ComputedStyle <= 176 B` 與 `ActiveRule == 16 B`，並對未使用 `style()` 查詢的頁面維持零額外開銷與 100% 平行 `StylePool`。

## 動機

現代設計系統與元件庫常以自訂屬性作為狀態旗標或主題參數（例如 `--theme: dark`、`--variant: compact`、`--columns: 3`），再由子元件透過 `@container style(...)` 切換整組版面與樣式，避免重複維護大量 modifier class。現況下 machopo 已完成兩塊關鍵前置基礎：

- **RFC 0234** 已建立 `@container` 解析／序列化／三值邏輯、`ActiveRule::container_query` 零膨脹索引、`RuleSet::container_queries`、`StyleEngine::containers`、`ContainerQueryEvaluator`、單趟交錯 Style／Layout 與 `CSSContainerRule`。
- **RFC 0236** 已建立 `@property`、`CSS.registerProperty()`、`PropertyRegistry`、15 種型別化語法（`TypedCustomValue`／`ComputedCustomValue`）、`RareNonInherited::non_inherited_variables` 與相對單位計算值求值。

目前 `@container` 遇到 `style(...)` 仍被當作 `<general-enclosed>` 丟棄求值（一律回傳 `unknown`），造成以下缺口：

1. **功能與相容性缺口**：使用 `@container style(--*)` 與 `style(a < b)` 的現代 CSS 元件規則完全不生效；WPT `css/css-conditional/container-queries/` 中超過 30 支 `style()` 相關測試因 `assert_implements_style_container_queries()` 無法執行。
2. **複合查詢缺口**：結合尺寸與樣式的查詢（如 `@container (width >= 400px) and style(--layout: grid)` 或 `@container (width >= 0px) or style(--foo: bar)`）與巢狀尺寸／樣式容器皆無法正常運作。

### 目標

- 解析、規範化序列化並求值 `@container` 中的 `style(...)` 查詢，包含：
  - 自訂屬性存在性查詢 `style(--foo)`（比對計算值是否異於初始值）與宣告比對 `style(--foo: value)`（支援空值 `style(--foo: )`、忽略 `!important`、`var()` 對容器自身計算值代換且不形成循環、CSS-wide keywords `initial`/`inherit`/`unset`/`revert`/`revert-layer`）。
  - 未註冊與萬用 `*` 自訂屬性的 token 裁剪比對（忽略前後空白、保留內部空白與原始拼字），以及非 `*` 已註冊自訂屬性的型別化計算值比對（含 `em`/`rem`/`lh`/`rlh`/`vw`/`vh`/`cqi`/`cqw`、`calc()`、`light-dark()` 與 `color-scheme`）。
  - CSS Color 4 § 12 色彩相等比對（含 § 4.4.1 無效分量轉 missing、`none` 不等於 `0`、同色空間／sRGB 群組比較與跨色空間 `oklab` 轉換比較）。
  - Style Range Queries：`style(a <op> b)` 與 `style(a <op1> b <op2> c)`（`<`、`<=`、`=`、`>=`、`>`），運算元支援 `<custom-property-name>`、數字／百分比／長度／角度／時間／解析度字面值、數學函式（含內嵌 `var()`）、`var()` 與 CSS-wide keywords。
  - `not` / `and` / `or` 三值邏輯、任意多層括號群組保留序列化，以及未知特性（如非自訂屬性 `style(prop: val)`）依規範觸發容器選取失敗。
- 依 CSSWG #7066 讓所有元素預設皆為合法 style container：匿名純 `style()` 直接選取 flat-tree parent（偽元素選取 originating element，`:root` 無父容器回 `false`），具名或複合 `size + style` 選取對應祖先容器，支援 `display: contents`／`display: none`／`display: inline` 與 Shadow DOM flat-tree 跨界查詢。
- 建立精準動態失效機制（涵蓋繼承與非繼承自訂屬性變更、`font-size`/`line-height`/`font-family`/`color-scheme` 變更、`:root` `rem`/`rlh` 變更、`container-name` 增刪改、`@property` 規則異動、外層尺寸容器縮放與 `display: contents` 後代重算），且對無 `style()` 頁面維持 0% 開銷與 100% 平行 `StylePool`。
- 納管 `css/css-conditional/container-queries/` 中穩定通過的 `style()` WPT 測試，並擴充 `about:demo` 與自動化情境測試。

### 明確不在範圍內

- **標準非自訂屬性的 style queries**（如 `style(color: green)`、`style(display: flex)`）：CSS Conditional 5 尚未定案且 Chrome 152、Firefox、Safari 皆未實作，維持視為未知特性（`<general-enclosed>`）。
- **CSS Values 5 `attr()` 值代換與 `env()` 環境變數**：machopo 尚未實作這兩個函式（見 `docs/limitations.md`），留待各自 RFC 補齊；本 RFC 在解析期接受結構合法語法並在求值期誠實退回 `false`（見「已決定的事項」第 5 條）。
- **`scroll-state()` 容器查詢**：獨立的捲動狀態追蹤功能，延後至後續 RFC。
- **尚未實作之正交特性**：垂直 `writing-mode`（`vi`/`vb` 切換）、`@font-face` metric override（`ascent-override`/`descent-override`/`line-gap-override`）、`::part()`、declarative `<template shadowrootmode>`、`zoom` 與 `revert-rule`。
- **`dom_wasm` WIT 擴張與新 CSSOM 介面**：`CSSContainerRule` 已由 RFC 0234 完成，無需新增 DOM 介面。

### 本 RFC 解決的 `docs/limitations.md` 限制

完成時同步更新 `docs/limitations.md`：

- 「Parser 和載入」：`@container` 段落從「尚未支援 `style()` 與 `scroll-state()` 容器查詢」改為記錄已支援自訂屬性 `style()` 與 Style Range Queries（含型別化比對、CSS Color 4 色彩相等與 `var()` 代換），並明確列出剩餘限制（標準非自訂屬性 `style()`、`style()` 內 `attr()`/`env()` 求值、`scroll-state()`、垂直 `writing-mode` 與 `@container` 尺寸 prelude 內 `var()`）。

## 設計概要

完成後，網頁作者可直接撰寫自訂屬性樣式查詢與範圍查詢，無需額外宣告 `container-type`：

```css
@property --columns {
  syntax: "<integer>";
  inherits: false;
  initial-value: 1;
}

.panel {
  --theme: dark;
  --columns: 3;
}

/* 匿名純 style()：自動查詢直屬父元素（偽元素查自身） */
@container style(--theme: dark) {
  .card {
    background: #111;
    color: #fff;
  }
}

/* 範圍查詢與數學函式 */
@container style(2 <= --columns < 5) and style(mod(var(--columns), 2) = 1) {
  .card {
    grid-template-columns: repeat(3, 1fr);
  }
}

/* 具名容器與尺寸複合查詢 */
@container card-shell (inline-size >= 400px) and style(--theme: dark) {
  .card-title {
    font-size: 1.25rem;
  }
}
```

從行為面看：

1. **預設 Style Container**：所有元素皆為 style container（包含 `display: contents`、`display: none`、`display: inline` 與 `:root`）。匿名純 `style(...)` 查詢直屬 flat-tree parent（`::before`/`::after`/`::marker` 查詢 originating element）；具名查詢往上找最近的同名容器；與尺寸特性合併的條件找最近滿足尺寸軸向（與名稱）的容器同時求值兩者。
2. **比對語意**：
   - 未註冊自訂屬性忽略前後空白，保留內部空白與原始拼字（`100.00` ≠ `100`、`a   b` ≠ `a b`）；`style(--x)` 在值異於初始值時為真（空值 `--x: ;` 亦為真）；`style(--x: revert)` 與 `style(--x: revert-layer)` 永遠為假。
   - 已註冊自訂屬性依其 `syntax` 在被查詢容器的字型、視口、外層尺寸容器與 `color-scheme` 環境下計算後再做型別化比對；`<color>` 依 CSS Color 4 § 12 比對（同色異寫法相等、無效色相忽略、顯式 `none` 不等於 `0`）。
   - Style Range Queries 在同維度型別之間做數值比較（`0` 與 `<length>` 相容，`0 = 0px` 為真但 `0 = 0deg`、`3px > 3`、`1px >= 1%` 皆為假）。
3. **動態更新**：修改容器的繼承／非繼承自訂屬性、字型大小／行高、`color-scheme`、`container-name`、`:root` 字級／行高或刪除 `@property` 規則時，下一幀或 `getComputedStyle()` 皆立即反映最新查詢結果。

## 詳細設計

### 1. CSS Color 4 § 12 色彩相等（`computed_style`）

- 於 `crates/computed_style/src/color_space.rs` 新增 `CssColor::css_color_equal(&self, other: &Self) -> bool`（對照 CSS Color 4 § 12「Comparing Color Values」）：
  1. 依 § 4.4.1 將兩側的無效分量（powerless component）正規化為 missing（`none`）：`lch` 於 `C <= 0.0015`、`oklch` 於 `C <= 0.000004`、`hsl` 於 `S <= 0.0`（或 `L == 0` / `L == 100`）、`hwb` 於 `W + B >= 100.0` 時色相為 powerless。
  2. `SrgbLegacy`、`Srgb`、`Hsl`、`Hwb` 若皆無非 powerless 之顯式 missing 分量，歸入同一個 `sRGB` 群組轉為 `f64` sRGB 比較；任一側帶有非 powerless 的顯式 `none` 時保留其色空間與 `missing` bitmask，僅在同色空間且 `missing` bitmask 完全一致時逐分量比較（確保 `hwb(none 0 100)` ≠ `black`）。
  3. 兩側同色空間時直接以 epsilon（`1e-5`）逐分量比較（色相以 mod 360 距離比較）；兩側不同色空間且均無非 powerless 顯式 `none` 時轉換至 `oklab` 以 epsilon 比較（確保 `black`、`color(display-p3 0 0 0)`、`oklch(0 0 0)`、`lab(0 0 0)` 皆相等）。
- 於 `crates/computed_style/src/variables.rs` 新增 `ComputedCustomValue::style_query_eq(&self, other: &Self) -> bool`：對 `Color(StyleColor)` 呼叫 `StyleColor::style_query_eq`（`CurrentColor == CurrentColor`，具體色走 `css_color_equal`），對 `SpaceList`/`CommaList` 遞迴比對，其餘變體沿用精確型別比對。

### 2. `style()` 語法解析、序列化與求值（`css`）

- **AST 擴充（`crates/css/src/container.rs`）**：
  - `ContainerCondition` 新增 `Style(StyleQuery)` 變體；`ContainerQuery` 新增 `has_style_feature: bool` 預計算旗標。
  - `StyleQuery` 樹對應 CSS Conditional 5 `<style-query>`：
    - `Not(Box<StyleQuery>)`
    - `And(Vec<StyleQuery>)`
    - `Or(Vec<StyleQuery>)`
    - `Group(Box<StyleQuery>)`（忠實保留外層多餘括號供 `conditionText` 序列化）
    - `Feature(StyleFeature)`
    - `Unknown(String)`（`<general-enclosed>`，使外層 `has_unknown_feature()` 為 `true`、容器選取失敗）
  - `StyleFeature`：
    - `Boolean { name: Arc<str> }`（`style(--foo)`）
    - `Declaration { name: Arc<str>, value: StyleFeatureValue }`（`style(--foo: ...)`，忽略可選尾端 `!important`）
    - `Range { first: StyleRangeOperand, first_cmp: RangeComparison, second: StyleRangeOperand, second_part: Option<(RangeComparison, StyleRangeOperand)> }`
  - `StyleFeatureValue`：區分 `Empty`（`style(--foo: )`）、`CssWide(CssWideKeyword)`（`initial`/`inherit`/`unset`/`revert`/`revert-layer`）與 `Raw { text: Arc<str>, has_var: bool, url_context: Option<UrlContext> }`（保留內部空白與原始數字拼字，只規範化前後空白與冒號後單一空白）。
  - `StyleRangeOperand`：區分 `CustomProperty(Arc<str>)`、`CssWide(CssWideKeyword)`、`Typed(StyleRangeValue)`（已解析的數字／百分比／長度／角度／時間／解析度／`Calc` 與 `BareZero`）、`Dynamic(Arc<str>)`（含 `var()` 之單值或數學函式，於求值期代換後再解析）與 `UnsupportedSubstitution(Arc<str>)`（含 `attr()`/`env()`，依決定 5 處理）。
- **數學與維度解析複用（`crates/css/src/calc.rs`）**：
  - 公開純函式解析任意單一可比較值（`<number>`、`<percentage>`、`<length>`、`<angle>`、`<time>`、`<resolution>` 與 `calc()`/`min()`/`max()`/`clamp()`/`round()`/`mod()`/`rem()`/`abs()`/`sign()`/三角／指數），回傳 `StyleRangeValue` 供解析期與 `var()` 代換後共用。
- **求值介面（`crates/css/src/container.rs`）**：
  - 新增 `StyleEvalContext<'a>`（借用被查詢容器的 `ComputedStyle`、延遲查詢其父元素 `ComputedStyle` 的 closure、`PropertyRegistry` 與 `ComputeContext`），擴充 `ContainerQuery::evaluate` 接收 `Option<&mut StyleEvalContext<'_>>`（無 `style()` 的純尺寸查詢零額外開銷）。
  - 實作完整求值規則：
    - `Boolean`：計算值是否異於初始值。
    - `Declaration`：`revert`/`revert-layer` 一律回 `false`；`initial` 比對初始值；`inherit` 比對父層計算值（無父層時為初始值）；`unset` 依是否繼承分派至 `inherit` 或 `initial`；一般值先以容器已計算自訂屬性執行 `var()` 代換（`--foo: var(--foo)` 直接讀取容器現值，不構成循環），再依未註冊（裁剪原始 token）或已註冊非 `*`（`syntax.parse_value` → `compute` → `style_query_eq`；解析失敗 IACVT 回 `false`）比對。
    - `Range`：將兩端（或三端）各自求解為 `(DimensionKind, f64, is_bare_zero)`；型別相容（含 `BareZero` 與 `Length`）才比對 `holds_f64`，不相容或任一端無效回 `false`。
- **`RuleSet` 零膨脹旗標（`crates/css/src/rule_set.rs`）**：
  - `RuleSet` 新增 `has_style_container_queries: bool`（收集 `CssRule::Container` 時若任一查詢 `has_style_feature()` 即置位），並於 `has_style_container_queries()` 暴露給 `style`；`ActiveRule` 維持 `16 B` 不變。

### 3. 容器選取、失效傳播與快取整合（`style`）

- **容器堆疊與選擇（`crates/style/src/container.rs`、`crates/style/src/lib.rs`）**：
  - `ActiveContainer` 將 `font: Arc<FontDescription>` 與 `line_height: LineHeight` 整合為 `style: Arc<ComputedStyle>`（欄位更少且直接取得自訂屬性與 `used_color_scheme`）。
  - `Parents` 新增 `element: Option<NodeRef<'gc>>`（紀錄直屬 flat-tree parent 節點；根元素為 `None`）。
  - `select_container` 規則：
    1. `query.has_unknown_feature()` → `None`（容器選取失敗，回 `false`）。
    2. `query.name().is_some() || !query.required_axes().is_empty()` → 沿既有 `self_container`＋`active_containers` 由內往外選取（與 RFC 0234 一致）。
    3. 否則為**匿名純 `style()` 查詢** → 若為偽元素（`self_element` 存在）則選取 originating element 自身；否則選取 `parents.element`（直屬 flat-tree parent，`<html>` 無父元素回 `None`）。其 `ancestors_above`（供查詢內 `cqi`/`cqw` 求解）為排除自身後的 `active_containers` 前綴。
- **快取與精準失效（`crates/style/src/container.rs`、`crates/style/src/lib.rs`）**：
  - `ContainerState` 保存 `style: Arc<ComputedStyle>`（僅多一個共享指標），`evaluator_cache` 統一快取尺寸與樣式查詢結果（含 `uses_style: bool`、`uses_color_scheme: bool` 與 `uses_inherit_keyword: bool` 標記）。
  - 具名／尺寸容器在 `variables`、`rare.non_inherited_variables`、`font`、`line_height`、`used_color_scheme` 或 `property_registry_generation` 變更時，經 `container_evaluator_changed` 僅重驗已快取查詢，有任一結果翻轉（或首次／有未快取 style 查詢）才升級 `Mode::Subtree`。
  - 匿名普通元素僅在 `walk.has_style_container_queries` 為 `true` 時啟用額外守衛：
    - `old.rare.non_inherited_variables != style.rare.non_inherited_variables` 時設 `differs = true`（`Mode::Element` 重算直屬子元素）；
    - `Walk` 持有輕量單槽 per-parent 求值快取 `Option<(NodeId, FxHashMap<(usize, usize), bool>)>`，同一父元素下的大量兄弟共用求值結果，離開父元素即覆寫回收；
    - 偽元素 `restyle_pseudos` 在自身 `style` 變更時已連同 `self_element` 一起重算，覆蓋 `pseudo-elements-005.html` 與 `query-style-color.html`。
  - **平行 Style 守衛**：`Walk::has_style_container_queries` 為 `true` 時，`try_parallel` 退回單執行緒 `Walk`；為 `false` 時維持 100% 既有平行 `StylePool` 零開銷路徑。
  - **DevTools `StyleEngine::explain()`**：同步傳入 `parent_element` 與 `property_registry`，確保 `CSS.getMatchedStylesForNode` 正確呈現命中的 `@container style(...)` 規則。

### 測試

- **單元測試**：
  - `computed_style`：CSS Color 4 § 12 色彩相等（跨色空間、sRGB 群組、`lch`/`oklch`/`hsl`/`hwb` powerless 邊界含精確 epsilon `0.0015` / `0.000004`、`none` 不等於 `0`）。
  - `css`：`style()` 解析與序列化（大小寫規範化、保留括號、identifier 跳脫、空值、空白保留、`!important`、`not`/`and`/`or`、range 單／雙邊、非法語法退回 `<general-enclosed>`）、宣告與範圍求值（`var()`、CSS-wide keywords、已註冊型別、`BareZero`、不相容維度、`attr()`/`env()` 退路）。
  - `style`：匿名／具名／複合 size+style／巢狀／偽元素／Shadow DOM 選取、繼承與非繼承自訂屬性動態失效、`em`/`rem`/`lh`/`rlh`/`cqi` 動態更新、`container-name` 增刪改、`@property` 刪除、per-walk 快取與 `ContainerQueryEvaluator` 未翻轉零重算、4 執行緒 `StylePool` 一致性、`explain()`。
- **突變測試（`test.py mutate`）**：每個階段對新增核心邏輯撰寫 mutation spec 並確認 100% 抓到，完成後移除 spec 並將紀錄留存於 `progress.md`。
- **WPT**：本機全量跑 `css/css-conditional/container-queries/`，納管所有新通過測試至 `tests/wpt/include.txt` 並收斂既有 `.ini`。
- **端對端情境與視覺驗證**：擴充 `resources/demo.html` `#container-queries-demo` 與 `tests/scenarios/container-queries.txt`，並檢視截圖確認視覺正確。

### 分階段

1. **第 1 階段 — 語法、序列化、求值引擎與 CSS Color 4 色彩相等（`computed_style`、`css`）**
   - `computed_style`：`CssColor::css_color_equal`、`StyleColor::style_query_eq`、`ComputedCustomValue::style_query_eq`。
   - `css`：`StyleQuery`／`StyleFeature`／`StyleRangeOperand` 解析與序列化、`calc.rs` range operand 解析、`StyleQuery::evaluate`（宣告＋範圍＋`var()`＋型別化）、`RuleSet::has_style_container_queries`。
   - 驗收：`computed_style` 與 `css` 單元測試、第 1 階段突變測試。
2. **第 2 階段 — `style` 執行期整合、動態失效、WPT 收斂納管與情境驗證（`style`、`resources`、`tests`、`docs`）**
   - `style`：`ActiveContainer` 整合 `Arc<ComputedStyle>`、匿名／具名／複合／偽元素／Shadow DOM 選取、`ContainerState` 與 per-walk 快取、繼承／非繼承／字型／root／`container-name`／`@property` 失效、`StylePool` 守衛與 `explain()`。
   - WPT 全量跑 `css/css-conditional/container-queries/` 並納管通過測試；擴充 `about:demo` 與 `tests/scenarios/container-queries.txt`；更新 `docs/limitations.md`、`crates/style/README.md`、`tests/wpt/README.md` 與 `rfcs/README.md`。
   - 驗收：`style` 單元測試、第 2 階段突變測試、WPT、情境測試、`cargo test --workspace`、`fmt`、`clippy`、`sanity.py`。

## 缺點

- **含 `style()` 頁面暫走單執行緒 Style**：當活躍樣式表包含 `@container style(...)` 時，整份文件的 `try_parallel` 會退回單執行緒 `Walk`。一般不含 `style()` 的頁面完全不受影響；未來若大型頁面大量使用 `style()` 且量測成為瓶頸，可再於 `FlatTree` 加入唯讀 `style()` 求值。
- **匿名父元素的非繼承屬性變更會重算全部直屬子元素**：當頁面有 `style()` 規則且某元素修改了 `inherits: false` 自訂屬性時，直屬子元素以 `Mode::Element` 重算（不向下擴散到孫代），即使子元素並未查詢該自訂屬性；因 `inherits: false` 僅在有 `@property` 且有 `style()` 的頁面上發生，實際成本極低。
- **未實作 `attr()`／`env()` 仍影響少數 WPT 子測試**：在 CSS Values 5 `attr()` 與 `env()` 補齊前，`query-evaluation-style.html` 等少數子測試仍無法全數通過，須以最小 `.ini` 或延後納管處理。

## 理由和其他做法

- **涵蓋範圍（1A vs 1B）**：
  - **1A（採用）**：一次涵蓋 Custom Property Declaration `style()` ＋ Style Range Queries ＋ CSS Color 4 § 12 色彩相等（不含標準屬性 `style(color: ...)`、`attr()`、`env()`、`scroll-state()`）。優點：釘選 WPT 的解析、序列化、求值與 `CSSContainerRule` 測試全部將 range queries 與核心宣告測試綁在同一檔案裡，且 `calc.rs` 與 `color_space.rs` 底座均已備齊，邊際實作成本低、WPT 收割率最高。
  - **1B**：只做 Declaration `style()`，延後 Style Range Queries 與色彩相等。缺點：`at-container-style-parsing.html`、`at-container-style-serialization.html`、`query-evaluation-style.html`、`container-rule-cssom.html`、`query-style-color*.html` 都會有大量子測試失敗，日後仍要重改 `StyleFeature` AST。
- **容器追蹤與選擇模型（2A vs 2B）**：
  - **2A（採用）**：`StyleEngine::containers` 與 `active_containers` 維持只存具名／尺寸容器，匿名純 `style()` 直接瞄準 `Parents::element`（偽元素瞄準自身），對無 `style()` 頁面零開銷。
  - **2B**：全樹所有元素（或所有帶自訂屬性的元素）皆登錄進 `StyleEngine::containers` 與 `active_containers`。缺點：對 Speedometer 等萬級節點頁面造成嚴重記憶體膨脹與 `FxHashMap` 存取成本，且破壞平行 `StylePool`。
- **動態失效與快取策略（3A vs 3B）**：
  - **3A（採用）**：具名／尺寸容器透過 `ContainerState::evaluator_cache` 精準比對查詢翻轉才升級 `Mode::Subtree`；匿名父元素在 `has_style_container_queries` 時對非繼承自訂屬性變更設 `Mode::Element`（直屬子元素）並搭配 per-walk 單槽父容器求值快取；含 `style()` 頁面 `StylePool` 退回單執行緒 `Walk`。兼顧正確性、零跨幀記憶體膨脹與無 `style()` 頁面零成本。
  - **3B**：不做 `evaluator_cache` 精準比對與 per-walk 快取，任何自訂屬性變更一律升級 `Mode::Subtree`。缺點：改動無關自訂屬性會觸發整棵子樹全量重算，效能退化顯著。
- **Guaranteed-Invalid 與 IACVT 語意（4A vs 4B）**：
  - **4A（採用）**：已註冊非 `*` 自訂屬性查詢值解析失敗（IACVT）回 `false`（絕不退回 `initial-value`）；未註冊自訂屬性查詢值 `var(--unknown)` 產生 guaranteed-invalid 時與未設定自訂屬性比對為 `true`，同時通過 Interop 非 tentative 的 `custom-property-style-queries.html` 與 `style-query-registered-custom-invalid.tentative.html`，與 Chrome 152 一致。
  - **4B**：未註冊自訂屬性的 guaranteed-invalid 也一律回 `false`。缺點：破壞 Interop 測試 `custom-property-style-queries.html`，且與 Chrome 152 不一致。
- **未實作之 `attr()`／`env()` 處理（5A vs 5B）**：
  - **5A（採用）**：解析期依語法接受結構合法的 `attr(...)` 與 `env(...)` 為已知 `<style-feature>`／`<style-range-value>`（不降級為 `<general-enclosed>` `unknown`），求值期在 range 中安全回 `false`，使 `at-container-style-parsing.html` 全數通過且未來接上求值器無須重改解析器。
  - **5B**：解析期直接視為 `<general-enclosed>` `unknown`。缺點：`at-container-style-parsing.html` 會失敗並須額外維護 `.ini`。

## 先例

- **Chromium / Blink**：
  - `MediaQueryParser` / `ContainerQueryParser`（`third_party/blink/renderer/core/css/parser/`）將 `style(...)` 解析為 `MediaQueryExpNode` 樹，Chrome 142 起完整出貨 Custom Property 宣告與 Style Range Queries（同樣不支援標準屬性 `style(color: ...)`）。
  - `ContainerQueryEvaluator::EvalAndAdd` 與 `StyleContainerChanged` 僅對實際被查詢的容器在 `ElementRareData` 懶建 evaluator，並於樣式變更時逐條重驗已記錄查詢、僅在翻轉時向下傳播 `kRecalcContainerQueryDependent`。
  - **本 RFC 照做的部分**：預設所有元素皆為 style container（CSSWG #7066）、無 `style()` 頁面零開銷、具名／尺寸容器依 `evaluator_cache` 結果翻轉才失效子樹、Style Range Queries 維度相容與 `0` 長度特例、已註冊屬性 IACVT 回 `false` 與 CSS Color 4 § 12 色彩比較。
  - **刻意不同的部分**：不於 `dom::Node` 上掛 `ElementRareData` 存 per-element evaluator，改以 `StyleEngine::containers`（具名／尺寸容器）＋per-walk 單槽父容器快取（匿名容器）保持零 DOM 節點膨脹；含 `style()` 頁面於 `StylePool` 退回單執行緒 `Walk`。
- **WebKit / Safari**：Safari 18+ 已支援自訂屬性 `style()` 查詢（含 `@property` 型別化與跨 Shadow DOM）。
- **Gecko / Firefox**：已實作自訂屬性 `style()` 查詢（含命名容器否定修正與顏色比較）。

## 已決定的事項

2026-12-19 確認：

1. **涵蓋範圍（1A）**：一次實作完整的 Custom Property Declaration `style()`（`--x: val`、`--x`、`!important`、`var()`、CSS-wide keywords、`@property` 型別化比對）＋ Style Range Queries（單／雙邊維度比較與數學函式）＋ CSS Color 4 § 12 色彩相等比對；不含標準非自訂屬性 `style(color: ...)`、`attr()`、`env()`、`scroll-state()`、`writing-mode`。不選 1B。
2. **容器追蹤與選擇模型（2A）**：`StyleEngine::containers` 與 `active_containers` 維持只追蹤具名／尺寸容器（`ActiveContainer` 整合為 `style: Arc<ComputedStyle>`），匿名純 `style()` 直接瞄準直屬 flat-tree parent（偽元素瞄準自身），對無 `style()` 頁面零全樹登錄與零開銷。不選 2B。
3. **動態失效與快取策略（3A）**：具名／尺寸容器經 `ContainerState::evaluator_cache` 精準重驗、僅結果翻轉才升級 `Mode::Subtree`；匿名父元素僅在 `has_style_container_queries` 時對非繼承自訂屬性變更設 `Mode::Element` 並搭配 `Walk` 單槽 per-parent 求值快取；含 `style()` 頁面 `StylePool` 退回單執行緒 `Walk`。不選 3B。
4. **Guaranteed-Invalid 與 IACVT 語意（4A）**：對齊 Chrome 152——已註冊非 `*` 自訂屬性查詢值語法失敗或 `var()` 失敗（IACVT）直接回 `false`（絕不退回 `initial-value`）；未註冊自訂屬性查詢值 `var(--unknown)` 產生 guaranteed-invalid 時與未設定自訂屬性比對為 `true`；`revert`/`revert-layer` 永遠回 `false`。不選 4B。
5. **未實作之 `attr()`／`env()` 處理（5A）**：解析期接受結構合法的 `attr(...)` 與 `env(...)` 為已知 `<style-feature>`／`<style-range-value>`（不降級為 `<general-enclosed>` `unknown`），求值期在 range 中安全退回 `false`。不選 5B。
6. **第 2 階段 WPT 納管策略（2-1A）**：將 `css/css-conditional/container-queries/` 中所有 100% 通過、零 `.ini` 的 `style()` 測試納入 `tests/wpt/include.txt`；對少數因範圍外特性（`attr()`、`env()`、`writing-mode: vertical-rl`、`ascent-override`、`::part()`、declarative shadow DOM、`zoom`）僅部分子測試失敗但主體覆蓋率高的關鍵整合測試（如 `query-evaluation-style.html`、`style-range-dynamic.html`、`style-query-registered-custom-root-relative-units-change.html`），以最小 `.ini` 一併納管防回歸，其餘純範圍外檔案暫不納管。不選 2-1B。

## 待決定

無。

## 之後的可能

- **CSS Values 5 `attr()` 與 `env()` 接入 `style()`**：待 `attr()` 型別化代換與 `env()` 實作後，直接替換 `StyleRangeOperand::UnsupportedSubstitution` 與宣告代換的求值分支，並補齊 `style-query-attr-tainted.html`、`style-query-attr-change-svg.html` 等 WPT。
- **標準非自訂屬性 `style()` 查詢**：待 CSSWG 規範穩定與主流瀏覽器出貨後，在 `StyleFeature` 開放標準 `LonghandId` 並擴充失效追蹤。
- **含 `style()` 頁面之 `StylePool` 平行化**：若未來基準測試顯示大型 `style()` 頁面需多核加速，可將唯讀 `style()` 求值接入 `FlatTree`。
