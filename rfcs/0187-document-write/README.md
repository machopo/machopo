# RFC 0187：`document.write`、`document.open` 和 `document.close`

- 開始日期：2026-12-10
- 狀態：🚧 已排程：2026-12-10
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

做 HTML 的 dynamic markup insertion 裡還沒有的四個成員：`document.write()`、`document.writeln()`、`document.open()`、`document.close()`。寫進去的文字放在 parser 的 insertion point（還沒讀的網路輸入之前），在 `write()` 這次呼叫裡同步 tokenize、建樹、跑它帶來的 script。做法照 Servo（和 machopo 用同一個 tokenizer，html5ever）：寫進來的文字有自己的佇列，停在 `</script>` 的 parser 由 `write()` 直接餵；被擋住沒讀完的留在那個佇列，排在網路輸入之前。寫進來的 markup 裡有定義的 custom element 先建成普通的元素，餵完再 upgrade（已決定的事項第 3 條）。

## 動機

現況：`document.write` 不存在（`docs/limitations.md` 的「Script」：「沒有 `document.write`」）。呼叫它的 script 丟 `TypeError`，後面的程式不跑。

- **真實網站**：舊網站、廣告和統計的 script、一些 polyfill 的載入方式還在用。Speedometer 3.1 沒有用到它（2026-12-10 搜過 `../third_party/speedometer` 的全部檔案，含壓縮過的 bundle，沒有一處），所以這份和效能的量測無關。
- **測試**：WPT 裡有 328 個測試檔呼叫 `document.write`、`writeln` 或 `open`（2026-12-10 數的，不含 `resources/`、`support/`），其中很多是拿它當工具在 iframe 裡造文件，測的是別的功能；專門測這四個成員的有 176 個檔案（`html/webappapis/dynamic-markup-insertion/` 的 `document-write/` 113、`document-writeln/` 2、`opening-the-input-stream/` 59、`closing-the-input-stream/` 2）。
- **越晚越難**：它要 parser 能在 script 執行途中再收輸入，是 parser 和 script 之間的結構，不是加一個成員。現在 parser 這一帶沒有別的工作在動。

目標：

- parser 執行的 script 裡的 `write`、`writeln`：寫進去的 markup 當場出現在 DOM 裡，裡面的 inline script 當場跑，外部 script 擋住 parser，順序照 HTML。
- `document.open()`、`document.close()`，和沒有 insertion point 時 `write` 隱含的 `open`（載入完成之後 `write` 會換掉整份文件）。
- 寫進別的同源文件（`iframe.contentDocument.write(…)`）。

要解決的 `docs/limitations.md` 的限制：

- 「Script」的「沒有 `document.write`：parser 和 script 透過 `RefCell` 共用 DOM，script 執行途中不能再餵 parser。」

**不在範圍內**：

- 對寫進來的文字做 preload 掃描（Blink、WebKit、Gecko 都另外有一個 tokenizer 先掃被擋住的部分，提早抓資源）：machopo 的文件 parser 本來就沒有 preload scanner。
- Blink 的 intervention（慢的網路上擋掉 `document.write` 寫進來的跨網站、擋 parser 的 script，`document_write_intervention.cc`）：Chrome 自己的政策，不是規範。
- Trusted Types（`write(TrustedHTML)`）：machopo 沒有 Trusted Types。
- `machopo:dom` 的 WIT 不加這四個成員：只給 JS。
- XML 文件：照規範丟 `InvalidStateError`，不寫進去。

## 設計概要

```html
<body>
<script>
  document.write('<p id=a>一</p>');
  // 寫進去的已經在 DOM 裡：
  console.log(document.getElementById('a').textContent);   // 一
  document.write('<script>console.log("二")<\/script><p>三</p>');
  // 「二」已經印出來，<p>三</p> 也在了
</script>
<p>四</p>   <!-- 排在「一」「三」之後 -->
```

- **parser 執行的 script 裡**：寫進去的文字接在這個 `<script>` 之後、文件其餘的內容之前。
- **寫進一個外部 script**：`document.write('<script src=a.js><\/script><p>x</p>')` 之後，`a.js` 還沒抓到，`<p>x</p>` 還不在 DOM 裡；外面這個 script 跑完，parser 等 `a.js` 跑完，才接著讀 `<p>x</p>`，再讀文件其餘的內容。
- **載入完成之後**（事件 handler、timer 裡）：`document.write('x')` 先隱含地 `document.open()`，整份文件的內容和 listener 被清掉，再寫進 `x`；要 `document.close()` 才算寫完，`load` 才會發。
- **`async`、`defer` 和 script 插入的外部 script 裡**，沒有 insertion point 時的 `write` 不做事，console 有一條警告（HTML 的 ignore-destructive-writes counter）。
- **custom element 的 constructor 裡**：四個成員都丟 `InvalidStateError`。

## 詳細設計

### 現況：擋住它的是什麼

`docs/limitations.md` 寫的理由（「透過 `RefCell` 共用 DOM」）已經不準確。現在的結構（2026-12-10 讀的）：

- 文件的 parser（`html::parser::Parser`）每碰到一個 `</script>` 就停下來、回到呼叫它的 `dom_api::document_loader::parse`；script 由 `parse` 執行，執行期間 parser 放在那個 frame 的 `DocumentLoader` 裡，沒有人借著它。這和 Servo 一樣，和 Blink 不同（Blink 的 parser 在 script 執行時還在 call stack 上）。
- 真正的障礙在 sink 要的 host：parser 每一次 run 要借走整個 engine（`Parser::resume(host: Box<dyn ScriptEngine>)`），sink 透過它借 DOM、建 custom element。script 執行途中 engine 正被那個 script 借著，`write()` 這次呼叫手上只有 callback 的 host（`dom_api::ScriptHost`，例如 `dom_js` 的 `Host { scope }`），它借著 V8 的 scope，不是 `'static`，放不進 sink 的 `RefCell<Option<Box<H>>>`。
- sink 已經有不用 host 的模式：整份一次 parse 的文件（`parse_document`）用 `scoped_tls` 借 DOM（`lend`），這時它不當場建 custom element（`is_defined` 回 false），也不跑插入留下的 reaction。

### 輸入流

`Parser` 多一個佇列 `written`（html5ever 的 `BufferQueue`），位置在 insertion point 和網路輸入 `input` 之間：

```text
| …已經 tokenize 的… | written（script 寫進來、還沒讀完的） | input（網路來的） |
                      ^ insertion point
```

- `Parser::resume` 先餵 `written`，空了才餵 `input`。
- 新的 `Parser::write(dom, text)`：`text` 放進一個這次呼叫自己的佇列，借 DOM（現有的 `lend`）餵 tokenizer，回報停在哪裡：讀完了，或停在一個 `</script>`（帶著還沒讀的剩餘）。沒讀完的剩餘由呼叫的一方決定接著餵，還是放進 `written` 的尾端。

這是 Servo 的 `script_input` / `network_input`（`components/script/dom/servoparser/mod.rs` 的 `write`、`resume_with_pending_parsing_blocking_script`）。Blink 和 WebKit 用一條分段的字串加 stack 上的 `InsertionPointRecord`，效果一樣（`details.md`）。

### `write` 的步驟

寫在 `dom_api`，對 `ScriptHost` 泛型（和 engine 無關）；`dom_js` 只加宣告。

1. 文件不是 HTML 文件，或它的 throw-on-dynamic-markup-insertion counter 大於 0：丟 `InvalidStateError`。
2. 文件的 active parser was aborted：回傳。
3. 遞迴深度超過 21（Blink 和 WebKit 的 `kCMaxWriteRecursionDepth`；Gecko 是 20）：回傳。
4. 沒有 insertion point（文件沒有 parser，或 parser 的 script nesting level 是 0 且不是 script 建的）：
   - ignore-destructive-writes counter 大於 0，或 unload counter 大於 0：回傳（前者加一條 console 警告，文字照 Chrome）。
   - 否則跑 `open` 的步驟（第 2 階段）。
5. parser 已經有 pending parsing-blocking script（這次 script 先前寫進了一個外部 script）：文字放進 `written` 的尾端，回傳。
6. 否則餵 tokenizer，迴圈：
   - 讀完：回傳。
   - 停在 `</script>`：script nesting level 加一，「prepare the script element」；inline 的當場執行（`ScriptHost::run_classic_script`，它裡面可以再 `write`）；nesting level 減一。之後如果文件有了 pending parsing-blocking script（外部 script，或被樣式表擋住的 inline script），剩餘的放進 `written` 的尾端、回傳；否則接著餵。
   - 每次停下來都先跑插入留下的 custom element reaction 和 iframe 接上的步驟（現有的 `invoke_left_ce_reactions` 那條路），script 才看得到。

`writeln` 是同一條路，文字後面加一個 `\n`。多個引數先接成一個字串。

外面那個 script 跑完之後，`document_loader::parse` 照舊：看到 `loader.blocking` 就等它、執行它，再 `resume`，這時先讀到的是 `written`。

### 文件上多的狀態

放在 `dom` 的文件資料（Blink 放在 `Document`）：

- **ignore-destructive-writes counter**：執行外部 script 或 module script 期間加一（HTML 的「execute the script element」）。
- **throw-on-dynamic-markup-insertion counter**：custom element 的 constructor 和 reaction 執行期間加一。
- **write 的遞迴深度**。
- **active parser was aborted**：parser 被中止時設，`open` 成功時清掉。

parser 的 **script nesting level** 和 **pause flag** 放在 `DocumentLoader`（`blocking` 有沒有東西就是 pause flag）。

### 寫進來的 custom element

`write` 餵 tokenizer 時借的是 DOM，不是 engine，sink 走它現有的沒有 host 的模式（已決定的事項第 3 條）：

- 有定義的 custom element 先建成還沒定義的元素，插進文件時排一個 upgrade 的 reaction。
- 插入留下的 reaction 和 iframe 接上的步驟不在 sink 裡跑；這次餵停下來（停在 `</script>`，或讀完）時由 `write` 的迴圈跑，在 script 被 prepare 之前、`write` 回傳之前。中間沒有 script 會跑，所以 script 看到的順序不變。

和規範、四個實作的差別只在 callback 的時機：constructor 和 `connectedCallback` 跑的時候，同一段 markup 後面的節點已經建好，屬性和子節點已經在了（規範是 constructor 先跑、當時沒有屬性和子節點，`connectedCallback` 在子節點之前）。這和「定義比元素晚到」時的 upgrade 一樣。文件的 parser 平常那條路不變，照舊當場建。

### `open` 和 `close`（第 2 階段，細節那時再定）

- **`open()`**：照 HTML 的「document open steps」：檢查（同源、parser 正在執行 script 時不做事、unload counter、aborted）；停掉進行中的導覽；拿掉文件和所有節點的 listener；清空文件；文件的網址換成呼叫的一方的；建一個 **script 建的 parser**（一個沒有網路輸入的 `DocumentLoader`，insertion point 永遠有定義）；`readyState` 回到 `loading`。
- **`close()`**：只對 script 建的 parser 有作用：標記輸入結束；沒有 pending parsing-blocking script 就把剩下的讀完，走「the end」（`readyState` 是 `interactive` 的部分同步，其餘的照現有的 parse task 在 engine 那一層接著做：deferred script、`DOMContentLoaded`、`load`）。
- **三個引數的 `open(url, name, features)`**：轉給 `window.open`。
- **沒有 frame 的文件**（`createHTMLDocument`、`DOMParser` 的）也能 `open`、`write`：`DocumentLoader` 現在是照 frame 存的，這種文件的 parser 放哪裡，第 2 階段開始前決定。

### 行號

html5ever 的 tokenizer 每讀到一個換行就把行號加一，寫進來的文字也算，之後網路來的 script 的行號會多出來（Blink 用 `SetExcludeLineNumbers`，Gecko 在餵之前存、之後還原）。html5ever 沒有設定行號的方法；sink 自己記「寫進來的文字佔了幾行」，回報行號時扣掉。寫進來的 script 的行號，用寫它的那次呼叫當時的行號。

### 測試

- **`html` 的單元測試**（`crates/html/tests/it/`）：`Parser::write` 的順序：寫進去的在網路輸入之前；停在 `</script>` 時剩餘的不丟；`written` 先於 `input`；行號不被寫進來的換行推動。
- **`dom_api` / `dom_js` 的測試**：上面「`write` 的步驟」每一條各一個（丟的例外、不做事的情況、巢狀的 script、外部 script 擋住後的順序、遞迴深度）。
- **WPT**：`html/webappapis/dynamic-markup-insertion/` 的 `document-write/`、`document-writeln/`（第 1 階段），`opening-the-input-stream/`、`closing-the-input-stream/`（第 2 階段），逐項和 Chrome 的結果比。已經在清單裡、因為測試檔自己用了 `document.write` 而失敗的測試，重新產生預期結果。
- **mutation test**：每個階段對新的行為跑。
- 不排效能的量測（Speedometer 沒有用到它）；文件的 parser 那條熱路只多「`written` 是不是空的」一個檢查。

### 分階段

1. **parser 執行的 script 裡的 `write` 和 `writeln`**：輸入流、`write` 的步驟、文件上的 counter、行號。沒有 insertion point、又該隱含 `open` 的情況留到第 2 階段；這一階段不單獨 merge（已決定的事項第 2 條）。
2. **`open`、`close` 和 script 建的 parser**：含隱含的 `open`、寫進別的同源文件、沒有 frame 的文件。做完和第 1 階段一起 merge。
3. **收尾**：三個引數的 `open`、WPT 全部對過、重新產生受影響的預期結果、文件。

## 缺點

- parser 多一個佇列和一個入口；`document_loader` 的「停在 script」那一段要能從兩個地方走（engine 的 parse 迴圈，和 `write` 的迴圈），兩邊的規則（microtask checkpoint、nesting level、誰能擋）不一樣，容易改一邊忘一邊。
- `open` 會清掉整份文件並換 parser，牽動 frame 的載入狀態（`load` 什麼時候發、進行中的導覽），是這份裡風險最大的部分。
- `write` 寫進來的、有定義的 custom element，callback 的時機和四個實作不同（已決定的事項第 3 條），記成限制；WPT 的 `custom-elements/parser/parser-constructs-custom-element-in-document-write.html` 的第二個子測試預期失敗。

## 理由和其他做法

- **為什麼照 Servo**：同一個 tokenizer，「停在 `</script>` 就回到呼叫的一方」的結構 machopo 已經是了，只差寫進來的佇列。Blink / WebKit 的 `InsertionPointRecord` 是為了 parser 還在 stack 上時切開輸入，machopo 沒有這個情況。
- **延後到 script 跑完再 parse**（不同步）：不可行，頁面寫完馬上就 `getElementById` 是最常見的用法。
- **不做**：呼叫 `document.write` 的 script 繼續丟 `TypeError`，連帶它後面的程式都不跑。

**寫進來的 custom element 怎麼建**（已決定的事項第 3 條選甲）。四個實作都當場呼叫 constructor、當場跑插入留下的 reaction（`details.md` 的「寫進來的 custom element」），WPT 有一個測試測它。考慮過的做法：

- 甲：先建成未定義的元素，這次餵完再 upgrade。不加機制。和四個實作都不同：`connectedCallback` 在子節點接上之後才跑（那個測試的第二個子測試會失敗，第一個會過），constructor 跑的時候屬性已經在了。記成限制。
- 乙：sink 在 `write` 裡也拿得到能跑 script 的 host，當場呼叫 constructor、當場跑 reaction，和四個實作一樣。難處是 sink 活得比任何一次呼叫久，而 `write` 手上的 host 借著 V8 的 scope，html5ever 的函式又沒有位置把它一路傳進 sink：要一個「把借來的 host 在一段範圍內交給 sink、出了範圍就拿不到」的旁路，這在 safe Rust 裡寫不出來。三個來源：
  - 乙一：外部 crate `scoped-tls-hkt`（從 `scoped-tls` 改的，作者不同；888 行）。
  - 乙二：自己在 `html` 寫一個只給 `ParserHost` 用的格子（約 40 行，兩處 `unsafe`，Miri 跑得動），`unsafe` 的規則從兩個 crate 改成三個。
  - 乙三：`bindings` 提供一個從 callback 裡重新進入 isolate 的憑證（`unsafe` 在允許的 crate 裡，和 `devtools.rs` 現有的寫法同類），`dom_js` 用它做一個自己擁有的 host 交給 sink。
- 丙：sink 不呼叫 constructor，讓 parser 停下來、回到呼叫的一方去建（WebKit 的做法）。sink 碰到有定義的 custom element 時記下「要建什麼、要插在哪」，把還沒讀的輸入收走，tokenizer 就在這個 token 之後回傳（`details.md` 的「寫進來的 custom element」）；`write` 的迴圈手上有能跑 script 的 host，呼叫 constructor、設屬性、插進去、跑 reaction，再把收走的輸入放回去接著餵。不用 `unsafe`、不加 crate、規則不變；時機和四個實作一樣（constructor 跑的時候沒有屬性、還沒接上，`connectedCallback` 在子節點之前）。文件的 parser 平常的那條路也可以改成這樣，sink 就完全不需要 engine，「engine 整個交出去、跑完拿回來」可以拿掉。代價：sink 多記一筆延後的插入；靠 html5ever「佇列空了就回傳」的行為，要有測試守著。

完整的比較在 `details.md`。

## 先例

四個實作都從原始碼讀（2026-12-10 的 `main`），逐項在 `details.md`：

- **Blink**（`Document::write`、`HTMLDocumentParser::insert`、`HTMLInputStream`、`HTMLParserScriptRunner`）：照做檢查的順序、遞迴深度 21、console 警告的文字；不照做 preload 掃描和 intervention。
- **WebKit**（`Document::write`、`HTMLDocumentParser::insert`）：和 Blink 同一套結構。
- **Gecko**（`Document::WriteCommon`、`nsHtml5Parser::Parse`）：網路輸入在另一條 thread 上 tokenize，`document.write` 用 main thread 上自己的 tokenizer，用 key 標記每個 script 留下的緩衝；machopo 沒有另一條 thread，不需要。
- **Servo**（`ServoParser::write`）：輸入流的模型照它。

## 已決定的事項

2026-12-10 確認：

1. **`open` / `close` 放在這份**（第 2 階段），不另開一份：它們和 `write` 是同一個輸入流的模型，沒有 insertion point 時的 `write` 也要靠 `open`。
2. **第 1 階段不單獨 merge**：等第 2 階段做完一起，`main` 上不出現「載入完成後的 `write` 不做事」的中間狀態。
3. **寫進來的 markup 裡有定義的 custom element，先建成未定義的元素，這一段餵完再 upgrade**（「理由和其他做法」的甲）。不選乙（把能跑 script 的 host 送進 sink：外部 crate 或自己的 `unsafe`）和丙（讓 parser 停下來回到外面建：靠 html5ever 沒有保證的行為）：兩者都是為了「`document.write` 寫出一個當時已經有定義的 custom element」這一個少見的組合付長期的代價，而甲的行為就是每個 custom element 本來就要應付的 upgrade，元素最後是對的 instance、callback 都會跑，只差先後。輸入流的設計三者相同，之後真的需要時換成丙或乙不用重做。

## 待決定

無。

## 之後的可能

- 寫進來的 custom element 當場建：已決定的事項第 3 條沒選的做法（丙優先）；或向 html5ever 提一個正式的介面，讓 sink 能要求 tokenizer 在目前的 token 之後停下來（草稿先在本地寫給人審核）。
- 對寫進來、被擋住的文字做 preload 掃描（要先有文件的 preload scanner）。
- `machopo:dom` 的 WIT 加這四個成員。
