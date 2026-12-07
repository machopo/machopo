# RFC 0167 的進度：box layout 的效能

開始日期：2026-12-07

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. scrollable overflow 存在 fragment 上 | 🚧 | |
| 2. 建 fragment 和釋放盒子 | | |
| 3. `lay_out_box` 的小事 | | |
| 4. SVG 的子樹（開始前單獨確認） | | |
| 5. 巢狀的 flexbox：先量次數，再決定 | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

### 開始前的基準（2026-12-07）

Linux x86_64（Fedora 45），machopo `907ec860`，Chrome for Testing 152.0.7977.82；`bench.py speedometer`（各 10 個 iteration）：20 個 suite 合計 machopo 767.9 ms、Chrome 665.9 ms。這份每一段會量的五個 suite：

| Suite | machopo | Chrome | 比值 |
| --- | ---: | ---: | ---: |
| NewsSite-Next | 67.2 | 63.5 | 1.06 |
| NewsSite-Nuxt | 56.5 | 49.9 | 1.13 |
| React-Stockcharts-SVG | 75.0 | 59.7 | 1.26 |
| TodoMVC-Svelte-Complex-DOM | 14.3 | 10.0 | 1.42 |
| Perf-Dashboard | 47.1 | 44.8 | 1.05 |

同一天兩邊照種類取樣（`--sample --iterations 5`、`--sample --browser chrome --iterations 5`）：box layout 一類 machopo 72.0、Chrome 56.8 ms；照 suite 和函式分的數字在 `README.md` 的「現在的時間在哪」。
