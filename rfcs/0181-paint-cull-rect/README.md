# RFC 0181：paint 只記錄看得到的範圍（cull rect）

- 開始日期：2026-12-09
- 狀態：🚧 已排程：2026-12-09
- 細節：`details.md`；進度：`progress.md`

## 摘要

machopo 每次 paint 把整份文件都記錄成 display item，所以 paint 的成本跟著文件的大小走，不是跟著畫面的大小。量到兩件事：

- **Speedometer**：runner 把 suite 放在 `scrolling="no"` 的 iframe 裡，100 個 todo 只看得到十個左右。Chromium 只記錄看得到的，machopo 記錄全部，TodoMVC 類的 suite 每個 iteration 新記錄的 item 是 Chromium 的 6 到 15 倍。粗略的實驗（可見範圍以下的盒子直接不畫）量到整套 720.5 → 699.0 ms，幾何平均 −4.7%（上限）。
- **長的頁面**：每個 frame 只換一個 20 px 的盒子的顏色，machopo 在 paint 上花的時間和文件的長度成正比：高 1.8 萬 px 的頁面 1.1 ms，17.7 萬 px 是 6.9 ms，59 萬 px 是 25.8 ms（超過一個 frame）；Chrome 是 0.5、0.9、2.4 ms，它記錄的 item 停在 468 個（可見範圍前後約 4000 px）。

**目標是 Blink 的整套 cull rect（下面的 B），分四段做**（2026-12-09 確認）：

1. 文字真正的 ink 範圍：每個 glyph 畫到哪裡從字型讀，不再用字級的固定倍數。
2. 盒子連同它裡面畫到哪裡，存在 fragment 上。
3. 照「不重新 paint 就不會動」的 clip 裁（使用者捲不動的容器）：Speedometer 的差距全部在這裡。
4. 擴到使用者捲得動的容器和主 frame 的 viewport：可見範圍往外多記錄一段，捲得夠遠時重新 paint。

前兩段是後兩段的地基：裁的時候要知道一棵子樹畫到哪裡，而且要和 raster 的 invalidation 看同一個範圍。第 3、4 段用同一套 cull rect，第 3 段不寫死「只有捲不動的」。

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

- 第 1 段：文字的 display item 的範圍是 glyph 真正畫到的地方（三家的做法）；canvas 的 `measureText` 用同一份資料。
- 第 2 段：每個 fragment 知道自己連同裡面畫到哪裡，paint 記錄的每個 item 都在這個範圍裡。
- 第 3 段：被「不重新 paint 就不會動」的 clip 裁掉的盒子不記錄：不走、不產生 display item 和 hit test 的對象。
- 第 4 段：使用者捲得動的容器和主 frame 的 viewport，只記錄可見範圍和它前後的一段；paint 的成本不再跟著文件的長度走。
- 每段量過才留。

**不在範圍內**：

- hit test 的對象每個盒子記一個（Complex-DOM 一次 paint 約 2400 到 2900 個）：裁掉之後跟著變少，本身的設計不動。
- 沿用的 item 從上一次的 artifact 複製（Blink 是搬動）、有變的 layer 整份重建 display list：裁過之後它們的量有上限，這次不改做法。
- 一個 block 裡行很多時直接找到第一行（WebKit 的 `boxesForRect`、Firefox 的 line cursor）：第 4 段量到再說。
- main thread 的 hit test 用 ink 範圍跳過子樹。
- Chrome 在長頁面上還跟著文件長的那一段：沒有查是哪一步，第 4 段做完再和它比。

要解決的 `docs/limitations.md` 裡的限制：

- 「paint 沒有 cull rect……」那一條：第 3 段之後改成只剩使用者捲得動的容器和主 frame 的 viewport 不裁，第 4 段之後刪掉。

## 設計概要

網頁看到的行為不變（第 1 段例外：glyph 畫到字級的固定倍數之外的，現在可能被 layer 的範圍切掉，之後不會）。變的是 paint 做多少工：

- 第 1、2 段：layout 多留兩樣資料（每段文字的 ink、每個盒子連同裡面的 ink），paint 的 item 的範圍從它們來。
- 第 3 段：`overflow: hidden`、`overflow: clip` 的盒子和 `scrolling="no"` 的 iframe 裡，完全在 clip 外面的盒子不記錄。script 捲這種容器（`scrollTop`、`scrollIntoView`、focus）時本來就重新 paint，新露出來的那一段在那次 paint 記錄。
- 第 4 段：`overflow: auto`、`scroll` 的容器和主 frame 的文件只記錄可見範圍和它前後的一段。compositor 照舊自己捲；捲到離記錄的邊緣夠近時 main thread 重新 paint、把範圍往前移。捲得比 main thread 補得快時會先看到沒畫的部分（Chrome 也是）。

對改程式的人：「這個盒子要不要畫」是 paint 走訪時的一個判斷；沿用上一次的 stacking context 時多比一項（上次有沒有東西被裁掉、裁的範圍一不一樣）。第 4 段另外多一條路：捲動位移變了 → cull rect 要不要動 → 要的話重新 paint。會畫出新東西的功能要記得讓 fragment 的 ink 範圍包含它（debug build 檢查）。

## 詳細設計

各段的細節在那一段開始前定；這裡是已經知道的。三家的做法和 machopo 現在的樣子在 `details.md` 的「三家怎麼知道一個盒子畫到哪裡」和「使用者捲得動的容器：兩邊現在怎麼做」。

### 1. 文字真正的 ink 範圍

做之前的樣子（讀程式）：

- 文字的 display item 的 `visual_rect` 是文字的框（advance × ascent 和 descent）左右各放寬一個字級、上下各半個（`paint` 的 `glyph_reach`；SVG 的文字是 `svg_glyph_reach`）。raster 的 invalidation、layer 的範圍都用它；hit test 把它減回去還原文字的框。
- 讀 glyph 外框算範圍的碼在 `raster`（`ink_bounds`：彩色 glyph、bitmap glyph、合成的粗體和斜體都處理），給 canvas 的 `measureText` 用，每次把外框畫一遍，沒有快取。

要做的：

1. `text` 的 `FontContext` 有每個 strike（字型和軸的值、字級、合成的粗體、合成的斜體）一份每個 glyph 的範圍（px），第一次用到時從外框或 bitmap 算、之後查，滿了全部清掉（`text` 的 `GlyphInk`：256 個 glyph 一頁，頁數到 1 MiB 時清；debug build 查到時重量比對，和字型的 metrics 的快取一樣）。讀外框的碼從 `raster` 搬過來；合成粗體和斜體的量（`embolden_side`、`slant`）放到 `gfx`，`raster` 畫和 `text` 量用同一份，`raster` 的測試照舊比對畫出來的像素和量到的範圍。
2. 每個 `TextFragment` 的 ink（`ink`）：每一行做完、`text-overflow` 截好之後（省略號和 soft hyphen 的 hyphen 已經在行上），走沒被藏起來的 glyph（加上 shaping 給的位移），每一段字型查它那一份，合起來再和文字的框合起來（Blink 的 `ComputeTextInkOverflow`：glyph 的 ink 加上 item 的框），存成一個矩形，從 fragment 自己的位置（`x` 和 baseline）算。走 glyph 的迴圈裡只讀記住的範圍，沒量過的 glyph 另外走一次量（下面量到的）。原本寫「建 fragment 時」：`text-overflow` 在建好之後才決定藏哪些 glyph，所以改成一行的最後。排版時 taffy 往下呼叫只帶 box tree，拿不到 `TextContext`：`BoxTree::layout` 多收 `TextContext`，排版的期間把它的 `GlyphInk` 借進 box tree、排完還回去，快取照樣跟著那條 thread 的字型。SVG 的文字（`SvgTextRun::ink`）：每個 glyph 的範圍照它的角度繞原點轉、合起來，再和 cell 的範圍合起來（Blink 的 `SetSvgTextInkOverflow`）。
3. paint 的 `visual_rect`（HTML 和 SVG 的文字、文字的陰影）換成它，`glyph_reach`、`svg_glyph_reach` 拿掉。原本打算 hit test 另外帶文字的框，不再從 `visual_rect` 減回來；讀了 Blink：只有 `IntersectionObserver` 的可見判斷（occlusion test）用到這個框，而 Blink 的 occlusion test 對文字用的就是 ink overflow（`FragmentItem::ComputeTextBoundsRectForHitTest` 在 `kHitTestVisualOverflow` 時給 `SelfInkOverflowRect`），所以直接用 `visual_rect`，不另外帶。glyph 斜出 text box 的部分因此也算遮住（和 Chrome 一樣）。
4. canvas 的 `measureText` 查同一份（`TextContext::ink_bounds`），結果和現在一樣；`fillText` 的 op 範圍不換（第 8 條）。

glyph 的範圍是外框控制點的範圍，不往外取整到像素，item 的範圍也不另外放寬：Blink 的文字沒有 raster effect outset（只有 `LayoutBox` 有小數的 visual effect outset、`LayoutSVGShape` 有描邊時有）。machopo 的 raster 把 glyph 的原點橫向對齊到四分之一個 device pixel、縱向對齊到整數（Skia 的 glyph 快取的做法），實際的像素可能超出 ink 不到一個 device pixel：raster 照 visual rect 挑一個 tile 的 op 時另外留一個 device pixel，畫的時候不會被切掉；raster invalidation 在只有平移時不留，超出的那一點點覆蓋率可能在文字改變時留下（Blink 也一樣）。

量到的（2026-12-09，`progress.md`）：每個 frame 改寬度、每一行都重新斷行時，layout 多 6%（合成的長頁面）到 11%（Gutenberg），paint 不變。先做的兩版迴圈裡都有呼叫（第一版每個 glyph 呼叫查的函式；第二版查的路 inline，量的呼叫只在沒量過時走到），累加的值每個 glyph 都存進 stack 再讀回來，多的是 16% 到 26%；改成迴圈裡只讀記住的（`StrikeInk::kept`）、有沒量過的 glyph 時（那個 strike 第一次碰到的）另外走一次量，才是上面的數字。剩下的是走 glyph 本身（每個 glyph 約 8 個 cycle）和每個 fragment 查一次 strike（約兩成）。Firefox 和 WebKit 的「glyph 都在字型的框裡就不算」的捷徑不加：Firefox 的一半是每個 glyph 照樣查、ink 在框裡的只存寬度（省的是記憶體），另一半（`optimizeSpeed`、不是網頁字型、沒有 detailed glyph 時整段不讀 glyph）和 WebKit 的（走簡單路徑、不是網頁字型時不讀）是估的，不是真正的範圍。

### 2. 盒子的 ink 範圍存在 fragment 上

- layout 建 fragment 時算（`layout` 的 `ink::of_box`，存在 `BoxFragment::ink`），照 scrollable overflow（`BoxFragment` 的 `reach`，`Reach::of_box`）的做法一層一層合：
  - 自己的 border box 加外側的陰影（位移、spread、模糊半徑的 1.5 倍，也就是 3σ；`inset` 的在裡面）和 outline（`outline-offset` 加寬度，`auto` 是 focus ring 的 3 px；往內翻過來時照 paint 以中心至少兩倍寬）。
  - 每一行的 ink：每段文字的（第 1 段）加上裝飾線、文字的陰影、選取時畫的框（文字的 advance 乘行高：paint 在 `text-overflow` 藏起來的字上也畫選取，文字的 ink 不含它們）和 `::selection` 自己的裝飾線、陰影；行內盒子自己的（背景、陰影、outline，和盒子一樣算）；選取跨過行尾時畫的那一格（`LineEnd::reach`：換行符號的那一格從行的文字的結尾加上掛在行外的空白算，不碰還沒算的 cluster）。裝飾線的位置和粗細照 paint 的 `line_ops` 的公式（粗細至少 1；底線的 `auto`、`from-font`、`under` 和 `text-underline-offset`；上線在上面一個粗細；刪除線在 ascent 的三分之二；`double` 的第二條、`wavy` 的振幅）。line clamp 藏起來的行不算。
  - 每個不是 stacked 的子 fragment 的（移到自己的原點）；layout 藏起來的（`visibility: collapse` 的列、所在的欄都 collapse 的格子）不算。
  - `<svg>` 的內容畫到的範圍經過 `viewBox`（形狀的外框加描邊：寬度的一半乘上 miter 和方形端點能超出的倍數，和 paint 的 `visual_rect` 一樣，矩形、圓、橢圓也是。它們的角其實只到寬度的一半，原本照 layout 的 stroke bounding box 這樣算，WPT 的交叉檢查抓到 paint 記錄的 SVG 圖片裡描邊的矩形超出 ink，改成和 paint 一樣；收緊 paint 的範圍會動到 invalidation 和 hit test，不在這一段做；文字的 ink 加描邊；巢狀的 `<svg>` 照它的 viewport 裁；outline；filter；`transform`）；被替換元素的內容（`object-fit` 放到 content box 外時）。
  - 裁內容的盒子裡面的只算 border box 裡的：真正的 clip（padding box；`<svg>`、被替換元素是 content box）在 border box 裡，border box 本來就在 ink 裡，裁到它結果一樣，少一段照各種盒子找 clip 的算法；只差在只裁一個軸時，整個落在 border 那一條裡的內容多算了另一個軸的範圍（只會多、不會少）。原本照 clip 本身裁，寫完發現裁到 border box 等價而且簡單，改掉。只裁一個軸的 `overflow: clip` 只裁那個軸，`contain: paint` 兩個軸都裁。原本寫「`overflow-clip-margin` 照規範加上」：machopo 沒有這個屬性，不加。
  - table 的 collapsed border 不另外算：table 自己的 border 是每一邊最寬的邊的一半（`table_border`），畫的都在 border box 裡。原本照格線往外放寬最寬的邊的一半另外合進去，寫測試時發現多餘（上下還多算了），拿掉，交由交叉檢查守。
- 盒子上存一個矩形，自己的和裡面的不分開存（Blink 分開存，用在一次判斷整個 layer 的自己和裡面；machopo 不是 stacked 的子盒子本來就一個一個走）。每一行不另外存：第 3 段裁的單位是盒子，一個 block 很多行（長的 `<pre>`）時要不要一行一行裁，第 3 段量了再看。
- 會移動像素的 filter 存的時候就套上（WebKit 和 Firefox 存套過 filter 的範圍，Blink 判斷時才套）：和 compositor 的 `ImageFilter::reach` 同一個算法（blur 的 3σ；drop-shadow 的位移較大的一個加 3σ，σ 是半徑的一半），layout 從 style 算。不裁內容的 SVG 根元素（Font Awesome 的圖示設 `overflow: visible`）算進它的內容畫到的範圍。
- 從 border box 的原點算，和位置無關：盒子被推著移動時不用重算。只影響 paint 的 style 改變也重建 fragment（`mark_needs_fragment`），所以不會過期，不需要 Blink 在 layout 之後另外那一趟。
- stacked 的子孫（定位的四種和 stacking context：不是平移的 transform、`position: fixed`、sticky 都在裡面）不算進祖先的 ink：paint 本來就在 stacking context 的清單裡另外畫它們，第 3 段各自判斷（第 9 條）。所以算進去的都只平移。
- 用 CSS px 算，不對齊 device pixel：layout 不知道 device scale factor。paint 對齊之後邊緣最多多出幾個 device pixel（盒子的邊半個；outline 的矩形和 offset 各半個、寬度進位到整數；裝飾線的位置進位三次、粗細一次），交叉檢查和第 3 段的判斷把 ink 往外多放 3 個 device pixel（`paint` 的 `SNAP_SLACK`，換成 CSS px 是除以 device scale factor）。
- debug build 的交叉檢查（`paint` 的 `ink_check`）：盒子的背景、collapsed border、行、outline 四個階段記錄的每個 item，`visual_rect` 經過它和盒子之間的 clip（盒子自己的 overflow clip、子 frame、`<svg>` 的 viewport、被替換元素的 content box）裁過之後，都在盒子的 ink 加上上面放寬的範圍裡，兩者都換到 root 的空間比。caret 不檢查：位置由選取決定，layout 不知道；空的可編輯元素比一行矮時它會超出盒子。`visual_rect` 是空的 item 也不檢查（只有 ZWSP 的文字、`<line>` 的 fill）：什麼都不畫，但轉過的話外框不是空的。

量到的（2026-12-09，`progress.md`）：每個 frame 改寬度、每一行都重新斷行、fragment 重建時，layout 多 2% 到 3%（每個 fragment 建好時合一次自己的、行的和子盒子的），paint 不變（交叉檢查只在 debug build）。Speedometer 上第 1、2 段合起來整套持平（cycle +0.2%）：ink 約 4 ms（整套的 0.6%；Editor-TipTap 編輯時重排的行逐 glyph 重讀 +3.9%，React-Stockcharts-SVG 每次重算 path 的範圍 +3.0%），第 1 段的 canvas `measureText` 少約 3 ms。

### 3. 照不會自己動的 clip 裁

現況（讀程式）：

- `paint::paint_with` 從 `LayoutView` 走整棵 fragment tree；子 frame 的文件在同一次走訪裡畫進同一份 artifact。一個 stacking context 的子樹走五趟（找子 stacking context、背景、float、文字、outline）。
- 每個盒子的 property tree 狀態（transform、clip、effect）和它在 transform 空間裡的位置在 pre-paint 的紀錄上（`PrePaint::properties`）。
- 沿用有兩層：整個 stacking context 沒變就整塊拿（`Previous::subsequence`），否則逐個盒子比（`Previous::cached`）。

要做的三件事：

1. **cull rect 從 property tree 來**：一個狀態的 cull rect 是它的 clip 鏈上的矩形的交集，往上走到「不重新 paint 也會動」的 transform 為止（成為 layer 的捲動容器的捲動位移、compositor 移動的 sticky、主 frame 的 viewport 的捲動）；這一段裡那之上的 clip 不算，第 4 段在這裡接上「往外擴」。同一個狀態的盒子共用一個，一次 paint 裡算一次。經過 transform 時映射到它底下的空間（Blink 的 `CullRect::ApplyTransform`）；會移動像素的 filter 和有 perspective 的子樹底下不裁（Blink 的 `ShouldUseInfiniteCullRect`）。
2. **走訪時跳過**：fragment 的 ink 範圍（第 2 段）和 cull rect 不相交就整棵不走，五趟都是。
3. **沿用時比 cull rect**：stacking context 記下上次有沒有東西被裁掉和當時的 cull rect；整塊沿用的條件多一項「沒有東西被裁掉，或 cull rect 一樣」（Blink 的 `kMayBeClippedByCullRect`）。

要確認的：

- script 捲 `overflow: hidden` 的容器、`scrolling="no"` 的 iframe 之後，新露出來的內容有畫、hit test 找得到。
- 被裁掉的元素之後要重畫（它的背景圖載入、選取改變）時：照現在的規則，找不到它上次畫的盒子時那一次 paint 不整塊沿用 stacking context，盒子還是逐個沿用。不另外處理；量到有影響再說。
- 被裁掉的盒子裡的 out-of-flow 盒子、float、stacking context：它們的位置可能在 clip 裡面。
- debug build 的交叉檢查（`assert_recorded`：hit test 的對象和 fragment tree 對得上）要用同一個 cull rect。
- caret 在盒子的 ink 外時（第 2 段的交叉檢查不查它）：盒子被裁掉時 caret 也不畫。

### 4. 使用者捲得動的容器和主 frame 的 viewport

第 3 段做完、量過之後才定細節。已經知道要有的：

- 往外擴多少、兩個軸怎麼分、小的容器要不要少一點。Blink 的預設：擴 4000 px、捲超過 512 px 才換、最少擴 1024 px、scrollport 的面積在 100000 px² 以下的只擴最少的。
- 捲動位移變了時（compositor 捲的隨 `BeginMainFrame` 回到 main thread、script 捲的）判斷 cull rect 要不要動：離記錄的邊緣還遠就不動、不重新 paint。只有捲動的 frame 現在沿用上一次的 paint（`FrameWidget::painted`），判斷加在這裡。
- compositor 那一側：`PictureLayer` 要知道 display list 只涵蓋哪裡（cc 的 `recorded_bounds`），外面的 tile 不 raster，範圍變了時新露出來的那一塊算 invalidation。還沒 raster 好的 tile 現在就不畫、露出底色，沒記錄的地方照這個。不改 `protocol` 和 Viz。
- main thread 的 hit test 走 fragment tree，不受影響。給 compositor 的區域（wheel listener、要 main thread 捲的、子 frame 的歸屬）只有記錄過的範圍有：捲進來、還沒重新 paint 的那一段，compositor 會當成沒有 listener。Blink 也是；往外擴的距離就是為了這個。

### 測試

- 第 1 段：
  - `text`：glyph 的範圍和 `raster` 現在算的一樣（外框、彩色、bitmap、可變字型的軸）；查第二次不再讀字型。
  - `layout`、`paint`：文字的 item 的範圍包含 glyph 畫的地方（斜體、組合符號、合成的粗體和斜體）；`IntersectionObserver` 的可見判斷照它（glyph 斜出 text box 的部分也遮住，第 1 段的第 3 條）。
  - canvas 的 `measureText` 的測試和 WPT（`html/canvas/element/text`）結果不變。
  - 文字的 reftest 和 WPT（`css/css-text`、`css/css-fonts`）跑過。
- 第 2 段：`layout` 的測試（陰影、outline、文字和裝飾線、選取、行內盒子、子盒子、裁內容的盒子、filter、SVG、被替換元素、table、line clamp）；`paint` 的測試（ink 比畫的小時交叉檢查抓得到、放寬的量照 device scale factor、小數的 device scale factor 下對齊多出的在放寬的範圍裡、SVG 描邊照 paint 的範圍、clip 擋住的、空的 item 和 caret 不查）；debug 的交叉檢查在整套測試、reftest 和畫面相關的 WPT 裡都過。
- 第 3 段：
  - `paint`：clip 外面的盒子沒有 item 和 hit test 的對象；裡面的、跨在邊上的有；被裁掉的父盒子裡位置在 clip 裡的 out-of-flow 盒子有；transform 底下的照映射過去的裁；filter 底下、成為 layer 的捲動容器和主 frame 裡不裁。
  - `renderer`：script 捲使用者捲不動的容器、子 frame 之後畫面、invalidation 和 hit test；捲回去不重畫沒變的。
  - reftest 和 WPT：`css/css-overflow`、`css/cssom-view`、`css/css-position`、`css/css-transforms` 跑過；用得到 `overflow: hidden` 加 script 捲動的 reftest 沒有的話補。
- 第 4 段：捲動之後新的範圍有記錄、舊的沿用；離邊緣還遠時不重新 paint；範圍外的 tile 不 raster；捲動的情境測試；長頁面的量測重跑一次。
- 每段的新行為跑 mutation test。
- 量測：每段改之前和之後各錄一次 trace（第 1、2 段看 layout 的時間，第 3、4 段看新記錄的 item 數和 paint 階段的時間）；整套 Speedometer 等使用者要求時跑。

### 分階段

1. 文字真正的 ink 範圍。量 layout 多出來的時間。
2. 盒子的 ink 範圍存在 fragment 上。
3. 照不會自己動的 clip 裁。量 Speedometer。
4. 使用者捲得動的容器和主 frame 的 viewport。量長的頁面。

每一段開始前只決定那一段的事。

## 缺點

- paint 的沿用多一個輸入（cull rect）：漏比的話是該畫的沒畫，比配置或效能的錯難發現。
- 會畫出新東西的功能要讓 fragment 的 ink 範圍包含它；漏了是那個東西在邊上被裁掉。靠 debug 的交叉檢查守。
- 第 1 段：建行時每個 glyph 多查一次；`text` 多一份跟著字型的快取。
- 第 3 段：script 每個 frame 捲 `overflow: hidden` 的容器時，每個 frame 新露出來的那一段要記錄（現在是整份都在、只重新 raster）。
- 第 4 段：machopo 現在整份都記錄，compositor 捲到哪裡都有內容可以 raster，給 compositor 的區域也是整份文件的；之後捲得比 main thread 快時會露出沒畫的部分、那一段的 wheel listener 也還不知道，而且多一條「捲動 → 判斷 → 重新 paint」的路要維護。
- 短的頁面（兩個畫面以內）上沒有效益，只多了判斷。

## 理由和其他做法

範圍：

- **A：只照不會自己動的 clip 裁**。Speedometer 上的差距全部在這裡；不需要新的機制，compositor 捲動的路不變。一般頁面的主文件使用者捲得動，A 不碰，長頁面上的成本照舊。
- **B：Blink 的整套**（選這個，A 是它的第 3 段）。使用者捲得動的容器和主 frame 的 viewport 也裁，可見範圍往外擴一段，捲得夠遠時重新 paint。paint 的成本有上限，不跟著文件走。代價在「缺點」。
- **C：不做**。paint 這一類合計已經和沒有 PGO 的 Chromium 持平；但差距集中在對 Chrome 比值最差的幾個 suite，長頁面上是成本跟著文件走，都是「多做了用不到的工」，不是 build 的差別。
- **不裁，改成沿用時不複製、display list 不整份重建**：也能讓「只變一點」的 frame 不跟著文件走，但整份文件移動（頁首多一行）時還是全部重畫，Speedometer 的那一塊也拿不到；三家都沒有這樣做。

盒子連同它裡面畫到哪裡，怎麼得到：

- **存在 fragment 上、從自己的原點算**（選這個；三家都是）。
- 存在 pre-paint 的紀錄上，用 transform 空間裡的絕對位置：位置變了（上面多一行）整份重算，pre-paint 多一趟由下往上。沒有哪一家這樣做。
- 不存，每個盒子只判斷自己：資料最少，但每一趟還是走整棵樹，第 4 段做不到「不跟著文件的長度走」。沒有哪一家這樣做。

文字的 ink 算多大：

- **讀每個 glyph 真正的範圍**（選這個；三家預設都是，各有快取和省略的條件）。
- 文字的框往外放寬字級的固定倍數（machopo 原本的 `visual_rect`）：不加機制，但 glyph 超過的（疊得很高的組合符號）會被切掉，裁了之後多一種情況：文字的框連同放寬的都在 clip 外面時，露進來的那一塊不畫。沒有哪一家這樣做。
- 字型的 bounding box 加上 shaping 給的位移：字型自己報的可能不準（variable font）。沒有哪一家這樣做。

## 先例

2026-12-09 讀的原始碼（`details.md` 的「三家怎麼限制畫的範圍」「三家怎麼知道一個盒子畫到哪裡」「使用者捲得動的容器：兩邊現在怎麼做」）：

- **Chromium**：每個 `PaintLayer` 的 fragment 有 cull rect，`CullRectUpdater` 在 paint 之前照 property tree 算。經過捲動容器時（`CullRect::ApplyScrollTranslation`）：使用者捲不動、不偏好合成或沒有東西可捲的（`CanExpandForScroll` 回 false）只和容器的矩形取交集；其他的從容器的矩形往外擴（`kCullRectPixelDistanceToExpand` 乘上照 device pixel ratio 算的比例，兩個軸都能捲時各減半，小的容器用最小值），擴出來的範圍和上次差得不夠遠就沿用上次的。cull rect 變了時，上次「可能被 cull rect 裁到」的 layer 才重畫（`SetLayerNeedsRepaintOnCullRectChange`）。長頁面上量到它記錄的 item 停在 468 個，不跟著文件變。ink overflow 存在 fragment 上，文字的讀每個 glyph 的 bounds。
- **Firefox**：`ScrollContainerFrame::BuildDisplayList` 把 dirty rect 和 scrollport 取交集；能非同步捲的（`WantAsyncScroll`）在 `DecideScrollableLayer` 換成 displayport。ink overflow 存在 frame 上，reflow 時算；glyph 的範圍每個字型一份快取。
- **WebKit**：`RenderLayer` 照 dirty rect 畫，每個 layer 用 `intersectsDamageRect` 決定畫不畫內容（`updatePaintingInfoForFragments`）；block 用 `visualOverflowRect()` 比（`BlockPainter::isVisualContentClippedOut`）。visual overflow 存在盒子上，layout 時算；glyph 的範圍量寬度時順便算。

三家都不畫使用者捲不動的容器外面的內容（第 3 段）；使用者捲得動的，Chromium 和 Firefox 都是可見範圍加一圈（第 4 段）。

## 已決定的事項

2026-12-09 確認：

1. 範圍是 B：Blink 的整套 cull rect，使用者捲得動的容器和主 frame 的 viewport 也裁。不選只做 A（長頁面上 paint 的成本照舊跟著文件走：59 萬 px 的頁面換一個顏色 25.8 ms），不選 C。
2. 盒子連同它裡面的 ink 範圍存在 fragment 上、從自己的原點算、建 fragment 時由下往上合（三家的做法）。不存在 pre-paint 的紀錄上，也不是每個盒子只判斷自己。
3. 文字的 ink 讀每個 glyph 真正的範圍（三家的做法），`visual_rect` 和 canvas 的 `measureText` 一起換。不用字級的固定倍數：這個主題一次做完，裁的和 invalidation 的範圍要一致，也不留「glyph 超過固定倍數時被切掉」。
4. cull rect 經過 transform 時映射過去；會移動像素的 filter 和有 perspective 的子樹底下不裁（Blink 的做法）。
5. 分四段：文字的 ink、fragment 上的 ink 範圍、照不會自己動的 clip 裁、使用者捲得動的容器和主 frame 的 viewport。原本的兩段是第 3、4 段；前兩段先做，後面裁的範圍才準。cull rect 從第 3 段起照兩段共用的方式設計。每段量過才留。
6. glyph 的範圍照 strike 快取：`text` 的 `FontContext` 裡，每個「字型和軸的值、字級、合成的粗體、合成的斜體」一份每個 glyph 的範圍（px），第一次用到時從外框或 bitmap 算，滿了全部清掉（和字型的 metrics 的快取一樣）。Blink（`SimpleFontData`）和 WebKit（`Font`）就是這樣。不選不分字級、存字型單位的（沒有哪一家這樣做；bitmap、合成的粗斜體要另外算，`measureText` 要另一條路才會一樣），也不選 Firefox 那樣照字級分、但合成的粗斜體在快取外面放寬（`measureText` 要精確，一樣得另走一條路）。所以合成的粗體和現在的 `measureText` 是同一個算法，不另外定。
7. 文字 fragment 的 ink 在 layout 建 `TextFragment` 時走它的 glyph 精確地算（Blink 和 Firefox 的時機），存成一個矩形欄位（WebKit 的存法），從 fragment 自己的位置算：每個 fragment 多 16 bytes（現在 144 bytes）。不選只存超出文字的框多少的緊湊存法（Blink 的四邊各一個 `u16`，Firefox 的 `u8`）：Blink 的 `FragmentItem` 整個只有 56 到 72 bytes，ink 壓成 8 bytes 有意義；machopo 的 `TextFragment` 是它的兩倍多，緊湊存法單獨做只省半成，多一套編碼和一條例外的路。也不選 shaping 時估每個 run 最多超出多少（接近 WebKit）：一個 run 裡最超出的 glyph 決定每一段，`measureText` 還要另一條路。把 `TextFragment` 壓到 Blink 的大小這次不做：和 cull rect 無關，片段的記憶體沒有量過；要做的話先量、另開一份。
8. canvas 的 `fillText` 的 op 範圍不換，還是字級的固定倍數；`measureText` 照第 3 條換。這個範圍現在沒有人讀（canvas 記的 op 整份都畫、沒有 dirty rect，Vello 不看它），換成 glyph 的範圍只是每次 `fillText` 每個 glyph 多查一次表。三家都有讀它的地方：Blink 每次算 glyph 的範圍，拿來略過 clip 外的 draw 和當 dirty rect；WebKit 用字型的 metrics 估，用處一樣；Firefox 要用時才算（陰影、filter、fill 的重畫範圍）。所以照 Firefox：在算它的地方寫明沒有人讀，canvas 之後要做 dirty rect 或略過 clip 外的 draw 時再換。
9. 平移表達不了的子孫（不是平移的 transform、`position: fixed`、sticky、compositor 會動的）不算進祖先的 ink：盒子的 ink 只合不是 stacked 的子孫（它們只會平移）；stacked 的盒子（定位的四種和 stacking context，上面這幾種都是）第 3 段在 stacking context 的清單裡各自判斷，cull rect 照第 4 條映射進它的空間。Blink 和 WebKit 的做法（`details.md` 的「平移表達不了的子孫」）；machopo 的 paint 本來就照 Blink 的 `PaintLayer` 把它們另外畫。layout 不必知道 transform 的矩陣、sticky 的位移和 viewport，捲動、sticky 移動、transform 改變都不必重算祖先的。不選全部算進去（Firefox）：sticky 的位移在 layout 之後才算、每次捲動都變，祖先的 ink 要跟著重算，main thread 的 transform 動畫每個 frame 也是；fixed 照樣要另一條路，stacked 的盒子也不經過祖先的那一次判斷。也不選遇到就當無限大：有定位子孫（卡片裡 `position: relative` 的徽章）的盒子就永遠不裁。代價：整個在畫面外的 stacking context 不能一次跳過，底下 stacked 的盒子一個一個看（Blink、WebKit 也是）；`stacking_children` 找它們時走整棵子樹，第 3 段另外處理、量了再定。

## 待決定

- 第 3 段開始前：cull rect 放在哪裡（pre-paint 的紀錄或 paint 時算）、沿用時記什麼。
- 第 4 段開始前：往外擴多少、什麼時候重新 paint；cc 的 `ComputeCheckerboardedNeedsRecord` 的結果拿去做什麼（還沒讀）。

## 之後的可能

- hit test 的對象不必每個盒子一個。
- 沿用的 item 搬動而不是複製。
- main thread 的 hit test 用 fragment 的 ink 範圍跳過子樹（現在每次走整棵樹；在長頁面上花多少沒有量）。
- 一個 block 裡行很多時直接找到第一行。
- paint 的 SVG 形狀的 `visual_rect` 照形狀收緊：填色用 layout 存的緊的 `bbox`（現在是含控制點的 `Path::bounds`），描邊的角照形狀（矩形、圓、橢圓的只到寬度的一半，和 layout 的 stroke bounding box 一樣）；盒子的 ink 跟著收緊、直接用 `bbox`，不再每次重排都重算 path 的範圍（Speedometer 的 React-Stockcharts-SVG 上這一項約 1.5%）；raster invalidation 和 hit test 的範圍也跟著變小。
