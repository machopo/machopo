# RFC 0231 的進度：renderer 之間的訊息

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-18
- 完成日期：2026-12-18
- 驗證平台：Linux（Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB），Rust 1.99.0；macOS 和 Windows 沒有跑（目標 1 的 macOS 那一半沒有驗證）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0 量 | ✅ | 2026-12-18 |
| 1 把手的退路 | ✅ | 2026-12-18 |
| 2 `BroadcastChannel` 和 port 在路上 | ✅ | 2026-12-18 |
| 3 量和收尾 | ✅ | 2026-12-18 |

## 驗收

mutation test 的結果在下面「做過的檢查」；spec 已刪，要看的話在 git 的歷史裡。

### 放不進 region 和 lane 的大內容

| 項目 | 怎麼驗證 |
| --- | --- |
| 放不進 region 的內容留在送的一方、照順序完整到；送的 renderer 當掉時沒拉完的是 `messageerror`；被要求結束的送的 renderer 等拉完才走（卸載的也是），拉完就走 | `cargo test -p shell --test it -- site_per_process::a_popup_that site_per_process::what_a_popup site_per_process::posts_more site_per_process::a_post_past`（停住接收端的用 `SIGSTOP`，只在 Unix） |
| Browser 拉取的排程：每一對 2 個、拉完叫醒、送的一方走了時是「沒有」、管道拿著內容到讀完 | `cargo test -p browser --lib relay_contents::` |
| 收的一方扣住訊息到內容讀齊、照順序、失敗的是 `messageerror` | `cargo test -p renderer --lib -- relay_collector:: task_queue::` |
| `ipc`：放不進的內容排進 pender、經管道過去，轉交的拉取在送的一方走了時變短、結束；轉交用的 getter 另外算、等得到；host 不收超過它要的量 | `cargo test -p ipc --test it -- relay_bytes:: getter::` |
| Linux 的 sandbox 裡的 renderer 停下再繼續照樣跑 | `cargo test -p shell --test it -- renderer_sandbox::a_renderer_stopped` |

### 上限

| 項目 | 怎麼驗證 |
| --- | --- |
| 一則的大內容合計 1 GiB：送的一方超過的是 `messageerror`，Browser 收到的當壞訊息 | `cargo test -p shell --test it -- site_per_process::a_post_past`、`cargo test -p renderer --lib -- port_bridge::`、`cargo test -p protocol --lib -- renderer::` |
| 放在訊息裡的部分有上限：64 KiB 以下的合計超過 64 MiB、物件超過 65,536 個的是 `messageerror`（port 照帶），Browser 收到的當壞訊息；一則最長的編出來在上界裡；交回的訊息一則一個，照貼來的算上限 | `cargo test -p protocol --lib -- renderer::`、`cargo test -p ipc --test it -- codec:: relay_bytes::`、`cargo test -p renderer --lib -- port_bridge::`、`cargo test -p browser -- port_router:: io_thread_validates bad_messages`、`cargo test -p shell --test it -- site_per_process::a_post_of_more_short_buffers site_per_process::a_post_for_an_origin_longer` |

### `BroadcastChannel`

| 項目 | 怎麼驗證 |
| --- | --- |
| 給別的 renderer 每個一則、帶它的 channel 清單，收的照建立的順序分給各 channel 的 thread；內容放不進 region 的照樣拉，收的一方扣住到讀齊，同一個 channel 之後的、自己送的留下的那份的釋放排在後面；和 `postMessage` 同一套上限，名字和 origin 有界 | `cargo test -p protocol --lib -- renderer:: broadcast_channel::`、`cargo test -p renderer --lib -- broadcast_channel:: relay_collector::`、`cargo test -p browser -- broadcast_channel:: bad_messages`、`cargo test -p shell --test it -- broadcast_channel::` |

### port 在路上

| 項目 | 怎麼驗證 |
| --- | --- |
| 排著的訊息只算 Browser 拿著的位元組和訊息本身（空的也算），port 排著的是空的時一則照收；送的 renderer 預排的照同樣算 | `cargo test -p protocol --lib a_message_for_a_port_in_transit`、`cargo test -p browser --lib port_router::`、`cargo test -p renderer --lib port_bridge::tests::export_` |

### `window.name`

| 項目 | 怎麼驗證 |
| --- | --- |
| 跨網站的 frame 一直改名：Browser 每個 frame 只留最新的名字等 UI thread，頁面用最後的名字找得到它 | `cargo test -p browser --lib -- name_changes:: a_name_change_routed the_io_thread_host_passes_on_a_frames`、`cargo test -p shell --test it -- site_per_process::oopif_frame_that_renames_itself` |

### Browser 的介面

| 項目 | 怎麼驗證 |
| --- | --- |
| window 的 `postMessage` 轉送之後不更新 Browser 的介面；轉送時因為壞訊息結束了分頁的 renderer 時照樣更新、sad tab 當場畫 | `cargo test -p shell --test it -- browser_view::a_window_message_leaves_the_ui_as_it_is` |

### 模型

| 項目 | 怎麼驗證 |
| --- | --- |
| 扇出：一個接收端不讀時，別的接收端和送的一方照常；拉不到的告訴接收端；送的一方被要求結束時等把手 | `python3 crates/protocol/tla/check.py --model Fanout` |
| port：經過 pipe 的訊息照送的順序、不重複、pipe 完整時不漏，router 拿著的內容放剛好一次、安靜下來時只留著還排著的 | `python3 crates/protocol/tla/check.py --model Ports` |

### K2 的情境、WPT 和效能

| 項目 | 怎麼驗證 |
| --- | --- |
| K2 的七個情境和第 0 步加的四個在 Linux 上照預期（`storage-events-near-the-quota` 是預期的頁面失敗，不在這份修） | `python3 scripts/test.py boundary broadcast-to-another-tab post-messages-at-once post-message-over-a-message port-message many-small storage-events-near-the-quota frame-renames-itself` |
| WPT 的結果不變 | `python3 scripts/test.py wpt` 跑 `webmessaging/`、`html/webappapis/structured-clone/`、`workers/`、`html/browsers/the-window-object/name-attribute.window.js`、`html/browsers/the-window-object/named-access-on-the-window-object/` |
| 放得進 region 和 lane 時的路不變慢 | `python3 scripts/bench.py ipc --cases post-message --against <開始實作前的 commit>`，`scripts/bench/ipc/ipc.py` 的 `MESSAGE_BYTES` 暫時改成 16 MiB（32 MiB 放不進 region，見下面的「量」） |

## 做過的檢查

2026-12-18，Linux x86_64（Fedora 45）。情境是 `ci` 的 build，括號裡是 Browser 長了多少（情境預設的上限 128 MiB）。

- **開始時量的**（`python3 scripts/test.py boundary`）：
  - K2 的七個情境都和當時的 `[expected]` 一樣：`broadcast-to-another-tab`（收的分頁 `QueueFull` 被結束，572 MiB）、`post-messages-at-once`（送的分頁 `QueueFull` 自己結束）、`post-message-over-a-message`、`port-message-over-a-message`（200 MiB 沒有送到）、`port-message-through-the-browser`（482 MiB）、`port-messages-queued`、`port-messages-past-the-limit`（pipe 被關掉）。
  - 加的四個情境（Chrome for Testing 152 也跑了）：

    | 情境 | machopo | Chrome |
    | --- | --- | --- |
    | `post-many-small-messages`：10,000 則 60 KiB 的 `ArrayBuffer` 給跨網站的 iframe | 通過（第一次記 70–84 MiB；第 3 步多跑幾次是 39–125 MiB） | 通過（26 MiB） |
    | `broadcast-many-small-messages`：同樣的量經 `BroadcastChannel` 給別的分頁的一個接收者 | 通過（11–19 MiB） | 通過（46 MiB） |
    | `frame-renames-itself`：跨網站的 iframe 把 60 KiB 的名字改 10,000 次 | **Browser 的記憶體**（290–340 MiB，6 次） | 通過（36 MiB） |
    | `storage-events-near-the-quota`：5,000,000 個字元的值寫 100 次，別的分頁忙 10 秒 | 另一個分頁少收到事件（125–146 MiB，7 次） | 100 個都到；**Browser 的記憶體**（429 MiB） |

  - 跟著量長不長（暫時的頁面，量完刪掉）：`window.name` 改 30,000 次 Browser 904 MiB，是 10,000 次的三倍，名字排在 Browser 裡（兩個 renderer 都停在約 100 MiB）；`storage` 寫 300 次和 100 次一樣（130–146 MiB），少的事件是 Browser 寫入的佇列滿時同一個 key 的寫入合併（`try_coalesce_in_place`，`docs/limitations.md` 已經寫了）；小訊息 30,000 則和 10,000 則一樣，收的 iframe 的 renderer 一直長（60 KiB 的字串 90,000 則到 5.6 GiB）。
  - RFC 的更正：第 6 條原本估一則 `StorageAreaChanged` 約 20 MiB、會用到 region；`BoundedString` 走 `serialize_str`，字串一定在訊息裡，舊值加新值約 10 MB。`bench.py ipc` 的 `post-message`（32 MiB）原本以為走 region：加上開頭要 64 MiB 的級距，送的一方的 region 從來放不進。
- **新的測試**：
  - `ipc`：`relay_bytes`（pender、管道、`Pended::open` 可以打開很多次）；host 沒有 region 時自己的 bytes 寫進訊息；會給 getter 的一端沒有號碼時不寫進訊息、拒絕；轉交出去的拉取在送的一方走了時變短、結束；`getter` 的超過要的量的三種。
  - `browser`：`relay_contents` 9 個（假的內容，精確控制拉取被拒和通道拒絕；鎖底下放掉內容的會被抓到）、`name_changes` 3 個和 IO thread、`WebContents` 的各一個、port router 的上限和交回（逐則交回、交回的 port 不能再出現、超過上限時關兩端）、`BroadcastChannel` 的每個 renderer 一則、`bad_messages` 的三列。
  - `renderer`：`relay_collector` 7 個和 `task_queue` 的一個端到端、`port_bridge` 的上限和降級、預排的算法、`BroadcastChannel` 的分送和上限。
  - `protocol`：合計和個數的上限、最壞情況的長度（`TransferableMessage` 和 `CloneableMessage` 的上界）、`queued_len` 和 `port_queue_takes`。
  - `shell`：`site_per_process` 的 6 × 60 MiB 照順序、超過 1 GiB、彈出視窗送完就關、停住接收端時送的一方等拉完（關掉、換網站兩種）、送的一方當掉、1,024 和 1,025 個短的 buffer、太長的 targetOrigin、跨網站的 frame 改名 4,001 次；`broadcast_channel` 的別的分頁的 renderer 裡主 thread 3 個、worker 1 個同名的 channel；`browser_view` 的轉送不更新介面；`renderer_sandbox` 的 `restart_syscall` probe。停住接收端和當掉的三個各連跑 10 次，`relay_contents::`、`relay_collector::` 各連跑 300 次，沒有失敗。
- **模型**（TLC 1.7.4）：
  - `crates/protocol/tla/Fanout.tla`（新）：一個送的一方送 5 則給兩個接收端，送的一方的通道同時拉 3 個、每一對 2 個；R2 卡住或不卡住；送的一方可能被要求結束、等把手或等不到就走。R2 不卡住 830,250 個狀態、卡住 73,868 個，8 個不變式都成立；8 個 mutation 都找到反例。沒有「一個內容好幾個接收者拉」（`BroadcastChannel` 的），寫在模型的「Left out」。
  - `Ports.tla` 延伸：經過 P、S 的每則訊息有身分和 router 要放一次的內容；新的三個不變式 `ContentsLeaveOnce`、`NothingHeldWhenQuiescent`、`InOrderOnce`，5 個新的 mutation 都找到反例。內容的種類不分（router 不看是哪一種，上限在模型外）。`check.py` 去掉常數和大小合起來完全一樣的重複 check：全部模型 118 個照預期，`Ports` 不改的那幾個最多 272,492 個狀態、3.4 秒。
  - `ipc` 的 `Getter.tla` 加 `NoPastAsked` 和拿掉長度檢查的 mutation（`no_len_check`），TLC 找得到反例。
- **mutation test**（三份 spec，120 個）：119 個抓到。
  - 第 1 步 38 個（`ipc` 8、`protocol` 2、`renderer` 12、`browser` 15、`shell` 1）：全部抓到。第一輪漏掉兩個，補了測試之後抓到：「放掉 getter 時不叫醒等的人」（測試在等的一方開始等之前就放掉了，改成先給它 100 ms）；「放回去時送的一方已經走了，照樣留著」（補 `a_content_whose_sender_goes_as_it_is_opened_comes_as_none`）。
  - 第 2 步 80 個（`window.name` 8、放在訊息裡的上限 26、`BroadcastChannel` 22、port 在路上 24）：79 個抓到。沒抓到的一個是把 renderer 那一端當成不給 getter：要先給出 2^32 個 getter 才走得到，記在 `docs/test-gaps.md` 的「只靠審查」。第一輪另一個也沒抓到（把 host 當成會給 getter 的），補了 `relay_bytes::bytes_of_its_own_the_host_has_no_region_free_for_go_in_the_message`。改型別和 `cargo fmt` 之後 `from` 改指新位置的都重跑、抓到。沒有做 mutant 的：太長的 `BroadcastChannel` 名字和 origin 不註冊（碰不到：`dom_api` 先擋了名字，URL 有界）；`submitter` 呼叫 `send_or_degrade` 的那一處只靠審查（`docs/test-gaps.md` 的 getter 用完那一列）。
  - 第 3 步 2 個（每則 window 訊息都更新介面、壞訊息結束分頁時也不更新）：都抓到。
- **找到的**：
  - host 沒有把一次拉取的 `PipeData` 限制在它要的量（之前就有的錯，`endpoint` fuzz 的新種子跑出來的）：`Piped` 記著還剩多少，超過的是 `PipeOverrun`。
  - 送出管道之後 Browser 就放掉 `Pended`，送的一方的轉交用 getter 跟著放掉、以為等完了就結束（寫模型時發現）：管道拿著內容的一份，讀完或被放掉時才放，最後一份在 network service 的 runtime 上放（放 getter 要送訊息，可能在通道的鎖底下）。
  - 收的一方「同一個目的地」要加上被扣住的訊息帶著的 port：不然給它們的 `PortMessage`、`PortLane` 先到時找不到 port。
  - 停住再繼續的 renderer 被 Linux 的 sandbox 結束（之前就有）：`restart_syscall` 不在 seccomp 的清單裡。2026-12-18 使用者決定現在修：renderer 的清單放行它（Chromium 的 `IsKernelInternalApi`、Firefox 的 `SandboxPolicyCommon` 都放行）。
  - 測試的 `Harness` 收著每一則交給 automation 觀察者的訊息，裡面有內容的一份，送的一方的 getter 到測試結束才放：改成只留測試看的 `DidFinishLoad`。
  - Browser 的 IO thread 的檢查移到 blob 之前時，偽造 blob token 的原因從 `InvalidBlobRequest` 變成 `InvalidPortMessage`：改成先看 token，原因不變。
  - 送的 renderer 不看 `RouteMessageEvent` 送的結果，超過一則 128 MiB 的被 `ipc` 拒絕時安靜地不見：放在訊息裡的上限之後送得出去，被拒絕的改送降級的那則（`send_or_degrade`）。
  - 情境頁面的 `answers` 只數回覆的則數，回覆 `messageerror` 的也算：加了 `want`，每則回覆都要等於它；暫時把 `port-messages-past-the-limit` 的 `want` 改成 17 時失敗，寫出 `got 16`。
  - `docs/limitations.md` 的 `postMessage` 那一條裡 resizable `ArrayBuffer` 的 `maxByteLength` 還寫 64 MiB（改上限時漏了）；`crates/shell/README.md` 的 renderer 結束時只寫了「Browser 等它 2 秒」（machopo 結束時的；關掉分頁時是 5 秒），分開寫；`dom_js` 的一個測試還照 64 MiB 的上限寫：都改了。
  - `frames['last']` 找不到別的 process 的子 frame（之前就有，`docs/limitations.md` 已經寫了）。
- **很多則小訊息**（第 15 條）：
  - 第 3 步重量 `post-many-small-messages`，每個 commit 各 build 一次：

    | commit | 超過上限 | Browser 長了 |
    | --- | --- | --- |
    | `280a1c06`（實作前） | 0 / 16 | 39–125 MiB |
    | `ef25d426`（第 0、1 步） | 6 / 16 | 50–167 MiB |
    | `776d7762`（2a–2c） | 8 / 16 | 47–209 MiB |
    | `ec150874`（2d–2f） | 8 / 21 | 37–203 MiB |
    | 不更新介面之後 | 0 / 15 | 8–45 MiB |

  - 暫時加計數：Browser 長的幾乎都是 IO thread 交給 UI thread、還沒轉送的 window 訊息（1,726 則對 113 MiB、2,728 則對 180 MiB），給收的 renderer 的通道最多 45 MiB、多半是 0。UI thread 每則約 30 µs，其中 `route_message_event` 9 µs（送出去的編碼、複製、寫入 7 µs），`sync_ui` 1 µs（`UiState` 20,038 次裡 20,033 次沒變），`update` 17 µs，其中 `chrome.tree.paint()` 16 µs，10,019 次裡介面變了 5 次：`ViewTree` 的 `check_recordings` 在開著 debug assertions 的 build（`ci` profile）每次 `paint` 把每個 view 重錄、比對。兩個版本加上同樣的計數之後每則的時間一樣（28–33 µs，10 次裡 4 次和 1 次超過），找不到第 1 步讓哪一段變慢：差別是落在臨界點的兩邊。
  - `perf`（只有平面的 profile：`perf_event_paranoid` 是 2）：訊息到的那 0.33 秒裡 UI thread 幾乎一直在跑，排文字 34%、編碼和複製 21%、配置 13%、display list 5%。
  - 暫時改了量（各 13 次）：轉送之後不更新介面 7–24 MiB；關掉交叉檢查（release 的情況）7–48 MiB。三家的做法由一個 agent 讀上游的原始碼。
- **不穩定的測試**：`browser` 的 `dom_storage::a_pages_local_storage_lasts_in_the_profiles_folder`（`InUse`、pid 是測試自己）在幾次整合測試裡失敗（8 次裡 2 次、5 次裡 2 次、2 次裡 1 次），`cookies::a_profiles_cookies_are_encrypted_on_disk_and_fail_closed` 和它同一次失敗過一次，單獨跑都過：和 `docs/test-gaps.md` 已有的那一列同一個原因（這份沒有碰 profile 的資料夾），補了次數。`workers/baseurl/alpha/xhr-in-moduleworker.html` 是記著的 known intermittent。
- **WPT**：第 1 步 `webmessaging/`、`html/webappapis/`、`workers/` 699 個測試、4,982 項，除了兩項都照預期：`structured-clone.any.html` 和它的 worker 版的「A subclass instance will be received as its closest transferable superclass」意外通過（預期的 `PRECONDITION_FAILED` 是 transfer stream 做好之前寫的，之後在 `main` 上就過期了），拿掉預期。第 2 步 `webmessaging/`、`html/webappapis/structured-clone/`、`workers/`、`name-attribute.window.js`、`named-access-on-the-window-object/` 496 個測試、2,169 項，略過 31 個，沒有不符的。第 3 步 `webmessaging/` 136 個測試、245 項，略過 7 個，沒有不符的。
- **量**（`bench.py ipc`，perf build，`--against 280a1c06`，輪流跑 3 次，中位數和 95% 區間）：
  - `post-message`（32 MiB，兩版都放不進 region）：2,207（2,177–2,238）對 1,580（1,546–1,600）MiB/s，時間是 0.72 倍：之前整則放進訊息，現在留在送的一方、Browser 邊拉邊交出。
  - region 的路：`MESSAGE_BYTES` 暫時改成 16 MiB（印出來看，計時的 10 則都走 region）：2,270（2,192–2,353）對 2,319（2,222–2,388）MiB/s，時間 1.02 倍，區間重疊。之後第 2 步只多了上限的檢查，沒有重量。
  - 強制走拉取的路（80 MiB）和 Chrome for Testing 152.0.7977.82 比：machopo 2,279–2,343 MiB/s、Chrome 277–284 MiB/s。
- **K2 的情境**（做完時）：K2 的七個都通過（Browser 長 4–7 MiB，拿掉 `[expected]`，連同 `post-messages-at-once` 和 `broadcast-to-another-tab` 的 `[expected.mac]`，macOS 沒有驗證）；`frame-renames-itself` 通過（6–11 MiB，暫時改成 30,000 次 12 MiB）；`post-many-small-messages` 14 MiB、`broadcast-many-small-messages` 21 MiB、`port-messages-to-a-busy-frame` 54 MiB、`port-messages-unread` 55 MiB；`storage-events-near-the-quota` 是預期的頁面失敗（152 MiB）。
- **量測工具的測試**（`render_process_host` 結束 renderer 的路改了）：`blink_perf_test.py` 46 個（1 個跳過）、`census_test.py` 5 個通過；`raster_test.py` 的兩個和 `speedometer_test.py` 的一個失敗，是 RFC 0205、0211、0222 在 `main` 上記的同樣三個。
- **`ipc` 和 `browser` 的本機檢查**：
  - `ipc` 的 fuzz 四個 target 各 5 分鐘，兩次（第 1、2 步做完時），沒有失敗（第 2 步的：`endpoint` 1,614,318 次、`frame` 14,153,816 次、`pipe` 542,107 次、`region` 697,488 次）。
  - Miri：lib 的 `core::`、`data_pipe::`（77 個）、endpoint 的那組（64 個，第 2 步 67 個）、`relay_bytes::`（10 個）通過。
  - `test.py ipc models`（loom 3、shuttle 2）、`test.py ipc tla` 通過；`ipc` 的 core 沒改，Verus 不用跑。
  - `browser` 的 fuzz：`renderer_message` 152,582 次、`compromised_renderer` 55,888 次（各 5 分鐘），第 2 步 303,257 次、112,041 次（各 10 分鐘），沒有失敗。
- **收尾時核對文件**：一個唯讀的 agent 對照程式碼讀了這份改過的文件和註解，找到 9 處和程式不一致（多是放不進 region 時「放在訊息裡」的舊說法、port 單獨一則照收時每個 renderer 的 256 MiB 照算、`BroadcastChannel` 沒寫進兩處註解、renderer 結束時兩種等待），都改了；`crates/protocol/README.md` 的手寫 `MaxWireLen` 只列了 Viz 的 frame，補上訊息的兩個型別。
- **跑過的檢查**（每一步做完時）：`cargo test --workspace`（第 1 步 8,159 個、第 2 步 8,185 個、第 3 步 8,186 個通過，2 個略過）、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的 `unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`、`tla`。rebase 到 RFC 0232、0233 之後的 `main`（`af7bfbbb`）重跑：`cargo test --workspace`（8,259 個通過、2 個略過）、`cargo fmt --check`、clippy 和 `sanity.py` 的八項都通過；驗收的 14 個情境照預期，`post-many-small-messages` 另外 9 次都通過（7–12 MiB）。
