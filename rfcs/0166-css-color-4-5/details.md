# RFC 0166 的細節：CSS Color 4/5

這份是 `README.md` 的補充，記錄 2026-12-06 對 `Cargo.lock`、`crates/gfx`、`crates/computed_style`、`crates/css`、`crates/style_resolver`、`crates/paint`、`crates/canvas`、`crates/compositor_paint`、`crates/raster` 及 WPT（釘住 commit `0f195499`）的盤點結果。結論與決定以 `README.md` 為準。

## 1. 現有依賴與 `vello` 實查

- **`cssparser = "0.37"`**（`Cargo.toml:219`，由 `selectors = "0.40"` 綁定）：目前僅使用 `cssparser::color::{parse_hash_color, parse_named_color}`；`Cargo.lock` **無** `cssparser-color` 或 `palette`。
- **`color = "0.3.3"` 與 `peniko = "0.6.1"`**（已由 `vello_cpu 0.3.0` → `vello_common 0.3.0` 間接引入 `Cargo.lock`）：
  - `color::ColorSpaceTag`（`#[repr(u8)]`、`#[non_exhaustive]`）含 `Srgb`、`LinearSrgb`、`Lab`、`Lch`、`Hsl`、`Hwb`、`Oklab`、`Oklch`、`DisplayP3`、`A98Rgb`、`ProphotoRgb`、`Rec2020`、`Aces2065_1`、`AcesCg`、`XyzD50`、`XyzD65`，**缺少 `DisplayP3Linear`**（但 WPT `0f195499` `color-{valid,computed}-color-function.html` 與 `color-valid-relative-color.html` 均已測試 `display-p3-linear`）。
  - `color::DynamicColor` 內部通道為 `[f32; 4]`、轉換以 `linear_srgb` 為樞紐（`colorspace.rs` 全採 `[[f32; 3]; 3]`，且 Oklab 採 Björn Ottosson 原 `f32` `OKLAB_SRGB_TO_LMS` 矩陣而非 CSS Color 4 更新版 XYZ-D65 精確矩陣）；`serialize.rs` 尚有負 alpha clamp 與 missing component TODO；`parse.rs` 不支援 CSS `calc()`、`from <color>`、`light-dark()`、`currentcolor` 與 system colors。
  - `vello_cpu`（`Cargo.toml:200`）僅啟用 `u8_pipeline`（未開 `f32_pipeline`）。
  - `vello_common/src/encode.rs:331-415`：`encode_stops` 對非 `Srgb` 的漸層會呼叫 `color::gradient::<Srgb>(..., 0.01)` 展開成多段 piecewise-linear sRGB stops 再輸出至 `u8_pipeline`。

## 2. 現有型別與 `size_of` 預算（64-bit）

| 型別 | 位置 | 現況大小 | `size_of` 斷言 | 選項 1B-b1（採用）調整後 |
| --- | --- | --- | --- | --- |
| `gfx::Color` | `crates/gfx/src/lib.rs:511` | 4 B（`r,g,b,a: u8`） | — | **4 B（+0）** |
| `ComputedStyle` | `crates/computed_style/src/lib.rs:3107` | 152 B（欄位 147 B + 5 B pad；`ArcInner` 168 B） | 原 `<= 152` → **`<= 176`**（`lib.rs:4294`） | **176 B**（欄位 170 B + 6 B pad；`ArcInner` 192 B = 3×64 B / 2×128 B cache line） |
| `ComputedColor`（新） | `crates/computed_style/src/lib.rs` | —（原 `color: Color` 4 B） | — | **16 B**（`Srgb(Color) \| Extended(Arc<ExtendedCssColor>)`，內建預裁切 `srgb: Color`） |
| `StyleColor` | `crates/computed_style/src/lib.rs:718` | 5 B（`CurrentColor \| Rgba(Color)`） | — | **16 B**（統一用於 `background_color` 與全部 `Arc` 群組：`CurrentColor \| Srgb(Color) \| Extended(Arc<ExtendedColor>)`；`CaretColor` 藉 enum niche 亦為 16 B） |
| `CssColor`（新） | `crates/computed_style` | — | — | **20 B `Copy`**（`space: ColorSpace` 1 B + `flags: ColorFlags` 1 B + `components: [f32; 4]` 16 B） |
| `SpecifiedColor` | `crates/css/src/values.rs:518` | 5 B `Copy` | 現 `<= 8` → **`<= 16`**（`property_set.rs`） | **16 B**（`Extended(Arc<ExtendedSpecifiedColor>)`；`Option<SpecifiedColor>` 藉 niche 仍 16 B） |
| `SpecifiedPaint` | `crates/css/src/svg.rs:23` | ≤ 16 B | `<= 16`（`property_set.rs`） | **≤ 16 B（+0）**（拆 `UrlOnly(CssUrlData)` 與 `UrlWithFallback(Box<(CssUrlData, SpecifiedFallback)>)`） |
| `Value` | `crates/css/src/properties.rs:3025` | 24 B | `<= 24` | **24 B（+0）** |
| `Declaration` | `crates/css/src/property_set.rs` | 32 B | `<= 32` | **32 B（+0）** |
| `PropertyValue` | `crates/css/src/property_set.rs` | 40 B | `<= 40` | **40 B（+0）** |
| `CssPropertyValueSet` | `crates/css/src/property_set.rs:187` | 32 B | `== 32`（`const`） | **32 B（+0）** |

> 註：`ElementStyle.computed` 為 `Option<Arc<ComputedStyle>>`（`crates/dom/src/style.rs:352`），`Arc` 自帶 16 B header（`strong` + `weak`）。採 `1B-b1` 後 `ComputedStyle` 欄位為 104 B（12 `Arc` + `StyleVariables`）+ 32 B（`ComputedColor` + `StyleColor`）+ 12 B（`LineHeight` + `opacity`）+ 22 B（1-byte 欄位）= **170 B** → 對齊 8 B 為 **176 B**，`ArcInner` 剛好 **192 B**（與原本 168 B 同屬 3 條 64 B / 2 條 128 B cache line）；且 `ExtendedCssColor` 預存 `srgb: Color` 讓 `paint` O(1) 讀取不重算，寫入 `oklch()` 時完全不觸發 `Backgrounds`（8 個 `Arc`）或 `RareInherited` 的 `Arc::make_mut` 複製。

## 3. CSS Color 4/5 規範重點與 WPT `0f195499` 實查細節

### 3.1 預定義色空間清單（`color()` 函式與專用函式）
- **專用函式**：`rgb()`/`rgba()`、`hsl()`/`hsla()`、`hwb()`、`lab()`、`lch()`、`oklab()`、`oklch()`。
- **`color(<colorspace> c1 c2 c3 [ / alpha])`（10 個關鍵字）**：
  - RGB 類：`srgb`、`srgb-linear`、`display-p3`、`display-p3-linear`、`a98-rgb`、`prophoto-rgb`、`rec2020`（百分比 `100% = 1.0`、`0% = 0.0`；不夾限）。
  - XYZ 類：`xyz`（alias，序列化規範化為 `xyz-d65`）、`xyz-d50`、`xyz-d65`（百分比 `100% = 1.0`；不夾限）。
- **色域轉換鏈（`f64` 中間運算）**：
  - D65 群組（`srgb` ↔ `srgb-linear`、`display-p3` ↔ `display-p3-linear`、`a98-rgb`、`rec2020`、`oklab` ↔ `oklch`）經 **`xyz-d65`** 互通。
  - D50 群組（`prophoto-rgb`、`lab` ↔ `lch`）經 **`xyz-d50`** 互通。
  - `xyz-d65` ↔ `xyz-d50` 採 CSS Color 4 §17 精確 Bradford chromatic adaptation 矩陣（以有理數／精確 `f64` 常數表列，對齊規範 sample code）。
  - `hsl`/`hwb` 直接與 `srgb` 換算（保留 out-of-gamut / negative saturation 處理：`hsl()` 負 saturation 於非 relative 語法夾 0，於 relative color 語法不夾！）。

### 3.2 通道範圍、夾限、`none` 與序列化（WPT `0f195499` 核對）
- **`rgb()`/`rgba()`**：
  - Legacy 逗號語法：三通道須同為 `<number>` 或同為 `<percentage>`，**禁止 `none`**；`r/g/b` 夾 `[0, 255]` 或 `[0%, 100%]`，alpha 夾 `[0, 1]`。
  - Modern 空白語法：允許混用 `<number>`、`%` 與 `none`，可選 `/ <alpha>`（亦允 `none`）。
  - 不含 `none` → 計算值為 legacy 8-bit `rgb(r, g, b)` / `rgba(r, g, b, a)`；含 `none` → `color-computed-rgb.html` 預期 **`color(srgb r g b [ / a])`**（如 `rgb(128 none none)` → `color(srgb 0.501961 none none)`）。
- **`hsl()`/`hsla()`**：
  - Hue 接受 `<angle>` 或 `<number>`（單位度，modulo `360` 至 `[0, 360)`）；`s` 夾 `[0, 100]`（relative 除外），`l` 夾 `[0, 100]`（relative 除外）；modern 語法允許 `<number>`（`100` 等同 `100%`）與 `none`。
  - 不含 `none` → 計算值轉為 legacy `rgb(...)`／`rgba(...)`；含 `none` → `color-computed-hsl.html` 預期保留 **`hsl(... none ...)`**（如 `hsl(none none none)` → `hsl(none none none)`）。
- **`hwb()`**：
  - 僅 modern 空白語法（禁止逗號）；`w`/`b` 允許 `<number>` 與 `<percentage>`（`w + b > 100%` 時依比例歸一化）；不含 `none` → legacy `rgb(...)`/`rgba(...)`；含 `none` → `color-computed-hwb.html` 預期保留 **`hwb(... none ...)`**。
- **`lab()` / `lch()`**：`L` `0% = 0, 100% = 100` 夾 `[0, 100]`；`lab` 的 `a`/`b` `100% = 125, -100% = -125` 不夾；`lch` 的 `C` `100% = 150` 夾 `>= 0`、`H` `<angle> | <number>` 歸一 `[0, 360)`。
- **`oklab()` / `oklch()`**：`L` `0% = 0, 100% = 1` 夾 `[0, 1]`；`oklab` 的 `a`/`b` `100% = 0.4, -100% = -0.4` 不夾；`oklch` 的 `C` `100% = 0.4` 夾 `>= 0`、`H` `<angle> | <number>` 歸一 `[0, 360)`。
- **Powerless 規則**（CSS Color 4 §4.4，於 `color-computed-powerless.html` 驗證）：轉換至目標色空間時（例如 sRGB 灰色轉 `hsl`/`lch`/`oklch`），無效分量轉為 missing（`none`）；於插值前進行 analogous missing component carry-forward（§12.2）。

### 3.3 `calc()` 與數學函式
- 現有 `crates/css/src/calc.rs` 已支援全部 CSS Values 4 數學函式，須補：
  1. `parse_number_or_percentage` / `parse_angle_or_number` helper；
  2. 允許含元素相依單位（`em`、`rem`、`vw`、`vh`、`vmin`、`vmax` 等，不含尚未實作的 `cqw`/`cqh`）的 `Calc` 延遲到 `SpecifiedColor::compute` 求值，並更新 `cx.em_used` / `cx.viewport_used`；
  3. 第 3 段新增 relative color channel keyword leaf（`Channel(ColorChannel)`）於 `calc::Node`，僅在 `from <color>` 上下文內啟用。
- `crates/css/src/values.rs:1242-1262`（`write_rgba`）與 `crates/css/src/computed.rs:325-363`（`color_to_css` / `alpha_to_css`）與 `background.rs:866`（`gradient_to_css`）現有兩套 alpha formatter，第 1 段一併核對收斂。

### 3.4 CSS Color 5 `color-mix()`（WPT `0f195499` 核對）
- `color-valid-color-mix-function.html`（795 例）與 `color-computed-color-mix-function.html`（526 例）已包含 **CSS Color 5 擴充語法**：
  - 可省略 `in <color-interpolation-method>`（預設 `in oklab`）；
  - 支援 **1 個、2 個或 N 個** `<color> && <percentage [0,100]>?` 引數（如 `color-mix(in srgb, red 0%)`、`color-mix(in srgb, red 0%, green 0%, blue 50%)`）；
  - 指定值若所有色皆可靜態解析且無 `currentcolor`／`system`／`light-dark`／延遲 `calc()`，計算值輸出於插值色空間（`hsl`/`hwb`/`srgb` 皆輸出 `color(srgb ...)`！`lab`/`lch`/`oklab`/`oklch` 與 `color(...)` 各自輸出對應色空間）。
- 若任一引數含 `currentcolor`：
  - 套用於 `color` 屬性時，以父元素 `color`（`cx.parent_color`）立即展開；
  - 套用於其他屬性時，計算值保留 `ExtendedColor::ColorMix(...)` 供子元素 `inherit`，於 `getComputedStyle`（resolved value）與 `paint`（used value）對自身 `color` 求值。

### 3.5 `color-scheme` 與 `light-dark()`（第 3 段）
- `color-scheme`：繼承屬性，初始值 `normal`，文法 `normal | [ light | dark | <custom-ident> ]+ && only?`（不允許 `normal`/`only`/CSS-wide keyword 當 `<custom-ident>`），離散動畫（不可內插）。
- `used_color_scheme(preferred: ColorScheme)`：目前 `preferred` 固定為 `Light`；若元素 `color-scheme` 包含 `dark` 且**不包含** `light`（如 `color-scheme: dark`、`color-scheme: only dark`），used scheme 為 `Dark`，否則為 `Light`。
- `SystemColors::DARK`：對照 Blink `LayoutTheme::DefaultSystemColor(mojom::ColorScheme::kDark)` 補齊 17 個深色系統色常數。
- `light-dark(<color>, <color>)`：指定值保留兩分支（供 CSSOM 讀回與 `inherit` 前求值），計算值依元素的 `used_color_scheme` 擇一計算（若被選中分支含 `currentcolor`，維持未解析 `currentcolor` 規則）。

## 4. 受影響模組清單（預估）

- **第 1 段**：`crates/computed_style/src/lib.rs`（及新增色空間子模組 `color_space`）、`crates/css/src/`（`calc.rs`、`values.rs`、`properties.rs`、`property_set.rs`、`serialize.rs`、`computed.rs`、`canvas.rs`、`svg.rs`、`shadow.rs`、`background.rs`、`interpolate.rs`）、`crates/style_resolver/src/cascade.rs`、`crates/style_resolver/src/hints.rs`、`crates/dom_api/src/canvas.rs`、`crates/canvas/src/lib.rs`、`crates/canvas/src/context.rs`、`crates/layout/src/lib.rs`、`crates/layout/src/svg_gradient.rs`、`crates/layout/src/table.rs`（配合 accessor）。
- **第 2 段**：`crates/computed_style/src/lib.rs`（與 `color_space`）、`crates/css/src/`（`values.rs`、`background.rs`、`computed.rs`、`serialize.rs`、`canvas.rs`、`interpolate.rs`）、`crates/paint/src/`（`lib.rs`、`background.rs`、`svg.rs`、`filter.rs`、`text_decoration.rs`）、`crates/dom_api/src/canvas.rs`。
- **第 3 段**：`crates/gfx/src/lib.rs`（`SystemColors::DARK`）、`crates/computed_style/src/lib.rs`（與 `color_space`）、`crates/css/src/`（`calc.rs`、`values.rs`、`properties.rs`、`property_set.rs`、`serialize.rs`、`computed.rs`、`canvas.rs`、`interpolate.rs`）、`crates/style_resolver/src/cascade.rs`、`crates/layout/src/lib.rs`（`StyleDifference` paint-only）。

## 5. WPT 盤點摘要（`0f195499`）

### 5.1 上游目錄規模（`../third_party/wpt`）
- **`css/css-color/`**：**379 份**（目前僅納入 16 份）
  - `parsing/`：46 份（含 `color-{valid,invalid,computed}-{rgb,hsl,hwb,lab,color-function,color-mix-function,relative-color}.html`、`color-computed-{none,powerless}.html`、`color-mix-out-of-gamut.html`、`relative-color-out-of-gamut.html` 等）
  - `animation/`：6 份（`color-interpolation.html` 已納入）
  - `crashtests/`：3 份（含 `light-dark-animation-crash.html`）
  - 頂層 reftest／testharness：324 份（含 7 份 `*light-dark*`、12 份 `*color-mix*`、19 份 `*relative*`、30 份 `*oklab*`/`*oklch*`、54 份 `*lab-*`/`*lch-*`、45 份 `*hsl*`/`*hwb*`、49 份寬色域 `display-p3`/`a98`/`prophoto`/`rec2020`/`xyz`、34 份 `*currentcolor*`）
- **`css/css-color-adjust/parsing/`**：`color-scheme-{valid,invalid,computed}.html`（3 份）
- **`css/css-images/`**：漸層插值相關測項（33 份，含 reference）

### 5.2 既有 `tests/wpt/metadata/` 預期受惠項目

| 目錄 | 檔案數 | 相關 FAIL 數 | 預估轉綠階段 |
| --- | ---: | ---: | --- |
| `html/canvas/element/fill-and-stroke-styles/` | 38 | 38 | 第 1 段（30 `hsl`/`hsla`）、第 2 段（4 `color-mix`）、第 3 段（4 relative color） |
| `css/css-color/animation/color-interpolation.html` | 1 | 72 | 第 1 段（`oklab` 插值） |
| `css/css-backgrounds/animations/box-shadow-interpolation.html` | 1 | 72 | 第 1 段（`oklab` 插值） |
| `css/fill-stroke/animation/fill-interpolation.html` | 1 | 72 | 第 1 段（`oklab` 插值） |
| `web-animations/animation-model/animation-types/` | 6 | 60 | 第 1 段（`hsl()` 動畫；`addition`/`accumulation` 視既有支援度） |
| `css/css-color/parsing/color-valid-rgb.html` | 1 | 54 | 第 1 段（16 `none` + 16 `calc(inf/NaN)` + 22 `sign(1em)`） |
| `css/css-color-adjust/animation/color-scheme-no-interpolation.html` | 1 | 42 | 第 3 段（`color-scheme`） |
| `css/css-color/system-color-{compute,support}.html` | 2 | 39 | 第 3 段（`color-scheme` + `SystemColors::DARK`；`computedStyleMap()` 仍留） |
| `css/css-color/parsing/color-valid.html` | 1 | 3 | 第 1 段（`hsl`/`hsla`）、第 3 段（`light-dark`） |
| `html/semantics/forms/the-input-element/color.html` | 1 | 3 | 第 1 段（`hsl(...)`） |
| `css/css-images/image-set/image-set-parsing.html` | 1 | 2 | 第 2 段（單色停點 `linear-gradient(red)`） |
| `css/css-backgrounds/parsing/background-color-valid.html` | 1 | 1 | 第 1 段（`hsl()`） |
| `css/cssom/style-backgroundcolor-oklch.html` | 1 | 1 | 第 1 段（`oklch()`） |
| `css/css-animations/animate-with-background-color-oklch-001.html` | 1 | 1 | 第 1 段（`oklch()`） |
| `css/css-variables/registered-property-light-dark.html` | 1 | 1 | 第 3 段（`light-dark()`；若依賴 `@property` 則部分保留） |
