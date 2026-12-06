# RFC 0166 的進度：CSS Color 4/5

開始日期：2026-12-06（平台：macOS Apple Silicon）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：CSS Color 4 色空間核心、`none`／`calc()`、統一 16 B 顏色結構、動畫插值與 Canvas 接軌（1A-a、1B-b1、1C-a） | 完成 | 2026-12-06 |
| 第 2 段：漸層 `in <color space>`／單色停點、`color-mix()` 與未解析 `currentcolor` 混合 | 待確認選項 | — |
| 第 3 段：相對顏色 `from <color>`、`color-scheme` 與 `light-dark()` | 待確認選項 | — |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 全部 15 個獨立 CSS Color 4 色空間（含 `display-p3-linear` 與 `xyz` 別名）`f64` 正反轉換、D50↔D65 Bradford 適應、`hwb_to_srgb` 精確整數百分比、`none`／powerless／analogous、4 種 hue 插值、未裁切計算值與 `to_srgb_u8()` 裁切、`ComputedStyle <= 176 B`（`ArcInner == 192 B`）、`ComputedColor`/`StyleColor`/`CaretColor == 16 B` | `cargo test -p computed_style -- --quiet`（16 passed） |
| CSS Color 4 函式解析／拒絕（含 legacy 逗號嚴格規則）、`none` 序列化（`rgb`→`color(srgb ...)`、`hsl`/`hwb` 保留 `%`）、`calc()` 含 `infinity`/`-infinity`/`NaN`/`0 / 0` 與延遲 `em`/`vw`（置位 `em_used`/`viewport`）、統一 alpha 格式化、`SpecifiedColor == 16 B` / `SpecifiedPaint <= 16 B` / `Value <= 24 B` / `Declaration <= 32 B` / `PropertyValue <= 40 B`、Canvas 2D 解析與序列化 | `cargo test -p css -- --quiet`（48 passed） |
| 預設 `oklab` 動畫插值（任一端為非 legacy 或 `currentcolor` 解出非 legacy 時，含 `t = 0 / 1` 與 overshoot `L` 夾 `[0, 1]`；legacy ↔ legacy 維持 premultiplied sRGB）、MPC `em`/`vw` 顏色 `calc()` 失效守衛、`caret-color: auto` 保留擴充色、`::selection` 繼承與 4-thread 平行 style 等價（420 元素） | `cargo test -p style --test it interpolation::colors -- --quiet` 與 `cargo test -p style --test it cascade::color4_mpc_selection_caret_and_parallel_parity -- --quiet` |
| WPT CSS Color 4 解析／計算值／動畫插值／Canvas 2D（納管 16 支新 `css/css-color/parsing/` 測試；排除屬 Color 5 relative alpha 的 `alpha-color-*.html` 與屬相對顏色的 `color-computed-{none,powerless}.html`） | `python3 scripts/test.py wpt --processes 8 css/css-color/ html/canvas/element/fill-and-stroke-styles/ css/css-animations/ css/css-transitions/ css/css-text-decor/ css/css-ui/ css/filter-effects/ css/fill-stroke/ web-animations/animation-model/animation-types/ css/css-backgrounds/parsing/background-color-valid.html css/css-backgrounds/animations/box-shadow-interpolation.html css/cssom/style-backgroundcolor-oklch.html css/cssom/style-color.html` |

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
