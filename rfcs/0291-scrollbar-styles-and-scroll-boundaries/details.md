# RFC 0291 的細節：捲軸的樣式和捲動的邊界

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 真的網站怎麼用 `::-webkit-scrollbar`

2027-01-01，用 Chrome 159（headless，沒有登入，沒有按同意 cookie）開 40 個常見網站的首頁或一頁內容，讀頁面載入的樣式表。33 個在時間內開完；其中 28 個有 10 KB 以上的 CSS，下面只算這 28 個（其餘多半是擋機器人的頁面）。樣本是自己挑的，只能看大概。

| 樣式表裡有 | 網站數（28 個裡） |
| --- | --- |
| `scrollbar-width` | 18 |
| `scroll-margin` | 13 |
| `overscroll-behavior` | 12 |
| `scroll-padding` | 11 |
| `scrollbar-color` | 10 |
| `scrollbar-gutter` | 10 |
| `overflow-clip-margin` | 5 |
| 任何 `::-webkit-scrollbar` 的規則 | 19 |
| — 其中有藏起來的（`display: none` 或寬度 0） | 15 |
| — 其中有改樣子的 | 14 |
| — 只有藏起來的 | 5 |

改樣子的規則寫在哪個部分、用了什麼：

| 部分 | 網站數 | | property（那 14 個網站） | 網站數 |
| --- | --- | --- | --- | --- |
| `::-webkit-scrollbar` | 19 | | `width` | 13 |
| `-thumb` | 14 | | `border-radius` | 12 |
| `-track` | 12 | | `background` | 11 |
| `-thumb:hover` | 5 | | `background-color` | 10 |
| `-corner` | 2 | | `border` | 6 |
| `-track-piece`、`-track:hover`、`-thumb:active`、`:horizontal`、`:vertical` | 各 1 | | `height` | 6 |
| `-button`、`-resizer` | 0 | | `background-clip`、`margin-right` | 各 4 |

`margin-right` 沒有分清楚是不是寫在捲軸的部分上（同一條規則可能還選了別的元素）。

打開的那一頁上，8 個網站有看得到的、改過樣子的捲動容器。每個網站記下的頭三個例子裡，YouTube、Spotify、docs.rs、Stack Overflow 的都同時寫了 `scrollbar-width` 或 `scrollbar-color`，所以 Chrome 用的是標準的；SoundCloud、Netflix、TikTok、CNN 的才真的用 `::-webkit-scrollbar`。

## `::-webkit-scrollbar` 的四種做法

| | A：整套 | B：畫在浮動的捲軸上 | C：只認藏起來 | D：不管 |
| --- | --- | --- | --- | --- |
| 誰這樣做 | Chromium、Safari | 沒有人完全這樣；Firefox 的名單做了「藏起來」那一半 | — | Firefox（名單外） |
| 藏捲軸的頁面（28 個裡 15 個） | 對 | 對 | 對 | 只寫了這種的藏不掉 |
| 改樣子的頁面（14 個） | 和 Chrome 一樣 | 粗細和顏色對；平常會淡出，沒有陰影和按鈕 | 預設的樣子 | 預設的樣子 |
| 排版 | 讓出捲軸的寬度，和 Chrome 一樣 | 不讓，內容寬幾個像素 | 不讓 | 不讓 |
| 要改的 | 樣式、排版、繪圖、compositor | 樣式、compositor | 樣式、compositor（少一點） | 無 |
| 沒寫的頁面的成本 | 無 | 無 | 無 | 無 |
| 有寫的頁面的成本 | 有捲軸的容器多排一次 | 每個捲動容器多比對幾次規則 | 同左，少一點 | 無 |

A 貴在排版：

- **`overflow: auto` 要不要捲軸，得排完才知道**；要的話內容變窄，又得再排一次。Blink 為此有一套「暫時不准捲軸變來變去」的機制（`PaintLayerScrollableArea` 的 `FreezeScrollbarsScope`）。增量排版的快取也要記得這件事。
- **taffy 只會替 `overflow: scroll` 留空間**，兩個方向共用一個寬度，而且只留一邊（右到左的在左邊）。`scrollbar-gutter: both-edges` 和直排橫排寬度不同的捲軸都要改 fork。
- **每一個部分都是一個盒子**，有自己的背景、邊框、陰影、margin，要畫進頁面，而不是 compositor 直接畫的方塊。

B 之後要變成 A，樣式比對那一半（哪個容器配到哪些部分、`:hover`、標準的蓋過它）可以沿用，compositor 那一半要換掉。

B 做出來的捲軸和 Chrome 看得出來的差別：不動時會淡出、內容寬幾個像素、把手最粗 10px。

## 在 Chrome 量的

2027-01-01，Windows 11，Chrome 159.0.8154.113，headless，1200×800，scale 1。「浮動」是加 `--enable-features=OverlayScrollbar`。

### 捲軸佔多少寬度

100px 寬的 `overflow: auto`，裡面放得比它高，看 `clientWidth`：

| 寫的 | 傳統 | 浮動 |
| --- | --- | --- |
| 什麼都沒寫 | 85 | 100 |
| `scrollbar-width: thin` | 90 | 100 |
| `scrollbar-width: none` | 100 | 100 |
| `::-webkit-scrollbar { width: 8px }` | 92 | **92** |
| 同上，加 `scrollbar-width: auto` | 92 | 92 |
| 同上，加 `scrollbar-width: thin` | 90 | 100 |
| 同上，加 `scrollbar-color` | 85 | 100 |
| `::-webkit-scrollbar { display: none }` | 100 | 100 |
| 同上，加 `scrollbar-color` | 85（捲軸又出現） | 100 |
| 只寫 `::-webkit-scrollbar { background }`，沒有寬度 | 85 | **85** |
| 只寫 `::-webkit-scrollbar-thumb` | 85 | 100 |
| 內容放得下，`scrollbar-gutter: stable` | 85 | 100 |
| 內容放得下，`stable both-edges` | 70 | 100 |
| 內容放得下，`stable both-edges` 加 8px 的 `::-webkit-scrollbar` | 84 | 84 |

只要有 `::-webkit-scrollbar` 本身的規則，即使平台用浮動捲軸，Chrome 也讓那個容器用佔空間的。

根元素：`html` 或 `body` 的 `::-webkit-scrollbar { width: 8px }` 都管整頁；`html { scrollbar-width: none }` 有用，`body` 的沒有；`html` 的 `scrollbar-color` 蓋過 `::-webkit-scrollbar`，`body` 的不會。

### `::-webkit-scrollbar` 的細節

200×100 的捲動容器，看它讓出多少，或直接讀捲軸那幾個像素的顏色：

| 寫的 | Chrome 159 |
| --- | --- |
| 只有帶了 pseudo-class 的 `::-webkit-scrollbar:vertical { width: 8px }`；`:horizontal`、`:enabled`、`:hover`、`:not(:vertical)`、`:not(:hover)` 也一樣 | 瀏覽器自己的（15 和 15） |
| `::-webkit-scrollbar { height: 8px }` | 直的 15，橫的 8 |
| `width: 4px; min-width: 9px` | 9 |
| `width: 20px; max-width: 0` | 0 |
| `width: calc(6px + 10%)`、`calc(6px - 10px)`、`fit-content` | 6、0、15 |
| `width: 8px; display: none` | 0 |
| `visibility: hidden` 或 `opacity: 0` 寫在 `::-webkit-scrollbar` 上 | 寬度照舊，自己的背景不畫，把手照畫 |
| 只有 `::-webkit-scrollbar { width }`，沒有 `-thumb` | 讓出寬度，什麼都不畫 |
| `-thumb` 寫 `display: none` 或 `visibility: hidden` | 沒有把手 |
| `-thumb` 的透明邊框 | 背景鋪到邊框底下，不變細；加 `background-clip: padding-box` 或 `content-box` 才變細 |
| `-thumb` 寫 `color: inherit`、用 `var()` | 繼承元素的，不是 `::-webkit-scrollbar` 的 |
| `-thumb:horizontal`、`:start`、`:end`、`:no-button`、`:disabled` | 直的把手不算 |
| `-track-piece:end`、`:increment`、`:single-button` | 把手後面那一截 |
| `-thumb:not(:focus)`、`-thumb:not(.a)` | 整條規則無效 |
| `-thumb:is(:hover, :focus)` | 收，讀回 `-thumb:is(:hover)`；`CSS.supports()` 說不支援 |
| `getComputedStyle(el, '::-webkit-scrollbar')` | 讀得到 |

四行的 `<select>`：什麼都沒寫時 46 寬，`::-webkit-scrollbar { width: 8px }` 39，`display: none` 或 0 是 31，`30px` 是 61，加 `scrollbar-color` 又回到 46。`<textarea>` 不理 `::-webkit-scrollbar`。

`overflow` 和控制項的寬度（`<textarea cols=10>`、四行的 `<select>`）：

| `overflow` | `<textarea>` | `<select>` |
| --- | --- | --- |
| `auto`、`scroll`、`hidden auto` | 95 | 46 |
| `visible` | 95 | 31 |
| `hidden`、`clip`、`auto hidden` | 80 | 31 |

### 浮動捲軸的顏色

`scrollbar-color: red blue`，捲一下之後截圖，再把滑鼠移到捲軸上截圖（Windows 的浮動捲軸）：

| | 剛捲完，滑鼠在內容上 | 滑鼠在捲軸上 |
| --- | --- | --- |
| 把手 | 紅色的細線 | 紅色，變粗 |
| 軌道 | 沒有 | 藍色的圓角長條，不透明，蓋在內容上 |
| 按鈕 | 沒有 | 上下各一個紅色的三角形 |

`scrollbar-width: thin` 一樣，只是細一點。什麼都沒寫的是灰色的把手和白色的軌道。

### `overscroll-behavior`

200×200 的容器在 3000px 高的頁面裡，滑鼠在容器上滾 4 次、每次 150px，每次隔半秒：

| 容器 | 容器捲到 | 頁面捲到 |
| --- | --- | --- |
| `auto` 或 `chain`，內容 400px 高 | 200 | 300 |
| `contain`，內容 400px 高 | 200 | 0 |
| `contain`，內容放得下 | 0 | 0 |
| `contain` 加 `overflow: hidden` | 0 | 0 |
| `contain` 加 `overflow: clip` 或 `visible` | 0 | 600 |
| 只有 `overscroll-behavior-x: contain` | 200 | 300 |

- 焦點在容器裡按 PageDown 三次，有沒有傳到外面，結果和滾輪一樣。
- iframe 裡的文件：`html { overscroll-behavior: contain }` 擋得住，寫在 `body` 上的擋不住。
- 剩 60px 時滾一次 150px，容器捲 60px，多的 90px 丟掉，不給頁面；machopo 會給（不做 wheel latching，不在範圍內）。
- 斜著滾（右 150、下 150），容器只有 `overscroll-behavior-y: contain`、內容放得下：頁面兩個方向都不動；接著只往右滾，頁面往右 150。Chrome 是「有一個方向留住，這一次就都不往外傳」，machopo 分開算。
- `overflow-x: scroll; overflow-y: clip` 的容器上，`overscroll-behavior-y: contain` 沒有作用（Chrome 159 的單軸捲動容器）。machopo 把這個 `clip` 算成 `hidden`，所以有作用；WPT 的 `overscroll-behavior-single-axis*.html` 兩份因此過不了。

### `scroll-padding` 和 `scroll-margin`

200px 高的捲動容器，40px 高的目標在 300 的位置，看 `scrollTop`：

| 寫的 | `start` | `end` | `center` | `nearest` | `focus()` | 從 0 按 PageDown |
| --- | --- | --- | --- | --- | --- | --- |
| 什麼都沒寫 | 300 | 140 | 220 | 140 | 220 | 175 |
| `scroll-padding: 30px` | 270 | 170 | 220 | 170 | 220 | 122 |
| `scroll-padding: 10%` | 280 | 160 | 220 | 160 | 220 | 140 |
| `scroll-margin: 20px` | 280 | 160 | 220 | 160 | 220 | 175 |
| 兩個都寫（30 和 20） | 250 | 190 | 220 | 190 | 220 | 122 |
| `scroll-margin: -10px` | 310 | 130 | 220 | 130 | 220 | 175 |
| `scroll-padding: 150px`（比容器還大） | 150 | 190 | 170 | 150 | 170 | 1 |

- 最後一列：上邊扣掉 150，剩 50 給下邊，看得見的範圍縮成 150 位置的一條線。翻頁至少走 1px。
- `#fragment`：`html { scroll-padding-top: 60px }` 停在前 60px，`body` 的沒有作用；百分比照視窗的高度。
- 在 `contenteditable` 裡打字，游標停在扣掉 `scroll-padding` 的範圍裡：200px 高的容器、padding 30，捲到 147；那一行再寫 `scroll-margin: 20px`，捲到 167。
- 目標是行內的元素時，照它自己的 `scroll-margin`，不照它所在的 block 的。
- 兩層捲動容器：目標的 `scroll-margin` 在每一層都算，`scroll-padding` 照各層自己的；裡面那一層容器自己的 `scroll-margin` 不算。
- `focus()`：目標自己有沒有一部分在看得見的範圍裡，決定要不要置中，只有 `scroll-margin` 在裡面算看不到；有一部分在裡面時和 `nearest` 一樣，捲到連 margin 都看得見為止。
- `<fieldset>` 自己捲時，它的 `scroll-padding` 和 `overscroll-behavior` 都沒有作用，有沒有 legend 都一樣（Chrome 一律有匿名的內容盒子，那兩個 property 沒有傳給它）。machopo 有 legend 時一樣；沒有時沒有內容盒子，所以有作用。
- iframe 裡的目標捲進來時，`<iframe>` 寫了 `scroll-margin-top: 25px`，外面的頁面還是停在 0 的位置。Chromium 現在的原始碼（`scroll_into_view_util.cc`）已經改成用 `<iframe>` 的 `scroll-margin`。

### `overflow-clip-margin`

100px 寬的 `content-box`，邊框和 padding 各 10px，裡面的東西往左右都伸出去。看哪裡點得到（padding box 是 110 到 230，content box 是 120 到 220，border box 是 100 到 240）：

| 寫的 | 點得到的範圍 |
| --- | --- |
| `overflow: clip` | 110 到 230 |
| `clip` 加 `10px` | 100 到 240 |
| `clip` 加 `content-box` | 120 到 220 |
| `clip` 加 `border-box 5px` | 95 到 245 |
| `clip` 加 `-5px` | 115 到 225 |
| `hidden` 加 `10px`、`content-box`、`-5px` | 都是 110 到 230 |
| 只有 `overflow-x: clip`，加 `10px` | 110 到 230 |
| `contain: paint` 加 `10px` | 100 到 240 |
| `contain: paint` 和 `overflow: hidden` 加 `10px` | 110 到 230 |

裁切線對齊整數的像素：`3.4px` 是 107 到 233，`3.6px` 是 106 到 234。

**圓角**：padding box 的圓角往外擴。15px 的圓角、`border-box 5px`、邊框 10px 時擴成 15.55px（WPT 的 `overflow-clip-margin-visual-box-and-value-with-border-radius`）。Blink 是 `FloatRoundedRect::OutsetWithCornerCorrection`：半徑 r、往外 w、圓角佔邊長的比例 c（兩個方向取小的，乘以 2）；r 不小於 w 或 c 大於 1 時擴 w，否則擴 `w * (1 - (1 - r/w)^3 * (1 - c^3))`。

**replaced element**：UA stylesheet 裡 `<img>`、`<canvas>`、`<video>`、`<iframe>`、`<embed>`、`<object>` 是 `overflow: clip` 和 `content-box`，後三個是 `!important`；`<svg>` 是 `hidden` 和 `content-box`，巢狀的也是。

| 寫在 `<img>` 上的 | 內容裁在哪裡 |
| --- | --- |
| 沒寫，或 `overflow: hidden`、`scroll`、`auto` | content box |
| `overflow-clip-margin: 30px` | padding box 往外 30px，`hidden` 也是 |
| `overflow: visible` | 不裁，有 `border-radius` 也是 |
| `overflow: clip visible` | 那個方向裁在 padding box，沒有圓角 |
| `contain: paint` 加 `overflow: visible` | content box |

**外面的容器捲得到哪裡**：150×150、`overflow: hidden` 的容器裡放一個 border box 130×130 的盒子（padding 10px、邊框 5px），裡面的東西 300×400。

| 寫在盒子上的 | 容器的 `scrollWidth` × `scrollHeight` |
| --- | --- |
| 沒寫，或 `clip` 加 `1000px` | 315×415 |
| `clip`、`contain: paint`、`hidden` 加 `60px` | 150×150 |
| `clip` 加 `60px`；`contain: paint` 加 `60px` | 185×185 |
| `clip` 加 `content-box 60px` | 175×175 |
| `clip` 加 `border-box 60px` | 190×190 |
| `overflow-x: clip`，加不加 `60px` 都是 | 150×415 |
| `overflow-y: clip` | 315×150 |
| `contain: layout` 加 `60px`，再加 `paint` 也是 | 150×150 |
| `overflow-x: clip` 和 `contain: paint` 加 `60px` | 185×185 |

`<fieldset>` 加 `60px` 還是裁在 padding box；`<button>`、`<td>` 有作用。`overflow: clip` 寫在根元素上會傳給 viewport，頁面還是捲得動，margin 沒有作用。

**`IntersectionObserver`**：root 的 border box 是 100 到 240、邊框 10px 時，`clip` 加 `20px` 的 root 是 90 到 250，`hidden` 加 `20px` 是 110 到 230，只有 `overflow-x: clip` 的是 100 到 240（border box）。target 的框不受影響。

**動畫**：一律在一半的地方一步換。

### 讀回來的寫法

- `padding-box` 是預設，不寫出來：`padding-box 3px` 讀回 `3px`，`padding-box` 讀回 `0px`。`5px border-box` 讀回 `border-box 5px`。
- `both-edges stable` 讀回 `stable both-edges`；只寫 `both-edges` 無效。
- `scrollbar-color` 要剛好兩個顏色；`getComputedStyle()` 是算好的 `rgb()`。
- `scroll-margin` 不收百分比和 `auto`，收負的；`scroll-padding` 收百分比和 `auto`，不收負的。
- 沒有 `overflow-clip-margin-top` 這些（規範第 4 級才有）。
- `overflow-clip-margin` 的長度寫成沒有單位的 `0`，或 `calc()` 寫在框的前面，Chrome 不收；WPT 期望收，machopo 收。

## 三家怎麼做

原始碼都是 2027-01-01 在 GitHub 上的 `main`。

### Chromium

- **誰贏**：`ComputedStyle::HasCustomScrollbarStyle` 要有 `::-webkit-scrollbar` 的樣式，而且沒有用標準的（`UsesStandardScrollbarStyle`）。
- **整頁的**：`PaintLayerScrollableArea` 先看標準屬性，再看 `<body>` 的 `::-webkit-scrollbar`，再看根元素的。
- **整套的畫法**：`CustomScrollbar`、`CustomScrollbarTheme`，每個部分一個 `LayoutCustomScrollbarPart`；百分比的寬度當成 0，margin 只算沿著捲軸的方向，滑鼠狀態變了就重算那個部分的樣式。
- **浮動的**有三種，把手都用 `scrollbar-color` 的第一個顏色，軌道不一樣：
  - Windows 和 Linux 是 `ScrollbarThemeFluent`（浮動的模式預設沒有打開）：軌道和按鈕的透明度跟著展開的程度走，閒置時是 0（`PaintedScrollbarLayerImpl::AppendTrackAndButtonsQuads`）。
  - macOS 是 `ScrollbarThemeMac`：軌道在滑鼠進去時淡入（`OverlayScrollbarAnimatorMac::MouseDidEnter`）。
  - Android 和 ChromeOS 是 `ScrollbarThemeOverlay`：沒有軌道，也只有把手點得到。
- **`overscroll-behavior`**：`cc` 的 `ScrollNode::overscroll_behavior`，`InputHandler` 找要捲誰時，遇到不讓傳的就停，連使用者捲不動的容器也算；鍵盤在 `ScrollManager::RecomputeScrollChain`。
- **`scroll-padding`**：`ScrollableArea::VisibleScrollSnapportRect`，`PageStep` 也用它。compositor 處理的點軌道用整個高度（`ScrollbarController::GetScrollDistanceForScrollbarPart`），只有 snap 的容器例外。
- 新的設定 `PreferDefaultScrollbarStyles` 可以讓使用者不理頁面的捲軸樣式；不做。

### Firefox

- `::-webkit-scrollbar` 由 `layout.css.fake-webkit-scrollbar.enabled` 打開，但只對 `layout.css.fake-webkit-scrollbar.enabled-domains` 上的網站：`mail.google.com`、`docs.google.com`、`play.google.com`、`polymarket.com`、`www.beterbed.nl`、`www.shazam.com`、`www.tiktok.com`，其他網站當成不支援。
- 名單上的只看三件事：`display: none`、寬和高是不是 0。是 0 就不要捲軸；不是 0 就把那個容器換成佔空間的捲軸（推測是為了照著那個寬度排版的頁面）。顏色不看。標準的寫了，一樣蓋過它（`ScrollContainerFrame.cpp`）。
- 浮動捲軸的軌道只在滑鼠移上去或按住時畫，用 `scrollbar-color` 的第二個顏色（`ScrollbarDrawing::DoPaintDefaultScrollbar`）；`thin` 是一半粗。
- `overflow-clip-margin` 只對 `clip` 有作用，而且只有一個方向是 `clip` 時也算那個方向（`nsIFrame::ComputeOverflowClipRectRelativeToSelf`）。

### WebKit

- `RenderScrollbar` 是和 Chromium 同源的整套；標準的贏。
- `scrollbar-color` 的兩個顏色交給系統的 `NSScroller`，`scrollbar-width` 換成系統的小號捲軸。`scrollbar-color` 有開關，預設值看平台，沒有查到各平台是什麼。
- `overflow-clip-margin` 的開關（`CSSOverflowClipMarginEnabled`）是 `testable`：只在測試裡打開。

## machopo 裡要改的地方

| 做什麼 | 在哪裡 |
| --- | --- |
| 解析、寫回來、UA stylesheet 的 `content-box` | `css` |
| 放在哪一組 | `computed_style`：`scrollbar-color` 進 `RareInherited`，其他進 `RareNonInherited`，沒寫的是空指標；`ComputedStyle` 照舊 176 bytes 以內 |
| 改了要重做什麼 | `layout` 的 `StyleDifference`：`scroll-margin`、`scroll-padding` 什麼都不用；`overscroll-behavior` 和捲軸的樣式只更新 property tree；`overflow-clip-margin` 要重畫和重算伸到哪裡；`<textarea>` 和列表框的捲軸寬度要重排 |
| 替捲動容器比對 `::-webkit-scrollbar` | `css` 的 `selector`（哪一段是部件的、收什麼），`style` 的 `scrollbar_parts`、規則的 index 和 invalidation |
| 捲動容器帶的東西 | `paint` 的 `ScrollNode`、`renderer` 的 `compositing`、`compositor` 的 `ScrollNode` 和 layer 的捲軸樣式 |
| 捲到哪裡、傳不傳出去 | `renderer` 的 `scroll.rs`、`compositor` 的 `layer_tree_host_impl.rs` 和 `scroll_utils.rs` |
| 畫捲軸 | `compositor` 的 `overlay_scrollbar.rs` 和 `layer_tree_host_impl.rs` |
| `overflow-clip-margin` | `paint` 的 `lib.rs` 的兩個裁切、`layout` 的 `Reach::of_box` 和 `ink.rs` |

[RFC 0290](../0290-canvas-on-the-gpu/README.md) 也會改 `layer_tree_host_impl.rs` 和 `frame_view.rs`，改的是別的函式，可以同時做。
