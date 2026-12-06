# RFC 0166 的進度：CSS Color 4/5

- 開始日期：2026-12-06（平台：macOS Apple Silicon）
- 完成日期：2026-12-07（平台：macOS Apple Silicon，toolchain 依 `rust-toolchain.toml`）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：CSS Color 4 色空間核心、`none`／`calc()`、統一 16 B 顏色結構、動畫插值與 Canvas 接軌（`1A-a`、`1B-b1`、`1C-a`） | 完成 | 2026-12-06 |
| 第 2 段：漸層 `in <color space>`／單色停點、`color-mix()` 與未解析 `currentcolor` 混合（`2A-a`、`2B-a`） | 完成 | 2026-12-07 |
| 第 3 段：相對顏色 `from <color>`、`color-scheme` 與 `light-dark()`（`3A-a`） | 完成 | 2026-12-07 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| 色空間核心與佈局 | 全部 15 個獨立 CSS Color 4 色空間（含 `display-p3-linear`、`xyz`→`xyz-d65`、`rec2020` display-referred gamma `2.4`）`f64` 正反轉換、D50↔D65 Bradford 適應、`hwb_to_srgb` 精確整數百分比、`xyz`↔`rgb` 與完整聯合缺失（all-3、chromaticity、lightness-chroma）傳遞、powerless 門檻與歸零、4 種 hue 插值、未裁切 `f32` 計算值與 `to_srgb_u8()` 裁切、1/2/N 引數 `color-mix()`、單引數 bounded `L` clamp、`RelativeColor`／`RelativeChannelExpr`（17 數學函式 + canonical `Eq`/`Hash`）、`ColorScheme`（`<= 16 B`）、`ComputedStyle <= 176 B`（`ArcInner == 192 B`）、`ComputedColor`/`StyleColor`/`CaretColor == 16 B` | `cargo test -p computed_style -- --quiet`（18 passed） |
| CSS 解析、序列化與 Canvas 2D | 全 CSS Color 4/5 函式解析／拒絕（含 legacy 逗號規則）、`none` 與小數序列化（`write_color_number` 避免 `e-` 科學記號、`hsl(... none ...)` round-trip）、`calc()` 含 `infinity`/`-infinity`/`NaN`/`0 / 0`、非有限乘數不展開進 `Node::Sum`（`Node::Product` 保留括號）、同單位除法、無因次通道關鍵字、`<hue>` 缺上下文百分比拒絕、`em`/`vw` 依賴追蹤、`light-dark()` 雙分支保留與切換、深色 `-webkit-link`／`-webkit-activelink` 預設與 `<body link>` 覆寫、`color-scheme` 語法、`SpecifiedColor == 16 B`／`SpecifiedPaint <= 16 B`／`Value <= 24 B`／`Declaration <= 32 B`／`PropertyValue <= 40 B`、Canvas 2D 解析／`CanvasColor::Dynamic` 與序列化 | `cargo test -p css -- --quiet`（50 passed） |
| 漸層與繪製 | CSS Images 4 `linear-gradient()`／`radial-gradient()`／`repeating-*` `in <color space> [<hue-method> hue]`（前後置解析、末位序列化、預設 `in srgb`/`in oklab`/`shorter hue` 與雙尺寸 `ellipse` 省略、`xyz`→`xyz-d65`）、單色停點純色繪製、目標色空間 color hint、`paint` 端 `f64` 自適應遞迴細分（`SUBDIV_TOL = 0.4/255`、`MAX_SUBDIV_DEPTH = 8`、由下而上共線剪枝、legacy sRGB 0 細分快路徑）與 `::selection`／`text-shadow` 未裁切 `ComputedColor` | `cargo test -p css --lib background::tests -- --quiet` 與 `cargo test -p paint -- --quiet`（10 + 312 passed） |
| Cascade、MPC、動畫與平行 Style | 預設 `oklab` 動畫插值（任一端非 legacy 時含 overshoot `L` clamp；legacy↔legacy 維持 premultiplied sRGB）、Pass 1 `apply_color_scheme` 宣告順序無關、`html { color: CanvasText }` 與暗色 `<a href>` `LinkText` 一致性、`light-dark()` 計算後繼承絕對色、`color-mix()` 與相對顏色含 `currentcolor` 延遲繼承、MPC `em`/`vw`/`color-scheme`（無／有繼承宣告雙路徑）partial-hit 守衛、`caret-color: auto`、`::selection` 繼承，以及三段 4-thread `StylePool` 平行 style 等價（420 元素） | `cargo test -p style -- --quiet`（18 + 627 passed） |
| WPT | 第 1 段納管 16 支、第 2 段納管 30 支、第 3 段納管 16 支（共新納管 **62** 支）；涵蓋 `css/css-color`、`css/css-color-adjust`、`css/css-images`、`css/css-animations`、`css/css-transitions`、`css/css-pseudo`、`css/css-variables`、`css/css-values`、`css/cssom`、`css/css-cascade`、`html/canvas/element/fill-and-stroke-styles`、`web-animations/animation-model/animation-types` 等 | `python3 scripts/test.py wpt --processes 8 css/css-color css/css-color-adjust css/css-images/gradient css/css-animations css/css-pseudo css/css-variables css/css-values html/canvas/element/fill-and-stroke-styles` |

## 做過的檢查

三段皆於 macOS Apple Silicon 上以 `rust-toolchain.toml` 釘住之 toolchain 完成驗證：

- **Mutation test（總計 98 / 98 caught；收尾後已移除 `stage{1,2,3}-mutants.toml`，原文見 git 歷史 `a453c974`、`e32a16a0`、`aeef2a04`）**：
  - 第 1 段（2026-12-06）：首輪 31 / 32 caught（漏掉 legacy 逗號 `hsl()` 無單位 saturation），補上 `hsl(120, 100, 50%)` 後 **32 / 32 caught**（43 s）。
  - 第 2 段（2026-12-07）：首輪 30 / 32 caught（漏掉漸層由下而上共線剪枝與 polar `min_depth = 2` probe），補上 `hsl shorter hue, red, lime`（3 stops）與對稱 out-of-gamut `color(srgb 2 0 0) -> color(srgb -1 0 0)` 後 **32 / 32 caught**（73 s）。
  - 第 3 段（2026-12-07）：首輪 33 / 34 caught（漏掉 `Node::Product` 括號序列化，因 `contains('(')` 被 `lch(`／`calc(` 誤滿足），改為精確比對 `lch(from blue calc(infinity * (49.44 - l)) 0 0)` 後 **34 / 34 caught**（68 s）。
- **實作與測試抓到的主要 bug**：
  - 第 1 段：`hwb_to_srgb` `1.0 - 0.3 - 0.5` 1-ULP 捨入誤差（改以 `0..100` 比例計算）；`LMS_TO_OKLAB` 列和 `1.5e-16` 誤差（微調末項至精確列和 `1.0`／`0.0`）。
  - 第 2 段：`CssColor::interpolate` 零 alpha 誤走 unpremultiplied 平均（改為僅 `MISSING_ALPHA` 未預乘、其餘保留 premul `0`）；`color-mix()` 內作者 `hsl()`/`hwb()` 提早量化為 8-bit `Rgba`（改保留未量化座標）；`srgb_to_hsl` 白點除零放大（新增 `SRGB_ACHROMATIC_EPS = 1e-6`）；`Oklab` 灰階 `1e-17` 雜訊（`from_xyz_d65` 清零 `<= 1e-12 * max(|L|, 1)`）；`radial-gradient(ellipse 50% 40em, ...)` specified 序列化省略預設 `ellipse`（修過 165 筆）；HSL 直線段 probe 1-LSB 偏移（改由下而上共線剪枝達 0 px 差）。
  - 第 3 段：`rec2020` 依 CSSWG #12574 改為 BT.1886 display-referred gamma `2.4`；`calc()` `scale(Node::Sum, k)` 非有限乘數展開導致 `inf - inf = NaN`（限 `k.is_finite()` 並以 `write_factor` 保留括號）、補齊同單位葉節點除法、於 `<hue>` 等無百分比上下文通道拒絕 `contains_percent`；UA `html { color: CanvasText; }` 與深色 `-webkit-link`／`-webkit-activelink` 預設；`xyz`↔`rgb` 與完整聯合缺失傳遞、powerless 門檻（`LAB_ACHROMATIC_EPS = 0.0015`、`OKLAB_ACHROMATIC_EPS = 0.000004`，`abs()` 保留負 `hsl` 飽和度）與 `rect_to_polar`/`srgb_to_hsl` 歸零、單引數 `color-mix()` bounded `L` clamp、非相對 `hsl(... none ...)` 保留未裁切 `s`/`l` round-trip、以及 `write_color_number` 對 `1e-12..1e-4` 輸出一般小數（修過 `color-computed-none.html` 全部 158 筆與 `color-computed-powerless.html` 112 筆）。
- **WPT 累計成果（全部掃描皆達 `Unexpected: 0`）**：
  - 第 1 段：主集合 + 橫掃 661 tests / 11,051 checks（Expected 11,051 / Unexpected 0）；轉綠 **327** 項、刪 **38** 份 `.ini`、精簡 **4** 份、新納管 **16** 支、新增 **7** 份最小 `.ini`（`cqw` 與 `CanvasGradient` 屬性）。
  - 第 2 段：499 tests / 18,842 checks（Expected 18,842 / Unexpected 0）；轉綠 **19** 項、刪 **7** 份 `.ini`、精簡 **1** 份、更新 **3** 份註解、新納管 **30** 支、新增 **4** 份最小 `.ini`（`conic-gradient`、pinned WPT `0f195499` 2 筆白點誤差、`gradient-longer-hue-lch-001.html` `fuzzy: 0-3 / 0-70`）。
  - 第 3 段：1,099 tests / 21,179 checks（20,080 subtests，Expected 21,168 / Skipped 11 / Unexpected 0；首輪亦確認 `css/cssom/`、`css/css-cascade/`、`web-animations/animation-model/animation-types/` 0 回歸）；轉綠 **75** 項（2 test + 73 subtest）、刪 **9** 份 `.ini`、精簡 **1** 份（`system-color-compute.html.ini`）、更新 **1** 份註解（`2d.gradient.relativecolor.html.ini`）、新納管 **16** 支、新增 **2** 份最小 `.ini`（`color-computed-relative-color.html.ini` 1 項 `sibling-index()`；`color-computed-powerless.html.ini` 7 項：5 筆 `f32` `display-p3` 邊界精度 + 2 筆單引數 `color-mix()` 上游負 `L` 與 round-trip 矛盾）。
  - **全 RFC 合計**：新納管 **62** 支 WPT、轉綠 **421** 項既有失敗檢查、刪除 **54** 份已全數通過的 `.ini`。
- **最終格式、Lint、Sanity 與 Workspace 測試（2026-12-07）**：
  - `cargo fmt --check`、`git diff --check`：通過。
  - `cargo clippy --workspace --all-targets -- -D warnings`：0 警告通過。
  - `python3 scripts/sanity.py` 全 7 項（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`）：全數通過（`552 docs follow the mechanical rules`）。
  - `cargo test --workspace --no-fail-fast -- --quiet`：**63 suites：6,364 passed, 1 failed, 1 ignored**；唯一失敗為既有不相關的 `shell` `webdriver::frames_of_another_site_are_worked_in` 時序 flake（單獨重跑通過，2.39 s）。開發期間 `style_resolver` `cascade::tests::merge_hot_from_promotes_reused_entries_and_skips_one_shots` 亦曾出現一次既有 64-set pointer-hash 2-way eviction flake，重跑與完整 workspace 皆通過。
