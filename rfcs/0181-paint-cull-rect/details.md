# RFC 0181 的細節：paint 只記錄看得到的範圍（cull rect）

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 每次 paint 記錄多少

2026-12-09，machopo `e0840126`（`perf` profile）加上暫時的計數，Chrome for Testing 152.0.7977.82，`bench.py speedometer --trace`，20 個 suite 各 10 個 iteration。只算 runner 計時的區間裡的 paint，每個 iteration 的合計。

- machopo：`paint_with` 結束時把這次的數字寫成 trace 的一個 mark（item 總數、不是從上一次拿的 item、走過的盒子、重畫的盒子、stacking context 和其中整塊沿用的、hit test 的對象）。計數量完還原，沒有留在程式裡。
- Chromium：`PaintController::commitNewDisplayItems` 這個 trace event 的 `num_non_cached_new_items`（`blink,benchmark` 這個 category，工具本來就錄）。

| suite | machopo：item | 新記錄的 | 走過的盒子 | 重畫的盒子 | stacking context | 整塊沿用的 | `Paint` 的時間（ms） | Chromium：新記錄的 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| TodoMVC-JavaScript-ES5 | 769 | 605 | 763 | 541 | 475 | 147 | 0.67 | 58 |
| TodoMVC-JavaScript-ES6-Webpack-Complex-DOM | 3210 | 775 | 789 | 629 | 3710 | 3375 | 2.48 | 52 |
| TodoMVC-WebComponents | 837 | 554 | 1098 | 757 | 896 | 255 | 0.88 | 58 |
| TodoMVC-React-Complex-DOM | 3145 | 704 | 795 | 632 | 3715 | 3378 | 2.44 | 54 |
| TodoMVC-React-Redux | 633 | 468 | 774 | 551 | 485 | 150 | 0.73 | 60 |
| TodoMVC-Backbone | 440 | 374 | 478 | 455 | 285 | 49 | 0.41 | 58 |
| TodoMVC-Angular-Complex-DOM | 3144 | 709 | 783 | 629 | 497 | 162 | 1.48 | 54 |
| TodoMVC-Vue | 935 | 770 | 1174 | 951 | 685 | 150 | 0.90 | 60 |
| TodoMVC-jQuery | 641 | 583 | 873 | 850 | 483 | 48 | 0.67 | 68 |
| TodoMVC-Preact-Complex-DOM | 3146 | 709 | 783 | 629 | 497 | 162 | 1.51 | 54 |
| TodoMVC-Svelte-Complex-DOM | 3152 | 715 | 783 | 629 | 497 | 162 | 1.62 | 54 |
| TodoMVC-Lit-Complex-DOM | 3194 | 679 | 989 | 750 | 498 | 162 | 1.48 | 64 |
| NewsSite-Next | 2237 | 2194 | 2371 | 2316 | 875 | 13 | 1.80 | 1507 |
| NewsSite-Nuxt | 2250 | 2175 | 2310 | 2235 | 866 | 44 | 1.94 | 1462 |
| Editor-CodeMirror | 471 | 415 | 282 | 236 | 54 | 25 | 0.37 | 402 |
| Editor-TipTap | 4053 | 4007 | 624 | 582 | 44 | 15 | 3.09 | 488 |
| Charts-observable-plot | 2166 | 2082 | 88 | 36 | 63 | 29 | 0.56 | 1958 |
| Charts-chartjs | 126 | 43 | 62 | 30 | 63 | 30 | 0.26 | 16 |
| React-Stockcharts-SVG | 2781 | 2729 | 58 | 23 | 69 | 39 | 0.61 | 821 |
| Perf-Dashboard | 485 | 282 | 324 | 239 | 234 | 119 | 0.52 | 140 |

怎麼讀：

- 兩邊的 item 不是同一個粒度（一個盒子、一段文字各切成幾個 item 不一樣），所以看的是比例和它跟著什麼變，不是逐項相等。
- TodoMVC 的 12 個 suite 上 machopo 是 Chromium 的 6 到 15 倍；一個 iteration 是三次 paint（加 100 項、全部完成、全部刪掉）。TodoMVC-Preact-Complex-DOM 的三次，machopo 是 1114 個 item 裡新的 311、1215 裡 381、817 裡 17；Chromium 每次的清單約 380 到 394 個 item，新的 10 到 23。加 100 項那一次 machopo 新記錄 311 個（每個 todo 約 3 個），Chromium 約 20 個：差的倍數就是文件的高度和看得到的高度的比。
- Editor-TipTap：machopo 記錄整份文件的文字，Chromium 只記錄看得到的。
- Charts 和 Stockcharts 的內容都在畫面裡，裁不到（React-Stockcharts-SVG 的差是 SVG 的 item 怎麼切，和這份 RFC 無關）。
- TodoMVC-JavaScript-ES6-Webpack-Complex-DOM 和 TodoMVC-React-Complex-DOM 的 stacking context 是其他 Complex-DOM 的七倍（一次 paint 約 1240 個），幾乎都整塊沿用，但 `Paint` 多 1 ms：整塊沿用一個 stacking context 也有固定的成本。沒有再查。

## 實驗

2026-12-09，丟掉不留。在 `Painter` 的四個地方（stacking context、背景、float、文字和 outline 各階段往下走之前）加一個判斷：盒子在它的 transform 空間裡的 `y` 大於 900 就跳過它和它裡面的（suite 的 iframe 高 600，頁面都沒有捲動）。用環境變數開關，同一個執行檔量兩種。

這是上限，不是預估：

- 只裁下面，不算真的交集；沒有算子樹畫到哪裡（假設子孫都在父盒子的下面）。
- 沿用時不比 cull rect。
- 有捲動的頁面上會裁錯（Speedometer 的 suite 裡哪些步驟捲動沒有查；NewsSite 可能有）。

裁了之後的計數（每個 iteration）：Complex-DOM 的 suite 新記錄的 item 約 710 → 約 101（Chromium 54），走過的盒子 783 → 135；Editor-TipTap 4007 → 177；NewsSite-Next 2194 → 252。

trace 上 paint 階段的 self time（ms／iteration，開著 trace；pre-paint、記錄、分 layer、給 compositor 的區域合在一起）：

| suite | 沒有 cull | 有 cull | 差 |
| --- | ---: | ---: | ---: |
| TodoMVC-JavaScript-ES5 | 1.35 | 0.73 | −0.62 |
| TodoMVC-JavaScript-ES6-Webpack-Complex-DOM | 3.71 | 2.23 | −1.48 |
| TodoMVC-WebComponents | 2.11 | 1.11 | −1.00 |
| TodoMVC-React-Complex-DOM | 3.68 | 2.23 | −1.46 |
| TodoMVC-React-Redux | 1.20 | 0.72 | −0.49 |
| TodoMVC-Backbone | 0.80 | 0.55 | −0.25 |
| TodoMVC-Angular-Complex-DOM | 3.09 | 1.42 | −1.67 |
| TodoMVC-Vue | 2.01 | 1.02 | −0.99 |
| TodoMVC-jQuery | 1.35 | 0.70 | −0.65 |
| TodoMVC-Preact-Complex-DOM | 2.75 | 1.39 | −1.36 |
| TodoMVC-Svelte-Complex-DOM | 2.77 | 1.41 | −1.36 |
| TodoMVC-Lit-Complex-DOM | 2.78 | 1.44 | −1.35 |
| NewsSite-Next | 5.56 | 4.03 | −1.52 |
| NewsSite-Nuxt | 5.01 | 2.75 | −2.26 |
| Editor-CodeMirror | 0.71 | 0.65 | −0.06 |
| Editor-TipTap | 3.75 | 0.59 | −3.16 |
| Charts-observable-plot | 1.88 | 1.90 | +0.02 |
| Charts-chartjs | 0.51 | 0.53 | +0.02 |
| React-Stockcharts-SVG | 1.65 | 1.67 | +0.02 |
| Perf-Dashboard | 1.06 | 1.06 | +0.00 |
| 合計 | 47.8 | 28.1 | −19.7 |

不開 trace 的時間（`bench.py speedometer --browser machopo`，10 個 iteration，沒有 cull 和有 cull 輪流各三輪；每個 suite 是每輪的中位數的三輪中位數，括號裡是三輪的範圍，ms）：

| suite | 沒有 cull | 有 cull | 差 | 比值 |
| --- | ---: | ---: | ---: | ---: |
| TodoMVC-JavaScript-ES5 | 26.1（25.8–28.0） | 26.0（25.1–26.4） | −0.0 | 0.998 |
| TodoMVC-JavaScript-ES6-Webpack-Complex-DOM | 36.8（36.7–37.4） | 35.3（34.3–35.3） | −1.5 | 0.959 |
| TodoMVC-WebComponents | 17.3（16.9–17.3） | 15.7（15.6–15.8） | −1.6 | 0.908 |
| TodoMVC-React-Complex-DOM | 29.1（29.0–30.2） | 27.9（27.8–28.6） | −1.2 | 0.959 |
| TodoMVC-React-Redux | 27.3（27.1–27.9） | 26.5（26.3–27.2） | −0.9 | 0.969 |
| TodoMVC-Backbone | 21.3（20.2–21.4） | 20.4（20.4–21.3） | −0.9 | 0.958 |
| TodoMVC-Angular-Complex-DOM | 28.9（27.4–29.2） | 26.7（26.4–27.3） | −2.2 | 0.922 |
| TodoMVC-Vue | 19.4（18.8–19.5） | 17.7（17.7–18.2） | −1.7 | 0.912 |
| TodoMVC-jQuery | 88.1（87.3–89.1） | 86.9（85.2–87.8） | −1.2 | 0.987 |
| TodoMVC-Preact-Complex-DOM | 13.8（13.7–14.1） | 12.0（12.0–12.5） | −1.8 | 0.870 |
| TodoMVC-Svelte-Complex-DOM | 13.0（12.8–13.3） | 11.5（11.4–11.8） | −1.5 | 0.888 |
| TodoMVC-Lit-Complex-DOM | 18.2（17.8–18.7） | 16.4（16.4–16.8） | −1.8 | 0.901 |
| NewsSite-Next | 59.9（58.2–61.8） | 59.0（58.7–59.6） | −0.9 | 0.985 |
| NewsSite-Nuxt | 49.8（49.4–50.2） | 47.8（46.8–48.1） | −2.0 | 0.960 |
| Editor-CodeMirror | 19.5（19.4–20.3） | 19.8（19.5–20.6） | +0.3 | 1.015 |
| Editor-TipTap | 34.0（33.9–34.6） | 30.2（29.6–30.3） | −3.7 | 0.891 |
| Charts-observable-plot | 36.1（36.1–36.3） | 35.6（34.8–35.8） | −0.5 | 0.986 |
| Charts-chartjs | 58.2（55.2–62.2） | 59.4（58.2–60.7） | +1.3 | 1.022 |
| React-Stockcharts-SVG | 76.3（74.4–76.6） | 77.3（76.3–78.2） | +1.0 | 1.012 |
| Perf-Dashboard | 47.4（46.7–47.7） | 46.7（46.6–47.7） | −0.7 | 0.984 |
| 合計 | 720.5 | 699.0 | −21.5 | 幾何平均 0.953 |

三輪各自的合計：沒有 cull 724.2、725.4、713.5，有 cull 704.9、698.6、694.6。Charts-chartjs 和 React-Stockcharts-SVG 的內容裁不到，它們的 +1 ms 在三輪的範圍裡。

## 長的頁面

2026-12-09，machopo `fdc57b2d`（`perf` profile）加上同樣的暫時的計數，Chrome for Testing 152.0.7977.82，兩邊 headless、視窗 1200×900，頁面是主 frame 的文件。量測的頁面和腳本不在 repo 裡（丟掉不留）。

- **合成的頁面**：N 段文字（每段兩三行，裡面一個 `<b>` 和一個連結），每十段一個有邊框和背景的盒子；N 是 30、300、3000、10000。
- **Gutenberg 的一本書**：`tests/sites/gutenberg-28885/` 的副本，結尾多載入量測的 script。
- 頁首加兩個 20 px 的盒子。暖機 20 個 frame 之後量 60 個，每個 frame 在 `requestAnimationFrame` 裡改一件事：
  - **顏色**：一個盒子的背景在紅和藍之間換（只影響 paint）。
  - **移動**：另一個盒子在 `display: none` 和 `block` 之間換（底下全部移動 20 px）。
- 讀 trace 上 renderer 的 main thread 在量測區間裡各階段的 self time，除以 60；item 數是每次 paint 的（machopo 的計數、Chromium 的 `current_display_list_size`）。

每個 frame 的 ms（開著 trace）：

| 頁面 | 改什麼 | 高度（px） | 元素 | machopo：item | 新記錄的 | paint | layout 和 box tree | Chrome：item | 新記錄的 | paint | layout |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 合成的 30 段 | 顏色 | 1,814 | 98 | 208 | 1 | 0.22 | 0.02 | 178 | 2 | 0.26 | 0.00 |
| | 移動 | | | 208 | 208 | 0.27 | 0.02 | 178 | 177 | 0.81 | 0.14 |
| 合成的 300 段 | 顏色 | 17,744 | 881 | 2,071 | 1 | 1.10 | 0.02 | 468 | 2 | 0.47 | 0.00 |
| | 移動 | | | 2,071 | 2,071 | 1.88 | 0.04 | 468 | 467 | 1.72 | 0.17 |
| 合成的 3000 段 | 顏色 | 177,044 | 8,711 | 20,701 | 1 | 6.94 | 0.02 | 468 | 2 | 0.88 | 0.00 |
| | 移動 | | | 20,701 | 20,701 | 13.60 | 0.05 | 468 | 467 | 4.53 | 0.34 |
| 合成的 10000 段 | 顏色 | 590,044 | 29,011 | 69,001 | 1 | 25.76 | 0.03 | 468 | 2 | 2.37 | 0.00 |
| | 移動 | | | 69,001 | 69,001 | 48.54 | 0.05 | 468 | 467 | 14.18 | 0.69 |
| Gutenberg | 顏色 | 55,893 | 2,449 | 2,819 | 3 | 1.82 | 0.32 | 178 | 2 | 0.83 | 0.00 |
| | 移動 | | | 2,819 | 2,819 | 3.35 | 1.03 | 178 | 177 | 1.86 | 2.06 |

machopo 的 paint 階段照 slice 分（ms）：

| 頁面 | 改什麼 | `Paint`（記錄） | `PaintArtifactCompositor::Update`（分 layer） | `PrePaint` |
| --- | --- | ---: | ---: | ---: |
| 合成的 300 段 | 顏色 | 0.51 | 0.57 | 0.01 |
| | 移動 | 1.41 | 0.38 | 0.09 |
| 合成的 3000 段 | 顏色 | 3.31 | 3.61 | 0.01 |
| | 移動 | 8.84 | 4.18 | 0.57 |
| 合成的 10000 段 | 顏色 | 12.15 | 13.59 | 0.01 |
| | 移動 | 29.77 | 16.97 | 1.79 |
| Gutenberg | 顏色 | 1.14 | 0.56 | 0.12 |
| | 移動 | 2.51 | 0.55 | 0.29 |

怎麼讀：

- 「顏色」那一列 machopo 只新記錄 1 個 item，`Paint` 和 `Update` 還是各佔一半、都跟著文件走：一個是把沿用的 item 複製到新的 artifact，一個是有變的 layer 整份重建 display list。pre-paint 不跟著走（沒變的子樹不走）。
- 「移動」時每個盒子的位置都變了，machopo 全部重畫；pre-paint 這時才跟著文件走，59 萬 px 是 1.8 ms，比記錄的 29.8 ms 小很多。
- Chrome 的 item 在 300 段以上停在 468 個（合成的頁面上是 4900 px 左右的內容：畫面 900 加上往外擴的），Gutenberg 是 178 個。它的 paint 階段還是慢慢長（59 萬 px 時顏色 2.4、移動 14.2 ms），哪一步在長沒有查。
- 只算 main thread；compositor thread 收 display list 的那一側沒有量。
- Gutenberg 的頁面高度兩邊差 180 px（字型的度量不同）。

## 三家怎麼限制畫的範圍

2026-12-09 讀的，各 repo 的 main。

**Chromium**

- `third_party/blink/renderer/platform/graphics/paint/cull_rect.cc`
  - `CullRect::CanExpandForScroll`：`GetCompositedScrollingPreference() == kNotPreferred`、`!UserScrollable()`、內容不比容器大，三種都回 false。
  - `CullRect::ApplyScrollTranslation`：不能擴的，`rect_.Intersect(container_rect)` 之後套上捲動位移就結束。能擴的從容器的矩形開始（不看外面的 clip），往外擴 `LocalPixelDistanceToExpand`（`features::kCullRectPixelDistanceToExpand` 乘上比例；預設值沒有查），兩個軸都能捲時各減半、一個軸用不完的給另一個，不超過可以捲的範圍，最後和內容的矩形取交集。
  - 小的容器（面積不超過 100000 px²、不是 root scroller）用最小的擴張（`kSmallScrollerChangedEnoughDistance` 512 的兩倍）。
- `third_party/blink/renderer/core/paint/cull_rect_updater.cc`
  - `ExpansionRatio`：`1 + (device pixel ratio − 1) × kCullRectExpansionDPRCoef`。
  - `SetLayerNeedsRepaintOnCullRectChange`：cull rect 變了時，`PreviousPaintResult() == kMayBeClippedByCullRect` 的 layer 才 `SetNeedsRepaint`。
- `third_party/blink/renderer/core/paint/paint_layer_painter.cc`、`paint_layer.cc`
  - 能整塊沿用的是 stacked 的 layer（`SupportsSubsequenceCaching`），條件是 `!SelfOrDescendantNeedsRepaint()`。
- `third_party/blink/renderer/platform/graphics/paint/paint_controller.cc`
  - `CommitNewDisplayItems` 的 trace event 帶 `current_display_list_size` 和 `num_non_cached_new_items`。

**Firefox**

- `layout/generic/ScrollContainerFrame.cpp`
  - `BuildDisplayList`：`visibleRect` 和 `dirtyRect` 先和 `effectiveScrollPort` 取交集，再呼叫 `DecideScrollableLayer`。
  - `DecideScrollableLayer`：`AsyncPanZoomEnabled` 而且 `WantAsyncScroll()` 的容器有 displayport，dirty rect 換成它；其他的維持 scrollport 裡的那一塊。

**WebKit**

- `Source/WebCore/rendering/RenderLayer.cpp`
  - `updatePaintingInfoForFragments`：每個 fragment 的 `shouldPaintContent` 要過 `intersectsDamageRect(layerBounds, dirtyBackgroundRect, …)`。
- 沒有讀的：block 的子盒子怎麼照 dirty rect 跳過（`RenderBlock` 的 paint 已經不在 `RenderBlock.cpp`）、合成的 layer 的 tile 涵蓋多大。

**Speedometer**

- runner 的 `benchmark-runner.mjs`：`frame.setAttribute("scrolling", "no")`。

## 參考資料

- Chromium：`cull_rect.cc`、`cull_rect_updater.cc`、`paint_layer_painter.cc`、`paint_layer.cc`、`paint_controller.cc`、`local_frame_view.cc`（<https://chromium.googlesource.com/chromium/src>）。
- Firefox：`ScrollContainerFrame.cpp`（<https://github.com/mozilla-firefox/firefox>）。
- WebKit：`RenderLayer.cpp`（<https://github.com/WebKit/WebKit>）。
