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

- **A. 用網址查圖的介面**（2026-12-29 的看法）：建 box tree 時傳進去，和 `paint` 的 `BackgroundImages` 同一份。圖只存一份；`layout` 的測試可以給假的。要多記「哪個元素在等哪張圖、等到了要重建還是只重畫」。
- **B. 圖的狀態存在 DOM 的元素上**：像 `<img>`，`layout` 不用改介面。但是 pseudo-element 沒有元素可以存，一個元素也可能有好幾張。
- **C. `ComputedStyle` 指著圖**：Blink 的 `StyleImage` 就是這樣。`ComputedStyle` 是可以跨執行緒共用的不變資料，圖載入後要能改，得加鎖。

### 圖載入前要不要佔位置（第 3 段）

`content` 的圖沒來之前當 0×0，載好再重排，和 `<img>` 一樣【推論】。marker 的圖還沒來時，Chrome 已經用圖的 marker、不先畫圓點（`GeneratesMarkerImage` 把載入中也算有圖），留的位置是沒有自然大小時的那個方塊（ascent 的一半）【推論】。2026-12-29 的看法：都照 Chrome，開工時先問 Chrome 確認。

### `skip-ink` 在哪裡算（第 4 段）

- **A. `paint`**（2026-12-29 的看法）：和 Chromium 一樣。`paint` 現在沒有依賴 `text`，求交的函式從 `layout` 轉出去，或給 `paint` 加這個依賴。
- **B. `layout`**：結果跟著 fragment 一起快取，沒變的行不用再算。但是底線的有無、粗細和位置就變成 layout 的輸入，滑過連結加底線會重排。

快取的上限可以照 `GlyphInk` 的做法：滿了整批丟掉。

### 固定的背景（第 5 段）

- **A. 一律合成**（2026-12-29 的看法）：背景畫在固定的 transform，元素的盒子當 clip。圓角和好幾層也走這條路，因為 machopo 的 `ClipNode` 本來就支援圓角。
- **B. 照 Chromium 分兩條路**：簡單的合成，其他的每次捲動由 main thread 重畫。machopo 沒有第二條，要新做。
- **C. 只做 canvas 的背景**（`<html>`、`<body>`）：最簡單，但是常見的用法是一個區塊的大圖。

A 還沒解決的一種組合：同一個元素有 `background-clip: text` 又有 `fixed`，遮罩要跟著捲、背景不動，不能放在同一個 item 裡。Chromium 對這種情形走重畫。2026-12-29 的看法：這時當成 `scroll`，記成限制。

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

**`content`**：一般元素只有在 `content` 剛好是一張圖時才被取代，其他的值沒有作用。

**`text-decoration-skip-ink`**

- 線的範圍先上下各縮 0.5px 再求交，所以碰到不足 0.5px 的不斷。
- 每一段左右多讓 `min(線寬, 13px)`，上下多 1px。
- `auto` 跳過中日韓的字，`all` 不跳過；`all` 已經預設打開。

**`background-attachment: fixed`**

- 可以合成的條件：沒有特別偏好 LCD 文字、只有一層背景、沒有 `text` 或 `border-area` 的 clip、沒有 `box-shadow`、沒有原生外觀、沒有圓角。
- 自己或祖先有 `transform`（或 `will-change: transform`）時當成 `scroll`。
- 位置照 layout viewport 算。只有圖片會固定，純色的沒有差別。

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

## 參考資料

- 規範：[CSS Backgrounds 4](https://drafts.csswg.org/css-backgrounds-4/)、[CSS Images 4](https://drafts.csswg.org/css-images-4/)、[CSS Lists 3](https://drafts.csswg.org/css-lists-3/)、[CSS Content 3](https://drafts.csswg.org/css-content-3/)、[CSS Text Decoration 4](https://drafts.csswg.org/css-text-decor-4/)、[Compatibility](https://compat.spec.whatwg.org/)。
- Chromium（`third_party/blink/renderer/core/` 底下）：`paint/box_painter_base.cc`、`paint/box_fragment_painter.cc`、`paint/nine_piece_image_painter.cc`、`paint/nine_piece_image_grid.cc`、`paint/text_painter.cc`、`paint/paint_property_tree_builder.cc`、`layout/list/list_marker.cc`、`layout/list/layout_list_marker_image.cc`、`layout/layout_object.cc`。
- 使用率：[Chrome Platform Status 的 CSS 統計](https://chromestatus.com/metrics/css/popularity)，2026-12-27 的資料。
