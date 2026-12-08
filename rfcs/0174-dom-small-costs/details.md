# RFC 0174 的細節：DOM 這一側剩下的小項

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 取樣（2026-12-08）

- machopo 是 `main` 的 `07752735`；Chromium 是 Fedora 的 Chromium 158（沒有 PGO）。
- `bench.py speedometer --sample`：20 個 suite 各 5 個 iteration，`perf` 每一百萬個 cycle 一個樣本，只算計時區間裡 renderer 的 main thread。machopo 全部 17833 個樣本、739.5 ms，一個樣本約每個 iteration 0.0415 ms。
- 「照 API 歸戶」：每個樣本的 stack 由內往外找第一個 DOM API 的 callback（machopo 是 `dom_api` 的成員，Chromium 是 `v8_*.cc` 的 callback 和 V8 的 `CallIndexedGetter` 等），樣本算在那個 API 底下，不分類別。Chromium 在 callback 底下落在 V8 內部的樣本（配指標表、複製 boilerplate）分類是 JS，也要算進來；一開始漏了，`item` 才會看成 258 對 70。

各類的樣本數（machopo／Chromium／比值）：JS 7592／7472／1.02；DOM 2191／2150／1.02（約 200 個是分類的差異：canvas 2D 的 API、`querySelector`，實際約 0.93）；paint 1381／1235／1.12；bindings 加 V8 API 879／760／1.16；GC 623／490／1.27；box layout 1531／1854／0.83；text 1096／1353／0.81；style 1378／1825／0.76；HTML parse 265／413／0.64。

## 各項的拆解

### URL 和 origin

| API（所有類別） | machopo | Chromium |
| --- | ---: | ---: |
| `contentDocument` | 105 | 8 |
| `location.hash` | 32 | 4 |

- `url::ParseOptions::parse` 在整段裡 147 個樣本，分類全在 other。
- `Cx::origin_document` 底下 110：呼叫者是 `same_origin_domain` 49、`document_domain` 28、`document_origin` 26、`set_origin_source` 7；suite 是 NewsSite-Next 33、NewsSite-Nuxt 28、TodoMVC-jQuery 16，其餘分散。
- `Cx::document_origin` 底下 50（48 來自 `same_origin_domain`）。
- `location::url_of` 在 TodoMVC-Angular-Complex-DOM 27。
- `same_origin_domain` 的呼叫者：`dom_api` 的 `frame`（`contentDocument` 等四處）、`history`、`navigator`，`dom_js` 的 `cross_origin`。
- `set_document_url` 的呼叫者：`dom` 的 agent cluster，`dom_api` 的 `history`（三處）、`frame`、`frame_ops`、`attr`（`DOMParser` 解析出的文件）、`document`（`new Document()`），`dom_js` 的 `window` 和 `engine`（兩處）。

### collection

`HTMLCollection[i]` 和 `NodeList[i]` 整條路（indexed getter 底下所有類別）：

| | machopo | Chromium |
| --- | ---: | ---: |
| 合計 | 249 | 150 |
| TodoMVC-jQuery | 217 | 145 |

machopo 照類別：V8 API 81、DOM 70、bindings 69、GC 29。Chromium：JS 80（V8 內部）、DOM 30、V8 API 20、bindings 18、其他 2。

照做的事分：

| 做的事 | machopo | Chromium |
| --- | ---: | ---: |
| 替節點建 wrapper | 約 90（`finish_node`） | 約 95（`TryAllocateEntry` 21、`CopyJSObjectWithAllocationSite` 19、`SetWrapper` 13、`CreateWrapper` 9、`GlobalizeTracedReference` 8、`Wrap` 7……） |
| 判斷新 wrapper 的 realm | 約 39（`unwrap_object::<Window>` 20、`root_node` 11、`realm_document` 8） | 0 |
| getter 的外殼 | 約 45（`info_indexed_trampoline`） | 約 25（`CallIndexedGetter` 14、`V8SetReturnValue` 8……） |
| 走訪 | 約 63（`collection_next` 25、`tree_walk` 12、`collection_item` 10、`node_list_length` 6、`node_list_item` 5、`collection_matches` 5） | 約 22（`Traversal::Next` 10、`TraverseForwardToOffset` 5、`RootNode` 4、`TraverseToFirst` 2、`NodeCount` 1） |

jQuery 換掉內容前用 `getElementsByTagName('*')` 取出舊的元素清理。Speedometer 的 TodoMVC-jQuery 用的是 jQuery 3.6.4，熱路徑是 `.html(value)`：`cleanData(getAll(elem, false))`。`getAll` 的第二個參數是 `false` 時直接回 live collection（不經過 `merge`），`cleanData` 的迴圈是 `for (; (elem = elems[i]) !== undefined; i++)`：**只用 `[i]`，從不問 `length`**。

#### 走訪多在哪裡

2026-12-08 第 2 段開始時重新看。先前這裡寫「jQuery 先問 `length`、之後逐一 `[i]`，machopo 走 2n 步」，是照程式推的，不對：machopo 的取樣裡 `collection_length` 底下沒有樣本，`collection_next` 全部在 `collection_item` 底下。實際是：

- **machopo**：n 次 `[i]`，每次進來各做一遍：建走訪的描述（`tree_walk`，一次呼叫）→ 比版本號（`fresh_index_cache`）→ 從上一個位置走一步（`collection_next`，一次呼叫；每個節點再呼叫一次 `collection_matches`）→ 把新的位置寫回（GC 的指標，過 write barrier）。
- **Blink**：產生出來的 indexed getter 每次先問 `length()` 做範圍檢查（`if (index >= blink_receiver->length()) return;`）。第一次的 `length()` 進 `CollectionItemsCache::NodeCount`，在**一個迴圈**裡把整個 collection 走完、每個元素放進陣列（`cached_list_`）；之後每次 `[i]` 是長度的比較加陣列的索引。Chromium 的樣本裡走樹的全部在 `IndexedPropertyGetterCallback` → `NodeCount` → `TraverseForwardToOffset` 底下。所以 JS 沒有問 `length`，Blink 的陣列還是建了。

Blink 這一點用三種方式確認過（2026-12-08）：

1. 原始碼：`bindings/scripts/bind_gen/interface.py` 產生 indexed getter 的那段是 `CxxUnlikelyIfNode(cond="${index} >= ${blink_receiver}->length()", …)`；`html_collection.h` 的 `length()` 是 `collection_items_cache_.NodeCount(*this)`、`item()` 是 `NodeAt`；`collection_items_cache.h` 的 `NodeCount` 是 `while (current_node) { cached_list_.push_back(current_node); … }`。
2. 取樣的堆疊：如上。
3. 在 Fedora 的 Chromium 158 上跑一頁（`getElementsByTagName('*')`，每次先增刪一個子節點讓快取失效，再做一件事，各 300 次的平均）：

| 元素個數 | `c[0]` | `c.item(0)` | `c.length` |
| ---: | ---: | ---: | ---: |
| 1000 | 9.0 µs | 1.0 µs | 8.0 µs |
| 10000 | 74.3 µs | 1.0 µs | 79.7 µs |
| 100000 | 620.7 µs | 0.7 µs | 577.7 µs |

`c[0]` 的時間跟著 collection 的大小走、和 `c.length` 一樣；`c.item(0)`（不經過範圍檢查）不變。這也是 Blink 這個做法的代價：只拿第一個的 `[0]` 會走完整個 collection。

步數兩邊都是 n；差在 machopo 把同一遍拆成 n 次各自進出，Blink 是一個迴圈。20 個 suite 那次（5 個 iteration）TodoMVC-jQuery 的 indexed getter 底下，只算走訪：

| | cycle 的樣本 | 指令的樣本 |
| --- | ---: | ---: |
| machopo（`collection_next` 25／108、`collection_item` 10／38、`tree_walk` 12／19、`collection_matches` 5／12、`fresh_index_cache` 1／2） | 53 | 179 |
| Chromium（`Traversal::Next` 的 template 實例 10／49＋內層 9、`TraverseForwardToOffset` 5／19、`NodeCount` 1／16、`NextAncestorSibling` 0／16、`RootNode` 4／12、`IsMatch` 1／9） | 21 | 約 130 |

machopo 多執行約四成的指令（每次 `[i]` 四到五次呼叫的進出、每次重建的描述、每次寫回位置），而且同樣的指令數花的 cycle 也比較多（每個 cycle 約 3.4 個指令對約 6 個）：Blink 的迴圈很短、分支好預測；machopo 的每一步之間隔著回到 V8、建一個 wrapper。逐指令看 machopo 的三個函式沒有單一的熱點，樣本分散在函式的進出和節點的載入上。10 個 iteration 的單位（第 2 段用的）machopo 約 108。

`getElementsByTagName('*')` 每個元素都符合：`tree_walk` 查的是不是 HTML 文件和 quirks mode 都用不到，每一步的比對也不必呼叫。

另外 `NodeList` 的 11 個（`node_list_length`、`node_list_item`）都在 TodoMVC-JavaScript-ES6-Webpack-Complex-DOM，是 `querySelectorAll` 回的靜態清單（已經是陣列的索引），沒有可以拿掉的。

### `querySelector`

| API（所有類別） | machopo | Chromium |
| --- | ---: | ---: |
| `querySelector` | 185 | 66 |
| `querySelectorAll` | 65 | 41 |
| `getElementById` | 21 | 4 |

- `getElementById` 的 21 個裡 17 個是剛好落在它底下的 GC sweep，不是它自己的成本，不在範圍內。
- `querySelector` 最內層：machopo `SelectorQuery::query_first` 79、`Compound::matches` 24、`AttributeSlots::of` 24、`attribute_value_by_id` 22、`selection_range` 6、解析 3；Chromium `SelectorQuery::Execute` 35、callback 10、`ExecuteSearch` 5、解析約 10、`SelectorQueryCache::Add` 3。
- `querySelectorAll`：machopo `query_all` 29、`Compound::matches` 20、`selection_range` 6、`query_selector_all` 5。
- 110 個在 TodoMVC-JavaScript-ES6-Webpack-Complex-DOM。它的原始碼對每個項目用 `` qs(`[data-id="${id}"]`) ``，事件委派每次事件跑一次 `qsa(selector, target)`。selector 的文字每個 id 不同，兩邊都是每次重新解析（machopo 的快取滿 256 個整個清空，Blink 滿 256 個丟掉任意一個）；解析在兩邊都不是主要的成本。
- `selection_range` 落在 `querySelector` 底下（合計 12）要在這一段確認是誰呼叫的。

#### 第 3 段開始時實際量的（2026-12-08）

上面「差在走訪和比對本身」是照樣本的函式名推的，量了之後不對。在兩個瀏覽器上跑 Speedometer 自己的那一頁（`javascript-es6-webpack-complex`，加 100 個項目之後 7143 個元素、class 和屬性名合計 261 個不同的），用 debugging pipe 執行同一段 script，每個 selector 重複幾百到幾千次取平均（µs）：

| `querySelector` | Chromium 158 | machopo |
| --- | ---: | ---: |
| `[data-id="…"]`，從 document（benchmark 的用法；第一個、最後一個、輪流） | 0.5、2.2、1.4 | 19.8、20.7、20.4 |
| `[data-id="…"]`，從 `.todo-list` | 0.9 | 0.77 |
| `nosuchtag`，從 document（整份走完、每個元素比 tag） | 26 | 23.5 |
| `[data-nothing="1"]` | 0.77 | 26.7 |
| `[aria-foo]` | 2.2 | 83.1 |
| `.no-such-class-x` | 8.5 | 1.2 |
| `.qqq` | 58.7 | 18.4 |

200 個不同名字、都不存在的 selector，各自從 document 查：

| | Chromium | machopo |
| --- | --- | --- |
| `[x-probe-N]`：比整份走完的三分之一快的有幾個／中位數／最慢 | 84／15.3／66 | 68／29.3／74.8 |
| `.x-probe-N`：同上 | 128／5.8／17.8 | 106／5.3／37 |

看得出來的：

- **每個元素的成本兩邊相當**：整份走完 machopo 23.5、Chromium 26；沒被跳過的屬性 selector 最慢的 74.8 對 66。
- **差在有沒有跳過子樹**。兩邊的子樹 bloom filter 是同一個設計（32 bit、每個名字兩個 bit、class 和屬性名放在一起，machopo 照 Blink 做的），在這種大小的頁面上跳不跳得掉看這個名字剛好落在哪兩個 bit：同一頁上有的名字 Chromium 快幾十倍、有的 machopo 快幾倍。
- benchmark 用的 `data-id` 在 Chromium 的 hash 下跳得掉、在 machopo 的 hash 下跳不掉，這就是那個 suite 上 147 對 25 個樣本的來源，不是比對慢。
- 200 個名字裡 machopo 跳得掉的比 Chromium 少一些（68 對 84、106 對 128）。

machopo 的 filter 是不是比較滿（2026-12-08 查了，不是）。暫時在 `querySelector` 裡加一段程式（沒有留），在同一頁上把 7143 個元素各自存的 filter 和照規則從子樹裡現有的名字重算的比：

- 多出來的 bit：0 個元素、0 個 bit（少 1 個，是延後寫回的 `style` 屬性，規則本來就不算）。存的就是規則說的，沒有過期或多放的。
- hash 的品質：換一個獨立的 hash（標準函式庫的 SipHash）重算，各層平均的 bit 數幾乎一樣；把 1000 個探測用的名字各走一遍，平均要比對的元素比例是 0.216（屬性）、0.201（class），換 hash 是 0.194、0.179。
- 最上層（`<html>`、`<body>`）32 個 bit 全滿，跳過都發生在第 4 層以下；全部 1024 種 bit 的組合平均要比對 20% 的元素。
- 個別的 selector 要比對的元素數和量到的時間對得上：`[data-id]` 1749 個（另外讀 4653 個節點的 filter）、`[aria-foo]` 5822、`.todo-list` 4601、`.no-such-class-x` 146。

所以 filter 的內容和 hash 都沒有問題；`data-id` 在 machopo 的 hash 下落在常見的兩個 bit 上，純粹是運氣。

另外量到、和 filter 無關的：沒被跳過時整份走完的時間，比 tag 是 23.5 對 26，比屬性是 71.7 對 65，比 class 是 31.7 對 18.3（machopo 對 Chromium）。class 的比對每個元素 machopo 約慢 1.7 倍；1000 個隨機名字平均下來屬性約 25 對 18 µs、class 約 12.5 對 6.5 µs。Speedometer 的取樣裡看不到這一塊（扣掉 `data-id` 那個 suite，`querySelector` 兩邊約 100 對 82 個樣本）。

### `input.value`

machopo 34 對 Chromium 6。machopo 最內層：`StringCache::insert` 8（其下 hash、`Weak` 的 drop、finalizer 的表）、`GlobalHandles::Create` 6、`StringCache::weak_of` 5、`input_value` 5、`new_from_utf8_in_callback` 3。`StringCache::insert` 在整段裡 25 個樣本，24 個來自回傳字串的 getter（`finish_string`）。

#### 第 4 段開始時實際量的（2026-12-08）

20 個 suite 的取樣裡 machopo 共 18586 個樣本、Chromium 20829 個；`input.value` 的 getter 底下是 32 對 6（重數的；排程時數的是 34），setter 底下是 47 對 98。getter 底下的樣本分成兩塊：`finish_string`（V8 沒有這個字串、建一個並登記進快取）26 個，`dom::Cx::input_value` 自己 8 個（其中 4 個在 sanitize 配置新字串）。Chromium 的 6 個裡看得到 `StringCache::SetReturnValueFromString`、`GlobalHandles::Create`、`ExternalOneByteString::set_resource`：它也是每個新字串建一個弱 handle 並登記，和讀原始碼的一致。

在兩個瀏覽器上跑同一頁（四個 `<input>`），每個操作 20 萬次、五輪取中位數（ns；Chromium 158 沒有 PGO）：

| | Chromium | machopo | 不登記快取（E1） | 快取不帶 finalizer（E2） | E2 加上 sanitize 不配置（E3） |
| --- | ---: | ---: | ---: | ---: | ---: |
| `box.checked`（對照） | 8–14 | 8 | 9 | 8 | 8 |
| `input.id`（對照，共用的屬性值） | 13–16 | 14 | 25 | 14 | 14 |
| 讀沒設過值的 input | 12–15 | 80 | 82 | 80 | 29 |
| 讀設成 `''` 之後的 input | 12 | 80 | 80 | 80 | 19 |
| 讀 `value` 屬性的值（沒被改過） | 19–26 | 45–47 | 58 | 47 | 29 |
| 重複讀同一個值 | 20–26 | 43 | 54 | 43 | 26 |
| 設一個新字串 | 635–644 | 492–503 | 499 | 503 | 401 |
| 設一個新字串、讀一次 | 934–1035 | 1109 | 584 | 811 | 676 |
| 其中第一次讀（上兩列相減） | 約 300–400 | 約 610 | 約 85 | 約 310 | 約 275 |
| 設新字串、讀、`trim()`、設成 `''` | 1359–1596 | 1793–1819 | 1247 | 1493 | 1263 |

E1、E2、E3 是丟掉不留的實驗：

- **E1**：`finish_string` 一律不登記（每次讀都複製出新的 V8 字串）。第一次讀便宜很多，但重複讀每次多約 11 ns，共用的屬性值（`id`）也一樣。登記一次約 525 ns、命中一次省約 11 ns，同一個字串要讀到近五十次才划算。
- **E2**：快取留著，弱 handle 不帶 finalizer（`v8::Weak::new`），死掉的項目在表長到上次清完的兩倍時掃一次。第一次讀和 Chromium 相當。
- **E3**：text 類的值沒有換行時直接回原字串，不配置（WebKit 的做法，讀原始碼的）。

只做 E3（單獨量的，兩次）：讀沒設過值的 29、讀設成 `''` 之後的 19、讀 `value` 屬性的值 29、重複讀同一個值 26、設一個新字串 383–387、設新字串讀一次 959–960（第一次讀約 575）、設新字串讀 `trim()` 清空 1500–1509。

第一次讀的 610 ns 花在哪（machopo，在「設新字串、讀一次」的迴圈裡取樣；getter 佔 37%，其中 `finish_string` 31%）：

| | 佔整個迴圈 |
| --- | ---: |
| `StringCache::weak_of`（建弱 handle、finalizer 的 `Box`、登記進 rusty_v8 的 finalizer 表） | 12.5% |
| `StringCache::insert`（含清掉死掉的項目；其中 drop 舊的 `Weak` 9.4%，裡面從 finalizer 表移除 8.2%） | 13.5% |
| 建 V8 字串本身（含它觸發的 GC 3.1%） | 3.7% |

rusty_v8 的 finalizer 表是標準函式庫的 `HashMap`（SipHash）；不帶 finalizer 的 `Weak` 不碰它（讀 fork 的 `src/handle.rs` 確認的）。

讀空字串的 80 ns：`perf stat` 上每次呼叫有 3 次 pipeline resync（`bp_redirects.resync`；重複讀同一個非空的值是 0 次），取樣集中在 `input_value`、`sanitize` 和長度 0 的 `memcmp` 的三個指令上。E3 之後消失。推測是緊密迴圈裡同一個字串的引用計數一加一減、相鄰兩次呼叫的讀寫順序被猜錯；實際的頁面上兩次呼叫隔得遠，不一定會發生（這一點是推的）。

### 屬性的 slot 佔多少（2026-12-08）

Speedometer 的 `javascript-es6-webpack-complex` 那一頁加 100 個項目之後（兩個瀏覽器數到的一樣）：7143 個元素、14797 個屬性（6171 個元素有屬性，最多 7 個）；屬性值合計 487870 個字元，不同的值 410 個、合計 15110 個字元。slot 是 40 bytes 時合計約 592 KB（節點本身 64 bytes 一個，約 457 KB）；16 bytes 時約 237 KB，差約 355 KB，每個元素約 50 bytes。

## realm 的規則

### 上限的實驗（2026-12-08，丟掉不留）

把 `InfoOp::root_node` 的判斷整個拿掉，一律當成「在目前的 realm」（跨 realm 時是錯的，只用來量：不管換成哪種規則，能省的不會超過它）。`bench.py speedometer --sample --against HEAD --suites TodoMVC-jQuery --iterations 10`，兩個版本輪流各三輪：

| | 現在 | 拿掉判斷 | 中位數的變化 |
| --- | --- | --- | ---: |
| indexed getter 底下的 cycle | 422、449、426 | 401、454、365 | −5.9% |
| indexed getter 底下的指令 | 1646、1783、1751 | 1432、1446、1418 | −18.2% |
| 整個 suite 的 cycle | 4130、4321、4245 | 4172、7547、4170 | −1.7% |
| 整個 suite 的指令 | 14760–14983 | 14588–14591 | −2.1% |

指令確實少了（`unwrap_object::<Window>` 89、`realm_document` 73、`v8::machopo::Unwrap` 24、`v8::Context::Global` 21 個指令的樣本歸零），cycle 的三輪互相重疊：10 個 iteration 少約 25 個樣本，換成前面表的單位（5 個 iteration）約 12 個，約每個 iteration 0.5 ms 的上限。真的換成 Blink 的規則還要向 V8 問一次 receiver 的 creation context，實際會比上限少。

和 RFC 0173 第 1 段的結果一致：這條路上的指令在 CPU 上幾乎不佔時間。

### 兩種規則和 WPT

| WPT | 要的 | machopo 現在（節點的文件） | Blink 的規則（receiver）會怎樣（推論，沒跑） |
| --- | --- | --- | --- |
| `dom/traversal/TreeWalker-realm.html`（2 個 subtest） | 另一個 realm 的 `TreeWalker` 走到的節點是節點的文件的 realm 的 | 通過 | 不通過：wrapper 建在 walker 的 realm |
| `dom/nodes/node-creation-realm.html` | 建節點的方法建在目標文件的 realm | 通過 | 回傳的是方法的 receiver（文件）的 realm：通過 |
| `dom/nodes/node-realm-preserved-across-adoption.html` | 沒被碰過的節點搬到別的文件之後還是建立時的 realm | 1 個 subtest 不通過 | 從搬過來的父節點（wrapper 在原本的 realm）讀子節點：通過 |
| `dom/nodes/node-realm-mixed-across-adoption.html` | 同上，混合的情況 | 3 個不通過 | 有的通過、有的不通過 |
| `dom/nodes/node-realm-preserved-across-frameless-adoption.html`、`node-realm-adoption-after-frame-removal.html` | 同上 | 4 個、3 個不通過 | 沒有逐一推 |

規格（whatwg/dom 的 issue 977）要的是節點**建立時**的文件的 realm。三家都是用到才建 wrapper，沒有一家照規格記；兩種規則都只是近似，錯在不同的地方。WebKit 另外在節點搬到別的文件之前先把 wrapper 建在舊文件的 realm，補上「搬過之後才第一次被碰到」的情況（「其他實作」）。machopo 自己的測試 `wrappers_are_made_in_their_relevant_realm` 把現在的規則寫得很細。

## 其他實作

### Blink（chromium `main`，2026-12-08 讀；次數是從原始碼數的，不是量的）

**URL、origin**

- `KURL`：canonical 的字串（`AtomicString`）加各部分的 offset（`url::Parsed`），建構時解析一次；讀各部分是切片，不解析。`Document` 存 `url_`、`base_url_` 等已解析的 `KURL`。
- origin 是 `SecurityContext`（在 `LocalDOMWindow` 裡）的 `scoped_refptr<SecurityOrigin>`，文件自己不存。每次 commit 新文件算一次：`about:` 而且有 owner 的，直接**別名 owner 的同一個物件**；sandbox 帶 origin 旗標的換成 opaque。之後 `pushState`、fragment 只換 URL、origin 不動；`document.open` 把指標換成呼叫者的；`document.domain` 就地改同一個物件（別名的一起變）。
- `SecurityOrigin::CanAccess`：universal access → **`this == other` 比指標** → opaque 比 nonce → 比 protocol → 照 `document.domain` 設過沒有比 host 和 port 或 domain → 比 agent cluster。字串先比指標。
- `contentDocument`：每次取 frame 的文件、`CanAccessWindow`；沒有解析、沒有配置。
- `location.hash`：從 `KURL` 切片；因為是子字串，每次配置一個新的 `StringImpl`。
- `Document::SetURL` 會 `UpdateBaseURL`：每次清空 selector 的快取、走訪所有 `<script>`。

**`querySelector`**

- 快取在 `Document`，照 selector 的文字，上限 256、滿了丟掉任意一個；quirks mode 改變和 `UpdateBaseURL` 時整個清空。
- 只有一個 complex selector 時切成 `Compound`（id、tag、class、exact 的 attribute、簡單的 `:nth-child`、bloom 的 filter）；同一個 compound 第二個 class／id／attribute、`>`、`+`、不是 exact 的 attribute 等要事後跑完整的 `SelectorChecker`。
- 路徑：逗號清單走慢路；有 `#id` 而且 root 在 tree scope、不是 quirks 的從 id 的表跳過去；單一 compound 走不遞迴的 `ExecuteSearchSingleCompound`；其餘是狀態機。
- 每個元素先比 32-bit 的子樹 bloom（子樹裡的 class 和 attribute 的名稱，k=2，只增不減），不過就跳過整個子樹；過了才 `MatchCompound`：id 比指標、tag、class 線性、attribute 線性掃名稱再比值的 `AtomicString` 指標。
- `getElementById`：tree scope 的 `HashMap<AtomicString, MapEntry>` 查一次；JS 的字串已經 externalize 的話直接拿到 `AtomicString`。

**collection**

- `CollectionIndexCache`：長度、上一個存取的節點和 index；`item(i)` 從上一個、開頭或尾端最近的走。
- `CollectionItemsCache`（`HTMLCollection`、`LiveNodeList`）：第一次問 `length` 時走完並把所有項目存成陣列，之後 `item(i)` 是索引。`ChildNodeList` 沒有陣列，子節點增刪時只調長度。
- 失效：子節點變動往上每個祖先的 list 失效；attribute 變動先看 `Document` 上一個 bitmask，沒有任何 collection 關心就直接回。
- 比對照 `CollectionType` switch；tag 和 class 的 collection 有專屬的 template 實例。
- collection 物件掛在 owner node 的 `NodeRareData` 上、照（種類、名稱）去重，重複呼叫回同一個。

**`input.value`**

- `Value()` 回元素上的 `String`（sanitize 在寫入時做），值沒變時每次是同一個 `StringImpl`。
- 回 V8：照 `StringImpl*` 查每個 isolate 一張的弱表；沒有就建 external 的 V8 字串（不複製字元）並登記。同一個 `StringImpl` 重複回傳是一次查表。現在沒有「上一個字串」的捷徑。

**wrapper 的 realm**

- 每個（物件、world）一個 wrapper，main world 的存在物件裡的欄位；realm 只在第一次建時有意義。
- 沒有 wrapper 時建在 **receiver 的 creation context**（`GetReceiver(info)->GetCreationContextChecked`），不看節點的文件。`V8WrapperInstantiationScope` 只比一次目前的 context 是不是它，不是才進去。
- 例外：`Document` 的 wrapper 在自己的 window 初始化時就建好；`contentDocument` 這類回傳值建在被回傳的文件的 frame 的 context；constructor 和 static 用目前的 context；事件的 wrapper 建在 target 的 realm；callback 用 callback 物件的 realm。
- 沒找到說明「另一個 realm 的 `Range`／`TreeWalker` 指到沒有 wrapper 的節點」的註解或測試；從程式推得是建在 receiver 的 realm。

### WebKit（`main`，2026-12-08 讀；次數是從原始碼數的）

**URL、origin**

- `Document::m_url` 是 `WTF::URL`：一條字串加解析好的 offset，只解析一次。`setURL` 不動 origin。
- origin 是 `SecurityContext` 指到的 `SecurityOrigin`，建文件時算一次；`about:blank`、`srcdoc` 和 `javascript:` 的文件和 owner **共用同一個物件**；`document.domain` 就地改；sandbox 換成 opaque。
- `isSameOriginDomain`：universal access → `this == &other` → opaque → protocol、host（字串，先比指標再比內容）、port → domain。
- `contentDocument`：每次 `isSameOriginDomain` 加 agent cluster 的檢查；不解析、不配置。
- `location.hash`：切片，每次配置一條新字串。

**`querySelector`**

- 三層：每個 context node 的結果快取（只收單一 tag 或 class 的 selector，每個 node 最多 8 筆，子節點變動時沿祖先清）；process 全域的解析快取（上限 512，滿了隨機丟一筆）；建 `SelectorQuery` 時決定的 match type。
- 單一 `[a="v"]` 有專屬的 `AttributeExactMatch`：走訪後代、名稱和值都比 `AtomString` 的指標；`Document` 另記一格「第一個帶這個屬性名稱的元素」，下次從它開始走。
- 其餘的 selector 第一次執行時編 selector JIT（x86-64 和 ARM64）。有 id 的從 id 的表開始。
- `getElementById`：JS 的字串不是既有的 atom 就直接回 null、不新增 atom；`HashMap<AtomString, MapEntry>`。

**collection**

- `CollectionIndexCache`：上一個位置、長度，加 `m_cachedList`；第一次問 `length` 時走完並把每個元素放進陣列，之後 `[i]` 是索引。只 `[i]` 不問 `length` 時不建陣列。
- collection 只在快取有效的期間向 `Document` 登記，`Document` 只留每種失效型別的計數；全零時 DOM 變動不走祖先。
- collection 物件掛在 node 的 rare data 上去重。`childNodes` 用同一個 cache、不登記，父節點的子節點變動時直接清。

**`input.value`**

- 值被改過就回 `m_valueIfDirty` 的 reference；否則取 `value` 屬性、每次 sanitize（text 類沒有換行又不超長時回原字串，不配置）。
- 回 JSC：`jsStringWithCache` 只有 VM 上一格「上一個字串」；沒中就建 `JSString` 持有同一個 `StringImpl`，不複製。

**wrapper 的 realm**

- 產生的 getter 把 receiver 的 realm 傳下去；已經有 wrapper 直接回。
- 沒有 wrapper 時 `globalObjectForNode`：比**節點的文件的 window 快取的 global** 是不是傳進來的那個（一次讀、一次指標比較），是就用；不是就用節點的文件的 global；文件沒有 frame 時退回 receiver 的。
- 節點搬到別的文件時，沒有 wrapper 而且新舊文件的 realm 不同的，**先在舊文件的 realm 把 wrapper 建好**（`ensureWrapperForAdoptedNodeWithForeignGlobalObjectIfNeeded`；只管 main world）；被移除、可能成孤兒的子樹的根也先建。

### Gecko（`main`，2026-12-08 讀；次數是從原始碼數的）

**URL、principal**

- `mDocumentURI` 是解析好的 `nsIURI`。principal 建構時把 origin 做成兩個 atom，之後不變；`document.domain` 是另外的旗標和欄位。
- 比較：先 `this == aOther`；兩邊都沒設過 domain 時是 kind 加兩個 atom 指標的比較。
- `contentDocument`：一次 `SubsumesConsideringDomain`；同源時沒有字串、沒有 URL。
- `Location` 把 hash 字串快取在物件上，docshell 換 URI 時清掉。

**`querySelector`**

- 解析快取是 process 全域的兩張表；沒有結果快取，`querySelectorAll` 每次建新的清單。
- 單一 component（`*`、class、tag、`[a]`、`[a=v]`、`#id`）有各自的路；複合的有 id 就從 id 的表開始，否則用最右 compound 的 class、tag 或屬性名稱預篩。
- 每個元素一份 64-bit 的子樹 bloom（local name、class、沒有 namespace 的屬性名稱，k=2），不過就跳過子樹。
- `[a="v"]` 的值：長度 1 到 12 的字串值是 atom、比指標；較長的比長度和內容。
- `getElementById`：id 的表可以直接用字串查，不 atomize。

**collection**

- `ContentList` 是 `mElements` 陣列加狀態（`Dirty`、`Lazy`：前段有效、`UpToDate`）。`length` 走完整棵；`[i]` 超過已知的就從最後一個繼續走，循序存取時多抓最多 64 個。
- 自己是 mutation observer，能增量維護（尾端 append、移除單一元素）；和它無關的變動錯過 128 次就標成 dirty。
- 清單照（root、namespace、tag）去重，另有 32 格的 MRU。`childNodes` 的 `length` 直接是子節點數。

**`input.value`**

- text 類在 editor 初始化之後從匿名的文字節點讀，1-byte 的內容每次轉成新的字串。
- 回 JS：有 refcount 的 buffer 直接共用；SpiderMonkey 每個 zone 一個 4 格的快取（先比指標，短的再比內容），GC 時清空。

**wrapper 的 realm**

- 沒有 wrapper 時一律建在**節點的 owner document 的 global**（`FindAssociatedGlobal(GetParentObject())`），和 receiver、呼叫者無關。每次回傳都比一次物件的 compartment 是不是目前的，不是就包 cross-compartment wrapper。
- 搬到別的文件：已經有 wrapper 而且在別的 global 的留在原處並保住，不搬；沒有 wrapper 的之後建在新文件的 global。

### origin 在哪裡決定（2026-12-08 讀原始碼）

- **Blink**：commit 時 `DocumentLoader::CalculateOrigin` 一個地方決定：有 owner 的文件而且該繼承的，用 owner 的同一個物件（註解：這樣才連 `document.domain` 一起繼承）；否則用 browser process 給的；否則從 URL 建；最後有 sandbox 的 origin 旗標就換成 opaque。算完呼叫一次 `SecurityContext::SetSecurityOrigin`，裡面有 `CHECK`：script 跑過之後不准改變存取權。之後的例外只有 `document.open` 把指標換成呼叫者的（註解：規格沒有、只有 WebKit 和 Blink 這樣做、想拿掉，已經在一個開關後面）。`javascript:` URL 的文件沿用前一份的 origin（複製一份）。沒有 window 的文件（`createHTMLDocument` 等）共用建立它的 window 的 execution context，不另外存。
- **WebKit**：`SecurityPolicy::determineOrigin(URL, sandbox 旗標, 來源的 origin)` 一個函式；`Document::initSecurityContext` 在建文件時先套上 frame 的 sandbox 旗標再呼叫它。通用的 setter（`setSecurityOriginPolicy`）呼叫的地方很少：`initSecurityContext` 的兩條路、`javascript:` URL 的文件設成 owner 文件的、`enforceSandboxFlags` 在之後才加上 origin 旗標時換成 opaque、QuickLook 預覽。有一句 FIXME：目標是讓 `determineOrigin()` 自己決定全部。
- **Gecko**：principal 算好再傳進 `Document::ResetToURI`；沒傳才照 URI 和 load context 算。之後 CSP sandbox 和另一條錯誤頁的路換成 null principal（註解要求這時 window 還沒建起來）；文件拆掉時設成空的。

沒有一家是幾個獨立的 setter 各自更新、結果看順序。

### 三家合起來看

| | Blink | WebKit | Gecko | machopo |
| --- | --- | --- | --- | --- |
| 文件的 URL | 解析好的 `KURL` | 解析好的 `URL` | 解析好的 `nsIURI` | 字串，用到時解析 |
| origin | window 上共用的物件，先比指標 | 文件上共用的物件，先比指標 | principal，先比指標再比兩個 atom | 每次從 URL 算 |
| `length` 之後的 `[i]` | 陣列 | 陣列 | 陣列（可以只有前段） | 從上一個位置走 |
| `querySelector` 跳子樹 | 32-bit bloom | 沒有 bloom；結果快取、JIT | 64-bit bloom | 32-bit bloom |
| 字串回 JS | external，不複製；照指標的弱表 | 持有 `StringImpl`，不複製；一格快取 | 共用 buffer；4 格快取 | 複製成 V8 的字串；照位址的快取 |
| 新 wrapper 的 realm | receiver 的 | 節點的文件的（一次指標比較）；搬動前先建 | 節點的文件的 | 節點的文件的（經過 V8） |

## 參考資料

- Blink：`third_party/blink/renderer/` 底下的 `platform/weborigin/kurl.{h,cc}`、`platform/weborigin/security_origin.cc`、`core/dom/document.cc`、`core/loader/document_loader.cc`、`bindings/core/v8/binding_security.cc`、`core/css/selector_query.cc`、`core/dom/tree_scope.cc`、`core/dom/collection_index_cache.h`、`core/html/collection_items_cache.h`、`core/html/html_collection.cc`、`core/dom/node_lists_node_data.h`、`core/html/forms/html_input_element.cc`、`platform/bindings/v8_value_cache.cc`、`platform/bindings/v8_set_return_value.h`、`platform/bindings/v8_dom_wrapper.h`、`platform/bindings/script_wrappable.cc`。
- WebKit：`Source/WebCore/` 底下的 `dom/Document.cpp`、`dom/SecurityContext.cpp`、`page/SecurityOrigin.cpp`、`page/SecurityPolicy.cpp`、`page/Location.cpp`、`bindings/js/JSDOMBindingSecurity.cpp`、`dom/SelectorQuery.cpp`、`dom/TreeScope.cpp`、`dom/CollectionIndexCacheInlines.h`、`html/CachedHTMLCollectionInlines.h`、`html/HTMLInputElement.cpp`、`bindings/js/JSNodeCustom.{h,cpp}`；`Source/JavaScriptCore/runtime/JSString.h`。
- Gecko：`dom/base/Document.cpp`、`caps/BasePrincipal.h`、`dom/base/Location.cpp`、`dom/base/nsINode.cpp`、`servo/components/style/dom_apis.rs`、`servo/components/selectors/subtree_filter.rs`、`dom/base/ContentList.{h,cpp}`、`dom/html/HTMLInputElement.cpp`、`dom/html/TextControlState.cpp`、`js/src/vm/StringType.cpp`、`dom/bindings/BindingUtils.h`。
- WPT：`dom/traversal/TreeWalker-realm.html`、`dom/nodes/node-creation-realm.html`、`dom/nodes/node-realm-*.html`。
- machopo 的測試：`crates/dom_js/tests/it/wrappers.rs` 的 `wrappers_are_made_in_their_relevant_realm`。
