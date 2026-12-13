# RFC 0211 的細節：現況的盤點和各瀏覽器的做法

`README.md` 的選項根據的事實放在這裡：今天的程式怎麼做（「現況」），Chromium、Firefox、WebKit 怎麼做（「各瀏覽器的做法」）。

## 現況

2026-12-14 在 `main`（`847d0eed`）上讀的，沒有跑。讀法：以 [RFC 0203](../0203-process-boundary-roadmap/README.md) 的 `audit/`（2026-12-12 在 `5df1f78d` 上讀的）當候選，逐條對今天的程式確認。讀的人是這次開的子代理，其中幾條我自己抽查過，都對：

- frame 被拒之後 Viz 的 sink 卡住；
- BeginFrame 的警告會一再記；
- 焦點交接沒有逾時，而且交接期間整個分頁的輸入都排起來；
- `NavigationCancellationWindowEnded` 什麼時候送；
- `--single-process` 關分頁時的 join；
- DevTools 暫停時跑哪幾個佇列；
- `send_over_in_lane` 把 Refused 回報成 `Ok`。

標「推」的是從程式推出來的，連後果也沒有實測；其餘是讀到的。行號是大約。

### 送的結果

`ipc` 的 `Link::send` 如實回報 `Refused` 和 `Gone`。上面那一層把 Refused 改成成功：

| 位置 | 被拒（Refused）時呼叫的人看到 | 通道已關（Gone）時 |
| --- | --- | --- |
| `protocol::control_channel::send_over(_in_lane)` | `Ok(())`，記一行 `error!` | `Err(ChannelGone)` |
| `BrowserSender::send`、`RendererSender::send/deliver`、`CompositorSender::send/deliver`、`CompositorFrameSinkSender::send` | `Ok` | 各自的 `…Gone` |
| Browser 的包裝（`RendererHandle::send…`、`RenderProcessHost::send_process/send_to_root`、`site_instance.rs`） | 看不到 | 只記 `warn!`，回傳 `()` |
| 帶 data pipe 的訊息送到已經關掉的通道 | `Placing::pipe` 用 `.ok()?` 吞掉 `PipeOpened` 的 `Gone`，編碼失敗，報成 Refused，再被上一列改成 `Ok` | — |
| `let _ = …send`（K1 的 `#[expect]` 舊債） | 丟掉 | 丟掉 |

`let _` 的舊債：browser 59 處、renderer 145、compositor 9、viz 4。

Browser 看送給 renderer 的結果只有 5 處：上面 4 個包裝（只記 log），加上字型 thread 的一處。字型 thread 在檔案送不出去時要補一個空的 `FontFiles`，但它只在 `Gone` 時觸發，而那時補的也送不出去；Refused 讀成 `Ok`，所以這條退路在它要防的情況下永遠不觸發。

### 等回答的請求

**renderer 的同步等待**都走 `sync_wait`（`base/src/sequence_manager.rs`），沒有逾時，只在三種情況放棄：

- scheduler 關掉；
- 收到 `Shutdown`／`Unload`（IO thread 設的）；
- `sync_call_of` 的那個 local root 收到 `DestroyLocalRoot`。

晚到的回答留在 `replies` 裡不清。Browser 不在時，renderer 在 Unix 上自己結束。

| 請求 | 請求或回答被拒時 | 對方不在時 | 逾時 |
| --- | --- | --- | --- |
| 字型的 4 種 | 有界，不會被拒 | renderer 結束 | 無 |
| `GetCookies`／`CookiesEnabled` | `url` 沒有上限，被拒就等到 `Shutdown`（推） | network service 不在時 `done` 被丟掉、不呼叫，和它的文件寫的「給空字串」不符（推：只在 Browser 結束時） | 無 |
| `OpenStorageArea` | 固定大小 | 退役的 root 回拒絕 | 無 |
| `CreateNewWindow` | url、name、post_data 沒有上限，被拒就等到 `DestroyLocalRoot`（推） | UI 在同一輪回答 | 無 |
| main thread 的同步 XHR | 請求和回答都沒有上限，**永遠等**（回答被拒已實測） | 經過 net，net 有 60 秒的讀取逾時 | 無 |
| `importScripts`、worker 的同步 XHR、dedicated worker 的主 script | 同上，等到 worker 被終止；主 script 的那種，建立它的頁面沒有 `error`（推） | — | 只有 `xhr.timeout` |

**renderer 非同步地等**：

| 請求 → 回答 | 被拒時 | 逾時 |
| --- | --- | --- |
| `BeginNavigation` → `CommitNavigation` | url、post_data 沒有上限，frame 一直是 loading（推） | 無 |
| `FetchResource` → `ResourceResponse` | 整個 body 的回答被拒：`load`、`error` 都不觸發；`ReceivedRedirect` 被拒：Browser 這一側的載入停住 | 無 |
| blob 的 `Read` | 固定大小，Browser 一定回答或結束 renderer | — |
| IndexedDB 的 `Open`／`Databases` | `OpenSuccess` 帶整個 schema，被拒時 `open()` 不結束，之後同一個資料庫也一樣，Browser 留著孤兒連線，之後的 versionchange 連 `blocked` 都沒有（推） | 無 |
| WebSocket 的 `Open` | url 沒有上限，停在 CONNECTING；之後的 `Close` 和 `Abort` 都是壞訊息 | 無 |
| `ConnectSharedWorker` | url、name 沒有上限，被拒時沒有 `error` | 無 |
| `ShowPopupMenu` → `PopupMenuClosed` | 結果不帶選單的編號，套到當時開著的選單；下一次 show 會取代它 | 無 |

**Browser 等 renderer**：

| 請求 → 回答 | 被拒時 | 對方不在時 | 逾時 |
| --- | --- | --- | --- |
| `CommitNavigation` → `DidCommitNavigation` | url、history、frame 的名字、body 沒有上限，被拒就一直等到新的導覽或 frame 被拿掉 | 清掉 | 無 |
| `NavigationCancellationWindowEnded`（Browser 扣著回應等它） | renderer 這一側的 root 已經不在就不送；Browser 已經退役那個 root 時被丟掉 | 只處理那個 renderer 自己的 frame；它在別的地方開始的導覽**永遠被扣著** | 無 |
| `DidFinishLoad` → 上一層的 `load` | `failed_subresources` 沒有上限、只用來記 log，被拒時上一層的 `load` 永遠不觸發 | crash 有通知，卡住時永遠 | 無 |
| 同文件的 traversal（`controller.pending`） | 被拒或沒有 root 時不回答 | renderer 不在的路徑不清它，之後 `back()`、`forward()` 的位置算錯 | 無 |
| port 交接（`PortLaneLeft`／`PortReleaseDone`，IO thread 扣著那個 port 的訊息） | `pending` 沒有上限，被拒時一直扣著，到 64 MiB 關掉 | 放掉 | 無 |
| shared worker 啟動 | `CreateSharedWorker` 被拒就停在啟動中，client 沒有 `error` | client 被拒 | 無 |
| 焦點交接（`AdvanceFocus`） | 固定大小 | root 不在就往上一層走 | **無**；交接期間**整個分頁的輸入**排進一個沒有上限的佇列（`input_router.rs` 的 `focus_advance_queue`） |
| 貼上 | 有上限 | 放掉 | 2 秒，只在視窗而且沒有 `--automation` |
| `HitTestAt` | 回答是 `let _` | 清掉 | 200 ms，只在視窗而且沒有 `--automation` |
| 輸入的 ack | ack 全是 `let _`；照順序對、沒有編號 | 排空 | 無 |
| `RequestVisualState` | 回答 `let _`；frame 被拒時 Viz 等不到 token，**永遠** | 換 renderer 時清掉不回答 | automation 無，headless 30 秒 |
| WebDriver、DevTools 的命令 | 命令和回答沒有上限，被拒就永遠 | 回 dropped 或 `TARGET_CLOSED` | driver 只有 `executeScript` 有 30 秒 |
| `Unload` | 不等回答 | — | 500 ms |

**compositor 和 Viz 之間**：

| 請求 → 回答 | 被拒或丟掉時 | 逾時 |
| --- | --- | --- |
| `BeginFrame` → frame 或 `DidNotProduceFrame` | 見下 | 無；沒回答的在 1 秒時記 log，之後每次對別的 client 發都重新記 |
| GPU 的 swap ack | GPU 卡在 present 時，有新的 frame 之後所有 client（包含 Browser 的 UI）都拿不到 BeginFrame | 無 |
| copy output（截圖） | Viz 不在時永遠不回答 | 無 |

**守規矩的 renderer 就會碰到的連鎖**：一個 frame 被通道拒絕時，`draw_and_submit` 照樣兌現它的 swap promise，但 Viz 那個 sink 的 `pending` 永遠不清。那個 sink 從此拿不到 `BeginFrame`，等那個畫面的輸入 ack 和 visual state 都不會來，要換一個新的 sink 才恢復。

### 編號和已有的失敗的路

第 2 段開始時（2026-12-14）在 `0211`（`35281a08`）上讀的，讀的人是那時開的子代理，沒有跑。每一種請求接上哪一條失敗的路在 `README.md` 的「已決定的事項」第 8 條。

**編號**：今天各是各的計數，同一個數字在 Browser 那一側靠種類和 `worker` 分開（`render_process_host.rs` 的 `LoadKey`）。

- `call_ids`：一個 renderer 一個，main thread 和 worker 共用。字型、cookie、storage、`CreateNewWindow`、main thread 的同步 XHR 用它。
- `loader::next_request_id`、`next_begin_navigation_id`：每條 thread 一個（thread-local）。
- worker 的 `last_request`：每個 worker 一個。
- blob 的讀、WebSocket、`BroadcastChannel`：一個 renderer 一個；blob 的讀的編號和 WebSocket 送 blob 時的讀共用。
- IndexedDB 的請求、transaction、cursor：每個 isolate 一個（`dom_js` 的 `IdbState`）。
- dedicated worker 用隨機的 token；`SharedWorker` 的 `client_id` 用 `next_worker_id`。
- 沒有編號的：`ShowPopupMenu`（一個 local root 一格，新的取代舊的）、`RequestIdleFrame`（照 local root）、輸入的 ack（照順序）。
- Browser 這一側：導覽、visual state、hit test、焦點交接和剪貼簿的 token 各是每個分頁一個計數；port 交接的 serial 每個 storage partition 一個；WebDriver 的編號是 client 給的；CDP 的編號在 JSON 裡。

**換過去時要注意的**：

- 同步的回答不經過 task 的佇列（`post_reply`），`RequestFailed` 也要走它，等的 thread 才醒得過來。
- worker 的同步載入（同步 XHR、`importScripts`）在 worker thread 上用 `tasks.next` 等，只認同一個編號的 `ResourceResponse`；`RequestFailed` 要放進同一個篩選。
- `text` 把字型的回答永久記住，包括「沒有」，所以失敗之後一直是「沒有這個字型」。失敗只在 Browser 不在或被拒時發生，被拒的下次也一樣被拒，所以不改（Chromium 也把失敗的 fallback 記到 process 結束）。
- 載入的回答可以只到一半：收到 head 之後 `fetch()` 已經 resolve、XHR 的 `readyState` 已經前進，失敗要變成「完成時出錯」。串流和不串流的載入等的訊息不一樣。
- IndexedDB 的 `open()` 有中間的回答（`Blocked`、`UpgradeNeeded`）；`CommitTransaction` 沒有直接的回答，由 `TransactionComplete` 或 `TransactionAbort` 結束。
- `CreateNewWindow` 回 `Created` 時，Browser 已經建好分頁和 local root，renderer 同步建 page；之後的失敗要關掉那個分頁（推）。
- commit 之前 Browser 已經改了 frame tree、loader 和 speculative 的 host，失敗要照 `discard_speculative` 退回去（推）。
- 好幾個 renderer 的處理只在 `active_root` 找得到時回答（`HitTestAt`、`RequestVisualState`、WebDriver、`DeliverClipboardPaste`），找不到時今天什麼都不送。
- `NavigationCancellationWindowEnded` 不是回答：失敗時放掉扣著的 commit，不是讓導覽失敗（推）。
- IndexedDB 的 `versionchange`：失敗當成 `close_connection`，不是當成 ack（推）。
- WebDriver 今天的 `webdriver_dropped` 是「安全的話再送一次」，和失敗的意思不同。
- 截圖的 `Reply` 和 Viz 的 `CopyOutputRequest` 都沒有 `Drop`；Viz 先不在時被丟掉，CDP 的命令永遠沒有回答（推）。

### Browser 的 thread 等 renderer

| 等待 | thread | 逾時 |
| --- | --- | --- |
| `RenderProcessHost::shutdown`（關分頁、`Drop`） | UI | renderer 是 process 時 5 秒。**`--single-process` 時直接 join renderer 的 thread，沒有期限也不打斷 script：頁面的 script 在跑迴圈時關分頁，UI thread 永遠卡住** |
| Browser 結束時的 `wait_for_shutdown` | UI | 2 秒 |
| `end_after_unload` | 自己的 timer thread | 500 ms 加最多 5 秒；thread 開不起來時改走上面那個沒有期限的 |
| `BrowserWindow::shutdown` join Viz | UI | 無；Viz 的 `make_surface` 反過來等 UI，結束時剛好重建 surface 可能互等（推） |

renderer 的同步呼叫和 UI 等它之間沒有找到互等：

- UI 每次等 renderer 之前都先送 `Shutdown` 或 `Unload`，renderer 的 `sync_wait` 先放棄。
- 字型、cookie、同步 XHR 不經過 UI。
- `CreateNewWindow` 和 `OpenStorageArea` 經過 UI：UI 在有期限的等待裡時，開視窗的一方跟著等（最多 5 秒）；`--single-process` 下 UI 卡在上面那個沒有期限的 join 時，它永遠等。

### DevTools 停在斷點

巢狀迴圈只跑 DevTools 和 Rendering 兩個佇列；在 rAF 或 ResizeObserver 的 callback 裡停住時只跑 DevTools。

- Browser、輸入、timer、Canvas 的佇列都停住。
- 同步的回答不經過佇列，照樣收得到。
- `CommitNavigation` 和 WebDriver 的命令排在 Browser 的佇列裡，等到繼續；Browser 和 driver 都沒有期限，除了 `executeScript`。
- `Unload`／`Shutdown` 會結束暫停。
- 輸入：compositor 照樣捲動；`InputRouter` 沒有 ack 的期限。
- 沒有任何 hang 的偵測。

### Browser 替 renderer 留的東西

| 項目 | 以什麼為鍵 | 怎麼減 | 超過時 | renderer 結束時 |
| --- | --- | --- | --- | --- |
| `ipc` 排著沒送的 256 MiB | 每條通道的每個方向 | 鎖底下手動記 | 關掉通道，排著的全部丟掉 | 跟著通道 |
| region 64 MiB | 每條通道 | 手動；只有 lane 關掉時減 | 退回放在訊息裡 | 跟著通道 |
| blob 的記憶體 256 MiB | **整個 partition**，不分 renderer | `BlobLease` 是 RAII；renderer 手上的只是參照計數，不記位元組 | `OutOfMemory`，blob 變 `Broken`，不殺 | 放掉它的參照，別人還拿著的不釋放 |
| blob 同時讀 64 個 | renderer | `ActiveTaskGuard`（RAII） | `TooManyConcurrentReads` | 取消 |
| port router：每個 port 64 MiB、每個送的 renderer 256 MiB | port、送的 renderer | 手動 | 只記 warn、兩端關掉；`PortReleaseDone` 那條路只加不比 | 關掉相關的 port |
| port 直接寫進收的 renderer 的通道 | — | — | 不經過任何預算，撞到的是收的一方的 256 MiB | — |
| WebSocket：每個 renderer 255 條，每條雙向各 2 MiB | renderer、連線 | `ActiveSocket` 的 Drop（RAII） | 條數超過回關閉；額度超過是壞訊息 | 全部中止；收的時候 tungstenite 照樣先組完整則（最多 64 MiB） |
| `BroadcastChannel`：每個 renderer 4,096 個 | renderer | 手動 | 不登記、不報錯；沒有位元組的預算，對別的 renderer 每個接收者各送一份 | 清掉 |
| DOM storage：每個 area 約 10 MiB | area，不是 renderer | — | 回失敗、不殺；寫入的批次不合併 | 只放掉開著的 area |
| IndexedDB：每個操作 64 MiB | — | — | 沒有磁碟配額；`put` 別的 process 的 blob 時先整個讀進 Browser，不算 blob 的預算 | 放掉暫存的 |
| `net` 的 `collect` | — | — | **沒有上限** | 每個載入呼叫 `client_gone`；`keepalive` 的繼續跑 |
| `createObjectURL` 的內容 | 建立它的 renderer | — | **不算 blob 的預算**，個數也沒有上限 | 撤銷 |
| Viz 的 shared image | FrameSinkId（local root），不是 process | 手動 | 不建、只記 error，renderer 不知道（推） | 一個 renderer 有幾個 local root 就有幾份額度（推） |

**跨 process 轉手**：位元組只記在 partition 這一層，renderer 手上只有參照計數，沒有「這筆記在誰的帳上」。A 建立的 blob 經過 `postMessage`、port、`BroadcastChannel`、`history.state` 交給 B，在途時由 IO thread 拿著一個 lease；A 結束時只放掉 A 的參照，B 拿著的照樣活著。

### 佇列滿和 renderer 結束

**Browser 送給 renderer 的佇列滿**：

1. `ipc` 關掉通道，排著的丟掉。
2. IO thread 的 `ChannelHost::gone` 把 `QueueFull` 和壞訊息當成同一件事，送出 `BadMessageReason::Channel`。
3. UI 記「a renderer sent a bad message; ending it」並結束它。
4. 對外：`targetCrashed` 的 `status` 是 `"killed"`，`badMessageReason` 是 `"Channel"`。

`Channel` 這個理由在 K1 的窮舉表裡是 `LegacyPending`，備註只寫了大小和巢狀深度，沒有寫佇列滿也算。而佇列滿可能是別的 renderer 造成的：`BroadcastChannel`、port 直接寫進收的一方。

**renderer 送給 Browser 的佇列滿**：

1. 那則訊息丟掉，送的一方拿到 `BrowserGone`。
2. renderer 只記一行 debug，在 Unix 上當場以結束碼 0 結束。Windows 上不當場結束：送 `Shutdown` 給 main thread，main thread 卡在 script 裡時等 Browser 200 ms 後 kill（推）。
3. Browser 看到的是對方關掉，記一行 info，對外是 `"normal"`、`errorCode` 0。分頁照樣當成當掉。

K2 的幾個情境（`port-messages-queued`、`post-messages-at-once`、`canvases-every-frame`）的預期都是 `renderer-gone:page:normal`。兩個方向都沒有背壓：`ipc` 的 `Sender::queued()` 在 `ipc` 外面沒有人用。

### `--single-process`

renderer 送給 Browser 的訊息是搬過去的（crossbeam 的 unbounded），Browser 送給 main thread 的進 `MainThreadScheduler` 的 `VecDeque`，compositor 那條也是 unbounded。

- **沒有 128 MiB 和 256 MiB 的檢查**：不會被拒，也不會因為佇列滿結束，記憶體一直長（推）。
- 沒有 region 和 lane；frame 直接交給 Viz，release build 裡沒有人檢查。
- Browser 自己的上限照樣有：port router、blob、`BroadcastChannel`、DOM storage、WebSocket。
- 結束時 `status` 是 `None`，對外報成 `"crashed"`。

### 和 2026-12-12 的盤點不一樣的地方

- 「BeginFrame 沒回答，Viz 只在 1 秒後記一次警告」：警告會一再記；卡住的只有那個 sink；漏了「frame 被拒就會卡住」這個原因。
- 「扣住 commit 等 `PortReleaseDone`」：扣住的是那個 port 的訊息，不是導覽的 commit；只在 `PortReleaseDone` 被拒時才卡住。
- 200 ms 的 hit test 退路和 2 秒的貼上逾時只在視窗而且沒有 `--automation` 時才有。
- 10 個 100 MiB 的 `createObjectURL()`：release build 上 renderer 活著、Browser 的記憶體長，只有 debug build 上 renderer 自己結束（K2 的 `object-urls-at-once` 情境）。
- 因為壞訊息結束的現在一律是 `"killed"`（K2 之後）。
- 「沒有上限的佇列」那張表少了五條：給 Viz 的 frame 和 Viz 給 GPU 的、`--single-process` 時 renderer 送給 Browser 的、字型的、content settings 的、cookie 資料庫的。`sanity.py` 的只能變短的清單只認零參數的 `unbounded()` 這幾種寫法，winit 的 proxy、`VecDeque`、`Vec` 的批次都抓不到。

## 各瀏覽器的做法

2026-12-14 從三個專案的 `main` 讀的：Chromium（`chromium/chromium`）、Firefox（`mozilla-firefox/firefox`）、WebKit（`WebKit/WebKit`），用 `gh api` 讀檔案。讀的人是這次開的子代理；每一條註明檔案，行號是大約。標「憑記憶」的沒有對原始碼，「沒找到」是讀了相關的檔案、搜過相關的目錄沒有看到。

### 送不出去、對方不在、回答的一方不回答

| 情況 | Chromium（Mojo 的 bindings） | Firefox（IPDL） | WebKit（`IPC::Connection`） |
| --- | --- | --- | --- |
| 送的時候就送不出去 | callback 被丟掉、**不呼叫**；由 disconnect handler 處理（`interface_endpoint_client.cc`） | 生成的程式當場以 `SendError` reject（`lower.py` 的 `sendAsync`）；actor 還能送、通道在關的途中丟掉的，之後以 `ActorDestroyed` reject | handler 以預設值（`T{}` 或 `unexpected(E{})`）被呼叫（`Connection.cpp` 的 `sendMessageWithAsyncReply`、`cancelReply`） |
| 等的時候對方關掉 | 先跑 disconnect handler，等著的 callback 丟掉、不呼叫（`NotifyError`） | 每個 actor 先 `RejectPendingResponses(ActorDestroyed)` 再 `ActorDestroy`（`ProtocolUtils.cpp`） | `cancelAsyncReplyHandlers()` 以預設值呼叫每一個（`invalidate()`） |
| 回答的一方沒回答就丟掉 | 關掉回答一方的 pipe，請求的一方看到 disconnect；DCHECK build 先檢查（`responder_thunk.cc`、`proxy_to_responder.cc`） | resolver 的解構送出 `ResolverDestroyed` 的 reject（`ProtocolUtils.cpp` 的 `~IPDLResolverInner`） | `CompletionHandler` 的解構只在 debug build assert，release 什麼都不送，請求的一方等到連線失效（`CompletionHandler.h`）；訊息根本沒被處理時才送 `CancelAsyncReply` |
| 「每個請求都有結果」靠什麼 | 呼叫的人自己設 disconnect handler，或用 `WrapCallbackWithDefaultInvokeIfNotRun`（憑 `bindings/README.md`） | 生成的程式保證 | 連線失效時全部取消；沒回答的靠 debug build 的 assert |
| 這一層在哪 | bindings，不在 Mojo 的 core | IPDL 生成的程式和 `ProtocolUtils` | `IPC::Connection` |

Mojo 一個介面一條 pipe，所以「關掉回答一方的 pipe」只影響那一個介面；machopo 一個 renderer 一條控制通道，關掉就是結束整個 renderer。

### 每一種請求失敗時頁面看到什麼

第 2 段開始時（2026-12-14）讀的：Chromium（`98a88a4f`）、Firefox、WebKit 的 `main`，用 `gh api` 讀檔案；讀的人是那時開的三個子代理。Chromium 的三條我自己抽查過，都對：`render_frame_impl.cc` 的 `CreateNewWindow` 失敗時回 `nullptr`；`idb_factory_client.cc` 被丟掉時給 `AbortError`；`xml_http_request.cc` 把 cancellation 當成 `abort`。

這裡的失敗指對方不在或通道斷掉，各家的通用規則在上一節。另外：
- Firefox 的 PContent 斷掉時 content process 直接結束，頁面看不到；下表是單一個 actor 斷掉或送不出去的情況。
- WebKit 在 Cocoa 上，同步送給 UI 失敗時 web process 直接結束。
- Chromium 綁在 IPC 通道上的介面（`NavigationClient`、`LocalFrameHost`）在回答被丟掉時不關，等的一方永遠等。

| 請求 | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 字型 | 退回下一個字型、最後的字型；失敗的 fallback 記到 process 結束 | 跳過那個字型；全部都不能用時當掉 | 不經過 IPC（系統字型在 web process 裡） |
| 讀 `document.cookie` | `""`，下次重新連 | 不問（cookie 是推過來的） | `""` |
| `navigator.cookieEnabled` | 不問（設定是推過來的）；`CookieJar::CookiesEnabled` 失敗時是 `false` | 不問 | `false`，記到文件結束 |
| localStorage、sessionStorage | 當成空的、不丟；寫入只在本地，之後丟掉 | 丟 `NS_ERROR_FAILURE`（不是 DOMException） | 當成空的、不丟；寫入當成成功 |
| `window.open` | `null`，不消耗 activation | `null` | `null` |
| 同步 XHR、`importScripts` | `NetworkError` | `NetworkError` | `NetworkError`（`file://` 例外） |
| `new Worker()` | Worker 的 `error`；Browser 回答前斷線時沒有事件 | Worker 的 `error` | Worker 的 `error` |
| 頁面開始的導覽 | 丟掉，頁面照舊；太長的 URL 變成 `about:blank#blocked` | 頁面照舊，只有某些錯誤碼出錯誤頁 | 當成 Ignore，頁面照舊 |
| `fetch()`、XHR、`<img>`、`<script>` | ERR_ABORTED：`fetch()` 是 `TypeError`，XHR 觸發 `abort`，`<img>`、`<script>` 觸發 `error` | `fetch()` 是 `TypeError`（body 中途是 `AbortError`），XHR、`<img>`、`<script>` 觸發 `error` | `fetch()` 是 `TypeError`，XHR、`<img>`、`<script>` 觸發 `error` |
| blob 的讀 | 拿到大小前斷線時永遠等，之後是 `NotReadableError` | `FileReader` 是 `NotReadableError`；`blob.text()` 拿到截斷的資料 | `NotReadableError`；`blob.size` 變成 0 並記住 |
| IndexedDB | `open()`、`deleteDatabase()` 是 `AbortError`；`databases()` 和請求永遠等 | 大多沒有事件，永遠等 | 全部 `UnknownError`，連線觸發 `close` |
| WebSocket | `error` 再 `close`（1006） | actor 斷掉時沒有事件 | `error` 再 `close`（1006）；已經 `close()` 的只有 `error` |
| `SharedWorker` 連線 | Browser 回報失敗時 `error`；斷線時沒有事件 | 同 Chromium | 沒有事件 |
| `<select>` 的選單 | 停在開著，下一次點擊被吃掉 | 停在開著 | 停在開著 |
| 讀剪貼簿 | 同步的讀是 `""`；`navigator.clipboard.readText()` 永遠等 | `NotAllowedError` | `NotAllowedError` |
| commit | renderer 不在：ERR_ABORTED，不出錯誤頁；回答被丟掉：30 秒後「沒有回應」 | 載入丟掉；當掉的分頁或 iframe 顯示當掉的畫面 | 新的 process 不在：原本的頁面留著；原本的不在：通知 client，沒處理就重新載入 |
| 同文件的 traversal | renderer 不在：丟掉，不改走跨文件；回答被丟掉：一直留著 | 失敗被忽略，什麼都不發生 | 照當掉的路，重新載入 |
| 轉址等 renderer | 子資源的：renderer 不在時 ERR_FAILED；導覽的轉址不等 renderer | 沒查 | 沒查 |
| port 交接 | 靜靜關掉（`close` 事件沒有出貨） | 靜靜關掉 | 靜靜關掉 |
| shared worker 啟動 | 啟動前：每個 client `error`；啟動後：沒有事件 | 開不起來時 `error`；啟動前死掉：沒有事件 | 重新啟動 worker，沒有事件 |
| `versionchange` | 連線關掉，升級繼續 | 同 Chromium | 同 Chromium |
| DevTools、WebDriver | 當掉時 `targetCrashed`；換 process 時可能跑 script 的命令失敗，其他的再送 | 以 `AbortError` 拒絕；Marionette 最多再試 10 次 | 移除 target；`evaluateJavaScriptFunction` 報成成功、結果是空字串 |
| 輸入的 ack、hit test | ack 沒有預設值，等 hang 的偵測；hit test 5 秒逾時後送給上一個知道的 target | 沒查 | 沒查 |

### 同步的呼叫

| 項目 | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| renderer 對 Browser 的同步呼叫的期限 | 無（`SyncHandleRegistry::Wait`） | child 無；parent 有 500 ms，但只在 hang monitor 有證據時才真的放棄 | `sendSync` 預設無限；UI 對 web process 的 `sendSyncToProcessContainingFrame` 預設 1 秒 |
| 對方不在時誰叫醒等的人 | peer closed 時 `SignalSyncMessageEvent()`，`SyncWatch` 回 false（`multiplex_router.cc`） | IO thread 設錯誤並 `Notify`，`Send` 回 `DisconnectedDuringSend`；child 設了 abort-on-error 時 IO thread 直接結束 process | `connectionDidClose` 叫醒等的 thread，回 `InvalidConnection`；web process 的同步送失敗（包括逾時）時自己以 0 結束 |
| 怎麼避免 Browser 和 renderer 互等 | Browser 完全不對 child 做同步呼叫（`SyncCallRestrictions::DisallowSyncCall()`，DCHECK build 檢查）；回答一律非同步 | IPDL 的編譯器不准 parent 對 child 送一般的 sync，只准 `[Nested=inside_sync]`；等的時候照巢狀層級分派 | 等的時候照樣分派對方的同步訊息；UI 只在處理這類訊息時才把自己的同步訊息標成可插隊；UI 自己的等待都有上限 |
| 誰審查同步訊息 | 憑記憶：IPC 的審查 | 每一個同步訊息要列在 `sync-messages.ini`，由 IPC 的人審 | 沒查 |

### Browser 等 renderer 的期限

| 等待 | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| commit | 30 秒，處理程序被 block 時暫停計時；到了報「沒有回應」，不結束也不放棄（`navigation_request.cc`） | 沒找到 | 沒找到；`ResponsivenessTimer` 只量到「開始處理載入」 |
| unload、beforeunload、關分頁 | 500 ms，到了當作答應了，繼續 | beforeunload 1 秒，到了繼續 | `tryClose` 50 ms，到了照樣關 |
| 輸入沒有 ack | 桌面 15 秒（Android 5 秒），再 ping 1 秒；到了報「沒有回應」，跳出對話框讓使用者選等或結束（`RESULT_CODE_HUNG`） | 慢的 script 10 秒，通知使用者，停的是 script 不是 process | 3 秒，通知 embedder；web process **不結束**（只有沒有頁面的 worker process 會） |
| 焦點交接 | 沒有回答（送了就不管） | 每個動作有編號，過時的不理；沒有期限 | 沒找到期限 |
| BeginFrame 沒有回答 | 沒回答的到 10 個時降到每秒 1 個，到 100 個停送；不結束（`begin_frame_tracker.h`） | 不由 parent 等；content 這一側自己節流 | 畫面的等待 250 ms（Cocoa）或 500 ms（GTK、WPE），逾時一次之後不再等，直到對方回答 |
| port 交接 | 沒找到（port 是 Mojo 的 pipe） | 沒有期限；在途的訊息沒有上限地緩衝 | 沒查 |
| DevTools 停在斷點時 | 只要接著 debugger 就不報「沒有回應」，也不跑 commit 和 beforeunload 的期限；unload 的期限照跑（`ShouldIgnoreUnresponsiveRenderer`） | 沒有專門的檢查；巢狀迴圈每跑一個 task 就重設慢 script 的計時（推） | 沒有專門的檢查；暫停時 run loop 照轉（推：ping 照樣回答） |

### 每個 renderer 的帳

| 項目 | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| 每個 process 沒完成的載入 | 2,700 個（`NetworkContext::kMaxOutstandingRequestsPerProcess`），超過的以 `ERR_INSUFFICIENT_RESOURCES` 失敗，不殺 | 沒找到；只有合計 900 條連線、每個 server 6 條 | 沒找到上限 |
| `keepalive` | 合計 2,048 條、每個 top-level frame 256 條、512 KiB | 沒查 | 沒查 |
| blob 的記憶體 | **全域**：64 位元桌面 2 GiB，超過的寫到磁碟（磁碟的 10%）；兩者都放不下的那個 blob 壞掉（`ERR_OUT_OF_MEMORY`），不殺；沒找到照 process 分的 | 沒有上限（全域和每個 process 都沒有） | 沒有上限；每個 `NetworkSession` 一個 registry |
| A 建立、交給 B、A 結束 | 參照計數：B 拿著就活著，不記在任何 process 的帳上；在途時 A 結束則那個 blob 壞掉（`ERR_SOURCE_DIED_IN_TRANSIT`） | parent 先複製一份，之後屬於 parent | 參照計數，不記在任何 process 的帳上 |

三家都沒有「每個 renderer 的位元組預算」。它們讓大的資料不留在 Browser（Chromium 的 data pipe、Firefox 的 stream、WebKit 的 mmap），剩下的用個數的上限。

### 通道斷掉時 child 怎麼做、Browser 怎麼分類

| 項目 | Chromium | Firefox | WebKit |
| --- | --- | --- | --- |
| child 看到通道斷掉 | 結束碼 0（`TerminateSelfOnDisconnect`，理由是 unload 卡在 V8 裡會一直轉） | `_exit(0)`（`QuickExit`） | `EXIT_SUCCESS`；IPC 的 work queue 上另外裝一個，防 main thread 卡住 |
| Browser 怎麼分類 | 結束碼 0 是 `NORMAL_TERMINATION`，所以 child 自己結束的看起來是正常的；Browser 自己結束的換成它給的結束碼（`RESULT_CODE_HUNG`、`RESULT_CODE_KILLED_BAD_MESSAGE`） | 沒有收到 Goodbye 就斷是 `AbnormalShutdown`，要 minidump | 意料之外的關閉一律 `Crash`；Browser 自己結束的帶理由（`ProcessTerminationReason`：記憶體、CPU、沒有回應、壞訊息……） |
| 「沒有回應」和「壞訊息」分開嗎 | 分開：沒有回應是可以恢復的狀態，使用者選結束才結束；壞訊息立刻結束 | 分開：hang 的通知可以只停 script | 分開；`Unresponsive` 這個理由在讀到的檔案裡只用在 network 和 GPU process |
| 因為積壓結束 | 沒找到 | 沒找到 | Cocoa 上 UI 收某個 web process 的訊息、沒處理的到 50,000 則時結束**送的**那一個，不帶理由（推：之後報成 `Crash`） |
