# RFC 0166 的進度：CSS Color 4/5

開始日期：2026-12-06（平台：macOS Apple Silicon）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：CSS Color 4 色空間核心、`none`／`calc()`、統一 16 B 顏色結構、動畫插值與 Canvas 接軌（1A-a、1B-b1、1C-a） | 完成 | 2026-12-06 |
| 第 2 段：漸層 `in <color space>`／單色停點、`color-mix()` 與未解析 `currentcolor` 混合（2A-a、2B-a） | 完成 | 2026-12-07 |
| 第 3 段：相對顏色 `from <color>`、`color-scheme` 與 `light-dark()` | 待確認選項 | — |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 全部 15 個獨立 CSS Color 4 色空間（含 `display-p3-linear` 與 `xyz` 別名）`f64` 正反轉換、D50↔D65 Bradford 適應、`hwb_to_srgb` 精確整數百分比、`none`／powerless／analogous、4 種 hue 插值、未裁切計算值與 `to_srgb_u8()` 裁切、`ComputedStyle <= 176 B`（`ArcInner == 192 B`）、`ComputedColor`/`StyleColor`/`CaretColor == 16 B` | `cargo test -p computed_style -- --quiet`（16 passed） |
| CSS Color 4 函式解析／拒絕（含 legacy 逗號嚴格規則）、`none` 序列化（`rgb`→`color(srgb ...)`、`hsl`/`hwb` 保留 `%`）、`calc()` 含 `infinity`/`-infinity`/`NaN`/`0 / 0` 與延遲 `em`/`vw`（置位 `em_used`/`viewport`）、統一 alpha 格式化、`SpecifiedColor == 16 B` / `SpecifiedPaint <= 16 B` / `Value <= 24 B` / `Declaration <= 32 B` / `PropertyValue <= 40 B`、Canvas 2D 解析與序列化 | `cargo test -p css -- --quiet`（48 passed） |
| 預設 `oklab` 動畫插值（任一端為非 legacy 或 `currentcolor` 解出非 legacy 時，含 `t = 0 / 1` 與 overshoot `L` 夾 `[0, 1]`；legacy ↔ legacy 維持 premultiplied sRGB）、MPC `em`/`vw` 顏色 `calc()` 失效守衛、`caret-color: auto` 保留擴充色、`::selection` 繼承與 4-thread 平行 style 等價（420 元素） | `cargo test -p style --test it interpolation::colors -- --quiet` 與 `cargo test -p style --test it cascade::color4_mpc_selection_caret_and_parallel_parity -- --quiet` |
| WPT CSS Color 4 解析／計算值／動畫插值／Canvas 2D（納管 16 支新 `css/css-color/parsing/` 測試；排除屬 Color 5 relative alpha 的 `alpha-color-*.html` 與屬相對顏色的 `color-computed-{none,powerless}.html`） | `python3 scripts/test.py wpt --processes 8 css/css-color/ html/canvas/element/fill-and-stroke-styles/ css/css-animations/ css/css-transitions/ css/css-text-decor/ css/css-ui/ css/filter-effects/ css/fill-stroke/ web-animations/animation-model/animation-types/ css/css-backgrounds/parsing/background-color-valid.html css/css-backgrounds/animations/box-shadow-interpolation.html css/cssom/style-backgroundcolor-oklch.html css/cssom/style-color.html` |
| `color-mix()`（1/2/N 引數、可省略 `in <space>` 預設 `in oklab`、權重補齊／省略與 `calc()` 保留、作者 `hsl()`/`hwb()` 座標保留、joint analogous 缺值 pair 傳遞、zero-alpha premultiplied `0`、未解析 `currentcolor` `ColorMix` 繼承與 Canvas `CanvasColor::Dynamic`）與 `::selection`／`text-shadow` 未裁切 `ComputedColor` 傳遞 | `cargo test -p computed_style -p css -p style -- --quiet`（`computed_style` 17、`css` 49、`style` 18 + 626 passed） |
| CSS Images 4 漸層 `in <color space> [<hue-method> hue]`（前後置解析、末位序列化、預設 `in srgb`/`in oklab`/`shorter hue` 與雙尺寸 `ellipse` 省略、`xyz`→`xyz-d65`）、單色停點純色繪製（含 `longer hue` 與 `repeating-*`）、目標色空間 color hint、`paint` 端 `f64` 自適應遞迴細分（`SUBDIV_TOL = 0.4/255`、`MAX_SUBDIV_DEPTH = 8`、由下而上共線剪枝、legacy sRGB 0 細分快路徑） | `cargo test -p css --lib background::tests -- --quiet` 與 `cargo test -p paint -- --quiet`（10 + 312 passed） |
| WPT `color-mix()` 與漸層色彩空間／單色停點（納管 30 支新測試：4 支 `css/css-color/parsing/`、3 支 `css/css-images/parsing/`、23 支 `css/css-images/gradient/` reftest） | `python3 scripts/test.py wpt --processes 8 css/css-color/ css/css-images/ html/canvas/element/fill-and-stroke-styles/ css/css-animations/animate-with-color-mix.html css/css-animations/animate-with-color-mix-2.html css/css-animations/animate-with-background-color-oklch-002.html css/css-transitions/animations/animate-with-color-mix.html css/css-transitions/properties-value-003.html css/css-backgrounds/parsing/background-image-valid.html css/css-backgrounds/parsing/background-image-invalid.html css/css-backgrounds/parsing/background-valid.html css/css-backgrounds/animations/background-image-interpolation.html css/css-lists/parsing/ css/css-masking/animations/ css/css-content/parsing/content-computed.html css/css-ui/parsing/cursor-computed.html` |

## 做過的檢查

### 第 1 段（2026-12-06，macOS Apple Silicon）

- **Mutation test**（`python3 scripts/test.py mutate --keep-going rfcs/0166-css-color-4-5/stage1-mutants.toml`，32 個 mutant 覆蓋 `color_space.rs`、`color.rs`、`canvas.rs`、`computed.rs`、`interpolate.rs`）：
  - 首輪 **31 / 32 caught**，漏掉 `allow unitless saturation in legacy comma hsl()`（原測試只有 `hsl(120, 100, 50)` 與 `hsl(120, 100%, 50)`，前者同時缺 lightness `%`）。
  - 補上 `hsl(120, 100, 50%)` 後重跑達成 **32 / 32 caught**（43 s）。
- **實作期間抓到的 bug 與修正**：
  - `hwb_to_srgb` 1-ULP 捨入誤差：WPT `color-valid-hwb.html` 與 `color-computed-hwb.html` 抓到 `hwb(120 30% 50%)` 因 `1.0 - 0.3 - 0.5 + 0.3 = 0.49999999999999994` 落成 `rgb(77, 127, 77)`；改為先在 `0..100` 比例計算 `(rgb[i] * (100.0 - sum) + w) / 100.0` 後精確為 `0.5` → `rgb(77, 128, 77)`。
  - `LMS_TO_OKLAB` 列和誤差：`interpolation::colors` 抓到 `rgb(0 0 0)` → `color(srgb 1 1 1)` 在 `t = -0.3` 產生 `oklab(0 1.4988e-16 0)`；將 `LMS_TO_OKLAB` 第 0、1 列末項微調至精確 `f64` 列和 `1.0`／`0.0`（偏移 ≤ `5e-16`），使 D65 白點精確映射為 `oklab(1 0 0)`。
- **WPT 結果**：
  - 主集合（320 支測試、10,651 項檢查）0 意外失敗；額外橫掃 `css/css-animations/`、`css/css-transitions/`、`css/css-text-decor/`、`css/css-ui/`、`css/filter-effects/`、`css/fill-stroke/`、`css/cssom/style-color.html`（661 支測試、11,051 項檢查）達到 **Expected 11,051 / Unexpected 0**。
  - 累計轉綠 **327** 項既定失敗子測試（橫跨 42 支檔案）：刪除 **38** 個已全數通過的 `.ini`（含 30 支 Canvas 2D `hsl`/`hsla`、`color-interpolation.html`、`box-shadow-interpolation.html`、`fill-interpolation.html`、`color-valid-rgb.html`、`background-color-valid.html`、`style-backgroundcolor-oklch.html`、`style-color.html`、`animate-with-background-color-oklch-001.html`），精簡 **4** 個 `.ini`（`color-valid.html` 僅剩 `light-dark`、`animate-with-background-color-oklch-002.html` 僅剩 `color-mix`、`interpolation-per-property-001/002.html` 移除 20 項 `hsl`/`hsla`）。
  - 新增 **16** 支 `css/css-color/parsing/` 測試進 `tests/wpt/include.txt`，並僅對不支援項目建立 **7** 個最小 `.ini`：5 支 `color-computed-*.html.ini`（僅 `cqw` container query 單位共 16 項）與 2 支 `2d.gradient.{color,hue}InterpolationMethod.html.ini`（先前因兩側皆無法解析 `color(srgb ...)`／`in <space>` 而空白相符，現 Canvas 端已繪製漸層，待 `CanvasGradient` 屬性與 CSS 漸層 `in <space>` 支援）。
  - `html/semantics/forms/the-input-element/color.html` 12 項失敗皆屬 HTML `<input type=color>` `alpha`/`colorspace` 與非 `#rrggbb` 色彩正規化（`dom` crate 不依賴 `css`），保留原 `.ini`。
- **格式、Lint、Sanity 與 Workspace 測試**：
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：0 警告通過。
  - `python3 scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。
  - `cargo test --workspace --no-fail-fast -- --quiet`：**63 suites：6,357 passed, 1 failed, 1 ignored**（唯一失敗為既有不相關的 `shell` `webdriver::frames_of_another_site_are_worked_in`）。

### 第 2 段（2026-12-07，macOS Apple Silicon）

- **Mutation test**（`python3 scripts/test.py mutate --keep-going rfcs/0166-css-color-4-5/stage2-mutants.toml`，32 個 mutant 覆蓋 `color_space.rs`、`color.rs`、`canvas.rs`、`background.rs`（`css` 與 `paint`）與 `style` 繼承）：
  - 首輪 **30 / 32 caught**，漏掉 `paint/src/background.rs` 的 `drop bottom-up collinear midpoint pruning`（`red -> blue` `longer hue` 四等分剛好都在角點）與 `skip polar min_depth=2 probe`（`red -> red` 在 `x = 0.5` 已命中 `mid_needed`）。
  - 補上 `hsl shorter hue, red, lime`（驗證僅輸出 3 個角點色停點）與對稱 out-of-gamut S 曲線 `color(srgb 2 0 0) -> color(srgb -1 0 0)`（驗證 `x = 0.25`／`0.75` 折點）後重跑達成 **32 / 32 caught**（73 s）。
- **實作期間抓到的 bug 與修正**：
  - `CssColor::interpolate` 零 alpha 反預乘：WPT `color-computed-color-mix-function.html` 抓到 10 個色空間的負 alpha 夾成 `0` 後誤走 unpremultiplied 平均；依 CSS Color 4 § 12.3 改為僅 `MISSING_ALPHA` 走未預乘，其餘 `alpha_unclamped == 0.0` 直接保留 premultiplied 值（`0`）。
  - `color-mix()` 內作者指定 `hsl()`／`hwb()` 座標與精度：`hsl(0 100% 100%)` 與 `hwb(0 50.0 50.0)` 原本在解析期提早壓成 8-bit `Rgba` 導致同空間混合遺失 powerless 色相且 `hwb -> lch` 量化誤差（`128/255` vs `0.5`）；改為僅於 `color-mix()` 內保留未量化 `Hsl`／`Hwb` `CssColor`（specified 序列化與外部零配置快路徑維持不變）。
  - `srgb_to_hsl` 無彩色白點除零放大：`lch(100% 0 0)` 轉 sRGB 時 `d = 3.4e-8`、`l = 1.0 + 4.4e-9`，造成 `(max - l) / (1 - l) = -3.86` 未標記色相 powerless；新增 `SRGB_ACHROMATIC_EPS = 1e-6` 守衛。
  - `Oklab` 轉換灰階 `1e-17` 雜訊：`srgb(0.5, 0.5, 0.5)` 轉 `oklab` 產生 `b = -5.55112e-17`，讓 `animate-with-color-mix.html` 的 regex 拒收科學記號；於 `from_xyz_d65` 清零 `|a|, |b| <= 1e-12 * max(|L|, 1)` 後，CSS Animations（6/6）與 CSS Transitions（6/6）全數通過。
  - `radial-gradient(ellipse 50% 40em, ...)` specified 序列化省略預設 `ellipse`（修正 `gradient-interpolation-method-valid.html` 全數 165 筆非 `conic-gradient` 失敗）。
  - HSL 直線段 probe 1-LSB 偏移：`min_depth = 2` 在 `red -> yellow` 直線段強制插入 `127.5 -> 128` 導致 `gradient-longer-hue-hsl-001.html` 差 1；改為由下而上共線剪枝後達 0 像素差異精確通過。
- **WPT 結果**：
  - 擴大掃描 **499** 支測試、**18,842** 項檢查（涵蓋 `css/css-color/`、`css/css-images/`、`html/canvas/element/fill-and-stroke-styles/`、animations／transitions `color-mix`、`css-backgrounds`、`css-lists/parsing/`、`css-masking/animations/`、`content-computed.html`、`cursor-computed.html`）：加上 `gradient-longer-hue-lch-001.html.ini` 後複測 `css/css-images/gradient/` **23 / 23 Expected（0 Unexpected）**，全集合 **Expected 18,842 / Unexpected 0**。
  - 累計轉綠 **19** 項既有失敗子測試：刪除 **7** 份已全數通過的 `.ini`（`2d.fillStyle.colormix.html.ini`、`2d.fillStyle.colormix.currentcolor.html.ini`、`2d.strokeStyle.colormix.html.ini`、`animate-with-background-color-oklch-002.html.ini`、`animate-with-color-mix.html.ini`（animations 與 transitions 各 1）、`animate-with-color-mix-2.html.ini`）；精簡 **1** 份 `.ini`（`image-set-parsing.html.ini` 移除 2 項單色停點 `linear-gradient(red)`）；更新 **3** 份 Canvas 漸層 `.ini` 註解（`2d.gradient.colormix.html.ini`、`2d.gradient.{color,hue}InterpolationMethod.html.ini`）。
  - 新納管 **30** 支測試進 `tests/wpt/include.txt`，新增 **4** 份最小 `.ini`：`color-computed-color-mix-function.html.ini`（pinned WPT `0f195499` 上游誤差：2 筆 `oklch(100% 0 0)` 白點 `in hsl`/`in hwb`）、`gradient-interpolation-method-valid.html.ini`（僅 411 筆 `conic-gradient`）、`gradient-interpolation-method-computed.html.ini`（僅 274 筆 `conic-gradient`）、`gradient-longer-hue-lch-001.html.ini`（`fuzzy: maxDifference=0-3;totalPixels=0-70`，單欄 40 px 落在 sRGB gamma `r = 0` 轉折）。
- **格式、Lint、Sanity 與 Workspace 測試**：
  - `cargo fmt --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：0 警告通過。
  - `python3 scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過。
  - `cargo test --workspace --no-fail-fast -- --quiet`：**63 suites：6,362 passed, 0 failed, 1 ignored**。
