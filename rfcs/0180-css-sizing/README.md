# RFC 0180：CSS Sizing（Intrinsic／`stretch` 關鍵字、`aspect-ratio` 與 `contain-intrinsic-size`）

- 開始日期：2026-12-09
- 狀態：✅ 已完成：2026-12-09（macOS Apple Silicon；驗收與測試結果見 `progress.md`，剩餘已知限制見 `docs/limitations.md`）
- 細節：無
- 進度：`progress.md`

## 摘要

補齊 CSS Sizing Module Level 3／4 的三大核心能力：

1. **Sizing 關鍵字與前綴相容**：在 `width`、`height`、`min-width`、`min-height`、`max-width`、`max-height`、`flex-basis` 及對應邏輯屬性（`inline-size`、`block-size`、`min-inline-size`、`min-block-size`、`max-inline-size`、`max-block-size`）完整支援 `min-content`、`max-content`、`fit-content`、`fit-content(<length-percentage [0,∞]>)`、`stretch`，並比照 Chromium `main` 於 specified value 保留 `-webkit-min-content`、`-webkit-max-content`、`-webkit-fit-content`、`-webkit-fill-available`（computed value 與 layout 統一為標準值）。
2. **`aspect-ratio`**：支援 `auto || <ratio>` 解析／計算／對數空間插值、HTML replaced 元素 presentational hint 與 block／flex／grid／abspos／inline／replaced／table 排版整合。
3. **`contain-intrinsic-size`**：支援 `contain-intrinsic-width`、`contain-intrinsic-height`、`contain-intrinsic-inline-size`、`contain-intrinsic-block-size` 與 `contain-intrinsic-size` shorthand 的解析／計算／插值，並接入 `crates/layout` 既有的 `contain: size`／`inline-size` 管線。

前置步驟（第 0 步）先將 `../third_party/taffy` fork（`wusyong/taffy` `machopo` 分支）自上游 `4aca4f4933`（2026-11-06）升級至 `6d53ad8f15`（2026-12-08，含 `v0.16.0`／`v0.16.1` 及 `#1447` `leaf.rs` `aspect-ratio`、`#1454`/`#1458` flex `stretch` 修正），再僅針對上游尚未具備之兩處補上最小、可送上游的 patch。全程維持純 safe Rust（零新增 `unsafe`）、零新增 `GcObject` 型別、守住 `ComputedStyle <= 176 B` 與 `Value <= 24 B`，且不碰觸 `crates/dom_api/src/interfaces.rs`、`crates/dom_js`、`crates/net`、`crates/browser` 與 `crates/dom/src/image.rs`（與 [RFC 0179](../0179-xmlhttprequest-and-img-crossorigin/README.md) 維持零程式碼衝突）。

## 動機

1. **真實網頁與現代 RWD 排版缺口**：
   - `aspect-ratio` 是現代卡片、影片容器與響應式圖片防 CLS 的基本屬性。
   - `fit-content(<length-percentage>)`、`stretch`（含 `-webkit-fill-available`）以及 `min-*`/`max-*` 上的 `min-content`／`max-content`／`fit-content`／`stretch` 廣泛用於現代 CSS 佈局與元件庫。
   - `contain-intrinsic-size` 是 `contain: size`／`inline-size` 避免容器塌陷為 `0` 的標準配套屬性。
2. **底層基礎已高度就緒**：
   - `../third_party/taffy` 的 `Dimension` 與 `sizing_keyword.rs` 已實作 `min-content`、`max-content`、`fit-content`、`fit-content(px | % | calc)` 與 `stretch`，並已接上 `block.rs`、`flexbox.rs`、`grid/` 與 `oof.rs`；machopo 的 [crates/css/src/properties.rs](../../crates/css/src/properties.rs) 僅尚未解析 `stretch` 與 `fit-content(<length-percentage>)`。
   - `../third_party/taffy` 升級至上游 `6d53ad8f15`（2026-12-08）即可直接取得 `#1447`（統一 `leaf.rs` `aspect-ratio` 計算）與 `#1454`/`#1458`/`#1459`（flex `stretch` 與 `aspect-ratio` 修正），無需重造輪子；[Cargo.toml](../../Cargo.toml) 已關閉 `taffy` 預設 feature（未啟用 `parse`），不會拉入 `cssparser 0.38`，且 `rustc-hash` 已在 workspace 內。
   - `contain: size`／`inline-size` 已完全在 [crates/layout/src/lib.rs](../../crates/layout/src/lib.rs) 與 [crates/layout/src/replaced.rs](../../crates/layout/src/replaced.rs) 實作，不經 `taffy`。
3. **既有 WPT 缺口集中**：
   - `tests/wpt/metadata/css/css-sizing/parsing/` 中的 `width-valid.html.ini`、`height-valid.html.ini` 僅差 `fit-content(<length-percentage>)`；`min-width-valid.html.ini`、`min-height-valid.html.ini`、`max-width-valid.html.ini`、`max-height-valid.html.ini` 僅差 `min-content`、`max-content` 與 `fit-content(<length-percentage>)`。
   - `tests/wpt/metadata/css/css-sizing/animation/` 中的 `width-interpolation.html.ini`、`height-interpolation.html.ini` 僅差 `stretch`；`min-*-interpolation.html.ini`、`max-*-interpolation.html.ini` 僅差上述關鍵字；`aspect-ratio-interpolation.html.ini` 與 `contain-intrinsic-size-interpolation.html.ini` 全數卡在缺屬性本身。
   - 上游 `../third_party/wpt/css/css-sizing/` 另涵蓋 `stretch/`（含 `stretch-alias-*-001.tentative.html` 使用 `-webkit-fill-available`）、`aspect-ratio/`、`contain-intrinsic-size/` 與 `parsing/` 尚待納管與收斂的大量測試。

**目標**：

- 完成 `wusyong/taffy` fork 升級至上游 `6d53ad8f15`（2026-12-08）並匯出 `patches/taffy/`，維持 `taffy` 自身與 machopo 測試全綠。
- 分三段落地 sizing 關鍵字（含 `-webkit-*` specified 保留）、`aspect-ratio` 與 `contain-intrinsic-size`，並保持 `ComputedStyle <= 176 B`、`Value <= 24 B`、`Declaration <= 32 B`、`PropertyValue <= 40 B`、零新增 `unsafe`、零新增 `GcObject`。
- 納管並收斂 `css/css-sizing/` 相關 WPT、補齊 `about:demo`／情境測試與 mutation test，更新 `docs/limitations.md`。

**不在範圍內**：

- **`content-visibility`**：另開獨立 RFC。
- **實驗性 `responsive-iframe/`**。
- **CSS Paged Media `size` shorthand**（`@page` 用）。
- **Web Animations `composite: add`／`animation-composition`**（`css/css-sizing/animation/*-composition.html` 的非 keyword 失敗）。
- **`writing-mode` 直書**：邏輯屬性沿用既有 `horizontal-tb` 映射規則。
- **`-moz-available` 等 Gecko 專屬前綴**。

**要解決的 `docs/limitations.md` 限制**：

- 「Style」支援的 property 條目：移除 `min-*`／`max-*` 沒有 `min-content`/`max-content`/`fit-content`，以及沒有 `stretch`、`fit-content(<長度>)` 與 `-webkit-*` sizing 寫法的限制。
- 「Layout」`contain` 條目：移除沒有 `contain-intrinsic-size` 與 `aspect-ratio` 的限制（保留尚無 `content-visibility`／`container-type` 及 `auto <length>` last-remembered size 的實際邊界）。
- 「圖片」`loading=lazy` `sizes="auto"` 與 `replaced` 尺寸條目：依第 2 段實作結果更新 `aspect-ratio` 相關敘述。
- 「Layout」float／flex／grid 條目：若第 0 步升級 `taffy` 解決了部分已知項目，一併核對並移除已不成立的限制。

## 設計概要

- **第 0 步（前置：`taffy` fork 升級）**：在 `../third_party/taffy` 舊頂端打 tag `machopo-2026-12-09`，將 `machopo` 分支 rebase 至上游 `DioxusLabs/taffy` `main`（`6d53ad8f15`，2026-12-08），保留既有單一功能 patch（[0001-Don-t-measure-the-items-heights-for-the-width-of-a-s.patch](../../patches/taffy/0001-Don-t-measure-the-items-heights-for-the-width-of-a-s.patch)）與末筆 `README.machopo.md` commit；適配上游 `#1400` 61-bit `CalcHandle` 至 [crates/layout/src/calc.rs](../../crates/layout/src/calc.rs)；更新 [third_party.toml](../../third_party.toml) 與 `Cargo.lock`（`taffy` `0.15.0 → 0.16.1`）。
- **第 1 段（Sizing 關鍵字與 `-webkit-*` 相容，已定案：`3A`、`4C`）**：
  - `width`、`height`、`min-width`、`min-height`、`flex-basis` 共用擴充後的 `computed_style::Size`；`max-width`、`max-height` 使用獨立 `Copy` enum `computed_style::MaxSize`（`None` 取代 `Auto`）。
  - `css::SizeValue` 保留 4 個 `-webkit-*` 前綴 variant（specified value 序列化原樣），`compute()` 統一轉成標準 `Size`／`MaxSize`（computed value 與 layout 100% 等同標準關鍵字）。
  - `../third_party/taffy` 新增 **Patch 1**：將 `Style`／`CoreStyle` 的 `min_size` 與 `max_size` 由 `Size<LengthPercentageAuto>` 改為 `Size<Dimension>`（同為 64-bit `CompactLength`，0 byte 膨脹），並在 `src/compute/` 重用既有 `resolve_sizing_keyword` 解析關鍵字。
- **第 2 段（`aspect-ratio`，已定案：`5A`、`6A`、`7A`）**：
  - 實作扁平 12 B `Copy` `computed_style::AspectRatio`、`RareNonInherited` 儲存、`f64` 對數空間插值、HTML presentational hint（`<img>`、`<input type="image">`、`<canvas>` 的 `width`／`height` 屬性）與 `crates/layout`（含 `replaced.rs` 與 `table.rs`）整合。
  - `../third_party/taffy` 新增 **Patch 2**（commit `f5fd06c9`，`HEAD` `6f90b06e5583`）：補齊 `box-sizing` `content-box` 換算、`auto <ratio>` 強制 content box、shrink-to-fit 寬度比例轉移與 CSS Sizing 4 §4.3 自動內容最小高度。
- **第 3 段（`contain-intrinsic-size`，已定案：`8A`）**：
  - 實作 `computed_style::ContainIntrinsicSize`、`contain-intrinsic-{width,height,inline-size,block-size}`、shorthand `contain-intrinsic-size`、線性插值與 `crates/layout` `contain: size`／`inline-size` 排版整合（`auto <length>`／`auto none` 在無 `content-visibility` 下依規範退回 `<length>`／`none`；零 `taffy` 改動）。

## 詳細設計

### 0. 前置步驟：`../third_party/taffy` 升級至 `6d53ad8f15`（決定 `2C`）

- 依 `../third_party/taffy/README.machopo.md`「Updating」流程執行：
  1. 在 `../third_party/taffy` 舊頂端 `0de7a64fed` 打 tag `machopo-2026-12-09`。
  2. 抓取上游 `https://github.com/DioxusLabs/taffy` `main`（`6d53ad8f15`，2026-12-08）並 rebase `machopo` 分支（保留既有 column flex 寬度快路徑 patch，重新格式化以符合上游 Edition 2024 rustfmt；`README.machopo.md` 維持最後一個獨立 commit）。
  3. 跑 `cargo test`（`taffy` 自身測試），更新 `third_party.toml` 的 `rev` 與 `upstream_rev`，用 `python3 scripts/ci.py patches taffy` 重新匯出 `patches/taffy/`。
  4. 在 machopo 適配 `CalcHandle`（[crates/layout/src/calc.rs](../../crates/layout/src/calc.rs) 與 [crates/layout/src/lib.rs](../../crates/layout/src/lib.rs) 中 `calc` callback）與 `Cache::get(&self)` 等 API 差異；執行 `cargo update -p taffy`（僅更新 `Cargo.lock` 內 `taffy` `0.15.0 → 0.16.1` 與既有 `rustc-hash` 依賴）。
  5. 驗證受影響的既有 WPT（`css/CSS2/floats`、`css/css-flexbox`、`css/css-grid`、`css/css-sizing`），收斂因上游修正意外轉綠的 `.ini`；push 時**先 push `wusyong/taffy`（含 tag），再 push machopo**。

### 1. 第 1 段：Sizing 關鍵字與 `min_size`/`max_size`（決定 `2C`、`3A`、`4C`）

#### 1.1 `computed_style` 型別（決定 `3A`）

- **檔案**：[crates/computed_style/src/lib.rs](../../crates/computed_style/src/lib.rs)。
- 擴充 `Size`（維持扁平 `Copy` enum，與既有 `LengthPercentage` 共用 tag，零 heap 配置）：
  - `Auto`
  - `LengthPercentage(LengthPercentage)`
  - `MinContent`
  - `MaxContent`
  - `FitContent`
  - `FitContentLimit(LengthPercentage)`（對應 `fit-content(<length-percentage [0,∞]>)`）
  - `Stretch`
- 新增 `MaxSize`（獨立扁平 `Copy` enum，編譯期禁止 `max-*` 出現 `Auto` 或 `width`/`min-*` 出現 `None`）：
  - `None`
  - `LengthPercentage(LengthPercentage)`
  - `MinContent`
  - `MaxContent`
  - `FitContent`
  - `FitContentLimit(LengthPercentage)`
  - `Stretch`
- `BoxData`：
  - `width: Size`、`height: Size`（初值 `Size::Auto`）
  - `min_width: Size`、`min_height: Size`（初值 `Size::Auto`）
  - `max_width: MaxSize`、`max_height: MaxSize`（初值 `MaxSize::None`）
  - `FlexData::flex_basis: FlexBasis` 沿用 `FlexBasis::Content | FlexBasis::Size(Size)`。
  - `margin`、`inset` 維持 `LengthPercentageOrAuto`，不受影響。
- 確認既有大小斷言：`size_of::<ComputedStyle>() <= 176`。

#### 1.2 `css` 解析、序列化、計算與插值（決定 `3A`、`4C`）

- **檔案**：[crates/css/src/properties.rs](../../crates/css/src/properties.rs)、[crates/css/src/serialize.rs](../../crates/css/src/serialize.rs)、[crates/css/src/computed.rs](../../crates/css/src/computed.rs)、[crates/css/src/interpolate.rs](../../crates/css/src/interpolate.rs)、[crates/css/src/property_set.rs](../../crates/css/src/property_set.rs)。
- `SizeValue` 與 `Value::FitContentLimit(LengthPercentage)`（扁平 variant，不加 `Box`，嚴格守住 `size_of::<Value>() <= 24`、`Declaration <= 32`、`PropertyValue <= 40`）：
  - `Auto`、`None`（僅 `max-*` 合法）、`LengthPercentage(LengthPercentage)`、`MinContent`、`MaxContent`、`FitContent`、`FitContentLimit(LengthPercentage)`、`Stretch`、`Content`（僅 `flex-basis` 合法）。
  - 4 個前綴 unit variant（決定 `4C`）：`WebkitMinContent`、`WebkitMaxContent`、`WebkitFitContent`、`WebkitFillAvailable`。
- 解析規則：
  - `width`、`height`、`min-width`、`min-height`（及對應邏輯屬性 `inline-size`、`block-size`、`min-inline-size`、`min-block-size`）：允許 `auto`、拒絕 `none` 與 `content`。
  - `max-width`、`max-height`（及 `max-inline-size`、`max-block-size`）：允許 `none`、拒絕 `auto` 與 `content`。
  - `flex-basis`：允許 `auto` 與 `content`、拒絕 `none`（依 CSS Flexbox 1 `content | <'width'>` 一併支援 `stretch`、`fit-content(<lp>)` 與 `-webkit-*`）。
  - `fit-content(<length-percentage [0,∞]>)`：使用 `input.expect_function_matching("fit-content")` + `LengthPercentage::parse(nested, false)`，拒絕負數長度／百分比、空白引數或多餘 token；計算時 `calc()` 負值依 `non_negative` clamp 至 `0px`。
- 序列化規則（比照 Chromium `main`）：
  - Specified value（[crates/css/src/serialize.rs](../../crates/css/src/serialize.rs)）：`Webkit*` 保留原前綴字串（`"-webkit-min-content"`、`"-webkit-max-content"`、`"-webkit-fit-content"`、`"-webkit-fill-available"`）；`FitContentLimit(v)` 輸出 `"fit-content(" + v + ")"`。
  - Computed value（[crates/css/src/computed.rs](../../crates/css/src/computed.rs)）：`compute()` 將 `Webkit*` 轉為對應標準 `Size`／`MaxSize`，`getComputedStyle()` 輸出 `"min-content"`、`"max-content"`、`"fit-content"`、`"stretch"`、`"fit-content(<computed-lp>)"`；`Size::Auto` 輸出 `"auto"`，`MaxSize::None` 輸出 `"none"`。
- 動畫插值（[crates/css/src/interpolate.rs](../../crates/css/src/interpolate.rs)）：
  - `LengthPercentage` ↔ `LengthPercentage` 維持既有 `ByComputedValue` 數值插值（clamp `>= 0`）。
  - 關鍵字之間或關鍵字與 `LengthPercentage` 之間採離散切換（支援 `transition-behavior: allow-discrete`，使 `width`/`height`/`min-*`/`max-*` 的 `*-interpolation.html` 轉綠）；`FitContentLimit` ↔ `FitContentLimit` 依 WPT／Chrome 152 規則處理（核對 `css/css-sizing/animation/` 預期）。
  - `style_group` 與 `diff_groups` 維持對應 `BoxData`（與 `FlexData`），不漏比對。
- `StyleDifference::between`（[crates/layout/src/lib.rs](../../crates/layout/src/lib.rs)）：`BoxData` 變更觸發 layout，沿用窮舉解構與 `Arc::ptr_eq` 短路。
- `MatchedPropertiesCache`（`style_resolver`）：`fit-content(0.5em)`／`fit-content(2vw)` 須正確納入既有非繼承 `em` 與 viewport 單位相依追蹤，確保 partial hit 交叉檢查通過。

#### 1.3 `taffy` Patch 1 與 `crates/layout` 整合（決定 `2C`）

- **`../third_party/taffy` Patch 1**（標記 `machopo:`，單一 commit，附 `taffy` 單元測試，守住 MSRV 1.85）：
  - `src/style/mod.rs`：`Style::{min_size, max_size}` 與 `CoreStyle::{min_size, max_size}` 由 `Size<LengthPercentageAuto>` 改為 `Size<Dimension>`（同為 64-bit `CompactLength`）。
  - `src/compute/`（`block.rs`、`flexbox.rs`、`grid/`、`oof.rs`、`leaf.rs`、`mod.rs` 的 `.min_size()`／`.max_size()` 呼叫點）：重用 `common::sizing_keyword::resolve_sizing_keyword` 解析關鍵字；非關鍵字維持原快路徑不觸發額外量測；注意 block auto-margin 置中、flex base size／hypothetical main size／cross stretch clamping、grid item contribution 與 alignment、oof inset-stretched size 的 clamping 順序。
- **`crates/layout`**：
  - [crates/layout/src/lib.rs](../../crates/layout/src/lib.rs) 的 `taffy_style()` 將 `Size` 與 `MaxSize` 透過共用 helper 轉成 `taffy::Dimension`（含 `Dimension::fit_content_px`、`Dimension::fit_content_percent`、`Dimension::fit_content_calc`、`Dimension::stretch`）。
  - 檢查 `compute_inline` 的 `sized_by_content` 條件（對齊 `docs/architecture.md`「快取和增量」指引：`FitContentLimit` 與 `Stretch` 須正確決定斷行寬度，避免 `lines_broken_for_fragments` 重斷）與 `fit_content_width`（flex／grid shrink-to-fit）。
  - 檢查 [crates/layout/src/replaced.rs](../../crates/layout/src/replaced.rs) 與 [crates/layout/src/table.rs](../../crates/layout/src/table.rs) 對 `Size`／`MaxSize` 新 variant 的處理（`stretch` 在 block／flex／grid replaced 與 table 的行為、`min-content`/`max-content`/`fit-content(<lp>)` 在 replaced 與 table 的解析）。

### 2. 第 2 段：`aspect-ratio`（決定 `5A`、`6A`、`7A`）

- 12 B 扁平 `Copy` enum `computed_style::AspectRatio { Auto, Ratio(f32, f32), AutoAndRatio(f32, f32) }` 存於 `RareNonInherited` 與 `css::Value`，`LonghandId::AspectRatio` 語法為 `auto || <ratio>`（沿用 `parse_number_at_least(input, 0.0)`；`NaN`／`-0.0` 正規化為 `0.0`；退化比例保留於 specified／computed value 且 `layout_ratio()` 回 `None`；序列化固定 `auto` 排前並輸出 `w / h`，溢出正無窮大字面值寫 `calc(infinity)`）。
- 動畫插值：兩端皆為非退化 `<ratio>`（且同有或同無 `auto`）時依 CSS Values 4 在 `f64` 對數空間計算 `exp(lerp(ln(a), ln(b), p))` 並存為 `(width, 1.0)`；其餘走離散／`allow-discrete`。
- HTML presentational hint（[crates/style_resolver/src/hints.rs](../../crates/style_resolver/src/hints.rs)）：`<img>` 與 `<input type="image">`（`type` ASCII 不分大小寫）採 HTML dimension 規則（排除 `%`）映射 `aspect-ratio: auto <w> / <h>`；`<canvas>` 採 HTML non-negative integer 規則映射且維持不映射 CSS `width`／`height`；`<iframe>` 依規範不映射；`<video>` 與 `<picture>` 的 `<source>` 留待後續。
- `../third_party/taffy` **Patch 2**（commit `f5fd06c9`）：於 `src/geometry.rs` 新增 `Size::maybe_apply_aspect_ratio_in_box`、`src/style/mod.rs` 新增 `aspect_ratio_uses_content_box`（實作 CSS Sizing 4 §4.1 `auto <ratio>` 強制套用於 content box）、`src/compute/common/mod.rs` 新增 `aspect_ratio_box_adjustment` 與 `applies_aspect_ratio_auto_min_height`（CSS Sizing 4 §4.3，`height: auto`、`min-height: auto`、非 replaced、且 `overflow.y` 非 scroll container〔`visible`／`clip` 皆套用〕時不小於內容高度），串接至 `block.rs`、`leaf.rs`、`oof.rs`（含 shrink-to-fit 寬度比例轉移）。註：原決議簡記 helper 放 `src/util/resolve.rs`，實作時直接放於型別所屬的 `src/geometry.rs` 與 `src/compute/common/mod.rs` 更貼近上游結構。
- `crates/layout`：`rare_layout_equal` 納入 `aspect_ratio`；`taffy_style()` 轉傳 `aspect_ratio`（排除 internal table box）與 `aspect_ratio_uses_content_box`；`fit_content_width()` 避開已知高度且具比例的框；[crates/layout/src/replaced.rs](../../crates/layout/src/replaced.rs) 與 `replaced_taffy_style()` 以 `effective_ratio()` 處理 containment 抑制自然比例、`box-sizing: border-box`（僅獨立 `<ratio>` 套用）與 auto-auto 顯式 `<ratio>` 寬高轉移；[crates/layout/src/table.rs](../../crates/layout/src/table.rs) 支援由高推寬與 `grid_min_height` 比例下限。

### 3. 第 3 段：`contain-intrinsic-size`（決定 `8A`）

- 8 B 扁平 `Copy` enum `computed_style::ContainIntrinsicSize { None, AutoNone, Length(f32), AutoLength(f32) }` 存於 `RareNonInherited`（`contain_intrinsic_width`、`contain_intrinsic_height`）；specified value 拆成 `Value::ContainIntrinsicNone(bool)`、`Value::ContainIntrinsicLength(Length)`、`Value::ContainIntrinsicAutoLength(Length)` 三個扁平 variant，免 `Box` 並守住 `Value <= 24 B`（若包成單一 nested enum 會使 `Value` 膨脹至 32 B）。
- 新增 4 個非繼承 longhand（`contain-intrinsic-width`、`contain-intrinsic-height`、邏輯 `contain-intrinsic-inline-size`、`contain-intrinsic-block-size`，併入 `logical_group()` 與 `all` shorthand 展開）與 shorthand `Shorthand::ContainIntrinsicSize`（展開為 `[ContainIntrinsicWidth, ContainIntrinsicHeight]`，相同時簡寫為 1 組）。
- 語法：`auto? [ none | <length [0,∞]> ]`（重用 `Length::parse(input, false)` 與 `Length::to_px`，拒絕負數、百分比與尾端 `auto`）。
- 動畫插值：兩端同為 `Length` 或同為 `AutoLength` 時線性插值並經 `clamp_px` 裁切至 `[0, MAX_CSS_LENGTH]`（消除 `-0.0`）；其餘走離散／`allow-discrete`。
- `crates/layout`：接入 [crates/layout/src/lib.rs](../../crates/layout/src/lib.rs) 的 `Contain::INLINE_SIZE`／`Contain::SIZE`（`contained_size` 同時處理 `max` 與 `min` clamp 及 padding/border 下限；grid 具明確 `contain-intrinsic-height` 且無 `aspect-ratio` 時事前寫入 `inputs.known_dimensions.height` 供 `fr` 與 `auto-fit` 軌道分配；高度非零時清除 `margins_can_collapse_through` 以避免外層 `max-content` 容器塌陷）及 [crates/layout/src/replaced.rs](../../crates/layout/src/replaced.rs) 的 `contained_natural_size()`（不合成 natural `aspect-ratio`）；因尚未實作 `content-visibility`，依 CSS Sizing 4 §5.2 `auto <length>`／`auto none` 在 layout 一律退回 `<length>`／`none`；**零 `taffy` 改動**。
- 示範與情境：於 [resources/demo.html](../../resources/demo.html) 加入 CSS Sizing 互動區塊（`width: stretch`、`fit-content(180px)`、`aspect-ratio` 與 `contain: size` + `contain-intrinsic-size`），並新增 [tests/scenarios/css-sizing.txt](../../tests/scenarios/css-sizing.txt)（同步更新 [tests/scenarios/demo-script.txt](../../tests/scenarios/demo-script.txt) 的按鈕清單）。

### 測試

- **`taffy` fork 測試**：於 `../third_party/taffy` 執行 `cargo test`（含 Patch 1、Patch 2 新增的專屬單元／layout 測試）與 `python3 scripts/ci.py third-party`。
- **Crate 單元與整合測試**：`css`（解析、合法／非法值、`-webkit-*` specified 保留與 computed 正規化、邏輯屬性、`all` shorthand、結構體大小斷言、插值與 `allow-discrete`）、`style_resolver`（MPC partial hit 含 `em`/`vw` 與 debug 交叉檢查）、`layout`（block／flex／grid／abspos／inline／replaced／table、`lines_broken_for_fragments`、增量 layout 交叉檢查）。
- **WPT（`--processes 4`）**：
  - 複驗並收斂 `css/css-sizing/parsing/`、`css/css-sizing/animation/`、`css/css-sizing/stretch/`、`css/css-sizing/aspect-ratio/`、`css/css-sizing/contain-intrinsic-size/` 與相關既納管目錄（`css/CSS2/floats`、`css/css-flexbox`、`css/css-grid`、`css/css-tables`），依實測結果分批納管至 `tests/wpt/include.txt` 與移除已轉綠 `.ini`。
- **情境與 `about:demo`**：新增 CSS Sizing 示範區塊（`aspect-ratio`、`fit-content()`／`stretch`、`contain-intrinsic-size`）與對應情境測試，於 windowless 執行並檢視截圖（視需要於使用者要求時跑 `--window` 真視窗）。
- **Mutation test**：每段皆撰寫專屬 TOML spec 驗證關鍵分支並全數歸檔於 `progress.md`，RFC 收尾時刪除工作用 TOML。
- **靜態與全量檢查**：`cargo fmt --check`（不帶 `--all`）、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace --no-fail-fast`、`scripts/sanity.py` 全 7 項、LF 換行檢查。

### 分階段

0. **第 0 步（前置）：升級 `../third_party/taffy` fork 至上游 `6d53ad8f15`（2026-12-08）**
   - 打舊 tag `machopo-2026-12-09`、rebase、匯出 `patches/taffy/`、適配 `CalcHandle`、驗證 `taffy` 與受影響 WPT `.ini`。
1. **第 1 段：Sizing 關鍵字（`min-content`、`max-content`、`fit-content`、`fit-content(<lp>)`、`stretch` 與 `-webkit-*`）**
   - `taffy` Patch 1（`min_size`/`max_size` 支援 `Dimension` + `resolve_sizing_keyword`）＋ `computed_style`（`Size`／`MaxSize`）＋ `css`（解析／序列化／計算／插值）＋ `layout` 整合＋ `parsing/`／`animation/`／`stretch/` WPT 收斂與納管＋ mutation test。
2. **第 2 段：`aspect-ratio`**
   - 開工前確認細部選項（退化比例、`auto <ratio>` 序列化、HTML presentational hint 元素範圍、table／flex／grid 邊角）→ `taffy` Patch 2（`block.rs` `content-box` 換算與 §4.3 自動最小高度）＋ `css`/`computed_style`/`style_resolver`/`layout` 實作＋ `aspect-ratio/` WPT 納管＋ mutation test。
3. **第 3 段：`contain-intrinsic-size` 與收尾**
   - 開工前確認細部選項（`auto <length>` last-remembered size 處理方式、shorthand 與 logical mapping）→ 純 machopo 實作（零 `taffy` 改動）＋ `contain-intrinsic-size/` WPT 納管＋ `about:demo` 與情境測試＋ mutation test＋ 文件收尾。

## 缺點

- **修改 `wusyong/taffy` fork 並更動 `CoreStyle::{min_size, max_size}` 簽章**：每次更新 `taffy` 須先 push fork 再 push machopo，且另一台裝置同步後須由 `ci.py third-party` 拉取新 rev；日後再度升級上游 `taffy` 時，需 rebase Patch 1 與 Patch 2（若上游合入即可直接移除）。
- **`Cargo.lock` 的 `taffy` 版號升為 `0.16.1`**：第 0 步升級上游會更新 `Cargo.lock` 該筆紀錄，並可能讓既有的 float／flex／grid WPT 意外轉綠而需順手更新 `.ini`。
- **`contain-intrinsic-size: auto <length>` 搭配 `content-visibility: auto` 的測試仍需待 `content-visibility` RFC**：本 RFC 不實作 `content-visibility`，相關 WPT 會以 `.ini` 標明原因。

## 理由和其他做法

- **為何選 `1A`（單份 3 段式 RFC）而非 `1B` 或 `1C`？**
  - 三個子功能同屬 `css/css-sizing/` 且共用 `BoxData`／`RareNonInherited`、`taffy` 升級基礎與 WPT 驗證工作流；`1B` 會遺漏已有 `contain: size` 底座支援的 `contain-intrinsic-size`；`1C` 則徒增 3 份 RFC 文件與多次 `cargo clean` 冷編譯成本。
- **為何選 `2C`（先升級 `taffy` 至 `6d53ad8f15` 再補 2 個最小 patch）而非 `2A`、`2C-min` 或 `2B`？**
  - 2026-12-09 實查上游 `DioxusLabs/taffy` `main` 確認已合入 `#1447`（`leaf.rs` `aspect-ratio`）、`#1454`/`#1458`/`#1459`（flex `stretch` 與 `aspect-ratio`）；停在 `4aca4f49`（`2A`）反而要自行 port 更多 patch。
  - `2B` 與 `2C-min` 會讓 `min-*`/`max-*` 的 sizing 關鍵字在 flex 分配、grid track、block auto-margin 置中與 oof inset 上無法精準排版，或迫使 `crates/layout` 疊加外層繞路邏輯；`taffy/src/compute/` 僅 26 處 `.min_size()`/`.max_size()` 呼叫點，Patch 1 直接重用上游 `sizing_keyword.rs` 更乾淨。
- **為何選 `3A`（`Size` + 獨立 `MaxSize`）而非 `3B`（單一 `Size` 混用 `Auto`/`None`）？**
  - 延續 `crates/computed_style` 既有 `LengthPercentageOrAuto`／`LengthPercentageOrNone` 分離慣例，在編譯期擋掉 `width: none`、`max-width: auto` 與錯誤序列化，且零額外記憶體成本。
- **為何選 `4C`（specified 保留 `-webkit-*`、computed 統一為標準值）而非 `4A` 或 `4B`？**
  - 實查 Chromium `main`（`length.h`、`css_parsing_utils.cc`、`style_builder_converter.cc`）確認 Blink 已移除獨立的 `Length::kFillAvailable`，正是採 `4C` 做法；且 `css/css-sizing/stretch/` 內含 `stretch-alias-*-001.tentative.html` 專測 `-webkit-fill-available`，`4C` 以 0 byte `Value` 膨脹同時達成與 Chrome 行為一致與 WPT／舊站相容。

## 先例

- **Chromium / Blink**：
  - `third_party/blink/renderer/platform/geometry/length.h`：`Length` 承載 `kAuto`、`kNone`、`kFixed`、`kPercent`、`kCalculated`、`kMinContent`、`kMaxContent`、`kFitContent`、`kStretch`、`kContent`（`kFillAvailable` 已移除）。
  - `third_party/blink/renderer/core/css/properties/css_parsing_utils.cc` 與 `resolver/style_builder_converter.cc`：parser 接受並於 specified value 保留 `-webkit-{min-content,max-content,fit-content,fill-available}`，轉為 `ComputedStyle` 時直接合併至標準 `Length`。
  - `StyleAspectRatio` 存於 `ComputedStyle` rare/box data，於 LayoutNG 的 `ComputeReplacedSize`、`CalculateInitialFragmentGeometry`、`ResolveMainInlineLength` 與 `ApplyAutomaticMinimumSize` 套用。
  - `StyleIntrinsicLength` 記錄 `contain-intrinsic-{width,height}` 的 `none | <length> | auto <length> | auto none`。
- **Firefox / Gecko**（Stylo）：以獨立 `Size`／`MaxSize`（`GenericSize`／`GenericMaxSize`）區分 `auto` 與 `none`，`fit-content()` 作為獨立 variant 承載 `<length-percentage>`。

## 已決定的事項

2026-12-09 確認：

1. **`1A` — 單份 RFC 0180 分 3 段完整落地 CSS Sizing 3/4**：第 1 段 sizing 關鍵字 → 第 2 段 `aspect-ratio` → 第 3 段 `contain-intrinsic-size`（每段獨立驗收、可選擇階段 merge；`content-visibility`、`responsive-iframe`、`size` shorthand、`composite: add`、`writing-mode` 不在範圍內）。不選 `1B`（延後 `contain-intrinsic-size`）與 `1C`（拆成 3 份小 RFC）。
2. **`2C` — 先升級 `../third_party/taffy` 至上游 `6d53ad8f15`（2026-12-08）再補 2 個最小 upstreamable patch**：第 0 步打舊 tag `machopo-2026-12-09`、rebase 升級直接吃下 `#1447`（`leaf.rs` `aspect-ratio`）與 `#1454`/`#1458`/`#1459`（flex `stretch`）；第 1 段補 Patch 1（`min_size`/`max_size` 改為 `Size<Dimension>` 並重用 `resolve_sizing_keyword`）；第 2 段補 Patch 2（`block.rs` `known_dimensions` `content-box` 換算與 §4.3 自動最小高度）；第 3 段零 `taffy` 改動。先 push `wusyong/taffy` 再 push machopo，不對上游開 issue／PR。不選 `2A`（停在 `4aca4f49` 需多 port 上游修正）、`2C-min`（不動 `CoreStyle` 簽章導致 `min-*`/`max-*` 關鍵字排版不完整）與 `2B`（完全不動 fork）。
3. **`3A` — 擴充 `computed_style::Size` 並新增獨立 `Copy` enum `MaxSize`**：`Size` 新增扁平 variant `FitContentLimit(LengthPercentage)` 與 `Stretch` 供 `width`/`height`/`min-width`/`min-height`/`flex-basis` 共用；`max-width`/`max-height` 使用 `MaxSize`（`None` 取代 `Auto`）；`margin`/`inset` 維持 `LengthPercentageOrAuto`；零 heap 配置並守住 `ComputedStyle <= 176 B` 與 `Value <= 24 B`。不選 `3B`（單一 `Size` 混用 `Auto`／`None`）。
4. **`4C` — 比照 Chromium `main`，specified value 保留 `-webkit-*`、computed value 與 layout 統一為標準關鍵字**：`css::SizeValue` 保留 `WebkitMinContent`、`WebkitMaxContent`、`WebkitFitContent`、`WebkitFillAvailable` 四個 unit variant（`element.style` 序列化保留原前綴），`compute()` 直接轉成標準 `Size`／`MaxSize`（`getComputedStyle()` 與 layout 100% 同標準值，零 `Value` 膨脹，並覆蓋 `stretch-alias-*-001.tentative.html` 與舊站）。不選 `4A`（拒絕 `-webkit-*`）與 `4B`（specified value 提前正規化而與 Chrome 序列化不同）。
5. **`5A` — HTML `width`／`height` presentational hint 映射 `aspect-ratio: auto <w> / <h>` 涵蓋 `<img>`、`<input type="image">` 與 `<canvas>`**：`<img>` 與 `<input type="image">` 採 HTML dimension 規則（支援小數與尾端非數字、忽略 `%`）；`<canvas>` 採 HTML non-negative integer 規則且維持不映射 CSS `width`/`height`；`<iframe>` 依 HTML 規範與 Chrome 不映射；`<video>` 待有媒體元素時補上；`<picture>` 的 `<source width height>` 留待後續以避免碰觸 `crates/dom/src/image.rs`。不選 `5B`（僅 `<img>`）與 `5C`（納入尚無實作的 `<video>`）。
6. **`6A` — 扁平 12 B `Copy` enum `AspectRatio { Auto, Ratio(f32, f32), AutoAndRatio(f32, f32) }` 搭配既有 `parse_number_at_least(input, 0.0)` 與 `f64` 對數插值**：specified 與 computed 共用型別（存於 `RareNonInherited` 與 `css::Value`，零 `Box`、`Value <= 24 B`、`ComputedStyle <= 176 B`），對齊 Blink `StyleAspectRatio`；保留原始 `(w, h)`（省略分母補 `1`、`auto` 排前）與退化比例（任一側 `<= 0` 或非有限，`layout_ratio()` 回 `None`）；動畫插值於 `f64` 計算 `exp(lerp(ln(a), ln(b), p))` 並存為 `(res as f32, 1.0)`（兩端皆非退化且 `auto` 狀態相同，其餘離散切換）；純數字 `calc()` 沿用 repo 既有 parse-time 求值慣例。不選 `6B`（單獨為 `aspect-ratio` 新增 specified `calc()` AST `Box`）與 `6C`（單一商數 `f32` 破壞序列化）。
7. **`7A` — `../third_party/taffy` Patch 2 採兩個最小共用 helper + WPT 驅動收斂**：於 `src/util/resolve.rs` 新增 `maybe_apply_aspect_ratio_in_box(aspect_ratio, box_sizing_adjustment)` 統一修正對 border-box `known_dimensions` 套 `aspect-ratio` 的 `content-box` 換算（`block.rs` 與 `oof.rs` 三處；實跑 WPT 若發現 `flexbox.rs` 的 `transferred_min/max` 等同類小缺口且不破 `taffy` 既有 XML 測試一併切換），並新增 CSS Sizing 4 §4.3 自動內容最小高度 helper 接於 `block.rs` 與 `leaf.rs`；其餘深層多軸 transfer 缺口以 `.ini` 與 `docs/limitations.md` 記錄。不選 `7B`（僅修 `block.rs` 留重複算式與 `oof.rs` 同類 bug）與 `7C`（全面重寫全 93 處）。

8. **`8A` — `contain-intrinsic-size` 的 `auto <length>`／`auto none` 完整支援解析、computed value、序列化與插值，layout 退回 fallback `<length>`／`none`**：依 CSS Sizing 4 §5.2（`#last-remembered`）與 WPT `auto-004.html`，last remembered size 僅於元素 skips its contents（`content-visibility: hidden` 或離屏 `content-visibility: auto`）時套用，單純 `contain: size`／`inline-size` 必須退回 fallback；其餘 18 支 `auto-*` 與 `forget-on-disconnect-in-iframe.html` WPT 均依賴 `content-visibility`。在未實作 `content-visibility` 的前提下，`8A` 已是 100% 符合規範的可觀測行為且零 dead code；不選 `8B`（提前在 `renderer` 維護無法從網頁觀測或由 WPT 驗證的稀疏表）。待後續獨立 `content-visibility` RFC 一併補上 last remembered size。

## 待決定

（無；全部 3 段設計決定均已確認。）

## 之後的可能

- **`content-visibility`（`visible | auto | hidden`）**：銜接第 3 段的 `contain-intrinsic-size: auto <length>` 與 `contentvisibilityautostatechange` 事件。
- **將 `taffy` Patch 1 與 Patch 2 整理草稿供審核後回饋上游 `DioxusLabs/taffy`**（須經人審核，不自動發 PR）。
- **CSS Sizing 4 `calc-size()`／`interpolate-size` 與 `shrink-content`**（Blink 目前尚在實驗或標準化中）。
