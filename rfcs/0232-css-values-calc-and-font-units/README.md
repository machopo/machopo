# RFC 0232：CSS Values 4 計算表達式樹與字型相對單位（混合長度／百分比數學函式、`ch`／`ex`／`cap`／`ic`／`lh` 及根變體）

- 開始日期：2026-12-18
- 狀態：🚧 已排程：2026-12-18
- 細節：無

## 摘要

本 RFC 補齊 machopo CSS Values and Units Level 4 的兩塊核心值系統基底（2026-12-18 確認採用 **`1A`、`2A`、`3A`、`4A`、`5A`**，分 3 個階段推進）：

1. **計算期表達式樹（`CalcExpression`）**：將 `computed_style::LengthPercentage` 由線性的 `(px, percent)` 擴充為保留既有無配置快路徑、並在需要時掛載 `Arc<CalcExpression>` 的結構（維持 `size_of::<LengthPercentage>() == 16` 與 `size_of::<ComputedStyle>() <= 176`，零膨脹、不改 `taffy` fork），讓混用長度與百分比的 `min()`、`max()`、`clamp()`、`round()`、`mod()`、`rem()`、`abs()`、`sign()`、`hypot()`（如 `width: min(100%, 600px)`、`padding: clamp(1rem, 4%, 2rem)`、`round(1em, 3%)`）與其 CSS 動畫插值全面可用。
2. **完整字型相對單位**：補齊 10 個 CSS Values 4 字型相對單位（`ex`、`cap`、`ch`、`ic`、`lh` 及其根元素變體 `rex`、`rcap`、`rch`、`ric`、`rlh`），以零額外依賴邊的 `css::FontMetricsProvider` 窄介面從 `text`/`layout::TextContext` 惰性讀取字型度量（複用既有 `skrifa` 與 `ResolvedFonts` 快取），同步打通高優先級 cascade 順序（`font-size` → `FontDescription` → `line-height` → `color-scheme`）、`MatchedPropertiesCache` 守衛、無鎖多核 `FlatTree` 並行、`@font-face` 載入失效、`<img sizes>`、`@media` 與 Canvas `letterSpacing`／`wordSpacing`。

全程維持純 safe Rust（零新增 `unsafe`）、零新增外部 crate、零新增跨行程 IPC 訊息、不動 `taffy` fork、不擴充 `dom_wasm` WIT，並與現正進行中的現代圖片格式與跨行程訊息工作保持高度正交。

## 動機

現況（2026-12-18，`main`）：

1. **混合長度與百分比的 CSS 數學函式全部無效**：
   - [crates/css/src/calc.rs](../../crates/css/src/calc.rs) 已有完整的 specified 表達式樹（`Node`）與全部 CSS Values 4 數學函式實作（`min`/`max`/`clamp`/`round`/`mod`/`rem`/`abs`/`sign`/`hypot` 等），且 [crates/layout/src/calc.rs](../../crates/layout/src/calc.rs) 的 `CalcValues` 也已透過 `taffy::CalcHandle` 與 `LayoutPartialTree::resolve_calc_value(handle, basis)` 接通任意基數求值。
   - 唯一的瓶頸在於 `computed_style::LengthPercentage`（[crates/computed_style/src/lib.rs](../../crates/computed_style/src/lib.rs)）只能表達線性的 `px + percent`（`PixelsAndPercent`），因此 `calc.rs` 的 `same_kind()` 直接拒絕 `Kind::LengthPercent` 及混用 `Length` 與 `Percent` 的函式引數——導致現代 RWD 最常見的 `width: min(100%, 600px)`、`max(20rem, 50%)`、`clamp(1rem, 4%, 2rem)`、`round(1em, 3%)` 全數宣告無效。
   - 這也卡住後續 CSS Container Queries（如 `width: min(100%, 50cqw)`、`clamp(1rem, 4%, 2cqi)`）與其他依賴表達式樹的 CSS Values 能力。
2. **欠缺 `ch`／`ex`／`cap`／`ic`／`lh` 及根變體字型相對單位**：
   - [crates/css/src/values.rs](../../crates/css/src/values.rs) 的 `LengthUnit` 目前僅有 `em`、`rem`、絕對單位與 viewport 單位。
   - [docs/limitations.md](../../docs/limitations.md) 多處記下此缺口：WPT 的 `css/css-text/` 超過一半測試使用 `width: 5ch`；`<img sizes>` 忽略含 `ch`/`ex` 的條件項目；Canvas 2D `letterSpacing`/`wordSpacing` 拒絕 `ex`/`ch`；實網排版的閱讀欄寬（`max-width: 65ch`）與行距節奏（`margin-block: 1lh`）全數無法生效；後續 `@container (min-width: 40ch)` 同樣依賴字型相對單位。
   - 底層其實已高度就緒：[crates/text/src/fonts.rs](../../crates/text/src/fonts.rs) 的 `ScaledMetrics` 已透過 `skrifa` 讀取 `x_height`、`cap_height`、`ascent`/`descent`/`leading`；[crates/layout/src/text.rs](../../crates/layout/src/text.rs) 的 `ResolvedFonts` 已依 `(FontDescription, doc_fonts_id, generation)` 快取首個可用字型度量；[crates/renderer/src/frame_view.rs](../../crates/renderer/src/frame_view.rs) 的 `ThreadShared` 同時擁有 `LocalToken` 與 `TextContext`，且已有單一 `@font-face` 失效入口 `invalidate_web_fonts()`。

### 目標

1. 升級 `computed_style::LengthPercentage` 支援計算期表達式樹 `Expr(Arc<CalcExpression>)`，同時守住 `size_of::<LengthPercentage>() == 16`、`size_of::<ComputedStyle>() <= 176` 與純線性值零配置快路徑。
2. 支援混用長度與百分比的 `min()`、`max()`、`clamp()`、`round()`、`mod()`、`rem()`、`abs()`、`sign()`、`hypot()` 及含 `%` 的乘除（如 `calc(10px * sign(50% - 100px))`），涵蓋解析、計算期常數／純長度折疊、CSS Values 4 計算值序列化、所有 layout／paint 消費者（含 `taffy` `CalcHandle`）與動畫插值。
3. 新增 10 個 CSS Values 4 字型相對單位（`ex`、`cap`、`ch`、`ic`、`lh`、`rex`、`rcap`、`rch`、`ric`、`rlh`），維持 `size_of::<LengthUnit>() == 1`、`Length == 16`、`Value <= 24`、`CssPropertyValueSet == 32`。
4. 打通 `css::FontMetricsProvider` 零新增依賴邊注入、高優先級 cascade 順序（`font-size` → `FontDescription` → `line-height` → `color-scheme`）、`MatchedPropertiesCache` full/partial hit 守衛、無鎖多核 `FlatTree` 並行、`@font-face` 與 root 字型／行高變更失效，並同步接通 `<img sizes>`、`@media` 與 Canvas `letterSpacing`／`wordSpacing`。
5. 納管並收斂 `css/css-values/` 與受 `ch` 解鎖之 `css/css-text/` WPT，補齊單元測試、整合測試、`about:demo` 區塊、情境測試與 mutation test。

### 不在範圍內

- **非長度屬性的元素延遲數學函式**（如 `z-index: sign(1em)`、`opacity: sign(1em)`、`rotate(calc(90deg * sign(1em)))`、`transition-duration: calc(1s * sign(1em))`）：牽涉將 `css::Value` 中所有 `f32`/`i32` 替換為延遲包裝型別，另案處理（見「待決定」第 1 題）。
- **Container Query 長度單位（`cqw`/`cqh`/`cqi`/`cqb`/`cqmin`/`cqmax`）與 `@container`**：留待後續 Container Queries RFC（本 RFC 先行鋪好 `CalcExpression`、`LengthUnit` 與 `ComputeContext` 底座）。
- **CSS Values 5 函式**：`calc-size()`、`attr()` 型別化、`sibling-index()`、`sibling-count()`、`progress()`、`random()`。
- **直書（`writing-mode`）下的垂直 `ch`/`ic` 度量**：目前 machopo 僅有 `horizontal-tb`，`'0'` 與 `'水'` 先讀取水平 advance，並預留日後接入垂直度量的介面位置。
- **`dom_wasm` WIT 擴張**與跨行程 IPC 訊息變更。

### 要解決的 `docs/limitations.md` 限制

- **「Style」**：
  - 支援的 property 條目：移除「長度沒有 `ex`、`ch`、`lh`、`cap`」，改記僅剩 container 單位（`cq*`）。
- **「Layout」**：
  - `calc()` 條目：移除「`min()`、`max()`、`clamp()` 和 `round()`、`mod()`、`abs()`、`hypot()` 這類函式裡同時有長度和百分比的無效」與已過時的「除以 0 的 `calc()` 無效」描述，改記任何實際剩餘的邊角。
  - 長度單位條目：移除「長度單位沒有 `ch`、`ex`（要字型的 metrics）：用它們的宣告整個無效（WPT 的 `css/css-text/` 有一大半用 `width: 5ch`）」。
- **「圖片」**：
  - `srcset`、`sizes` 和 `<picture>` 條目：移除「`sizes` 的長度沒有 `ex`、`ch`」。
- **「Bindings 和 DOM API」**：
  - `<canvas>` 條目：更新 `letterSpacing`／`wordSpacing` 支援 `ch`/`ex`/`cap`/`ic`/`lh` 等字型相對單位（仍記不收 viewport 單位若依設計如此）。

## 設計概要

**給網頁作者**：

- `width: min(100%, 600px)`、`padding: clamp(1rem, 4%, 2rem)`、`margin-left: max(20px, 10% - 1rem)`、`width: round(up, 50% + 10px, 16px)`、`transform: translateX(clamp(-100%, -20px, 0px))` 等所有混用長度與百分比的數學函式，在 layout、paint、漸層、圓角、`clip-path`、`background-position`、`transform` 與 CSS transitions/animations 上皆正常生效並照 CSS Values 4 序列化。
- `max-width: 65ch`、`height: 2ex`、`font-size: 1.5cap`、`width: 10ic`、`margin-block: 1lh`、`padding-block: 1.5rlh` 以及 `rch`/`rex`/`rcap`/`ric` 皆依據目標字型的真實 OpenType 度量（含 `@font-face` 與可變字型軸）計算；當 `@font-face` 載入完成或根元素字型／行高改變時，使用這些單位的元素自動重算更新。
- `@media (min-width: 60ch)`、`<img sizes="(min-width: 40ch) 30ch, 100vw">` 與 Canvas 2D `ctx.letterSpacing = "0.5ch"` 皆可正確解析與求值。

**給後續維護者**：

- `computed_style::LengthPercentage` 保持 16 bytes 與零配置的 `Px`／`Percent`／線性 `Calc` 快路；唯有無法折疊為線性組合的混合數學函式才配置 `Arc<CalcExpression>`，由 `layout/src/calc.rs` 的 `CalcValues` 直接接進 `taffy::CalcHandle`。
- `css` 透過窄 trait `FontMetricsProvider` 取得字型度量，維持 `css`／`style_resolver`／`style` 對 `text` 零依賴邊；無字型相對單位的元素在 cascade、MPC 與 `FlatTree` 並行重算上零額外開銷。

## 詳細設計

以下為已確認之設計架構（決定 `1A`、`2A`、`3A`、`4A`、`5A` 詳見「已決定的事項」）。

### 1. 計算期表達式樹 `CalcExpression`（[crates/computed_style/src/lib.rs](../../crates/computed_style/src/lib.rs)、[crates/css/src/calc.rs](../../crates/css/src/calc.rs)、[crates/layout/src/calc.rs](../../crates/layout/src/calc.rs)）

#### 1.1 `computed_style::LengthPercentage` 與 `CalcExpression`（決定 `2A`）

- 在 `crates/computed_style` 新增 `CalcExpression`（比照 [crates/computed_style/src/color_space.rs](../../crates/computed_style/src/color_space.rs) 的 `RelativeChannelExpr` 風格，100% 純 safe Rust）：
  - `CalcExpression` 結構含 `{ root: CalcExprNode, non_negative: bool }`（實作 `Debug, Clone, PartialEq, Eq, Hash`：`LengthPercentage::Expr` 的 `PartialEq` 先做 `Arc::ptr_eq` 短路再做樹結構比較，浮點欄位採 `f32::to_bits()` 確保相同 `NaN`／`-0.0` 在 `StyleDifference` 與去重表中行為完全確定）。
  - `CalcExprNode` 涵蓋計算期仍含百分比基數的所有節點：
    - `PixelsAndPercent { px: f32, percent: f32 }`（或分開的 `Px(f32)`、`Percent(f32)` 與線性組合葉節點）
    - `Number(f32)`（供 `sign()` 等無因次中間值與乘除使用）
    - `Sum(Box<[CalcExprNode]>)`
    - `Scale(f32, Box<CalcExprNode>)`
    - `Multiply(Box<[CalcExprNode]>)`、`Divide(Box<[CalcExprNode; 2]>)`（供 `calc(10px * sign(50% - 100px))` 等百分比影響係數的表達式使用）
    - `Min(Box<[CalcExprNode]>)`、`Max(Box<[CalcExprNode]>)`、`Clamp(Box<[CalcExprNode; 3]>)`
    - `Round(CalcRounding, Box<[CalcExprNode; 2]>)`、`Mod(Box<[CalcExprNode; 2]>)`、`Rem(Box<[CalcExprNode; 2]>)`
    - `Abs(Box<CalcExprNode>)`、`Sign(Box<CalcExprNode>)`、`Hypot(Box<[CalcExprNode]>)`
    - 完整納入含 `%` 相依引數的 `Atan2` 與三角／指數輔助節點（`Sin`、`Cos`、`Tan`、`Asin`、`Acos`、`Atan`、`Pow`、`Sqrt`、`Log`、`Exp`，直接複用 `crates/css/src/calc.rs` 既有純數學運算，涵蓋 `calc(10px * cos(atan2(50%, 100px)))` 等合法組合）。
  - `LengthPercentage` 變體：
    ```rust
    #[derive(Debug, Clone, PartialEq)]
    pub enum LengthPercentage {
        Px(f32),
        Percent(f32),
        Calc { px: f32, percent: f32, non_negative: bool },
        Expr(Arc<CalcExpression>),
    }
    ```
    - 編譯期斷言鎖定 `size_of::<LengthPercentage>() == 16`、`size_of::<ComputedStyle>() <= 176`。
    - `LengthPercentage::resolve(&self, basis: f32) -> f32`、`px(&self) -> Option<f32>`、`has_percent(&self) -> bool` 改為借用 `&self`，零 clone；`Expr` 於 `resolve` 走 `CalcExpression::evaluate(basis)`（內部以 `f64` 算三角／取模／舍入，套用 `nan_min`/`nan_max` 與 `non_negative` clamp 後再經過 `clamp_css_length`）。
    - 內含 `LengthPercentage` 的 17 個子型別（`LengthPercentageOrAuto`、`Size`、`MaxSize`、`FlexBasis`、`TrackBreadth`、`TrackSize`、`Translate`、`TransformOrigin`、`ShapeRadius`、`VerticalAlign`、`TextDecorationThickness`、`AppliedTextDecoration`、`GradientKind`、`RadialSize`、`PositionComponent`、`Position2D`、`BackgroundSize`、`CornerRadius`、`BorderImageWidth`）移除 `Copy` 保留 `Clone`；所有頂層 `ComputedStyle` 群組原本即為 `!Copy`＋`Arc`，不受影響。

#### 1.2 `crates/css/src/calc.rs` 解析、計算期化簡與序列化

- 放開 `same_kind()` 允許 `Length`、`Percent`、`LengthPercent` 在 `min()`、`max()`、`clamp()`、`round()`、`mod()`、`rem()`、`abs()`、`sign()`、`hypot()`、`atan2()` 中混用，回傳結果 `Kind`（含百分比則為 `Kind::LengthPercent`，`sign()`／`atan2()` 仍維持 `Kind::Number`／`Kind::Angle` 但標記 `has_percent` 讓含其乘除的 `<length-percentage>` 保留為表達式）。
- 計算期 lowering（`Calc::compute_length_percentage(&self, cx: &ComputeContext) -> computed_style::LengthPercentage`）：
  - 先對每個子樹解析元素單位（`em`/`rem`/`ch`/`ex`/`cap`/`ic`/`lh`/`vw` 等）：凡不含 `%` 的子樹在計算期即求值為單一 `px` 或 `number` 常數。
  - 若整棵結果可化簡為純 `px`、純 `%` 或線性 `px + percent`，直接產出零配置的 `Px`／`Percent`／`Calc`（守住既有效能與既有序列化完全不變）。
  - 否則產出化簡後的 `LengthPercentage::Expr(Arc<CalcExpression>)`。
- 計算值序列化（[crates/css/src/computed.rs](../../crates/css/src/computed.rs)）：
  - `Px`／`Percent`／線性 `Calc` 維持原樣。
  - `Expr(expr)` 依 CSS Values 4 § 10.9 序列化（頂層為 `min()`/`max()`/`clamp()`/`round()`/`mod()`/`rem()`/`abs()`/`hypot()` 直接輸出函式本身，頂層為和／積／商則包在 `calc(...)` 內；非有限值輸出 `infinity * 1px`／`NaN * 1px`）。

#### 1.3 `crates/css/src/interpolate.rs` 動畫插值（決定 `5A`）

- `animate_length_percentage(a, b, progress, zero_is_length)`：
  - 兩端皆非 `Expr` 時走既有零配置線性快路。
  - 任一端為 `Expr` 時：
    - `progress == 0.0` 直接回 `a.clone()`、`progress == 1.0` 直接回 `b.clone()`（依 `zero_is_length` 規則對齊既有邊界）；
    - 其餘建構並化簡 `Add([Scale(1 - progress, a), Scale(progress, b)])`；
  - `100% - lp`（`clip-path` 等）與 `non_negative()`／`clamp()` 同步處理 `LengthPercentage::Expr`（保留結構並設 `non_negative: true`）。

#### 1.4 `crates/layout/src/calc.rs` 與消費端整合

- `CalcValues` 將單一表項改為：
  ```rust
  enum CalcEntry {
      Linear { px: f32, percent: f32, non_negative: bool },
      Expr(Arc<computed_style::CalcExpression>),
  }
  ```
  - 線性條目維持原 `(px.to_bits(), percent.to_bits(), non_negative)` 去重索引；`Expr` 條目依結構 `Hash`/`Eq`（以 `f32::to_bits()` 雜湊）去重，讓兩個獨立 cascade 產出同值表達式的節點共享同一 `taffy::CalcHandle`，`resolve(handle, basis)` 直接呼叫 `expr.evaluate(basis)`。
  - **零改動 `taffy` fork**。
- 檢查 `crates/layout`（含 `replaced.rs`、`table.rs`、`inline/`、`sticky.rs`、`svg.rs`、`geometry.rs`）與 `crates/paint`（`background.rs`、漸層、圓角、clip-path）所有 `LengthPercentage` 呼叫點，確保改走借用 `&LengthPercentage` 且 `has_percent()` 對 `Expr` 回傳 `true`。

---

### 2. 字型度量提供與 10 個字型相對單位

#### 2.1 `crates/text/src/fonts.rs` 度量擴充

- `ScaledMetrics` 新增兩個 `Option<f32>` 欄位（皆隨 `FontContext::metrics` 與 `layout::text::ResolvedFonts` 自動快取）：
  - `zero_advance: Option<f32>`：於 `selected_font_metrics()` 與 `scaled_metrics()` 透過 `skrifa` `face.charmap().map('0')` 與 `face.glyph_metrics(size, &location).advance_width(gid)` 讀取 U+0030 `'0'` 水平 advance（若無該字形則為 `None`）。
  - `ideograph_advance: Option<f32>`：同法讀取 U+6C34 `'水'` 水平 advance（若無該字形則為 `None`）。
- 對應 CSS Values 4 § 6.1.1 規範 fallback（由 `FontRelativeMetrics` 統一換算）：
  - `ex`：`x_height`（若 `None` 或 `<= 0.0` 則 `0.5 * font_size`）；
  - `cap`：`cap_height`（若 `None` 或 `<= 0.0` 則 `ascent`，若無可用字型則 `1.0 * font_size`——並依 Chrome 實測核對無 `OS/2` `sCapHeight` 時的精確退路）；
  - `ch`：`zero_advance`（若 `None` 則 `0.5 * font_size`）；
  - `ic`：`ideograph_advance`（若 `None` 則 `1.0 * font_size`）；
  - `lh`：若元素 `line-height` 為 `Px(px)` 直接取 `px`、為 `Number(n)` 取 `LineHeight::number_px(n, font_size)`、為 `Normal` 則取字型 `ascent + descent + leading`（與 [crates/layout/src/text.rs](../../crates/layout/src/text.rs) `normal_line_height` 對齊；無可用字型時回退 `font_size`）。

#### 2.2 `crates/css` 的 `LengthUnit` 與 `FontMetricsProvider`（決定 `3A`）

- `LengthUnit` 新增 10 個變體（總數 36 個，守住 `size_of::<LengthUnit>() == 1`、`Length == 16`、`LengthPercentage == 16`、`Value <= 24`）：
  - 元素相對：`Ex`、`Cap`、`Ch`、`Ic`、`Lh`
  - 根元素相對：`Rex`、`Rcap`、`Rch`、`Ric`、`Rlh`
- 在 `crates/css/src/values.rs` 定義窄 trait（零新增 crate 依賴邊）：
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq)]
  pub struct FontRelativeMetrics {
      pub x_height: f32,
      pub cap_height: f32,
      pub zero_advance: f32,
      pub ideograph_advance: f32,
      pub normal_line_height: f32,
  }

  pub trait FontMetricsProvider {
      fn font_metrics(&self, font: &computed_style::FontDescription) -> FontRelativeMetrics;
  }
  ```
  - 另提供純 `Copy` 結構 `RootFontMetrics { font_size: f32, ex: f32, cap: f32, ch: f32, ic: f32, lh: f32 }` 供 `rem`/`rex`/`rcap`/`rch`/`ric`/`rlh` 直接 O(1) 讀取（不需在每個元素重查字型）。
  - `ComputeContext` 持有：
    - `root_font: RootFontMetrics`（取代原本單一 `root_font_size: f32`）；
    - `font_metrics: Option<&'a dyn FontMetricsProvider>`（供元素自身或 `font-size` 的 parent 字型按需查詢，附單次快取槽避免同元素多次解析同一字型重複進 trait 呼叫）；
    - `font_for_metrics: Option<&'a computed_style::FontDescription>`（於 `font-size` 階段為 `parent.font`，之後為本元素 `style.font`）；
    - `line_height_for_lh: computed_style::LineHeight`（於 `font-size`／`line-height` 階段為 `parent.line_height`，Pass 2 為本元素 `style.line_height`）；
    - 依賴追蹤旗標 `Cell<bool>`：`font_metric_used`（記錄 `ex`/`cap`/`ch`/`ic` 或 `normal` 下的 `lh`）、`lh_used`（記錄 `lh`）、`root_font_metric_used`（記錄 `rex`/`rcap`/`rch`/`ric`/`rlh`）。
- **其他非元素呼叫點**：
  - `@media` 與 `<img sizes>`（[crates/css/src/media.rs](../../crates/css/src/media.rs)、`parse_length_px`）：依 CSS Values 4／Media Queries 4 使用初始字型（`ComputedStyle::initial().font`，16px）的字型度量（`MediaEnvironment` 可選攜帶初始字型度量或由 `StyleEngine` 傳入，未提供時走規範預設值）。
  - Canvas 2D `letterSpacing`／`wordSpacing`（[crates/css/src/canvas.rs](../../crates/css/src/canvas.rs)）：依 HTML Canvas 2D 規範，放開解析 `ex`/`cap`/`ch`/`ic`/`lh` 與 `r*`（仍拒絕 viewport 單位，對齊現有測試與 Chrome），並由 canvas context 在求值時提供目前 canvas 字型的度量（無字型時走規範 fallback）。

#### 2.3 高優先級 Cascade、MPC、平行 Style 與失效（決定 `4A`）

- **`CssPropertyValueSet` 預計算旗標**（[crates/css/src/property_set.rs](../../crates/css/src/property_set.rs)）：
  - `flags` 仍維持 `CssPropertyValueSet == 32 B`（擴至 `u32` 或善用現有 4 個空 bit；`u32` 在 24 B `Vec` 後完全位於既有 8 B padding 內，0 byte 增加），新增：
    - `FLAG_FONT_METRIC_PROP`（normal／important）：`font-family`、`font-weight`、`font-style`、`font-stretch`、`font-variation-settings`、`font-feature-settings`、`font-optical-sizing`；
    - `FLAG_LINE_HEIGHT`（normal／important）：`line-height`；
    - `FLAG_USES_LOCAL_FONT_METRIC`：block 內任何宣告（含 `var()` 未定時保守標記或於展開後偵測）使用了 `ex`/`cap`/`ch`/`ic`/`lh`。
- **高優先級 Cascade 順序**（[crates/style_resolver/src/cascade.rs](../../crates/style_resolver/src/cascade.rs)）：
  - 快速檢查所有 matched blocks 是否有 `FLAG_USES_LOCAL_FONT_METRIC`（或含 `var()` 可能展開出字型單位）：
    - 若無：完全走既有快路徑（只先做 `font-size` 與 `color-scheme`），**零開銷**。
    - 若有：依序完成（1）`font-size`（以 `parent.font`、`parent.line_height` 求值）→（2）其餘 `FontDescription` 屬性 →（3）`line-height`（以本元素 `style.font`、`parent.line_height` 求值）→（4）`color-scheme` →（5）Pass 2 其餘所有屬性（以本元素最終 `style.font` 與 `style.line_height` 求值）。
  - `cascade_inherited_only`（partial hit）同步遵守高優先級順序。
- **`ComputedStyle` 單位旗標**（[crates/computed_style/src/lib.rs](../../crates/computed_style/src/lib.rs)）：
  - 將既有 `has_viewport_units: bool` 替換或並列為緊湊 `u8` 位元組（守住 `ComputedStyle <= 176 B`），記錄：
    - `HAS_VIEWPORT_UNITS`
    - `HAS_FONT_METRIC_UNITS`（元素使用了 `ex`/`cap`/`ch`/`ic` 或 `line-height: normal` 下的 `lh`）
    - `HAS_ROOT_FONT_METRIC_UNITS`（元素使用了 `rex`/`rcap`/`rch`/`ric`/`rlh`）
- **`MatchedPropertiesCache` 守衛**（[crates/style_resolver/src/cascade.rs](../../crates/style_resolver/src/cascade.rs)）：
  - `Environment` 新增 `font_generation: (u64, u64)`（對應 `FontContext::generation` 與 `doc_fonts_id`）及 `root_font: RootFontMetrics`（決定 `2-1A`，零膨脹 `CacheEntry`，字型集、`@font-face` 或 root 字型／行高變動時 `sync_environment` 自動清表；根元素本身跳過 MPC，進入後代前以根元素最終 `RootFontMetrics` 同步環境）。
  - `CacheEntry::flags`（擴為 `u16`，仍落在 padding 內不膨脹）新增 `ENTRY_HAS_NON_INHERITED_FONT_METRIC` 與 `ENTRY_HAS_NON_INHERITED_LH`：`try_partial_hit` 驗證 `style.font == entry.style.font`（`Arc::ptr_eq` 先短路）與 `style.line_height == entry.style.line_height`（以及 `same_partial_slot` 同步比對），並由既有 debug build 全量重算比對守衛。
- **多核 `FlatTree` 並行**（[crates/style/src/parallel.rs](../../crates/style/src/parallel.rs)）：
  - `ParallelShared` 攜帶 `Copy` 的 `RootFontMetrics`，因此 `rem`/`rex`/`rcap`/`rch`/`ric`/`rlh` 在 worker 執行緒 **100% 無鎖並行**。
  - 若 worker 在某節點遇到 `FLAG_USES_LOCAL_FONT_METRIC`（或 `var()` 展開後觸發需要本元素字型度量），將該節點標記為委派回主執行緒（沿用既有 `DelegateSubtree`／主執行緒補跑機制），免除 `FontContext` 跨執行緒鎖與同步 IPC 爭用，維持 debug `verify_parallel_styled` 100% 一致。
- **失效路徑**（[crates/style/src/lib.rs](../../crates/style/src/lib.rs)、[crates/renderer/src/frame_view.rs](../../crates/renderer/src/frame_view.rs)）：
  - `FrameView::update_style` 改用 `ThreadShared::with_token_and_text` 與 `text.with_document_fonts(snapshot, ...)` 將 `&mut TextContext`（透過 `&dyn FontMetricsProvider`）傳入 `StyleEngine::recalc_style`（在 `web_fonts.sync_rules` 之後若規則改變且曾用字型度量，再觸發更新）。
  - `FrameView::invalidate_web_fonts()` 呼叫 `self.style.invalidate_font_metrics()`：`StyleEngine` 僅在 `self.font_metrics_used` 為真時，於下次 `recalc_style` 重算帶 `HAS_FONT_METRIC_UNITS`／`HAS_ROOT_FONT_METRIC_UNITS` 的元素（未用字型度量單位的頁面完全零重算）。
  - 根元素樣式變更時：除既有 `old.font.size != style.font.size` 外，當 `self.root_font_metrics_used` 為真且 root 的 `RootFontMetrics` 改變（`font` 或 `line_height` 變動），設定 `subtree = true` 重算後代。

### 測試

- **單元與整合測試**：
  - `crates/computed_style`：`CalcExpression` 求值（`min`/`max`/`clamp`/`round`/`mod`/`rem`/`abs`/`sign`/`hypot`、`NaN`/`±infinity`/`-0`、`non_negative`、`clamp_css_length`）、結構大小斷言（`LengthPercentage == 16`、`ComputedStyle <= 176`）。
  - `crates/css`：混合長度／百分比解析、計算期純長度折疊、CSS Values 4 序列化、動畫插值（`Expr` ↔ `Px`/`Percent`/`Expr`、`clip-path` `100% - lp`）、10 個字型相對單位解析／大小斷言（`LengthUnit == 1`、`Value <= 24`）、`@media`／`sizes`／Canvas `letterSpacing` 測試。
  - `crates/text`：`zero_advance`（`'0'`）與 `ideograph_advance`（`'水'`）讀取（含 `LATO`、`AHEM`、可變字型軸與缺字形合成測試字型 fallback）。
  - `crates/style_resolver` 與 `crates/style`：高優先級 cascade 順序（同規則內 `width: 10ch; font-family: ...; line-height: ...`、`font-size: 2lh`、`line-height: 2lh`、`line-height: 2ch`）、MPC full/partial hit（debug 交叉核對）、`StylePool` 多核並行委派與 `verify_parallel_styled`、root 字型／行高變更重算、`@font-face` 載入後失效重算。
  - `crates/layout` 與 `crates/renderer`：`CalcValues` 透過 `taffy::CalcHandle` 在 block／flex／grid／table／replaced 下的混合 `min`/`max`/`clamp`/`round` 排版；`FrameView` 下 `@font-face` 載入前後 `getComputedStyle().width` 隨 `ch`/`ex`/`cap`/`ic`/`lh` 更新。
- **WPT 與情境測試**：
  - 在本機執行並擴充 [tests/wpt/include.txt](../../tests/wpt/include.txt) 收斂 `css/css-values/`（`minmax-length-percent-*`、`clamp-*`、`round-*`、`ch-unit-*`、`ex-unit-*`、`cap-unit-*`、`ic-unit-*`、`lh-unit-*`、`rlh-unit-*`、`r*-unit-*`、`calc-*`）與因 `ch` 解鎖的 `css/css-text/` 測試。
  - 更新 [resources/demo.html](../../resources/demo.html) 加入 `min()`/`clamp()` 混合排版與 `ch`/`lh` 字型單位示範區塊，新增對應 `tests/scenarios/` 情境測試。
- **Mutation test 與靜態檢查**：
  - 每階段皆跑 `scripts/test.py mutate`、改動 crate 測試與 `scripts/sanity.py`（`unsafe`/`deps`/`spans`/`boundary`/`tests`/`numerics`/`docs`）；全案完成跑 `cargo test --workspace`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`。

### 分階段

1. **第 1 階段：`CalcExpression` 計算表達式樹（混合長度／百分比數學函式、`layout`/`paint` 整合與動畫插值）**
   - `computed_style::CalcExpression` 與 `LengthPercentage::Expr(Arc<CalcExpression>)`、全 workspace `&LengthPercentage` 借用遷移、`css::calc` 放開混合長度／百分比與序列化、`css::interpolate` 表達式插值、`layout::calc::CalcValues` 接入 `taffy::CalcHandle`，含單元／layout 測試、相關 WPT 與 mutation test。
2. **第 2 階段：`FontMetricsProvider` 與 10 個 CSS Values 4 字型相對單位（`ex`/`cap`/`ch`/`ic`/`lh` ＋ `rex`/`rcap`/`rch`/`ric`/`rlh`）**
   - `text::ScaledMetrics` 擴充、`css::LengthUnit` 與 `FontMetricsProvider`、`media`/`sizes`/`canvas` 接入、`style_resolver` 高優先級 cascade 與 MPC 守衛、`style` 根度量／無鎖平行委派／字型失效、`layout::TextContext` 與 `renderer::FrameView` 接線，含單元／整合／`@font-face` 失效測試與 mutation test。
3. **第 3 階段：WPT 納管收斂、`about:demo`／情境測試與文件收尾**
   - 收斂 `css/css-values/` 與 `css/css-text/` WPT、補示範頁與情境測試、更新 `docs/limitations.md` 與 `docs/architecture.md`、全工作區驗證與整理。

## 缺點

- **`LengthPercentage` 由 `Copy` 改為 `Clone`**：牽動約 17 個含 `LengthPercentage` 的 `computed_style` 輕量型別與 `layout`/`paint`/`css` 多處呼叫改以借用 `&LengthPercentage` 傳遞（一次性機械修改，但不影響執行期效能，因為 `Px`/`Percent`/線性 `Calc` clone 仍是純值複製）。
- **`FrameView::update_style` 需借用 `TextContext`**：`update_style` 呼叫端由 `with_token` 改為 `with_token_and_text`，並需在 style 前確保 `web_fonts` snapshot 已綁定（與 `update_style_and_layout_only` 走同一套 `with_document_fonts`）。
- **多核並行 style 遇本地字型單位委派回主執行緒**：若頁面上極大量元素同時使用非根字型度量單位（如數千個節點各自有 `ch`），該批節點改在主執行緒以 `ResolvedFonts` 快取計算；但一般網頁與使用 `rch`/`rlh` 的元素不受影響，且避免了 `FontContext` 鎖競爭與跨執行緒 IPC。

## 理由和其他做法

- **為什麼選 `Arc<CalcExpression>`（`2A`）而不選全域 intern table（`2B`）**：`2B` 為了保住 `Copy` 必須引入全域／thread-local 表，違反專案反全域狀態原則、造成記憶體不易回收且在多核 `StyleWorker` 上形成鎖競爭；`2A` 維持 `LengthPercentage == 16 B` 與線性值零配置，與 Blink `Length` 設計一致。
- **為什麼選 `FontMetricsProvider` 窄 trait（`3A`）而不讓 `css`/`style` 直接依賴 `text`（`3B`）**：守住 `css`/`style_resolver`/`style` 不拉入 `fontique`/`skrifa`/`harfrust` 的乾淨分層與快速編譯，同時在 `renderer` 層零開銷複用 `TextContext::ResolvedFonts`。
- **為什麼高優先級 cascade 與無鎖委派（`4A`）不可省**：不先解 `FontDescription` 與 `line-height` 違反 CSS Values 4 § 6.1.1；對 `FontContext` 加 `Mutex` 讓 worker 跑同步系統字型 IPC 風險高且違反無鎖原則。
- **為什麼把非長度延遲數學函式排除在本 RFC 之外（`1A` vs `1C`）**：`Value` 型別目前嚴格鎖在 `<= 24 B`，把所有 `f32`/`i32` 屬性改造成延遲表達式會讓本 RFC 膨脹一倍，拆開推進更易審核與驗證。

## 先例

- **Chrome / Blink**：
  - `Length` 以內嵌數值或 `scoped_refptr<const CalculationValue>`（內含 `CalculationExpressionNode` 樹）表示混合長度／百分比數學函式，`InterpolableLength` 以 `CalculationExpressionOperationNode::CreateSimplified` 做表達式插值，`CSSMathExpressionNode::Create` 負責 CSS Values 4 計算值序列化。
  - `CSSToLengthConversionData::FontSizes` 惰性查詢 `SimpleFontData::GetFontMetrics()` 的 `XHeight()`、`CapHeight()`、`ZeroWidth()`、`IdeographicFullWidth()` 與 `LineSpacing()`；`StyleCascade::ApplyHighPriority` 先解字型相關屬性與 `line-height`；`StyleEngine::FontsNeedUpdate` 僅重算帶 `HasGlyphRelativeUnits` 的元素。
- **Firefox / Stylo**：
  - `GenericCalcNode` 搭配 `LengthPercentage` 緊湊 8–16 byte 標籤聯合體；字型相對單位同樣於高優先級屬性之後、依字型度量惰性求值，並在 web font 載入後失效受影響樣式。
- **Safari / WebKit**：
  - `Length` 持有 `CalculationValue` 樹並採同套高優先級 font / line-height 求值與字型載入失效模型。

## 已決定的事項

2026-12-18 確認採用 `1A`、`2A`、`3A`、`4A`、`5A`：

1. **範圍劃分（`1A`）**：完整納入 10 個 CSS Values 4 字型相對單位（`ex`/`cap`/`ch`/`ic`/`lh` 與根元素變體 `rex`/`rcap`/`rch`/`ric`/`rlh`，同步接通 `@media`、`<img sizes>` 與 Canvas `letterSpacing`/`wordSpacing`）及完整的 `<length-percentage>` 計算表達式樹（含 `min`/`max`/`clamp`/`round`/`mod`/`rem`/`abs`/`sign`/`hypot` 及含 `%` 乘除）。不選縮小範圍的 `1B`（`skrifa` 已提供 `cap_height` 與字形 advance，`LengthUnit` 仍有充足 1-byte tag，少做只會留下 WPT 缺口），亦不選一併改造所有非長度 `<number>`/`<integer>`/`<angle>`/`<time>` 元素延遲求值的 `1C`（避免拉大 `css::Value` 與全屬性解析改動幅度，留待獨立後續）。
2. **`LengthPercentage` 表示與 `Copy` 取捨（`2A`）**：保留既有無配置快路徑（`Px`、`Percent`、線性 `Calc`），新增 `LengthPercentage::Expr(Arc<CalcExpression>)` 維持 `size_of::<LengthPercentage>() == 16` 與 `size_of::<ComputedStyle>() <= 176`（零膨脹、不動 `taffy` fork），將 `LengthPercentage` 與內含它的 17 個輕量型別由 `Copy` 改為 `Clone` 並以 `&self` 借用查詢。不選以全域／thread-local intern table 換取 `Copy` 的 `2B`（違反專案反全域狀態原則、易洩漏且在多核 `StyleWorker` 形成鎖爭用）。
3. **字型度量注入邊界（`3A`）**：於 `crates/css` 定義窄 trait `FontMetricsProvider` 在 `ComputeContext` 惰性呼叫（未用字型相對單位的元素零呼叫），`crates/text` 於 `ScaledMetrics` 補齊 `zero_advance`（`'0'`）與 `ideograph_advance`（`'水'`），`layout::TextContext` 複用既有 `ResolvedFonts` 實作該 trait 並由 `FrameView::update_style` 經 `with_token_and_text`＋`with_document_fonts` 傳入。不選讓 `css`/`style` 直接依賴 `text` 的 `3B`（守住單向分層與編譯隔離）。
4. **高優先級 Cascade、多核並行與快取／Web Font 失效（`4A`）**：無字型單位走既有零成本快路；有字型單位時依 CSS Values 4 § 6.1.1 順序跑 `font-size` → `FontDescription` → `line-height` → `color-scheme` → Pass 2（`CssPropertyValueSet` 維持 32 B）；根元素的 `RootFontMetrics` 以純 `Copy` 傳入 `ParallelShared` 讓 `rem`/`r*` 100% 無鎖並行，元素本地字型度量單位在 worker 委派回主執行緒以 `&mut TextContext` 算；`MatchedPropertiesCache` 納入 `font_generation`、root 度量與 `font`/`line_height` partial-hit 守衛；`FrameView::invalidate_web_fonts()` 在文件曾用字型度量單位時精準失效並重算。不選對 `FontContext` 加 `Mutex` 或省略部分高優先級順序的 `4B`（避免同規則順序算錯與 worker 內鎖住同步 IPC）。
5. **表達式動畫插值策略（`5A`）**：純線性兩端維持既有零配置快路；任一端為 `Expr` 時產出化簡後的 `Add([Scale(1-p, a), Scale(p, b)])` 並套用 CSS Values 4 序列化與 `non_negative` 夾限（同步支援 `clip-path` 的 `100% - lp`）。不選遇 `Expr` 退化為離散插值的 `5B`（避免 `width: min(100%, 400px)` 等動畫跳變與 WPT 失敗）。
6. **第 1 階段細部決定（`1-1A`、`1-2A`，2026-12-18）**：
   - **`CalcExpression` 相等比較與 `CalcValues` 去重鍵（`1-1A`）**：`LengthPercentage::Expr` 的 `PartialEq` 先做 `Arc::ptr_eq` 短路再比對結構（浮點採 `f32::to_bits()` 確保 `NaN`/`-0.0` 在 `StyleDifference` 穩定），`layout::calc::CalcValues` 的 `Expr` 條目同樣以結構 `Hash`/`Eq` 去重（同值不同 `Arc` 共用同一 `taffy::CalcHandle`）。不選只靠 `Arc::as_ptr` 去重的 `1-1B`。
   - **含 `%` 的 `atan2()` 與三角／指數節點（`1-2A`）**：一併在 `CalcExprNode` 納入 `Atan2` 與三角／指數輔助節點，直接複用既有純數學實作，完整涵蓋 CSS Values 4 複合數學表達式。不選拒絕含 `%` 三角／指數組合的 `1-2B`。
7. **第 2 階段細部決定（`2-1A`、`2-2A`、`2-3A`，2026-12-18）**：
   - **`RootFontMetrics` 置於 MPC 的 `Environment`（`2-1A`）**：`RootFontMetrics` 納入 `Environment`（移除 `CacheKey`/`CacheEntry` 的 `root_font_size` 欄位），`<html>` 根元素本身跳過 MPC 並於進入後代前以根元素最終 `RootFontMetrics` 同步環境；零 `CacheEntry` 膨脹並與 Blink `UpdateRemUnits`／`FontsNeedUpdate` 清表設計一致。不選放進每個 `CacheEntry` 增加約 20 B/槽的 `2-1B`。
   - **無 `OS/2` `sCapHeight` 時的 `cap` fallback（`2-2A`）**：依 CSS Values 4 § 6.1.1 與 Blink `SimpleFontData::CapHeight()` 退回字型 `ascent`，若無有效 `ascent` 或無可用字型再退回 `1.0 * font_size`。不選解析 `'H'` 字形外框的 `2-2B`。
   - **`@media` 與 `<img sizes>` 初始字型度量傳入方式（`2-3A`）**：在 `MediaEnvironment` 內嵌純 `Copy` 的 `initial_font: RootFontMetrics`（預設 `RootFontMetrics::INITIAL_FALLBACK`），由 `FrameView` 填入初始 16px 字型真實度量，與 Blink `MediaValuesCached` 一致且零更動跨 crate 函式簽章。不選貫穿 `&dyn FontMetricsProvider` 參數的 `2-3B`。

## 待決定

無（第 1、2 階段設計與細部實作決定皆已確認）。

## 之後的可能

- **CSS Container Queries（`@container`、`container-type`、`container-name`、`cq*` 單位與交錯式 Style／Layout 管線）**：直接複用本 RFC 的 `CalcExpression`、`LengthUnit` 與 `ComputeContext` 底座。
- **CSS `@property` 與 `CSS.registerProperty()`**：型別化自訂屬性與動畫可直接複用 `CalcExpression` 與 `LengthPercentage` 插值。
- **非長度屬性的元素延遲數學函式**（`z-index: sign(1em)`、`rotate(calc(90deg * sign(1em)))`）與 CSS Values 5（`calc-size()`、型別化 `attr()`、`sibling-index()`）。
- **直書（`writing-mode`）下的垂直 `ch`/`ic` 與垂直 `lh` 度量**。
