# RFC 0153：engine 共用的 frame 樹

- 開始日期：2026-12-03
- 狀態：✅ 已完成：2026-12-04
- 進度和驗收：`progress.md`
- 細節：`details.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖軌道 D 的 **`E2`**。路線圖把它排在 `E1`（wasm 文件的子 frame）的草稿之後；`E1` 開始前要定的那一題（engine 每個 renderer 一個還是每個 frame 一個）已經由 [RFC 0136](../0136-multi-local-root-foundation/README.md) 的「已決定的事項」第 5 條定了、也上線了，所以這份先做，`E1` 之後另開一份（「理由和其他做法」的「順序」）。

## 摘要

renderer 裡的 frame 樹（page、local root、frame、遠端 frame，和它們之間 parent、owner 的關係）原本記在 `dom_js` 裡，和 V8 的程式寫在一起，`dom_wasm` 沒有對應。這份把它搬到兩個 engine 共用的地方：

- **frame 和 page 是 `dom` 的 heap 上的 GC 物件**，`<iframe>` 指向 frame（Blink 的 `HTMLFrameOwnerElement::content_frame_`），local 和遠端的 frame 是同一個型別、同一棵樹。frame 的 token、Browser 複製來的狀態，和 browsing context 的名字、opener、是不是 script 開的、是不是正在關閉都記在 frame 上。
- **host 和 engine 的資料是 `dom_api` 的一張表**（`Frames<E>`），用 frame 的編號查，engine 的部分是型別參數。
- **生命週期的操作只寫一份，在 `dom_api`**（建子 frame、開 window、frame 走了的收尾、local 和遠端互換、local root 的建立和銷毀、送圖片、script、stylesheet 的請求）；engine 專屬的步驟是 `ScriptHost` 的 hook。
- **`dom_wasm` 用同一份**：它記遠端的 frame，在別的 process 底下的 wasm local root 知道自己在樹的哪裡。

選的是做到底的做法 B（「已決定的事項」第 2 條）；不合併的原型（2026-12-03）先確認了 host 的物件留在 heap 外面時借用寫得順。

草稿的目標是「JS 文件的行為不變」。大部分是；刻意改的和順手修掉的列在「詳細設計」的「和原本不同的行為」。

## 動機

做之前的樣子（2026-12-03 盤點，`details.md` 的「現況」）：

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
4. JS 文件的行為不變：現有的測試結果不變就是驗收（做完時不同的那幾處在「詳細設計」的「和原本不同的行為」）。

**不在範圍內**：

- wasm 文件的子 frame（wasm 嵌 wasm，或 wasm 文件嵌 JS、跨網站的文件）：`E1`，之後另一份 RFC。`dom_wasm` 不實作建子 frame 的 realm 的 hook，wasm 文件的 iframe 沒有子文件；wasm 文件也開不了新 window（`FrameEngine::OPENS_WINDOWS`）。
- wasm guest 碰得到的 window 成員（`parent`、`postMessage`）：`machopo:dom` 的 WIT 不變。
- 每個 frame 一個 engine（同一個 renderer 裡兩種 engine 的 frame）：不做，理由在「理由和其他做法」。
- Browser 的 `FrameTree`、`protocol` 的訊息、`renderer` 經過 `ScriptEngine` 拿 `FrameId` 的用法：不動。`FrameId` 留著當編號。
- 別的 process 的 window 送給 wasm 文件的訊息：`dom_wasm` 明寫成不收（第 31 條），guest 收不收、用什麼格式是另一個功能。
- 不在樹上還留著的 frame（bfcache）。

解決的 `docs/limitations.md` 裡的限制：「wasm 文件的 iframe 沒有子文件」那一條原本的最後一句（wasm 的 engine 不記遠端的 frame，那個 renderer 不知道文件在 frame 樹的哪裡），拿掉了；那一條其他的部分是 `E1` 的，並且加上這份明寫出來的兩件（訊息被丟掉、開不了新 window）。`docs/test-gaps.md` 的「能補、還沒補的測試空缺」裡，JS 文件的 iframe 裡的 wasm 文件那一項的後半（每個遠端 frame 的訊息在 `dom_wasm` 有測試）也補了。

## 設計概要

給之後改這部分程式的人：

- **加一個 frame 樹的功能只改一處**。例如要記一個新的、從 Browser 複製過來的 frame 狀態：原本要改 `dom_js` 的 `RemoteFrame`、`dom` 的 `RemoteWindow`，`dom_wasm` 不會有；現在改 `dom` 的 `Frame` 一處，兩個 engine 都有。
- **寫一個新的 engine 不用抄 frame 樹**：它實作 `ScriptHost` 的幾個 hook（建這個 frame 的 realm、realm 不用了、local 和 remote 互換時 global proxy 怎麼接），樹和操作是共用的。**這些 hook 有「什麼都不做」的預設值**：engine 漏接時不會編不過，只會靜靜不做事（「缺點」）。`ScriptEngine` 上和 frame 樹有關的方法沒有預設值，各 engine 一行轉呼叫（第 30 條）。
- **讀一個操作要看兩處**：流程和先後在 `dom_api` 的 `frame_ops.rs`，engine 專屬的那幾步在 engine 的 hook 實作（`dom_js` 的 `listeners.rs` 和 `frames.rs`）。
- **從 `<iframe>` 走到它的文件經過 frame**：iframe → frame → 目前的 window → 文件。`content_document` 這類現有的存取函式留著，裡面改走 frame，呼叫的地方大多不用動。
- **什麼時候結束不變**：frame 是 GC 物件，但還是由明確的呼叫（iframe 移除、導覽換掉、local root 銷毀）結束，GC 只回收記憶體。

網頁的作者和 machopo 的使用者看不出差別。

## 詳細設計

兩個做法的完整比較在 `details.md` 的「做法 A 和 B」，原型的結果在那裡的「原型」；沒選的做法 A（表原樣搬到 `dom_api`，資料模型不變）在「理由和其他做法」。

### 資料在哪裡

- **`dom` 的 `Frame`**（`crates/dom/src/frame_tree.rs`；Blink 的 `Frame`、`LocalFrame`、`RemoteFrame`）：heap 上的 GC 物件，local 和遠端是同一個型別、用旗標分（第 3、18 條）。記著編號（`FrameId` 的數字，`dom` 發的）、page、parent、owner（那個 `<iframe>`）、children 的順序、是不是離開樹了；local 的記著它顯示的文件，遠端的記著它的 `RemoteWindow`。另外記著 frame token 和 DevTools 的 token、Browser 複製來的 sandbox（第 20 條），和 browsing context 的名字、opener（開它的 **frame**）、是不是 script 開的、是不是正在關閉（第 36、37 條）。`<iframe>` 只有一個指向 frame 的欄位，`content_document`、`frame_owner` 這些存取函式名字不變、裡面經過 frame。
- **`dom` 的 `Page`**（Blink 的 `Page`）：編號、focused、hidden、browsing context group、session history 的位置和長度、main frame（可以是遠端的）（第 4、5、8、10 條）。文件經由 frame 找到 page；沒有 page 的文件是 hidden、沒有 focus（第 9 條）。
- **`RemoteWindow` 只留 window 的部分**：origin、history 的長度，和 engine 的 wrapper。它在樹裡的位置、名字、opener 都是它的 frame 的。
- **`dom_api` 的 `Frames<E: FrameEngine>`**（`crates/dom_api/src/frames.rs`）：用 frame 的編號當 key 的表，只放 host 和 engine 的資料。每個 local frame 一筆（文件、loader、進行中的導覽、title，和 engine 的 `E::Frame`：V8 是 context 和 module map，wasm 是空的）；每個 local root 一筆 `LocalRootData`（`FrameClient`、`LoadSink`、`StorageHost`、`InputMonitor`、`EventHandler`、第一份文件 commit 之前暫存的 Browser 說的事，和 engine 的 `E::Root`：V8 是 inspector 的 context group）；遠端的 frame 一筆（surface id、crashed）（第 19 到 21 條）。host 的物件留在 heap 外面的理由在第 2 條和「先例」。
- **在樹的哪裡一律問 `dom`**（`crates/dom_api/src/frame_tree.rs` 是照編號問的那一層）：parent、local root、是不是 main frame、token 對到哪個 frame。表不記這些。

### 操作在哪裡

`crates/dom_api/src/frame_ops.rs`，收 `H: ScriptHost`，從它拿表和呼叫 engine（第 23 條）：

- 建子 frame（`create_child`）、開 window（`open_window`；`FrameEngine::OPENS_WINDOWS` 是 false 的 engine 直接回被擋）。
- frame 走了的收尾（`frames_gone`）：拿掉記錄、停 worker、告訴 load sink、engine 收 realm。iframe 被拿掉、子 frame 換成 proxy、local root 換文件時舊文件底下的 frame，都走這一條（第 38 條）。frame 從樹上拿掉本身是 `dom` 的 `detach_frame`，回傳拿掉了哪些（第 13 條）。
- local 和遠端互換（`swap_local_to_remote`、`swap_remote_to_local`、`swap_local_root_to_remote`）；global proxy 不經過 `dom_api`，engine 從被取代的那筆記錄自己取（第 26、34 條）。
- local root 的建立、銷毀（`Frames::new_local_root`、`destroy_local_root`），第一份文件 commit 時在樹裡就位（`Frames::local_root_committed`：取代 proxy 或掛到遠端 parent 底下、套用 Browser 說的名字和 opener；第 35 條）。
- 遠端 frame 的建、刪、複製狀態的更新；導覽的請求、opener、focus。
- 送排著的圖片、script、stylesheet 請求（`Frames::send_image_fetches` 等三個；第 39 條）。`fetch()`、storage、cookie、blob URL 只有 V8 有，留在 `dom_js`。

engine 的 hook 一件事一個（第 24、27、33 條）：建 window 的 realm、設 realm 的 security token、告訴 inspector 有新的 realm、realm 不用了、local root 走了、window 要離開（global proxy 的交接）、給遠端 window 建 proxy、取現在的 JS stack、有沒有 script 在跑、layout 多了或少了子 frame 的 view、停 worker。先後寫在共用的操作裡。

`ScriptEngine` 是以 `dyn` 用的，帶不了 engine 的型別，所以它上面和 frame 樹有關的方法在每個 engine 是一行轉呼叫，沒有預設值（第 30 條）。`dom_js` 的 `create_window` 重用 realm、換 global proxy 的部分沒有共用（第 35 條）。

### 和原本不同的行為

刻意改的：

- 離開樹的文件沒有 page：讀到 hidden、沒有 focus（第 9 條）。
- 沒有 frame 的 window 設名字、opener 沒有作用；opener 的 frame 離開樹之後讀不到 opener（原本讀到那個已經 discard 的 window）；`opener = null` 在 opener 已經走了時不再告訴 Browser（階段 6）。

順手修掉的（原本只有 `dom_js` 做、或兩個 engine 都沒做）：

- wasm 的 local root：知道自己在遠端 parent 底下、不是 main frame；記遠端的 frame 和它們複製來的狀態；銷毀時告訴 load sink；換成遠端時留下 proxy；第一份文件 commit 時取代 proxy、套用名字和 opener；導覽之後 window 的名字和 opener 留著。
- wasm 文件點 `target` 指向新 window 的連結不再 panic（什麼都不做）。
- iframe 的 proxy 被拿掉時，它底下的 proxy 的記錄一起走（原本留成孤兒）。
- local root 換文件時，舊文件底下的 frame 走了會告訴 load sink（那些 frame 的 realm 建的 blob URL 原本沒人撤銷）、逐個告訴 inspector。

V8 那幾步的先後和做之前有四處不同（告訴 Browser 子 frame 走了提前、拿掉 layout 的子 view 延後、子 frame 換成 proxy 時建遠端 window 延後、一個提早返回的條件），中間沒有跑 script 的地方，判斷是無害、沒有還原，也沒有測試守這個順序（`progress.md`）。

### 測試

- **不改行為的回歸**：`cargo test --workspace`、`scripts/sanity.py` 每一段跑；WPT、reftest、情境由每天的 CI 跑。
- **共用程式自己的測試**：frame 物件的樹在 `dom`（`frame_tree::`、`page::`），操作在 `dom_api`（`frame_ops::`，用不帶 V8 的測試 host，hook 被叫的先後記成清單來比）。每一段的新測試都跑 mutation test（各段的清單在這個資料夾）。
- **`dom_wasm`**：遠端 frame 的每個訊息、local root 的建立、銷毀、換成遠端、第一份文件就位，在 wasm 的 engine 上有測試。
- **只能靠審查的**：操作搬家時 V8 那幾步的先後，每一段搬之前和之後列成對照（`progress.md`）。
- **沒有做的**：草稿寫的「從文件找 frame 不再掃描整張表，用計數守著」。從文件找 frame 現在是文件指向 frame（不掃）；`dom` 的編號到 frame 的索引（`Cx::frame`）仍是線性找（「之後的可能」）；`dom_api` 的表是 map。

### 分階段

實際做的（每一段的內容和檢查在 `progress.md`）：

0. **原型**（不合併，在 `prototype/`）：只回答借用寫不寫得順。
1. **`dom` 的 page 物件（1a）和 frame 物件（1b）**。
2. **遠端的 frame 併進同一棵樹（2a）；`dom_js` 的表縮成 engine 和 host 的資料（2b）**。
3. **token 和複製來的狀態搬到 `Frame`（3a）；表搬到 `dom_api`、`dom_wasm` 同時改用（3b）；操作分三批搬到 `dom_api`（3c-1 沒有 V8 的、3c-2 frame 走了的收尾和遠端 frame、3c-3 建 realm 的）**。
4. **`ScriptEngine` 的方法**：只讀寫表和 `dom` 的（4a）、要 `ScriptHost` 的（4b，wasm 開始記遠端 frame）、local root 的建立、銷毀、換成遠端（4c）。
5. **整份審核之後的修正**：wasm 開 window、巢狀 proxy 的記錄、local root 第一份文件就位、local root 換文件走 `frames_gone`、送請求的三個函式。
6. **名字、opener、script 開的、正在關閉搬到 `Frame`**（審核時加的階段）。

草稿排的是四個階段；3a、5、6 是做的時候加的（第 20、35、36 條）。

## 缺點

做完之後看到的：

- **程式變多了，不是變少**。不算測試，淨增約 1300 行：`dom_js` 少約 2000 行，`dom_api` 多約 2650 行。搬到共用的地方要泛型化、要切 hook，比原地貴。
- **多了一層間接**。讀一個操作要在 `dom_api` 的流程和 engine 的 hook 實作之間來回；原本在 `dom_js` 裡是一路讀下來的。
- **hook 有「什麼都不做」的預設值**。wasm 和測試的 host 不用全部實作，代價是漏接不會報錯。成員函式的 host（`FrontHost`）只轉了開 window 用到的那幾個，其餘靠「那些操作不在成員函式裡跑」這個現況守著，寫在它的註解裡（「之後的可能」）。
- **型別參數傳得廣**：`Frames<E: FrameEngine>` 為了兩個實作。
- **行為不是完全沒變**（「和原本不同的行為」）：diff 比純搬家難審。
- **在剛穩定、最細的程式上重構**：互換、丟棄、opener 的搬移在 2026-11-29 到 2026-12-02 之間才寫完。V8 的先後有四處和原本不同，沒有測試守。
- **存取變囉嗦**：frame 在 heap 上，讀它要在 `Dom` 的 `read` 或 `mutate` 裡。
- **`dom_wasm` 多了現在用不到的程式**：`E1` 還沒做時，它的樹只有 local root 和遠端的 frame。

## 理由和其他做法

- **不做**：`dom_wasm` 繼續用空實作。wasm 文件維持只當葉節點時可以接受；代價是 frame 樹每加一項兩邊就差一項，`E1` 開始時要一次補齊或抄一份。
- **`dom_wasm` 自己抄一份**：最快讓 wasm 有子 frame，之後兩份一起改。frame 樹改得這麼頻繁，不選。
- **做法 A**：`Frames` 和它的四張表原樣搬到 `dom_api`，還是 heap 外面的 `Vec`、用 `FrameId` 查，V8 的欄位留在 `dom_js`；`dom` 的 `content_document`、`RemoteWindow` 不動。風險最低，資料模型不變。但 `dom` 和表各記一份的重複還在（三處記錄變成兩個 engine 共用的三處），結構和 Chromium 不同。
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
- **client 在 heap 外面**。Blink 的 `FrameClient` 是 GC 物件，frame 用 `Member` 抓著；machopo 的 `FrameClient`、`LoadSink` 是 renderer 給的 trait object，留在 heap 外面（理由在「詳細設計」的做法 B；C++ 沒有借用的規則，Blink 從 frame 的指標直接呼叫 client 不成問題）。草稿原本把這裡當成做法 B 最不確定的地方；原型寫下來沒有問題，因為現在的程式已經是這個形狀（`details.md` 的「原型」）。
- **process 的鎖裡 engine 的那一維**。`SiteInfo` 的說明寫：同一個 browsing context group 裡能互相 script 的兩份文件一定要是同一個 `SiteInfo`、在同一個 process，加的維度不能破壞這一點。machopo 的 engine 那一維會把同源的 JS 文件和 wasm 文件分開（「理由和其他做法」）。

**Firefox**：frame 樹是 `BrowsingContext`，原始碼說它是「跨 process 複製的環境」、巢狀的 browsing context 的樹就是它的樹；它是 cycle collection 管的物件，記著 embedder 的元素（`mEmbedderElement`）和 children。frame 的元素（`nsFrameLoaderOwner`）抓著 `nsFrameLoader`，從那裡拿到 `BrowsingContext`。和這份一樣的是「樹不屬於 JS engine、元素指向樹的節點」；不一樣的是 Firefox 每個 process 都有整棵樹的複本，machopo 照 Chromium，別的 process 的 frame 是遠端 frame 的代理。

## 已決定的事項

2026-12-03 確認：

1. **engine 每個 renderer 一個**，不做每個 frame 一個。這是 [RFC 0136](../0136-multi-local-root-foundation/README.md) 的「已決定的事項」第 5 條定的、已經上線的行為，這份照著它；代價和不選的理由在「理由和其他做法」。
2. **做法 B：frame 是 `dom` 的 GC 物件**，`<iframe>` 指向 frame，host 的物件留在 heap 外面，操作在 `dom_api`。不選 A（表原樣搬到 `dom_api`）：樹還是記在三處，而且之後要 B 得把搬過去的操作再改一次。原型（`details.md` 的「原型」）在 `create_child` 和 `swap_local_to_remote` 上寫得順，沒有用 `RefCell`、沒有新增「拿出來再放回去」，`dom_js`、`renderer`、`shell` 的測試在 heap 的樹和舊的表逐次對照之下全部通過。原型沒有涵蓋的（Browser 建的遠端 frame、`content_document` 改成從 frame 讀、hook 的切法、`dom_wasm`）是剩下的風險。
3. **local 和 remote 的 frame 是一個型別、用一個旗標分**，互換時換一個物件：新的接手舊的在樹裡的位置（Blink 的 `Frame::Swap`）。先例是 `dom` 的 `Node`：節點在同一棵樹上，連結只寫一次，種類專屬的資料另外放。不選兩個型別（Blink 的 `LocalFrame`、`RemoteFrame`，`dom` 的 `DomWindow`）：Blink 靠繼承讓連結只寫一次，Rust 這邊每個連結要成對的欄位或 enum，而兩種 frame 專屬的只有一個欄位。不選互換時原地改狀態：還拿著舊 frame 的程式（互換途中跑的 unload handler）分不出它已經被換掉。
4. **page 是 `dom` 的 GC 物件，page 層級的狀態一次收進去**：編號、focused、hidden、browsing context group、session history 的位置和長度。拿掉 `Window` 上各一份的 focused 和 hidden、`Dom` 裡用編號當 key 的兩張表（group、session history）、`dom_js` 的 page 記錄、文件上的 page 編號；frame 指向 page，文件經由 frame 找到 page（Blink 的 `Document::GetPage`）。留著的只有 page 編號到 page 物件的索引，因為 Browser 的訊息用編號指 page，它不放狀態。page 物件排在 frame 物件之前（階段 1a），frame 建的時候就指向它，同一個欄位不動兩次。不選這份不動 page：page 的表留在 `dom_js`，`dom_wasm` 還是得自己記一份。不選只把表搬到 `dom`、不選先做一部分：都要之後再改一次。
5. **session history 的位置和長度放在 page 物件，刻意和 Chromium 不同**。Chromium 放在 `Page` 外面 embedder 那一層的 `WebViewImpl`，Blink 核心透過 client 問；machopo 沒有對應的一層，放在 heap 外面的 host 再繞一圈 client 換來的只有位置相同：這兩個數字每個 page 一份、script 同步讀、`pushState` 同步改。真正的 session history 和 Chromium 一樣在 Browser。
6. **各一份 RFC，不開路線圖**：這份是 `E2`，wasm 文件的子 frame（`E1`）之後另一份。

階段 1a（page 物件）開始前，2026-12-03 確認：

7. **1a 期間文件直接指向 page，1b 改成經由 frame**。1a 做完時 frame 物件還不存在，不管哪個順序中間都有一個過渡的連結；這個過渡的欄位藏在 `document_page` 這個存取函式後面，呼叫端只改一次。不選 1a 和 1b 併成一段：兩個改動疊在一起，出錯時分不出是哪一邊。不選先做 frame：page 的讀法之後還要再改一次。
8. **page 物件由 `Dom` 自己的一張表抓著**（編號到 page 的強 root），取代用編號當 key 的 session history 和 group 兩張表；建和關由 engine 明確呼叫，兩個 engine 共用。不選每個 engine 各一張：建和關要各寫一份。不選弱的 root、靠 frame 撐著：page 比它的第一個 frame 早建、可能比最後一個晚關，生命週期是 Browser 明確控制的（Blink 的 `WebViewImpl` 用 `Persistent<Page>` 抓著）。
9. **沒有 page 的文件讀到 hidden、沒有 focus**（Blink 的 `Document::IsPageVisible` 在沒有 frame 時回 `false`）。從來沒有 window 的文件現在就是這樣；有 window、已經不在樹上的文件現在回離開時的值，1b 做完會變成 hidden、沒有 focus，這是這份唯一刻意改的行為：改之前先寫測試記下現在的值，改完確認只有這一種變了。不選 `Window` 留一份離開時的值（要拿掉的重複又留下來），不選文件離開樹之後仍然指著 page（文件要另外記著 page）。agent cluster 的 group 現在也從文件的 page 即時查，離開樹的文件怎麼辦在 1b 開始前另外定。
10. **browsing context group 是 page 物件上的一個編號**，編號由 `dom` 發。對應 Blink 的 `browsing_context_group_token_`；不做 Blink 那個相關 page 的環狀串列（它是為了不掃全部的 page，machopo 的 page 索引是一張小表），不把 group 做成物件（它現在沒有自己的狀態）。
11. **沒有預設的 page**：三個對編號 0 操作、沒有人呼叫的 session history 函式刪掉；找 page 的存取函式回 `Option`，沒有 page 時讀到預設值、寫入不做事（Blink 的 `GetPage()` 可以是 null）。不選「fully active 的文件沒有 page 就是 bug」：第 9 條已經讓沒有 page 是合法的狀態，`dom` 和 `dom_api` 的單元測試也直接建沒有 page 的文件。

第 4、5 條對 Chromium 的描述對過原始碼了（2026-12-03，`details.md` 的對照表）。

階段 1b（frame 物件）開始前，2026-12-03 確認：

12. **window 的 agent cluster 的 group 在它的文件拿到 page 時記在 window 上**。agent cluster 現在用到時才從文件的 page 查 group；離開樹的文件沒有 page（第 9 條），但它的 script 還能把 `SharedArrayBuffer` 傳給原本的 parent、還能建 worker，group 不能變。page 的 group 建好就不變，記在 window 上等於建 realm 時指定（HTML 和 Blink 的 `ExecutionContext::GetAgent` 都是那時指定、之後不變），不會和 page 的不一致。不選沒有 page 就算成 group 0（現在可以的事變成失敗）。整個 agent cluster 在建 window 時固定是更完整的做法，動到的是 origin 的時序，不在這份的範圍（「之後的可能」）。
13. **frame 從樹上拿掉是 `dom` 的一個明確的操作**（`detach_frame`，Blink 的 `Frame::Detach` 裡樹的那一半）：這個 frame 和它底下的全部拿掉，文件標成 discarded、和 iframe 斷開，回傳拿掉了哪些 frame；它不跑 script。順序固定：unload（有 script）、detach、engine 照回傳的清單清自己的記錄並通知 host。現在 `dom`（沿文件裡的 iframe）和 engine（沿表裡的 parent）各走一次同一棵子樹、各自決定哪些要走，改成只走一次。不選藏在別的函式裡（原型的做法，呼叫的人看不出先後），不選 engine 走自己的表（樹的知識留在 engine，每個 engine 各寫一份）。這一段遠端的 frame 還沒有物件，detach 處理每份文件時仍然沿它的 iframe 找遠端的 window 斷開，階段 2 拿掉。
14. **`<iframe>` 的 `content_document` 和文件的 `frame_owner` 兩個欄位這一段就拿掉**，改成從 frame 讀（Blink 的 `contentDocument` 經過 `content_frame_`）：兩個存取函式的名字和參數不變，讀的地方不用改；寫的那一側（「設定 iframe 的文件」）拆成建子 frame 和 frame 換文件兩個操作。不選先並存：同一批寫入的地方之後要再改一次，兩份也會不同步（原型就是並存才碰到先後的問題）。iframe 上指向遠端 window 的欄位留到階段 2。
15. **frame 的編號由 `dom` 發**，建 frame 物件時給（和 page 的一樣）。不選 engine 發、建物件時傳進來：操作搬到 `dom_api` 之後，共用的程式要為了一個數字回頭問 engine。遠端的 frame 要不要編號，階段 2 開始前定。
16. **編號到 frame 物件的索引是 `Dom` 的一張表**（強 root，detach 時移除），兩個 engine 共用，生命週期和 page、detach 一樣是明確控制的。不選放在每個 engine 的記錄上（原型的做法：各寫一份，之後還是要搬出來）。不選照 Blink 讓 page 抓著 main frame、樹抓著其餘的、索引用弱的：main frame 在別的 process 時 page 要指向遠端的 frame，那個物件階段 2 才有，這一段只能先放一個過渡的清單再換掉。階段 2 之後要不要加上 page 指向 main frame 的連結，那時再定；這張表繼續當編號的索引。
17. **parent 在別的 process 的 local root，這一段它的 frame 物件的 parent 是空的**；「是不是 main frame」和遠端 parent 的 token 照舊問 engine 的 local root 記錄，階段 2 遠端的 frame 有了物件才一次改成問 frame。這一段不提供「是不是 main frame」的 frame 存取函式（parent 是空的不代表是 main frame）。不選把遠端的 frame 物件提前做（風險最高的一塊和 1b 疊在一起），不選在 frame 上先記遠端 parent 的 token（過渡用的重複，那個欄位要動兩次）。
18. **遠端的 frame 也是 `Frame`，一棵樹**（2026-12-03）：`Frame` 加「遠端」的旗標，遠端的 frame 也有編號（和 local 同一個計數器），`RemoteWindow` 只留 window 的部分（名字、origin、opener、closing、history 的長度），樹的部分（parent、owner、children 的順序、detached、loading）搬到 `Frame`。page 指向它的 main frame（Blink 的 `Page::MainFrame`，可以是遠端的），「是不是 main frame」由 `dom` 回答，第 17 條的例外到此為止。`frame_document` 對遠端的回 `None`、遠端的 window 對 local 的回 `None`。不選另一個型別 `RemoteFrame` 和 `Frame` 串成一棵樹（搬完之後兩種只差一個欄位，樹的連結卻要每條開兩個欄位或多一層節點物件，讀樹的函式每一步都要分兩種；和第 3 條、`Node` 的先例不一致），不選只把 `dom_js` 的表裡重複的欄位改成從 `RemoteWindow` 讀（仍是兩棵樹，`RemoteWindow` 繼續兼兩個角色，之後還要再動一次）。
19. **engine 的資料用 frame 的編號查 engine 自己的表**（2026-12-03）：`dom_js` 的表從線性找改成用編號當 key，只放 engine 和 host 的資料（context、token、modules、loader、進行中的導覽、title；local root 的 client、sink 這些）；從文件找是先問 `dom` 的 `frame_of_document` 拿編號再查。記錄的生命週期照 `detach_frame` 的清單。`dom` 不知道 engine，`dom_wasm` 用同一個形狀。階段 2 做完量一次進 script 的路（和階段前比），看得出差距才在 `Frame` 上加一個 engine 的 word 當快取。不選現在就在 `Frame` 上放 engine 的 word（要處理 index 過時，還沒量到需要），不選 `Frame` 上用 `External` 直接抓著 engine 的記錄（context 的釋放變成跟著 finalizer 而不是 detach 的時間點，`dom` 的 heap 抓著 V8 的東西）。
20. **frame 的 token 和 Browser 複製來的狀態放在 `dom` 的 `Frame` 上**（2026-12-03，改掉第 19 條列舉裡的「token」）：local 和遠端的 frame token、DevTools 的 token、遠端 frame 複製來的 sandbox flags 記在 `Frame`（Blink 的 `Frame::GetFrameToken`、`GetDevToolsFrameToken`，複製的狀態在 `RemoteFrame`）；`dom` 不依賴 `protocol`，token 存成 `[u8; 16]`、只比對不解讀，sandbox 存成 `u32`（`RemoteWindow` 的 token 和文件的 `sandbox_flags` 是先例）。名字和 origin 已經在 `RemoteWindow` 上，留著。從 token 找 frame 是 `dom` 的查詢。第 19 條當時比的是 engine 的資料怎麼查，token 只是列舉裡的一項，沒有比過它放哪裡；查了之後 proxy 的記錄幾乎每一欄都是 `dom` 已有資料的第二份（token、名字、origin、window），階段 2b 補的同步和 mutation 漏的幾條都在顧這第二份。連帶定的兩件：`RemoteFrameInfo` 拿掉 `replication`（產品的程式只讀它的 `owner` 和 `devtools_token`，讀複製狀態的只有測試，不為了它在 `dom` 多存一份結構化的 origin）；`surface_id` 和 `crashed` 留在表裡的 proxy 記錄（`SurfaceId` 是 `protocol::viz` 的型別放不進 `dom`，`crashed` 和它一起變、一起讀，不拆開）。local root 的 `replication`、`replaces`、`remote_parent`、`opener` 是第一份文件 commit 之前暫存的，留在 local root 的記錄。不選留在表裡（遠端的 token、名字、origin 維持兩份，之後要搬時 `Frame` 和操作都要再動一次），不選把 `surface_id` 改掛在 local root 的記錄（它是照 token 對任何 proxy 設的，等於另開一張要跟 detach 同步的表）。
21. **剩下的 host 資料和 engine 的資料是 `dom_api` 的一張表，engine 的部分是型別參數**（2026-12-03）：`dom_api` 的 frame 表每筆 frame 的記錄帶 engine 給的型別（`dom_js` 是 context 和 modules，`dom_wasm` 是空的），local root 的記錄也是（`dom_js` 是 inspector 的 context group）；一筆記錄一起建、一起走，操作拿掉記錄時把 engine 的部分交還 engine 收尾（Blink 的 `LocalFrame` 擁有它的 `ScriptController` 和 `WindowProxyManager`，frame 走了一起走）。不選 `dom_api` 一張、engine 另一張（兩張各自照 detach 的清單清，engine 的表要跟共用的同步：階段 1b 到 2b 在清的就是這種事）。

22. **`dom_wasm` 在表搬到 `dom_api` 的同一段改用它**（2026-12-03）：`WasmRoot` 拿掉，token 從 `dom` 讀，engine 的型別填空的。第二個 engine 當場驗證表沒有偷帶 V8 的假設，3a 留下的 `WasmRoot` 自己存的 token 一起收掉。不選留到階段 4（表只有一個使用者，不合用時要回頭改；同一處動兩次）。階段 4 剩遠端 frame 的空實作和 `ScriptEngine` 查樹的方法。
23. **frame 的操作從 `ScriptHost` 拿表和呼叫 engine**（2026-12-03，同一天改過）：取 `Frames` 和 engine 專屬的步驟是 `ScriptHost` 的方法；共用的操作收 `H: ScriptHost`，DOM 的程式直接呼叫它們，`ScriptHost` 和 `ScriptFront` 現有的和 frame 有關的 hook（`navigate_child`、`navigate`、`discard_child`、`did_focus_frame`……）隨著操作搬完逐個刪掉。先選過另一個 trait `FrameHost: ScriptHost`（只讓有 frame 的 engine 實作，像 Blink 的 `LocalFrameClient` 是獨立的介面），動手時發現不成立：那些 hook 是從 `focus.rs`、`input.rs` 這些幾乎每個成員都會走到的地方呼叫的，要拿掉 hook 就得讓所有 host 都實作 `FrameHost`，兩個 trait 的實作者一樣，分開沒有意義；當時說 `FrontHost` 沒有 frame 也是錯的（它是 V8 的成員實際走的路）。不選「hook 留著、各 engine 寫一行轉給共用的操作」（每個 hook 在兩個 trait 各宣告一次、三個實作各寫一次，只是多一層）。測試的 host 給一張空的表；共用的操作因此可以在 `dom_api` 自己的測試裡測，不用 V8。
24. **engine 的 hook 照「一件事一個」切**（2026-12-03）：建 window 的 realm（可帶既有的 global proxy）、設 realm 的 security token、告訴 inspector 有新的 realm、realm 不用了的收尾、global proxy 的交接、取現在的 JS stack。操作的順序寫在 `dom_api` 的共用操作裡，兩個 engine 一樣（Blink 的 `LocalFrameClient`、`WindowProxyManager` 也是一件事一個方法，順序在 `LocalFrame` 和 `FrameLoader`）。不選每個操作一個 hook（建 realm、token、inspector 那三步在三個操作裡各寫一次，等於只搬外殼），不選把前三件併成一個（token 要看 DOM 的 sandbox 和 `document.domain`、inspector 要等 frame 接上樹，併起來是一個帶很多參數的 hook）。每搬一個操作，搬之前和之後 V8 那幾步的先後列成對照寫進 `progress.md`。
25. **操作分三段搬**（2026-12-03）：先搬沒有 V8 的（導覽的請求、opener、focus、遠端 frame 的刪除），再搬 frame 走了的收尾和遠端 frame（iframe 拿掉時丟掉子 frame 的兩個操作要呼叫這個收尾，跟著這一段）（要 realm 收尾和 global proxy 交接的 hook），最後搬建 realm 的（`create_child`、`open_window`、遠端換回 local）。每個操作只搬一次，分段是分審核和驗證的批次；順序只能靠審查的那幾個集中在最後一段，單獨一個 diff。不選一段全搬（純搬家和順序敏感的改動混在一起）。`frames.rs` 裡和載入有關的那批（送 fetch、圖片、script、stylesheet 的請求，storage、cookie、blob URL）不在這一段，留到階段 4 和 `ScriptEngine` 哪些方法共用一起看。
26. **global proxy 不經過 `dom_api`**（2026-12-04）：local 換成遠端時，共用的操作把被拿掉的那筆 frame 記錄留到最後，把它 engine 的部分（realm）交給「給遠端 window 建 proxy」的 hook，engine 自己從舊的 realm 取 global proxy；反方向把遠端 window（拆掉 frame 之前就握住的 `Persistent`）交給「建 realm」的 hook，engine 自己從它的 wrapper 取。動手前查過：拆掉遠端 frame 只清 window 的 frame 和 opener，不動它的 wrapper，握著 window 就讀得到；local 那一邊從取出到用上之間的收尾（重設 security token、告訴 inspector、清 opener、終止 worker）不會把 global 從 realm 拆下來。不選讓 proxy 當成值經過 `dom_api`（`ScriptHost` 要多一個每個 host 都得填的型別；Blink 的 `LocalFrame::Swap` 也是把 `WindowProxyManager` 的 global proxies 整包交過去，`blink::Frame` 不碰 V8 的 handle）。代價：交接是註解裡的約定，型別不檢查，hook 忘了取會悄悄建一個新的 proxy（靠測試「文件換 process 之後 window 還是同一個物件」守）；被拿掉的記錄多活到操作結束；之後在收尾裡加會拆 global 的步驟會壞。
27. **建 realm 的 hook 一步一個，順序不變；合併的做法之後另外試**（2026-12-04）：建 realm（window 和文件在這裡建出來）、設 realm 的 security token、告訴 inspector 新 realm、有沒有 script 在 stack 上、取 local root 的 engine 記錄、告訴 layout 多了子 frame 的 view，各一個 hook，三個操作裡 V8 步驟的先後和搬之前逐步相同。不選現在就把建 realm、設 token、告訴 inspector 合成一個：`create_child` 裡「告訴 Browser 有新 frame」夾在建 realm 和告訴 inspector 之間，合併就要把它提前（Blink 的順序是這樣，但那是改行為不是搬家），而且 local root 載入那條路在這幾步之間還有別的步驟，用不上合併的 hook。這一段做完、審過之後另開一步試合併，看測試和 mutation test 的結果再決定留不留。
28. **`window.open` 用到的 hook 經過 `ScriptFront` 各自轉；合併成一個的做法和第 27 條一起試**（2026-12-04）：`window.open` 從 V8 的成員呼叫進來（`FrontHost`），它用到的四個 hook（local root 的 engine 記錄、建 realm、設 token、告訴 inspector）在 `ScriptFront` 上各有一個，`dom_js` 的 front 各自進 scope 實作；`ScriptHost` 和 `ScriptFront` 的 `open_window` 拿掉。進 scope 只是建一個 handle scope，和建 realm 比可以忽略。不選留一個只負責轉路的 `open_window`（不是 engine 的步驟，每個 engine 的實作都只是呼叫共用的操作）。不選現在就合成一個「建 local root 的 realm」的 hook：hook 內部的先後 `dom_api` 的測試看不到，只剩 `dom_js` 的測試守；要在這幾步中間插共用的步驟就得拆開；子 frame 用細的、這裡用合併的，兩種粒度並存；local root 的記錄進表要移到建 realm 之後。和第 27 條的合併一起試，成功就兩邊一致，不成功就都留細的。
29. **第 27、28 條的合併先不試，階段 4 做完再回來看**（2026-12-04）：3c-3 做完後重看，合併省的只有 hook 的數量（進 scope 的成本可以忽略，建 window 和 iframe 不是熱路徑），代價是「告訴 Browser」提前後 engine 不建 realm 時多一條要收回的路、三個操作不再能和搬之前逐步對照、先後只剩 `dom_js` 的測試守。階段 4 讓 `dom_wasm` 用這些操作之後，看它實作這幾個 hook 時分這麼細好不好寫，再決定。
30. **`ScriptEngine` 和 frame 樹有關的方法：各 engine 一行轉呼叫，拿掉預設值，夾在轉呼叫裡的邏輯推進 `dom_api`**（2026-12-04）：`ScriptEngine` 是以 `dyn` 使用的，帶不了 engine 的型別，所以共用的是 `dom_api` 的 `Frames` 和操作，engine 的方法只取表、`dom` 或 host 再呼叫它。這些方法沒有預設值，engine 漏了編不過（wasm 之前缺功能就是靜靜拿到預設值）。不選 macro（定義藏在 macro 裡，預設值還在）。不選新的 supertrait 加 blanket 實作：省的只有約 60 行一行的轉呼叫，要多一層 trait，而且 V8 的 host 帶四個 lifetime，「給任何一種 host」要另外包一層；有第三個 engine 時再看。
31. **有 engine 專屬步驟的方法：local root 的建立、銷毀、換成遠端的這三個這個階段做，跨 process 的訊息不做**（2026-12-04）：`create_local_root`、`destroy_local_root`、`swap_local_root_to_remote` 兩個 engine 相同的部分推進 `dom_api`，engine 專屬的留 hook（每個怎麼切到那一段再定）；wasm 的 `destroy_local_root` 少了清 opener 和告訴 load sink、`swap_local_root_to_remote` 不建遠端 frame，一起補上。`post_message_event` 在 wasm 明寫成不支援（沒有預設值）：wasm 的 guest 收不收訊息、用什麼格式是功能的問題，不是 frame 樹的。不選四個都不動或只做建立（兩個落差留著，wasm 還是不完全知道自己在樹的哪裡）。不選四個都做（要先定 wasm 的訊息功能）。
32. **階段 4 分三段**（2026-12-04）：4a 是只讀寫表和 `dom` 的方法（V8 已經在跑的路，要證明行為沒變）；4b 是要 `ScriptHost` 的方法，wasm 開始記遠端 frame（新行為，靠新測試）；4c 是 local root 的建立、銷毀、換成遠端和收尾。不選併成兩段或一段：兩種驗證方式混在同一個 diff 裡，出問題時難分是哪一邊。
33. **銷毀 local root 時 engine 專屬的收尾是一個 hook**（2026-12-04）：共用的操作從表拿掉記錄、停 worker、丟文件和拆 frame、清 opener、告訴 load sink，然後呼叫 `local_root_gone`（V8：清測試結果、告訴 inspector 這個 context group 清空；wasm 用預設）。先後和 V8 原本逐步相同，被 `swap_local_root_to_remote` 呼叫時也是。layout 是 engine 自己的表，拿掉它和 wasm 丟 guest 的 Store 留在 engine 的方法裡。不選把記錄回傳給 engine 自己收尾：少一個 hook，但 `swap_local_root_to_remote` 裡「告訴 inspector 清空」會從交接 global proxy 之前變成之後，順序變了要另外證明。`create_local_root` 不用 hook：共用的函式收 engine 要放進表的資料。
34. **local root 換成遠端時交接 global proxy 沿用子 frame 換 proxy 的兩個 hook**（2026-12-04）：`window_leaving` 和 `make_remote_window_proxy`（收被取代的 frame 的 engine 記錄）。銷毀時拿掉的 root 的記錄留到建遠端 window 的 proxy 才放掉，所以取 global proxy 從銷毀之前變成之後：proxy 是 context 的 global，銷毀不換掉它，握著記錄 context 就活著（和第 26 條同一個理由；Blink 的 `Frame::SwapImpl` 也是先 detach 再交 global proxy）。不選新增一個先取出 proxy 的 hook：`FrameEngine` 要多一個只有這一處用的型別。
35. **local root 第一份文件 commit 時在樹裡就位是 `dom_api` 的一個共用函式**（2026-12-04）：取代 proxy、掛到遠端 parent 底下、設 opener 和名字、把指向 proxy 的 opener 改指過來，這五件只讀 `LocalRootData` 和 `dom`，不碰 engine，兩個 engine 的 `create_window` 各呼叫一次（Blink 是 `Frame::Swap` 和 `WebLocalFrameImpl::InitializeCoreFrame`，都和 script engine 無關）。整份審核時發現這段還在 `dom_js`、wasm 沒有，記下的 `replaces` 和遠端 parent 在 wasm 沒有作用。不選把整個 `create_window` 做成共用操作：V8 重用 realm、換 global proxy 那些步驟要再切好幾個 hook，不是這份 RFC 的範圍。不選不做：留下的正是這份 RFC 要消滅的落差。
36. **window 的名字、opener、是不是 script 開的、是不是正在關閉搬到 `dom` 的 `Frame`，這份 RFC 加一個階段做**（2026-12-04）：這四樣是 browsing context 的，記在 window 上所以每次換文件都要從舊 window 帶到新 window、再把指向舊 window 的 opener 改指過來，而那段只有 `dom_js` 有（wasm 的 local root 導覽後名字是空的）。Blink 記在 `Frame` 上，換文件時不用帶。不選把帶的那段抽成 `dom_api` 的共用函式：搬到 `Frame` 之後整段會刪掉，是過渡。不選記成限制另開 RFC：和 token、sandbox 搬到 `Frame` 是同一類的事，這份 RFC 收尾時不該留著已知的落差。
37. **opener 指向開它的 frame，不是 window**（2026-12-04）：讀的時候回那個 frame 現在的 window（Blink 的 `Frame::opener_` 是 `Member<Frame>`，`window.opener` 回 `opener->DomWindow()`）。opener 的 frame 導覽時什麼都不用改，local 和遠端的 opener 不用分兩個欄位。不選欄位搬到 frame 但仍指向 window：opener 的 frame 導覽後指著舊 window，換文件時還是要改指，只解決一半。frame 和 proxy 互換時 frame 物件會換，那時指向它的 opener 仍要跟著換。
38. **local root 換文件時，舊文件底下的 frame 走共用的 `frames_gone`**（2026-12-04）：和 iframe 被拿掉同一條路（Blink 導覽走掉的子 frame 和被移除的 iframe 都是 `LocalFrame::Detach`）。原本 `dom_js` 的兩條路自己停 worker、拿掉記錄、重設 security token，沒有告訴 load sink（那些 frame 的 realm 建的 blob URL 沒人撤銷）、沒有逐個告訴 inspector realm 沒了。不選只補上告訴 load sink：仍是兩種做法。不選不動。
39. **送圖片、script、stylesheet 請求的三個函式是 `dom_api` 的**（2026-12-04）：第 25 條留下來要看的載入那一批裡，`fetch()`、storage、cookie、blob URL 只有 V8 有、不動；這三個兩個 engine 各寫一份，V8 的走過 local root 底下每個 frame 的文件、請求掛在顯示文件的 frame 上，wasm 的只看 local root 自己的文件（wasm 的文件沒有子 frame，結果一樣）。V8 的沒有 engine 專屬的部分，搬成 `Frames` 的方法，兩個 engine 都呼叫（Blink 的 `ResourceFetcher` 跟著文件、和 script engine 無關）。不選不動（兩份留著）。

## 待決定

沒有。

## 之後的可能

做完時留著、沒有處理的：

- **hook 的預設值**：每個 engine 都該回答的 hook 改成沒有預設（漏了編不過），只留真的可選的；`FrontHost` 跟著補齊。
- **第 27 到 29 條的合併沒有試**：建 realm、設 token、告訴 inspector 三個 hook 合成一個。`dom_wasm` 還沒有實作這幾個（它不建子 frame 的 realm），等它實作時看分這麼細好不好寫。
- **`LocalRootData` 裡暫存的 opener 和名字**：frame 在建 local root 時就有了，Browser 說的 opener 和名字可以當場寫到 frame，不用等第一份文件；會改變「說的時候 opener 的 proxy 還沒建」這種先後下的結果，沒有動。
- **`dom` 的編號到 frame 的索引是線性找**（`Cx::frame` 掃一個 `Vec`；`dom_api` 的表是 map）：共用的操作幾乎每一步都先用編號找 frame。frame 很多的頁面上花多少沒有量過。
- **`configure_local_root` 說要取代的 proxy 在第一份文件 commit 之前先不見**時的行為沒有測試。
- **`dom_js` 的 `create_window`**（重用 realm、換 global proxy）沒有共用。

這份以外的：

- window 的 agent cluster 在建 realm 時整個固定（HTML 和 Blink 是這樣；現在 origin 或 site 那一半用到時才算）：要先弄清楚 origin 在建 window 之後才定的那些情況（sandbox、`about:blank` 繼承）。
- wasm 文件的子 frame（路線圖的 `E1`）：剩下 `dom_wasm` 的建 window 的 hook 和每個 frame 的 Store。
- wasm guest 的 `parent`、`postMessage`（WIT 加成員）。
- 不在樹上還留著的 frame（bfcache）：frame 是 GC 物件之後，留著一棵子樹不用另外想誰抓著它。
