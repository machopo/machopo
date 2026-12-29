# RFC 0280 的細節：繪圖的小件

這份是 `README.md` 的補充：現在的程式碼有什麼可以用、每一個選擇的其他做法、和 Chromium 的對照、WPT 有多少。結論和決定以 `README.md` 為準。Chromium 的部分是 2026-12-29 讀 `main`（`1a825161`）的原始碼；標【推論】的還沒有用測試確認。

## 現在有什麼可以用

| 要做的 | 已經有的 | 還缺的 |
| --- | --- | --- |
| `background-clip: text` | `PaintOp::SaveLayer` 的 `BlendMode::DstIn`、`PaintOp::DrawRecord`（`compositor_paint`） | 只畫後代的字的走訪（`paint`） |
| `-webkit-text-stroke` | `DrawGlyphs` 配 `PaintStyle::Stroke`（`paint/src/svg.rs` 的 SVG 文字在用） | property、ink |
| `conic-gradient()` | `GradientShaderKind::Sweep`（canvas 在用） | 解析、色標 |
| `border-image` | 五個 longhand 和 shorthand 都解析、算好了（`css/src/border_image.rs`） | 下載、九宮格、ink |
| `image-rendering` | `FilterQuality::{None, Low, Medium, High}` | property、傳到每個畫圖的地方 |
| `list-style-image`、`content: url()` | `Replaced`、`ImageState`（`layout/src/replaced.rs`） | `layout` 拿不到樣式的圖；圖到了不會重排 |
| `text-decoration-skip-ink` | `GlyphInk`：每個字的上下左右（`text/src/ink.rs`） | 外框線和一條橫帶求交 |
| `background-attachment` | 三個值都解析了；`ClipNode` 有自己的 transform；`WalkContext::fixed` | 用哪個 property tree 的 state、位置怎麼算 |

`background-clip: text` 在 `paint_controller.rs` 的 `Previous::cached` 有陷阱：沒有自己的行的新 fragment，樣式、大小和圖都沒變時會沿用上次的 item。例子是 `<h1 class="gradient"><div>字</div></h1>`：改了 `<div>` 的字，`<h1>` 有新的 fragment，但是比的東西都一樣。

## 選擇和其他做法

### 漸層字怎麼畫（第 1 段）

| | A. 字當遮罩，在 raster 裡（選了這個） | B. 用漸層填字 | C. compositor 的 mask layer |
| --- | --- | --- | --- |
| 做法 | 一個 `DrawRecord`：`SaveLayer` 畫背景，再一層 `DstIn` 畫字 | `DrawGlyphs` 的 paint 換成漸層的 shader | 和 `clip-path` 的遮罩一樣，多一個 layer |
| 對的範圍 | 全部 | 一層背景、字不重疊、沒有 emoji | 全部 |
| 成本 | 碰到的 tile 各多兩塊暫存、兩次合成 | 和一般的字一樣 | 每個元素一個 layer 和 render surface |
| 要動的 crate | `paint` | `paint` | `paint`、`compositor`、`viz` |
| Chromium | 就是這樣 | 沒有這條路 | `mask` 才用 |

### 樣式的圖怎麼進到 `layout`（第 3 段）

- **C. 樣式指著圖**（2026-12-29 決定用這個）：`ImageUrl` 裡放一個 `OnceLock`，指向這份文件裡那個網址的圖；圖的結果（點陣圖、SVG、失敗）也是只寫一次的 `OnceLock`，還沒寫就是載入中。樣式平行算完之後，由 main thread 填。`layout` 和 `paint` 直接從樣式拿圖，兩邊都不用查網址，也不用 `unsafe` 和鎖。背景圖和邊框圖一起搬過來，只留一套；`FrameView` 還要記的是「同一個網址共用哪一張」和「哪些元素在等」。
- **A. 用網址查圖的介面**（原本的看法）：建 box tree 時傳進去，和 `paint` 的 `BackgroundImages` 同一份。改動最小，但是現在的背景圖就是這樣做的，2026-12-29 查到兩個問題：
  - **認錯圖**：`FrameImages` 照順序查每個 frame 的表。iframe 的 CSP 是 `img-src 'none'`、背景的網址和外層頁面的一樣時，iframe 也畫出那張圖；Chrome 不畫。
  - **`data:` 網址很貴**：每次查都要把整個網址算一次 hash。6000 個小元素、每個 frame 都重算樣式和重畫，網址 1 KB 以下時每個 frame 16.7 ms（螢幕更新的上限），4 KB 是 33 ms，20 KB 是 67 ms；20 KB 時 main thread 六成以上的時間在算 hash。
- **B. 圖的狀態存在 DOM 的元素上**：像 `<img>`，`layout` 不用改介面。但是 pseudo-element 沒有元素可以存，一個元素也可能有好幾張。

其他瀏覽器（2026-12-29 看的原始碼）：Blink 的 `StyleImage`、WebKit 的 `StyleCachedImage`、Firefox 的 `LoadData` 都是 C；Servo 是 A（`resolved_images_cache`，用網址當 key，layout 是平行的所以有一個 `RwLock`）。Firefox 的樣式也是平行算的：worker 只算出網址，圖的請求等平行的部分結束後才由 main thread 寫進去（`nsIFrame::DidSetComputedStyle` 呼叫 `StartImageLoads`），不用鎖，靠 `unsafe impl Sync` 保證只有 main thread 會改；`OnceLock` 讓編譯器來保證。

C 的代價：樣式不再是純粹的值（比較時不看那一格，和現在的 `referrer` 一樣）；沒有經過收集的樣式會畫不出圖，要在 debug build 檢查；`paint` 測試裡假的圖要改成填進樣式。圖還是留到文件結束，因為 DOM 的 list of available images 也拿著。

圖到了的時候要重建多少，兩種做法一樣：`::before`、`::after` 和 marker 走 `PSEUDO_STYLES_CHANGED` 現在的路，只重新收集那個元素的內容，裡面的盒子留著；一般元素的 `content` 沒有子盒子，整個重建也不貴。`layout` 的 `Images` 這個 trait 沒有人用，C 可以把它刪掉。

### 圖載入前要不要佔位置（第 3 段）

2026-12-29 用 Chrome for Testing 160 量的（`20px/30px Arial`，圖是 40×20）：

| | 載入中 | 載好 | 失敗 |
| --- | --- | --- | --- |
| `::before { content: url() }` | 寬 0 | 寬 40 | 寬 0，沒有破圖的圖示 |
| `<div>`、`<span>` 的 `content: url()` | 0×0，子元素不顯示 | 40×20 | 0×0，子元素還是不顯示 |
| `<img>` 的 `content: url()` | 0×0 | 40×20 | 16×16 的破圖圖示 |
| 內側的 marker（連同後面的 7px） | 7px，不畫圓點 | 47px | 15px，變回圓點 |

原本推論載入中的 marker 留 ascent 的一半，是錯的：留的是 0。都照 Chrome，除了破圖的圖示（machopo 的 `<img>` 也沒有，`docs/limitations.md`）。

### `content` 和 `list-style-image` 收不收漸層（第 3 段）

- **收**（2026-12-29 決定用這個）：Chrome 收；`paint` 已經會把漸層畫進一個矩形，多的只有大小怎麼算。
- **不收**：宣告無效，marker 變回圓點。少一種盒子的內容，但是 `list-style-image` 的 WPT 有幾份用漸層。

### `skip-ink` 在哪裡算（第 4 段）

選了 A（`README.md` 已決定的事項第 12、13 條）。

- **A. `paint`**：和 Chromium 一樣。`paint` 沒有依賴 `text`，求交的函式從 `layout` 的 `TextFragment` 轉出去。
- **B. `layout`**：結果跟著 fragment 一起快取，沒變的行不用再算。但是底線的有無、粗細和位置就變成 layout 的輸入，滑過連結加底線會重排。

快取的上限照 `GlyphInk` 的做法：滿了整批丟掉。

### 固定的背景（第 5 段）

選了 A（`README.md` 已決定的事項第 14 到 16 條）。

- **A. 一律合成**：背景畫在固定的 transform，元素的盒子當 clip。圓角和好幾層也走這條路，因為 machopo 的 `ClipNode` 本來就支援圓角。
- **B. 照 Chromium 分兩條路**：簡單的合成，其他的每次捲動由 main thread 重畫。machopo 沒有第二條，要新做。
- **C. 只做 canvas 的背景**（`<html>`、`<body>`）：最簡單，但是常見的用法是一個區塊的大圖。

A 還沒解決的一種組合：同一個元素有 `background-clip: text` 又有 `fixed`，遮罩要跟著捲、背景不動，不能放在同一個 item 裡。Chromium 對這種情形走重畫。這時當成 `scroll`，記成限制。

第 5 段開始前查的（2026-12-29）：

- **A 的裁切，compositor 現在就會**：用一個暫時的測試確認過（沒有留在 repo 裡）。固定的 layer 配上跟著捲的 clip，捲 25px 後 clip 移 25px、內容不動；矩形、圓角、外面有 `opacity` 三種都對。要改的是 `paint` 的 `layerize`：這個 clip 要交給 compositor，不能畫進 layer 裡。
- **B 還缺一樣**：machopo 的 compositor 捲動不等 main thread，重畫的背景會慢一個 frame。Chromium 有這種元素時，捲動等 main thread 重畫完才顯示。
- **每個固定的背景自成一個 layer，後面的內容再開一個**。`position: fixed` 的滿版方塊和文字交錯來模擬，800×526 的視窗、2x，靜止時的記憶體：

  | 固定的背景 | 0 個 | 1 個 | 3 個 | 10 個 | 30 個 | 90 個 |
  | --- | --- | --- | --- | --- | --- | --- |
  | 整個程式 | 80 MB | 100 MB | 140 MB | 278 MB | 686 MB | 1187 MB |

  捲動都還有 60 fps。會多到幾十個的寫法：聊天的對話泡泡，每個都用同一個 `fixed` 的漸層。
- **raster 不看 clip**：`prepare_tiles` 只看 layer 和 viewport 的交集，一個 40px 高的泡泡也 raster 整個 viewport。cc 的 `visible_layer_rect` 會算進 clip。超過 tile 的預算時，看得到的 tile 也可能分不到。
- **做完後的記憶體**（2026-12-29，真的 `background-attachment: fixed`，同樣的視窗和頁面大小，靜止時）：

  | 固定的背景 | 1 個 | 3 個 | 10 個 | 30 個 | 90 個 | 30 個，改成 `scroll` |
  | --- | --- | --- | --- | --- | --- | --- |
  | 整個程式 | 82、86 MB | 102 MB | 146 MB | 155 MB | 156、161 MB | 95、98 MB |

  捲動都是 60 fps（中位數 16.5 ms）。一直捲到底之後最多 228 MB（改成 `scroll` 的 174 到 179 MB）。沒有固定背景的那一頁兩次量到 162 和 168 MB，比有 1 個的還多，原因沒有查；要看「多了多少」，拿最後一欄比。
- **`local`**：最常見的寫法是「捲動的陰影」，上面兩層 `local`、下面兩層 `scroll`。Chromium 遇到兩種混用時走重畫；machopo 每一層各自畫在該在的地方，都不用重畫。

## Chromium 的行為

只列實作時會用到、規範沒寫或寫得不清楚的。

**`background-clip: text`**

- 遮罩用 `PaintPhase::kTextClip` 畫：一律黑色、不看陰影，含描邊和裝飾線。後代的 `opacity` 不算，否則背景會跟著變淡。
- 絕對定位的後代（2026-12-29 問 Chrome 160）：看它的 containing block 裝的是什麼。裝區塊的，遮罩走它的每個子 fragment，絕對定位的也在內；直接裝文字的，只走行裡的東西，所以不在內（WPT 的 `clip-text-out-of-flow-child`）。`position: fixed` 的 containing block 是 viewport，不在內。
- 後代的 `opacity`、`clip-path`、`overflow` 的 clip 都不算：被子元素切掉的字，漸層還是會露出來。背景自己的 `border-radius` 照樣切。
- 後代的捲動不算：容器自己或裡面的東西捲了，字移動、遮罩留在原地。後代有 `transform` 時，遮罩在沒有變形的位置，或整個不見（看它的 paint offset 在哪個 transform space）。machopo 一律放在沒有變形的位置。
- 表單控制項裡的字算；SVG 的 `<text>` 和 marker 的圖形（`disc`、`square`、`<details>` 的三角形）不算。
- `-webkit-background-clip` 是別名，值和 `background-clip` 一樣，只是不收 `border-area`；舊的 `border`、`padding`、`content` 不收。
- `background` shorthand 裡的 `text` 只設 clip，origin 留在 `padding-box`，所以讀回來是 `padding-box text`；和一個盒子一起寫時，前後都可以，盒子是 origin。

**`-webkit-text-stroke`**：width 和 color 都會繼承，color 的初始值是 `currentcolor`、可以插值，width 不能（動畫在一半時跳過去）。`thin`、`medium`、`thick` 是 1/48、3/48、5/48 em，不是 1、3、5px。先填再描，順序由 `paint-order` 決定（machopo 還沒有）。

2026-12-29 問 Chrome 160：

- 描邊沒有陰影。`text-shadow` 只有填色的那一份，填色透明時也一樣。
- 選到的字：網頁寫了 `::selection` 時不描邊（在 `::selection` 裡寫描邊也沒有用），沒寫時照舊描。
- `text-decoration-color` 是 `currentcolor` 時，線的顏色依序是：描邊的顏色（要有寬度，而且不是 `currentcolor`、不是全透明）、`-webkit-text-fill-color`。看的是產生線的元素，不是線底下的字。讀回來的 computed value 還是 `color` 的值。
- 行尾自動加的連字號在行內元素的盒子裡，背景和遮罩都包含它。

**`border-image`**

- 圖還沒載好：圖和邊框都不畫。圖不能用：退回一般的邊框。
- `repeat` 置中，`round` 縮放到整數張，`space` 放不下一張就不畫。
- 一邊的寬或切片是 0，那一邊和它的角落不畫；中間只有寫 `fill` 才畫，縮放的比例跟著上面和左邊那一條。

**`image-rendering`**：`auto`、`-webkit-optimize-contrast`、`crisp-edges`、`pixelated`，沒有 `smooth`。

**`list-style-image`**

- 沒有自然大小時，邊長是字型 ascent 的一半。
- 外側的 marker 離內容 7px，內側的後面空 7px；`::marker` 自己寫了 `content` 就沒有這個間隔。
- `list-style-type: none` 時圖還是會顯示。
- 只有寬的 SVG 照那個寬；只有比例的和漸層一樣用 ascent 的一半。

第 3 段做的時候再量的（2026-12-29，Chrome for Testing 160，`20px/30px Arial`，圖是 40×20）：

- 內側的 marker 連同間隔是 47（40 + 7），漸層是 16；`::marker { content: url() }` 只有 40。`::marker { content: none }` 時連 `list-style-image` 也不顯示。
- `::marker { font-size: 40px }` 的漸層照 `::marker` 的字型算：連同間隔 25，`<li>` 高 37。
- 外側的圖比第一行高時，把第一行往下推，基線還是對齊：10×60 的圖讓 `<li>` 高 68。空的 `<li>` 也是 68。內容是 block 或 flex 的 `<li>` 也推（Blink 的 `UnpositionedListMarker::AddToBox`），第一行旁邊的 float 一起往下。
- `list-style: none` 加上失敗的圖，間隔也沒有（0）；`image-set()` 沒有能用的選項時和漸層一樣是 16。
- 7px 不乘 device scale factor：2x 時是 3.5 CSS px。machopo 一律 7 CSS px，字和圖的比例才不會跟著螢幕變。
- `list-style` 裡有圖又有兩個 `none`，或是有圖、有 type 又有 `none`，整條無效。

**`content`**（2026-12-29 用 Chrome for Testing 160 量的）

- 一般元素只有在 `content` 剛好是一張圖（可以有替代文字）時才被取代，其他的值沒有作用。取代後不產生 `::before`、`::after`。
- `display: contents` 的不取代。`<input>`、`<textarea>`、`<select>`、`<button>`、`<progress>`、`<canvas>`、`<iframe>`、`<svg>`、`<object>` 也不取代；`<img>`、`<video>`、`<br>`、`<table>` 會。
- 漸層在 `::before` 裡是外框的 100%×100%，在一般元素上沒寫大小就是 0×0。沒有大小的 SVG 是 300×150。
  - 一般元素只寫寬 50 是 50×0，只寫高是 0×50：沒有自然大小，也沒有比例。
  - `::before` 的漸層在寬 100、高度自動的盒子裡是 100×0，在 100×60 裡是 100×60。
- 量過會被取代的標籤：`<details>`、`<summary>`、`<hr>`、`<li>`、`<legend>`、`<label>`、`<marquee>`、`<menu>`、`<p>`、`<h1>`、`<ruby>`、`<rt>`、`<map>`、`<picture>`、`<q>`、`<dialog>`、`<option>`、`<img>`、`<video>`、`<br>`、`<table>`、`<html>`、`<body>`。不會的除了上一條，還有 `<audio>`、`<meter>`、`<fieldset>`、`<embed>`、`<wbr>`、`<area>`、`<slot>`。
- 被取代的元素不管 `display` 是什麼都是那張圖的盒子：`list-item` 沒有 marker，`table-cell` 不是 cell。
- `image-set()` 的圖照它的解析度縮小。

**什麼時候下載**（同上量的）

- `::before` 沒有 `content` 或是 `display: none` 時，它的背景圖不下載；沒有打開的 `<dialog>` 的 `::backdrop` 也是。`content: none` 的卻會下載。
- `list-style-image` 設在哪個元素上都下載，不管是不是清單；`content` 有好幾項而沒有作用時也是。

**`text-decoration-skip-ink`**

- 線的範圍先上下各縮 0.5px 再求交，所以碰到不足 0.5px 的不斷。
- 每一段左右多讓 `min(線寬, 13px)`，上下多 1px。
- `auto` 不避開 `_`、`/`、`\`、中日韓的字和全形的標點、符號（`IsCjkIdeographOrSymbol`：①、★、※ 也是）、韓文字母、Linear B 的表意文字（`Character::CanTextDecorationSkipInk`）；`all` 全部避開，已經預設打開。
- 一個字最多斷一段：交點裡最左的到最右的（Skia 的 `SkGlyph::ensureIntercepts`，記在字上）。線穿過 n 的兩隻腳時，中間那一段也不畫。
- 樣式看文字自己的，不看是哪個元素加的底線；每一段文字只看自己的字，不看旁邊伸過來的。
- 雙線的兩條、點線、虛線、波浪線斷在同樣的地方；點和虛線的間隔照沒斷的時候排。線的陰影也斷。文字描邊的寬度不算。
- 彩色的 emoji 不斷。
- 選取的部分和它兩側各自算：選取的 X 旁邊、沒選取的那一段底線從 X 的邊緣直接開始，不多讓一個線寬。
- 線的上下緣照取整後的 ascent 算（`FontMetrics`），所以同一個字型在不同的位置答案都一樣。

以上 2026-12-29 在 Chrome 160 截圖量過。Firefox（`nsCSSRendering::PaintDecorationLine`）也是畫的時候用 Skia 求交，左右讓開的距離不同。

**`background-attachment: fixed`**

- 可以合成的條件：沒有特別偏好 LCD 文字、只有一層背景、沒有 `text` 或 `border-area` 的 clip、沒有 `box-shadow`、沒有原生外觀、沒有圓角。
- 自己或祖先有 `transform`（或 `will-change: transform`）時當成 `scroll`。
- 位置照 layout viewport 算。只有圖片會固定，純色的沒有差別。

**`background-attachment: local`**

- 只對捲動容器（`overflow` 是 `auto`、`scroll`、`hidden`）有作用，其他盒子照 `scroll`。定位的範圍是可捲動的內容加上容器自己的邊框，至少和容器一樣大；再用 overflow clip（連圓角）裁掉。
- 全部的層都是 `local` 時，畫在內容的 layer，在邊框之後（`ComputeBackgroundPaintLocation`）；和別的值混用、有內側的 `box-shadow` 或邊框圖時，main thread 每次捲動重畫。
- WPT 的 `attachment-local-clipping-color-6`、`attachment-local-clipping-image-6` Chrome 160 自己也不過，machopo 畫的和 Chrome 一樣。

## WPT

`../third_party/wpt` 的 `css/` 和 `compat/` 裡，檔名對得上的測試（不含 reference 和 support），和現在在清單裡的（`tests/wpt/include.txt`），2026-12-29 數的。這是找範圍用的，不是目標；每一段開始前先跑一次再挑。

| 檔名有 | 測試 | 清單裡 |
| --- | --- | --- |
| `clip-text`、`clip-border-area` | 51 | 0 |
| `conic` | 28 | 0 |
| `border-image` | 219 | 26 |
| `attachment` | 90 | 3 |
| `list-style-image` | 37 | 0 |
| `element-replacement`（一般元素的 `content`） | 16 | 0 |
| `image-rendering` | 6 | 0 |
| `skip-ink` | 20 | 2 |
| `text-stroke` | 4 | 0 |

清單裡有幾個測試的預期結果現在寫的是「失敗」，做完要更新：`background-clip` 的解析、`border-image` 的 computed value、`list-style-image` 的解析和插值、`::marker` 的 `skip-ink`。

第 2 段開始前跑的（2026-12-29，`05dd86d4`，不含 `css-paint-api` 和 `printing`）：

| 檔名有 | 過 | 沒過 | 沒過的是什麼 |
| --- | --- | --- | --- |
| `border-image` | 37 | 80 | 大多是沒有畫；另外有動畫的疊加（`add`）、Typed OM，和 `calc()` 裡帶長度的 `sign()` |
| `conic` | 9 | 17 | 沒有解析 |
| `image-rendering` | 1 | 5 | 沒有這個 property |
| `kind-of-widget-fallback-*-border-image-*` | 40 | 51 | 作者設了 `border-image-*` 的控制項要改用 CSS 的樣子畫（Blink 的 `is_border` 包含這五個 longhand，machopo 的只有 `border-*-{width,style,color}`） |

做完後（2026-12-29）：

| 檔名有 | 過 | 沒過 | 沒過的是什麼 |
| --- | --- | --- | --- |
| `border-image` | 99 | 18 | 動畫的疊加 3、Typed OM 5、帶長度的 `sign()` 3、`zoom` 2，和 `border-area`、`mix-blend-mode`、`box-decoration-break`、`image-orientation`、SVG 圖裡的 `light-dark()` 各 1 |
| `conic` | 23 | 3 | `sibling-index()` 1、`filter()` 圖片 2 |
| `image-rendering` | 3 | 3 | `smooth` 和 `high-quality`（Chrome 也沒有）2、Typed OM 1 |
| `kind-of-widget-fallback-*-border-image-*` | 91 | 0 | |

第 5 段開始前跑的（2026-12-29，用到 `fixed` 或 `local` 的背景、能自動跑的）：50 份沒過，24 份是 `fixed`，24 份是 `local`，另外 2 份無關（捲動的按鈕、Typed OM）。

做完後（2026-12-29）：11 份沒過。

| 沒過的 | 份數 | 為什麼 |
| --- | --- | --- |
| `root-element-background-image-transparency-002`、`-004`、`hidpi-invert-filter-background` | 3 | 根元素的 `opacity` 和 `filter` 沒有套到 canvas 的背景（`docs/limitations.md`） |
| `background-attachment-353` | 1 | 用 `<link rel=preload>` 等圖，machopo 沒有，逾時 |
| `background-image-cover-attachment-001` | 1 | 參考頁的 `<img height="100%">` machopo 排的大小不同 |
| `attachment-local-clipping-color-6`、`-image-6` | 2 | Chrome 也不過 |
| `css-break/background-attachment-fixed` | 1 | 多欄排版 |
| `transform-fixed-bg-008.tentative` | 1 | `will-change` |
| 捲動的按鈕、Typed OM | 2 | 和背景無關 |

第 3 段開始前跑的（2026-12-29，`6068e5a5`），檔名對得上的，加上內容用到 `content` 或 `list-style` 的圖的：

| 哪些 | 過 | 沒過 | 沒過的是什麼 |
| --- | --- | --- | --- |
| 檔名有 `list-style-image` | 23 | 6 | 解析和插值沒有圖；另外有 Typed OM 和 `zoom` |
| 檔名有 `element-replacement` | 5 | 11 | 一般元素的 `content` 沒有作用 |
| 其他目錄裡用到的 | 15 | 26 | 大多是 `::before`、`::after` 和 marker 的圖沒有畫 |

做完後（2026-12-29）：

| 哪些 | 過 | 沒過 | 沒過的是什麼 |
| --- | --- | --- | --- |
| 檔名有 `list-style-image` | 24 | 5 | 插值（沒寫 `allow-discrete` 的 transition）、Typed OM、`zoom`、`image-orientation`、空的 list item 旁邊有 float |
| 檔名有 `element-replacement` | 16 | 0 | |
| 其他目錄裡用到的 | 25 | 16 | `open-quote` 4、直書 4、`filter()` 圖片 2、`image-orientation` 1、`@function` 1、捲動的 pseudo-element 1、marker 3（不是 list item 的 `::marker`、`::before::marker`、和旁邊的字分開 shape） |

## 參考資料

- 規範：[CSS Backgrounds 4](https://drafts.csswg.org/css-backgrounds-4/)、[CSS Images 4](https://drafts.csswg.org/css-images-4/)、[CSS Lists 3](https://drafts.csswg.org/css-lists-3/)、[CSS Content 3](https://drafts.csswg.org/css-content-3/)、[CSS Text Decoration 4](https://drafts.csswg.org/css-text-decor-4/)、[Compatibility](https://compat.spec.whatwg.org/)。
- Chromium（`third_party/blink/renderer/core/` 底下）：`paint/box_painter_base.cc`、`paint/box_fragment_painter.cc`、`paint/nine_piece_image_painter.cc`、`paint/nine_piece_image_grid.cc`、`paint/text_painter.cc`、`paint/paint_property_tree_builder.cc`、`layout/list/list_marker.cc`、`layout/list/layout_list_marker_image.cc`、`layout/layout_object.cc`。
- 使用率：[Chrome Platform Status 的 CSS 統計](https://chromestatus.com/metrics/css/popularity)，2026-12-27 的資料。
