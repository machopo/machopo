# RFC 0288 的細節：只有名字的 HTML 元素

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

三家瀏覽器的說法是 2026-12-31 從它們的 `main` 讀的原始碼，沒有在真的瀏覽器上跑過；標【照記憶】的沒有查。

## 收合的內容怎麼藏

三家現在都一樣：第二個 slot 在收合時是 `content-visibility: hidden`（Blink 和 WebKit 寫成 inline style，Firefox 寫在 UA 樣式）。以前不是：Chrome 90 的 slot 是 `display: none`，WebKitGTK 2.40 把那個 slot 整個拿掉。

| | A. 做 `content-visibility: hidden` | B. 先用 `display: none` | C. 先做整個 B9 |
| --- | --- | --- | --- |
| script 量收合的內容 | 量得到，和 Chrome 一樣 | 都是 0 | 量得到 |
| `::details-content` 的收合動畫 | 照常見的寫法就有 | 沒有：網頁寫的是 `content-visibility` 的 transition，內容會馬上消失 | 有 |
| `hidden=until-found` | 同一套，順便做完 | 做不了，還是 `display: none` | 同一套 |
| 收合的內容花的排版時間 | 和現在一樣 | 最少，沒有盒子 | 最少，問起才排 |
| 之後 B9 要做的 | 加上「跳過排版」和 `auto` | 換掉，重寫 | 沒有 |
| 要做的 | 一個 property；paint、hit test、focus、選取、`IntersectionObserver` 各看一個狀態 | 幾乎沒有 | 一整份 M3 的 RFC（WPT 240 個檔案） |
| 誰這樣做 | 三家的結果；它們還會跳過排版 | Chrome 以前 | 三家 |

WPT 的 `closed-details-layout-apis.tentative.html` 要求量得到。

## 跳到收合的內容

規範的「ancestor revealing algorithm」（2026-12-31 讀的）：

1. 從目標沿著 flat tree 往上，收集 `hidden=until-found` 的祖先，和目標在它第二個 slot 裡、沒有 `open` 的 `<details>`。
2. 照收集的順序（由內往外）一個一個做。已經不在文件裡就整個停下來。
3. `until-found` 的：屬性已經不是 `until-found` 就停；發 `beforematch`（會 bubble）；再檢查一次在不在文件裡、屬性有沒有變；拿掉 `hidden`。
4. `<details>` 的：已經有 `open` 就停；加上 `open`。

跳到 `#id` 的順序：設 `:target`、跑上面這個、捲過去、focus。

## `<fieldset>` 的排版

| | A. 匿名的內容盒子，有 legend 才做 | B. 不做盒子，在 block 排版裡處理 |
| --- | --- | --- |
| flex 和 grid 的 `<fieldset>` | 內容盒子是 flex 或 grid，legend 在外面，不必特別處理 | 每一種排版都要知道 legend |
| 捲動的 `<fieldset>` | 內容盒子捲，legend 不動 | 整個一起捲 |
| 和規範 | 一樣 | 結果大多一樣，做法不同 |
| 動到的 | 新的 `fieldset.rs`，taffy 的 fork 不改 | taffy 的 fork 的 block、flex、grid |
| 誰這樣做 | Blink、Firefox（Blink 沒有 legend 時也做盒子） | WebKit |

規範要內容盒子從 `<fieldset>` 拿的 property：`align-content`、`align-items`、`border-radius`、`flex-direction`、`flex-wrap`、`gap`、`grid-auto-*`、`grid-template-*`、`justify-content`、`justify-items`、`overflow`、`padding-*`、`text-overflow`、`unicode-bidi`，和分欄、欄線的（machopo 沒有）。

**和 Chrome 不同的兩處，照規範**（2026-12-31 看過三家的程式、wpt.fyi 的結果，也用 Chrome 160 和 Firefox 量過；Firefox 和 WPT 都照規範，Chrome 沒過那幾個測試）：

| | 規範、Firefox、machopo | Chrome |
| --- | --- | --- |
| legend 的 `margin-top` | 算：legend 往下移，邊框跟著它的中線走 | 不算 |
| legend 的水平位置 | 照自己的 `margin` 和 `justify-self`；`align` 屬性是 `justify-self` | 照 `text-align`，繼承來的也算；`align` 屬性兩個都設 |

沒有 legend 時不做內容盒子，看得出來的只有一種情形：`display: flex` 或 `grid`、有 `min-height`、內容比它矮時，`justify-content: center` 這類在 Chrome 沒有作用（`min-height` 不會撐高它的內容盒子），machopo 和一般的 flex 一樣置中。Firefox 和 Safari 也是置中；WPT 的 `fieldset-as-container-justify-center.tentative.html` 照 Chrome，所以過不了。

legend 的 margin box 比邊框高時，內容從 margin box 之後開始；比邊框矮時，legend 的 border box 在邊框正中央，margin 放不下才往旁邊讓（Firefox 的 `nsFieldSetFrame::Reflow`）。

**照 Chrome 量的**：

- `aspect-ratio` 定的高度例外，不照 Chrome：規範說不能比內容矮（除非有 `min-height` 或會捲動），Chrome 的 `<fieldset>` 沒有做到。
- 有 `height` 時，legend 超出邊框的部分從內容的高度裡扣；至少留 legend 和邊框、padding 的高度。`min-height` 不會撐高內容盒子（Firefox 會）；`max-height` 放不下時，內容照剩下的高度再排一次，百分比也照它算。
- legend 裡的絕對定位元素照 `<fieldset>` 的 padding box 放；其他內容的照內容盒子放，`top: 0` 在 legend 下面。
- baseline 是內容的，不是 legend 的：`inline-block` 是最後一行，`inline-flex`、`inline-grid` 是第一行，內容沒有字時是下緣。

**捲動**（照 Chrome 160 量的）：

- 內容盒子拿 `overflow`、圓角和 `scroll-behavior`；捲到哪裡仍記在元素上，所以 `scrollTop`、滾輪、鍵盤、`scrollIntoView()`、scroll anchor 和 `sticky` 都照元素找，再換成那個盒子（`BoxFragment::scroller`、`scroll_element`；Blink 的 `GetLayoutBoxForScrolling`）。
- `scrollWidth`、`scrollHeight` 是內容盒子的，`clientWidth`、`clientHeight` 是整個 `<fieldset>` 的 padding box。在 legend 或邊框上滾，捲的是外層。
- 在外層的排版裡 `<fieldset>` 仍是捲動容器：flex 項目可以縮得比內容小。
- 在一行裡的 baseline 仍是內容的，不是下緣。
- `background-attachment: local` 的背景畫在邊框那個盒子，不跟著捲。
- 內容裡 `sticky` 的元素只在內容盒子裡動，不會蓋到 legend 旁邊，`<fieldset>` 自己不捲時也是。
- 不照 Chrome：`text-overflow` 也給內容盒子。規範的清單有它，Firefox 照做；Chrome 沒有，看不到省略號。

沒有 legend 的捲動 `<fieldset>` 和一般的盒子一樣，這兩處和 Chrome 不同：`inline-block` 的 baseline 是下緣（Chrome 和 Firefox 是內容的），`local` 的背景跟著捲。

**邊框斷開的矩形**：左右是 legend 的 border box，上下從邊框的外緣到 legend 的 margin box 的下緣和邊框內緣中比較低的（規範）。`position: relative` 移動 legend 時，斷開的地方不跟著動（規範的「static position」，兩家都是）。

**點擊**：邊框外面、標題旁邊那一條也點得到 `<fieldset>`，圓角照整個盒子算（Chrome；Firefox 只算邊框以內）。

## `<progress>` 和 `<meter>`

- **`<progress>` 的原生樣子**（`native_theme_base.cc` 的 `PaintProgressBar`）：和 range 的軌道同一套比例，粗細是高度乘上軌道和把手的粗細比，也就是一半；先畫圓角的底（最多 40 個 device pixel），再畫值（裁在底的圓角裡，長度捨去到整個 device pixel，不到 2 個的畫 2 個），最後畫邊框。
- **不知道進度的**（`theme_painter_default.cc`、`layout_progress.cc`）：色塊是長度的五分之一，前半輪由左到右、後半輪由右到左。
- **`<meter>` 的原生樣子**：`ThemePainter` 什麼都不畫，UA 樣式用 `:-internal-shadow-host-has-non-auto-appearance` 換顏色：好的 `#107c10`、中間的 `#ffb900`、差的 `#d83b01`，底 `#efefef`，圓角 20px。machopo 用同樣的內部 pseudo-class，只在 UA 樣式裡認得。
- **`<meter>` 的區間**：看 `optimum` 在 `low` 以下、`high` 以上還是中間。在中間時，值超出 `low` 到 `high` 的是中間的顏色，不會是差的。

| | `<progress>` 的 pseudo-element | `<meter>` 的 |
| --- | --- | --- |
| Blink | `::-webkit-progress-inner-element`、`-bar`、`-value` | `::-webkit-meter-inner-element`、`-bar`、三種值 |
| WebKit | 一樣 | 一樣 |
| Firefox | `::-moz-progress-bar` | `::-moz-meter-bar` 和三個 pseudo-class |

網頁多半 `-webkit-` 和 `-moz-` 各寫一條【照記憶】，所以要有 `-webkit-` 的那幾層。

## 失敗的圖片

| | A. shadow tree | B. 生成的內容 | C. 圖片的盒子自己畫 |
| --- | --- | --- | --- |
| 字會換行 | 會，在自己的一塊裡 | 會，和旁邊的文字接在一起 | 不會，放不下就不畫 |
| 圖示 | 有字時也有 | 有字時沒有（Firefox） | 有 |
| 指定大小的灰框 | 同一棵樹換樣式 | 另外一條路：回到圖片的盒子 | 本來就是 |
| 要做的 | `ua_shadow.rs` 多一種樹，`<img>` 失敗時不再是 replaced | `::before` 的路多一種來源，還要另外畫灰框 | paint 自己排字：字型、方向、對齊各寫一次 |
| 誰這樣做 | Blink | Firefox | WebKit |

A 的樹（`html_image_fallback_helper.cc`）：一個 `<span>` 包住 16×16 的圖示（靠左浮動）和裝字的 `<span>`。`README.md` 那張表的每一列都是改這三個元素的樣式，規則在 `TreatImageAsReplaced`、`ImageRepresentsNothing`、`ImageSmallerThanAltImage`。灰框是 1px 的 `silver` 加 1px 的 padding。

載入中的圖片 Blink 也不建這棵樹，所以載入中不變。

machopo 的樹少一層：一個 `<div>` 裡面是圖示和字，因為裝字的那一層沒有自己的樣式。那幾條規則 Blink 用程式改樣式，machopo 寫在 UA stylesheet 裡，用兩個只有它能用的 pseudo-class（`:-internal-image-is-sized`、`:-internal-image-is-broken`）問 host 的情形，和 `<progress>` 的原生樣子同一套。

和 Chrome 160、Firefox 162 比過約 140 種情形（2026-12-31），刻意不照 Chrome 的：

- **改了屬性之後**：Chrome 有幾種改法會留著舊的樣子（清空 `alt` 還是 16×16；有寬高、後來才加 `alt` 的還是灰框），machopo 一律和直接這樣寫的一樣。
- **灰框的大小**：寬或高是百分比、照比例算的時候，Chrome 的灰框比盒子小；machopo 的和盒子一樣大。
- **很扁的圖**：`width=1000 height=60` 縮成 200px 寬，圖片會是 12px 高。Chrome 撐到 20px 放圖示，machopo 維持 12px、裁掉圖示，和 Firefox、規範一樣（規範說這時候它還是 replaced）。試過照 Chrome 設最小的高度：它會順著比例把寬度也撐到 333px。
- **從來沒有 `src`、有指定大小的**：Chrome 畫一圈很淡的外框，machopo 不畫。

## 做之前的 WPT

2026-12-31，`main` 的 `07a146e60`，Linux，`test.py wpt --all`。「過的」是每個子測試都過的檔案。

| 目錄 | 檔案：過的／全部 | 子測試：過的／全部 |
| --- | --- | --- |
| `html/semantics/interactive-elements/the-details-element` | 10／19 | 5／42 |
| `html/semantics/interactive-elements/the-summary-element` | 2／7 | 30／50 |
| `html/rendering/the-details-element` | 19／34 | 8／13 |
| `html/editing/the-hidden-attribute` | 12／25 | 21／47 |
| `html/rendering/non-replaced-elements/the-fieldset-and-legend-elements` | 49／85 | 149／300 |
| `html/semantics/forms/the-fieldset-element`、`the-legend-element` | 13／13 | 32／32 |
| `html/semantics/forms/the-progress-element` | 5／5 | 19／19 |
| `html/semantics/forms/the-meter-element` | 3／7 | 62／62 |
| `html/rendering/widgets`（整個） | 66／86 | 416／695 |
| `html/rendering/replaced-elements/images` | 7／9 | 27／27 |

- `the-progress-element` 全過，只表示屬性對：沒有測試比對 `<progress>` 的樣子。失敗圖片的 `alt` 也只有零星幾個測試。這兩樣靠自己的測試（`progress.md` 的「驗收」）。
- `widgets` 沒過的大多不是這份的：`field-sizing`（C9）、`switch`、日期的欄位。
- 做完還是不會過的：text fragment 的 3 個、`command` 的 1 個、`display: ruby` 的 3 個，和直排、分欄的。
