# RFC 0171：`innerHTML` 建樹的成本

- 開始日期：2026-12-07
- 狀態：✅ 已完成：2026-12-08
- 細節：無（還沒有需要分出去的）
- 進度：`progress.md`

## 摘要

開始時（2026-12-07）設定 `innerHTML` 是 Speedometer 3.1 上 JS 呼叫的 DOM API 裡最花時間的一個，佔 machopo 全部時間的 8%，比沒有 PGO 的 Chromium 多用兩成的 CPU；多的全部在「解析加建樹」那一段。Chromium、WebKit、Firefox 建樹時都只接指標、不通知，machopo 的 fast path 那時每建一個節點就跑一次完整的插入。這份 RFC 把這條路上比三家多做的工一段一段拿掉，每段量了再決定留不留。四段都做了：

1. 照 Chromium，fragment 裡只接指標，登記在接上目標時一次做（舊的 DOM 上做過，換 DOM 時沒有帶過來）；掃描到建樹之間元素的名稱用編號傳。
2. 一個元素的屬性放在一個物件裡（原本是清單的兩個物件加每個屬性一個）。
3. `<input>` 少一個物件（表單關聯用到才建）。同一段的「空白文字的字串從表拿」量到是反效果，沒有採用。
4. 掃描時每段文字和屬性值只看一趟；插入和移除時表單的步驟只走子樹一趟；connected 的步驟只對可能有事要做的節點呼叫。

結果（2026-12-08，數字在 `progress.md`）：設定 `innerHTML` 用的 CPU 少 29%，從沒有 PGO 的 Blink 的 1.2 倍降到 0.82 倍（解析加建樹 0.99、換掉舊的子節點 0.53）；目標的 0.77 倍沒有到，剩下的在建元素本身。TodoMVC-jQuery 快 16%，Speedometer 20 個 suite 的幾何平均快 1.5%，對 Chrome for Testing 的幾何平均從 1.16 到 1.12。

## 動機

使用者的目標是不靠 PGO 追平有 PGO 的 Chrome。Google 的 build 讓 Chrome 的 C++ 快約 1.3 倍，所以每一類用的 CPU 要降到沒有 PGO 的 Blink 的 0.77 倍左右才抵得掉。2026-12-07 的取樣（machopo 和 Fedora 的 Chromium 158，各 20 個 suite × 5 個 iteration，一個樣本是 100 萬個 cycle，約等於每個 iteration 0.04 ms），照「JS 呼叫了哪個 DOM API」分，設定 `innerHTML` 底下：

| | machopo | Blink（沒有 PGO） | 目標（Blink 的 0.77 倍） |
| --- | ---: | ---: | ---: |
| 解析加建樹 | 1197 | 825 | 635 |
| 把舊的子節點換成新的 | 357 | 447 | 344 |
| 合計 | 1554 | 1300 | 約 1000 |

machopo 的 1554 個樣本裡 1246 個在 TodoMVC-jQuery、266 個在 TodoMVC-JavaScript-ES6-Webpack-Complex-DOM：這兩個 suite 每次改動都把整份清單重新用 `innerHTML` 設一次。jQuery 的樣板每個 `<li>` 建出 15 個節點：六個元素，其中三個是表單控制項（兩個 `<input>`、一個 `<button>`）；九個文字節點，其中八個是 tag 之間的換行加縮排，只有一個是標題。jQuery 載入時的功能偵測建過 `<form>`、`<fieldset>`、`<select>` 和 radio button，所以表單的每一種步驟在這一頁都打開了。

machopo 的「解析加建樹」拆開（`html::fast_path::scan` 316，`html::fast_path_build::build` 839，其餘 42）：

| `build` 裡 | 樣本 | 內容 |
| --- | ---: | --- |
| 建元素連同屬性 | 387 | `make_element` 106（其中每個 input 的表單關聯和型別 70）、`attribute_changed` 81、屬性的清單 58、每個屬性的 GC 物件 41、值的 intern 47 |
| 插入 fragment | 226 | `link` 177，其中表單的步驟 77、方向 14 |
| 文字節點 | 98 | 節點和它的資料是兩個物件 |
| 名稱從字串查編號 | 69 | `names::intern`，`find_fixed` 54 |

「把舊的子節點換成新的」的 357：fragment 的子節點接上目標 240（其中先把它從 fragment 移除 45，這裡面表單的移除步驟 32）、移除舊的子節點 113。

目標：

- 設定 `innerHTML` 用的 CPU 從 1554 個樣本往 1000 走，照段量、照量到的決定留不留。做完是 1067（「理由和其他做法」的「做完之後和三家比」）。
- 少做工，不加快取：每一段都要說得出拿掉的是哪一件三家都沒做的事。

**不在範圍內**：

- 邊掃邊建（一趟）。RFC 0062 的決定第 3 條否決過：掃到一半失敗時，已經建好的元素跑過屬性的 hook（`<img>` 照樣抓圖）；machopo 的 fast path 收 `<img>` 和 `on*`，Blink 為了一趟建不收。Firefox 也是先驗完再建。
- tokenizer 和 tree builder（完整的 parser）；`scan` 掃文字的速度本身。
- binding 每次呼叫的固定成本、GC 的回收那一側：另外的 RFC。
- 照字串重用上次的結果（WebKit 的做法，見「先例」）。

這份 RFC 不解決 `docs/limitations.md` 裡的限制。

## 設計概要

對寫網頁的人沒有看得到的差別：`innerHTML`、`outerHTML`、`insertAdjacentHTML`、`DOMParser`、`createContextualFragment` 的結果和現在一樣，只是快一點。

對之後改 `dom` 的人：新增一種「節點插入時要做的事」時，照舊寫在一般的插入（`Cx::inserted`）裡。fast path 建樹時不跑它，但保證每個節點在 script 看得到之前都跑過一次（接上目標時，或 fragment 要留著時在建完之後），debug build 檢查。

## 詳細設計

### 第 1 段：fragment 裡只接指標，名稱用編號傳

1. **只接指標的 append**（Blink 的 `ContainerNode::ParserAppendChildInDocumentFragment`）：`parent` 在 fast path 剛建、還沒有人看得到的樹裡，`child` 是剛建的節點（沒有 parent，同一份文件）。只寫 parent 和 sibling 的指標、把 `child` 的 bloom 加到 `parent`、算 `child` 這棵子樹的方向，不跑 `remove`、`adopt`、`inserted`。方向不能留到接上目標時才算（2026-12-07 實作時發現）：每個元素存著照父節點算出來的方向，之後往下更新時遇到自己沒變的元素就停，子樹接上目標時頂層的元素沒變，底下沒算過的就一直是錯的。沒有 `dir` 的頁面這一步只讀一個旗標。
2. **由下往上接**（Blink 的 `ParseChildren`）：`build` 在 `Event::End`（void 元素和文字是當下）才把節點接到它的父節點，這時它的子樹已經完整，bloom 只要加到父節點一次，不用往祖先走。兄弟的順序不變。
3. **子節點有步驟的父節點**：fast path 現在收的元素（`fast_path::is_known`）沒有「子節點變了自己要做事」的（`<select>`、`<textarea>`、`<picture>` 都不收），所以每個父節點都能只接指標。debug build 檢查建出來的父節點沒有 `CHILDREN_HOOKS`；之後 fast path 收進這種元素時，它的子節點要用一般的 `insert`。
4. **誰來跑 `inserted`**：parser 交出來的 fragment 是另一個型別（`dom::NewFragment`），記著它的子節點登記過沒有（fast path 建的沒有，完整的 parser 建的有）。它不是節點，交不到 script 手上；只有下面幾個函式收它：
   - 馬上要搬走的（`innerHTML`、`outerHTML`、`insertAdjacentHTML`）：`replace_all_new`、`replace_with_new`、`pre_insert_new`。子節點沒登記過時，拿子節點只拆指標（不跑 `removed`：沒有登記過的東西），接上目標照舊走 `link` 和 `inserted`，那裡本來就走整棵子樹（表單的 owner、connected 的步驟）。
   - 要留著的（`createContextualFragment`）：`finish_new_fragment` 對每個頂層的子節點跑一次 `inserted`，交回一般的 fragment（Blink 的 `ParserFinishedBuildingDocumentFragment` 的 `kNotify`）。`setHTMLUnsafe` 要認 declarative shadow root，不走 fast path，照舊拿一般的 fragment。
   - `DOMParser` 的整份文件：頂層的子節點用一般的 `insert` 接到 `<body>`。

   原本的設計是在 fragment 上放一個旗標、debug build 檢查 operation 結束時沒有 fragment 帶著它。改成型別（2026-12-07 實作時）：節點的旗標位元已經用滿，而且型別讓「沒登記的 fragment 不會被當成一般的 fragment」在編譯時就成立，一般的 `insert` 不用多一個判斷。
5. **`scan` 傳元素名稱的編號**（Firefox 的 token 帶 tag 的索引）：`scan` 本來就要判斷名稱認不認得，改成查一次 `names` 的固定表、之後的檢查都比編號，`Event::Start` 帶編號，`build` 不再從字串查；end tag 直接和開著的元素的名稱比。屬性的名稱留著字串、建的時候才登記（「已決定的事項」第 5 條）。

量到的（每 5 個 iteration，兩個 suite）：1471 → 1299，和沒有 PGO 的 Blink 持平；TodoMVC-jQuery −7.6%。比原本估的少（估少約 250，量到 172）：接進 fragment 那一步估剩約 50、量到約 82（方向還要算）；名稱估少 49、量到很少（屬性的名稱沒有搬，第 5 條）。

### 第 2 段：屬性的存法

現在每個有屬性的元素是一個 `HeapVector`（清單和它的 store，兩次配置）加上每個屬性一個 GC 物件（名稱和值），每個屬性物件各有一個 finalizer（值是計數的字串）；`Attr` 節點指向屬性物件；讀一個屬性要走清單、store、屬性物件三層。三家都把屬性連續放在一塊：

| | 屬性放哪裡 | 元素之間共用嗎 | `Attr` 節點 |
| --- | --- | --- | --- |
| Chromium | 元素資料裡的陣列：parser 建的是不可變的（`ShareableElementData`，屬性接在物件後面），第一次被改時複製成可變的（`UniqueElementData`，inline 容量 4） | 同一份文件裡 tag 和屬性都一樣的共用一份（`ElementDataCache`） | 記著元素和名稱，值從元素讀；拿下來之後自己留值 |
| WebKit | 同 Chromium 的兩種 | 共用（`DocumentSharedObjectPool`） | 同 Chromium |
| Firefox | 每個元素一個緩衝區（`AttrArray`：個數、容量，後面接名稱和值），不夠時換一塊（16 個以內每次加 4） | 不共用 | 經過元素的屬性表找回元素，值從元素讀 |

做法（「已決定的事項」第 6 條：不共用；第 7 條：slot 在物件裡）：

1. **一個元素一個屬性物件**：個數，加上固定容量的 slot（名稱的編號和值）。8 個 slot 以內，slot 就在物件裡：heap 的物件大小是固定的，所以 1、2、4、8 個 slot 各一種型別（`AttributeList1`、`2`、`4`、`8`），元素的邊不分型別，讀的時候照物件的型別分（短的先比）。超過 8 個的（`LongAttributeList`）slot 在 GC heap 外的一塊。一個物件、一個 finalizer。原本只做 heap 外的那一種，量過之後改的，理由在第 7 條。
2. **slot 不搬**：每個 slot 只能填一次（`OnceCell`：空的 slot 在型別上就是空的，填過的不會被清掉或重填）；值就地改（每個 slot 的值照舊是一個 `RefCell`）；加屬性時還有空的 slot 就寫進去、個數加一，沒有就配一個容量大一些的新物件、把 slot 複製過去、換掉元素的指標；移除屬性時配一個少了它、容量一樣的新物件（反覆拿掉又加回同一個屬性時，加回去不用再配；拿掉最後一個就沒有物件）。舊的物件在這個 DOM operation 裡還活著，所以借出去的值（`StrRef`）照舊在整個 operation 裡有效，行為和現在一樣：已經借出的值不會因為別的屬性加了或拿掉而變。不用新的 `unsafe`。
3. **parser 一次配好**：fast path 知道屬性的個數，配放得下的最小的一種（超過 8 個時剛好那麼大）；個數一個一個加上去，每加一個跑那個屬性的 `attribute_changed`，所以步驟看到的屬性和現在一樣（只有它之前的）。
4. **`Attr` 節點記著元素和名稱**：在元素上時，值從元素的 slot 讀；拿下來時把值複製到自己身上。元素留著的 `Attr` 照名稱找（現在照屬性物件找）。
5. **容量**：parser 和 clone 配放得下的最小的一種（3 個屬性用 4 個 slot 的，5 到 7 個用 8 個 slot 的）；API 一個一個加時，從 2 開始每次加倍，和四種大小對得上。容量錯了結果還是對的、只是多配置，所以 debug build 數建了幾個屬性物件，讓測試看得到。

不做的：在 elise 加長度不固定的資料物件（一種型別、大小剛好、不用照型別分）。屬性這種小的資料幾種固定大小就夠，不值得為它動 GC 的每一條路；列在「之後的可能」。

### 第 3 段：input 和文字節點的配置

第 2 段之後，每 5 個 iteration 的 1236 個樣本裡，建文字節點 87（節點和資料物件的兩次配置 64、其餘 23，當時以為是字串）、input 的表單狀態 62。jQuery 的樣板每一項是 6 個元素、9 個文字節點，其中 8 個是「換行加空白」。

| | 文字節點 | 一個 `<input>` |
| --- | --- | --- |
| Chromium | 資料是節點物件的一個欄位（有計數的字串）；fast path 對「換行加空白」從一張表拿字串（`NewlineThenWhitespaceStringsTable`） | 元素、`InputType`、`InputTypeView`；表單關聯（`ListedElement`）是元素物件的一部分 |
| WebKit | 同 Chromium，表到 32 個空白 | 元素、`InputType` |
| Firefox | 節點裡是緩衝區；fast path 每個文字各建一個，沒有看到共用 | 型別直接放在元素裡（`mInputTypeMem`），一個物件 |
| machopo 之前 | 節點、資料的物件、字串（每個各配一份） | 節點、element data、表單關聯（16 個欄位）、型別狀態 |

做法（「已決定的事項」第 9、10 條）：

**input 的型別狀態掛在 element data 上**：`ElementData::input`，不經過表單關聯；表單關聯照其他 listed 的元素，等有 form owner、`labels`、fieldset 的 disabled 快取要記的時候才建。沒有 form 的頁面上，一個 input 少一個物件。

做了、量了之後拿掉的：**「換行加空白」的字串從一張表拿**（thread 的一張固定的表，「換行加 N 個空格」N 到 32 各一個字串）。建文字節點的樣本反而變多（兩輪 502 → 615、540 → 647；指令 2174 → 2968）：原本以為字串佔 140 個樣本，實際上配置加複製只有約 30 到 45（mimalloc 的 fast path 加 20 個 byte 的複製），判斷「是不是換行加空格」和查表比它貴。Blink 和 WebKit 划算是因為判斷是掃描時順便得到的、它們的字串物件也比較重；這裡就算判斷不花成本，最多也只省每 5 個 iteration 約 10 個樣本，不值得多一張表。

不做的：這種文字節點連資料的物件都共用、被改時才複製（要多一條「寫入前先分辨是不是共用的」的規則，和第 8 條不做的是同一類）；資料直接放在節點上（節點只有一種型別，等於每個節點多 32 bytes 和一個 finalizer）；型別狀態等到和屬性不一致時才建（型別和 checked 要另外放在節點的旗標，牽動每條讀取的路）。

### 第 4 段：掃描一次看完、插入和移除時少走幾趟

第 3 段之後每 5 個 iteration 約 1230 個樣本：掃描輸入 297、建元素 292、建文字節點和接上 fragment 和屬性名稱 196、插入新的子節點 195（connected 的走訪 98、表單的 69）、移除舊的子節點 114（表單的 46、connected 的 30）。做三件（「已決定的事項」第 11 條），都是少做工、不加機制：

1. **掃描：每段文字和屬性值只看一次。** 之前同一段 bytes 看 3 到 4 次：找結尾（`<` 或引號）、數換行、檢查 NUL 和 CR、找 `&`。改成一趟，邊走邊記有沒有 `&`、數換行，碰到 NUL 或 CR 就放棄；有 `&` 才進 `decode`。三家的 fast path 都是一趟（Blink 的 `ScanText`／`ScanAttrValue` 和 WebKit 的 `scanText`／`scanAttributeValue` 用 SIMD 找 `<`、`&`、`\r`、`\0`；Gecko 一次掃 256 個字、記位置，屬性值短於 16 個字時一個一個看）。這裡的文字和屬性值多半短於 20 bytes，`unsafe` 也只在 `bindings` 和 `ipc`，用純量的迴圈：一張 256 格的表分出要多看一眼的 byte（`fast_path` 的 `NOTABLE` 和 `run`）。估計少 50 到 60，量到約 83。
2. **表單的走訪合成一趟。** jQuery 啟動時的功能偵測建過 form、select、radio，「還沒出現過」的捷徑都失效：插入一棵子樹時，listed element 一趟（每個各往上找一次 form）、找 option 一趟、找文字一趟；移除時找 option、找文字、找 radio、listed element 各一趟。改成插入和移除各一趟，往上找 form 只找一次（子樹裡的元素最近的祖先 form 不是子樹裡的 form，就是父節點那邊的；子樹裡有 form 時照舊一個一個找）。Blink 是在 `NotifyNodeInserted` 的一趟裡叫每個節點的 `InsertedInto`，`ListedElement::InsertedInto` 各自 `ResetFormOwner`（各往上找一次）。估計少約 40，量到約 35。
3. **connected 的步驟照元素名稱先擋。** `connection_steps` 之前每個節點都呼叫，裡面再比是不是 iframe、script、link、base、meta。`names` 多一張照名稱查的表（`CONNECTED_WITH_MORE`，`build.rs` 產生，和 `MADE_WITH_MORE` 一樣一個名稱一格）；`autofocus` 看節點的 bloom filter（它本來就記著節點自己和子孫的屬性名稱，沒有那些 bits 就一定沒有那個屬性），而且只在頁面出現過 `autofocus` 之後看。兩個都不是的不呼叫（`Cx::has_connection_steps`）。Blink 是只有這幾種類別覆寫 `InsertedInto`。估計少約 30，量到約 50。

不做的：舊的子節點整批移除（三家都是一個一個拆、最後通知一次）。估計只少約 20，要動相鄰選擇器的失效（每個子節點現在各自帶著前後的兄弟去標），風險和效益不成比例。

三件合計量到 1230 → 1033（兩個 suite；20 個 suite 是 1067），原本估到 1100 上下。到不了 1000：剩下的在建元素本身（「之後的可能」）。

### 測試

- debug build 的交叉檢查：fast path 的樹已經和完整的 parser 的樹比對（`same_tree`）；加上比對每個元素的方向（只接指標時唯一要算的）。插入之後看得到的狀態（表單的 owner、radio group、disabled、connected、id）在 `dom` 的單元測試裡拿只接指標建的和一般插入建的比：交叉檢查那時 fragment 還沒接上目標，接上之後也沒有第二個目標可以比。
- `html`、`dom`、`dom_api`、`dom_js` 的 `markup` 測試；WPT 的 `domparsing/`、`html/syntax/parsing/` 和表單相關目錄裡已經在清單上的。
- 新的單元測試：只接指標的樹接上目標後，表單的 owner、radio group、`dir`、id 表、MutationObserver 的紀錄和一般插入建的一樣，留著的 fragment 也一樣（`dom` 的 `new_fragment`）；屬性物件的順序、容量、大小和 `Attr` 節點（`attribute_list`）；沒有表單關聯的 input；掃描一趟時的文字、值、行號；連上文件時的 `autofocus`；radio button 進出樹時同一組的重新 style（`style` 的 `form_states`）。
- mutation test：每一段各一份，弄壞了什麼、哪個測試抓到在 `progress.md`。拿掉也看不出來的捷徑（等價的）記在 `docs/test-gaps.md`。

### 分階段

1. fragment 裡只接指標、名稱用編號傳。
2. 屬性的存法。
3. input 和文字節點的配置。
4. 掃描一次看完、插入和移除時少走幾趟。

每段做完量一次（「已決定的事項」第 3 條的量法），照量到的決定留不留。

## 缺點

- `dom` 多一條接節點的路（`append_new`）和一個型別（`NewFragment`）；新增「插入時要做的事」的人要知道 fast path 會晚一點才跑它（「設計概要」的保證和 debug build 的檢查是為了這個）。
- 由下往上接之後，建樹途中節點看不到自己的祖先：屬性的 hook 如果要看祖先（現在的沒有，元素是先帶著屬性建好才插入的）就不能在 fast path 上用。
- 屬性物件有五種型別（1、2、4、8 個 slot 的和 heap 外的），讀的時候照型別分。超過 8 個屬性的元素的 slot 沒有算進告訴 V8 的 DOM 大小（`docs/limitations.md`）。
- 新增「連上文件時要做事」的元素時，要把它的名稱加進 `build.rs` 的那張表，否則它的步驟不會被呼叫；現有的五種各有測試守著（`progress.md` 的第 4 段之三）。

## 理由和其他做法

第 1 段考慮過的做法：

| | 做法 | 好處 | 代價 |
| --- | --- | --- | --- |
| 甲（選了） | 照 Chromium：fragment 裡只接指標，接上目標時登記一次；留著的 fragment 建完跑一趟 | 拿掉的是整個白做的工（插入 fragment 時的登記在接上目標時會整個重做）；`html` 和 `dom_api` 之間的介面不變；舊的 DOM 上做過（RFC 0062 第 1 段，`innerHTML` −32%） | 多一條接節點的路和一個旗標 |
| 乙 | 照 Firefox：不建 fragment，先清掉目標的子節點，直接建在目標底下，最後通知一次 | 再省掉 fragment 和搬移（估計比甲多省 10 到 30 個樣本） | `html` 要知道插在哪裡（`innerHTML`、`outerHTML`、`insertAdjacentHTML` 的四個位置、template、`DOMParser` 各一種），MutationObserver 的紀錄要由建樹的那一側組；介面變大 |
| 丙 | 照 WebKit：新的字串以上一次設的字串開頭時，複製上次建的子樹，只解析多出來的部分 | TodoMVC 這種整份重畫的頁面省最多 | 外加的快取：要記上次的字串和子樹、判斷子樹有沒有被改過；只對這種寫法有用；不是少做工 |

選甲（決定第 1 條）。乙多省的不多，卻把「插在哪裡」帶進 parser；丙和「不加快取」的目標相反。

不做會怎樣：`innerHTML` 留在比沒有 PGO 的 Blink 多兩成的地方，TodoMVC-jQuery 是離 Chrome 最遠的 suite 之一。

### 做完之後和三家比

四段做完之後（2026-12-08）：

| | machopo 做完之後 | Chromium | WebKit | Firefox |
| --- | --- | --- | --- | --- |
| 解析 | 兩趟，先驗完再建 | 一趟 | 一趟 | 兩趟 |
| 失敗時 | 還沒建任何節點 | 丟掉建到一半的 fragment | 同 Chromium | 還沒建任何節點 |
| fast path 收 `<img>`、`on*` | 收 | 不收 | 不收 | 收 |
| 兩趟之間傳的 | 名稱的編號、輸入裡的位置 | 不適用 | 不適用 | tag 的索引、屬性名稱的指標、位置 |
| 建在哪裡 | 沒接上的 fragment | 沒接上的 fragment | 沒接上的 fragment | 目標底下 |
| 建的時候每個節點 | 只接指標，由下往上 | 只接指標，由下往上 | 接指標和 tree scope，由上往下 | 接上去、不通知，由上往下 |
| 馬上搬走的 fragment 建完之後 | 不做事 | 可以跳過通知（`kSkip`） | 每個元素通知一次 | 不適用 |
| 接上目標 | 每個頂層的子節點走一趟子樹 | 同 | 同 | 建的時候已經接上，最後通知一次 |
| 清掉舊的子節點 | 一個一個移除，各自通知（不做整批，第 11 條） | 一個一個拆，最後通知一次 | 同 Chromium | 同 Chromium |
| 屬性的配置（每個元素） | 一個物件，不共用；8 個以內 slot 在物件裡（之前是清單兩個物件加每個屬性一個） | 同形的共用一份 | 同形的共用一份 | 一個陣列 |
| 一個 `<input>` 的物件 | 3 個（節點、element data、型別狀態；表單關聯用到才建。之前 4 個） | 3 個（元素、`InputType`、`InputTypeView`） | 2 個（元素、`InputType`） | 1 個（型別放在元素裡） |
| 一個文字節點 | 節點、資料的物件、字串（沒有變，第 10 條） | 節點加字串 | 節點加字串 | 節點加緩衝區 |
| 掃描一段文字或屬性值 | 一趟，純量的迴圈加一張表 | 一趟，SIMD | 一趟，SIMD | 一次掃 256 個字；短的屬性值一個一個看 |

做完之後仍然和三家不同的：

- 兩趟（和 Firefox 一樣）：多一份事件的清單，換來失敗時沒有副作用、可以收 `<img>` 和 `on*`。
- 沒有照字串重用的快取（WebKit 的 `cachedSetInnerHTML`）：只有新的字串以上一次的開頭時才用得上（整份重畫的清單只有「加一項」那種改動符合，改中間一項或刪一項都不符合），省的只有解析、節點照樣要一個一個複製，還要留著上次的字串、判斷上次的子樹有沒有被改過。
- 掃描沒有用 SIMD（三家都有；Firefox 的屬性值超過 16 個字元才用）：這條路上的文字和值都短，`unsafe` 也只在 `bindings` 和 `ipc`；有長的值（URL、SVG 的 path）的頁面顯示 `scan` 花時間時再看。
- 元素之間不共用屬性（Chromium、WebKit 共用；第 8 條），文字節點多一個資料的物件（第 10 條）。
- 沒有「只有文字就不經過 parser」（Firefox；列在「之後的可能」）。
- 表單的步驟照文件「看過哪些元素」才打開：沒有 form、fieldset、radio button 的文件，插入時不看表單；Blink 每個節點都呼叫 `InsertedInto`。這是這份 RFC 之前就有的，換掉舊子節點那一段比 Blink 省（開始時 357 對 447）的原因之一。

速度上（每 5 個 iteration 的樣本，20 個 suite；Blink 是 2026-12-07 取樣的 Chromium 158，沒有 PGO）：

| | 開始時 | 做完 | Blink（沒有 PGO） | 做完對 Blink |
| --- | ---: | ---: | ---: | ---: |
| 解析加建樹 | 1197 | 819 | 825 | 0.99 |
| 把舊的子節點換成新的 | 357 | 239 | 447 | 0.53 |
| 合計 | 1554 | 1067 | 1300 | 0.82 |

目標是 1000（0.77 倍，約等於有 PGO 的 Chrome），沒有到：換掉舊的子節點已經遠低於目標，解析加建樹只到和沒有 PGO 的 Blink 持平，剩下的在建元素本身（「之後的可能」）。WebKit 和 Firefox 沒有在這台機器上量過，只比了做法。

## 先例

2026-12-07 讀的三家 `main`：

| | Chromium | WebKit | Firefox |
| --- | --- | --- | --- |
| 解析 | 一趟，邊解析邊建（`HTMLFastPathParser`）；失敗時丟掉 fragment，所以不收 `<img>`、`on*` | 一趟（從 Chromium 移植） | 兩趟：`Tokenize` 驗完整份輸入，再 `Build`（`nsHtml5FragmentFastPath`） |
| 兩趟之間傳的 | 不適用 | 不適用 | tag 的索引、已知屬性名稱的指標、位移和長度 |
| 建在哪裡 | 沒接上的 fragment | 沒接上的 fragment（"isolated tree"） | 目標元素底下，沒有 fragment |
| 建的時候每個節點 | `ParserAppendChildInDocumentFragment`：只接指標；子樹建完才接到父節點 | `parserAppendChildIntoIsolatedTree`：接指標和 tree scope，`childrenChanged` 留到子節點解析完 | `AppendChildTo(aNotify = false)`，文件的通知先停住 |
| 建完之後 | `ParserFinishedBuildingDocumentFragment` 走一趟；`kSkip` 跳過「搬到新的父節點時會重做的通知」 | 每個元素 `finishParsingChildren` 時通知一次 | `NotifyContentAppended` 一次 |
| 清掉舊的子節點 | `RemoveChildren`：整批，結尾一次 `ChildrenChanged` | `removeChildren`：整批 | `RemoveAllChildren` |
| 屬性 | `ParserSetAttributes`：tag 和屬性相同的元素共用 `ShareableElementData`（`ElementDataCache`） | 同（`DocumentSharedObjectPool`） | 每個元素一個 `AttrArray`，先 `ReserveAttributeCount` |
| 其他 | `"\n"` 加空白的文字共用字串 | 同；另有 `cachedSetInnerHTML`（照字串前綴複製上次的子樹） | 100 個字元以內、沒有標記的字串直接當文字設 |

照做：Chromium 的只接指標、由下往上接和 `kSkip`；Firefox 的先驗完再建（已經是）和傳編號。不照做：Chromium 的一趟（RFC 0062 的決定）、WebKit 的 `cachedSetInnerHTML`。

machopo 自己的：

- RFC 0062（2026-10-20，舊的 DOM）第 1 段就是「fragment 只接指標」，`innerHTML` −32%。RFC 0089 換 DOM 時搬了 fast path 的 `scan` 和 `build`，沒有搬這一條，也沒有決定不搬。和當時不同的一點：RFC 0062 的決定第 1 條讓交給 script 的 fragment（`createContextualFragment`）留著旗標、不補做，因為舊的 DOM 的表單 owner 是事後照紀錄算的；新的 DOM 在 operation 裡就定 owner（RFC 0089 的決定 95.3），留著的 fragment 裡 `input.form` 要馬上對，所以這裡建完補跑一趟。補跑之後它是一般的 fragment，之後接到別處走一般的移除，live range 照常跟著動。
- RFC 0085 的決定第 9 條（2026-11-07，新的 DOM）：元素帶著屬性建（`create_html_element_with_attributes`）；當時看「插入新的 fragment 已經沒有可以省的檢查，`link` 的時間在 GC 的 write barrier」，沒有動插入。那一條看的是插入裡的檢查能不能再少；這份 RFC 拿掉的是插入 fragment 時的整個登記（2026-12-07 的取樣裡 226 個樣本，其中表單的步驟 77），因為它在接上目標時會整個重做。同一條把「屬性不再一個一個配 GC 物件」和「文字節點和 input 的配置」留到之後，就是這裡的第 2、3 段。
- RFC 0089 的決定 95.3、105.3 否決過「表單的 owner 和 option 留到呼叫結束時一批處理」，理由是中途看得到舊的狀態。這裡不同：只接指標的樹在登記之前沒有 script 看得到。

## 已決定的事項

2026-12-07（使用者：照建議）：

1. **第 1 段照 Chromium（甲）**：fragment 裡只接指標、由下往上接，馬上搬走的 fragment 接上目標時登記一次，留著的 fragment 建完補跑一趟。不選乙（照 Firefox 直接建在目標底下：多省估計 10 到 30 個樣本，parser 要知道插在哪裡，介面變大）、丙（照 WebKit 的前綴快取：外加的快取，只有「加一項」的改動用得上，省的只有解析）。
2. **`scan` 傳名稱的編號放在第 1 段**（Firefox 的 token 的做法）：`build` 不再從字串查名稱。
3. **量法**：每段做完，TodoMVC-jQuery 和 TodoMVC-JavaScript-ES6-Webpack-Complex-DOM 兩個 suite 計時和取樣，和那一段之前的 commit 比（`bench.py speedometer --suites … --against REV`、`--sample`）；blink-perf 的 `parser/innerHTML-setter.html`、`innerHTML-setter-siblings.html`、`tiny-innerHTML.html`，連同 `perf stat` 的指令數。這台機器上 blink-perf 的頁面會因為程式排列差 9% 到 10%，判斷以取樣的樣本數和指令數為準。整套 Speedometer 只在整份做完時量一次。每段照量到的決定留不留。

2026-12-07（使用者：「好，那留著吧」），第 1 段量過之後：

4. **第 1 段的兩個改動都留**。只接指標：TodoMVC-jQuery −7.6%，設定 `innerHTML` 底下的樣本 −11.7%。`scan` 傳元素的編號：Speedometer 上只有指令數看得出來（`innerHTML` 底下 −1.6%），blink-perf 的三頁快 5% 到 11%（幅度含程式排列的雜訊）；留著的理由是它不多加機制，只是掃描到建樹之間少一種表示法，和其他地方認元素的寫法一致。數字在 `progress.md`。
5. **屬性的名稱不在 `scan` 給編號**（第 2 條原本包含它）：留著字串，建的時候才登記，`scan` 放棄的輸入不在名稱表留下名稱（名稱表不回收）。Firefox 也是這樣（不認得的名稱等確定收了才 atomize）；Chromium 和 WebKit 掃到就登記，它們的 atom 是計數的，沒人用就拿掉。不選「固定表裡的屬性名稱在 `scan` 帶編號」：Firefox 帶指標是為了兩趟不各查一次，這裡本來就只在建的時候查一次，搬過去不會少。

2026-12-08（使用者：「先做甲，量完後我們再看看要不要乙」）：

6. **第 2 段：每個元素一個屬性物件、不共用**（甲；Firefox 的 `AttrArray`，Chromium 被改過之後的 `UniqueElementData`）。不選乙（再加上 parser 建的、tag 和屬性都一樣的元素共用一份不可變的，Chromium 和 WebKit 的做法）：它的好處主要是記憶體，速度上每個元素多算一次 hash、每條寫入的路多一個判斷，而且可以之後疊在甲上；甲量完再看。不選丙（屬性物件留著，只把清單的兩次配置併成一次）：要改 heap，每個元素只省一次配置。

2026-12-08（量過甲之後；使用者：「請先實驗」「好，照建議」）：

7. **第 2 段的 slot 放在屬性物件裡，1、2、4、8 個 slot 四種固定大小；超過 8 個的在 GC heap 外，沒算進回報給 V8 的大小，接受。** 甲照原本的設計（slot 一律在 heap 外的一塊）量到：指令少 3.9%，`innerHTML` 底下的 cycle 沒有少（−1.6%、+2.9%），回報給 V8 的 DOM 大小變小、full GC 變少，Complex-DOM 的 peak 記憶體變高。slot 放進物件的實驗（1 到 8 各一種）對它是指令一樣、cycle 少 6%，另外兩個問題也沒了（`progress.md`）。
   - 不選留著 heap 外的做法再補一個「heap 外的 bytes」的計數：多一個機制，量過補了之後時間和記憶體都沒有變。
   - 不選 1 到 8 各一種（實驗的做法）：八種型別、讀的時候最多比九次；四種對上一個一個加時的加倍，多出空 slot 的只有 3 個和 5 到 7 個屬性的元素（`tests/sites` 的 8 個頁面裡佔有屬性的元素的 4%）。
   - 不選在 elise 加長度不固定的資料物件：要動配置、scavenge、sweep、finalizer 和新的 `unsafe`，屬性用不到。之前三次碰到同一個缺口都是延後（RFC 0085 的「來源 2」、RFC 0087 的「之後的可能」、RFC 0088 的決定 2），等有第二個用得到的地方再做。
   - 不選改成共用（乙）當作解法：沒有共用到的元素問題還在；要不要疊上去照舊是待決定第 1 條。
   - 三家：Chromium 被改過的那份（`UniqueElementData`）是物件裡固定 4 個、超過用外面的 vector；parser 建的那份和 WebKit 的是剛好的大小接在物件後面；Firefox 是一塊 malloc。

2026-12-08（第 2 段量完之後；使用者：「好，那先不做，繼續第三段」）：

8. **元素之間不共用屬性**（第 6 條的乙不做）。它省的是配一個屬性物件、把屬性寫進去，這一步現在是 heap 裡的一次 bump，約佔 `innerHTML` 底下的 3% 到 4%，扣掉每個元素算 hash 和查表估計淨 1% 到 2%（沒有量）；每個屬性的 `attribute_changed` 和值的 intern 照樣要跑。代價：每一條寫入的路（改值、加、移除、`style` 的同步、`setAttributeNode`、`Attr` 的值）都要先分辨是不是共用的、是就先複製，漏一處就是改一個元素別的跟著變；每份文件一張表，要定它活多久（一直留著只增不減，weak 的容器 elise 還沒有）；屬性值每個元素不同時（TodoMVC 的 `<li>` 帶自己的 id）每次都找不到，是純成本；屬性物件多一種狀態。它主要的好處是記憶體（很大的靜態頁面裡屬性一樣的元素各省一個物件），列在「之後的可能」，用記憶體當指標時再看。

2026-12-08（使用者：「好」）：

9. **第 3 段做兩件：「換行加空白」的字串從表拿；input 的型別狀態掛在 element data 上、表單關聯用到才建。** 不選共用文字的資料物件、資料放在節點上、型別狀態延後建，理由在「詳細設計」的第 3 段。這一段估計只到 1200 上下；離 1000 還差的在掃描（278，原本沒有排進任何一段）和換掉舊的子節點（325），第 4 段決定時一起看。

2026-12-08（量測之後，照「沒有量得到效益的不留」）：

10. **空白文字的字串表拿掉，第 3 段只留 input 的。** 量到的是建文字節點變慢（數字和原因在「詳細設計」的第 3 段）；第 9 條估的「文字約 20」是把 `character_data` 自己的樣本都算成字串了。文字節點剩下的成本是兩次配置（節點和資料的物件），要少只能少一個物件，那是第 9 條不選的兩個做法。

2026-12-08（使用者：「照你的建議」）：

11. **第 4 段做三件：掃描一次看完、表單的走訪合成一趟、connected 的步驟照名稱先擋。** 照這個順序各自 commit，最後一起量；三件在取樣裡是不同的函式，各自判斷留不留。不做整批移除，理由在「詳細設計」的第 4 段。

## 待決定

沒有。

## 之後的可能

- **建元素本身**（做完時解析加建樹的 819 裡約 307，最大的一塊）：每個屬性的 `attribute_changed`（74）、`make_element`（68）、屬性值的 intern（56）、`push_attribute`（46）。要到目標的 1000 得從這裡再少約 70；還沒有比過三家在這一步各做什麼。
- 文字節點少一個物件（資料放在節點上，或共用「換行加空白」的資料物件）：第 9、10 條沒有選，理由在「詳細設計」的第 3 段。
- parser 建的、tag 和屬性都一樣的元素共用一份不可變的屬性（Chromium 的 `ElementDataCache`、WebKit 的 `DocumentSharedObjectPool`）：好處主要是記憶體，用大的靜態頁面的記憶體當指標時再看（已決定的事項第 8 條）。
- elise 的長度不固定的資料物件（容量後面接那麼多個資料元素，有 finalizer）：屬性的清單變成一種型別、大小剛好，class 的清單和文字也用得到（已決定的事項第 7 條）。
- 只有文字的 `innerHTML` 不經過 parser（Firefox 有；RFC 0089 留下、沒有做）。
- binding 每次呼叫的固定成本、GC 的回收那一側，各自的 RFC。
