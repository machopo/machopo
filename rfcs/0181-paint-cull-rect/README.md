# RFC 0181：paint 只記錄看得到的範圍（cull rect）

- 開始日期：2026-12-09
- 狀態：🚧 已排程：2026-12-09
- 細節：`details.md`；進度：`progress.md`

## 摘要

machopo 每次 paint 把整份文件都記錄成 display item，所以 paint 的成本跟著文件的大小走，不是跟著畫面的大小。量到兩件事：

- **Speedometer**：runner 把 suite 放在 `scrolling="no"` 的 iframe 裡，100 個 todo 只看得到十個左右。Chromium 只記錄看得到的，machopo 記錄全部，TodoMVC 類的 suite 每個 iteration 新記錄的 item 是 Chromium 的 6 到 15 倍。粗略的實驗（可見範圍以下的盒子直接不畫）量到整套 720.5 → 699.0 ms，幾何平均 −4.7%（上限）。
- **長的頁面**：每個 frame 只換一個 20 px 的盒子的顏色，machopo 在 paint 上花的時間和文件的長度成正比：高 1.8 萬 px 的頁面 1.1 ms，17.7 萬 px 是 6.9 ms，59 萬 px 是 25.8 ms（超過一個 frame）；Chrome 是 0.5、0.9、2.4 ms，它記錄的 item 停在 468 個（可見範圍前後約 4000 px）。

**目標是 Blink 的整套 cull rect（下面的 B），分兩段做**（2026-12-09 確認）。第 1 段只照「不重新 paint 就不會動」的 clip 裁（使用者捲不動的容器）：不需要新的機制，Speedometer 的差距全部在這裡。第 2 段擴到使用者捲得動的容器和主 frame 的 viewport：可見範圍往外多記錄一段，捲得夠遠時重新 paint。兩段用同一套 cull rect，第 1 段不寫死「只有捲不動的」。

## 動機

### Speedometer

2026-12-09 從 trace 數每次 paint 記錄了多少（20 個 suite 各 10 個 iteration，計時區間裡；machopo 加了暫時的計數，Chromium 讀 `PaintController::commitNewDisplayItems` 的 `num_non_cached_new_items`；完整的表在 `details.md` 的「每次 paint 記錄多少」）：

| suite（每個 iteration） | machopo 新記錄的 item | Chromium 新記錄的 item | machopo 走過的盒子 |
| --- | ---: | ---: | ---: |
| Complex-DOM 的六個 | 679–775 | 52–64 | 783–989 |
| 其他的 TodoMVC 六個 | 374–770 | 58–68 | 478–1174 |
| NewsSite 兩個 | 約 2180 | 約 1480 | 約 2340 |
| Editor-TipTap | 4007 | 488 | 624 |

原因（讀原始碼）：

- Speedometer 的 runner 建 iframe 時設 `scrolling="no"`（它的 `benchmark-runner.mjs`）。iframe 是 800×600，TodoMVC 加完 100 項之後文件高約 6400 px（TodoMVC-WebComponents）。
- Blink 的 cull rect 對使用者捲不動的容器就是容器看得到的那一塊：`CullRect::CanExpandForScroll` 在 `!scroll.UserScrollable()` 時回 false，`ApplyScrollTranslation` 只和容器的矩形取交集、不往外擴。所以它每次只記錄看得到的十個左右的 todo。
- machopo 沒有 cull rect（`docs/limitations.md` 記著）：整份文件都走、都記錄。使用者捲不動的容器在 machopo 已經不是 layer、畫在所在的 layer 裡、被自己的 clip 裁掉，記錄下來的那九成 raster 時也用不到。

粗略的實驗（`details.md` 的「實驗」；同一個執行檔用環境變數開關，輪流各量三輪）：

| | 沒有 cull | 有 cull | 差 |
| --- | ---: | ---: | ---: |
| 20 個 suite 合計（各 suite 三輪中位數的和，ms） | 720.5 | 699.0 | −21.5 |
| 幾何平均 | | | −4.7% |
| trace 上 paint 階段合計（ms／iteration） | 47.8 | 28.1 | −19.7 |

三輪的範圍分得開的有 11 個 suite：Complex-DOM 的六個（−1.2 到 −2.2 ms，−4% 到 −13%）、TodoMVC-WebComponents（−1.6）、TodoMVC-Vue（−1.7）、NewsSite-Nuxt（−2.0）、Editor-TipTap（−3.7）、Charts-observable-plot（−0.5）。Complex-DOM 少的量和它們 paint 這一類對沒有 PGO 的 Chromium 多出來的（+1.3 到 +2.1 ms）差不多一樣大。

### 長的頁面

2026-12-09，主 frame 的文件（使用者捲得動）、視窗 1200×900，每個 frame 改一件小事，量 60 個 frame，trace 上 renderer 的 main thread 每個 frame 在 paint 階段（pre-paint、記錄、分 layer）的時間（`details.md` 的「長的頁面」）：

| 頁面 | 高度（px） | 每次 paint 的 item：machopo | Chrome | 換一個盒子的顏色（ms）：machopo | Chrome | 頁首多出 20 px、底下全部移動（ms）：machopo | Chrome |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 合成的 30 段 | 1,814 | 208 | 178 | 0.22 | 0.26 | 0.27 | 0.81 |
| 合成的 300 段 | 17,744 | 2,071 | 468 | 1.10 | 0.47 | 1.88 | 1.72 |
| 合成的 3000 段 | 177,044 | 20,701 | 468 | 6.94 | 0.88 | 13.60 | 4.53 |
| 合成的 10000 段 | 590,044 | 69,001 | 468 | 25.76 | 2.37 | 48.54 | 14.18 |
| Gutenberg 的一本書 | 55,893 | 2,819 | 178 | 1.82 | 0.83 | 3.35 | 1.86 |

- 文件不到兩個畫面高時兩邊一樣，machopo 還快一點。
- 換顏色那一欄，machopo 新記錄的 item 只有 1 個，其餘都是從上一次沿用的；時間還是跟著文件走，因為沿用的 item 一個一個複製到新的 artifact（`Paint` 12.2 ms），有變的 layer 整份重建 display list（`PaintArtifactCompositor::Update` 13.6 ms；59 萬 px 的那一頁）。
- Chrome 記錄的 item 停在 468 個，時間還是慢慢長（哪一步在長，沒有查），但斜率是 machopo 的十分之一左右。
- 一般長度的文章（一兩萬 px）每個有重畫的 frame 差 0.5 ms 上下，一本書差 1 到 1.5 ms；59 萬 px 的頁面上 machopo 換一個盒子的顏色就超過一個 frame。

### 目標和範圍

目標：

- 第 1 段：被「不重新 paint 就不會動」的 clip 裁掉的盒子不記錄：不走、不產生 display item 和 hit test 的對象。
- 第 2 段：使用者捲得動的容器和主 frame 的 viewport，只記錄可見範圍和它前後的一段；paint 的成本不再跟著文件的長度走。
- 每段量過才留。

**不在範圍內**：

- hit test 的對象每個盒子記一個（Complex-DOM 一次 paint 約 2400 到 2900 個）：裁掉之後跟著變少，本身的設計不動。
- 沿用的 item 從上一次的 artifact 複製（Blink 是搬動）、有變的 layer 整份重建 display list：裁過之後它們的量有上限，這次不改做法。
- Chrome 在長頁面上還跟著文件長的那一段：沒有查是哪一步，第 2 段做完再和它比。

要解決的 `docs/limitations.md` 裡的限制：

- 「paint 沒有 cull rect……」那一條：第 1 段之後改成只剩使用者捲得動的容器和主 frame 的 viewport 不裁，第 2 段之後刪掉。

## 設計概要

網頁看到的行為不變。變的是 paint 做多少工：

- 第 1 段：`overflow: hidden`、`overflow: clip` 的盒子和 `scrolling="no"` 的 iframe 裡，完全在 clip 外面的盒子不記錄。script 捲這種容器（`scrollTop`、`scrollIntoView`、focus）時本來就重新 paint，新露出來的那一段在那次 paint 記錄。
- 第 2 段：`overflow: auto`、`scroll` 的容器和主 frame 的文件只記錄可見範圍和它前後的一段。compositor 照舊自己捲；捲到離記錄的邊緣夠近時 main thread 重新 paint、把範圍往前移。捲得比 main thread 補得快時會先看到沒畫的部分（Chrome 也是）。

對改程式的人：「這個盒子要不要畫」是 paint 走訪時的一個判斷；沿用上一次的 stacking context 時多比一項（上次有沒有東西被裁掉、裁的範圍一不一樣）。第 2 段另外多一條路：捲動位移變了 → cull rect 要不要動 → 要的話重新 paint。

## 詳細設計

### 1. 照不會自己動的 clip 裁

現況（讀程式）：

- `paint::paint_with` 從 `LayoutView` 走整棵 fragment tree；子 frame 的文件在同一次走訪裡畫進同一份 artifact。
- 每個盒子的 property tree 狀態（transform、clip、effect）和它在 transform 空間裡的位置在 pre-paint 的紀錄上（`PrePaint::properties`）。
- 沿用有兩層：整個 stacking context 沒變就整塊拿（`Previous::subsequence`），否則逐個盒子比（`Previous::cached`）。
- fragment 上存著 scrollable overflow；沒有連同子孫的 ink 範圍（陰影、outline、文字超出行框的部分）。

要做的三件事：

1. **cull rect 從 property tree 來**：一個狀態的 cull rect 是它的 clip 鏈上的矩形的交集，往上走到「不重新 paint 也會動」的 transform 為止（成為 layer 的捲動容器的捲動位移、compositor 移動的 sticky、主 frame 的 viewport 的捲動）；第 1 段裡那之上的 clip 不算，第 2 段在這裡接上「往外擴」。同一個狀態的盒子共用一個，一次 paint 裡算一次。不是平移的 transform 底下先不裁。
2. **盒子連同它裡面畫到哪裡**：要跳過整棵子樹，得知道子樹畫的範圍。怎麼得到是第 1 段開始前要決定的事（「待決定」）。
3. **沿用時比 cull rect**：stacking context 記下上次有沒有東西被裁掉和當時的 cull rect；整塊沿用的條件多一項「沒有東西被裁掉，或 cull rect 一樣」（Blink 的 `kMayBeClippedByCullRect`）。

要確認的：

- script 捲 `overflow: hidden` 的容器、`scrolling="no"` 的 iframe 之後，新露出來的內容有畫、hit test 找得到。
- 被裁掉的元素之後要重畫（它的背景圖載入、選取改變）時，不能讓整份文件都不沿用（現在找不到那個元素的盒子時是這樣）。
- 被裁掉的盒子裡的 out-of-flow 盒子、float、stacking context：它們的位置可能在 clip 裡面。
- debug build 的交叉檢查（hit test 的對象和 fragment tree 對得上）要知道哪些盒子被裁掉。

### 2. 使用者捲得動的容器和主 frame 的 viewport

第 1 段做完、量過之後才定細節。已經知道要有的：

- 往外擴多少、兩個軸怎麼分、小的容器要不要少一點（Blink 的做法在「先例」）。
- 捲動位移變了時（compositor 捲的回報給 main thread、script 捲的）判斷 cull rect 要不要動：離記錄的邊緣還遠就不動、不重新 paint。
- compositor 那一側：raster 現在只預畫可見範圍外 256 CSS px，比 paint 往外擴的小很多；捲到沒記錄的地方時畫什麼（底色）要定。
- hit test 和給 compositor 的區域只有記錄過的部分：捲進來、還沒重新 paint 的那一段怎麼處理。

### 測試

- 第 1 段：
  - `paint`：clip 外面的盒子沒有 item 和 hit test 的對象；裡面的、跨在邊上的有；被裁掉的父盒子裡位置在 clip 裡的 out-of-flow 盒子有；成為 layer 的捲動容器和主 frame 裡不裁。
  - `renderer`：script 捲使用者捲不動的容器、子 frame 之後畫面、invalidation 和 hit test；捲回去不重畫沒變的。
  - reftest 和 WPT：`css/css-overflow`、`css/cssom-view`、`css/css-position` 跑過；用得到 `overflow: hidden` 加 script 捲動的 reftest 沒有的話補。
  - mutation test：cull rect 的交集、往上停的條件、沿用時比 cull rect 的條件。
- 第 2 段：捲動之後新的範圍有記錄、舊的沿用；離邊緣還遠時不重新 paint；捲動的情境測試；長頁面的量測重跑一次。
- 量測：每段改之前和之後各錄一次 trace（新記錄的 item 數和 paint 階段的時間）；整套 Speedometer 等使用者要求時跑。

### 分階段

1. 照不會自己動的 clip 裁（上面第 1 節的三件事）。量 Speedometer。
2. 使用者捲得動的容器和主 frame 的 viewport。量長的頁面。

每一段開始前只決定那一段的事。

## 缺點

- paint 的沿用多一個輸入（cull rect）：漏比的話是該畫的沒畫，比配置或效能的錯難發現。
- 第 1 段：script 每個 frame 捲 `overflow: hidden` 的容器時，每個 frame 新露出來的那一段要記錄（現在是整份都在、只重新 raster）。
- 第 2 段：machopo 現在整份都記錄，compositor 捲到哪裡都有內容可以 raster；之後捲得比 main thread 快時會露出沒畫的部分，而且多一條「捲動 → 判斷 → 重新 paint」的路要維護。
- 短的頁面（兩個畫面以內）上沒有效益，只多了判斷。

## 理由和其他做法

- **A：只照不會自己動的 clip 裁**。Speedometer 上的差距全部在這裡；不需要新的機制，compositor 捲動的路不變。一般頁面的主文件使用者捲得動，A 不碰，長頁面上的成本照舊。
- **B：Blink 的整套**（選這個，A 是它的第 1 段）。使用者捲得動的容器和主 frame 的 viewport 也裁，可見範圍往外擴一段，捲得夠遠時重新 paint。paint 的成本有上限，不跟著文件走。代價在「缺點」的第三條。
- **C：不做**。paint 這一類合計已經和沒有 PGO 的 Chromium 持平；但差距集中在對 Chrome 比值最差的幾個 suite，長頁面上是成本跟著文件走，都是「多做了用不到的工」，不是 build 的差別。
- **不裁，改成沿用時不複製、display list 不整份重建**：也能讓「只變一點」的 frame 不跟著文件走，但整份文件移動（頁首多一行）時還是全部重畫，Speedometer 的那一塊也拿不到；三家都沒有這樣做。

## 先例

2026-12-09 讀的原始碼（`details.md` 的「三家怎麼限制畫的範圍」）：

- **Chromium**：每個 `PaintLayer` 的 fragment 有 cull rect，`CullRectUpdater` 在 paint 之前照 property tree 算。經過捲動容器時（`CullRect::ApplyScrollTranslation`）：使用者捲不動、不偏好合成或沒有東西可捲的（`CanExpandForScroll` 回 false）只和容器的矩形取交集；其他的從容器的矩形往外擴（`kCullRectPixelDistanceToExpand` 乘上照 device pixel ratio 算的比例，兩個軸都能捲時各減半，小的容器用最小值），擴出來的範圍和上次差得不夠遠就沿用上次的。cull rect 變了時，上次「可能被 cull rect 裁到」的 layer 才重畫（`SetLayerNeedsRepaintOnCullRectChange`）。長頁面上量到它記錄的 item 停在 468 個，不跟著文件變。
- **Firefox**：`ScrollContainerFrame::BuildDisplayList` 把 dirty rect 和 scrollport 取交集；能非同步捲的（`WantAsyncScroll`）在 `DecideScrollableLayer` 換成 displayport。
- **WebKit**：`RenderLayer` 照 dirty rect 畫，每個 layer 用 `intersectsDamageRect` 決定畫不畫內容（`updatePaintingInfoForFragments`）。

三家都不畫使用者捲不動的容器外面的內容（第 1 段）；使用者捲得動的，Chromium 和 Firefox 都是可見範圍加一圈（第 2 段）。

## 已決定的事項

2026-12-09 確認：

1. 範圍是 B：Blink 的整套 cull rect，使用者捲得動的容器和主 frame 的 viewport 也裁。不選只做 A（長頁面上 paint 的成本照舊跟著文件走：59 萬 px 的頁面換一個顏色 25.8 ms），不選 C。
2. 分兩段：第 1 段照不重新 paint 就不會動的 clip 裁，第 2 段擴到使用者捲得動的容器和主 frame 的 viewport。cull rect 從第 1 段起照兩段共用的方式設計。每段量過才留。

## 待決定

- 第 1 段開始前：盒子連同它裡面畫到哪裡，怎麼得到。想到的做法：pre-paint 算每個 fragment 的子樹的 ink 範圍、存在它的紀錄上（Blink 的 ink overflow 也是存在 fragment 上、pre-paint 時算）；或不跳子樹、只對每個盒子自己判斷（走訪的成本留著）。要先讀 pre-paint 才知道各自的成本，還沒讀。
- 第 1 段開始前：被裁掉的元素要重畫時怎麼不讓整份文件失去沿用。
- 第 2 段開始前：往外擴多少、什麼時候重新 paint、沒記錄的地方畫什麼（第 2 節列的）。

## 之後的可能

- hit test 的對象不必每個盒子一個。
- 沿用的 item 搬動而不是複製。
