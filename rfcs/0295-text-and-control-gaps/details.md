# RFC 0295 的細節

`README.md` 的補充。結論和決定以那邊為準。

## 和 Chrome 並排量的

2027-01-03，macOS，machopo 是 `e9166ab2e` 的 `perf` build，Chrome 是 160.0.8195.19 的 Chrome for Testing，兩邊都是 headless，開同一個本機頁面。

### 收不收

`CSS.supports()`：

| | machopo | Chrome 160 |
| --- | --- | --- |
| `text-align: justify` | 否 | 是 |
| `text-align: match-parent` | 否 | 否（flag 後面） |
| `text-align: -webkit-match-parent`、`-webkit-center` | 否 | 是 |
| `text-align-last: center`、`justify` | 否 | 是 |
| `text-wrap: pretty`、`balance nowrap` | 否 | 是 |
| `line-break: anywhere`、`quotes: auto`、`accent-color: auto`、`field-sizing: content` | 否 | 是 |

Chrome 160 的 `@font-face` 讀回四個 descriptor，`FontFace` 有 `sizeAdjust` 和 `ascentOverride`（另外兩個沒有問）。

`li` 的 UA 樣式：`<ul dir=rtl style="text-align: start"><li dir=ltr>` 的 `text-align`，Chrome 160 讀回 `start`，不是 `right`。160 的 UA stylesheet 已經寫了 `match-parent`，但那個值還在 flag 後面，所以沒有作用；寫成 `-webkit-match-parent` 時是 `right`。

### 每一行的寬度（px）

16px 的 Arial，300px 寬，一句 18 個字的英文：

| | machopo | Chrome |
| --- | --- | --- |
| `text-wrap-style: auto`、`stable` | 285.5、285.5、34.7 | 同左 |
| `balance` | 沒有 | 190.3、201、214.3 |
| `pretty` | 沒有 | 252.6、282.8、70.3 |
| `balance`，同一句用 `<br>` 接兩次 | 沒有 | 190.3、201、214.3，然後 285.5、285.5、34.7：第二段沒有平均 |
| `pretty`，`<br>` 後面是同一句 | 沒有 | 第二段也有作用 |
| `justify` | 沒有 | 300、300、34.7 |
| `justify` 加 `text-align-last: justify` | 沒有 | 300、300、34.7：最後一行只有一個字，沒有可以撐開的地方 |
| `justify`，一句沒有空白的中文 | 沒有 | 300、300、32 |

`balance` 的 7 行的段落沒有作用（超過 6 行）。

### `balance` 的兩種演算法

Chrome 的 `balance`，和在 Chrome 裡用 script 二分找「行數不變的最窄寬度」再照一般的方法排，比斷在哪裡。299 個隨機的英文段落，2 到 6 行，寬 200 到 600px：

- 263 個完全一樣，36 個不同。
- 不同的那 36 個，最長和最短的行差多少，中位數：Chrome 43px，二分 56px。

`pretty` 改了 304 個兩行以上的段落裡的 43 個。文字是隨機的常用字，不是真的文章，所以只看得出大概。

### 日文和中文的斷行

66px 寬，16px 的字，所以一行四個。文字是四個 `あ` 後面接要試的字元，重複兩次。「可」是那個字元可以在行首：

| `lang`、`line-break` | `っ`、`ー` | `・` | `〜` | `…` |
| --- | --- | --- | --- | --- |
| `en`、`ja`：`auto` | 可 | — | — | — |
| `zh`、`zh-Hant`：`auto` | 可 | — | 可 | — |
| `en`：`loose`、`normal` | 可 | — | — | — |
| `ja`、`zh`、`zh-Hant`：`normal` | 可 | — | 可 | — |
| `ja`、`zh`、`zh-Hant`：`loose` | 可 | 可 | 可 | — |
| 全部：`strict` | — | — | — | — |
| 全部：`anywhere` | 可 | 可 | 可 | 可 |
| **machopo 現在**（全部的語言） | — | — | — | — |

machopo 的結果和 Chrome 的 `strict` 一樣：`text` 的 `make_line_segmenter` 用 ICU4X 的預設，它的預設是 `Strict`。韓文（`ko`）用的字型寬度不同，這個頁面看不出來，沒有列。

ICU4X 的 `Normal`、`Loose` 和 ICU 的是不是每個字元都一樣，還沒有比。

### `quotes: auto`

`<q>x<q>y</q></q>` 的寬度，只看得出用的是哪一組：

- 和英文一樣（“” ‘’）：沒有 `lang`、`en`、`de`（寬度一樣，符號不同）、`zh`、`zh-TW`、`sv`（同前）、`ko`、不認得的語言。
- 中文和日文的（「」『』）：`ja`、`zh-Hant`。
- 其他：`fr`、`pl`、`ru`。

`zh-TW` 落到英文的那一組：Chrome 照名字在 ICU 的清單裡找，那裡只有 `zh_Hant_TW`【推論，沒有進去看】。

### `field-sizing`

邊框和 padding 在內的大小（px）：

| | `fixed` | `content` |
| --- | --- | --- |
| `<input value="hi">` | 153×21 | 18.4×21 |
| `<input placeholder="a placeholder">` | 沒有量 | 88.1×21 |
| 空的 `<input>` | 沒有量 | 9×21 |
| `<textarea>`，三行各一個字 | 沒有量 | 14×51 |
| `<textarea>`，寬 100px，九個字 | 沒有量 | 106×81 |
| 空的 `<textarea>` | 沒有量 | 7×21 |
| `<select>`，選中的短、另一個長 | 129×19 | 25.4×19 |
| `<select multiple>`，六個選項 | 13.4×70 | 13.4×104 |

### `accent-color`

白底上的控制項，讀截圖的顏色：

| | 填的顏色 | 勾、圓點 | 沒填滿的那一段 |
| --- | --- | --- | --- |
| 不寫 | `#0075FF` | 白 | `#EFEFEF`，邊 `#B2B2B2` |
| `rebeccapurple` | `#663399` | 白 | 沒有量 |
| `yellow` | `#FFFF00` | `#3B3B3B` | `#3B3B3B`，邊 `#858585` |
| `rgba(255, 0, 0, .5)` | `#FF7F7F`（先疊在白色上） | `#3B3B3B` | 沒有量 |

沒有勾選的勾選框不看 `accent-color`，照舊白底灰邊。系統色：`accent-color: red` 的元素上 `AccentColor` 是紅色、`AccentColorText` 是黑色；沒寫的元素是 `rgb(0, 117, 255)`。

## Chromium 怎麼做

2027-01-03 讀的，`main` 的 `2d5fa96a324b`。路徑都在 `third_party/blink/renderer/` 底下。

| | 在哪 | 做法 |
| --- | --- | --- |
| 最後一行的對齊 | `core/style/computed_style.cc` 的 `GetTextAlign(bool)` | `auto` 時 `justify` 變 `start`，其他照 `text-align` |
| 左右對齊 | `core/layout/inline/justification_utils.cc`、`platform/fonts/shaping/shape_result_spacing.cc` | 數一行有幾個可以撐開的地方，平均分，餘數給最後一個；中日文的字前後都算，前一個已經算過就不重複；bidi 重排之前做；放不下的行和空的行不做 |
| `match-parent` | `core/css/properties/longhands/longhands_custom.cc` | cascade 時換算；根元素是 `start` |
| `balance`、`pretty` | `core/layout/inline/inline_layout_algorithm.cc` 的 `LineBreakStrategy` | 先試 `ScoreLineBreaker`，`balance` 不行再用 `ParagraphLineBreaker` |
| 打分數 | `core/layout/inline/score_line_breaker.cc` | 取自 Android 的 Minikin；分數是剩下的寬度的平方，加上連字號和「最後一行只剩一個字」的懲罰；`pretty` 看段落的最後 4 行，`balance` 最多 6 行；行數變了就放棄 |
| 二分 | `core/layout/inline/paragraph_line_breaker.cc` | 從平均行寬的八成開始找，到 1px 為止；有 `<br>`、float 或放不下的字就不做 |
| `line-break` | `core/layout/inline/line_breaker.cc`、`platform/text/layout_locale.cc` | 轉成 ICU 的 `lb` 關鍵字，接在 `lang` 後面 |
| 引號 | `core/layout/layout_quote.cc`、`platform/text/layout_locale.cc` | 第幾層由 style containment 的樹管；`auto` 問 ICU 的 `ulocdata`，沒有就用英文的 |
| `accent-color` | `core/paint/theme_painter_default.cc` | 和勾的顏色對比不夠時，換成另一個 color scheme 來畫；半透明的先疊在底色上 |
| `field-sizing` | `core/layout/layout_box.cc` 的 `DefaultIntrinsicContentInlineSize` | `ApplyControlFixedSize` 是 false 時不給固定的大小 |
| 字型的度量 | `core/css/font_face.cc`、`platform/fonts/simple_font_data.cc` | `size-adjust` 換掉 `FontDescription` 的大小；override 乘上調過的大小 |

打分數的那一個不適用的情形（那時 `balance` 用二分，`pretty` 照一般的排）：有 tab、`break-spaces`、行數限制、放不下的字、可以斷的地方少於三個。三個字的短標題就是最後一種，所以二分的那一個不是用不到。

## machopo 現在有的

2027-01-03 讀的，`main` 的 `f2ab009a0`。

- **斷行是自己的**，不是 parley：路線圖寫「斷行由 parley 做」，那是舊的。`layout` 的 `inline/break_lines.rs` 照 Blink 的 `LineBreaker` 寫，一次一行，`try_line` 不改狀態；`text` 給可以斷的地方和寬度的表。
- **`text-align`** 有五個值（`TextAlign`），`align_line` 在整個 block 斷完之後一次算每一行的位移，所以知道哪一行是最後一行；`<br>` 結束的行要從 `BreakReason` 看。
- **`RunSpacing::extra_word_spacing`**：每個用它的地方都給 0。
- **`LineBreakRule`** 已經在 shaping 的快取的 key 裡，也能逐字元不同（一段裡混了幾種 `word-break`）。
- **`counters.rs`**：一趟照文件的順序走，沒有人用計數器時不走；`::before`、`::after` 的文字由它產生。
- **元素的語言**已經在 computed style 裡（`-webkit-locale`，`lang` 會設）。
- **`theme.rs`** 的四種狀態的藍色是常數，和勾選框的白色一樣。
- **`@font-face`** 的度量：`FontContext::scaled_metrics` 照字型檔案、大小和 variation 記。
- **內部的樣式**：這幾樣都放得進已經分開配置的那兩塊（`RareInherited` 和不繼承的），沒寫的元素不變大。

## WPT 有多少

2027-01-03 數的檔案，不含 reference；現在過幾個還沒有跑。

| | 檔案 |
| --- | --- |
| `css-text/text-align/` | 114，其中 `text-align-last` 28、`match-parent` 11 |
| `css-text/` 底下名字有 `text-wrap` 的 | 46，大半在 `white-space/` |
| `css-text/line-break/` | 85 |
| `css-text/i18n/` 名字有 `line-break` 的 | 355 |
| `quotes`：`css-content/`、`CSS2/generated-content/` | 43、54 |
| 用到 `field-sizing` 的 | 13 |
| 用到 `accent-color` 的 | 13 |
| `css-fonts/` 用到那四個 descriptor 的 | 21 |
