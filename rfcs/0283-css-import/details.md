# RFC 0283 的細節：`@import`

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

Chromium、WebKit、Firefox（含 Stylo）的說法都是 2026-12-30 從它們的 `main` 讀的原始碼，除了「匯入的 sheet 的 `disabled`」裡的 Firefox，沒有在真的瀏覽器上跑過；標【沒確認】的是從程式推的、或沒有查到的。

## 匯入的 sheet 放在哪裡：完整的比較

style 怎麼看 sheet：一份 document（或 shadow root）有一串 `Sheet`，小的合成一份 `RuleSet`，512 條以上的各自一份；每份帶著自己的規則、layer 樹、scope 和失效的特徵。`StyleSheetContents` 是不可變的，沒變就是同一個 `Arc`。

| | A. 掛在規則上，展開（選這個） | B. 獨立的 `Sheet`，帶著條件 |
| --- | --- | --- |
| Cascade 的順序 | 遞迴的順序就是對的 | 要把一份 sheet 切成「它匯入的、它自己的」，再排進清單 |
| 具名的 layer | 照舊 | 跨索引用名字合併，原本就會 |
| 匿名的 layer | 照舊：一條 `@import … layer` 是一個 layer | 跨索引的匿名 layer 一律不合併；巢狀匯入要共用同一個，得另外給它身分 |
| 巢狀的 `scope()` | `ScopeNode` 的 parent | 每份索引都要帶外面那幾層 scope |
| media 變了 | 重建最外面那份，和 `@media` 一樣 | 只加減那一份 |
| 一份匯入到了或改了 | 重建最外面那份：每條規則約 0.15 到 0.2 µs（[RFC 0080](../0080-style-sheets-and-small-apis/README.md) 量的） | 只建那一份 |
| 全部重算時 | 索引的數目不變 | 每多一份，每個元素多約 30 ns（同上） |
| Shadow tree 共用索引 | 照內容的位址共用，照舊 | 鍵要加上條件 |
| 規則的來源（DevTools） | 問的時候往匯入的裡面找 | 直接就是那份 sheet |
| 主要動到 | `css` 的展開、`style` 的 `changed_rules` | `style` 的清單、分組、layer、scope、失效 |

算幾個例子（A，照上面的單價推的，沒有量）：

- 最外面 10 條、匯入 5 份各 200 條：每到一份重建一次，最多 1010 條，約 0.2 ms。通常同時到的合成一次，而且擋著 render。
- 最外面 5000 條、匯入一份 50 條，script 每個 frame 改那一份：每次約 1 ms。B 是約 0.01 ms。要遇到這種頁面才需要 B；真的遇到時，可以只把「大的 sheet」拆開，不必整個換成 B。

## 三個瀏覽器怎麼做

| | Chromium | WebKit | Firefox |
| --- | --- | --- | --- |
| 誰擁有匯入的內容 | `StyleRuleImport` | `StyleRuleImport` | 規則的 `ImportSheet` |
| 排進 cascade | `RuleSet::AddRulesFromSheet` 遞迴 | `RuleSetBuilder::addRulesFromSheetContents` 遞迴 | 走規則時往裡面走（`RulesIterator`） |
| `supports()` 不成立 | 照樣下載，不套用 | 不下載 | 不下載（`Refused`） |
| 循環 | 往上比每一層的 URL，不看 fragment；相同就不送 | 同左 | 往上比每一層的 URL；相同就不送，不算錯 |
| 下載時的 CORS | 不用，除非有 `cross-origin()` | 同左 | 不用 |
| 還在載入時加的 | 最外面的 sheet 回到 pending | 同左 | 另外的 observer |

Chromium 的其他細節：

- `@layer` 的 statement 寫在 `@import` 前面的，先登記；沒有載入的匯入也登記它的 layer。
- 巢狀匯入只傳自己的 `scope()`，外面那一層的沒有往下傳：照規範兩層都要成立【沒確認：可能是 bug，也可能別的地方補了】。machopo 照規範。
- `supports()` 解析不了時整條丟掉；`layer()`、`scope()` 寫錯時當成 media query，結果是 `not all`。
- 請求的 Referer 是匯入它的 sheet 的 URL 和它的 policy，initiator 是 `css`，編碼的 fallback 是匯入它的 sheet 的。
- 有 `@import` 的 `<style>` 不進「同樣的文字共用內容」的 cache。machopo 的內容不可變，同樣文字的 `<style>` 可以共用還沒載入的那一版，載入完各自換新的。
- 同一份 document 裡同一個 URL 的下載合併，但每條 `@import` 各自解析。
- `insertRule`：不是 `@import` 的插到 `@import` 前面、`@import` 插到別的規則後面，都是 `HierarchyRequestError`；constructed sheet 是 `SyntaxError`。
- `load` 或 `error`：全部的匯入完成後在 `<style>` 或 `<link>` 上觸發，任何一份失敗就是 `error`。

## 規範說的

- `@import` 前面只能有 `@charset` 和 `@layer` 的 statement，否則無效（css-cascade-5、-6）。
- layer 即使載入失敗也加進順序，但要條件成立。
- `supports()` 不成立時不能抓，`styleSheet` 是 `null`；media 不符時可以不抓。
- 環境編碼是匯入它的那份的；content type 要是 `text/css`，例外是 quirks mode 加同源。
- `scope` 沒有寫參數時，scoping root 是最外面那份 sheet 的 owner 的 parent。匯入的規則有 scope，但不算巢狀：最上層的 selector 不當成相對的，`&` 也不變。
- `CSSImportRule.media` 就是匯入的 sheet 的 `media`；`layerName` 沒有 layer 時是 `null`，匿名的是空字串。
- constructed sheet 裡的 `@import` 解析時丟掉。
- css-cascade-6 現在的草稿讓 `layer`、`supports()`、`scope` 的順序隨意，也收單獨的 `scope` 和沒有括號的 `scope(.card)`。Chromium 只收 `layer`、`supports()`、`scope()` 這個順序，單獨的 `scope` 和 `scope(.card)` 都當成認不得的 media query。machopo 照 Chromium（2026-12-30 讀的程式）：頁面是照瀏覽器寫的，釘住的 WPT 也只測這種寫法。

## 動到哪裡

| 部分 | 位置 | 改了什麼 |
| --- | --- | --- |
| 規則和內容 | `crates/css/src/stylesheet.rs` 的 `CssRule`、`StyleSheetContents` | 加 `Import`、`insert_rule` 的位置規則 |
| 展開 | `crates/css/src/rule_set.rs` 的 `add_rules_in_layer` | 加一支 |
| 失效 | `crates/style/src/rule_set_invalidation.rs` 的 `changed_rules` | 往匯入的 sheet 裡比 |
| 字型、`@property` 的收集，`is_large_rule_list` | `crates/style/src/lib.rs` | 往裡面走 |
| CSSOM 的物件 | `crates/dom/src/cssom.rs`、`style_sheet.rs` | 匯入的 `CssStyleSheet` 的 owner 是規則 |
| 請求 | `crates/dom/src/link_sheet.rs`、`crates/dom_api/src/link_style.rs`、`document_loader.rs` 的 `sheet_fetched` | 請求的目標從「一個 `<link>`」變成「一個元素和（可能）一條規則」 |
| 送出和回應 | `crates/renderer/src/render_thread/documents.rs` | initiator 是樣式表 |
| DevTools | `crates/renderer/src/render_thread/css_agent.rs` | 清單和規則的來源 |

在 `<iframe>` 的 `load` 事件裡加進文件的 `<link>`，請求原本要等到之後別的 task 才送，也跟著好了：請求從 style 的標記去找，改成了文件的清單。

## 匯入很多層

2026-12-30，macOS（Apple M4），8 MiB 的 stack（renderer 的 main thread 和 style 的 thread 都是這個大小）。每一份只有一條 `@import` 和一條規則，用臨時的程式直接呼叫 `css`：

| 層數 | 換掉最裡面那份（`with_imported`） | 建 `RuleSet` | 丟掉整串 |
| --- | --- | --- | --- |
| 1,000 | 0.1 ms | 0.3 ms | 0.5 ms |
| 10,000 | 1.2 ms | 1.0 ms | 2.1 ms |
| 30,000 | stack 用完 | 3.4 ms | 5.9 ms |
| 100,000 | stack 用完 | stack 用完 | stack 用完 |

DOM 的物件、`changed_rules` 和 DevTools 也會往裡面走，沒有量。

每一層要等上一層回來才知道網址，所以伺服器得一份一份送：每份 10 ms 的話，10,000 層要 100 秒，這段時間裡畫面和 `load` 都在等。

其他瀏覽器（2026-12-30 讀的程式）：Chromium 的 `style_rule_import.cc`、WebKit 的 `StyleRuleImport.cpp`、Firefox 的 `Loader.cpp` 都只查循環，沒有層數的上限。WebKit 對一份 sheet 裡的巢狀規則有上限 128（`CSSParser.cpp` 的 `maximumRuleListNestingLevel`）。

## WPT

2026-12-30，用釘住的 WPT（`0f195499f`，2026-09-04）數的：有 `@import` 或 `CSSImportRule` 的測試檔 592 個，做之前的清單裡有 69 個，其中 42 個有 `.ini`（不一定都是因為 `@import`）。

| 目錄 | 檔 | 原本有跑 | 說明 |
| --- | --- | --- | --- |
| `css/WOFF2` | 299 | 0 | 用 `@import` 載入測試的字型；字型格式的測試，過不過還要看別的 |
| `css/CSS2/syntax` | 68 | 0 | `@charset`、`@import` 和 at-rule 的語法 |
| `css/css-grid/grid-lanes` | 38 | 0 | 只是載入共用的樣式；功能本身還沒有 |
| `css/cssom` | 26 | 26 | `CSSImportRule`、`insertRule`；21 個有 `.ini` |
| `css/css-align/blocks` | 18 | 0 | 載入 Ahem |
| `css/css-cascade` | 18 | 1 | `import-*`、`layer-import`、`layer-statement-before-import`、`scope-import-*` |
| `css/CSS2/cascade` | 13 | 13 | `at-import-*`；8 個有 `.ini` |
| `html/semantics/document-metadata` | 11 | 1 | `<style>` 的 `load`、`error`，擋住 script |
| `css/css-text/letter-spacing` | 9 | 9 | 載入 Ahem |
| `css/css-values/urls` | 8 | 0 | request modifier，不在範圍內 |

加進清單的：`css/css-cascade` 的上面那些和 `parsing/` 的 `layer-import-parsing.html`、`supports-import-parsing.html`、`css/CSS2/cascade-import`、`css/CSS2/syntax` 裡用到 `@import` 又過得了的、`the-style-element/` 和 `the-link-element/` 裡過得了的（`load`、`error`）、`interactions-of-styling-and-scripting/` 不用 `blocking` 屬性的、`referrer-policy/css-integration` 裡過得了的、`html/links/stylesheet/` 的兩份 quirks、`css/css-conditional/js/conditional-CSSGroupingRule.html`、`css/CSS2/media` 整個目錄、`css/CSS2/css1` 用到 `@import` 的 2 份、`svg/styling/style-sheet-interfaces.svg`、`the-script-element/execution-timing` 裡等匯入的 9 份。`content-security-policy/style-src` 本來就整個目錄在跑。

不加的：要 `blocking` 屬性的（`html/dom/render-blocking`、`resource-timing/render-blocking-status-link.html`）、`loading/preloader-css-import*`（preload scanner）、`the-style-element/no-browsing-context-import.html`（沒有 window 的文件也載入匯入）。

## 匯入的 sheet 的 `disabled`

script 把 `document.styleSheets[0].cssRules[0].styleSheet.disabled` 設成 `true`：

| | 讀回來 | 匯入的規則 | 怎麼知道的 |
| --- | --- | --- | --- |
| Chromium | `true` | 照樣套用 | 讀的程式：只有最外面的 sheet 看 `disabled`（`CSSStyleSheet::CanBeActivated`），`RuleSet` 展開匯入時不看 |
| WebKit | `true` | 照樣套用 | 讀的程式：`RuleSetBuilder` 展開匯入時不看 |
| Firefox 162.0.2 | `true` | 照樣套用 | 2026-12-30 用 headless 跑過，巢狀匯入的也一樣；最外面那份設成 `true` 就全部不套用 |

machopo 和它們一樣。

## `insertRule('@import')`

Chromium（讀的程式）和 machopo 不同的地方：

- `data:` 的 sheet Chromium 當場載入，下一行就有 `styleSheet`；machopo 一律之後才來。WPT 的 `css/cssom/CSSImportRule-insertRule-styleSheet-parentStyleSheet.html` 要求當場，所以還不過。
- 插在匯入的 sheet 裡的，Chromium 來了之後不在元素上觸發事件；machopo 照樣觸發，和插在最外面的一樣。
- `<body>` 出現之後、parser 還在跑時，插在 parser 做的元素裡的：Chromium 不擋畫面，parser 停下來等它；machopo 的 parser 不停，擋住畫面（`README.md` 的「已決定的事項」第 5 條）。parse 完之後兩邊都不擋。

## DevTools 怎麼列

照 Chromium 的 `InspectorCSSAgent`（讀的程式）：

- 每份 sheet 後面跟著它匯入的，照規則的順序，一路往裡面；載入失敗的也列，`loadingFailed` 是 `true`。還沒來的不列。
- 匯入的 sheet 沒有 `ownerNode`，`isInline` 是 `false`，`sourceURL` 是它自己的網址。
- 規則的 `media` 從最裡面往外排：它那份 sheet 裡的 `@media`，再來是每一層 `@import` 的 media（`source` 是 `importRule`，位置在匯入它的那份裡），最後是元素的。沒有 media 的 `@import` 不列。
- 匯入的 sheet 來了不算改了匯入它的那份，不送 `styleSheetChanged`。

## 同一個 URL 匯入很多次

2026-12-30，macOS（Apple M4），`perf` profile，三次的中位數，臨時的腳本。script 一次加 N 個 shadow root，每個裡面的 `<style>` 都是 `@import '/c.css'`，和同樣文字直接寫在 `<style>` 裡的比（這種原本就共用內容和索引）。時間從加進去之前算到畫出來；記憶體是 renderer 的峰值。

伺服器在同一台機器上、`max-age=3600`（只有第一個真的送到伺服器）：

| N × 規則數 | 直接寫：時間 | 匯入：時間 | 直接寫：記憶體 | 匯入：記憶體 |
| --- | --- | --- | --- | --- |
| 100 × 20 | 10 ms | 33 ms | 22 MiB | 31 MiB |
| 1000 × 20 | 34 ms | 178 ms | 52 MiB | 129 MiB |
| 300 × 200 | 40 ms | 322 ms | 38 MiB | 228 MiB |
| 1000 × 200 | 84 ms | 1030 ms | 73 MiB | 704 MiB |
| 100 × 2000 | 87 ms | 981 ms | 63 MiB | 699 MiB |

- `<link>` 在 shadow root 裡一樣：1000 × 20 是 194 ms、300 × 200 是 323 ms。
- 從這些數字推的（沒有取樣）：每一份約 0.08 ms 的載入、每條規則 3.8 µs 的解析和 0.75 µs 的索引，記憶體每條規則約 3.2 KiB。規則多的時候幾乎都是解析。
- 之後全部重算 style 一次，兩種差不多（1000 × 200 是 2.9 和 3.4 ms）。

伺服器每次多等 50 ms，20 條規則：

| | 1 個 | 10 個 | 100 個 |
| --- | --- | --- | --- |
| `max-age=3600` | | | 88 ms |
| `max-age=0, must-revalidate`（有 ETag，回 304） | 62 ms | 565 ms | 5764 ms |

要回頭問伺服器的，一個一個排隊：HTTP cache 同一個 URL 一次只讓一個請求進行（Chromium 的 `HttpCache` 也是，靠上層先合併）。`no-store` 和 `<link>` 也一樣。

| | Chromium | WebKit | Firefox |
| --- | --- | --- | --- |
| 正在下載的 | 合併（`ResourceFetcher` 的 `DetermineRevalidationPolicy`） | 【沒確認】 | 合併（`SharedStyleSheetCache`） |
| `<link>` 解析好的內容 | 共用（`CreateParsedStyleSheetFromCache`） | 共用（`restoreParsedStyleSheet`） | 共用（`Clone` 共用 `mInner`） |
| `@import` 解析好的內容 | 每條各自解析（`StyleRuleImport::NotifyFinished`） | 每條各自解析（`setCSSStyleSheet`） | 共用，和 `<link>` 走同一個 `CreateSheet` |
| 已經載入過的，後來又要 | 文件的 `load` 之前直接用；之後照 cache 的標頭；`no-store` 重抓。直接用的當場就有 | 【沒確認】 | 還在 cache 裡就當場有 |

合併下載、共用內容之後（同一天、同一台機器、同樣的量法；「直接寫」重新量過，差在 5% 以內）：

| N × 規則數 | 匯入：時間 | `<link>`：時間 | 匯入：記憶體 |
| --- | --- | --- | --- |
| 100 × 20 | 23 ms | | 23 MiB |
| 1000 × 20 | 34 ms | 35 ms | 45 MiB |
| 300 × 200 | 34 ms | 37 ms | 29 MiB |
| 1000 × 200 | 71 ms | | 52 MiB |
| 100 × 2000 | 76 ms | | 36 MiB |

- 記憶體比直接寫的還少：文字只有一份。
- 每個 `<style>` 的文字都不同、匯入同一份的（300 × 200）：之前 322 ms、228 MiB，之後 95 ms、88 MiB。解析只有一次，但索引是照最外面那份 sheet 建的，每個 `<style>` 還是各建一次（Chromium 也是）。
- 要回頭問伺服器的（多等 50 ms）：100 個從 5764 ms 變成 63 ms。`no-store` 的 300 個從 17.3 秒變成 64 ms，只有一個請求。

**一個一個陸續加進來**，前一個載入完才加下一個，合併幫不上忙。文件留著載入過的（已決定的事項第 7 條）之前和之後（100 個，時間是全部加完並畫出來）：

| | 之前 | 之後 |
| --- | --- | --- |
| 直接寫在 `<style>` 裡，200 條 | 23 ms，25 MiB | 23 ms，25 MiB |
| 匯入，200 條，`max-age=3600` | 142 ms，90 MiB | 25 ms，23 MiB |
| `<link>`，200 條，`max-age=3600` | 128 ms，87 MiB | 25 ms，23 MiB |
| 匯入，20 條，`max-age=3600` | 39 ms，29 MiB | 26 ms，22 MiB |
| 匯入，20 條，要回頭問伺服器（多等 50 ms），文件的 `load` 之前 | 5912 ms，100 個請求 | 82 ms，1 個請求 |
| 同上，`load` 之後 | 5928 ms，100 個請求 | 5872 ms，100 個請求（照 Chromium） |

**沒有元素在用的留多少**：解析好的內容是文字的 8 到 16 倍（計數的 allocator 量的：產生的 80 KB 文字 1265 KB，Bootstrap 的 118 KB 文字 1395 KB、100 KB 文字 839 KB），所以 2 MiB 文字的上限是最多 16 到 32 MiB。陸續加 24 份、60 份不同的 `<link>` 再全部拿掉，renderer 的 footprint 留著的（`max-age`）和不留的（`no-store`）沒有差別：70.8 和 70.3 MiB、121.4 和 121.8 MiB；一份都沒加是 33.7 MiB。拿掉之後 footprint 沒有降回去，跟留不留無關，原因沒有查。

一份正在路上時，什麼算「一樣的請求」，兩個瀏覽器比對的欄位（讀的原始碼）：Chromium 的 `Resource::CanReuse` 看 credentials mode、request mode、origin、method、keepalive、site for cookies；Firefox 的 `SheetLoadDataHashKey` 看 URL、cascade origin、partition、CORS、quirks mode、編碼的 fallback、preload 的 SRI。兩個都不看 referrer 和 referrer policy。

## 沒有確認的

- 真的 Chrome 上：巢狀的 `scope()`、匯入的 sheet 的 `disabled`、media 不符時擋不擋 render。這台機器沒有 Chrome；要先下載 Chrome for Testing（`scripts/bench/common.py` 會抓），要用時再問。

## 參考資料

- [CSS Cascading and Inheritance Level 5 的 `@import`](https://drafts.csswg.org/css-cascade-5/#at-import)、[Level 6](https://drafts.csswg.org/css-cascade-6/#at-import)（`scope()`）
- [CSSOM 的 `CSSImportRule`](https://drafts.csswg.org/cssom/#the-cssimportrule-interface)
- [HTML 的 `<style>`](https://html.spec.whatwg.org/multipage/semantics.html#the-style-element)
- Chromium 的 `third_party/blink/renderer/core/css/`：`style_rule_import.cc`、`css_import_rule.cc`、`rule_set.cc`、`style_sheet_contents.cc`；`core/html/` 的 `link_style.cc`、`core/css/style_element.cc`
- WebKit 的 `Source/WebCore/css/StyleRuleImport.cpp`、`Source/WebCore/style/RuleSetBuilder.cpp`
- Firefox 的 `layout/style/Loader.cpp`（`LoadChildSheet`）；Stylo 的 `style/stylesheets/import_rule.rs`、`rules_iterator.rs`
