# RFC 0147：跨 process 的 script 和生命週期（遠端 window、`postMessage`、`MessagePort`、`load` 接力）

- 開始日期：2026-12-01
- 狀態：📝 草稿
- 細節：`details.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 **`S1`**，接在 `F1`（[RFC 0142](../0142-oopif-frame-tree/README.md)，跨 process 的 frame tree 和 `RemoteFrame` 的骨架）和 `W1`（[RFC 0139](../0139-same-site-window-open/README.md)，同網站的 `window.open`）之後，和 `I1`（[RFC 0146](../0146-oopif-hit-test-and-input/README.md)）平行做。

## 摘要

讓 script 碰得到在別的 process 的 window：遠端的 `<iframe>` 的 `contentWindow`、`parent`、`top`、`frames[i]`、`length`、具名查找，和跨網站彈出視窗的 `opener`，都是一個遠端 window 的代理（Blink 的 `RemoteDOMWindow` 和 `RemoteWindowProxy`），只給 HTML 允許跨源的那幾個成員。`postMessage` 經過 Browser 送到對方的 process；`location` 的設定、`close()`、`focus()` 也經過 Browser。`MessagePort` 可以跨 renderer。父頁面的 `load` 等遠端的子 frame，`<iframe>` 的 `load` 事件由 Browser 接力。

2026-12-01 的看法（都還沒確認，見「待決定」）：遠端 window 用 V8 的 remote context（rusty_v8 的 fork 再綁兩個 API）；Browser 把每棵樹的每個 frame 在樹裡的每個 process 都建 proxy（Chromium 的做法）；`postMessage` 走 Browser 的 UI thread、來源的 origin 由 Browser 填；`MessagePort` 走 Browser 的 IO thread 上的 router；`load` 照 Chromium 把「正在載入」複製到 proxy，沒有逾時；全部放在 `--site-per-process` 後面。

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

- **跨 process 的輸入、hit test**（`I1`）和 **focus、鍵盤、Tab**（`I2`）。`focus()` 只做「把請求送到 Browser」的那一半，見「待決定」第 8 條。
- **`<iframe loading="lazy">`**：路線圖把它和 `load` 的接力寫在一起，但 machopo 現在完全沒有 iframe 的 lazy loading（同 process 的也沒有），它要的是 viewport 的交集，不是跨 process 的 script。另開 RFC。
- **`BroadcastChannel`、shared worker、service worker**：machopo 沒有。
- **預設模式下跨網站的 `<iframe>` 呼叫 `window.open`**：iframe 住在父頁面的 process（鎖是最上層的網站），彈出視窗放不進去，照舊走隔離的路（沒有 `opener`），到 `T1` 把 `--site-per-process` 變成預設時才通。
- **DevTools、WebDriver 對多 process 的支援，整套 WPT 在 `--site-per-process` 下的預期**（`T1`）。
- **`document.domain`**（[RFC 0140](../0140-document-domain/README.md)）：同網站、不同 origin 的 frame 在同一個 process，不經過這份的代理。

## 設計概要

給網頁的作者（`--site-per-process` 下；預設模式見「待決定」第 7 條）：

- `a.example` 的頁面嵌了 `b.example` 的 `<iframe>`：`iframe.contentWindow` 是一個 window，`frames.length` 算得到它；`iframe.contentWindow.postMessage(data, "https://b.example")` 送得到，iframe 裡的 `event.source` 是嵌它的頁面的 window、`event.origin` 是 `https://a.example`，`event.source.postMessage(…)` 回得來。iframe 裡 `top !== self`、`parent.postMessage(…)` 都對。
- 這些 window 只能做跨源允許的事（`postMessage`、`location.href = …`、`location.replace()`、`close()`、`focus()`、`closed`、`frames`、`length`、`parent`、`top`、`opener`），讀 `contentWindow.document` 丟 `SecurityError`，和現在同一個 process 裡跨源的 window 一樣。
- `a.example` 開了彈出視窗、彈出視窗導覽到 `idp.example` 登入：彈出視窗的 `window.opener` 還在，`opener.postMessage(token, "https://a.example")` 送得回去；開它的頁面拿著的 `w` 也還是同一個物件，`w.closed`、`w.close()` 照樣能用。
- `MessageChannel` 的 port 放在 `postMessage` 的 transfer list 送給別的網站的 iframe 之後，兩邊照常收發。
- 頁面的 `load` 等跨網站的 iframe 載入完才觸發，`<iframe onload>` 也會觸發。

給改 machopo 的人：

- **`dom::RemoteWindow`**（Blink 的 `RemoteDOMWindow`）：DOM 裡代表「不在這裡的 window」的物件，只記著它的 `RemoteFrameToken`。`MessageEvent.source`、`opener`、`parent`、`top`、`frames[i]` 的型別從「window」變成「window 或遠端 window」。
- **遠端的 WindowProxy**（Blink 的 `RemoteWindowProxy`）：`dom_js` 用 V8 的 remote context 做它的 global proxy，每次存取都走現有的 cross-origin interceptor（`cross_origin.rs`），成員表不變；frame 在 local 和 remote 之間互換時沿用同一個 proxy 物件。
- **Browser 是所有跨 process 動作的中間人**：renderer 之間不直接說話。每個動作都是「renderer 對著它手上的某個 proxy 提出請求 → Browser 核對送的人真的有這個 proxy、照自己記的 frame tree 找到對方 → 轉給對方的 renderer」。來源的 origin 由 Browser 填，不信 renderer 說的。
- **proxy 是整棵樹的鏡像**：一棵 frame tree 裡的每個 frame，在樹裡出現的每個 process 都有一個代表（local 的，或 proxy）；有 opener 關係的頁面互相也有。

## 詳細設計

每一塊的現況（檔案和行號）、Chromium 的對應、訊息的欄位和沒選的做法在 `details.md`。下面每一節是 2026-12-01 的看法，選項在「待決定」。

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

- 送的一方照舊先序列化、檢查 transfer list；對遠端 window 送出 `RouteMessageEvent { target: RemoteFrameToken, target_origin, message }`（從送的那個 local root 的通道，`Routed` 的 token 就是來源）。
- Browser（UI thread）：核對送的 renderer 真的有 `target` 這個 proxy、來源的 frame 是它的；來源的 origin 用 Browser 自己記的（那個 frame 最後 commit 的 origin，opaque 的是 `null`）；`target_origin` 有指定而對方現在的 origin 不合時在這裡就丟掉（不把訊息送進不該看到它的 process），對方的 renderer 再比一次；確保對方的 process 有來源的 proxy；送 `PostMessageEvent { source: Option<RemoteFrameToken>, source_origin, message }` 給對方的 local root。
- 收的一方排進那個 window 的 posted message 佇列，`source` 是來源的 `RemoteWindow`。同一對來源和目標的訊息順序不變（同一條通道、Browser 照收到的順序轉）。
- 訊息的內容：V8 的 bytes（`BigBuffer`，大的走共用記憶體）；transfer 的 `ArrayBuffer` 的內容跟著訊息複製過去（原本的照舊 detach）；`SharedArrayBuffer` 過不去，訊息帶著「鎖在送出端的 agent cluster」，收的一方是 `messageerror`；`MessagePort` 見下一節。超過通道上限的訊息在送的一方丟 `DataCloneError`。

### 跨 renderer 的 `MessagePort`

Browser 的 IO thread 上一個 port 的 router（`details.md` 的「port router」）：

- 兩端都在同一個 renderer 的 pipe 照舊（共用記憶體，不經過 Browser）。
- port 要離開它的 process 時（放在送給遠端 window 的訊息的 transfer list）：renderer 把那一端「匯出」：向 Browser 登記一個 128-bit 的 port id，把那一端還沒收的訊息交給 router；留在原地的另一端從此經過 router 送。對方的 renderer 收到訊息時「認領」那個 id，router 把排著的訊息交給它。
- router 記每個 port id 現在在哪個 renderer（或正在路上）、還沒送到的訊息、另一端是誰。port 再搬家時只改 router 的記錄，不留一串轉送的代理（Chromium 的 mojo 用 proxy 轉送再收掉，那是因為它沒有中心）。
- 一端 `close()`、它的 renderer 結束或 crash 時，router 通知另一端（現有的「另一端關了」的語意）。
- renderer 不可信：只能送、認領、關閉 Browser 交給它的 port id。

### `location`、具名的導覽、`close()`、`focus()`

- **`location.href = …`、`location.replace()`**：`BeginNavigation { frame: Remote(token), initiator }` 已經有；現在只有「父頁面導覽遠端的子 frame」會走到，改成任何遠端 window 都走（`parent`、`top`、兄弟、`opener`、彈出視窗）。Browser 補上「能不能導覽」的檢查（HTML 的 allowed to navigate：sandbox 的旗標、對最上層的導覽），renderer 這一側照舊先擋一次。
- **具名的導覽**：`window.open(url, name)`、`<a target=name>`、`<form target>` 的查找算進遠端 frame 複製過來的名字，找到的是遠端的就照上面導覽它。
- **`close()`**：對遠端的最上層 window，`RouteCloseEvent { target }`；Browser 核對（對方是彈出視窗、送的人和它有 opener 關係，或它是 script 可以關的）才關。`closed`：Browser 拿掉 proxy（frame 不在了、分頁關了）時 renderer 把 `RemoteWindow` 標成不在了。
- **`focus()`**：`RouteFocus { target }`，只把請求送到 Browser；Browser 怎麼換 focus 屬於 `I2`（「待決定」第 8 條）。

### `load` 的接力

照 Chromium 把「這個 frame 正在載入」複製到它的 proxy（`RemoteFrame::DidStartLoading`、`DidStopLoading`、`DispatchLoadEventForFrameOwner`）：

- Browser 在一個 frame 開始導覽、載入完（`DidFinishLoad`）、導覽被取消或丟掉、crash、被拿掉時，告訴它的父 frame 所在的 renderer：`RemoteFrameLoading { remote, loading }`；載入完的那一次另外帶「在 owner 上觸發 `load`」。
- renderer：`children_loading` 把遠端的子 frame 的這個旗標也算進去，所以父頁面的 `load` 等它；旗標變成「沒在載入」時重新檢查父頁面能不能完成。
- 沒有逾時：和同一個 process 的子 frame 一樣，等到它載入完、失敗（錯誤頁也是一次載入完）、crash 或被拿掉。這些都由 Browser 的事件結束等待，不靠計時。
- `DidFinishLoad` 現在不檢查是哪個 frame 送的，順便補上。headless 的過渡等待（`has_pending_subframe_loads`）拿掉。

### 測試

- `dom_js`：遠端 window 的成員表（允許的、`SecurityError` 的、`then` 這類回 `undefined` 的）；`length`、`frames[i]`、具名查找算進遠端的；local 和 remote 互換時 WindowProxy 是同一個物件；`RemoteWindow` 不在了之後 `closed`。
- `browser`（`site_per_process` 的 harness，in-process 和 multi-process 兩種）：proxy 的鏡像（A 嵌 B、C：B 的 process 有 C 的 proxy；巢狀 A→B→A；新的子 frame；frame 拿掉）；`RouteMessageEvent` 的核對（沒有的 proxy、別人的 frame、`target_origin` 不合時不送）、來源 proxy 按需補；`load` 的接力（慢的子 frame、取消、crash、拿掉）；opener 的鏈；port router（搬家、路上的訊息、關閉、crash）。
- `shell`（整條路，multi-process）：父子互傳訊息來回、`event.source`、`event.origin`；彈出視窗導覽到別的網站之後和 opener 互傳；`MessageChannel` 跨 process；頁面的 `load` 等跨網站的 iframe。
- `ipc`、Browser 處理 renderer 訊息的 fuzz：新的訊息加進去。
- WPT：`webmessaging/`、`html/browsers/windows/`、`html/browsers/origin/cross-origin-objects/`、`html/browsers/the-windowproxy-exotic-object/`、COOP 的 `popup-*-with-cross-origin` 在 `--site-per-process` 下跑（WPT 的跨網站 host 是 `not-web-platform.test`；`www1.web-platform.test` 是同網站、同一個 process）。`test.py wpt` 現在沒有這個模式，怎麼跑、預期怎麼記見「待決定」第 9 條。
- mutation test：每一段的核對（proxy 的歸屬、origin、`target_origin`、能不能導覽、能不能關）、鏡像的建和拆、router 的狀態、`load` 的旗標。

### 分階段

每一段在 `--site-per-process` 後面，做完各自 merge 回 `main`（`rfcs/README.md` 的「階段的 merge」），減少和 `I1`、`I2` 的衝突：

1. **遠端 window 和 proxy 的鏡像**：fork 的綁定和 release；`dom::RemoteWindow`；遠端的 WindowProxy（成員表、身分在互換時保留）；Browser 的 proxy 補成整棵樹的鏡像；`contentWindow`、`parent`、`top`、`frames[i]`、`length`、具名、`closed`。動作（`postMessage` 等）還不通。
2. **`load` 的接力**：`RemoteFrameLoading`、父頁面的 `load` 等遠端的子 frame、`<iframe onload>`；拿掉 headless 的過渡等待。放在前面是因為之後每一段的測試都要等跨網站的 iframe 載入完。
3. **`postMessage` 和導覽**：`RouteMessageEvent`、`PostMessageEvent`、來源 proxy 按需補、`ArrayBuffer`、`SharedArrayBuffer` 的 `messageerror`；遠端的 `location`、具名的導覽、Browser 的「能不能導覽」。
4. **跨網站彈出視窗的 `opener`**：Browser 記 opener、main frame 的 proxy、opener 的鏈、`opener = null`、`close()`、`closed`、`focus()` 的請求。
5. **跨 renderer 的 `MessagePort`**：port router、匯出和認領、搬家、關閉和 crash。
6. **收尾**：WPT、文件、限制。

## 缺點

- **規模 L**：動到 `dom`、`dom_api`、`dom_js`、`bindings`、`renderer`、`protocol`、`browser`、`shell`，再加上 rusty_v8 的 fork（新的 release）。
- **proxy 變多**：整棵樹的鏡像是「frame 數 × process 數」個 proxy 和同樣多的建立、刪除訊息；一般頁面是個位數的 process，可以接受，廣告很多的頁面會多。
- **`postMessage` 多繞一圈**：跨 process 的訊息經過 Browser 的 UI thread，比同一個 process 多兩次 IPC；`MessagePort` 經過 IO thread，多一次。高頻率的 `postMessage`（遊戲、編輯器和它的 iframe）會比現在在同一個 process 時慢。
- **`dom` 裡「window」分成兩種**：拿 window 的地方（`source`、`opener`、`parent`…）都要處理遠端的那一種，漏了就是把遠端的當成沒有。
- **port router 是新的一塊有狀態的程式**，在 Browser 的 IO thread 上面對不可信的 renderer：搬家和 crash 的順序容易錯，要靠模型測試或 fuzz 守。
- **和 `I1`、`I2` 同時改 `protocol`、`browser`、`renderer`**：每一段 merge 前都要 rebase。

## 理由和其他做法

`details.md` 有完整的比較。

- **不做**：`--site-per-process` 下跨網站的 iframe 和頁面互相看不到，`postMessage` 的嵌入元件（付款、登入、影片播放器、留言）全部壞掉，`T1` 沒辦法把它變成預設；預設模式下跨網站的 OAuth 彈出視窗照舊不通。
- **遠端 window 用一個假的 realm 或普通的物件**：不用改 fork，但前者每個遠端 window 多一個完整的 context 和一份空的 DOM，後者保不住 WindowProxy 的身分（「待決定」第 2 條）。
- **renderer 之間直接連**（mojo 的做法）：快，但 machopo 的 `ipc` 沒有 renderer 對 renderer 的通道，sandbox 裡的 renderer 也不該拿到別的 renderer 的 handle；Browser 當中間人，所有的核對都在一個可信的地方（「待決定」第 4、5 條）。

## 先例

- **Chromium**：`RenderFrameProxyHost`（Browser）和 `blink::RemoteFrame`、`RemoteDOMWindow`、`RemoteWindowProxy`（renderer）。一棵 frame tree 的每個節點在樹裡每個 `SiteInstanceGroup` 都有 proxy；`CreateOpenerProxies` 補 opener 的鏈；`RemoteFrameHost::RouteMessageEvent` 經過 Browser 轉 `postMessage`，核對來源、補來源的 proxy；`RemoteWindowProxy` 用 `v8::Context::NewRemoteContext`，local 和 remote 互換時沿用 global proxy；`RemoteFrame::DidStartLoading`、`DidStopLoading`、`DispatchLoadEventForFrameOwner` 接力 `load`；`MessagePort` 是 mojo 的 message pipe，在 process 之間直接走（mojo 的 ports 層處理搬家）。
- **HTML**：cross-origin 物件（`Window`、`Location`）的成員表和 `IsPlatformObjectSameOrigin`；WindowProxy 的身分跟著 browsing context，不跟著文件；window post message steps；「allowed to navigate」；dedicated 的 message port 的 transfer。
- **Firefox（Fission）**：`BrowsingContext` 在每個 content process 同步一份，`WindowProxy` 用 remote object proxy；`postMessage` 經過 parent process（`WindowGlobalParent`）。

## 已決定的事項

編號和「待決定」的一樣，確認一條搬一條。

1. **一份 RFC，分六段，每段各自 merge**（A，2026-12-01）：照「目標」和「不在範圍內」，路線圖 `S1` 的全部（遠端 window、`postMessage`、遠端的 `location`／`close()`／`focus()`、`load` 接力、彈出視窗的 opener、跨 renderer 的 `MessagePort`）在這一份；`<iframe loading="lazy">` 移出去另開（machopo 現在沒有 iframe 的 lazy loading，它要的是 viewport 的交集，和跨 process 的 script 無關）。代理、proxy 的範圍和 Browser 的路由是同一套底座，設計只定一次；每段做完就 merge，branch 不會活太久。不選拆成兩份（B：遠端 window、`postMessage`、`load` 一份，opener 和 `MessagePort` 一份）：proxy 的範圍在第一份就要為 opener 的鏈留位置，設計還是一起定，只是文件分兩份。

## 待決定

逐條確認之後搬到「已決定的事項」（編號不變）。每條先列 2026-12-01 的看法。

2. **遠端 window 在 V8 裡怎麼做**。看法：A，V8 的 remote context（`NewRemoteContext`、`NewRemoteInstance`），fork 再綁兩個 API、發 release，和 Blink 一樣，身分保得住（2026-12-01 用暫時的綁定驗證過：local → remote → local 來回都是同一個 proxy 物件，`details.md` 的「remote context 的驗證」）。B：每個遠端 window 一個假的 realm（不改 fork；每個多一個 context 和空的 DOM）。C：普通的物件加 interceptor（不改 fork；身分保不住）。
3. **proxy 的範圍**。看法：A，Chromium 的規則（樹裡的鏡像、opener 的鏈、訊息的來源按需補）。B：只補用得到的（祖先、兄弟），其他按需：`length` 和 `frames[i]` 是同步的，按需做不到完整。
4. **`postMessage` 的路徑和來源的 origin**。看法：A，經過 Browser 的 UI thread，來源的 origin 由 Browser 填，`target_origin` 兩邊都比。B：信 renderer 說的 origin、Browser 只驗證（Chromium 的做法）。C：走 IO thread（快，但 frame tree 在 UI thread）。
5. **跨 renderer 的 `MessagePort`**。看法：A，Browser 的 IO thread 上的 router（中心記著每個 port 在哪裡）。B：renderer 之間直接連（mojo 的做法；`ipc` 和 sandbox 都要大改）。C：這份不做，port 送到別的 process 時是 `DataCloneError`，另開 RFC。
6. **`load` 的接力**。看法：A，照 Chromium 把「正在載入」複製到 proxy，父頁面的 `load` 等它，沒有逾時。B：只觸發 `<iframe onload>`，父頁面的 `load` 不等遠端的。
7. **要不要放在 `--site-per-process` 後面**。看法：A，全部在 flag 後面（路線圖的決定），到 `T1` 才變成預設；預設模式照舊（跨網站的彈出視窗沒有 opener）。B：彈出視窗的 opener（第 4 段）做完就在預設模式也打開（預設模式下跨網站的導覽本來就換 process，OAuth 的彈出視窗現在是壞的），其他的在 flag 後面。
8. **`focus()` 和 `I2` 的分工**。看法：這份只做遠端 window 的 `focus()` 把請求送到 Browser、Browser 對最上層的 window 把分頁帶到前面；「哪個 frame 有 focus」跨 process 的同步屬於 `I2`。要和做 `I1`、`I2` 的那一邊確認。
9. **WPT 在 `--site-per-process` 下怎麼跑**。看法：`test.py wpt` 加一個模式（像 `--single-process` 那樣），這份只在本機跑相關的目錄、結果記在 `progress.md`，不另外記一套預期；整套的預期是 `T1` 的事。

## 之後的可能

- `T1`：DevTools 和 WebDriver 的多 process、整套 WPT 的預期、`--site-per-process` 變成預設。
- `<iframe loading="lazy">`。
- `BroadcastChannel`（同一個 storage key 的頁面，跨 process 時也經過 Browser）、shared worker。
- user activation 跨 process 的同步（Chromium 在 Browser 也記一份）。
- `postMessage` 的 `includeUserActivation`、`delegate`。
