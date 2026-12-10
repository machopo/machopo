# RFC 0181：paint 只記錄看得到的範圍（cull rect）

- 開始日期：2026-12-09
- 狀態：✅ 已完成：2026-12-10
- 細節：`details.md`；進度：`progress.md`

## 摘要

開始時（2026-12-09）machopo 每次 paint 把整份文件都記錄成 display item，所以 paint 的成本跟著文件的大小走，不是跟著畫面的大小。量到兩件事：

- **Speedometer**：runner 把 suite 放在 `scrolling="no"` 的 iframe 裡，100 個 todo 只看得到十個左右。Chromium 只記錄看得到的，machopo 記錄全部，TodoMVC 類的 suite 每個 iteration 新記錄的 item 是 Chromium 的 6 到 15 倍。粗略的實驗（可見範圍以下的盒子直接不畫）量到整套 720.5 → 699.0 ms，幾何平均 −4.7%（上限）。
- **長的頁面**：每個 frame 只換一個 20 px 的盒子的顏色，machopo 在 paint 上花的時間和文件的長度成正比：高 1.8 萬 px 的頁面 1.1 ms，17.7 萬 px 是 6.9 ms，59 萬 px 是 25.8 ms（超過一個 frame）；Chrome 是 0.5、0.9、2.4 ms，它記錄的 item 停在 468 個（可見範圍前後約 4000 px）。

**照 Blink 的整套 cull rect（下面的 B），分四段做完**（2026-12-09 確認）：

1. 文字真正的 ink 範圍：每個 glyph 畫到哪裡從字型讀，不再用字級的固定倍數。
2. 盒子連同它裡面畫到哪裡，存在 fragment 上。
3. 照「不重新 paint 就不會動」的 clip 裁（使用者捲不動的容器）：Speedometer 上 TodoMVC 類的差距在這裡。
4. 擴到使用者捲得動的容器和主 frame 的 viewport：可見範圍往外多記錄一段，捲得夠遠時重新 paint；一個 block 裡的行也照記錄的範圍跳過；找 stacked 的盒子只走通往它們的路。Editor-TipTap、NewsSite 和 Complex-DOM 外面那一大片 DOM 在使用者捲得動的容器裡，是這一段的。

前兩段是後兩段的地基：裁的時候要知道一棵子樹畫到哪裡，而且要和 raster 的 invalidation 看同一個範圍。第 3、4 段用同一套 cull rect。

結果（2026-12-10，數字在 `progress.md` 的「整份做完時」）：

- Speedometer 每個 iteration 新記錄的 item 21585 → 9193（沒有 PGO 的 Chromium 7483）：TodoMVC 類和 Editor-TipTap 和它差不多，NewsSite 比它少。paint 的 cycle 樣本少約四成；各段分開量的時間合起來，幾何平均約 −3%（粗略的實驗估的上限是 −4.7%）。
- 長的頁面上記錄的 item 和分 layer 不再跟著文件的長度：59 萬 px 的頁面換一個顏色 25.8 → 3.3 ms（Chrome 2.4），頁首多 20 px、底下全部移動 48.5 → 3.9 ms（Chrome 14.2）；同一段裡約 2 萬行時換顏色 0.56 ms（Chrome 0.87）。還跟著長度的是記錄那一步每個子盒子、每一行判斷一次，Chrome 也是。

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
- machopo 那時沒有 cull rect（記在 `docs/limitations.md`）：整份文件都走、都記錄。使用者捲不動的容器在 machopo 已經不是 layer、畫在所在的 layer 裡、被自己的 clip 裁掉，記錄下來的那九成 raster 時也用不到。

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
- 一個 block 裡行很多時直接找到第一行（WebKit 的 `boxesForRect`、Firefox 的 line cursor）：逐行比（第 23 條），2 萬行的一段每次 paint 逐行看約 0.1 ms。跳過範圍外的行原本也不在範圍內：4b 量到沒被跳過的盒子每一行都畫，2 萬行的一段每次 paint 7 萬個 item（Chrome 595 個；`progress.md` 的 4b），才加進來（4c，第 21 條）。
- main thread 的 hit test 用 ink 範圍跳過子樹。
- 記錄那一步每個子盒子判斷一次在不在 cull rect 裡（Blink 的 `BoxFragmentPainter::PaintBlockChildren` 對每個子盒子 `ShouldPaint`，machopo 也一樣）：Chrome 在長頁面上還跟著文件長的就是這一步（`progress.md` 的 4b）。直接找到第一個畫得到的子盒子列在「之後的可能」。

解決的 `docs/limitations.md` 裡的限制：

- 「paint 沒有 cull rect……」那一條：刪掉（第 3 段之後只剩使用者捲得動的容器和主 frame 的 viewport 不裁，第 4 段之後沒有了）。

加進去的限制（script 每個 frame 捲使用者捲不動的容器時重走所在的 stacking context，給 compositor 的 wheel listener 區域只有記錄過的範圍有）在那份文件裡。

## 設計概要

網頁看到的行為不變，除了一點：glyph 畫到字級的固定倍數之外的部分，原本可能被 layer 的範圍切掉，現在不會（第 1 段）。變的是 paint 做多少工：

- 第 1、2 段：layout 多留兩樣資料（每段文字的 ink、每個盒子連同裡面的 ink），paint 的 item 的範圍從它們來。
- 第 3 段：`overflow: hidden`、`overflow: clip` 的盒子和 `scrolling="no"` 的 iframe 裡，完全在 clip 外面的盒子不記錄。script 捲這種容器（`scrollTop`、`scrollIntoView`、focus）時本來就重新 paint，新露出來的那一段在那次 paint 記錄。
- 第 4 段：`overflow: auto`、`scroll` 的容器和主 frame 的文件只記錄可見範圍和它前後的一段，一段很長的文字也只記錄那裡的行。compositor 照舊自己捲；捲到離記錄的邊緣夠近時 main thread 重新 paint、把範圍往前移。捲得比 main thread 補得快時會先看到沒畫的部分（Chrome 也是）。

對改程式的人：「這個盒子要不要畫」是 paint 走訪時的一個判斷；沿用上一次的 stacking context 時多比一項（上次判斷盒子時用到的每個狀態，範圍有沒有變）。第 4 段另外多一條路：捲動位移變了 → cull rect 要不要動 → 要的話重新 paint；一行一行也判斷，盒子沿用上次的 item 時兩次都畫的行照搬。display item 多帶畫它的 layout box 和它在第幾行、第幾段，raster invalidation 照這個在整個 layer 裡認 item。會畫出新東西的功能要記得讓 fragment 的 ink 範圍包含它（debug build 檢查）。

## 詳細設計

各段的細節在那一段開始前定，做的時候改過的地方留著原本的打算和改的理由。三家的做法和 machopo 做之前的樣子在 `details.md` 的「三家怎麼知道一個盒子畫到哪裡」和「使用者捲得動的容器：兩邊現在怎麼做」。

### 1. 文字真正的 ink 範圍

做之前的樣子（讀程式）：

- 文字的 display item 的 `visual_rect` 是文字的框（advance × ascent 和 descent）左右各放寬一個字級、上下各半個（`paint` 的 `glyph_reach`；SVG 的文字是 `svg_glyph_reach`）。raster 的 invalidation、layer 的範圍都用它；hit test 把它減回去還原文字的框。
- 讀 glyph 外框算範圍的碼在 `raster`（`ink_bounds`：彩色 glyph、bitmap glyph、合成的粗體和斜體都處理），給 canvas 的 `measureText` 用，每次把外框畫一遍，沒有快取。

做的：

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
- 盒子上存一個矩形，自己的和裡面的不分開存（Blink 分開存，用在一次判斷整個 layer 的自己和裡面；machopo 不是 stacked 的子盒子本來就一個一個走）。每一行在 block 方向的範圍另外存在行上（4c 的第 1 條）：第 3 段裁的單位是盒子，4b 量到一個 block 很多行時每一行都畫，4c 才一行一行裁。
- 會移動像素的 filter 存的時候就套上（WebKit 和 Firefox 存套過 filter 的範圍，Blink 判斷時才套）：和 compositor 的 `ImageFilter::reach` 同一個算法（blur 的 3σ；drop-shadow 的位移較大的一個加 3σ，σ 是半徑的一半），layout 從 style 算。不裁內容的 SVG 根元素（Font Awesome 的圖示設 `overflow: visible`）算進它的內容畫到的範圍。
- 從 border box 的原點算，和位置無關：盒子被推著移動時不用重算。只影響 paint 的 style 改變也重建 fragment（`mark_needs_fragment`），所以不會過期，不需要 Blink 在 layout 之後另外那一趟。
- stacked 的子孫（定位的四種和 stacking context：不是平移的 transform、`position: fixed`、sticky 都在裡面）不算進祖先的 ink：paint 本來就在 stacking context 的清單裡另外畫它們，第 3 段各自判斷（第 9 條）。所以算進去的都只平移。
- 用 CSS px 算，不對齊 device pixel：layout 不知道 device scale factor。paint 對齊之後邊緣最多多出幾個 device pixel（盒子的邊半個；outline 的矩形和 offset 各半個、寬度進位到整數；裝飾線的位置進位三次、粗細一次），交叉檢查和第 3 段的判斷把 ink 往外多放 3 個 device pixel（`paint` 的 `SNAP_SLACK`，換成 CSS px 是除以 device scale factor）。
- debug build 的交叉檢查（`paint` 的 `ink_check`）：盒子的背景、collapsed border、行、outline 四個階段記錄的每個 item，`visual_rect` 經過它和盒子之間的 clip（盒子自己的 overflow clip、子 frame、`<svg>` 的 viewport、被替換元素的 content box）裁過之後，都在盒子的 ink 加上上面放寬的範圍裡，兩者都換到 root 的空間比。caret 不檢查：位置由選取決定，layout 不知道；空的可編輯元素比一行矮時它會超出盒子。`visual_rect` 是空的 item 也不檢查（只有 ZWSP 的文字、`<line>` 的 fill）：什麼都不畫，但轉過的話外框不是空的。

量到的（2026-12-09，`progress.md`）：每個 frame 改寬度、每一行都重新斷行、fragment 重建時，layout 多 2% 到 3%（每個 fragment 建好時合一次自己的、行的和子盒子的），paint 不變（交叉檢查只在 debug build）。Speedometer 上第 1、2 段合起來整套持平（cycle +0.2%）：ink 約 4 ms（整套的 0.6%；Editor-TipTap 編輯時重排的行逐 glyph 重讀 +3.9%，React-Stockcharts-SVG 每次重算 path 的範圍 +3.0%），第 1 段的 canvas `measureText` 少約 3 ms。

### 3. 照不會自己動的 clip 裁

做之前的樣子（讀程式）：

- `paint::paint_with` 從 `LayoutView` 走整棵 fragment tree；子 frame 的文件在同一次走訪裡畫進同一份 artifact。一個 stacking context 的子樹走五趟（找子 stacking context、背景、float、文字、outline）。
- 每個盒子的 property tree 狀態（transform、clip、effect）和它在 transform 空間裡的位置在 pre-paint 的紀錄上（`PrePaint::properties`）。
- 沿用有兩層：整個 stacking context 沒變就整塊拿（`Previous::subsequence`），否則逐個盒子比（`Previous::cached`）。

做的四件事：

1. **cull rect 從 property tree 來，paint 時算**（第 10 條）：盒子拿它的 `local` 狀態（自己的 transform、`clip`、`clip-path`、opacity 和 filter 都在裡面）的 cull rect 和它的 ink 比。一個狀態的 cull rect 是它的 clip 鏈上的矩形映射到它的 transform 空間的交集（經過 transform 時照 Blink 的 `CullRect::ApplyTransform`），往上走到「不重新 paint 也會動」的 transform 為止（成為 layer 的捲動容器的捲動位移、compositor 移動的 sticky、主 frame 的 viewport 的捲動）；這一段裡那之上的 clip 不算，第 4 段在這裡接上「往外擴」。會移動像素的 filter 的 output clip 和它外面的也不算：filter 底下的不照外面的 clip 裁（Blink 的 `ShouldUseInfiniteCullRect`）；盒子自己有這種 filter 時，它自己用 filter 外面的狀態判斷，因為 ink 已經含 filter 擴出去的範圍（Blink 是整個 layer 不裁）。machopo 的 transform 是 2D 仿射，沒有 perspective。同一次 paint 裡每個狀態算一次、記著，跨 paint 不存；跨 paint 只留上一次 paint 的 property tree 裡 cull rect 讀的值，給第 3 條找出哪些 node 變了。
2. **走訪時跳過**：fragment 的 ink 範圍（第 2 段）和 cull rect 不相交就整棵不走，五趟都是。
3. **沿用時比 cull rect**（第 11 條）：stacking context 判斷自己的盒子時（不含裡面的 stacking context 的），記下用到的每個狀態和那時的 cull rect，沒有東西裁它的也記（不在任何 clip 底下的狀態永遠沒有，不記）。整塊沿用的條件多一項：每一筆，現在的 cull rect 和記下的一樣；裡面的 stacking context 跟著整塊沿用，它們的紀錄也要一樣。紀錄照 paint 的順序存成一條（像 item 和 hit test 的對象），stacking context 記自己和裡面的那一段，整塊沿用時掃那一段、照搬到這次的那一條；在同一個 stacking context 的那一段裡和前一筆同一個狀態的不記。paint 開始時拿這次和上次 paint 的 property tree 逐個 node 比 cull rect 讀的值，標出自己或祖先變了的 node：一筆紀錄的狀態的 transform、clip、effect 都沒被標到，cull rect 一定一樣，不算；標到的才算出來比（第 13 條）。原本照記下的 `nested` 一層一層遞迴、每一筆都查這次 paint 的 cull rect：第 3 段段尾量 Speedometer 時，每次 paint 整頁比一次，Complex-DOM 約 2.5 ms／iteration，比出來全部一樣（`progress.md`）。判斷只看狀態的 cull rect、盒子的 ink 和位置、device scale factor，後三樣在整塊沿用時本來就沒變，所以 cull rect 一樣就判斷得一樣、畫出來的和重畫的一樣；沒判斷到的盒子在被裁掉的盒子裡，那個盒子照樣被裁掉。沒有東西裁的也記，因為 cull rect 也會從沒有變成有（捲動容器不再是 layer、filter 不再移動像素、不可逆的 transform 變成可逆）。原本寫「記下有沒有東西被裁掉和 stacking context 的 cull rect，沒有被裁掉或一樣才沿用」：stacking context 裡一個 `overflow: hidden` 的容器被 script 捲動時，stacking context 自己的 cull rect 不變，會少畫露出來的那一段，改成照狀態記。接著寫的是「只記有盒子被跳過的狀態（裡面的 stacking context 的合進外面那個，同一個狀態取交集），現在的 cull rect 包在記下的裡面才沿用」：上次跳過的這次也跳過，但沒跳過東西的 stacking context 什麼都不記，容器捲動之後照樣整塊沿用，上次畫的盒子現在整個在 clip 外面也還留著。多的 item 和 hit test 的對象都在 clip 外面、看不出來，但和重畫的不同：寫測試時抓到（現在的 `paint_controller::scrolling_a_box_out_of_a_clip_walks_its_stacking_context_again`，debug build 的 `assert_recorded` 比 hit test 的對象時失敗），改成比一樣。被跳過的盒子在 `PaintCache` 裡留著更早的紀錄（`Previous::cached` 現在只檢查它所在的 stacking context 上次有畫）：紀錄記著是所在的 stacking context 哪一次重畫時記的，和它最近一次重畫的不同就不用。

4. **compositor 照 layer 的第一個 item 認 layer**（第 14 條）：從（捲動容器、sticky、序號）改成照 layer 第一個 item 的元素和種類（和 raster invalidation 對 chunk 一樣），這樣找不到的（第一個 item 換了）再照它在同一個容器的 layer 裡排第幾，對上次沒被認走的；先對完照第一個 item 的，才照位置對，不然第一個 item 換了的會搶走別的 layer 照第一個 item 對得上的。document 自己的 layer 一直是第一個（`layerize` 一開始就放，可能是空的），不看第一個 item：Blink 的 root layer 的第一個 chunk 一直是 view 的背景的（`details.md` 的「比 cull rect 的成本和 compositor 怎麼認 layer」），machopo 的白底是 layer 的背景色、不是 item，html 和 body 沒有背景時第一個 item 是第一個畫東西的盒子的。第 3 段段尾量到：一個整個在 clip 外的元素被裁掉、它的 layer 不見之後，後面的序號錯開，內容沒變的 layer 也重建（`progress.md`）。

確認過的（測試在 `progress.md` 的第 3 段）：

- script 捲 `overflow: hidden` 的容器、`scrolling="no"` 的 iframe 之後，新露出來的內容有畫、hit test 找得到。
- 被裁掉的元素之後要重畫（它的背景圖載入、選取改變）時：照現在的規則，找不到它上次畫的盒子時那一次 paint 不整塊沿用 stacking context，盒子還是逐個沿用。不另外處理；量到有影響再說。
- 被裁掉的盒子裡的 out-of-flow 盒子、float、stacking context：它們的位置可能在 clip 裡面，照它們畫的地方各自判斷（stacked 的在 stacking context 的清單裡；被拉進 clip 的 float 算進父盒子的 ink）。
- debug build 的交叉檢查（`assert_recorded`：hit test 的對象和 fragment tree 對得上）用同一個判斷。
- caret 在盒子的 ink 外時（第 2 段的交叉檢查不查它）：盒子被裁掉時 caret 也不畫（Blink 也是）。

### 4. 使用者捲得動的容器和主 frame 的 viewport

分三小段（第 19、21 條）：4a 和裁的範圍無關，先做；4c 是 4b 量長頁面時加的。

**4a. 找 stacked 的盒子只走通往它們的路**（第 18 條）：

1. layout 建 fragment 時記下三件事，從子 fragment 的合上來（和 `sticky_below` 同一處）：它是不是 stacked（paint 從所在的 stacking context 的清單畫它）、是不是 stacking context、底下有沒有 stacked 的盒子。「底下」照 `stacking_children` 走的路：不是 out-of-flow 的子盒子，加上 out-of-flow 的位置（`out_of_flow`），不穿過 stacking context。做的時候簡化成子 fragment 全部都算（掛在 containing block 底下的 out-of-flow 盒子、stacking context 底下的也算進去），結果一樣：out-of-flow 盒子的父盒子是這個盒子或在它底下，它在那裡的位置已經讓那一路標上；stacking context 自己是 stacked，本來就算。這樣合的時候只讀子 fragment 的 bit，不讀 style。
2. `stacking_children`（paint 和 hit test 共用）只進底下有 stacked 盒子的子盒子；進不進去、是不是 stacked 讀這幾個 bit；style 只在子盒子是 stacked 或底下有的時候讀（它是不是 out-of-flow，是的話在它父盒子記的位置收；收到的讀一次 `z-index`）。找到的盒子、順序和排序和現在一樣。paint 和 hit test 其他判斷盒子是不是 stacked 的地方也讀 bit。

**4b. 往外擴、捲得夠遠才重新 paint**（第 16、17 條）：

1. 往外擴多少（第 16 條）：cull rect 經過使用者捲得動的容器（和主 frame 的 viewport）時，從 scrollport 開始（不管外面的 clip）往外擴 4000 px（換到容器的空間：乘上 root 到那裡的縮放）；兩個軸都能捲時各擴一半，一個軸超出能捲的範圍的那一份給另一個；每個軸每一邊至少 1024 px、至多能捲的範圍，最後和內容的範圍取交集。scrollport 的面積在 100000 px² 以下的（主 frame 的 viewport 不算；跨 process 的子 frame 的 viewport 算）只擴 1024 px。這些距離都是 CSS px。原本寫「都乘上 `1 + (DPR − 1)`（面積乘它的平方）」，實作時（2026-12-10）改掉：Blink 的空間是 device pixel，常數乘上 `ExpansionRatio`（`1 + (DPR − 1) × kCullRectExpansionDPRCoef`，係數預設 1，就是 DPR）才換成 device pixel，結果就是這些 CSS px；machopo 的空間是 CSS px，再乘一次就比 Blink 擴得多。Blink 排除的是 global root scroller（`IsSmallScroller` 看 `RequiresCompositingForRootScroller`，`CompositingReasonFinder` 只給最上層 main frame 的），跨 process 的子 frame 的 viewport 不是。
2. 什麼時候換（第 17 條）：每個這種容器記下上次換 cull rect 時的捲動位移。捲動之後（compositor 捲的隨 `BeginMainFrame` 回到 main thread，script 捲的也一樣），任一個軸離那個位移 512 px 以上、而且往那邊還有沒記錄的內容，才重算；重算出來的超出舊的 512 px 以上、或碰到舊的沒碰到的內容邊緣，才換。這個位移是 paint 開始時比 property tree 的輸入之一（第 13 條）：換了的容器底下用到它的狀態被標到，那些 stacking context 重走，盒子照舊從上次拿。沒捲夠遠的 frame 照舊沿用上一次的 paint（`FrameWidget::painted`）。判斷在 frame 的 paint 開始前（`FrameView::paint`）：compositor 捲了之後，main thread 的 scroll steps 本來就要一個 frame（位移變了要發 `scroll` 事件），Blink 也是在 lifecycle 裡（`CullRectUpdater`）判斷。原本打算讓 `apply_compositor_scroll` 在捲得夠遠時另外要一個 frame，做的時候發現多餘，拿掉了。
3. compositor 那一側不改（第 20 條）。原本要讓 `PictureLayer` 照 cc 的 `recorded_bounds`（layer 的範圍和 display list 的範圍的交集）不 raster 外面的 tile、範圍變了時新露出來的和不再有的兩塊都算 invalidation；做了一版之後（2026-12-10）發現 machopo 本來就是這樣：沒有 op 畫到的 tile 不 raster，display list 的範圍外一定沒有；raster invalidation 對每個出現、消失、變了的 item 都算舊的和新的範圍，display list 的範圍只因為這些變。範圍外露出的是底色，和還沒 raster 好的 tile 一樣。那一版要跟著改 compositor 的 5 個測試、量不到好處，拿掉了。
4. main thread 的 hit test 走 fragment tree，不受影響。給 compositor 的區域（wheel listener、要 main thread 捲的、子 frame 的歸屬）只有記錄過的範圍有：捲進來、還沒重新 paint 的那一段，compositor 會當成沒有 listener。Blink 也是；往外擴的距離就是為了這個。

**4c. 一個 block 裡跳過記錄範圍外的行**（第 21 到 25 條）：盒子沒被跳過時，照每一行的 ink 範圍在 block 的方向上跳過 cull rect 外的行。4b 之後盒子沒被跳過就每一行都畫，同一段裡約 2 萬行時每次 paint 7 萬個 item（`progress.md` 的 4b）。

1. 每一行的 ink（第 22 條）：`LineFragment` 存 block 方向的上緣和下緣，從 block 的 border box 的原點算：行框、`line_ink`（文字、行內盒子、行尾那一格）和跟著這一行畫的 atomic inline（不是 stacked、沒被 `text-overflow` 藏起來的）的 ink 合起來；line clamp 藏起來的行照舊不畫，範圍只有行框。layout 算盒子的 ink 時逐行算、存下來（`ink::set`）。盒子的 ink 不合進行框，盒子整個在 cull rect 裡時也逐行看（實作時改的，理由在第 22 條）。
2. 逐行比（第 23 條）：line phase、outline phase 和 debug build 的 hit test 交叉檢查，每一行拿它的範圍和盒子 contents 的狀態的 cull rect 比，比法和判斷盒子的一樣（只比 block 方向，放寬 3 個 device pixel，沒有東西裁時不跳過）；外面的行不畫，也沒有 hit test 的對象。debug build 的 ink 交叉檢查也查每一行畫的 item 在那一行的範圍裡。
3. 有行的盒子，contents 的狀態的 cull rect 也記進 stacking context 的紀錄（第 11、13 條；和判斷盒子自己的狀態不同時）：它換了，那個 stacking context 才重走。
4. 逐行沿用（第 24 條）：跳過了行的盒子在 `PaintedBox` 另外記下判斷行時 cull rect 在 block 方向的上下緣、第一個畫的行，和從那裡到最後一個畫的行每一行的 item 和 hit test 對象到哪裡為止（從盒子的 line phase 的範圍算），放在 `Box` 裡（每個畫過的盒子都有 `PaintedBox`，跳過了行的很少；實作時改的，理由在第 24 條）。上次的記錄在 `keep_painted` 換上這次的 `PaintedBox` 時搬進 `CachedBox`。沿用時：上下緣和上次一樣，整段搬、記錄留著；上次沒跳過、這次每一行都畫，整段搬；上次跳過了的逐行看，兩次都畫的行照搬，新進來的畫；上次沒跳過、這次跳過的（剛碰到範圍邊緣，沒有逐行的記錄）重畫範圍裡的行。行上有 atomic inline 的盒子照舊每次重畫它的行。
5. item 的 id（第 25 條）：`DisplayItem` 多記畫它的 layout box（`BoxFragment` 多存 layout box 在 box tree 裡的編號），和它在第幾行、那一行的第幾段（行尾那一格在所有段之後）；paint 進一個盒子的 phase、一行的一段時設好（Blink 的 `ScopedDisplayItemFragment`），沿用的 item 帶著原本的，所以盒子重建了（layout box 換了）的新 fragment 不沿用上次的 item。table 的 collapsed border 多一個種類（Blink 的 `kTableCollapsedBorders`）。
6. raster invalidation 在整個 layer 裡認 item（第 25 條）：id 是元素、種類、layout box、第幾行、第幾段、同一段裡同種的第幾個（照舊在 chunk 裡數）；對上的 item 比它所在 chunk 的狀態（照 chunk 對記住）、內容和先後，對上的舊的位置在前面對上過的之前的算換了順序（Blink 的 `DisplayItemRasterInvalidator`）；整塊沿用的 chunk 照舊只複製、當成一個比先後。chunk 不再有 id。debug build 檢查 id 在 layer 裡不重複。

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
  - reftest 和 WPT：`css/css-overflow`、`css/cssom-view`、`css/css-position`、`css/css-transforms` 跑過；用得到 `overflow: hidden` 加 script 捲動、清單上還沒有的 WPT 的 reftest，通過的 7 個加進清單。
- 第 4 段：
  - 4a：`layout`：三個 bit 照 style 和子 fragment 合上來（out-of-flow 的位置、它的 containing block 在外面的、stacking context 擋住的、float 和 flex item 裡的）；`paint`：stacking context 的子清單和沒有 bit 時一樣（z-index、tree order、flex 的 `order`、out-of-flow 的位置），只進通往 stacked 盒子的路（計數）；hit test 找到的照舊。
  - 4b：捲動之後新的範圍有記錄、舊的沿用；離邊緣還遠時不重新 paint；捲動的情境測試；長頁面的量測重跑一次。原本有「範圍外的 tile 不 raster」：第 3 條拿掉之後，這是 compositor 原本的測試（`a_tile_outside_the_content_is_not_rastered`）。
  - 4c：
    - `layout`：每一行的範圍（行框、文字的 ink、陰影、裝飾線、行內盒子、atomic inline、行尾那一格；stacked 和被 `text-overflow` 藏起來的 atomic inline 不算）；layout box 的編號在 box 還在時不變。
    - `paint`：cull rect 外的行沒有 item 和 hit test 的對象，裡面的和跨在邊上的有；ink 超出行的（陰影、大的字、裝飾線）照 ink 判斷；outline 也一樣；捲夠遠之後新的範圍裡的行有記錄，兩次都畫的行照搬、只畫新進來的（計數），結果和全部重畫一樣。
    - raster invalidation：html 和 body 都沒有底色的頁面換記錄的範圍時，viewport 裡不重新 raster；有自己狀態的盒子被裁掉、前後兩段合成一個 chunk 時只有它的範圍；前面的行被裁掉時只有那幾行；匿名 block 的行、偽元素的盒子、block 裡夾 block 時分在前後兩個匿名 block 的行內盒子的 id 不重複。
    - 長頁面的「同一段裡很多行」重量，多量「捲動」；逐行沿用關掉再量一次。
- 每段的新行為跑了 mutation test：弄壞了什麼、哪個測試抓到在 `progress.md`，等價的記在 `docs/test-gaps.md`。
- 量測：每段改之前和之後各錄一次 trace（第 1、2 段看 layout 的時間，第 3、4 段看新記錄的 item 數和 paint 階段的時間）；整套 Speedometer 在使用者要求時跑（第 1、2 段一起、第 3 段、4a、4b 和 4c 一起）。

### 分階段

1. 文字真正的 ink 範圍。量 layout 多出來的時間。
2. 盒子的 ink 範圍存在 fragment 上。
3. 照不會自己動的 clip 裁。量 Speedometer。
4. 使用者捲得動的容器和主 frame 的 viewport，分三小段：4a 找 stacked 的盒子只走通往它們的路，4b 往外擴、捲得夠遠才重新 paint，4c 一個 block 裡跳過記錄範圍外的行。量長的頁面。

每一段開始前只決定那一段的事。四段都做完了（`progress.md`）。

## 缺點

- paint 的沿用多一個輸入（cull rect）：漏比的話是該畫的沒畫，比配置或效能的錯難發現。
- 會畫出新東西的功能要讓 fragment 的 ink 範圍包含它；漏了是那個東西在邊上被裁掉。靠 debug 的交叉檢查守。
- 第 1 段：建行時每個 glyph 多查一次；`text` 多一份跟著字型的快取。
- 第 3 段：script 每個 frame 捲 `overflow: hidden` 的容器時，每個 frame 新露出來的那一段要記錄（原本是整份都在、只重新 raster）；容器所在的 stacking context 每次重走（盒子照舊從上次拿 item），裡面判斷過盒子的 stacking context 整個看得到也重走（Blink 沿用整個畫完的，第 11 條）。
- 第 4 段：原本整份都記錄，compositor 捲到哪裡都有內容可以 raster，給 compositor 的區域也是整份文件的；現在捲得比 main thread 快時會露出沒畫的部分、那一段的 wheel listener 也還不知道（Chrome 也是），而且多一條「捲動 → 判斷 → 重新 paint」的路要維護。fragment 多三個 bit，layout 要讓它們和 style 一致（第 18 條）。4c 的 `DisplayItem` 大 16 bytes、`BoxFragment` 大 4 bytes、每一行多 8 bytes；很多段落的頁面上記錄那一步和 pre-paint 慢約一成，是東西放的位置，不是多做了事（第 25 條）。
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
9. 平移表達不了的子孫（不是平移的 transform、`position: fixed`、sticky、compositor 會動的）不算進祖先的 ink：盒子的 ink 只合不是 stacked 的子孫（它們只會平移）；stacked 的盒子（定位的四種和 stacking context，上面這幾種都是）第 3 段在 stacking context 的清單裡各自判斷，cull rect 照第 4 條映射進它的空間。Blink 和 WebKit 的做法（`details.md` 的「平移表達不了的子孫」）；machopo 的 paint 本來就照 Blink 的 `PaintLayer` 把它們另外畫。layout 不必知道 transform 的矩陣、sticky 的位移和 viewport，捲動、sticky 移動、transform 改變都不必重算祖先的。不選全部算進去（Firefox）：sticky 的位移在 layout 之後才算、每次捲動都變，祖先的 ink 要跟著重算，main thread 的 transform 動畫每個 frame 也是；fixed 照樣要另一條路，stacked 的盒子也不經過祖先的那一次判斷。也不選遇到就當無限大：有定位子孫（卡片裡 `position: relative` 的徽章）的盒子就永遠不裁。代價：整個在畫面外的 stacking context 不能一次跳過，底下 stacked 的盒子一個一個看（Blink、WebKit 也是）；`stacking_children` 找它們時走整棵子樹，第 3 段另外處理、量了再定（第 12 條）。
10. （第 3 段）cull rect 在 paint 時算：每個盒子拿 `local` 狀態的 cull rect 和自己的 ink 比，同一次 paint 裡每個狀態算一次、記著，跨 paint 不存（算法在第 3 段的「要做的」第 1 條）。這是 Blink 2021 年以前的做法（paint 走到一個 layer 時沿 property tree 映射，記下這次的 cull rect 給下一次比），WebKit 和 Firefox 現在也是 paint 時算；只有「照狀態記著」是 machopo 的：它沒有 `PaintLayer`，每個盒子已經有 pre-paint 給的狀態，而狀態只在 Blink 會建 layer 的那幾種盒子上改變，判斷的單位差不多細（`details.md` 的「cull rect 什麼時候算、存在哪裡」）。不選存在 pre-paint 的紀錄上（Blink 2021 年起的 `CullRectUpdater`）：pre-paint 整棵沿用沒變的子樹，捲動和 sticky 的位移在走完之後直接改 matrix，存的 cull rect 會過期，要多兩條失效的路。Blink 換過去的兩個理由在這裡：compositor 捲動之後要不要重畫，第 3 段用不到（會被裁的 clip 變了本來就會 paint），第 4 段在 paint 之前另外判斷；clip 變了就整棵重畫，是因為舊的做法要 paint 走到一個 layer 才知道它的 cull rect，這裡任何一個狀態的都能直接從 property tree 算，沿用時只比 stacking context 上次判斷盒子用到的那幾個狀態，變了才重走（第 11 條）。這個做法列在「之後的可能」。也不選 paint 走訪時往下傳（Firefox；WebKit 在一個 layer 裡）：out-of-flow 的盒子畫在 parent 放的位置、被 containing block 的 clip 裁，往下傳要像 Firefox 一樣另存一份（`OutOfFlowDisplayData`），五趟都要帶著；狀態裡本來就是對的 clip 鏈。代價：每次 paint 都重算（成本是碰到的狀態數乘上 clip 鏈的長度，做完量）；「照狀態記著」沒有前例，細節要自己驗證。
11. （第 3 段）整塊沿用 stacking context 時比 cull rect：每個 stacking context 記下判斷自己的盒子時用到的每個狀態和當時的 cull rect（沒有東西裁的也記，不在 clip 底下的不記），現在的每一筆都一樣、裡面的 stacking context 的也都一樣，才整塊沿用（第 3 段的「要做的」第 3 條）。整塊沿用的因此一定和重畫的一樣；比不過時重走，盒子還是一個一個從上次拿。當天先確認的是「只記有盒子被跳過的狀態，現在的包在記下的裡面就沿用」（範圍變小時不重畫，多留的 item 和 hit test 的對象在 clip 外面、看不出來）：寫測試時發現和重畫的不同，debug build 的交叉檢查和測試的 harness 都失敗，改成這一條（使用者確認）。成本：每個盒子多比一次狀態（通常和上一筆一樣）、偶爾記一筆；整塊沿用時每一筆查一次這次 paint 記著的 cull rect，不超過重走時判斷的盒子數。這只算了一個 stacking context：每次 paint 整頁都比，第 3 段段尾量到約 2.5 ms／iteration，怎麼比改成第 13 條。多的重走只在 cull rect 變了時：script 捲使用者捲不動的容器、clip 裡的 transform 或 clip 改變；第 3 段裡使用者捲成為 layer 的容器不改變任何 cull rect，Speedometer 測的步驟用 script 捲的（editor 的 `#editor`、news 的 `#page`）都是這種（讀 suite 的程式）。script 每個 frame 捲一次時（量到的在 `progress.md`），跑馬燈（沒有盒子整個出去）每次重走所在的 stacking context，Blink 也是；裡面整個看得到的 stacking context 也重走，Blink 不用。Blink（`details.md` 的「cull rect 變了時沿用什麼」）：cull rect 變了時，上次「可能被裁」（`kMayBeClippedByCullRect`）的 layer 重畫，整個畫完的（`kFullyPainted`）照舊沿用、多的 item 留著，但開了 under-invalidation checking（拿沿用的和重畫的逐一比）時一律重畫。M50 起照「整個畫完的照舊沿用」（2017 年的 commit 訊息寫的理由是整個畫完的結果還能用；那時畫的範圍是 composited layer 的 interest rect：可見範圍往外 4000 px，超出舊的往外 512 px 才換）；「checking 時一律重畫」是 2017 年為了修 checking 的誤報加的，checking 只在 paint invalidation 的 web test 開著。不 stacked 的 `overflow: hidden` 盒子的 layer 不自己畫，一直是「可能被裁」，cull rect 一變就重畫所在的 stacking context。Firefox 在 script 捲這種容器時把容器裡的 display item 丟掉重建；WebKit 重畫容器的範圍（像素）。不選先確認的那一條：和重畫的不同。不選放寬檢查（交叉檢查和 harness 允許多出 clip 外的 item 和對象）：檢查變弱，Blink 也是因此在 checking 時一律重畫。不選照 Blink 分兩條路（平常沿用整個畫完的，檢查時一律重畫）：平常跑的那條沒有被檢查到。照 Blink 的 `kFullyPainted` 精確地做（記下每個 stacking context 有沒有被裁到）列在「之後的可能」。也不選只記 stacking context 自己的狀態（「要做的」第 3 條原本的字面）：`overflow: hidden` 的容器捲動時會少畫。
12. （第 3 段）`stacking_children` 在第 3 段照舊走整棵子樹（被裁掉的盒子裡也進去找 stacked 的子孫，第 9 條）；段尾量 Speedometer 時看它在剩下的 paint 裡佔多少，夠多就在第 3 段加做，否則第 4 段做（長頁面上它每次 paint 走整份文件，一定要處理）。量到的（第 1、2 段的 profile）：整套約 2 ms／iteration，`paint_with` 的 8%，集中在 TodoMVC-ES6-Webpack-Complex-DOM 和 React-Complex-DOM（各約 0.5 ms，是它們 paint 的兩成，九成以上在同一層的一個 stacking context 裡）。Speedometer 的 TodoMVC 每一項裡都有 stacked 的盒子（它的 `todo-item.css`：`.todo-item`、`.display-todo` 是 `position: relative`，勾選框是 `position: absolute`），能跳過也還是每一項都要進去。到時候的候選：layout 在 fragment 上記自己是不是 stacked、是不是 stacking context、底下（不穿過 stacking context）有沒有 stacked 的盒子，建 fragment 時由下往上合；`stacking_children` 跳過沒有的子樹，判斷時不讀 style 的好幾組欄位。Blink 和 WebKit 用 layer 樹，z-order 的清單存著、子 layer 變了才重建（`DirtyStackingContextZOrderLists`、`m_zOrderListsDirty`），不走一般的盒子；Firefox 沿 placeholder 標記要進去的路（`NS_FRAME_FORCE_DISPLAY_LIST_DESCEND_INTO`）。不選照 stacking context 的 root 的 fragment 快取清單：裡面任何地方變了 root 就是新的 fragment，量到的那一個每一步都重畫。2026-12-10 第 3 段段尾量到的和之前差不多（`paint_with` 的 9.1%，ES6-Webpack 和 React 各約兩成；`progress.md`），確認第 4 段做：第 3 段先處理它自己帶進來的成本。做法是第 18 條。

2026-12-10 確認：

13. （第 3 段）整塊沿用時怎麼比 cull rect（第 11 條）：紀錄照 paint 的順序存成一條（像 item 和 hit test 的對象），stacking context 記自己和裡面的那一段，整塊沿用時掃那一段、照搬到這次的那一條，不再沿 `nested` 一層一層到 `subsequences` 裡找。paint 開始時拿這次和上次 paint 的 property tree 逐個 node 比 cull rect 讀的值（transform 的 parent、matrix、compositor 會不會不重新 paint 就移動它；clip 的 parent、transform、矩形；effect 的 parent、filter 會不會移動像素、它的 output clip），一趟標出自己或祖先變了的 node（node 排在 parent 之後）；一筆紀錄的狀態的三個 node 都沒被標到，cull rect 一定一樣，不算；標到的才算出來比。量到的（第 3 段段尾，`progress.md`）：第 11 條原本的比法每次 paint 整頁比一次，Complex-DOM 每次 paint 約 1500 次、全部一樣，一次約 400 個 cycle（一半遞迴查 map，一半查和算 cull rect），合計約 2.5 ms／iteration，約是那幾個 suite 記錄省下的一半；那時每一步 transform 和 clip node 只變 0 到 3 個。不選只把紀錄存成一條：剩下每次 paint 每個用到的狀態算一次 cull rect，估計只省一半多。不選在 pre-paint 寫 node 的地方記下改變：寫的地方有六種（走訪時三棵樹各一處、`scroll_in_place`、`sticky_in_place`、`empty_unused`、`unscrolled` 改 compositor 捲的容器的 matrix、空位太多時整棵重新編號），漏一個就沿用錯；比 tree 只在 paint 裡，對不對不靠每個寫的地方。不選第 4 段換成 Blink 的 `CullRectUpdater`（cull rect 存在 layer 上，只更新 property 變了而標記的，沒有標記時一開始就返回；paint 不比，`details.md` 的「比 cull rect 的成本和 compositor 怎麼認 layer」）：它圍著 `PaintLayer` 寫（每個 layer 兩個 cull rect、沿 layer 樹走、另外帶 absolute 和 fixed 的 containing block），machopo 沒有，要補一個像 layer 的結構或「哪個 node 變了要重畫哪些 stacking context」的反查表，標記也要接上上面六種地方，還有一串特例（fixed 的盒子跟著 view 的 clip、subframe、SVG 隱藏的容器、暫時換 cull rect 的 paint）；第 4 段「捲得夠遠才換 cull rect」三種做法都要記下每個容器上次用的範圍，不因此變簡單。WebKit 和 Firefox 沒有沿用時比的這一步（第 11 條）。代價：每次 paint 多比一次所有 node（Complex-DOM 約 1900 個；有 compositor 捲的容器時，paint 本來就複製一份 tree），多存一份上次的值。原本估計每次 paint 的比對從約 150 µs 降到 25 µs 左右；做完量到約 70 到 80 µs（第 3 段段尾，`progress.md`）：比 tree 本身便宜（Complex-DOM 的六個約 11 個樣本），但原本的遞迴大半在等記憶體，它讀過的 `subsequences` 項目接著要被 `PaintCache::moved` 改位置，拿掉之後這些 cache miss 改由 `moved` 付（指令沒變，cycle 多了約七成），估的時候沒算到。剩下的照第 15 條。
14. （第 3 段）compositor 照 layer 的第一個 item 認 layer：從（捲動容器、sticky、序號）改成（捲動容器、sticky、第一個 item 的元素和種類、同樣開頭的第幾個），和 raster invalidation 對 chunk 一樣；這樣找不到的（第一個元素換了）再照原本的序號對上次沒被認走的，不整個重新 raster；document 的 layer 一直是第一個，照舊對上次的。量到的（第 3 段段尾，`progress.md`）：ES6-Webpack 和 React 兩個 Complex-DOM 的 `.tree-area` 的內容被不跟著它捲動的內容隔開、分成三個 layer，夾在中間的一個元素整個在 clip 外時被裁掉、沒有 layer，兩邊的 layer 合成一個、後面的序號錯開，內容沒變的 layer（536 個 item）也重建，每個 iteration 兩次（重建的 item 900 → 1716）。Blink 照第一個 paint chunk 對上次的 layer（`OldPendingLayerMatcher`、`PendingLayer::Matches`），對不上就是新的；WebKit 的 compositing layer 屬於元素的 `RenderLayer`（`RenderLayer::ensureBacking`）；Firefox 的 WebRender 的 picture cache slice 照建立的順序編號（`SliceId`），和現在一樣。不選照 Blink 的 `LayerizeGroup` 把內容併回前面沒有重疊的 layer：這一頁的 `.tree-area` 會一直是一個 layer、layer 也少很多，但改的是每一頁的 layer 數（compositor、raster、記憶體都跟著變），要另外量；它也取代不了這一條（layer 還是會因為別的原因出現或消失，Blink 兩個都有）。列在「之後的可能」，之後另開 RFC。做完量到 React 每個 iteration 重建的 item 1716 → 665（估計約 640，`progress.md`）。
15. （第 3 段）`PaintCache::moved` 的成本：第 3 段照現在收，不在這一段改 `subsequences` 的存法。第 13 條做完之後，整塊沿用時沿 `nested` 遞迴、一個一個到 map 裡改位置的 `moved`，在 Complex-DOM 的六個從 45 個樣本變成 75 個（指令沒變，多的是等記憶體），和比對剩下的成本差不多（`progress.md`）。不選在這一段照 Blink 的 `SubsequencesData` 照 paint 的順序存、整塊沿用時往後掃、拿掉遞迴：這是另一個設計改變，要另外列選項，WebKit 和 Firefox 怎麼做也還要從原始碼查；`moved` 在第 2 段就有（49 個樣本），第 3 段的目標（裁掉看不到的盒子、layer 不因為序號錯開而重建）都量到了。列在「之後的可能」。
16. （第 4 段）往外擴多少照 Blink 的預設（4b 的第 1 條）：4000 px；兩個軸都能捲時各一半，一個軸超出能捲的範圍的那一份給另一個；每個軸每一邊至少 1024 px、至多能捲的範圍；scrollport 的面積在 100000 px² 以下的（主 frame 的 viewport 不算）只擴 1024 px；這些距離都是 CSS px（`CullRect::ApplyScrollTranslation`、`LocalPixelDistanceToExpand`，`details.md` 的「使用者捲得動的容器：兩邊現在怎麼做」；原本寫的「都乘上 `1 + (DPR − 1)`」是讀錯了，見 4b 的第 1 條）。machopo 和 Blink 一樣先記錄再 raster：4000 px 遠大於 raster 預先準備的範圍（主 frame 是 viewport 往外一個長邊，子 frame 是看得到的部分往外 256 CSS px），捲過 512 px 才重畫一次；小的容器很多時不會每個都記錄 8000 多 px；每個捲動容器記錄的範圍有上限，長頁面上 paint 的成本不再跟著文件的長度。不選 Firefox 照 viewport 的倍數（桌面縱向 3.5 倍，橫向靜止 1.5 倍、捲動中 1.25 倍；超過 1 的部分再照容器的大小縮小，對齊到 128 到 1024 px 的格線；`AsyncPanZoomController::CalculateDisplayPortSize`、`DisplayPortUtils`）：範圍跟著 viewport 的大小變，800×600 時縱向總共只記約 1536 px，重畫比較頻繁。WebKit 不先記錄、直接畫進 tile（主 frame 的 tile 涵蓋可見範圍寬的 2 倍、高的 3 倍，其他 layer 往捲動的方向多一個 512 px 的 tile；`TileController.mm`），沒有對應的記錄範圍。
17. （第 4 段）捲得夠遠才換 cull rect、重新 paint，照 Blink（4b 的第 2 條）：每個使用者捲得動的容器（含主 frame 的 viewport）記下上次換 cull rect 時的捲動位移；任一個軸離那裡 512 px 以上、往那邊還有沒記錄的內容才重算（`CullRect::HasScrolledEnough`），重算出來的超出舊的 512 px 以上、或碰到舊的沒碰到的內容邊緣才換（`CullRect::ChangedEnough`）。compositor 捲的隨 `BeginMainFrame` 回到 main thread 時判斷，script 捲的走同一條。這個位移當成 paint 開始時比 property tree 的輸入之一（第 13 條）：只有用到那個容器的狀態的 stacking context 重走，盒子照舊從上次拿。每個容器只記一個位移，用不到 Blink 的 `CullRectUpdater`（第 10、13 條沒選，「之後的可能」的那一條不變）。不跟 Blink 的「layer 本來就要重畫時順便換成目前的位移」（`ShouldProactivelyUpdate`）：Blink 的 cull rect 每個 layer 各一個，這裡的位移是整個容器共用的，換了的話底下沒變的 stacking context 也跟著重走。不選 Firefox 對齊格線、對齊後的範圍變了才重畫（`ScrollContainerFrame` 的 paint skipping）：不用記上次的位移，但在格線附近來回捲時，每跨一次就重畫一次。WebKit 的 tile 跟著涵蓋範圍移動、只畫新進來的，沒有記錄這一層。
18. （第 4 段）`stacking_children` 只走通往 stacked 盒子的路（第 12 條留到這一段，4a）：layout 建 fragment 時記下它是不是 stacked、是不是 stacking context、底下（照 `stacking_children` 走的路，不穿過 stacking context）有沒有 stacked 的盒子，從子 fragment 的合上來，和 `sticky_below`、`ink`、`reach` 一樣：fragment 換新，這幾個就跟著是新的，不必弄髒。`stacking_children`（paint 和 hit test 共用）只進底下有的子盒子，判斷讀 bit、不讀 style。被標記的那幾條路就是 Blink 的 layer 樹：沿著走等於 `PaintLayerStackingNode::CollectLayers` 走子 layer；Blink 的 LayoutNG 對 float 也是這樣（`HasFloatingDescendantsForPaint`，float 的 phase 跳過沒有的子樹）。不選照 Blink 和 WebKit 另建 layer 樹、存 z-order 清單、變髒才重建（`RebuildZOrderLists`、`collectLayers`；加入或拿掉 layer、stacking 相關的 style 改變時弄髒；`details.md` 的「找 stacked 的盒子」）：它們的 layout tree 可變、活得久，清單靠每個改動的地方記得弄髒（WebKit 的註解：「Ideally, we'd only dirty if the lists changed」）；machopo 的 fragment 不可變，變了的那一路整條換新，旁邊另一棵樹要嘛跟著重建（就是這一趟，搬到 layout），要嘛指著每次 layout 都換掉的 fragment、另外同步。量到成本的那一個（root stacking context）每一步都是新的 fragment，存著的清單也每一步重建；Blink 重畫一個 layer 時也照清單一個一個看子 layer 能不能沿用（`PaintLayerPainter::PaintChildren`）。不選 Firefox 建 display list 時順手收、最後排序（`SerializeWithCorrectZOrder`；被裁掉的子樹裡的 out-of-flow 靠每次建時沿路標記 `NS_FRAME_FORCE_DISPLAY_LIST_DESCEND_INTO`）：machopo 照 paint 的順序直接記錄，負的 z-index 在背景之前，要改成每個 phase 各記一張再接起來，cache 記的範圍也要改，換來的只是少走這一趟。也不選把清單存在 stacking context 的 fragment 上（第一次用時算、之後沿用）：只在同一個 fragment 再畫或再 hit test 時有用（4b 捲夠遠時的重畫、DOM 的 hit test），量到成本的那一個每一步都是新的；4b 量長頁面時，剩下的走樹還明顯再提。代價：fragment 多三個 bit。Speedometer 上省得不多：成本集中在 ES6-Webpack 和 React 兩個 Complex-DOM（`stacking_children` 各約是它們 `paint_with` 的 26%、29%），而它們的 root stacking context 裡幾乎都是 stacked 的盒子：外面那一大片 DOM 的 `.tree-area` 只是捲動容器（另外四個 Complex-DOM 用的樣式多了 `isolation: isolate`），723 個 tree item 每個有 3 個 Spectrum 定位的盒子。照 HTML 粗估，那裡約 3300 個盒子有約 2500 個是 stacked 的；進去的盒子 2579 → 1021，看的子盒子還是約 3300 個，省的主要是讀 style（`details.md`）。那兩頁要比 Blink 省，得做到不必一個一個看那些 stacked 的盒子（上次畫在一起、都沒變的一串整段搬過來）；Blink 也是一個一個看，這是 paint 的 cache 怎麼沿用的事，不在這一條。長頁面上 stacked 的盒子不多時，每次 paint 從走整份文件變成只走通往它們的路，這是第 4 段要的。
19. （第 4 段）分兩小段（4b 做完時多了 4c，第 21 條）：4a 是第 18 條，和裁的範圍無關，先做；做完量不量 Speedometer 由使用者決定。4b 是第 16、17 條，最後量長頁面。照 Blink 做、不另外選的：給 compositor 的區域只有記錄過的範圍有（Blink 也是）。原本 4b 還有照 cc 做的「compositor 知道 display list 只記錄了哪裡」：`PictureLayer` 照 cc 的 `recorded_bounds`（layer 的範圍和 display list 的範圍的交集）不 raster 外面的 tile，範圍變了時新露出的和不再有的兩塊都算 invalidation（`RecordingSource::UpdateInvalidationForRecordedBounds`）；做了之後發現 machopo 本來就是這樣，拿掉（第 20 條）。cc 的 `ComputeCheckerboardedNeedsRecord`（看得到的範圍裡有沒有沒記錄的）只拿來決定捲動時要不要進「smoothness 優先」（有的話不進，讓 main thread 新畫的早點上畫面；`ProxyImpl` 讀 `PrioritizeNewContentDueToCheckerboarding`，在 `kNewContentForCheckerboardedScrolls` 底下）和送出的量測；machopo 的 compositor 沒有這個模式，這一段不做。
20. （第 4 段）compositor 那一側不改，4b 的第 3 條拿掉（4b 做完時）：做了一版照 cc 的 `recorded_bounds` 不 raster 記錄範圍外的 tile、範圍變了時兩塊都算 invalidation，發現 machopo 本來就是這樣（`progress.md` 的 4b）：tile 先看有沒有 op 畫到它，沒有的不 raster，display list 的範圍外一定沒有；raster invalidation 對每個出現、消失、變了的 item 都算舊的和新的範圍，display list 的範圍只因為這些變。範圍外露出的是底色，和還沒 raster 好的 tile 一樣。不選照 cc 做：多一套和上面重複的機制，compositor 的 5 個測試要跟著改，量不到好處。
21. （第 4 段）多一小段 4c：一個 block 裡的行照每一行的 ink 範圍在 block 的方向上跳過記錄範圍外的（4b 做完時）。4b 量到同一段裡約 2 萬行時，每次 paint 7 萬個 item（Chrome 595 個），旁邊的小盒子換顏色時 paint 階段 20.01 ms（Chrome 0.85），這一段移動時 35.47 ms（Chrome 8.69；`progress.md` 的 4b）：盒子沒被跳過就每一行都畫。三個引擎都跳過範圍外的行（從原始碼查，`progress.md` 的 4b）：Blink 每一行比 ink（`PaintLineBoxChildItems`），WebKit 照平均行高估出第一行再修正（`InlineContent::boxesForRect`），Firefox 從上次的 line cursor 走（`GetFirstLineContaining`）。不選先不做、留在 `docs/limitations.md`：很長的 `<pre>`、純文字檔、log 這類頁面每個有重畫的 frame 多十幾到幾十 ms，第 4 段的目標（paint 的成本不跟著文件的長度走）在它們上面沒有做到。4c 開始前列它要決定的事（每一行的 ink 存在哪裡、逐行比還是直接找到第一行、盒子沿用上次的 item 時怎麼知道畫了哪些行）。

22. （第 4 段，4c）每一行的 ink 存在 `LineFragment` 上：block 方向的上緣和下緣（每行 8 bytes），從 block 的 border box 的原點算，是行框、行上的文字、行內盒子、行尾那一格和跟著這一行畫的 atomic inline（不是 stacked、沒被 `text-overflow` 藏起來的）的 ink 合起來（4c 的第 1 條）。`ink::of_box` 本來就逐行算 `line_ink`，順便存。盒子的 ink 不合進行框，盒子整個在 cull rect 裡時也逐行看（實作時改的，2026-12-10）：原本要合進去，好讓盒子整個在範圍裡時不必逐行看；但盒子和它的行比的是不同的 cull rect（盒子比自己的狀態的，行比 contents 的，捲動容器的 contents 還在捲動的空間裡），這條捷徑不成立；合進去也會讓空的行撐大盒子的 ink、改變第 2、3 段跳過盒子的結果。逐行比一行只是兩次比較，Blink 也每一行都比。只存 block 方向：判斷只用這個方向，Blink 也只比這個方向（`PaintLineBoxChildItems` 的 `IntersectsVerticalRange`，註解說 soft wrap 和 `<br>` 會畫到 inline 方向的 ink 外）；machopo 沒有 `writing-mode`，就是 y。三個引擎都每一行存一份，也都含行框：Blink 是行的 `FragmentItem` 的 ink overflow（`RecalcInkOverflow` 合進行裡的文字、inline 盒子和 atomic inline），WebKit 是 `InlineDisplay::Line::m_inkOverflow`，Firefox 是 `nsLineBox` 的 overflow areas（沒超出時是行本身）。debug build 的 ink 交叉檢查多查每一行畫的 item 在那一行的範圍裡。不選每個盒子只存「它的行的 ink 最多超出行框多少」：有一行特別大（大的陰影、很高的 inline-block）時整個盒子的每一行都放寬，沒有引擎這樣做。
23. （4c）逐行比，照 Blink（4c 的第 2 條）：line phase、outline phase 和 debug build 的 hit test 交叉檢查，每一行拿它的範圍和盒子 contents 的狀態的 cull rect 比，比法和判斷盒子的一樣。line phase 只在重畫行時走，outline phase 每次 paint 都走；2 萬行估計每次 paint 幾十 µs（沒量過，4c 量）。量了（2026-12-10，`progress.md` 的 4c）：每次 paint 逐行看的部分（outline phase 判斷每一行，沿用之前查行上的元素有沒有待重畫的）約 6 ns 一行，2 萬行的那一段約 0.1 ms，整個 paint 階段 0.56 ms（Chrome 0.87 ms），所以先不加。不選直接找到第一行（二分搜尋，前提是每一行的上緣和下緣都不往回，layout 存 ink 時順便算一個 bit，不符合的退回逐行比）：Firefox 在前提成立而且至少 20 行時記一個 line cursor、下次從那裡找（`GetFirstLineContaining`），WebKit 照平均行高估出第一行和最後一行再看相鄰的行修正、有一行違反就整段畫（`boxesForRect`）；machopo 的 fragment 不可變，沒地方放 cursor，所以是二分搜尋。好處是不再跟著行數走，代價是多一套前提和一條退回的路。先逐行比，量到看得到再加（「之後的可能」）。
24. （4c）盒子沿用上次的 item 時逐行沿用，兩次都畫的行照搬、只畫新進來的（乙，4c 的第 4 條）：只有跳過了行的盒子另外記下判斷行的範圍、第一個畫的行和每一行的 item 和 hit test 對象到哪裡為止（每行 8 bytes，2 萬行的那一段約 3 KB）。範圍和上次一樣時整段搬、不逐行看；上次沒跳過、這次也不跳過的盒子照舊整段搬，比 Blink 每個 item 查一次便宜；剛碰到範圍邊緣的盒子（上次沒跳過）沒有逐行的記錄，重畫範圍裡的行，每次換範圍只有一兩個普通段落。範圍換一次（捲過 512 px）約畫 20 行。三個引擎都只處理新進來的部分：Blink 重走 layer 時每個文字 item 照（`LayoutObject`、種類、`FragmentId`）從 cache 拿（`PaintController::UseCachedItemIfPossible`，`TextFragmentPainter::Paint` 的 `UseCachedDrawingIfPossible`），和 layer 為什麼重走無關（`kMayBeClippedByCullRect` 只決定要不要重走，對應第 11、13 條）；Firefox 換 displayport 時只重建新多出來的那一塊（`InvalidateForDisplayPortChange`），其他照 frame 和 per-frame key 對回原本的 item（`HasMatchingItemInOldList`）；WebKit 不跨 paint 留 display list，畫好的 tile 照用、只畫新進來的。不選範圍換了時有跳過行的盒子重畫範圍裡的行（甲）：約 200 到 360 行、估約 0.3 ms，raster invalidation 還要逐個比它們的內容；它是乙的一部分，先做，做完乙後把逐行沿用關掉再量一次，量得到差別才留乙。量了（2026-12-10，`progress.md` 的 4c）：同一段很多行的頁面每個 frame 捲 100 px，每次 paint 新畫的 item 從 1,245 個變 88 個，paint 階段從 1.96–2.13 ms 變 1.09–1.39 ms，留乙。記錄一開始直接放在 `PaintedBox` 和 `CachedBox` 裡，`PaintedBox` 從 208 bytes 變 288 bytes；每個畫過的盒子都有一個，跳過了行的很少，所以改成放在 `Box` 裡（232 bytes）：沒跳過行的盒子判斷一樣時一定也每一行都畫，`CachedBox` 不必另外留判斷行的範圍。時間上量不出差別，每個盒子少 56 bytes。也不選跳過過行的盒子永遠不沿用（丙）：同一個 stacking context 裡任何東西變了，這一段每個 frame 都重畫範圍裡的行。原本以為甲就是 Blink 以 layer 為單位的規則，查了之後（上面）不是，改成乙（使用者確認）。
25. （4c）raster invalidation 在整個 layer 裡認 item，不再認 chunk（乙，4c 的第 5、6 條）：chunk 只是「同一個狀態的一段」；item 照 id 在整個 layer 裡對，每一對比它所在 chunk 的狀態、內容和先後；整塊沿用的 chunk 照舊只複製。原本 chunk 照第一個 item 認（元素、種類、同樣開頭的第幾個），4b 的記錄範圍移動時第一個 item 被裁掉的 chunk 換了 id，整個 chunk 原本在哪、現在在哪都重新 raster：html 和 body 都沒有底色、400 個盒子的頁面捲 600 px，要重新 raster 的 348 個矩形裡 24 個在 viewport 裡（整個畫面），body 有底色時 24 個、都不在 viewport 裡；長頁面上每次換範圍（約捲 512 px 一次）都這樣，根的 chunk、stacking context 的 chunk、從有自己 clip 的盒子出來之後接著畫的那段都會。另外兩種：一個有自己狀態的盒子（`overflow: hidden`）被裁掉、前後兩段合成一個 chunk，後一段整段重新 raster（範圍越過它時一次）；4c 前面的行被裁掉，後面的 item 在 chunk 裡的序號錯開。id 要在 layer 裡唯一，所以除了元素、種類，還帶畫它的 layout box、它在第幾行和那一行的第幾段（Blink 的 `DisplayItem::Id` 是 client、種類、fragment，client 是 `LayoutObject`，行裡的 item 用 `ScopedDisplayItemFragment` 帶上 layout 編的 `FragmentId`），同一段裡同種的第幾個照舊在 chunk 裡數；debug build 檢查 id 不重複（Blink 的 `PaintController` 在 DCHECK 時、Gecko 的 `AssertUniqueItem` 也檢查）。這樣 id 不受別的地方裁掉什麼影響，照 id 比和整塊沿用兩條路的結果一樣，debug build 的交叉檢查照舊。先後照 Blink 的 `DisplayItemRasterInvalidator`：對上的舊的位置在前面對上過的之前的，才算換了順序；原本是排序後逐個位置比，整塊沿用的 chunk 當成一個時兩條路會不一樣。列選項時（2026-12-10）只寫了「第幾行、第幾段」；對照程式之後發現不夠：machopo 的 client 是元素，比 Blink 的 `LayoutObject` 粗：匿名 block 的行裡的文字和行內盒子認的是外面的元素（文字直接在有 block 子盒子的元素裡、block 裡夾 block），偽元素的盒子認的是它的元素；同一個元素的兩個盒子分在不同 chunk（中間夾了有自己 clip 的盒子、元素自己 `overflow: hidden` 而偽元素在裡面）時 id 重複，每次 paint 都配錯。照 Blink 加上 layout box（box tree 裡的編號，box 還在就不變，`BoxTree::allocate` 重用拿掉的 box 的編號時內容照樣比；使用者確認）。實作時另外改了兩處（2026-12-10）：table 的 collapsed border 和 table 自己的背景都是 table 的盒子畫的同一種，中間的 cell 有自己的狀態時分在兩個 chunk、id 重複，照 Blink 給它自己的種類（`kTableCollapsedBorders`）；盒子重建了（例如 SVG 的圖片來了）時，`PaintController` 原本把新的 fragment 當成同樣的畫法、沿用帶著舊 layout box 的 item，現在 layout box 不同就不沿用（Blink 新的 `LayoutObject` 也沒有 cache 的 item）。不選在整個 layer 裡數「同樣的 id 的第幾個」：前面的重複的被裁掉時後面的照樣錯開，整塊沿用的 chunk 也要每個 item 算一次 hash。Blink 的 chunk 由開它的範圍命名（`ScopedPaintChunkProperties`，layer 的 `kLayerChunk`、`kLayerChunkForeground`，註解寫「gives the chunk a stable id」），從內層接回來的那段拿第一個 item 的 id（`~ScopedPaintChunkProperties` 的註解、`PaintChunker::UpdateCurrentPaintChunkProperties`），對不上的舊 chunk 整個範圍重新 raster（`kChunkDisappeared`）：第一種只修了一部分，第二種不修。Firefox（WebRender）不靠 id：每個 tile 的 quadtree 葉子照順序比碰到它的 primitive 的內容（`quadtree.rs` 的 `update_dirty_rects`、`compare.rs` 的 `compare_prim`），別的地方裁掉什麼不影響這個 tile。WebKit 不比 display list。不選照 Blink 給 chunk 命名（甲：接回來的那段和第二種不修；整塊沿用是逐個 item 複製、重新切 chunk，名字要跟著重放）、照順序補認（丙：第 14 條 compositor 認 layer 的做法，改動最小，第二種不修，新 chunk 的第一個 item 剛好和另一個舊 chunk 的開頭同 id 時配錯）、照實際從哪裡複製來認（丁：做了原型，只有沿用的那條路有效，照 id 比的那條對不上，debug 交叉檢查失敗）。成本：`DisplayItem` 多 16 bytes（240 變 256），`BoxFragment` 多一個 `u32`（360 變 368 bytes）；`invalidation` 改寫，執行時間和原本差不多（舊的 item 一張 map 換成整個 layer 一張，整塊沿用的照舊只複製；4b 和 4c 交錯量，分 layer 多 0.01 ms）。很多段落的頁面上，4c 的記錄那一步和 pre-paint 慢約 10%（10000 段：換顏色時記錄 2.75 → 3.03 ms，移動時 pre-paint 1.70 → 1.88 ms）；不是多做了事，是東西放的位置：4b 只加這個 `u32`、不讀它，就慢 0.23 ms；改加一個塞得進空隙、大小不變的 `u8`，反而快 0.13 ms。照欄位的位置算，記錄那一步讀到的 cache line 兩版一樣（mimalloc 的格子兩版都是 384 bytes），是資料還是程式碼的排列沒有分出來（`progress.md` 的 4c）。接受（2026-12-10，使用者：只是位置的影響就接受）。
## 待決定

沒有。

## 之後的可能

- hit test 的對象不必每個盒子一個。
- 沿用的 item 搬動而不是複製。
- main thread 的 hit test 用 fragment 的 ink 範圍跳過子樹（現在每次走整棵樹；在長頁面上花多少沒有量）。
- 一個 block 裡行很多時直接找到第一行（第 23 條沒選）：二分搜尋，前提是每一行的上緣和下緣都不往回（layout 存 ink 時順便算），不符合的退回逐行比；Firefox 從 line cursor 找（`GetFirstLineContaining`），WebKit 照平均行高估（`boxesForRect`）。逐行比量到約 6 ns 一行，2 萬行的一段每次 paint 約 0.1 ms（第 23 條），看得到時再加。
- 一個 block 的子盒子很多時直接找到第一個畫得到的（Firefox 的 line cursor 的「行」也包含 block 子盒子）：記錄那一步現在每個子盒子判斷一次（Blink 也是），1 萬個段落時約 2.8 ms，Chrome 的 `Paint` 約 2.3 ms（`progress.md` 的 4b）。被跳過的子盒子現在也記下來（後面的 phase 和下一次 paint 要知道），要一起改。
- paint 的 SVG 形狀的 `visual_rect` 照形狀收緊：填色用 layout 存的緊的 `bbox`（現在是含控制點的 `Path::bounds`），描邊的角照形狀（矩形、圓、橢圓的只到寬度的一半，和 layout 的 stroke bounding box 一樣）；盒子的 ink 跟著收緊、直接用 `bbox`，不再每次重排都重算 path 的範圍（Speedometer 的 React-Stockcharts-SVG 上這一項約 1.5%）；raster invalidation 和 hit test 的範圍也跟著變小。
- 整個畫完、沒被裁到的 stacking context 在 cull rect 變了時照舊沿用（Blink 的 `kFullyPainted`，第 11 條沒選）：每個 stacking context 記下有沒有東西被裁到，沒有的就沿用，多出來的 item 和 hit test 的對象在 clip 外面；debug build 的交叉檢查和測試的 harness 要允許它們，或者像 Blink 一樣檢查時一律重走。使用者捲得動的容器捲得夠遠、換了記錄的範圍時，用到它的 stacking context 也重走（第 17 條），量到重走有影響時再看。
- 分 layer 時把內容併回前面沒有重疊的 layer（Blink 的 `LayerizeGroup`，第 14 條沒選）：往回找能併進去的 layer，碰到可能重疊的才停。layer 少很多（估計 Complex-DOM 裡 `.tree-area` 不是 stacking context 的兩個，ES6-Webpack 和 React，每次 paint 7 個變 3 個），中間的內容被裁掉或出現時 layer 也不拆開、合起來；要比每個 chunk 和前面的 layer 的範圍，每一頁的 layer 數、raster 和記憶體都會變。另開 RFC 量。
- stacking context 的紀錄（`PaintCache::subsequences`）照 paint 的順序存（Blink 的 `SubsequencesData`：一個照 paint 順序的陣列，加上從 client 找位置的 map；整塊沿用時往後掃、照搬裡面的；第 15 條沒選）：現在整塊沿用時沿 `nested` 遞迴、一個一個到 map 裡改位置（`PaintCache::moved`）。第 3 段段尾量到 Complex-DOM 的六個約 45 個樣本，第 13 條做完之後是 75 個：指令沒變，多的是等記憶體（原本比 cull rect 的遞迴先讀過同一批項目，拿掉之後由它付；第 2 段沒有那個遞迴時是 49 個，那時 `Subsequence` 小 24 bytes，是不是原因沒有驗證）。要做的話先列選項，從原始碼查 WebKit 和 Firefox 怎麼做。
- cull rect 在 paint 之前另外一趟算好、存起來（Blink 2021 年起的 `CullRectUpdater`，第 10 條沒選）：每個 stacking context 和裁內容的盒子存一份，transform、clip、捲動改變時標記，只更新標了的和它底下的；paint 只讀，compositor 捲動時在 paint 之前就知道哪些要重畫。要換的話，捲動和 sticky 的位移直接改 matrix、pre-paint 整棵沿用子樹時外面的 clip 變了，這兩種都要標記；第 4 段的「捲動之後要不要 paint」放進同一套。每次 paint 重算的成本量到有影響時再看（第 4 段只需要每個捲動容器記一個位移，第 17 條）。
