# RFC 0147 的細節

`README.md` 的每一節在這裡展開：現況的盤點、Chromium 的對應、訊息的欄位、草稿的每個待決定的事項的比較（都在 2026-12-01 確認了，結果在 `README.md` 的「已決定的事項」）。

## 現況

2026-12-01 盤點，`main` 的 `8efbfb55`。路徑都在 `crates/` 底下。

### renderer 這一側

| 項目 | 現在 | 在哪裡 |
| --- | --- | --- |
| 遠端 `<iframe>` 的 `contentWindow`、`contentDocument` | `null`：讀的是 owner 的 content document，遠端的 owner 沒有 | `dom_api/src/frame.rs` 的 `content_window`、`content_document`；`dom/src/frame.rs` 的 `set_remote_frame` |
| `window.length`、`frames[i]` | 跳過遠端的：`child_windows` 只算有 content document 的 iframe，後面的編號往前移 | `dom_api/src/frame.rs` 的 `child_windows` |
| 具名的子 frame | 找不到遠端的：`named_frame` 只留有 content document 的 | `dom/src/ids.rs` 的 `named_frame`、`dom_api/src/window.rs` 的 `named_property` |
| 在別的 process 的子文件的 `parent`、`top` | 都是自己：local root 的文件沒有 frame owner | `dom_api/src/frame.rs` 的 `frame_owner` 那幾個；`LocalRootData::remote_parent` 記著但沒有人讀（`dom_js/src/frames.rs`） |
| `opener` | `dom::Window` 上的 GC 參照，只在同一個 renderer；local root 被拿掉、frame 換掉時 `clear_openers_to` 把兩邊都清成 `null` | `dom/src/window.rs`、`dom_js/src/frames.rs`、`dom_js/src/engine.rs` |
| `CreateNewWindowReply::Ignored` | `window.open` 回 `null` | `protocol/src/renderer.rs` |
| 同一個 process 裡跨源的 `Window`、`Location` | instance template 上的 access check 和具名、編號的 interceptor；`may_access` 比兩個 context 的 security token；允許的成員：`window`、`self`、`location`（讀和設）、`close`、`closed`、`focus`、`blur`、`frames`、`length`、`top`、`opener`、`parent`、`postMessage`，`Location` 只有設 `href` 和 `replace`；`then` 等回 `undefined`，其他丟 `SecurityError` | `dom_js/src/cross_origin.rs`、`dom_js/src/templates.rs`、`bindings/src/isolate_state.rs` |
| WindowProxy 的身分 | 同一個 process 的導覽保留（`detach_global`，新的 context 用舊的 proxy）；`swap_local_to_remote` 把 realm 丟掉，`swap_remote_to_local` 建新的 proxy：互換時不保留 | `dom_js/src/engine.rs`、`dom_js/src/window.rs`、`dom_js/src/frames.rs` |
| `window.postMessage` | 先序列化、記下 incumbent 的 window；`targetOrigin` 不合就靜靜丟掉（port 已經送走）；`Cx::post_window_message` 排進目標的 posted message 佇列；`PostedMessage::source` 是 `Member<Window>` | `dom_api/src/message.rs`、`dom/src/message.rs` |
| `SerializedMessage` | `bytes`、`transferred`（不透明的，V8 的 backing store）、`ports: Vec<PortEnd>`、`agent_cluster`；沒有序列化 | `dom/src/message.rs` |
| `MessagePort` 的 pipe | `PortEnd { pipe: Arc<Pipe>, side }`，`Pipe` 是一把鎖底下的兩端；每一端記著它在哪條 thread、怎麼叫醒它（closure）。送到同一個 renderer 的別的 window 或 worker 時換 home | `dom/src/message_pipe.rs`、`dom/src/message.rs` |
| `RemoteFrame` 的表 | `token`、`devtools_token`、`page`、`local_root`、`parent`、`owner`、`is_main_frame`、`replication`（名字、origin、sandbox）、`surface_id`、`crashed`；純 Rust 的記錄，沒有 V8 的物件，script 不讀複製來的 origin | `dom_js/src/frames.rs` |
| `<iframe>` 的 `load` | 子 window 的 `load` 之後在 owner 上觸發，再檢查父頁面能不能完成 | `dom_api/src/lifecycle.rs` 的 `end_load`、`check_parent_completed` |
| 父頁面的 `load` 等子 frame | `children_loading` 看每個子 content document 的 `frame_navigating` 和 `load_progress`；遠端的不在裡面，所以不等；`navigate_child` 給遠端子 frame 的 begin id 被丟掉 | `dom_api/src/lifecycle.rs`、`dom_js/src/frames.rs` |
| `<iframe loading>` | 沒有（只有 `<img>` 有） | `dom_api/src/interfaces.rs` |
| `close()` | 只有最上層、而且是 script 開的或 history 只有一筆時送 `RequestClose` | `dom_api/src/frame.rs`、`renderer/src/render_thread/documents.rs` |
| `focus()`、`blur()` | `focus()` 只在同一棵樹裡換 focused frame，不告訴 host；`blur()` 不做事 | `dom_api/src/focus.rs` |
| 別的 window 的 `location` | fragment 以外的經過目標的 `FrameClient` 變成 `BeginNavigation { frame: Local(target), initiator }`；initiator 不是 local frame 時靜靜丟掉 | `dom_api/src/location.rs`、`dom_js/src/frames.rs` |

### Browser 和協定

| 項目 | 現在 | 在哪裡 |
| --- | --- | --- |
| 遠端 frame 的訊息 | `CreateRemoteFrame`、`SwapLocalToRemote`、`SwapRemoteToLocal`、`DeleteRemoteFrame`、`DidUpdateReplicationState`、`ChildFrameCrashed`、`SetRemoteFrameSurface`，都是 Browser → renderer | `protocol/src/renderer.rs` |
| `FrameReplicationState` | `name`、`origin`（opaque 或 scheme、host、port）、`sandbox` | 同上 |
| proxy 的範圍 | `FrameTreeNode::proxies: HashMap<RendererId, RemoteFrameProxy>`。只在兩種時候建：子 frame 在別的 process commit 時，它的祖先（到 root）在那個 process 各一個；frame 搬出一個 renderer 時，在舊的 renderer 留一個。兄弟、遠端 frame 的子孫、別的分頁都沒有 | `browser/src/frame_tree.rs`、`browser/src/web_contents.rs` 的 `create_proxies_for_site_instance` |
| main frame 換 process | 不留 proxy：舊的 local root 放掉，樹重設 | `browser/src/web_contents.rs` |
| opener | `WebContents` 沒有 opener 的欄位；`NewWindowParams` 只活到回答為止；shell 的 `openers` 只用來排分頁 | `browser/src/web_contents.rs`、`shell/src/browser_view.rs` |
| `create_new_window` | `noopener`、process 的鎖不合、COOP 不准時走隔離的路（新的 `BrowsingInstance`，回 `Ignored`）；其他開在 opener 的 `SiteInstance` 裡。`--site-per-process` 下跨網站的 iframe 開的視窗在 iframe 自己的 process | 同上 |
| 彈出視窗跨網站的導覽 | 留在同一個 `BrowsingInstance`、換 renderer；舊的 local root 放掉，renderer 清掉兩邊的 opener | `browser/src/web_contents.rs`、`browser/src/site_instance.rs` |
| `BeginNavigation` | `frame: FrameToken`、`initiator: LocalFrameToken`。遠端的目標用 `node_of_remote(sender, token)` 找：送的人有那個 proxy 就接受。Browser 沒有「能不能導覽」和 sandbox 的檢查（只有 `GoToEntryAtOffset` 的最上層導覽那一條） | `browser/src/web_contents.rs` |
| `DidFinishLoad` | 沒有 frame 的欄位，照 navigation id 記，不檢查是誰送的；沒有訊息告訴父頁面的 renderer 遠端的子 frame 載入完了 | `protocol/src/renderer.rs`、`browser/src/frame_tree.rs` 的 `mark_navigation_loaded`、`has_pending_subframe_loads` |
| headless 的過渡等待 | main frame 的 `DidFinishLoad` 之後，等到 `has_pending_subframe_loads` 是 false 才要 visual state | `shell/src/headless.rs` |
| `RequestClose` | 只收 main renderer 送的（看 renderer 的 id） | `browser/src/web_contents.rs` |
| 訊息的路由 | `Routed { local_root, msg }`；IO thread 處理 fetch、worker、blob、storage、cookie、字型，其他轉到 UI thread；UI thread 的 `RenderProcessHosts::route` 找到 local root；token 對不上的是 bad message、結束 renderer | `protocol/src/control_channel.rs`、`browser/src/render_process_host.rs`、`browser/src/site_instance.rs` |
| 查找 | 誰裝著 frame X：`FrameTree::renderer_id`、`host`；X 在 renderer R 的 proxy：`proxy(frame, renderer)`；反查：`lookup_local`、`node_of_remote`。都是一個分頁之內的 | `browser/src/frame_tree.rs` |
| 訊息的大小 | 一則最多 128 MiB、16 個 handle；`BigBuffer` 64 KiB 以上放進共用記憶體，每條通道 64 MiB 的 region | `ipc/src/core/frame.rs`、`protocol/src/big_buffer.rs`、`protocol/src/control_channel.rs` |
| handle | 只有 Browser 能附（共用記憶體、data pipe 的讀端、唯讀的檔案）；沒有「通道的一端」這種可以傳的東西，沒有 renderer 對 renderer 的通道 | `ipc/src/codec.rs`、`protocol/src/control_channel.rs` |
| 測試 | `browser/tests/it/site_per_process.rs`（`OopifTab`，每個測試有 in-process 和 multi-process 兩種）、`shell/tests/it/site_per_process.rs`（`OopifTabs`、`render_site_per_process`）、`dom_js/tests/it/remote_frame.rs`；WPT 沒有 `--site-per-process` 的跑法 | |

### rusty_v8 的 fork

沒有綁 `v8::Context::NewRemoteContext` 和 `v8::FunctionTemplate::NewRemoteInstance`（V8 的 header 有：`include/v8-context.h`、`include/v8-template.h`）。V8 的說明：remote context 的 global 不能 detach，要達到同樣的效果由 access check 的 handler 什麼都不回；可以拿它回傳的 global 物件建新的 context。

## Chromium 的對應

| Chromium | 做什麼 | machopo（這份之後） |
| --- | --- | --- |
| `content::RenderFrameProxyHost` | Browser 裡一個 frame 在別的 `SiteInstanceGroup` 的代表 | `FrameTreeNode::proxies`（已經有，範圍擴大） |
| `RenderFrameHostManager::CreateProxiesForSiteInstance`、`CreateProxiesForChildFrame`、`CreateOpenerProxies` | 樹裡的鏡像、opener 的鏈 | `web_contents.rs` 的 `create_proxies_for_site_instance`（擴大）和新的 opener 那一支 |
| `blink::RemoteFrame`、`RemoteDOMWindow` | renderer 裡不在這個 process 的 frame 和它的 window | `dom_js::Frames` 的 `RemoteFrame`（已經有）、`dom::RemoteWindow`（新的） |
| `blink::RemoteWindowProxy`（`v8::Context::NewRemoteContext`） | 遠端 window 在 V8 裡的 global proxy | `dom_js` 的遠端 WindowProxy |
| `V8Window`、`V8Location` 的 cross-origin interceptor | 跨源的成員表 | `dom_js/src/cross_origin.rs`（已經有） |
| `mojom::RemoteFrameHost::RouteMessageEvent` → `RenderFrameProxyHost::RouteMessageEvent` → `mojom::LocalFrame::PostMessageEvent` | 跨 process 的 `postMessage` | `RouteMessageEvent`、`PostMessageEvent` |
| `RemoteFrameHost::OpenURL` | 導覽遠端的 frame | `BeginNavigation { frame: Remote(..) }`（已經有） |
| `RemoteFrameHost::RouteCloseEvent`、`DidFocusFrame` | `close()`、`focus()` | `RouteCloseEvent`、`RouteFocus` |
| `mojom::RemoteFrame::DidStartLoading`、`DidStopLoading`、`DispatchLoadEventForFrameOwner` | `load` 的接力 | `RemoteFrameLoading` |
| `FrameTreeNode::opener_`、`RemoteFrameHost::DidChangeOpener`、`RemoteFrame::UpdateOpener` | Browser 記 opener、複製給 proxy | `FrameTreeNode` 的 opener、`DidChangeOpener` |
| `blink::MessagePortDescriptor`（mojo 的 message pipe） | 跨 process 的 port | port router 的 port id |

Chromium 的 `RenderFrameProxyHost::RouteMessageEvent` 在 Browser（UI thread）做的事（2026-12-01 對過 `content/browser/renderer_host/render_frame_proxy_host.cc`）：

- 來源的 frame 用送的 process 加上 renderer 給的 `source_frame_token` 找，所以只能是那個 process 自己的 frame；
- 目標的 frame 不在了：靜靜丟掉；
- `target_origin` 有指定、而目標最後 commit 的 origin 不同源：靜靜丟掉（註解：renderer 也會比，Browser 再比一次是防被攻破的 renderer，和「這段時間目標導覽到別的 origin」）；
- `source_origin` 是 renderer 給的，Browser 用 `ChildProcessSecurityPolicy::HostsOrigin(送的 process, source_origin)` 驗證（那個 process 能不能代表這個 origin，是 process 層級的，不是和來源 frame 的 origin 比）；不過是 bad message，結束 renderer；
- 來源和目標不在同一個 `BrowsingInstance`（`IsRelatedSiteInstanceGroup`）：靜靜丟掉；
- 來源的 proxy：同一棵 frame tree 裡的本來就有；不同樹時（「彈出視窗送訊息給開它的頁面裡的子 frame，那個子 frame 之前沒有彈出視窗的參照」）對來源的那棵樹呼叫 `CreateOpenerProxies(目標的 group)` 按需補；
- 目標是來源的子孫時，先把還沒送的 visual properties（大小）送給目標，再送訊息（網站會依賴這個順序）；
- 最後 `target_rfh->PostMessageEvent(來源在目標那邊的 proxy 的 token, source_origin, target_origin, message)`，renderer 收到之後再比一次 `target_origin`。

`RouteCloseEvent`：目標不是最外層的 main frame 是 bad message；送的人和它在同一個 `BrowsingInstance` 才 `ClosePage`（「是不是 script 可以關的」在 renderer 的 `DOMWindow::Close` 檢查）。`DidFocusFrame`：目標的 frame 不是 active 的、或不在同一個 `BrowsingInstance` 時不理；否則把它設成那棵樹的 focused frame。

## 訊息（草案）

renderer → Browser（`RendererHostMsg`，從來源的 local root 的通道；`Routed` 的 token 是送的 local root，來源的 frame 另外帶）：

| 訊息 | 欄位 | Browser 的核對 |
| --- | --- | --- |
| `RouteMessageEvent` | `source: Option<LocalFrameToken>`、`source_origin: String`、`target: RemoteFrameToken`、`target_origin: Option<String>`、`message`（bytes、`ArrayBuffer` 的內容、port id、是不是鎖在 agent cluster） | `source` 有的話是送的 renderer 的 frame（已經不在的當成沒有，不是 bad message）；`source_origin` 是送的 process 的鎖准的；送的 renderer 有 `target` 這個 proxy；port id 都是它的 |
| `RouteCloseEvent` | `source`、`target` | 同上；`target` 是最上層；可以關（見下） |
| `RouteFocus` | `source`、`target` | 同上 |
| `DidChangeOpener` | `frame: LocalFrameToken`、`opener: Option<FrameToken>` | `frame` 是它的最上層；現在只會是清成沒有 |
| `BeginNavigation`（已經有） | 不變 | 加上「能不能導覽」 |

Browser → renderer（`RendererMsg`）：

| 訊息 | 欄位 | 給誰 |
| --- | --- | --- |
| `PostMessageEvent` | `target: LocalFrameToken`、`source: Option<RemoteFrameToken>`、`source_origin: String`、`target_origin: Option<String>`、`message` | 目標的 local root |
| `RemoteFrameLoading` | `remote: RemoteFrameToken`、`loading: bool` | 那個 frame 的父 frame 所在的 renderer |
| `DispatchLoadEventForFrameOwner` | `remote: RemoteFrameToken` | 那個 frame 的父 frame 所在的 renderer |
| `UpdateOpener` | `frame: FrameToken`、`opener: Option<FrameToken>` | 有那個 frame（local 或 proxy）的 renderer |
| `CreateRemoteFrame`、`CreateLocalRoot`（已經有） | 加 `opener: Option<FrameToken>` | |

`close()` 的核對（Chromium 的 `RenderFrameProxyHost::RouteCloseEvent` 和 HTML 的 `close()`）：目標是最上層的 window，而且（它是 script 開的，或它的 session history 只有一筆），而且送的人碰得到它（有它的 proxy）。sandbox 的 frame 另外看能不能導覽它。

## port router

草案。Browser 的 IO thread 上，每個 profile 一個表：

```text
PortId（128-bit，Browser 給的）→ Port {
    peer: PortId,
    home: At(RendererId) | InTransit | Closed,
    queue: 還沒交給 home 的訊息（home 是 InTransit 時排著）,
}
```

- **匯出**：renderer 把一個 local pipe 的一端送出 process 時，先問 Browser 要一對 port id（或用 Browser 事先給的一批），把要走的那一端記成 `InTransit`、還沒收的訊息交給 router 當它的 `queue`，留下的那一端記成 `At(自己)`；之後留下的那一端的 `postMessage` 是 `PortMessage { port, message }` 送到 IO thread。兩端都在同一個 process 的 pipe 永遠不碰 router。
- **認領**：帶著 port id 的 `postMessage`（window 的或別的 port 的）送到之後，收的 renderer 建一個 port、送 `ClaimPort { port }`；router 把它記成 `At(那個 renderer)`、把 `queue` 照順序交出去。只有 Browser 把那個 id 交給了這個 renderer（跟著某則訊息）才能認領。
- **搬家**：已經在 router 裡的一端再被 transfer：renderer 送 `ReleasePort { port }` 連同還沒處理的訊息，router 記回 `InTransit`。另一端不用知道。
- **關閉**：`ClosePort { port }`，或它的 renderer 不在了（IO thread 知道通道結束）：router 把它記成 `Closed`、通知另一端的 home（`PortPeerClosed`），兩端都 `Closed` 時拿掉。`InTransit` 的 port 跟著的那則訊息沒送到（目標不在了、`target_origin` 不合被丟掉）時，router 當成它關了。
- **順序**：一端送的訊息經過同一條通道到 IO thread、照收到的順序放進另一端的 `queue` 或直接轉，所以每個方向的順序不變。window 的 `postMessage` 走 UI thread、port 的訊息走 IO thread，兩者之間沒有順序的保證：HTML 也沒有要求（不同的 task source）；但「port 跟著 window 的訊息過去」和「之後送到那個 port 的訊息」有先後：認領之前到的排在 `queue` 裡。
- **worker**：dedicated worker 的 port 在它的 renderer 裡照舊換 home；要出 process 時由它的 renderer 的 IO 那一側匯出。
- 上限：每個 port 的 `queue` 的總大小有上限（待定，超過時當成壞訊息還是丟掉，動手時決定），防止 renderer 往一個沒人收的 port 灌資料。

為什麼不照 mojo 留轉送的代理：mojo 沒有中心，port 搬家時舊的位置要留一個 proxy 轉送、再用 `ObserveProxy` 一路通知收掉；machopo 的訊息本來就經過 Browser，搬家只是改表裡的一格。

## 待決定事項的比較

### 2. 遠端 window 在 V8 裡怎麼做

| | A：remote context | B：假的 realm | C：普通的物件 |
| --- | --- | --- | --- |
| 做法 | `NewRemoteContext` 給 global proxy，`NewRemoteInstance` 給 `Location` | 每個遠端 window 一個真的 context、一個空的 `dom::Window` 和文件，security token 給沒人有的 | `ObjectTemplate` 的實例加具名、編號的 interceptor |
| WindowProxy 的身分（local 和 remote 互換） | 保留：proxy 物件可以交給 remote context，也可以從它建 context | 保留（照現在導覽的做法） | 不保留：互換之後之前拿著的參照是另一個物件 |
| 每個遠端 window 的成本 | 一個 proxy 物件 | 一個 context（內建物件、global）加一份空的 DOM | 一個物件 |
| 現有的 interceptor | 直接用（access check 一律不過） | 直接用（token 永遠不合） | 要另外接（沒有 access check，每個成員自己擋） |
| 風險 | fork 多兩個綁定、一次 release；V8 這條路 Chrome 天天在走 | 「不在這裡的 window」有一份真的 `Window`：拿 window 的程式會把它當成真的；token 弄錯就變成可以存取 | `window.frames[0] === iframe.contentWindow` 之類的身分測試、`instanceof`、`toString` 都要自己補 |
| Chromium | 是 | 否 | 否 |

### 3. proxy 的範圍

`window.length`、`frames[i]`、具名查找是同步的成員，renderer 回答時不能問 Browser，所以每個 process 都要先有整棵樹的形狀和名字。「只補祖先和兄弟」在兩層以上的巢狀（`top.frames[1].frames[0]`）就不夠；按需補做不到同步。成本是 proxy 的個數（frame 數 × process 數）和每次加、拿掉 frame 時多送幾則訊息，Chromium 就是這樣付的。

### 4. `postMessage` 的路徑

| | A：UI thread，origin 由 Browser 填 | B：UI thread，renderer 帶 origin、Browser 驗 | C：IO thread |
| --- | --- | --- | --- |
| 來源的 origin | Browser 記的「來源 frame 最後 commit 的 origin」 | renderer 在 `postMessage` 被呼叫的當下記下的；Browser 用 process 的鎖驗（`site_info::allows_origin`，已經有） | 同 A 或 B |
| 訊息是哪份文件送的 | Browser 只知道 frame，不知道是它的哪一份文件：舊文件在 `pagehide` 裡送的、轉送晚於 commit 的，會被填成新文件的 origin；來源的 frame 已經拿掉的查不到 | origin 跟著訊息走，和 frame 之後怎麼了無關 | 同 A 或 B |
| 對被攻破的 renderer | 只能說自己 process 裡某個 frame 現在的 origin | 只能說自己 process 的鎖准的 origin | 同 A 或 B |
| 延遲 | 一次 UI thread 的 task | 一樣 | 少一次 thread 之間的轉手 |
| Chromium | 否 | 是（`HostsOrigin`） | 否（`RouteMessageEvent` 在 UI thread） |

A 和 B 對被攻破的 renderer 擋住的東西實際上一樣：process 裡有 origin X 的 frame，它就能以 X 的身分跑 script、送訊息；process 的鎖不准的 origin，兩種都擋。A 多出來的只有「process 的鎖准、但現在沒有那個 origin 的 frame」這一格，而那個 renderer 可以自己導覽一個 frame 過去。

Chromium 為什麼是 B（2026-12-01 看原始碼，前兩點是看到的，第三點是推論）：

- Browser 記的 origin 原本就是 renderer 在 commit 時回報的（`RenderFrameHostImpl::DidNavigate` 的 `SetLastCommittedOrigin(params.origin)`），Browser 只驗 process 能不能 commit 它；Browser 自己算的 origin（`NavigationRequest::GetOriginToCommit`）是後來加的，現在兩者不一樣是 bad message，`DidCommitParams` 的 `origin` 還有 TODO 要拿掉。所以「由 Browser 填」在當時不比「renderer 帶、Browser 驗」多保證什麼。
- 訊息的 origin 是「呼叫 `postMessage` 的那份文件當時的 origin」：Blink 在呼叫時記下 `source_origin`，轉送在之後的 task（`RemoteDOMWindow::SchedulePostMessage`，為了和同 process 時的順序一致），那時來源的 frame 可能已經沒有了（`source_frame_token` 是 optional，Browser 找不到來源時照送、`event.source` 是 `null`）。
- site isolation 保證的單位是 process，不是 frame。

### 4 之一. `postMessage` 的轉送時機

Blink 不在呼叫的當下送 IPC，而是排一個 task（`kInternalPostMessageForwarding`）：呼叫之後同一段 script 送的其他 IPC 先到 Browser，和同 process 時「訊息在之後的 task 才送達」一致。machopo 照做，動手時在第 3 段決定排在哪個 task source。

### 5. 跨 renderer 的 `MessagePort`

| | A：IO thread 的 router | B：renderer 直連 | C：這份不做 |
| --- | --- | --- | --- |
| 要新做的 | router、五則訊息、local pipe 的匯出 | `ipc` 多一種可以附的 handle（通道的一端，三個平台各做一次：現在只有共用記憶體、data pipe 的讀端、唯讀的檔案），由 Browser 建好通道、兩端各給一個 renderer（方向還是 Browser → renderer，不用讓 renderer 附 handle）；renderer 這一側「對方不可信」的端點設定（現在 child 在幾處信任 host）；port 再轉手時，renderer 手上的那一端要嘛交回 Browser（renderer 要能附 handle：Windows 上要由 Browser 從 renderer 的 process 複製出來，不能看 renderer 寫的數值），要嘛照 mojo 留轉送的代理再收掉。sandbox 要不要改沒有查過 | 無 |
| 每則訊息 | 兩次 IPC（renderer → Browser → renderer）；延遲見 `progress.md` 的「port router 的延遲」 | 一次 | — |
| 不可信的 renderer | 只和 Browser 說話，核對集中在一處 | 直接對另一個 renderer 送 bytes：對方的解碼成為攻擊面 | — |
| 結果 | port 到哪裡都能用 | 一樣，高頻率時較快 | 跨網站的 iframe 收到的 port 不能用：用 `MessageChannel` 的嵌入元件壞掉 |

### 6. `load` 的接力

Chromium 的做法（2026-12-01 對過 `third_party/blink/renderer/core/frame/remote_frame.cc` 和 `core/dom/document.cc`）：

- 每個 proxy 有自己的「正在載入」：Browser 把一個 frame 的 `DidStartLoading`、`DidStopLoading` 送給每個有它的 proxy 的 renderer（`RemoteFrame::DidStartLoading` 的註解：proxy 是替一個還沒載入完的 frame 建的時候也要標成載入中）。
- 文件能不能完成看**所有子孫**（`Document::ShouldComplete` 的 `AllDescendantsAreComplete`：走遍子樹，任何一個 `IsLoading()` 就還不行），遠端的也算。所以隔著一層遠端 frame 的孫 frame 也擋著（local A → 遠端 B → 遠端 C，B 早就載入完、A 還在等 C）。
- `RemoteFrame::DidStopLoading` 之後叫這個 process 裡最近的 local 祖先重新檢查能不能完成。
- `<iframe>` 的 `load` 事件是另一則訊息（`DispatchLoadEventForFrameOwner`），由 Browser 在子 frame 的文件 `load` 之後送給父 frame 的 renderer。
- 沒有逾時。

B（只觸發 `<iframe onload>`）比較省，但 `window.onload` 會在跨網站的 iframe 載入完之前觸發：`--site-per-process` 開和關時頁面看到的順序不同，WPT 和頁面裡等 `load` 之後量 iframe、截圖的程式都會受影響，headless 的過渡等待也拿不掉。

沒有逾時的理由：等待由 Browser 知道的事件結束（載入完、失敗後的錯誤頁、導覽被取消、crash、frame 被拿掉、它的 process 不在了），每一種 Browser 都已經在處理（`has_pending_subframe_loads` 用的就是這些狀態）；同一個 process 的子 frame 也是等到它載入完為止。加逾時會讓慢的 iframe 在兩種模式下行為不同。

### 7. flag

預設模式下會碰到這份的只有一種情況：最上層的頁面換 process（跨網站的導覽）之後和有 opener 關係的頁面的連結。B 的好處是 OAuth 的彈出視窗在預設模式就能用；代價是 main frame 的 proxy、opener 的鏈、`postMessage` 的路由都在預設模式生效，沒有 flag 擋著，出問題時影響每個使用者，而且和路線圖「`T1` 驗收完才切」的決定不同。

## 第 1 段的設計

照「已決定的事項」第 10 條（遠端 frame 的樹在 `dom`）。1b 是 renderer 這一側，1c 是 Browser 和協定。

**`dom`**

- `RemoteWindow`（GC 物件，Blink 的 `RemoteDOMWindow` 加上 `RemoteFrame` 在樹裡的位置）：token（16 個位元組，`dom` 不認得協定的型別）、`parent`（parent 也是遠端時）、`owner`（parent 是 local 時它的 `<iframe>`）、`children`（它自己是 parent 時的子 window，照 Browser 給的順序，每一項是遠端的或這個 process 的 local root 的 window）、名字（複製來的）、`detached`（被拿掉之後：成員照沒有 browsing context 的 window 回答）、wrapper（engine 的 proxy）。
- `<iframe>` 的 `remote_frame: bool` 換成指向 `RemoteWindow` 的參照；local root 的 `Window` 多一個 `remote_parent`，local root 導覽、換 window 時由 engine 搬過去（和 `opener` 一樣），同時換掉 parent 的 `children` 裡那一格。
- `DomWindow<'gc>`：`Local(Gc<Window>)` 或 `Remote(Gc<RemoteWindow>)`；`ObjectRef::RemoteWindow`。

**`dom_api`**

- 回傳 window 的成員改回傳 `DomWindow`：`parent`、`top`、`frames[i]`、具名的子 window、`contentWindow`（`opener`、`event.source`、`window.open` 在第 3、4 段）。
- local 的 window：子 window 是樹的順序裡每個 `<iframe>` 的內容文件的 window 或它的 `RemoteWindow`；`parent` 沒有 owner 時看 `remote_parent`；`top` 一路往上，過了 local root 接著走遠端的 parent。
- 接收者是 `RemoteWindow` 的成員（跨源允許的那幾個）另外一組函式：`window`、`self`、`frames`（自己）、`length`、`frames[i]`、具名、`parent`、`top`、`closed`；`opener`、`location`、`postMessage`、`close()`、`focus()` 在之後的段落，在那之前 `location` 丟 `SecurityError`、其他的不做事。
- 遠端 parent 的子 window 的順序是 Browser 建立它們的順序（`CreateRemoteFrame`、`CreateLocalRoot` 帶「前一個兄弟」，Chromium 的 `previous_sibling_frame_token`），不是文件裡的順序：那份文件不在這個 process。

**`dom_js`**

- 遠端的 WindowProxy：`Context::new_remote(Window 的 instance template, 原本的 proxy 或沒有)`，wrap 成 `RemoteWindow`。建 `RemoteFrame` 時就建（不等第一次被問到：互換時要有地方接原本的 proxy）。
- 跨源的 interceptor（`cross_origin.rs`）的接收者可以是 `RemoteWindow`；成員的 callback（`CrossOriginMember`）在接收者是遠端的時候走 `dom_api` 的那一組。
- 互換：local → remote 把那個 frame 的 context 的 global proxy 交給 `new_remote`；remote → local 用它建新的 realm（`create_window_realm` 的 `proxy`）。
- `RemoteFrame` 的記錄拿著 `RemoteWindow`。Browser 說的 parent 的 token 還留在記錄裡，只用來找「一個 local frame 走的時候要一起拿掉的 proxy」；script 看到的樹只有 `dom` 那一份。

**Browser 和協定（1c）**

- proxy 補成整棵樹的鏡像（「已決定的事項」第 3 條）：`create_proxies_for_site_instance` 照樹的順序走整棵樹，`ensure_proxy` 替一個 frame 在一個 renderer 建 proxy（已經是它的、已經有的不建），帶 parent 和前一個兄弟在那個 renderer 的 token（local 的或 proxy 的）；新的子 frame（`DidCreateChildFrame`）在每個有它的 parent 的 proxy 的 renderer 補一個；local root 離開、而它的 renderer 在樹裡還有別的 frame 時，在那裡補一個。
- `CreateRemoteFrame` 加 `previous_sibling`（Chromium 的 `previous_sibling_frame_token`；沒有是第一個）。
- `CreateLocalRoot` 加 `replaces`（Chromium 的 `previous_frame_token`）：鏡像讓目標的 renderer 先有這個 frame 自己的 proxy，local root 在第一份文件 commit 時取代它：接手它在 parent 底下的位置和它的 global proxy（別的 frame 拿著的那個 window 變成 local 的，同源就讀得到）。commit 之前 proxy 照舊；local root 沒 commit 就被丟掉時 proxy 留著。Browser 在升格（`finish_speculative_promotion`）時把那個 proxy 從表裡拿掉，不送訊息：renderer 已經用掉了。local root 所以不用「前一個兄弟」。
- 子 frame 的節點建立時名字就是容器的 `name`（`FrameTreeNode` 的 `frame_name`）：之前要等 renderer 回報改名才有，別的 renderer 的 proxy 用名字找不到它。
- local root 被拿掉（`DestroyLocalRoot`）時，它的 window 從遠端 parent 的子 window 裡拿掉。

## 第 3 段的設計

照「已決定的事項」第 4、13、14、15 條。3a 是 `postMessage`，3b 是導覽。

**3a：送的一方**

- 遠端 window 的 `postMessage` 和 local 的走同一套參數（`WindowMessage`：訊息、`targetOrigin` 或 options、transfer list），所以序列化、port 的 ship、`ArrayBuffer` 的 detach 都在呼叫的當下做完（HTML 的順序）。成員的呼叫是 `dom_api` 手寫的一個（表的巨集替每個成員產生的那一種，接收者換成 `RemoteWindow`），`dom_js` 的 `remote_call` 在成員是 `postMessage` 時交給它。
- 呼叫的當下記下來源的 window（incumbent）和它的 origin，把訊息排進**來源的 window 自己的** posted message 佇列，標著「給哪個遠端 window」和 `targetOrigin`：那個 task 跑的時候不 dispatch，交給 host 轉送（Blink 的 `RemoteDOMWindow::SchedulePostMessage`：IPC 在之後的 task 才送，呼叫之後同一段 script 送的其他 IPC 先到 Browser）。來源的 window 那時已經沒有 browsing context 的話，來源是沒有。
- host（engine）把 `SerializedMessage` 換成能過 process 的樣子（`dom_api::TransferableMessage`：位元組、每個 transfer 的 `ArrayBuffer` 的內容、port 的個數、是不是鎖在 agent cluster），交給來源的 local root 的 `FrameClient::route_message_event`；renderer 送 `RouteMessageEvent`。

**3a：Browser**

- 核對：`source` 是送的 renderer 的 frame（已經不在的當成沒有）；`source_origin` 是那個 renderer 的鎖准的（`site_info::allows_origin`，不准是 bad message）；送的 renderer 有 `target` 這個 proxy；`target_origin` 有指定而目標最後 commit 的 origin 不同源時靜靜丟掉。
- 來源在目標的 renderer 的 token：同一棵樹裡一定有（鏡像），是它的 proxy 的。
- 送 `PostMessageEvent { target: LocalFrameToken, source, source_origin, target_origin, message }` 給目標的 local root。內容的那一塊 Browser 不看，照原樣轉（現有的大資料路徑）。

**3a：收的一方**

- 找到 `target` 的 window，再比一次 `target_origin`；建 `SerializedMessage`（位元組、新的 backing store、死的 port、鎖著的給一個沒有人在的 agent cluster，所以 `messageerror`），排進那個 window 的 posted message 佇列，`source` 是來源的 `RemoteWindow`。
- `MessageEvent.source` 可以是遠端的 window（`PostedMessage` 和 `MessageEventData` 多記一種來源）。

**3b：導覽**

- 遠端 window 的 `location`：一個遠端的 `Location`（`FunctionTemplate::new_remote_instance`），只有設 `href` 和 `replace()`；兩者都是導覽那個 frame，交給來源的 `FrameClient`（`BeginNavigation { frame: Remote(..) }`，已經有）。
- 具名的導覽（`window.open(url, name)`、`<a target>`）找到遠端的 frame 時一樣。
- `sandbox_allows_navigation` 拿 `DomWindow`；Browser 補第 15 條列的核對。

## 第 4 段的設計

2026-12-01。對照 Chromium 的 `render_frame_host_manager.cc`（`CreateOpenerProxies`、`CollectOpenerFrameTrees`、`CreateOpenerProxiesForFrameTree`）、`render_frame_proxy_host.cc`（`RouteMessageEvent`、`RouteCloseEvent`）和 Blink 的 `dom_window.cc`（`Close`）。

**Browser 記 opener**：`WebContents::opener`（哪個分頁的哪個 `FrameTreeNodeId`），`create_window_tab` 時設。Chromium 每個節點都可以有 opener（`window.open(url, 既有 frame 的名字)` 會把那個 frame 的 opener 改成呼叫的人），machopo 只有 main frame 有。

**跨分頁**（第 16 條）：`browser::Peers` 是同一個 `BrowsingInstance` 的其他分頁的可變借用，`BrowserView` 在兩個入口建好傳進去：renderer 的訊息（`on_renderer_message_for_root_with`）和導覽的事件（`on_navigation_event_with`）。它從入口一路傳到換 renderer 的地方（`replace_renderer`、`prepare_subframe_commit`）和轉送的地方（`route_message_event`、`begin_renderer_navigation`、`cancellation_windows_ended`）。其他 public 的入口（`navigate`、`reload`、`go_back`……）沒有借到別的分頁：它們當場就 commit、又換 renderer 的情況（`about:blank`）不帶 opener，記成限制。替別的分頁做事時（`with_peer`）借給它的是「其他的加上自己」。

**main frame 換 renderer**（`replace_renderer`）：`related` = 開了 `--site-per-process` 而且 `BrowsingInstance` 沒換。

| | `related` | 不是 |
| --- | --- | --- |
| 新的 renderer | 先 `create_opener_proxies`（沿 `opener` 往上收集分頁，最遠的先 `create_proxies_for_site_instance`，root 的 proxy 帶它自己的 opener 的 token），`CreateLocalRoot` 帶 `opener`；原本有這個 main frame 的 proxy 的話是 `replaces` | 什麼都不帶 |
| 離開的 renderer | 還有別的 local root（Chromium 的 `active_frame_count() > 1`）時 `DestroyLocalRoot { swap }`：原地換成 proxy，Browser 記下那個 proxy；沒有別的 local root 時那個 process 結束 | `DestroyLocalRoot`，window 對別人是 `closed` |
| 其他 renderer 的 proxy | main frame 的留著，文件裡的 frame 的刪掉 | 全部刪掉 |
| `opener` | 留著 | 清掉 |

**renderer**：`CreateLocalRoot` 和 `CreateRemoteFrame` 多 `opener: Option<FrameToken>`，引擎用 `set_frame_opener`（local root 還沒有文件時存著，第一份文件 commit 時設到 window）。`swap_local_root_to_remote`：先建 `RemoteWindow`、把以舊 window 為 opener 的都改指它（`retarget_openers`：這裡的最上層 window 和每個 proxy），再照 `destroy_local_root` 放掉，最後用舊的 global proxy 建 remote context。反方向（local root 取代 proxy）在 commit 時做同一個改指。

**和 Chromium 不同的**：back link（opener 的環）Chromium 建完 proxy 之後用 `UpdateOpener` 補，machopo 遇到已經走過的分頁就停；Chromium 的 `CollectOpenerFrameTrees` 看每個節點的 opener，machopo 只看 main frame 的。

**4b**（2026-12-01）：

- `opener = null`：`FrameNavigation::Disown` → `DidChangeOpener { frame }` → Browser 清掉 `opener`，對每個有 main frame 的 proxy 的 renderer 送 `UpdateOpener { frame, opener: None }`。只在原本有 opener 時送。
- `close()`（第 17 條）：`RemoteWindow` 多 `closing`、`opened_by_script`、`history_length`；Browser 用 `RemoteMainFrameState` 給後兩個（建 main frame 的 proxy 時、長度變了時）。`dom_api` 的 `remote_close` 照 `DOMWindow::Close` 判斷，過了就標 closing、送 `RouteCloseEvent`。Browser 的 `route_to_main_frame` 在自己的樹和借來的分頁裡找那個 proxy，不是 main frame 是壞訊息，是的話設那個分頁的 `close_requested`，`BrowserView` 處理完訊息後把它關掉。`CreateLocalRoot` 多 `opened_by_script`，換了 process 的彈出視窗的 `close()` 照樣可以（這個在預設模式也生效）。
- `focus()`（第 8 條）：`remote_focus` 只在呼叫的是目標的 opener 時送 `FocusPage`（Blink 另外准有 window interaction 權限的，machopo 沒有那個概念）；Browser 設 `focus_requested`，`BrowserView` 把分頁帶到前面。同一個 process 的情況（2026-12-01 補上）：`window.focus()` 的宣告多一個 script 看不到的可省略參數 `FocusCaller`（`window.open` 的 `WindowOpenUrl` 是同一個做法：取參數的時候記下 realm），它交給函式的是 incumbent realm 的 window；是目標的 opener 時記成 `FrameNavigation::Focus`，renderer 送 `RequestFocus`，Browser 和 `BrowserView` 走和 `FocusPage` 一樣的 `focus_requested`。`focus.length` 還是 0。
- 訊息來源的 proxy 按需補（第 18 條）：`route_message_event` 在目標是別的分頁的 frame、來源在目標的 renderer 沒有 token 時，先 `create_opener_proxies` 再 `create_proxies_for_site_instance`。
- 用名字找：`ScriptHost::related_remote_windows`（這個 renderer 裡別的 page 的 main frame 的 proxy），`chosen` 最後找它們。
- 手寫的成員呼叫要自己 `prepare_incumbent_window()`：宣告表展開的成員是靠參數的型別在 `take` 時準備的，沒有參數的 `close()`、`focus()` 不準備就拿不到呼叫的人（第一版的測試就是這樣全部不動）。

## 第 5a 段的設計

2026-12-01。草案的「port router」那一節是開工前寫的；實際做的和它不同的地方以這裡為準。

**訊息**（renderer → Browser 的五個都是 process-level，在 host 的 IO 側就處理）：

| 訊息 | 意思 |
| --- | --- |
| `ExportPort { port, peer }` | pipe 的一端第一次離開：`port` 在路上（接下來那則訊息帶著），`peer` 留下、歸送的 renderer。兩個 id 是 renderer 抽的（第 21 條），已經在表裡就是壞訊息 |
| `PostPortMessage { from, message }` | 經過 `from` 送的訊息，給和它相連的那一端 |
| `ReleasePort { port }` → `PortReleased { port }` → `PortReleaseDone { port, pending }` | 一個已經歸這個 renderer 的 port 再離開。草案只有一則 `ReleasePort` 帶著還沒處理的訊息；那樣 router 在收到之前已經送出的訊息會掉，所以改成三步：router 先停、回 `PortReleased`（同一條通道，排在它之前送的訊息後面），renderer 再把到了卻沒被拿走的（包含這段期間到的）還回去，router 把它們排在這段期間新來的前面 |
| `ClosePort { port }` | 這一端關了 |
| `PortMessage { to, message }`、`PortClosed { port }` | Browser → renderer |

**沒有「認領」**：草案的 `ClaimPort` 拿掉了。帶著 port 的訊息是 Browser 自己送到某個 renderer 的（router 轉 port 的訊息，或 UI thread 轉 window 的訊息），送出的當下它就知道 port 歸誰，不用等 renderer 說。renderer 這邊在訊息到達的那條 thread 上就替每個 id 建好 pipe（`PortBridge::expect`），router 之後的訊息有地方放；main thread 反序列化時才把頁面的那一端拿走（`import`）。

**router 的表**（`PortRouter`）：每一端記 `peer`、`home`（歸哪個 renderer）、`carrier`（在路上時誰可以帶它）、`held`（誰正在歸還）、`peer_gone`、排著的訊息。它是純邏輯的：每個呼叫回傳要送什麼、誰該被結束（`Action`），由 `PortRouting`（一個 `Mutex`，IO 側的每個 host 和 UI thread 共用）照做；送出在鎖裡面做，兩條 thread 替同一個 renderer 轉的訊息順序才是 router 決定的那個。

**權限**：renderer 只能對 `home` 是它、而且不在歸還中的 port 送訊息和歸還；只能帶 `carrier` 是它的 port；只能關和它有關的。不合的是壞訊息。表裡沒有的 id（另一端的 renderer 剛結束，這邊還沒聽說）不是壞訊息，丟掉。

**bridge**（`renderer::port_bridge`，第 23 條）：沒有自己的 thread。pipe 被寫入時叫醒它的是寫的那條 thread，它在那裡把訊息轉成 `TransferableMessage` 送出（每個 port 一把鎖，兩條 thread 經過同一個 port 送時照寫入的順序）；Browser 來的訊息在到達的那條 thread 上放進 pipe。它活得比 main thread 久（送訊息給 renderer 的人拿著 scheduler，scheduler 拿著它），所以 main thread 結束時（panic 也算，用 guard）要 `close()`：放掉它送給 Browser 的那一端，Browser 才等得到通道關閉。

**上限**（第 22 條）：每個 port 64 MiB、每個 renderer 256 MiB。超過時現在只有 Browser 的 log 有一行；頁面的 console 沒有（還沒有「Browser 對整個 renderer 發 console 訊息」的路），記成限制。

**還沒做的**：帶 `SharedArrayBuffer` 的訊息經過跨 process 的 port 是 `messageerror`；port 回到原本的 process 時不會接回本地的 pipe（訊息繞經 Browser）；router 的模型測試或 fuzz（現在是單元測試和 mutation test）。

## 第 5b 段的設計

2026-12-01。決定在 README 的第 24、26、27 條；這裡是實際做成的樣子，和給 macOS、Windows 接手時要做的事。

**三層**：

| 層 | 做什麼 | 不分平台嗎 |
| --- | --- | --- |
| `ipc` 的通道（lane） | 一塊共用記憶體從建立起屬於一對對端：Browser 建，可寫的 handle 給寫的 renderer，它說 map 好了之後唯讀的 handle 才給讀的 renderer。Browser 收到提到這塊的訊息、要送給那個讀的 renderer 時只帶編號；送給別人時複製到那條通道自己的 region | 是，除了 `Platform::create_lane`、`lane_reader` |
| Browser 的 port router | 決定哪個 port 的訊息進哪條通道，告訴寫的 renderer；port 的另一端離開前先收回、等回覆 | 是 |
| renderer 的 port bridge | 照 router 說的通道送；被收回時回覆 | 是 |

**`ipc` 的訊息**（核心自己的，`core/control.rs`）：`LaneWanted { len, lane }`（renderer 要一塊）、`LaneGranted { number, len, lane }` 加 handle（Browser 給）、`Mapped { number }`（renderer map 好了）、讀的 renderer 那邊是一般的 `Granted`（它不知道這塊是別的 renderer 寫的）、`Released`（讀完；Browser 轉告寫的 renderer）、`LaneClosed { lane }`（Browser 關；renderer 回同一則）、`Withdrawn { number }`（叫讀的 renderer 拿掉 mapping）。

**Browser 轉送時的判斷在 `ipc` 裡，不在 router**：訊息的欄位是 `protocol::RelayBuffer`（包著 `ipc::SharedBuffer`），Browser 解碼時不複製、拿著 renderer 寫的那塊；再序列化進另一條通道的訊息時，codec 問那條通道「這塊是不是通向你的對端的通道的」（`Placing::relay`），是就寫編號，不是就複製（`place_from`，region 對 region，一次）。所以 router 完全不用知道內容在哪裡；它弄錯通道、另一端剛換 renderer、訊息在 router 排過隊，結果都只是多複製一次。window 的 `postMessage`（UI thread 轉送）走同一段程式，沒有通道，所以是複製一次（原本是兩次：先複製進 Browser 的記憶體，再複製進收的 renderer 的 region）。

**router 的協定**（TLA+：`crates/ipc/tla/Lanes.tla`）：

| 訊息 | 意思 |
| --- | --- |
| `PortLane { port, lane: Some(n), serial }` | Browser → renderer：經過 `port` 送的訊息從現在起寫進通道 `n`。port 兩端各在一個（不同的）renderer 手上、都不在歸還中時，兩邊各告訴一次 |
| `PortLane { port, lane: None, serial }` | 別再用通道。renderer 回 `PortLaneLeft { port, serial }` |
| `PortLaneLeft { port, serial }` | renderer → Browser：之後經過 `port` 送的不在通道裡 |

port 的一端 P（在 renderer R）要離開時（`ReleasePort`）：另一端在 W 手上而且 W 被告知過寫給 R，router 就先送 W `PortLane { None, serial }`，記下 P 在等 `(W, serial)`，這時**還不回 `PortReleased`**；W 回覆之前到的訊息照舊交給 R（W 可能已經把它寫在 R 讀得到的地方），R 的 bridge 本來就會把 `ReleasePort` 之後到的收起來、之後還回去。W 回覆（序號要對；別的 renderer 的、別的序號的都不算）、W 結束、或 W 關掉它那一端時，才回 R `PortReleased`，接下來和 5a 一樣。W 沒被告知過（它那一端在路上、兩端同一個 renderer）就直接回。**序號**是模型找到的：讀的 renderer 結束時也會告訴 W「別再用」，那一則不等回覆；沒有序號的話，W 對它的回覆晚到，會被當成下一輪的。

renderer 這一側：bridge 的每個 port 有一把只管通道的鎖（`Bridged::lane`），送每則訊息時拿著（讀通道、送出），收回通道時也拿著（清掉、送回覆）。所以回覆之後不會有訊息寫進舊的通道。這把鎖不是排順序用的那一把（那一把在序列化時也拿著；告訴通道的是收訊息的 thread，不該等序列化）。

收訊的 renderer 先放掉訊息（告訴 Browser 讀完了）再叫醒 port 的 thread：反過來的話，回覆可能比「讀完了」先到，對方的下一則發現那塊還被佔著，就退回複製。

**通道的生命週期**：`PortRouting` 記每一對 (寫的, 讀的) 的通道編號，第一次要告訴時開（`Link::open_lane`），兩個 renderer 有一個結束時關。編號整個 router 遞增，不重複用。一對 renderer 之間所有的 port 共用一條通道。region 是 renderer 第一次發現通道裡沒有空的時才要的（那一則走複製），之後留著，算在那個 renderer 的 region 額度裡。

**還沒做的**：region 的額度不回收（第 28 條）。一個 renderer 寫的 region 合計 64 MiB（`REGION_LIMIT`，一般的和所有通道的一起算；大小是 2 的次方，所以一則 33 MiB 的訊息就佔滿），建了就留著，只有通道關掉（兩個 renderer 之一結束）才還。之後可以做的兩件：一對 renderer 之間最後一個 port 關掉時關通道（router 數每條通道有幾個 port 被告知，`close_lane` 和回覆都已經有）；額度不夠時先收回這個 renderer 其他通道裡空著的 region（要多一則收回單一 region 的控制訊息，和模型）。window 的 `postMessage` 沒有通道；router 的 fuzz。

### macOS、Windows 接手時要做的

只有平台層的兩個函式，和守它們的測試。核心、router、bridge 不用動；`Platform::create_lane` 回 `None` 時一切照舊走複製，所以可以一個平台一個平台做。

1. **`Platform::create_lane(len) -> Option<(Memory, Handle, Lane)>`**：建一塊共用記憶體；回 Browser 自己的 mapping（只讀就好）、給寫的 renderer 的 handle（要能 map 成可寫；這條通道的 `map(handle, len, true)` 要成功）、和 `Lane`（之後做讀的那個 handle 要用的東西，`Send`）。
2. **`Platform::lane_reader(lane) -> Option<Handle>`**：在**讀的 renderer 的那條通道**上呼叫，時間點是寫的 renderer 回報 map 好了之後。回給讀的 renderer 的 handle，它用 `map(handle, len, false)`。**這個 handle 無論如何寫不了那塊記憶體**是整件事的根基：
   - macOS：同一個 memory object 做兩個 memory entry，一個有寫入權限、一個沒有（`mach_make_memory_entry_64` 帶不同的 `VM_PROT`；現有的 `create(len, false)` 已經做了「自己可寫、給對方唯讀」）。`Lane` 可以就是那個唯讀的 send right（或做它要用的東西）。要確認的假設：唯讀的 entry 不能被拿來 map 成可寫，也不能拿它再做出可寫的 entry（K2 的 macOS 欄已經有同類的測試，補一個「同一塊另有可寫的 entry 存在時」的）。
   - Windows：handle 是送的一方 duplicate 進收的 process 的（通道的 `write`，照 Browser 這一份的權限），所以平台層只準備權限對的 handle：`create_lane` 從 kernel 給的第一個 handle 複製一個有 `FILE_MAP_READ | FILE_MAP_WRITE` 的給寫的、一個只有 `FILE_MAP_READ` 的當 `Lane`，第一個在 `create_lane` 裡就放掉，`lane_reader` 原樣交出（和 macOS 一樣）。原本寫的是 `Lane` 帶著 section 的 handle、`lane_reader` 才做唯讀的；做的時候（2026-12-02）改成一起做好：權限是 handle 的，早做晚做一樣，晚做的話 Browser 要拿著全部權限的 handle 直到讀的一方拿到。要確認的假設：只有 `FILE_MAP_READ` 的 handle 不能 `DuplicateHandle` 出更大的權限、不能重開（K2 的 Windows 欄有同類的測試）；實測成立，另外 copy-on-write 做得到、寫的是讀的一方自己的複本（`crates/ipc/soundness.md` 的 K2）。
   - 兩個平台的唯讀都是 handle 的，不是整個物件的，所以不需要 Linux 那個「等寫的先 map」的順序；但核心一律等 `Mapped`，不用為此分支。
3. **測試**：平台的單元測試照 Linux 的兩個寫（`a_lanes_region_is_written_by_whoever_mapped_it_before_its_reader_had_it`：寫的寫了讀的讀得到、讀的各種方式都寫不了）；`crates/ipc/tests/it/process_channel.rs` 加一個跨 process 的（三個 process：host、寫的 child、讀的 child；現有的 `a_child_cant_map_to_write_what_the_host_sends_it` 是兩個 process 的版本）。`crates/shell/tests/it/site_per_process.rs` 的 `oopif_message_port_carries_large_messages_multi_process` 現在只在 Linux 上檢查「真的走了通道」（`cfg!(target_os = "linux")`），做好的平台加進去。
4. **文件**：`crates/ipc/soundness.md` 的 K2 那一列自己平台的欄（現在寫「還沒做」）、「還守不住的」裡「通道只在 Linux 上有」那一條；`crates/ipc/README.md` 的平台那一節；`docs/limitations.md` 的 `MessageChannel` 那一條（「macOS 和 Windows 上還全部是這樣」）。
5. **檢查**：那個平台的 `cargo test -p ipc`、`cargo test -p shell --test it message_`、mutation test（`mutants-5b.toml` 裡平台無關的不用重跑；替自己的平台層加幾個）。

## remote context 的驗證

2026-12-01，Linux（Fedora 45，x86_64），V8 152（fork 的 `c01e88b` 加上暫時的兩個綁定，本機 `ci.py v8` 編的，沒有 commit、沒有發 release）。一個暫時的 `bindings` 測試：global 的 template 有 access check（一律拒絕）和一個回答 `intercepted:<名字>` 的具名 getter，另一個 context 拿著那個 global proxy（`w`）。

| 步驟 | 結果 |
| --- | --- |
| local（context A 的 global），從另一個 context 讀 `w.x` | `intercepted:x`（security token 不同，走 handler） |
| local → remote：`NewRemoteContext(template, global_object = A 的 proxy)` | 回傳的就是原本的 proxy（`strict_equals`，script 裡 `w === w2`）；不用先 `DetachGlobal`（V8 自己 detach） |
| 讀 remote 的 `w.x` | `intercepted:x`；`typeof w` 是 `object`，`String(w)` 丟 `TypeError: no access`（`Symbol.toPrimitive` 這類要由 handler 回答，現有的 `cross_origin.rs` 已經處理） |
| remote → local：`Context::New(global_template, global_object = 那個 proxy)` | 新 context 的 global 還是同一個 proxy；新的 realm 能跑、是空的（舊 realm 的 `x` 不在） |
| 從另一個 context 讀 local 的 `w.y` | token 不同時 `intercepted:y`，設成相同的 token 之後是 `5`（真的是那個 realm 的 global） |
| 再 local → remote | 還是同一個 proxy；token 相同也走 handler（remote 沒有 context，一律不過 access check） |
| 一開始就是 remote（不給 `global_object`），再 → local | 同一個 proxy |
| `FunctionTemplate::NewRemoteInstance`（`Location` 用的） | 讀成員走 handler（`intercepted:href`） |

結論：A 的做法成立，WindowProxy 的身分在 local 和 remote 之間來回都保得住，access check 的 handler 在兩種狀態下是同一組。綁定是 `binding.cc` 的兩個 glue（各一個呼叫）和 Rust 的兩個包裝，約 50 行。

## WPT

在 `--site-per-process` 下才分到不同 process 的是 `not-web-platform.test`（`get-host-info` 的 `NOTSAMESITE`）；`www1.web-platform.test` 這類只是不同 origin、同一個 process。清單裡的 `webmessaging/`、`html/browsers/windows/`、`html/cross-origin-opener-policy/` 有 15 個檔案用到跨網站的 host。要看的目錄：

- `webmessaging/`（清單裡已經有 48 行）；
- `html/browsers/windows/`、`html/browsers/the-windowproxy-exotic-object/`、`html/browsers/origin/cross-origin-objects/`（後兩個還不在清單裡，不用 flag 也可以先加）；
- `html/cross-origin-opener-policy/` 的 `popup-*-with-cross-origin`（預期「preserved」的那幾種要有 opener）；
- `html/browsers/browsing-the-web/` 裡等 iframe `load` 的。

實際跑的結果（2026-12-02）在 `progress.md`：這幾個目錄加上 `workers/` 和 iframe 的，在 `--site-per-process` 下和預設模式比；兩個還不在清單裡的目錄加進去了。

## 風險

- **身分的互換**：2026-12-01 驗證過，見下面的「remote context 的驗證」。
- **`dom` 裡 window 的兩種型別**：改的地方多（`source`、`opener`、`parent`、`top`、`frames`、具名查找），第 1 段先把型別改完，之後各段才不會到處補。
- **router 的狀態機**：搬家和 crash 交錯的情況用模型測試（`ipc` 已經有的那一類）或 fuzz 守。
- **和 `I1`、`I2` 的衝突**：`protocol/src/renderer.rs`、`browser/src/web_contents.rs`、`renderer/src/render_thread.rs` 兩邊都會加訊息和處理；每段 merge 前 rebase，`focus()` 的分工先講好。
