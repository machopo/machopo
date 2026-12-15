# RFC 0211 的進度：請求的結果和預算

開始日期：2026-12-14

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：送的結果 | 完成 | 2026-12-14 |
| 第 2a 段：型別、編號、模型和同步呼叫 | 完成 | 2026-12-14 |
| 第 2b1 段：編號、找到等的表、載入和導覽 | 完成 | 2026-12-14 |
| 第 2b2 段：blob、WebSocket、`SharedWorker`、選單 | 完成 | 2026-12-14 |
| 第 2b3 段：IndexedDB | 完成 | 2026-12-14 |
| 第 2c1 段：Browser 的編號、導覽、port、shared worker、`versionchange` | 完成 | 2026-12-14 |
| 第 2c2 段：visual state、hit test、貼上、WebDriver、CDP、截圖 | 完成 | 2026-12-14 |
| 第 3a 段：佇列滿 | 完成 | 2026-12-14 |
| 第 3b 段：焦點交接 | 完成 | 2026-12-15 |
| 第 3c 段：期限、沒有回應、`BeginFrame`、關分頁 | 完成 | 2026-12-15 |
| 第 4 段：預算表 | 完成 | 2026-12-15 |

## 第 1 段：送的結果

### 做了什麼

- `ipc`：帶管道的訊息在開管道時才發現通道已經結束的，照實回 `SendError::Gone`（原本報成 `Refused`）。
- `protocol`：`send_over(_in_lane)` 回 `Result<(), SendError>`，`SendError { Gone, Refused }`；`Refused` 照舊記一行 error，不再回 `Ok(())`。`BrowserSender`、`RendererSender`、`CompositorSender`、`CompositorFrameSinkSender` 都回 `SendError`，`--single-process` 的 `Way::Local` 只回 `Gone`；拿掉 `BrowserGone`、`ChannelGone`、`CompositorGone`、`VizGone`（`RendererGone` 留給 scheduler 自己的 `post`）。
- 讀送的結果的地方：暫時把四個 sender 的 `send` 換成不是 `Result`、每個方法都標 `#[deprecated]` 的型別，`cargo check --workspace --all-targets --keep-going` 列出每一個讀結果的地方（`let _` 照樣編得過，不列），共 58 處，其中 46 處在測試裡（`unwrap`、比對結果），正式程式 12 處：
  - Browser 的包裝 5 處（`RendererHandle::send`、`send_process`、`send_input_event`，`RenderProcessHost::send_process`、`send_to_root`）：`Gone` 和 `Refused` 分開記，不再都說「renderer is gone」。被拒的輸入事件等不到 ack，和 renderer 不回答一樣，由第 3 段的期限處理。
  - compositor 1 處：`LayerTreeFrameSink::submit_compositor_frame` 回傳送出去了沒有；送不出去的 frame 不算畫了（swap promise 收到 `None`、輸入照舊對著上一個畫出來的文件），`BeginFrame` 回 `DidNotProduceFrame`。原本被拒的 frame 讓 Viz 一直等那個 `BeginFrame` 的回答，那個頁面再也拿不到 `BeginFrame`。
  - 字型 thread 1 處：被拒的 `FontFiles` 改送空的，renderer 不再永遠等；renderer 不在了就不送。
  - renderer 5 處：`BroadcastChannel` 送不出去時放掉附件（兩種錯都對，不變）；剪貼簿和文字輸入的 4 個通知記下是哪一種錯（原本都說 channel closed）。
  - 217 個 `let _` 照舊兩種都丟（第 2 段把等回答的換成請求的型別）。

### 做過的檢查

- **Mutation test（2026-12-14，Linux，14/14 抓到）**：spec 是這個資料夾的 `mutate.toml`。`ipc` 開管道時發現通道結束的報成 `Refused`、`send_in` 不管管道發現了什麼（2）；`protocol` 被拒報成送到、通道結束報成被拒、同一個 process 的 Browser 不在了報成被拒、沒綁 sink 的 frame sink 報成被拒（4）；compositor 送不出去的 frame 算畫了、算成畫出來的文件、算成畫出來的 commit，channel sink 說每個 frame 都送了，compositor thread 不在了報成被拒（5）；renderer main thread 不在了報成被拒（1）；字型 thread 被拒的 `FontFiles` 不補空的、renderer 不在了還補（2）。一次全部抓到。
- 沒有測試的：Browser 的包裝和 renderer 的 4 個通知只改了 log 的內容（分開記 `Gone` 和 `Refused`），行為不變。
- **整個 workspace（2026-12-14，Linux）**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通過；`cargo test --workspace --no-fail-fast` 70 個測試 binary 7,453 個通過、2 個 ignored；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 和 `protocol_overview.py --check` 通過。`sanity.py boundary` 擋下 compositor 測試裡寫了 `VizMsg`（Browser 那一側的型別），改成只看有沒有送到。
- **熱路徑計數**：`shell` 的 `hot_paths::` 14 個都通過，成功的路上送的訊息數、thread 和同步呼叫都不變。
- **`test.py boundary`（2026-12-14，Linux）**：65 個情境，64 個照預期；`history-state-after-a-redirect` 非預期地通過（另一個 site 的文件讀不到這個 entry 的 `history.state`）。連跑三次都通過；把這一段的改動拿掉、在 `main`（d1f51901）上跑也一樣通過，所以不是這一段改的，是 RFC 0205 收尾（9009db3c）之後 `main` 上的改動。2026-12-14 決定這份 RFC 不處理：它的預期和 limitations 的條目留給 RFC 0210 那邊改。
- **`bench.py ipc --against main`（2026-12-14，Linux，AMD Ryzen AI 9 HX 370，接電源，每邊 3 次輪流）**：中位數的比（這一段 ÷ `main`）`fetch-body` 1.00、`script` 1.01、`frame-round-trip` 0.99、`cookie-round-trip` 0.98、`post-message` 1.00，95% 區間都重疊：吞吐量和來回的時間不變。

## 第 2a 段：型別、編號、模型和同步呼叫

### 做了什麼

- **型別**（`protocol` 的 `request.rs`）：`RequestFailure { NotSent, Gone, Dropped, ReplyRefused }`（`SendError` 的 `Refused` 對到 `NotSent`、`Gone` 對到 `Gone`）、`RequestIds`（從 1 開始的 atomic 計數）、`RequestRoute`（local root、worker）、`ReplyWay`、`Responder<W>`。`respond` 消耗它，回答被通道拒絕時改送 `RequestFailed { reason: ReplyRefused }`，沒回答就被丟掉時 `Drop` 送 `RequestFailed { reason: Dropped }`，對方不在時什麼都不送；`try_respond` 另外回傳送的結果，給回答沒送到時要撤回的地方。`RendererMsg::RequestFailed { id, worker, reason }`，固定大小。
- **編號**：renderer 的同步呼叫用 main thread 的 scheduler 上的一個 `RequestIds`，取代 `call_ids`。載入、blob、WebSocket、worker 各自的計數照舊，2b 換（第 2 段開始時說好的）。
- **等回答的表**（`base` 的 `sequence_manager/sync_replies.rs` 的 `SyncReplies`，拆成自己的檔案，模型的指紋只看它和 `request.rs`）：呼叫在送出之前登記（`expect_reply`），送不出去時拿掉（`forget_reply`）；回答只留給登記了、還沒有回答的呼叫，放棄了的、沒送出的、第二個、沒人問的到了就丟掉；放棄時拿掉；thread 結束時清空，之後不再登記。原本回答不論有沒有人等都放進表裡，放棄之後晚到的回答一直留到 thread 結束。
- **同步呼叫**：`sync_call(_of)` 的 `send` 回傳送的結果，送不出去當場失敗（`NotSent` 或 `Gone`）；收到 `RequestFailed { worker: None }` 時交給 `sync_wait`，`worker: Some` 的交給那個 worker 的 thread（那邊收的一半在 2b）；放棄（local root 結束、renderer 結束）是 `Gone`。呼叫的地方照決定 8：
  - 字型的四種：當成沒有這個字型。
  - `document.cookie` 是 `""`，`navigator.cookieEnabled` 是 `false`。
  - storage：沒有 area，`SecurityError`，下次用時再問。
  - `window.open`：`null`，當成被擋下的彈出視窗（`NewWindow::Blocked`，不消耗 user activation）。
  - main thread 的同步 XHR：`NetworkError`；送出去了的（失敗不是 `NotSent`）照舊告訴 Browser 取消（`CancelSyncResource`）。原本 local root 或 renderer 結束時是 `Aborted`，改成和其他失敗一樣是 `NetworkError`（決定 8 的「失敗」包括對方不在）；那時文件正在離開。
- **worker 的同步載入**（同步 XHR、`importScripts`、主 script）：renderer 這一側送不出去時當場失敗（同步 XHR 是 `NetworkError`，其他的是載入失敗），原本照樣等，等的是不會來的回答。Browser 那一側走的是一般的非同步載入，`Responder` 和收 `RequestFailed` 的一半跟著 2b 的載入一起做（第 2 段開始時說好的範圍調整）。
- **Browser 回答的地方用 `Responder`**：
  - 字型 thread：拿掉自己補回答的 `nothing`、`refuse`、`send`；壞的問題、字型 thread 不在時把 responder 丟掉，renderer 收到 `Dropped`。
  - cookie 的兩個 `done`（RFC 原本放在 2c，跟著 cookie 在這裡做掉）：壞的請求丟掉 `done`。
  - storage：`DomStorageContext::open` 收一個 `OpenAnswer`，回答沒送到時剛做出的那一份不算 renderer 有的（下次照樣給它內容，不讓它只有一份空的）；frame 不在、沒有 storage key 的照舊明確回答「沒有」，不是失敗；frame 沒有 host 的原本不回答，現在是 `Dropped`。
  - `CreateNewWindow`：`window_opened`、`window_ignored` 回傳送的結果；回答沒送到時 `shell` 關掉已經建好的分頁（`BrowserView::add_or_close_opened`），不留沒有頁面拿著的分頁。
  - 同步的載入：`LoadAnswer`（同步的用 `Responder`，非同步的照舊送訊息）。
  - 拿掉不再用的 `RendererHandle::send_process`。`let_underscore_must_use` 的舊債少 17 個（`font_data_service.rs` 3→1、`render_process_host.rs` 30→25、`font_data.rs` 4→0、`documents.rs` 66→61、`worker_thread.rs` 23→22）。
- **`sanity.py`**：`boundary` 核對 `@boundary` 標了 `(sync)` 的回答和 `RendererHostMsg::sync_request_id` 列的一致（detached 的 renderer 用這份清單在交出之前登記）；新的 `tla` 重算模型開頭記的 SHA-256，`--update` 更新，CI 跑它。`test.py tla` 跑每一個 `crates/*/tla/check.py`（`--crate` 只跑一個）。
- **模型**：`crates/protocol/tla/Requests.tla` 和 `check.py`。不變式：每個呼叫只有一個結果（`OneResult`）、拿到的是自己的回答（`OwnResult`）、等的一方不等不會來的回答（`NoWaitForNothing`）、表裡只有還在等的（`TableHoldsOnlyWaiting`）、thread 結束時表是空的（`EmptyWhenClosed`）；八種拿掉一部分的變體各自找到反例。
- **測試工具**：detached 的 renderer 在 `deliver_gone` 時關掉它的佇列，送給它的照真的 renderer 結束後一樣失敗（原本照樣成功，測不到「回答沒送到」）。

### 和第 2 段開始時說的不同

- **`PendingRequests` 不在 2a**：同步呼叫的表是 scheduler 本來就有的那一張（`SyncReplies`），2a 只有它要等；`PendingRequests` 和 2b 的非同步的等一起做。
- **debug build 的斷言沒有加**：2a 的不變式由 `SyncReplies` 的構造保證（表只經過它的六個方法改），由單元測試和模型守著；斷言和 2b 的 `PendingRequests` 一起加。

### 做過的檢查

- **Mutation test（2026-12-14，Linux，26/26 抓到）**：spec 是這個資料夾的 `mutate-2a.toml`。
  - `base`（6）：沒人等的回答留下、第二個回答蓋掉第一個、結束不清空、結束之後還登記、放棄了不拿掉、沒登記的照樣等（卡住，超過 600 秒，算抓到）。
  - `protocol`（4）：沒回答就丟掉不報失敗、被拒不報失敗、對已經不在的一方也報失敗、被拒報成對方不在。「對已經不在的一方也報失敗」第一次沒抓到：測試的 `Way` 只記送成功的，看不到多試的那一次；改成也數試了幾次之後抓到。
  - `renderer`（12）：送了才登記、送不出去照樣等、送不出去不拿掉、`RequestFailed` 當成回答、`RequestFailed` 不交給等的呼叫、worker 的交給 main thread、失敗的 cookie 讀到東西、失敗的 `cookieEnabled` 是 true、失敗的同步 XHR 不告訴 Browser 取消、失敗的同步 XHR 是 `Aborted`、失敗的字型當成有、worker 的載入送不出去照樣等（卡住，算抓到）。
  - `browser`（4）：回答沒送到的 storage area 留著算 renderer 有的、新視窗的回答一律說送到了、壞的字型問題不回答、同步的載入不回答（`shell` 的 `hot_paths::a_sync_xhr` 抓到）。
- **只靠審查的**：`shell` 在新視窗的回答沒送到時關掉分頁（`docs/test-gaps.md`）；renderer 的 `window.open` 把失敗當成 `Blocked`（建 `RendererFrameClient` 的單元測試要它全部的欄位，這一支是同一個 `match` 的一個分支）。
- **測試（2026-12-14，Linux）**：`cargo test -p base -p protocol` 通過；`renderer` 的 lib 226 個；`browser` 的 lib 196 個、`it` 378 個；`shell` 117、14、1041 個（含 `hot_paths::` 的 14 個：成功的路上的訊息數、thread、同步呼叫的數目不變）。`test-gaps.md` 拿掉兩條（壞的 cookie 請求照樣回答、字型 thread 補回答）：現在由 `Responder` 保證。
- **模型**：`python3 scripts/test.py tla --crate protocol`：沒有拿掉東西的成立（`Calls` 2 時 164 個狀態、3 時 1,235 個），每一種拿掉的找到它列的反例。
- **靜態檢查**：`cargo fmt --check`、`base`、`protocol`、`renderer`、`browser`、`shell` 的 clippy（`-D warnings`）通過；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`、`tla` 和 `protocol_overview.py --check` 通過；`sanity_boundary_test.py` 20 個通過。
- **`test.py boundary`（2026-12-14，Linux）**：相關的 9 個情境（`sync-xhr-over-a-message`、`worker-sync-xhr-over-a-message`、`many-cookies`、`storage-quota`、`local-storage-churn`、`long-window-name`、`storage-events-to-another-tab`、`upload-over-a-message`、`nothing`），8 個照預期。`sync-xhr-over-a-message` 的預期改成頁面的檢查失敗和 Browser 的記憶體（`send()` 丟 `NetworkError`），不再是沒有結束、頁面不回應；`worker-sync-xhr-over-a-message` 照舊（worker 收 `RequestFailed` 的一半在 2b）。`long-window-name` 非預期地通過：Browser 的記憶體長了 117–122 MiB（連跑四次），上限 128 MiB；在 `main`（425b131c）上用同樣的 `ci` profile 跑三次也一樣通過（116–122 MiB），不是這一段改的。第 1 段在 d1f51901 上跑時它超過上限。2026-12-14 決定這份 RFC 不改它的預期，和 `history-state-after-a-redirect` 一樣。
- **`bench.py ipc --against main`（2026-12-14，Linux，AMD Ryzen AI 9 HX 370，接電源，每邊 3 次輪流）**：中位數的比（這一段 ÷ `main`）`fetch-body` 1.05、`script` 1.01、`frame-round-trip` 1.02、`cookie-round-trip` 1.02、`post-message` 1.00，95% 區間都重疊。`fetch-body` 同一版本每次之間就從 2,645 到 3,122 MiB/s，這一段沒有改非同步載入的路。
- **不穩定的測試**：`shell` 的 `resize_observers::entries_are_read_as_their_observer_is_called` 在背景編 `ci` profile、同時跑整套時失敗一次。它在 `load` 之後等 300 ms 就報結果，忙的時候下一個 frame 還沒來，少了最後的 `first a:40`：同時跑四份整套、旁邊連跑 30 次，失敗 2 次，都是這樣。這個測試從第一個 commit 就沒改過，不經過同步呼叫，和這一段無關；2026-12-14 決定在 `main` 上另外修（改成等條件，不等時間）。

## 第 2b1 段：編號、找到等的表、載入和導覽

### 做了什麼

- **編號**：renderer 的請求全部用 main thread 的 scheduler 上的那一個 `RequestIds`（`MainThreadScheduler::next_request_id`）：main thread 的載入和導覽（原本兩個 thread-local 的計數）、worker 的載入（原本每個 worker 自己的）、`EventSource`、dedicated worker 的主 script（`DedicatedWorkerCreated` 和 `DedicatedWorkerScript` 加上 `request_id`）。
- **`Responder` 的部分和 `forget`**：`send_part` 送回答之前的部分（轉址、回應的 head），交回 `Responder`；被拒時和回答被拒一樣送 `ReplyRefused`、之後不再送。`forget` 什麼都不送：renderer 取消、載入的 client 不在、導覽在別的 renderer commit。
- **Browser 的載入**：每個載入的 `Responder` 放在 IO thread 的載入表的那一筆（`HeldLoad`；Chromium 的 `URLLoader` 拿著它的 client）。轉址和 head 用 `send_load_part`（鎖外送，送完放回；那時已經被取消的 forget），回答用 `answer_load`；renderer 取消（`CancelResource`、`CancelSyncResource`）和 client 不在時 forget；`net` 沒回答就放掉它的 callbacks 時（`LoadCallbacks` 的 `Drop`）那一筆拿掉，`Responder` 送 `Dropped`。那一筆在開始載入之前放進去、不拿著鎖開始（`net` 可能當場放掉 callbacks，拿著鎖會死結）；同步載入的轉址在 handle 回來之前到的記在 `follow_when_started`。worker 的主 script 的載入也是一筆（`LoadKey::WorkerScript` 帶著編號）。拿掉 `LoadAnswer`。
- **Browser 的導覽**：`BeginSource` 拿著 `Responder`，收到 `BeginNavigation` 的地方做出它（路由到送它的 local root）。丟掉時回 `NavigationDropped`（`dropped`），commit 時 forget（`commits`，四個 commit 的地方），其他沒回答就放掉的送 `RequestFailed { Dropped }`：發起者已經換出去、frame 已經不在、`InitiatedElsewhere` 沒有人接。原本這幾條路什麼都不說，子 frame 的父文件的 `load` 一直等。`InitiatedElsewhere` 不再是 `Clone`。
- **renderer 找到等的表**（決定 9）：IO thread 收到 `RequestFailed { worker: None }` 先交給 `SyncReplies`（`post_reply` 交還沒有呼叫要的），沒有呼叫要的排成 main thread 的 task。main thread 依序問 `EventSource`、載入（`RequestUrls`，多記是不是串流）、各 frame 的導覽（`navigating_frame`），做出那一種原本的失敗訊息：串流的是帶錯誤的 `ResourceComplete`，其他載入是 `ResourceResponse` 的錯誤，導覽是 `NavigationDropped`。`navigation_dropped` 對 main frame 也做。worker 的 thread 收到 `RequestFailed` 時，module 的載入當成回應的錯誤，其他（`fetch()`、XHR、`EventSource`）當成串流的結束；同步載入（同步 XHR、`importScripts`）是網路錯誤；啟動時等主 script 的迴圈收到它時是 `Worker` 的 `error`。
- **送不出去**：main thread 的子資源、`LoadSink` 的載入和 `fetch()`、`navigate` 和 `navigate_child` 送不出去時排一個 `RequestFailed` 給自己（`post_not_sent`），走上面同一條路；worker 的 `fetch()` 和 module 的載入排給自己的 thread；`DedicatedWorkerCreated` 送不出去時排給那個 worker；`EventSource` 當場是網路錯誤（在它自己的 task）。`navigate_remote` 和 `navigate_remote_post` 照舊不讀送的結果：renderer 不記等著它們的。
- **斷言**：每一種的表登記時 debug build 斷言同一個編號不登記兩次（`RequestUrls`、`EventSource` 的、worker 的 `fetches` 和 `module_fetches`）。
- **模型**：`Requests.tla` 加上回答之前的部分（`Part`，一個請求一則，界住狀態數）、`Forget`（呼叫已經結束時）、`Async`（不等前一個結束就發下一個）；不變式加上 `EndsWithResult`（部分不結束呼叫）；三種新的拿掉一部分的變體（被拒的部分沒有失敗、部分當成回答、呼叫還在等時 forget）。
- **`let _` 的舊債**少 21 個：`render_process_host.rs` 25→13、`eventsource.rs` 3→2、`documents.rs` 61→56、`worker_thread.rs` 22→19；`sanity.py` 的清單跟著降。拿掉的兩個 thread-local 的計數從允許的 static 的清單拿掉。

### 和第 2b 段開始時說的不同

- **沒有 `PendingRequests`**：2b 開始時寫了，動手時 2b1 的表沒有一張用得上它（每一種都帶著自己的資料和方法），沒有使用者就拿掉；決定 9 就地改了，理由寫在那裡。2a 說「斷言和 2b 的 `PendingRequests` 一起加」的，改成加在每一種的表登記的地方。
- **「每一筆只拿掉一次」沒有斷言**：放棄之後晚到的回答找不到那一筆是正常的，拿掉的地方分不出「拿第二次」和「晚到」；一筆只拿得到一次由 map 本身保證。

### 已知、留著的

- main frame 的 commit 中途失敗（換 renderer 失敗、renderer 的鎖不對、script engine 的鎖不對）時 `commits()` 已經 forget，原本的 renderer 那一筆導覽留著；後兩種會結束那個 renderer。main frame 等著的導覽頁面看不到。
- `shell` 的 `headless`（測試用的整條 pipeline）不接 `InitiatedElsewhere`：那些導覽等到分頁關掉時才回 `Dropped`。視窗和 automation 走 `BrowserView`，會接。
- 只靠審查的三處寫在 `docs/test-gaps.md`：worker 的主 script 的失敗、main thread 送不出去的幾處、main frame 的導覽被丟掉。

### 做過的檢查

- **Mutation test（2026-12-14，Linux，22/22 抓到）**：spec 是這個資料夾的 `mutate-2b1.toml`。
  - `protocol`（3）：被拒的部分不讓請求失敗、送完部分沒有放回、`forget` 照樣送 `Dropped`。
  - `base`（1）：沒有呼叫要的失敗被收下、不交還。
  - `renderer`（12）：沒有呼叫要的失敗被丟掉、串流的失敗當成回應、表裡的失敗忘了串流、同一個編號登記兩次不報、找不到 `EventSource` 的、找不到載入的、找不到導覽的、不往子 frame 找導覽、`EventSource` 送不出去照樣等、worker 的同步載入收到失敗照樣等、worker 的 module 的失敗當成串流、worker 的 `fetch()` 送不出去照樣等。
  - `browser`（6）：送部分時被取消的又回答一次、`net` 放掉的那一筆留著、取消的載入回 `Dropped`、丟掉的導覽只回失敗、commit 的導覽回失敗、發起者換出去的導覽什麼都不說。
  - 第一次跑時兩個沒過：worker 的 `fetch()` 那個 mutant 寫錯編不過，改了重跑抓到；「送部分時被取消的又回答一次」沒抓到：測試照著 `send_load_part` 的步驟自己做了一遍，沒有走到那段程式。把「放回去或 forget」抽成 `give_back`，測試呼叫它之後抓到。
- **新的測試**：`protocol` 的部分、被拒的部分、`forget`；`render_process_host` 的載入的部分和回答一次、`net` 放掉時回失敗而取消和 client 不在時不說、送部分時被取消、導覽回答一次；`web_contents` 的發起者換出去的導覽回失敗；`it` 的 `navigation` 的子 frame 的導覽被放掉、父文件的 `load` 不再等它（把發起者改成別的分頁的 frame，再丟掉 `InitiatedElsewhere`；走完整條路）；renderer 的 `RequestUrls` 的失敗、同一個編號兩次、`task_queue` 的沒有呼叫要的失敗排給 main thread、`render_thread` 的失敗在每一種的表裡結束、`EventSource` 送不出去、worker 的同步載入收到失敗、worker 的失敗照種類、worker 的 `fetch()` 送不出去。
- **測試（2026-12-14，Linux）**：`cargo test -p base -p protocol -p renderer -p browser -p shell` 通過：`base` 24；`protocol` 72、19；`renderer` 的 lib 234 個、另一組 6 個；`browser` 的 lib 201 個、`it` 379 個；`shell` 117、14、1041 個。
- **模型**：`python3 crates/protocol/tla/check.py`：沒有拿掉東西的成立（同步的 `Calls` 2 時 878 個狀態、3 時 28,369 個，非同步的 `Calls` 2 時 1,658 個），十一種拿掉一部分的各自找到它列的反例（三種大小各一次，共 36 次）。
- **靜態檢查**：`cargo fmt --check`、`base`、`protocol`、`renderer`、`browser`、`shell` 的 clippy（`-D warnings`）通過；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`、`tla` 和 `protocol_overview.py --check` 通過。
- **`test.py boundary`（2026-12-14，Linux）**：放不進一則訊息的 5 個情境（`image-`、`script-`、`upload-`、`sync-xhr-`、`worker-sync-xhr-over-a-message`），都在 2 秒內結束。`image-over-a-message` 的頁面的檢查變成通過（`<img>` 觸發 `error`），預期改成只剩 Browser 的記憶體；其他 4 個的結果不變，失敗的樣子變了：`<script>` 是 `error`，上傳（頁面和 worker）是 `TypeError: Failed to fetch`，worker 的同步 XHR 是 `NetworkError`（原本 worker 一直等）。情境的註解跟著改。整套和 `--explore` 照原定在 2b 做完時跑。

## 第 2b2 段：blob、WebSocket、`SharedWorker`、選單

### 做了什麼

- **編號**：blob 的讀、web tests 的 `AcquireTestBlob`、`WebSocket` 的連線、`SharedWorker` 的連線和 `<select>` 的選單都用 renderer 的那一個 `RequestIds`。blob 的 transport 和 `PortBridge` 拿著它；`WebSocket` 的編號由 `dom` 的 `set_websocket_ids` 從外面給（原本 `dom` 自己一個計數，renderer 再給每個 renderer 一個），main thread 和每個 worker 的 engine 都接到同一個。`ShowPopupMenu` 和 `PopupMenuClosed` 帶著編號。
- **Browser 的 blob**：`Read` 和 `AcquireTestBlob` 在處理之前做出 `Responder`（worker 的路由到那個 worker），每條路都用它回答；壞訊息的那兩條（沒有權限的 blob、web tests 以外的 `AcquireTestBlob`）不回答，`Responder` 送 `Dropped`。
- **`WebSocket`**：`net` 給事件的 callback 換成 `WebSocketEvents`（閉包照樣是），加上 `aborted`：連上之後被 `Abort` 或 command 的 channel 關掉、不送 `Closed` 就結束時呼叫（握手中的取消照舊送 `Closed`）。Browser 的 `ToRenderer` 拿著 `Responder`：`Closed` 是回答，之前的事件是部分，被拒的部分讓連線失敗；`aborted` 時 forget。超過上限的連線照舊回 `Closed`（1006），經過 `Responder`。renderer 的 `WebSocketManager` 的表收到 `RequestFailed` 時拿掉那一條、取消它的 blob 的讀、送 `Abort`，頁面看到 `error` 和 `close`（1006；已經呼叫 `close()` 的只有 `close`）；`Open` 送不出去時同樣就地失敗，不送 `Abort`。
- **`SharedWorker`**：新的 `RendererMsg::SharedWorkerConnected { client_id }`，port 交給 client 之後送，`client_id` 是請求的編號；worker 在連上之前自己結束時也送它（決定 10）。Browser 的等 worker 啟動的那一筆（`PendingClient`）拿著 `Responder`：被拒時回 `SharedWorkerError`；client 的文件不在時放掉（`Dropped`，renderer 那一筆拿掉；engine 已經先拿掉那個 frame，頁面看不到 `error`）；client 的 local root 或 renderer 不在時 forget（renderer 那一筆隨著 local root 拿掉）。renderer 的 `Workers` 多一張 `connecting`（編號 → local root），`SharedWorkerConnected` 或 `SharedWorkerError` 來時拿掉，`RequestFailed` 時是 `SharedWorkerError`，送不出去時排給自己。
- **選單**：Browser 的 `WebContents` 開著的選單拿著它的 local root 和 `Responder`。同一個 local root 再開一個時前一個 forget（renderer 已經換掉它）；別的 local root 的讓位時回取消；`HidePopupMenu` 和 local root 不在時 forget。renderer 的 local root 記著開著的選單的 select 和編號（`ShownPopup`），只收那個編號的 `PopupMenuClosed`；`RequestFailed` 時當成取消；`ShowPopupMenu` 送不出去時排給自己。
- **找到等的表**：main thread 依序問 `EventSource`、載入、`WebSocket`（就地失敗，不回訊息）、blob、`SharedWorker` 的連線、導覽、選單；worker 的 thread 依序問 `WebSocket`、blob、它的載入（`worker_request_failure`）。
- **斷言**：`WebSocket` 的連線、blob 的讀和測試用的 blob、`SharedWorker` 的連線登記時 debug build 斷言同一個編號不登記兩次。
- **`let _` 的舊債**少 15 個：`render_process_host.rs` 13→8、`browser` 的 `websocket.rs` 2→0、`renderer` 的 `blob.rs` 4→2、`documents.rs` 56→52、`renderer` 的 `websocket.rs` 11→10、`worker_thread.rs` 19→18；Browser 的兩個 `send_to_root`（`RenderProcessHost`、`WorkerHostPool`）沒有使用者，拿掉。

### 和第 2b2 段開始時說的不同

- 沒有。

### 已知、留著的

- worker 的 blob 的讀在 Browser 失敗（`Dropped`）只走得到壞訊息的那條路，那時 renderer 會被結束；測試只看得到它沒有排給 main thread（worker 的路由在 renderer 的 crate 裡，Browser 的測試接不上）。
- `SharedWorker` 的回答的路由（client 的 local root）和不帶 local root 的一樣：renderer 處理 `SharedWorkerConnected`、`SharedWorkerError` 和它的 `RequestFailed` 都不看 local root。照原本 `SharedWorkerError` 的路由送；那個 mutant 是等價的，不在 spec 裡。
- 只靠審查的兩處寫在 `docs/test-gaps.md`：選單送不出去（併進 main thread 送不出去的那一列）、worker 的 `WebSocket` 的編號。

### 做過的檢查

- **Mutation test（2026-12-14，Linux，45/45 抓到）**：spec 是這個資料夾的 `mutate-2b2.toml`。
  - `net`（2）：連上之後被 abort、被放掉時不告訴給事件的一方。
  - `browser`（17）：`WebSocket` 的 `Closed` 當成部分送、送完部分沒有留下回答用的、被 abort 的回失敗、超過上限的不回答；壞的 blob 的讀和 web tests 以外的測試用 blob 被 forget、worker 的 blob 的讀的失敗排給 main thread；`SharedWorker` 交了 port 不說連上、自己結束的 worker 讓連線失敗、被拒的 forget、文件不在的 forget、local root 不在的回失敗；選單關了不回答、同一個 local root 換掉的回失敗、別的 local root 的讓位時 forget、藏起來的回失敗、local root 不在的回失敗。
  - `renderer` 的 blob（8）：找不到失敗的讀、找不到失敗的測試用 blob、讀和測試用 blob 送不出去照樣等、測試用 blob 的回答收兩次、main thread 和 worker 不問 blob 的表、main thread 的讀送不出去照樣等。
  - `renderer` 的 `WebSocket`（9）：連線用自己的計數（blob 的 transport 給的、main thread 的 engine 接的）、頁面已經 `close()` 的失敗照樣觸發 `error`、失敗的沒有 `Abort`、送不出去的永遠不 `close`、送不出去的留在表裡、main thread 和 worker 不問 `WebSocket` 的表、worker 的請求送不出去照樣等。
  - `renderer` 的 `SharedWorker`（7）：不記等著的連線、送不出去照樣等、回答之後還在等、local root 不在之後還在等、不問連線的表、`SharedWorkerConnected` 和 `SharedWorkerError` 之後還在等。
  - `renderer` 的選單（2）：別的請求的回答關掉選單、找不到失敗的選單。
  - 先列了 48 個，跑完 43 個都抓到之後，照「改了什麼」逐處列出路由和接線的 5 個另外跑，都沒抓到：worker 的 blob 的讀和 main thread 的 `WebSocket` 的編號補了測試之後抓到；`SharedWorker` 的回答的路由是等價的（上面）；worker 的 `WebSocket` 的編號和選單送不出去沒有測試走得到，記在 `docs/test-gaps.md`。三個都從 spec 拿掉。
- **新的測試**：`net` 的連上之後被 abort、被放掉時告訴給事件的一方；`browser` 的 `WebSocket` 的事件回答它的 `Open`、blob 的壞的讀和 web tests 以外的測試用 blob 回 `Dropped`（worker 的不排給 main thread）、`SharedWorker` 連上時回答（啟動時和執行中）、worker 不在時說連上、client 不在時照路由說失敗或不說、選單照編號回答、別的 local root 的選單讓位；`renderer` 的 blob 的連線和讀用一個計數、失敗照種類、送不出去、`WebSocket` 失敗時就地失敗、送不出去沒有東西要 abort、worker 的失敗在它那一種的表裡結束、worker 的請求送不出去、`SharedWorker` 的連線等它的回答、main thread 的 blob 的讀和 `WebSocket` 在它們的表裡結束、選單只收自己的回答、engine 的 `WebSocket` 用 renderer 的計數；`dom_js` 的 engine 照 `set_websocket_ids` 給的編號。
- **測試（2026-12-14，Linux）**：`cargo test -p net -p protocol -p dom -p dom_api -p renderer -p browser -p dom_js -p shell` 通過：`net` 188、199；`protocol` 72、19；`dom` 28、356；`dom_api` 65、265；`renderer` 的 lib 245 個；`browser` 的 lib 205 個、`it` 379 個；`dom_js` 10、908（1 個 ignored）、1；`shell` 117、14、1041、6 個（情境跳過）。
- **靜態檢查**：`cargo fmt --check`，`net`、`protocol`、`dom`、`dom_api`、`renderer`、`browser`、`dom_js`、`shell` 的 clippy（`--all-targets -D warnings`）通過；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`、`tla` 和 `protocol_overview.py --check` 通過。`test.py boundary`、`--explore` 和 `bench.py ipc` 照原定在 2b 做完（2b3 之後）時跑。

## 第 2b3 段：IndexedDB

### 做了什麼

- **引擎拿著回答的一方**（決定 11）：`indexed_db` 的 `Reply`（`id`、`forget`），`IndexedDbEngine<R>`、`IndexedDbContext<R>`（預設 `u64`，給測試）。它放在排著的 `open`／`deleteDatabase`、transaction（升級的沒有：它的結束是 `open` 的部分）和排著的操作那一筆，回答時跟著事件交出去（`TargetedEvent::reply`）；`VersionChange`、`Blocked`、`UpgradeNeeded` 和升級的 transaction 的結束不帶。拿掉一筆的每條路：回答（中止的 transaction 排著的操作在中止之前各自回答失敗）；`forget`（`forget_client` 的排著的 `open`、升級、跑著的讀和寫、等著的 transaction 和它們排著的操作；編號 0 的 backfill；失敗的 backfill 和讀到損壞的操作，由 transaction 的中止一起回答）；或跟著引擎被丟掉。
- **transaction 的 key 是 (client, transaction)**：`tx_index` 和唯讀的那一組都是，拿掉另外的擁有者檢查。兩個 renderer（或同一個 renderer 的兩個 worker）的同一個編號不再相撞，`docs/limitations.md` 的那一條拿掉。唯讀的 transaction 在同一輪遇到損壞時，已經結束的照樣從 `tx_index` 拿掉（原本留著）。
- **Browser**：`IdbAnswer`（`Responder<RendererSender>` 加上 worker 和 scope 的路由）。IO thread 收到請求時做出（`IdbAnswer::of`：`Databases`、`Open`、`DeleteDatabase`、`SubmitOp` 照請求的編號，`BeginTransaction` 照 transaction 的編號；`AckVersionChange`、`CloseConnection`、`CommitTransaction`、`AbortTransaction`、`ForgetScope` 不等回答），過期的請求用它回 `Abort`。暫存寫入的佇列的每一項拿著它：transaction 中止和 client 不在時 forget，partition 關掉時丟掉（`Dropped`）。引擎的事件：client 不在時 forget；不帶回答的照路由送，`UpgradeNeeded` 被拒時中止那個升級；帶回答的 `try_respond`，`OpenSuccess` 被拒時關掉那個連線（renderer 收到的是失敗，沒有人會關它）。拿掉 `OwnedReplyTarget` 和 `send_event`。
- **renderer**：IndexedDB 的編號取 renderer 的 `RequestIds`（`dom_api::IndexedDbIds`，`ScriptEngine`、`WorkerEngine` 的 `set_indexed_db_ids`，main thread 和每個 worker 的 engine 都接）。送不出去時（main thread 的 `RendererIndexedDbSink`、worker 的 `send_indexed_db`）排一個 `RequestFailed` 給自己：請求照它的編號；transaction 自己的步驟（編號 0 的 backfill、commit）照 transaction 的編號，並先叫 Browser 中止它（Browser 等著那一步）；`BeginTransaction`、`AbortTransaction` 照 transaction 的編號；其他的沒有。`RequestFailed` 找到等它的 context（`dom_api::indexed_db_request_failure`：`databases()` 的 promise、`open` 和 `deleteDatabase`、操作、transaction），做出那一種原本的失敗（`UnknownError`）；main thread 在 `SharedWorker` 的連線之後、導覽之前問，worker 在它自己的表之前問。
- **協定**：`IdbHostRequest` 的文件寫明每個請求的回答和部分，`TransactionComplete`、`TransactionAbort` 標成 `BeginTransaction` 的回答（`MESSAGES.md`）。
- **`let _` 的舊債**少 5 個：`browser` 的 `indexed_db.rs` 3→0、`documents.rs` 52→51、`worker_thread.rs` 18→17。

### 和第 2b3 段開始時說的不同

- 編號 0 的 backfill（renderer 自己的步驟，沒有人等它的回答）決定 11 沒寫到：Browser 給它的回答的一方只送回答、被丟掉時不說失敗（`AnswerWay::Backfill`）。它送不出去或失敗時，由它的 transaction 的中止讓 `open` 失敗。

### 已知、留著的

- `UpgradeNeeded` 被通道拒絕（資料庫的 metadata 超過 128 MiB）時，Browser 中止那個升級，頁面的 `open` 收到的是 `AbortError`、不是 `UnknownError`：照引擎原本中止升級的路回答，不另外做一條。
- `forget_client` 把 pump 出來的、給那個 client 的事件帶的回答 forget：那時它的每一筆都已經拿掉，讀起來到不了，留著是防禦；不在 spec 裡。Browser 的 `ReadyOutcome::AbortTx` 的 forget 也不在 spec 裡：只有 `PopulateIndex` 走得到，renderer 送的都是編號 0，它的回答的一方 forget 和丟掉一樣（編號不是 0 的，由 transaction 的中止一起回答）。
- 只靠審查的三處寫在 `docs/test-gaps.md`：資料庫在執行中損壞（新的一列）、回答被通道拒絕（新的一列）、transaction 自己的步驟送不出去時的中止和 worker 那一側的接線（併進原本的兩列）。

### 做過的檢查

- **Mutation test（2026-12-14，Linux，36/36 抓到）**：spec 是這個資料夾的 `mutate-2b3.toml`。
  - `indexed_db`（18）：回答不交出回答的一方、transaction 的結束不是它的回答、唯讀的 commit 不是回答、中止的 transaction 排著的操作不回答、中止的升級不回答 `open`、從佇列拿下的 `deleteDatabase` 不回答、編號 0 的 backfill 和失敗的 backfill 被丟掉；client 不在時丟掉它的 transaction、排著的操作、排著的 `open`、升級的 `open`、升級的 transaction、跑著的讀、跑著的寫、等著的 transaction；別的 client 的同一個編號算重複、跑著的寫只照編號找。
  - `browser`（7）：transaction 沒有回答的一方、backfill 像請求一樣失敗、client 不在時回答失敗、暫存佇列放掉時寫入失敗、中止的 transaction 的暫存寫入失敗、client 不在時暫存寫入失敗、partition 關掉時 forget 暫存寫入。
  - `renderer`（6）：backfill 送不出去時讓它自己失敗、commit 送不出去不中止、`BeginTransaction` 送不出去什麼都不失敗、main thread 送不出去照樣等、main thread 的 engine 用自己的計數、main thread 不問 engine 的表。
  - `dom`、`dom_api`、`dom_js`（5）：engine 給了 renderer 的計數照樣自己數、找不到 `databases()` 的 promise、失敗的 `open` 當成操作、失敗的操作的 transaction 不對、找不到失敗的 transaction。
  - 第一次跑時一個編不過（`end_tx` 的 `R` 沒有 `Reply`，叫不了 `forget`），改成丟掉之後重跑抓到。
- **新的測試**：`indexed_db` 的 `replies`（5 個：每個回答交出它的請求的那一個、client 不在的 forget 不失敗、引擎被丟掉時它拿著的都丟掉、兩個 client 用同一個編號、沒有人等的 backfill 被 forget）；`browser` 的 context 關掉時它拿著的失敗、client 不在的不失敗、編號 0 的不失敗，transaction 中止和 client 不在時暫存寫入不失敗、partition 關掉時失敗；`renderer` 的 `idb_not_sent` 的每一種、main thread 送不出去排給自己、engine 的編號取 renderer 的計數、失敗在 engine 的表裡找到；`dom_js` 的 `indexed_db_failures`（2 個：`databases()`、`open`、`deleteDatabase` 失敗是 `UnknownError`；失敗的操作觸發 `error`、失敗的 transaction 中止）。
- **測試（2026-12-14，Linux）**：`cargo test -p indexed_db -p protocol -p dom -p dom_api -p browser -p dom_js -p shell` 和 `cargo test -p renderer --lib` 通過：`indexed_db` 22；`protocol` 72、19；`dom` 28、356；`dom_api` 65、265；`renderer` 的 lib 248 個；`browser` 的 lib 206 個、`it` 379 個；`dom_js` 10、910（1 個 ignored）、1；`shell` 117、14、1041、6 個（情境跳過）。第一次一起跑時 `indexed_db` 的 `it` 連結失敗（`rust-lld` 找不到兩個 `drop_glue` 的隱藏符號，單獨編得過）：增量編譯的舊產物，`cargo clean -p indexed_db` 之後沒有再發生。
- **成本（2026-12-14，Linux，決定 11 說的一次性量測）**：暫時在 `bench.py ipc` 加一個頁面（一個 transaction `put` 1 萬筆，再用另一個 transaction 一筆筆 `get` 回來；每個請求的 µs，熱身 2 次、量 10 次，每邊 5 個 machopo 輪流），量完拿掉。`main` 在這個 branch 開出來之後有別的程式改動，所以和開出來的地方（`425b131c`）比：17.2 µs（16.9–17.3）對現在的 17.6 µs（17.4–17.8），1.02 倍；再和 `HEAD`（2b1，沒有 2b2、2b3）比：19.4 µs（19.3–19.6）對 17.4 µs（17.3–17.6），0.90 倍。2b1 以前沒有改到 IndexedDB 的檔案，兩次的方向相反，版本之間的差比要量的大：2b3 的成本在這個量測裡看不出來。讀程式，每個請求多的是 IO thread clone 一個 `RendererSender`（一個 `Arc`）、命令和事件多搬約 100 bytes、renderer 的編號多一次間接呼叫和一個 atomic 的計數。
- **靜態檢查**：`cargo fmt --check`，`indexed_db`、`protocol`、`dom`、`dom_api`、`renderer`、`browser`、`dom_js`、`shell` 的 clippy（`--all-targets -D warnings`）通過；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`、`tla` 和 `protocol_overview.py --check` 通過。
- **第 2b 段做完時：`test.py boundary`（2026-12-14，Linux）**：65 個情境，63 個照預期，2 個非預期地通過。`indexeddb-transactions-in-two-sites` 是這一段修好的（兩個網站的 transaction 不再相撞），預期改成通過、註解跟著改；`long-window-name` 和第 2a 段時一樣（Browser 長了 116–122 MiB，上限 128 MiB；在 `425b131c` 上也通過），照當時的決定不改。`--explore 20`：20 個都照預期（5 個通過；15 個是 renderer 因為 `DetachUnknownFrame`、`SrcdocOfUnknownFrame` 被結束，和這套的種子預期的一樣）。
- **第 2b 段做完時：`bench.py ipc --against 425b131c`（2026-12-14，Linux，AMD Ryzen AI 9 HX 370，接電源，每邊 3 次輪流）**：和 branch 開出來的地方比（`main` 之後有別的程式改動），中位數的比（現在 ÷ `425b131c`）`fetch-body` 1.02、`script` 1.00、`frame-round-trip` 1.02、`cookie-round-trip` 1.01、`post-message` 0.98，95% 區間都重疊：吞吐量和來回的時間不變。

## 第 2c1 段：Browser 的編號、導覽、port、shared worker、`versionchange`

### 做了什麼

- **編號**：`RenderProcessHost` 建一個 `RequestIds`，送給那個 renderer 的 UI thread、IO thread、port router 和 IndexedDB 共用；port router 原本整個 router 一個的計數（`tellings`）改用它。`PortReleased`、`PortLane`、`CommitNavigation`、`CommitSameDocumentNavigation`、`SharedWorkerInit` 和 IndexedDB 的 `VersionChange` 帶 `browser_request_id`；`PortLaneLeft` 帶它回答的那一個。
- **失敗**：`RendererHostMsg::RequestFailed { id, owner, reason }`，`RequestOwner` 是 `Ui`、`Ports`、`IndexedDb`。`ReplyWay` 的路由一般化（`type Route`），`BrowserSender` 實作它。IO thread 照 `owner` 交給 port router、IndexedDB，`Ui` 的轉給 UI thread（`local_root: None`）；新的 `Route::EveryTab` 交給每一個分頁和 shared worker 服務，各自用 (renderer, 編號) 找。
- **`RendererGone` 送給每一個分頁**（`Route::EveryTab`；shell 的 `BrowserView`、headless 和多分頁的測試的 harness 跟著改）。分頁丟掉送給那個 renderer、還在等的同文件的 traversal；別的 renderer 開始、在等時間窗的導覽當成時間窗結束，繼續。`unload()`、`abandon()` 放掉的 host 補送一個 `RendererGone`：之後它說的不再轉，等它的不會再聽到它。
- **commit**：frame tree 的 `committing` 記著 (renderer, 編號)。renderer 的 `Responder` 由 `DidCommitNavigation` 回答，被丟掉（local root 不在、被別的導覽取代）時 Browser 的 `commit_failed`：speculative 的照 `discard_speculative` 丟掉，在 frame 目前的 host 的拿掉那一筆、停止；發起的 renderer 收到 `NavigationDropped`。送不出去時走同一條路。
- **同文件的 traversal**：`SentTraversal`（renderer、編號、導覽的編號），回答用 (renderer, 導覽的編號) 找（原本同一個分頁的任何 renderer 都能結束別的 frame 的）；失敗時不是 `Gone` 的重新載入那個 entry 的文件（和 `SameDocumentNavigationFailed` 一樣），`Gone` 的 `did_stop`。
- **時間窗**：`NavigationCancellationWindowEnded` 不屬於哪一個 local root，每一個分頁都聽到（原本 Browser 轉給同一群的分頁）。
- **port**：`PortReleased` 失敗（holder 沒交回）關掉那一端，另一端的 holder 收到 `PortClosed`；`PortLane`（叫 writer 停）失敗關掉 writer 自己那一端，它的另一端在路上，到了之後先收到交回的、再收到 `Closed`。
- **shared worker**：`CreateSharedWorker` 失敗或送不出去時照 `on_script_failed`（renderer 那一側的 `StartAnswer`：腳本跑起來或失敗時回答，重複的啟動 `forget`）。
- **IndexedDB 的 `versionchange`**：送之前用 (renderer, 編號) 記著它等的連線，renderer 的 `IdbEventAnswer`（`AdoptedIdbEvent.answer`）在 ack 時回答、被丟掉時送失敗；失敗時照 `close_connection`，等它的 `open` 往下走。
- **renderer**：這幾種請求都做 `Responder`（`port_bridge`、`render_thread`、`documents`、`worker_thread`、`blob` 的 IndexedDB 事件），沒有那個 local root 的 commit 和 traversal 回失敗。轉址跟隨的核對：不跟轉址的路都已經取消（`take_root` 送 `CancelResource`）或是 `EventSource`（Browser 自己跟），`ReceivedRedirect` 加上 debug build 的斷言：還在表裡的請求的 local root 一定在。
- **模型**：`Requests.tla` 描述兩個方向：等的一方有幾張表（`Tables`），失敗交給每一張（只有等那個編號的那一張會動），通道結束時告訴每一張。新的兩個 mutation（失敗只交給別的表、結束只告訴一張）都找得到反例。
- **`let _` 的舊債**少 13 個：`documents.rs` 51→46、`worker_thread.rs` 17→9。

### 和第 2c1 段開始時說的不同

- 時間窗的結束不再屬於發起的 local root：原本那個 local root 在時間窗的 task 跑之前就不在時（例如 iframe 導覽最上層之後，Browser 拿掉它的 local root 的訊息先到），結束不會送，被導覽的 frame 扣到那個 renderer 不在為止。決定 12 只說到發起的 renderer 不在的情況。
- `PortLane` 也帶編號（決定 12 只寫了 `PortReleased`）：叫 writer 停的那一則沒回答時，交回的訊息也一樣永遠等。
- `unload()`、`abandon()` 補送 `RendererGone`（決定 12 沒寫到）：放掉的 host 之後不轉它的訊息，原本靠它的通道結束告訴等的一方的，聽不到了。
- main frame 的 commit 失敗時沒有回到原本的文件：main frame 沒有 speculative 的 host，換 renderer 在送 commit 之前就做了。記在 `docs/limitations.md`。

### 已知、留著的

- Browser 送不出去的三處（commit、traversal、shared worker 的啟動）和 `take_failed_commit` 比 renderer 只靠審查，記在 `docs/test-gaps.md`（新的一列）。port 的兩種和 `versionchange` 是固定大小的訊息，renderer 不在時由它不在的那條路收尾，沒有送不出去的那一支。

### 做過的檢查

- **Mutation test（2026-12-14，Linux，28/28 抓到）**：spec 是這個資料夾的 `mutate-2c1.toml`。
  - `browser` 的 IO thread（3）：port、IndexedDB 的失敗不交給它們，UI 的不轉；host（1）：放掉的不補 `RendererGone`。
  - port router（4）：holder 的 `PortReleased` 不等、holder 的失敗什麼都不關、別的編號也關、writer 的失敗關掉在路上的那一端。
  - shared worker（2）：失敗不交給服務、別的 renderer 的失敗讓啟動失敗；IndexedDB（3）：`versionchange` 不等、ack 之後還在等、失敗不關連線。
  - 導覽（7）：時間窗的結束只交給有 frame 在那個 renderer 上的分頁、commit 不記編號、失敗的 commit 不告訴發起的 renderer、失敗不交給分頁、renderer 不在時不結束時間窗、traversal 收任何編號的回答、被拒的 traversal 丟掉不載入。
  - `shell`（1）：`EveryTab` 只交給有 frame 在那個 renderer 上的分頁。
  - `renderer`（6）、`dom_api`（1）：沒有那個 local root 的 commit 不說失敗就放掉、shared worker 的啟動以失敗回答、跑著的 worker 的第二次啟動失敗、沒有東西交回的交回不說失敗就放掉、ack 過的 `versionchange` 失敗、沒有 local root 時不送時間窗的結束；`dom_api` 的 ack 不回答。
  - 先列了 29 個。第一次跑時 IO thread 交給 IndexedDB 的那個沒抓到（測試只看 port），補了經過 IO thread 打開資料庫、失敗讓等著的 `open` 往下走的測試。整套跑時 3 個沒抓到：shared worker 不比 renderer 的那個，`on_script_failed` 自己比 renderer，只有兩個 renderer 的啟動同號時才看得出來（每個 renderer 自己數，都從 1 開始），補了兩個網站的 worker 同號、讓 map 裡排第二的那個失敗的測試；shell 的那個，`browser_view::` 沒有分頁在等別的 renderer，改跑 opener 導覽跨網站的 popup 的測試（`site_per_process::oopif_popup`）；renderer 不在時結束每一個時間窗的那個是等價的：`cancellation_windows_ended` 用 (renderer, 編號) 再找一次，別的 renderer 的找不到，同號的找到的也是自己的，從 spec 拿掉。
- **模型（2026-12-14）**：`python3 scripts/test.py tla --crate protocol` 的 42 列都照預期；三種大小的 `none` 各是 878、28,369、1,658 個 distinct state。新的兩個 mutation（失敗只交給別的表、結束只告訴一張）都找到 `NoWaitForNothing` 的反例。
- **新的測試**：`browser` 的 IO thread 照 `owner` 交出失敗（port、UI；IndexedDB 的經過 IO thread 打開資料庫）、放掉的 host 聽到一次不在、port router 的失敗關掉等著的那一端（holder 和 writer）、shared worker 的啟動失敗（兩個 renderer 同號時是失敗的那一個的）、`versionchange` 失敗時關掉連線、發起的 renderer 不在時導覽不再等、`EveryTab` 的路由；`browser` 的 `request_results`（3 個：renderer 開始的和 Browser 開始的 commit 失敗時退回、traversal 失敗時載入它的 entry）；`renderer` 的沒有那個 local root 的 commit 失敗、時間窗的結束不看 local root、shared worker 的啟動回答一次、`versionchange` 帶著它的回答、`port_bridge` 的失敗；`dom_js` 的 `versionchange` 由 ack 回答。多分頁的測試的 harness 照 shell 把 `EveryTab` 交給每一個分頁；shell 的 `EveryTab` 把 `RendererGone` 以外的也交給有 frame 在上面的分頁的觀察者（`browser_view::a_pages_navigation_shows_in_the_address_field_once_it_commits` 等的是時間窗的結束）。
- **測試（2026-12-14，Linux）**：`cargo test -p protocol -p dom_api -p browser -p renderer -p dom_js -p shell` 通過：`protocol` 72、19；`dom_api` 65、265；`browser` 的 lib 213 個、`it` 382 個；`renderer` 的 lib 252 個；`dom_js` 10、911（1 個 ignored）、1；`shell` 117、14、1041、6 個（情境跳過）。
- **靜態檢查**：`cargo fmt --check`，`protocol`、`dom_api`、`browser`、`renderer`、`dom_js`、`shell` 的 clippy（`--all-targets -D warnings`）通過；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`、`tla` 和 `protocol_overview.py --check` 通過。`test.py boundary` 和 `bench.py ipc` 照決定 12 在 2c 做完（2c2 之後）時跑。

## 第 2c2 段：visual state、hit test、貼上、WebDriver、CDP、截圖

### 做了什麼

- **編號**：visual state、idle frame、WebDriver（包括 `WebContents` 自己問上一層的位置）、`HitTestAt` 和貼上的 token 都取 renderer 的 `RequestIds`，`WebContents` 用 (renderer, 編號) 找、對回呼叫者的編號（`webdriver_asked` 的 key；`visual_state_ids`、`webdriver_placing`、`WebDriver` 的 `OWN_IDS`、`InputRouter` 自己的兩個計數拿掉）。`RequestIdleFrame` 和 `IdleFrameReady` 帶編號。`ClipboardToken` 的號碼就是送 `DeliverClipboardPaste` 的那個請求的編號。
- **renderer**：這五種的 `Responder` 在找 local root 之前做好，local root 不在時被丟掉、送失敗。visual state 和 idle frame 的放進 swap promise（idle frame 的 bool 改成 `Responder` 的清單；沒有 `web_tests` 的 renderer 放掉它），`ExecuteScript` 的放進等它的表（`webdriver::Script`），`HitTestAt` 和貼上的在處理完回答。DevTools 暫停時的 visual state 走同一個 `Responder`。
- **Browser 的失敗**（`RequestFailed { owner: Ui }`，送不出去時就地走同一條）：main frame 的 visual state 失敗時 `ContentsEvent::VisualStateFailed`，別的 local root 的當成沒有 frame 的回答、波次照走；idle frame 同樣（`IdleFrameFailed`）；WebDriver 的進 `take_webdriver_failed`（帶原因）；`HitTestAt` 走逾時的那條路（送給被問的 local root），貼上的 ack 當成到了。
- **換 main frame 的 renderer**：visual state 從表裡拿出來、向新的 renderer 再要一次；WebDriver 的指令進 `take_webdriver_dropped`，在問位置的以 `Dropped` 失敗。main frame 的 renderer 不在時它的 WebDriver 請求以 `Gone` 失敗；分頁當掉時的新指令先不送，等下一個 renderer 時交回。
- **CDP**：`devtools_message` 回傳送的結果，找不到 session 的是 `Gone`；shell 當場以 `TARGET_CLOSED`（被拒的是「命令超過訊息的上限」）回答。renderer 那一側不變（見下面）。
- **shell**：automation 的 `Reply` 換成 `Responder<Outbox>`（`Outbox` 實作 `ReplyWay`，路由是命令的 id 和 session）：沒回答就被丟掉時 client 收到 `the browser let the command go unanswered`，detach、斷線、renderer 的回答照原樣轉出去時 `forget`。截圖、複製、捲動的 visual state 失敗時回 `TARGET_CLOSED`；WebDriver 的失敗照原因回錯誤；交回的指令照編號的順序重送。shell 自己的重送（`RendererRequest`、`resend_to_renderer`）拿掉：visual state 由 `WebContents` 再要，`SentToRenderer` 只剩 WebDriver。headless 的 visual state、idle frame 失敗時結束、回錯誤（原本換 renderer 時一直等）。
- **`ReplyWay` 的路由用參照傳**（`type Route` 不再 `Copy`）：shell 的路由帶 session 的字串。
- **`let _` 的舊債**少 3 個：`render_thread.rs` 12→10、`documents.rs` 46→45、`webdriver.rs` 的那一列拿掉。

### 和第 2c2 段開始時說的不同

- CDP：開始時說 renderer 找不到 session 或 local root 時自己回錯誤，實作時查到那只發生在 local root 已經被 Browser 拿掉時，回的錯誤也送不到，拿掉（RFC 的決定 13 改了那一段）。
- 截圖的 `Reply` 換成 `Responder`：做的時候每一個 automation 的命令的 `Reply` 都換了，不只截圖：沒回答就被丟掉的命令都回錯誤，detach、斷線時 `forget` 的是所有轉給 renderer 的命令。
- 分頁當掉時的 WebDriver 指令：決定 13 沒寫到。原本送給已經不在的 renderer（送不到），shell 在換 renderer 時自己重送；現在不送，換 renderer 時由 `WebContents` 交回，照一般的規則重送或失敗。
- `BrowserView` 不再把 `IdleFrameReady` 轉給觀察者：沒有人用，帶編號之後也對不上。

### 已知、留著的

- Browser 送不出去的 visual state、idle frame、WebDriver、貼上，headless 的兩個失敗和 shell 的命令送不出去只靠審查，記在 `docs/test-gaps.md`（第 2c1 段的那一列加上，和新的一列）。
- script 停在從排版裡跑的地方（frame 借給它用著）時要的 visual state：暫停時畫不出，原本那個請求被拿走就丟了（等的一方一直等），現在 `Responder` 被丟掉、失敗（截圖回 `Inspected target navigated or closed`）。留到暫停之後再做要把它放回 renderer 的佇列，沒有測試做得出那個暫停，先記在 `docs/limitations.md`。

### 做過的檢查

- **Mutation test（2026-12-14，Linux，34/34 抓到）**：spec 是這個資料夾的 `mutate-2c2.toml`。
  - `renderer`（9）：沒有那個 local root 的 visual state、idle frame（有和沒有 `web_tests`）、WebDriver、`HitTestAt`、貼上不說失敗就放掉；回答用別的編號；idle frame 的回答用別的編號；DevTools 暫停時的 visual state 不放進 swap promise。
  - `browser` 的 visual state、idle frame（7）：main frame 的失敗不告訴呼叫者、別的 local root 的不當成回答、失敗和回答不看 renderer、換 renderer 時不再要一次。
  - WebDriver（5）：失敗不交出、換 renderer 時問位置的不失敗、main frame 的 renderer 不在時不失敗、分頁當掉時的指令不等、用呼叫者的編號找。
  - 輸入（5）：`HitTestAt` 失敗時不送、貼上的失敗不當成 ack、失敗不看 renderer；`InputRouter` 送不出去的也等、沒回答的不送。
  - CDP（1）：沒有 session 的命令當成送了。
  - `shell`（7）：沒回答就丟掉的 `Reply` 不回錯誤、detach 和斷線時回錯誤、renderer 的回答轉出去之後再回一次錯誤、visual state 失敗時截圖不回答、WebDriver 的失敗不回答、送不出去的錯誤不是 Chromium 的。
  - 第一次跑 33 個，30 個抓到。用呼叫者的編號找 WebDriver 的那個寫錯了（改了等於沒改），換成真的用呼叫者的編號，又沒抓到：`RendererLauncher::Detached` 的分頁裡 renderer 的編號也從 1 開始，和呼叫者的一樣，測試改用 101 開始的編號。session detach 的那個沒抓到：測試等 detach 的回答時把它前面的錯誤也讀掉了，改成一次讀完 client 收到的。轉出去之後再回一次的沒有測試，補了 session 一直等、收到一次 renderer 的回答的那一種。另外補了 DevTools 暫停時的那個（`devtools_overlay::the_page_is_drawn_while_paused` 抓到）。
- **新的測試**：`renderer` 的沒有那個 local root 的五種（和 `web_tests` 的 idle frame）回失敗；`browser` 的 `InputRouter` 的 `ASK` 送不出去、沒回答時送給被問的 local root，貼上的 token 是請求的編號；`WebContents` 的 visual state（main frame 的失敗、別的 local root 的當成回答、換 renderer 時再要一次）、idle frame、WebDriver（失敗、換 renderer、renderer 不在、當掉的分頁）、輸入的失敗、沒有 session 的 CDP 命令；`shell` 的 `Reply` 回答一次、兩個錯誤的對照，`windowless` 的截圖的 visual state 失敗、轉給 renderer 的命令回答一次（detach、斷線時不回答）、WebDriver 的失敗照原因回答。`browser_view` 的測試的 harness 等分頁的任何 `WebDriverReply`（renderer 的編號不是呼叫者的）；`site_per_process` 的兩個 WebDriver 測試用 `webdriver_request` 拿到 renderer 的編號。
- **測試（2026-12-14，Linux）**：`cargo test -p protocol -p browser -p renderer -p shell` 通過：`protocol` 72、19；`browser` 的 lib 219 個、`it` 382 個；`renderer` 的 lib 253 個；`shell` 119、14、1044、6 個（情境跳過）。第一次整套跑時 `shell` 的 `blob_registry::indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths` 失敗一次（`open profile 2: InUse`，占用的是自己），單獨跑 5 次都過，第二次整套也過；RFC 0193 記過同一個失敗，`docs/test-gaps.md` 的 `dom_storage` 那一列是同一個原因（關閉不等背景 thread 放掉 profile 的鎖），和這一段無關。
- **靜態檢查**：`cargo fmt --check`，`protocol`、`browser`、`renderer`、`shell` 的 clippy（`--all-targets -D warnings`）通過（`InputRouter` 的 `Default` 拿掉兩個計數之後在 macOS 以外可以 derive，那裡 `mac` 是 false，加 `cfg_attr` 的 `#[expect]`）；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`、`tla` 和 `protocol_overview.py --check` 通過。
- **第 2c 段做完時：`test.py boundary`（2026-12-14，Linux）**：65 個情境，64 個照預期；`long-window-name` 非預期地通過，和第 2a、2b 段時一樣（Browser 長了 122 MiB，上限 128 MiB），照當時的決定不改。`--explore 20`：20 個都照預期（3 個通過；17 個是 renderer 因為 `DetachUnknownFrame`、`SrcdocOfUnknownFrame` 被結束，和這套的種子預期的一樣）。
- **第 2c 段做完時：`bench.py ipc --against 425b131c`（2026-12-14，Linux，AMD Ryzen AI 9 HX 370，接電源）**：和 branch 開出來的地方比。每邊 3 次輪流時中位數的比（現在 ÷ `425b131c`）`fetch-body` 1.05、`script` 1.04、`frame-round-trip` 1.01、`cookie-round-trip` 0.98、`post-message` 0.99，`fetch-body` 的 95% 區間只碰在端點；這兩段都沒有改非同步載入的路，那兩個 case 每邊再跑 5 次：`fetch-body` 0.99、`script` 0.95，區間都重疊。吞吐量和來回的時間不變；熱路徑計數（`shell` 的 `hot_paths::`）在上面的 `shell` 的測試裡通過。
- **第 2 段做完時（2026-12-14，Linux）**：`cargo test --workspace` 通過（70 個 binary，7,555 個通過、2 個 ignored）；`cargo fmt --check` 和 `cargo clippy --workspace --all-targets -- -D warnings` 通過；`python3 scripts/test.py tla` 每個 crate 的模型都照預期（`Requests` 的 42 列，`none` 的三種大小是 878、28,369、1,658 個 distinct state，和第 2c1 段一樣：這一段沒有改模型）。

## 第 3a 段：佇列滿

### 做了什麼

- **Browser 給 renderer 的佇列滿**：IO thread 的 `ChannelHost::gone` 把 `Gone::QueueFull` 和壞訊息分開：記 warn「沒有回應」、設一個和 UI 共用的旗標（`RenderProcessHost` 的 `queue_full`，`Arc<AtomicBool>`：和 `file_access`、`devtools_commanded` 一樣是兩條 thread 共用的旗標，只在 `RendererGone` 時讀一次），不再轉 `Err(BadMessageReason::Channel)`。UI 的 `ended()` 看到旗標時當場 kill（不等 `GONE_EXIT_WAIT`），`ChildProcessTerminationInfo` 新增 `queue_full`；已經在結束的（先被 kill 的）照 `kill_for_bad_message` 的規則不改寫。`BadMessageReason::Channel` 的說明拿掉「佇列」。
- **renderer 自己的佇列滿**：`renderer::QUEUE_FULL_EXIT = 7`（`browser` 轉出去）；`ChildHandler::gone` 收到 `QueueFull` 時記 warn，三個平台都以 7 當場結束。什麼時候當場結束拆成 `ends_at_once(Gone) -> Option<u8>`（佇列滿 7、對方不在和壞訊息在 Unix 上 0、自己關的不結束），有單元測試。
- **automation**：`Target.targetCrashed` 新增 `queueFull: true`（只在佇列滿時有，`protocol` 的 `TargetCrashed` 的 `queue_full`）；Browser 結束的 `status` 是 `killed`，renderer 以 7 結束的是 `abnormal`（POSIX 上本來就是；Windows 上在 `windows_exit_status` 對應，不對應的話照 Chromium 是 `crashed`）。
- **壓力測試**：`renderer_gone_tag` 在 `queueFull` 時加 `:QueueFull`；五個情境的預期改成 `killed:QueueFull`（`broadcast-to-another-tab`、`images-at-once`）和 `abnormal:QueueFull`（`port-messages-queued`、`post-messages-at-once`、`canvases-every-frame`）。
- **文件**：`docs/limitations.md` 的「隔離」的 (1) 和結束碼那一句改寫，加上 `--single-process` 不檢查一則訊息和佇列的上限那一條；`docs/architecture.md` 的「renderer process 不在了」和規則 6 的檢查方式；`crates/shell/README.md` 的 `targetCrashed`；`docs/testing.md`、`tests/boundary/README.md` 的標籤；`docs/test-gaps.md` 的 renderer 當場結束那一列。

### 和第 3a 段開始時說的不同

- Windows 上結束碼 7 對應成 `abnormal` 放在 `windows_exit_status`（各平台都跑它的單元測試），不放在 `termination_status`：放在後者時 Linux 上的 mutation 抓不到（POSIX 上非 0 的結束碼本來就是 `abnormal`）。
- `docs/architecture.md` 的「Process 的邊界」的「UI 和 IO thread 不等 renderer」那一條照決定 14 留到 3c（關分頁時不等做完才成立）；這一段只寫佇列滿。

### 已知、留著的

- renderer 那一側以 7 當場結束只有壓力測試跑到（`ends_at_once` 的單元測試守的是「哪一種以什麼結束」），記在 `docs/test-gaps.md`。
- Browser 那一側佇列滿時當場 kill、不等 200 ms：不讀的 renderer 自己不會結束，等不等結果都是被 kill，只差 UI thread 多等 200 ms，測試量不到（用時間量在忙的機器上會誤判），靠審查。

### 做過的檢查

- **Mutation test（2026-12-14，Linux，18/18 抓到）**：spec 是這個資料夾的 `mutate-3a.toml`。
  - `browser`（5）：佇列滿當成壞訊息、IO thread 不設旗標、`ended()` 不看旗標、已經在結束的也記佇列滿、結束的資訊不記。
  - `renderer`（5）：佇列滿以 0 結束、對方不在時不結束、自己關的也當場結束（`ends_at_once` 的單元測試抓到）；不管哪一種都以 0 結束、從不當場結束（壓力測試的 `port-messages-queued` 抓到：`abnormal:QueueFull` 變成 `normal`）。
  - `shell`（4）：Browser 的佇列滿不是 `killed`、兩個方向的 `queueFull` 各自不帶、Windows 上 7 是 `crashed`。
  - `protocol`（3）：`queueFull` 不送、一直送、不讀。壓力測試的腳本（1）：不加 `:QueueFull`。
  - 沒有放進 spec 的：佇列滿時照樣等 200 ms（「已知、留著的」的第二條）。
- **新的測試**：`browser` 的 `renderer_process::a_process_that_doesnt_read_is_ended_as_not_responding`（假的 renderer 拿著通道不讀，DevTools 送三則 90 MiB，第三則 `Gone`；分頁沒聽到壞訊息、聽到 `RendererGone`，被 kill、`queue_full`、沒有 `bad_message`、process 不在了；Unix）和 `render_process_host` 的單元測試（旗標 → `queue_full`；沒有旗標 → 沒有；先 kill 的不改寫）；`renderer` 的 `ends_at_once`；`shell` 的兩種佇列滿的 `targetCrashed` 和 Windows 的結束碼 7；`protocol` 的 `queueFull` 來回和只在有的時候送；`boundary_test.py` 的標籤。
- **測試（2026-12-14，Linux）**：`cargo test -p protocol -p browser -p renderer -p shell` 通過：`protocol` 72、19；`browser` 的 lib 220 個、`it` 383 個；`renderer` 的 lib 254 個；`shell` 120、14、1044、6 個（情境跳過）。`boundary_test.py` 33 個通過。
- **靜態檢查**：`browser`、`renderer`、`shell`、`protocol` 的 clippy（`--all-targets -D warnings`）；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs` 通過。
- **`test.py boundary`（2026-12-14，Linux）**：改到的五個情境第一次照新的結果非預期失敗（`killed:QueueFull`、`abnormal:QueueFull`，`errorCode` 1792 = 7 << 8），改了預期之後五個都照預期。`images-at-once` 是兩種之一的預期：8 次裡 4 次 `killed:QueueFull`、4 次只有 `browser-memory`（之前記的是 4 次裡 3 次走佇列滿，看 IO thread 拿 body 的快慢）。


## 第 3b 段：焦點交接

### 做了什麼

- **Browser 不再扣住輸入**：`InputRouter` 拿掉 `focus_advance_active`、扣住的 ack、`focus_advance_queue` 和 `begin_focus_advance`、`end_focus_advance`；交接期間的鍵盤照 Browser 當時的 focused frame 送，對方的 `DidFocusFrame` 之後才換（Chromium 一樣）。`input_in_flight()` 不再算交接。
- **Browser 留著交接的狀態，新的取代舊的**：`pending_focus_advance` 多記目標的 renderer；子 frame 的 `TakeFocus` 和 renderer 自己開始的 `AdvanceFocusIntoRemote { request_id: None }` 不再在交接中時被丟掉，而是取代進行中的那一次（舊的回答編號對不上就不理）；工具列的 `set_initial_focus` 本來就是覆蓋。新的 `WebContents::focus_advance_pending()`。
- **`AdvanceFocus` 有結果**：拿掉 `focus_advance_ids`，編號用 renderer 的 `RequestIds`（`next_request_id`），送用 `try_send`；renderer 在找 local root 之前做好 `Responder`（`browser_request`），三種回答（落地、交給別的 iframe、走出去）都經過它，local root 不在時被丟掉、送 `RequestFailed`。Browser 在 `RequestFailed { owner: Ui }` 時比對編號和 renderer，送不出去、失敗和目標 local root 不在了走同一條路（`focus_advance_target_gone`）：有上一層、hop 數沒到上限就從那個 iframe 後面接著走，否則結束。
- **renderer 先 blur**：`dom_api` 的 `advance` 走到別的 process 的 iframe 時先清掉原本有焦點的元素（Blink 的 `ClearFocusedElement()`），listener 把 iframe 拿掉時重新找下一個；子 frame 的 local root 走出去時也清掉，main frame 的留著（Blink 只在 Browser 會接走焦點時清；headless 不接）。
- **測試和 automation 怎麼等**：`Machopo.waitForInputHandled` 等輸入和交接都結束（`automation_session` 的 `InputWait` 帶 `focus`；`changes()` 每次看一遍），`Input.dispatchKeyEvent` 照 Chrome 在 ack 時回答；headless 跑完輸入之後也等交接；`shell` 的測試的 `press_tab` 等兩者。
- **文件**：`crates/shell/README.md` 的兩個方法；`docs/architecture.md` 的 `browser` 那一列；`crates/protocol` 的 `AdvanceFocus` 的說明。

### 和第 3b 段開始時說的不同

- 從子 frame 的 local root 走出去時清掉焦點只在有上一層（parent 在別的 process）時做：main frame 也清的話，headless 和測試的頁面（不接 `TakeFocus`）按 Tab 走到底時焦點會不見，Blink 也只在 Browser 會接走焦點（`CanTakeFocus`）時清。
- 目標被拿掉（iframe 從文件移除）時，目標的 local root 已經不在 frame tree 裡，交接直接結束、不從 parent 接著走：拿掉 iframe 的 script 自己決定焦點；Chromium 這時也只是丟掉訊息。

### 已知、留著的

- headless 跑完輸入之後等交接那一個判斷沒有測試抓得到：只經過一個別的 process 的 iframe 時，之後問每個 renderer 的 visual state 排在 `AdvanceFocus` 後面，已經等到；要穿過兩個以上的 local root 才看得出來，記在 `docs/test-gaps.md`。

### 做過的檢查

- **Mutation test（2026-12-15，Linux，22/23 抓到）**：spec 是這個資料夾的 `mutate-3b.toml`。
  - `browser`（9）：送不出去時照樣等、失敗時照樣等、別的 renderer 同號的失敗也算、子 frame 的 `TakeFocus` 不取代、renderer 的 `AdvanceFocusIntoRemote { None }` 不取代、目標的 local root 不在了時照樣等、不在了時結束不往上走、交接中永遠是 false、每次的編號都一樣。「不在了時照樣等」第一次只跑 `browser` 的測試，沒抓到：當掉的目標有 `RequestFailed` 那條路，被拿掉的 iframe 的 renderer 卻不一定讓請求失敗（pipe 的測試的子 frame 一直在跑），換成 pipe 的測試抓到。
  - `renderer`（3）：local root 不在時不失敗、落地不回答、交給別的 iframe 時不帶編號（變成新的一次）。最後這個第一次沒抓到：只差 hop 數和「從工具列開始的」；補了 `shell` 的 `tab_from_the_omnibox_through_an_empty_oopif_stays_in_the_page` 之後抓到。
  - `dom_api`（5）：走到別的 process 的 iframe 前不 blur、blur 的 listener 拿掉 iframe 時照樣交出去、清焦點時說沒有清、子 frame 的 local root 走出去時不清、main frame 也清。
  - `shell`（6）：`waitForInputHandled` 當場回答時不看交接、等的時候不看交接、`dispatchKeyEvent` 也等交接、`input_done` 不看交接、`changes()` 不看等的輸入；headless 不等交接沒抓到（「已知、留著的」）。
- **新的測試**：`browser` 的 `a_focus_traversal_is_replaced_and_goes_past_a_target_that_fails`（連按兩次 Tab 進子 frame、子 frame 自己的 Tab 取代進行中的、舊的回答不算；子 frame 失敗時從 parent 接著走，別的 renderer 同號的失敗不算；送不出去時一樣）；`InputRouter` 的單元測試改成 Tab 的 ack 當場送出、之後的鍵盤照當時的 focused frame 送；`site_per_process::oopif_tab_security_hop_limit_and_crashed_skip` 改用 `focus_advance_pending()`，hop 上限那一段照 renderer 的編號回答；`renderer` 的 `the_browsers_requests_of_no_local_root_here_fail` 加 `AdvanceFocus`；`dom_api` 的 `tab_out_of_a_child_frames_local_root_blurs_its_focus`、`tab_past_a_remote_iframe_the_blur_took_away`，`remote_iframe_tab_navigation_and_bubbled_key_scroll` 改成先 blur；`shell` 的 `automation_pipe::only_waiting_for_input_handled_waits_for_a_tab_into_another_process`（子 frame 的 script 不停地跑：`Input.dispatchKeyEvent` 照樣回答、原本的元素已經 blur，`Machopo.waitForInputHandled` 等到 iframe 被拿掉才回答，之後送的命令先回答）、`site_per_process::tab_from_the_omnibox_through_an_empty_oopif_stays_in_the_page`（從網址列按 Tab，頁面只有一個空的別的 process 的 iframe：走進去再出來還是從網址列開始的那一次，焦點不回網址列；再按一次才回去，照 Blink 的 `AdvanceFocusInDocumentOrder`）。
- **測試（2026-12-14、12-15，Linux）**：`cargo test -p protocol -p browser -p renderer -p dom_api -p dom_js -p shell` 通過：`browser` 的 lib 221 個、`it` 383 個；`dom_api` 65、267 個；`dom_js` 10、911、1 個；`protocol` 72、19；`renderer` 的 lib 254 個；`shell` 120、14、1046 個（情境跳過；`dom_api` 和 `shell` 的 `it` 是補了最後兩個測試之後重跑的）。新的 pipe 測試另外以 `MACHOPO_SINGLE_PROCESS` 跑過、連跑 5 次通過。
- **靜態檢查**：六個 crate 的 clippy（`--all-targets -D warnings`）、`cargo fmt --check`；`sanity.py` 的 `deps`、`spans`、`boundary`（`documents.rs` 的 `let _` 從 45 降到 42）、`unsafe`、`tests`、`numerics`、`docs`；`protocol_overview.py --check`。
- **情境**：`oopif-focus-and-tab`、`focus-ring`、`link-tabs` 通過（mac、other 各一次）。
- **不穩定的測試**：mutation test 第一次的基準（整套 `shell` 的 `it`）在 `lazy_images::which_lazy_images_load` 失敗（renderer 的 debug 檢查：DOM 的 task 過期、scheduler 裡沒有東西會跑它）。這一段碰不到：那個測試沒有輸入。單獨跑 30 次都過，整套跑 8 次失敗 2 次（連那一次）；在 `main`（`425b131c`）的 worktree 用同樣的負載跑整套 12 次也失敗 1 次（另一次失敗的是已知的 `script::an_idle_deadline_is_the_callbacks`），所以不是這個 branch 造成的。原因還沒找到，記在 `docs/test-gaps.md`；mutation test 裡跑整套的那一個跳過它。
- **WPT（2026-12-14，Linux）**：`html/interaction/focus` 311 個檢查，只有 `focus-management/focus-event-view.html` 的「blur event fired at a Window has that Window as target and as view」非預期通過（連跑 4 次都通過）；那一頁用的是 `focus()` 和同 process 的 `srcdoc` iframe，這一段改的只有 Tab 走到別的 process 的路，預期是第一個 commit 時記的，照 `MACHOPO_UPDATE_EXPECTATIONS` 拿掉。

## 第 3c 段：期限、沒有回應、`BeginFrame`、關分頁

### 做了什麼

- **「沒有回應」**：新的 `browser` 的 `hang_monitor`（`Overdue`、`HangTimeouts`、`RenderProcessHost` 上的 `Responsiveness`）。每個分頁算自己的：`InputRouter` 的 `in_flight` 每個 local root 記著從什麼時候等（送出時，還有排著的時從上一個 ack 起，照 Chromium 的 hang monitor），`FrameTree` 的 `Committing` 記著 commit 送出的時刻；`WebContents::check_responsiveness` 把過了期限的寫進 `RenderProcessHosts::set_overdue_of`，`next_hang_deadline` 給 event loop 下一個期限（已經記了的不算）。分頁關掉時拿掉它的。
- **停在斷點時不算**：新的 `RendererHostMsg::ScriptPaused { paused }`（process 層級）。`bindings` 的 `run_paused` 結束時呼叫新的 `Queue::resumed`（`dom_api` 的 `DevToolsQueue::resumed`，預設什麼都不做），renderer 的 `DevToolsQueueHandle` 在 `paused` 和 `resumed` 時送出。停下時清掉已經記的，繼續之後從那時算。
- **期限在每個模式都開**：`BrowserView::next_deadline`（ask、貼上和 hang 的）和 `tick`；視窗的 `about_to_wait`、automation 的 `windowless::drive`（`select!` 多一個計時器；`devtools_pipe_handler` 也走它）、headless 的 loop 照它醒來。`BrowserView::on_contents_event` 在有 renderer 沒有回應時每則都重算一次，回答一到就恢復。送不出去的輸入事件（`InputHost::send_input_event` 回 `bool`）當場從 `in_flight` 拿掉、當成沒有處理的 ack。
- **automation 的事件**：`protocol::automation` 的 `EventKind::TargetUnresponsive`、`TargetResponsive`；`AutomationSession::changes` 照 `targetCrashed` 的做法比對每個分頁、送給 discover 的 client，分頁關掉時忘掉。測試用的 `--hang-timeout MS`（只在 `--remote-debugging-pipe --headless` 時能用）把兩個期限都改成它。
- **`BeginFrame` 不再送**：Viz 的 `BeginFrameSource` 每個 client 記著送出的時刻，`next_unanswered` 給 Viz thread 下一個醒來的時刻，`take_unanswered` 讓每個沒回答的 sink 各記一次 warn；拿掉 Viz thread 裡「1 秒沒有回答就再送」。
- **關分頁不等 renderer**：`RenderProcessHost::shutdown` 照 `unload` 先 `let_go`（其他分頁當場聽到 `RendererGone`），送 `Shutdown`，把剩下的（process，或這個 process 裡的 thread）交給 `Ending`，在一條自己的 thread 上結束（`end_in_background`，`unload` 也改走它）：process 給 5 秒再 kill；thread 一開始就每 10 ms 打斷 script，2 秒後留下。`Ending` 留著通往 renderer 的 sender，讓 unload 的 handler 不因為通道關掉而被切斷。`WebContents::shutdown` 回傳 `RenderersEnding`（那些 thread），shell 丟掉不等，測試可以 `join`；被留下的 thread 算沒有結束。`Drop` 也走 `shutdown`。
- **文件**：`docs/architecture.md` 的「Process 的邊界」加「Browser 的 UI 和 IO thread 不等 renderer」；`docs/limitations.md` 的「結束」改掉關分頁時 UI 等 5 秒；`crates/shell/README.md` 的兩個事件；`machopo --help` 的 `--hang-timeout`；`crates/protocol/MESSAGES.md` 重新產生。

### 和第 3c 段開始時說的不同

- `WebContents::shutdown` 原本回傳 renderer 的 thread 有沒有 panic（`bool`），交給 thread 之後拿不到，改成回傳 `RenderersEnding`。看關掉之後 process 或 profile 的測試（`cookies`、`dom_storage`、`renderer_process` 的）原本靠 `shutdown` 等到結束，改成 `TestTab::shutdown` 等 `join`。
- 原本的 `shutdown` 不 `let_go`：別的分頁等的（它開始的別的分頁的導覽）要等通道關掉才聽到。交給 thread 之後立刻 `clear_forward`，不 `let_go` 的話永遠聽不到，所以照 `unload` 做。

### 已知、留著的

- 送出去等 renderer 回答的 hit test（`ASK`）不算輸入的期限：只看 `in_flight`。視窗裡 `ASK` 有 200 ms 的期限，automation 和 headless 沒有（決定 16），所以這兩個模式下 renderer 一直不回答 hit test 時，那個輸入一直等、也不記「沒有回應」。
- 視窗和 headless 的 event loop 照期限醒來只靠審查：視窗要真的視窗，headless 沒有 automation、只記 log；automation 的那一個有測試。

### 做過的檢查

- **Mutation test（2026-12-15，Linux，28 個抓到 26 個，其中 1 個是卡住）**：spec 是這個資料夾的 `mutate-3c.toml`。
  - `browser` 的期限（14）：送不出去的輸入照樣等、等的時刻不在 ack 時重算、到期的那一刻不算、不等 commit、不等輸入的 ack、下一個期限算進已經記了的、關掉的分頁留下它記的、送不出去的當成送出了、停著時照樣算、從停下之前算、停下時留著已經記的、沒有變化也說、每個分頁都聽到沒有它的 frame 的 renderer、停下沒有被聽到。
  - `renderer`（1）、`bindings`（1）：停下時不說、繼續時不說。`shell`（3）：只說沒有回應、automation 的 loop 不照期限醒來、`--hang-timeout` 沒交給 Browser。`protocol`（1）：`targetUnresponsive` 不讀。`viz`（2）：沒回答的 sink 每次都記、記過的照樣決定下一次醒來。
  - 關分頁（6）：不打斷 script、被留下的 thread 算結束了、關分頁等 renderer（pipe 的關分頁的測試抓到）、不請它結束（卡住：等它結束的測試等不到）、不 `let_go`、unload 一開始就打斷 script。
  - 第一次沒抓到 7 個，補了測試之後 5 個抓到：「關掉的分頁留下它記的」（測試裡分頁的 renderer 只有它在用，關掉時整個 host 從表上拿掉，看不出差別；改成先用 worker 的引用把 host 留著）；「停下沒有被聽到」兩側（click 的前幾個事件的 ack 等下一張畫面，停著的 renderer 照樣畫，ack 一到等的時刻就重算，看起來恢復了；改成在按鍵的 handler 裡停）；「`--hang-timeout` 沒交給 Browser」（測試照樣過，只是等預設的 15 秒；加上 10 秒內就被告知）；「被留下的 thread 算結束了」（加 `render_process_host` 的單元測試，renderer 的 thread 擋在 channel 上）。
  - 沒抓到、記進 `docs/test-gaps.md` 的 2 個：送不出去的輸入當成送出了（測試的 renderer 的通道關不掉）、unload 一開始就打斷 script（要在 500 ms 內跑完 handler，忙碌的機器上程式對也會失敗；原本 `end_after_unload` 那一列改寫：打斷的那一段和關分頁共用，有測試了）。
- **新的測試**：`browser` 的 `web_contents` 的單元測試 `a_renderer_that_doesnt_ack_input_doesnt_respond_till_it_does`、`a_renderer_that_doesnt_commit_doesnt_respond_till_it_answers`（假的時鐘：到期前不記、到期時記一次、停著時不記、繼續之後從那時算、回答到了恢復、關掉分頁時放掉），`input_router` 的 `an_event_not_sent_is_settled_at_once_and_a_wait_restarts_at_each_ack`，`hang_monitor` 的單元測試，`render_process_host` 的 `shutdown_leaves_a_renderer_thread_that_doesnt_end`，`navigation::a_closed_tabs_renderer_whose_script_runs_on_is_stopped`；`viz` 的 `BeginFrameSource` 的單元測試；`shell` 的 `automation_pipe::a_tab_whose_renderer_doesnt_answer_is_told_of`、`closing_a_tab_doesnt_wait_for_its_renderer`（兩個都另外以 `MACHOPO_SINGLE_PROCESS` 跑過）和 `--hang-timeout` 的參數；`protocol` 的兩個事件的來回。
- **測試（2026-12-15，Linux）**：`cargo test --workspace` 通過（`--no-fail-fast`，7,573 個）：`browser` 的 lib 227 個、`it` 384 個；`viz` 175；`protocol` 72、19；`renderer` 254；`shell` 120、14、1048 個（情境跳過）；`bindings` 21、68；`dom_js` 10、911；`dom_api` 65、267。第一次整套跑時 `shell` 的 `blob_registry::indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths` 又失敗一次（`open profile 2: InUse`），單獨跑 5 次都過、第二次整套也過：結尾等 renderer 的是 `wait_for_shutdown`，這一段沒有改；記進 `docs/test-gaps.md` 原本 `dom_storage` 的那一列（同一個原因）。
- **靜態檢查**：`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`；`protocol_overview.py --check`。
- **`test.py boundary`（2026-12-15，Linux）**：65 個情境，64 個照預期；`long-window-name` 非預期地通過，和第 2a、2b、2c 段時一樣（Browser 長了 122 MiB，上限 128 MiB），照當時的決定不改。
- **情境（2026-12-15，Linux）**：`demo-busy`、`demo-input`、`frame-input`、`gpu-crash`、`link-tabs`、`mouse`、`navigation`、`oopif-focus-and-tab`、`oopif-frame`、`oopif-frame-below`、`sad-tab` 通過：沒有視窗的 18 次（mac、other），`--window` 的 11 個（視窗的 loop 改成照期限醒來）。
- **WPT（2026-12-15，Linux）**：`html/interaction/focus` 311 個都照預期（automation pipe 的整條路）。
- **量測工具的測試（2026-12-15，Linux；改了 renderer 結束的方式）**：`blink_perf_test.py`、`census_test.py` 通過。`raster_test.py` 的兩個和 `speedometer_test.py` 的一個失敗，和 RFC 0205 在 `main`（`9cfa15c9`）上記的同樣三個，和這一段無關：`raster_test` 的 process 那一個找 `VizCompositorTh` 上的 `SharedImage::StageTexture`，那些工作在 Viz 和 GPU 的 thread 分開之後（RFC 0156）在 `CrGpuMain` 上（這次的 trace 裡 `CrGpuMain` 有 3,030 個事件，Viz thread 上一個都沒有）；`--single-process` 那一個多算了 compositor thread 自己 raster 的一張 tile（3 條，不是 2 條）；`speedometer_test` 的是探測頁預期 machopo 沒有 CSS nesting（RFC 0163 加了）。`speedometer_test` 第一次跑（緊接著 `test.py boundary`）失敗兩個，只留了結尾看不出另一個是什麼，重跑只剩這一個。用 `c186cacb` 另外建一份比較時 `/tmp` 的空間不夠，沒有做。

## 第 4 段：預算表

### 做了什麼

- **`base::budget`**：`Budget`（上限、現在和最高的量，三個 atomic；加用 `try_update` 加 checked、超過上限或溢位時不動帳）、`OverBudget`、`Charge`（`try_charge`、`empty_charge`、`grow`，`Drop` 時還）。
- **`browser` 的 `RendererBudget`**：每個 renderer 兩項，`bodies`（上限是 `ipc` 的佇列的 256 MiB）和 `blobs`（`RENDERER_BLOB_MEMORY_BUDGET_BYTES`，256 MiB）。`RenderProcessHost` 建立，IO thread 那一側拿一份；`RenderProcessHosts` 的 `RendererBudgets` 對每一份留 `Weak`（分頁的、worker 的 host 加進來時），`renderer_budgets()` 讀每一份還有人拿著的，host 不在了的標 `ended`。
- **`net`**：新的 `NetErrorCode::InsufficientResources`（`ERR_INSUFFICIENT_RESOURCES`）和 `MAX_WHOLE_BODY_BYTES`（一則訊息放得下的 body）。`fetch_with_body`、`fetch_with_redirects_and_body` 多一個 `Option<Arc<Budget>>`；`collect` 每收一塊先看合計有沒有超過一則訊息、再記帳，超過就停、以它失敗；`Charge` 在交出結果之後才丟。`load_blob_url_async`、`load_blob_url_ui_ordered_async` 多一個 `Option<&Arc<Budget>>`，開始讀之前照長度一次記滿；`MAX_DRAIN_BYTES` 改成同一個訊息的上限。
- **記在誰身上**：`fetch_for_renderer` 的子資源、同步 XHR、dedicated worker 的 script 和 `blob:` 的載入記在那個 renderer 身上；SharedWorker 的 script（`blob:` 的和網路的）記在要它的 client 的 renderer 身上（`WorkerHostPool::bodies_budget`）；導覽的 `blob:` 不記（`web_contents` 的註解寫原因）。
- **`blob_storage`**：依賴 `base`。`EntryState::Ready` 帶著 `Option<Charge>`，entry 拿掉時一起丟；`register_from_renderer(renderer, charge_to, …)` partition 的合計和那份預算都放得下才登記，不然是 `Broken(OutOfMemory)`；新的 `register_bytes_for(bytes, charge_to)`，`resolve_serialized_blobs`（整份送進訊息的 blob）和 `BroadcastChannel` 的 `post_message` 用它記在送的 renderer 身上。`DEFAULT_PARTITION_MEMORY_BUDGET_BYTES` 改成 1 GiB。
- **automation**：`Machopo.getRendererBudgets`（`protocol::automation` 的 `MachopoGetRendererBudgets`，`shell` 的 `automation_session` 回答）；`RendererId::number` 給它用。
- **壓力測試**：`scripts/boundary` 的 `suite.budgets_over`、`budgets_held`、`budget_notes`，`run.py` 的 `check_budgets`（只對 machopo）：讀一次、記下每個 renderer 最多記了多少，開一個空白分頁、關掉其他的，最多等 5 秒。`TAG` 多 `budget:<項目>:(over|held)`。
- **文件**：`docs/limitations.md` 的「網路」兩條和 `Blob` 的上限；`docs/architecture.md` 的 `base`、`blob_storage` 兩列；`crates/base/README.md` 的 `budget`；`crates/blob_storage/README.md` 的配額；`crates/shell/README.md` 的方法；`tests/boundary/README.md` 的兩個 tag 和結束時做的事。
- **壓力測試的情境**：`image-over-a-message`、`image-removed`、`images-at-once`、`script-over-a-message`、`script-left-behind`、`script-stalled`、`sync-xhr-over-a-message`、`worker-scripts-stalled`、`worker-sync-xhr-over-a-message`、`blob-fetch-over-a-message` 的預期不變，註解改成現在的做法（收到超過一則訊息就停、`blob:` 不開始讀）；`random-actions-2` 標成 intermittent（下面「做過的檢查」）。

### 和第 4 段開始時說的不同

- **型別放的地方**：「詳細設計」原本寫 `base` 裡的 `RendererBudget`。做成 `base` 裡泛用的 `Budget`（一項）和 `browser` 裡的 `RendererBudget`（一個 renderer 的兩項）：`net` 和 `blob_storage` 只要一項，不需要知道是哪一個 renderer、有哪幾項。
- **blob 的預算在每次登記時帶著**，不是 renderer 登記到 blob 的 context 時交過去：整份送進訊息的 blob 和 `BroadcastChannel` 的走 `register_bytes_for`，不經過 renderer 的那一份登記。`register_items`、`register_bytes` 照舊不記，留給 Browser 自己建立的（測試的 fixture）；IndexedDB 讀出來的是 `register_reader`，本來就不算記憶體。
- **`MAX_DRAIN_BYTES`** 原本要拆成自己的常數，做成等於 `MAX_WHOLE_BODY_BYTES`：讀出來的整個放進一則訊息，上限就是訊息的。
- **`budget:<項目>:over`** 只有記帳出錯時才會出現：超過上限的記帳被拒，最高的量不會超過上限。照決定 17 留著，當成記帳的檢查。

### 已知、留著的

- SharedWorker 的 script 的帳在結果交給 UI thread 時就還了，在 worker 的 renderer 收到之前：這段時間 body 在 UI thread 的事件和 worker 的啟動裡，不算在誰身上。
- 導覽到 `blob:` URL 時讀出來的不記，只有一則訊息的上限（決定 17）；`URL.createObjectURL` 的內容不記，留給 B2（`docs/limitations.md` 的「隔離」已經寫著）。
- `bodies` 送出去就還，排在給 renderer 的佇列裡的不算：`images-at-once` 照樣可能因為佇列滿結束 renderer（「隔離」的 (1)，留給 B 軌道）。每個 renderer 各有 256 MiB，renderer 多的時候 Browser 的合計沒有上限。
- `RenderProcessHosts::add_worker_host`（公開的，只有 `browser` 的整合測試用；production 走 `WorkerHostPool::add_worker_host`）也把預算加進表裡，沒有測試看它。

### 做過的檢查

- **Mutation test（2026-12-15，Linux，24 個都抓到）**：spec 是這個資料夾的 `mutate-4.toml`。
  - `base`（4）：記帳不看上限、不記最高的量、丟掉時不還、`grow` 不加。`Charge::grow` 裡加總溢位時還回去的那一支沒有改：那一份記帳的量不會大於合計，合計先溢位、`take` 先失敗，走不到那裡。
  - `net`（6）：收的 body 不看一則訊息的上限、不記帳、交出結果之前就還；`blob:` 的讀不先檢查、不看訊息的上限、交出之前就還。
  - `blob_storage`（2）：renderer 登記的不記、`register_bytes_for` 不記。
  - `browser`（10）：renderer 登記的 blob、整份送進訊息的 blob、`BroadcastChannel` 的 blob 記到別的地方；子資源、同步 XHR、dedicated worker 的 script 不記；SharedWorker 的 script 不記在 client 身上；worker 的 renderer 沒有加進表裡；結束的讀成還在；沒有人拿著的留在表裡。
  - `shell`（2）：`used` 回最高的量、每個都回 `ended`。
  - 第一次跑時一個 mutant 的指令給 `cargo test` 兩個 filter（要放在 `--` 後面），原本的程式就失敗、沒有開始，改了之後重跑。寫 spec 之前補了兩處測試：`render_process_host` 的測試原本只載入一個子資源，同步 XHR 和 dedicated worker 的 script 的兩個 mutant 抓不到，改成三種各載入一次、一次比一次大，看最高的量；`BroadcastChannel` 的測試加上看送的一方的帳，SharedWorker 的測試加上看 worker 的 renderer 在表上。
- **新的測試**：`base` 的 `budget` 的 7 個（其中 `every_short_sequence_matches_the_model` 對著模型窮舉上限 3、量 0 到 4、長 5 的序列，十萬個以上；`threads_at_once_stay_within_the_limit` 8 條 thread 各 2 萬次）；`net` 的 `whole_bodies::` 5 個（記到交出之後、超過預算、gzip 解壓之後超過一則訊息、`blob:` 記到交出之後、`blob:` 超過預算或訊息當場失敗）；`blob_storage` 的 `a_renderers_blobs_are_charged_to_it_until_no_one_has_them`；`browser` 的 `renderer_budget` 的單元測試、`render_process_host` 的 `what_a_renderer_has_kept_is_charged_to_it`、`shared_worker` 的 `a_workers_script_is_charged_to_the_client_that_asked`，`broadcast_channel` 的測試多看送的一方的帳；`shell` 的 `automation_pipe::what_each_renderer_has_kept_is_read`（另外以 `MACHOPO_SINGLE_PROCESS` 跑過）；`protocol` 的方法的來回；`scripts/boundary/boundary_test.py` 的 3 個（`budgets_over`、`budgets_held`、`budget_notes`）。
- **靜態檢查**：`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`；`protocol_overview.py --check`。
- **`test.py boundary`（2026-12-15，Linux）**：65 個情境，63 個照預期，沒有 `budget:` 的 tag（關掉分頁之後 5 秒內都還清了）。`long-window-name` 非預期地通過，和之前幾段一樣（Browser 長了 121 MiB，上限 128 MiB），照當時的決定不改。`random-actions-2` 非預期地以 `SrcdocOfUnknownFrame` 在第 1100 步左右結束（預期是第 2801 步的 `DetachUnknownFrame`）；單獨重跑 4 次都照預期。兩種都是「隔離」第 (8) 種同一個交錯，看哪一個先到（`frame-churn` 也是兩種都有），renderer 在讀帳之前就被結束了，和這一段無關；標成 intermittent，寫明次數。記到的最高量：`images-at-once` 的 `bodies` 到 256.0 MiB（上限，幾張圖失敗；這次沒有因為佇列滿結束）；超過一則訊息的那幾個（`image-over-a-message`、`image-removed`、`script-*`、`sync-xhr-*`、`worker-sync-xhr-*`）停在 127.7 到 127.8 MiB；`worker-scripts-stalled` 兩個 body 合計 201.4 MiB；`script-gzip` 120.0 MiB；`blob-fetch-over-a-message` 是 0（不開始讀）；`blobs` 每個情境都是 0（頁面的 blob 留在 renderer，`createObjectURL` 的不記）。
- **測試（2026-12-15，Linux）**：`cargo test --workspace --no-fail-fast` 通過（7,591 個）：`browser` 的 lib 230 個、`it` 384 個；`net` 188、204；`base` 31；`protocol` 72、19；`shell` 120、1,049 個（情境跳過）。熱路徑計數（`shell` 的 `hot_paths::`）在裡面，都通過。
- **量測工具的測試（2026-12-15，Linux；automation pipe 多一個方法）**：`blink_perf_test.py`、`census_test.py` 通過。`raster_test.py` 的兩個和 `speedometer_test.py` 的一個失敗，和第 3c 段記的同樣三個（`StageTexture` 在 `CrGpuMain` 上、`--single-process` 多一條 raster thread、探測頁以為沒有 CSS nesting），和這一段無關。
- **WPT（2026-12-15，Linux）**：`FileAPI/url`、`FileAPI/blob`、`workers/shared-worker-from-blob-url.window.js`、`workers/SharedWorker_blobUrl.html` 760 個檢查，只有 `FileAPI/url/url-lifetime.html` 的兩個非預期通過，RFC 0191 的 `progress.md` 已經記過。`xhr/` 2,713 個檢查，`send-content-type-string.htm` 的「Content-Type 1」非預期通過、「Content-Type 2」非預期失敗：兩個 iframe 哪一個先 `load` 決定子測試的編號，現在 HTML 的那一個先到（XML 的那一個照樣失敗，導覽還沒有 XML parser）；連跑 5 次都一樣，把這一段的改動 stash 起來在 `f7daec02` 上跑 3 次也一樣，不是這一段造成的，沒有改 `.ini`。
- **`bench.py ipc --against 425b131c`（2026-12-15，Linux，AMD Ryzen AI 9 HX 370，接電源）**：和 branch 開出來的地方比。每邊 3 次輪流時中位數的比（現在 ÷ `425b131c`）`fetch-body` 0.96、`script` 1.04、`frame-round-trip` 1.01、`cookie-round-trip` 1.00、`post-message` 0.99；`script` 的 95% 區間沒有重疊（909.1–952.4 對 963.9–1000.0 MiB/s），它是這一段改到的路（收齊的 body 每一塊記一次帳），每邊再跑 5 次：0.98（952.4–1012.7 對 909.1–987.7），區間重疊。吞吐量和來回的時間不變；熱路徑計數在上面的 `cargo test --workspace` 裡。
