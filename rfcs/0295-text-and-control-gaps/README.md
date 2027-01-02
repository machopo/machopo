# RFC 0295：文字和控制項的小件：左右對齊、`text-wrap`、`line-break`、引號、`accent-color` 和其他

- 開始日期：2027-01-03
- 狀態：📝 草稿
- 細節：`details.md`

[RFC 0278](../0278-html-css-dom-roadmap/README.md) 路線圖的 C9，做完它第一個里程碑（M1）就達成。

## 摘要

補上文字和表單控制項還缺的幾樣 CSS：標題平均分行（`text-wrap: balance`、`pretty`）、左右對齊（`text-align: justify`、`text-align-last`）、斷行的鬆緊（`line-break`）、引號（`quotes`、`<q>`）、控制項的顏色（`accent-color`）和跟著內容變大的輸入框（`field-sizing`），以及替代字型的度量（`@font-face` 的 `size-adjust` 和三個 override）。

左右對齊不在路線圖原本的範圍裡，是寫這份時才發現沒有的（「動機」），一起做（「已決定的事項」第 1 條）。

## 動機

| | 用到的網頁 | machopo 現在 |
| --- | --- | --- |
| `text-wrap` 的 `balance`、`pretty` | 4.3%、6.1% | 宣告無效：標題的最後一行常常只剩一個字 |
| `field-sizing` | 8.8% | 宣告無效：會跟著內容長高的輸入框一直是兩行 |
| `quotes`（和 `content: open-quote`） | 8.0% | `<q>` 前後沒有引號，讀起來分不出哪一段是引用 |
| `line-break` | 7.2% | 宣告無效；不寫時日文和中文的斷行也比 Chrome 嚴（下面） |
| `accent-color` | 6.0% | 宣告無效：勾選框一律是藍色 |
| `text-align-last` | 4.0% | 宣告無效 |
| `@font-face` 的 `size-adjust`、`ascent-override`、`descent-override`、`line-gap-override` | 3.9%、3.9%、3.8%、3.5% | 不認得：網頁字型到了之後，文字的高度和寬度會跳一下 |
| `text-align: justify` | 沒有公開的數字（`text-align` 是 86.6%，不分值） | **宣告無效**：整篇文章靠左，右邊不齊 |
| `<li>` 的 `text-align: match-parent` | UA stylesheet 裡的 | 方向和清單不同的項目對錯邊（Chrome 160 也還是，`main` 修了） |

使用率是 Chrome 的公開統計（2026-12-31），怎麼看在 RFC 0278 的 `details.md`。`text-wrap` 的兩個數字是真的用到的頁面，其他的是樣式表裡有寫。

寫這份時找到兩件路線圖沒有寫到的事（2027-01-03，和 Chrome 160 並排量，`details.md` 的「和 Chrome 並排量的」）：

1. **`text-align: justify` 從來沒有做過。** `docs/limitations.md` 沒有列出來，`-webkit-line-clamp` 那一條還寫得像有一樣。論文、新聞和中文的文章常用它。
2. **不寫 `line-break` 的日文，斷行也和 Chrome 不同。** machopo 一律用最嚴的規則，行首不能是小的假名（`っ`）和長音（`ー`）；Chrome 用一般的規則，可以。所以每一段日文的行尾都可能不一樣。

目標：

1. 上面每一樣，解析、`getComputedStyle()`、`CSS.supports()` 和畫面都和 Chrome 一樣；剩下的差別寫進 `docs/limitations.md`。
2. 沒有用到它們的頁面不變慢，`ComputedStyle` 不變大（照舊在 176 bytes 以內）。

**不在範圍內**：

- **`text-justify`**（2.1%）：只在左右對齊時才有作用，關掉它或改成只撐開字和字之間。沒有它時就是 `auto`。
- **`word-break: auto-phrase`**：照詞組斷行，要日文的斷詞資料。
- **`hyphens: auto`**：要每種語言的斷字字典。
- **`text-wrap-style: avoid-short-last-line`**：規範新加的，Chrome 還沒有。
- **`font-size-adjust`**（property，不是 descriptor）：名字很像的另一件事，照舊只解析。
- **`-webkit-center`、`-webkit-left`、`-webkit-right`**：`<center>` 和 `align` 屬性用的，連 block 的子盒子也一起對齊，是 block 的排版。
- **深色的控制項**：machopo 的控制項只有淺色的。

要解決的 `docs/limitations.md` 裡的限制：

- 「Style」：property 白名單裡的 `line-break`、`text-align-last`、`accent-color`、`field-sizing`；`@font-face` 缺的 descriptor。
- 「Layout」：生成內容沒有引號；`text-wrap` 沒有 `text-wrap-style`；`text-align` 沒有 `justify` 和 `match-parent`。

## 設計概要

```css
h1       { text-wrap: balance }          /* 兩三行的標題，每一行差不多長 */
p        { text-wrap: pretty }           /* 最後一行不會只剩一個字 */
article  { text-align: justify }         /* 左右兩邊都齊，最後一行靠左 */
.code    { line-break: anywhere }        /* 任何字元後面都能斷 */
q        { quotes: "«" "»" }             /* 不寫時照 lang 選：中文「」，英文 “” */
textarea { field-sizing: content }       /* 打幾行就長幾行 */
input    { accent-color: rebeccapurple } /* 勾選框、圓鈕、滑桿、進度條 */

@font-face {                             /* 先用 Arial 頂著，網頁字型到了也不跳 */
  font-family: "Inter fallback";
  src: local("Arial");
  size-adjust: 107%; ascent-override: 90%; descent-override: 22%; line-gap-override: 0%;
}
```

## 詳細設計

每一段開始時再定細節；這裡寫接在哪裡，和已經看得出來的難處。

### 對齊（`justify`、`text-align-last`、`match-parent`）

- **哪一行用哪個值**：block 的最後一行，和 `<br>` 之前的那一行，照 `text-align-last`；它是 `auto` 時，`justify` 變成 `start`，其他的照 `text-align`（Blink 的 `ComputedStyle::GetTextAlign(is_last_line)`）。放不下的行和空的行靠開頭。接在 `layout` 的 `inline/line_box.rs` 的 `align_line`。
- **多出來的寬度放哪**：照 Blink，平均分給空白，和中日文的字與字之間；掛在行尾的空白不算。中文的一段沒有空白，所以只撐開空白是不夠的。
- **怎麼傳下去**：`text` 的 `RunSpacing` 有一個 `extra_word_spacing`，是給左右對齊留的，一直是 0，而且只管空白。要改成也能管字與字之間。讀字的寬度只有一個地方（`Cluster::spaced_advance`），畫字、游標、選取、`Range` 的框和 hit test 都從那裡來，所以改那裡就一致。
- **`match-parent`** 在 cascade 時換算：parent 是 `start`、`end` 時照 parent 的方向變成 `left` 或 `right`，根元素變成 `start`。Chrome 160 的網頁只能寫 `-webkit-match-parent`，不帶前綴的還在 flag 後面。machopo 兩個都收：HTML 規範的 `li` 就是寫不帶前綴的，WPT 也測它。

### `text-wrap-style`

- **`balance`**：行數不變，讓每一行差不多長。**`pretty`**：只有最後一行很短（不到三分之一）、而且只有一個字時才重排。`stable` 和 `auto` 一樣：現在的斷行本來就不看後面。
- **照 Blink 的兩個演算法**：先用一般的方法排一次；再把每個可以斷的地方打分數，找總分最好的一組（`ScoreLineBreaker`，TeX 的那一種）；它不適用時，`balance` 改用二分找最窄的寬度（`ParagraphLineBreaker`）。太長的不做：`balance` 超過 6 行就照一般的排，`pretty` 只重排段落的最後 4 行。
- **接在哪**：`InlineContent::break_lines`。試排一行（`InlineLayout::try_line`）不改任何東西，所以先排一次再決定不用複製狀態；要加的是「這一行在這裡斷」。
- **`<br>` 隔開的每一段**：規範要各自平均，Chrome 只平均第一段（量到的）。照哪一個在「待決定」。
- **寬度的量法不變**：min-content 和 max-content 不看它，只有真的排成行時才做。

### `line-break` 和預設的規則

- `text` 的 `LineBreakRule` 現在是三種（`word-break` 的）。加上鬆緊：ICU4X 已經有 `Loose`、`Normal`、`Strict`、`Anywhere`，也收語言（中文和日文多幾個可以斷的地方），所以主要是把值傳到、放進 shaping 的快取的 key。
- **`auto` 改成 Chrome 的樣子**：一般的規則，不是最嚴的。這會改變現在每一頁日文和中文的斷行，是修正。只有 Latin 字母的文字走自己的表（`analysis::line_table`），要確認它對兩種規則的答案一樣。
- `anywhere` 也讓留著的空白之後可以斷，不用連字號，min-content 是一個字。

### 引號

- `content` 多四個關鍵字：`open-quote`、`close-quote`、`no-open-quote`、`no-close-quote`。UA stylesheet 給 `<q>` 的 `::before`、`::after`。
- **第幾層**要照整份文件的順序數，和 CSS 計數器一樣，所以放在同一趟裡（`layout` 的 `counters.rs`）；style containment 隔開的也一樣隔開。沒有引號的頁面不多做。
- **`quotes: auto` 照語言選**：一張從 CLDR 產生的表，每種語言四個字元。ICU4X 沒有這份資料。

### `accent-color`

- 換掉 `paint` 的 `theme.rs` 裡固定的藍色：勾選框、圓鈕、滑桿、進度條。滑過和按下時的深淺照 Chrome 怎麼從那個顏色算出來的。
- **上面的勾要看得清楚**：白色的勾在淺色（例如黃色）上看不到。Chrome 在對比不夠時，勾和圓點換成 `#3B3B3B`，滑桿和進度條沒填滿的那一段也是（在 Chrome 160 量到的，它換成深色版的控制項來畫）。machopo 沒有深色版，就只換這兩個顏色。
- 系統色 `AccentColor`、`AccentColorText` 跟著元素的 `accent-color`（Chrome 160 已經這樣）。

### `field-sizing: content`

- 文字框、多行文字框和 `<select>` 現在的大小是算好的固定值（`layout` 的 `control.rs`）。`content` 時不給這個值，讓它照裡面的內容排；空的時候照 placeholder，沒有 placeholder 就留一個游標寬、一行高。
- `<select>` 的選單照選中的那一項，不照最長的；清單顯示全部的列。`size`、`cols`、`rows` 不算。
- **打字時外面也要重排**：固定大小的輸入框，打字只影響裡面；`content` 時大小會變，更新要傳出去。

### 替代字型的度量

- `css` 的 `FontFaceRule` 加四個 descriptor，`FontFace` 物件加四個屬性。
- `size-adjust` 乘在字級上，所以字的寬度、底線的粗細和高度都跟著變；三個 override 是調過的字級的百分比，換掉字型自己的上緣、下緣和行距。`font-size` 讀回來不變，`em` 也不變。
- **難處是快取**：同一個字型檔案可以有好幾個 `@font-face`（`local("Arial")` 配不同的調整），度量和 shaping 現在照字型檔案記。每個記度量的地方，key 都要分得出是哪一個 `@font-face`。

### 測試

- **WPT**：`css-text/text-align`、`css-text/white-space` 的 `text-wrap-*`、`css-text/line-break`、`css-text/i18n`、`css-content` 和 `CSS2/generated-content` 的 `quotes-*`、`css-ui` 和 `css-fonts` 的相關檔案，各有幾個在 `details.md`。每一段開始前先量現在過幾個。
- **和 Chrome 並排**：斷行的位置用同一個頁面量（`details.md` 的那一份），`balance`、`pretty` 和 `line-break` 的每一種語言都比。
- **單元測試**：打分數的演算法；同一個字型檔案配兩個 `@font-face`；打字時 `field-sizing` 的外框跟著變。
- `about:demo` 每一樣加一塊，情境用它看畫面。

### 分階段

1. **對齊**：`justify`、`text-align-last`、`match-parent`。
2. **`text-wrap-style`**：`balance`、`pretty`、`stable`。
3. **`line-break` 和引號**。
4. **控制項**：`accent-color`、`field-sizing`。
5. **替代字型的度量**：`size-adjust` 和三個 override。

每一段各自獨立，都可以單獨 merge。對齊放第一，因為它影響的文字最多，而且第 2 段要知道一行是不是左右對齊（打分數的方法不同）。

## 缺點

- **一份裝了七樣不太相干的東西**，審的時候要一樣一樣看。好處是不用為每一樣開一份。
- **日文和中文現在的斷行會變**。那是 Chrome 的樣子，但看慣了的頁面行尾會不一樣。
- **`balance` 和 `pretty` 要多排一次**，用到的段落排版的時間大約加倍【看法，還沒量】。只有短的段落才做，所以有上限。
- **引號的表要跟著 CLDR 更新**。這份資料很少變。

## 理由和其他做法

- **`balance` 只用二分**：程式少很多。和 Chrome 量過，299 段裡有 263 段斷在一樣的地方，其他的比較不平均。但 `pretty` 一定要打分數的那一個，做了它 `balance` 就能一起用。
- **只解析、不做效果**：`CSS.supports()` 會說謊，網頁會以為不用自己處理。
- **不做**：這幾樣都不會讓網站壞掉，但 `<q>` 沒有引號會讓人讀錯，`field-sizing` 的輸入框看不到自己打的字。

## 先例

- **Chromium**：每一樣都有，照它做；用的類別在 `details.md` 的「Chromium 怎麼做」。刻意不同的有兩個，都還沒決定（「待決定」）：`<br>` 隔開的每一段都平均，和 `zh-TW` 的引號。
- **Firefox 和 WebKit**：沒有查。

## 已決定的事項

2027-01-03，使用者決定。

1. **`text-align: justify` 放進這份**，和 `text-align-last`、`match-parent` 一起在第 1 段做。理由：`text-align-last` 多半和它一起用【看法】，兩個改的是同一個函式（`align_line`），而且 `text-align-last: justify` 本來就要把字撐開，那是 `justify` 裡最大的一塊。代價：這份比路線圖原本的範圍多一塊中等的工作。不選另開一份：撐開字的部分還是得先在這裡做，而且這份做完、M1 達成時，文章仍然不能左右對齊。

## 待決定

開始那一段時才決定的：

1. （第 2 段）**用 `<br>` 隔開的段落**：看法是每一段各自平均，照規範；Chrome 只平均第一段。
2. （第 3 段）**`quotes: auto` 的 `zh-TW`**：看法是用「」。Chrome 給 `zh-Hant` 的是「」，給 `zh-TW` 的卻是 “”，和英文一樣。

## 之後的可能

- `text-justify`、`hyphens: auto`、`word-break: auto-phrase`。
- `<center>` 和 `align` 屬性連 block 的子盒子也對齊（`-webkit-center`）。
- 深色的控制項。
