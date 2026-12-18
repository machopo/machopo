# RFC 0232 的進度：CSS Values 4 計算表達式樹與字型相對單位

- 開始日期：2026-12-18
- 完成日期：2026-12-18（macOS Apple Silicon，arm64）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`CalcExpression` 計算表達式樹（混合長度／百分比數學函式、`layout`/`paint` 整合與動畫插值） | 完成 | 2026-12-18 |
| 第 2 階段：`FontMetricsProvider` 與 10 個 CSS Values 4 字型相對單位（`ex`/`cap`/`ch`/`ic`/`lh` ＋ `rex`/`rcap`/`rch`/`ric`/`rlh`） | 完成 | 2026-12-18 |
| 第 3 階段：WPT 納管收斂、`about:demo`／情境測試與文件收尾 | 完成 | 2026-12-18 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 值與結構大小 | `LengthPercentage::Expr(Arc<CalcExpression>)` 守住 16 B、`ComputedStyle <= 176 B`（1 B `UnitFlags`）、`LengthUnit == 1 B`、`Value <= 24 B`、`CssPropertyValueSet == 32 B`、線性值零配置與結構 `Eq`/`Hash` | `cargo test -p computed_style`、`cargo test -p css --lib` |
| 數學函式與插值 | 混合長度／百分比 `min`/`max`/`clamp`/`round`/`mod`/`rem`/`abs`/`sign`/`hypot`/`atan2` 解析、純長度折疊、CSS Values 4 序列化與表達式動畫插值（含 `clip-path` `100% - lp`） | `cargo test -p css`、`cargo test -p style --test it calc::`、`cargo test -p style --test it interpolation::` |
| 排版與繪製 | 混合表達式於 block／flex／grid／table／replaced／paint 求值與 `CalcValues` 去重（零改動 `taffy` fork） | `cargo test -p layout --lib calc::`、`cargo test -p layout --test it calc::`、`cargo test -p paint` |
| 字型度量與 10 個單位 | `text::ScaledMetrics` `'0'`／`'水'` advance 與 `unicode-range` 空元素 `@font-face` 下載佇列、高優先級 cascade、MPC 守衛、無鎖多核 `FlatTree` `r*` 與本地委派、`@font-face` 同步激活與失效、`@media`／`<img sizes>` 與 Canvas 2D | `cargo test -p text --lib`、`cargo test -p style_resolver`、`cargo test -p style --test it calc::`、`cargo test -p layout --lib text::`、`cargo test -p renderer --lib frame_view::tests::font_relative_units_real_metrics_and_web_font_invalidation` |
| WPT 納管與收斂 | 新納管 189 份 100% 通過測試（`css/css-values` 63、`css/mediaqueries` 3、`css/css-text/white-space` 114、`css/css-text/hyphens` 9）、刪除 82 份既有 `.ini`、縮減 12 份、更新 14 份過時註解並記錄 8 份被 `ch` 解除遮罩的既有 `css-text` 限制 | `python3 scripts/test.py wpt --no-build --processes 4 css/css-values css/mediaqueries css/css-text/white-space css/css-text/hyphens` |
| 示範與情境 | `about:demo` `#css-values-demo` 展示 `min(100%, 300px)`、`clamp(180px, 65%, 280px)`、`10ch`、`2lh`、`1ex + 1cap + 1ic` 與 `1rlh` 動態切換，headless 情境與截圖驗收及既有 `demo-script` 無回歸 | `python3 scripts/test.py scenarios css-values`、`python3 scripts/test.py scenarios demo-script` |

## 做過的檢查

全部於 2026-12-18 在 macOS Apple Silicon（`rust-toolchain.toml` 釘住之 toolchain）完成：

- **全工作區靜態檢查與單元／整合測試**：
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通過。
  - `python3 scripts/sanity.py` 全部 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）通過（第 2 階段曾由 `sanity.py boundary` 抓出 `layout::text` 的 `static INITIAL_FONT: OnceLock<...>` 並改為每 `TextContext` 實例欄位）。
  - `cargo test --workspace` 全數 crate 通過（未改動視窗層檔案，無需 `--window` 真視窗重跑）。
- **WPT 收斂與擴充**：
  - 既有受影響的 115 份 WPT 測試（含刪除 82 份全過 `.ini`、縮減 11 份並替 8 份解除遮罩的既有 `css-text` 限制補註解、更新 14 份過時註解）：115 份測試／3,040 項檢查全數符合預期（0 unexpected）；另於第 1 階段縮減 `calc-infinity-nan-computed.html.ini` 11 項。
  - 擴充納管後的 4 個目錄（`css/css-values`、`css/mediaqueries`、`css/css-text/white-space`、`css/css-text/hyphens`，含總計新納管 189 份零 `.ini` 測試）：407 份測試／6,898 項檢查全數符合預期（0 unexpected）。
- **情境測試與視覺檢查**：
  - `python3 scripts/test.py scenarios css-values`：1 runs, 0 failed；目視核對 `css-values-initial.png` 與 `css-values-toggled.png` 截圖（檢查發現 `#cv-ch` 原設 `border-box` 使 `'9'` 貼齊框線 2px，改為 `content-box` 並重跑複核）。
  - `python3 scripts/test.py scenarios demo-script`：1 runs, 0 failed（確認新增原生 `<button>` 未影響 TreeWalker 53 個 `.button` 斷言）。
- **Mutation test（總計 39/39 全部抓到，另記 1 項等價 mutation 於 `docs/test-gaps.md`；暫存 spec 僅置於 scratch，repo 內無殘留）**：
  - 第 1 階段（19/19 抓到）：涵蓋 `CalcExpression::evaluate`、`CalcExprNode::eval`、`css_round`、`f32_bits`、`into_length_percentage`、`css::calc`（`allow_length_percent`、頂層 `calc()` 省略、非葉和式不分配）、`LengthPercentage::parse`、`animate_length_percentage`、`CalcValues` 去重／求值與 `replaced.fills_width`（首輪 15/19，補齊 4 項測試後 19/19）。
  - 第 2 階段（20/20 抓到 + 1 項等價）：涵蓋 `text`（`zero_advance`、`ideograph_advance`、`first_metric_font` 下載佇列）、`layout`（零寬保留、`cap_height` 退回 `ascent`、`normal_line_height` 逐分量取整）、`css`（`resolve_lh`、`needs_font_provider`、`media`、`canvas`）、`style_resolver`（`scan_font_metric_needs`、高優先級 `line-height`、MPC `same_lh_deps`／`try_partial_hit`／`cascade_blocks_l1_l2`）、`style`（root 失效、`invalidate_font_metrics`、平行 `OUT_ROOT_FONT_METRIC_USED`）與 `renderer`（`update_style` 同步激活迴圈；首輪 17/20，補齊 `css`/`style`/`renderer` 測試並將 `invalidate_web_fonts` 內的防禦性呼叫記為等價後 20/20）。
- **實作期間由 WPT 與 debug 交叉檢查抓出並修復的 5 個問題**：
  1. `crates/computed_style/src/calc.rs` `css_round` 原先先判 `a.is_infinite()` 導致 `round(±infinity, NaN/0)` 未回 `NaN`（`round-function.html`、`round-mod-rem-computed.html`）。
  2. `crates/css/src/calc.rs` 與 `crates/computed_style/src/calc.rs` 的 `scale` 原先將純量分配進非葉和式，造成 `minmax-length-percent-serialize.html` 序列化過度展開。
  3. `crates/layout/src/text.rs` `scaled_to_font_relative_metrics` 原先以 `v > 0.0` 濾除零寬 `'0'`／`'水'`（`ch-unit-016.html`、`ic-unit-013.html`）。
  4. `crates/text/src/document_fonts.rs` 與 `crates/layout/src/text.rs` 原先未於空元素查詢度量時依 `unicode-range` 沿 `font-family` 查找並排入未載入 `@font-face` 下載（`cap-unit-001`、`ch-unit-018`、`ex-unit-002/003`、`ic-unit-014/015`）。
  5. `crates/style/src/lib.rs` debug `verify_parallel_styled` 未在委派兄弟懶解析 `self.env.root_font` 後同步 `verify_cache`（`style` 平行整合測試）。
