# RFC 0232 的進度：CSS Values 4 計算表達式樹與字型相對單位

開始日期：2026-12-18

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`CalcExpression` 計算表達式樹（混合長度／百分比數學函式、`layout`/`paint` 整合與動畫插值） | 完成 | 2026-12-18 |
| 第 2 階段：`FontMetricsProvider` 與 10 個 CSS Values 4 字型相對單位（`ex`/`cap`/`ch`/`ic`/`lh` ＋ `rex`/`rcap`/`rch`/`ric`/`rlh`） | 完成 | 2026-12-18 |
| 第 3 階段：WPT 納管收斂、`about:demo`／情境測試與文件收尾 | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `LengthPercentage::Expr(Arc<CalcExpression>)` 守住 16 B、`ComputedStyle <= 176 B`、線性值零配置與結構相等／雜湊 | `cargo test -p computed_style` |
| 混合長度／百分比數學函式解析、純長度折疊、CSS Values 4 序列化與動畫插值 | `cargo test -p css`、`cargo test -p style --test it calc::`、`cargo test -p style --test it interpolation::`、`python3 scripts/test.py wpt css/css-values` |
| 混合表達式於 block／flex／grid／table／replaced／paint 求值與 `CalcValues` 去重（不動 `taffy` fork） | `cargo test -p layout --lib calc::`、`cargo test -p layout --test it calc::`、`cargo test -p paint` |
| 10 個字型相對單位、高優先級 cascade、MPC、多核並行委派、`@font-face`／root 失效、`@media`／`sizes` 與 Canvas 2D | `cargo test -p text --lib`、`cargo test -p css --lib`、`cargo test -p style_resolver`、`cargo test -p style --test it calc::`、`cargo test -p layout --lib text::`、`cargo test -p renderer --lib frame_view::tests::font_relative_units_real_metrics_and_web_font_invalidation`、`python3 scripts/test.py wpt css/css-values` |
| 示範與情境驗證 | 第 3 階段補齊 |

## 做過的檢查

### 第 2 階段（2026-12-18，macOS arm64）

- **全工作區靜態檢查與測試**：
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 全部通過。
  - `python3 scripts/sanity.py` 全項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）通過（`sanity.py boundary` 抓出 `layout::text` 的 `static INITIAL_FONT: OnceLock<...>` 跨實例靜態變數，已改為每個 `TextContext` 實例持有的欄位）。
  - `cargo test --workspace` 全數 crate 通過（含 `text`、`computed_style`、`css`、`animation`、`style_resolver`、`style`、`layout`、`dom_api`、`paint`、`renderer` 等完整測試）。
- **WPT（`css/css-values`、`css/mediaqueries`、`html/canvas/element/text`）**：
  - 既有納管清單零退步：`css/css-values` 130 份測試／5563 個檢查全數符合預期（0 unexpected）；`html/canvas/element/text` 既有 2 份標註缺 `ch`/`ex`/`ic`/`lh` 的 `.ini`（`2d.text.drawing.style.font-relative.spacing.html`、`parent-style-relative-units.html`）已轉為 `UNEXPECTED-PASS`（連同全站 37 份因缺字型單位標註失敗的 `.ini` 將於第 3 階段統一收斂納管）。
  - 額外以 `--all` 實測 35 份水平字型相對單位 WPT（含 `cap-invalidation`、`cap-unit-001`、`ch-recalc-on-font-load`、`ch-empty-pseudo-recalc-on-font-load`、`ch-unit-008/016/018`、`ex-calc-expression-001`、`ex-unit-001..004`、`ic-unit-001/008/013..016`、`lh-rlh-on-root-001`、`lh-unit-001/002/003/005`、`lh-unit-same-element-*-dependency`、`minmax-length-computed`、`minmax-length-percent-computed`、`rcap/rch/rex/ric/rlh-invalidation`、`rem-unit-root-element`、`rlh-on-root-lengths`、`rlh-unit-001`）：35/35 份測試、193/193 個檢查全數通過（0 unexpected）。
  - **WPT 抓到的 3 個實作／規範問題並已修復**：
    1. `crates/layout/src/text.rs` 的 `scaled_to_font_relative_metrics` 原先以 `v > 0.0` 過濾 `zero_advance` 與 `ideograph_advance`，導致含零寬 `'0'`／`'水'` 字形的字型誤退回 `0.5em`/`1em`（由 `ch-unit-016.html` 與 `ic-unit-013.html` 抓出，修正為 `v >= 0.0`）。
    2. `crates/text/src/document_fonts.rs` 與 `crates/layout/src/text.rs` 原先於空元素查詢字型度量時僅讀已載入字型而未觸發未載入 `@font-face` 下載，亦未依 `unicode-range` 與字形覆蓋沿 `font-family` 清單查找 `'0'`／`'水'`（由 `cap-unit-001.html`、`ch-unit-018.html`、`ex-unit-002/003.html`、`ic-unit-014/015.html` 抓出；補齊 `first_available_font_for_metrics`、`font_for_char_in_families` 與 `FrameView::update_style` 同步字型激活迴圈後全部通過）。
    3. `crates/style/src/lib.rs` 的 debug `verify_parallel_styled` 未在被委派兄弟懶解析 `self.env.root_font` 後同步 `verify_cache`（由新增的平行 `calc::font_relative_units_root_changes_invalidation_media_and_parallel_delegation` 測試抓出並修復）。
- **Mutation test（20/20 全部抓到，另記 1 項等價 mutation）**：
  - 涵蓋 `text`（`zero_advance`、`ideograph_advance`、`first_metric_font` 佇列未載入字型）、`layout`（零寬 `0.0` 保留、`cap_height` 退回 `ascent`、`normal_line_height` 逐分量取整）、`css`（`resolve_lh` 於 `Normal` 異字型下標記 `font_metric_used`、`query_font_metrics` 設 `needs_font_provider`、`media` `ch` 求值與 `uses_font_metrics`、`canvas` `to_px_with_metrics`）、`style_resolver`（`scan_font_metric_needs`、高優先級 `line-height` 階段、`same_lh_deps` `Number` 字級守衛、`try_partial_hit` `font_metric` 守衛、`cascade_blocks_l1_l2` `needs_font_provider` 退回）、`style`（root 字型度量變更子樹失效、`invalidate_font_metrics`、平行 `OUT_ROOT_FONT_METRIC_USED` 傳遞）與 `renderer`（`update_style` 同步 web font 激活迴圈）。
  - 首輪 17/20 抓到，3 項逃逸：其一為 `css` 測試共用同一個 `Arc<FontDescription>` 使 `resolve_lh` 走同指標快路、其二為 `style` 平行測試未於中間容器覆寫 `line-height` 讓繼承遮蔽了 `OUT_ROOT_FONT_METRIC_USED`（皆已補齊測試並驗證抓到）；其三為 `FrameView::invalidate_web_fonts` 內的 `self.style.invalidate_font_metrics()` 因 `StyleEngine` 已有 `font_generation` 自動偵測而屬等價防禦（記進 `docs/test-gaps.md`），並改測 `FrameView::update_style` 的同步字型激活迴圈（補齊 style-only 測試後抓到），最終 20/20 全數抓到。

### 第 1 階段（2026-12-18，macOS arm64）

- **全工作區靜態檢查與測試**：
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 全部通過。
  - `cargo test --workspace` 全數 crate 通過（高並行負載下 `shell` 既有的跨站 OOPIF 測試 `webdriver::frames_of_another_site_are_worked_in` 偶發出現 `"the element isn't in view"` 時序競態，與本次 CSS 表達式改動無關，單獨執行 `cargo test -p shell --test it webdriver::frames_of_another_site_are_worked_in` 通過，其餘所有 crate 全數通過）。
  - `python3 scripts/sanity.py` 全項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）通過。
- **WPT（`css/css-values`）**：
  - 跑 `python3 scripts/test.py wpt css/css-values --no-build --processes 4`：130 份測試、5563 個檢查全數符合預期（0 unexpected），含新納管的 6 份混合數學函式測試（`min-length-percent-001.html`、`max-length-percent-001.html`、`min-max-percentage-length-interpolation.html`、`minmax-length-percent-serialize.html`、`minmax-length-serialize.html`、`round-function.html`）並移除 `calc-infinity-nan-computed.html.ini` 內已通過的 11 項（含 `margin-left: calc(min(1px, -infinity * 1%))`）。
  - **WPT 抓到的 2 個邊界 bug 並已修復**：
    1. `crates/computed_style/src/calc.rs` `css_round` 原先先判斷 `a.is_infinite()` 導致 `round(±infinity, NaN)` 與 `round(±infinity, 0)` 回傳 `±infinity` 而非 `NaN`（由 `round-function.html` 與 `round-mod-rem-computed.html` 抓出）。
    2. `crates/css/src/calc.rs` 與 `crates/computed_style/src/calc.rs` 的 `scale` 原先將純量分配進含 `min()`/`max()` 非葉節點的和式，導致 `max((min(10%, 30px) + 10px) * 2 + 10px, 5em + 5%)` 序列化過度展開（由 `minmax-length-percent-serialize.html` 抓出，修正為僅在全葉和式上分配以符合 CSS Values 4 § 10.9.1）。
- **Mutation test（19/19 全部抓到）**：
  - 涵蓋 `CalcExpression::evaluate`（`non_negative`、`clamp_css_length`）、`CalcExprNode::eval`（`Min`、`Max`、`Clamp`、`Negate`、`Product`）、`css_round`（`±infinity` 與 `NaN`/`0`）、`f32_bits`（`-0.0` 區分）、`into_length_percentage`（線性零配置快路）、`css::calc`（`allow_length_percent` 守衛、頂層 `calc()` 省略、非葉和式不分配）、`LengthPercentage::parse`（`contains_percent` 守衛）、`animate_length_percentage`（權重方向與相等短路）、`CalcValues::handle_expr` 結構去重、`CalcValues::resolve` 與 `replaced.fills_width` 減去 `Expr` padding/margin。
  - 首輪 15/19 抓到，4 項逃逸（`computed_style` 單元測試未直接涵蓋 `Max`/`Negate`/`Product`，以及 `opacity` 未走 `parse_percentage` 導致 `allow_length_percent` 需改由 `color: rgb(calc(50% * sign(10px + 50%)) 0% 0%)` 驗證）；補齊 4 項測試後重跑全部抓到（19/19）。
