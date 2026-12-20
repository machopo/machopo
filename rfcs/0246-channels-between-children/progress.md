# RFC 0246 的進度：child 之間的通道

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-19
- 完成日期：2026-12-20
- 驗證平台：每一段在它的平台上寫和跑（已決定的事項第 3 條）：第 1 段 Linux（AMD Ryzen AI 9 HX 370）、第 2 段 macOS 26.7.3（Apple M4）、第 3 段 Windows 11 Home 10.0.26300（Intel Core i9-13900K）；Rust 1.99.0

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 核心和 Linux：`ChannelEnd`、codec、`Platform` 的新函式、Linux 的實作、跨 process 的測試、fuzzer、量測 | ✅ | 2026-12-19 |
| 2. macOS：通道的 handle 收得下 receive right、送不出去時拿回來；從訊息來的一端認對方；對方已經不在的一端 | ✅ | 2026-12-20 |
| 3. Windows：pipe 的一端，能附的那一端帶著對方的 process handle | ✅ | 2026-12-19 |

## 驗收

照 `README.md` 的「動機」的四個目標。mutation test 的結果在下面的「做過的檢查」；spec 已刪，要看的話在 git 的歷史裡。

### 牽線和講話（目標 1、2）

| 項目 | 怎麼驗證 |
| --- | --- |
| host 建一對、兩個 child 直接講話（訊息、region、管道，兩個方向） | `crates/ipc/tests/it/ends_between_children.rs` 的 `two_children_talk_over_the_channel_their_host_gave_them`（真的 process，三個平台）；`end_in_message.rs` 的 `a_host_has_two_children_talk_without_it_one_attaching_as_a_host_does`（`local`，兩個方向的 region） |
| 只有能附的一端建得出、送得出一端；一端只送一次 | `end_in_message.rs` 的 `only_a_host_makes_ends_and_a_child_sends_none`、`only_the_codec_sends_an_end_once_and_only_from_an_end_that_attaches` |
| 拿不能附的一端的 child 不被信任的地方照舊（附 handle 是壞訊息、只關那一條；region map 不成可寫） | `ends_between_children.rs` 的 `a_handle_from_the_child_that_may_not_attach_closes_that_channel_alone`、`a_child_cant_map_to_write_what_the_other_sends_it` |

### 收的一端的檢查和一端在路上的時候（目標 3）

| 項目 | 怎麼驗證 |
| --- | --- |
| 收的一端的檢查（不是這則訊息的、交過的、不是一端的 handle） | `end_in_message.rs` 的 `handles_that_arent_…`、`a_handle_two_ends_name_is_one_ends_…`；每個平台的見下一節 |
| 一端在路上的每個時候沒了，另一端聽到（K4） | `ends_between_children.rs` 的 `an_end_never_sent_is_its_peer_gone`、`an_end_that_a_child_never_read_is_its_peer_gone`、`a_child_killed_is_heard_by_the_other_whose_host_channel_goes_on`（三個平台）；`end_in_message.rs` 的 `an_end_still_in_its_hosts_queue_goes_with_the_channel` |

### 每個平台（目標 4）

| 平台 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| Linux | 一端是一個 Unix stream socket 的 fd，送出去之後送的一方手上沒有 | `linux_channel.rs` 的 `an_end_that_crosses_is_one_unix_stream_socket` |
| macOS | 一端是它的 port 的 receive right 和通往另一端的 send right；收的一端只收這兩個 | `mach_channel.rs` 的 `an_end_that_crosses_is_a_port_and_a_right_to_another`；`src/platform/macos/channel.rs` 的 `a_receive_right_is_a_handle_but_no_region_nor_file` |
| macOS | 送不出去的 receive right 回到送的人手上（佇列滿時照退回的訊息上的名字、對方的 port 死了時原樣），之後送得出去 | `src/platform/macos/message.rs` 的 `a_receive_right_a_full_queue_refused_is_the_callers_again_and_goes_later`、`a_receive_right_handed_back_is_under_the_name_the_message_says`、`a_receive_right_a_dead_port_wasnt_sent_is_still_the_callers` |
| macOS | 從訊息來的一端以第一個送的為對方；對方已經不在的一端一開始就聽到 | `mach_channel.rs` 的 `an_end_from_a_message_takes_whoever_sends_first_for_its_peer`；`src/platform/macos/channel.rs` 的 `an_end_whose_peer_went_before_it_was_one_hears_so_first` |
| Windows | 能附的一端是 pipe 的一端加上另一個 child 的 process handle（只有 `PROCESS_DUP_HANDLE`），另一端沒有；兩端照 host 和 child 那一端寫和讀 | `src/platform/windows/channel.rs` 的 `an_end_that_crosses_is_a_pipe_and_the_one_that_attaches_has_the_others_process`；跨 process 的 `ends_between_children.rs` 整組 |

### 效能

| 項目 | 怎麼驗證 |
| --- | --- |
| 現有的路沒有變慢 | `bench.py ipc --against 52cc468e`，Linux 和 macOS（下面的「量測」） |
| 直連比經過 host 轉送快多少 | `latency/`（`cargo run --release`），Linux 和 macOS（下面的「量測」） |

## 做過的檢查

### mutation test

三段各一份 spec，一共 39 條：37 條抓到，1 條等價、1 條只靠審查（都記在 `docs/test-gaps.md`）。每一段在它的平台上跑，跑完檔案都還原了。

| 段 | 條數 | 第一次 | 沒抓到的和補上的 |
| --- | --- | --- | --- |
| 1（核心和 Linux） | 15 | 13 抓到 | 下面 |
| 2（macOS） | 15 | 12 抓到 | 下面 |
| 3（Windows） | 9 | 9 抓到 | 沒有；另外各用一組測試跑一次，看是誰抓到的（下面） |

第 1 段：

- `Link::channel_ends` 只看另一條通道能不能附：沒有「這條不能附、另一條能附」的測試，補在 `only_a_host_makes_ends_and_a_child_sends_none`，重跑兩條都抓到。
- 拿掉 `Placing::end` 開頭的 `may_attach`：等價。核心的 `Sender::send` 在不能附的一端看到 handle 就拒絕，端點回一樣的 `Refused`。
- 寫 spec 時看出來可能抓不到、先補的三個測試：一則訊息帶兩個一端（handle 的起點）、經過端點把同一個 handle 提兩次、冒用名字的型別沒拿走的一端。
- 看測試是不是空過：把 child 的回答改壞（`echo` 換成 `echx`），`two_children_talk_…` 失敗；把拿不能附的一端的 child 改成 map 成唯讀，`a_child_cant_map_to_write_…` 失敗（唯讀 map 得成）。
- codec 寫的個數固定成 1 沒有列：Linux 和 `local` 的一端都剛好一個 handle，在那兩個平台上等價。第 2、3 段列了，都抓到（Windows 上只有跨 process 的測試抓到）。

第 2 段：

- 拿回來的 receive right 用原來的名字：測試手上都留著那個 port 的 send right，名字一直不變（一個 task 對一個 port 只有一個名字）。補 `a_receive_right_handed_back_is_under_the_name_the_message_says`（這個 task 沒有那個 port 的別的 right），重跑抓到。
- `PortWaiter::remove` 不拿掉 `born_gone` 裡的：補在 `an_end_whose_peer_went_before_it_was_one_hears_so_first`（加入之後、等之前拿掉的，下一次等是別的通道的），重跑抓到。
- 送出去的 receive right 放掉、不是忘掉：名字已經不是這個 task 的 receive right，放掉只是一次失敗的呼叫，只有別條 thread 剛好拿到同一個名字時才有影響，測試排不出來。

第 3 段，各用一組測試跑看是誰抓到的：

- 單元測試和跨 process 的都抓到：能附的一端不帶 process、process 跟著不能附的一端、送的時候不帶 process、變成通道時丟掉 process。
- 只有單元測試抓到：沒有 process handle 的通道也建得出一對、不是 pipe 的 handle 是一端、三個 handle 是一端（跨 process 的測試裡 host 是我們的，給的一端都對）。
- 能附的一端帶的是這條通道的 child 的 process、不是另一個的：兩個都抓到（單元測試裡兩個「child」都是這個 process，抓到的是「另一條通道沒有 process 時建不出」那一行；跨 process 的是能附的 child 把 handle 複製進自己）。

### 找到的問題

- **macOS 上跨 process 的測試自己的競爭**（Linux 上 child 繼承 fd，沒有這段空檔；Windows 上沒有出現）：
  - `an_end_that_a_child_never_read_is_its_peer_gone` 等了 20 秒失敗：從不讀的 child 在向 rendezvous 拿它的 port 之前就被 kill，送給它的一端留在 host 替它登記的 port 的佇列裡。Browser 在 child 結束時說 `child_gone`（`render_process_host.rs`），測試沒說；改成等 child 結束、說 `child_gone`（`crates/ipc/README.md` 的 `channel_end` 寫了這種情況）。
  - `an_end_never_sent_is_its_peer_gone` 偶爾 `a` 以 24（SETUP）結束：host 在 `a` 拿到它的 port 之前就關掉和它的通道（macOS 上 child 那時拿不到它那一端，是之前就有的行為）。測試先和 `a` 來回一次再關。
  - child 的 `ask()` 在另一個 child 已經走了時 unwrap 到 `Gone(PeerClosed)`、印出 panic（測試照樣通過）；改成安靜地回來。改了之後 `ends_between_children` 連跑 8 次、7 個都通過。
- **實作時改的設計**（都改在 README 原本的段落、留了理由）：建一對也放進 `Platform`、一端變成通道另成一個函式（第 1 段）；跨 process 的測試放在另一個檔案，Windows 的平台測試放在單元測試（第 1、3 段）；macOS 上對方由收的一端認、不由 host 說（已決定的事項第 6 條）；第 7 條原本建議關掉的通道，那樣上層拿到的是 `Gone::Closed`、不是 `PeerClosed`，改了建議才定。
- **Windows 上只有 `PROCESS_DUP_HANDLE` 也拿得到全部權限**（第 3 段開始前在 Windows 11 上用 PowerShell 和 P/Invoke 對一個 `ping.exe` 試：只開 `PROCESS_DUP_HANDLE` 時 `GetProcessId`、`TerminateProcess` 都是 `ERROR_ACCESS_DENIED`，複製它的 pseudo handle 之後兩個都成功，它的結束碼是給的 42）：寫進 README 的「缺點」和 `crates/ipc/soundness.md` 的「信任誰」。

### 不穩定的測試

都在 `shell` 的整合測試、全速並行的時候，和這份動到的程式無關，沒有修：

- **Windows**（第 3 段）：`cargo test --workspace` 有 3 個失敗：`automation_pipe::discovery_tells_of_the_tabs`（`killed` 對 `crashed`）、`automation_pipe::the_machopo_domain_uses_the_window`（Ctrl+Home 之後的截圖和之前不同，第一次記）、`xhr::sync_xhr_worker_types_timeout_and_concurrent_async`（dedicated worker 的同步 XHR 讀 614,409 個位元組的串流時是 `stream-error`）。三個各自單獨跑 5 次都通過；`cargo test -p shell --test it -- --test-threads=8` 1,106 個都通過。第一個和第三個在 RFC 0220、0224、0233 的 `progress.md` 記過是 Windows 上全速並行時不穩定的。原因沒有查：那一段沒有改到 host 對 child 的通道會走的程式（只有欄位改名）。
- **macOS**（第 2 段）：`cargo test --workspace` 有 1 個失敗：`webdriver::frames_of_another_site_are_worked_in`（「the element isn't in view」），單獨跑 5 次都通過。為了分清楚是不是這次的改動，`cargo test -p shell --test it` 在改過的版本跑 14 次、在 `6117be24`（另一個 checkout）跑 13 次，兩邊輪流：
  - `webdriver::frames_of_another_site_are_worked_in`：改過的 5 次、base 2 次，訊息一樣。在另一個 process 的 iframe 裡點按鈕時，那個 frame 的 viewport 還沒有大小（由 parent 經過 Browser 傳來）就回答了點的位置。
  - `blob_registry::indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths`：改過的 2 次、base 5 次；`clear_site_data::clear_site_data_wildcard_clears_all_storage_and_live_renderer_caches_multi_process`：改過的 1 次。都是上一個 `Profile` drop 之後馬上開同一個資料夾，鎖還在（`InUse`，pid 是測試自己）。
  - `automation_pipe::waits_end_with_the_frame_that_shows_them`：改過的 1 次（capture 是 click 之前的顏色），base 0 次，單獨跑 6 次都通過。正式程式送的 handle 都是 send right，這條路和改之前一樣（`try_send` 照舊複製、送出去了放掉 vector 裡的、送不出去留在 vector 裡），所以當成全速並行時的時間競爭。

### 量測

**`bench.py ipc --against 52cc468e`**（每邊 3 次輪流、接電源）：兩個平台 15 個 case 的 95% 區間都和改之前重疊。

- Linux（第 1 段；量的時候 Miri 在另一個核心上跑）：最大的兩個差是 `cookie-round-trip-while-loading` 17.7 對 18.8 µs（17.2–18.2 對 17.7–19.2）、`fetch-body` 3168 對 3333 MiB/s（快了）。
- macOS（第 2 段；寫的路改了：handle 的型別、`try_send` 的 vector）：比例最大的三個是 `upload-body` 4942 對 4777 MiB/s（1.03）、`websocket-small-messages` 1.65 對 1.70 µs（1.03，區間 1.60–1.70 對 1.60–1.70）、`fetch-body` 4706 對 4605 MiB/s（1.02）。
- Windows 沒有量：讀寫的路只改了欄位的名字，跑的東西一樣。

**直連和經過 host 轉送**（`latency/`，`cargo run --release`）：`a` 對 `b` 一則一則送小訊息、每則等回答，再送 512 則 1 MiB、最多 8 則沒回答。直連是 host 給的那條通道（`a` 能附）；轉送是兩個 child 各自和 host 的通道，host 的 IO thread 解碼之後照樣送給另一個（大的位元組在 host 複製出來、再複製進給另一個的 region：`protocol` 的 `RelayBuffer` 不這樣複製，所以吞吐量的差比實際轉送的大）。每個平台 12 對：Linux 在 Miri 跑完、沒有別的工作時，兩次不固定核心、兩次固定在 0-3、12-15 號核心，每次三輪；macOS 在沒有別的工作時跑 4 次、每次三輪（不能固定核心）。括號裡是每一對的值的範圍。

| | Linux 直連 | Linux 轉送 | macOS 直連 | macOS 轉送 |
| --- | --- | --- | --- | --- |
| 來回一趟的中位數 | 6.9 µs（4.7–10.6） | 13.1 µs（8.7–19.7） | 6.7 µs（6.5–6.9） | 12.7 µs（12.5–13.0） |
| 來回一趟的 p99 | 10.5 µs | 21.5 µs | 9.4 µs（一次 15.3） | 16.7 µs |
| 1 MiB 的訊息 | 33,100 MiB/s（24,700–43,000） | 13,200 MiB/s（11,200–14,200） | 30,800 MiB/s（30,500–31,200） | 13,100 MiB/s（12,200–13,600） |

轉送 ÷ 直連（每一對的比例的中位數，範圍）：來回一趟 Linux 1.86（1.24–3.03）、macOS 1.90（1.81–1.94）；吞吐量是直連的 Linux 1/2.44（1/2.06–1/3.06）、macOS 1/2.34（1/2.28–1/2.53）。Linux 上每次 run 之間的絕對值差到兩倍（固定核心也是），同一次 run 裡的比例穩定；macOS 的每次 run 之間差不到 6%。補的是 RFC 0245 第 3 條當時沒有的數字，不改那一條的決定。Windows 沒有量。

### 跑過的

- **rebase 到 `main` 之後**（`213b9f7a`，RFC 0243、0244、0247、0248、0249 之後；2026-12-20，macOS，Apple M4）：衝突只在 `rfcs/README.md` 的索引；`main` 的這些 commit 沒有動到 `crates/ipc`，所以三個平台的平台層和各自跑過的一樣。每個 commit 都 `cargo check --workspace --all-targets` 過；`cargo test --workspace --no-fail-fast` 71 個 binary、8,637 個通過、1 個失敗、2 個略過（失敗的是上面「不穩定的測試」的 `webdriver::frames_of_another_site_are_worked_in`，訊息一樣，單獨跑 5 次都通過），其中 `ipc` 130 + 193 個都通過；`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 沒有訊息，`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs、tla 都通過。Linux 和 Windows 沒有在 rebase 之後再跑。
- **Linux**（第 1 段）：`cargo test -p ipc` 114 + 183 個通過；`cargo test --workspace` 8,555 個通過、0 個失敗；`endpoint` 的 fuzzer 10 分鐘、2,676,864 次，沒有失敗；`test.py ipc miri` 整組通過（核心和 `data_pipe` 77 個、端點的 67 個），`end_in_message::` 10 個另外跑也都通過（214 秒，`-Zmiri-strict-provenance`），清單加上它；`cargo check -p ipc --tests` 在 `x86_64-pc-windows-msvc` 和 `aarch64-apple-darwin` 過。
- **Windows**（第 3 段，這台第一次編整個 workspace）：`cargo test -p ipc` 136 + 184 個通過、1 個略過（`windows_channel::measure`，平常就略過）；`cargo test --workspace --no-fail-fast` 71 個 binary、8,535 個通過、3 個失敗（上面的「不穩定的測試」）。
- **macOS**（第 2 段）：`cargo test -p ipc` 130 + 193 個通過（改之前在這台是 126 + 184）；`cargo test --workspace --no-fail-fast` 71 個 binary、8,554 個通過、1 個失敗（上面的「不穩定的測試」）。
- 三個平台都跑了 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs，都通過。
- 第 2、3 段沒有跑 `endpoint`、`frame` 的 fuzzer 和 Miri：核心、codec、端點和 `local` 都沒有改，fuzzer 跑在 `local` 上，碰不到平台層。
