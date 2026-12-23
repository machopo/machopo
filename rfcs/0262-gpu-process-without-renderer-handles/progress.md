# RFC 0262 的進度：GPU process 不拿 renderer 的 process handle

<!-- 設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-23
完成日期：2026-12-23（Windows 11、macOS arm64、Linux x86-64 的 CI）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 `ipc`：兩端都不能附的通道、Browser 建的共用記憶體 | ✅ | 2026-12-23 |
| 2 換過去 | ✅ | 2026-12-23 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 直接通道 | 一個 child 寫、另一個讀，host 除了給共用記憶體什麼都沒經手；兩個真的 process 之間也是 | `cargo test -p ipc --test it direct_` |
| | 讀的一端拿到的 handle map 不成可寫 | `cargo test -p ipc --test it a_child_cant_map_to_write_what_it_is_only_to_read` |
| 互不信任 | 任一端附 handle、說只有 host 才說的話、提到沒給過的一塊，都只關那一條通道 | `cargo test -p ipc --test it direct_channel::` 的 `neither_peer_*`、`what_a_peer_says_*`；跨 process 的 `a_handle_from_either_child_closes_the_channel_between_them_alone` |
| | Windows：內容長得像表頭也只是內容，不會變成 handle | `cargo test -p ipc --lib on_a_direct_channel_what_looks_like_a_header_is_bytes` |
| | 任一端亂送時不 panic、不讀到外面，host 和另一個 child 的通道照常 | `python3 scripts/test.py ipc fuzz` 的 `direct`；`cargo test -p ipc --test it direct_fuzz::` |
| host 的帳 | 超過上限的不給；沒給過的、說兩次的是壞訊息；還沒 map 的最多 32 塊，影片的大塊另外算 | `cargo test -p ipc --lib core::direct::`、`cargo test -p ipc --test it direct_channel::` |
| 順序 | 提到的一塊讀的一端一定已經有了；寫的一端 map 好之後才變成唯讀；等的一方不會一直等不到 | `python3 scripts/test.py ipc tla` 的 `Direct`；`a_region_is_the_writers_to_use_only_once_the_reader_has_it`、`a_region_not_made_for_too_many_yet_to_be_mapped_is_asked_for_again` |
| 換過去 | 真的 GPU process 畫著網頁時，手上沒有任何 process 的 handle（從外面列出它的 handle；換之前有一個） | `cargo test -p shell --test it a_gpu_process_that_draws_has_no_handle_to_a_process`（Windows） |
| | GPU process 開不了真的 renderer，三種 thread 都是 | `cargo test -p shell --test it a_gpu_process_reaches_no_network_starts_no_program_and_opens_no_process`（Windows；只試 `PROCESS_VM_READ`，`docs/test-gaps.md`） |
| | 能附 handle 的一端放不進給 child 的訊息：只有 host 開得了第二條通道，child 拿到的只有一個 pipe | `cargo test -p ipc --test it only_a_host_makes_another_channel_and_a_child_sends_no_end`；`cargo test -p ipc --lib an_end_that_crosses_is_a_pipe_alone_and_its_peer_is_the_one_that_attaches`（Windows） |
| | 網頁、影片、GPU process 重開、退回 thread 都照舊 | `cargo test -p shell --test it`、`cargo test -p browser --test it` 的 `gpu_process::`、`renderer_process::` |
| | 被接管的 GPU process 亂送時，renderer 不 panic、只結束那一條通道、換一個 GPU process 又畫得出來 | `python3 scripts/test.py browser fuzz` 的 `gpu_to_renderer`；`cargo test -p browser --test it gpu_to_renderer_fuzz::` |
| 結束 | 任何一條通道、任何一端結束時，另外的聽得到，帳和信箱都清掉，等的一方醒來 | `cargo test -p ipc --test it direct_channel::`、`a_child_killed_is_heard_by_the_other_whose_host_channel_goes_on` |

## 做過的檢查

都在 2026-12-23。Windows 11 是開發機；macOS 是 MacBook Air（M4，macOS 26.7.3）；Linux 是 CI（`ubuntu-24.04`）。

**從外面看**：`a_gpu_process_that_draws_has_no_handle_to_a_process` 先在換之前的程式上跑，失敗：GPU process 手上有一個 process 的 handle（那個 renderer 的）。換了之後一個都沒有。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace` | Windows 9,389 個通過、0 個失敗、5 個照設計跳過；Linux（`1844e36f`）9,406 個通過、0 個失敗、3 個照設計跳過 |
| `cargo test -p ipc -p protocol -p browser -p renderer -p viz -p shell` | macOS 3,389 個通過、0 個失敗、1 個照設計跳過 |
| `cargo test -p ipc`，最後改了三個檔案的測試之後（`1844e36f`） | Windows 單元測試 148 個、整合測試 226 個通過，0 個失敗、1 個照設計跳過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | Windows 和 Linux 上都過 |
| `python3 scripts/test.py scenarios --window` | Windows、macOS 各 124 個都過，連同 pipe 的測試，和 Windows 的 `window_pixels.py` 的 4 種（Viz 是 thread、是 GPU process、照預設、照預設加上 hwnd 的 swap chain）。macOS 的 183 張截圖都看了縮圖，Windows 看了 `backgrounds` 和 `canvas` 的，沒有空白或缺塊的 |
| `python3 scripts/test.py boundary`，再 `--explore 20` | 84 個情境、20 個新的 seed，都和預期一樣 |
| `python3 scripts/test.py browser fuzz`（五個同時、各 5 分鐘） | 沒有失敗：新的 `gpu_to_renderer` 82,360 次，檢查加嚴之後（下面的 mutation test）再 278,894 次；`renderer_to_gpu` 103,793 次，`gpu_message` 77,854 次，`renderer_message` 59,548 次，`compromised_renderer` 5,866 次 |
| `python3 scripts/test.py ipc fuzz` | 沒有失敗。第 1 段：新的 `direct` 約 46 萬次（8 個 process、各 5 分鐘），其他四個各 150 秒；換過去之後各 3 分鐘：`direct` 97,335 次、`endpoint` 158,552 次、`frame` 1,698,592 次、`pipe` 89,840 次、`region` 67,079 次 |
| `python3 scripts/test.py ipc tla`、`ipc models` | 六個模型都過；`Direct.tla` 最大的 264,004 個狀態，拿掉的 8 個部分各在兩種大小都找得到預期的反例。loom 3 個、shuttle 2 個通過 |
| Miri（旗標和 `test.py ipc miri` 一樣） | 核心、`data_pipe`、`endpoint::direct` 的單元測試 86 個，端點的整合測試 80 個，`direct_channel` 22 個，都通過；換過去之後改到的再跑一次，也過。整組 `direct_channel` 要半小時以上，所以指令只列資料量小的（`a_`、`an_`、`neither_` 開頭的） |
| 新的測試重複跑 | Windows：`direct_channel` 200 次、`direct_fuzz` 100 次、`second_channel` 905 次、`gpu_to_renderer_fuzz` 和 `renderer_to_gpu_fuzz` 592 次、`gpu_sandbox_windows` 24 次。最後的 `second_channel`、`end_in_message`、`direct` 一起（同時 6 份），Windows、macOS 各 1,200 次。都沒有失敗；macOS 上在那之前找到的幾個競爭見下面 |

沒有跑的：Verus（開發機沒有裝；它證明的 `core/fit.rs`、`credit.rs`、`ring.rs`、`getter.rs` 都沒有改）；Linux 的重複跑和真的視窗（手邊沒有 Linux 的機器）。

**效能**：Windows，換之前（`7ad167f9`）和換之後，`perf` profile，輪流跑。

| 量什麼 | 換之前 | 換之後 |
| --- | ---: | ---: |
| 從啟動到視窗裡一頁的每塊 tile 都畫出來（headless，各 25 次，中位數） | 555 ms（508–616） | 543 ms（495–572） |
| `bench.py ipc` 的 `canvases-shown-small`，一個 frame（5 輪） | 40.0 ms | 40.3 ms |
| `bench.py ipc` 的 `canvas-one-to-one`，一個 frame（5 輪） | 16.7 ms | 16.7 ms |

- 這三個走改掉的那條通道，都沒有差別。
- `bench.py ipc` 的其他情況不走它（renderer 和 Browser 之間的），各 3 輪，新的 ÷ 舊的時間在 0.83 到 1.07 之間，只有 `upload-body` 是 1.26。單獨輪流再跑各 51 次：1,423 和 1,369 MiB/s，兩邊各自都在 750 到 1,750 之間跳，看不出差別（Mann–Whitney，p = 0.84）。
- `bench.py video`（全部在一個 process 裡，不走這條通道，當對照）：12 種情況換之前和之後都沒有漏看、沒有遲到。CPU 整套各跑一次時新的多半高一些，連沒有影片的對照頁也是，是機器的狀態不同：兩個版本輪流跑，各 6 次，三種情況（1080p60 靜止、1080p60 邊捲動 main thread 邊停、4K30 靜止）是 1.00 和 0.78 秒、1.00 和 1.02 秒、0.93 和 1.01 秒，範圍都重疊。
- `small-uploads` 在新的版本有一次 120 秒沒有回報，看起來是 Windows 上連線開太多（`docs/benchmarks.md`），不是這次的改動：連續跑這一個情況（三個同時），兩個版本都是前面各約 43 次沒有卡、最後各 6 次卡住，那時有三萬多筆 `TimeWait`；一個只開連線、沒有 machopo 的 client 到約 16,000 條時也一樣連不上。那一次本身沒有留下連線數。

**mutation test**：兩段合計 72 條，抓到 69 條，其他 3 條是等價的（`docs/test-gaps.md` 的「等價、不用處理的 mutation」）：讀的一端結束時也告訴 host，只多一則 host 不理的訊息；renderer 一開始沒有給它 tile 的 region，它自己會要；`FromGpu` 不拒絕沒有的目的地，`ipc` 的端點先擋掉。

- `ipc` 弄壞的地方：一端只交給對的人、讀的先、編號不重複、結束只說一次；信箱（host 不在了、叫醒、關掉之後不收）；host 的帳（讀的一端不在了、編號一樣大的通道、map 好之前給讀的一端、上限、大塊分開算）；直接通道上只准 `Released`；等的人要幾次；Windows 的端寫不寫、解不解表頭，收下的是不是一個 pipe，多收一個 handle；host 的第二條通道把 handle 放進自己的 process 或不附；不能附 handle 的一端也開得了第二條通道。
- 換過去弄壞的地方：兩端的設定對調；影片的 region 沒有算；一端在訊息裡的長度上限少一個位元組；renderer 不理 GPU process 說的授權、通道結束沒告訴自己的 thread、多等一個 Browser 沒給的授權。
- 沒抓到、補了測試的：
  - 等的人在已經有夠長的一塊時又要一次。
  - `DirectEnd` 的長度上限沒有測試，`ChannelEnd` 原本也沒有：都加進 `protocol` 的 `primitive_and_external_wire_bounds_match_ipc_codec`。
  - `gpu_to_renderer_fuzz` 看得太鬆：renderer 送的可以走卻一直等，和通道結束時還在等授權，都看不出來。現在每次可以走的都要馬上到，也試了後面那種情況；fuzzer 用的是同一份檢查。
- RFC 0260 的第 1、2 段進 `main` 之後 rebase，手動解的 Windows 通道裡建一對的那段另外弄壞 3 條（能附的一端、不能附的一端各當成直接通道的，兩端對調），都抓到。

**找到、改掉的**：都在測試，`ipc` 的程式沒有因此改過。偶爾才失敗的都把順序強迫出來，確認失敗得一樣、改好後都過，改過的測試也仍然抓得到弄壞的實作。

- **`a_child_cant_map_to_write_what_it_is_only_to_read`，在 Linux 的 CI 上等滿 20 秒**：扮演「不是我們的 child」的那一個收到它的一端就放掉，另一個 child 如果在 map 第一塊之前就聽到，會對 host 說通道結束，host 照規則不再給。改成留著它的一端（macOS 上一端是兩個 handle，全部留著）。
- **同一個測試，在 macOS 上 600 次有 81 次失敗**：要試的那一個結束之後，測試馬上關掉另一個 child 的 host 通道，那個 child 可能才剛啟動。macOS 的 child 是啟動之後才去跟 host 拿它的一端，這時對面已經不在。改成先等 child 回一句話再關（`leave_one`），之後 900 次沒有失敗。
- **`second_channel::a_channel_within_this_process_is_as_one_to_a_child`，在 macOS 上 600 次有 1 次**：不能附 handle 的一端第一次送大的內容時才去要一塊，測試第二次送完就檢查它有沒有，那一塊可能還在路上。改成等到有了再送第二次。
- **`mach_channel::more_out_of_line_than_a_message_is_long_is_no_message`，在 macOS 上 600 次有 1 次**（本來就有的測試）：child 先送太長的訊息，才請 kernel 在 host 走掉時通知它。host 先走掉的話就等不到通知：port 換到 child 手上之後，之前做過的 send right 不算數。改成送之前先請，之後 2,000 次沒有失敗。
- **`mach_channel.rs` 和 `linux_channel.rs` 編不過**，推上去之後才發現（`aee017ea`）：只有那個平台才編的這兩個檔案還在用拿掉的 `Channel::ends`。改用 `direct_ends`，在這兩個平台上是同一個函式。

**在 Windows 上檢查另外兩個平台**：上面那一項推上去之前沒有發現，是因為用的 `cargo miri test --target <平台> --no-run` 只編程式，不編測試：給它編不過的那兩個檔案，照樣說通過。改用 `cargo clippy --target <平台> -p ipc --all-targets`，標準程式庫用 Miri 做好的那一份（`CARGO_TARGET_<平台>_RUSTFLAGS=--sysroot=<cargo miri setup --print-sysroot 說的地方>`）：同樣的兩個檔案，報出和 CI 一樣的錯，macOS 的兩處也報出來；改好的兩個平台都過，帶 `-D warnings`。只有 `ipc` 做得到，其他 crate 的依賴裡有 C 的程式，要那個平台的編譯器。

**不穩定的測試**（不是這次造成的，沒有動它們）：

- `style_resolver` 的 `cascade::tests::merge_hot_from_promotes_reused_entries_and_skips_one_shots`，單獨跑 100 次失敗 5 次。快取的 hash 用 rule 的位址算（`cascade.rs` 的 `Arc::as_ptr`），20 筆放進 64 組，位址剛好讓第 0 或第 1 筆那一組滿了時，它被擠掉，之後就不算「又用到一次」。
- `shell` 的 `trace::marks_and_measures_are_chromes_user_timing_events`，在 Linux 的 CI 上失敗一次：mark 和 measure 的時間要差不到 0.05 毫秒，差了 0.13 毫秒。兩個時間各從兩個時鐘讀來，兩次讀取之間 CPU 被搶走時就會差這麼多；RFC 0205 也碰過一次。
- `scripts/fuzz_runner_test.py` 在 Windows 上 7 個失敗、3 個錯誤，換之前的程式上也一樣：它在 `PATH` 放一個假的 `cargo`，Windows 找不到沒有副檔名的那個。和 fuzzer 有哪幾個有關的那個測試過。
