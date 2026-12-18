# RFC 0231 的進度：renderer 之間的訊息

開始日期：2026-12-18

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0：量 | 完成 | 2026-12-18 |
| 1：把手的退路 | 完成 | 2026-12-18 |
| 2：`BroadcastChannel` 和 port 在路上 | 完成 | 2026-12-18 |
| 3：量和收尾 | | |

## 第 1 步的做法

照順序做，每段做完跑那一段的測試：

- [x] 1a `ipc`：`RelayBuffer` 用的那種位元組在 codec 裡的退路。送的一方是 lane、region，都沒有時帶把手（照舊送 `Wanted`）；Browser 是 lane、region，都沒有時交給通道上的 `Pender` 排著，訊息裡寫編號，把手也一樣交給它。`Pended::open` 打開來源（把手的 `read`，或從 region 讀的 `Consumer`）。`Consumer` 加一個跟著 pipe 走、pipe 結束時放掉的掛勾（拉完的通知）。`ipc` 的測試、fuzz、Miri、模型。
- [x] 1b `protocol`：`RelayBuffer` 包它；`RendererMsg` 加帶編號和 pipe（或失敗）的那則；一則的大內容合計 1 GiB（送的一方 `messageerror`，Browser 當壞訊息），`maxByteLength` 的合計跟著改。
- [x] 1c `browser`：拉取的排程。每一對 renderer 同時 2 個，排著的只有來源；開始拉的工作放在 network service 的 runtime 上（拉完的通知可能在通道的鎖底下）；renderer 走了時清掉；拉不了的送「失敗」。每個 renderer 的通道掛上 `Pender`。
- [x] 1d `renderer`：IO 那一側收齊。帶編號的 `PostMessageEvent`、`PortMessage` 和它之後同一個目的地的訊息（port 的 `PortReleased` 這些也算）留著，內容到了、讀完才交出；失敗的是 `messageerror`。
- [x] 1e 送的 renderer 被要求結束時等把手：`Shutdown` 時還有把手的等到放掉（Browser 的 5 秒照舊）；卸載的 500 ms 在還有把手時延長到 5 秒。
- [x] 1f 扇出的模型（`protocol` 的 `tla`）。
- [x] 1g 情境改預期（`post-messages-at-once`、`post-message-over-a-message`、`port-message-over-a-message`、`port-message-through-the-browser`）、`shell` 的整合測試、WPT（`webmessaging/`、`html/webappapis/`、`workers/`）、mutation test；`bench.py ipc` 的 `post-message` 強制走 ring 量一次、用 `--against` 和第 0 步的 commit 比。

## 第 2 步的做法

照順序做，每段做完跑那一段的測試：

- [x] 2a `window.name`（第 11 條）：IO thread 的「等著的名字」表，UI thread 處理「名字改了」時拿走最新的；`frame-renames-itself` 改預期。
- [x] 2b 放在訊息裡的部分的上限（第 12 條）：`TransferableMessage` 的位元組合計和物件個數，送的一方 `messageerror`、Browser 當壞訊息；手寫的 `MaxWireLen`、最壞情況的測試、登記在 `sanity.py`；`PortReleaseDone` 一則一個；window 訊息的 origin 加界。
- [x] 2c `BroadcastChannel`（第 2 條）：內容改 `RelayBuffer`（放不進的照第 1 步拉）、同一套上限；Browser 對每個有接收者的 renderer 送一則、帶 channel 的清單，收的 renderer 照建立的順序分；名字和 origin 加界。這幾則的 `legacy_unbounded` 到這裡清完。
- [x] 2d port 在路上的上限（第 5、14 條）：只算 Browser 拿著的位元組（2b 的合計）和訊息本身，port 排著的是空的時一則照收；送的 renderer 本地預排的照同樣算。
- [x] 2e 延伸 `Ports.tla`（第 7 條）：經過 pipe 的訊息有身分和 router 要放一次的內容；照順序、不重複、pipe 完整時不漏。
- [x] 2f WPT、mutation test。情境改預期在 2c（`broadcast-to-another-tab`）和 2d（`port-messages-queued`、`port-messages-past-the-limit`）做了，`shell` 的整合測試（別的分頁的同名 channel 各收到一份）在 2c 做了。

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| K2 的七個情境在 Linux 上通過 | `python3 scripts/test.py boundary broadcast-to-another-tab post-messages-at-once post-message-over-a-message port-message` |
| 第 0 步加的情境 | `python3 scripts/test.py boundary many-small storage-events-near-the-quota frame-renames-itself` |
| 放不進 region 的內容留在送的一方、照順序完整到；送的 renderer 當掉時沒拉完的是 `messageerror`；被要求結束的送的 renderer 等拉完才走（卸載的也是），拉完就走 | `cargo test -p shell --test it -- site_per_process::a_popup_that site_per_process::what_a_popup site_per_process::posts_more site_per_process::a_post_past`（停住接收端的用 `SIGSTOP`，只在 Unix） |
| Browser 拉取的排程：每一對 2 個、拉完叫醒、送的一方走了時是「沒有」、管道拿著內容到讀完 | `cargo test -p browser --lib relay_contents::` |
| 收的一方扣住訊息到內容讀齊、照順序、失敗的是 `messageerror` | `cargo test -p renderer --lib -- relay_collector:: task_queue::` |
| `ipc`：放不進的內容排進 pender、經管道過去，轉交的拉取在送的一方走了時變短、結束；轉交用的 getter 另外算、等得到 | `cargo test -p ipc --test it -- relay_bytes:: getter::` |
| 扇出的模型 | `python3 crates/protocol/tla/check.py --model Fanout` |
| Linux 的 sandbox 裡的 renderer 停下再繼續照樣跑 | `cargo test -p shell --test it -- renderer_sandbox::a_renderer_stopped` |
| 跨網站的 frame 一直改名：Browser 每個 frame 只留最新的名字等 UI thread，頁面用最後的名字找得到它 | `cargo test -p browser --lib -- name_changes:: a_name_change_routed the_io_thread_host_passes_on_a_frames`、`cargo test -p shell --test it -- site_per_process::oopif_frame_that_renames_itself`、`python3 scripts/test.py boundary frame-renames-itself` |
| 放在訊息裡的部分有上限：64 KiB 以下的合計超過 64 MiB、物件超過 65,536 個的是 `messageerror`（port 照帶），Browser 收到的當壞訊息；一則最長的編出來在上界裡；交回的訊息一則一個，照貼來的算上限 | `cargo test -p protocol --lib -- renderer::`、`cargo test -p ipc --test it -- codec:: relay_bytes::`、`cargo test -p renderer --lib -- port_bridge::`、`cargo test -p browser -- port_router:: io_thread_validates bad_messages`、`cargo test -p shell --test it -- site_per_process::a_post_of_more_short_buffers site_per_process::a_post_for_an_origin_longer` |
| `BroadcastChannel` 給別的 renderer 每個一則、帶它的 channel 清單，收的照建立的順序分給各 channel 的 thread；內容放不進 region 的照第 1 步拉，收的一方扣住到讀齊，同一個 channel 之後的、自己送的留下的那份的釋放排在後面；和 `postMessage` 同一套上限，名字和 origin 有界 | `cargo test -p protocol --lib -- renderer:: broadcast_channel::`、`cargo test -p renderer --lib -- broadcast_channel:: relay_collector::`、`cargo test -p browser -- broadcast_channel:: bad_messages`、`cargo test -p shell --test it -- broadcast_channel::` |
| port 在路上時排著的訊息只算 Browser 拿著的位元組和訊息本身（空的也算），port 排著的是空的時一則照收；送的 renderer 預排的照同樣算 | `cargo test -p protocol --lib a_message_for_a_port_in_transit`、`cargo test -p browser --lib port_router::`、`cargo test -p renderer --lib port_bridge::tests::export_` |
| port 的模型：經過 pipe 的訊息照送的順序、不重複、pipe 完整時不漏，router 拿著的內容放剛好一次、安靜下來時只留著還排著的 | `python3 crates/protocol/tla/check.py --model Ports` |
| mutation test | `python3 scripts/test.py mutate rfcs/0231-messages-between-renderers/mutants-1.toml`、`mutants-2.toml`（第 2 步的） |
| 放得進 region 和 lane 時的路不變慢 | `python3 scripts/bench.py ipc --cases post-message --against <第 0 步的 commit>`，`scripts/bench/ipc/ipc.py` 的 `MESSAGE_BYTES` 暫時改成 16 MiB（32 MiB 放不進 region，見第 1 步的「1g 量」） |

## 做過的檢查

### 0：量

2026-12-18，Linux（Fedora，AMD Radeon 890M），`ci` 的 build，`python3 scripts/test.py boundary`；括號裡是 Browser 長了多少（情境預設的上限 128 MiB）。

- **K2 的七個情境**都和 `[expected]` 一樣：`broadcast-to-another-tab`（收的分頁 `QueueFull` 被結束，572 MiB）、`post-messages-at-once`（送的分頁 `QueueFull` 自己結束）、`post-message-over-a-message`、`port-message-over-a-message`（200 MiB 沒有送到）、`port-message-through-the-browser`（482 MiB）、`port-messages-queued`、`port-messages-past-the-limit`（pipe 被關掉）。同一輪的 `broadcast-in-one-renderer`、`post-messages-to-a-busy-frame`、`port-messages-*`、`shared-worker-messages`、`stream-to-another-renderer*`、`storage-*`、`local-storage-*`、`long-window-name` 也都照預期。
- **加的四個情境**（Chrome for Testing 152 也跑了）：

  | 情境 | machopo | Chrome |
  | --- | --- | --- |
  | `post-many-small-messages`：10,000 則 60 KiB 的 `ArrayBuffer` 給跨網站的 iframe | 通過（70–84 MiB） | 通過（26 MiB） |
  | `broadcast-many-small-messages`：同樣的量經 `BroadcastChannel` 給別的分頁的一個接收者 | 通過（11–19 MiB） | 通過（46 MiB） |
  | `frame-renames-itself`：跨網站的 iframe 把 60 KiB 的名字改 10,000 次 | **Browser 的記憶體**（290–340 MiB，6 次） | 通過（36 MiB） |
  | `storage-events-near-the-quota`：5,000,000 個字元的值寫 100 次，別的分頁忙 10 秒 | 另一個分頁少收到事件（125–146 MiB，7 次；前 4 次的值是 4 M 個字元，收到 67–86 個） | 100 個都到；**Browser 的記憶體**（429 MiB） |

- **跟著量長不長**（暫時的頁面，量完刪掉）：
  - `window.name` 改 30,000 次：Browser 904 MiB，是 10,000 次的三倍，**沒有上限**。取樣 RSS：開始改名後 0.3 秒內 Browser 從 150 漲到 480 MiB，兩個 renderer 都停在約 100 MiB，所以名字排在 Browser 裡；是 IO 轉 UI thread 的那一段還是給 page 的 renderer 的佇列，第 2 步列做法時查。
  - `storage` 寫 300 次：Browser 130–146 MiB，和 100 次一樣，有上限（另一個分頁收到 213、219 個）；收的分頁的 renderer 長到約 2.4 GiB（同一個網站的分頁，不在 K2 的準則裡）。少的事件：最後留下的值是最後一次寫的（不是被 Browser 拒絕），是 Browser 寫入的佇列（每個 renderer 32 MiB）滿時同一個 key 的寫入合併（`try_coalesce_in_place`），`docs/limitations.md` 的 Web Storage 已經寫了。
  - 小訊息 30,000 則：`postMessage` 的 Browser 69 MiB、`BroadcastChannel` 17 MiB，和 10,000 則一樣。改成 60 KiB 的字串（序列化比 `ArrayBuffer` 便宜，送得比較快）：10,000 則 128 MiB、30,000 則 145 MiB、90,000 則 140 MiB，有上限；收的 iframe 的 renderer 長到 739 MiB、1.4 GiB、5.6 GiB。
- **結果**：
  - `window.name` 會讓 Browser 的記憶體跟著長，照第 6 條在第 2 步修；先記成 `frame-renames-itself` 的預期失敗（`隔離`）。
  - `storage` 不會讓 renderer 被結束、Browser 的記憶體有上限（目標 7 的準則），少的事件是已經寫明的合併：不在這份修，預期結果寫成頁面的失敗（`Bindings 和 DOM API`），情境的上限設 256 MiB 並寫明理由。
  - 小訊息兩個情境通過：照第 8 條不加機制，`docs/limitations.md` 的「隔離」寫明收的一方沒有上限。
- **RFC 的更正**：第 6 條原本估一則 `StorageAreaChanged` 約 20 MiB、會用到 region；`BoundedString` 是 `serde(transparent)`、走 `serialize_str`，字串一定在訊息裡，舊值加新值約 10 MB。
- **`bench.py ipc`**：`post-message` 是固定的 32 MiB、一次一則；第 1 步做完時用 `--against` 和這一步的 commit 一起 build、輪流跑（不同時候各量一次比不準），這一步不另外量。（原本寫它「一定走 region、第 1 步之後這條路不變」是錯的：32 MiB 加上開頭要 64 MiB 的級距，送的一方的 region 從來放不進，走的是放不進 region 的路，第 1 步量的時候才發現，見「1g 量」。）

### 1：把手的退路

2026-12-18，Linux（Fedora）。

- **1a `ipc`**：
  - `relay_bytes`（`RelayBytes`、`Pender`、`Pended`）、codec 的兩種新 variant（只在讀成 `RelayBytes` 時認得）、`data_pipe` 的整段已經在的位元組的管道和 `Consumer::keep`。`Pended::open` 可以打開很多次，管道自己拿著 region 或拉取，`Pended` 放掉之後照樣讀得完（Browser 送不出去時要再打開一次）。
  - **找到並修好一個之前就有的錯**：host 沒有把一次拉取的 `PipeData` 限制在它要的量，child 寫得比要的多時 host 照收（`endpoint` fuzz 的新種子跑出來的，一個暫時的測試讀到「100 要了 150」）。`Piped` 記著還剩多少，超過的是 `PipeOverrun`；`tests/it/getter.rs` 加了一次超過、分兩次超過、剛好要的量三種，fuzz 的錯誤清單加了一種，`Getter.tla` 加了 `NoPastAsked` 和拿掉長度檢查的 mutation（`no_len_check`），TLC 找得到反例（亂送的一端的額度原本太小，`Getters + Pieces` 才找得到）。
  - 轉交用的 getter 兩端另外算（1e 用）：上傳的 body 這種 getter 不算，不讓關掉的分頁的上傳多跑 5 秒。
  - `cargo test -p ipc`：lib 114、it 162 通過；`python3 scripts/test.py ipc tla`：每個模型照預期，沒有 WRONG。
- **1b `protocol`**：`RelayBuffer` 包 `RelayBytes`；`RendererMsg::RelayContent`；一則的內容合計上限 1 GiB（`MAX_MESSAGE_CONTENT_BYTES`），`maxByteLength` 的合計跟著改成 1 GiB；送的一方超過的降級成 `messageerror`（`port_bridge::to_protocol`，1 GiB 和多 1 個位元組兩種）。
- **1c `browser`**（`relay_contents.rs`）：
  - 每個 `StoragePartition` 一個，每個自己的 process 的 renderer 的通道掛上它的 pender；拉和送都在 network service 的 runtime 上、它的鎖外面。
  - 第 10 條的「等那個送的一方有一個拉完再試」：拉取結束（管道放掉它的位置）時叫醒等那個送的一方的；另外 50 ms 後也會再試，因為送的一方的拉取額度也可能被上傳的 body 佔著，那些結束時不會告訴這裡。收的一方的通道拒絕管道時只靠 50 ms：管道被拒時也會放掉位置，如果那也叫醒同一個送的一方被拒的，兩則被拒的會一直互相叫醒（`a_pipe_refused_wakes_none_refused_alike` 守著）。
  - 管道拿著內容的一份（`Pended` 可以 clone），讀完或被放掉時才放：寫模型時發現原本送出管道之後 Browser 就放掉 `Pended`，送的一方的轉交用 getter 跟著放掉，1e 的送的一方會以為等完了、在寫完之前結束，那一則變成 `messageerror`。最後一份在 network service 的 runtime 上放（管道是在通道的鎖底下放掉的，放 getter 要送訊息給送的一方，鎖的順序可能相反）。
  - 9 個單元測試（假的內容，精確控制拉取被拒和通道拒絕；鎖底下放掉內容的會被抓到），連跑 300 次沒有失敗。
- **1d `renderer`**（`relay_collector.rs`）：
  - IO thread 收到帶號碼的訊息時扣住，`RelayContent` 的管道在 IO thread 上讀，長度要剛好；湊齊才交出。
  - 「同一個目的地」是 window、port，**加上被扣住的訊息帶著的 port**：bridge 從那則訊息才認得那些 port，給它們的 `PortMessage`、`PortLane` 先到的話會找不到 port（訊息被丟掉、`PortLane` 的指定不見）。
  - 失敗（號碼回「失敗」、管道短了或長了、沒有記憶體、號碼重複）照送的一方的降級：內容清掉、`locked_to_agent_cluster`，port 和 blob 照舊交給 bridge 和 blob 處理。前面沒有東西擋著的失敗當場交出。
  - 7 個單元測試和 `task_queue` 的一個端到端（管道分兩次寫、後面那則跟在它後面），連跑 300 次沒有失敗。
- **1e 結束時等把手**：renderer 的 main thread 結束之後（`Shutdown`、`Unload`），IO thread 照樣服務拉取，等到轉交用的 getter 都被放掉、通道結束，最多 5 秒；Browser 卸載的 500 ms 在手上還有那個 renderer 的轉交用的 getter 時延長到 5 秒（只在還有時）。`keeps_waiting` 的單元測試；真的 process 的測試在 1g。
- **1f 模型**（`crates/protocol/tla/Fanout.tla`）：一個送的一方送 5 則給兩個接收端（R1 兩則、R2 三則，交錯），送的一方的通道同時拉 3 個，每一對 2 個；R2 卡住或不卡住；送的一方可能被要求結束、等把手或等不到就走。TLC 1.7.4：R2 不卡住 830,250 個狀態、卡住 73,868 個，8 個不變式都成立；8 個 mutation 都找到反例（每一對沒有上限 → 卡住的 R2 佔滿額度、R1 拿不到；送出管道就放把手 → 兩種：放在拉的時候、送的一方等完就走而那則變短；結束不等把手；送的一方不在還留著沒拉的；拉不到的不告訴接收端；到了就交出不管前面的；送的時候等拉的空間）。`Ports.tla` 的 `port_bridge.rs` 的指紋：1b 的一則內容上限降級時 port 照舊交出，port 的協定沒變，重新對照後更新。
- **1g 測試**：
  - **情境**：K2 的四個（`post-messages-at-once`、`post-message-over-a-message`、`port-message-over-a-message`、`port-message-through-the-browser`）都通過（Browser 長 5–6 MiB），拿掉 `[expected]`；`post-messages-at-once` 原本的 `[expected.mac]` 一起拿掉，macOS 沒有驗證。第 0 步的四個照舊：`post-many-small-messages` 通過（94 MiB）、`broadcast-many-small-messages` 通過（35 MiB）、`frame-renames-itself` 是 Browser 的記憶體（224 MiB，第 2 步修）、`storage-events-near-the-quota` 是預期的頁面失敗（139 MiB）。
  - **`shell` 的整合測試**（`site_per_process`，真的 renderer process）：6 × 60 MiB 給跨網站的 iframe 照順序、完整；超過 1 GiB 的一則是 `messageerror`；彈出視窗送完 2 × 80 MiB 就 `close()`，開它的頁面收到完整的；開它的頁面的 renderer 停住（`SIGSTOP`）時彈出視窗 `close()` 或換到別的網站，送的 renderer 至少 1 秒還在、接收端繼續之後收到完整的、送的 renderer 在 4 秒內走（拉完就走，不是等滿 5 秒；接收端繼續之後 40–140 ms 收齊，5 秒的預算餘裕約 30 倍）；開它的頁面停住時彈出視窗當掉（`about:crash`，送了 4 × 80 MiB），四則都是 `messageerror`、照順序（拉到一半的兩則變短、排著的兩則沒有）。後面三個各連跑 10 次沒有失敗。
  - **`ipc`**：轉交出去的拉取做到一半、送的一方走了（自己關掉通道，或 host 關掉自己這端），接收端的管道變短、結束，不會一直等（`a_pull_handed_on_ends_short_at_the_receiver_as_its_sender_goes`）。
  - **寫測試時找到的**：
    - 停住再繼續的 renderer 被 Linux 的 sandbox 結束：kernel 接著做被停下打斷的等待（`nanosleep`、有逾時的 `futex`、`poll`）用的 `restart_syscall` 不在 seccomp 的清單裡，所以當掉的測試第一次寫時開它的頁面一則都沒收到；不是這份的錯，之前就有（renderer 和 Browser 在同一個 process group，終端機的 Ctrl-Z 再 `fg` 也會）。2026-12-18 使用者決定現在修（另一個獨立的小改動）：renderer 的清單放行它（Chromium 的 baseline policy 的 `IsKernelInternalApi`、Firefox 的 `SandboxPolicyCommon`（「Needed when being debugged」）都放行，WebKitGTK 的 seccomp 是黑名單、沒擋它；它只接著做 kernel 自己記下的那個呼叫）。`renderer_sandbox` 的 probe 直接呼叫它，沒有要接著做的時候是 `EINTR`（擋下時是 `SIGSYS`）；停住 renderer 的三個測試用帶 sandbox 的 renderer。
    - 停住接收端的兩個測試原本要 5 秒、送的一方等滿才走：測試的 `Harness` 收著每一則交給 automation 觀察者的 `RendererHostMsg`，裡面有那則訊息的內容的一份，送的一方的 getter 到測試結束才放（backtrace 查到的）。shell 的迴圈在同一圈就放掉，不是實作的錯；`Harness` 改成只留測試看的 `DidFinishLoad`。
    - clippy 抓到 `child_process` 的等待的期限是沒檢查的 `Instant + Duration`，改成 `checked_add`。
  - **mutation test**（`mutants-1.toml`，38 個：`ipc` 8、`protocol` 2、`renderer` 12、`browser` 15、`shell` 1）：全部抓到。第一輪漏掉兩個，補了測試之後抓到：
    - 「放掉 getter 時不叫醒等的人」：`ipc` 的測試在等的那一方真的開始等之前就放掉了（同一個 process 裡的通道很快），等的一方一開始就看到 0。改成放之前先給它 100 ms 開始等（只影響抓不抓得到，晚開始等的一樣立刻拿到 0）。
    - 「放回去時送的一方已經走了，照樣留著」：pump 拿著內容、正在 open 時送的一方走了，`renderer_gone` 只標記佇列裡的，那一則被拒之後放回去要由 `put_back` 標成失敗；沒有測試走到這條路（mutant 下它每 50 ms 重試、永遠不回）。假的內容加了「下一次 open 之前先做的事」，`a_content_whose_sender_goes_as_it_is_opened_comes_as_none`；`relay_contents::` 連跑 300 次沒有失敗。
    - 結束時等把手的兩個 mutant（renderer 不等、卸載不延長）由停住接收端的兩個 `shell` 測試抓；sandbox 的那個由 probe 的測試抓（停住的測試也會失敗）。
  - **WPT**（`webmessaging/`、`html/webappapis/`、`workers/`）：699 個測試、4,982 項，除了兩項都照預期（`workers/baseurl/alpha/xhr-in-moduleworker.html` 是已知的 intermittent）。那兩項是 `structured-clone.any.html` 和它的 worker 版的「A subclass instance will be received as its closest transferable superclass」意外通過：預期的 `PRECONDITION_FAILED`（`ReadableStream` 不能 transfer）是 transfer stream 做好之前寫的，之後在 `main` 上就過期了，和這一步無關；拿掉預期，那個目錄重跑 0 個不符。
  - **1g 量**（`bench.py ipc`，perf build，輪流跑 3 次，中位數和 95% 區間）：
    - `post-message`（32 MiB）`--against 280a1c06`：2,207（2,177–2,238）對 1,580（1,546–1,600）MiB/s，時間是 0.72 倍。在 Browser 的 pender 暫時印出來看：12 則（2 則不計時加 10 則）都是送的一方帶把手（`pulled`，33,554,439 個位元組，要 64 MiB 的級距、送的一方的 region 放不進），兩版都不是 region 的路：之前整則放進訊息，現在留在送的一方、Browser 邊拉邊交出，快的是這個。
    - region 的路另外量：`MESSAGE_BYTES` 暫時改成 16 MiB（同樣印出來看：只有第一則帶把手、同時要了一塊，之後 11 則走 region，計時的 10 則都是），`--against 280a1c06`：2,270（2,192–2,353）對 2,319（2,222–2,388）MiB/s，時間 1.02 倍，區間重疊，沒有量得出的差別。
    - 強制走拉取的路：`MESSAGE_BYTES` 暫時改成 80 MiB（超過 region 的上限），和 Chrome for Testing 152.0.7977.82 比，三次的值：machopo 2,279–2,343 MiB/s、Chrome 277–284 MiB/s。
  - **量測工具的測試**（`render_process_host` 結束 renderer 的路改了）：`blink_perf_test.py` 46 個（1 個跳過）、`census_test.py` 5 個通過；`raster_test.py` 的兩個（到 `VizCompositorTh` 找的 span 現在在 `CrGpuMain`）和 `speedometer_test.py` 的一個（探測頁預期 machopo 沒有 CSS nesting）失敗，是 RFC 0205、0211、0222 在 `main` 上記的同樣三個，和這一步無關。
  - **`ipc` 的 fuzz**：四個 target 各 5 分鐘，沒有失敗（`endpoint` 2,038,778 次、`frame` 16,603,526 次、`pipe` 458,202 次、`region` 904,117 次）。**Miri**：lib 的 `core::`、`data_pipe::`（77 個）和 endpoint 的那組（64 個）通過；那次是轉交用的 getter 的改動之前編的，`relay_bytes::` 重跑，10 個通過（2,179 秒）；之後改過的兩個（兩種關法、先給等的一方時間開始等）再跑一次，通過（1,220 秒）。**`browser` 的 fuzz**：`renderer_message` 152,582 次、`compromised_renderer` 55,888 次（各 5 分鐘），沒有失敗。
- **這一步做完時**：`cargo test --workspace`（8,159 個通過、2 個略過；第一次跑到 `dom_js` 的 `over_limit_cross_process_resizable_buffer_degrades_to_messageerror_and_keeps_ports` 還照 64 MiB 的上限寫，改成 1 GiB），`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 全部（`Fanout.tla` 對照的 `relay_contents.rs` 只有測試改了，重新對照後更新指紋）、`test.py ipc models`（loom 3、shuttle 2）都通過；`ipc` 的 core 沒改，Verus 不用跑。`crates/shell/README.md` 的 renderer 結束時寫「Browser 等它 2 秒」在 `main` 上就是錯的（5 秒），跟著拉完才走一起改。
- **不穩定的測試**：`browser` 的 `dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder` 跑 8 次失敗 2 次，`InUse`、pid 是測試自己，和 `docs/test-gaps.md` 已有的那一列同一個原因、頻率一樣（這份沒有碰 profile 的資料夾），補了次數。

### 2：`BroadcastChannel` 和 port 在路上

- **開始時查的**（2026-12-18，選第 11、12 條之前）：
  - `frame-renames-itself` 的名字排在哪裡：暫時在 UI thread 的迴圈印出佇列的長度、在 `ipc` 的通道印出排著的位元組。UI thread 的佇列最多約 4,000 則（約 240 MiB），Browser 給 page 的 renderer 的佇列沒超過 16 MiB；UI thread 處理一則 26 µs（`on_contents_event` 25 µs、automation 的 `sync` 1 µs），renderer 約 17 µs 改一次。
  - 三家的 `window.name` 和每則訊息的上限讀了原始碼（第 11、12 條）。
  - 讀程式時看到：送的 renderer 不看 `RouteMessageEvent` 送的結果（`legacy unhandled send result`），超過一則 128 MiB 的被 `ipc` 拒絕時安靜地不見（第 12 條的起因，還沒跑過）。
- **2a `window.name`**（`browser` 的 `name_changes`）：
  - IO thread 收到 `DidChangeName` 時，那個 frame 沒有改名在路上才交給 UI thread，有的話把名字放進表裡、蓋掉之前放的；`RenderProcessHosts::route` 收到改名時從表裡拿走較新的名字，暫存一格給 `WebContents` 設。在 `route` 拿、不在 `WebContents` 拿：`route` 會丟掉不送的（退休的 local root、不在的 host、壞訊息），那時表也要清掉，不然那個 frame 之後的改名都送不出去；`route` 有 40 多個呼叫者（多是測試的 harness），所以不改它的型別，暫存的那一格每一則改名都蓋掉，留不住東西。
  - 情境 `frame-renames-itself`：Browser 長 6 MiB（原本 266–340 MiB），拿掉 `[expected]`；暫時把頁面改成 30,000 次：12 MiB（原本 904 MiB）。
  - 測試：`name_changes` 的 3 個、IO thread 的一個（一個 frame 的改名在路上時只留最新的，別的 frame 照常）、`WebContents` 的一個（`route` 拿走、設的是較新的；不送的一樣拿走，不給別的 frame、別的 renderer，下一則沒有較新的時照它帶的設）、`shell` 的整合測試（in-process 和 multi-process：跨網站的 iframe 在一個 task 裡改名 4,001 次再告訴頁面，頁面用 `open('', 'last')` 找到它；改名和那則訊息經過同一個 renderer 的 IO 轉 UI 的佇列，頁面收到時名字已經到了，不用輪詢）。整合測試裡 UI thread 有沒有落後看時機，合併本身由單元測試守。
  - 寫測試時看到：`frames['last']` 找不到別的 process 的子 frame（沒有這次的改動也一樣），`docs/limitations.md` 已經寫了（Window 的具名屬性照 `<iframe>` 的 `name` 屬性找，不跟著子 frame 之後改的 `window.name`）。
  - mutation test（`mutants-2.toml` 的前 8 個）：全部抓到。
  - `cargo test -p browser`（lib 319、整合 424）、`shell` 的 `site_per_process::`、`window_open::`（127）、`browser` 和 `shell` 的 clippy、`sanity.py` 都通過。
- **2b 放在訊息裡的部分**（`protocol` 的 `TransferableMessage`）：
  - 兩個量：`inline_len` 是 renderer 送之前算的（64 KiB 以下的 buffer 和 blob），`held_len` 是 Browser 收到時算的（它自己拿著的，就是隨訊息來的）；`check()` 用 `held_len` 和物件個數，Browser 的 IO thread 在處理 blob 之前檢查。blob 的內容也算（第 12 條改的那處）。
  - `ipc`：`Place::sends_getters`，會給 getter 的一端（renderer）沒有號碼時拒絕 64 KiB 以上的 bytes，不改寫進訊息，不然 Browser 拿著的會比 renderer 算的多。renderer 被拒絕時改送降級的（`send_or_degrade`），port 的訊息和 window 的都是。
  - `MaxWireLen` 手寫：每個 buffer 的參照最多 16 bytes（還在送的一方的：tag、`u64` 的編號、長度），各物件除了內容最多 `ArrayBuffer` 27、`ImageBitmap` 27、`OffscreenCanvas` 20、port 16，blob 61；`TransferableMessage` 69,128,239 bytes（約 66 MiB）。port 的訊息標 `bounded(66MiB)`，window 的多兩個 2 MiB 的 origin、標 `bounded(70MiB)`；`renderer.rs` 的 `legacy_unbounded` 從 82 個變 65 個。最壞情況的測試編一則每項都到上限的（65,536 個物件都是最長的那種、4,096 個 blob、64 MiB 的內容），編出來的長度加上算得出的差（比較短的參照、空的清單、比較短的長度欄）等於上界。
  - `PortReleaseDone` 拆成每則一個 `PortReleaseMessage`（`Responder::send_part`）和最後的 `PortReleaseDone`：一則送不出去時之後的不送，它們帶的 port 在 renderer 關掉。Browser 把交回的放在 port 的 `returned`，到 `PortReleaseDone` 才排到 `queue` 前面；每則照貼來的檢查 port（同一個 port 在前後兩則裡都出現是壞訊息）、算上限。
  - window 訊息的 origin 改 `BoundedUrl`，renderer 那邊太長的丟掉、關它帶的 port。
  - 寫的時候看到：Browser 的 IO thread 原本先看偽造的 blob token，`check()` 移到 blob 之前時那條的原因從 `InvalidBlobRequest` 變成 `InvalidPortMessage`；改成先看 token，原因不變。
  - 測試：`protocol` 的 3 個（合計和個數的上限，blob 的型別、檔名、內容都算；renderer 算的和 Browser 拿著的在 64 KiB 的兩邊；最壞情況的長度），`ipc` 的兩個（會給 getter 的一端沒有號碼時不寫進訊息、拒絕，不給的一端照寫，短的兩邊都寫；host 沒有 region 時自己的 bytes 用真的 endpoint 寫進訊息），`renderer` 的 3 個（到上限的送、多一個位元組或一個物件的降級、port 太多的關掉；被拒絕的降級再送一次、送到或 Browser 不在的不再送；交回的一則送不出去之後的都不送、port 都關），`browser` 的 router 3 個（逐則交回的等到最後才在之後來的前面送、沒在交回時是壞訊息；交回的 port 不能再出現；交回的超過 port 和 renderer 的上限時關兩端、關掉之後交回的帶的 port 關掉）、IO thread 原有的那個加一段（在 blob 之前檢查）和 `bad_messages` 的兩列，`shell` 的兩個（1,024 個 65,535 bytes 的 buffer 送得到、1,025 個是 `messageerror`；targetOrigin 3 MiB 的不送、之後的照送）。
  - mutation test（`mutants-2.toml` 的第 9 到 34 個，2b 的 26 個；前 8 個一起重跑，都抓到）：抓到 25 個。沒抓到的一個是把 renderer 那一端當成不給 getter：要先給出 2^32 個 getter 才走得到，記在 `docs/test-gaps.md` 的「只靠審查」。第一輪另一個也沒抓到（把 host 當成會給 getter 的）：`ipc` 自己的測試沒有用真的 endpoint 走過 host 沒有 region 時寫進訊息（shell 的 `posts_more_than_the_regions_hold` 有走到，但不在那個 mutant 的指令裡），補了 `relay_bytes::bytes_of_its_own_the_host_has_no_region_free_for_go_in_the_message` 之後抓到。
  - `protocol`、`ipc`、`renderer` 的測試，`browser`（lib 322、整合 424），`shell` 的 `site_per_process::`、`window_open::` 和名字有 message、port、broadcast 的（183），這五個 crate 的 clippy、`cargo fmt --check`、`sanity.py` 全部都通過。`sanity.py tla`：`Ports.tla` 對照改過的 `port_router.rs`、`port_bridge.rs` 重讀，model 的 `PortReleaseDone` 一步帶著 n 則；拆開之後交回的在 `PortReleaseDone` 之前沒有東西看得到，只補了說明，指紋更新（model 的延伸是 2e）；`Fanout.tla` 對照的 `relay_collector.rs` 只有測試改了。
  - 不穩定的測試：`browser` 的整合測試跑 5 次失敗 2 次，`dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder` 兩次、`cookies::a_profiles_cookies_are_encrypted_on_disk_and_fail_closed` 一次（和前者同一次，也是關掉分頁後第二次 `Profile::open`，錯誤訊息沒留下），單獨跑都過；記在 `docs/test-gaps.md` 原本的那一列。
  - 2c 之後重跑（2026-12-18）：第一輪沒抓到、補了測試的那個（把 host 當成會給 getter 的），和 2c 拆型別之後 `from` 改指新位置的 3 個（`held_len` 和物件個數的上限、Browser 先檢查再拿 blob），4 個都抓到。
- **2c `BroadcastChannel`**（`protocol` 的 `CloneableMessage`，第 2、13 條）：
  - 型別：拆出 `CloneableMessage`（序列化、整張 `image_bitmaps`、blob、鎖），嵌在 `TransferableMessage` 的 `message`；`BroadcastWireMessage`、`ClonedImageBitmap`、`MAX_BROADCAST_MESSAGE_BYTES` 拿掉。兩者的上限用同一個函式；`CloneableMessage` 的 `MaxWireLen` 手寫、登記在 `sanity.py`，`TransferableMessage` 的上界不變。`CloneableMessage::message_error()` 是送的一方超過上限時送的那則（port 和 window 的降級也改用它）。
  - Browser：`post_message` 把收件的 channel 按 renderer 分（renderer 照它第一個 channel 註冊的順序，各自的 channel 照註冊的順序），每個 renderer 送一則 `Deliver { targets, origin, local_token, message }`；thread 由每個 target 帶，`RendererMsg::BroadcastChannel` 不再帶 `worker`。名字 `BoundedString<64 KiB>`、origin `BoundedUrl`（太長的不註冊；URL 本身有界，碰不到）。`broadcast_channel.rs` 的 `legacy_unbounded` 8 個清掉，`renderer.rs` 的 65 個變 63 個（兩個包裝）；`PostMessage` 標 `bounded(66MiB)`，`Deliver` 多 4,096 個 target 和 2 MiB 的 origin、標 `bounded(69MiB)`。
  - renderer：送的一方的上限和 port 的一樣（內容合計 1 GiB、放在訊息裡的 64 MiB、`ImageBitmap` 65,536 個）；被拒絕時用同一個 `local_token` 送 `messageerror` 的那則。收的 renderer 的 IO thread 解一次，照 `targets` 的順序分給各 channel 所在的 thread。`RelayCollector` 多兩種目的地：channel（號碼是整個 renderer 的）和自己送的留下的那份（`local_token`）：自己送的那則排在別的 renderer 的後面時，`ReleaseLocalAttachment` 也排在它後面，不然它被放出來時那份已經放掉了。
  - 寫的時候看到：`sanity.py boundary` 不讓 `protocol` 有函式指標的參數（`fn(&RelayBuffer) -> usize`），改成各自寫 `fold`。
  - TLA：`Fanout.tla` 沒有「一個內容好幾個接收者拉」（`BroadcastChannel` 的：getter 是計數的，最後一個拉完才放），寫進模型的「Left out」；`Ports.tla` 對照的兩個檔只是訊息的欄位多一層。兩個的指紋更新。
  - 測試：`protocol` 的 BroadcastChannel 那個改寫（註冊、送的檢查、鎖住的不帶東西、點陣圖、blob、放在訊息裡的上限），`renderer::` 的 4 個延伸（`CloneableMessage` 的內容和順序、上限、轉移的 buffer 也算進放在訊息裡的、最壞情況的長度多一則 `CloneableMessage` 的）；`browser` 的 service 的測試改成每個 renderer 一則（同一個 renderer 的主 thread 和 worker 的 channel 在一則裡、別的 renderer 的 channel 夾在中間也一樣）、`bad_messages` 一列（放在訊息裡的超過上限）；`renderer` 的 3 個（65 MiB 的分開送、1 GiB、放在訊息裡的用 blob 頂到上限、65,536 個點陣圖；被拒絕的改送 `messageerror` 一次；collector 扣住、同一個 channel 之後的和釋放排在後面、別的 channel 照過、失敗的留著 blob）；`shell` 的一個（別的分頁的 renderer 裡主 thread 3 個、worker 1 個同名的 channel，各收到一次 1 MiB 的內容）。
  - 情境（原本排在 2f）：`broadcast-to-another-tab` 通過，Browser 長 4 MiB（第 0 步收的分頁被結束、572 MiB），拿掉 `[expected]`（連同 macOS 的）和 `docs/limitations.md` 裡正常的頁面讓收的 renderer 因佇列滿被結束的那一條（只剩這一項）；同一輪的 `broadcast-in-one-renderer`（4 MiB）、`broadcast-many-small-messages`（9 MiB）照預期。
  - mutation test（`mutants-2.toml` 的第 35 到 56 個，2c 的 22 個）：全部抓到。沒有做 mutant 的：太長的名字和 origin 不註冊的那兩處（碰不到：`dom_api` 先擋了名字，URL 有界）；`submitter` 呼叫 `send_or_degrade` 的那一處只靠審查（見 `docs/test-gaps.md` 的 getter 用完那一列）。
  - `protocol`（99、21、8）、`renderer`（322）、`browser`（lib 322、整合 424）、`shell` 的 `broadcast_channel::`、`site_per_process::` 和名字有 message、port 的（122），這五個 crate 的 clippy、`cargo fmt --check`、`sanity.py` 全部都通過。不穩定的測試：`browser` 的整合測試跑 2 次失敗 1 次（`dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder`，`InUse`，pid 是測試自己），記在 `docs/test-gaps.md` 原本的那一列。
- **2d port 在路上的上限**（`protocol` 的 `TransferableMessage::queued_len`、`port_queue_takes`，第 5、14 條）：
  - 開始時查的：訊息在記憶體裡的大小，用暫時的測試印出 `size_of`（x86-64）：`TransferableMessage` 192 bytes、`CloneableMessage` 96、`RelayBuffer` 40、`ArrayBuffer` 和 `ImageBitmap` 56、`OffscreenCanvas` 和 port 16、blob 104。原本算的 `size()` 只有內容的全長，空的訊息算 0（第 14 條的起因）。
  - 算法：一則是 Browser 拿著的位元組加上訊息本身和它帶的每個物件。Browser 拿著的是 `held_len` 加上解出來的 blob 的型別、檔名和帶著的內容（`ResolvedBlobs::held_bytes`；原本只算內容），送的 renderer 預排時算 `inline_len`；在共用記憶體裡的和要拉的都不算。`size()` 拿掉。port 排著的是空的時一則照收（`port_queue_takes`，Browser 的兩處和 renderer 的預排都用它）；每個 renderer 的 256 MiB 照舊不例外。原本斷言「放行的一則放得進空的佇列」的 `const` 拿掉：改成照收之後不需要。
  - 情境：`port-messages-queued`（Browser 長 5 到 38 MiB，兩輪）、`port-messages-past-the-limit`（6 MiB）通過，拿掉 `[expected]`；同一輪別的 4 個 port 的情境照預期。
  - 寫的時候看到：情境頁面的 `answers` 只數回覆的則數，回覆 `messageerror` 的也算，所以「通過」不代表內容到了。`answers` 加了 `want`：每則回覆都要等於它，第一則不等的就是結果。`broadcast-to-another-tab`、`broadcast-in-one-renderer`、`post-messages-at-once` 和兩個 port 的情境改用它，再跑一次 5 個都通過；暫時把 `port-messages-past-the-limit` 的 `want` 改成 17 時失敗，寫出 `got 16`。
  - 文件：`docs/limitations.md` 的 `MessagePort` 那一條（算的是什麼、單獨一則照收）；`docs/architecture.md` 的 port router 那段（同樣；交回的訊息改成一則則 `PortReleaseMessage`，2b 漏改了）。
  - 測試：`protocol` 一個（`queued_len` 的每一項和飽和；`port_queue_takes` 的邊界、空的照收、不繞回）。`browser` 的 router 4 個改寫，上限用實際算出的大小：剛好到上限的收、多一個位元組的關；空的訊息也算；單獨一則超過 port 的上限照收、之後的關，超過 renderer 的上限的不收；blob 的型別、檔名、帶著的內容和個數都算，lease 的不算。`renderer` 的預排改寫一個、新增一個：64 KiB 以上的內容不算、少一個位元組的算；blob 算它自己和它的內容；單獨一則照送。
  - mutation test（`mutants-2.toml` 的第 57 到 80 個，2d 的 24 個）：全部抓到。2b 的兩個（交回的超過 port 的、超過 renderer 的上限）`from` 改指新的位置，一起重跑，都抓到。`cargo fmt` 之後兩個 `from` 再改指一次、重跑，都抓到。
  - `protocol`（100、21、8）、`renderer`（323）、`browser`（lib 322、整合 424）、`shell` 的 `message_port::`、`site_per_process::`、`broadcast_channel::` 和名字有 port 的（159），這三個 crate 的 clippy、`cargo fmt`、`sanity.py` 全部都通過。`sanity.py tla`：`Ports.tla` 對照的兩個檔只改了上限的算法，上限本來就在模型的「Left out」裡，指紋更新。
- **2e `Ports.tla`**（第 7 條）：
  - 原本的模型裡訊息沒有身分：排著的只是它帶的 port 的集合，交回的只是則數，所以順序、重複和內容放幾次都查不了。現在經過 P、S 的每則訊息記著經過哪一端、第幾則，帶著 router 要放一次的內容；router 記每則的內容拿著幾份（`holds`），收到的那一端記收到哪幾則（`got`），交回的訊息照身分回到排隊的最前面。
  - 內容的種類（第 7 條寫的在訊息裡、region、把手）沒有分開：router 不看是哪一種（`port_router.rs` 裡只有上限的算法看，上限在模型外）。region 的和把手的送出去時交給下一個（複製過去，或排到收的一方的通道上，之後的拉由 `Fanout.tla` 管），丟掉時放掉，對 router 是同一件事；在訊息裡的一樣，只是沒有東西要放。所以模型裡每則都帶一份要放的。
  - 讀 Rust 時確認：交回期間到的訊息原樣放進 `releasing`（內容在收集器裡已經讀齊，是交回的一方自己的），端裡還沒讀的 `drain` 出來重新編碼、排在最前面；收集器把 `PortReleased`、`PortClosed` 排在同一個 port 還在拉內容的訊息後面。模型把到了 port bridge 當成收到，端裡的部分寫進開頭的說明。
  - 新的三個不變式：`ContentsLeaveOnce`（拿著的份數只有 0 或 1）、`NothingHeldWhenQuiescent`（安靜下來時拿著的就是排在活著的端上的）、`InOrderOnce`（每一端收到的嚴格遞增；安靜下來、沒有被拒絕過、兩端都在活著的 renderer 手上時，收到的則數等於另一端送的）。被通道拒絕的那一則照 Rust 丟掉、帶的 port 關掉，pipe 還是完整的，所以「不漏」除外它。
  - 每一部分拿掉都找得到反例（5 個新的 mutation）：交回的排在之後來的後面（`InOrderOnce`，要一端送兩則才有先後，只跑 `MaxPosts 2`）、交回的丟掉（`InOrderOnce`）、關掉時留著排著的內容、沒送出的留著內容（`NothingHeldWhenQuiescent`）、送出排著的卻沒清掉（`ContentsLeaveOnce`）。
  - `check.py`：同一個 check 的常數和大小合起來一樣時只跑一次（`returned_last` 指定 `MaxPosts 2`，兩個大小合起來一樣）；先試過「check 指定了大小的常數時只跑那個大小」，但 `Requests` 和 `Bodies` 的 check 用 extra 蓋掉大小的常數、得到的是不同的設定，那樣會少跑 3 個，改成只去掉完全相同的。全部模型 118 個（原本 109 個，`Ports` 18 個變 27 個，別的不變）照預期；`Ports` 不改的那幾個最多 272,492 個狀態、3.4 秒（原本 84,930 個、1.7 秒）。
  - 文件：`crates/protocol/README.md` 的模型那一條、`docs/testing.md` 的那一列。
- **2f**：
  - **WPT**（`webmessaging/`、`html/webappapis/structured-clone/`、`workers/`，和 `window.name` 的 `html/browsers/the-window-object/name-attribute.window.js`、`named-access-on-the-window-object/`）：496 個測試、2,169 項，略過 31 個，沒有不符的；`workers/baseurl/alpha/xhr-in-moduleworker.html` 是已知的 intermittent。
  - **mutation test**：各段做完時跑了那一段的（`mutants-2.toml` 80 個，抓到 79 個，沒抓到的一個記在 2b）；收尾時確認 80 個的 `from` 在現在的程式裡都還各出現一次。
  - **驗收的情境**（驗收表前兩列的指令選到的 13 個，加上 `broadcast-in-one-renderer`，共 14 個）：照預期，沒有不符。`storage-events-near-the-quota` 是第 0 步記的預期失敗（不是這份處理的）。Browser 長得最多的：`post-many-small-messages` 104 MiB、`port-messages-to-a-busy-frame` 和 `port-messages-unread` 各 55 MiB、`broadcast-many-small-messages` 25 MiB、`frame-renames-itself` 8 MiB，其餘 4 到 7 MiB。
- **這一步做完時**：`cargo test --workspace`（8,185 個通過、2 個略過；這次 `dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder` 沒有失敗）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 全部（`docs` 711 份）都通過。`ipc` 的 fuzz 四個 target 各 5 分鐘，沒有失敗（`endpoint` 1,614,318 次、`frame` 14,153,816 次、`pipe` 542,107 次、`region` 697,488 次）；Miri 的 lib `core::`、`data_pipe::`（77 個，1 個略過）和 endpoint 的那組（67 個，約 58 分鐘）通過；`test.py ipc models`（loom 3、shuttle 2）通過。`browser` 的 fuzz 各 10 分鐘：`renderer_message` 303,257 次、`compromised_renderer` 112,041 次，沒有失敗。`ipc` 這一步只改了 `codec.rs`、`endpoint.rs` 和測試，core 沒改，Verus 不用跑。
- **第 2 步收尾時看到**：`docs/limitations.md` 的 `postMessage` 那一條裡，`messageerror` 的情況還寫 resizable `ArrayBuffer` 的 `maxByteLength` 總和超過 64 MiB（第 1 步改成 1 GiB 時同一條的前半改了、這句漏了），改成 1 GiB。

