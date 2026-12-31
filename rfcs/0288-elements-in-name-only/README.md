# RFC 0288：只有名字的 HTML 元素：`<details>`、`<fieldset>`、`<progress>`、`<meter>` 和圖片的替代文字

- 開始日期：2026-12-31
- 狀態：✅ 已完成：2026-12-31
- 細節：`details.md`

[RFC 0278](../0278-html-css-dom-roadmap/README.md) 路線圖的 H1。

## 摘要

這幾個元素 machopo 原本只認得名字，沒有它們該有的樣子和行為：`<details>` 收不起來，`<fieldset>` 沒有框，`<progress>` 和 `<meter>` 是空的，圖片載入失敗時什麼都不顯示。這份把它們補齊，`hidden=until-found` 一起做，因為它和收合的 `<details>` 用同一套藏內容的辦法。除了 `<fieldset>` 要一種新的排版，其他都用已經有的「瀏覽器自己放在元素裡的 shadow tree」。

## 動機

做之前的樣子：

- **`<details>`**：用在 6.5% 的網頁（常見問答、選單、說明）。內容一直攤開，點標題沒有反應，鍵盤也走不到標題。
- **`<fieldset>`**：表單的分組沒有框，`<legend>` 是框裡的一行字，不在邊框上。
- **`<progress>`、`<meter>`**：1.8% 和 0.2%。沒有大小、什麼都不畫，看不到進度。
- **載入失敗的圖片**：不佔位置，`alt` 的字也不顯示，使用者不知道那裡少了東西。圖片做的連結看不到，也點不到。
- **`hidden=until-found`**：和一般的 `hidden` 一樣，指到裡面的連結（`#id`）跳不過去。

目標：

1. 這些元素的樣子、大小和操作（滑鼠、鍵盤、script）和 Chrome 一樣。
2. 網頁給它們寫的樣式有用：`::details-content`、`::-webkit-progress-bar` 和 `::-webkit-progress-value`、`::-webkit-meter-*`、`legend` 的對齊。
3. 沒有用到的頁面不變慢。

**不在範圍內**：

- **`content-visibility: auto`**（捲到才排版）：路線圖的 B9。這份只做 `hidden` 和 `visible`，`@supports (content-visibility: auto)` 照舊是不支援。
- **在頁面裡尋找**：machopo 還沒有這個功能。`hidden=until-found` 在這裡只有「跳到 `#id`」會打開它；之後做尋找時接上同一個函式。
- **`appearance: base`** 和它的 `::slider-track`、`::slider-fill`，用 `command` 屬性開關 `<details>`：Chrome 都還關在旗標後面。
- **text fragment**（`#:~:text=…`）：machopo 沒有。之後做的話，跳到收合的內容也走同一個函式。
- **macOS 自己的控制項外觀**：machopo 在三個平台都畫 Chrome 在 Windows 和 Linux 上的樣子，`<progress>` 和 `<meter>` 照舊。
- **分欄的 `<fieldset>`**（`column-count` 等）：等 machopo 有分欄。

解決的 `docs/limitations.md` 裡的限制：

- property 白名單那一條：「`<fieldset>` 沒有 UA 的邊框」。
- 載入中和載入失敗的圖片那一條的「載入失敗」，和生成內容那一條的「`<img>` 的 `content` 的圖失敗時沒有破圖的圖示」。
- `checkVisibility()` 那一條：收合的 `<details>`。
- 「machopo 沒有行為的 HTML 元素」那一條的 `<details>`。
- global attribute 那一條的 `hidden`。
- 表單控制項那一條的 `<progress>` 和 `<meter>`。
- focus 那一條：第一個 `<summary>` 不能 focus。

## 設計概要

```html
<details name="faq" open>          <!-- 同名的一次只開一個 -->
  <summary>怎麼退貨？</summary>     <!-- 點它、或 focus 之後按 Enter、空白鍵，收合或打開 -->
  <p>……</p>
</details>

<style>                             /* 打開時的動畫，現在常見的寫法 */
  details::details-content { opacity: 0; transition: opacity .3s, content-visibility .3s allow-discrete }
  details[open]::details-content { opacity: 1 }
</style>

<fieldset><legend>寄送地址</legend>……</fieldset>   <!-- 字落在上邊框的中間，邊框在那裡斷開 -->

<progress max="100" value="40"></progress>      <!-- 有進度 -->
<progress></progress>                           <!-- 不知道進度：一段色塊來回跑 -->
<meter min="0" max="10" low="3" high="7" optimum="9" value="2"></meter>   <!-- 紅色 -->

<img src="gone.png" alt="店面的照片">            <!-- 破圖的圖示加上這段字 -->
<div hidden="until-found" id="faq-3">……</div>   <!-- 點 <a href="#faq-3"> 會打開它、捲過去 -->
```

- 收合的 `<details>` 裡的東西看不到、點不到、Tab 走不到，但 script 照樣量得到大小（`getBoundingClientRect()`），和 Chrome 一樣。自己寫展開動畫的網頁靠這個。
- 連結指到收合的內容裡面時，外面每一層 `<details>` 都會打開，再捲過去。
- 打開和收合會發出 `toggle` 事件；同一輪裡開了又關，只發一次。

## 詳細設計

各項逐條和 Chrome 對照的表在 `details.md`。

### `<details>` 和 `<summary>`

- **shadow tree**（`dom` 的 `ua_shadow.rs`，多一種 `Tree`；分配在 `details.rs`）：兩個 slot。第一個 `<summary>` 子元素進第一個，其他的進第二個，照它是什麼分，`slot` 屬性不算（WebKit 的 `DetailsSlotAssignment`）。規範和 Blink 是手動分配，每次子節點進出都要整份重設；照種類分可以用一般的具名 slot 那一套，只重算有變的，結果一樣。沒有 `<summary>` 時，第一個 slot 顯示預設的標題「Details」；字從 [RFC 0286](../0286-localization/README.md) 的翻譯拿（`l10n` 的 `page`），用告訴網頁的語言，用詞和 Chrome 的一樣。第二個 slot 的 shadow pseudo id 是 `details-content`，網頁用 `::details-content` 寫它的樣式。
- **箭頭**：UA 樣式把第一個 `<summary>` 變成 `list-item`，標記是 `disclosure-closed` 或 `disclosure-open`。這兩個標記原本就有，但畫的是 fallback 字型的字，這份改成圖形（「已決定的事項」的 3）：符號是一個自己的盒子，走 `list-style-image` 的圖那條路，和一行文字一樣高，裡面的形狀照字型的大小算；`content` 的 `counter()` 是這兩個三角形時也一樣，圓點和方塊在那裡維持是字，照 Blink。UA 樣式認它用內部的 pseudo-class（`:-internal-details-summary`），不照三家寫 `summary:first-of-type`：那一條會讓每一頁的兄弟節點進出都多重算 style。
- **`HTMLDetailsElement`**：`open`、`name`。`open` 改變時排一個 `toggle` 的 task；已經有一個在等就改它的新狀態，舊狀態留第一個的。
- **`name`**：打開一個時，同一棵樹裡同名的另一個打開的就關掉（規範保證最多一個）。插入文件或改 `name` 時，如果已經有同名的開著，關掉的是自己。
- **`<summary>`**：只有 `<details>` 的第一個才有行為。點它、focus 時按 Enter 或空白鍵會切換；點在它裡面的互動內容（連結、按鈕、`<label>`、有 `usemap` 的圖片……）上不算，照 WebKit 和 Firefox；Blink 只看表單控制項，WPT 的 `interactive-content.html` 要的是前者。能 focus，`tabIndex` 是 0。

### 藏住內容：`content-visibility: hidden`

多一個 CSS property `content-visibility`，值只收 `visible` 和 `hidden`。`hidden` 的盒子自己照畫（背景、邊框），它的內容：

- 照常排版，但不影響外面：盒子有 size、layout、paint、style 四種 containment，machopo 已經有這些；沒有內容時的大小照 `contain-intrinsic-size`。
- 不畫、點不到、不能 focus、選不到，對 `IntersectionObserver` 是不相交，`checkVisibility()` 回 `false`。
- `loading=lazy` 的圖不下載。

「內容不畫」不另外記狀態，看的是那個盒子自己的 style（`ComputedStyle::skips_contents()`）。paint、hit test、游標、`IntersectionObserver` 從上往下走 fragment，走到這樣的盒子就不進去，裡面的東西不用知道自己藏著；從一個元素問起的（focus、`checkVisibility()`、`ResizeObserver`）才往上找一次祖先，照 flat tree。草稿原本寫的是建 fragment 時由上往下帶一個標記，做的時候改掉：那樣每開關一次 `<details>`，裡面每個盒子的 fragment 都要重建，現在只有外面那個盒子變。

Chrome 連排版也跳過，等 script 問起才做；machopo 現在每次都會排那些內容，這份不變快也不變慢。跳過排版是 B9 的事，那時候 `auto` 也需要它。

捲到藏著的元素（`scrollIntoView()`、`#id`）不會動，照 Chrome；`<details>` 和 `hidden=until-found` 是先打開才捲（下一節）。

動畫照規範：在 `hidden` 和 `visible` 之間變化時，中途都算 `visible`。

### 跳到收合的內容，和 `hidden=until-found`

- UA 樣式：`[hidden=until-found i]` 從 `display: none` 換成 `content-visibility: hidden`。`<embed>` 兩種 `hidden` 都是 0×0 的 inline，照規範。
- 跳到 `#id` 時，`dom_api` 的 `reveal.rs` 先跑規範的「ancestor revealing algorithm」：從目標往上找，收合的 `<details>` 加上 `open`，`hidden=until-found` 先發 `beforematch` 再拿掉屬性。先收集好整串再一個一個做；事件的 script 可能改掉文件，所以每一步前後都重新檢查。然後才捲過去。

### `<fieldset>` 和 `<legend>`

三家的做法在 `details.md` 的「`<fieldset>` 的排版」。

- **盒子**：有 rendered legend（第一個沒有浮動、不是絕對定位的 `<legend>` 子元素）時，`<fieldset>` 的盒子有兩個子盒子：legend，和一個匿名的內容盒子，裝其他全部。內容盒子拿走 `padding`、`display` 的內部種類（flex、grid）、對齊、`gap` 和 `overflow`；要帶的 property 照規範的清單。沒有 rendered legend 時不多做盒子，就是一般的 block formatting context，加上 `min-inline-size: min-content`。重設樣式把 `legend` 設成 `float: left` 的網頁（Bootstrap）走這條路。
- **排版**：新的 `layout` 的 `fieldset.rs`，照 `table.rs` 的做法：對 taffy 是一個葉子，裡面自己排。先排 legend（寬度是 fit-content，除非有指定），上方保留的空間是上邊框和 legend 的 margin box 中比較高的，內容盒子從那之後開始。legend 的 border box 對齊邊框的中線；水平位置照 `justify-self`、`align` 屬性、`margin`（和 Chrome 不同，理由和量到的細節在 `details.md`）。全部用 `logical.rs` 的邏輯座標，之後有直排時不用重寫。
- **畫**：fragment 多記兩個數：邊框往下移多少（legend 比邊框高的那一半），和邊框在哪一段斷開。背景、陰影和圓角照移過的框畫，邊框畫的時候裁掉斷開的那個矩形。點擊測試不變，照整個盒子（Chrome）。
- **UA 樣式**：`border: 2px groove ThreeDFace`、`min-inline-size: min-content`、`legend[align]`。

### `<progress>` 和 `<meter>`

- **shadow tree**：照 Blink 和 WebKit 的，三層 `<div>`（`-inner-element`、`-bar`、`-value`），值的寬度是 inline style 的百分比。`<meter>` 的值那一層照區間換 pseudo id（`optimum`、`suboptimum`、`even-less-good`），顏色由 UA 樣式給。`css` 已經認得這些名字，只是現在沒有元素對得上。
- **原生的樣子**：`EffectiveAppearance` 已經有 `ProgressBar` 和 `Meter`，只是沒有人畫。`<progress>` 由 `paint` 的 `theme.rs` 畫，形狀和顏色照 Chrome 的 `NativeThemeBase::PaintProgressBar`；`<meter>` 沒有自己的畫法，是 shadow tree 的 CSS。網頁設了 `appearance: none`、背景或邊框時，都改成照 CSS 畫。
- **不知道進度的 `<progress>`**：照 Chrome，每 125 ms 走一步，2.5 秒一輪。計時器和閃爍的游標同一種（`task_queue.rs` 的 internal task），只有盒子在畫面裡、分頁看得到時才跑，只重畫那一個盒子；再看到時直接在時間該到的那一步。Chrome 不看盒子在不在畫面裡，machopo 不為看不到的東西叫醒頁面。

### 載入失敗的圖片

- 圖片失敗、或根本沒有 `src` 但有字可以顯示時，`<img>` 有一棵 shadow tree：16×16 的破圖圖示，和替代的字（`alt`；沒有這個屬性時是 `title`）。圖片換成載得到的，這棵樹就不用了，回到原本的 replaced 盒子。
- 它在一行字裡是自己的一塊（和 `inline-block` 一樣），照 Chrome：字在這一塊裡面換行，太長時整塊到下一行，不和旁邊的字接在一起。規範和 Firefox 是真的行內文字，會接在一起。
- 什麼時候有什麼，照 Chrome：

| 情形 | 顯示 |
| --- | --- |
| `alt` 有字 | 圖示加字，大小照內容；指定的寬和高不算（quirks 模式照下一列） |
| `alt` 沒有字，指定了大小（寬和高，或其中一個加上比例；quirks 模式一個就夠，另一個和它一樣） | 那個大小的灰框，裡面是圖示，超出的裁掉；比 18px 小的只留位置 |
| 沒有 `alt`，有 `src`，沒有指定大小 | 只有圖示，有 `title` 時加上它的字 |
| `alt=""`，或沒有 `src` 又沒有 `alt`，沒有指定大小 | 什麼都沒有 |

- 載入中不變：不佔位置（有指定大小的照指定的）。
- `<input type=image>` 不做：machopo 還沒有載入它的圖（`docs/limitations.md`），也就沒有失敗。等它會載入時接上同一棵樹。
- 圖示自己畫（幾個 path），不拿 Chrome 的圖檔。

### 測試

- **WPT**：這幾個元素的目錄都在清單裡，沒過的逐個寫了原因（做之前的結果在 `details.md`）。
- **單元測試**：slot 的分配、`toggle` 的合併、`name` 的互斥在插入、改名、移除時；`<meter>` 的區間；ancestor revealing 中途被 script 改掉文件。
- **`layout`**：`<fieldset>` 的 legend 比邊框高和矮、各種對齊、flex 和 grid、固定高度、從沒有 legend 變成有。增量排版照舊和從頭排的比對。
- **快取**：`open`、`value`、圖片的狀態改變時重畫；收合的內容改變時不多畫。
- **情境和 `about:demo`**：滑鼠和鍵盤開關、同名的互斥、連結跳進收合的內容、進度條；和 Chrome for Testing 比畫面。
- **mutation test** 照 `docs/testing.md`。

### 分階段

1. **`<details>`**：元素、`<summary>`、`content-visibility: hidden`、`hidden=until-found`、跳到收合的內容；三角形和清單的符號畫成圖形。
2. **`<fieldset>`**：排版和畫。
3. **`<progress>` 和 `<meter>`**。
4. **載入失敗的圖片**。

照使用率排；四段互不相依，每一段做完都能單獨用。

## 缺點

- `layout` 多一種自己排的盒子（`<fieldset>`），之後改排版共用的部分時要多顧一個。
- `content-visibility` 只有一半：`hidden` 有、`auto` 沒有。用 `@supports (content-visibility: hidden)` 判斷整個功能的網頁會誤會，不過常見的寫法是問 `auto`。
- 收合的內容照樣花時間排版。內容很多的 `<details>` 打開得快，但頁面載入時比 Chrome 多做事，直到 B9。

## 理由和其他做法

每一題選了什麼、為什麼在「已決定的事項」，三家瀏覽器的做法在 `details.md`。不做的話，這些元素不只是少了裝飾：收合的內容全部攤開會把版面撐壞，表單和進度看不出來。

## 先例

- **shadow tree**：`<details>` 照規範，三家一樣。`<progress>`、`<meter>` 照 Blink 和 WebKit；Firefox 只有一個 pseudo-element（`::-moz-progress-bar`）。
- **`<fieldset>`**：匿名的內容盒子照規範，Blink 和 Firefox 一樣；WebKit 沒有這個盒子。
- **載入失敗的圖片**：Blink 用 shadow tree；Firefox 用生成的內容，有字時不畫圖示；WebKit 由圖片的盒子自己畫一行字，放不下就不畫。
- **不照做的**：Chrome 收合的內容不排版（B9 才做）；破圖的圖示不是 Chrome 的那一張。

## 已決定的事項

1. **一份 RFC，分成「分階段」的四段**（2026-12-31）。不把 `<fieldset>` 拆成另一份：四段互不相依，拆開只多一份文件，其他平台也要多驗證一輪。
2. **收合的內容用 `content-visibility: hidden` 藏**（2026-12-31），三家現在都這樣。不用 `display: none`：script 量到的都是 0，網頁寫的收合動畫不會動，`hidden=until-found` 做不了，之後還要拆掉重做（Chrome 90 是這樣，後來換掉了）。不先做整個 B9：那是一份 M3 的 RFC，`<details>` 要等它。和三家的差別是這份不跳過收合內容的排版，B9 在上面加。
3. **`<summary>` 的三角形，和清單的圓點、圓圈、方塊，都畫成圖形**（2026-12-31），大小和位置照字型的大小算（Blink）。原本是從 fallback 的字型拿的字：三角形比 Chrome 小很多，那一行會變高，`rtl` 時方向也不對。五種一起換，因為它們走同一條路。不附一個只有這幾個符號的小字型（Firefox）：多一個字型檔要做、要維護，方向還是得另外處理。不維持現在的字：每一個 `<details>` 看起來都和 Chrome 不一樣。
4. **`<fieldset>` 有標題時，標題以外的內容裝進一個匿名的內容盒子**（2026-12-31），照規範，Blink 和 Firefox 一樣。內容是 flex、grid 時不必特別處理，內容捲動時標題留在邊框上，也不用改 taffy 的 fork。不在 block、flex、grid 的排版裡各自把標題挑出來（WebKit）：三種排版都要改，標題會跟著內容捲走（WebKitGTK 上試過）。沒有標題時不做這個盒子，和 Blink 不同：它跟一般的區塊沒有差別（看得出來的只有一種情形，見 `details.md`）。
5. **載入失敗的圖片用 shadow tree 顯示圖示和 `alt`**（2026-12-31），照 Blink。字在圖片自己的那一塊裡換行，灰框是同一棵樹換樣式，和 `<progress>`、`<details>` 用同一套機制。不用生成的內容（Firefox）：有字時沒有圖示，指定了大小的灰框要另外畫一套。不由圖片的盒子自己畫字（WebKit）：字不會換行，放不下就整段不畫，字型、方向、對齊都要再寫一次。決定時寫的是「像一般的文字一樣換行」；量過之後才知道 Chrome 的是自己的一塊，不和旁邊的字接在一起，照 Chrome。比較在 `details.md` 的「失敗的圖片」。

## 待決定

沒有了。

## 之後的可能

- B9：`content-visibility: auto`，連帶讓收合的內容不排版。
- 在頁面裡尋找：找到收合的內容時，用同一個函式打開它。
- `<select>` 的 `appearance: base-select`（B8）也靠 UA 的 shadow tree 和 pseudo-element。
