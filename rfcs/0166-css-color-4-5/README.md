# RFC 0166：CSS Color 4/5（色空間、`color-mix()`、相對顏色、`light-dark()` 與 `color-scheme`）

- 開始日期：2026-12-06
- 完成日期：2026-12-07（平台：macOS Apple Silicon）
- 狀態：✅ 已完成：2026-12-07
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

補齊 CSS Color Level 4 與 Level 5 核心顏色能力——**全部 CSS Color 4 函式與預定義色空間**（`hsl()`/`hsla()`、`hwb()`、`lab()`、`lch()`、`oklab()`、`oklch()`、`color(srgb | srgb-linear | display-p3 | display-p3-linear | a98-rgb | prophoto-rgb | rec2020 | xyz | xyz-d50 | xyz-d65)`、`none` 缺失分量與 `calc()` 數學函式）、**預設 `oklab` 顏色插值與漸層 `in <color space>`（含單一色停點）**、**`color-mix()`（含未解析 `currentcolor` 混合）**、**相對顏色語法（`from <color>`）**，以及 **`light-dark(<color>, <color>)` 搭配 `color-scheme` 繼承屬性與深色 `SystemColors` 預設表**，並同步接軌 Canvas 2D 與 SVG（HTML `<input type=color>` 的 `alpha`/`colorspace` 與 `#rrggbb` 以外正規化因 `dom` 不依賴 `css` 留於 `docs/limitations.md`）。

採 **100% 純 safe Rust** 設計：自寫 `f64` CSS Color 4 色空間轉換與插值核心（含 `display-p3-linear` 與依 CSSWG #12574 之 `rec2020` display-referred BT.1886 gamma `2.4`）；統一以 16 B `ComputedColor`／`StyleColor`（inline 4 B legacy sRGB ＋ 罕見色走 `Arc<Extended*>`）避免跨 struct 拆分與 Tailwind v4 `oklch()` 觸發群組複製，維持 `gfx::Color == 4 B`、`ComputedStyle <= 176 B`（`ArcInner == 192 B`，不增 cache line）、`Value <= 24 B`、`Declaration <= 32 B`、`PropertyValue <= 40 B`、`SpecifiedPaint <= 16 B`，並保留 `parse_simple_color` 快路徑零退化；計算值完整保留未裁切 `f32` 與原始色空間，僅於最終光柵化輸出至 8-bit sRGB 時直接裁切。三段實作（`1A-a`、`1B-b1`、`1C-a`、`2A-a`、`2B-a`、`3A-a`）皆已完成，驗收與突變測試結果見 `progress.md`，剩餘限制見 `docs/limitations.md`。

## 動機

完成 `@layer`、`revert`／`revert-layer` 與 CSS Nesting 後，現代網站（Tailwind v4、GitHub、MDN、Radix／shadcn 等）的樣式表已能完整進入層疊，但 [crates/css/src/values.rs](../../crates/css/src/values.rs) 目前只支援 named color、hex、`rgb()`／`rgba()`、`transparent`、`currentcolor` 與淺色 system color，且 `rgb()` 不接受 `none` 與 `calc()`：

1. **現代網站大量顏色直接失效或變透明**：Tailwind v4 預設調色盤全面改用 `oklch()` 並以 `color-mix(in oklab, ...)` 實作透明度修飾詞；各大設計系統普遍使用 `hsl()`、`light-dark()` 與 `rgb(from var(--brand) r g b / 0.2)`；只要一條宣告含有這些函式，整條宣告就會被丟棄。
2. **既有 WPT 大量集中失敗**：現已納入 `tests/wpt/include.txt` 的測項中，有 **500+ 筆** `expected: FAIL` 直接源於缺 CSS Color 4/5 與 `color-scheme`（含 `html/canvas/element/fill-and-stroke-styles/` 38 份、`css/css-color/animation/color-interpolation.html` 72 筆、`css/css-backgrounds/animations/box-shadow-interpolation.html` 72 筆、`css/fill-stroke/animation/fill-interpolation.html` 72 筆、`web-animations/animation-model/animation-types/` 60 筆、`css/css-color/parsing/color-valid-rgb.html` 54 筆、`css/css-color-adjust/animation/color-scheme-no-interpolation.html` 42 筆、`system-color-{compute,support}.html` 39 筆等）；上游 `css/css-color/` 另有 379 份測項可分段匯入。
3. **與其他進行中工作邊界正交**：改動集中在 `crates/css`、`crates/computed_style`、`crates/style_resolver` 與少量 `crates/paint`／`crates/canvas`／`crates/dom_api`，完全不碰 `crates/text`、inline layout 或 worker process。

**目標**：

- 完整實作 CSS Color 4 全部色空間解析、轉換、missing（`none`）／powerless 規則、`calc()`（含依賴元素字級／viewport 的延遲求值，如 `sign(1em - 10px)`）、指定值／計算值序列化與預設 `oklab` 動畫插值。
- 實作 CSS Images 4 漸層 `in <color space> [<hue-interpolation-method>]`、目標色空間 color hint 內插與單一色停點（`linear-gradient(red)`）。
- 實作 CSS Color 5 `color-mix()`（含未解析 `currentcolor` 延遲求值與繼承）、相對顏色語法（`from <color>`，含 `calc()` 通道關鍵字）與 `light-dark(<color>, <color>)`（搭配 `color-scheme` 繼承屬性與深色 `SystemColors` 預設表）。
- 同步支援 Canvas 2D（`fillStyle`/`strokeStyle`/`shadowColor`/`addColorStop`，含 `CanvasColor::Dynamic` 延遲解析）與 SVG `fill`/`stroke`/`stop-color`。
- 維持 `ComputedStyle <= 176 B`（`ArcInner<ComputedStyle> == 192 B`）、`Value <= 24 B`、`Declaration <= 32 B`、`PropertyValue <= 40 B`、`SpecifiedPaint <= 16 B`、`gfx::Color == 4 B` 與 `parse_simple_color` 快路徑零退化，不更動 `vello` fork，100% 純 safe Rust。

**不在範圍內**：

- **Wide-gamut／HDR GPU frame buffer 與 `vello_cpu` `f32_pipeline`**：光柵化輸出維持 8-bit premultiplied sRGB `PixmapMut` 與 4 B `gfx::Color`；計算值與所有中間運算（`color-mix()`、相對顏色、動畫／漸層插值）皆保留未裁切高精度 `f32`/`f64`。
- **OS／視窗深淺色主題動態連動 `prefers-color-scheme` 與深色表單控制項 native theme**：`prefers-color-scheme` 仍維持 `light`，本 RFC 僅透過 `color-scheme` property 決定元素的 used color scheme（供 `light-dark()` 與 `SystemColor` 切換）。
- **`light-dark(<image>, <image>)`**（`background-image`／`cursor` 中的圖片函式，屬 CSS Images 5）。
- **HTML `<input type=color>` 的 `alpha`／`colorspace` 與 `#rrggbb` 以外正規化**（`dom` crate 不依賴 `css`）與 **`alpha(from ...)`**（CSS Color 5 相對 alpha 函式）。
- **`CanvasGradient` 的 `colorInterpolationMethod` / `hueInterpolationMethod` 與非 legacy 色停點預設 `oklab` 插值**（目前一律以 sRGB 插值）。
- **`contrast-color()`、`color-layers()`、`@color-profile`（ICC）、`device-cmyk()` 與 CSS Color HDR（`dynamic-range-limit`）**。
- **CSS Typed OM 顏色物件**（`CSSRGB`、`CSSHSL` 等）與 **`conic-gradient()`**。
- **Additive color animation composition**（`color-composition.html`）與 **container query 單位（`cqw`/`cqh`）於顏色 `calc()` 內求值**（machopo 尚無 `@container`）。

**要解決的 `docs/limitations.md` 限制**：

- 「Style」顏色條目（L114）：移除「沒有 `hsl()`/`hsla()`、`hwb()`、`lab()` 這類、`color()`、`color-mix()`、relative color（`rgb(from …)`）」與 `fill-and-stroke-styles/` 失敗說明（保留 CSS Typed OM 顏色物件限制，並註明光柵化至 sRGB 8-bit 時裁切）。
- 「Style」背景與漸層條目（L113）：移除「漸層也沒有 `in <color space>`、只有一個色停點的寫法」（保留 `conic-gradient()`、`image()`、`cross-fade()`、`light-dark()` 圖片函式限制）。
- 「Style」System color 條目（L115）：更新為支援依元素 `color-scheme` 切換內建淺／深色 `SystemColors`（保留無強制配色與啟動時讀取 OS 淺色設定的限制）。
- 「Style」`calc()` 條目（L121）：更新顏色通道支援 `calc()` 與元素相依數學函式（保留非顏色數值屬性的限制）。
- 「Style」動畫條目（L125）：更新 `currentcolor` 混色改保留未解析 `color-mix()` 與非 legacy 色預設採 `oklab` 插值。

## 設計概要

對網頁作者而言：

- 可使用任意 CSS Color 4/5 `<color>` 語法撰寫樣式、漸層、SVG 與 Canvas 2D：`hsl(210 80% 50% / 50%)`、`hwb(120deg 10% 20%)`、`oklch(0.7 0.2 150)`、`lab(50 40 -20)`、`color(display-p3 1 0.2 0)`、`color(display-p3-linear 0.5 0.2 0.1)`、`rgb(128 none 0)`、`rgb(calc(50% + sign(1em - 10px) * 10%) 0% 0%)`。
- 可用 `color-mix(in oklch, var(--brand) 70%, white)`、`color-mix(in srgb, currentcolor 20%, transparent)` 與相對顏色 `oklch(from var(--brand) calc(l + 0.1) c h / 0.8)` 動態調色；`getComputedStyle()` 依 CSS Color 4/5 保留非 legacy 顏色的色空間、未裁切浮點數與 `none`。
- 可在元素上宣告 `color-scheme: light dark` 或 `color-scheme: dark`，搭配 `light-dark(#fff, #111)` 與 `Canvas`/`CanvasText` 等系統色自動切換。
- 漸層支援 `linear-gradient(in oklch longer hue, red, blue)` 與單色停點 `linear-gradient(red)`；包含非 legacy 色的 CSS transitions／animations／漸層自動改以 `oklab` 插值。

對維護 `css`、`computed_style`、`style_resolver`、`paint` 與 `canvas` 的開發者而言（詳見 `details.md`）：

- **自寫純 Rust `f64` 色空間核心**：`crates/computed_style`（或共用 `color_space` 模組）定義 `ColorSpace`（涵蓋全部 15 個獨立 CSS Color 4 色空間加 `SrgbLegacy` 共 16 個變體：`SrgbLegacy`、`Srgb`、`SrgbLinear`、`Hsl`、`Hwb`、`Lab`、`Lch`、`Oklab`、`Oklch`、`DisplayP3`、`DisplayP3Linear`、`A98Rgb`、`ProphotoRgb`、`Rec2020`、`XyzD50`、`XyzD65`；`xyz` 為 `XyzD65` 別名）、`HueInterpolationMethod`、`CssColor`（20 B `Copy`）與 `f64` 轉換／插值函式。
- **統一 16 B `ComputedColor`／`StyleColor`（單一真相來源）**：legacy sRGB（99% 常見情況）以 inline `Srgb(Color)` 儲存、零堆配置與零 `Arc` refcount；非 legacy 色、含 `none` 或未解析 `color-mix()`／relative color 才配置 `Arc<Extended*>`（內含預裁切 `srgb: Color` 供 `paint` O(1) 讀取），直接存放於 `ComputedStyle::color`／`background_color` 與各 `Arc` 群組中，無跨 struct 拆分同步，且寫入 `oklch()` 不觸發 `Backgrounds`／`RareInherited` 群組複製；`gfx::Color` 維持 4 B，`ComputedStyle <= 176 B`（`ArcInner == 192 B`），`Value <= 24 B`。
- **統一快路徑不變式**：`values::parse_simple_color` 不更動既有 ASCII 快速解析邏輯（仍涵蓋 `#hex`、純數字 legacy `rgb()`/`rgba()`、named／system／`currentcolor`），debug build 維持與完整 parser 逐筆交叉斷言。

## 詳細設計

### 整體與第 1 段設計選項（已確認）

#### 選項 1A：色空間轉換與插值數學核心——自寫 `f64` 模組 vs 依賴 `Cargo.lock` 既有的 `color 0.3.3`（已確認採 **1A-a**）

| 選項 | 做法 | 優缺點與成本 | 與 Chromium 等瀏覽器對照 |
| --- | --- | --- | --- |
| **1A-a（採用）** | 在 `computed_style` 內自寫純 safe Rust `f64` 色空間轉換與插值模組（約 300 行，矩陣與 transfer function 直接對照 CSS Color 4 §17 規範），以 `xyz-d65`／`xyz-d50`（Bradford 適應）為樞紐，原生包含 **`display-p3-linear`**（WPT `0f195499` 已測）、`none`／powerless／analogous missing 規則與規範序列化 | 零新增 crate 依賴；`f64` 中間精度＋CSS Color 4 更新版 D65→Oklab 矩陣避免多步 `f32` 連乘累積誤差；不受 `color 0.3.3` `#[non_exhaustive]`、缺 `display-p3-linear` 與 `serialize.rs` TODO 限制；`vello` 升級時不牽動 `css`/`computed_style` | **Blink** 在 `platform/graphics/color.cc` 與 `ui/gfx/color_conversions.cc` 自管完整色空間轉換表（含 `display-p3-linear`）；**Stylo** 同樣在 `style/values/generics/color.rs` 自管 |
| **1A-b** | 將 `Cargo.lock` 間接引入的 `color = "0.3.3"` 加入 `computed_style`/`css` 依賴，複用 `color::DynamicColor` 做轉換與插值，另補 `display-p3-linear` 分支與 CSS 解析／序列化 | 省約 150 行矩陣常數與 `powerless`/`analogous` 程式；但 `color 0.3.3` 缺 `display-p3-linear`、以 `linear_srgb` 為樞紐全程 `f32` 且 Oklab 採 Björn Ottosson 原 `f32` 矩陣、`serialize.rs` 尚有負 alpha／missing TODO、`parse.rs` 不支援 `calc()`／`from`／`light-dark()`，實務上仍要寫雙套分支與全套 parser／serializer | 不符 Blink／Stylo 做法；`color` crate 定位偏向渲染器圖形管線而非嚴格 CSSOM 精度 |

#### 選項 1B：`ComputedStyle` 與 `SpecifiedColor` 的記憶體佈局（已確認採 **1B-b1**）

| 選項 | 做法 | 優缺點與成本 | 與 Chromium 等瀏覽器對照 |
| --- | --- | --- | --- |
| **1B-b1（採用）** | **統一 16 B `ComputedColor`／`StyleColor` inline ＋ `gfx::Color` 維持 4 B**：`ComputedStyle::color` 改為 `ComputedColor`（`Srgb(Color) \| Extended(Arc<ExtendedCssColor>)`，16 B，內建預裁切 `srgb: Color` 供 `paint` O(1) 讀取）；`ComputedStyle::background_color` 與所有 `Arc` 群組欄位共用同一型別 `StyleColor`（`CurrentColor \| Srgb(Color) \| Extended(Arc<ExtendedColor>)`，16 B；`CaretColor` 藉 enum niche 亦為 16 B）。`css::SpecifiedColor` 同為 16 B（`Value <= 24 B`、`Declaration <= 32 B`、`PropertyValue <= 40 B`），`SpecifiedPaint` 拆為 `UrlOnly(CssUrlData)` 與 `UrlWithFallback(Box<(CssUrlData, SpecifiedFallback)>)` 維持 `<= 16 B` | **架構最乾淨（單一真相來源）**：無 `InlineStyleColor` 重複型別與跨 struct 同步不變式；legacy sRGB 仍 0 堆配置、0 `Arc` refcount；Tailwind v4 設定 `color: oklch(...)`／`background-color: oklch(...)` **不觸發** `Backgrounds`（8 個 `Arc`）或 `RareInherited` 群組複製；`ComputedStyle` 由 152 B → **176 B**（+24 B），含 16 B `Arc` header 之 `ArcInner` 由 168 B → **192 B**（**仍是 3 條 64 B / 2 條 128 B cache line**）；`gfx::Color` 維持 4 B 不波及 `paint`/`raster`/`protocol::viz`/`ui` | **Blink** `blink::Color` 為 20 B 配 `StyleColor` 的 `Member<UnresolvedColor>`，**Stylo** `AbsoluteColor` 為 20 B 配 `Box<ColorMix>`；`1B-b1` 採統一型別、以 16 B + 冷路徑 `Arc` 在 100% safe Rust 下對齊兩者的單一來源設計並避免 `ArcInner` 跨過 192 B cache line 邊界 |
| **1B-a** | 死守 `ComputedStyle <= 152 B`：將 inline `color`/`background_color` 維持 4/5 B，非 legacy 部分拆分外移至 `RareInherited::extended_color` 與 `Backgrounds::extended_background_color` | 表面少 24 B，但同屬性拆在兩處須維護雙型別與同步不變式；且在 Tailwind v4 等大量用 `oklch()` 的網站上，每次寫 `background-color`/`color` 反而被迫 `Arc::make_mut` 複製整包 `Backgrounds`（8 個 `Arc`）或 `RareInherited` | 不如單一 `StyleColor` 乾淨，且對現代網站有反向效能懲罰 |
| **1B-b2** | 全 inline 24 B `CssColor`（`BorderData`、`BoxShadow`、`ComputedStyle` 全直接嵌 `[f32; 4]`） | 非 `color-mix` 免一次 `Arc` 配置，但 `ComputedStyle` 增至 192–200 B（`ArcInner` 208–216 B 跳進 4 條 64 B cache line）且所有群組顏色欄位同步變肥 | 記憶體成本高於 `1B-b1` |
| **1B-c** | 所有顏色在計算期壓成 4 B sRGB `u8`（不保留 `ExtendedColor`） | 改動最小，但 `getComputedStyle` 丟失色空間、`none` 與 out-of-gamut 浮點值，幾乎全部 `color-computed-*.html` 與 `color-interpolation.html` 失敗 | 不符 CSS Color 4 與 Chromium／Gecko／WebKit |

#### 選項 1C：Out-of-gamut 顏色轉 8-bit sRGB 顯示的映射策略（已確認採 **1C-a**）

| 選項 | 做法 | 優缺點與成本 | 與 Chromium 等瀏覽器對照 |
| --- | --- | --- | --- |
| **1C-a（採用）** | 計算值、`color-mix()`、相對顏色、動畫與漸層插值全程保留**未裁切** `f32`/`f64`；僅在最終 `CssColor::to_srgb_u8()`（8-bit sRGB 光柵化與 sRGB canvas bitmap）將 sRGB 通道**直接裁切至 `[0.0, 1.0]`** 後 round 成 `u8` | 實作簡潔（集中於單一函式，未來隨時可換）、零迭代開銷、與 Chrome／Firefox 像素輸出一致；WPT 專測 gamut mapping 的 `canvas-srgb-gamut-mapping.html` 留為預期失敗（與 Chrome 一致） | **Chrome / Blink（Skia）** 與 **Firefox / Gecko** 現行均採計算期不裁切、sRGB 輸出直接裁切 |
| **1C-b** | 轉 8-bit sRGB 時執行 CSS Color 4 §13.2 Oklch 二分搜尋 gamut mapping（`deltaEOK <= 0.02`） | 對極飽和 P3 顏色色相偏移較小，但每個 out-of-gamut 顏色須跑迭代、像素結果反而與 Chrome／Firefox 不一致 | Chrome 與 Firefox 皆未於預設 sRGB 輸出啟用 |

---

### 第 2、3 段設計選項（已確認）

- **選項 2A（漸層非 sRGB `in <color space>` 細分位置）**：
  - **2A-a（採用）**：在 `crates/paint/src/background.rs` 以我方 `f64` 色空間核心統一對非 sRGB（或含 color hint／out-of-gamut／`none`）漸層做自適應分段（誤差門檻對應 sRGB `u8` 精度，並設每段上限防爆量），直接輸出 sRGB stops 給 `GradientShader`；完全涵蓋 `display-p3-linear` 與目標色空間 color hint，不改 `compositor_paint`／`raster`／`vello` fork。
  - **2A-b**：擴充 `compositor_paint::GradientShader` 傳遞 `ColorSpaceTag`/`HueDirection` 給 `peniko::Gradient`（`vello_common::encode_stops` 已內建 `color::gradient(..., 0.01)` 細分），但 `display-p3-linear` 與 color hint 仍須在 `paint` 另寫退路。
- **選項 2B（`color-mix()` 多參數與省略色空間）**：
  - **2B-a（採用）**：直接支援 CSS Color 5 現行語法（2-arg、1-arg／N-arg 與可省略 `<color-interpolation-method>` 預設 `in oklab`），因釘住之 WPT `0f195499` `color-{valid,computed}-color-mix-function.html` 已納入測試。
  - **2B-b**：僅支援舊版 2-arg 必填 `in <space>`（會有數十筆 `.ini` 預期失敗）。
- **選項 3A（`light-dark()` 與 `color-scheme`）**：
  - **3A-a（採用）**：同步新增 `color-scheme` 繼承屬性（置於 `RareInherited`，納入 `MatchedPropertiesCache` 與 `ComputedStyle::hash_inherited_summary`）與內建 Blink `SystemColors::DARK` 預設表，讓 `light-dark()` 與 `SystemColor` 依元素 `used_color_scheme` 切換（`prefers-color-scheme` 仍維持 `light`）。
  - **3A-b**：只解析 `light-dark()` 並永遠取第一個淺色引數（`light-dark-basic.html` 全數失敗，實用性低）。

---

### 關鍵語意與快取不變式（詳見 `details.md`）

1. **Legacy vs Modern 序列化（對齊 CSS Color 4 §15 與 WPT `0f195499`）**：
   - 不含 `none` 的 `rgb()`/`rgba()`/`hsl()`/`hsla()`/`hwb()`／hex／named（legacy origin）：計算值轉 sRGB 並依既定 8-bit 規則序列化為 `rgb(r, g, b)` 或 `rgba(r, g, b, a)`（保留 `rgb(2.5, 3.4, 4.6)` → `rgb(3, 3, 5)`）。
   - 含 `none` 的 `rgb()`/`rgba()`：依 WPT `color-computed-rgb.html` 序列化為 `color(srgb ...)`（如 `rgb(128 none none)` → `color(srgb 0.501961 none none)`）；含 `none` 的 `hsl()`/`hwb()` 依 `color-computed-{hsl,hwb}.html` 保留原函式與 `none`（如 `hsl(none none none)` → `hsl(none none none)`、`hwb(120 none none)` → `hwb(120 none none)`）。
   - `lab()`、`lch()`、`oklab()`、`oklch()`、`color(...)`：指定值與計算值均保留原色空間、未裁切浮點數（僅 `lab`/`lch` `L` 夾 `[0, 100]`、`oklab`/`oklch` `L` 夾 `[0, 1]`、chroma `>= 0`、alpha 夾 `[0, 1]`）、`none` 與 powerless 規則；`alpha == 1` 且非 `none` 省略 `/ 1`；`xyz` 規範化為 `xyz-d65`。
2. **`calc()` 延遲求值與 `MatchedPropertiesCache`**：
   - 若顏色通道內的 `calc()` 含 `em`/`rem` 或 viewport 單位（如 `sign(1em - 10px)`），`ExtendedSpecifiedColor` 保存原始 `Calc` 節點並在 `SpecifiedColor::compute(&ComputeContext)` 求值，同步正確置位 `cx.em_used` 與 `cx.viewport_used`（`style_resolver` 的雙表 MPC partial hit 依此守住正確性，debug build 每次命中皆全量重算比對）。
   - 顏色通道中的 `calc(infinity)`、`calc(-infinity)`、`calc(NaN)` 依 CSS Values 4 規則處理（有界分量夾至上下界、無界分量保留 `infinity`/`-infinity` 或 `NaN` → 0，於第 1 段逐條對照 `color-valid-rgb.html` 與 `color-computed-*.html`）。
3. **兩套 alpha 序列化收斂**：統一檢查 `values::write_rgba` 與 `computed::alpha_to_css`（及 `background.rs::gradient_to_css`），避免 specified／computed／gradient／canvas 各自 drift。
4. **`MatchedPropertiesCache` 與 `color-scheme`**：`color-scheme` 為繼承屬性（`LonghandId::ColorScheme`，`CssPropertyValueSet` 佔 2 個預計算旗標位元），於 `cascade_as` 與 `cascade_inherited_only` Pass 1 先行套用；非繼承屬性讀取 `ComputeContext::used_color_scheme()` 時置位 `color_scheme_used` → `ENTRY_HAS_NON_INHERITED_COLOR_SCHEME`，於 MPC 兩條 partial-hit 路徑與 `same_partial_slot` 守衛，並同步納入 `ComputedStyle::PartialEq`、`hash_inherited_summary`（bit 37）與 `layout::StyleDifference::between`（paint-only）。UA `html.css` 設 `html { color: CanvasText; }`，`-webkit-link`／`-webkit-activelink` 於深色且未經 `<body link>`／`alink` 覆寫時切換至 `SystemColors::DARK`。
5. **Canvas 2D**：`parse_canvas_color` 複用完整 `<color>` parser（`currentcolor` 照舊讀 canvas 行內 `style` 的 `color`，含 `currentcolor` 的 `color-mix()` 與相對顏色保留為 `CanvasColor::Dynamic(StyleColor)`），`serialize_canvas_color` 對 legacy sRGB 維持 `#rrggbb` / `rgba(r, g, b, a)`，對非 legacy 色依 HTML Canvas 規格輸出 CSS Color 4 字串（`color(srgb ...)` / `oklch(...)` 等）。
6. **實作中踩過的規範細節**：完整清單與驗證數據見 `progress.md`，包含 `rec2020` 依 CSSWG #12574 採 display-referred BT.1886 gamma `2.4`、`hwb_to_srgb` `0..100` 比例避免 1-ULP 捨入誤差、`LMS_TO_OKLAB` 精確列和與 `Oklab` 灰階 `1e-12` 清零、`CssColor::interpolate` 零 alpha 保留 premultiplied `0`、作者 `hsl()`/`hwb()` 座標於 `color-mix()`／`from` 保留不提前量化、完整 `xyz`↔`rgb` 與聯合缺失傳遞、CSS Color 4 §4.4 powerless 門檻（含負 `hsl` 飽和度不視為無彩色）與 `rect_to_polar`/`srgb_to_hsl` 歸零、單引數 `color-mix()` bounded `L` clamp、非相對 `hsl(... none ...)` round-trip 不裁切 `s`/`l`、`write_color_number` 避免 `e-` 科學記號、以及 `calc()` 非有限乘數不展開進 `Node::Sum`／同單位除法／`<hue>` 拒絕缺上下文百分比。

### 測試

- **單元與整合測試**：
  - `computed_style`：全部 15 個獨立色空間正反轉換精度（含 D50↔D65 Bradford 適應與 `display-p3-linear`）、missing／analogous／powerless 規則、4 種 hue 插值方法、`size_of::<ComputedStyle>() <= 176`（`ArcInner <= 192`）與 `ComputedColor`/`StyleColor` 預裁切 `srgb` 同步。
  - `css`：所有 Color 4/5 函式解析／拒絕／序列化、`parse_simple_color` debug 交叉比對、`calc()` 含 `infinity`/`NaN`/`em`/`vw`、單色停點與 `in <space>` 漸層、`color-mix()`（1/2/N-arg、權重和 `0%`／`<100%`／`>100%`、巢狀）、relative color channel `calc()`、Canvas 序列化、`Value <= 24`／`Declaration <= 32`／`PropertyValue <= 40`／`SpecifiedPaint <= 16` 編譯期或單元斷言。
  - `style_resolver` & `style`：`oklab` vs `srgb` 動畫插值、`currentcolor` 未解析 `color-mix()`／relative color 跨代繼承與 `::selection` highlight、`color-scheme` 繼承與 `light-dark()`、MPC full＋partial hit（含 `em`/`vw`/`color-scheme` 相依）與 4-thread `FlatTree` 平行等價測試。
  - `paint` / `canvas` / `dom_js`：漸層非 sRGB 分段渲染、Canvas `fillStyle`/`strokeStyle`/`shadowColor`/`addColorStop` 讀寫與 pixel 測試。
- **既有與新增 WPT**：
  - 轉綠並刪減 `tests/wpt/metadata/` 中對應 `.ini`（`css/css-color/`、`css/css-color-adjust/`、`html/canvas/element/fill-and-stroke-styles/`、`css/css-backgrounds/`、`css/fill-stroke/`、`web-animations/animation-model/animation-types/`、`css/css-images/`、`css/css-variables/`、`css/cssom/`、`css/css-animations/`、`html/semantics/forms/the-input-element/color.html`）。
  - 分段匯入上游 `css/css-color/`（`parsing/color-{valid,invalid,computed}-{hsl,hwb,lab,color-function,color-mix-function,relative-color,none,powerless}.html`、`light-dark-*.html` 與代表性 reftest／crashtest）及 `css/css-images/` 漸層插值測項、`css/css-color-adjust/parsing/color-scheme-*.html`。
- **Mutation test 與靜態檢查**：每段配獨立 `stageN-mutants.toml`（完成時記錄結果於 `progress.md` 後刪除）；每段跑 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 全 7 項與 `cargo test --workspace`。

### 分階段

1. **第 1 段（CSS Color 4 色空間核心、`none`／`calc()`、統一 16 B 顏色結構、動畫插值與 Canvas 接軌）**：已確認 **1A-a**、**1B-b1**、**1C-a**；落地自寫 `f64` 色空間核心、統一 16 B `ComputedColor`／`StyleColor`／`SpecifiedColor`（`gfx::Color == 4 B`、`ComputedStyle <= 176 B`）、全部 Color 4 函式（`rgb`/`hsl`/`hwb`/`lab`/`lch`/`oklab`/`oklch`/`color()` 含 `display-p3-linear`）、`none` 與 `calc()`（含 `em`/`vw` 延遲求值）、specified／computed 序列化、預設 `oklab` 顏色動畫插值、Canvas 2D 與 `<input type=color>`；匯入對應 `css/css-color/parsing/` WPT。
2. **第 2 段（漸層 `in <color space>`、`color-mix()` 與未解析 `currentcolor` 混合）**：已確認 **2A-a**、**2B-a**；落地漸層 `in <space> [<hue-method>]`、目標色空間 color hint 內插與單一色停點；落地 `color-mix()`（含 1/2/N-arg、可省略色空間與巢狀）及 `StyleColor` 未解析 `currentcolor` 運算樹（含繼承、used value 解析、`StyleColor::animate` 與 Canvas 2D）；匯入 `color-mix` 與漸層插值 WPT。
3. **第 3 段（相對顏色 `from <color>`、`color-scheme` 與 `light-dark()`）**：已確認 **3A-a**；擴充 `calc::Node` 支援 channel keyword 並落地全部 Color 4 函式的相對顏色語法（含未解析 `currentcolor` 與 Canvas 2D）；新增 `color-scheme` 繼承屬性、內建 `SystemColors::DARK` 預設表與 `light-dark(<color>, <color>)`（含 MPC 相依守衛）；匯入 `relative-color`、`light-dark` 與 `color-scheme` WPT。

## 缺點

- **`ComputedStyle` 略增 24 B（152 → 176 B）與非 legacy 色的一次 `Arc` 配置**：`ArcInner<ComputedStyle>` 由 168 B 變 192 B（仍為 3 條 64 B / 2 條 128 B cache line），macOS 上每份經 MPC 去重後的獨立 style 最多多 16 B；非 legacy 色（如 `oklch()`）首次建立會配置 1 次小型 `Arc`（之後共享）。legacy sRGB 依舊零堆配置。
- **sRGB 8-bit 輸出上限**：`vello_cpu` 仍走 `u8_pipeline` 與 RGBA8 `PixmapMut`，在 P3 螢幕上超出 sRGB 色域的顏色會被裁切顯示（但 DOM／CSSOM 計算值與中間混色精度完全正確）。
- **規範序列化邊界繁多**：CSS Color 4/5 對 legacy vs modern、`none`、powerless、`NaN`/`infinity`、有效位數（6 位）與 Canvas 序列化的規定細碎，須緊貼 WPT `0f195499` 逐項驗證。

## 理由和其他做法

完整盤點與記憶體佈局對照見 `details.md`：

- **為何單獨成一份 RFC 而不綁定獨立 `translate`/`rotate`/`scale`**：顏色屬純值域與色空間問題，幾乎不碰 `layout` 與矩陣合成；拆開能縮小審查與 mutation test 範圍，並與正在進行的 `text`/`layout` 及 worker 工作維持零衝突。
- **為何不直接用 `color 0.3.3` 當內部核心**：雖然它已在 `Cargo.lock` 中，但缺少 WPT 測試的 `display-p3-linear`、內部採 `f32`、`serialize.rs` 尚有未完成項目且無法處理 CSS `calc()`／`from`／`light-dark()`；自寫 ~300 行 `f64` 轉換表更精準且解耦。
- **為何第 3 段把 `color-scheme` 與 `light-dark()` 一起做**：WPT `light-dark-basic.html` 等所有 `light-dark()` 測試都直接以 `color-scheme: light`／`dark` 驗證切換；一併落地也能同步轉綠 `color-scheme-no-interpolation.html`（42 筆）與 `system-color-{compute,support}.html`（39 筆）。

## 先例

- **Chrome / Blink**：`blink::Color`（`f32 × 4` + `ColorSpace` + 4-bit `is_none_`）與 `StyleColor`（`UnresolvedColorMix` / `UnresolvedRelativeColor`）、自管 CSS Color 4 轉換矩陣（含 `display-p3-linear`）、計算期不裁切而 sRGB 輸出直接裁切、非 legacy 動畫／漸層預設 `oklab` 插值、內建淺／深色 `DefaultSystemColor`。
- **Firefox / Stylo**：自管 `AbsoluteColor`（保留色空間、`f32` 與 missing flags）與未解析 `ColorMix`／`RelativeColor`、`oklab` 預設插值、sRGB 輸出裁切。
- **Safari / WebKit**：同支援完整 CSS Color 4/5 與 `light-dark()`／`color-scheme`（部分寬色域輸出採 P3 surface）。

## 已決定的事項

1. **2026-12-06（整體方向接受）**：單獨成一份 RFC 分三段落地 CSS Color 4/5（第 1 段 Color 4 色空間、`none`/`calc()`、預設 `oklab` 插值與 Canvas 2D → 第 2 段漸層 `in <color space>`／單色停點、`color-mix()` 與未解析 `currentcolor` 混合 → 第 3 段相對顏色 `from <color>`、`color-scheme` 與 `light-dark()`），維持 100% 純 safe Rust 且不更動 `vello` fork；wide-gamut `f32_pipeline`、OS 主題連動 `prefers-color-scheme`、`light-dark(<image>, <image>)`、`contrast-color()`、`@color-profile`、CSS Typed OM 顏色物件與 `conic-gradient()` 不在本 RFC 範圍內。
2. **2026-12-06（第 1 段 決定 1A 選 1A-a）**：在 `computed_style` 自寫純 safe Rust `f64` 色空間轉換與插值模組（約 300 行，以 `xyz-d65`/`xyz-d50` Bradford 適應為樞紐、採 CSS Color 4 更新版 D65→Oklab 矩陣，原生涵蓋 `display-p3-linear` 與封閉窮舉 `ColorSpace`）。不選直接依賴 `color 0.3.3` 的 `1A-b`，因該 crate 缺 `display-p3-linear`、全程 `f32` 且以 `linear_srgb` 為樞紐並用舊版 Oklab 矩陣、`serialize.rs` 尚有 TODO、`parse.rs` 缺 CSS `calc()`/`from`/`light-dark()`，且會讓 `css`/`computed_style` 耦合 `vello` 的 `color` 版本。
3. **2026-12-06（第 1 段 決定 1B 選 1B-b1）**：採統一 16 B `ComputedColor`／`StyleColor` inline（`Srgb(Color)` 零配置 ＋ `Extended(Arc<Extended*>)` 內建預裁切 `srgb: Color`），`gfx::Color` 維持 4 B，`ComputedStyle` 上限調為 `<= 176 B`（`ArcInner == 192 B`，不跨 3 條 64 B / 2 條 128 B cache line）；`css::SpecifiedColor` 擴為 16 B，`SpecifiedPaint` 拆 `UrlOnly`/`UrlWithFallback` 維持 `<= 16 B`，`Value <= 24 B`、`Declaration <= 32 B`、`PropertyValue <= 40 B` 全數不變。不選死守 152 B 跨 struct 拆分的 `1B-a`（避免雙型別同步債，且避免 Tailwind v4 `oklch()` 觸發複製 `Backgrounds` 8 個 `Arc`／`RareInherited`）、不選全 inline 24 B 讓 `ArcInner` 跨過 192 B 的 `1B-b2`，亦不選違反 CSS Color 4 計算值規範的 `1B-c`。
4. **2026-12-06（第 1 段 決定 1C 選 1C-a）**：parsing、計算值、`color-mix()`、相對顏色、動畫與漸層插值全程保留未裁切 `f32`/`f64`，僅最終 `CssColor::to_srgb_u8()` 輸出至 8-bit sRGB 時直接將通道裁切至 `[0.0, 1.0]`，對齊 Chrome（Blink／Skia）與 Firefox（Gecko）且零迭代開銷（未來隨時可於單一函式調整）；不選 Oklch 二分搜尋 gamut mapping 的 `1C-b`。
5. **2026-12-07（第 2 段 決定 2A 選 2A-a）**：在 `crates/paint/src/background.rs` 直接以自寫 `f64` `color_space` 核心對非 sRGB（或含 color hint／out-of-gamut／`none`）漸層做自適應遞迴分段（誤差門檻對應 sRGB `u8` 精度並設每段上限；純 legacy sRGB 且無 hint 維持 0 分段直通），輸出 8-bit sRGB stops 給 `GradientShader`。不選擴充 `compositor_paint`／`protocol` 複用 `vello_common::encode_stops` 的 `2A-b`，因底層 `color 0.3.3` 缺 `display-p3-linear` 且使用舊版 `f32` Oklab 矩陣，仍須在 `paint` 另寫退路形成雙套邏輯。
6. **2026-12-07（第 2 段 決定 2B 選 2B-a）**：`color-mix()` 直接支援 CSS Color 5 現行語法（1／2／N 個引數與可省略 `in <color-interpolation-method>` 預設 `in oklab`），以 `Box<[ColorMixItem]>` 置於既有的 `Arc<ExtendedColor>`／`Arc<ExtendedSpecifiedColor>` 內，維持 `StyleColor`/`SpecifiedColor == 16 B`，可靜態解析時直接攤平為 `CssColor`。不選僅支援固定 2-arg 且必填 `in <space>` 的 `2B-b`，避免對釘住的 WPT `0f195499` 留下數十筆預期失敗並於日後重改 AST。
7. **2026-12-07（第 3 段 決定 3A 選 3A-a）**：同步新增 `color-scheme` 繼承屬性（置於 `RareInherited` 維持 `ComputedStyle <= 176 B`，於 cascade Pass 1 先行套用，並納入 `MatchedPropertiesCache` 非繼承相依旗標、`hash_inherited_summary` 與 paint-only `StyleDifference`）與內建 Blink `SystemColors::DARK` 預設表，使 `light-dark(<color>, <color>)` 與 `SystemColor` 依元素 `used_color_scheme` 切換（`prefers-color-scheme` 維持 `light`）。不選永遠取淺色分支的 `3A-b`，因所有 `color-scheme: dark` 頁面與相關 WPT（`light-dark-basic.html`、`color-scheme-no-interpolation.html`、`system-color-*.html`）皆會失敗。

## 待決定

無（整體方向與第 1–3 段所有選項 `1A-a`、`1B-b1`、`1C-a`、`2A-a`、`2B-a`、`3A-a` 均已確認）。

## 之後的可能

- **OS／視窗深淺色主題連動 `prefers-color-scheme`、`<meta name="color-scheme">` 與深色表單控制項 native theme**。
- **Wide-gamut Display P3 渲染管線**（`vello_cpu` `f32_pipeline` 與平台 10-bit／float16 surface）。
- **CSS Images 5 `light-dark(<image>, <image>)` 與 `conic-gradient()`**。
- **`contrast-color()` 與 `color-layers()`**（待規範與 WPT 進一步穩定）。
- **CSS Color HDR（`dynamic-range-limit`）與 `@color-profile`**。
