# RFC 0147：跨 process 的 script 和生命週期（遠端 window、`postMessage`、`MessagePort`、`load` 接力）

- 開始日期：2026-12-01
- 狀態：✅ 已完成：2026-12-02
- 進度和驗收：`progress.md`
- 細節：`details.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 **`S1`**，接在 `F1`（[RFC 0142](../0142-oopif-frame-tree/README.md)，跨 process 的 frame tree 和 `RemoteFrame` 的骨架）和 `W1`（[RFC 0139](../0139-same-site-window-open/README.md)，同網站的 `window.open`）之後，和 `I1`（[RFC 0146](../0146-oopif-hit-test-and-input/README.md)）平行做。

## 摘要

讓 script 碰得到在別的 process 的 window：遠端的 `<iframe>` 的 `contentWindow`、`parent`、`top`、`frames[i]`、`length`、具名查找，和跨網站彈出視窗的 `opener`，都是一個遠端 window 的代理（Blink 的 `RemoteDOMWindow` 和 `RemoteWindowProxy`），只給 HTML 允許跨源的那幾個成員。`postMessage` 經過 Browser 送到對方的 process；`location` 的設定、`close()`、`focus()` 也經過 Browser。`MessagePort` 可以跨 renderer。父頁面的 `load` 等遠端的子 frame，`<iframe>` 的 `load` 事件由 Browser 接力。

遠端 window 用 V8 的 remote context（rusty_v8 的 fork 再綁兩個 API，「已決定的事項」第 2 條）。Browser 把每棵樹的每個 frame 在樹裡的每個 process 都建 proxy（Chromium 的做法，第 3 條）。`postMessage` 走 Browser 的 UI thread，來源的 origin 由 renderer 帶、Browser 用 process 的鎖驗（第 4 條）。`MessagePort` 走 Browser 的 IO thread 上的 router（第 5 條），大的內容寫在兩個 renderer 共用的記憶體裡，Browser 只轉編號（第 26 條）。`load` 照 Chromium 把「正在載入」複製到 proxy，沒有逾時（第 6 條）。跨網站的 iframe 那一半在 `--site-per-process` 後面（第 7 條）；彈出視窗的 `opener` 在預設模式也通（第 19 條）。

## 動機

現況（2026-12-01 盤點，`details.md` 的「現況」）：`--site-per-process` 把跨網站的 `<iframe>` 放進自己的 process、畫面也嵌得回來（`F1`、`F2`），但 script 這一側還是斷的：

- **遠端的子 frame 對 script 不存在**：`iframe.contentWindow` 是 `null`，`window.length` 和 `frames[i]` 跳過它（後面的 frame 的編號跟著錯），具名查找找不到它。
- **在別的 process 的子文件以為自己是最上層**：`parent === window`、`top === window`，`if (top !== self)` 這類判斷全錯，它也沒有辦法 `parent.postMessage`。
- **跨網站的彈出視窗沒有 `opener`**：彈出視窗（或開它的那一頁）導覽到別的網站、換了 process，兩邊的參照都清成 `null`、對方看到 `closed`。OAuth 這類「開視窗、登入、`postMessage` 回來」的流程做不完。這在預設模式也一樣（跨網站的導覽本來就換 renderer）。
- **`MessagePort` 不能跨 renderer**：兩端共用同一個 process 裡的一塊記憶體。
- **`load` 不接力**：父頁面的 `load` 不等遠端的子 frame，遠端子 frame 的 `<iframe onload>` 永遠不觸發；headless 為此在 Browser 這邊另外等（RFC 0144 留下的過渡做法）。
- **WindowProxy 的身分在 local 和 remote 互換時不保留**：local 換成 remote 時 realm 直接丟掉，之前拿著的 `contentWindow` 變成死的物件。

目標：

1. 遠端 window 的代理：`contentWindow`、`parent`、`top`、`frames[i]`、`length`、具名的子 frame、`opener`、`window`/`self`/`frames`、`closed`，和 HTML 的 cross-origin 物件一樣的成員表，其他的丟 `SecurityError`；同一個 frame 的 WindowProxy 在 local 和 remote 之間互換時是同一個物件。
2. 跨 process 的 `postMessage`（window 對 window）：`targetOrigin`、`MessageEvent` 的 `source`（遠端 window 的代理）和 `origin`、transfer 的 `ArrayBuffer`；帶 `SharedArrayBuffer` 的訊息到別的 process 是 `messageerror`（[RFC 0145](../0145-cross-origin-isolation/README.md) 留下的）。
3. 遠端 window 的 `location`（設定 `href`、`replace()`）、具名的導覽（`window.open(url, name)`、`<a target>` 找到別的 process 的 frame）、`close()`、`focus()`、`blur()`。
4. 跨 process 的 `load`：父頁面的 `load` 等遠端的子 frame，遠端子 frame 載入完時父頁面的 `<iframe>` 收到 `load`；拿掉 headless 的過渡等待。
5. 跨網站彈出視窗的 `opener`（兩個方向）：彈出視窗和開它的頁面在不同 process 時，兩邊都拿得到對方的代理、能 `postMessage`、`close()`、看 `closed`。
6. 跨 renderer 的 `MessagePort`：port 可以 transfer 到別的 process 的 window（和它的 dedicated worker），兩端在不同 process 時照樣送得到、順序不變，port 可以再搬家。

要解決的 `docs/limitations.md` 的限制：

- 「iframe」的「跨源的 window…」那一條裡「跨網站的彈出視窗換行程後不保留遠端 `opener`」（在 `--site-per-process` 下）；
- `postMessage` 那一條的「只能給同一個 renderer 裡的 window…跨 process `postMessage` 尚未實作」；
- `MessageChannel` 和 `MessagePort` 那一條的「不能跨 renderer」；
- 跨網站的 iframe 那一條括號裡的「遠端 `WindowProxy` 之後才做」。

不在範圍內：

- **跨 process 的輸入、hit test**（`I1`）和 **focus、鍵盤、Tab**（`I2`）。`focus()` 這份只做把請求送到 Browser 和「opener 把彈出視窗帶到前面」，focused frame 留給 `I2`（「已決定的事項」第 8 條）。
- **`<iframe loading="lazy">`**：路線圖把它和 `load` 的接力寫在一起，但 machopo 現在完全沒有 iframe 的 lazy loading（同 process 的也沒有），它要的是 viewport 的交集，不是跨 process 的 script。另開 RFC。
- **`BroadcastChannel`、shared worker、service worker**：machopo 沒有。
- **預設模式下跨網站的 `<iframe>` 呼叫 `window.open`**：iframe 住在父頁面的 process（鎖是最上層的網站），彈出視窗放不進去，照舊走隔離的路（沒有 `opener`），到 `T1` 把 `--site-per-process` 變成預設時才通。
- **DevTools、WebDriver 對多 process 的支援，整套 WPT 在 `--site-per-process` 下的預期**（`T1`）。
- **`document.domain`**（[RFC 0140](../0140-document-domain/README.md)）：同網站、不同 origin 的 frame 在同一個 process，不經過這份的代理。

## 設計概要

給網頁的作者（iframe 的幾條在 `--site-per-process` 下；彈出視窗的那一條預設模式也成立，「已決定的事項」第 7、19 條）：

- `a.example` 的頁面嵌了 `b.example` 的 `<iframe>`：`iframe.contentWindow` 是一個 window，`frames.length` 算得到它；`iframe.contentWindow.postMessage(data, "https://b.example")` 送得到，iframe 裡的 `event.source` 是嵌它的頁面的 window、`event.origin` 是 `https://a.example`，`event.source.postMessage(…)` 回得來。iframe 裡 `top !== self`、`parent.postMessage(…)` 都對。
- 這些 window 只能做跨源允許的事（`postMessage`、`location.href = …`、`location.replace()`、`close()`、`focus()`、`closed`、`frames`、`length`、`parent`、`top`、`opener`），讀 `contentWindow.document` 丟 `SecurityError`，和現在同一個 process 裡跨源的 window 一樣。
- `a.example` 開了彈出視窗、彈出視窗導覽到 `idp.example` 登入：彈出視窗的 `window.opener` 還在，`opener.postMessage(token, "https://a.example")` 送得回去；開它的頁面拿著的 `w` 也還是同一個物件，`w.closed`、`w.close()` 照樣能用。
- `MessageChannel` 的 port 放在 `postMessage` 的 transfer list 送給別的網站的 iframe 之後，兩邊照常收發。
- 頁面的 `load` 等跨網站的 iframe 載入完才觸發，`<iframe onload>` 也會觸發。

給改 machopo 的人：

- **`dom::RemoteWindow`**（Blink 的 `RemoteDOMWindow`）：DOM 裡代表「不在這裡的 window」的物件，只記著它的 `RemoteFrameToken`。`MessageEvent.source`、`opener`、`parent`、`top`、`frames[i]` 的型別從「window」變成「window 或遠端 window」。
- **遠端的 WindowProxy**（Blink 的 `RemoteWindowProxy`）：`dom_js` 用 V8 的 remote context 做它的 global proxy，每次存取都走現有的 cross-origin interceptor（`cross_origin.rs`），成員表不變；frame 在 local 和 remote 之間互換時沿用同一個 proxy 物件。
- **Browser 是所有跨 process 動作的中間人**：renderer 之間不直接說話。每個動作都是「renderer 對著它手上的某個 proxy 提出請求 → Browser 核對送的人真的有這個 proxy、照自己記的 frame tree 找到對方 → 轉給對方的 renderer」。renderer 說的每件事 Browser 都核對過才轉（來源的 frame 是不是它的、它說的 origin 它的 process 能不能代表）。
- **proxy 是整棵樹的鏡像**：一棵 frame tree 裡的每個 frame，在樹裡出現的每個 process 都有一個代表（local 的，或 proxy）；有 opener 關係的頁面互相也有。

## 詳細設計

開工前每一塊的狀況、Chromium 的對應、訊息的欄位和沒選的做法在 `details.md`，各段實際做成的樣子也在那裡（「第 N 段的設計」）。下面每一節是最後的設計。

### 遠端 window（renderer）

- **`dom`**：`RemoteWindow`（GC 物件：`RemoteFrameToken`，它在不在了）。`Window` 的 `opener`、`MessageEvent` 的 `source` 改成可以指向它；`frame_owner` 找不到 owner 的 local root 改查它的 remote parent（`LocalRootData::remote_parent` 已經記著，現在沒有人讀）。
- **`dom_api`**：`parent`、`top`、`frames[i]`、`length`、具名的子 frame、`contentWindow`、`opener` 算進遠端的 frame（`child_windows`、`named_frame` 現在只算有 content document 的）。`contentDocument`、`frameElement` 對遠端的照舊是 `null`（跨源本來就是）。`length` 和具名查找用 Browser 複製過來的 frame tree 和 `FrameReplicationState::name`，不問 Browser（同步的成員）。
- **`dom_js`**：遠端 window 的 global proxy 用 `v8::Context::NewRemoteContext`（沒有 context，只有 proxy；存取一律不通過 access check，落到 interceptor），`Location` 用 `FunctionTemplate::NewRemoteInstance`。interceptor 是現有的那一組（`cross_origin.rs`），多一種 receiver：遠端的。
  - local → remote（`swap_local_to_remote`）：舊 realm 的 global proxy `detach_global` 之後交給 `NewRemoteContext`，是同一個物件；remote → local（`swap_remote_to_local`）：新的 context 用那個 proxy 當 `global_object`（V8 允許從 remote context 的 global 建 context）。
  - 遠端 window 的成員做的事：`postMessage`、`location` 的設定、`close()`、`focus()` 交給 host（下面各節），`closed` 讀 `RemoteWindow` 的狀態，`blur()` 不做事（和 Chrome 一樣）。
- rusty_v8 的 fork 綁這兩個 API（`binding.cc` 加兩個 glue），發新的 release。

### proxy 的範圍（Browser）

現在只有祖先和「搬走的 frame 自己」有 proxy，而且只在同一個分頁的樹裡。改成 Chromium 的規則：

- **樹裡的鏡像**：一棵 frame tree 的每個節點，在樹裡每個有 frame 的 process 都有 proxy（自己是 local 的那個 process 除外）。新的 process 加入樹時補齊整棵樹；新的子 frame 建立時在其他每個 process 補一個（Chromium 的 `CreateProxiesForSiteInstance`、`CreateProxiesForChildFrame`）。`length` 和 `frames[i]` 的順序因此在每個 process 都一樣。
- **opener 的鏈**：彈出視窗（或開它的頁面）換到別的 process 時，新的 process 補上對方那棵樹的 proxy（Chromium 的 `CreateOpenerProxies`），舊的 process 裡它自己從 local 換成 main frame 的 proxy（現在是直接放掉 local root）。Browser 在 `FrameTreeNode` 記 opener（`opener = null` 時 renderer 告訴 Browser 清掉）。
- **訊息的來源按需補**：`postMessage` 送到的 process 還沒有來源的 proxy 時（例如彈出視窗送訊息給開它的頁面裡的跨網站 iframe），Browser 先在那裡建好再送（Chromium 的 `RouteMessageEvent`）。
- proxy 只在同一個 `BrowsingInstance` 裡建：COOP 換了 `BrowsingInstance`、`noopener` 的，照舊沒有。

### `postMessage`

renderer → Browser → renderer，兩則訊息（Chromium 的 `RemoteFrameHost::RouteMessageEvent`、`LocalFrame::PostMessageEvent`）：

- 送的一方照舊先序列化、檢查 transfer list；對遠端 window 記下來源的 window 和它當下的 origin，排一個 task，在那個 task 裡送出 `RouteMessageEvent { source: Option<LocalFrameToken>, source_origin, target: RemoteFrameToken, target_origin, message }`（從送的那個 local root 的通道；來源的 frame 那時已經不在的話 `source` 是沒有）。
- Browser（UI thread）：核對送的 renderer 真的有 `target` 這個 proxy、來源的 frame 是它的；來源的 origin 是 renderer 在 `postMessage` 被呼叫的當下記下的，Browser 用送的 process 的鎖驗（`site_info::allows_origin`，Chromium 的 `HostsOrigin`），不過是 bad message；來源的 frame 已經不在時照送、`source` 是沒有；來源和目標不在同一個 `BrowsingInstance` 的丟掉；目標是來源的子孫時先把還沒送的大小送給它；`target_origin` 有指定而對方現在的 origin 不合時在這裡就丟掉（不把訊息送進不該看到它的 process），對方的 renderer 再比一次；確保對方的 process 有來源的 proxy；送 `PostMessageEvent { source: Option<RemoteFrameToken>, source_origin, target_origin, message }` 給對方的 local root。
- 收的一方排進那個 window 的 posted message 佇列，`source` 是來源的 `RemoteWindow`。同一對來源和目標的訊息順序不變（同一條通道、Browser 照收到的順序轉）。
- 訊息的內容：V8 的 bytes（`protocol::RelayBuffer`：大的在共用記憶體裡，Browser 解碼時不複製出來，轉給對方時從送的 renderer 的那一塊複製到收的 renderer 的那一塊，一次；第 27 條）；transfer 的 `ArrayBuffer` 的內容跟著訊息複製過去（原本的照舊 detach）；`SharedArrayBuffer` 過不去，訊息帶著「鎖在送出端的 agent cluster」，收的一方是 `messageerror`；`MessagePort` 見下一節。超過通道上限的訊息在送的一方丟 `DataCloneError`。

### 跨 renderer 的 `MessagePort`

Browser 的 IO thread 上一個 port 的 router（`browser::port_router`；實際的訊息和狀態在 `details.md` 的「第 5a 段的設計」「第 5b 段的設計」，草案在「port router」）：

- 兩端都在同一個 renderer 的 pipe 照舊（共用記憶體，不經過 Browser）。
- port 第一次離開它的 process 時（放在送給遠端 window 或另一個 port 的訊息的 transfer list）：renderer 抽兩個 128-bit 的 port id（第 21 條），告訴 Browser 走的那一端在路上、留下的那一端歸它（`ExportPort`）；留下的那一端從此經過 router 送（`PostPortMessage`）。帶著 port 的訊息是 Browser 自己送到某個 renderer 的，送出的當下 port 就歸那個 renderer，不用它再認領。
- router 記每個 port id 現在在哪個 renderer（或正在路上、誰可以帶它）、還沒送到的訊息、另一端是誰。在路上時到的訊息排在 router，有上限（每個 port 64 MiB、每個 renderer 256 MiB，超過就關掉那條 pipe；第 22 條）。port 再搬家時只改 router 的記錄，不留一串轉送的代理（Chromium 的 mojo 用 proxy 轉送再收掉，那是因為它沒有中心）；renderer 分三步歸還（`ReleasePort`、`PortReleased`、`PortReleaseDone`），已經到了卻還沒被 script 拿走的訊息還回 router，排在這段期間新來的前面。
- 一端 `close()`、它的 renderer 結束或 crash 時，router 通知另一端。
- renderer 不可信：只能對 Browser 記在它名下的 port 送訊息、歸還、關閉，只能帶正在路上而且是它帶的 port；不合的是壞訊息。
- renderer 這一側是 `renderer::port_bridge`（第 23 條）：跨 process 的 port 在 process 裡還是一條普通的 pipe，另一端由 bridge 拿著，在寫入或訊息到達的那條 thread 上轉換，不經過 main thread。
- **大的內容不經過 Browser 的記憶體**（第 24 到 28 條）：`ipc` 的「通道」（lane）是 Browser 建的共用記憶體，一個 renderer 可寫、另一個唯讀，從建立起只屬於這一對。router 在 port 兩端各有主之後告訴兩邊「這個 port 用哪條通道」；renderer 把經過那個 port 的大內容寫進去，Browser 轉送時只換編號。內容不在對的通道裡時（另一端在路上或剛換 renderer、通道裡沒有空的、window 的 `postMessage`）Browser 複製一次。port 的一端要離開時，router 先叫另一端的 renderer 停用通道、等它回覆（帶序號）才算離開，那之前的訊息交給原來的 renderer：所以一個 renderer 在通道裡讀得到的，都是 port 還算在它手上時送的。協定先用 TLA+ 檢查過（`crates/ipc/tla/Lanes.tla`），安全的論證在 `crates/ipc/soundness.md`（G4、G10、K2）。

### `location`、具名的導覽、`close()`、`focus()`

- **`location.href = …`、`location.replace()`**：`BeginNavigation { frame: Remote(token), initiator }` 已經有；現在只有「父頁面導覽遠端的子 frame」會走到，改成任何遠端 window 都走（`parent`、`top`、兄弟、`opener`、彈出視窗）。Browser 補上「能不能導覽」的檢查（HTML 的 allowed to navigate：sandbox 的旗標、對最上層的導覽），renderer 這一側照舊先擋一次。
- **具名的導覽**：`window.open(url, name)`、`<a target=name>`、`<form target>` 的查找算進遠端 frame 複製過來的名字，找到的是遠端的就照上面導覽它。
- **`close()`**：對遠端的最上層 window，`RouteCloseEvent { target }`；呼叫的 renderer 判斷能不能關（「已決定的事項」第 17 條），Browser 核對目標是最外層的 main frame、送的和它在同一個 `BrowsingInstance` 才關。`closed`：Browser 拿掉 proxy（frame 不在了、分頁關了）時 renderer 把 `RemoteWindow` 標成不在了。
- **`focus()`**：目標是最上層的 window、呼叫的是開它的那一個時，把那個分頁帶到前面（Blink 的 `DOMWindow::focus` 的 `FocusPage`）：別的 process 的經過 `FocusPage { target }`，Browser 核對目標是最外層的 main frame、送的和它在同一個 `BrowsingInstance`；同一個 process 的經過 `RequestFocus`（兩種模式才一致）。換 focused frame 屬於 `I2`：對子 frame 的 `focus()` 不做事（「已決定的事項」第 8 條）。`opener = null` 用 `DidChangeOpener` 告訴 Browser，Browser 用 `UpdateOpener` 告訴其他有它的 proxy 的 renderer。

### `load` 的接力

照 Chromium 把「這個 frame 正在載入」複製到它的 proxy（`RemoteFrame::DidStartLoading`、`DidStopLoading`、`DispatchLoadEventForFrameOwner`）：

- Browser 在一個 frame 開始導覽、載入完（`DidFinishLoad`）、導覽被取消或丟掉、crash、被拿掉時，告訴**父 frame 所在的 renderer**：`RemoteFrameLoading { remote, loading }`（每次處理完 renderer 的訊息或導覽的一步之後，比對「上次告訴它的」和現在的，不一樣才送；換成遠端的那一刻 renderer 自己先當成正在載入，Browser 接著說實際的）；它的文件 `load` 之後，先叫父 frame 的 renderer「在 owner 上觸發 `load`」（`DispatchLoadEventForFrameOwner`），再說它不載入了。
- renderer：`children_loading` 把文件的 iframe 裡遠端的子 frame 的這個旗標也算進去，所以父頁面的 `load` 等它；旗標變成「沒在載入」時父文件重新檢查能不能完成。只看直接的子 frame，和 machopo 對同一個 process 的子 frame 一樣：local A → 遠端 B → 遠端 C 時，B 在它的 process 等 C（C 是它直接的子 frame），B 的 `DidFinishLoad` 在那之後，A 等 B，所以 A 還是等到 C。Blink 是每個文件自己走遍所有子孫（`AllDescendantsAreComplete`），所以它要把狀態送給每個有 proxy 的 renderer；machopo 一層等一層，只有父 frame 的 renderer 要知道。差別只在「B 載入完之後 C 又開始導覽、而 A 還沒完成」：Blink 的 A 會等 C，machopo 不等，同一個 process 的三層也是這樣。
- 沒有逾時：和同一個 process 的子 frame 一樣，等到它載入完、失敗（錯誤頁也是一次載入完）、crash 或被拿掉。這些都由 Browser 的事件結束等待，不靠計時。
- `DidFinishLoad` 現在不檢查是哪個 frame 送的，順便補上。headless 的過渡等待（`has_pending_subframe_loads`）拿掉。

### 測試

- `dom_js`：遠端 window 的成員表（允許的、`SecurityError` 的、`then` 這類回 `undefined` 的）；`length`、`frames[i]`、具名查找算進遠端的；local 和 remote 互換時 WindowProxy 是同一個物件；`RemoteWindow` 不在了之後 `closed`。
- `browser`（`site_per_process` 的 harness，in-process 和 multi-process 兩種）：proxy 的鏡像（A 嵌 B、C：B 的 process 有 C 的 proxy；巢狀 A→B→A；新的子 frame；frame 拿掉）；`RouteMessageEvent` 的核對（沒有的 proxy、別人的 frame、`target_origin` 不合時不送）、來源 proxy 按需補；`load` 的接力（慢的子 frame、取消、crash、拿掉）；opener 的鏈；port router（搬家、路上的訊息、關閉、crash）。
- `shell`（整條路，multi-process）：父子互傳訊息來回、`event.source`、`event.origin`；彈出視窗導覽到別的網站之後和 opener 互傳；`MessageChannel` 跨 process；頁面的 `load` 等跨網站的 iframe。
- `ipc`：通道的整合測試、fuzzer（多一個我們的讀者和一條通道）、Miri、TLA+ 的模型；Browser 處理 renderer 訊息的 fuzz 照跑。
- WPT：`webmessaging/`、`html/browsers/windows/`、`html/browsers/origin/cross-origin-objects/`、`html/browsers/the-windowproxy-exotic-object/`、COOP 的 `popup-*-with-cross-origin` 在 `--site-per-process` 下跑（WPT 的跨網站 host 是 `not-web-platform.test`；`www1.web-platform.test` 是同網站、同一個 process）。`test.py wpt --site-per-process`，只在本機跑、結果記在 `progress.md`（「已決定的事項」第 9 條）。
- mutation test：每一段的核對（proxy 的歸屬、origin、`target_origin`、能不能導覽、能不能關）、鏡像的建和拆、router 的狀態、`load` 的旗標。

### 分階段

照下面的順序做完，全部在 `0147` 這個 branch 上（中途 rebase 過一次 `main`，沒有分段 merge）。各段的細分和日期在 `progress.md`：

1. **遠端 window 和 proxy 的鏡像**：fork 的綁定和 release；`dom::RemoteWindow`；遠端的 WindowProxy（成員表、身分在互換時保留）；Browser 的 proxy 補成整棵樹的鏡像；`contentWindow`、`parent`、`top`、`frames[i]`、`length`、具名、`closed`。動作（`postMessage` 等）還不通。
2. **`load` 的接力**：`RemoteFrameLoading`、父頁面的 `load` 等遠端的子 frame、`<iframe onload>`；拿掉 headless 的過渡等待。放在前面是因為之後每一段的測試都要等跨網站的 iframe 載入完。
3. **`postMessage` 和導覽**：`RouteMessageEvent`、`PostMessageEvent`、來源 proxy 按需補、`ArrayBuffer`、`SharedArrayBuffer` 的 `messageerror`；遠端的 `location`、具名的導覽、Browser 的「能不能導覽」。
4. **跨網站彈出視窗的 `opener`**：Browser 記 opener、main frame 的 proxy、opener 的鏈、`opener = null`、`close()`、`closed`、`focus()` 的請求。
5. **跨 renderer 的 `MessagePort`**：5a 是 port router（匯出、搬家、關閉和 crash），內容由 Browser 複製；5b 是 `ipc` 的通道，Linux、macOS、Windows 各一個 commit（第 20、24 條；原本的 5c 併進 5b，第 27 條）。
6. **收尾**：`test.py wpt --site-per-process`、它找到的一個問題、多兩個 WPT 目錄、文件、限制。

## 缺點

- **規模 L**：動到 `dom`、`dom_api`、`dom_js`、`bindings`、`renderer`、`protocol`、`browser`、`shell`，再加上 rusty_v8 的 fork（新的 release）。
- **proxy 變多**：整棵樹的鏡像是「frame 數 × process 數」個 proxy 和同樣多的建立、刪除訊息；一般頁面是個位數的 process，可以接受，廣告很多的頁面會多。
- **`postMessage` 多繞一圈**：跨 process 的訊息經過 Browser 的 UI thread，比同一個 process 多兩次 IPC；`MessagePort` 經過 IO thread，多一次。高頻率的 `postMessage`（遊戲、編輯器和它的 iframe）會比現在在同一個 process 時慢。
- **`dom` 裡「window」分成兩種**：拿 window 的地方（`source`、`opener`、`parent`…）都要處理遠端的那一種，漏了就是把遠端的當成沒有。
- **port router 是新的一塊有狀態的程式**，在 Browser 的 IO thread 上面對不可信的 renderer：搬家和 crash 的順序容易錯。通道的協定有 TLA+ 的模型，router 的程式本身只有單元測試和 mutation test，沒有 fuzz（`docs/test-gaps.md`）。
- **`ipc` 多了一種共用記憶體**（兩個 renderer 之間的通道）：`ipc` 是能寫 `unsafe` 的兩個 crate 之一，「一塊記憶體只屬於一對 renderer」多了一整組要守的性質和每個平台各一條 kernel 的假設。
- **和 `I1`、`I2` 同時改 `protocol`、`browser`、`renderer`**：每一段 merge 前都要 rebase。

## 理由和其他做法

`details.md` 有完整的比較。

- **不做**：`--site-per-process` 下跨網站的 iframe 和頁面互相看不到，`postMessage` 的嵌入元件（付款、登入、影片播放器、留言）全部壞掉，`T1` 沒辦法把它變成預設；預設模式下跨網站的 OAuth 彈出視窗照舊不通。
- **遠端 window 用一個假的 realm 或普通的物件**：不用改 fork，但前者每個遠端 window 多一個完整的 context 和一份空的 DOM，後者保不住 WindowProxy 的身分（「已決定的事項」第 2 條）。
- **renderer 之間直接連**（mojo 的做法）：小訊息快一次 IPC，但 machopo 的 `ipc` 沒有 renderer 對 renderer 的通道，要多一種可以附的 handle、「對方不可信」的 renderer 端點和 port 轉手的代理協定，而共用記憶體只有 Browser 建，大的內容沒有贏；Browser 當中間人，所有的核對都在一個可信的地方（「已決定的事項」第 4、5 條）。

## 先例

- **Chromium**：`RenderFrameProxyHost`（Browser）和 `blink::RemoteFrame`、`RemoteDOMWindow`、`RemoteWindowProxy`（renderer）。一棵 frame tree 的每個節點在樹裡每個 `SiteInstanceGroup` 都有 proxy；`CreateOpenerProxies` 補 opener 的鏈；`RemoteFrameHost::RouteMessageEvent` 經過 Browser 轉 `postMessage`，核對來源、補來源的 proxy；`RemoteWindowProxy` 用 `v8::Context::NewRemoteContext`，local 和 remote 互換時沿用 global proxy；`RemoteFrame::DidStartLoading`、`DidStopLoading`、`DispatchLoadEventForFrameOwner` 接力 `load`；`MessagePort` 是 mojo 的 message pipe，在 process 之間直接走（mojo 的 ports 層處理搬家）。
- **HTML**：cross-origin 物件（`Window`、`Location`）的成員表和 `IsPlatformObjectSameOrigin`；WindowProxy 的身分跟著 browsing context，不跟著文件；window post message steps；「allowed to navigate」；dedicated 的 message port 的 transfer。
- **Firefox（Fission）**：`BrowsingContext` 在每個 content process 同步一份，`WindowProxy` 用 remote object proxy；`postMessage` 經過 parent process（`WindowGlobalParent`）。

## 已決定的事項

草稿列的九條，2026-12-01 逐條確認。每條的比較在 `details.md` 的「待決定事項的比較」。

1. **一份 RFC，分六段，每段各自 merge**（A，2026-12-01）：照「目標」和「不在範圍內」，路線圖 `S1` 的全部（遠端 window、`postMessage`、遠端的 `location`／`close()`／`focus()`、`load` 接力、彈出視窗的 opener、跨 renderer 的 `MessagePort`）在這一份；`<iframe loading="lazy">` 移出去另開（machopo 現在沒有 iframe 的 lazy loading，它要的是 viewport 的交集，和跨 process 的 script 無關）。代理、proxy 的範圍和 Browser 的路由是同一套底座，設計只定一次；每段做完就 merge，branch 不會活太久。不選拆成兩份（B：遠端 window、`postMessage`、`load` 一份，opener 和 `MessagePort` 一份）：proxy 的範圍在第一份就要為 opener 的鏈留位置，設計還是一起定，只是文件分兩份。
2. **遠端 window 用 V8 的 remote context**（A，2026-12-01）：`v8::Context::NewRemoteContext` 給遠端 window 的 global proxy，`FunctionTemplate::NewRemoteInstance` 給它的 `Location`；每次存取都不過 access check、落到現有的跨源 interceptor（`cross_origin.rs`），成員表不重寫。frame 從 local 換成 remote 時把原本的 proxy 交給 remote context，換回來時用它建新的 context：WindowProxy 的身分跟著 frame，不跟著 process（HTML 要求的，Blink 的 `RemoteWindowProxy` 也是這樣）。rusty_v8 的 fork 綁這兩個 API（約 50 行），發新的 release。動手前驗證過（`details.md` 的「remote context 的驗證」）：local → remote → local → remote 來回都是同一個物件。不選每個遠端 window 一個假的 realm（B：不改 fork，但每個多一個 context 和一份空的 DOM，「不在這裡的 window」有一份真的 `Window`，security token 弄錯就變成可以存取），也不選普通的物件加 interceptor（C：最輕，但互換時身分保不住，`instanceof`、`toString` 這類行為都要自己補）。
3. **proxy 照 Chromium 的規則建**（A，2026-12-01）：樹裡的鏡像（一棵 frame tree 的每個 frame 在樹裡每個有 frame 的 process 都有代表；新的 process 加入時補齊整棵樹，新的子 frame 在其他每個 process 補一個：`CreateProxiesForSiteInstance`、`CreateProxiesForChildFrame`）；opener 的鏈（彈出視窗或開它的頁面換 process 時，新的 process 補上對方整棵樹，舊的 process 裡它自己換成 main frame 的 proxy：`CreateOpenerProxies`）；訊息的來源按需補（`RouteMessageEvent`）；只在同一個 `BrowsingInstance` 裡。`window.length`、`frames[i]`、具名查找是同步的成員，renderer 回答時不能問 Browser，所以每個 process 要先有整棵樹的形狀和名字。代價是 proxy 的個數（frame 數 × process 數）和每次加、拿掉 frame 多送的訊息。不選只補祖先和兄弟、其他按需（B）：兩層以上的巢狀不夠，同步的成員又不能按需補，`length` 在不同 process 會不一樣。
4. **`postMessage` 經過 Browser 的 UI thread，來源的 origin 由 renderer 帶、Browser 驗**（B，2026-12-01，Chromium 的做法）：renderer 在 `postMessage` 被呼叫的當下記下來源的 origin，排一個 task 再送 `RouteMessageEvent`（Blink 的 `RemoteDOMWindow::SchedulePostMessage`：和同 process 時「訊息在之後的 task 才送達」一致）；Browser 用送的 process 的鎖驗那個 origin（`site_info::allows_origin`，Chromium 的 `ChildProcessSecurityPolicy::HostsOrigin`），不過是 bad message；`target_origin` Browser 比一次（用目標最後 commit 的 origin，不合就靜靜丟掉）、目標的 renderer 再比一次；其他的核對照 Chromium 的 `RenderFrameProxyHost::RouteMessageEvent`（`details.md` 的「Chromium 的對應」）。不選由 Browser 照來源的 frame 填 origin（A，原本的看法）：訊息的 origin 屬於「呼叫的那份文件當時」，Browser 只知道 frame、不知道是它的哪一份文件，同一個 process 裡跨 origin 的導覽時舊文件在 `pagehide` 送的訊息可能被填成新文件的 origin，來源的 frame 已經拿掉的只能丟掉（Chrome 照送）；而對被攻破的 renderer，A 擋住的和 B 實際上一樣（process 裡有那個 origin 的 frame 它就能以它的身分送）。不選走 IO thread（C）：frame tree 在 UI thread，IO thread 要另外有一份、還要和 commit 對齊。
5. **跨 renderer 的 `MessagePort` 走 Browser 的 IO thread 上的 port router**（A，2026-12-01，刻意和 Chromium 不同）：port 第一次離開 process 時登記成 Browser 給的 port id，之後那一端的訊息送到 IO thread、router 查表轉給另一端所在的 renderer；兩端都在同一個 process 的 pipe 不經過 router；再轉手只改表裡的一格，途中到的訊息在 router 裡排著（`details.md` 的「port router」）。renderer 只和 Browser 說話：`ipc` 的平台層、「只有 Browser 附 handle」的規則和它的論證都不動，renderer 不用解另一個 renderer 的 bytes。代價是每則跨 process 的訊息兩次 IPC（延遲在 macOS 和 Linux 上量過，見 `progress.md` 的「port router 的延遲」：小訊息單程多幾 µs，大訊息看 Browser 怎麼搬內容）、router 是新的狀態機（模型測試或 fuzz 守）、佇列要有上限。不選 renderer 之間直連（B，Chromium 的 mojo message pipe）：要 `ipc` 多一種可以附的 handle（通道的一端，三個平台）、renderer 這一側「對方不可信」的端點、port 轉手的代理協定；machopo 的共用記憶體只有 Browser 建，直連的通道上大的內容只能放在訊息裡複製或繞回 Browser，所以只有小訊息快一次 IPC（Chromium 在 Windows 上帶 OS handle 的訊息也還是經過 Browser）。不選這份不做（C）：用 `MessageChannel` 的嵌入元件在 `--site-per-process` 下壞掉。之後量到延遲是瓶頸再往 B 走：port id 和訊息的格式那時換掉，renderer 這一側「port 可以在別的 process」的改動留得住。
6. **`load` 照 Chromium 把「正在載入」複製到 proxy，沒有逾時**（A，2026-12-01）：Browser 在一個 frame 開始和結束載入時告訴父 frame 的 renderer（Chromium 告訴每個有它的 proxy 的 renderer、文件看所有子孫；machopo 的文件只看直接的子 frame、一層等一層，同 process 的子 frame 本來就是這樣，所以只有父 frame 的 renderer 要知道，「`load` 的接力」那一節；2026-12-01 確認維持這樣：只把遠端的改成看所有子孫，兩種模式反而不一致，要照 Blink 就連同 process 的一起改，那是另一件事，差別記在 `docs/limitations.md`）；`<iframe>` 的 `load` 由 Browser 在子 frame 的文件 `load` 之後叫父 frame 的 renderer 觸發（對過 Blink 的 `RemoteFrame::DidStartLoading`、`DidStopLoading`、`DispatchLoadEventForFrameOwner` 和 `Document::ShouldComplete`，`details.md` 第 6 條）。等待由 Browser 已經在處理的事件結束（載入完、失敗後的錯誤頁、導覽被取消、crash、frame 被拿掉、process 不在了），每一種都要有測試：漏一種父頁面的 `load` 就不來。headless 的過渡等待拿掉。不選只觸發 `<iframe onload>`、父頁面不等（B）：`window.onload` 會在跨網站的 iframe 載入完之前觸發，flag 開和關時順序不同，過渡等待也拿不掉。不加逾時：同一個 process 的子 frame 也是等到載入完為止，加了會讓慢的 iframe 在兩種模式下行為不同。
7. **全部放在 `--site-per-process` 後面，到 `T1` 才是預設；第 4 段結束時重看彈出視窗的 opener**（A，2026-12-01）：照路線圖的決定（[RFC 0135](../0135-oopif-roadmap/README.md) 的「已決定的事項」第 4 條）。預設模式照舊：跨網站的彈出視窗換 process 之後沒有 `opener`。每天的 CI 靠 `browser` 和 `shell` 自己開 flag 的整合測試守；WPT 只在本機用 flag 跑（第 9 條）。這一條實際上只影響第 4 段：預設模式沒有跨 process 的 iframe，會碰到這份的只有彈出視窗跨網站的導覽。所以 opener 那部分寫成不依賴跨 process iframe 的機制，第 4 段結束、有兩種模式下的測試結果時，再問一次要不要在預設模式提早打開（B：OAuth 的彈出視窗提早修好、每天 CI 的 WPT 跑得到這條路，代價是 main frame 的 proxy、opener 的鏈和 `postMessage` 的路由在預設模式沒有 flag 擋著，而且要改路線圖的決定）。現在不選 B：還沒看到實作和測試結果。
8. **`focus()`：這份做請求的路由和「把視窗帶到前面」，focused frame 留給 `I2`**（A，2026-12-01）：Blink 的 `DOMWindow::focus` 做兩件事：目標是最上層的 window、呼叫的是它的 opener 時把視窗帶到前面（`FocusPage`）；之後一律換 focused frame（目標在別的 process 時 `DidFocusFrame` 到 Browser，Browser 把它設成那棵樹的 focused frame，目標不是 active 的或不在同一個 `BrowsingInstance` 時不理）。這份做：遠端 window 的 `focus()` 送 `RouteFocus`、Browser 照上面核對、第一件事（同一個 process 的情況一起補）。`I2` 做：跨 process 的 focused frame（`iframe.contentWindow.focus()` 之後哪個 frame 收鍵盤、`focus`／`blur` 事件、`document.activeElement`）；它落地之前對子 frame 的 `RouteFocus` 核對完不做事，記成限制。`blur()` 不做事（Blink 也是）。兩邊改的地方不重疊：這份動訊息和分頁的啟用，`I2` 動 Browser 的 focused frame。不選這份只送請求、Browser 什麼都不做（B）：opener 呼叫 `w.focus()` 把彈出視窗帶到前面和鍵盤的 focus 無關，卻要等 `I2`。不選這份把 focused frame 也做完（C）：和 `I2` 重疊。
9. **WPT 在 `--site-per-process` 下只在本機跑，結果記在 `progress.md`**（A，2026-12-01）：`test.py wpt` 加 `--site-per-process`（照 `--single-process` 的寫法：一個環境變數，wptrunner 的 product 看到就加上參數）。每段做完用它跑相關的目錄，和預設模式的結果比；差異逐個看，這份該修的修，屬於 `I1`、`I2`、`T1` 的記在 `progress.md`。不另外記一套預期，`.ini` 還是預設模式的。WPT 裡真的分到不同 process 的只有用 `not-web-platform.test` 的測試（相關目錄裡 15 個檔案），所以跨 process 的路主要靠自己的整合測試守，WPT 看的是「開了 flag 之後原本會過的沒有壞」。不選現在就記 flag 下的預期、CI 也跑（B）：`I1`、`I2` 還沒做完，flag 下有一批和這份無關的失敗要先標成預期失敗；那是路線圖分給 `T1` 的工作。不選不跑 WPT（C）：路線圖給這份的驗收沒有依據。

第 1 段開始前定的：

10. **遠端 frame 的樹放進 `dom`，做成 GC 物件**（A，2026-12-01）：`dom::RemoteWindow`（token、parent、照順序的子 window、名字、`closed`、它的 proxy），iframe 的遠端位置（現在是一個 `bool`）和 local root 的遠端 parent 指向它；`DomWindow`（local 或 remote，Blink 的 `DOMWindow`、`LocalDOMWindow`、`RemoteDOMWindow`）是回傳 window 的成員的型別。`dom_api` 一處算完 `length`、`frames[i]`、`parent`、`top`、具名查找，和 engine 無關：現有的 Window 成員都在那裡，`dom_wasm` 之後直接用；這些成員是跨源存取的邊界，不寫兩份。`dom_js` 的 `RemoteFrame` 改成拿著那個物件、不再自己記 parent，拓樸不多一份。不選留在 `dom_js` 的表、`dom_api` 經過 host 問（B）：同一個成員的 local 和 remote 兩半分在兩個 crate，`cx` 的 closure 裡的讀取要改寫，另一個 engine 要再寫一遍。不選現在就把整棵 frame 樹搬進 `dom`（C）：它的形狀要等 `dom_wasm` 的 iframe 怎麼做定了才知道，排成路線圖的 `E2`。
11. **fork 的綁定測過就 push、發 release**（2026-12-01）：`Context::new_remote`、`FunctionTemplate::new_remote_instance`，fork 的 `061f216` 和 `6914da8`（第 12 條），tag `machopo-v152.2.0-34`（`-33` 被它取代，沒有用到）；release 出來之前用本機編的 V8（`RUSTY_V8_ARCHIVE`）。第 1 段切成 1a（fork 和 `bindings` 的測試）、1b（renderer 這一側）、1c（Browser 的鏡像和整合測試）。
12. **沿用的 proxy 接的舊 window，在 fork 的 glue 裡清掉**（B，2026-12-01）：`bindings::wrap` 只接「還沒接任何東西」的 wrapper（`crates/bindings/soundness.md` 的 I14：`unwrap` 用 tag 認型別，靠的是這一條）。proxy 交給一般的 context 時 V8 會重設它，交給 remote context 時不會（實測：還接著舊的 `Window`），所以 `RemoteWindow` 接不上去。`Context::new_remote` 的 glue 在拿到既有的 proxy 時把它接的清掉（`v8::Object::Wrap` 一個 null，Blink 的 `V8DOMWrapper::ClearNativeInfo` 是同一個動作），兩條路交回來的 proxy 都是空的；Rust 這一側的規則和論證不動，沒有新的 `unsafe`。不選在 `bindings` 開一個可以覆寫的入口（A，Blink 的結構：`SetNativeInfo` 直接覆寫，Blink 沒有「先要是空的」這條規則）：I14 要改成有例外。Blink 把 window 同時寫在 proxy 和它的 hidden prototype 上（`SetNativeInfoForGlobal`），machopo 只寫 proxy，目前沒有碰到需要後者的情況。

第 3 段開始前定的（3a 是 `postMessage`，3b 是導覽）：

13. **帶著 `MessagePort` 的訊息在 port router 之前：訊息照送，port 在對面是死的**（A，2026-12-01）：跨 process 的 `postMessage(msg, origin, [port])` 的 `message` 事件照常到，`event.ports` 裡有 port，但它接不到東西、送出去的也沒有人收，送的一方留下的那一端也沒有對象；第 5 段把它接起來，訊息的路不用重做。記成限制。不選整則丟掉（B：資料也收不到）和丟 `DataCloneError`（C：Chrome 不會在這裡丟例外）。
14. **跨 process 的訊息的內容搬過去，3a 先由 Browser 複製；專用 region 留到第 5 段**（2026-12-01）：transfer 的 `ArrayBuffer` 的內容跟著訊息過去、對方建新的、送的一方照規範 detach（不選不支援 transfer、改成複製而不 detach：頁面看 `byteLength === 0` 確認送出的會壞）。structured clone 的位元組本身大的時候走同一條路。3a 的搬法是現有的大資料路徑：放進 Browser 給送的一方的 region，Browser 的 UI thread 再放進給收的一方的（`progress.md` 的「port router 的延遲」的「複製兩次、一次」：1 MiB 單程多幾十 µs，Browser 每 MiB 花 25～56 µs）。訊息分成 Browser 要核對的（來源、目標、origin）和一整塊它不看的內容，之後換搬法只動後者。**方向（幾乎定了，第 5 段開始前確認）**：第 5 段是 router 加專用 region（Browser 建一塊只給那一對 renderer 的 region，不碰內容），做好之後 window 的 `postMessage` 也換過去；頁面看到的行為不變。那時要定的：兩個互不信任的 renderer map 同一塊（收的一方先複製出來再解析）、`ipc` 的「region 只屬於一條通道」怎麼改寫、配額和 crash 時的回收、三個平台的實作。不選現在就做專用 region：它動 `ipc` 的不變式，值得在自己的階段設計一次，而 3a 寫的（內容怎麼取出、detach、重建、核對、測試）換搬法時都留得住。
15. **「能不能導覽別的 frame」照 Chromium：sandbox 在 renderer 查，Browser 查別的**（A，2026-12-01）：renderer 的 `sandbox_allows_navigation` 改成能用在遠端的 window 上（每個 renderer 有整棵樹的形狀，目標在不在自己底下、是不是最上層它算得出來；Blink 的 `Frame::CanNavigate` 用複製到 proxy 的 flag）。Browser 收到導覽遠端 frame 的請求時查 `RenderFrameProxyHost::OpenURL` 查的：網址、目標的文件還是 active 的、送的人和目標在同一個 `BrowsingInstance`、發起的 frame 是送的 process 的、sandbox 禁止表單時不准送表單（2026-12-01 讀了那個函式的前半；它之後呼叫的沒有讀，不能斷定 Chromium 的 Browser 完全不查 sandbox）。不選 Browser 再查一次 sandbox（B）：規則變成兩份，而 `allow-top-navigation-by-user-activation` 要的使用者操作是 renderer 回報的，被攻破的 renderer 可以謊報，那一項擋不住；記在「之後的可能」。
16. **跨分頁的 proxy：處理訊息時把同一個 `BrowsingInstance` 的其他分頁借進來**（A，2026-12-01）：彈出視窗（或開它的頁面）換 process 時，新的 process 要先有對方那棵樹的 proxy（`CreateLocalRoot` 帶 opener 的 proxy token），舊的 process 要留下它 main frame 的 proxy；兩棵樹在不同的 `WebContents`。Chromium 的 `FrameTreeNode` 記著 opener 的指標，`CreateOpenerProxies` 沿著它走進別的 `WebContents` 的樹，在 commit 之前同步建好。選：shell 呼叫 `WebContents` 的入口時把相關的分頁的可變借用傳進去，直接在對方的樹上建（同步，順序和 Chromium 一樣，樹的狀態只有一份，擁有權不變；`create_window_tab` 收 `opener: &WebContents` 是先例）。不選排隊給 shell 轉交（像 `take_initiated_elsewhere`：不同步，`CreateLocalRoot` 要 proxy token 時還沒建，commit 得拆成兩步）；不選把 frame tree 搬到同一個 `BrowsingInstance` 共用的擁有者（最大的重構，而且不是 Chromium 的形狀：Chromium 的樹是各自的 `WebContents` 擁有，跨分頁靠裸指標；要跨分頁碰樹的事都發生在 Browser 處理一個訊息或導覽的一步時，借用就夠）。跨樹的邏輯寫成對 `FrameTree` 操作的函式，不綁在「`WebContents` 借到另一個」上：樹和分頁不再一對一時（back-forward cache、prerender、fenced frame）擁有權要重新設計，到那時這些邏輯原樣搬。
17. **`close()` 照 Chromium：呼叫的 renderer 判斷，Browser 只核對 main frame 和同一個 `BrowsingInstance`**（A，2026-12-01）：對照 `DOMWindow::Close` 和 `RenderFrameProxyHost::RouteCloseEvent`：renderer 查目標是最外層的 main frame、呼叫的文件可以導覽它、「script 可以關的」（頁面是 script 開的，或 session history 只有一筆；否則在呼叫的頁面印警告），通過就當下把 window 標成 closing（`w.close(); w.closed` 立刻是 `true`）；Browser 查目標是最外層的 main frame（不是就是壞訊息）、送的和目標在同一個 `BrowsingInstance`（不是就不理），然後跑 unload、關掉。所以「是不是 script 開的」和 history 的長度要複製給有它 main frame 的 proxy 的 process。不選只在 Browser 判斷（`closed` 沒辦法同步正確，警告印不到呼叫的頁面）；不選兩邊都判斷（history 的長度在路上變了時 renderer 標了 closing 而 Browser 拒絕，`closed` 卡在 `true`；多擋的只是關掉同一個 `BrowsingInstance` 裡的分頁）。被攻破的 renderer 關得掉同一個 `BrowsingInstance` 裡不該由 script 關的分頁（Chromium 也是），記成限制。這份草稿原本寫 Browser 核對「script 可以關的」，是寫錯的。
18. **訊息來源的 proxy 按需補，在第 4 段做；補來源的整棵樹和它的 opener 鏈**（A，2026-12-01）：彈出視窗對開它的頁面裡的跨網站 iframe `postMessage` 時，那個 iframe 的 process 不在 opener 鏈上、沒有彈出視窗的 proxy，`event.source` 會是 `null`、回覆不了。Chromium 的 `RouteMessageEvent` 在來源和目標是不同的 frame tree 時，轉送前在目標的 process 補來源的 frame 的 proxy 和它的 opener 鏈（同一棵樹裡不會缺，所以只在跨樹時做）。選現在做：它是「補 opener 鏈」的函式多一個呼叫點。補的範圍是來源的整棵樹加 opener 鏈（和換 process 時補的一樣，照第 3 條的鏡像規則：不留只有一個 frame、沒有它的 parent 的半棵樹；Chromium 只補來源的 frame 和 opener 鏈）。不選記成限制（嵌入的元件和彈出視窗互傳訊息的流程會壞，之後補是同一份工）。
19. **彈出視窗的 opener 在預設模式也打開**（2026-12-01，第 7 條留到第 4 段結束的問題）：main frame 在同一個 `BrowsingInstance` 裡換 renderer 時保留關係（opener 鏈的 proxy、離開的 renderer 留 proxy、其他 renderer 的 proxy 留著），不再要求 `--site-per-process`。預設模式沒有跨 process 的 iframe，走到的只有彈出視窗（或開它的頁面）跨網站這條路；`postMessage`、導覽、`close()`、`focus()`、`opener = null`、用名字找都是同一套。選打開：OAuth 這類「開視窗、登入、傳回來」的流程在預設模式就通，不必等 `T1`；當成獨立的一步，先看測試再決定留不留。結果：`cargo test --workspace` 沒有測試因此失敗，彈出視窗的 11 個端到端情境在預設模式都過，預設模式的 WPT（`html/browsers`、`html/cross-origin-opener-policy`、`webmessaging`、`the-iframe-element`，2648 項）沒有退步、17 個測試的預期結果變好（細節在 `progress.md`）。不選留到 `T1`（那時才第一次讓每天的 WPT 走到這條路，問題會和 `T1` 的混在一起）。預設模式下跨網站的 `<iframe>` 呼叫 `window.open` 照舊走隔離的路（「不在範圍內」）。
20. **第 5 段分三小段：先 router、再專用 region、最後 window 的 `postMessage` 換過去**（A，2026-12-01，開始前的確認：方向照第 5、14 條）：5a 是 router 的狀態機（匯出、認領、搬家、關閉、crash），內容先用現有的搬法（Browser 從一邊的 region 複製到另一邊，一次）；5b 是專用 region（改 `ipc` 和它的 soundness）；5c 是 window 的 `postMessage` 也換到專用 region。5a 做完 `MessageChannel` 跨 process 就能用；router 的正確性（順序、搬家途中的訊息、crash）和 `ipc` 的記憶體安全是兩種風險，分開做、分開驗證，5a 的狀態機和測試在 5b 不用改。代價是 5a 到 5b 之間大訊息由 IO thread 複製（1 MiB 約 25 µs，期間其他通道在等），內容的搬法寫兩次。不選一次到位（一段裡同時有新的狀態機和 `ipc` 不變式的改動）；不選只做 router、專用 region 另開（第 14 條的方向沒做完）。5b 要改三個平台的 `ipc`，開發機是 Linux：macOS 和 Windows 的部分要靠 CI 或另一台機器，5b 開始前再談。
21. **port id 由 renderer 產生**（A，2026-12-01，改掉草案的「Browser 給」）：renderer 匯出時抽隨機的 128-bit（要走的一端、留下的一端各一個），跟著匯出的訊息送給 Browser；Browser 登記時 id 已經在表裡就是壞訊息。不用來回：`postMessage(msg, [port])` 是同步的呼叫，不必等 Browser 回 id，匯出和第一則訊息連著送。權限不靠 id 本身，靠 Browser 表裡的記錄（這個 id 歸哪個 renderer、誰被告知過它）：renderer 只能對歸它的 id 送訊息、搬家、關閉，只能認領 Browser 轉交給它的；多出來的攻擊面只有「送一個已經存在的 id」，被重複的檢查擋掉。mojo 的 port name 也是建立的 process 自己抽的（憑對 mojo 的了解，沒有重新對照原始碼）。不選 Browser 產生、要用時才要（第一次轉手多一次來回，同步的 `postMessage` 要等或把訊息先扣著）；不選預先發一批（多一套補貨的協定，用完時還是退回前兩種）。
22. **router 裡排著的訊息有兩層上限，超過時關掉那條 pipe**（A，2026-12-01）：訊息只在 port 在路上時（匯出了、還沒被認領）排在 Browser；有主的直接轉給那個 renderer，堆在它自己的記憶體裡，和同 process 時一樣。上限是每個 port 排著的總大小，和每個 renderer 送出、還排在 router 裡的總量（不然開很多 port 就繞過去）；數字實作時定，寬到正常的頁面碰不到。超過時 router 把兩端都標成關閉、排著的丟掉，另一端收到「對方關了」，送的 renderer 的 console 有一則警告；不處罰 renderer。這是 router 自己的問題（mojo 沒有中心，路上的訊息排在各個 renderer），沒有可以照抄的做法。不選當成壞訊息結束送的 renderer（對方慢的時候大量送訊息的正常頁面會被結束）；不選不讀送的一方的通道（一個 renderer 只有一條控制通道，導覽和輸入的回應一起卡住）；路上的訊息留在送的 renderer（暫停、恢復的協定）比較完整，留到量到問題再加，不影響這裡的協定。5b 之後大的內容在 region 裡，router 排的只剩描述。
23. **renderer 這一側的橋不綁在 main thread，worker 拿著的 port 一起支援**（A，2026-12-01）：跨 process 的 port 在 renderer 裡還是一條普通的 pipe，另一端由一個橋拿著（把 pipe 裡的訊息送給 Browser、把 Browser 來的放進 pipe）。橋在 renderer 的 IO 那一側，任何 thread 往 pipe 放訊息都叫醒它，訊息裡帶的 port 由橋在轉送時匯出：port 在 thread 之間轉手還是原本的 pipe 操作，worker 不用另外寫，它的訊息不經過 main thread（main thread 忙的時候不受影響，和 Chrome 一樣）。不選橋在 main thread、只做頁面的 port（worker 的通訊被 main thread 卡住，之後搬到 IO 側等於重寫）；不選不支援 worker（把通訊交給 worker 的元件會壞）。和 Browser 同一個 process 的 renderer（用 channel 的那種）橋放哪裡，開工時讀了程式再定。
24. **專用 region 三個平台接續做，一個平台做好 commit、push 再換下一個**（2026-12-01）：`ipc` 的核心（region 的歸屬、誰能讀寫、協定）不分平台，和 router、bridge 怎麼用它，連同 Linux 的平台層先做（開發機是 Linux；核心在這裡用 Miri、fuzz 和單元測試驗證）；macOS、Windows 各自在那個平台的機器上補平台層和它的測試。還沒輪到的平台用編譯條件留在 5a 的搬法（Browser 複製：三個平台都對，只是慢），所以每一步結束時三個平台的行為都正確。不選三個平台一起寫、另外兩個靠 CI（`ipc` 的 `unsafe` 沒在本機跑過就進 branch）；不選只做 Linux 或不做（第 14 條的方向沒做完）。Linux 這一步把另外兩個平台要實作什麼、怎麼驗證寫進 `details.md`。
25. **（作廢，見第 26 條）專用 region 屬於送的一方，「誰看過」由 Browser 記**（A，2026-12-01）：延遲的實驗量的是固定的一對 renderer 之間一塊專用的 region，但 router 裡送的一方不知道訊息會到哪個 process（另一端可能還在路上，之後也可能再轉手），所以 region 不能由送的一方照對象選。選：每個 renderer 有一組自己寫的 region（Browser 建的，Browser 不 map）；router 轉送時，收的一方第一次用到某一塊就給它唯讀的 view；一塊被某個 renderer 看過的 region 之後只再給那個 renderer，送到別人時 router 退回 5a 的複製。安全的關鍵（一塊 region 不被兩個不同的收方看到：收的一方可以一直 map 著，之後寫進去的別人的訊息它讀得到）由 Browser 的一張表守，退回複製時行為照樣正確。不選 Browser 告訴每個 port 的擁有者另一端在哪（port 搬家時通知和已經送出的訊息之間有競爭，也把誰和誰在通訊交給 renderer）；不選每則大訊息一塊新的、用完就丟（每則都要建立和 map，成本沒量過）。代價：一個 renderer 同時和很多 process 大量傳大訊息時常退回複製。平台的差異：Linux 的「唯讀」是整個物件的（`F_SEAL_FUTURE_WRITE`），所以是送的一方先 map 成可寫、Browser 封住、才給收的一方；macOS 和 Windows 是每個 handle 自己的權限。
26. **專用 region 從建立起就綁定一對 renderer（一個寫、一個讀），送的一方照 Browser 給的「通道」寫**（2026-12-01，取代第 25 條）：第 25 條的做法有洞：送的一方是先寫、後送，寫的當下 Browser 還不知道這則給誰；讀的一方拿到 mapping 之後可以一直留著（沒有平台能撤銷別的 process 的 mapping），所以送的一方之後寫進同一塊的任何東西（給別人的、給 Browser 的）它都讀得到，Browser 事後改用複製已經來不及。「誰看過」的表守不住（`ipc` 原本的模型就有這一條：一塊 region 只屬於一個對端，對端走了也不給別人）。選：一條「通道」（lane）是一個寫的 renderer 和一個讀的 renderer，region 建立時就屬於一條通道，Browser 把可寫的 handle 給寫的、唯讀的給讀的，沒有第三個 renderer map 它，讀的走了就銷毀。router 知道 port 的另一端在哪個 renderer，告訴寫的一方「這個 port 用通道 L」（不透明的代號）；寫的一方把經過那個 port 的大內容寫進通道 L 的 region。訊息到 router 時，region 的通道和另一端現在的位置一致就只轉編號（Browser 不碰內容），不一致（另一端在路上、剛搬家、寫的一方亂填）就由 Browser 複製一次。沒有通道時（另一端在路上、平台還沒實作、同一個 process 裡的 renderer）一律複製一次：這條保底的路和通道一起做。**port 搬家**：另一端要離開它的 renderer 時，router 先叫寫的一方別再用那條通道，等它回答了才算離開；在那之前送的訊息照規則是「port 還在原本那個 renderer 手上時到的」，交給它、再由它連同沒處理的一起還回來（5a 的歸還）。所以讀的一方看得到的每一則都是寫的一方認為 port 還在它手上時送的（它晚一點轉手就名正言順收到同一則）。每一次通道的指派帶一個序號，回答帶回同一個：TLA+ 的模型（`crates/ipc/tla/Lanes.tla`）找到沒有序號時的錯（讀的一方結束時的通知，它的回答晚到，被當成下一個讀的一方那一輪的）。模型在這台機器上檢查過（兩個讀的、兩塊 region、三則訊息、另一端到達兩次：1079 萬個狀態，七條性質成立；拿掉協定的八個部分各自違反對應的性質）。不選每則大訊息一塊新的 region（量過：每一頁都要 page fault，1 MiB 多約 240 µs，比 Browser 多複製一次的約 15 µs 慢一個量級）；不選只做複製一次（使用者要 router 加專用 region）。window 的 `postMessage` 先只走複製一次，通道先做 port 的。平台：Linux 的唯讀是整個物件的，所以寫的一方先 map、回報，Browser 才封住、交給讀的一方；macOS、Windows 之後各自做（第 24 條）。
27. **原本的 5c 併進 5b：window 的 `postMessage` 走「Browser 複製一次」，不開通道**（2026-12-01，做 5b 時定的，使用者同意過「window 的先只走複製一次」）：訊息的內容改成 Browser 不複製出來的型別之後，UI thread 轉送 window 的訊息和 router 轉 port 的訊息走同一段程式，沒有通道時就是從一塊共用記憶體複製到另一塊，一次（原本兩次）。window 的訊息要用通道的話，送的 renderer 得在送之前知道目標 frame 在哪個 renderer、而且那個答案在訊息到 Browser 時還成立（目標可能正在換 renderer），等於替每個 remote frame 再做一次 port 的那套「告知、收回、等回覆」；window 的 `postMessage` 通常是小訊息，大的資料頁面多半先傳一個 port。不做，記成限制；之後量到需要再做。另外兩件做的時候定的：**通道的 region 是 renderer 第一次沒有空的可用時才要**（不預先建：大部分的 port 只傳小訊息）；**一對 renderer 的通道留到其中一個結束**（不在最後一個 port 關掉時回收：記成限制）。
28. **通道的 region 額度先不回收，記成之後可以做的**（2026-12-01）：額度是每個 renderer 64 MiB，用完之後新的大訊息退回 Browser 複製一次，不會出錯，但也不會自己恢復。列了兩種回收（最後一個 port 關掉時關通道；額度不夠時收回別的通道空著的 region，`details.md` 的「第 5b 段的設計」），兩種都先不做：先把三個平台的通道做完，之後看實際會不會撞到上限再決定。

## 待決定

沒有。草稿的九條、每一段開始前各自的事，和第 5 段開始前整個再確認的那一次（量到的延遲在 `progress.md` 的「port router 的延遲」），都在「已決定的事項」。

## 之後的可能

- `T1`：DevTools 和 WebDriver 的多 process、整套 WPT 的預期、`--site-per-process` 變成預設。
- `<iframe loading="lazy">`。
- `BroadcastChannel`（同一個 storage key 的頁面，跨 process 時也經過 Browser）、shared worker。
- user activation 跨 process 的同步（Chromium 在 Browser 也記一份）。
- `postMessage` 的 `includeUserActivation`、`delegate`。
- Browser 也查一次「sandbox 的 frame 能不能導覽這個目標」（第 15 條的 B）：擋被攻破的 sandbox iframe 把最上層導走。
- 對遠端的子 frame 的 window 呼叫 `focus()` 換 focused frame：`I2`（[RFC 0148](../0148-oopif-focus-and-keyboard/README.md)）在這份 rebase 之前進了 `main`，它的 `FocusRemoteFrame` 現在只有 `<iframe>` 元素的 `focus()`、點擊和 Tab 會送；第 8 條留下的這一半可以接上去。
- region 額度的回收：一對 renderer 之間最後一個 port 關掉時關通道；額度不夠時收回別的通道空著的 region（第 28 條）。
- window 的 `postMessage` 也用通道（第 27 條）；port 回到原本的 process 時接回本地的 pipe；帶 `SharedArrayBuffer` 的訊息經過跨 process 的 port。
- port router 的 fuzz（對著模型）。
- 預設模式下同一個 process 裡跨源的 window：第二個同源的觀察者拿跨源函式時不穩定（`cross-origin-objects.html` 標成已知不穩定的那幾個子測試），和這份 RFC 加進清單、還沒過的 WindowProxy 的 prototype 那一組。
- frame 的樹整個搬到和 engine 無關的地方、兩個 engine 共用（路線圖的 `E2`，等 `dom_wasm` 的 iframe 怎麼做定了再做）。這份只加遠端 window 需要的（第 10 條），不為它預先多做。
