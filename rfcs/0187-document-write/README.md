# RFC 0187：`document.write`、`document.open` 和 `document.close`

- 開始日期：2026-12-10
- 狀態：✅ 已完成：2026-12-11
- 細節：`details.md`
- 進度：`progress.md`

## 摘要

做 HTML 的 dynamic markup insertion 裡還沒有的四個成員：`document.write()`、`document.writeln()`、`document.open()`、`document.close()`。寫進去的文字放在 parser 的 insertion point（還沒讀的網路輸入之前），在 `write()` 這次呼叫裡同步 tokenize、建樹、跑它帶來的 script。做法照 Servo（和 machopo 用同一個 tokenizer，html5ever）：寫進來的文字有自己的佇列，停在 `</script>` 的 parser 由 `write()` 直接餵；被擋住沒讀完的留在那個佇列，排在網路輸入之前。寫進來的 markup 裡有定義的 custom element 先建成普通的元素，餵完再 upgrade（已決定的事項第 3 條）。`open()` 換一個 script 建的 parser，把文件的網址換成呼叫的一方的、停掉 frame 進行中的導覽；三個引數的 `open()` 是 `window.open()`。對 WPT 時另外做了一件相關的事：頁面要求的導覽送出去時，當場中止目前的文件（已決定的事項第 11 條）。

驗收結果在 `progress.md`，還在的限制在 `docs/limitations.md` 的「Script」。

## 動機

做之前：`document.write` 不存在（`docs/limitations.md` 的「Script」當時寫「沒有 `document.write`」）。呼叫它的 script 丟 `TypeError`，後面的程式不跑。

- **真實網站**：舊網站、廣告和統計的 script、一些 polyfill 的載入方式還在用。Speedometer 3.1 沒有用到它（2026-12-10 搜過 `../third_party/speedometer` 的全部檔案，含壓縮過的 bundle，沒有一處），所以這份和效能的量測無關。
- **測試**：WPT 裡有 328 個測試檔呼叫 `document.write`、`writeln` 或 `open`（2026-12-10 數的，不含 `resources/`、`support/`），其中很多是拿它當工具在 iframe 裡造文件，測的是別的功能；專門測這四個成員的有 176 個檔案（`html/webappapis/dynamic-markup-insertion/` 的 `document-write/` 113、`document-writeln/` 2、`opening-the-input-stream/` 59、`closing-the-input-stream/` 2）。
- **越晚越難**：它要 parser 能在 script 執行途中再收輸入，是 parser 和 script 之間的結構，不是加一個成員。現在 parser 這一帶沒有別的工作在動。

目標：

- parser 執行的 script 裡的 `write`、`writeln`：寫進去的 markup 當場出現在 DOM 裡，裡面的 inline script 當場跑，外部 script 擋住 parser，順序照 HTML。
- `document.open()`、`document.close()`，和沒有 insertion point 時 `write` 隱含的 `open`（載入完成之後 `write` 會換掉整份文件）。
- 寫進別的同源文件（`iframe.contentDocument.write(…)`）。

解決的 `docs/limitations.md` 的限制：

- 「Script」的「沒有 `document.write`：parser 和 script 透過 `RefCell` 共用 DOM，script 執行途中不能再餵 parser。」

**不在範圍內**：

- 對寫進來的文字做 preload 掃描（Blink、WebKit、Gecko 都另外有一個 tokenizer 先掃被擋住的部分，提早抓資源）：machopo 的文件 parser 本來就沒有 preload scanner。
- Blink 的 intervention（慢的網路上擋掉 `document.write` 寫進來的跨網站、擋 parser 的 script，`document_write_intervention.cc`）：Chrome 自己的政策，不是規範。
- Trusted Types（`write(TrustedHTML)`）：machopo 沒有 Trusted Types。
- `machopo:dom` 的 WIT 不加這四個成員：只給 JS。
- XML 文件：照規範丟 `InvalidStateError`，不寫進去。
- `window.stop()`，和 `open()` 停導覽時中止文件自己的請求（已決定的事項第 12 條）。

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
- **`async`、`defer` 和 script 插入的外部 script 裡**，沒有 insertion point 時的 `write` 不做事（HTML 的 ignore-destructive-writes counter）。規範和 Chrome 另外在 console 留一條警告，machopo 沒有（`dom_api` 沒有留 console 訊息的路，記成限制）。
- **custom element 的 constructor 裡**：四個成員都丟 `InvalidStateError`。

## 詳細設計

### 做之前：擋住它的是什麼

`docs/limitations.md` 當時寫的理由（「透過 `RefCell` 共用 DOM」）已經不準確。動手之前的結構（2026-12-10 讀的）：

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

寫在 `dom_api`（`document_loader/dynamic_markup.rs`），對 `ScriptHost` 泛型（和 engine 無關）。成員的 script host（`FrontHost`）原本只轉交「呼叫 callback」那一類的事，`write` 另外需要兩件，各加一個轉交（`dom_js` 的實作都是現有的函式）：跑一個 classic script（`run_classic_script`）、開始抓一個 module graph（`start_module_graph`）。iframe 接上的步驟不用另外呼叫：engine 每次要跑 script 之前本來就先跑它們（mutation test 確認：多加的那個呼叫拿掉之後測試照過，所以拿掉了）。

1. 文件是 XML 文件，或它的 throw-on-dynamic-markup-insertion counter 大於 0：丟 `InvalidStateError`。machopo 用 HTML parser 讀 XHTML 文件，文件的旗標是 HTML 的，所以另外看 content type 是不是 `application/xhtml+xml`。
2. 文件的 active parser was aborted：回傳。
3. 沒有 insertion point（文件沒有 parser，或 parser 的 script nesting level 是 0 且不是 script 建的）：
   - ignore-destructive-writes counter 大於 0，或 unload counter 大於 0：回傳。
   - 否則跑 `open` 的步驟（隱含的 `open`，連同同源檢查：entry 文件和它不同源就丟 `SecurityError`）。打開之後文件還是沒有 parser（沒有 frame 顯示它）：回傳。
4. 遞迴深度超過 21（Blink 和 WebKit 的 `kCMaxWriteRecursionDepth`；Gecko 是 20）：回傳。照 Blink 的順序放在 insertion point 之後（深度只算寫得進去的呼叫），也照它「一旦太深，到最外層的呼叫回傳為止都不寫」。
5. parser 已經有 pending parsing-blocking script（這次 script 先前寫進了一個外部 script）：文字放進 `written` 的尾端，回傳。
6. 否則餵 tokenizer，迴圈：
   - 讀完：回傳。
   - 停在 `</script>`：script nesting level 加一，「prepare the script element」；inline 的當場執行（`ScriptHost::run_classic_script`，它裡面可以再 `write`）；nesting level 減一。之後如果文件有了 pending parsing-blocking script（寫進來的外部 script），剩餘的放進 `written` 的尾端、回傳；否則接著餵。寫進來的 inline script 不等樣式表：HTML 的「prepare the script element」只讓 script nesting level 不大於 1 的 parser 的 inline script 被樣式表擋住，寫進來的 script 在 prepare 時是 2 以上。
   - 每次停下來都先跑插入留下的 custom element reaction（每次插入留下一個 element queue，照先後一個一個跑），script 才看得到；iframe 接上的步驟由 engine 在跑下一個 script 之前跑。

「prepare the script element」之後怎麼處理（等它、排到 parse 完、不等）和 `document_loader::parse` 是同一個函式（`stopped_at_script`），engine 和 callback 的 script host 各實作它要的四件事（`ParserScripts`）。

`writeln` 是同一條路，文字後面加一個 `\n`。多個引數先接成一個字串。

外面那個 script 跑完之後，`document_loader::parse` 照舊：看到 `loader.blocking` 就等它、執行它，再 `resume`，這時先讀到的是 `written`。

### 文件上多的狀態

放在 `dom` 的文件資料（Blink 放在 `Document`）：

- **throw-on-dynamic-markup-insertion counter**：parser 建 custom element 期間加一（constructor 和它的 reaction）；`write` 跑寫進來的元素的 upgrade 時也加一。
- **write 的遞迴深度**，和「太深了」的旗標。
- **ignore-destructive-writes counter**：執行外部 script 或 module script 期間加一（HTML 的「execute the script element」）。它只決定沒有 insertion point 時要不要隱含 `open`。
- **active parser was aborted**：parser 被中止時設（body 沒收完就停：使用者按停止、載入失敗），之後不清掉（Blink 的 `ignore_opens_and_writes_for_abort_`、WebKit 的 `m_activeParserWasAborted` 也都不清）：這份文件之後的 `open` 和 `write` 都不做事。
- **iframe load in progress**、**mute iframe load**：見下面的「`open` 和 `close`」。

parser 的 **script nesting level** 和 **pause flag** 放在 `DocumentLoader`（`blocking` 有沒有東西就是 pause flag）。

### 寫進來的 custom element

`write` 餵 tokenizer 時借的是 DOM，不是 engine，sink 走它現有的沒有 host 的模式（已決定的事項第 3 條）：

- 有定義的 custom element 先建成還沒定義的元素，插進文件時排一個 upgrade 的 reaction。
- 插入留下的 reaction 和 iframe 接上的步驟不在 sink 裡跑；這次餵停下來（停在 `</script>`，或讀完）時由 `write` 的迴圈跑，在 script 被 prepare 之前、`write` 回傳之前。中間沒有 script 會跑，所以 script 看到的順序不變。
- 跑這些 reaction 期間，文件的 throw-on-dynamic-markup-insertion counter 加一：constructor 裡的 `document.write` 照規範丟 `InvalidStateError`。這也蓋到 `connectedCallback`（規範那裡不丟）：upgrade 和它排的 callback 是同一個 element queue 一起跑的，分不開。

和規範、四個實作的差別只在 callback 的時機：constructor 和 `connectedCallback` 跑的時候，同一段 markup 後面的節點已經建好，屬性和子節點已經在了（規範是 constructor 先跑、當時沒有屬性和子節點，`connectedCallback` 在子節點之前）。這和「定義比元素晚到」時的 upgrade 一樣。文件的 parser 平常那條路不變，照舊當場建。

### `open` 和 `close`

script 建的 parser 就是文件的 `DocumentLoader` 換一個新的 `Parser`：loader 上多三個欄位。`script_created`（HTML 的 script-created parser：不收 body、nesting level 是 0 時也有 insertion point、由 `close()` 結束）、`end_pending`（`close()` 已經同步收完尾，剩下的在它排的 task 裡）、`generation`（`open()` 每換一次 parser 加一，讓正在跑的那一輪 parser 知道自己已經被換掉）。

**`open()`**（frame 自己的文件）照 HTML 的「document open steps」，依序：

1. XML 文件、throw-on-dynamic-markup-insertion counter 大於 0：`InvalidStateError`。
2. 文件和 **entry realm** 的文件不同源：`SecurityError`（同源，不是 same origin-domain：靠 `document.domain` 拿得到的文件不能 `open`）。entry realm 用 `window.open` 的 URL 那個引數既有的寫法取：引數型別在取引數時要 front 記下 entry realm 的視窗（`Front::prepare_entry_window`），operation 裡讀出它的文件。
3. 文件的 parser 正在執行 script（nesting level 大於 0）、文件正在 unload：不做事，回傳文件。
4. 拿掉 listener 和 handler：文件的每個 shadow-including inclusive descendant，和它的視窗（`Cx::erase_document_listeners`）。
5. 清空文件（`replace_all`）。
6. 文件的載入狀態重設（`Cx::open_document`）：`readyState` 是 `loading`，`DOMContentLoaded`、`load` 排了沒、載入結束了沒都回到還沒；不再是初始的 `about:blank`；no-quirks mode。frame 的 `initial` 也清掉（之後導覽到同源的文件不重用 `Window`，Blink 的 `FrameLoader::DidExplicitOpen`）。
7. loader 換上新的 parser（`DocumentLoader::reopen`；frame 沒有 loader 時建一個，`DocumentLoader::opened`）：舊的輸入、舊 parser 在等的 script 和排在 parse 完之後的 deferred script 都丟掉，它們的 pending script 放掉（文件的 `load` 不再等它們）。scripting 開不開照文件的 sandbox，和第一個 parser 一樣。

`open()` 換掉 parser 之後，舊的東西怎麼停：

- **還在路上的 body**：`body_data`、`body_ended` 對 script 建的 parser 不做事。
- **舊 parser 排的 parse task、`close()` 排的收尾 task**：loader 的 `parse_task` 清掉，task 來的時候找不到 loader，不做事。
- **正在跑的那一輪 parser**（`document_loader::parse`）：`open()` 只可能在它的兩個 microtask checkpoint 裡發生（`</script>` 之後、建 custom element 之前），那之後比對 `generation`，不同就停，不把舊的 parser 放回 loader。建 custom element 之前那一個是在 tokenizer 的那一輪中間，那一輪剩下的 token 會進已經被清掉的舊節點，不在文件裡。
- **已經排了的 `load` task**：`open_document` 把「`load` 排了」清掉，task 來的時候看到就不做事；`load` 的 listener 裡 `open()` 的話，task 的後半（iframe 的 `load`、載入結束）也不做。
- **deferred script 裡 `open()`**：跑完 deferred script 之後再看一次載入狀態，已經回到 `loading` 就不發 `DOMContentLoaded`。

一個要留意的地方：子 frame 的初始 `about:blank` 沒有自己的 loader（browser 那一側的），子資源是靠「它是初始的 `about:blank`」沿著建立它的文件往上找。`open()` 把那個旗標清掉之前，`open_document` 先把找到的 loader 記到文件自己身上，不然它之後送的請求 browser 不認得、會把 renderer 結束掉（WPT 的 `open-with-defer-script-during-initial-about-blank-load.html` 抓到）。

**`close()`**：XML 文件和 counter 同樣丟；文件沒有 script 建的 parser 就不做事；否則標記輸入結束，能收尾就收尾（`end_if_closed`）：

- **當場收尾**（parser 沒有在執行 script、沒有在等 script）：先排一個 task，再讓 parser 讀到結尾（`Parser::close`，只借 DOM）、`readyState` 變 `interactive`（`readystatechange` 在 `close()` 裡發）。task 裡做剩下的「the end」：deferred script、`DOMContentLoaded`、`load`，走現有 parse 結束的那條路（已決定的事項第 5 條）。task 先排，是因為 `readystatechange` 的 listener 可能再 `open()`：那時 task 已經不是這個 loader 的。
- **parser 正在執行 script**（寫進來的 script 裡呼叫 `close()`）：只標記。那個 script 是 `write` 的迴圈跑的，就在最外層的 `write` 回傳之前收尾（寫進來、排在那個 script 之後的文字先讀完）；是 `parse` 跑的（等到的外部 script），`parse` 接著讀到「輸入結束」就照平常的路收尾。Blink 的 `HTMLDocumentParser::AttemptToEnd` 也是在執行 script 時延後。
- **parser 在等 script**：只標記；script 來了之後 `parse` 跑它、讀完剩下的、收尾。

**寫進 script 建的 parser**：insertion point 在 parser 還在時都有定義。不是 parser 的 script（timer、事件）寫進來的 inline script，照規範會被擋 script 的樣式表擋住（那時 nesting level 是 1）：`write` 回傳，parser 等樣式表，之後照「等 script」的路接著跑。parser 自己的 script 寫的（nesting level 大於 1）照上面「`write` 的步驟」，當場跑。

`write` 的迴圈在 prepare 每個寫進來的 script 之前，先送出它前面的 `<link>` 的樣式表的請求（`ScriptHost::send_sheet_fetches`，成員的 script host 多一個轉交；`parse` 在每個 script 之前做的同一件事）。樣式表要送出請求才算「擋 script」，少了這一步，一次寫進 `<link rel=stylesheet>` 和後面的 inline script 時（`open(); write(整頁); close()` 的常見寫法），請求要到 script 回傳之後才送，那個 script 不會等它。mutation test 抓到的：拿掉「nesting level 大於 1」那個條件沒有測試失敗，追下去才發現條件的另一半在同一次呼叫裡從來不成立。

**entry realm 的修正**：engine 呼叫事件 listener 時原本沒有進入 callback 的 realm，V8 的 entered context 是發事件的那個 task 的（例如 iframe 的 `load` 是在子文件的 task 裡發的），不是 listener 的。HTML 的「prepare to run a callback」和 Blink 都是進入 callback 的 realm。上層的 function 聽 iframe 的 `load`、在裡面 `open` 子文件時，同源檢查因此看錯對象（WPT 的 `document_domain_setter.html` 抓到）。現在 engine 呼叫任何一種 callback 之前，callback 的 realm 和目前的不同就先進入它（`dom_js` 的 `in_realm_of`，已決定的事項第 8 條）：事件 listener（engine 發的和 script `dispatchEvent` 的都是）、timer、`requestAnimationFrame`、四種 observer、`requestIdleCallback`、geolocation、`toBlob`、custom element 的 lifecycle callback。

**文件的網址和進行中的導覽**（已決定的事項第 6、7 條）：`open_document` 清空文件之後，

- 文件的網址換成 entry 文件的（entry 是別的文件時；拿掉 fragment）。entry 是它自己時不變。
- 經過現有「frame 的導覽」那條路（`FrameNavigation::DocumentOpened`）告訴 renderer，renderer 送 `RendererHostMsg::DidOpenDocumentInputStream { frame, url }`（`url` 沒有：網址沒變）。
- Browser 不知道的兩種導覽在 renderer 這邊當場取消：文件還沒跑的 `javascript:` 網址（`Cx::cancel_javascript_urls`，Blink 的 `CancelPendingJavaScriptUrls`），和 iframe 的 `src` 是 `javascript:` 網址時 renderer 自己要 commit 的空文件（frame 上的 `Pending::Here`）。
- Browser 收到之後：有網址就檢查、記到 frame tree 和目前的 session history entry（entry 的 state 留著）；然後把這個 frame 進行中、由頁面要求的導覽拿掉（`FrameTree::take_renderer_navigation`），照停止鍵的做法告訴 session history 和 renderer（`NavigationDropped`）。Browser 自己發起的（網址列、上一頁）不停。

Browser 對網址的檢查（`FrameTree::did_open_document`，不過就是 bad message、結束 renderer）：

- 指得出 origin 的網址（`http:`、`https:`、`blob:`……）：origin 要和 frame 的文件相同。
- `about:blank`、`about:srcdoc`：一律可以（它們不指 origin，載入它們也拿不到別人的東西）。
- 其他不指 origin 的（`file:`、`data:`、Browser 自己的 `about:` 頁面）：這棵 frame tree 裡要有一個 origin 相同的文件正在那個網址（不比 fragment）。frame 的網址是它重新載入時要載的，所以不能讓 renderer 隨便填一個 `file:`。

renderer 這邊配合最後一條：entry 文件的網址不指 origin、而且 entry 在別的 page（例如 `file:` 的頁面寫進它開的彈出視窗）時，文件的網址不換（Browser 沒辦法確認，換了會被當成 bad message）。記成限制。

DOM 裡沒有「還排著的導覽請求」要丟：請求在要求它的那個操作結束時就交給 renderer 送出去了（`update_navigations`），`open()` 被呼叫時一律已經在 Browser 那邊。renderer 要求的導覽在要求它的那個 task 結束之前不會 commit（cancellation window），所以同一個 task 裡先導覽再 `open()` 一定停得掉；之後的 task 才 `open()`，commit 已經送出的話是它贏。

沒有做的：規範在停掉導覽時也中止文件自己的請求（XHR 的 `abort`、`fetch` 被拒絕、圖片不再載入）。machopo 沒有「中止一份文件」這件事（停止鍵也只停 body），記成限制（已決定的事項第 12 條、「之後的可能」）。

**mute iframe load**（已決定的事項第 9 條）：文件上兩個旗標，照規範的名字。發 iframe 元素的 `load` 的三個地方都走 `lifecycle::fire_iframe_load`（HTML 的 iframe load event steps）：子文件的「mute iframe load」設著就不發；否則設「iframe load in progress」、發事件、清掉。`Cx::open_document` 看到「iframe load in progress」設著就設「mute iframe load」。子文件自己的 window 的 `load` 不受影響。

**沒有 frame 顯示的文件**（已決定的事項第 4 條；`createHTMLDocument`、`DOMParser` 的 HTML 文件，和 frame 已經移除或已經換成別的文件的）走另一條比較短的路，因為它不跑 script、不收 body、沒有東西擋它：

- **`open()`**：同樣的檢查（XML、custom element、同源）之後，listener 清掉、子節點拿掉、`readyState` 變 `loading`，建一個不跑 script 的 parser（`<noscript>` 裡的是 markup）。文件的網址不變、不通知 Browser（規範只在 fully active 時換網址）。
- **parser 放在哪**：打開它的那個 frame 的 `LocalFrame` 上的一張小表（文件的編號、parser）；entry 文件不在 frame 裡時（移除了的 iframe 的 function 被呼叫），放在建立這份文件的視窗的 frame。兩者都不在 frame 裡就不打開。那個 frame 換文件或被移除時 `LocalFrame` 整個換掉，表跟著釋放，不用另外寫釋放的程式；之後有人再 `write`，就是沒有 insertion point、重新隱含 `open`。
- **`write()`**：整段當場讀完；碰到寫進來的 `</script>` 不停（script 不跑），接著讀。
- **`close()`**：parser 讀到結尾、從表裡拿掉，`readyState` 同步變 `interactive`；`DOMContentLoaded` 和 `complete` 在一個 task 裡（DOM 的 element task，排在文件的 relevant window：建立它的視窗），沒有 `load`（規範：browsing context 是 null 就到此為止）。task 來的時候文件已經被重新打開就不做。frame 已經移除的文件，它的視窗的 task 不再跑，所以停在 `interactive`（規範的 task 也只在 fully active 的文件跑）。

### 三個引數的 `open`

`open(url, name, features)` 轉給文件的視窗的 `window.open`（表裡是 `open` 的第二個形式，照引數的個數選，第三個是 `undefined` 也算；回傳視窗或 null）。文件不是 fully active（沒有視窗，或它的 frame 已經顯示別的文件、被移除）丟 `InvalidAccessError`。Blink（`Document::open(isolate, url, name, features)`：`!domWindow()` 就丟）、WebKit（`openForBindings`：`!m_domWindow`）和 Gecko（`Document::Open`：沒有 inner window）都一樣，讀原始碼。

### 導覽送出去時中止文件

已決定的事項第 11 條。`history::update_navigations` 送出 script 要求的導覽（`To`、`Post`、`Reload`，host 的 client 收下、記成 `Pending::Sent`）之後，和 `frame_ops::navigate_child`（父文件設 `<iframe src>`）送出之後，呼叫 `document_loader::abort_for_navigation`。它看文件的 `LoadProgress`：

- `load` 已經排了或結束了的：只取消還沒跑的 `javascript:` 網址。
- 其他的：把 loader 的 parser 和還沒讀的輸入丟掉（`DocumentLoader::cancel`：`generation` 加一，正在跑的那一輪 parser 回來時發現不是自己的就不放回去；`ended` 設起來，之後來的 body 不收）、還在 parse 的設「active parser was aborted」、`load` 記成結束、`readyState` 照「abort a parser」先 `interactive`（還在 parse 的才有）再 `complete`。

沒有新的狀態。這是在要求導覽的那個 API 呼叫結束時做的，所以 script 的下一行已經看得到。網址的 scheme 不是 Browser 會替頁面載入的（`http`、`https`、`file`、`blob`、`data`、`about` 以外）就不中止。

一個做不到的地方：parser 正在建 custom element、它的 constructor 要求導覽時，這一輪已經交給 parser 的內容會讀到下一個 `</script>`（那個 script 不跑），因為 html5ever 的 tokenizer 在一輪裡停不下來；記成限制。

### 行號

html5ever 的 tokenizer 每讀到一個換行就把行號加一，寫進來的文字也算，之後網路來的 script 的行號會多出來（Blink 用 `SetExcludeLineNumbers`，Gecko 在餵之前存、之後還原）。html5ever 沒有設定行號的方法，只在每個 token 告訴 sink 現在的行號；sink 自己記文件的行號，tokenizer 的行號往前時，只有讀的不是寫進來的文字才跟著加。寫進來的 script 的行號是 parser 停下來的那一行（寫它的 script 的 `</script>` 所在的行）。行號是一個 token 報一次，所以剛好被切在寫進來的文字和文件的輸入之間的 token，它的換行算在結束的那一邊。

### 測試

- **`html` 的單元測試**（`crates/html/tests/it/`）：`Parser::write` 的順序：寫進去的在網路輸入之前；停在 `</script>` 時剩餘的不丟；`written` 先於 `input`；行號不被寫進來的換行推動。
- **`dom_api` / `dom_js` 的測試**：上面「`write` 的步驟」每一條各一個（丟的例外、不做事的情況、巢狀的 script、外部 script 擋住後的順序、遞迴深度）。
- **WPT**：`html/webappapis/dynamic-markup-insertion/` 的 `document-write/`、`document-writeln/`、`opening-the-input-stream/`、`closing-the-input-stream/` 四個目錄收進清單，不通過的逐項看過原因。已經在清單裡、因為測試檔自己用了 `document.write` 或 `open` 而失敗的測試，重新產生預期結果。
- **mutation test**：每個階段對新的行為跑（結果在 `progress.md`）。
- 不排效能的量測（Speedometer 沒有用到它）；文件的 parser 那條熱路只多「`written` 是不是空的」一個檢查。

### 分階段

照這個順序做完的（每一段的日期和檢查在 `progress.md`）：

1. **parser 執行的 script 裡的 `write` 和 `writeln`**：輸入流、`write` 的步驟、throw-on-dynamic-markup-insertion counter 和遞迴深度、行號。沒有 insertion point、又該隱含 `open` 的情況在第 2 階段；這一階段不單獨 merge（已決定的事項第 2 條）。
2. **`open`、`close` 和 script 建的 parser**，分三段，做完和第 1 階段一起 merge：
   - 2a：frame 自己的文件的 `open()` 和 `close()`（document open steps、script 建的 loader、`readyState`、「the end」），和 entry realm 的同源檢查（engine 呼叫事件 listener 時進入 callback 的 realm）。
   - 2b：沒有 insertion point 時 `write` 隱含的 `open`，和決定它做不做的 ignore-destructive-writes counter、active parser was aborted；停掉進行中的導覽；寫進別的同源視窗的文件時文件的網址換成 entry 的（每一種 callback 的 entry realm 一起）；mute iframe load。
   - 2c：沒有 frame 的文件。
3. **收尾**：三個引數的 `open`、導覽送出去時中止文件（已決定的事項第 11 條，對 WPT 時加的）、WPT 全部對過、重新產生受影響的預期結果、文件。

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

**沒有 frame 的文件的 parser 放哪裡**（已決定的事項第 4 條選甲）。Blink、WebKit、Gecko 和 Servo 的 parser 都由文件擁有、被 GC 追蹤；machopo 的 parser 握的節點是 GC root（html5ever 把 handle 存在自己的容器裡，elise 只追蹤它從型別的 layout 知道的欄位），所以 parser 活著文件就不會被回收，不管 parser 存在哪裡（`details.md` 的「沒有 frame 的文件的 parser」）。考慮過的做法：

- 甲：engine 的狀態裡一張表，照文件存 script 建的 loader；`close()` 或建它的視窗的文件離開時釋放。行為和四個實作一樣。代價：`write` 之後不 `close` 就丟掉的文件，留到那一頁導覽走為止。
- 乙：不留 parser，寫過的文字存在文件上，每次 `write` 清空、整段重新 parse。每次 `write` 節點都換新的，寫很多次是平方的時間。
- 丙：不支援，記成限制。
- 丁一：parser 歸文件擁有，照 Servo 用 html5ever 的 `trace_handles` 讓 GC 追蹤。不安全：elise 的年輕世代會搬動物件而 hook 只給唯讀的 handle；hook 不涵蓋 html5ever 演算法中途放在區域變數裡的 handle，而 machopo 的 custom element constructor 在 sink 的呼叫裡執行 script、可能 GC；正確性靠 html5ever 內部把 hook 列全。
- 丁二：parser 歸文件擁有，handle 改成弱的 root、文件上一個被追蹤的節點清單保住節點。不用改 elise、沒有 `unsafe`，但要重做每次 parse 都會走的 sink 的 handle，每建一個節點多一次寫入。
- 給沒有 frame 的文件一個虛擬的 frame：釋放的規則和甲一樣（洩漏不變），而 frame 帶著 realm，「文件有沒有 frame 或 window」又決定 script 跑不跑、`iframe` 載不載入這些行為，每一處都要把虛擬的排除掉。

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

4. **沒有 frame 的文件的 script 建的 parser 放在 engine 的狀態裡的一張表**（「理由和其他做法」的甲）。不選乙（節點的身分和四個實作不同）、丙（`createHTMLDocument().write()` 不能用）。不選丁一：不安全。不選丁二：使用者不認為「parser 歸文件擁有」是更好的選擇，它要重做 sink 的 handle，換來的只有「不 `close` 就丟掉的文件能被回收」。不選虛擬的 frame：洩漏不變，風險比一張表大。實作時定的細節（2026-12-11）：表不是全域的一張，是每個 frame 的記錄（`LocalFrame`）上各一張，放在**打開**文件的 frame（entry realm 的），不是建立文件的；這樣釋放不用寫程式（frame 換文件時記錄整個換掉），而且 frame 已經移除的文件（它自己的視窗沒有 frame 了）也有地方放。存的只有 `Parser`，不是 `DocumentLoader`：這種文件不收 body、不跑 script、沒有東西擋它，loader 的其他欄位都用不到。

5. **`close()` 照規範收尾**：`close()` 裡同步做完的是讀到結尾、樹建完、`readyState` 變 `interactive`；deferred script、`DOMContentLoaded` 和 `load` 在之後的 task，走現有「parse 結束」的那條路。不選照 Blink、WebKit 在 `close()` 裡同步發（沒有東西擋著時）：兩邊的原始碼都把它標成待修（Blink 的 `Document::close` 的 `TODO: We should follow the specification more closely`、`Document::FinishedParsing` 的 `FIXME: DOMContentLoaded is dispatched synchronously, but this should be dispatched in a queued task`；WebKit 的 `closeForBindings` 同一句 FIXME），成員的 script host 又要能當場跑整段「parse 結束」、處理 `load` handler 裡再 `open()` 的重入。代價：依賴 Chrome「`close()` 回傳時 `load` 已經發了」的頁面行為會不同（有多少沒有數據）。

6. **`open()` 換文件的網址時用一種新的訊息通知 Browser**（2026-12-10；Blink 的 `DidOpenDocumentInputStream`）：`open()` 成功、文件是 fully active 時，文件的網址換成 entry 文件的（entry 不是它自己時拿掉 fragment），Browser 檢查新網址和這個 frame 的 origin 相同（不同是 bad message），更新 frame tree 記的網址和目前的 session history entry。實作時補的（2026-12-11）：不指 origin 的網址（`file:`、`data:`、`about:demo`）沒辦法用 origin 比，Browser 改成要求 frame tree 裡有同 origin 的文件在那個網址，renderer 在 entry 屬於別的 page 時不換網址（`about:demo` 寫進它的 iframe 時被當成 bad message，`browser` 的測試抓到）。不選只改 renderer：Browser 的 frame tree 記著每個 frame 的網址，之後這份文件 `pushState` 或跳到 fragment 時 Browser 拿它記的網址檢查（`can_have_url_rewritten`），對不上就以 `SameDocumentToAnotherUrl` 結束 renderer。不選借 `replaceState` 現有的訊息：`about:blank` 換成上層的網址過不了同一個檢查。不選不換網址（記成限制）：上層寫進子 frame 的 `about:blank` 是最常見的用法，子文件的 `document.URL`、`location.href` 會和 Chrome、Safari 不同。代價：這份 RFC 唯一動到 `protocol` 和 `browser` 的地方。

7. **`open()` 停掉 frame 進行中的導覽，還排著的和已經送出的都停**（2026-12-10；和 Blink、WebKit、Gecko 一樣）。還排在 DOM 裡的請求由 renderer 丟掉（實作時發現沒有這種請求：它們在要求的那個操作結束時就送出去了，所以 renderer 這邊沒有東西要做）；已經送給 Browser 的，由第 6 條的同一個訊息（「這個 frame 的文件被 `open()` 了」）讓 Browser 停掉：重用停止鍵對每個 frame 做的那一段（拿掉進行中的導覽、告訴 session history、以 `NavigationDropped` 通知 renderer），不加新的訊息。只停 renderer 自己要求的導覽，不停 Browser 發起的（網址列、上一頁）：不然頁面可以反覆 `open()` 讓使用者離不開。commit 已經送出時擋不住，文件照樣被換掉，和連續兩次導覽時「commit 已經送出就是它贏」同一個規則，記成限制。不選只丟掉還排著的：原本的理由是「要新做取消的機制、commit 的先後難處理」，讀了 `browser` 之後兩者都不成立（機制已經有、先後的規則已經有）。

8. **engine 呼叫每一種 callback 之前都進入 callback 的 realm**（2026-12-10；Web IDL 的 "invoke a callback function"）：一個 helper（function 的 realm 和目前的不同才進入），用在 engine 呼叫 callback 的 11 處（timer、`requestAnimationFrame`、`MutationObserver`、`IntersectionObserver`、`ResizeObserver`、`PerformanceObserver`、`requestIdleCallback`、geolocation 的兩種、`toBlob`、custom element 的 lifecycle callback）和事件 listener 現有的那一段。不選只改 timer（WPT 的 `url-entry-document.window.js` 要的最少）：helper 一樣要寫，省下的只有 9 處各一行，換來一份「哪些 callback 的 entry realm 不對」的限制。incumbent realm（callback 記住登記當時的呼叫者）不在這份。

9. **mute iframe load 照規範的兩個旗標**（2026-12-10）：文件上記「iframe load in progress」（分派它的 iframe 元素的 `load` 期間）和「mute iframe load」（`open()` 發現前一個設著時設，之後這份文件不再讓它的 iframe 發 `load`）。不做的話是無限迴圈，不是多發一次：`iframe.onload` 裡 `open()`、`write()`、`close()`，`close()` 之後文件載入完成、iframe 的 `load` 再發、handler 再跑（臨時的測試確認過：handler 設了 20 次的上限，跑到上限）。不選 Blink、WebKit 的做法（一個「文件的 `load` 正在分派」的狀態，期間的 `close()` 不再完成文件；Blink 的 `load_event_progress_` 和 `ShouldComplete`、WebKit 的 `m_processingLoadEvent`）：它連視窗的 `load` listener 裡重新打開再關都不再發 `load`，和第 5 條（`close()` 照規範）相反。

10. **兩處照規範、不照 Blink**（2026-12-10）：`write` 只在隱含 `open` 時做同源檢查（WebKit 也是；Blink 每次 `write` 都檢查）；module script 也算進 ignore-destructive-writes counter（Blink 只記 use counter、照樣 `open`）。

11. **頁面要求的導覽送出去時，當場中止目前的文件**（2026-12-11；照 Blink）。Blink 的 `location` setter 同步走到 `FrameLoader::WillStartNavigation` → `Document::Abort()` → `CancelParsing()`（讀原始碼）；Gecko 的 `nsDocShell::InternalLoad` → `StopInternal(STOP_NETWORK)` → `Document::StopDocumentLoad()` 設 `mParserAborted`（讀原始碼）；WebKit 在導覽的 policy 決定之後 `stopAllLoaders()` → `DocumentLoader::stopLoading()` → `cancelParsing()`（讀原始碼）。不選照規範排 task（沒有引擎這樣做，緊接著的 `write()` 還是會寫進去）、不選只擋 `load`（導覽被丟掉時要另外放行，多一個狀態）、不選不做。實作時加的一個例外（照 Gecko，不照 Blink）：導覽到 Browser 不替頁面載入的 scheme 不中止。Gecko 的 `InternalLoad` 對 `javascript:`、下載和外部協定都不停目前的文件（`if (!isJavaScript && !isDownload && !isExternalProtocol)`，讀原始碼），WebKit 要 policy 放行才停；Blink 沒有這個例外（`CancelProvisionalLoaderForNewNavigation` 無條件 `Abort()`，讀原始碼）。理由：`mailto:` 這類連結不該把載入中的頁面停掉，Browser 的導覽測試也靠這種導覽回報結果。Blink 沒有例外這一點另外實測過：本機的 Chromium 158.0.8127.88 實測（2026-12-11；iframe 裡載入中的頁面把 `location.href` 設成沒有人處理的 scheme）：setter 回傳時 `readyState` 已經是 `complete`，接著的 `document.write` 不做事，後面的元素和 script 都沒有，`DOMContentLoaded` 和 iframe 的 `load` 都不發。看過這個結果之後確認留著例外（2026-12-11）：中止一份不會被換掉的文件對頁面只有壞處，代價是一份要和 Browser 的 `page_may_navigate_to` 一起維護的 scheme 清單；不選完全照 Blink（拿掉清單、改那 7 個測試的回報方式）。同一次實測看到的另一個差別：Chrome 中止時 `readyState` 從 `loading` 直接到 `complete`，machopo 照規範的「abort a parser」先經過 `interactive`（原本中止 parser 的路就是這樣，沒有改），記成限制。

12. **`window.stop()` 和 `open()` 中止文件的 fetch 不放進這份**（2026-12-11）。Blink 的 `window.stop()` 和 `open()` 停導覽走的是同一個 `FrameLoader::StopAllLoaders`（停子 frame、`CancelParsing`、停子資源、取消導覽，讀原始碼），WebKit 的 `stopAllLoaders` → `DocumentLoader::stopLoading` 也是 `cancelParsing` 加 `stopLoadingSubresources`（讀原始碼）；machopo 沒有「中止一份文件的 fetch」這個動作，要動 renderer 的 fetch 追蹤和 XHR、`fetch()`、圖片各自的中止。之後另開一份一次做（停子資源、`window.stop()`、`open()` 的這一步）。不選現在加只中止 parser 的 `window.stop()`（明知不停子資源的 API，還要多一個取消導覽的訊息）。對應的 WPT（`aborted-parser.window`、`abort-while-navigating.window`、`abort-refresh-immediate.window`）照現況記預期結果。

## 待決定

無。

## 之後的可能

- 寫進來的 custom element 當場建：已決定的事項第 3 條沒選的做法（丙優先）；或向 html5ever 提一個正式的介面，讓 sink 能要求 tokenizer 在目前的 token 之後停下來（草稿先在本地寫給人審核）。
- 對寫進來、被擋住的文字做 preload 掃描（要先有文件的 preload scanner）。
- `machopo:dom` 的 WIT 加這四個成員。
- 「中止一份文件」（HTML 的 "abort a document"；Blink 的 `FrameLoader::StopAllLoaders`）：停文件已經開始的子資源（`XMLHttpRequest` 的 `abort`、`fetch()` 被拒絕、圖片不再載入）、`window.stop()`、`open()` 停導覽時中止文件的請求，一次做（已決定的事項第 12 條）。
