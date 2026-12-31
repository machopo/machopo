# RFC 0284：`mask` 和混色

- 開始日期：2026-12-30
- 狀態：🚧 已排程：2026-12-31
- 細節：`details.md`；進度：`progress.md`

[RFC 0278](../0278-html-css-dom-roadmap/README.md) 路線圖的 C3。

## 摘要

支援 CSS 的 `mask`（用圖片或漸層決定元素哪裡看得到）和混色（`mix-blend-mode`、`background-blend-mode`：元素的顏色和底下的顏色怎麼混）。內容都在同一個 layer 裡時直接畫進 tile；跨好幾個 layer（裡面有捲動容器、影片、別的 process 的 iframe）時由 compositor 和 Viz 畫。這是 Chromium 的分法，也是 machopo 的 `opacity` 和 `filter` 現在的分法。

## 動機

這兩個現在都不認得，宣告被丟掉，所以畫面是錯的，不只是少了裝飾：

- **圖示變成一塊色塊**：`mask: url(icon.svg); background: currentColor` 是讓圖示跟著文字變色的常見寫法。沒有遮罩，就只剩一個實心的方塊。
- **邊緣不會淡出**：捲動區塊的上下、跑馬燈的左右常用 `mask-image: linear-gradient(…)`。
- **漸層的邊框變成一整塊漸層**：`mask-composite: exclude` 挖掉中間的寫法。
- **疊在照片上的字和色塊**：`mix-blend-mode` 沒有作用時，會整塊蓋住照片。

使用率（RFC 0278 的 `details.md`）：`mask-image` 32%、`mask` 25%、`mask-composite` 15%、`mix-blend-mode` 12%、`background-blend-mode` 4%。

後面的 RFC 也在等它：路線圖的 G2（SVG 的 `<mask>` 和 `<filter>`）用它的遮罩，C6（有盒子的 inline 元素）和 B5（View Transitions）用它的 `mix-blend-mode`。

目標：

1. 上面四種寫法和 Chrome 看起來一樣，元素裡有捲動容器、影片或 iframe 時也是。
2. 很多小圖示的頁面不會因此多出很多 layer。
3. 沒有用到的頁面不變慢。

**不在範圍內**：

- **SVG 的 `<mask>`**：`mask: url(#id)` 指到它的、SVG 裡面的元素的 `mask`、`mask-type`，都是 G2。在那之前怎麼處理，見「指到 `<mask>` 的 `url()`」。
- **`mask-border` 和 `-webkit-mask-box-image`**：路線圖定了不做。
- **非 atomic 的 inline 元素**（`<span>`）：machopo 的 inline 元素沒有盒子，這兩個在上面沒有作用；`opacity`、`filter` 現在也是。C6 一起做。
- **在 compositor 上跑的動畫**：`mask-position`、`mask-size` 的動畫照其他 property 在 main thread 跑。

要解決的 `docs/limitations.md` 裡的限制：

- `filter` 那一條：「也沒有 `mix-blend-mode`（`isolation` 因此只影響 stacking context）」，和「根元素的 `filter` 和 `opacity` 不套在畫在 canvas 上的背景上」。
- `clip`、`clip-path` 那一條：「根元素的 `clip-path` 不裁 canvas 的背景」。
- `backdrop-filter` 那一條：`mix-blend-mode`、`mask` 還不是 Backdrop Root。
- property 白名單那一條：`background-blend-mode`。

## 設計概要

```css
.icon    { background: currentColor; mask: url(icon.svg) center / contain no-repeat }
.scroll  { overflow: auto; mask-image: linear-gradient(transparent, black 2em, black calc(100% - 2em), transparent) }
.border  { padding: 2px; background: linear-gradient(red, blue);
           mask: linear-gradient(black 0 0) content-box exclude, linear-gradient(black 0 0) }
.title   { mix-blend-mode: difference; color: white }
.photo   { background: url(photo.jpg), tomato; background-blend-mode: multiply }
.card    { isolation: isolate }   /* 裡面的混色到這裡為止，不碰外面 */
```

照 Chrome：

- 遮罩的圖還在下載時，整個元素不畫；下載失敗的那一層當成全透明。所以圖抓不到時元素是看不見的，不是沒有遮罩。
- 遮罩不影響點擊：看不見的地方一樣點得到。
- 遮罩的圖要走 CORS（規範的要求）：別的網站沒有允許的圖用不了。`file:` 的頁面也用不了自己資料夾裡的圖。
- 混色只混到所在的 stacking context 為止。頁面沒有設背景色時，底下是透明的，不是白的：`difference` 的白字還是白字。

## 詳細設計

### 誰畫：同一層的畫進 tile，跨 layer 的交給 compositor

| 情形 | 誰畫 | 怎麼畫 |
| --- | --- | --- |
| 元素和它裡面的東西都在同一個 layer | raster，畫進 tile（用 GPU 或 CPU） | `SaveLayer`、內容、`SaveLayer(DstIn)`、遮罩 |
| 混色的元素，和它要混的底都在同一個 layer | raster，畫進 tile（用 GPU 或 CPU） | `SaveLayer(Multiply)`（或其他模式）、內容 |
| 其他 | compositor 和 Viz | render surface；遮罩是裡面最後一個 layer（`DstIn`），混色由 Viz 的 shader 算 |

判斷放在現有的 `layerize::handed_effects`：`opacity` 和 `filter` 已經這樣分了。混色多一個條件：不只看自己，還要看底。同一組裡在它前面的東西如果在別的 layer，raster 就看不到，要交出去（Blink 的 `PaintArtifactCompositor::DecompositeEffect` 也是這個條件）。

為什麼兩條路都要，見「已決定的事項」第 1 條。

**tile 用 GPU 畫或用 CPU 畫，`paint` 記的東西都一樣**：`raster` 用同一份 playback 畫兩種，遮罩和混色用到的模式兩邊都有，結果最多差 1。很多小遮罩不會變成很多次 GPU 的工作：Vello 把一個 tile 裡的暫存圖層併在一起，400 個有遮罩的圖示也只要 13 個命令（2026-12-31 量的，`details.md` 的「用 GPU 畫 tile 時的遮罩」）。

### Effect node

`paint` 的 `EffectNode` 多一個 `blend_mode`，和「裡面要自成一組」的旗標：

```text
Effect（opacity、backdrop-filter、blend_mode：mix-blend-mode）
├── Filter（filter）
│   └── 元素的內容
└── Mask（blend_mode：DstIn）
    └── 遮罩的圖
```

- **先 filter 後遮罩**（css-masking-1 定的順序）：有遮罩時 `filter` 是裡面的另一個 effect，沒有遮罩時照舊和 `opacity` 放在一起。同時有 `backdrop-filter` 時也不分開：`filter` 要套在模糊過的底和內容疊好的結果上，只有 Viz 做得到，所以全部留在外面那個 effect，由 Viz 照順序做。

- **遮罩**是元素自己的 effect 底下的另一個 effect，畫在元素所有的內容之後（Blink 的 `PaintPhase::kMask`）。每一層都沒有圖可以畫時也要有這個 effect 和一個空的 item，內容才會全部看不見。
- **內容不另外裁到遮罩的範圍**（Blink 的 `MaskClip`）：範圍外的本來就會被 `DstIn` 清掉，而暫存的圖 Vello 自己會縮到內容那麼大。多一個 clip 的話，轉過的盒子邊緣會淡兩次，點擊也要另外避開它，因為遮罩不影響點擊。跨 layer 時也不加：compositor 把 render surface 縮到 mask layer 那麼大（見「跨 layer 的遮罩」）。
- **每個 tile 只畫碰得到的遮罩**：`DstIn` 會清掉它沒畫到的地方，所以 display list 現在當成它哪裡都畫得到，每個 tile 都要跑一次。頁面有幾百個遮罩時就是幾百乘以 tile 的數目。改成只到元素的內容畫得到的範圍：`chunks_to_display_list` 走到遮罩時，前面的內容都走過了，範圍已經知道。
- **自成一組**：底下有混色、而且中間沒有別的 stacking context 擋著的那個 stacking context，要有自己的 effect，混色才不會混到外面。`layout` 建 fragment 時由子節點合起來記一個旗標（`BoxFragment::blends_below`），和 `stacked_below` 放在一起。out-of-flow 的盒子算在它 parent 那邊，不算在 containing block 那邊；top layer 的算在頁面。SVG 裡的 `<g>` 也一樣，有 `opacity`、`filter`、`clip-path` 這些時才是一組。沒有混色的頁面不會多出 effect。
- **Backdrop Root、`transform-style` 的壓平、stacking context、`IntersectionObserver` 的扭曲判斷**：各在一個現有的函式裡加上這兩個。

### 遮罩的值和畫法

- 遮罩的一層和背景的一層幾乎一樣（Blink 兩個共用 `FillLayer`），所以 `computed_style` 的 `BackgroundLayer`、`paint` 的 `background::layer_paint`（擺放、重複、漸層、`image-set()`）直接共用。遮罩多的是 `mask-composite`、`mask-mode` 和 `no-clip`。
- 清單放在 rare 的那一塊，沒有遮罩的元素只多一個指標。
- **好幾層**：從最底下畫起，每一層照 `mask-composite` 和底下的合：`add` 是 `SrcOver`、`subtract` 是 `SrcOut`、`intersect` 是 `SrcIn`、`exclude` 是 `Xor`。raster 已經有這些模式（canvas 在用）。最底下那一層直接畫；`subtract` 和 `intersect` 會清掉沒畫到的地方，要包成一個 `SaveLayer`，不能直接拿那個模式畫一筆：Vello 的 GPU 那一半沒有這種畫法，整個 tile 會退回 CPU。
- **`mask-mode: luminance`**：先塗黑再畫圖，用顏色矩陣把亮度換成 alpha。塗黑是因為規範要亮度乘上 alpha。
- **`-webkit-` 的別名**：照 Chrome 當成同一個 property。`-webkit-mask-composite` 另外收舊的關鍵字（`source-out`、`xor`……），因為網站常兩種都寫，舊的寫在後面時不能把新的蓋成錯的。

### 遮罩的圖

- `StyleEngine` 的 `note_images_of` 加上遮罩的圖。`ImageUse` 多一種 `Mask`（原本打算用 `Painted`）：它走 CORS，而且到了或失敗時除了重畫還要重走 pre-paint，因為在那之前 effect 的 opacity 是 0。
- 一份文件的樣式圖片現在只用 URL 找（`StyleImages::images`）。同一個 URL 可能又是背景（不走 CORS）又是遮罩（走 CORS），所以鍵要加上 CORS 的模式。`dom` 的圖片快取的鍵已經有了。

### 指到 `<mask>` 的 `url()`

`mask` 也是 SVG 的屬性：設計工具匯出的 SVG 常有 `<g mask="url(#a)">`。照規範，指到的東西不能用時元素就看不見。所以只做一半的話，現在看得到的圖會整個消失。G2 之前（「已決定的事項」第 2 條）：

- `url()` 指到同一份文件的（`#id`），那一層當成 `none`；沒有別的層時就是沒有遮罩，和現在的畫面一樣。
- SVG 裡面的元素的 `mask` 不畫，`mix-blend-mode` 有作用。最外面的 `<svg>` 和一般的盒子一樣，兩個都有。

### 混色和頁面的底

Chrome 把畫面分成兩層：最底下是白色，上面是根元素那一組，canvas 的背景畫在這一組裡。混色的元素混得到頁面的背景，混不到最底下的白色。

照 Blink，canvas 的背景畫在根元素的 effect 和 clip 裡，但不跟著它的 `transform`（背景鋪滿整個 canvas）。根元素的 `opacity`、`filter`、`clip-path`、`mask` 因此也套得到背景，上面兩條限制就一起解決。根元素的遮罩要連背景一起遮，所以它的範圍從背景的 item 算起；背景會跟著頁面變大，所以有遮罩的根元素每次都重畫，不沿用上次的。

Vello 的混色看不到 tile 的底色（用 GPU 或 CPU 畫都是，2026-12-31 每一種模式各試過一次），剛好等於「混不到最底下的白色」。所以整頁在同一個 layer 時，不用為了根元素這一組多開一層暫存的圖。會看到底的只有兩種，各自成一組：iframe 的文件（底下是外面那一頁），和 SVG 圖（底下是用它的元素）。

### 背景圖層的混色

`background-blend-mode` 的圖層和背景色只互相混，不混到盒子底下的東西，所以合成一個 item：一個 `DrawRecord`，裡面是一層 `SaveLayer`，從最底下畫起（Blink 的 `PaintFillLayers`）。每一個模式都是 `normal`，或只有最底下那一層有模式時，照舊一層一個 item。

- **裁到文字的圖層**（`background-clip: text`）各自裁好再混。
- **`background-attachment` 不同的圖層**在不同的捲動空間，不能放進同一個 item，所以不互相混（記成限制）。背景色和 `fixed` 的圖混時，背景色跟著畫在 `fixed` 那邊：同樣裁到盒子，看起來一樣。
- **沒有 `plus-lighter`**：compositing 2 只給 `mix-blend-mode`，Chrome 也不收。

### Viz 的混色

- `protocol::viz::BlendMode` 加 16 種：規範的 15 種，和 `plus-lighter`。
- **怎麼畫**：先把底下那一塊複製成 texture，shader 讀它、算出混好的顏色，再照平常的 src-over 疊上去。`backdrop-filter` 已經有複製底的這一段。`plus-lighter` 和 `screen` 用 GPU 固定的算式就好，不用複製。算式在 `details.md`。
- **代價**：只有混色跨 layer 時才有，每個 frame 多一次那麼大的複製。
- **邊界的檢查**：root pass 裡不能混色，否則別的 process 的 iframe 會混到外面那一頁的顏色上。現在的檢查（`RootBlendMode`）已經擋掉 `SrcOver` 以外的全部，新的模式自動包括在內；多加一條：新的模式只能用在畫 render pass 的 quad。正常的頁面碰不到這兩條，因為混色一定在根元素那一組的 render surface 裡。
- **畫不下時少的是效果，不是整頁**：頁面那一組是最後一個 pass，超過 Viz 給每個 client 的面積時會先丟掉它。compositor 自己先算好，放不下的 render surface 畫進外面的 pass（`details.md` 的「render surface 的面積」）。
- **時間不隨顏色變**：shader 的算式用 `select`，不依顏色走不同的分支。2017 年有人量混色的時間，讀出跨來源的 iframe 的像素（[CVE-2017-15417](https://portswigger.net/daily-swig/a-dangerous-blend-side-channel-attack-exploits-css-vulnerability)，Chrome 63 修好）。

### 跨 layer 的遮罩

- **誰交出去**：`handed_effects` 把有遮罩的 effect 和 `opacity` 小於 1 的一樣看，裡面的東西在兩個以上的 layer、或有影片這類不在 tile 裡的，就交給 compositor。它的 `Mask` 一起交，遮罩自己成為一個 layer（`PendingLayer::mask`）。
- **遮罩的 layer 在元素自己的空間**、和遮罩一樣大，不管前面的 layer 在哪個捲動容器裡，所以裡面捲動時遮罩不動、不用重畫。
- **一定有 render surface**（`RenderSurfaceReason::Mask`）：遮罩的 layer 用 `DstIn` 畫在裡面最後一個，只會清掉它自己的 quad 畫到的地方。外面的它清不掉，所以 render surface 只到遮罩的 layer 那麼大；遮罩是空的就整組不畫。
- **同一個遮罩遮的 layer 要在同一個 render surface 裡**：元素外面有圓角、裡面的捲動容器也有圓角時，`composited_effects` 只幫後面那個 layer 在遮罩外面多合成一個 effect，兩個 layer 就會分到兩個 render surface。改成外面合成的 effect 都照第一個 layer 的。

### 有遮罩的 `backdrop-filter`

`backdrop-filter: blur(…)` 加漸層的遮罩（漸漸變模糊的頂列）很常見。遮罩要同時套在模糊過的底上，而那一塊是 Viz 畫的，不在元素的 render pass 裡。所以遮罩另外成為一個 pass（`RenderSurfaceReason::BackdropMask`），`backdrop-filter` 的 pass 指到它（`CompositorRenderPass::backdrop_mask`）。cc 也是這樣（`backdrop_mask_element_id`）。

- **Viz 的順序**：模糊過的底和內容疊好，套 `filter`，再乘上遮罩，最後照 `opacity` 畫出去。遮罩只套一次，所以半透明的地方不會淡兩次。
- **邊界的檢查**：指到的 pass 要排在前面，和畫 pass 的 quad 同一條規則。
- **遮罩沒有畫出來時**（看不到，或超過 client 的上限）元素整個不畫。一個 frame 的 pass 快到上限、放不下兩個時，元素畫進外面的 pass、不遮，和 `backdrop-filter` 本來的退路一樣。

### 測試

- **WPT**：`css/css-masking/`（`clip-path` 以外的）和 `css/compositing/` 整個加進清單。現在 265 個檔案整份過的有 63 個（`details.md` 的「做之前的 WPT」）；沒過的逐個寫原因。
- **`raster`**：`one_of_everything_is_drawn` 加上遮罩（每一種 `mask-composite`、亮度），用 GPU 和 CPU 各畫一次比對。
- **兩條路要一樣**：同一個遮罩和每一種混色，同一層畫一次、加一個捲動容器逼它交給 compositor 再畫一次，比像素。raster 用整數算、Viz 用浮點數算，會差多少做的時候量，寫成測試的上限。
- **`viz` 的單元測試**：每一種模式對著規範的算式；半透明的底、透明的底、抗鋸齒的邊。
- **`protocol`**：root pass 裡的、不是 render pass 的 quad 上的，都是壞訊息；`test.py browser fuzz` 會走到。
- **`paint`**：誰交出去、誰留在 tile；只改遮罩時重畫；圖下載前、後、失敗；沒有用到的頁面 effect node 的數目不變。
- **情境和 `about:demo`**：四種常見的寫法，捲動之後截圖；和 Chrome for Testing 比畫面。
- **mutation test** 照 `docs/testing.md`。

### 分階段

1. **遮罩，在同一層**：值、別名、圖的下載、`mask-composite`、`mask-mode`。圖示和漸層的邊框到這裡就對了。
2. **遮罩，跨 layer**：compositor 的 mask layer、有遮罩的 `backdrop-filter`。捲動區塊的淡出到這裡就對了。
3. **混色，在同一層**：`background-blend-mode`、`mix-blend-mode`、`isolation`、canvas 的背景畫進根元素那一組。
4. **混色，跨 layer**：`protocol` 的模式、Viz 的 shader。

遮罩先做，因為用的人多，沒有它時畫面也錯得比較多。

**第 1 段等 [RFC 0282](../0282-tiles-on-the-gpu/README.md)（tile 用 GPU 畫）進 `main` 才開始**（使用者 2026-12-30 決定）：兩份都改 `raster`、`compositor`、`viz` 和 `protocol`，先做的話遮罩和混色要寫兩次。它 2026-12-31 進了 `main`，照它的畫法重看過這份設計：分法不變，改的是 effect node 的兩點和 `mask-composite` 的畫法。

## 缺點

- **同一件事有兩套畫法**，結果可能差一點，要靠測試守住。`opacity`、`filter` 和 `clip-path` 現在就是這樣。
- **畫進 tile 的遮罩**：碰到的 tile 多幾次換畫的目標。用 GPU 時一個 tile 從 0.65 ms 變成 1.1 到 1.8 ms，和遮罩有幾個關係不大。例外是好幾層又用亮度的遮罩：一個 tile 有 200 個時 5.6 ms，很少見。用 CPU 時照數量增加，400 個是 1.4 ms（沒有遮罩時 0.4 ms）。
- **跨 layer 的遮罩**多一個和元素一樣大的 layer，也就多那麼多 tile 的記憶體。
- **混色跨 layer 時，整頁的內容要先畫進一個 render surface**，多一張和視窗一樣大的 texture，每個 frame 多約 0.5 ms（M4，2560×1664）。用得到的只有頁面有混色、又有捲動容器或影片時。
- **`mask: url(#id)` 在 G2 之前是錯的**：看得到，但沒有遮罩。

## 理由和其他做法

完整的比較在 `details.md`。

**誰畫**：

- **一律交給 compositor**：只有一套畫法。但每個遮罩讓頁面多出三個 layer（內容、遮罩、在它之後的東西）和一個 render pass。一頁有幾百個圖示時就是幾百個 pass，而一個 frame 最多 1024 個。
- **一律畫進 tile**：不用動 `compositor`、`viz` 和 `protocol`。但影片、WebGL 的 canvas、別的 process 的 iframe 不在 tile 裡，遮不到；捲動容器要留在外面那個 layer 裡，每捲一次就要 main thread 重畫，而捲動區塊的淡出正是很常見的用法。

**Viz 的混色**：

- **只用 GPU 固定的混色**：不用複製底。但大部分的模式要同時用到兩邊的顏色和 alpha，固定的算式寫不出來，只做得到 `screen` 和 `plus-lighter`。
- **讓 shader 直接讀正在畫的 texture**（framebuffer fetch）：Apple 的 GPU 有，但不是每個平台都有，得留複製的那一條當後備。

**不做**：這是 M1 裡少數讓常見的網站看起來壞掉的東西，後面還有三份在等。

## 先例

Chromium 的 `main`（`74e0e48f`，2026-12-30 讀的原始碼）：

- 遮罩和混色都是 `EffectPaintPropertyNode`；遮罩是 `Effect` 底下的 `Mask`，`kDstIn`，內容另外有 `MaskClip`。
- `DecompositeEffect` 決定畫進 layer 還是交給 cc，`RenderSurfaceReason` 有 `kBlendMode`、`kBlendModeDstIn` 和 `kBackdropScope`。
- 遮罩的圖用 `kCrossOriginAttributeAnonymous` 抓；全部的圖都到了才畫（`MaskWaitForAllImages`，已經預設打開）。
- 背景和遮罩共用 `FillLayer` 和 `BoxPainterBase::PaintFillLayers`。

不照做的：Chromium 的混色由 Skia 做，machopo 的 Viz 自己寫 shader。

[RFC 0280](../0280-css-paint-gaps/README.md) 的漸層字已經用過「`SaveLayer` 加 `DstIn`」。`clip-path` 跨 layer 時的 mask layer（`renderer` 的 `compositing::mask_layer`）是第 2 段的範本。

## 已決定的事項

2026-12-30，使用者決定。

1. **看內容在不在同一個 layer**：都在同一個 layer 的畫進 tile，跨 layer 的交給 compositor 和 Viz。理由：Chromium 這樣分，machopo 的 `opacity` 和 `filter` 也是；很多小圖示的頁面不會多出 layer，捲動區塊、影片和別的 process 的 iframe 也遮得到。代價：兩套畫法，要用測試守住結果一樣。不選一律交給 compositor：每個遮罩多三個 layer 和一個 render pass。不選一律畫進 tile：影片、WebGL 的 canvas 和別的 process 的 iframe 不在 tile 裡，遮不到；有遮罩的捲動區塊每捲一次都要 main thread 重畫。
2. **指到 `<mask>` 的 `url()`，在 G2 之前當成沒有遮罩**：同一份文件的 `url(#id)` 當成 `none`，SVG 裡面的元素的 `mask` 不畫。理由：和現在的畫面一樣，不會有圖因為這份 RFC 消失；設計工具匯出的 SVG 常有 `mask="url(#a)"`，而這個屬性在 `mask` 有了之後就會開始生效。代價：那些圖到 G2 之前還是少了遮罩，記成限制。不選照規範當成全透明：現在看得到的圖會整個看不見。不選把 `<mask>` 拿進這份：多一個階段，要畫 `<mask>` 裡的內容、算它的範圍和座標。

2026-12-31，使用者決定。

3. **有遮罩的 `backdrop-filter` 這份就做**：遮罩也套到模糊過的底，和 Chrome 一樣。理由：漸漸變模糊的頂列很常見，不做的話底是一整塊、邊緣很硬。代價：這種元素每個 frame 多一個遮罩的 pass；其他頁面沒有。不選先記成限制：第 2 段會小一點，但這種頂列照舊是錯的。

4. **`<html>` 有效果時，canvas 的背景一律畫進根元素那一組**：有 `opacity`、`filter`、`clip-path`、`mask` 或混色時都是，照 Blink。理由：規則只有一條，混色混得到頁面的背景，`html { filter: invert(1) }` 這類寫法也套得到，還少兩條限制。代價：這種頁面要多一張整頁大小的暫存圖（Chrome 也是），其他頁面不受影響。不選只在頁面用到混色時才改：`filter` 那種情形還是錯的，而且同一頁會因為多了一個混色的元素，底色就變樣。不選先不改：直接疊在頁面底色上的混色會沒有效果，而那是常見的用法。

5. **`screen` 也用 GPU 固定的混色**，和 `plus-lighter` 一樣不複製底；其他 14 種複製底、用 shader 算。理由：乘過 alpha 的 `S + D − S·D` 就是規範的算式，結果一樣，Skia 也這樣做；固定的那條路因為 `plus-lighter` 本來就要有，`screen` 只是多一個設定。省下的時間：和視窗一樣大的元素約 0.8 ms，很多個小元素時每個約 0.17 ms（`details.md` 的「複製底要多少時間」）。不選全部複製底：少一種情形要顧，但每個 `screen` 都多一次用不到的複製。

## 待決定

沒有了。

## 之後的可能

- G2：SVG 的 `<mask>` 和 `<filter>`，用這份的 `Mask` effect。
- C6：inline 元素的 `mask` 和 `mix-blend-mode`。
- 遮罩是單純的直線漸層時，由 Viz 直接乘上漸層，不用 mask layer（cc 的 `kGradientMask`）。
