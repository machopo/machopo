# RFC 0269 的細節：有 `:has()` 時只重算受影響的元素

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。沒有讀到直接證據的標【推論】。

## 實測

做之前量的（做完之後的在 `progress.md`）。2026-12-26，Windows 11、i9-13900K，`4c24add1` 的 `perf` build，影片用 CPU 解。Chrome 是同一台上的 Chrome for Testing 152（`scripts/bench/common.py` 釘的那一版）。

### 十個網站

載入 6 秒後，挑頁面中間一個看得到、沒有子元素的元素，切換一個沒有規則用到的 class，讀它的 `color` 和 `offsetWidth`。15 次的中位數。然後用 `deleteRule` 刪掉讀得到的樣式表裡所有的 `:has()` 規則，再量一次。

| | 元素 | `:has()` 規則 | 一次改動 | 刪掉之後 | Chrome |
| --- | --- | --- | --- | --- | --- |
| `www.nytimes.com` | 6,194 | 40 | 160.6 ms | 160.6 ms（見下） | 沒量到 |
| `stackoverflow.com/questions` | 3,282 | 10 | 77 ms | 0.1 ms | 0 ms |
| `www.theverge.com` | 5,303 | 15 | 43 ms | 0 ms | 沒量 |
| `github.com/rust-lang/rust` | 2,473 | 82 | 23.6 ms | 0 ms | 沒量 |
| `www.apple.com` | 1,979 | 25 | 16.5 ms | 0 ms | 沒量 |
| MDN 的 `:has` | 5,191 | 11，shadow tree 裡另有 | 14.4 ms | 13.6 ms（見下） | 0 ms |
| YouTube 的影片頁 | 4,511 | 50 | 11.3 ms | 0 ms | 0 ms |
| `web.dev` | 942 | 6，在讀不到的樣式表裡 | 7.4 ms | 停用那份之後 0 ms | 0 ms |
| Wikipedia 的 Web browser | 4,241 | 4 | 6.5 ms | 0 ms | 沒量 |
| `www.bbc.com` | 2,776 | 0 | 0 ms | 0 ms | 沒量 |

- **MDN** 刪掉還是慢，因為 `:has()` 也在 114 棵 shadow tree 的樣式表裡。那些拿掉之後照樣算數（下面的「shadow tree」）。
- **紐約時報** 刪掉還是慢，原因沒有查到。它有 31 棵 shadow tree 和一份讀不到的樣式表，可能和 MDN 一樣【推論】。之後再開就出現機器人驗證，沒有再試。
- 同樣是整份重算，每個元素花的時間差很多（YouTube 2.5 µs，Stack Overflow 23 µs）。沒有查原因。

### 小頁面

4,404 個元素，400 張一樣的卡片，切換一個 `<li>` 的 `on`，40 次的中位數：

| 樣式表裡多一條 | machopo | Chrome |
| --- | --- | --- |
| 沒有 | 0.1 ms | 0 ms |
| `.never:has(.such)`（什麼都不符合） | 1.8 ms | 0 ms |
| `.card:has(.on)` | 1.9 ms | 0 ms |

把 `class` 設成原來的值，沒有 `:has()` 時是 0，有的時候也是 1.7 ms。

### shadow tree

同樣的頁面，文件自己的樣式表沒有 `:has()`：

| | machopo | Chrome |
| --- | --- | --- |
| 加一棵沒有 `:has()` 的 shadow tree | 0.1 ms | 0 ms |
| 那棵 shadow tree 的樣式表有一條 `:has()` | 2.6 ms | 0 ms |
| 拿掉那份樣式表 | 2.6 ms | 0 ms |
| 拿掉整個 host | 2.6 ms | 0 ms |

- 一棵 shadow tree 的 `:has()` 只看它自己的樹，外面的文件不需要重算。
- 拿掉之後還慢，是因為那時 `shadow_sheets.rs` 的 `features` 平常只加，清掉不用的 index 時（`prune`）才從頭算。

### YouTube 換畫質

在選單裡換一次，從點下去算：

| | 舊的影片拿掉 | 新的開始播 |
| --- | --- | --- |
| 做之前 | 660 ms | 777 ms |
| 在頁面上刪掉 50 條 `:has()` | 21 ms | 91 ms |
| Chrome | 21 ms | 97 ms |

從點下去到舊的影片拿掉之後 0.4 秒，script 讀了 458 次 layout，其中 62 次超過 2 ms，共 606 ms。照錄下來的 DOM 改動，和樣式表裡的 `:has()` 比：

| 過濾看什麼 | 62 次裡還要整份重算的 |
| --- | --- |
| 沒有過濾（做之前） | 62 |
| 有一個名稱（id、class、屬性、標籤）對到就算 | 24 |
| compound 的名稱要全部對到 | 1 |

差在 `.ytp-volume-area:has(> .ytp-mute-button[style*="display: none"])`：對到一個就算的話，任何元素的 `style` 改了都有關。全部對到時，那個元素還要有 `.ytp-mute-button`。

### 過濾和往上找各能省多少

從開始載入算 12 秒，用 `MutationObserver` 記下頁面的改動，再照頁面上的規則算有幾批和 `:has()` 有關。一次 callback 算一批。只算文件自己、讀得到的樣式表，是估計，每次跑會差一些。「上面有」是改的地方往上（有 `+`、`~` 時連前面的兄弟）找得到可能符合 `:has()` 那條規則的元素，也就是第 2 段真的要重算的。

三種過濾：A 是有一個名稱對到就算，B 是名稱要全部對到，C 是比對改之前和之後，compound 的結果真的不同（加進來、拿掉的是真的符合）。

| | 改動 | A | B | C | A，上面有 | B，上面有 | C，上面有 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| YouTube 的影片頁 | 191 | 114 | 36 | 34 | 39 | 7 | 5 |
| Wikipedia | 33 | 13 | 5 | 5 | 0 | 0 | 0 |
| The Verge | 145 | 20 | 20 | 20 | 0 | 0 | 0 |
| Stack Overflow | 116 | 38 | 38 | 38 | 38 | 38 | 38 |
| GitHub | 35 | 15 | 15 | 14 | 15 | 15 | 14 |
| apple.com | 47 | 3 | 3 | 3 | 2 | 2 | 2 |

- 只有過濾時，前三欄的每一批還是整份重算；加上往上找，只剩後三欄，而且只重算找到的元素（GitHub 平均一批 3 到 4 個，其他 1 到 2 個）。
- C 比 B 幾乎沒有多省：多數有關的改動是加節點，加進來的真的符合，比得再準也擋不掉。
- C 要多做的：`dom` 不依賴 `style`，改的當下沒有 matcher 可以用。要嘛像 Firefox 記住改之前的屬性值，重算時再比，拿掉的節點另外處理；要嘛讓 `dom` 每次改動都呼叫 `style`。B 只比名稱，可以當成一份資料交給 `dom`。
- B 比較不容易漏：名稱不齊的 compound 一定不符合，改之前和之後都是。C 要是把改之前的樣子記錯，就會漏。
- 只靠往上找擋不掉名稱對到太多的：YouTube 的播放器裡，80% 的元素上面有這樣的元素。
- Stack Overflow 整頁都在一個 `:has()` 的元素底下，每一批都要重新找一次整份文件（要多久見下一節）。

### 重新找一次要多久

第 1 段做完的 `perf` build，量來決定要不要 bloom filter（README 的第 4 條）。那時還沒有往上找，所以是估計：對每個外面的 selector 對得上的元素，用 `element.matches()` 量它的每一條 `:has()`。「一次改動」是挑一個元素，把它上面所有這樣的元素的時間加起來，也就是第 2 段要重新比對的；每個元素都算過，取中位數和最大的。不含比對之後重算 style 的時間，也不含包在 `:is()`、`:where()`、`:not()` 裡的（四個網站查過，沒有掛在 `<body>` 或 `<html>` 上的）。

| | 一次改動，中位數 | 最多 | 最大的那個元素 |
| --- | --- | --- | --- |
| YouTube 的影片頁 | 424 µs | 462 µs | `<html>`，底下 4,466 個元素，1 條，61 µs |
| The Verge | 62.5 µs | 62.6 µs | `<body>`，5,034 個，1 條，62.5 µs |
| Stack Overflow | 37.5 µs | 37.7 µs | `<html>`，3,309 個，1 條，37.5 µs |
| GitHub | 23.4 µs | 25.1 µs | `<body>`，2,307 個，1 條，23.4 µs |
| apple.com | 0 | 2.8 µs | 一個 `<ul>`，27 個，7 條，2.8 µs |
| MDN | 0 | 0.1 µs | 一個 `<div>`，86 個，1 條，2.4 µs |

- 底下有幾千個元素時，走過一個約 10 到 14 ns。
- YouTube 有一條沒有寫外面的元素（`:has(> [role="dialog"]…) [dialog]`），所以每個祖先都要比對一次。
- Wikipedia 沒有元素用得到它的 `:has()`；web.dev 的樣式表讀不到，沒有量到。

自己做的頁面，22,002 個元素，`<body>` 上掛 N 條，切換一個 class 讓第一條的結果改變，中位數：

| `<body>` 上的 `:has()` | 整份重算 | 往上找的估計（只算重新找） | Chrome |
| --- | --- | --- | --- |
| 1 條 | 15.7 ms | 0.3 ms | 0.2 ms |
| 10 條，其他的名稱都不存在 | 17.1 ms | 2.5 ms | 0.2 ms |
| 50 條，其他的名稱都不存在 | 28.9 ms | 13 ms | 0.3 ms |
| 50 條，其他的名稱存在但不符合 | 31 ms | 沒有估 | 11.9 ms |

很長的清單，`li:has(~ .on)`，切換最後一個的 `on`。兩邊都是清單長度的平方，bloom filter 幫不上忙：

| 幾個 `<li>` | 第一次算 | 一次改動 | Chrome 第一次算 | Chrome 一次改動 |
| --- | --- | --- | --- | --- |
| 1,000 | 6.8 ms | 12 ms | 6.3 ms | 3.1 ms |
| 5,000 | 159 ms | 278 ms | 134 ms | 50 ms |

一次改動比第一次算還慢，是因為找到之後又從找到的那個走回起點，等於走兩趟。後來改掉了，做完量到的在 `progress.md` 的「速度」。

### YouTube 載入

`MACHOPO_TRACE` 的 main thread，前 5 秒：忙 3,416 ms，其中 `Document::UpdateStyle` 1,582 ms（超過 1 ms 的 283 次，共 1,570 ms），`Layout` 314 ms。

### YouTube 的 `:has()`

50 條規則，不重複的 selector 53 個。33 個的 `:has()` 在 subject 位置，20 個不在。括號裡用到的：class、標籤名稱、id、屬性（`style`、`hidden`、`aria-hidden`、`role`、`visibility`）、`:hover`、`:active`、`:focus-visible`、`:focus-within`。有子元素（`>`）和下一個兄弟（`+`）的。

### 位置寫在前面的規則

2026-12-26，每個網站載入 5 秒後讀它的樣式表（shadow tree 的也算），數 selector：

| | selector | 上面問到位置（`:first-child` 這類） | 上面有 `+`、`~` | 不重複的 | 其中 subject 沒有名稱的 |
| --- | --- | --- | --- | --- | --- |
| GitHub 的 repo 首頁 | 20,621 | 127 | 71 | 184 | 15 |
| apple.com | 6,520 | 93 | 123 | 163 | 0 |
| Stack Overflow | 15,933 | 34 | 14 | 39 | 0 |
| YouTube 的影片頁 | 32,171 | 22 | 13 | 33 | 5 |
| The Verge | 4,245 | 20 | 20 | 38 | 1 |
| Wikipedia 的條目 | 3,334 | 7 | 22 | 29 | 0 |
| `www.bbc.com` | 1,139 | 7 | 0 | 6 | 0 |
| MDN 的 `:has` | 1,463 | 6 | 0 | 6 | 4 |
| web.dev | 38 | 0 | 0 | 0 | 0 |

- 有「上面有 `+`、`~`」的六個，改之前位置變了就整棵重算，所以問題被蓋住。BBC 和 MDN 沒有，會留著舊的樣子。
- 例子：BBC 的 `.NFunO:first-of-type hr`，YouTube 的 `.iv-promo-txt p:first-child span`，MDN 的 `.bc-table tr:not(:first-of-type) .bc-feature`。

### WPT

`css/selectors/` 底下檔名有 `has` 的 99 份（reference 不算），debug build，用 `test.py wpt --all` 跑：83 份全過。沒過的 16 份：

- 從名字看是沒有做的功能【推論】：`class-prefix-selector-has-invalidation.tentative.html`、`class-prefix-selector-has-matching.tentative.html`，`invalidation/` 的 `heading-pseudo-class-in-has` 三份、`host-context-pseudo-class-in-has.html`、`host-has-shadow-tree-element-at-*` 兩份、`media-loading-pseudo-classes-in-has.sub.html`、`media-pseudo-classes-in-has.html`、`state-in-has.html`。
- 查過原因的（都在 `invalidation/`）：`open-pseudo-class-in-has.html` 是 `<details>` 沒有 `open` 這個 IDL 屬性；`user-action-pseudo-classes-in-has.html` 是有焦點的元素拿掉之後，按 Tab 沒有從那裡接下去，和 `:has()` 無關；`link-pseudo-class-in-has.html` 是 SVG 的連結；`lang-pseudo-class-in-has-xhtml.xhtml` 是 `xml:lang`【推論】。
- `invalidation/` 的 `has-complexity.html` 逾時；它加十幾萬個元素，測的就是 `:has()` 的 invalidation 不能是平方。同樣的步驟在 `perf` build 上是線性的，25,000 個元素全部約 0.12 秒，顏色都對；8,000 個時 41 ms，Chrome 85 ms。逾時應該是 debug build 的檢查慢【推論】。

## 三種做法

### A. 只過濾

改到的東西和括號裡的 compound 有關時整份重算，無關時當作沒有 `:has()`。

- 優點：改動小，不用旗標、不用往上走；漏的機會只有「過濾判斷錯」一種。YouTube 換畫質這樣就夠。
- 缺點：網頁自己寫的 `:has()`，本來就是要在裡面改的時候起作用。`.card:has(.on)` 切換 `on`、`body:has(.modal-open)` 開對話框、`:has(:focus-visible)` 移動焦點，每次還是整份。加進來的內容裡剛好有括號裡的標籤或 class 時也是。

### B. 過濾再往上找

- 優點：有關的改動也只重算有 `:has()` 的元素。旗標本來就在記，重算後代和兄弟用現有的 set。
- 缺點：漏的機會多幾種（README 的「容易漏的地方」）。同一塊裡有別條 `:has()` 的元素會跟著重算。

### C. 精確到每一條

改之前和之後各比對一次用到那個名稱的 compound，真的不一樣才往上走，走到的元素再比對那條規則的其他部分。

- 優點：重算的最少。Firefox 處理了 `:has()` 的各種方向和巢狀。
- 缺點：要記住改之前的樣子（Firefox 用 snapshot），每條 `:has()` 要一份從名稱找到它的對照表。Stylo 光是往上找的 `relative_selector.rs` 就約 1,500 行，還不算建表的。WebKit 有幾種不在 subject 位置的寫法會退回走整份文件。
- 可以在 B 之後再加：過濾、旗標都用得到。

## 什麼時候判斷

| | 改的當下 | 等到重算時 |
| --- | --- | --- |
| 誰這樣做 | Chromium | Firefox（屬性和狀態；節點進出還是當下） |
| 屬性、class、狀態 | `attribute_changed` 手上有舊值和新值，本來就在查 `StyleNames` | 看 `AttributeChanges` 記的名稱 |
| 節點加進來 | `inserted_connected` 本來就會走過整棵子樹 | 重算時走新的子樹 |
| 節點拿掉 | `removed_connected` 本來就會走過整棵子樹 | 做不到，節點已經不在，還是要當下看 |
| 同一個元素在重算之前改了好幾次 | 每次都判斷 | 只判斷一次 |
| 已經要整棵重算的元素 | 照樣判斷，放在提早結束之前 | 本來不記它改了什麼，要改成也記 |

等到重算時會漏的例子：一個元素先拿掉 `on`，再從卡片甲搬到卡片乙。搬走時它已經沒有 `on`，看起來和 `:has(.on)` 無關；重算時從它往上找，找到的是乙。甲就沒有更新。要補的話，拿掉節點時還要翻它之前記下的改動。改的當下判斷時，拿掉 `on` 的那一刻它還在甲裡。

改的當下判斷，重複的成本有兩個東西擋著：過濾先擋掉大部分；沒有被 `:has()` 看過的地方，看一眼旗標就停。

## 三家的原始碼

2026-12-26 讀的：Chromium `516f7be8052c`、Stylo `231ee85f1069`、WebKit `d22824780ad5`。

### Chromium

`core/css/style_engine.cc`、`core/dom/has_invalidation_flags.h`、`core/css/invalidation/rule_invalidation_data_visitor.cc`。

- **過濾**：收集括號裡所有的 class、id、屬性、標籤名稱、pseudo-class，另外記「有沒有哪個 compound 說不出名稱」和「有沒有 `:not()`」。class、屬性、狀態改了的當下就查。
- **旗標**：有 `:has()` 的元素記它在 subject 位置還是不在，還有會不會被狀態影響。比對時走過的元素記往父元素還是往兄弟回頭。旗標不會清掉。
- **往上找**：從改到的元素開始，有兄弟的旗標就走前一個兄弟，沒有就看有沒有往父元素的旗標，都沒有就停。到 shadow root 時多看一次 host。
- **重算誰**：subject 位置的只重算自己；不在的，用 `:has` 當 key 去查 invalidation set。原始碼註明還沒有過濾掉別條 `:has()` 的元素。
- **節點進出**：先看父元素、前一個兄弟有沒有旗標，沒有就不管。有的話把旗標抄到新的整棵子樹，同時看裡面有沒有元素用到收集的名稱。父元素的子節點受 `+` 影響時，一律算有關。拿掉所有子節點時不看，一律往上找。
- **括號裡的 `:is()`、`:where()`、`:not()` 有複雜的 selector 時**：另外抽出 invalidation set。
- 一個元素要比對好幾條 `:has()` 時，用 bloom filter 先擋掉子樹裡沒有的名稱（`check_pseudo_has_fast_reject_filter.cc`）：4,096 bit，放標籤名稱、id、class、屬性名稱。第一條照常找，第二條才建；元素上另外記「有好幾條」，之後重算時第一條就建。祖先有建好的就拿來用。
- 比對的結果在上下的元素之間共用（`check_pseudo_has_cache_scope.cc`）：找到時，上面的祖先都記成符合；找完都沒有時，記住整塊看過了。我們只記同一個元素、同一條的結果。

位置（`core/dom/container_node.cc` 的 `CheckForSiblingStyleChanges`，`core/css/style_engine.cc` 的 `ScheduleNthPseudoInvalidations`）：

- `:first-child`、`:last-child`、`:only-child`：把新的第一個（最後一個）當成「這個 pseudo-class 的狀態變了」，和 `:hover` 變了走同一條路，底下照 descendant invalidation set 找。
- `:nth-*`、`:*-of-type`：所有的規則合成一份 `NthSiblingInvalidationSet`，掛在父元素上，對每個子元素用，底下找裡面任何一條規則的 subject。
- `+`、`~`：照進出的元素自己的 class、id、屬性找 sibling invalidation set，不看位置。

### Firefox

Stylo 的 `style/invalidation/element/relative_selector.rs`。

- 每條 `:has()` 是一種「relative dependency」，從 class、id、屬性、狀態找得到。屬性和狀態改了時，用 snapshot 比對改之前和之後，compound 的結果不同才往下做。
- 往上走分六種：父元素、所有祖先、前一個兄弟、前面所有兄弟、祖先的前一個兄弟、祖先前面的所有兄弟。每一步看元素的方向旗標，沒有就停。我們的 matcher 記的就是同一組旗標（`selectors` crate 的 `ElementSelectorFlags`）。
- 走到有 `:has()` 的元素時，再用一般的 invalidation 處理外面的 selector。
- 也有 bloom filter（`selectors` crate 的 `relative_selector/filter.rs`）：同一個元素查第二次才建。
- 節點進出另外一條路，連「拿掉之後，兩邊的兄弟變成相鄰」都分開處理。

### WebKit

`Source/WebCore/style/ChildChangeInvalidation.cpp`、`StyleInvalidator.cpp`。

- 不記方向旗標。照規則是 `:has(> .a)`、`:has(.a)`、`:has(+ .a)`、`:has(~ .a)` 哪一種，決定往上看父元素、所有祖先還是兄弟，每個都和規則比對過才重算。
- 節點進出之前和之後各比對一次。旁邊的兄弟已經符合同一條時，多一個、少一個不會改變結果，直接跳過。一次加很多一樣的元素時差很多。
- 不在 subject 位置時，會先找最外面的有關元素，再走它底下；有幾種寫法退回走整份文件。
- 也有 bloom filter（`style/HasSelectorFilter.cpp`），另外記了 `:hover`。什麼時候建沒有直接讀到。

## 改了哪些地方

| 哪裡 | 之前 | 之後 |
| --- | --- | --- |
| `dom` 的 `has_arguments.rs`（新的） | | 括號裡的 compound（`HasArguments`、`HasCompound`、`HasAround`），改的當下的過濾，照旗標往上找（`Cx::mark_anchors`） |
| `style` 的 `has_arguments.rs`（新的） | | 從 selector 收那些 compound |
| `style` 的 `rule_index.rs`：`add_names`、`Features` | `:has()` 設 `everything`、`has` | 括號裡的另外收（`has`、`host_has`），不混進一般的名稱 |
| `style` 的 `lib.rs`：`recalc_style` | `force \|= has_has_selector` | 不設 |
| `style` 的 `shadow_sheets.rs`：`features` | 只加，`prune` 才重算 | 有 index 拿掉或換掉時從頭收 |
| `dom` 的 `style.rs`：`attribute_changed`、`state_changed`、`data_changed`、`inserted_connected`、`removed_connected` | 記改了什麼 | 加上過濾和往上找；抄旗標 |
| `dom::AttributeChanges` | 狀態的 bit | 多一個「`:has()` 的結果可能變了」（`HAS`） |
| `style` 的 `invalidation.rs`：`AncestorFeatures`、`SiblingInvalidations` | 把括號裡的名稱當成祖先的 | `:has()` 當成一種狀態；括號裡的不算 |
| 同一個檔案的 `PlaceInvalidations`（新的） | 位置變了，底下不重算；有 `.a + .b .c` 這種規則時整棵重算 | 位置變了的元素用自己的名稱查，底下照查到的找 |
| `style` 的 `matcher.rs`：`match_has` | 記旗標 | 有 `:has()` 的元素記「看過 `HAS` 這個狀態」，不然 `state_dependencies` 會把它濾掉；括號裡比對時，不在被看過的元素上留狀態和位置的旗標 |
| `style` 的 `rule_set_invalidation.rs` | 只查現在的規則 | 這次更新裡拿掉的規則的 invalidation set 也查（`gone`） |
| `dom` 的 `form_state.rs`、`validity.rs` | 看 `everything` | 只看狀態 |
| debug build 的檢查 | 有 `:has()` 時沒有東西可查 | 沒重算的元素全部重新算一次來比（`check_not_restyled`） |

## 參考資料

- [How Blink invalidates styles when :has() in use?](https://blogs.igalia.com/blee/posts/2023/05/31/how-blink-invalidates-styles-when-has-in-use.html)（Igalia，2023-05-31）
- [Selectors Level 4 的 `:has()`](https://drafts.csswg.org/selectors/#relational)
