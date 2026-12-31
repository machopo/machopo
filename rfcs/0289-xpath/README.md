# RFC 0289：XPath

- 開始日期：2026-12-31
- 狀態：✅ 已完成：2027-01-01（Windows 11；macOS 和 Linux 沒有跑過）
- 細節：`details.md`；進度和驗收：`progress.md`

[RFC 0278](../0278-html-css-dom-roadmap/README.md) 路線圖的 R10。那一段是「碰到需要的網站才開」，碰到的是 Google 地圖的連結和 htmx。

## 摘要

支援 XPath：網頁用一行路徑（例如 `//link[@rel='preload']`）找文件裡的節點，API 是 `document.evaluate()`、`XPathEvaluator`、`XPathExpression` 和 `XPathResult`。WebDriver 用 XPath 找元素、DevTools 的搜尋也用它。版本是 1.0，瀏覽器都只有這一版。解析和計算自己寫：一個新的 crate `xpath`，加上 `dom_api` 裡走 DOM 的部分。

## 動機

做之前這幾個名字都不存在，頁面一用就丟 `ReferenceError` 或 `TypeError`：

- **Google 地圖的連結打不開**：`maps/dir/…`（路線）和 `maps?q=…`（搜尋）的啟動程式用 `//link[@as='…' and @rel='…']` 找元素，丟了例外就一直停在載入中。從地圖裡面查的可以。
- **htmx 載不起來**：htmx 2 和 4 初始化時就執行 `new XPathEvaluator().createExpression(…)`，丟了例外，整個函式庫就沒有了，頁面上靠 `hx-get` 這些屬性做的事都不會發生。
- **自動化測試**：Selenium 的 script 很常用 XPath 找元素，machopo 的 WebDriver 那時回答 `unsupported operation`。

使用率（chromestatus 的公開統計，2026-12-31 查的，Chrome 載入的頁面裡呼叫過的百分比）：`document.evaluate()` 3.3%，`new XPathEvaluator()` 0.9%，它的 `createExpression()` 0.9%。

目標（都達到了，數字在 `progress.md`）：

1. Google 地圖的連結和 htmx 會動；WPT 的 `domxpath/` 全過。
2. 結果和 Chrome 一樣，除了 `details.md` 的「刻意和 Chrome 不同的」那幾處；主要是數字變成字串照規範（「已決定的事項」第 2 條），和最多 1,000 層（「解析」）。
3. 常見的寫法不比 Chrome 慢一個數量級；網頁給什麼字串都不會讓分頁當掉。

**不在範圍內**：

- **XSLT**（`XSLTProcessor`）和它多出來的 XPath 函式（`document()`、`key()`、`format-number()`……）：Chrome 已經拿掉 XSLT（159 裡沒有 `XSLTProcessor`）。
- **XPath 2.0 之後的語法**：沒有瀏覽器有。
- **namespace 軸**（`namespace::*`）：Chrome 也是解析得過、結果是空的。
- **DevTools console 的 `$x()`**：machopo 還沒有 `$()`、`$$()` 這一組，見「之後的可能」。

解決的 `docs/limitations.md` 裡的限制：

- 「Bindings 和 DOM API」的「沒有的 API」那一條的 XPath。
- 「WebDriver 和自動化」的「找元素只有 `css selector` 和 `tag name`」那一條的 `xpath`；`link text` 和 `partial link text` 留著。

## 設計概要

```js
// 找一個
let link = document.evaluate("//link[@as='script' and @rel='preload']", document, null,
                             XPathResult.FIRST_ORDERED_NODE_TYPE, null).singleNodeValue;

// 找很多個，順序照文件，之後改了文件也不變
let rows = document.evaluate("//table[@id='t']//tr[td[2] > 100]", document, null,
                             XPathResult.ORDERED_NODE_SNAPSHOT_TYPE, null);
for (let i = 0; i < rows.snapshotLength; i++) mark(rows.snapshotItem(i));

// 算一個值
document.evaluate("count(//a[starts-with(@href, 'http:')])", document).numberValue;

// 先解析好、重複用（htmx 的寫法）
let query = new XPathEvaluator().createExpression(".//*[@*[starts-with(name(), 'hx-on:')]]");
let found = query.evaluate(element);
```

- HTML 文件裡，HTML 元素的名稱和屬性不分大小寫，不用寫命名空間；SVG 的元素要寫前綴（`//svg:path`），前綴由第三個參數回答是哪個命名空間。
- 寫錯的是 `SyntaxError`；前綴沒人認得的是 `NamespaceError`；要的種類和算出來的不合（向數字要節點）是 `TypeError`。
- 拿著迭代器（`iterateNext()`）時改了文件，下一次就丟 `InvalidStateError`。
- 從 shadow tree 裡的節點開始找，只找那一棵；從文件找，不會進到 shadow tree。

## 詳細設計

### 分成三塊

和 canvas、WebGL 同一種分法：和 DOM 無關的在自己的 crate，物件在 `dom`，碰 DOM 的規則在 `dom_api`。

| 在哪裡 | 放什麼 |
| --- | --- |
| crate `xpath` | 字串變成 `Expression`（lexer、parser、化簡）；數字和字串的規則；27 個內建函式裡不碰 DOM 的部分。不依賴 workspace 的其他 crate |
| `dom` 的 `xpath.rs` | 三個 GC 物件：`XPathEvaluator`（沒有狀態）、`XPathExpression`（解析好的運算式，名稱已經換成 DOM 的編號）和 `XPathResult`（種類、值、節點的清單；迭代器還有文件和當時改過幾次） |
| `dom_api` 的 `xpath.rs` | 計算：沿著軸走、比對、篩選、排序；宣告表的三個 interface 和 `Document` 的三個 method；WebDriver 和 DevTools 用的入口 `xpath_find_all` |

### 解析

- lexer 照規範的特別規則：`*` 和 `and`、`or`、`div`、`mod` 是運算子還是名稱，看前一個 token。
- parser 是手寫的遞迴下降，運算子用優先順序的表。`Expression` 的節點放在一個 `Vec`，彼此用編號指；同一級的運算（`1 + 1 + …`、`a | b | …`）、路徑的步驟和連續的負號各是一串，不是一層包一層。所以計算和釋放時遞迴多深，只看括號、中括號和函式的參數包了幾層。
- **最多 1,000 層，超過是 `SyntaxError`**。Chrome 沒有上限：100,000 個負號會讓整個分頁當掉（`details.md`）。Rust 的 stack 用完也一樣是整個 process 結束，所以一定要有。
- 前綴：先解析完，再照出現的順序一個一個問網頁給的 resolver，每出現一次問一次（WPT 數著）。resolver 是網頁的函式，在 DOM 的操作外呼叫，走 `NodeFilter` 那條路。它丟的錯照 Chrome：回報到 `window.onerror`，`evaluate()` 自己丟 `NamespaceError`。沒有 `lookupNamespaceURI` 可以呼叫、回傳值的 `toString()` 丟錯，也照 WebIDL 回報（WPT 要求，Chrome 不報）。呼叫時進入 resolver 自己的 realm，`TypeError` 是它的；`NodeFilter` 走同一段，一起變對。沒有前綴的運算式（絕大多數）整個在一次操作裡做完，不離開。

### 計算

整個計算是 DOM 的一次操作：中間不跑 script，文件不會變。

- **屬性不先建成 `Attr`**：計算時用（元素、第幾個屬性）表示，只有交給網頁的才建。htmx 的運算式會看每個元素的每個屬性，Blink 在這裡替每一個都建一個 `Attr`。
- **比對名稱比編號**，不比字串。HTML 文件的 HTML 元素不分大小寫：先比小寫的編號，元素的名稱裡有大寫（`createElementNS` 建的）才比字串。逐條的規則在 `details.md`。
- **三家都有的化簡**：`//x` 變成一步的 `descendant::x`（後面的條件和位置無關時）；和「總共幾個」無關的條件一邊走一邊判斷，不先收集。Blink 只有第一個條件可以看位置，這裡每個條件自己數位置，所以看位置的都可以，直到第一個用 `last()` 的。
- **三家都沒有、這份加上的**：
  - 條件是固定的數字（`[1]`）時，走到第幾個就停，`(//a)[1]` 的也是。Chrome 的 `//span/following::a[1]` 在 16,000 個元素的頁面要 1.5 秒，因為每個 `span` 都走到文件的最後。
  - 只要一個節點或只問有沒有（`FIRST_ORDERED_NODE_TYPE`、`ANY_UNORDERED_NODE_TYPE`、`BOOLEAN_TYPE`）、而且化簡後只剩一步往前走的路徑時，找到就停。Google 地圖的那一種就是。
- **順序和重複**：照 Blink，記著目前的節點排好了沒、會不會有重複，需要時才去重、排序。沒有指定順序的種類不排，拿到的是走過的順序，和 Chrome 一樣。排序：節點少時比祖先，多的時候整棵樹走一遍。

### 結果

- `XPathResult` 拿著節點，節點被移出文件也還在。迭代器只在它那份文件的節點變了之後失效（子節點、屬性、文字，在不在樹上都算），和 Chrome 一樣，所以一邊走一邊改別的文件、`template.content` 或 `style.color` 都可以。不用現成的 `Cx::tree_version`：它不分文件，連選取範圍、`:hover` 都算，會讓在 Chrome 能跑的迴圈丟錯。每份文件自己數，做過第一個迭代器之後才開始數，沒用 XPath 的頁面每次改動只多看一個旗標。
- 只給 JS 的頁面：`dom_wasm` 的 WIT 不加，和其他比較新的 API 一樣。
- `evaluate()` 的最後一個參數（重複用的 `XPathResult`）收任何物件或 null，不理它，照 Chrome。
- 規範沒寫的照 Chrome：不認得的變數（`$x`）是空字串，不是錯誤；型別不合的運算（`count(1)`）是 `SyntaxError`；文件類型、fragment 和 shadow root 不能當起點，是 `NotSupportedError`。

### WebDriver 和 DevTools

兩個都用 `dom_api` 的 `xpath_find_all`：從一個節點算起，照文件的順序，沒有 resolver；屬性給它的元素，不建 `Attr`。

- **WebDriver**：`protocol` 的 `Locator` 和 `dom_api` 的 `ElementLocator` 各有一種 `XPath`。照規範：不合法的、或找到的不全是元素，都是 `invalid selector`。
- **DevTools 的 `DOM.performSearch`**：照 Blink，先找 selector 和文字，再把查詢當 XPath 在每份文件上算一次，結果接在後面、不重複；找到屬性時給它的元素；不合法的不理。

### 測試

- **WPT**：`domxpath/` 整個目錄和 `dom/xpath-result-single-node-value-nullable.html` 在清單裡，沒有預期失敗。
- **和 Chrome 對照的表**：一份 HTML 和 902 條運算式，預期的答案是從 Chrome 量來的，是 `dom_js` 的測試，刻意不同的標出來。容易弄錯的那些列在 `details.md` 的「Chrome 的答案」。
- **`xpath` 的單元測試**：每一條文法、運算子的優先順序、剛好 1,000 層和多一層；亂的字串和隨機組出來的運算式都不 panic（固定的 seed）。
- **化簡對不對**：debug build 每次計算之後（要走的節點不太多時），用不化簡、不提早停的做法再算一次，比對結果，和其他快取的交叉檢查一樣。
- **提早停有沒有用**：數走過的節點，不量時間。
- **WebDriver**：wdspec 裡用 `xpath` 的 14 個，`dom_api` 和 `shell` 的測試。**DevTools**：`shell` 的 `devtools_dom` 測試。
- **手動**：Google 地圖的兩種連結；htmx 官網的一個範例。htmx 的那一條運算式另外寫進自動測試。
- 畫面上沒有新的東西，沒有加情境，`about:demo` 也沒有加。

### 分階段

1. **網頁的 API**：`xpath`、`dom`、`dom_api` 三塊、WPT、兩種網站。
2. **WebDriver 和 DevTools 的搜尋**。

## 缺點

- 多一種語言要維護：一個 parser 和一套計算，只有少數網站用。XPath 1.0 從 1999 年之後沒有變過，做好之後應該很少要改。
- 慢的運算式算到一半停不下來，頁面會卡住，三家也一樣。
- 不化簡的那一份只有 debug build 用，也要一起維護。

## 理由和其他做法

- **不做**：Google 地圖的連結和用 htmx 的網站就一直是壞的，網站不會為了一個瀏覽器改。
- **用 JS 寫一份放進每個頁面**：每個頁面都要多載入它，網頁看得到、改得到，WebDriver 和 DevTools 用它也不可靠。
- **用別人的 crate**：見「已決定的事項」第 1 條，完整的比較在 `details.md`。

## 先例

| | 做法 |
| --- | --- |
| Blink、WebKit | 同一份來源（2005 年的 KDE），文法用 bison 產生，計算自己寫，只給 DOM 用。Blink 將近 40 個檔案，沒有深度的上限 |
| Firefox | 自己寫的，和 XSLT 共用一套；化簡是另外一步 |
| Servo | 自己寫的 crate `servo-xpath`，DOM 用 trait 接 |

照做的：化簡的規則、去重和排序的時機、HTML 的名稱規則。不照做的：沒有深度上限、計算時就建 `Attr`、只要一個也全部走完。沒有一家替 `evaluate()` 的字串留快取，這份也不留：短的運算式在 Chrome 連解析帶計算約 2 微秒，要重複用的有 `createExpression()`。

## 已決定的事項

2026-12-31，使用者決定。

1. **解析和計算自己寫**。理由：三家都是自己寫的，因為計算要貼著自己的 DOM；這樣才能不先建 `Attr`、比對編號、找到就停，resolver 也能等解析完、在 DOM 的操作外問。XPath 1.0 從 1999 年之後沒有變過，寫好之後很少要改。代價：估計兩千多行，加上測試（做完是約 3,600 行，不算測試）。不選 Servo 的 `servo-xpath`：照原始碼讀，步驟之間沒有去掉重複的節點（`count(//div//div)` 在三層巢狀的 `div` 會多算），沒有深度的上限，`//x` 會先收集整份文件；2026-04 到 12 月出了 14 版，介面還在變。不選 fork 它來改：要改的正是它的核心，之後每次更新都要重新套修正。
2. **數字變成字串照規範，寫出全部的位數，不用科學記號**。理由：整數不會壞；Firefox 是這樣，Rust 印 `f64` 的結果本來就是規範要的樣子。代價：看得到小數的誤差，`string(0.1 + 0.2)` 是 `0.30000000000000004`（Chrome 是 `0.3`），和 Chrome 不同的地方在測試裡標出來。不選照 Chrome 只留六位：七位數就變成科學記號，`string(1234567)` 是 `1.23457e+6`，拿去接字串或和頁面上的字比都會錯。不選照 Safari：位數也是全部，但是很大和很小的數用科學記號，不合規範，也沒有比較好寫。三家的對照在 `details.md`。

## 之後的可能

- DevTools console 的 `$()`、`$$()`、`$x()`：V8 的 inspector 有加這種函式的地方，`$x()` 用這份的計算。
- WebDriver 的 `link text` 和 `partial link text`：要元素畫出來的文字，和 XPath 無關，但是在同一個地方。
