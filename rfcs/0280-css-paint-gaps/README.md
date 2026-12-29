# RFC 0280：繪圖的小件：漸層字、`conic-gradient()`、`border-image` 和其他六樣

- 開始日期：2026-12-29
- 狀態：✅ 已完成：2026-12-29
- 細節：`details.md`；進度、驗收和測試數字：`progress.md`

[RFC 0278](../0278-html-css-dom-roadmap/README.md) 路線圖的 C1，CSS 線的第一份。

## 摘要

補上九樣常見、少了就看得出來的繪圖功能：`background-clip: text`、`-webkit-text-stroke`、`conic-gradient()`、`border-image`、`image-rendering`、`list-style-image`、`content: url()`、`text-decoration-skip-ink`、`background-attachment: fixed`。每一樣都不大，彼此也幾乎不相干，所以分五段做。行為照 Chrome。raster 要的東西大多本來就有，主要動的是 `css`、`computed_style`、`layout` 和 `paint`，固定的背景另外動了 `compositor`。

## 動機

使用率是 chromestatus 的公開統計（2026-12-27 的資料）：Chrome 載入的頁面裡，樣式表有這個 property 的百分比，不是它有作用的百分比。

| 項目 | 使用率 % | 做之前的 machopo | 頁面上看到的 |
| --- | --- | --- | --- |
| `-webkit-background-clip`（漸層字用的，也有別的值） | 19.4 | 別名不認得，`text` 無效 | 標題只剩一塊漸層，**字看不到**：一起寫的 `-webkit-text-fill-color: transparent`（16.7）有作用 |
| `text-decoration-skip-ink` | 12.6 | 不認得，底線一律畫滿 | 底線穿過 g、p、y 的尾巴；它的預設值是 `auto`，所以**每個有底線的連結都和 Chrome 不同** |
| `background-attachment` | 10.2 | `fixed`、`local` 照 `scroll` 畫 | 背景該固定時跟著捲走 |
| `image-rendering` | 7.9 | 不認得 | 像素圖和 QR code 放大後是糊的 |
| `border-image` | 7.0 | 解析了，不畫也不下載 | 漸層的邊框變成一般的邊框或沒有 |
| `list-style-image` | 5.3 | 只收 `none` | 清單的圖示變成圓點 |
| `-webkit-text-stroke` | 3.7 | 不認得 | 空心字變成實心，或看不到 |
| `conic-gradient()` | 沒有數字 | 整條宣告無效 | 圓餅圖、色環、旋轉的光暈不見 |
| `content: url()` | 沒有單獨的數字 | 整條宣告無效 | `::before` 的圖示不見 |

目標：

1. 上面九樣畫出來和 Chrome 一樣，`CSS.supports()` 和 `getComputedStyle()` 也是。
2. 沒有用到這些功能的頁面不變慢。`skip-ink` 是例外，它碰到每一條底線。

**不在範圍內**：

- `mask`、`mix-blend-mode`、`background-blend-mode`（路線圖的 C3）；`box-decoration-break`（C6）；`paint-order`（G1）；`content` 的 quote（C2）。
- `background-clip: border-area`（「已決定的事項」第 1 條）、舊的 `-webkit-border-image`、`image()`、`cross-fade()`。
- `content` 的替代文字念出來：machopo 沒有無障礙的輸出，只解析和序列化。
- `<video>` 的 `image-rendering`：影片的畫面由 Viz 取樣，不經過 `paint`。

解決了的 `docs/limitations.md` 裡的限制：

- 「Style」：背景的 `background-attachment`、`background-clip` 的 `text`、`conic-gradient()`；「只解析、沒有效果的 property」裡的 `border-image`。
- 「Layout」：`content` 的 `url()` 和替代文字；marker 的圖片（`list-style-image`、`list-style`）。
- 「Paint 和 raster」：`text-decoration-skip-ink`、`-webkit-text-stroke`。

## 設計概要

```html
<style>
  h1      { background: linear-gradient(90deg, #f06, #06f); -webkit-background-clip: text;
            -webkit-text-fill-color: transparent }                  /* 漸層的字 */
  .hollow { -webkit-text-stroke: 2px navy; -webkit-text-fill-color: transparent }
  .pie    { background: conic-gradient(from 90deg, tomato 0 25%, gold 0 60%, teal 0) }
  .frame  { border: 8px solid; border-image: linear-gradient(gold, tomato) 1 }
  .sprite { image-rendering: pixelated }
  ul      { list-style-image: url(tick.svg) }
  a.pdf::before { content: url(pdf.png) / "PDF" }
  .hero   { background: url(sky.jpg) center / cover fixed }         /* 捲動時背景不動 */
</style>
```

- 圖還沒載好時：`border-image` 先什麼邊框都不畫，`content` 的圖先不佔位置，marker 只留和內容的間隔；載好後重排一次。載入失敗時，`border-image` 退回 `border-style` 的邊框，marker 退回 `list-style-type`。
- 不用寫任何東西就會變的只有底線：英文字的尾巴旁邊會斷開。中文、日文、韓文的字照 Chrome 不斷開（`auto`）。

## 詳細設計

### 1. `background-clip: text` 和 `-webkit-text-stroke`

**值**：`text` 只有 `background-clip` 收，`background-origin` 不收，所以 clip 用自己的型別，不和 origin 共用 `BackgroundBox`。別名 `-webkit-background-clip` 收的值和它一樣：舊的 `border`、`padding`、`content` Chrome 已經不收了。`background` shorthand 裡也可以寫 `text`。

**怎麼畫**：照 Chromium，把字當遮罩（「已決定的事項」第 3 條）。這一層的背景畫進一個 group，再用 `DstIn` 疊上全黑的字，只留下有字的地方。`compositor_paint` 的 `SaveLayer` 已經有混色，整組收進一個 `DrawRecord`，還是一個 display item：不用動 `compositor`、`viz` 和 `protocol`，所以不必等 WebGL，也不必等 C3。

**遮罩裡有什麼**，照 Blink：盒子裡所有的字和它們的裝飾線，包含浮動、`position: relative` 和自成 stacking context 的後代（絕對定位的見 `details.md`）；不看字的顏色、陰影、選取和後代的 `opacity`；`visibility: hidden` 和 `text-overflow` 藏起來的不算。字放在排版的位置：後代的 `transform`、捲動和 clip 都不算（Chrome 160 也是），所以遮罩只由 fragment 決定，捲動時不用重畫。

**快取**：`paint_controller.rs` 的 `Previous::cached` 對「自己沒有行」的盒子，換了 fragment 也沿用上次畫的背景。有 `background-clip: text` 時背景取決於後代的字，不走這條路，否則改了子元素的字，漸層還是舊的字形。

**描邊**：`-webkit-text-stroke-width`、`-webkit-text-stroke-color` 兩個會繼承的 longhand 和一個 shorthand。先填再描，線的中心在字的邊緣上。用的是 SVG 的字本來就在用的 `DrawGlyphs` 的描邊。字的 ink 往外加半個線寬乘上 miter 的上限（4 倍，尖角會凸出去），否則會被 tile 切掉。遮罩也包含描邊。

**一起改的三處**，都是原本就和 Chrome 不同。前兩處不改，漸層字和空心字會畫錯；第三處不改，漸層字會很慢：

- 沒寫 `text-decoration-color` 的線，顏色原本是 `color`；改成描邊的顏色，沒有才是 `-webkit-text-fill-color`。
- 行尾自動加的連字號原本不在行內元素的盒子裡，背景少一格，漸層字的連字號看不到；改成算進去。
- `background-repeat` 的初始值是 `repeat`，所以一塊就蓋滿的漸層原本也當成重複的，每個 raster tile 都先把整塊漸層畫成一張圖，再從裡面取一小塊。改成一塊就蓋滿時只畫一次（Blink 的 `DrawTiledBackground` 也是），所有的漸層背景都跟著變快（數字在 `progress.md`）。

### 2. `conic-gradient()`、`border-image` 和 `image-rendering`

- **`conic-gradient()`、`repeating-conic-gradient()`**：`GradientKind` 的第三種，色標的位置可以是角度或百分比，照寫的樣子序列化。色標的整理（`place_stops`）和另外兩種共用，把一圈當成長度 360；畫的是 canvas 也在用的 `GradientShaderKind::Sweep`。canvas 沒有用到「重複」和「起點終點不是整圈」，這兩種由 playback 的測試守著。
- **`border-image`**：照 Blink 的 `NinePieceImageGrid` 切九塊：角落拉伸，邊和中間照 `stretch`、`repeat`、`round`、`space`。要重複的那幾塊用 `ShaderImage::Record` 包一張只畫那一塊的圖，raster 不用改。漸層沒有自然大小，用邊框圖的範圍當大小。它取代一般的邊框；`border-collapse: collapse` 的不畫；`border-image-outset` 算進盒子的 ink。
- **`image-rendering`**：會繼承。`pixelated` 和 `crisp-edges` 對應 `FilterQuality::None`，`-webkit-optimize-contrast` 對應 `Low`，`auto` 和原本一樣。用在 `<img>`、`<canvas>`、背景、邊框圖、marker 和 `content` 的圖。
- **下載**：邊框圖和背景圖走同一條路（樣式直接指著圖，見下一節），CSP、referrer、`display: none` 不下載這些規則都跟著它。圖失敗時也要重畫元素：背景失敗時沒有東西要改，邊框圖失敗時要換成邊框。
- **背景只畫到不透明邊框的內緣**（「已決定的事項」第 5 條）：漸層的定位範圍是 padding box，畫到邊框底下就要重複，每個 raster tile 都得先畫整塊漸層；只畫到內緣就只有一塊，直接畫。
- **控制項**：作者設了 `border-image-*` 的 `<button>`、`<input>` 改用 CSS 的樣子畫，和設了 `border-color` 一樣（Blink 的 `is_border`）。

### 3. `list-style-image` 和 `content: url()`

這兩樣和背景圖不同：圖的大小會影響排版，所以 `layout` 也要拿得到樣式的圖，不只 DOM 的元素的。

- **圖從哪裡來**（「已決定的事項」第 8 條）：樣式直接指著圖，像 Blink 的 `StyleImage`，由 main thread 在樣式平行算完之後填；背景圖和邊框圖也是。原本背景圖用網址查，會認錯 frame，`data:` 網址也慢（`details.md`）。圖到了時，`FrameView` 知道哪些元素在等，標記它們的盒子重建；只有背景在等的照舊只重畫。
- **盒子**：圖是一個匿名的 inline replaced box，接在現有的 `Replaced` 上。`content` 可以混著文字和圖。
- **marker**：圖取代文字，和內容之間隔 7px。沒有自然大小的圖（漸層、部分 SVG）用字型 ascent 的一半當邊長。這兩個數字照 Blink 的 `ListMarker`。
- **對齊**（「已決定的事項」第 11 條）：行內元素的 `middle`、`text-top`、`text-bottom` 用它在這一行上所有內容的高度算位移，像 Blink 的 `InlineBoxState::metrics`。沿用 `top`、`bottom` 每一行各自算的做法，由內往外；沒有用到這幾個值的段落走原本的路。
- **一般元素的 `content: url()`**：照 Chrome，`content` 只有一張圖時，整個元素變成那張圖，子元素不顯示。
- **替代文字**：`/` 後面的字串、`attr()` 和 counter 解析、序列化，不顯示。

### 4. `text-decoration-skip-ink`

值是 `auto`（預設）、`none`、`all`，會繼承。只有底線和頂線會斷，刪除線不斷。

**怎麼算**（在 `paint`，已決定的事項第 12 條）：照 Blink，畫線的時候拿線的上下緣去和每個字的外框線求交，在每一段左右各多讓開一個線寬（最多 13px）。交到不足 0.5px 的不算。一個字最多斷一段：從最左邊的交點到最右邊的。`auto` 不避開中日韓的字，也不避開 `_`、`/`、`\`；`all` 全部避開。線的陰影跟著線斷，文字描邊的寬度不算進去。選取把一段文字切成幾塊時，每一塊的線只避開自己那一塊的字。

**成本**：這是預設值，每一條底線都要算。用兩層擋掉大部分：

1. `text::GlyphInk` 已經記著每個字的上下緣。整個字都在線的上面（a、e、n……）就不用看外框線。
2. 真的碰到線的字，把交到的區間記在同一個地方，用字型、大小、字和線的位置當 key，同一頁的下一個 g 直接用。線的位置從 baseline 算起，同一種連結不管在頁面的哪裡都是同一個 key。最多 3,584 筆，滿了整批丟掉（已決定的事項第 13 條）。

**怎麼知道是哪個字元**：`paint` 手上只有字形，沒有字元。文字分析時每個字元本來就有一個 byte 的標記，用裡面空著的一個值記「`auto` 不避開它」，不多用記憶體。

波浪線用它外框的上下緣算，和 Blink 一樣。

### 5. `background-attachment: fixed` 和 `local`

**`fixed`**：當成固定在 viewport 上的東西來合成（「已決定的事項」第 14 條）。位置和大小照 viewport 算，畫在「不跟著捲」的 transform 底下，再用元素自己的盒子當 clip，clip 照樣跟著捲。捲動時 compositor 只移動 clip，main thread 不用重畫。property tree 本來就讓 clip 有自己的 transform，`position: fixed` 也已經有固定的 transform。每個 `fixed` 的圖自成一個 layer，layer 和 viewport 一樣大，元素大小變了也不用重畫。

- **哪裡的背景都一樣**：元素自己的、行內元素每一行的一塊、table 的列和欄（每格一塊）、canvas 的，各有一個 clip（圓角也在裡面）。邊框不透明時，clip 縮到邊框的內緣。
- **沒有 `fixed` 的頁面**：盒子自己的看樣式就知道；行內元素的由 `layout` 算 ink 時順便記在盒子上，pre-paint 不用逐行看。

**compositor 選 tile 時看 clip**（「已決定的事項」第 15 條）：看得到的範圍是 viewport 再切到 layer 外面的每一個 clip，不是整個 viewport；預先畫的範圍從 clip 往外算，clip 有多大就往外多遠。模糊之類會把像素往外帶的 filter，把範圍再放大那麼多。tile 不夠分時，露得出來的先拿。整塊都在 clip 外面的 tile 不送給 Viz。

照 Chrome：元素或祖先有 `transform` 時，`fixed` 當成 `scroll`；`<html>`、`<body>` 傳到 canvas 的背景也照固定的畫；純色的背景沒有差別。

**`local`**：背景跟著容器的內容一起捲，所以畫在內容的 transform 和 clip 底下，定位的範圍是整個可捲動的內容。不是捲動容器的盒子照 `scroll` 畫。最上面幾層是 `local`、使用者又能捲動時，它們在邊框之後畫，和內容同一個 layer；底下的 `local` 在邊框之前畫，順序才對。有內側的 `box-shadow` 或邊框圖時，全部在邊框之前。

### 測試

每一項怎麼驗證、結果和數字在 `progress.md`。守住的重點：

- **單元測試**：每個 property 的解析、序列化、computed value、繼承、插值；漸層角度的色標；九宮格的切法；字和線求交的區間。
- **`paint`**：遮罩裡有哪些字；**只改子元素的字，父元素的漸層字也重畫**；圖載入前、後、失敗各畫什麼；底線斷在哪裡；固定的背景在哪個 transform 和 clip 底下。
- **playback**：`DstIn` 的 group 只影響自己這一組，外面已經畫好的不變；`Sweep` 的重複和不滿一圈。
- **`compositor`**：固定的 layer 配會捲的 clip；選哪些 tile、tile 不夠時誰先拿。
- **WPT**：`css/css-backgrounds/`、`css/css-images/`、`css/css-lists/`、`css/css-content/`、`css/css-text-decor/` 裡對應的檔案在清單裡，前後過了多少在 `details.md`。
- **和 Chrome 比**：WPT 沒有測到的寫法，和 Chrome for Testing 逐個比位置和像素。
- **情境和 `about:demo`**：每一樣都有看得到的項目，按按鈕切換，捲動之後截圖。

### 分階段

1. **漸層字和描邊**：`background-clip: text`、別名、`-webkit-text-stroke`。
2. **圖和漸層**：`conic-gradient()`、`border-image`、`image-rendering`。
3. **樣式的圖進到排版**：`list-style-image`、`content: url()` 和替代文字，圖示的 `vertical-align`。
4. **底線避開字**：`text-decoration-skip-ink`。
5. **固定的背景**：`background-attachment` 的 `fixed` 和 `local`。

先後照「看不到內容的先做」；第 4 段動到最多既有的測試，第 5 段動到 layer，風險比較高，放後面。五段都在 branch 上做完才一起 merge（「已決定的事項」第 6 條）。

## 缺點

- **不相干的東西放在一份**：審的時候要一樣一樣看。分成五段、每段一個 commit，減輕一些。
- **漸層字比較貴**：每個碰到的 tile 要多兩塊暫存的圖，而且重播整組字（`DrawRecord` 裡面沒有索引）。標題沒差；整個 `<body>` 都是漸層字時，每個 tile 花的時間是一般頁面的 1.7 倍（2026-12-29 量的，數字在 `progress.md`）。
- **`skip-ink` 讓每條底線多算一次**：不用這些功能的頁面也要付。4,000 個連結全部重畫多 0.06 ms（1.57 變 1.63）；同一頁超過 256 種「字型和大小」時記不住，4,000 種字級要 4.59 ms（原本 2.52）。
- **`fixed` 的背景多一到兩個 layer**：它自己一個，疊在它上面的內容再開一個，和 `position: fixed` 的元素一樣。只 raster 露出來的部分和它附近，所以 30 個約多 60 MB，90 個也差不多（2026-12-29 量的，數字在 `details.md`）。
- **遮罩的文字走訪是另一條路**：之後 `paint` 多畫一種文字的東西（例如 `text-emphasis`）時，要記得遮罩也要有。

## 理由和其他做法

- **漸層字用漸層直接填字**：不開 group，少兩次合成。但半透明的漸層在字和字重疊的地方會疊兩次，彩色的 emoji 填不了，好幾層背景時邊緣會比較粗。要正確就得再做遮罩當後備，變成兩條路。所以只用遮罩這一條路；真的有頁面太慢，再替「一層、不重疊」的情形加快。
- **漸層字用 compositor 的 mask layer**（`clip-path` 的做法）：每個標題多一個 layer 和 render surface，而且要動 `viz`。
- **`skip-ink` 在 `layout` 算**：滑過連結時加底線是最常見的寫法，算在 layout 就變成每次滑過都要重排。
- **`fixed` 每次捲動由 main thread 重畫**：Chromium 在條件不符時的做法。machopo 的捲動不等 main thread，背景會慢一個 frame、看起來在抖。
- **拆成五份 RFC**：每一段都很小，光是開 RFC 和收尾就占掉一大塊（RFC 0278 已決定的事項第 3 條）。

和 Chromium 的逐項對照、每一項的替代做法在 `details.md`。

## 先例

Chromium 的 `main`（`1a825161`，2026-12-29 讀的原始碼）：

- 漸層字：`BoxPainterBase::PaintFillLayerTextFillBox`，兩層 `BeginLayer`，第二層是 `kDstIn`，用 `PaintPhase::kTextClip` 再走一次後代。
- `skip-ink`：`TextPainter::ClipDecorationLine` 在 paint 時用 Skia 求交，再 `ClipOut`。
- 固定的背景：條件符合時（只有一層、沒有圓角、沒有 `box-shadow`……）用 `BackgroundClip` 這個 property node 合成，否則捲動時 main thread 重畫。machopo 一律用合成的那一種。
- 邊框圖：`NinePieceImagePainter` 和 `NinePieceImageGrid`。

[RFC 0026](../0026-backgrounds-borders/README.md) 做了背景、圓角和邊框，把 `border-image`、`conic-gradient()` 和 `fixed` 留到之後；[RFC 0045](../0045-generated-content-lists/README.md) 做了 `content` 和 list，把圖片留到之後。這份把它們做完。

## 已決定的事項

2026-12-29，使用者決定。

1. **範圍：加三樣，不做 `border-area`**：
   - 加 `text-decoration-skip-ink: all`、`background-attachment: local` 和一般元素的 `content: url()`。理由：和原本要做的走同一條路，另外做要再動一次同樣的地方。
   - 不做 `background-clip: border-area`。理由：它要另一種遮罩（邊框的形狀），而且沒有使用率的數字。代價：Chrome 已經預設打開，machopo 上整條宣告無效，記成限制。
2. **分五段，照「分階段」的順序，每段單獨 merge**（後來改成做完才一起 merge，見第 6 條）。理由：看不到內容的先做；動到最多既有測試的（第 4 段）和動到 layer 的（第 5 段）放後面。不選拆成五份 RFC：每一段都很小，開 RFC 和收尾會占掉一大塊。
3. **漸層字用字當遮罩，在 raster 裡畫**：一個 `DrawRecord`，背景一層，再用 `DstIn` 疊上字。理由：Chromium 就是這樣，字重疊、emoji、好幾層背景都畫得對，而且不用動 `compositor`、`viz` 和 `protocol`，不必等 WebGL。代價：碰到的 tile 各多兩塊暫存的圖。不選用漸層直接填字：比較快，但那幾種情形會畫錯，還是要有遮罩當後備。不選 compositor 的 mask layer：每個元素多一個 layer 和 render surface，還要動 `viz`。

2026-12-29，使用者決定（第 2 段開始前）。

4. **`<canvas>` 的 `image-rendering` 和 `<img>` 一起做**。理由：兩個走同一個畫圖的函式，只差取樣方式；放大的像素風 canvas 是它最常見的用法，Chrome 也支援。
5. **有邊框的盒子，背景的圖只畫到不透明邊框的內緣，照 Blink 的 `ObscuredBorderOutsets`**。理由：漸層的定位範圍是 padding box，要重複到邊框底下，所以原本每個 raster tile 都先畫整塊漸層（2026-12-29 量到 5.12 ms，沒有邊框是 0.58 ms）；不透明的邊框底下本來就看不到，不畫就只剩一塊。代價：半透明、虛線的邊框還是慢。不選每一塊分開畫：比較完整，但要多一條畫法，這種情形也少見。
6. **第 1 段先不 merge，留在 branch 上接著寫第 2 段**（第 2 條的「每段單獨 merge」由使用者改）；之後的段也一樣。

2026-12-29，使用者決定（第 2 段做完時）。

7. **`::before`、`::after` 的背景圖和邊框圖沒有下載，在第 3 段開頭修**（做第 2 段時發現，原本就這樣）。理由：`::before { content: url() }` 要走同一條收集網址的路，一起改只動一次。不選提前單獨修。

2026-12-29，使用者決定（第 3 段開始前）。

8. **樣式直接指著圖，用 `OnceLock`，背景圖和邊框圖一起搬過去**（`details.md` 的 C）。理由：用網址查會把別的 frame 的圖當成自己的（iframe 畫出它的 CSP 禁止的圖），`data:` 網址每查一次要整個算一次 hash；Blink、WebKit、Firefox 都是樣式指著圖。代價：樣式多了一格不算在值裡的東西，沒有經過收集的樣式會畫不出圖，要在 debug build 檢查。不選用網址查（Servo 的做法，改動最小）和把圖存在 DOM 的元素上。
9. **圖載入中和失敗時照 Chrome**：載入中大小當 0（marker 只留 7px 的間隔，不先畫圓點）；失敗時 marker 變回圓點，`content` 的圖什麼都不畫。理由：量過 Chrome，Firefox 在載入中也不畫圓點。一處不照：`<img>` 的 `content` 失敗時 Chrome 畫破圖的圖示，machopo 沒有這個圖示，留空。不選載入中先畫圓點。
10. **`content` 和 `list-style-image` 收漸層**。理由：Chrome 和 Firefox 都收，`paint` 已經會畫，只多了算大小。

2026-12-29，使用者決定（第 3 段做完後）。

11. **行內元素的 `vertical-align: middle` 在第 3 段一起修，連裡面的東西一起算**（做第 3 段時發現，原本就這樣）。理由：`::before` 的圖示最常這樣寫，字卻偏下 19px。代價：動到斷行的高度，要量效能。不選留在限制裡。

2026-12-29，使用者決定（第 4 段開始前）。

12. **底線要斷在哪裡，在 `paint` 算**。理由：Chromium 和 Firefox 都在畫的時候算；滑過連結才加底線是最常見的寫法，只要重畫就好。不選 `layout`：沒變的行不用再算，但是底線的有無、粗細和位置會變成排版的輸入，滑過連結就要重排。
13. **算過的交集記在 `text::GlyphInk`，每個字的上下緣旁邊，最多 3,584 筆（約 100 KB），滿了整批丟掉**。上限寫程式時從 4,096 改成 3,584：雜湊表配 4,096 格時只放得下這麼多，再多一筆就會長成兩倍大。理由：重算一個字約 0.8 µs，查記過的約 0.001 µs（2026-12-29 在另外寫的小程式量的，Arial 和系統字型，16px）；上下緣本來就記在那裡，碰不到線的字先用它跳過。Skia 也是記在每個字上，沒有上限。不選每次重算：最簡單，但是 4,000 個連結全部重畫時推算要多 12 ms。不選每個 `PaintController` 各記一份：同一個字在不同的 iframe 要重算。

2026-12-29，使用者決定（第 5 段開始前）。

14. **`fixed` 的背景一律交給 compositor**：畫在固定的 transform，元素的框當 clip，clip 跟著捲。理由：捲動時不用重畫；圓角、好幾層背景走同一條路；compositor 已經裁得對（`details.md`）。代價：每個固定的背景自成一個 layer，後面的內容再開一個。不選 Chromium 的兩條路：machopo 的捲動不等 main thread，要先做「等重畫完才捲」。不選只做 canvas 的背景：最常見的是一個區塊的大圖。
15. **compositor 選 tile 時看 layer 的 clip**，露得出來的先畫，像 cc 的 `visible_layer_rect`。理由：原本每個固定的背景都 raster 整個 viewport，30 個就多 600 MB；超過預算時看得到的內容也可能沒有 tile。其他被裁切的 layer 也受惠。不選記成限制。
16. **`background-clip: text` 加 `fixed` 當成 `scroll`**，記成限制。理由：少見，字照樣有漸層。不選遮罩的 layer：只為這一種組合多做一套。

## 之後的可能

- `background-clip: border-area`。
- `background-clip: text` 配 `background-attachment: fixed`：要一個跟著捲、背景不動的遮罩 layer。C3 的 `mask` 如果做了 mask layer，可以拿來用。
- C3 的 `mask` 如果有一部分在 raster 裡畫，可以用第 1 段的 group。
- `text-emphasis`（路線圖的 R4）做的時候要進到漸層字的遮罩裡。
