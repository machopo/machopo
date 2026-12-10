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
- Chrome 的 item 在 300 段以上停在 468 個（合成的頁面上是 4900 px 左右的內容：畫面 900 加上往外擴的），Gutenberg 是 178 個。它的 paint 階段還是慢慢長（59 萬 px 時顏色 2.4、移動 14.2 ms）：後來查了換顏色的，是記錄那一步每個子盒子判斷一次（`progress.md` 的 4b）；移動的沒有查。
- 只算 main thread；compositor thread 收 display list 的那一側沒有量。
- Gutenberg 的頁面高度兩邊差 180 px（字型的度量不同）。

## 三家怎麼限制畫的範圍

2026-12-09 讀的，各 repo 的 main。

**Chromium**

- `third_party/blink/renderer/platform/graphics/paint/cull_rect.cc`
  - `CullRect::CanExpandForScroll`：`GetCompositedScrollingPreference() == kNotPreferred`、`!UserScrollable()`、內容不比容器大，三種都回 false。
  - `CullRect::ApplyScrollTranslation`：不能擴的，`rect_.Intersect(container_rect)` 之後套上捲動位移就結束。能擴的從容器的矩形開始（不看外面的 clip），往外擴 `LocalPixelDistanceToExpand`（`features::kCullRectPixelDistanceToExpand` 乘上比例；預設值後來查了，是 4000，README 的第 16 條），兩個軸都能捲時各減半、一個軸用不完的給另一個，不超過可以捲的範圍，最後和內容的矩形取交集。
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

## 三家怎麼知道一個盒子畫到哪裡

2026-12-09 讀三家 `main` 的原始碼（檔名在「參考資料」）。沒讀到的寫明。

### 盒子連同裡面的範圍（ink overflow）

| | 存在哪裡 | 從哪裡算 | 什麼時候算 | paint 怎麼用 |
| --- | --- | --- | --- | --- |
| Blink | fragment 上（`PhysicalBoxFragment::ink_overflow_`，行內的在 `FragmentItem`），自己的和裡面的分開存；沒有超出時不佔空間，小的存在一個指標的大小裡 | 自己的原點 | layout 之後、pre-paint 之前，有標記的才算（`PaintLayer::UpdateDescendantDependentFlags` 呼叫 `RecalcVisualOverflow`）：只改 outline、陰影的 style 不重新 layout，fragment 沿用，所以另外走一趟、改在原本的 fragment 上（`GetMutableForPainting`） | `BoxFragmentPainter::ShouldPaint` 拿 `InkOverflowRect()` 和 cull rect 比，不相交就整個不畫；每個行內的 item、每個子 fragment 再各比一次；一行一行只比 block 方向 |
| WebKit | 盒子上（`RenderBox` 的 `RenderOverflow`，有超出才配置）；行內的每個 display box 和每一行各有 `inkOverflow` | 自己的原點 | layout 的最後（`RenderBlock::computeOverflow`） | `BlockPainter::isVisualContentClippedOut` 拿 `visualOverflowRect()` 和 `paintInfo.rect` 比；行內用 `InlineContent::boxesForRect` 從平均行高估出第幾行、再往兩邊找 |
| Firefox | frame 上：四邊各超出多少，小的直接存在 frame 裡（`mInkOverflowDeltas`），大的另外配置 | 自己的原點 | reflow 的最後（`FinishAndStoreOverflow`）；只影響範圍的 style 改變走 `UpdateOverflow`，不 reflow | `nsIFrame::BuildDisplayListForChild` 之前拿 `aChild->InkOverflowRect()` 和 dirty rect 比；block 的每一行各有 `InkOverflowRect()`，行多時用 line cursor 直接跳到第一行 |

- 三家都存在盒子（fragment）上、從自己的原點算、由下往上合。沒有哪一家存絕對位置，也沒有哪一家不存。
- Blink 的 `RecalcContentsInkOverflow` 跳過自己是 self-painting layer 的子 fragment：layer 另外照 layer tree 走，各有自己的 cull rect。裁內容的盒子的 `InkOverflowRect()` 只算自己的（有 `overflow-clip-margin` 時多那一圈）。
- 子盒子哪些不算、平移表達不了的怎麼辦：下一節。

### 平移表達不了的子孫

2026-12-09 讀三家 `main` 的原始碼（檔名在「參考資料」）：不是平移的 transform、`position: fixed`、sticky、compositor 會動的子孫，算不算進祖先的 ink，paint 時怎麼判斷它們。

| | 祖先的 ink 算不算 | paint 時怎麼判斷它 | 不裁或放寬的地方 |
| --- | --- | --- | --- |
| Blink | 不算有 self-painting layer 的子孫（`PhysicalBoxFragment::RecalcContentsInkOverflow` 跳過 `HasSelfPaintingLayer()`）：定位的四種、transform、stacking context（含 `will-change` 和正在跑的 transform 動畫）都有這種 layer（`LayoutBox::LayerTypeRequired`、`LayoutObject::IsStacked`）。算進去的只平移，不經過 transform。自己的和裡面的分開存 | 每個 layer 拿自己的 cull rect 比自己的和裡面的範圍（`PaintLayerPainter::Paint`）；都不相交時只是不畫自己，子 layer 照樣一個一個看，只有兩軸都裁、底下沒有跑出去的定位盒子時整個跳過。layer 裡沒有 layer 的盒子一次判斷整棵（`BoxFragmentPainter::ShouldPaint`，判斷時才套 filter）。cull rect 從 containing block 的 layer 反方向映射過 transform 進來；fixed 從 `LayoutView` 的開始；sticky 照目前的位移，compositor 移動它時不更新 cull rect | 會移動像素的 filter、perspective、正在跑的 transform 動畫：無限大（`CullRectUpdater` 的 `ShouldUseInfiniteCullRect`）。`will-change: transform`、3D、sticky 這類合成理由：往外放寬一段（`CullRect::ApplyPaintProperties`） |
| WebKit | 不算有 self-painting layer 的子孫（`RenderBox::addOverflowWithRendererOffset`，自己有 filter 時例外）；fixed 不算，absolute 也一定有 layer，只算進 layout overflow。例外是有自己 layer 的 float：算進去，layer 不畫自己時 block 不必重新 layout。盒子自己的含陰影、border-image、outline、filter | 每個 layer 判斷自己的範圍（`intersectsDamageRect`，範圍是 `visualOverflowRect`），子 layer 全部照樣走（`paintList`）；layer 裡的盒子照 ink 跳過（`BlockPainter::isVisualContentClippedOut`）。transform 把 dirty rect 用反矩陣映射、那個 layer 當新的 root，不可逆就整個不畫；fixed 不映射、換成 fixed 的 clip；sticky 的 layer 位置帶著目前的位移，捲動時更新 | 合成的 layer 畫 GraphicsLayer 要的那一塊；transform 動畫的範圍（`setAnimationExtent`）怎麼影響畫的範圍，讀的檔案裡沒有 |
| Firefox | 都算：transform 之後的是映射四個角的外框（3D 也映射，限制在有限範圍）；absolute 算進 containing block；fixed 不算進任何祖先，viewport 也不算；sticky 的 ink 算原位和目前黏住的位置，main thread 捲動之後重算祖先的。存的是套過 filter 的範圍 | 進 child 前拿它的 ink 比 dirty rect（`nsIFrame::DescendIntoChild`）；out-of-flow 另外拿自己的 ink 比 containing block 當時的 rect，相交的話沿 placeholder 一路強制往下走。transform 把 dirty rect 用反矩陣投影回去，不可逆就是空的；fixed 從 viewport（或 displayport）開始 | compositor 上跑 transform 動畫的 ink 放寬 32 px，可能整個 prerender（有上限）；filter 把 dirty rect 放大成它需要的來源範圍；preserve-3d 強制往下走 |

- Blink 和 WebKit 一樣：會讓位置不只是平移的子孫都有自己的 layer，祖先的 ink 不算它們，paint 時一個一個 layer 判斷。Firefox 全部算進祖先，但 fixed 例外，out-of-flow 也另外判斷，所以「祖先的一次判斷就跳過整棵」也只涵蓋它自己是 containing block 的部分。
- machopo 的 paint 照 Blink 的 `PaintLayer` 分：`is_stacked`（定位的四種，或 stacking context：transform、opacity、filter、clip-path、z-index、containment、sticky）的盒子在 stacking context 的清單裡另外畫（`stacking_children`），不跟著父盒子的那幾趟。所以上面四種在 machopo 都是這一種。
- `stacking_children` 找這些盒子時，每次走過 stacking context 底下所有的 fragment：cull rect 縮短不了這一趟。第 18 條改成只走通往它們的路（「找 stacked 的盒子」）。
- machopo 沒有在 compositor 上跑的動畫；compositor 會動的只有捲動，和跟著捲動的 sticky、fixed。scrollable overflow（`Reach`）不算 fixed，不看 transform。

### 文字的 ink

| | 怎麼算 | 什麼時候 | 省掉的情況 |
| --- | --- | --- | --- |
| Blink | 每個 glyph 的 bounds（`ShapeResultView::ComputeInkBounds`：一次向 Skia 問一整批 glyph，`BoundsForGlyphs`），加上 shaping 的位移，再和文字的框取聯集；之後加 stroke、裝飾線、emphasis mark、陰影（`InkOverflow::ComputeTextInkOverflow`） | 和盒子的一起（layout 之後） | 沒有超出文字的框時不存（`HasOverflow` 為 false 回 `nullopt`） |
| WebKit | 量寬度時順便算 glyph 的 bounds（`GlyphOverflow::computeBounds`），只留上下超出 ascent 和 descent 多少（夾在 31 和 7 px，到頂的事後重算）；一行的第一個和最後一個文字框另外算左右（`glyphOverflowInInlineDirection`） | layout（量寬度時） | 走簡單路徑、又不是網頁字型的文字不算，當成沒有超出（`textBoxMayHaveGlyphOverflow`） |
| Firefox | `LOOSE_INK_EXTENTS`：字型的框（advance × ascent 和 descent）和每個 glyph 的範圍取聯集。glyph 的範圍每個字型一份快取（`gfxGlyphExtents`），其中「ink 在字型的框裡」的 glyph 只存寬度；合成的斜體另外放寬 | reflow（`nsTextFrame::ReflowText` 的 `BreakAndMeasureText`） | `text-rendering: optimizeSpeed`（不設 `TEXT_NEED_BOUNDING_BOX`）、又不是網頁字型、又沒有 detailed glyph 時只用字型的框 |

- 三家預設都讀 glyph 真正的範圍，各有快取或省略的條件。沒有哪一家用字級的固定倍數，也沒有哪一家用字型自己報的 bounding box。
- glyph 範圍的快取（2026-12-09 讀的）：
  - Blink：`SimpleFontData` 一份，它的 key 是 `FontPlatformData`：字型（連同軸的值）、字級、合成的粗體、合成的斜體（`FontPlatformData::operator==`；建 `SkFont` 時 `setEmbolden`、`setSkewX`）。precise bounds 存在它上面（`PreciseBoundsForGlyph` 的 `glyph_to_precise_bounds_map_`），批次的 `BoundsForGlyphs` 問 Skia（`SkFontGetBoundsForGlyphs`；Skia 那一側的快取沒有讀）。
  - WebKit（Skia 的那一版，`FontSkia.cpp`；Mac 的 CoreText 那一版沒有讀）：`Font` 一份 `m_glyphToBoundsMap`（`FontInlines.h` 的 `boundsForGlyph`），`Font` 建的時候帶字級、合成的粗體和斜體，範圍從 `SkFont::getBounds` 來。
  - Firefox：`gfxFont`（它的 `gfxFontStyle` 有字級和 synthesis）每個 app units 的比例一份 `gfxGlyphExtents`（`GetOrCreateGlyphExtents`），SVG glyph 和 COLRv1 有自己的算法（`SetupGlyphExtents`）。合成的斜體不在快取裡：量完一整段之後才把框放寬（`gfxFont::Measure`）；合成的粗體是畫兩次錯開、advance 加寬（`PostShapingFixup`），快取的是原本的 glyph。
- canvas 的 `fillText` 的範圍（2026-12-09 讀的）：
  - Blink：每次畫都算 glyph 的範圍（`BaseRenderingContext2D::DrawTextInternal`：`ShapedText::ComputeGlyphBoundsForRange`，或 `PlainTextPainter::ComputeInlineSize` 帶出的 bounds），交給 `Canvas2DRecorderContext::Draw`：加上陰影之後整個在 clip 外就不記（`ComputeDirtyRect` 回 false），不然當 dirty rect（`WillDraw` → `DidDraw`；之後怎麼用沒有讀）。
  - WebKit：從字型的 metrics 估，不讀 glyph（`drawTextUnchecked`：左右各放寬半個字型的高、上面加 line gap、高是行距，stroke 再放寬；註解說和 Windows GDI 的估法一樣）。沒有陰影時整個在 clip 外就不畫，不然當 dirty rect（`willUpdateContents`），也是 filter 的範圍。
  - Firefox：要用的時候才算 glyph 的範圍（`TIGHT_INK_EXTENTS`）：有陰影或 filter 時當暫存的範圍（`NeedToCalculateBounds`），canvas 還沒有整個要重畫時給 fill 當重畫的範圍（`RedrawUser`）；stroke、陰影、filter 整個 canvas 重畫。
  - machopo：`fillText` 的 op 範圍（字級的固定倍數）沒有人讀。canvas 記的 op 不帶 visual rect、畫的時候整份都畫（`DisplayItemList::push` 給 `None`），Vello 不看 `DrawGlyphs` 的 `bounds`，canvas 沒有 dirty rect，陰影和 filter 的 layer 不設範圍。
- 省略時的假設都是「ink 在 ascent 和 descent 之間」，不另外放寬。
- Skia 那一側 glyph bounds 的快取沒有讀。
- 誰讀文字的 ink（2026-12-09 讀的）：Blink 的 occlusion test（`IntersectionObserver` 的可見判斷，`HitTestForOcclusion`）帶 `kHitTestVisualOverflow`，文字的 item 在這時照 `FragmentItem::ComputeTextBoundsRectForHitTest` 給 `SelfInkOverflowRect`（glyph 的 ink 加上 item 的框），一般的 hit test 才是 item 的框。
- 放不放寬（2026-12-09 讀的）：`ComputeTextInkOverflow` 把 glyph 的範圍 `EnclosingRect` 到 LayoutUnit（1/64 px），不取整到像素（`ExpandEdgesToPixelBoundaries` 在盒子的那幾個函式裡）；SVG 的文字照 item 的 transform 映射之後才取整到像素（`SetSvgTextInkOverflow`）。raster invalidation 照 paint chunk 的 `RasterEffectOutset` 放寬半個或一個像素，只有 `LayoutBox` 有小數的 visual effect outset 時（`VisualRectOutsetForRasterEffects`）、`LayoutSVGShape` 有描邊時設，文字沒有。

### 文字 fragment 的 ink：什麼時候算、怎麼存

2026-12-09 讀的。

| | 什麼時候算 | 怎麼算 | 怎麼存 |
| --- | --- | --- | --- |
| Blink | 文字的 item 在 layout 時重建、標成還沒算（`kNotSet`），layout 之後、pre-paint 之前算一次（`FragmentItem::RecalcInkOverflow`；註解：會改到 ink 的都會重新 layout） | 每個 glyph 的範圍合起來（`InkOverflow::ComputeTextInkOverflow`） | 沒超出文字的框就不存；超出的四邊各一個 `uint16_t`（1/64 px，最多約 1023 px），放在一個指標的大小裡；更大的另外配置（`ink_overflow.h` 的 `SmallRawValue`） |
| WebKit | 建 inline item、量寬度時（`InlineItemsBuilder` 的 `nonWhitespaceContentWidth`，`GlyphOverflow::computeBounds`） | 上下超出多少（夾在 31 和 7 px，到頂的事後重算）；一行的頭尾另算左右（`glyphOverflowInInlineDirection`）；走簡單路徑、又不是網頁字型的文字不算 | 每個 display box 一個 `FloatRect m_inkOverflow`，另外各一個 `uint8_t` 存上下超出（`InlineDisplayBox.h`） |
| Firefox | reflow 時每個 text frame 一次（`nsTextFrame::ReflowText`） | 字型的框和每個 glyph 的範圍取聯集（`LOOSE_INK_EXTENTS`） | 四邊各一個 `uint8_t`（app unit，最多 254，約 4 CSS px）直接放在 frame 裡，更大的另外配置（`nsIFrame.h` 的 `InkOverflowDeltas`） |

大小：machopo 的 `TextFragment` 144 bytes（2026-12-09 量的，`size_of`；`LineFragment` 160、`BoxFragment` 344），其中 glyph 的那一段（`TextGlyphs`）40、cluster 的快取（`OnceLock`）、`text-overflow` 的欄位、來源的範圍各十幾到二十幾 bytes。Blink 的 `FragmentItem` 照欄位算是 56 到 72 bytes（`SameSizeAsFragmentItem`：兩個 Oilpan 指標加上文字的起訖、矩形、8 bytes 的 `InkOverflow`、一個指標、兩個 `wtf_size_t`、旗標；多少看 Oilpan 的指標有沒有壓縮），少用的放在 `rare_data` 另外配置。所以 8 bytes 的 ink 在 Blink 是一成多，16 bytes 的矩形在 machopo 是一成。

### machopo 現在

- 每個 display item 已經有 `visual_rect`，raster 的 invalidation、layer 的範圍、hit test 都用它。文字的原本是文字的框（advance × ascent 和 descent）左右各放寬一個字級、上下各半個（`paint` 的 `glyph_reach`）：glyph 畫到這之外的，可能被 layer 的範圍切掉或沒有重畫。第 1 段換成 fragment 的 ink。
- 讀 glyph 外框的碼原本在 `raster`（canvas 的 `measureText` 用），每次把外框畫一遍，沒有快取，`text` 和 `layout` 拿不到；第 1 段搬到 `text`（`GlyphInk`）。
- canvas 的 `fillText` 的 op 範圍也是字級的固定倍數（`canvas` 的 `text_ops`：左右一個字級、上下半個）。
- `TextFragment` 的 glyph 是段落的 shaped text 的一段（`TextGlyphs::Shaped`），建 fragment 時原本不走 glyph，paint 畫的時候才排出位置；第 1 段起每一行做完時走一次量 ink（不留下位置）。
- 只影響 paint 的 style 改變也重建那個盒子的 fragment（`mark_needs_fragment`），所以建 fragment 時算的範圍不會過期，不需要 Blink 那樣另外一趟。
- scrollable overflow 已經照同樣的方式存在 fragment 上（`reach`，`Reach::of_box`）。

## 使用者捲得動的容器：兩邊現在怎麼做

2026-12-09 讀的（machopo `db5b22bc`；Chromium `main` 的 `cull_rect.cc`、`cull_rect_updater.cc`、`third_party/blink/common/features.cc`、`cc/layers/recording_source.cc`、`picture_layer.cc`、`picture_layer_impl.cc`）。

### Blink 和 cc

- 往外擴 `kCullRectPixelDistanceToExpand`：預設 4000 px（Android 和 Fuchsia 2000），乘上 `1 + (DPR − 1) × kCullRectExpansionDPRCoef`（預設 1），再乘上 root 到這個空間的近似最小縮放（`SourceToDestinationApproximateMinimumScale`）。
- `CullRect::ApplyScrollTranslation`（2026-12-10 讀的）：能擴的（`CanExpandForScroll`：使用者捲得動、有東西可捲、不是不偏好合成的 select 和 input）從容器的矩形開始，不管外面的 clip；兩個軸都能捲時各減半，一個軸超出能捲的範圍的那一份給另一個；每個軸夾在最小值和能捲的範圍之間，最後和內容的矩形取交集。
- 「changed enough」是 `kCullRectChangedEnoughDistance`，預設 512 px：捲動超過這麼多才換 cull rect。最少擴 2 倍（1024），註解寫的理由是不讓沒畫的範圍在重新 paint 之前捲進 scrollport。
- 小的捲動容器（scrollport 的面積 ≤ 100000 px²、不是 root scroller）只擴最小的；它的「changed enough」（`kSmallScrollerChangedEnoughDistance`）也是 512，所以一樣是 1024。
- 512、1024 也乘上同一個比例，面積乘它的平方（`ChangedEnoughMinimumDistance`、`IsSmallScroller`）；DPR 是 local root 的文件的（`CullRectUpdater` 的 `ExpansionRatio`）。Blink 的空間是 device pixel，這個比例預設就是 DPR，所以換成 CSS px 就是 4000、512、1024 px 和 100000 px²（2026-12-10 實作時確認）。
- 「不是 root scroller」是 global root scroller：`IsSmallScroller` 看 scroll translation 的 `RequiresCompositingForRootScroller`，`CompositingReasonFinder::RequiresCompositingForRootScroller` 只給 `IsGlobalRootScroller()` 的（最上層 main frame 的）。跨 process 的子 frame 的 viewport 小的話也只擴最小的（2026-12-10 讀的）。
- 什麼時候換（2026-12-10 讀的）：`CullRectUpdater::PaintPropertiesChanged` 在 transform、clip、捲動的 property 改變，或捲得夠遠時標記。捲得夠遠（`CullRect::HasScrolledEnough`）從上次換 cull rect 時的位移算起：容器不能擴時任何位移都算；不然兩個軸都不到 512 px 不算，cull rect 已經包住整個內容不算，往 cull rect 沒碰到的內容邊緣捲才算。算出新的之後（`ChangedEnough`）：沒擴的那個軸有任何改變就換；舊的包住新的不換；舊的往外 512 px 包不住新的就換；新的碰到舊的沒碰到的內容邊緣也換。layer 本來就要重畫時順便換成目前的（`ShouldProactivelyUpdate`）。
- transform：cull rect 用 `GeometryMapper::SourceToDestinationRect` 映射到 transform 底下的空間；compositor 會動的 transform（`RequiresCullRectExpansion`）和捲動一樣往外擴。
- 不裁（infinite）的：會移動像素的 filter 底下（`ShouldUseInfiniteCullRect`：filter 的輸入可能在 cull rect 外面而輸出在裡面）、有 perspective 的子樹、canvas 的子樹。`cull_rect.cc` 的註解也寫著 effect 不處理。
- cc 的 layer 知道只記錄了哪裡：`RecordingSource` 的 `recorded_bounds_` 是 layer 的範圍和 display list 的 bounds 的交集；變了時新露出來的和不再有的兩塊都算 invalidation（`UpdateInvalidationForRecordedBounds`）；`PictureLayerImpl` 的 quad 和 `recorded_bounds` 取交集，外面不畫。`PictureLayerImpl::ComputeCheckerboardedNeedsRecord` 算看得到的範圍裡有沒有還沒記錄的：display list 裡由 raster 捲動的容器（`raster_inducing_scrolls`），和可見範圍相交的，scrollport 不在它記錄的範圍（`ScrollingContentsCullRect`）裡；或 layer 沒被遮住、有記錄的可見範圍不在 `CalculateCullRectInLayerSpace()` 裡。
- 它的結果（2026-12-10 讀的）：`LayerTreeHostImpl` 每個 frame 記成 `checkerboarded_needs_record`。在 `kNewContentForCheckerboardedScrolls` 底下，正在捲動時設 `prioritize_new_content_due_to_checkerboarding_`（「每次捲動」的模式設了就留到捲完，「每個 frame」的模式每個 frame 重算）；`ProxyImpl::RenewTreePriority` 因此不進 smoothness 優先（`avoid_entering_smoothness`），讓 main thread 新畫的內容早點上畫面。另外交給 `SubmitInfo` 當量測。

### Firefox 和 WebKit

2026-12-10 讀的（Firefox `main` 的 `modules/libpref/init/StaticPrefList.yaml`、`gfx/layers/apz/src/AsyncPanZoomController.cpp`、`layout/base/DisplayPortUtils.cpp`、`layout/generic/ScrollContainerFrame.cpp`；WebKit `main` 的 `platform/graphics/ca/TileController.{h,mm}`、`platform/graphics/TiledBacking.h`）。

- Firefox 的 displayport 是 composition 的大小乘上倍數（`CalculateDisplayPortSize`）：速度在 `apz.min_skate_speed` 以下用 stationary 的，以上用 skate 的；縱向兩種在桌面都是 3.5、Android 是 1.5，橫向靜止 1.5、捲動中 1.25。倍數超過 1 的部分再除以對齊的倍數（每個軸是容器的 screen 大小 ÷ 250，夾在 1 到 8；`GetDisplayportAlignmentMultiplier`），照速度偏移，換成四邊的 margin。layout 那邊把 scrollport 加上 margin，對齊到 128 乘上對齊的倍數的格線、再多一格（`DisplayPortUtils`；註解：WebRender 移動 displayport 比較貴，對齊得大就少移動），最後夾在能捲的範圍裡。800×600、DPR 1、靜止時：縱向倍數 1 + 2.5 ÷ 2.4 ≈ 2.04，約 1225 px，對齊到 307 px 的格線後是 1536 px。
- Firefox 的 paint skipping（`apz.paint_skipping.enabled`，預設開；`ScrollContainerFrame` 捲動時）：對齊過的 displayport 沒變，而且捲動是 APZ 做的（或 APZ 接得了），就不重畫，只把捲動的位置帶過去；有 perspective、`background-attachment: local`、filter 裡有 out-of-flow 的照樣重畫。
- WebKit 不先記錄、直接畫 tile：主 frame 的 tile 涵蓋可見範圍寬的 2 倍、高的 3 倍（`adjustTileCoverageForDesktopPageScrolling`，註解：長頁面、縱向捲動比較常見；可見範圍一次跳開時只有可見範圍），其他 layer 照捲動的速度預測位置，往捲動的方向多一個 tile（512 device px，`kDefaultTileSize`），停著時四邊各多半個（`adjustTileCoverageWithScrollingVelocity`），記憶體緊時只有可見範圍；不在視窗裡時都只有可見範圍。

### machopo

- compositor 捲的位移已經隨 `BeginMainFrame`（和每個轉給 main thread 的輸入）回到 main thread（`SyncedScrollOffset`）。只有捲動的 frame 沿用上一次的 paint（`FrameWidget::painted`）：要加的判斷就在這裡。
- 成為 layer 的捲動容器用沒捲的 pre-paint 畫（`PrePaint::unscrolled`），內容在自己的空間裡：cull rect 是 scrollport 移到目前的位移、再往外擴。
- tile：還沒 raster 好的不畫，露出後面的底色。raster 的範圍主 frame 是 viewport 往外一個 viewport 的長邊，子 frame 是看得到的部分往外 256 CSS px。「捲得比畫得快」現在在 raster 這一層就有。
- `PictureLayer` 不知道 display list 只涵蓋哪裡。不加的話，raster 的 invalidation 會把被裁掉的 item 當成不見了，把那些 tile 重畫成空的。
- main thread 的 hit test（`paint::hit_test`、`hit_test_all`）走 fragment tree 和 pre-paint，不讀 artifact：不受裁的影響。debug build 有交叉檢查（`assert_recorded`）比 paint 記錄的 hit test 對象和這個走訪，裁了之後兩邊要用同一個 cull rect。
- 給 compositor 的區域（`main_thread_scroll_hit_test_region`、`wheel_event_handler_region`、`frame_attribution_region`）從 artifact 的 hit test 對象來，現在刻意不照 viewport 切（註解：compositor 捲 viewport 不重新 paint，可能把容器帶進來）。裁了之後只有記錄過的範圍有。Blink 的區域也是 paint 時記錄的（照結構推的，沒有逐行讀）。
- 元素的 visual overflow（`VisualOverflow::of`，遮擋的判斷用）也從 artifact 來。
- compositor（`compositor` crate）在 renderer 這個 process 裡，交給 Viz 的是 quad：這一段不改 `protocol` 和 Viz。

## cull rect 什麼時候算、存在哪裡

2026-12-09 讀的（README 的第 10 條）。

**Blink 2021 年以前：paint 時算**（tag `86.0.4240.198` 的 `paint_layer_painter.cc`）

- `PaintLayerPainter::PaintLayerContents` 先呼叫 `AdjustForPaintProperties`：`painting_info.cull_rect` 在 root layer 的空間裡，沿 property tree 從 root layer 的 transform 映射到這個 layer 的（`CullRect::ApplyTransforms`；捲動容器那一段拿上一次的 cull rect 判斷變得夠不夠多）。
- 畫完記下 `SetPreviousPaintResult` 和 `SetPreviousCullRect`。下一次 `ShouldRepaintSubsequence`：上次是 `kMayBeClippedByCullRect`，而且 cull rect 和記下的不同，就不整塊沿用。

**Blink 2021 年起：paint 之前另外一趟**（crbug 1046544；Gerrit 2629653「Update cull rect before paint」2021-01、2615578「Use calculated cull rect during paint」2021-02、2662397「Enable CullRectUpdate for CompositeAfterPaint」2021-03）

- commit 訊息寫的理由：2629653 是「mainly for CompositeAfterPaint to fix the issue of always repainting on scroll. By updating cull rect before paint, we know which layer will change cull rect and needs repaint」，也「avoid whole subtree repaint on clip change」；2662397 是「avoids unnecessary repaint on composited scroll」。
- 現在（`main` 的 `cull_rect_updater.{h,cc}`）：pre-paint 的階段走 `PaintLayer` 樹，cull rect 和內容的 cull rect 存在每個 layer 的 `FragmentData`。transform、clip、捲動改變時 `PaintPropertiesChanged` 標 `NeedsCullRectUpdate`，只更新標了的和底下的（`force_update_children`）。cull rect 變了而且上次是 `kMayBeClippedByCullRect` 就 `SetNeedsRepaint`，沿 painting container 往上標記（`PaintLayer::MarkPaintingContainerChainForNeedsRepaint`），所在的 stacking context 不整塊沿用。
- 「可能被裁」怎麼來（`main` 的 `paint_layer_painter.cc`、`paint_layer.cc`）：stacked 的 layer 自己或內容的範圍沒有整個在 cull rect 裡，或子 layer 回報了，就是 `kMayBeClippedByCullRect`（`PaintLayerPainter::Paint` 最後 `SetPreviousPaintResult`）。不 stacked 的 `overflow: hidden` 盒子有 `kOverflowClipPaintLayer`（`LayoutBox::LayerTypeRequired`），不自己畫：`Paint` 一開頭遇到不自己畫、底下也沒有自己畫的 layer 就回去，結果停在建構時的 `kMayBeClippedByCullRect`。

**WebKit**（`RenderLayer.cpp`、`paint/BlockPainter.cpp`）：paint 時每個 layer 從 root layer 算 clip 和要畫的範圍（`collectFragments` 呼叫 `calculateRects`，有 `ClipRectsCache`），layer 裡往下傳 `PaintInfo::rect`。

**Firefox**（`layout/generic/nsIFrame.cpp`、`layout/painting/nsDisplayList.{h,cpp}`）：建 display list 時往下傳 visible 和 dirty rect，子 frame 的 ink overflow 不相交就不進去（`DescendIntoChild`）。out-of-flow 的 frame 在 placeholder 的位置建，用的是 containing block 先存下的範圍和 clip（`OutOfFlowDisplayData`）。

**machopo**

- 每個盒子在 pre-paint 的紀錄上有自己的 property tree 狀態（`PrePaint::properties`）；`local` 含自己的 transform、`clip`、`clip-path`、opacity 和 filter。out-of-flow 的盒子被當成 containing block 的子盒子走，狀態裡是 containing block 的 clip。
- pre-paint 是增量的：輸入一樣的子樹整棵沿用，捲動和 sticky 的位移在走完之後直接改 matrix（`pre_paint_frame_tree`）。存在紀錄上的 cull rect 會因此過期。
- 沒有 `PaintLayer` 這種物件：paint 照 stacking context 走，一個 stacking context 的子樹走五趟。
- 成為 layer 的只有使用者捲得動的捲動容器和 canvas（`layerize`）；transform 和動畫都畫在所在的 layer 裡。transform 是 2D 仿射。

## cull rect 變了時沿用什麼

2026-12-09 讀的（README 的第 11 條）。

**Blink：上次可能被裁的才重畫**

- M47（tag `47.0.2526.111` 的 `PaintLayerPainter.cpp`）：子 layer 整塊沿用（`SubsequenceRecorder::useCachedSubsequenceIfPossible`）的條件是不用重畫、捲動位移的累計沒變，不比 paint 的範圍。會裁的 layer（`hasOverflowClip() || hasClip()`）底下的子 layer 都不沿用（`disableChildSubsequenceCache`，SPv2 例外）。
- M50（tag `50.0.2661.102`）：`shouldRepaintSubsequence` 另外比 clip（`previousPaintingClipRects`）、捲動位移的累計和 paint 的範圍。範圍的那一項：上次是 `MayBeClippedByPaintDirtyRect`、`previousPaintDirtyRect()` 和這次的不同才重畫，上次整個畫完（`FullyPainted`）的照舊沿用。
- M63（tag `63.0.3239.132`）：多一個條件，`RuntimeEnabledFeatures::PaintUnderInvalidationCheckingEnabled()` 時範圍一變就重畫。註解：「When PaintUnderInvalidationChecking is enabled, always repaint the subsequence when the paint rect changes because we will strictly match new and cached subsequences. Normally we can reuse the cached fully painted subsequence even if we would partially paint this time.」
  - 加的是 Gerrit 661379（2017-09-12，crbug 755478，「Fix false-positive of under-invalidation checking」）。
  - commit 訊息：整個畫完的 subsequence 在 interest rect 改變時不重畫，因為結果還能用；但這讓嚴格比對新舊 subsequence 的 checking 誤報。
- 同一版 composited layer 畫的範圍（`CompositedLayerMapping.cpp`）：
  - interest rect 是可見範圍往外 `kPixelDistanceToRecord` 4000 px（`RecomputeInterestRect`）。
  - 新的超出舊的往外 `kMinimumDistanceBeforeRepaint` 512 px 的範圍、或碰到 layer 新的一邊，才換（`InterestRectChangedEnoughToRepaint`）。
- M86（tag `86.0.4240.198` 的 `paint_layer_painter.cc`）：一樣的條件，名字換成 `kMayBeClippedByCullRect`、`PreviousCullRect()`。
- 現在（`main` 的 `cull_rect_updater.cc`）：
  - `SetFragmentCullRect`：cull rect 和 `FragmentData` 記著的不同時呼叫 `SetLayerNeedsRepaintOnCullRectChange`。上次是 `kMayBeClippedByCullRect`，或開了 checking，才 `SetNeedsRepaint`。
  - `ShouldUseInfiniteCullRect`：沒有直接合成理由的 transform 底下、上次整個畫完（`kFullyPainted`）的 layer 不映射 cull rect，直接用無限大的。註解說映射可能比多畫還貴。
- checking 是 runtime flag，預設關：`runtime_enabled_features.json5` 的 `PaintUnderInvalidationChecking` 沒有 `status`，只 `settable_from_internals`。paint invalidation 的 web test 開著它（`web_tests/paint/invalidation/resources/text-based-repaint.js`）。所以 Blink 平常跑的是「整個畫完的照舊沿用」，檢查時跑的是另一條。
- 不 stacked 的 `overflow: hidden` 盒子的 layer 一直是「可能被裁」（上一節），cull rect 一變，所在的 stacking context 就重畫。所以 script 每個 frame 捲這種容器時，Blink 也每次重畫所在的 stacking context。
- 被裁掉的盒子的 caret 不畫：`BoxFragmentPainter::PaintInternal` 在 `!ShouldPaint` 時就回去，在 `PaintCaretsIfNeeded` 之前（`box_fragment_painter.cc`）；ink overflow 不含 caret。

**Firefox：重建容器裡的 display item**

- `ScrollContainerFrame.cpp` 的 `ScrollToImpl`：
  - `schedulePaint` 預設 true。APZ 開著、容器有 displayport、對齊 tile 之後的 displayport 沒變（還有幾個條件）時才跳過 paint，交給 APZ 移。
  - `overflow: hidden` 的容器：兩個軸都 hidden 時 `WantAsyncScroll()` 直接回 false，沒有 displayport（上面的 `DecideScrollableLayer`）。
- `nsIFrame::SchedulePaint`（`nsIFrame.cpp`）經 `InvalidateRenderingObservers` 呼叫 `MarkNeedsDisplayItemRebuild()`，容器標成改過。
- `RetainedDisplayListBuilder.cpp` 的 `PreProcessDisplayList`：上一次的 item，它的 frame 或祖先改過（`AnyContentAncestorModified`）就丟掉、重建。所以 script 捲這種容器時，容器裡的 display item 全部重建。

**WebKit：重畫容器的範圍**

- `RenderLayerScrollableArea.cpp` 的 `scrollTo`：`requiresRepaint` 預設 true，合成捲動的看 `needsRepaintOnCompositedScroll()`。要重畫時呼叫 `repaintUsingContainer(repaintContainer, rectForRepaint)`（註解「Just schedule a full repaint of our object.」），容器的範圍下一次重畫。
- WebKit 有沒有留到下一次、可以沿用的 display list，沒有讀。

**Speedometer**（`third_party.toml` 釘的 `1386415`，`../third_party/speedometer/resources/` 底下）

- 測的步驟裡用 script 捲的：
  - Editor-CodeMirror、Editor-TipTap：`#layout` 在頂端和底部之間切 `#editor` 的 `scrollTop`（`editors/codemirror.html`、`tiptap.html`）。`#editor` 是 `overflow: auto`（`editors/style.css`），`Long` 把長的文字放進去之後才捲得動。
  - NewsSite-Next、NewsSite-Nuxt：換頁（`NavigateToUS` 等）時把 `#page` 捲回頂端（`newssite/news-next/src/partials/layout/layout.jsx`、`news-nuxt/composables/scroll-behavior.js`；Nuxt 的網址帶 hash 時改成 `scrollIntoView`）。`.page` 是 `overflow-x: hidden`（`news-site-css/src/css/layout.css`），y 方向算成 `auto`。
- 其他是框架的程式，只在特定情況跑：
  - Angular 的 `ViewportScroller`、Vue router 的 `scrollBehavior` 在換頁時捲視窗。TodoMVC 的步驟（加、完成、刪除項目）不換頁。
  - jQuery 的 `scrollTop` 是給 app 呼叫的函式。
  - React 在 commit 之後把 focus 還給原本的元素，focus 之前讀的祖先的捲動位置，focus 之後寫回去（`restoreSelection`）。focus 沒有捲動時，寫的是一樣的值。
- `#editor` 和 `#page` 是使用者捲得動的容器，捲得動時成為 layer，捲它們不改變 cull rect（第 3 段）。
- suite 在 `scrolling="no"` 的 iframe 裡（上面的 `benchmark-runner.mjs`），iframe 的 viewport 照樣裁，但測的步驟不捲它。
- 以上是讀程式的結果，沒有跑過確認。

## 比 cull rect 的成本和 compositor 怎麼認 layer

2026-12-10 讀的（README 的第 13、14 條），都是 `main` 的。

**Blink**

- `PaintController`（`paint_controller.cc`）：subsequence 存成 `SubsequencesData`：`tree` 照 paint 的順序存每個 subsequence 的起訖 chunk，`map` 從 client 找它在 `tree` 的位置。整塊沿用（`UseCachedSubsequenceIfPossible`）時 item 整段搬過來（`AppendSubsequenceByMoving`），再從它在 `tree` 的下一個往後掃，起點還在它的範圍裡的都是裡面的 subsequence，照搬進新的 `tree` 和 `map`（「Keep descendant subsequence entries」）。不比 cull rect。
- `CullRectUpdater`（`cull_rect_updater.cc`）：`UpdateInternal` 一開始，起點的 layer 和底下都沒標 `NeedsCullRectUpdate`、也沒有要重畫的，就直接返回。`PaintPropertiesChanged` 在 transform、clip、捲動的 property 改變（`kChangedOnlySimpleValues` 以上）或捲得夠遠（`HasScrolledEnough`）時標 layer；不是 layer 的物件改了 property 而有子物件時，標它所在的 layer 的 `ForcesChildrenCullRectUpdate`。另外的情況：SVG 隱藏的容器底下不更新；LayoutView 的 overflow clip 變了時，fixed 的子 layer 要更新；subframe（`SetCullRectNeedsUpdateForFrames`）；`ShouldUseInfiniteCullRect`（參數有 view transition）；`OverriddenCullRectScope` 暫時換 cull rect、結束時還原。
- `PaintArtifactCompositor`（`paint_artifact_compositor.cc`、`pending_layer.cc`）：
  - 對上次的 layer：`OldPendingLayerMatcher::Find` 從上次對到的下一個開始繞一圈，找第一個 `PendingLayer::Matches` 的：比要不要自己一個 layer、compositing 的種類、canvas 的 id 和第一個 paint chunk（`FirstPaintChunk().Matches`）。找不到就是新的 layer。
  - 分 layer（`Layerizer::LayerizeGroup`）：新的 pending layer 從最後一個往前找（最多 `layer_merge_distance_limit_` 個）能 `Merge` 進去的，可能重疊（`MightOverlap`）就停、標成 `kOverlap`。第一個用到某個 directly composited transform 的不往前找。
- `ViewPainter::PaintBoxDecorationBackground`（`view_painter.cc`）：在捲動內容的空間畫背景時（`IsPaintingBackgroundInContentsSpace`）一定以 view 的背景的 client 和 `kDocumentBackground` 開一個 chunk（`ScopedPaintChunkProperties`），沒有背景要畫也記 hit test 的資料；所以 root layer 的第一個 chunk 一直是它，`PendingLayer::Matches` 比第一個 chunk 時 root layer 一直對得上。

**WebKit**（`RenderLayer.cpp`）：compositing layer 是 `RenderLayer` 的 `RenderLayerBacking`（`ensureBacking` 建），跟著元素。

**Firefox**（`gfx/wr/webrender/src/tile_cache/mod.rs`）：picture cache 的 key 是 `SliceId`，「the index of the slice as it was created during scene building」。

## 找 stacked 的盒子

2026-12-10 讀的（README 的第 18 條），都是 `main` 的。

**Blink**

- z-order 清單只在 stacking context 的 layer 上（`PaintLayerStackingNode`）。`RebuildZOrderLists` 走子 layer（`CollectLayers`；不是 layer 的物件不走）：stacked 的照 z-index 的正負放進兩張清單，遇到 stacking context 不往下，最後照 `EffectiveZIndex` 穩定排序。
- 什麼時候重建：加入或拿掉 layer（`PaintLayer::AddChild`、`RemoveChild` 呼叫 `DirtyStackingContextZOrderLists`），或 style 改變讓它變成或不再是 stacking context、stacked，或 z-index、`order` 變了（`PaintLayerStackingNode::StyleDidChange`），清單清掉、標髒；用到時才重建（`UpdateZOrderLists`）。
- 重畫一個 layer 時（`PaintLayerPainter::PaintChildren`）：底下沒有 self-painting layer 就直接返回（`HasSelfPaintingLayerDescendant`），不然照清單（`PaintLayerPaintOrderIterator`）一個一個畫子 layer，每個先看能不能整塊沿用（`UseCachedSubsequenceIfPossible`）。
- LayoutNG 的 fragment 記著底下有沒有要在 float phase 畫的 float（`PhysicalFragment::HasFloatingDescendantsForPaint`），`BoxFragmentPainter::PaintFloatingChildren` 跳過沒有的子 fragment。layer 上另有「曾經有過」的旗標，沒有的 layer 跳過那個 phase（`NeedsPaintPhaseDescendantOutlines`、`NeedsPaintPhaseFloat`：paint invalidation 時設，不清掉）。

**WebKit**（`RenderLayer.cpp`）

- `rebuildZOrderLists` 呼叫 `collectLayers`：走子 layer，normal flow 的 layer 不放進清單，遇到 stacking context 不往下。`dirtyZOrderLists` 清掉清單、標 `m_zOrderListsDirty`（註解：「Ideally, we'd only dirty if the lists changed」），`updateLayerListsIfNeeded` 用到時重建。

**Firefox**（`layout/generic/nsIFrame.cpp`、`layout/painting/nsDisplayList.cpp`）

- 沒有 layer 樹。建 display list 時（`BuildDisplayListForChild`）把定位的和 stacking context 收進 `PositionedDescendants()`；不是 stacking context 的定位盒子把它底下收到的往上交（`extraPositionedDescendants`）。stacking context 最後照 CSS 2 Appendix E 把六張清單接起來，定位的那張先穩定排序（`nsDisplayListCollection::SerializeWithCorrectZOrder`、`SortByZOrder`）。
- 被裁掉的子樹裡的 out-of-flow：每次建的時候，和 dirty rect 相交的 out-of-flow 從它往上（經過 placeholder）的每個 frame 標 `NS_FRAME_FORCE_DISPLAY_LIST_DESCEND_INTO`（`MarkFrameForDisplay`），走訪時進標了的（`DescendIntoChild`），建完清掉。

**machopo**（第 3 段段尾那次 `--against --sample` 留下的取樣，沒有重跑；一個樣本約 0.02 ms／iteration）

- `stacking_children` 在 paint 裡 90 個樣本：ES6-Webpack-Complex-DOM 27、React-Complex-DOM 29（各是它們 `paint_with` 的 26%、29%），其他的加起來 34。DOM 的 hit test（`dom_api::geometry::element_at`）裡另有 17 個，幾乎都在 NewsSite。float 和 outline 那兩趟合計 7 和 10 個，不用處理。
- ES6-Webpack 三次合計 84 個裡：71 個在它自己（走樹，`collect` 被 inline），8 個在 `ClipPath::eq`（`is_stacking_context` 讀的），5 個在排序；React 是 85 個裡 66、14、5。
- 這兩個用 `big-dom.css`：外面那一大片 DOM 的 `.tree-area` 是 `overflow-y: scroll`、不是 stacking context，裡面的盒子在 root stacking context 裡；另外四個 Complex-DOM（Angular、Lit、Preact、Svelte）用 `big-dom-with-stacking-context-scrollable.css`，多了 `isolation: isolate`。todo 清單的 `.main` 是 `position: relative; z-index: 2`（`app.css`），每一步都變，祖先跟著換成新的 fragment，root stacking context 每一步重走。
- 723 個 tree item 每個有 3 個定位的盒子（Spectrum 的 `.spectrum-TreeView-itemLink:before` 是 absolute，`itemIndicator` 是 relative 加 `z-index: 1`，`itemLabel` 是 relative），巢狀的 `.spectrum-TreeView` 也是 relative；其他 Spectrum 元件（按鈕、checkbox、文字框）大多也定位。
- 照 ES6-Webpack 的 HTML 粗估（class 對到定位的規則；行內元素和 SVG 的內容不算盒子）：root stacking context 約 3300 個盒子，約 2500 個是 stacked。現在進去 2579 個、看 3313 個子盒子；有「底下有沒有」的 bit 時進去 1021 個，看的子盒子還是 3294 個（每個要讀它的 bit）。

## 參考資料

- Chromium：`cull_rect.cc`、`cull_rect_updater.cc`、`paint_layer_painter.cc`、`paint_layer.cc`、`paint_controller.cc`、`local_frame_view.cc`（<https://chromium.googlesource.com/chromium/src>）。
- Firefox：`ScrollContainerFrame.cpp`（<https://github.com/mozilla-firefox/firefox>）。
- cull rect 什麼時候算：Chromium tag `86.0.4240.198` 的 `core/paint/paint_layer_painter.cc`、`paint_layer.{h,cc}`，`main` 的 `core/paint/cull_rect_updater.{h,cc}`、`paint_layer_painter.cc`、`paint_layer.cc`，Gerrit 的 change 2629653、2615578、2662397（<https://chromium-review.googlesource.com>）；WebKit 的 `rendering/RenderLayer.cpp`、`paint/BlockPainter.cpp`；Firefox 的 `layout/generic/nsIFrame.cpp`、`layout/painting/nsDisplayList.{h,cpp}`、`RetainedDisplayListBuilder.cpp`。
- WebKit：`RenderLayer.cpp`（<https://github.com/WebKit/WebKit>）。
- 平移表達不了的子孫：Blink 的 `core/layout/physical_box_fragment.cc`、`layout_box.cc`、`layout_object.h`、`core/paint/paint_layer.cc`、`paint_layer_painter.cc`、`box_fragment_painter.cc`、`cull_rect_updater.cc`、`core/style/computed_style.{h,cc}`、`platform/graphics/paint/cull_rect.{h,cc}`、`transform_paint_property_node.{h,cc}`、`platform/graphics/compositing_reasons.h`；WebKit 的 `rendering/RenderBox.cpp`、`RenderBlock.cpp`、`RenderBlockFlow.cpp`、`RenderLayer.cpp`、`RenderBoxModelObject.cpp`、`RenderLayerModelObject.cpp`、`RenderLayerBacking.cpp`、`RenderObject.h`、`RenderElementInlines.h`、`paint/BlockPainter.cpp`、`paint/PaintTransformScope.h`；Firefox 的 `layout/generic/nsIFrame.cpp`、`nsContainerFrame.cpp`、`AbsoluteContainingBlock.cpp`、`nsBlockFrame.cpp`、`ViewportFrame.{h,cpp}`、`StickyScrollContainer.cpp`、`layout/painting/nsDisplayList.{h,cpp}`、`layout/base/nsLayoutUtils.cpp`、`layout/svg/SVGIntegrationUtils.cpp`。
- cull rect 變了時沿用什麼：Chromium tag `47.0.2526.111`、`50.0.2661.102`、`63.0.3239.132` 的 `third_party/WebKit/Source/core/paint/PaintLayerPainter.cpp`，`63.0.3239.132` 的 `core/paint/compositing/CompositedLayerMapping.cpp`，`86.0.4240.198` 的 `third_party/blink/renderer/core/paint/paint_layer_painter.cc`，`main` 的 `core/paint/cull_rect_updater.cc`、`box_fragment_painter.cc`、`platform/runtime_enabled_features.json5`、`web_tests/paint/invalidation/resources/text-based-repaint.js`，Gerrit 的 change 661379；Firefox 的 `layout/generic/ScrollContainerFrame.cpp`、`nsIFrame.cpp`、`layout/painting/RetainedDisplayListBuilder.cpp`；WebKit 的 `rendering/RenderLayerScrollableArea.cpp`；Speedometer（<https://github.com/WebKit/Speedometer>）`1386415` 的 `../third_party/speedometer/resources/tests.mjs`，同一個目錄的 `editors/`、`newssite/`、`todomvc/`。
- 使用者捲得動的容器、找 stacked 的盒子（2026-12-10）：Chromium 的 `platform/graphics/paint/cull_rect.cc`、`core/paint/cull_rect_updater.cc`、`paint_layer_stacking_node.cc`、`paint_layer_paint_order_iterator.cc`、`paint_layer_painter.cc`、`paint_layer.{h,cc}`、`box_fragment_painter.cc`、`core/layout/physical_fragment.h`、`cc/layers/picture_layer_impl.cc`、`cc/trees/layer_tree_host_impl.{h,cc}`、`proxy_impl.cc`；Firefox 的 `modules/libpref/init/StaticPrefList.yaml`、`gfx/layers/apz/src/AsyncPanZoomController.cpp`、`layout/base/DisplayPortUtils.cpp`、`layout/generic/ScrollContainerFrame.cpp`、`nsIFrame.cpp`、`layout/painting/nsDisplayList.cpp`；WebKit 的 `platform/graphics/ca/TileController.{h,mm}`、`platform/graphics/TiledBacking.h`、`rendering/RenderLayer.cpp`；Speedometer 的 `../third_party/speedometer/resources/todomvc/` 裡 Complex-DOM 的樣式和 ES6-Webpack 的 `index.html`。
- 盒子和文字的 ink 範圍：Blink 的 `platform/fonts/simple_font_data.cc`、`platform/fonts/font_platform_data.{h,cc}`、`core/layout/inline/fragment_item.{h,cc}`、WebKit 的 `platform/graphics/Font.h`、`FontInlines.h`、`skia/FontSkia.cpp`、`layout/formattingContexts/inline/display/InlineDisplayBox.h`、Firefox 的 `layout/generic/nsIFrame.h`、`dom/canvas/CanvasRenderingContext2D.{h,cpp}`、WebKit 的 `html/canvas/CanvasRenderingContext2DBase.cpp`、Blink 的 `modules/canvas/canvas2d/base_rendering_context_2d.{h,cc}`、`canvas_2d_recorder_context.h`、`core/layout/ink_overflow.{h,cc}`、`core/layout/physical_box_fragment.cc`、`core/paint/paint_layer.cc`、`core/paint/box_fragment_painter.cc`、`platform/fonts/font.cc`、`platform/fonts/shaping/shape_result_view.cc`；WebKit 的 `rendering/RenderOverflow.h`、`rendering/RenderBlock.cpp`、`rendering/paint/BlockPainter.cpp`、`layout/integration/inline/LayoutIntegrationInlineContent.cpp`、`LayoutIntegrationInlineContentBuilder.cpp`、`layout/formattingContexts/inline/InlineItemsBuilder.cpp`、`display/InlineDisplayContentBuilder.cpp`；Firefox 的 `layout/generic/nsIFrame.cpp`、`nsBlockFrame.cpp`、`nsTextFrame.cpp`、`gfx/thebes/gfxFont.{h,cpp}`。
