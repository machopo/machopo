# RFC 0278：HTML、CSS 和 DOM 還缺的功能的路線圖

- 開始日期：2026-12-28
- 狀態：👍 已接受：2026-12-28（已決定的事項第 1 到 4 條）
- 路線圖：`roadmap.md`
- 細節：`details.md`

## 摘要

JavaScript 語言本身跟著 V8，已經是完整的；HTML、CSS 和 DOM API 還缺一批網站常用的功能。這份是路線圖，不直接實作：把盤點到的缺口切成 45 份 RFC、排先後、估規模，每一份開始時再各自決定設計。分四個里程碑：(1) 常見的網站不會壞、第一眼是對的（9 份）；(2) 表單、捲動、SVG 和載入補完（13 份）；(3) 大的排版和動畫：直排、多欄和分段、View Transitions、anchor positioning 這些（10 份）；(4) 少見的，碰到需要的網站才做，不算路線圖完成的條件（12 份，已決定的事項第 1 條）。規模以 renderer 拆 process 那份為 1：要做完的前三個里程碑 32 份、約 18，第四個約 6。

先後照三件事排：會讓網站壞掉的先做，再來是用得多又看得出來的，最後才是要改排版底座的。第一份是 Resource Timing：GitHub 因為少了 `performance.clearResourceTimings`，點資料夾不會動。

## 動機

現況（`details.md` 的「缺口和使用率」）：

- **有網站因此不能用**：GitHub 的 script 呼叫 `performance.clearResourceTimings()`，machopo 沒有，丟出 `TypeError` 之後導覽就停了。同一類的還有 `navigator.permissions`、`scheduler.yield()`、Web Locks、Trusted Types 的 `createPolicy`：頁面沒有先檢查就用時，後面的 script 都不跑。
- **常見的 CSS 沒有作用**：在 10% 以上的網頁的樣式表裡出現的 property 有 271 個，machopo 缺 24 個；5% 以上的 337 個裡缺 55 個。看得出來的有 `mask`、`mix-blend-mode`、`background-clip: text`、scroll snap、捲軸的樣式、`env()`。
- **有些元素只有名字**：`<details>` 收不起來，`<progress>`、`<meter>` 什麼都不畫，`<input type=file>` 選不了檔案，日期欄位沒有選單，載入失敗的圖片不顯示 `alt`。
- **大的排版模式還沒有**：直排（`writing-mode`）、多欄、View Transitions、anchor positioning、捲動驅動的動畫、`content-visibility`、subgrid。

WPT 的全量量測（2026-12-27）是 38,106／69,208 個檔（55.1%），`css/` 是 57.1%、`html/` 是 69.4%；各目錄的數字在 `details.md` 的「WPT」。

目標：

1. 一般的內容網站和網頁應用打開時，不會因為少了一個 HTML、CSS 或 DOM 的功能而壞掉，或一眼看出不對。
2. 三家（Chromium、Firefox、WebKit）都有、使用率在 5% 以上的功能都做，或寫明為什麼不做。
3. 每一份都審得完、可以單獨 merge，動不同地方的可以分給別的機器。

**不在範圍內**（已決定的事項第 3 條）：

- 自成一套的 API：Service Worker、WebGL（[RFC 0277](../0277-webgl/README.md)）、WebGPU、Web Audio、WebRTC、WebVTT 字幕、Web Notification 的顯示、WebAuthn。
- 列印（`@page`、`window.print()`）和無障礙的輸出（accessibility tree）：各要平台的整合。
- 瀏覽器自己的功能：下載、頁面內搜尋、網址列的搜尋、右鍵選單、設定。
- 觸控、手寫筆的輸入，和跟著它的 `TouchEvent`、`touch-action` 的行為。
- 已經有、只是和 Chrome 有小差別的（`docs/limitations.md` 裡大部分的條目）：不成一份 RFC 的，碰到時修。

要解決的 `docs/limitations.md` 裡的限制（做完的那一份照這裡刪或改；代號見 `roadmap.md`）：

- 「Style」：
  - `<fieldset>` 沒有 UA 的邊框和 `<legend>` 的排版：H1。
  - `background-clip` 沒有 `text`、沒有 `conic-gradient()`：C1；`grid` shorthand、`safe`／`unsafe`、`env()`：C2；subgrid：B10。
  - `overflow-clip-margin`：C4。沒有 `@import`：C8。沒有 `@starting-style`、`animation-composition`、`interpolate-size`：C7。沒有 scroll-driven animation：B8。
  - pseudo-element 只有那幾個：`::file-selector-button` 是 H2，其他的是 R1。CSS Typed OM：R3。
  - 「白名單裡沒有、別條也沒有寫到的」：多欄和分段是 B3、B4，`writing-mode` 和 `text-orientation` 是 B1，anchor positioning 是 B7，scroll snap 是 C5，`overscroll-behavior` 是 C4，`background-blend-mode` 是 C3，`shape-outside` 和 motion path 是 R2，`initial-letter` 是 R4，`text-box` 不在這份裡，其他的是 C2、C9 和 C10。
- 「Layout」：
  - 「Inline 元素不會變成 stacking context」和相關的幾條（containing block、`z-index`）：C6。
  - `content` 沒有 quote、`url()`、替代文字，`list-style-image` 只收 `none`：C1、C9。
  - SVG 還不畫的（`<image>`、`foreignObject`、marker、pattern、`mask`、`<filter>`）：G1、G2。
  - `text-wrap-style`、`text-align` 的 `match-parent`：C9。沒有 writing mode 的那幾條：B1、B2。`content-visibility`：B9。`@counter-style`：R12。ruby：R4。
- 「圖片」：破圖的圖示和 `alt`：H1；image map：R6。
- 「Paint 和 raster」：`text-decoration-skip-ink`、`-webkit-text-stroke`：C1；`text-emphasis`：R4。
- 「Compositor、layer 和 input」：`will-change` 和動畫不讓元素成為 layer、不合併不重疊的 layer、縮放時每個畫面重新 raster：B11。
- 「Parser 和載入」：沒有 Trusted Types：D5；沒有 preload scanner：D3。
- 「Bindings 和 DOM API」：「沒有的 API」那一條裡，`Notification`、`checkVisibility()`、`caretPositionFromPoint()`、ARIA 的 reflection 是 D2，Web Locks 和 `scheduler` 是 D6，`startViewTransition()` 是 B5，XPath 是 R10，其他的不在這份裡；沒有 Resource Timing：D1；`<details>`、`<object>`、`<embed>`、`<marquee>` 是 `HTMLElement`：H1、R6；`<input>` 的檔案、日期、顏色：H2、H3；`relList` 只認得兩種：D3；沒有 `ElementInternals`：R8；`::part()`：R1；`execCommand`、`designMode`：R9。
- 「事件」：`beforeunload` 從來不分派：H4；沒有拖放：R7。「捲動」的文字編輯那一條：沒有非同步的 `navigator.clipboard` 是 D2。「網路」的 cookie 那一條：沒有通用的 `navigator.permissions` 是 D2。

盤點時找到限制文件漏寫和過期的幾處，已經改了（`details.md` 的「限制文件改了什麼」）。

## 設計概要

做完前兩個里程碑之後，從網頁作者的角度：

```html
<link rel="preconnect" href="https://cdn.example">
<style>
  @import url("theme.css") layer(theme);
  .title  { background: linear-gradient(90deg, red, blue); background-clip: text; color: transparent }
  .avatar { mask-image: url(#round); mix-blend-mode: multiply }
  .strip  { overflow-x: auto; scroll-snap-type: x mandatory; scrollbar-width: none }
  .bar    { padding-bottom: calc(12px + env(safe-area-inset-bottom, 0px)) }
</style>
<details><summary>更多</summary>…</details>
<input type="file" multiple> <input type="date">
<script>
  performance.clearResourceTimings();
  const status = await navigator.permissions.query({ name: "geolocation" });
  await scheduler.yield();
</script>
```

- 標題的字是漸層的，頭像照遮罩裁、和底下混色，橫向的列表停在每一張卡片上，也沒有捲軸。
- `<details>` 點了會開合；選檔案開系統的視窗；日期欄位有選單。
- script 裡的這幾個呼叫都有結果，不會丟例外。

里程碑 3 之後，直排的書、報紙式的多欄、頁面之間的過場、貼著按鈕的選單、跟著捲動的動畫也照作者寫的顯示。

## 詳細設計

路線圖層級的設計只有範圍、切法和順序；每一份自己的設計在它開始時定（`roadmap.md` 的「每一份開始時要定的（先記下來）」）。

### 順序怎麼排的

已決定的事項第 2 條：

1. **會壞的**：少了就丟例外、後面的 script 不跑，或使用者做不完一件事。
2. **用得多又看得出來的**：使用率照 Chrome 的公開統計（`details.md` 的「使用率怎麼看」）。只有樣式表裡寫了、看不出差別的往後排：`will-change` 有 43%，但它只是提示；`touch-action` 有 48%，但桌面的滑鼠用不到。這種和同一份裡別的一起做，先讓它解析、`@supports` 回答得對。
3. **大的排版最後，要改底座的排在一起**：直排和分段都要改每一種 layout，`mask` 和 SVG 的 `mask` 用同一種 effect；先做共用的那一份。

### 每個里程碑怎麼驗

- **M1**：在 GitHub 點資料夾會動（情境測試用自己的頁面重現同一個呼叫）；各份對應的 WPT 目錄（`details.md` 的「WPT」）；`about:demo` 加上看得到的項目。
- **M2**：同上，加上真的網站的表單：選檔案送出、日期欄位、離開沒存的頁面會問。
- **M3**：`css-writing-modes/`、`css-multicol/`、`css-break/`、`css-view-transitions/`、`css-anchor-position/`、`scroll-animations/`。每一份開始前先量現在過多少，做完寫下差多少。
- **M4**：不設達成的條件，做一份算一份（已決定的事項第 1 條）。
- 每份 RFC：mutation test；動到 `protocol` 的跑 `sanity.py boundary`；動到 paint 或 compositor 熱路徑的跑 raster 的量測。

### 測試

路線圖本身沒有程式。每份子 RFC 的測試照上面。

### 分階段

路線圖本身：

0. 盤點（2026-12-28，`details.md`）。
1. 定路線圖層級的事：M4、順序、和 WebGL 怎麼排（已決定的事項第 1、2、4 條，2026-12-28）。
2. 確認切法（第 3 條，2026-12-28）。
3. 照 `roadmap.md` 一份一份開 RFC，代號換成編號和連結、做完寫上日期，里程碑寫上達成的日期。每個里程碑達成時重看一次使用率和 `docs/limitations.md`，還沒做的可以重排。M1 到 M3 都達成，這份就完成；那時還沒開的 R 記進「之後的可能」。

## 缺點

- **量大**：M1 到 M3 就有 32 份、約 18。M3 一段約 7，中間看得到的進展比較慢。
- **CSS 線擠在同一個地方**：C 開頭的每一份都改 `css` 的 `properties.rs`、`computed_style` 和 `style_resolver`，同時做兩份會一直衝突，所以這條線一次只做一份。
- **使用率只是近似**：它量的是 Chrome 上「樣式表裡有這個 property」或「script 碰過這個 API」，不是「少了它網站會壞」。真的壞在哪裡還是要靠打開網站看。
- **小件的合成一份**：C1、C2、C9、D2 各裝了好幾樣不相干的東西，審的時候要一樣一樣看；好處是不用為每一樣開一份。
- **底座晚做，前面的要回頭改**：C5、C6、H1 會先照橫排寫，B1 做直排時要再碰一次。

## 理由和其他做法

- **不做路線圖，碰到再做**：適合修單一網站；但看不出全貌，也排不出哪些可以同時做，直排、分段這種沒有單一網站在催的會一直往後。
- **照 WPT 的失敗數排**：分數漲得最快，但失敗最多的目錄不是網站最常用的（拖放 942 個檔，使用率約 0.1%；`editing/` 幾乎都是 `execCommand`）。
- **先做大的排版**：直排和分段要改每一種 layout，越晚做要回頭改的越多。不選的理由：直排的使用率是 6% 左右、多欄 7%，前兩個里程碑的功能影響的網站多得多；而且 `layout` 已經有邏輯座標的型別（`logical.rs`），新寫的可以直接用，回頭改的範圍有限。
- **切得更粗**（約 25 份）或**更細**（一個 property 一份）：粗的一份審不完，細的光是開 RFC 和收尾就花掉一半。現在的切法讓每一份大多是 S–M 到 M。

完整的盤點和每一項的數字在 `details.md`。

## 先例

- [RFC 0012](../0012-speedometer/README.md)：為了跑完 Speedometer 而排的路線圖，把缺的功能分成 DOM、CSS、雜項三條線，在三台機器上同時做。這份照它分線的做法。
- [RFC 0237](../0237-csp-and-web-security-roadmap/README.md)、[RFC 0258](../0258-media-roadmap/README.md)：路線圖加子 RFC 的寫法，和「每一份開始時要定的」先記下來。
- Interop（各家瀏覽器每年一起挑要補齊的功能）：也是照使用率和開發者的需求挑，不照 WPT 的失敗數【照記憶，沒有查】。

## 已決定的事項

2026-12-28，使用者決定。

1. **少見的那 12 份（M4）碰到才做**：留在路線圖裡，不排順序，也不算路線圖完成的條件；遇到需要的網站時才開那一份。理由：盤點已經做了，留著以後不用重查；它們的使用率大多在 4% 以下，不該擋著路線圖收尾。不選整段拿掉：之後碰到時要重新盤點。不選和前面三段一樣排進去做完：多約 6 的規模，換到的網站很少。
2. **順序：會壞的 → 用得多又看得出來的 → 大的排版**，就是 `roadmap.md` 現在的順序，第一份是 D1（Resource Timing）。理由：最快讓常見的網站能用；直排和多欄的使用率是 6% 到 7%，前兩個里程碑的功能影響的網站多得多。代價是 C5、C6、H1 先照橫排寫，B1 做直排時要再碰一次；`layout` 已經有邏輯座標的型別，新寫的直接用，回頭改的範圍有限。不選先做大的排版：約 3.3 的規模做完之前，常見的網站照樣壞。不選照 WPT 的失敗數：失敗最多的目錄不是網站最常用的。
3. **切法：`roadmap.md` 的 45 份；「不在範圍內」照「動機」列的那幾類**（2026-12-28 定的是 42 份，2026-12-30 把 C2 拆成三份，又加了 B11）。理由：每一份大多是 S–M 到 M，審得完，也不用再改相依。
   - **C2 拆成 C2（值）、C9（文字和控制項）、C10（`zoom`）**：原本一份裝了十幾樣，2026-12-28 比過拆成「值」和「文字和大小」兩份，沒有拆。重看之後，`zoom` 和其他的不是同一種工作：它影響每一個長度和 script 讀的尺寸，要先決定在哪裡套；其他的大多各自獨立，放在一起就要等它的設計。`zoom` 也不急，值不等於 1 的只有 2.9%，所以排到 M2 的 CSS 線最後。代價是多兩份 RFC。不選只把 `zoom` 拿出來：剩下的還是十幾樣一起審。
   - **加了 B11（會動的元素自己一層）**：寫 C2 的草稿時發現 `will-change` 有兩半，對排版和疊放的影響是規範要求的，留在 C2；自己一層只是加速，工作也大得多，2026-12-30 決定另開一份（[RFC 0285](../0285-css-value-gaps/README.md) 的「已決定的事項」第 2 條）。
   - 不選把相近的併起來（C1 和 C2、D2 和 D6、B3 和 B4、G1 和 G2，少 4 份）：併完的每一份更大。
4. **和 WebGL（[RFC 0277](../0277-webgl/README.md)）同時做**：會碰同一批檔案（`compositor`、`viz`、`protocol`）的 C3、G2、B5 等它進 `main` 之後再開，其他的先開始。理由：M1 的 8 份裡只有 C3 和它改同一塊，其他的不用等。等的時候 CSS 線先做 C4、C5；WebGL 拖得久的話，C6 也要等，因為它用 C3 的 `mix-blend-mode`。不選 WebGL 整份先做完：會讓網站壞掉的那幾份要一直等。不選這份的 M1 先做完：用到 WebGL 的頁面要多等 8 份。WebGL 在 2026-12-30 進了 `main`；同一天使用者決定 C3 改等 [RFC 0282](../0282-tiles-on-the-gpu/README.md)，理由在 `roadmap.md` 的「相依和可以同時做的」。

## 待決定

無。每一份開始時才定的，列在 `roadmap.md` 的「每一份開始時要定的（先記下來）」。

## 之後的可能

- 「不在範圍內」的那幾類，各自要一份 RFC 或一份路線圖（Service Worker、列印、無障礙）。
- CSS 比較新、只有 Chromium 有或三家還沒到齊的：`corner-shape`、masonry、`if()`、`sibling-index()`、`scroll-state()` 查詢、`::scroll-button()`、可以自訂樣式的 `<select>`。
- 完整的字典斷字（`hyphens: auto`）、`font-variant-emoji`、合成的 small caps。
- Sanitizer API、`Element.moveBefore()`、Invoker Commands、`popover="hint"`、CloseWatcher、URLPattern、EditContext。
