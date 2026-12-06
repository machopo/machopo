# RFC 0164 的進度：行內文字的結構

開始日期：2026-12-06

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 讀的問法收成一套 | ✅ | 2026-12-06 |
| 2. 走哪條路在一個地方決定 | | |
| 3. 位置的提示和留下來的快路 | | |
| 4. 斷行的程式 | | |
| 5. 文字的 item 是一段樣式；一個 item 一片 fragment | | |
| 6. 交給 shaping 的樣式是範圍 | | |
| 7. 長文走字詞快取 | | |
| 8. 檔案照階段分 | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 讀一段文字的入口各對應一個階段；`plain_clusters` 不存在 | `crates/text/README.md` 的「一段 cluster 當成一個讀」；`rg plain_clusters crates` 只剩測試的名字 |
| 一段多寬選哪條路只在一個地方（`ShapedText::advance_of`） | `cargo test -p text shape_stretch`、`shape_records`（建行的一片的寬度：簡單的 run、多個 glyph 的 cluster、有 spacing、從右到左）；debug build 每次讀位置表或 glyph 也逐個 cluster 加一次比對 |

## 做過的檢查

平台：Linux x86_64，Fedora 45；`rust-toolchain.toml` 釘的 toolchain。量測都是 AC 電源、`perf` profile、Chrome for Testing 152.0.7977.82。

### 開始前的基準（2026-12-06）

`main` 的 `11cde9f4`（程式和 `5ade0795` 相同：RFC 0161 rebase 到多了 style 改動的 `main` 之後）。`bench.py speedometer`（兩邊各一次、10 個 iteration，每個 suite 的中位數，ms）：

| Suite | machopo | Chrome | 倍數 |
| --- | ---: | ---: | ---: |
| TodoMVC-JavaScript-ES5 | 28.6 | 26.0 | 1.10 |
| TodoMVC-JavaScript-ES6-Webpack-Complex-DOM | 39.0 | 26.7 | 1.46 |
| TodoMVC-WebComponents | 21.8 | 13.2 | 1.66 |
| TodoMVC-React-Complex-DOM | 30.2 | 26.3 | 1.14 |
| TodoMVC-React-Redux | 26.7 | 26.6 | 1.00 |
| TodoMVC-Backbone | 20.8 | 20.8 | 1.00 |
| TodoMVC-Angular-Complex-DOM | 30.8 | 24.0 | 1.28 |
| TodoMVC-Vue | 23.0 | 16.9 | 1.36 |
| TodoMVC-jQuery | 109.6 | 78.3 | 1.40 |
| TodoMVC-Preact-Complex-DOM | 14.9 | 11.5 | 1.29 |
| TodoMVC-Svelte-Complex-DOM | 14.1 | 10.3 | 1.37 |
| TodoMVC-Lit-Complex-DOM | 19.1 | 14.8 | 1.29 |
| NewsSite-Next | 66.8 | 63.7 | 1.05 |
| NewsSite-Nuxt | 57.6 | 50.5 | 1.14 |
| Editor-CodeMirror | 21.0 | 17.4 | 1.20 |
| Editor-TipTap | 50.6 | 44.5 | 1.13 |
| Charts-observable-plot | 33.2 | 35.4 | 0.94 |
| Charts-chartjs | 59.3 | 60.2 | 0.99 |
| React-Stockcharts-SVG | 75.6 | 58.3 | 1.30 |
| Perf-Dashboard | 48.4 | 46.3 | 1.04 |

blink-perf 的六頁（`bench.py blink-perf --pages layout/ArabicLineLayout.html,layout/hindi-line-layout.html,layout/japanese-kokoro-insert.html,layout/character_fallback.html,layout/latin-ebook.html,layout/line-layout.html --timeout 180`，各一次）：

| 頁 | 單位 | machopo | Chrome | machopo 慢幾倍 |
| --- | --- | ---: | ---: | ---: |
| `ArabicLineLayout` | runs/s | 833 | 593 | 0.711 |
| `hindi-line-layout` | runs/s | 1405 | 2376 | 1.69 |
| `japanese-kokoro-insert` | ms | 25.6 | 44.4 | 0.576 |
| `character_fallback` | ms | 4.7 | 27.2 | 0.172（工具標成可疑：快超過 2 倍） |
| `latin-ebook` | ms | 85.8 | 42.5 | 2.02 |
| `line-layout` | runs/s | 1593 | 931 | 0.584 |

### 第 1 段（2026-12-06）

做了兩件（「已決定的事項」第 3 條）：拿掉 `ShapedText::plain_clusters`（沒有呼叫者；它是 `clusters(range)` 加 `Clusters::plain` 加 `position()`）；`stretch` 裡「讀位置表／把 glyph 加起來／逐個 cluster 加」的選擇和它們的 debug 比對搬進 `ShapedText::advance_of`，`stretch` 呼叫它。算出來的數字都不變。

**動手前撤回的一件**：max-content 用 `f64` 累計、拿掉 `plain_advance`。理由在 RFC 第 1 段的段落（它和斷行捨入的地方不一樣）。

**測試**：沒有新的行為，沒有新的測試。原本經過 `plain_clusters` 測 `Clusters::plain` 的 7 處（`shape_read` 1、`shape_records` 5、`shape_stretch` 1）改成經過測試自己的 `plain_from`（同樣三步），一個測試都沒少：`cargo test -p text` 45 + 109 個、`cargo test -p layout` 58 + 504 個通過。

**mutation test**（`mutants-1.toml`，8 條，`cargo test -p text` 和 `-p layout`，在 `systemd-run --user --scope -p MemoryMax=16G -p MemorySwapMax=0` 底下）：8 條都抓到。`advance_of` 的 6 條：有 spacing 也讀位置表；沒有 spacing 卻逐個 cluster（多個 glyph 的 cluster 那條 debug 比對抓到）；讀位置表的說成沒有 glyph；從不讀位置表；把 glyph 加起來時方向反了；少加第一筆。`stretch` 的 2 條：多算一筆；從右到左時不從最後加回來。

**跑過的檢查**：`cargo fmt --check`、`cargo clippy -p text -p layout --all-targets -- -D warnings`、`sanity.py` 的七項。reftest、WPT 和量測沒有跑：這一段沒有改任何算出來的數字，留到第 2 段一起。
