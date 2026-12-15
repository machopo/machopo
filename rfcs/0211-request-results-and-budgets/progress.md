# RFC 0211 的進度：請求的結果和預算

- 開始日期：2026-12-14
- 完成日期：2026-12-15
- 驗證平台：Linux（Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB），Rust 1.99.0；macOS 和 Windows 沒有跑（Windows 的結束碼的對應是單元測試，各平台都跑）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 送的結果：`SendError { Gone, Refused }`，讀送的結果的地方逐一決定 | ✅ | 2026-12-14 |
| 2a 請求的型別（`Responder`、`RequestFailed`、`RequestIds`）、同步呼叫的表（`SyncReplies`）、TLA+ 模型和 `test.py tla`、renderer 的同步呼叫 | ✅ | 2026-12-14 |
| 2b1 renderer 的一個編號、`RequestFailed` 找到等它的表、載入和導覽 | ✅ | 2026-12-14 |
| 2b2 blob、`WebSocket`、`SharedWorker` 的連線、`<select>` 的選單 | ✅ | 2026-12-14 |
| 2b3 IndexedDB：引擎拿著回答的一方，transaction 的 key 是 (client, transaction) | ✅ | 2026-12-14 |
| 2c1 Browser 的編號、`RendererHostMsg::RequestFailed`、`RendererGone` 送給每一個分頁；commit、traversal、port、shared worker 的啟動、`versionchange` | ✅ | 2026-12-14 |
| 2c2 visual state、idle frame、`HitTestAt`、貼上、WebDriver、CDP、automation 的命令的回答 | ✅ | 2026-12-14 |
| 3a 佇列滿：Browser 記成沒有回應，renderer 以結束碼 7 結束 | ✅ | 2026-12-14 |
| 3b 焦點交接不扣住輸入，`AdvanceFocus` 有結果 | ✅ | 2026-12-15 |
| 3c 期限和「沒有回應」、`BeginFrame` 不再重送、關分頁不等 renderer | ✅ | 2026-12-15 |
| 4 預算表：`base::budget`、每個 renderer 的 `bodies` 和 `blobs`、`Machopo.getRendererBudgets`、壓力測試讀帳 | ✅ | 2026-12-15 |

## 驗收

mutation test 的結果在下面「做過的檢查」各段；spec 已刪，要看的話在 git 的歷史裡。

### 送的結果

| 項目 | 怎麼驗證 |
| --- | --- |
| 帶管道的訊息在開管道時發現通道已經結束時回 `Gone`，不是 `Refused` | `cargo test -p ipc --test it -- endpoint::a_message_that_isnt_sent_ends_the_pipes_it_had` |
| 送的函式照實回報 `Refused`（這一則送不出去）和 `Gone`（對方不在）；同一個 process 的 Browser 不在了只回 `Gone` | `cargo test -p protocol --lib -- control_channel::` |
| compositor 送不出去的 frame 不算畫了：`BeginFrame` 回 `DidNotProduceFrame`，swap promise 收到「沒畫」，輸入照舊對著上一個畫出來的文件 | `cargo test -p compositor --lib -- a_frame_viz_cant_be_sent_answers_with_no_frame_and_isnt_drawn a_frame_viz_doesnt_get_is_told_as_not_submitted` |

### 請求的型別、編號和模型

| 項目 | 怎麼驗證 |
| --- | --- |
| `Responder` 回答一次，帶著請求的編號和路由；回答之前的部分先送；回答或部分被拒時送 `RequestFailed { ReplyRefused }`，沒回答就被丟掉時送 `Dropped`；`forget` 和對方不在時什麼都不送 | `cargo test -p protocol --lib -- request::` |
| 同步呼叫的表只收登記了、還在等的呼叫的回答；送不出去當場失敗；`RequestFailed` 和回答一樣叫醒等的 thread；放棄和 thread 結束時清掉；沒有呼叫要的失敗交給 main thread，worker 的交給它的 thread | `cargo test -p base --lib -- sequence_manager`；`cargo test -p renderer --lib -- task_queue::` |
| 一個方向一個編號：renderer 一個（main thread、worker、blob、`WebSocket`、IndexedDB 的 engine 都取它），Browser 每個 renderer 一個；同一個編號不登記兩次（debug build 的斷言） | `cargo test -p protocol --lib -- request_numbers_differ_from_1`；`cargo test -p renderer --lib -- sockets_and_reads_are_numbered_by_one_count the_engines_sockets_are_numbered_with_the_renderers_requests a_number_sent_twice_is_a_bug` |
| 模型：每個請求恰好一個結果、拿到的是自己的回答、不等不會來的回答、表裡只有在等的、結束時表是空的、部分不結束請求；兩個方向、好幾張表；拿掉每一部分各自找到列好的反例 | `python3 scripts/test.py tla --crate protocol`；模型開頭記的程式的指紋：`python3 scripts/sanity.py tla` |
| `@boundary` 標了 `(sync)` 的回答和 `RendererHostMsg::sync_request_id` 的清單一致 | `python3 scripts/sanity.py boundary`；`python3 scripts/sanity_boundary_test.py` |
| 成功的路上送的訊息、經過的 thread 和同步呼叫的數目不變 | `cargo test -p shell --test it -- hot_paths` |

### renderer 等 Browser 的請求

| 項目 | 怎麼驗證 |
| --- | --- |
| 同步呼叫失敗時：字型當成沒有，`document.cookie` 是 `""`、`cookieEnabled` 是 `false`，storage 是 `SecurityError`（下次用時再問），`window.open` 是 `null`（當成被擋下的彈出視窗），同步 XHR 是 `NetworkError`（送出去了的告訴 Browser 取消） | `cargo test -p renderer --lib -- a_font_call_that_fails_is_no_font a_cookie_call_that_fails_is_no_cookie a_storage_area_that_fails_to_open_is_none a_sync_xhr_whose_call_fails_is_a_network_error` |
| Browser 回答同步呼叫：壞的字型問題丟掉 `Responder`；storage 的回答沒送到時那一份不算 renderer 有的；新視窗的回答沒送到時告訴 embedder | `cargo test -p browser --lib -- the_io_thread_refuses_font_questions_of_nothing_it_gave`；`cargo test -p browser --test it -- dom_storage::an_area_whose_answer_didnt_get_there_isnt_the_renderers window_open::a_window_whose_opener_went_is_told_unanswered` |
| 載入：轉址和 head 是部分，回答一次；renderer 取消和 client 不在時 forget；`net` 沒回答就放掉時 renderer 收到失敗；送部分時被取消的不再送 | `cargo test -p browser --lib -- a_loads_parts_go_before_its_answer_once a_load_let_go_of_unanswered_tells_the_renderer_it_failed a_part_of_a_load_cancelled_as_it_goes_is_the_last` |
| 導覽：commit 了的不回失敗，丟掉的回 `NavigationDropped`，沒回答就放掉的（發起者換出去、frame 不在）回失敗；子 frame 的導覽被放掉時父文件的 `load` 不再等它 | `cargo test -p browser --lib -- a_renderers_navigation_is_answered_once a_navigation_let_go_of_unbegun_is_told_it_failed`；`cargo test -p browser --test it -- navigation::a_child_frames_navigation_let_go_of_unanswered_goes_nowhere` |
| renderer 收到失敗或送不出去時照那一種結束：串流的是帶錯誤的結束，其他載入是回應的錯誤，導覽是 `NavigationDropped`，`EventSource` 是網路錯誤，`WebSocket` 是 `error` 和 `close`（1006），`SharedWorker` 是 `error`，選單是取消；worker 的照它那一種，同步的是 `NetworkError` | `cargo test -p renderer --lib -- render_thread:: worker_thread:: loader:: blob:: websocket:: eventsource::` |
| blob 的讀：壞的讀和 web tests 以外的測試用 blob 回 `Dropped`，worker 的不排給 main thread | `cargo test -p browser --lib -- blob_registry_register_read_stale_worker_bad_message_and_disconnect blob_test_fixture_rejected_outside_web_tests_and_nav_post_resolved_before_drop` |
| `WebSocket`：`net` 在連上之後被 abort 或放掉時告訴給事件的一方；Browser 的事件是 `Open` 的部分、`Closed` 是回答，被 abort 的 forget | `cargo test -p net --lib -- ws_aborted_after_open_tells_its_sink`；`cargo test -p browser --lib -- a_sockets_events_answer_its_open` |
| `SharedWorker` 的連線：port 交給 client 之後回 `SharedWorkerConnected`，worker 在連上之前結束時也回；client 的文件不在時失敗，local root 或 renderer 不在時不說 | `cargo test -p browser --lib -- shared_worker::` |
| `<select>` 的選單照編號回答；同一個 local root 再開一個時前一個 forget，別的 local root 的讓位時回取消 | `cargo test -p browser --lib -- a_dropdown_is_answered_by_its_number a_dropdown_gives_way_to_another_roots`；`cargo test -p renderer --lib -- a_dropdown_closes_by_its_own_answer` |
| IndexedDB 的引擎：每個回答交出它的請求的那一個；client 不在時 forget，引擎被丟掉時丟掉；兩個 client 的 transaction 同號不相撞；沒有人等的 backfill forget | `cargo test -p indexed_db --test it -- replies::` |
| IndexedDB 在 Browser：context 關掉時它拿著的失敗，client 不在的不失敗，編號 0 的不失敗；暫存的寫入在 transaction 中止和 client 不在時不失敗、partition 關掉時失敗 | `cargo test -p browser --lib -- indexed_db::` |
| IndexedDB 在頁面：`databases()`、`open`、`deleteDatabase` 失敗是 `UnknownError`，失敗的操作觸發 `error`，失敗的 transaction 中止；送不出去時請求自己失敗，transaction 自己的步驟先叫 Browser 中止 transaction | `cargo test -p dom_js --test it -- indexed_db_failures::`；`cargo test -p renderer --lib -- an_indexed_db_request_not_sent indexed_db_requests_are_the_renderers_and_fail_in_the_engines_table` |
| 兩個網站同時用 IndexedDB 時 transaction 不相撞 | `python3 scripts/test.py boundary indexeddb-transactions-in-two-sites` |

### Browser 等 renderer 的請求

| 項目 | 怎麼驗證 |
| --- | --- |
| IO thread 照 `owner` 交出 renderer 回的失敗（port router、IndexedDB、UI）；放掉的 host 只聽到一次不在 | `cargo test -p browser --lib -- the_io_thread_keeps_the_failures_of_its_own_requests the_io_thread_gives_indexed_db_its_failures a_renderer_let_go_of_is_heard_gone_once` |
| commit 失敗時退回（speculative 的丟掉，在 frame 目前的 host 的停止，發起的 renderer 收到 `NavigationDropped`）；同文件的 traversal 失敗時載入它的 entry；發起的 renderer 不在時導覽不再等 | `cargo test -p browser --test it -- request_results::`；`cargo test -p browser --lib -- a_navigation_begun_by_a_renderer_that_went_waits_no_more` |
| port 交接的請求失敗時關掉等著的那一端（holder 和 writer） | `cargo test -p browser --lib -- a_request_a_renderer_fails_closes_the_pipe_it_held_up` |
| shared worker 的啟動失敗時 worker 失敗（兩個 renderer 同號時是失敗的那一個的）；renderer 回答一次 | `cargo test -p browser --lib -- a_start_the_renderer_fails_fails_the_worker`；`cargo test -p renderer --lib -- a_shared_workers_start_is_answered_once` |
| `versionchange` 由 ack 回答，失敗時關掉那個連線 | `cargo test -p browser --lib -- a_versionchange_the_renderer_fails_closes_its_connection`；`cargo test -p dom_js --test it -- indexed_db_failures::a_versionchange_is_answered_with_its_ack`；`cargo test -p renderer --lib -- a_versionchange_comes_with_its_answer` |
| renderer 沒有那個 local root 時 Browser 的請求（commit、visual state、idle frame、WebDriver、`HitTestAt`、貼上、`AdvanceFocus`）回失敗；導覽的時間窗的結束不看 local root | `cargo test -p renderer --lib -- a_commit_of_no_local_root_here_fails the_browsers_requests_of_no_local_root_here_fail a_navigations_window_ends_with_its_task_whatever_asked` |
| visual state 和 idle frame：main frame 的失敗告訴呼叫者，別的 local root 的當成回答，換 renderer 時再要一次；WebDriver 的失敗照原因交出，換 renderer 時交回，當掉的分頁的指令等下一個 renderer；`HitTestAt` 失敗時送給被問的 local root；貼上的失敗當成 ack；沒有 session 的 CDP 命令不送 | `cargo test -p browser --lib -- a_visual_state_the_renderer_lets_go an_idle_frame_the_renderer_lets_go webdriver_commands_the_renderer_wont_answer input_requests_the_renderer_lets_go an_ask_unanswered_goes_to_the_frame_asked a_devtools_command_of_no_session_is_not_sent` |
| automation 的命令回答一次：沒回答就被丟掉時回錯誤，detach、斷線時不回；截圖的 visual state 失敗時回錯誤；WebDriver 的失敗照原因回答 | `cargo test -p shell --lib -- a_commands_reply_answers_it_once a_command_the_renderer_doesnt_answer_fails_so`；`cargo test -p shell --test it -- windowless::` |

### 佇列滿

| 項目 | 怎麼驗證 |
| --- | --- |
| Browser 給 renderer 的佇列滿時當場 kill，記成沒有回應（`queue_full`），不是壞訊息；已經在結束的不改寫 | `cargo test -p browser --test it -- renderer_process::a_process_that_doesnt_read_is_ended_as_not_responding`（Unix）；`cargo test -p browser --lib -- a_renderer_gone_for_its_queue_keeps_why_unless_it_was_already_ending` |
| renderer 自己的佇列滿時三個平台都以結束碼 7 當場結束；對方不在和壞訊息在 Unix 上以 0，自己關的不結束 | `cargo test -p renderer --lib -- the_process_ends_at_once_as_its_channel_says` |
| `Target.targetCrashed` 只在佇列滿時帶 `queueFull: true`：Browser 結束的是 `killed`，renderer 以 7 結束的是 `abnormal`（Windows 上也是） | `cargo test -p shell --lib -- a_renderer_ended_for_a_queue_past_its_limit_says_so a_windows_exit_code_is_told_as_chromium_does`；`cargo test -p protocol --test it -- automation` |
| 壓力測試的標籤：`killed:QueueFull`、`abnormal:QueueFull` | `python3 scripts/boundary/boundary_test.py`；`python3 scripts/test.py boundary`（`images-at-once`、`broadcast-to-another-tab`、`port-messages-queued`、`post-messages-at-once`、`canvases-every-frame`） |

### 焦點交接

| 項目 | 怎麼驗證 |
| --- | --- |
| Browser 不扣住輸入：Tab 的 ack 當場送出，之後的鍵盤照當時的 focused frame 送 | `cargo test -p browser --lib -- input_router::` |
| 新的 Tab 取代進行中的交接，舊的回答不算；目標失敗、送不出去、local root 不在了時從那個 iframe 後面接著走；hop 的上限照舊 | `cargo test -p browser --lib -- a_focus_traversal_is_replaced_and_goes_past_a_target_that_fails`；`cargo test -p browser --test it -- site_per_process::oopif_tab_security_hop_limit_and_crashed_skip` |
| renderer 走到別的 process 的 iframe 前先 blur（blur 的 listener 拿掉 iframe 時重新找下一個）；從子 frame 的 local root 走出去時清掉焦點，main frame 的留著 | `cargo test -p dom_api --test it -- focus::` |
| `Machopo.waitForInputHandled` 等輸入和交接都結束，`Input.dispatchKeyEvent` 不等交接；從網址列按 Tab 穿過空的別的 process 的 iframe 還是同一次 | `cargo test -p shell --test it -- automation_pipe::only_waiting_for_input_handled_waits_for_a_tab_into_another_process site_per_process::tab_from_the_omnibox_through_an_empty_oopif_stays_in_the_page` |
| 視窗裡的焦點和 Tab | `python3 scripts/test.py scenarios oopif-focus-and-tab focus-ring link-tabs` |

### 期限、沒有回應、`BeginFrame`、關分頁

| 項目 | 怎麼驗證 |
| --- | --- |
| 輸入 15 秒沒有 ack、commit 30 秒沒有回答時記成沒有回應（到期的那一刻算），回答到了恢復；停在斷點時不算，繼續之後從那時算；關掉的分頁放掉它記的；送不出去的輸入當場當成沒有處理的 ack | `cargo test -p browser --lib -- a_renderer_that_doesnt_ack_input_doesnt_respond_till_it_does a_renderer_that_doesnt_commit_doesnt_respond_till_it_answers hang_monitor:: an_event_not_sent_is_settled_at_once_and_a_wait_restarts_at_each_ack` |
| automation 收到 `Machopo.targetUnresponsive`（`input`、`commit`）和 `targetResponsive`；`--hang-timeout` 只在 `--remote-debugging-pipe --headless` 時能用 | `cargo test -p shell --test it -- automation_pipe::a_tab_whose_renderer_doesnt_answer_is_told_of`；`cargo test -p shell --bin machopo`；`cargo test -p protocol --test it -- automation` |
| Viz 不再重送 `BeginFrame`：沒回答的 sink 各記一次 warn，只擋住自己 | `cargo test -p viz --lib -- a_client_that_doesnt_answer_is_told_of_once_and_holds_up_only_itself` |
| 關分頁不等 renderer：其他分頁當場聽到它不在；script 一直跑的 renderer 被打斷；被留下的 thread 算沒有結束 | `cargo test -p shell --test it -- automation_pipe::closing_a_tab_doesnt_wait_for_its_renderer`；`cargo test -p browser --test it -- navigation::a_closed_tabs_renderer_whose_script_runs_on_is_stopped`；`cargo test -p browser --lib -- shutdown_leaves_a_renderer_thread_that_doesnt_end` |
| 視窗的 loop 照期限醒來，輸入和導覽照舊 | `python3 scripts/test.py scenarios --window demo-busy demo-input frame-input gpu-crash link-tabs mouse navigation oopif-focus-and-tab oopif-frame oopif-frame-below sad-tab` |

### 預算表

| 項目 | 怎麼驗證 |
| --- | --- |
| `Budget`：超過上限或溢位時不記、不動帳；`Charge` 丟掉時還，`grow` 加；對著模型窮舉短的序列；8 條 thread 同時記帳不超過上限、最後歸 0 | `cargo test -p base --lib -- budget::` |
| `net` 收齊的 body 每一塊記帳，超過一則訊息（照解壓之後的大小）或預算時以 `ERR_INSUFFICIENT_RESOURCES` 失敗，帳記到交出結果之後；`blob:` 的讀開始之前照長度一次記滿，放不下時當場失敗 | `cargo test -p net --test it -- whole_bodies::` |
| blob：renderer 登記的、整份送進訊息的、`BroadcastChannel` 的記在建立它的 renderer 身上，沒有人拿著時還；partition 的合計或那個 renderer 的份額放不下時是壞掉的 blob | `cargo test -p blob_storage --test it -- a_renderers_blobs_are_charged_to_it_until_no_one_has_them`；`cargo test -p browser --lib -- what_a_renderer_has_kept_is_charged_to_it broadcast_channel::` |
| 記在誰身上：子資源、同步 XHR、dedicated worker 的 script 記在那個 renderer；SharedWorker 的 script 記在要它的 client 的 renderer；worker 的 renderer 在表上 | `cargo test -p browser --lib -- what_a_renderer_has_kept_is_charged_to_it a_workers_script_is_charged_to_the_client_that_asked` |
| 結束的 renderer 還有東西記著時照樣列出、標 `ended`，沒有人拿著時從表上拿掉 | `cargo test -p browser --lib -- an_ended_renderers_budgets_are_read_while_something_holds_them` |
| `Machopo.getRendererBudgets` 回每個 renderer 每一項現在、最高的量和上限 | `cargo test -p shell --test it -- automation_pipe::what_each_renderer_has_kept_is_read`；`cargo test -p protocol --test it -- automation` |
| 壓力測試結束時讀帳：超過上限是 `budget:<項目>:over`，關掉分頁 5 秒之後還沒還清是 `budget:<項目>:held` | `python3 scripts/boundary/boundary_test.py`；`python3 scripts/test.py boundary` |

### 頁面看到的和吞吐量

| 項目 | 怎麼驗證 |
| --- | --- |
| 放不進一則訊息的內容有結果：`<img>`、`<script>` 觸發 `error`，上傳（頁面和 worker）是 `TypeError`，同步 XHR（main thread 和 worker）是 `NetworkError`，`blob:` 的 `fetch()` 不開始讀；都在幾秒內結束 | `python3 scripts/test.py boundary`（`image-`、`script-`、`upload-`、`sync-xhr-`、`worker-sync-xhr-`、`blob-fetch-over-a-message`） |
| 吞吐量和來回的時間不變 | `python3 scripts/bench.py ipc --against 425b131c`（下面「`bench.py ipc`」） |

## 做過的檢查（2026-12-14 到 2026-12-15，Fedora 45）

### 第 1 段：送的結果

- **讀送的結果的地方**：暫時把四個 sender 的 `send` 換成不是 `Result`、每個方法都標 `#[deprecated]` 的型別，`cargo check --workspace --all-targets --keep-going` 列出 58 處（`let _` 照樣編得過，不列），46 處在測試裡；正式程式 12 處逐一決定（Browser 的包裝 5、compositor 1、字型 thread 1、renderer 5）。找到的兩個：被拒的 frame 讓 Viz 一直等那個 `BeginFrame` 的回答，那個頁面再也拿不到 `BeginFrame`；字型 thread 被拒的 `FontFiles` 讓 renderer 永遠等。
- **mutation test**：14 條（`ipc` 2、`protocol` 4、compositor 5、renderer 1、字型 thread 2），都抓到。Browser 的包裝和 renderer 的 4 個通知只改了 log 的內容，沒有測試。
- `sanity.py boundary` 擋下 compositor 測試裡寫了 Browser 那一側的 `VizMsg`，改成只看有沒有送到。

### 第 2 段：請求和回答

- **找到的**（換成請求的型別時）：
  - 同步呼叫的回答不論有沒有人等都放進表裡，放棄之後晚到的回答一直留到 thread 結束。
  - Browser 丟掉的導覽有幾條路什麼都不說（發起者換出去、frame 不在、`InitiatedElsewhere` 沒有人接），子 frame 的父文件的 `load` 一直等。
  - 導覽的時間窗的結束原本屬於發起的 local root：那個 local root 在時間窗的 task 跑之前就不在時（iframe 導覽最上層之後，Browser 拿掉它的 local root 的訊息先到），結束不會送，被導覽的 frame 扣到那個 renderer 不在為止。
  - 叫 writer 停的 `PortLane` 沒回答時交回的訊息永遠等；`unload()`、`abandon()` 放掉的 host 不再轉它的訊息，等它的一方聽不到它不在。
  - 被拒的 `OpenSuccess` 讓 Browser 留著一個沒有人會關的連線；回答沒送到的 storage area 讓 renderer 之後只拿到空的一份。
  - 兩個 renderer（或同一個 renderer 的兩個 worker）的 IndexedDB transaction 同號時相撞（`docs/limitations.md` 原本的一條，拿掉了）。
  - headless 換 renderer 時一直等 visual state 和 idle frame；分頁當掉時的 WebDriver 指令送給已經不在的 renderer。
- **mutation test**：2a 26 條、2b1 22 條、2b2 45 條、2b3 36 條、2c1 28 條、2c2 34 條，都抓到（等的 mutant 卡住超過 600 秒的算抓到）。第一次沒抓到、補了測試的：
  - 測試的 `Way` 只記送成功的，看不到「對已經不在的一方也報失敗」多試的那一次，改成也數試了幾次。
  - 測試照著 `send_load_part` 的步驟自己做了一遍，沒有走到那段程式；把「放回去或 forget」抽成 `give_back`。
  - worker 的 blob 的讀、main thread 的 `WebSocket` 的編號：照「改了什麼」逐處列出路由和接線另外跑時沒抓到，補了測試。
  - IO thread 交給 IndexedDB 的失敗：補了經過 IO thread 打開資料庫、失敗讓等著的 `open` 往下走的測試。shared worker 的啟動不比 renderer：每個 renderer 從 1 數起，補了兩個網站的 worker 同號的測試。`EveryTab` 只交給有 frame 的分頁：改跑 opener 導覽跨網站的 popup 的測試。
  - `RendererLauncher::Detached` 的分頁裡 renderer 的編號也從 1 開始、和呼叫者的一樣，看不出用錯了編號，測試改用 101 開始的；session detach 的測試把前面的錯誤也讀掉了，改成一次讀完。
- **等價、不在 spec 裡的**：`SharedWorker` 的回答照 client 的 local root 路由（renderer 處理它們都不看 local root）；renderer 不在時結束每一個時間窗（`cancellation_windows_ended` 用 (renderer, 編號) 再找一次）；`forget_client` 對已經拿掉的事件的回答 forget（防禦）；Browser 的 `ReadyOutcome::AbortTx` 的 forget（只有編號 0 的 `PopulateIndex` 走得到）。
- **留著、頁面看不到的**：main frame 的 commit 中途失敗（換 renderer 失敗、renderer 的鎖不對）時原本的 renderer 那一筆等著的導覽留著，後兩種會結束那個 renderer；`shell` 的 headless（測試用的整條 pipeline）不接 `InitiatedElsewhere`，那些導覽等到分頁關掉時才回 `Dropped`。只靠審查的寫在 `docs/test-gaps.md`。
- **模型**（`python3 scripts/test.py tla --crate protocol`，42 列都照預期）：沒有拿掉東西的成立，同步的 `Calls` 2 時 878 個 distinct state、3 時 28,369 個，非同步的 `Calls` 2 時 1,658 個；十三種拿掉一部分的各自找到它列的反例。
- **IndexedDB 的成本**（決定 11 說的一次性量測）：暫時在 `bench.py ipc` 加一個頁面（一個 transaction `put` 1 萬筆、再一筆筆 `get`；每個請求的 µs，熱身 2 次、量 10 次，每邊 5 個 machopo 輪流），量完拿掉。和 `425b131c` 比 1.02 倍，和 2b1 比 0.90 倍：兩次的方向相反，版本之間的差比要量的大，看不出成本。讀程式，每個請求多的是 IO thread clone 一個 `RendererSender`、命令和事件多搬約 100 bytes、renderer 的編號多一次間接呼叫和一個 atomic。
- **`let _` 的舊債**少 74 個（`sanity.py boundary` 的清單跟著降）。

### 第 3 段：期限和沒有回應

- **mutation test**：3a 18 條，都抓到；3b 23 條抓到 22 條；3c 28 條抓到 26 條（其中 1 條是卡住）。沒抓到的 3 條記進 `docs/test-gaps.md`：headless 跑完輸入之後等交接（要穿過兩個以上的 local root 才看得出來）、送不出去的輸入當成送出了（測試的 renderer 的通道關不掉）、unload 一開始就打斷 script（要在 500 ms 內跑完 handler，忙碌的機器上程式對也會失敗）。沒放進 spec 的：Browser 那一側佇列滿時不等 200 ms 就 kill（等不等都是被 kill，只差 UI 多等 200 ms，用時間量會誤判）。第一次沒抓到、補了測試的：
  - Windows 上結束碼 7 對應成 `abnormal` 放在 `termination_status` 時 Linux 上抓不到（POSIX 上非 0 本來就是 `abnormal`），改放在 `windows_exit_status`，各平台都跑它的單元測試。
  - 交接的目標 local root 不在了時照樣等：當掉的目標有 `RequestFailed` 那條路，被拿掉的 iframe 的 renderer 卻不一定讓請求失敗，換成 pipe 的測試抓到。交給別的 iframe 時不帶編號：補了從網址列穿過空的 iframe 的測試。
  - 關掉的分頁留下它記的：測試裡關掉時整個 host 從表上拿掉，看不出差別，改成先用 worker 的引用把 host 留著。停下沒有被聽到：click 的 ack 等下一張畫面，停著的 renderer 照樣畫，看起來恢復了，改成在按鍵的 handler 裡停。`--hang-timeout` 沒交給 Browser：加上 10 秒內就被告知。被留下的 thread 算結束了：加 renderer 的 thread 擋在 channel 上的單元測試。
- **`images-at-once`** 是兩種之一的預期：8 次裡 4 次 `killed:QueueFull`、4 次只有 `browser-memory`，看 IO thread 拿 body 的快慢。
- **情境**：`oopif-focus-and-tab`、`focus-ring`、`link-tabs`（3b），`demo-busy`、`demo-input`、`frame-input`、`gpu-crash`、`link-tabs`、`mouse`、`navigation`、`oopif-focus-and-tab`、`oopif-frame`、`oopif-frame-below`、`sad-tab`（3c，沒有視窗的 mac、other 和 `--window`）通過。
- **新的 pipe 測試**另外以 `MACHOPO_SINGLE_PROCESS` 跑過（3b 的連跑 5 次）。

### 第 4 段：預算表

- **mutation test**：24 條（`base` 4、`net` 6、`blob_storage` 2、`browser` 10、`shell` 2），都抓到。寫 spec 之前補了兩處測試：`render_process_host` 的測試原本只載入一個子資源，同步 XHR 和 dedicated worker 的 script 的 mutant 抓不到，改成三種各載入一次、一次比一次大，看最高的量；`BroadcastChannel` 的測試加上看送的一方的帳，SharedWorker 的加上看 worker 的 renderer 在表上。`Charge::grow` 裡加總溢位時還回去的那一支沒有改：記帳的量不會大於合計，合計先溢位、`take` 先失敗，走不到。`RenderProcessHosts::add_worker_host`（公開的，只有 `browser` 的整合測試用）把預算加進表裡，沒有測試看它；production 走的 `WorkerHostPool::add_worker_host` 有。
- **`base` 的屬性測試**：`every_short_sequence_matches_the_model` 窮舉上限 3、量 0 到 4、長 5 的序列（十萬個以上），`threads_at_once_stay_within_the_limit` 8 條 thread 各 2 萬次。
- **壓力測試記到的最高量**（`test.py boundary`，關掉分頁 5 秒內都還清了，沒有 `budget:` 的 tag）：`images-at-once` 的 `bodies` 到 256.0 MiB（上限，幾張圖失敗；這次沒有因為佇列滿結束）；超過一則訊息的那幾個停在 127.7 到 127.8 MiB；`worker-scripts-stalled` 兩個 body 合計 201.4 MiB；`script-gzip` 120.0 MiB；`blob-fetch-over-a-message` 是 0（不開始讀）；`blobs` 每個情境都是 0（頁面的 blob 留在 renderer，`createObjectURL` 的不記）。`budget:<項目>:over` 只有記帳出錯時才會出現：超過上限的記帳被拒，最高的量不會超過上限。
- **`automation_pipe::what_each_renderer_has_kept_is_read`** 另外以 `MACHOPO_SINGLE_PROCESS` 跑過。

### `test.py boundary`

每一段結束時跑（2a、2b1 只跑相關的情境）：

| 什麼時候 | 結果 |
| --- | --- |
| 第 1 段 | 65 個，64 個照預期；`history-state-after-a-redirect` 非預期地通過，在 `main`（`d1f51901`）上也一樣，是 RFC 0205 收尾之後 `main` 上的改動，2026-12-14 決定這份不處理（之後各段沒有再出現） |
| 第 2a 段（相關的 9 個） | `sync-xhr-over-a-message` 的預期改成頁面的檢查失敗和 Browser 的記憶體（`send()` 丟 `NetworkError`，不再是頁面不回應） |
| 第 2b1 段（放不進一則訊息的 5 個） | 都在 2 秒內結束；`image-over-a-message` 的頁面的檢查變成通過，預期只剩 Browser 的記憶體；`<script>` 是 `error`，上傳是 `TypeError: Failed to fetch`，worker 的同步 XHR 是 `NetworkError`（原本 worker 一直等） |
| 第 2b、2c 段做完 | 65 個，`long-window-name` 以外都照預期（`indexeddb-transactions-in-two-sites` 修好了，預期改成通過）；`--explore 20` 20 個都照預期（renderer 因為 `DetachUnknownFrame`、`SrcdocOfUnknownFrame` 被結束的和這套的種子預期的一樣） |
| 第 3a 段 | 五個情境照新的結果改了預期（`killed:QueueFull`、`abnormal:QueueFull`，`errorCode` 1792 = 7 << 8） |
| 第 3c、4 段 | 65 個，`long-window-name` 以外都照預期；第 4 段 `random-actions-2` 有一次以 `SrcdocOfUnknownFrame` 在第 1100 步左右結束（預期是第 2801 步的 `DetachUnknownFrame`），單獨重跑 4 次都照預期：兩種是「隔離」第 (8) 種同一個交錯，看哪一個先到，標成 intermittent |

第 2a 段起每一次 `long-window-name` 都非預期地通過（Browser 長了 116 到 122 MiB，上限 128 MiB；第 1 段在 `d1f51901` 上跑時超過上限）：在 `425b131c` 上用同樣的 `ci` profile 跑也通過，不是這份改的，2026-12-14 決定不改它的預期。

### `bench.py ipc`

AMD Ryzen AI 9 HX 370，接電源，每邊 3 次輪流；中位數的比（這份 ÷ 比的對象），95% 區間都重疊，除了括號裡的（那個 case 每邊再跑 5 次的結果）。

| 什麼時候 | 比的對象 | `fetch-body` | `script` | `frame-round-trip` | `cookie-round-trip` | `post-message` |
| --- | --- | --- | --- | --- | --- | --- |
| 第 1 段 | `main` | 1.00 | 1.01 | 0.99 | 0.98 | 1.00 |
| 第 2a 段 | `main` | 1.05 | 1.01 | 1.02 | 1.02 | 1.00 |
| 第 2b 段做完 | `425b131c` | 1.02 | 1.00 | 1.02 | 1.01 | 0.98 |
| 第 2c 段做完 | `425b131c` | 1.05（0.99） | 1.04（0.95） | 1.01 | 0.98 | 0.99 |
| 第 4 段 | `425b131c` | 0.96 | 1.04（0.98） | 1.01 | 1.00 | 0.99 |

`fetch-body` 同一個版本每次之間就從 2,645 到 3,122 MiB/s。第 4 段的 `script` 第一次的區間沒有重疊（909.1–952.4 對 963.9–1000.0 MiB/s），它是這一段改到的路（收齊的 body 每一塊記一次帳），每邊再跑 5 次是 952.4–1012.7 對 909.1–987.7。吞吐量和來回的時間不變；熱路徑的計數在每一次的 `shell` 的測試裡通過。

### WPT

| 什麼時候 | 目錄 | 結果 |
| --- | --- | --- |
| 第 3b、3c 段 | `html/interaction/focus`（311 個檢查） | `focus-management/focus-event-view.html` 的「blur event fired at a Window has that Window as target and as view」非預期通過（連跑 4 次）：那一頁用 `focus()` 和同 process 的 `srcdoc` iframe，不經過這份改的路，預期是第一個 commit 時記的，照 `MACHOPO_UPDATE_EXPECTATIONS` 拿掉；3c 都照預期 |
| 第 4 段 | `FileAPI/url`、`FileAPI/blob`、`workers/shared-worker-from-blob-url.window.js`、`workers/SharedWorker_blobUrl.html`（760 個） | 只有 `FileAPI/url/url-lifetime.html` 的兩個非預期通過，RFC 0191 的 `progress.md` 記過 |
| 第 4 段 | `xhr/`（2,713 個） | `send-content-type-string.htm` 的「Content-Type 1」非預期通過、「Content-Type 2」非預期失敗：兩個 iframe 哪一個先 `load` 決定子測試的編號，現在 HTML 的那一個先到（XML 的那一個照樣失敗，導覽還沒有 XML parser）；連跑 5 次都一樣，在 `f7daec02` 上跑 3 次也一樣，不是這一段造成的，沒有改 `.ini` |

### 量測工具的測試

第 3c 段（改了 renderer 結束的方式）和第 4 段（automation pipe 多一個方法）：`blink_perf_test.py`、`census_test.py` 通過。`raster_test.py` 的兩個和 `speedometer_test.py` 的一個失敗，和 RFC 0205 在 `main`（`9cfa15c9`）上記的同樣三個，和這份無關：`raster_test` 的 process 那一個找 `VizCompositorTh` 上的 `SharedImage::StageTexture`，那些工作在 Viz 和 GPU 的 thread 分開之後（RFC 0156）在 `CrGpuMain` 上；`--single-process` 那一個多算了 compositor thread 自己 raster 的一張 tile；`speedometer_test` 的探測頁預期 machopo 沒有 CSS nesting（RFC 0163 加了）。

### 不穩定的測試

- `shell` 的 `resize_observers::entries_are_read_as_their_observer_is_called`（2a）：在 `load` 之後等 300 ms 就報結果，忙的時候下一個 frame 還沒來；同時跑四份整套、旁邊連跑 30 次失敗 2 次。從第一個 commit 就沒改過、不經過同步呼叫，2026-12-14 決定在 `main` 上另外修（改成等條件）。
- `shell` 的 `blob_registry::indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths`（2c2、3c 各一次）：`open profile 2: InUse`，占用的是自己，單獨跑 5 次都過；結尾等 renderer 的是 `wait_for_shutdown`，這份沒有改；記進 `docs/test-gaps.md` 的 `dom_storage` 那一列（同一個原因）。
- `shell` 的 `lazy_images::which_lazy_images_load`（3b）：renderer 的 debug 檢查說一個 DOM 的 task 過期、scheduler 裡沒有東西會跑它。整套跑 8 次失敗 2 次，`main`（`425b131c`）上 12 次失敗 1 次，不是這個 branch 造成的；原因還沒找到，記在 `docs/test-gaps.md`。
- 2b3 第一次一起跑時 `indexed_db` 的 `it` 連結失敗（`rust-lld` 找不到兩個 `drop_glue` 的隱藏符號）：增量編譯的舊產物，`cargo clean -p indexed_db` 之後沒有再發生。

### 每個階段結束的檢查

每一段都跑了改到的 crate 的測試、clippy（`-D warnings`）、`cargo fmt --check`、`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`（第 2 段起加 `tla`）和 `protocol_overview.py --check`。每個階段做完時跑整個 workspace（`cargo test --workspace --no-fail-fast`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`），都通過：

| 階段 | `cargo test --workspace` |
| --- | --- |
| 1 | 70 個測試 binary，7,453 個通過、2 個 ignored |
| 2 | 70 個，7,555 個通過、2 個 ignored；`python3 scripts/test.py tla` 每個 crate 的模型都照預期 |
| 3 | 7,573 個通過 |
| 4 | 7,591 個通過 |

### merge 回 `main` 時（2026-12-15）

- rebase 到 `main`（`9de84716`）時，`main` 上的 RFC 0212（Client Hints）和 RFC 0213（sendBeacon）改了同一條載入的路：
  - `net` 的 `fetch_with_body`、`fetch_with_redirects_and_body` 變成包著 `fetch_with_options`、`fetch_with_redirects_and_options` 的函式（`LoadOptions`：上傳的 body 和 Client Hints）。預算放在 `_options` 的兩個函式的參數上，不放進 `LoadOptions`：只有收齊整個 body 的載入用它，`LoadOptions` 串流的載入也用。
  - renderer 的 `fetch()` 送不出去時，`main` 走沒有去處的 `fetch()` 的那條路（`post_fetch_failed`），這份走請求的表（`post_not_sent`）。頁面看到的一樣，但 beacon 沒有頁面的 fetch 可以失敗，只有前一條會還它的 keepalive 額度，所以這一處用 `main` 的；`docs/test-gaps.md` 的那一列跟著改。
  - 第 2a 段的測試建的 `dom::FetchRequest` 補上 `main` 新加的 `is_beacon`（在第 2b1 段的 commit 裡補，第 2a 段那個 commit 的測試編不過）；`main` 的 204、205 不 commit 的導覽用這份的 `BeginSource::dropped`；`documents.rs` 的 `let _` 兩邊拿掉的有一個是同一個，`sanity.py` 的清單照實際的數。
- rebase 之後（Linux）：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`、`tla` 和 `protocol_overview.py --check` 通過；`cargo test --workspace --no-fail-fast` 70 個測試 binary，7,638 個通過、0 個失敗、2 個 ignored；`boundary_test.py` 38 個通過；`test.py boundary` 65 個，`long-window-name` 以外都照預期（它照舊非預期地通過，Browser 長了 121 MiB），沒有 `budget:` 的 tag；WPT 的 `beacon/` 112 個檢查都照預期。
