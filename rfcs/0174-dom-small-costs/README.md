# RFC 0174：DOM 這一側剩下的小項

- 開始日期：2026-12-08
- 狀態：✅ 已完成：2026-12-08（五段裡做了兩段：文件留著解析好的 URL、origin 是建文件時定下來的共用物件；collection 一次走完存成清單。`querySelector`、`input.value`、字串和屬性的表示法三段量過之後不做）
- 細節：`details.md`；進度：`progress.md`

## 摘要

Speedometer 上 DOM 這一類已經和沒有 PGO 的 Chromium 持平，沒有大的結構差距；剩下的是幾個各自獨立的小項，照 JS 呼叫的 API 歸戶之後才看得到：每次同源檢查都重新解析文件的 URL、live collection 的走訪、`querySelector` 每個元素的比對、`input.value` 的 getter。這份 RFC 一項一段地看，每段先讀程式、對照 Chromium、WebKit 和 Firefox、量過再決定做不做、留不留。結果：

- **做了、留著**：文件留著解析好的 URL，origin 是建文件時定下來、可以共用的一個物件（三家的做法）；collection 第一次被問就在一個迴圈裡走完、存成清單（Blink 的做法）。
- **量過、不做**：`querySelector`（差距是子樹 bloom filter 上一個名字的運氣，不是多做的工）、`input.value` 的 getter（全部樣本的 0.17%，量到的兩個改法在 benchmark 上分不出來）、字串和屬性的表示法（只省記憶體，牽動整個字串型別，留到之後一次處理所有字串時再看）。
- 新 wrapper 建在哪個 realm（上一份 RFC 沒選的做法）重新量過，不換。

## 動機

2026-12-08 在 Speedometer 上重新取樣（20 個 suite 各 5 個 iteration，只算計時區間裡 renderer 的 main thread，一個樣本是一百萬個 cycle，約每個 iteration 0.04 ms），machopo 對沒有 PGO 的 Fedora Chromium 158：DOM 2191 對 2150，其中約 200 個是分類的差異，實際約 0.93 倍。RFC 0171 之後建元素的三個候選都量過、都不採用（記在 `docs/performance-gaps.md`）。所以 DOM 這一側沒有一塊大的可以追，剩下的要照 API 一個一個看。

把兩邊的樣本照最內層的 DOM API 歸戶、所有類別合計，machopo 明顯比較多的是這幾項（樣本數，machopo 對 Chromium；拆解在 `details.md`）：

| API | machopo | Chromium | 多在哪裡 |
| --- | ---: | ---: | --- |
| `contentDocument`、`location.hash` 等 | 137 | 12 | 每次同源檢查和每次讀 `location` 都從字串重新解析 URL |
| `HTMLCollection[i]`、`NodeList[i]` | 249 | 150 | 走訪約 63 對 22；新 wrapper 的 realm 判斷約 39 對 0；getter 的外殼約 45 對 25 |
| `querySelector`、`querySelectorAll` | 250 | 107 | 每個元素的比對和走訪 |
| `input.value` | 34 | 6 | 回傳的字串 |

合計約多 400 個樣本，約每個 iteration 16 ms（全部是 17833 個樣本、739.5 ms，約 2%）。每一項都小，但都是「同樣的事 machopo 做了比較多的工」，而且各自獨立。

目標：

- 上面每一項降到和 Chromium 同一個量級，靠少做工，不加新的機制。
- 每段量過才留；量不到、或換來的複雜度不值得的，還原並記下來。
- DOM 這一側整理到沒有已知的、說得出原因的差距。

**不在範圍內**：

- `measureText`（175 對 29）、`getScreenCTM`（57 對 7）：是文字和 SVG 的排版，不是 DOM。
- `dispatchEvent`：所有類別合計 205 對 202，持平。
- `elise` 為了速度的改動（使用者 2026-12-08 決定不追）。
- RFC 0173 否決的各段。其中新 wrapper 的 realm 規則重新量過，還是不換（「理由和其他做法」）。
- 建元素的三個實驗（屬性值只在少數名稱共用、常用名稱比字面、配置時帶連結）：量過不採用。

要解決的 `docs/limitations.md` 裡的限制：無。

## 設計概要

網頁看到的行為不變，除了第 1 段改到的邊角：文件的 origin 從「每次問的時候照 URL、frame 的 owner 和 sandbox 推出來」變成「建文件時定下來」，結果不同的七種情況列在 `progress.md` 的「1b（2026-12-08，Linux x86-64）」，都照新的（已決定的事項 6）。對改程式的人：

- 文件的 URL 解析一次、留著；讀 `location` 的各個部分不再解析。
- 文件的 origin 是一個物件：繼承別人 origin 的文件（`about:blank`、`srcdoc`、`createHTMLDocument` 的……）指到同一個；同源檢查先比是不是同一個物件，不是才比 scheme、host 和 port。sandbox 的 opaque origin、`document.domain` 都記在這個物件上，不再分散在文件的幾個欄位。
- collection 第一次被問元素或長度時走完整個、存成清單，之後是清單的索引；樹變動之後下一次問才重走。

## 詳細設計

每段開始時的樣本和量測在 `details.md`。做了的兩段寫改之前的樣子和最後的設計；沒做的三段寫量到什麼、為什麼不做。

### 1. 文件的 URL 和 origin

改之前：文件資料只存 URL 的字串（`Cx::set_document_url` 是唯一寫入的地方）；origin 不存，每次問的時候推：

- `Cx::origin_document`：找「origin 來自哪份文件」：sandbox 成 opaque 的是自己；有 `origin_source` 的是它（`set_origin_source` 有 12 個呼叫的地方：建 frame、`window.open`、`createHTMLDocument`、`DOMParser`、`new Document()`……）；否則 URL 是 `about:` 或 `javascript:` 而且有 frame 的 owner 的，往 owner 的文件找。為了看 scheme，每次把整個 URL 解析一次。
- `Cx::document_origin`：對那份文件的 URL 再解析一次取 origin。
- `dom_api` 的 `same_origin_domain`：兩邊各呼叫上面兩個，`document_domain` 又各呼叫一次 `origin_document`。兩份不同文件、同一個 origin 的檢查（Speedometer 的 runner 讀 suite 的 iframe 的 `contentDocument` 就是）最多解析七次。
- `dom_api` 的 `history::document_url`、`location::url_of`：`location` 的每個 getter 每次解析。
- `document.domain` 存在 origin 來源的那份文件上；opaque 是文件上的一個旗標。

所以改之前已經有「origin 是共用的」這個概念（`origin_document` 相同就是同一個 origin），只是它是每次推出來的，而且身分是一份文件、不是一個 origin。

做法分兩步，兩步都做了：

- **1a. 文件留著解析好的 URL**：字串旁邊留一份 `url::Url`，`set_document_url` 時解析一次；`location` 的 getter、`history` 改成讀它。origin 的物件管不到 `location`，所以這一步不管 1b 怎麼做都需要。
- **1b. origin 是一個物件**（Blink 和 WebKit 的 `SecurityOrigin`、Gecko 的 principal）：建文件時照 HTML 的「determine the origin」定下來，存在文件資料裡；繼承的直接指到同一個物件。`same_origin_domain` 變成：同一個物件 → opaque → 比 scheme、host、port 或 domain。`origin_source`、opaque 的旗標、存在來源文件上的 `document.domain`、`origin_document` 的走訪都收進這個物件，用到 `origin_document` 當身分的地方（agent cluster、V8 的 security token、cookie、worker）改成用它。

1b 在速度上比 1a 多的大概量不出來（Speedometer 的情況是兩份不同的文件、同一個 origin，兩種做法最後都要比 scheme、host 和 port）；做它的理由是結構：origin 只在一個地方定、一個地方存，同源檢查不再依賴每次重新推。所以 1a 照取樣決定留不留，1b 照測試和結構（使用者 2026-12-08：希望一次根治）。

最後的樣子（已決定的事項 4、5）：origin 是 heap 裡的物件 `SecurityOrigin`，文件資料指向它；`Cx::commit_document_origin` 是唯一決定的地方，每個建文件的地方把 URL、sandbox 和來源一次交給它。做了什麼、測試和量測在 `progress.md` 的「1a（2026-12-08，Linux x86-64）」和「1b（2026-12-08，Linux x86-64）」。

### 2. collection 的走訪

改之前：策略和 Blink 的 `CollectionIndexCache` 相同（記著上一個找到的，從最近的一端走）。多出來的是：

- 每次 `item` 或 `length` 都先建一份走訪的描述（`tree_walk`）：查 root 的文件、是不是 HTML 文件、是不是 quirks mode。多數種類的 collection（`getElementsByTagName('*')`、`children`、`forms`……）用不到後兩樣。
- 每走一步在所有種類之間分派一次（`collection_matches`）。
- Blink、WebKit 和 Gecko 都把走到的元素存成陣列，之後 `item(i)` 是陣列的索引；machopo 沒有這一層。jQuery 清理舊元素時只用 `[i]`、不問 `length`，但 Blink 的 indexed getter 自己每次先問 `length()` 做範圍檢查，第一次就在一個迴圈裡走完、建好陣列。

把走訪的樣本拆開（`details.md` 的「走訪多在哪裡」，2026-12-08 第 2 段開始時改寫）：兩邊都走 n 步；machopo 把這一遍拆成 n 次 `[i]` 各自進出（每次重建描述、比版本號、四到五次呼叫、寫回位置），Blink 是一個迴圈。只算走訪，cycle 的樣本 53 對 21、指令 179 對約 130；另外 11 個在 `NodeList`，是 `querySelectorAll` 的靜態清單，沒有可以拿掉的。

做法（「已決定的事項」7）：照 Blink，第一次 `[i]` 或 `length` 就整個走完、存成陣列。失效沿用照版本號的檢查，游標和往回走的程式拿掉了。走訪底下的 cycle 和指令各降約兩成（`progress.md` 的「2（2026-12-08，Linux x86-64）」）。

### 3. `querySelector` 每個元素的成本

**不做**（已決定的事項 9）。現況：結構已經和 Blink 現在的 `SelectorQuery` 相同（切成 compound、照子樹的 bloom filter 跳過、屬性值比位址、照文字的快取），解析也不是問題（3 個樣本）。樣本上 machopo 的 `query_first`、`Compound::matches`、`AttributeSlots::of`、`attribute_value_by_id` 合計 149，Blink 的 `SelectorQuery::Execute` 和 `ExecuteSearch` 合計 40，幾乎都在 TodoMVC-JavaScript-ES6-Webpack-Complex-DOM，它對每個項目從 document 用 `[data-id="…"]` 查。

在兩個瀏覽器上實際跑那一頁之後（`details.md` 的「第 3 段開始時實際量的（2026-12-08）」）：差的不是每個元素的成本，是 `data-id` 這個名字在 Chromium 的 hash 下子樹的 filter 跳得掉、在 machopo 的 hash 下跳不掉；同一頁上也有反過來的名字。machopo 的 filter 存的和規則算的一樣，hash 也沒有比較差。

### 4. `input.value` 的 getter

**不做**（已決定的事項 10）。小（34 對 6）。現況：每次讀都把字串登記進字串快取（`StringCache::insert`），而剛打的字本來就是新的字串。Blink 回傳的是元素上同一個 `StringImpl`，V8 的字串直接指向它的內容、不複製。

在兩個瀏覽器上量過、做過三個丟掉不留的實驗（`details.md` 的「第 4 段開始時實際量的（2026-12-08）」）：getter 是全部樣本的 0.17%，getter 加 setter 是 79 對 104 個樣本，已經比 Chromium 少。量到的兩個改法記在「之後的可能」。

### 5. 字串和屬性的表示法

**不做**（已決定的事項 11）：它牽動整個字串型別，留到之後一次處理所有字串時再看。原本排在最後，當成記憶體和結構的整理。現況：一個屬性的 slot 是 40 bytes（排程時寫 48 是算錯；2026-12-08 照同樣的欄位編一個小程式量的：`RefCell<DomString>` 32、加名稱 40。`Attribute { name: Cell<u32>, value: RefCell<DomString> }`，`DomString` 是 `Rc<str>` 加 flags，24 bytes），三家都是 16 bytes。屬性值的共用被 id 和 name 的表、style 的 rule index、attribute selector 的位址比對、`dom_js` 的字串快取依賴。slot 要到 16 bytes，字串得是一個 word 的指標、長度和旗標放在字串自己的那塊記憶體裡，標準函式庫沒有現成的，自己做要 `unsafe`（規則是只在 `bindings` 和 `ipc`）。在 Speedometer 的一頁上數到的大小在 `details.md` 的「屬性的 slot 佔多少（2026-12-08）」。

### 測試

- 每段的行為不變，靠現有的測試守：`dom`、`dom_api`、`dom_js`、`style` 的測試，相關目錄的 WPT（第 1 段：`html/browsers/origin/`、`html/browsers/history/`、`html/browsers/windows/`、`html/semantics/embedded-content/the-iframe-element/`、`url/` 裡用到 `location` 的，以及 sandbox 和 `document.domain` 的；第 2 段：`dom/collections/`、`dom/nodes/`；第 3 段：`dom/nodes/` 裡 `querySelector` 的）。
- 每段新增的不變式各有測試並跑 mutation test（例：URL 換了之後留著的那一份跟著換；`pushState` 不換 origin；繼承的文件和來源是同一個 origin 的物件；sandbox 成 opaque 的是新的物件；`document.domain` 設在共用的物件上、共用的一起變）。
- 同源檢查是安全的邊界：第 1 段改之前先把現在每種文件（頂層、子 frame、`about:blank`、`srcdoc`、`javascript:`、`window.open`、`createHTMLDocument`、`DOMParser`、sandbox）的 origin 和彼此同不同源寫成表格式的測試，改完同一份測試要通過；結果不同的逐一列給使用者看。
- debug build 的交叉檢查照舊（selector 的 compound 路和一般的比對互相對照、bloom 跳過的子樹沒有符合的）。

### 分階段

一項一段，照上面的順序；每段可以獨立 merge，也可以獨立還原。

1. 文件的 URL 和 origin（1a：解析好的 URL；1b：origin 的物件）：做了，留著。
2. collection 的走訪：做了，留著。
3. `querySelector` 每個元素的成本：量過，不做。
4. `input.value` 的 getter：量過，不做。
5. 字串和屬性的表示法：不做。

每段的流程：讀程式和三家的做法 → 列那一段要決定的事 → 做 → 量 → 留或還原。

## 缺點

- 每項都小，合起來約 400 個樣本（全部的 2% 左右），而且取樣的雜訊在單一 suite 上約 1% 到 2%，小的幾段可能量不出來。
- 第 1 段的 1a 多一份要和字串保持一致的資料（寫入只有一處，風險小）。
- 第 1 段的 1b 改的是同源檢查：做錯是安全問題，而且它在速度上多的大概量不出來。靠改之前先寫好的表格式測試和相關的 WPT 守。

## 理由和其他做法

- **不做**：DOM 這一類已經持平，不做也不落後。做的理由是這幾項都是明確的重複做工，整理掉之後這一側沒有已知的差距，之後取樣時不用再繞過它們。
- **第 1 段只留解析好的 URL，不做 origin 的物件**：改動小，Speedometer 上的差距大概就補完了。不選：origin 還是每次推出來的，同一件事（origin 來自誰、是不是 opaque、`document.domain`）分散在文件的幾個欄位和一段走訪裡；使用者希望一次根治。
- **第 1 段只比 scheme 的前綴、同一份文件提早回**：最小，但 `document_origin` 和 `location` 還是每次解析。不選。
- **新 wrapper 的 realm 換成 Blink 的規則**（建在 receiver 的 creation context，不看節點的文件；RFC 0173 的決定 2 沒選的做法）：重新量過，不換。machopo 現在每次要向 V8 要目前的 global、unwrap 成 window、讀它的文件，和節點的文件比（約 39 個樣本，幾乎都在 TodoMVC-jQuery）。把判斷整個拿掉當上限（跨 realm 時是錯的，只用來量；`details.md` 的「上限的實驗（2026-12-08，丟掉不留）」）：indexed getter 底下的指令少 18%，cycle 的中位數少 5.9%、三輪互相重疊，約每個 iteration 0.5 ms 以內；真的換成 Blink 的規則還要向 V8 問一次 receiver 的 context，會更少。換了之後 WPT 有增有減（`details.md` 的「兩種規則和 WPT」），WebKit 和 Gecko 也都用節點的文件。
- **每項各開一份 RFC**：太碎；它們的做法和量法相同。

## 先例

逐項的比較在 `details.md` 的「其他實作」。摘要：

- **URL 和 origin**：Blink 的文件存解析好的 `KURL`（canonical 的字串加各部分的 offset），讀各部分不解析；origin 是 window 上一個 refcounted 的物件，`about:blank`、`srcdoc` 和 `document.open` 直接別名同一個物件，`CanAccess` 第一步就是比指標。`contentDocument` 每次檢查不解析、不配置。
- **collection**：Blink 的 `CollectionIndexCache` 加 `CollectionItemsCache`（問過 `length` 之後是陣列）；collection 物件掛在 owner node 上去重。
- **`querySelector`**：Blink 現在是 compound 的狀態機加每個元素 32-bit 的子樹 bloom，屬性值比 `AtomicString` 的指標；machopo 已經照這個做。
- **`input.value`**：Blink 回同一個 `StringImpl`，V8 那邊是照指標查的弱表，字串是 external 的、不複製。
- **wrapper 的 realm**：Blink 用 receiver 的 creation context；`Document` 自己和事件另外處理成自己的、target 的 realm。

WebKit 和 Gecko：

- **URL 和 origin**：兩家的文件也都存解析好的 URL；origin（Gecko 是 principal）是共用的物件，比較的第一步是比指標，Gecko 再比兩個 atom。三家的 `contentDocument` 都不解析、不配置。Gecko 的 `Location` 還把 hash 的字串快取在物件上。
- **collection**：兩家也都在問過 `length` 之後留一個陣列（Gecko 的可以只有前段，循序存取時多抓一些）。三家都有這一層，machopo 沒有。
- **`querySelector`**：WebKit 沒有 bloom，靠每個 node 的結果快取（只收單一 tag 或 class）、單一 `[a="v"]` 的專屬路和 selector JIT；Gecko 是 64-bit 的子樹 bloom（多放 local name）。
- **`input.value`**：兩家回 JS 都不複製字元（JS 的字串持有或共用同一個 buffer），快取只有一格（WebKit）或四格（Gecko）。
- **wrapper 的 realm**：兩家都用節點的文件的 realm。WebKit 的判斷是一次指標比較（節點的文件的 window 快取的 global 是不是 receiver 的），並在節點搬到別的文件之前先把 wrapper 建好；Gecko 一律建在 owner document 的 global。

## 已決定的事項

2026-12-08（使用者確認）：

1. **新 wrapper 的 realm 規則不換**：上限量過在雜訊裡（「理由和其他做法」）。
2. **每段做完取樣**：在受影響的 suite 上用 `bench.py speedometer --sample --against` 和上一版輪流取樣三輪，看那個 API 底下的 cycle；看得到下降（超過兩邊各自的雜訊）才留，看不到就還原並記下來。第 1 段的 1b 例外，見下一條。
3. **第 1 段做到 origin 的物件**（使用者：希望一次根治）：1a 留解析好的 URL，1b origin 是建文件時定下來、可以共用的物件。不選只做 1a、不選只比前綴（「理由和其他做法」）。1b 照測試和結構決定，不照取樣。

2026-12-08（1b 開始前，使用者確認）：

4. **origin 是一個 GC 管的物件，文件指向它**；繼承的文件指到同一個。裡面是 scheme、host、port 或 opaque，和 `document.domain`。同源檢查先比是不是同一個物件。不選「身分照舊是來源的那份文件，只在每份文件上快取推出來的結果」：行為不變、風險最小，但同一件事還是分散在幾個欄位。
5. **origin 在一個地方決定**：每個建文件的地方把 URL、sandbox、來源一次交給同一個函式，當場決定；原本分開的「設來源」和「sandbox 成 opaque」併進去。之後只有同源的 URL 變更（`pushState` 等）會再設 URL，不動 origin。「之後才知道要換成 opaque」的窄入口沒有留：整理時確認實際的程式沒有這條路（sandbox 旗標在 commit 時就有），只有測試在文件建好之後才設旗標；之後才設的旗標（`set_document_sandbox`）只記著、不動 origin。定了之後從別的地方再設，在 debug build 是 assert（Blink 的 `SetSecurityOrigin` 是 `CHECK`）。不選「三個 setter 留著、各自更新 origin 的物件」：結果會看呼叫的順序。三家都是前者（`details.md` 的「origin 在哪裡決定（2026-12-08 讀原始碼）」）。

2026-12-08（1b 做完，使用者看過之後確認）：

6. **1b 留著，和改之前結果不同的七種情況都照新的**（`progress.md` 的「1b（2026-12-08，Linux x86-64）」）：對照的表格式測試改完一字不改地通過；初始 `about:blank` 的 window 沿不沿用的兩種情況照 HTML 的 same origin-domain，和 Blink 的 `ShouldReuseDOMWindow` 一致（子 frame 被別的 origin 的文件導覽到 `about:blank` 時建新的 window；popup 被同源的 opener 導覽過去時沿用）。不選「把建好之後換 token 的那一步加回來」維持原樣：舊的做法會讓新文件拿到舊 origin 放過東西的 window。

2026-12-08（第 2 段開始時）：

7. **collection 照 Blink 做陣列**：第一次 `[i]` 或 `length` 就在一個迴圈裡把整個 collection 走完、存成陣列，之後是陣列的索引。Blink 這樣做用原始碼、取樣的堆疊和在 Chromium 上實際跑三種方式確認過（`details.md` 的「走訪多在哪裡」）。不選只存走到的前段（Gecko 的方向）：那是沒有量過、也沒有哪一家照著做的設計，這份 RFC 到這裡已經有幾次照推論提的看法被量測推翻，選確認過的做法。不選不做：差距在「n 次各自進出」對「一個迴圈」，小修只拿掉一小塊。代價（知道而接受）：只拿第一個的 `[0]` 會走完整個 collection，和 Chrome 一樣。

2026-12-08（第 2 段量完）：

8. **第 2 段留著，不往「只存前段」走**：走訪底下的 cycle 和指令都降約兩成、範圍不重疊（`progress.md` 的「2（2026-12-08，Linux x86-64）」），整個 suite 看不出來；留，因為比原本少一種機制（游標和往回走的程式拿掉了），還帶兩個修正。不做只存前段的做法：它相對現在的好處只在「只拿前幾個」的用法，Speedometer 沒有 suite 這樣用、量不到；剩下的差距在把元素放進清單和每次取出來的成本，它不會改善。放進清單的成本要動 elise 才省得掉，不追。

2026-12-08（第 3 段量完現況）：

9. **第 3 段不做**：那個 suite 的差距來自 `data-id` 一個名字落在哪兩個 bit，是運氣，不是 machopo 多做了工（`details.md` 的「第 3 段開始時實際量的（2026-12-08）」）。不選加寬 filter（Gecko 的是 64 bit）：節點是 56 byte、加 header 剛好一個 64-byte 的格子，旗標的 byte 都滿了，多 4 byte 每個節點都掉到下一個大小。不選同樣 32 bit 換分法（class 和屬性名分開）：沒有量過、三家都沒有這樣做，各自的 bit 變少更容易滿。不選換 hash 到 `data-id` 跳得掉：那是對著 benchmark 調。順帶量到 class 的比對每個元素約慢 Chromium 1.7 倍，Speedometer 的取樣看不到，這份 RFC 不追，記在效能差距的文件裡。

2026-12-08（第 4 段量完現況）：

10. **第 4 段不做，兩個改法留在「之後的可能」**：getter 底下 32 個樣本是全部的 0.17%，不管做哪個改法，取樣三輪都分不出來，照「看得到下降才留」做完也要還原；getter 加 setter 合計已經比 Chromium 少（79 對 104）。不選只做 sanitize 的捷徑並改用每次呼叫的時間當標準：那是為這一段放寬規則。不選字串快取不帶 finalizer：死掉的項目和它們握著的文字要等表長到兩倍才清，記憶體放得晚，換到的在 benchmark 上看不到。

2026-12-08（第 5 段開始前）：

11. **第 5 段不做**（使用者：這會影響字串型別的處理方式，等之後想一次處理所有字串的狀況時再看）：它只省記憶體（Speedometer 的一頁上約 355 KB、每個元素約 50 bytes），要換掉 `DomString` 的表示法，整個 DOM 的字串都跟著動，而且要先定 `unsafe` 的規則。不選不用 `unsafe` 的寫法（指標指向一個小結構、裡面再指向文字）：每個字串兩次配置、讀文字多跳一層。不選用現成的 crate 或放寬 `unsafe` 的規則：留到處理所有字串時一起定。

## 待決定

無。

## 之後的可能

- paint 這一類（1381 對 1235，1.12 倍）還沒細看過。
- `measureText` 和 `getScreenCTM` 在文字和 SVG 那一側。
- 字串的表示法（原本的第 5 段）：`DomString` 是 `Rc<str>` 加一個 word 的旗標，握著它的地方每個多帶兩個 word，屬性的值再加一個 `RefCell` 的計數；三家的字串是一個指標。要做的話和所有字串的用法（屬性、文字節點、input 的值、回給 JS 的快取、id 和 name 的表）一起設計，並先定 `unsafe` 的規則。
- input 的 sanitize 在沒有東西要改時回原字串、不配置（`details.md` 的「第 4 段開始時實際量的（2026-12-08）」的 E3）：三家都有這個捷徑（Blink 的 `TextFieldInputType::SanitizeValue`、WebKit 的 `sanitizeValue` 開頭先找換行，Firefox 的 `StripCRLF` 在原字串上做；讀原始碼的）。只動 `dom::Cx::sanitize` 一個函式（回傳借用或新配置的字串）。單獨量到重複讀 43 → 26 ns、設值 約 500 → 約 385 ns；Speedometer 上碰得到的約 8 個樣本。
- 字串快取的弱 handle 不帶 finalizer、死掉的項目在表長到兩倍時掃（同一節的 E2）：新字串第一次回給 JS 約 610 → 約 310 ns，和 Chromium 相當，所有回傳字串的 getter 都受益（`finish_string` 共 60 個樣本）；拿掉 finalizer、死亡清單和 `prune`。代價是死掉的項目留得比較久，共用屬性值的表也跟著晚清；要做的話先比兩個版本的記憶體。
