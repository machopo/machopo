# RFC 0291：捲軸的樣式和捲動的邊界

- 開始日期：2027-01-01
- 狀態：✅ 已完成：2027-01-01（Windows 11；macOS 和 Linux 沒有跑過）
- 細節：`details.md`；進度和驗收：`progress.md`

[RFC 0278](../0278-html-css-dom-roadmap/README.md) 路線圖的 C4。

## 摘要

支援八樣和捲動有關的 CSS，之前不認得，或收下卻沒作用：

- **捲軸長什麼樣子**：`scrollbar-width`、`scrollbar-color`、`scrollbar-gutter`、`::-webkit-scrollbar`。
- **捲到哪裡、捲到底之後怎麼辦**：`scroll-margin`、`scroll-padding`、`overscroll-behavior`。
- **`overflow: clip` 裁在哪裡**：`overflow-clip-margin`。

捲軸照舊浮在內容上面，不佔排版的空間。`::-webkit-scrollbar` 畫在同一條浮動的捲軸上：認得藏起來、粗細、把手和軌道的顏色，不做整套（「已決定的事項」第 1 條）。

## 動機

| | 用到的網頁 | 做之前 |
| --- | --- | --- |
| `scrollbar-width` | 45% | 宣告無效；多半是用來藏捲軸的，藏不掉 |
| `overscroll-behavior` | 26% | 宣告無效：選單或對話框捲到底，後面的頁面跟著捲 |
| `scrollbar-color` | 22% | 宣告無效：深色頁面上還是預設的深灰色把手 |
| `scrollbar-gutter` | 17% | 宣告無效；捲軸不佔空間時本來就沒有作用，但 `CSS.supports()` 答錯 |
| `::-webkit-scrollbar` | 12% | 規則收下，配不到東西 |
| `scroll-padding` | 10% | 宣告無效：連結跳到的標題被固定的頁首蓋住 |
| `scroll-margin` | 8% | 同上 |
| `overflow-clip-margin` | 5% | 宣告無效：伸出去的部分被切掉 |

使用率是 Chrome 的公開統計，出處和怎麼看在 RFC 0278 的 `details.md`。

那時看得出來的有三種：

1. **橫向捲動的卡片列、分頁列底下多一條捲軸**。頁面寫了 `scrollbar-width: none` 或 `::-webkit-scrollbar { display: none }`，捲的時候還是出現。
2. **點目錄，標題躲在固定的頁首後面**。文件網站幾乎都用 `scroll-margin-top` 或 `scroll-padding-top` 讓出頁首的高度。
3. **側邊欄捲到底，整頁跟著跑**。

目標（都達到了，和 Chrome 不同的寫在各節和 `docs/limitations.md`，數字在 `progress.md`）：

1. 上面每一樣的解析、`getComputedStyle()`、`CSS.supports()` 和 Chrome 一樣。
2. 捲動的行為（停在哪裡、會不會傳到外面）和 Chrome 一樣，滑鼠滾輪、鍵盤、script、連結都算。
3. 沒寫這些的頁面不變慢，也不多配置記憶體。

**不在範圍內**：

- **佔排版空間的捲軸**：machopo 在每個平台都用浮在內容上面的，這份沒有改。理由在「理由和其他做法」。
- **scroll snap**：路線圖的 C5，它要用這份的 `scroll-margin` 和 `scroll-padding`。
- **捲過頭的回彈、下拉重新整理、滑動換頁**：machopo 都沒有，所以 `contain` 和 `none` 沒有差別。
- **同一串滾輪只捲同一個容器**（wheel latching）：另一條限制，照舊。
- **`auto` 的捲軸跟著頁面深淺換色**：照舊用高對比的雙層膠囊，深淺背景都看得到。
- **沒有自己一層的捲動容器的捲軸、瀏覽器側邊欄自己的捲軸**：照舊沒有。

解決的 `docs/limitations.md` 裡的限制：

- property 白名單裡的 `overscroll-behavior`。
- 沒有 `overflow-clip-margin`，和 replaced element 固定裁在 content box。
- overlay 捲軸那條的 `scrollbar-width`、`scrollbar-color`、`scrollbar-gutter`、`::-webkit-scrollbar`（`::-webkit-scrollbar` 沒做的部分改寫成新的限制）。
- 捲動錨定沒有 `scroll-padding`。
- `scrollIntoView` 不看 `scroll-margin` 和 `scroll-padding`。

## 設計概要

```css
html      { scroll-padding-top: 64px }           /* 連結跳到的標題停在頁首下面 */
.sidebar  { overflow: auto; overscroll-behavior: contain }   /* 捲到底就停，不帶動整頁 */
.cards    { overflow-x: auto; scrollbar-width: none }        /* 捲得動，看不到捲軸 */
.code     { overflow: auto; scrollbar-color: #888 transparent }
.old      { overflow: auto }
.old::-webkit-scrollbar       { width: 8px }
.old::-webkit-scrollbar-thumb { background: #888 }
.badge    { overflow: clip; overflow-clip-margin: 8px }      /* 陰影留 8px 再裁 */
```

照規範和 Chrome：

- **寫在根元素上的管整個頁面**，寫在 `<body>` 上的不管。`::-webkit-scrollbar` 例外：先看 `<body>` 的，再看根元素的。
- **標準的贏**：`scrollbar-width` 或 `scrollbar-color` 只要不是 `auto`，同一個元素的 `::-webkit-scrollbar` 整組不算，連 `display: none` 也不算。三家都這樣。
- **`overscroll-behavior: contain` 對內容放得下的容器也有作用**：滑鼠在上面滾，外面的頁面不動。Chrome 159 量到的就是這樣；對 `overflow: visible` 和 `clip` 的元素沒有作用。
- **`scrollbar-gutter` 收下、讀得回來，沒有作用**：捲軸不佔空間，就沒有東西要預留。三家用浮動捲軸時都這樣。

## 詳細設計

### `scroll-margin` 和 `scroll-padding`

`scroll-margin` 把目標往外擴，`scroll-padding` 把捲動容器看得見的範圍往內縮，之後照原本的規則對齊。兩個都接在 `renderer` 的 `scroll.rs` 算「要捲到哪裡」的那個函式（`expose`），所以 `scrollIntoView()`、連結的 `#fragment`、`focus()`、打字時跟著游標、選取，一次都有。

- **`scroll-padding` 太大時**，上邊和左邊先扣，剩下的才給下邊和右邊，縮到 0 為止（Chrome 量到的）。
- **百分比**照捲動容器看得見的範圍算；`auto` 是 0。
- **翻頁**（PageDown、空白鍵）每次走「縮過的高度 × 0.875」，不是整個高度。點捲軸的軌道照舊走整個高度的 0.875：Chromium 的 compositor 也不看 `scroll-padding`。
- **捲動錨定**挑錨點時，看得見的範圍也扣掉 `scroll-padding`。
- **`scroll-margin` 只算在目標自己的文件裡**。目標在 iframe 裡時，外面的頁面改用 `<iframe>` 元素自己的 `scroll-margin`（Chromium 現在的原始碼；Chrome 159 還沒有，外面一律當成 0）。

### `overscroll-behavior`

`compositor` 的 `ScrollNode` 每個方向多一個值。main thread 和 compositor 都用它，所以兩邊的捲動一樣。

捲動從最裡面的容器往外傳，每一層拿走它捲得動的，剩下的給外面。某一層在那個方向不是 `auto` 或 `chain` 時，**剩下的到這裡歸零**，不管這一層捲不捲得動。兩個方向分開算，照規範和 Safari；Chrome 只要有一個方向留住，斜著滾時兩個方向都不傳（`details.md`）。

- 接的地方有四個：compositor 的 `scroll_from_with_phase` 和 `smooth_scroll_from`，`renderer` 的 `wheel_with_remaining` 和 `keyboard`。
- **自己捲不動、只會留住捲動的容器**（`overflow: hidden`，或內容放得下的 `auto`）：compositor 的捲動樹除了成為 layer 的容器，也放這種，不給它們 layer，和 cc 一樣。不選「當成主執行緒的範圍」：整頁外面包一層 `overflow: hidden; overscroll-behavior: contain` 的網頁，裡面每一次捲動都會等主執行緒。
- **一併修好固定在視窗上的捲動區**（`position: fixed` 的側邊欄）：原本頁面捲動過之後，在它上面滾會捲到頁面，因為 compositor 找容器時拿文件裡的位置去比，沒有換算回視窗上的位置。不修的話，`contain` 對最常用它的側邊欄沒有作用。
- **iframe**：裡面那份文件的根元素寫了 `contain`，就不傳到外面的頁面。別的 process 的 iframe 走同一條規則：它回報「沒有剩下的」，不用新的訊息。
- **script 的捲動不受影響**。
- `chain` 是規範新加的值，Chrome 159 認得，Firefox 和 Safari 還沒有。收下，和 `auto` 一樣：兩個只差在回彈，machopo 沒有回彈。

### `scrollbar-width` 和 `scrollbar-color`

`compositor` 的每個捲動容器可以帶一份自己的捲軸樣式，沒寫的不帶（空的指標），用固定的寬度和顏色。

- **`none`**：不畫、滑鼠也點不到，照樣捲得動。
- **`thin`**：閒置 4px，滑鼠移上去 6px（預設是 6 和 10）。
- **顏色**：第一個給把手，第二個給軌道。頁面指定了把手的顏色，就不再加外圍的白邊。軌道和瀏覽器自己的一樣，只在滑鼠移到捲軸上或拖著把手時才畫（「已決定的事項」第 2 條）；`::-webkit-scrollbar-track` 的顏色也一樣。
- **`<textarea>` 和多行的 `<select>`** 替捲軸留 15px。`thin` 留 10px，`none` 不留（Chrome 傳統捲軸的數字）；`overflow-y` 讓它捲不動時也不留。多行的 `<select>` 還照 `::-webkit-scrollbar` 的寬度，`<textarea>` 不照，和 Chrome 一樣。
- `scrollbar-color` 會繼承、可以做動畫；`scrollbar-width` 不會繼承。

這些只在捲軸的樣子改變時送一份新的給 compositor，不用重新排版；只有上面兩種控制項的寬度變了才要。

### `::-webkit-scrollbar`

配到的樣式換算成上一節那份「自己的樣式」，畫在同一條浮動的捲軸上（「已決定的事項」第 1 條）。

| 頁面寫的 | 怎麼用 |
| --- | --- |
| `::-webkit-scrollbar` 的 `display: none`，或寬度（橫的看高度）是 0 | 不畫 |
| `::-webkit-scrollbar` 的 `width`、`height` | 捲軸的粗細，不再展開；最粗 10px，因為它蓋在內容上 |
| `-thumb` 的背景色、`border-radius` | 把手的顏色和圓角 |
| `-thumb` 的 `border`：透明的加 `background-clip`，或和軌道同色的 | 把手往內縮（常見的寫法，讓把手看起來比較細）；邊框自己不畫。透明而沒有 `background-clip` 的不縮，背景本來就鋪到邊框底下 |
| `-thumb:hover`、`-thumb:active` | 滑鼠移上去、按住時的顏色；和平常的一起送給 compositor，不用回 main thread |
| `-track-piece` 的背景色；沒有就用 `-track` 的，再沒有用 `::-webkit-scrollbar` 自己的 | 軌道的顏色。前後兩截不同色時，用把手後面那一截的 |
| 其他部分（按鈕、角落）和其他 property（陰影、漸層、margin） | 不管 |

- **要有一條給整條捲軸的規則**（`::-webkit-scrollbar` 本身，後面什麼 pseudo-class 都不帶，連 `:not()` 也沒有），才換成頁面的；只寫 `-thumb` 或 `::-webkit-scrollbar:vertical` 的規則，照舊是瀏覽器自己的（Chrome 量到的）。
- **換成頁面的之後，沒寫的部分就看不到**：沒有 `-thumb` 規則，或把手是透明的，就沒有把手。Chrome 也這樣。例外是只用漸層、圖片或陰影填滿的把手：這份不讀它們，照樣不畫的話頁面會少一個把手，所以畫瀏覽器自己的。
- **只在頁面有這種規則時才算**：樣式表裡沒有 `::-webkit-scrollbar` 的頁面，一個元素也不多算。
- **規則和元素的其他規則分開比對**。不照 `::selection` 的路走（當作元素的一種，和它的規則一起比對）：`-thumb:hover` 的 `:hover` 是把手的，不是元素的，一起比對的話，滑鼠移到元素上就會重算它。每條規則先算好配哪些情形（直的或橫的、滑鼠在不在上面、按著沒有），元素算完自己的樣式之後，只有使用者捲得動的容器、根元素和 `<body>` 再比對一次，結果換成上一節那份樣式。這一步在 main thread 做，worker 算的元素在寫回時才補。
- **部件後面收哪些 pseudo-class** 照 Chrome：`:hover`、`:active`、`:enabled`、`:disabled`、`:window-inactive` 和捲軸專用的十個（`:vertical`、`:start`、`:no-button`……）；這十個寫在元素上也收，什麼都比對不到。其他的（`:focus`）讓整條規則無效，寫在 `:not()` 裡也是；寫在 `:is()`、`:where()` 裡的只有它自己不算。

### `scrollbar-gutter`

`auto | stable && both-edges?`，照 Chrome 的順序讀回來，沒有作用。

### `overflow-clip-margin`

`<visual-box> || <length>`，可以是負的。

- **有作用的只有** 兩個方向都是 `clip` 的盒子，和有 paint containment（而且不是捲動容器）的盒子。
- **捲動容器（`hidden`、`auto`、`scroll`）不理它**。規範現在寫捲動容器可以往內縮，但 Chrome 159 量到的和 Firefox 的原始碼都沒有做；照它們。
- **只有一個方向是 `clip` 的不理它**，照 Chrome（Firefox 對那個方向有作用）：裁在 padding box，沒有圓角。
- **replaced element**：UA stylesheet 寫 `overflow-clip-margin: content-box`，`paint` 沒有另外寫死。`<img>`、`<video>`、`<canvas>`、`<svg>` 頁面改得動；`<iframe>`、`<embed>`、`<object>` 是 `!important`，改不動。另外兩件原本和 Chrome 不同的，因為同一條裁切線，一起改：
  - `visible` 以外的 `overflow` 對它們都等於 `clip`，不是捲動容器。原本 `<img>` 寫 `overflow: hidden` 時裁在 padding box。
  - `overflow: visible` 時圓角不裁內容，原本會裁。
- **`<fieldset>` 不理它**，有沒有 legend 都一樣，照 Chrome。
- **裁在整數的像素上**，和沒有 margin 時一樣。
- **圓角**從 padding box 的圓角往外擴。小圓角擴得比 margin 少，直角還是直角；圓角佔邊長越多，擴得越接近整個 margin，所以圓擴出去還是圓。這是規範給 `box-shadow` 的 spread 的公式，machopo 原本用的是舊的，沒有最後一項，所以 `box-shadow` 和 `outline` 的大圓角也跟著變。
- **`IntersectionObserver` 的 root**：兩個方向都裁時是裁切線；只裁一個方向時是 border box，原本用 padding box。
- **動畫**：從同一個框量的照長度內插，不同的框一步換。照規範（css-overflow 4）和 Firefox；Chrome 159 一律一步換，WPT 的 `overflow-no-interpolation` 也這樣期望，那幾項標成預期失敗。
- 裁在哪裡由 `layout` 的一個函式算，`paint` 的裁切、hit test、盒子伸到哪裡（捲動範圍）、畫到哪裡（`ink`）和 `IntersectionObserver` 都用它。

### 測試

- **WPT**：`css/css-overscroll-behavior/`、`css/css-scrollbars/` 的解析、繼承和動畫、`css/css-scroll-snap/parsing/` 的 `scroll-margin` 和 `scroll-padding`、`css/cssom-view/` 的 `scrollIntoView-scrollMargin`、`-scrollPadding`、`-scrolling-container`、`css/css-overflow/` 的 `overflow-clip-margin-*` 和 `scrollbar-gutter` 的解析。要捲軸佔空間才會過的沒有加，只有一項過不了的標成預期失敗、寫明原因。
- **單元測試**：太大的 `scroll-padding`、翻頁的距離、每種 `overscroll-behavior` 兩個方向的組合、標準屬性蓋過 `::-webkit-scrollbar`。同一組捲動在 main thread 和 compositor 各跑一次，結果要一樣。
- **捲軸的像素測試**：測試平常不畫捲軸，所以在 `compositor` 直接檢查畫出來的方塊（粗細、顏色、有沒有）。
- **情境**：每一段一個（`scroll-boundaries`、`scrollbar-styles`、`clip-margin`）。`about:demo` 有三塊：固定頁首的目錄和 `contain` 的側邊欄、四種捲軸、調得動的 `overflow-clip-margin`。

### 分階段

1. **`scroll-margin`、`scroll-padding`、`overscroll-behavior`**：影響操作；C5 等的也是前兩個。
2. **捲軸的樣式**：`scrollbar-width`、`scrollbar-color`、`scrollbar-gutter`、`::-webkit-scrollbar`。
3. **`overflow-clip-margin`**。

## 缺點

- **會有頁面和 Chrome 不一樣寬**：頁面自己寫了 `::-webkit-scrollbar` 的寬度時，Chrome 和 Safari 會讓出那個寬度，machopo 不會。照那個寬度算排版的頁面會差幾個像素。Firefox 也有這個問題，對名單上的七個網站改用佔空間的捲軸（`details.md`）。
- **藏得掉捲軸之後，只有滑鼠、沒有滾輪的人捲不動那一塊**。那是頁面的選擇，三家都照做。
- **捲軸的顏色由頁面決定**，可能和背景分不清楚。

## 理由和其他做法

`::-webkit-scrollbar` 有四種做法，比較在 `details.md` 的「`::-webkit-scrollbar` 的四種做法」：

- **A：整套**（Chromium、Safari）。畫面最像，但捲軸要佔空間：`overflow: auto` 要不要捲軸得先排一次才知道，有了捲軸又要重排。
- **B：畫在浮動的捲軸上**（選這個，理由在「已決定的事項」第 1 條）。
- **C：只認「藏起來」**。
- **D：完全不管**（Firefox 對名單外的網站）。

**不做**：每五頁有兩頁以上寫了 `scrollbar-width`，而藏不掉的捲軸和躲在頁首後面的標題，一般人都看得出來。

## 先例

| | Chromium | Firefox | Safari |
| --- | --- | --- | --- |
| `::-webkit-scrollbar` | 整套，佔空間 | 名單外當成不支援；名單上的只看它是不是 0，不畫樣式 | 整套，佔空間 |
| 和標準屬性一起寫 | 標準的贏 | 標準的贏 | 標準的贏 |
| 浮動捲軸的軌道顏色 | 滑鼠移上去才畫；Android 和 ChromeOS 不畫 | 滑鼠移上去才畫 | 交給系統的捲軸 |
| `scrollbar-gutter` 配浮動捲軸 | 沒有作用 | 沒有作用 | 沒有作用 |
| `overscroll-behavior: chain` | 有 | 沒有 | 沒有 |
| `overflow-clip-margin` | 有 | 有 | 有程式，沒有打開 |

讀了哪些檔案、在 Chrome 量了什麼，在 `details.md`。

## 已決定的事項

2027-01-01，使用者決定。

1. **`::-webkit-scrollbar` 畫在浮動的捲軸上**（B）：認得藏起來、粗細、把手和軌道的顏色，不佔排版的空間。理由：讀過的 28 個網站裡，15 個用它藏捲軸，14 個用它改粗細或顏色，B 都做得到；沒有網站改按鈕，整套多出來的部分很少人用。代價：自己寫了寬度的頁面，內容比 Chrome 寬幾個像素；捲軸不動時會淡出，最粗 10px。不選 A（整套，照 Chrome 和 Safari）：捲軸要佔空間，`overflow: auto` 得多排一次，也要改 taffy 的 fork；之後要做，B 的比對那一半可以沿用。不選 C（只認藏起來）：只少一點工作，改過顏色的捲軸就不對。不選 D（不管，照 Firefox）：只用這種寫法藏捲軸的頁面藏不掉。
2. **頁面指定的軌道顏色，滑鼠移到捲軸上才畫**，`scrollbar-color` 和 `::-webkit-scrollbar-track` 都是。理由：桌面上的 Chrome 和 Firefox 的浮動捲軸都這樣，瀏覽器自己的軌道也是這時候出現，只是換成頁面的顏色。代價：平常看不到頁面選的軌道顏色。不選捲軸出現就畫：軌道常是不透明的，每次捲動都會蓋住內容的邊緣。不選都不畫（Chrome 在 Android 和 ChromeOS 上）：滑鼠移上去時還是預設的淡灰色，和頁面的把手不搭。
3. **先做捲動的邊界，再做捲軸的樣式**，照「分階段」。理由：捲動的邊界影響操作（標題被頁首蓋住就讀不到），捲軸的樣式多半只影響外觀；scroll snap 也要用 `scroll-margin` 和 `scroll-padding`。不選捲軸的樣式先做：用到的網頁比較多（`scrollbar-width` 有 45%），但是晚一段做不擋別的工作。

## 之後的可能

- 佔空間的捲軸，連同整套的 `::-webkit-scrollbar` 和有作用的 `scrollbar-gutter`：B 的比對和樣式那一半可以沿用。
- scroll snap：路線圖的 C5。
- `auto` 的捲軸跟著 `color-scheme` 換色。
