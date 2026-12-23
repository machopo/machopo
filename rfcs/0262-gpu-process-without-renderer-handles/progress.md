# RFC 0262 的進度：GPU process 不拿 renderer 的 process handle

<!-- 設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-23

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 `ipc`：兩端都不能附的通道、Browser 建的共用記憶體 | ✅ Windows、macOS 和 Linux 上都過，還沒 merge | 2026-12-23 |
| 2 換過去 | 🚧 做完了，Windows 和 macOS 上都過（測試改了三個檔案）；Linux 還沒跑過，還沒 merge | |

RFC 0260 的第 1、2 段已經在 `main` 上（2026-12-23），第 1 段 rebase 上去了。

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

### 第 1 段

2026-12-23，Windows 11。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test -p ipc` | 單元測試 147 個、整合測試 227 個通過（1 個照設計跳過）。新的：`core::direct`、`endpoint::direct` 和 Windows 通道的單元測試，`direct_channel` 22 個、`direct_between_children` 4 個、`direct_fuzz` 2 個 |
| `cargo test --workspace` | 9,124 個通過、1 個失敗、4 個照設計跳過。失敗的是 `style_resolver` 的 `merge_hot_from_promotes_reused_entries_and_skips_one_shots`，和這次的改動無關（下面的「不穩定的測試」） |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項 | 都過 |
| `python3 scripts/test.py ipc tla` | 六個模型都過；`Direct.tla` 最大的 264,004 個狀態，拿掉的 8 個部分各在兩種大小都找得到預期的反例 |
| fuzz（五個 target） | 沒有失敗。`direct` 約 46 萬次（8 個 process、各 5 分鐘），`endpoint` 157,215 次、`frame` 1,652,129 次、`pipe` 107,011 次、`region` 98,053 次（各 150 秒） |
| Miri（`scripts/test.py ipc miri` 的那些，拆成幾組同時跑） | 核心、`data_pipe`、`endpoint::direct` 的單元測試 86 個，端點的整合測試 80 個，`direct_channel` 22 個，都通過。整組 `direct_channel` 要半小時以上，所以指令只列資料量小的（`a_`、`an_`、`neither_` 開頭的） |
| `python3 scripts/test.py ipc models` | loom 3 個、shuttle 2 個通過 |
| 新的測試重複跑 | `direct_channel` 的 18 個 200 次、之後加的 `a_region_long_enough_and_not_read_yet_is_waited_for_and_not_asked_for_again` 和 `direct_fuzz` 100 次，沒有失敗 |

**rebase 到 `main` 之後**（2026-12-23，`main` 在 `6c7d4545`，有 RFC 0260 的第 1、2 段）：手動解的是 Windows 通道裡建一對的那段和 `crates/ipc/soundness.md`。再跑一次：`cargo test --workspace` 9,391 個通過、0 個失敗、5 個照設計跳過；clippy、`cargo fmt --check`、`sanity.py` 八項都過；Windows 通道的 5 條 mutation 都抓到，另外弄壞合起來的那段（能附的一端、不能附的一端各當成直接通道的，兩端對調）3 條也都抓到。

**Linux 和 macOS**：在這台機器上用 Miri 的 `--target x86_64-unknown-linux-gnu` 和 `aarch64-apple-darwin` 檢查型別（`cargo miri test --target <平台> -p ipc --lib --test it --no-run`），程式和測試都過。真的跑：

- Linux：CI 上（rebase 之前的 commit）9,143 個通過、1 個失敗、3 個照設計跳過。失敗的是新的 `a_child_cant_map_to_write_what_it_is_only_to_read`，錯在測試（下面的「找到、改掉的」）。改了之後（`56117dd3`）`ipc` 單元測試 123 個、整合測試 231 個都過；整個 workspace 9,408 個通過、1 個失敗、3 個照設計跳過，失敗的和這次的改動無關（下面的「不穩定的測試」的第二個）。
- macOS（MacBook Air M4，macOS 26.7.3，`566dbcaf`）：`cargo test -p ipc` 單元測試 140 個、整合測試 241 個通過。名字有 `direct` 的整合測試重複跑（同時 6 份），600 次有 81 次失敗，都是 `a_child_cant_map_to_write_what_it_is_only_to_read`，錯在測試（下面的「找到、改掉的」）。改了之後 900 次沒有失敗，整套 `ipc`、它的 clippy 和 `cargo fmt --check` 也都過。這一處改動在 Windows 上：整套 `ipc` 都過（單元測試 148 個、整合測試 232 個），改到的那個同時 6 份重複跑 2,978 次沒有失敗。

沒有跑：Verus（這台沒有裝；它證明的 `core/fit.rs`、`credit.rs`、`ring.rs`、`getter.rs` 都沒有改）；`boundary`、`browser fuzz`、`bench.py`（還沒有人用新的這一套，第 2 段跑）。

**Mutation test**（`mutations-1.toml`，56 條）：抓到 55 條。沒抓到的 1 條是等價的：讀的一端結束時也告訴 host，只多一則 host 不理的訊息（`docs/test-gaps.md` 的「等價、不用處理的 mutation」）。

- 弄壞的地方：一端只交給對的人、讀的先、編號不重複、結束只說一次；信箱（host 不在了、叫醒、關掉之後不收）；host 的帳（讀的一端不在了、編號一樣大的通道、map 好之前給讀的一端、上限、大塊分開算）；直接通道上只准 `Released`；等的人要幾次；Windows 的端寫不寫、解不解表頭，收下的是不是一個 pipe。
- 第一次跑有 3 條沒抓到、1 條卡到時限：等的人在已經有夠長的一塊時又要一次，補了測試（弄壞時 40 次都失敗）；一條寫錯了，改了等於沒改，重寫；卡住的那條是測試自己沒有時限，加了。

**找到、改掉的**：都在寫的時候。`direct` 的 fuzzer 第一次跑時的 panic 是檢查寫得太嚴（child 本來就可以送 getter 給 host），不是 `ipc` 的錯。

`a_child_cant_map_to_write_what_it_is_only_to_read` 在 Linux 的 CI 上等滿 20 秒失敗，是測試的競爭：扮演「不是我們的 child」的那一個收到它的一端就放掉，另一個 child 如果在 map 第一塊之前就聽到，會對 host 說通道結束，host 照規則不再給，它就一直等不到要試的那一塊。在 Windows 上把這個順序強迫出來，失敗得一模一樣。改成留著它的一端（macOS 上一端是兩個 handle，全部留著）：強迫的順序 3 次都過，在每個先後不定的地方加 0 到 39 毫秒的隨機等待，`direct_between_children` 整組跑 100 次沒有失敗。改過的測試仍然抓得到讀的一端拿到可寫的 handle、寫的一端拿到唯讀的。

同一個測試在 macOS 上還有另一個競爭：要試的那一個結束之後，測試馬上關掉另一個 child 的 host 通道，那個 child 可能才剛啟動。macOS 的 child 是啟動之後才去跟 host 拿它的一端，這時拿到的一端對面已經不在，`platform::inherited()` 回 `None`，child 以 `SETUP` 結束，不是 0。讓 child 晚 200 毫秒去拿，10 次都失敗。改成先等 child 回一句話再關（`leave_one`）：強迫的順序 10 次都過。在 macOS 上把讀的一端換成可寫的 handle、寫的一端換成唯讀的，改過的測試都抓到。

**不穩定的測試**（不是這次改的，沒有動它們）：

- `style_resolver` 的 `cascade::tests::merge_hot_from_promotes_reused_entries_and_skips_one_shots`，單獨跑 100 次失敗 5 次。快取的 hash 用 rule 的位址算（`cascade.rs` 的 `Arc::as_ptr`），20 筆放進 64 組，位址剛好讓第 0 或第 1 筆那一組滿了時，它被擠掉，之後就不算「又用到一次」。
- `shell` 的 `trace::marks_and_measures_are_chromes_user_timing_events`，在 Linux 的 CI 上失敗一次：mark 和 measure 的時間要差不到 0.05 毫秒，差了 0.13 毫秒。兩個時間各從兩個時鐘讀來，兩次讀取之間 CPU 被搶走時就會差這麼多；RFC 0205 也碰過一次。

### 第 2 段

2026-12-23，Windows 11；macOS 的在這一段最後。Linux 還沒跑過（要在那裡跑的是 `cargo test -p ipc -p protocol -p browser -p renderer -p viz -p shell`）。`ipc` 在這兩個平台上的程式用 Miri 的 `--target` 檢查過型別，但漏了只有那個平台才編的測試（`mach_channel.rs`、`linux_channel.rs`）。

**從外面看**：`a_gpu_process_that_draws_has_no_handle_to_a_process` 先在換之前的程式上跑，失敗：GPU process 手上有一個 process 的 handle（那個 renderer 的）。換了之後一個都沒有。

**測試**

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test --workspace`（拆四組同時跑） | 9,389 個通過、0 個失敗、5 個照設計跳過 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` | 都過 |
| `python3 scripts/test.py boundary`，再 `--explore 20` | 84 個情境、20 個新的 seed，都和預期一樣 |
| `python3 scripts/test.py browser fuzz`（五個同時、各 5 分鐘、2 個 process） | 沒有失敗：`renderer_to_gpu` 103,793 次，`gpu_message` 77,854 次，`renderer_message` 59,548 次，`compromised_renderer` 5,866 次，新的 `gpu_to_renderer` 82,360 次；它的檢查加嚴之後（下面的 mutation test）再跑 5 分鐘、4 個 process，278,894 次也沒有失敗 |
| `python3 scripts/test.py ipc fuzz`（各 3 分鐘） | 沒有失敗：`direct` 97,335 次、`endpoint` 158,552 次、`frame` 1,698,592 次、`pipe` 89,840 次、`region` 67,079 次 |
| `python3 scripts/test.py ipc tla`、`ipc models` | 六個模型都過，拿掉的部分都找得到預期的反例；loom 3 個、shuttle 2 個通過。模型和它描述的程式這一段都沒有改 |
| 新的測試重複跑（四組同時） | 沒有失敗：`second_channel` 905 次、`end_in_message` 和 `direct_between_children` 336 次、`gpu_to_renderer_fuzz` 和 `renderer_to_gpu_fuzz` 592 次、`gpu_sandbox_windows` 24 次 |
| Miri（旗標和 `test.py ipc miri` 一樣） | 改到的 `end_in_message` 10 個，和直接通道的 `an_`、`neither_` 開頭的 5 個，都通過 |
| `python3 scripts/test.py scenarios --window` | 124 個都過，連同 pipe 的測試和 `window_pixels.py` 的 4 種（Viz 是 thread、是 GPU process、照預設、照預設加上 hwnd 的 swap chain）。截圖看了 `backgrounds` 和 `canvas` 的，正常 |

`scripts/fuzz_runner_test.py` 在 Windows 上 7 個失敗、3 個錯誤，換之前的程式上也一樣：它在 `PATH` 放一個假的 `cargo`，Windows 找不到沒有副檔名的那個。和 fuzzer 有哪幾個有關的那個測試過。

沒有跑：Verus（這台沒有裝；它證明的檔案都沒有改）。

最後改的只有測試（下面 mutation test 補的）和文件，改完之後再跑了一次六個 crate 的測試（`ipc`、`protocol`、`browser`、`renderer`、`viz`、`shell`）：3,381 個通過、0 個失敗、2 個照設計跳過；clippy、`cargo fmt --check`、`sanity.py` 八項也都過。

**Mutation test**（`mutations-2.toml`，16 條）：抓到 14 條，其他 2 條是等價的（`docs/test-gaps.md` 的「等價、不用處理的 mutation」）：renderer 一開始沒有給它 tile 的 region（它自己會要）；`FromGpu` 不拒絕沒有的目的地（`ipc` 的端點先擋掉）。

- 弄壞的地方：不能附 handle 的一端也開得了第二條通道；Windows 的端多收一個 handle、解不解表頭、host 的第二條通道把 handle 放進自己的 process 或不附、不是 pipe 的也收；兩端的設定對調；影片的 region 沒有算；一端在訊息裡的長度上限少一個位元組；renderer 不理 GPU process 說的授權、通道結束沒告訴自己的 thread、多等一個 Browser 沒給的授權。
- 第一次跑有 3 條沒抓到（等價的不算）。`DirectEnd` 的長度上限沒有測試，加在 `protocol` 的 `primitive_and_external_wire_bounds_match_ipc_codec`（連同 `ChannelEnd`，它原本也沒有）。另外兩條是 `gpu_to_renderer_fuzz` 看得太鬆：renderer 送的可以走卻一直等，和通道結束時還在等授權，都看不出來。現在每次可以走的都要馬上到，也試了後面那種情況；fuzzer 用的是同一份檢查。
- 一條換掉：把兩端的 `destinations` 對調是等價的（兩邊都剛好有 2 個），改成對調 `queue_limit`。

**效能**

換之前（`7ad167f9`）和換之後，`perf` profile，輪流跑。

| 量什麼 | 換之前 | 換之後 |
| --- | ---: | ---: |
| 從啟動到視窗裡一頁的每塊 tile 都畫出來（headless，各 25 次，中位數） | 555 ms（508–616） | 543 ms（495–572） |
| `bench.py ipc` 的 `canvases-shown-small`，一個 frame（5 輪） | 40.0 ms | 40.3 ms |
| `bench.py ipc` 的 `canvas-one-to-one`，一個 frame（5 輪） | 16.7 ms | 16.7 ms |

- 這三個走改掉的那條通道，都沒有差別。
- `bench.py ipc` 的其他情況不走它（renderer 和 Browser 之間的），各 3 輪，新的 ÷ 舊的時間在 0.83 到 1.07 之間，只有 `upload-body` 是 1.26。單獨輪流再跑各 51 次：1,423 和 1,369 MiB/s，兩邊各自都在 750 到 1,750 之間跳，看不出差別（Mann–Whitney，p = 0.84）。
- `bench.py video`（全部在一個 process 裡，不走這條通道，當對照）：12 種情況換之前和之後都沒有漏看、沒有遲到。CPU 整套各跑一次時新的多半高一些，連沒有影片的對照頁也是，是機器的狀態不同：兩個版本輪流跑，各 6 次，1080p60 靜止 1.00 和 0.78 秒、1080p60 邊捲動 main thread 邊停 1.00 和 1.02 秒、4K30 靜止 0.93 和 1.01 秒，範圍都重疊。
- `small-uploads` 在新的版本有一次 120 秒沒有回報，看起來是 Windows 上連線開太多（`docs/benchmarks.md`），不是這次的改動：連續跑這一個情況（三個同時），兩個版本都是前面各約 43 次沒有卡、最後各 6 次卡住，那時有三萬多筆 `TimeWait`；一個只開連線、沒有 machopo 的 client 到約 16,000 條時也一樣連不上。那一次本身沒有留下連線數。

**macOS**

2026-12-23，MacBook Air（M4，macOS 26.7.3），`aee017ea` 加上下面改的測試。

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test -p ipc -p protocol -p browser -p renderer -p viz -p shell` | 3,389 個通過、0 個失敗、1 個照設計跳過（測試改好之前是編不過；能編之後第一次有 1 個失敗，見下面） |
| `second_channel`、`end_in_message`、`direct` 重複跑（同時 6 份） | 改之前 600 次有 1 次失敗，改之後 1,200 次沒有失敗 |
| `python3 scripts/test.py scenarios --window` | 124 個都過，pipe 的測試也過。183 張截圖都看了縮圖，沒有空白或缺塊的 |

找到、改掉的，都在測試，`ipc` 的程式沒有動：

- **編不過**：`mach_channel.rs`（兩處）和 `linux_channel.rs`（一處）還在用拿掉的 `Channel::ends`，Linux 的 CI 也因此失敗。改用 `direct_ends`，在這兩個平台上是同一個函式。Linux 那一處只改了，還沒編過。
- **`second_channel::a_channel_within_this_process_is_as_one_to_a_child`**（這一段新加的）：不能附 handle 的一端第一次送大的內容時才去要一塊，測試第二次送完就檢查它有沒有，那一塊可能還在路上。讓收到那一塊的一端晚 200 毫秒，10 次都失敗。改成等到有了再送第二次。
- **`mach_channel::more_out_of_line_than_a_message_is_long_is_no_message`**（本來就有的，600 次有 1 次）：child 先送太長的訊息，才請 kernel 在 host 走掉時通知它。host 先走掉的話就等不到通知：port 換到 child 手上之後，之前做過的 send right 不算數。讓 child 晚 200 毫秒去請，10 次都失敗。改成送之前先請，之後 2,000 次沒有失敗。
- 強迫同樣的順序，改過的兩個各 10 次都過。弄壞實作也都抓得到：host 不理要一塊的訊息、收得下太長的訊息。
