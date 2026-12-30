# RFC 0283：`@import`

- 開始日期：2026-12-30
- 狀態：🚧 已排程：2026-12-30（已決定的事項第 1 到 5 條；第 1 到 3 段做完）
- 細節：`details.md`；進度和驗收：`progress.md`

[RFC 0278](../0278-html-css-dom-roadmap/README.md) 路線圖的 C8。

## 摘要

支援 `@import`：樣式表可以載入另一份樣式表，加上 `layer`、`supports()`、`scope()` 和 media 的條件。載入的規則（擋住 render 和 script、循環、referrer、CSP）照 `<link rel=stylesheet>` 和 Chromium。做法照 Blink：匯入的 sheet 的內容掛在匯入它的那條規則上，建 `RuleSet` 時就地展開，所以 layer、scope 和失效的程式大多照舊；script 或 DevTools 問到時才做它的 `CSSStyleSheet` 物件。`<style>` 的 `load` 和 `error` 事件一起做，因為它們等的就是 `@import`。

## 動機

現在 parser 遇到 `@import` 就丟掉整條，匯入的那份樣式表不會下載。Chrome 載入的頁面裡，約 12% 的樣式表用到 `@import`（chromestatus 的公開統計，2026-12-27 的資料，按頁面算）。最常見的兩種：

- 主題或字型：`@import url("https://fonts.example/css?family=…")`。少了它，頁面用的是 fallback 的字型。
- 一份進入點把整個網站的樣式接起來：`@import "reset.css"; @import "layout.css"; …`。少了它，頁面幾乎沒有樣式。

另外，`<style>` 現在沒有 `load` 事件，等它的 script 會一直等下去。

目標：

1. 用 `@import` 的頁面看起來和 Chrome 一樣，載入途中也不會先閃出沒有樣式的畫面。
2. `CSSImportRule` 和匯入的 `CSSStyleSheet` 在 CSSOM 和 DevTools 裡看得到、改得到。
3. 沒有 `@import` 的頁面不變慢。

**不在範圍內**：

- `@namespace`：另一件事，也很少見。它在 `insertRule` 裡和 `@import` 的先後，等它做的時候再補。
- `@import` 的 `url()` 的 request modifier（`cross-origin()`、`integrity()`、`referrer-policy()`）：圖片和字型的 `url()` 也還沒有，之後一起做。
- 提早掃描 HTML 就開始抓 `@import`（preload scanner）：路線圖的 D3。
- `blocking=render` 屬性。
- `new CSSStyleSheet()`、`replace()`、`replaceSync()` 和 CSS module script 裡的 `@import`：規範說要丟掉，現在就是這樣，不改。

要解決的 `docs/limitations.md` 裡的限制：

- 「Style」：「沒有 `@import`（…）與 `@namespace` 這些 at-rule」裡 `@import` 的部分。
- 「Bindings 和 DOM API」：stylesheet 的 CSSOM 那一條裡的「沒有 `@import`：`parentStyleSheet`、`ownerRule` 都是 `null`」。

## 設計概要

```html
<style>
  @layer reset, theme;                                    /* 可以寫在 @import 前面，先定 layer 的順序 */
  @import "reset.css" layer(reset);
  @import url("theme.css") layer(theme) supports(color: oklch(0 0 0));
  @import "print.css" print;                              /* 列印才套用 */
  @import "card.css" scope((.card) to (.content));        /* 只配 .card 裡面 */
  body { margin: 0 }
</style>
<script>
  const rule = document.styleSheets[0].cssRules[1];       // CSSImportRule
  rule.layerName;                                         // "reset"
  rule.styleSheet.cssRules.length;                        // 匯入的 sheet，可以讀、可以改
  rule.styleSheet.ownerRule === rule;                     // true
</script>
```

做完之後：

- 匯入的規則就像寫在 `@import` 的位置；後面的規則照樣蓋過它。匯入的 sheet 還可以再匯入別的。
- 擋住 render 的樣式表（`<head>` 裡的 `<link>` 和 `<style>`），它匯入的也擋住 render 和後面的 script，全部載入完才畫。
- `<link>` 和 `<style>` 的 `load` 等到它匯入的全部載入完才發生；有一份失敗就是 `error`，其他的照樣套用。
- 自己匯入自己（或繞一圈）的那一條不送請求，其他的照常。
- DevTools 的 Sources、Elements 看得到匯入的 sheet，規則標在它自己的檔案和行號上；Network 裡它的 initiator 是匯入它的樣式表。

## 詳細設計

### 1. 資料：匯入的內容掛在規則上

`css::CssRule` 多一種 `Import(Arc<ImportRule>)`：

| 欄位 | 內容 |
| --- | --- |
| `prelude: Arc<ImportPrelude>` | 不會變的部分：`href`（照寫的）、`layer`、`scope`、`supports` 的原文和結果 |
| `media` | 可以由 `CSSImportRule.media` 改 |
| `sheet` | `Refused`（`supports()` 不成立，不抓）、`Pending`、`Loaded(Arc<StyleSheetContents>)`、`Failed(Arc<StyleSheetContents>)`（沒抓到：一份空的，script 照樣可以加規則，元素得到 `error`）、`Skipped`（循環或太深，不抓，也不算失敗） |

`StyleSheetContents` 維持不可變的純資料：匯入的載入完，或被改了，就做一條新的 `ImportRule`、一份新的 `StyleSheetContents`，一路換到最外面的 sheet。這條路是現在改 `@media` 裡的規則時走的（`dom` 的 `set_css_rule`）。沒變的規則共用同一個 `Arc`。

`prelude` 的 `Arc` 在換新版本時不變，當成這條規則的身分：請求記著「哪個 `<link>` 或 `<style>`、哪個 `prelude`」，回應到了再從那個元素現在的內容裡找。找不到（規則刪了、元素換了內容）就丟掉。

### 2. Cascade：建 `RuleSet` 時展開

`RuleSet::add_rules_in_layer` 遇到 `Import` 時照順序：`supports` 不成立就跳過；media 不符就跳過，記下來等環境變了再算；有 `layer` 就先登記（還沒載入或失敗也登記，照規範）；有 `scope()` 就推一層 `ScopeNode`；最後遞迴加匯入的規則。這和現在的 `@media`、`@layer`、`@scope` 走同一個函式。

要另外處理的：

- **失效**：匯入的 sheet 載入完或被改了，換掉的是一整條 `Import`。`changed_rules` 用 `prelude` 認出兩邊是同一條，兩邊的 media 都符合時往裡面比，只算真的來去的規則。media 不符的不往裡面比：它的規則沒有套用，來了也不用重算。
- **`is_large_rule_list`**：算規則數時把匯入的算進去。
- **DevTools 的「哪一份 sheet」**：`RuleSet` 的規則記的是最外面的 sheet 的編號。DevTools 問的時候，從那一份開始，往它匯入的裡面找到規則為止；不在 `RuleSet` 裡加對照（原本的打算），沒開 DevTools 的頁面就不用付記憶體。
- **`@scope` 沒有寫 root 時**：是最外面那個 `<style>` 或 `<link>` 的 parent（規範的寫法）。
- **巢狀的 `scope()`**：外面的 `@import … scope()` 和裡面的都要成立。

### 3. 載入

可能有東西要抓的元素（連上文件、屬性或文字改了、匯入的 sheet 自己又有 `@import`）先列進文件的清單，task 結束後、parser 停下時再走一遍它的 `Import`，把 `Pending` 而且還沒送過的送出去；每一份回來之後再走它自己的。`<link>` 自己的請求原本是從 style 的「sheet 變了」標記去找，但同一個 task 裡 script 讓頁面排版過，標記就被拿走、請求一直不送，所以改成一起用這份清單。`<style>` 只有文字裡可能有 `@import` 時才為了載入去解析它。請求沿用 `<link>` 的那一套（`SentSheet`、`start_sheet_fetch`、`sheet_fetched`），不同的地方：

| 項目 | `@import` |
| --- | --- |
| URL 對什麼解析、Referer | 匯入它的那份 sheet 的 URL 和 referrer policy（`<style>` 是 document 的） |
| CSP | `style-src-elem`，沒有 nonce |
| CORS | 不用 CORS；別的 origin 的照樣套用，script 讀不到（`SecurityError`） |
| 編碼的 fallback | 匯入它的那份 sheet 的 |
| MIME type | `text/css`；quirks mode 的同源例外照 `<link>` |
| 擋住 render、script | 跟最外面的那個元素一樣；中間任何一層 `@import` 的 media 不符就都不擋（已決定的事項第 2 條）；script 加的不擋畫面（第 5 條） |
| 循環 | 往上走，每一層的 URL（不看 fragment）相同就不送，不算失敗 |
| 太深 | 超過 128 層就不送，不算失敗（已決定的事項第 3 條） |
| Resource Timing | `initiatorType` 是 `css` |

全部完成（包括巢狀的）才在元素上觸發 `load` 或 `error`；SVG 的 `<style>` 只有 `error`（照 Blink）。`<style>` 沒有 `@import` 時也要觸發 `load`，照 HTML 排一個 task。不能在插入時看有沒有 listener 來省：script 常常先插入 `<style>` 才設 `onload`（WPT 的 `style-load-after-mutate.html` 就是）。同一輪插入的合成一個 task，輪到時才看 listener，不讓大量插入 `<style>` 的頁面變慢。

### 4. CSSOM

- `CSSImportRule`：`href`、`media`、`styleSheet`、`layerName`、`supportsText`、`cssText`。`styleSheet` 第一次問時才做 `CSSStyleSheet` 物件，之後都是同一個；`media` 和 `styleSheet.media` 是同一個 `MediaList`。
- 匯入的 `CSSStyleSheet`：`ownerRule` 是那條規則，`parentStyleSheet` 是匯入它的，`ownerNode` 是 `null`，`href` 是解析過的 URL。規則從 sheet 移走之後 `parentStyleSheet` 是 `null`。
- 改匯入的 sheet（`insertRule`、`style.color = …`）照第 1 節換到最外面。
- `insertRule('@import …')` 收，並開始載入，插在匯入的 sheet 裡也是；來了之後，最外面的元素再觸發一次 `load` 或 `error`（和 Blink 一樣，只有插在匯入的 sheet 裡時 Blink 不觸發）；位置不對是 `HierarchyRequestError`（其他規則前面不能插到 `@import` 之前，`@import` 不能插到其他規則之後）；constructed sheet 是 `SyntaxError`。
- 條件的寫法照 Chromium：`layer`、`supports()`、`scope()` 照這個順序，`scope()` 裡的 selector 要有括號。css-cascade-6 現在的草稿比較寬（`details.md` 的「規範說的」）。

### 測試

- **單元測試**：parser（每一種條件的組合、無效的寫法、位置）、展開的順序、`changed_rules`。
- **WPT**：`css/css-cascade` 的 `import-*`、`layer-import`、`scope-import-*`，`css/CSS2` 的 `cascade-import`、`syntax`，`html/semantics/document-metadata` 的 `<style>` 和 `<link>` 事件，`content-security-policy/style-src` 和 `referrer-policy/css-integration` 裡用到的。清單在 `details.md` 的「WPT」。
- **`dom_js` 的整合測試**：載入的先後、途中刪掉或換掉規則、循環、GC（匯入的 sheet 物件比規則活得久）。
- **情境**：一份進入點接好幾份樣式的頁面，第一次畫就是對的；慢的匯入擋住第一個畫面。
- **DevTools**：由使用者手動看。

### 分階段

1. **解析、cascade、`CSSImportRule`**：內容由測試直接塞，還不載入。
2. **載入**：請求、擋住 render 和 script、循環、CSP、referrer、`load` 和 `error`、Resource Timing。做完這段，網頁就看得到效果。
3. **CSSOM 的修改和 DevTools**：改匯入的 sheet、`insertRule('@import')`、DevTools 的清單和規則的來源。
4. **重複的匯入和收尾**：待決定第 1 條選的做法、WPT 的清單、`about:demo`、文件。

## 缺點

- `CssRule` 多一種，每個把它列完的 `match` 都要加一支；忘了往匯入的 sheet 裡面走的地方不會編譯失敗，只會漏掉它的規則（例如 `@font-face`、`@property` 的收集）。第 1 段要把每個走訪規則的地方列出來檢查。
- 一份匯入載入完或被改了，最外面那份 sheet 的 `RuleSet` 要重建：每條規則約 0.15 到 0.2 µs，5000 條約 1 ms。第一次載入時擋著 render，看不到。
- `<style>` 多了 `load`、`error` 事件，之前沒觸發的頁面會開始執行那些 listener（和 Chrome 一樣）。

## 理由和其他做法

**匯入的 sheet 放在哪裡**（已決定的事項第 1 條；完整的比較在 `details.md`）。沒選的是每份匯入都當成 style 清單裡獨立的 sheet，帶著它的條件：

- 好處是索引各自獨立，改一份只重建一份。
- 代價是每份索引讓一次全部重算每個元素多約 30 ns，匿名的 layer 和巢狀的 scope 要跨索引認得彼此，cascade 順序也要新的規則。
- 只有「很大的 sheet 匯入一份常常被改的小 sheet」才划算。真的遇到時，可以只把大的那份的索引拆開，不必整個換掉。

**不做會怎樣**：用它的頁面缺字型或整頁沒有樣式，而且 script 查不出原因。

## 先例

- **Chromium**（`main`，2026-12-30 讀的原始碼）：`StyleRuleImport` 擁有匯入的 `StyleSheetContents`，`RuleSet::AddRulesFromSheet` 遞迴展開。`supports()` 不成立時照樣下載，這點不照做：規範說不能抓，Firefox 和 WebKit 也不抓。
- **WebKit**：同樣遞迴展開（`RuleSetBuilder::addRulesFromSheetContents`）；`supports()` 不成立就不送請求。
- **Firefox**：匯入的 sheet 掛在規則上，狀態分成有 sheet、還沒好、被拒絕三種（`ImportSheet`），第 1 節的 `sheet` 欄位像它。

逐項的比較在 `details.md`。

## 已決定的事項

2026-12-30，使用者決定。

1. **匯入的 sheet 掛在匯入它的規則上，建 `RuleSet` 時就地展開**：和 Blink 一樣，WebKit 和 Firefox 也這樣排進 cascade。理由：layer、scope、失效、shadow tree 共用索引的程式大多照舊，遞迴的順序就是 cascade 的順序。不選「每份匯入都是獨立的 sheet，帶著它的條件」：匿名的 layer 和巢狀的 scope 要跨索引對起來，改動大很多，只有很大的 sheet 匯入一份常常被改的小 sheet 才划算。代價是一份匯入到了或改了，要重建最外面那份的索引。
2. **media 不符的 `@import` 照抓，但不擋 render 和 script；`<link media>` 一起改成這樣**：之後視窗大小變了、列印、或 script 改了 `media` 時馬上能用，而現在的畫面不必等一份用不到的檔案。media 在送出請求時看一次。元素的 `load` 和文件的 `load` 照樣等它。
   - 不選「照抓也照擋」：照讀到的程式，Chromium 的 `@import` 是這樣（只看最外面那個元素），但畫面會等一份用不到的檔案，WPT 有一個 tentative 的測試要求不擋（`css/mediaqueries/mq-non-matching-lazy-load.tentative.html`）。
   - 不選「符合時才抓」：規範允許，也最省流量，但條件變成符合的那一刻會先閃出沒有樣式的畫面，還要在 media 重新判斷時觸發下載。
   - `<link media>` 不符時原本不擋 script，但照樣擋 render，和 Chromium 不同；`<link media="print" onload="this.media='all'">` 這種延後載入的寫法因此沒有用。
3. **匯入最多 128 層**：最外面的 sheet 是第 0 層，第 128 層的 sheet 裡的 `@import` 不送請求，也不算失敗，和循環一樣。伺服器可以讓每一份都再匯入一個新的 URL，永遠不停，而走訪匯入的程式是遞迴的：量到 1 萬層沒事、3 萬層用完 stack（`details.md` 的「匯入很多層」）。不選「不設上限」：讀過的 Chromium、WebKit 和 Firefox 的程式都沒有看到上限，但正常的網站不會到這個深度，設了只有好處。128 是 WebKit 對一份 sheet 裡巢狀規則的上限。
4. **匯入的 sheet 設 `disabled = true` 沒有效果**：讀回來是 `true`，規則照樣套用；最外面的 sheet 設了才全部不套用。理由：Firefox 162 跑起來是這樣，Chromium 和 WebKit 的程式讀起來也是（`details.md` 的「匯入的 sheet 的 `disabled`」），沒有在真的 Chrome 上跑過。不選「照規範的意思，只關掉那一份」：沒有瀏覽器這樣做，頁面在 machopo 上會和別的瀏覽器不一樣。
5. **script 加的樣式表不擋畫面，`<link>` 一起改成這樣**：只有 parser 做的元素，而且是 parser 還在跑時放進來的，才擋住 render；它們匯入的跟著它們，來得再晚也擋。理由：原本頁面畫出來之後，script 加一個 `<link>` 或用 `insertRule` 加一條 `@import`，整頁就停在原樣等它，Chromium 不會。不選「維持」：慢的樣式表會讓已經看得到的頁面看起來像當掉。
   - 和 Chromium 剩下的不同：Chromium 只擋到 `<body>` 出現之前，之後 parser 做的改成讓 parser 停下來等。machopo 的 parser 不會為了樣式表停，所以 `<body>` 裡的在 parse 期間照樣擋畫面；不擋的話，它後面的內容會先閃出沒有樣式的樣子。

## 待決定

一次問一條，在用到它的那一段開始之前。

1. **同一個 URL 匯入很多次**（第 4 段）：照 `<link>` 現在的做法各抓各的，靠 HTTP cache；或同一份 document 裡合併正在抓的，並共用解析好的內容。Blink 只合併下載，每次都重新解析。常見的情況是幾百個 shadow root 的 `<style>` 都匯入同一份。先量再決定。

## 之後的可能

- `@namespace`。
- `url()` 的 request modifier，和圖片、字型一起。
- D3 的 preload scanner 提早抓 `<style>` 裡的 `@import`。
