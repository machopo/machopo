# RFC 0236：CSS Properties and Values API Level 1（`@property`、`CSS.registerProperty()`、`CSSPropertyRule`、型別化自訂屬性與動畫）

- 開始日期：2026-12-18
- 完成日期：2026-12-19
- 狀態：✅ 已完成：2026-12-19
- 細節：無（主要選項比較與設計皆收錄於本檔；驗收與檢查結果見 `progress.md`）

## 摘要

實作 CSS Properties and Values API Level 1 完整核心，涵蓋 `@property` 規則與 `CSSPropertyRule` CSSOM、`CSS.registerProperty()` JS API、完整語法字串（syntax string）解析與驗證、計算值時間型別化解析與絕對化、`inherits: false` 非繼承語意、初始值、單位循環（unit cycle）偵測、`getComputedStyle()` 枚舉與解析值，以及已註冊自訂屬性的 CSS Transition／`@keyframes`／Web Animations 插值（含相依標準屬性 `var(--x)` 逐幀連動）。核心約束為純 safe Rust、零新增 `unsafe`、零新增外部 crate、零新增 `GcObject` 型別、`dom_wasm` WIT 零擴張、不碰 `compositor`／`viz`／`browser`／`shell`、守住 `ComputedStyle <= 176 B`，並對未註冊任何自訂屬性的頁面維持零額外開銷。

## 動機

### 現況與問題

machopo 目前已支援 CSS Custom Properties Level 1（`--*` 與 `var()` 代換、`revert`/`revert-layer`、循環偵測），但所有自訂屬性皆為「無型別、必繼承、不可動畫的 token 序列」，造成三大缺口：

1. **無型別驗證、無初始值、不能關閉繼承**：無法對 `--*` 宣告語法約束、預設值或 `inherits: false`，元件樣式表易因父層變數汙染子元件，也無法在計算值時間提前絕對化 `em`/`rem`/`vw`/`cq*`/`calc()`。
2. **自訂屬性無法動畫**：現代網頁與設計系統（如漸層角度動畫、動態主題色、元件微互動）普遍以 `@property` 註冊 `<angle>`／`<color>`／`<length>`／`<number>` 後對 `--*` 做 `transition` 或 `@keyframes`；目前 `transition-property: --x` 不起作用，漸層等複合屬性內的 `var(--x)` 無法平滑插值。
3. **卡住後續 Web 平台能力**：Style Container Queries（`@container style(...)`）在規範與 WPT 中大量仰賴 `@property` 提供型別化值比較與非繼承語意；`CSS.registerProperty` 與 `@property` 也是多數現代 CSS 測試套件與框架的基礎能力。

同時，本專案先前已具備全部 15 種語法元件所需的解析、計算、序列化與插值底座（`CalcExpression` 計算表達式樹、10 個字型相對單位、6 個容器相對單位、CSS Color 4/5 與 `currentcolor` 延遲混色、3D Transforms 矩陣分解、`<resolution>`、`BackgroundImage` 與 `UrlContext`），適合直接整合。

### 目標

- 支援 `@property <custom-property-name> { syntax; inherits; initial-value; }` 規則解析、序列化、條件規則內嵌套（`@media`／`@supports`／`@layer`；巢狀於 style rule 內拒收，於 `@container` 內不生效）、Shadow DOM 全域註冊，以及僅對 JS 暴露的 `CSSPropertyRule`（`name`、`syntax`、`inherits`、`initialValue`）。
- 支援僅對 JS 暴露的 `CSS.registerProperty(PropertyDefinition)`，含完整 WebIDL 驗證、`SyntaxError`／`InvalidModificationError` 拋錯與優先權（JS 註冊恆高於 `@property`）。
- 支援全部 15 種 CSS Properties and Values Level 1 語法型別（`<length>`、`<number>`、`<percentage>`、`<length-percentage>`、`<color>`、`<image>`、`<url>`、`<integer>`、`<angle>`、`<time>`、`<resolution>`、`<transform-function>`、`<transform-list>`、`<custom-ident>`、`<string>`）、字面自訂關鍵字、`|` 聯集、`+` 空白清單、`#` 逗號清單與 `*` 通用語法。
- 支援計算值時間解析與絕對化（含 `em`/`rem`/`ex`/`cap`/`ch`/`ic`/`lh`/`r*`/`vw`/`cq*`/`calc()`／數學函式／相對 URL 固定／`<color>` 保留 `currentcolor`）、`inherits: false`、初始值、無效值回退（invalid at computed-value time）、`revert`/`revert-layer` 與標準屬性間的單位循環（unit cycle）偵測。
- 支援已註冊自訂屬性的 CSS Transition（含 `transition-property: all` 與具名 `--*`）、`@keyframes` 與 Web Animations（`element.animate()`）插值（單值與 `+`/`#` 清單），並讓引用 `var(--x)` 的標準屬性與子孫屬性逐幀同步更新。
- 納管 WPT `css/css-properties-values-api/` 穩定通過測試並補齊 `about:demo` 與自動化情境。

### 明確不在範圍內

- **CSS Typed OM（`CSSStyleValue`、`CSSUnitValue`、`CSSKeywordValue`、`attributeStyleMap`、`computedStyleMap`）**：屬獨立且龐大的 CSSOM 家族，待未來另開 RFC；本 RFC 僅處理 `getComputedStyle()`、`CSSPropertyRule` 與 `CSS.registerProperty()`。
- **Style Container Queries（`@container style(...)`）**：待本 RFC 落地後另開後續 RFC 串接 `PropertyRegistry` 與 `ContainerQueryEvaluator`。
- **實驗性 CSS Values 5 `attr()`／`ident()` 函式與 `color-contrast()`**：與本 RFC 正交，不納入。
- **`dom_wasm` WIT 擴張**：與其他 CSSOM 規則及 `CSS` namespace 一致，僅對 JS 暴露。

### 本 RFC 解決的 `docs/limitations.md` 限制

已完成更新與移除 `docs/limitations.md` 中下列條目：

- 「Parser 和載入」：移除「沒有……`@property`……」對 `@property` 的丟棄描述，並說明 `@property` 支援範圍與剩餘限制。
- 「Style」自訂 property 和 `var()`：移除「沒有 `@property` 和 `CSS.registerProperty`（每個自訂 property 都是沒有型別、會繼承的 token）」，改寫為描述型別化註冊、非繼承與計算值行為。
- 「Style」stylesheet 的 CSSOM：加入 `CSSPropertyRule`（僅對 JS 暴露，`name`、`syntax`、`inherits`、`initialValue`）與 `@property` 規則支援。
- 「Style」Transition 和 CSS animation：移除「自訂 property 不 transition（`transition-property` 裡的 `--foo` 什麼都不做）」，改寫為說明已註冊自訂屬性之 transition／keyframe 插值與剩餘邊角。
- 「Style」`CSS` namespace：更新 `CSS` namespace 補上 `registerProperty()`（僅對 JS 暴露，仍無 Typed OM）。
- 「自動化和除錯」：自 DevTools 丟棄 at-rule 清單中移除 `@property`。

## 設計概要

完成後，網頁作者與設計系統即可用標準方式宣告型別化自訂屬性與動畫：

```css
@property --angle {
  syntax: "<angle>";
  inherits: false;
  initial-value: 0deg;
}

@property --accent {
  syntax: "<color>";
  inherits: true;
  initial-value: rebeccapurple;
}

.card {
  --angle: 45deg;
  background: linear-gradient(var(--angle), var(--accent), transparent);
  transition: --angle 0.4s ease, --accent 0.3s linear;
}

.card:hover {
  --angle: 225deg;
  --accent: oklch(70% 0.2 150);
}
```

亦可在 JavaScript 中動態註冊：

```js
CSS.registerProperty({
  name: "--progress",
  syntax: "<percentage>",
  inherits: false,
  initialValue: "0%",
});
```

從行為面看：

1. **獨立初始值與非繼承**：宣告 `inherits: false` 的 `--angle` 不會繼承給子孫元素；子孫未宣告時直接得到 `initial-value`（`0deg`）。
2. **計算值時間驗證與絕對化**：宣告 `--gap: 2em`（`<length>`）在 `font-size: 20px` 的元素上計算為 `40px`，子孫繼承到的是 `40px` 而非原始 `2em`；若宣告值不合語法（如 `--angle: 10px`），屬 invalid at computed-value time，依 `inherits` 退回父值或初始值。
3. **相依屬性平滑動畫**：對 `--angle` 套用 `transition` 或 `@keyframes` 時，每個影格插值出新的角度，引用 `var(--angle)` 的 `linear-gradient(...)` 與所有相依屬性同步平滑更新。

## 詳細設計

以下依據已確認的 5 項核心決定（`1A`–`5A`），將架構分為五個部分說明。

### 1. 涵蓋範圍與語法／CSSOM 規則（`1A`）

- **涵蓋範圍**：完整實作 CSS Properties and Values API Level 1 核心 **＋ 自訂屬性動畫**（`@property`、`CSS.registerProperty()`、`CSSPropertyRule`、15 種語法元件與字面自訂關鍵字／`|`／`+`／`#`／`*`、非繼承與初始值、單位循環偵測、`getComputedStyle()`，以及 CSS Transition／`@keyframes`／Web Animations 插值與相依 `var()` 逐幀連動）；不含 CSS Typed OM 與 `@container style()`。
- **語法與規則解析（`crates/css`）**：
  - 新增 `property_registry` 模組，實作完整的 syntax string grammar parser（支援全部 15 種資料型別、字面自訂關鍵字、`|` 聯集、`+` 空白清單、`#` 逗號清單與 `*` 通用語法，並嚴格拒絕無效組合如 `<transform-list>+`、CSS-wide keyword、嵌套乘數與無效字元）。
  - 擴充 `CssRule::Property(Arc<PropertyRule>)` 與 `RuleSet::properties()`；`@property` 允許出現在頂層及 `@media`／`@supports`／`@layer` 內（僅於條件成立時生效），巢狀於 style rule 內拒收（同 `@keyframes`／`@font-face`），於 `@container` 內不納入全域註冊。
  - `@property` 區塊缺少必要 descriptor（`syntax`、`inherits`，或非 `*` 語法缺少 `initial-value`）或 descriptor 驗證失敗（含 `initial-value` 未通過計算無關性檢查）時，依規範於解析／註冊期丟棄或忽略；合法規則保留原始 `syntax` 字串與 `initial_value` token 供 CSSOM 序列化。
- **CSSOM 與 JS API（`crates/dom`、`crates/dom_api`、`crates/dom_js`、`crates/dom_wasm`）**：
  - `dom::RuleKind::Property` 對應僅對 JS 暴露的 `CSSPropertyRule`（`name`、`syntax`、`inherits`、`initialValue`；`CSSRule.type == 0`；通用語法 `*` 省略 `initial-value` 時 `initialValue` 回傳 `null`），接入 `insertRule`/`deleteRule` 階層與 `dom_wasm` WIT 豁免。
  - 於 `CSS` namespace 新增僅對 JS 暴露的 `CSS.registerProperty(PropertyDefinition)`，透過既有 `#[static_method]` + `#[window]` 取得呼叫端 realm 之 `Document`，執行完整 WebIDL 驗證並依規範拋出 `SyntaxError`（無效名稱／語法／初始值）或 `InvalidModificationError`（同文件重複註冊同名屬性）。

### 2. `ComputedStyle` 雙軌儲存與雙表徵型別化值（`2A`）

- **繼承與非繼承分離儲存（`crates/computed_style`）**：
  - `ComputedStyle::variables: StyleVariables`（8 B，persistent HAMT）維持保存未註冊屬性與 `inherits: true` 的已註冊屬性，保持既有的 O(1) `Arc::clone` 繼承快路徑。
  - 於既有 `Arc<RareNonInherited>` 內新增 `non_inherited_variables: StyleVariables`（8 B），專門保存 `inherits: false` 的已註冊屬性。**`ComputedStyle` 維持 `<= 176 B` 零增肥**，頁面未使用非繼承自訂屬性時共用 `RareNonInherited` 初始單例、零額外配置。
- **雙表徵值槽（`VariableValue`）**：
  - `StyleVariables` 的值槽為 `Option<VariableValue>`：
    - `VariableValue::Raw(Arc<str>)`：未註冊自訂屬性與 `*` 通用語法，維持現行零額外包裝。
    - `VariableValue::Typed(Arc<TypedCustomValue>)`：同時保存強型別 `ComputedCustomValue`（直接複用既有 `LengthPercentage`、`StyleColor`、`TransformOperation`、`BackgroundImage`、`CssUrlData`、`f32`/`i32`、自訂關鍵字與 `SpaceList`/`CommaList`）與快取標準序列化字串 `css: Arc<str>`。
  - `var()` 代換與 `getComputedStyle()` 直接以 O(1) 讀取快取字串（`<color>` 的 `currentcolor` 依元素 `color` 即時解析）；動畫插值與比較直接操作強型別 `ComputedCustomValue`，無須每幀重 parse CSS 字串。

### 3. `PropertyRegistry` 所有權、合併順序與 Shadow DOM（`3A`）

- **JS 註冊表（`crates/dom`）**：
  - `CSS.registerProperty()` 的註冊表以 `LocalExternal<RefCell<Option<JsPropertyMap>>>` 惰性掛載於 `dom::DocumentData`，搭配單調遞增 `registered_properties_version: Cell<u64>`，**零新增 `GcObject` 型別**。
- **合併與平行共享（`crates/style`）**：
  - `StyleEngine` 在 `collect_sheets` 與 `collect_shadow_sheets` 後，僅於表集合、媒體查詢結果或 `registered_properties_version` 變動時重建 `PropertyRegistry`：
    1. 收集文件與所有活躍 Shadow DOM 的 `RuleSet::properties()`（依 CSS Properties and Values 1 與 WPT `at-property-shadow.html`，Shadow DOM 內的 `@property` 屬文件全域註冊）。
    2. 依 `CascadeLayerMap` 層序 → 表序 → 宣告序合併，同層後者勝出。
    3. 最後套用 `JsPropertyMap` 覆寫（`CSS.registerProperty()` 恆高於任何 `@property` 規則）。
  - 合併結果包裝為不可變 `Send + Sync` 的 `Arc<PropertyRegistry>` 並附單調遞增 `generation: u64`；當文件與 Shadow DOM 均無任何註冊屬性時，直接共用靜態空單例（零配置且 O(1) 早退）。
  - 當 `PropertyRegistry` 實質改變時標記文件樣式失效，確保既有元素的初始值、型別解析與動畫 keyframes 同步更新。

### 4. Cascade 單位循環偵測、MPC 與平行 Style（`4A`）

- **零開銷快路徑（`crates/style_resolver`）**：
  - `registry.is_empty()` 時 100% 走既有 `cascade_as` 路徑，不配置任何暫存結構、不增加熱路徑分支成本。
- **按需 `PropertyResolver` 與單位循環偵測**：
  - `!registry.is_empty()` 時，高優先級標準屬性（`font-size`、`FontDescription`、`line-height`、`color-scheme`）與自訂屬性透過 `PropertyResolver` 共用解析中堆疊（對照 Blink `StyleCascade` + `CascadeResolver`）。
  - 高優先級屬性遇 `var(--x)` 時按需解析 `--x`；若 `--x` 的型別化求值使用了依賴棧上標準屬性的相對單位（例如 `font-size` 在棧上時 `--x: 2em` 使用 `em`/`ex`/`cap`/`ch`/`ic`/`lh`），立即判定為單位循環（invalid at computed-value time），依 `inherits` 退回繼承值或註冊初始值。
  - 高優先級就緒後，剩餘已註冊自訂屬性以完整 `ComputeContext` 求值並記入 `UnitFlags`（確保視口／字型／容器縮放精準失效）。`<color>` 類已註冊屬性保留 `StyleColor::CurrentColor`（及含 `currentcolor` 之延遲混色），於標準屬性消費與 `getComputedStyle()` 時依元素自身 `color` 解出；`<url>`／`<image>` 依宣告來源 stylesheet 的 `UrlContext` 在計算值時間固定相對 URL。
  - 支援 CSS-wide 關鍵字（`initial` 還原註冊初始值、`inherit` 顯式繼承父值即使 `inherits: false`、`unset` 依 `inherits` 分流、`revert`/`revert-layer` 沿候選鏈回退）。
- **MPC 與多核 `StylePool`（`crates/style_resolver`、`crates/style`）**：
  - `MatchedPropertiesCache::Environment` 新增 `property_registry_generation: u64`，註冊表異動即失效舊快取；含非繼承自訂屬性或依賴字型／視口／容器單位之項目守住 partial-hit 邊界。
  - `StylePool` 的 `ParallelShared` 直接持有 `Arc<PropertyRegistry>` 無鎖共享，讓全域宣告 `@property` 的現代網站與框架（如 Tailwind v4）完整保留多核平行 Style 加速。

### 5. 自訂屬性動畫與 `var()` 逐幀連動（`5A`）

- **統一屬性鍵（`crates/animation`）**：
  - 導入輕量 `PropertyName::{Longhand(LonghandId), Custom(Arc<str>)}` 貫穿 `TransitionOwner`、`Keyframe` 與 Web Animations effect；標準屬性維持 `Copy` / 零配置快路徑。
  - `TransitionProperty` 支援具名 `--*` 與 `all`（對已註冊自訂屬性觸發 transition，未註冊屬性不 transition）。
  - `KeyframeSource` 納入 `property_registry_generation: u64`，註冊語法變更時自動重算 keyframe 計算值。
- **型別化插值（`crates/css`）**：
  - 於 `css::interpolate` 新增 `interpolate_custom_value`，複用既有 `<length>`／`<percentage>`／`<length-percentage>`（含 `CalcExpression`）、`<color>`（Color 4/5 預設 `oklab`）、`<number>`／`<integer>`（四捨五入）、`<angle>`／`<time>`／`<resolution>` 與 `<transform-function>`／`<transform-list>` 矩陣分解插值器。
  - `+`（空白）與 `#`（逗號）清單支援同長度逐項插值，型別或清單長度不合、以及 `*`／`<custom-ident>`／`<url>`／`<image>`（或不可插值聯集分支）於 50% 處離散切換。
- **`Recascade` 動畫變數覆寫與 `var()` 傳播（`crates/style_resolver`、`crates/style`）**：
  - 擴充 `Recascade`（對標既有 `animated_font_size` 機制）帶入該幀插值後的自訂屬性覆寫表；對有活躍自訂屬性動畫的元素，重跑受 `var()` 影響的標準屬性（例如 `background: linear-gradient(var(--angle), ...)`、`font-size: var(--fs)`）與次級自訂屬性，並尊重作者 `!important` 優先序。
  - 若動畫中的自訂屬性為 `inherits: true`，同步以 `needs_cascade` 標記子孫重算；對沒有活躍自訂屬性動畫的元素維持零額外開銷。

### 測試

- **單元與整合測試**：
  - `crates/computed_style`：`StyleVariables` 雙軌與 `VariableValue::Typed` 結構等價、`ComputedStyle <= 176 B` 預算守門。
  - `crates/css`：全部 15 種語法元件與 `+`/`#`/`|`/`*` 解析與拒絕清單、`@property` 解析／序列化／無效規則忽略、計算無關驗證、`TypedCustomValue` 計算／序列化／插值。
  - `crates/dom_js` & `crates/dom_wasm`：`CSSPropertyRule`（`name`、`syntax`、`inherits`、`initialValue`）、`CSS.registerProperty()` 錯誤類型與重複註冊、`insertRule`/`deleteRule` 階層、`dom_wasm` WIT 零擴張驗證。
  - `crates/style_resolver` & `crates/style`：合併優先序（JS > `@layer` > 文件／Shadow DOM 後者勝）、`inherits: false`、單位循環偵測、MPC `registry_generation` 與 partial-hit 守衛、4 執行緒 `StylePool` 一致性、`@keyframes`／transition 與 `var()` 逐幀連動。
- **突變測試（`test.py mutate`）**：每個階段對核心解析、註冊表優先序、循環偵測、非繼承／MPC 守衛與動畫插值跑 mutation spec。
- **WPT**：本機全量跑 `css/css-properties-values-api/`（含 `animation/` 與 `crashtests/`）與既有 `css/css-variables/`、`css/css-transitions/`、`css/css-animations/`，納管穩定通過測試並收斂既有 `.ini`。
- **端對端情境與視覺驗證**：於 `resources/demo.html` 新增 `#at-property-demo`，於 `tests/scenarios/` 新增 `at-property` 情境（驗證漸層角度／顏色 `@property` transition、`inherits: false` 隔離與 `CSS.registerProperty()` 動態切換），檢查截圖確認視覺正確。

### 分階段

1. **第 1 階段 — `@property` 語法、`CSSPropertyRule`、`CSS.registerProperty()`、Syntax Grammar 與 `PropertyRegistry` 底座**
   - `computed_style`：雙軌 `StyleVariables`（`VariableValue::{Raw, Typed}`、`ComputedCustomValue`、`TypedCustomValue`、`RareNonInherited::non_inherited_variables`）。
   - `css`：`property_registry` 模組（syntax grammar parser、`PropertyRule`、`PropertyRegistration`、計算無關檢查、`PropertyRegistry`）、`CssRule::Property`、`RuleSet::properties()`、`rule_set_invalidation`。
   - `dom` / `dom_api` / `dom_js` / `dom_wasm`：`dom::RuleKind::Property`、`CSSPropertyRule`、`CSS.registerProperty()`（`DocumentData` `LocalExternal`）、`insertRule`/`deleteRule` 階層規則與 JS-only WIT 豁免。
   - 驗收：單元測試、突變測試，以及語法／CSSOM／註冊驗證 WPT 通過。
2. **第 2 階段 — 型別化 Cascade、非繼承／初始值、單位循環偵測、`getComputedStyle` 與 MPC／`StylePool` 整合**
   - `css`：15 種型別計算值求值與標準序列化、註冊表感知 `var()` 代換與 `revert`/`revert-layer`。
   - `style_resolver`：`cascade_as` 按需 `PropertyResolver`（單位循環偵測、非繼承寫入、`UnitFlags`）、MPC `property_registry_generation` 與 partial-hit 守衛。
   - `style`：`StyleEngine` 合併文件＋Shadow DOM `@property` 與 JS 註冊表、失效重算、`StylePool` `ParallelShared` 傳遞與 `explain()`。
   - `dom_api`：`getComputedStyle` 枚舉與解析（含非繼承、初始值與 `<color>` `currentcolor` 解析）。
   - 驗收：單元／整合測試、突變測試，以及靜態計算／繼承／循環／Shadow DOM WPT 通過。
3. **第 3 階段 — 自訂屬性動畫與 `var()` 連動、WPT 全量納管、`about:demo` 與文件定稿**
   - `animation`、`css::interpolate`、`style_resolver::animation_style`、`style`：`PropertyName::{Longhand, Custom}`、單值與 `+`/`#` 清單插值、`TransitionProperty` 支援、`KeyframeSource` 世代守衛、Web Animations 支援、`Recascade` 動畫變數覆寫與 `var()` 逐幀連動。
   - WPT `css/css-properties-values-api/` 全量收斂納管，更新 `resources/demo.html`、`tests/scenarios/`、`docs/`、crate README、`tests/wpt/README.md` 與 `rfcs/README.md`，定稿本 RFC 與 `progress.md`。

## 缺點

- **Cascade 複雜度提升**：引入按需 `PropertyResolver` 處理標準屬性與自訂屬性間的雙向依賴與單位循環；雖以 `registry.is_empty()` 保護既有頁面零開銷，維護 `cascade_as` 時須維持高優先級順序不變式。
- **自訂屬性動畫會觸發元素（及繼承子孫）重做 `var()` 代換**：若頁面在根節點上每幀動畫一個 `inherits: true` 的自訂屬性，每幀須重算受影響子孫（此為規範本質，與 Blink／Gecko 一致；對 `inherits: false` 則只限元素自身）。
- **不含 Typed OM**：WPT 中少數依賴 `attributeStyleMap`／`computedStyleMap` 的測試（如 `typedom.html`、`at-property-typedom.html`）仍待未來 Typed OM RFC 補齊。

## 理由和其他做法

- **選 1A 而非 1B／1C**：自訂屬性動畫是 `@property` 最核心的實務用途與一半以上的 WPT 覆蓋面，且與「雙表徵型別化值」設計緊密相連，一併落地避免資料結構返工；同時切開 Typed OM 與 `@container style()` 維持規模在可控的 M 等級。
- **選 2A 而非 2B**：維持 `ComputedStyle == 176 B`、O(1) 繼承 `Arc::clone` 與 MPC partial-hit 分離語意，並避免動畫每幀重複解析 CSS 字串。
- **選 3A 而非 3B**：`LocalExternal` 零新 GC 型別且 `Arc<PropertyRegistry>` 天然 `Send + Sync` 可直接進 `StylePool` 平行重算，不須觸發 GC 矩陣／fuzz 風險。
- **選 4A 而非 4B**：按需循環解析是唯一能同時滿足 `font-size: var(--registered)`、`--registered: 2em` 與全部單位循環 WPT 的正確演算法，並以空註冊表快路徑保住既有頁面零成本。
- **選 5A 而非 5B**：`PropertyName` 保持標準屬性零配置熱路徑，同時透過既有的 `Recascade` 機制完整打通 `background: linear-gradient(var(--angle), ...)` 等標準屬性逐幀動畫。

## 先例

- **Chromium / Blink**：
  - `PropertyRegistry`（`third_party/blink/renderer/core/css/property_registry.h`）以獨立 JS 註冊表與 `@property` 規則表合併（JS 優先，文件＋Shadow DOM 全域可見）。
  - `ComputedStyle` 分離 `StyleInheritedVariables` 與 `StyleNonInheritedVariables`，並同時保存 `CSSVariableData`（token）與計算後 `CSSValue`。
  - `StyleCascade` + `CascadeResolver` 按需解析自訂屬性並偵測與高優先級標準屬性間的單位循環。
  - `PropertyHandle` 統一標準與自訂屬性動畫，`CSSInterpolationTypesMap` 依註冊語法分派插值器，並於樣式套用階段讓 `var()` 讀取該幀動畫值。
  - **刻意不同處**：Blink 透過 `CSSValue` GC 物件與 Typed OM 共用表示；machopo 採純 safe Rust `Arc<TypedCustomValue>`（`Send + Sync`，零新 GC 物件）直接複用 `computed_style` 型別，並支援多核 `StylePool` 無鎖共用。
- **Gecko / Stylo**：於 `Stylist` 維護文件級 `CustomPropertiesRegistry`（`@property` + JS 註冊表），將繼承與非繼承自訂屬性分別置於 `InheritedCustomProperties`／`NonInheritedCustomProperties`，並以 `RegisteredProperty` 驅動插值。
- **WebKit**：`Document::customPropertyRegistry()` 合併 `@property` 與 `CSS.registerProperty`，在 `Style::Builder` 處理非繼承與計算值時間解析。

## 已決定的事項

- **2026-12-18（1A）**：涵蓋完整 CSS Properties and Values API Level 1 核心 **＋ 自訂屬性動畫**（`@property`、`CSS.registerProperty()`、`CSSPropertyRule`、15 種語法型別與 `+`/`#`/`|`/`*`、非繼承與初始值、單位循環偵測、`getComputedStyle()`，以及 Transition／`@keyframes`／Web Animations 插值與 `var()` 逐幀連動），不含 CSS Typed OM 與 `@container style()`；不延後動畫（1B），亦不把 Typed OM／`@container style()` 綁在同一份 RFC（1C），因動畫為實務主要場景且與雙表徵值設計高度耦合。
- **2026-12-18（2A）**：`ComputedStyle` 採雙軌儲存（`variables` 存未註冊＋`inherits: true`、`RareNonInherited::non_inherited_variables` 存 `inherits: false`，守住 `ComputedStyle <= 176 B`）＋雙表徵值（`VariableValue::{Raw, Typed}`，`TypedCustomValue` 同時存強型別 `ComputedCustomValue` 與快取標準序列化字串）；不採單表移除非繼承與純字串重 parse（2B），以維持 O(1) 繼承、MPC 語意與動畫免重 parse 效能。
- **2026-12-18（3A）**：JS `CSS.registerProperty()` 註冊表以 `LocalExternal<RefCell<Option<JsPropertyMap>>>` ＋ `registered_properties_version` 惰性掛載於 `dom::DocumentData`（零新增 `GcObject` 型別），由 `StyleEngine` 合併文件＋Shadow DOM 的活躍 `@property`（依 `CascadeLayerMap` 層序→表序→宣告序）並由 JS 註冊表覆寫成不可變 `Send + Sync` `Arc<PropertyRegistry>`；不新增 GC 物件保存整個註冊表（3B），避開 GC 矩陣成本並支援平行共享。
- **2026-12-18（4A）**：`registry.is_empty()` 維持零開銷既有 `cascade_as` 快路徑；有註冊屬性時導入按需 `PropertyResolver` 跨高優先級標準屬性（`font-size`/`FontDescription`/`line-height`/`color-scheme`）與自訂屬性做單位循環偵測、`UnitFlags` 記錄與 `currentcolor` 保留，並將 `property_registry_generation` 納入 `MatchedPropertiesCache::Environment`、由 `StylePool` `ParallelShared` 無鎖共享；不做固定順序無循環偵測版本（4B），因無法通過標準單位循環語意與 WPT。
- **2026-12-18（5A）**：於 `animation` 導入 `PropertyName::{Longhand, Custom}`（標準屬性零配置快路徑），於 `css::interpolate` 複用既有插值器並支援 `+`/`#` 清單插值，`KeyframeSource` 納入 `property_registry_generation`，並擴充 `Recascade` 覆寫本幀動畫自訂屬性以重跑相依標準屬性 `var()` 與繼承子孫；不採僅插值變數表而不重跑 `var()` 的殘缺方案（5B）。
- **2026-12-18（1-1A）**：`PropertyRegistration` 保留驗證通過的 specified/parsed 初始值（含宣告來源 `UrlContext`），對不含視口單位與 `light-dark()` 的靜態初始值於註冊時預先快取 `Option<Arc<TypedCustomValue>>`（元素取初始值 O(1) `Arc::clone`），若含視口單位（如 `10vmin`）或 `light-dark()` 則於計算時依當下視口／`color-scheme` 動態求值；不採固定視口單次求值（1-1B），以符合規範與視窗縮放 WPT。
- **2026-12-18（2-1A）**：將 `PropertyDeclaration::Custom` 擴充為 `Box<CustomDeclaration>`（內含 `name`、`value` 與 `url_context: Option<UrlContext>`），於 `CssPropertyValueSet::resolve_urls` 時僅對值內含 `url(` 或 `src(` 的自訂屬性寫入宣告來源 `UrlContext`；維持 `PropertyDeclaration` 單指標體積且一般變數零 clone 成本，並讓外部表、inline `style` 與 CSSOM `setProperty()` 的 `<url>`／`<image>` 皆依宣告當下 base URL 解析；不選在 cascade `Block` 加欄位的 2-1B。
- **2026-12-18（2-2A）**：`MatchedPropertiesCache::Environment` 納入 `property_registry_generation: u64` 並保留全頁 full hit；於 `CacheEntry::flags` 新增 `ENTRY_HAS_NON_INHERITED_CUSTOM` 旗標，僅對含 `inherits: false` 自訂屬性宣告或在非空註冊表下使用 `var()` 的快取條目停用 partial hit，未觸及變數的一般節點完整保留 partial hit；不選註冊表非空即全面停用 partial hit 的 2-2B。
- **2026-12-18（2-3A）**：`ComputedStyle` 不複製未覆寫的註冊初始值；於 `FrameLayout` 新增預設回傳 `None` 的 `property_registry(document)`，由 `style_resolver` 在 `getComputedStyle()` 枚舉與讀取時合併查詢 `PropertyRegistry`（靜態 O(1) 取快取、動態視口／`light-dark()` 即時求值，`<color>`／漸層內 `currentcolor` 依元素 `style.color` 解出）；不選在 cascade 結束時把全頁初始值寫進每個元素的 2-3B。
- **2026-12-19（3-1A）**：於 `css::interpolate::StyleGroupMask` 新增 `VARIABLES` 位元（O(1) 指標比對）；`transition::style_change` 帶入前後兩版 `PropertyRegistry` 以偵測 `@property` `initial-value` 變更觸發 transition，`transition-property: all` 涵蓋所有已註冊非 `*` 自訂屬性，且不可插值註冊型別（`<custom-ident>`、`<url>`、`<image>`、長度不合之 `+`/`#` 清單、不同聯集分支）於 `transition-behavior: allow-discrete` 下支援離散 50% transition；移除 `@property` 或未註冊自訂屬性則直接套新值不觸發 transition；不選不追蹤初始值變更與不支援 `allow-discrete` 的 3-1B。
- **2026-12-19（3-2A）**：`Recascade`／`Restyle` 以 `CascadePriority::ANIMATION` 注入本幀動畫自訂屬性覆寫表（低於作者 `!important`），讓元素自身標準屬性與其他自訂屬性（含未註冊與註冊）的 `var()` 皆讀到本幀插值；同一元素存在多個動畫且某 keyframe 區塊含 `var()` 時，先取樣獨立動畫自訂屬性再以該覆寫表重算相依 keyframe（最多 2 輪收斂，無 `var()` keyframe 零額外成本）；不選忽略跨動畫 keyframe `var()` 參照的 3-2B。
- **2026-12-19（3-3A）**：於 `tests/wpt/include.txt` 整目錄納管 `css/css-properties-values-api/`（含 `animation/` 與 `crashtests/`），僅對超出本 RFC 範圍之檔案／子測試建立最小 `.ini` 預期，並同步收斂 `css/css-variables/`、`css/css-animations/` 與 `css/css-pseudo/highlight-cascade/` 中本次新增通過的 `.ini`；不選僅逐檔列出全過檔案的 3-3B。

## 驗收與實作紀錄

完整分階段驗收項目、突變測試結果、WPT 覆蓋與 `about:demo` 情境檢視紀錄見 [`progress.md`](progress.md)；目前仍成立之範圍外限制（Typed OM、`composite: "add"`／`iterationComposite: "accumulate"`、實驗性 `mix()` 盒子尺寸 transform transition 與實驗性字型單位循環回退父度量）已記載於 `docs/limitations.md`。

## 之後的可能

- **Style Container Queries（`@container style(--foo: ...)`）**：直接消費本 RFC 建立的 `PropertyRegistry` 與 `TypedCustomValue`，在 `css::container` 與 `StyleEngine` 中比對型別化自訂屬性值。
- **CSS Typed OM（`CSSStyleValue`／`CSSUnitValue`／`computedStyleMap()`）**：將 `TypedCustomValue` 直接對映為 Typed OM 物件，解鎖 `typedom.html` 與 `at-property-typedom.html`。
- **自訂屬性 `var()` 細粒度相依追蹤**：若未來大型頁面在根節點高頻動畫 `inherits: true` 自訂屬性，可為子孫記錄實際引用該變數的集合，避免重算未引用該變數的後代。
