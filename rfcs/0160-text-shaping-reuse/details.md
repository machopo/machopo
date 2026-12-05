# RFC 0160 的細節：文字 shaping 外面每次重做的工作

## 實測

2026-12-05，Linux x86_64（Fedora 45），`perf` profile，Speedometer 3.1。

### 取樣

`bench.py speedometer --sample`，計時區間裡 renderer main thread 的樣本，Editor-TipTap 的文字一類（每個 iteration，90.8 ms；括號裡是函式自己的）：

| 函式 | ms |
| --- | --- |
| `InlineContent::new` | 75.6（3.2） |
| 　`ShapeContext::shape_with_line_breaks` | 66.5（1.9） |
| 　　`shape_segment_whole` | 34.8（6.0） |
| 　　　`FontSelector::select` | 14.4（5.6） |
| 　　　　`cluster_coverage` | 8.4（4.5），其中 `Charmap::map` 3.3 |
| 　　　`harfrust::shape::shape` | 7.8 |
| 　　　`ShapedText::push_run` | 5.3 |
| 　　`Analyzer::analyze_with_char_rules` | 21.2（4.8） |
| 　　　`scan_emoji_presentation` | 9.1，其中 `consume_single_emoji` 7.8 |
| 　　　`resolve_scripts` | 3.75 |
| 　　　ICU 的斷行 | 2.2 |
| 　　`RunStyle` 的 `eq` | 5.7 |
| 　　`shape_words` | 2.5 |
| `InlineContent::break_lines` | 6.6 |
| `InlineContent::content_widths` | 4.8 |
| `InlineContent::fragments` | 3.5 |

### shaping 入口的計數

臨時在 `shape_with_line_breaks` 和 `shape_segment` 加計數（沒有 commit），`bench.py speedometer --browser machopo --iterations 5`，每個 suite 的 renderer process 最後一次印出的累計（含暖身）：

| suite | 呼叫次數 | 文字 KB | 命中（次數） | 文字看過（次數） | 快取清掉 | 字詞成功（byte） | 放棄改整段（byte） |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| TodoMVC-JavaScript-ES5 | 650 | 20 | 75% | 79% | 0 | 2% | 98% |
| TodoMVC-JavaScript-ES6-Webpack-Complex-DOM | 11100 | 63 | 93% | 98% | 0 | 1% | 99% |
| TodoMVC-WebComponents | 4650 | 35 | 97% | 97% | 0 | 0% | 100% |
| TodoMVC-React-Complex-DOM | 11100 | 48 | 94% | 98% | 0 | 2% | 98% |
| TodoMVC-React-Redux | 600 | 12 | 76% | 78% | 0 | 0% | 100% |
| TodoMVC-Backbone | 1150 | 23 | 86% | 88% | 0 | 0% | 100% |
| TodoMVC-Angular-Complex-DOM | 11100 | 48 | 94% | 98% | 0 | 2% | 98% |
| TodoMVC-Vue | 1600 | 19 | 60% | 92% | 0 | 0% | 100% |
| TodoMVC-jQuery | 1100 | 22 | 86% | 88% | 0 | 0% | 100% |
| TodoMVC-Preact-Complex-DOM | 11100 | 48 | 94% | 98% | 0 | 2% | 98% |
| TodoMVC-Svelte-Complex-DOM | 11100 | 48 | 94% | 98% | 0 | 2% | 98% |
| TodoMVC-Lit-Complex-DOM | 11050 | 47 | 94% | 98% | 0 | 1% | 99% |
| NewsSite-Next | 10150 | 328 | 91% | 94% | 0 | 0% | 100% |
| NewsSite-Nuxt | 7800 | 278 | 90% | 93% | 0 | 0% | 100% |
| Editor-CodeMirror | 1300 | 20 | 86% | 90% | 0 | 93% | 7% |
| Editor-TipTap | 2650 | 2375 | 1% | 89% | 8 | 0% | 100% |
| Charts-observable-plot | 2050 | 7 | 90% | 91% | 0 | 42% | 38% |
| Charts-chartjs | 2900 | 34 | 96% | 96% | 0 | 3% | 97% |
| React-Stockcharts-SVG | 7750 | 41 | 99% | 99% | 0 | 3% | 97% |
| Perf-Dashboard | 18050 | 97 | 98% | 99% | 0 | 3% | 97% |

計數每 50 次呼叫印一次，所以每個 suite 的次數是 50 的倍數、少算最後不到 50 次的。suite 和 process 是照執行的順序對的。

TipTap 另外單獨跑一次（2500 次呼叫時）：命中 35 次；2494 個 segment 裡沒有一個是因為 emoji、tab 或「不該切」被擋的，2458 個是進了字詞那條路之後因為字型的 `SpaceReach::Across` 放棄；快取清掉 8 次；文字以前看過的 2217 次。

### 這台機器的字型

用 `text::shape::space::space_reach` 直接判（臨時的小程式，沒有放進 repo）：

| 字型 | 結果 |
| --- | --- |
| Liberation Sans Regular、Bold | `Across` |
| Adwaita Sans Regular | `Across` |
| Nimbus Sans Regular、Bold | `Apart` |
| Noto Sans（variable） | `Apart` |
| Noto Sans Mono（variable） | `Apart` |
| Noto Serif（variable） | `Apart` |

TipTap 的 `font-family` 是 `"Helvetica Neue", Helvetica, Verdana, sans-serif`，TodoMVC 的是 `"Helvetica Neue", Helvetica, Arial, sans-serif`；machopo 照 Chrome 的字型名稱對應把 Helvetica 和 Arial 對到 Arimo 或 Liberation Sans。Liberation Sans 為什麼是 `Across` 還沒查。

## 和 Chrome 的對照

同一次取樣，文字一類照最深的一個認得出來的 frame 分（每個 iteration 的 ms；兩邊的分法是各自照函式名稱歸的，只能看大小，不能逐列相減）。

machopo：

| | Editor-TipTap | 其他 19 個 | 合計 |
| --- | ---: | ---: | ---: |
| 分析（emoji、script、斷行、bidi） | 23.2 | 16.4 | 39.6 |
| 選字型 | 16.2 | 4.5 | 20.7 |
| harfrust | 13.2 | 2.1 | 15.3 |
| 斷行 | 6.5 | 7.1 | 13.7 |
| shaping 的簿記（run、cluster、字詞） | 8.4 | 3.0 | 11.5 |
| canvas 的文字 | 0.5 | 9.6 | 10.2 |
| 段落快取（key、比對、存） | 6.3 | 2.3 | 8.6 |
| fragment | 3.5 | 4.7 | 8.2 |
| 內容寬度 | 4.8 | 2.9 | 7.6 |
| 收集行內的 item | 1.7 | 0.4 | 2.2 |
| 其他（`InlineContent::new` 自己 6.0，配置和複製） | 6.0 | 12.3 | 18.3 |
| 合計 | 90.4 | 65.4 | 155.8 |

Chrome：

| | Editor-TipTap | 20 個合計 |
| --- | ---: | ---: |
| HarfBuzz（`hb_shape` 以下） | 8.6 | 13.3 |
| `ShapeResult`（複製、view、ink bounds、間距） | 7.7 | 11.8 |
| 收集行內的 item | 1.6 | 5.3 |
| `HarfBuzzShaper` 在 `hb_shape` 外面的（範圍、fallback、取結果） | 1.1 | 2.6 |
| 斷行 | 0.7 | 3.3 |
| 切 segment（script、emoji、bidi） | 0.1 | 0.7 |
| 字型（查找、metrics、fallback） | 0.1 | 0.8 |
| canvas 的文字 | 0 | 0.4 |
| 其他 | 0.3 | 5.2 |
| 合計 | 20.2 | 43.4 |

Chrome 的 HarfBuzz 包含斷行時重新 shaping 的（`ShapingLineBreaker::ShapeLine`，TipTap 3.0 ms）。TipTap 上 Chrome 也是真的在 shaping（`ReusingTextShaper::Shape` 底下 9.7 ms），不是靠沿用舊的結果。

其他幾項的內容：

- 其他 19 個 suite 的分析 16.4 ms：`shape_with_line_breaks` 自己 5.2（分析 inline 進來的部分）、ICU 的斷行 6.9（其中一個 frame 是 `ComplexPayloadsBorrowed::with_southeast_asian_lstms` 4.8，是不是每次呼叫都在準備東南亞文字的斷詞還沒查）、`analyze_with_char_rules` 1.9、emoji 1.1。
- canvas 的文字 10.2 ms：`first_available_font` 3.5（其中 3.3 在 `memmove`）、`shape_canvas_text` 底下讀字型的表 1.9、載入 glyph 的外框 1.4（算 ink bounds）。
