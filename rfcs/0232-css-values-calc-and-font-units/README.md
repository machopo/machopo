# RFC 0232：CSS Values 4 計算表達式樹與字型相對單位（混合長度／百分比數學函式、`ch`／`ex`／`cap`／`ic`／`lh` 及根變體）

- 開始日期：2026-12-18
- 狀態：✅ 已完成：2026-12-18
- 細節：無

## 摘要

本 RFC 補齊 machopo CSS Values and Units Level 4 的兩塊核心值系統基底（採用 **`1A`、`2A`、`3A`、`4A`、`5A`** 及各階段細部決定 `1-1A`、`1-2A`、`2-1A`–`2-3A`、`3-1A`，分 3 階段全部完成）：

1. **計算期表達式樹（`CalcExpression`）**：將 `computed_style::LengthPercentage` 由線性的 `(px, percent)` 擴充為保留既有無配置快路徑、並在需要時掛載 `Arc<CalcExpression>` 的結構（守住 `size_of::<LengthPercentage>() == 16` 與 `size_of::<ComputedStyle>() <= 176`，零膨脹、不動 `taffy` fork），支援混用長度與百分比的 `min()`、`max()`、`clamp()`、`round()`、`mod()`、`rem()`、`abs()`、`sign()`、`hypot()`、`atan2()` 與三角／指數複合組合及其 CSS 動畫插值。
2. **完整字型相對單位**：補齊 10 個 CSS Values 4 字型相對單位（`ex`、`cap`、`ch`、`ic`、`lh` 及其根元素變體 `rex`、`rcap`、`rch`、`ric`、`rlh`），透過零額外依賴邊的 `css::FontMetricsProvider`／`FontMetricsLookup` 窄介面從 `text`/`layout::TextContext` 惰性讀取字型度量（複用既有 `skrifa` 與 `ResolvedFonts` 快取），同步打通高優先級 cascade 順序（`font-size` → `FontDescription` → `line-height` → `color-scheme`）、`MatchedPropertiesCache` 守衛、無鎖多核 `FlatTree` 並行、`@font-face` 下載觸發與失效、`<img sizes>`、`@media` 與 Canvas `letterSpacing`／`wordSpacing`。

全程維持純 safe Rust（零新增 `unsafe`）、零新增外部 crate、零新增跨行程 IPC 訊息、不動 `taffy` fork、不擴充 `dom_wasm` WIT。驗收、WPT、情境與 mutation test 結果見 [progress.md](progress.md)。

## 動機

實作前（2026-12-18，`main`）的兩大缺口：

1. **混合長度與百分比的 CSS 數學函式全部無效**：
   - [crates/css/src/calc.rs](../../crates/css/src/calc.rs) 已有 specified 表達式樹（`Node`）與數學函式求值，且 [crates/layout/src/calc.rs](../../crates/layout/src/calc.rs) 的 `CalcValues` 也已透過 `taffy::CalcHandle` 接通任意基數求值；但 `computed_style::LengthPercentage` 只能表達線性 `px + percent`，導致 `width: min(100%, 600px)`、`padding: clamp(1rem, 4%, 2rem)`、`round(1em, 3%)` 全數宣告無效，也卡住後續 CSS Container Queries 等能力。
2. **欠缺 `ch`／`ex`／`cap`／`ic`／`lh` 及根變體字型相對單位**：
   - [crates/css/src/values.rs](../../crates/css/src/values.rs) 的 `LengthUnit` 僅有 `em`、`rem`、絕對單位與 viewport 單位；WPT 的 `css/css-text/` 超過一半測試使用 `width: Nch`，`<img sizes>`、Canvas 2D `letterSpacing`/`wordSpacing`、`@media` 與實網排版（`max-width: 65ch`、`margin-block: 1lh`）皆受限。

### 目標

1. 升級 `computed_style::LengthPercentage` 支援計算期表達式樹 `Expr(Arc<CalcExpression>)`，守住 `size_of::<LengthPercentage>() == 16`、`size_of::<ComputedStyle>() <= 176` 與純線性值零配置快路徑。
2. 支援混用長度與百分比的 `min()`、`max()`、`clamp()`、`round()`、`mod()`、`rem()`、`abs()`、`sign()`、`hypot()`、`atan2()` 及含 `%` 乘除與三角／指數複合表達式，涵蓋解析、計算期純長度折疊、CSS Values 4 計算值序列化、所有 layout／paint 消費者（含 `taffy` `CalcHandle`）與動畫插值。
3. 新增 10 個 CSS Values 4 字型相對單位（`ex`、`cap`、`ch`、`ic`、`lh`、`rex`、`rcap`、`rch`、`ric`、`rlh`），維持 `size_of::<LengthUnit>() == 1`、`Length == 16`、`Value <= 24`、`CssPropertyValueSet == 32`。
4. 打通 `css::FontMetricsProvider` 零新增依賴邊注入、高優先級 cascade 順序（`font-size` → `FontDescription` → `line-height` → `color-scheme`）、`MatchedPropertiesCache` full/partial hit 守衛、無鎖多核 `FlatTree` 並行、`@font-face` 與 root 字型／行高變更失效，並同步接通 `<img sizes>`、`@media` 與 Canvas 2D。
5. 納管並收斂 `css/css-values/`、`css/mediaqueries/` 與 `css/css-text/` WPT，補齊單元／整合測試、`about:demo` 區塊、情境測試與 mutation test。

### 不在範圍內

- **非長度屬性的元素延遲數學函式**（如 `z-index: sign(1em)`、`opacity: sign(1em)`、`rotate(calc(90deg * sign(1em)))`、`transition-duration: calc(1s * sign(1em))`）：留待另案處理。
- **Container Query 長度單位（`cq*`）與 `@container`**：留待後續 Container Queries RFC。
- **CSS Values 5 函式**：`calc-size()`、型別化 `attr()`、`sibling-index()`、`sibling-count()`、`progress()`、`random()`。
- **直書（`writing-mode`）下的垂直 `ch`/`ic`/`lh` 度量**：目前 machopo 僅有 `horizontal-tb`，`'0'` 與 `'水'` 讀取水平 advance。
- **`dom_wasm` WIT 擴張**與跨行程 IPC 訊息變更。

### 解決的 `docs/limitations.md` 限制

已完成清理（剩餘成立的限制保留於 [docs/limitations.md](../../docs/limitations.md)）：

- **「Style」**：移除「長度沒有 `ex`、`ch`、`lh`、`cap`」，改記僅剩 container 單位（`cq*`）與直書度量。
- **「Layout」**：移除混合長度與百分比數學函式無效、除以 0 無效與缺少 `ch`/`ex` 的舊限制。
- **「圖片」**：移除「`sizes` 的長度沒有 `ex`、`ch`」。
- **「Bindings 和 DOM API」**：更新 Canvas 2D `letterSpacing`/`wordSpacing` 支援全部字型相對單位（仍不收 viewport 單位）。

## 設計概要

**給網頁作者**：

- `width: min(100%, 600px)`、`padding: clamp(1rem, 4%, 2rem)`、`margin-left: max(20px, 10% - 1rem)`、`width: round(up, 50% + 10px, 16px)`、`transform: translateX(clamp(-100%, -20px, 0px))` 等混用長度與百分比的數學函式，在 layout、paint、漸層、圓角、`clip-path`、`background-position`、`transform` 與 CSS transitions/animations 上皆正常生效並依 CSS Values 4 序列化。
- `max-width: 65ch`、`height: 2ex`、`font-size: 1.5cap`、`width: 10ic`、`margin-block: 1lh`、`padding-block: 1.5rlh` 以及 `rch`/`rex`/`rcap`/`ric` 皆依據目標字型真實 OpenType 度量（含 `@font-face` 與可變字型軸）計算；當 `@font-face` 載入完成或根元素字型／行高改變時自動重算更新。
- `@media (min-width: 60ch)`、`<img sizes="(min-width: 40ch) 30ch, 100vw">` 與 Canvas 2D `ctx.letterSpacing = "0.5ch"` 皆可正確解析與求值。

**給後續維護者**：

- `computed_style::LengthPercentage` 維持 16 bytes 與零配置的 `Px`／`Percent`／線性 `Calc` 快路徑；僅無法折疊為線性組合的混合數學函式才配置 `Arc<CalcExpression>`，由 `layout/src/calc.rs` 的 `CalcValues` 直接接進 `taffy::CalcHandle`。
- `css` 透過窄 trait `FontMetricsProvider` 取得字型度量，維持 `css`／`style_resolver`／`style` 對 `text` 零依賴邊；無字型相對單位的元素在 cascade、MPC 與 `FlatTree` 並行重算上零額外開銷。

## 詳細設計

### 1. 計算期表達式樹 `CalcExpression`（[crates/computed_style/src/calc.rs](../../crates/computed_style/src/calc.rs)、[crates/computed_style/src/lib.rs](../../crates/computed_style/src/lib.rs)、[crates/css/src/calc.rs](../../crates/css/src/calc.rs)、[crates/layout/src/calc.rs](../../crates/layout/src/calc.rs)）

#### 1.1 `computed_style::LengthPercentage` 與 `CalcExpression`（決定 `2A`、`1-1A`、`1-2A`）

- 於 `crates/computed_style/src/calc.rs` 實作純 safe Rust 之 `CalcExpression { root: CalcExprNode, non_negative: bool }`：
  - `PartialEq` 先以 `Arc::ptr_eq` 短路再比對樹結構，浮點欄位統一透過 `f32_bits`（區分 `-0.0` 與正規化 `NaN`）實作 `Eq`/`Hash`，確保 `StyleDifference` 與 `CalcValues` 去重表行為完全確定。
  - `CalcExprNode` 涵蓋 `PixelsAndPercent { px, percent }`、`Number(f32)`、`Sum`、`Negate`、`Product`、`Divide`、`Min`、`Max`、`Clamp`、`Round(CalcRounding, ...)`、`Mod`、`Rem`、`Abs`、`Sign`、`Hypot`、`Atan2`，以及三角與指數輔助節點（`Sin`/`Cos`/`Tan`/`Asin`/`Acos`/`Atan`/`Pow`/`Sqrt`/`Log`/`Exp`）。
  - `css_round` 先檢查 `a.is_nan() || b.is_nan() || b == 0.0` 回傳 `NaN`，再處理 `±infinity` 邊界（由 `round-function.html` 與 `round-mod-rem-computed.html` 確認）。
  - `LengthPercentage` 保留 `Px(f32)`、`Percent(f32)`、`Calc { px, percent, non_negative }` 零配置快路並新增 `Expr(Arc<CalcExpression>)`，編譯期斷言鎖定 `size_of::<LengthPercentage>() == 16`、`size_of::<ComputedStyle>() <= 176`。
  - 內含 `LengthPercentage` 的 17 個輕量型別移除 `Copy` 保留 `Clone`，所有查詢改採借用 `&self`（`resolve`、`px`、`has_percent`、`is_zero`），`Expr` 於 `resolve(basis)` 以 `f64` 求值並依 `non_negative` 夾限後走 `clamp_css_length`。

#### 1.2 `crates/css/src/calc.rs` 解析、化簡與序列化

- 放開 `same_kind()` 允許 `Length`、`Percent`、`LengthPercent` 在所有比較／舍入／絕對值／符號／`hypot`/`atan2` 數學函式中混用，並以 `allow_length_percent` 守衛純 `<percentage>` 屬性不誤收 `<length>`。
- 計算期 lowering 先對無 `%` 子樹求值為常數，可化簡為線性組合者經 `into_length_percentage()` 走零配置快路，其餘輸出化簡後的 `LengthPercentage::Expr(Arc<CalcExpression>)`；`scale` 僅在全葉和式上分配係數（非葉和式如 `2 * (min(10px, 20%) + max(1rem, 2%))` 不過度展開，符合 CSS Values 4 § 10.9.1，由 `minmax-length-percent-serialize.html` 與 `calc-serialization-002.html` 驗證）。
- [crates/css/src/computed.rs](../../crates/css/src/computed.rs) 依 CSS Values 4 § 10.9 序列化 `Expr`：頂層為具名數學函式直接輸出，和／積／商包於 `calc(...)`。

#### 1.3 `crates/css/src/interpolate.rs` 動畫插值（決定 `5A`）

- `animate_length_percentage` 在兩端皆非 `Expr` 時維持零配置線性快路；任一端為 `Expr` 時，端點 `0.0`/`1.0` 直接回傳端點值，中間進度建構並化簡 `Add([Scale(1 - p, a), Scale(p, b)])`；同步處理 `clip-path` 的 `100% - lp` 與 `non_negative` 夾限。

#### 1.4 `crates/layout/src/calc.rs` 與消費端整合

- `CalcValues` 將條目改為 `CalcEntry::Linear { px, percent, non_negative }` 與 `CalcEntry::Expr(Arc<CalcExpression>)`，線性條目與表達式條目分別去重並對應 `taffy::CalcHandle`，**零改動 `taffy` fork**；全工作區 `layout`（含 `replaced`/`table`/`inline`/`sticky`/`svg`/`geometry`）與 `paint`（背景、漸層、圓角、`clip-path`）全面改走借用並支援 `Expr`。

---

### 2. 字型度量提供與 10 個字型相對單位

#### 2.1 `crates/text` 度量與 `@font-face` 字形查詢

- [crates/text/src/fonts.rs](../../crates/text/src/fonts.rs) 的 `ScaledMetrics` 新增 `zero_advance: Option<f32>`（U+0030 `'0'`）與 `ideograph_advance: Option<f32>`（U+6C34 `'水'`），保留 `v >= 0.0`（含零寬字形，由 `ch-unit-016.html` 與 `ic-unit-013.html` 驗證），並新增 `selected_font_glyph_advance` 按字形跨族查詢 advance。
- [crates/text/src/document_fonts.rs](../../crates/text/src/document_fonts.rs) 新增 `first_available_font_for_metrics` 與 `font_for_char_in_families`：依 CSS Fonts 4 §5.2 規則與 `unicode-range` 遍歷 `font-family` 清單查找首個可用字型及含 `'0'`／`'水'` 的字型，同時為空元素排入未載入 `@font-face` 下載佇列（由 `cap-unit-001.html`、`ch-unit-018.html`、`ex-unit-002/003.html`、`ic-unit-014/015.html` 驗證）。
- [crates/layout/src/text.rs](../../crates/layout/src/text.rs) 的 `TextContext` 複用既有 `ResolvedFonts` 實作 `FontMetricsProvider`，並以實例欄位 `initial_font: Arc<FontDescription>` 取代任何全域靜態變數（由 `sanity.py boundary` 守住），依 CSS Values 4 § 6.1.1（決定 `2-2A`）換算 `x_height`（`0.5em` fallback）、`cap_height`（`ascent` → `1.0em` fallback）、`zero_advance`（`0.5em` fallback）、`ideograph_advance`（`1.0em` fallback）與 `normal_line_height`（逐分量取整對齊排版行高）。

#### 2.2 `crates/css` 的 `LengthUnit`、`FontMetricsProvider` 與非元素端點（決定 `3A`、`2-3A`）

- `LengthUnit` 新增 10 個變體（`Ex`/`Cap`/`Ch`/`Ic`/`Lh` 與 `Rex`/`Rcap`/`Rch`/`Ric`/`Rlh`，守住 `size_of::<LengthUnit>() == 1`、`Length == 16`、`Value <= 24`）。
- [crates/css/src/values.rs](../../crates/css/src/values.rs) 定義窄介面 `FontMetricsProvider`（回傳 `FontRelativeMetrics` 與 `(u64, u64)` `font_generation`）、`FontMetricsLookup` 與 `FontMetricsCell`（單次快取槽避免同元素多次解析同一字型重複查詢），以及惰性解析的 `RootFontMetrics { font_size, ex, cap, ch, ic, lh, resolved: bool }`。
- `ComputeContext` 追蹤 `font_metric_used`、`lh_used`、`root_font_metric_used` 與 `needs_font_provider`（供平行 worker 精準判別本地字型委派）。
- `@media` 與 `<img sizes>`（[crates/css/src/media.rs](../../crates/css/src/media.rs)）：於 `MediaEnvironment` 內嵌純 `Copy` 的 `initial_font: RootFontMetrics`（決定 `2-3A`），由 `FrameView` 寫入初始 16px 字型真實度量，零變動跨 crate 簽章。
- Canvas 2D `letterSpacing`／`wordSpacing`（[crates/css/src/canvas.rs](../../crates/css/src/canvas.rs)、[crates/dom_api/src/canvas.rs](../../crates/dom_api/src/canvas.rs)）：放開解析與求值全部 10 個字型相對單位並注入目前 canvas 字型度量，仍依規範拒絕 viewport 單位。

#### 2.3 高優先級 Cascade、MPC、無鎖平行與失效（決定 `4A`、`2-1A`）

- `CssPropertyValueSet`（[crates/css/src/property_set.rs](../../crates/css/src/property_set.rs)）擴充 `flags` 維持 32 B，預計算 `FLAG_FONT_METRIC_PROP`、`FLAG_LINE_HEIGHT` 與 `FLAG_USES_LOCAL_FONT_METRIC`。
- 高優先級 cascade（[crates/style_resolver/src/cascade.rs](../../crates/style_resolver/src/cascade.rs)）：`scan_font_metric_needs` 無命中時走既有零成本快路徑；命中時依 CSS Values 4 § 6.1.1 執行 `font-size` → 其餘 `FontDescription` → `line-height` → `color-scheme` → Pass 2，且 `cascade_inherited_only` 同步遵守。
- `ComputedStyle` 以 1-byte `UnitFlags`（`VIEWPORT`、`FONT_METRIC`、`ROOT_FONT_METRIC`）取代原 `has_viewport_units: bool`，維持 `ComputedStyle <= 176 B`。
- `MatchedPropertiesCache`（決定 `2-1A`）：`Environment` 納入 `font_generation: (u64, u64)` 與 `root_font: RootFontMetrics`，根元素跳過 MPC 並於進入後代前同步環境；`CacheEntry::flags` 新增 `ENTRY_HAS_NON_INHERITED_FONT_METRIC` 與 `ENTRY_HAS_NON_INHERITED_LH` 守住 `try_partial_hit` 與 `same_partial_slot`。
- 多核 `FlatTree` 並行（[crates/style/src/parallel.rs](../../crates/style/src/parallel.rs)）：`ParallelShared` 攜帶 `Copy` 的 `RootFontMetrics` 讓 `rem`/`r*` 100% 無鎖並行；遇 `needs_font_provider` 或未解析根度量之子元素委派回主執行緒，並於 `verify_parallel_styled` 同步 `verify_cache` 的 `self.env` 維持 debug 交叉驗證 100% 一致。
- 失效與同步激活（[crates/style/src/lib.rs](../../crates/style/src/lib.rs)、[crates/renderer/src/frame_view.rs](../../crates/renderer/src/frame_view.rs)）：`FrameView::update_style` 透過 `with_token_and_text` 與 `with_document_fonts` 傳入 `&mut TextContext`，並於偵測到 style 期間排入新的可同步解碼 `@font-face` 時執行同步激活迴圈重算；`StyleEngine::recalc_style` 自動比對 `font_generation`（連同 `invalidate_font_metrics()` 雙重防禦），於字型載入或根元素字型／行高變更時精準重算受影響元素。

### 測試與驗收

完整測試矩陣、WPT 納管清單（新納管 189 份、移除 82 份既有 `.ini`、縮減 12 份）、`about:demo` `#css-values-demo` 與 `tests/scenarios/css-values.txt` 情境驗證，以及 39/39 mutation test 結果，詳見 [progress.md](progress.md)。

## 缺點

- **`LengthPercentage` 由 `Copy` 改為 `Clone`**：內含它的 17 個 `computed_style` 輕量型別改採借用傳遞，但不影響純線性值的零配置效能。
- **`FrameView::update_style` 需借用 `TextContext`**：style 更新與 layout 共用同一套 `with_token_and_text`＋`with_document_fonts` 路徑。
- **多核並行 style 遇本地字型單位委派回主執行緒**：若單頁有極大量元素同時使用非根字型度量單位（如數千個節點各自有 `ch`），該批節點改由主執行緒以 `ResolvedFonts` 快取計算；使用 `rch`/`rlh` 與一般網頁不受影響，且完全避免 `FontContext` 跨執行緒鎖與同步 IPC 爭用。

## 理由和其他做法

- **選 `Arc<CalcExpression>`（`2A`）而非全域 intern table（`2B`）**：守住反全域狀態原則、自然回收且無 worker 鎖爭用，維持 `LengthPercentage == 16 B` 與線性零配置快路。
- **選 `FontMetricsProvider` 窄 trait（`3A`）而非讓 `css`/`style` 直接依賴 `text`（`3B`）**：守住單向分層與快速編譯，在 `renderer` 層零開銷複用 `ResolvedFonts`。
- **選高優先級 cascade 與無鎖委派（`4A`）**：確保同規則 `width: 10ch; font-family: ...; line-height: ...` 符合 CSS Values 4 § 6.1.1，且避免在 `StyleWorker` 內對 `FontContext` 加鎖。
- **排除非長度元素延遲數學函式（`1A` vs `1C`）**：保持 `css::Value <= 24 B` 並控制變更範圍，留待獨立後續工作。

## 先例

- **Chrome / Blink**：`Length` 採內嵌值或 `scoped_refptr<const CalculationValue>`、`InterpolableLength` 表達式插值、`CSSToLengthConversionData::FontSizes` 惰性查詢 `SimpleFontData::GetFontMetrics()`、`StyleCascade::ApplyHighPriority`、`MediaValuesCached` 與 `StyleEngine::FontsNeedUpdate`。
- **Firefox / Stylo**：`GenericCalcNode` 搭配緊湊 `LengthPercentage` 與高優先級 font/line-height 字型度量求值。
- **Safari / WebKit**：`Length` 持有 `CalculationValue` 樹與同套字型度量失效模型。

## 已決定的事項

2026-12-18 確認並全部落地：

1. **範圍劃分（`1A`）**：完整納入 10 個 CSS Values 4 字型相對單位（`ex`/`cap`/`ch`/`ic`/`lh` 與根變體 `rex`/`rcap`/`rch`/`ric`/`rlh`，接通 `@media`、`<img sizes>` 與 Canvas 2D）及完整 `<length-percentage>` 計算表達式樹。不選縮小範圍的 `1B` 或改動所有非長度屬性的 `1C`。
2. **`LengthPercentage` 表示與 `Copy` 取捨（`2A`）**：保留零配置線性快路並新增 `Expr(Arc<CalcExpression>)`（守住 `16 B` 與 `ComputedStyle <= 176 B`、不動 `taffy` fork），17 個輕量型別由 `Copy` 改為 `Clone`。不選全域 intern table（`2B`）。
3. **字型度量注入邊界（`3A`）**：於 `crates/css` 定義窄 trait `FontMetricsProvider`，`layout::TextContext` 複用 `ResolvedFonts` 實作並於 `FrameView::update_style` 傳入。不選直接讓 `css`/`style` 依賴 `text`（`3B`）。
4. **高優先級 Cascade、多核並行與快取／Web Font 失效（`4A`）**：無字型單位走零成本快路；有字型單位依 § 6.1.1 順序求值；`RootFontMetrics` 以 `Copy` 傳入 `ParallelShared` 讓 `r*` 無鎖並行、本地單位委派主執行緒；MPC 納入 `font_generation` 與 partial-hit 守衛；字型載入精準失效。不選對 `FontContext` 加鎖或省略高優先級順序（`4B`）。
5. **表達式動畫插值策略（`5A`）**：純線性走既有快路，含 `Expr` 產出化簡後的加權表達式樹並支援 `clip-path` `100% - lp`。不選離散退化（`5B`）。
6. **第 1 階段細部決定（`1-1A`、`1-2A`）**：`Expr` 以 `Arc::ptr_eq` 短路＋結構 `f32_bits` 比較／去重（不選指標去重 `1-1B`）；納入含 `%` 的 `Atan2` 與三角／指數輔助節點（不選拒絕 `1-2B`）。
7. **第 2 階段細部決定（`2-1A`、`2-2A`、`2-3A`）**：`RootFontMetrics` 置於 MPC `Environment`、根元素跳過 MPC（不選放進 `CacheEntry` `2-1B`）；無 `sCapHeight` 退回 `ascent` → `1em`（不選解析 `'H'` 外框 `2-2B`）；`MediaEnvironment` 內嵌 `Copy` `initial_font`（不選貫穿 `&dyn FontMetricsProvider` `2-3B`）。
8. **第 3 階段細部決定（`3-1A`）**：全站清理受影響的既有 WPT `.ini`、納管 `css/css-values/`、`css/mediaqueries/` 與 `css/css-text/` 中因 `ch`/數學函式解鎖且 100% 通過之測試（不新增 `.ini` 失敗預期），補齊 `about:demo` 示範區塊、情境測試與文件收尾。不選跳過 `css/css-text/` 納管的 `3-1B`。

## 待決定

無。

## 之後的可能

- **CSS Container Queries（`@container`、`container-type`、`container-name`、`cq*` 單位與交錯式 Style／Layout 管線）**：直接複用本 RFC 的 `CalcExpression`、`LengthUnit` 與 `ComputeContext` 底座。
- **CSS `@property` 與 `CSS.registerProperty()`**：型別化自訂屬性與動畫可直接複用 `CalcExpression` 與 `LengthPercentage` 插值。
- **非長度屬性的元素延遲數學函式**（`z-index: sign(1em)`、`rotate(calc(90deg * sign(1em)))`）與 CSS Values 5（`calc-size()`、型別化 `attr()`、`sibling-index()`）。
- **直書（`writing-mode`）下的垂直 `ch`/`ic` 與垂直 `lh` 度量**。
