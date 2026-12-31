# RFC 0289 的細節：XPath

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 誰來算：完整的比較

2026-12-31 查的，選了 A（`README.md` 的「已決定的事項」第 1 條）。

| | A. 自己寫 | B. 用 `servo-xpath` 0.9.0 | C. fork `servo-xpath` |
| --- | --- | --- | --- |
| 要寫的 | lexer、parser、計算、函式，估計兩千多行加測試 | 一層 trait：把 DOM 接給它，和三個 interface | B 的全部，加上下面那幾處的修正 |
| 對不對 | 照三家和 WPT 寫 | WPT 在 Servo 上幾乎全過；步驟之間不去重 | 修了就對 |
| 快不快 | 照 Blink 的化簡，加上提早停 | `//x` 先把整份文件收集成清單，再對每個節點各做一次小的清單 | 要改的就是它的核心 |
| 深度的上限 | 有 | 沒有，深的運算式會讓整個 renderer 結束 | 自己加 |
| 網頁的 resolver | 解析完才問，在 DOM 的操作外 | 解析到一半就問：那時 DOM 的操作還開著，要另外繞 | 要改 parser |
| 依賴和授權 | 不多依賴 | MPL-2.0（已經有 `cssparser`、`selectors` 是這個授權）；多 `servo-malloc-size-of`；`markup5ever` 的版本要和我們的 html5ever 一樣 | 同 B，加上一個 fork 要跟著上游 |
| 之後 | 規範不會變 | 2026-04 到 12 月出了 14 版，從 0.1 到 0.9，介面跟著 Servo 的 DOM 變 | 每次更新都要重新套修正 |

「步驟之間不去重」是照它 `main` 上的 `eval.rs` 讀出來的，沒有實際跑：`PathExpression::evaluate` 把每個節點的結果接在一起就進下一步，去重只在最外面做一次。`count(//div//div)` 在 `<div><div><div>` 上，第二步的 `descendant-or-self` 會讓同一個節點出現好幾次，`count()` 直接數長度。層數多時，中間的清單也會一直變大。

其他的 crate：

- `sxd-xpath`：2018 年之後沒有更新；只能用在它自己的樹上。
- `xpath`：架在 `roxmltree` 的樹上，也要先把 DOM 複製過去。
- `xee-xpath`、`xrust`：做的是 XPath 3.1，語意和 1.0 不同（例如型別不合時丟錯，1.0 是轉換）。
- `libxml`：C 的 libxml2，自己的樹，而且 renderer 的 process 不想多一份處理不可信輸入的 C。

## 三家的做法

照 2026-12-31 各自 `main` 的原始碼。

| | Blink | WebKit | Firefox |
| --- | --- | --- | --- |
| 解析 | bison 的文法加上手寫的 lexer | 同左，bison 的 stack 上限 10,000 | 手寫 |
| `//x` 變成 `descendant::x` | 有，條件和位置無關時 | 同左 | 只有沒有條件時 |
| 條件併進比對 | 有；第一個可以看位置，不能看總數 | 同左 | 有；不能看位置和總數 |
| 只要一個時提早停 | 沒有 | 沒有 | 沒有 |
| 排序 | 比祖先的清單；超過 10,000 個時走一遍整棵樹 | 同左 | 清單永遠照文件的順序，合併時插進去 |
| 運算式的快取 | 沒有 | 沒有 | 沒有 |
| 迭代器失效 | 那份文件變了 | 那份文件變了 | 那份文件變了，不同的 UA shadow tree 不算 |
| 變數 `$x` | 空字串 | 空字串 | 丟錯 |
| resolver 丟錯 | 回報，`NamespaceError` | — | 吞掉，`NamespaceError` |
| `evaluate()` 的最後一個參數 | 任何物件，不理 | `XPathResult`，不理 | 任何物件，是 `XPathResult` 就重複用 |

WPT 的 `domxpath/`（wpt.fyi，2026-12-18 的 stable，通過的 subtest／全部）：Chrome 159 是 1161／1173，Safari 27.3 是 1162／1173，Firefox 162 是 1151／1173。Servo（2026-12-31）是 1158／1176。沒過的集中在兩份 resolver 的測試、從屬性開始的絕對路徑，Firefox 還有「運算式在別的文件上用」。

## 名稱的比對

照 Blink 的 `NodeMatchesBasicTest`，和 HTML 規範的「Interactions with XPath」一致：

| 情況 | 規則 |
| --- | --- |
| HTML 文件的 HTML 元素，沒有前綴 | 不分大小寫（只有 ASCII） |
| 同上，有前綴 | 不分大小寫，命名空間要一樣 |
| HTML 文件的其他元素（SVG），沒有前綴 | 配不到，要寫前綴 |
| 同上，有前綴；和 XML 文件的元素 | 分大小寫，命名空間要一樣（沒有前綴就是沒有命名空間） |
| `*` | 有前綴時看命名空間，沒有就全部 |
| HTML 文件的 HTML 元素的屬性，沒有前綴 | 不分大小寫；屬性自己也要沒有命名空間 |
| 其他的屬性 | 分大小寫，命名空間要一樣 |
| `xmlns` 的宣告 | 名稱和 `*` 配不到；`@node()` 配得到 |

看的是節點所在的文件，不是呼叫哪一份文件的 `evaluate()`。

## Chrome 的答案

2026-12-31，Chrome for Testing 159，Windows 11。文件是：

```html
<div id=a class="x y" Data-Q=1 lang=en>one<!--c--><b>two</b> three</div><p id=a>dup</p>
<svg id=s viewBox="0 0 1 1"><path id=p refX=1 /></svg><ul><li>1<li>2<li>3</ul>
```

會弄錯的那幾種：

| 運算式 | 答案 | 說明 |
| --- | --- | --- |
| `$foo` | 空字串 | `count($x)` 是 `SyntaxError`：要的是節點 |
| `number("1e3")`、`number("+1")`、`number(".")`、`number("- 1")` | `NaN` | 不能直接用 Rust 的 `parse` |
| `number(" 12 ")`、`number("-.5")`、`5.` | 12、-0.5、5 | |
| `round(-2.5)`、`round(-0.5)` | -2、-0 | 往正的方向進位 |
| `substring("12345", 1.5, 2.6)` | `234` | 規範的例子 |
| `substring("12345", 0 div 0, 3)` | 空字串 | |
| `string-length("😀")` | 2 | 照 UTF-16 |
| `normalize-space()` | 不換行空白（U+00A0）留著 | 只算四種空白 |
| `//li = 2`、`//li != 2` | 都是 `true` | 只要有一個符合 |
| `//none != 1` | `false` | 沒有節點時什麼都不成立 |
| `//LI`、`//@CLASS` | 配得到 | |
| `//path` | 0 個 | `//*[name()="path"]` 配得到 |
| `id("a")` | 第一個 | 有兩個 `id=a` |
| `lang("en")` | 只看 `xml:lang` | HTML 的 `lang` 不算 |
| `//li[3]/preceding::li[1]` | 最近的那一個 | 往回走的軸，位置從近的數起 |
| `//li[2]`、`(//li)[2]` | 每個清單的第二個、全部的第二個 | |
| `//li[0]`、`//li[1.5]` | 0 個 | |
| `* * *`、`div div div`、`and and and` | 乘、除、且 | 看前一個 token |
| `a-b`、`a -b` | 一個名稱、相減 | |
| `3mod2`、`.[1]`、`..[1]`、`//li/string()`、`//` | `SyntaxError` | 後面幾種在 2.0 才合法 |
| `count(1)`、`1\|2`、`(1)[1]` | `SyntaxError` | 計算時才發現的也是 |
| 沒有的函式、參數的數量不對 | `SyntaxError` | |
| `a:b`，沒有 resolver | `NamespaceError` | 語法也錯時是 `SyntaxError`，不問 resolver |
| `//b:x/a:y[@c:d]` 問前綴的順序 | b、c、a | 條件的先問，因為 bison 先收好條件。machopo 照出現的順序（b、a、c），Firefox 也是 |
| `namespace::*` | 0 個 | |

節點和結果：

- 在 shadow tree 裡的節點上，`/` 是那個 shadow root；不在文件裡的節點，`/` 是那棵樹最上面的節點。
- 相鄰的兩個 text 節點算兩個。
- 找到的屬性就是 `getAttributeNode()` 給的那一個 `Attr`。
- 迭代器在這些之後都失效：改屬性（一樣的值也算）、改文字、加節點、改一棵不在文件裡的樹、改 shadow tree。
- 這些不會：改別的文件和 `<template>` 的內容、`style.color = …`、選取、focus、勾選、`insertRule()`。
- snapshot 不受影響，移掉的節點還在裡面。
- 不認得的種類（10）不是錯誤，當成迭代器。

### 數字變成字串

照規範的那一欄做（`README.md` 的「已決定的事項」第 2 條）。Chrome 是量的，另外兩家照原始碼。

| | Chrome | Safari | Firefox 和規範 |
| --- | --- | --- | --- |
| `1 div 3` | `0.333333` | `0.3333333333333333` | `0.3333333333333333` |
| `1234567` | `1.23457e+6` | `1234567` | `1234567` |
| `0.1 + 0.2` | `0.3` | `0.30000000000000004` | `0.30000000000000004` |
| 10 的 23 次方 | `1.00000e+23` | `1e+23` | `1` 後面 23 個 `0` |
| `0.0000001` | `1.00000e-7` | `1e-7` | `0.0000001` |

三家的 `string(1234567) = "1234567"` 因此不一樣：Chrome 是 `false`。`1234567 = "1234567"` 都是 `true`，因為那是把字串變成數字來比。

Rust 的 `f64` 印出來就是規範要的樣子（最短、不用科學記號），除了 `-0`、`NaN` 和無限大要另外寫。

### 很深的運算式

`document.evaluate()` 一次，同一個 Chrome：

| | 1,000 層 | 10,000 層 | 100,000 層 |
| --- | --- | --- | --- |
| `(((…1…)))` | 0.4 ms | 2.5 ms | 29 ms |
| `---…1` | 0.2 ms | 0.9 ms | **分頁當掉** |
| `a[a[a[…]]]` | 0.7 ms | 5.6 ms | 沒有再試 |
| `not(not(…))` | 0.4 ms | 5.2 ms | 沒有再試 |

1,000 層的上限離真的會用到的很遠：WPT 裡最複雜的那一份（產生出來的一長串）也只有 18 層。renderer 的 main thread 的 stack 是 8 MB：六種包法的 1,000 層在 debug build 裡都算得完（`dom_js` 的 `deep_expressions_fit_the_main_threads_stack`）。

### 速度

16,004 個元素的頁面（4,000 組 `<div><p><span>…</span><a>…</a></p></div>`），同一個 Chrome，一次的時間：

| 運算式 | 時間 |
| --- | --- |
| `//link[@as='script' and @rel='preload']`，要第一個 | 163 µs（`querySelector` 是 78 µs） |
| `//div`，要第一個；要全部 | 177 µs；183 µs（沒有提早停） |
| `//div[@class='c7']` | 748 µs |
| `//span[text()='text 3999']` | 735 µs |
| `//*[contains(text(),'text 20')]` | 3.2 ms |
| `//div//span`、`//span/ancestor::div` | 8.9 ms、8.6 ms |
| `//span/following::a[1]` | **1.47 秒** |
| `./p/a` | 2 µs |

這是開工前定目標用的；做完之後和 machopo 同一天、同一個頁面比的在 `progress.md` 的「速度」。測試不量時間，數走過的節點。

## 刻意和 Chrome 不同的

`crates/dom_js/tests/it/xpath.rs` 的 `DIFFERENT` 和各個測試列著每一條。

| 什麼 | Chrome | machopo | 為什麼 |
| --- | --- | --- | --- |
| 數字變成字串 | 六位，一百萬以上用科學記號 | 全部位數 | 規範和 Firefox；「已決定的事項」第 2 條 |
| 包很多層 | 沒有上限，太深時分頁當掉 | 1,000 層，再多是 `SyntaxError` | 網頁給什麼都不能讓 process 結束 |
| 從屬性開始的 `/…` | 0 個 | 從文件開始 | 規範：`/` 是那個節點所在的樹的根。WPT 也這樣要求 |
| 同一個元素的屬性，排序之後誰先 | 看當時走到的先後（`//@lang \| //@id` 是 `lang` 先，`//*/*/@*` 有的倒過來） | 元素上的順序 | 規範說由瀏覽器決定 |
| `substring()` 切在 emoji 這種兩個單位的字元中間 | 給半個字元 | 給整個 | 計算用的是 Rust 的字串，放不下半個字元；位置照樣用 UTF-16 數 |
| `sum()` 照什麼順序加 | 走過的順序，往回走的軸會差在最後一位 | 文件的順序 | Firefox 也是；換個寫法，答案不該變 |
| 兩棵樹的節點（`. \| id('a')`，起點不在文件裡），排序之後誰先 | 不一定 | 先走到的那棵樹先 | DOM 說由瀏覽器決定 |
| 沒有 `lookupNamespaceURI`、`toString()` 丟錯的 resolver | 不回報 | 回報到 `window.onerror` | WebIDL，WPT 要求 |
| 問前綴的先後 | 條件裡的先 | 照出現的順序 | Firefox 也是；bison 的先後不值得照做 |

## htmx 的運算式

htmx 2 對每個處理的元素都算一次：

```text
.//*[@*[ starts-with(name(), "hx-on:") or starts-with(name(), "data-hx-on:") or
         starts-with(name(), "hx-on-") or starts-with(name(), "data-hx-on-") ]]
```

它看底下每個元素的每個屬性的名稱，所以屬性不先建成 `Attr`、`name()` 不配置字串，在這裡差最多。

## 參考資料

- XPath 1.0：<https://www.w3.org/TR/1999/REC-xpath-19991116/>
- DOM 的 XPath 一章（只有 interface）：<https://dom.spec.whatwg.org/#xpath>；其餘沒有寫清楚的地方：<https://github.com/whatwg/dom/issues/67>
- HTML 的「Interactions with XPath and XSLT」：<https://html.spec.whatwg.org/multipage/infrastructure.html#interactions-with-xpath-and-xslt>
- WebDriver 的 XPath：<https://www.w3.org/TR/webdriver2/#xpath>
- Chrome 拿掉 XSLT：<https://developer.chrome.com/docs/web-platform/deprecating-xslt>
- Blink 的 `third_party/blink/renderer/core/xml/`（`xpath_step.cc`、`xpath_path.cc`、`xpath_parser.cc`、`xpath_result.cc`），WebKit 的 `Source/WebCore/xml/`，Firefox 的 `dom/xslt/xpath/`，Servo 的 `components/xpath/`
- htmx 的 `src/htmx.js`（`HX_ON_QUERY`）
