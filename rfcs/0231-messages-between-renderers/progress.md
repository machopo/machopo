# RFC 0231 的進度：renderer 之間的訊息

開始日期：2026-12-18

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0：量 | 完成 | 2026-12-18 |
| 1：把手的退路 | 完成 | 2026-12-18 |
| 2：`BroadcastChannel` 和 port 在路上 | | |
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
| mutation test | `python3 scripts/test.py mutate rfcs/0231-messages-between-renderers/mutants-1.toml` |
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
