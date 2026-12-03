# RFC 0153：engine 共用的 frame 樹

- 開始日期：2026-12-03
- 狀態：📝 草稿
- 細節：`details.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖軌道 D 的 **`E2`**。路線圖把它排在 `E1`（wasm 文件的子 frame）的草稿之後；`E1` 開始前要定的那一題（engine 每個 renderer 一個還是每個 frame 一個）已經由 [RFC 0136](../0136-multi-local-root-foundation/README.md) 的「已決定的事項」第 5 條定了、也上線了，所以這份先做，`E1` 之後另開一份（「理由和其他做法」的「順序」）。

## 摘要

renderer 裡的 frame 樹（page、local root、frame、遠端 frame，和它們之間 parent、owner 的關係）現在記在 `dom_js` 裡，和 V8 的程式寫在一起，`dom_wasm` 沒有對應。這份把它搬到兩個 engine 共用的地方，生命週期的操作（建子 frame、導覽、local 和 remote 互換、丟棄）只寫一份，engine 只留自己的那一段。JS 文件的行為不變。

2026-12-03 的看法：做到底（下面的做法 B）。frame 是 `dom` 的 heap 上的 GC 物件，`<iframe>` 指向 frame（Blink 的 `HTMLFrameOwnerElement::content_frame_`），操作在 `dom_api`。動手之前先做一個不合併的原型，只回答一題：host 的物件留在 heap 外面時，借用寫不寫得順。寫不順就退回做法 A（表原樣搬到 `dom_api`，資料模型不變）。

## 動機

現況（2026-12-03 盤點，`details.md` 的「現況」）：

- **同一棵樹記在三個地方**，靠每個操作手動保持一致：
  - `dom_js` 的 `Frames`（`crates/dom_js/src/frames.rs`）：page、local root、frame、遠端 frame 四張表，frame 記著 parent、owner、文件、token。
  - `dom` 的 `<iframe>` 和文件（`crates/dom/src/frame.rs`）：iframe 的 `content_document` 和 `remote_window`，文件的 owner、page 的編號、最上層文件的 focused frame。
  - `dom` 的 `RemoteWindow`（`crates/dom/src/remote_window.rs`）：遠端 frame 的 parent、owner、children、name、origin、opener、是否在載入。這一份已經是 heap 上的 GC 物件。
- **表幾乎和 engine 無關，卻在 `dom_js` 裡**：`Frame` 只有 `context` 和 `modules` 兩個 V8 的欄位，`RemoteFrame` 和 `PageData` 一個都沒有，用到的型別都是 `dom_api` 的。
- **生命週期的操作和 V8 混寫**：`create_child`、`navigate_child`、`swap_local_to_remote`、`swap_remote_to_local`、幾個 discard、遠端 frame 的建和刪、opener 的搬移，合計一千多行，都拿 V8 的 scope；其中和 V8 有關的只有建 realm、security token、inspector 的通知和取 stack。
- **`dom_wasm` 沒有這棵樹**：`ScriptEngine` 的方法裡有 43 個只有 `dom_js` 實作，其中二十多個是 frame 樹的（`create_remote_frame`、`swap_local_to_remote`、`update_replication_state`、`child_frame_crashed`、`configure_local_root`、`is_main_frame_root`……），`dom_wasm` 用的是 trait 的預設空實作。JS 頁面裡的 wasm `<iframe>` 現在會跑（它在自己的 renderer；`shell` 的 `wasm_documents` 的測試），但它不知道自己的 parent 是誰、`is_main_frame_root` 回 `true`；造成什麼還沒有逐項驗證。
- **之後每加一項都只加在 `dom_js`**：frame 樹在 2026-11-29 到 2026-12-02 之間被八份 RFC 改過，`dom_wasm` 一項都沒有跟上。wasm 文件要有子 frame（`E1`）時，不先共用就得把表和操作抄一份、去掉 V8 的部分，之後兩邊一起維護。
- **從文件找 frame 是線性掃描**（`Frames::of_document`）。frame 很多的頁面上花多少沒有量過。

目標：

1. frame 樹只記一份，兩個 engine 用同一份。
2. 生命週期的操作只寫一份，engine 專屬的部分是它實作的 hook（Blink 的 `core/frame` 和 `WindowProxy` 的分法）。
3. `dom_wasm` 改用同一份：遠端 frame 的訊息不再是空實作，在別的 process 底下的 wasm local root 知道自己在樹裡的位置。
4. JS 文件的行為不變：現有的測試結果不變就是驗收。

**不在範圍內**：

- wasm 文件的子 frame（wasm 嵌 wasm，或 wasm 文件嵌 JS、跨網站的文件）：`E1`，之後另一份 RFC。這份做完時 `dom_wasm` 的 `create_window` 對不是 local root 的 frame 照舊回 `None`。
- wasm guest 碰得到的 window 成員（`parent`、`postMessage`）：`machopo:dom` 的 WIT 不變。
- 每個 frame 一個 engine（同一個 renderer 裡兩種 engine 的 frame）：不做，理由在「理由和其他做法」。
- Browser 的 `FrameTree`、`protocol` 的訊息、`renderer` 經過 `ScriptEngine` 拿 `FrameId` 的用法：不動。`FrameId` 留著當編號。
- 不在樹上還留著的 frame（bfcache）。

要解決的 `docs/limitations.md` 裡的限制：「wasm 文件的 iframe 沒有子文件」那一條的最後一句（wasm 的 engine 不記遠端的 frame，那個 renderer 不知道文件在 frame 樹的哪裡），階段 4 做完時拿掉；那一條其他的部分是 `E1` 的。`docs/test-gaps.md` 的「能補、還沒補的測試空缺」裡，JS 文件的 iframe 裡的 wasm 文件那一項的後半（每個遠端 frame 的訊息在 `dom_wasm` 補測試）也在階段 4。

## 設計概要

給之後改這部分程式的人：

- **加一個 frame 樹的功能只改一處**。例如要記一個新的、從 Browser 複製過來的 frame 狀態：現在要改 `dom_js` 的 `RemoteFrame`、`dom` 的 `RemoteWindow`，`dom_wasm` 不會有；做完之後改 frame 物件一處，兩個 engine 都有。
- **寫一個新的 engine 不用抄 frame 樹**：它實作幾個 hook（建這個 frame 的 realm、realm 不用了、local 和 remote 互換時 global proxy 怎麼接），樹和操作是共用的。
- **從 `<iframe>` 走到它的文件經過 frame**：iframe → frame → 目前的 window → 文件。`content_document` 這類現有的存取函式留著，裡面改走 frame，呼叫的地方大多不用動。
- **什麼時候結束不變**：frame 是 GC 物件，但還是由明確的呼叫（iframe 移除、導覽換掉、local root 銷毀）結束，GC 只回收記憶體。

網頁的作者和 machopo 的使用者看不出差別。

## 詳細設計

草稿：下面是 2026-12-03 的看法，原型做完才定。兩個做法的完整比較在 `details.md` 的「做法 A 和 B」。

### 做法 A：表搬到 `dom_api`，資料模型不變

`Frames` 和它的四張表原樣搬到 `dom_api`，還是 heap 外面的 `Vec`、用 `FrameId` 查；V8 的欄位留在 `dom_js`。操作搬到 `dom_api`，拿 `ScriptHost` 而不是 V8 的 scope。`dom` 的 `content_document`、`RemoteWindow` 不動，三處記錄變成兩個 engine 共用的三處。

### 做法 B：frame 是 `dom` 的 GC 物件（2026-12-03 的看法）

- **frame 物件**（Blink 的 `Frame`、`LocalFrame`、`RemoteFrame`）：在 `dom` 的 heap 上。記著編號（`FrameId` 的數字）、token、page、parent、owner（那個 `<iframe>`）、children，local 的記著目前的 window，remote 的記著它的 `RemoteWindow` 和從 Browser 複製來的狀態。`<iframe>` 的 `content_document` 和 `remote_window` 兩個欄位換成一個指向 frame 的。
- **`RemoteWindow` 留下 window 的部分**：它現在同時是遠端的 window 和遠端 frame 在樹裡的位置；位置（parent、owner、children、是否在載入）搬到 frame 物件，它留下 script 看得到的那些（global proxy、`closed`、opener）。
- **host 的物件留在 heap 外面**：`LoadSink`、`FrameClient`、`StorageHost`、`InputMonitor`、`DocumentLoader`、`EventHandler` 和 layout 留在 heap 外面，理由有四個，都不是做不到（`LocalExternal` 放得進 trait object），是放進去比較差：(1) 它們的方法拿 `&mut self`，heap 上的物件只借得到 `&`，要用 `Cell` 拿出來再放回去或 `RefCell`；(2) 呼叫時常常同時要 `&Dom`（`child_frame_created`），而要從 heap 拿到它們得先借 `Dom`；(3) 這些 trait 在 `dom_api`、用到 `protocol` 的型別，`dom` 不依賴這兩個 crate，放進 `dom` 的物件要先把 trait 搬下去；(4) 它們是每個 local root 一份，不是每個 frame 一份，而且抓著送訊息給 Browser 的通道和 DevTools 的 agent，該在 local root 銷毀時就放掉，不是等 GC。它們留在一張用 `FrameId` 查的小表（每個 local root 一筆，現在的 `LocalRootData` 去掉樹的部分），放在 `dom_api`，兩個 engine 共用。Blink 也把它們和 frame 分成不同的物件（`Frame::client_` 指向 `FrameClient`，local root 的 widget 從 `LocalFrame::GetWidgetForLocalRoot` 拿），但它的 `FrameClient` 自己也是 GC 物件、由 frame 的 `Member` 抓著；machopo 的不放進去（「先例」）。
- **engine 的資料**：V8 的 context、module map、inspector 的 context group 留在 `dom_js`，用 `FrameId` 對回去。frame 物件上放不放一個 engine 的 edge 直接指過去，原型時定（「待決定」第 3 條）。
- **操作在 `dom_api`**：`create_child`、`navigate_child`、兩個 swap、discard、遠端 frame 的建和刪搬到 `crates/dom_api/src/frame.rs`（那裡已經有 `create_child_frame<H: ScriptHost>` 這一層，現在它只轉給 host 的 `create_child_window`）。host 的 hook 縮成 engine 專屬的那幾步。
- **`ScriptEngine` 變小**：查樹的方法（`frame_parent`、`child_frames`、`local_root_of`、`page_of`、`frame_token`、`remote_frame_info`……）改成共用的實作，engine 不各寫一份。

### 測試

- **不改行為的回歸**：`cargo test --workspace`、`scripts/sanity.py`，和 CI 每天跑的 WPT、reftest、情境。每個階段 merge 前後比對 WPT 的結果沒有變。
- **新的共用程式的單元測試**：frame 物件的樹（建、移除、互換之後 parent、children、owner 一致），在 `dom` 和 `dom_api`；這些現在只被 `dom_js` 的整合測試間接蓋到。新的測試跑 mutation test。
- **`dom_wasm`**：遠端 frame 的每個訊息在 wasm 的 engine 上有測試（在遠端的 parent 底下的 local root 不是 main frame、複製的狀態有更新、互換和刪除之後樹是對的）。
- **計數**：從文件找 frame 不再掃描整張表，用現有的 `frame_tree_walks_for_testing` 那一類計數守著（原型時看要不要加）。
- 只能靠審查的：操作搬家時 V8 那幾步的順序（inspector 的通知要在 realm 建好之前、security token 的繼承），逐個對照搬之前的程式。

### 分階段

0. **原型**（不合併，放在這個資料夾）：只回答一題，見「待決定」第 1 條。
1. **`dom` 的 frame 物件**：`<iframe>` 指向 frame，`content_document` 這類存取函式改走 frame；`dom_js` 的表還在，建和丟的時候兩邊一起做。
2. **`dom_js` 的表縮成 engine 和 host 的資料**：樹的關係只從 frame 物件讀；`RemoteWindow` 的位置搬到 frame 物件。
3. **操作搬到 `dom_api`**，V8 的部分留成 hook。
4. **`dom_wasm` 改用**：遠端 frame 的空實作拿掉，`ScriptEngine` 查樹的方法改成共用。

每個階段都不改行為，做完可以先 merge。退回做法 A 時是三個階段：表搬到 `dom_api`、操作搬過去、`dom_wasm` 改用。

## 缺點

- **在剛穩定、最細的程式上重構**：互換、丟棄、opener 的搬移在 2026-11-29 到 2026-12-02 之間才寫完，搬家時弄錯順序的 bug 不一定有測試抓得到。回報是之後的維護成本，不是新的功能。
- **規模**：做法 B 照路線圖的尺規是 L，做法 A 是 M 到 M–L；都沒有試做過。
- **存取變囉嗦**：frame 在 heap 上之後，讀它要在 `Dom` 的 `read` 或 `mutate` 裡，現在是直接借 `state.frames`。
- **用 `FrameId` 找 frame 要另一個索引**：`renderer` 經過 `ScriptEngine` 用 `FrameId` 的地方很多，編號到 frame 物件要查得快。
- **`dom_wasm` 多了現在用不到的程式**：`E1` 還沒做時，它的樹只有 local root 和遠端的 frame。

## 理由和其他做法

- **不做**：`dom_wasm` 繼續用空實作。wasm 文件維持只當葉節點時可以接受；代價是 frame 樹每加一項兩邊就差一項，`E1` 開始時要一次補齊或抄一份。
- **`dom_wasm` 自己抄一份**：最快讓 wasm 有子 frame，之後兩份一起改。frame 樹改得這麼頻繁，不選。
- **做法 A**：風險最低，資料模型不變。但 `dom` 和表各記一份的重複還在，結構和 Chromium 不同。
- **先 A、之後再 B**：不選。兩個做法搬去的地方不同（A 是 `dom_api` 的 `Vec`，B 是 `dom` 的 GC 物件），先做 A，搬過去的操作之後要照新的資料模型再改一次。要 B 就直接做 B。
- **每個 frame 一個 engine**：不選。要拆掉 process 的鎖裡 engine 的那一維，V8 和 wasmtime 要共用一個 DOM heap、兩邊都想驅動 GC；換到的只是同源的 JS frame 和 wasm frame 能同步互相存取。不選的代價就是這個：同源的 JS 文件和 wasm 文件拿不到彼此的 `contentDocument`，照 HTML 它們可以；這是刻意的不同，記在 `docs/limitations.md`。Chromium 的 `SiteInfo` 也有 site 以外的維度讓同網站的內容分開（內建的 PDF viewer、fenced frame、沒有 `allow-same-origin` 的 sandbox），但它的原則是加的維度不能把能互相 script 的兩份文件分到不同 process（「先例」）；machopo 的 engine 這一維違反這個原則，理由是 wasm 的 guest 本來就沒有碰別的 window 的 API，JS 那一側少的只有 `contentDocument` 和同步的 window 存取。
- **順序**：路線圖寫 `E1` 的草稿定了才搬，怕照 `dom_js` 的需要去猜 `dom_wasm` 的。engine 每個 renderer 一個之後，wasm 要的樹和 JS 的是同一個形狀（local 的子 frame、遠端的 frame、page、local root），剩下要猜的只有 engine 資料的接法；階段 4 讓 `dom_wasm` 當第二個實作，就是在驗證它。
- **另開路線圖**：不開。只有 `E1`、`E2` 兩項，一前一後，各一份 RFC。

## 先例

2026-12-03 對照 Chromium 和 Firefox 的 `main`（GitHub 上的 mirror）確認過，逐項的原文和沒讀到的部分在 `details.md` 的「和 Chromium、Firefox 的對照」。

**Chromium**（Blink 的 `core/frame`、`bindings/core/v8`）：

- `Frame` 是 GC 物件（`GarbageCollected<Frame>`），`LocalFrame` 和 `RemoteFrame` 繼承它。樹的連結直接是它的欄位：`parent_`、`first_child_`、`last_child_`、`previous_sibling_`、`next_sibling_`，還有 `page_`、`owner_`、`dom_window_`、`client_`、`opener_`、`window_proxy_manager_`，都是 `Member`。
- `<iframe>` 指向 frame：`HTMLFrameOwnerElement::content_frame_` 是 `Member<Frame>`，`contentDocument()` 是 frame 是 `LocalFrame` 時它的文件，不是就 null。
- `Page` 是 GC 物件，持有 main frame（`main_frame_`）、focus（`FocusController`）和 visibility；`WebViewImpl` 用 `Persistent<Page>` 抓著它。
- V8 的部分在 `WindowProxyManager` 和 `WindowProxy`，也是 GC 物件、由 frame 的 `Member` 抓著；global proxy 是 `WindowProxy` 裡一個被 GC 追蹤的 V8 參照。
- frame 什麼時候結束是明確的：`Frame::Detach` 依序通知 focus、清掉 `WindowProxy`（移除時 `ClearForClose`，互換時 `ClearForSwap` 留著 global proxy）、通知 client、和 iframe 斷開、清掉 `page_`。
- local 和 remote 互換（`Frame::Swap`）是換一個 frame 物件：新的接手兄弟和 parent 的連結、opener、iframe 的 `content_frame_`（或 `Page` 的 main frame），global proxy 從舊的 `WindowProxyManager` 交給新的。

照做的：frame 是 GC 物件、樹的連結在 frame 上、iframe 指向 frame、page 是物件、明確的 detach、engine 的部分和樹分開。

不照做的：

- **engine 的資料在 engine 那一側**。Blink 的 frame 直接抓著 `WindowProxyManager`，它的 `core` 可以用 V8 的型別；machopo 的 `dom` 和 `dom_api` 不行（wasm 的文件用同一份）。
- **client 在 heap 外面**。Blink 的 `FrameClient` 是 GC 物件，frame 用 `Member` 抓著；machopo 的 `FrameClient`、`LoadSink` 是 renderer 給的 trait object，留在 heap 外面（理由在「詳細設計」的做法 B；C++ 沒有借用的規則，Blink 從 frame 的指標直接呼叫 client 不成問題）。這是做法 B 最不確定的地方，原型要回答的就是它。
- **process 的鎖裡 engine 的那一維**。`SiteInfo` 的說明寫：同一個 browsing context group 裡能互相 script 的兩份文件一定要是同一個 `SiteInfo`、在同一個 process，加的維度不能破壞這一點。machopo 的 engine 那一維會把同源的 JS 文件和 wasm 文件分開（「理由和其他做法」）。

**Firefox**：frame 樹是 `BrowsingContext`，原始碼說它是「跨 process 複製的環境」、巢狀的 browsing context 的樹就是它的樹；它是 cycle collection 管的物件，記著 embedder 的元素（`mEmbedderElement`）和 children。frame 的元素（`nsFrameLoaderOwner`）抓著 `nsFrameLoader`，從那裡拿到 `BrowsingContext`。和這份一樣的是「樹不屬於 JS engine、元素指向樹的節點」；不一樣的是 Firefox 每個 process 都有整棵樹的複本，machopo 照 Chromium，別的 process 的 frame 是遠端 frame 的代理。

## 已決定的事項

無（草稿）。前提「engine 每個 renderer 一個」是 [RFC 0136](../0136-multi-local-root-foundation/README.md) 的「已決定的事項」第 5 條，接受這份時在這裡記一條指過去。

## 待決定

1. **做法 A 還是 B**。用原型回答：frame 是 `dom` 的 GC 物件、host 的物件留在 heap 外面時，`create_child` 和 `swap_local_to_remote` 這兩個最複雜的操作，借用寫不寫得順。原型只改這兩條路，不求測試全過。退回 A 的條件：要靠 `RefCell`，或把 host 的物件先拿出來、呼叫完再放回去才寫得過，而且這種地方不只一兩處。
2. **local 和 remote 的 frame 是一個型別的兩個狀態，還是兩個型別**；互換時 frame 物件是同一個還是換一個（Blink 是兩個型別、互換時換一個物件：新的 frame 接手舊的在樹裡的位置、opener 和 iframe 的 `content_frame_`，V8 的 global proxy 從舊 frame 的 `WindowProxyManager` 交給新的）。原型時定。
3. **engine 的資料怎麼對回去**：`dom_js` 用 `FrameId` 查自己的表，還是 frame 物件上放一個 engine 的 edge（`Window` 和 `RemoteWindow` 的 wrapper 現在就是這樣）。取 context 在每次進 script 的路上，少一次查表有沒有差要量。
4. **page 是不是 GC 物件**：`Window` 上現在各有一份 page 的 focused 和 hidden，page 變成物件就只有一份。
5. **`FrameId` 到 frame 物件的索引**放在哪裡、怎麼跟著 frame 的建和丟更新。
6. **`ScriptEngine` 哪些方法改成共用的實作**：階段 4 開始前列出來。

## 之後的可能

- wasm 文件的子 frame（路線圖的 `E1`）：這份做完之後，剩下 `dom_wasm` 的 `create_child_window` 的 hook 和每個 frame 的 Store。
- wasm guest 的 `parent`、`postMessage`（WIT 加成員）。
- 不在樹上還留著的 frame（bfcache）：frame 是 GC 物件之後，留著一棵子樹不用另外想誰抓著它。
