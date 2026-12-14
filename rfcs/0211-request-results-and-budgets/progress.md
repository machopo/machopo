# RFC 0211 的進度：請求的結果和預算

開始日期：2026-12-14

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：送的結果 | 完成 | 2026-12-14 |
| 第 2a 段：型別、編號、模型和同步呼叫 | 完成 | 2026-12-14 |
| 第 2b 段：renderer 非同步等的 | 還沒開始 | |
| 第 2c 段：Browser 等 renderer 的 | 還沒開始 | |
| 第 3 段：期限和沒有回應 | 還沒開始 | |
| 第 4 段：預算表 | 還沒開始 | |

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
