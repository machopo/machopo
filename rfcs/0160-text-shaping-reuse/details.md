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
- canvas 的文字 10.2 ms：`first_available_font` 3.5（其中 3.3 在 `memmove`）、`shape_canvas_text` 底下讀字型的表 1.9、載入 glyph 的外框 1.4（算 ink bounds）。這一項是照 frame 的名字分的，`first_available_font` 分錯了：它的呼叫端是 `layout` 的 `resolve_style_metrics`（每個行內 span 每次排版問一次），不是 canvas；第 5 段處理的是它。

## 重建行內內容的計數

五段做完之後量的（2026-12-05，Linux x86_64）：一次修改之後有多少 block 重新收集行內內容，其中多少是沿用得了的。臨時在 `layout` 加計數（沒有 commit）：每次 `InlineContent::new` 做出內容時，照它的 block 和文字分類；`bench.py speedometer --browser machopo --iterations 5`，每個 suite 的 renderer process 最後一次印出的累計（含暖身和載入頁面；每 20 次 box tree 的更新印一次）。分類只比處理過的文字；shaping 的結果另外比（是不是段落快取給的同一份、glyph 是不是一樣）。

box tree 的更新本來就只讓內容變了的 block 重新收集（`BoxTree::update`），沒變的 block 連同子樹留著。所以這裡數的是「重新收集的那些」裡面的情形。每格是 block 數／文字的 byte 數：

| suite | 更新（有收集的） | 載入時整棵建 | 同一個 block、文字一樣（快取命中的 byte） | 同一個 block、文字改了（頭尾相同的 byte） | 新的 block、文字看過（快取命中的 byte） | 新的 block、新的文字 | 斷行的 byte ÷ 收集的 | 算內容寬度的 byte ÷ 收集的 |
| --- | --- | --- | --- | --- | --- | --- | ---: | ---: |
| TodoMVC-JavaScript-ES5 | 160（24） | 67／1511 | 33／551（476） | 17／130（116） | 409／14534（14510） | 103／3660 | 1.14 | 1.04 |
| TodoMVC-JavaScript-ES6-Webpack-Complex-DOM | 260（25） | 4887／25101 | 39／831（735） | 18／142（128） | 409／21594（21594） | 103／5445 | 1.40 | 1.35 |
| TodoMVC-WebComponents | 180（24） | 44／1164 | 417／8700（8700） | 16／127（114） | 943／14182（14179） | 112／2248 | 1.03 | 1.03 |
| TodoMVC-React-Complex-DOM | 280（25） | 4867／24801 | 19／340（340） | 18／147（133） | 426／8718（8718） | 106／2209 | 1.56 | 1.50 |
| TodoMVC-React-Redux | 180（26） | 42／1131 | 20／281（281） | 19／154（139） | 426／8718（8718） | 106／2203 | 1.17 | 1.06 |
| TodoMVC-Backbone | 220（39） | 62／1246 | 28／235（235） | 13／82（68） | 928／19428（19428） | 106／2210 | 1.12 | 1.04 |
| TodoMVC-Angular-Complex-DOM | 200（26） | 4859／24701 | 19／366（366） | 18／142（128） | 427／8725（8722） | 108／2239 | 1.56 | 1.50 |
| TodoMVC-Vue | 180（26） | 42／1131 | 20／169（169） | 19／149（134） | 1425／16199（16199） | 107／2209 | 1.10 | 1.03 |
| TodoMVC-jQuery | 220（28） | 37／701 | 17／180（180） | 12／75（62） | 837／17331（17331） | 107／2211 | 1.08 | 1.03 |
| TodoMVC-Preact-Complex-DOM | 200（28） | 4847／24581 | 17／324（324） | 16／127（114） | 438／8834（8819） | 108／2239 | 1.55 | 1.50 |
| TodoMVC-Svelte-Complex-DOM | 220（28） | 4847／24581 | 17／324（324） | 16／123（110） | 438／8830（8815） | 108／2238 | 1.56 | 1.50 |
| TodoMVC-Lit-Complex-DOM | 160（23） | 4629／23062 | 16／265（265） | 15／116（104） | 540／7679（7673） | 111／2298 | 1.58 | 1.54 |
| NewsSite-Next | 3200（411） | 7／221 | 289／16668（376） | 14／89（74） | 4337／223495（221867） | 531／51744 | 2.56 | 2.04 |
| NewsSite-Nuxt | 4320（405） | 1412／82986 | 40／327（310） | 14／89（74） | 1855／141867（140855） | 335／35849 | 2.70 | 2.28 |
| Editor-CodeMirror | 3260（36） | 57／516 | 535／9878（771） | 19／94（50） | 601／8979（1843） | 111／2110 | 1.28 | 1.11 |
| Editor-TipTap | 500（26） | 57／516 | 1290／1219762（13） | 14／2269（45） | 1053／974035（68） | 259／243510 | 0.90 | 0.90 |
| Charts-observable-plot | 60（18） | 47／991 | 13／264（264） | 16／83（62） | 5／6（6） | 2／28 | 1.56 | 1.68 |
| Charts-chartjs | 740（16） | 47／926 | 15／196（196） | 14／89（74） | 5／6（6） | 2／20 | 1.44 | 1.44 |
| React-Stockcharts-SVG | 1220（27） | 15／257 | 15／294（294） | 14／89（74） | 20／36（33） | 4／36 | 1.67 | 1.67 |
| Perf-Dashboard | 15020（631） | 7／221 | 745／22506（22404） | 214／5254（1629） | 2165／23458（23245） | 87／1868 | 1.23 | 1.24 |

匿名 block（沒有自己的 node）另外算，最多的是 NewsSite-Next 的 882 個／6 KB，表裡沒有列。

看得出來的：

- **TipTap 以外的 19 個 suite**（收集的文字合計 999 KB）：載入時 240 KB；新的 block 而文字看過的 553 KB（55%，其中 98% 段落快取命中）：framework 把 DOM 重做一遍，文字還是那些。同一個 block 文字一樣的 63 KB（37 KB 命中；沒命中而 glyph 一樣的 26 KB，NewsSite-Next 16、CodeMirror 9）。同一個 block 文字改了一部分的只有 7 KB（0.7%），頭尾相同的 3 KB。
- **TipTap**（2.44 MB）：26 次更新裡有 10 次把整份文件（約 260 個 block、244 KB）重新收集。`Long` 那一步換一份新的 DOM（新的 block、文字看過，0.97 MB）；`Highlight` 那一步是全選之後 `setBold()`（同一個 block、文字一樣，1.22 MB），字型換了，glyph 不一樣，本來就要重新 shaping。兩步的 shaping 結果都和這段文字上一次的不同（一次粗體、一次不是，輪流），所以表裡幾乎沒有命中；和上上次的相同，但段落快取放不下兩份文件。同一個 block 文字改了一部分的只有 2 KB。
- **在 block 上留住上一次的結果**（Blink 的 `ReusingTextShaper`：同一個 block、item 的文字和字型沒變的沿用）在 Speedometer 上能多沿用的：19 個 suite 合計約 30 KB（3%：沒命中而 glyph 一樣的 26，改了一部分而頭尾相同的 3），TipTap 沒有。不值得為它改 box tree。Chrome 在 TipTap 上也是兩步都整份重新 shaping（上面「和 Chrome 的對照」），差距是每個字元、每個字的成本，不是重做的次數。
- **斷行和內容寬度做的次數比收集的多**：19 個 suite 斷行的文字是收集的 2.1 倍（NewsSite 兩個 2.6、2.7 倍，Complex-DOM 的 1.5 倍），算內容寬度的是 1.8 倍：幾乎每個行內內容都被問了內容寬度，NewsSite 平均兩次。TipTap 各 0.9 倍（每個 block 一次）。

