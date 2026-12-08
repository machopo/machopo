# RFC 0173 的細節：binding 那一層剩下的成本

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 開始前的取樣（2026-12-08，Linux x86_64，Fedora 45）

machopo `7420e992`；計時的對象是 Chrome for Testing 152.0.7977.82，取樣的對象是 Fedora 的 Chromium 158（沒有 PGO、有 symbol）。`bench.py speedometer` 計時兩邊，`--sample --iterations 5` 取樣兩邊；20 個 suite，一個樣本是 100 萬個 cycle，只算計時區間裡的。

### 各類

幾何平均 1.113（machopo 739.5 ms、Chrome 687.5 ms）。Chromium 那一欄是它各類的比例乘上 Chrome 的時間。

| 類 | machopo（ms） | Chrome（ms） | 差 |
| --- | ---: | ---: | ---: |
| JS | 314.4 | 252.1 | +62.3 |
| DOM | 92.5 | 74.6 | +17.9 |
| box layout | 62.8 | 57.7 | +5.1 |
| paint | 57.7 | 39.9 | +17.8 |
| style | 57.2 | 59.2 | −2.0 |
| text | 43.2 | 44.3 | −1.1 |
| GC | 26.4 | 16.8 | +9.6 |
| bindings | 23.1 | 6.6 | +16.5 |
| V8 API | 13.8 | 18.7 | −5.0 |
| HTML parse | 11.3 | 15.4 | −4.1 |

canvas 和分不出種類的沒有列。原始的樣本數：machopo 全部 17833（bindings 552、V8 API 327），Chromium 全部 20658（bindings 197、V8 API 563）。JS 那一列在 Linux 上高估（Chromium 的 V8 沒有 PGO）。

### 為什麼兩列要合起來

樣本照 stack 上最內層說得出種類的 frame 分。`dom_js`、`bindings`、rusty_v8 的 Rust 的 self time 算「bindings」；從非 JS 的 frame 呼叫的 V8 的 C++ 算「V8 API」。machopo 把取指標表、讀回傳值的位置這些寫在 Rust（inline 在 callback 裡），Blink 的 callback 呼叫 V8 的函式做同樣的事，所以同一件工在兩邊落在不同的列。合起來：879 對 760 個樣本（1.16 倍）。

### 照做的事分組

表在 `README.md` 的「動機」。分組照最內層的 binding 或 V8 的 frame 的名稱：

- machopo 最多的 frame：`InfoFront<IndexedGet>::finish_node` 91、`listeners::call_callback` 43、`String::to_rust_string_lossy` 33、`info_method_trampoline<CanvasRenderingContext2D::…>` 32、`info_indexed_trampoline<HTMLCollection::…>` 32、`StringCache::insert` 25、`Overloaded::call` 24、`call_listener` 18、`StateInfo::with_scope`（constructor）18、`Weak::second_pass_callback` 14、`front::wrapper_of` 14、`LentString::text_lends` 13、`InfoOp<IndexedGet>::root_node` 13、`dict_bool` 12。共 186 個 frame。
- Chromium 最多的進入點：`SetAttributeOperationCallback` 97、`ClickOperationCallback` 80、`ScriptWrappable::Wrap` 49、`CreateElement…ForMainWorld` 43、`KeyboardEvent` 的 constructor 41。
- machopo 照 JS 進來的 callback 分：`HTMLCollection[i]` 126（14.3%，只在 TodoMVC-jQuery）、`KeyboardEvent` 的 constructor 46、overload 的外殼 39、`NodeList[i]` 23，其餘每個成員 50 以下。

### `HTMLCollection[i]` 整條路

machopo 217 個樣本（所有類別），Chromium 的 `CallIndexedGetter` 底下約 150。machopo 的 leaf：

| leaf | 樣本 | 是什麼 |
| --- | ---: | --- |
| `TryAllocateEntry` | 29 | V8 替新的 wrapper 配一格指標表 |
| `Cx::collection_next`、`tree_walk`、`collection_item` | 47 | collection 找第 i 個（DOM） |
| `unwrap_object::<Window>`、`realm_document`、`Context::Global`、`GetCurrentContext`、`root_node` | 36 | 判斷新 wrapper 的 realm |
| `CopyJSObjectWithAllocationSite` | 13 | V8 複製 boilerplate |
| `finish_node` | 11 | |
| `GlobalizeTracedReference` | 8 | 節點指向 wrapper 的 traced reference |
| trampoline 自己 | 8 | |
| `GetReturnValue` | 8 | |
| `assert_access_allowed`、`notify_concurrency_increase` | 8 | |

### 建 wrapper

兩邊做同樣的事。V8 自己的部分：`TryAllocateEntry` 62 對 42、`CopyJSObjectWithAllocationSite` 27 對 46、`GlobalizeTracedReference` 17 對 17。Chromium 的 `ScriptWrappable::Wrap` 底下共 153、`V8DOMWrapper::CreateWrapper` 底下 135；machopo 的 `finish_node` 底下 125、`new_wrapper` 底下 66。scavenge 時重設沒被改過的年輕 wrapper（`TracedHandles` 底下）82 對 87。

### callback 自己的樣本落在哪幾行

把 machopo 每個 suite 的取樣對回原始碼的行（`perf script -F ip,sym,srcline`，整段錄影、不只計時區間：91140 個 cycle 的樣本裡，callback 自己 718 個）：

| 原始碼 | 樣本 | 是什麼 |
| --- | ---: | --- |
| `dom_js` 的 `info_front.rs` | 96 | front：參數、回傳值 |
| `bindings` 的 `isolate_state.rs` | 76 | 其中 45 個在 `info_method_trampoline` 的函式開頭和結尾那兩行（進出時存、還原暫存器） |
| `dom_api` 的 `interfaces.rs`（宣告表展開的程式，都記在同一行） | 57 | 產生的外殼和 inline 的操作，分不開 |
| 標準函式庫的 `atomic.rs` | 46 | 讀指標表的那一格（unwrap） |
| rusty_v8 的 `machopo.rs` | 34 | 其中 18 個是 unwrap 比 tag 的那一行 |
| `dom` | 33 | inline 進來的 DOM 操作 |
| `elise` | 約 50 | cage 的檢查、weak 的 read barrier |

canvas 2D 的成員的 callback 佔 37 個。

### `bench.py calls`（每次呼叫的指令數，括號裡是 cycle）

`firstChild` 128（29）、`nodeType` 101（22）、`getAttribute` 363（63）、`setAttribute` 884（155）、`appendChild` 1471（243）、`createElement` 1281（269）、`addEventListener` 662（127）、`dispatchEvent` 3440（706）、`list[0]` 449（86）、`0 in list` 427（85）；第一次拿到（要建 wrapper）：`classList` 2499（659）、`nextSibling` 1905（425）、`list[i]` 2318（497）。

## 三家怎麼做

讀的是 Chromium `main`（161.0.8209.0，V8 16.1.90）、WebKit `main`、Firefox `main`（都是 2026-12-08 抓的）。產生出來的 binding 檔三家都沒有公開的副本可讀：Blink 的是照 `bind_gen` 的模板重建的，WebKit 的是照 `CodeGeneratorJS.pm` 和它的測試輸出（`JSTestNode.cpp`、`JSTestDOMJIT.cpp`）推的，Gecko 的 `NodeBinding.cpp`、`ElementBinding.cpp` 讀的是 searchfox 上產生好的那一份。「幾次讀取」都是照 inline 的原始碼數的，沒有反組譯。

### receiver 變成原生的物件

| | 型別放在哪裡 | 怎麼比 | 誰比 |
| --- | --- | --- | --- |
| Blink | 指標表那一格的低 16 bit（tag），照繼承的前序編號，子類別是連續的一段 | 一次減法加一次無號比較；不符得到 null（產生的程式不檢查，等於 null deref） | V8 的 signature 在 callback 之前（IC 命中或 TurboFan 推得出 map 時摺掉），callback 裡再比 tag |
| WebKit | cell header 的一個 byte（`JSType`），低 4 bit 是 `NodeType` | `Node`、`Element`、`Document`：一次讀、一次比；其他介面沿 `ClassInfo` 的 parent 走 | 一般的路在 callback 裡；DFG 編譯時摺進 structure 的檢查 |
| Gecko | `DOMJSClass::mInterfaceChain[depth]` | 讀 shape、base、class 三層再比一格 | 共用的 `GenericGetter`；JIT 掛 IC 時比一次，之後靠 shape guard |
| machopo | 指標表那一格的 tag，編號在執行時向 `elise` 登記 | 比相等 | V8 的 signature，callback 裡再比 tag，再檢查位址在 cage 裡 |

### 回傳節點

| | wrapper 的指標放在哪裡 | 命中 | 沒有 wrapper 時建在哪個 realm |
| --- | --- | --- | --- |
| Blink | `ScriptWrappable::wrapper_`（traced reference），只給預設的 world；其他 world 查 hash map | 兩次讀、一次寫，不建 handle；`[PerWorldBindings]` 的成員（29 處，`firstChild` 等）編兩份，main world 那份不判斷 world | receiver 的 creation context；每個 context 每個型別一個 boilerplate，`Clone` |
| WebKit | `ScriptWrappable::m_wrapper`（`Weak`，多一層 `WeakImpl`），只給 normal world | 四次讀、三個分支 | 節點的文件的 global（`globalObjectForNode`）；每個 global 快取 Structure |
| Gecko | `nsWrapperCache::mWrapper`（raw 指標），每個原生物件只有一個 reflector | 約十次讀：read barrier、gray unmark、compartment 的比較 | 節點的 parent object 的 global（`FindAssociatedGlobal`）；別的 compartment 拿到 cross-compartment wrapper |
| machopo | 節點裡的 `JsEdge`（traced reference） | 從 traced reference 直接寫回傳值，不建 handle | 節點的文件的 realm（和目前的 global 的 window 的文件比）；每個 realm 每個 interface 一個 boilerplate，複製 |

### 每次呼叫的外殼

- **Blink**：用到才產生。簡單的 getter 沒有 `ExceptionState`、`ScriptState`、引數個數的檢查；`CEReactionsScope`（含一個 `v8::TryCatch`）只在標了 `[CEReactions]` 的非 getter；runtime call stats 和 trace event 預設在編譯期消失；handle scope 由 V8 的 builtin 開。字串參數延後轉換（`NativeValueTraitsStringAdapter`），external string 直接拿它的 `StringImpl`，否則複製後把 V8 的字串變成 external；字串回傳查 `StringImpl*` 到 `v8::String` 的 weak map（以前的「上一個字串」的快取已經拿掉）。
- **WebKit**：`DECLARE_THROW_SCOPE` 在 release 是空的；字串參數 atomize 之後寫回 `JSString`，同一個字串下次不用查表；字串回傳只有一格快取（`vm.lastCachedString`）。
- **Gecko**：每個進入點有 profiler label（關著時兩個分支）；字串參數能共用 `StringBuffer` 就共用，否則複製；字串回傳共用 buffer，另有每個 zone 的小快取。

### JIT

- **Blink**：Fast API call（`[NoAllocDirectCall]`）只用在 canvas、WebGL、WebGPU 和 `performance.now`，DOM 核心的成員一個都沒有：回傳型別只能是數字、布林和指標，回傳節點或字串的 getter 用不了，attribute 的 getter 也不接。
- **WebKit**：DOMJIT。`nodeType`、`firstChild`、`parentNode` 等 8 個 getter 有手寫的 snippet（`firstChild` 連 wrapper 的查找共 5 次讀、4 個分支，沒有 C 的呼叫）；`getAttribute`、`getElementById` 等 5 個 method 有不檢查型別的入口。代價是 DOM 物件的 layout 成了 JIT 的契約。
- **Gecko**：`JSJitInfo` 讓 Ion 繞過共用的 trampoline 直接呼叫實作，並告訴它能不能搬動、消除；回傳物件的 getter 一律不能。

### GC 那一側

- **Blink**：兩個方向都是強的，循環靠 unified heap 一次標記；scavenge 時沒被改過（沒有 expando、elements、identity hash）的年輕 wrapper 被丟掉，下次存取重建（`BlinkRootsHandler::ResetRoot`）。
- **WebKit**：原生到 wrapper 是弱的；樹上有一個 wrapper 被標到，整棵樹的 wrapper 都活著（opaque root）。
- **Gecko**：原生到 reflector 是不追蹤的 raw 指標，reflector 可以丟掉重建，除非被 preserve（加過 property、當過 WeakMap 的 key），那時由 cycle collector 處理循環。
- **machopo**：和 Blink 相同（`Roots` 是 V8 的 `EmbedderRootsHandler`）。

## 參考資料

- Chromium：`third_party/blink/renderer/platform/bindings/`（`v8_interface_bridge.h`、`script_wrappable.h`、`dom_data_store.h`、`v8_set_return_value.h`、`v8_dom_wrapper.h`、`to_blink_string.cc`、`v8_value_cache.cc`）、`bindings/scripts/bind_gen/interface.py`、`platform/heap/thread_state.cc`；V8 的 `include/v8-sandbox.h`、`src/builtins/builtins-call-gen.cc`、`src/handles/traced-handles.cc`、`src/heap/scavenger.cc`。
- WebKit：`Source/WebCore/bindings/js/`（`JSDOMWrapper.h`、`JSDOMAttribute.h`、`JSNodeCustom.h`、`JSDOMWrapperCache.h`、`ScriptWrappable.h`）、`Source/WebCore/domjit/`、`Source/JavaScriptCore/domjit/`、`heap/WeakBlock.cpp`。
- Firefox：`dom/bindings/BindingUtils.{h,cpp}`、`dom/bindings/Codegen.py`、`dom/base/nsWrapperCache.h`、`js/public/experimental/JitInfo.h`、`js/src/jit/CodeGenerator.cpp`、`xpcom/base/CycleCollectedJSRuntime.cpp`。
