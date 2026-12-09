# RFC 0183 的進度：CSS `backdrop-filter`

開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `protocol::viz` 與 `viz` 後端及跨表面隔離 | 還沒開始 | |
| 2. CSS 屬性、computed style、layout containing block 與動畫 | 還沒開始 | |
| 3. `paint`、`compositor` 與 `renderer` 接線及 Backdrop Root | 還沒開始 | |
| 4. WPT、情境測試、真視窗驗收與文件收尾 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `protocol::viz` 拒絕超量／非法 `backdrop_filters` 與非有限／負數 `backdrop_filter_bounds` | `cargo test -p protocol` |
| `surface_aggregator` 傳遞新欄位且不攤平含 `backdrop_filters` 的子 `Surface` 根 pass | `cargo test -p viz surface_aggregator::` |
| `wgpu_renderer` 正確繪製 outset 子矩形模糊、貼邊 `EdgeMode::Duplicate`、pass 空間圓角與旋轉圓角、空 pass、`opacity == 0`/`0.5`/`1.0` 與根 pass 離屏 fallback | `cargo test -p viz wgpu_renderer::` |
| `backdrop-filter` 與 `-webkit-backdrop-filter` 正確解析、序列化、插值、建立 stacking context 與 positioned containing block | `cargo test -p css`、`cargo test -p computed_style`、`cargo test -p layout` |
| 空透明元素仍出 `CompositorRenderPass`、溢出子元素不撐大模糊區、`filter` 置於內層，且 Backdrop Root 僅在後代含 `backdrop-filter` 時升級 | `cargo test -p paint`、`cargo test -p compositor`、`cargo test -p renderer` |
| WPT `css/filter-effects/backdrop-filter-*` 通過（剩餘差異記錄於 `.ini` 與 `docs/limitations.md`） | `python3 scripts/test.py wpt css/filter-effects` |
| `about:demo` 與情境在 headless 與 macOS Metal 真視窗下畫面正確 | `python3 scripts/test.py scenarios`、`python3 scripts/test.py scenarios --window` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。
