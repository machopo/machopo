# RFC 0187 的細節：`document.write`、`document.open` 和 `document.close`

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 其他實作的逐項比較

2026-12-10 從各自的 `main` 讀的原始碼。

| | Blink | WebKit | Gecko | Servo |
| --- | --- | --- | --- | --- |
| 入口 | `Document::write`（`core/dom/document.cc`） | `Document::write`（`dom/Document.cpp`） | `Document::WriteCommon`（`dom/base/Document.cpp`） | `ServoParser::write`（`servoparser/mod.rs`） |
| 寫進來的文字放哪 | `HTMLInputStream` 的第一段（`InsertAtCurrentInsertionPoint`） | 同 Blink | `nsHtml5Parser` 的緩衝串，用 key 標記是哪個 script 留下的 | 自己的 `script_input` 佇列，在 `network_input` 之前 |
| insertion point 怎麼表示 | 執行 script 前在 stack 上建 `InsertionPointRecord`，把還沒讀的切到後面 | 同 Blink | `nsHtml5Parser::IsInsertionPointDefined`（沒有網路的 stream parser，或 script nesting level 不是 0；executor 正在 flush 時不算） | `script_nesting_level > 0`，或 `script_created_parser` |
| script 執行時 parser 在哪 | 在 call stack 上（tree builder 呼叫 script runner） | 同 Blink | 在 call stack 上（executor 跑 tree op） | 不在：tokenizer 回傳 `Script`，由 `tokenize` 的迴圈執行 |
| 同步 tokenize | `PumpTokenizerIfPossible`，`ShouldCompleteScope` 不讓它讓出 | `pumpTokenizerIfPossible(ForceSynchronous)` | `mTokenizer->tokenizeBuffer`，之後 `FlushDocumentWrite` | `tokenizer.feed` 餵這次呼叫自己的佇列 |
| 被擋住沒讀完的 | 留在輸入的第一段；另一個 preload scanner 掃它 | 同 Blink | 複製到 heap 的緩衝，掛在那個 script 的 key 之前；另一個 tokenizer 做 speculative load | 放到 `script_input` 的尾端 |
| 遞迴深度 | 21（`kCMaxWriteRecursionDepth`） | 21（`cMaxWriteRecursionDepth`） | 20（`NS_MAX_DOCUMENT_WRITE_DEPTH`），超過時丟例外 | — |
| 沒有 insertion point 而 ignore-destructive-writes 大於 0 | 不做事，console 警告 | 不做事 | 不做事，console 警告 | — |
| 行號 | 寫進來的文字 `SetExcludeLineNumbers` | 同 Blink | 餵之前存行號，之後還原 | — |
| 網路輸入的 tokenizer | main thread | main thread | 另一條 thread（`nsHtml5StreamParser`），`document.write` 用 main thread 上的另一個 | main thread |

Servo 那一欄的「—」是沒有讀到，不是確定沒有。

## 寫進來的 custom element

parser 建一個有定義的 custom element 時（HTML 的「create an element for a token」，will execute script），四個實作都當場呼叫 constructor；`document.write` 寫進來的也一樣，只有 fragment 的 parse（`innerHTML`）不這樣。2026-12-10 從各自的 `main` 讀的。

| | 在哪裡 | 怎麼做 |
| --- | --- | --- |
| Blink | `HTMLConstructionSite::CreateElement`（`core/html/parser/html_construction_site.cc`） | tree builder 建元素時直接呼叫：`will_execute_script = definition && !is_parsing_fragment_`；throw-on-dynamic-markup-insertion counter 加一，script nesting level 是 0 時 microtask checkpoint，`CEReactionsScope`，`definition->CreateElement`，再把 token 的屬性一個個設上去 |
| WebKit | `HTMLConstructionSite::createHTMLElementOrFindCustomElementInterface`、`HTMLDocumentParser::runScriptsForPausedTreeBuilder` | tree builder 不自己呼叫：找到定義就停下來，把「要建什麼」交給外面的 parser 迴圈（和停在 `</script>` 同一個迴圈），由它呼叫 constructor、把元素交回 tree builder（`didCreateCustomOrFallbackElement`）再繼續 |
| Gecko | `nsHtml5TreeOperation::CreateHTMLElement`（`parser/html/nsHtml5TreeOperation.cpp`） | tree builder 只排 tree op，executor 在 main thread 上照順序執行；建元素的 op 帶著 `FROM_PARSER_DOCUMENT_WRITE`（不是 `FROM_PARSER_FRAGMENT`），`willExecuteScript` 成立，當場建 |
| Servo | `create_element_for_token`（`servoparser/mod.rs`） | sink 建元素時直接呼叫，`CustomElementCreationMode::Synchronous` |

WPT 的 `custom-elements/parser/parser-constructs-custom-element-in-document-write.html` 測兩件事：寫進去的元素是那個 class 的 instance；`connectedCallback` 跑的時候子節點還沒接上（`childNodes.length` 是 0）。

WebKit 的做法（tree builder 停下來、由外面的迴圈建）在 html5ever 上沒有現成的介面：它的 tree builder 只會自己停在 `</script>`，建元素是對 sink 的同步呼叫，要當場回傳 handle。但 sink 可以讓它停：tokenizer 每一步都從呼叫的一方給的 `BufferQueue` 讀，佇列空了 `feed` 就回傳；`BufferQueue` 的方法都是 `&self`（裡面是 `RefCell`），tokenizer 呼叫 sink 的期間不借著它、手上也沒有從佇列拿出來還沒處理的東西（2026-12-10 讀 html5ever 0.40.1 的 `tokenizer/mod.rs`：`run`、`step`、`get_char`、`pop_except_from`、`emit_current_tag`；還沒有跑過）。所以 sink 在處理一個 start tag 的途中把佇列裡還沒讀的收走，`feed` 就會在這個 token 處理完之後回傳，和停在 `</script>` 一樣回到呼叫的一方。這是從實作讀出來的行為，html5ever 的文件沒有把它寫成保證（Servo 沒有這樣用：它的 sink 直接呼叫 constructor），要有測試守著，升級 html5ever 時看它還成不成立。

## 沒有 frame 的文件的 parser

2026-12-10 讀的原始碼（Blink、WebKit、Gecko、Servo 的 `main`；elise 0.3.1；html5ever 0.40.1）。

**其他實作：parser 由文件擁有**

- Blink：`Document::ImplicitOpen` 建 parser，是 GC 物件；`Document::OpenForNavigation` 把同一個 parser 回傳給呼叫的一方（frame 那一側餵網路的 bytes）。
- WebKit、Gecko：`Document` 的成員（`m_parser`、`mParser`）。Gecko 的 `Document::Open` 裡和 frame 有關的步驟都包在 `if (shell && IsCurrentActiveDocument())` 裡，沒有 frame 的文件走同一條路。WebKit 的 `explicitClose` 對沒有 frame 的文件直接把 `readyState` 設成 `complete`。
- Servo：`Document` 的 `current_parser: MutNullableDom<ServoParser>`，`ServoParser` 是 DOM 物件、用 `Dom<Document>` 指回文件；`document.write` 沒有 parser 時跑 `Open`，`Open` 呼叫 `ServoParser::parse_html_script_input`，不管文件有沒有 frame。sink 的 `type Handle = Dom<Node>`（裸指標，不是 root）；`components/script_bindings/trace.rs` 的 `unsafe impl CustomTraceable for TreeBuilder<Handle, Sink>` 在 SpiderMonkey 標記 parser 時呼叫 html5ever 的 `trace_handles`。

**machopo：parser 由 frame 的 loader 擁有**

- 歷史：把文件的載入搬到 engine 那一側時（RFC 0115），要跨好幾次呼叫還活著的 parser 只有 frame 的文件有；沒有 frame 的文件都是一次 parse 完就丟掉 parser。
- crate 的方向：`html` 依賴 `dom`，`dom` 的文件資料叫不出 `html::Parser`；parser 對 host 泛型（`Parser<dyn ScriptEngine>`），engine 的型別在 `dom_api`。
- GC（主因）：sink 的 handle 是 root（`SinkHandle(Rc<RefCell<Persistent<Node>>>)`），第一個就是文件本身。elise 的物件的欄位只能是 `Member`、`External`、`LocalExternal` 和純資料，追蹤照型別的 layout 表，沒有使用者寫的 trace 函式；html5ever 把 handle 存在自己的 `Vec` 裡，只能是 root。文件擁有一個握著指向自己的 root 的 parser，就永遠不會被回收。

**照 Servo 做為什麼不安全**

- elise 的 scavenge 會把活著的物件複製出 nursery（`heap/young.rs`）；root 是 root table 的一格，GC 會改。html5ever 的 hook 是 `fn trace_handle(&self, node: &Handle)`，唯讀，寫不回新位置。Servo 的 `Dom<Node>` 指的是不會搬動的 Rust 物件。
- hook 只涵蓋 tree builder 的欄位，不涵蓋它演算法中途放在區域變數裡的 handle。machopo 的 parser 一次 run 裡，sink 的操作都是讀（safepoint 只在 run 開頭，`html` 的 `lend`），所以 run 中途會 GC 的地方是執行 script 的地方：custom element 的 constructor，在 `create_element` 那次 sink 呼叫裡。`insert_element`（html5ever 的 `tree_builder/mod.rs`）在呼叫它之前先算好插入的位置（`appropriate_place_for_insertion`，handle 複製到區域變數 `node1`、`node2`），呼叫之後才用。這些 handle 通常也在開著的元素的 stack 上（hook 看得到），但沒有任何約定保證（foster parenting、template 的內容）。
- html5ever 自己的註解：新增含 handle 的欄位要加進 `trace_handles`，否則破壞記憶體安全。
- 沒有查的：Servo 怎麼保證 html5ever 演算法中途不 GC；elise 的 concurrent marking 配上這種 hook 的細節（照它 snapshot-at-the-beginning 的註解推測，在開始標記的 safepoint 掃一次就夠）。

## machopo 現在的結構（2026-12-10）

- `crates/html/src/parser.rs`：`Parser` 擁有 html5ever 的 tokenizer 和網路輸入的 `BufferQueue`；`resume(host)` 把 engine 借給 sink，跑到輸入用完或下一個 `</script>`；sink 的 `with` 先找 host，沒有就用 `scoped_tls` 借來的 DOM。
- `crates/dom_api/src/document_loader.rs`：`parse` 的迴圈：有 `loader.blocking` 就等它、`execute` 它；否則把 parser 從 loader 拿出來 `resume`、放回去，再處理停下的原因。`execute` 期間 parser 在 loader 裡。
- `crates/dom_js/src/engine.rs`：`V8Engine` 只有 isolate 和一個 context；DOM、frame 的紀錄（含 `DocumentLoader`）都在 isolate 的 `State` 裡，script 的 callback 經過 `ScriptHost::with_frames` 拿得到。
- html5ever 0.40：`Tokenizer::feed(&self, &BufferQueue)`；`BufferQueue` 有 `push_front`、`push_back`、`pop_front`、`swap_with`；行號（`current_line`）沒有設定的方法。

## 參考資料

- HTML 的 dynamic markup insertion：<https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html>
- HTML 的「An end tag whose tag name is "script"」（script nesting level、parser pause flag）：<https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-incdata>
