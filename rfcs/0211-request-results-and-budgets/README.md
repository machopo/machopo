# RFC 0211：送不出去的要有結果

- 開始日期：2026-12-14
- 狀態：✅ 已完成：2026-12-15（驗收和做過的檢查在 [`progress.md`](progress.md)）
- 路線圖：[RFC 0203](../0203-process-boundary-roadmap/README.md) 的 A1（`roadmap.md` 的「軌道 A：把結果做對（不改資料怎麼走）」）；依賴 K1（[RFC 0204](../0204-process-boundary-checks/README.md)），驗收用 K2（[RFC 0205](../0205-boundary-stress-suite/README.md)）的壓力測試
- 細節：[`details.md`](details.md)（今天的程式的盤點，和 Chromium、Firefox、WebKit 的做法）

## 摘要

讓跨過 process 邊界的每一個請求都有結果：送的函式不再把「被拒絕」回報成功；一個「等回答的請求」的型別，在送不出去、對方不在、回答的一方沒有回答就丟掉時，等的一方都收到失敗，同步和非同步的都一樣；Browser 等 renderer 而沒有期限的幾個地方補上期限，期限到了不結束 renderer，只記成「沒有回應」；跨 process 的焦點交接照 Chromium 不再扣住輸入；佇列滿時照樣關掉通道，但記成「沒有回應」而不是壞訊息，renderer 自己結束時留下原因；Browser 替每個 renderer 留的位元組有一份預算表，先用在 `net` 收齊還沒送的 body 和 blob 上。請求和回答的協定有一個 TLA+ 模型。

## 動機

RFC 0203 的性質 2（每一個請求都會結束）和規則 2（有結果）、3（預算）。`details.md` 的盤點（2026-12-14）找到的：

- `protocol` 的 `send_over` 把 `ipc` 的 `Refused` 改成 `Ok(())`，上面的每一層都跟著以為送到了。被拒的請求沒有人知道，等它的一方永遠等下去：128 MiB 以上的 `<img>` 的 `load` 和 `error` 都不觸發，同步 XHR 讓 main thread 永遠等，`CommitNavigation` 被拒時 frame 一直是 loading。
- renderer 的同步呼叫（`sync_call`）看不到送的結果：送的 closure 沒有回傳值。
- 回答的一方沒有回答的義務：Browser 這一側好幾個回答是 `let _`，丟掉的回答沒有替代。
- 守規矩的 renderer 就會碰到的連鎖：一個 frame 被通道拒絕，Viz 那個 sink 從此拿不到 `BeginFrame`，那個畫面的輸入 ack 和 visual state 也不會來。
- 跨 process 的焦點交接沒有期限，交接期間整個分頁的輸入都排在一個沒有上限的佇列裡：交接的對象卡住，整個分頁就不收輸入。
- `--single-process` 時關一個 script 在跑迴圈的分頁，UI thread 永遠卡住（直接 join renderer 的 thread，沒有期限、不打斷 script）。
- Browser 送給 renderer 的佇列滿時記成壞訊息（`BadMessageReason::Channel`），而佇列滿可能是別的 renderer 造成的；renderer 自己的佇列滿時以結束碼 0 結束，只記一行 debug，Browser 報成「正常結束」。
- Browser 替 renderer 留的位元組只有幾個子系統各自的上限，`net` 收齊的 body 沒有上限；blob 的 256 MiB 是整個 partition 共用的，一個 renderer 可以用完。

### 目標

1. 送的函式照實回報「這一則被拒」和「通道已關」。
2. 每一種等回答的請求（renderer 等 Browser、Browser 等 renderer，同步和非同步）在送不出去、對方不在、回答的一方丟掉、回答被拒時，等的一方收到失敗，頁面看到規範的錯誤。有一個 TLA+ 模型。
3. Browser 等 renderer 的地方都有期限或失敗的路，或者不再等；期限不結束守規矩的 renderer，DevTools 停在斷點時不誤判；Browser 的 UI 和 IO thread 不同步等 renderer。
4. 佇列滿記成「沒有回應」；renderer 因為通道而結束時留下原因。
5. 每個 renderer 的預算表型別；`net` 收齊的 body 和 blob 先用它；壓力測試讀得到帳上的數字。

### 不在範圍內

- 讓太大的內容**成功**（Chromium 做得到的那些）：不走串流的載入改走 data pipe 是 B1，renderer 送給 Browser 的大內容是 B2，renderer 之間的是 B4，給 Viz 的像素是 B5。這份只讓它們有結果（失敗），不讓 renderer 因此被結束的也是 B 軌道。
- 沒有回答的通知被拒時怎麼辦：A2、A4 和 B 軌道讓它們在送之前就不超過上限；這份讓被拒看得到，不逐一修。
- Browser 裡不跨 process 的等待：GPU 卡在 present 時的 swap ack、結束時 join Viz。它們不是 renderer 造成的，寫進 `docs/limitations.md`。
- 其他子系統（port router、WebSocket、`BroadcastChannel`、DOM storage、Viz 的 shared image）搬進預算表：它們各有自己的上限，之後改到它們的子 RFC（B4、B5、C2）再搬。
- 視窗裡「網頁沒有回應」的對話框：「沒有回應」先只記 log 和 automation 的事件。
- 晚到的回答以外的「跟著主人結束」：A3。

### 預計解決的 `docs/limitations.md` 條目

- 「網路」的「放不進一則訊息（128 MiB）的內容沒有結果」：改成有結果（失敗），「Chromium 在這幾項都成功」留著，等 B1、B2。
- 「網路」的「不走串流的載入……沒有大小上限」：收到一則訊息放得下的量就停、每個 renderer 合計有上限；改寫。
- 「隔離」的「正常的頁面會讓 renderer 被 Browser 結束的情況」的 (1) 和最後的結束碼那句：改成記成沒有回應、結束碼說得出原因；結束本身留給 B 軌道。

## 設計概要

給之後改這部分程式的人：

- **送**：`send` 回傳 `Result<(), SendError>`，`SendError` 是 `Gone`（對方不在了，之後的都送不到）或 `Refused`（這一則送不出去，通道照舊）。`Refused` 照舊記一行 error。
- **請求**：要等回答的訊息經過請求的型別送，拿到一個「還沒回答」的編號；收到回答或失敗時結束。回答的一方拿到一個 `Responder`，回答就交出去；沒有回答就被丟掉、或回答被拒時，自動送一則固定大小的「失敗」。renderer 的同步呼叫一樣：送不出去當場回失敗，失敗到了和回答到了一樣叫醒等的 thread。
- **頁面看到的**：`fetch()` 是 `TypeError`，同步 XHR 和 `importScripts` 丟 `NetworkError`，`<img>` 和 `<script>` 觸發 `error`，IndexedDB 的 `open()` 觸發 `error`，WebSocket 觸發 `error` 和 `close`；每一種列在第 2 段。
- **期限**：導覽 30 秒沒有 commit、輸入 15 秒沒有 ack 時，那個 renderer 記成「沒有回應」，不結束（Chromium 的做法）；`BeginFrame` 不再送，沒有回答的那個 sink 記一行 warn。renderer 停在 DevTools 的斷點時不記「沒有回應」。
- **焦點交接**：Tab 走到別的 process 的 iframe 時，原本有焦點的元素先 blur，Browser 轉送之後不等、不扣輸入；鍵盤照 Browser 當時的 focused frame 送，對方回報焦點落地之後才換（Chromium 的做法）。交接期間打的字落在原本的文件上；測試在 Tab 之後要等焦點落地再打字。
- **佇列滿**：Browser 照樣關掉通道、結束那個 renderer，log 和 automation 說的是「沒有回應：佇列滿」，不是壞訊息；renderer 自己的佇列滿時以一個專門的結束碼當場結束（三個平台都是）。
- **預算**：`RenderProcessHost` 為每個 renderer 建一份預算表，記帳拿到一個 `Charge`，`Charge` 被丟掉時還回去；超過時那個請求失敗（載入是網路錯誤，blob 是壞掉的 blob），不結束 renderer。automation pipe 讀得到每個 renderer 每一項現在、最高的量和上限。

## 詳細設計

### 第 1 段：送的結果

- `ipc`：`Placing::pipe` 不再用 `.ok()?` 吞掉 `PipeOpened` 的 `Gone`，通道已關時照實回 `Gone`。
- `protocol`：`send_over(_in_lane)` 回傳 `Result<(), SendError>`，`SendError { Gone, Refused }`；`Refused` 照舊記一行 error。`BrowserSender`、`RendererSender`、`CompositorSender`、`CompositorFrameSinkSender` 跟著改；`--single-process` 的 `Way::Local` 只會回 `Gone`。
- 讀送的結果的地方逐一決定 `Refused` 怎麼辦：暫時把四個 sender 的 `send` 換成每個方法都標 `#[deprecated]` 的型別，由編譯器列出每一處（盤點時估計約 90 個，列出來是 58 處，正式程式 12 處，其他在測試裡；`let _` 照樣編得過，不列）。等回答的請求在第 2 段換成請求的型別；通知照舊記 log，修它的是 A2、A4 和 B 軌道。`let _` 的舊債照舊。
- Browser 的包裝（`RendererHandle::send…`、`RenderProcessHost::send_process/send_to_root`）把 `Refused` 和 `Gone` 分開記，不再都說「renderer is gone」。
- compositor：`LayerTreeFrameSink::submit_compositor_frame` 回傳送出去了沒有；送不出去的 frame 不算畫了（swap promise 收到「沒畫」，輸入照舊對著上一個畫出來的文件），`BeginFrame` 回 `DidNotProduceFrame`。原本被拒的 frame 讓 Viz 一直等那個 `BeginFrame` 的回答，那個頁面再也拿不到 `BeginFrame`。字型 thread 的回答被拒時改送空的 `FontFiles`，renderer 不再永遠等（第 2a 段換成 `Responder`：renderer 收到 `RequestFailed`，當成沒有這個字型）。

### 第 2 段：請求和回答

- **型別**（`protocol` 裡自己的檔案，模型描述的就是它）：
  - 請求的一方：「編號 → 等的人」的表（非同步的在等它的 thread 上、每一種各一張，就是原本記著它的那一張；同步呼叫的在 scheduler 的 `SyncReplies`，決定 9）。`send` 先登記再送，送不出去當場從表裡拿掉、回失敗；收到回答或 `RequestFailed` 時拿掉、交給等的人；通道結束、`DestroyLocalRoot` 或等的一方放棄時，把相關的全部失敗或拿掉。晚到的回答找不到就丟掉。
  - 回答的一方：`Responder<R>`，從請求做出來，記著編號和請求原本的路由（local root、worker）。`respond(reply)` 消耗它；被拒時改送 `RequestFailed { reason: ReplyRefused }`。沒有回答就被丟掉時，`Drop` 送 `RequestFailed { reason: Dropped }`。回答之前的部分（轉址、回應的 head）用 `send_part`，被拒時和回答被拒一樣；請求的一方不再等（取消、載入的 client 不在）或回答走了別的路（導覽在別的 renderer commit）時用 `forget`，不送東西。
  - `RequestFailed` 兩個方向各一則，固定大小：`RendererMsg::RequestFailed { id, worker, reason }` 和 `RendererHostMsg::RequestFailed { id, owner, reason }`，`worker` 和 `owner`（`Ui`、`Ports`、`IndexedDb`）是收的一方交給等它的 thread 用的。`reason`：送不出去、對方不在、回答的一方丟掉、回答被拒。
- **編號**：一個方向一個空間。renderer 這一側原本是每條 thread 自己的計數（`loader::next_request_id` 是 thread-local，同步呼叫的 `call_ids`、blob 的讀、worker 各有一個），換成整個 renderer 一個 atomic 的計數（`RequestIds`，在 main thread 的 scheduler 上）；Browser 這一側是每個 renderer 一個（`RenderProcessHost` 建立，送給那個 renderer 的 UI thread、IO thread、port router 和 IndexedDB 共用，決定 12），`InputRouter`、visual state、WebDriver、port router 原本各自的計數拿掉。
- **同步呼叫**：`sync_call(_of)` 的 `send` 回傳送的結果，被拒時當場回 `Err`；IO thread 收到 `RequestFailed` 時和回答一樣交給 `sync_wait`。呼叫的地方（字型、cookie、storage、`CreateNewWindow`、同步 XHR）各自把 `Err` 變成頁面看到的失敗。
- **Browser 等 renderer 的**：commit、`NavigationCancellationWindowEnded`、同文件的 traversal、shared worker 啟動、`RequestVisualState`、`HitTestAt`、WebDriver 的命令放進 Browser 這一側的表；`RendererGone` 時把那個 renderer 的全部失敗，包括它在別的 frame 開始的。
- **Browser 裡的回答**：`net` 的 `send_cookies` 的 `done` 和 automation 的每一個命令的 `Reply`（`Responder<Outbox>`，路由是命令的 id 和 session）用 `Responder` 的同一個保證：被丟掉時回失敗，client detach、斷線和 renderer 的回答照原樣轉出去時 `forget`。原本只說截圖的 `Reply`，換的時候每一個命令的都換了：沒回答就被丟掉的命令都回錯誤。
- **實作時決定沒寫到的幾處**：
  - IndexedDB 的編號 0 的 backfill 是 renderer 自己的步驟，沒有人等它的回答：Browser 給它的回答的一方只送回答、被丟掉時不說失敗（`AnswerWay::Backfill`）；它送不出去或失敗時，由它的 transaction 的中止讓 `open` 失敗。
  - 導覽的時間窗的結束（`NavigationCancellationWindowEnded`）不屬於哪一個 local root，每一個分頁都聽到、各自用 (renderer, 編號) 找：原本屬於發起的 local root，那個 local root 在時間窗的 task 跑之前就不在時（iframe 導覽最上層之後，Browser 拿掉它的 local root 的訊息先到），結束不會送，被導覽的 frame 扣到那個 renderer 不在為止。
  - 叫 writer 停的 `PortLane` 也帶編號：它沒回答時交回的訊息也一樣永遠等。失敗時關掉 writer 自己那一端；它的另一端在路上，到了之後先收到交回的、再收到 `Closed`。
  - `unload()`、`abandon()` 放掉的 host 補送一個 `RendererGone`：之後 Browser 不轉它的訊息，原本靠它的通道結束告訴等的一方的，聽不到了。
  - main frame 的 commit 失敗時不回到原本的文件：main frame 沒有 speculative 的 host，換 renderer 在送 commit 之前就做了，分頁停在新的 renderer、停止載入（`docs/limitations.md`）。
  - 分頁當掉時的 WebDriver 指令先不送，換 renderer 時由 `WebContents` 交回，照一般的規則重送或失敗（原本送給已經不在的 renderer，shell 在換 renderer 時自己重送）。`BrowserView` 不再把 `IdleFrameReady` 轉給觀察者：沒有人用，帶編號之後也對不上。
- **換過去的順序**：先從 `protocol` 窮舉每一種請求和它的回答（`request_id` 之外用別的名字的也算：導覽、IndexedDB、WebSocket、blob 的讀、shared worker），列成表，再逐一換；每一種一個反面測試。表和每一種失敗時頁面看到什麼在「已決定的事項」第 8 條，原本的編號和失敗的路在 `details.md` 的「編號和已有的失敗的路」。分三小段：
  - 2a：型別、兩個方向各一個編號、模型和它的指紋、`test.py tla`；renderer 的同步呼叫（字型、cookie、storage、`window.open`、同步 XHR、worker 的同步載入）換過去。
  - 2b：renderer 非同步等的換過去，分三段（決定 9、10、11）：2b1 是統一的編號、`RequestFailed` 找到它的表、`Responder` 回答好幾則、載入（包括 worker 的）和導覽；2b2 是 blob、WebSocket、`SharedWorker` 的連線、`<select>` 的選單；2b3 是 IndexedDB，包括 transaction 的編號改成每個 client 各自的。
  - 2c：Browser 等 renderer 的，和 Browser 裡的兩個回答，分兩段（決定 12）：2c1 是 Browser 的編號、`RendererHostMsg::RequestFailed`、renderer 那一側的 `Responder`、`RendererGone` 送給每一個分頁，和導覽、port 交接、shared worker 啟動、IndexedDB 的 `versionchange`；2c2 是 visual state、idle frame、`HitTestAt`、貼上、WebDriver、CDP 和截圖的 `Reply`（決定 13）。
- **模型**：`protocol` 的 `tla` 目錄裡的「請求和回答」：兩端、一條有上限的通道（會拒絕、會滿、會關）、回答的一方會丟掉、等的一方會放棄；也有回答之前的部分、`forget`、不等前一個結束就發下一個的請求和兩個方向，等的一方有好幾張表（失敗交給每一張，只有等那個編號的那一張會動）。不變式：每一個請求恰好一個結果（`OneResult`）；拿到的是自己的回答（`OwnResult`）；等的一方不等不會來的回答（`NoWaitForNothing`）；表裡只有還在等的（`TableHoldsOnlyWaiting`）；thread 結束時表是空的（`EmptyWhenClosed`）；部分不結束請求（`EndsWithResult`）。模型開頭記著它描述的程式的 SHA-256，`sanity.py tla` 檢查（決定 7）。「Browser 的 UI 不等 renderer」不在模型裡，是第 3 段做到的、寫進 `docs/architecture.md` 的規則。
- **斷言**：不變式由構造保證（同步呼叫的表只經過 `SyncReplies` 的方法改，`Responder` 只能消耗一次），由單元測試和模型守著；debug build 斷言每一種的表登記時同一個編號不登記兩次，和還在表裡的請求收到轉址時它的 local root 一定在。「每一筆只拿掉一次」沒有斷言：放棄之後晚到的回答找不到那一筆是正常的，拿掉的地方分不出「拿第二次」和「晚到」；一筆只拿得到一次由 map 本身保證。

### 第 3 段：期限和沒有回應

- **「沒有回應」**：`RenderProcessHost` 上的狀態，進入和恢復各記 log，送 automation 的 `Machopo.targetUnresponsive { targetId, reason }`（`reason` 是 `input` 或 `commit`）和 `Machopo.targetResponsive { targetId }`，給有 frame 在那個 renderer 的每一個分頁；逾期的那個回答到了才恢復。renderer 停在斷點和繼續時各告訴 Browser 一則，停著時不進入、期限不算（決定 16）。
- **期限**：commit 30 秒、輸入的 ack 15 秒，到了進入「沒有回應」，回答到了恢復；視窗、automation 和 headless 都開，三個 event loop 照 Browser 的下一個期限醒來（原本只有視窗的會），不開新的 thread。送不出去的輸入事件當場從 `in_flight` 拿掉，當成沒有處理的 ack。`BeginFrame` 不再送：Viz 的 `UNANSWERED`（1 秒）的 warn 改成每個 sink 各記一次（決定 16）。
- **焦點交接**：renderer 這一側 Tab 走到別的 process 的 iframe 時先 blur（`dom_api` 的 `focus.rs`），Browser 轉送 `AdvanceFocus` 之後不等；拿掉 `InputRouter` 的 `focus_advance_queue`、扣住的 ack 和交接期間 `input_in_flight` 不歸零；鍵盤照 Browser 當時的 focused frame 送，對方報焦點落地之後才換。`MAX_FOCUS_ADVANCE_HOPS` 照舊（它防的是互相丟來丟去的迴圈，不是等）。Browser 留著交接的狀態，新的 Tab 取代進行中的那一次；`AdvanceFocus` 用 renderer 的編號和 `Responder`，失敗當成從那個 local root 走出去；`input_in_flight()` 不算交接，`Machopo.waitForInputHandled` 和測試另外等交接結束，`Input.dispatchKeyEvent` 不等（決定 15）。從子 frame 的 local root 走出去時，只在有上一層（parent 在別的 process）時清掉焦點：main frame 也清的話，headless 和測試的頁面（不接 `TakeFocus`）按 Tab 走到底時焦點會不見，Blink 也只在 Browser 會接走焦點（`CanTakeFocus`）時清。目標被拿掉（iframe 從文件移除）時，交接直接結束、不從 parent 接著走：拿掉 iframe 的 script 自己決定焦點，Chromium 這時也只是丟掉訊息。
- **關分頁時不等 renderer 結束**（決定 14、16）：`RenderProcessHost::shutdown` 照 `unload` 先 `let_go`（其他分頁當場聽到 `RendererGone`：交給 thread 之後 Browser 就不轉它的訊息，不 `let_go` 的話等它的永遠聽不到），送 `Shutdown` 就返回，剩下的（process，或這個 process 裡的 thread）交給 `Ending`、在一條自己的 thread 上結束，和導覽離開時同一條路（`end_in_background`，`unload` 也走它；`Ending` 留著通往 renderer 的 sender，unload 的 handler 不因為通道關掉而被切斷）：分開的 process 等 5 秒再 kill；`--single-process` 的 thread 每 10 ms 打斷一次 script，2 秒後留下。Browser 結束時不等它們。`WebContents::shutdown` 回傳 `RenderersEnding`（那些 thread），shell 丟掉不等，看關掉之後的 process 或 profile 的測試 `join` 它（原本回傳 renderer 的 thread 有沒有 panic，交給 thread 之後拿不到）。之後 Browser 的 UI 和 IO thread 不等 renderer 的回答、也不等它結束（Browser 自己結束時除外），寫進 `docs/architecture.md` 的「Process 的邊界」。
- **佇列滿**（決定 5、14）：IO thread 的 `ChannelHost::gone` 把 `QueueFull` 和壞訊息分開，UI 結束 renderer 時帶「佇列滿」而不是 `BadMessageReason::Channel`；`termination_status` 報 `killed` 和 `queueFull: true`。renderer 的 `ChildHandler::gone` 收到 `QueueFull` 時三個平台都以結束碼 7（`QUEUE_FULL_EXIT`）當場結束，Browser 照結束碼報 `abnormal` 和 `queueFull: true`（Windows 上 7 對應成 `abnormal` 放在 `windows_exit_status`，各平台都跑它的單元測試：放在 `termination_status` 時 Linux 上測不到，POSIX 上非 0 本來就是 `abnormal`）；兩種都記 warn。
- **`--single-process`**：不檢查一則訊息和佇列的上限，`docs/limitations.md` 加一條。
- **分三小段**（決定 14）：3a 是佇列滿和 `--single-process` 不檢查上限的那一條；3b 是焦點交接和 `AdvanceFocus` 的結果；3c 是期限、「沒有回應」、`BeginFrame`、送不出去的輸入事件和關分頁時不等。

### 第 4 段：預算表

- **型別**：`base::budget` 的 `Budget` 是一項的上限、現在的量、最高的量（三個 atomic，加減用 checked，失敗不動帳）；`try_charge(bytes) -> Result<Charge, OverBudget>`，`empty_charge()` 先拿一個 0 的、`Charge::grow` 再加（body 一塊一塊來），`Drop` 時還。`browser` 的 `RendererBudget` 是一個 renderer 的兩項：`bodies`（上限是那個 renderer 的 channel 佇列能放的 256 MiB，收齊的 body 接著放進去）和 `blobs`（256 MiB）。`RenderProcessHost` 建立，IO thread 那一側拿一份；`net` 和 `blob_storage` 只看到 `Arc<Budget>`，不知道是哪一個 renderer 的。
- **`net`**：收齊整個 body 的 `fetch_with_options`、`fetch_with_redirects_and_options`（和包著它們的 `fetch_with_body`、`fetch_with_redirects_and_body`）和 `blob:` 的載入多一個 `Option<Arc<Budget>>`：只有收齊整個 body 的載入用它，所以是參數，不放進串流的載入也用的 `LoadOptions`。`collect` 每收一塊記一次帳，超過一則訊息放得下的量（`MAX_WHOLE_BODY_BYTES`，128 MiB 扣掉信封）或這一項的上限就停、載入以 `ERR_INSUFFICIENT_RESOURCES` 失敗；`Charge` 在交出結果之後才丟，所以帳一直記到結果送出去。`blob:` 的載入知道長度，開始讀之前一次記滿，超過就當場失敗；`MAX_DRAIN_BYTES` 是同一個訊息的上限。記在哪一個 renderer 身上照決定 17：renderer 自己的非串流載入、`blob:` 的載入、它要的 SharedWorker 的 script；導覽的 `blob:` 不記。
- **blob**：`DEFAULT_PARTITION_MEMORY_BUDGET_BYTES` 改成 1 GiB，每個 renderer 的份額 `RENDERER_BLOB_MEMORY_BUDGET_BYTES` 256 MiB。`register_from_renderer`、`register_bytes_for`（整份送進訊息的 blob、`BroadcastChannel` 的）帶著建立的 renderer 的表，partition 的合計和那個 renderer 的份額都放得下才登記，不然是壞掉的 blob；`Charge` 放在 entry 裡，entry 釋放（沒有人拿著）時還。預算在每次登記時帶著，不是 renderer 連上 blob 的 context 時交過去：整份送進訊息的 blob 和 `BroadcastChannel` 的不經過 renderer 的那一份登記。`register_items`、`register_bytes` 照舊不記，留給 Browser 自己建立的；IndexedDB 讀出來的是 `register_reader`，不算記憶體。
- **automation**：`Machopo.getRendererBudgets` 回每個 renderer（id、pid、`ended`）每一項現在、最高的量和上限。Browser 對每一份表留一個 `Weak`，renderer 結束之後還有東西記在上面的照樣列出。`scripts/boundary` 結束時讀，照決定 17 判斷 `budget:<項目>:over` 和 `budget:<項目>:held`。`over` 只有記帳出錯時才會出現（超過上限的記帳被拒，最高的量不會超過上限），留著當記帳的檢查。

### 測試

- 每一種請求一個反面測試：K2 的假的 renderer 讓請求被拒、對方不在、回答的一方丟掉，等的一方收到失敗；頁面看得到的寫成 K2 的情境（現在記成預期的那幾個改成新的結果）。
- TLA+ 模型照 `ipc` 的模型的做法：照原樣檢查一次，再把每一部分拿掉各檢查一次，每次都要找到列好的反例。debug build 的斷言見第 2 段的「斷言」。
- 期限用假的時鐘測：到期之前沒有動作、到期時記、停在斷點時不記。
- 預算表的加減和上限有單元測試，加上對著模型窮舉短的操作序列和多 thread 同時記帳的測試（決定 17，不加 property test 的依賴）。
- 每段結束跑 `test.py boundary`（RFC 0203 的「已決定的事項」第 16 條）和 mutation test；第 2 段改到的協定跑 `test.py tla`。
- 效能：第 1、2、4 段結束時跑 K2 的熱路徑計數（成功的路上訊息數不變）和 `bench.py ipc`（吞吐量不變）。

### 分階段

1. **送的結果**：決定 1。
2. **請求和回答**：決定 2、7、8、9、10、11、12。先列出每一種請求（從 `protocol` 的訊息窮舉，不從情境），再逐一換過去；分成 2a、2b（2b1、2b2、2b3）、2c（2c1、2c2）三小段（「詳細設計」的第 2 段）。
3. **期限和沒有回應**：決定 3、5、6、14、15、16。分成 3a、3b、3c 三小段（「詳細設計」的第 3 段）。
4. **預算表**：決定 4。和 2、3 互不相依。

## 缺點

- 送的結果多一種錯誤，讀送的結果的地方（58 處，正式程式 12 處）要決定被拒時怎麼辦。
- 每一種請求要換成新的型別，連同它的反面測試；請求的編號從各自的計數改成一個方向一個。
- 「沒有回應」的期限是新的計時器，要用假的時鐘測，而且要避開 DevTools 和 automation 的忙碌的機器。
- 焦點交接照 Chromium 之後：Tab 穿過空的或當掉的 iframe 回到同一個頁面時，多一次 blur 和 focus；交接期間打的字落在原本的文件上（Chromium 也是）；靠著扣住輸入的測試要改成等焦點落地。
- 預算表用 `Arc` 和 atomic：`net` 的 future 要是 `Send`，blob 的 lease 在哪條 thread 丟掉都可能。
- blob 的合計上限變大，Browser 替 blob 留的最多從 256 MiB 變 1 GiB。

## 理由和其他做法

各決定的選項和比較在「已決定的事項」。不做的話：K2 的情境裡「永遠等」和「renderer 被當成壞訊息結束」的那幾個一直是預期；B 軌道各份要各自發明失敗的路。

## 先例

完整的對照在 `details.md` 的「各瀏覽器的做法」。摘要：

- **送不出去**：Chromium 和 Firefox 對太大的訊息讓送的 process 當掉，WebKit 回報失敗；三家都不回報成功。
- **每個請求都有結果**：Firefox 最完整（送不出去當場 reject、actor 結束時全部 reject、resolver 沒回答就被丟掉時送 reject）；Chromium 靠 disconnect 和呼叫的人自己包 callback，回答的一方丟掉時關掉那條 pipe（一個介面一條，machopo 一個 renderer 一條，不能照做）；WebKit 連線失效時以預設值呼叫，回答的一方丟掉只在 debug build 檢查。
- **期限**：三家的 renderer 對 Browser 的同步呼叫都沒有期限；Browser 的 UI 都不同步等 renderer（Chromium 禁止、Firefox 的編譯器擋、WebKit 自己的等待有上限）。Chromium 的 commit 30 秒、輸入 15 秒到了報「沒有回應」，不結束；DevTools 接著時不報。焦點交接三家都不等。
- **預算**：三家都沒有每個 renderer 的位元組預算：大的資料不留在 Browser，剩下的用個數的上限（Chromium 每個 process 2,700 個載入）。blob 三家都用參照計數、不記在 process 的帳上；Chromium 有全域 2 GiB 加磁碟。
- **佇列滿和結束的原因**：三家的 child 看到通道斷掉都以 0 結束；都不因為積壓結束收的一方；「沒有回應」和「壞訊息」都分開。

## 已決定的事項

2026-12-14 確認：

1. **送的錯誤分成 `Gone` 和 `Refused` 兩種**：`send_over` 和各個 `…Sender` 回傳 `SendError`，`Gone` 是對方不在了、之後的都送不到，`Refused` 是這一則送不出去、通道照舊；K1 的 `must_use` 逼著每個送的地方看結果。`ipc` 帶 data pipe 的訊息碰到已關的通道照實回 `Gone`（今天 `Placing::pipe` 吞掉 `Gone`、報成 `Refused`）。處理送的結果的約 90 個地方各自決定被拒時怎麼辦；217 個 `let _` 照舊兩種都丟（今天也是），`send_over` 的 error log 照舊，被拒不會無聲無息。不選把被拒當成通道已關：改得最少，但呼叫的人以為對方不在了、會停下別的事（今天 Browser 的包裝記的就是「renderer is gone」），而且分不出「這一則太大」和「renderer 結束了」。不選被拒就結束送的一方（Chromium 和 Firefox 對太大的訊息讓送的 process 當掉）：Browser 送給 renderer 的被拒就要結束 renderer，違反性質 1。三家都不把送不出去回報成成功（WebKit 回報失敗）。
2. **等回答的請求兩邊都有保證（Firefox 的做法）**：請求的一方有一張還沒回答的表，送不出去時當場失敗，對方不在時全部失敗；回答的一方拿到一個 `Responder`，沒有回答就被丟掉、或回答被拒時，自動送一則固定大小的 `RequestFailed`。一起確認的四點：
   - 一個方向一個編號空間，各一則通用的 `RequestFailed { id, reason }`（送不出去、對方不在、回答的一方丟掉、回答被拒）。今天的編號各是各的計數（`loader::next_request_id`、blob 的讀、同步呼叫的 `call_ids`、worker、`InputRouter`），改成一個。不選每一種回答各加一個失敗的變體、編號照舊：要加約 20 個變體，`Responder` 也要對每一種回答各一份。
   - 同步和非同步用同一張表。`sync_call` 的送改成回傳結果，被拒當場失敗；放棄等的請求（`DestroyLocalRoot`、關閉）從表裡拿掉，晚到的回答找不到就丟掉（今天留在 `replies` 裡不清，原本列在 A3）。
   - Browser 這一側等 renderer 的（commit、`NavigationCancellationWindowEnded`、同文件的 traversal、shared worker 啟動）在 renderer 不在時也從表裡失敗：今天有幾個只清那個 renderer 自己的 frame，別處開始的永遠扣著。
   - Browser 裡兩個沒有 `Drop` 的回答（截圖的 `Reply`、`net` 的 `send_cookies` 的 `done`）用同一個型別。

   不選只在請求的一方（Chromium）：回答的一方丟掉時 Chromium 關掉那個介面的 pipe，machopo 一個 renderer 一條通道，關掉就是結束整個 renderer。不選失敗時給預設值（WebKit）：分不出「沒有 cookie」和「沒拿到」，回答的一方丟掉在 release build 沒有結果。每一種請求失敗時頁面看到什麼，第 2 段開始時從 `protocol` 窮舉請求之後列出來（第 8 條）。
3. **沒有期限的等待：期限到了不結束 renderer，焦點交接照 Chromium 不等**：

   | 等待 | 決定 | Chromium | Firefox | WebKit |
   | --- | --- | --- | --- | --- |
   | 導覽的 commit | 30 秒記成「沒有回應」，導覽照樣等 | 30 秒，報沒有回應 | 沒找到 | 沒找到 |
   | 輸入的 ack | 15 秒記成「沒有回應」 | 桌面 15 秒，跳對話框 | 慢的 script 10 秒，停 script | 3 秒，通知 embedder |
   | 焦點交接 | 不等（見下） | 不等 | 不等，過時的不理 | 沒找到期限 |
   | `BeginFrame` 沒有回答 | 根本原因（frame 被拒）在第 1 段修；不再送，那個 sink 記 warn（決定 16 改的；原本 1 秒沒有回答就再送） | 10 個沒回答降到每秒 1 個，100 個停 | content 自己節流 | 250 ms 或 500 ms，之後不等 |
   | 關分頁時等 renderer 結束（`--single-process` 直接 join、沒有期限；分開的 process 在 UI 上最多等 5 秒） | 不等：交給一條 thread，到期時 kill 或留下 renderer 的 thread（決定 14、16 改的；原本只改 `--single-process`，照 `wait_for_shutdown` 等 2 秒） | 不等：process launcher 的 thread 結束它 | 不等：main thread 的計時器 | 不等：main run loop 的計時器 |
   | renderer 等 Browser 的同步呼叫 | 不加期限，只靠決定 2 的失敗 | 無 | child 無 | 無 |
   | port 交接、shared worker 啟動、同文件的 traversal | 不加期限：回答的是 renderer 的 IO thread 或 Browser 自己，卡住的原因是被拒或對方不在，由決定 2 補 | — | 沒有期限 | — |

   - **期限到了**：記成「沒有回應」，不結束、不放棄，只放掉被它扣住的東西（決定 16 之前還有 `BeginFrame` 再送）。不選結束 renderer（Chromium 的 `RESULT_CODE_HUNG` 只在使用者選「結束」時才用）：慢但守規矩的頁面會被結束，違反性質 1。不選不加期限（Firefox、WebKit 的 commit）：`BeginFrame` 停住的問題還在。
   - **焦點交接照 Chromium**（2026-12-14 從 `focus_controller.cc`、`render_frame_proxy_host.cc`、`web_contents_impl.cc` 讀的）：Tab 走到別的 process 的 iframe 時，原本有焦點的元素先 blur（Blink 的 `ClearFocusedElement()`），Browser 轉送 `AdvanceFocus` 之後不等、不扣輸入；鍵盤照 Browser 當時的 focused frame 送（`GetFocusedRenderWidgetHost`），對方送 `DidFocusFrame` 之後才換。交接期間打的字落在原本的文件上，沒有元素有焦點，等於丟掉；Chromium 的測試在 Tab 之後明確等焦點換過去。這改掉 RFC 0148 的兩個決定：不先 blur（為了穿過空的或當掉的 iframe 回到同一個頁面時不多一次 blur 和 focus），和交接期間扣住輸入（為了測試的競態）；兩者綁在一起，只拿掉扣住而不先 blur，交接期間打的字會打進原本的輸入框。拿掉的是 `focus_advance_queue`、扣住的 ack 和交接期間 `input_in_flight` 不歸零。不選保留扣住、加期限（看法原本是這個：視窗 1 秒、automation 30 秒）：這套機制三家都沒有，留著它就要一個期限和一個沒有上限的佇列。靠著扣住的測試（`site_per_process.rs` 的 Tab、`input_router` 的單元測試）第 3 段開始時列出來，改成等焦點落地。
   - **DevTools**：停在斷點的 renderer 不記「沒有回應」，commit 的期限也不算（決定 16 改的：原本是接著 DevTools 就不記，照 Chromium 的 `ShouldIgnoreUnresponsiveRenderer`，但 automation 的每個 page session 都算接著）。
   - **互等**：盤點沒有找到 renderer 的同步呼叫和 UI thread 互等；唯一沒有期限的 UI 等待是上表的 `--single-process` join。做完之後寫成 `browser` 的規則：「Browser 的 UI 和 IO thread 不同步等 renderer：不等它的回答，也不等它結束（Browser 自己結束時除外，所有 renderer 共用一個期限）」（Chromium 的 `DisallowSyncCall`；後半是決定 14 改的，原本是「只等 thread 或 process 結束，而且先送 `Shutdown`」），TLA+ 模型裡也有。
   - **「沒有回應」**：`RenderProcessHost` 上的一個狀態，log 加 automation pipe 的一個 machopo 自己的事件（進入和恢復各一個，名字在決定 16；Chromium 的 `Target.pdl` 沒有 hang 的事件），renderer 回答之後恢復；視窗沒有對話框（「之後的可能」）。
4. **每個 renderer 一份預算表，先放 `net` 收齊的 body 和 blob**：
   - **型別**：一個 renderer 一份，`RenderProcessHost` 建立，`Arc` 共用，每一項是上限、現在的量和最高的量，用 atomic；記帳拿到一個 `Charge`，被丟掉時還回去，加減用 `checked_*`（RFC 0203 的「已決定的事項」第 11 條）。用 `Arc` 的理由：`net` 只有一條 thread（`new_current_thread`），但 `tokio::spawn` 要求 future 是 `Send`，放在載入裡的 `Charge` 不能用 `Rc`；blob 的最後一個 lease 在 IO thread 或 UI thread（session history）丟掉都可能；automation 從別的 thread 讀。不在熱路徑上：一個載入、一個 blob 一次。不選每個子系統在自己的狀態裡記：`net` 的 `Charge` 照樣要 `Send`，最後還是 `Arc`，automation 要從兩個地方讀。不選 IO thread 擁有整張表、別的 thread 送訊息記帳：`net` 每收一塊都要等回答。三家都沒有每個 renderer 的位元組預算。
   - **`net` 收齊的 body**：收到一則訊息放得下的量就停、載入失敗（今天收齊之後送不出去，頁面沒有結果）；收齊還沒送的合計每個 renderer 256 MiB（等於佇列的上限：送出去之後它們本來就在佇列裡），超過的載入失敗、不結束 renderer（Chromium 每個 process 超過 2,700 個載入時是 `ERR_INSUFFICIENT_RESOURCES`）。
   - **blob**：合計從 256 MiB 提高到 1 GiB，每個 renderer 的份額 256 MiB：一個頁面能用的和今天一樣，一個 renderer 用不完；Browser 替 blob 留的最多變四倍（Chromium 是全域 2 GiB 加磁碟，Firefox 和 WebKit 沒有上限）。`net` 的 `blob_source.rs` 把同一個常數當成 `blob:` 的載入收進一個 buffer 的上限（`MAX_DRAIN_BYTES`），拆開，不跟著變成 1 GiB。不選合計和份額都 256 MiB：沒有保護。不選合計不變、份額 128 MiB：兩個 renderer 就能用完，用 128 到 256 MiB 的頁面會失敗。
   - **轉手的帳**（RFC 0203 的「已決定的事項」第 17 條）：建立的 renderer 付到位元組被釋放為止（參照計數，三家都是，也都不記在 process 的帳上）；收到的不付，不然 A 送大的 blob 就能讓 B 失敗，違反性質 4；建立的 renderer 結束之後，那些位元組留在合計裡、不在任何活著的 renderer 的份額上。
   - **壓力測試怎麼讀**：automation pipe 加一個 machopo 自己的方法，回每個 renderer 每一項現在和最高的量；`test.py boundary` 斷言最高的不超過上限、情境結束時回到 0，Browser 的 RSS 和看門狗照舊（RFC 0203 的「已決定的事項」第 18 條）。
5. **一則訊息和佇列的上限留著；佇列滿時照樣結束，但記成佇列滿，不是壞訊息**：
   - **上限留著當最後的防線**：一則的上限防被攻破的 renderer 寫一個很大的長度讓 Browser 照著配置，佇列的上限防 renderer 不讀時 Browser 替它排的沒有上限。不選照三家拿掉（Chromium 沒有一則的上限、太大時送的一方 `CHECK` 當掉，2022 年拿掉佇列的配額；Firefox 一則 256 MiB、超過時送的一方 `MOZ_CRASH`，佇列沒有上限；WebKit 都沒有，Cocoa 上 UI 沒處理的到 50,000 則時結束送的一方）：它們大的內容不在佇列裡，machopo 要到 B 軌道做完才是。不選佇列滿時讓送的一方等：Browser 的 IO 和 UI thread 不能等。
   - **Browser 送給 renderer 的佇列滿**：照樣關掉通道、結束那個 renderer（通道上的訊息有先後，中間丟一則後面的狀態就錯了），但不是壞訊息：log 記 warn「沒有回應：佇列滿」；automation 的 `status` 是 `killed`、不帶 `badMessageReason`，另外帶一個 machopo 自己的欄位說是佇列滿（只在這時候才有）；K2 的預期從 `renderer-gone:page:killed:Channel` 改成 `renderer-gone:page:killed:QueueFull`。`BadMessageReason::Channel` 只剩大小和巢狀深度。三家都不因為積壓結束收的一方，結束它是留著上限的代價，B 軌道把大的內容移出佇列之後正常的頁面碰不到。
   - **renderer 自己的佇列滿**：`ipc` 的 `Gone::QueueFull` 分得出來，renderer 以一個專門的結束碼結束（今天是 0），照 `OUT_OF_MEMORY_EXIT` 的做法；automation 報 `abnormal` 和同一個佇列滿的欄位，K2 的預期是 `renderer-gone:page:abnormal:QueueFull`，`killed` 和 `abnormal` 分得出哪一個方向。Windows 上也當場結束：今天 Windows 上不當場結束，靠的是 Browser 不在時 job 結束 process，但佇列滿時 Browser 還在，最後是 Browser 200 ms 後結束它，結束碼成了 Browser 的。Browser 不在時照舊以 0 結束（三家的 child 都是）。兩種都記 warn，不是 debug。
6. **`--single-process` 不檢查一則訊息和佇列的上限，寫進 `docs/limitations.md`**：那時 renderer 送給 Browser 的訊息是搬過去的（crossbeam），不序列化；`bench.py` 的 Speedometer、raster、blink-perf、ipc 拿它當「不序列化」的對照，多算一次大小就改了它量的東西。壓力測試照今天只跑分開的 process。這和路線圖 2026-12-12 的看法（「要，至少在測試裡」）不同。不選一樣檢查：上面的成本，加上每則訊息多走一遍。不選只在 debug build 檢查：debug 和 release 的單 process 又不一樣。Chromium 的單 process 有正式用的地方（2026-12-14 讀的：tvOS 預設打開，`content/app/content_main.cc`；Android WebView 在一部分設定下用它，`aw_main_delegate.cc` 為它關掉 shared worker），但它本來就沒有這兩個上限，對照不到；它在單 process 時收到壞訊息是 `NOTREACHED()`，不是結束 renderer（`render_process_host_impl.cc`）。machopo 預設是分開的 process，`--single-process` 要另外加。決定 3 的 join 的期限和決定 2 的失敗的路（對方不在、回答的一方丟掉）照樣適用。
7. **TLA+ 模型放在它描述的程式的 crate，`sanity.py` 用指紋擋「協定改了模型沒改」**：請求的模型放在 `protocol` 的 `tla` 目錄（新的），`check.py` 和 `ipc` 的同一個樣子（模型、不變式、每一部分拿掉時要找到的反例），跑 TLC 的部分（約 100 行）照抄，`ipc` 分成獨立的 repo 時本來就要拆。`test.py` 加 `tla`，跑每一個 `crates/*/tla/check.py`（`--crate` 只跑一個；`test.py ipc tla` 照舊；`test.py ipc models` 已經是 loom 和 shuttle）。照 RFC 0203 的「已決定的事項」第 16 條在本機手動跑：改到協定的那一段結束時跑。模型的開頭記它描述的 Rust 檔案和它們的 SHA-256，`sanity.py` 重算，不一樣就失敗，看過模型之後用一個命令更新；請求的型別放在自己的檔案裡，別的改動不動它的指紋。不選最上層的 `models/` 放所有子 RFC 的模型：模型離它描述的程式遠，`ipc` 的又照舊在原處，成了兩套。不選和 `ipc` 的放在一起：`ipc` 會分出去，請求的模型不屬於它。不選比 branch 和 `main` 的 git diff：新的一類檢查，在 `main` 上跑的 CI 沒有基準可比。三家的 IPC 都沒有附 TLA+ 的模型，沒有對照。
8. **每一種請求失敗時頁面看到什麼：接上今天已有的失敗的路，沒有的補上同一種**（2026-12-14，第 2 段開始時確認）。表是從 `protocol` 的 `@boundary` 標了 `reply=` 的訊息和 RFC 0203 的 `inventory.md` 違反規則 2 的訊息的聯集列出來的；今天的路和三家逐項的做法在 `details.md` 的「編號和已有的失敗的路」和「每一種請求失敗時頁面看到什麼」。下面「失敗」包括送不出去、對方不在、回答的一方丟掉、回答被拒。
   - **renderer 等 Browser 的**：
     - 字型：當成沒有這個字型，用下一個。
     - `document.cookie` 讀到 `""`，`navigator.cookieEnabled` 是 `false`。
     - `window.open` 回 `null`，不消耗 user activation（和被擋下的彈出視窗一樣）；Browser 已經為它建好的分頁關掉，不留孤兒。
     - 同步 XHR（main thread 和 worker）和 `importScripts` 丟 `NetworkError`。
     - `new Worker()` 的 script：Worker 上觸發 `error`。
     - 頁面開始的導覽：不導覽，頁面照舊、停止 loading。子 frame 照今天的 `NavigationDropped`，上一層照樣觸發 `load`；main frame 今天沒有這條路，補上同一條。
     - blob 的讀：`NotReadableError`（`FileReader` 觸發 `error`，`blob.text()` reject）；`fetch(blob:)` 是 `TypeError`。
     - WebSocket：先 `error` 再 `close`（1006、`wasClean` 是 false）；頁面已經呼叫 `close()` 的只有 `close`。
     - `SharedWorker` 的連線：觸發 `error`。
     - `<select>` 的選單：當成取消。`ShowPopupMenu` 和 `PopupMenuClosed` 加上編號（今天的結果套到當時開著的那一個）。
   - **Browser 等 renderer 的**：
     - commit：當成取消的導覽，照 `discard_speculative` 退回去：原本的文件留著、停止 loading、不加歷史，子 frame 的上一層照樣觸發 `load`；不出錯誤頁。
     - 同文件的 traversal：被拒或回答的一方丟掉時照今天的 `SameDocumentNavigationFailed` 改走跨文件；對方不在時丟掉。
     - 等 renderer 決定跟不跟轉址的：當成 `CancelResource`，頁面看到網路錯誤。
     - port 交接：關掉那個 port，扣著的訊息丟掉；另一端沒有事件（MessagePort 沒有 `close` 事件）。
     - shared worker 啟動：照今天的 `on_script_failed`，每個 client 觸發 `error`。
     - IndexedDB 的 `versionchange`：當成那個連線關了，升級繼續。
     - `HitTestAt`：照逾時的做法，送給問的那個 root。
     - 貼上的 ack：當成到了，放掉扣著的輸入。
     - visual state、idle frame、WebDriver、CDP、截圖：client 收到錯誤的回答（用今天各自已有的 `TARGET_CLOSED`、`NoSuchWindow` 那一類），不再永遠等。
     - `net` 丟掉 cookie 的 `done`：照上面，`""` 和 `false`。
   - **localStorage、sessionStorage 打不開時丟 `SecurityError`**（「Access is denied for this document.」，今天 Browser 回 `None` 時的路；規範拿不到 storage 時丟 `SecurityError`，憑記憶），不記住，下次存取再問。Firefox 也丟，只是丟的不是 DOMException。不選當成空的、寫入只留在本地（Chromium、WebKit）：寫入看起來成功，之後被丟掉，頁面不知道。
   - **載入失敗是 `NetErrorCode::Failed`**：`fetch()` 是 `TypeError`，非同步 XHR 觸發 `error`（規範的網路錯誤，憑記憶；Firefox、WebKit 也是 `error`）。已經收到 head 的當成 body 中途失敗（stream 出錯、XHR 觸發 `error`），不再給一次回應。不選 `Aborted`（Chromium 斷線時是 ERR_ABORTED，XHR 把它當成取消、觸發 `abort`）：頁面沒有取消這個請求。
   - **IndexedDB 是 `UnknownError`**：請求觸發 `error`，`databases()` reject，transaction 以 `UnknownError` abort（WebIDL 說它是「和資料庫本身無關的原因」，憑記憶；WebKit 全用它，Chromium 在 Browser 中止 transaction 時用它）。不選 `AbortError`（今天 Browser 對「過時的請求」用它，Chromium 的 `open()`、`deleteDatabase()` 斷線時用它）：在 IndexedDB 它的意思是 transaction 被中止，失敗的 `open()` 用它會誤導。今天「過時的請求」那條不動。Firefox 大多沒有事件。
   - **不在第 2 段**：輸入的 ack、焦點交接和 `BeginFrame` 在第 3 段（輸入的 ack 沒有編號，只照順序對）。`DidFinishLoad`、`RegisterBlobUrl`、`BroadcastChannel` 的登記和送是沒有回答的通知（「不在範圍內」的第二條）。
   - 三家的共同點：很多請求在對方不在時什麼都不給，頁面永遠等（Chromium 的 `indexedDB.databases()`、`navigator.clipboard.readText()`、斷線時的 `SharedWorker`；Firefox 的 IndexedDB、WebSocket；WebKit 的 `SharedWorker`）。這份的做法是每一種都有結果，所以有幾項比三家都多。

9. **2b 的實作：renderer 這一側每一種請求各一張表，`SharedWorker` 連上時回答，2b 分兩段**（2026-12-14，2b 開始時確認）。程式的清單是 2b 開始時子代理在 `0211`（`c0144823`）上逐處讀的；三家是子代理讀的原始碼（Chromium `c51b7bbb`、Firefox `fe174cf2`、WebKit `b5182254`），`SharedWorker` 的三家是自己讀的。
   - **非同步的請求在等它的 thread 上，每一種各一張表；`RequestFailed` 來時那條 thread 依序問每一種**：今天每一種請求已經各有一張記著它在等的表（載入的 `RequestUrls`、EventSource 的 `by_request`、DOM 裡各 frame 的導覽、IndexedDB 的請求、worker 的 `fetches`……），照舊由那條 thread 擁有、不用鎖，登記時 debug build 斷言同一個編號不登記兩次。沒有通用的 `PendingRequests<W>`：2b 開始時寫了它，給純粹「編號 → 等的人」的表用，動手時 2b1 的表（載入、EventSource、導覽、worker 的載入）每一張都帶著自己的資料和方法，沒有一張用得上它，沒有使用者就拿掉（2026-12-14）；2b2 的表（blob 的讀、WebSocket 的 blob）今天也各是自己的 map。IO thread 收到 `RequestFailed` 時，`worker` 有值的照今天的路交給那個 worker；沒有的先問同步呼叫的表（`SyncReplies`）收不收，不收就排給 main thread。那條 thread 依序問每一種「這個編號是你的嗎」，編號在 renderer 裡不重複，最多一種說是；它在 renderer 這一側做出那一種請求今天的失敗訊息，交給原本處理它的程式，每一種的失敗只有一條路。同步呼叫留在 `SyncReplies`：等的 thread 停著、不跑 task，只能由 IO thread 直接叫醒。這和決定 2 的「同步和非同步用同一張表」字面上不同：每一張表的保證一樣（送之前登記、送不出去當場失敗、放棄的拿掉、晚到的丟掉），模型描述的是這些保證。不選每條 thread 再加一張通用的表（「編號 → 哪一種」，2b 開始時先確認了它，動手時改掉，2026-12-14 確認）：導覽和 IndexedDB 的狀態在 DOM 裡拿不掉，每一筆要記兩份，每一條拿掉的路都要兩邊一起改，漏一條就漏記憶體，載入以外每個請求多一次插入和移除；依序問只在失敗時多查幾次。不選整個 renderer 一張、放在 IO thread：每個請求登記都要拿鎖，載入在熱路徑上，找到之後還是要排 task 給擁有它的 thread。三家：Chromium 每個 interface endpoint 一張（綁在一個 sequence 上），Firefox 每個 actor 一張（actor 在一條 thread 上），都是每一種各一張；WebKit 每條 connection 一張（有鎖，回答再派到各自的 thread）。
   - **`SharedWorker` 連上時回答 `RendererMsg::SharedWorkerConnected { client_id }`**：固定大小，每次連線多一則；連線的那一筆收到它或 `SharedWorkerError` 時拿掉。不選那一筆留到 `SharedWorker` 物件不在：違反「表裡只有還在等的」，模型和斷言都要開例外。三家：Chromium 有 `SharedWorkerClient::OnConnected`，WebKit 每個物件收到 `NotifyWorkerObjectOfLoadCompletion`（成功時 error 是空的），Firefox 每個物件一個 actor、沒有連上的訊息（actor 在就是連著）。
   - **2b 分成 2b1 和 2b2**：2b1 是統一的編號、`RequestFailed` 找到它的表、`Responder` 回答好幾則（轉址、head、串流；中間一則被拒時整個請求失敗）、載入（main thread 和 worker，包括 worker 同步載入收 `RequestFailed` 的一半和 `new Worker()` 的 script）、導覽（補上 main frame 被丟掉的路）、模型；2b2 是 blob 的讀、WebSocket、`SharedWorker` 的連線、`<select>` 的選單，IndexedDB 在 2b2 開始時分出去成為 2b3（決定 10）。每段各自跑 mutation test，`test.py boundary` 和 `bench.py ipc` 在 2b 做完時跑。
   - 照決定 2、8 做、不另外選的：編號全部改用 renderer 一個的 `RequestIds`（IndexedDB 在 `dom_js` 的計數照 WebSocket 的做法從外面給；`DedicatedWorkerCreated`、`ShowPopupMenu` 和 `PopupMenuClosed` 加上編號）；每個送請求的地方讀送的結果，送不出去走本地的失敗路；導覽在別的 renderer commit 時 Browser 用掉 `Responder`、不送東西，renderer 那一筆隨著 frame 換出去拿掉；debug build 斷言同一個編號不登記兩次、每一筆只拿掉一次。剪貼簿 renderer 不等（等的是 Browser 的 `InputRouter`），不在 2b。

10. **IndexedDB 獨立成 2b3，transaction 的編號在 2b3 改成每個 client 各自的**（2026-12-14，2b2 開始時確認）。程式的清單是 2b2 開始時子代理在 `0211`（`31ccfb4e`）上逐處讀的，下面用到的都自己核對過；三家是自己讀的原始碼（2026-12-14 前後的 main：Chromium `7a579ef7`、Firefox `fe174cf2`、WebKit `6bc068a4`）。
   - **IndexedDB 獨立成 2b3**：另外四種在 Browser 這一側各是一處（blob 的讀回答的 4 個地方、WebSocket 一個處理函式加上 `net` 的連線、`SharedWorker` 的 11 個地方、選單的 10 個地方）。IndexedDB 的回答從引擎的 56 個 `emit` 出來，中間經過 Browser 暫存寫入的佇列；renderer 這一側是每個 document 和 worker 的 context 上 4 個 list 加上每個 transaction 的 `tx_requests`，`RequestFailed` 來時還要先從編號找到 context；transaction 本身也要當成一個請求（`BeginTransaction` 的回答是 `TransactionComplete` 或 `TransactionAbort`），因為 renderer 的 abort 只送 `AbortTransaction`、等 Browser，`BeginTransaction` 沒送到時頁面一直等。`Responder` 放進引擎的狀態，還是由 Browser 那一層對應，2b3 開始時列選項。不選留在 2b2：它的量和另外四種加起來差不多，分開之後每段的 mutation test 和審查都比較小。
   - **transaction 的編號在 2b3 改成每個 client 各自的**：今天引擎用 transaction 的編號當整個 Browser 的 key（`indexed_db` 的 `engine.rs` 的 `tx_index`），Browser 原樣轉送 renderer 給的編號，而每個 isolate 的計數都從 1 開始，所以兩個 client 同時用同一個編號時，後開始的那個被以 `InvalidState` 中止。2b2 開始時重現過：引擎層兩個網站的 client 各用 transaction 5，後一個被中止、之後的操作都是 `TransactionInactive`；頁面上視窗和它的 dedicated worker 照同樣的步驟各開一個，worker 的以 `InvalidStateError` abort，worker 先多用掉一個編號時正常完成。改成整個 renderer 一個計數只修好同一個 renderer 裡的，所以 key 改成 (client, transaction)。三家都讓 transaction 的編號只在一個連線或 client 裡有效：Chromium 每個 `Connection` 一張 transaction 表，同一個連線裡重複的編號是 bad message；WebKit 的 `IDBResourceIdentifier` 是連線編號加上資源編號；Firefox 的 transaction 是 actor，編號由 parent 配。不選在 `main` 上另外修：2b3 要改的是同一段 transaction 的記帳，分開修會在 rebase 時衝突。不選只記進 `docs/limitations.md`：頁面看得到，要修的地方 2b3 本來就要動。
   - 照決定 8、9 做、不另外選的：`SharedWorker` 在連上之前自己結束（script 跑完時已經 `close()`）時 Browser 回 `SharedWorkerConnected`，不回 `SharedWorkerError`，頁面看到的和今天一樣：port 關掉、沒有 `error`。三家也不觸發：Chromium 拿到 script 時 `started_` 就是 true，之後解構不呼叫 `OnScriptLoadFailed`；WebKit 抓完 script 就通知完成，之後結束不再通知物件；Firefox 結束時 `RecvTerminate` 只關掉物件（script 還在跑時 `close()` 會不會改走「建立失敗」沒有追完）。WebSocket 的 `Responder` 跟著 `net` 裡那條連線，每個事件用 `send_part` 送，`Closed` 是回答。web tests 的 `AcquireTestBlob` 也是有回答的請求，一起換到 `RequestIds`。

11. **IndexedDB 的 `Responder` 放在引擎裡那個請求的那一筆**（2026-12-14，2b3 開始時確認）。程式的清單是 2b3 開始時子代理在 `0211`（2b2 做完、還沒 commit）上逐處讀的（引擎、它的 thread、Browser 暫存寫入的佇列、IO thread），下面用到的都自己核對過；三家是自己讀的原始碼（Chromium `7a579ef7`、Firefox `fe174cf2`、WebKit `8777d437`）。
   - **選了什麼**：引擎為每個請求拿著回答的一方（對引擎是不透明的型別），放在那個請求的那一筆（排著的 `open`、`deleteDatabase`、操作、transaction；升級的 transaction 是 `open` 的一部分），回答時連同回答交出去，`Blocked`、`UpgradeNeeded` 是回答之前的部分。拿掉那一筆的每一條路各自決定：回答、`forget`（client 不在；由 transaction 的結束一起回答的操作），或照 `Drop` 送失敗。Browser 的暫存佇列裡還沒交給引擎的操作也拿著它。和前面每一種一樣：收到請求的地方做出 `Responder`，交給處理它的一方，直到回答（2a 的字型 thread 也是另一條 thread 上的服務，拿掉它自己補回答的路改成這樣）。
   - **今天的程式**：正常運作時活著的 renderer 的每個請求都有回答；沒有的是不讀送的結果的 3 處（回答被通道拒絕時頁面一直等；結果的上限是 64 MiB，實際上只有沒有上限的資料庫 metadata 可能被拒）、讀起來到不了的 6 個防禦性分支、背景 thread 關掉時排著的指令、偽造的訊息。renderer 收到 `TransactionAbort` 時對那個 transaction 還在等的請求觸發 `error`，所以 transaction 的操作可以由它的結束一起回答。
   - **不選引擎照舊自己保證、Browser 送的當下才做 `Responder`**：今天走得到的路都有結果、引擎不動，但會是唯一的例外：沒回答就被丟掉的保證對 IndexedDB 只靠引擎的測試，少一個操作的回答時那個 transaction 一直卡著、佔著資料庫的鎖。**不選 Browser 那一層另外一張表**：每個請求記兩份，引擎放掉的請求發現不了（決定 9 不選的做法）。
   - **三家都放在引擎的狀態裡**：Chromium 把 mojo 的回答 callback 放進 transaction 排著的 task，被丟掉時回錯誤（`CreateCallbackAbortOnDestruct`、`WrapCallbackWithDefaultInvokeIfNotRun`）；Firefox 的操作本身就是請求的 actor（`NormalTransactionOp : PBackgroundIDBRequestParent`）；WebKit 引擎的操作拿著抓著請求編號的閉包，被丟掉時不送東西（一般的 `Function`）。
   - **成本**：每個請求在收到時多 clone 一個 `RendererSender`、多一個幾十 bytes 的 struct（估計），回答時用掉、不多送訊息；被丟掉時多一則固定大小的 `RequestFailed`。和一次操作的 SQLite、序列化、跨 process 的訊息比可以忽略。`bench.py ipc` 沒有 IndexedDB 的 case：2b3 做完時用一次性的頁面（一個 transaction 寫 1 萬筆再讀回來）和 `main` 比一次，數字記在 `progress.md`。
   - 照決定 8、10 做、不另外選的：transaction 的編號取 renderer 的 `RequestIds`，引擎的 key 是 (client, transaction)；renderer 的 IndexedDB 的編號從外面給（和 `WebSocket` 一樣），送不出去時在本地失敗，`RequestFailed` 找到它的 context、做出那一種原本的失敗訊息（`UnknownError`）。同一張表在讀唯讀的 transaction 時遇到資料庫損壞，同一輪已經結束的 transaction 不會從 `tx_index` 拿掉（2b3 開始時讀程式發現），改 key 時一起修。

12. **2c：Browser 的請求一個 renderer 一個計數，`RendererGone` 送給每一個分頁，發起導覽的 renderer 不在時放掉扣著的 commit，2c 分兩段**（2026-12-14，2c 開始時確認）。程式的清單是 2c 開始時子代理在 `0211`（`f5b96dda`）上逐處讀的（Browser 等 renderer 的 14 種、Browser 裡的兩個回答、各自的計數、renderer 那一側不回答的路），設計用到的自己核對過；三家是自己讀的原始碼（2026-12-14 的 main）。
   - **一個 renderer 一個計數**：`RenderProcessHost` 建立一個 `RequestIds`（和 renderer 那一側同一個型別），Browser 裡送給這個 renderer 的各處共用（UI thread、IO thread、port router、IndexedDB 的 thread；`Arc`，因為這四條 thread 都要拿號，一個請求一次 `fetch_add`）。`RendererHostMsg::RequestFailed { id, owner, reason }` 的 `owner` 讓 IO thread 交給 UI、port router 或 IndexedDB 的 thread（和 renderer 那一側用 `worker` 轉一樣），UI thread 依序問每個分頁和 shared worker 服務（決定 9 的做法）；每一張表用 (renderer, 編號) 找，別的 renderer 的編號找不到就丟掉。今天各自的計數（hit test、貼上、visual state 的內部編號、port 的 `tellings`、WebDriver 自己的問題）改用它；導覽的 `navigation_id` 是導覽本身的編號，照舊，commit 和同文件的 traversal 另外帶請求的編號。不選整個 Browser 一個計數（WebKit 的 `AtomicObjectIdentifier`）：接線少一點，但每張表還是要對 renderer，全域不重複沒有多換到什麼，而且 renderer 從編號看得出別的網站做了多少請求。三家：Chromium 每個 interface endpoint 一個（`InterfaceEndpointClient::next_request_id_`），Firefox 每條 channel 一個（`MessageChannel::NextSeqno`），WebKit 整個 process 一個、表在每條 connection。
   - **`RendererGone` 送給每一個分頁和 shared worker 服務**，各自看自己的表：今天只送給有 local root 在那個 renderer 上的分頁（`Hosted::tabs`），它在別的 frame、別的分頁開始的導覽永遠扣著。不選另外記「哪些分頁在等這個 renderer」：每一條加進、拿掉的路都要跟著改，漏一條就又是永遠等。三家都靠建立時本來就有的登記（Chromium 每個物件觀察它的 process、每條 pipe 的斷線處理；Firefox 的 actor 樹跟著 process 一起毀掉；WebKit 的 `WebProcessProxy` 記著用它的頁面），machopo 的對應是 `Hosted::local_roots`，不包含別的 renderer 開始的導覽。
   - **發起導覽的 renderer 不在時，當成取消的時間窗結束，放掉扣著的 commit，導覽繼續**：時間窗只是讓開始它的 task 能取消它，那個 renderer 不在了就沒有人能取消。不選讓導覽取消：「renderer 開始的導覽跟著 renderer 走」說的是 frame 自己的 renderer，這裡被導覽的 frame 在別的、還活著的 renderer。Chromium 只在 commit 進同一個 `SiteInstanceGroup` 時才等時間窗（`RendererCancellationThrottle`），等的一定是 frame 自己的 renderer，它不在時 `NavigationClient` 斷線、取消導覽；別的 process 導覽這個 frame 走 proxy 的 `OpenURL`，沒有時間窗、不跟著發起者。Firefox 的導覽綁在被導覽的 frame 那個 process 的 `DocumentChannel`，別的 process 發起的經過 parent 轉給它，也不跟著發起者。WebKit 沒查。Chromium 的時間窗有 11 秒的期限（到了就繼續），決定 3 沒有列它，這裡不加。
   - **2c 分兩段**：2c1 是機制和導覽這一側（Browser 的編號、`RendererHostMsg::RequestFailed`、renderer 那一側的 `Responder`、Browser 送請求的地方讀送的結果、`RendererGone` 送給每一個分頁、commit、時間窗、同文件的 traversal、port 交接、shared worker 啟動、IndexedDB 的 `versionchange`、轉址跟隨的核對、模型加上這個方向）；2c2 是 automation 和輸入這一側（visual state、idle frame、`HitTestAt`、貼上、WebDriver、CDP、截圖的 `Reply`；換 main frame 時 visual state 和 WebDriver 怎麼處理在 2c2 開始時列）。不選一段做完：14 種加上機制，量比 2b 的三段加起來還大。每段各自跑 mutation test，`test.py boundary` 和 `bench.py ipc` 在 2c 做完時跑。
   - 照決定 2、8 做、不另外選的：renderer 收到 Browser 的請求時做一個 `Responder`（`BrowserSender` 實作 `ReplyWay`，`ReplyWay` 的路由跟著一般化，截圖的 `Reply` 在 2c2 也用它），`active_root` 找不到那些路丟掉就送失敗、不一個個補。commit 失敗照 `discard_speculative` 退回去；發起的 renderer 的 `Responder` 留到 commit 回答才 `forget`（今天送 commit 之前就 `forget`），失敗時告訴它 `NavigationDropped`。commit 和同文件的 traversal 的回答用 (renderer, 編號) 找（今天同一個分頁的任何 renderer 都能結束別的 frame 的 traversal）。`PortReleased` 加編號，`PortReleaseDone` 被拒時關掉那個 port。`CreateSharedWorker` 被拒或被丟掉時照 `on_script_failed`。`versionchange` 被丟掉時當成那個連線關了。

13. **2c2：換 main frame 的 renderer 時 visual state 由 `WebContents` 再要一次、WebDriver 照 shell 的規則交出去；CDP 不加 Browser 的編號**（2026-12-14，2c2 開始時確認）。程式的清單是 2c2 開始時子代理在 `0211`（`c6153286`）上逐處讀的（7 種的送、等、各種結束、renderer 那一側不回答的路、換 main frame 時的去向），設計用到的自己核對過；三家是自己讀的原始碼（2026-12-14 的 main：Chromium `8342acf6`、Firefox `6fef626d`、WebKit `dbb48f8c`）。
   - **換 main frame 的 renderer 時，`WebContents` 把舊 renderer 的請求從表裡拿出來**：visual state 自己向新的 renderer 再要一次（要的是「現在畫面上的 frame」，要幾次都一樣，等的人看不出來）；WebDriver 交給 embedder、標明是換了 renderer，shell 照今天的規則（不改頁面的重送，會改頁面的回 `TARGET_CLOSED`）；CDP 照今天 shell 的規則（會跑 script 的回 `TARGET_CLOSED`，其他的重送）。今天 `replace_renderer` 清掉 visual state 不回答（shell 的 automation 自己重送，headless 不重送、一直等），WebDriver 的那一筆留在 `WebContents` 的表裡，shell 自己比 renderer。不選全部當成失敗：跨網站導覽途中的截圖、找元素今天成功，會變成失敗，Chromium 和 Firefox 都重送。不選由 `WebContents` 決定哪些 WebDriver、CDP 命令能重送：要把 CDP 的方法搬進 `browser`。三家：Chromium 的 DevTools 從導覽開始暫停送（`SuspendMode::kAll`），換 agent 時正在等、會跑 script 的回 `Target closed`，其他的導覽結束時重送（`DevToolsSession::AttachToAgent`、`ResumeSendingMessagesToAgent`）；visual state 是 mojo 回呼，widget 換掉時以 `false` 結束（`RenderWidgetHostImpl::InsertVisualStateCallback`）。Firefox 的 Marionette 在 actor 被毀掉時把不改頁面的命令送到新的 browsing context，最多 10 次，`clickElement`、`executeScript`、`sendKeysToElement` 回 `null`（`getMarionetteCommandsActorProxy`）；BiDi 照命令的 `retryOnAbort`（`RootTransport`）。WebKit 不重送：命令用 `sendWithAsyncReply` 送給 frame 所在的 process，等導覽的在 frame 毀掉時回 `FrameNotFound`（`WebAutomationSession::didDestroyFrame`）。
   - **CDP 不加 Browser 的編號**：失敗來自 Browser 看得到的事：送的結果（今天 `devtools_message` 找不到 handle 時什麼都不送、shell 照樣等，改成回傳結果）、renderer 不在、local root 不在、換 renderer、detach。renderer 收到卻找不到 session 或 local root 的命令不回答：那只發生在 local root 已經被拿掉時（`record_devtools_attach` 只在那時不記），拿掉它的是 Browser，Browser 讓它的命令失敗；renderer 回的錯誤也送不到（沒有 local root 的 `DevToolsMessage` 是壞訊息，退役的 local root 的被丟掉）。開始時說 renderer 自己回錯誤，實作時查到這一點，拿掉（2026-12-14）。剩下的「不回答」是 inspector 自己扣著的命令（等永遠不 settle 的 promise 的 `Runtime.awaitPromise`），CDP 本來就是這樣，renderer 卡住的在第 3 段。不選每個命令帶編號、renderer 為每個命令留 `Responder`：多抓到的只有 renderer 內部丟掉命令，那幾條路（拿掉 local root、detach）都是 Browser 做的；代價是每個在路上的命令在 renderer 多一筆、inspector 每次回答多一次查表、回答和事件要分開。三家：Chromium 只有 `DevToolsSession` 用 client 的 id 記著（`waiting_for_response_`），mojo 上不另外編號，crash、關閉、換 agent 時回錯誤；WebKit 用一般的 `send` 送進 web process（`PageInspectorTargetProxy::sendMessageToTargetBackend`），每個 process 是自己的 target；Firefox 沒有 CDP，BiDi 的命令是 actor 的 `sendQuery`，actor 被毀時以 `AbortError` 失敗，是 actor 的機制，不是另外的編號。
   - 照決定 2、8、12 做、不另外選的：visual state、WebDriver（包括 `WebContents` 自己問上一層的）、`HitTestAt`、貼上的 token 用 renderer 的 `RequestIds`，呼叫者的編號由 `WebContents` 對回去；`RequestIdleFrame` 加編號，renderer 那一側的 bool 改成 `Responder` 的清單。失敗由 `ContentsEvent` 帶給 embedder，client 收到今天已有的錯誤；`HitTestAt` 失敗走逾時的那條路（送給被問的 local root），貼上的 ack 失敗當成到了。renderer 的 visual state、idle frame 的 `Responder` 放進 swap promise，`ExecuteScript` 的放進等它的表。截圖的 `Reply` 換成 `Responder`：client detach、斷線時 `forget`，Viz 丟掉回呼時回錯誤。main frame 的 renderer 不在時留下的 WebDriver 請求和換 renderer 時的 `webdriver_placing` 一起失敗。
14. **第 3 段分三小段；佇列滿記成 `queueFull`，renderer 以結束碼 7 結束；關分頁時 UI 不等 renderer 結束，交給期限的 tick**（2026-12-14，第 3 段開始時逐條確認）。程式的清單是第 3 段開始時子代理在 `0211`（`9fbbabe2`）上逐處讀的（焦點交接和輸入的 ack；commit 的等待、`BeginFrame`、佇列滿、關分頁），設計用到的自己核對過；三家是自己讀的原始碼（2026-12-14 的 main：Chromium `3389d671`、Firefox `bc2fdbd3`、WebKit `a32e38d3`）。
   - **分段**：3a 是佇列滿（兩個方向）和 `--single-process` 不檢查上限的那一條限制；3b 是焦點交接（先 blur、不扣輸入）和 `AdvanceFocus` 的結果；3c 是期限、「沒有回應」、`BeginFrame`、送不出去的輸入事件和關分頁時不等。3b 在 3c 前面：輸入的期限算的是 `InputRouter` 的 `in_flight`，3b 拿掉交接期間扣住的那部分。
   - **Browser 送給 renderer 的佇列滿**：照決定 5 結束那個 renderer，記成「沒有回應：佇列滿」（warn），結束的資訊記佇列滿、不記壞訊息；`BadMessageReason::Channel` 只剩大小和巢狀深度。逐條看時列過、決定 5 已經不選的：照今天記成壞訊息（把別人造成的積壓算成收的一方違規，`broadcast-to-another-tab` 就是別的分頁的廣播灌滿它）、丟掉那一則（通道上的訊息有先後）、這一側不設上限（這個佇列在 Browser 的記憶體裡）、送的一方等（Browser 的 thread 不能等 renderer）。
   - **renderer 自己的佇列滿**：上限留著，以結束碼 7（`QUEUE_FULL_EXIT`，接在 `OUT_OF_MEMORY_EXIT` 的 6 後面）當場結束，三個平台都是，記 warn；別的原因照舊以 0 結束（Chromium 的 `child_thread_impl.cc` 在 POSIX 上也是 0，Windows 上靠 job）。核對時查到：這個佇列在 renderer 自己的記憶體裡（`ipc` 的 `channel.rs`：transport 一次收不下的在送的一方排著），這一側的上限不直接保護 Browser 的記憶體；它的作用是讓送得又多又急的 renderer 自己付代價，不把積壓推給下游（收的另一個 renderer 照上一條被結束，或 Browser 的記憶體）。不選這一側不設上限（Chromium 和 Firefox 的做法）：送的一方不再被結束，代價移給別人，違反 RFC 0203 的性質 4；B4、B5 有了流量控制之後可以再看。WebKit 在 Cocoa 上 UI 沒處理的訊息到 50,000 則時結束送的 web process，也是送的一方付。不選照今天以 0 結束：Browser 報「正常」，Windows 上的結束碼是 Browser 給的。不選佇列滿時讓 renderer 送的 thread 等：`ipc` 的送要從不等改成會等，動到 `ipc` 和它的模型，三家都沒有。
   - **automation**：`Target.targetCrashed` 的 `status` 照誰結束的：Browser 結束的是 `killed`；renderer 以 7 結束的是 `abnormal`，machopo 自己對應（和 6 對應成 `oom` 一樣；不對應的話 Windows 上照 Chromium 的 `kill_win` 是 `crashed`）。另外帶 `queueFull: true`，只在佇列滿時有，不帶 `badMessageReason`；壓力測試的標籤是 `killed:QueueFull` 和 `abnormal:QueueFull`。不選沿用 `badMessageReason: "QueueFull"`：又說成壞訊息。不選換成一個通用的 `endReason`：要改一個不少地方讀的欄位，資訊和 `queueFull` 一樣。不選 `status` 多一個值：`status` 是 Chromium `TerminationStatus` 的字，client 照已知的值判斷。Chromium 的 `Target.targetCrashed` 只有 `targetId`、`status`、`errorCode`（`Target.pdl`），`queueFull` 和 `badMessageReason` 一樣是 machopo 自己的。
   - **關分頁時 UI 不等 renderer 結束**（改了決定 3 表上的那一列，範圍從 `--single-process` 擴大到分開的 process，放在 3c）：今天 `--single-process` 直接 join、沒有期限；分開的 process 先送 `Shutdown`，再在 UI thread 上每 2 ms 看一次、最多 5 秒才 kill，跨 process 打斷不了 script，關一個卡住的分頁整個視窗停 5 秒（`docs/limitations.md` 的「結束」）。改成送 `Shutdown`（單 process 再打斷一次）就返回，記下結束中的 process 或 thread 和它的期限，由 3c 讓每個 UI 的 event loop 照期限醒來的 tick 處理：process 結束了就收起來（`try_wait`），到期時 kill；單 process 的每 10 ms 打斷一次 script，2 秒後留下那條 thread。Browser 結束時還在結束中的併進它的 2 秒期限。先請 renderer 自己結束、不直接 kill，是為了讓它把 trace 寫完。三家都不在 UI 上等：Chromium 在 process launcher 的 thread（thread pool 裡專用的一條）上結束（`ForceNormalProcessTerminationAsync`，註解說 `EnsureProcessTerminated` 可能睡 2 秒、不能在 UI 和 IO thread 上做），POSIX 上還沒結束的每個 process 再開一條 `BackgroundReaper` thread，2 秒後 `SIGKILL`；單 process 時根本不結束 renderer（`Shutdown` 回 `false`）。Firefox 是 main thread 的計時器（`StartForceKillTimer`），到了 `KillProcess`，收屍丟給 IPC 的 IO thread。WebKit 在 Cocoa 上是 main run loop 的 `dispatchAfter(30_s)`。不選原本的只改 `--single-process`（照 `wait_for_shutdown` 等 2 秒）：分開的 process 的 5 秒還在，規則要留「可以等它結束」的例外。不選 Chromium 的專門的 thread：多一條 thread，3c 本來就要讓 event loop 照期限醒來。不選打斷一次、直接 kill、不等也不交給別人：被關的 renderer 的 trace 寫不完，打斷之後又跑起來的 script 讓那條 thread 一直轉到 machopo 結束。決定 16 把「交給期限的 tick」改成交給一條 thread：選 tick 時漏看了導覽離開時已經有的 `UnloadTimer`。
15. **焦點交接：Browser 留著交接的狀態，新的取代舊的；`AdvanceFocus` 有結果；`Machopo.waitForInputHandled` 等交接結束，`Input.dispatchKeyEvent` 不等**（2026-12-14，第 3b 段開始時確認）。程式是在 `26275a94` 上讀的；Chromium 是 `3389d671` 的 `focus_controller.cc`、`render_frame_proxy_host.cc`、`render_frame_host_impl.cc`，Firefox 照決定 3 的表（這次沒有重讀）。
   - **Browser 留著交接的狀態，只拿掉扣住輸入**：`pending_focus_advance`（編號、hop 數、從工具列開始的）和 `DidAdvanceFocus` 留著，`MAX_FOCUS_ADVANCE_HOPS` 照決定 3 留著；新的 Tab（renderer 自己開始的 `AdvanceFocusIntoRemote`、子 frame 的 `TakeFocus`、工具列的 `set_initial_focus`）取代進行中的那一次，舊的回答編號對不上就不理（今天是不理新的：不扣輸入之後，那等於丟掉使用者連按的第二個 Tab）。Firefox 的 focus manager 也用編號讓新的動作取代舊的。不選照 Chromium 不留狀態（父頁面和走到底的子 frame 各自對 proxy 送 `AdvanceFocus`，Browser 只轉送）：兩個方向的協定都要改，hop 數沒有地方數（拿掉上限，或放進訊息裡由 renderer 帶著、被攻破的可以改），測試也沒有交接的狀態可以等。
   - **`AdvanceFocus` 的結果**：照決定 2、8，編號用 renderer 的 `RequestIds`（拿掉 `focus_advance_ids`），renderer 在找 local root 之前做好 `Responder`，local root 不在時被丟掉、失敗；Browser 把失敗當成從那個 local root 走出去（和它不在了時一樣：有上一層就從那個 iframe 後面接著走，沒有就結束）。Chromium 在目標的 renderer 不在時也是把 `AdvanceFocus` 送回來源接著走。不選不給結果、等下一次 Tab 取代：違反性質 2，等交接結束的也會一直等。
   - **測試和 automation 怎麼等焦點落地**：`input_in_flight()` 不再算交接，Browser 另外說交接中與否；`Machopo.waitForInputHandled`（情境的 `key`、`click` 之後都呼叫它）和 Rust 測試的 `press_tab` 等兩者都結束，情境和 shell 的測試不用改寫法。`Input.dispatchKeyEvent`（WebDriver 的 actions 用它）照 Chrome 在 ack 時回答：送 Tab 之後馬上打字的，和 ChromeDriver 一樣可能打在原本的文件上。不選 `Input.dispatchKeyEvent` 也等：回答的時機和 Chrome 不同，目標的 renderer 卡住時跟著等另一個 renderer，正是這一段要拿掉的那一種等。不選照 Chromium 的測試每次等要的 focused frame、情境加一個等焦點的命令：改的測試最多、每個 Tab 都要寫等什麼。
   - 照決定 3 做、不另外選的：走進別的 process 的 iframe 時原本有焦點的元素先 blur（Blink 的 `ClearFocusedElement()`），從子 frame 走出去時也清掉焦點；拿掉 `InputRouter` 的 `focus_advance_queue`、扣住的 ack。
16. **3c：停在斷點時才不算、`BeginFrame` 不再送、「沒有回應」的事件、每個模式都開期限、關分頁走導覽離開時的那條路**（2026-12-15，第 3c 段開始時確認）。程式是在 `c186cacb` 上讀的；Chromium 是 2026-12-14 的 main（`web_contents_impl.cc`、`render_frame_devtools_agent_host.cc`、`render_process_host_impl.cc`、`render_frame_host_impl.cc`、`child_process_launcher.cc`、`child_process_launcher_helper*.cc`、`base/process/kill_posix.cc`，Linux 的路），Firefox 和 WebKit 照決定 3、14 的（這次沒有重讀）。
   - **停在斷點時才不算**（改了決定 3 的「DevTools」）：automation 的每個 page session 都登記在 `WebContents` 的 `devtools_sessions`（shell 的 `AutomationSession::attach`），照「接著就不算」，automation 底下永遠不記，壓力測試和整合測試看不到。改成 renderer 停在斷點和繼續時各告訴 Browser 一則（V8 進出暫停的 loop 時），停著時不記、commit 和輸入的期限不算。Chromium 看的是接著（`ShouldIgnoreUnresponsiveRenderer` 的 `IsDebuggerAttached`），用 Puppeteer 時 hang monitor 等於關掉；旁邊的 TODO（crbug 684202）說應該只在真的停在斷點時，這裡做的就是那個。被攻破的 renderer 可以說自己停著，代價只是少記 log 和事件。不選照決定 3 看接著：automation 底下看不到。不選停著也記：違反目標 3 的「不誤判」。
   - **`BeginFrame` 不再送**（改了決定 3 的表和「期限到了」）：Viz 的 `BeginFrameSource` 每個 client 各自等，一個不回答只擋它自己（今天的 warn 說擋住之後的全部，不對）；`BeginFrame` 固定大小，送不出去只會是佇列滿（3a 起結束 renderer）或對方不在（client 被拿掉）；視窗和 automation 時 compositor thread 回答它不等 main thread。1 秒沒有回答是 compositor thread 卡住，再送只是多排一則。改成每個 sink 各記一次 warn（哪一個、等了多久）。Chromium 沒回答的照樣送、10 個降到每秒 1 個、100 個停，因為它沒有每個 client 的閘。
   - **「沒有回應」的事件**（原本在「待決定」）：`Machopo.targetUnresponsive { targetId, reason }`（`reason` 是 `input` 或 `commit`）和 `Machopo.targetResponsive { targetId }`，照 `Target.targetCrashed` 送給有 frame 在那個 renderer 的每一個分頁。狀態照決定 3 在 `RenderProcessHost`；逾期的那個回答（輸入的 ack、commit）到了才恢復，別的訊息不算（compositor thread 的訊息說明不了 main thread 在動）。Chromium 的 `Target.pdl` 沒有這種事件。
   - **每個模式都開期限**：commit 30 秒、輸入 15 秒在視窗、automation 和 headless 都開。hit test 的 200 ms 和貼上的 2 秒照舊只在視窗開：它們到期時改變結果，忙碌的機器上測試會不穩；這兩個只記 log 和送事件，不改變發生的事。測試用假的時鐘，另外有一個只給測試的設定把期限縮短。
   - **關分頁走導覽離開時的那條路**（改了決定 14 的「關分頁時 UI 不等 renderer 結束」）：決定 14 選期限的 tick 時漏看了：導覽離開時被換掉的 renderer 已經由一條 `UnloadTimer` thread 結束（`RenderProcessHost::unload`，500 ms，照 Chromium 的 `kUnloadTimeout`），選 tick 的理由「不多一條 thread、不多一套機制」不成立。改成 `shutdown` 送 `Shutdown` 之後把結束交給同樣的一條 thread 就返回：分開的 process 照今天等 5 秒再 kill；`--single-process` 的 thread 每 10 ms 打斷一次 script，2 秒後留下。Browser 結束時不等它們（決定 14 原本要併進 Browser 的 2 秒期限）：Chromium 的 reaper 也不 join，Browser 結束時通道跟著關，child 自己結束，單 process 的 thread 跟著 process 結束。Chromium 的形狀一樣：`~ChildProcessLauncher` 把結束丟到 process launcher 的 thread（註解說 `EnsureProcessTerminated` 可能睡 2 秒，不能在 UI 和 IO thread 上做），直接 `SIGTERM`，還沒結束的每個 process 一條不 join 的 `BackgroundReaper` thread，2 秒後 `SIGKILL`；單 process 時 `Cleanup` 直接返回，renderer thread 永遠留著。和 Chromium 不同的：先請 renderer 自己結束（決定 14：讓它寫完 trace），單 process 時打斷 script。不選決定 14 的 tick、把 unload 也搬過去：只剩一套機制，但多一份結束中的清單，單 process 時 event loop 在那 2 秒裡每 10 ms 醒一次，unload 也要改。不選 tick 只管關分頁：兩套機制。
   - 照這樣做、不另外選的：三個 event loop 照 `BrowserView` 的下一個期限醒來（今天只有視窗的會，automation 的 `select!` 加一個計時器）；送不出去的輸入事件當場從 `in_flight` 拿掉，當成沒有處理的 ack（今天先記再送、不看結果，期限一到就誤記成沒有回應）。

17. **第 4 段：收齊的 body 照發起的 renderer 記帳、超過時是 `ERR_INSUFFICIENT_RESOURCES`、`createObjectURL` 留給 B2、壓力測試在 renderer 結束之後看帳還清、窮舉的測試不加依賴**（2026-12-15，第 4 段開始時確認）。程式是在 `f7daec02` 上讀的；三家照「先例」和 `details.md` 的「每個 renderer 的帳」（2026-12-14 讀的，這次沒有重讀）。
   - **記帳的範圍**：Browser 收齊整個 body 的路有四條。renderer 自己的不走串流的載入（子資源、同步 XHR、worker 的 script）和它的 `blob:` 載入（從 `blob_storage` 讀進一個 buffer，是一份複本）記在那個 renderer；SharedWorker 的 script 收齊時 worker 的 renderer 還沒開，記在要求開它的 client 的 renderer（是它發起的）；導覽到 `blob:` 由 Browser 開始、收的時候還不知道哪個 renderer commit，不記，只有一則訊息的上限（一個 frame 同時只有一個導覽），寫進 `docs/limitations.md`。走串流的導覽和 `fetch` 經過固定容量的 data pipe，不記。不選只記 renderer 自己的兩條：開很多個 SharedWorker 就繞過預算。
   - **超過時**：新的 `NetErrorCode::InsufficientResources`（`ERR_INSUFFICIENT_RESOURCES`），超過一則訊息和超過預算都用它；頁面看到的和今天一樣（`TypeError`、`error`、`NetworkError`），log 和 DevTools 分得出原因。Chromium 在一個 process 超過 2,700 個載入時用它、不結束 process；Firefox、WebKit 沒找到載入的上限。不選照舊 `ERR_FAILED`：分不出是預算。
   - **`createObjectURL` 的內容留給 B2**：今天整個 blob 的內容送給 Browser、由 `net` 留著，不在 `blob_storage` 裡。路線圖（RFC 0203 的 `roadmap.md`）把它排在 B2，要定的是「只登記、內容留在 renderer」還是「照樣送、算進 blob 的預算」；前者的話現在接進帳是白做。`docs/limitations.md` 的那一條和 `object-urls-at-once` 的預期不變。不選這一段就用 `register_bytes` 記在那個 renderer：Chromium 的 blob 在 Browser（全域 2 GiB 加磁碟，放不下的壞掉，那個情境裡 Chrome 留約 500 MiB），但 B2 還沒定。
   - **壓力測試怎麼讀**：automation pipe 的 `Machopo.getRendererBudgets` 回每個 renderer（id、process 的 pid）每一項現在、最高的量和上限。分頁開著時帳本來就不是 0（頁面拿著 blob、卡住的 body 拿著收到的），要等 renderer 結束；所以 Browser 對每一份表留一個 `Weak`，renderer 結束之後帳還沒還清的照樣列出、標 `ended`，表不在了就拿掉。`test.py boundary` 結束時讀一次（記下最高的量，超過上限是 `budget:<項目>:over`），開一個空白分頁、關掉其他的，最多等 5 秒到沒有結束的 renderer 還有帳，不然是 `budget:<項目>:held`；Browser 的 RSS 和看門狗照決定 18（RFC 0203）留著。不選每一項記一個 Browser 的合計、關掉之後看歸 0：說不出是哪個 renderer 沒還，每次記帳多一個 atomic 的操作。不選只在分頁開著時讀：抓不到 renderer 結束時沒還的（取消的載入、放掉的 blob），那是最可能漏的地方。三家沒有預算表，也沒有對應的讀法。
   - **屬性測試不加依賴**：`base` 沒有依賴（它的 `Cargo.toml`），workspace 也沒有用 `proptest`。一個測試窮舉短的操作序列（記帳、加量、還，數量在上限附近）對照一個簡單的模型，另一個讓幾條 thread 同時記帳和還（任何時候都不超過上限、最後歸 0）。還兩次由型別擋下（`Charge` 只在 `Drop` 時還）。不選加 `proptest`：多一串依賴，隨機的序列不比窮舉短的序列多抓到什麼。

## 待決定

開始那一段時定、不改變上面的決定的：

- （沒有）

## 之後的可能

- 視窗裡「網頁沒有回應」的對話框（等或結束），像 Chromium。
- port router、WebSocket、`BroadcastChannel`、Viz 的 shared image 搬進預算表（B4、B5、C2）。
- 每個 renderer 同時的載入數的上限（C2）。
