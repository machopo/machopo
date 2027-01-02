# RFC 0278 的路線圖：要開哪些 RFC、誰先誰後

這份放「還缺的功能要切成哪些 RFC、順序、相依和規模」。為什麼這樣切、路線圖層級的選項在 `README.md`；每一項的使用率、現況和 WPT 的檔數在 `details.md`，這裡不重複。

**狀態**：2026-12-28 確認（`README.md` 的已決定的事項第 1 到 4 條），2026-12-30 把 C2 拆成 C2、C9、C10（第 3 條）。

## 要開的 RFC

代號只在這份 RFC 裡用，編號建立時再取：C 是 CSS，H 是 HTML 元素，G 是 SVG，D 是 DOM 和載入，B 是大的排版和動畫，R 是少見的。規模以 renderer 拆 process 那份（RFC 0004）為 1：S 是 0.25 以下，S–M 約 0.4，M 約 0.5，M–L 約 0.75，L 約 1。合計約 24：M1 約 4.1，M2 約 6.4，M3 約 7.2，M4 約 6.1。

每一段裡照先後排（`README.md` 已決定的事項第 2 條）。

### M1：常見的網站不會壞、第一眼是對的

| 代號 | RFC | 範圍 | 規模 | 依賴 | 主要動到 |
| --- | --- | --- | --- | --- | --- |
| D1：[RFC 0279](../0279-resource-timing/README.md)，做完 2026-12-29 | Resource Timing | 子資源的 `PerformanceResourceTiming`（window 和 worker）、`clearResourceTimings()`、`setResourceTimingBufferSize()` 和 buffer 滿的事件、`Timing-Allow-Origin`、`Server-Timing`、`PerformanceObserver` 的 `resource` | M | — | `net`、`protocol`、`renderer`、`dom_api` |
| D2：[RFC 0281](../0281-permissions-clipboard-and-small-apis/README.md)，做完 2026-12-29 | 權限、剪貼簿和常被直接呼叫的小 API | `navigator.permissions.query()`、`Notification.permission`（一律拒絕，不顯示通知）、`navigator.clipboard` 的文字、`navigator.storage.estimate()`、`checkVisibility()`、`caretPositionFromPoint()`、ARIA 屬性的 reflection | S–M | — | `dom_api`、`browser`、`protocol` |
| C1：[RFC 0280](../0280-css-paint-gaps/README.md)，做完 2026-12-29 | 繪圖的小件 | `background-clip: text` 和它的 `-webkit-` 別名、`conic-gradient()`、`border-image` 畫出來、`list-style-image`、`content: url()` 和替代文字、`image-rendering`、`text-decoration-skip-ink`、`-webkit-text-stroke`、`background-attachment: fixed` | M | — | `css`、`computed_style`、`paint`、`raster` |
| C2：[RFC 0285](../0285-css-value-gaps/README.md)，做完 2026-12-30 | 值的小件 | `env()`、`will-change`（containing block、stacking context 和 `@supports`）、`grid` shorthand、`safe`／`unsafe`、`float: inline-start`、只要收下的（`touch-action`、`print-color-adjust`） | S–M | — | `css`、`computed_style`、`style_resolver`、`layout` |
| C8：[RFC 0283](../0283-css-import/README.md)，做完 2026-12-30 | `@import` | 載入（擋住 render、循環、重複的只抓一次）、`layer()`、`supports()`、media 條件、`scope()`、`CSSImportRule`；CSP 和 CORS 照 `<link>` 的 | S–M | — | `css`、`style`、`dom`、`dom_api`、`renderer` |
| C3：[RFC 0284](../0284-css-masking-and-blending/README.md)，做完 2026-12-31 | `mask` 和混色 | `mask` 的全部 longhand（圖片、漸層、`mask-composite`、`mask-mode`）、`mask-border` 不做；`mix-blend-mode`、`background-blend-mode`、和 `isolation` 接起來 | M | — | `css`、`paint`、`compositor`、`viz`、`raster`、`protocol` |
| H1：[RFC 0288](../0288-elements-in-name-only/README.md)，做完 2026-12-31 | 只有名字的 HTML 元素 | `<details>` 和 `<summary>`（`HTMLDetailsElement`、`name` 的互斥、`toggle`、`::details-content`）、`<fieldset>` 和 `<legend>` 的排版、`<progress>` 和 `<meter>` 的外觀、圖片的 `alt` 和破圖的圖示、`hidden=until-found` | M | — | `dom`、`dom_api`、`style`、`layout`、`paint` |
| C4：[RFC 0291](../0291-scrollbar-styles-and-scroll-boundaries/README.md)，做完 2027-01-01 | 捲軸和捲動的邊界 | `scrollbar-width`、`scrollbar-color`、`scrollbar-gutter`、`::-webkit-scrollbar`、`overscroll-behavior`、`scroll-margin`、`scroll-padding`、`overflow-clip-margin` | S–M | — | `css`、`layout`、`paint`、`compositor` |
| C9：[RFC 0295](../0295-text-and-control-gaps/README.md)，草稿 2027-01-03 | 文字和控制項的小件 | `text-wrap-style`、`text-align: justify`、`text-align-last`、`text-align: match-parent`、`line-break`、`quotes` 和 `open-quote`、`field-sizing`、`accent-color`、字型的 `size-adjust` 和度量的 override | M | — | `css`、`computed_style`、`style_resolver`、`layout`、`text`、`paint` |

### M2：表單、捲動、SVG 和載入補完

| 代號 | RFC | 範圍 | 規模 | 依賴 | 主要動到 |
| --- | --- | --- | --- | --- | --- |
| H2 | `<input type=file>` | 系統的選檔案視窗、`FileList`、`files`、`multiple`、`accept`、檔案變成 `File`（Browser 讀、renderer 拿到 blob）、送出表單時的檔案、`::file-selector-button`、CDP 和 WebDriver 給檔案 | M | — | `shell`、`browser`、`protocol`、`blob_storage`、`dom`、`dom_api` |
| C5 | scroll snap | `scroll-snap-type`、`-align`、`-stop`，滾輪、拖捲軸、鍵盤和 script 捲完之後停在哪裡，內容變動後重新對齊，`scrollsnapchange` 要不要做再定 | M | C4 的 `scroll-margin`、`scroll-padding` | `css`、`layout`、`compositor`、`renderer` |
| D6 | `scheduler` 和 Web Locks | `scheduler.postTask()`、`yield()`、`TaskController`；`navigator.locks`（同一個 origin 的分頁和 worker 之間，Browser 仲裁） | S–M | — | `dom_api`、`renderer`、`browser`、`protocol` |
| D5 | Trusted Types | `trustedTypes.createPolicy()` 和三種型別、每個注入點的檢查、CSP 的 `require-trusted-types-for` 和 `trusted-types`、違規的報告 | M | — | `dom_api`、`dom_api_macros`、`dom_js`、`site` |
| G1 | SVG 的內容 | `<image>`、`foreignObject`、marker、pattern、`paint-order`、`vector-effect`、文字的 baseline 和 `textLength` | M | — | `layout`、`paint`、`css` |
| G2 | SVG 的 `mask` 和 `<filter>` | `<mask>`、`<filter>` 和常用的 primitive，CSS 的 `mask: url()`、`filter: url()` | M | C3 | `paint`、`raster`、`viz`、`protocol` |
| C6 | 有盒子的 inline 元素 | 非 atomic 的 inline 元素的 `opacity`、`filter`、`backdrop-filter`、`mix-blend-mode`、`clip-path`、`z-index`、當絕對定位的 containing block、`box-decoration-break` | M | C3 | `layout`、`paint`、`compositor` |
| C7 | 進場、退場和動畫的補完 | `@starting-style`、`display` 和 `overlay` 的離散過渡、`animation-composition` 和 `composite`、`interpolate-size`、`calc-size()` | M | — | `css`、`animation`、`style_resolver`、`dom` |
| C10 | `zoom` | `zoom` 和 `Element.currentCSSZoom`，每一個長度，和 script 讀寫的尺寸（`getBoundingClientRect()`、`offsetWidth`……） | M | — | `css`、`computed_style`、`style_resolver`、`layout`、`dom_api` |
| D3 | 提早載入 | `rel=preload`、`preconnect`、`dns-prefetch`、`prefetch`，`Link` header，`fetchpriority`，preload scanner | M | — | `dom`、`dom_api`、`renderer`、`net`、`protocol` |
| D4 | 頁面速度的量測 | paint timing、LCP、Event Timing 和 `interactionId`、layout-shift、long task、element timing | M | D1 的 timeline | `renderer`、`compositor`、`paint`、`dom_api` |
| H3 | 日期、時間、顏色和 `<datalist>` | value sanitization、`valueAsDate`、欄位的分段編輯、日期和顏色的選單、`<datalist>` 的建議、range 的刻度 | M–L | — | `dom`、`dom_api`、`browser`、`shell`、`ui`、`paint` |
| H4 | `beforeunload` | 分派、`returnValue`、離開前的對話框，關分頁和導覽兩條路，子 frame 的 | S | RFC 0276 的對話框進 `main` | `dom`、`renderer`、`browser`、`protocol`、`shell` |

### M3：大的排版和動畫

| 代號 | RFC | 範圍 | 規模 | 依賴 | 主要動到 |
| --- | --- | --- | --- | --- | --- |
| B9 | `content-visibility` | `auto`、`hidden`、`contain-intrinsic-size` 的 `auto`、`contentvisibilityautostatechange`；跳過看不到的內容的 style、layout 和 paint | M | — | `layout`、`style_resolver`、`paint`、`dom` |
| B7 | anchor positioning | `anchor-name`、`position-anchor`、`anchor()`、`anchor-size()`、`position-area`、`position-try` 和 `@position-try`、`position-visibility`，跟著捲動 | M–L | — | `css`、`computed_style`、`layout`、`compositor` |
| B8 | 捲動驅動的動畫 | `scroll()`、`view()`、`scroll-timeline`、`view-timeline`、`timeline-scope`、`animation-range`、`ScrollTimeline`、`ViewTimeline` | M–L | C7 的 `animation-composition` | `animation`、`css`、`dom_api`、`renderer`、`compositor` |
| B5 | View Transitions：同一份文件 | `document.startViewTransition()`、`view-transition-name`、`::view-transition-*`、舊畫面的截圖和新畫面的即時內容 | L | C3（UA 樣式用 `mix-blend-mode`） | `dom`、`style`、`paint`、`compositor`、`viz`、`protocol` |
| B6 | View Transitions：跨文件 | `@view-transition`、`pagereveal`、`pageswap`、換頁時留住舊畫面，只限同源 | S–M | B5 | `browser`、`renderer`、`protocol`、`viz` |
| B1 | 直排的底座 | `writing-mode`、`text-orientation`，block 和 inline layout 改用邏輯座標，直排的 shaping 和字形、捲動、選取、hit test | L | — | `layout`、`text`、`paint`、`css` |
| B2 | 直排的其他 layout | flex、grid、table、表單控制項、絕對定位和 sticky、`text-combine-upright`、直的 range | M–L | B1 | `layout`、taffy 的 fork、`dom_api` |
| B3 | 分段和多欄 | layout 的 break token、`columns`、`column-*`、`column-fill`、`column-span`、欄線 | L | B1（同一批檔案） | `layout`、`paint`、`css` |
| B4 | 分段的控制 | `break-before`、`-after`、`-inside`、`orphans`、`widows`、舊的 `page-break-*`，flex、grid、table 裡的分段，`box-decoration-break` 在分段上的 | M | B3 | `layout`、`paint` |
| B10 | subgrid | `grid-template-columns` 和 `-rows` 的 `subgrid`、線的名稱、gap 的差 | M | — | taffy 的 fork、`layout`、`css` |
| B11 | 會動的元素自己一層 | 寫了 `will-change` 的、正在跑 `transform` 和 `opacity` 動畫的元素先畫好放在一旁，移動時不用重畫；合併不重疊的 layer；縮放時沿用畫好的內容 | M–L【看法，還沒細看】 | C2（`will-change` 的值），等 [RFC 0282](../0282-tiles-on-the-gpu/README.md) 進 `main` | `paint`、`renderer`、`compositor` |

### M4：少見的，碰到需要的網站才開

不排先後，也不算路線圖完成的條件（`README.md` 已決定的事項第 1 條）。

| 代號 | RFC | 範圍 | 規模 |
| --- | --- | --- | --- |
| R1 | 其他的 pseudo-element 和 selector | `::first-letter`、`::first-line`、`::part()` 和 `exportparts`、`:host-context()`、`::highlight()` 和 Custom Highlight API | M |
| R2 | 形狀和路徑 | `shape-outside`、`shape-margin`、`offset-path` 這組 motion path、`clip-path: shape()` | M |
| R3 | CSS Typed OM | `computedStyleMap()`、`attributeStyleMap`、`CSS.px()` 這些 | M |
| R4 | ruby 和東亞文字 | `<ruby>` 的排版、`ruby-position`、`text-emphasis`、`initial-letter` | S–M |
| R5 | MathML | MathML Core 的排版和 `MathMLElement` | M–L |
| R6 | 舊的嵌入元素 | `<object>`、`<embed>` 顯示 HTML 和圖片、image map、`<marquee>` | S–M |
| R7 | 拖放 | `DragEvent`、`DataTransfer` 的檔案和型別、從系統拖進來、拖曳的圖 | M–L |
| R8 | `ElementInternals` | `attachInternals()`、form-associated custom element、`:state()`、customized built-in 不做 | S–M |
| R9 | `execCommand` | `document.execCommand()`、`queryCommand*`、`designMode`，接上現有的 `contenteditable` | M–L |
| R10：[RFC 0289](../0289-xpath/README.md)，做完 2027-01-01 | XPath | `document.evaluate()`、`XPathResult`，DevTools 和 WebDriver 的 XPath 搜尋 | S–M |
| R11 | Navigation API | `navigation`、`NavigateEvent.intercept()`、`NavigationHistoryEntry` | M |
| R12 | `@counter-style` | 自訂的 counter style、`symbols()`、預先定義的 CJK 等 | S |

### 每一份開始時要定的（先記下來）

- **D1**：定好了，在 [RFC 0279](../0279-resource-timing/README.md) 的「已決定的事項」。
- **D2**：定好了，在 [RFC 0281](../0281-permissions-clipboard-and-small-apis/README.md) 的「已決定的事項」。
- **C1**：做完了，選了什麼在 [RFC 0280](../0280-css-paint-gaps/README.md) 的「已決定的事項」：漸層字在 raster 裡用字當遮罩，`skip-ink` 的斷開在 paint 算。
- **C2**：定好了，在 [RFC 0285](../0285-css-value-gaps/README.md) 的「已決定的事項」。
- **C9**：在 [RFC 0295](../0295-text-and-control-gaps/README.md) 裡定。斷行已經是 machopo 自己的，試排一行不改狀態，所以 `balance` 和 `pretty` 直接接在它上面；`accent-color` 照 Chrome 用在勾選框、圓鈕、滑桿和進度條。`text-align: justify` 也放進去（2027-01-03）：寫草稿時才發現它從來沒有做過。
- **C10**：`zoom` 影響每一個長度，在 computed style 套還是 layout 套；script 讀到的尺寸是放大之前還是之後的。
- **C3**：做完了，誰畫、Viz 怎麼混在 [RFC 0284](../0284-css-masking-and-blending/README.md) 的「已決定的事項」。
- **C8**：做完了，誰擁有匯入的 sheet 在 [RFC 0283](../0283-css-import/README.md) 的「已決定的事項」。
- **H1**：做完了，在 [RFC 0288](../0288-elements-in-name-only/README.md) 的「已決定的事項」。
- **C4**：定好了，在 [RFC 0291](../0291-scrollbar-styles-and-scroll-boundaries/README.md) 的「已決定的事項」：`::-webkit-scrollbar` 畫在浮動的捲軸上，不佔空間。和 `scrollbar-width` 同時寫時標準的贏（2027-01-01 看三家的原始碼、在 Chrome 量過）。
- **H2**：
  - renderer 不能說「我要讀這個路徑」：路徑只在 Browser，renderer 拿到的是 Browser 登記過的 blob。
  - 檔案在選了之後改過怎麼辦（規範要讀取失敗）；很大的檔案不先讀進記憶體。
  - 三個平台的視窗怎麼開：Linux 走 portal。
- **C5**：停在哪裡由 compositor 算還是 main thread 算；和 scroll anchoring、`scrollIntoView` 的先後。
- **D6**：`postTask` 的三種優先順序怎麼接 renderer 現有的 task 排程；鎖的數量和名字的長度要有上限。
- **D5**：檢查放在宣告表的參數型別上（一個地方擋住所有的注入點），還是每個 API 自己查；`eval` 的那條接現有的 CSP callback。
- **G1**：`foreignObject` 裡是一般的 CSS 盒子：box tree 怎麼從 SVG 接回去，座標、hit test 和 `getBoundingClientRect` 跟著走。
- **G2**：filter 在 CPU 的 raster 還是 Viz 做；鏈很長、尺寸很大時的上限。
- **C6**：最大的問題是 inline 元素要不要有自己的盒子（Blink 有），還是 paint 時照 fragment 收集起來。換行成好幾段時，一組效果蓋全部的段。
- **C7**：`@starting-style` 要「之前沒有 style」的那一刻，和增量的 style 計算怎麼接；`display: none` 的元素過渡完才拿掉盒子。
- **D3**：preload 的東西放在哪個快取，沒有被用到時要警告；preload scanner 跑在哪個 thread、看多遠；`fetchpriority` 對應到 `net` 的什麼（HTTP/2 和 HTTP/3 的優先順序）。
- **D4**：LCP 和 paint timing 要「畫面真的顯示」的時間，從 Viz 回到 renderer 的路已經有多少；沒有人觀察時不能有成本。
- **H3**：選單畫在頁面裡（自己的 HTML，Chromium 的做法【照記憶】）還是用 `<select>` 現在的那一套 UI；日期的格式照哪個語言。
- **H4**：renderer 沒有回答時等多久；沒有使用者互動過的頁面不問；導覽是別的 renderer 要求的時，誰問誰。
- **B9**：「離畫面多近」由誰判斷（和 `IntersectionObserver` 共用）；頁面內搜尋、focus、錨點要能讓它顯示出來。
- **B7**：anchor 和定位的元素要按順序排版，跨 containing block 的先後怎麼保證；捲動時是 compositor 跟還是重新排版。
- **B8**：timeline 在 main thread 算還是 compositor 算；CSS 的動畫現在在 main thread 算，每次捲動都要多一次 style。
- **B5**：舊畫面的截圖放在哪個 process（Viz 裡留一份 texture）、大小的上限；`view-transition-name` 的元素各自一層；過場時頁面停多久。
- **B6**：舊文件的畫面交給新文件時，只限同源，且 renderer 換了也要成立。
- **B1**：taffy 只認橫的軸：在外面轉座標，還是 fork 裡加；`layout` 的 `logical.rs` 已經有型別，哪些演算法還沒有用它。直排的字形由誰轉（`text` 的 shaping 有沒有直排的 metrics）。
- **B2**：flex 和 grid 走 taffy 的，軸怎麼換；表單控制項的外觀在直排時跟著轉多少。
- **B3**：現在只有行有斷點的記號，block 沒有：每種 layout 都要能「從這裡接著排」。Blink 是整個 layout 重寫（LayoutNG）才做到的，machopo 要先做 block 和 inline 的原型。之後的列印也用它。
- **B4**：flex、grid 由 taffy 排，在裡面分段要改 fork 還是整個 item 不分。
- **B10**：taffy 沒有 subgrid，要在 fork 裡加還是等上游；fork 要盡量小。
- **B11**：RFC 0282 做完「只重畫 tile 裡有變的部分」之後，先量移動時重畫要花多少，再決定值不值得做；動畫要不要也在 compositor 上跑（現在 JS 一忙就停住，Chrome 的 `transform` 和 `opacity` 不會）；很多元素寫了 `will-change` 時，記憶體怎麼限制；合併不重疊的 layer 時拿整段內容的外框比（Chromium），還是一個一個圖元比（Firefox）：前者對一般網站有用（Stripe 22 → 14 層），對畫布前後的文字幾乎沒用（[RFC 0290](../0290-canvas-on-the-gpu/README.md) 的 `details.md`「頁面被切成很多層」）。

## 里程碑

| 里程碑 | 做完之後 | 要的 RFC | 達成 |
| --- | --- | --- | --- |
| M1 | 常見的網站不會因為少一個 API 就停住，漸層的字、遮罩、混色、捲軸的樣式、收合的區塊看起來是對的 | D1、D2、C1、C2、C3、C4、C8、C9、H1 | — |
| M2 | 網頁的表單都填得完（檔案、日期），輪播會停在定位，SVG 的圖示和插圖完整，載入會照頁面的提示提早 | H2、H3、H4、C5、C6、C7、C10、G1、G2、D3、D4、D5、D6 | — |
| M3 | 直排、多欄、過場、貼著元素的浮層、跟著捲動的動畫都照作者寫的顯示，會動的元素移動時不用重畫 | B1 到 B11 | — |
| M4 | 沒有達成的條件，做一份算一份 | R1 到 R12 | — |

## 相依和可以同時做的

M1 和 M2 分三條線，箭頭是建議的先後，不是每一個都互相依賴：

```
CSS 線   C1 ─► C2 ─► C8 ─► C3 ─► C4 ─► C9 ─► C5 ─► C6 ─► C7 ─► C10
HTML 線  H1 ─► H2 ─► G1 ─► G2 ─► H3 ─► H4
DOM 線   D1 ─► D2 ─► D6 ─► D5 ─► D3 ─► D4
```

M3 在 C6 之後開始：

```
B9 ─► B7 ─► B8
B5 ─► B6
B1 ─► B2 ─► B3 ─► B4
B10
B11
```

- **三條線可以同時做**，也可以交給不同的機器：CSS 線動 `css`、`computed_style`、`style_resolver`、`paint`；HTML 線動 `dom`、`dom_api` 的元素和 `layout` 的 SVG；DOM 線動 `net`、`protocol`、`dom_api` 的 API。
- **一條線裡一次一份**：CSS 線的每一份都改同樣的幾個檔案。
- **真的相依的**：
  - C3 最多人用：G2 用它的遮罩，C6 和 B5 用它的 `mix-blend-mode`。它 2026-12-31 做完了，這三份不用再等它。
  - C5 用 C4 的 `scroll-margin`、`scroll-padding`；B8 用 C7 的 `animation-composition`；D4 接 D1 的 timeline。
  - H4 等對話框（RFC 0276）。
  - B1 和 B3 都改每一種 layout，不能同時做。先 B1：分段的斷點記在 block 方向上，先有邏輯座標就不用寫兩次。
  - C6 在 B1 之前：兩份都改 inline layout，C6 決定 inline 元素有沒有盒子，B1 要照它寫。
- B10 不等別人，但和 B2、B4 都可能改 taffy 的 fork，要錯開。
- B11 等 RFC 0282 進 `main`（兩份都改 `compositor` 留 tile 的那一段，layer 對齊的格子也跟著 tile 的大小），不用等 M3 的其他幾份。

## 每個里程碑之後還沒有的

寫給之後更新 `docs/limitations.md` 的人：

- **M1 之後**：選不了檔案、日期欄位沒有選單；scroll snap 和 `zoom` 還沒有；inline 元素上的 `opacity` 等還是沒有作用；SVG 的 `<image>`、`foreignObject`、`<filter>` 還不畫。
- **M2 之後**：沒有直排、多欄、View Transitions、anchor positioning、捲動驅動的動畫、`content-visibility`、subgrid；會動的元素每個畫面重畫。
- **M3 之後**：M4 的那 12 項；分段做了但沒有列印。
