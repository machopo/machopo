# RFC 0232 的進度：CSS Values 4 計算表達式樹與字型相對單位

開始日期：2026-12-18

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`CalcExpression` 計算表達式樹（混合長度／百分比數學函式、`layout`/`paint` 整合與動畫插值） | 完成 | 2026-12-18 |
| 第 2 階段：`FontMetricsProvider` 與 10 個 CSS Values 4 字型相對單位（`ex`/`cap`/`ch`/`ic`/`lh` ＋ `rex`/`rcap`/`rch`/`ric`/`rlh`） | 未開始 | |
| 第 3 階段：WPT 納管收斂、`about:demo`／情境測試與文件收尾 | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `LengthPercentage::Expr(Arc<CalcExpression>)` 守住 16 B、`ComputedStyle <= 176 B`、線性值零配置與結構相等／雜湊 | `cargo test -p computed_style` |
| 混合長度／百分比數學函式解析、純長度折疊、CSS Values 4 序列化與動畫插值 | `cargo test -p css`、`cargo test -p style --test it calc::`、`cargo test -p style --test it interpolation::`、`python3 scripts/test.py wpt css/css-values` |
| 混合表達式於 block／flex／grid／table／replaced／paint 求值與 `CalcValues` 去重（不動 `taffy` fork） | `cargo test -p layout --lib calc::`、`cargo test -p layout --test it calc::`、`cargo test -p paint` |
| 10 個字型相對單位、高優先級 cascade、MPC、多核並行委派與 `@font-face`／root 失效 | 第 2 階段補齊 |
| 示範與情境驗證 | 第 3 階段補齊 |

## 做過的檢查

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
